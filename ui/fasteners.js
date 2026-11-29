// The "Make fasteners" page: pick a family, its sizes and lengths, and a folder; the Rust
// side (src/fasteners.rs) builds each part in SolidCraft. Uses app.js's invoke, log and
// message helpers.
"use strict";

const F = {
  cat: null, // {families: [{id, label, system, kind, sizes, lengths, length_names, range}]}
  system: "Metric",
  fam: null,
  sizes: new Set(),
  lens: new Set(),
  busy: false,
  lastFolder: "",
};

// ----- tabs ----------------------------------------------------------------------------
for (const b of document.querySelectorAll(".tab")) {
  b.onclick = () => {
    for (const t of document.querySelectorAll(".tab")) t.classList.toggle("on", t === b);
    $("#page-convert").hidden = b.dataset.page !== "convert";
    $("#page-fasteners").hidden = b.dataset.page !== "fasteners";
    invoke("set_pref", { key: "page", value: b.dataset.page }).catch(() => {});
  };
}

const inchSystem = () => F.fam && F.fam.system !== "Metric";
const lenName = (fam, l) => {
  const names = fam.length_names || {};
  for (const [k, v] of Object.entries(names)) if (Math.abs(parseFloat(k) - l) < 1e-6) return v;
  return fam.system === "Metric" ? `${+l.toFixed(3)}` : `${+(l / 25.4).toFixed(4)}"`;
};
const fits = (fam, size, l) => {
  const r = (fam.range || {})[size];
  return !r || (l >= r[0] - 1e-6 && l <= r[1] + 1e-6);
};
const hasLength = () => F.fam && Array.isArray(F.fam.lengths) && F.fam.lengths.length > 0;

/** Other lengths typed in: mm for metric, inches (decimals or fractions) otherwise. */
function custom() {
  const out = [];
  for (const raw of $("#f-custom").value.split(/[,;]+/)) {
    const t = raw.trim().replace(/(in|"|mm)$/i, "").trim();
    if (!t) continue;
    let v = 0;
    for (const part of t.split(/\s+/)) {
      if (part.includes("/")) {
        const [a, b] = part.split("/").map(Number);
        v += a / b;
      } else v += Number(part);
    }
    if (!isFinite(v) || v <= 0) continue;
    out.push(inchSystem() ? v * 25.4 : v);
  }
  return out;
}

/** Every part the choices make: sizes x lengths that the standard allows. */
function items() {
  if (!F.fam) return [];
  const sizes = F.fam.sizes.filter((s) => F.sizes.has(s));
  if (!hasLength()) return sizes.map((size) => ({ family: F.fam.id, size, length: null }));
  const lens = [...F.lens, ...custom()].sort((a, b) => a - b);
  const out = [];
  const customSet = new Set(custom());
  for (const size of sizes) for (const l of lens) if (customSet.has(l) || fits(F.fam, size, l)) out.push({ family: F.fam.id, size, length: l });
  return out;
}

// ----- drawing -------------------------------------------------------------------------
function drawSystems() {
  const systems = [...new Set(F.cat.families.map((f) => f.system))];
  $("#f-system").innerHTML = systems.map((s) => `<button data-s="${esc(s)}" class="${s === F.system ? "on" : ""}">${esc(s)}</button>`).join("");
  for (const b of $("#f-system").querySelectorAll("button")) b.onclick = () => {
    F.system = b.dataset.s;
    pickFamily(F.cat.families.find((f) => f.system === F.system));
  };
}
function drawFamilies() {
  const fams = F.cat.families.filter((f) => f.system === F.system);
  $("#f-families").innerHTML = fams.map((f) => `<div class="item ${F.fam && f.id === F.fam.id ? "on" : ""}" data-id="${f.id}" title="${esc(f.label)}">${esc(f.label)}</div>`).join("");
  for (const el of $("#f-families").querySelectorAll(".item")) el.onclick = () => pickFamily(F.cat.families.find((f) => f.id === el.dataset.id));
}
function drawSizes() {
  $("#f-sizes").innerHTML = F.fam.sizes.map((s) => `<label><input type="checkbox" data-s="${esc(s)}" ${F.sizes.has(s) ? "checked" : ""}> ${esc(s.replace(/in$/, '"'))}</label>`).join("");
  for (const c of $("#f-sizes").querySelectorAll("input")) c.onchange = () => {
    c.checked ? F.sizes.add(c.dataset.s) : F.sizes.delete(c.dataset.s);
    drawLengths();
  };
}
function drawLengths() {
  const show = hasLength();
  $("#f-len-col").style.visibility = show ? "" : "hidden";
  if (show) {
    const chosen = [...F.sizes];
    // lengths any chosen size may have (all of them when none is chosen)
    const ok = F.fam.lengths.filter((l) => !chosen.length || chosen.some((s) => fits(F.fam, s, l)));
    for (const l of [...F.lens]) if (!ok.includes(l)) F.lens.delete(l);
    $("#f-lens").innerHTML = ok.length
      ? ok.map((l) => `<label><input type="checkbox" data-l="${l}" ${F.lens.has(l) ? "checked" : ""}> ${esc(lenName(F.fam, l))}</label>`).join("")
      : `<div class="none">No standard lengths for these sizes.</div>`;
    for (const c of $("#f-lens").querySelectorAll("input")) c.onchange = () => {
      const l = parseFloat(c.dataset.l);
      c.checked ? F.lens.add(l) : F.lens.delete(l);
      count();
    };
    $("#f-len-unit").textContent = F.fam.system === "Metric" ? "mm" : "inches";
    $("#f-custom").placeholder = F.fam.system === "Metric" ? "Other lengths in mm, e.g. 17, 23.5" : 'Other lengths in inches, e.g. 1 3/8, 0.6';
  }
  count();
}
function count() {
  const n = items().length;
  $("#f-size-count").textContent = F.sizes.size ? `${F.sizes.size} chosen` : "";
  $("#f-make").textContent = n > 1 ? `Make ${n}` : "Make";
  $("#f-make").disabled = F.busy || !n;
  if (!F.busy) status2(n ? `${n} part${n === 1 ? "" : "s"} to make.` : hasLength() ? "Pick sizes and lengths." : "Pick sizes.");
}
function pickFamily(fam) {
  F.fam = fam;
  F.sizes.clear();
  F.lens.clear();
  drawSystems();
  drawFamilies();
  drawSizes();
  drawLengths();
  invoke("set_pref", { key: "f_family", value: fam.id }).catch(() => {});
}
function status2(msg, error = false) {
  const el = $("#f-status");
  el.textContent = msg;
  el.title = msg;
  el.classList.toggle("error", error);
}

$("#f-sizes-all").onclick = () => { F.fam.sizes.forEach((s) => F.sizes.add(s)); drawSizes(); drawLengths(); };
$("#f-sizes-none").onclick = () => { F.sizes.clear(); drawSizes(); drawLengths(); };
$("#f-lens-all").onclick = () => { for (const c of $("#f-lens").querySelectorAll("input")) F.lens.add(parseFloat(c.dataset.l)); drawLengths(); };
$("#f-lens-none").onclick = () => { F.lens.clear(); drawLengths(); };
$("#f-custom").oninput = count;

// ----- folder and options --------------------------------------------------------------
$("#f-folder").onchange = (e) => invoke("set_pref", { key: "f_folder", value: e.target.value.trim() }).catch(fail);
$("#f-browse").onclick = async () => {
  if (!T) return;
  const d = await T.dialog.open({ directory: true, title: "Save the fasteners in", defaultPath: $("#f-folder").value || undefined });
  if (d) {
    $("#f-folder").value = d;
    invoke("set_pref", { key: "f_folder", value: d }).catch(fail);
  }
};
for (const [id, key] of [["f-preview", "f_preview"], ["f-step", "f_step"], ["f-overwrite", "f_overwrite"]]) {
  $("#" + id).onchange = (e) => invoke("set_pref", { key, value: e.target.checked ? "1" : "0" }).catch(fail);
}

// ----- making ---------------------------------------------------------------------------
$("#f-make").onclick = async () => {
  const list = items();
  const folder = $("#f-folder").value.trim();
  if (!folder) return message("Choose the folder to save the fasteners in.");
  if (!list.length) return;
  if (list.length > 200 && T && !(await T.dialog.ask(`Make ${list.length} parts? That takes a while (a few seconds each).`, { title: TITLE }))) return;
  F.busy = true;
  $("#f-stop").disabled = false;
  $("#f-make").disabled = true;
  $("#f-progress").value = 0;
  $("#f-progress").max = list.length;
  log(`Making ${list.length} fastener${list.length === 1 ? "" : "s"} in ${folder}`);
  const offs = [];
  try {
    offs.push(await T.event.listen("fprogress", (e) => {
      $("#f-progress").value = e.payload.index;
      const it = list[e.payload.index];
      status2(`Making ${e.payload.index + 1} of ${e.payload.total}: ${it.size}${it.length ? " x " + lenName(F.fam, it.length) : ""}`);
    }));
    offs.push(await T.event.listen("fresult", (e) => {
      $("#f-progress").value = e.payload.index + 1;
      if (e.payload.file) F.lastFolder = e.payload.file;
    }));
    const r = await invoke("make_fasteners", {
      job: { items: list, out_folder: folder, overwrite: $("#f-overwrite").checked, preview: $("#f-preview").checked, step: $("#f-step").checked },
    });
    if (r.error) throw r.error;
    F.lastFolder = r.folder;
    const msg = `Made ${r.made}` + (r.skipped ? `, ${r.skipped} already there` : "") + (r.failed ? `, ${r.failed} failed (see the log)` : "") + ".";
    status2(msg, r.failed > 0);
    log(msg);
    $("#f-open").disabled = false;
  } catch (e) {
    const m = String(e?.message ?? e);
    log("ERROR: " + m);
    status2(m, true);
  } finally {
    offs.forEach((o) => o());
    F.busy = false;
    $("#f-stop").disabled = true;
    count();
  }
};
$("#f-stop").onclick = () => {
  invoke("cancel").catch(fail);
  status2("Stopping after this part...");
};
$("#f-open").onclick = () => F.lastFolder && invoke("open_path", { path: F.lastFolder }).catch(fail);

// ----- start ----------------------------------------------------------------------------
(async () => {
  try {
    F.cat = await invoke("fastener_catalog");
    if (!F.cat || !F.cat.families) return;
    const s = await invoke("get_state");
    $("#f-folder").value = s.f_folder || "";
    $("#f-preview").checked = s.f_preview ?? true;
    $("#f-step").checked = !!s.f_step;
    $("#f-overwrite").checked = !!s.f_overwrite;
    const fam = F.cat.families.find((f) => f.id === s.f_family) || F.cat.families[0];
    F.system = fam.system;
    pickFamily(fam);
    if (s.page === "fasteners") document.querySelector('.tab[data-page="fasteners"]').click();
  } catch (e) {
    fail(e);
  }
})();
