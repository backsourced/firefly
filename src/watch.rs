//! `firefly watch [run|test|build|check] [file] [-- args]`: re-run when a source file changes.
//!
//! Watches every `.ffx` file under the program's folder (the project root when there is a
//! `firefly.toml`), plus `assets/`, by polling modification times (no OS-specific APIs, so it
//! works everywhere). On a change the running program is stopped and started again.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::time::{Duration, Instant, SystemTime};

fn snapshot(root: &Path, out: &mut HashMap<PathBuf, SystemTime>) {
    let Ok(rd) = std::fs::read_dir(root) else { return };
    for e in rd.flatten() {
        let p = e.path();
        let name = e.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') || matches!(name.as_str(), "target" | "build" | "dist" | "node_modules" | "public") {
            continue;
        }
        if p.is_dir() {
            snapshot(&p, out);
        } else if p.extension().is_some_and(|x| x == "ffx" || x == "toml") || p.components().any(|c| c.as_os_str() == "assets") {
            if let Ok(m) = e.metadata().and_then(|m| m.modified()) {
                out.insert(p, m);
            }
        }
    }
}

fn project_root(start: &Path) -> PathBuf {
    let mut d = start.to_path_buf();
    loop {
        if d.join("firefly.toml").is_file() {
            return d;
        }
        if !d.pop() {
            return start.to_path_buf();
        }
    }
}

pub fn run(args: &[String]) -> Result<(), String> {
    let (mut own, rest): (Vec<String>, Vec<String>) = match args.iter().position(|a| a == "--") {
        Some(i) => (args[..i].to_vec(), args[i + 1..].to_vec()),
        None => (args.to_vec(), vec![]),
    };
    let mode = match own.first().map(|s| s.as_str()) {
        Some("run" | "test" | "build" | "check") => own.remove(0),
        _ => "run".to_string(),
    };
    let file = own.first().cloned();
    let base = match &file {
        Some(f) => Path::new(f).parent().map(|p| if p.as_os_str().is_empty() { Path::new(".") } else { p }).unwrap_or(Path::new(".")).to_path_buf(),
        None => PathBuf::from("."),
    };
    let root = project_root(&std::fs::canonicalize(&base).unwrap_or(base));
    let me = std::env::current_exe().map_err(|e| e.to_string())?;
    let start = |n: u32| -> Option<Child> {
        let now = chrono_like_now();
        eprintln!("\x1b[2m── firefly watch: {mode}{} ({now}{}) ──\x1b[0m", file.as_deref().map(|f| format!(" {f}")).unwrap_or_default(), if n > 0 { ", changed" } else { "" });
        let mut c = Command::new(&me);
        c.arg(&mode);
        if let Some(f) = &file {
            c.arg(f);
        }
        c.args(&rest);
        c.spawn().map_err(|e| eprintln!("cannot start: {e}")).ok()
    };
    let mut state = HashMap::new();
    snapshot(&root, &mut state);
    eprintln!("\x1b[2mwatching {} file(s) under {} (Ctrl+C to stop)\x1b[0m", state.len(), root.display());
    let mut child = start(0);
    let mut n = 0;
    loop {
        std::thread::sleep(Duration::from_millis(300));
        let mut now = HashMap::new();
        snapshot(&root, &mut now);
        if now != state {
            // let an editor finish writing (several files, temp-and-rename saves)
            let t = Instant::now();
            loop {
                std::thread::sleep(Duration::from_millis(120));
                let mut again = HashMap::new();
                snapshot(&root, &mut again);
                if again == now || t.elapsed() > Duration::from_secs(2) {
                    now = again;
                    break;
                }
                now = again;
            }
            state = now;
            if let Some(mut c) = child.take() {
                let _ = c.kill();
                let _ = c.wait();
            }
            n += 1;
            child = start(n);
        } else if let Some(c) = &mut child {
            if let Ok(Some(st)) = c.try_wait() {
                let ok = st.success();
                eprintln!("\x1b[2m── {} — waiting for changes ──\x1b[0m", if ok { "done" } else { "failed" });
                child = None;
            }
        }
    }
}

/// HH:MM:SS (local time) without extra crates.
fn chrono_like_now() -> String {
    let s = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0);
    let off = local_offset_secs(s);
    let t = (s + off).rem_euclid(86400);
    format!("{:02}:{:02}:{:02}", t / 3600, t % 3600 / 60, t % 60)
}

fn local_offset_secs(s: i64) -> i64 {
    firefly_rt::stdx::firefly_local_offset_min(s) * 60
}
