//! HTTP/2 (RFC 9113), the server's side: frames in, frames out, no sockets. The event loop
//! (server.rs) gives it what arrived and sends what it wrote; each request becomes one event
//! for the workers, as in HTTP/1.1.
//!
//! Against misuse: at most MAX_STREAMS requests at a time count, also those the client has
//! cancelled and a worker still handles; headers, bodies and unanswered control frames are
//! limited.

use super::hpack::{self, Field};
use super::flow::Flow;
use std::collections::{BTreeMap, VecDeque};
use std::sync::Arc;
use std::time::{Duration, Instant};

pub const PREFACE: &[u8] = b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n";
pub const MAX_STREAMS: usize = 128;
/// What a client may send for one request before we allow more.
const WINDOW: i64 = 256 << 10;
const CONN_WINDOW: i64 = 1 << 20;
const MAX_FRAME: usize = 16384;
/// With this much waiting to be sent, no further frames are looked at.
pub const MAX_OUT: usize = 1 << 20;

const DATA: u8 = 0;
const HEADERS: u8 = 1;
const PRIORITY: u8 = 2;
const RST: u8 = 3;
const SETTINGS: u8 = 4;
const PUSH: u8 = 5;
const PING: u8 = 6;
const GOAWAY: u8 = 7;
const WINDOW_UPDATE: u8 = 8;
const CONTINUATION: u8 = 9;

const END_STREAM: u8 = 1;
const ACK: u8 = 1;
const END_HEADERS: u8 = 4;
const PADDED: u8 = 8;
const PRIO: u8 = 32;

/// Error codes of the protocol.
pub const NO_ERROR: u32 = 0;
const PROTOCOL: u32 = 1;
const FLOW: u32 = 3;
const CLOSED: u32 = 5;
const SIZE: u32 = 6;
const REFUSED: u32 = 7;
const CANCEL: u32 = 8;
const COMPRESSION: u32 = 9;
const CALM: u32 = 11;

/// An error that ends the connection.
pub struct Fatal(pub u32, pub &'static str);


#[derive(Default)]
pub struct Stream {
    pub head: Vec<Field>,
    pub body: Vec<u8>,
    /// body bytes that arrived
    got: u64,
    length: Option<u64>,
    /// the client has sent everything
    done: bool,
    /// a request was handed out
    pub given: bool,
    /// a streamed request body or answer
    pub flow: Option<Arc<Flow>>,
    /// the body goes to `flow`
    pub upload: bool,
    recv_window: i64,
    send_window: i64,
    out: Vec<u8>,
    /// how much of `out` has been written
    sent: usize,
    out_end: bool,
    head_only: bool,
    /// when the request began
    since: Option<Instant>,
}

pub struct H2 {
    dec: hpack::Decoder,
    pub streams: BTreeMap<u32, Stream>,
    /// requests the workers have, also cancelled ones
    pub running: usize,
    last: u32,
    send_window: i64,
    recv_window: i64,
    peer_window: i64,
    peer_frame: usize,
    /// header block that is not complete: stream, end of stream, bytes
    block: Option<(u32, bool, Vec<u8>)>,
    preface: bool,
    settings_seen: bool,
    pub closing: bool,
    max_head: usize,
    /// control frames since the last request (pings, settings, resets...)
    chatter: u32,
    /// streams we ended before the client did
    cut: VecDeque<u32>,
    /// the stream that sends next
    turn: u32,
}

fn frame(out: &mut Vec<u8>, kind: u8, flags: u8, id: u32, body: &[u8]) {
    out.extend_from_slice(&(body.len() as u32).to_be_bytes()[1..]);
    out.extend_from_slice(&[kind, flags]);
    out.extend_from_slice(&id.to_be_bytes());
    out.extend_from_slice(body);
}

fn u32_at(b: &[u8]) -> u32 {
    u32::from_be_bytes([b[0], b[1], b[2], b[3]])
}

/// The bytes of a frame without its padding.
fn unpad(flags: u8, b: &[u8]) -> Result<&[u8], Fatal> {
    if flags & PADDED == 0 {
        return Ok(b);
    }
    let (&n, rest) = b.split_first().ok_or(Fatal(SIZE, "empty padded frame"))?;
    rest.len().checked_sub(n as usize).map(|k| &rest[..k]).ok_or(Fatal(PROTOCOL, "more padding than data"))
}

/// Whether the fields are a request as the protocol wants it.
fn valid(f: &[Field], trailers: bool) -> bool {
    let mut pseudo = [0; 4];
    let mut plain = false;
    for (k, v) in f {
        if k.is_empty() || k.iter().any(|b| b.is_ascii_uppercase() || *b <= 32 || *b >= 127) || v.iter().any(|b| matches!(b, 0 | b'\r' | b'\n')) {
            return false;
        }
        if k[0] == b':' {
            let names: [&[u8]; 4] = [b":method", b":scheme", b":path", b":authority"];
            match names.iter().position(|n| n == k) {
                Some(i) if !plain && !trailers => pseudo[i] += 1,
                _ => return false,
            }
            // (these go into logs and into the request line of proxies)
            if v.iter().any(|b| *b <= 32 || *b == 127) || v.is_empty() && matches!(&k[..], b":path" | b":method") {
                return false;
            }
            continue;
        }
        plain = true;
        if k[1..].contains(&b':') || matches!(&k[..], b"connection" | b"proxy-connection" | b"keep-alive" | b"transfer-encoding" | b"upgrade") || (k == b"te" && v != b"trailers") {
            return false;
        }
    }
    trailers || (pseudo[0] == 1 && pseudo[1] == 1 && pseudo[2] == 1 && pseudo[3] <= 1)
}

pub fn field<'a>(f: &'a [Field], name: &str) -> Option<&'a [u8]> {
    f.iter().find(|(k, _)| k == name.as_bytes()).map(|(_, v)| v.as_slice())
}

impl H2 {
    pub fn new(out: &mut Vec<u8>, max_head: usize) -> H2 {
        let mut s = Vec::new();
        for (k, v) in [(3u16, MAX_STREAMS as u32), (4, WINDOW as u32), (6, max_head as u32)] {
            s.extend_from_slice(&k.to_be_bytes());
            s.extend_from_slice(&v.to_be_bytes());
        }
        frame(out, SETTINGS, 0, 0, &s);
        frame(out, WINDOW_UPDATE, 0, 0, &((CONN_WINDOW - 65535) as u32).to_be_bytes());
        H2 {
            dec: Default::default(),
            streams: BTreeMap::new(),
            running: 0,
            last: 0,
            send_window: 65535,
            recv_window: CONN_WINDOW,
            peer_window: 65535,
            peer_frame: MAX_FRAME,
            block: None,
            preface: false,
            settings_seen: false,
            closing: false,
            max_head,
            chatter: 0,
            cut: VecDeque::new(),
            turn: 0,
        }
    }

    /// Nothing to answer and nothing on the way.
    pub fn idle(&self) -> bool {
        self.streams.is_empty() && self.running == 0
    }

    /// Has a request been arriving for longer than `limit`? (Other frames don't count: with a ping now
    /// and then a client could keep half a request, and its memory, here for ever.)
    pub fn overdue(&self, now: Instant, limit: Duration) -> bool {
        self.streams.values().any(|s| !s.given && s.since.is_some_and(|t| now.duration_since(t) > limit))
    }

    /// Work off the complete frames in `buf`. `max_body` limits bodies that are not streamed;
    /// `ready` gets the streams whose request, or its head, is complete.
    /// The first part of the result is how much of `buf` is done with.
    pub fn input(&mut self, buf: &[u8], out: &mut Vec<u8>, max_body: usize, ready: &mut Vec<u32>) -> (usize, Result<(), Fatal>) {
        let mut at = 0;
        if !self.preface {
            let n = buf.len().min(PREFACE.len());
            if buf[..n] != PREFACE[..n] {
                return (0, Err(Fatal(PROTOCOL, "bad connection preface")));
            }
            if n < PREFACE.len() {
                return (0, Ok(()));
            }
            self.preface = true;
            at = n;
        }
        let r = loop {
            let b = &buf[at..];
            // (a client that does not read gets no more answers to its frames until it does)
            if b.len() < 9 || out.len() > MAX_OUT {
                break Ok(());
            }
            let n = u32_at(&[0, b[0], b[1], b[2]]) as usize;
            if n > MAX_FRAME {
                break Err(Fatal(SIZE, "frame too large"));
            }
            if b.len() < 9 + n {
                break Ok(());
            }
            let (kind, flags, id) = (b[3], b[4], u32_at(&b[5..]) & 0x7fff_ffff);
            if let Err(e) = self.frame(kind, flags, id, &b[9..9 + n], out, max_body, ready) {
                break Err(e);
            }
            if self.chatter > 2000 || out.len() > 1 << 20 && self.chatter > 100 {
                break Err(Fatal(CALM, "too many control frames"));
            }
            at += 9 + n;
        };
        (at, r)
    }

    #[allow(clippy::too_many_arguments)]
    fn frame(&mut self, kind: u8, flags: u8, id: u32, b: &[u8], out: &mut Vec<u8>, max_body: usize, ready: &mut Vec<u32>) -> Result<(), Fatal> {
        if let Some((s, ..)) = &self.block {
            if kind != CONTINUATION || id != *s {
                return Err(Fatal(PROTOCOL, "a header block was interrupted"));
            }
        }
        if !self.settings_seen && kind != SETTINGS {
            return Err(Fatal(PROTOCOL, "the first frame must be SETTINGS"));
        }
        match kind {
            DATA => {
                if id == 0 {
                    return Err(Fatal(PROTOCOL, "DATA without a stream"));
                }
                let all = b.len() as i64;
                let b = unpad(flags, b)?;
                self.recv_window -= all;
                if self.recv_window < 0 {
                    return Err(Fatal(FLOW, "more data than the window allows"));
                }
                if self.recv_window < CONN_WINDOW / 2 {
                    frame(out, WINDOW_UPDATE, 0, 0, &((CONN_WINDOW - self.recv_window) as u32).to_be_bytes());
                    self.recv_window = CONN_WINDOW;
                }
                if b.is_empty() && flags & END_STREAM == 0 {
                    self.chatter += 1;
                }
                let Some(s) = self.streams.get_mut(&id) else {
                    if id > self.last {
                        return Err(Fatal(PROTOCOL, "DATA for a stream that is not open"));
                    }
                    if self.cut.contains(&id) {
                        // sent before the client learned that we don't want it
                        return Ok(());
                    }
                    return self.fail(id, CLOSED, out);
                };
                if s.done {
                    return self.fail(id, CLOSED, out);
                }
                s.recv_window -= all;
                s.got += b.len() as u64;
                if s.recv_window < 0 {
                    return self.fail(id, FLOW, out);
                }
                if s.length.is_some_and(|n| s.got > n) {
                    return self.fail(id, PROTOCOL, out);
                }
                if s.upload {
                    // (the window opens again when the handler has read it)
                    if let Some(f) = &s.flow {
                        f.arrived(b);
                    }
                } else {
                    if s.body.len() + b.len() > max_body {
                        self.answer(id, b"HTTP/2 413 x\r\ncontent-type: text/plain; charset=utf-8", b"body too large", true, out);
                        return Ok(());
                    }
                    s.body.extend_from_slice(b);
                    if s.recv_window < WINDOW / 2 && flags & END_STREAM == 0 {
                        frame(out, WINDOW_UPDATE, 0, id, &((WINDOW - s.recv_window) as u32).to_be_bytes());
                        s.recv_window = WINDOW;
                    }
                }
                if flags & END_STREAM != 0 {
                    return self.complete(id, out, ready);
                }
            }
            HEADERS => {
                if id == 0 || id & 1 == 0 {
                    return Err(Fatal(PROTOCOL, "HEADERS on a stream of the server"));
                }
                let mut b = unpad(flags, b)?;
                if flags & PRIO != 0 {
                    if b.len() < 5 {
                        return Err(Fatal(SIZE, "short HEADERS frame"));
                    }
                    if u32_at(b) & 0x7fff_ffff == id {
                        return Err(Fatal(PROTOCOL, "a stream that depends on itself"));
                    }
                    b = &b[5..];
                }
                if !self.streams.contains_key(&id) && id <= self.last {
                    return Err(Fatal(CLOSED, "HEADERS on a closed stream"));
                }
                if self.streams.get(&id).is_some_and(|s| s.done) {
                    return Err(Fatal(CLOSED, "HEADERS after the end of the request"));
                }
                self.block = Some((id, flags & END_STREAM != 0, b.to_vec()));
                if flags & END_HEADERS != 0 {
                    return self.headers(out, ready);
                }
            }
            CONTINUATION => {
                self.chatter += b.is_empty() as u32;
                let Some((_, _, block)) = &mut self.block else {
                    return Err(Fatal(PROTOCOL, "CONTINUATION without HEADERS"));
                };
                block.extend_from_slice(b);
                if block.len() > self.max_head {
                    return Err(Fatal(CALM, "request header too large"));
                }
                if flags & END_HEADERS != 0 {
                    return self.headers(out, ready);
                }
            }
            PRIORITY => {
                self.chatter += 1;
                if id == 0 {
                    return Err(Fatal(PROTOCOL, "PRIORITY without a stream"));
                }
                if b.len() != 5 {
                    return self.fail(id, SIZE, out);
                }
                if u32_at(b) & 0x7fff_ffff == id {
                    return self.fail(id, PROTOCOL, out);
                }
            }
            RST => {
                self.chatter += 1;
                if id == 0 || id > self.last {
                    return Err(Fatal(PROTOCOL, "RST_STREAM for a stream that is not open"));
                }
                if b.len() != 4 {
                    return Err(Fatal(SIZE, "bad RST_STREAM"));
                }
                self.drop_stream(id);
            }
            SETTINGS => {
                if id != 0 {
                    return Err(Fatal(PROTOCOL, "SETTINGS on a stream"));
                }
                self.settings_seen = true;
                self.chatter += 1;
                if flags & ACK != 0 {
                    return if b.is_empty() { Ok(()) } else { Err(Fatal(SIZE, "bad SETTINGS")) };
                }
                if b.len() % 6 != 0 {
                    return Err(Fatal(SIZE, "bad SETTINGS"));
                }
                for p in b.chunks_exact(6) {
                    let v = u32_at(&p[2..]);
                    match u16::from_be_bytes([p[0], p[1]]) {
                        2 if v > 1 => return Err(Fatal(PROTOCOL, "bad ENABLE_PUSH")),
                        4 => {
                            if v > 0x7fff_ffff {
                                return Err(Fatal(FLOW, "bad window size"));
                            }
                            let more = v as i64 - self.peer_window;
                            self.peer_window = v as i64;
                            for s in self.streams.values_mut() {
                                s.send_window += more;
                                if s.send_window > 0x7fff_ffff {
                                    return Err(Fatal(FLOW, "window too large"));
                                }
                            }
                        }
                        5 => {
                            if !(16384..=16_777_215).contains(&v) {
                                return Err(Fatal(PROTOCOL, "bad frame size"));
                            }
                            self.peer_frame = (v as usize).min(1 << 16);
                        }
                        _ => {}
                    }
                }
                frame(out, SETTINGS, ACK, 0, &[]);
            }
            PUSH => return Err(Fatal(PROTOCOL, "PUSH_PROMISE from a client")),
            PING => {
                self.chatter += 1;
                if id != 0 {
                    return Err(Fatal(PROTOCOL, "PING on a stream"));
                }
                if b.len() != 8 {
                    return Err(Fatal(SIZE, "bad PING"));
                }
                if flags & ACK == 0 {
                    frame(out, PING, ACK, 0, b);
                }
            }
            GOAWAY => {
                if id != 0 {
                    return Err(Fatal(PROTOCOL, "GOAWAY on a stream"));
                }
                self.closing = true;
            }
            WINDOW_UPDATE => {
                if b.len() != 4 {
                    return Err(Fatal(SIZE, "bad WINDOW_UPDATE"));
                }
                let n = (u32_at(b) & 0x7fff_ffff) as i64;
                if id == 0 {
                    self.send_window += n;
                    if n == 0 || self.send_window > 0x7fff_ffff {
                        return Err(Fatal(if n == 0 { PROTOCOL } else { FLOW }, "bad WINDOW_UPDATE"));
                    }
                } else if let Some(s) = self.streams.get_mut(&id) {
                    s.send_window += n;
                    if n == 0 || s.send_window > 0x7fff_ffff {
                        return self.fail(id, if n == 0 { PROTOCOL } else { FLOW }, out);
                    }
                } else if id > self.last {
                    return Err(Fatal(PROTOCOL, "WINDOW_UPDATE for a stream that is not open"));
                }
            }
            // unknown frames are ignored
            _ => self.chatter += 1,
        }
        Ok(())
    }

    /// A header block is complete.
    fn headers(&mut self, out: &mut Vec<u8>, ready: &mut Vec<u32>) -> Result<(), Fatal> {
        let Some((id, end, block)) = self.block.take() else { return Ok(()) };
        let max = self.max_head;
        let fields = self.dec.decode(&block, max * 2).map_err(|_| Fatal(COMPRESSION, "bad header block"))?;
        if self.streams.contains_key(&id) {
            // trailers: the end of the body
            if !end || !valid(&fields, true) {
                return self.fail(id, PROTOCOL, out);
            }
            return self.complete(id, out, ready);
        }
        self.last = id;
        let length = field(&fields, "content-length").map(|v| super::server::decimal(v).map(|n| n as u64));
        if !valid(&fields, false) || length == Some(None) {
            self.chatter += 1;
            frame(out, RST, 0, id, &PROTOCOL.to_be_bytes());
            self.was_cut(id);
            return Ok(());
        }
        if self.closing || self.running.max(self.streams.len()) >= MAX_STREAMS {
            self.chatter += 1;
            frame(out, RST, 0, id, &REFUSED.to_be_bytes());
            self.was_cut(id);
            return Ok(());
        }
        self.chatter = 0;
        let s = Stream {
            head_only: field(&fields, ":method") == Some(b"HEAD"),
            head: fields,
            length: length.flatten(),
            recv_window: WINDOW,
            send_window: self.peer_window,
            since: Some(Instant::now()),
            ..Default::default()
        };
        self.streams.insert(id, s);
        if end {
            return self.complete(id, out, ready);
        }
        // the event loop may want to stream the body
        ready.push(id);
        Ok(())
    }

    /// The client has sent all of a request.
    fn complete(&mut self, id: u32, out: &mut Vec<u8>, ready: &mut Vec<u32>) -> Result<(), Fatal> {
        let Some(s) = self.streams.get_mut(&id) else { return Ok(()) };
        if s.length.is_some_and(|n| n != s.got) {
            return self.fail(id, PROTOCOL, out);
        }
        s.done = true;
        if s.upload {
            if let Some(f) = &s.flow {
                f.ended(None);
            }
        }
        ready.push(id);
        Ok(())
    }

    /// Data that waits for the client to allow it.
    pub fn stuck(&self) -> bool {
        self.streams.values().any(|s| s.out.len() > s.sent)
    }

    /// Whether the whole request is here.
    pub fn is_complete(&self, id: u32) -> bool {
        self.streams.get(&id).is_some_and(|s| s.done)
    }

    /// An error of one stream.
    fn fail(&mut self, id: u32, code: u32, out: &mut Vec<u8>) -> Result<(), Fatal> {
        self.chatter += 1;
        frame(out, RST, 0, id, &code.to_be_bytes());
        if self.streams.contains_key(&id) {
            self.was_cut(id);
        }
        self.drop_stream(id);
        Ok(())
    }

    fn drop_stream(&mut self, id: u32) {
        if let Some(s) = self.streams.remove(&id) {
            if let Some(f) = &s.flow {
                f.ended(Some("the client cancelled the request"));
                f.gone();
            }
        }
    }

    pub fn reset(&mut self, id: u32, out: &mut Vec<u8>) {
        if self.streams.remove(&id).is_some() {
            frame(out, RST, 0, id, &CANCEL.to_be_bytes());
            self.was_cut(id);
        }
    }

    /// Start an answer. `head` is one of HTTP/1.1, without the empty line.
    pub fn answer(&mut self, id: u32, head: &[u8], body: &[u8], end: bool, out: &mut Vec<u8>) {
        let Some(s) = self.streams.get_mut(&id) else { return };
        let mut lines = head.split(|&b| b == b'\n').map(|l| l.strip_suffix(b"\r").unwrap_or(l));
        let status = lines.next().unwrap_or(b"").split(|&b| b == b' ').nth(1).unwrap_or(b"500");
        let mut block = Vec::with_capacity(256);
        hpack::encode(&mut block, b":status", status);
        for l in lines {
            let Some(c) = memchr::memchr(b':', l) else { continue };
            let k = l[..c].trim_ascii().to_ascii_lowercase();
            if !matches!(&k[..], b"connection" | b"keep-alive" | b"transfer-encoding" | b"upgrade") {
                hpack::encode(&mut block, &k, l[c + 1..].trim_ascii());
            }
        }
        let nothing = end && (body.is_empty() || s.head_only);
        let mut flags = if nothing { END_STREAM } else { 0 };
        let n = block.len().div_ceil(MAX_FRAME);
        for (i, part) in block.chunks(MAX_FRAME).enumerate() {
            if i + 1 == n {
                flags |= END_HEADERS;
            }
            frame(out, if i == 0 { HEADERS } else { CONTINUATION }, flags, id, part);
            flags = 0;
        }
        if nothing {
            self.finished(id, out);
            return;
        }
        if !s.head_only {
            s.out.extend_from_slice(body);
        }
        s.out_end = end;
        self.pump(out);
    }

    pub fn data(&mut self, id: u32, data: &[u8], end: bool, out: &mut Vec<u8>) {
        if let Some(s) = self.streams.get_mut(&id) {
            if !s.head_only {
                s.out.extend_from_slice(data);
            }
            s.out_end |= end;
            self.pump(out);
        }
    }

    fn was_cut(&mut self, id: u32) {
        self.cut.push_back(id);
        if self.cut.len() > MAX_STREAMS {
            self.cut.pop_front();
        }
    }

    fn finished(&mut self, id: u32, out: &mut Vec<u8>) {
        if let Some(s) = self.streams.remove(&id) {
            if !s.done {
                // answered before all of the request was here: the rest is not wanted
                frame(out, RST, 0, id, &NO_ERROR.to_be_bytes());
                self.was_cut(id);
            }
        }
    }

    /// The handler has read `n` bytes of a streamed body.
    pub fn consumed(&mut self, id: u32, n: usize, out: &mut Vec<u8>) {
        if let Some(s) = self.streams.get_mut(&id) {
            if !s.done && n > 0 {
                s.recv_window += n as i64;
                frame(out, WINDOW_UPDATE, 0, id, &(n as u32).to_be_bytes());
            }
        }
    }

    /// Write data frames, a part of each stream in turn, as far as the windows and a
    /// reasonable amount of waiting output allow.
    pub fn pump(&mut self, out: &mut Vec<u8>) {
        while out.len() < 256 << 10 {
            let ready = |s: &Stream| (s.out.len() > s.sent && s.send_window > 0 && self.send_window > 0) || (s.out.len() == s.sent && s.out_end);
            let next = self.streams.range(self.turn + 1..).chain(self.streams.range(..=self.turn)).find(|(_, s)| ready(s)).map(|(&id, _)| id);
            let Some(id) = next else { return };
            self.turn = id;
            let Some(s) = self.streams.get_mut(&id) else { return };
            let left = s.out.len() - s.sent;
            let n = left.min(self.peer_frame).min(s.send_window.max(0) as usize).min(self.send_window.max(0) as usize);
            let end = s.out_end && n == left;
            frame(out, DATA, end as u8, id, &s.out[s.sent..s.sent + n]);
            s.sent += n;
            if n == left || s.sent > 1 << 20 && s.sent > s.out.len() / 2 {
                s.out.drain(..s.sent);
                s.sent = 0;
            }
            s.send_window -= n as i64;
            self.send_window -= n as i64;
            if let Some(f) = &s.flow {
                f.waiting(left - n);
            }
            if end {
                self.finished(id, out);
            }
        }
    }

    /// Say that no more requests are wanted.
    pub fn goaway(&mut self, code: u32, why: &str, out: &mut Vec<u8>) {
        self.closing = true;
        let mut b = self.last.to_be_bytes().to_vec();
        b.extend_from_slice(&code.to_be_bytes());
        b.extend_from_slice(why.as_bytes());
        frame(out, GOAWAY, 0, 0, &b);
    }
}
