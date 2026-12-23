//! HTTP/1.1 message framing and an HTTP(S) client, for `std/http.ffx`. Requests run inside
//! `wait::offload`, so other Firefly threads and light tasks keep running; results are copied
//! onto the Firefly heap only afterwards. Not available on wasm32 (no sockets there).

use crate::coll::{firefly_list_new, firefly_list_push};
use crate::text::{bytes, mk_str, mk_string, text};
use std::io::{Read, Write};
use std::net::TcpStream;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use crate::sock::set_err;

fn find(h: &[u8], n: &[u8]) -> Option<usize> {
    h.windows(n.len()).position(|w| w == n)
}

// ------------------------------------------------------------------ HTTP framing

const MAX_HEAD: usize = 64 * 1024;

struct Message {
    /// request: [method, target, version]; response: [version, status, reason]
    start: [Vec<u8>; 3],
    headers: Vec<(Vec<u8>, Vec<u8>)>,
    body: Vec<u8>,
}

enum ReadErr {
    /// connection closed (or idle timeout) before a message started
    Eof,
    Bad(String),
}

fn fill<S: Read>(io: &mut S, buf: &mut Vec<u8>) -> std::io::Result<usize> {
    let mut tmp = [0u8; 16384];
    let n = io.read(&mut tmp)?;
    buf.extend_from_slice(&tmp[..n]);
    Ok(n)
}

fn io_bad(e: std::io::Error) -> ReadErr {
    ReadErr::Bad(e.to_string())
}

fn header<'a>(h: &'a [(Vec<u8>, Vec<u8>)], name: &str) -> Option<&'a [u8]> {
    h.iter().find(|(k, _)| k.eq_ignore_ascii_case(name.as_bytes())).map(|(_, v)| v.as_slice())
}

/// Read one HTTP message from `io` (`buf` holds bytes already read). `response` selects the
/// start-line format; `no_body` is for responses to HEAD (and 1xx/204/304 are bodiless anyway).
fn read_message<S: Read + Write>(
    io: &mut S,
    buf: &mut Vec<u8>,
    response: bool,
    no_body: bool,
    max_body: usize,
) -> Result<Message, ReadErr> {
    // head
    let end = loop {
        // skip blank lines between pipelined messages
        while buf.starts_with(b"\r\n") {
            buf.drain(..2);
        }
        if let Some(p) = find(buf, b"\r\n\r\n") {
            break p;
        }
        if buf.len() > MAX_HEAD {
            return Err(ReadErr::Bad("request header too large".into()));
        }
        match fill(io, buf) {
            Ok(0) => {
                return if buf.is_empty() { Err(ReadErr::Eof) } else { Err(ReadErr::Bad("connection closed in the middle of a message".into())) }
            }
            Ok(_) => {}
            Err(e) if buf.is_empty() && matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut | std::io::ErrorKind::ConnectionReset) => {
                return Err(ReadErr::Eof)
            }
            Err(e) => return Err(io_bad(e)),
        }
    };
    let head: Vec<u8> = buf.drain(..end + 4).collect();
    let head = &head[..end];
    let mut lines = head.split(|&b| b == b'\n').map(|l| l.strip_suffix(b"\r").unwrap_or(l));
    let first = lines.next().unwrap_or(b"");
    let mut parts = first.splitn(3, |&b| b == b' ');
    let a = parts.next().unwrap_or(b"").to_vec();
    let b = parts.next().unwrap_or(b"").to_vec();
    let c = parts.next().unwrap_or(b"").to_vec();
    if response {
        if !a.starts_with(b"HTTP/") || b.len() != 3 || !b.iter().all(|d| d.is_ascii_digit()) {
            return Err(ReadErr::Bad(format!("malformed status line: {}", String::from_utf8_lossy(first))));
        }
    } else if a.is_empty() || b.is_empty() || !c.starts_with(b"HTTP/1.") {
        return Err(ReadErr::Bad(format!("malformed request line: {}", String::from_utf8_lossy(first))));
    }
    let mut headers = Vec::new();
    for l in lines {
        if l.is_empty() {
            continue;
        }
        let Some(colon) = l.iter().position(|&x| x == b':') else {
            return Err(ReadErr::Bad("malformed header line".into()));
        };
        let k = l[..colon].trim_ascii().to_vec();
        let v = l[colon + 1..].trim_ascii().to_vec();
        headers.push((k, v));
    }
    // body
    let status_bodiless = response && (b.starts_with(b"1") || b == b"204" || b == b"304");
    let mut body = Vec::new();
    if !(no_body || status_bodiless) {
        let chunked = header(&headers, "transfer-encoding").is_some_and(|v| v.to_ascii_lowercase().windows(7).any(|w| w == b"chunked"));
        let length = header(&headers, "content-length").map(|v| String::from_utf8_lossy(v).trim().parse::<usize>());
        if !response && header(&headers, "expect").is_some_and(|v| v.eq_ignore_ascii_case(b"100-continue")) {
            let _ = io.write_all(b"HTTP/1.1 100 Continue\r\n\r\n");
        }
        if chunked {
            loop {
                let line_end = loop {
                    if let Some(p) = find(buf, b"\r\n") {
                        break p;
                    }
                    if buf.len() > MAX_HEAD {
                        return Err(ReadErr::Bad("bad chunk header".into()));
                    }
                    match fill(io, buf) {
                        Ok(0) => return Err(ReadErr::Bad("connection closed inside a chunked body".into())),
                        Ok(_) => {}
                        Err(e) => return Err(io_bad(e)),
                    }
                };
                let line: Vec<u8> = buf.drain(..line_end + 2).collect();
                let size_txt = String::from_utf8_lossy(&line[..line_end]);
                let size_txt = size_txt.split(';').next().unwrap_or("").trim();
                let Ok(size) = usize::from_str_radix(size_txt, 16) else {
                    return Err(ReadErr::Bad(format!("bad chunk size '{size_txt}'")));
                };
                if size == 0 {
                    // trailers until an empty line
                    loop {
                        if let Some(p) = find(buf, b"\r\n") {
                            let l: Vec<u8> = buf.drain(..p + 2).collect();
                            if p == 0 || l.is_empty() {
                                break;
                            }
                            continue;
                        }
                        match fill(io, buf) {
                            Ok(0) => break,
                            Ok(_) => {}
                            Err(e) => return Err(io_bad(e)),
                        }
                    }
                    break;
                }
                if body.len() + size > max_body {
                    return Err(ReadErr::Bad("body too large".into()));
                }
                while buf.len() < size + 2 {
                    match fill(io, buf) {
                        Ok(0) => return Err(ReadErr::Bad("connection closed inside a chunk".into())),
                        Ok(_) => {}
                        Err(e) => return Err(io_bad(e)),
                    }
                }
                body.extend_from_slice(&buf[..size]);
                buf.drain(..size + 2);
            }
        } else if let Some(len) = length {
            let Ok(len) = len else {
                return Err(ReadErr::Bad("bad Content-Length".into()));
            };
            if len > max_body {
                return Err(ReadErr::Bad("body too large".into()));
            }
            while buf.len() < len {
                match fill(io, buf) {
                    Ok(0) => return Err(ReadErr::Bad("connection closed before the whole body arrived".into())),
                    Ok(_) => {}
                    Err(e) => return Err(io_bad(e)),
                }
            }
            body = buf.drain(..len).collect();
        } else if response {
            // body runs until the connection closes
            loop {
                if buf.len() > max_body {
                    return Err(ReadErr::Bad("body too large".into()));
                }
                match fill(io, buf) {
                    Ok(0) => break,
                    Ok(_) => {}
                    Err(e) => return Err(io_bad(e)),
                }
            }
            body = std::mem::take(buf);
        }
    }
    Ok(Message { start: [a, b, c], headers, body })
}

/// Build a Firefly `List<string>`: start line parts, header names and values, body.
fn message_list(m: &Message) -> i64 {
    let l = firefly_list_new(1);
    for p in &m.start {
        let s = mk_str(p);
        firefly_list_push(l, s);
    }
    for (k, v) in &m.headers {
        let s = mk_str(k);
        firefly_list_push(l, s);
        let s = mk_str(v);
        firefly_list_push(l, s);
    }
    let s = mk_str(&m.body);
    firefly_list_push(l, s);
    l
}

fn list_strings(l: i64) -> Vec<Vec<u8>> {
    if l == 0 {
        return Vec::new();
    }
    unsafe {
        let n = *(l as *const i64);
        let data = *((l + 16) as *const i64) as *const i64;
        (0..n as usize).map(|i| bytes(*data.add(i)).to_vec()).collect()
    }
}

// ------------------------------------------------------------------ client

/// A complete client request for the non-blocking `fetch` API (rt/src/fetch.rs):
/// (status, headers, body) or an error message.
#[allow(clippy::type_complexity)]
pub(crate) fn client_fetch(method: &str, url: &str, headers: &[Vec<u8>], body: &[u8], timeout: Option<Duration>) -> Result<(i64, Vec<(Vec<u8>, Vec<u8>)>, Vec<u8>), String> {
    let m = fetch(method, url, headers, body, timeout)?;
    let status = std::str::from_utf8(&m.start[1]).ok().and_then(|s| s.trim().parse().ok()).unwrap_or(0);
    Ok((status, m.headers, m.body))
}

/// GET a file for `firefly upgrade`: follows redirects, and goes through the proxy named by
/// `HTTPS_PROXY` / `ALL_PROXY` if there is one. Returns (status, body).
pub fn download(url: &str) -> Result<(i64, Vec<u8>), String> {
    let mut url = url.to_string();
    for _ in 0..10 {
        let m = fetch_via(true, "GET", &url, &[], &[], Some(Duration::from_secs(60)))?;
        let status = std::str::from_utf8(&m.start[1]).ok().and_then(|s| s.trim().parse().ok()).unwrap_or(0);
        if !matches!(status, 301 | 302 | 303 | 307 | 308) {
            return Ok((status, m.body));
        }
        let to = header(&m.headers, "location").ok_or("a redirect without an address")?;
        let to = String::from_utf8_lossy(to).into_owned();
        let from = parse_url(&url)?;
        let next = if to.starts_with('/') { format!("{}://{}:{}{to}", if from.tls { "https" } else { "http" }, from.host, from.port) } else { to };
        if from.tls && !next.starts_with("https://") {
            return Err(format!("{url} redirects to an address that is not secure"));
        }
        url = next;
    }
    Err(format!("too many redirects at {url}"))
}

/// Open a tunnel to `host:port` through the HTTP proxy at `proxy`.
fn connect_through(proxy: &str, host: &str, port: u16, timeout: Option<Duration>) -> Result<TcpStream, String> {
    let at = proxy.split("://").last().unwrap_or(proxy).trim_end_matches('/');
    let (login, at) = at.rsplit_once('@').map_or((None, at), |(l, a)| (Some(l), a));
    let p = parse_url(&format!("http://{at}")).map_err(|e| format!("bad proxy address: {e}"))?;
    let mut s = connect(&p.host, p.port, timeout)?;
    let _ = s.set_read_timeout(timeout);
    let mut req = format!("CONNECT {host}:{port} HTTP/1.1\r\nHost: {host}:{port}\r\n");
    if let Some(l) = login {
        req += &format!("Proxy-Authorization: Basic {}\r\n", crate::backend::crypto::b64_encode(l.as_bytes(), false));
    }
    s.write_all((req + "\r\n").as_bytes()).map_err(|e| format!("proxy {at}: {e}"))?;
    let mut head = Vec::new();
    let mut b = [0u8; 1];
    // byte by byte: what follows the answer belongs to the tunnel
    while !head.ends_with(b"\r\n\r\n") {
        if head.len() > 16 << 10 || s.read(&mut b).map_err(|e| format!("proxy {at}: {e}"))? == 0 {
            return Err(format!("proxy {at} closed the connection"));
        }
        head.push(b[0]);
    }
    let line = String::from_utf8_lossy(&head).lines().next().unwrap_or("").to_string();
    if line.split(' ').nth(1) != Some("200") {
        return Err(format!("proxy {at} refused to connect to {host}: {line}"));
    }
    Ok(s)
}

struct Url {
    tls: bool,
    host: String,
    port: u16,
    path: String,
}

fn parse_url(u: &str) -> Result<Url, String> {
    let (tls, rest) = if let Some(r) = u.strip_prefix("http://") {
        (false, r)
    } else if let Some(r) = u.strip_prefix("https://") {
        (true, r)
    } else {
        return Err(format!("unsupported URL '{u}' (expected http:// or https://)"));
    };
    let (auth, path) = match rest.find(['/', '?']) {
        Some(i) => (&rest[..i], rest[i..].to_string()),
        None => (rest, "/".to_string()),
    };
    let path = if path.starts_with('?') { format!("/{path}") } else { path };
    let path = path.split('#').next().unwrap_or("/").to_string();
    let auth = auth.rsplit('@').next().unwrap_or(auth);
    let (host, port) = if let Some(r) = auth.strip_prefix('[') {
        let close = r.find(']').ok_or("bad IPv6 address in URL")?;
        let h = &r[..close];
        let p = r[close + 1..].strip_prefix(':');
        (h.to_string(), p)
    } else {
        match auth.rsplit_once(':') {
            Some((h, p)) => (h.to_string(), Some(p)),
            None => (auth.to_string(), None),
        }
    };
    let port = match port {
        Some(p) => p.parse::<u16>().map_err(|_| format!("bad port in URL '{u}'"))?,
        None => {
            if tls {
                443
            } else {
                80
            }
        }
    };
    if host.is_empty() {
        return Err(format!("missing host in URL '{u}'"));
    }
    Ok(Url { tls, host, port, path })
}

use crate::sock::dial as connect;

/// Accepts any certificate: for connections that are only to be encrypted, not checked.
#[derive(Debug)]
struct AnyCert(Arc<rustls::crypto::CryptoProvider>);

impl rustls::client::danger::ServerCertVerifier for AnyCert {
    fn verify_server_cert(
        &self,
        _: &rustls::pki_types::CertificateDer<'_>,
        _: &[rustls::pki_types::CertificateDer<'_>],
        _: &rustls::pki_types::ServerName<'_>,
        _: &[u8],
        _: rustls::pki_types::UnixTime,
    ) -> Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
        Ok(rustls::client::danger::ServerCertVerified::assertion())
    }
    fn verify_tls12_signature(
        &self,
        m: &[u8],
        c: &rustls::pki_types::CertificateDer<'_>,
        d: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(m, c, d, &self.0.signature_verification_algorithms)
    }
    fn verify_tls13_signature(
        &self,
        m: &[u8],
        c: &rustls::pki_types::CertificateDer<'_>,
        d: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(m, c, d, &self.0.signature_verification_algorithms)
    }
    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        self.0.signature_verification_algorithms.supported_schemes()
    }
}

/// TLS settings for clients. Trusted are the certificate authorities of Mozilla's list, those
/// of the operating system (so a company's own work) and those in the PEM file FIREFLY_CA_FILE.
/// `any`: accept every certificate.
pub(crate) fn tls_config(any: bool) -> Result<Arc<rustls::ClientConfig>, String> {
    static CFG: [OnceLock<Result<Arc<rustls::ClientConfig>, String>>; 2] = [const { OnceLock::new() }; 2];
    CFG[any as usize]
        .get_or_init(|| {
            #[allow(deprecated)]
            let provider = Arc::new(rustls::crypto::ring::default_provider());
            let b = rustls::ClientConfig::builder_with_provider(provider.clone()).with_safe_default_protocol_versions().map_err(|e| e.to_string())?;
            if any {
                return Ok(Arc::new(b.dangerous().with_custom_certificate_verifier(Arc::new(AnyCert(provider))).with_no_client_auth()));
            }
            let mut roots = rustls::RootCertStore::empty();
            roots.extend(webpki_roots::TLS_SERVER_ROOTS.iter().cloned());
            // (it reads SSL_CERT_FILE too)
            for c in rustls_native_certs::load_native_certs().certs {
                let _ = roots.add(c);
            }
            if let Ok(path) = std::env::var("FIREFLY_CA_FILE") {
                use rustls::pki_types::pem::PemObject;
                let it = rustls::pki_types::CertificateDer::pem_file_iter(&path).map_err(|e| format!("cannot read FIREFLY_CA_FILE={path}: {e}"))?;
                for c in it.flatten() {
                    let _ = roots.add(c);
                }
            }
            Ok(Arc::new(b.with_root_certificates(roots).with_no_client_auth()))
        })
        .clone()
}

fn exchange<S: Read + Write>(io: &mut S, req: &[u8], head_only: bool, max_body: usize) -> Result<Message, String> {
    io.write_all(req).map_err(|e| format!("cannot send request: {e}"))?;
    io.flush().map_err(|e| format!("cannot send request: {e}"))?;
    let mut buf = Vec::new();
    match read_message(io, &mut buf, true, head_only, max_body) {
        Ok(m) => Ok(m),
        Err(ReadErr::Eof) => Err("connection closed without a response".into()),
        Err(ReadErr::Bad(m)) => Err(format!("bad response: {m}")),
    }
}

fn fetch(method: &str, url: &str, headers: &[Vec<u8>], body: &[u8], timeout: Option<Duration>) -> Result<Message, String> {
    fetch_via(false, method, url, headers, body, timeout)
}

fn fetch_via(proxies: bool, method: &str, url: &str, headers: &[Vec<u8>], body: &[u8], timeout: Option<Duration>) -> Result<Message, String> {
    let u = parse_url(url)?;
    let mut req = Vec::new();
    req.extend_from_slice(format!("{method} {} HTTP/1.1\r\n", u.path).as_bytes());
    let has = |n: &str| headers.chunks(2).any(|p| p[0].eq_ignore_ascii_case(n.as_bytes()));
    if !has("host") {
        let default_port = if u.tls { 443 } else { 80 };
        let h = if u.host.contains(':') { format!("[{}]", u.host) } else { u.host.clone() };
        if u.port == default_port {
            req.extend_from_slice(format!("Host: {h}\r\n").as_bytes());
        } else {
            req.extend_from_slice(format!("Host: {h}:{}\r\n", u.port).as_bytes());
        }
    }
    if !has("user-agent") {
        req.extend_from_slice(b"User-Agent: firefly-http/0.3\r\n");
    }
    if !has("accept") {
        req.extend_from_slice(b"Accept: */*\r\n");
    }
    for p in headers.chunks(2) {
        if p.len() == 2 && !p[0].eq_ignore_ascii_case(b"connection") && !p[0].eq_ignore_ascii_case(b"content-length") {
            req.extend_from_slice(&p[0]);
            req.extend_from_slice(b": ");
            req.extend_from_slice(&p[1]);
            req.extend_from_slice(b"\r\n");
        }
    }
    req.extend_from_slice(b"Connection: close\r\n");
    if !body.is_empty() || matches!(method, "POST" | "PUT" | "PATCH") {
        req.extend_from_slice(format!("Content-Length: {}\r\n", body.len()).as_bytes());
    }
    req.extend_from_slice(b"\r\n");
    req.extend_from_slice(body);
    let wait = timeout.or(Some(Duration::from_secs(30)));
    let env = |n: &str| std::env::var(n).ok().filter(|v| !v.is_empty());
    let proxy = if proxies && u.tls { ["HTTPS_PROXY", "https_proxy", "ALL_PROXY", "all_proxy"].iter().find_map(|n| env(n)) } else { None };
    let tcp = match proxy {
        Some(p) => connect_through(&p, &u.host, u.port, wait)?,
        None => connect(&u.host, u.port, wait)?,
    };
    let _ = tcp.set_read_timeout(timeout);
    let _ = tcp.set_write_timeout(timeout);
    let _ = tcp.set_nodelay(true);
    let head_only = method == "HEAD";
    let max = 1 << 30;
    if u.tls {
        let cfg = tls_config(false)?;
        let name = rustls::pki_types::ServerName::try_from(u.host.clone()).map_err(|e| format!("bad TLS server name: {e}"))?;
        let c = rustls::ClientConnection::new(cfg, name).map_err(|e| format!("TLS error: {e}"))?;
        let mut s = rustls::StreamOwned::new(c, tcp);
        exchange(&mut s, &req, head_only, max)
    } else {
        let mut s = tcp;
        exchange(&mut s, &req, head_only, max)
    }
}

/// (host, port, path) of an http(s) URL, for the WebSocket client.
pub(crate) fn parse_url_pub(u: &str) -> Result<(String, u16, String), String> {
    parse_url(u).map(|u| (u.host, u.port, u.path))
}
pub(crate) fn connect_pub(host: &str, port: u16, timeout: Option<Duration>) -> Result<TcpStream, String> {
    connect(host, port, timeout)
}
pub(crate) fn tls_config_pub() -> Result<Arc<rustls::ClientConfig>, String> {
    tls_config(false)
}
pub(crate) fn list_strings_pub(l: i64) -> Vec<Vec<u8>> {
    list_strings(l)
}

// ------------------------------------------------------------------ dates

/// RFC 7231 date ("Sun, 06 Nov 1994 08:49:37 GMT") for a Unix time in seconds.
pub fn http_date(secs: i64) -> String {
    let days = secs.div_euclid(86400);
    let rem = secs.rem_euclid(86400);
    let (h, m, s) = (rem / 3600, rem % 3600 / 60, rem % 60);
    // civil from days (Howard Hinnant)
    let z = days + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let mo = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if mo <= 2 { y + 1 } else { y };
    let wd = ["Thu", "Fri", "Sat", "Sun", "Mon", "Tue", "Wed"][days.rem_euclid(7) as usize];
    let mn = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"][(mo - 1) as usize];
    format!("{wd}, {d:02} {mn} {y} {h:02}:{m:02}:{s:02} GMT")
}

crate::rt_functions! { table_net;
    // Perform an HTTP(S) request: [version, status, reason, name, value, ..., body] or [] on
    // failure (message in `__net_error()`).
    fn firefly_http_fetch(method: i64, url: i64, headers: i64, body: i64, timeout_ms: i64) -> i64 {
        let m = text(method).to_ascii_uppercase();
        let u = text(url).into_owned();
        let hs = list_strings(headers);
        let b = bytes(body).to_vec();
        let t = (timeout_ms > 0).then(|| Duration::from_millis(timeout_ms as u64));
        match crate::wait::offload(move || fetch(&m, &u, &hs, &b, t)) {
            Ok(msg) => message_list(&msg),
            Err(e) => {
                set_err(e);
                firefly_list_new(1)
            }
        }
    }
    fn firefly_http_date() -> i64 {
        let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0);
        mk_string(&http_date(secs))
    }
    fn firefly_eprint(s: i64) {
        let b = bytes(s).to_vec();
        let mut e = std::io::stderr().lock();
        let _ = e.write_all(&b);
        let _ = e.write_all(b"\n");
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn dates_and_urls() {
        assert_eq!(http_date(784111777), "Sun, 06 Nov 1994 08:49:37 GMT");
        let u = parse_url("http://example.com:8080/a/b?x=1#frag").unwrap();
        assert_eq!((u.tls, u.host.as_str(), u.port, u.path.as_str()), (false, "example.com", 8080, "/a/b?x=1"));
        let u = parse_url("https://[::1]?q").unwrap();
        assert_eq!((u.tls, u.host.as_str(), u.port, u.path.as_str()), (true, "::1", 443, "/?q"));
        assert!(parse_url("ftp://x").is_err());
    }
    #[test]
    fn framing() {
        struct Fake(std::io::Cursor<Vec<u8>>, Vec<u8>);
        impl Read for Fake {
            fn read(&mut self, b: &mut [u8]) -> std::io::Result<usize> {
                // trickle a few bytes at a time to exercise buffering
                let n = b.len().min(7);
                self.0.read(&mut b[..n])
            }
        }
        impl Write for Fake {
            fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
                self.1.extend_from_slice(b);
                Ok(b.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let raw = b"POST /x?a=1 HTTP/1.1\r\nHost: h\r\nTransfer-Encoding: chunked\r\n\r\n4\r\nWiki\r\n5;ext\r\npedia\r\n0\r\n\r\nGET / HTTP/1.1\r\nContent-Length: 2\r\n\r\nhi";
        let mut f = Fake(std::io::Cursor::new(raw.to_vec()), Vec::new());
        let mut buf = Vec::new();
        let m = read_message(&mut f, &mut buf, false, false, 1000).ok().unwrap();
        assert_eq!(m.start[1], b"/x?a=1");
        assert_eq!(m.body, b"Wikipedia");
        let m = read_message(&mut f, &mut buf, false, false, 1000).ok().unwrap();
        assert_eq!(m.body, b"hi");
        assert!(matches!(read_message(&mut f, &mut buf, false, false, 1000), Err(ReadErr::Eof)));
    }
}
