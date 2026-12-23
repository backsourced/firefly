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

/// Strip a `# comment`: a `#` outside quotes that starts the line or follows whitespace
/// (so `git:url#v1.0` keeps its revision).
pub fn strip_comment(line: &str) -> &str {
    let b = line.as_bytes();
    let mut q = false;
    for i in 0..b.len() {
        match b[i] {
            b'"' => q = !q,
            b'#' if !q && (i == 0 || b[i - 1].is_ascii_whitespace()) => return &line[..i],
            _ => {}
        }
    }
    line
}

pub fn parse_manifest(text: &str) -> Result<Manifest, String> {
    let mut m = Manifest { main: "src/main.ffx".into(), version: "0.1.0".into(), ..Default::default() };
    let mut section = String::new();
    for (n, raw) in text.lines().enumerate() {
        let line = strip_comment(raw).trim();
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
    let abs = driver::canonical(start).unwrap_or_else(|_| start.to_path_buf());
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

/// Dependencies importable by name (`import mathx`): for every project root among `search`
/// (the importing project and its dependencies), its `[dependencies]` as (name, directory).
pub fn packages_in(search: &[PathBuf]) -> Vec<(String, String)> {
    let mut v: Vec<(String, String)> = Vec::new();
    for s in search {
        let Ok(text) = std::fs::read_to_string(s.join("firefly.toml")) else { continue };
        let Ok(m) = parse_manifest(&text) else { continue };
        for (name, spec) in &m.deps {
            let d = dep_dir(s, name, spec);
            if v.iter().any(|x| &x.0 == name) {
                continue;
            }
            if let Ok(c) = d.canonicalize() {
                v.push((name.clone(), driver::display_path(&c)));
            }
        }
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

const TEST_TEMPLATE: &str = r#"import lib.{greet}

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
    w("firefly.toml", format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nmain = \"src/main.ffx\"\n\n[dependencies]\n# mylib = \"../mylib\"\n# other = \"git:https://example.com/other.git\"\n"))?;
    w("src/main.ffx", "import lib\n\nprint(lib.greet(\"world\"))\n".to_string())?;
    w("src/lib.ffx", LIB_TEMPLATE.to_string())?;
    w("tests/basic.ffx", TEST_TEMPLATE.to_string())?;
    w(".gitignore", ".firefly/\nbuild/\n".to_string())?;
    let _ = MAIN_TEMPLATE;
    Ok(())
}

/// `firefly new --app <name>`: a component UI app (desktop window, or a web page with
/// `firefly build --target wasm`).
pub fn scaffold_app(dir: &Path, name: &str) -> Result<(), String> {
    scaffold(dir, name)?;
    let title = name.replace('"', "");
    std::fs::write(dir.join("src/main.ffx"), APP_TEMPLATE.replace("{{TITLE}}", &title)).map_err(|e| e.to_string())
}

/// `firefly new --game <name>`: a 2D game on the GPU engine.
pub fn scaffold_game(dir: &Path, name: &str) -> Result<(), String> {
    scaffold(dir, name)?;
    let title = name.replace('"', "");
    std::fs::create_dir_all(dir.join("src/assets")).map_err(|e| e.to_string())?;
    std::fs::write(dir.join("src/main.ffx"), GAME_TEMPLATE.replace("{{TITLE}}", &title)).map_err(|e| e.to_string())
}

const APP_TEMPLATE: &str = r#"// A component UI app: `firefly run` opens a window; `firefly build --target wasm src/main.ffx`
// makes a web page from the same code. Guide: docs/ui.md
import lib

class Todo {
    string text
    bool done
    Todo(string text) {
        this.text = text
        this.done = false
    }
}

class App extends Component {
    State<List<Todo>> items = state(new List<Todo>())
    State<string> draft = state("")

    void add_item() {
        if draft.peek().trim() == "" { return }
        List<Todo> l = items.peek()
        l.push(new Todo(draft.peek().trim()))
        items.set(l)
        draft.set("")
    }

    View render() {
        List<View> rows = new List<View>()
        for i, t in items.get() {
            Todo item = t
            rows.push(row([
                button(if item.done { "Undo" } else { "Done" }, () -> { item.done = !item.done; items.set(items.peek()) }),
                text(if item.done { "✓ " + item.text } else { item.text }).grow()
            ]).gap(8).key(i))
        }
        return column([
            heading("{{TITLE}}", 1),
            text(lib.greet("world")),
            row([text_input(draft).placeholder("Something to do").grow(), primary_button("Add", () -> add_item())]).gap(8),
            column(rows).gap(6),
            caption("{items.get().len()} items")
        ]).gap(12).padding(24)
    }
}

run_app(new App(), title: "{{TITLE}}", width: 480, height: 560)
"#;

const GAME_TEMPLATE: &str = r#"// A 2D game on the GPU engine: `firefly run` plays it; `firefly build` makes an executable;
// `firefly build --target wasm src/main.ffx` makes a web page. Guide: docs/gfx.md, docs/games.md
class MyGame extends Game {
    Vec2 pos = Vec2(480.0, 270.0)
    Vec2 coin = Vec2(200.0, 150.0)
    int score = 0

    MyGame() {
        title = "{{TITLE}}"
        width = 960
        height = 540
    }

    void update(float dt) {
        pos = pos + keys.vector("A", "D", "W", "S") * (260.0 * dt)
        pos = Vec2(clamp(pos.x, 20.0, 940.0), clamp(pos.y, 20.0, 520.0))
        if (pos - coin).length() < 36.0 {
            score += 1
            coin = Vec2(40.0 + rand() * 880.0, 40.0 + rand() * 460.0)
        }
    }

    void draw(Renderer r) {
        r.clear(Color::hex(0x1E2233))
        r.circle(coin, 12.0, Color::hex(0xFFCC33))
        r.rect(pos - Vec2(16.0, 16.0), Vec2(32.0, 32.0), Color::hex(0x55AAFF))
        r.text("Score {score}   (WASD / arrows)", Vec2(16.0, 12.0), 20.0, Color::white())
    }
}

run_game(new MyGame())
"#;

/// `git:<url>` or `git:<url>#<rev>` (rev = tag, branch or commit).
fn git_spec(spec: &str) -> Option<(String, Option<String>)> {
    let rest = spec.strip_prefix("git:")?;
    match rest.rsplit_once('#') {
        Some((u, r)) if !r.is_empty() && !r.contains('/') => Some((u.to_string(), Some(r.to_string()))),
        _ => Some((rest.to_string(), None)),
    }
}

fn git(dir: Option<&Path>, args: &[&str]) -> Result<String, String> {
    let mut c = Command::new("git");
    if let Some(d) = dir {
        c.arg("-C").arg(d);
    }
    let out = c.args(args).stderr(Stdio::piped()).output().map_err(|e| format!("cannot run git: {e}"))?;
    if !out.status.success() {
        return Err(format!("git {} failed: {}", args.join(" "), String::from_utf8_lossy(&out.stderr).trim()));
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// `firefly.lock`: exact commits of git dependencies, so builds are reproducible.
pub fn read_lock(root: &Path) -> std::collections::BTreeMap<String, String> {
    let mut m = std::collections::BTreeMap::new();
    if let Ok(t) = std::fs::read_to_string(root.join("firefly.lock")) {
        for l in t.lines() {
            let l = l.split('#').next().unwrap_or("").trim();
            if let Some((k, v)) = l.split_once('=') {
                m.insert(k.trim().to_string(), v.trim().trim_matches('"').to_string());
            }
        }
    }
    m
}

fn write_lock(root: &Path, lock: &std::collections::BTreeMap<String, String>) -> Result<(), String> {
    let mut t = String::from("# firefly.lock: exact dependency versions (generated by `firefly install`; commit this file)\n");
    for (k, v) in lock {
        t.push_str(&format!("{k} = \"{v}\"\n"));
    }
    std::fs::write(root.join("firefly.lock"), t).map_err(|e| e.to_string())
}

/// Fetch dependencies. With `update`, move git dependencies to the newest commit of their
/// requested revision and rewrite the lock file; otherwise honour the lock file.
pub fn install(root: &Path, m: &Manifest) -> Result<(), String> {
    install_with(root, m, false, None)
}

pub fn install_with(root: &Path, m: &Manifest, update: bool, only: Option<&str>) -> Result<(), String> {
    let mut lock = read_lock(root);
    for (name, spec) in &m.deps {
        let d = dep_dir(root, name, spec);
        if let Some((url, rev)) = git_spec(spec) {
            let want_update = update && only.map(|o| o == name).unwrap_or(true);
            if !d.join(".git").exists() {
                println!("fetching {name} from {url}");
                std::fs::create_dir_all(d.parent().unwrap()).map_err(|e| e.to_string())?;
                let ds = d.to_string_lossy().into_owned();
                git(None, &["clone", "-q", &url, &ds])?;
            } else if want_update || !lock.contains_key(name) {
                println!("updating {name}");
                git(Some(&d), &["fetch", "-q", "--tags", "origin"])?;
            }
            // which commit?
            let target = match (lock.get(name), want_update) {
                (Some(c), false) => c.clone(),
                _ => {
                    let r = rev.clone().unwrap_or_else(|| "origin/HEAD".to_string());
                    let r2 = if git(Some(&d), &["rev-parse", "--verify", "-q", &format!("origin/{r}")]).is_ok() { format!("origin/{r}") } else { r };
                    git(Some(&d), &["rev-parse", &format!("{r2}^{{commit}}")])?
                }
            };
            git(Some(&d), &["checkout", "-q", "--detach", &target])?;
            println!("  {name} @ {}", &target[..target.len().min(12)]);
            lock.insert(name.clone(), target);
        } else if !d.is_dir() {
            return Err(format!("dependency '{name}': directory {} does not exist", d.display()));
        } else {
            println!("{name}: using {}", d.display());
        }
    }
    lock.retain(|k, _| m.deps.iter().any(|(n, s)| n == k && s.starts_with("git:")));
    write_lock(root, &lock)?;
    println!("{} dependenc{} ready", m.deps.len(), if m.deps.len() == 1 { "y" } else { "ies" });
    Ok(())
}

// ----------------------------------------------------------------- registry
// A registry is a git repository holding `index.txt` with one `name = git:<url>  # description`
// line per package. Set it with FIREFLY_REGISTRY=<git url or local path> or a `registry = "..."`
// line in ~/.firefly/config. `firefly add <name>` resolves names through it.

pub fn registry_url() -> Option<String> {
    if let Ok(r) = std::env::var("FIREFLY_REGISTRY") {
        return Some(r);
    }
    let home = std::env::var("FIREFLY_HOME").map(PathBuf::from).ok().or_else(|| std::env::var("HOME").ok().map(|h| Path::new(&h).join(".firefly")))?;
    let t = std::fs::read_to_string(home.join("config")).ok()?;
    t.lines().find_map(|l| l.trim().strip_prefix("registry").map(|r| r.trim().trim_start_matches('=').trim().trim_matches('"').to_string()))
}

fn registry_index() -> Result<Vec<(String, String, String)>, String> {
    let url = registry_url().ok_or("no package registry configured (set FIREFLY_REGISTRY or add `registry = \"<git url>\"` to ~/.firefly/config)")?;
    let cache = std::env::temp_dir().join("firefly-registry").join(url.replace(['/', ':', '\\'], "_"));
    if cache.join(".git").exists() {
        let _ = git(Some(&cache), &["pull", "-q", "--ff-only"]);
    } else {
        std::fs::create_dir_all(cache.parent().unwrap()).map_err(|e| e.to_string())?;
        git(None, &["clone", "-q", "--depth", "1", &url, &cache.to_string_lossy()])?;
    }
    let t = std::fs::read_to_string(cache.join("index.txt")).map_err(|_| "the registry has no index.txt".to_string())?;
    let mut v = Vec::new();
    for l in t.lines() {
        let body = strip_comment(l);
        let desc = l[body.len()..].trim_start_matches('#').trim().to_string();
        if let Some((k, s)) = body.split_once('=') {
            v.push((k.trim().to_string(), s.trim().trim_matches('"').to_string(), desc));
        }
    }
    Ok(v)
}

pub fn registry_lookup(name: &str) -> Result<String, String> {
    registry_index()?
        .into_iter()
        .find(|(n, _, _)| n == name)
        .map(|(_, s, _)| s)
        .ok_or_else(|| format!("package '{name}' is not in the registry"))
}

pub fn registry_search(term: &str) -> Result<(), String> {
    let t = term.to_lowercase();
    let mut found = 0;
    for (n, s, d) in registry_index()? {
        if n.to_lowercase().contains(&t) || d.to_lowercase().contains(&t) {
            println!("{n:20} {d}\n{:20} {s}", "");
            found += 1;
        }
    }
    if found == 0 {
        println!("no packages match '{term}'");
    }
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
    let mut cleanup: Vec<PathBuf> = Vec::new();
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
            let abs = driver::canonical(f).unwrap_or_else(|_| f.clone());
            // inside the project (so the runner sees its source directories and dependencies)
            let dir = match find_project(&abs) {
                Some((root, _)) => root.join(".firefly").join(format!("test-{}", std::process::id())),
                None => tmp.clone(),
            };
            let _ = std::fs::create_dir_all(&dir);
            if dir != tmp {
                cleanup.push(dir.clone());
            }
            for t in fns {
                let runner = dir.join(format!("{t}.ffx"));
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
    for d in cleanup {
        let _ = std::fs::remove_dir_all(d);
    }
    println!("\n{pass} passed, {fail} failed");
    fail == 0
}

pub fn discover_tests(root: &Path) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(root.join("tests"))
        .map(|rd| rd.filter_map(|e| e.ok()).map(|e| e.path()).filter(|p| p.extension().map(|x| x == "ffx").unwrap_or(false)).collect())
        .unwrap_or_default();
    v.sort();
    v
}
