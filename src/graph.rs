use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};

use crate::model::{
    DeepLeak, EffectCounts, EffectDirection, EffectKind, FnNode, LayerRole, LeakSeverity,
    ScanSummary,
};

/// Names too generic to link unambiguously across different files.
const AMBIGUOUS_NAMES: &[&str] = &[
    "new", "default", "get", "set", "run", "call", "init", "start", "stop", "open", "close",
    "read", "write", "load", "save", "parse", "format", "render", "update", "delete", "create",
    "build", "handle", "process", "execute", "apply", "map", "filter", "to_string", "from",
    "into", "clone", "fmt", "eq", "len", "is_empty", "push", "pop", "insert", "remove", "ok",
    "err", "next", "log", "info", "warn", "error", "debug",
];

pub struct GraphAnalysis {
    pub summary: ScanSummary,
    pub leaks: Vec<DeepLeak>,
}

pub fn analyze_call_graph(
    nodes: &[FnNode],
    total_files: usize,
    min_depth: usize,
) -> GraphAnalysis {
    let n = nodes.len();
    let mut by_file_short: HashMap<(&str, &str), Vec<usize>> = HashMap::new();
    let mut by_qualified: HashMap<&str, Vec<usize>> = HashMap::new();
    let mut by_short: HashMap<&str, Vec<usize>> = HashMap::new();

    for (i, node) in nodes.iter().enumerate() {
        by_file_short
            .entry((node.file.as_str(), node.short_name.as_str()))
            .or_default()
            .push(i);
        by_qualified.entry(node.name.as_str()).or_default().push(i);
        by_short
            .entry(node.short_name.as_str())
            .or_default()
            .push(i);
    }

    let mut outgoing: Vec<Vec<usize>> = vec![Vec::new(); n];
    let mut incoming: Vec<Vec<usize>> = vec![Vec::new(); n];

    for (caller_idx, node) in nodes.iter().enumerate() {
        let mut added = HashSet::new();
        for raw in &node.raw_calls {
            let short = raw
                .rsplit(['.', ':'])
                .next()
                .unwrap_or(raw)
                .trim();
            if short.is_empty() || short == node.short_name {
                continue;
            }

            // 1. Prefer same-file resolution
            if let Some(cands) = by_file_short.get(&(node.file.as_str(), short)) {
                for &callee_idx in cands {
                    if callee_idx != caller_idx && added.insert(callee_idx) {
                        outgoing[caller_idx].push(callee_idx);
                        incoming[callee_idx].push(caller_idx);
                    }
                }
                continue;
            }

            // 2. Qualified match across repo (e.g. `Publishing.publish` or `score::score_repo`)
            let norm_qual = raw.replace("::", ".");
            if raw.contains('.') || raw.contains("::") {
                let tail2: String = norm_qual
                    .rsplit('.')
                    .take(2)
                    .collect::<Vec<_>>()
                    .into_iter()
                    .rev()
                    .collect::<Vec<_>>()
                    .join(".");
                if let Some(cands) = by_qualified
                    .get(raw.as_str())
                    .or_else(|| by_qualified.get(tail2.as_str()))
                    && cands.len() <= 3
                {
                    for &callee_idx in cands {
                        if callee_idx != caller_idx && added.insert(callee_idx) {
                            outgoing[caller_idx].push(callee_idx);
                            incoming[callee_idx].push(caller_idx);
                        }
                    }
                    continue;
                }
            }

            // 3. Unique non-ambiguous symbol match across repo
            if !AMBIGUOUS_NAMES.contains(&short)
                && short.len() >= 4
                && let Some(cands) = by_short.get(short)
                && cands.len() == 1
            {
                let callee_idx = cands[0];
                if callee_idx != caller_idx && added.insert(callee_idx) {
                    outgoing[caller_idx].push(callee_idx);
                    incoming[callee_idx].push(caller_idx);
                }
            }
        }
    }

    // Resolve FastAPI `Depends(provider)` / `Security(provider)` DI provider functions so
    // shell-wired providers (`get_db`, `get_redis`, `get_current_user`) are treated as shell entrypoints.
    let mut is_di_provider = vec![false; n];
    for node in nodes {
        for prov in &node.di_providers {
            let short = prov.rsplit(['.', ':']).next().unwrap_or(prov).trim();
            if let Some(cands) = by_file_short
                .get(&(node.file.as_str(), short))
                .or_else(|| by_qualified.get(prov.as_str()))
                .or_else(|| by_short.get(short))
            {
                for &idx in cands {
                    is_di_provider[idx] = true;
                }
            }
        }
    }

    // BFS from shell / root entrypoints to compute shortest call depth + parent pointer for chain display
    let mut depth: Vec<Option<usize>> = vec![None; n];
    let mut parent: Vec<Option<usize>> = vec![None; n];
    let mut q = VecDeque::new();

    for (i, node) in nodes.iter().enumerate() {
        let is_entry = node.role == LayerRole::Shell
            || is_di_provider[i]
            || incoming[i].is_empty()
            || matches!(node.short_name.as_str(), "main" | "mount" | "handle_event" | "call");
        if is_entry {
            depth[i] = Some(0);
            q.push_back(i);
        }
    }

    while let Some(u) = q.pop_front() {
        let d = depth[u].unwrap_or(0);
        for &v in &outgoing[u] {
            if depth[v].is_none() {
                depth[v] = Some(d + 1);
                parent[v] = Some(u);
                q.push_back(v);
            }
        }
    }

    // Compute transitive purity: a function is tainted if it directly has effects or calls a tainted fn
    let mut is_tainted = vec![false; n];
    let mut rev_q = VecDeque::new();
    for (i, node) in nodes.iter().enumerate() {
        if !node.direct_effects.is_empty() {
            is_tainted[i] = true;
            rev_q.push_back(i);
        }
    }
    while let Some(v) = rev_q.pop_front() {
        for &u in &incoming[v] {
            if !is_tainted[u] {
                is_tainted[u] = true;
                rev_q.push_back(u);
            }
        }
    }

    // For each direct effect source, compute blast radius (how many otherwise-pure callers it taints)
    let mut leaks = Vec::new();
    let mut effects_by_kind = EffectCounts::default();
    let mut direct_impure_functions = 0usize;
    let mut core_violations = 0usize;
    let mut di_warnings = 0usize;

    for (idx, node) in nodes.iter().enumerate() {
        if node.direct_effects.is_empty() {
            continue;
        }
        direct_impure_functions += 1;

        let d = depth[idx].unwrap_or(0);
        let eff_role = if is_di_provider[idx] {
            LayerRole::Shell
        } else {
            node.role
        };
        let is_core_violation = eff_role == LayerRole::Core;
        let is_deep_leak = (eff_role != LayerRole::Shell && d >= min_depth) || is_core_violation;

        // Reverse BFS to find callers tainted by this node
        let mut visited_callers = HashSet::new();
        let mut cq = VecDeque::new();
        for &u in &incoming[idx] {
            if visited_callers.insert(u) {
                cq.push_back(u);
            }
        }
        while let Some(u) = cq.pop_front() {
            for &up in &incoming[u] {
                if visited_callers.insert(up) {
                    cq.push_back(up);
                }
            }
        }
        let pure_tainted: Vec<usize> = visited_callers
            .iter()
            .copied()
            .filter(|&u| nodes[u].direct_effects.is_empty())
            .collect();
        let tainted_callers = pure_tainted.len();

        // Also flag neutral functions at depth 1 if they taint >= 3 otherwise-pure callers
        let is_wide_taint = eff_role != LayerRole::Shell && d >= 1 && tainted_callers >= 3;
        if !is_deep_leak && !is_wide_taint {
            continue;
        }

        // Distinguish hidden ambient effects (Error) from explicitly parameter/instance-injected DI handles (Warning)
        let all_injected = node.direct_effects.iter().all(|e| e.injected);
        let severity = if all_injected {
            LeakSeverity::Warning
        } else {
            LeakSeverity::Error
        };

        if severity == LeakSeverity::Warning {
            di_warnings += 1;
        } else if is_core_violation {
            core_violations += 1;
        }

        let kinds_set: BTreeSet<EffectKind> = node.direct_effects.iter().map(|e| e.kind).collect();
        let effect_kinds: Vec<EffectKind> = kinds_set.into_iter().collect();
        for &k in &effect_kinds {
            match k {
                EffectKind::Env => effects_by_kind.env += 1,
                EffectKind::Clock => effects_by_kind.clock += 1,
                EffectKind::Random => effects_by_kind.random += 1,
                EffectKind::Fs => effects_by_kind.fs += 1,
                EffectKind::Network => effects_by_kind.network += 1,
                EffectKind::Db => effects_by_kind.db += 1,
                EffectKind::Exec => effects_by_kind.exec += 1,
                EffectKind::GlobalState => effects_by_kind.global_state += 1,
            }
        }

        let example_chain = reconstruct_chain(idx, nodes, &parent);
        let mut tainted_sample: Vec<String> = pure_tainted
            .iter()
            .take(5)
            .map(|&u| format!("{}::{}", nodes[u].file, nodes[u].name))
            .collect();
        tainted_sample.sort();

        // Smooth, non-saturated score combining depth, blast radius, core boundary, and effect weight
        let max_eff_w = effect_kinds
            .iter()
            .map(|k| k.severity_weight())
            .fold(1.0_f64, f64::max);
        let depth_term = (1.0 + d as f64).ln() / ((1.0 + d as f64).ln() + (1.0 + 3.0_f64).ln());
        let blast_term =
            (1.0 + tainted_callers as f64).ln() / ((1.0 + tainted_callers as f64).ln() + (1.0 + 5.0_f64).ln());
        let core_bonus = if is_core_violation { 0.35 } else { 0.0 };
        let di_mult = if severity == LeakSeverity::Warning {
            0.65
        } else {
            1.0
        };
        let risk = (0.55 * depth_term + 0.45 * blast_term + core_bonus) * max_eff_w * di_mult;
        let score = ((100.0 * (risk / (risk + 0.30))) * 10.0).round() / 10.0;

        let kind_list = effect_kinds
            .iter()
            .map(|k| k.label())
            .collect::<Vec<_>>()
            .join(", ");
        let primary_kind = effect_kinds[0];
        let injection_hint = build_hoist_guidance(node, d, &example_chain, primary_kind);
        let reason = if severity == LeakSeverity::Warning {
            format!(
                "Injected I/O (DI warning): `{}` calls injected {} handle(s) at depth {} (taints {} pure caller(s)). Better than ambient globals, but threading I/O clients deep couples logic to I/O lifecycle.",
                node.name, kind_list, d, tainted_callers
            )
        } else if is_core_violation {
            format!(
                "Core boundary violation: `{}` accesses {} directly inside a functional-core module (depth {}, taints {} pure caller(s)).",
                node.name, kind_list, d, tainted_callers
            )
        } else {
            format!(
                "Buried {} effect at call depth {} inside `{}` — taints {} otherwise-pure caller(s) up the chain.",
                kind_list, d, node.name, tainted_callers
            )
        };

        leaks.push(DeepLeak {
            id: node.id.clone(),
            file: node.file.clone(),
            language: node.language.clone(),
            function: node.name.clone(),
            start_line: node.start_line,
            end_line: node.end_line,
            role: eff_role,
            severity,
            depth: d,
            tainted_callers,
            tainted_sample,
            example_chain,
            effect_kinds,
            effects: node.direct_effects.clone(),
            score,
            reason,
            injection_hint,
        });
    }

    leaks.sort_by(|a, b| {
        b.score
            .total_cmp(&a.score)
            .then_with(|| b.tainted_callers.cmp(&a.tainted_callers))
            .then_with(|| b.depth.cmp(&a.depth))
            .then_with(|| a.file.cmp(&b.file))
    });

    let non_shell_total = nodes.iter().filter(|n| n.role != LayerRole::Shell).count();
    let non_shell_pure = nodes
        .iter()
        .enumerate()
        .filter(|(i, n)| n.role != LayerRole::Shell && !is_tainted[*i])
        .count();
    let core_purity_pct = if non_shell_total > 0 {
        ((non_shell_pure as f64 / non_shell_total as f64) * 1000.0).round() / 10.0
    } else {
        100.0
    };

    let pure_functions = is_tainted.iter().filter(|&&t| !t).count();
    let transitively_tainted_functions = is_tainted
        .iter()
        .enumerate()
        .filter(|(i, t)| **t && nodes[*i].direct_effects.is_empty())
        .count();

    GraphAnalysis {
        summary: ScanSummary {
            total_files,
            total_functions: n,
            pure_functions,
            direct_impure_functions,
            transitively_tainted_functions,
            core_purity_pct,
            deep_leaks: leaks.len(),
            core_violations,
            di_warnings,
            effects_by_kind,
        },
        leaks,
    }
}

fn build_hoist_guidance(
    node: &FnNode,
    depth: usize,
    chain: &[String],
    primary_kind: EffectKind,
) -> String {
    let reads: Vec<&str> = node
        .direct_effects
        .iter()
        .filter(|e| e.direction == EffectDirection::Read)
        .map(|e| e.expr.as_str())
        .collect();
    let writes: Vec<&str> = node
        .direct_effects
        .iter()
        .filter(|e| e.direction == EffectDirection::Write)
        .map(|e| e.expr.as_str())
        .collect();

    let shell_target = if chain.len() >= 2 {
        chain[0].as_str()
    } else {
        "the imperative shell boundary"
    };
    let hop_note = if depth >= 1 && chain.len() >= 2 {
        format!(" up {depth} hop(s) to `{shell_target}`")
    } else {
        format!(" out to {shell_target}")
    };

    match (!reads.is_empty(), !writes.is_empty()) {
        (true, true) => format!(
            "Mixed read+write: hoist reads (`{}`) as inputs{hop_note}, and return write payloads (`{}`) from `{}` for `{shell_target}` to persist.",
            reads[0], writes[0], node.name
        ),
        (false, true) => format!(
            "Push WRITE up: stop executing `{}` inside `{}`; return plain data/events and let `{shell_target}` persist/emit them.",
            writes[0], node.name
        ),
        (true, false) => format!(
            "Push READ up: hoist `{}`{hop_note} and pass the loaded value as a parameter into `{}`. {}",
            reads[0],
            node.name,
            primary_kind.injection_hint()
        ),
        (false, false) => primary_kind.injection_hint().to_string(),
    }
}

fn reconstruct_chain(target: usize, nodes: &[FnNode], parent: &[Option<usize>]) -> Vec<String> {
    let mut rev = vec![target];
    let mut cur = target;
    let mut guard = 0;
    while let Some(p) = parent[cur] {
        if guard > 16 || rev.contains(&p) {
            break;
        }
        rev.push(p);
        cur = p;
        guard += 1;
    }
    rev.reverse();
    rev.into_iter()
        .map(|i| format!("{}:{}", nodes[i].name, nodes[i].start_line))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::analyze::extract_file_functions;

    #[test]
    fn test_buried_clock_taints_pure_call_chain() {
        let shell_py = r#"
def handle_checkout(order):
    return compute_total(order)
"#;
        let core_py = r#"
def compute_total(order):
    return apply_discount(order)

def apply_discount(order):
    return check_promo_expiry(order)

def check_promo_expiry(order):
    now = datetime.now()
    return order.expires_at > now
"#;
        let mut nodes = extract_file_functions("app/controllers/checkout.py", shell_py, LayerRole::Shell);
        nodes.extend(extract_file_functions("app/domain/pricing.py", core_py, LayerRole::Core));
        let res = analyze_call_graph(&nodes, 2, 2);

        assert_eq!(res.leaks.len(), 1);
        let leak = &res.leaks[0];
        assert_eq!(leak.function, "check_promo_expiry");
        assert_eq!(leak.depth, 3);
        assert_eq!(leak.tainted_callers, 3);
        assert_eq!(leak.effect_kinds, vec![EffectKind::Clock]);
        assert_eq!(leak.example_chain.len(), 4);
    }

    #[test]
    fn test_shell_io_at_depth_zero_is_not_flagged() {
        let main_go = r#"
package main
func main() {
    v := os.Getenv("API_KEY")
    _ = v
}
"#;
        let nodes = extract_file_functions("cmd/app/main.go", main_go, LayerRole::Shell);
        let res = analyze_call_graph(&nodes, 1, 2);
        assert!(res.leaks.is_empty(), "shell I/O at depth 0 should not be flagged");
    }

    #[test]
    fn test_python_ds_pipeline_and_import_time_leaks() {
        let pipeline = r#"
def run_daily_training():
    return build_feature_matrix()

def build_feature_matrix():
    return encode_cohort()

def encode_cohort():
    ref = pd.read_parquet("s3://bucket/ref.parquet")
    noise = np.random.randn(len(ref))
    mlflow.log_metric("rows", len(ref))
    return ref, noise
"#;
        let feature_mod = r#"
MODEL = joblib.load("prod_model.pkl")

def score_customer(x):
    return MODEL.predict(x)

if __name__ == "__main__":
    df = pd.read_csv("local.csv")
"#;
        let nb_json = r#"{
  "cells": [
    {
      "cell_type": "code",
      "source": [
        "%matplotlib inline\n",
        "df = pd.read_csv('train.csv')\n",
        "def run_exp():\n",
        "    return prep(df)\n",
        "def prep(d):\n",
        "    return lookup_rates(d)\n",
        "def lookup_rates(d):\n",
        "    return pd.read_sql('SELECT * FROM rates', conn)\n"
      ]
    }
  ]
}"#;
        let mut nodes = extract_file_functions("pipelines/churn.py", pipeline, LayerRole::Neutral);
        nodes.extend(extract_file_functions("features/scoring.py", feature_mod, LayerRole::Core));
        nodes.extend(extract_file_functions("notebooks/explore.ipynb", nb_json, LayerRole::Neutral));

        let res = analyze_call_graph(&nodes, 3, 2);

        // 1. Buried DS effects in encode_cohort (depth 2): fs (read_parquet), random (np.random), network (mlflow)
        let cohort = res.leaks.iter().find(|l| l.function == "encode_cohort").expect("encode_cohort leak");
        assert_eq!(cohort.depth, 2);
        assert_eq!(cohort.tainted_callers, 2);
        assert!(cohort.effect_kinds.contains(&EffectKind::Fs));
        assert!(cohort.effect_kinds.contains(&EffectKind::Random));
        assert!(cohort.effect_kinds.contains(&EffectKind::Network));

        // 2. Import-time `MODEL = joblib.load(...)` flagged in features/scoring.py, while `__main__` read_csv is ignored!
        let mod_leak = res
            .leaks
            .iter()
            .find(|l| l.file == "features/scoring.py" && l.function.starts_with("<module>"))
            .expect("import-time leak");
        assert_eq!(mod_leak.role, LayerRole::Core);
        assert_eq!(mod_leak.effects.len(), 1, "should ignore __main__ read_csv: {:?}", mod_leak.effects);

        // 3. Jupyter notebook buried `pd.read_sql` at depth 2 inside `lookup_rates` (top-level read_csv NOT flagged!)
        let nb_leak = res
            .leaks
            .iter()
            .find(|l| l.file == "notebooks/explore.ipynb" && l.function == "lookup_rates")
            .expect("notebook buried SQL leak");
        assert_eq!(nb_leak.depth, 2);
        assert!(nb_leak.effect_kinds.contains(&EffectKind::Db));
    }

    #[test]
    fn test_sqlalchemy_node_ts_hoist_guidance_and_comment_directives() {
        let py_sa = r#"
def handle_order(session, order_id):
    return recalc_discount(session, order_id)

def recalc_discount(session, order_id):
    return save_discount(session, order_id)

def save_discount(session, order_id):
    session.add(order_id)
    session.commit()
"#;
        let ts_node = r#"
export function runSync() {
    return buildPayload();
}
function buildPayload() {
    return loadConfig();
}
function loadConfig() {
    return pool.query("SELECT * FROM cfg");
}
"#;
        let ignored_file = r#"
// deep-state:shell
export function fetchEverything() {
    return fetch("https://example.com");
}
"#;
        let ignored_fn = r#"
# deep-state-ignore: intentional read-only cache adapter
def read_static_lookup():
    return open("static.json").read()
"#;
        let mut nodes = extract_file_functions("app/orders.py", py_sa, LayerRole::Neutral);
        nodes.extend(extract_file_functions("src/sync.ts", ts_node, LayerRole::Neutral));
        nodes.extend(extract_file_functions("src/domain/adapter.ts", ignored_file, LayerRole::Core));
        nodes.extend(extract_file_functions("app/domain/cache.py", ignored_fn, LayerRole::Core));

        let res = analyze_call_graph(&nodes, 4, 2);
        let sa = res.leaks.iter().find(|l| l.function == "save_discount").expect("SQLAlchemy leak");
        assert_eq!(sa.severity, LeakSeverity::Warning, "passed-in `session` param should be a DI warning");
        assert!(sa.injection_hint.contains("Push WRITE up"));
        assert!(sa.injection_hint.contains("handle_order"));

        let ts = res.leaks.iter().find(|l| l.function == "loadConfig").expect("Node/TS pool.query leak");
        assert_eq!(ts.severity, LeakSeverity::Error, "ambient module `pool.query` should be an error");
        assert!(ts.injection_hint.contains("Push READ up"));
        assert!(ts.injection_hint.contains("runSync"));

        assert!(res.leaks.iter().all(|l| l.file != "src/domain/adapter.ts"), "deep-state:shell should override core");
        assert!(res.leaks.iter().all(|l| l.function != "read_static_lookup"), "function-level deep-state-ignore should suppress");
    }

    #[test]
    fn test_fastapi_di_warning_closures_partials_and_stack_catalogs() {
        // 1. FastAPI route + Depends(get_db) + injected session DI warning vs ambient boto3/Redis leak
        let fastapi_py = r#"
def get_db():
    return SessionLocal()

@router.post("/orders")
async def create_order(order_id: str, db: Session = Depends(get_db)):
    return orchestrate_order(order_id, db)

def orchestrate_order(order_id, db):
    apply_loyalty(order_id, db)
    return enrich_from_aws(order_id)

def apply_loyalty(order_id, db):
    db.execute("UPDATE orders SET tier = 'gold'")

def enrich_from_aws(order_id):
    client = boto3.client("s3")
    redis_client.setex(f"ord:{order_id}", 60, "1")
    return client.get_object(Bucket="prod", Key=order_id)
"#;
        // 2. Python partial + df.apply + bound partial(s3.get_object, ...)
        let partials_py = r#"
def run_batch(df):
    return transform_batch(df)

def transform_batch(df):
    fn = functools.partial(fetch_remote_feature, env="prod")
    return df["id"].apply(fn)

def fetch_remote_feature(row_id, env="prod"):
    loader = functools.partial(s3.get_object, Bucket=env)
    return loader(Key=row_id)
"#;
        // 3. Express anonymous route handler + Drizzle / Mongoose / Redis / AWS SDK v3 + .map(fn) + .bind
        let node_ts = r#"
app.post("/invoices", async (req, res) => {
    return buildInvoices(req.body.ids);
});

function buildInvoices(ids) {
    return Promise.all(ids.map(hydrateInvoice));
}

async function hydrateInvoice(id) {
    const doc = await InvoiceModel.findById(id);
    await redis.setex(`inv:${id}`, 300, "ok");
    await s3Client.send(new PutObjectCommand({ Bucket: "b", Key: id }));
    const boundQuery = pool.query.bind(pool);
    return boundQuery("SELECT 1", [doc]);
}
"#;
        // 4. Elixir capture `&fetch_account/1` and `&Repo.get/2`
        let elixir_ex = r#"
defmodule Billing do
  def run_cycle(ids), do: process_ids(ids)
  def process_ids(ids), do: Enum.map(ids, &fetch_account/1)
  def fetch_account(id) do
    getter = &Repo.get/2
    getter.(Account, id)
  end
end
"#;

        let mut nodes = extract_file_functions("app/orders_api.py", fastapi_py, LayerRole::Neutral);
        nodes.extend(extract_file_functions("pipelines/batch.py", partials_py, LayerRole::Neutral));
        nodes.extend(extract_file_functions("src/invoices.ts", node_ts, LayerRole::Neutral));
        nodes.extend(extract_file_functions("lib/billing.ex", elixir_ex, LayerRole::Neutral));

        let res = analyze_call_graph(&nodes, 4, 2);

        // FastAPI `get_db` is a Depends() provider -> promoted to shell, NOT flagged!
        assert!(
            res.leaks.iter().all(|l| l.function != "get_db"),
            "Depends(get_db) provider should be treated as shell boundary"
        );
        // `apply_loyalty` uses parameter `db` at depth 2 -> DI Warning
        let loyalty = res
            .leaks
            .iter()
            .find(|l| l.function == "apply_loyalty")
            .expect("apply_loyalty DI warning");
        assert_eq!(loyalty.severity, LeakSeverity::Warning);
        assert_eq!(loyalty.depth, 2);

        // `enrich_from_aws` uses ambient boto3 + redis_client.setex at depth 2 -> Error (Network + Db)
        let aws = res
            .leaks
            .iter()
            .find(|l| l.function == "enrich_from_aws")
            .expect("enrich_from_aws ambient leak");
        assert_eq!(aws.severity, LeakSeverity::Error);
        assert!(aws.effect_kinds.contains(&EffectKind::Network));
        assert!(aws.effect_kinds.contains(&EffectKind::Db));

        // `fetch_remote_feature` linked through `functools.partial(...)` at depth 2 + catches bound `partial(s3.get_object, ...)`
        let partial_leak = res
            .leaks
            .iter()
            .find(|l| l.function == "fetch_remote_feature")
            .expect("partial-linked fetch_remote_feature leak");
        assert_eq!(partial_leak.depth, 2);
        assert!(partial_leak.effect_kinds.contains(&EffectKind::Network));

        // Express `app.post("/invoices", ...)` -> `buildInvoices` -> `.map(hydrateInvoice)` reaches depth 2!
        let inv = res
            .leaks
            .iter()
            .find(|l| l.function == "hydrateInvoice")
            .expect("Express + .map() linked hydrateInvoice leak");
        assert_eq!(inv.depth, 2);
        assert!(inv.effect_kinds.contains(&EffectKind::Db));
        assert!(inv.effect_kinds.contains(&EffectKind::Network));
        assert!(
            inv.effects
                .iter()
                .any(|e| e.expr.contains("PutObjectCommand") && e.direction == EffectDirection::Write),
            "AWS SDK v3 PutObjectCommand should be classified as Write"
        );

        // Elixir `&fetch_account/1` capture links `process_ids -> fetch_account` (depth 2) + catches `&Repo.get/2`
        let ex_leak = res
            .leaks
            .iter()
            .find(|l| l.function == "Billing.fetch_account/1")
            .expect("Elixir capture-linked fetch_account leak");
        assert_eq!(ex_leak.depth, 2);
        assert!(ex_leak.effect_kinds.contains(&EffectKind::Db));
    }
}
