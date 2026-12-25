use anyhow::Result;

use crate::model::ScanResult;

pub fn render_html(scan: &ScanResult) -> Result<String> {
    let raw = serde_json::to_string(scan)?;
    let safe = raw.replace("</", "<\\/");
    let title = format!(
        "deep-state — {}",
        scan.meta
            .repo
            .replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
    );
    Ok(HTML_TEMPLATE
        .replace("__TITLE__", &title)
        .replace("__DEEP_STATE_JSON__", &safe))
}

const HTML_TEMPLATE: &str = r##"<!DOCTYPE html>
<html lang="en">
<head>
<meta charset="utf-8" />
<meta name="viewport" content="width=device-width, initial-scale=1" />
<title>__TITLE__</title>
<style>
  :root {
    --bg: #f8fafc; --surface: #ffffff; --surface-subtle: #f1f5f9;
    --border: #e2e8f0; --border-strong: #cbd5e1;
    --ink: #0f172a; --ink-muted: #475569; --ink-faint: #64748b;
    --crimson: #dc2626; --crimson-bg: #fef2f2;
    --orange: #ea580c; --orange-bg: #fff7ed;
    --amber: #d97706; --amber-bg: #fffbeb;
    --green: #15803d; --green-bg: #f0fdf4;
    --mono: ui-monospace, SFMono-Regular, Menlo, Monaco, Consolas, monospace;
    --sans: -apple-system, BlinkMacSystemFont, "Segoe UI", Roboto, Helvetica, Arial, sans-serif;
  }
  * { box-sizing: border-box; }
  body { margin: 0; background: var(--bg); color: var(--ink); font-family: var(--sans); font-size: 14px; line-height: 1.5; }
  .mono { font-family: var(--mono); }
  .num { font-variant-numeric: tabular-nums; font-family: var(--mono); }
  .wrap { max-width: 1320px; margin: 0 auto; padding: 20px 24px 56px; }
  header { display: flex; flex-wrap: wrap; align-items: center; justify-content: space-between; gap: 12px; padding-bottom: 14px; border-bottom: 1px solid var(--border); margin-bottom: 18px; }
  header h1 { margin: 0; font-size: 20px; font-weight: 700; letter-spacing: -0.02em; }
  .meta-row { display: flex; flex-wrap: wrap; gap: 8px; margin-top: 6px; }
  .pill { padding: 2px 8px; border-radius: 4px; background: var(--surface); border: 1px solid var(--border); font-family: var(--mono); font-size: 11px; color: var(--ink-muted); }
  .btn { cursor: pointer; padding: 7px 12px; border-radius: 6px; border: 1px solid var(--border-strong); background: var(--surface); color: var(--ink); font-size: 12px; font-weight: 600; }
  .btn:hover { background: var(--surface-subtle); }
  .btn-primary { background: var(--ink); color: #fff; border-color: var(--ink); }
  .kpi-grid { display: grid; grid-template-columns: repeat(auto-fit, minmax(180px, 1fr)); gap: 12px; margin-bottom: 18px; }
  .kpi { background: var(--surface); border: 1px solid var(--border); border-radius: 8px; padding: 12px 14px; }
  .kpi-label { font-size: 11px; text-transform: uppercase; letter-spacing: 0.04em; color: var(--ink-faint); font-weight: 600; }
  .kpi-val { font-size: 24px; font-weight: 700; margin-top: 4px; font-variant-numeric: tabular-nums; }
  .kpi-sub { font-size: 11px; color: var(--ink-faint); margin-top: 2px; }
  .guide { background: var(--surface); border: 1px solid var(--border); border-radius: 8px; padding: 12px 16px; margin-bottom: 18px; font-size: 13px; color: var(--ink-muted); }
  .guide strong { color: var(--ink); }
  .card { background: var(--surface); border: 1px solid var(--border); border-radius: 8px; padding: 16px 18px; margin-bottom: 18px; }
  .card h2 { margin: 0 0 12px; font-size: 15px; font-weight: 700; }
  .controls { display: flex; flex-wrap: wrap; gap: 8px; align-items: center; margin-bottom: 12px; }
  .search-input { padding: 6px 10px; border: 1px solid var(--border-strong); border-radius: 6px; font-size: 13px; min-width: 240px; font-family: var(--mono); }
  .filter-pill { padding: 5px 10px; border-radius: 999px; border: 1px solid var(--border); background: var(--surface); color: var(--ink-muted); font-size: 12px; cursor: pointer; font-weight: 500; }
  .filter-pill.active { background: var(--ink); color: #fff; border-color: var(--ink); }
  .table-scroll { overflow-x: auto; }
  table { width: 100%; border-collapse: collapse; font-size: 13px; }
  th, td { padding: 8px 10px; text-align: left; border-bottom: 1px solid var(--border); vertical-align: top; }
  th { font-size: 11px; text-transform: uppercase; letter-spacing: 0.04em; color: var(--ink-faint); font-weight: 600; white-space: nowrap; }
  th.right, td.right { text-align: right; }
  tbody tr.clickable { cursor: pointer; }
  tbody tr.clickable:hover { background: var(--surface-subtle); }
  .badge { display: inline-block; padding: 2px 7px; border-radius: 4px; font-size: 11px; font-weight: 600; font-family: var(--mono); white-space: nowrap; }
  .b-core { background: var(--crimson-bg); color: var(--crimson); border: 1px solid #fecaca; }
  .b-neutral { background: var(--orange-bg); color: var(--orange); border: 1px solid #fed7aa; }
  .b-warn { background: var(--amber-bg); color: var(--amber); border: 1px solid #fde68a; }
  .b-eff { background: var(--surface-subtle); color: var(--ink-muted); border: 1px solid var(--border); margin-right: 4px; }
  .lane-grid { display: grid; grid-template-columns: repeat(auto-fit, minmax(260px, 1fr)); gap: 12px; margin-bottom: 14px; }
  .lane { background: var(--bg); border: 1px solid var(--border); border-radius: 6px; padding: 10px 12px; }
  .lane h3 { margin: 0 0 8px; font-size: 12px; text-transform: uppercase; letter-spacing: 0.04em; color: var(--ink-muted); display: flex; justify-content: space-between; }
  .lane-item { font-family: var(--mono); font-size: 11px; padding: 3px 0; border-bottom: 1px dashed var(--border); display: flex; justify-content: space-between; gap: 8px; }
  .lane-item:last-child { border-bottom: none; }
  .chain { display: flex; flex-wrap: wrap; gap: 6px; align-items: center; margin: 10px 0 14px; }
  .chain-node { padding: 4px 8px; border-radius: 5px; background: var(--bg); border: 1px solid var(--border); font-family: var(--mono); font-size: 12px; }
  .chain-node.leaf { background: var(--crimson-bg); border-color: #fecaca; color: var(--crimson); font-weight: 700; }
  .drawer-backdrop { position: fixed; inset: 0; background: rgba(15,23,42,0.35); z-index: 80; display: none; }
  .drawer-backdrop.open { display: block; }
  .drawer { position: fixed; top: 0; right: 0; bottom: 0; width: min(620px, 95vw); background: var(--surface); border-left: 1px solid var(--border); z-index: 90; transform: translateX(100%); transition: transform 0.16s ease-out; display: flex; flex-direction: column; overflow: hidden; }
  .drawer.open { transform: translateX(0); }
  .drawer-head { padding: 16px 20px; border-bottom: 1px solid var(--border); display: flex; align-items: flex-start; justify-content: space-between; gap: 12px; }
  .drawer-body { padding: 16px 20px 28px; overflow-y: auto; flex: 1; }
  .hint-box { padding: 11px 14px; border-radius: 6px; background: var(--amber-bg); border: 1px solid #fde68a; color: #78350f; font-size: 13px; margin-bottom: 14px; }
  .drawer h3 { font-size: 12px; text-transform: uppercase; letter-spacing: 0.04em; color: var(--ink-faint); margin: 16px 0 8px; }
  .empty { color: var(--ink-faint); font-style: italic; padding: 12px 0; }
</style>
</head>
<body>
<div class="wrap">
  <header>
    <div>
      <h1>deep-state Architectural Purity <span id="repo-name" class="mono" style="font-weight:500;color:var(--ink-muted)"></span></h1>
      <div class="meta-row" id="meta-row"></div>
    </div>
    <button class="btn" id="btn-dl-json">Download JSON</button>
  </header>

  <section class="kpi-grid" id="kpi-grid"></section>

  <div class="guide">
    <strong>Functional Core, Imperative Shell:</strong> Direct I/O, clocks, env vars, DB queries, and network calls belong at depth 0 in the imperative shell (CLI, controllers, LiveViews, adapters). When a helper deep in the call graph pulls ambient state directly, every caller above it becomes impure and requires mocks to test.
  </div>

  <section class="card">
    <h2>Buried External State &amp; Core Violations</h2>
    <div class="controls">
      <input type="search" id="search-box" class="search-input" placeholder="Filter by file, function, or effect..." />
      <div id="effect-filters" style="display:flex;flex-wrap:wrap;gap:6px;"></div>
    </div>
    <div class="table-scroll">
      <table>
        <thead>
          <tr>
            <th>Layer</th>
            <th class="right">Score</th>
            <th class="right">Depth</th>
            <th class="right">Tainted</th>
            <th class="right" title="Callers that become 100% pure if ONLY this leak is hoisted">Freed</th>
            <th>Effects</th>
            <th>Location &amp; Function</th>
            <th>Example Call Chain</th>
          </tr>
        </thead>
        <tbody id="leaks-tbody"></tbody>
      </table>
    </div>
  </section>

  <section class="card" id="boundary-card">
    <h2>Inferred Architecture Boundaries &amp; Crossings</h2>
    <div class="lane-grid" id="lane-grid"></div>
    <div id="crossings-wrap"></div>
  </section>
</div>

<div class="drawer-backdrop" id="drawer-backdrop"></div>
<aside class="drawer" id="drawer">
  <div class="drawer-head">
    <div>
      <div id="drawer-title" class="mono" style="font-weight:700;font-size:14px;word-break:break-all;"></div>
      <div id="drawer-sub" style="margin-top:6px;"></div>
    </div>
    <button class="btn" id="drawer-close">Close</button>
  </div>
  <div class="drawer-body" id="drawer-body"></div>
</aside>

<script id="deep-state-data" type="application/json">__DEEP_STATE_JSON__</script>
<script>
(function () {
  const DATA = JSON.parse(document.getElementById("deep-state-data").textContent);
  const esc = s => String(s ?? "").replace(/[&<>"']/g, c => ({ "&":"&amp;","<":"&lt;",">":"&gt;","\"":"&quot;","'":"&#39;" }[c]));

  document.getElementById("repo-name").textContent = DATA.meta.repo;
  document.getElementById("meta-row").innerHTML = [
    `<span class="pill">branch:${esc(DATA.meta.branch)}</span>`,
    `<span class="pill">commit:${esc(DATA.meta.commit)}</span>`,
    `<span class="pill">min_depth:${DATA.meta.min_depth}</span>`,
    `<span class="pill">${esc(DATA.meta.date)}</span>`
  ].join("");

  document.getElementById("btn-dl-json").addEventListener("click", () => {
    const url = URL.createObjectURL(new Blob([JSON.stringify(DATA, null, 2)], { type: "application/json" }));
    const a = document.createElement("a"); a.href = url; a.download = `deep-state-${DATA.meta.repo}-${DATA.meta.date}.json`; a.click();
    setTimeout(() => URL.revokeObjectURL(url), 500);
  });

  const s = DATA.summary;
  const kpis = [
    { label: "Core Purity", val: `${s.core_purity_pct.toFixed(1)}%`, color: s.core_purity_pct >= 80 ? "var(--green)" : s.core_purity_pct >= 50 ? "var(--amber)" : "var(--crimson)", sub: `${s.pure_functions} / ${s.total_functions} total functions pure` },
    { label: "Deep Leaks", val: s.deep_leaks - (s.di_warnings || 0), color: (s.deep_leaks - (s.di_warnings || 0)) > 0 ? "var(--orange)" : "var(--green)", sub: `${s.core_violations} ambient core violations` },
    { label: "DI Warnings", val: s.di_warnings || 0, color: (s.di_warnings || 0) > 0 ? "var(--amber)" : "var(--ink)", sub: "Injected I/O clients threaded deep" },
    { label: "Tainted Callers", val: s.transitively_tainted_functions, color: s.transitively_tainted_functions > 0 ? "var(--amber)" : "var(--ink)", sub: `Across ${s.total_files} parsed files` }
  ];
  document.getElementById("kpi-grid").innerHTML = kpis.map(k => `
    <div class="kpi">
      <div class="kpi-label">${esc(k.label)}</div>
      <div class="kpi-val" style="color:${k.color}">${esc(k.val)}</div>
      <div class="kpi-sub">${esc(k.sub)}</div>
    </div>
  `).join("");

  const leaks = DATA.leaks || [];
  let activeEffect = "all", query = "";
  const allKinds = ["all", "ambient_only", "di_warning", ...Array.from(new Set(leaks.flatMap(l => l.effect_kinds)))];

  function renderFilters() {
    const el = document.getElementById("effect-filters");
    el.innerHTML = allKinds.map(k => {
      const label = k === "all" ? `All (${leaks.length})` : k === "ambient_only" ? "Ambient Leaks" : k === "di_warning" ? "DI Warnings" : k;
      return `<button class="filter-pill ${activeEffect === k ? "active" : ""}" data-k="${esc(k)}">${esc(label)}</button>`;
    }).join("");
    el.querySelectorAll(".filter-pill").forEach(b => b.addEventListener("click", () => { activeEffect = b.dataset.k; renderFilters(); renderTable(); }));
  }

  function renderTable() {
    const rows = leaks.filter(l => {
      if (activeEffect === "ambient_only" && l.severity === "warning") return false;
      if (activeEffect === "di_warning" && l.severity !== "warning") return false;
      if (!["all", "ambient_only", "di_warning"].includes(activeEffect) && !(l.effect_kinds || []).includes(activeEffect)) return false;
      if (query) {
        const hay = `${l.file} ${l.function} ${(l.effect_kinds || []).join(" ")} ${l.reason}`.toLowerCase();
        if (!hay.includes(query)) return false;
      }
      return true;
    });
    const tbody = document.getElementById("leaks-tbody");
    if (!rows.length) {
      tbody.innerHTML = `<tr><td colspan="8" class="empty">No leaks match the current filter.</td></tr>`;
      return;
    }
    tbody.innerHTML = rows.map(l => `
      <tr class="clickable" data-id="${esc(l.id)}">
        <td>${l.severity === "warning" ? '<span class="badge b-warn">DI WARN</span>' : `<span class="badge b-${l.role === "core" ? "core" : "neutral"}">${l.role === "core" ? "CORE" : "DEEP"}</span>`}</td>
        <td class="right num" style="font-weight:700;">${l.score.toFixed(1)}</td>
        <td class="right num">d=${l.depth}</td>
        <td class="right num">${l.tainted_callers}</td>
        <td class="right num" style="color:${(l.freed_if_hoisted || 0) > 0 ? "var(--green)" : "var(--ink-faint)"};font-weight:${(l.freed_if_hoisted || 0) > 0 ? "700" : "400"};">${l.freed_if_hoisted || 0}</td>
        <td>${(l.effect_kinds || []).map(k => `<span class="badge b-eff">${esc(k)}</span>`).join("")}</td>
        <td class="mono" style="font-size:12px;">${esc(l.file)}:${l.start_line}<div style="color:var(--ink-faint)">${esc(l.function)}</div></td>
        <td class="mono" style="font-size:11px;color:var(--ink-muted);max-width:340px;word-break:break-word;">${esc((l.example_chain || []).join(" → "))}</td>
      </tr>
    `).join("");
    tbody.querySelectorAll("tr.clickable").forEach(tr => tr.addEventListener("click", () => {
      const l = leaks.find(x => x.id === tr.dataset.id);
      if (l) openDrawer(l);
    }));
  }

  function openDrawer(l) {
    document.getElementById("drawer-title").textContent = `${l.file}:${l.start_line} — ${l.function}`;
    document.getElementById("drawer-sub").innerHTML = `
      ${l.severity === "warning" ? '<span class="badge b-warn">DI WARNING</span>' : `<span class="badge b-${l.role === "core" ? "core" : "neutral"}">${l.role.toUpperCase()}</span>`}
      <span class="badge b-eff">depth=${l.depth}</span>
      <span class="badge b-eff">taints ${l.tainted_callers} pure caller(s)</span>
      <span class="badge b-eff">frees ${l.freed_if_hoisted || 0} if hoisted</span>
    `;
    const chainHtml = (l.example_chain || []).map((c, idx, arr) =>
      `<span class="chain-node ${idx === arr.length - 1 ? "leaf" : ""}">${esc(c)}</span>${idx < arr.length - 1 ? "<span>→</span>" : ""}`
    ).join("");
    const effsHtml = (l.effects || []).map(e => `<tr><td class="num">L${e.line}</td><td><span class="badge b-eff">${esc(e.kind)} · ${esc(e.direction || "read")}</span></td><td class="mono" style="font-size:12px;">${esc(e.expr)}</td></tr>`).join("");
    const callersHtml = (l.tainted_sample || []).length
      ? `<ul style="padding-left:18px;margin:0;">${l.tainted_sample.map(c => `<li class="mono" style="font-size:12px;margin-bottom:3px;">${esc(c)}</li>`).join("")}</ul>`
      : '<div class="empty">No pure callers transitively tainted (direct core boundary violation).</div>';

    document.getElementById("drawer-body").innerHTML = `
      <div class="hint-box"><strong>Why &amp; How to Fix:</strong> ${esc(l.reason)}<br/><br/><strong>Injection hint:</strong> ${esc(l.injection_hint)}</div>
      <button class="btn btn-primary" id="btn-copy-brief">Copy Agent Refactor Brief</button>
      <h3>Call Chain From Shell Boundary</h3>
      <div class="chain">${chainHtml}</div>
      <h3>Direct External State / Side Effects</h3>
      <table><thead><tr><th>Line</th><th>Kind</th><th>Expression</th></tr></thead><tbody>${effsHtml}</tbody></table>
      <h3>Sample Tainted Pure Callers</h3>
      ${callersHtml}
    `;
    document.getElementById("btn-copy-brief").addEventListener("click", function () {
      const brief = [
        `# Deep State Refactor Brief: \`${l.file}:${l.start_line}\` (\`${l.function}\`)`,
        `- **Problem:** ${l.reason}`,
        `- **Call Chain:** \`${(l.example_chain || []).join(" -> ")}\``,
        `- **Direct Effects:** ${(l.effects || []).map(e => `L${e.line} [${e.kind}] \`${e.expr}\``).join("; ")}`,
        `- **Suggested Fix:** ${l.injection_hint}`,
        `- **Goal:** Push the effect to the imperative shell boundary and pass the value/capability as an explicit argument so \`${l.function}\` and its ${l.tainted_callers} caller(s) become pure and unit-testable without mocks.`
      ].join("\n");
      navigator.clipboard?.writeText(brief).then(() => { this.textContent = "Copied!"; setTimeout(() => { this.textContent = "Copy Agent Refactor Brief"; }, 1400); });
    });
    document.getElementById("drawer-backdrop").classList.add("open");
    document.getElementById("drawer").classList.add("open");
  }

  const close = () => { document.getElementById("drawer-backdrop").classList.remove("open"); document.getElementById("drawer").classList.remove("open"); };
  document.getElementById("drawer-close").addEventListener("click", close);
  document.getElementById("drawer-backdrop").addEventListener("click", close);
  document.addEventListener("keydown", e => { if (e.key === "Escape") close(); });
  document.getElementById("search-box").addEventListener("input", e => { query = e.target.value.trim().toLowerCase(); renderTable(); });
  renderFilters();
  renderTable();

  const mods = DATA.modules || [];
  const lanes = [
    { key: "shell", title: "Imperative Shell", color: "var(--ink)" },
    { key: "mixed", title: "Mixed / Crossing", color: "var(--orange)" },
    { key: "io_adapter", title: "I/O Adapters", color: "var(--amber)" },
    { key: "pure_core", title: "Pure Core", color: "var(--green)" }
  ];
  document.getElementById("lane-grid").innerHTML = lanes.map(lane => {
    const items = mods.filter(m => m.inferred_role === lane.key);
    const body = items.slice(0, 12).map(m => `<div class="lane-item"><span title="${esc(m.reason)}" style="overflow:hidden;text-overflow:ellipsis;white-space:nowrap;">${esc(m.file)}</span><span class="num" style="color:var(--ink-faint);flex-shrink:0;">${m.pure_functions}/${m.total_functions}</span></div>`).join("") || '<div class="empty">None</div>';
    const extra = items.length > 12 ? `<div style="font-size:11px;color:var(--ink-faint);margin-top:6px;">+ ${items.length - 12} more</div>` : "";
    return `<div class="lane"><h3 style="color:${lane.color}"><span>${esc(lane.title)}</span><span class="num">${items.length}</span></h3>${body}${extra}</div>`;
  }).join("");

  const cross = DATA.crossings || [];
  document.getElementById("crossings-wrap").innerHTML = cross.length
    ? `<h3 style="font-size:12px;text-transform:uppercase;letter-spacing:0.04em;color:var(--ink-faint);margin:10px 0 8px;">Top Core/Mixed → Impure Boundary Crossings (${cross.length})</h3><div class="table-scroll"><table><thead><tr><th>Caller (Core/Mixed)</th><th>Callee (Impure)</th><th>Callee Role</th><th>Effects</th></tr></thead><tbody>${cross.slice(0, 20).map(c => `<tr><td class="mono" style="font-size:12px;">${esc(c.from_file)}<div style="color:var(--ink-faint)">${esc(c.from_function)}</div></td><td class="mono" style="font-size:12px;">${esc(c.to_file)}<div style="color:var(--ink-faint)">${esc(c.to_function)}</div></td><td><span class="badge b-eff">${esc(c.to_role)}</span></td><td>${(c.effects || []).map(k => `<span class="badge b-eff">${esc(k)}</span>`).join("")}</td></tr>`).join("")}</tbody></table></div>`
    : '<div class="empty">No cross-module Core/Mixed → Impure boundary crossings detected.</div>';
})();
</script>
</body>
</html>
"##;
