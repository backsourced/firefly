//! ff-load: a small closed-loop HTTP/1.1 load generator (keep-alive) built on mio.
//!
//!   ff-load rps  <host:port> <path> <conns> <secs>
//!       <conns> keep-alive connections, each sending the next request as soon as the previous
//!       response arrived; prints requests/s and latency percentiles.
//!   ff-load idle <host:port> <idle_conns> <server_pid> [active_conns] [secs] [path]
//!       opens <idle_conns> connections (one request each, then idle), reports the server's
//!       resident memory and thread count, then runs `rps` with [active_conns] (default 50)
//!       while the idle connections stay open, and finally checks how many idle ones survived.

use mio::net::TcpStream;
use mio::{Events, Interest, Poll, Token};
use std::io::{Read, Write};
use std::net::SocketAddr;
use std::time::{Duration, Instant};

struct C {
    s: TcpStream,
    out: Vec<u8>,
    off: usize,
    buf: Vec<u8>,
    sent: Instant,
    connected: bool,
    done: bool,
    dead: bool,
    /// a request was sent and its response has not arrived yet
    waiting: bool,
}

fn resp_len(b: &[u8]) -> Option<usize> {
    let end = b.windows(4).position(|w| w == b"\r\n\r\n")?;
    let head = std::str::from_utf8(&b[..end]).ok()?;
    let mut len = 0;
    for l in head.lines() {
        if let Some((k, v)) = l.split_once(':') {
            if k.trim().eq_ignore_ascii_case("content-length") {
                len = v.trim().parse().ok()?;
            }
        }
    }
    if b.len() >= end + 4 + len {
        Some(end + 4 + len)
    } else {
        None
    }
}

struct Stats {
    lat_us: Vec<u32>,
    errors: u64,
}

/// Drive `conns` until `until`; `repeat` sends a new request after every response.
fn drive(poll: &mut Poll, conns: &mut [C], until: Instant, repeat: bool, req: &[u8], stats: &mut Stats, stop_when_all_done: bool) {
    let mut events = Events::with_capacity(4096);
    if repeat {
        // connections left idle by an earlier phase start a new request
        for c in conns.iter_mut() {
            if c.connected && !c.dead && !c.waiting {
                c.out.clear();
                c.out.extend_from_slice(req);
                c.off = 0;
                c.sent = Instant::now();
                c.waiting = true;
                while c.off < c.out.len() {
                    match c.s.write(&c.out[c.off..]) {
                        Ok(n) => c.off += n,
                        Err(_) => break,
                    }
                }
            }
        }
    }
    loop {
        let now = Instant::now();
        if now >= until {
            break;
        }
        if stop_when_all_done && conns.iter().all(|c| c.done || c.dead) {
            break;
        }
        poll.poll(&mut events, Some((until - now).min(Duration::from_millis(100)))).unwrap();
        for ev in events.iter() {
            let i = ev.token().0;
            let c = &mut conns[i];
            if c.dead {
                continue;
            }
            if ev.is_writable() && !c.connected {
                if c.s.peer_addr().is_ok() {
                    c.connected = true;
                } else {
                    c.dead = true;
                    stats.errors += 1;
                    continue;
                }
            }
            // write
            while c.connected && c.off < c.out.len() {
                match c.s.write(&c.out[c.off..]) {
                    Ok(n) => c.off += n,
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                    Err(_) => {
                        c.dead = true;
                        stats.errors += 1;
                        break;
                    }
                }
            }
            if ev.is_readable() || ev.is_read_closed() {
                let mut tmp = [0u8; 16384];
                loop {
                    match c.s.read(&mut tmp) {
                        Ok(0) => {
                            if !c.dead {
                                c.dead = true;
                                if !c.done || repeat {
                                    stats.errors += 1;
                                }
                            }
                            break;
                        }
                        Ok(n) => c.buf.extend_from_slice(&tmp[..n]),
                        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                        Err(_) => {
                            c.dead = true;
                            stats.errors += 1;
                            break;
                        }
                    }
                }
                while let Some(n) = resp_len(&c.buf) {
                    c.buf.drain(..n);
                    stats.lat_us.push(c.sent.elapsed().as_micros() as u32);
                    c.done = true;
                    c.waiting = false;
                    if repeat && Instant::now() < until {
                        c.out.clear();
                        c.out.extend_from_slice(req);
                        c.off = 0;
                        c.sent = Instant::now();
                        c.waiting = true;
                        while c.off < c.out.len() {
                            match c.s.write(&c.out[c.off..]) {
                                Ok(n) => c.off += n,
                                Err(_) => break,
                            }
                        }
                    }
                }
            }
        }
    }
}

fn open(poll: &mut Poll, addr: SocketAddr, base: usize, n: usize, req: &[u8]) -> Vec<C> {
    let mut v = Vec::with_capacity(n);
    for i in 0..n {
        let mut s = TcpStream::connect(addr).expect("connect");
        let _ = s.set_nodelay(true);
        poll.registry().register(&mut s, Token(base + i), Interest::READABLE | Interest::WRITABLE).unwrap();
        v.push(C { s, out: req.to_vec(), off: 0, buf: Vec::new(), sent: Instant::now(), connected: false, done: false, dead: false, waiting: true });
    }
    v
}

fn pct(v: &mut [u32], p: f64) -> f64 {
    if v.is_empty() {
        return 0.0;
    }
    let i = ((v.len() as f64 - 1.0) * p).round() as usize;
    v[i] as f64 / 1000.0
}

fn rps(addr: SocketAddr, path: &str, conns: usize, secs: f64) {
    let req = format!("GET {path} HTTP/1.1\r\nHost: bench\r\n\r\n").into_bytes();
    let mut poll = Poll::new().unwrap();
    let mut cs = open(&mut poll, addr, 0, conns, &req);
    let mut st = Stats { lat_us: Vec::new(), errors: 0 };
    // warm-up 0.5 s
    drive(&mut poll, &mut cs, Instant::now() + Duration::from_millis(500), true, &req, &mut st, false);
    st.lat_us.clear();
    let t0 = Instant::now();
    drive(&mut poll, &mut cs, t0 + Duration::from_secs_f64(secs), true, &req, &mut st, false);
    let el = t0.elapsed().as_secs_f64();
    if std::env::var("FF_LOAD_DEBUG").is_ok() {
        for c in &cs {
            eprintln!("conn: connected={} off={}/{} buf={} done={} dead={}", c.connected, c.off, c.out.len(), c.buf.len(), c.done, c.dead);
        }
    }
    report(&mut st, el, conns);
}

fn report(st: &mut Stats, el: f64, conns: usize) {
    st.lat_us.sort_unstable();
    let n = st.lat_us.len();
    println!(
        "conns={conns} requests={n} rps={:.0} p50={:.2}ms p90={:.2}ms p99={:.2}ms max={:.2}ms errors={}",
        n as f64 / el,
        pct(&mut st.lat_us, 0.5),
        pct(&mut st.lat_us, 0.9),
        pct(&mut st.lat_us, 0.99),
        pct(&mut st.lat_us, 1.0),
        st.errors
    );
}

fn proc_status(pid: &str) -> (u64, u64) {
    let s = std::fs::read_to_string(format!("/proc/{pid}/status")).unwrap_or_default();
    let mut rss = 0;
    let mut th = 0;
    for l in s.lines() {
        if let Some(v) = l.strip_prefix("VmRSS:") {
            rss = v.trim().trim_end_matches("kB").trim().parse().unwrap_or(0);
        }
        if let Some(v) = l.strip_prefix("Threads:") {
            th = v.trim().parse().unwrap_or(0);
        }
    }
    (rss, th)
}

fn idle(addr: SocketAddr, n: usize, pid: &str, active: usize, secs: f64, path: &str) {
    let req = format!("GET {path} HTTP/1.1\r\nHost: bench\r\n\r\n").into_bytes();
    let (rss0, th0) = proc_status(pid);
    println!("server before: rss={} MB threads={th0}", rss0 / 1024);
    let mut poll = Poll::new().unwrap();
    let mut idle: Vec<C> = Vec::new();
    let mut st = Stats { lat_us: Vec::new(), errors: 0 };
    let t0 = Instant::now();
    // open in batches so the listen backlog does not overflow
    let batch = 250;
    let mut i = 0;
    while i < n {
        let k = batch.min(n - i);
        let cs = open(&mut poll, addr, i, k, &req);
        idle.extend(cs);
        drive(&mut poll, &mut idle, Instant::now() + Duration::from_secs(30), false, &req, &mut st, true);
        i += k;
    }
    let ok = idle.iter().filter(|c| c.done && !c.dead).count();
    println!("opened {ok}/{n} idle keep-alive connections in {:.2}s (errors {})", t0.elapsed().as_secs_f64(), st.errors);
    std::thread::sleep(Duration::from_secs(2));
    let (rss1, th1) = proc_status(pid);
    println!(
        "server with {ok} idle: rss={} MB threads={th1}  (+{:.1} KB per connection)",
        rss1 / 1024,
        (rss1 as f64 - rss0 as f64) / ok.max(1) as f64
    );
    if active > 0 {
        let mut poll2 = Poll::new().unwrap();
        let mut cs = open(&mut poll2, addr, 0, active, &req);
        let mut st2 = Stats { lat_us: Vec::new(), errors: 0 };
        drive(&mut poll2, &mut cs, Instant::now() + Duration::from_millis(500), true, &req, &mut st2, false);
        st2.lat_us.clear();
        let t = Instant::now();
        drive(&mut poll2, &mut cs, t + Duration::from_secs_f64(secs), true, &req, &mut st2, false);
        print!("active load while idle connections are open: ");
        report(&mut st2, t.elapsed().as_secs_f64(), active);
    }
    // are the idle ones still open? (a read that would block means yes)
    let mut alive = 0;
    for c in idle.iter_mut() {
        if c.dead {
            continue;
        }
        let mut b = [0u8; 64];
        match c.s.read(&mut b) {
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => alive += 1,
            _ => {}
        }
    }
    println!("idle connections still open at the end: {alive}");
}

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let usage = "usage: ff-load rps <host:port> <path> <conns> <secs> | ff-load idle <host:port> <idle_conns> <server_pid> [active] [secs] [path]";
    if a.len() < 3 {
        eprintln!("{usage}");
        std::process::exit(2);
    }
    let addr: SocketAddr = a[2].parse().expect("host:port");
    match a[1].as_str() {
        "rps" => rps(addr, &a[3], a[4].parse().unwrap(), a[5].parse().unwrap()),
        "idle" => idle(
            addr,
            a[3].parse().unwrap(),
            &a[4],
            a.get(5).map(|s| s.parse().unwrap()).unwrap_or(50),
            a.get(6).map(|s| s.parse().unwrap()).unwrap_or(5.0),
            a.get(7).map(|s| s.as_str()).unwrap_or("/"),
        ),
        _ => {
            eprintln!("{usage}");
            std::process::exit(2);
        }
    }
}
