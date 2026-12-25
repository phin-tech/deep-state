use anyhow::{Context, Result};
use globset::{Glob, GlobSet, GlobSetBuilder};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::Path;

use crate::model::LayerRole;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Config {
    pub min_depth: usize,
    pub include_tests: bool,
    pub top: usize,
    pub shell_paths: Vec<String>,
    pub core_paths: Vec<String>,
    pub exclude: Vec<String>,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            min_depth: 2,
            include_tests: false,
            top: 25,
            shell_paths: vec![
                "**/main.*".into(),
                "**/cmd/**".into(),
                "**/cli/**".into(),
                "**/controllers/**".into(),
                "**/handlers/**".into(),
                "**/live/**".into(),
                "**/routes/**".into(),
                "**/router.*".into(),
                "**/server.*".into(),
                "**/api/**".into(),
                "**/workers/**".into(),
                "**/adapters/**".into(),
                "**/mcp*/**".into(),
                "**/repo.*".into(),
                "**/repositories/**".into(),
                "**/*.repository.*".into(),
                "**/*.repo.*".into(),
                "**/dal/**".into(),
                "**/store.*".into(),
                "**/stores/**".into(),
                "**/*_store.*".into(),
                "**/*_stores/**".into(),
                "**/storage.*".into(),
                "**/storage/**".into(),
                "**/infra/**".into(),
                "**/plugins/**".into(),
                "**/webhooks/**".into(),
                "**/webhook*".into(),
                "**/migrations/**".into(),
                "**/git.*".into(),
                "**/io.*".into(),
                // Browser / frontend UI layers (fetch & localStorage are normal UI shell I/O)
                "**/priv/static/**".into(),
                "**/assets/js/**".into(),
                "**/public/**".into(),
                "**/static/**".into(),
                "**/ui/**".into(),
                "**/components/**".into(),
                "**/hooks/**".into(),
                "**/views/**".into(),
                "**/pages/**".into(),
                "**/frontend/**".into(),
                "**/web/**".into(),
                "**/browser-extension/**".into(),
            ],
            core_paths: vec![
                "**/core/**".into(),
                "**/domain/**".into(),
                "**/models/**".into(),
                "**/model.*".into(),
                "**/score.*".into(),
                "**/scoring/**".into(),
                "**/calc*/**".into(),
                "**/pricing/**".into(),
                "**/billing/**".into(),
                "**/rules/**".into(),
                "**/policy/**".into(),
                "**/parser/**".into(),
                "**/codec.*".into(),
                "**/validator.*".into(),
                "**/sanitize.*".into(),
                "**/features/**".into(),
                "**/transforms/**".into(),
                "**/preprocessing/**".into(),
                "**/metrics/**".into(),
            ],
            exclude: vec![
                "**/vendor/**".into(),
                "**/node_modules/**".into(),
                "**/dist/**".into(),
                "**/build/**".into(),
                "**/_build/**".into(),
                "**/deps/**".into(),
                "**/target/**".into(),
                "**/.git/**".into(),
                "**/mix.exs".into(),
                "**/priv/repo/migrations/**".into(),
                "**/priv/repo/seeds.exs".into(),
                "**/*.pb.go".into(),
                "**/*.min.js".into(),
                "**/*.d.ts".into(),
                "**/*_generated.*".into(),
            ],
        }
    }
}

pub struct CompiledPaths {
    shell: GlobSet,
    core: GlobSet,
    exclude: GlobSet,
}

impl CompiledPaths {
    pub fn is_excluded(&self, rel: &str) -> bool {
        self.exclude.is_match(rel)
    }

    pub fn classify_role(&self, rel: &str) -> LayerRole {
        // Explicit shell/adapter/UI paths take precedence over broad core globs
        // (e.g. `packages/js/src/ui/core/stores/inbox.ts` or `server/priv/static/app.js`).
        if self.shell.is_match(rel) {
            LayerRole::Shell
        } else if self.core.is_match(rel) {
            LayerRole::Core
        } else {
            LayerRole::Neutral
        }
    }
}

impl Config {
    pub fn load(repo_root: &Path, explicit: Option<&Path>) -> Result<Self> {
        if let Some(p) = explicit {
            let text = fs::read_to_string(p)
                .with_context(|| format!("failed to read config {}", p.display()))?;
            return serde_yaml::from_str(&text)
                .with_context(|| format!("failed to parse config {}", p.display()));
        }
        for name in [".deepstate.yaml", ".deepstate.yml", "deepstate.yaml"] {
            let p = repo_root.join(name);
            if p.exists() {
                let text = fs::read_to_string(&p)
                    .with_context(|| format!("failed to read config {}", p.display()))?;
                return serde_yaml::from_str(&text)
                    .with_context(|| format!("failed to parse config {}", p.display()));
            }
        }
        Ok(Self::default())
    }

    pub fn compile_paths(&self) -> Result<CompiledPaths> {
        let build = |pats: &[String]| -> Result<GlobSet> {
            let mut b = GlobSetBuilder::new();
            for p in pats {
                b.add(Glob::new(p)?);
            }
            Ok(b.build()?)
        };
        Ok(CompiledPaths {
            shell: build(&self.shell_paths)?,
            core: build(&self.core_paths)?,
            exclude: build(&self.exclude)?,
        })
    }
}

pub fn is_test_file(rel: &str) -> bool {
    let lower = rel.to_ascii_lowercase();
    let fname = lower.rsplit('/').next().unwrap_or(&lower);
    lower.contains("/__tests__/")
        || lower.starts_with("tests/")
        || lower.contains("/tests/")
        || lower.starts_with("test/")
        || lower.contains("/test/")
        || fname == "conftest.py"
        || fname.ends_with("_test.go")
        || fname.ends_with("_test.rs")
        || fname.ends_with("_test.py")
        || fname.ends_with("_test.exs")
        || (fname.starts_with("test_") && fname.ends_with(".py"))
        || fname.contains(".test.")
        || fname.contains(".spec.")
        || fname.contains(".e2e.")
}

pub fn is_supported_source(rel: &str) -> bool {
    let ext = rel.rsplit('.').next().unwrap_or("").to_ascii_lowercase();
    matches!(
        ext.as_str(),
        "go" | "py"
            | "pyi"
            | "ipynb"
            | "ts"
            | "tsx"
            | "mts"
            | "cts"
            | "js"
            | "jsx"
            | "mjs"
            | "cjs"
            | "rs"
            | "ex"
            | "exs"
    )
}
