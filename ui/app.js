// Fusion to SolidCraft's window. The Rust side (src/main.rs, src/convert.rs) keeps the
// settings and does the converting; this keeps the file list and shows progress.
"use strict";

const $ = (s) => document.querySelector(s);
const T = window.__TAURI__;
const invoke = T ? (cmd, args) => T.core.invoke(cmd, args) : mockInvoke;
const TITLE = "Fusion to SolidCraft";
const message = (m) => (T ? T.dialog.message(m, { title: TITLE }) : Promise.resolve(alert(m)));

let rows = []; // {path, result, note, output}
let sel = new Set();
let anchor = -1;
let busy = false;
let lastOut = "";

// ----- log and status -------------------------------------------------------------
const pad = (n) => String(n).padStart(2, "0");
function log(msg) {
  const d = new Date();
  const el = $("#log");
  el.value += (el.value ? "\n" : "") + `[${pad(d.getHours())}:${pad(d.getMinutes())}:${pad(d.getSeconds())}] ${msg}`;
  el.scrollTop = el.scrollHeight;
}
function status(msg, error = false) {
  const el = $("#status");
  el.textContent = msg;
  el.title = msg;
  el.classList.toggle("error", error);
}
window.addEventListener("error", (e) => log(`SCRIPT ERROR: ${e.message} (${e.filename?.split("/").pop()}:${e.lineno})`));
window.addEventListener("unhandledrejection", (e) => log(`SCRIPT ERROR: ${e.reason?.stack || e.reason}`));
const fail = (e) => {
  const m = String(e?.message ?? e);
  log("ERROR: " + m);
  status(m, true);
};

// ----- the file list ---------------------------------------------------------------
const split = (p) => {
  const i = Math.max(p.lastIndexOf("\\"), p.lastIndexOf("/"));
  return [p.slice(i + 1), p.slice(0, i)];
};
const esc = (s) => String(s).replace(/[&<>"]/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;" })[c]);
const LABEL = { native: "Native", partial: "Partly native", imported: "Imported", skipped: "Skipped", failed: "Failed", working: "Working..." };

function render() {
  const tb = $("#list tbody");
  tb.innerHTML = rows
    .map((r, i) => {
      const [name, folder] = split(r.path);
      const badge = r.result ? `<span class="badge ${r.result}">${LABEL[r.result] ?? r.result}</span>` : "";
      return `<tr data-i="${i}" class="${sel.has(i) ? "sel" : ""}"><td title="${esc(r.path)}">${esc(name)}</td><td class="folder" title="${esc(folder)}">${esc(folder)}</td><td>${badge}</td><td class="note" title="${esc(r.note || "")}">${esc(r.note || "")}</td></tr>`;
    })
    .join("");
  $("#empty").style.display = rows.length ? "none" : "";
  const done = rows.filter((r) => r.result && r.result !== "working");
  $("#count").textContent = rows.length ? `${rows.length} file${rows.length === 1 ? "" : "s"}${sel.size ? `, ${sel.size} selected` : ""}` : "";
  $("#remove").disabled = busy || !sel.size;
  $("#view").disabled = !rows.length;
  $("#clear").disabled = busy || !rows.length;
  $("#convert").disabled = busy || !rows.length;
  $("#convert").textContent = sel.size > 1 ? `Convert ${sel.size}` : "Convert";
  void done;
}

// ----- sorting: a header click sorts the list by that column, again the other way ----------
// (Result puts what still needs work first: imported, partly native, failed, then native)
const RANK = { imported: 0, partial: 1, failed: 2, native: 3, skipped: 4, working: 5 };
const KEY = {
  name: (r) => split(r.path)[0].toLowerCase(),
  folder: (r) => split(r.path)[1].toLowerCase(),
  result: (r) => RANK[r.result] ?? 6,
  note: (r) => (r.note || "￿").toLowerCase(),
};
let sortBy = null; // {col, dir}
function applySort() {
  if (!sortBy) return;
  const key = KEY[sortBy.col];
  const picked = new Set([...sel].map((i) => rows[i]));
  const anchorRow = rows[anchor];
  const name = KEY.name;
  rows = rows
    .map((r, i) => [r, i])
    .sort(([a, i], [b, j]) => {
      const x = key(a), y = key(b);
      const c = x < y ? -1 : x > y ? 1 : 0;
      // (ties by file name, then as they were)
      return sortBy.dir * c || (name(a) < name(b) ? -1 : name(a) > name(b) ? 1 : i - j);
    })
    .map(([r]) => r);
  sel = new Set(rows.flatMap((r, i) => (picked.has(r) ? [i] : [])));
  anchor = anchorRow ? rows.indexOf(anchorRow) : -1;
}
for (const th of document.querySelectorAll("#list th[data-sort]")) {
  th.addEventListener("click", () => {
    const col = th.dataset.sort;
    sortBy = { col, dir: sortBy?.col === col ? -sortBy.dir : 1 };
    for (const h of document.querySelectorAll("#list th[data-sort]")) h.classList.remove("asc", "desc");
    th.classList.add(sortBy.dir > 0 ? "asc" : "desc");
    applySort();
    render();
  });
}

function addPaths(paths) {
  const have = new Set(rows.map((r) => r.path.toLowerCase()));
  const added = [];
  for (const p of paths) {
    if (have.has(p.toLowerCase())) continue;
    have.add(p.toLowerCase());
    rows.push({ path: p });
    added.push(p);
  }
  const n = added.length;
  applySort();
  render();
  status(n ? `Added ${n} file${n === 1 ? "" : "s"}.` : "No new .f3d, .f3z, STEP or Alibre files there.");
  return added;
}
async function addScanned(paths) {
  if (!paths || !paths.length) return;
  try {
    const found = await invoke("scan", { paths, recurse: $("#recurse").checked });
    addPaths(found);
  } catch (e) {
    fail(e);
  }
}
function removeSelected() {
  if (busy || !sel.size) return;
  rows = rows.filter((_, i) => !sel.has(i));
  sel.clear();
  anchor = -1;
  render();
}

$("#list").addEventListener("mousedown", (ev) => {
  const tr = ev.target.closest("tr[data-i]");
  if (!tr) return;
  const i = +tr.dataset.i;
  if (ev.shiftKey && anchor >= 0) {
    if (!ev.ctrlKey) sel.clear();
    const [a, b] = [Math.min(anchor, i), Math.max(anchor, i)];
    for (let k = a; k <= b; k++) sel.add(k);
  } else if (ev.ctrlKey) {
    sel.has(i) ? sel.delete(i) : sel.add(i);
    anchor = i;
  } else {
    sel = new Set([i]);
    anchor = i;
    // a plain click shows the part (the card steps through the whole list); held back a
    // moment so a double-click still opens the file instead
    if (ev.button === 0 && ev.detail === 1) {
      clearTimeout(clickView);
      clickView = setTimeout(() => openCard(rows.map((r) => r.path), i), 300);
    }
  }
  render();
});
let clickView = 0;
$("#list").addEventListener("dblclick", (ev) => {
  clearTimeout(clickView);
  const tr = ev.target.closest("tr[data-i]");
  if (!tr) return;
  const r = rows[+tr.dataset.i];
  invoke("open_path", { path: r.output && (r.result === "native" || r.result === "partial" || r.result === "imported" || r.result === "skipped") ? r.output : r.path }).catch(fail);
});
$("#drop").addEventListener("keydown", (ev) => {
  if (ev.key === "Delete") removeSelected();
  if (ev.key === " " && rows.length) {
    viewSelected();
    ev.preventDefault();
  }
  if (ev.key === "a" && ev.ctrlKey) {
    sel = new Set(rows.map((_, i) => i));
    render();
    ev.preventDefault();
  }
});

$("#add-files").onclick = async () => {
  try {
    const last = await invoke("get_state").then((s) => s.last_folder).catch(() => "");
    const picked = T
      ? await T.dialog.open({ multiple: true, defaultPath: last || undefined, filters: [{ name: "Fusion designs, STEP and Alibre parts", extensions: ["f3d", "f3z", "step", "stp", "ad_prt"] }] })
      : ["G:\\parts\\bracket.f3d"];
    if (!picked) return;
    const list = Array.isArray(picked) ? picked : [picked];
    if (list.length) invoke("set_pref", { key: "last_folder", value: split(list[0])[1] }).catch(() => {});
    const added = addPaths(list);
    if (added.length && $("#show-added").checked) openCard(added);
  } catch (e) {
    fail(e);
  }
};
$("#add-folders").onclick = async () => {
  try {
    const picked = T ? await T.dialog.open({ directory: true, multiple: true }) : ["G:\\parts"];
    if (!picked) return;
    await addScanned(Array.isArray(picked) ? picked : [picked]);
  } catch (e) {
    fail(e);
  }
};
$("#remove").onclick = removeSelected;
$("#clear").onclick = () => {
  if (busy) return;
  rows = [];
  sel.clear();
  render();
};

// Files and folders dropped on the window.
if (T) {
  T.event.listen("tauri://drag-enter", () => $("#drop").classList.add("over"));
  T.event.listen("tauri://drag-leave", () => $("#drop").classList.remove("over"));
  T.event.listen("tauri://drag-drop", (e) => {
    $("#drop").classList.remove("over");
    if (!busy) addScanned(e.payload?.paths ?? []);
  });
}

// ----- the View part card -------------------------------------------------------------
// Shows a file's part before it is converted: Fusion's own picture where the file has one,
// and a 3D view drawn from the file (src/view.rs). Opens from View part or Space on the
// list, and by itself after Add files (Show added files) for each file just picked.
const card = { list: [], pos: 0, tab: "pic", viewer: null };
const views = new Map(); // path -> Promise of the full view (picture and mesh)
const pics = new Map(); // path -> Promise of {picture}

function viewOf(path) {
  if (!views.has(path)) views.set(path, invoke("view_part", { path, mesh: true }).catch((e) => ({ error: String(e?.message ?? e) })));
  return views.get(path);
}
function pictureOf(path) {
  if (!pics.has(path)) pics.set(path, invoke("view_part", { path, mesh: false }).catch(() => ({})));
  return pics.get(path);
}
const mm = (v) => (Math.abs(v) >= 100 ? v.toFixed(1) : v.toFixed(2));
const inch = (v) => (v / 25.4).toFixed(3);
const cardMsg = (t, bad = false) => {
  $("#card-msg").textContent = t;
  $("#card-msg").classList.toggle("bad", bad);
};

function openCard(paths, at = 0) {
  if (!paths.length) return;
  card.list = paths;
  card.pos = Math.min(Math.max(0, at), paths.length - 1);
  if (!card.viewer) {
    try {
      card.viewer = Viewer.create($("#card-3d"));
    } catch (e) {
      log("3D view unavailable: " + e);
    }
  }
  $("#card-back").hidden = false;
  showCard();
  $("#card-close").focus();
}
function closeCard() {
  $("#card-back").hidden = true;
  card.list = [];
  card.viewer?.clear();
  $("#drop").focus();
}
// what is on show: "3d" or "pic"; card.tab is the one asked for
function show(tab) {
  for (const b of document.querySelectorAll("#card-tabs button")) b.classList.toggle("on", b.dataset.v === tab);
  $("#card-3d").style.visibility = tab === "3d" ? "visible" : "hidden";
  $("#card-pic").style.visibility = tab === "pic" ? "visible" : "hidden";
  if (tab === "3d") card.viewer?.draw();
  card.showing = tab;
}
async function showCard() {
  const path = card.list[card.pos];
  const [name, folder] = split(path);
  $("#card-name").textContent = name;
  $("#card-name").title = path;
  $("#card-folder").textContent = folder;
  $("#card-pos").textContent = card.list.length > 1 ? `${card.pos + 1} of ${card.list.length}` : "";
  $("#card-prev").disabled = card.pos === 0;
  $("#card-next").disabled = card.pos >= card.list.length - 1;
  $("#card-prev").hidden = $("#card-next").hidden = card.list.length < 2;
  $("#card-remove").disabled = busy;
  $("#card-info").textContent = "";
  $("#card-pic").removeAttribute("src");
  card.viewer?.clear();
  const picBtn = document.querySelector("#card-tabs [data-v=\"pic\"]");
  const tdBtn = document.querySelector("#card-tabs [data-v=\"3d\"]");
  tdBtn.disabled = !card.viewer;
  picBtn.disabled = true;
  card.loaded = false;
  show(card.viewer ? "3d" : "pic");
  cardMsg("Reading the file...");

  const p = await pictureOf(path);
  if (card.list[card.pos] !== path) return;
  if (p.picture) $("#card-pic").src = p.picture;
  picBtn.disabled = !p.picture;
  if (p.picture && (card.tab === "pic" || !card.viewer)) {
    show("pic");
    cardMsg("");
  } else if (!card.viewer) {
    cardMsg("This file has no picture, and the 3D view needs WebGL.", true);
    return;
  } else cardMsg("Drawing the part...");

  if (!card.viewer) return;
  const v = await viewOf(path);
  if (card.list[card.pos] !== path) return;
  card.loaded = true;
  if (v.error || !v.triangles) {
    if (card.showing === "3d") cardMsg(v.error ? `Can't draw it: ${v.error}` : "Nothing to draw: this design has no bodies of its own (an assembly whose parts are linked from other designs?).", true);
    card.drawError = v.error || "Nothing to draw: this design has no bodies of its own (an assembly whose parts are linked from other designs?).";
    return;
  }
  card.drawError = "";
  card.viewer.setMesh(v);
  if (card.showing === "3d") cardMsg("");
  const b = v.bbox;
  const size = b ? [b[3] - b[0], b[4] - b[1], b[5] - b[2]] : null;
  const parts = [`${v.bodies} bod${v.bodies === 1 ? "y" : "ies"}`];
  if (size) parts.push(`${size.map(mm).join(" × ")} mm (${size.map(inch).join(" × ")} in)`);
  if (v.refused) parts.push(`${v.refused} face${v.refused === 1 ? "" : "s"} not drawn`);
  $("#card-info").textContent = parts.join("  ·  ");
  $("#card-info").title = parts.join(", ") + (v.refused ? ". cadmpeg could not mesh those faces for the view; converting is not affected." : "");
}
function pickTab(tab) {
  card.tab = tab;
  show(tab);
  if (tab === "pic") cardMsg("");
  else if (!card.loaded) cardMsg("Drawing the part...");
  else cardMsg(card.drawError ? `Can't draw it: ${card.drawError}` : "", !!card.drawError);
}
function stepCard(d) {
  const n = card.pos + d;
  if (n < 0 || n >= card.list.length) return;
  card.pos = n;
  showCard();
}
function removeFromCard() {
  if (busy) return;
  const path = card.list[card.pos];
  const i = rows.findIndex((r) => r.path === path);
  if (i >= 0) {
    rows.splice(i, 1);
    sel.clear();
    anchor = -1;
    render();
    status(`Removed ${split(path)[0]}.`);
  }
  card.list.splice(card.pos, 1);
  if (!card.list.length) return closeCard();
  card.pos = Math.min(card.pos, card.list.length - 1);
  showCard();
}
function viewSelected() {
  if (!rows.length) return;
  const idx = sel.size ? [...sel].sort((a, b) => a - b) : [0];
  if (idx.length > 1) openCard(idx.map((i) => rows[i].path));
  else openCard(rows.map((r) => r.path), idx[0]);
}
$("#view").onclick = viewSelected;
$("#card-x").onclick = closeCard;
$("#card-close").onclick = closeCard;
$("#card-prev").onclick = () => stepCard(-1);
$("#card-next").onclick = () => stepCard(1);
$("#card-remove").onclick = removeFromCard;
$("#card-back").addEventListener("mousedown", (e) => {
  if (e.target === $("#card-back")) closeCard();
});
for (const b of document.querySelectorAll("#card-tabs button")) b.onclick = () => pickTab(b.dataset.v);
document.addEventListener("keydown", (e) => {
  if ($("#card-back").hidden) return;
  if (e.key === "Escape") closeCard();
  else if (e.key === "ArrowLeft") stepCard(-1);
  else if (e.key === "ArrowRight") stepCard(1);
  else if (e.key === "Delete") removeFromCard();
  else return;
  e.preventDefault();
});
$("#show-added").onchange = (e) => invoke("set_pref", { key: "show_added", value: e.target.checked ? "1" : "0" }).catch(fail);

// ----- help ---------------------------------------------------------------------------
function openHelp(topic) {
  if (!$("#card-back").hidden) closeCard();
  $("#help-back").hidden = false;
  const el = document.getElementById(topic || (document.querySelector(".tab.on")?.dataset.page === "fasteners" ? "h-fasteners" : "h-start"));
  if (el) $("#help-body").scrollTop = el.offsetTop - $("#help-body").offsetTop;
  helpNav();
  $("#help-body").focus();
}
function closeHelp() {
  $("#help-back").hidden = true;
}
// the contents entry of the topic at the top of the help
function helpNav() {
  const body = $("#help-body");
  let current = null;
  for (const s of body.querySelectorAll("section")) if (s.offsetTop - body.offsetTop <= body.scrollTop + 40) current = s.id;
  for (const a of document.querySelectorAll("#help-nav a")) a.classList.toggle("on", a.getAttribute("href") === "#" + current);
}
$("#help").onclick = () => openHelp();
$("#help-x").onclick = closeHelp;
$("#help-close").onclick = closeHelp;
$("#help-back").addEventListener("mousedown", (e) => {
  if (e.target === $("#help-back")) closeHelp();
});
$("#help-body").addEventListener("scroll", helpNav);
for (const a of document.querySelectorAll("#help-nav a")) {
  a.onclick = (e) => {
    e.preventDefault();
    const el = document.querySelector(a.getAttribute("href"));
    $("#help-body").scrollTop = el.offsetTop - $("#help-body").offsetTop;
  };
}
document.addEventListener("keydown", (e) => {
  if (e.key === "F1") {
    e.preventDefault();
    $("#help-back").hidden ? openHelp() : closeHelp();
  } else if (e.key === "Escape" && !$("#help-back").hidden) {
    e.preventDefault();
    e.stopImmediatePropagation();
    closeHelp();
  }
}, true);

// ----- options ----------------------------------------------------------------------
const CHECKS = { native: "native", preview: "preview", timeline: "timeline", "save-step": "save_step", overwrite: "overwrite", recurse: "recurse", "ignore-breaks": "ignore_breaks", parts: "parts", "cosmetic-threads": "cosmetic_threads" };
for (const [id, key] of Object.entries(CHECKS)) {
  $("#" + id).onchange = (e) => invoke("set_pref", { key, value: e.target.checked ? "1" : "0" }).catch(fail);
}
for (const r of document.querySelectorAll("input[name=out]")) {
  r.onchange = () => {
    invoke("set_pref", { key: "out_mode", value: r.value }).catch(fail);
    outState();
  };
}
function outMode() {
  return document.querySelector("input[name=out]:checked").value;
}
function outState() {
  const f = outMode() === "folder";
  $("#out-folder").disabled = !f || busy;
  $("#browse-out").disabled = !f || busy;
}
$("#out-folder").onchange = (e) => invoke("set_pref", { key: "out_folder", value: e.target.value.trim() }).catch(fail);
$("#browse-out").onclick = async () => {
  try {
    const d = T ? await T.dialog.open({ directory: true, defaultPath: $("#out-folder").value || undefined }) : "G:\\out";
    if (!d) return;
    $("#out-folder").value = d;
    invoke("set_pref", { key: "out_folder", value: d }).catch(fail);
  } catch (e) {
    fail(e);
  }
};

// ----- converting -------------------------------------------------------------------
function setBusy(b) {
  busy = b;
  for (const id of ["#add-files", "#add-folders", "#recurse", "#native", "#ignore-breaks", "#cosmetic-threads", "#parts", "#preview", "#timeline", "#save-step", "#overwrite"]) $(id).disabled = b;
  for (const r of document.querySelectorAll("input[name=out]")) r.disabled = b;
  $("#stop").disabled = !b;
  outState();
  render();
}

$("#convert").onclick = async () => {
  if (busy || !rows.length) return;
  const idx = sel.size > 1 ? [...sel].sort((a, b) => a - b) : rows.map((_, i) => i);
  let outFolder = null;
  if (outMode() === "folder") {
    outFolder = $("#out-folder").value.trim();
    if (!outFolder) return message("Choose the folder to save the .sc files in, or save them next to each Fusion file.");
  }
  for (const i of idx) rows[i].result = rows[i].note = undefined;
  setBusy(true);
  $("#progress").max = idx.length;
  $("#progress").value = 0;
  $("#log-box").open = true;
  log(`Converting ${idx.length} file${idx.length === 1 ? "" : "s"}...`);
  const jobs = idx.map((i) => rows[i]); // job index -> its row (the list can be re-sorted meanwhile)
  const offs = [];
  if (T) {
    offs.push(await T.event.listen("progress", (e) => {
      const r = jobs[e.payload.index];
      if (r) r.result = "working";
      $("#progress").value = e.payload.index;
      status(`${e.payload.index + 1} of ${e.payload.total}: ${split(e.payload.file)[0]}`);
      render();
    }));
    offs.push(await T.event.listen("result", (e) => {
      const r = jobs[e.payload.index];
      const o = e.payload.outcome;
      if (r) Object.assign(r, { result: o.result, note: o.note, output: o.output });
      if (o.result !== "failed" && o.result !== "skipped") lastOut = o.output;
      $("#open-out").disabled = !lastOut;
      $("#progress").value = e.payload.index + 1;
      render();
    }));
    offs.push(await T.event.listen("log", (e) => log(e.payload)));
  }
  try {
    const s = await invoke("convert_files", {
      job: {
        files: jobs.map((r) => r.path),
        native: $("#native").checked,
        preview: $("#preview").checked,
        timeline: $("#timeline").checked,
        save_step: $("#save-step").checked,
        ignore_breaks: $("#ignore-breaks").checked,
        parts: $("#parts").checked,
        cosmetic_threads: $("#cosmetic-threads").checked,
        overwrite: $("#overwrite").checked,
        out_folder: outFolder,
      },
    });
    const parts = [];
    if (s.native) parts.push(`${s.native} native`);
    if (s.partial) parts.push(`${s.partial} partly native`);
    if (s.imported) parts.push(`${s.imported} imported`);
    if (s.skipped) parts.push(`${s.skipped} skipped`);
    if (s.failed) parts.push(`${s.failed} failed`);
    status(`Done: ${parts.join(", ") || "nothing converted"}.`, s.failed > 0);
    log(`Done: ${parts.join(", ")}.` + (s.log ? ` Log: ${s.log}` : ""));
  } catch (e) {
    fail(e);
  } finally {
    offs.forEach((off) => off());
    for (const r of rows) if (r.result === "working") r.result = undefined;
    // (sorted by a column: the finished results take their places)
    applySort();
    setBusy(false);
  }
};
$("#stop").onclick = () => {
  invoke("cancel").catch(fail);
  status("Stopping after this file...");
};
$("#open-out").onclick = () => lastOut && invoke("open_path", { path: lastOut }).catch(fail);

// ----- a newer release ---------------------------------------------------------------
// Asks GitHub once at start for the latest release; a newer one shows a Download button.
const RELEASES = "https://github.com/f3d-soft/fusion-to-solidcraft/releases";
const newer = (a, b) => {
  const pa = a.split(".").map(Number), pb = b.split(".").map(Number);
  for (let i = 0; i < Math.max(pa.length, pb.length); i++) {
    const x = pa[i] || 0, y = pb[i] || 0;
    if (x !== y) return x > y;
  }
  return false;
};
async function checkUpdate(current) {
  try {
    const ctl = new AbortController();
    setTimeout(() => ctl.abort(), 10000);
    const r = await fetch("https://api.github.com/repos/f3d-soft/fusion-to-solidcraft/releases/latest",
      { headers: { Accept: "application/vnd.github+json" }, signal: ctl.signal, cache: "no-store" });
    if (!r.ok) return;
    const rel = await r.json();
    const v = String(rel.tag_name || "").replace(/^v/i, "");
    if (!/^\d+(\.\d+)*$/.test(v) || !newer(v, current)) return;
    const url = String(rel.html_url || "").startsWith(RELEASES) ? rel.html_url : RELEASES;
    $("#update-text").textContent = `Version ${v} is available`;
    $("#update-get").onclick = () => (T ? invoke("open_url", { url }) : Promise.resolve(window.open(url))).catch(fail);
    $("#update").hidden = false;
    log(`Version ${v} is available: ${url}`);
  } catch (e) {
    // offline, or GitHub not answering: say nothing
  }
}
$("#check-updates").onchange = (e) => invoke("set_pref", { key: "check_updates", value: e.target.checked ? "1" : "0" }).catch(fail);

// ----- start ------------------------------------------------------------------------
(async () => {
  try {
    const s = await invoke("get_state");
    $("#native").checked = s.native;
    $("#preview").checked = s.preview;
    $("#timeline").checked = s.timeline;
    $("#save-step").checked = s.save_step;
    $("#ignore-breaks").checked = s.ignore_breaks !== false;
    $("#parts").checked = s.parts === true;
    $("#cosmetic-threads").checked = s.cosmetic_threads === true;
    $("#overwrite").checked = s.overwrite;
    $("#recurse").checked = s.recurse;
    $("#show-added").checked = s.show_added !== false;
    $("#out-folder").value = s.out_folder || "";
    document.querySelector(`input[name=out][value=${s.out_mode === "folder" ? "folder" : "beside"}]`).checked = true;
    outState();
    render();
    log(`Fusion to SolidCraft ${s.version}, ${s.cadmpeg_version || "cadmpeg"}; settings in ${s.config}`);
    $("#help-ver").textContent = s.version;
    $("#check-updates").checked = s.check_updates !== false;
    if (s.check_updates !== false) checkUpdate(s.version);
    if (s.config) $("#help-config").textContent = s.config;
    const c = await invoke("check_setup");
    const el = $("#setup");
    if (!c.cadmpeg || !c.solidcraft_cli) {
      el.textContent = `SolidCraft's command-line tool isn't at ${c.solidcraft_cli_path}`;
      el.classList.add("bad");
      $("#log-box").open = true;
      log("SETUP: " + el.textContent);
    } else {
      el.textContent = "SolidCraft found.";
    }
  } catch (e) {
    fail(e);
  }
})();

// Outside the app (a browser, for a look at the layout): sample data, nothing converted.
function mockInvoke(cmd) {
  const state = { native: true, preview: true, timeline: true, save_step: true, overwrite: false, ignore_breaks: true, recurse: true, out_mode: "beside", out_folder: "", version: "1.0.0", cadmpeg_version: "cadmpeg 0.6.12 (f752d32, linked)", config: "config.ini" };
  if (cmd === "get_state") {
    setTimeout(() => {
      rows = [
        { path: "G:\\Cylinder block with tapped holes.f3d", result: "native", note: "rebuilt as SolidCraft features and checked", output: "x.sc" },
        { path: "G:\\SolidCraft CAD\\extended moving dust boot.f3d", result: "imported", note: "2 bodies (native rebuild takes one solid)" },
        { path: "G:\\MEM Corliss Assembly v47.f3z" },
      ];
      render();
    }, 0);
    return Promise.resolve(state);
  }
  if (cmd === "check_setup") return Promise.resolve({ cadmpeg: true, solidcraft_cli: true });
  if (cmd === "fastener_catalog")
    return Promise.resolve({
      families: [
        { id: "iso4017", label: "Hex head screw (ISO 4017)", system: "Metric", kind: "hex_screw", sizes: ["M3", "M4", "M5", "M6", "M8", "M10"], lengths: [6, 8, 10, 12, 16, 20, 25, 30, 35, 40], range: { M3: [6, 30], M8: [16, 40] } },
        { id: "iso4032", label: "Hex nut (ISO 4032)", system: "Metric", kind: "hex_nut", sizes: ["M3", "M4", "M5", "M6", "M8"] },
        { id: "b18216", label: "Hex cap screw, UNC (ASME B18.2.1)", system: "Inch", kind: "hex_screw", sizes: ["1/4in", "5/16in"], lengths: [12.7, 25.4], length_names: { "12.7": '1/2"', "25.4": '1"' } },
        { id: "ba_hex", label: "Hex head bolt (BA, BS 93)", system: "BA", kind: "hex_screw", sizes: ["2BA", "4BA", "6BA"], lengths: [6.35, 12.7], length_names: { "6.35": '1/4"', "12.7": '1/2"' } },
      ],
    });
  if (cmd === "scan") return Promise.resolve([]);
  return Promise.resolve(null);
}
