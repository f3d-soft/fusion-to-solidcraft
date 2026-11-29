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
  $("#clear").disabled = busy || !rows.length;
  $("#convert").disabled = busy || !rows.length;
  $("#convert").textContent = sel.size > 1 ? `Convert ${sel.size}` : "Convert";
  void done;
}

function addPaths(paths) {
  const have = new Set(rows.map((r) => r.path.toLowerCase()));
  let n = 0;
  for (const p of paths) {
    if (have.has(p.toLowerCase())) continue;
    have.add(p.toLowerCase());
    rows.push({ path: p });
    n++;
  }
  render();
  status(n ? `Added ${n} file${n === 1 ? "" : "s"}.` : "No new .f3d or .f3z files there.");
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
  }
  render();
});
$("#list").addEventListener("dblclick", (ev) => {
  const tr = ev.target.closest("tr[data-i]");
  if (!tr) return;
  const r = rows[+tr.dataset.i];
  invoke("open_path", { path: r.output && (r.result === "native" || r.result === "partial" || r.result === "imported" || r.result === "skipped") ? r.output : r.path }).catch(fail);
});
$("#drop").addEventListener("keydown", (ev) => {
  if (ev.key === "Delete") removeSelected();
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
      ? await T.dialog.open({ multiple: true, defaultPath: last || undefined, filters: [{ name: "Fusion designs", extensions: ["f3d", "f3z"] }] })
      : ["G:\\parts\\bracket.f3d"];
    if (!picked) return;
    const list = Array.isArray(picked) ? picked : [picked];
    if (list.length) invoke("set_pref", { key: "last_folder", value: split(list[0])[1] }).catch(() => {});
    addPaths(list);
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

// ----- options ----------------------------------------------------------------------
const CHECKS = { native: "native", preview: "preview", timeline: "timeline", "keep-step": "keep_step", overwrite: "overwrite", recurse: "recurse", "ignore-breaks": "ignore_breaks" };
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
  for (const id of ["#add-files", "#add-folders", "#recurse", "#native", "#ignore-breaks", "#preview", "#timeline", "#keep-step", "#overwrite"]) $(id).disabled = b;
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
  const map = idx; // job index -> row index
  const offs = [];
  if (T) {
    offs.push(await T.event.listen("progress", (e) => {
      const r = rows[map[e.payload.index]];
      if (r) r.result = "working";
      $("#progress").value = e.payload.index;
      status(`${e.payload.index + 1} of ${e.payload.total}: ${split(e.payload.file)[0]}`);
      render();
    }));
    offs.push(await T.event.listen("result", (e) => {
      const r = rows[map[e.payload.index]];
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
        files: idx.map((i) => rows[i].path),
        native: $("#native").checked,
        preview: $("#preview").checked,
        timeline: $("#timeline").checked,
        keep_step: $("#keep-step").checked,
        ignore_breaks: $("#ignore-breaks").checked,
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
    setBusy(false);
  }
};
$("#stop").onclick = () => {
  invoke("cancel").catch(fail);
  status("Stopping after this file...");
};
$("#open-out").onclick = () => lastOut && invoke("open_path", { path: lastOut }).catch(fail);

// ----- start ------------------------------------------------------------------------
(async () => {
  try {
    const s = await invoke("get_state");
    $("#native").checked = s.native;
    $("#preview").checked = s.preview;
    $("#timeline").checked = s.timeline;
    $("#keep-step").checked = s.keep_step;
    $("#ignore-breaks").checked = s.ignore_breaks !== false;
    $("#overwrite").checked = s.overwrite;
    $("#recurse").checked = s.recurse;
    $("#out-folder").value = s.out_folder || "";
    document.querySelector(`input[name=out][value=${s.out_mode === "folder" ? "folder" : "beside"}]`).checked = true;
    outState();
    render();
    log(`Fusion to SolidCraft ${s.version}, ${s.cadmpeg_version || "cadmpeg"}; settings in ${s.config}`);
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
  const state = { native: true, preview: true, timeline: true, keep_step: false, overwrite: false, ignore_breaks: true, recurse: true, out_mode: "beside", out_folder: "", version: "1.0.0", cadmpeg_version: "cadmpeg 0.6.12 (f752d32, linked)", config: "config.ini" };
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
