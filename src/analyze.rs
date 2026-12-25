use anyhow::Result;
use ignore::WalkBuilder;
use rayon::prelude::*;
use std::collections::HashSet;
use std::fs;
use std::path::Path;
use tree_sitter::{Language as TsLanguage, Node, Parser};

use crate::config::{CompiledPaths, Config, is_supported_source, is_test_file};
use crate::model::{EffectHit, EffectKind, FnNode, LayerRole};

#[derive(Clone, Copy, PartialEq, Eq)]
enum LangKind {
    Go,
    Python,
    TypeScript,
    Tsx,
    JavaScript,
    Rust,
    Elixir,
}

impl LangKind {
    fn from_path(rel: &str) -> Option<Self> {
        let ext = rel.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
        match ext.as_str() {
            "go" => Some(Self::Go),
            "py" | "pyi" | "ipynb" => Some(Self::Python),
            "ts" | "mts" | "cts" => Some(Self::TypeScript),
            "tsx" => Some(Self::Tsx),
            "js" | "jsx" | "mjs" | "cjs" => Some(Self::JavaScript),
            "rs" => Some(Self::Rust),
            "ex" | "exs" => Some(Self::Elixir),
            _ => None,
        }
    }

    fn ts_lang(self) -> TsLanguage {
        match self {
            Self::Go => tree_sitter_go::LANGUAGE.into(),
            Self::Python => tree_sitter_python::LANGUAGE.into(),
            Self::TypeScript => tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into(),
            Self::Tsx => tree_sitter_typescript::LANGUAGE_TSX.into(),
            Self::JavaScript => tree_sitter_javascript::LANGUAGE.into(),
            Self::Rust => tree_sitter_rust::LANGUAGE.into(),
            Self::Elixir => tree_sitter_elixir::LANGUAGE.into(),
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Go => "go",
            Self::Python => "python",
            Self::TypeScript | Self::Tsx => "typescript",
            Self::JavaScript => "javascript",
            Self::Rust => "rust",
            Self::Elixir => "elixir",
        }
    }
}

pub fn discover_files(repo_root: &Path, cfg: &Config, paths: &CompiledPaths) -> Result<Vec<String>> {
    let mut files = Vec::new();
    let walker = WalkBuilder::new(repo_root)
        .hidden(true)
        .git_ignore(true)
        .git_global(true)
        .git_exclude(true)
        .build();

    for entry in walker.flatten() {
        let p = entry.path();
        if !p.is_file() {
            continue;
        }
        let Ok(rel) = p.strip_prefix(repo_root) else {
            continue;
        };
        let rel_str = rel.to_string_lossy().replace('\\', "/");
        if rel_str.is_empty() || !is_supported_source(&rel_str) {
            continue;
        }
        if !cfg.include_tests && is_test_file(&rel_str) {
            continue;
        }
        if paths.is_excluded(&rel_str) {
            continue;
        }
        files.push(rel_str);
    }
    files.sort();
    Ok(files)
}

pub fn extract_repo_functions(
    repo_root: &Path,
    rel_paths: &[String],
    paths: &CompiledPaths,
) -> Vec<FnNode> {
    rel_paths
        .par_iter()
        .flat_map(|rel| {
            let Ok(src) = fs::read_to_string(repo_root.join(rel)) else {
                return Vec::new();
            };
            if is_generated(&src) {
                return Vec::new();
            }
            let role = paths.classify_role(rel);
            extract_file_functions(rel, &src, role)
        })
        .collect()
}

fn is_generated(src: &str) -> bool {
    for l in src.lines().take(10) {
        let low = l.to_ascii_lowercase();
        if low.contains("code generated")
            || low.contains("@generated")
            || low.contains("do not edit")
            || low.contains("auto-generated")
        {
            return true;
        }
    }
    false
}

pub fn extract_file_functions(rel: &str, src: &str, role: LayerRole) -> Vec<FnNode> {
    let is_notebook = rel.to_ascii_lowercase().ends_with(".ipynb");
    let effective_src: String;
    let code = if is_notebook {
        let Some(nb_py) = extract_ipynb_python(src) else {
            return Vec::new();
        };
        effective_src = nb_py;
        effective_src.as_str()
    } else {
        src
    };

    let Some(lang) = LangKind::from_path(rel) else {
        return Vec::new();
    };
    let mut parser = Parser::new();
    if parser.set_language(&lang.ts_lang()).is_err() {
        return Vec::new();
    }
    let Some(tree) = parser.parse(code, None) else {
        return Vec::new();
    };
    let bytes = code.as_bytes();
    let lines: Vec<&str> = code.lines().collect();
    let mut out = Vec::new();
    collect_fns(tree.root_node(), bytes, &lines, rel, lang, role, None, &mut out);

    // For Python modules (not notebooks or shell scripts), also detect import-time top-level
    // side effects (e.g. `MODEL = joblib.load(...)`, `DF = pd.read_parquet(...)`), skipping
    // `if __name__ == "__main__":` blocks.
    if lang == LangKind::Python
        && !is_notebook
        && role != LayerRole::Shell
        && let Some(mod_node) = extract_python_module_effects(tree.root_node(), bytes, &lines, rel)
    {
        out.push(mod_node);
    }
    out
}

fn extract_ipynb_python(raw: &str) -> Option<String> {
    let v: serde_json::Value = serde_json::from_str(raw).ok()?;
    let cells = v.get("cells")?.as_array()?;
    let mut out = String::new();
    for (idx, cell) in cells.iter().enumerate() {
        if cell.get("cell_type").and_then(|c| c.as_str()) != Some("code") {
            continue;
        }
        out.push_str(&format!("# %% cell {}\n", idx + 1));
        if let Some(arr) = cell.get("source").and_then(|s| s.as_array()) {
            for line in arr {
                if let Some(s) = line.as_str() {
                    // Strip IPython magics (`%matplotlib`, `!pip`) so tree-sitter parses cleanly
                    let trimmed = s.trim_start();
                    if trimmed.starts_with('%') || trimmed.starts_with('!') {
                        out.push_str("# magic\n");
                    } else {
                        out.push_str(s);
                        if !s.ends_with('\n') {
                            out.push('\n');
                        }
                    }
                }
            }
        } else if let Some(s) = cell.get("source").and_then(|s| s.as_str()) {
            for line in s.lines() {
                let trimmed = line.trim_start();
                if trimmed.starts_with('%') || trimmed.starts_with('!') {
                    out.push_str("# magic\n");
                } else {
                    out.push_str(line);
                    out.push('\n');
                }
            }
        }
        out.push('\n');
    }
    if out.is_empty() { None } else { Some(out) }
}

fn extract_python_module_effects(
    root: Node,
    source: &[u8],
    lines: &[&str],
    rel: &str,
) -> Option<FnNode> {
    let mut effects = Vec::new();
    let mut seen_effects = HashSet::new();
    let mut raw_calls = Vec::new();
    let mut seen_calls = HashSet::new();

    let mut cursor = root.walk();
    for child in root.children(&mut cursor) {
        if matches!(child.kind(), "function_definition" | "class_definition" | "decorated_definition") {
            continue;
        }
        // Skip `if __name__ == "__main__":` entrypoint blocks
        if child.kind() == "if_statement"
            && child
                .utf8_text(source)
                .map(|t| t.contains("__name__") && t.contains("__main__"))
                .unwrap_or(false)
        {
            continue;
        }
        walk_body(
            child,
            source,
            lines,
            LangKind::Python,
            &mut effects,
            &mut seen_effects,
            &mut raw_calls,
            &mut seen_calls,
        );
    }

    if effects.is_empty() {
        return None;
    }
    let start_line = effects.iter().map(|e| e.line).min().unwrap_or(1);
    let end_line = effects.iter().map(|e| e.line).max().unwrap_or(start_line);
    Some(FnNode {
        id: format!("{rel}::<module>@{start_line}"),
        file: rel.to_string(),
        language: "python".to_string(),
        name: "<module> (import-time)".to_string(),
        short_name: "<module>".to_string(),
        start_line,
        end_line,
        // Import-time side effects in non-shell Python modules are treated as core violations
        role: LayerRole::Core,
        direct_effects: effects,
        raw_calls,
    })
}

#[allow(clippy::too_many_arguments)]
fn collect_fns(
    node: Node,
    source: &[u8],
    lines: &[&str],
    rel: &str,
    lang: LangKind,
    role: LayerRole,
    scope: Option<&str>,
    out: &mut Vec<FnNode>,
) {
    // Skip inline Rust `#[cfg(test)] mod tests { ... }` when scanning production code
    if lang == LangKind::Rust
        && node.kind() == "mod_item"
        && let Some(prev) = node.prev_sibling()
        && prev
            .utf8_text(source)
            .map(|t| t.contains("cfg(test)"))
            .unwrap_or(false)
    {
        return;
    }

    if is_fn_node(node, source, lang) {
        let name = extract_fn_name(node, source, lang, scope);
        let short_name = name
            .rsplit(['.', ':', ' '])
            .next()
            .unwrap_or(&name)
            .split('/')
            .next()
            .unwrap_or(&name)
            .to_string();
        let start_line = node.start_position().row + 1;
        let end_line = node.end_position().row + 1;

        let mut effects = Vec::new();
        let mut seen_effects = HashSet::new();
        let mut raw_calls = Vec::new();
        let mut seen_calls = HashSet::new();
        walk_body(
            node,
            source,
            lines,
            lang,
            &mut effects,
            &mut seen_effects,
            &mut raw_calls,
            &mut seen_calls,
        );

        let id = format!("{rel}::{name}@{start_line}");
        out.push(FnNode {
            id,
            file: rel.to_string(),
            language: lang.label().to_string(),
            name,
            short_name,
            start_line,
            end_line,
            role,
            direct_effects: effects,
            raw_calls,
        });
        return;
    }

    let next_scope = extract_scope(node, source, lang);
    let eff_scope = next_scope.as_deref().or(scope);
    let mut cursor = node.walk();
    for ch in node.children(&mut cursor) {
        collect_fns(ch, source, lines, rel, lang, role, eff_scope, out);
    }
}

#[allow(clippy::too_many_arguments)]
fn walk_body(
    node: Node,
    source: &[u8],
    lines: &[&str],
    lang: LangKind,
    effects: &mut Vec<EffectHit>,
    seen_effects: &mut HashSet<(EffectKind, usize)>,
    raw_calls: &mut Vec<String>,
    seen_calls: &mut HashSet<String>,
) {
    let line_no = node.start_position().row + 1;
    let line_ignored = lines
        .get(line_no.saturating_sub(1))
        .map(|l| {
            let low = l.to_ascii_lowercase();
            low.contains("deep-state-ignore") || low.contains("deep-state:ignore")
        })
        .unwrap_or(false);

    if !line_ignored
        && let Some((kind, expr)) = detect_effect_node(node, source, lang)
        && seen_effects.insert((kind, line_no))
    {
        effects.push(EffectHit {
            kind,
            line: line_no,
            expr: compact(&expr, 68),
        });
    }

    if let Some(callee) = extract_callee(node, source, lang)
        && seen_calls.insert(callee.clone())
    {
        raw_calls.push(callee);
    }

    let mut cursor = node.walk();
    for ch in node.children(&mut cursor) {
        walk_body(
            ch,
            source,
            lines,
            lang,
            effects,
            seen_effects,
            raw_calls,
            seen_calls,
        );
    }
}

fn detect_effect_node(node: Node, source: &[u8], lang: LangKind) -> Option<(EffectKind, String)> {
    let kind = node.kind();

    // Language-specific global statement / attribute nodes
    if lang == LangKind::Python && kind == "global_statement" {
        return Some((EffectKind::GlobalState, node.utf8_text(source).ok()?.to_string()));
    }

    // Call-like or member-access expressions
    let is_call = matches!(
        kind,
        "call_expression" | "call" | "new_expression" | "macro_invocation"
    );
    let is_attr = matches!(
        kind,
        "attribute" | "member_expression" | "selector_expression" | "scoped_identifier"
    );
    if !is_call && !is_attr {
        return None;
    }

    let text = node.utf8_text(source).ok()?;
    let head = if is_call {
        callee_head(node, source, lang).unwrap_or(text)
    } else {
        text
    };

    // Match ambient attribute reads (env / browser storage) without requiring call parens
    if is_attr {
        return match_ambient_attr(head, lang).map(|k| (k, text.to_string()));
    }

    match_effect_call(head, text, lang).map(|k| (k, text.to_string()))
}

fn match_ambient_attr(head: &str, lang: LangKind) -> Option<EffectKind> {
    match lang {
        LangKind::Python => {
            if head == "os.environ" {
                return Some(EffectKind::Env);
            }
            None
        }
        LangKind::TypeScript | LangKind::Tsx | LangKind::JavaScript => {
            if head == "process.env" || head == "import.meta.env" {
                return Some(EffectKind::Env);
            }
            if matches!(head, "window.localStorage" | "window.sessionStorage") {
                return Some(EffectKind::GlobalState);
            }
            None
        }
        _ => None,
    }
}

fn match_effect_call(head: &str, full: &str, lang: LangKind) -> Option<EffectKind> {
    let h = head.trim();
    match lang {
        LangKind::Python => {
            // Env & Pipeline Ambient Config (os.environ, dotenv, Airflow/Prefect Variables & Secrets)
            if matches!(
                h,
                "os.getenv"
                    | "os.environ.get"
                    | "os.environ.pop"
                    | "load_dotenv"
                    | "dotenv.load_dotenv"
                    | "Variable.get"
                    | "Secret.load"
                    | "BaseHook.get_connection"
                    | "get_current_context"
                    | "get_run_context"
            ) || h.ends_with(".xcom_pull")
                || h.ends_with(".xcom_push")
            {
                return Some(EffectKind::Env);
            }

            // Clock / Wall-Time
            if matches!(
                h,
                "datetime.now"
                    | "datetime.utcnow"
                    | "datetime.datetime.now"
                    | "datetime.datetime.utcnow"
                    | "date.today"
                    | "datetime.date.today"
                    | "time.time"
                    | "time.monotonic"
                    | "time.perf_counter"
                    | "pd.Timestamp.now"
                    | "pd.Timestamp.utcnow"
                    | "pd.Timestamp.today"
                    | "pandas.Timestamp.now"
            ) {
                return Some(EffectKind::Clock);
            }

            // Global / Ambient RNG (stdlib, NumPy global RNG, PyTorch global RNG, TensorFlow, Faker)
            if h.starts_with("random.")
                || h.starts_with("np.random.")
                || h.starts_with("numpy.random.")
                || matches!(
                    h,
                    "uuid.uuid4"
                        | "uuid4"
                        | "torch.rand"
                        | "torch.randn"
                        | "torch.randint"
                        | "torch.randperm"
                        | "torch.manual_seed"
                        | "torch.cuda.manual_seed"
                        | "Faker"
                )
                || h.starts_with("secrets.")
                || h.starts_with("tf.random.")
            {
                return Some(EffectKind::Random);
            }

            // Warehouses, Lakehouses, Spark, DuckDB, SQL & Feature Stores (check before generic FS)
            if matches!(
                h,
                "pd.read_sql"
                    | "pd.read_sql_query"
                    | "pd.read_sql_table"
                    | "pandas.read_sql"
                    | "pandas.read_sql_query"
                    | "pl.read_database"
                    | "pl.read_database_uri"
                    | "polars.read_database"
                    | "duckdb.connect"
                    | "duckdb.sql"
                    | "duckdb.query"
                    | "sqlite3.connect"
                    | "psycopg.connect"
                    | "psycopg2.connect"
                    | "pymysql.connect"
                    | "pyodbc.connect"
                    | "create_engine"
                    | "sqlalchemy.create_engine"
                    | "snowflake.connector.connect"
                    | "bigquery.Client"
                    | "redshift_connector.connect"
                    | "clickhouse_connect.get_client"
                    | "databricks.sql.connect"
                    | "redis.Redis"
                    | "redis.from_url"
                    | "FeatureStore"
                    | "spark.sql"
                    | "spark.table"
            ) || h.ends_with(".to_sql")
                || h.ends_with(".execute")
                || h.ends_with(".executemany")
                || h.ends_with(".commit")
                || h.ends_with(".saveAsTable")
                || h.starts_with("spark.read.")
                || h.starts_with("SparkSession.builder")
                || h.starts_with("feast.")
                || h.contains(".objects.")
            {
                return Some(EffectKind::Db);
            }

            // Filesystem & DS Data/Model Serialization I/O (Pandas, Polars, PyArrow, Dask, NumPy, Pickle, Joblib, Torch, HDF5, Zarr, Matplotlib)
            if h == "open"
                || matches!(
                    h,
                    "pd.read_csv"
                        | "pd.read_parquet"
                        | "pd.read_excel"
                        | "pd.read_json"
                        | "pd.read_feather"
                        | "pd.read_pickle"
                        | "pd.read_hdf"
                        | "pd.read_orc"
                        | "pd.read_table"
                        | "pd.read_fwf"
                        | "pandas.read_csv"
                        | "pandas.read_parquet"
                        | "pandas.read_excel"
                        | "pl.read_csv"
                        | "pl.read_parquet"
                        | "pl.read_ndjson"
                        | "pl.read_ipc"
                        | "pl.read_excel"
                        | "pl.scan_csv"
                        | "pl.scan_parquet"
                        | "pl.scan_ipc"
                        | "pl.scan_ndjson"
                        | "pl.scan_delta"
                        | "pl.scan_iceberg"
                        | "polars.read_parquet"
                        | "polars.scan_parquet"
                        | "pq.read_table"
                        | "pq.write_table"
                        | "dd.read_csv"
                        | "dd.read_parquet"
                        | "duckdb.read_parquet"
                        | "duckdb.read_csv"
                        | "np.load"
                        | "np.save"
                        | "np.savez"
                        | "np.savez_compressed"
                        | "np.loadtxt"
                        | "np.savetxt"
                        | "np.genfromtxt"
                        | "pickle.load"
                        | "pickle.dump"
                        | "cloudpickle.load"
                        | "cloudpickle.dump"
                        | "dill.load"
                        | "dill.dump"
                        | "joblib.load"
                        | "joblib.dump"
                        | "torch.load"
                        | "torch.save"
                        | "h5py.File"
                        | "zarr.open"
                        | "fsspec.open"
                        | "smart_open.open"
                        | "plt.savefig"
                )
                || h.ends_with(".read_text")
                || h.ends_with(".write_text")
                || h.ends_with(".read_bytes")
                || h.ends_with(".write_bytes")
                || h.ends_with(".to_csv")
                || h.ends_with(".to_parquet")
                || h.ends_with(".to_excel")
                || h.ends_with(".to_feather")
                || h.ends_with(".to_pickle")
                || h.ends_with(".to_hdf")
                || h.ends_with(".write_csv")
                || h.ends_with(".write_parquet")
                || h.ends_with(".write_ipc")
                || h.ends_with(".sink_parquet")
                || h.ends_with(".sink_csv")
                || h.starts_with("os.remove")
                || h.starts_with("os.unlink")
                || h.starts_with("os.makedirs")
                || h.starts_with("shutil.")
                || h.starts_with("pyarrow.parquet.")
            {
                return Some(EffectKind::Fs);
            }

            // Network, Cloud Storage SDKs, MLOps Trackers & Model Hubs
            if h.starts_with("requests.")
                || h.starts_with("httpx.")
                || h.starts_with("urllib.request.")
                || h.starts_with("aiohttp.")
                || h.starts_with("boto3.")
                || h.starts_with("s3.")
                || h.starts_with("s3fs.")
                || h.starts_with("gcsfs.")
                || h.starts_with("mlflow.")
                || h.starts_with("wandb.")
                || h.starts_with("neptune.")
                || h.starts_with("datasets.load_dataset")
                || matches!(
                    h,
                    "storage.Client"
                        | "BlobServiceClient"
                        | "hf_hub_download"
                        | "snapshot_download"
                        | "load_dataset"
                )
                || h.ends_with(".from_pretrained")
                || h.ends_with(".download_file")
                || h.ends_with(".upload_file")
                || h.ends_with(".get_object")
                || h.ends_with(".put_object")
            {
                return Some(EffectKind::Network);
            }

            // Subprocess Execution
            if h.starts_with("subprocess.") || h == "os.system" || h == "os.popen" {
                return Some(EffectKind::Exec);
            }

            // Global Process / Framework Mutation State
            if matches!(
                h,
                "os.chdir"
                    | "sys.path.append"
                    | "sys.path.insert"
                    | "pd.set_option"
                    | "pandas.set_option"
                    | "np.set_printoptions"
                    | "torch.set_default_device"
                    | "torch.set_num_threads"
                    | "warnings.filterwarnings"
                    | "matplotlib.use"
                    | "plt.show"
            ) {
                return Some(EffectKind::GlobalState);
            }
            None
        }
        LangKind::TypeScript | LangKind::Tsx | LangKind::JavaScript => {
            if h == "Date.now" || (full.starts_with("new Date(") && full.replace(' ', "") == "new Date()") {
                return Some(EffectKind::Clock);
            }
            if h == "Math.random" || h == "crypto.randomUUID" || h == "crypto.getRandomValues" {
                return Some(EffectKind::Random);
            }
            if h == "fetch" || h.starts_with("axios.") || h.starts_with("http.request") || h.starts_with("https.request") {
                return Some(EffectKind::Network);
            }
            if h.starts_with("fs.") || h.starts_with("fsPromises.") || h.ends_with("readFileSync") || h.ends_with("writeFileSync") {
                return Some(EffectKind::Fs);
            }
            if h.starts_with("child_process.") || matches!(h, "exec" | "execSync" | "spawn" | "spawnSync") {
                return Some(EffectKind::Exec);
            }
            if h.starts_with("localStorage.") || h.starts_with("sessionStorage.") {
                return Some(EffectKind::GlobalState);
            }
            if h.starts_with("prisma.") || h.starts_with("db.") || h.ends_with(".query") {
                return Some(EffectKind::Db);
            }
            None
        }
        LangKind::Go => {
            if matches!(h, "os.Getenv" | "os.LookupEnv" | "os.Environ" | "os.Setenv") {
                return Some(EffectKind::Env);
            }
            if matches!(h, "time.Now" | "time.Since" | "time.Until") {
                return Some(EffectKind::Clock);
            }
            if h.starts_with("rand.") || h.starts_with("crypto/rand.") {
                return Some(EffectKind::Random);
            }
            if matches!(
                h,
                "os.ReadFile"
                    | "os.WriteFile"
                    | "os.Open"
                    | "os.Create"
                    | "os.OpenFile"
                    | "os.Remove"
                    | "os.RemoveAll"
                    | "os.MkdirAll"
                    | "os.Stat"
            ) {
                return Some(EffectKind::Fs);
            }
            if matches!(h, "http.Get" | "http.Post" | "http.PostForm" | "http.Head")
                || h.ends_with(".Do")
            {
                return Some(EffectKind::Network);
            }
            if matches!(h, "exec.Command" | "exec.CommandContext") {
                return Some(EffectKind::Exec);
            }
            if h.ends_with(".Query")
                || h.ends_with(".QueryRow")
                || h.ends_with(".QueryContext")
                || h.ends_with(".Exec")
                || h.ends_with(".ExecContext")
            {
                return Some(EffectKind::Db);
            }
            None
        }
        LangKind::Rust => {
            if matches!(
                h,
                "env::var"
                    | "env::var_os"
                    | "std::env::var"
                    | "std::env::var_os"
                    | "env::vars"
                    | "std::env::vars"
            ) {
                return Some(EffectKind::Env);
            }
            if matches!(
                h,
                "Utc::now"
                    | "Local::now"
                    | "SystemTime::now"
                    | "std::time::SystemTime::now"
                    | "Instant::now"
                    | "std::time::Instant::now"
            ) {
                return Some(EffectKind::Clock);
            }
            if h.starts_with("rand::") || h == "Uuid::new_v4" {
                return Some(EffectKind::Random);
            }
            if matches!(
                h,
                "fs::read"
                    | "fs::read_to_string"
                    | "fs::write"
                    | "fs::remove_file"
                    | "fs::create_dir_all"
                    | "std::fs::read"
                    | "std::fs::read_to_string"
                    | "std::fs::write"
                    | "File::open"
                    | "File::create"
            ) {
                return Some(EffectKind::Fs);
            }
            if h.starts_with("reqwest::") || h.starts_with("ureq::") {
                return Some(EffectKind::Network);
            }
            if h == "Command::new" || h == "std::process::Command::new" {
                return Some(EffectKind::Exec);
            }
            if h.starts_with("sqlx::query") || h.starts_with("diesel::") {
                return Some(EffectKind::Db);
            }
            None
        }
        LangKind::Elixir => {
            if matches!(
                h,
                "System.get_env"
                    | "System.fetch_env"
                    | "System.fetch_env!"
                    | "Application.get_env"
                    | "Application.fetch_env"
                    | "Application.fetch_env!"
            ) {
                return Some(EffectKind::Env);
            }
            if matches!(
                h,
                "DateTime.utc_now"
                    | "NaiveDateTime.utc_now"
                    | "Date.utc_today"
                    | "System.system_time"
                    | "System.monotonic_time"
                    | "System.os_time"
            ) {
                return Some(EffectKind::Clock);
            }
            if h.starts_with(":rand.") || h == "Ecto.UUID.generate" || h == ":crypto.strong_rand_bytes" {
                return Some(EffectKind::Random);
            }
            if matches!(
                h,
                "File.read"
                    | "File.read!"
                    | "File.write"
                    | "File.write!"
                    | "File.rm"
                    | "File.rm_rf"
                    | "File.mkdir_p"
                    | "File.mkdir_p!"
                    | "File.open"
            ) {
                return Some(EffectKind::Fs);
            }
            if h.starts_with("Req.") || h.starts_with("HTTPoison.") || h.starts_with("Finch.") || h.starts_with("Tesla.") {
                return Some(EffectKind::Network);
            }
            if matches!(h, "System.cmd" | "Port.open") {
                return Some(EffectKind::Exec);
            }
            if h.starts_with("Repo.") || h.ends_with(".Repo.get") || h.ends_with(".Repo.all") || h.ends_with(".Repo.one") || h.ends_with(".Repo.insert") || h.ends_with(".Repo.update") || h.ends_with(".Repo.delete") || h.ends_with(".Repo.transaction") {
                return Some(EffectKind::Db);
            }
            if h.starts_with(":ets.") || h.starts_with("Agent.") || h.starts_with("Process.get") || h.starts_with("Process.put") || h.starts_with("GenServer.call") {
                return Some(EffectKind::GlobalState);
            }
            None
        }
    }
}

fn callee_head<'a>(node: Node, source: &'a [u8], lang: LangKind) -> Option<&'a str> {
    match lang {
        LangKind::Elixir if node.kind() == "call" => node
            .child_by_field_name("target")
            .and_then(|n| n.utf8_text(source).ok()),
        LangKind::Python if node.kind() == "call" => node
            .child_by_field_name("function")
            .and_then(|n| n.utf8_text(source).ok()),
        LangKind::Rust if node.kind() == "macro_invocation" => node
            .child_by_field_name("macro")
            .and_then(|n| n.utf8_text(source).ok()),
        _ if node.kind() == "call_expression" => node
            .child_by_field_name("function")
            .and_then(|n| n.utf8_text(source).ok()),
        _ if node.kind() == "new_expression" => node
            .child_by_field_name("constructor")
            .and_then(|n| n.utf8_text(source).ok()),
        _ => None,
    }
}

fn extract_callee(node: Node, source: &[u8], lang: LangKind) -> Option<String> {
    let head = callee_head(node, source, lang)?.trim();
    if head.is_empty() || head.len() > 96 || head.contains('\n') {
        return None;
    }
    // Skip Elixir def/control keywords
    if lang == LangKind::Elixir
        && matches!(
            head,
            "def" | "defp" | "defmodule" | "if" | "unless" | "case" | "cond" | "with" | "for" | "try" | "receive"
        )
    {
        return None;
    }
    Some(head.to_string())
}

fn elixir_call_target<'a>(node: Node, source: &'a [u8]) -> Option<&'a str> {
    if node.kind() != "call" {
        return None;
    }
    node.child_by_field_name("target")
        .and_then(|t| t.utf8_text(source).ok())
}

fn elixir_has_body(node: Node, source: &[u8]) -> bool {
    let mut c = node.walk();
    for ch in node.children(&mut c) {
        if ch.kind() == "do_block" {
            return true;
        }
        if ch.kind() == "arguments" {
            let mut ac = ch.walk();
            for a in ch.children(&mut ac) {
                if a.kind() == "keywords"
                    && a.utf8_text(source).map(|t| t.contains("do:")).unwrap_or(false)
                {
                    return true;
                }
            }
        }
    }
    false
}

fn is_fn_node(node: Node, source: &[u8], lang: LangKind) -> bool {
    let kind = node.kind();
    match lang {
        LangKind::Go => matches!(kind, "function_declaration" | "method_declaration"),
        LangKind::Python => kind == "function_definition",
        LangKind::TypeScript | LangKind::Tsx | LangKind::JavaScript => {
            if matches!(kind, "function_declaration" | "method_definition") {
                return true;
            }
            if matches!(kind, "arrow_function" | "function_expression")
                && let Some(p) = node.parent()
            {
                return matches!(
                    p.kind(),
                    "variable_declarator" | "pair" | "public_field_definition" | "field_definition"
                );
            }
            false
        }
        LangKind::Rust => kind == "function_item",
        LangKind::Elixir => {
            matches!(elixir_call_target(node, source), Some("def" | "defp" | "defmacro"))
                && elixir_has_body(node, source)
        }
    }
}

fn extract_scope(node: Node, source: &[u8], lang: LangKind) -> Option<String> {
    match lang {
        LangKind::Python if node.kind() == "class_definition" => node
            .child_by_field_name("name")
            .and_then(|n| n.utf8_text(source).ok())
            .map(String::from),
        LangKind::TypeScript | LangKind::Tsx | LangKind::JavaScript
            if matches!(node.kind(), "class_declaration" | "class") =>
        {
            node.child_by_field_name("name")
                .and_then(|n| n.utf8_text(source).ok())
                .map(String::from)
        }
        LangKind::Rust if node.kind() == "impl_item" => node
            .child_by_field_name("type")
            .and_then(|n| n.utf8_text(source).ok())
            .map(|s| s.split('<').next().unwrap_or(s).trim().to_string()),
        LangKind::Elixir if matches!(elixir_call_target(node, source), Some("defmodule")) => {
            let mut c = node.walk();
            for ch in node.children(&mut c) {
                if ch.kind() == "arguments"
                    && let Some(first) = ch.named_child(0)
                    && let Ok(t) = first.utf8_text(source)
                {
                    let short = t.rsplit('.').next().unwrap_or(t).trim();
                    if !short.is_empty() {
                        return Some(short.to_string());
                    }
                }
            }
            None
        }
        _ => None,
    }
}

fn extract_fn_name(node: Node, source: &[u8], lang: LangKind, scope: Option<&str>) -> String {
    let raw = match lang {
        LangKind::Go => {
            let name = node
                .child_by_field_name("name")
                .and_then(|n| n.utf8_text(source).ok())
                .unwrap_or("<anon>");
            if node.kind() == "method_declaration"
                && let Some(recv) = node.child_by_field_name("receiver")
                && let Ok(rt) = recv.utf8_text(source)
            {
                let t = rt
                    .trim_matches(|c| c == '(' || c == ')')
                    .split_whitespace()
                    .last()
                    .unwrap_or("")
                    .trim_start_matches('*');
                if !t.is_empty() {
                    return format!("{t}.{name}");
                }
            }
            name.to_string()
        }
        LangKind::Python | LangKind::Rust => node
            .child_by_field_name("name")
            .and_then(|n| n.utf8_text(source).ok())
            .unwrap_or("<anon>")
            .to_string(),
        LangKind::TypeScript | LangKind::Tsx | LangKind::JavaScript => {
            if let Some(n) = node
                .child_by_field_name("name")
                .and_then(|n| n.utf8_text(source).ok())
            {
                n.to_string()
            } else if let Some(p) = node.parent() {
                p.child_by_field_name("name")
                    .or_else(|| p.child_by_field_name("key"))
                    .and_then(|n| n.utf8_text(source).ok())
                    .unwrap_or("<anon>")
                    .to_string()
            } else {
                "<anon>".to_string()
            }
        }
        LangKind::Elixir => {
            let mut res = "<anon>".to_string();
            let mut c = node.walk();
            for ch in node.children(&mut c) {
                if ch.kind() == "arguments"
                    && let Some(mut head) = ch.named_child(0)
                {
                    if head.kind() == "binary_operator"
                        && let Some(left) = head.child_by_field_name("left")
                    {
                        head = left;
                    }
                    if head.kind() == "call" {
                        let name = head
                            .child_by_field_name("target")
                            .and_then(|n| n.utf8_text(source).ok())
                            .unwrap_or("<anon>");
                        let mut arity = 0usize;
                        let mut hc = head.walk();
                        for hch in head.children(&mut hc) {
                            if hch.kind() == "arguments" {
                                arity = hch.named_child_count();
                            }
                        }
                        res = format!("{name}/{arity}");
                    } else if head.kind() == "identifier"
                        && let Ok(n) = head.utf8_text(source)
                    {
                        res = format!("{n}/0");
                    }
                }
            }
            res
        }
    };

    match scope {
        Some(s) => {
            let sep = if lang == LangKind::Rust { "::" } else { "." };
            format!("{s}{sep}{raw}")
        }
        None => raw,
    }
}

fn compact(s: &str, max_len: usize) -> String {
    let flat: String = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if flat.chars().count() <= max_len {
        flat
    } else {
        let mut out: String = flat.chars().take(max_len.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}
