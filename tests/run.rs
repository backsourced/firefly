use std::fs;
use std::path::Path;
use std::process::Command;

fn firefly(file: &Path) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_firefly")).arg("run").arg(file).output().unwrap()
}

/// Run `check` on every Firefly program in `dir`, and fail with all the failures, not just the first.
fn each_program(dir: &str, at_least: usize, check: impl Fn(&Path) -> Result<(), String>) {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join(dir);
    let mut files: Vec<_> = fs::read_dir(&dir).unwrap().map(|e| e.unwrap().path()).filter(|p| p.extension().is_some_and(|e| e == "ffx")).collect();
    if !cfg!(target_arch = "x86_64") {
        files.retain(|p| !fs::read_to_string(p).unwrap().starts_with("// x86-64 only"));
    }
    if cfg!(windows) {
        files.retain(|p| !fs::read_to_string(p).unwrap().starts_with("// posix-only"));
        // some programs write files to /tmp
        fs::create_dir_all("/tmp").unwrap();
    }
    files.sort();
    assert!(files.len() >= at_least, "expected at least {at_least} programs, found {}", files.len());
    let bad: Vec<String> = files.iter().filter_map(|p| check(p).err().map(|e| format!("== {}: {e}", p.file_name().unwrap().to_string_lossy()))).collect();
    assert!(bad.is_empty(), "{} of {} failed:\n{}", bad.len(), files.len(), bad.join("\n"));
}

/// Without the sign of a rounded zero: -0.000 or 0.000 depends on the last bit of the system's sin
/// and cos.
fn unsigned_zeros(s: &str) -> String {
    s.replace("-0.000", "0.000")
}

/// The lines that differ between the expected and the actual output (at most 10).
fn same(what: &str, got: &[u8], want: &str) -> Result<(), String> {
    let (got, want) = (&unsigned_zeros(&String::from_utf8_lossy(got)), &unsigned_zeros(want));
    if got.trim_end() == want.trim_end() {
        return Ok(());
    }
    let (g, w): (Vec<&str>, Vec<&str>) = (got.trim_end().lines().collect(), want.trim_end().lines().collect());
    let mut diff = String::new();
    for i in (0..g.len().max(w.len())).filter(|&i| g.get(i) != w.get(i)).take(10) {
        diff += &format!("\n  line {}: expected {:?}, got {:?}", i + 1, w.get(i).unwrap_or(&"<end>"), g.get(i).unwrap_or(&"<end>"));
    }
    Err(format!("{what} differs{diff}"))
}

fn text(b: &[u8]) -> String {
    String::from_utf8_lossy(b).into_owned()
}

#[test]
fn programs_match_expected_output() {
    each_program("tests/programs", 3, |p| {
        let expected = fs::read_to_string(p.with_extension("expected")).unwrap();
        let out = firefly(p);
        if !out.status.success() {
            return Err(format!("ended with {}: {}", out.status, text(&out.stderr)));
        }
        same("output", &out.stdout, &expected)
    });
}

#[test]
fn errors_are_reported() {
    each_program("tests/errors", 10, |p| {
        let src = fs::read_to_string(p).unwrap();
        // one or more leading `// expect: <substring>` lines (several errors in one file)
        let wants = src.lines().take_while(|l| l.starts_with("// expect:")).map(|l| l.trim_start_matches("// expect:").trim());
        let out = firefly(p);
        let stderr = text(&out.stderr);
        if out.status.code() != Some(1) {
            return Err(format!("should exit with status 1, not {}: {stderr}", out.status));
        }
        for want in wants {
            if !stderr.contains(want) {
                return Err(format!("expected '{want}' in stderr, got:\n{stderr}"));
            }
        }
        Ok(())
    });
}

/// Programs with threads: those that share data without a lock are refused, the others are not.
#[test]
fn shared_data_needs_a_lock() {
    let check = |p: &Path| Command::new(env!("CARGO_BIN_EXE_firefly")).arg("check").arg(p).output().unwrap();
    each_program("tests/races/wrong", 25, |p| {
        let e = text(&check(p).stderr);
        if e.contains("error[E0050]") { Ok(()) } else { Err(format!("should be refused, got: {e}")) }
    });
    each_program("tests/races/right", 10, |p| {
        let out = check(p);
        if out.status.success() && out.stderr.is_empty() { Ok(()) } else { Err(format!("is right, but: {}", text(&out.stderr))) }
    });
    // code that never runs, such as a server nobody starts, is no error in 2.x, but `check` tells
    each_program("tests/races/idle", 4, |p| {
        let src = fs::read_to_string(p).unwrap();
        let want = src.lines().next().unwrap().trim_start_matches("// expect:").trim();
        let out = check(p);
        let e = text(&out.stderr);
        if out.status.success() && e.contains("warning[E0050]") && e.contains(want) { Ok(()) } else { Err(format!("should be a warning with '{want}', got: {e}")) }
    });
}

/// Generic functions that nothing calls: what is wrong with them for every type is a warning.
#[test]
fn uncalled_generics_are_looked_at() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let check = |name: &str| Command::new(env!("CARGO_BIN_EXE_firefly")).arg("check").arg(dir.join("tests/uncalled").join(name)).output().unwrap();
    let out = check("wrong.ffx");
    let (e, src) = (text(&out.stderr), fs::read_to_string(dir.join("tests/uncalled/wrong.ffx")).unwrap());
    let wants: Vec<&str> = src.lines().filter_map(|l| l.strip_prefix("// expect: ")).collect();
    assert!(out.status.success(), "a warning is no error: {e}");
    for want in &wants {
        assert!(e.contains(want), "expected '{want}', got:\n{e}");
    }
    assert_eq!(e.matches("warning").count(), wants.len(), "{e}");
    let out = check("right.ffx");
    assert!(out.status.success() && out.stderr.is_empty(), "nothing is wrong there, but: {}", text(&out.stderr));
    // and no false alarms in any program here
    each_program("tests/programs", 10, |p| {
        let out = Command::new(env!("CARGO_BIN_EXE_firefly")).arg("check").arg(p).output().unwrap();
        if text(&out.stderr).contains("which nothing calls yet") { Err(text(&out.stderr)) } else { Ok(()) }
    });
}

#[test]
fn compiled_executables_match_expected_output() {
    let tmp = std::env::temp_dir().join(format!("firefly-aot-test-{}", std::process::id()));
    fs::create_dir_all(&tmp).unwrap();
    each_program("tests/programs", 8, |p| {
        let exe = tmp.join(p.file_stem().unwrap());
        let b = Command::new(env!("CARGO_BIN_EXE_firefly")).arg("build").arg(p).arg("-o").arg(&exe).output().unwrap();
        if !b.status.success() {
            let e = text(&b.stderr) + &text(&b.stdout);
            return Err(format!("build failed: {}", e.chars().take(3000).collect::<String>()));
        }
        let out = Command::new(&exe).output().map_err(|e| format!("cannot run: {e}"))?;
        if !out.status.success() {
            return Err(format!("ended with {}: {}", out.status, text(&out.stderr)));
        }
        same("output of the executable", &out.stdout, &fs::read_to_string(p.with_extension("expected")).unwrap())
    });
    let _ = fs::remove_dir_all(&tmp);
}

/// Stack traces from native executables (both backends) match the JIT's, and `--no-trace` drops them.
#[test]
fn stack_traces_in_executables() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/errors");
    let tmp = std::env::temp_dir().join(format!("firefly-trace-test-{}", std::process::id()));
    fs::create_dir_all(&tmp).unwrap();
    let mut bad: Vec<String> = Vec::new();
    for name in ["rt_trace", "rt_trace_exception", "rt_trace_module", "rt_stack_overflow"] {
        let src = dir.join(format!("{name}.ffx"));
        let source = fs::read_to_string(&src).unwrap();
        let wants: Vec<&str> = source.lines().take_while(|l| l.starts_with("// expect:")).map(|l| l.trim_start_matches("// expect:").trim()).collect();
        for (backend, extra) in [("c", None), ("c", Some("parts")), ("cranelift", None), ("c", Some("--no-trace"))] {
            let exe = tmp.join(format!("{name}_{backend}{}", extra.unwrap_or_default()));
            let mut cmd = Command::new(env!("CARGO_BIN_EXE_firefly"));
            cmd.arg("build").arg(&src).arg("-o").arg(&exe).arg("--backend").arg(backend);
            // (large programs are compiled in parts, see src/cparts.rs)
            let in_parts = extra == Some("parts");
            let extra = extra.filter(|_| !in_parts);
            if in_parts {
                cmd.env("FIREFLY_C_PART_SIZE", "2000");
            }
            if let Some(x) = extra {
                cmd.arg(x);
            }
            let b = cmd.output().unwrap();
            if !b.status.success() {
                bad.push(format!("{name} ({backend}): build failed: {}{}", text(&b.stderr), text(&b.stdout)));
                continue;
            }
            let out = Command::new(&exe).output().unwrap();
            let stderr = String::from_utf8_lossy(&out.stderr);
            if out.status.code() != Some(1) {
                bad.push(format!("{name} ({backend}): ended with {}: {stderr}", out.status));
                continue;
            }
            for w in &wants {
                let hidden = extra.is_some() && w.starts_with("at ");
                if stderr.contains(w) == hidden {
                    let (flag, what) = if hidden { (", --no-trace", "unexpected") } else { ("", "expected") };
                    bad.push(format!("{name} ({backend}{flag}): {what} '{w}' in:\n{stderr}"));
                }
            }
        }
    }
    let _ = fs::remove_dir_all(&tmp);
    assert!(bad.is_empty(), "{}", bad.join("\n"));
}

/// `firefly debug --batch` stops at a Firefly line in gdb, shows locals by name and Firefly frames.
#[test]
fn debugger_maps_to_firefly_sources() {
    if cfg!(windows) {
        return; // gdb does not read the debug information of Visual C++ programs
    }
    let have_gdb = Command::new("gdb").arg("--version").output().map(|o| o.status.success()).unwrap_or(false);
    if !have_gdb {
        eprintln!("gdb not installed: skipped");
        return;
    }
    let tmp = std::env::temp_dir().join(format!("firefly-debug-test-{}.ffx", std::process::id()));
    fs::write(&tmp, "int fib(int n) {\n    if n < 2 { return n }\n    int a = fib(n - 1)\n    int b = fib(n - 2)\n    return a + b\n}\nprint(fib(5))\n").unwrap();
    let file = tmp.file_name().unwrap().to_string_lossy().into_owned();
    let out = Command::new(env!("CARGO_BIN_EXE_firefly")).arg("debug").arg(&tmp).arg("--break").arg(format!("{file}:5")).arg("--batch").output().unwrap();
    let _ = fs::remove_file(&tmp);
    let text = String::from_utf8_lossy(&out.stdout).to_string() + &String::from_utf8_lossy(&out.stderr);
    assert!(text.contains(&format!("fn_fib (n=2) at {}", tmp.display())), "breakpoint not hit at a Firefly line:\n{text}");
    assert!(text.contains(&format!("{file}:5")) && text.contains("a = 1") && text.contains("b = 0"), "locals/lines missing:\n{text}");
    assert!(text.contains("in firefly_user_main () at"), "backtrace lacks Firefly frames:\n{text}");
}

/// Every ```firefly block of the language definition runs, and prints what it says after
/// `// prints:`.
#[test]
fn examples_of_the_documentation() {
    let docs = Path::new(env!("CARGO_MANIFEST_DIR")).join("docs");
    let tmp = std::env::temp_dir().join(format!("firefly-doc-test-{}", std::process::id()));
    fs::create_dir_all(&tmp).unwrap();
    let mut jobs = Vec::new();
    let readme = Path::new(env!("CARGO_MANIFEST_DIR")).join("README.md");
    for path in fs::read_dir(docs).unwrap().map(|e| e.unwrap().path()).chain([readme]) {
        let name = path.file_name().unwrap().to_string_lossy().into_owned();
        if !name.ends_with(".md") {
            continue;
        }
        let doc = fs::read_to_string(&path).unwrap().replace("\r\n", "\n");
        for block in doc.split("\n```firefly\n").skip(1) {
            let code = &block[..block.find("\n```").expect("closed code block")];
            let Some((_, want)) = code.split_once("// prints:\n") else {
                // the definition of the language shows nothing that isn't tried
                assert!(name != "language.md", "an example without `// prints:`:\n{code}");
                continue;
            };
            let want: String = want.lines().map(|l| l.trim_start_matches("//").strip_prefix(' ').unwrap_or("").to_string() + "\n").collect();
            let file = tmp.join(format!("{}{}.ffx", name.trim_end_matches(".md").replace('-', "_"), jobs.len()));
            fs::write(&file, code).unwrap();
            jobs.push((name.clone(), file, code.to_string(), want));
        }
    }
    let next = std::sync::atomic::AtomicUsize::new(0);
    std::thread::scope(|s| {
        for _ in 0..4 {
            s.spawn(|| {
                while let Some((name, file, code, want)) = jobs.get(next.fetch_add(1, std::sync::atomic::Ordering::SeqCst)) {
                    let out = firefly(file);
                    assert!(out.status.success(), "{name}:\n{code}\nfailed: {}", String::from_utf8_lossy(&out.stderr));
                    assert_eq!(String::from_utf8_lossy(&out.stdout), *want, "{name}: output of:\n{code}");
                }
            });
        }
    });
    let n = jobs.len();
    let _ = fs::remove_dir_all(&tmp);
    assert!(n >= 40, "expected at least 40 examples, found {n}");
}
