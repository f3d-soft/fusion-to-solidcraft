//! "View part": what the file list's card shows of a Fusion file before it is converted.
//! Fusion's own picture of the design when the file carries one (Previews/big.png), and a
//! display mesh of every body in its assembled place, from cadmpeg's decode and its
//! tessellator, for the card's turnable 3D view.

use std::collections::{HashMap, HashSet};
use std::io::{Cursor, Read};
use std::path::Path;
use std::time::Duration;

use cadmpeg_ir::ids::{BodyId, ProductDefinitionId};
use cadmpeg_ir::topology::BodyKind;
use cadmpeg_ir::CadIr;
use cadmpeg_registry::Format;
use cadmpeg_tessellate::{Options, Tessellator};
use serde_json::{json, Value};

/// Row-major 3x4 affine transform.
type M = [[f64; 4]; 3];
const ID: M = [[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0]];

fn mul(a: &M, b: &M) -> M {
    let mut r = [[0.0; 4]; 3];
    for i in 0..3 {
        for j in 0..4 {
            r[i][j] = (0..3).map(|k| a[i][k] * b[k][j]).sum::<f64>() + if j == 3 { a[i][3] } else { 0.0 };
        }
    }
    r
}
fn point(m: &M, p: [f64; 3]) -> [f64; 3] {
    [0, 1, 2].map(|i| m[i][0] * p[0] + m[i][1] * p[1] + m[i][2] * p[2] + m[i][3])
}
fn vector(m: &M, v: [f64; 3]) -> [f64; 3] {
    let w = [0, 1, 2].map(|i| m[i][0] * v[0] + m[i][1] * v[1] + m[i][2] * v[2]);
    let n = (w[0] * w[0] + w[1] * w[1] + w[2] * w[2]).sqrt();
    if n > 0.0 { w.map(|c| c / n) } else { w }
}

/// The PNG Fusion saved with the design, if any. For an .f3z, the root design's.
pub fn fusion_picture(path: &Path) -> Option<Vec<u8>> {
    let bytes = std::fs::read(path).ok()?;
    let mut z = zip::ZipArchive::new(Cursor::new(bytes)).ok()?;
    if let Some(p) = picture_in(&mut z) {
        return Some(p);
    }
    // .f3z: Manifest.json names the root member
    let mut manifest = String::new();
    z.by_name("Manifest.json").ok()?.read_to_string(&mut manifest).ok()?;
    let root = serde_json::from_str::<Value>(&manifest).ok()?["root"].as_str()?.to_string();
    let mut inner = Vec::new();
    z.by_name(&root).ok()?.read_to_end(&mut inner).ok()?;
    let mut z = zip::ZipArchive::new(Cursor::new(inner)).ok()?;
    picture_in(&mut z)
}

fn picture_in<R: Read + std::io::Seek>(z: &mut zip::ZipArchive<R>) -> Option<Vec<u8>> {
    let names: Vec<String> = z.file_names().filter(|n| n.ends_with("Previews/big.png") || n.ends_with("Previews/small.png")).map(String::from).collect();
    // the design itself before a CAM or simulation copy, the big picture before the small
    let rank = |n: &String| (!n.starts_with("FusionAssetName"), !n.ends_with("big.png"));
    let best = names.iter().min_by_key(|n| rank(n))?.clone();
    let mut out = Vec::new();
    z.by_name(&best).ok()?.read_to_end(&mut out).ok()?;
    (out.len() > 8 && out.starts_with(b"\x89PNG")).then_some(out)
}

/// Each body with the world transform of every place it is shown: walked down the
/// product structure from the definitions nothing places. `hidden`: the components the design
/// hides too.
fn placements(ir: &CadIr, hidden: bool) -> Vec<(BodyId, M)> {
    let defs: HashMap<&ProductDefinitionId, &cadmpeg_ir::products::ProductDefinition> = ir.model.product_definitions.iter().map(|d| (&d.id, d)).collect();
    let occs: HashMap<_, _> = ir.model.occurrences.iter().map(|o| (&o.id, o)).collect();
    let placed: HashSet<&ProductDefinitionId> = ir.model.occurrences.iter().map(|o| &o.prototype).collect();
    let mut out = Vec::new();
    fn walk<'a>(
        d: &cadmpeg_ir::products::ProductDefinition,
        t: M,
        depth: usize,
        hidden: bool,
        defs: &HashMap<&ProductDefinitionId, &'a cadmpeg_ir::products::ProductDefinition>,
        occs: &HashMap<&cadmpeg_ir::ids::OccurrenceId, &'a cadmpeg_ir::products::Occurrence>,
        out: &mut Vec<(BodyId, M)>,
    ) {
        if depth > 32 || out.len() > 20_000 {
            return;
        }
        for b in &d.bodies {
            out.push((b.clone(), t));
        }
        for oid in &d.occurrences {
            let Some(o) = occs.get(oid) else { continue };
            if o.suppressed == Some(true) || (!hidden && o.visible == Some(false)) {
                continue;
            }
            let Some(p) = defs.get(&o.prototype) else { continue };
            let ot = o.transform.map(|x| x.affine_rows()).unwrap_or(ID);
            walk(p, mul(&t, &ot), depth + 1, hidden, defs, occs, out);
        }
    }
    for d in &ir.model.product_definitions {
        if !placed.contains(&d.id) {
            walk(d, ID, 0, hidden, &defs, &occs, &mut out);
        }
    }
    // bodies no definition owns are shown where they are
    let owned: HashSet<&BodyId> = ir.model.product_definitions.iter().flat_map(|d| d.bodies.iter()).collect();
    for b in &ir.geometry.bodies {
        if !owned.contains(&b.id) {
            out.push((b.id.clone(), ID));
        }
    }
    out
}

const PALETTE: [[u8; 3]; 8] = [
    [158, 171, 189],
    [199, 163, 115],
    [140, 178, 148],
    [184, 143, 153],
    [133, 158, 199],
    [191, 184, 133],
    [153, 148, 191],
    [128, 178, 184],
];

struct Built {
    pos: Vec<f32>,
    nor: Vec<i8>,
    col: Vec<u8>,
    idx: Vec<u32>,
    refused: usize,
    shown: usize,
    lo: [f64; 3],
    hi: [f64; 3],
}

fn build(ir: &CadIr, places: &[(BodyId, M)], faces_of: &HashMap<BodyId, Vec<&cadmpeg_ir::ids::FaceId>>, options: Options) -> Built {
    let bodies: HashMap<_, _> = ir.geometry.bodies.iter().map(|b| (&b.id, b)).collect();
    let mut tess = Tessellator::new(ir, options);
    // a face too fine for the vertex cap (a thread, a knurl) is tried again coarser
    let mut coarse = Tessellator::new(ir, Options { chord: options.chord * 6.0, angle: 0.7, pcurve_tolerance: None, max_vertices: options.max_vertices * 3 });
    // each body's faces meshed once, then placed as many times as it is shown
    let mut meshed: HashMap<&BodyId, Vec<cadmpeg_tessellate::FaceMesh>> = HashMap::new();
    let mut colour_of: HashMap<&BodyId, [u8; 3]> = HashMap::new();
    let mut b = Built { pos: Vec::new(), nor: Vec::new(), col: Vec::new(), idx: Vec::new(), refused: 0, shown: 0, lo: [f64::MAX; 3], hi: [f64::MIN; 3] };
    for (bid, t) in places {
        let Some(body) = bodies.get(bid) else { continue };
        if matches!(body.kind, BodyKind::Wire) {
            continue;
        }
        if b.idx.len() / 3 > 4_000_000 {
            break;
        }
        if !meshed.contains_key(bid) {
            let mut v = Vec::new();
            for f in faces_of.get(bid).map(|v| v.as_slice()).unwrap_or(&[]) {
                match tess.face(f).or_else(|_| coarse.face(f)) {
                    Ok(m) => v.push(m),
                    Err(e) => {
                        b.refused += 1;
                        if std::env::var_os("F3DCONVERT_VIEWLOG").is_some() {
                            eprintln!("refused {f}: {}", format!("{e:?}").chars().take(160).collect::<String>());
                        }
                    }
                }
            }
            meshed.insert(bid, v);
        }
        let n = colour_of.len();
        let c = *colour_of.entry(bid).or_insert(PALETTE[n % PALETTE.len()]);
        let m = mul(t, &body.transform.map(|x| x.affine_rows()).unwrap_or(ID));
        b.shown += 1;
        for fm in &meshed[bid] {
            let base = (b.pos.len() / 3) as u32;
            for (p, q) in fm.positions.iter().zip(&fm.normals) {
                let w = point(&m, [p.x, p.y, p.z]);
                let nn = vector(&m, [q.x, q.y, q.z]);
                for i in 0..3 {
                    b.lo[i] = b.lo[i].min(w[i]);
                    b.hi[i] = b.hi[i].max(w[i]);
                }
                b.pos.extend(w.map(|x| x as f32));
                b.nor.extend(nn.map(|x| (x * 127.0).round() as i8));
                b.col.extend(c);
            }
            for tri in &fm.triangles {
                b.idx.extend(tri.map(|i| base + i as u32));
            }
        }
    }
    b
}

/// The display mesh of every body in place, in millimetres, for the card's WebGL view:
/// base64 little-endian buffers (positions f32 xyz, normals i8 xyz, colours u8 rgb,
/// triangle indices u32), the box, and the body and refused-face counts.
pub fn mesh(ir: &CadIr) -> Value {
    let shell_region: HashMap<_, _> = ir.geometry.shells.iter().map(|s| (&s.id, &s.region)).collect();
    let region_body: HashMap<_, _> = ir.geometry.regions.iter().map(|r| (&r.id, &r.body)).collect();
    let mut faces_of: HashMap<BodyId, Vec<&cadmpeg_ir::ids::FaceId>> = HashMap::new();
    for f in &ir.geometry.faces {
        if let Some(b) = shell_region.get(&f.shell).and_then(|r| region_body.get(r)) {
            faces_of.entry((*b).clone()).or_default().push(&f.id);
        }
    }
    let places = placements(ir, false);
    // a rough pass for the size, then the display pass at a chord of 1/2000 of the
    // diagonal; coarser again if that is more than the card should draw
    let rough = build(ir, &places, &faces_of, Options { chord: 2.0, angle: 0.9, pcurve_tolerance: None, max_vertices: 2_000 });
    let diag = if rough.lo[0] <= rough.hi[0] { (0..3).map(|i| (rough.hi[i] - rough.lo[i]).powi(2)).sum::<f64>().sqrt() } else { 100.0 };
    let mut chord = (diag / 2000.0).clamp(0.01, 5.0);
    let mut b = build(ir, &places, &faces_of, Options { chord, angle: 0.3, pcurve_tolerance: None, max_vertices: 6_000 });
    if std::env::var_os("F3DCONVERT_VIEWLOG").is_some() {
        eprintln!("chord {chord:.3}: {} tris, {} refused, {} bodies, diag {diag:.0}", b.idx.len() / 3, b.refused, b.shown);
    }
    if b.idx.len() / 3 > 1_000_000 {
        chord *= 3.0;
        b = build(ir, &places, &faces_of, Options { chord, angle: 0.45, pcurve_tolerance: None, max_vertices: 3_000 });
    }
    let bytes = |v: Vec<u8>| base64_lite::encode(&v);
    let bbox = if b.lo[0] <= b.hi[0] { json!([b.lo[0], b.lo[1], b.lo[2], b.hi[0], b.hi[1], b.hi[2]]) } else { Value::Null };
    json!({
        "positions": bytes(b.pos.iter().flat_map(|x| x.to_le_bytes()).collect()),
        "normals": bytes(b.nor.iter().map(|&x| x as u8).collect()),
        "colors": bytes(b.col),
        "indices": bytes(b.idx.iter().flat_map(|x| x.to_le_bytes()).collect()),
        "triangles": b.idx.len() / 3,
        "bbox": bbox, "bodies": b.shown, "refused": b.refused, "chord": chord,
    })
}

/// Everything the card shows of one file. The picture comes back even when cadmpeg can't
/// read the file; `error` says why there is no 3D view.
pub fn view(path: &Path, with_mesh: bool, timeout: Duration) -> Value {
    use base64_lite::encode;
    let picture = fusion_picture(path).map(|p| format!("data:image/png;base64,{}", encode(&p)));
    if !with_mesh {
        return json!({ "picture": picture });
    }
    let src = path.to_path_buf();
    match crate::cad::guarded_pub(timeout, move || {
        let doc = crate::cad::load(&src, crate::cad::depth_for(Format::Step))?;
        Ok(mesh(&doc.ir))
    }) {
        Ok(mut m) => {
            m["picture"] = json!(picture);
            m
        }
        Err(e) => json!({ "picture": picture, "error": e }),
    }
}

/// Every place a body of the design is shown: the transform from its component's own frame to
/// the design's, each once. All identity in a design of one component.
pub fn transforms(path: &Path, timeout: Duration) -> Result<Vec<[[f64; 4]; 3]>, String> {
    let src = path.to_path_buf();
    crate::cad::guarded_pub(timeout, move || {
        let doc = crate::cad::load(&src, crate::cad::depth_for(Format::Step))?;
        let mut out: Vec<M> = Vec::new();
        for (_, m) in placements(&doc.ir, false) {
            if !out.iter().any(|x| (0..3).all(|i| (0..4).all(|j| (x[i][j] - m[i][j]).abs() < 1e-9))) {
                out.push(m);
            }
        }
        Ok(out)
    })
}

/// Where the design puts the one body of the component called `name`, one it hides included (a
/// STEP of the design still holds it). None when it is placed more than once.
pub fn place_of(path: &Path, name: &str, timeout: Duration) -> Option<[[f64; 4]; 3]> {
    let (src, name) = (path.to_path_buf(), name.to_string());
    crate::cad::guarded_pub(timeout, move || {
        let doc = crate::cad::load(&src, crate::cad::depth_for(Format::Step))?;
        let solids: HashSet<&BodyId> = doc.ir.geometry.bodies.iter().filter(|b| b.kind == cadmpeg_ir::topology::BodyKind::Solid).map(|b| &b.id).collect();
        let bodies: HashSet<&BodyId> = doc
            .ir
            .model
            .product_definitions
            .iter()
            .filter(|p| p.label.as_deref() == Some(&name) || p.source_name.as_deref() == Some(&name))
            .flat_map(|p| p.bodies.iter())
            .filter(|b| solids.contains(b))
            .collect();
        let at: Vec<M> = placements(&doc.ir, true).into_iter().filter(|(b, _)| bodies.contains(b)).map(|(_, m)| m).collect();
        match at.as_slice() {
            [one] => Ok(*one),
            _ => Err("not placed once".into()),
        }
    })
    .ok()
}

/// A transform applied to a point.
pub fn place(m: &[[f64; 4]; 3], p: [f64; 3]) -> [f64; 3] {
    point(m, p)
}

/// Base64 without another crate.
mod base64_lite {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    pub fn encode(b: &[u8]) -> String {
        let mut s = String::with_capacity(b.len().div_ceil(3) * 4);
        for c in b.chunks(3) {
            let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
            s.push(T[(n >> 18) as usize & 63] as char);
            s.push(T[(n >> 12) as usize & 63] as char);
            s.push(if c.len() > 1 { T[(n >> 6) as usize & 63] as char } else { '=' });
            s.push(if c.len() > 2 { T[n as usize & 63] as char } else { '=' });
        }
        s
    }
}
