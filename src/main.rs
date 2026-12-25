mod analyze;
mod config;
mod graph;
mod html;
mod model;
mod report;

use anyhow::{Context, Result};
use chrono::Utc;
use clap::{Parser, Subcommand, ValueEnum};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

use crate::config::Config;
use crate::model::{SCHEMA_VERSION, ScanMeta, ScanResult};

#[derive(Parser)]
#[command(
    name = "deep-state",
    version,
    about = "Detect external state and side effects buried deep in call chains (Functional Core, Imperative Shell analyzer)"
)]
struct Cli {
    /// Repository path (defaults to current directory)
    #[arg(long, global = true, default_value = ".")]
    path: PathBuf,

    /// Explicit path to .deepstate.yaml
    #[arg(long, global = true)]
    config: Option<PathBuf>,

    #[command(subcommand)]
    command: Option<Commands>,
}

#[derive(Clone, Copy, ValueEnum)]
enum OutputFormat {
    Table,
    Md,
    Json,
    Html,
}

#[derive(Subcommand)]
enum Commands {
    /// Scan repository call chains for buried external state & core boundary violations
    Scan {
        /// Minimum call depth from shell boundary to flag (default from config: 2)
        #[arg(long)]
        min_depth: Option<usize>,
        /// Max findings shown in table/markdown
        #[arg(long)]
        top: Option<usize>,
        /// Include test files in analysis
        #[arg(long)]
        include_tests: bool,
        /// Primary output format (table, md, json, html)
        #[arg(long, value_enum, default_value_t = OutputFormat::Table)]
        format: OutputFormat,
        /// Write primary output to file
        #[arg(long)]
        output: Option<PathBuf>,
        /// Also write offline interactive HTML dashboard to this path
        #[arg(long)]
        html: Option<PathBuf>,
        /// Also write canonical JSON report to this path
        #[arg(long)]
        json: Option<PathBuf>,
        /// Exit non-zero if any core boundary violation is found
        #[arg(long)]
        fail_on_core_violations: bool,
    },
    /// Infer module boundaries (Shell, Pure Core, I/O Adapters, Mixed) and cross-boundary edges
    Boundaries {
        /// Output format (table, md, json)
        #[arg(long, value_enum, default_value_t = OutputFormat::Table)]
        format: OutputFormat,
        /// Print a starter .deepstate.yaml inferred from the repo call graph
        #[arg(long)]
        suggest_config: bool,
        /// Include test files in analysis
        #[arg(long)]
        include_tests: bool,
        /// Max crossings shown in table/markdown
        #[arg(long, default_value_t = 25)]
        top: usize,
    },
}

fn main() -> ExitCode {
    match run() {
        Ok(code) => code,
        Err(e) => {
            eprintln!("error: {e:#}");
            ExitCode::from(2)
        }
    }
}

fn run() -> Result<ExitCode> {
    let cli = Cli::parse();
    let repo_root = fs::canonicalize(&cli.path)
        .with_context(|| format!("failed to resolve path {}", cli.path.display()))?;
    let mut cfg = Config::load(&repo_root, cli.config.as_deref())?;

    if let Some(Commands::Boundaries {
        format,
        suggest_config,
        include_tests,
        top,
    }) = cli.command
    {
        if include_tests {
            cfg.include_tests = true;
        }
        let paths = cfg.compile_paths()?;
        let files = analyze::discover_files(&repo_root, &cfg, &paths)?;
        let nodes = analyze::extract_repo_functions(&repo_root, &files, &paths);
        let analysis = graph::analyze_call_graph(&nodes, files.len(), cfg.min_depth);
        let now = Utc::now();
        let (commit, branch) = git_meta(&repo_root);
        let repo_name = repo_root
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| "repo".into());
        let scan = ScanResult {
            schema_version: SCHEMA_VERSION,
            meta: ScanMeta {
                date: now.format("%Y-%m-%d").to_string(),
                generated_at: now.to_rfc3339(),
                repo: repo_name,
                commit,
                branch,
                min_depth: cfg.min_depth,
            },
            summary: analysis.summary,
            leaks: analysis.leaks,
            modules: analysis.modules,
            crossings: analysis.crossings,
        };
        if suggest_config {
            print!("{}", report::render_suggested_config(&scan));
            return Ok(ExitCode::SUCCESS);
        }
        let rendered = match format {
            OutputFormat::Json => serde_json::to_string_pretty(&scan)? + "\n",
            OutputFormat::Html => html::render_html(&scan)?,
            OutputFormat::Md => report::render_boundaries_md(&scan, top),
            OutputFormat::Table => report::render_boundaries_table(&scan, top),
        };
        print!("{rendered}");
        return Ok(ExitCode::SUCCESS);
    }

    let (min_depth, top, include_tests, format, output, html_out, json_out, fail_core) =
        match cli.command {
            Some(Commands::Scan {
                min_depth,
                top,
                include_tests,
                format,
                output,
                html,
                json,
                fail_on_core_violations,
            }) => (
                min_depth,
                top,
                include_tests,
                format,
                output,
                html,
                json,
                fail_on_core_violations,
            ),
            _ => (None, None, false, OutputFormat::Table, None, None, None, false),
        };

    if let Some(d) = min_depth {
        cfg.min_depth = d;
    }
    if include_tests {
        cfg.include_tests = true;
    }
    let top_n = top.unwrap_or(cfg.top);
    let paths = cfg.compile_paths()?;

    let files = analyze::discover_files(&repo_root, &cfg, &paths)?;
    let nodes = analyze::extract_repo_functions(&repo_root, &files, &paths);
    let analysis = graph::analyze_call_graph(&nodes, files.len(), cfg.min_depth);

    let now = Utc::now();
    let (commit, branch) = git_meta(&repo_root);
    let repo_name = repo_root
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "repo".into());

    let scan = ScanResult {
        schema_version: SCHEMA_VERSION,
        meta: ScanMeta {
            date: now.format("%Y-%m-%d").to_string(),
            generated_at: now.to_rfc3339(),
            repo: repo_name,
            commit,
            branch,
            min_depth: cfg.min_depth,
        },
        summary: analysis.summary,
        leaks: analysis.leaks,
        modules: analysis.modules,
        crossings: analysis.crossings,
    };

    if let Some(ref p) = html_out {
        fs::write(p, html::render_html(&scan)?)
            .with_context(|| format!("failed to write HTML to {}", p.display()))?;
    }
    if let Some(ref p) = json_out {
        fs::write(p, serde_json::to_string_pretty(&scan)? + "\n")
            .with_context(|| format!("failed to write JSON to {}", p.display()))?;
    }

    let rendered = match format {
        OutputFormat::Table => report::render_table(&scan, top_n),
        OutputFormat::Md => report::render_markdown(&scan, top_n),
        OutputFormat::Json => serde_json::to_string_pretty(&scan)? + "\n",
        OutputFormat::Html => html::render_html(&scan)?,
    };

    if let Some(ref p) = output {
        fs::write(p, rendered).with_context(|| format!("failed to write {}", p.display()))?;
    } else {
        print!("{rendered}");
    }

    if fail_core && scan.summary.core_violations > 0 {
        return Ok(ExitCode::from(1));
    }
    Ok(ExitCode::SUCCESS)
}

fn git_meta(root: &Path) -> (String, String) {
    let run = |args: &[&str]| -> String {
        Command::new("git")
            .arg("-C")
            .arg(root)
            .args(args)
            .output()
            .ok()
            .filter(|o| o.status.success())
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_default()
    };
    let c = run(&["rev-parse", "--short", "HEAD"]);
    let b = run(&["rev-parse", "--abbrev-ref", "HEAD"]);
    (
        if c.is_empty() { "uncommitted".into() } else { c },
        if b.is_empty() { "HEAD".into() } else { b },
    )
}
