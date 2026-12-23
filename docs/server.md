# The HTTP / WebSocket server

`Server` (src/std/http.ffx) keeps its public API — routes, middleware, `listen`, `start`,
`stop`, `handle` — and runs on an event-driven core in the runtime
(`rt/src/backend/server.rs`).

## Architecture

```
            +--------------------- event loop thread (Rust, no Firefly heap) ----------------------+
 sockets -> | mio (epoll/kqueue/IOCP): accept, read, TLS (rustls), parse HTTP/1.1 + WebSocket frames, |
            | limits and timeouts, write responses, rooms/broadcast, pings, graceful shutdown           |
            +----------------------------+------------------------------------------^---------------+
                 complete requests /     | bounded queue (queue_size)                | commands: respond,
                 WebSocket messages      v                                           | upgrade, send, close,
            +-------------------- worker pool (Firefly threads) -------------------+  | broadcast, done
            | __srv_next -> Request -> middleware, routing, your handler -> bytes  +--+
            +-----------------------------------------------------------------------+
```

* One event-loop thread per server owns every connection. It never allocates on the Firefly
  heap, so it is invisible to the garbage collector (workers wait for events inside
  `thread::blocking`, a GC safe region).
* A connection has at most one event with the workers at a time: pipelined requests and the
  messages of one WebSocket are handled in order (HTTP/2 requests of one connection run at the same time). While a worker has it, further bytes are
  buffered (up to the limits) but not parsed.
* Backpressure: when `queue_size` events wait, complete requests stay parked on their
  connections (and those connections are not read further); at `max_connections` the loop
  stops accepting and new connections wait in the kernel's backlog; out of file descriptors it
  waits for connections to close.
* Workers: `workers` threads at start (2 per CPU, at least 4). When an event has waited more
  than 5 ms, no worker is idle *and* fewer Firefly threads are running than there are CPUs (so
  the busy ones are blocked on I/O, a database or a sleep), another worker starts, up to
  `max_workers` (256).
* Limits and timeouts: `max_header` (431), `max_body` (413, checked from Content-Length before
  the body arrives, and while reading chunked bodies), `header_timeout_ms` / `body_timeout_ms`
  (408), `keep_alive_ms` (idle connections), `write_timeout_ms` (clients that stop reading),
  `ws_max_message` (close 1009), `ws_ping_ms` (ping idle WebSockets, close when no pong).
  `Expect: 100-continue` is answered. Error responses use lingering close (the write side is
  shut, unread input drained) so clients see the response rather than a reset.
* `stop()`: the listener closes, idle connections close, requests in progress finish (up to
  `shutdown_timeout_ms`) and get `Connection: close`, WebSockets receive close code 1001, then
  workers return and `serve()`/`listen()` return.
* TLS: `listen_tls(port, cert.pem, key.pem)` / `use_tls(...)`; rustls with the ring provider,
  TLS 1.2 and 1.3; browsers and `curl` get HTTP/2, others HTTP/1.1. `req.secure` is true on such connections.

## Benchmarks

`bash bench/server_bench.sh [server] [port]` builds `bench/hello_server.ffx` and drives it with
`bench/load` (a small mio-based closed-loop keep-alive load generator): requests/s, latency
percentiles, server CPU time per request (from /proc, less sensitive to a busy machine) and
memory/threads with 1,000 and 10,000 idle keep-alive connections plus 50 active ones.

Measured on a shared 2-core VM with a load average of 7-15 from other builds (requests/s and
latencies are noisy; CPU per request is the steadier number). Before = Firefly 0.4.1, a thread
per connection; after = the event-driven core. "/" returns 13 bytes of text, "/json" a small
object, "/sleep" sleeps 20 ms (a stand-in for a database call).

| test | before rps | after rps | before p99 | after p99 | before max | after max | before CPU/req | after CPU/req |
|---|---|---|---|---|---|---|---|---|
| `/`, 1 connection | 22,225 | 19,301 | 0.06 ms | 0.11 ms | 88 ms | 36 ms | 30 µs | 54 µs |
| `/`, 16 connections | 14,375 | 20,361 | 6.0 ms | 2.0 ms | 89 ms | 56 ms | 49 µs | 53 µs |
| `/`, 64 connections | 16,944 | 23,022 | 50 ms | 40 ms | 112 ms | 60 ms | 41 µs | 46 µs |
| `/`, 256 connections | 9,774 | 17,204 | 146 ms | 65 ms | 1,087 ms | 123 ms | 68 µs | 62 µs |
| `/json`, 64 connections | 10,567 | 13,505 | 76 ms | 53 ms | 218 ms | 85 ms | 65 µs | 81 µs |
| `/sleep`, 256 connections | 5,210 | 8,279 | 241 ms | 99 ms | 1,133 ms | 1,059 ms | 119 µs | 110 µs |

| idle keep-alive connections | before RSS / threads | after RSS / threads | before: 50 active alongside | after: 50 active alongside |
|---|---|---|---|---|
| 1,000 | +24 KB per connection, 1,002 threads | +0 KB measurable, no new threads | 12,399 rps, p99 86 ms | 13,878 rps, p99 72 ms |
| 10,000 | +26 KB per connection (404 MB), 10,002 threads | +1.2 KB per connection (152 MB), no new threads | 4,725 rps, p99 359 ms | 13,567 rps, p99 70 ms |

(Thread counts after include the worker pool grown to 256 by the earlier `/sleep` run.)
Opening 10,000 connections took 41 s before (a thread start each) and 21 s after.

The single-connection case pays for the hand-off between the event loop and a worker (two
wake-ups per request); with more connections the loop batches work and the fixed pool avoids
thousands of runnable threads, so throughput and tail latency improve, most of all with many
connections.

## Tests

`tests/server.sh`: 2,000 (`CONNS=`) idle keep-alive connections answered twice with the server
at a handful of threads, 413/408/400 handling, graceful shutdown with a request in flight,
HTTPS + wss:// with a self-signed certificate, and PostgreSQL when `FIREFLY_PG_URL` is set.
Golden tests: `tests/programs/http.ffx` (unchanged API), `websocket.ffx`, `sessions.ffx`,
`auth.ffx`.
