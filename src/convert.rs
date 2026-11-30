//! One file, start to finish: .f3d/.f3z -> STEP (cadmpeg, linked in) -> .sc (solidcraft-cli),
//! natively rebuilt when that can be done and checked, else imported.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::{brep, cad, recognise, tools, verify};

#[derive(Clone, Debug)]
pub struct Options {
    pub native: bool,
    pub keep_step: bool,
    pub preview: bool,
    pub timeline: bool,
    pub overwrite: bool,
    /// None: next to each file.
    pub out_dir: Option<PathBuf>,
    pub sc_cli: PathBuf,
    pub timeout: Duration,
    /// Edge breaks (chamfers, rounds) up to this size in mm are left off; 0 keeps them.
    pub breaks: f64,
}

#[derive(Clone, Debug, serde::Serialize)]
pub struct Outcome {
    pub file: String,
    /// native | imported | skipped | failed
    pub result: String,
    pub note: String,
    pub output: String,
    pub volume: Option<f64>,
    pub seconds: f64,
}

pub fn is_input(p: &Path) -> bool {
    matches!(p.extension().and_then(|e| e.to_str()).map(|e| e.to_ascii_lowercase()).as_deref(), Some("f3d") | Some("f3z"))
}

/// The .f3d/.f3z files in a folder (and its subfolders, with `recurse`).
pub fn files_in(dir: &Path, recurse: bool, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    let mut entries: Vec<PathBuf> = rd.filter_map(|e| e.ok().map(|e| e.path())).collect();
    entries.sort();
    for p in entries {
        if p.is_dir() {
            if recurse {
                files_in(&p, true, out);
            }
        } else if is_input(&p) {
            out.push(p);
        }
    }
}

fn read_json(p: &Path) -> Option<Value> {
    serde_json::from_slice(&std::fs::read(p).ok()?).ok()
}

/// solidcraft-cli's measurement: total volume and the bodies' joint bounding box.
fn measure_of(v: &Value) -> Option<(verify::Measure, usize)> {
    let m = if v.get("total").is_some() { v } else { v.get("measure")? };
    let volume = m["total"]["volume_mm3"].as_f64()?;
    let mut bb = [f64::INFINITY, f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY];
    let bodies = m["bodies"].as_array()?;
    for b in bodies {
        for i in 0..3 {
            bb[i] = bb[i].min(b["bbox"]["min"][i].as_f64()?);
            bb[i + 3] = bb[i + 3].max(b["bbox"]["max"][i].as_f64()?);
        }
    }
    Some((verify::Measure { volume, bbox: bb }, bodies.len()))
}

/// Each body's name and measurement.
fn bodies_of(v: &Value) -> Vec<(String, verify::Measure)> {
    let m = if v.get("total").is_some() { v } else { &v["measure"] };
    let mut out = Vec::new();
    for b in m["bodies"].as_array().into_iter().flatten() {
        let bb = (|| {
            let mut bb = [0.0; 6];
            for i in 0..3 {
                bb[i] = b["bbox"]["min"][i].as_f64()?;
                bb[i + 3] = b["bbox"]["max"][i].as_f64()?;
            }
            Some(bb)
        })();
        if let (Some(n), Some(vol), Some(bb)) = (b["name"].as_str(), b["volume_mm3"].as_f64(), bb) {
            out.push((n.to_string(), verify::Measure { volume: vol, bbox: bb }));
        }
    }
    out
}

/// An .f3z's linked parts come out of cadmpeg named by their member file
/// (f3d:xref:product-definition#<guid>.f3d); give them their Fusion names.
fn name_f3z_parts(src: &Path, step: &Path) -> usize {
    let names: Vec<(String, String)> = (|| {
        let f = std::fs::File::open(src).ok()?;
        let mut z = zip::ZipArchive::new(f).ok()?;
        let mut s = String::new();
        std::io::Read::read_to_string(&mut z.by_name("DesignDescription.json").ok()?, &mut s).ok()?;
        let d: Value = serde_json::from_str(&s).ok()?;
        let mut out = Vec::new();
        for g in d["designDescription"]["designGraphs"].as_array()? {
            for o in g["designObjects"].as_array()? {
                let n = o["displayName"].as_str().or(o["friendlyName"].as_str());
                if let (Some(p), Some(n)) = (o["relativePath"].as_str(), n) {
                    out.push((p.to_string(), n.to_string()));
                }
            }
        }
        Some(out)
    })()
    .unwrap_or_default();
    let Ok(bytes) = std::fs::read(step) else { return 0 };
    let mut s: String = bytes.iter().map(|&b| b as char).collect(); // latin-1
    let mut k = 0;
    for (p, n) in names {
        let key = format!("f3d:xref:product-definition#{p}");
        if s.contains(&key) {
            let n: String = n.chars().map(|c| if c.is_ascii() && c != '\'' { c } else if c == '\'' { '`' } else { '?' }).collect();
            k += s.matches(&key).count();
            s = s.replace(&key, &n);
        }
    }
    if k > 0 {
        let out: Vec<u8> = s.chars().map(|c| c as u32 as u8).collect();
        let _ = std::fs::write(step, out);
    }
    k
}

/// Fusion's timeline from cadmpeg's full decode: one line per step with its named
/// dimensions; and the thread sizes it names, by major diameter.
fn timeline(cadir: &Path) -> (Vec<String>, Vec<(f64, String)>) {
    let Some(d) = read_json(cadir) else { return (Vec::new(), Vec::new()) };
    let ds = &d["design"];
    let feats: Vec<&Value> = ds["features"].as_array().map(|a| a.iter().collect()).unwrap_or_default();
    let by_id = |id: &str| feats.iter().find(|f| f["id"] == id).copied();
    let mut params: std::collections::HashMap<String, Vec<String>> = Default::default();
    for p in ds["parameters"].as_array().into_iter().flatten() {
        let owner = p["owner"]["value"].as_str().unwrap_or_default().to_string();
        let text = if p["definition"]["kind"] == "expression" {
            p["definition"]["value"]["value"]["text"].as_str().map(String::from)
        } else {
            None
        };
        let text = text.or_else(|| p["value"]["value"].as_f64().map(|v| format!("{v}"))).unwrap_or_else(|| "?".into());
        params.entry(owner).or_default().push(format!("{}={}", p["name"].as_str().unwrap_or("?"), text));
    }
    let mut lines = Vec::new();
    let mut threads = Vec::new();
    for c in ds["containers"].as_array().into_iter().flatten() {
        for m in c["value"]["members"].as_array().into_iter().flatten() {
            let Some(f) = m["value"].as_str().and_then(by_id) else { continue };
            let op = &f["definition"]["operation"];
            let kind = op["kind"].as_str().unwrap_or("");
            let fam = if kind == "unresolved" { op["value"]["family"].as_str().unwrap_or("") } else { kind };
            let mut extra = String::new();
            if kind == "thread" {
                let size = op["value"]["spec"]["standard"]["size"]["value"].as_str().unwrap_or("");
                let class = op["value"]["spec"]["standard"]["class"].as_str().unwrap_or("");
                extra = format!(" [{size} {class}]");
                if let Some(d) = op["value"]["spec"]["major_diameter"]["value"].as_f64() {
                    if !size.is_empty() {
                        threads.push((d, size.to_string()));
                    }
                }
            }
            let sup = if f["suppressed"]["value"] == true { " (suppressed)" } else { "" };
            let ps = params.get(f["id"].as_str().unwrap_or_default()).map(|v| v.join(" ")).unwrap_or_default();
            lines.push(format!("{:<20}{:<14}{}{}{}", f["name"].as_str().unwrap_or("?"), fam, ps, extra, sup).trim_end().to_string());
        }
    }
    (lines, threads)
}

fn face_table(o: &Options, step: &Path, work: &Path) -> Result<(PathBuf, PathBuf), String> {
    let stem = step.file_stem().map(|x| x.to_string_lossy().into_owned()).unwrap_or_default();
    let cadir = work.join(format!("{stem}.cadir.json"));
    let tsv = work.join(format!("{stem}.faces.tsv"));
    cad::dump_and_measure(step, &cadir, &tsv, o.timeout).map_err(|e| format!("cadmpeg could not read the faces: {e}"))?;
    Ok((cadir, tsv))
}

/// ", 24 edge-break face(s) left sharp" when there were any.
fn breaks_note(n: usize) -> String {
    if n == 0 { String::new() } else { format!(", {n} edge-break face(s) left sharp") }
}

/// One body: recognise it, build it on its own in SolidCraft and check it against the
/// original. Ok(the script that builds it, and how many pockets and holes), or why not.
fn one_body(o: &Options, work: &Path, step: &Path, body: &str, orig_m: &verify::Measure, specs: &[(f64, String)]) -> Result<(Vec<Value>, usize, usize, usize), String> {
    let (cadir, tsv) = face_table(o, step, work)?;
    let _ = std::fs::write(work.join("orig.bbox.json"), serde_json::to_vec(&json!(orig_m.bbox)).unwrap());
    let orig = brep::load(&cadir, &tsv)?;
    let plan = recognise::plan(&orig, orig_m.bbox, specs, o.breaks)?;
    // Fully constrained sketches first; a body SolidCraft can't build that way, or whose
    // rebuild that way doesn't match, the plain way (a box, cylinder cuts, bare sketches).
    let mut first_err = String::new();
    let mut built: Option<Value> = None;
    for constrained in [true, false] {
        let script = recognise::script_with(&plan, body, constrained);
        match build_check(o, work, &orig, orig_m, &plan, &script) {
            Ok(()) => {
                built = Some(script);
                break;
            }
            Err(e) => {
                if constrained {
                    let _ = std::fs::write(work.join("native.constrained-failed.txt"), e.as_bytes());
                    first_err = e;
                } else {
                    // (the plain way's reason, which says what the recognition got wrong, unless
                    // only the constrained one could be built at all)
                    let _ = first_err;
                    return Err(e);
                }
            }
        }
    }
    let script = built.expect("built or returned");
    let cmds = script["commands"].as_array().cloned().unwrap_or_default();
    Ok((cmds, plan.pockets.len(), plan.holes.len(), plan.breaks))
}

/// Build a script with SolidCraft and check the rebuild against the original.
fn build_check(o: &Options, work: &Path, orig: &brep::Brep, orig_m: &verify::Measure, plan: &recognise::Plan, script: &Value) -> Result<(), String> {
    let s = |p: &Path| p.to_string_lossy().into_owned();
    let script_p = work.join("native.json");
    std::fs::write(&script_p, serde_json::to_vec_pretty(script).unwrap()).map_err(|e| e.to_string())?;
    let nstep = work.join("native.step");
    let mj = work.join("native.measure.json");
    let _ = std::fs::remove_file(&nstep);
    let r = tools::run(&o.sc_cli, &["run", &s(&script_p), "--out", &s(&nstep), "--json-out", &s(&mj), "--quiet"], work, o.timeout);
    if !r.ok || !nstep.exists() {
        let last = r.text.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("").trim().to_string();
        return Err(format!("SolidCraft could not build it: {}", last.chars().take(200).collect::<String>()));
    }
    let (nm, pieces) = read_json(&mj).as_ref().and_then(measure_of).ok_or("no measurement of the rebuild")?;
    if pieces != 1 {
        return Err(format!("the rebuild came out as {pieces} separate solids"));
    }
    let (ncadir, ntsv) = face_table(o, &nstep, work).map_err(|_| "could not read the rebuild back".to_string())?;
    let nb = brep::load(&ncadir, &ntsv)?;
    let skip: Vec<usize> = plan.thread_faces.iter().chain(plan.ignored_faces.iter()).copied().collect();
    verify::compare(orig, &skip, orig_m, &nb, &nm, plan.thread_volume, &plan.thread_radii, plan.break_volume, plan.break_size).map_err(|e| format!("check failed: {e}"))
}

pub struct Native {
    pub sc: PathBuf,
    pub rebuilt: usize,
    pub total: usize,
    pub summary: String,
}

/// Rebuild every body that can be. The design keeps the import's bodies that can't.
fn native(o: &Options, work: &Path, step: &Path, isc: &Path, bodies: &[(String, verify::Measure)], body_count: usize, specs: &[(f64, String)], log: &dyn Fn(String)) -> Result<Native, String> {
    let s = |p: &Path| p.to_string_lossy().into_owned();
    let t = o.timeout;
    if bodies.len() == 1 && body_count == 1 {
        let dir = work.join("b0");
        let _ = std::fs::create_dir_all(&dir);
        let (cmds, np, nh, nb) = one_body(o, &dir, step, &bodies[0].0, &bodies[0].1, specs)?;
        log(format!("  native: {np} pocket(s), {nh} hole(s){}", breaks_note(nb)));
        let script_p = work.join("final.json");
        std::fs::write(&script_p, serde_json::to_vec_pretty(&json!({"commands": cmds})).unwrap()).map_err(|e| e.to_string())?;
        let sc = work.join("native.sc");
        let r = tools::run(&o.sc_cli, &["run", &s(&script_p), "--save", &s(&sc), "--quiet"], work, t);
        if !r.ok || !sc.exists() {
            return Err("SolidCraft could not save the rebuild".into());
        }
        return Ok(Native { sc, rebuilt: 1, total: 1, summary: String::new() });
    }

    // Each body to its own STEP, where it sits in the design, in one run.
    let exports: Vec<Value> = bodies
        .iter()
        .enumerate()
        .map(|(i, (name, _))| {
            let dir = work.join(format!("b{i}"));
            let _ = std::fs::create_dir_all(&dir);
            json!({"command": "file.export_step", "params": {"path": s(&dir.join("orig.step")), "bodies": [name]}})
        })
        .collect();
    let ex = work.join("export.json");
    std::fs::write(&ex, serde_json::to_vec(&json!({"commands": exports})).unwrap()).map_err(|e| e.to_string())?;
    let r = tools::run(&o.sc_cli, &["run", &s(&ex), "--in", &s(isc), "--quiet"], work, t);
    if !r.ok {
        return Err("SolidCraft could not export the bodies one by one".into());
    }

    // Recognise, build and check them, four at a time.
    let next = std::sync::atomic::AtomicUsize::new(0);
    let results: std::sync::Mutex<Vec<Option<Result<(Vec<Value>, usize, usize, usize), String>>>> = std::sync::Mutex::new(vec![None; bodies.len()]);
    std::thread::scope(|sc| {
        for _ in 0..4 {
            sc.spawn(|| loop {
                let i = next.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                if i >= bodies.len() {
                    break;
                }
                let dir = work.join(format!("b{i}"));
                let bstep = dir.join("orig.step");
                // the rebuilt body can't take the imported one's name: a removed body keeps it
                let res = if bstep.exists() { one_body(o, &dir, &bstep, &format!("{} (native)", bodies[i].0), &bodies[i].1, specs) } else { Err("not exported".into()) };
                results.lock().unwrap()[i] = Some(res);
            });
        }
    });
    let results = results.into_inner().unwrap();

    // The import, with each rebuilt body in place of its imported one.
    let mut cmds: Vec<Value> = Vec::new();
    let mut removed: Vec<String> = Vec::new();
    let mut rebuilt = 0;
    let mut why: std::collections::BTreeMap<String, usize> = Default::default();
    // (SolidCraft's feature names ignore case: bodies called "Pin" and "PIN" get a number)
    let mut prefixes: Vec<String> = Vec::new();
    for (i, r) in results.into_iter().enumerate() {
        let name = &bodies[i].0;
        match r {
            Some(Ok((body_cmds, np, nh, nb))) => {
                rebuilt += 1;
                log(format!("  {name}: native ({np} pocket(s), {nh} hole(s){})", breaks_note(nb)));
                removed.push(name.clone());
                let mut prefix = name.clone();
                let mut k = 2;
                while prefixes.iter().any(|p| p.eq_ignore_ascii_case(&prefix)) {
                    prefix = format!("{name} #{k}");
                    k += 1;
                }
                prefixes.push(prefix.clone());
                for mut c in body_cmds {
                    if let Some(n) = c["params"]["name"].as_str().map(String::from) {
                        c["params"]["name"] = json!(format!("{prefix}: {n}"));
                    }
                    cmds.push(c);
                }
            }
            Some(Err(e)) => {
                log(format!("  {name}: imported ({e})"));
                let key = if e.starts_with("check failed") { "rebuild didn't match".to_string() } else { e.split(" (").next().unwrap_or(&e).to_string() };
                *why.entry(key).or_default() += 1;
            }
            None => {}
        }
    }
    // (all removed in one step: removing a placed copy renames the copies after it)
    cmds.insert(0, json!({"command": "solid.remove", "params": {"bodies": removed, "name": "Imported bodies rebuilt natively"}}));
    if rebuilt == 0 {
        let top = why.iter().max_by_key(|(_, n)| **n).map(|(k, _)| k.clone()).unwrap_or_default();
        return Err(format!("none of the {} bodies could be rebuilt (mostly: {top})", bodies.len()));
    }
    let script_p = work.join("final.json");
    std::fs::write(&script_p, serde_json::to_vec_pretty(&json!({"commands": cmds})).unwrap()).map_err(|e| e.to_string())?;
    let sc = work.join("native.sc");
    let fj = work.join("final.measure.json");
    let r = tools::run(&o.sc_cli, &["run", &s(&script_p), "--in", &s(isc), "--save", &s(&sc), "--json-out", &s(&fj), "--quiet"], work, t);
    if !r.ok || !sc.exists() {
        let last = r.text.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("").trim().to_string();
        return Err(format!("the rebuilt bodies could not be put into the design: {}", last.chars().take(200).collect::<String>()));
    }
    // The finished design: the same bodies.
    let (_, n) = read_json(&fj).as_ref().and_then(measure_of).ok_or("no measurement of the finished design")?;
    if n != body_count {
        return Err(format!("the finished design has {n} bodies, not {body_count}"));
    }
    let others: Vec<String> = why.iter().map(|(k, n)| format!("{n}: {k}")).collect();
    Ok(Native { sc, rebuilt, total: bodies.len(), summary: others.join("; ") })
}


pub fn convert(src: &Path, o: &Options, log: &dyn Fn(String)) -> Outcome {
    let t0 = Instant::now();
    let name = src.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_else(|| "part".into());
    let dest_dir = o.out_dir.clone().unwrap_or_else(|| src.parent().map(Path::to_path_buf).unwrap_or_default());
    let dest = dest_dir.join(format!("{name}.sc"));
    let mut out = Outcome {
        file: src.to_string_lossy().into_owned(),
        result: "failed".into(),
        note: String::new(),
        output: dest.to_string_lossy().into_owned(),
        volume: None,
        seconds: 0.0,
    };
    let done = |mut out: Outcome| {
        out.seconds = t0.elapsed().as_secs_f64();
        out
    };
    if dest.exists() && !o.overwrite {
        out.result = "skipped".into();
        out.note = "the .sc is already there".into();
        return done(out);
    }
    if let Err(e) = std::fs::create_dir_all(&dest_dir) {
        out.note = format!("can't make {}: {e}", dest_dir.display());
        return done(out);
    }
    let work = tools::work_dir();
    let s = |p: &Path| p.to_string_lossy().into_owned();
    let t = o.timeout;

    // 1. STEP
    let step = work.join(format!("{name}.step"));
    if let Err(why) = cad::to_step(src, &step, t).and_then(|_| if step.exists() { Ok(()) } else { Err("no STEP written".into()) }) {
        out.note = format!("cadmpeg could not read it: {why}");
        let _ = std::fs::remove_dir_all(&work);
        return done(out);
    }
    if src.extension().map(|e| e.eq_ignore_ascii_case("f3z")).unwrap_or(false) {
        let k = name_f3z_parts(src, &step);
        if k > 0 {
            log(format!("  named {k} linked part(s) from the archive"));
        }
    }

    // 2. Fusion's timeline and thread sizes
    let (tl, specs) = if o.timeline || o.native {
        let cadir = work.join("full.cadir.json");
        if cad::to_cadir_full(src, &cadir, t).is_ok() { timeline(&cadir) } else { (Vec::new(), Vec::new()) }
    } else {
        (Vec::new(), Vec::new())
    };

    // 3. The import (always made: it is the fallback)
    let isc = work.join("import.sc");
    let ij = work.join("import.measure.json");
    let r = tools::run(&o.sc_cli, &["run", "--in", &s(&step), "--save", &s(&isc), "--json-out", &s(&ij), "--quiet"], &work, t);
    if !r.ok || !isc.exists() {
        let last = r.text.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("").trim().to_string();
        out.note = format!("SolidCraft could not open the STEP: {last}");
        // an assembly of linked designs holds none of their bodies
        if last.contains("no bodies") {
            let linked = linked_designs(src);
            if !linked.is_empty() {
                let shown: Vec<&str> = linked.iter().take(6).map(String::as_str).collect();
                out.note = format!(
                    "an assembly of {} linked design(s) ({}{}): their parts aren't in this file. Convert those designs, or export the assembly from Fusion as an .f3z, which carries them",
                    linked.len(),
                    shown.join(", "),
                    if linked.len() > shown.len() { ", ..." } else { "" }
                );
            }
        }
        let _ = std::fs::remove_dir_all(&work);
        return done(out);
    }
    let im = read_json(&ij).as_ref().and_then(measure_of);
    if let Some((m, _)) = &im {
        out.volume = Some(m.volume);
    }

    // 4. Native rebuild
    let mut chosen = isc.clone();
    out.result = "imported".into();
    if o.native {
        let bodies = read_json(&ij).map(|v| bodies_of(&v)).unwrap_or_default();
        if bodies.is_empty() {
            out.note = "no measurement of the import".into();
        } else {
            let count = im.as_ref().map(|(_, n)| *n).unwrap_or(bodies.len());
            match native(o, &work, &step, &isc, &bodies, count, &specs, log) {
                Ok(n) => {
                    chosen = n.sc;
                    if n.rebuilt == n.total {
                        out.result = "native".into();
                        out.note = if n.total == 1 {
                            "rebuilt as SolidCraft features and checked".into()
                        } else {
                            format!("all {} bodies rebuilt as SolidCraft features and checked", n.total)
                        };
                    } else {
                        out.result = "partial".into();
                        out.note = format!("{} of {} bodies rebuilt natively (named \"... (native)\"); the rest imported ({})", n.rebuilt, n.total, n.summary);
                    }
                }
                Err(e) => out.note = e,
            }
        }
    } else {
        out.note = "imported (native rebuild off)".into();
    }

    if let Err(e) = std::fs::copy(&chosen, &dest) {
        out.result = "failed".into();
        out.note = format!("can't write {}: {e}", dest.display());
        let _ = std::fs::remove_dir_all(&work);
        return done(out);
    }
    if o.keep_step {
        let _ = std::fs::copy(&step, dest_dir.join(format!("{name}.step")));
    }
    if o.timeline && !tl.is_empty() {
        let text = format!(
            "Fusion timeline of {} (decoded by cadmpeg; order, types and named parameters only)\r\n\r\n{}\r\n",
            src.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default(),
            tl.join("\r\n")
        );
        let _ = std::fs::write(dest_dir.join(format!("{name}.timeline.txt")), text);
    }
    if o.preview {
        let png = dest_dir.join(format!("{name}.png"));
        let _ = tools::run(&o.sc_cli, &["snapshot", "--in", &s(&dest), "--out", &s(&png), "--view", "iso", "--width", "800", "--height", "600", "--no-grid"], &work, t);
    }
    if std::env::var_os("F3DCONVERT_KEEP").is_none() {
        let _ = std::fs::remove_dir_all(&work);
    } else {
        log(format!("  work files kept in {}", work.display()));
    }
    done(out)
}

/// The designs an .f3d links to (its components kept in other Fusion designs): their names
/// as the file's manifest lists them ("Name.<guid>.f3d").
fn linked_designs(src: &Path) -> Vec<String> {
    use std::io::Read;
    let Ok(f) = std::fs::File::open(src) else { return Vec::new() };
    let Ok(mut z) = zip::ZipArchive::new(f) else { return Vec::new() };
    let mut raw = Vec::new();
    match z.by_name("Manifest.dat") {
        Ok(mut m) => {
            if m.read_to_end(&mut raw).is_err() {
                return Vec::new();
            }
        }
        Err(_) => return Vec::new(),
    }
    let units: Vec<u16> = raw.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
    let text = String::from_utf16_lossy(&units);
    let mut out: Vec<String> = Vec::new();
    // (each string has a length before it, which may read as a printable character: split on
    // anything a file name wouldn't hold)
    for tok in text.split(|c: char| !(c.is_alphanumeric() || " ._-/\\:()[]&',+#!@~$%".contains(c))) {
        let Some(stem) = tok.strip_suffix(".f3d") else { continue };
        // "<name>.<36-character guid>"
        if stem.len() < 38 || !stem.is_char_boundary(stem.len() - 37) {
            continue;
        }
        let (name, guid) = stem.split_at(stem.len() - 37);
        let guid = &guid[1..];
        if !guid.chars().all(|c| c.is_ascii_hexdigit() || c == '-') || guid.matches('-').count() != 4 {
            continue;
        }
        // (the manifest gives Fusion's cache path: the design's own name is its last part)
        let name = name.rsplit(['/', '\\']).next().unwrap_or(name).trim().trim_start_matches('_').to_string();
        if !name.is_empty() && !out.contains(&name) {
            out.push(name);
        }
    }
    out
}
