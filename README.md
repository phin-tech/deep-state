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
| `env` | `os.environ`, `os.getenv`, `load_dotenv`, Airflow `Variable.get`, `BaseHook.get_connection`, `xcom_pull`, `process.env`, `os.Getenv`, `env::var`, `System.get_env` | Read config once in the shell and pass a typed config value down |
| `clock` | `datetime.now`, `pd.Timestamp.now`, `Date.now`, `time.Now`, `Utc::now`, `DateTime.utc_now` | Inject `now` as a parameter for deterministic tests |
| `random` | `random.*`, `np.random.*`, `torch.rand*`, `tf.random.*`, `Math.random`, `rand::*`, `Ecto.UUID.generate` | Inject a seeded RNG (`np.random.default_rng(seed)`) or pre-generated ID from the shell |
| `fs` | `open`, `pd.read_csv/parquet`, `pl.read_parquet/scan_parquet`, `pq.read_table`, `np.load`, `pickle`/`joblib`/`torch.load`, `h5py.File`, `plt.savefig`, `fs.readFileSync`, `os.ReadFile`, `fs::read_to_string`, `File.read` | Read/write files at the shell boundary and pass DataFrames/bytes/arrays in |
| `network` | `requests.*`, `httpx.*`, `boto3`/`aioboto3`/`botocore`/`awswrangler` (S3, SQS, SNS, Secrets, SSM, KMS, Lambda, EventBridge, Bedrock, STS), `@aws-sdk/*` (`S3Client`, `*.send(new *Command)`), `aws-sdk-go-v2`, `aws_sdk_*`, `ExAws.*`, `mlflow.*`, `wandb.*`, `hf_hub_download`, `fetch`, `axios.*`, `http.Get`, `reqwest::*`, `Req.*` | Fetch remote data or log artifacts in the shell/pipeline orchestrator |
| `db` | SQLAlchemy (`session.*`, `create_engine`), Drizzle, Knex, TypeORM, Mongoose, Prisma, Postgres (`pg`, `postgres.js`, `psycopg`, `asyncpg`, `pgx`, `sqlx`), Redis (`redis-py`, `aioredis`, `ioredis`, `node-redis`, `upstash`, `Redix`, `redis::*`), DynamoDB (`put_item`/`get_item`/`*ItemCommand`), `pd.read_sql`, `pl.read_database`, `duckdb.*`, `snowflake`/`bigquery`/`spark`/`feast`, `Repo.*` | Query/persist at the shell or repository boundary and pass plain structs/DataFrames |
| `exec` | `subprocess.*`, `exec.Command`, `Command::new`, `child_process`, `System.cmd` | Run subprocesses in adapters and pass output to pure parsers |
| `global_state` | `global`, `pd.set_option`, `os.chdir`, `sys.path.append`, `plt.show`, `localStorage`, `:ets.*`, `Agent.*`, `Process.get/put` | Replace ambient state with explicit arguments and return values |

Also detects:
- **Two-tier severity (Ambient Leaks vs DI Warnings):** Hidden ambient calls (`os.getenv`, `datetime.now`, `boto3.client`, imported `pool`/`Repo`/`redis`) are reported as **Errors (`🔴 CORE` / `🟠 DEEP`)**. When an I/O handle is explicitly injected via parameters or instance fields (`session.commit()`, `db.execute(...)`, `self.s3.put_object(...)`, `this.prisma.*`), it is reported as a lower-severity **DI Warning (`🟡 DI`)** — acknowledging DI is better than globals while still pointing out how to hoist reads/writes to pure data-in/data-out.
- **FastAPI, Express & NestJS shell boundaries:** `@router.post(...)`, `@app.get(...)`, `@celery.task`, `@flow`/`@task`, NestJS `@Get`/`@Post`, and top-level `app.get("/...", (req, res) => ...)` handlers are automatically recognized as depth-0 shell entrypoints, and FastAPI `Depends(get_db)` / `Security(...)` providers are promoted to shell wiring.
- **Closures, partials & higher-order chains:** Tracks function references through `functools.partial`, `df.apply(fn)`, `.map(fn)`, `.then(fn)`, `executor.submit(fn)`, and Elixir `&Mod.fun/1` captures, and catches bound effect closures (`partial(s3.get_object, ...)`, `pool.query.bind(pool)`, `&Repo.get/2`, and local aliases).
- **Import-time side effects & notebooks:** Flags top-level module I/O in non-shell Python/TS/JS modules (skipping Python `if __name__ == "__main__":`) and extracts code cells from Jupyter `.ipynb` notebooks.

Suppress or annotate intentional shell boundaries with comments (works in `#` and `//` across all 6 languages):
- **Line-level:** `# deep-state-ignore: reason` or `// deep-state-ignore: reason`
- **Function-level:** put `# deep-state-ignore` or `# deep-state:shell` on the line right above a function
- **File-level:** put `# deep-state:shell`, `# deep-state:core`, or `# deep-state-ignore-file` in the first 12 lines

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
