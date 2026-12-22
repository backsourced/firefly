//! Golden-image tests for the GPU engine: renders tests/gfx/*.ffx offscreen
//! (FIREFLY_GFX_SNAPSHOT) and compares with the committed reference PNGs (made with Mesa's
//! software Vulkan, llvmpipe) with a tolerance. Skipped (with a message) when no Vulkan /
//! Metal / DX12 adapter is available. FIREFLY_GFX_BLESS=1 rewrites the references.
use std::path::Path;
use std::process::Command;

#[test]
fn gfx_snapshots_match_references() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/gfx");
    let tmp = std::env::temp_dir().join(format!("firefly-gfx-test-{}", std::process::id()));
    std::fs::create_dir_all(&tmp).unwrap();
    let bless = std::env::var_os("FIREFLY_GFX_BLESS").is_some();
    let mut n = 0;
    let mut entries: Vec<_> = std::fs::read_dir(&dir).unwrap().map(|e| e.unwrap().path()).filter(|p| p.extension().is_some_and(|e| e == "ffx")).collect();
    entries.sort();
    for p in entries {
        let name = p.file_stem().unwrap().to_string_lossy().into_owned();
        let out = tmp.join(format!("{name}.png"));
        let r = Command::new(env!("CARGO_BIN_EXE_firefly")).arg("run").arg(&p).env("FIREFLY_GFX_SNAPSHOT", &out).output().unwrap();
        let stderr = String::from_utf8_lossy(&r.stderr);
        if stderr.contains("no GPU adapter") {
            eprintln!("skipping gfx snapshot tests: {stderr}");
            return;
        }
        assert!(r.status.success(), "{name} failed: {stderr}");
        let reference = dir.join(format!("{name}.png"));
        if bless || !reference.exists() {
            std::fs::copy(&out, &reference).unwrap();
            eprintln!("wrote reference {}", reference.display());
            continue;
        }
        let cmp = tmp.join("compare.ffx");
        std::fs::write(&cmp, format!("print(image_diff({:?}, {:?}, 40))\n", out.display().to_string(), reference.display().to_string())).unwrap();
        let c = Command::new(env!("CARGO_BIN_EXE_firefly")).arg("run").arg(&cmp).output().unwrap();
        assert!(c.status.success(), "compare failed: {}", String::from_utf8_lossy(&c.stderr));
        let diff: f64 = String::from_utf8_lossy(&c.stdout).trim().parse().unwrap();
        assert!(diff < 0.01, "{name}: {:.2}% of pixels differ from {} (rendered: {})", diff * 100.0, reference.display(), out.display());
        n += 1;
    }
    let _ = std::fs::remove_dir_all(&tmp);
    eprintln!("{n} gfx snapshots compared");
}
