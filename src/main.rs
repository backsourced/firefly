mod ast;
mod check;
mod codegen;
mod error;
mod lexer;
mod parser;
mod runtime;

use std::process::exit;
use std::time::Instant;

const USAGE: &str = "\
Firefly - a fast, statically typed language for numeric work

USAGE:
    firefly run [--time] <file.firefly>    compile to native code and run
    firefly check <file.firefly>           type-check only
    firefly <file.firefly>                 same as `run`
    firefly --version | --help
";

fn front_end(src: &str) -> error::Result<check::Checked> {
    let toks = lexer::lex(src)?;
    let prog = parser::Parser::new(toks).parse_program()?;
    check::check(&prog)
}

fn main() {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() {
        eprint!("{USAGE}");
        exit(2);
    }
    match args[0].as_str() {
        "--help" | "-h" => {
            print!("{USAGE}");
            return;
        }
        "--version" | "-V" => {
            println!("firefly {}", env!("CARGO_PKG_VERSION"));
            return;
        }
        _ => {}
    }

    let mut cmd = "run".to_string();
    if args[0] == "run" || args[0] == "check" {
        cmd = args.remove(0);
    }
    let mut show_time = false;
    args.retain(|a| {
        if a == "--time" {
            show_time = true;
            false
        } else {
            true
        }
    });
    let Some(path) = args.first().cloned() else {
        eprint!("{USAGE}");
        exit(2);
    };

    let src = match std::fs::read_to_string(&path) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("error: cannot read '{path}': {e}");
            exit(2);
        }
    };

    let t0 = Instant::now();
    let checked = match front_end(&src) {
        Ok(c) => c,
        Err(e) => {
            eprint!("{}", error::render(&src, &e, &path));
            exit(1);
        }
    };
    if cmd == "check" {
        println!("{path}: ok");
        return;
    }

    let compiled = match codegen::compile(&checked) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("internal compiler error: {e}");
            exit(70);
        }
    };
    let compile_time = t0.elapsed();

    // Run on a thread with a large stack so deep recursion works.
    struct SendPtr(*const u8);
    unsafe impl Send for SendPtr {}
    let entry = SendPtr(compiled.main);
    let run_time = std::thread::Builder::new()
        .stack_size(1 << 30)
        .spawn(move || {
            let entry = entry;
            let f: extern "C" fn() = unsafe { std::mem::transmute(entry.0) };
            let t1 = Instant::now();
            f();
            runtime::flush();
            t1.elapsed()
        })
        .expect("failed to start program thread")
        .join();
    match run_time {
        Ok(rt) => {
            if show_time {
                eprintln!(
                    "[firefly] compile {:.2} ms, run {:.2} ms",
                    compile_time.as_secs_f64() * 1e3,
                    rt.as_secs_f64() * 1e3
                );
            }
        }
        Err(_) => {
            eprintln!("error: the program crashed");
            exit(1);
        }
    }
    drop(compiled);
}
