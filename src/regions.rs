//! Which of a sketch's regions a step used, when Fusion's file gives only its own number for them:
//! told by the finished part. What a join adds is there in the end, or a later cut takes it; what
//! a cut takes is gone.
use crate::brep::{Brep, V3};
use serde_json::{json, Value};
use std::collections::HashMap;

type P2 = [f64; 2];

fn dot(a: V3, b: V3) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

fn sub(a: V3, b: V3) -> V3 {
    [a[0] - b[0], a[1] - b[1], a[2] - b[2]]
}

fn cross(a: V3, b: V3) -> V3 {
    [a[1] * b[2] - a[2] * b[1], a[2] * b[0] - a[0] * b[2], a[0] * b[1] - a[1] * b[0]]
}

fn a3(v: &Value) -> Option<V3> {
    Some([v[0].as_f64()?, v[1].as_f64()?, v[2].as_f64()?])
}

fn a2(v: &Value) -> Option<P2> {
    Some([v[0].as_f64()?, v[1].as_f64()?])
}

/// Is a point inside the part? By the crossings of a ray with its mesh, three rays voting.
pub fn solid_at(tris: &[[V3; 3]], p: V3) -> bool {
    let rays = [[0.5377, 0.2713, 0.7983], [-0.3119, 0.8411, -0.4418], [0.7717, -0.5921, -0.2323]];
    rays.iter().filter(|&&d| {
        let mut n = 0;
        for t in tris {
            let (e1, e2) = (sub(t[1], t[0]), sub(t[2], t[0]));
            let h = cross(d, e2);
            let det = dot(e1, h);
            if det.abs() < 1e-14 {
                continue;
            }
            let s = sub(p, t[0]);
            let u = dot(s, h) / det;
            let q = cross(s, e1);
            let v = dot(d, q) / det;
            if u >= 0.0 && v >= 0.0 && u + v <= 1.0 && dot(e2, q) / det > 0.0 {
                n += 1;
            }
        }
        n % 2 == 1
    }).count() >= 2
}

/// A sketch's plane and its regions, on a grid: each cell's region (0: outside them all).
struct Sketch {
    o: V3,
    x: V3,
    y: V3,
    at: P2,
    step: f64,
    size: [usize; 2],
    label: Vec<usize>,
    /// Each region's cells, the one furthest from any curve first.
    cells: Vec<Vec<usize>>,
}

impl Sketch {
    fn middle(&self, i: usize) -> P2 {
        [self.at[0] + (i % self.size[0]) as f64 * self.step, self.at[1] + (i / self.size[0]) as f64 * self.step]
    }

    fn region(&self, p: P2) -> usize {
        let k = [0, 1].map(|k| ((p[k] - self.at[k]) / self.step).round());
        if k[0] < 0.0 || k[1] < 0.0 || k[0] >= self.size[0] as f64 || k[1] >= self.size[1] as f64 {
            return 0;
        }
        self.label[k[1] as usize * self.size[0] + k[0] as usize]
    }

    fn new((o, x, y): (V3, V3, V3), segs: &[(P2, P2)], across: f64) -> Option<Sketch> {
        let (mut lo, mut hi) = ([f64::MAX; 2], [f64::MIN; 2]);
        for p in segs.iter().flat_map(|s| [s.0, s.1]) {
            for k in 0..2 {
                lo[k] = lo[k].min(p[k]);
                hi[k] = hi[k].max(p[k]);
            }
        }
        let step = (hi[0] - lo[0]).max(hi[1] - lo[1]) / across;
        if step.is_nan() || step < 1e-6 {
            return None;
        }
        // (off the curves: they like round numbers)
        let at = [lo[0] - 2.3713 * step, lo[1] - 2.6137 * step];
        let size = [0, 1].map(|k| ((hi[k] - at[k]) / step).ceil() as usize + 3);
        let n = size[0] * size[1];
        // which cells can't be passed between: a curve runs there
        let (mut right, mut up) = (vec![false; n], vec![false; n]);
        for &(a, b) in segs {
            for (axis, wall) in [(0usize, &mut right), (1usize, &mut up)] {
                // (the lines of cell middles along `axis`, each at a value of the other)
                let c = 1 - axis;
                let (t0, t1) = ((a[c].min(b[c]) - at[c]) / step, (a[c].max(b[c]) - at[c]) / step);
                let mut j = t0.ceil().max(0.0) as usize;
                while (j as f64) <= t1 && j < size[c] {
                    let v = at[c] + j as f64 * step;
                    if (b[c] - a[c]).abs() > 1e-12 {
                        let f = (v - a[c]) / (b[c] - a[c]);
                        let i = ((a[axis] + (b[axis] - a[axis]) * f - at[axis]) / step).floor();
                        if i >= 0.0 && (i as usize) < size[axis] {
                            let cell = if axis == 0 { j * size[0] + i as usize } else { i as usize * size[0] + j };
                            wall[cell] = true;
                        }
                    }
                    j += 1;
                }
            }
        }
        let mut label = vec![usize::MAX; n];
        let mut cells: Vec<Vec<usize>> = Vec::new();
        for start in 0..n {
            if label[start] != usize::MAX {
                continue;
            }
            let id = cells.len();
            let mut mine = vec![start];
            label[start] = id;
            let mut k = 0;
            while k < mine.len() {
                let c = mine[k];
                k += 1;
                let (i, j) = (c % size[0], c / size[0]);
                let mut go = |to: usize, blocked: bool| {
                    if !blocked && label[to] == usize::MAX {
                        label[to] = id;
                        mine.push(to);
                    }
                };
                if i + 1 < size[0] {
                    go(c + 1, right[c]);
                }
                if i > 0 {
                    go(c - 1, right[c - 1]);
                }
                if j + 1 < size[1] {
                    go(c + size[0], up[c]);
                }
                if j > 0 {
                    go(c - size[0], up[c - size[0]]);
                }
            }
            cells.push(mine);
        }
        let mut s = Sketch { o, x, y, at, step, size, label, cells };
        // (the first is the outside: the grid's corner is clear of every curve)
        for id in 1..s.cells.len() {
            let far = |c: usize| {
                let p = s.middle(c);
                segs.iter().map(|&(a, b)| {
                    let (d, e) = ([b[0] - a[0], b[1] - a[1]], [p[0] - a[0], p[1] - a[1]]);
                    let t = ((d[0] * e[0] + d[1] * e[1]) / (d[0] * d[0] + d[1] * d[1]).max(1e-30)).clamp(0.0, 1.0);
                    (e[0] - t * d[0]).hypot(e[1] - t * d[1])
                }).fold(f64::MAX, f64::min)
            };
            let every = (s.cells[id].len() / 400).max(1);
            let best = (0..s.cells[id].len()).step_by(every).max_by(|&a, &b| far(s.cells[id][a]).total_cmp(&far(s.cells[id][b]))).unwrap_or(0);
            s.cells[id].swap(0, best);
        }
        Some(s)
    }
}

/// An extrude: its command, its sketch, how far it reaches along the sketch's normal, whether it
/// cuts, and the regions it takes (None: not known).
struct Step {
    cmd: usize,
    sketch: usize,
    span: (f64, f64),
    cut: bool,
    takes: Option<Vec<usize>>,
    /// Those regions are the step's own, each given by a point in it.
    sure: bool,
    /// A whole turn about this line of the sketch's plane instead.
    turn: Option<(V3, V3)>,
}

impl Step {
    /// The regions a point is in, by what the step sweeps (0: none).
    fn over(&self, k: &Sketch, p: V3) -> [usize; 2] {
        let at = |p: V3| {
            let v = sub(p, k.o);
            k.region([dot(v, k.x), dot(v, k.y)])
        };
        match self.turn {
            None => {
                let t = dot(sub(p, k.o), cross(k.x, k.y));
                [if t > self.span.0 && t < self.span.1 { at(p) } else { 0 }, 0]
            }
            // (turned back into the sketch's plane, on either side of the axis)
            Some((o, d)) => {
                let v = sub(p, o);
                let h = dot(v, d);
                let r = (dot(v, v) - h * h).max(0.0).sqrt();
                let e = cross(cross(k.x, k.y), d);
                [r, -r].map(|r| at([0, 1, 2].map(|i| o[i] + d[i] * h + e[i] * r)))
            }
        }
    }
}

fn arc(a: P2, m: P2, b: P2) -> Option<Vec<P2>> {
    let d = 2.0 * (a[0] * (m[1] - b[1]) + m[0] * (b[1] - a[1]) + b[0] * (a[1] - m[1]));
    if d.abs() < 1e-12 {
        return None;
    }
    let sq = |p: P2| p[0] * p[0] + p[1] * p[1];
    let c = [(sq(a) * (m[1] - b[1]) + sq(m) * (b[1] - a[1]) + sq(b) * (a[1] - m[1])) / d, (sq(a) * (b[0] - m[0]) + sq(m) * (a[0] - b[0]) + sq(b) * (m[0] - a[0])) / d];
    let ang = |p: P2| (p[1] - c[1]).atan2(p[0] - c[0]);
    let tau = std::f64::consts::TAU;
    let (t0, tm, t1) = (ang(a), (ang(m) - ang(a)).rem_euclid(tau), (ang(b) - ang(a)).rem_euclid(tau));
    let turn = if tm <= t1 { t1 } else { t1 - tau };
    let r = (a[0] - c[0]).hypot(a[1] - c[1]);
    let mut out: Vec<P2> = (0..=48).map(|k| t0 + turn * k as f64 / 48.0).map(|t| [c[0] + r * t.cos(), c[1] + r * t.sin()]).collect();
    out[0] = a;
    out[48] = b;
    Some(out)
}

/// The commands with a first extrude that makes several bodies at once (one for each region)
/// making only what is part of this one; None when that changes nothing.
pub fn only_its_own(cmds: &[Value], b: &Brep) -> Option<Vec<Value>> {
    let tris: Vec<[V3; 3]> = b.faces.iter().flat_map(|f| f.tris.iter().copied()).collect();
    let mut out = cmds.to_vec();
    let mut plane: Option<(V3, V3, V3)> = None;
    for c in out.iter_mut() {
        if c["command"] == "sketch.create" {
            let p = &c["params"]["plane"];
            plane = a3(&p["origin"]).zip(a3(&p["x_dir"])).zip(a3(&p["y_dir"])).map(|((o, x), y)| (o, x, y));
        }
        if c["command"] != "solid.extrude" || c["params"]["operation"] != "new" {
            continue;
        }
        let (o, x, y) = plane?;
        let p = &c["params"];
        let far = p["distance"].as_f64()? / 2.0;
        let off = p["start_offset"].as_f64().unwrap_or(0.0);
        let h = match p["direction"].as_str()? {
            "positive" => off + far,
            "negative" => off - far,
            _ => off,
        };
        let n = cross(x, y);
        let all = p["profiles"].as_array().filter(|a| a.len() > 1)?;
        let its: Vec<Value> = all.iter().filter(|q| a2(&q["point"]).is_some_and(|q| solid_at(&tris, [0, 1, 2].map(|k| o[k] + x[k] * q[0] + y[k] * q[1] + n[k] * h)))).cloned().collect();
        if its.is_empty() || its.len() == all.len() {
            return None;
        }
        c["params"]["profiles"] = json!(its);
        return Some(out);
    }
    None
}

/// The commands with each extrude that takes every region of its sketch taking only those the
/// finished part bears out (`most`: how much of what a join adds must be accounted for); None when
/// that changes nothing.
pub fn choose(cmds: &[Value], b: &Brep, most: f64) -> Option<Vec<Value>> {
    chosen(cmds, b, most, false)
}

/// How many curves make a sketch a whole drawing: every region of it at once is more than SolidCraft
/// gets through in the time there is.
const DRAWING: usize = 500;

/// Does a step take every region of a sketch that is a whole drawing?
pub fn takes_a_drawing(cmds: &[Value]) -> bool {
    let mut curves: HashMap<&str, usize> = HashMap::new();
    let mut open = "";
    for c in cmds {
        match c["command"].as_str().unwrap_or("") {
            "sketch.create" => open = c["params"]["name"].as_str().unwrap_or(""),
            "sketch.finish" => {}
            s if s.starts_with("sketch.") => *curves.entry(open).or_insert(0) += 1,
            "solid.extrude" if c["params"]["profiles"].is_null() => {
                if c["params"]["sketch"].as_str().is_some_and(|s| curves.get(s).is_some_and(|n| *n > DRAWING)) {
                    return true;
                }
            }
            _ => {}
        }
    }
    false
}

/// `choose` before anything is built, for a drawing: on a finer grid, a cut's region left to the
/// step that already cuts it as deep, and each such step's sketch drawn with only the curves near
/// what it takes.
pub fn choose_first(cmds: &[Value], b: &Brep) -> Option<Vec<Value>> {
    chosen(cmds, b, 0.97, true)
}

fn chosen(cmds: &[Value], b: &Brep, most: f64, drawing: bool) -> Option<Vec<Value>> {
    let tris: Vec<[V3; 3]> = b.faces.iter().flat_map(|f| f.tris.iter().copied()).collect();
    if tris.is_empty() || !cmds.iter().any(|c| (c["command"] == "solid.extrude" || c["command"] == "solid.revolve") && c["params"]["sketch"].is_string() && c["params"]["profiles"].is_null()) {
        return None;
    }
    // (each sketch's straight lines, in order: a revolve's axis is named by its number)
    let mut lines: Vec<(V3, V3)> = Vec::new();
    let mut axes: HashMap<String, Vec<(V3, V3)>> = HashMap::new();
    let mut sketches: Vec<Sketch> = Vec::new();
    let mut named: HashMap<String, usize> = HashMap::new();
    let mut steps: Vec<Step> = Vec::new();
    let mut open: Option<(String, (V3, V3, V3))> = None;
    let mut segs: Vec<(P2, P2)> = Vec::new();
    let mut known = true;
    for (k, c) in cmds.iter().enumerate() {
        let p = &c["params"];
        let mut draw = |pts: Option<Vec<P2>>| match pts {
            Some(v) => segs.extend(v.windows(2).map(|w| (w[0], w[1]))),
            None => known = false,
        };
        match c["command"].as_str().unwrap_or("") {
            "sketch.create" => {
                segs.clear();
                lines.clear();
                known = true;
                open = a3(&p["plane"]["origin"]).zip(a3(&p["plane"]["x_dir"])).zip(a3(&p["plane"]["y_dir"])).map(|((o, x), y)| (p["name"].as_str().unwrap_or("").to_string(), (o, x, y)));
            }
            "sketch.line" => {
                if let (Some((_, (o, x, y))), Some(a), Some(b)) = (&open, a2(&p["points"][0]), a2(&p["points"][1])) {
                    let at = |q: P2| [0, 1, 2].map(|k| o[k] + x[k] * q[0] + y[k] * q[1]);
                    lines.push((at(a), at(b)));
                }
                draw(p["points"].as_array().and_then(|a| a.iter().map(a2).collect()))
            }
            "sketch.arc.three_point" => draw((|| arc(a2(&p["start"])?, a2(&p["through"])?, a2(&p["end"])?))()),
            "sketch.circle.center" => draw((|| {
                let (q, r) = (a2(&p["center"])?, p["radius"].as_f64()?);
                Some((0..=96).map(|i| i as f64 / 96.0 * std::f64::consts::TAU).map(|t| [q[0] + r * t.cos(), q[1] + r * t.sin()]).collect())
            })()),
            "sketch.finish" => {
                if let Some((name, pl)) = open.take().filter(|_| known) {
                    if let Some(s) = Sketch::new(pl, &segs, if drawing { 1040.0 } else { 260.0 }) {
                        axes.insert(name.clone(), lines.clone());
                        named.insert(name, sketches.len());
                        sketches.push(s);
                    }
                }
            }
            s @ ("sketch.ellipse" | "sketch.spline.control_knots") => draw(crate::replay::drawn_points(s, p)),
            s if s.starts_with("sketch.") => known = false,
            "solid.extrude" => {
                let Some(&sk) = p["sketch"].as_str().and_then(|s| named.get(s)) else { continue };
                if !p["from"].is_null() || !p["to"].is_null() {
                    continue;
                }
                let both = p["direction"] == "symmetric" && p["through_all"] != true && p["distance2"].is_null();
                let back = match p["direction"].as_str() {
                    Some("positive") => false,
                    Some("negative") => true,
                    _ if both => false,
                    _ => continue,
                };
                let far = if p["through_all"] == true { 1e4 } else if let Some(d) = p["distance"].as_f64() { d } else { continue };
                let off = p["start_offset"].as_f64().unwrap_or(0.0);
                let d2 = p["distance2"].as_f64().unwrap_or(0.0);
                let span = if both { (off - far / 2.0, off + far / 2.0) } else if back { (off - far, off + d2) } else { (off - d2, off + far) };
                let n = sketches[sk].cells.len();
                let takes = match p["profiles"].as_array() {
                    None if n <= 2 => Some((1..n).collect()),
                    None => None,
                    Some(a) => Some(match a.iter().map(|q| a2(&q["point"])).collect::<Option<Vec<P2>>>() {
                        Some(pts) => pts.iter().map(|&q| sketches[sk].region(q)).filter(|r| *r > 0).collect(),
                        None => (1..n).collect(),
                    }),
                };
                let sure = p["profiles"].as_array().map_or(n <= 2, |a| a.iter().all(|q| a2(&q["point"]).is_some()));
                steps.push(Step { cmd: k, sketch: sk, span, cut: p["operation"] == "cut", takes, sure, turn: None });
            }
            "solid.revolve" if p["angle"].as_f64().is_some_and(|a| a > 360.0 - 1e-6) => {
                let Some((name, &sk)) = p["sketch"].as_str().and_then(|s| Some((s, named.get(s)?))) else { continue };
                let line = match p["axis"].as_str() {
                    Some(l) => l.strip_prefix('l').and_then(|n| n.parse::<usize>().ok()).and_then(|n| axes.get(name)?.get(n.checked_sub(1)?).copied()).map(|(a, b)| (a, sub(b, a))),
                    None => a3(&p["axis"]["origin"]).zip(a3(&p["axis"]["dir"])),
                };
                let Some((o, d)) = line else { continue };
                let l = dot(d, d).sqrt();
                let of = &sketches[sk];
                let n = cross(of.x, of.y);
                if l < 1e-9 || dot(d, n).abs() > 1e-6 * l || dot(sub(o, of.o), n).abs() > 1e-4 {
                    continue;
                }
                let m = of.cells.len();
                let takes = match p["profiles"].as_array() {
                    None if m <= 2 => Some((1..m).collect()),
                    None => None,
                    Some(a) => Some(match a.iter().map(|q| a2(&q["point"])).collect::<Option<Vec<P2>>>() {
                        Some(pts) => pts.iter().map(|&q| of.region(q)).filter(|r| *r > 0).collect(),
                        None => (1..m).collect(),
                    }),
                };
                steps.push(Step { cmd: k, sketch: sk, span: (0.0, 0.0), cut: p["operation"] == "cut", takes, sure: false, turn: Some((o, d.map(|v| v / l))) });
            }
            _ => {}
        }
    }
    // points through a region's depth: whether each is solid in the end
    // (closer together for a drawing: a floor left between two other steps' cuts is thin)
    let depths: Vec<f64> = if drawing { (0..20).map(|i| (i as f64 + 0.47) / 20.0).collect() } else { vec![0.07, 0.29, 0.5, 0.71, 0.93] };
    let sample = |s: &Sketch, r: usize, (lo, hi): (f64, f64), turn: Option<(V3, V3)>| -> Vec<V3> {
        let n = cross(s.x, s.y);
        let cells = &s.cells[r];
        let every = (cells.len() as f64 / 60.0).max(1.0);
        (0..60).map(|i| (i as f64 * every) as usize).take_while(|i| *i < cells.len()).flat_map(|i| {
            let q = s.middle(cells[i]);
            let at = |f: f64| -> V3 {
                if let Some((o, d)) = turn {
                    let v = sub([0, 1, 2].map(|k| s.o[k] + s.x[k] * q[0] + s.y[k] * q[1]), o);
                    let (h, a) = (dot(v, d), std::f64::consts::TAU * f);
                    let e = [0, 1, 2].map(|k| v[k] - d[k] * h);
                    let g = cross(d, e);
                    return [0, 1, 2].map(|k| o[k] + d[k] * h + e[k] * a.cos() + g[k] * a.sin());
                }
                let t = lo + (hi - lo) * f;
                [0, 1, 2].map(|k| s.o[k] + s.x[k] * q[0] + s.y[k] * q[1] + n[k] * t)
            };
            depths.iter().map(|f| at(*f)).collect::<Vec<_>>()
        }).collect()
    };
    // (what a later split takes away tells nothing: only the kept side does)
    let splits: Vec<(usize, V3, V3)> = cmds.iter().enumerate().filter(|(_, c)| c["command"] == "solid.split_body").filter_map(|(k, c)| {
        let p = &c["params"];
        let (o, n) = (a3(&p["trim_planes"][0]["origin"])?, a3(&p["trim_planes"][0]["normal"])?);
        Some((k, o, if p["trim_piece"]["sides"][0].as_bool()? { n } else { n.map(|v| -v) }))
    }).collect();
    let kept = |cmd: usize, pts: Vec<V3>| -> Vec<V3> { pts.into_iter().filter(|p| splits.iter().all(|(k, o, n)| *k < cmd || dot(sub(*p, *o), *n) > 0.0)).collect() };
    let share = |pts: &[V3], ok: &dyn Fn(V3) -> bool| pts.iter().filter(|p| ok(**p)).count() as f64 / pts.len().max(1) as f64;
    let asked: Vec<usize> = (0..steps.len()).filter(|&i| steps[i].takes.is_none()).collect();
    // the cuts first: they say what a join may have lost since
    for cuts in [true, false] {
        let mut these: Vec<usize> = asked.iter().copied().filter(|&i| steps[i].cut == cuts).collect();
        if drawing && cuts {
            // (the deepest first: what it takes, a shallower one needn't)
            these.sort_by(|&x, &y| (steps[y].span.1 - steps[y].span.0).total_cmp(&(steps[x].span.1 - steps[x].span.0)));
        }
        for i in these {
            let s = &sketches[steps[i].sketch];
            let gone = |p: V3| steps[i + 1..].iter().filter(|c| c.cut).any(|c| {
                c.takes.as_ref().is_some_and(|r| c.over(&sketches[c.sketch], p).iter().any(|a| *a > 0 && r.contains(a)))
            });
            // (a flat moved in since takes what lay over it; a round takes its corner)
            let moved = |p: V3| cmds[steps[i].cmd + 1..].iter().filter(|c| c["command"] == "solid.offset_face").any(|c| {
                let Some(d) = c["params"]["distance"].as_f64().map(|d| -d).filter(|d| *d > 0.0) else { return false };
                c["params"]["faces"].as_array().into_iter().flatten().filter_map(a3).any(|q| b.faces.iter().any(|f| f.plane_normal().is_some_and(|(o, n)| {
                    let h = dot(sub(p, o), n);
                    (dot(sub(q, o), n) - d).abs() < 2e-3 && h > 0.0 && h < d && (0..3).all(|k| p[k] > f.bbox[k] - 3.0 * d && p[k] < f.bbox[k + 3] + 3.0 * d)
                })))
            });
            let rounded = |p: V3| b.faces.iter().filter(|f| !f.reversed).any(|f| {
                let (d, r) = match f.surf {
                    crate::brep::Surf::Cyl { o, a, r } => { let w = cross(sub(p, o), a); (dot(w, w).sqrt(), r) }
                    crate::brep::Surf::Torus { c, a, major, minor } => {
                        let v = sub(p, c);
                        let w = cross(v, a);
                        ((dot(w, w).sqrt() - major).hypot(dot(v, a)), minor)
                    }
                    _ => return false,
                };
                d > r && d < 1.45 * r && (0..3).all(|k| p[k] > f.bbox[k] - 0.3 * r && p[k] < f.bbox[k + 3] + 0.3 * r)
            });
            // (a cut through all is judged where the part is, not in the air past it)
            let mut span = steps[i].span;
            if cmds[steps[i].cmd]["params"]["through_all"] == true {
                let n = cross(s.x, s.y);
                let (lo, hi) = tris.iter().flatten().map(|v| dot(sub(*v, s.o), n)).fold((f64::MAX, f64::MIN), |(a, b), t| (a.min(t), b.max(t)));
                if span.0.max(lo) < span.1.min(hi) {
                    span = (span.0.max(lo), span.1.min(hi));
                }
            }
            let mut shares: Vec<(usize, f64)> = Vec::new();
            let mut fits: Vec<usize> = (1..s.cells.len()).filter(|&r| s.cells[r].len() >= 4).filter(|&r| {
                let pts = kept(steps[i].cmd, sample(s, r, span, steps[i].turn));
                let left = share(&pts, &|p| solid_at(&tris, p));
                // (a join nothing is left of wasn't one)
                let q = if cuts { 1.0 - left } else if left < 0.1 { left } else { share(&pts, &|p| solid_at(&tris, p) || gone(p) || moved(p) || rounded(p)) };
                if std::env::var_os("F3DCONVERT_DEBUG").is_some() {
                    let m = s.middle(s.cells[r][0]);
                    eprintln!("  {}: region at ({:.2}, {:.2}) fits the finished part {:.0} %", cmds[steps[i].cmd]["params"]["name"].as_str().unwrap_or(""), m[0], m[1], q * 100.0);
                }
                if drawing && cuts && steps.iter().enumerate().any(|(j, c)| {
                    j != i && c.cut && c.sure && c.takes.as_ref().is_some_and(|t| {
                        share(&pts, &|p| c.over(&sketches[c.sketch], p).iter().any(|a| *a > 0 && t.contains(a))) > 0.95
                    })
                }) {
                    return false;
                }
                shares.push((r, q));
                // (rounds made since fill a cut's corners a little)
                q > if cuts && drawing { 0.93 } else if cuts { 0.85 } else { most }
            }).collect();
            // (a join none of them is all of, one there but for a part and the rest not at all: a rod
            // whose end a thread was cut in)
            if !cuts && fits.is_empty() {
                let (some, none): (Vec<(usize, f64)>, Vec<(usize, f64)>) = shares.iter().partition(|x| x.1 > 0.7);
                if some.len() == 1 && !none.is_empty() && none.iter().all(|x| x.1 < 0.1) {
                    fits.push(some[0].0);
                }
            }
            steps[i].takes = Some(fits);
            steps[i].sure = true;
        }
    }
    let mut out = cmds.to_vec();
    let mut changed = false;
    let mut spare: Vec<usize> = Vec::new();
    for i in asked {
        let s = &sketches[steps[i].sketch];
        let takes = steps[i].takes.clone().unwrap_or_default();
        // (all of them, in one body: said so too, as a loop inside another is a hole else)
        let new = out[steps[i].cmd]["params"]["operation"] == "new" && takes.len() > 1;
        if takes.is_empty() || !new && takes.len() == (1..s.cells.len()).filter(|&r| s.cells[r].len() >= 4).count() {
            continue;
        }
        // (regions side by side as one, the curves between them left out: SolidCraft can lose one of them)
        let mut takes = takes;
        if drawing && steps[i].turn.is_none() {
            let (gone, one) = spare_curves(cmds, steps[i].cmd, s, &takes);
            spare.extend(gone);
            takes = one;
        }
        out[steps[i].cmd]["params"]["profiles"] = json!(takes.iter().map(|&r| {
            let q = s.middle(s.cells[r][0]);
            json!({"point": q.map(|v| (v * 1e6).round() / 1e6)})
        }).collect::<Vec<_>>());
        if new {
            out[steps[i].cmd]["params"]["touching"] = json!("one_body");
        }
        changed = true;
    }
    if !changed {
        return None;
    }
    spare.sort();
    let mut k = 0;
    out.retain(|_| {
        k += 1;
        spare.binary_search(&(k - 1)).is_err()
    });
    Some(out)
}

/// Each flat moved into the part that ends in an inside bend, cut down instead, bend and all:
/// SolidCraft leaves such a bend where it was, or can't move the flat for it; Fusion slides it down
/// the wall it comes from. The cut's shape is the finished part's. None when there is no such flat.
pub fn bends_follow(cmds: &[Value], b: &Brep) -> Option<Vec<Value>> {
    let mut changed = false;
    let mut out: Vec<Value> = Vec::new();
    for c in cmds {
        match cut_down(c, b) {
            Some(cut) => {
                changed = true;
                out.extend(cut);
            }
            None => out.push(c.clone()),
        }
    }
    changed.then_some(out)
}

fn cut_down(c: &Value, b: &Brep) -> Option<Vec<Value>> {
    use crate::brep::Surf;
    let add = |a: V3, b: V3, k: f64| [a[0] + b[0] * k, a[1] + b[1] * k, a[2] + b[2] * k];
    let r9 = |x: f64| (x * 1e9).round() / 1e9 + 0.0;
    let p = &c["params"];
    let dist = p["distance"].as_f64().filter(|d| *d < -1e-6 && c["command"] == "solid.offset_face")?;
    let (body, name) = (p["body"].as_str()?, p["name"].as_str().unwrap_or("Offset"));
    let [q] = p["faces"].as_array()?.as_slice() else { return None };
    let q = a3(q)?;
    // the finished flats that lie where it went, and the inside bends tangent to them
    let mut bends = Vec::new();
    for (i, f) in b.faces.iter().enumerate() {
        let Some((fo, n)) = f.plane_normal() else { continue };
        if (dot(sub(q, fo), n) + dist).abs() > 2e-3 {
            continue;
        }
        for &j in &f.neighbours {
            let g = &b.faces[j];
            let Surf::Cyl { o, a, r } = g.surf else { continue };
            if !g.reversed || dot(a, n).abs() > 1e-6 || (dot(sub(o, fo), n) - r).abs() > 2e-3 {
                continue;
            }
            // (the wall it comes from: another flat it is tangent to, not one that leans over)
            let wall = g.neighbours.iter().filter(|&&k| k != i).find_map(|&k| {
                let (wo, m) = b.faces[k].plane_normal()?;
                (dot(m, a).abs() < 1e-6 && dot(m, n) < 1.0 - 1e-6 && dot(m, n) > -1e-6 && (dot(sub(o, wo), m) - r).abs() < 2e-3).then_some((m, k))
            });
            if let Some((m, k)) = wall {
                bends.push((i, j, k, n, m, o, a, r));
            }
        }
    }
    let [(i, j, wall, n, m, o, a, r)] = bends[..] else { return None };
    // up the wall, and along the flat away from it
    let u = cross(a, m);
    let un = dot(u, n);
    let e = cross(a, n);
    let e = if dot(e, m) < 0.0 { e.map(|x| -x) } else { e };
    if un.abs() < 0.05 {
        return None;
    }
    let u = if un < 0.0 { u.map(|x| -x) } else { u };
    let past = (r / 3.0).min(1.0);
    // (how wide: with the rounds since made along its edges)
    let near = |k: usize| b.faces[k].verts.iter().copied();
    let (t0, t1) = b.faces[j].neighbours.iter().filter(|&&k| k != i && k != wall).flat_map(|&k| near(k)).chain(near(j)).filter(|v| {
        let w = cross(sub(*v, o), a);
        dot(w, w).sqrt() < r + 2.0
    }).map(|v| dot(sub(v, o), a)).fold((f64::MAX, f64::MIN), |z, t| (z.0.min(t), z.1.max(t)));
    let far = b.faces[i].neighbours.iter().filter(|&&k| k != j).flat_map(|&k| near(k)).chain(near(i)).filter(|v| (dot(sub(*v, o), n) + r).abs() < 2.0).map(|v| dot(sub(v, o), e)).fold(0.0, f64::max);
    if t1 - t0 < 1e-3 || far < 1e-3 {
        return None;
    }
    // the section: down the wall, round the bend, along the flat, and back over the top
    let (on_wall, on_flat) = (m.map(|k| -k * r), n.map(|k| -k * r));
    let mid = {
        let s = add(n, m, 1.0);
        let l = dot(s, s).sqrt();
        s.map(|k| -k * r / l)
    };
    let up = add(on_wall, u, (past - dist) / un.abs());
    let out_of = add(up, m, past);
    let end = add(on_flat, e, far + past);
    let over = add(end, n, dot(sub(out_of, end), n));
    let (x, y) = (n, cross(a, n));
    let at = |v: V3| [r9(dot(v, x)), r9(dot(v, y))];
    let sk = format!("{name} profile");
    let mut out = vec![
        json!({"command": "sketch.create", "params": {"name": sk, "plane": {"origin": add(o, a, t0 - past).map(r9), "x_dir": x.map(r9), "y_dir": y.map(r9)}}}),
        json!({"command": "sketch.arc.three_point", "params": {"start": at(on_wall), "through": at(mid), "end": at(on_flat)}}),
    ];
    for v in [on_flat, end, over, out_of, up, on_wall].windows(2) {
        out.push(json!({"command": "sketch.line", "params": {"points": [at(v[0]), at(v[1])]}}));
    }
    out.push(json!({"command": "sketch.finish", "params": {}}));
    out.push(json!({"command": "solid.extrude", "params": {"sketch": sk, "direction": "positive", "distance": r9(t1 - t0 + 2.0 * past), "operation": "cut", "targets": [body], "name": name}}));
    Some(out)
}

/// The curves of a step's own sketch that run nowhere near the regions it takes, or only between two
/// of them, by their place in the commands; and the regions left, those so joined given once. (One left in that ends in the open does no harm; one left out of a region's edge
/// would open it, so what is near is kept.)
fn spare_curves(cmds: &[Value], step: usize, s: &Sketch, takes: &[usize]) -> (Vec<usize>, Vec<usize>) {
    const NEAR: i64 = 6;
    let name = &cmds[step]["params"]["sketch"];
    if cmds.iter().enumerate().any(|(k, c)| k != step && c["params"]["sketch"] == *name) {
        return (Vec::new(), takes.to_vec());
    }
    let Some(first) = cmds[..step].iter().rposition(|c| c["command"] == "sketch.create" && c["params"]["name"] == *name) else { return (Vec::new(), takes.to_vec()) };
    // the cells near what is taken
    let (w, h) = (s.size[0] as i64, s.size[1] as i64);
    let mut near = vec![false; s.label.len()];
    for &r in takes {
        for &c in &s.cells[r] {
            let (i, j) = (c as i64 % w, c as i64 / w);
            // (a cell with its own kind all round it adds nothing its neighbours don't)
            if i > 0 && j > 0 && i + 1 < w && j + 1 < h && [c - 1, c + 1, c - w as usize, c + w as usize].iter().all(|n| s.label[*n] == r) {
                near[c] = true;
                continue;
            }
            for y in (j - NEAR).max(0)..=(j + NEAR).min(h - 1) {
                for x in (i - NEAR).max(0)..=(i + NEAR).min(w - 1) {
                    near[(y * w + x) as usize] = true;
                }
            }
        }
    }
    let by = |q: P2| {
        let k = [0, 1].map(|k| ((q[k] - s.at[k]) / s.step).round());
        k[0] >= 0.0 && k[1] >= 0.0 && k[0] < w as f64 && k[1] < h as f64 && near[k[1] as usize * s.size[0] + k[0] as usize]
    };
    // which region each is joined to
    let mut with: HashMap<usize, usize> = takes.iter().map(|&r| (r, r)).collect();
    fn root(with: &HashMap<usize, usize>, mut r: usize) -> usize {
        while with[&r] != r {
            r = with[&r];
        }
        r
    }
    let mut gone = Vec::new();
    for k in first + 1..step {
        let p = &cmds[k]["params"];
        // (only lines: they are what a drawing has thousands of)
        if cmds[k]["command"] != "sketch.line" {
            continue;
        }
        let Some(pts) = p["points"].as_array().and_then(|a| a.iter().map(a2).collect::<Option<Vec<P2>>>()) else { continue };
        let far = !pts.windows(2).any(|e| {
            let n = ((e[1][0] - e[0][0]).hypot(e[1][1] - e[0][1]) / s.step).ceil().max(1.0);
            (0..=n as usize).any(|i| by([0, 1].map(|k| e[0][k] + (e[1][k] - e[0][k]) * i as f64 / n)))
        });
        if far {
            gone.push(k);
            continue;
        }
        // (the regions on its two sides, all along it)
        let mut sides: Option<(usize, usize)> = None;
        let between = pts.windows(2).all(|e| {
            let (d, l) = ([e[1][0] - e[0][0], e[1][1] - e[0][1]], (e[1][0] - e[0][0]).hypot(e[1][1] - e[0][1]));
            if l < 1e-9 {
                return true;
            }
            let n = (l / s.step).ceil().max(1.0);
            (0..=n as usize).all(|i| {
                let q = [0, 1].map(|k| e[0][k] + d[k] * i as f64 / n);
                let by = |w: f64| s.region([q[0] - d[1] / l * w * s.step, q[1] + d[0] / l * w * s.step]);
                let two = (by(1.5), by(-1.5));
                let same = sides.is_none_or(|t| t == two);
                sides = Some(two);
                same && takes.contains(&two.0) && takes.contains(&two.1)
            })
        });
        if let Some((a, b)) = sides.filter(|(a, b)| between && a != b) {
            let (a, b) = (root(&with, a), root(&with, b));
            with.insert(a.max(b), a.min(b));
            gone.push(k);
        }
    }
    let left = takes.iter().copied().filter(|r| with[r] == *r).collect();
    (gone, left)
}
