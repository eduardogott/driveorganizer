// Drive Organizer — UI. Plain JS talking to the Rust backend via Tauri commands.
"use strict";

const T = window.__TAURI__;
const invoke = (cmd, args) => T.core.invoke(cmd, args);
const src = (p) => (p ? T.core.convertFileSrc(p) : "");
const $ = (s, el = document) => el.querySelector(s);
const $$ = (s, el = document) => [...el.querySelectorAll(s)];
const KINDS = ["person", "place", "event"];
const KIND_NAMES = { person: "People", place: "Places", event: "Events" };
const ORIGINS = { camera: "Camera", phone: "Phone", whatsapp: "WhatsApp", scanner: "Scanned print", screenshot: "Screenshot", edited: "Edited", download: "Downloaded", unknown: "Unknown" };
const DATE_SRC = { exif: "camera", sidecar: "Google", video: "video", filename: "file name", mtime: "file time ⚠", manual: "set by you", scan: "scan date ⚠" };

// ---------- helpers ----------
const esc = (s) => String(s ?? "").replace(/[&<>"']/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" }[c]));
function bytes(n) {
  const u = ["B", "KB", "MB", "GB", "TB"]; let i = 0; n = Number(n) || 0;
  while (n >= 1024 && i < u.length - 1) { n /= 1024; i++; }
  return `${n.toFixed(n < 10 && i ? 1 : 0)} ${u[i]}`;
}
// Dates are stored as naive local time encoded as UTC — always format in UTC.
function fmtDate(t, withTime = true) {
  if (t == null) return "—";
  const d = new Date(t * 1000);
  const p = (x) => String(x).padStart(2, "0");
  const s = `${d.getUTCFullYear()}-${p(d.getUTCMonth() + 1)}-${p(d.getUTCDate())}`;
  return withTime ? `${s} ${p(d.getUTCHours())}:${p(d.getUTCMinutes())}` : s;
}
const ymd = (t) => fmtDate(t, false);
// A date that may be only roughly known (prec: day | month | year | decade).
function fmtDateP(t, prec) {
  if (t == null) return "—";
  const s = fmtDate(t);
  return { decade: `${s.slice(0, 3)}0s`, year: `~${s.slice(0, 4)}`, month: `~${s.slice(0, 7)}`, day: s.slice(0, 10) }[prec] || s;
}
// What to prefill when editing a date: the same text the user would type.
const dateInput = (t, prec) => (t == null ? "" : fmtDateP(t, prec).replace("~", ""));
function exposureText(d) {
  const p = [];
  if (d.exposure) p.push(d.exposure >= 0.5 ? `${+d.exposure.toFixed(1)} s` : `1/${Math.round(1 / d.exposure)} s`);
  if (d.fnumber) p.push(`f/${+d.fnumber.toFixed(1)}`);
  if (d.iso) p.push(`ISO ${d.iso}`);
  if (d.focal) p.push(`${+d.focal.toFixed(0)} mm`);
  return p.join(" · ");
}
function cameraText(d) {
  const mk = d.make || "", md = d.model || "";
  const cam = md.toLowerCase().startsWith(mk.toLowerCase().split(" ")[0]) ? md : `${mk} ${md}`.trim();
  return cam || d.camera || "";
}
// Recorded facts as <dt>/<dd> rows (shared by the detail panel and Review).
function factsHTML(d) {
  const rows = [];
  const cam = cameraText(d); if (cam) rows.push(["Camera", esc(cam)]);
  if (d.lens) rows.push(["Lens", esc(d.lens)]);
  const ex = exposureText(d); if (ex) rows.push(["Exposure", ex]);
  if (d.vcodec) rows.push(["Video", `${esc(d.vcodec.toUpperCase())}${d.fps ? ` · ${d.fps} fps` : ""}${d.acodec ? ` · ${esc(d.acodec)} audio` : ""}`]);
  if (d.software) rows.push(["Software", esc(d.software)]);
  if (d.alt != null) rows.push(["Altitude", `${Math.round(d.alt)} m`]);
  return rows.map(([k, v]) => `<dt>${k}</dt><dd>${v}</dd>`).join("");
}
function provenanceHTML(d) {
  const rows = [];
  if (d.sha256) rows.push(["SHA-256", `<code class="hash" title="${esc(d.sha256)}">${esc(d.sha256.slice(0, 16))}…</code>`]);
  if (d.compressed_at && d.orig_size !== d.size) {
    rows.push(["Original", `${d.orig_name && d.orig_name !== d.file_name ? `${esc(d.orig_name)} · ` : ""}${bytes(d.orig_size)} (still on Google Drive)`]);
    if (d.compress_params) rows.push(["Compressed", `${fmtDate(d.compressed_at)} · ${esc(d.compress_params)}`]);
  }
  if (d.orig_path && d.orig_path !== d.rel_path) rows.push(["Was in", esc(d.orig_path)]);
  if (d.first_seen) rows.push(["Added", fmtDate(d.first_seen)]);
  if (d.edited_at) rows.push(["Edited", fmtDate(d.edited_at)]);
  if (d.reviewed_at) rows.push(["Reviewed", fmtDate(d.reviewed_at)]);
  return rows.map(([k, v]) => `<dt>${k}</dt><dd>${v}</dd>`).join("");
}
function originSelect(id, value, src) {
  return `<select id="${id}" title="Where the file came from">${Object.entries(ORIGINS).map(([k, v]) => `<option value="${k}"${k === (value || "unknown") ? " selected" : ""}>${v}</option>`).join("")}</select>${src === "manual" ? ` <span class="muted small">set by you</span>` : value ? ` <span class="muted small">detected</span>` : ""}`;
}
async function askDate(t, prec) {
  const v = window.prompt("Date taken. If you only roughly know it, write just what you know:\n1985-06-12 14:30   ·   1985-06-12   ·   1985-06   ·   1985   ·   1980s", dateInput(t, prec));
  return v && v.trim() ? v.trim() : null;
}
function dur(s) { if (!s) return ""; s = Math.round(s); const m = Math.floor(s / 60); return `${m}:${String(s % 60).padStart(2, "0")}`; }
function num(n) { return Number(n || 0).toLocaleString(); }
// `action`: optional { label, fn } shown as a button (e.g. Undo).
function toast(msg, isErr = false, action = null) {
  const d = document.createElement("div");
  d.textContent = msg; if (isErr) d.className = "err";
  if (action) {
    const b = document.createElement("button");
    b.className = "small"; b.textContent = action.label;
    b.onclick = () => { d.remove(); action.fn(); };
    d.append(" ", b);
  }
  $("#toast").appendChild(d);
  setTimeout(() => d.remove(), action ? 12000 : isErr ? 8000 : 3500);
}
async function call(cmd, args) {
  try { return await invoke(cmd, args); }
  catch (e) { toast(String(e), true); throw e; }
}
async function confirmBox(msg) {
  if (T.dialog?.ask) return await T.dialog.ask(msg, { title: "Drive Organizer", kind: "warning" });
  return window.confirm(msg);
}
async function pickFolder(title) {
  if (T.dialog?.open) return await T.dialog.open({ directory: true, multiple: false, title });
  return window.prompt(title + " (full path)");
}
function debounce(fn, ms) { let t; return (...a) => { clearTimeout(t); t = setTimeout(() => fn(...a), ms); }; }

window.addEventListener("error", (e) => toast(`UI error: ${e.message}`, true));
window.addEventListener("unhandledrejection", (e) => console.warn(e.reason));

// The library shows photos & videos unless the query asks for something else.
function effectiveQuery(q) {
  return /\b(type|kind|ext|format|is):/.test(q) ? q : `type:media ${q}`.trim();
}

// ---------- label cache for autocomplete ----------
let labelCache = [];
async function refreshLabels() {
  labelCache = await invoke("labels", { kind: null });
  for (const k of KINDS) {
    let dl = document.getElementById("dl-" + k);
    if (!dl) { dl = document.createElement("datalist"); dl.id = "dl-" + k; document.body.appendChild(dl); }
    dl.innerHTML = labelCache.filter((l) => l.kind === k).map((l) => `<option value="${esc(l.name)}">`).join("");
  }
}

// ---------- navigation ----------
const views = {};
function show(view) {
  $$("#nav button").forEach((b) => b.classList.toggle("active", b.dataset.view === view));
  $$(".view").forEach((v) => v.classList.toggle("active", v.id === "view-" + view));
  views[view]?.();
}
$$("#nav button").forEach((b) => b.addEventListener("click", () => show(b.dataset.view)));
function tabs(containerId, prefix, onShow) {
  const c = document.getElementById(containerId);
  $$("button", c).forEach((b) => b.addEventListener("click", () => {
    $$("button", c).forEach((x) => x.classList.toggle("active", x === b));
    $$(`[id^="${prefix}-"]`).forEach((t) => t.classList.toggle("active", t.id === `${prefix}-${b.dataset.tab}`));
    onShow(b.dataset.tab);
  }));
  return () => onShow($("button.active", c).dataset.tab);
}

async function refreshNavStats() {
  try {
    const s = await invoke("stats");
    $("#nav-stats").innerHTML = `${num(s.media_files)} photos &amp; videos<br>${num(s.labelled)} organised<br>${bytes(s.total_size)} total`;
  } catch {}
}

// =====================================================================
// LIBRARY
// =====================================================================
const lib = { query: "", items: [], total: 0, loading: false, done: false, sel: new Set(), cursor: -1, anchor: -1 };
const PAGE = 240;

// `selection` is the Set that drives the ✓ marks (the library's by default).
function tileHTML(f, extraClass = "", selection = lib.sel) {
  const sel = selection?.has(f.id) ? " sel" : "";
  const img = f.thumb ? `<img loading="lazy" src="${src(f.thumb)}" alt="">` : `<div class="ph">${esc(f.kind)}<br>${esc(f.file_name)}</div>`;
  const badge = f.kind === "video" ? `<span class="badge">▶ ${dur(f.duration)}</span>` : f.kind === "raw" ? `<span class="badge">RAW</span>` : "";
  return `<div class="tile${sel}${extraClass}" data-id="${f.id}" title="${esc(f.rel_path)}\n${fmtDateP(f.taken_at, f.date_prec)}">${img}${badge}</div>`;
}

async function runSearch(reset = true) {
  if (reset) {
    lib.items = []; lib.done = false; lib.cursor = -1;
    $("#grid").innerHTML = `<div id="sentinel"></div>`; $("#grid").scrollTop = 0;
  }
  if (lib.loading || lib.done) return;
  lib.loading = true;
  try {
    const r = await invoke("search", { query: effectiveQuery(lib.query), offset: lib.items.length, limit: PAGE });
    $("#q-error").classList.add("hidden");
    lib.total = r.total;
    if (r.offset === 0) renderTimeline(r.years);
    lib.items.push(...r.items);
    lib.done = lib.items.length >= r.total || r.items.length === 0;
    $("#sentinel").insertAdjacentHTML("beforebegin", r.items.map((f) => tileHTML(f)).join(""));
    $("#result-count").textContent = `${num(r.total)} file${r.total === 1 ? "" : "s"} · ${bytes(r.total_size)}${lib.sel.size ? ` · ${num(lib.sel.size)} selected` : ""}`;
    if (reset && !r.total) $("#sentinel").insertAdjacentHTML("beforebegin", `<p class="muted" style="grid-column:1/-1">Nothing found. ${(await invoke("roots")).length ? "" : "Start in <b>Import &amp; scan</b> by adding your Takeout folder."}</p>`);
  } catch (e) {
    $("#q-error").textContent = String(e); $("#q-error").classList.remove("hidden");
  } finally { lib.loading = false; }
}

function renderTimeline(years) {
  const el = $("#timeline");
  if (!years.length) { el.innerHTML = ""; return; }
  const max = Math.max(...years.map((y) => y[1]));
  const map = new Map(years);
  const out = [];
  for (let y = years[0][0]; y <= years[years.length - 1][0]; y++) {
    const c = map.get(y) || 0;
    const h = c ? Math.max(3, Math.round((c / max) * 30)) : 1;
    const label = (y % 5 === 0 || years.length < 12) ? `<span>${y}</span>` : "";
    out.push(`<div class="bar" data-year="${y}" style="height:${h}px" title="${y}: ${num(c)}">${label}</div>`);
  }
  el.innerHTML = out.join("");
}
$("#timeline").addEventListener("click", (e) => {
  const y = e.target.closest(".bar")?.dataset.year; if (!y) return;
  const q = lib.query.replace(/\b(year|date):\S+/g, "").trim();
  setQuery(`${q} year:${y}`.trim());
});

function setQuery(q) { $("#q").value = q; lib.query = q; runSearch(); }
$("#q").addEventListener("input", debounce(() => { lib.query = $("#q").value; runSearch(); }, 300));
$("#q").addEventListener("keydown", (e) => { if (e.key === "Enter") { lib.query = $("#q").value; runSearch(); } });
$("#q-preset").addEventListener("change", (e) => { if (e.target.value) setQuery(e.target.value); e.target.value = ""; });
$("#q-help-btn").addEventListener("click", () => $("#help").showModal());
$("#zoom").addEventListener("input", (e) => document.documentElement.style.setProperty("--tile", e.target.value + "px"));

new IntersectionObserver((ents) => { if (ents.some((e) => e.isIntersecting)) runSearch(false); }, { root: $("#grid"), rootMargin: "600px" })
  .observe($("#grid").appendChild(Object.assign(document.createElement("div"), { id: "sentinel" })));
// re-observe after resets
const gridObserver = new MutationObserver(() => {
  const s = $("#sentinel");
  if (s && !s.dataset.obs) { s.dataset.obs = 1; new IntersectionObserver((ents) => { if (ents.some((e) => e.isIntersecting)) runSearch(false); }, { root: $("#grid"), rootMargin: "600px" }).observe(s); }
});
gridObserver.observe($("#grid"), { childList: true });

function indexOfId(id) { return lib.items.findIndex((f) => f.id === id); }
function updateSelectionUI() {
  $$("#grid .tile").forEach((t) => t.classList.toggle("sel", lib.sel.has(+t.dataset.id)));
  $$("#grid .tile.cursor").forEach((t) => t.classList.remove("cursor"));
  if (lib.cursor >= 0) $(`#grid .tile[data-id="${lib.items[lib.cursor]?.id}"]`)?.classList.add("cursor");
  $("#result-count").textContent = `${num(lib.total)} files${lib.sel.size ? ` · ${num(lib.sel.size)} selected` : ""}`;
  renderDetail();
}
$("#grid").addEventListener("click", (e) => {
  const t = e.target.closest(".tile"); if (!t) return;
  const id = +t.dataset.id, i = indexOfId(id);
  if (e.shiftKey && lib.anchor >= 0) {
    const [a, b] = [Math.min(lib.anchor, i), Math.max(lib.anchor, i)];
    if (!(e.ctrlKey || e.metaKey)) lib.sel.clear();
    for (let k = a; k <= b; k++) lib.sel.add(lib.items[k].id);
  } else if (e.ctrlKey || e.metaKey) {
    lib.sel.has(id) ? lib.sel.delete(id) : lib.sel.add(id); lib.anchor = i;
  } else {
    lib.sel.clear(); lib.sel.add(id); lib.anchor = i;
  }
  lib.cursor = i;
  updateSelectionUI();
});
$("#grid").addEventListener("dblclick", (e) => { const t = e.target.closest(".tile"); if (t) openViewer(indexOfId(+t.dataset.id)); });
$("#sel-all").addEventListener("click", selectAllResults);
$("#sel-none").addEventListener("click", () => { lib.sel.clear(); updateSelectionUI(); });
async function selectAllResults() {
  const ids = await call("search_ids", { query: effectiveQuery(lib.query) });
  lib.sel = new Set(ids); updateSelectionUI();
}

// keyboard in library
$("#grid").addEventListener("keydown", async (e) => {
  if (e.target !== $("#grid")) return;
  const cols = Math.max(1, Math.floor($("#grid").clientWidth / (parseInt(getComputedStyle(document.documentElement).getPropertyValue("--tile")) + 6)));
  const move = { ArrowRight: 1, ArrowLeft: -1, ArrowDown: cols, ArrowUp: -cols }[e.key];
  if (move) {
    e.preventDefault();
    lib.cursor = Math.min(lib.items.length - 1, Math.max(0, (lib.cursor < 0 ? 0 : lib.cursor + move)));
    if (!e.shiftKey) lib.sel.clear();
    lib.sel.add(lib.items[lib.cursor].id); lib.anchor = e.shiftKey ? lib.anchor : lib.cursor;
    updateSelectionUI();
    $(`#grid .tile[data-id="${lib.items[lib.cursor].id}"]`)?.scrollIntoView({ block: "nearest" });
    if (lib.cursor > lib.items.length - cols * 3) runSearch(false);
    return;
  }
  if (e.key === "Enter" && lib.cursor >= 0) openViewer(lib.cursor);
  else if ((e.ctrlKey || e.metaKey) && e.key === "a") { e.preventDefault(); selectAllResults(); }
  else if (e.key === "Escape") { lib.sel.clear(); updateSelectionUI(); }
  else await quickKeys(e, [...lib.sel]);
});

async function quickKeys(e, ids) {
  if (!ids.length) return false;
  if (e.key === "Delete" || e.key === "Backspace") {
    if (lib.query.includes("is:trashed")) return false;
    await trashIds(ids); return true;
  }
  return false;
}

function refreshTiles(ids) {
  for (const id of ids) {
    const f = lib.items.find((x) => x.id === id); const t = $(`#grid .tile[data-id="${id}"]`);
    if (f && t) t.outerHTML = tileHTML(f);
  }
  updateSelectionUI();
}

async function trashIds(ids) {
  if (ids.length > 1 && !(await confirmBox(`Move ${ids.length} files to the trash? (You can restore them in Clean up → Trash.)`))) return;
  const r = await call("trash", { ids });
  toast(`Moved ${r.moved} files (${bytes(r.bytes)}) to trash${r.errors.length ? `, ${r.errors.length} errors` : ""}`, r.errors.length > 0);
  const gone = new Set(ids);
  lib.items = lib.items.filter((f) => !gone.has(f.id));
  ids.forEach((id) => $(`#grid .tile[data-id="${id}"]`)?.remove());
  lib.sel.clear(); lib.total -= r.moved; updateSelectionUI(); refreshNavStats();
}

// ---------- detail panel ----------
let detailToken = 0;
async function renderDetail() {
  const el = $("#detail");
  const ids = [...lib.sel];
  const token = ++detailToken;
  if (!ids.length) {
    el.innerHTML = `<p class="muted">Select a photo to see its details. Select several (Shift/Ctrl-click, or “Select all results”) to label them together.</p>
      <div class="section"><h4>Workflow</h4><ol class="small muted" style="padding-left:18px">
      <li>Import &amp; scan your Takeout folder</li><li>Clean up junk &amp; duplicates</li><li>Compress (in place)</li><li>Organize: folders → events → places → people</li><li>Search and enjoy</li></ol></div>`;
    return;
  }
  if (ids.length > 1) { renderBulk(el, ids); return; }
  const d = await invoke("file_detail", { id: ids[0] });
  if (token !== detailToken) return;
  const dateSrc = DATE_SRC[d.taken_src] || d.taken_src || "";
  el.innerHTML = `
    ${d.thumb ? `<img class="preview" src="${src(d.thumb)}" alt="">` : `<div class="preview ph" style="height:120px;display:grid;place-items:center">${esc(d.kind)}</div>`}
    <h3>${esc(d.file_name)}</h3>
    <dl class="meta">
      <dt>Date</dt><dd>${fmtDateP(d.taken_at, d.date_prec)} <span class="muted small">${esc(dateSrc)}</span> <button class="ghost small" id="d-setdate">edit</button></dd>
      <dt>Origin</dt><dd>${originSelect("d-origin", d.origin, d.origin_src)}</dd>
      <dt>Size</dt><dd>${bytes(d.size)}${d.width ? ` · ${d.width}×${d.height}` : ""}${d.duration ? ` · ${dur(d.duration)}` : ""}</dd>
      ${factsHTML(d)}
      <dt>Location</dt><dd>${d.lat != null
        ? `<a href="#" id="d-map" title="Show on the map">${d.lat.toFixed(5)}, ${d.lon.toFixed(5)}</a> <span class="muted small">${d.gps_src === "manual" ? "set by you" : "camera"}</span><br><button class="ghost small" id="d-pick">Move</button> <button class="ghost small" id="d-near">Nearby</button> <button class="ghost small" id="d-unloc">Remove</button>`
        : `<span class="muted">none</span> <button class="ghost small" id="d-pick">Set on map</button>`}</dd>
      <dt>Path</dt><dd><a href="#" id="d-path" title="Show this folder">${esc(d.rel_path)}</a><br><button class="ghost small" id="d-open" title="Open with the default app">Open</button> <button class="ghost small" id="d-reveal" title="Show in file manager">Show in folder</button></dd>
      ${d.compressed_at && d.orig_size !== d.size ? `<dt>Compressed</dt><dd>${bytes(d.orig_size)} → ${bytes(d.size)}</dd>` : ""}
      ${d.error ? `<dt>Error</dt><dd style="color:var(--danger)">${esc(d.error)}</dd>` : ""}
    </dl>
    <details class="section prov"><summary class="small muted">Checksum &amp; history</summary><dl class="meta">${provenanceHTML(d)}</dl></details>
    <div class="section"><h4>Labels</h4>
      <div class="chips">${d.labels.map((l) => chipHTML(l, d.taken_at)).join("") || `<span class="muted small">none yet</span>`}</div>
      ${addLabelHTML()}
    </div>
    <div class="section"><h4>Notes</h4><textarea id="d-notes" placeholder="Who, where, what happened…">${esc(d.notes || "")}</textarea></div>
    ${d.duplicates.length ? `<div class="section"><h4>${d.duplicates.length} identical cop${d.duplicates.length > 1 ? "ies" : "y"}</h4>${d.duplicates.map((x) => `<div class="small muted">${esc(x.rel_path)} <span>${esc(x.status)}</span></div>`).join("")}</div>` : ""}
    <div class="section row"><button class="danger small" id="d-trash">${d.status === "trashed" ? "Restore" : "Move to trash"}</button></div>`;
  wireAddLabel(el, [d.id]);
  wireChips(el, [d.id]);
  $("#d-origin").addEventListener("change", async (e) => { await call("update_files", { ids: [d.id], update: { origin: e.target.value } }); renderDetail(); });
  $("#d-notes").addEventListener("change", (e) => call("update_files", { ids: [d.id], update: { notes: e.target.value } }));
  $("#d-open").addEventListener("click", () => call("open_path", { path: d.abs_path }));
  $("#d-reveal").addEventListener("click", () => call("reveal", { path: d.abs_path }));
  $(".preview", el).addEventListener("click", () => openViewer(indexOfId(d.id)));
  $("#d-path").addEventListener("click", (e) => { e.preventDefault(); const dir = d.rel_path.split("/").slice(0, -1).join("/"); setQuery(`path:"${dir}/"`); });
  $("#d-near")?.addEventListener("click", (e) => { e.preventDefault(); setQuery(`near:${d.lat.toFixed(4)},${d.lon.toFixed(4)},1`); });
  $("#d-map")?.addEventListener("click", (e) => { e.preventDefault(); showOnMap(d.lat, d.lon); });
  $("#d-pick").addEventListener("click", () => startPick([d.id]));
  $("#d-unloc")?.addEventListener("click", () => removeLocation([d.id]));
  $("#d-setdate").addEventListener("click", async () => {
    const v = await askDate(d.taken_at, d.date_prec); if (!v) return;
    await call("update_files", { ids: [d.id], update: { date: v } });
    const f = lib.items.find((x) => x.id === d.id); const nd = await invoke("file_detail", { id: d.id });
    if (f) { f.taken_at = nd.taken_at; f.date_prec = nd.date_prec; refreshTiles([d.id]); }
    renderDetail();
  });
  $("#d-trash").addEventListener("click", async () => {
    if (d.status === "trashed") { await call("restore", { ids: [d.id] }); toast("Restored"); runSearch(); }
    else trashIds([d.id]);
  });
}

// "+1y2d-3h" → seconds (a year counts as 365 days)
function parseShift(s) {
  const unit = { y: 365 * 86400, d: 86400, h: 3600, m: 60 };
  let total = 0, sign = 1, any = false;
  for (const m of (s || "").replace(/\s+/g, "").matchAll(/([+-]?)(\d+)([ydhm])/gi)) {
    if (m[1]) sign = m[1] === "-" ? -1 : 1;
    total += sign * +m[2] * unit[m[3].toLowerCase()]; any = true;
  }
  return any ? total : 0;
}

// Age (whole years) of someone born `birth` ("1950", "1950-03", "1950-03-21")
// in a photo taken at `taken` (naive local time as unix seconds). Same rule as the catalog.
function ageAt(birth, taken) {
  if (!birth || taken == null) return null;
  const [y, m = 7, d = m === 7 && birth.length === 4 ? 1 : 15] = birth.split("-").map(Number);
  const t = new Date(taken * 1000);
  let age = t.getUTCFullYear() - y;
  if (t.getUTCMonth() + 1 < m || (t.getUTCMonth() + 1 === m && t.getUTCDate() < d)) age--;
  return age;
}
function chipHTML(l, taken) {
  const age = l.kind === "person" ? ageAt(l.birth_date, taken) : null;
  return `<span class="chip ${l.kind}" data-label="${l.id}" title="${esc(KIND_NAMES[l.kind])}${l.birth_date ? `, born ${esc(l.birth_date)}` : ""} — click to search"><b>${esc(l.name)}</b>${age != null ? ` <span class="muted">(${age})</span>` : ""}<button class="x" title="Remove">×</button></span>`;
}
function addLabelHTML() {
  return `<div class="addlabel">${KINDS.map((k) => `<span class="k-${k}">${{ person: "＋ Person", place: "＋ Place", event: "＋ Event" }[k]}</span><input data-kind="${k}" list="dl-${k}" placeholder="${{ person: "Name (e.g. Vovó Maria)", place: "Brasil/Bahia/Salvador", event: "Natal 2008" }[k]}">`).join("")}</div>`;
}
function wireAddLabel(el, ids) {
  $$(".addlabel input", el).forEach((inp) => inp.addEventListener("keydown", async (e) => {
    if (e.key !== "Enter" || !inp.value.trim()) return;
    e.stopPropagation();
    const names = inp.dataset.kind === "person" ? inp.value.split(",").map((s) => s.trim()).filter(Boolean) : [inp.value.trim()];
    for (const name of names) await call("assign_new", { fileIds: ids, kind: inp.dataset.kind, name });
    toast(`${names.join(", ")} → ${ids.length} file${ids.length > 1 ? "s" : ""}`);
    const kind = inp.dataset.kind;
    await refreshLabels(); await renderDetail();
    $(`#detail .addlabel input[data-kind="${kind}"]`)?.focus();
  }));
}
function wireChips(el, ids) {
  $$(".chip", el).forEach((c) => c.addEventListener("click", async (e) => {
    const id = +c.dataset.label; const l = labelCache.find((x) => x.id === id);
    if (e.target.classList.contains("x")) {
      await call("unassign", { fileIds: ids, labelId: id }); renderDetail();
    } else if (l) setQuery(`${l.kind}:"${l.name}"`);
  }));
}

async function renderBulk(el, ids) {
  el.innerHTML = `<h3>${num(ids.length)} selected</h3>
    <div class="section"><h4>Add to all</h4>${addLabelHTML()}<p class="small muted">Press Enter to apply. Several people: separate with commas.</p></div>
    <div class="section"><h4>Remove from all</h4><div class="chips" id="bulk-labels"><span class="muted small">loading…</span></div></div>
    <div class="section"><h4>Date &amp; origin</h4><div class="row" style="margin:0">
      <button class="small" id="b-date">Set date…</button>
      <select id="b-origin"><option value="">Origin…</option>${Object.entries(ORIGINS).map(([k, v]) => `<option value="${k}">${v}</option>`).join("")}</select>
      <button class="small ghost" id="b-rev">Mark reviewed</button></div>
      <p class="small muted">A date can be partial: 1985, 1985-06 or 1980s.</p></div>
    <div class="section"><h4>Location</h4><div class="row" style="margin:0">
      <button class="small" id="b-pick">Set on map</button><button class="small ghost" id="b-unloc">Remove location</button></div>
      <p class="small muted">Click where they were taken, or on one of your places to also label them.</p></div>
    <div class="section"><h4>Fix dates</h4><div class="row" style="margin:0">
      <input id="b-shift" placeholder="+1y  -3h  +2d  +1y2d3h" style="width:150px"><button class="small" id="b-shift-go">Shift dates</button></div>
      <p class="small muted">For a camera whose clock was wrong. y = years, d = days, h = hours, m = minutes.</p></div>
    <div class="section row"><button class="danger small" id="b-trash">Move ${num(ids.length)} to trash</button></div>`;
  wireAddLabel(el, ids);
  $("#b-date").addEventListener("click", async () => {
    const v = await askDate(null); if (!v) return;
    if (!(await confirmBox(`Set the date of ${ids.length} files to ${v}?`))) return;
    await call("update_files", { ids, update: { date: v } }); toast(`Date set on ${ids.length} files`); runSearch();
  });
  $("#b-origin").addEventListener("change", async (e) => {
    if (!e.target.value) return;
    await call("update_files", { ids, update: { origin: e.target.value } }); toast(`${ORIGINS[e.target.value]} → ${ids.length} files`); e.target.value = "";
  });
  $("#b-rev").addEventListener("click", async () => { await call("update_files", { ids, update: { reviewed: true } }); toast(`Marked ${ids.length} files reviewed`); });
  $("#b-trash").addEventListener("click", () => trashIds(ids));
  $("#b-pick").addEventListener("click", () => startPick(ids));
  $("#b-unloc").addEventListener("click", () => removeLocation(ids));
  $("#b-shift-go").addEventListener("click", async () => {
    const secs = parseShift($("#b-shift").value);
    if (!secs) return toast("Write something like +1y, -3h, +2d or +1y2d3h", true);
    if (!(await confirmBox(`Shift the date of ${ids.length} files by ${$("#b-shift").value.trim()}?`))) return;
    const n = await call("shift_dates", { ids, seconds: secs }); toast(`Shifted ${n} dates`); runSearch();
  });
  // union of labels on the first 300 selected (cheap enough)
  const token = detailToken;
  const seen = new Map();
  for (const id of ids.slice(0, 300)) {
    const d = await invoke("file_detail", { id });
    if (token !== detailToken) return;
    d.labels.forEach((l) => seen.set(l.id, l));
  }
  const box = $("#bulk-labels");
  if (!box) return;
  box.innerHTML = [...seen.values()].map((l) => chipHTML(l)).join("") || `<span class="muted small">none</span>`;
  wireChips(el, ids);
}

// ---------- viewer ----------
let viewerIndex = -1;
const STILL_EXT = /\.(jpe?g|png|gif|webp|bmp|avif)$/i;
async function openViewer(i) {
  if (i < 0 || i >= lib.items.length) return;
  viewerIndex = i;
  const f = lib.items[i];
  lib.sel = new Set([f.id]); lib.cursor = i; updateSelectionUI();
  let media;
  if (f.kind === "video") media = `<video src="${src(f.abs_path)}" controls autoplay></video>`;
  else if (STILL_EXT.test(f.file_name)) media = `<img src="${src(f.abs_path)}" alt="" onerror="this.src='${src(f.thumb)}'">`;
  else media = `<img src="${src(f.thumb)}" alt=""><div class="muted small" style="position:absolute;bottom:10px">Preview only (${esc(f.file_name.split(".").pop())} can't be shown in the browser)</div>`;
  const lb = $("#lightbox");
  lb.innerHTML = `<div class="stage">${media}<button class="nav prev">‹</button><button class="nav next">›</button><button class="close">✕</button></div>
    <div class="bar"><b>${esc(f.file_name)}</b><span class="muted">${fmtDateP(f.taken_at, f.date_prec)}</span><span class="muted">${esc(f.rel_path)}</span><span class="spacer"></span><span class="muted small">${i + 1} / ${num(lib.total)} · Del trash · Esc close</span></div>`;
  lb.classList.remove("hidden");
  $(".prev", lb).onclick = () => openViewer(viewerIndex - 1);
  $(".next", lb).onclick = async () => { if (viewerIndex + 1 >= lib.items.length) await runSearch(false); openViewer(viewerIndex + 1); };
  $(".close", lb).onclick = closeViewer;
}
function closeViewer() { $("#lightbox").classList.add("hidden"); $("#lightbox").innerHTML = ""; viewerIndex = -1; $("#grid").focus(); }
document.addEventListener("keydown", async (e) => {
  if (viewerIndex < 0) {
    if (e.key === "?" && !/INPUT|TEXTAREA/.test(document.activeElement.tagName)) $("#help").showModal();
    return;
  }
  if (e.key === "Escape") closeViewer();
  else if (e.key === "ArrowRight") { if (viewerIndex + 1 >= lib.items.length) await runSearch(false); openViewer(viewerIndex + 1); }
  else if (e.key === "ArrowLeft") openViewer(viewerIndex - 1);
  else {
    const id = lib.items[viewerIndex]?.id; const wasDelete = e.key === "Delete" || e.key === "Backspace";
    const idx = viewerIndex;
    if (await quickKeys(e, [id])) {
      if (wasDelete) { if (lib.items.length) openViewer(Math.min(idx, lib.items.length - 1)); else closeViewer(); }
      else toast(e.key.toLowerCase() === "f" ? "Favourite toggled" : `Rating ${e.key}`);
    }
  }
});

views.library = () => { if (!lib.items.length) runSearch(); };

// =====================================================================
// IMPORT
// =====================================================================
views.import = async () => {
  const [roots, s, info] = await Promise.all([invoke("roots"), invoke("stats"), invoke("app_info")]);
  $("#roots").innerHTML = roots.length
    ? `<tr><th>Folder</th><th class="num">Files</th><th class="num">Size</th><th></th></tr>` + roots.map((r) => `<tr><td>${esc(r.path)}</td><td class="num">${num(r.file_count)}</td><td class="num">${bytes(r.total_size)}</td>
      <td style="text-align:right"><button class="small" data-scan="${r.id}">Scan</button> <button class="small ghost" data-remove="${r.id}" title="Forget this folder (files are not touched)">Remove</button></td></tr>`).join("")
    : `<tr><td class="muted">No folders yet — add the folder where you extracted your Takeout.</td></tr>`;
  const card = (big, title, sub = "") => `<div class="card"><div class="big">${big}</div><div class="title">${title}</div><div class="muted small">${sub}</div></div>`;
  const pct = (a, b) => (b ? Math.round((a / b) * 100) + "%" : "—");
  $("#stats").innerHTML = [
    card(num(s.total_files), "files", bytes(s.total_size)),
    card(num(s.media_files), "photos & videos", s.by_kind.filter((k) => ["image", "raw", "video"].includes(k.kind)).map((k) => `${k.kind} ${num(k.count)}`).join(" · ")),
    card(pct(s.with_date, s.media_files), "have a real date", `${num(s.with_date)} of ${num(s.media_files)}`),
    card(pct(s.with_gps, s.media_files), "have GPS", num(s.with_gps)),
    card(pct(s.labelled, s.media_files), "organised (≥1 label)", num(s.labelled)),
    card(num(s.trashed_files), "in trash", bytes(s.trashed_size)),
    card(s.labels.map(([k, n]) => `${n}`).join(" / ") || "0", "labels", s.labels.map(([k, n]) => `${KIND_NAMES[k] || k}: ${n}`).join(" · ")),
    card(bytes(s.saved_bytes), "saved by compressing", `${num(s.compressed)} of ${num(s.media_files)} files processed`),
  ].join("") + `<div class="card" style="grid-column:1/-1"><div class="title">By type</div><table class="table">${s.by_kind.map((k) => `<tr><td>${k.kind}</td><td class="num">${num(k.count)}</td><td class="num">${bytes(k.size)}</td></tr>`).join("")}</table></div>`;
  $("#env-warn").innerHTML = (!info.ffmpeg || !info.ffprobe)
    ? `<div class="warnbox"><b>ffmpeg not found.</b> Photos work without it, but video thumbnails/dates, HEIC previews and video compression need <code>ffmpeg</code> and <code>ffprobe</code> on your PATH (Windows: <code>winget install ffmpeg</code> · macOS: <code>brew install ffmpeg</code> · Linux: your package manager). Restart the app afterwards.</div>` : "";
  $("#env-warn").innerHTML += `<p class="muted small">Catalog &amp; thumbnails: <code>${esc(info.data_dir)}</code></p>`;
};
$("#roots").addEventListener("click", async (e) => {
  const scan = e.target.dataset.scan, rem = e.target.dataset.remove;
  if (scan) startScan(+scan);
  if (rem && (await confirmBox("Forget this folder? Its catalog entries and labels are removed. Files on disk are NOT touched."))) { await call("remove_root", { id: +rem }); views.import(); }
});
$("#add-root").addEventListener("click", async () => {
  const p = await pickFolder("Choose the folder to organise (e.g. your extracted Takeout)");
  if (!p) return;
  const id = await call("add_root", { path: p });
  views.import(); startScan(id);
});
$("#scan-all").addEventListener("click", () => startScan(null));
async function startScan(rootId) {
  await call("start_scan", { rootId, options: { thumbnails: $("#opt-thumbs").checked, perceptual: $("#opt-phash").checked, force: $("#opt-force").checked } });
  showJob("Scanning…");
}

// ---------- background jobs ----------
function showJob(text) { $("#jobbar").classList.remove("hidden"); $("#job-text").textContent = text; }
$("#job-cancel").addEventListener("click", () => invoke("cancel_job"));
T.event.listen("job-progress", ({ payload: p }) => {
  showJob(`${p.job} · ${p.phase} · ${num(p.done)}${p.total ? " / " + num(p.total) : ""}${p.current ? " · " + p.current : ""}`);
  const bar = $("#job-progress");
  if (p.total) { bar.max = p.total; bar.value = p.done; } else bar.removeAttribute("value");
});
T.event.listen("job-finished", ({ payload }) => {
  $("#jobbar").classList.add("hidden");
  if (!payload.ok) return toast(`${payload.job} failed: ${payload.error}`, true);
  if (payload.job === "scan") {
    const r = payload.result.reduce((a, [, x]) => { for (const k in x) if (typeof x[k] === "number") a[k] = (a[k] || 0) + x[k]; a.cancelled ||= x.cancelled; return a; }, {});
    toast(`Scan ${r.cancelled ? "cancelled" : "finished"}: ${num(r.new_or_changed)} new/changed, ${num(r.unchanged)} unchanged, ${num(r.missing)} missing${r.people_imported ? `, ${num(r.people_imported)} people tags imported` : ""}${r.errors ? `, ${num(r.errors)} errors` : ""}`);
    refreshLabels(); refreshNavStats();
    if ($("#view-import").classList.contains("active")) views.import();
    if (goneChecking || $("#cleanup-gone").classList.contains("active")) { goneChecking = false; loadGone(); }
    else if (r.missing) toast(`${num(r.missing)} files are no longer on disk`, false, { label: "Review", fn: () => { show("cleanup"); $('#cleanup-tabs button[data-tab="gone"]').click(); } });
    runSearch();
  } else if (payload.job === "refile" || payload.job === "refile-undo") {
    const r = payload.result, undo = payload.job === "refile-undo";
    toast(`${undo ? "Undo" : "Re-file"} ${r.cancelled ? "cancelled" : "finished"}: ${num(r.moved)} files moved${r.folders_removed ? `, ${num(r.folders_removed)} empty folders removed` : ""}${r.errors.length ? `, ${r.errors.length} problems` : ""}`, r.errors.length > 0);
    $("#rf-out").innerHTML = r.errors.length ? `<details open><summary>${r.errors.length} files could not be moved (left where they were)</summary><pre class="small">${esc(r.errors.join("\n"))}</pre></details>` : "";
    lib.items = []; refreshNavStats(); loadRefile(true);
  } else if (payload.job === "compress") {
    const r = payload.result;
    $("#compress-report").innerHTML = `<div class="card"><div class="title">Compression ${r.cancelled ? "cancelled" : "finished"}</div>
      <p>${num(r.processed)} files checked: <b>${num(r.replaced)} replaced</b> by a smaller version, ${num(r.kept)} left as they were${r.skipped ? `, ${num(r.skipped)} skipped (changed on disk — scan again)` : ""}.<br>
      ${bytes(r.bytes_before)} → <b>${bytes(r.bytes_after)}</b> (${r.bytes_before ? Math.round(100 - (r.bytes_after / r.bytes_before) * 100) : 0}% smaller)</p>
      ${r.errors.length ? `<details><summary>${r.errors.length} errors (those files were left untouched)</summary><pre class="small">${esc(r.errors.join("\n"))}</pre></details>` : ""}</div>`;
    toast("Compression finished"); refreshNavStats(); lib.items = []; views.compress?.();
  }
});

// =====================================================================
// CLEANUP
// =====================================================================
const cleanupShow = tabs("cleanup-tabs", "cleanup", (t) => ({ junk: loadJunk, dupes: loadDupes, similar: loadSimilar, trash: loadTrash, gone: loadGone })[t]());

// ---------- deleted from disk (outside the app) ----------
let goneChecking = false;
async function loadGone() {
  const g = await call("gone_counts");
  const n = g.missing + g.deleted;
  $("#gone-forget").disabled = !n;
  $("#gone-forget").textContent = n ? `Forget ${num(n)} files` : "Forget them";
  $("#gone-info").textContent = n
    ? `${num(g.missing)} deleted outside the app${g.deleted ? ` · ${num(g.deleted)} from emptied trash` : ""}${g.with_labels ? ` · ${num(g.with_labels)} had labels or notes` : ""}`
    : goneChecking ? "" : "Nothing to forget.";
  const r = await call("search", { query: "is:missing sort:path", offset: 0, limit: 500 });
  $("#gone-grid").innerHTML = r.items.map((f) => tileHTML(f, "", null).replace(/<\/div>$/, `<span class="cap">${esc(f.rel_path)}</span></div>`)).join("");
}
$("#gone-check").addEventListener("click", async () => {
  goneChecking = true; $("#gone-info").textContent = "Checking…";
  await call("start_scan", { rootId: null, options: { thumbnails: true, perceptual: true, force: false } });
});
$("#gone-forget").addEventListener("click", async () => {
  const g = await call("gone_counts");
  const n = g.missing + g.deleted;
  if (!(await confirmBox(`Remove ${num(n)} files that are no longer on disk from the catalog?${g.with_labels ? `\n\n${num(g.with_labels)} of them had labels or notes: where an identical copy still exists, they are moved to it; otherwise they are lost.` : ""}\n\nNothing on disk or on Google Drive is touched.`))) return;
  const r = await call("forget_gone");
  toast(`Forgot ${num(r.forgotten)} files${r.carried_over ? ` · labels kept on ${num(r.carried_over)} moved/renamed ${r.carried_over === 1 ? "copy" : "copies"}` : ""}`);
  goneChecking = false; loadGone(); refreshNavStats(); lib.items = [];
});
views.cleanup = cleanupShow;

let junkKey = null;
async function loadJunk() {
  const cats = await call("cleanup_summary");
  $("#junk-cards").innerHTML = cats.map((c) => `<div class="card clickable${c.key === junkKey ? " active" : ""}" data-key="${c.key}">
    <div class="big">${num(c.count)}</div><div class="title">${esc(c.title)}</div><div class="muted small">${bytes(c.size)} · ${esc(c.description)}</div></div>`).join("");
  if (junkKey) reviewJunk(junkKey, cats.find((c) => c.key === junkKey));
}
$("#junk-cards").addEventListener("click", async (e) => {
  const k = e.target.closest(".card")?.dataset.key; if (!k) return;
  junkKey = k; loadJunk();
});
const junkSel = new Set();
async function reviewJunk(key, cat) {
  junkSel.clear();
  const files = await call("cleanup_list", { key, offset: 0, limit: 600 });
  $("#junk-review").innerHTML = `<div class="group"><div class="head"><b>${esc(cat.title)}</b><span class="muted">${num(cat.count)} files · ${bytes(cat.size)}${cat.count > files.length ? ` · showing the ${files.length} largest` : ""}</span><span class="spacer"></span>
    <button class="small" id="junk-trash-sel">Trash selected</button>
    <button class="small danger" id="junk-trash-all">Trash all ${num(cat.count)}</button></div>
    <div class="grid" id="junk-grid">${files.map((f) => tileHTML(f, "", null).replace(/<\/div>$/, `<span class="cap">${esc(f.rel_path)} · ${bytes(f.size)}</span></div>`)).join("")}</div></div>`;
  $("#junk-grid").addEventListener("click", (e) => {
    const t = e.target.closest(".tile"); if (!t) return; const id = +t.dataset.id;
    junkSel.has(id) ? junkSel.delete(id) : junkSel.add(id); t.classList.toggle("sel");
  });
  $("#junk-grid").addEventListener("dblclick", (e) => { const t = e.target.closest(".tile"); const f = files.find((x) => x.id === +t?.dataset.id); if (f) call("open_path", { path: f.abs_path }); });
  $("#junk-trash-sel").addEventListener("click", async () => {
    if (!junkSel.size) return toast("Click files to select them first");
    const r = await call("trash", { ids: [...junkSel] }); toast(`Trashed ${r.moved} files (${bytes(r.bytes)})`); loadJunk(); refreshNavStats();
  });
  $("#junk-trash-all").addEventListener("click", async () => {
    const warn = cat.bulk_safe ? "" : "\n\nThis category may contain things you want — did you review it?";
    if (!(await confirmBox(`Move all ${cat.count} files (${bytes(cat.size)}) in “${cat.title}” to the trash?${warn}`))) return;
    const r = await call("trash_category", { key }); toast(`Trashed ${r.moved} files (${bytes(r.bytes)})`); loadJunk(); refreshNavStats();
  });
}

async function loadDupes() {
  const groups = await call("exact_dupes", { offset: 0, limit: 150 });
  const sum = await call("cleanup_summary");
  const ex = sum.find((c) => c.key === "exact_dupes");
  $("#dupes-trash-all").textContent = `Trash every extra copy (${num(ex.count)} files, ${bytes(ex.size)})`;
  $("#dupes-list").innerHTML = groups.length ? groups.map((g) => `<div class="group" data-keep="${g.keep_id}">
    <div class="head"><b>${g.files.length} copies</b><span class="muted">${bytes(g.wasted)} wasted</span><span class="spacer"></span><button class="small" data-trash-extras>Keep green, trash others</button></div>
    <div class="grid">${g.files.map((f) => tileHTML(f, f.id === g.keep_id ? " keep" : "", null).replace(/<\/div>$/, `<span class="cap">${esc(f.rel_path)}</span></div>`)).join("")}</div></div>`).join("")
    : `<p class="muted">No exact duplicates. 🎉</p>`;
}
$("#dupes-list").addEventListener("click", async (e) => {
  const g = e.target.closest(".group"); if (!g) return;
  const tile = e.target.closest(".tile");
  if (tile) { // choose keeper
    $$(".tile", g).forEach((t) => t.classList.toggle("keep", t === tile)); g.dataset.keep = tile.dataset.id; return;
  }
  if (e.target.matches("[data-trash-extras]")) {
    const ids = $$(".tile", g).map((t) => +t.dataset.id).filter((id) => id !== +g.dataset.keep);
    const r = await call("trash", { ids }); toast(`Trashed ${r.moved} copies (${bytes(r.bytes)})`); g.remove(); refreshNavStats();
  }
});
$("#dupes-trash-all").addEventListener("click", async () => {
  if (!(await confirmBox("Move every extra copy of every exact duplicate to the trash? One copy of each file is always kept."))) return;
  const r = await call("trash_category", { key: "exact_dupes" }); toast(`Trashed ${r.moved} copies (${bytes(r.bytes)})`); loadDupes(); refreshNavStats();
});

$("#sim-dist").addEventListener("input", (e) => ($("#sim-dist-v").textContent = e.target.value));
$("#sim-load").addEventListener("click", loadSimilar);
async function loadSimilar() {
  $("#similar-list").innerHTML = `<p class="muted">Comparing…</p>`;
  const groups = await call("similar_groups", { maxDistance: +$("#sim-dist").value, offset: 0, limit: 120 });
  $("#similar-list").innerHTML = groups.length ? groups.map((g) => `<div class="group">
    <div class="head"><b>${g.files.length} similar</b><span class="muted">${bytes(g.wasted)} if only the green one is kept</span><span class="spacer"></span>
    <button class="small" data-mark-others>Mark all but keeper</button><button class="small danger" data-trash-marked>Trash marked</button></div>
    <div class="grid">${g.files.map((f) => { const w = (g.worse || []).find((x) => x[0] === f.id); return tileHTML(f, f.id === g.keep_id ? " keep" : w ? " marked" : "", null).replace(/<\/div>$/, `${w ? `<span class="why" title="${esc(w[1])}">${esc(w[1])}</span>` : ""}<span class="cap">${f.width || "?"}×${f.height || "?"} · ${bytes(f.size)} · ${esc(f.rel_path)}</span></div>`); }).join("")}</div></div>`).join("")
    : `<p class="muted">No similar photos at this strictness.</p>`;
}
$("#similar-list").addEventListener("click", async (e) => {
  const g = e.target.closest(".group"); if (!g) return;
  const tile = e.target.closest(".tile");
  if (tile) { tile.classList.toggle("marked"); return; }
  if (e.target.matches("[data-mark-others]")) $$(".tile", g).forEach((t) => t.classList.toggle("marked", !t.classList.contains("keep")));
  if (e.target.matches("[data-trash-marked]")) {
    const ids = $$(".tile.marked", g).map((t) => +t.dataset.id);
    if (!ids.length) return toast("Click photos to mark them first");
    const r = await call("trash", { ids }); toast(`Trashed ${r.moved} photos`); $$(".tile.marked", g).forEach((t) => t.remove()); refreshNavStats();
  }
});

const trashSel = new Set();
async function loadTrash() {
  trashSel.clear();
  const r = await call("search", { query: "is:trashed sort:-added", offset: 0, limit: 2000 });
  $("#trash-grid").innerHTML = r.items.map((f) => tileHTML(f, "", null).replace(/<\/div>$/, `<span class="cap">${esc(f.rel_path)}</span></div>`)).join("") || `<p class="muted">Trash is empty.</p>`;
  $("#trash-empty").textContent = `Empty trash (${num(r.total)} files, ${bytes(r.total_size)})`;
}
$("#trash-grid").addEventListener("click", (e) => { const t = e.target.closest(".tile"); if (!t) return; const id = +t.dataset.id; trashSel.has(id) ? trashSel.delete(id) : trashSel.add(id); t.classList.toggle("sel"); });
$("#trash-restore").addEventListener("click", async () => { if (!trashSel.size) return toast("Select files to restore"); const r = await call("restore", { ids: [...trashSel] }); toast(`Restored ${r.moved} files`); loadTrash(); refreshNavStats(); });
$("#trash-empty").addEventListener("click", async () => {
  if (!(await confirmBox("Permanently delete every file in the trash from this disk? This cannot be undone.\n\n(The originals on Google Drive are not affected.)"))) return;
  const r = await call("empty_trash"); toast(`Deleted ${r.moved} files, freed ${bytes(r.bytes)}`); loadTrash();
});

// =====================================================================
// ORGANIZE
// =====================================================================
const orgShow = tabs("org-tabs", "org", (t) => ({ folders: loadFolders, events: loadEvents, places: loadPlaces, labels: loadLabels, refile: loadRefile })[t]());
views.organize = orgShow;

let folderData = [];
async function loadFolders() {
  folderData = await call("folders", { rootId: null, filter: $("#folder-filter").value });
  const rows = folderData.filter((f) => f.media > 0);
  $("#folders").innerHTML = `<tr><th></th><th>Folder</th><th class="num">Photos/videos</th><th>Dates</th><th class="num">Organised</th><th>Label the whole folder as…</th></tr>` +
    rows.map((f, i) => {
      const leaf = f.dir.split("/").pop() || "(top folder)";
      const pct = f.media ? Math.round((f.labelled / f.media) * 100) : 0;
      return `<tr data-i="${folderData.indexOf(f)}"><td>${f.cover ? `<img class="cover" src="${src(f.cover)}" alt="">` : ""}</td>
      <td><a href="#" data-open>${esc(f.dir || "(top folder)")}</a></td><td class="num">${num(f.media)}</td>
      <td class="small">${f.first_taken ? `${ymd(f.first_taken)} → ${ymd(f.last_taken)}` : "—"}</td><td class="num">${pct}%</td>
      <td><div class="row" style="margin:0;flex-wrap:nowrap"><select data-kind><option value="event">Event</option><option value="place">Place</option><option value="person">Person</option></select>
      <input data-name list="dl-event" value="${esc(leaf)}" style="width:190px"><label class="small"><input type="checkbox" data-rec> + subfolders</label><button class="small" data-apply>Apply</button></div></td></tr>`;
    }).join("");
}
$("#folder-filter").addEventListener("input", debounce(loadFolders, 300));
$("#folders").addEventListener("change", (e) => { if (e.target.matches("[data-kind]")) e.target.closest("tr").querySelector("[data-name]").setAttribute("list", "dl-" + e.target.value); });
$("#folders").addEventListener("click", async (e) => {
  const tr = e.target.closest("tr[data-i]"); if (!tr) return;
  const f = folderData[+tr.dataset.i];
  if (e.target.matches("[data-open]")) { e.preventDefault(); show("library"); setQuery(`path:"${f.dir}/" type:media`); }
  if (e.target.matches("[data-apply]")) {
    const kind = $("[data-kind]", tr).value, name = $("[data-name]", tr).value.trim(); if (!name) return;
    const n = await call("assign_folder", { rootId: f.root_id, dir: f.dir, recursive: $("[data-rec]", tr).checked, kind, name });
    toast(`${kind} “${name}” added to ${n} files`); refreshLabels(); loadFolders(); refreshNavStats();
  }
});

$("#ev-load").addEventListener("click", loadEvents);
async function loadEvents() {
  $("#events-list").innerHTML = `<p class="muted">Looking for bursts of photos…</p>`;
  const list = await call("event_suggestions", { gapHours: +$("#ev-gap").value, minFiles: +$("#ev-min").value, onlyUnlabelled: $("#ev-unl").checked });
  $("#events-list").innerHTML = list.length ? list.slice(0, 300).map((s, i) => {
    const days = Math.round((s.end_at - s.start_at) / 86400);
    const span = ymd(s.start_at) === ymd(s.end_at) ? fmtDate(s.start_at) + " – " + fmtDate(s.end_at).slice(11) : `${ymd(s.start_at)} → ${ymd(s.end_at)} (${days + 1} days)`;
    return `<div class="sugg" data-start="${s.start_at}" data-end="${s.end_at}"><div class="thumbs">${s.samples.map((t) => `<img loading="lazy" src="${src(t)}" alt="">`).join("")}</div>
      <div class="info"><b>${span}</b><span class="muted small">${num(s.count)} photos${s.folder_hint ? ` · folder “${esc(s.folder_hint)}”` : ""}${s.existing_event ? ` · already: <b>${esc(s.existing_event)}</b>` : ""}</span>
      <div class="row" style="margin:0"><input data-name list="dl-event" placeholder="Event name" value="${esc(s.existing_event || s.folder_hint || "")}" style="flex:1"><button class="small primary" data-apply>Name</button><button class="small ghost" data-view>View</button></div></div></div>`;
  }).join("") + (list.length > 300 ? `<p class="muted">…and ${list.length - 300} more. Name these first or raise the minimum.</p>` : "")
    : `<p class="muted">No suggestions. Try a smaller minimum or larger gap.</p>`;
}
$("#events-list").addEventListener("click", async (e) => {
  const c = e.target.closest(".sugg"); if (!c) return;
  const start = +c.dataset.start, end = +c.dataset.end;
  if (e.target.matches("[data-view]")) { show("library"); setQuery(`date:${ymd(start)}..${ymd(end)} type:media sort:date`); }
  if (e.target.matches("[data-apply]")) {
    const name = $("[data-name]", c).value.trim(); if (!name) return;
    const n = await call("name_event", { startAt: start, endAt: end, name });
    $(".info", c).insertAdjacentHTML("beforeend", `<span class="done small">✓ “${esc(name)}” added to ${n} files</span>`);
    refreshLabels(); refreshNavStats();
  }
});
$("#events-list").addEventListener("keydown", (e) => { if (e.key === "Enter" && e.target.matches("[data-name]")) e.target.closest(".sugg").querySelector("[data-apply]").click(); });

$("#pl-load").addEventListener("click", loadPlaces);
$("#pl-apply").addEventListener("click", async () => {
  const km = window.prompt("Label photos within how many km of a named place?", "1"); if (!km) return;
  const n = await call("apply_places", { radiusKm: +km }); toast(`Labelled ${n} photos with their nearest named place`);
});
let placeData = [];
async function loadPlaces() {
  $("#places-list").innerHTML = `<p class="muted">Grouping GPS positions…</p>`;
  placeData = await call("place_suggestions", { cellKm: +$("#pl-km").value, minFiles: +$("#pl-min").value, onlyUnlabelled: $("#pl-unl").checked });
  $("#places-list").innerHTML = placeData.length ? placeData.slice(0, 300).map((p, i) => `<div class="sugg" data-i="${i}"><div class="thumbs">${p.samples.map((t) => `<img loading="lazy" src="${src(t)}" alt="">`).join("")}</div>
    <div class="info"><b>${p.lat.toFixed(4)}, ${p.lon.toFixed(4)}</b><span class="muted small">${num(p.count)} photos · ${ymd(p.first_at)} → ${ymd(p.last_at)}${p.existing_place ? ` · already: <b>${esc(p.existing_place)}</b>` : ""}</span>
    <div class="row" style="margin:0"><input data-name list="dl-place" placeholder="Country/State/City or a name" value="${esc(p.existing_place || "")}" style="flex:1"><button class="small primary" data-apply>Name</button><button class="small ghost" data-view>View</button></div>
    <a class="small" href="https://www.openstreetmap.org/?mlat=${p.lat}&mlon=${p.lon}#map=14/${p.lat}/${p.lon}" target="_blank" rel="noreferrer">see on map ↗</a></div></div>`).join("")
    : `<p class="muted">No GPS clusters${$("#pl-unl").checked ? " left to name" : ""}. Older cameras rarely recorded GPS — use folders and events for those.</p>`;
}
$("#places-list").addEventListener("click", async (e) => {
  const c = e.target.closest(".sugg"); if (!c) return; const p = placeData[+c.dataset.i];
  if (e.target.matches("[data-view]")) { show("library"); setQuery(`near:${p.lat.toFixed(4)},${p.lon.toFixed(4)},${Math.max(1, +$("#pl-km").value * 1.5)}`); }
  if (e.target.matches("[data-apply]")) {
    const name = $("[data-name]", c).value.trim(); if (!name) return;
    const n = await call("name_place", { minLat: p.min_lat, maxLat: p.max_lat, minLon: p.min_lon, maxLon: p.max_lon, name });
    $(".info", c).insertAdjacentHTML("beforeend", `<span class="done small">✓ “${esc(name)}” added to ${n} files</span>`);
    refreshLabels(); refreshNavStats();
  }
});
$("#places-list").addEventListener("keydown", (e) => { if (e.key === "Enter" && e.target.matches("[data-name]")) e.target.closest(".sugg").querySelector("[data-apply]").click(); });

async function loadLabels() {
  await refreshLabels();
  const kind = $("#lab-kind").value, filt = $("#lab-filter").value.toLowerCase();
  const all = labelCache.filter((l) => l.kind === kind);
  const byId = new Map(all.map((l) => [l.id, l]));
  const pathOf = (l) => { const p = [l.name]; let c = l.parent_id, g = 0; while (c && byId.has(c) && g++ < 20) { p.unshift(byId.get(c).name); c = byId.get(c).parent_id; } return p.join(" / "); };
  const rows = all.map((l) => ({ ...l, path: pathOf(l) })).filter((l) => !filt || l.path.toLowerCase().includes(filt)).sort((a, b) => a.path.localeCompare(b.path));
  const opts = (sel, self) => `<option value="0">— top level —</option>` + all.filter((x) => x.id !== self).map((x) => `<option value="${x.id}"${x.id === sel ? " selected" : ""}>${esc(pathOf(x))}</option>`).join("");
  $("#labels-table").innerHTML = `<tr><th></th><th>Name</th>${kind === "person" ? `<th title="1950, 1950-03 or 1950-03-21">Born</th>` : ""}<th class="num">Files</th><th>Inside</th><th>Merge into</th><th></th></tr>` + (rows.map((l) => `<tr data-id="${l.id}">
    <td>${l.cover ? `<img class="cover" src="${src(l.cover)}" alt="">` : ""}</td>
    <td><input data-rename value="${esc(l.name)}" style="width:220px"><div class="muted small">${esc(l.path)}</div></td>
    ${kind === "person" ? `<td><input data-born value="${esc(l.birth_date || "")}" placeholder="YYYY-MM-DD" style="width:110px"></td>` : ""}
    <td class="num"><a href="#" data-search>${num(l.count)}</a></td>
    <td><select data-parent>${opts(l.parent_id, l.id)}</select></td>
    <td><select data-merge><option value="">—</option>${all.filter((x) => x.id !== l.id).map((x) => `<option value="${x.id}">${esc(x.name)}</option>`).join("")}</select></td>
    <td><button class="small ghost" data-delete>Delete</button></td></tr>`).join("") || `<tr><td class="muted" colspan="6">No ${KIND_NAMES[kind].toLowerCase()} yet.</td></tr>`);
}
$("#lab-kind").addEventListener("change", loadLabels);
$("#lab-filter").addEventListener("input", debounce(loadLabels, 200));
$("#lab-add").addEventListener("click", async () => { const n = $("#lab-new").value.trim(); if (!n) return; await call("ensure_label", { kind: $("#lab-kind").value, name: n }); $("#lab-new").value = ""; loadLabels(); });
$("#labels-table").addEventListener("change", async (e) => {
  const id = +e.target.closest("tr")?.dataset.id; if (!id) return;
  if (e.target.matches("[data-rename]")) { await call("update_label", { id, patch: { name: e.target.value } }); toast("Renamed"); loadLabels(); }
  if (e.target.matches("[data-born]")) { await call("update_label", { id, patch: { birth_date: e.target.value } }); toast(e.target.value.trim() ? "Birth date saved" : "Birth date cleared"); loadLabels(); }
  if (e.target.matches("[data-parent]")) { await call("update_label", { id, patch: { parent_id: +e.target.value } }); loadLabels(); }
  if (e.target.matches("[data-merge]") && e.target.value) {
    const into = labelCache.find((l) => l.id === +e.target.value), from = labelCache.find((l) => l.id === id);
    if (await confirmBox(`Merge “${from.name}” into “${into.name}”? All its photos get “${into.name}” and “${from.name}” is deleted.`)) { await call("merge_labels", { from: id, into: into.id }); toast("Merged"); }
    loadLabels();
  }
});
$("#labels-table").addEventListener("click", async (e) => {
  const id = +e.target.closest("tr")?.dataset.id; if (!id) return; const l = labelCache.find((x) => x.id === id);
  if (e.target.matches("[data-search]")) { e.preventDefault(); show("library"); setQuery(`${l.kind}:"${l.name}"`); }
  if (e.target.matches("[data-delete]") && (await confirmBox(`Delete “${l.name}”? It is removed from ${l.count} files (the files stay).`))) { await call("delete_label", { id }); loadLabels(); }
});

// =====================================================================
// COMPRESS
// =====================================================================
async function updateOriginals() {
  const o = await call("originals_info");
  $("#orig-info").textContent = o.files ? `${num(o.files)} originals (${bytes(o.bytes)}) are waiting in .organizer-originals. Check a few compressed photos, then delete them to free the space.` : "Nothing waiting — no replaced originals on disk.";
  $("#orig-delete").disabled = !o.files;
}
const updatePreview = debounce(async () => {
  try {
    const [n, size] = await invoke("compress_preview", { query: $("#compress-form").elements.query.value });
    $("#cmp-preview").textContent = `${num(n)} file${n === 1 ? "" : "s"} (${bytes(size)}) not compressed yet match this query.`;
  } catch (e) { $("#cmp-preview").textContent = String(e); }
}, 300);
views.compress = async () => {
  const o = await call("compress_options");
  const f = $("#compress-form");
  for (const [k, v] of Object.entries(o)) {
    const el = f.elements[k]; if (!el) continue;
    if (el.type === "checkbox") el.checked = !!v; else el.value = v;
  }
  updatePreview(); updateOriginals();
};
$("#compress-form").elements.query.addEventListener("input", updatePreview);
$("#compress-form").addEventListener("submit", async (e) => {
  e.preventDefault();
  const f = e.target, o = {};
  for (const el of f.elements) {
    if (!el.name) continue;
    o[el.name] = el.type === "checkbox" ? el.checked : el.type === "number" ? Number(el.value) : el.value;
  }
  const [n, size] = await call("compress_preview", { query: o.query });
  if (!n) return toast("Nothing to compress for this query");
  const where = o.keep_originals ? "The originals are moved to .organizer-originals until you delete them." : "Replaced originals are DELETED from this disk right away (they remain on Google Drive).";
  if (!(await confirmBox(`Compress ${num(n)} files (${bytes(size)}) in place?

${where}`))) return;
  await call("start_compress", { options: o });
  showJob("Compressing…");
});
$("#orig-delete").addEventListener("click", async () => {
  const o = await call("originals_info");
  if (!(await confirmBox(`Permanently delete ${num(o.files)} replaced originals (${bytes(o.bytes)}) from this disk?

The compressed versions stay in your library and the originals stay on Google Drive.`))) return;
  const r = await call("delete_originals"); toast(`Deleted ${num(r.files)} originals, freed ${bytes(r.bytes)}`); updateOriginals();
});
$("#lib-write").addEventListener("click", async () => { const n = await call("write_library"); toast(`library.sqlite updated (${num(n)} files)`); });

// =====================================================================
// MAP
// =====================================================================
// Photos with a location, clustered; each cluster shows its best photo.
// Also: place labels that have coordinates, and "pick mode" to set the
// location of selected photos by clicking the map.
const mapState = { map: null, layers: {}, base: null, cluster: null, places: null, query: "", loaded: null, pick: null, temp: null };
const TILE_LAYERS = {
  light: ["https://tile.openstreetmap.org/{z}/{x}/{y}.png", { maxZoom: 19, attribution: '© <a href="https://www.openstreetmap.org/copyright">OpenStreetMap</a>' }],
  dark: ["https://tile.openstreetmap.org/{z}/{x}/{y}.png", { maxZoom: 19, attribution: '© <a href="https://www.openstreetmap.org/copyright">OpenStreetMap</a>' }],
  sat: ["https://server.arcgisonline.com/ArcGIS/rest/services/World_Imagery/MapServer/tile/{z}/{y}/{x}", { maxZoom: 19, attribution: "Imagery © Esri, Maxar, Earthstar Geographics" }],
};
const bgThumb = (t) => (t ? `background-image:url('${src(t).replace(/'/g, "%27")}')` : "");

function mapInit() {
  if (mapState.map) return;
  const saved = JSON.parse(localStorage.getItem("map-view") || "null");
  const m = (mapState.map = L.map("map", { worldCopyJump: true, zoomControl: true, preferCanvas: false }));
  if (saved) m.setView(saved.c, saved.z); else m.setView([-14, -51], 4);
  m.on("moveend", () => localStorage.setItem("map-view", JSON.stringify({ c: m.getCenter(), z: m.getZoom() })));
  m.on("click", (e) => { if (mapState.pick) pickAt(e.latlng); });
  setBaseLayer(localStorage.getItem("map-layer") || "dark");
  $("#map-layer").value = localStorage.getItem("map-layer") || "dark";
  let tileErrors = 0;
  m.on("tileerror", () => { if (++tileErrors === 8) toast("Map tiles can't be loaded — is the computer offline? Photos are still shown.", true); });
}
function setBaseLayer(name) {
  const m = mapState.map;
  if (mapState.base) m.removeLayer(mapState.base);
  const [url, opts] = TILE_LAYERS[name] || TILE_LAYERS.dark;
  mapState.base = L.tileLayer(url, opts).addTo(m);
  $("#map").classList.toggle("dark", name === "dark");
  localStorage.setItem("map-layer", name);
}
$("#map-layer").addEventListener("change", (e) => setBaseLayer(e.target.value));

function photoIcon(p) {
  return L.divIcon({ className: "", iconSize: [52, 52], iconAnchor: [26, 26], html: `<div class="ph-pin${p.m ? " manual" : ""}" style="${bgThumb(p.t)}"></div>` });
}
function clusterIcon(c) {
  const kids = c.getAllChildMarkers();
  let best = kids[0].p;
  for (const k of kids) if (k.p.s > best.s || (k.p.s === best.s && !best.t && k.p.t)) best = k.p;
  return L.divIcon({ className: "", iconSize: [62, 62], iconAnchor: [31, 31], html: `<div class="ph-pin cluster" style="${bgThumb(best.t)}"><b>${num(kids.length)}</b></div>` });
}

async function loadMap() {
  mapInit();
  const q = $("#map-q").value.trim();
  const effective = effectiveQuery(q);
  let r;
  try { r = await invoke("map_points", { query: effective }); $("#map-error").classList.add("hidden"); }
  catch (e) { $("#map-error").textContent = String(e); $("#map-error").classList.remove("hidden"); return; }
  mapState.query = q; mapState.loaded = r;
  if (mapState.cluster) mapState.map.removeLayer(mapState.cluster);
  const cl = (mapState.cluster = L.markerClusterGroup({ iconCreateFunction: clusterIcon, maxClusterRadius: 70, showCoverageOnHover: false, chunkedLoading: true, spiderfyDistanceMultiplier: 2.2 }));
  cl.addLayers(r.points.map((p) => { const mk = L.marker([p.lat, p.lon], { icon: photoIcon(p) }); mk.p = p; return mk; }));
  cl.on("click", (e) => { if (!mapState.pick) photoPopup(e.layer); });
  cl.on("clustercontextmenu", (e) => { const b = e.layer.getBounds(); openBoundsInLibrary(b.pad(0.01)); });
  mapState.map.addLayer(cl);
  $("#map-count").textContent =
    `${num(r.points.length)} with a location${r.without_location ? ` · ${num(r.without_location)} without` : ""} · right-click a group to open it in the Library`;
  renderPlaces();
  return r;
}

function photoPopup(mk) {
  const p = mk.p;
  const html = `<div class="map-pop">${p.t ? `<img src="${src(p.t)}" alt="" data-open>` : ""}
    <div class="small">${fmtDate(p.d)}${p.m ? ` · <span class="muted">location set by you</span>` : ""}</div>
    <div class="row"><button class="small" data-open>Open in Library</button><button class="small ghost" data-near>Photos nearby</button></div></div>`;
  const pop = L.popup({ offset: [0, -20], maxWidth: 260 }).setLatLng(mk.getLatLng()).setContent(html).openOn(mapState.map);
  const el = pop.getElement();
  $$("[data-open]", el).forEach((b) => b.addEventListener("click", () => openInLibrary(`id:${p.id} is:all`, p.id)));
  $("[data-near]", el).addEventListener("click", () => openInLibrary(`${mapState.query} near:${p.lat.toFixed(5)},${p.lon.toFixed(5)},0.5`.trim()));
}

async function openInLibrary(query, selectId) {
  show("library");
  $("#q").value = query; lib.query = query;
  await runSearch();
  if (selectId != null) { lib.sel = new Set([selectId]); lib.cursor = indexOfId(selectId); updateSelectionUI(); }
}
function openBoundsInLibrary(b) {
  const f = (x) => x.toFixed(5);
  let w = b.getWest(), e = b.getEast();
  if (e - w >= 360) { w = -180; e = 180; }
  const wrap = (x) => ((((x + 180) % 360) + 360) % 360) - 180;
  if (e - w < 360) { w = wrap(w); e = wrap(e); }
  const s = Math.max(-90, b.getSouth()), n = Math.min(90, b.getNorth());
  openInLibrary(`${mapState.query} bbox:${f(s)},${f(w)},${f(n)},${f(e)}`.trim());
}
$("#map-show").addEventListener("click", () => openBoundsInLibrary(mapState.map.getBounds()));

function renderPlaces() {
  if (mapState.places) mapState.map.removeLayer(mapState.places);
  mapState.places = null;
  if (!$("#map-places").checked && !mapState.pick) return;
  const g = (mapState.places = L.layerGroup());
  for (const l of labelCache.filter((x) => x.kind === "place" && x.lat != null && x.lon != null)) {
    const mk = L.marker([l.lat, l.lon], { icon: L.divIcon({ className: "", iconSize: null, iconAnchor: [7, 7], html: `<div class="place-pin">${esc(l.name)}</div>` }), zIndexOffset: 1000, title: `${l.name} — ${l.count} files` });
    mk.on("click", (e) => {
      L.DomEvent.stopPropagation(e);
      if (mapState.pick) return pickAt(e.latlng, l);
      openInLibrary(`place:"${l.name}"`);
    });
    g.addLayer(mk);
  }
  g.addTo(mapState.map);
}
$("#map-places").addEventListener("change", renderPlaces);

$("#map-q").addEventListener("keydown", (e) => { if (e.key === "Enter") loadMap(); });
$("#map-q").addEventListener("input", debounce(loadMap, 500));
$("#map-from-lib").addEventListener("click", async () => { $("#map-q").value = lib.query; const r = await loadMap(); fitPoints(r); });
function fitPoints(r) {
  if (!r?.points.length) return;
  const b = L.latLngBounds(r.points.map((p) => [p.lat, p.lon]));
  mapState.map.fitBounds(b.pad(0.15), { maxZoom: 15 });
}

// Go to a place: your own place labels first, then OpenStreetMap's search.
$("#map-find").addEventListener("keydown", async (e) => {
  if (e.key !== "Enter") return;
  const q = e.target.value.trim(); if (!q) return;
  const fq = q.normalize("NFD").replace(/\p{M}/gu, "").toLowerCase();
  const own = labelCache.find((l) => l.kind === "place" && l.lat != null && l.name.normalize("NFD").replace(/\p{M}/gu, "").toLowerCase() === fq);
  if (own) { mapState.map.setView([own.lat, own.lon], 14); return; }
  try {
    const res = await fetch(`https://nominatim.openstreetmap.org/search?format=json&limit=1&accept-language=en&q=${encodeURIComponent(q)}`);
    const [hit] = await res.json();
    if (!hit) return toast(`“${q}” not found`, true);
    const [s, n, w, ea] = hit.boundingbox.map(Number);
    mapState.map.fitBounds([[s, w], [n, ea]], { maxZoom: 16 });
  } catch { toast("Place search needs an internet connection", true); }
});

// ---------- pick mode: set the location of photos by clicking ----------
// `back`: the view to return to afterwards; `thumbs`: preview images.
function startPick(ids, back = "library", thumbs = null) {
  if (!ids.length) return;
  mapState.pick = { ids, back };
  show("map");
  thumbs = thumbs || ids.slice(0, 8).map((id) => lib.items.find((f) => f.id === id)?.thumb).filter(Boolean);
  $("#map-pick").innerHTML = `<span class="thumbs">${thumbs.map((t) => `<img src="${src(t)}" alt="">`).join("")}</span>
    <span>Click on the map where ${ids.length === 1 ? "this photo was" : `these <b>${num(ids.length)}</b> photos were`} taken — or click one of your places to also label ${ids.length === 1 ? "it" : "them"} with that place.</span>
    <span class="spacer"></span><button class="small ghost" data-cancel>Cancel (Esc)</button>`;
  $("#map-pick").classList.remove("hidden");
  $("#map").classList.add("picking");
  mapState.map.closePopup();
  setTimeout(() => mapState.map.invalidateSize(), 0);
  $("[data-cancel]", $("#map-pick")).addEventListener("click", () => endPick(true));
}
function endPick(goBack) {
  if (mapState.temp) { mapState.map.removeLayer(mapState.temp); mapState.temp = null; }
  const back = mapState.pick?.back || "library";
  mapState.pick = null;
  $("#map-pick").classList.add("hidden");
  $("#map").classList.remove("picking");
  setTimeout(() => mapState.map?.invalidateSize(), 0);
  mapState.loaded = null; // reload points next time the map is shown
  if (goBack) { show(back); if (back === "library") renderDetail(); }
}
function pickAt(latlng, place) {
  const ids = mapState.pick.ids;
  if (mapState.temp) mapState.map.removeLayer(mapState.temp);
  const what = ids.length === 1 ? "this photo" : `${num(ids.length)} photos`;
  const html = `<div><b>Put ${what} ${place ? `at ${esc(place.name)}` : "here"}?</b>
    <div class="small muted">${latlng.lat.toFixed(5)}, ${latlng.lng.toFixed(5)}${place ? ` · also labelled “${esc(place.name)}”` : ""}</div>
    <div class="row"><button class="small" data-yes>Yes</button><button class="small ghost" data-no>No</button></div></div>`;
  mapState.temp = L.popup({ closeOnClick: false }).setLatLng(latlng).setContent(html).openOn(mapState.map);
  const el = mapState.temp.getElement();
  $("[data-no]", el).addEventListener("click", () => { mapState.map.closePopup(); mapState.temp = null; });
  $("[data-yes]", el).addEventListener("click", async () => {
    const lng = ((((latlng.lng + 180) % 360) + 360) % 360) - 180;
    const n = await call("set_location", { ids, lat: latlng.lat, lon: lng });
    if (place) await call("assign", { fileIds: ids, labelId: place.id });
    toast(`Location set for ${num(n)} file${n === 1 ? "" : "s"}${place ? ` · labelled ${place.name}` : ""}`);
    mapState.map.closePopup(); mapState.temp = null;
    endPick(true);
  });
}
document.addEventListener("keydown", (e) => { if (e.key === "Escape" && mapState.pick) endPick(true); });

async function removeLocation(ids) {
  if (!(await confirmBox(`Remove the location of ${ids.length === 1 ? "this file" : `${num(ids.length)} files`}? It is not read back from the photo on the next scan.`))) return;
  const n = await call("set_location", { ids, lat: null, lon: null }); toast(`Location removed from ${num(n)} files`); renderDetail();
}
function showOnMap(lat, lon) {
  show("map");
  mapState.map.setView([lat, lon], Math.max(mapState.map.getZoom(), 15));
}

views.map = async () => {
  mapInit();
  setTimeout(() => mapState.map.invalidateSize(), 0);
  if (!mapState.loaded) await loadMap(); else renderPlaces();
};

// =====================================================================
// REVIEW — one photo at a time, keyboard first
// =====================================================================
const rv = { query: "", ids: [], i: 0, d: null, last: null, loadedFor: null };
const REVIEW_KINDS = [["person", "People", "P", "Names, comma separated"], ["place", "Place", "L", "Brasil/Bahia/Salvador"], ["event", "Event", "E", "Natal 2008"]];

views.review = async () => {
  if (!$("#rv-q").value) $("#rv-q").value = $("#rv-preset").value;
  if (rv.loadedFor !== $("#rv-q").value) await rvLoad();
  else rvRender();
};
$("#rv-preset").addEventListener("change", (e) => { $("#rv-q").value = e.target.value; rvLoad(); });
$("#rv-q").addEventListener("keydown", (e) => { if (e.key === "Enter") { e.stopPropagation(); rvLoad(); } });
$("#rv-from-lib").addEventListener("click", () => { $("#rv-q").value = `${effectiveQuery(lib.query)}`; rvLoad(); });

async function rvLoad() {
  const q = $("#rv-q").value.trim();
  try {
    rv.ids = await invoke("search_ids", { query: effectiveQuery(q) });
    $("#rv-error").classList.add("hidden");
  } catch (e) { $("#rv-error").textContent = String(e); $("#rv-error").classList.remove("hidden"); return; }
  rv.loadedFor = q; rv.i = 0;
  await rvRender();
}

async function rvRender() {
  const body = $("#rv-body");
  if (!rv.ids.length) {
    body.innerHTML = `<div class="rv-empty"><h2>Nothing to review here 🎉</h2><p class="muted">Pick another queue above, or write any search (e.g. <code>path:"Fotos antigas" is:unreviewed</code>).</p></div>`;
    return;
  }
  rv.i = Math.max(0, Math.min(rv.i, rv.ids.length - 1));
  const d = (rv.d = await invoke("file_detail", { id: rv.ids[rv.i] }));
  const media = d.kind === "video" ? `<video src="${src(d.abs_path)}" controls></video>`
    : STILL_EXT.test(d.file_name) ? `<img src="${src(d.abs_path)}" alt="" onerror="this.src='${src(d.thumb)}'">`
    : `<img src="${src(d.thumb)}" alt="">`;
  const recent = await invoke("recent_labels", { kind: "person", limit: 12 });
  const byKind = (k) => d.labels.filter((l) => l.kind === k);
  const last = rv.last;
  const lastText = last ? [...last.labels.map((l) => l.name), last.notes ? "notes" : ""].filter(Boolean).join(", ") : "";
  body.innerHTML = `
    <div class="rv-stage">${media}
      <div class="rv-top"><b>${num(rv.i + 1)}</b> / ${num(rv.ids.length)} <span class="muted">· ${esc(d.rel_path)}</span>${d.reviewed_at ? ` <span class="pill ok">reviewed</span>` : ""}</div>
    </div>
    <aside class="rv-form">
      ${REVIEW_KINDS.map(([k, title, key, ph]) => `<div class="rv-field"><label>${title} <kbd>Alt+${key}</kbd></label>
        <div class="chips">${byKind(k).map((l) => chipHTML(l, d.taken_at)).join("")}</div>
        <input data-kind="${k}" list="dl-${k}" placeholder="${ph}">
        ${k === "person" && recent.length ? `<div class="rv-recent">${recent.filter((l) => !byKind("person").some((x) => x.id === l.id)).map((l) => `<button class="ghost small" data-add="${l.id}">${esc(l.name)}</button>`).join("")}</div>` : ""}
      </div>`).join("")}
      <div class="rv-field"><label>Date <kbd>Alt+D</kbd> <span class="muted small">${esc(DATE_SRC[d.taken_src] || d.taken_src || "")}</span></label>
        <input id="rv-date" value="${esc(dateInput(d.taken_at, d.date_prec))}" placeholder="1985-06-12 · 1985-06 · 1985 · 1980s" data-orig="${esc(dateInput(d.taken_at, d.date_prec))}"></div>
      <div class="rv-field"><label>Origin</label>${originSelect("rv-origin", d.origin, d.origin_src)}</div>
      <div class="rv-field"><label>Notes <kbd>Alt+N</kbd></label><textarea id="rv-notes" rows="3" placeholder="Who, where, what happened… (Ctrl+Enter = save &amp; next)">${esc(d.notes || "")}</textarea></div>
      <div class="rv-field"><label>Location</label>${d.lat != null ? `<span>${d.lat.toFixed(4)}, ${d.lon.toFixed(4)}</span> <span class="muted small">${d.gps_src === "manual" ? "set by you" : "camera"}</span> ` : `<span class="muted">none</span> `}<button class="ghost small" id="rv-pick">${d.lat != null ? "Move" : "Set on map"}</button></div>
      <details class="rv-facts"><summary class="small muted">Recorded facts</summary><dl class="meta">
        <dt>Size</dt><dd>${bytes(d.size)}${d.width ? ` · ${d.width}×${d.height}` : ""}${d.duration ? ` · ${dur(d.duration)}` : ""}</dd>
        ${factsHTML(d)}${provenanceHTML(d)}</dl></details>
      <div class="rv-actions">
        <button class="primary" id="rv-save" title="Enter">Save &amp; next ⏎</button>
        <button id="rv-skip" title="Ctrl+→">Skip</button>
        <button class="ghost" id="rv-back" title="Ctrl+←"${rv.i ? "" : " disabled"}>Back</button>
        <button class="danger" id="rv-del" title="Ctrl+Delete — moves it to the trash (restorable)">🗑 Delete</button>
      </div>
      <div class="rv-actions">
        <button class="ghost small" id="rv-copy" title="Ctrl+D"${last ? "" : " disabled"}>Copy previous${lastText ? `: ${esc(lastText.length > 40 ? lastText.slice(0, 40) + "…" : lastText)}` : ""}</button>
        <button class="ghost small" id="rv-apply" title="Give the next photos the same people, place and event">Apply to next…</button>
      </div>
      <p class="small muted">People, place and event are saved as soon as you press Enter in their box. Copy never touches dates or camera data.</p>
    </aside>`;
  wireReview(body, d);
  setTimeout(() => $('#rv-body input[data-kind="person"]')?.focus(), 0);
}

function wireReview(body, d) {
  $$(".rv-form input[data-kind]", body).forEach((inp) => inp.addEventListener("keydown", async (e) => {
    if (e.key !== "Enter") return;
    e.preventDefault(); e.stopPropagation();
    if (!inp.value.trim()) return rvSave();
    const names = inp.dataset.kind === "person" ? inp.value.split(",").map((s) => s.trim()).filter(Boolean) : [inp.value.trim()];
    for (const name of names) await call("assign_new", { fileIds: [d.id], kind: inp.dataset.kind, name });
    const kind = inp.dataset.kind;
    await refreshLabels(); await rvKeepEdits(rvRender);
    $(`#rv-body input[data-kind="${kind}"]`)?.focus();
  }));
  $$(".chip", body).forEach((c) => c.addEventListener("click", async (e) => {
    if (!e.target.classList.contains("x")) return;
    await call("unassign", { fileIds: [d.id], labelId: +c.dataset.label }); rvKeepEdits(rvRender);
  }));
  $$("[data-add]", body).forEach((b) => b.addEventListener("click", async () => {
    await call("assign", { fileIds: [d.id], labelId: +b.dataset.add }); rvKeepEdits(rvRender);
  }));
  $("#rv-date").addEventListener("keydown", (e) => { if (e.key === "Enter") { e.preventDefault(); e.stopPropagation(); rvSave(); } });
  $("#rv-notes").addEventListener("keydown", (e) => { if (e.key === "Enter" && (e.ctrlKey || e.metaKey)) { e.preventDefault(); e.stopPropagation(); rvSave(); } });
  $("#rv-save").addEventListener("click", () => rvSave());
  $("#rv-skip").addEventListener("click", () => rvGo(1));
  $("#rv-back").addEventListener("click", () => rvGo(-1));
  $("#rv-del").addEventListener("click", rvDelete);
  $("#rv-copy").addEventListener("click", rvCopy);
  $("#rv-apply").addEventListener("click", rvApply);
  $("#rv-pick").addEventListener("click", async () => { await rvSaveFields(); startPick([d.id], "review", d.thumb ? [d.thumb] : []); rv.loadedFor = $("#rv-q").value.trim(); });
}

// Re-render without losing what was typed in the date / notes boxes.
async function rvKeepEdits(fn) {
  const date = $("#rv-date")?.value, notes = $("#rv-notes")?.value, origin = $("#rv-origin")?.value;
  await fn();
  if (date != null) $("#rv-date").value = date;
  if (notes != null) $("#rv-notes").value = notes;
  if (origin != null) $("#rv-origin").value = origin;
}

// Save date / origin / notes if they changed. Returns false on a bad date.
async function rvSaveFields() {
  const d = rv.d; if (!d) return true;
  const upd = {};
  const date = $("#rv-date").value.trim();
  if (date && date !== $("#rv-date").dataset.orig) upd.date = date;
  const notes = $("#rv-notes").value;
  if (notes !== (d.notes || "")) upd.notes = notes;
  const origin = $("#rv-origin").value;
  if (origin !== (d.origin || "unknown")) upd.origin = origin;
  if (!Object.keys(upd).length) return true;
  try { await invoke("update_files", { ids: [d.id], update: upd }); return true; }
  catch (e) { toast(String(e), true); $("#rv-date").focus(); return false; }
}

async function rvSave() {
  // anything typed but not yet entered in a label box counts too
  for (const inp of $$(".rv-form input[data-kind]")) {
    const names = inp.value.trim() ? (inp.dataset.kind === "person" ? inp.value.split(",") : [inp.value]).map((s) => s.trim()).filter(Boolean) : [];
    for (const name of names) await call("assign_new", { fileIds: [rv.d.id], kind: inp.dataset.kind, name });
    if (names.length) await refreshLabels();
  }
  if (!(await rvSaveFields())) return;
  await call("update_files", { ids: [rv.d.id], update: { reviewed: true } });
  const d = await invoke("file_detail", { id: rv.d.id });
  rv.last = { labels: d.labels, notes: d.notes };
  rvGo(1);
}

async function rvGo(step) {
  if (step < 0 && rv.i === 0) return;
  if (step > 0 && rv.i + 1 >= rv.ids.length) {
    rv.i = rv.ids.length; toast("End of the queue — well done!");
    $("#rv-body").innerHTML = `<div class="rv-empty"><h2>Done with this queue 🎉</h2><p class="muted">${num(rv.ids.length)} files. Pick another queue above.</p><button id="rv-again">Reload queue</button></div>`;
    $("#rv-again").addEventListener("click", rvLoad);
    return;
  }
  rv.i += step; rvRender();
}

// Junk while reviewing: to the trash (restorable), straight on to the next one.
async function rvDelete() {
  const d = rv.d; if (!d) return;
  const r = await call("trash", { ids: [d.id] });
  if (!r.moved) return toast(r.errors[0] || "Could not move it to the trash", true);
  const at = rv.i;
  rv.ids.splice(at, 1); rv.d = null;
  refreshNavStats(); lib.items = [];
  toast(`${d.file_name} moved to the trash`, false, { label: "Undo", fn: async () => {
    await call("restore", { ids: [d.id] });
    rv.ids.splice(at, 0, d.id); rv.i = at; refreshNavStats(); rvRender();
  } });
  if (!rv.ids.length || rv.i >= rv.ids.length) { rv.i = rv.ids.length - 1; return rvGo(1); }
  rvRender();
}

async function rvCopy() {
  if (!rv.last || !rv.d) return;
  const have = new Set(rv.d.labels.map((l) => l.id));
  const add = rv.last.labels.filter((l) => !have.has(l.id) && !(l.kind !== "person" && rv.d.labels.some((x) => x.kind === l.kind)));
  for (const l of add) await call("assign", { fileIds: [rv.d.id], labelId: l.id });
  await rvKeepEdits(rvRender);
  if (rv.last.notes && !$("#rv-notes").value.trim()) $("#rv-notes").value = rv.last.notes;
  toast(add.length ? `Copied ${add.map((l) => l.name).join(", ")}` : "Nothing new to copy");
}

async function rvApply() {
  const d = rv.d; if (!d) return;
  if (!d.labels.length) return toast("Give this photo people, a place or an event first", true);
  const left = rv.ids.length - rv.i - 1;
  const v = window.prompt(`Give the next how many photos (of ${num(left)} left) the same labels?\n${d.labels.map((l) => l.name).join(", ")}\n\nThey stay unreviewed, so you still see each one.`, String(Math.min(10, left)));
  const n = Math.min(left, parseInt(v, 10) || 0); if (n <= 0) return;
  const ids = rv.ids.slice(rv.i + 1, rv.i + 1 + n);
  for (const l of d.labels) await call("assign", { fileIds: ids, labelId: l.id });
  toast(`${d.labels.map((l) => l.name).join(", ")} → next ${num(n)} files`);
}

document.addEventListener("keydown", (e) => {
  if (!$("#view-review").classList.contains("active") || !rv.d || $("#help").open) return;
  if ((e.ctrlKey || e.metaKey) && e.key === "ArrowRight") { e.preventDefault(); rvGo(1); }
  else if ((e.ctrlKey || e.metaKey) && e.key === "ArrowLeft") { e.preventDefault(); rvGo(-1); }
  else if ((e.ctrlKey || e.metaKey) && (e.key === "d" || e.key === "D")) { e.preventDefault(); rvCopy(); }
  else if ((e.ctrlKey || e.metaKey) && e.key === "Delete") { e.preventDefault(); rvDelete(); }
  else if (e.altKey && !e.ctrlKey) {
    const target = { p: 'input[data-kind="person"]', l: 'input[data-kind="place"]', e: 'input[data-kind="event"]', d: "#rv-date", n: "#rv-notes" }[e.code.replace("Key", "").toLowerCase()];
    if (target) { e.preventDefault(); $(target, $("#rv-body"))?.focus(); }
  }
});

// =====================================================================
// RE-FILE
// =====================================================================
async function loadRefile(keepOut = false) {
  const p = await call("refile_plan");
  const last = p.last;
  const undo = $("#rf-undo");
  undo.classList.toggle("hidden", !last);
  if (last) undo.textContent = `Undo the last re-file (${fmtDate(last[1])}, ${num(last[2])} files)`;
  $("#rf-go").disabled = !p.moving;
  $("#rf-go").textContent = p.moving ? `Re-file ${num(p.moving)} files` : "Everything is in place";
  const warn = p.unlabelled_folders.length ? `<div class="warnbox"><b>${num(p.unlabelled_folders.length)} folders with a name that seems to mean something have photos without an event.</b>
      Their names will only survive as the old path (searchable with <code>was:</code>). To keep them as folders, label them as events first in <a href="#" id="rf-byfolder">By folder</a> (choose “Event”).
      <details><summary class="small">Show them</summary><table class="table small">${p.unlabelled_folders.slice(0, 300).map(([d, n]) => `<tr><td>${esc(d)}</td><td>${num(n)} photos</td></tr>`).join("")}</table></details></div>` : "";
  const out = keepOut ? $("#rf-out").innerHTML : "";
  $("#rf-out").innerHTML = out + `
    <div class="cards">
      <div class="card"><div class="title">${num(p.moving)}</div><div class="muted small">files to move${p.renamed ? ` (${num(p.renamed)} get “(2)” because the name is taken)` : ""}</div></div>
      <div class="card"><div class="title">${num(p.unchanged)}</div><div class="muted small">already in place</div></div>
      <div class="card"><div class="title">${num(p.unknown_date)}</div><div class="muted small">photos/videos without a date → <code>Unknown date</code>. <a href="#" id="rf-review">Date them in Review</a>, then re-file again.</div></div>
      <div class="card"><div class="title">${num(p.without_event)}</div><div class="muted small">dated photos without an event → month folders</div></div>
    </div>${warn}
    <div class="grid2">
      <div><h3>New folders</h3><table class="table small">${p.folders.slice(0, 2000).map(([d, n]) => `<tr><td>${esc(d.replaceAll("/", "\\"))}\\</td><td>${num(n)}</td></tr>`).join("")}</table></div>
      <div><h3>Moves${p.moving > p.sample.length ? ` (first ${num(p.sample.length)})` : ""}</h3><table class="table small">${p.sample.map((m) => `<tr><td class="muted">${esc(m.from)}</td><td>→ ${esc(m.to)}</td></tr>`).join("") || `<tr><td class="muted">Nothing to move.</td></tr>`}</table></div>
    </div>`;
  $("#rf-byfolder")?.addEventListener("click", (e) => { e.preventDefault(); $('#org-tabs button[data-tab="folders"]').click(); });
  $("#rf-review")?.addEventListener("click", (e) => { e.preventDefault(); $("#rv-q").value = "type:media datesrc:mtime sort:path"; rv.loadedFor = null; show("review"); });
}
$("#rf-plan").addEventListener("click", () => loadRefile());
$("#rf-go").addEventListener("click", async () => {
  const n = $("#rf-go").textContent.replace(/\D+/g, "");
  if (!(await confirmBox(`Move ${n} files into the new folder layout?\n\nLabels and notes follow the files, the old paths are kept, and you can undo it afterwards. Google Drive is not touched. Close other programs that have these files open (photo viewers, Explorer previews).`))) return;
  await call("start_refile");
});
$("#rf-undo").addEventListener("click", async () => {
  if (!(await confirmBox("Put every file moved by the last re-file back where it was?"))) return;
  await call("undo_refile");
});

// =====================================================================
// HISTORY (provenance)
// =====================================================================
$("#hist-show").addEventListener("click", async () => {
  const h = await call("history", { limit: 200 });
  const describe = (x) => {
    let d = {}; try { d = JSON.parse(x.details || "{}"); } catch {}
    if (x.action === "scan") return `${num(d.report?.seen)} files seen, ${num(d.report?.new_or_changed)} new/changed, ${num(d.report?.missing)} missing`;
    if (x.action === "compress") return `${num(d.replaced)} replaced, ${num(d.kept)} kept, ${bytes(d.bytes_before)} → ${bytes(d.bytes_after)} · ${esc(d.photos || "")}`;
    if (/trash|restore/.test(x.action)) return `${num(d.moved)} files, ${bytes(d.bytes)}`;
    if (x.action === "forget-gone") return `${num(d.forgotten)} files no longer on disk removed from the catalog${d.carried_over ? `, labels kept on ${num(d.carried_over)} moved/renamed copies` : ""}`;
    if (/^refile/.test(x.action)) return `${num(d.moved)} files moved${d.folders_removed ? `, ${num(d.folders_removed)} empty folders removed` : ""}${d.errors ? `, ${num(Array.isArray(d.errors) ? d.errors.length : d.errors)} problems` : ""}`;
    return esc(x.details || "");
  };
  $("#history").innerHTML = `<table class="table"><tr><th>When</th><th>What</th><th>Folder</th><th></th></tr>${h.map((x) => `<tr><td>${fmtDate(x.at)}</td><td>${esc(x.action)}</td><td class="small muted">${esc(x.root || "")}</td><td class="small">${describe(x)}</td></tr>`).join("") || `<tr><td colspan="4" class="muted">Nothing yet.</td></tr>`}</table>`;
});

// =====================================================================
(async function init() {
  await refreshLabels();
  refreshNavStats();
  const info = await invoke("app_info");
  if (info.job) showJob(`${info.job} running…`);
  const roots = await invoke("roots");
  if (!roots.length) show("import"); else show("library");
  renderDetail();
})();
