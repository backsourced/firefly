//! Other programs, for `std/process.ffx`.

use crate::coll::{firefly_list_new, firefly_list_push};
use crate::sock::set_err;
use crate::text::{bytes, mk_str, text};
use crate::wait::offload;
use std::collections::BTreeMap;
use std::io::{ErrorKind, Read, Write};
use std::process::{Child, ChildStdin, Command, ExitStatus, Stdio};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

/// Output of a running program, collected by a thread of its own so that the program never
/// waits for the reader of its other output.
#[derive(Default)]
struct Pipe {
    m: Mutex<(Vec<u8>, bool)>,
    cv: Condvar,
}

/// The program is held up when this much of its output was not read yet.
const FULL: usize = 16 << 20;

impl Pipe {
    fn collect(self: Arc<Pipe>, mut from: impl Read + Send + 'static, bounded: bool) -> Option<std::thread::JoinHandle<()>> {
        std::thread::Builder::new()
            .name("firefly-output".into())
            .spawn(move || {
                let mut tmp = vec![0u8; 65536];
                loop {
                    let n = match from.read(&mut tmp) {
                        Err(e) if e.kind() == ErrorKind::Interrupted => continue,
                        r => r.unwrap_or(0),
                    };
                    let mut g = self.m.lock().unwrap_or_else(|e| e.into_inner());
                    g.0.extend_from_slice(&tmp[..n]);
                    g.1 = n == 0;
                    self.cv.notify_all();
                    if n == 0 {
                        return;
                    }
                    while bounded && g.0.len() > FULL {
                        g = self.cv.wait(g).unwrap_or_else(|e| e.into_inner());
                    }
                }
            })
            .ok()
    }
    /// what: 0 whatever is there, 1 a line, 2 everything until the end. None at the end.
    fn take(&self, what: i64) -> Option<Vec<u8>> {
        let mut g = self.m.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            let line = if what == 1 { memchr::memchr(b'\n', &g.0) } else { None };
            let r = if let Some(p) = line {
                let mut l: Vec<u8> = g.0.drain(..p + 1).collect();
                l.pop();
                if l.last() == Some(&b'\r') {
                    l.pop();
                }
                Some(l)
            } else if g.1 {
                (!g.0.is_empty()).then(|| std::mem::take(&mut g.0))
            } else if what == 0 && !g.0.is_empty() || g.0.len() > FULL && what == 1 {
                Some(std::mem::take(&mut g.0))
            } else {
                if what == 2 && g.0.len() > FULL {
                    // the reader wants it all: let the program go on
                    let mut all = std::mem::take(&mut g.0);
                    self.cv.notify_all();
                    drop(g);
                    all.extend(self.take(2).unwrap_or_default());
                    return Some(all);
                }
                g = self.cv.wait(g).unwrap_or_else(|e| e.into_inner());
                continue;
            };
            self.cv.notify_all();
            return r;
        }
    }
}

struct Proc {
    child: Mutex<Child>,
    pid: u32,
    input: Mutex<Option<ChildStdin>>,
    out: [Arc<Pipe>; 2],
}

static PROCS: Mutex<(i64, BTreeMap<i64, Arc<Proc>>)> = Mutex::new((1, BTreeMap::new()));

fn get(h: i64) -> Option<Arc<Proc>> {
    PROCS.lock().unwrap_or_else(|e| e.into_inner()).1.get(&h).cloned()
}

fn code(s: ExitStatus) -> i64 {
    #[cfg(unix)]
    if let Some(sig) = std::os::unix::process::ExitStatusExt::signal(&s) {
        return 128 + sig as i64; // like a shell
    }
    s.code().unwrap_or(-1) as i64
}

fn list_strings(l: i64) -> Vec<String> {
    crate::net::list_strings_pub(l).into_iter().map(|v| String::from_utf8_lossy(&v).into_owned()).collect()
}

fn command(argv: i64, env: i64, dir: i64) -> Command {
    let argv = list_strings(argv);
    let mut name = argv[0].clone();
    // On Windows many tools are scripts ("npm.cmd"), which only start under their full name.
    if cfg!(windows) && !name.contains(['/', '\\', '.']) {
        let path = std::env::var_os("PATH").unwrap_or_default();
        'found: for d in std::env::split_paths(&path) {
            for ext in ["exe", "com", "cmd", "bat"] {
                let p = d.join(format!("{name}.{ext}"));
                if p.is_file() {
                    name = p.to_string_lossy().into_owned();
                    break 'found;
                }
            }
        }
    }
    let mut c = Command::new(name);
    c.args(&argv[1..]);
    for p in list_strings(env).chunks(2) {
        if let [k, v] = p {
            c.env(k, v);
        }
    }
    let d = text(dir);
    if !d.is_empty() {
        c.current_dir(&*d);
    }
    c
}

fn start_error(name: &str, dir: &str, e: std::io::Error) -> String {
    if !dir.is_empty() && !std::path::Path::new(dir).is_dir() {
        return format!("cannot start '{name}': there is no folder '{dir}'");
    }
    match e.kind() {
        ErrorKind::NotFound => format!("cannot start '{name}': no program of this name was found"),
        ErrorKind::PermissionDenied => format!("cannot start '{name}': permission denied"),
        _ => format!("cannot start '{name}': {}", crate::sys::describe(&e)),
    }
}

/// Wait for the program to end, at most until `limit`.
fn wait(p: &Proc, limit: Option<Instant>) -> Option<i64> {
    let mut nap = Duration::from_micros(200);
    loop {
        {
            let mut c = p.child.lock().unwrap_or_else(|e| e.into_inner());
            match c.try_wait() {
                Ok(Some(s)) => return Some(code(s)),
                Ok(None) => {}
                Err(_) => return Some(-1),
            }
        }
        if limit.is_some_and(|l| Instant::now() >= l) {
            return None;
        }
        std::thread::sleep(nap);
        nap = (nap * 3 / 2).min(Duration::from_millis(20));
    }
}

crate::rt_functions! { table_process;
    // Start a program. io (bits): 1 give it an input, 2 collect its output, 4 its errors;
    // what is not collected goes where the output of this program goes. Returns a handle or 0.
    fn firefly_proc_start(argv: i64, env: i64, dir: i64, io: i64) -> i64 {
        crate::sys::flush(); // keep the order of the output
        let mut c = command(argv, env, dir);
        let own = |bit: i64| if io & bit != 0 { Stdio::piped() } else { Stdio::inherit() };
        c.stdin(if io & 1 != 0 { Stdio::piped() } else { Stdio::null() }).stdout(own(2)).stderr(own(4));
        if io & 8 != 0 {
            c.stdin(Stdio::inherit());
        }
        let mut child = match crate::allow::run().and_then(|()| c.spawn()) {
            Ok(c) => c,
            Err(e) => {
                set_err(start_error(&list_strings(argv)[0], &text(dir), e));
                return 0;
            }
        };
        let out: [Arc<Pipe>; 2] = Default::default();
        let open = |i: usize, r: Option<Box<dyn Read + Send>>| match r {
            Some(r) => {
                out[i].clone().collect(r, true);
            }
            None => out[i].m.lock().unwrap().1 = true,
        };
        open(0, child.stdout.take().map(|s| Box::new(s) as _));
        open(1, child.stderr.take().map(|s| Box::new(s) as _));
        let p = Proc { pid: child.id(), input: Mutex::new(child.stdin.take()), child: Mutex::new(child), out };
        let mut t = PROCS.lock().unwrap_or_else(|e| e.into_inner());
        let h = t.0;
        t.0 += 1;
        t.1.insert(h, Arc::new(p));
        h
    }
    fn firefly_proc_pid(h: i64) -> i64 {
        get(h).map_or(0, |p| p.pid as i64)
    }
    fn firefly_proc_write(h: i64, data: i64) -> i64 {
        let Some(p) = get(h) else { return 0 };
        let d = bytes(data).to_vec();
        let r = offload(move || match p.input.lock().unwrap_or_else(|e| e.into_inner()).as_mut() {
            Some(i) => i.write_all(&d).and_then(|_| i.flush()).map_err(|e| crate::sock::describe(&e)),
            None => Err("its input is closed".to_string()),
        });
        if let Err(e) = &r {
            set_err(e.as_str());
        }
        r.is_ok() as i64
    }
    fn firefly_proc_close_input(h: i64) {
        if let Some(p) = get(h) {
            p.input.lock().unwrap_or_else(|e| e.into_inner()).take();
        }
    }
    // which: 0 output, 1 errors; what: see Pipe::take. Null at the end.
    fn firefly_proc_read(h: i64, which: i64, what: i64) -> i64 {
        let Some(p) = get(h) else { return 0 };
        offload(move || p.out[(which != 0) as usize].take(what)).map_or(0, |v| mk_str(&v))
    }
    // The exit code, or -1000 when `timeout_ms` (negative: no limit) ran out first.
    fn firefly_proc_wait(h: i64, timeout_ms: i64) -> i64 {
        let Some(p) = get(h) else { return -1 };
        let limit = (timeout_ms >= 0).then(|| Instant::now() + Duration::from_millis(timeout_ms as u64));
        offload(move || wait(&p, limit)).unwrap_or(-1000)
    }
    // Stop it: at once, or (gently) by asking it to end.
    fn firefly_proc_kill(h: i64, gently: i64) {
        let Some(p) = get(h) else { return };
        let mut c = p.child.lock().unwrap_or_else(|e| e.into_inner());
        if !matches!(c.try_wait(), Ok(None)) {
            return;
        }
        #[cfg(unix)]
        if gently != 0 {
            unsafe { libc::kill(p.pid as i32, libc::SIGTERM) };
            return;
        }
        let _ = gently;
        let _ = c.kill();
    }
    // Forget the program (it may go on running).
    fn firefly_proc_free(h: i64) {
        PROCS.lock().unwrap_or_else(|e| e.into_inner()).1.remove(&h);
    }
    // Start a program, give it `input`, and wait: [code, output, errors], or null when it could
    // not be started. A program still running after `timeout_ms` (0: no limit) is stopped; the
    // code is then -1000.
    fn firefly_proc_run(argv: i64, env: i64, dir: i64, input: i64, timeout_ms: i64) -> i64 {
        crate::sys::flush();
        let mut c = command(argv, env, dir);
        c.stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
        let inp = bytes(input).to_vec();
        let r = offload(move || {
            crate::allow::run()?;
            let mut child = c.spawn()?;
            let limit = (timeout_ms > 0).then(|| Instant::now() + Duration::from_millis(timeout_ms as u64));
            let out: [Arc<Pipe>; 2] = Default::default();
            let a = out[0].clone().collect(child.stdout.take().unwrap(), false);
            let b = out[1].clone().collect(child.stderr.take().unwrap(), false);
            let mut stdin = child.stdin.take();
            if !inp.is_empty() {
                // (a program that does not read its input must not hold us up)
                let mut i = stdin.take().unwrap();
                let _ = std::thread::Builder::new().spawn(move || {
                    let _ = i.write_all(&inp);
                });
            }
            drop(stdin);
            let p = Proc { pid: child.id(), child: Mutex::new(child), input: Mutex::new(None), out };
            let code = wait(&p, limit);
            if code.is_none() {
                let mut c = p.child.lock().unwrap();
                let _ = c.kill();
                let _ = c.wait();
            } else {
                // its last output; children it left behind may keep the pipe open
                let end = Instant::now() + Duration::from_secs(1);
                for t in [a, b].into_iter().flatten() {
                    while !t.is_finished() && Instant::now() < end {
                        std::thread::sleep(Duration::from_micros(50));
                    }
                }
            }
            let take = |i: usize| std::mem::take(&mut p.out[i].m.lock().unwrap_or_else(|e| e.into_inner()).0);
            Ok((code.unwrap_or(-1000), take(0), take(1)))
        });
        match r {
            Ok((code, out, err)) => {
                let l = firefly_list_new(1);
                for v in [code.to_string().into_bytes(), out, err] {
                    let s = mk_str(&v);
                    firefly_list_push(l, s);
                }
                l
            }
            Err(e) => {
                set_err(start_error(&list_strings(argv)[0], &text(dir), e));
                0
            }
        }
    }
}
