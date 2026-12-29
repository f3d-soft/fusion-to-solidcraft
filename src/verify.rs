//! Is the native rebuild the same part? Its faces are compared with the original's both
//! ways: every cylinder (axis line and radius) and every flat face's plane (normal and
//! position) of one must be in the other, apart from a modelled thread's own faces. The
//! volume must agree too, allowing for thread grooves the rebuild doesn't cut, and the
//! bounding box to 0.01 mm.

use crate::brep::*;

#[derive(Debug, Clone, Copy)]
enum Sig {
    Cyl { d: V3, f: V3, r: f64 },
    /// normal, height along it, the face's own middle and how far the face reaches from there
    Plane { n: V3, h: f64, q: V3, reach: f64 },
    /// apex, axis, half angle
    Cone { p: V3, d: V3, half: f64 },
    Torus { c: V3, d: V3, major: f64, minor: f64 },
    Sphere { c: V3, r: f64 },
    /// a point on the axis, axis, major direction, half-axes
    Ellip { f: V3, d: V3, u: V3, ra: f64, rb: f64 },
}

fn same(a: &Sig, b: &Sig) -> bool {
    match (a, b) {
        (Sig::Cyl { d, f, r }, Sig::Cyl { d: d2, f: f2, r: r2 }) => {
            (r - r2).abs() < 0.002 && norm(sub(*d, *d2)) < 1e-3 && dist(*f, *f2) < 0.01
        }
        (Sig::Plane { n, h, q, reach }, Sig::Plane { n: n2, h: h2, q: q2, reach: r2 }) => {
            let tilt = norm(sub(*n, *n2));
            // (or, on a part drawn far from the origin, where a hair of tilt makes a great
            // difference to the height there: each face on the other's plane where it lies)
            let v = sub(*q2, *q);
            tilt < 1e-3 && ((h - h2).abs() < 0.002 || (dot(v, *n).abs() < 0.002 && dot(v, *n2).abs() < 0.002 && tilt * reach.max(*r2) < 0.004))
        }
        (Sig::Cone { p, d, half }, Sig::Cone { p: p2, d: d2, half: h2 }) => {
            // (the surfaces within 0.01 of each other: a shallow cone's apex lies far off, and
            // moves a long way along the axis for a small change in its radius)
            let v = sub(*p2, *p);
            let along = dot(v, *d);
            norm(sub(v, mul(*d, along))) < 0.01 && (along * half.tan()).abs() < 0.01 && norm(sub(*d, *d2)) < 1e-3 && (half - h2).abs() < 1e-4
        }
            // (a dome on the inside of its torus has its ring's radius negative, or not, by who
            // wrote it; the volumes tell the two sides apart)
        (Sig::Torus { c, d, major, minor }, Sig::Torus { c: c2, d: d2, major: m2, minor: n2 }) => {
            dist(*c, *c2) < 0.01 && norm(sub(*d, *d2)) < 1e-3 && (major.abs() - m2.abs()).abs() < 0.002 && (minor - n2).abs() < 0.002
        }
        (Sig::Sphere { c, r }, Sig::Sphere { c: c2, r: r2 }) => dist(*c, *c2) < 0.01 && (r - r2).abs() < 0.002,
        (Sig::Ellip { f, d, u, ra, rb }, Sig::Ellip { f: f2, d: d2, u: u2, ra: a2, rb: b2 }) => {
            dist(*f, *f2) < 0.01 && norm(sub(*d, *d2)) < 1e-3 && dot(*u, *u2).abs() > 1.0 - 1e-3 && (ra - a2).abs() < 0.002 && (rb - b2).abs() < 0.002
        }
        _ => false,
    }
}

fn describe(s: &Sig) -> String {
    match s {
        Sig::Cyl { d, f, r } => format!(
            "cylinder r {:.3} along [{:.3}, {:.3}, {:.3}] through [{:.3}, {:.3}, {:.3}]",
            r, d[0], d[1], d[2], f[0], f[1], f[2]
        ),
        Sig::Plane { n, h, .. } => format!("flat face normal [{:.3}, {:.3}, {:.3}] at {:.3}", n[0], n[1], n[2], h),
        Sig::Cone { p, half, .. } => format!("cone {:.1} deg, apex [{:.3}, {:.3}, {:.3}]", half.to_degrees() * 2.0, p[0], p[1], p[2]),
        Sig::Torus { c, major, minor, .. } => format!("rounded edge r {:.3} on {:.3} at [{:.3}, {:.3}, {:.3}]", minor, major, c[0], c[1], c[2]),
        Sig::Sphere { c, r } => format!("sphere r {:.3} at [{:.3}, {:.3}, {:.3}]", r, c[0], c[1], c[2]),
        Sig::Ellip { f, ra, rb, .. } => format!("elliptic wall {:.3} x {:.3} through [{:.3}, {:.3}, {:.3}]", 2.0 * ra, 2.0 * rb, f[0], f[1], f[2]),
    }
}

fn sigs(b: &Brep, skip: &[usize]) -> Vec<Sig> {
    let mut out: Vec<Sig> = Vec::new();
    for (i, f) in b.faces.iter().enumerate() {
        if skip.contains(&i) {
            continue;
        }
        // a sliver (a facet of a faceted curve, under 0.05 mm wide) has its plane set by
        // two corners that close together, so too loosely to compare; it has no volume to
        // speak of, which the volume check covers
        let long = (0..3).map(|k| f.bbox[k + 3] - f.bbox[k]).fold(0.0, f64::max);
        if f.area > 0.0 && long.is_finite() && long > 0.0 && f.area / long < 0.05 {
            continue;
        }
        // (a polynomial spline swept straight and taken as a round only comes close to it:
        // its fit moves with the face's trim, so it is no signature; the volume covers it)
        if !matches!(f.surf, Surf::Plane { .. } | Surf::Other(_)) && f.extr.as_ref().is_some_and(|e| e.w.iter().all(|x| (x - e.w[0]).abs() < 1e-12)) {
            continue;
        }
        let s = match f.surf {
            Surf::Cyl { o, a, r } => {
                let d = canon_dir(a);
                Sig::Cyl { d, f: line_foot(o, d), r }
            }
            Surf::Plane { o, n } => {
                let n = canon_dir(n);
                let k = f.verts.len().max(1) as f64;
                let q = if f.verts.is_empty() { o } else { f.verts.iter().fold([0.0; 3], |s, v| [s[0] + v[0] / k, s[1] + v[1] / k, s[2] + v[2] / k]) };
                let reach = if f.verts.is_empty() { long } else { f.verts.iter().map(|v| dist(*v, q)).fold(0.0, f64::max) };
                // (each kept, not only the first of a level: the nearest is the one to compare)
                out.push(Sig::Plane { n, h: dot(o, n), q, reach });
                continue;
            }
            Surf::Cone { o, a, r, half } => {
                // the apex, and the axis pointing away from it
                let p = sub(o, mul(a, r / half.tan()));
                Sig::Cone { p, d: a, half }
            }
            Surf::Torus { c, a, major, minor } => Sig::Torus { c, d: canon_dir(a), major, minor },
            Surf::Sphere { c, r } => Sig::Sphere { c, r },
            Surf::Ellip { o, a, u, ra, rb } => Sig::Ellip { f: line_foot(o, canon_dir(a)), d: canon_dir(a), u, ra, rb },
            Surf::Other(_) => continue,
        };
        if !out.iter().any(|x| same(x, &s)) {
            out.push(s);
        }
    }
    out
}

/// A sliver that lies on the other part's own faces: a piece of a wall the other has whole, as
/// where a swept wall is run on past a bend.
fn on_faces(f: &Face, other: &[Face]) -> bool {
    if f.area > 10.0 || f.tris.is_empty() || matches!(f.surf, Surf::Other(_)) {
        return false;
    }
    let near: Vec<&Face> = other.iter().filter(|o| (f.area < 1.0 || o.area > 20.0 * f.area) && (0..3).all(|k| f.bbox[k] < o.bbox[k + 3] + 0.03 && f.bbox[k + 3] > o.bbox[k] - 0.03)).collect();
    f.tris.iter().all(|t| {
        // (a curved face's triangles leave it between their corners)
        let mid: V3 = if matches!(f.surf, Surf::Plane { .. }) { std::array::from_fn(|k| (t[0][k] + t[1][k] + t[2][k]) / 3.0) } else { t[0] };
        t.iter().chain(std::iter::once(&mid)).all(|p| near.iter().any(|o| o.tris.iter().any(|q| to_triangle(*p, q) < 0.03)))
    })
}

/// How far a point is from a triangle.
fn to_triangle(p: V3, t: &[V3; 3]) -> f64 {
    let (u, v, w) = (sub(t[1], t[0]), sub(t[2], t[0]), sub(p, t[0]));
    let (uu, uv, vv, wu, wv) = (dot(u, u), dot(u, v), dot(v, v), dot(w, u), dot(w, v));
    let k = uu * vv - uv * uv;
    if k > 1e-18 {
        let (a, b) = ((vv * wu - uv * wv) / k, (uu * wv - uv * wu) / k);
        if a >= 0.0 && b >= 0.0 && a + b <= 1.0 {
            return norm(sub(w, [0, 1, 2].map(|i| a * u[i] + b * v[i])));
        }
    }
    (0..3)
        .map(|i| {
            let (a, d) = (t[i], sub(t[(i + 1) % 3], t[i]));
            let s = (dot(sub(p, a), d) / dot(d, d).max(1e-18)).clamp(0.0, 1.0);
            norm(sub(sub(p, a), mul(d, s)))
        })
        .fold(f64::MAX, f64::min)
}

pub struct Measure {
    pub volume: f64,
    pub bbox: [f64; 6],
}

/// Ok, or what differs.
/// `thread_cyls`: (axis, foot, radius) of modelled threads: the rebuild's plain cylinder at
/// a thread's major diameter stands for the thread's faces.
/// `skip`: the original's faces the rebuild leaves out on purpose (a thread's own, edge
/// breaks left off); `break_volume`: what those breaks took off, which the rebuild keeps.
/// `text_boxes`: where text in SolidCraft's font stands for Fusion's (its faces and the
/// original's left out there); `text_volume`: the letters' volume, which may differ either way.
#[allow(clippy::too_many_arguments)]
pub fn compare(orig: &Brep, skip: &[usize], patch_faces: &[usize], orig_m: &Measure, native: &Brep, native_m: &Measure, thread_volume: f64, thread_cyls: &[(V3, V3, f64)], break_volume: f64, break_size: f64, text_boxes: &[[f64; 6]], text_volume: f64) -> Result<(), String> {
    // (a modelled thread's helix doesn't fill the box its plain rebuild does, and its
    // free-form faces may be boxed loosely: up to 0.5 mm either way then)
    // (and a sharp corner left where a break was may stand out a little further, on a part
    // that stands at an angle)
    // (along a thread's own axis the length holds: 0.05 mm)
    let loose = if thread_volume > 0.0 { 0.5 } else { 0.01 } + break_size;
    let tight = if thread_volume > 0.0 { 0.05 } else { 0.01 } + break_size;
    for i in 0..6 {
        let k = i % 3;
        let tol = if thread_cyls.is_empty() || thread_cyls.iter().any(|(d, _, _)| d[k].abs() <= 0.99) { loose } else { tight };
        // (an edge break left sharp makes the rebuild bigger, never smaller)
        let short = if i < 3 { native_m.bbox[i] - orig_m.bbox[i] } else { orig_m.bbox[i] - native_m.bbox[i] };
        if (orig_m.bbox[i] - native_m.bbox[i]).abs() > tol || short > tol - break_size {
            return Err(format!("the rebuild's size differs ({:.3} mm against {:.3} mm)", native_m.bbox[i], orig_m.bbox[i]));
        }
    }
    // A coil must wind the same way, round the same axis, at the same pitch.
    if let Some((o1, a1, p1, h1)) = crate::recognise::coil_winding(orig) {
        match crate::recognise::coil_winding(native) {
            Some((o2, a2, p2, h2)) if h1 == h2 && (p1 - p2).abs() < 0.02 * p1 && norm(sub(a1, a2)) < 2e-3 && dist(o1, o2) < 0.05 => {}
            Some((_, _, _, h2)) if h1 != h2 => return Err("the rebuilt coil winds the other way".into()),
            _ => return Err("the rebuilt coil's axis or pitch differs".into()),
        }
    }
    // Every face of the original but a thread's own must be in the rebuild; every face of
    // the rebuild must be in the original (a thread's tap-drill floor is, its grooves aren't).
    // (and a sliver of flat face within 0.01 mm of the part's outside, a hole's floor left
    // 0.005 mm under the surface, which the rebuild takes through)
    let mut skip: Vec<usize> = skip.to_vec();
    for (i, f) in orig.faces.iter().enumerate() {
        if let Some((o, n)) = f.plane_normal() {
            if f.area < 5.0 {
                if let Some(k) = (0..3).find(|&k| n[k].abs() > 1.0 - 1e-6) {
                    if (o[k] - orig_m.bbox[k]).abs() < 0.01 || (o[k] - orig_m.bbox[k + 3]).abs() < 0.01 {
                        skip.push(i);
                    }
                }
            }
        }
    }
    let skip = &skip[..];
    let a = sigs(orig, skip);
    let all = sigs(orig, &[]);
    // (a corner patch where rounds meet, free-form in the original and left out of it (not a
    // thread's faces, whose box holds the tap drill), may be
    // the kernel's own blend in the rebuild: a face of the rebuild that lies within one of them)
    let patches: Vec<[f64; 6]> = patch_faces.iter().map(|&i| &orig.faces[i]).filter(|f| matches!(f.surf, crate::brep::Surf::Other(_))).map(|f| f.bbox).collect();
    let in_patch: Vec<usize> = (0..native.faces.len())
        .filter(|&j| {
            let f = &native.faces[j];
            (!matches!(f.surf, crate::brep::Surf::Plane { .. }) && patches.iter().any(|p| (0..3).all(|k| f.bbox[k] > p[k] - 0.05 && f.bbox[k + 3] < p[k + 3] + 0.05)))
                || text_boxes.iter().any(|p| (0..3).all(|k| f.bbox[k] >= p[k] - 1e-6 && f.bbox[k + 3] <= p[k + 3] + 1e-6))
        })
        .collect();
    let b = sigs(native, &in_patch);
    let own: Vec<usize> = (0..native.faces.len()).filter(|j| in_patch.contains(j) || on_faces(&native.faces[*j], &orig.faces)).collect();
    let b_own = sigs(native, &own);
    // (a round face the rebuild makes free-form, a swept rod's bend: its sampled points all on
    // the original's surface count as that face; and the other way round, a drafted corner's round
    // that the original holds free-form)
    let on_free_of = |faces: &[Face], s: &Sig| -> bool {
        faces.iter().any(|f| {
            matches!(f.surf, Surf::Other(_))
                && f.mesh.len() >= 4
                && f.mesh.iter().all(|(p, _)| match s {
                    Sig::Torus { c, d, major, minor } => {
                        let v = sub(*p, *c);
                        let h = dot(v, *d);
                        let rho = norm(sub(v, mul(*d, h)));
                        ((rho - major).hypot(h) - minor).abs() < 0.01
                    }
                    Sig::Cyl { d, f: o, r } => {
                        let v = sub(*p, *o);
                        (norm(sub(v, mul(*d, dot(v, *d)))) - r).abs() < 0.01
                    }
                    // (how far off the ellipse, by its slope there)
                    Sig::Ellip { f: o, d, u, ra, rb } => {
                        let v = sub(*p, *o);
                        let (x, y) = (dot(v, *u) / ra, dot(v, cross(*d, *u)) / rb);
                        let slope = 2.0 * (x / ra).hypot(y / rb);
                        slope > 1e-12 && ((x * x + y * y - 1.0) / slope).abs() < 0.01
                    }
                    _ => false,
                })
        })
    };
    let on_free = |s: &Sig| on_free_of(&native.faces, s);
    let whole: Vec<usize> = (0..orig.faces.len()).filter(|i| skip.contains(i) || on_faces(&orig.faces[*i], &native.faces)).collect();
    let a_own = sigs(orig, &whole);
    let missing: Vec<&Sig> = a_own.iter().filter(|s| !b.iter().any(|t| same(s, t)) && !on_free(s)).collect();
    let thread_sigs: Vec<Sig> = thread_cyls.iter().map(|(d, f, r)| Sig::Cyl { d: canon_dir(*d), f: line_foot(*f, canon_dir(*d)), r: *r }).collect();
    let extra: Vec<&Sig> = b_own.iter().filter(|s| !all.iter().any(|t| same(s, t)) && !thread_sigs.iter().any(|t| same(s, t)) && !(matches!(s, Sig::Torus { .. }) && on_free_of(&orig.faces, s))).collect();
    if !missing.is_empty() || !extra.is_empty() {
        if std::env::var_os("F3DCONVERT_DEBUG").is_some() {
            for m in &missing {
                eprintln!("check: not rebuilt: {}", describe(m));
            }
            for m in &extra {
                eprintln!("check: not in the original: {}", describe(m));
            }
        }
        let mut why = Vec::new();
        if let Some(m) = missing.first() {
            why.push(format!("{} face(s) not rebuilt, e.g. {}", missing.len(), describe(m)));
        }
        if let Some(m) = extra.first() {
            why.push(format!("{} face(s) not in the original, e.g. {}", extra.len(), describe(m)));
        }
        return Err(why.join("; "));
    }
    // How much flat there is at each level: a layer built inside out (raised letters for
    // engraved ones) has the same planes, but the areas change places. (An edge break left
    // sharp, a hole left out, move an area a little, never by half.)
    let levels = |b: &Brep, leave: &[usize]| -> Vec<(V3, f64, f64)> {
        let mut out: Vec<(V3, f64, f64)> = Vec::new();
        for (i, f) in b.faces.iter().enumerate() {
            let Some((o, n)) = f.plane_normal() else { continue };
            if leave.contains(&i) {
                continue;
            }
            let n = canon_dir(n);
            let h = dot(o, n);
            match out.iter_mut().find(|(m, k, _)| dot(*m, n) > 1.0 - 1e-8 && (k - h).abs() < 2e-3) {
                Some(l) => l.2 += f.area,
                None => out.push((n, h, f.area)),
            }
        }
        out
    };
    let there = levels(native, &in_patch);
    for (n, h, area) in levels(orig, skip) {
        let Some((_, _, got)) = there.iter().find(|(m, k, _)| dot(*m, n) > 1.0 - 1e-8 && (k - h).abs() < 2e-3) else { continue };
        // (edge breaks left sharp give a thin rim back the flat they took: no more than their
        // own area, where they reach this level)
        let broken: f64 = skip.iter().map(|&i| &orig.faces[i]).filter(|f| f.verts.iter().any(|p| (dot(*p, n) - h).abs() < 2e-3)).map(|f| f.area).sum();
        if (area - got).abs() > (0.5 * area.max(*got)).max(5.0) + broken {
            return Err(format!("the flat at {h:.3} along [{:.3}, {:.3}, {:.3}] has {got:.1} mm\u{b2} against {area:.1} mm\u{b2}", n[0], n[1], n[2]));
        }
    }
    // (an original nothing could measure the volume of, which the converter marks NaN: a
    // modelled thread's dense spline faces can defeat both cadmpeg and SolidCraft; its rebuild
    // is checked by its faces and size alone)
    if orig_m.volume.is_nan() {
        return Ok(());
    }
    let diff = native_m.volume - orig_m.volume;
    let slack = (orig_m.volume * 5e-4).max(0.02);
    let allow = slack + thread_volume * 1.5 + break_volume * 1.5 + text_volume * 0.5;
    // the rebuild has no thread grooves, so it may hold a little more material, never less
    // (a break left off adds material; an inside round left off takes a little away; letters
    // in another font either)
    if diff < -slack - break_volume * 1.5 - text_volume * 0.5 || diff > allow {
        return Err(format!("volume {:.1} mm\u{b3} against {:.1} mm\u{b3}", native_m.volume, orig_m.volume));
    }
    Ok(())
}
