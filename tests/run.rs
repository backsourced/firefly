use std::fs;
use std::path::Path;
use std::process::Command;

fn firefly(file: &Path) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_firefly")).arg("run").arg(file).output().unwrap()
}

#[test]
fn programs_match_expected_output() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/programs");
    let mut n = 0;
    for entry in fs::read_dir(&dir).unwrap() {
        let p = entry.unwrap().path();
        if p.extension().map_or(false, |e| e == "ffx") {
            let expected = fs::read_to_string(p.with_extension("expected")).unwrap();
            let out = firefly(&p);
            let stdout = String::from_utf8_lossy(&out.stdout);
            assert!(out.status.success(), "{} failed: {}", p.display(), String::from_utf8_lossy(&out.stderr));
            assert_eq!(stdout.trim_end(), expected.trim_end(), "output mismatch in {}", p.display());
            n += 1;
        }
    }
    assert!(n >= 3, "expected at least 3 program tests, found {n}");
}

#[test]
fn errors_are_reported() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/errors");
    let mut n = 0;
    for entry in fs::read_dir(&dir).unwrap() {
        let p = entry.unwrap().path();
        if p.extension().map_or(false, |e| e == "ffx") {
            let src = fs::read_to_string(&p).unwrap();
            // one or more leading `// expect: <substring>` lines (several errors in one file)
            let wants: Vec<String> = src.lines().take_while(|l| l.starts_with("// expect:")).map(|l| l.trim_start_matches("// expect:").trim().to_string()).collect();
            let out = firefly(&p);
            let stderr = String::from_utf8_lossy(&out.stderr);
            assert!(!out.status.success(), "{} should fail", p.display());
            assert_eq!(out.status.code(), Some(1), "{} should exit with status 1", p.display());
            for want in &wants {
                assert!(stderr.contains(want.as_str()), "{}: expected '{want}' in stderr, got:\n{stderr}", p.display());
            }
            n += 1;
        }
    }
    assert!(n >= 10, "expected at least 10 error tests, found {n}");
}

#[test]
fn compiled_executables_match_expected_output() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/programs");
    let tmp = std::env::temp_dir().join(format!("firefly-aot-test-{}", std::process::id()));
    fs::create_dir_all(&tmp).unwrap();
    let mut n = 0;
    for entry in fs::read_dir(&dir).unwrap() {
        let p = entry.unwrap().path();
        if p.extension().map_or(false, |e| e == "ffx") {
            let exe = tmp.join(p.file_stem().unwrap());
            let b = Command::new(env!("CARGO_BIN_EXE_firefly")).arg("build").arg(&p).arg("-o").arg(&exe).output().unwrap();
            assert!(b.status.success(), "build of {} failed: {}", p.display(), String::from_utf8_lossy(&b.stderr));
            let out = Command::new(&exe).output().unwrap();
            assert!(out.status.success(), "{} crashed", exe.display());
            let expected = fs::read_to_string(p.with_extension("expected")).unwrap();
            assert_eq!(String::from_utf8_lossy(&out.stdout).trim_end(), expected.trim_end(), "AOT output mismatch in {}", p.display());
            n += 1;
        }
    }
    let _ = fs::remove_dir_all(&tmp);
    assert!(n >= 8, "expected at least 8 programs, found {n}");
}

/// Stack traces from native executables (both backends) match the JIT's, and `--no-trace` drops them.
#[test]
fn stack_traces_in_executables() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/errors");
    let tmp = std::env::temp_dir().join(format!("firefly-trace-test-{}", std::process::id()));
    fs::create_dir_all(&tmp).unwrap();
    for name in ["rt_trace", "rt_trace_exception", "rt_trace_module", "rt_stack_overflow"] {
        let src = dir.join(format!("{name}.ffx"));
        let text = fs::read_to_string(&src).unwrap();
        let wants: Vec<&str> = text.lines().take_while(|l| l.starts_with("// expect:")).map(|l| l.trim_start_matches("// expect:").trim()).collect();
        for (backend, extra) in [("c", None), ("cranelift", None), ("c", Some("--no-trace"))] {
            let exe = tmp.join(format!("{name}_{backend}{}", if extra.is_some() { "_nt" } else { "" }));
            let mut cmd = Command::new(env!("CARGO_BIN_EXE_firefly"));
            cmd.arg("build").arg(&src).arg("-o").arg(&exe).arg("--backend").arg(backend);
            if let Some(x) = extra {
                cmd.arg(x);
            }
            let b = cmd.output().unwrap();
            assert!(b.status.success(), "build failed: {}", String::from_utf8_lossy(&b.stderr));
            let out = Command::new(&exe).output().unwrap();
            let stderr = String::from_utf8_lossy(&out.stderr);
            assert_eq!(out.status.code(), Some(1));
            for w in &wants {
                if extra.is_some() && w.starts_with("at ") {
                    assert!(!stderr.contains(w), "{name} ({backend}, --no-trace): unexpected '{w}' in:\n{stderr}");
                } else {
                    assert!(stderr.contains(w), "{name} ({backend}): expected '{w}' in:\n{stderr}");
                }
            }
        }
    }
    let _ = fs::remove_dir_all(&tmp);
}

/// `firefly debug --batch` stops at a Firefly line in gdb, shows locals by name and Firefly frames.
#[test]
fn debugger_maps_to_firefly_sources() {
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
fn language_definition_examples() {
    let doc = fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("docs/language.md")).unwrap();
    let tmp = std::env::temp_dir().join(format!("firefly-doc-test-{}", std::process::id()));
    fs::create_dir_all(&tmp).unwrap();
    let mut n = 0;
    for block in doc.split("\n```firefly\n").skip(1) {
        let code = &block[..block.find("\n```").expect("closed code block")];
        let (_, want) = code.split_once("// prints:\n").unwrap_or_else(|| panic!("an example without `// prints:`:\n{code}"));
        let want: String = want.lines().map(|l| l.trim_start_matches("//").strip_prefix(' ').unwrap_or("").to_string() + "\n").collect();
        let file = tmp.join(format!("example{n}.ffx"));
        fs::write(&file, code).unwrap();
        let out = firefly(&file);
        assert!(out.status.success(), "{code}\nfailed: {}", String::from_utf8_lossy(&out.stderr));
        assert_eq!(String::from_utf8_lossy(&out.stdout), want, "output of:\n{code}");
        n += 1;
    }
    let _ = fs::remove_dir_all(&tmp);
    assert!(n >= 10, "expected at least 10 examples, found {n}");
}
