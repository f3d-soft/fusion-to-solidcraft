//! Fusion to SolidCraft (f3dconvert): converts Autodesk Fusion designs (.f3d) and
//! assemblies (.f3z), and STEP parts (.step, .stp), to SolidCraft designs (.sc), many at a time.
//!
//! - cadmpeg (linked in, pinned to one commit: src/cad.rs) reads the Fusion file and writes a STEP.
//! - SolidCraft's command-line tool (solidcraft-cli) opens the STEP and saves the .sc.
//! - With "native rebuild" on, a part machined from a block or a bar is rebuilt as real
//!   SolidCraft features (recognise.rs) and checked against the original (verify.rs); a
//!   part that can't be, or doesn't check out, is saved as the plain import instead.
//!
//! Settings: %APPDATA%\Fusion to SolidCraft\config.ini
//! (Linux: ~/.config/Fusion to SolidCraft/config.ini, or under $XDG_CONFIG_HOME).
//! `f3dconvert --cli [--no-native] [--keep-breaks] [--at-origin] [-o DIR] [--overwrite] FILE|FOLDER...` runs without the
//! window (for tests; a debug build prints to its console).

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod alibre;
mod bends;
mod brep;
mod cad;
mod convert;
mod fasteners;
mod hull;
mod ini;
mod lemon;
mod recognise;
mod regions;
mod replay;
mod text;
mod tools;
mod urn;
mod verify;
mod view;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use ini::Ini;
use serde_json::{json, Value};
use tauri::{AppHandle, Emitter, Manager};

const PREFS: &str = "Preferences";
#[cfg(windows)]
const DEFAULT_SC_CLI: &str = r"C:\Program Files\SolidCraft\solidcraft-cli.exe";
static CANCEL: AtomicBool = AtomicBool::new(false);

#[cfg(windows)]
fn config_base() -> Option<PathBuf> {
    std::env::var_os("APPDATA").map(PathBuf::from)
}
#[cfg(not(windows))]
fn config_base() -> Option<PathBuf> {
    // (the XDG spec: a relative $XDG_CONFIG_HOME is ignored)
    std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).filter(|p| p.is_absolute()).or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
}

fn data_dir() -> PathBuf {
    let base = config_base().unwrap_or_else(std::env::temp_dir);
    let d = base.join("Fusion to SolidCraft");
    let _ = std::fs::create_dir_all(&d);
    d
}
fn ini_path() -> PathBuf {
    data_dir().join("config.ini")
}

#[cfg(windows)]
fn default_sc_cli() -> PathBuf {
    PathBuf::from(DEFAULT_SC_CLI)
}
/// solidcraft-cli on the PATH, or where SolidCraft's AppImage writes it: ~/.local/bin, which
/// an app started from the desktop menu may not have on its PATH.
#[cfg(not(windows))]
fn default_sc_cli() -> PathBuf {
    let local = std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/bin")).unwrap_or_else(|| PathBuf::from("/usr/local/bin"));
    let path = std::env::var_os("PATH").unwrap_or_default();
    std::env::split_paths(&path).filter(|d| d.is_absolute()).chain([local.clone()]).map(|d| d.join("solidcraft-cli")).find(|p| p.is_file()).unwrap_or_else(|| local.join("solidcraft-cli"))
}

fn sc_cli_path(ini: &Ini) -> PathBuf {
    ini.get(PREFS, "solidcraft_cli").filter(|s| !s.is_empty()).map(PathBuf::from).unwrap_or_else(default_sc_cli)
}

fn flag(ini: &Ini, key: &str, default: bool) -> bool {
    match ini.get(PREFS, key) {
        Some(v) => v == "1",
        None => default,
    }
}

#[tauri::command]
fn get_state() -> Value {
    let ini = Ini::load(&ini_path());
    json!({
        "native": flag(&ini, "native", true),
        "preview": flag(&ini, "preview", true),
        "timeline": flag(&ini, "timeline", true),
        "save_step": flag(&ini, "save_step", true),
        "overwrite": flag(&ini, "overwrite", false),
        "ignore_breaks": flag(&ini, "ignore_breaks", true),
        "parts": flag(&ini, "parts", false),
        "cosmetic_threads": flag(&ini, "cosmetic_threads", false),
        "recurse": flag(&ini, "recurse", true),
        "show_added": flag(&ini, "show_added", true),
        "check_updates": flag(&ini, "check_updates", true),
        "out_mode": ini.get(PREFS, "out_mode").unwrap_or("beside"),
        "out_folder": ini.get(PREFS, "out_folder").unwrap_or(""),
        "last_folder": ini.get(PREFS, "last_folder").unwrap_or(""),
        "solidcraft_cli": sc_cli_path(&ini),
        "cadmpeg_version": cad::VERSION,
        "version": env!("CARGO_PKG_VERSION"),
        "config": ini_path(),
        "f_family": ini.get(PREFS, "f_family").unwrap_or(""),
        "f_folder": ini.get(PREFS, "f_folder").unwrap_or(""),
        "f_preview": flag(&ini, "f_preview", true),
        "f_step": flag(&ini, "f_step", false),
        "f_overwrite": flag(&ini, "f_overwrite", false),
    })
}

#[tauri::command]
fn set_pref(key: String, value: String) -> Result<(), String> {
    let mut ini = Ini::load(&ini_path());
    ini.set(PREFS, &key, &value);
    ini.save()
}

/// Files and folders -> the .f3d/.f3z files they hold.
#[tauri::command]
fn scan(paths: Vec<String>, recurse: bool) -> Vec<String> {
    let mut out = Vec::new();
    for p in paths {
        let p = PathBuf::from(p);
        if p.is_dir() {
            convert::files_in(&p, recurse, &mut out);
        } else if convert::is_input(&p) && p.is_file() {
            out.push(p);
        }
    }
    out.into_iter().map(|p| p.to_string_lossy().into_owned()).collect()
}

#[tauri::command]
fn check_setup() -> Value {
    let ini = Ini::load(&ini_path());
    let cli = sc_cli_path(&ini);
    json!({
        "cadmpeg": true,
        "cadmpeg_version": cad::VERSION,
        "solidcraft_cli": cli.is_file(),
        "solidcraft_cli_path": cli,
    })
}

#[derive(serde::Deserialize)]
struct Job {
    files: Vec<String>,
    native: bool,
    preview: bool,
    timeline: bool,
    save_step: bool,
    overwrite: bool,
    #[serde(default = "yes")]
    ignore_breaks: bool,
    #[serde(default)]
    parts: bool,
    #[serde(default)]
    cosmetic_threads: bool,
    out_folder: Option<String>,
}

fn yes() -> bool {
    true
}

/// Edge breaks this size or smaller (0.010 in) are left off when asked.
const BREAKS_MM: f64 = 0.254;

fn options(j: &Job) -> convert::Options {
    let ini = Ini::load(&ini_path());
    convert::Options {
        native: j.native,
        save_step: j.save_step,
        preview: j.preview,
        timeline: j.timeline,
        overwrite: j.overwrite,
        out_dir: j.out_folder.as_ref().filter(|s| !s.trim().is_empty()).map(PathBuf::from),
        sc_cli: sc_cli_path(&ini),
        timeout: Duration::from_secs(1800),
        breaks: if j.ignore_breaks { BREAKS_MM } else { 0.0 },
        at_origin: false,
        parts: j.parts,
        cosmetic_threads: j.cosmetic_threads,
    }
}

fn write_log(outcomes: &[convert::Outcome], dir: &Path) -> Option<PathBuf> {
    let stamp = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let p = dir.join(format!("f3dconvert-log-{stamp}.csv"));
    let q = |s: &str| format!("\"{}\"", s.replace('"', "\"\""));
    let mut text = String::from("file,result,output,volume_mm3,seconds,note\r\n");
    for o in outcomes {
        text.push_str(&format!(
            "{},{},{},{},{:.0},{}\r\n",
            q(&o.file),
            o.result,
            q(&o.output),
            o.volume.map(|v| format!("{v:.1}")).unwrap_or_default(),
            o.seconds,
            q(&o.note)
        ));
    }
    std::fs::write(&p, text).ok().map(|_| p)
}

#[tauri::command]
async fn convert_files(app: AppHandle, job: Job) -> Result<Value, String> {
    CANCEL.store(false, Ordering::SeqCst);
    let a = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let o = options(&job);
        let total = job.files.len();
        let mut outcomes = Vec::new();
        for (i, f) in job.files.iter().enumerate() {
            if CANCEL.load(Ordering::SeqCst) {
                let _ = a.emit("log", "Stopped.".to_string());
                break;
            }
            let _ = a.emit("progress", json!({"index": i, "total": total, "file": f}));
            let _ = a.emit("log", format!("[{}/{}] {}", i + 1, total, f));
            let a2 = a.clone();
            let out = convert::convert(Path::new(f), &o, &|m| {
                let _ = a2.emit("log", m);
            });
            let _ = a.emit("log", format!("  {}: {} ({:.0} s)", out.result, out.note, out.seconds));
            let _ = a.emit("result", json!({"index": i, "outcome": out}));
            outcomes.push(out);
        }
        let log_dir = o.out_dir.clone().or_else(|| job.files.first().and_then(|f| Path::new(f).parent().map(Path::to_path_buf))).unwrap_or_else(data_dir);
        let log = write_log(&outcomes, &log_dir).or_else(|| write_log(&outcomes, &data_dir()));
        let count = |r: &str| outcomes.iter().filter(|o| o.result == r).count();
        json!({
            "native": count("native"), "partial": count("partial"), "imported": count("imported"), "skipped": count("skipped"), "failed": count("failed"),
            "log": log,
        })
    })
    .await
    .map_err(|e| e.to_string())
}

/// The "View part" card: Fusion's own picture, then (`mesh`) the 3D view.
#[tauri::command]
async fn view_part(path: String, mesh: bool) -> Result<Value, String> {
    tauri::async_runtime::spawn_blocking(move || view::view(Path::new(&path), mesh, Duration::from_secs(180))).await.map_err(|e| e.to_string())
}

#[tauri::command]
fn fastener_catalog() -> Value {
    fasteners::catalog()
}

#[derive(serde::Deserialize)]
struct FastenerItem {
    family: String,
    size: String,
    length: Option<f64>,
}

#[derive(serde::Deserialize)]
struct FastenerJob {
    items: Vec<FastenerItem>,
    out_folder: String,
    overwrite: bool,
    preview: bool,
    step: bool,
}

/// One fastener: Ok((file, note)) or Err(why).
fn make_one(it: &FastenerItem, out: &Path, sc_cli: &Path, overwrite: bool, preview: bool, step: bool) -> Result<(PathBuf, String), String> {
    let fam = fasteners::family(&it.family).ok_or_else(|| format!("no family {}", it.family))?;
    let part = fasteners::make(fam, &it.size, it.length)?;
    fasteners::build(&part, out, sc_cli, overwrite, preview, step, Duration::from_secs(300))
}

#[tauri::command]
async fn make_fasteners(app: AppHandle, job: FastenerJob) -> Result<Value, String> {
    CANCEL.store(false, Ordering::SeqCst);
    let a = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let ini = Ini::load(&ini_path());
        let cli = sc_cli_path(&ini);
        let out = PathBuf::from(&job.out_folder);
        if let Err(e) = std::fs::create_dir_all(&out) {
            return json!({"error": format!("can't make {}: {e}", out.display())});
        }
        let total = job.items.len();
        let (mut made, mut skipped, mut failed) = (0, 0, 0);
        for (i, it) in job.items.iter().enumerate() {
            if CANCEL.load(Ordering::SeqCst) {
                let _ = a.emit("log", "Stopped.".to_string());
                break;
            }
            let _ = a.emit("fprogress", json!({"index": i, "total": total}));
            let r = make_one(it, &out, &cli, job.overwrite, job.preview, job.step);
            let (state, text) = match &r {
                Ok((f, note)) => {
                    made += 1;
                    ("made", format!("{}{}", f.file_name().map(|x| x.to_string_lossy().into_owned()).unwrap_or_default(), if note.is_empty() { String::new() } else { format!(" ({note})") }))
                }
                Err(e) if e == "already there" => {
                    skipped += 1;
                    ("skipped", format!("{} {}: already there", it.size, it.family))
                }
                Err(e) => {
                    failed += 1;
                    ("failed", format!("{} {}: {e}", it.size, it.family))
                }
            };
            let _ = a.emit("log", format!("  {state}: {text}"));
            let _ = a.emit("fresult", json!({"index": i, "state": state, "text": text, "file": r.as_ref().ok().map(|x| &x.0)}));
        }
        json!({"made": made, "skipped": skipped, "failed": failed, "folder": out})
    })
    .await
    .map_err(|e| e.to_string())
}

#[tauri::command]
fn cancel() {
    CANCEL.store(true, Ordering::SeqCst);
}

#[cfg(windows)]
#[tauri::command]
fn open_path(path: String) -> Result<(), String> {
    let p = Path::new(&path);
    let mut cmd = std::process::Command::new("explorer.exe");
    if p.is_file() {
        cmd.arg(format!("/select,{}", path));
    } else {
        cmd.arg(&path);
    }
    cmd.spawn().map(|_| ()).map_err(|e| e.to_string())
}
/// (a file: its folder is opened)
#[cfg(not(windows))]
#[tauri::command]
fn open_path(path: String) -> Result<(), String> {
    let p = Path::new(&path);
    if !p.is_absolute() || !p.exists() {
        return Err(format!("{path} isn't there"));
    }
    xdg_open(if p.is_file() { p.parent().unwrap_or(p) } else { p }.as_os_str())
}

#[cfg(not(windows))]
fn xdg_open(what: &std::ffi::OsStr) -> Result<(), String> {
    let mut child = std::process::Command::new("xdg-open").arg(what).spawn().map_err(|e| format!("xdg-open: {e}"))?;
    // (waited for, or it stays a zombie until the app closes)
    std::thread::spawn(move || child.wait());
    Ok(())
}

/// The project's page on GitHub (a new release): opened in the default browser. Only that
/// site's pages, so the window can't be made to open anything else.
#[tauri::command]
fn open_url(url: String) -> Result<(), String> {
    const SITE: &str = "https://github.com/f3d-soft/fusion-to-solidcraft";
    if !(url == SITE || url.starts_with(&format!("{SITE}/"))) || url.chars().any(|c| c == '"' || c.is_whitespace()) {
        return Err("not the project's page".into());
    }
    #[cfg(windows)]
    return std::process::Command::new("explorer.exe").arg(&url).spawn().map(|_| ()).map_err(|e| e.to_string());
    #[cfg(not(windows))]
    xdg_open(url.as_ref())
}

fn cli(args: &[String]) -> i32 {
    let mut native = true;
    let mut overwrite = false;
    let mut breaks = BREAKS_MM;
    let mut at_origin = false;
    let mut parts = false;
    let mut cosmetic_threads = false;
    let mut out_dir = None;
    let mut inputs = Vec::new();
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--no-native" => native = false,
            "--overwrite" => overwrite = true,
            "--keep-breaks" => breaks = 0.0,
            "--at-origin" => at_origin = true,
            "--parts" => parts = true,
            "--cosmetic-threads" => cosmetic_threads = true,
            "-o" => out_dir = it.next().map(|d| std::path::absolute(d).unwrap_or_else(|_| PathBuf::from(d))),
            _ => inputs.push(PathBuf::from(a)),
        }
    }
    let mut files = Vec::new();
    for p in inputs {
        if p.is_dir() {
            convert::files_in(&p, true, &mut files);
        } else {
            files.push(p);
        }
    }
    let ini = Ini::load(&ini_path());
    let o = convert::Options {
        native,
        save_step: true,
        preview: true,
        timeline: true,
        overwrite,
        out_dir,
        sc_cli: sc_cli_path(&ini),
        timeout: Duration::from_secs(1800),
        breaks,
        at_origin,
        parts,
        cosmetic_threads,
    };
    let mut bad = 0;
    for f in &files {
        println!("{}", f.display());
        let out = convert::convert(f, &o, &|m| println!("{m}"));
        println!("  {}: {} ({:.0} s)", out.result, out.note, out.seconds);
        if out.result == "failed" {
            bad += 1;
        }
    }
    bad
}

/// WebKitGTK on X11 with NVIDIA's driver can't make its GBM buffers ("Failed to create GBM
/// buffer") and the window stays blank: its other way of drawing is chosen there, unless the
/// user has set the variable. Wayland draws as it is.
#[cfg(target_os = "linux")]
fn avoid_blank_window() {
    const VAR: &str = "WEBKIT_DISABLE_DMABUF_RENDERER";
    let set = |k: &str| std::env::var(k).ok().filter(|v| !v.is_empty());
    let x11 = set("GDK_BACKEND").map(|b| b.starts_with("x11")).unwrap_or(false) || set("WAYLAND_DISPLAY").is_none();
    if x11 && std::env::var_os(VAR).is_none() && Path::new("/sys/module/nvidia").exists() {
        std::env::set_var(VAR, "1");
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    // (Fusion's timeline as the replay's SolidCraft commands, from a full decode: for testing)
    if args.first().map(|a| a == "--replay-script").unwrap_or(false) && args.len() > 2 {
        let d: Value = serde_json::from_slice(&std::fs::read(&args[1]).unwrap_or_default()).unwrap_or(Value::Null);
        match replay::script_upto(&d, "Body") {
            Ok((c, n, stop)) => {
                let _ = std::fs::write(&args[2], serde_json::to_vec_pretty(&json!({"commands": c})).unwrap());
                if let Some(e) = stop {
                    eprintln!("stopped after {n} solid step(s): {e}");
                    std::process::exit(2);
                }
                std::process::exit(0);
            }
            Err(e) => {
                eprintln!("{e}");
                std::process::exit(1);
            }
        }
    }
    // (Fusion's full design layer, timeline included, as cadmpeg decodes it: for surveys)
    if args.first().map(|a| a == "--dump-full").unwrap_or(false) && args.len() > 2 {
        match cad::to_cadir_full(Path::new(&args[1]), Path::new(&args[2]), Duration::from_secs(300)) {
            Ok(()) => std::process::exit(0),
            Err(e) => {
                eprintln!("{e}");
                std::process::exit(1);
            }
        }
    }
    // (each body's volume and box as cadmpeg measures a STEP, one file a line: for testing the
    // check of SolidCraft's import on kept work folders)
    if args.first().map(|a| a == "--body-volumes").unwrap_or(false) && args.len() > 1 {
        for p in &args[1..] {
            println!("{}", json!({"file": p, "bodies": cad::body_volumes(Path::new(p), Duration::from_secs(120))}));
        }
        return;
    }
    if args.first().map(|a| a == "--plan").unwrap_or(false) && args.len() > 1 {
        // re-plan from a kept work folder (F3DCONVERT_KEEP=1): orig.cadir.json, orig.faces.tsv, import.measure.json
        let w = PathBuf::from(&args[1]);
        let b = brep::load(&w.join("orig.cadir.json"), &w.join("orig.faces.tsv")).expect("load");
        let bbox: [f64; 6] = match std::fs::read(w.join("orig.bbox.json")) {
            Ok(t) => serde_json::from_slice(&t).unwrap(),
            Err(_) => {
                let m: Value = serde_json::from_slice(&std::fs::read(w.join("import.measure.json")).unwrap()).unwrap();
                let mm = &m["bodies"][0]["bbox"];
                let bb = [0, 1, 2].map(|i| mm["min"][i].as_f64().unwrap());
                let bx = [0, 1, 2].map(|i| mm["max"][i].as_f64().unwrap());
                [bb[0], bb[1], bb[2], bx[0], bx[1], bx[2]]
            }
        };
        let breaks = std::env::var("F3DCONVERT_BREAKS").ok().and_then(|v| v.parse().ok()).unwrap_or(BREAKS_MM);
        if std::env::var_os("F3DCONVERT_FACES").is_some() {
            for (i, f) in b.faces.iter().enumerate() {
                let c = f.centre();
                println!("face {i}: {}{} area {:.4} centre [{:.3}, {:.3}, {:.3}] nb {:?} {:?}", if f.reversed { "inside " } else { "" }, f.kind(), f.area, c[0], c[1], c[2], f.neighbours, f.surf);
                if std::env::var("F3DCONVERT_FACES").as_deref() == Ok("2") {
                    println!("  verts {:?}", f.verts.iter().map(|p| p.map(|x| (x * 1000.0).round() / 1000.0)).collect::<Vec<_>>());
                }
            }
        }
        // (F3DCONVERT_PLAN_SKIP=n: the recogniser's plan n+1, as the converter asks for it when
        // the earlier ones don't build or check)
        let skip = std::env::var("F3DCONVERT_PLAN_SKIP").ok().and_then(|v| v.parse().ok()).unwrap_or(0);
        recognise::PLAN_SKIP.with(|c| c.set(skip));
        match recognise::plan(&b, bbox, &[], breaks) {
            Ok(p) => {
                println!("{} pockets, {} holes", p.pockets.len(), p.holes.len());
                std::fs::write(w.join("replan.json"), serde_json::to_vec_pretty(&recognise::script(&p, "Body")).unwrap()).unwrap();
            }
            Err(e) => println!("refused: {e}"),
        }
        return;
    }
    if args.first().map(|a| a == "--fastener").unwrap_or(false) && args.len() >= 4 {
        // --fastener <family> <size> <length mm|-> <out folder>
        let ini = Ini::load(&ini_path());
        let it = FastenerItem { family: args[1].clone(), size: args[2].clone(), length: args[3].parse().ok() };
        let out = PathBuf::from(args.get(4).cloned().unwrap_or_else(|| ".".into()));
        let _ = std::fs::create_dir_all(&out);
        match make_one(&it, &out, &sc_cli_path(&ini), true, true, false) {
            Ok((f, n)) => println!("made {} {n}", f.display()),
            Err(e) => {
                println!("failed: {e}");
                std::process::exit(1);
            }
        }
        return;
    }
    if args.first().map(|a| a == "--view").unwrap_or(false) && args.len() >= 3 {
        // --view <file> <out.json>: what the View part card gets
        let t = std::time::Instant::now();
        let v = view::view(Path::new(&args[1]), true, Duration::from_secs(600));
        let tris = &v["triangles"];
        println!("{} bodies, {} triangles, {} faces refused, picture {}, bbox {}, error {}, {:.1} s", v["bodies"], tris, v["refused"], v["picture"].is_string(), v["bbox"], v["error"], t.elapsed().as_secs_f64());
        let _ = std::fs::write(&args[2], serde_json::to_vec(&v).unwrap_or_default());
        return;
    }
    if args.first().map(|a| a == "--cli").unwrap_or(false) {
        std::process::exit(cli(&args[1..]));
    }
    #[cfg(target_os = "linux")]
    avoid_blank_window();
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_single_instance::init(|app, _, _| {
            if let Some(w) = app.get_webview_window("main") {
                let _ = w.set_focus();
            }
        }))
        .setup(|app| {
            // the version beside the name in the title bar
            if let Some(w) = app.get_webview_window("main") {
                let _ = w.set_title(&format!("Fusion to SolidCraft {}", env!("CARGO_PKG_VERSION")));
            }
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![get_state, set_pref, scan, check_setup, convert_files, cancel, open_path, open_url, fastener_catalog, make_fasteners, view_part])
        .run(tauri::generate_context!())
        .expect("error while running Fusion to SolidCraft");
}
