//! Projects: `firefly.toml`, dependencies, scaffolding and the test runner.

use crate::driver;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

#[derive(Default, Clone, Debug)]
pub struct Manifest {
    pub name: String,
    pub version: String,
    pub main: String,
    /// (name, spec) where spec is a relative path or `git:<url>`
    pub deps: Vec<(String, String)>,
}

pub fn parse_manifest(text: &str) -> Result<Manifest, String> {
    let mut m = Manifest { main: "src/main.firefly".into(), version: "0.1.0".into(), ..Default::default() };
    let mut section = String::new();
    for (n, raw) in text.lines().enumerate() {
        let line = raw.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            section = line[1..line.len() - 1].trim().to_string();
            continue;
        }
        let Some((k, v)) = line.split_once('=') else {
            return Err(format!("firefly.toml line {}: expected `key = \"value\"`", n + 1));
        };
        let (k, v) = (k.trim().to_string(), v.trim().trim_matches('"').to_string());
        match (section.as_str(), k.as_str()) {
            ("package", "name") => m.name = v,
            ("package", "version") => m.version = v,
            ("package", "main") => m.main = v,
            ("dependencies", _) => m.deps.push((k, v)),
            _ => {}
        }
    }
    if m.name.is_empty() {
        return Err("firefly.toml: [package] needs a name".into());
    }
    Ok(m)
}

/// Walk up from `start` looking for `firefly.toml`.
pub fn find_project(start: &Path) -> Option<(PathBuf, Manifest)> {
    let abs = start.canonicalize().unwrap_or_else(|_| start.to_path_buf());
    let mut dir: Option<&Path> = if abs.is_dir() { Some(&abs) } else { abs.parent() };
    while let Some(d) = dir {
        let f = d.join("firefly.toml");
        if f.is_file() {
            let text = std::fs::read_to_string(&f).ok()?;
            return parse_manifest(&text).ok().map(|m| (d.to_path_buf(), m));
        }
        dir = d.parent();
    }
    None
}

pub fn dep_dir(root: &Path, name: &str, spec: &str) -> PathBuf {
    if spec.starts_with("git:") {
        root.join(".firefly").join("deps").join(name)
    } else {
        root.join(spec)
    }
}

/// Extra directories searched for `import "name"` after the importing file's own directory.
pub fn search_dirs(path: &Path) -> Vec<PathBuf> {
    let mut v = Vec::new();
    if let Some((root, m)) = find_project(path) {
        v.push(root.join("src"));
        v.push(root.clone());
        for (name, spec) in &m.deps {
            let d = dep_dir(&root, name, spec);
            v.push(d.join("src"));
            v.push(d);
        }
    }
    if let Ok(h) = std::env::var("FIREFLY_HOME") {
        v.push(Path::new(&h).join("lib"));
    }
    v
}

pub fn project_main(dir: &Path) -> Result<PathBuf, String> {
    let (root, m) = find_project(dir).ok_or("no firefly.toml found here; pass a file, or create a project with `firefly new <name>`")?;
    Ok(root.join(m.main))
}

const MAIN_TEMPLATE: &str = r#"// {name}: edit me, then run `firefly run`
string greet(string who) {
    return "Hello, {who}!"
}

print(greet("world"))
"#;

const TEST_TEMPLATE: &str = r#"import "../src/lib"

void test_greet() {
    assert(greet("Firefly") == "Hello, Firefly!", "greeting text")
}

void test_math() {
    assert_eq(2 + 2, 4)
}
"#;

const LIB_TEMPLATE: &str = r#"/// Builds a greeting.
string greet(string who) {
    return "Hello, {who}!"
}
"#;

pub fn scaffold(dir: &Path, name: &str) -> Result<(), String> {
    if dir.join("firefly.toml").exists() {
        return Err(format!("{} already contains a firefly.toml", dir.display()));
    }
    for sub in ["src", "tests"] {
        std::fs::create_dir_all(dir.join(sub)).map_err(|e| e.to_string())?;
    }
    let w = |p: &str, c: String| std::fs::write(dir.join(p), c).map_err(|e| e.to_string());
    w("firefly.toml", format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nmain = \"src/main.firefly\"\n\n[dependencies]\n# mylib = \"../mylib\"\n# other = \"git:https://example.com/other.git\"\n"))?;
    w("src/main.firefly", "import \"lib\"\n\nprint(greet(\"world\"))\n".to_string())?;
    w("src/lib.firefly", LIB_TEMPLATE.to_string())?;
    w("tests/basic.firefly", TEST_TEMPLATE.to_string())?;
    w(".gitignore", ".firefly/\nbuild/\n".to_string())?;
    let _ = MAIN_TEMPLATE;
    Ok(())
}

pub fn install(root: &Path, m: &Manifest) -> Result<(), String> {
    for (name, spec) in &m.deps {
        let d = dep_dir(root, name, spec);
        if let Some(url) = spec.strip_prefix("git:") {
            if d.join(".git").exists() {
                println!("updating {name}");
                let st = Command::new("git").args(["-C"]).arg(&d).args(["pull", "--ff-only", "-q"]).status().map_err(|e| format!("git: {e}"))?;
                if !st.success() {
                    return Err(format!("could not update {name}"));
                }
            } else {
                println!("fetching {name} from {url}");
                std::fs::create_dir_all(d.parent().unwrap()).map_err(|e| e.to_string())?;
                let st = Command::new("git").args(["clone", "--depth", "1", "-q", url]).arg(&d).status().map_err(|e| format!("git: {e}"))?;
                if !st.success() {
                    return Err(format!("could not clone {url}"));
                }
            }
        } else if !d.is_dir() {
            return Err(format!("dependency '{name}': directory {} does not exist", d.display()));
        } else {
            println!("{name}: using {}", d.display());
        }
    }
    println!("{} dependenc{} ready", m.deps.len(), if m.deps.len() == 1 { "y" } else { "ies" });
    Ok(())
}

pub fn add_dep(root: &Path, name: &str, spec: &str) -> Result<(), String> {
    let f = root.join("firefly.toml");
    let mut t = std::fs::read_to_string(&f).map_err(|e| e.to_string())?;
    if !t.contains("[dependencies]") {
        t.push_str("\n[dependencies]\n");
    }
    if !t.ends_with('\n') {
        t.push('\n');
    }
    t.push_str(&format!("{name} = \"{spec}\"\n"));
    std::fs::write(&f, t).map_err(|e| e.to_string())
}

// ----------------------------------------------------------------- tests

fn test_fns(src: &str) -> Vec<String> {
    let mut v = Vec::new();
    for l in src.lines() {
        let l = l.trim_start();
        if let Some(rest) = l.strip_prefix("void test_") {
            if let Some(end) = rest.find('(') {
                v.push(format!("test_{}", &rest[..end]));
            }
        }
    }
    v
}

struct Outcome {
    ok: bool,
    detail: String,
}

fn run_child(file: &Path) -> Result<(i32, String, String), String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let out = Command::new(exe).arg("run").arg(file).stdin(Stdio::null()).output().map_err(|e| e.to_string())?;
    Ok((out.status.code().unwrap_or(-1), String::from_utf8_lossy(&out.stdout).into_owned(), String::from_utf8_lossy(&out.stderr).into_owned()))
}

/// Run test files; returns true if everything passed.
pub fn run_tests(files: &[PathBuf]) -> bool {
    let (mut pass, mut fail) = (0, 0);
    let tmp = std::env::temp_dir().join(format!("firefly-test-{}", std::process::id()));
    let _ = std::fs::create_dir_all(&tmp);
    for f in files {
        let src = std::fs::read_to_string(f).unwrap_or_default();
        let fns = test_fns(&src);
        let mut results: Vec<(String, Outcome)> = Vec::new();
        if fns.is_empty() {
            let r = match run_child(f) {
                Ok((code, out, err)) => {
                    let exp = f.with_extension("expected");
                    if code != 0 {
                        Outcome { ok: false, detail: err.trim().to_string() }
                    } else if exp.is_file() && std::fs::read_to_string(&exp).unwrap_or_default() != out {
                        Outcome { ok: false, detail: "output differs from the .expected file".into() }
                    } else {
                        Outcome { ok: true, detail: String::new() }
                    }
                }
                Err(e) => Outcome { ok: false, detail: e },
            };
            results.push((f.display().to_string(), r));
        } else {
            let abs = f.canonicalize().unwrap_or_else(|_| f.clone());
            for t in fns {
                let runner = tmp.join(format!("{t}.firefly"));
                let _ = std::fs::write(&runner, format!("import \"{}\"\n{t}()\n", driver::display_path(&abs)));
                let r = match run_child(&runner) {
                    Ok((0, _, _)) => Outcome { ok: true, detail: String::new() },
                    Ok((_, _, err)) => Outcome { ok: false, detail: err.trim().to_string() },
                    Err(e) => Outcome { ok: false, detail: e },
                };
                results.push((format!("{}::{t}", f.display()), r));
            }
        }
        for (name, r) in results {
            if r.ok {
                pass += 1;
                println!("  ok    {name}");
            } else {
                fail += 1;
                println!("  FAIL  {name}");
                for l in r.detail.lines().take(8) {
                    println!("        {l}");
                }
            }
        }
    }
    let _ = std::fs::remove_dir_all(&tmp);
    println!("\n{pass} passed, {fail} failed");
    fail == 0
}

pub fn discover_tests(root: &Path) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(root.join("tests"))
        .map(|rd| rd.filter_map(|e| e.ok()).map(|e| e.path()).filter(|p| p.extension().map(|x| x == "firefly").unwrap_or(false)).collect())
        .unwrap_or_default();
    v.sort();
    v
}
