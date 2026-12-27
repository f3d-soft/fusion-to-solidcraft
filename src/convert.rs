//! One file, start to finish: .f3d/.f3z -> STEP (cadmpeg, linked in) -> .sc (solidcraft-cli),
//! natively rebuilt when that can be done and checked, else imported.

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::{brep, cad, recognise, tools, verify};

#[derive(Clone, Debug)]
pub struct Options {
    pub native: bool,
    pub save_step: bool,
    pub preview: bool,
    pub timeline: bool,
    pub overwrite: bool,
    /// None: next to each file.
    pub out_dir: Option<PathBuf>,
    pub sc_cli: PathBuf,
    pub timeout: Duration,
    /// Edge breaks (chamfers, rounds) up to this size in mm are left off; 0 keeps them.
    pub breaks: f64,
    /// Each component of an assembly once, at its own origin (see `cad::to_step_at_origin`).
    pub at_origin: bool,
    /// Also write each part of an assembly as a design of its own, in "<name> parts".
    pub parts: bool,
    /// Make Fusion's modelled threads cosmetic instead of cutting them.
    pub cosmetic_threads: bool,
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
    matches!(p.extension().and_then(|e| e.to_str()).map(|e| e.to_ascii_lowercase()).as_deref(), Some("f3d") | Some("f3z") | Some("step") | Some("stp") | Some("ad_prt"))
}

/// The .f3d/.f3z/.step/.stp/.ad_prt files in a folder (and its subfolders, with `recurse`).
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

/// Whether a solidcraft-cli run failed only because a body couldn't be measured (SolidCraft
/// 0.55 exits 1 then, after doing everything else).
fn unmeasured_only(r: &tools::Out) -> bool {
    let errs: Vec<&str> = r.text.lines().filter(|l| l.trim_start().starts_with("error")).collect();
    !errs.is_empty() && errs.iter().all(|l| l.contains("could not be measured"))
}

/// Whether SolidCraft opened a STEP: it saved the design, and either the run succeeded or it
/// only failed to measure some bodies (SolidCraft 0.55 exits 1 then, after saving the design
/// and writing the other bodies' measurements with the unmeasured ones listed). An unmeasured
/// body is an open shell, checked against cadmpeg's volume later, not a failed import.
fn opened(r: &tools::Out, sc: &Path, json: &Path) -> bool {
    if !sc.exists() {
        return false;
    }
    r.ok || read_json(json).is_some_and(|v| {
        let m = if v.get("total").is_some() { &v } else { &v["measure"] };
        m["unmeasured_bodies"].as_array().is_some_and(|u| !u.is_empty()) && m["bodies"].as_array().is_some_and(|b| !b.is_empty())
    })
}

/// solidcraft-cli's measurement: total volume and the bodies' joint bounding box.
fn measure_of(v: &Value) -> Option<(verify::Measure, usize)> {
    let m = if v.get("total").is_some() { v } else { v.get("measure")? };
    // (an open body: SolidCraft 0.69 gives it a volume of -0, earlier ones none)
    let volume = m["total"]["volume_mm3"].as_f64().filter(|v| v.abs() > 1e-9)?;
    let mut bb = [f64::INFINITY, f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY];
    let bodies = m["bodies"].as_array()?;
    for b in bodies {
        // (an open body, which an import can hold, is measured without a box)
        if b["bbox"].is_null() {
            continue;
        }
        for i in 0..3 {
            bb[i] = bb[i].min(b["bbox"]["min"][i].as_f64()?);
            bb[i + 3] = bb[i + 3].max(b["bbox"]["max"][i].as_f64()?);
        }
    }
    Some((verify::Measure { volume, bbox: bb }, bodies.len()))
}

/// Each body's name and measurement.
/// Each body's centre of mass, by name.
fn centres_of(v: &Value) -> std::collections::HashMap<String, [f64; 3]> {
    let m = if v.get("total").is_some() { v } else { &v["measure"] };
    let mut out = std::collections::HashMap::new();
    for b in m["bodies"].as_array().into_iter().flatten() {
        let c = &b["center_of_mass"];
        if let (Some(n), Some(x), Some(y), Some(z)) = (b["name"].as_str(), c[0].as_f64(), c[1].as_f64(), c[2].as_f64()) {
            out.insert(n.to_string(), [x, y, z]);
        }
    }
    out
}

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
/// (and how the first solid was made: "extrude", "revolve", ...; empty when the timeline
/// starts with a base feature or one cadmpeg can't name)
fn timeline(cadir: &Path) -> (Vec<String>, Vec<(f64, String)>, String) {
    let Some(d) = read_json(cadir) else { return (Vec::new(), Vec::new(), String::new()) };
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
    let mut first: Option<String> = None;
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
            // (the first step that makes a solid; sketches, work planes and the like make none)
            if first.is_none() && sup.is_empty() && !["sketch", "spatial_sketch", "datum", "joint", "place", ""].contains(&fam) {
                first = Some(fam.to_string());
            }
            let ps = params.get(f["id"].as_str().unwrap_or_default()).map(|v| v.join(" ")).unwrap_or_default();
            lines.push(format!("{:<20}{:<14}{}{}{}", f["name"].as_str().unwrap_or("?"), fam, ps, extra, sup).trim_end().to_string());
        }
    }
    let first = first.filter(|f| ["extrude", "revolve", "sweep", "loft", "coil", "helical_sweep", "hole", "primitive"].contains(&f.as_str())).unwrap_or_default();
    (lines, threads, first)
}

/// A Fusion length parameter written as a number and a unit: its name, its size as
/// SolidCraft writes it ("0.125 in"), that unit, its size in mm (never negative) and what it
/// was ("Diameter Dimension of Sketch 3").
struct FusionParam {
    name: String,
    num: String,
    unit: String,
    mm: f64,
    what: String,
}

fn fusion_params(cadir: &Path) -> Vec<FusionParam> {
    let Some(d) = read_json(cadir) else { return Vec::new() };
    let ds = &d["design"];
    let feats: std::collections::HashMap<&str, &str> = ds["features"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|f| Some((f["id"].as_str()?, f["name"].as_str()?)))
        .collect();
    let mut out = Vec::new();
    for p in ds["parameters"].as_array().into_iter().flatten() {
        let k = &p["kind"]["value"];
        if k["length"] != 1 || k["angle"] != 0 || k["mass"] != 0 || k["time"] != 0 {
            continue;
        }
        let Some(text) = p["definition"]["value"]["value"]["text"].as_str() else { continue };
        let Some(mm) = p["value"]["value"].as_f64().map(f64::abs).filter(|v| *v > 1e-9) else { continue };
        // just a number and its unit: "0.1875[in]", "-4.441[in]", "12[mm]"
        let Some((num, unit)) = text.trim().trim_start_matches('-').strip_suffix(']').and_then(|t| t.split_once('[')) else { continue };
        if !["in", "mm", "cm"].contains(&unit) || num.parse::<f64>().is_err() {
            continue;
        }
        let role = p["source_settings"]["f3d:role"]["value"]["value"].as_str().unwrap_or("");
        // ("Diameter Dimension-2": the number tells nothing)
        let role = match role.rsplit_once('-') {
            Some((r, n)) if n.chars().all(|c| c.is_ascii_digit()) => r,
            _ => role,
        };
        let role = match role {
            "AlongDistance" => "Distance",
            "innerThickness" | "outerThickness" => "Thickness",
            r => r,
        };
        let owner = p["owner"]["value"].as_str().and_then(|id| feats.get(id).copied()).unwrap_or("");
        let what = match (role.is_empty(), owner.is_empty()) {
            (false, false) => format!("{role} of {owner}"),
            (false, true) => role.to_string(),
            (true, false) => owner.to_string(),
            _ => String::new(),
        };
        out.push(FusionParam { name: p["name"].as_str().unwrap_or("?").to_string(), num: num.to_string(), unit: unit.to_string(), mm, what });
    }
    out
}

/// Fusion's own name ("bore"), not one it numbered (d12, d3_1, spatial_sketchd7).
fn named_by_hand(n: &str) -> bool {
    let auto = n.strip_prefix("spatial_sketch").unwrap_or(n);
    let auto = auto.strip_prefix('d').is_some_and(|r| !r.is_empty() && r.split('_').all(|x| !x.is_empty() && x.chars().all(|c| c.is_ascii_digit())));
    !auto && n.chars().next().is_some_and(|c| c.is_ascii_alphabetic() || c == '_') && n.chars().all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// How many parameters SolidCraft is given at a time (0.70 refuses a thousand).
const SIZES_AT_A_TIME: usize = 500;

/// The sizes of these changes of parameters (name, expression, unit, comment, new_name) as
/// commands, many at a time: SolidCraft rebuilds the design for each command that changes some,
/// and a big assembly's two thousand, one by one, take over half an hour.
fn size_commands(changes: &[Value]) -> Vec<Value> {
    let sizes = |k: &[Value]| k.iter().filter_map(|c| Some((c["name"].as_str()?.to_string(), c["expression"].clone()))).collect::<serde_json::Map<_, _>>();
    changes.chunks(SIZES_AT_A_TIME).map(|k| json!({"command": "parameters.change", "params": {"changes": sizes(k)}})).collect()
}

/// What `size_commands` leaves of these changes of parameters in mm, which needs no rebuild. A
/// unit is only taken with its size, so that is given again with a new one.
fn note_commands(changes: &[Value]) -> Vec<Value> {
    let rest = |c: &Value| {
        let mut c = c.clone();
        if c["unit"] == "mm" {
            c.as_object_mut().map(|c| c.remove("expression"));
        }
        json!({"command": "parameters.change", "params": c})
    };
    changes.iter().map(rest).collect()
}

/// The parts that new sizes did harm, by the name of their rebuilt body, from the design measured
/// (`eval`) before and after: those with a feature that failed ("Rod (15): Hex" is one of "Rod
/// (15)"), and those whose body has other faces, another volume or another place (a cut can go
/// wrong without an error). None when the measurement doesn't say which features failed.
fn harmed_parts(before: &Value, after: &Value) -> Option<std::collections::HashSet<String>> {
    let failed = after["timeline"].as_array()?.iter().filter(|f| !f["error"].is_null());
    let mut out: std::collections::HashSet<String> = failed.map(|f| part_of(f["name"].as_str().unwrap_or_default())).collect();
    let was: std::collections::HashMap<&str, &Value> = before["bodies"].as_array()?.iter().filter_map(|b| Some((b["name"].as_str()?, b))).collect();
    for b in after["bodies"].as_array()? {
        let name = b["name"].as_str().unwrap_or_default();
        let same = was.get(name).is_some_and(|a| {
            let volume = |x: &Value| x["volume_mm3"].as_f64().unwrap_or(0.0);
            let near = |end: &str, i: usize| match (a["bbox"][end][i].as_f64(), b["bbox"][end][i].as_f64()) {
                (Some(p), Some(q)) => (p - q).abs() <= 1e-3,
                (p, q) => p.is_none() && q.is_none(),
            };
            a["faces"] == b["faces"] && (volume(a) - volume(b)).abs() <= 1e-4 * volume(a).abs() && (0..3).all(|i| near("min", i) && near("max", i))
        });
        if !same {
            out.insert(name.to_string());
        }
    }
    Some(out)
}

/// The rebuilt body of the part a feature of an assembly belongs to ("Rod (15) (native)" for
/// "Rod (15): Hex"), "" for none.
fn part_of(feature: &str) -> String {
    feature.split_once(": ").map_or(String::new(), |(p, _)| recognise::native_body_name(p))
}

/// The parameters used by any feature of these parts, from the edges of `parameters.graph`:
/// ["Feature:Rod (15): Hex outline", "d7"].
fn sizes_of_parts(edges: &Value, parts: &std::collections::HashSet<String>) -> std::collections::HashSet<String> {
    let used = |e: &Value| Some((e[0].as_str()?.strip_prefix("Feature:")?.to_string(), e[1].as_str()?.to_string()));
    edges.as_array().into_iter().flatten().filter_map(used).filter(|(f, _)| parts.contains(&part_of(f))).map(|(_, p)| p).collect()
}

/// The converted design's lengths given Fusion's sizes where they are the same: the
/// parameter's expression as Fusion wrote it ("0.1875 in", or half a diameter, "0.31 in / 2"
/// for a radius), a comment naming the Fusion dimension, and Fusion's name when it was one
/// given by hand. In an inch design the other lengths that are a whole ten-thousandth of
/// an inch are written in inches too. Some(the new design, how many, how many in inches),
/// or None when nothing changed or the design wouldn't take it.
fn fusion_sizes(o: &Options, work: &Path, sc: &Path, fps: &[FusionParam]) -> Option<(PathBuf, usize, usize)> {
    if fps.is_empty() {
        return None;
    }
    let s = |p: &Path| p.to_string_lossy().into_owned();
    let t = o.timeout;
    let list = work.join("params.json");
    let listed = work.join("params.out.json");
    std::fs::write(&list, br#"{"commands":[{"command":"parameters.list","params":{}}]}"#).ok()?;
    if !{ let r = tools::run(&o.sc_cli, &["run", &s(&list), "--in", &s(sc), "--results", "--json-out", &s(&listed), "--quiet"], work, t); r.ok || unmeasured_only(&r) } {
        return None;
    }
    let ours = read_json(&listed)?[0]["parameters"].as_array()?.clone();
    let names: std::collections::HashSet<String> = ours.iter().filter_map(|p| p["name"].as_str().map(str::to_lowercase)).collect();
    let inches = fps.iter().filter(|f| f.unit == "in").count() > fps.iter().filter(|f| f.unit != "in").count();
    let near = |a: f64, b: f64| (a - b).abs() <= 1e-5_f64.max(b * 1e-7);
    let mut changes = Vec::new();
    let mut taken: std::collections::HashSet<String> = Default::default();
    let (mut n, mut n_in) = (0, 0);
    for p in &ours {
        let (Some(name), Some(v)) = (p["name"].as_str(), p["value"].as_f64()) else { continue };
        if p["unit"] != "mm" || v <= 1e-9 || !p["uses"].as_array().is_some_and(|u| u.is_empty()) {
            continue;
        }
        let whole: Vec<&FusionParam> = fps.iter().filter(|f| near(v, f.mm)).collect();
        let half: Vec<&FusionParam> = fps.iter().filter(|f| f.what.starts_with("Diameter") && near(v, f.mm / 2.0)).collect();
        let (hits, halved) = if !whole.is_empty() { (whole, false) } else { (half, true) };
        let mut c = json!({"name": name});
        if let Some(f) = hits.first() {
            let mut seen: Vec<&str> = Vec::new();
            let mut said = Vec::new();
            for h in &hits {
                if !seen.contains(&h.name.as_str()) && said.len() < 3 {
                    seen.push(&h.name);
                    said.push(if h.what.is_empty() { h.name.clone() } else { format!("{} ({})", h.name, h.what) });
                }
            }
            let more = if hits.len() > said.len() { ", ..." } else { "" };
            c["comment"] = json!(format!("{} Fusion {}{more}", if halved { "half of" } else { "the size of" }, said.join(", ")));
            c["expression"] = json!(format!("{} {}{}", f.num, f.unit, if halved { " / 2" } else { "" }));
            c["unit"] = json!(f.unit);
            // (one Fusion name given by hand, free here: the dimension takes it)
            if !halved && seen.len() == 1 && named_by_hand(&f.name) && !names.contains(&f.name.to_lowercase()) && taken.insert(f.name.to_lowercase()) {
                c["new_name"] = json!(f.name);
            }
            n += 1;
            n_in += (f.unit == "in") as usize;
        } else if inches {
            let x = (v / 25.4 * 1e4).round() / 1e4;
            if x <= 0.0 || !near(v, x * 25.4) {
                continue;
            }
            c["expression"] = json!(format!("{} in", (format!("{x:.4}").trim_end_matches('0').trim_end_matches('.'))));
            c["unit"] = json!("in");
            n_in += 1;
        } else {
            continue;
        }
        changes.push(c);
    }
    if changes.is_empty() {
        return None;
    }
    // the same design, measured before and after (sizes rounded to Fusion's move by a
    // hundred-thousandth of a mm at most)
    let before = work.join("named.before.json");
    if !{ let r = tools::run(&o.sc_cli, &["eval", "--in", &s(sc), "--json-out", &s(&before), "--quiet"], work, t); r.ok || unmeasured_only(&r) } {
        return None;
    }
    let script = work.join("named.json");
    let after = work.join("named.after.json");
    let apply = |from: &Path, to: &Path, commands: Vec<Value>| -> Option<Value> {
        std::fs::write(&script, serde_json::to_vec_pretty(&json!({"commands": commands})).ok()?).ok()?;
        let r = tools::run(&o.sc_cli, &["run", &s(&script), "--in", &s(from), "--save", &s(to), "--allow-errors", "--quiet"], work, t);
        if !(r.ok || unmeasured_only(&r)) || !to.exists() {
            return None;
        }
        // (measured on its own: what `run` measures doesn't say which features failed)
        let r = tools::run(&o.sc_cli, &["eval", "--in", &s(to), "--json-out", &s(&after), "--allow-errors", "--quiet"], work, t);
        if r.ok || unmeasured_only(&r) { read_json(&after) } else { None }
    };
    let out = work.join("named.sc");
    let sized = work.join("named.sizes.sc");
    let before = read_json(&before)?;
    let done = apply(sc, &sized, size_commands(&changes))?;
    let harmed = harmed_parts(&before, &done)?;
    let done = if harmed.is_empty() {
        apply(&sized, &out, note_commands(&changes))?
    } else {
        // (Fusion's size is up to a hundred-thousandth of a mm from the measured one, and now and
        // then a cut fails or goes wrong with it: those parts keep the sizes they have. The design
        // is taken as it was: a sketch given its old sizes again isn't quite what it was)
        let graph = work.join("params.graph.json");
        std::fs::write(&list, br#"{"commands":[{"command":"parameters.graph","params":{}}]}"#).ok()?;
        if !{ let r = tools::run(&o.sc_cli, &["run", &s(&list), "--in", &s(sc), "--results", "--json-out", &s(&graph), "--quiet"], work, t); r.ok || unmeasured_only(&r) } {
            return None;
        }
        let theirs = sizes_of_parts(&read_json(&graph)?[0]["edges"], &harmed);
        changes.retain(|c| !c["name"].as_str().is_some_and(|x| theirs.contains(x)));
        if theirs.is_empty() || changes.is_empty() {
            return None;
        }
        n = changes.iter().filter(|c| c["comment"].is_string()).count();
        n_in = changes.iter().filter(|c| c["unit"] == "in").count();
        let mut commands = size_commands(&changes);
        commands.append(&mut note_commands(&changes));
        apply(sc, &out, commands)?
    };
    if !harmed_parts(&before, &done)?.is_empty() {
        return None;
    }
    let (a, na) = measure_of(&before)?;
    let (b, nb) = measure_of(&done)?;
    let same = na == nb && (a.volume - b.volume).abs() <= 1e-5 * a.volume.abs().max(1.0) && (0..6).all(|i| (a.bbox[i] - b.bbox[i]).abs() <= 1e-3);
    same.then_some((out, n, n_in))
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
/// One body's commands added to a design's: every feature's name (and a reference to one by
/// name) given the body's prefix, and with `rename`, the body called by another name.
fn push_prefixed(cmds: &mut Vec<Value>, body_cmds: Vec<Value>, prefix: &str, rename: Option<(&str, &str)>) {
    for mut c in body_cmds {
        if let Some(n) = c["params"]["name"].as_str().map(String::from) {
            c["params"]["name"] = json!(format!("{prefix}: {n}"));
        }
        // (and a feature's reference to another by name: a coil's sketch, a sweep's path)
        for key in ["sketch", "path_sketch"] {
            if let Some(n) = c["params"][key].as_str().map(String::from) {
                c["params"][key] = json!(format!("{prefix}: {n}"));
            }
        }
        // (a loft's sections)
        if let Some(secs) = c["params"]["sections"].as_array_mut() {
            for sec in secs {
                if let Some(n) = sec["sketch"].as_str().map(String::from) {
                    sec["sketch"] = json!(format!("{prefix}: {n}"));
                }
            }
        }
        // (and a pattern's features)
        if let Some(fs) = c["params"]["features"].as_array().cloned() {
            c["params"]["features"] = json!(fs.iter().map(|v| v.as_str().map(|n| json!(format!("{prefix}: {n}"))).unwrap_or(v.clone())).collect::<Vec<_>>());
        }
        if let Some((from, to)) = rename {
            for key in ["body_name", "body", "target"] {
                if c["params"][key] == from {
                    c["params"][key] = json!(to);
                }
            }
            for key in ["targets", "bodies", "tools"] {
                if let Some(a) = c["params"][key].as_array().cloned() {
                    c["params"][key] = json!(a.iter().map(|v| if v == from { json!(to) } else { v.clone() }).collect::<Vec<_>>());
                }
            }
        }
        cmds.push(c);
    }
}

type Rebuilt = Option<Result<(Vec<Value>, usize, usize, usize), String>>;

/// The command that exports one body where it sits in the design. A component's body is written
/// at the component's own origin, its placement beside it (SolidCraft 0.74), unless its faces
/// are named: that is a flat file, as earlier versions write anyway.
fn export_placed(to: &Path, body: &str) -> Value {
    json!({"command": "file.export_step", "params": {"path": to.to_string_lossy(), "bodies": [body], "persistent_face_names": true}})
}

/// Each body of a design (dir_prefix + its index) exported to its own STEP where it sits, in
/// one run; then recognised, built and checked, as many at a time as `workers` says.
fn rebuild_each(o: &Options, work: &Path, dir_prefix: &str, isc: &Path, bodies: &[(String, verify::Measure)], specs: &[(f64, String)]) -> Result<Vec<Rebuilt>, String> {
    let s = |p: &Path| p.to_string_lossy().into_owned();
    let exports: Vec<Value> = bodies
        .iter()
        .enumerate()
        .map(|(i, (name, _))| {
            let dir = work.join(format!("{dir_prefix}{i}"));
            let _ = std::fs::create_dir_all(&dir);
            export_placed(&dir.join("orig.step"), name)
        })
        .collect();
    let ex = work.join(format!("export-{dir_prefix}.json"));
    std::fs::write(&ex, serde_json::to_vec(&json!({"commands": exports})).unwrap()).map_err(|e| e.to_string())?;
    let r = tools::run(&o.sc_cli, &["run", &s(&ex), "--in", &s(isc), "--quiet"], work, o.timeout);
    // (SolidCraft 0.55 exits 1 after the exports when a body (an open shell) can't be measured)
    let all_out = (0..bodies.len()).all(|i| work.join(format!("{dir_prefix}{i}")).join("orig.step").exists());
    if !r.ok && !(all_out && unmeasured_only(&r)) {
        return Err("SolidCraft could not export the bodies one by one".into());
    }
    // (a Fusion design's bodies: each one's own steps of the timeline tried first. The design is
    // read once for all of them: a big assembly's is hundreds of MB, gigabytes once read)
    let replay = bodies.len() > 1 && std::env::var_os("F3DCONVERT_NO_REPLAY").is_none();
    let full = if replay { read_json(&work.join("full.cadir.json")) } else { None };
    let design = full.as_ref().and_then(|d| crate::replay::read(d).ok());
    let next = std::sync::atomic::AtomicUsize::new(0);
    let results: std::sync::Mutex<Vec<Rebuilt>> = std::sync::Mutex::new(vec![None; bodies.len()]);
    std::thread::scope(|sc| {
        for _ in 0..workers().min(bodies.len()) {
            sc.spawn(|| loop {
                let i = next.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                if i >= bodies.len() {
                    break;
                }
                let dir = work.join(format!("{dir_prefix}{i}"));
                let bstep = dir.join("orig.step");
                // the rebuilt body can't take the imported one's name: a removed body keeps it
                let res = if bstep.exists() { one_of_many(o, &dir, &bstep, &recognise::native_body_name(&bodies[i].0), &bodies[i].1, specs, design.as_ref()) } else { Err("not exported".into()) };
                results.lock().unwrap()[i] = Some(res);
            });
        }
    });
    Ok(results.into_inner().unwrap())
}

/// How many bodies are rebuilt at a time: the processor's threads less two, at least 4
/// (F3DCONVERT_THREADS=n: n).
fn workers() -> usize {
    let set = std::env::var("F3DCONVERT_THREADS").ok().and_then(|v| v.parse().ok()).filter(|n| *n > 0);
    set.unwrap_or_else(|| std::thread::available_parallelism().map_or(4, |n| n.get().saturating_sub(2).max(4)))
}

/// An assembly rebuilt part by part where each part was drawn: every component once at its own
/// origin (no placement), rebuilt and checked there, then each body of the design made from its
/// part's rebuild moved into place (the placement that carries the part's centre of mass onto
/// the body's). The assembly's angles never reach the recognition or SolidCraft's kernel, and
/// every copy of a part is built alike. An error (no placements, a body that can't be matched
/// to its part, a moved body that doesn't land on the original) leaves the bodies to be
/// rebuilt where they are. Also returns the log lines.
fn at_origin(o: &Options, work: &Path, src: &Path, bodies: &[(String, verify::Measure)], body_count: usize, specs: &[(f64, String)]) -> Result<(Native, Vec<String>), String> {
    let s = |p: &Path| p.to_string_lossy().into_owned();
    let t = o.timeout;
    let places = crate::view::transforms(src, t)?;
    let ident = |m: &[[f64; 4]; 3]| (0..3).all(|i| (0..4).all(|j| (m[i][j] - if i == j { 1.0 } else { 0.0 }).abs() < 1e-9));
    if places.iter().all(ident) {
        return Err("every part is where it was drawn".into());
    }
    let stepo = work.join("origin.step");
    cad::to_step_at_origin(src, &stepo, t)?;
    let isco = work.join("origin.sc");
    let ijo = work.join("origin.measure.json");
    let r = tools::run(&o.sc_cli, &["run", "--in", &s(&stepo), "--save", &s(&isco), "--json-out", &s(&ijo), "--quiet"], work, t);
    if !opened(&r, &isco, &ijo) {
        return Err("SolidCraft could not open the parts at their origins".into());
    }
    let mo = read_json(&ijo).ok_or("no measurement of the parts")?;
    let parts = bodies_of(&mo);
    let pc = centres_of(&mo);
    let wc = read_json(&work.join("import.measure.json")).map(|v| centres_of(&v)).unwrap_or_default();
    let d3 = |a: [f64; 3], b: [f64; 3]| ((a[0] - b[0]).powi(2) + (a[1] - b[1]).powi(2) + (a[2] - b[2]).powi(2)).sqrt();
    // each body: its part and placement
    let mut place: Vec<Option<(usize, [[f64; 4]; 3])>> = vec![None; bodies.len()];
    for (i, (wn, wm)) in bodies.iter().enumerate() {
        let Some(&cw) = wc.get(wn) else { continue };
        'parts: for (k, (pn, pm)) in parts.iter().enumerate() {
            if (pm.volume - wm.volume).abs() > 1e-5 * wm.volume.max(1.0) {
                continue;
            }
            let Some(&cp) = pc.get(pn) else { continue };
            for m in &places {
                if d3(crate::view::place(m, cp), cw) < 0.01 {
                    place[i] = Some((k, *m));
                    break 'parts;
                }
            }
        }
    }
    // (a body matched to no part, an open one, say, stays imported)
    if place.iter().all(|p| p.is_none()) {
        return Err("no body matched to a part".into());
    }
    let results = rebuild_each(o, work, "o", &isco, &parts, specs)?;

    let mut cmds: Vec<Value> = Vec::new();
    let mut removed: Vec<String> = Vec::new();
    let mut lines: Vec<String> = vec![String::new(); bodies.len()];
    let mut moved: Vec<(usize, String)> = Vec::new();
    let mut why: std::collections::BTreeMap<String, usize> = Default::default();
    let mut prefixes: Vec<String> = Vec::new();
    // (a body whose part can't be rebuilt where it was drawn is tried where it sits: the
    // better of the two for each body)
    let mut retry: Vec<(usize, String)> = Vec::new();
    for (i, (wn, _)) in bodies.iter().enumerate() {
        let Some((k, m)) = place[i] else {
            retry.push((i, "not matched to a part where it was drawn".into()));
            continue;
        };
        match &results[k] {
            Some(Ok((body_cmds, np, nh, nb))) => {
                lines[i] = format!("  {wn}: native ({np} pocket(s), {nh} hole(s){})", breaks_note(*nb));
                removed.push(wn.clone());
                let mut prefix = wn.clone();
                let mut n = 2;
                while prefixes.iter().any(|p| p.eq_ignore_ascii_case(&prefix)) {
                    prefix = format!("{wn} #{n}");
                    n += 1;
                }
                prefixes.push(prefix.clone());
                let (from, to) = (recognise::native_body_name(&parts[k].0), recognise::native_body_name(wn));
                push_prefixed(&mut cmds, body_cmds.clone(), &prefix, Some((&from, &to)));
                cmds.push(json!({"command": "solid.move", "params": {"bodies": [to.clone()], "matrix": m, "tolerance": 1e-6, "name": format!("{prefix}: placed")}}));
                moved.push((i, to));
            }
            Some(Err(e)) => retry.push((i, e.clone())),
            None => retry.push((i, "not rebuilt".into())),
        }
    }
    let isc = work.join("import.sc");
    if !retry.is_empty() {
        let sub: Vec<(String, verify::Measure)> = retry.iter().map(|(i, _)| (bodies[*i].0.clone(), verify::Measure { volume: bodies[*i].1.volume, bbox: bodies[*i].1.bbox })).collect();
        let again = rebuild_each(o, work, "w", &isc, &sub, specs)?;
        for ((i, first), r) in retry.iter().zip(again) {
            let wn = &bodies[*i].0;
            match r {
                Some(Ok((body_cmds, np, nh, nb))) => {
                    lines[*i] = format!("  {wn}: native ({np} pocket(s), {nh} hole(s){})", breaks_note(nb));
                    removed.push(wn.clone());
                    let mut prefix = wn.clone();
                    let mut n = 2;
                    while prefixes.iter().any(|p| p.eq_ignore_ascii_case(&prefix)) {
                        prefix = format!("{wn} #{n}");
                        n += 1;
                    }
                    prefixes.push(prefix.clone());
                    push_prefixed(&mut cmds, body_cmds, &prefix, None);
                    moved.push((*i, recognise::native_body_name(wn)));
                }
                r => {
                    // (a body with no part matched where it was drawn has only the reason its
                    // retry where it sits gave)
                    let first = match &r {
                        Some(Err(e)) if first == "not matched to a part where it was drawn" || first == "not rebuilt" => e,
                        _ => first,
                    };
                    lines[*i] = format!("  {wn}: imported ({first})");
                    let key = if first.starts_with("check failed") { "rebuild didn't match".to_string() } else { first.split(" (").next().unwrap_or(first).to_string() };
                    *why.entry(key).or_default() += 1;
                }
            }
        }
    }
    let lines: Vec<String> = lines.into_iter().filter(|l| !l.is_empty()).collect();
    if moved.is_empty() {
        let top = why.iter().max_by_key(|(_, n)| **n).map(|(k, _)| k.clone()).unwrap_or_default();
        return Err(format!("none of the parts could be rebuilt (mostly: {top})"));
    }
    cmds.insert(0, json!({"command": "solid.remove", "params": {"bodies": removed, "name": "Imported bodies rebuilt natively"}}));
    let script_p = work.join("final-origin.json");
    std::fs::write(&script_p, serde_json::to_vec_pretty(&json!({"commands": cmds})).unwrap()).map_err(|e| e.to_string())?;
    let sc = work.join("native.sc");
    let fj = work.join("final.measure.json");
    let r = tools::run_last(&o.sc_cli, &["run", &s(&script_p), "--in", &s(&isc), "--save", &s(&sc), "--json-out", &s(&fj), "--quiet"], work, t);
    if !(r.ok || unmeasured_only(&r)) || !sc.exists() {
        let last = r.text.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("").trim().to_string();
        return Err(format!("the moved parts could not be put into the design: {}", last.chars().take(200).collect::<String>()));
    }
    let fm = read_json(&fj).ok_or("no measurement of the finished design")?;
    let (_, n) = measure_of(&fm).ok_or("no measurement of the finished design")?;
    if n != body_count {
        return Err(format!("the finished design has {n} bodies, not {body_count}"));
    }
    // each moved body where the original was: its centre of mass and box
    let fb: std::collections::HashMap<String, verify::Measure> = bodies_of(&fm).into_iter().collect();
    let fc = centres_of(&fm);
    for (i, name) in &moved {
        let (Some(m), Some(c)) = (fb.get(name), fc.get(name)) else {
            return Err(format!("{name} isn't in the finished design"));
        };
        let w = &bodies[*i].1;
        let off_box = (0..6).map(|j| (m.bbox[j] - w.bbox[j]).abs()).fold(0.0, f64::max);
        let off_c = wc.get(&bodies[*i].0).map(|cw| d3(*c, *cw)).unwrap_or(f64::INFINITY);
        // (the box tells a part placed wrong; the centre only roughly, as a rebuild that leaves
        // a modelled thread or an edge break off has its centre a little elsewhere)
        if off_box > 0.5 || off_c > 2.0 {
            return Err(format!("{name} moved into place misses the original by {off_box:.3} mm (box), {off_c:.3} mm (centre)"));
        }
    }
    let others: Vec<String> = why.iter().map(|(k, n)| format!("{n}: {k}")).collect();
    Ok((Native { sc, rebuilt: moved.len(), total: bodies.len(), summary: others.join("; ") }, lines))
}

fn one_body(o: &Options, work: &Path, step: &Path, body: &str, orig_m: &verify::Measure, specs: &[(f64, String)]) -> Result<(Vec<Value>, usize, usize, usize), String> {
    one_of_many(o, work, step, body, orig_m, specs, None)
}

/// `one_body`, or with `design`, one body of the several that Fusion design makes.
fn one_of_many(o: &Options, work: &Path, step: &Path, body: &str, orig_m: &verify::Measure, specs: &[(f64, String)], design: Option<&crate::replay::Design>) -> Result<(Vec<Value>, usize, usize, usize), String> {
    let (cadir, tsv) = face_table(o, step, work)?;
    let orig = std::rc::Rc::new(brep::load(&cadir, &tsv)?);
    crate::replay::SHAPE.with(|x| *x.borrow_mut() = Some(orig.clone()));
    // (the replay places any text a step extrudes on the part's flat faces)
    crate::replay::PLANAR.with(|p| *p.borrow_mut() = orig.faces.iter().filter_map(|f| f.plane_normal().map(|(po, n)| crate::text::PFace { o: po, n, tris: f.tris.clone(), area: f.area })).collect());
    crate::replay::ROUNDS.with(|p| *p.borrow_mut() = orig.faces.iter().filter_map(|f| match f.surf { brep::Surf::Cyl { o, a, r } if !f.tris.is_empty() => Some((o, a, r, f.tris.clone())), _ => None }).collect());
    crate::replay::WORK.with(|w| *w.borrow_mut() = Some(work.to_path_buf()));
    SC_CLI.with(|c| *c.borrow_mut() = Some(o.sc_cli.clone()));
    crate::text::MEASURE.with(|m| m.set(Some(measure_text)));
    // (a body nothing could measure gets its box from its faces' boxes)
    let boxed;
    let orig_m = if orig_m.bbox.iter().any(|v| !v.is_finite()) {
        // (a face cadmpeg can't box, a dense spline, is boxed by the points its mesher put on it)
        let samples = read_json(&tsv.with_extension("samples.json"));
        let mut bb = [f64::INFINITY, f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY];
        for f in &orig.faces {
            let mut fb = f.bbox;
            // (a spline face's own box is its control points', which can stand well off the
            // face: a modelled thread's reaches past the part's end; its mesh points lie on it)
            if matches!(f.surf, brep::Surf::Other(_)) {
                fb = [f64::NAN; 6];
            }
            if fb.iter().any(|v| !v.is_finite()) {
                let pts = samples.as_ref().and_then(|s| s[&f.id]["points"].as_array().cloned()).unwrap_or_default();
                // (and failing those, its corners and its mesh)
                let mut pv: Vec<[f64; 3]> = pts.iter().filter_map(|p| Some([p[0].as_f64()?, p[1].as_f64()?, p[2].as_f64()?])).collect();
                if pv.is_empty() {
                    pv = f.verts.iter().copied().chain(f.tris.iter().flat_map(|t| t.iter().copied())).collect();
                }
                if pv.is_empty() {
                    return Err("a face with no box, in a body nothing could measure".into());
                }
                fb = [f64::INFINITY, f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY];
                for p in &pv {
                    for k in 0..3 {
                        fb[k] = fb[k].min(p[k]);
                        fb[k + 3] = fb[k + 3].max(p[k]);
                    }
                }
            }
            for k in 0..3 {
                bb[k] = bb[k].min(fb[k]);
                bb[k + 3] = bb[k + 3].max(fb[k + 3]);
            }
        }
        if bb.iter().any(|v| !v.is_finite()) {
            return Err("no box for a body nothing could measure".into());
        }
        boxed = verify::Measure { volume: orig_m.volume, bbox: bb };
        &boxed
    } else {
        orig_m
    };
    let _ = std::fs::write(work.join("orig.bbox.json"), serde_json::to_vec(&json!(orig_m.bbox)).unwrap());
    // Fusion's own timeline first, replayed step by step, when it can be; checked as any rebuild
    if let Some(d) = design {
        // (one body of several: each way the timeline might make it, until one checks)
        if let Some(cmds) = replay_one_of(o, work, &orig, orig_m, body, d) {
            return Ok((cmds, 0, 0, 0));
        }
    } else if let Some(cadir) = REPLAY_FROM.with(|r| r.borrow().clone()) {
        // (a text whose letters don't match in SolidCraft's font: again with its outlines drawn)
        for outlined in [false, true] {
            if outlined && !crate::replay::HAS_TEXT.with(|t| t.get()) {
                break;
            }
            crate::replay::OUTLINES.with(|x| x.set(outlined));
            let made = read_json(&cadir).ok_or_else(|| "no timeline".to_string()).and_then(|d| crate::replay::script(&d, body));
            crate::replay::OUTLINES.with(|x| x.set(false));
            match made {
                Ok(cmds) => {
                    let script = json!({"commands": cmds});
                    let _ = std::fs::write(work.join("replay.json"), serde_json::to_vec_pretty(&script).unwrap_or_default());
                    let plan = replay_allowance(&orig);
                    let mut cmds = cmds;
                    let began = std::time::Instant::now();
                    let mut made = build_check(o, work, &orig, orig_m, &plan, &script);
                    // (a step whose sketch regions Fusion doesn't name: those the part bears out)
                    let mut ways = vec![cmds.clone()];
                    // (rounding the sketches can also part what Fusion has touching: again without)
                    if made.is_err() && began.elapsed() < Duration::from_secs(60) {
                        crate::replay::OUTLINES.with(|x| x.set(outlined));
                        crate::replay::FINE.with(|x| x.set(true));
                        let fine = read_json(&cadir).and_then(|d| crate::replay::script(&d, body).ok());
                        crate::replay::FINE.with(|x| x.set(false));
                        crate::replay::OUTLINES.with(|x| x.set(false));
                        if let Some(fine) = fine.filter(|f| *f != cmds) {
                            if build_check(o, work, &orig, orig_m, &plan, &json!({"commands": fine})).is_ok() {
                                made = Ok(());
                                cmds = fine;
                            }
                        }
                    }
                    // (not for a part slow to build: it needs its time for the other way of rebuilding)
                    if made.is_err() && began.elapsed() < Duration::from_secs(60) {
                        let mut alts: Vec<Vec<Value>> = Vec::new();
                        for most in [0.97, 0.9] {
                            // (all but whole first: a slot a join would fill is only a little of it)
                            if let Some(alt) = crate::regions::choose(&cmds, &orig, most) {
                                if !alts.contains(&alt) {
                                    alts.push(alt);
                                }
                            }
                        }
                        // (and a bend beside a flat that was moved, moved along)
                        if let Some(bent) = crate::regions::bends_follow(alts.first().unwrap_or(&cmds), &orig) {
                            alts.insert(0, bent);
                        }
                        for (k, alt) in alts.into_iter().enumerate() {
                            made = build_check(o, work, &orig, orig_m, &plan, &json!({"commands": alt}));
                            if std::env::var_os("F3DCONVERT_DEBUG").is_some() {
                                let _ = std::fs::write(work.join(format!("replay.alt{k}.json")), serde_json::to_vec_pretty(&json!({"commands": alt})).unwrap_or_default());
                                eprintln!("  told by the finished part ({k}): {}", made.as_ref().err().map_or("built and checked", |e| e.as_str()));
                            }
                            cmds = alt.clone();
                            ways.insert(k, alt);
                            if made.is_ok() || began.elapsed() > Duration::from_secs(120) {
                                break;
                            }
                        }
                    }
                    if made.as_ref().is_err_and(|e| at_a_round(e)) {
                        let chosen = ways.len() > 1;
                        let t0 = std::time::Instant::now();
                        let mut seen: Vec<Vec<Value>> = ways.clone();
                        'ways: for first in ways {
                            for way in 0..4 {
                                let mended = mend_rounds(o, work, first.clone(), way);
                                if seen.contains(&mended) {
                                    continue;
                                }
                                seen.push(mended.clone());
                                made = build_check(o, work, &orig, orig_m, &plan, &json!({"commands": mended}));
                                cmds = mended;
                                if made.is_ok() {
                                    break 'ways;
                                }
                                if std::env::var_os("F3DCONVERT_DEBUG").is_some() {
                                    eprintln!("  mended ({way}): {}", made.as_ref().err().map_or("", |e| e.as_str()));
                                    let ms = t0.elapsed().as_millis();
                                    for f in ["native.json", "native.step", "native.faces.tsv"] {
                                        let _ = std::fs::copy(work.join(f), work.join(format!("mended.{ms}.{f}")));
                                    }
                                }
                                // (with nothing else to choose, one that still doesn't build won't another way)
                                if !chosen && made.as_ref().is_err_and(|e| !e.starts_with("check failed")) {
                                    break;
                                }
                                if t0.elapsed() > Duration::from_secs(120) {
                                    break 'ways;
                                }
                            }
                        }
                    }
                    match made {
                        Ok(()) => {
                            eprintln!("  {body}: Fusion's timeline replayed ({} steps){}", cmds.len(), if outlined { ", its text drawn as outlines" } else { "" });
                            return Ok((model_threads(o, work, cmds, orig_m.volume), 0, 0, 0));
                        }
                        Err(e) => {
                            if std::env::var_os("F3DCONVERT_DEBUG").is_some() {
                                eprintln!("  replay of {body}: {}", e.lines().next().unwrap_or(""));
                            }
                        }
                    }
                }
                Err(e) => {
                    if std::env::var_os("F3DCONVERT_DEBUG").is_some() {
                        eprintln!("  replay of {body}: {e}");
                    }
                    // (a body the timeline made beside another, since joined, cut away or removed)
                    if e.contains("a second body") {
                        if let Some(cmds) = read_json(&cadir).and_then(|d| replay_one_of(o, work, &orig, orig_m, body, &crate::replay::read(&d).ok()?)) {
                            return Ok((cmds, 0, 0, 0));
                        }
                    }
                }
            }
        }
    }
    // The recogniser's plans in turn: one that won't build or doesn't check gives way to the
    // next it finds (a newer way of seeing the part may find a plan SolidCraft can't build,
    // where an older one's would). The first plan's reason is the one given if none does.
    let mut first_plan_err: Option<String> = None;
    for k in 0..PLANS_TRIED {
        recognise::PLAN_SKIP.with(|c| c.set(k));
        let plan = recognise::plan(&orig, orig_m.bbox, specs, o.breaks);
        recognise::PLAN_SKIP.with(|c| c.set(0));
        let plan = match plan {
            Ok(p) => p,
            Err(e) => return Err(first_plan_err.unwrap_or(e)),
        };
        match build_plan(o, work, body, &orig, orig_m, &plan) {
            Ok(x) => {
                if k > 0 {
                    eprintln!("  {body}: rebuilt from the recogniser's plan {} (the earlier ones didn't build or check)", k + 1);
                }
                // (a size SolidCraft doesn't know has no cosmetic thread either: counted by its axis)
                let mut axes: Vec<&([f64; 3], [f64; 3], f64)> = Vec::new();
                for t in &plan.thread_radii {
                    let same = |u: &&([f64; 3], [f64; 3], f64)| (0..3).all(|i| (t.0[i] - u.0[i]).abs() < 1e-3 && (t.1[i] - u.1[i]).abs() < 0.05);
                    if !axes.iter().any(same) {
                        axes.push(t);
                    }
                }
                smoothed(plan.threads.len().max(axes.len()));
                return Ok(x);
            }
            Err(e) => {
                if first_plan_err.is_none() {
                    first_plan_err = Some(e);
                }
            }
        }
    }
    Err(first_plan_err.unwrap_or_else(|| "no plan".into()))
}

/// Fusion's modelled threads that the design being converted has as smooth (cosmetic) ones: those
/// of every body rebuilt, which may be on several threads.
static SMOOTHED: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

fn smoothed(n: usize) {
    SMOOTHED.fetch_add(n, std::sync::atomic::Ordering::SeqCst);
}

/// How much the rebuild's letters must overlap the original's (SolidCraft's font is like
/// Arial, not the same, and the place and height are read from the letters).
const TEXT_OVERLAP: f64 = 0.7;
/// The same, when the letters are as many and of the same area.
const TEXT_ASIDE: f64 = 0.4;

thread_local! {
    /// The text the replay wrote: its boxes, whose faces the check leaves out, and its volume.
    static TEXT_ALLOW: std::cell::RefCell<(Vec<[f64; 6]>, f64)> = const { std::cell::RefCell::new((Vec::new(), 0.0)) };
    /// Set when a body was kept as Fusion's first steps plus fixed imported pieces: the note.
    static PARTIAL_REPLAY: std::cell::RefCell<Option<String>> = const { std::cell::RefCell::new(None) };
    /// The design's full decode (cadmpeg), its timeline to replay, for a one-body Fusion design.
    static REPLAY_FROM: std::cell::RefCell<Option<PathBuf>> = const { std::cell::RefCell::new(None) };
}

/// One body of a design the timeline makes several of: Fusion's steps on it alone, for each way
/// the timeline might start it (the n-th body it starts, the finished solid that becomes), the
/// first that checks against the body.
fn replay_one_of(o: &Options, work: &Path, orig: &brep::Brep, orig_m: &verify::Measure, body: &str, d: &crate::replay::Design) -> Option<Vec<Value>> {
    let mut tried: Vec<Vec<Value>> = Vec::new();
    for cand in crate::replay::body_candidates(d) {
        let made = crate::replay::script_one_of(d, body, &cand);
        let cmds = match made {
            Ok(c) if !tried.contains(&c) => c,
            Ok(_) => continue,
            Err(e) => {
                if std::env::var_os("F3DCONVERT_DEBUG").is_some() {
                    eprintln!("  replay of {body} as body {} ({}): {e}", cand.0 + 1, cand.1);
                }
                continue;
            }
        };
        tried.push(cmds.clone());
        if std::env::var_os("F3DCONVERT_DEBUG").is_some() {
            let _ = std::fs::write(work.join(format!("replay-{}.json", tried.len())), serde_json::to_vec_pretty(&json!({"commands": cmds})).unwrap_or_default());
        }
        let plan = replay_allowance(orig);
        let mut cmds = cmds;
        let mut checked = build_check(o, work, orig, orig_m, &plan, &json!({"commands": cmds}));
        for _ in 0..4 {
            let Some(whole) = checked.as_ref().err().and_then(|e| crate::replay::whole_sketch(&cmds, e)) else { break };
            checked = build_check(o, work, orig, orig_m, &plan, &json!({"commands": whole}));
            cmds = whole;
        }
        // (several bodies made by one extrude, a region each: this one's regions alone)
        if checked.is_err() {
            if let Some(own) = crate::regions::only_its_own(&cmds, orig) {
                checked = build_check(o, work, orig, orig_m, &plan, &json!({"commands": own}));
                cmds = own;
            }
        }
        match checked {
            Ok(()) => {
                eprintln!("  {body}: Fusion's timeline replayed ({} steps)", cmds.len());
                return Some(model_threads(o, work, cmds, orig_m.volume));
            }
            Err(e) => {
                if std::env::var_os("F3DCONVERT_DEBUG").is_some() {
                    eprintln!("  replay of {body} as body {} ({}): {}", cand.0 + 1, cand.1, e.lines().next().unwrap_or(""));
                }
            }
        }
    }
    None
}

/// A replay that checked with its modelled threads made cosmetic, with them modelled again as
/// Fusion had them (SolidCraft's groove at the middle of Fusion's class, its face sized to the
/// thread as Fusion's is), unless cosmetic threads were asked for; as checked when SolidCraft
/// can't cut them.
fn model_threads(o: &Options, work: &Path, cmds: Vec<Value>, volume: f64) -> Vec<Value> {
    let threads = crate::replay::THREADS.with(|t| t.borrow().clone());
    if o.cosmetic_threads || threads.is_empty() {
        smoothed(threads.iter().filter(|t| !t.cosmetic).count());
        return cmds;
    }
    let mut out = cmds.clone();
    let mut n = 0;
    for c in out.iter_mut().filter(|c| c["command"] == "solid.thread") {
        let Some(th) = threads.iter().find(|t| !t.cosmetic && c["params"]["name"] == t.name.as_str()) else { continue };
        c["params"]["modeled"] = json!(true);
        if let Some(cl) = &th.class {
            c["params"]["class"] = json!(cl);
        }
        n += 1;
    }
    if n == 0 {
        return cmds;
    }
    let p = work.join("modelled.json");
    let s = |p: &Path| p.to_string_lossy().into_owned();
    let _ = std::fs::write(&p, serde_json::to_vec_pretty(&json!({"commands": out})).unwrap_or_default());
    let mj = work.join("modelled.measure.json");
    let r = tools::run(&o.sc_cli, &["run", &s(&p), "--json-out", &s(&mj), "--quiet"], work, o.timeout);
    // (with its grooves cut the part must hold what the original does: the check allowed for
    // the plain faces)
    let got = read_json(&mj).as_ref().and_then(measure_of).map(|(m, _)| m.volume);
    let grooves: f64 = threads.iter().map(|t| std::f64::consts::PI * (t.major.max(t.r).powi(2) - t.minor.powi(2)).max(0.0) * (t.t1 - t.t0)).sum();
    let off = got.filter(|_| !volume.is_nan()).map(|g| g - volume).filter(|d| d.abs() > (volume * 1e-3).max(0.02) + 0.1 * grooves);
    if let (true, Some(d)) = (r.ok, off) {
        eprintln!("  {n} thread(s) left cosmetic: cut by SolidCraft, the part is {d:.2} mm\u{b3} off the original");
        smoothed(n);
        return cmds;
    }
    if r.ok {
        eprintln!("  {n} thread(s) modelled, as in Fusion");
        out
    } else {
        eprintln!("  {n} thread(s) left cosmetic: SolidCraft couldn't cut them ({})", r.text.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("").trim().chars().take(160).collect::<String>());
        smoothed(n);
        cmds
    }
}

thread_local! {
    /// SolidCraft's command line, to measure a text in its font.
    static SC_CLI: std::cell::RefCell<Option<PathBuf>> = const { std::cell::RefCell::new(None) };
}

/// A text written flat at [0, 0] by SolidCraft: how far its letters reach left, right, down
/// and up.
fn measure_text(l: &crate::text::Line, work: &Path, i: usize) -> Result<[f64; 4], String> {
    let cli = SC_CLI.with(|c| c.borrow().clone()).ok_or("no SolidCraft to measure it")?;
    let flat = l.flat();
    let script = serde_json::json!({"commands": [
        {"command": "sketch.create", "params": {"plane": "XY", "name": "T"}},
        {"command": "sketch.text", "params": flat.params()},
        {"command": "sketch.finish", "params": {}},
        {"command": "solid.extrude", "params": {"sketch": "T", "distance": 1.0, "operation": "new", "body_name": "T", "name": "T"}}
    ]});
    let p = work.join(format!("textfit{i}.json"));
    let m = work.join(format!("textfit{i}.m.json"));
    std::fs::write(&p, serde_json::to_vec(&script).map_err(|e| e.to_string())?).map_err(|e| e.to_string())?;
    let s = |p: &Path| p.to_string_lossy().into_owned();
    let r = crate::tools::run(&cli, &["run", &s(&p), "--json-out", &s(&m), "--quiet"], work, std::time::Duration::from_secs(120));
    let font = l.font.as_deref().unwrap_or("its built-in font");
    if !r.ok {
        return Err(format!("SolidCraft can't write it in {font}"));
    }
    let v: serde_json::Value = std::fs::read(&m).ok().and_then(|b| serde_json::from_slice(&b).ok()).ok_or("SolidCraft's measurement of it can't be read")?;
    let mut r = [f64::INFINITY, f64::NEG_INFINITY, f64::INFINITY, f64::NEG_INFINITY];
    for b in v["bodies"].as_array().into_iter().flatten() {
        for (k, side, axis) in [(0, "min", 0), (1, "max", 0), (2, "min", 1), (3, "max", 1)] {
            let x = b["bbox"][side][axis].as_f64().ok_or("SolidCraft's measurement of it has no box")?;
            r[k] = if k % 2 == 0 { r[k].min(x) } else { r[k].max(x) };
        }
    }
    if !(r.iter().all(|v| v.is_finite()) && r[3] > r[2] && r[1] > r[0]) {
        return Err(format!("SolidCraft writes no letters for it in {font}"));
    }
    Ok(r)
}

/// The check's allowance for the modelled threads the replay made cosmetic: the original's faces
/// round each thread (its helix, its crests) left out, the rebuild's plain cylinder at the
/// thread's crests standing for them, and the grooves' material allowed for.
fn replay_allowance(orig: &brep::Brep) -> recognise::Plan {
    let mut plan = recognise::empty_plan();
    // (text written in SolidCraft's font: the original's letters, and the rebuild's, left out
    // within the letters' box; their volume allowed for)
    let texts = crate::replay::TEXTS.with(|t| t.borrow().clone());
    let inside = |b: &[f64; 6], bb: &[f64; 6]| (0..3).all(|k| b[k] >= bb[k] - 1e-6 && b[k + 3] <= bb[k + 3] + 1e-6);
    for t in &texts {
        for (i, f) in orig.faces.iter().enumerate() {
            if f.bbox.iter().all(|v| v.is_finite()) && inside(&f.bbox, &t.bbox) {
                plan.thread_faces.push(i);
            }
        }
    }
    TEXT_ALLOW.with(|a| *a.borrow_mut() = (texts.iter().map(|t| t.bbox).collect(), texts.iter().map(|t| t.volume).sum()));
    for th in crate::replay::THREADS.with(|t| t.borrow().clone()) {
        let len = th.t1 - th.t0;
        plan.thread_volume += std::f64::consts::PI * (th.r * th.r - th.minor * th.minor) * len * 0.5;
        // (Fusion's modelled thread sizes its face to the thread: a rod may stand out past the
        // plain face, to its major diameter, a hole drawn wide close in to its minor one; the
        // part is measured again with its thread cut)
        plan.break_volume += std::f64::consts::PI * (th.major.max(th.r).powi(2) - th.minor.powi(2)).max(0.0) * len * 0.7;
        plan.thread_radii.push((th.ax, th.o, th.r));
        for (i, f) in orig.faces.iter().enumerate() {
            let c = f.centre();
            let v = [c[0] - th.o[0], c[1] - th.o[1], c[2] - th.o[2]];
            let t = v[0] * th.ax[0] + v[1] * th.ax[1] + v[2] * th.ax[2];
            let rho = ((v[0] - t * th.ax[0]).powi(2) + (v[1] - t * th.ax[1]).powi(2) + (v[2] - t * th.ax[2]).powi(2)).sqrt();
            let round = !matches!(f.surf, brep::Surf::Plane { .. });
            if round && rho < th.r * 1.6 + 1e-6 && t > th.t0 - 2.0 * th.r && t < th.t1 + 2.0 * th.r {
                plan.thread_faces.push(i);
                continue;
            }
            // (and the flat wall the groove stops at: across the axis, along the threaded face,
            // wholly within the ring between the thread's root and its crests)
            if let brep::Surf::Plane { n, .. } = f.surf {
                let across = (n[0] * th.ax[0] + n[1] * th.ax[1] + n[2] * th.ax[2]).abs() > 0.999;
                let pitch = (th.major.max(th.r) - th.minor).max(0.1) * 4.0;
                // (anywhere along the threaded face: a thread shorter than its face stops part-way)
                let near_end = t > th.t0 - pitch && t < th.t1 + pitch;
                let in_ring = !f.verts.is_empty() && f.verts.iter().all(|p| {
                    let v = [p[0] - th.o[0], p[1] - th.o[1], p[2] - th.o[2]];
                    let t = v[0] * th.ax[0] + v[1] * th.ax[1] + v[2] * th.ax[2];
                    let rho = ((v[0] - t * th.ax[0]).powi(2) + (v[1] - t * th.ax[1]).powi(2) + (v[2] - t * th.ax[2]).powi(2)).sqrt();
                    rho > th.minor * 0.97 - 0.05 && rho < th.major.max(th.r) + 0.05
                });
                // (no bigger than that ring: an end face, a disc, has its edges on the rim too)
                let outer = th.major.max(th.r);
                let ring_area = std::f64::consts::PI * (outer * outer - (th.minor * 0.97).powi(2));
                let small = f.area <= ring_area * 1.05;
                if across && near_end && in_ring && small {
                    plan.thread_faces.push(i);
                }
            }
        }
    }
    plan
}

/// How many of the recogniser's plans a body is tried with.
const PLANS_TRIED: usize = 4;

/// Build one plan (constrained sketches first) and check it.
fn build_plan(o: &Options, work: &Path, body: &str, orig: &brep::Brep, orig_m: &verify::Measure, plan: &recognise::Plan) -> Result<(Vec<Value>, usize, usize, usize), String> {
    let (orig, plan) = (orig, plan);
    // Fully constrained sketches first; a body SolidCraft can't build that way, or whose
    // rebuild that way doesn't match, the plain way (a box, cylinder cuts, bare sketches).
    let mut first_err = String::new();
    let mut built: Option<Value> = None;
    // (constrained sketches dimensioned as a drawing would be; failing that, by Auto Constrain
    // alone; failing that, the plain way)
    for (constrained, drawing) in [(true, true), (true, false), (false, false)] {
        recognise::DRAWING_DIMS.with(|d| d.set(drawing));
        let script = recognise::script_with(plan, body, constrained);
        match build_check(o, work, orig, orig_m, plan, &script) {
            Ok(()) => {
                built = Some(script);
                break;
            }
            Err(e) => {
                if constrained {
                    let _ = std::fs::write(work.join("native.constrained-failed.txt"), e.as_bytes());
                    // (for the command line's log: which bodies lose their dimensions, and why)
                    let how = if drawing { "drawing-style" } else { "Auto Constrain" };
                    eprintln!("  {how} constrained build of {body} failed: {}", e.lines().next().unwrap_or("").chars().take(300).collect::<String>());
                    if first_err.is_empty() {
                        first_err = e;
                    }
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
    let (text_boxes, text_volume) = TEXT_ALLOW.with(|a| a.take());
    verify::compare(orig, &skip, &plan.ignored_faces, orig_m, &nb, &nm, plan.thread_volume, &plan.thread_radii, plan.break_volume + recognise::g2_volume(orig, plan), plan.break_size, &text_boxes, text_volume).map_err(|e| format!("check failed: {e}"))?;
    // (text: the rebuild's letters drawn over the original's must cover nearly the same)
    if !text_boxes.is_empty() {
        let flat = |b: &brep::Brep| -> Vec<crate::text::PFace> { b.faces.iter().filter_map(|f| f.plane_normal().map(|(po, n)| crate::text::PFace { o: po, n, tris: f.tris.clone(), area: f.area })).collect() };
        let (of, nf) = (flat(orig), flat(&nb));
        for t in crate::replay::TEXTS.with(|t| t.borrow().clone()) {
            let ov = crate::text::overlap(&of, &nf, &t);
            let words = t.lines.iter().map(|l| l.text.as_str()).collect::<Vec<_>>().join(" / ");
            if std::env::var_os("F3DCONVERT_DEBUG").is_some() {
                eprintln!("text \"{words}\": the letters overlap {:.0} %", ov * 100.0);
            }
            // (or the same letters, some a little aside)
            if ov < TEXT_OVERLAP && !(ov >= TEXT_ASIDE && crate::text::same_letters(&of, &nf, &t)) {
                return Err(format!("check failed: the text written as \"{words}\" covers {:.0} % of the original's letters", ov * 100.0));
            }
        }
    }
    Ok(())
}

/// A replay's rounds and chamfers SolidCraft refuses, put another way: an edge an earlier round's
/// chain already took (its pick now lies between that round's two edges) or that is smooth is left
/// out; a round of just the most the faces allow (a full round over a rib) is made the hair
/// smaller SolidCraft asks for; and a round that would run into a hole or a boss made since is
/// made before it, or after the next step. The check decides whether the part still matches; when
/// it doesn't, another `way` is tried: 1 to 3, the round made as cuts first, each cut otherwise.
fn mend_rounds(o: &Options, work: &Path, mut cmds: Vec<Value>, way: usize) -> Vec<Value> {
    let s = |p: &Path| p.to_string_lossy().into_owned();
    let t0 = std::time::Instant::now();
    let limit = Duration::from_secs(120);
    let sp = work.join("mend.json");
    let run = |c: &[Value]| -> Option<String> {
        if std::fs::write(&sp, serde_json::to_vec(&json!({"commands": c})).unwrap_or_default()).is_err() {
            return Some(String::new());
        }
        let r = tools::run(&o.sc_cli, &["run", &s(&sp), "--quiet"], work, limit.saturating_sub(t0.elapsed()).max(Duration::from_secs(5)));
        (!r.ok).then(|| r.text.lines().find(|l| l.contains("error")).unwrap_or("").to_string())
    };
    let is_solid = |c: &Value| c["command"].as_str().is_some_and(|x| x.starts_with("solid."));
    let is_sketch = |c: &Value| c["command"].as_str().is_some_and(|x| x.starts_with("sketch."));
    let nums = |t: &str| -> Vec<f64> { t.split(|c: char| !(c.is_ascii_digit() || c == '-' || c == '.')).filter_map(|x| x.trim_end_matches('.').parse().ok()).collect() };
    let mut err = run(&cmds);
    while let Some(e) = err {
        // ("step 15 (solid.fillet)", counted from one)
        let k = e.split("step ").nth(1).and_then(|x| x.split(' ').next()).and_then(|x| x.parse::<usize>().ok()).unwrap_or(0);
        if k == 0 || k > cmds.len() || t0.elapsed() > limit || !matches!(cmds[k - 1]["command"].as_str(), Some("solid.fillet" | "solid.chamfer")) {
            break;
        }
        let k = k - 1;
        let c = cmds[k].clone();
        let name = c["params"]["name"].as_str().unwrap_or("a round").to_string();
        let said = |how: &str| {
            if std::env::var_os("F3DCONVERT_DEBUG").is_some() {
                eprintln!("  {name}: {how}");
            }
        };
        // an edge that isn't there any more, or has nothing to round: which of the round's it is
        let gone = |e: &str, c: &Value| -> Option<Option<usize>> {
            let body_of = e.split("): ").skip(1).collect::<Vec<_>>().join("): ");
            if !["is smooth", "no edge at", "equally near"].iter().any(|w| body_of.contains(w)) {
                return None;
            }
            let at = body_of.find("edge at [").map(|i| i + 9).or(body_of.find("edge at (").map(|i| i + 9)).or(body_of.find('[').map(|i| i + 1));
            let p = at.map(|i| nums(body_of[i..].split([']', ')']).next().unwrap_or(""))).unwrap_or_default();
            let edges = c["params"]["edges"].as_array().cloned().unwrap_or_default();
            if p.len() < 3 || edges.is_empty() {
                return Some(None);
            }
            let far = |v: &Value| (0..3).map(|i| (v[i].as_f64().unwrap_or(1e9) - p[i]).powi(2)).sum::<f64>();
            Some((0..edges.len()).min_by(|a, b| far(&edges[*a]).total_cmp(&far(&edges[*b]))))
        };
        if let Some(which) = gone(&e, &c) {
            let Some(drop) = which else { break };
            let edges = c["params"]["edges"].as_array().cloned().unwrap_or_default();
            said("an edge already rounded, or with nothing to round, left out");
            if edges.len() == 1 {
                cmds.remove(k);
            } else {
                cmds[k]["params"]["edges"].as_array_mut().unwrap().remove(drop);
            }
            err = run(&cmds);
            continue;
        }
        let mut tries: Vec<(String, Vec<Value>, usize)> = Vec::new();
        let field = if c["command"] == "solid.fillet" { "radius" } else { "distance" };
        // (a round taken on from the one before it, of the same radius: rolled as one, since the
        // corner the first leaves can't take the second)
        let same = |a: &Value| a["command"] == "solid.fillet" && a["params"]["radius"] == c["params"]["radius"] && a["params"]["body"] == c["params"]["body"];
        if way == 0 && c["command"] == "solid.fillet" && k > 0 && same(&cmds[k - 1]) {
            let mut c2 = cmds[k - 1].clone();
            for e in c["params"]["edges"].as_array().into_iter().flatten() {
                let all = c2["params"]["edges"].as_array_mut().unwrap();
                if !all.contains(e) {
                    all.push(e.clone());
                }
            }
            c2["params"]["name"] = json!(format!("{} + {name}", c2["params"]["name"].as_str().unwrap_or("Round")));
            for _ in 0..6 {
                let mut v = cmds[..k - 1].to_vec();
                v.push(c2.clone());
                let Some(e2) = run(&v) else {
                    tries.push(("made as one with the round before it".into(), v, k + 1));
                    break;
                };
                let Some(Some(drop)) = gone(&e2, &c2).filter(|_| t0.elapsed() < limit) else { break };
                c2["params"]["edges"].as_array_mut().unwrap().remove(drop);
            }
        }
        if let (Some(r), Some(m)) = (c["params"][field].as_f64(), e.split(" radius of ").nth(1).or(e.split("limits the radius to ").nth(1)).and_then(|x| nums(x).first().copied())) {
            if m < r && r - m < (r * 0.002).max(0.0015) {
                let mut c2 = c.clone();
                c2["params"][field] = json!(m);
                let mut v = cmds[..k].to_vec();
                v.push(c2);
                tries.push((format!("made {m} mm, the most its faces allow"), v, k + 1));
            }
        }
        let mut j = k;
        for _ in 0..5 {
            if j == 0 {
                break;
            }
            j -= 1;
            while j > 0 && is_sketch(&cmds[j - 1]) {
                j -= 1;
            }
            if !cmds[..j].iter().any(is_solid) {
                break;
            }
            let mut v = cmds[..j].to_vec();
            v.push(c.clone());
            v.extend_from_slice(&cmds[j..k]);
            tries.push(("made before the steps it runs into".into(), v, k + 1));
        }
        if let Some(n) = cmds[k + 1..].iter().position(is_solid).map(|i| k + 2 + i) {
            let mut v = cmds[..k].to_vec();
            v.extend_from_slice(&cmds[k + 1..n]);
            v.push(c.clone());
            tries.push(("made after the next step".into(), v, n));
        }
        let mut c2 = c.clone();
        c2["params"]["tangent_chain"] = json!(false);
        let mut v = cmds[..k].to_vec();
        v.push(c2);
        tries.push(("made without following its edges on".into(), v, k + 1));
        // (last, as cuts of the round's own shape)
        if c["command"] == "solid.fillet" {
            let shape = crate::replay::SHAPE.with(|x| x.borrow().clone());
            let mut some = false;
            let mut cutters = vec![(0.3, 0.0), (0.0, 0.0), (0.3, 0.3)];
            if way > 0 {
                cutters.rotate_left(3 - way);
            }
            let before = tries.len();
            for (past, ends) in cutters {
                let Some(cuts) = shape.as_ref().and_then(|b| round_as_cuts(&c, b, past, ends)) else { break };
                some = true;
                // (the straight ones first and the turned ones after, if the order they come in won't do)
                let blocks: Vec<&[Value]> = cuts.split_inclusive(|c| c["command"].as_str().is_some_and(|x| x.starts_with("solid."))).collect();
                let turned = |b: &&[Value]| b.last().is_some_and(|c| c["command"] == "solid.revolve");
                let (last, first): (Vec<&[Value]>, Vec<&[Value]>) = blocks.iter().copied().partition(turned);
                let other: Vec<Value> = first.into_iter().chain(last).flatten().cloned().collect();
                for cuts in if other == cuts { vec![cuts] } else { vec![cuts.clone(), other] } {
                    let mut v = cmds[..k].to_vec();
                    v.extend(cuts);
                    tries.push(("made as cuts of its own shape".into(), v, k + 1));
                }
            }
            if !some {
                said("no such round on the finished part");
            }
            if way > 0 {
                tries.rotate_left(before);
            }
        }
        let mut last = String::new();
        let Some((how, v, n)) = tries.into_iter().find(|(_, v, _)| t0.elapsed() < limit && run(v).map(|e| last = e).is_none()) else {
            said(&format!("no other way built; the last: {last}"));
            break;
        };
        said(&how);
        let rest = cmds[n..].to_vec();
        cmds = v;
        cmds.extend(rest);
        err = run(&cmds);
    }
    cmds
}

/// A round SolidCraft can't roll, made as Fusion left it on the finished part: for each rounded
/// face of its radius at the picked edges (and those it runs on into), what lies between the edge
/// and the round's arc, cut away (or filled, inside a corner) along the edge or turned round its
/// axis. The arc is the face's own, from end to end: a round larger than the face beside it stops
/// at that face's far edge. `past`: how far the tool runs on past the part's faces (surfaces that
/// nearly coincide stop SolidCraft's booleans), `ends`: and past a straight round's ends. The check
/// has the last word.
fn round_as_cuts(c: &Value, b: &brep::Brep, past: f64, ends: f64) -> Option<Vec<Value>> {
    use brep::Surf;
    type V = [f64; 3];
    let dot = |a: V, b: V| a[0] * b[0] + a[1] * b[1] + a[2] * b[2];
    let add = |a: V, b: V, k: f64| [a[0] + b[0] * k, a[1] + b[1] * k, a[2] + b[2] * k];
    let sub = |a: V, b: V| [a[0] - b[0], a[1] - b[1], a[2] - b[2]];
    let cross = |a: V, b: V| [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]];
    let norm = |a: V| dot(a, a).sqrt();
    let unit = |a: V| { let n = norm(a); [a[0] / n, a[1] / n, a[2] / n] };
    let r6 = |x: f64| (x * 1e9).round() / 1e9 + 0.0;
    let v6 = |a: V| json!([r6(a[0]), r6(a[1]), r6(a[2])]);
    let r = c["params"]["radius"].as_f64()?;
    let body = c["params"]["body"].as_str()?;
    let name = c["params"]["name"].as_str().unwrap_or("Round");
    // each round: its section's frame (a middle way out of the tube, and the way square to it),
    // and the arc's two ends as angles from the middle way
    struct Sec {
        x: V,
        y: V,
        a0: f64,
        a1: f64,
        pts: Vec<V>,
    }
    let sec = |i: usize| -> Option<Sec> {
        let f = &b.faces[i];
        // (the mesh is rounded to a thousandth or so: its points at the face's corners are the corners)
        let close = |p: &V| f.verts.iter().copied().map(|v| (norm(sub(v, *p)), v)).filter(|x| x.0 < 2e-3).min_by(|x, y| x.0.total_cmp(&y.0)).map_or(*p, |x| x.1);
        let pts: Vec<V> = f.tris.iter().flatten().map(close).chain(f.verts.iter().copied()).collect();
        if pts.len() < 3 {
            return None;
        }
        // (a point as across and along: on a ring, out from its axis less its radius, and along it)
        let (x, y, flat): (V, V, Vec<[f64; 2]>) = match f.surf {
            Surf::Cyl { o, a, r: x } if (x - r).abs() < 2e-3 => {
                let w = pts.iter().fold([0.0; 3], |s, p| { let v = sub(*p, o); add(s, add(v, a, -dot(v, a)), 1.0) });
                if norm(w) < 1e-9 { return None; }
                let x = unit(w);
                let y = cross(a, x);
                (x, y, pts.iter().map(|p| { let v = sub(*p, o); [dot(v, x), dot(v, y)] }).collect())
            }
            Surf::Torus { c, a, major, minor } if (minor - r).abs() < 2e-3 => {
                let h = if a[0].abs() < 0.9 { [1.0, 0.0, 0.0] } else { [0.0, 1.0, 0.0] };
                (unit(sub(h, a.map(|k| k * dot(h, a)))), a, pts.iter().map(|p| { let v = sub(*p, c); let t = dot(v, a); [norm(add(v, a, -t)) - major, t] }).collect())
            }
            _ => return None,
        };
        let m = flat.iter().fold([0.0; 2], |s, q| [s[0] + q[0], s[1] + q[1]]);
        let mid = m[1].atan2(m[0]);
        let turn = |q: &[f64; 2]| (q[1].atan2(q[0]) - mid + 3.0 * std::f64::consts::PI).rem_euclid(2.0 * std::f64::consts::PI) - std::f64::consts::PI;
        let (a0, a1) = flat.iter().map(turn).fold((f64::INFINITY, f64::NEG_INFINITY), |z, t| (z.0.min(t), z.1.max(t)));
        (a1 - a0 > 0.05 && a1 - a0 < 3.0).then_some(Sec { x, y, a0: a0 + mid, a1: a1 + mid, pts })
    };
    // a point in a round's section
    let at = |i: usize, z: &Sec, p: V| -> [f64; 2] {
        match b.faces[i].surf {
            Surf::Torus { c, a, major, .. } => { let v = sub(p, c); let t = dot(v, a); [norm(add(v, a, -t)) - major, t] }
            Surf::Cyl { o, .. } => { let v = sub(p, o); [dot(v, z.x), dot(v, z.y)] }
            _ => [0.0; 2],
        }
    };
    let secs: Vec<Option<Sec>> = (0..b.faces.len()).map(sec).collect();
    let mut faces: Vec<(usize, Option<[f64; 2]>)> = Vec::new();
    for e in c["params"]["edges"].as_array()? {
        let p = [e[0].as_f64()?, e[1].as_f64()?, e[2].as_f64()?];
        let hit = (0..b.faces.len()).filter_map(|i| {
            let z = secs[i].as_ref()?;
            let bb = b.faces[i].bbox;
            if !(0..3).all(|k| p[k] > bb[k] - r - 0.01 && p[k] < bb[k + 3] + r + 0.01) {
                return None;
            }
            let q = at(i, z, p);
            let d = q[0].hypot(q[1]);
            let t = (q[1].atan2(q[0]) - (z.a0 + z.a1) / 2.0 + 3.0 * std::f64::consts::PI).rem_euclid(2.0 * std::f64::consts::PI) - std::f64::consts::PI;
            (d > r * 1.005 && d < r * 3.0 && t.abs() < (z.a1 - z.a0) / 2.0).then_some((d, i, q))
        }).min_by(|x, y| x.0.total_cmp(&y.0));
        let (_, i, q) = hit?;
        if !faces.iter().any(|f| f.0 == i) {
            faces.push((i, Some(q)));
        }
    }
    let mut k = 0;
    while k < faces.len() {
        let i = faces[k].0;
        for &j in &b.faces[i].neighbours {
            if secs[j].is_some() && b.faces[j].reversed == b.faces[i].reversed && !faces.iter().any(|f| f.0 == j) {
                faces.push((j, None));
            }
        }
        k += 1;
    }
    // (one round stored as several faces along a line, parted by a hole or a slot made since: one)
    let same_line = |i: usize, j: usize| match (&b.faces[i].surf, &b.faces[j].surf) {
        (Surf::Cyl { o, a, .. }, Surf::Cyl { o: o2, a: a2, .. }) => {
            let v = sub(*o2, *o);
            secs[j].is_some() && b.faces[i].reversed == b.faces[j].reversed && dot(*a, *a2).abs() > 1.0 - 1e-6 && norm(add(v, *a, -dot(v, *a))) < 0.01
                && secs[i].as_ref().zip(secs[j].as_ref()).is_some_and(|(y, z)| dot(y.x, z.x) > 0.5)
        }
        _ => false,
    };
    let mut lone: Vec<(usize, Option<[f64; 2]>)> = Vec::new();
    for f in &faces {
        if !lone.iter().any(|g| same_line(g.0, f.0)) {
            lone.push(*f);
        }
    }
    let faces = lone;
    let mut out: Vec<Value> = Vec::new();
    for (n, &(i, q)) in faces.iter().enumerate() {
        let f = &b.faces[i];
        let z = secs[i].as_ref()?;
        let on = |t: f64, d: f64| [d * t.cos(), d * t.sin()];
        let am = (z.a0 + z.a1) / 2.0;
        let (p0, pm, p1) = (on(z.a0, r), on(am, r), on(z.a1, r));
        // (a face it runs on into has no pick: its edge is where the round's two tangents meet)
        let q = q.unwrap_or_else(|| on(am, r / ((z.a1 - z.a0) / 2.0).cos()));
        let nm = if faces.len() == 1 { name.to_string() } else { format!("{name} {}", n + 1) };
        let op = if f.reversed { "join" } else { "cut" };
        // (out past each side, leaning a little toward the edge)
        let lean = |p: [f64; 2]| {
            let (ux, uy) = (q[0] - p[0], q[1] - p[1]);
            let l = ux.hypot(uy).max(1e-9);
            let (ux, uy) = (ux / l, uy / l);
            let (mut nx, mut ny) = (-uy, ux);
            if nx * p[0] + ny * p[1] < 0.0 {
                (nx, ny) = (-nx, -ny);
            }
            [p[0] + (nx + 0.3 * ux) * past, p[1] + (ny + 0.3 * uy) * past]
        };
        let mut lp: Vec<[f64; 2]> = vec![p1];
        if past > 0.0 {
            let l = q[0].hypot(q[1]);
            lp.extend([lean(p1), [q[0] * (1.0 + 1.5 * past / l), q[1] * (1.0 + 1.5 * past / l)], lean(p0)]);
        } else {
            lp.push(q);
        }
        lp.push(p0);
        let (org, x, y, step) = match f.surf {
            Surf::Cyl { o, a, .. } => {
                let line = (0..b.faces.len()).filter(|&j| j == i || same_line(i, j)).filter_map(|j| secs[j].as_ref()).flat_map(|z| z.pts.iter());
                let (t0, t1) = line.map(|p| dot(sub(*p, o), a)).fold((f64::INFINITY, f64::NEG_INFINITY), |z, t| (z.0.min(t), z.1.max(t)));
                (add(o, a, t0 - ends), z.x, z.y, json!({"command": "solid.extrude", "params": {"direction": "positive", "distance": r6(t1 - t0 + 2.0 * ends), "operation": op, "targets": [body], "sketch": format!("{nm} profile"), "name": nm}}))
            }
            Surf::Torus { c, a, major, .. } => {
                // (not past the axis)
                for q in lp.iter_mut() {
                    q[0] = q[0].max(-major);
                }
                // (how far round it goes: all but the widest gap between its points)
                let w = cross(a, z.x);
                let tau = 2.0 * std::f64::consts::PI;
                let mut an: Vec<f64> = z.pts.iter().map(|p| { let v = sub(*p, c); dot(v, w).atan2(dot(v, z.x)).rem_euclid(tau) }).collect();
                an.sort_by(|x, y| x.total_cmp(y));
                let (gap, k) = (0..an.len()).map(|k| if k + 1 < an.len() { (an[k + 1] - an[k], k + 1) } else { (an[0] + tau - an[k], 0) }).max_by(|x, y| x.0.total_cmp(&y.0))?;
                // (from its far end: SolidCraft turns a profile the way its sketch faces, whichever way
                // the axis points, and this one faces back)
                let (t, turn) = if gap > 0.6 { (an[k] + tau - gap, (tau - gap).to_degrees()) } else { (0.0, 360.0) };
                let u = add(z.x.map(|k| k * t.cos()), w, t.sin());
                (add(c, u, major), u, a, json!({"command": "solid.revolve", "params": {"axis": {"origin": v6(c), "dir": v6(a)}, "angle": r6(turn), "operation": op, "targets": [body], "sketch": format!("{nm} profile"), "name": nm}}))
            }
            _ => return None,
        };
        let j2 = |q: [f64; 2]| json!([r6(q[0]), r6(q[1])]);
        out.push(json!({"command": "sketch.create", "params": {"name": format!("{nm} profile"), "plane": {"origin": v6(org), "x_dir": v6(x), "y_dir": v6(y)}}}));
        for w in lp.windows(2) {
            out.push(json!({"command": "sketch.line", "params": {"points": [j2(w[0]), j2(w[1])]}}));
        }
        out.push(json!({"command": "sketch.arc.three_point", "params": {"start": j2(p0), "through": j2(pm), "end": j2(p1)}}));
        out.push(json!({"command": "sketch.finish", "params": {}}));
        out.push(step);
    }
    (!out.is_empty() && out.len() < 600).then_some(out)
}

/// Whether a build stopped at a round or a chamfer.
fn at_a_round(e: &str) -> bool {
    e.contains("(solid.fillet)") || e.contains("(solid.chamfer)")
}

pub struct Native {
    pub sc: PathBuf,
    pub rebuilt: usize,
    pub total: usize,
    pub summary: String,
}

/// The design with each body cadmpeg left unnamed ("cadmpeg_model", "cadmpeg_model (2)", ...)
/// renamed after the component Fusion shows for the design, or the file (`src`) where Fusion
/// keeps no name for it ("(Unsaved)"); None when it can't be.
fn fusion_body_names(o: &Options, work: &Path, sc: &Path, src: &Path) -> Option<(PathBuf, String)> {
    let s = |p: &Path| p.to_string_lossy().into_owned();
    let full = read_json(&work.join("full.cadir.json"))?;
    let name = crate::replay::design_name(&full, &src.file_stem()?.to_string_lossy())?;
    let mj = work.join("names.measure.json");
    let r = tools::run(&o.sc_cli, &["eval", &s(sc), "--json-out", &s(&mj), "--quiet", "--allow-errors"], work, o.timeout);
    if !(r.ok || unmeasured_only(&r)) {
        return None;
    }
    let v = read_json(&mj)?;
    let m = if v.get("bodies").is_some() { &v } else { &v["measure"] };
    let unnamed: Vec<String> = m["bodies"].as_array()?.iter().filter_map(|b| b["name"].as_str()).filter(|n| *n == "cadmpeg_model" || n.starts_with("cadmpeg_model (")).map(String::from).collect();
    if unnamed.is_empty() {
        return None;
    }
    let script = work.join("names.json");
    std::fs::write(&script, serde_json::to_vec(&json!({"commands": [{"command": "body.rename", "params": {"bodies": unnamed, "name": name}}]})).ok()?).ok()?;
    let out = work.join("named-bodies.sc");
    let r = tools::run(&o.sc_cli, &["run", &s(&script), "--in", &s(sc), "--save", &s(&out), "--quiet", "--allow-errors"], work, o.timeout);
    ((r.ok || unmeasured_only(&r)) && out.exists()).then_some((out, name))
}

/// A design's components as SolidCraft lists them: its bodies, and the placements in it as
/// (occurrence id, its name, the component placed).
struct Tree(std::collections::HashMap<u64, (String, Vec<String>, Vec<(u64, String, u64)>)>);

/// One placement in the tree: its occurrence ids and their names from the design down.
struct Place {
    ids: Vec<u64>,
    names: Vec<String>,
    component: u64,
}

impl Tree {
    fn of(list: &Value) -> Option<Tree> {
        let all = list["components"].as_array()?;
        // (a component's `occurrences` are where it is placed; `children`, what is placed in it)
        let mut placed: std::collections::HashMap<u64, (String, u64)> = Default::default();
        for c in all {
            for o in c["occurrences"].as_array().into_iter().flatten() {
                placed.insert(o["id"].as_u64()?, (o["name"].as_str()?.to_string(), c["id"].as_u64()?));
            }
        }
        let mut out = std::collections::HashMap::new();
        for c in all {
            let bodies = c["bodies"].as_array()?.iter().filter_map(|b| b.as_str().map(String::from)).collect();
            let children = c["children"].as_array()?.iter().filter_map(|i| i.as_u64()).filter_map(|i| placed.get(&i).map(|(n, k)| (i, n.clone(), *k))).collect();
            out.insert(c["id"].as_u64()?, (c["name"].as_str().unwrap_or("").to_string(), bodies, children));
        }
        Some(Tree(out))
    }

    /// Every placement, each before those inside it.
    fn places(&self) -> Vec<Place> {
        fn walk(t: &Tree, at: Place, out: &mut Vec<Place>) {
            if at.ids.len() > 64 || out.len() > 100_000 {
                return;
            }
            let children = t.0.get(&at.component).map(|c| c.2.clone()).unwrap_or_default();
            let (ids, names) = (at.ids.clone(), at.names.clone());
            out.push(at);
            for (i, n, k) in children {
                let with = |v: &[u64]| v.iter().copied().chain([i]).collect();
                walk(t, Place { ids: with(&ids), names: names.iter().cloned().chain([n]).collect(), component: k }, out);
            }
        }
        let mut out = Vec::new();
        walk(self, Place { ids: vec![], names: vec![], component: 0 }, &mut out);
        out
    }
}

/// Which of `names` (a placement's, from the design down) the rules hide: the longest chain
/// that ends it decides, and what holds it hides it too. The number of names down to the
/// innermost hidden one; None when it shows.
fn hidden_at(names: &[String], rules: &[(Vec<String>, bool)]) -> Option<usize> {
    (1..=names.len()).rev().find(|&n| rules.iter().filter(|(c, _)| names[..n].ends_with(c)).max_by_key(|(c, _)| c.len()).is_some_and(|(_, shown)| !shown))
}

/// The names a STEP file gives its placements, by their ids in it.
fn placement_names(step: &Path) -> std::collections::HashMap<String, String> {
    use std::io::BufRead;
    let mut out = std::collections::HashMap::new();
    let Ok(f) = std::fs::File::open(step) else { return out };
    for l in std::io::BufReader::new(f).lines().map_while(Result::ok) {
        let Some((_, rest)) = l.split_once("NEXT_ASSEMBLY_USAGE_OCCURRENCE('") else { continue };
        let mut p = rest.split("','");
        if let (Some(id), Some(name)) = (p.next(), p.next()) {
            out.insert(id.replace("''", "'"), name.replace("''", "'"));
        }
    }
    out
}

/// The components Fusion hides hidden in the finished design too: SolidCraft's import shows
/// everything a STEP holds. A component's own bodies hide with it; a rebuilt one, which sits at
/// the design's top level, goes in a folder there named after the component, and the folder is
/// hidden, so one click on it shows them all again. Returns the design with them hidden and
/// how many bodies that is; None when the source hides nothing (or it couldn't be done, logged).
fn hide_as_drawn(o: &Options, work: &Path, sc: &Path, step: &Path, log: &dyn Fn(String)) -> Option<(PathBuf, usize)> {
    let rules = cad::placements_shown();
    if rules.is_empty() {
        return None;
    }
    let named = placement_names(step);
    // (a component with no bodies isn't in the STEP)
    let rules: Vec<(Vec<String>, bool)> = rules.into_iter().filter_map(|(c, shown)| Some((c.iter().map(|i| named.get(i).cloned()).collect::<Option<Vec<_>>>()?, shown))).collect();
    match hide_parts(o, work, sc, &rules) {
        Ok(None) => None,
        Ok(Some((out, n))) => {
            log(format!("  {n} bod{} hidden, as in the source design", if n == 1 { "y" } else { "ies" }));
            Some((out, n))
        }
        Err(e) => {
            log(format!("  warning: the parts hidden in the source design are shown ({e})"));
            None
        }
    }
}

fn hide_parts(o: &Options, work: &Path, sc: &Path, rules: &[(Vec<String>, bool)]) -> Result<Option<(PathBuf, usize)>, String> {
    let s = |p: &Path| p.to_string_lossy().into_owned();
    // a script's steps run on a design: their results
    let run = |script: &str, cmds: Value, on: &Path, save: Option<&Path>| -> Result<Vec<Value>, String> {
        let (f, res) = (work.join(format!("{script}.json")), work.join(format!("{script}.results.json")));
        std::fs::write(&f, serde_json::to_vec(&json!({"commands": cmds})).unwrap()).map_err(|e| e.to_string())?;
        let (fs, ons, rs, svs) = (s(&f), s(on), s(&res), save.map(s));
        let mut args = vec!["run", &fs, "--in", &ons, "--results", "--json-out", &rs, "--quiet", "--allow-errors"];
        if let Some(sv) = &svs {
            args.extend(["--save", sv]);
        }
        let r = tools::run(&o.sc_cli, &args, work, o.timeout);
        let done = read_json(&res).and_then(|v| v.as_array().or_else(|| v["results"].as_array()).cloned()).filter(|a| a.len() == cmds.as_array().map_or(0, |c| c.len()));
        match done {
            Some(a) if save.is_none_or(|p| p.exists()) => Ok(a),
            _ => Err(r.text.lines().rev().find(|l| l.contains("error")).unwrap_or("SolidCraft gave no answer").trim().chars().take(200).collect()),
        }
    };
    let list = || json!([{"command": "component.list", "params": {"compact": true, "bodies": true}}]);
    let import = work.join("import.sc");
    let (now, before) = std::thread::scope(|sp| {
        let b = sp.spawn(|| import.exists().then(|| run("hide-import", list(), &import, None)));
        (run("hide-list", list(), sc, None), b.join().ok().flatten())
    });
    let now = Tree::of(&now?[0]).ok_or("its components couldn't be read")?;
    let places = now.places();
    let paths: Vec<&Vec<u64>> = places.iter().filter(|p| hidden_at(&p.names, rules) == Some(p.names.len()) && !p.names.is_empty()).map(|p| &p.ids).collect();
    let mut n: usize = places.iter().filter(|p| hidden_at(&p.names, rules).is_some()).map(|p| now.0.get(&p.component).map_or(0, |c| c.1.len())).sum();
    // the rebuilt bodies, by the component each was in: (its placement, its name, the bodies)
    let mut folders: Vec<(Vec<String>, String, Vec<String>)> = Vec::new();
    if let Some(before) = before {
        let before = Tree::of(&before?[0]).ok_or("the import's components couldn't be read")?;
        let mut top: std::collections::HashSet<&String> = now.0.get(&0).map(|c| c.1.iter().collect()).unwrap_or_default();
        let mut seen = std::collections::HashSet::new();
        let places = before.places();
        for p in &places {
            // (a component's bodies have their own names in its first placement; in the others
            // the placement's path follows the name)
            let first = seen.insert(p.component);
            let Some(k) = hidden_at(&p.names, rules) else { continue };
            for b in before.0.get(&p.component).map(|c| c.1.as_slice()).unwrap_or_default() {
                let was = if first { b.clone() } else { format!("{b} ({})", p.names.join("/")) };
                let Some(body) = top.take(&recognise::native_body_name(&was)) else { continue };
                let at = &p.names[..k];
                let i = folders.iter().position(|f| f.0 == at).unwrap_or_else(|| {
                    let c = places.iter().find(|q| q.names == at).and_then(|q| before.0.get(&q.component)).map(|c| c.0.chars().take(128).collect::<String>());
                    folders.push((at.to_vec(), c.filter(|c| !c.trim().is_empty()).unwrap_or_else(|| "Hidden".into()), Vec::new()));
                    folders.len() - 1
                });
                folders[i].2.push(body.clone());
                n += 1;
            }
        }
    }
    if n == 0 && paths.is_empty() {
        return Ok(None);
    }
    let mut cmds: Vec<Value> = Vec::new();
    if !paths.is_empty() {
        cmds.push(json!({"command": "browser.visibility", "params": {"visible": false, "paths": paths}}));
    }
    cmds.extend(folders.iter().map(|(_, name, bodies)| json!({"command": "browser.group", "params": {"folder": "bodies", "component": 0, "name": name, "items": bodies}})));
    let mut out = work.join("hidden.sc");
    let made = run("hide", json!(cmds), sc, Some(&out))?;
    if !folders.is_empty() {
        let eyes: Vec<String> = made.iter().filter_map(|r| r["group"].as_u64()).map(|g| format!("c0/g{g}")).collect();
        if eyes.len() != folders.len() {
            return Err("the folders for them couldn't be made".into());
        }
        let last = work.join("hidden-folders.sc");
        run("hide-folders", json!([{"command": "browser.visibility", "params": {"visible": false, "tree_folders": eyes}}]), &out, Some(&last))?;
        out = last;
    }
    Ok(Some((out, n)))
}

/// A two-body design whose timeline ends by mirroring one body as the other (a casting pattern's
/// two halves): either half rebuilt (Fusion's timeline up to the mirror, the recogniser, or the
/// partial replay), the mirror added, the mirrored body checked against the other half.
#[allow(clippy::too_many_arguments)]
fn halves(o: &Options, work: &Path, isc: &Path, bodies: &[(String, verify::Measure)], specs: &[(f64, String)], full: &Path, plane: ([f64; 3], [f64; 3]), log: &dyn Fn(String)) -> Result<Native, String> {
    let s = |p: &Path| p.to_string_lossy().into_owned();
    let t = o.timeout;
    let exports: Vec<Value> = (0..2).map(|i| export_placed(&work.join(format!("h{i}")).join("orig.step"), &bodies[i].0)).collect();
    for i in 0..2 {
        let _ = std::fs::create_dir_all(work.join(format!("h{i}")));
    }
    let ex = work.join("export-h.json");
    std::fs::write(&ex, serde_json::to_vec(&json!({"commands": exports})).unwrap()).map_err(|e| e.to_string())?;
    let r = tools::run(&o.sc_cli, &["run", &s(&ex), "--in", &s(isc), "--quiet"], work, t);
    if !(r.ok || unmeasured_only(&r)) {
        return Err("SolidCraft could not export the halves".into());
    }
    let mut why = String::new();
    for i in 0..2 {
        let (me, other) = (&bodies[i], &bodies[1 - i]);
        let dir = work.join(format!("h{i}"));
        let step = dir.join("orig.step");
        if !step.exists() {
            continue;
        }
        REPLAY_FROM.with(|r| *r.borrow_mut() = Some(full.to_path_buf()));
        crate::replay::HALF_ONLY.with(|h| h.set(true));
        let mut note: Option<String> = None;
        let made = match one_body(o, &dir, &step, &me.0, &me.1, specs) {
            Ok((cmds, ..)) => Ok(cmds),
            Err(e) => match partial_replay(o, &dir.join("partial"), &step, &me.0, &me.1, full) {
                Ok((cmds, n, stop, driving)) => {
                    let rest = if driving { "the rest of the shape imported as fixed pieces" } else { "kept for reference: the shape itself imported after them" };
                    note = Some(format!("one of a mirrored pair: Fusion's first {n} step(s) of {} kept as features, {rest} (the replay stopped at {stop}); {}, its mirror image, left out", me.0, other.0));
                    Ok(cmds)
                }
                Err(pe) => {
                    if std::env::var_os("F3DCONVERT_DEBUG").is_some() {
                        eprintln!("  half {}: partial replay: {pe}", me.0);
                    }
                    Err(e)
                }
            },
        };
        crate::replay::HALF_ONLY.with(|h| h.set(false));
        REPLAY_FROM.with(|r| *r.borrow_mut() = None);
        let cmds = match made {
            Ok(c) => c,
            Err(e) => {
                why = e;
                continue;
            }
        };
        // (the other half is only its mirror image, kept in Fusion to print or cut the pair: the
        // design is the one half; the mirror is made here only to check that it is that)
        let mut checked = cmds.clone();
        checked.push(json!({"command": "solid.mirror", "params": {"bodies": [me.0.clone()], "plane": {"origin": plane.0, "normal": plane.1}, "body_name": other.0.clone(), "name": "Mirror (other half)"}}));
        let check_p = work.join("mirror-check.json");
        std::fs::write(&check_p, serde_json::to_vec_pretty(&json!({"commands": checked})).unwrap()).map_err(|e| e.to_string())?;
        let fj = work.join("mirror-check.measure.json");
        let r = tools::run(&o.sc_cli, &["run", &s(&check_p), "--json-out", &s(&fj), "--quiet", "--allow-errors"], work, t);
        if !(r.ok || unmeasured_only(&r)) {
            why = "SolidCraft could not mirror the half".into();
            continue;
        }
        // (the mirrored half against the other half as Fusion has it)
        let v = read_json(&fj).unwrap_or(Value::Null);
        let m = if v.get("bodies").is_some() { &v } else { &v["measure"] };
        let bs = m["bodies"].as_array().cloned().unwrap_or_default();
        if bs.len() != 2 {
            why = format!("the half and its mirror came out as {} bodies", bs.len());
            continue;
        }
        let Some(mb) = bs.iter().find(|b| b["name"] == other.0.as_str()) else {
            why = "the mirrored half has another name".into();
            continue;
        };
        let ov = other.1.volume;
        let mv = mb["volume_mm3"].as_f64().filter(|v| v.abs() > 1e-9).unwrap_or(f64::NAN);
        let vol_ok = ov.is_nan() || (mv - ov).abs() <= 1e-3 * ov.abs().max(1.0);
        let bb = |k: &str| mb["bbox"][k].as_array().map(|a| a.iter().filter_map(|x| x.as_f64()).collect::<Vec<_>>()).unwrap_or_default();
        let (lo, hi) = (bb("min"), bb("max"));
        let ob = other.1.bbox;
        let tol = 1e-3 * (0..3).map(|k| ob[k + 3] - ob[k]).fold(0.0, f64::max).max(1.0);
        let box_ok = lo.len() == 3 && hi.len() == 3 && (0..3).all(|k| !ob[k].is_finite() || ((lo[k] - ob[k]).abs() <= tol && (hi[k] - ob[k + 3]).abs() <= tol));
        if !(vol_ok && box_ok) {
            why = format!("the mirrored half isn't the other half (volume {mv:.3} against {ov:.3} mm3)");
            continue;
        }
        let script_p = work.join("final.json");
        std::fs::write(&script_p, serde_json::to_vec_pretty(&json!({"commands": cmds})).unwrap()).map_err(|e| e.to_string())?;
        let sc = work.join("native.sc");
        let r = tools::run_last(&o.sc_cli, &["run", &s(&script_p), "--save", &s(&sc), "--quiet", "--allow-errors"], work, t);
        if !(r.ok || unmeasured_only(&r)) || !sc.exists() {
            why = "SolidCraft could not save the half".into();
            continue;
        }
        let summary = format!("one of a mirrored pair: {} rebuilt as SolidCraft features and checked; {}, its mirror image, left out", me.0, other.0);
        match note {
            Some(n) => {
                log(format!("  {}: {n}", me.0));
                PARTIAL_REPLAY.with(|p| *p.borrow_mut() = Some(n));
            }
            None => log(format!("  {summary}")),
        }
        return Ok(Native { sc, rebuilt: 1, total: 1, summary });
    }
    Err(if why.is_empty() { "neither half could be rebuilt".into() } else { why })
}

/// A design split across a plane into two pattern halves kept as bodies (only one is printed; the
/// other half is the first's counterpart): the half Fusion shows (`keep`: its finished id and
/// box), rebuilt from the timeline up to the split, the split keeping that half, and the steps
/// on it after, checked against it; the other half left out, but only when it's the same size.
#[allow(clippy::too_many_arguments)]
fn split_halves(o: &Options, work: &Path, isc: &Path, bodies: &[(String, verify::Measure)], specs: &[(f64, String)], full: &Path, keep: (String, [f64; 6]), log: &dyn Fn(String)) -> Result<Native, String> {
    let s = |p: &Path| p.to_string_lossy().into_owned();
    let t = o.timeout;
    // (which of the two is that half: the one whose box is the kept half's)
    let gap = |b: &verify::Measure| (0..6).map(|k| (b.bbox[k] - keep.1[k]).abs()).fold(0.0, f64::max);
    let i = if gap(&bodies[0].1) <= gap(&bodies[1].1) { 0 } else { 1 };
    let (me, other) = (&bodies[i], &bodies[1 - i]);
    // (only a true counterpart may be left out: a box split from its lid, or halves with pins in
    // one and holes in the other, are two different pieces, and both are wanted)
    if (me.1.volume - other.1.volume).abs() > 1e-3 * me.1.volume.abs().max(other.1.volume.abs()) {
        return Err(format!("the pieces differ ({:.1} and {:.1} mm3): both are kept", me.1.volume, other.1.volume));
    }
    let dir = work.join("split-half");
    let _ = std::fs::create_dir_all(&dir);
    let step = dir.join("orig.step");
    let ex = work.join("export-split.json");
    std::fs::write(&ex, serde_json::to_vec(&json!({"commands": [export_placed(&step, &me.0)]})).unwrap()).map_err(|e| e.to_string())?;
    let r = tools::run(&o.sc_cli, &["run", &s(&ex), "--in", &s(isc), "--quiet"], work, t);
    if !(r.ok || unmeasured_only(&r)) || !step.exists() {
        return Err("SolidCraft could not export the half".into());
    }
    REPLAY_FROM.with(|r| *r.borrow_mut() = Some(full.to_path_buf()));
    crate::replay::SPLIT_KEEP.with(|k| *k.borrow_mut() = Some(keep.0.clone()));
    let made = one_body(o, &dir, &step, &me.0, &me.1, specs);
    crate::replay::SPLIT_KEEP.with(|k| *k.borrow_mut() = None);
    REPLAY_FROM.with(|r| *r.borrow_mut() = None);
    let (cmds, ..) = made?;
    let script_p = work.join("final.json");
    std::fs::write(&script_p, serde_json::to_vec_pretty(&json!({"commands": cmds})).unwrap()).map_err(|e| e.to_string())?;
    let sc = work.join("native.sc");
    let r = tools::run_last(&o.sc_cli, &["run", &s(&script_p), "--save", &s(&sc), "--quiet", "--allow-errors"], work, t);
    if !(r.ok || unmeasured_only(&r)) || !sc.exists() {
        return Err("SolidCraft could not save the half".into());
    }
    let summary = format!("one of a pair of pattern halves: {} rebuilt as SolidCraft features and checked; {}, the other half, left out", me.0, other.0);
    log(format!("  {summary}"));
    Ok(Native { sc, rebuilt: 1, total: 1, summary })
}

/// A body Fusion's timeline can't be replayed to the end for: its steps as far as they go, as
/// SolidCraft features, then what the rest of the timeline cut away and added, as fixed pieces
/// imported from STEP (the original less the start, the start less the original), cut from and
/// joined to it. A change to those first steps' sizes carries through; the pieces stay as they
/// are. Checked against the original as any rebuild. Gives the commands, how many solid steps
/// were kept and where the replay stopped.
fn partial_replay(o: &Options, work: &Path, step: &Path, body: &str, orig_m: &verify::Measure, cadir: &Path) -> Result<(Vec<Value>, usize, String, bool), String> {
    let d = read_json(cadir).ok_or("no timeline")?;
    let (pre, n, stop) = crate::replay::script_upto(&d, body)?;
    let why = stop.unwrap_or_else(|| "the check".into());
    let got = partial_from(o, work, step, body, orig_m, pre.clone(), n, why);
    // (steps that need a second body beside the first, or a loft: those before it alone, when all
    // of them can't be used, or only for reference and those before it do shape the part)
    let second = format!("{body} (");
    let Some(mut k) = pre.iter().position(|c| c["params"]["body_name"].as_str().is_some_and(|b| b.starts_with(&second)) || c["command"] == "solid.loft").filter(|_| !matches!(got, Ok((.., true)))) else {
        return got;
    };
    let what = if pre[k]["command"] == "solid.loft" { "the steps after it can't shape the part yet" } else { "a second body" };
    let why = format!("{}: {what}", pre[k]["params"]["name"].as_str().unwrap_or("a step"));
    while k > 0 && pre[k - 1]["command"].as_str().is_some_and(|x| x.starts_with("sketch.")) {
        k -= 1;
    }
    let first = pre[..k].to_vec();
    let made = first.iter().filter(|c| matches!(c["command"].as_str(), Some("solid.extrude" | "solid.revolve" | "solid.loft" | "solid.sweep"))).count();
    if made == 0 {
        return got;
    }
    match partial_from(o, work, step, body, orig_m, first, made.min(n), why) {
        Ok(p) if p.3 || got.is_err() => Ok(p),
        _ => got,
    }
}

/// `partial_replay` with the first `n` steps given, which stop because of `why`.
#[allow(clippy::too_many_arguments)]
fn partial_from(o: &Options, work: &Path, step: &Path, body: &str, orig_m: &verify::Measure, pre: Vec<Value>, n: usize, why: String) -> Result<(Vec<Value>, usize, String, bool), String> {
    let s = |p: &Path| p.to_string_lossy().replace('\\', "/");
    let t = o.timeout;
    let _ = std::fs::create_dir_all(work);
    let (fc, tsv) = face_table(o, step, work)?;
    let orig = brep::load(&fc, &tsv)?;
    let ins = |p: &Path, name: &str| json!({"command": "file.insert_step", "params": {"path": s(p), "link": false, "flatten": true, "name": name}});
    // (the bodies a script leaves, by name)
    let k = std::cell::Cell::new(0);
    // (the pieces are worked out without SolidCraft's full check, which refuses a boolean with an
    // original that fails it, as a modelled thread's faces can; the finished part is checked)
    let names_v = |cmds: &[Value], lax: bool| -> Result<Vec<(String, f64)>, String> {
        k.set(k.get() + 1);
        let sp = work.join(format!("pr{}.json", k.get()));
        let mj = work.join(format!("pr{}.measure.json", k.get()));
        std::fs::write(&sp, serde_json::to_vec(&json!({"commands": cmds})).unwrap()).map_err(|e| e.to_string())?;
        let (sp_, mj_) = (s(&sp), s(&mj));
        let mut args = vec!["run", sp_.as_str(), "--json-out", mj_.as_str(), "--quiet"];
        if lax {
            args.extend(["--validation", "off"]);
        }
        let r = tools::run(&o.sc_cli, &args, work, t);
        if !(r.ok || unmeasured_only(&r)) {
            return Err(format!("SolidCraft refused it: {}", r.text.lines().find(|l| l.contains("error")).unwrap_or("").trim()));
        }
        let v = read_json(&mj).ok_or("no measurement")?;
        let m = if v.get("bodies").is_some() { &v } else { &v["measure"] };
        Ok(m["bodies"].as_array().map(|bs| bs.iter().filter_map(|b| Some((b["name"].as_str()?.to_string(), b["volume_mm3"].as_f64().unwrap_or(0.0)))).collect()).unwrap_or_default())
    };
    let names = |cmds: &[Value]| names_v(cmds, false);
    // (a step SolidCraft can't build, as a round larger than it allows, ends the start too:
    // the start is cut back a solid step at a time until it builds)
    let mut pre = pre;
    let mut n = n;
    let mut why = why;
    let mut mended = false;
    // (Fusion's own steps: a round made as cuts adds more, and those aren't counted)
    let own: Vec<String> = pre.iter().filter(|c| matches!(c["command"].as_str(), Some("solid.extrude" | "solid.revolve" | "solid.loft" | "solid.sweep"))).filter_map(|c| c["params"]["name"].as_str().filter(|n| !n.contains(" (trims the bend")).map(String::from)).collect();
    let (mut with_orig, all) = loop {
        let mut w = pre.clone();
        w.push(ins(step, "Original"));
        // (a start that leaves more than one body, as a pattern whose copies don't touch it,
        // is cut back the same way)
        let got = names(&w).and_then(|a| {
            let one = a.iter().filter(|(n, _)| n.as_str() != body).count() == 1 && a.iter().any(|(n, _)| n == body);
            if one { Ok(a) } else { Err(format!("the start and the original aren't one body each ({} bodies)", a.len())) }
        });
        match got {
            Ok(a) => break (w, a),
            Err(e) => {
                if !mended && at_a_round(&e) {
                    mended = true;
                    let m = mend_rounds(o, work, pre.clone(), 0);
                    if m != pre {
                        pre = m;
                        continue;
                    }
                }
                let Some(k) = pre.iter().rposition(|c| c["command"].as_str().is_some_and(|x| x.starts_with("solid."))) else { return Err(e) };
                let makes = |c: &Value| matches!(c["command"].as_str(), Some("solid.extrude" | "solid.revolve" | "solid.loft" | "solid.sweep"));
                if !pre[..k].iter().any(makes) {
                    return Err(e);
                }
                if makes(&pre[k]) && pre[k]["params"]["name"].as_str().is_none_or(|x| own.iter().any(|y| y == x)) {
                    n = n.saturating_sub(1);
                }
                let failed = pre[k]["params"]["name"].as_str().unwrap_or("a step").to_string();
                // (the sketch drawn for it goes with it)
                let mut cut_at = k;
                while cut_at > 0 && pre[cut_at - 1]["command"].as_str().is_some_and(|x| x.starts_with("sketch.")) {
                    cut_at -= 1;
                }
                pre.truncate(cut_at);
                why = if e.contains("aren't one body") { format!("{failed}: it leaves separate bodies") } else { format!("{failed}: SolidCraft can't build it") };
            }
        }
    };
    let _ = &mut with_orig;
    let others: Vec<&String> = all.iter().map(|(n, _)| n).filter(|n| n.as_str() != body).collect();
    if others.len() != 1 || !all.iter().any(|(n, _)| n == body) {
        return Err(format!("the start and the original aren't one body each ({} bodies)", all.len()));
    }
    let orig_name = others[0].clone();
    // (target less tool, kept as a STEP: None when nothing is left)
    let tiny = 1e-6 * orig_m.volume.abs().max(1.0);
    let piece = |target: &str, tool: &str, file: &str| -> Result<Option<PathBuf>, String> {
        let mut c = with_orig.clone();
        c.push(json!({"command": "solid.combine", "params": {"target": target, "tools": [tool], "operation": "cut", "keep_tools": true, "name": "Difference"}}));
        let left: Vec<(String, f64)> = names_v(&c, true)?.into_iter().filter(|(n, _)| n != tool).collect();
        if left.iter().map(|(_, v)| v).sum::<f64>() <= tiny {
            return Ok(None);
        }
        let out = work.join(file);
        c.push(json!({"command": "file.export_step", "params": {"path": s(&out), "bodies": left.iter().map(|(n, _)| n.clone()).collect::<Vec<_>>()}}));
        names_v(&c, true)?;
        Ok(out.exists().then_some(out))
    };
    let patched = || -> Result<Vec<Value>, String> {
    let cut = piece(body, &orig_name, "later-cuts.step")?;
    let add = piece(&orig_name, body, "later-additions.step")?;
    if cut.is_none() && add.is_none() {
        return Err("the start is already the whole part".into());
    }
    let mut fin = pre.clone();
    for (p, op, name) in [(cut, "cut", "Later cuts"), (add, "join", "Later additions")] {
        let Some(p) = p else { continue };
        let before: Vec<String> = names(&fin)?.into_iter().map(|(n, _)| n).collect();
        fin.push(ins(&p, &format!("{name} (imported)")));
        let tools_: Vec<String> = names(&fin)?.into_iter().map(|(n, _)| n).filter(|n| !before.contains(n)).collect();
        if tools_.is_empty() {
            return Err(format!("{name}: nothing came in"));
        }
        fin.push(json!({"command": "solid.combine", "params": {"target": body, "tools": tools_, "operation": op, "name": name}}));
    }
    build_check(o, work, &orig, orig_m, &recognise::empty_plan(), &json!({"commands": fin}))?;
    Ok(fin)
    };
    match patched() {
        Ok(fin) => Ok((fin, n, why, true)),
        Err(e) => {
            if std::env::var_os("F3DCONVERT_DEBUG").is_some() {
                eprintln!("  partial replay with fixed pieces: {e}");
            }
            // (SolidCraft can't cut or join the pieces: the first steps stay in the history for
            // reference, their body removed, and the whole shape is imported after them)
            let mut fin = pre.clone();
            fin.push(json!({"command": "solid.remove", "params": {"bodies": [body], "name": "Remove the replayed start"}}));
            fin.push(ins(step, "Rest of the design (imported)"));
            // (the shape is the import itself, as the converter would give it alone: it only has
            // to build, measured or not)
            names(&fin)?;
            Ok((fin, n, why, false))
        }
    }
}

/// Save one body's checked rebuild as a design of its own.
fn save_lone(o: &Options, work: &Path, cmds: Vec<Value>, np: usize, nh: usize, nb: usize, log: &dyn Fn(String)) -> Result<Native, String> {
    let s = |p: &Path| p.to_string_lossy().into_owned();
    log(format!("  native: {np} pocket(s), {nh} hole(s){}", breaks_note(nb)));
    let script_p = work.join("final.json");
    std::fs::write(&script_p, serde_json::to_vec_pretty(&json!({"commands": cmds})).unwrap()).map_err(|e| e.to_string())?;
    let sc = work.join("native.sc");
    let r = tools::run_last(&o.sc_cli, &["run", &s(&script_p), "--save", &s(&sc), "--quiet"], work, o.timeout);
    if !r.ok || !sc.exists() {
        return Err("SolidCraft could not save the rebuild".into());
    }
    Ok(Native { sc, rebuilt: 1, total: 1, summary: String::new() })
}

/// The one product name a STEP gives its part (SolidCraft names imported bodies by it: the
/// first after it, the rest "<name> (2)", ...). None for an assembly of several parts.
fn part_name(step: &Path) -> Option<String> {
    let bytes = std::fs::read(step).ok()?;
    let text: String = bytes.iter().map(|&b| b as char).collect(); // latin-1
    let mut names: Vec<String> = Vec::new();
    let mut products = 0;
    for line in text.lines() {
        let Some(rest) = line.split_once("= PRODUCT('").map(|(_, r)| r) else { continue };
        let Some((n, _)) = rest.split_once("',") else { continue };
        products += 1;
        if !n.starts_with("f3d:") && !names.iter().any(|x| x == n) {
            names.push(n.to_string());
        }
    }
    // (a design whose only product is cadmpeg's own root: SolidCraft names its body as below)
    if names.is_empty() && products == 1 {
        return Some("cadmpeg_model".into());
    }
    (names.len() == 1 && !names[0].is_empty()).then(|| names.remove(0))
}

/// Rebuild a part (one product, one or more solid bodies) from cadmpeg's reading alone,
/// without SolidCraft's import: each body written to a STEP of its own by cadmpeg, measured by
/// cadmpeg, rebuilt and checked, then the design built from the rebuilds. A body cadmpeg can't
/// measure (a modelled thread's dense spline faces) is checked by its faces and size alone.
/// Err when any body can't be rebuilt: then the import's way is taken.
/// (Ok also gives the volume, when every body's is known)
/// The reason rebuild_solids gives when `need_volume` is set and cadmpeg can't measure a body.
const UNMEASURED: &str = "cadmpeg can't measure a body; SolidCraft's import measures it";

/// Where SolidCraft's import of a STEP isn't the shape cadmpeg reads in it, said in a line: each
/// solid cadmpeg can measure must be among the imported ones, by its volume. SolidCraft up to
/// 0.69 leaves the ball off a handle, say, and a rebuild checked against that import agrees with
/// it. It doesn't say which is wrong: cadmpeg misreads a face now and then too. Volumes only:
/// an import has its bodies where an assembly puts them, cadmpeg measures them at their own
/// origins, once for all the copies. None where they agree or nothing can be compared, or where
/// no more are missing than the `open` ones that came in without a volume.
fn import_differs(read: &[Option<(f64, Option<[f64; 6]>)>], import: &[(String, verify::Measure)], open: usize) -> Option<String> {
    let got: Vec<f64> = import.iter().map(|(_, m)| m.volume.abs()).collect();
    let near = |v: f64| got.iter().copied().min_by(|a, b| (a - v).abs().total_cmp(&(b - v).abs()));
    let odd: Vec<(f64, f64)> = read
        .iter()
        .flatten()
        .filter_map(|r| Some((r.0, near(r.0)?)))
        .filter(|(v, g)| (v - g).abs() > 0.005 * v.max(*g) + 1e-3)
        .collect();
    let (v, g) = odd.first().filter(|_| odd.len() > open)?;
    Some(if got.len() == 1 {
        format!("{v:.3} mm3 as cadmpeg reads it, {g:.3} mm3 as SolidCraft does")
    } else {
        let more = if odd.len() > 1 { format!(", nor {} more", odd.len() - 1) } else { String::new() };
        format!("cadmpeg reads a body of {v:.3} mm3 that isn't among SolidCraft's{more}")
    })
}

/// The imported bodies that are open surfaces, not solids (SolidCraft couldn't close them), each
/// part's name once: an assembly's copies are named "part (assembly:1/...)".
fn open_bodies(v: &Value) -> Vec<String> {
    let m = if v.get("total").is_some() { v } else { &v["measure"] };
    let mut out: Vec<String> = Vec::new();
    for b in m["bodies"].as_array().into_iter().flatten() {
        if b["volume_mm3"].as_f64().is_some_and(|v| v.abs() > 1e-9) {
            continue;
        }
        let n = b["name"].as_str().unwrap_or("a body");
        let n = n.split('/').next().and_then(|a| if n.contains('/') { a.rsplit_once(" (").map(|x| x.0) } else { None }).unwrap_or(n).to_string();
        if !out.contains(&n) {
            out.push(n);
        }
    }
    out
}

fn rebuild_solids(o: &Options, work: &Path, step: &Path, specs: &[(f64, String)], first: &str, need_volume: bool, log: &dyn Fn(String)) -> Result<(Native, Option<f64>), String> {
    let s = |p: &Path| p.to_string_lossy().into_owned();
    let t = o.timeout;
    let pn = part_name(step).ok_or("not one part")?;
    let solids = cad::split_solids(step, &work.join("solids"), t)?;
    let n = solids.len();
    let measures: Vec<verify::Measure> = solids
        .iter()
        .map(|path| match cad::body_volume(path, t) {
            Some((v, bb)) => verify::Measure { volume: v, bbox: bb.unwrap_or([f64::NAN; 6]) },
            None => verify::Measure { volume: f64::NAN, bbox: [f64::NAN; 6] },
        })
        .collect();
    // (a body checked without its volume is checked less well: SolidCraft's import, which
    // measures it, comes first, and the faces-only check is for when the import fails)
    if need_volume && measures.iter().any(|m| m.volume.is_nan()) {
        return Err(UNMEASURED.into());
    }
    // A second opinion on each original: SolidCraft's own reading of it, where that comes
    // quickly. cadmpeg can read a face the wrong way round (the far side of a sphere, say),
    // measure the part as it reads it, and the rebuild then matches its mistake; SolidCraft's
    // import then decides, as it does when cadmpeg can't measure.
    for (i, (path, m)) in solids.iter().zip(&measures).enumerate() {
        if m.volume.is_nan() {
            continue;
        }
        let mj = work.join(format!("second{i}.json"));
        let r = tools::run(&o.sc_cli, &["eval", &s(path), "--json-out", &s(&mj), "--quiet", "--allow-errors"], work, std::time::Duration::from_secs(60).min(t));
        let Some((sm, 1)) = r.ok.then(|| read_json(&mj)).flatten().as_ref().and_then(measure_of) else { continue };
        let off_box = (0..6).any(|k| m.bbox[k].is_finite() && (m.bbox[k] - sm.bbox[k]).abs() > 0.05);
        if (sm.volume - m.volume).abs() > 0.005 * m.volume.max(1e-9) + 1e-3 || off_box {
            return Err(format!("cadmpeg and SolidCraft read the original differently (volume {:.3} against {:.3} mm3); importing", m.volume, sm.volume));
        }
    }
    let mut all: Vec<Value> = Vec::new();
    let mut volume = Some(0.0);
    let mut lines = Vec::new();
    let mut last = (0, 0, 0);
    for (i, (path, m)) in solids.iter().zip(measures).enumerate() {
        let name = if i == 0 { pn.clone() } else { format!("{pn} ({})", i + 1) };
        volume = volume.zip((!m.volume.is_nan()).then_some(m.volume)).map(|(a, b)| a + b);
        let dir = work.join(format!("s{i}"));
        let _ = std::fs::create_dir_all(&dir);
        // (Fusion's timeline guides a design of one body only)
        recognise::FUSION_FIRST.with(|g| *g.borrow_mut() = if n == 1 { first.to_string() } else { String::new() });
        let full = work.join("full.cadir.json");
        let one = n == 1 && full.exists() && std::env::var_os("F3DCONVERT_NO_REPLAY").is_none();
        REPLAY_FROM.with(|r| *r.borrow_mut() = one.then(|| full.clone()));
        let r = one_body(o, &dir, path, &name, &m, specs);
        REPLAY_FROM.with(|r| *r.borrow_mut() = None);
        recognise::FUSION_FIRST.with(|g| g.borrow_mut().clear());
        let (cmds, np, nh, nb) = r.map_err(|e| format!("{name}: {e}"))?;
        let unchecked = if m.volume.is_nan() { ", volume not checked: nothing could measure the original" } else { "" };
        lines.push(format!("  {name}: native ({np} pocket(s), {nh} hole(s){}){unchecked}", breaks_note(nb)));
        last = (np, nh, nb);
        if n == 1 {
            all = cmds;
        } else {
            push_prefixed(&mut all, cmds, &name, None);
        }
    }
    if n == 1 {
        if lines[0].contains("volume not checked") {
            log("  volume not checked: nothing could measure the original".into());
        }
        return save_lone(o, work, all, last.0, last.1, last.2, log).map(|x| (x, volume));
    }
    for l in lines {
        log(l);
    }
    let script_p = work.join("final.json");
    std::fs::write(&script_p, serde_json::to_vec_pretty(&json!({"commands": all})).unwrap()).map_err(|e| e.to_string())?;
    let sc = work.join("native.sc");
    let fj = work.join("final.measure.json");
    let r = tools::run_last(&o.sc_cli, &["run", &s(&script_p), "--save", &s(&sc), "--json-out", &s(&fj), "--quiet"], work, t);
    if !r.ok || !sc.exists() {
        return Err("SolidCraft could not build the rebuilt bodies together".into());
    }
    let (_, k) = read_json(&fj).as_ref().and_then(measure_of).ok_or("no measurement of the finished design")?;
    if k != n {
        return Err(format!("the finished design has {k} bodies, not {n}"));
    }
    Ok((Native { sc, rebuilt: n, total: n, summary: String::new() }, volume))
}

/// The parts of an assembly that SolidCraft opened as open surfaces (it left out a face it
/// can't read), rebuilt from cadmpeg's reading and put in `sc` in place of the surfaces. Each is
/// built at its own origin, checked against cadmpeg's volume and faces, and moved to where the
/// import has it. Returns the design and the parts rebuilt; a part that can't be stays as it is.
fn rebuild_open(o: &Options, work: &Path, src: &Path, step: &Path, sc: &Path, import: &Value, open: &[String], specs: &[(f64, String)], log: &dyn Fn(String)) -> Option<(PathBuf, Vec<String>)> {
    let s = |p: &Path| p.to_string_lossy().into_owned();
    let t = o.timeout;
    let m = if import.get("total").is_some() { import } else { &import["measure"] };
    let boxed = |v: &Value, name: &str| -> Option<[f64; 6]> {
        let mut of = v["bodies"].as_array()?.iter().filter(|b| b["name"] == name);
        let (b, None) = (of.next()?, of.next()) else { return None };
        let mut bb = [0.0; 6];
        for i in 0..3 {
            bb[i] = b["bbox"]["min"][i].as_f64()?;
            bb[i + 3] = b["bbox"]["max"][i].as_f64()?;
        }
        Some(bb)
    };
    let off = |a: &[f64; 6], b: &[f64; 6]| (0..6).map(|i| (a[i] - b[i]).abs()).fold(0.0, f64::max);
    let mut design = sc.to_path_buf();
    let mut done = Vec::new();
    // (each part is read from the whole assembly again: only so many)
    for (i, name) in open.iter().take(8).enumerate() {
        let made = (|| -> Result<PathBuf, String> {
            let at = boxed(m, name).ok_or("several copies, or no box")?;
            let dir = work.join(format!("open{i}"));
            std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
            let part = dir.join("part.step");
            cad::part_at_origin(step, name, &part, t)?;
            let (volume, _) = cad::body_volume(&part, t).ok_or(UNMEASURED)?;
            let own = dir.join("part.measure.json");
            let _ = tools::run(&o.sc_cli, &["eval", &s(&part), "--json-out", &s(&own), "--quiet", "--allow-errors"], work, t);
            let own = read_json(&own).ok_or("SolidCraft could not open it alone")?;
            let own = if own.get("total").is_some() { &own } else { &own["measure"] };
            let bbox = own["bodies"][0]["name"].as_str().and_then(|n| boxed(own, n)).ok_or("no box of it alone")?;
            let place = crate::view::place_of(src, name, t).ok_or("the design doesn't place it just once")?;
            let body = recognise::native_body_name(name);
            let replay = std::env::var_os("F3DCONVERT_NO_REPLAY").is_none();
            let full = if replay { read_json(&work.join("full.cadir.json")) } else { None };
            let timeline = full.as_ref().and_then(|d| crate::replay::read(d).ok());
            let r = one_of_many(o, &dir, &part, &body, &verify::Measure { volume, bbox }, specs, timeline.as_ref());
            let (body_cmds, np, nh, nb) = r?;
            let mut cmds = vec![json!({"command": "solid.remove", "params": {"bodies": [name], "name": format!("{name}: open import rebuilt natively")}})];
            push_prefixed(&mut cmds, body_cmds, name, None);
            cmds.push(json!({"command": "solid.move", "params": {"bodies": [body.clone()], "matrix": place, "tolerance": 1e-6, "name": format!("{name}: placed")}}));
            let script = dir.join("put.json");
            std::fs::write(&script, serde_json::to_vec_pretty(&json!({"commands": cmds})).unwrap()).map_err(|e| e.to_string())?;
            let (next, nj) = (dir.join("design.sc"), dir.join("design.measure.json"));
            let r = tools::run(&o.sc_cli, &["run", &s(&script), "--in", &s(&design), "--save", &s(&next), "--json-out", &s(&nj), "--quiet"], work, t);
            if !(r.ok || unmeasured_only(&r)) || !next.exists() {
                return Err(format!("it could not be put into the design: {}", r.text.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("").trim().chars().take(200).collect::<String>()));
            }
            // (the design as it was, but for this part, which is now a solid where it stood)
            let nv = read_json(&nj).ok_or("no measurement of the finished design")?;
            let nm = if nv.get("total").is_some() { &nv } else { &nv["measure"] };
            if nm["bodies"].as_array().map(Vec::len) != m["bodies"].as_array().map(Vec::len) {
                return Err("the finished design has a different number of bodies".into());
            }
            let got = bodies_of(&nv).into_iter().find(|(n, _)| *n == body).ok_or("it isn't in the finished design")?.1;
            // (its volume against the rebuild's own, already checked: a thread left cosmetic makes
            // that differ from the original's)
            let built = read_json(&dir.join("native.measure.json")).as_ref().and_then(measure_of).ok_or("no measurement of the rebuild")?.0.volume;
            if (got.volume - built).abs() > 1e-4 * built + 1e-3 {
                return Err(format!("put into the design it measures {:.3} mm3, not {built:.3}", got.volume));
            }
            if off(&got.bbox, &at) > 0.05 {
                return Err(format!("moved into place it misses the original by {:.3} mm", off(&got.bbox, &at)));
            }
            log(format!("  {name}: native ({np} pocket(s), {nh} hole(s){}); SolidCraft opened it as open surfaces, so it was checked against cadmpeg's reading ({volume:.3} mm3)", breaks_note(nb)));
            Ok(next)
        })();
        match made {
            Ok(next) => {
                design = next;
                done.push(name.clone());
            }
            Err(e) => log(format!("  {name}: open surfaces, not rebuilt ({})", e.lines().next().unwrap_or(""))),
        }
    }
    (!done.is_empty()).then_some((design, done))
}

/// Rebuild every body that can be. The design keeps the import's bodies that can't.
fn native(o: &Options, work: &Path, src: &Path, step: &Path, isc: &Path, bodies: &[(String, verify::Measure)], body_count: usize, specs: &[(f64, String)], log: &dyn Fn(String)) -> Result<Native, String> {
    let s = |p: &Path| p.to_string_lossy().into_owned();
    let t = o.timeout;
    if bodies.len() == 1 && body_count == 1 {
        let dir = work.join("b0");
        let _ = std::fs::create_dir_all(&dir);
        // (a body placed in its design, its faces in their own frame: when the rebuild lands
        // elsewhere, the body as SolidCraft has it, exported where it sits, is tried instead)
        let (cmds, np, nh, nb) = match one_body(o, &dir, step, &bodies[0].0, &bodies[0].1, specs) {
            Err(e) if e.contains("size differs") => {
                let placed = dir.join("placed.step");
                let ex = work.join("export-placed.json");
                std::fs::write(&ex, serde_json::to_vec(&json!({"commands": [export_placed(&placed, &bodies[0].0)]})).unwrap()).map_err(|e| e.to_string())?;
                let r = tools::run(&o.sc_cli, &["run", &s(&ex), "--in", &s(isc), "--quiet"], work, t);
                if !(r.ok || unmeasured_only(&r)) || !placed.exists() {
                    return Err(e);
                }
                let pdir = work.join("b0p");
                let _ = std::fs::create_dir_all(&pdir);
                match one_body(o, &pdir, &placed, &bodies[0].0, &bodies[0].1, specs) {
                    Ok(x) => x,
                    // (SolidCraft may write a face of the placed body as a spline, a dome's
                    // spindle torus: then the rebuild where it was drawn, moved into place)
                    Err(_) => match at_origin(o, work, src, bodies, body_count, specs) {
                        Ok((n, lines)) => {
                            for l in lines {
                                log(l);
                            }
                            return Ok(n);
                        }
                        Err(_) => return Err(e),
                    },
                }
            }
            Ok(x) => x,
            Err(e) => {
                // Fusion's timeline as far as it goes, the rest of the shape as fixed pieces
                let Some(full) = REPLAY_FROM.with(|r| r.borrow().clone()) else { return Err(e) };
                match partial_replay(o, &work.join("partial"), step, &bodies[0].0, &bodies[0].1, &full) {
                    Ok((cmds, n, why, driving)) => {
                        let rest = if driving { "the rest of the shape imported as fixed pieces" } else { "kept for reference: the shape itself imported after them" };
                        let note = format!("Fusion's first {n} step(s) kept as features, {rest} (the replay stopped at {why}); not rebuilt: {}", e.lines().next().unwrap_or(""));
                        log(format!("  partial replay: Fusion's first {n} step(s) kept as features, {rest} (stopped at {why})"));
                        let script_p = work.join("final.json");
                        std::fs::write(&script_p, serde_json::to_vec_pretty(&json!({"commands": cmds})).unwrap()).map_err(|e| e.to_string())?;
                        let sc = work.join("native.sc");
                        let r = tools::run_last(&o.sc_cli, &["run", &s(&script_p), "--save", &s(&sc), "--quiet", "--allow-errors"], work, t);
                        if !(r.ok || unmeasured_only(&r)) || !sc.exists() {
                            return Err(e);
                        }
                        PARTIAL_REPLAY.with(|p| *p.borrow_mut() = Some(note));
                        return Ok(Native { sc, rebuilt: 1, total: 1, summary: String::new() });
                    }
                    Err(pe) => {
                        if std::env::var_os("F3DCONVERT_DEBUG").is_some() {
                            eprintln!("  partial replay: {pe}");
                        }
                        return Err(e);
                    }
                }
            }
        };
        return save_lone(o, work, cmds, np, nh, nb, log);
    }

    // A pattern half and its mirror (Fusion's timeline ends with the mirror): one half rebuilt,
    // the other mirrored from it, the two kept apart as Fusion keeps them.
    if bodies.len() == 2 && body_count == 2 && std::env::var_os("F3DCONVERT_NO_REPLAY").is_none() {
        let full = work.join("full.cadir.json");
        if let Some(plane) = read_json(&full).and_then(|d| crate::replay::final_mirror(&d)) {
            match halves(o, work, isc, bodies, specs, &full, plane, log) {
                Ok(n) => return Ok(n),
                Err(e) => {
                    if std::env::var_os("F3DCONVERT_DEBUG").is_some() {
                        eprintln!("pattern half and its mirror: {e}");
                    }
                }
            }
        }
    }

    // Two pattern halves split from one body across a plane: the half Fusion shows rebuilt from
    // the timeline, the other left out.
    if bodies.len() == 2 && body_count == 2 && std::env::var_os("F3DCONVERT_NO_REPLAY").is_none() {
        let full = work.join("full.cadir.json");
        let keep = read_json(&full).and_then(|d| crate::replay::split_half(&d));
        if std::env::var_os("F3DCONVERT_DEBUG").is_some() {
            eprintln!("split pattern halves: {}", keep.as_ref().map(|k| k.0.as_str()).unwrap_or("no split into halves"));
        }
        if let Some(keep) = keep {
            match split_halves(o, work, isc, bodies, specs, &full, keep, log) {
                Ok(n) => return Ok(n),
                Err(e) => {
                    if std::env::var_os("F3DCONVERT_DEBUG").is_some() {
                        eprintln!("split pattern halves: {e}");
                    }
                }
            }
        }
    }

    // An assembly: each part rebuilt once where it was drawn, then moved into place.
    match at_origin(o, work, src, bodies, body_count, specs) {
        Ok((n, lines)) => {
            for l in lines {
                log(l);
            }
            return Ok(n);
        }
        Err(e) => {
            if std::env::var_os("F3DCONVERT_DEBUG").is_some() {
                eprintln!("parts at their origins: {e}");
            }
        }
    }
    let results = rebuild_each(o, work, "b", isc, bodies, specs)?;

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
                push_prefixed(&mut cmds, body_cmds, &prefix, None);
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
    let r = tools::run_last(&o.sc_cli, &["run", &s(&script_p), "--in", &s(isc), "--save", &s(&sc), "--json-out", &s(&fj), "--quiet"], work, t);
    if !(r.ok || unmeasured_only(&r)) || !sc.exists() {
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
    cad::reset_unread();
    let done = |mut out: Outcome| {
        out.seconds = t0.elapsed().as_secs_f64();
        // (a part with faces cadmpeg couldn't read is imported with holes in it: said first)
        let u = cad::unread_faces();
        if u > 0 && out.result != "skipped" {
            out.note = format!("INCOMPLETE: {u} face(s) couldn't be read, so the part has holes and may come out the wrong size; {}", out.note);
        }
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
    let to_step = if o.at_origin { cad::to_step_at_origin } else { cad::to_step };
    if let Err(why) = to_step(src, &step, t).and_then(|_| if step.exists() { Ok(()) } else { Err("no STEP written".into()) }) {
        out.note = format!("cadmpeg could not read it: {why}");
        if std::env::var_os("F3D_KEEP").is_none() { let _ = std::fs::remove_dir_all(&work); }
        return done(out);
    }
    if cad::hidden_left_out() > 0 {
        log(format!("  left out {} hidden bod{} (as Fusion shows the design)", cad::hidden_left_out(), if cad::hidden_left_out() == 1 { "y" } else { "ies" }));
    }
    // (an incomplete reading is never rebuilt: the check would compare the rebuild against a
    // part with faces missing. A body with holes opens in SolidCraft as an open shell, which it
    // can't measure, so in a design of several bodies only the others are rebuilt; a lone body
    // is imported as it is)
    let facets = cad::mesh_facets();
    let o_partial;
    let o = if cad::unread_faces() > 0 && cad::solid_bodies() <= 1 {
        log(format!("  warning: {} face(s) couldn't be read (a surface cadmpeg doesn't read yet); importing as it is, with holes", cad::unread_faces()));
        o_partial = Options { native: false, ..o.clone() };
        &o_partial
    } else if o.native && facets > 0 {
        // (an STL converted to a solid in Fusion: thousands of flat triangles and no feature to
        // find, so trying to rebuild it only takes time, 20 minutes and more for a large one)
        log(format!("  a mesh converted to a solid ({facets} facets): brought in as it is, no rebuild tried"));
        o_partial = Options { native: false, ..o.clone() };
        &o_partial
    } else {
        if cad::unread_faces() > 0 {
            log(format!("  warning: {} face(s) couldn't be read (a surface cadmpeg doesn't read yet); the bodies with them are imported as they are, with holes", cad::unread_faces()));
        }
        o
    };
    if src.extension().map(|e| e.eq_ignore_ascii_case("f3z")).unwrap_or(false) {
        let k = name_f3z_parts(src, &step);
        if k > 0 {
            log(format!("  named {k} linked part(s) from the archive"));
        }
    }

    // 2. Fusion's timeline and thread sizes
    // (Fusion's only: another format's design layer, an Alibre part's, isn't read as Fusion's)
    let fusion = src.extension().and_then(|e| e.to_str()).map(|e| e.eq_ignore_ascii_case("f3d") || e.eq_ignore_ascii_case("f3z")).unwrap_or(false);
    let (tl, specs, fps, first) = if fusion && (o.timeline || o.native) {
        let cadir = work.join("full.cadir.json");
        if cad::to_cadir_full(src, &cadir, t).is_ok() {
            let (tl, specs, first) = timeline(&cadir);
            (tl, specs, fusion_params(&cadir), first)
        } else {
            (Vec::new(), Vec::new(), Vec::new(), String::new())
        }
    } else {
        (Vec::new(), Vec::new(), Vec::new(), String::new())
    };

    // 3. A part is rebuilt first, from cadmpeg's reading and measurement: a part that rebuilds
    // never waits for SolidCraft to import faces the rebuild leaves out (a modelled thread's
    // dense spline faces stall SolidCraft 0.55's import for half an hour). Anything that fails
    // here goes the old way, from SolidCraft's import.
    let mut unmeasured = false;
    tools::new_budget(cad::solid_bodies());
    let first_try: Option<(Native, Option<f64>)> = if o.native {
        let _on = tools::rebuilding();
        match rebuild_solids(o, &work, &step, &specs, &first, true, log) {
            Ok(x) => Some(x),
            Err(e) if e == UNMEASURED => {
                unmeasured = true;
                log(format!("  rebuilt before the import: not yet ({e}); importing"));
                None
            }
            Err(e) => {
                log(format!("  rebuilt before the import: no ({}); importing", e.lines().next().unwrap_or("").chars().take(200).collect::<String>()));
                None
            }
        }
    } else {
        None
    };
    let mut chosen;
    let mut doubt: Option<String> = None;
    let mut open: Vec<String> = Vec::new();
    out.result = "imported".into();
    let made: Option<Result<Native, String>> = if let Some((n, vol)) = first_try {
        out.volume = vol;
        chosen = n.sc.clone();
        Some(Ok(n))
    } else {
    // 4. The import (the fallback)
    let isc = work.join("import.sc");
    let ij = work.join("import.measure.json");
    // (a part that rebuilds but that cadmpeg can't measure waits a minute at most for the
    // import's measurement; then it is checked by its faces and size alone)
    let it = if unmeasured { t.min(std::time::Duration::from_secs(180)) } else { t };
    let r = tools::run(&o.sc_cli, &["run", "--in", &s(&step), "--save", &s(&isc), "--json-out", &s(&ij), "--quiet"], &work, it);
    let faces_only = if unmeasured && !opened(&r, &isc, &ij) {
        log("  SolidCraft's import failed: rebuilt and checked by its faces and size".into());
        let _on = tools::rebuilding();
        rebuild_solids(o, &work, &step, &specs, &first, false, log).map_err(|e| log(format!("  rebuilt without the import: no ({})", e.lines().next().unwrap_or("")))).ok()
    } else {
        None
    };
    if let Some((n, vol)) = faces_only {
        out.volume = vol;
        chosen = n.sc.clone();
        Some(Ok(n))
    } else {
    if !opened(&r, &isc, &ij) {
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
        if std::env::var_os("F3D_KEEP").is_none() { let _ = std::fs::remove_dir_all(&work); }
        return done(out);
    }
    // (a body SolidCraft opens as an open shell, as when it leaves out a free-form face it
    // can't read, has no volume: one body's comes from cadmpeg, the rebuild checked against it)
    if let Some(mut v) = read_json(&ij) {
        let m = if v.get("total").is_some() { &mut v } else { &mut v["measure"] };
        let open = m["bodies"].as_array().is_some_and(|bs| bs.len() == 1 && bs[0]["volume_mm3"].as_f64().is_none_or(|v| v.abs() <= 1e-9));
        if open {
            if let Some((vol, bb)) = cad::body_volume(&step, t) {
                m["bodies"][0]["volume_mm3"] = json!(vol);
                if let (true, Some(bb)) = (m["bodies"][0]["bbox"].is_null(), bb) {
                    m["bodies"][0]["bbox"] = json!({"min": [bb[0], bb[1], bb[2]], "max": [bb[3], bb[4], bb[5]]});
                }
                m["total"]["volume_mm3"] = json!(vol);
                let _ = std::fs::write(&ij, serde_json::to_vec_pretty(&v).unwrap_or_default());
                log(format!("  SolidCraft opens it with an open shell: cadmpeg's volume ({vol:.3} mm3) used to check the rebuild"));
            }
        }
    }
    let im = read_json(&ij).as_ref().and_then(measure_of);
    if let Some((m, _)) = &im {
        out.volume = Some(m.volume);
    }
    // (what follows is checked against this import, so the import is checked first)
    let read = cad::body_volumes(&step, std::time::Duration::from_secs(120).min(t)).unwrap_or_default();
    let iv = read_json(&ij).unwrap_or_default();
    open = open_bodies(&iv);
    doubt = import_differs(&read, &bodies_of(&iv), open.len());
    if let Some(d) = &doubt {
        log(format!("  warning: the original was read in two ways that differ: {d}"));
    }

    // 5. Native rebuild from the import
    chosen = isc.clone();
    if o.native {
        let bodies = read_json(&ij).map(|v| bodies_of(&v)).unwrap_or_default();
        if bodies.is_empty() {
            // (SolidCraft opened it but couldn't measure it, an open shell where it leaves out
            // faces it can't read, and cadmpeg couldn't either: rebuilt from cadmpeg's reading
            // and checked by its faces and size, as when the import fails)
            let tried = if cad::unread_faces() > 0 { Err("faces couldn't be read".to_string()) } else { let _on = tools::rebuilding(); rebuild_solids(o, &work, &step, &specs, &first, false, log) };
            match tried {
                Ok((n, vol)) => {
                    log("  nothing could measure the import: rebuilt and checked by its faces and size".into());
                    out.volume = vol;
                    Some(Ok(n))
                }
                Err(e) => {
                    log(format!("  rebuilt without a measurement: no ({})", e.lines().next().unwrap_or("").chars().take(200).collect::<String>()));
                    out.note = if cad::unread_faces() > 0 {
                        // (the warning in front says why)
                        "imported as it is".into()
                    } else {
                        "INCOMPLETE: the import is open (some of its faces didn't come through), so the part has holes and may come out the wrong size; imported as it is".into()
                    };
                    None
                }
            }
        } else {
            let count = im.as_ref().map(|(_, n)| *n).unwrap_or(bodies.len());
            // (Fusion's timeline guides a design of one body; an assembly's steps are its parts')
            let guide = if bodies.len() == 1 && count == 1 { first.clone() } else { String::new() };
            recognise::FUSION_FIRST.with(|g| *g.borrow_mut() = guide);
            let full = work.join("full.cadir.json");
            let one = bodies.len() == 1 && count == 1 && full.exists() && std::env::var_os("F3DCONVERT_NO_REPLAY").is_none();
            REPLAY_FROM.with(|r| *r.borrow_mut() = one.then(|| full.clone()));
            let _on = tools::rebuilding();
            SMOOTHED.store(0, std::sync::atomic::Ordering::SeqCst);
            let mut made = native(o, &work, src, &step, &isc, &bodies, count, &specs, log);
            REPLAY_FROM.with(|r| *r.borrow_mut() = None);
            recognise::FUSION_FIRST.with(|g| g.borrow_mut().clear());
            // (a part that came in open was passed over above: it has no volume there)
            if !open.is_empty() {
                let base = made.as_ref().map(|n| n.sc.clone()).unwrap_or_else(|_| isc.clone());
                if let Some((sc, names)) = rebuild_open(o, &work, src, &step, &base, &iv, &open, &specs, log) {
                    open.retain(|n| !names.contains(n));
                    let k = names.len();
                    made = Ok(match made {
                        Ok(n) => Native { sc, rebuilt: n.rebuilt + k, total: n.total + k, summary: n.summary },
                        Err(e) => Native { sc, rebuilt: k, total: bodies.len() + k, summary: e },
                    });
                }
            }
            Some(made)
        }
    } else {
        out.note = if facets > 0 {
            format!("a mesh converted to a solid in Fusion ({facets} facets): brought in as a solid body, with no features to rebuild")
        } else {
            "imported (native rebuild off)".into()
        };
        None
    }
    }
    };
    if let Some(made) = made {
            match made {
                Ok(n) => {
                    chosen = n.sc;
                    if let Some((named, k, k_in)) = fusion_sizes(o, &work, &chosen, &fps) {
                        chosen = named;
                        let inch = if k_in > 0 { format!("; {k_in} length(s) in inches") } else { String::new() };
                        log(format!("  {k} size(s) given as Fusion gave them{inch}"));
                    }
                    if let Some(note) = PARTIAL_REPLAY.with(|p| p.borrow_mut().take()) {
                        out.result = "partial".into();
                        out.note = note;
                    } else if n.rebuilt == n.total {
                        out.result = "native".into();
                        out.note = if !n.summary.is_empty() {
                            n.summary.clone()
                        } else if n.total == 1 {
                            "rebuilt as SolidCraft features and checked".into()
                        } else {
                            format!("all {} bodies rebuilt as SolidCraft features and checked", n.total)
                        };
                    } else {
                        out.result = "partial".into();
                        out.note = format!("{} of {} bodies rebuilt natively (named \"... (native)\"); the rest imported ({})", n.rebuilt, n.total, n.summary);
                    }
                    // (they look like threads in SolidCraft, but print or export as plain cylinders)
                    let k = SMOOTHED.swap(0, std::sync::atomic::Ordering::SeqCst);
                    if k > 0 {
                        out.note += &format!("; {k} modelled thread(s) came in smooth: model them in SolidCraft before printing");
                    }
                }
                Err(e) => out.note = e,
            }
    }

    // (a body cadmpeg could give no name, "cadmpeg_model", takes the name Fusion shows for the
    // design's component, as a one-body design's does)
    if fusion {
        if let Some((named, name)) = fusion_body_names(o, &work, &chosen, src) {
            chosen = named;
            out.note = out.note.replace("cadmpeg_model", &name);
        }
    }
    if let Some((hidden, n)) = hide_as_drawn(o, &work, &chosen, &step, log) {
        chosen = hidden;
        out.note = format!("{}; {n} bod{} hidden, as in the source design", out.note, if n == 1 { "y" } else { "ies" });
    }
    if o.native && tools::out_of_time() && out.result != "native" {
        log("  the rebuild ran out of time: what wasn't rebuilt by then is imported".into());
        out.note = if out.result == "imported" && !out.note.starts_with("INCOMPLETE") {
            // (the last try's own reason is only that no time was left for it)
            "too much detail to rebuild in the time allowed: brought in as a solid body".into()
        } else {
            format!("stopped trying to rebuild it after its time limit; {}", out.note)
        };
    }
    // (a lone open body has its own note, INCOMPLETE)
    if !open.is_empty() && !out.note.starts_with("INCOMPLETE") {
        let more = if open.len() > 4 { format!(" and {} more", open.len() - 4) } else { String::new() };
        let t = format!("{} part(s) came into SolidCraft as open surfaces, not solids: {}{more}", open.len(), open.iter().take(4).cloned().collect::<Vec<_>>().join(", "));
        log(format!("  warning: {t}"));
        out.note = format!("{}; {t}", out.note);
    }
    if let Some(d) = doubt {
        out.note = format!("CHECK THIS PART: the original was read in two ways that differ ({d}), so its shape may be wrong; {}", out.note.replace(" and checked", ", checked against SolidCraft's reading only"));
    }
    if let Err(e) = std::fs::copy(&chosen, &dest) {
        out.result = "failed".into();
        out.note = format!("can't write {}: {e}", dest.display());
        if std::env::var_os("F3D_KEEP").is_none() { let _ = std::fs::remove_dir_all(&work); }
        return done(out);
    }
    if o.save_step {
        // the STEP of what was written (for CAM programs, which read STEP): SolidCraft's export
        // of the .sc, else the original's as cadmpeg read it
        let stp = dest_dir.join(format!("{name}.step"));
        // (never over the STEP that was converted: it stays as it was)
        let same = std::fs::canonicalize(&stp).ok().zip(std::fs::canonicalize(src).ok()).map(|(a, b)| a == b).unwrap_or(false);
        if !same {
            let r = tools::run(&o.sc_cli, &["run", "--in", &s(&dest), "--out", &s(&stp), "--quiet"], &work, t);
            if !(r.ok || unmeasured_only(&r)) || !stp.exists() {
                let _ = std::fs::copy(&step, &stp);
            }
        }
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
    // (an assembly's parts, each once and at its own origin, as designs of their own)
    if o.parts && out.result != "failed" {
        match cad::parts_to_steps(src, &work.join("parts"), t) {
            Ok(parts) if !parts.is_empty() => {
                let folder = dest_dir.join(format!("{name} parts"));
                let _ = std::fs::create_dir_all(&folder);
                let po = Options { out_dir: Some(folder.clone()), parts: false, timeline: false, ..o.clone() };
                let mut native = 0;
                for (pn, ps) in &parts {
                    let r = convert(ps, &po, &|_| {});
                    if r.result == "native" {
                        native += 1;
                    }
                    log(format!("    part {pn}: {} ({})", r.result, r.note.lines().next().unwrap_or("")));
                }
                log(format!("  parts: {} part(s) in {} ({native} native)", parts.len(), folder.display()));
            }
            Ok(_) => {}
            Err(e) => log(format!("  parts: not written ({e})")),
        }
    }
    if std::env::var_os("F3DCONVERT_KEEP").is_none() {
        if std::env::var_os("F3D_KEEP").is_none() { let _ = std::fs::remove_dir_all(&work); }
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

#[cfg(test)]
mod tests {
    use super::{import_differs, open_bodies, verify::Measure};

    #[test]
    fn a_hidden_part_is_hidden_only_where_fusion_hides_it() {
        let v = |t: &str| t.split('/').map(String::from).collect::<Vec<_>>();
        // part b hidden inside the first copy of a linked design, a clamp hidden everywhere but
        // inside the second jig
        let rules = [(v("x1/b"), false), (v("clamp"), false), (v("jig2/clamp"), true)];
        assert_eq!(super::hidden_at(&v("top/x1/b"), &rules), Some(3));
        assert_eq!(super::hidden_at(&v("top/x1/b/bolt"), &rules), Some(3));
        assert_eq!(super::hidden_at(&v("top/x2/b"), &rules), None);
        assert_eq!(super::hidden_at(&v("top/jig1/clamp"), &rules), Some(3));
        assert_eq!(super::hidden_at(&v("top/jig2/clamp"), &rules), None);
        assert_eq!(super::hidden_at(&v("top/x1"), &rules), None);
    }

    #[test]
    fn a_part_that_new_sizes_harm_is_found() {
        use super::{harmed_parts, json, sizes_of_parts};
        let body = |name: &str, faces: u32, volume: f64, x: f64| json!({"name": name, "faces": faces, "volume_mm3": volume, "bbox": {"min": [x, 0.0, 0.0], "max": [x + 5.0, 5.0, 5.0]}});
        let before = json!({"bodies": [body("Rod (1) (native)", 9, 80.0, 0.0), body("Rod (10) (native)", 9, 80.0, 9.0), {"name": "open", "faces": 3, "bbox": null}]});
        let after = |bodies: serde_json::Value, error: serde_json::Value| json!({"bodies": bodies, "timeline": [{"name": "Rod (1): Hex", "error": error}, {"name": "Rod (10): Hex", "error": null}]});
        let harmed = |a: &serde_json::Value| { let mut h: Vec<String> = harmed_parts(&before, a).unwrap().into_iter().collect(); h.sort(); h };
        assert!(harmed_parts(&before, &before).is_none()); // (says nothing of the features)
        assert!(harmed(&after(before["bodies"].clone(), json!(null))).is_empty());
        let rounded = json!([body("Rod (1) (native)", 9, 80.0001, 0.00001), before["bodies"][1], before["bodies"][2]]);
        assert!(harmed(&after(rounded, json!(null))).is_empty());
        assert_eq!(harmed(&after(before["bodies"].clone(), json!("boolean"))), ["Rod (1) (native)"]);
        for b in [body("Rod (10) (native)", 8, 80.0, 9.0), body("Rod (10) (native)", 9, 80.1, 9.0), body("Rod (10) (native)", 9, 80.0, 9.01)] {
            assert_eq!(harmed(&after(json!([before["bodies"][0], b, before["bodies"][2]]), json!(null))), ["Rod (10) (native)"]);
        }
        // (a long name, as an assembly's can be, is shortened for the body)
        let long = format!("Screw ({})", "ab12/".repeat(40));
        let edge = json!([[format!("Feature:{long}: Head"), "d9"]]);
        assert_eq!(sizes_of_parts(&edge, &[crate::recognise::native_body_name(&long)].into()), ["d9".to_string()].into());
        let failed = std::collections::HashSet::from(["Rod (1) (native)".to_string()]);
        let edges = json!([["Feature:Rod (1): Hex outline", "d1"], ["Feature:Rod (1): Block", "d2"], ["Feature:Rod (10): Hex outline", "d3"], ["W", "d4"]]);
        let sizes = sizes_of_parts(&edges, &failed);
        assert_eq!(sizes, ["d1".to_string(), "d2".to_string()].into());
    }

    #[test]
    fn sizes_go_in_blocks_and_keep_their_units() {
        use super::{json, note_commands, size_commands, Value};
        let mut all: Vec<Value> = (0..1100).map(|i| json!({"name": format!("d{i}"), "expression": "2 mm", "unit": "mm", "comment": "the size of Fusion d1"})).collect();
        all.push(json!({"name": "e", "expression": "0.125 in", "unit": "in"}));
        let out = [size_commands(&all), note_commands(&all)].concat();
        let blocks: Vec<usize> = out.iter().filter_map(|c| c["params"]["changes"].as_object().map(|m| m.len())).collect();
        assert_eq!(blocks, [500, 500, 101]);
        assert_eq!(out[2]["params"]["changes"]["e"], "0.125 in");
        assert_eq!(out[3]["params"], json!({"name": "d0", "unit": "mm", "comment": "the size of Fusion d1"}));
        assert_eq!(out.last().unwrap()["params"], json!({"name": "e", "expression": "0.125 in", "unit": "in"}));
    }

    #[test]
    fn an_import_that_lost_a_ball_is_noticed() {
        let got = |v: f64| ("Body".to_string(), Measure { volume: v, bbox: [0.0; 6] });
        // (the handle that SolidCraft 0.69.1 read without its ball, and bodies that aren't solids)
        assert!(import_differs(&[Some((11779.26, None)), None], &[got(8159.47)], 0).is_some());
        assert!(import_differs(&[Some((11779.26, None)), None], &[got(11779.26)], 0).is_none());
        // (one small body of many, in any order, some of them twice)
        let read = [Some((34.39, None)), None, Some((500.0, None))];
        assert!(import_differs(&read, &[got(500.0), got(7.23), got(500.0)], 0).is_some());
        assert!(import_differs(&read, &[got(500.0), got(34.39), got(500.0), got(90.0)], 0).is_none());
        assert!(import_differs(&[], &[got(100.0)], 0).is_none());
        assert!(import_differs(&read, &[], 0).is_none());
        // (a body that came in as open surfaces has no volume to compare)
        assert!(import_differs(&read, &[got(500.0)], 1).is_none());
        let v = serde_json::json!({"total": {}, "bodies": [{"name": "bolt (2) (engine:1/x-1)", "volume_mm3": null}, {"name": "bolt (2) (engine:1/x-2)"}, {"name": "block", "volume_mm3": 5.0}, {"name": "cap (a)", "volume_mm3": -0.0}]});
        assert_eq!(open_bodies(&v), ["bolt (2)", "cap (a)"]);
    }
}
