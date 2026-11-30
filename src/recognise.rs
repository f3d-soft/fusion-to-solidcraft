//! Native rebuild: reads a solid's faces and works out SolidCraft features that make it
//! again, as a machinist would: the stock (a block, or a round bar), every hole as a
//! cylinder cut, and every straight-walled pocket, slot or boss as a sketch extruded
//! into the stock. Fusion's modelled threads (free-form flank faces round a hole) are
//! read as the thread on that hole: the hole is cut at its tap-drill size and named for
//! the thread.
//!
//! Anything it doesn't recognise is refused with the reason, and the file is imported
//! instead. What it does recognise is built and then checked against the original
//! (verify.rs), so a wrong guess also ends in the import, never in a wrong part.

use std::f64::consts::PI;

use serde_json::{json, Value};

use crate::brep::*;

const TOL: f64 = 1e-3;
const ANG: f64 = 1e-4;

#[derive(Debug)]
pub enum Stock {
    /// A block with its edges along e[0], e[1], e[2]; min and max in those coordinates.
    Box { min: V3, max: V3, e: [V3; 3] },
    /// A turned part: a half-profile in (along the axis, radius), revolved about the axis
    /// through `f` along `d`; `u` is the sketch's y direction.
    /// `prisms`: flat-sided sections (a hex head, a square, flats), cut after the revolve.
    /// `outer_thread`: a modelled external thread's faces, the material its grooves take
    /// and its major radii.
    Turned { f: V3, d: V3, u: V3, ents: Vec<Ent>, prisms: Vec<Prism>, outer_thread: Option<(Vec<usize>, f64, Vec<f64>)> },
    /// A plate, lever or link: flat sections stacked along d, each from t0 to t1 (along d
    /// from the world's origin), its outline drawn in (u, d x u).
    Plate { d: V3, u: V3, slabs: Vec<(f64, f64, Vec<Ent>)> },
}

/// A cut across a turned part's axis, from t0 to t1 along it: the outline (in the sketch
/// frame u, d x u) is the material taken away, round a hex or square or beyond a flat.
#[derive(Debug)]
pub struct Prism {
    pub t0: f64,
    pub t1: f64,
    pub ents: Vec<Ent>,
    pub name: String,
}

#[derive(Debug)]
pub struct Hole {
    pub start: V3,
    pub dir: V3,
    pub r: f64,
    pub len: f64,
    pub thread: Option<String>,
}

#[derive(Debug, Clone)]
pub enum Ent {
    Line([f64; 2], [f64; 2]),
    Arc { s: [f64; 2], e: [f64; 2], m: [f64; 2] },
    Circle { c: [f64; 2], r: f64 },
}

#[derive(Debug)]
pub struct Pocket {
    pub origin: V3,
    pub x: V3,
    pub y: V3,
    pub ents: Vec<Ent>,
    pub depth: f64,
    pub boss: bool,
}

#[derive(Debug)]
pub struct Plan {
    pub stock: Stock,
    pub pockets: Vec<Pocket>,
    pub holes: Vec<Hole>,
    /// How much more a modelled thread's grooves take out than its tap-drill hole.
    pub thread_volume: f64,
    /// Faces belonging to modelled threads, left out when the rebuild is compared.
    pub thread_faces: Vec<usize>,
    pub thread_radii: Vec<(V3, V3, f64)>,
    /// Small edge breaks left off (made sharp), left out when the rebuild is compared.
    pub ignored_faces: Vec<usize>,
    /// The material they took off, which the sharp rebuild keeps.
    pub break_volume: f64,
    /// How many there were.
    pub breaks: usize,
    /// The largest break left off (mm), 0 with none.
    pub break_size: f64,
    /// Corners cut flat where three chamfers meet: a point on each and its outward normal.
    pub corner_cuts: Vec<(V3, V3, f64)>,
    /// Rounded outside edges, made sharp and then filleted.
    pub fillets: Vec<Fillet>,
    /// Flat-chamfered edges, made sharp and then chamfered.
    pub chamfers: Vec<Chamfer>,
}

/// A flat chamfer between two flat faces: how far it cuts back along each (`first` along
/// the face that faces up most, as SolidCraft's Chamfer reads it) and a point on the sharp
/// edge it replaces.
#[derive(Debug, Clone)]
pub struct Chamfer {
    pub first: f64,
    pub second: f64,
    pub at: V3,
    pub face: usize,
    /// The two faces it lies between.
    pub between: (usize, usize),
    /// Which pass it is cut in: after the chamfers whose faces it lies between, and with
    /// the chamfers of its size it runs into end to end (one chamfer round a top edge that
    /// turns chamfered corners is cut once the corners are).
    pub pass: usize,
}

/// Each chamfer's pass (see `Chamfer::pass`).
fn chamfer_passes(b: &Brep, ch: &mut [Chamfer]) {
    let of_face = |f: usize, ch: &[Chamfer]| ch.iter().position(|c| c.face == f);
    for _ in 0..ch.len() + 1 {
        let mut changed = false;
        for i in 0..ch.len() {
            let mut p = ch[i].pass;
            for f in [ch[i].between.0, ch[i].between.1] {
                if let Some(j) = of_face(f, ch) {
                    p = p.max(ch[j].pass + 1);
                }
            }
            for &nb in &b.faces[ch[i].face].neighbours {
                if let Some(j) = of_face(nb, ch) {
                    let (ci, cj) = (&ch[i], &ch[j]);
                    let same = (ci.first - cj.first).abs() < 1e-6 && (ci.second - cj.second).abs() < 1e-6;
                    let parent = ci.between.0 == cj.face || ci.between.1 == cj.face || cj.between.0 == ci.face || cj.between.1 == ci.face;
                    if same && !parent {
                        p = p.max(cj.pass);
                    }
                }
            }
            if p != ch[i].pass {
                ch[i].pass = p;
                changed = true;
            }
        }
        if !changed {
            break;
        }
    }
}

/// Flat faces lying between two neighbouring flat faces, their normal between those
/// faces' normals, cutting off the outside edge where the two would meet.
fn edge_chamfers(b: &Brep) -> Vec<Chamfer> {
    let mut out = Vec::new();
    for (i, f) in b.faces.iter().enumerate() {
        let Some((_, nc)) = f.plane_normal() else { continue };
        if f.verts.len() < 3 {
            continue;
        }
        let nbs: Vec<(usize, V3, V3)> = f.neighbours.iter().filter_map(|&k| b.faces[k].plane_normal().map(|(o, n)| (k, o, n))).filter(|x| dot(x.2, nc).abs() < 1.0 - ANG).collect();
        let mut best: Option<(f64, Chamfer)> = None;
        for x in 0..nbs.len() {
            for y in x + 1..nbs.len() {
                let ((ka, oa, na), (kb, ob, nb)) = (nbs[x], nbs[y]);
                let c = dot(na, nb);
                if c.abs() > 1.0 - ANG {
                    continue;
                }
                // nc = alpha na + beta nb, both positive
                let (pa, pb) = (dot(nc, na), dot(nc, nb));
                let det = 1.0 - c * c;
                let (alpha, beta) = ((pa - c * pb) / det, (pb - c * pa) / det);
                let res = norm(sub(nc, add(mul(na, alpha), mul(nb, beta))));
                if res > 1e-3 || alpha < 0.05 || beta < 0.05 {
                    continue;
                }
                // the sharp edge: both planes' line
                let dl = unit(cross(na, nb));
                let (ha, hb) = (dot(oa, na), dot(ob, nb));
                let k1 = (ha - hb * c) / det;
                let k2 = (hb - ha * c) / det;
                let lp = add(mul(na, k1), mul(nb, k2));
                let to_line = |p: V3| {
                    let v = sub(p, lp);
                    norm(sub(v, mul(dl, dot(v, dl))))
                };
                let on_a: Vec<f64> = f.verts.iter().filter(|p| (dot(**p, na) - ha).abs() < TOL).map(|p| to_line(*p)).collect();
                let on_b: Vec<f64> = f.verts.iter().filter(|p| (dot(**p, nb) - hb).abs() < TOL).map(|p| to_line(*p)).collect();
                if on_a.len() < 2 || on_b.len() < 2 {
                    continue;
                }
                let sa = on_a.iter().sum::<f64>() / on_a.len() as f64;
                let sb = on_b.iter().sum::<f64>() / on_b.len() as f64;
                // narrow beside the faces either side (a hexagon's flat lies between its
                // neighbours as a chamfer would, but is as wide as they are)
                let width = |k: usize| b.faces[k].verts.iter().map(|p| to_line(*p)).fold(0.0, f64::max);
                if sa > 0.5 * width(ka) || sb > 0.5 * width(kb) {
                    continue;
                }
                // a straight cut, its sharp edge outside the material, not too big
                if on_a.iter().chain(on_b.iter()).any(|d| (d - if on_a.contains(d) { sa } else { sb }).abs() > 0.01) || sa > 5.0 || sb > 5.0 || dot(sub(lp, f.verts[0]), nc) <= 0.0 {
                    continue;
                }
                let cen = mul(f.verts.iter().fold([0.0; 3], |a, p| add(a, *p)), 1.0 / f.verts.len() as f64);
                let at = add(lp, mul(dl, dot(sub(cen, lp), dl)));
                let (first, second) = if na[2] >= nb[2] { (sa, sb) } else { (sb, sa) };
                if best.as_ref().map(|bst| res < bst.0).unwrap_or(true) {
                    best = Some((res, Chamfer { first, second, at, face: i, between: (ka, kb), pass: 0 }));
                }
            }
        }
        if let Some((_, ch)) = best {
            out.push(ch);
        }
    }
    out
}

/// A rounded edge between two flat faces: its radius and a point on the sharp edge it
/// replaces.
#[derive(Debug, Clone)]
pub struct Fillet {
    pub r: f64,
    pub at: V3,
    pub face: usize,
    /// An inside corner (material added), as at a slot's floor.
    pub concave: bool,
}

/// Outside cylinders tangent to two flat faces either side: rounded edges.
fn edge_fillets(b: &Brep) -> Vec<Fillet> {
    let mut out = Vec::new();
    for (i, f) in b.faces.iter().enumerate() {
        let Surf::Cyl { o, a, r } = f.surf else { continue };
        if f.sweep > PI * 0.99 {
            continue;
        }
        // outside: the axis is r inside both faces; inside: r in front of them
        let side = if f.reversed { -1.0 } else { 1.0 };
        let mut sides: Vec<(V3, f64)> = Vec::new();
        for &nb in &f.neighbours {
            if let Some((po, n)) = b.faces[nb].plane_normal() {
                if dot(n, a).abs() < ANG && (dot(sub(o, po), n) + side * r).abs() < TOL && !sides.iter().any(|(m, _)| norm(sub(*m, n)) < ANG * 10.0) {
                    sides.push((n, dot(po, n)));
                }
            }
        }
        if sides.len() != 2 {
            continue;
        }
        let (n1, n2) = (sides[0].0, sides[1].0);
        let c = add(o, mul(a, (f.ax.0 + f.ax.1) / 2.0));
        let k = r / (1.0 + dot(n1, n2));
        out.push(Fillet { r, at: add(c, mul(add(n1, n2), side * k)), face: i, concave: f.reversed });
    }
    out
}

/// A hole's axis line: (unit direction with a fixed sign, foot point).
#[derive(Clone, Copy, Debug)]
struct Line {
    d: V3,
    f: V3,
}
impl Line {
    fn of(o: V3, a: V3) -> Line {
        let d = canon_dir(a);
        Line { d, f: line_foot(o, d) }
    }
    fn same(&self, o: &Line) -> bool {
        norm(sub(self.d, o.d)) < ANG * 10.0 && dist(self.f, o.f) < 5.0 * TOL
    }
    fn t(&self, p: V3) -> f64 {
        dot(sub(p, self.f), self.d)
    }
    fn dist(&self, p: V3) -> f64 {
        let v = sub(p, self.f);
        norm(sub(v, mul(self.d, dot(v, self.d))))
    }
}

#[derive(Debug)]
struct Group {
    line: Line,
    r: f64,
    t0: f64,
    t1: f64,
    sweep: f64,
    faces: Vec<usize>,
}

fn principal(n: V3) -> Option<(usize, f64)> {
    (0..3).find(|&i| (n[i].abs() - 1.0).abs() < ANG).map(|i| (i, n[i].signum()))
}

fn to_frame(e: &[V3; 3], p: V3) -> V3 {
    [dot(p, e[0]), dot(p, e[1]), dot(p, e[2])]
}
fn from_frame(e: &[V3; 3], q: V3) -> V3 {
    add(add(mul(e[0], q[0]), mul(e[1], q[1])), mul(e[2], q[2]))
}

fn find_box(b: &Brep, bb: [f64; 6]) -> Option<(Stock, Vec<usize>)> {
    // A block: flat faces on all six sides. Its edges run along the world axes, or along
    // its own largest flat face and one square to it (a part turned in an assembly).
    let mut frames: Vec<[V3; 3]> = vec![[[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]]];
    let mut planes: Vec<(f64, V3)> = b.faces.iter().filter_map(|f| f.plane_normal().map(|(_, n)| (f.area, canon_dir(n)))).collect();
    planes.sort_by(|a, b| b.0.total_cmp(&a.0));
    if let Some(&(_, n1)) = planes.first() {
        if let Some(&(_, n2)) = planes.iter().find(|(_, n)| dot(*n, n1).abs() < ANG) {
            frames.push([n1, n2, cross(n1, n2)]);
        }
    }
    for (fi, e) in frames.iter().enumerate() {
        let (mut mn, mut mx) = ([f64::INFINITY; 3], [f64::NEG_INFINITY; 3]);
        if fi == 0 {
            mn = [bb[0], bb[1], bb[2]];
            mx = [bb[3], bb[4], bb[5]];
        } else {
            for f in &b.faces {
                for p in &f.verts {
                    let q = to_frame(e, *p);
                    for k in 0..3 {
                        mn[k] = mn[k].min(q[k]);
                        mx[k] = mx[k].max(q[k]);
                    }
                }
            }
        }
        let mut on_side = vec![Vec::new(); 6];
        for (i, f) in b.faces.iter().enumerate() {
            if let Some((o, n)) = f.plane_normal() {
                if let Some(k) = (0..3).find(|&k| dot(n, e[k]).abs() > 1.0 - ANG) {
                    let h = dot(o, e[k]);
                    let side = if dot(n, e[k]) > 0.0 { k + 3 } else { k };
                    let want = if side >= 3 { mx[k] } else { mn[k] };
                    if (h - want).abs() < TOL {
                        on_side[side].push(i);
                    }
                }
            }
        }
        if on_side.iter().all(|v| !v.is_empty()) {
            return Some((Stock::Box { min: mn, max: mx, e: *e }, on_side.concat()));
        }
    }
    None

}

/// Where a line enters and leaves the stock, as parameters along it.
fn stock_span(stock: &Stock, l: &Line) -> Option<(f64, f64)> {
    let (min, max, e) = match stock {
        Stock::Box { min, max, e } => (*min, *max, *e),
        Stock::Turned { f, d, ents, .. } => {
            // where it meets the part's largest diameter (a line along the axis: none)
            let big = ents
                .iter()
                .map(|e| match e {
                    Ent::Line(a, b) => a[1].max(b[1]),
                    Ent::Arc { s, e, m } => s[1].max(e[1]).max(m[1]),
                    Ent::Circle { c, r } => c[1] + r,
                })
                .fold(0.0, f64::max);
            let perp = |v: V3| sub(v, mul(*d, dot(v, *d)));
            let (a, bv) = (perp(sub(l.f, *f)), perp(l.d));
            let (qa, qb, qc) = (dot(bv, bv), 2.0 * dot(a, bv), dot(a, a) - big * big);
            if qa < 1e-9 {
                return None;
            }
            let disc = qb * qb - 4.0 * qa * qc;
            if disc < 0.0 {
                return None;
            }
            let sq = disc.sqrt();
            return Some(((-qb - sq) / (2.0 * qa), (-qb + sq) / (2.0 * qa)));
        }
        Stock::Plate { d, slabs, .. } => {
            let k = dot(l.d, *d);
            if k.abs() < 1.0 - ANG {
                return None;
            }
            let lo = slabs.iter().map(|s| s.0).fold(f64::INFINITY, f64::min);
            let hi = slabs.iter().map(|s| s.1).fold(f64::NEG_INFINITY, f64::max);
            let (a, b2) = ((lo - dot(l.f, *d)) / k, (hi - dot(l.f, *d)) / k);
            return Some((a.min(b2), a.max(b2)));
        }
    };
    let l = &Line { d: to_frame(&e, l.d), f: to_frame(&e, l.f) };
    let (mut lo, mut hi) = (f64::NEG_INFINITY, f64::INFINITY);
    for i in 0..3 {
        if l.d[i].abs() < 1e-12 {
            if l.f[i] < min[i] - TOL || l.f[i] > max[i] + TOL {
                return None;
            }
        } else {
            let a = (min[i] - l.f[i]) / l.d[i];
            let b = (max[i] - l.f[i]) / l.d[i];
            lo = lo.max(a.min(b));
            hi = hi.min(a.max(b));
        }
    }
    (lo <= hi).then_some((lo, hi))
}

pub fn thread_name(major_d: f64, specs: &[(f64, String)]) -> String {
    if let Some((_, n)) = specs.iter().find(|(d, _)| (d - major_d).abs() < 0.02) {
        return n.clone();
    }
    const INCH: [(f64, &str); 14] = [
        (0.060, "#0-80 UNF"), (0.073, "#1-64 UNC"), (0.086, "#2-56 UNC"), (0.099, "#3-48 UNC"), (0.112, "#4-40 UNC"),
        (0.125, "#5-40 UNC"), (0.138, "#6-32 UNC"), (0.164, "#8-32 UNC"), (0.190, "#10-24 UNC"), (0.216, "#12-24 UNC"),
        (0.25, "1/4-20 UNC"), (0.3125, "5/16-18 UNC"), (0.375, "3/8-16 UNC"), (0.5, "1/2-13 UNC"),
    ];
    for (d, n) in INCH {
        if (d * 25.4 - major_d).abs() < 0.02 {
            return n.to_string();
        }
    }
    for m in [1.6, 2.0, 2.5, 3.0, 4.0, 5.0, 6.0, 8.0, 10.0, 12.0, 16.0, 20.0] {
        if (m - major_d).abs() < 0.02 {
            return format!("M{m}");
        }
    }
    format!("thread {major_d:.3} mm")
}

/// Small edge breaks (deburring chamfers and rounds) to leave off: the faces, their
/// volume, and the hole-mouth chamfers as (axis line, from, to) along it.
#[derive(Default)]
struct Breaks {
    faces: Vec<usize>,
    volume: f64,
    cones: Vec<(Line, f64, f64)>,
    /// Corners where three chamfers meet, cut flat after them.
    made: Vec<usize>,
    size: f64,
}

/// With `breaks` > 0: flat chamfers and rounds on outside edges, and chamfers round the
/// mouth of a hole (a short cone inside it), no bigger than `breaks` mm either way, are
/// left off. They have no bearing on the part; the rebuild has sharp edges there.
pub fn plan(b: &Brep, bbox: [f64; 6], thread_specs: &[(f64, String)], breaks: f64) -> Result<Plan, String> {
    if b.bodies != 1 {
        return Err(format!("{} bodies (native rebuild takes one solid)", b.bodies));
    }
    // A block first; a part that isn't one as a block (a square nut with chamfered corners)
    // may still be one turned, with flats.
    let mut fillets = edge_fillets(b);
    let mut chamfers = edge_chamfers(b);
    let mut brk = Breaks::default();
    let known: Vec<usize> = fillets.iter().map(|f| f.face).collect();
    if breaks > 0.0 {
        let lim = breaks + 1e-4;
        chamfers.retain(|c| {
            if c.first <= lim && c.second <= lim {
                brk.size = lim;
                let len = b.faces[c.face].area / c.first.hypot(c.second).max(1e-9);
                brk.faces.push(c.face);
                brk.volume += 0.5 * c.first * c.second * len;
                false
            } else {
                true
            }
        });
        fillets.retain(|f| {
            if f.r <= lim && !f.concave {
                brk.size = lim;
                let len = b.faces[f.face].area / (0.5 * PI * f.r).max(1e-9);
                brk.faces.push(f.face);
                brk.volume += (1.0 - PI / 4.0) * f.r * f.r * len;
                false
            } else {
                true
            }
        });
        for (i, f) in b.faces.iter().enumerate() {
            if brk.faces.contains(&i) {
                continue;
            }
            let size = match f.surf {
                // a chamfer round a round edge: inside a hole's mouth, or on an outside edge
                Surf::Cone { o, a, half, .. } => {
                    let axial = (f.ax.1 - f.ax.0).abs();
                    let radial = axial * half.tan();
                    if axial > 0.0 && axial <= lim && radial <= lim {
                        if f.reversed {
                            let line = Line::of(o, a);
                            let (p0, p1) = (add(o, mul(a, f.ax.0)), add(o, mul(a, f.ax.1)));
                            let (t0, t1) = (line.t(p0), line.t(p1));
                            brk.cones.push((line, t0.min(t1), t0.max(t1)));
                        }
                        Some(axial.min(radial))
                    } else {
                        None
                    }
                }
                // a small round on a round edge, where rounds meet at a corner, or along any edge
                Surf::Torus { minor, .. } if minor <= lim => Some(minor),
                Surf::Sphere { r, .. } if r <= lim => Some(r),
                Surf::Cyl { r, .. } if r <= lim && f.sweep < 2.0 * PI - 0.05 && !known.contains(&i) => Some(r),
                // a flat break beside a round face: a thin strip
                Surf::Plane { .. } if f.neighbours.len() >= 2 && {
                    let bb = f.bbox;
                    let diag = ((bb[3] - bb[0]).powi(2) + (bb[4] - bb[1]).powi(2) + (bb[5] - bb[2]).powi(2)).sqrt();
                    diag.is_finite() && diag > 0.0 && f.area / diag <= 0.75 * lim
                } => Some(lim),
                _ => None,
            };
            if let Some(sz) = size {
                brk.faces.push(i);
                brk.volume += f.area * sz * 0.5;
                brk.size = lim;
            }
        }
        // free-form patches where small rounds meet, among the breaks
        for (i, f) in b.faces.iter().enumerate() {
            if let Surf::Other(_) = f.surf {
                let bb = f.bbox;
                let big = (0..3).map(|k| bb[k + 3] - bb[k]).fold(0.0, f64::max);
                if big.is_finite() && big <= 2.0 * lim && f.neighbours.iter().any(|n| brk.faces.contains(n)) {
                    brk.faces.push(i);
                    brk.volume += f.area * lim * 0.5;
                }
            }
        }
        if std::env::var_os("F3DCONVERT_DEBUG").is_some() {
            eprintln!("edge breaks left off: {} faces, {:.3} mm3", brk.faces.len(), brk.volume);
        }
    }
    chamfer_passes(b, &mut chamfers);
    for (i, f) in b.faces.iter().enumerate() {
        if f.plane_normal().is_some() && f.neighbours.len() == 3 && !brk.faces.contains(&i) && !chamfers.iter().any(|c| c.face == i)
            && f.neighbours.iter().all(|n| b.faces[*n].area > f.area)
            && f.neighbours.iter().all(|n| chamfers.iter().any(|c| c.face == *n) || brk.faces.contains(n))
        {
            brk.made.push(i);
        }
    }
    let brk = &brk;
    if std::env::var_os("F3DCONVERT_DEBUG").is_some() {
        for c in &chamfers {
            eprintln!("chamfer face {} ({}, {}) at {:?}", c.face, c.first, c.second, c.at);
        }
    }
    let slack = fillets.iter().map(|f| f.r).chain(chamfers.iter().map(|c| c.first.max(c.second))).fold(0.0, f64::max);
    let mut first: Option<String> = None;
    if let Some(st) = find_box(b, bbox) {
        match plan_on(b, st, thread_specs, &fillets, &chamfers, brk) {
            Ok(p) => return Ok(p),
            Err(e) => first = Some(e),
        }
    }
    // each axis a turned part could have, the likeliest first, until one plans
    let mut tfirst: Option<String> = None;
    for axis in turned_axes(b)? {
        match turned_on(b, axis, slack).and_then(|st| plan_on(b, st, thread_specs, &fillets, &chamfers, brk)) {
            Ok(p) => return Ok(p),
            Err(e) => {
                if std::env::var_os("F3DCONVERT_DEBUG").is_some() {
                    eprintln!("axis {:?} {:?}: {e}", axis.d, axis.f);
                }
                if tfirst.is_none() {
                    tfirst = Some(e);
                }
            }
        }
    }
    // a plate, lever or link: flat sections stacked along one direction
    let skip: Vec<usize> = fillets.iter().map(|f| f.face).chain(chamfers.iter().map(|c| c.face)).chain(brk.faces.iter().copied()).collect();
    for d in plate_dirs(b) {
        match plate_on(b, d, &skip).and_then(|st| plan_on(b, st, thread_specs, &fillets, &chamfers, brk)) {
            Ok(p) => return Ok(p),
            Err(e) => {
                if std::env::var_os("F3DCONVERT_DEBUG").is_some() {
                    eprintln!("plate along {:?}: {e}", d);
                }
                if tfirst.is_none() {
                    tfirst = Some(e);
                }
            }
        }
    }
    Err(first.or(tfirst).unwrap_or_else(|| "not machined from a block or turned on a lathe (no stock found)".into()))
}

fn plan_on(b: &Brep, st: (Stock, Vec<usize>), thread_specs: &[(f64, String)], fillets: &[Fillet], chamfers: &[Chamfer], brk: &Breaks) -> Result<Plan, String> {
    let (stock, stock_faces) = st;
    let n = b.faces.len();
    let mut used = vec![false; n];
    for &i in &stock_faces {
        used[i] = true;
    }
    // (corners cut flat where three chamfers meet: on a block only)
    let made: Vec<usize> = if matches!(stock, Stock::Box { .. }) { brk.made.clone() } else { Vec::new() };
    for &i in brk.faces.iter().chain(made.iter()) {
        used[i] = true;
    }
    // (inside corners of a block's pockets are the pockets' own)
    let turned_stock = matches!(stock, Stock::Turned { .. });
    let fillets: Vec<Fillet> = fillets.iter().filter(|f| !used[f.face] && (turned_stock || !f.concave)).cloned().collect();
    for f in &fillets {
        used[f.face] = true;
    }
    let chamfers: Vec<Chamfer> = chamfers.iter().filter(|c| !used[c.face]).cloned().collect();
    for c in &chamfers {
        used[c.face] = true;
    }

    // Inside cylinders, grouped by axis line and radius.
    // (Two holes on one line, such as blind holes from opposite faces, stay apart: faces
    // join a group only where their lengths meet.)
    let mut pieces: Vec<Group> = Vec::new();
    for (i, f) in b.faces.iter().enumerate() {
        if used[i] {
            continue;
        }
        if let Surf::Cyl { o, a, r } = f.surf {
            if !f.reversed {
                continue; // an outside cylinder: a wall of a boss (pockets below)
            }
            let line = Line::of(o, a);
            let p0 = add(o, mul(a, f.ax.0));
            let p1 = add(o, mul(a, f.ax.1));
            let (t0, t1) = (line.t(p0).min(line.t(p1)), line.t(p0).max(line.t(p1)));
            pieces.push(Group { line, r, t0, t1, sweep: f.sweep, faces: vec![i] });
        }
    }
    pieces.sort_by(|a, b| a.t0.total_cmp(&b.t0));
    let mut groups: Vec<Group> = Vec::new();
    for p in pieces {
        match groups.iter_mut().find(|g| (g.r - p.r).abs() < TOL && g.line.same(&p.line) && p.t0 <= g.t1 + 0.01 && p.t1 >= g.t0 - 0.01) {
            Some(g) => {
                g.t0 = g.t0.min(p.t0);
                g.t1 = g.t1.max(p.t1);
                g.sweep += p.sweep;
                g.faces.extend(p.faces);
            }
            None => groups.push(p),
        }
    }

    // A hole whose mouth chamfer is left off runs on to where the chamfer met the face.
    for (line, c0, c1) in &brk.cones {
        for g in groups.iter_mut().filter(|g| g.line.same(line)) {
            let (a0, a1) = (g.line.t(add(line.f, mul(line.d, *c0))), g.line.t(add(line.f, mul(line.d, *c1))));
            let (a0, a1) = (a0.min(a1), a0.max(a1));
            if (a1 - g.t0).abs() < 0.01 {
                g.t0 = a0;
            }
            if (a0 - g.t1).abs() < 0.01 {
                g.t1 = a1;
            }
        }
    }

    if std::env::var_os("F3DCONVERT_DEBUG").is_some() {
        for g in &groups {
            eprintln!("group r {:.4} d {:?} f {:?} t {:.4}..{:.4} sweep {:.3} faces {}", g.r, g.line.d, g.line.f, g.t0, g.t1, g.sweep, g.faces.len());
        }
    }

    // Modelled threads: free-form faces round a hole's axis.
    let mut thread_faces = Vec::new();
    let mut thread_axes: Vec<Line> = Vec::new();
    for (i, f) in b.faces.iter().enumerate() {
        if used[i] || !matches!(f.surf, Surf::Other(_)) {
            continue;
        }
        let c = f.centre();
        let g = groups
            .iter()
            .filter(|g| {
                let t = g.line.t(c);
                g.line.dist(c) < g.r * 1.6 + TOL && t > g.t0 - 2.0 * g.r && t < g.t1 + 2.0 * g.r
            })
            .min_by(|a, b| a.line.dist(c).total_cmp(&b.line.dist(c)));
        match g {
            Some(g) => {
                thread_faces.push(i);
                used[i] = true;
                if !thread_axes.iter().any(|l| l.same(&g.line)) {
                    thread_axes.push(g.line);
                }
            }
            None => return Err(format!("a {} face that isn't part of a thread (free-form shape)", f.kind())),
        }
    }

    // On a thread's axis the widest partial cylinder is the thread's crest (not cut); the
    // next one in, over the same length, is the tap drill.
    let mut skip = vec![false; groups.len()];
    let mut thread_of: Vec<Option<String>> = vec![None; groups.len()];
    let mut thread_volume = 0.0;
    let mut thread_radii = Vec::new();
    if let Stock::Turned { outer_thread: Some((tf, v, radii)), f, d, .. } = &stock {
        thread_faces.extend(tf.iter().copied());
        thread_volume += v;
        for r in radii {
            thread_radii.push((canon_dir(*d), line_foot(*f, canon_dir(*d)), *r));
        }
    }
    for l in &thread_axes {
        let mut on: Vec<usize> = (0..groups.len()).filter(|&k| groups[k].line.same(l)).collect();
        on.sort_by(|&a, &b| groups[b].r.total_cmp(&groups[a].r));
        for (pos, &k) in on.iter().enumerate() {
            if skip[k] {
                continue;
            }
            let drill = on[pos + 1..]
                .iter()
                .copied()
                .find(|&m| groups[m].t0 < groups[k].t1 - TOL && groups[m].t1 > groups[k].t0 + TOL);
            if let Some(m) = drill {
                skip[k] = true;
                for &fi in &groups[k].faces {
                    thread_faces.push(fi);
                }
                let (rr, r) = (groups[k].r, groups[m].r);
                let len = groups[k].t1.min(groups[m].t1) - groups[k].t0.max(groups[m].t0);
                thread_volume += PI * (rr * rr - r * r) * len * 0.5;
                thread_of[m] = Some(thread_name(2.0 * rr, thread_specs));
                thread_radii.push((groups[k].line.d, groups[k].line.f, rr));
            }
        }
    }

    // Partial cylinders that round off a pocket's corner (tangent to its walls) belong to
    // the pocket; every other inside cylinder is a hole.
    let corner: Vec<bool> = groups
        .iter()
        .enumerate()
        .map(|(k, g)| {
            !skip[k]
                && g.sweep < 2.0 * PI - 0.05
                && g.faces.iter().any(|&fi| {
                    b.faces[fi].neighbours.iter().any(|&nb| match b.faces[nb].plane_normal() {
                        Some((o, nn)) => dot(nn, g.line.d).abs() < ANG && (dot(sub(g.line.f, o), nn).abs() - g.r).abs() < TOL,
                        None => false,
                    })
                })
        })
        .collect();
    // Is a point in another hole's space, or outside the stock?
    let in_void = |p: V3, me: usize| -> bool {
        let outside = match &stock {
            Stock::Box { min, max, e } => {
                let q = to_frame(e, p);
                (0..3).any(|i| q[i] < min[i] - 1e-6 || q[i] > max[i] + 1e-6)
            }
            Stock::Turned { f, d, ents, .. } => {
                let v = sub(p, *f);
                let t = dot(v, *d);
                let r = norm(sub(v, mul(*d, t)));
                !inside(ents, [t, r]) && !near_outline(ents, [t, r])
            }
            Stock::Plate { d, u, slabs } => {
                let t = dot(p, *d);
                let w = cross(*d, *u);
                let q = [dot(p, *u), dot(p, w)];
                match slabs.iter().find(|s| t >= s.0 - 1e-6 && t <= s.1 + 1e-6) {
                    Some(s) => !inside(&s.2, q) && !near_outline(&s.2, q),
                    None => true,
                }
            }
        };
        outside
            || groups.iter().enumerate().any(|(m, g)| {
                m != me && !skip[m] && !corner[m] && {
                    let t = g.line.t(p);
                    g.line.dist(p) < g.r - 1e-4 && t > g.t0 - 1e-4 && t < g.t1 + 1e-4
                }
            })
    };
    let mut holes = Vec::new();
    for (k, g) in groups.iter().enumerate() {
        if skip[k] {
            for &fi in &g.faces {
                used[fi] = true;
            }
            continue;
        }
        if corner[k] {
            continue;
        }
        for &fi in &g.faces {
            used[fi] = true;
        }
        let (mut t0, mut t1) = (g.t0, g.t1);
        // An end that opens onto the outside of the stock runs on past it, so the cut has
        // no face lying on the stock's; an end on a pocket floor runs on a little.
        let span = stock_span(&stock, &g.line);
        let opens = |t: f64, outward: f64| -> bool {
            g.faces.iter().any(|&fi| {
                b.faces[fi].neighbours.iter().any(|&nb| match b.faces[nb].plane_normal() {
                    Some((o, nn)) => {
                        dot(nn, g.line.d).abs() > 1.0 - ANG
                            && (g.line.t(o) - t).abs() < 0.01
                            && dot(nn, g.line.d) * outward > 0.0
                    }
                    None => false,
                })
            })
        };
        if let Some((lo, hi)) = span {
            // (a cross hole meets a turned part's round outside at depths up to its own
            // radius apart round its rim)
            let near = if turned_stock { g.r + 0.01 } else { 0.01 };
            if (t0 - lo).abs() < near {
                t0 -= 1.0;
            } else if opens(t0, -1.0) {
                t0 -= 0.25;
            }
            if (t1 - hi).abs() < near {
                t1 += 1.0;
            } else if opens(t1, 1.0) {
                t1 += 0.25;
            }
        }
        // An end inside another hole (a drilling that breaks into a bore) runs on into it as
        // far as that space reaches, so its flat end doesn't show.
        let (u, v) = {
            let h = if g.line.d[0].abs() < 0.9 { [1.0, 0.0, 0.0] } else { [0.0, 1.0, 0.0] };
            let u = unit(cross(g.line.d, h));
            (u, cross(g.line.d, u))
        };
        let ring_free = |t: f64| -> bool {
            let c = add(g.line.f, mul(g.line.d, t));
            in_void(c, k)
                && (0..24).all(|i| {
                    let a = 2.0 * PI * i as f64 / 24.0;
                    in_void(add(c, add(mul(u, g.r * a.cos()), mul(v, g.r * a.sin()))), k)
                })
        };
        let reach = |t: f64, sign: f64| -> f64 {
            let step = (g.r * 0.1).max(0.01);
            let mut ok = 0.0;
            for i in 1..=40 {
                let dlt = step * i as f64;
                if ring_free(t + sign * dlt) {
                    ok = dlt;
                } else {
                    break;
                }
            }
            ok
        };
        // A tap drill runs the whole length of its thread.
        if thread_of[k].is_some() {
            for (m, h) in groups.iter().enumerate() {
                if skip[m] && h.line.same(&g.line) && h.t0 < g.t1 && h.t1 > g.t0 {
                    if h.t0 < t0 && t0 == g.t0 {
                        t0 = h.t0;
                    }
                    if h.t1 > t1 && t1 == g.t1 {
                        t1 = h.t1;
                    }
                }
            }
        }
        if (t0 - g.t0).abs() < 1e-9 || thread_of[k].is_some() && t0 < g.t0 {
            t0 -= reach(t0, -1.0);
        }
        if (t1 - g.t1).abs() < 1e-9 || thread_of[k].is_some() && t1 > g.t1 {
            t1 += reach(t1, 1.0);
        }
        holes.push(Hole { start: add(g.line.f, mul(g.line.d, t0)), dir: g.line.d, r: g.r, len: t1 - t0, thread: thread_of[k].clone() });
    }

    // Flat faces across a hole's axis and inside its widest radius: its floor, a
    // counterbore's step, the shoulder of a thread.
    let hole_lines: Vec<(Line, f64)> = {
        let mut v: Vec<(Line, f64)> = Vec::new();
        for g in &groups {
            match v.iter_mut().find(|(l, _)| l.same(&g.line)) {
                Some(e) => e.1 = e.1.max(g.r),
                None => v.push((g.line, g.r)),
            }
        }
        v
    };
    for i in 0..n {
        if used[i] {
            continue;
        }
        if let Some((_, nn)) = b.faces[i].plane_normal() {
            let f = &b.faces[i];
            if let Some((l, _)) = hole_lines.iter().find(|(l, r)| dot(nn, l.d).abs() > 1.0 - ANG && !f.verts.is_empty() && f.verts.iter().all(|p| l.dist(*p) < r + 0.01)) {
                used[i] = true;
                if thread_axes.iter().any(|t| t.same(l)) {
                    thread_faces.push(i); // a thread's end or shoulder: the rebuild may not have it
                }
            }
        }
    }

    // What's left: pockets, slots and bosses, one per connected set of faces.
    let mut pockets = Vec::new();
    let mut seen = used.clone();
    for start in 0..n {
        if seen[start] {
            continue;
        }
        let mut comp = vec![start];
        seen[start] = true;
        let mut k = 0;
        while k < comp.len() {
            for &nb in &b.faces[comp[k]].neighbours {
                if !seen[nb] {
                    seen[nb] = true;
                    comp.push(nb);
                }
            }
            k += 1;
        }
        let pk = pocket(b, &stock, &comp);
        if pk.is_err() && std::env::var_os("F3DCONVERT_DEBUG").is_some() {
            for &i in &comp {
                let f = &b.faces[i];
                eprintln!("  recess face {} {}{} area {:.4} centre {:?} {:?}", i, if f.reversed { "inside " } else { "" }, f.kind(), f.area, f.centre().map(|c| (c * 1000.0).round() / 1000.0), f.surf);
            }
        }
        pockets.push(pk?);
    }

    Ok(Plan { stock, pockets, holes, thread_volume, thread_faces, thread_radii, fillets, chamfers, ignored_faces: brk.faces.clone(), break_volume: brk.volume, breaks: brk.faces.len(), break_size: brk.size,
        corner_cuts: made.iter().filter_map(|&i| {
            let f = &b.faces[i];
            let (o, n) = f.plane_normal()?;
            // (the middle of its box, on its plane)
            let c = f.centre();
            let c = sub(c, mul(n, dot(sub(c, o), n)));
            let bb = f.bbox;
            let diag = ((bb[3] - bb[0]).powi(2) + (bb[4] - bb[1]).powi(2) + (bb[5] - bb[2]).powi(2)).sqrt();
            Some((c, n, diag.max(0.1)))
        }).collect() })
}

fn angle(c: [f64; 2], p: [f64; 2]) -> f64 {
    (p[1] - c[1]).atan2(p[0] - c[0])
}

fn pocket(b: &Brep, stock: &Stock, comp: &[usize]) -> Result<Pocket, String> {
    let what = || format!("a recess of {} faces", comp.len());
    // The direction the walls run in: one every face is square to or along.
    let mut cands: Vec<V3> = Vec::new();
    for &i in comp {
        let d = match b.faces[i].surf {
            Surf::Plane { n, .. } => canon_dir(n),
            Surf::Cyl { a, .. } => canon_dir(a),
            Surf::Other(ref k) => return Err(format!("{} has a {k} face", what())),
            ref other => return Err(format!("{} has a {} face", what(), match other { Surf::Cone { .. } => "cone", Surf::Torus { .. } => "torus", _ => "sphere" })),
        };
        if !cands.iter().any(|c| norm(sub(*c, d)) < ANG) {
            cands.push(d);
        }
    }
    let fits = |d: V3| {
        comp.iter().all(|&i| match b.faces[i].surf {
            Surf::Plane { n, .. } => dot(n, d).abs() < ANG || dot(n, d).abs() > 1.0 - ANG,
            Surf::Cyl { a, .. } => dot(a, d).abs() > 1.0 - ANG,
            _ => false,
        })
    };
    let d = cands.into_iter().find(|&d| fits(d) && comp.iter().any(|&i| !matches!(b.faces[i].surf, Surf::Plane { n, .. } if dot(n, d).abs() > 1.0 - ANG)))
        .ok_or_else(|| format!("{} that isn't straight-walled", what()))?;
    let (s0, s1, d) = match stock {
        Stock::Box { min, max, e } => {
            let k = (0..3).find(|&k| dot(d, e[k]).abs() > 1.0 - ANG).ok_or_else(|| format!("{} at an angle to the stock", what()))?;
            (min[k], max[k], e[k])
        }
        Stock::Turned { .. } => return Err(format!("{} in a turned part", what())),
        Stock::Plate { .. } => return Err(format!("{} in a plate", what())),
    };

    // Height range of the walls, to find the open side.
    let (mut h0, mut h1) = (f64::INFINITY, f64::NEG_INFINITY);
    for &i in comp {
        let f = &b.faces[i];
        let is_floor = matches!(f.surf, Surf::Plane { n, .. } if dot(n, d).abs() > 1.0 - ANG);
        if !is_floor {
            for p in &f.verts {
                h0 = h0.min(dot(*p, d));
                h1 = h1.max(dot(*p, d));
            }
        }
    }
    let up = if (h1 - s1).abs() < TOL {
        1.0
    } else if (h0 - s0).abs() < TOL {
        -1.0
    } else {
        return Err(format!("{} that doesn't open onto the outside", what()));
    };
    let nrm = mul(d, up);
    let top = if up > 0.0 { s1 } else { -s0 }; // along nrm
    let bottom = if up > 0.0 { s0 } else { -s1 };

    // Floors: all at one height, facing the opening.
    let mut floor: Option<f64> = None;
    for &i in comp {
        if let Some((o, nn)) = b.faces[i].plane_normal() {
            if dot(nn, d).abs() > 1.0 - ANG {
                if dot(nn, nrm) < 0.0 {
                    return Err(format!("{} with an overhang", what()));
                }
                let h = dot(o, nrm);
                match floor {
                    Some(f) if (f - h).abs() > TOL => return Err(format!("{} with floors at two depths", what())),
                    _ => floor = Some(h),
                }
            }
        }
    }
    let floor_h = floor.unwrap_or(bottom - 1.0);

    // A 2D frame on the opening, normal nrm: x, y = nrm x x.
    let helper = if nrm[0].abs() < 0.9 { [1.0, 0.0, 0.0] } else { [0.0, 1.0, 0.0] };
    let x = unit(cross(helper, nrm));
    let y = cross(nrm, x);
    let p2 = |p: V3| [dot(p, x), dot(p, y)];

    let mut ents: Vec<Ent> = Vec::new();
    let mut wall_normals: Vec<([f64; 2], [f64; 2])> = Vec::new(); // a point on a wall, its 2D normal into the recess
    for &i in comp {
        let f = &b.faces[i];
        match f.surf {
            Surf::Plane { n, .. } if dot(n, d).abs() < ANG => {
                let (_, nn) = f.plane_normal().unwrap();
                let t = cross(nrm, nn);
                let t2 = p2(add(t, [0.0; 3]));
                let pts: Vec<[f64; 2]> = f.verts.iter().map(|p| p2(*p)).collect();
                if pts.is_empty() {
                    return Err(format!("{}: a wall without corners", what()));
                }
                let s = |q: [f64; 2]| q[0] * t2[0] + q[1] * t2[1];
                let a = pts.iter().copied().min_by(|p, q| s(*p).total_cmp(&s(*q))).unwrap();
                let bq = pts.iter().copied().max_by(|p, q| s(*p).total_cmp(&s(*q))).unwrap();
                // project both ends onto the wall's line
                let o2 = pts[0];
                let n2 = p2(nn);
                let on_line = |q: [f64; 2]| {
                    let k = (q[0] - o2[0]) * n2[0] + (q[1] - o2[1]) * n2[1];
                    [q[0] - k * n2[0], q[1] - k * n2[1]]
                };
                let (a, bq) = (on_line(a), on_line(bq));
                if (s(bq) - s(a)).abs() < TOL {
                    return Err(format!("{}: a wall of no length", what()));
                }
                ents.push(Ent::Line(a, bq));
                wall_normals.push(([(a[0] + bq[0]) / 2.0, (a[1] + bq[1]) / 2.0], n2));
            }
            Surf::Plane { .. } => {}
            Surf::Cyl { o, r, .. } => {
                let c = p2(o);
                let mut angs: Vec<f64> = f.verts.iter().map(|p| angle(c, p2(*p))).collect();
                if f.sweep > 2.0 * PI - 0.05 || angs.len() < 2 {
                    ents.push(Ent::Circle { c, r });
                    continue;
                }
                angs.sort_by(|a, b| a.total_cmp(b));
                angs.dedup_by(|a, b| (*a - *b).abs() < 1e-6);
                // the arc covers every corner: it leaves out the widest gap between them
                let mut gap = (angs[0] + 2.0 * PI - angs[angs.len() - 1], angs.len() - 1);
                for w in 0..angs.len() - 1 {
                    let g = angs[w + 1] - angs[w];
                    if g > gap.0 {
                        gap = (g, w);
                    }
                }
                let start = angs[(gap.1 + 1) % angs.len()];
                let end = angs[gap.1];
                let span = (end - start).rem_euclid(2.0 * PI);
                let mid = start + span / 2.0;
                let pt = |a: f64| [c[0] + r * a.cos(), c[1] + r * a.sin()];
                ents.push(Ent::Arc { s: pt(start), e: pt(end), m: pt(mid) });
                // an inside corner's wall faces its centre
                let mid_p = pt(mid);
                let inward = if b.faces[i].reversed { [c[0] - mid_p[0], c[1] - mid_p[1]] } else { [mid_p[0] - c[0], mid_p[1] - c[1]] };
                let l = (inward[0].hypot(inward[1])).max(1e-12);
                wall_normals.push((mid_p, [inward[0] / l, inward[1] / l]));
            }
            _ => {}
        }
    }

    // Close the outline: snap ends that meet, and every end must meet exactly one other.
    let mut ends: Vec<[f64; 2]> = Vec::new();
    for e in &ents {
        match e {
            Ent::Line(a, b) => {
                ends.push(*a);
                ends.push(*b);
            }
            Ent::Arc { s, e, .. } => {
                ends.push(*s);
                ends.push(*e);
            }
            Ent::Circle { .. } => {}
        }
    }
    let mut snapped = ends.clone();
    for i in 0..ends.len() {
        let near: Vec<usize> = (0..ends.len()).filter(|&j| j != i && (ends[i][0] - ends[j][0]).hypot(ends[i][1] - ends[j][1]) < 0.002).collect();
        if near.len() != 1 {
            return Err(format!("{} whose outline doesn't close", what()));
        }
        let j = near[0];
        snapped[i] = [(ends[i][0] + ends[j][0]) / 2.0, (ends[i][1] + ends[j][1]) / 2.0];
    }
    let mut k = 0;
    for e in ents.iter_mut() {
        match e {
            Ent::Line(a, b) => {
                *a = snapped[k];
                *b = snapped[k + 1];
                k += 2;
            }
            Ent::Arc { s, e, .. } => {
                *s = snapped[k];
                *e = snapped[k + 1];
                k += 2;
            }
            Ent::Circle { .. } => {}
        }
    }

    // Recess (walls face into the outline) or boss (walls face out of it)?
    let poly: Vec<[f64; 2]> = {
        let mut p = Vec::new();
        for e in &ents {
            match e {
                Ent::Line(a, b) => {
                    p.push(*a);
                    p.push(*b);
                }
                Ent::Arc { s, e, m } => {
                    p.push(*s);
                    p.push(*m);
                    p.push(*e);
                }
                Ent::Circle { .. } => {}
            }
        }
        p
    };
    let boss = match wall_normals.first() {
        Some((p, nv)) if poly.len() >= 3 => !inside(&ents, [p[0] + nv[0] * 0.01, p[1] + nv[1] * 0.01]),
        Some(_) => !matches!(ents.first(), Some(Ent::Circle { .. })) || comp.iter().any(|&i| !b.faces[i].reversed && matches!(b.faces[i].surf, Surf::Cyl { .. })),
        None => return Err(format!("{} with no walls", what())),
    };
    if boss {
        // the material removed round a boss runs out to the stock's edge, past it
        let Stock::Box { min, max, e } = stock else {
            return Err(format!("{}: a boss on a round bar", what()));
        };
        let corners = [min, max];
        let (mut lo, mut hi) = ([f64::INFINITY; 2], [f64::NEG_INFINITY; 2]);
        for cx in 0..2 {
            for cy in 0..2 {
                for cz in 0..2 {
                    let q = p2(from_frame(e, [corners[cx][0], corners[cy][1], corners[cz][2]]));
                    for t in 0..2 {
                        lo[t] = lo[t].min(q[t]);
                        hi[t] = hi[t].max(q[t]);
                    }
                }
            }
        }
        let (lo, hi) = ([lo[0] - 1.0, lo[1] - 1.0], [hi[0] + 1.0, hi[1] + 1.0]);
        ents.push(Ent::Line(lo, [hi[0], lo[1]]));
        ents.push(Ent::Line([hi[0], lo[1]], hi));
        ents.push(Ent::Line(hi, [lo[0], hi[1]]));
        ents.push(Ent::Line([lo[0], hi[1]], lo));
    }

    // The sketch lies 1 mm outside the stock; the cut runs down to the floor.
    let origin = mul(nrm, top + 1.0);
    Ok(Pocket { origin, x, y, ents, depth: top + 1.0 - floor_h, boss })
}

/// Is a point inside the closed outline (lines and arcs)? Even-odd on a polygon that
/// follows the arcs closely.
fn inside(ents: &[Ent], p: [f64; 2]) -> bool {
    let mut segs: Vec<([f64; 2], [f64; 2])> = Vec::new();
    for e in ents {
        match e {
            Ent::Line(a, b) => segs.push((*a, *b)),
            Ent::Arc { s, e, m } => {
                // circle through s, m, e
                let (ax, ay, bx, by, cx, cy) = (s[0], s[1], m[0], m[1], e[0], e[1]);
                let dd = 2.0 * (ax * (by - cy) + bx * (cy - ay) + cx * (ay - by));
                if dd.abs() < 1e-12 {
                    segs.push((*s, *e));
                    continue;
                }
                let ux = ((ax * ax + ay * ay) * (by - cy) + (bx * bx + by * by) * (cy - ay) + (cx * cx + cy * cy) * (ay - by)) / dd;
                let uy = ((ax * ax + ay * ay) * (cx - bx) + (bx * bx + by * by) * (ax - cx) + (cx * cx + cy * cy) * (bx - ax)) / dd;
                let c = [ux, uy];
                let r = (ax - ux).hypot(ay - uy);
                let a0 = angle(c, *s);
                let am = angle(c, *m);
                let a1 = angle(c, *e);
                let ccw = (am - a0).rem_euclid(2.0 * PI) < (a1 - a0).rem_euclid(2.0 * PI);
                let span = if ccw { (a1 - a0).rem_euclid(2.0 * PI) } else { -(a0 - a1).rem_euclid(2.0 * PI) };
                let steps = 64;
                let mut prev = *s;
                for k in 1..=steps {
                    let a = a0 + span * k as f64 / steps as f64;
                    let q = [ux + r * a.cos(), uy + r * a.sin()];
                    segs.push((prev, q));
                    prev = q;
                }
            }
            Ent::Circle { c, r } => {
                let steps = 32;
                for k in 0..steps {
                    let a = 2.0 * PI * k as f64 / steps as f64;
                    let b2 = 2.0 * PI * (k + 1) as f64 / steps as f64;
                    segs.push(([c[0] + r * a.cos(), c[1] + r * a.sin()], [c[0] + r * b2.cos(), c[1] + r * b2.sin()]));
                }
            }
        }
    }
    let mut inside = false;
    for (a, b) in segs {
        if (a[1] > p[1]) != (b[1] > p[1]) {
            let x = a[0] + (p[1] - a[1]) / (b[1] - a[1]) * (b[0] - a[0]);
            if x > p[0] {
                inside = !inside;
            }
        }
    }
    inside
}

pub(crate) fn r6(v: f64) -> f64 {
    (v * 1e6).round() / 1e6
}
pub(crate) fn p3(v: V3) -> Value {
    json!([r6(v[0]), r6(v[1]), r6(v[2])])
}
pub(crate) fn p2j(v: [f64; 2]) -> Value {
    json!([r6(v[0]), r6(v[1])])
}

pub(crate) fn push_ents(c: &mut Vec<Value>, ents: &[Ent]) {
    for e in ents {
        c.push(match e {
            Ent::Line(a, b) => json!({"command": "sketch.line", "params": {"points": [p2j(*a), p2j(*b)]}}),
            Ent::Arc { s, e, m } => {
                // An arc that hardly bows (a sliver of a round wall) loses its curve to the
                // rounding of three points: given by its centre, worked out here, instead.
                let chord = (e[0] - s[0]).hypot(e[1] - s[1]);
                match circle3(*s, *m, *e) {
                    Some((cc, r)) if chord < r && r - (r * r - chord * chord / 4.0).max(0.0).sqrt() < 1e-3 => {
                        let turn = (m[0] - s[0]) * (e[1] - m[1]) - (m[1] - s[1]) * (e[0] - m[0]);
                        json!({"command": "sketch.arc.center_point", "params": {"center": [cc[0], cc[1]], "start": p2j(*s), "end": p2j(*e), "clockwise": turn < 0.0}})
                    }
                    _ => json!({"command": "sketch.arc.three_point", "params": {"start": p2j(*s), "end": p2j(*e), "through": p2j(*m)}}),
                }
            }
            Ent::Circle { c, r } => json!({"command": "sketch.circle.center", "params": {"center": p2j(*c), "radius": r6(*r)}}),
        });
    }
}

/// The plan as a solidcraft-cli script.
pub fn script(plan: &Plan, body: &str) -> Value {
    let mut c: Vec<Value> = Vec::new();
    match &plan.stock {
        Stock::Box { min, max, e } if e[0][0] == 1.0 && e[1][1] == 1.0 && e[2][2] == 1.0 => c.push(json!({"command": "solid.box", "params": {
            "corner": p3(*min), "length": r6(max[0]-min[0]), "width": r6(max[1]-min[1]), "height": r6(max[2]-min[2]),
            "operation": "new", "name": "Stock", "body_name": body}})),
        Stock::Box { min, max, e } => {
            // a block at an angle: its end drawn on a plane along its edges, extruded
            c.push(json!({"command": "sketch.create", "params": {"plane": {"origin": p3(from_frame(e, *min)), "x_dir": p3(e[0]), "y_dir": p3(e[1])}, "name": "Stock outline"}}));
            c.push(json!({"command": "sketch.rectangle.two_point", "params": {"p0": [0.0, 0.0], "p1": [r6(max[0]-min[0]), r6(max[1]-min[1])]}}));
            c.push(json!({"command": "sketch.finish", "params": {}}));
            c.push(json!({"command": "solid.extrude", "params": {"distance": r6(max[2]-min[2]), "operation": "new", "name": "Stock", "body_name": body}}));
        }
        Stock::Turned { f, d, u, ents, prisms, .. } => {
            c.push(json!({"command": "sketch.create", "params": {"plane": {"origin": p3(*f), "x_dir": p3(*d), "y_dir": p3(*u)}, "name": "Turned profile"}}));
            push_ents(&mut c, ents);
            c.push(json!({"command": "sketch.finish", "params": {}}));
            c.push(json!({"command": "solid.revolve", "params": {"axis": {"origin": p3(*f), "dir": p3(*d)}, "operation": "new",
                "name": "Turned stock", "body_name": body}}));
            let w = cross(*d, *u);
            for p in prisms {
                c.push(json!({"command": "sketch.create", "params": {"plane": {"origin": p3(add(*f, mul(*d, p.t0))), "x_dir": p3(*u), "y_dir": p3(w)}, "name": format!("{} outline", p.name)}}));
                push_ents(&mut c, &p.ents);
                c.push(json!({"command": "sketch.finish", "params": {}}));
                c.push(json!({"command": "solid.extrude", "params": {"distance": r6(p.t1 - p.t0), "operation": "cut", "targets": [body], "name": p.name}}));
            }
        }
        Stock::Plate { .. } => {} // below
    }
    if let Stock::Plate { d, u, slabs } = &plan.stock {
        let w = cross(*d, *u);
        for (k, (t0, t1, ents)) in slabs.iter().enumerate() {
            let name = if slabs.len() == 1 { "Plate".to_string() } else { format!("Layer {}", k + 1) };
            c.push(json!({"command": "sketch.create", "params": {"plane": {"origin": p3(mul(*d, *t0)), "x_dir": p3(*u), "y_dir": p3(w)}, "name": format!("{name} outline")}}));
            push_ents(&mut c, ents);
            c.push(json!({"command": "sketch.finish", "params": {}}));
            let mut p = json!({"distance": r6(t1 - t0), "name": name});
            if k == 0 {
                p["operation"] = json!("new");
                p["body_name"] = json!(body);
            } else {
                p["operation"] = json!("join");
                p["targets"] = json!([body]);
            }
            c.push(json!({"command": "solid.extrude", "params": p}));
        }
    }
    for (k, p) in plan.pockets.iter().enumerate() {
        let name = format!("{} {}", if p.boss { "Boss cut" } else { "Pocket" }, k + 1);
        c.push(json!({"command": "sketch.create", "params": {"plane": {"origin": p3(p.origin), "x_dir": p3(p.x), "y_dir": p3(p.y)}, "name": name}}));
        push_ents(&mut c, &p.ents);
        c.push(json!({"command": "sketch.finish", "params": {}}));
        c.push(json!({"command": "solid.extrude", "params": {"distance": r6(p.depth), "direction": "negative", "operation": "cut",
            "targets": [body], "name": name}}));
    }
    for (k, h) in plan.holes.iter().enumerate() {
        let mut name = format!("Hole {} \u{2300}{:.3}", k + 1, 2.0 * h.r);
        if let Some(t) = &h.thread {
            name.push_str(&format!(" ({t} tap drill)"));
        }
        c.push(json!({"command": "solid.cylinder", "params": {"radius": r6(h.r), "height": r6(h.len), "base": p3(h.start), "axis": p3(h.dir),
            "operation": "cut", "targets": [body], "name": name}}));
    }
    let mut radii: Vec<f64> = Vec::new();
    for f in &plan.fillets {
        if !radii.iter().any(|r| (r - f.r).abs() < 1e-6) {
            radii.push(f.r);
        }
    }
    for (k, r) in radii.iter().enumerate() {
        let edges: Vec<Value> = plan.fillets.iter().filter(|f| (f.r - r).abs() < 1e-6).map(|f| p3(f.at)).collect();
        c.push(json!({"command": "solid.fillet", "params": {"edges": edges, "radius": r6(*r), "tangent_chain": false, "body": body,
            "name": format!("Fillet {} r{:.3}", k + 1, r)}}));
    }
    let mut sizes: Vec<(f64, f64)> = Vec::new();
    for ch in &plan.chamfers {
        if !sizes.iter().any(|s| (s.0 - ch.first).abs() < 1e-6 && (s.1 - ch.second).abs() < 1e-6) {
            sizes.push((ch.first, ch.second));
        }
    }
    // pass by pass (an edge a chamfer makes is chamfered after it), each size together
    let mut k = 0;
    let passes = plan.chamfers.iter().map(|c| c.pass).max().map(|m| m + 1).unwrap_or(0);
    for pass in 0..passes {
    for (a, b2) in sizes.iter() {
        let same = |ch: &&Chamfer| (ch.first - a).abs() < 1e-6 && (ch.second - b2).abs() < 1e-6;
        {
            let edges: Vec<Value> = plan.chamfers.iter().filter(same).filter(|ch| ch.pass == pass).map(|ch| p3(ch.at)).collect();
            if edges.is_empty() {
                continue;
            }
            k += 1;
            let mut p = json!({"edges": edges, "distance": r6(*a), "tangent_chain": false, "body": body, "name": format!("Chamfer {} {:.3}", k, a)});
            if (a - b2).abs() > 1e-4 {
                p["distance2"] = json!(r6(*b2));
            }
            c.push(json!({"command": "solid.chamfer", "params": p}));
        }
    }
    }
    for (k, (at, n, sz)) in plan.corner_cuts.iter().enumerate() {
        // a square on the corner's plane, cut outward: only the corner lies beyond it
        let h = if n[0].abs() < 0.9 { [1.0, 0.0, 0.0] } else { [0.0, 1.0, 0.0] };
        let x = unit(cross(h, *n));
        let y = cross(*n, x);
        let m = sz * 3.0;
        c.push(json!({"command": "sketch.create", "params": {"plane": {"origin": p3(*at), "x_dir": p3(x), "y_dir": p3(y)}, "name": format!("Corner {} outline", k + 1)}}));
        c.push(json!({"command": "sketch.rectangle.two_point", "params": {"p0": [r6(-m), r6(-m)], "p1": [r6(m), r6(m)]}}));
        c.push(json!({"command": "sketch.finish", "params": {}}));
        c.push(json!({"command": "solid.extrude", "params": {"distance": r6(m), "operation": "cut", "targets": [body], "name": format!("Corner {}", k + 1)}}));
    }
    json!({ "commands": c })
}

/// Is a point on the outline (within 1e-4 mm)?
fn near_outline(ents: &[Ent], p: [f64; 2]) -> bool {
    let seg = |a: [f64; 2], b: [f64; 2]| {
        let (dx, dy) = (b[0] - a[0], b[1] - a[1]);
        let l2 = dx * dx + dy * dy;
        let k = if l2 > 0.0 { (((p[0] - a[0]) * dx + (p[1] - a[1]) * dy) / l2).clamp(0.0, 1.0) } else { 0.0 };
        (p[0] - a[0] - k * dx).hypot(p[1] - a[1] - k * dy)
    };
    ents.iter().any(|e| match e {
        Ent::Line(a, b) => seg(*a, *b) < 1e-4,
        Ent::Circle { c, r } => ((p[0] - c[0]).hypot(p[1] - c[1]) - r).abs() < 1e-4,
        Ent::Arc { s, e, m } => match circle3(*s, *m, *e) {
            Some((c, r)) => {
                ((p[0] - c[0]).hypot(p[1] - c[1]) - r).abs() < 1e-4
                    && (p[0] - m[0]).hypot(p[1] - m[1]) <= (s[0] - m[0]).hypot(s[1] - m[1]).max((e[0] - m[0]).hypot(e[1] - m[1])) + 1e-4
            }
            None => seg(*s, *e) < 1e-4,
        },
    })
}

fn circle3(s: [f64; 2], m: [f64; 2], e: [f64; 2]) -> Option<([f64; 2], f64)> {
    let (ax, ay, bx, by, cx, cy) = (s[0], s[1], m[0], m[1], e[0], e[1]);
    let dd = 2.0 * (ax * (by - cy) + bx * (cy - ay) + cx * (ay - by));
    if dd.abs() < 1e-12 {
        return None;
    }
    let ux = ((ax * ax + ay * ay) * (by - cy) + (bx * bx + by * by) * (cy - ay) + (cx * cx + cy * cy) * (ay - by)) / dd;
    let uy = ((ax * ax + ay * ay) * (cx - bx) + (bx * bx + by * by) * (ax - cx) + (cx * cx + cy * cy) * (bx - ax)) / dd;
    Some(([ux, uy], (ax - ux).hypot(ay - uy)))
}

/// Snap ends that meet (within 0.002 mm); every end must meet exactly one other.
fn close(mut ents: Vec<Ent>, what: &str) -> Result<Vec<Ent>, String> {
    let mut ends: Vec<[f64; 2]> = Vec::new();
    for e in &ents {
        match e {
            Ent::Line(a, b) => ends.extend([*a, *b]),
            Ent::Arc { s, e, .. } => ends.extend([*s, *e]),
            Ent::Circle { .. } => {}
        }
    }
    // each end meets its nearest other end (not its own entity's), and that one it
    let dd = |i: usize, j: usize| (ends[i][0] - ends[j][0]).hypot(ends[i][1] - ends[j][1]);
    let nearest = |i: usize| (0..ends.len()).filter(|&j| j != i && j != (i ^ 1)).min_by(|&a, &b| dd(i, a).total_cmp(&dd(i, b)));
    let mut snapped = ends.clone();
    for i in 0..ends.len() {
        let Some(j) = nearest(i) else { return Err(format!("{what} whose outline doesn't close")) };
        if dd(i, j) >= 0.002 || nearest(j) != Some(i) {
            return Err(format!("{what} whose outline doesn't close"));
        }
        snapped[i] = [(ends[i][0] + ends[j][0]) / 2.0, (ends[i][1] + ends[j][1]) / 2.0];
    }
    let mut k = 0;
    for e in ents.iter_mut() {
        match e {
            Ent::Line(a, b) => {
                *a = snapped[k];
                *b = snapped[k + 1];
                k += 2;
            }
            Ent::Arc { s, e, .. } => {
                *s = snapped[k];
                *e = snapped[k + 1];
                k += 2;
            }
            Ent::Circle { .. } => {}
        }
    }
    Ok(ents)
}

/// The arc of a circle (centre c, radius r, in the profile plane) that covers every
/// point: it leaves out the widest gap between them.
fn covering_arc(c: [f64; 2], r: f64, pts: &[[f64; 2]]) -> Option<Ent> {
    let mut angs: Vec<f64> = pts.iter().map(|p| angle(c, *p)).collect();
    angs.sort_by(|a, b| a.total_cmp(b));
    angs.dedup_by(|a, b| (*a - *b).abs() < 1e-6);
    if angs.len() < 2 {
        return None;
    }
    let mut gap = (angs[0] + 2.0 * PI - angs[angs.len() - 1], angs.len() - 1);
    for w in 0..angs.len() - 1 {
        let g = angs[w + 1] - angs[w];
        if g > gap.0 {
            gap = (g, w);
        }
    }
    let start = angs[(gap.1 + 1) % angs.len()];
    let end = angs[gap.1];
    let span = (end - start).rem_euclid(2.0 * PI);
    let pt = |a: f64| [c[0] + r * a.cos(), c[1] + r * a.sin()];
    Some(Ent::Arc { s: pt(start), e: pt(end), m: pt(start + span / 2.0) })
}

fn ends_of(e: &Ent) -> Option<([f64; 2], [f64; 2])> {
    match e {
        Ent::Line(a, b) => Some((*a, *b)),
        Ent::Arc { s, e, .. } => Some((*s, *e)),
        Ent::Circle { .. } => None,
    }
}

/// A turned part: every face round one axis gives a piece of the half-profile; the
/// profile, closed along the axis, is revolved. Flat faces along the axis (a hex nut or
/// bolt head, a square, a flat on a shaft) are cut afterwards. The axis tried first is
/// the widest outside cylinder's, then every other one, the most faces first.
fn turned_axes(b: &Brep) -> Result<Vec<Line>, String> {
    let none = || "not machined from a block or turned on a lathe (no stock found)".to_string();
    let mut axes: Vec<(Line, usize, f64)> = Vec::new(); // line, faces on it, widest outside cylinder
    for f in &b.faces {
        let (l, outside_r) = match f.surf {
            Surf::Cyl { o, a, r } => (Line::of(o, a), if f.reversed { 0.0 } else { r }),
            Surf::Cone { o, a, .. } => (Line::of(o, a), 0.0),
            Surf::Torus { c, a, .. } => (Line::of(c, a), 0.0),
            _ => continue,
        };
        match axes.iter_mut().find(|x| x.0.same(&l)) {
            Some(x) => {
                x.1 += 1;
                x.2 = x.2.max(outside_r);
            }
            None => axes.push((l, 1, outside_r)),
        }
    }
    // A threaded rod or a bolt with no round face: the axis through the middle of its end
    // faces (a disc's or a hexagon's box is centred on it).
    if b.faces.iter().any(|f| matches!(f.surf, Surf::Other(_))) {
        for f in &b.faces {
            if let Some((_, n)) = f.plane_normal() {
                // (the corners' average: a hexagon's is its centre exactly; a disc has one corner)
                let mut cs: Vec<V3> = Vec::new();
                for p in &f.verts {
                    if !cs.iter().any(|q| dist(*q, *p) < 1e-6) {
                        cs.push(*p);
                    }
                }
                let c = if cs.len() >= 3 { mul(cs.iter().fold([0.0; 3], |a, p| add(a, *p)), 1.0 / cs.len() as f64) } else { f.centre() };
                let l = Line::of(c, n);
                if !f.verts.is_empty() && !axes.iter().any(|x| x.0.same(&l)) && b.faces.iter().filter(|g| matches!(g.plane_normal(), Some((_, m)) if dot(m, n).abs() > 1.0 - ANG)).count() >= 2 {
                    axes.push((l, 0, 0.0));
                }
            }
        }
    }
    if axes.is_empty() {
        return Err(none());
    }
    let widest = (0..axes.len()).max_by(|&i, &j| axes[i].2.total_cmp(&axes[j].2)).unwrap();
    let mut order: Vec<usize> = (0..axes.len()).filter(|&i| i != widest).collect();
    order.sort_by(|&i, &j| axes[j].1.cmp(&axes[i].1));
    order.insert(0, widest);
    Ok(order.into_iter().filter(|&i| !(axes[i].1 == 1 && axes[i].2 == 0.0)).take(10).map(|i| axes[i].0).collect())
}

/// A flat face along the axis, as a line in the cross-section: n2 . p = h, n2 pointing
/// out of the material.
struct Flat {
    n2: [f64; 2],
    h: f64,
    faces: Vec<usize>,
}

fn turned_on(b: &Brep, main: Line, slack: f64) -> Result<(Stock, Vec<usize>), String> {
    let none = || "not machined from a block or turned on a lathe (no stock found)".to_string();
    let (d, f) = (main.d, main.f);
    let h = if d[0].abs() < 0.9 { [1.0, 0.0, 0.0] } else { [0.0, 1.0, 0.0] };
    let u = unit(sub(h, mul(d, dot(h, d))));
    let w = cross(d, u);
    let tr = |p: V3| [main.t(p), main.dist(p)];
    let q2 = |p: V3| {
        let v = sub(p, f);
        [dot(v, u), dot(v, w)]
    };
    let on_axis = |c: V3| main.dist(c) < TOL;

    // Flat faces along the axis: the sides of a prism, or flats.
    let mut flats: Vec<Flat> = Vec::new();
    let mut inward: Vec<Flat> = Vec::new(); // a slot's walls, facing the axis
    for (i, fc) in b.faces.iter().enumerate() {
        if let Some((o, n)) = fc.plane_normal() {
            if dot(n, d).abs() < ANG {
                let n2 = [dot(n, u), dot(n, w)];
                let l = n2[0].hypot(n2[1]);
                let n2 = [n2[0] / l, n2[1] / l];
                let hh = dot(sub(o, f), n);
                let flats = if hh < TOL { &mut inward } else { &mut flats };
                match flats.iter_mut().find(|x| (x.n2[0] - n2[0]).hypot(x.n2[1] - n2[1]) < ANG * 10.0) {
                    Some(x) if (x.h - hh).abs() < TOL => x.faces.push(i),
                    Some(_) => return Err("flats at two depths on one side".into()),
                    None => flats.push(Flat { n2, h: hh, faces: vec![i] }),
                }
            }
        }
    }
    // A part turned and then split in half on its axis (a split bush): one flat face through
    // the axis, all the material on one side of it.
    let mut split: Option<Flat> = None;
    if inward.len() == 1 && inward[0].h.abs() < TOL {
        let n2 = inward[0].n2;
        if b.faces.iter().all(|fc| {
            fc.verts.iter().all(|p| {
                let q = q2(*p);
                n2[0] * q[0] + n2[1] * q[1] < TOL
            })
        }) {
            split = inward.pop();
        }
    }
    flats.sort_by(|a, b| a.n2[1].atan2(a.n2[0]).total_cmp(&b.n2[1].atan2(b.n2[0])));
    let k = flats.len();
    // A screwdriver slot: two walls facing each other across the axis, open at one end of
    // the part, with a floor across the axis at the other end of the walls.
    let (mut tlo, mut thi) = (f64::INFINITY, f64::NEG_INFINITY);
    for fc in &b.faces {
        for p in &fc.verts {
            tlo = tlo.min(main.t(*p));
            thi = thi.max(main.t(*p));
        }
    }
    let slot: Option<(f64, f64, f64, [f64; 2], f64, f64)> = match inward.len() {
        0 => None,
        2 if inward[0].n2[0] * inward[1].n2[0] + inward[0].n2[1] * inward[1].n2[1] < -1.0 + ANG * 10.0 => {
            let (mut w0, mut w1) = (f64::INFINITY, f64::NEG_INFINITY);
            for s in &inward {
                for &i in &s.faces {
                    for p in &b.faces[i].verts {
                        w0 = w0.min(main.t(*p));
                        w1 = w1.max(main.t(*p));
                    }
                }
            }
            // (t0, t1 of the cut, the floor's t, the walls' normal, the slot from h_a to h_b along it)
            if (thi - w1).abs() <= (w0 - tlo).abs() {
                Some((w0, thi + 1.0, w0, inward[0].n2, inward[0].h, -inward[1].h))
            } else {
                Some((tlo - 1.0, w1, w1, inward[0].n2, inward[0].h, -inward[1].h))
            }
        }
        _ => None,
    };
    // A socket (hex, square): walls facing the axis all the way round it, open at one end
    // of the part. (t of its inner end, t of the open end, the walls sorted by angle)
    let mut socket: Option<(f64, f64, Vec<usize>)> = None;
    if slot.is_none() && !inward.is_empty() {
        let mut ord: Vec<usize> = (0..inward.len()).collect();
        ord.sort_by(|&a, &c| inward[a].n2[1].atan2(inward[a].n2[0]).total_cmp(&inward[c].n2[1].atan2(inward[c].n2[0])));
        let k2 = ord.len();
        let ring = k2 >= 3
            && inward.iter().all(|s| s.h < -TOL)
            && (0..k2).all(|i| {
                let (x, y) = (&inward[ord[i]], &inward[ord[(i + 1) % k2]]);
                let gap = (y.n2[1].atan2(y.n2[0]) - x.n2[1].atan2(x.n2[0])).rem_euclid(2.0 * PI);
                gap > 1e-3 && gap < PI - 1e-3
            });
        if !ring {
            return Err("a flat-sided recess round the axis".into());
        }
        let (mut w0, mut w1) = (f64::INFINITY, f64::NEG_INFINITY);
        for s in &inward {
            for &i in &s.faces {
                for p in &b.faces[i].verts {
                    w0 = w0.min(main.t(*p));
                    w1 = w1.max(main.t(*p));
                }
            }
        }
        if (thi - w1).abs() < TOL {
            socket = Some((w0, w1, ord));
        } else if (w0 - tlo).abs() < TOL {
            socket = Some((w1, w0, ord));
        } else {
            return Err("a flat-sided recess that doesn't open at an end".into());
        }
    }
    let sock_t: Option<(f64, f64)> = socket.as_ref().map(|s| (s.0, s.1));
    let on_socket_wall = |p: V3| -> bool {
        sock_t.is_some() && {
            let q = q2(p);
            inward.iter().any(|s| (s.n2[0] * q[0] + s.n2[1] * q[1] - s.h).abs() < TOL + slack)
        }
    };
    // (the socket's walls are seen from the axis at no more than this radius)
    let sock_in = inward.iter().map(|s| -s.h).fold(f64::INFINITY, f64::min);
    let mut sock_floor: Option<f64> = None;
    let mut sock_cone: Option<(f64, f64)> = None; // the drill point's top: t, r
    let on_slot_wall = |p: V3| -> bool {
        let q = q2(p);
        inward.iter().any(|s| (s.n2[0] * q[0] + s.n2[1] * q[1] - s.h).abs() < TOL + slack)
    };
    let closed = k >= 3
        && (0..k).all(|i| {
            let a0 = flats[i].n2[1].atan2(flats[i].n2[0]);
            let a1 = flats[(i + 1) % k].n2[1].atan2(flats[(i + 1) % k].n2[0]);
            let gap = (a1 - a0).rem_euclid(2.0 * PI);
            gap > 1e-3 && gap < PI - 1e-3
        });
    // Rounded corners of a prism: outside cylinders along the axis, tangent to two sides.
    let mut corner_round: Vec<(usize, [f64; 2], f64, usize)> = Vec::new(); // side, centre, r, face
    if closed {
        for (i, fc) in b.faces.iter().enumerate() {
            if let Surf::Cyl { o, a, r } = fc.surf {
                if !fc.reversed && dot(a, d).abs() > 1.0 - ANG && !Line::of(o, a).same(&main) {
                    let c = q2(o);
                    let tangent = |s: &Flat| (s.h - (s.n2[0] * c[0] + s.n2[1] * c[1]) - r).abs() < TOL;
                    if let Some(s) = (0..k).find(|&s| tangent(&flats[s]) && tangent(&flats[(s + 1) % k])) {
                        corner_round.push((s, c, r, i));
                    } else {
                        return Err("a rounded edge along the axis that isn't a corner of the flats".into());
                    }
                }
            }
        }
    }
    // (only where the flats are along the axis: a round further along at the corners' radius
    // isn't on them)
    let (flo, fhi) = flats.iter().flat_map(|s| s.faces.iter()).flat_map(|&i| b.faces[i].verts.iter()).fold((f64::INFINITY, f64::NEG_INFINITY), |m, p| (m.0.min(main.t(*p)), m.1.max(main.t(*p))));
    // (a head's end face lies past the flats' own ends by the chamfer on its corners: up to
    // the corners' radius)
    let reach = TOL + slack.max(flats.iter().flat_map(|s| s.faces.iter()).flat_map(|&i| b.faces[i].verts.iter()).map(|p| main.dist(*p)).fold(0.0, f64::max));
    let on_flats = |p: V3| -> bool {
        let q = q2(p);
        let t = main.t(p);
        if flo.is_finite() && (t < flo - reach || t > fhi + reach) {
            return false;
        }
        // (a rounded edge moves a face's corner in from the flat by up to its radius)
        flats.iter().any(|s| (s.n2[0] * q[0] + s.n2[1] * q[1] - s.h).abs() < TOL + slack)
            || corner_round.iter().any(|(_, c, r, _)| ((q[0] - c[0]).hypot(q[1] - c[1]) - r).abs() < TOL)
    };

    // The prism's outline, and a radius clear of its corners.
    let mut outline: Vec<Ent> = Vec::new();
    let mut big = 0.0f64;
    if closed {
        let meet = |a: &Flat, b: &Flat| -> [f64; 2] {
            let det = a.n2[0] * b.n2[1] - a.n2[1] * b.n2[0];
            [(a.h * b.n2[1] - b.h * a.n2[1]) / det, (a.n2[0] * b.h - b.n2[0] * a.h) / det]
        };
        // each corner: (end on side s, start on side s+1)
        let mut ends: Vec<([f64; 2], [f64; 2])> = Vec::new();
        for s in 0..k {
            let (a, bb) = (&flats[s], &flats[(s + 1) % k]);
            let p = meet(a, bb);
            big = big.max(p[0].hypot(p[1]));
            match corner_round.iter().find(|x| x.0 == s) {
                Some((_, c, r, _)) => {
                    let pa = [c[0] + a.n2[0] * r, c[1] + a.n2[1] * r];
                    let pb = [c[0] + bb.n2[0] * r, c[1] + bb.n2[1] * r];
                    let m = [a.n2[0] + bb.n2[0], a.n2[1] + bb.n2[1]];
                    let ml = m[0].hypot(m[1]);
                    outline.push(Ent::Arc { s: pa, e: pb, m: [c[0] + m[0] / ml * r, c[1] + m[1] / ml * r] });
                    ends.push((pa, pb));
                }
                None => ends.push((p, p)),
            }
        }
        for s in 0..k {
            outline.push(Ent::Line(ends[(s + k - 1) % k].1, ends[s].0));
        }
        big = big * 1.05 + 0.1;
    }

    let mut ents: Vec<Ent> = Vec::new();
    let mut used: Vec<usize> = flats.iter().chain(inward.iter()).chain(split.iter()).flat_map(|s| s.faces.iter().copied()).collect();
    used.extend(corner_round.iter().map(|x| x.3));
    let mut planes: Vec<(f64, f64)> = Vec::new(); // t, outer r
    let mut plane_faces: Vec<usize> = Vec::new(); // the face of each
    let mut env: Vec<f64> = Vec::new(); // where the profile meets the prism's corners' radius
    let mut floor_at: Option<f64> = None;
    let flat_in = flats.iter().map(|s| s.h).fold(f64::INFINITY, f64::min);
    // A turned part whose own diameter meets the flats needs no envelope for them.
    let on_flats_exact = |p: V3| -> bool {
        let q = q2(p);
        flats.iter().any(|s| (s.n2[0] * q[0] + s.n2[1] * q[1] - s.h).abs() < TOL)
    };
    let envelope = closed
        && !b.faces.iter().any(|fc| matches!(fc.surf, Surf::Cyl { o, a, .. } if !fc.reversed && Line::of(o, a).same(&main)) && fc.verts.iter().any(|p| on_flats_exact(*p)));
    for (i, fc) in b.faces.iter().enumerate() {
        let pts: Vec<[f64; 2]> = fc.verts.iter().map(|p| tr(*p)).collect();
        // (a face whose edge only touches the flats, as a chamfer's circle may, stops short of the corners)
        let far_on_flats = || -> bool {
            fc.verts.iter().copied().max_by(|p, q| main.dist(*p).total_cmp(&main.dist(*q))).map(|p| on_flats(p) && main.dist(p) > flat_in + TOL).unwrap_or(false)
        };
        match fc.surf {
            Surf::Plane { n, o } if dot(n, d).abs() > 1.0 - ANG && slot.map(|s| (main.t(o) - s.2).abs() < TOL + slack).unwrap_or(false) && fc.verts.iter().any(|p| on_slot_wall(*p)) => {
                used.push(i); // the slot's floor
                floor_at = Some(main.t(o));
            }
            Surf::Plane { n, o } if dot(n, d).abs() > 1.0 - ANG && sock_t.map(|s| (main.t(o) - s.0).abs() < TOL + slack).unwrap_or(false) && fc.verts.iter().any(|p| on_socket_wall(*p)) => {
                used.push(i); // the socket's floor
                sock_floor = Some(main.t(o));
            }
            Surf::Plane { n, o } if dot(n, d).abs() > 1.0 - ANG => {
                let mut rmax = pts.iter().map(|p| p[1]).fold(0.0, f64::max);
                if rmax > TOL {
                    if envelope && far_on_flats() {
                        rmax = big;
                        env.push(main.t(o));
                    }
                    planes.push((main.t(o), rmax));
                    plane_faces.push(i);
                    used.push(i);
                }
            }
            Surf::Cyl { o, a, r } if Line::of(o, a).same(&main) => {
                let (t0, t1) = if fc.ax.0.is_finite() && fc.ax.1.is_finite() {
                    (main.t(add(o, mul(a, fc.ax.0))), main.t(add(o, mul(a, fc.ax.1))))
                } else {
                    // not measured: its corners' extent
                    let ts: Vec<f64> = fc.verts.iter().map(|p| main.t(*p)).collect();
                    (ts.iter().copied().fold(f64::INFINITY, f64::min), ts.iter().copied().fold(f64::NEG_INFINITY, f64::max))
                };
                if !(t0.is_finite() && t1.is_finite()) {
                    return Err("a round face that can't be measured".into());
                }
                ents.push(Ent::Line([t0.min(t1), r], [t0.max(t1), r]));
                used.push(i);
            }
            Surf::Cone { o, a, r, half } if Line::of(o, a).same(&main) => {
                let tan = half.tan();
                let mut ss: Vec<f64> = fc.verts.iter().map(|p| dot(sub(*p, o), a)).collect();
                ss.sort_by(|x, y| x.total_cmp(y));
                let (mut s0, mut s1) = (ss.first().copied().ok_or_else(none)?, ss.last().copied().ok_or_else(none)?);
                if s1 - s0 < TOL {
                    s0 = -r / tan; // a point: it runs to the apex
                }
                if envelope && far_on_flats() && tan.abs() > 1e-9 {
                    // a chamfer on the prism's corners: on out to the envelope
                    let se = (big - r) / tan;
                    if (r + s1 * tan) >= (r + s0 * tan) {
                        s1 = se;
                    } else {
                        s0 = se;
                    }
                    env.push(main.t(add(o, mul(a, se))));
                    if s0 > s1 {
                        std::mem::swap(&mut s0, &mut s1);
                    }
                }
                let at = |s: f64| [main.t(add(o, mul(a, s))), (r + s * tan).max(0.0)];
                if let Some(sk) = sock_t {
                    // a drill point under the socket, coming to a point on the axis
                    let (p0, p1) = (at(s0), at(s1));
                    let (lo, hi) = if p0[1] < p1[1] { (p0, p1) } else { (p1, p0) };
                    if fc.reversed && lo[1] < TOL && (hi[0] - sk.0).abs() < (lo[0] - sk.0).abs() && fc.verts.iter().all(|p| main.dist(*p) < TOL || on_socket_wall(*p) || (main.t(*p) - sk.0).abs() < TOL + slack) {
                        if hi[1] > sock_in + TOL {
                            return Err("a socket whose drill point runs into its corners".into());
                        }
                        sock_cone = Some((hi[0], hi[1]));
                    }
                }
                ents.push(Ent::Line(at(s0), at(s1)));
                used.push(i);
            }
            Surf::Torus { c, a, major, minor } if on_axis(c) && dot(a, d).abs() > 1.0 - ANG => {
                let pc = [main.t(c), major];
                let mut pts = pts.clone();
                if envelope && far_on_flats() {
                    let far = pts.iter().copied().max_by(|p, q| p[1].total_cmp(&q[1])).unwrap();
                    let dr = big - major;
                    if dr.abs() > minor {
                        if std::env::var_os("F3DCONVERT_DEBUG").is_some() {
                            eprintln!("  face {i}: round r {minor} at {:?} meets the corners' radius {big}, far point {far:?}", pc);
                        }
                        return Err("a rounded edge on a hex or square's corners".into());
                    }
                    let dt = (minor * minor - dr * dr).sqrt();
                    let t = if far[0] >= pc[0] { pc[0] + dt } else { pc[0] - dt };
                    pts.push([t, big]);
                    env.push(t);
                }
                ents.push(covering_arc(pc, minor, &pts).ok_or_else(|| "a rounded edge whose ends can't be found".to_string())?);
                used.push(i);
            }
            Surf::Sphere { c, r } if on_axis(c) => {
                let pc = [main.t(c), 0.0];
                let mut q = pts.clone();
                let mut angs: Vec<f64> = q.iter().map(|p| angle(pc, *p)).collect();
                angs.sort_by(|x, y| x.total_cmp(y));
                angs.dedup_by(|x, y| (*x - *y).abs() < 1e-6);
                if angs.len() < 2 {
                    // a cap with one edge runs to the pole at its end of the part
                    let bb = fc.bbox;
                    let tmax = (0..8)
                        .map(|k| main.t([bb[if k & 1 == 0 { 0 } else { 3 }], bb[if k & 2 == 0 { 1 } else { 4 }], bb[if k & 4 == 0 { 2 } else { 5 }]]))
                        .fold(f64::NEG_INFINITY, f64::max);
                    q.push(if (tmax - (pc[0] + r)).abs() < (tmax - pc[0]).abs() { [pc[0] + r, 0.0] } else { [pc[0] - r, 0.0] });
                }
                if envelope && far_on_flats() {
                    // a domed head over a hex: the dome runs on out past its corners
                    let far = q.iter().copied().max_by(|p, q| p[1].total_cmp(&q[1])).unwrap();
                    if big >= r {
                        return Err("a domed hex whose dome is smaller than its corners".into());
                    }
                    let dt = (r * r - big * big).sqrt();
                    let t = if far[0] >= pc[0] { pc[0] + dt } else { pc[0] - dt };
                    q.push([t, big]);
                    env.push(t);
                }
                ents.push(covering_arc(pc, r, &q).ok_or_else(|| "a domed end whose ends can't be found".to_string())?);
                used.push(i);
            }
            _ => {}
        }
    }
    // A modelled external thread: free-form faces round the axis, outside it. The shank is
    // made at the thread's major diameter (the diameter the chamfer or shoulder next to it
    // meets, else the crests), from end to end of the thread.
    let mut outer_thread: Option<(Vec<usize>, f64, Vec<f64>)> = None;
    // (a face's corners, or its box's when it has none, as a closed thread face may not)
    let pts_of = |i: usize| -> Vec<V3> {
        let fc = &b.faces[i];
        if !fc.verts.is_empty() {
            return fc.verts.clone();
        }
        let bb = fc.bbox;
        (0..8).map(|k| [bb[if k & 1 == 0 { 0 } else { 3 }], bb[if k & 2 == 0 { 1 } else { 4 }], bb[if k & 4 == 0 { 2 } else { 5 }]]).collect()
    };
    let tf_all: Vec<usize> = (0..b.faces.len())
        .filter(|&i| {
            let fc = &b.faces[i];
            matches!(fc.surf, Surf::Other(_)) && {
                let rmax = pts_of(i).iter().map(|p| main.dist(*p)).fold(0.0, f64::max);
                main.dist(fc.centre()) < 0.95 * rmax
            }
        })
        .collect();
    // one thread per run of faces along the axis (a rod may be threaded at both ends)
    let span = |i: usize| {
        let ts: Vec<f64> = pts_of(i).iter().map(|p| main.t(*p)).collect();
        (ts.iter().copied().fold(f64::INFINITY, f64::min), ts.iter().copied().fold(f64::NEG_INFINITY, f64::max))
    };
    let mut runs_t: Vec<(f64, f64, Vec<usize>)> = Vec::new();
    let mut order_t = tf_all.clone();
    order_t.sort_by(|&a, &c| span(a).0.total_cmp(&span(c).0));
    for i in order_t {
        let (a, c) = span(i);
        match runs_t.last_mut() {
            Some(r) if a <= r.1 + 0.01 => {
                r.1 = r.1.max(c);
                r.2.push(i);
            }
            _ => runs_t.push((a, c, vec![i])),
        }
    }
    for (_, _, mut tf) in runs_t {
        {
            let (mut tlo, mut thi, mut rmax, mut rmin) = (f64::INFINITY, f64::NEG_INFINITY, 0.0f64, f64::INFINITY);
            for &i in &tf {
                for p in &pts_of(i) {
                    tlo = tlo.min(main.t(*p));
                    thi = thi.max(main.t(*p));
                    rmax = rmax.max(main.dist(*p));
                    rmin = rmin.min(main.dist(*p));
                }
            }
            let mut ends: Vec<[f64; 2]> = Vec::new();
            for e in &ents {
                if let Some((a, b2)) = ends_of(e) {
                    ends.extend([a, b2]);
                }
            }
            // a tapped bore (the part's own diameter outside it along the thread) is cut at
            // its roots, the tap drill; a thread on the outside is made at its crests
            let mid = (tlo + thi) / 2.0;
            let tapped = ents.iter().any(|e| matches!(e, Ent::Line(a, b2) if (a[1] - b2[1]).abs() < 1e-6 && a[1] > rmax + TOL && a[0].min(b2[0]) < mid && a[0].max(b2[0]) > mid));
            let want = if tapped { rmin } else { rmax };
            let r = ends.iter().map(|p| p[1]).filter(|r| (r - want).abs() < 0.12 * want).min_by(|a, b2| (a - want).abs().total_cmp(&(b2 - want).abs())).unwrap_or(want);
            let snap = |t: f64| -> f64 {
                let mut best = (f64::INFINITY, t);
                for p in &ends {
                    if (p[1] - r).abs() < 0.01 && (p[0] - t).abs() < best.0 {
                        best = ((p[0] - t).abs(), p[0]);
                    }
                }
                if best.0 < r.max(0.5) {
                    return best.1;
                }
                // else a shoulder the thread runs up to
                for (pt, _) in &planes {
                    if (pt - t).abs() < best.0 {
                        best = ((pt - t).abs(), *pt);
                    }
                }
                if best.0 < r.max(0.5) { best.1 } else { t }
            };
            let (t0, t1) = (snap(tlo), snap(thi));
        if std::env::var_os("F3DCONVERT_DEBUG").is_some() {
            eprintln!("thread run {} faces: t {tlo:.4}..{thi:.4} -> {t0:.4}..{t1:.4}, r {r:.4} (crests {rmax:.4}, roots {rmin:.4})", tf.len());
        }
            if t1 - t0 > TOL {
                // round strips of the thread's crests and roots (a thread modelled with plain
                // cylinders between its free-form flanks) are the thread's, not the profile's
                if !tapped {
                    for (j, fc) in b.faces.iter().enumerate() {
                        if let Surf::Cyl { o, a, r: rc } = fc.surf {
                            if !fc.reversed && Line::of(o, a).same(&main) && rc > rmin - TOL && rc < rmax + TOL && !tf.contains(&j) {
                                let (lo, hi) = span(j);
                                if lo > t0 - TOL && hi < t1 + TOL {
                                    tf.push(j);
                                }
                            }
                        }
                    }
                    ents.retain(|e| !matches!(e, Ent::Line(p, q) if (p[1] - q[1]).abs() < 1e-6 && p[1] > rmin - TOL && p[1] < rmax + TOL && p[0].min(q[0]) > t0 - TOL && p[0].max(q[0]) < t1 + TOL));
                }
                // a flat ring across the axis inside the thread (where its groove ends) is the thread's
                let mut k = 0;
                while k < planes.len() {
                    if planes[k].0 > t0 + TOL && planes[k].0 < t1 - TOL && planes[k].1 < r + TOL {
                        planes.remove(k);
                        tf.push(plane_faces.remove(k));
                    } else {
                        k += 1;
                    }
                }
                if tapped {
                    // the bore's floor reaches the tap drill, not the thread's crests
                    for pl in planes.iter_mut() {
                        if ((pl.0 - t0).abs() < TOL || (pl.0 - t1).abs() < TOL) && pl.1 < rmax + TOL {
                            pl.1 = r;
                        }
                    }
                }
                ents.push(Ent::Line([t0, r], [t1, r]));
                let v = if tapped {
                    PI * (rmax * rmax - r * r) * (t1 - t0) * 0.5
                } else {
                    let rmin = rmin.max(0.75 * r).min(r);
                    PI * (r * r - rmin * rmin) * (t1 - t0) * 0.5
                };
                outer_thread = Some(match outer_thread.take() {
                    Some((mut f0, v0, mut r0)) => {
                        f0.extend(tf.iter().copied());
                        r0.push(r);
                        (f0, v0 + v, r0)
                    }
                    None => (tf.clone(), v, vec![r]),
                });
                used.extend(tf.iter().copied());
            }
        }
    }
    if let Some((w, open, _)) = &socket {
        match (sock_cone, sock_floor) {
            (Some((t, r)), _) => {
                ents.push(Ent::Line([t, r], [*w, r]));
                ents.push(Ent::Line([*w, r], [*open, r]));
            }
            (None, Some(_)) => {}
            (None, None) => return Err("a socket without a floor".into()),
        }
    }
    // The envelope: a diameter clear of the prism's corners between the places it starts and ends.
    env.sort_by(|a, b| a.total_cmp(b));
    env.dedup_by(|a, b| (*a - *b).abs() < 0.002);
    if env.len() % 2 == 1 {
        if std::env::var_os("F3DCONVERT_DEBUG").is_some() {
            eprintln!("envelope ends {:?} (r {big:.4}), profile so far {:?}", env, ents);
        }
        return Err("a hex or square whose ends can't be found".into());
    }
    for pair in env.chunks(2) {
        ents.push(Ent::Line([pair[0], big], [pair[1], big]));
    }
    // A flat face across the axis runs in to the next diameter that ends there, or to the axis.
    let mut across = Vec::new();
    for (t, rmax) in &planes {
        let mut rin: f64 = 0.0;
        for e in &ents {
            if let Some((a, b)) = ends_of(e) {
                for p in [a, b] {
                    if (p[0] - t).abs() < 0.002 && p[1] < rmax - TOL {
                        rin = rin.max(p[1]);
                    }
                }
            }
        }
        across.push(Ent::Line([*t, rin], [*t, *rmax]));
    }
    ents.extend(across);
    // ...closed along the axis.
    for e in ents.iter_mut() {
        match e {
            Ent::Line(a, b) => {
                for p in [a, b] {
                    if p[1].abs() < 0.002 {
                        p[1] = 0.0;
                    }
                }
            }
            Ent::Arc { s, e, .. } => {
                for p in [s, e] {
                    if p[1].abs() < 0.002 {
                        p[1] = 0.0;
                    }
                }
            }
            Ent::Circle { .. } => {}
        }
    }
    ents.retain(|e| match e {
        Ent::Line(a, b) => (a[0] - b[0]).hypot(a[1] - b[1]) > 1e-6,
        _ => true,
    });
    // a face split in two by a slot gives the same piece of profile twice
    let same_pt = |a: [f64; 2], b: [f64; 2]| (a[0] - b[0]).hypot(a[1] - b[1]) < 1e-6;
    let same_ent = |x: &Ent, y: &Ent| match (x, y) {
        (Ent::Line(a, b), Ent::Line(c, e)) => same_pt(*a, *c) && same_pt(*b, *e) || same_pt(*a, *e) && same_pt(*b, *c),
        (Ent::Arc { s, e, m }, Ent::Arc { s: s2, e: e2, m: m2 }) => same_pt(*m, *m2) && (same_pt(*s, *s2) && same_pt(*e, *e2) || same_pt(*s, *e2) && same_pt(*e, *s2)),
        _ => false,
    };
    let mut uniq: Vec<Ent> = Vec::new();
    for e in ents {
        if !uniq.iter().any(|x| same_ent(x, &e)) {
            uniq.push(e);
        }
    }
    let mut ents = uniq;
    let mut on: Vec<f64> = Vec::new();
    for e in &ents {
        if let Some((a, b)) = ends_of(e) {
            for p in [a, b] {
                if p[1] == 0.0 && !on.iter().any(|t| (t - p[0]).abs() < 0.002) {
                    on.push(p[0]);
                }
            }
        }
    }
    match on.len() {
        0 => {}
        2 => ents.push(Ent::Line([on[0].min(on[1]), 0.0], [on[0].max(on[1]), 0.0])),
        _ => {
            if std::env::var_os("F3DCONVERT_DEBUG").is_some() {
                eprintln!("profile meets the axis at {:?}: {:?}", on, ents);
            }
            return Err(none());
        }
    }
    if std::env::var_os("F3DCONVERT_DEBUG").is_some() {
        eprintln!("profile on {:?}: env {:?} big {big:.4}: {:?}", d, env, ents);
    }
    let ents = close(ents, "a turned profile").map_err(|_| none())?;
    if std::env::var_os("F3DCONVERT_DEBUG").is_some() {
        eprintln!("turned on {:?} {:?}: {} flats (closed {closed}, envelope {envelope}, r {big:.4}), profile {:?}", d, f, k, ents);
    }

    // The cuts, each over the flats' length, run on past ends that are clear.
    let span_of = |faces: &[usize]| -> (f64, f64) {
        let mut lo = f64::INFINITY;
        let mut hi = f64::NEG_INFINITY;
        // (its corners, and on an axis along x, y or z its measured box too: a flat that
        // meets a rounded end has an arc edge bulging past its corners)
        let square = main.d.iter().any(|c| c.abs() > 1.0 - 1e-9);
        for &i in faces {
            for p in &b.faces[i].verts {
                lo = lo.min(main.t(*p));
                hi = hi.max(main.t(*p));
            }
            let bb = b.faces[i].bbox;
            if square && bb.iter().all(|x| x.is_finite()) {
                for k in 0..8 {
                    let c = [bb[if k & 1 == 0 { 0 } else { 3 }], bb[if k & 2 == 0 { 1 } else { 4 }], bb[if k & 4 == 0 { 2 } else { 5 }]];
                    lo = lo.min(main.t(c));
                    hi = hi.max(main.t(c));
                }
            }
        }
        (lo, hi)
    };
    let rmax_all = b.faces.iter().flat_map(|fc| fc.verts.iter()).map(|p| main.dist(*p)).fold(big, f64::max) + 1.0;
    let clear = |t: f64, rin: f64| -> bool { (0..=12).all(|j| !inside(&ents, [t, rin + (rmax_all - rin) * j as f64 / 12.0])) };
    let run_on = |t: f64, sign: f64, rin: f64| -> f64 {
        let mut ok = 0.0;
        for j in 1..=10 {
            let dt = 0.1 * j as f64;
            if (1..=4).all(|m| clear(t + sign * (dt - 0.1) + sign * 0.025 * m as f64, rin - TOL)) {
                ok = dt;
            } else {
                break;
            }
        }
        ok
    };
    let mut prisms = Vec::new();
    if closed {
        let all: Vec<usize> = flats.iter().flat_map(|s| s.faces.iter().copied()).chain(corner_round.iter().map(|x| x.3)).collect();
        let (vlo, vhi) = span_of(&all);
        let rin = flats.iter().map(|s| s.h).fold(f64::INFINITY, f64::min);
        // Where the turned profile reaches out past the flats (a flat runs on up a chamfer
        // past its corners): the cut covers those lengths that hold the flats, and runs on
        // into the clear space either side, at most 1 mm.
        let (mut tmin, mut tmax) = (f64::INFINITY, f64::NEG_INFINITY);
        for e in &ents {
            if let Some((a, b)) = ends_of(e) {
                for p in [a, b] {
                    tmin = tmin.min(p[0]);
                    tmax = tmax.max(p[0]);
                }
            }
        }
        let steps = 4000;
        let dt = (tmax - tmin) / steps as f64;
        let mut runs: Vec<(f64, f64)> = Vec::new();
        let mut open: Option<f64> = None;
        for j in 0..=steps {
            let t = tmin + dt * (j as f64 + 0.5).min(steps as f64);
            let out = !clear(t, rin + TOL);
            match (out, open) {
                (true, None) => open = Some(t),
                (false, Some(t0)) => {
                    runs.push((t0, t - dt));
                    open = None;
                }
                _ => {}
            }
        }
        if let Some(t0) = open {
            runs.push((t0, tmax));
        }
        let mine: Vec<usize> = (0..runs.len()).filter(|&j| runs[j].0 <= vhi + dt && runs[j].1 >= vlo - dt).collect();
        let (Some(&j0), Some(&j1)) = (mine.first(), mine.last()) else {
            return Err("a hex or square the turned profile doesn't reach".into());
        };
        let before = if j0 > 0 { runs[j0].0 - runs[j0 - 1].1 } else { f64::INFINITY };
        let after = if j1 + 1 < runs.len() { runs[j1 + 1].0 - runs[j1].1 } else { f64::INFINITY };
        let lo = runs[j0].0 - (before / 2.0).min(1.0);
        let hi = runs[j1].1 + (after / 2.0).min(1.0);
        let m = rmax_all;
        let mut e = vec![
            Ent::Line([-m, -m], [m, -m]),
            Ent::Line([m, -m], [m, m]),
            Ent::Line([m, m], [-m, m]),
            Ent::Line([-m, m], [-m, -m]),
        ];
        e.extend(outline);
        let name = match k {
            6 => "Hex".to_string(),
            4 => "Square".to_string(),
            _ => format!("{k} flats"),
        };
        prisms.push(Prism { t0: lo, t1: hi, ents: e, name });
    } else {
        for (j, s) in flats.iter().enumerate() {
            let (lo, hi) = span_of(&s.faces);
            let (lo, hi) = (lo - run_on(lo, -1.0, s.h), hi + run_on(hi, 1.0, s.h));
            let m = rmax_all;
            let p0 = [s.n2[0] * s.h, s.n2[1] * s.h];
            let tt = [-s.n2[1], s.n2[0]];
            let at = |a: f64, o: f64| [p0[0] + tt[0] * a + s.n2[0] * o, p0[1] + tt[1] * a + s.n2[1] * o];
            let e = vec![
                Ent::Line(at(-m, 0.0), at(m, 0.0)),
                Ent::Line(at(m, 0.0), at(m, m)),
                Ent::Line(at(m, m), at(-m, m)),
                Ent::Line(at(-m, m), at(-m, 0.0)),
            ];
            prisms.push(Prism { t0: lo, t1: hi, ents: e, name: format!("Flat {}", j + 1) });
        }
    }
    if let Some((mut t0, mut t1, wend, n2, ha, hb)) = slot {
        // the floor itself (rounded corners end the walls short of it)
        let fl = floor_at.ok_or("a slot without a floor")?;
        if (t0 - wend).abs() < 1e-12 {
            t0 = fl;
        } else {
            t1 = fl;
        }
        let m = rmax_all;
        let tt = [-n2[1], n2[0]];
        let at = |a: f64, o: f64| [tt[0] * a + n2[0] * o, tt[1] * a + n2[1] * o];
        let e = vec![
            Ent::Line(at(-m, ha), at(m, ha)),
            Ent::Line(at(m, ha), at(m, hb)),
            Ent::Line(at(m, hb), at(-m, hb)),
            Ent::Line(at(-m, hb), at(-m, ha)),
        ];
        prisms.push(Prism { t0, t1, ents: e, name: "Slot".into() });
    }
    if let Some((w, open, ord)) = &socket {
        let meet = |a: &Flat, b: &Flat| -> [f64; 2] {
            let det = a.n2[0] * b.n2[1] - a.n2[1] * b.n2[0];
            [(a.h * b.n2[1] - b.h * a.n2[1]) / det, (a.n2[0] * b.h - b.n2[0] * a.h) / det]
        };
        let k2 = ord.len();
        let pts: Vec<[f64; 2]> = (0..k2).map(|i| meet(&inward[ord[i]], &inward[ord[(i + 1) % k2]])).collect();
        let e: Vec<Ent> = (0..k2).map(|i| Ent::Line(pts[(i + k2 - 1) % k2], pts[i])).collect();
        let (t0, t1) = if open > w { (*w, open + 1.0) } else { (open - 1.0, *w) };
        let name = match k2 {
            6 => "Hex socket".to_string(),
            4 => "Square socket".to_string(),
            _ => format!("{k2}-sided socket"),
        };
        prisms.push(Prism { t0, t1, ents: e, name });
    }
    if let Some(s) = &split {
        // the other half, cut away along the whole part
        let m = rmax_all * 1.5 + 1.0;
        let tt = [-s.n2[1], s.n2[0]];
        let at = |a: f64, o: f64| [tt[0] * a + s.n2[0] * o, tt[1] * a + s.n2[1] * o];
        let e = vec![
            Ent::Line(at(-m, 0.0), at(m, 0.0)),
            Ent::Line(at(m, 0.0), at(m, m)),
            Ent::Line(at(m, m), at(-m, m)),
            Ent::Line(at(-m, m), at(-m, 0.0)),
        ];
        prisms.push(Prism { t0: tlo - 1.0, t1: thi + 1.0, ents: e, name: "Split".into() });
    }
    Ok((Stock::Turned { f, d, u, ents, prisms, outer_thread }, used))
}

/// Directions a plate could be stacked along: the normals of its flat faces, the most flat
/// area square to them first.
fn plate_dirs(b: &Brep) -> Vec<V3> {
    let mut dirs: Vec<(V3, f64)> = Vec::new();
    for f in &b.faces {
        if let Some((_, n)) = f.plane_normal() {
            let n = canon_dir(n);
            match dirs.iter_mut().find(|x| norm(sub(x.0, n)) < ANG * 10.0) {
                Some(x) => x.1 += f.area,
                None => dirs.push((n, f.area)),
            }
        }
    }
    dirs.sort_by(|a, b| b.1.total_cmp(&a.1));
    dirs.into_iter().take(3).map(|x| x.0).collect()
}

/// A plate along d: every face square to d (its levels) or running along it (the walls of
/// its outline: flat, or round about an axis along d). A bore with a modelled thread is
/// left to the holes. Rounded and chamfered edges (`skip`) are made afterwards.
fn plate_on(b: &Brep, d: V3, skip: &[usize]) -> Result<(Stock, Vec<usize>), String> {
    let h = if d[0].abs() < 0.9 { [1.0, 0.0, 0.0] } else { [0.0, 1.0, 0.0] };
    let u = unit(sub(h, mul(d, dot(h, d))));
    let w = cross(d, u);
    let q2 = |p: V3| [dot(p, u), dot(p, w)];
    let threads: Vec<V3> = b.faces.iter().filter(|f| matches!(f.surf, Surf::Other(_))).map(|f| f.centre()).collect();
    let mut levels: Vec<f64> = Vec::new();
    let mut walls: Vec<usize> = Vec::new();
    let mut used: Vec<usize> = Vec::new();
    for (i, f) in b.faces.iter().enumerate() {
        // (a rounded end tangent to both sides of a lever looks like a rounded edge, but
        // along d it is the outline's)
        // (nor is a narrow facet of a faceted curve in the outline, which the edge breaks
        // can take for a small chamfer: any face running along d is the outline's)
        let along = match f.surf {
            Surf::Cyl { a, .. } => dot(a, d).abs() > 1.0 - ANG,
            Surf::Plane { n, .. } => dot(n, d).abs() < ANG,
            _ => false,
        };
        // (nor the end of a shallow flat across the plate, small as an edge break, where it
        // meets a wall that isn't one: the flat needs its layers)
        let flat_end = matches!(f.surf, Surf::Plane { n, .. } if dot(n, d).abs() > 1.0 - ANG)
            && f.neighbours.iter().any(|&j| !skip.contains(&j) && matches!(b.faces[j].surf, Surf::Plane { n, .. } if dot(n, d).abs() < ANG));
        if skip.contains(&i) && !along && !flat_end {
            continue;
        }
        match f.surf {
            Surf::Plane { o, n } if dot(n, d).abs() > 1.0 - ANG => {
                let t = dot(o, d);
                if !levels.iter().any(|l| (l - t).abs() < TOL) {
                    levels.push(t);
                }
                used.push(i);
            }
            Surf::Plane { n, .. } if dot(n, d).abs() < ANG => walls.push(i),
            Surf::Cyl { o, a, r } if dot(a, d).abs() > 1.0 - ANG => {
                // a tapped bore: the holes take it, with its thread
                let l = Line::of(o, a);
                if f.reversed && threads.iter().any(|c| l.dist(*c) < r * 1.6 + TOL) {
                    continue;
                }
                walls.push(i);
            }
            Surf::Other(_) => {}
            // a hole drilled across the plate (into its edge), with its drill point or
            // countersink: the holes take it, as on a block
            Surf::Cyl { .. } | Surf::Cone { .. } if f.reversed => {}
            _ => {
                if std::env::var_os("F3DCONVERT_DEBUG").is_some() {
                    eprintln!("  face {i} stops the plate along {d:?}: {}{} {:?} centre {:?}", if f.reversed { "inside " } else { "" }, f.kind(), f.surf, f.centre());
                }
                return Err(format!("a {} face in a plate", f.kind()));
            }
        }
    }
    if levels.len() < 2 || walls.is_empty() {
        return Err("not a plate".into());
    }
    levels.sort_by(|a, b| a.total_cmp(b));
    let span = |i: usize| {
        let f = &b.faces[i];
        // a round wall's own length along its axis (its corners may all be at one end)
        if let Surf::Cyl { o, a, .. } = f.surf {
            if f.ax.0.is_finite() && f.ax.1.is_finite() {
                let (t0, t1) = (dot(add(o, mul(a, f.ax.0)), d), dot(add(o, mul(a, f.ax.1)), d));
                return (t0.min(t1), t0.max(t1));
            }
        }
        let ts: Vec<f64> = f.verts.iter().map(|p| dot(*p, d)).collect();
        (ts.iter().copied().fold(f64::INFINITY, f64::min), ts.iter().copied().fold(f64::NEG_INFINITY, f64::max))
    };
    let mut slabs: Vec<(f64, f64, Vec<Ent>)> = Vec::new();
    for k in 0..levels.len() - 1 {
        let (ta, tb) = (levels[k], levels[k + 1]);
        let mid = (ta + tb) / 2.0;
        let mut ents: Vec<Ent> = Vec::new();
        for &i in &walls {
            let (t0, t1) = span(i);
            if !(t0 < mid && t1 > mid) {
                continue;
            }
            let f = &b.faces[i];
            let pts: Vec<[f64; 2]> = f.verts.iter().map(|p| q2(*p)).collect();
            match f.surf {
                Surf::Plane { o, n } => {
                    let n2 = [dot(n, u), dot(n, w)];
                    let l = n2[0].hypot(n2[1]);
                    let n2 = [n2[0] / l, n2[1] / l];
                    let hh = dot(o, n) / l;
                    let tt = [-n2[1], n2[0]];
                    // the wall where it crosses this layer: a wall that isn't a rectangle (an
                    // L beside a step or notch) is narrower in some layers than its corners
                    let mut sv: Vec<f64> = Vec::new();
                    for (p, q) in &f.segs {
                        let (tp, tq) = (dot(*p, d), dot(*q, d));
                        if (tp - mid) * (tq - mid) < 0.0 {
                            let x = add(*p, mul(sub(*q, *p), (mid - tp) / (tq - tp)));
                            let x2 = q2(x);
                            sv.push(x2[0] * tt[0] + x2[1] * tt[1]);
                        }
                    }
                    if sv.len() < 2 {
                        sv = pts.iter().map(|p| p[0] * tt[0] + p[1] * tt[1]).collect();
                    }
                    let (s0, s1) = (sv.iter().copied().fold(f64::INFINITY, f64::min), sv.iter().copied().fold(f64::NEG_INFINITY, f64::max));
                    let at = |s: f64| [n2[0] * hh + tt[0] * s, n2[1] * hh + tt[1] * s];
                    ents.push(Ent::Line(at(s0), at(s1)));
                }
                Surf::Cyl { o, r, .. } => {
                    let c = q2(o);
                    // where it crosses this layer (as a flat wall), else its corners
                    let mut cross: Vec<[f64; 2]> = Vec::new();
                    for (p, q) in &f.segs {
                        let (tp, tq) = (dot(*p, d), dot(*q, d));
                        if (tp - mid) * (tq - mid) < 0.0 {
                            cross.push(q2(add(*p, mul(sub(*q, *p), (mid - tp) / (tq - tp)))));
                        }
                    }
                    // (crossings at one angle are a seam stored as two edges: none)
                    let distinct = {
                        let mut a: Vec<f64> = cross.iter().map(|p| angle(c, *p)).collect();
                        a.sort_by(|x, y| x.total_cmp(y));
                        a.dedup_by(|x, y| (*x - *y).abs() < 1e-6);
                        a.len()
                    };
                    if distinct < 2 {
                        cross.clear();
                    }
                    // (a whole round with a flat in one layer is an arc there)
                    if f.sweep > 2.0 * PI - 0.05 && cross.len() < 2 {
                        ents.push(Ent::Circle { c, r });
                    } else {
                        // then the way round its measured sweep goes
                        let clipped = cross.len() >= 2;
                        let pts = if clipped { cross } else { pts.clone() };
                        let a = covering_arc(c, r, &pts).ok_or("a rounded wall whose ends can't be found")?;
                        let a = match a {
                            Ent::Arc { s: sa, e: ea, m } => {
                                let span = |m: [f64; 2]| {
                                    let (a0, am, a1) = (angle(c, sa), angle(c, m), angle(c, ea));
                                    let ccw = (am - a0).rem_euclid(2.0 * PI) < (a1 - a0).rem_euclid(2.0 * PI);
                                    if ccw { (a1 - a0).rem_euclid(2.0 * PI) } else { (a0 - a1).rem_euclid(2.0 * PI) }
                                };
                                let other = [2.0 * c[0] - m[0], 2.0 * c[1] - m[1]];
                                // near a half circle both ways measure alike: then the way the
                                // face itself lies (its middle's side of the chord)
                                let (dm, dother) = ((span(m) - f.sweep).abs(), (span(other) - f.sweep).abs());
                                // (a slice of a wall in one layer can't go further round than the
                                // whole wall does)
                                let use_other = if clipped && span(m) > f.sweep + 0.05 {
                                    true
                                } else if clipped && span(other) > f.sweep + 0.05 {
                                    false
                                } else if clipped && f.sweep < PI {
                                    span(other) < span(m)
                                } else if (dm - dother).abs() > 0.05 {
                                    dother < dm
                                } else {
                                    let fc = q2(f.centre());
                                    let side = |p: [f64; 2]| (p[0] - c[0]) * (fc[0] - c[0]) + (p[1] - c[1]) * (fc[1] - c[1]);
                                    side(other) > side(m)
                                };
                                if use_other { Ent::Arc { s: sa, e: ea, m: other } } else { Ent::Arc { s: sa, e: ea, m } }
                            }
                            x => x,
                        };
                        ents.push(a);
                    }
                }
                _ => {}
            }
        }
        if ents.is_empty() {
            continue;
        }
        if std::env::var_os("F3DCONVERT_DEBUG").is_some() {
            eprintln!("plate layer {ta:.4}..{tb:.4}: {:?}", ents);
        }
        // a piece shorter than the snap (a sliver face of a faceted curve) would fold back
        // on itself once its ends are snapped: left out, its neighbours meet across it
        if ents.len() > 3 {
            ents.retain(|e| match e {
                Ent::Line(a, b) => (b[0] - a[0]).hypot(b[1] - a[1]) >= 0.002,
                Ent::Arc { s, e, .. } => (e[0] - s[0]).hypot(e[1] - s[1]) >= 0.002,
                Ent::Circle { .. } => true,
            });
        }
        let ents = close(ents, "a plate's outline")?;
        // a layer like the one under it makes that one thicker
        let same = |a: &[Ent], b2: &[Ent]| a.len() == b2.len() && format!("{a:?}") == format!("{b2:?}");
        match slabs.last_mut() {
            Some(last) if (last.1 - ta).abs() < 1e-9 && same(&last.2, &ents) => last.1 = tb,
            _ => slabs.push((ta, tb, ents)),
        }
    }
    if slabs.is_empty() {
        return Err("not a plate".into());
    }
    used.extend(walls.iter().copied());
    if std::env::var_os("F3DCONVERT_DEBUG").is_some() {
        eprintln!("plate along {:?}: {} layer(s) {:?}", d, slabs.len(), slabs.iter().map(|s| (s.0, s.1, s.2.len())).collect::<Vec<_>>());
    }
    Ok((Stock::Plate { d, u, slabs }, used))
}
