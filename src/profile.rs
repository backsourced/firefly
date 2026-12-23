//! `firefly profile`: build the program as usual, run it, and show where its time went. The
//! samples come from rt/src/sampler.rs, which writes one line per different stack.

use crate::{debuginfo, driver};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::Ordering;

pub const HELP: &str = "\
firefly profile [file] [options] [-- program arguments]
  Runs the program at its normal speed, looks some hundred times per second where it is, and shows the
  functions and lines that take the time. Ctrl+C ends a program that runs forever, and the result is
  shown then.

  --seconds N     stop after N seconds
  --flame FILE    also write a page that shows which function called which (a flame graph)
  --exact         count every call instead; the program runs slower, small functions most of all
";

struct Frame<'a> {
    name: &'a str,
    /// empty for the runtime and the system's libraries
    file: &'a str,
    line: u32,
}

struct Stack<'a> {
    count: usize,
    /// innermost first
    frames: Vec<Frame<'a>>,
}

fn read(text: &str) -> Vec<Stack<'_>> {
    let frame = |f| -> Option<Frame> {
        let f: &str = f;
        let mut p = f.rsplitn(3, '|');
        let line = p.next()?.parse().ok()?;
        let file = p.next()?;
        Some(Frame { name: p.next()?, file, line })
    };
    let one = |l| -> Option<Stack> {
        let l: &str = l;
        let mut p = l.split('\t');
        // (`ff_rem` and the like are small helpers of the generated C, part of the function around them)
        let helper = |f: &Frame| f.file.is_empty() && f.name.starts_with("ff_");
        Some(Stack { count: p.next()?.parse().ok()?, frames: p.filter_map(frame).filter(|f| !helper(f)).collect() })
    };
    text.lines().skip(1).filter_map(one).collect()
}

fn is_std(file: &str) -> bool {
    file.ends_with("<std>")
}

/// What the runtime was doing, from its functions inside the innermost one of the program.
fn runtime_part(inner: &[Frame]) -> String {
    let has = |parts: &[&str]| inner.iter().any(|f| parts.iter().any(|p| f.name.contains(p)));
    // (allocation comes first: new memory may have to wait for the collector, which has functions of
    // its own below)
    if has(&["gc::collect", "gc::mark", "gc::sweep", "gc::Heap::mark", "gc::Heap::sweep", "::mark_", "::sweep", "firefly_gc_"]) {
        return "(garbage collector)".into();
    }
    if has(&["gc::", "firefly_alloc", "_alloc", "malloc", "calloc", "mmap"]) {
        return "(getting memory)".into();
    }
    // the function that the program called
    let called = inner.iter().rev().filter(|f| !f.name.contains("::")).find_map(|f| f.name.strip_prefix("firefly_"));
    if let Some(n) = called {
        return format!("(runtime: {})", n.split('.').next().unwrap_or(n).replace('_', " "));
    }
    match inner.first() {
        Some(f) if f.name != "?" && !f.name.contains("::") => {
            // `__memcpy_avx512_unaligned_erms` is memcpy
            let n = f.name.trim_start_matches('_').trim_start_matches("GI_").trim_start_matches('_').trim_start_matches("libc_");
            let end = ["_avx", "_sse", "_evex", "_unaligned", "_erms", "_generic", "@"].iter().filter_map(|x| n.find(x)).min().unwrap_or(n.len());
            format!("(system: {})", &n[..end])
        }
        _ => {
            // a Rust function: `firefly_rt::text::join_into` is `join into`
            let n = inner.iter().rev().find(|f| f.name.contains("::")).map_or("", |f| f.name.split('<').next().unwrap_or(""));
            let n = n.rsplit("::").find(|p| !p.is_empty() && !p.starts_with('{')).unwrap_or("");
            if n.is_empty() { "(runtime)".into() } else { format!("(runtime: {})", n.replace('_', " ")) }
        }
    }
}

/// The stack as the program sees it: names from the outside in.
fn path(s: &Stack) -> Vec<String> {
    let first = s.frames.iter().position(|f| !f.file.is_empty());
    let mut v: Vec<String> = s.frames.iter().filter(|f| !f.file.is_empty()).rev().map(|f| f.name.to_string()).collect();
    match first {
        None => v.push("(threads of the runtime)".into()),
        Some(0) => {}
        Some(n) => v.push(runtime_part(&s.frames[..n])),
    }
    v
}

fn report(stacks: &[Stack], lost: usize, wall: f64) -> String {
    let all: usize = stacks.iter().map(|s| s.count).sum();
    if all == 0 {
        return format!("\nThe program took {wall:.3} s and used too little processor time to show anything.\n");
    }
    let mut own: HashMap<String, usize> = HashMap::new();
    let mut total: HashMap<String, usize> = HashMap::new();
    let mut lines: HashMap<(String, u32), usize> = HashMap::new();
    for s in stacks {
        let p = path(s);
        *own.entry(p.last().unwrap().clone()).or_default() += s.count;
        for n in p.iter().collect::<HashSet<_>>() {
            *total.entry(n.clone()).or_default() += s.count;
        }
        if let Some(f) = s.frames.iter().find(|f| !f.file.is_empty() && !is_std(f.file)) {
            *lines.entry((f.file.to_string(), f.line)).or_default() += s.count;
        }
    }
    let share = |n: usize| format!("{:.1}%", 100.0 * n as f64 / all as f64);
    let mut rows: Vec<(&String, usize, usize)> = total.iter().map(|(n, t)| (n, own.get(n).copied().unwrap_or(0), *t)).collect();
    rows.sort_by(|a, b| (b.1, b.2, a.0).cmp(&(a.1, a.2, b.0)));
    let shown = rows.iter().filter(|r| r.1 * 200 >= all || r.2 * 20 >= all).take(30);
    let mut t = format!("\nThe program took {wall:.3} s. {all} samples:\n\n{:>7} {:>7}  function\n", "itself", "in all");
    for (n, o, a) in shown {
        t.push_str(&format!("{:>7} {:>7}  {n}\n", share(*o), share(*a)));
    }
    let mut hot: Vec<_> = lines.into_iter().collect();
    hot.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    let here = std::env::current_dir().ok().and_then(|d| d.canonicalize().ok()).map(|d| driver::display_path(&d)).unwrap_or_default();
    let mut texts: HashMap<String, Vec<String>> = HashMap::new();
    t.push_str("\n        line\n");
    for ((file, line), n) in hot.into_iter().filter(|h| h.1 * 100 >= all).take(12) {
        let text = texts.entry(file.clone()).or_insert_with(|| std::fs::read_to_string(&file).unwrap_or_default().lines().map(String::from).collect());
        let src = text.get(line.saturating_sub(1) as usize).map_or("", |l| l.trim());
        let name = file.strip_prefix(&here).map(|f| f.trim_start_matches(['/', '\\'])).unwrap_or(&file);
        t.push_str(&format!("{:>7}  {name}:{line}  {src}\n", share(n)));
    }
    t.push_str("\n\"itself\" leaves out the functions it calls; \"in all\" includes them. Lines include the library calls on them.\n");
    if lost > 0 {
        t.push_str(&format!("(the last {lost} samples did not fit any more)\n"));
    }
    t
}

#[derive(Default)]
struct Node {
    count: usize,
    kids: BTreeMap<String, Node>,
}

impl Node {
    fn write(&self, name: &str, out: &mut String) {
        out.push_str(&format!("[{},{}", crate::minijson::s(name).dump(), self.count));
        for (n, k) in &self.kids {
            out.push(',');
            k.write(n, out);
        }
        out.push(']');
    }
}

/// A page without anything from the network: a box per function, as wide as its share of the time,
/// standing on the function that called it.
fn flame(stacks: &[Stack], title: &str) -> String {
    let mut root = Node::default();
    for s in stacks {
        root.count += s.count;
        let mut at = &mut root;
        for n in path(s) {
            at = at.kids.entry(n).or_default();
            at.count += s.count;
        }
    }
    let mut data = String::new();
    root.write("everything", &mut data);
    let title = title.replace('&', "&amp;").replace('<', "&lt;");
    include_str!("flame.html").replace("{{TITLE}}", &title).replace("{{DATA}}", &data.replace('<', "\\u003c"))
}

pub fn run(rest: &[String], entry: impl Fn(Option<&String>) -> Result<PathBuf, String>) -> Result<ExitCode, String> {
    let (own, args): (&[String], &[String]) = match rest.iter().position(|a| a == "--") {
        Some(i) => (&rest[..i], &rest[i + 1..]),
        None => (rest, &[]),
    };
    let (mut file, mut secs, mut page, mut exact) = (None, None, None, false);
    let mut i = 0;
    while i < own.len() {
        let name = own[i].as_str();
        let mut value = |what: &str| {
            i += 1;
            own.get(i).cloned().ok_or(format!("{name} needs {what}"))
        };
        match name {
            "--help" | "-h" => {
                print!("{HELP}");
                return Ok(ExitCode::SUCCESS);
            }
            "--exact" => exact = true,
            "--seconds" => {
                let v = value("a number")?;
                secs = Some(v.parse::<f64>().ok().filter(|s| *s > 0.0).ok_or(format!("--seconds needs a number, not '{v}'"))?);
            }
            "--flame" => page = Some(value("a file name")?),
            a if a.starts_with('-') => return Err(format!("unknown option {a} (arguments for the program go behind `--`)")),
            _ if file.is_some() => return Err("one program at a time (arguments for the program go behind `--`)".into()),
            _ => file = Some(name.to_string()),
        }
        i += 1;
    }
    if exact && (page.is_some() || secs.is_some()) {
        return Err("--exact does not go together with --flame or --seconds".into());
    }
    let input = entry(file.as_ref())?;
    if exact { &debuginfo::PROFILE } else { &debuginfo::SAMPLE }.store(true, Ordering::Relaxed);
    let tmp = std::env::temp_dir().join(format!("firefly-profile-{}", std::process::id()));
    let exe = driver::exe_path(tmp.clone());
    let prog = driver::compile_file(&input)?;
    driver::build_program(&prog, &exe, driver::Backend::C, false)?;
    let samples = tmp.with_extension("samples");
    let mut c = std::process::Command::new(&exe);
    c.args(args);
    if !exact {
        c.env("FIREFLY_PROFILE_OUT", &samples);
        if let Some(s) = secs {
            c.env("FIREFLY_PROFILE_SECS", s.to_string());
        }
        // Ctrl+C ends the program, and then this shows the result
        #[cfg(unix)]
        {
            extern "C" {
                fn signal(signal: i32, handler: usize) -> usize;
            }
            unsafe { signal(2, 1) };
        }
        #[cfg(windows)]
        {
            extern "system" {
                fn SetConsoleCtrlHandler(f: usize, add: i32) -> i32;
            }
            unsafe { SetConsoleCtrlHandler(0, 1) };
        }
    }
    if let Some(d) = driver::canonical(&input).ok().and_then(|p| p.parent().map(Path::to_path_buf)) {
        c.env("FIREFLY_PROGRAM_DIR", d);
    }
    let t = std::time::Instant::now();
    let st = c.status();
    let wall = t.elapsed().as_secs_f64();
    let text = std::fs::read_to_string(&samples);
    // (macOS keeps the names in a folder next to the program)
    for p in [&exe, &samples] {
        let _ = std::fs::remove_file(p);
    }
    let _ = std::fs::remove_dir_all(tmp.with_extension("dSYM"));
    let st = st.map_err(|e| format!("cannot run the profiled program: {e}"))?;
    if !exact {
        let text = text.map_err(|_| "the program ended without leaving a profile".to_string())?;
        let stacks = read(&text);
        let lost = text.lines().next().and_then(|l| l.strip_prefix("lost ")?.parse().ok()).unwrap_or(0);
        eprint!("{}", report(&stacks, lost, wall));
        if let Some(p) = page {
            std::fs::write(&p, flame(&stacks, &input.display().to_string())).map_err(|e| format!("cannot write '{p}': {e}"))?;
            eprintln!("flame graph: {p}");
        }
    }
    Ok(ExitCode::from(st.code().unwrap_or(1) as u8))
}
