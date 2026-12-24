# The HTTP / WebSocket server

`Server` (src/std/http.ffx) keeps its public API — routes, middleware, `listen`, `start`,
`stop`, `handle` — and runs on an event-driven core in the runtime
(`rt/src/backend/server.rs`).

## Architecture

* The connections are spread over a few event loops, at most one per CPU. A loop waits for all its
  connections at once (epoll, kqueue or IOCP), reads, does TLS, takes requests and WebSocket
  messages apart, and checks limits and timeouts. It never allocates on the Firefly heap, so it
  does not get in the way of the garbage collector.
* The loops have no threads of their own. A worker thread with nothing to do runs a free loop. When a
  request arrives, the same thread leaves the loop, runs your handler and writes the answer, so a
  short request never changes threads. If the handler takes long, another worker takes over the
  loop.
* Thousands of open connections with nothing to do cost a few kilobytes each and no thread.
* A connection has at most one event with the workers at a time: pipelined requests and the
  messages of one WebSocket are handled in order (HTTP/2 requests of one connection run at the same time). While a worker has it, further bytes are
  buffered (up to the limits) but not parsed.
* Backpressure: when `queue_size` events wait, complete requests stay parked on their
  connections (and those connections are not read further); at `max_connections` the server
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

The results, next to those of a server written in Go, are in [performance.md](performance.md#web-server).

## Tests

`tests/server.sh`: 2,000 (`CONNS=`) idle keep-alive connections answered twice with the server
at a handful of threads, 413/408/400 handling, graceful shutdown with a request in flight,
HTTPS + wss:// with a self-signed certificate, and PostgreSQL when `FIREFLY_PG_URL` is set.
Golden tests: `tests/programs/http.ffx` (unchanged API), `websocket.ffx`, `sessions.ffx`,
`auth.ffx`.
