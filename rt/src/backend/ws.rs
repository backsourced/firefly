//! WebSocket (RFC 6455) framing shared by the server core (server.rs) and the native client
//! (wsclient.rs). Pure byte manipulation: no I/O, no Firefly values.

pub const OP_CONT: u8 = 0x0;
pub const OP_TEXT: u8 = 0x1;
pub const OP_BINARY: u8 = 0x2;
pub const OP_CLOSE: u8 = 0x8;
pub const OP_PING: u8 = 0x9;
pub const OP_PONG: u8 = 0xA;

const GUID: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";

/// `Sec-WebSocket-Accept` for a client's `Sec-WebSocket-Key`.
pub fn accept_key(key: &str) -> String {
    let mut s = key.trim().as_bytes().to_vec();
    s.extend_from_slice(GUID.as_bytes());
    let d = ring::digest::digest(&ring::digest::SHA1_FOR_LEGACY_USE_ONLY, &s);
    crate::backend::crypto::b64_encode(d.as_ref(), false)
}

pub struct Frame {
    pub fin: bool,
    pub op: u8,
    pub payload: Vec<u8>,
}

/// One frame from the front of `buf`: Ok(None) when more bytes are needed, otherwise the
/// frame and the number of bytes it used. Err(close code, reason) on a protocol violation.
/// `masked`: frames from a client must be masked, frames from a server must not.
pub fn parse(buf: &[u8], max_payload: usize, masked: bool) -> Result<Option<(Frame, usize)>, (u16, &'static str)> {
    if buf.len() < 2 {
        return Ok(None);
    }
    let b0 = buf[0];
    let b1 = buf[1];
    if b0 & 0x70 != 0 {
        return Err((1002, "reserved bits set"));
    }
    let fin = b0 & 0x80 != 0;
    let op = b0 & 0x0f;
    let has_mask = b1 & 0x80 != 0;
    if has_mask != masked {
        return Err((1002, if masked { "client frames must be masked" } else { "server frames must not be masked" }));
    }
    let mut len = (b1 & 0x7f) as u64;
    let mut at = 2;
    if len == 126 {
        if buf.len() < 4 {
            return Ok(None);
        }
        len = u16::from_be_bytes([buf[2], buf[3]]) as u64;
        at = 4;
    } else if len == 127 {
        if buf.len() < 10 {
            return Ok(None);
        }
        len = u64::from_be_bytes(buf[2..10].try_into().unwrap());
        at = 10;
    }
    if op >= 0x8 {
        if len > 125 {
            return Err((1002, "control frame too long"));
        }
        if !fin {
            return Err((1002, "fragmented control frame"));
        }
    } else if op > OP_BINARY {
        return Err((1002, "unknown opcode"));
    }
    if len > max_payload as u64 {
        return Err((1009, "message too big"));
    }
    let len = len as usize;
    let mut key = [0u8; 4];
    if has_mask {
        if buf.len() < at + 4 {
            return Ok(None);
        }
        key.copy_from_slice(&buf[at..at + 4]);
        at += 4;
    }
    if buf.len() < at + len {
        return Ok(None);
    }
    let mut payload = buf[at..at + len].to_vec();
    if has_mask {
        for (i, b) in payload.iter_mut().enumerate() {
            *b ^= key[i & 3];
        }
    }
    Ok(Some((Frame { fin, op, payload }, at + len)))
}

/// Encode one final frame. `mask` is required for frames sent by a client.
pub fn encode(op: u8, payload: &[u8], mask: Option<[u8; 4]>) -> Vec<u8> {
    let mut out = Vec::with_capacity(payload.len() + 14);
    out.push(0x80 | op);
    let m = if mask.is_some() { 0x80 } else { 0 };
    let n = payload.len();
    if n < 126 {
        out.push(m | n as u8);
    } else if n <= 0xffff {
        out.push(m | 126);
        out.extend_from_slice(&(n as u16).to_be_bytes());
    } else {
        out.push(m | 127);
        out.extend_from_slice(&(n as u64).to_be_bytes());
    }
    match mask {
        Some(k) => {
            out.extend_from_slice(&k);
            out.extend(payload.iter().enumerate().map(|(i, b)| b ^ k[i & 3]));
        }
        None => out.extend_from_slice(payload),
    }
    out
}

/// Payload of a close frame.
pub fn close_payload(code: u16, reason: &str) -> Vec<u8> {
    let mut p = code.to_be_bytes().to_vec();
    let r = reason.as_bytes();
    // control frames carry at most 125 bytes
    let mut n = r.len().min(123);
    while n > 0 && !reason.is_char_boundary(n) {
        n -= 1;
    }
    p.extend_from_slice(&r[..n]);
    p
}

/// (code, reason) of a received close frame (1005 when it has no code).
pub fn parse_close(p: &[u8]) -> (u16, String) {
    if p.len() < 2 {
        return (1005, String::new());
    }
    (u16::from_be_bytes([p[0], p[1]]), String::from_utf8_lossy(&p[2..]).into_owned())
}

/// Collects fragments into whole messages.
#[derive(Default)]
pub struct Assembler {
    op: u8,
    data: Vec<u8>,
    active: bool,
}

pub enum Msg {
    /// a complete text (OP_TEXT) or binary message
    Data(u8, Vec<u8>),
    Ping(Vec<u8>),
    Pong,
    Close(u16, String),
    /// a fragment was stored; nothing to deliver yet
    None,
}

impl Assembler {
    pub fn push(&mut self, f: Frame, max: usize) -> Result<Msg, (u16, &'static str)> {
        match f.op {
            OP_PING => Ok(Msg::Ping(f.payload)),
            OP_PONG => Ok(Msg::Pong),
            OP_CLOSE => {
                let (code, reason) = parse_close(&f.payload);
                Ok(Msg::Close(code, reason))
            }
            OP_TEXT | OP_BINARY => {
                if self.active {
                    return Err((1002, "new message inside a fragmented one"));
                }
                if f.fin {
                    return check(f.op, f.payload);
                }
                self.active = true;
                self.op = f.op;
                self.data = f.payload;
                Ok(Msg::None)
            }
            _ => {
                // continuation
                if !self.active {
                    return Err((1002, "continuation without a message"));
                }
                if self.data.len() + f.payload.len() > max {
                    return Err((1009, "message too big"));
                }
                self.data.extend_from_slice(&f.payload);
                if f.fin {
                    self.active = false;
                    let d = std::mem::take(&mut self.data);
                    return check(self.op, d);
                }
                Ok(Msg::None)
            }
        }
    }
}

fn check(op: u8, d: Vec<u8>) -> Result<Msg, (u16, &'static str)> {
    if op == OP_TEXT && std::str::from_utf8(&d).is_err() {
        return Err((1007, "text message is not valid UTF-8"));
    }
    Ok(Msg::Data(op, d))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn roundtrip() {
        assert_eq!(accept_key("dGhlIHNhbXBsZSBub25jZQ=="), "s3pPLMBiTxaQ9kYGzzhZRbK+xOo=");
        for n in [0usize, 5, 125, 126, 65535, 65536, 100000] {
            let p: Vec<u8> = (0..n).map(|i| i as u8).collect();
            let f = encode(OP_BINARY, &p, Some([1, 2, 3, 4]));
            let (fr, used) = parse(&f, 1 << 20, true).unwrap().unwrap();
            assert_eq!((fr.payload, used, fr.op, fr.fin), (p.clone(), f.len(), OP_BINARY, true));
            let f = encode(OP_TEXT, &p, None);
            assert!(parse(&f[..f.len() - 1], 1 << 20, false).unwrap().is_none() || n == 0);
            assert!(parse(&f, 1 << 20, true).is_err());
        }
        let mut a = Assembler::default();
        let f1 = parse(&[0x01, 0x83, 0, 0, 0, 0, b'a', b'b', b'c'], 100, true).unwrap().unwrap().0;
        assert!(matches!(a.push(f1, 100), Ok(Msg::None)));
        let f2 = parse(&[0x80, 0x82, 0, 0, 0, 0, b'd', b'e'], 100, true).unwrap().unwrap().0;
        match a.push(f2, 100) {
            Ok(Msg::Data(OP_TEXT, d)) => assert_eq!(d, b"abcde"),
            _ => panic!(),
        }
        assert_eq!(parse_close(&close_payload(1001, "bye")), (1001, "bye".to_string()));
    }
}
