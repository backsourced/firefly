//! Full-stack web projects: `firefly new --web`, `firefly dev` and `firefly build` for a
//! project whose `firefly.toml` has a `[web]` section:
//!
//! ```toml
//! [web]
//! client = "client/main.firefly"   # built to WebAssembly into <public>/app.{wasm,js}
//! server = "server/main.firefly"   # run with the JIT by `dev`, built natively by `build`
//! public = "public"                # static files served by the server (index.html loads app.js)
//! port = 8080                      # passed to the server as the PORT environment variable
//! ```
//!
//! Code in `shared/` is imported by both sides (`import "shared/model"`): the project root is
//! on the import path.

use crate::{driver, project, wasm};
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
    let (mut client, mut server, mut public, mut port, mut any) = ("client/main.firefly".to_string(), "server/main.firefly".to_string(), "public".to_string(), 8080u16, false);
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
pub fn build_client(cfg: &WebConfig) -> Result<(), String> {
    let src = std::fs::read_to_string(&cfg.client).map_err(|e| format!("cannot read {}: {e}", cfg.client.display()))?;
    let prog = driver::compile_file(&cfg.client)?;
    let opts = wasm::WasmOpts { exports: vec![], keep_c: false };
    let files = wasm::build(&prog, &src, &cfg.public.join("app"), &opts)?;
    for f in files {
        if f.extension().map(|e| e == "html").unwrap_or(false) {
            let _ = std::fs::remove_file(f);
        }
    }
    Ok(())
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
    println!("building client  {} -> {}/app.wasm", rel(cfg, &cfg.client), rel(cfg, &cfg.public));
    build_client(cfg)?;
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

/// Newest modification time of the `.firefly` files under `dir` (recursively).
fn newest(dir: &Path, skip: &Path, acc: &mut Option<SystemTime>) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    for e in rd.flatten() {
        let p = e.path();
        if p == skip || p.file_name().map(|n| n.to_string_lossy().starts_with('.')).unwrap_or(false) {
            continue;
        }
        if p.is_dir() {
            let n = p.file_name().unwrap().to_string_lossy().into_owned();
            if n != "dist" && n != "build" && n != "target" && n != "node_modules" {
                newest(&p, skip, acc);
            }
        } else if p.extension().map(|x| x == "firefly" || x == "toml").unwrap_or(false) {
            if let Ok(t) = e.metadata().and_then(|m| m.modified()) {
                if acc.map(|a| t > a).unwrap_or(true) {
                    *acc = Some(t);
                }
            }
        }
    }
}

fn source_stamp(cfg: &WebConfig) -> Option<SystemTime> {
    let mut t = None;
    newest(&cfg.root, &cfg.public, &mut t);
    t
}

fn start_server(cfg: &WebConfig, port: u16) -> Result<Child, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    Command::new(exe)
        .arg("run")
        .arg(&cfg.server)
        .current_dir(&cfg.root)
        .env("PORT", port.to_string())
        .env("FIREFLY_DEV", "1")
        .spawn()
        .map_err(|e| format!("cannot start the server: {e}"))
}

fn stop(child: &mut Option<Child>) {
    if let Some(mut c) = child.take() {
        let _ = c.kill();
        let _ = c.wait();
    }
}

/// `firefly dev [--port N] [--once]`: build the client, run the server, rebuild and restart
/// when a source file changes. `--once` builds, starts the server and waits for it to exit
/// (no watching).
pub fn dev(cfg: &WebConfig, args: &[String]) -> Result<(), String> {
    let mut port = std::env::var("PORT").ok().and_then(|p| p.parse().ok()).unwrap_or(cfg.port);
    let mut once = false;
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--port" | "-p" if i + 1 < args.len() => {
                port = args[i + 1].parse().map_err(|_| format!("bad port '{}'", args[i + 1]))?;
                i += 2;
            }
            "--once" => {
                once = true;
                i += 1;
            }
            a => return Err(format!("unknown option '{a}' (use --port N, --once)")),
        }
    }
    let build_ok = |cfg: &WebConfig| -> bool {
        let t = std::time::Instant::now();
        match build_client(cfg) {
            Ok(()) => {
                println!("[dev] client built ({:.1} s)", t.elapsed().as_secs_f64());
                true
            }
            Err(e) => {
                eprintln!("[dev] client build failed:\n{e}");
                false
            }
        }
    };
    build_ok(cfg);
    let mut server = Some(start_server(cfg, port)?);
    println!("[dev] serving {} at http://localhost:{port}/  (edit files and reload the page; Ctrl-C stops)", cfg.name);
    if once {
        let _ = server.as_mut().unwrap().wait();
        return Ok(());
    }
    let mut stamp = source_stamp(cfg);
    loop {
        std::thread::sleep(Duration::from_millis(400));
        if let Some(c) = server.as_mut() {
            if let Ok(Some(st)) = c.try_wait() {
                eprintln!("[dev] server exited ({st}); waiting for changes");
                server = None;
            }
        }
        let now = source_stamp(cfg);
        if now == stamp {
            continue;
        }
        // let an editor finish writing
        std::thread::sleep(Duration::from_millis(150));
        stamp = source_stamp(cfg);
        println!("[dev] change detected: rebuilding");
        build_ok(cfg);
        stop(&mut server);
        match start_server(cfg, port) {
            Ok(c) => server = Some(c),
            Err(e) => eprintln!("[dev] {e}"),
        }
        println!("[dev] restarted at http://localhost:{port}/");
    }
}

// ------------------------------------------------------------------ scaffolding

const MODEL: &str = r#"// Types shared by the client and the server (imported by both).
// `to_json(x)` and `Todo::from_json(json)` are derived by the compiler.

struct Todo { int id, string title, bool done }

struct NewTodo { string title }
"#;

const SERVER: &str = r#"// The back end: a JSON API plus the built client (public/).
import "shared/model"

List<Todo> todos = [Todo(1, "Try Firefly on both ends", false)]
int next_id = 2

Server app = new Server()
app.log_requests(env("FIREFLY_DEV") != "")

app.get("/api/todos", req -> Response.json(to_json(todos)))

app.post("/api/todos", req -> {
    return match NewTodo::from_json(req.body) {
        Ok(n) => {
            Todo t = Todo(next_id, n.title, false)
            next_id += 1
            todos.push(t)
            Response.json(to_json(t)).with_status(201)
        },
        Err(e) => Response.bad_request(e)
    }
})

app.post("/api/todos/:id/toggle", req -> {
    int id = parse_int(req.param("id")).unwrap_or(-1)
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
import "shared/model"

List<Todo> todos = []
string draft = ""
string status = "loading..."

void reload() {
    fetch_json("/api/todos", resp -> {
        Result<List<Todo>, string> r = from_json(resp.body)
        match r {
            Ok(xs) => { todos = xs; status = "" },
            Err(e) => { status = "error: " + e }
        }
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
            "[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nmain = \"server/main.firefly\"\n\n[web]\nclient = \"client/main.firefly\"\nserver = \"server/main.firefly\"\npublic = \"public\"\nport = 8080\n\n[dependencies]\n"
        ),
    )?;
    w("shared/model.firefly", MODEL.to_string())?;
    w("server/main.firefly", SERVER.to_string())?;
    w("client/main.firefly", CLIENT.replace("{name}", name))?;
    w("public/index.html", INDEX.replace("{name}", name))?;
    w(
        "tests/model.firefly",
        "import \"../shared/model\"\n\nvoid test_round_trip() {\n    Todo t = Todo(1, \"x\", true)\n    assert(Todo::from_json(to_json(t)).unwrap() == t, \"JSON round trip\")\n}\n".to_string(),
    )?;
    w(".gitignore", ".firefly/\nbuild/\ndist/\npublic/app.js\npublic/app.wasm\n*.db\n".to_string())?;
    Ok(())
}
