//! Back-end services for websites at scale (not on wasm32):
//! * `server`   — the event-driven HTTP/1.1 + WebSocket server core (mio), with TLS (rustls)
//! * `h2`       — HTTP/2 for that server (`hpack` packs its headers); `flow` connects it with
//!                handlers that read or write a body in pieces
//! * `ws`       — WebSocket framing, shared by the server and the native client
//! * `wsclient` — the native WebSocket client behind `ws_connect`
//! * `crypto`   — SHA-256, HMAC, base64, secure random tokens, UUIDs, argon2id passwords,
//!                signed values, rate limiting
//! * `sql`      — database servers: the pool of connections; `pg` and `mysql` are the protocols

pub mod crypto;
mod flow;
mod h2;
mod hpack;
mod mysql;
mod pg;
pub mod server;
pub mod sql;
pub mod ws;
pub mod wsclient;

pub fn table() -> Vec<crate::RtFn> {
    let mut v = Vec::new();
    v.extend(server::table_server());
    v.extend(crypto::table_crypto());
    v.extend(wsclient::table_wsclient());
    v.extend(sql::table_sql());
    v
}
