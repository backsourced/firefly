//! Full-stack web projects: `firefly new --web`, `firefly dev` and `firefly build` for a
//! project whose `firefly.toml` has a `[web]` section:
//!
//! ```toml
//! [web]
//! client = "client/main.ffx"   # built to WebAssembly into <public>/app.{wasm,js}; optional
//! server = "server/main.ffx"   # run with the JIT by `dev`, built natively by `build`
//! public = "public"                # static files served by the server (index.html loads app.js)
//! port = 8080                      # passed to the server as the PORT environment variable
//! ```
//!
//! Code in `shared/` is imported by both sides (`import shared.model.*`): the project root is
//! on the import path.

use crate::{driver, project, wasm};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::time::{Duration, SystemTime};

#[derive(Clone, Debug)]
pub struct WebConfig {
    pub root: PathBuf,
    pub name: String,
    pub client: PathBuf,
    pub server: PathBuf,
    pub public: PathBuf,
    pub port: u16,
}

/// The `[web]` section of the project containing `start`, if it has one.
pub fn find(start: &Path) -> Option<WebConfig> {
    let (root, m) = project::find_project(start)?;
    let text = std::fs::read_to_string(root.join("firefly.toml")).ok()?;
    let mut section = String::new();
    let (mut client, mut server, mut public, mut port, mut any) = ("client/main.ffx".to_string(), "server/main.ffx".to_string(), "public".to_string(), 8080u16, false);
    for raw in text.lines() {
        let line = project::strip_comment(raw).trim();
        if line.starts_with('[') && line.ends_with(']') {
            section = line[1..line.len() - 1].trim().to_string();
            any |= section == "web";
            continue;
        }
        if section != "web" {
            continue;
        }
        if let Some((k, v)) = line.split_once('=') {
            let v = v.trim().trim_matches('"').to_string();
            match k.trim() {
                "client" => client = v,
                "server" => server = v,
                "public" => public = v,
                "port" => port = v.parse().unwrap_or(8080),
                _ => {}
            }
        }
    }
    if !any {
        return None;
    }
    Some(WebConfig { client: root.join(client), server: root.join(server), public: root.join(public), root, name: m.name, port })
}

// ------------------------------------------------------------------ build steps

/// Build the client to `<public>/app.wasm` + `app.js` (the generated `app.html` is removed:
/// the project's own index.html loads the module).
pub fn build_client(cfg: &WebConfig) -> Result<Vec<String>, String> {
    let src = std::fs::read_to_string(&cfg.client).map_err(|e| format!("cannot read {}: {e}", cfg.client.display()))?;
    let prog = driver::compile_file(&cfg.client)?;
    let opts = wasm::WasmOpts { exports: vec![], keep_c: false };
    let files = wasm::build(&prog, &src, &cfg.public.join("app"), &opts)?;
    for f in files {
        if f.extension().map(|e| e == "html").unwrap_or(false) {
            let _ = std::fs::remove_file(f);
        }
    }
    Ok(prog.dbg.files.clone())
}

fn copy_dir(from: &Path, to: &Path) -> Result<(), String> {
    std::fs::create_dir_all(to).map_err(|e| e.to_string())?;
    for e in std::fs::read_dir(from).map_err(|e| e.to_string())? {
        let e = e.map_err(|e| e.to_string())?;
        let p = e.path();
        if p.is_dir() {
            copy_dir(&p, &to.join(e.file_name()))?;
        } else {
            std::fs::copy(&p, to.join(e.file_name())).map_err(|e| e.to_string())?;
        }
    }
    Ok(())
}

/// `firefly build` in a web project: `<out>/<name>` (native server) + `<out>/public/`.
pub fn build(cfg: &WebConfig, out: Option<PathBuf>) -> Result<PathBuf, String> {
    let out = out.unwrap_or_else(|| cfg.root.join("dist"));
    if cfg.client.is_file() {
        println!("building client  {} -> {}/app.wasm", rel(cfg, &cfg.client), rel(cfg, &cfg.public));
        build_client(cfg)?;
    }
    let exe = driver::exe_path(out.join(&cfg.name));
    println!("building server  {} -> {}", rel(cfg, &cfg.server), exe.display());
    std::fs::create_dir_all(&out).map_err(|e| e.to_string())?;
    let prog = driver::compile_file(&cfg.server)?;
    driver::build_program(&prog, &exe, driver::Backend::C, false)?;
    let pub_name = cfg.public.file_name().map(|n| n.to_os_string()).unwrap_or_else(|| "public".into());
    let dest = out.join(pub_name);
    let _ = std::fs::remove_dir_all(&dest);
    copy_dir(&cfg.public, &dest)?;
    Ok(out)
}

fn rel(cfg: &WebConfig, p: &Path) -> String {
    p.strip_prefix(&cfg.root).unwrap_or(p).display().to_string()
}

// ------------------------------------------------------------------ dev server

/// Modification times of the project's sources and of what the browser gets from it.
fn snapshot(cfg: &WebConfig) -> HashMap<PathBuf, SystemTime> {
    fn walk(dir: &Path, public: bool, cfg: &WebConfig, out: &mut HashMap<PathBuf, SystemTime>) {
        let Ok(rd) = std::fs::read_dir(dir) else { return };
        for e in rd.flatten() {
            let p = e.path();
            let name = e.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') || name.ends_with('~') {
                continue;
            }
            let public = public || p == cfg.public;
            if p.is_dir() {
                if public || !matches!(name.as_str(), "dist" | "build" | "target" | "node_modules") {
                    walk(&p, public, cfg, out);
                }
                continue;
            }
            let ext = p.extension().map(|x| x.to_string_lossy().to_lowercase()).unwrap_or_default();
            let built = public && matches!(name.as_str(), "app.wasm" | "app.js") && cfg.client.is_file();
            if !built && (public || matches!(ext.as_str(), "ffx" | "toml" | "html" | "css" | "js" | "svg" | "md")) {
                if let Ok(t) = e.metadata().and_then(|m| m.modified()) {
                    out.insert(p, t);
                }
            }
        }
    }
    let mut out = HashMap::new();
    walk(&cfg.root, false, cfg, &mut out);
    out
}

fn start_server(cfg: &WebConfig, port: u16, reload: Option<u16>) -> Result<Child, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let mut c = Command::new(exe);
    c.arg("run").arg(&cfg.server).current_dir(&cfg.root).env("PORT", port.to_string()).env("FIREFLY_DEV", "1");
    if let Some(r) = reload {
        c.env("FIREFLY_RELOAD", r.to_string());
    }
    c.spawn().map_err(|e| format!("cannot start the server: {e}"))
}

fn stop(child: &mut Option<Child>) {
    if let Some(mut c) = child.take() {
        let _ = c.kill();
        let _ = c.wait();
    }
}

/// Until the server takes connections (or ends, or does not within ten seconds).
fn wait_ready(server: &mut Option<Child>, port: u16) {
    let addr = std::net::SocketAddr::from(([127, 0, 0, 1], port));
    for _ in 0..200 {
        if std::net::TcpStream::connect_timeout(&addr, Duration::from_millis(200)).is_ok() {
            return;
        }
        if !server.as_mut().is_some_and(|c| matches!(c.try_wait(), Ok(None))) {
            return;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// One half of the project: the files it was last compiled from, and whether that worked.
#[derive(Default)]
struct Half {
    files: HashSet<PathBuf>,
    error: Option<String>,
}

impl Half {
    /// Does a change of these files concern it? (Files nobody imports yet may be new imports.)
    fn uses(&self, changed: &[PathBuf], other: &Half) -> bool {
        changed.iter().any(|f| f.extension().is_some_and(|x| x == "toml") || self.files.contains(f) || self.error.is_some() || !other.files.contains(f))
    }

    fn compiled(&mut self, r: Result<Vec<String>, String>) -> bool {
        match r {
            Ok(files) => {
                self.files = files.iter().map(|f| std::fs::canonicalize(f).unwrap_or_else(|_| PathBuf::from(f))).collect();
                self.error = None;
            }
            Err(e) => self.error = Some(e),
        }
        self.error.is_none()
    }
}

/// `firefly dev [file] [--port N] [--once]`: build the client, run the server, rebuild and
/// restart what a change concerns, and reload the page. `--once` builds, starts the server and
/// waits for it to exit (no watching).
pub fn dev(found: Option<WebConfig>, args: &[String]) -> Result<(), String> {
    let mut port = std::env::var("PORT").ok().and_then(|p| p.parse().ok());
    let mut once = false;
    let mut file = None;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--port" | "-p" if i + 1 < args.len() => {
                port = Some(args[i + 1].parse().map_err(|_| format!("bad port '{}'", args[i + 1]))?);
                i += 2;
            }
            "--once" => {
                once = true;
                i += 1;
            }
            a if a.ends_with(".ffx") && file.is_none() => {
                file = Some(PathBuf::from(a));
                i += 1;
            }
            a => return Err(format!("unknown option '{a}' (use a server's .ffx file, --port N, --once)")),
        }
    }
    let mut cfg = match (&file, found) {
        (Some(f), _) => {
            let f = std::fs::canonicalize(f).map_err(|e| format!("cannot read {}: {e}", f.display()))?;
            let dir = f.parent().map(|p| p.to_path_buf()).unwrap_or_default();
            let root = project::find_project(&dir).map(|x| x.0).unwrap_or(dir);
            let name = f.file_stem().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default();
            WebConfig { name, client: root.join("client/none"), server: f, public: root.join("public"), root, port: 8080 }
        }
        (None, Some(c)) => c,
        (None, None) => return Err("`firefly dev` needs a web project (a firefly.toml with a [web] section; `firefly new --web <name>` makes one) or the file of a server: `firefly dev server.ffx`".into()),
    };
    cfg.root = std::fs::canonicalize(&cfg.root).unwrap_or(cfg.root);
    for p in [&mut cfg.client, &mut cfg.server, &mut cfg.public] {
        if let Ok(c) = std::fs::canonicalize(&*p) {
            *p = c;
        }
    }
    let cfg = &cfg;
    let port = port.unwrap_or(cfg.port);
    let (mut client, mut server) = (Half::default(), Half::default());
    let build = |half: &mut Half| -> bool {
        if !cfg.client.is_file() {
            return true;
        }
        let t = std::time::Instant::now();
        if half.compiled(build_client(cfg)) {
            println!("[dev] client built ({:.1} s)", t.elapsed().as_secs_f64());
            return true;
        }
        eprintln!("[dev] client build failed:\n{}", half.error.as_deref().unwrap_or(""));
        false
    };
    build(&mut client);
    let web = if once { None } else { crate::livereload::Browsers::start() };
    let reload = web.as_ref().map(|w| w.1);
    let web = web.map(|w| w.0).unwrap_or_default();
    let mut seen = snapshot(cfg);
    let mut child = Some(start_server(cfg, port, reload)?);
    if once {
        println!("[dev] serving {} at http://localhost:{port}/", cfg.name);
        let _ = child.as_mut().unwrap().wait();
        return Ok(());
    }
    println!("[dev] serving {} at http://localhost:{port}/  (edit files and the page reloads; Ctrl-C stops)", cfg.name);
    let sources = |f: &Path| driver::compile_file(f).map(|p| p.dbg.files);
    server.compiled(sources(&cfg.server));
    if let Some(e) = client.error.as_ref().or(server.error.as_ref()) {
        web.error(e);
    }
    loop {
        std::thread::sleep(Duration::from_millis(200));
        if let Some(c) = child.as_mut() {
            if let Ok(Some(st)) = c.try_wait() {
                eprintln!("[dev] server exited ({st}); waiting for changes");
                child = None;
            }
        }
        if snapshot(cfg) == seen {
            continue;
        }
        // let an editor finish writing
        std::thread::sleep(Duration::from_millis(80));
        let now = snapshot(cfg);
        let mut changed: Vec<PathBuf> = now.iter().filter(|(p, t)| seen.get(*p) != Some(t)).map(|(p, _)| p.clone()).collect();
        changed.extend(seen.keys().filter(|p| !now.contains_key(*p)).cloned());
        changed.sort();
        seen = now;
        let names: Vec<String> = changed.iter().take(3).map(|p| rel(cfg, p)).collect();
        println!("[dev] changed: {}{}", names.join(", "), if changed.len() > 3 { format!(" and {} more", changed.len() - 3) } else { String::new() });
        let code: Vec<PathBuf> = changed.iter().filter(|p| p.extension().is_some_and(|x| x == "ffx" || x == "toml")).cloned().collect();
        if code.is_empty() {
            if changed.iter().all(|p| p.extension().is_some_and(|x| x == "css")) {
                web.css();
            } else {
                web.reload();
            }
            continue;
        }
        let for_client = cfg.client.is_file() && client.uses(&code, &server);
        let for_server = server.uses(&code, &client) || child.is_none();
        if for_client {
            build(&mut client);
        }
        if for_server {
            if server.compiled(sources(&cfg.server)) {
                stop(&mut child);
                match start_server(cfg, port, reload) {
                    Ok(c) => child = Some(c),
                    Err(e) => eprintln!("[dev] {e}"),
                }
                wait_ready(&mut child, port);
                println!("[dev] server restarted");
            } else {
                eprintln!("[dev] the server does not compile{}:\n{}", if child.is_some() { "; the old one keeps running" } else { "" }, server.error.as_deref().unwrap_or(""));
            }
        }
        match client.error.as_ref().or(server.error.as_ref()) {
            Some(e) => web.error(e),
            None => web.reload(),
        }
    }
}

// ------------------------------------------------------------------ scaffolding

const MODEL: &str = r#"// Types shared by the client and the server (imported by both).
// `to_json(x)` and `Todo.from_json(json)` are derived by the compiler.

struct Todo { int id, string title, bool done }

struct NewTodo { string title }
"#;

const SERVER: &str = r#"// The back end: a JSON API plus the built client (public/).
import shared.model.*

List<Todo> todos = [Todo(1, "Try Firefly on both ends", false)]
int next_id = 2
Mutex lock = Mutex() // requests are answered by several threads at once

Server app = Server()
app.log_requests(env("FIREFLY_DEV") != "")

app.get("/api/todos", req -> {
    lock.lock()
    defer lock.unlock()
    return Response.json(to_json(todos))
})

app.post("/api/todos", req -> {
    try {
        NewTodo n = from_json(req.body)
        lock.lock()
        defer lock.unlock()
        Todo t = Todo(next_id, n.title, false)
        next_id += 1
        todos.push(t)
        return Response.json(to_json(t)).with_status(201)
    } catch (ParseError e) {
        return Response.bad_request(e.message)
    }
})

app.post("/api/todos/:id/toggle", req -> {
    int id = parse_int(req.param("id")).unwrap_or(-1)
    lock.lock()
    defer lock.unlock()
    for i in 0..todos.len() {
        if todos[i].id == id {
            todos[i] = Todo(id, todos[i].title, !todos[i].done)
            return Response.json(to_json(todos[i]))
        }
    }
    return Response.not_found()
})

app.static_dir("/", "public")

int port = parse_int(env("PORT")).unwrap_or(8080)
print("listening on http://localhost:{port}/")
app.listen(port)
"#;

const CLIENT: &str = r#"// The front end: runs in the browser (WebAssembly) and talks to the server.
import shared.model.*

List<Todo> todos = []
string draft = ""
string status = "loading..."

void reload() {
    fetch_json("/api/todos", resp -> {
        try {
            todos = from_json(resp.body)
            status = ""
        } catch (ParseError e) { status = "error: " + e.message }
    })
}

reload()

ui_app("{name}", 520, 420, ui -> {
    ui.heading("{name}")
    ui.row(() -> {
        draft = ui.text_input("What needs doing?", draft)
        if ui.button("Add") && draft.trim() != "" {
            post_json("/api/todos", to_json(NewTodo(draft.trim())), resp -> reload())
            draft = ""
        }
    })
    for t in todos {
        bool now = ui.checkbox(t.title, t.done)
        if now != t.done {
            post_json("/api/todos/{t.id}/toggle", Json.object(), resp -> reload())
        }
    }
    if status != "" { ui.text(status) }
})
"#;

const INDEX: &str = r#"<!DOCTYPE html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>{name}</title>
<style>
  body { margin: 0; font: 15px/1.45 ui-sans-serif, system-ui, sans-serif; background: #f4f6f9; }
  #ui-root { display: flex; justify-content: center; padding: 32px 16px; }
  #log { white-space: pre-wrap; color: #b42318; font: 13px ui-monospace, monospace; padding: 0 16px; }
</style>
</head>
<body>
<div id="ui-root"></div>
<pre id="log"></pre>
<script type="module">
  import { load } from "./app.js";
  const log = document.getElementById("log");
  const app = await load({ stdout: (t) => console.log(t), stderr: (t) => (log.textContent += t) });
  window.fireflyApp = app;
  app.main();
</script>
</body>
</html>
"#;

/// `firefly new --web <name>`.
pub fn scaffold(dir: &Path, name: &str) -> Result<(), String> {
    if dir.join("firefly.toml").exists() {
        return Err(format!("{} already contains a firefly.toml", dir.display()));
    }
    for sub in ["shared", "server", "client", "public", "tests"] {
        std::fs::create_dir_all(dir.join(sub)).map_err(|e| e.to_string())?;
    }
    let w = |p: &str, c: String| std::fs::write(dir.join(p), c).map_err(|e| e.to_string());
    w(
        "firefly.toml",
        format!(
            "[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nmain = \"server/main.ffx\"\n\n[web]\nclient = \"client/main.ffx\"\nserver = \"server/main.ffx\"\npublic = \"public\"\nport = 8080\n\n[dependencies]\n"
        ),
    )?;
    w("shared/model.ffx", MODEL.to_string())?;
    w("server/main.ffx", SERVER.to_string())?;
    w("client/main.ffx", CLIENT.replace("{name}", name))?;
    w("public/index.html", INDEX.replace("{name}", name))?;
    w(
        "tests/model.ffx",
        "import shared.model.{Todo}\n\ntest \"a todo survives JSON\" {\n    Todo t = Todo(1, \"x\", true)\n    assert(Todo.from_json(to_json(t)) == t)\n}\n".to_string(),
    )?;
    w(".gitignore", ".firefly/\nbuild/\ndist/\npublic/app.js\npublic/app.wasm\n*.db\n".to_string())?;
    Ok(())
}
