---
name: deep-state
description: Audit and refactor buried external state (env, clock, random, DB/Redis, FS, AWS/network, exec, global state) to restore Functional Core / Imperative Shell boundaries, triage ambient leaks vs DI warnings, handle closures/partials/FastAPI DI, and file upstream issues for missed stateful libraries or call-graph gaps.
---

Use `deep-state` to find external state embedded deep in call chains, locate the highest-leverage seams to hoist, and report analyzer blind spots upstream.

## 1. Scan and Map Boundaries

Run both the leak scan and boundary inference first:
```bash
deep-state scan --format json --output deep-state-report.json --html deep-state-report.html
deep-state boundaries --top 25
```
If the repo has no `.deepstate.yaml`, generate a starter config from the call graph and review it with the user before saving:
```bash
deep-state boundaries --suggest-config
```

## 2. Triage Order

Query `deep-state-report.json` in strict priority order:
```bash
jq '.leaks[:15] | .[] | {file, function, start_line, severity, role, depth, tainted: .tainted_callers, freed: .freed_if_hoisted, freed_modules, effects: .effect_kinds, chain: .example_chain, hint: .injection_hint}' deep-state-report.json
```

1. **Ambient Core Violations (`severity == "error"`, `role == "core"`)** — hidden I/O inside domain/core modules. Fix first.
2. **High-Leverage Ambient Deep Leaks (`severity == "error"`, highest `freed_if_hoisted`)** — hoisting one leak here flips `freed_if_hoisted` callers and every file in `freed_modules` to 100% pure immediately.
3. **DI Warnings (`severity == "warning"`)** — explicit client handles (`session`, `db`, `redis`, `s3`, `pool`, `tx`, `self.*`, `this.*`) threaded deep through parameters. Treat as advisory: better than ambient globals, but worth refactoring when pure data-in/data-out is cleaner than passing a DB/SDK client across 3+ layers.

## 3. Refactoring Rules (Including Closures, Partials & DI)

Follow `injection_hint` and effect `direction`:
- **`read` effects (`clock`, `random`, `env`, DB/Redis/S3 reads):** Fetch or construct the value once at the shell root (`example_chain[0]`) and pass plain data down.
- **`write` effects (DB inserts/commits, Redis `setex`/`publish`, S3 `put_object`, SQS `send_message`):** Return plain structs, dicts, or command/event records from the core function and execute persistence in the shell boundary.
- **Closures & partial application:** Construct `functools.partial(...)`, `.bind(...)`, or `&Mod.fun/1` effect bindings **at the shell boundary** and pass plain data (preferred) or a narrow callback port into core; move `partial(s3.get_object, ...)` / `pool.query.bind(pool)` out of core helpers.
- **FastAPI / Express / NestJS:** Keep `Depends(...)` / `Security(...)` providers and route handlers thin at depth 0; load records in the route/provider, pass plain domain objects into pure services, and persist returned mutations back in the route.
- **Intentional shell boundaries / escape hatches:** When a file or function is legitimately an I/O adapter or boundary wrapper, annotate it rather than refactoring it away:
  - File header (first 12 lines): `# deep-state:shell` / `// deep-state:shell` (or `deep-state-ignore-file`)
  - Above a function: `# deep-state:shell` or `# deep-state-ignore: <reason>`
  - Inline on one call: `# deep-state-ignore: <reason>` / `// deep-state-ignore: <reason>`

## 4. Open Upstream Issues for Missed State or Closure/DI Gaps

While auditing a codebase, watch for two analyzer gaps:
- **Missed stateful library/SDK call:** A deep/core function touches external state (an ORM, Redis/cache client, AWS/GCP/Azure SDK, message queue, warehouse, HTTP client, global singleton, or ambient framework context) that `deep-state` did **not** flag.
- **Closure / partial / DI / boundary weirdness:** Broken call-graph edges through callbacks/decorators/currying, a shell DI provider misclassified as a leak, a false positive on pure code, or a wrong `read`/`write` direction.

When you spot either gap (and confirm it reproduces on the current binary), open a concise issue on `phin-tech/deep-state` so the rule catalog and AST analyzer improve for every repo:
```bash
gh issue create --repo phin-tech/deep-state \
  --title "<missed-effect|closure-gap|false-positive>: <short description>" \
  --body "$(cat <<'EOF'
## Language & Library
- Language: <python|typescript|go|rust|elixir>
- Library / Framework: <e.g. boto3 / FastAPI / Drizzle / ioredis>

## Minimal Repro
```<lang>
<10-20 line snippet showing the call chain>
```

## Expected vs Actual
- Expected: <effect kind + read/write + error vs di_warning, or expected call edge>
- Actual: <what deep-state scan / boundaries reported>
EOF
)"
```
Ask the user before filing if the snippet contains proprietary code, and always sanitize repros to minimal synthetic examples.

## 5. Verification

Re-run `deep-state scan` and the repo's test suite. Done when the targeted ambient leak is gone, `summary.core_purity_pct` improved (or stayed green), and all tests pass.
