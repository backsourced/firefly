//! The part of `firefly dev` that talks to the browser: a tiny server on this computer only.
//! Pages load `/reload.js` from it (the project's own server adds the script, see http.ffx) and
//! listen on `/events`.

use crate::minijson::{obj, s};
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[derive(Clone, Default)]
pub struct Browsers {
    open: Arc<Mutex<Vec<TcpStream>>>,
    /// what a page that connects now has to know: the current compile error
    error: Arc<Mutex<Option<String>>>,
}

/// Is this website on this computer or in its own network?
fn is_near(origin: &str) -> bool {
    let Some(rest) = origin.strip_prefix("http://").or_else(|| origin.strip_prefix("https://")) else { return false };
    let host = match rest.strip_prefix('[').and_then(|r| r.split_once(']')) {
        Some((h, _)) => h,
        None => rest.split(':').next().unwrap_or(""),
    };
    match host.parse::<std::net::IpAddr>() {
        Ok(std::net::IpAddr::V4(a)) => a.is_loopback() || a.is_private() || a.is_link_local(),
        Ok(std::net::IpAddr::V6(a)) => a.is_loopback() || (a.segments()[0] & 0xfe00) == 0xfc00 || (a.segments()[0] & 0xffc0) == 0xfe80,
        // (names without a dot are not on the internet)
        Err(_) => host == "localhost" || host.ends_with(".localhost") || host.ends_with(".local") || (!host.is_empty() && !host.contains('.')),
    }
}

fn event(kind: &str, text: &str) -> String {
    format!("data: {}\n\n", obj(vec![("kind", s(kind)), ("text", s(text))]).dump())
}

impl Browsers {
    /// Start listening; the port to give to the project's server.
    pub fn start() -> Option<(Browsers, u16)> {
        let l = TcpListener::bind(("127.0.0.1", 0)).ok()?;
        let port = l.local_addr().ok()?.port();
        let me = Browsers::default();
        let b = me.clone();
        std::thread::spawn(move || {
            for c in l.incoming().flatten() {
                let b = b.clone();
                std::thread::spawn(move || b.answer(c));
            }
        });
        Some((me, port))
    }

    fn answer(&self, mut c: TcpStream) {
        let _ = c.set_read_timeout(Some(Duration::from_secs(5)));
        let Ok(copy) = c.try_clone() else { return };
        let mut lines = BufReader::new(copy).lines();
        let Some(Ok(first)) = lines.next() else { return };
        let mut from = String::new();
        while let Some(Ok(l)) = lines.next().filter(|l| l.as_ref().is_ok_and(|l| !l.is_empty())) {
            if let Some((_, v)) = l.split_once(':').filter(|(k, _)| k.eq_ignore_ascii_case("origin")) {
                from = v.trim().to_string();
            }
        }
        // compile errors show parts of the program: for its own pages, not for every open website
        let who = if is_near(&from) { format!("Access-Control-Allow-Origin: {from}\r\nVary: Origin\r\n") } else { String::new() };
        let head = |kind: &str| format!("HTTP/1.1 200 OK\r\nContent-Type: {kind}\r\nCache-Control: no-store\r\n{who}Connection: close\r\n\r\n");
        if first.starts_with("GET /reload.js ") {
            let _ = c.write_all((head("text/javascript; charset=utf-8") + include_str!("livereload.js")).as_bytes());
        } else if first.starts_with("GET /events ") {
            let now = self.error.lock().unwrap().as_ref().map(|t| event("error", t)).unwrap_or_default();
            if c.write_all((head("text/event-stream") + "retry: 500\n\n" + &now).as_bytes()).is_ok() {
                self.open.lock().unwrap().push(c);
            }
        } else {
            let _ = c.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
        }
    }

    fn tell(&self, kind: &str, text: &str) {
        let e = event(kind, text);
        self.open.lock().unwrap().retain_mut(|c| c.write_all(e.as_bytes()).is_ok());
    }

    pub fn reload(&self) {
        *self.error.lock().unwrap() = None;
        self.tell("reload", "");
    }

    /// Only style sheets changed.
    pub fn css(&self) {
        self.tell("css", "");
    }

    pub fn error(&self, text: &str) {
        let mut plain = String::new();
        let mut cs = text.chars();
        while let Some(c) = cs.next() {
            if c == '\x1b' {
                // a colour: up to its letter
                cs.by_ref().find(|c| c.is_ascii_alphabetic());
            } else {
                plain.push(c);
            }
        }
        *self.error.lock().unwrap() = Some(plain.clone());
        self.tell("error", &plain);
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn only_pages_from_near_see_compile_errors() {
        for o in ["http://localhost:8080", "http://127.0.0.1:3000", "http://192.168.1.5:8080", "http://[::1]:80", "http://laptop:8080", "http://laptop.local"] {
            assert!(super::is_near(o), "{o}");
        }
        for o in ["https://evil.example", "http://8.8.8.8", "null", "", "http://localhost.evil.example", "http://[2001:db8::1]"] {
            assert!(!super::is_near(o), "{o}");
        }
    }
}
