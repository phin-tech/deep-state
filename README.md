# 🕵️ deep-state

**Find external state and side effects buried deep in call chains (Functional Core, Imperative Shell analyzer).**

[![License: Apache-2.0](https://img.shields.io/badge/License-Apache_2.0-blue.svg)](LICENSE) · **[Live Sample Reports &rarr;](https://docs.phin.tech/deep-state/)** · **[Companion: `hot-potato`](https://docs.phin.tech/hot-potato/)** · **[Companion: `eww-gross`](https://docs.phin.tech/eww-gross/)**

When a helper 4 calls deep reaches directly for `os.getenv`, `datetime.now`, `Repo.get`, `fetch`, `fs::read`, or global state, **every caller above it becomes impure, non-deterministic, and impossible to unit-test without mocks**.

`deep-state` is a single offline Rust binary with embedded `tree-sitter` grammars (**Go, Python, TypeScript/TSX, JavaScript/JSX, Rust, Elixir**) that builds a repo-wide call graph, traces **call depth from your imperative shell**, measures **blast radius** (how many otherwise-pure callers get tainted), and gives concrete parameter-injection hints.

---

## The Phin Tech Trio

- **🥔 [hot-potato](https://docs.phin.tech/hot-potato/)** — *Temporal evolution*: Complexity × Git Velocity × Coverage × Test Change Watch (*where refactoring pays off*).
- **🤢 [eww-gross](https://docs.phin.tech/eww-gross/)** — *Static hygiene*: Swallowed errors, copy-paste clones, debug leftovers, static test smells.
- **🕵️ deep-state** — *Architectural purity*: Buried I/O, clocks, env vars, DB queries, and ambient state breaking Functional Core / Imperative Shell.

---

## Effects Detected

| Kind | Examples | Suggested Fix |
| :--- | :--- | :--- |
| `env` | `os.environ`, `os.getenv`, `process.env`, `os.Getenv`, `env::var`, `System.get_env` | Read config once in the shell and pass a typed config value down |
| `clock` | `datetime.now`, `Date.now`, `time.Now`, `Utc::now`, `SystemTime::now`, `DateTime.utc_now` | Inject `now` as a parameter for deterministic tests |
| `random` | `random.*`, `Math.random`, `rand::*`, `crypto.randomUUID`, `Ecto.UUID.generate` | Inject an RNG or pre-generated ID from the shell |
| `fs` | `open`, `fs.readFileSync`, `os.ReadFile`, `fs::read_to_string`, `File.read` | Read/write files at the shell boundary and pass data in |
| `network` | `fetch`, `axios.*`, `requests.*`, `http.Get`, `reqwest::*`, `Req.*` | Fetch in controller/worker and pass response payload to pure logic |
| `db` | `Repo.get/all/insert`, `.query`, `.execute`, `prisma.*`, `sqlx::*`, `db.Query` | Load/persist in shell/repo layer and pass domain structs |
| `exec` | `subprocess.*`, `exec.Command`, `Command::new`, `child_process`, `System.cmd` | Run subprocesses in adapters and pass output to pure parsers |
| `global_state` | `global`, `localStorage`, `:ets.*`, `Agent.*`, `Process.get/put` | Replace ambient state with explicit arguments and return values |

Suppress an intentional exception on any line with `// deep-state-ignore` or `# deep-state-ignore`.

---

## Quickstart

```bash
# Install the Rust CLI
cargo install --git https://github.com/phin-tech/deep-state

# Install the coding-agent skill
npx skills add phin-tech/deep-state

# Scan current repo (table)
deep-state scan

# Generate canonical JSON + offline interactive HTML dashboard
deep-state scan --html deep-state-report.html --json deep-state-report.json
```

## GitHub Action

```yaml
- uses: phin-tech/deep-state@main
  with:
    min-depth: "2"
    issue: "true"
```

Licensed under the [Apache License 2.0](LICENSE).
