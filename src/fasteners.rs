//! The fastener maker: screws, bolts, nuts and washers from standard dimension tables,
//! built as SolidCraft features (a revolved profile, cut to its hex, its socket or slot),
//! so every part is native and editable.
//!
//! Tables: src/fastener_data.json (tools/make_fastener_data.py): metric and UNC sizes
//! from the FreeCAD Fasteners workbench, BA from BS 93. Each part sits on the Z axis: a
//! screw's head on top of z = 0 with its shank running down to z = -L; a nut or washer
//! from z = 0 up.

use std::f64::consts::PI;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use serde_json::{json, Value};

use crate::recognise::{p3, push_ents, r6, Ent};
use crate::tools;

pub fn data() -> &'static Value {
    static D: OnceLock<Value> = OnceLock::new();
    D.get_or_init(|| serde_json::from_str(include_str!("fastener_data.json")).expect("fastener data"))
}

pub fn family(id: &str) -> Option<&'static Value> {
    data()["families"].as_array()?.iter().find(|f| f["id"] == id)
}

/// The families, sizes and lengths, for the window.
pub fn catalog() -> Value {
    let fams: Vec<Value> = data()["families"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|f| {
            let sizes: Vec<Value> = f["sizes"].as_array().into_iter().flatten().map(|s| s["name"].clone()).collect();
            json!({"id": f["id"], "label": f["label"], "system": f["system"], "kind": f["kind"], "sizes": sizes,
                   "lengths": f["lengths"], "length_names": f["length_names"], "range": f["range"]})
        })
        .collect();
    json!({"families": fams, "source": data()["source"]})
}

fn num(s: &Value, k: &str) -> Option<f64> {
    s.get(k).and_then(|v| v.as_f64())
}

/// A line of the half-profile (along the axis, radius).
fn l(a: [f64; 2], b: [f64; 2]) -> Ent {
    Ent::Line(a, b)
}

/// The profile's lines from a closed list of points; zero-length steps left out.
fn poly(pts: &[[f64; 2]]) -> Vec<Ent> {
    let mut out = Vec::new();
    for i in 0..pts.len() {
        let (a, b) = (pts[i], pts[(i + 1) % pts.len()]);
        if (a[0] - b[0]).hypot(a[1] - b[1]) > 1e-6 {
            out.push(l(a, b));
        }
    }
    out
}

/// Revolve a profile drawn in (z, radius) about the Z axis.
fn revolve(c: &mut Vec<Value>, ents: &[Ent], op: &str, name: &str, body: &str) {
    c.push(json!({"command": "sketch.create", "params": {"plane": {"origin": [0.0, 0.0, 0.0], "x_dir": [0.0, 0.0, 1.0], "y_dir": [1.0, 0.0, 0.0]}, "name": format!("{name} profile")}}));
    push_ents(c, ents);
    c.push(json!({"command": "sketch.finish", "params": {}}));
    let mut p = json!({"axis": {"origin": [0.0, 0.0, 0.0], "dir": [0.0, 0.0, 1.0]}, "operation": op, "name": name});
    if op == "new" {
        p["body_name"] = json!(body);
    } else {
        p["targets"] = json!([body]);
    }
    c.push(json!({"command": "solid.revolve", "params": p}));
}

/// A hexagon across flats s, corners on the X axis, as sketch lines.
fn hexagon(s: f64) -> Vec<Ent> {
    let r = s / 3f64.sqrt();
    let pts: Vec<[f64; 2]> = (0..6).map(|i| {
        let a = PI / 3.0 * i as f64;
        [r * a.cos(), r * a.sin()]
    }).collect();
    poly(&pts)
}

/// Cut an outline drawn on the plane z = z0 (X, Y as the world's) upwards by `len`, or
/// downwards with a negative len.
fn cut_up(c: &mut Vec<Value>, z0: f64, ents: &[Ent], len: f64, name: &str, body: &str) {
    c.push(json!({"command": "sketch.create", "params": {"plane": {"origin": [0.0, 0.0, r6(z0)], "x_dir": [1.0, 0.0, 0.0], "y_dir": [0.0, 1.0, 0.0]}, "name": format!("{name} outline")}}));
    push_ents(c, ents);
    c.push(json!({"command": "sketch.finish", "params": {}}));
    let mut p = json!({"distance": r6(len.abs()), "operation": "cut", "targets": [body], "name": name});
    if len < 0.0 {
        p["direction"] = json!("negative");
    }
    c.push(json!({"command": "solid.extrude", "params": p}));
}

/// Cut everything outside a hex of across flats s from z0 to z1.
fn hex_cut(c: &mut Vec<Value>, s: f64, z0: f64, z1: f64, body: &str) {
    let m = s * 1.5;
    let mut e = poly(&[[-m, -m], [m, -m], [m, m], [-m, m]]);
    e.extend(hexagon(s));
    cut_up(c, z0, &e, z1 - z0, "Hex", body);
}

pub struct Part {
    pub name: String,
    pub commands: Vec<Value>,
    /// A cosmetic thread: the command, added only when SolidCraft takes it.
    pub thread: Option<Value>,
}

/// The shank of a screw from z = 0 down to -len, with its end chamfered to the thread's
/// minor diameter and a fillet r under the head: profile points from (0, head radius at
/// the underside) round to the axis.
fn shank(d: f64, p: f64, len: f64, r: f64) -> (Vec<Ent>, [f64; 2]) {
    let minor = (d - 1.226869 * p).max(d * 0.6);
    let ch = ((d - minor) / 2.0).min(len * 0.4);
    let mut e = Vec::new();
    let top = if r > 0.0 {
        let c = [-r, d / 2.0 + r];
        let k = std::f64::consts::FRAC_1_SQRT_2;
        e.push(Ent::Arc { s: [0.0, d / 2.0 + r], e: [-r, d / 2.0], m: [c[0] + r * k, c[1] - r * k] });
        e.push(l([-r, d / 2.0], [-len + ch, d / 2.0]));
        [0.0, d / 2.0 + r]
    } else {
        e.push(l([0.0, d / 2.0], [-len + ch, d / 2.0]));
        [0.0, d / 2.0]
    };
    e.push(l([-len + ch, d / 2.0], [-len, d / 2.0 - ch]));
    e.push(l([-len, d / 2.0 - ch], [-len, 0.0]));
    (e, top)
}

fn metric_thread(fam: &Value, size: &str) -> Option<String> {
    (fam["system"] == "Metric" && size.starts_with('M')).then(|| size.to_string())
}

/// One fastener: its features as a solidcraft-cli script.
pub fn make(fam: &Value, size: &str, len: Option<f64>) -> Result<Part, String> {
    let s = fam["sizes"].as_array().and_then(|a| a.iter().find(|s| s["name"] == size)).ok_or_else(|| format!("no size {size}"))?;
    let kind = fam["kind"].as_str().unwrap_or("");
    let d = num(s, "d").ok_or("no diameter")?;
    let p = num(s, "P").unwrap_or(d * 0.15);
    let std = {
        let s0 = fam["standard"].as_str().unwrap_or("");
        if let Some(r) = s0.strip_prefix("ASME") { format!("ASME {r}") } else if let Some(r) = s0.strip_prefix("ISO") { format!("ISO {r}") } else { s0.to_string() }
    };
    let lname = |l: f64| -> String {
        fam["length_names"][format!("{l}").as_str()].as_str().map(String::from).or_else(|| {
            fam["length_names"].as_object().and_then(|m| m.iter().find(|(k, _)| k.parse::<f64>().map(|v| (v - l).abs() < 1e-6).unwrap_or(false)).and_then(|(_, v)| v.as_str().map(String::from)))
        }).unwrap_or_else(|| if fam["system"] == "Metric" { format!("{l}") } else { format!("{:.3}\"", l / 25.4) })
    };
    let label = fam["label"].as_str().unwrap_or("").split(" (").next().unwrap_or("").to_string();
    let sz = match size.strip_suffix("in") {
        Some(v) => format!("{v}\""),
        None => size.to_string(),
    };
    let name = match len {
        Some(l) => format!("{sz} x {} {label} ({std})", lname(l)),
        None => format!("{sz} {label} ({std})"),
    };
    let body = name.clone();
    let mut c: Vec<Value> = Vec::new();
    let mut thread = None;
    let need_len = || len.filter(|l| *l > 0.0).ok_or("a length is needed".to_string());
    match kind {
        "hex_screw" => {
            let len = need_len()?;
            let (k, af, cw, dw, r) = (num(s, "k").ok_or("k")?, num(s, "s").ok_or("s")?, num(s, "c").unwrap_or(0.0), num(s, "dw").unwrap_or(0.0), num(s, "r").unwrap_or(0.0));
            let corner = af / 3f64.sqrt();
            let env = corner * 1.02 + 0.05;
            // the head: a 30 degree chamfer on its top corners, run on out to the envelope
            let drop = (env - af / 2.0) * (PI / 6.0).tan();
            let (mut e, top) = shank(d, p, len, r);
            let dw = if dw > 0.0 && dw < af { dw } else { af * 0.95 };
            let mut head = vec![top];
            if cw > 1e-6 {
                head.extend([[0.0, dw / 2.0], [cw, dw / 2.0], [cw, env]]);
            } else {
                head.push([0.0, env]);
            }
            head.extend([[k - drop, env], [k, af / 2.0], [k, 0.0]]);
            for w in head.windows(2) {
                if (w[0][0] - w[1][0]).hypot(w[0][1] - w[1][1]) > 1e-6 {
                    e.push(l(w[0], w[1]));
                }
            }
            e.push(l([k, 0.0], [-len, 0.0]));
            revolve(&mut c, &e, "new", "Turned blank", &body);
            hex_cut(&mut c, af, cw.max(0.0) - 1.0, k + 1.0, &body);
            if let Some(t) = metric_thread(fam, size) {
                let b = num(s, "b").unwrap_or(len).min(len);
                thread = Some(json!({"command": "solid.thread", "params": {"face": p3([d / 2.0, 0.0, -len + b / 2.0]), "designation": t, "modeled": false, "length": r6(b), "name": format!("Thread {t}")}}));
            }
        }
        "socket_cap" | "cheese_slot" => {
            let len = need_len()?;
            let k = num(s, "k").ok_or("k")?;
            let dk = num(s, "dk_max").or(num(s, "dk")).ok_or("dk")?;
            let r = num(s, "r").unwrap_or(0.0);
            let (mut e, top) = shank(d, p, len, r);
            let ch = (k * 0.08).min(dk * 0.04);
            for w in [top, [0.0, dk / 2.0], [k - ch, dk / 2.0], [k, dk / 2.0 - ch], [k, 0.0]].windows(2) {
                if (w[0][0] - w[1][0]).hypot(w[0][1] - w[1][1]) > 1e-6 {
                    e.push(l(w[0], w[1]));
                }
            }
            e.push(l([k, 0.0], [-len, 0.0]));
            revolve(&mut c, &e, "new", "Turned blank", &body);
            if kind == "socket_cap" {
                let (af, t) = (num(s, "s_mean").ok_or("s")?, num(s, "t").ok_or("t")?);
                cut_up(&mut c, k + 0.5, &hexagon(af), -(t + 0.5), "Hex socket", &body);
                // the drill point under the socket, 118 degrees
                let h = (af / 2.0) / (59f64.to_radians()).tan();
                revolve(&mut c, &poly(&[[k - t, 0.0], [k - t, af / 2.0], [k - t - h, 0.0]]), "cut", "Socket drill point", &body);
            } else {
                let (n, t) = (num(s, "n_min").ok_or("n")?, num(s, "t_min").ok_or("t")?);
                let m = dk;
                cut_up(&mut c, k + 0.5, &poly(&[[-m, -n / 2.0], [m, -n / 2.0], [m, n / 2.0], [-m, n / 2.0]]), -(t + 0.5), "Slot", &body);
            }
            if let Some(tn) = metric_thread(fam, size) {
                let b = num(s, "b").unwrap_or(len).min(len);
                thread = Some(json!({"command": "solid.thread", "params": {"face": p3([d / 2.0, 0.0, -len + b / 2.0]), "designation": tn, "modeled": false, "length": r6(b), "name": format!("Thread {tn}")}}));
            }
        }
        "hex_nut" => {
            let af = num(s, "s_nom").or(num(s, "s")).ok_or("s")?;
            let m = num(s, "m").or(num(s, "m_a")).ok_or("m")?;
            let dw = num(s, "dw").filter(|v| *v < af).unwrap_or(af * 0.95);
            let da = num(s, "damax").or(num(s, "da")).filter(|v| *v > d).unwrap_or(d * 1.08);
            let env = af / 3f64.sqrt() * 1.02 + 0.05;
            let up = (env - dw / 2.0) * (PI / 6.0).tan(); // 30 degree chamfer both faces
            let cs = (da - d) / 2.0 / (PI / 3.0).tan(); // 120 degree countersinks
            if 2.0 * up >= m || 2.0 * cs >= m {
                return Err("nut too thin for its chamfers".into());
            }
            let e = poly(&[[0.0, da / 2.0], [0.0, dw / 2.0], [up, env], [m - up, env], [m, dw / 2.0], [m, da / 2.0], [m - cs, d / 2.0], [cs, d / 2.0]]);
            revolve(&mut c, &e, "new", "Turned blank", &body);
            hex_cut(&mut c, af, -1.0, m + 1.0, &body);
            if let Some(t) = metric_thread(fam, size) {
                thread = Some(json!({"command": "solid.thread", "params": {"face": p3([d / 2.0, 0.0, m / 2.0]), "designation": t, "modeled": false, "name": format!("Thread {t}")}}));
            }
        }
        "washer" => {
            let (d1, d2, h) = (num(s, "d1_min").ok_or("d1")?, num(s, "d2_max").ok_or("d2")?, num(s, "h").ok_or("h")?);
            revolve(&mut c, &poly(&[[0.0, d1 / 2.0], [0.0, d2 / 2.0], [h, d2 / 2.0], [h, d1 / 2.0]]), "new", "Washer", &body);
        }
        k => return Err(format!("unknown kind {k}")),
    }
    Ok(Part { name, commands: c, thread })
}

fn safe(name: &str) -> String {
    name.replace('"', "in").chars().map(|ch| match ch {
        '/' => '-',
        '\\' | ':' | '*' | '?' | '<' | '>' | '|' => '_',
        c => c,
    }).collect::<String>().trim().to_string()
}

/// Build one part to `out_dir`: Ok(the .sc made, and a note), or why not.
pub fn build(part: &Part, out_dir: &Path, sc_cli: &Path, overwrite: bool, preview: bool, step: bool, timeout: std::time::Duration) -> Result<(PathBuf, String), String> {
    let out_dir = std::path::absolute(out_dir).unwrap_or_else(|_| out_dir.to_path_buf());
    let file = out_dir.join(format!("{}.sc", safe(&part.name)));
    if file.exists() && !overwrite {
        return Err("already there".into());
    }
    let work = tools::work_dir();
    let s = |p: &Path| p.to_string_lossy().into_owned();
    let tmp = work.join("part.sc");
    let script = work.join("make.json");
    let mut note = String::new();
    let mut tried_thread = false;
    let mut ok = false;
    let mut last = String::new();
    for with_thread in [true, false] {
        if with_thread && part.thread.is_none() {
            continue;
        }
        let mut cmds = part.commands.clone();
        if with_thread {
            cmds.push(part.thread.clone().unwrap());
            tried_thread = true;
        }
        std::fs::write(&script, serde_json::to_vec_pretty(&json!({"commands": cmds})).unwrap()).map_err(|e| e.to_string())?;
        let r = tools::run(sc_cli, &["run", &s(&script), "--save", &s(&tmp), "--quiet"], &work, timeout);
        if r.ok && tmp.exists() {
            ok = true;
            if tried_thread && !with_thread {
                note = "made without its cosmetic thread (SolidCraft refused it)".into();
            } else if with_thread {
                note = "with cosmetic thread".into();
            }
            break;
        }
        last = r.text.lines().rev().find(|l| !l.trim().is_empty()).unwrap_or("").trim().chars().take(200).collect();
    }
    if !ok {
        let _ = std::fs::remove_dir_all(&work);
        return Err(format!("SolidCraft could not build it: {last}"));
    }
    std::fs::copy(&tmp, &file).map_err(|e| format!("can't write {}: {e}", file.display()))?;
    if step {
        let _ = tools::run(sc_cli, &["run", "--in", &s(&file), "--out", &s(&file.with_extension("step")), "--quiet"], &work, timeout);
    }
    if preview {
        let _ = tools::run(sc_cli, &["snapshot", "--in", &s(&file), "--out", &s(&file.with_extension("png")), "--view", "iso", "--width", "800", "--height", "600", "--no-grid"], &work, timeout);
    }
    let _ = std::fs::remove_dir_all(&work);
    Ok((file, note))
}
