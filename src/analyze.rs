use anyhow::Result;
use ignore::WalkBuilder;
use rayon::prelude::*;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::Path;
use tree_sitter::{Language as TsLanguage, Node, Parser};

use crate::config::{CompiledPaths, Config, is_supported_source, is_test_file};
use crate::model::{EffectDirection, EffectHit, EffectKind, FnNode, LayerRole};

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
        .parents(false)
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

    // File-level comment directives in the first 12 lines:
    // - `deep-state-ignore-file` / `deep-state:ignore-file` -> skip file
    // - `deep-state:shell` -> treat file as imperative shell
    // - `deep-state:core` -> treat file as strict functional core
    let mut effective_role = role;
    for header_line in code.lines().take(12) {
        let low = header_line.to_ascii_lowercase();
        if low.contains("deep-state-ignore-file") || low.contains("deep-state:ignore-file") {
            return Vec::new();
        }
        if low.contains("deep-state:shell") {
            effective_role = LayerRole::Shell;
        } else if low.contains("deep-state:core") {
            effective_role = LayerRole::Core;
        }
    }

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
    collect_fns(
        tree.root_node(),
        bytes,
        &lines,
        rel,
        lang,
        effective_role,
        None,
        &mut out,
    );

    // For non-shell Python / TS / JS modules (not notebooks), detect import-time top-level
    // side effects (e.g. `MODEL = joblib.load(...)`, `const pool = new Pool(...)`), skipping
    // Python `if __name__ == "__main__":` blocks and browser DOM scripts.
    if matches!(
        lang,
        LangKind::Python | LangKind::TypeScript | LangKind::Tsx | LangKind::JavaScript
    ) && !is_notebook
        && effective_role != LayerRole::Shell
        && !is_browser_dom_script(code, lang)
        && let Some(mod_node) =
            extract_module_effects(tree.root_node(), bytes, &lines, rel, lang, effective_role)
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

fn is_browser_dom_script(code: &str, lang: LangKind) -> bool {
    if !matches!(
        lang,
        LangKind::TypeScript | LangKind::Tsx | LangKind::JavaScript
    ) {
        return false;
    }
    code.contains("document.addEventListener")
        || code.contains("document.querySelector")
        || code.contains("document.getElementById")
        || code.contains("document.documentElement")
        || code.contains("window.addEventListener")
}

fn extract_module_effects(
    root: Node,
    source: &[u8],
    lines: &[&str],
    rel: &str,
    lang: LangKind,
    role: LayerRole,
) -> Option<FnNode> {
    let mut effects = Vec::new();
    let mut seen_effects = HashSet::new();
    let mut raw_calls = Vec::new();
    let mut seen_calls = HashSet::new();

    let mut cursor = root.walk();
    for child in root.children(&mut cursor) {
        let k = child.kind();
        if matches!(
            k,
            "function_definition"
                | "class_definition"
                | "decorated_definition"
                | "function_declaration"
                | "class_declaration"
                | "export_statement"
        ) {
            // For TS/JS `export const x = ...`, still inspect non-function top-level initializers
            if k != "export_statement" {
                continue;
            }
            let mut has_fn = false;
            let mut ec = child.walk();
            for ch in child.children(&mut ec) {
                if matches!(
                    ch.kind(),
                    "function_declaration" | "class_declaration" | "interface_declaration" | "type_alias_declaration"
                ) {
                    has_fn = true;
                }
                if matches!(ch.kind(), "lexical_declaration" | "variable_declaration") {
                    let txt = ch.utf8_text(source).unwrap_or("");
                    if txt.contains("=>") || txt.contains("function ") {
                        has_fn = true;
                    }
                }
            }
            if has_fn {
                continue;
            }
        }
        // Skip TS/JS top-level arrow function assignments (`const foo = () => { ... }`)
        if matches!(k, "lexical_declaration" | "variable_declaration") {
            let txt = child.utf8_text(source).unwrap_or("");
            if txt.contains("=>") || txt.contains("function ") {
                continue;
            }
        }
        // Skip Python `if __name__ == "__main__":` entrypoint blocks
        if lang == LangKind::Python
            && k == "if_statement"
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
            lang,
            &[],
            &mut HashMap::new(),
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
        language: lang.label().to_string(),
        name: "<module> (import-time)".to_string(),
        short_name: "<module>".to_string(),
        start_line,
        end_line,
        role,
        di_providers: Vec::new(),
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

        // Check up to 3 lines immediately above the function for function-level directives
        // (`deep-state-ignore`, `deep-state:ignore`, `deep-state:shell`, `deep-state:core`).
        let mut fn_ignored = false;
        let mut fn_role = role;
        if is_shell_decorated_or_route_handler(node, source, lang) {
            fn_role = LayerRole::Shell;
        }
        let check_from = start_line.saturating_sub(4);
        for line_idx in check_from..start_line.saturating_sub(1) {
            if let Some(l) = lines.get(line_idx) {
                let low = l.to_ascii_lowercase();
                if low.contains("deep-state-ignore") || low.contains("deep-state:ignore") {
                    fn_ignored = true;
                }
                if low.contains("deep-state:shell") {
                    fn_role = LayerRole::Shell;
                } else if low.contains("deep-state:core") {
                    fn_role = LayerRole::Core;
                }
            }
        }

        let (params, di_providers) = extract_params_and_di(node, source, lang);

        let mut effects = Vec::new();
        let mut seen_effects = HashSet::new();
        let mut raw_calls = Vec::new();
        let mut seen_calls = HashSet::new();
        let mut local_aliases = HashMap::new();
        walk_body(
            node,
            source,
            lines,
            lang,
            &params,
            &mut local_aliases,
            &mut effects,
            &mut seen_effects,
            &mut raw_calls,
            &mut seen_calls,
        );
        if fn_ignored {
            effects.clear();
        }

        let id = format!("{rel}::{name}@{start_line}");
        out.push(FnNode {
            id,
            file: rel.to_string(),
            language: lang.label().to_string(),
            name,
            short_name,
            start_line,
            end_line,
            role: fn_role,
            di_providers,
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
    params: &[String],
    local_aliases: &mut HashMap<String, String>,
    effects: &mut Vec<EffectHit>,
    seen_effects: &mut HashSet<(EffectKind, usize)>,
    raw_calls: &mut Vec<String>,
    seen_calls: &mut HashSet<String>,
) {
    // Track simple local effect/function aliases inside the same function body:
    // e.g. `q = session.execute`, `get_obj = partial(s3.get_object, ...)`, `const q = pool.query.bind(pool)`
    record_local_alias(node, source, lang, local_aliases);

    let line_no = node.start_position().row + 1;
    let line_ignored = lines
        .get(line_no.saturating_sub(1))
        .map(|l| {
            let low = l.to_ascii_lowercase();
            low.contains("deep-state-ignore") || low.contains("deep-state:ignore")
        })
        .unwrap_or(false);

    if !line_ignored
        && let Some((kind, direction, injected, expr)) =
            detect_effect_node(node, source, lang, params, local_aliases)
        && seen_effects.insert((kind, line_no))
    {
        effects.push(EffectHit {
            kind,
            direction,
            injected,
            line: line_no,
            expr: compact(&expr, 68),
        });
    }

    if let Some(callee) = extract_callee(node, source, lang) {
        let resolved = local_aliases
            .get(&callee)
            .cloned()
            .unwrap_or(callee);
        if seen_calls.insert(resolved.clone()) {
            raw_calls.push(resolved);
        }
    }

    // Extract function-value references passed as arguments (partial, .apply, .map, .then,
    // executor.submit, Elixir `&Mod.fun/1`, Go/Rust fn args) so call-graph depth stays intact.
    for fn_ref in extract_fn_value_refs(node, source, lang) {
        let resolved = local_aliases.get(&fn_ref).cloned().unwrap_or(fn_ref);
        if seen_calls.insert(resolved.clone()) {
            raw_calls.push(resolved);
        }
    }

    // If entering an inner closure/lambda (e.g. `db.transaction((tx) => tx.delete(...))`),
    // include the closure's own parameters so injected transaction handles count as DI.
    let nested_params: Option<Vec<String>> = if matches!(
        node.kind(),
        "arrow_function" | "function_expression" | "lambda" | "closure_expression" | "func_literal"
    ) {
        let (inner, _) = extract_params_and_di(node, source, lang);
        if inner.is_empty() {
            None
        } else {
            let mut merged = params.to_vec();
            merged.extend(inner);
            Some(merged)
        }
    } else {
        None
    };
    let child_params = nested_params.as_deref().unwrap_or(params);

    let mut cursor = node.walk();
    for ch in node.children(&mut cursor) {
        walk_body(
            ch,
            source,
            lines,
            lang,
            child_params,
            local_aliases,
            effects,
            seen_effects,
            raw_calls,
            seen_calls,
        );
    }
}

fn record_local_alias(
    node: Node,
    source: &[u8],
    lang: LangKind,
    local_aliases: &mut HashMap<String, String>,
) {
    match lang {
        LangKind::Python if node.kind() == "assignment" => {
            let Some(lhs) = node.child_by_field_name("left").and_then(|n| n.utf8_text(source).ok())
            else {
                return;
            };
            let Some(rhs) = node.child_by_field_name("right") else {
                return;
            };
            let lhs = lhs.trim();
            if lhs.contains('.') || lhs.contains(' ') {
                return;
            }
            if rhs.kind() == "attribute"
                && let Ok(t) = rhs.utf8_text(source)
            {
                local_aliases.insert(lhs.to_string(), t.trim().to_string());
            } else if rhs.kind() == "call"
                && let Some(target) = extract_partial_target(rhs, source, lang)
            {
                local_aliases.insert(lhs.to_string(), target);
            }
        }
        LangKind::TypeScript | LangKind::Tsx | LangKind::JavaScript
            if node.kind() == "variable_declarator" =>
        {
            let Some(lhs) = node.child_by_field_name("name").and_then(|n| n.utf8_text(source).ok())
            else {
                return;
            };
            let Some(rhs) = node.child_by_field_name("value") else {
                return;
            };
            let lhs = lhs.trim();
            if lhs.contains('{') || lhs.contains('[') {
                return;
            }
            if rhs.kind() == "member_expression"
                && let Ok(t) = rhs.utf8_text(source)
            {
                local_aliases.insert(lhs.to_string(), t.trim().to_string());
            } else if rhs.kind() == "call_expression"
                && let Some(target) = extract_bind_target(rhs, source)
            {
                local_aliases.insert(lhs.to_string(), target);
            }
        }
        _ => {}
    }
}

fn extract_partial_target(node: Node, source: &[u8], lang: LangKind) -> Option<String> {
    if lang != LangKind::Python || node.kind() != "call" {
        return None;
    }
    let head = callee_head(node, source, lang)?.trim();
    if !matches!(head, "partial" | "functools.partial") {
        return None;
    }
    let args = node.child_by_field_name("arguments")?;
    let first = args.named_child(0)?;
    if matches!(first.kind(), "identifier" | "attribute") {
        let t = first.utf8_text(source).ok()?.trim();
        if !t.is_empty() && t.len() <= 96 {
            return Some(t.to_string());
        }
    }
    None
}

fn extract_bind_target(node: Node, source: &[u8]) -> Option<String> {
    if node.kind() != "call_expression" {
        return None;
    }
    let head = node
        .child_by_field_name("function")
        .and_then(|n| n.utf8_text(source).ok())?
        .trim();
    head.strip_suffix(".bind").map(|s| s.to_string())
}

fn extract_elixir_capture_target(node: Node, source: &[u8]) -> Option<String> {
    if node.kind() != "unary_operator" {
        return None;
    }
    let text = node.utf8_text(source).ok()?.trim();
    let rest = text.strip_prefix('&')?;
    // Ignore anonymous shorthand captures like `&(&1 + 1)` or `& &1.foo`
    if rest.starts_with('(') || rest.starts_with('&') || rest.starts_with('[') || rest.starts_with('{') {
        return None;
    }
    // `&Mod.fun/1` or `&fun/1` -> strip `/arity`, or `&Repo.get(Rate, &1)` -> target before `(`
    let cleaned = rest
        .split('(')
        .next()
        .unwrap_or(rest)
        .split('/')
        .next()
        .unwrap_or(rest)
        .trim();
    if cleaned.is_empty() || cleaned.contains(' ') || cleaned.len() > 96 {
        return None;
    }
    Some(cleaned.to_string())
}

fn extract_fn_value_refs(node: Node, source: &[u8], lang: LangKind) -> Vec<String> {
    let mut refs = Vec::new();

    // Elixir capture operator: `&fetch_account/1`, `&MyMod.enrich/2`
    if lang == LangKind::Elixir
        && let Some(cap) = extract_elixir_capture_target(node, source)
    {
        refs.push(cap);
        return refs;
    }

    // Call arguments that look like function references (`df.apply(enrich)`, `items.map(fetch)`,
    // `partial(load_user, ...)`, `executor.submit(sync_order, ...)`, `items.iter().map(load_item)`)
    let is_call = matches!(node.kind(), "call" | "call_expression");
    if !is_call {
        return refs;
    }
    let args_node = node.child_by_field_name("arguments").or_else(|| {
        let mut c = node.walk();
        node.children(&mut c)
            .find(|ch| matches!(ch.kind(), "arguments" | "argument_list"))
    });
    let Some(args) = args_node else {
        return refs;
    };

    let mut c = args.walk();
    for ch in args.named_children(&mut c) {
        let target = if ch.kind() == "keyword_argument" {
            ch.child_by_field_name("value")
        } else {
            Some(ch)
        };
        let Some(arg) = target else {
            continue;
        };
        if matches!(
            arg.kind(),
            "identifier" | "attribute" | "member_expression" | "selector_expression" | "scoped_identifier"
        ) && let Ok(txt) = arg.utf8_text(source)
        {
            let t = txt.trim();
            if t.len() >= 4
                && t.len() <= 96
                && !matches!(
                    t,
                    "None" | "True" | "False" | "null" | "undefined" | "true" | "false" | "self" | "this"
                )
            {
                refs.push(t.to_string());
            }
        }
    }
    refs
}

const AMBIENT_MODULE_RECEIVERS: &[&str] = &[
    "os", "sys", "time", "datetime", "date", "random", "secrets", "uuid", "subprocess", "shutil",
    "pickle", "cloudpickle", "dill", "joblib", "h5py", "zarr", "fsspec", "smart_open", "sqlite3",
    "psycopg", "psycopg2", "asyncpg", "pymysql", "pyodbc", "duckdb", "sqlalchemy", "sqlmodel",
    "alembic", "pymongo", "snowflake", "bigquery", "redshift_connector", "clickhouse_connect",
    "databricks", "feast", "pd", "pandas", "pl", "polars", "pq", "pyarrow", "dd", "np", "numpy",
    "torch", "tf", "plt", "matplotlib", "warnings", "requests", "httpx", "urllib", "aiohttp",
    "boto3", "aioboto3", "botocore", "s3fs", "gcsfs", "wr", "mlflow", "wandb", "neptune",
    "datasets", "redis", "aioredis", "valkey", "dotenv", "process", "fs", "fsPromises",
    "child_process", "localStorage", "sessionStorage", "window", "Math", "Date", "crypto", "Bun",
    "Deno", "axios", "got", "ky", "undici", "http", "https", "mongoose", "knex", "drizzle",
    "net", "exec", "viper", "sql", "pgx", "pgxpool", "gorm", "std", "tokio", "env", "rand",
    "reqwest", "ureq", "sqlx", "diesel", "sea_orm", "rusqlite", "aws_config", "File", "System",
    "Application", "DateTime", "NaiveDateTime", "Repo", "Ecto", "Redix", "Req", "HTTPoison",
    "Finch", "Tesla", "Agent", "Cachex", "Process", "GenServer", "Phoenix", "ExAws",
];

fn is_injected_receiver(head: &str, params: &[String], lang: LangKind) -> bool {
    if !head.contains('.') {
        return false;
    }
    let root = head.split('.').next().unwrap_or("").trim();
    if root.is_empty() || AMBIENT_MODULE_RECEIVERS.contains(&root) {
        return false;
    }
    // Instance-injected dependency (`self.db.execute`, `self.s3.put_object`, `this.prisma.user...`)
    if matches!(root, "self" | "this") {
        let rest = head.strip_prefix(root).unwrap_or("").trim_start_matches('.');
        return rest.contains('.');
    }
    // Explicitly passed function parameter (`session.commit()`, `s3.get_object(...)`, `redis.get(...)`,
    // `pool.query(...)`, `tx.insert(...)`, `db.Query(...)`)
    if params.iter().any(|p| p == root) {
        return true;
    }
    // Go receiver methods (`func (s *Store) ...` where `s.db.Query(...)` accesses struct field)
    if lang == LangKind::Go && head.matches('.').count() >= 2 && params.iter().any(|p| p == root) {
        return true;
    }
    false
}

fn detect_effect_node(
    node: Node,
    source: &[u8],
    lang: LangKind,
    params: &[String],
    local_aliases: &HashMap<String, String>,
) -> Option<(EffectKind, EffectDirection, bool, String)> {
    let kind = node.kind();

    // Language-specific global statement
    if lang == LangKind::Python && kind == "global_statement" {
        return Some((
            EffectKind::GlobalState,
            EffectDirection::Write,
            false,
            node.utf8_text(source).ok()?.to_string(),
        ));
    }

    // Elixir bound effect capture: `&Repo.get/2`, `&File.read!/1`
    if lang == LangKind::Elixir
        && let Some(cap) = extract_elixir_capture_target(node, source)
        && let Some(k) = match_effect_call(&cap, &cap, lang)
    {
        let text = node.utf8_text(source).ok()?;
        let dir = infer_direction(&cap, text, k);
        let injected = is_injected_receiver(&cap, params, lang);
        return Some((k, dir, injected, text.to_string()));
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

    // Python `functools.partial(s3.get_object, ...)` -> bound effect at partial site
    if is_call
        && lang == LangKind::Python
        && let Some(target) = extract_partial_target(node, source, lang)
        && let Some(k) = match_effect_call(&target, text, lang)
    {
        let dir = infer_direction(&target, text, k);
        let injected = is_injected_receiver(&target, params, lang);
        return Some((k, dir, injected, text.to_string()));
    }

    // JS/TS `pool.query.bind(pool)` -> bound effect at bind site
    if is_call
        && matches!(
            lang,
            LangKind::TypeScript | LangKind::Tsx | LangKind::JavaScript
        )
        && let Some(target) = extract_bind_target(node, source)
        && let Some(k) = match_effect_call(&target, text, lang)
    {
        let dir = infer_direction(&target, text, k);
        let injected = is_injected_receiver(&target, params, lang);
        return Some((k, dir, injected, text.to_string()));
    }

    let raw_head = if is_call {
        callee_head(node, source, lang).unwrap_or(text)
    } else {
        text
    };

    // Match ambient attribute reads (env / browser storage) without requiring call parens
    if is_attr {
        return match_ambient_attr(raw_head, lang)
            .map(|k| (k, EffectDirection::Read, false, text.to_string()));
    }

    // Resolve simple local alias (`q = session.execute` -> `q(...)`)
    let resolved_owned = local_aliases.get(raw_head.trim()).cloned();
    let head = resolved_owned.as_deref().unwrap_or(raw_head);

    match_effect_call(head, text, lang).map(|k| {
        let dir = infer_direction(head, text, k);
        let injected = is_injected_receiver(head, params, lang);
        (k, dir, injected, text.to_string())
    })
}

fn infer_direction(head: &str, full: &str, kind: EffectKind) -> EffectDirection {
    let low = head.to_ascii_lowercase();
    let full_low = full.to_ascii_lowercase();
    if matches!(kind, EffectKind::Clock | EffectKind::Random) {
        return EffectDirection::Read;
    }
    // AWS SDK v3 `client.send(new <Verb>...Command(...))`
    if low.ends_with(".send") {
        if full_low.contains("new get")
            || full_low.contains("new list")
            || full_low.contains("new query")
            || full_low.contains("new scan")
            || full_low.contains("new describe")
            || full_low.contains("new head")
            || full_low.contains("new receive")
            || full_low.contains("new batchget")
            || full_low.contains("new converse")
        {
            return EffectDirection::Read;
        }
        return EffectDirection::Write;
    }
    let method = low.rsplit(['.', ':']).next().unwrap_or(&low);
    if matches!(
        method,
        "set"
            | "setex"
            | "psetex"
            | "mset"
            | "hset"
            | "hmset"
            | "hdel"
            | "del"
            | "delete"
            | "lpush"
            | "rpush"
            | "lpop"
            | "rpop"
            | "sadd"
            | "srem"
            | "zadd"
            | "zrem"
            | "xadd"
            | "incr"
            | "incrby"
            | "decr"
            | "decrby"
            | "expire"
            | "pexpire"
            | "publish"
            | "truncate"
            | "upsert"
            | "softdelete"
            | "bulkwrite"
            | "invoke"
            | "start_execution"
            | "put_events"
            | "put_record"
            | "put_records"
            | "put_item"
            | "update_item"
            | "delete_item"
            | "batch_write_item"
            | "transact_write_items"
            | "send_message"
            | "send_message_batch"
            | "delete_message"
            | "put_object"
            | "delete_object"
            | "delete_objects"
            | "copy_object"
            | "put_secret_value"
            | "put_parameter"
            | "putobject"
            | "deleteobject"
            | "putitem"
            | "updateitem"
            | "deleteitem"
            | "sendmessage"
    ) {
        return EffectDirection::Write;
    }
    // Match write verbs against the method/function name (not receiver variable names like `charset_path`)
    if method.contains("write")
        || method.contains("save")
        || method.contains("dump")
        || method.contains("insert")
        || method.contains("update")
        || method.contains("delete")
        || method.contains("remove")
        || method.contains("unlink")
        || method.contains("mkdir")
        || method.contains("commit")
        || method.contains("flush")
        || method.contains("rollback")
        || method.contains("merge")
        || method.starts_with("put_")
        || method.starts_with("set_")
        || method.contains("setenv")
        || method.contains("setitem")
        || method.starts_with("log_")
        || low.contains("wandb.log")
        || method.contains("upload")
        || method.starts_with("post")
        || method.contains("broadcast")
        || method.contains("chdir")
        || method.contains("push")
        || method.starts_with("to_")
        || method.starts_with("sink_")
        || method == "add"
        || method == "add_all"
        || method.starts_with("create")
        || method == "savefig"
        || low == "plt.show"
        || low.ends_with("path.append")
        || low.ends_with("path.insert")
        || method == "filterwarnings"
    {
        EffectDirection::Write
    } else {
        EffectDirection::Read
    }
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

            // Warehouses, Lakehouses, Spark, DuckDB, SQLAlchemy / ORMs, Postgres, Redis, DynamoDB & Feature Stores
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
                    | "asyncpg.connect"
                    | "asyncpg.create_pool"
                    | "pymysql.connect"
                    | "pyodbc.connect"
                    | "create_engine"
                    | "create_async_engine"
                    | "sqlalchemy.create_engine"
                    | "sqlalchemy.ext.asyncio.create_async_engine"
                    | "sessionmaker"
                    | "async_sessionmaker"
                    | "Session"
                    | "SessionLocal"
                    | "AsyncSession"
                    | "MongoClient"
                    | "pymongo.MongoClient"
                    | "snowflake.connector.connect"
                    | "bigquery.Client"
                    | "redshift_connector.connect"
                    | "clickhouse_connect.get_client"
                    | "databricks.sql.connect"
                    | "redis.Redis"
                    | "redis.StrictRedis"
                    | "redis.from_url"
                    | "redis.asyncio.Redis"
                    | "redis.asyncio.from_url"
                    | "aioredis.from_url"
                    | "valkey.Valkey"
                    | "valkey.from_url"
                    | "ConnectionPool.from_url"
                    | "FeatureStore"
                    | "spark.sql"
                    | "spark.table"
            ) || h.ends_with(".to_sql")
                || h.ends_with(".execute")
                || h.ends_with(".executemany")
                || h.ends_with(".commit")
                || h.ends_with(".rollback")
                || h.ends_with(".flush")
                || h.ends_with(".scalars")
                || h.ends_with(".scalar")
                || h.ends_with(".scalar_one")
                || h.ends_with(".scalar_one_or_none")
                || h.ends_with(".add_all")
                || h.ends_with(".saveAsTable")
                || h.ends_with(".fetchrow")
                || h.ends_with(".fetchval")
                || h.ends_with(".hget")
                || h.ends_with(".hset")
                || h.ends_with(".hmget")
                || h.ends_with(".hgetall")
                || h.ends_with(".hdel")
                || h.ends_with(".mget")
                || h.ends_with(".mset")
                || h.ends_with(".setex")
                || h.ends_with(".psetex")
                || h.ends_with(".lpush")
                || h.ends_with(".rpush")
                || h.ends_with(".lpop")
                || h.ends_with(".rpop")
                || h.ends_with(".lrange")
                || h.ends_with(".sadd")
                || h.ends_with(".srem")
                || h.ends_with(".smembers")
                || h.ends_with(".zadd")
                || h.ends_with(".zrange")
                || h.ends_with(".xadd")
                || h.ends_with(".xread")
                || h.ends_with(".incrby")
                || h.ends_with(".decrby")
                || h.ends_with(".get_item")
                || h.ends_with(".put_item")
                || h.ends_with(".update_item")
                || h.ends_with(".delete_item")
                || h.ends_with(".batch_get_item")
                || h.ends_with(".batch_write_item")
                || h.ends_with(".transact_write_items")
                || is_named_client_call(
                    h,
                    &["session", "db", "db_session", "conn", "cursor", "tx"],
                    &["add", "delete", "merge", "get", "refresh", "query", "fetch"],
                )
                || is_named_client_call(
                    h,
                    &["redis", "redis_client", "rdb", "cache", "valkey"],
                    &["get", "set", "delete", "exists", "expire", "ttl", "incr", "decr", "publish", "pipeline"],
                )
                || h.starts_with("spark.read.")
                || h.starts_with("SparkSession.builder")
                || h.starts_with("feast.")
                || h.starts_with("alembic.")
                || h.starts_with("sqlmodel.")
                || h.starts_with("wr.athena.")
                || h.starts_with("wr.dynamodb.")
                || h.starts_with("wr.redshift.")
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

            // Network, AWS (`boto3`/`aioboto3`/`botocore`/`awswrangler`), Cloud Storage SDKs, MLOps & Model Hubs
            if h.starts_with("requests.")
                || h.starts_with("httpx.")
                || h.starts_with("urllib.request.")
                || h.starts_with("aiohttp.")
                || h.starts_with("boto3.")
                || h.starts_with("aioboto3.")
                || h.starts_with("botocore.")
                || h.starts_with("wr.s3.")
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
                || h.ends_with(".download_fileobj")
                || h.ends_with(".upload_fileobj")
                || h.ends_with(".get_object")
                || h.ends_with(".put_object")
                || h.ends_with(".delete_object")
                || h.ends_with(".delete_objects")
                || h.ends_with(".copy_object")
                || h.ends_with(".list_objects_v2")
                || h.ends_with(".head_object")
                || h.ends_with(".generate_presigned_url")
                || h.ends_with(".send_message")
                || h.ends_with(".send_message_batch")
                || h.ends_with(".receive_message")
                || h.ends_with(".delete_message")
                || h.ends_with(".put_events")
                || h.ends_with(".put_record")
                || h.ends_with(".put_records")
                || h.ends_with(".get_secret_value")
                || h.ends_with(".put_secret_value")
                || h.ends_with(".get_parameter")
                || h.ends_with(".get_parameters")
                || h.ends_with(".put_parameter")
                || h.ends_with(".assume_role")
                || h.ends_with(".invoke_model")
                || h.ends_with(".converse")
                || h.ends_with(".start_execution")
                || is_named_client_call(
                    h,
                    &["sns", "sns_client", "sqs", "sqs_client", "lambda_client", "bedrock", "s3_client", "s3"],
                    &["publish", "invoke"],
                )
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
            if matches!(h, "dotenv.config" | "Deno.env.get" | "Deno.env.set") {
                return Some(EffectKind::Env);
            }
            if h == "Date.now" || (full.starts_with("new Date(") && full.replace(' ', "") == "new Date()") {
                return Some(EffectKind::Clock);
            }
            if h == "Math.random" || h == "crypto.randomUUID" || h == "crypto.getRandomValues" {
                return Some(EffectKind::Random);
            }
            // Network & AWS SDK v3/v2 (S3, SQS, SNS, Secrets, SSM, KMS, Lambda, EventBridge, Bedrock, STS)
            if h == "fetch"
                || h.starts_with("axios.")
                || h.starts_with("got.")
                || h.starts_with("ky.")
                || h.starts_with("undici.")
                || h.starts_with("http.request")
                || h.starts_with("https.request")
                || matches!(
                    h,
                    "S3Client"
                        | "SQSClient"
                        | "SNSClient"
                        | "SecretsManagerClient"
                        | "SSMClient"
                        | "KMSClient"
                        | "LambdaClient"
                        | "EventBridgeClient"
                        | "BedrockRuntimeClient"
                        | "STSClient"
                        | "KinesisClient"
                )
                || (h.ends_with(".send") && full.contains("Command(") && !full.contains("ItemCommand("))
                || is_named_client_call(
                    h,
                    &[
                        "s3",
                        "s3Client",
                        "sqs",
                        "sqsClient",
                        "sns",
                        "snsClient",
                        "secrets",
                        "secretsClient",
                        "ssm",
                        "ssmClient",
                        "kms",
                        "lambda",
                        "lambdaClient",
                        "bedrock",
                        "eventBridge",
                    ],
                    &[
                        "send",
                        "getObject",
                        "putObject",
                        "deleteObject",
                        "sendMessage",
                        "publish",
                        "getSecretValue",
                        "getParameter",
                        "invoke",
                    ],
                )
            {
                return Some(EffectKind::Network);
            }
            if h.starts_with("fs.")
                || h.starts_with("fsPromises.")
                || h.starts_with("fs.promises.")
                || matches!(
                    h,
                    "Bun.file"
                        | "Bun.write"
                        | "Deno.readTextFile"
                        | "Deno.writeTextFile"
                        | "os.homedir"
                        | "os.tmpdir"
                        | "process.cwd"
                )
                || h.ends_with("readFileSync")
                || h.ends_with("writeFileSync")
                || h.ends_with("readFile")
                || h.ends_with("writeFile")
            {
                return Some(EffectKind::Fs);
            }
            if h.starts_with("child_process.") || matches!(h, "exec" | "execSync" | "spawn" | "spawnSync") {
                return Some(EffectKind::Exec);
            }
            if h.starts_with("localStorage.")
                || h.starts_with("sessionStorage.")
                || h == "process.chdir"
            {
                return Some(EffectKind::GlobalState);
            }
            // DB, ORMs & Caches: Drizzle, Knex, TypeORM, Mongoose, Prisma, Postgres (`pg`/`postgres.js`/`slonik`), Redis (`ioredis`/`node-redis`/`upstash`), DynamoDB
            if h.starts_with("prisma.")
                || h.starts_with("db.")
                || h.starts_with("supabase.")
                || h.starts_with("dataSource.")
                || h.starts_with("entityManager.")
                || h.starts_with("pool.")
                || h.starts_with("redis.")
                || h.starts_with("dynamo.")
                || h.starts_with("mongoose.")
                || h.starts_with("knex.")
                || matches!(
                    h,
                    "knex"
                        | "drizzle"
                        | "postgres"
                        | "createPool"
                        | "createClient"
                        | "Pool"
                        | "Client"
                        | "Database"
                        | "Redis"
                        | "DynamoDBClient"
                        | "DynamoDBDocumentClient"
                        | "getRepository"
                        | "getManager"
                        | "trx"
                )
                || (h.ends_with(".send") && full.contains("ItemCommand("))
                || h.ends_with(".query")
                || h.ends_with(".createQueryBuilder")
                || h.ends_with(".getRepository")
                || h.ends_with(".findOne")
                || h.ends_with(".findById")
                || h.ends_with(".findBy")
                || h.ends_with(".findOneBy")
                || h.ends_with(".findOneAndUpdate")
                || h.ends_with(".findByIdAndUpdate")
                || h.ends_with(".findOneAndDelete")
                || h.ends_with(".insertMany")
                || h.ends_with(".updateOne")
                || h.ends_with(".updateMany")
                || h.ends_with(".deleteOne")
                || h.ends_with(".deleteMany")
                || h.ends_with(".bulkWrite")
                || h.ends_with(".countDocuments")
                || h.ends_with(".softDelete")
                || h.ends_with(".hget")
                || h.ends_with(".hset")
                || h.ends_with(".hmget")
                || h.ends_with(".hgetall")
                || h.ends_with(".mget")
                || h.ends_with(".mset")
                || h.ends_with(".setex")
                || h.ends_with(".psetex")
                || h.ends_with(".lpush")
                || h.ends_with(".rpush")
                || h.ends_with(".zadd")
                || h.ends_with(".zrange")
                || h.ends_with(".xadd")
                || h.ends_with(".smembers")
                || is_named_client_call(
                    h,
                    &[
                        "db",
                        "tx",
                        "trx",
                        "knex",
                        "pool",
                        "client",
                        "prisma",
                        "dataSource",
                        "entityManager",
                        "em",
                        "repo",
                        "repository",
                        "dynamo",
                        "ddb",
                        "docClient",
                    ],
                    &[
                        "select",
                        "insert",
                        "update",
                        "delete",
                        "del",
                        "execute",
                        "transaction",
                        "raw",
                        "save",
                        "upsert",
                        "remove",
                        "find",
                        "aggregate",
                        "send",
                    ],
                )
                || is_named_client_call(
                    h,
                    &["redis", "redisClient", "ioredis", "cache", "upstash"],
                    &["get", "set", "del", "exists", "expire", "ttl", "incr", "decr", "publish", "pipeline", "multi"],
                )
            {
                return Some(EffectKind::Db);
            }
            None
        }
        LangKind::Go => {
            if matches!(h, "os.Getenv" | "os.LookupEnv" | "os.Environ" | "os.Setenv")
                || h.starts_with("viper.Get")
            {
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
                    | "os.Getwd"
            ) {
                return Some(EffectKind::Fs);
            }
            if matches!(
                h,
                "http.Get"
                    | "http.Post"
                    | "http.PostForm"
                    | "http.Head"
                    | "config.LoadDefaultConfig"
                    | "s3.NewFromConfig"
                    | "sqs.NewFromConfig"
                    | "sns.NewFromConfig"
                    | "secretsmanager.NewFromConfig"
            ) || h.starts_with("net.Dial")
                || h.ends_with(".Do")
                || h.ends_with(".GetObject")
                || h.ends_with(".PutObject")
                || h.ends_with(".DeleteObject")
                || h.ends_with(".SendMessage")
                || h.ends_with(".GetSecretValue")
            {
                return Some(EffectKind::Network);
            }
            if matches!(h, "exec.Command" | "exec.CommandContext") {
                return Some(EffectKind::Exec);
            }
            if matches!(
                h,
                "sql.Open"
                    | "pgx.Connect"
                    | "pgxpool.New"
                    | "gorm.Open"
                    | "redis.NewClient"
                    | "redis.NewClusterClient"
                    | "redis.ParseURL"
                    | "dynamodb.NewFromConfig"
            ) || (h.ends_with(".Query") && !is_go_url_receiver(h))
                || h.ends_with(".QueryRow")
                || h.ends_with(".QueryContext")
                || h.ends_with(".Exec")
                || h.ends_with(".ExecContext")
                || h.ends_with(".GetItem")
                || h.ends_with(".PutItem")
                || h.ends_with(".UpdateItem")
                || h.ends_with(".DeleteItem")
                || is_named_client_call(h, &["rdb", "redis", "redisClient", "cache"], &["Get", "Set", "Del", "HGet", "HSet", "Publish"])
            {
                return Some(EffectKind::Db);
            }
            if h == "os.Chdir" {
                return Some(EffectKind::GlobalState);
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
                    | "env::current_dir"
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
                    | "tokio::fs::read"
                    | "tokio::fs::read_to_string"
                    | "tokio::fs::write"
                    | "File::open"
                    | "File::create"
            ) {
                return Some(EffectKind::Fs);
            }
            if h.starts_with("reqwest::")
                || h.starts_with("ureq::")
                || h.starts_with("std::net::")
                || h.starts_with("aws_config::")
                || h.starts_with("aws_sdk_s3::")
                || h.starts_with("aws_sdk_sqs::")
                || h.starts_with("aws_sdk_sns::")
                || h.starts_with("aws_sdk_secretsmanager::")
                || h.ends_with(".get_object")
                || h.ends_with(".put_object")
                || h.ends_with(".send_message")
            {
                return Some(EffectKind::Network);
            }
            if matches!(
                h,
                "Command::new" | "std::process::Command::new" | "tokio::process::Command::new"
            ) {
                return Some(EffectKind::Exec);
            }
            if h.starts_with("sqlx::")
                || h.starts_with("diesel::")
                || h.starts_with("sea_orm::")
                || h.starts_with("redis::")
                || h.starts_with("deadpool_redis::")
                || h.starts_with("aws_sdk_dynamodb::")
                || h == "Connection::open"
                || h == "rusqlite::Connection::open"
            {
                return Some(EffectKind::Db);
            }
            if h == "env::set_current_dir" || h == "std::env::set_current_dir" {
                return Some(EffectKind::GlobalState);
            }
            None
        }
        LangKind::Elixir => {
            if matches!(
                h,
                "System.get_env"
                    | "System.fetch_env"
                    | "System.fetch_env!"
                    | "System.put_env"
                    | "Application.get_env"
                    | "Application.fetch_env"
                    | "Application.fetch_env!"
                    | "Application.put_env"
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
            if h.starts_with("Req.")
                || h.starts_with("HTTPoison.")
                || h.starts_with("Finch.")
                || h.starts_with("Tesla.")
                || h.starts_with("ExAws.")
            {
                return Some(EffectKind::Network);
            }
            if matches!(h, "System.cmd" | "Port.open") {
                return Some(EffectKind::Exec);
            }
            if h.starts_with("Repo.")
                || h.contains(".Repo.")
                || h.starts_with("Ecto.Adapters.SQL.")
                || h.starts_with("Redix.")
                || h.starts_with(":mnesia.")
            {
                return Some(EffectKind::Db);
            }
            if h.starts_with(":ets.")
                || h.starts_with("Agent.")
                || h.starts_with("Cachex.")
                || h.starts_with("Process.get")
                || h.starts_with("Process.put")
                || h.starts_with("GenServer.call")
                || h.starts_with("GenServer.cast")
                || h.starts_with("Phoenix.PubSub.broadcast")
            {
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

fn is_go_url_receiver(head: &str) -> bool {
    let recv = head
        .strip_suffix(".Query")
        .unwrap_or("")
        .rsplit('.')
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    matches!(
        recv.as_str(),
        "u" | "url" | "uri" | "parsed" | "parsedurl" | "rawurl" | "location" | "endpoint" | "requrl"
    ) || recv.ends_with("url")
        || recv.ends_with("uri")
}

fn is_named_client_call(head: &str, clients: &[&str], methods: &[&str]) -> bool {
    let mut parts = head.rsplit('.');
    let Some(method) = parts.next() else {
        return false;
    };
    let Some(receiver) = parts.next() else {
        return false;
    };
    let recv_low = receiver.to_ascii_lowercase();
    let meth_low = method.to_ascii_lowercase();
    clients.iter().any(|c| recv_low == c.to_ascii_lowercase())
        && methods.iter().any(|m| meth_low == m.to_ascii_lowercase())
}

fn is_js_route_handler_arg(node: Node, source: &[u8]) -> bool {
    let Some(args) = node.parent() else {
        return false;
    };
    if args.kind() != "arguments" {
        return false;
    }
    let Some(call) = args.parent() else {
        return false;
    };
    if call.kind() != "call_expression" {
        return false;
    }
    let Some(head) = call
        .child_by_field_name("function")
        .and_then(|n| n.utf8_text(source).ok())
    else {
        return false;
    };
    let h = head.trim();
    is_named_client_call(
        h,
        &[
            "app", "router", "fastify", "server", "hono", "koa", "cron", "worker", "queue",
            "bus", "events",
        ],
        &[
            "get",
            "post",
            "put",
            "patch",
            "delete",
            "all",
            "use",
            "route",
            "schedule",
            "process",
            "subscribe",
            "handle",
        ],
    )
}

fn is_shell_decorated_or_route_handler(node: Node, source: &[u8], lang: LangKind) -> bool {
    match lang {
        LangKind::Python => {
            if let Some(p) = node.parent()
                && p.kind() == "decorated_definition"
            {
                let mut c = p.walk();
                for ch in p.children(&mut c) {
                    if ch.kind() == "decorator"
                        && let Ok(txt) = ch.utf8_text(source)
                    {
                        let low = txt.to_ascii_lowercase();
                        if low.contains(".get(")
                            || low.contains(".post(")
                            || low.contains(".put(")
                            || low.contains(".patch(")
                            || low.contains(".delete(")
                            || low.contains(".websocket(")
                            || low.contains(".route(")
                            || low.contains(".api_route(")
                            || low.contains(".on_event(")
                            || low.contains(".middleware(")
                            || low.contains("celery.task")
                            || low.contains("shared_task")
                            || low.starts_with("@flow")
                            || low.starts_with("@task")
                            || low.contains("click.command")
                            || low.contains("typer.command")
                        {
                            return true;
                        }
                    }
                }
            }
            false
        }
        LangKind::TypeScript | LangKind::Tsx | LangKind::JavaScript => {
            if matches!(node.kind(), "arrow_function" | "function_expression")
                && is_js_route_handler_arg(node, source)
            {
                return true;
            }
            // NestJS / decorator-annotated controller methods (`@Get()`, `@Post()`, `@Cron(...)`)
            if node.kind() == "method_definition" {
                let mut cur = node.prev_sibling();
                while let Some(sib) = cur {
                    if sib.kind() == "decorator"
                        && let Ok(txt) = sib.utf8_text(source)
                    {
                        let low = txt.to_ascii_lowercase();
                        if low.starts_with("@get")
                            || low.starts_with("@post")
                            || low.starts_with("@put")
                            || low.starts_with("@patch")
                            || low.starts_with("@delete")
                            || low.starts_with("@cron")
                            || low.starts_with("@eventpattern")
                            || low.starts_with("@messagepattern")
                            || low.starts_with("@process")
                        {
                            return true;
                        }
                        cur = sib.prev_sibling();
                    } else {
                        break;
                    }
                }
            }
            false
        }
        _ => false,
    }
}

fn extract_params_and_di(node: Node, source: &[u8], lang: LangKind) -> (Vec<String>, Vec<String>) {
    let mut params = Vec::new();
    let mut di_providers = Vec::new();

    match lang {
        LangKind::Python => {
            if let Some(pnode) = node.child_by_field_name("parameters") {
                collect_python_params_and_depends(pnode, source, &mut params, &mut di_providers);
            }
        }
        LangKind::TypeScript | LangKind::Tsx | LangKind::JavaScript => {
            if let Some(pnode) = node.child_by_field_name("parameters") {
                collect_ident_params(pnode, source, &mut params);
            } else if let Some(pnode) = node.child_by_field_name("parameter")
                && let Ok(t) = pnode.utf8_text(source)
            {
                let s = t.trim();
                if !s.is_empty() && s != "this" {
                    params.push(s.to_string());
                }
            }
        }
        LangKind::Go => {
            if let Some(recv) = node.child_by_field_name("receiver") {
                collect_go_params(recv, source, &mut params);
            }
            if let Some(pnode) = node.child_by_field_name("parameters") {
                collect_go_params(pnode, source, &mut params);
            }
        }
        LangKind::Rust => {
            if let Some(pnode) = node.child_by_field_name("parameters") {
                let mut c = pnode.walk();
                for ch in pnode.named_children(&mut c) {
                    if ch.kind() == "parameter"
                        && let Some(pat) = ch.child_by_field_name("pattern")
                        && let Ok(t) = pat.utf8_text(source)
                    {
                        let s = t.trim().trim_start_matches("mut ").trim();
                        if !s.is_empty() && s != "self" && !s.contains('(') {
                            params.push(s.to_string());
                        }
                    }
                }
            }
        }
        LangKind::Elixir => {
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
                        let mut hc = head.walk();
                        for hch in head.children(&mut hc) {
                            if hch.kind() == "arguments" {
                                let mut ac = hch.walk();
                                for a in hch.named_children(&mut ac) {
                                    if a.kind() == "identifier"
                                        && let Ok(t) = a.utf8_text(source)
                                    {
                                        params.push(t.trim().to_string());
                                    }
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    (params, di_providers)
}

fn collect_python_params_and_depends(
    pnode: Node,
    source: &[u8],
    params: &mut Vec<String>,
    di_providers: &mut Vec<String>,
) {
    let mut c = pnode.walk();
    for ch in pnode.named_children(&mut c) {
        let pname = match ch.kind() {
            "identifier" => ch.utf8_text(source).ok().map(str::trim),
            "typed_parameter" | "default_parameter" | "typed_default_parameter" => {
                ch.child_by_field_name("name")
                    .or_else(|| ch.named_child(0))
                    .and_then(|n| n.utf8_text(source).ok())
                    .map(str::trim)
            }
            _ => None,
        };
        if let Some(name) = pname
            && !name.is_empty()
            && !matches!(name, "self" | "cls")
        {
            params.push(name.to_string());
        }
        // Scan parameter defaults & Annotated[..., Depends(provider)] for FastAPI DI providers
        extract_fastapi_depends(ch, source, di_providers);
    }
}

fn extract_fastapi_depends(node: Node, source: &[u8], di_providers: &mut Vec<String>) {
    if node.kind() == "call"
        && let Some(head) = node
            .child_by_field_name("function")
            .and_then(|n| n.utf8_text(source).ok())
    {
        let h = head.trim();
        if matches!(
            h,
            "Depends" | "fastapi.Depends" | "Security" | "fastapi.Security"
        ) && let Some(args) = node.child_by_field_name("arguments")
            && let Some(first) = args.named_child(0)
            && matches!(first.kind(), "identifier" | "attribute")
            && let Ok(t) = first.utf8_text(source)
        {
            let prov = t.trim();
            if !prov.is_empty() && !di_providers.iter().any(|x| x == prov) {
                di_providers.push(prov.to_string());
            }
            return;
        }
    }
    let mut c = node.walk();
    for ch in node.children(&mut c) {
        extract_fastapi_depends(ch, source, di_providers);
    }
}

fn collect_ident_params(pnode: Node, source: &[u8], params: &mut Vec<String>) {
    let mut c = pnode.walk();
    for ch in pnode.named_children(&mut c) {
        let target = match ch.kind() {
            "identifier" => Some(ch),
            "required_parameter" | "optional_parameter" => ch.child_by_field_name("pattern").or_else(|| ch.named_child(0)),
            "assignment_pattern" => ch.child_by_field_name("left"),
            "rest_pattern" => ch.named_child(0),
            _ => None,
        };
        if let Some(t) = target
            && t.kind() == "identifier"
            && let Ok(txt) = t.utf8_text(source)
        {
            let s = txt.trim();
            if !s.is_empty() && s != "this" {
                params.push(s.to_string());
            }
        }
    }
}

fn collect_go_params(pnode: Node, source: &[u8], params: &mut Vec<String>) {
    let mut c = pnode.walk();
    for ch in pnode.named_children(&mut c) {
        if ch.kind() == "parameter_declaration" {
            let mut pc = ch.walk();
            for pch in ch.named_children(&mut pc) {
                if pch.kind() == "identifier"
                    && let Ok(txt) = pch.utf8_text(source)
                {
                    let s = txt.trim();
                    if !s.is_empty() && s != "_" {
                        params.push(s.to_string());
                    }
                }
            }
        }
    }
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
                ) || is_js_route_handler_arg(node, source);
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
            } else if is_js_route_handler_arg(node, source)
                && let Some(call) = node.parent().and_then(|p| p.parent())
                && let Some(head) = call
                    .child_by_field_name("function")
                    .and_then(|n| n.utf8_text(source).ok())
            {
                let route_arg = call
                    .child_by_field_name("arguments")
                    .and_then(|a| a.named_child(0))
                    .and_then(|a| a.utf8_text(source).ok())
                    .map(|s| s.trim_matches(|c| c == '"' || c == '\'' || c == '`'))
                    .unwrap_or("handler");
                format!("{}({})", head.trim(), compact(route_arg, 28))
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
