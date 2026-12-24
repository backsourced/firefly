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
        while lines.next().is_some_and(|l| l.is_ok_and(|l| !l.is_empty())) {}
        let head = |kind: &str| format!("HTTP/1.1 200 OK\r\nContent-Type: {kind}\r\nCache-Control: no-store\r\nAccess-Control-Allow-Origin: *\r\nConnection: close\r\n\r\n");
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
