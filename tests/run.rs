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
        if p.extension().map_or(false, |e| e == "firefly") {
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
        if p.extension().map_or(false, |e| e == "firefly") {
            let src = fs::read_to_string(&p).unwrap();
            let want = src.lines().next().unwrap().trim_start_matches("// expect:").trim().to_string();
            let out = firefly(&p);
            let stderr = String::from_utf8_lossy(&out.stderr);
            assert!(!out.status.success(), "{} should fail", p.display());
            assert!(stderr.contains(&want), "{}: expected '{want}' in stderr, got:\n{stderr}", p.display());
            n += 1;
        }
    }
    assert!(n >= 10, "expected at least 10 error tests, found {n}");
}
