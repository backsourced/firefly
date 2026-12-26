//! `firefly test` and `firefly bench`.
//!
//! Each file with `test` blocks becomes one program (`driver::test_program`) that runs the tests
//! whose numbers it is given. It marks on both of its outputs where a test starts and how it ended,
//! so what a test printed can be shown with it. When a test ends the whole process, or takes too
//! long, that test has failed and a new process goes on with the next one. Files run in parallel.

use crate::driver::{self, Blocks};
use crate::project;
use std::collections::{BTreeMap, HashMap};
use std::io::{IsTerminal, Read};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const MARK: &str = "\u{1}firefly ";

pub const HELP: &str = "\
firefly test [files or folders] [options]
  Runs the `test \"name\" { }` blocks and `void test_name()` functions of the files. Without files:
  everything in tests/, and the files in src/ that have tests. A file in tests/ without any is run
  as a program, and its output compared with NAME.expected when there is one.

  --filter TEXT     only tests with TEXT in their name (more than one: any of them)
  --list            show the names, run nothing
  --fail-fast       stop after the first failure
  --timeout SECS    how long one test may take (default 60)
  --jobs N          how many files to test at the same time (default: one per processor)
  --show-output     show what passing tests print, too
  --coverage        say which lines of the project no test runs
  --lcov FILE       write the coverage in the LCOV format, for other tools
  --junit FILE      write the results as JUnit XML, for build servers
  --sandbox, --allow-read=PATH ...   limit what the tests can reach, as for `firefly run`
";

pub const BENCH_HELP: &str = "\
firefly bench [files or folders] [options]
  Measures the `bench \"name\" { }` blocks of the files, compiled like `firefly build`. Without
  files: everything in benches/, tests/ and src/.

  --filter TEXT     only benchmarks with TEXT in their name (more than one: any of them)
  --list            show the names, run nothing
  --save FILE       keep the results
  --compare FILE    show the difference to results kept before
";

#[derive(Default)]
struct Options {
    files: Vec<PathBuf>,
    filter: Vec<String>,
    list: bool,
    fail_fast: bool,
    show_output: bool,
    timeout: Option<Duration>,
    jobs: usize,
    coverage: bool,
    lcov: Option<PathBuf>,
    junit: Option<PathBuf>,
    save: Option<PathBuf>,
    compare: Option<PathBuf>,
    limits: crate::Limits,
}

fn options(args: &[String], bench: bool) -> Result<Options, String> {
    let mut o = Options { jobs: std::thread::available_parallelism().map_or(4, |n| n.get()), ..Default::default() };
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        i += 1;
        if !bench && o.limits.option(a)? {
            continue;
        }
        let (name, inline) = match a.split_once('=') {
            Some((n, v)) if a.starts_with("--") => (n, Some(v.to_string())),
            _ => (a, None),
        };
        let mut value = |what: &str| -> Result<String, String> {
            if let Some(v) = &inline {
                return Ok(v.clone());
            }
            i += 1;
            args.get(i - 1).cloned().ok_or(format!("{name} needs {what}"))
        };
        match name {
            "--filter" | "-f" => o.filter.push(value("a text")?.to_lowercase()),
            "--list" => o.list = true,
            "--fail-fast" if !bench => o.fail_fast = true,
            "--show-output" if !bench => o.show_output = true,
            "--timeout" if !bench => {
                let v = value("a number of seconds")?;
                let secs: f64 = v.parse().ok().filter(|s| *s > 0.0 && *s < 1e9).ok_or(format!("--timeout needs a number of seconds, not '{v}'"))?;
                o.timeout = Some(Duration::from_secs_f64(secs));
            }
            "--jobs" | "-j" if !bench => {
                let v = value("a number")?;
                o.jobs = v.parse().ok().filter(|n| *n > 0).ok_or(format!("--jobs needs a number of at least 1, not '{v}'"))?;
            }
            "--coverage" if !bench => o.coverage = true,
            "--lcov" if !bench => {
                o.lcov = Some(value("a file name")?.into());
                o.coverage = true;
            }
            "--junit" if !bench => o.junit = Some(value("a file name")?.into()),
            "--save" if bench => o.save = Some(value("a file name")?.into()),
            "--compare" if bench => o.compare = Some(value("a file name")?.into()),
            _ if a.starts_with('-') => return Err(format!("unknown option {a} (see `firefly {} --help`)", if bench { "bench" } else { "test" })),
            _ => {
                let p = PathBuf::from(a);
                if !p.exists() {
                    return Err(format!("there is no file or folder '{a}' (to choose by name, write `--filter {a}`)"));
                }
                o.files.push(p);
            }
        }
    }
    Ok(o)
}

/// Every `.ffx` file under `dir`, sorted.
fn sources(dir: &Path, out: &mut Vec<PathBuf>) {
    let mut es: Vec<PathBuf> = std::fs::read_dir(dir).into_iter().flatten().flatten().map(|e| e.path()).collect();
    es.sort();
    for p in es {
        let name = p.file_name().unwrap_or_default().to_string_lossy().into_owned();
        if name.starts_with('.') || matches!(name.as_str(), "build" | "dist" | "target" | "node_modules") {
            continue;
        }
        if p.is_dir() {
            sources(&p, out);
        } else if p.extension().is_some_and(|e| e == "ffx") {
            out.push(p);
        }
    }
}

struct TestFile {
    path: PathBuf,
    /// as shown
    name: String,
    /// (number in the file, name)
    tests: Vec<(usize, String)>,
    /// no tests: the file is run as a program
    whole: bool,
    error: Option<String>,
}

/// The files that were asked for, with their tests.
fn find(o: &Options, bench: bool) -> Result<Vec<TestFile>, String> {
    // (file, was it named itself)
    let mut files: Vec<(PathBuf, bool)> = Vec::new();
    let add = |dir: &Path, files: &mut Vec<(PathBuf, bool)>| {
        let mut v = Vec::new();
        sources(dir, &mut v);
        files.extend(v.into_iter().map(|p| (p, false)));
    };
    if o.files.is_empty() {
        let Some((root, m)) = project::find_project(Path::new(".")) else {
            return Err(format!("no firefly.toml here; name the files, like `firefly {} math.ffx`", if bench { "bench" } else { "test" }));
        };
        // from the project's folder down, shown relative to where we are when that is the same
        let here = std::fs::canonicalize(".").ok() == std::fs::canonicalize(&root).ok();
        let at = |d: &str| if here { PathBuf::from(d) } else { root.join(d) };
        let mut dirs = vec!["benches".to_string(), "tests".into(), "src".into()];
        if !bench {
            dirs.remove(0);
        }
        let main = Path::new(&m.main).components().next().map(|c| c.as_os_str().to_string_lossy().into_owned()).unwrap_or_default();
        dirs.extend(["shared", "client", "server"].map(String::from));
        if !dirs.contains(&main) && root.join(&main).is_dir() {
            dirs.push(main);
        }
        dirs.iter().for_each(|d| add(&at(d), &mut files));
    } else {
        for f in &o.files {
            if f.is_dir() {
                add(f, &mut files);
            } else {
                files.push((f.clone(), true));
            }
        }
    }
    let mut out = Vec::new();
    for (path, named) in files {
        let name = path.display().to_string();
        let src = match std::fs::read_to_string(&path) {
            Ok(s) => s,
            Err(e) => {
                out.push(TestFile { path, name, tests: vec![], whole: false, error: Some(format!("cannot read this file: {e}")) });
                continue;
            }
        };
        // most files of a program have no tests: look before parsing
        let maybe = ["test", "bench"].iter().any(|w| src.contains(w));
        let (tests, benches) = match if maybe { driver::test_names(&src) } else { Ok(Default::default()) } {
            Ok(t) => t,
            Err(es) => {
                let text = crate::error::render_all(&[(name.clone(), src)], es);
                out.push(TestFile { path, name, tests: vec![], whole: false, error: Some(text) });
                continue;
            }
        };
        let in_tests = path.components().rev().skip(1).any(|c| c.as_os_str() == "tests");
        let all = if bench { benches } else { tests };
        let whole = !bench && all.is_empty() && (named || (in_tests && driver::has_statements(&src)));
        let wanted = |n: &str| o.filter.is_empty() || o.filter.iter().any(|f| n.to_lowercase().contains(f));
        let stem = path.file_stem().unwrap_or_default().to_string_lossy().into_owned();
        if whole && !wanted(&stem) {
            continue;
        }
        let tests: Vec<(usize, String)> = all.into_iter().enumerate().filter(|(_, n)| wanted(n)).collect();
        if whole || !tests.is_empty() {
            out.push(TestFile { path, name, tests, whole, error: None });
        }
    }
    Ok(out)
}

#[derive(Clone, Debug)]
enum End {
    Ok,
    Skip(String),
    /// message, stack trace
    Fail(String, Vec<(String, String, u32)>),
    /// rounds, nanoseconds per round of each measurement
    Bench(Vec<f64>),
}

struct Done {
    name: String,
    end: End,
    ns: u64,
    output: String,
}

/// `name (file:line)` of a stack trace.
fn frames(trace: &str) -> Vec<(String, String, u32)> {
    let one = |l: &str| {
        let (name, at) = l.strip_suffix(')')?.rsplit_once(" (")?;
        let (file, line) = at.rsplit_once(':')?;
        Some((name.to_string(), file.to_string(), line.parse().ok()?))
    };
    trace.lines().filter_map(one).filter(|f| f.1 != "std").collect()
}

/// Undo `repr`.
fn unquote(s: &str) -> String {
    let mut out = String::new();
    let inner = s.strip_prefix('"').and_then(|s| s.strip_suffix('"')).unwrap_or(s);
    let mut cs = inner.chars();
    while let Some(c) = cs.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match cs.next() {
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('r') => out.push('\r'),
            Some('0') => out.push('\0'),
            Some(c) => out.push(c),
            None => {}
        }
    }
    out
}

#[derive(Default)]
struct Pipes {
    out: Vec<u8>,
    err: Vec<u8>,
    /// how many outputs are at their end
    closed: usize,
}

/// What a test printed: the part of `text` after its start mark, up to the next mark.
fn part(text: &str, test: usize) -> String {
    let start = format!("{MARK}start {test}\n");
    let Some(i) = text.find(&start) else { return String::new() };
    let rest = &text[i + start.len()..];
    rest[..rest.find(MARK).unwrap_or(rest.len())].to_string()
}

struct Run<'a> {
    program: Vec<String>,
    env: Vec<(String, String)>,
    timeout: Duration,
    stop: &'a AtomicBool,
}

/// Start `run`, collect its outputs, and end it when nothing was marked for `timeout`. Returns the
/// outputs and why it ended: its exit code, or None when it was stopped.
fn watch(run: &Run) -> Result<(String, String, Option<std::process::ExitStatus>), String> {
    let mut cmd = Command::new(&run.program[0]);
    cmd.args(&run.program[1..]).envs(run.env.iter().cloned()).stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let mut child = cmd.spawn().map_err(|e| format!("cannot start the test program: {e}"))?;
    let pipes = Arc::new(Mutex::new(Pipes::default()));
    let read = |mut r: Box<dyn Read + Send>, first: bool| {
        let pipes = pipes.clone();
        std::thread::spawn(move || {
            let mut buf = vec![0u8; 1 << 16];
            while let Ok(n) = r.read(&mut buf) {
                if n == 0 {
                    break;
                }
                let mut p = pipes.lock().unwrap();
                if first { &mut p.out } else { &mut p.err }.extend_from_slice(&buf[..n]);
            }
            pipes.lock().unwrap().closed += 1;
        });
    };
    read(Box::new(child.stdout.take().unwrap()), true);
    read(Box::new(child.stderr.take().unwrap()), false);
    let count = |b: &[u8]| b.windows(MARK.len()).filter(|w| *w == MARK.as_bytes()).count();
    let (mut seen, mut scanned) = (0, 0);
    let mut since = Instant::now();
    let mut nap = Duration::from_micros(500);
    let status = loop {
        if let Some(s) = child.try_wait().map_err(|e| e.to_string())? {
            break Some(s);
        }
        {
            let p = pipes.lock().unwrap();
            if p.out.len() > scanned {
                let n = count(&p.out[scanned.saturating_sub(MARK.len() - 1)..]);
                scanned = p.out.len();
                if n > 0 {
                    seen += n;
                    since = Instant::now();
                }
            }
        }
        // (the first one includes compiling the program)
        let limit = if seen == 0 { run.timeout.max(Duration::from_secs(60)) } else { run.timeout };
        if since.elapsed() > limit || run.stop.load(Ordering::Relaxed) {
            let _ = child.kill();
            let _ = child.wait();
            break None;
        }
        std::thread::sleep(nap);
        nap = (nap * 2).min(Duration::from_millis(10));
    };
    // a program the test started may still hold the outputs: don't wait for it forever
    let t = Instant::now();
    while pipes.lock().unwrap().closed < 2 && t.elapsed() < Duration::from_secs(2) {
        std::thread::sleep(Duration::from_millis(1));
    }
    let p = pipes.lock().unwrap();
    Ok((String::from_utf8_lossy(&p.out).into_owned(), String::from_utf8_lossy(&p.err).into_owned(), status))
}

fn why_ended(s: &std::process::ExitStatus) -> String {
    #[cfg(unix)]
    {
        use std::os::unix::process::ExitStatusExt;
        if let Some(n) = s.signal() {
            return format!("the program was ended by signal {n}");
        }
    }
    match s.code() {
        Some(c) => format!("the program ended in the middle of the test (exit code {c})"),
        None => "the program ended in the middle of the test".into(),
    }
}

/// Run the tests of one file. `program`: how to start it; `cover`: a fresh file name for the counts.
fn run_file(f: &TestFile, program: &[String], o: &Options, stop: &AtomicBool, cover: &dyn Fn() -> Option<PathBuf>) -> Vec<Done> {
    let timeout = o.timeout.unwrap_or(Duration::from_secs(60));
    let mut done: Vec<Done> = Vec::new();
    let mut todo: Vec<(usize, String)> = f.tests.clone();
    let start = |only: String| {
        let mut env = vec![("FIREFLY_TEST_ONLY".to_string(), only)];
        if let Some(c) = cover() {
            env.push(("FIREFLY_COVERAGE".into(), c.display().to_string()));
        }
        watch(&Run { program: program.to_vec(), env, timeout, stop })
    };
    if f.whole {
        let t = Instant::now();
        let end = match start(String::new()) {
            Err(e) => (End::Fail(e, vec![]), String::new()),
            Ok((_, _, None)) => (End::Fail(format!("took longer than {} seconds", timeout.as_secs_f64()), vec![]), String::new()),
            Ok((out, err, Some(s))) if !s.success() => (End::Fail(if err.trim().is_empty() { why_ended(&s) } else { err.trim().to_string() }, vec![]), out),
            Ok((out, _, _)) => {
                let exp = f.path.with_extension("expected");
                match std::fs::read_to_string(&exp) {
                    Ok(want) if want.replace("\r\n", "\n") != out => (End::Fail(difference(&want, &out, &exp), vec![]), String::new()),
                    _ => (End::Ok, out),
                }
            }
        };
        let name = f.path.file_stem().unwrap_or_default().to_string_lossy().into_owned();
        return vec![Done { name, end: end.0, ns: t.elapsed().as_nanos() as u64, output: end.1 }];
    }
    while !todo.is_empty() && !stop.load(Ordering::Relaxed) {
        let only = todo.iter().map(|t| t.0.to_string()).collect::<Vec<_>>().join(",");
        let (out, err, status) = match start(only) {
            Ok(x) => x,
            Err(e) => {
                done.push(Done { name: String::new(), end: End::Fail(e, vec![]), ns: 0, output: String::new() });
                return done;
            }
        };
        let mut current: Option<usize> = None;
        let mut started = false;
        for l in out.split(MARK).skip(1) {
            let l = l.split('\n').next().unwrap_or("");
            let (word, rest) = l.split_once(' ').unwrap_or((l, ""));
            if word == "start" {
                started = true;
                current = rest.parse().ok();
                continue;
            }
            let Some(n) = current else { continue };
            let mut fields = rest.split('\t');
            let ns = fields.next().and_then(|x| x.parse().ok()).unwrap_or(0);
            let end = match word {
                "ok" => End::Ok,
                "skip" => End::Skip(unquote(fields.next().unwrap_or(""))),
                "bench" => End::Bench(fields.next().unwrap_or("").split(',').filter_map(|x| x.parse().ok()).collect()),
                "fail" => {
                    let msg = unquote(fields.next().unwrap_or(""));
                    End::Fail(msg, frames(&unquote(fields.next().unwrap_or(""))))
                }
                _ => continue,
            };
            current = None;
            let Some(i) = todo.iter().position(|t| t.0 == n) else { continue };
            let name = todo.remove(i).1;
            done.push(Done { name, end, ns, output: part(&out, n) + &part(&err, n) });
        }
        if stop.load(Ordering::Relaxed) {
            break;
        }
        if let Some(n) = current {
            // it ended, or was stopped, during this test
            let Some(i) = todo.iter().position(|t| t.0 == n) else { break };
            let name = todo.remove(i).1;
            let msg = match &status {
                None => format!("took longer than {} seconds (`--timeout` changes this limit)", timeout.as_secs_f64()),
                Some(s) => why_ended(s),
            };
            done.push(Done { name, end: End::Fail(msg, vec![]), ns: 0, output: part(&out, n) + &part(&err, n) });
        } else if !started || !todo.is_empty() {
            // it did not compile, or failed before the first test
            let text = match &status {
                None => "did not get to its first test in time".to_string(),
                Some(_) if !err.trim().is_empty() => err.replace(MARK, "").trim().to_string(),
                Some(s) => why_ended(s),
            };
            done.push(Done { name: String::new(), end: End::Fail(text, vec![]), ns: 0, output: String::new() });
            break;
        }
    }
    done
}

/// The first line that differs, with both versions.
fn difference(want: &str, got: &str, file: &Path) -> String {
    let (w, g): (Vec<&str>, Vec<&str>) = (want.lines().collect(), got.lines().collect());
    let at = (0..w.len().max(g.len())).find(|&i| w.get(i) != g.get(i));
    let Some(i) = at else { return format!("the output differs from {} in its line ends", file.display()) };
    let show = |l: Option<&&str>| l.map_or("(nothing more)".to_string(), |l| l.to_string());
    format!("the output differs from {} in line {}\n  expected: {}\n  printed:  {}", file.display(), i + 1, show(w.get(i)), show(g.get(i)))
}

struct Paint(bool);

impl Paint {
    fn new() -> Self {
        Paint(std::io::stdout().is_terminal() && std::env::var_os("NO_COLOR").is_none())
    }
    fn by(&self, code: &str, s: &str) -> String {
        if self.0 {
            format!("\x1b[{code}m{s}\x1b[0m")
        } else {
            s.to_string()
        }
    }
}

fn duration(ns: f64) -> String {
    let (v, unit) = match ns {
        n if n < 1e3 => (n, "ns"),
        n if n < 1e6 => (n / 1e3, "us"),
        n if n < 1e9 => (n / 1e6, "ms"),
        n => (n / 1e9, "s"),
    };
    let digits = if v < 10.0 { 2 } else if v < 100.0 { 1 } else { 0 };
    format!("{v:.digits$} {unit}")
}

fn indent(text: &str, by: &str, most: usize) -> String {
    let n = text.lines().count();
    let mut s: String = text.lines().take(most).map(|l| format!("{by}{l}\n")).collect();
    if n > most {
        s.push_str(&format!("{by}... {} more lines\n", n - most));
    }
    s
}

/// The results of one file as text.
fn report(f: &TestFile, done: &[Done], o: &Options, paint: &Paint) -> String {
    let mut s = format!("{}\n", paint.by("1", &f.name));
    let width = done.iter().map(|d| d.name.chars().count()).max().unwrap_or(0).min(60);
    for d in done {
        let time = if d.ns > 0 { format!("  {}", paint.by("2", &duration(d.ns as f64))) } else { String::new() };
        let pad = " ".repeat(width.saturating_sub(d.name.chars().count()));
        match &d.end {
            End::Ok | End::Bench(_) => {
                s.push_str(&format!("  {}    {}{pad}{time}\n", paint.by("32", "ok"), d.name));
                if o.show_output {
                    s.push_str(&indent(&d.output, "          ", usize::MAX));
                }
            }
            End::Skip(why) => s.push_str(&format!("  {}  {}: {why}\n", paint.by("33", "skip"), d.name)),
            End::Fail(msg, trace) => {
                if d.name.is_empty() {
                    // the file as a whole
                    s.push_str(&format!("  {}\n{}", paint.by("31", "FAIL"), indent(msg, "        ", 60)));
                    continue;
                }
                s.push_str(&format!("  {}  {}{pad}{time}\n", paint.by("31", "FAIL"), d.name));
                s.push_str(&indent(msg, "        ", 40));
                s.push_str(&place(f, trace));
                if !d.output.trim().is_empty() {
                    s.push_str("        it printed:\n");
                    s.push_str(&indent(&d.output, "          ", 40));
                }
            }
        }
    }
    s
}

/// Where an error came from, with the line of the test itself.
fn place(f: &TestFile, trace: &[(String, String, u32)]) -> String {
    let full = |p: &Path| std::fs::canonicalize(p).unwrap_or(p.to_path_buf());
    let (me, here) = (full(&f.path), full(Path::new(".")));
    let mut s = String::new();
    for (name, file, line) in trace.iter().take(8) {
        let path = full(Path::new(file));
        let own = path == me;
        let shown = if own { f.name.clone() } else { path.strip_prefix(&here).unwrap_or(&path).display().to_string() };
        let block = ["__test_", "__before_", "__after_", "__bench_"].iter().any(|p| name.starts_with(p));
        let last = own && (block || name.starts_with("test_"));
        if last || name == "main" {
            s.push_str(&format!("        at {shown}:{line}\n"));
        } else {
            s.push_str(&format!("        at {name} ({shown}:{line})\n"));
        }
        if let Ok(text) = std::fs::read_to_string(&path) {
            if let Some(l) = text.lines().nth((*line as usize).saturating_sub(1)) {
                s.push_str(&format!("          {line} | {}\n", l.trim()));
            }
        }
        if last {
            break;
        }
    }
    s
}

fn xml(s: &str) -> String {
    let mut t = String::new();
    for c in s.chars() {
        match c {
            '<' => t.push_str("&lt;"),
            '>' => t.push_str("&gt;"),
            '&' => t.push_str("&amp;"),
            '"' => t.push_str("&quot;"),
            '\n' | '\t' => t.push(c),
            c if (c as u32) < 32 || c as u32 == 0xFFFE || c as u32 == 0xFFFF => t.push('?'),
            c => t.push(c),
        }
    }
    t
}

fn junit(all: &[(&TestFile, Vec<Done>)]) -> String {
    let mut s = String::from("<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<testsuites>\n");
    for (f, done) in all {
        let failed = done.iter().filter(|d| matches!(d.end, End::Fail(..))).count();
        let skipped = done.iter().filter(|d| matches!(d.end, End::Skip(_))).count();
        let secs = done.iter().map(|d| d.ns).sum::<u64>() as f64 / 1e9;
        s.push_str(&format!("  <testsuite name=\"{}\" tests=\"{}\" failures=\"{failed}\" skipped=\"{skipped}\" time=\"{secs:.6}\">\n", xml(&f.name), done.len()));
        for d in done {
            let name = if d.name.is_empty() { "(the whole file)" } else { &d.name };
            s.push_str(&format!("    <testcase classname=\"{}\" name=\"{}\" time=\"{:.6}\"", xml(&f.name), xml(name), d.ns as f64 / 1e9));
            match &d.end {
                End::Fail(msg, trace) => {
                    let first = msg.lines().next().unwrap_or("");
                    s.push_str(&format!(">\n      <failure message=\"{}\">{}\n{}</failure>\n    </testcase>\n", xml(first), xml(msg), xml(&place(f, trace))));
                }
                End::Skip(why) => s.push_str(&format!(">\n      <skipped message=\"{}\"/>\n    </testcase>\n", xml(why))),
                _ => s.push_str("/>\n"),
            }
        }
        s.push_str("  </testsuite>\n");
    }
    s + "</testsuites>\n"
}

/// `1-3, 7` for the lines `missed` of the counted lines `all` (sorted): counted lines that follow
/// each other are one range, whatever lies between them.
fn ranges(all: &[(u32, u64)]) -> String {
    let mut v: Vec<(u32, u32)> = Vec::new();
    let mut open = false;
    for &(l, n) in all {
        if n > 0 {
            open = false;
        } else if open {
            v.last_mut().unwrap().1 = l;
        } else {
            v.push((l, l));
            open = true;
        }
    }
    let mut parts: Vec<String> = v.iter().take(12).map(|(a, b)| if a == b { a.to_string() } else { format!("{a}-{b}") }).collect();
    if v.len() > 12 {
        parts.push(format!("and {} more", v.len() - 12));
    }
    parts.join(", ")
}

/// Add up what the test programs counted. `<n>` holds a count per line, `<n>.lines` which line of
/// which file that is, `<n>.files` the names of the files.
fn read_coverage(dir: &Path) -> BTreeMap<PathBuf, BTreeMap<u32, u64>> {
    let mut all: BTreeMap<PathBuf, BTreeMap<u32, u64>> = BTreeMap::new();
    for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let p = e.path();
        if p.extension().is_none_or(|x| x != "lines") {
            continue;
        }
        let read = |p: PathBuf| std::fs::read_to_string(p).unwrap_or_default();
        let files: Vec<PathBuf> = read(p.with_extension("files")).lines().map(PathBuf::from).collect();
        let counts: Vec<u64> = read(p.with_extension("")).lines().map(|l| l.parse().unwrap_or(0)).collect();
        for (i, l) in read(p.clone()).lines().enumerate() {
            let Some((f, line)) = l.split_once(' ') else { continue };
            let (Some(f), Ok(line)) = (f.parse::<usize>().ok().and_then(|f| files.get(f)), line.parse()) else { continue };
            *all.entry(f.clone()).or_default().entry(line).or_default() += counts.get(i).copied().unwrap_or(0);
        }
    }
    all
}

fn coverage(dir: &Path, tested: &[TestFile], o: &Options, paint: &Paint) -> Result<(), String> {
    let canon = |p: &Path| std::fs::canonicalize(p).unwrap_or(p.to_path_buf());
    let mut all: BTreeMap<PathBuf, BTreeMap<u32, u64>> = BTreeMap::new();
    for (f, lines) in read_coverage(dir) {
        let a = all.entry(canon(&f)).or_default();
        for (l, n) in lines {
            *a.entry(l).or_default() += n;
        }
    }
    // the program's own files: not the tests, and not the packages it uses
    let first = tested.first().map(|f| canon(&f.path)).unwrap_or_default();
    let project = project::find_project(&first).map(|(r, _)| canon(&r));
    let root = project.clone().unwrap_or_else(|| first.parent().unwrap_or(Path::new("")).to_path_buf());
    let is_test = |p: &Path| p.strip_prefix(&root).is_ok_and(|r| r.components().any(|c| matches!(c.as_os_str().to_str(), Some("tests" | "benches"))));
    all.retain(|p, l| p.starts_with(&root) && !p.strip_prefix(&root).is_ok_and(|r| r.starts_with(".firefly")) && !is_test(p) && !l.is_empty());
    if let Some(root) = &project {
        // files that no test uses at all
        let mut v = Vec::new();
        sources(root, &mut v);
        for p in v.into_iter().filter(|p| !is_test(p)) {
            all.entry(p).or_default();
        }
    }
    let here = canon(Path::new("."));
    let show = |p: &Path| p.strip_prefix(&here).unwrap_or(p).display().to_string();
    let width = all.keys().map(|p| show(p).chars().count()).max().unwrap_or(0);
    println!("\n{}", paint.by("1", "coverage"));
    let (mut hit, mut total) = (0, 0);
    for (p, lines) in &all {
        let name = show(p);
        let pad = " ".repeat(width.saturating_sub(name.chars().count()));
        if lines.is_empty() {
            println!("  {name}{pad}      -  no test uses this file");
            continue;
        }
        let ran = lines.values().filter(|n| **n > 0).count();
        hit += ran;
        total += lines.len();
        let v: Vec<(u32, u64)> = lines.iter().map(|(l, n)| (*l, *n)).collect();
        let missed = if ran == v.len() { String::new() } else { format!("  not run: {}", ranges(&v)) };
        println!("  {name}{pad}  {:>4}%{missed}", percent(ran, v.len()));
    }
    println!("  {} of {total} lines ran ({}%)", hit, percent(hit, total));
    if let Some(f) = &o.lcov {
        let mut s = String::new();
        for (p, lines) in all.iter().filter(|x| !x.1.is_empty()) {
            s.push_str(&format!("TN:\nSF:{}\n", show(p)));
            for (l, n) in lines {
                s.push_str(&format!("DA:{l},{n}\n"));
            }
            let ran = lines.values().filter(|n| **n > 0).count();
            s.push_str(&format!("LF:{}\nLH:{ran}\nend_of_record\n", lines.len()));
        }
        std::fs::write(f, s).map_err(|e| format!("cannot write '{}': {e}", f.display()))?;
    }
    Ok(())
}

/// Rounded down, so that 100 means all of them.
fn percent(part: usize, of: usize) -> usize {
    if of == 0 { 100 } else { part * 100 / of }
}

pub fn test(args: &[String]) -> Result<ExitCode, String> {
    if args.iter().any(|a| a == "--help" || a == "-h") {
        print!("{HELP}");
        return Ok(ExitCode::SUCCESS);
    }
    let mut o = options(args, false)?;
    std::mem::take(&mut o.limits).set();
    let files = find(&o, false)?;
    if let Some(f) = files.first() {
        crate::packages::ensure(&f.path)?;
    }
    if files.is_empty() {
        println!("{}", if o.filter.is_empty() { "no tests found: write `test \"name\" { ... }` blocks in tests/NAME.ffx or next to the code" } else { "no test has such a name" });
        return Ok(if o.filter.is_empty() { ExitCode::SUCCESS } else { ExitCode::FAILURE });
    }
    if o.list {
        for f in &files {
            println!("{}", f.name);
            f.tests.iter().for_each(|t| println!("  {}", t.1));
        }
        return Ok(ExitCode::SUCCESS);
    }
    let t0 = Instant::now();
    let paint = Paint::new();
    let me = std::env::current_exe().map_err(|e| e.to_string())?.display().to_string();
    let cov = if o.coverage { Some(crate::scratch::folder("coverage")?) } else { None };
    let (next, runs, stop) = (AtomicUsize::new(0), AtomicUsize::new(0), AtomicBool::new(false));
    let results: Mutex<HashMap<usize, Vec<Done>>> = Mutex::new(HashMap::new());
    // printed in order, each as soon as those before it are there
    let printed = Mutex::new(0);
    std::thread::scope(|s| {
        for _ in 0..o.jobs.min(files.len()) {
            s.spawn(|| loop {
                let i = next.fetch_add(1, Ordering::Relaxed);
                let Some(f) = files.get(i) else { break };
                if stop.load(Ordering::Relaxed) {
                    break;
                }
                let done = match &f.error {
                    Some(e) => vec![Done { name: String::new(), end: End::Fail(e.clone(), vec![]), ns: 0, output: String::new() }],
                    None => {
                        let program = [me.as_str(), if f.whole { "__run-whole" } else { "__run-tests" }, &f.path.display().to_string()].map(String::from);
                        let cover = || cov.as_ref().map(|d| d.join(runs.fetch_add(1, Ordering::Relaxed).to_string()));
                        run_file(f, &program, &o, &stop, &cover)
                    }
                };
                if o.fail_fast && done.iter().any(|d| matches!(d.end, End::Fail(..))) {
                    stop.store(true, Ordering::Relaxed);
                }
                results.lock().unwrap().insert(i, done);
                let mut p = printed.lock().unwrap();
                while let Some(d) = results.lock().unwrap().get(&*p) {
                    print!("{}", report(&files[*p], d, &o, &paint));
                    *p += 1;
                }
            });
        }
    });
    let mut results = results.into_inner().unwrap();
    // after `--fail-fast`, some in the middle may be missing
    for i in printed.into_inner().unwrap()..files.len() {
        if let Some(d) = results.get(&i).filter(|d| !d.is_empty()) {
            print!("{}", report(&files[i], d, &o, &paint));
        }
    }
    let all: Vec<(&TestFile, Vec<Done>)> = files.iter().enumerate().filter_map(|(i, f)| Some((f, results.remove(&i)?))).collect();
    let count = |w: fn(&End) -> bool| all.iter().flat_map(|(_, d)| d).filter(|d| w(&d.end)).count();
    let (ok, failed, skipped) = (count(|e| matches!(e, End::Ok)), count(|e| matches!(e, End::Fail(..))), count(|e| matches!(e, End::Skip(_))));
    if let Some(f) = &o.junit {
        std::fs::write(f, junit(&all)).map_err(|e| format!("cannot write '{}': {e}", f.display()))?;
    }
    if let Some(d) = &cov {
        let r = coverage(d, &files, &o, &paint);
        let _ = std::fs::remove_dir_all(d);
        r?;
    }
    let mut text = vec![paint.by(if failed == 0 { "32" } else { "0" }, &format!("{ok} passed"))];
    text.push(paint.by(if failed > 0 { "31" } else { "0" }, &format!("{failed} failed")));
    if skipped > 0 {
        text.push(paint.by("33", &format!("{skipped} skipped")));
    }
    println!("\n{} in {}", text.join(", "), duration(t0.elapsed().as_nanos() as f64));
    Ok(if failed == 0 { ExitCode::SUCCESS } else { ExitCode::FAILURE })
}

/// The program behind `firefly test`: compile the file with its tests and run it.
pub fn run_program(path: &Path, whole: bool) -> Result<i32, String> {
    if !whole {
        driver::set_blocks(Blocks::Tests);
    }
    if let Some(to) = std::env::var_os("FIREFLY_COVERAGE") {
        driver::set_coverage(Some(to.into()));
    }
    let prog = driver::compile_file(path)?;
    if let Some(to) = std::env::var_os("FIREFLY_COVERAGE") {
        let names: String = prog.dbg.files.iter().map(|f| format!("{f}\n")).collect();
        let _ = std::fs::write(Path::new(&to).with_extension("files"), names);
    }
    driver::run_program(&prog, vec![])
}

fn median(v: &[f64]) -> f64 {
    let mut v = v.to_vec();
    v.sort_by(f64::total_cmp);
    match v.len() {
        0 => 0.0,
        n if n % 2 == 1 => v[n / 2],
        n => (v[n / 2 - 1] + v[n / 2]) / 2.0,
    }
}

pub fn bench(args: &[String]) -> Result<ExitCode, String> {
    if args.iter().any(|a| a == "--help" || a == "-h") {
        print!("{BENCH_HELP}");
        return Ok(ExitCode::SUCCESS);
    }
    let mut o = options(args, true)?;
    o.timeout = Some(Duration::from_secs(600));
    let files = find(&o, true)?;
    if files.is_empty() {
        println!("{}", if o.filter.is_empty() { "no benchmarks found: write `bench \"name\" { ... }` blocks in benches/NAME.ffx or next to the code" } else { "no benchmark has such a name" });
        return Ok(if o.filter.is_empty() { ExitCode::SUCCESS } else { ExitCode::FAILURE });
    }
    if o.list {
        for f in &files {
            println!("{}", f.name);
            f.tests.iter().for_each(|t| println!("  {}", t.1));
        }
        return Ok(ExitCode::SUCCESS);
    }
    // file, name, median nanoseconds
    let parse = |text: &str| -> HashMap<(String, String), f64> {
        let one = |l: &str| {
            let mut p = l.split('\t');
            Some(((p.next()?.to_string(), p.next()?.to_string()), p.next()?.parse().ok()?))
        };
        text.lines().filter_map(one).collect()
    };
    let before = match &o.compare {
        Some(f) => parse(&std::fs::read_to_string(f).map_err(|e| format!("cannot read '{}': {e} (`--save {}` makes it)", f.display(), f.display()))?),
        None => HashMap::new(),
    };
    let paint = Paint::new();
    let never = AtomicBool::new(false);
    let mut failed = false;
    let mut saved = String::from("# firefly bench: file, name, nanoseconds per round\n");
    driver::set_blocks(Blocks::Benches);
    for f in &files {
        if let Some(e) = &f.error {
            println!("{}\n{}", paint.by("1", &f.name), indent(e, "  ", 60));
            failed = true;
            continue;
        }
        println!("{}", paint.by("1", &f.name));
        let dir = crate::scratch::folder("bench")?;
        let exe = driver::exe_path(dir.join("program"));
        let built = driver::compile_file(&f.path).and_then(|p| driver::build_program(&p, &exe, driver::Backend::C, false));
        if let Err(e) = built {
            let _ = std::fs::remove_dir_all(&dir);
            println!("{}", indent(&e, "  ", 60));
            failed = true;
            continue;
        }
        let width = f.tests.iter().map(|t| t.1.chars().count()).max().unwrap_or(0);
        for t in &f.tests {
            // each in a process of its own: what one leaves behind does not slow the next
            let one = TestFile { path: f.path.clone(), name: f.name.clone(), tests: vec![t.clone()], whole: false, error: None };
            for d in run_file(&one, &[exe.display().to_string()], &o, &never, &|| None) {
                let pad = " ".repeat(width.saturating_sub(d.name.chars().count()));
                match &d.end {
                    End::Bench(v) if !v.is_empty() => {
                        let m = median(v);
                        let off: Vec<f64> = v.iter().map(|x| (x - m).abs()).collect();
                        let low = v.iter().copied().fold(f64::MAX, f64::min);
                        let mut line = format!("  {}{pad}  {:>9}  ±{:<4} best {:<9}", d.name, duration(m), format!("{:.0}%", 100.0 * median(&off) / m.max(1e-9)), duration(low));
                        if let Some(b) = before.get(&(f.name.clone(), d.name.clone())) {
                            line.push_str(&change(m, *b, 100.0 * median(&off) / m.max(1e-9), &paint));
                        } else if o.compare.is_some() {
                            line.push_str("  new");
                        }
                        println!("{}", line.trim_end());
                        saved.push_str(&format!("{}\t{}\t{m}\n", f.name, d.name));
                    }
                    End::Skip(why) => println!("  {}{pad}  skipped: {why}", d.name),
                    End::Fail(msg, trace) => {
                        failed = true;
                        println!("  {}{pad}  {}\n{}{}", d.name, paint.by("31", "FAILED"), indent(msg, "        ", 40), place(f, trace));
                        if !d.output.trim().is_empty() {
                            print!("        it printed:\n{}", indent(&d.output, "          ", 20));
                        }
                    }
                    _ => {}
                }
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
    if let Some(f) = &o.save {
        std::fs::write(f, saved).map_err(|e| format!("cannot write '{}': {e}", f.display()))?;
        println!("\nsaved in {}", f.display());
    }
    Ok(if failed { ExitCode::FAILURE } else { ExitCode::SUCCESS })
}

/// How much faster or slower than before; a difference within the spread is none.
fn change(now: f64, before: f64, spread: f64, paint: &Paint) -> String {
    let diff = 100.0 * (now - before) / before.max(1e-9);
    if diff.abs() < (3.0 * spread).max(3.0) {
        "  about the same".into()
    } else if diff < 0.0 {
        format!("  {}", paint.by("32", &format!("{:.2}x as fast ({diff:.0}%)", before / now.max(1e-9))))
    } else {
        format!("  {}", paint.by("31", &format!("slower by {diff:.0}%")))
    }
}
