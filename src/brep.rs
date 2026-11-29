//! The faces of a solid, read from two files cadmpeg writes for a STEP file:
//! `cadmpeg dump part.step` (CADIR JSON: surfaces, face sense, loops, edges, vertices)
//! and `cadmpeg measure part.step --faces --tsv` (per face: tight bounding box, axial
//! extent and angular sweep of a cylinder, area). Faces are joined on their ids
//! (`step:data:face#N`), which both files share.

use std::collections::HashMap;
use std::path::Path;

use serde_json::Value;

pub type V3 = [f64; 3];

pub fn add(a: V3, b: V3) -> V3 { [a[0] + b[0], a[1] + b[1], a[2] + b[2]] }
pub fn sub(a: V3, b: V3) -> V3 { [a[0] - b[0], a[1] - b[1], a[2] - b[2]] }
pub fn mul(a: V3, k: f64) -> V3 { [a[0] * k, a[1] * k, a[2] * k] }
pub fn dot(a: V3, b: V3) -> f64 { a[0] * b[0] + a[1] * b[1] + a[2] * b[2] }
pub fn cross(a: V3, b: V3) -> V3 { [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]] }
pub fn norm(a: V3) -> f64 { dot(a, a).sqrt() }
pub fn unit(a: V3) -> V3 { let n = norm(a); if n > 0.0 { mul(a, 1.0 / n) } else { a } }
pub fn dist(a: V3, b: V3) -> f64 { norm(sub(a, b)) }

/// A direction with a fixed sign (largest component positive), so a line or an axis
/// has one key whichever way its surface points.
pub fn canon_dir(d: V3) -> V3 {
    let d = unit(d);
    // the sign of its largest component, the first of any that tie (a 45-degree face's two
    // are equal but for rounding, which would otherwise pick either)
    let m = d.iter().fold(0.0_f64, |m, v| m.max(v.abs()));
    let i = (0..3).find(|&i| d[i].abs() > m - 1e-6).unwrap();
    if d[i] < 0.0 { mul(d, -1.0) } else { d }
}

/// The point of a line nearest the origin.
pub fn line_foot(o: V3, d: V3) -> V3 {
    let d = unit(d);
    sub(o, mul(d, dot(o, d)))
}

#[derive(Clone, Debug)]
pub enum Surf {
    Plane { o: V3, n: V3 },
    Cyl { o: V3, a: V3, r: f64 },
    /// Radius r at the origin, growing by tan(half) per unit along a.
    Cone { o: V3, a: V3, r: f64, half: f64 },
    Torus { c: V3, a: V3, major: f64, minor: f64 },
    Sphere { c: V3, r: f64 },
    Other(String),
}

#[derive(Clone, Debug)]
pub struct Face {
    pub id: String,
    pub surf: Surf,
    /// The face's normal is the surface's turned round: on a cylinder, a hole's wall.
    pub reversed: bool,
    pub bbox: [f64; 6],
    /// Along a cylinder's axis, from the surface origin.
    pub ax: (f64, f64),
    pub sweep: f64,
    pub area: f64,
    /// Vertex positions of the face's loops.
    pub verts: Vec<V3>,
    pub neighbours: Vec<usize>,
}

impl Face {
    /// The normal pointing out of the material (planes only).
    pub fn plane_normal(&self) -> Option<(V3, V3)> {
        match self.surf {
            Surf::Plane { o, n } => Some((o, if self.reversed { mul(n, -1.0) } else { n })),
            _ => None,
        }
    }
    /// The middle of its box (of its corners, where cadmpeg couldn't measure it).
    pub fn centre(&self) -> V3 {
        let b = self.bbox;
        if b.iter().all(|v| v.is_finite()) || self.verts.is_empty() {
            return [(b[0] + b[3]) / 2.0, (b[1] + b[4]) / 2.0, (b[2] + b[5]) / 2.0];
        }
        let (mut lo, mut hi) = ([f64::INFINITY; 3], [f64::NEG_INFINITY; 3]);
        for p in &self.verts {
            for k in 0..3 {
                lo[k] = lo[k].min(p[k]);
                hi[k] = hi[k].max(p[k]);
            }
        }
        [(lo[0] + hi[0]) / 2.0, (lo[1] + hi[1]) / 2.0, (lo[2] + hi[2]) / 2.0]
    }
    pub fn kind(&self) -> &str {
        match &self.surf {
            Surf::Plane { .. } => "plane",
            Surf::Cyl { .. } => "cylinder",
            Surf::Cone { .. } => "cone",
            Surf::Torus { .. } => "torus",
            Surf::Sphere { .. } => "sphere",
            Surf::Other(k) => k,
        }
    }
}

pub struct Brep {
    pub faces: Vec<Face>,
    pub bbox: [f64; 6],
    pub bodies: usize,
}

fn v3(v: &Value) -> Option<V3> {
    Some([v.get("x")?.as_f64()?, v.get("y")?.as_f64()?, v.get("z")?.as_f64()?])
}

fn ids(v: &Value) -> Vec<String> {
    v.as_array().map(|a| a.iter().filter_map(|x| x.as_str().map(String::from)).collect()).unwrap_or_default()
}

pub fn load(cadir: &Path, tsv: &Path) -> Result<Brep, String> {
    let text = std::fs::read_to_string(cadir).map_err(|e| format!("can't read {}: {e}", cadir.display()))?;
    let d: Value = serde_json::from_str(&text).map_err(|e| format!("bad CADIR JSON: {e}"))?;
    let g = d.get("geometry").ok_or("CADIR has no geometry")?;
    let arr = |k: &str| g.get(k).and_then(|v| v.as_array()).cloned().unwrap_or_default();

    let bodies = arr("bodies").len();
    let mut surfaces: HashMap<String, Surf> = HashMap::new();
    for s in arr("surfaces") {
        let id = s["id"].as_str().unwrap_or_default().to_string();
        let geo = &s["geometry"];
        let val = if geo["kind"] == "solved" { &geo["value"] } else { geo };
        let kind = val["kind"].as_str().unwrap_or("?");
        let surf = match kind {
            "plane" => match (v3(&val["origin"]), v3(&val["normal"])) {
                (Some(o), Some(n)) => Surf::Plane { o, n: unit(n) },
                _ => Surf::Other("plane?".into()),
            },
            "cylinder" => match (v3(&val["origin"]), v3(&val["axis"]), val["radius"].as_f64()) {
                (Some(o), Some(a), Some(r)) => Surf::Cyl { o, a: unit(a), r },
                _ => Surf::Other("cylinder?".into()),
            },
            "cone" => match (v3(&val["origin"]), v3(&val["axis"]), val["radius"].as_f64(), val["half_angle"].as_f64()) {
                (Some(o), Some(a), Some(r), Some(half)) => Surf::Cone { o, a: unit(a), r, half },
                _ => Surf::Other("cone".into()),
            },
            "torus" => match (v3(&val["center"]), v3(&val["axis"]), val["major_radius"].as_f64(), val["minor_radius"].as_f64()) {
                (Some(c), Some(a), Some(major), Some(minor)) => Surf::Torus { c, a: unit(a), major, minor },
                _ => Surf::Other("torus".into()),
            },
            "sphere" => match (v3(&val["center"]), val["radius"].as_f64()) {
                (Some(c), Some(r)) => Surf::Sphere { c, r },
                _ => Surf::Other("sphere".into()),
            },
            k => Surf::Other(k.to_string()),
        };
        surfaces.insert(id, surf);
    }
    let points: HashMap<String, V3> =
        arr("points").iter().filter_map(|p| Some((p["id"].as_str()?.to_string(), v3(&p["position"])?))).collect();
    let vertex_pos: HashMap<String, V3> = arr("vertices")
        .iter()
        .filter_map(|v| Some((v["id"].as_str()?.to_string(), *points.get(v["point"].as_str()?)?)))
        .collect();
    let edge_ends: HashMap<String, Vec<String>> = arr("edges")
        .iter()
        .filter_map(|e| {
            let id = e["id"].as_str()?.to_string();
            let mut v = Vec::new();
            for k in ["start", "end"] {
                if let Some(s) = e["ends"][k].as_str() {
                    v.push(s.to_string());
                }
            }
            Some((id, v))
        })
        .collect();
    let coedge_edge: HashMap<String, String> =
        arr("coedges").iter().filter_map(|c| Some((c["id"].as_str()?.to_string(), c["edge"].as_str()?.to_string()))).collect();
    let loop_coedges: HashMap<String, Vec<String>> =
        arr("loops").iter().filter_map(|l| Some((l["id"].as_str()?.to_string(), ids(&l["boundary"]["coedges"])))).collect();

    // The measured faces.
    let tsv_text = std::fs::read_to_string(tsv).map_err(|e| format!("can't read {}: {e}", tsv.display()))?;
    let mut lines = tsv_text.lines();
    let head: Vec<&str> = lines.next().ok_or("empty face table")?.split('\t').collect();
    let col = |n: &str| head.iter().position(|h| *h == n);
    let (c_face, c_rmin, c_rmax, c_sweep, c_area) =
        (col("face"), col("axial_min_mm"), col("axial_max_mm"), col("angular_sweep_rad"), col("area_mm2"));
    let c_bb: Vec<Option<usize>> = ["bbox_min_x_mm", "bbox_min_y_mm", "bbox_min_z_mm", "bbox_max_x_mm", "bbox_max_y_mm", "bbox_max_z_mm"]
        .iter()
        .map(|n| col(n))
        .collect();
    let c_face = c_face.ok_or("face table has no face column")?;
    let mut measured: HashMap<String, ([f64; 6], (f64, f64), f64, f64)> = HashMap::new();
    for line in lines {
        let f: Vec<&str> = line.split('\t').collect();
        let num = |c: Option<usize>| c.and_then(|i| f.get(i)).and_then(|s| s.parse::<f64>().ok());
        let mut bb = [0.0; 6];
        for (i, c) in c_bb.iter().enumerate() {
            bb[i] = num(*c).unwrap_or(f64::NAN);
        }
        let ax = (num(c_rmin).unwrap_or(f64::NAN), num(c_rmax).unwrap_or(f64::NAN));
        if let Some(id) = f.get(c_face) {
            measured.insert(id.to_string(), (bb, ax, num(c_sweep).unwrap_or(0.0), num(c_area).unwrap_or(0.0)));
        }
    }

    let mut faces = Vec::new();
    let mut edge_faces: HashMap<String, Vec<usize>> = HashMap::new();
    for f in arr("faces") {
        let id = f["id"].as_str().unwrap_or_default().to_string();
        let surf = surfaces.get(f["surface"].as_str().unwrap_or_default()).cloned().unwrap_or(Surf::Other("missing".into()));
        let (bbox, ax, sweep, area) = measured.get(&id).cloned().ok_or_else(|| format!("face {id} not measured"))?;
        let idx = faces.len();
        let mut verts = Vec::new();
        let mut face_loops = ids(&f["loops"]["loops"]);
        if let Some(o) = f["loops"]["outer"].as_str() {
            face_loops.push(o.to_string());
        }
        face_loops.extend(ids(&f["loops"]["inner"]));
        for l in face_loops {
            for c in loop_coedges.get(&l).cloned().unwrap_or_default() {
                if let Some(e) = coedge_edge.get(&c) {
                    let list = edge_faces.entry(e.clone()).or_default();
                    if !list.contains(&idx) {
                        list.push(idx);
                    }
                    for v in edge_ends.get(e).cloned().unwrap_or_default() {
                        if let Some(p) = vertex_pos.get(&v) {
                            verts.push(*p);
                        }
                    }
                }
            }
        }
        faces.push(Face { id, surf, reversed: f["sense"] == "reversed", bbox, ax, sweep, area, verts, neighbours: Vec::new() });
    }
    for list in edge_faces.values() {
        for &a in list {
            for &b in list {
                if a != b && !faces[a].neighbours.contains(&b) {
                    faces[a].neighbours.push(b);
                }
            }
        }
    }
    let mut bbox = [f64::INFINITY, f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY];
    for f in &faces {
        for i in 0..3 {
            bbox[i] = bbox[i].min(f.bbox[i]);
            bbox[i + 3] = bbox[i + 3].max(f.bbox[i + 3]);
        }
    }
    Ok(Brep { faces, bbox, bodies })
}
