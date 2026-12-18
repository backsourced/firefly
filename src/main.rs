#![allow(dead_code)]
//! Firefly compiler driver.

mod ast;
mod check;
mod codegen;
mod error;
mod hir;
mod lexer;
mod parser;

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};

const PRELUDE: &str = include_str!("prelude.firefly");
const RT_LIB: &[u8] = include_bytes!(env!("FIREFLY_RT_LIB"));

struct Loaded {
    program: ast::Program,
    sources: Vec<(String, String)>,
}

fn parse_file(src: &str, file: u32) -> error::Result<ast::Program> {
    let toks = lexer::lex(src, file)?;
    parser::Parser::new(toks).parse_program()
}

/// Parse the prelude, the main file and (recursively) its imports.
fn load(path: &Path) -> Result<Loaded, String> {
    let main_src = std::fs::read_to_string(path).map_err(|e| format!("cannot read '{}': {e}", path.display()))?;
    // file ids: 0 = main, 1 = prelude, 2.. = imports
    let mut sources: Vec<(String, String)> = vec![
        (path.display().to_string(), main_src.clone()),
        ("<prelude>".into(), PRELUDE.to_string()),
    ];
    let fail = |sources: &Vec<(String, String)>, e: error::FireflyError| error::render(sources, &e);

    let prelude = parse_file(PRELUDE, 1).map_err(|e| fail(&sources, e))?;
    let mut program = parse_file(&main_src, 0).map_err(|e| fail(&sources, e))?;
    let mut items = prelude.items;
    let mut seen: HashSet<PathBuf> = HashSet::new();
    seen.insert(path.canonicalize().unwrap_or_else(|_| path.to_path_buf()));
    let mut pending: Vec<(PathBuf, ast::ImportItem)> = Vec::new();
    let base = path.parent().map(|p| p.to_path_buf()).unwrap_or_default();
    for imp in program.items.imports.drain(..) {
        pending.push((base.clone(), imp));
    }
    let main_items = std::mem::take(&mut program.items);
    items.merge(main_items);
    while let Some((dir, imp)) = pending.pop() {
        let mut p = dir.join(&imp.path);
        if p.extension().is_none() {
            p.set_extension("firefly");
        }
        let canon = p.canonicalize().map_err(|_| {
            error::render(&sources, &error::FireflyError::new(imp.line, imp.col, format!("cannot find imported file '{}'", imp.path)))
        })?;
        if !seen.insert(canon.clone()) {
            continue;
        }
        let src = std::fs::read_to_string(&canon).map_err(|e| format!("cannot read '{}': {e}", canon.display()))?;
        let id = sources.len() as u32;
        sources.push((canon.display().to_string(), src.clone()));
        let mut sub = parse_file(&src, id).map_err(|e| fail(&sources, e))?;
        if let Some(s) = sub.main.first() {
            let e = error::FireflyError::new(s.line, s.col, "imported files may only contain definitions, not top-level statements");
            return Err(error::render(&sources, &e));
        }
        let subdir = canon.parent().map(|p| p.to_path_buf()).unwrap_or_default();
        for i in sub.items.imports.drain(..) {
            pending.push((subdir.clone(), i));
        }
        items.merge(sub.items);
    }
    program.items = items;
    Ok(Loaded { program, sources })
}

fn compile_front(path: &Path) -> Result<hir::Program, String> {
    let Loaded { program, sources } = load(path)?;
    check::check_program(program).map_err(|e| error::render(&sources, &e))
}

fn usage() -> ExitCode {
    eprintln!(
        "Firefly 0.2\n\nusage:\n  firefly run <file.firefly> [args...]   compile in memory and run\n  firefly build <file.firefly> [-o out]  compile to a standalone native executable\n  firefly check <file.firefly>           type-check only\n  firefly --version"
    );
    ExitCode::from(2)
}

fn build(path: &Path, out: &Path) -> Result<(), String> {
    let prog = compile_front(path)?;
    let obj = codegen::compile_object(&prog)?;
    let tmp = std::env::temp_dir().join(format!("firefly-build-{}", std::process::id()));
    std::fs::create_dir_all(&tmp).map_err(|e| e.to_string())?;
    let obj_path = tmp.join("program.o");
    let lib_path = tmp.join("libfirefly_rt.a");
    std::fs::write(&obj_path, obj).map_err(|e| e.to_string())?;
    std::fs::write(&lib_path, RT_LIB).map_err(|e| e.to_string())?;
    let cc = std::env::var("CC").unwrap_or_else(|_| "cc".into());
    let status = Command::new(&cc)
        .arg(&obj_path)
        .arg(&lib_path)
        .arg("-o")
        .arg(out)
        .args(["-lpthread", "-ldl", "-lm", "-lgcc_s", "-lutil", "-lrt", "-lc"])
        .status();
    let _ = std::fs::remove_dir_all(&tmp);
    match status {
        Ok(s) if s.success() => Ok(()),
        Ok(s) => Err(format!("linking failed ({s}); is a C compiler ('{cc}') installed?")),
        Err(e) => Err(format!("could not run the linker '{cc}': {e}. Install gcc or clang, or set CC.")),
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().collect();
    if args.len() < 2 {
        return usage();
    }
    match args[1].as_str() {
        "--version" | "-V" => {
            println!("firefly 0.2.0");
            ExitCode::SUCCESS
        }
        "check" if args.len() == 3 => match compile_front(Path::new(&args[2])) {
            Ok(_) => {
                println!("ok");
                ExitCode::SUCCESS
            }
            Err(e) => {
                eprint!("{e}");
                ExitCode::from(1)
            }
        },
        "run" if args.len() >= 3 => {
            let timing = args[2] == "--time";
            let fi = if timing { 3 } else { 2 };
            if args.len() <= fi {
                return usage();
            }
            let t0 = std::time::Instant::now();
            let prog = match compile_front(Path::new(&args[fi])) {
                Ok(p) => p,
                Err(e) => {
                    eprint!("{e}");
                    return ExitCode::from(1);
                }
            };
            let rest = args[fi + 1..].to_vec();
            match codegen::jit_run(&prog, rest) {
                Ok(code) => {
                    if timing {
                        eprintln!("total {:?}", t0.elapsed());
                    }
                    ExitCode::from(code as u8)
                }
                Err(e) => {
                    eprintln!("error: {e}");
                    ExitCode::from(1)
                }
            }
        }
        "build" if args.len() >= 3 => {
            let input = PathBuf::from(&args[2]);
            let mut out: Option<PathBuf> = None;
            let mut i = 3;
            while i < args.len() {
                if args[i] == "-o" && i + 1 < args.len() {
                    out = Some(PathBuf::from(&args[i + 1]));
                    i += 2;
                } else {
                    return usage();
                }
            }
            let out = out.unwrap_or_else(|| PathBuf::from(input.file_stem().unwrap_or_default()));
            match build(&input, &out) {
                Ok(()) => {
                    println!("built {}", out.display());
                    ExitCode::SUCCESS
                }
                Err(e) => {
                    eprint!("{e}");
                    if !e.ends_with('\n') {
                        eprintln!();
                    }
                    ExitCode::from(1)
                }
            }
        }
        _ => usage(),
    }
}
