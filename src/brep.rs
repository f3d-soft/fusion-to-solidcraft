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
    /// The face's edges as straight segments between their end points (a closed edge,
    /// with one end or none, is left out).
    pub segs: Vec<(V3, V3)>,
    pub neighbours: Vec<usize>,
    /// A free-form face taken as the plain surface its mesh lies on (see `refit`).
    pub refit: bool,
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

    // solids and sheets; wire bodies (the design's sketch curves, which Fusion's STEP carries
    // along) have no faces and are left out of the import, so they don't count
    let bodies = arr("bodies").iter().filter(|b| b["kind"].as_str() != Some("wire")).count();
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
        let mut segs = Vec::new();
        let mut seg_edges: Vec<String> = Vec::new();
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
                    let ends: Vec<V3> = edge_ends.get(e).cloned().unwrap_or_default().iter().filter_map(|v| vertex_pos.get(v).copied()).collect();
                    if ends.len() == 2 {
                        segs.push((ends[0], ends[1]));
                        seg_edges.push(e.clone());
                    }
                    verts.extend(ends);
                }
            }
        }
        // (a seam, the join of a closed cylinder with itself, is in the loop twice and is no
        // boundary)
        let segs: Vec<(V3, V3)> = segs.into_iter().zip(&seg_edges).filter(|(_, e)| seg_edges.iter().filter(|x| x == e).count() == 1).map(|(s, _)| s).collect();
        faces.push(Face { id, surf, reversed: f["sense"] == "reversed", bbox, ax, sweep, area, verts, segs, neighbours: Vec::new(), refit: false });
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
    // free-form faces that are really rounds or plain shapes, from cadmpeg's mesh of them
    if let Ok(t) = std::fs::read(tsv.with_extension("samples.json")) {
        if let Ok(samples) = serde_json::from_slice::<Value>(&t) {
            refit(&mut faces, &samples);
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

/// Fusion saves some rounds as NURBS patches. Each free-form face whose mesh points lie on a
/// round (a torus) about the axis of a face next to it becomes that round, facing the way the face does; a face cadmpeg
/// couldn't measure gets its box and area from the mesh.
fn refit(faces: &mut [Face], samples: &Value) {
    const FIT: f64 = 0.003;
    // (the axes of a face's neighbours only: a round shares the axis of the faces it blends,
    // and a patch of a thread's flank fits a torus about some far-off hole's axis by chance)
    let axis_of = |f: &Face| match f.surf {
        Surf::Cyl { o, a, .. } | Surf::Cone { o, a, .. } => Some((o, canon_dir(a))),
        Surf::Torus { c, a, .. } => Some((c, canon_dir(a))),
        _ => None,
    };
    let near_axes: Vec<Vec<(V3, V3)>> = faces
        .iter()
        .map(|f| {
            let mut v: Vec<(V3, V3)> = Vec::new();
            for &j in &f.neighbours {
                if let Some((o, a)) = axis_of(&faces[j]) {
                    if !v.iter().any(|(o2, a2)| norm(sub(a, *a2)) < 1e-6 && dist(line_foot(o, a), line_foot(*o2, *a2)) < 1e-4) {
                        v.push((o, a));
                    }
                }
            }
            v
        })
        .collect();
    let v3s = |v: &Value| -> Vec<V3> {
        v.as_array().map(|a| a.iter().filter_map(|p| Some([p[0].as_f64()?, p[1].as_f64()?, p[2].as_f64()?])).collect()).unwrap_or_default()
    };
    for (fi, f) in faces.iter_mut().enumerate() {
        if !matches!(f.surf, Surf::Other(_)) {
            continue;
        }
        let axes = &near_axes[fi];
        let Some(s) = samples.get(&f.id) else { continue };
        let pts = v3s(&s["points"]);
        let nrm = v3s(&s["normals"]);
        if pts.len() < 6 || nrm.len() != pts.len() {
            continue;
        }
        // a face cadmpeg couldn't measure: its box and area from the mesh
        if !f.bbox.iter().all(|x| x.is_finite()) || f.area <= 0.0 {
            let mut bb = [f64::INFINITY, f64::INFINITY, f64::INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY];
            for p in &pts {
                for k in 0..3 {
                    bb[k] = bb[k].min(p[k]);
                    bb[k + 3] = bb[k + 3].max(p[k]);
                }
            }
            f.bbox = bb;
            f.area = s["area"].as_f64().unwrap_or(0.0);
        }
        for &(o, a) in axes {
            let radial = |p: V3| {
                let v = sub(p, o);
                unit(sub(v, mul(a, dot(v, a))))
            };
            let ta: Vec<(f64, f64)> = pts
                .iter()
                .map(|p| {
                    let v = sub(*p, o);
                    let t = dot(v, a);
                    (t, norm(sub(v, mul(a, t))))
                })
                .collect();
            let (tmin, tmax) = ta.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |m, x| (m.0.min(x.0), m.1.max(x.0)));
            let (rmin, rmax) = ta.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |m, x| (m.0.min(x.1), m.1.max(x.1)));
            // which way the face faces, against a surface's own outward normal at each point
            let facing = |nat: &dyn Fn(V3) -> V3| -> Option<bool> {
                let k: f64 = pts.iter().zip(&nrm).map(|(p, n)| dot(nat(*p), *n)).sum();
                if k.abs() < 0.5 * pts.len() as f64 {
                    None
                } else {
                    Some(k < 0.0)
                }
            };
            let mut new: Option<(Surf, bool)> = None;
            if rmax - rmin < FIT && rmin > FIT {
                new = facing(&radial).map(|rev| (Surf::Cyl { o, a, r: (rmin + rmax) / 2.0 }, rev));
            } else if tmax - tmin < FIT {
                new = facing(&|_| a).map(|rev| (Surf::Plane { o: add(o, mul(a, (tmin + tmax) / 2.0)), n: a }, rev));
            } else {
                // a circle through the profile, else (a small round Fusion made curvature-
                // continuous is close to, not on, a circular one) the round tangent to the
                // faces either side, its centre where the normals at its two ends cross,
                // taken as that round when within 0.05 mm
                let exact = circle_fit(&ta).filter(|x| x.2 < FIT);
                let fit = exact.or_else(|| {
                    let nt: Vec<(f64, f64)> = pts.iter().zip(&nrm).map(|(p, n)| (dot(*n, a), dot(*n, radial(*p)))).collect();
                    tangent_round(&ta, &nt).filter(|x| x.2 < 0.05 && x.1 < 3.0)
                });
                if let Some((c2, r2, worst)) = fit {
                    if worst < 0.05 && r2 < 1e3 {
                        let c = add(o, mul(a, c2[0]));
                        let major = c2[1];
                        let tube = |p: V3| {
                            let ring = add(c, mul(radial(p), major));
                            unit(sub(p, ring))
                        };
                        new = facing(&tube).map(|rev| (Surf::Torus { c, a, major, minor: r2 }, rev));
                    }
                }
                if new.is_none() {
                    if let Some((slope, r0, worst)) = cone_fit(&ta) {
                        if worst < FIT && slope.abs() > 1e-6 {
                            // radius r0 + slope t; the cone's own axis runs the way it widens
                            let (ad, sl) = if slope > 0.0 { (a, slope) } else { (mul(a, -1.0), -slope) };
                            let tm = (tmin + tmax) / 2.0;
                            let half = sl.atan();
                            let out = |p: V3| unit(sub(radial(p), mul(ad, sl)));
                            new = facing(&out).map(|rev| (Surf::Cone { o: add(o, mul(a, tm)), a: ad, r: r0 + slope * tm, half }, rev));
                        }
                    }
                }
            }
            // (rounds only: a thread's free-form end or flank patch can fit a plane, cylinder
            // or cone, and is the thread's)
            let Some((surf, rev)) = new.filter(|(sf, _)| matches!(sf, Surf::Torus { .. })) else { continue };
            if let Surf::Cyl { o: co, a: ca, .. } = surf {
                let ts: Vec<f64> = pts.iter().map(|p| dot(sub(*p, co), ca)).collect();
                f.ax = (ts.iter().copied().fold(f64::INFINITY, f64::min), ts.iter().copied().fold(f64::NEG_INFINITY, f64::max));
            }
            if !matches!(surf, Surf::Plane { .. }) {
                // the way round the face goes: all but the widest gap between its points
                let h = if a[0].abs() < 0.9 { [1.0, 0.0, 0.0] } else { [0.0, 1.0, 0.0] };
                let u = unit(sub(h, mul(a, dot(h, a))));
                let w = cross(a, u);
                let mut ang: Vec<f64> = pts
                    .iter()
                    .map(|p| {
                        let r = radial(*p);
                        dot(r, w).atan2(dot(r, u))
                    })
                    .collect();
                ang.sort_by(|x, y| x.total_cmp(y));
                let tau = 2.0 * std::f64::consts::PI;
                let mut gap = tau - (ang[ang.len() - 1] - ang[0]);
                for k in 1..ang.len() {
                    gap = gap.max(ang[k] - ang[k - 1]);
                }
                f.sweep = tau - gap;
            }
            if std::env::var_os("F3DCONVERT_DEBUG").is_some() {
                eprintln!("free-form face {} is {:?} (reversed {rev})", f.id, surf);
            }
            f.refit = true;
            f.surf = surf;
            f.reversed = rev;
            break;
        }
    }
}

/// The circle through (t, r) points, least squares: centre, radius and the worst miss.
fn circle_fit(p: &[(f64, f64)]) -> Option<([f64; 2], f64, f64)> {
    let n = p.len() as f64;
    let (mx, my) = (p.iter().map(|q| q.0).sum::<f64>() / n, p.iter().map(|q| q.1).sum::<f64>() / n);
    let (mut suu, mut svv, mut suv, mut suuu, mut svvv, mut suvv, mut svuu) = (0.0, 0.0, 0.0, 0.0, 0.0, 0.0, 0.0);
    for q in p {
        let (u, v) = (q.0 - mx, q.1 - my);
        suu += u * u;
        svv += v * v;
        suv += u * v;
        suuu += u * u * u;
        svvv += v * v * v;
        suvv += u * v * v;
        svuu += v * u * u;
    }
    let det = suu * svv - suv * suv;
    if det.abs() < 1e-18 {
        return None;
    }
    let (b1, b2) = (0.5 * (suuu + suvv), 0.5 * (svvv + svuu));
    let uc = (b1 * svv - b2 * suv) / det;
    let vc = (suu * b2 - suv * b1) / det;
    let c = [uc + mx, vc + my];
    let r = (uc * uc + vc * vc + (suu + svv) / n).sqrt();
    let worst = p.iter().map(|q| ((q.0 - c[0]).hypot(q.1 - c[1]) - r).abs()).fold(0.0, f64::max);
    Some((c, r, worst))
}

/// r = r0 + slope t through (t, r) points: slope, r0 and the worst miss.
fn cone_fit(p: &[(f64, f64)]) -> Option<(f64, f64, f64)> {
    let n = p.len() as f64;
    let (mt, mr) = (p.iter().map(|q| q.0).sum::<f64>() / n, p.iter().map(|q| q.1).sum::<f64>() / n);
    let stt: f64 = p.iter().map(|q| (q.0 - mt).powi(2)).sum();
    if stt < 1e-12 {
        return None;
    }
    let slope = p.iter().map(|q| (q.0 - mt) * (q.1 - mr)).sum::<f64>() / stt;
    let r0 = mr - slope * mt;
    let worst = p.iter().map(|q| (q.1 - (r0 + slope * q.0)).abs()).fold(0.0, f64::max);
    Some((slope, r0, worst))
}

/// The round tangent at both ends of a profile of (t, r) points with their normals: the ends
/// are the two points furthest apart, the centre where the lines along their normals cross.
/// Centre, radius and the worst miss.
fn tangent_round(p: &[(f64, f64)], n: &[(f64, f64)]) -> Option<([f64; 2], f64, f64)> {
    let (mut ia, mut ib, mut far) = (0, 0, -1.0);
    for i in 0..p.len() {
        for j in i + 1..p.len() {
            let d = (p[i].0 - p[j].0).hypot(p[i].1 - p[j].1);
            if d > far {
                (ia, ib, far) = (i, j, d);
            }
        }
    }
    let (a, b, na, nb) = (p[ia], p[ib], n[ia], n[ib]);
    // a + s na = b + u nb
    let det = na.0 * (-nb.1) - na.1 * (-nb.0);
    if det.abs() < 1e-9 {
        return None;
    }
    let (rx, ry) = (b.0 - a.0, b.1 - a.1);
    let s = (rx * (-nb.1) - ry * (-nb.0)) / det;
    let c = [a.0 + na.0 * s, a.1 + na.1 * s];
    let (ra, rb) = ((c[0] - a.0).hypot(c[1] - a.1), (c[0] - b.0).hypot(c[1] - b.1));
    if (ra - rb).abs() > 0.01 {
        return None;
    }
    let r = (ra + rb) / 2.0;
    let worst = p.iter().map(|q| ((q.0 - c[0]).hypot(q.1 - c[1]) - r).abs()).fold(0.0, f64::max);
    Some((c, r, worst))
}
