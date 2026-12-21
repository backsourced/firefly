#![allow(dead_code)]
//! Firefly compiler driver and command-line tool.

mod ast;
mod astwalk;
mod bundle;
mod cgen;
mod check;
mod codegen;
mod driver;
mod error;
mod hir;
mod lexer;
mod macros;
mod parser;
mod project;
mod tools;

use driver::{Backend, VERSION};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

fn usage() -> ExitCode {
    eprintln!(
        "Firefly {VERSION} — a fast, object-oriented language for math, physics and processing

usage: firefly <command> [options]

running
  run [file] [args...]      compile in memory (JIT) and run; without a file, runs the project's main
  <file.firefly|.ffx> ...   same as `run`
  repl                      interactive session
building
  build [file] [-o out]     native executable (default backend: C via gcc/clang -O3)
        --backend c|cranelift   choose the code generator
        --native                tune for this CPU (-march=native)
        --no-bounds-checks      drop array/list bounds checks in hot code (faster, unsafe)
  bundle [file] [-o out]    portable single file (.ffx): runs on any OS with Firefly installed
        --exe                   self-contained executable (the Firefly runtime + your program)
  emit-c [file] [-o out.c]  print the generated C
  check [file]              type-check only
projects
  new <name>                create a project        init            turn this directory into one
  add <name> <path|git:url> add a dependency        install         fetch dependencies
  test [files]              run tests/*.firefly (and every `void test_*()` function)
  clean                     remove build output
tools
  fmt [--check] <files>     format source code      doc <files> [-o out.md]   API docs from /// comments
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
    if path.extension().map(|e| e == "ffx").unwrap_or(false) {
        return match std::fs::read(path).map_err(|e| format!("cannot read '{}': {e}", path.display())).and_then(|d| bundle::run(&d, args)) {
            Ok(code) => ExitCode::from(code as u8),
            Err(e) => fail(e),
        };
    }
    let prog = match driver::compile_file(path) {
        Ok(p) => p,
        Err(e) => return fail(e),
    };
    match codegen::jit_run(&prog, args) {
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
}

fn parse_opts(args: &[String]) -> Result<BuildOpts, String> {
    let mut o = BuildOpts { input: None, out: None, backend: Backend::C, native: false, exe: false };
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
        if input.file_name().map(|n| n == "main.firefly").unwrap_or(false) {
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
    match args[1].as_str() {
        "--version" | "-V" | "version" => {
            println!("firefly {VERSION}");
            ExitCode::SUCCESS
        }
        "--help" | "-h" | "help" => {
            usage();
            ExitCode::SUCCESS
        }
        "info" => {
            println!("firefly {VERSION}");
            println!("platform: {} / {}", std::env::consts::OS, std::env::consts::ARCH);
            println!("C compiler: {}", driver::find_cc().unwrap_or_else(|| "not found (needed for `build`)".into()));
            println!("backends: jit (cranelift), native-c, native-cranelift");
            ExitCode::SUCCESS
        }
        "check" => match entry(rest.first()).and_then(|p| driver::compile_file(&p)) {
            Ok(_) => {
                println!("ok");
                ExitCode::SUCCESS
            }
            Err(e) => fail(e),
        },
        "run" => {
            let timing = rest.first().map(|a| a == "--time").unwrap_or(false);
            let rest = if timing { &rest[1..] } else { rest };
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
            let input = match entry(o.input.as_ref()) {
                Ok(p) => p,
                Err(e) => return fail(e),
            };
            match args[1].as_str() {
                "emit-c" => match driver::compile_file(&input).and_then(|p| cgen::compile_c(&p)) {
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
                    let out = o.out.clone().unwrap_or_else(|| if o.exe { driver::exe_path(default_out(&input, "")) } else { default_out(&input, ".ffx") });
                    let r = bundle::make(&input).and_then(|b| if o.exe { bundle::write_exe(&b, &out) } else { bundle::write_ffx(&b, &out) });
                    match r {
                        Ok(()) => {
                            println!("bundled {}", out.display());
                            ExitCode::SUCCESS
                        }
                        Err(e) => fail(e),
                    }
                }
                _ => {
                    let out = driver::exe_path(o.out.clone().unwrap_or_else(|| default_out(&input, "")));
                    let r = driver::compile_file(&input).and_then(|p| driver::build_program(&p, &out, o.backend, o.native));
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
        "test" => {
            let files: Vec<PathBuf> = if rest.is_empty() {
                match project::find_project(Path::new(".")) {
                    Some((root, _)) => project::discover_tests(&root),
                    None => return fail("no firefly.toml here; pass test files explicitly"),
                }
            } else {
                rest.iter().map(PathBuf::from).collect()
            };
            if files.is_empty() {
                println!("no tests found (put files in tests/)");
                return ExitCode::SUCCESS;
            }
            if project::run_tests(&files) {
                ExitCode::SUCCESS
            } else {
                ExitCode::from(1)
            }
        }
        "clean" => {
            for d in ["build", ".firefly/build"] {
                let _ = std::fs::remove_dir_all(d);
            }
            println!("cleaned");
            ExitCode::SUCCESS
        }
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
        "repl" => {
            tools::repl();
            ExitCode::SUCCESS
        }
        f if (f.ends_with(".ffx") || f.ends_with(".firefly")) && Path::new(f).is_file() => run_file(Path::new(f), rest.to_vec(), false),
        _ => usage(),
    }
}
