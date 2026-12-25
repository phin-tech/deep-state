use std::fmt::Write as _;

use crate::model::{LayerRole, LeakSeverity, ScanResult};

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
        "{:<10} {:>5}  {:>5}  {:>6}  {:<18}  LOCATION",
        "KIND", "SCORE", "DEPTH", "TAINT", "EFFECTS"
    );
    let _ = writeln!(out, "{}", "-".repeat(92));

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
            "{:<10} {:>5.1}  {:>5}  {:>6}  {:<18}  {}:{} ({})",
            role_tag,
            l.score,
            l.depth,
            l.tainted_callers,
            truncate(&effs, 18),
            l.file,
            l.start_line,
            l.function
        );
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
        "| Layer | Score | Depth | Tainted | Effects | Function | Example Call Chain |"
    );
    let _ = writeln!(out, "| :--- | ---: | ---: | ---: | :--- | :--- | :--- |");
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
            "| {} | **{:.1}** | {} | {} | {} | `{}:{}` (`{}`) | {} |",
            layer, l.score, l.depth, l.tainted_callers, effs, l.file, l.start_line, l.function, chain
        );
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
