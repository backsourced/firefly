//! Projects: `firefly.toml`, where dependencies are found (packages.rs fetches them), templates
//! for new projects.

use crate::driver;
use std::path::{Path, PathBuf};

#[derive(Default, Clone, Debug)]
pub struct Manifest {
    pub name: String,
    pub version: String,
    pub main: String,
    pub description: String,
    pub license: String,
    pub repository: String,
    /// the oldest Firefly it works with
    pub firefly: String,
    /// (name, spec) where spec is a version requirement (`^1.2`), a relative path or
    /// `git:<url>#<rev>`
    pub deps: Vec<(String, String)>,
    /// the same, for tests and benchmarks only
    pub dev_deps: Vec<(String, String)>,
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
        let (k, v) = (k.trim().to_string(), v.trim().trim_matches(['"', '\'']).to_string());
        match (section.as_str(), k.as_str()) {
            ("package", "name") => m.name = v,
            ("package", "version") => m.version = v,
            ("package", "main") => m.main = v,
            ("package", "description") => m.description = v,
            ("package", "license" | "licence") => m.license = v,
            ("package", "repository") => m.repository = v,
            ("package", "firefly") => m.firefly = v,
            ("dependencies" | "dev-dependencies", _) => {
                check_dep_name(&k).map_err(|e| format!("firefly.toml line {}: {e}", n + 1))?;
                if section == "dependencies" { &mut m.deps } else { &mut m.dev_deps }.push((k, v))
            }
            _ => {}
        }
    }
    if m.name.is_empty() {
        return Err("firefly.toml: [package] needs a name".into());
    }
    Ok(m)
}

/// Can this be the name of a dependency? It becomes the name of a folder in `.firefly/deps`, and
/// a package chooses the names of what it needs itself: `../../notes` would be a folder of yours.
pub fn check_dep_name(n: &str) -> Result<(), String> {
    let good = n.len() <= 64 && n.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_') && n.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-');
    if good {
        return Ok(());
    }
    Err(format!("{n:?} can't be the name of a dependency: letters, digits, `_` and `-`, starting with a letter"))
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

/// Is this a dependency on another folder, rather than on something `firefly install` fetches?
pub fn is_path(spec: &str) -> bool {
    !spec.starts_with("git:") && crate::semver::Req::parse(spec).is_none()
}

/// Where the dependency `name` of the project or package in `of` is. What was fetched for the
/// project in `root` is all in one folder, also what its packages need.
pub fn dep_dir(root: &Path, of: &Path, name: &str, spec: &str) -> PathBuf {
    if is_path(spec) {
        of.join(spec)
    } else {
        root.join(".firefly").join("deps").join(name)
    }
}

/// Every package the project in `root` uses, directly or through another one: name and folder.
/// The project's own choice of a name comes before that of its packages.
pub fn reachable(root: &Path, m: &Manifest) -> Vec<(String, PathBuf)> {
    let mut v: Vec<(String, PathBuf)> = Vec::new();
    let mut queue: Vec<(PathBuf, Vec<(String, String)>)> = vec![(root.to_path_buf(), m.deps.iter().chain(&m.dev_deps).cloned().collect())];
    let mut next = 0;
    while next < queue.len() {
        let (of, deps) = queue[next].clone();
        next += 1;
        for (name, spec) in deps {
            if v.iter().any(|x| x.0 == name) {
                continue;
            }
            let d = dep_dir(root, &of, &name, &spec);
            if let Some(m) = std::fs::read_to_string(d.join("firefly.toml")).ok().and_then(|t| parse_manifest(&t).ok()) {
                queue.push((d.clone(), m.deps));
            }
            v.push((name, d));
        }
    }
    v
}

/// Extra directories searched for `import "name"` after the importing file's own directory.
pub fn search_dirs(path: &Path) -> Vec<PathBuf> {
    let mut v = Vec::new();
    if let Some((root, m)) = find_project(path) {
        v.push(root.join("src"));
        v.push(root.clone());
        for (_, d) in reachable(&root, &m) {
            v.push(d.join("src"));
            v.push(d);
        }
    }
    if let Ok(h) = std::env::var("FIREFLY_HOME") {
        v.push(Path::new(&h).join("lib"));
    }
    v
}

/// Dependencies importable by name (`import mathx`), as (name, directory). `search`: what
/// `search_dirs` returned, so the project comes first.
pub fn packages_in(search: &[PathBuf]) -> Vec<(String, String)> {
    let Some((root, m)) = search.iter().find_map(|s| {
        let text = std::fs::read_to_string(s.join("firefly.toml")).ok()?;
        Some((s, parse_manifest(&text).ok()?))
    }) else {
        return vec![];
    };
    reachable(root, &m).into_iter().filter_map(|(n, d)| Some((n, driver::display_path(&d.canonicalize().ok()?)))).collect()
}

pub fn project_main(dir: &Path) -> Result<PathBuf, String> {
    let (root, m) = find_project(dir).ok_or("no firefly.toml found here; pass a file, or create a project with `firefly new <name>`")?;
    Ok(root.join(m.main))
}

const TEST_TEMPLATE: &str = r#"import lib.{greet}

test "greets by name" {
    assert(greet("Firefly") == "Hello, Firefly!")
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
    w("firefly.toml", format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nmain = \"src/main.ffx\"\n\n[dependencies]\n# `firefly add NAME` puts packages here\n"))?;
    w("src/main.ffx", "import lib\n\nprint(lib.greet(\"world\"))\n".to_string())?;
    w("src/lib.ffx", LIB_TEMPLATE.to_string())?;
    w("tests/basic.ffx", TEST_TEMPLATE.to_string())?;
    w(".gitignore", ".firefly/\nbuild/\n".to_string())?;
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
    State<List<Todo>> items = state(List<Todo>())
    State<string> draft = state("")

    void add_item() {
        if draft.peek().trim() == "" { return }
        List<Todo> l = items.peek()
        l.push(Todo(draft.peek().trim()))
        items.set(l)
        draft.set("")
    }

    View render() {
        List<View> rows = List<View>()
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

run_app(App(), title: "{{TITLE}}", width: 480, height: 560)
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
            coin = Vec2(40.0 + random_float() * 880.0, 40.0 + random_float() * 460.0)
        }
    }

    void draw(Renderer r) {
        r.clear(Color.hex(0x1E2233))
        r.circle(coin, 12.0, Color.hex(0xFFCC33))
        r.rect(pos - Vec2(16.0, 16.0), Vec2(32.0, 32.0), Color.hex(0x55AAFF))
        r.text("Score {score}   (WASD / arrows)", Vec2(16.0, 12.0), 20.0, Color.white())
    }
}

run_game(MyGame())
"#;
