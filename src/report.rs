use std::collections::BTreeSet;
use std::fmt::Write as _;

use crate::model::{InferredModuleRole, LayerRole, LeakSeverity, ScanResult};

pub const ISSUE_MARKER: &str = "<!-- deep-state-report -->";

pub fn render_table(scan: &ScanResult, top: usize) -> String {
    let mut out = String::new();
    let s = &scan.summary;
    let _ = writeln!(
        out,
        "🕵️ deep-state scan: {}  ({} @ {})",
        scan.meta.repo, scan.meta.branch, scan.meta.commit
    );
    let _ = writeln!(
        out,
        "   Files: {} | Functions: {} | Pure: {} | Direct Impure: {} | Transitively Tainted: {} | Core Purity: {:.1}%",
        s.total_files,
        s.total_functions,
        s.pure_functions,
        s.direct_impure_functions,
        s.transitively_tainted_functions,
        s.core_purity_pct
    );
    let _ = writeln!(out);

    let shown: Vec<_> = scan.leaks.iter().take(top).collect();
    if shown.is_empty() {
        let _ = writeln!(
            out,
            "✅ No buried external state or core boundary violations detected (min_depth={}).",
            scan.meta.min_depth
        );
        return out;
    }

    let _ = writeln!(
        out,
        "{:<10} {:>5}  {:>5}  {:>6}  {:>5}  {:<18}  LOCATION",
        "KIND", "SCORE", "DEPTH", "TAINT", "FREED", "EFFECTS"
    );
    let _ = writeln!(out, "{}", "-".repeat(98));

    for l in shown {
        let role_tag = if l.severity == LeakSeverity::Warning {
            "🟡 DI"
        } else {
            match l.role {
                LayerRole::Core => "🔴 CORE",
                LayerRole::Neutral => "🟠 DEEP",
                LayerRole::Shell => "🔵 SHELL",
            }
        };
        let effs = l
            .effect_kinds
            .iter()
            .map(|k| k.label())
            .collect::<Vec<_>>()
            .join(",");
        let _ = writeln!(
            out,
            "{:<10} {:>5.1}  {:>5}  {:>6}  {:>5}  {:<18}  {}:{} ({})",
            role_tag,
            l.score,
            l.depth,
            l.tainted_callers,
            l.freed_if_hoisted,
            truncate(&effs, 18),
            l.file,
            l.start_line,
            l.function
        );
        if !l.freed_modules.is_empty() {
            let _ = writeln!(
                out,
                "           └─ frees module(s): {}",
                l.freed_modules.join(", ")
            );
        }
        if l.example_chain.len() >= 2 {
            let _ = writeln!(out, "           └─ chain: {}", l.example_chain.join(" -> "));
        }
        if let Some(first_eff) = l.effects.first() {
            let _ = writeln!(
                out,
                "           └─ L{} [{}]: `{}`",
                first_eff.line, first_eff.kind, first_eff.expr
            );
        }
        let _ = writeln!(out, "           └─ fix: {}", l.injection_hint);
    }

    let _ = writeln!(
        out,
        "\nSummary: {} deep leak(s) ({} core violations, {} DI warnings) · env:{} clock:{} db:{} net:{} fs:{} exec:{} rand:{} global:{}",
        s.deep_leaks,
        s.core_violations,
        s.di_warnings,
        s.effects_by_kind.env,
        s.effects_by_kind.clock,
        s.effects_by_kind.db,
        s.effects_by_kind.network,
        s.effects_by_kind.fs,
        s.effects_by_kind.exec,
        s.effects_by_kind.random,
        s.effects_by_kind.global_state,
    );
    out
}

pub fn render_markdown(scan: &ScanResult, top: usize) -> String {
    let mut out = String::new();
    let s = &scan.summary;
    let _ = writeln!(out, "{ISSUE_MARKER}");
    let _ = writeln!(out, "# 🕵️ Deep State Report — `{}`\n", scan.meta.repo);
    let _ = writeln!(
        out,
        "> Branch: `{}` · Commit: `{}` · Core Purity: **{:.1}%** · Findings: **{}** ({} core violations, {} DI warnings) · Transitively Tainted Functions: **{}**\n",
        scan.meta.branch,
        scan.meta.commit,
        s.core_purity_pct,
        s.deep_leaks,
        s.core_violations,
        s.di_warnings,
        s.transitively_tainted_functions
    );
    let _ = writeln!(
        out,
        "> **Why push state to the shell?** When a leaf helper 3 calls deep reads `env`, `clock`, `db`, or `fs`, every caller above it becomes impure and hard to unit-test without mocks. Injecting that value at the imperative shell frees the entire chain.\n"
    );

    let shown: Vec<_> = scan.leaks.iter().take(top).collect();
    if shown.is_empty() {
        let _ = writeln!(out, "✅ No buried state or core boundary violations detected.");
        return out;
    }

    let _ = writeln!(
        out,
        "| Layer | Score | Depth | Tainted | Freed | Effects | Function | Example Call Chain |"
    );
    let _ = writeln!(out, "| :--- | ---: | ---: | ---: | ---: | :--- | :--- | :--- |");
    for l in shown {
        let layer = if l.severity == LeakSeverity::Warning {
            "🟡 DI Warn"
        } else {
            match l.role {
                LayerRole::Core => "🔴 Core",
                LayerRole::Neutral => "🟠 Deep",
                LayerRole::Shell => "🔵 Shell",
            }
        };
        let effs = l
            .effect_kinds
            .iter()
            .map(|k| format!("`{}`", k.label()))
            .collect::<Vec<_>>()
            .join(" ");
        let chain = if l.example_chain.len() >= 2 {
            format!("`{}`", l.example_chain.join(" -> "))
        } else {
            "—".into()
        };
        let _ = writeln!(
            out,
            "| {} | **{:.1}** | {} | {} | {} | {} | `{}:{}` (`{}`) | {} |",
            layer, l.score, l.depth, l.tainted_callers, l.freed_if_hoisted, effs, l.file, l.start_line, l.function, chain
        );
    }
    out
}

pub fn render_boundaries_table(scan: &ScanResult, top: usize) -> String {
    let mut out = String::new();
    let s = &scan.summary;
    let _ = writeln!(
        out,
        "🧭 deep-state inferred boundaries: {}  ({} @ {})",
        scan.meta.repo, scan.meta.branch, scan.meta.commit
    );
    let _ = writeln!(
        out,
        "   Shell: {} | Pure Core: {} | I/O Adapters: {} | Mixed (crossing): {} | Cross-Boundary Edges: {}\n",
        s.inferred_shell_files,
        s.inferred_core_files,
        s.inferred_adapter_files,
        s.inferred_mixed_files,
        s.boundary_crossings
    );

    for (title, role) in [
        ("🟠 MIXED / CROSSING THE LINE", InferredModuleRole::Mixed),
        ("🔌 I/O ADAPTERS (edge wrappers)", InferredModuleRole::IoAdapter),
        ("🔵 IMPERATIVE SHELL (entrypoints)", InferredModuleRole::Shell),
        ("🟢 PURE CORE (sample)", InferredModuleRole::PureCore),
    ] {
        let list: Vec<_> = scan
            .modules
            .iter()
            .filter(|m| m.inferred_role == role)
            .take(15)
            .collect();
        if list.is_empty() {
            continue;
        }
        let _ = writeln!(out, "{title}:");
        for m in list {
            let _ = writeln!(
                out,
                "   {:<48}  pure:{:>3}/{:<3}  in:{:>2} out:{:>2}  {}",
                truncate(&m.file, 48),
                m.pure_functions,
                m.total_functions,
                m.inbound_modules,
                m.outbound_modules,
                m.reason
            );
        }
        let _ = writeln!(out);
    }

    if !scan.crossings.is_empty() {
        let _ = writeln!(out, "⚡ TOP BOUNDARY CROSSINGS (Core/Mixed -> Impure Callee):");
        for c in scan.crossings.iter().take(top) {
            let effs = c
                .effects
                .iter()
                .map(|k| k.label())
                .collect::<Vec<_>>()
                .join(",");
            let _ = writeln!(
                out,
                "   {} ({}) -> {} ({}) [{} -> {}]",
                c.from_file,
                c.from_function,
                c.to_file,
                c.to_function,
                c.to_role.label(),
                effs
            );
        }
    }
    out
}

pub fn render_boundaries_md(scan: &ScanResult, top: usize) -> String {
    let mut out = String::new();
    let s = &scan.summary;
    let _ = writeln!(out, "# 🧭 Inferred Architecture Boundaries — `{}`\n", scan.meta.repo);
    let _ = writeln!(
        out,
        "> Shell: **{}** · Pure Core: **{}** · I/O Adapters: **{}** · Mixed: **{}** · Crossings: **{}**\n",
        s.inferred_shell_files,
        s.inferred_core_files,
        s.inferred_adapter_files,
        s.inferred_mixed_files,
        s.boundary_crossings
    );
    if !scan.crossings.is_empty() {
        let _ = writeln!(out, "## Top Boundary Crossings\n");
        let _ = writeln!(out, "| Caller (Core/Mixed) | Callee (Impure) | Callee Role | Effects |");
        let _ = writeln!(out, "| :--- | :--- | :--- | :--- |");
        for c in scan.crossings.iter().take(top) {
            let effs = c
                .effects
                .iter()
                .map(|k| format!("`{}`", k.label()))
                .collect::<Vec<_>>()
                .join(" ");
            let _ = writeln!(
                out,
                "| `{}` (`{}`) | `{}` (`{}`) | `{}` | {} |",
                c.from_file, c.from_function, c.to_file, c.to_function, c.to_role.label(), effs
            );
        }
    }
    out
}

pub fn render_suggested_config(scan: &ScanResult) -> String {
    // Group direct files per directory and also track subtree roles so we NEVER emit
    // overlapping parent/child `**` globs across `shell_paths` and `core_paths`.
    use std::collections::BTreeMap;

    #[derive(Default)]
    struct DirRoles {
        direct_shell: usize,
        direct_core: usize,
        direct_mixed: usize,
        subtree_shell: usize,
        subtree_core: usize,
        subtree_mixed: usize,
    }

    let mut dirs: BTreeMap<String, DirRoles> = BTreeMap::new();
    for m in &scan.modules {
        let Some((dir, _)) = m.file.rsplit_once('/') else {
            continue;
        };
        let is_shell = matches!(
            m.inferred_role,
            InferredModuleRole::Shell | InferredModuleRole::IoAdapter
        );
        let is_core = m.inferred_role == InferredModuleRole::PureCore;

        let e = dirs.entry(dir.to_string()).or_default();
        if is_shell {
            e.direct_shell += 1;
        } else if is_core {
            e.direct_core += 1;
        } else {
            e.direct_mixed += 1;
        }

        // Propagate counts to every ancestor directory
        let mut cur = dir;
        loop {
            let ae = dirs.entry(cur.to_string()).or_default();
            if is_shell {
                ae.subtree_shell += 1;
            } else if is_core {
                ae.subtree_core += 1;
            } else {
                ae.subtree_mixed += 1;
            }
            match cur.rsplit_once('/') {
                Some((parent, _)) => cur = parent,
                None => break,
            }
        }
    }

    let mut shell_globs: BTreeSet<String> = BTreeSet::new();
    let mut core_globs: BTreeSet<String> = BTreeSet::new();

    for (dir, r) in &dirs {
        // Pure-shell subtree (no core files anywhere beneath `dir`) -> safe to collapse to `dir/**`
        if r.subtree_shell > 0 && r.subtree_core == 0 && r.subtree_mixed == 0 {
            let covered_by_parent = shell_globs.iter().any(|g| {
                g.strip_suffix("/**")
                    .map(|p| dir.starts_with(&format!("{p}/")))
                    .unwrap_or(false)
            });
            if !covered_by_parent {
                shell_globs.insert(format!("{dir}/**"));
            }
            continue;
        }
        // Pure-core subtree (no shell/adapter/mixed files anywhere beneath `dir`) -> safe to collapse to `dir/**`
        if r.subtree_core > 0 && r.subtree_shell == 0 && r.subtree_mixed == 0 {
            let covered_by_parent = core_globs.iter().any(|g| {
                g.strip_suffix("/**")
                    .map(|p| dir.starts_with(&format!("{p}/")))
                    .unwrap_or(false)
            });
            if !covered_by_parent {
                core_globs.insert(format!("{dir}/**"));
            }
            continue;
        }
        // Mixed subtree: only emit non-recursive `dir/*` if ALL direct files in `dir` share one role
        if r.direct_shell > 0 && r.direct_core == 0 && r.direct_mixed == 0 {
            shell_globs.insert(format!("{dir}/*"));
        } else if r.direct_core > 0 && r.direct_shell == 0 && r.direct_mixed == 0 {
            core_globs.insert(format!("{dir}/*"));
        }
    }

    let mut out = String::new();
    let _ = writeln!(out, "# Auto-inferred starter .deepstate.yaml for {}", scan.meta.repo);
    let _ = writeln!(out, "# (Non-overlapping globs: `dir/**` = homogeneous subtree, `dir/*` = direct files only)");
    let _ = writeln!(out, "min_depth: {}", scan.meta.min_depth);
    let _ = writeln!(out, "shell_paths:");
    for d in shell_globs.iter().take(25) {
        let _ = writeln!(out, "  - \"{d}\"");
    }
    let _ = writeln!(out, "core_paths:");
    for d in core_globs.iter().take(25) {
        let _ = writeln!(out, "  - \"{d}\"");
    }
    out
}

fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        s.to_string()
    } else {
        let mut out: String = s.chars().take(max.saturating_sub(1)).collect();
        out.push('…');
        out
    }
}
