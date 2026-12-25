use serde::{Deserialize, Serialize};
use std::fmt;

pub const SCHEMA_VERSION: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EffectKind {
    Env,
    Clock,
    Random,
    Fs,
    Network,
    Db,
    Exec,
    GlobalState,
}

impl EffectKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Env => "env",
            Self::Clock => "clock",
            Self::Random => "random",
            Self::Fs => "fs",
            Self::Network => "network",
            Self::Db => "db",
            Self::Exec => "exec",
            Self::GlobalState => "global_state",
        }
    }

    pub fn severity_weight(self) -> f64 {
        match self {
            Self::Db | Self::Network | Self::Exec => 1.25,
            Self::Fs | Self::GlobalState => 1.15,
            Self::Env | Self::Clock | Self::Random => 1.0,
        }
    }

    pub fn injection_hint(self) -> &'static str {
        match self {
            Self::Env => "Read config/env once in the imperative shell and pass a typed config value down.",
            Self::Clock => "Inject `now` (timestamp/clock) as a parameter so the logic is deterministic and testable without freezing time.",
            Self::Random => "Inject an RNG/ID generator or pass the generated value from the shell boundary.",
            Self::Fs => "Read/write files at the shell boundary and pass raw bytes/strings or parsed data into this function.",
            Self::Network => "Fetch remote data in the shell (controller/client/worker) and pass the response payload into pure domain logic.",
            Self::Db => "Load/persist records in the shell or repository layer and pass domain structs into this function.",
            Self::Exec => "Run subprocess commands in the shell adapter and pass command output into pure parsing/decision logic.",
            Self::GlobalState => "Replace ambient global/process state access with an explicit parameter or return value.",
        }
    }
}

impl fmt::Display for EffectKind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.label())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LayerRole {
    Shell,
    Core,
    Neutral,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EffectDirection {
    Read,
    Write,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LeakSeverity {
    Error,
    Warning,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EffectHit {
    pub kind: EffectKind,
    pub direction: EffectDirection,
    #[serde(default)]
    pub injected: bool,
    pub line: usize,
    pub expr: String,
}

#[derive(Debug, Clone)]
pub struct FnNode {
    pub id: String,
    pub file: String,
    pub language: String,
    pub name: String,
    pub short_name: String,
    pub start_line: usize,
    pub end_line: usize,
    pub role: LayerRole,
    pub di_providers: Vec<String>,
    pub direct_effects: Vec<EffectHit>,
    pub raw_calls: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DeepLeak {
    pub id: String,
    pub file: String,
    pub language: String,
    pub function: String,
    pub start_line: usize,
    pub end_line: usize,
    pub role: LayerRole,
    pub severity: LeakSeverity,
    pub depth: usize,
    pub tainted_callers: usize,
    pub tainted_sample: Vec<String>,
    pub example_chain: Vec<String>,
    pub effect_kinds: Vec<EffectKind>,
    pub effects: Vec<EffectHit>,
    pub score: f64,
    pub reason: String,
    pub injection_hint: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScanMeta {
    pub date: String,
    pub generated_at: String,
    pub repo: String,
    pub commit: String,
    pub branch: String,
    pub min_depth: usize,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct EffectCounts {
    pub env: usize,
    pub clock: usize,
    pub random: usize,
    pub fs: usize,
    pub network: usize,
    pub db: usize,
    pub exec: usize,
    pub global_state: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScanSummary {
    pub total_files: usize,
    pub total_functions: usize,
    pub pure_functions: usize,
    pub direct_impure_functions: usize,
    pub transitively_tainted_functions: usize,
    pub core_purity_pct: f64,
    pub deep_leaks: usize,
    pub core_violations: usize,
    pub di_warnings: usize,
    pub effects_by_kind: EffectCounts,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ScanResult {
    pub schema_version: u32,
    pub meta: ScanMeta,
    pub summary: ScanSummary,
    pub leaks: Vec<DeepLeak>,
}
