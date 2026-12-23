//! Running solidcraft-cli: no console window, output to files (a full pipe
//! would stall them), a time limit.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

#[cfg(windows)]
use std::os::windows::process::CommandExt;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

pub struct Out {
    pub ok: bool,
    pub text: String,
}

pub fn run(exe: &Path, args: &[&str], work: &Path, timeout: Duration) -> Out {
    static K: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let k = K.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let log = work.join(format!("run-{}-{k}.log", std::process::id()));
    let file = match std::fs::File::create(&log) {
        Ok(f) => f,
        Err(e) => return Out { ok: false, text: format!("can't write {}: {e}", log.display()) },
    };
    let err = match file.try_clone() {
        Ok(f) => f,
        Err(e) => return Out { ok: false, text: e.to_string() },
    };
    let mut cmd = Command::new(exe);
    cmd.args(args).current_dir(work).stdin(Stdio::null()).stdout(Stdio::from(file)).stderr(Stdio::from(err));
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);
    // (a process group of its own, so that a time-out can stop all of it)
    #[cfg(unix)]
    std::os::unix::process::CommandExt::process_group(&mut cmd, 0);
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => return Out { ok: false, text: format!("can't start {}: {e}", exe.display()) },
    };
    let start = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break Some(s),
            Ok(None) if start.elapsed() > timeout => {
                // (solidcraft-cli.exe only launches solidcraft.exe, which does the work: the
                // whole tree is stopped, or a timed-out import keeps running, gigabytes and all)
                #[cfg(windows)]
                {
                    let _ = Command::new("taskkill").args(["/T", "/F", "/PID", &child.id().to_string()]).creation_flags(CREATE_NO_WINDOW).stdout(Stdio::null()).stderr(Stdio::null()).status();
                }
                // (asked first: killed outright, the AppImage would leave its mount behind)
                #[cfg(unix)]
                {
                    let group = format!("-{}", child.id());
                    let signal = |s: &str| {
                        let _ = Command::new("kill").args([s, "--", &group]).stdout(Stdio::null()).stderr(Stdio::null()).status();
                    };
                    signal("-TERM");
                    let asked = Instant::now();
                    while asked.elapsed() < Duration::from_secs(3) && matches!(child.try_wait(), Ok(None)) {
                        std::thread::sleep(Duration::from_millis(50));
                    }
                    signal("-KILL");
                }
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(100)),
            Err(_) => break None,
        }
    };
    let text = std::fs::read(&log).map(|b| String::from_utf8_lossy(&b).into_owned()).unwrap_or_default();
    let _ = std::fs::remove_file(&log);
    match status {
        Some(s) => Out { ok: s.success(), text },
        None => Out { ok: false, text: format!("timed out after {} s\n{text}", timeout.as_secs()) },
    }
}

/// A fresh, empty folder for one file's work.
pub fn work_dir() -> PathBuf {
    static N: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let n = N.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let d = std::env::temp_dir().join(format!("f3dconvert-{}-{n}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let _ = std::fs::create_dir_all(&d);
    d
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn a_timeout_stops_the_whole_tree() {
        let w = work_dir();
        // (the child's own child notes its pid; both would run for a minute)
        let o = run(Path::new("/bin/sh"), &["-c", "sh -c 'echo $$ > pid; exec sleep 60' & sleep 60"], &w, Duration::from_secs(1));
        assert!(!o.ok && o.text.starts_with("timed out"), "{}", o.text);
        let pid = std::fs::read_to_string(w.join("pid")).unwrap();
        std::thread::sleep(Duration::from_millis(200));
        let alive = Command::new("kill").args(["-0", pid.trim()]).stderr(Stdio::null()).status().unwrap().success();
        let _ = std::fs::remove_dir_all(&w);
        assert!(!alive, "the grandchild {} outlived the time-out", pid.trim());
    }
}
