---
name: deep-state
description: Detect and refactor buried external state (env, clock, DB, FS, network, exec, global state) deep inside pure call chains to restore Functional Core / Imperative Shell architecture.
---

Use `deep-state` to find where ambient state or I/O is embedded deep inside domain logic and refactor it outward to the imperative shell boundary.

## Workflow

1. **Run a scan** (prefer JSON for programmatic triage):
   ```bash
   deep-state scan --format json --output deep-state-report.json --html deep-state-report.html
   ```
2. **Prioritize leaks** from `leaks[]` by `role == "core"` first, then highest `tainted_callers` (blast radius) and `depth`:
   ```bash
   jq '.leaks[:10] | .[] | {file, function, start_line, role, depth, tainted_callers, effects: .effect_kinds, chain: .example_chain, hint: .injection_hint}' deep-state-report.json
   ```
3. **Lift the effect to the imperative shell** following `injection_hint`:
   - `clock` / `random` / `env` → pass `now`, ID/RNG, or typed config down from the shell boundary (`example_chain[0]`).
   - `db` / `fs` / `network` / `exec` → load data in the shell (controller, CLI, worker, adapter) and pass plain values into the pure function; return data/commands instead of writing inline.
4. **Configure repo boundaries** in `.deepstate.yaml` (`shell_paths`, `core_paths`, `min_depth`) when a repo uses non-standard directory names.
5. **Re-run `deep-state scan`** and confirm `summary.core_purity_pct` rose and the targeted leak is resolved while existing tests remain green.
