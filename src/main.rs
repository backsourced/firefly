#![allow(dead_code)]
//! Firefly compiler driver and command-line tool.

mod ast;
mod astwalk;
mod bce;
mod bundle;
mod cgen;
mod check;
mod codegen;
mod debuginfo;
mod driver;
mod error;
mod hir;
mod lexer;
mod lsp;
mod minijson;
mod modules;
mod macros;
mod parser;
mod project;
mod prune;
mod repl;
mod testing;
mod tools;
mod coverage;
mod wasm;
mod webassets;
mod selfupdate;
mod upgrade;
mod upgrade_calls;
mod faults;
mod generators;
mod gpromote;
mod specialize;
mod stdlib;
mod explain;
mod lint;
mod watch;
mod package;
mod site;
mod cross;
mod webproj;
mod vlayout;

use driver::{Backend, VERSION};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

fn usage() -> ExitCode {
    eprintln!(
        "Firefly {VERSION} — a fast, object-oriented, general-purpose language

usage: firefly <command> [options]

running
  run [file] [args...]      compile in memory (JIT) and run; without a file, runs the project's main
        --target wasm           build for WebAssembly and run it under Node.js
  <file.ffx|.ffb> ...       same as `run` (.ffx = source, .ffb = bundle)
  repl                      interactive session
building
  build [file] [-o out]     native executable (default backend: C via gcc/clang -O3)
        --backend c|cranelift   choose the code generator
        --native                tune for this CPU (C: -march=native; Cranelift: AVX/BMI/FMA... as detected)
        --no-bounds-checks      drop array/list bounds checks in hot code (faster, unsafe)
        --debug                 for gdb/lldb: -O0, full debug info mapped to .ffx lines (C backend)
        --no-trace              no stack traces on runtime errors (no -g1 line tables / frame pointers)
        --target wasm           WebAssembly: out.wasm + out.js (ES module) + out.html (needs zig)
        --target <os-arch>      cross-compile (needs zig): linux-x64-static, linux-arm64,
                                windows-x64 (.exe), windows-arm64, macos-x64, macos-arm64
        --export f,g            (wasm) export these functions to JavaScript (or mark them `// @export`)
  bundle [file] [-o out]    portable single file (.ffb, carries checksummed source): runs on any OS with Firefly
        --strip                 drop comments, doc comments and indentation from the sources
        --exe                   native executable compiled by the C backend (small; nothing else needed)
        --embed-compiler        executable = the Firefly compiler + your source (used automatically without a C compiler)
  emit-c [file] [-o out.c]  print the generated C
  check [file]              type-check only (reports every error, up to 20)
  debug <file> [--break file:line|function]... [-- args]
                            build with --debug and start gdb (or lldb) on it
projects
  new <name>                create a project        init            turn this directory into one
  new --web <name>          full-stack web project: shared/, server/ (HTTP API), client/ (browser UI)
  upgrade [--check]          install the newest Firefly from its repository
  upgrade [--check] <paths>  rewrite older Firefly code to the current syntax
  explain [code]            explain an error code (E0004) or list them all
  lint [--deny] [paths]     warnings about likely bugs and outdated style
  watch [run|test|build] [file] [-- args]   re-run whenever a source file changes
  profile [file] [-- args]  run with timing and print the time spent in each function
  package [file] [--targets host,web,ffb,windows-x64,...] [-o dist]   ready-to-ship files
  docs-site [-o site]       the documentation as a static website (with search)
  playground [--port N]     docs + a page that runs Firefly code, on http://127.0.0.1:8090
  new --app <name>          component UI app (desktop window; web page with --target wasm)
  new --game <name>         2D game on the GPU engine
  dev [--port N]            web project: build the client to wasm, run the server, rebuild on changes
  add <name> [path|git:url[#rev]]  add a dependency (name alone: look it up in the registry)
  install                   fetch dependencies (honours firefly.lock)   update [name]   move to newest versions
  search <term>             search the package registry (FIREFLY_REGISTRY)
  test [files] [--filter T] run the `test \"name\"` blocks (`firefly test --help`)
  bench [files]             measure the `bench \"name\"` blocks (`firefly bench --help`)
  clean                     remove build output
tools
  fmt [--check] <files>     format source code      doc <files> [-o out.md]   API docs from /// comments
  lsp                       language server for editors (VS Code extension in editors/vscode)
  info                      show version, platform and toolchain
  --version  --help"
    );
    ExitCode::from(2)
}

fn fail(e: impl AsRef<str>) -> ExitCode {
    let e = e.as_ref();
    eprint!("{e}");
    if !e.ends_with('\n') {
        eprintln!();
    }
    ExitCode::from(1)
}

/// The entry file: an explicit argument or the project's main.
fn entry(arg: Option<&String>) -> Result<PathBuf, String> {
    match arg {
        Some(a) => Ok(PathBuf::from(a)),
        None => project::project_main(Path::new(".")),
    }
}

fn run_file(path: &Path, args: Vec<String>, timing: bool) -> ExitCode {
    let t0 = std::time::Instant::now();
    // games: assets are also looked up next to the program (rt/src/assets.rs); a bundle may
    // carry an asset pack
    if std::env::var_os("FIREFLY_PROGRAM_DIR").is_none() {
        if let Some(dir) = driver::canonical(path).ok().and_then(|p| p.parent().map(|d| d.to_path_buf())) {
            std::env::set_var("FIREFLY_PROGRAM_DIR", dir);
        }
    }
    if std::env::var_os("FIREFLY_ASSET_PACK").is_none() {
        std::env::set_var("FIREFLY_ASSET_PACK", path);
    }
    // a bundle is recognised by its header (bundles made before 0.4.1 were named .ffx)
    let head = std::fs::read(path).ok().filter(|d| bundle::is_bundle(d));
    if path.extension().map(|e| e == "ffb").unwrap_or(false) || head.is_some() {
        let data = match head {
            Some(d) => Ok(d),
            None => std::fs::read(path).map_err(|e| format!("cannot read '{}': {e}", path.display())),
        };
        return match data.and_then(|d| bundle::run(&d, args)) {
            Ok(code) => ExitCode::from(code as u8),
            Err(e) => fail(e),
        };
    }
    let prog = match driver::compile_file(path) {
        Ok(p) => p,
        Err(e) => return fail(e),
    };
    // JIT, or (inline assembly, variadic C calls, static libraries) via the C backend
    match driver::run_program(&prog, args) {
        Ok(code) => {
            if timing {
                eprintln!("total {:?}", t0.elapsed());
            }
            ExitCode::from(code as u8)
        }
        Err(e) => fail(format!("error: {e}")),
    }
}

struct BuildOpts {
    input: Option<String>,
    out: Option<PathBuf>,
    backend: Backend,
    native: bool,
    exe: bool,
    /// bundle: strip comments/whitespace from the bundled sources
    strip: bool,
    /// bundle --exe: append the program to the Firefly compiler instead of compiling it
    embed_compiler: bool,
    wasm: bool,
    exports: Vec<String>,
    cross: Option<cross::Target>,
}

fn parse_opts(args: &[String]) -> Result<BuildOpts, String> {
    let mut o = BuildOpts { input: None, out: None, backend: Backend::C, native: false, exe: false, strip: false, embed_compiler: false, wasm: false, exports: vec![], cross: None };
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "-o" if i + 1 < args.len() => {
                o.out = Some(PathBuf::from(&args[i + 1]));
                i += 2;
            }
            "--backend" if i + 1 < args.len() => {
                o.backend = match args[i + 1].as_str() {
                    "c" => Backend::C,
                    "cranelift" => Backend::Cranelift,
                    b => return Err(format!("unknown backend '{b}' (use c or cranelift)")),
                };
                i += 2;
            }
            "--native" => {
                o.native = true;
                i += 1;
            }
            "--no-bounds-checks" | "--unchecked" => {
                crate::codegen::BOUNDS_CHECKS.store(false, std::sync::atomic::Ordering::Relaxed);
                i += 1;
            }
            "--exe" => {
                o.exe = true;
                i += 1;
            }
            "--no-trace" => {
                crate::debuginfo::TRACE.store(false, std::sync::atomic::Ordering::Relaxed);
                i += 1;
            }
            "--debug" | "-g" => {
                crate::debuginfo::DEBUG.store(true, std::sync::atomic::Ordering::Relaxed);
                i += 1;
            }
            "--strip" => {
                o.strip = true;
                i += 1;
            }
            "--embed-compiler" => {
                o.exe = true;
                o.embed_compiler = true;
                i += 1;
            }
            "--target" if i + 1 < args.len() => {
                o.wasm = matches!(args[i + 1].as_str(), "wasm" | "wasm32" | "web");
                o.cross = None;
                if !o.wasm {
                    if let cross::Selected::Cross(t) = cross::parse_target(&args[i + 1])? {
                        o.cross = Some(t);
                    }
                }
                i += 2;
            }
            "--export" if i + 1 < args.len() => {
                o.exports.extend(args[i + 1].split(',').filter(|s| !s.is_empty()).map(String::from));
                i += 2;
            }
            a if !a.starts_with('-') && o.input.is_none() => {
                o.input = Some(a.to_string());
                i += 1;
            }
            a => return Err(format!("unknown option '{a}'")),
        }
    }
    Ok(o)
}

fn default_out(input: &Path, ext: &str) -> PathBuf {
    let stem = input.file_stem().map(|s| s.to_os_string()).unwrap_or_default();
    let mut dir = PathBuf::new();
    if let Some((root, m)) = project::find_project(input) {
        if input.file_name().map(|n| n == "main.ffx").unwrap_or(false) {
            dir = root.join("build");
            let _ = std::fs::create_dir_all(&dir);
            return dir.join(format!("{}{ext}", m.name));
        }
    }
    dir.join(format!("{}{ext}", stem.to_string_lossy()))
}

fn main() -> ExitCode {
    // a program bundled into this very executable
    if let Some(payload) = bundle::embedded() {
        let args: Vec<String> = std::env::args().skip(1).collect();
        return match bundle::run(&payload, args) {
            Ok(code) => ExitCode::from(code as u8),
            Err(e) => fail(e),
        };
    }
    let args: Vec<String> = std::env::args().collect();
    if args.len() < 2 {
        return usage();
    }
    let rest = &args[2..];
    // commands that only print stop quietly when their reader does (`firefly info | head -1`)
    #[cfg(unix)]
    if matches!(args[1].as_str(), "--version" | "-V" | "version" | "--help" | "-h" | "help" | "info" | "explain" | "emit-c" | "check" | "lint" | "doc" | "search") {
        extern "C" {
            fn signal(signal: i32, handler: usize) -> usize;
        }
        unsafe { signal(13, 0) }; // SIGPIPE: the default action, which Rust turns off
    }
    #[cfg(not(unix))]
    {
        let report = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            let text = info.payload().downcast_ref::<String>().map_or("", |s| s.as_str());
            if text.starts_with("failed printing to stdout") {
                std::process::exit(1); // nobody reads the output any more
            }
            report(info)
        }));
    }
    match args[1].as_str() {
        "--version" | "-V" | "version" => {
            println!("firefly {VERSION}");
            ExitCode::SUCCESS
        }
        "--help" | "-h" | "help" => {
            let _ = usage(); // its exit code is for a missing command
            ExitCode::SUCCESS
        }
        "info" => {
            println!("firefly {VERSION}");
            println!("platform: {} / {}", std::env::consts::OS, std::env::consts::ARCH);
            println!("C compiler: {}", driver::find_cc().unwrap_or_else(|| "not found (needed for `build`)".into()));
            println!("backends: jit (cranelift), native-c, native-cranelift, wasm");
            println!("{}", wasm::info_line());
            println!("{}", cross::info_line());
            ExitCode::SUCCESS
        }
        "check" => match entry(rest.first()).and_then(|p| {
            driver::set_blocks(driver::Blocks::Check);
            driver::compile_file(&p)
        }) {
            Ok(_) => {
                println!("ok");
                ExitCode::SUCCESS
            }
            Err(e) => fail(e),
        },
        "run" if rest.first().map(|a| a == "--target").unwrap_or(false) => {
            if rest.get(1).map(|t| t.as_str()) != Some("wasm") {
                return fail("error: `run --target` supports only `wasm`");
            }
            let rest = &rest[2..];
            let path = match entry(rest.first()) {
                Ok(p) => p,
                Err(e) => return fail(e),
            };
            let src = std::fs::read_to_string(&path).unwrap_or_default();
            match driver::compile_file(&path).and_then(|p| wasm::run(&p, &src, if rest.is_empty() { &[] } else { &rest[1..] })) {
                Ok(code) => ExitCode::from(code as u8),
                Err(e) => fail(e),
            }
        }
        "debug" => tools::debug(rest),
        "run" => {
            let timing = rest.first().map(|a| a == "--time").unwrap_or(false);
            let rest = if timing { &rest[1..] } else { rest };
            let no_trace = rest.first().map(|a| a == "--no-trace").unwrap_or(false);
            if no_trace {
                crate::debuginfo::TRACE.store(false, std::sync::atomic::Ordering::Relaxed);
            }
            let rest = if no_trace { &rest[1..] } else { rest };
            match entry(rest.first()) {
                Ok(p) => run_file(&p, if rest.is_empty() { vec![] } else { rest[1..].to_vec() }, timing),
                Err(e) => fail(e),
            }
        }
        "build" | "emit-c" | "bundle" => {
            let o = match parse_opts(rest) {
                Ok(o) => o,
                Err(e) => return fail(e),
            };
            if args[1] == "build" && o.input.is_none() && !o.wasm {
                if let Some(cfg) = webproj::find(Path::new(".")) {
                    return match webproj::build(&cfg, o.out.clone()) {
                        Ok(dir) => {
                            println!("built {} (run it from that folder: the server serves public/)", dir.display());
                            ExitCode::SUCCESS
                        }
                        Err(e) => fail(e),
                    };
                }
            }
            let input = match entry(o.input.as_ref()) {
                Ok(p) => p,
                Err(e) => return fail(e),
            };
            match args[1].as_str() {
                "emit-c" => match driver::compile_file(&input).and_then(|p| cgen::compile_c_with(&p, cgen::CgOpts::for_build())) {
                    Ok(src) => {
                        match &o.out {
                            Some(p) => {
                                if let Err(e) = std::fs::write(p, src) {
                                    return fail(format!("error: {e}"));
                                }
                            }
                            None => print!("{src}"),
                        }
                        ExitCode::SUCCESS
                    }
                    Err(e) => fail(e),
                },
                "bundle" => {
                    let out = o.out.clone().unwrap_or_else(|| if o.exe { driver::exe_path(default_out(&input, "")) } else { default_out(&input, ".ffb") });
                    let embed = o.exe && (o.embed_compiler || driver::find_cc().is_none());
                    if o.exe && !o.embed_compiler && embed {
                        eprintln!("note: no C compiler found, so the executable embeds the Firefly compiler and compiles the program at startup (install gcc or clang for a small native executable)");
                    }
                    let r = if o.exe && !embed {
                        // a native executable from the default (C) backend: small, fast, no compiler inside
                        driver::compile_file(&input).and_then(|p| driver::build_program(&p, &out, o.backend, o.native))
                    } else {
                        bundle::make(&input).and_then(|mut b| {
                            if o.strip {
                                let (a, z) = bundle::strip(&mut b);
                                println!("stripped sources: {a} -> {z} bytes");
                            }
                            if o.exe {
                                bundle::write_exe(&b, &out)
                            } else {
                                bundle::write_ffx(&b, &out)
                            }
                        })
                    };
                    // games: the program's assets/ folder (and files it names) go along, unless the
                    // executable embeds the compiler (its own trailer must stay last)
                    let r = r.and_then(|()| {
                        if o.exe && embed {
                            return Ok(());
                        }
                        webassets::set_entry(&input);
                        let n = webassets::append_pack(&std::fs::read_to_string(&input).unwrap_or_default(), &out)?;
                        if n > 0 {
                            println!("packed {n} asset file(s)");
                        }
                        Ok(())
                    });
                    match r {
                        Ok(()) => {
                            let size = std::fs::metadata(&out).map(|m| m.len()).unwrap_or(0);
                            let kind = if !o.exe {
                                "portable source bundle"
                            } else if embed {
                                "executable with embedded compiler"
                            } else {
                                "native executable"
                            };
                            println!("bundled {} ({kind}, {} KB)", out.display(), size.div_ceil(1024));
                            ExitCode::SUCCESS
                        }
                        Err(e) => fail(e),
                    }
                }
                _ if o.cross.is_some() => {
                    let t = o.cross.unwrap();
                    let out = cross::out_path(o.out.clone().unwrap_or_else(|| default_out(&input, "")), &t);
                    match driver::compile_file(&input).and_then(|p| cross::build(&p, &out, &t)) {
                        Ok(()) => {
                            println!("built {} ({})", out.display(), t.name);
                            ExitCode::SUCCESS
                        }
                        Err(e) => fail(e),
                    }
                }
                _ if o.wasm => {
                    let out = o.out.clone().unwrap_or_else(|| default_out(&input, ""));
                    let src = std::fs::read_to_string(&input).unwrap_or_default();
                    webassets::set_entry(&input);
                    let opts = wasm::WasmOpts { exports: o.exports.clone(), keep_c: std::env::var("FIREFLY_KEEP_C").is_ok() };
                    match driver::compile_file(&input).and_then(|p| wasm::build(&p, &src, &out, &opts)) {
                        Ok(files) => {
                            let names: Vec<String> = files.iter().map(|f| f.display().to_string()).collect();
                            println!("built {}", names.join(", "));
                            ExitCode::SUCCESS
                        }
                        Err(e) => fail(e),
                    }
                }
                _ => {
                    let out = driver::exe_path(o.out.clone().unwrap_or_else(|| default_out(&input, "")));
                    let r = driver::compile_file(&input).and_then(|p| driver::build_program(&p, &out, o.backend, o.native));
                    // games: the program's assets/ folder (and asset files it names) are appended
                    // to the executable, which reads them back (rt/src/assets.rs)
                    let r = r.and_then(|()| {
                        webassets::set_entry(&input);
                        let n = webassets::append_pack(&std::fs::read_to_string(&input).unwrap_or_default(), &out)?;
                        if n > 0 {
                            println!("packed {n} asset file(s)");
                        }
                        Ok(())
                    });
                    match r {
                        Ok(()) => {
                            println!("built {}", out.display());
                            ExitCode::SUCCESS
                        }
                        Err(e) => fail(e),
                    }
                }
            }
        }
        "new" if rest.len() == 2 && (rest[0] == "--app" || rest[0] == "--game") => {
            let dir = PathBuf::from(&rest[1]);
            let name = dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| rest[1].clone());
            let made = if rest[0] == "--app" { project::scaffold_app(&dir, &name) } else { project::scaffold_game(&dir, &name) };
            match made {
                Ok(()) => {
                    let what = if rest[0] == "--app" { "app" } else { "game" };
                    println!("created {what} project '{name}'\n  cd {} && firefly run", rest[1]);
                    ExitCode::SUCCESS
                }
                Err(e) => fail(e),
            }
        }
        "new" if rest.len() == 2 && rest[0] == "--web" => {
            let dir = PathBuf::from(&rest[1]);
            let name = dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| rest[1].clone());
            match webproj::scaffold(&dir, &name) {
                Ok(()) => {
                    println!("created web project '{name}'\n  cd {} && firefly dev", rest[1]);
                    ExitCode::SUCCESS
                }
                Err(e) => fail(e),
            }
        }
        "dev" => match webproj::find(Path::new(".")) {
            Some(cfg) => match webproj::dev(&cfg, rest) {
                Ok(()) => ExitCode::SUCCESS,
                Err(e) => fail(e),
            },
            None => fail("`firefly dev` needs a web project (a firefly.toml with a [web] section); create one with `firefly new --web <name>`"),
        },
        "new" if rest.len() == 1 => {
            let dir = PathBuf::from(&rest[0]);
            let name = dir.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| rest[0].clone());
            match project::scaffold(&dir, &name) {
                Ok(()) => {
                    println!("created project '{name}'\n  cd {} && firefly run", rest[0]);
                    ExitCode::SUCCESS
                }
                Err(e) => fail(e),
            }
        }
        "init" => {
            let cwd = std::env::current_dir().unwrap_or_default();
            let name = cwd.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "app".into());
            match project::scaffold(Path::new("."), &name) {
                Ok(()) => {
                    println!("initialised project '{name}'");
                    ExitCode::SUCCESS
                }
                Err(e) => fail(e),
            }
        }
        "add" if rest.len() == 1 => match (project::find_project(Path::new(".")), project::registry_lookup(&rest[0])) {
            (Some((root, _)), Ok(spec)) => match project::add_dep(&root, &rest[0], &spec) {
                Ok(()) => {
                    println!("added {} ({spec}); run `firefly install`", rest[0]);
                    ExitCode::SUCCESS
                }
                Err(e) => fail(e),
            },
            (None, _) => fail("not inside a project"),
            (_, Err(e)) => fail(e),
        },
        "search" if rest.len() == 1 => match project::registry_search(&rest[0]) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => fail(e),
        },
        "update" => match project::find_project(Path::new(".")) {
            Some((root, m)) => match project::install_with(&root, &m, true, rest.first().map(|s| s.as_str())) {
                Ok(()) => ExitCode::SUCCESS,
                Err(e) => fail(e),
            },
            None => fail("not inside a project (no firefly.toml)"),
        },
        "add" if rest.len() == 2 => match project::find_project(Path::new(".")) {
            Some((root, _)) => match project::add_dep(&root, &rest[0], &rest[1]) {
                Ok(()) => {
                    println!("added {}", rest[0]);
                    ExitCode::SUCCESS
                }
                Err(e) => fail(e),
            },
            None => fail("not inside a project"),
        },
        "install" => match project::find_project(Path::new(".")) {
            Some((root, m)) => match project::install(&root, &m) {
                Ok(()) => ExitCode::SUCCESS,
                Err(e) => fail(e),
            },
            None => fail("not inside a project (no firefly.toml)"),
        },
        "test" => testing::test(rest).unwrap_or_else(fail),
        "bench" => testing::bench(rest).unwrap_or_else(fail),
        "__run-tests" | "__run-whole" if rest.len() == 1 => {
            if let Some(dir) = driver::canonical(Path::new(&rest[0])).ok().and_then(|p| p.parent().map(|d| d.to_path_buf())) {
                std::env::set_var("FIREFLY_PROGRAM_DIR", dir);
            }
            match testing::run_program(Path::new(&rest[0]), args[1] == "__run-whole") {
                Ok(code) => ExitCode::from(code as u8),
                Err(e) => fail(e),
            }
        }
        "clean" => {
            for d in ["build", ".firefly/build"] {
                let _ = std::fs::remove_dir_all(d);
            }
            println!("cleaned");
            ExitCode::SUCCESS
        }
        "__cache-build" if rest.len() == 2 => match bundle::cache_build(Path::new(&rest[0]), Path::new(&rest[1])) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => fail(e),
        },
        "docs-site" => match site::docs_site(rest) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => fail(e),
        },
        "playground" => match site::playground(rest) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => fail(e),
        },
        "package" => match package::run(rest) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => fail(e),
        },
        "profile" => {
            // build an instrumented executable, run it, print time per function at the end
            let (own, prog_args): (Vec<String>, Vec<String>) = match rest.iter().position(|a| a == "--") {
                Some(i) => (rest[..i].to_vec(), rest[i + 1..].to_vec()),
                None => (rest.to_vec(), vec![]),
            };
            let input = match entry(own.first()) {
                Ok(p) => p,
                Err(e) => return fail(e),
            };
            debuginfo::PROFILE.store(true, std::sync::atomic::Ordering::Relaxed);
            let exe = driver::exe_path(std::env::temp_dir().join(format!("firefly-profile-{}", std::process::id())));
            let r = driver::compile_file(&input).and_then(|p| driver::build_program(&p, &exe, driver::Backend::C, false));
            if let Err(e) = r {
                return fail(e);
            }
            let st = std::process::Command::new(&exe).args(&prog_args).status();
            let _ = std::fs::remove_file(&exe);
            match st {
                Ok(s) => ExitCode::from(s.code().unwrap_or(1) as u8),
                Err(e) => fail(format!("cannot run the profiled program: {e}")),
            }
        }
        "watch" => match watch::run(rest) {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => fail(e),
        },
        "lint" => {
            if lint::run(rest) {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            }
        }
        "explain" => {
            if explain::run(rest) {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            }
        }
        "upgrade" => match upgrade::run(rest) {
            Ok(true) => ExitCode::SUCCESS,
            Ok(false) => ExitCode::FAILURE,
            Err(e) => fail(e),
        },
        "fmt" => {
            let check = rest.iter().any(|a| a == "--check");
            let files: Vec<String> = rest.iter().filter(|a| !a.starts_with("--")).cloned().collect();
            if files.is_empty() {
                return usage();
            }
            if tools::fmt_files(&files, check) {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(1)
            }
        }
        "doc" => {
            let mut files = Vec::new();
            let mut out = None;
            let mut i = 0;
            while i < rest.len() {
                if rest[i] == "-o" && i + 1 < rest.len() {
                    out = Some(rest[i + 1].clone());
                    i += 2;
                } else {
                    files.push(rest[i].clone());
                    i += 1;
                }
            }
            let md = tools::generate_docs(&files);
            match out {
                Some(p) => match std::fs::write(&p, md) {
                    Ok(()) => {
                        println!("wrote {p}");
                        ExitCode::SUCCESS
                    }
                    Err(e) => fail(format!("error: {e}")),
                },
                None => {
                    print!("{md}");
                    ExitCode::SUCCESS
                }
            }
        }
        "lsp" => {
            driver::set_blocks(driver::Blocks::Check);
            lsp::run();
            ExitCode::SUCCESS
        }
        "repl" => {
            tools::repl();
            ExitCode::SUCCESS
        }
        f if (f.ends_with(".ffx") || f.ends_with(".ffb") || f.ends_with(".firefly")) && Path::new(f).is_file() => run_file(Path::new(f), rest.to_vec(), false),
        _ => usage(),
    }
}
