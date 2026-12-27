//! cadmpeg, linked in: the reading of Fusion (.f3d/.f3z), STEP and Alibre (.ad_prt) files, the STEP and
//! CADIR JSON writers and the face measurements the converter needs, called directly
//! instead of running the cadmpeg program. The crates are pinned to one cadmpeg commit
//! (Cargo.toml), so a newer cadmpeg changes nothing until that pin is moved.
//!
//! Each call does what the cadmpeg command it replaces does:
//! `convert X -o Y.step --reject-empty` -> `load` + `write`, `dump X.step` / `convert X
//! --full-decode -o Y.cadir.json` -> `load` + `write(Format::Cadir)`, `measure X.step
//! --faces --tsv` -> `load` + `face_table`.

use std::fs::File;
use std::io::{BufWriter, Write};
use std::path::Path;

use cadmpeg_core::decode::{DecodeArena, DecodeContext, DecodeDemand, DecodePolicy, ResourceLimits, View};
use cadmpeg_ir::codec::write::EncodeInput;
use cadmpeg_ir::codec::{ContentDigest, DecodeOptions};
use cadmpeg_ir::report::decode::DecodeReport;
use cadmpeg_ir::{CadIr, SourceFidelity};
use cadmpeg_registry::{build_encoder, Format, InputCatalog, ResolvedSource, DETECTION_PREFIX_LEN};


/// The version and commit of the linked cadmpeg.
pub const VERSION: &str = concat!("cadmpeg 0.7.18 (", env!("CADMPEG_REV"), ", linked)");

/// A decoded file.
pub struct Doc {
    pub ir: CadIr,
    fidelity: SourceFidelity,
    report: DecodeReport,
    input_bytes: u64,
}

fn options(demand: DecodeDemand) -> DecodeOptions {
    DecodeOptions { demand, policy: DecodePolicy { limits: ResourceLimits::desktop() }, strictness: Default::default() }
}

/// What a writer needs decoded (the CLI asks the encoder); `everything()` for the timeline.
pub fn depth_for(format: Format) -> DecodeDemand {
    build_encoder(format).demand()
}

trait ReadSeek: std::io::Read + std::io::Seek {}
impl<T: std::io::Read + std::io::Seek> ReadSeek for T {}

/// Read a Fusion, STEP or Alibre file.
pub fn load(path: &Path, depth: DecodeDemand) -> Result<Doc, String> {
    match load_from(path, depth, None) {
        // A Fusion file saved with the Manufacture workspace active keeps its design under
        // "FusionAssetName" but its preview under "FusionAssetName[Active]", and cadmpeg refuses the
        // name that resolves to two folders. Read a copy without that stray preview instead.
        Err(e) if e.contains("resolves to multiple archive folders") => match cam_save_copy(path) {
            Some(bytes) => load_from(path, depth, Some(bytes)).map_err(|e2| format!("{e} (and without the stray preview: {e2})")),
            None => Err(e),
        },
        // An assembly saved with a linked design named only by its version URN, where cadmpeg
        // looks for the design's GUID first. Read a copy that has one there.
        Err(e) if e.contains("version-context asset GUID") => match std::fs::read(path).ok().and_then(|b| crate::urn::bare_urn_copy(&b, |_| None)) {
            Some(bytes) => load_from(path, depth, Some(bytes)).map_err(|e2| format!("{e} (and with the linked designs' names completed: {e2})")),
            None => Err(e),
        },
        r => r,
    }
}

/// The Fusion file's bytes without entries under "X[Active]/" where "X/" also exists, when every
/// such entry is a preview picture; None when the file has no such entries.
fn cam_save_copy(path: &Path) -> Option<Vec<u8>> {
    use std::io::{Read, Write};
    let mut z = zip::ZipArchive::new(File::open(path).ok()?).ok()?;
    let names: Vec<String> = (0..z.len()).filter_map(|i| z.by_index_raw(i).ok().map(|f| f.name().to_string())).collect();
    let tops: std::collections::HashSet<&str> = names.iter().filter_map(|n| n.split_once('/').map(|(t, _)| t)).collect();
    let stray = |n: &str| {
        n.split_once('/').is_some_and(|(t, rest)| {
            t.strip_suffix("[Active]").is_some_and(|base| tops.contains(base)) && (rest.is_empty() || rest.starts_with("Previews/"))
        })
    };
    let dropped: Vec<&String> = names.iter().filter(|n| stray(n)).collect();
    let all_previews = names.iter().all(|n| {
        n.split_once('/').map_or(true, |(t, rest)| !(t.strip_suffix("[Active]").is_some_and(|b| tops.contains(b))) || stray(n) || rest.is_empty())
    });
    if dropped.is_empty() || !all_previews {
        return None;
    }
    let mut out = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
    for i in 0..z.len() {
        let mut f = z.by_index(i).ok()?;
        let name = f.name().to_string();
        if stray(&name) {
            continue;
        }
        if f.is_dir() {
            out.add_directory(name, zip::write::SimpleFileOptions::default()).ok()?;
            continue;
        }
        let mut buf = Vec::new();
        f.read_to_end(&mut buf).ok()?;
        out.start_file(name, zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored)).ok()?;
        out.write_all(&buf).ok()?;
    }
    Some(out.finish().ok()?.into_inner())
}

fn load_from(path: &Path, depth: DecodeDemand, bytes: Option<Vec<u8>>) -> Result<Doc, String> {
    let catalog = InputCatalog::with_builtins();
    let options = options(depth);
    let arena = DecodeArena::new();
    let ctx = DecodeContext::new(&arena, &options.policy, options.demand);
    let opened = File::open(path).map_err(|e| format!("can't open {}: {e}", path.display()))?;
    // (an Alibre part made from an imported file: its body, as the ACIS it keeps it in)
    let alibre = path.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("ad_prt"));
    let mut file: Box<dyn ReadSeek> = match alibre.then(|| std::fs::read(path).ok()).flatten().and_then(|b| crate::alibre::imported_body(&b)) {
        Some(sab) => Box::new(std::io::Cursor::new(sab)),
        None => match bytes {
            Some(b) => Box::new(std::io::Cursor::new(b)),
            None => Box::new(opened),
        },
    };
    let mut prefix = cadmpeg_container::compound::read_detection_prefix(&ctx, &mut file, DETECTION_PREFIX_LEN).map_err(|e| e.to_string())?;
    let resolved = catalog
        .resolve_seekable_source(&ctx, View::over_retained(&prefix), &mut file, None)
        .map_err(|e| format!("{e}"))?;
    let ResolvedSource::Native { codec, .. } = resolved else {
        return Err(format!("{} is not a file cadmpeg reads", path.display()));
    };
    ctx.complete_input(&mut file, &mut prefix).map_err(|e| e.to_string())?;
    let result = codec.decode_with_context(&ctx, View::over_retained(&prefix), &options.strictness, ContentDigest::Record);
    ctx.finish_session().map_err(|e| e.to_string())?;
    let result = result.map_err(|f| format!("{f:?}").chars().take(400).collect::<String>())?;
    let (ir, report, fidelity) = result.into_parts();
    Ok(Doc { ir, fidelity, report, input_bytes: cadmpeg_core::decode::u64_from_index(prefix.len()) })
}

impl Doc {
    /// Write it as STEP or CADIR JSON; `reject_empty` refuses an output with no
    /// geometry, as `--reject-empty` does.
    pub fn write(&self, format: Format, out: &Path, reject_empty: bool) -> Result<(), String> {
        let encoder = build_encoder(format);
        let strict = if reject_empty {
            cadmpeg_ir::report::strictness::Strictness::default().with_code("export:output.empty")
        } else {
            Default::default()
        };
        let plan = encoder
            .plan(EncodeInput::new(&self.ir, Some(&self.fidelity)).with_limits(ResourceLimits::desktop()).with_strictness(&strict))
            .map_err(|e| format!("cadmpeg could not plan the {} file: {e}", format.name()))?;
        let tmp = out.with_extension("part");
        {
            let f = File::create(&tmp).map_err(|e| format!("can't write {}: {e}", tmp.display()))?;
            let mut w = BufWriter::with_capacity(64 * 1024, f);
            plan.write_to(&mut w).map_err(|e| format!("cadmpeg could not write the {} file: {e}", format.name()))?;
            w.flush().map_err(|e| e.to_string())?;
        }
        std::fs::rename(&tmp, out).map_err(|e| format!("can't write {}: {e}", out.display()))
    }

    /// The faces' measurements as the converter's face table (the columns of `cadmpeg
    /// measure --faces --tsv` that brep.rs reads).
    pub fn face_table(&self) -> Result<String, String> {
        use cadmpeg_measure::{MeasureInput, MeasureOptions, Measurer, Selection, WorkProfile};
        let arena = DecodeArena::new();
        let policy = DecodePolicy { limits: ResourceLimits::desktop() };
        let ctx = DecodeContext::for_loaded_input(&arena, &policy, self.input_bytes).map_err(|e| e.to_string())?;
        let input = MeasureInput { ir: &self.ir, fidelity: Some(&self.fidelity), geometry_transferred: self.report.geometry_transferred() };
        let selection = Selection { all_faces: true, ..Default::default() };
        let measured = Measurer::new(input, MeasureOptions { work: WorkProfile::Desktop, density: None, strictness: Default::default() }).measure(&ctx, &selection);
        let _ = ctx.finish_session();
        let report = measured.map_err(|e| format!("cadmpeg could not measure the faces: {e:?}").chars().take(300).collect::<String>())?;
        let mut out = String::from(
            "face\tspace\taxial_min_mm\taxial_max_mm\tangular_sweep_rad\tarea_mm2\tbbox_min_x_mm\tbbox_min_y_mm\tbbox_min_z_mm\tbbox_max_x_mm\tbbox_max_y_mm\tbbox_max_z_mm\n",
        );
        let num = |v: Option<f64>| v.filter(|x| x.is_finite()).map(|x| format!("{x}")).unwrap_or_default();
        for face in report.faces() {
            let m = face.measures();
            let (a0, a1) = match m.axial_range().as_ref().and_then(|q| q.measured()) {
                Some(r) => (Some(r.value().min.get()), Some(r.value().max.get())),
                None => (None, None),
            };
            let sweep = m.angular_sweep().as_ref().and_then(|q| q.measured()).map(|s| s.value().value.get());
            let area = m.area().measured().map(|a| a.value().value.get());
            let mut row = vec![face.face().to_string(), "model".to_string(), num(a0), num(a1), num(sweep), num(area)];
            match m.bbox().measured() {
                Some(b) => {
                    let (lo, hi) = (b.value().min.get(), b.value().max.get());
                    for v in [lo.x, lo.y, lo.z, hi.x, hi.y, hi.z] {
                        row.push(num(Some(v)));
                    }
                }
                None => row.extend(std::iter::repeat_n(String::new(), 6)),
            }
            out.push_str(&row.join("\t"));
            out.push('\n');
        }
        Ok(out)
    }
}

/// The volume (mm3) of a file's one body as cadmpeg measures it: measured, or where cadmpeg
/// can't confirm some faces' orientation, its reading by the faces' senses when the reading by
/// their loops' winding agrees. None for several bodies or no reading.
/// (and its box, min then max, when cadmpeg measures a tight one)
pub fn body_volume(step: &Path, timeout: std::time::Duration) -> Option<(f64, Option<[f64; 6]>)> {
    match body_volumes(step, timeout)?.as_slice() {
        [one] => *one,
        _ => None,
    }
}

/// `body_volume` of each body of a file; None for one that has no agreed reading.
#[allow(clippy::type_complexity)]
pub fn body_volumes(step: &Path, timeout: std::time::Duration) -> Option<Vec<Option<(f64, Option<[f64; 6]>)>>> {
    let step = step.to_path_buf();
    guarded(timeout, move || {
        use cadmpeg_measure::{MeasureInput, MeasureOptions, Measurer, Selection, WorkProfile};
        let doc = load(&step, DecodeDemand::everything())?;
        let arena = DecodeArena::new();
        let policy = DecodePolicy { limits: ResourceLimits::desktop() };
        let ctx = DecodeContext::for_loaded_input(&arena, &policy, doc.input_bytes).map_err(|e| e.to_string())?;
        let input = MeasureInput { ir: &doc.ir, fidelity: Some(&doc.fidelity), geometry_transferred: doc.report.geometry_transferred() };
        let measured = Measurer::new(input, MeasureOptions { work: WorkProfile::Desktop, density: None, strictness: Default::default() }).measure(&ctx, &Selection::default());
        let _ = ctx.finish_session();
        let report = measured.map_err(|e| format!("{e:?}"))?;
        let v = serde_json::to_value(&report).map_err(|e| e.to_string())?;
        Ok(v["bodies"].as_array().into_iter().flatten().map(body_reading).collect())
    })
    .ok()
}

/// One body's volume and tight box in cadmpeg's measurement report.
fn body_reading(body: &serde_json::Value) -> Option<(f64, Option<[f64; 6]>)> {
    let bb = &body["bbox"];
    let pt = |p: &serde_json::Value| Some([p["x"].as_f64()?, p["y"].as_f64()?, p["z"].as_f64()?]);
    let bbox = (bb["status"] == "measured" && bb["kind"] == "tight")
        .then(|| {
            let (a, c) = (pt(&bb["min"])?, pt(&bb["max"])?);
            Some([a[0], a[1], a[2], c[0], c[1], c[2]])
        })
        .flatten();
    let vol = &body["volume"];
    if let Some(x) = vol["value"].as_f64().filter(|_| vol["status"] == "measured") {
        return Some((x.abs(), bbox));
    }
    let cands = vol["candidates"].as_array()?;
    let get = |r: &str| cands.iter().find(|c| c["reading"] == r).and_then(|c| c["value"].as_f64());
    match (get("face_sense"), get("loop_winding")) {
        (Some(a), Some(b)) if (a - b).abs() <= 1e-6 * a.abs().max(1.0) && a.abs() > 0.0 => Some((a.abs(), bbox)),
        _ => None,
    }
}

/// Run one cadmpeg job on its own thread (a large stack, as deep models need; a panic
/// caught and reported), giving up after `timeout` as the separate program's time limit
/// did. A job past its time is left to finish on its own; its result is dropped.
fn guarded<T: Send + 'static>(timeout: std::time::Duration, f: impl FnOnce() -> Result<T, String> + Send + 'static) -> Result<T, String> {
    let (tx, rx) = std::sync::mpsc::channel();
    let spawned = std::thread::Builder::new().stack_size(64 << 20).spawn(move || {
        let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(f)).unwrap_or_else(|p| {
            let m = p.downcast_ref::<&str>().map(|s| s.to_string()).or_else(|| p.downcast_ref::<String>().cloned()).unwrap_or_default();
            Err(format!("cadmpeg failed ({m})"))
        });
        let _ = tx.send(r);
    });
    if let Err(e) = spawned {
        return Err(format!("can't start cadmpeg: {e}"));
    }
    let timeout = crate::tools::within_budget(timeout);
    match rx.recv_timeout(timeout) {
        Ok(r) => r,
        Err(_) => Err(format!("cadmpeg took longer than {} s", timeout.as_secs())),
    }
}

/// `guarded` for the other modules.
pub fn guarded_pub<T: Send + 'static>(timeout: std::time::Duration, f: impl FnOnce() -> Result<T, String> + Send + 'static) -> Result<T, String> {
    guarded(timeout, f)
}

/// `cadmpeg convert src -o out.step --reject-empty`
pub fn to_step(src: &Path, out: &Path, timeout: std::time::Duration) -> Result<(), String> {
    let (src, out) = (src.to_path_buf(), out.to_path_buf());
    guarded(timeout, move || {
        let mut d = load(&src, depth_for(Format::Step))?;
        d.note_placements(&src);
        d.drop_hidden();
        d.not_only_a_mesh()?;
        d.outer_shells_first();
        d.fill_lost_faces();
        UNREAD.store(d.count_unread(), std::sync::atomic::Ordering::Relaxed);
        SOLIDS.store(d.solid_count(), std::sync::atomic::Ordering::Relaxed);
        FACETS.store(d.mesh_facets(), std::sync::atomic::Ordering::Relaxed);
        d.write(Format::Step, &out, true)?;
        alibre_units(&src, &out)
    })
}

/// The facets of the last file `to_step` read when all its solids are meshes turned into
/// solids (an STL brought into Fusion and converted); 0 when any is a modelled part.
pub fn mesh_facets() -> usize {
    FACETS.load(std::sync::atomic::Ordering::Relaxed)
}
static FACETS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// Whether a body of `faces` faces, `flat` of them flat and `corners3` of those three-cornered,
/// is a mesh turned into a solid: hundreds of faces, nearly all of them flat triangles.
pub fn is_mesh(faces: usize, flat: usize, corners3: usize) -> bool {
    faces >= 300 && flat * 100 >= faces * 95 && corners3 * 100 >= faces * 70
}

/// An Alibre part whose body is in a unit other than centimetres (its header's): the STEP's
/// length unit set to that unit (cadmpeg reads the body as centimetres).
fn alibre_units(src: &Path, step: &Path) -> Result<(), String> {
    if !src.extension().and_then(|e| e.to_str()).is_some_and(|e| e.eq_ignore_ascii_case("ad_prt")) {
        return Ok(());
    }
    let Some(k) = std::fs::read(src).ok().and_then(|b| crate::alibre::unit_scale(&b)) else { return Ok(()) };
    let bytes = std::fs::read(step).map_err(|e| e.to_string())?;
    std::fs::write(step, crate::alibre::rescale_step(&bytes, k)).map_err(|e| e.to_string())
}

/// How many faces of the last file `to_step` read have a surface cadmpeg couldn't read (left
/// out of the STEP, so the part opens with holes in it and may measure short).
pub fn unread_faces() -> usize {
    UNREAD.load(std::sync::atomic::Ordering::Relaxed)
}
pub fn reset_unread() {
    UNREAD.store(0, std::sync::atomic::Ordering::Relaxed);
}
static UNREAD: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// How many solid bodies the last file `to_step` read has (after the hidden ones are left out).
pub fn solid_bodies() -> usize {
    SOLIDS.load(std::sync::atomic::Ordering::Relaxed)
}
static SOLIDS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

impl Doc {
    /// The faces whose surface cadmpeg left unread (`unknown`).
    pub fn count_unread(&self) -> usize {
        use cadmpeg_ir::geometry::{SolvedSurfaceGeometry, SurfaceGeometry};
        let unknown: std::collections::HashSet<_> = self.ir.geometry.surfaces.iter().filter(|s| matches!(s.geometry, SurfaceGeometry::Solved(SolvedSurfaceGeometry::Unknown { .. }))).map(|s| s.id.clone()).collect();
        self.ir.geometry.faces.iter().filter(|f| unknown.contains(&f.surface)).count()
    }

    /// The facets of the solids when every one is a mesh turned into a solid (`is_mesh`), else 0.
    pub fn mesh_facets(&self) -> usize {
        use cadmpeg_ir::geometry::{SolvedSurfaceGeometry, SurfaceGeometry};
        use cadmpeg_ir::topology::BodyKind;
        use std::collections::{HashMap, HashSet};
        let g = &self.ir.geometry;
        let solids: HashSet<_> = g.bodies.iter().filter(|b| b.kind == BodyKind::Solid).map(|b| &b.id).collect();
        let regions: HashMap<_, _> = g.regions.iter().filter(|r| solids.contains(&r.body)).map(|r| (&r.id, &r.body)).collect();
        let shells: HashMap<_, _> = g.shells.iter().filter_map(|s| Some((&s.id, *regions.get(&s.region)?))).collect();
        let planes: HashSet<_> = g.surfaces.iter().filter(|s| matches!(s.geometry, SurfaceGeometry::Solved(SolvedSurfaceGeometry::Plane { .. }))).map(|s| &s.id).collect();
        let mut corners: HashMap<_, usize> = HashMap::new();
        for c in &g.coedges {
            *corners.entry(&c.owner_loop).or_default() += 1;
        }
        let mut of: HashMap<_, [usize; 3]> = HashMap::new();
        for f in &g.faces {
            let Some(b) = shells.get(&f.shell) else { continue };
            let n = of.entry(*b).or_default();
            n[0] += 1;
            if planes.contains(&f.surface) {
                n[1] += 1;
                let loops: Vec<_> = f.loops.stated().collect();
                n[2] += (loops.len() == 1 && corners.get(loops[0]) == Some(&3)) as usize;
            }
        }
        if solids.is_empty() || of.len() != solids.len() || !of.values().all(|n| is_mesh(n[0], n[1], n[2])) {
            return 0;
        }
        of.values().map(|n| n[0]).sum()
    }

    /// The solid bodies.
    pub fn solid_count(&self) -> usize {
        use cadmpeg_ir::topology::BodyKind;
        self.ir.geometry.bodies.iter().filter(|b| b.kind == BodyKind::Solid).count()
    }
}

impl Doc {
    /// Put each hollow solid's outside first among its shells, as a STEP needs it: Fusion can
    /// list a cavity before it (a bearing block round its ring of balls), and SolidCraft then
    /// has a solid of less than nothing. The outside is the shell whose box holds the others'.
    pub fn outer_shells_first(&mut self) {
        use cadmpeg_ir::topology::BodyKind;
        use std::collections::{HashMap, HashSet};
        let g = &self.ir.geometry;
        let solids: HashSet<_> = g.bodies.iter().filter(|b| b.kind == BodyKind::Solid).map(|b| &b.id).collect();
        let hollow = |r: &cadmpeg_ir::topology::Region| r.unstated.is_none() && solids.contains(&r.body) && r.stated_shells().count() > 1;
        let shells: HashSet<_> = g.regions.iter().filter(|r| hollow(r)).flat_map(|r| r.stated_shells().cloned()).collect();
        if shells.is_empty() {
            return;
        }
        // each of these shells' box, from the ends of its edges
        let points: HashMap<_, _> = g.points.iter().map(|p| (&p.id, p.position())).collect();
        let at: HashMap<_, _> = g.vertices.iter().filter_map(|v| Some((&v.id, *points.get(&v.point)?))).collect();
        let edges: HashMap<_, _> = g.edges.iter().map(|e| (&e.id, e)).collect();
        let of_loop: HashMap<_, _> = g.faces.iter().filter(|f| shells.contains(&f.shell)).flat_map(|f| f.loops.stated().map(|l| (l.clone(), f.shell.clone()))).collect();
        let mut boxes: HashMap<_, [f64; 6]> = HashMap::new();
        for c in &g.coedges {
            let (Some(shell), Some(e)) = (of_loop.get(&c.owner_loop), edges.get(&c.edge)) else { continue };
            for p in [e.start(), e.end()].into_iter().flatten().filter_map(|v| at.get(v)) {
                let b = boxes.entry(shell.clone()).or_insert([f64::MAX, f64::MAX, f64::MAX, f64::MIN, f64::MIN, f64::MIN]);
                for (k, x) in [p.x, p.y, p.z].into_iter().enumerate() {
                    b[k] = b[k].min(x);
                    b[k + 3] = b[k + 3].max(x);
                }
            }
        }
        for r in &mut self.ir.geometry.regions {
            let list: Vec<_> = r.stated_shells().cloned().collect();
            if r.unstated.is_some() || !list.iter().all(|s| shells.contains(s)) {
                continue;
            }
            let Some(bs) = list.iter().map(|s| boxes.get(s).copied()).collect::<Option<Vec<_>>>() else { continue };
            if let Some(i) = outside(&bs).filter(|i| *i > 0) {
                let mut list = list;
                let outer = list.remove(i);
                list.insert(0, outer);
                r.set_shells(list);
            }
        }
    }
}

impl Doc {
    /// Give the faces the STEP writer would leave out their exact surface, where it is a curve
    /// drawn along a straight line (the writer samples such a surface, and gives up on one its
    /// edges cut short). Left out, a solid is written as an open surface with holes.
    pub fn fill_lost_faces(&mut self) {
        use cadmpeg_ir::geometry::nurbs::{NurbsSurface, NurbsSurfaceAxis, NurbsSurfaceLanes};
        use cadmpeg_ir::geometry::{CurveGeometry, procedural_surfaces::ProceduralSurfaceDefinition, SolvedCurveGeometry, SolvedSurfaceGeometry, SurfaceGeometry};
        use std::collections::{HashMap, HashSet};
        let g = &self.ir.geometry;
        let drawn: HashMap<_, _> = g.procedural_surfaces.iter().filter_map(|p| match p.definition() { ProceduralSurfaceDefinition::Extrusion(e) => Some((&p.id, e)), _ => None }).collect();
        // (asking the writer what it leaves out takes as long as writing: only when it could)
        if drawn.is_empty() {
            return;
        }
        let lost = self.lost_faces();
        if lost.is_empty() {
            return;
        }
        let points: HashMap<_, _> = g.points.iter().map(|p| (&p.id, p.position())).collect();
        let at: HashMap<_, _> = g.vertices.iter().filter_map(|v| Some((&v.id, *points.get(&v.point)?))).collect();
        let edges: HashMap<_, _> = g.edges.iter().map(|e| (&e.id, e)).collect();
        let mut made = HashMap::new();
        for f in g.faces.iter().filter(|f| lost.contains(f.id.as_str())) {
            let surface = (|| {
                let s = g.surfaces.iter().find(|s| s.id == f.surface)?;
                let e = drawn.get(s.geometry.procedural_construction()?)?;
                let CurveGeometry::Solved(SolvedCurveGeometry::Nurbs(c)) = &g.curves.iter().find(|c| c.id == *e.directrix())?.geometry else { return None };
                let (degree, knots, poles, periodic) = c.clone().into_parts();
                let along = e.direction().get();
                let (row, weights) = (poles.raw_points(), poles.weights());
                let o = *row.first()?;
                let far = along.x * along.x + along.y * along.y + along.z * along.z;
                // how far along the line: the face's corners, and the curve's own points
                let t = |x: f64, y: f64, z: f64| ((x - o.x) * along.x + (y - o.y) * along.y + (z - o.z) * along.z) / far;
                let span = |v: Vec<f64>| v.into_iter().fold((f64::MAX, f64::MIN), |a, x| (a.0.min(x), a.1.max(x)));
                let loops: HashSet<_> = f.loops.stated().collect();
                let corners = g.coedges.iter().filter(|c| loops.contains(&c.owner_loop)).filter_map(|c| edges.get(&c.edge)).flat_map(|e| [e.start(), e.end()]).flatten().filter_map(|v| at.get(v)).map(|p| t(p.x, p.y, p.z)).collect();
                let ((lo, hi), (c0, c1)) = (span(corners), span(row.iter().map(|p| t(p.x, p.y, p.z)).collect()));
                let (v0, v1) = (lo - c1, hi - c0);
                if !(far > 0.0 && v1 - v0 > 1e-9) {
                    return None;
                }
                let moved = |v: f64| move |p: &cadmpeg_ir::math::Point3| cadmpeg_ir::math::Point3::new(p.x + v * along.x, p.y + v * along.y, p.z + v * along.z);
                let grid = row.iter().map(|p| vec![moved(v0)(p), moved(v1)(p)]).collect();
                let lanes = NurbsSurfaceLanes::new(grid, weights.map(|w| w.into_iter().map(|w| vec![w, w]).collect()));
                NurbsSurface::from_lanes(NurbsSurfaceAxis::new(degree, knots, periodic), NurbsSurfaceAxis::new(1, vec![v0, v0, v1, v1], false), lanes, false).ok()
            })();
            if let Some(n) = surface {
                made.insert(f.surface.clone(), n);
            }
        }
        for s in &mut self.ir.geometry.surfaces {
            if let (Some(n), SurfaceGeometry::Procedural { cache, .. }) = (made.remove(&s.id), &mut s.geometry) {
                *cache = Some(SolvedSurfaceGeometry::Nurbs(n));
            }
        }
    }

    /// The faces the STEP writer leaves out, by id.
    fn lost_faces(&self) -> std::collections::HashSet<String> {
        let strict = Default::default();
        let plan = build_encoder(Format::Step).plan(EncodeInput::new(&self.ir, Some(&self.fidelity)).with_limits(ResourceLimits::desktop()).with_strictness(&strict));
        let of = |m: &str| Some(m.split_once(" omitted face ")?.1.split_whitespace().next()?.to_string());
        plan.map(|p| p.report().losses.iter().filter_map(|l| of(&l.message)).collect()).unwrap_or_default()
    }
}

/// Which of these boxes holds all the others, when one does.
fn outside(boxes: &[[f64; 6]]) -> Option<usize> {
    let holds = |a: &[f64; 6], b: &[f64; 6]| a != b && (0..3).all(|k| a[k] <= b[k] && a[k + 3] >= b[k + 3]);
    (0..boxes.len()).find(|&i| boxes.iter().enumerate().all(|(j, b)| j == i || holds(&boxes[i], b)))
}

/// How many hidden solid bodies the last `drop_hidden` left out (for the log; the reading
/// runs on a worker thread of its own).
pub fn hidden_left_out() -> usize {
    HIDDEN.load(std::sync::atomic::Ordering::Relaxed)
}
static HIDDEN: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);

/// The placements the last file `to_step` read says to hide or to show, each with the chain of
/// occurrence ids that names it, the hidden part's own last: one id where the part is hidden
/// wherever its component is, more where it is so only inside the placements named before it.
pub fn placements_shown() -> Vec<(Vec<String>, bool)> {
    PLACES.lock().unwrap().clone()
}
static PLACES: std::sync::Mutex<Vec<(Vec<String>, bool)>> = std::sync::Mutex::new(Vec::new());

impl Doc {
    /// An error for a design that holds a mesh and no body: a STEP would carry its triangles,
    /// which SolidCraft doesn't open as a part.
    fn not_only_a_mesh(&self) -> Result<(), String> {
        if self.ir.geometry.bodies.is_empty() && !self.ir.model.tessellations.is_empty() {
            return Err("the design holds only a mesh, not a solid. Convert it in Fusion first (Mesh, Convert Mesh)".into());
        }
        Ok(())
    }

    /// What `placements_shown` gives. STEP says which components are hidden (INVISIBILITY), but
    /// SolidCraft doesn't read that, nor can STEP say it of a part inside one placement only.
    fn note_placements(&self, src: &Path) {
        let mut out: Vec<(Vec<String>, bool)> = Vec::new();
        let hidden = self.ir.model.occurrences.iter().any(|o| o.visible == Some(false));
        let moved = if hidden { hidden_before_a_move(src) } else { Default::default() };
        for o in &self.ir.model.occurrences {
            if o.visible == Some(false) && !moved.contains(o.id.as_str()) {
                out.push((vec![o.id.to_string()], false));
            }
            for n in o.overrides.iter().filter(|n| n.visible.is_some()) {
                let path = serde_json::to_value(&n.path).unwrap_or_default();
                let ids: Option<Vec<String>> = path.as_array().map(|p| p.iter().map(|s| s["occurrence"]["value"].as_str().map(String::from)).collect()).unwrap_or(None);
                if let Some(ids) = ids.filter(|i| !i.is_empty()) {
                    out.push((std::iter::once(o.id.to_string()).chain(ids).collect(), n.visible == Some(true)));
                }
            }
        }
        // (nothing to do where nothing is hidden)
        if out.iter().all(|(_, shown)| *shown) {
            out.clear();
        }
        *PLACES.lock().unwrap() = out;
    }
}

/// The occurrences cadmpeg takes for hidden that Fusion shows: hidden once, then moved into another
/// component. Fusion keeps the record that hid it, which names the place it was in then (Y Axis /
/// Rail, for a rail that is in Y Axis / Left now), and no longer goes by it; cadmpeg asks only that
/// the part is somewhere inside what the record names. Empty when it can't be told.
fn hidden_before_a_move(src: &Path) -> std::collections::HashSet<String> {
    use std::collections::{HashMap, HashSet};
    let mut out = HashSet::new();
    let Some(ir) = with_all_records(src) else { return out };
    let Some(f3d) = ir.native.namespace_any("f3d") else { return out };
    let rows = |arena: &str| f3d.arena_as::<serde_json::Value>(arena).unwrap_or_default();
    // each record: the placement it hides and those it names around it, by their records' numbers
    let mut records: HashMap<(String, u64), Vec<Vec<u64>>> = HashMap::new();
    for r in rows("design_hidden_occurrences") {
        let around = r["ancestors"].as_array().map(|a| a.iter().filter_map(|x| x.as_u64()).collect::<Vec<_>>());
        if let (Some(s), Some(t), Some(a), "Target") = (r["stream"].as_str(), r["target"].as_u64(), around, r["part"].as_str().unwrap_or("")) {
            records.entry((s.to_string(), t)).or_default().push(a);
        }
    }
    if records.is_empty() {
        return out;
    }
    let numbers: HashMap<String, u64> = rows("design_component_occurrences").iter().filter_map(|r| Some((r["id"].as_str()?.to_string(), r["record_index"].as_u64()?))).collect();
    // a placement's record: its design's stream and its number there
    let record = |o: &cadmpeg_ir::products::Occurrence| {
        let id = o.native_ref.as_ref()?.as_str();
        Some((id.rsplit_once(":design-component-occurrence#")?.0.to_string(), *numbers.get(id)?))
    };
    // the placement each one is in, where its component is placed once
    let m = &ir.model;
    let mut inside: HashMap<&str, &str> = HashMap::new();
    for p in &m.product_definitions {
        for o in &p.occurrences {
            inside.insert(o.as_str(), p.id.as_str());
        }
    }
    let mut placed: HashMap<&str, Vec<&cadmpeg_ir::products::Occurrence>> = HashMap::new();
    for o in &m.occurrences {
        placed.entry(o.prototype.as_str()).or_default().push(o);
    }
    let around = |o: &cadmpeg_ir::products::Occurrence| match placed.get(inside.get(o.id.as_str())?)?.as_slice() {
        [one] => Some(*one),
        _ => None,
    };
    for o in m.occurrences.iter().filter(|o| o.visible == Some(false)) {
        let Some(named) = record(o).and_then(|r| records.get(&r)) else { continue };
        let Some((stream, next)) = around(o).and_then(&record) else { continue };
        let here = record(o).is_some_and(|r| r.0 == stream);
        if here && named.iter().all(|a| left_behind(a, next)) {
            out.insert(o.id.to_string());
        }
    }
    out
}

/// Whether a record of a hidden part names a place it isn't in any more: it names those around
/// the part from the outside in, and the last of them isn't the one the part is in now (`next`).
fn left_behind(around: &[u64], next: u64) -> bool {
    around.last().is_some_and(|last| *last != next)
}

/// A Fusion file read with every record of its own kept, those cadmpeg otherwise drops once read.
fn with_all_records(src: &Path) -> Option<CadIr> {
    let options = options(depth_for(Format::Step).with_native(cadmpeg_core::decode::NativeDemand::All));
    let mut file = File::open(src).ok()?;
    let full = cadmpeg_codec_f3d::F3dCodec.decode_full_native(&mut file, &options).ok()?;
    Some(full.into_parts().0)
}

impl Doc {
    /// Leave out the bodies the source file hides (`visible: false`): a Fusion design's stored
    /// frame (an earlier state kept with its history, a second copy of the part at another
    /// place and scale) and hidden construction bodies, which the STEP would otherwise carry
    /// beside the part. Their regions, shells and faces go with them, and a product left with
    /// no bodies that no occurrence uses. Nothing is left out when no shown body would remain.
    pub fn drop_hidden(&mut self) {
        use cadmpeg_ir::topology::BodyKind;
        use std::collections::HashSet;
        let hidden: HashSet<_> = self.ir.geometry.bodies.iter().filter(|b| b.visible == Some(false)).map(|b| b.id.clone()).collect();
        let shown = self.ir.geometry.bodies.iter().filter(|b| b.visible != Some(false) && b.kind == BodyKind::Solid).count();
        HIDDEN.store(0, std::sync::atomic::Ordering::Relaxed);
        if hidden.is_empty() || shown == 0 {
            return;
        }
        let n_solid = self.ir.geometry.bodies.iter().filter(|b| hidden.contains(&b.id) && b.kind == BodyKind::Solid).count();
        self.ir.geometry.bodies.retain(|b| !hidden.contains(&b.id));
        self.ir.geometry.regions.retain(|r| !hidden.contains(&r.body));
        let regions: HashSet<_> = self.ir.geometry.regions.iter().map(|r| r.id.clone()).collect();
        self.ir.geometry.shells.retain(|s| regions.contains(&s.region));
        let shells: HashSet<_> = self.ir.geometry.shells.iter().map(|s| s.id.clone()).collect();
        self.ir.geometry.faces.retain(|f| shells.contains(&f.shell));
        let used: HashSet<_> = self.ir.model.occurrences.iter().map(|o| o.prototype.clone()).collect();
        for p in self.ir.model.product_definitions.iter_mut() {
            p.bodies.retain(|b| !hidden.contains(b));
        }
        self.ir.model.product_definitions.retain(|p| !p.bodies.is_empty() || used.contains(&p.id) || !p.occurrences.is_empty());
        HIDDEN.store(n_solid, std::sync::atomic::Ordering::Relaxed);
    }
}

/// As `to_step`, with every component once and at its own origin: every placement taken
/// off and each component's further instances left out. For testing the parts of an
/// assembly as they would be exported one by one, apart from where the assembly puts them.
pub fn to_step_at_origin(src: &Path, out: &Path, timeout: std::time::Duration) -> Result<(), String> {
    let (src, out) = (src.to_path_buf(), out.to_path_buf());
    guarded(timeout, move || {
        let mut d = load(&src, depth_for(Format::Step))?;
        d.note_placements(&src);
        d.drop_hidden();
        d.not_only_a_mesh()?;
        d.outer_shells_first();
        d.fill_lost_faces();
        UNREAD.store(d.count_unread(), std::sync::atomic::Ordering::Relaxed);
        SOLIDS.store(d.solid_count(), std::sync::atomic::Ordering::Relaxed);
        FACETS.store(d.mesh_facets(), std::sync::atomic::Ordering::Relaxed);
        let mut seen = std::collections::HashSet::new();
        let mut drop = std::collections::HashSet::new();
        for o in d.ir.model.occurrences.iter_mut() {
            o.transform = None;
            if !seen.insert(o.prototype.clone()) {
                drop.insert(o.id.clone());
            }
        }
        d.ir.model.occurrences.retain(|o| !drop.contains(&o.id));
        for p in d.ir.model.product_definitions.iter_mut() {
            p.occurrences.retain(|i| !drop.contains(i));
        }
        d.write(Format::Step, &out, true)?;
        alibre_units(&src, &out)
    })
}

/// Each part of an assembly (a product with bodies of its own) written once to a STEP of its own
/// in `dir`, at its own origin, named after the part: (name, path). Empty when the file holds
/// fewer than two parts.
pub fn parts_to_steps(src: &Path, dir: &Path, timeout: std::time::Duration) -> Result<Vec<(String, std::path::PathBuf)>, String> {
    let (src, dir) = (src.to_path_buf(), dir.to_path_buf());
    guarded(timeout, move || {
        use cadmpeg_ir::topology::BodyKind;
        use std::collections::HashSet;
        let mut d = load(&src, depth_for(Format::Step))?;
        d.drop_hidden();
        d.outer_shells_first();
        d.fill_lost_faces();
        let solids: HashSet<_> = d.ir.geometry.bodies.iter().filter(|b| b.kind == BodyKind::Solid).map(|b| b.id.clone()).collect();
        let parts: Vec<(usize, String)> = d
            .ir
            .model
            .product_definitions
            .iter()
            .enumerate()
            .filter(|(_, p)| p.bodies.iter().any(|b| solids.contains(b)))
            .map(|(i, p)| (i, p.label.clone().or_else(|| p.source_name.clone()).filter(|n| !n.trim().is_empty() && !n.starts_with("f3d:")).unwrap_or_else(|| format!("Part {}", i + 1))))
            .collect();
        if parts.len() < 2 {
            return Ok(Vec::new());
        }
        let _ = std::fs::create_dir_all(&dir);
        let mut taken: Vec<String> = Vec::new();
        let mut out = Vec::new();
        for (i, label) in parts {
            let mut name: String = label.chars().map(|c| if r#"<>:"/\|?*"#.contains(c) || c.is_control() { '_' } else { c }).collect::<String>().trim().trim_end_matches('.').to_string();
            if name.is_empty() {
                name = format!("Part {}", i + 1);
            }
            let base = name.clone();
            let mut k = 2;
            while taken.iter().any(|t| t.eq_ignore_ascii_case(&name)) {
                name = format!("{base} ({k})");
                k += 1;
            }
            taken.push(name.clone());
            let mut p = load(&src, depth_for(Format::Step))?;
            p.drop_hidden();
            p.outer_shells_first();
            p.fill_lost_faces();
            let keep: HashSet<_> = p.ir.model.product_definitions[i].bodies.iter().cloned().collect();
            p.ir.geometry.bodies.retain(|b| keep.contains(&b.id));
            p.ir.geometry.regions.retain(|r| keep.contains(&r.body));
            let regions: HashSet<_> = p.ir.geometry.regions.iter().map(|r| r.id.clone()).collect();
            p.ir.geometry.shells.retain(|s| regions.contains(&s.region));
            let shells: HashSet<_> = p.ir.geometry.shells.iter().map(|s| s.id.clone()).collect();
            p.ir.geometry.faces.retain(|f| shells.contains(&f.shell));
            let mut prod = p.ir.model.product_definitions[i].clone();
            prod.occurrences.clear();
            p.ir.model.occurrences.clear();
            p.ir.model.product_definitions = vec![prod];
            let path = dir.join(format!("{name}.step"));
            p.write(Format::Step, &path, true)?;
            out.push((name, path));
        }
        Ok(out)
    })
}

/// Each solid body of a STEP written to a STEP of its own in `dir` (solid0.step, ...), in the
/// file's order, where the file places it. Wire bodies (sketch curves) are left out; a sheet or
/// mixed body, which SolidCraft would import as a body of its own, refuses.
pub fn split_solids(step: &Path, dir: &Path, timeout: std::time::Duration) -> Result<Vec<std::path::PathBuf>, String> {
    use cadmpeg_ir::topology::BodyKind;
    let (step, dir) = (step.to_path_buf(), dir.to_path_buf());
    guarded(timeout, move || {
        let depth = depth_for(Format::Step);
        let doc = load(&step, depth)?;
        if doc.ir.geometry.bodies.iter().any(|b| !matches!(b.kind, BodyKind::Solid | BodyKind::Wire)) {
            return Err("a sheet or mixed body".into());
        }
        let solids: Vec<_> = doc.ir.geometry.bodies.iter().filter(|b| matches!(b.kind, BodyKind::Solid)).map(|b| b.id.clone()).collect();
        drop(doc);
        if solids.is_empty() {
            return Err("no solid body".into());
        }
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let mut out = Vec::new();
        for (i, id) in solids.iter().enumerate() {
            // (read again for each body: a Doc can't be copied)
            let mut d = load(&step, depth)?;
            d.ir.geometry.bodies.retain(|b| &b.id == id);
            // (and the other bodies' regions, shells and faces, which the writer would still
            // write, as a surface model of their own)
            d.ir.geometry.regions.retain(|r| &r.body == id);
            let regions: std::collections::HashSet<_> = d.ir.geometry.regions.iter().map(|r| r.id.clone()).collect();
            d.ir.geometry.shells.retain(|s| regions.contains(&s.region));
            let shells: std::collections::HashSet<_> = d.ir.geometry.shells.iter().map(|s| s.id.clone()).collect();
            d.ir.geometry.faces.retain(|f| shells.contains(&f.shell));
            for p in d.ir.model.product_definitions.iter_mut() {
                p.bodies.retain(|b| b == id);
            }
            let path = dir.join(format!("solid{i}.step"));
            d.write(Format::Step, &path, true)?;
            out.push(path);
        }
        Ok(out)
    })
}

/// One part of an assembly's STEP, by the name SolidCraft gives its body, written to a STEP of
/// its own at its own origin. An error unless exactly one solid body goes by that name.
pub fn part_at_origin(step: &Path, name: &str, out: &Path, timeout: std::time::Duration) -> Result<(), String> {
    use cadmpeg_ir::topology::BodyKind;
    let (step, name, out) = (step.to_path_buf(), name.to_string(), out.to_path_buf());
    guarded(timeout, move || {
        let mut d = load(&step, depth_for(Format::Step))?;
        let solids: std::collections::HashSet<_> = d.ir.geometry.bodies.iter().filter(|b| b.kind == BodyKind::Solid).map(|b| b.id.clone()).collect();
        let mut of = d.ir.model.product_definitions.iter().filter(|p| p.label.as_deref() == Some(&name) || p.source_name.as_deref() == Some(&name)).filter(|p| p.bodies.iter().any(|b| solids.contains(b)));
        let (Some(p), None) = (of.next(), of.next()) else { return Err("not one part of that name".into()) };
        if p.bodies.len() != 1 {
            return Err("a part of several bodies".into());
        }
        let mut prod = p.clone();
        prod.occurrences.clear();
        let id = prod.bodies[0].clone();
        d.ir.geometry.bodies.retain(|b| b.id == id);
        d.ir.geometry.regions.retain(|r| r.body == id);
        let regions: std::collections::HashSet<_> = d.ir.geometry.regions.iter().map(|r| r.id.clone()).collect();
        d.ir.geometry.shells.retain(|s| regions.contains(&s.region));
        let shells: std::collections::HashSet<_> = d.ir.geometry.shells.iter().map(|s| s.id.clone()).collect();
        d.ir.geometry.faces.retain(|f| shells.contains(&f.shell));
        d.ir.model.occurrences.clear();
        d.ir.model.product_definitions = vec![prod];
        d.write(Format::Step, &out, true)
    })
}

/// `cadmpeg convert src -o out.cadir.json --full-decode`: the design history too.
pub fn to_cadir_full(src: &Path, out: &Path, timeout: std::time::Duration) -> Result<(), String> {
    let (src, out) = (src.to_path_buf(), out.to_path_buf());
    guarded(timeout, move || load(&src, DecodeDemand::everything())?.write(Format::Cadir, &out, false))
}

/// `cadmpeg dump x.step -o cadir` and `cadmpeg measure x.step --faces --tsv > tsv`, from
/// one read of the file.
pub fn dump_and_measure(step: &Path, cadir: &Path, tsv: &Path, timeout: std::time::Duration) -> Result<(), String> {
    let (step, cadir, tsv) = (step.to_path_buf(), cadir.to_path_buf(), tsv.to_path_buf());
    guarded(timeout, move || {
        let doc = load(&step, DecodeDemand::everything())?;
        doc.write(Format::Cadir, &cadir, false)?;
        let table = doc.face_table()?;
        std::fs::write(&tsv, table).map_err(|e| e.to_string())?;
        // points on each face, and its area, from cadmpeg's mesher: what a free-form face
        // (a round Fusion saved as a NURBS patch) really is gets worked out from them
        let samples = tsv.with_extension("samples.json");
        std::fs::write(&samples, serde_json::to_vec(&doc.face_samples()).unwrap_or_default()).map_err(|e| e.to_string())
    })
}

impl Doc {
    /// For each face cadmpeg can mesh: up to 120 points on it and the mesh's area (mm2).
    pub fn face_samples(&self) -> serde_json::Value {
        use cadmpeg_tessellate::{Options, Tessellator};
        let mut tess = Tessellator::new(&self.ir, Options { chord: 0.05, angle: 0.4, pcurve_tolerance: None, max_vertices: 4_000 });
        let mut out = serde_json::Map::new();
        for f in &self.ir.geometry.faces {
            let Ok(m) = tess.face(&f.id) else { continue };
            let n = m.positions.len();
            if n == 0 {
                continue;
            }
            let step = n.div_ceil(120).max(1);
            let pts: Vec<[f64; 3]> = m.positions.iter().step_by(step).map(|p| [p.x, p.y, p.z]).collect();
            let nrm: Vec<[f64; 3]> = m.normals.iter().step_by(step).map(|v| [v.x, v.y, v.z]).collect();
            let mut area = 0.0;
            for t in &m.triangles {
                let (a, b, c) = (&m.positions[t[0]], &m.positions[t[1]], &m.positions[t[2]]);
                let (u, v) = ([b.x - a.x, b.y - a.y, b.z - a.z], [c.x - a.x, c.y - a.y, c.z - a.z]);
                let x = [u[1] * v[2] - u[2] * v[1], u[2] * v[0] - u[0] * v[2], u[0] * v[1] - u[1] * v[0]];
                area += 0.5 * (x[0] * x[0] + x[1] * x[1] + x[2] * x[2]).sqrt();
            }
            // (and the whole mesh, a coarse one: what the part covers seen from a side)
            let tri_pts: Vec<[f64; 3]> = m.positions.iter().map(|p| [(p.x * 1e4).round() / 1e4, (p.y * 1e4).round() / 1e4, (p.z * 1e4).round() / 1e4]).collect();
            let tris: Vec<[usize; 3]> = m.triangles.iter().map(|t| [t[0], t[1], t[2]]).collect();
            out.insert(f.id.to_string(), serde_json::json!({"points": pts, "normals": nrm, "area": area, "tri_pts": tri_pts, "tris": tris}));
        }
        serde_json::Value::Object(out)
    }
}

#[cfg(test)]
mod tests {
    use super::is_mesh;

    #[test]
    fn a_part_moved_since_it_was_hidden_is_told() {
        // Y Axis (1) / Left (2) / Rail, hidden when it was in Y Axis itself
        assert!(super::left_behind(&[1], 2));
        // hidden where it is; and right under the design, where a record names nothing around it
        assert!(!super::left_behind(&[1, 2], 2));
        assert!(!super::left_behind(&[], 2));
    }

    #[test]
    fn the_outside_of_a_hollow_part_is_told_from_its_cavity() {
        let (cavity, block) = ([-10.0, 14.0, -2.0, 10.0, 35.0, 2.0], [-30.0, 0.0, -10.0, 30.0, 43.0, 10.0]);
        assert_eq!(super::outside(&[cavity, block]), Some(1));
        assert_eq!(super::outside(&[block, cavity]), Some(0));
        // (neither holds the other: left as they are)
        assert_eq!(super::outside(&[cavity, [0.0, 0.0, 0.0, 50.0, 50.0, 50.0]]), None);
        assert_eq!(super::outside(&[block, block]), None);
    }

    #[test]
    fn a_mesh_is_told_from_a_modelled_part() {
        assert!(is_mesh(23560, 23560, 23560));
        // few faces, curved ones, or flats that aren't triangles (a perforated plate)
        assert!(!is_mesh(46, 46, 46));
        assert!(!is_mesh(1000, 600, 600));
        assert!(!is_mesh(1000, 990, 40));
    }
}
