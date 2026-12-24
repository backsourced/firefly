# Full-stack web apps

One language on both ends: the browser client is Firefly compiled to WebAssembly, the server
is Firefly running natively, and the types they exchange are defined once in `shared/`.

```
firefly new --web todo      # scaffold a project
cd todo
firefly dev                 # build the client, run the server on :8080, rebuild on changes
firefly build               # deployable dist/: native server executable + public/
firefly test                # the tests (e.g. JSON round trips of the shared model)
```

## Project layout

```
todo/
  firefly.toml          [package] + [web] (below)
  shared/model.ffx  types used by both sides: struct Todo { int id, string title, bool done }
  server/main.ffx   HTTP API (std Server) + static files from public/
  client/main.ffx   ui_app(...) UI that calls the API with fetch_json/post_json
  public/index.html     the page; loads app.js (the built client)
  tests/
```

```toml
[package]
name = "todo"
main = "server/main.ffx"     # what `firefly run` runs

[web]
client = "client/main.ffx"   # built to <public>/app.wasm + app.js
server = "server/main.ffx"
public = "public"
port = 8080                      # given to the server as the PORT environment variable
```

Both sides `import shared.model.*` (module `shared.model`, see [modules.md](modules.md)): the project root is on the import path. A `[web]` section is
what makes `dev` and argument-less `build` treat the project as a web project.

* **`firefly dev [file] [--port N] [--once]`** builds the client into `public/` (the first build
  compiles the wasm runtime, about 30 s; later builds take well under a second), starts the
  server (`firefly run server/main.ffx`, working directory = project root, `PORT` and
  `FIREFLY_DEV=1` set) and prints the URL. When you save a file, it does what that file needs:
  * code of the client: the client is rebuilt and the page reloads; the server keeps running;
  * code of the server: the server restarts and the page reloads;
  * a style sheet: it is swapped without a reload, so forms and scroll position stay;
  * another file in `public/` (or an `.html`, `.js`, `.svg` or `.md` file elsewhere): the page
    reloads;
  * code with a mistake: the error shows in the terminal and on top of the page, and the last
    working version keeps running.

  For this, the server adds a small script to HTML pages. Only `firefly dev` turns that on; a
  built program never does it. A strict `Content-Security-Policy` blocks the script; the page
  then has to be reloaded by hand. `--once` builds and serves without watching.

  The client is optional, and so is `firefly.toml`: `firefly dev server.ffx` does the same for a
  server that writes its own HTML. The server has to listen on the port in `PORT`.
* **`firefly build [-o dir]`** (no file argument) writes `dist/` (or `dir`): the server as a
  native executable (`dist/<name>`, C backend) and a copy of `public/` with the freshly built
  client. Deploy the folder and run the executable from inside it (`PORT=80 ./todo`).

## Shared types: derived JSON

Every class, enum, tuple, `List`, array, `Map` and `Option` type converts to and from
JSON without hand-written code; the converters are generated at compile time for the types
actually used.

```firefly
data class Todo { int id, string title, bool done }

Json j = to_json(Todo(1, "milk", false))           // or todo.to_json()
string text = j.to_string()                          // {"id":1,"title":"milk","done":false}
Todo t = Todo.from_json(text)                        // from JSON text or a Json value; throws a ParseError
List<Todo> all = from_json(body)                     // any type, given by the expected type
Todo? maybe = try Todo.from_json(text)               // null when it doesn't fit
```

| Firefly | JSON |
|---|---|
| `int`, sized ints | number (decoding accepts integral floats) |
| `float`, `f32`, `float<unit>` | number |
| `bool`, `string` | boolean, string |
| `char` | one-character string |
| class | object, one member per field (function-valued fields are skipped) |
| null class reference | `null` (and `null` decodes to a null reference) |
| enum | variant name for payload-less variants: `"Empty"`; otherwise `{"tag": "Rect", "values": [2.0, 3.5]}` |
| `Option<T>` | the value, or `null`; a missing member decodes to `None` |
| `List<T>`, `T[]`, tuples | array |
| `Map<string, V>`, `Map<int, V>` | object (int keys as strings) |
| `Json` | itself |

Decoding never panics. The first problem is reported with its JSON path:
`$.todos[1].title: expected a string, found null`, `$[2]: 'Hexagon' is not a variant of Shape`,
`invalid JSON: ...`. Unknown members are ignored. Classes are
created without running a constructor (every field is set from the JSON); interfaces and
abstract classes cannot be decoded (compile-time error), and a class value is encoded with the
fields of its static type. Recursive types work. A generic type is converted at its concrete
instance (`Page<Todo>`); `List<T>.from_json` is not valid syntax, use the expected-type form.

## Non-blocking HTTP: `fetch`

The same API in the browser and natively (std/web.ffx):

```firefly
fetch_json("/api/todos", resp -> {                  // GET, Accept: application/json
    todos = try from_json(resp.body) ?? []
})
post_json("/api/todos", to_json(NewTodo("milk")), resp -> reload())
put_json(url, json, cb)     send_json("PATCH", url, json, cb)     fetch_delete(url, cb)
fetch(url, cb)              fetch(url, FetchOptions().with_method("PUT").with_header("X-A", "1").with_body(s), cb)
fetch_pending()             // requests whose callback has not run yet
fetch_base("http://localhost:8080")   // natively: base for relative URLs
```

`resp` is a `FetchResponse`: `status`, `body`, `headers` (lower-case names), `header(name)`,
`ok()` (2xx), `json() -> Result<Json, string>`, and `error` (non-empty, with `status` 0, when no
response arrived: connection refused, DNS, CORS, ...).

**When the callback runs.** Never inside `fetch` in the browser:

* **Browser (wasm):** the request is a JavaScript `fetch`. The callback runs later from the
  event loop, on the program's (only) thread, so it may freely change program state. If a
  `ui_app` is mounted, the app is redrawn right after every callback, so the view shows the new
  state. Relative URLs resolve against the page. Requests from a page to another origin are
  subject to CORS (the server must send `Access-Control-Allow-Origin`).
* **Native, inside a running `ui_app`:** the request runs on a background OS thread; the
  callback runs on the UI thread at the start of a later frame (the frame loop polls about 60
  times a second while requests are in flight), then the view draws with the new state.
* **Native, no UI running:** the request is made at once (blocking) and the callback runs
  before `fetch` returns. This keeps command-line clients and tests simple and deterministic.

So the client of a full-stack app can also run as a native desktop app (`fetch_base(...)`, then
`firefly run client/main.ffx`), and the same code can be tested natively.

**Implementation.** Callbacks live in a Firefly map keyed by request id (so the GC keeps them
alive); the runtime only sees `__fetch_start(method, url, headers, body, deliver, background)`
and hands back finished results as string lists (`__fetch_next`). On wasm, `rt-c/net.c` pins
the `deliver` closure while JavaScript holds it, `web/glue.js` performs the `fetch`, queues the
result and calls the closure through the `ff_call_closure0` export, then unpins it and asks the
UI backend (`web/ui.js`) to redraw. Results are copied into the Firefly heap only when the
program takes them, after a GC poll. Natively, `rt/src/fetch.rs` runs requests on plain threads
that never touch Firefly values; results wait in a queue for the program's thread.

## WebSockets

One API on the server, in native programs and in the browser. Handlers are objects (override
what you need) or closures:

```firefly
// server/main.ffx
class Room extends WebSocketHandler {
    override void on_open(WebSocket ws) { ws.join("lobby") }
    override void on_message(WebSocket ws, string msg) {
        Say? s = try Say.from_json(msg)                  // shared/model.ffx types
        if s == null { ws.close(4000, "bad message"); return }
        app.broadcast("lobby", to_json(Line(s.name, s.text)).to_string())
    }
    override void on_close(WebSocket ws, int code, string reason) { ... }
}
app.ws("/ws", Room())
app.ws("/echo", ws -> { ws.on_message(m -> ws.send(m)) })   // closure style

// client/main.ffx (browser): callbacks run from the event loop and redraw the ui_app
WebSocket conn = ws_connect("/ws", ChatClient())     // relative to the page (ws:/wss:)
conn.send(to_json(Say(name, draft)).to_string())
```

* `WebSocket`: `send`, `send_binary`, `send_json`, `close(code, reason)`, `is_open()`, `id()`,
  `data` (per-connection map), `request` (the upgrade request: path params, cookies,
  `session`); server side also `join(room)`, `leave(room)`, `broadcast(room, msg)` (everyone
  else in the room), `ping()`. `app.broadcast(room, msg)`, `app.room_size(room)`,
  `app.websockets()`.
* Messages of one connection are handled in order, one at a time; different connections in
  parallel on the server's workers. Text and binary messages, fragmentation, ping/pong
  (idle sockets are pinged every `ws_ping_ms`, dead ones closed), close codes (1000, 1001 on
  server shutdown, 1006 lost, 1009 too big, your own 4000-4999), `ws_max_message`.
  Middleware (`before`, sessions, rate limiting) runs for the upgrade request.
* Native client: `ws_connect(url, handler)` (ws:// or wss://); callbacks run in each
  `ui_app` frame, or while the program calls `ws_pump(timeout_ms)` /
  `ws_run_until(() -> done, timeout_ms)`. Relative URLs use `fetch_base`.
* Browser client: the browser's `WebSocket` (web/glue.js, rt-c/net.c), exactly like `fetch`:
  events are queued in JavaScript, the program's pinned deliver closure drains them, then the
  mounted `ui_app` redraws.
* `examples/chat/`: shared message types, a server that broadcasts to a room and keeps recent
  history, and a browser client; `tests/fullstack.sh` builds it and has two headless Chrome
  pages chat with each other (`tests/fullstack/chat.mjs`).

## Sessions, CSRF, rate limits, CORS

```firefly
app.use_sessions(env("SESSION_SECRET"))        // HMAC-SHA256-signed, expiring cookie
app.use_csrf()                                 // POST/PUT/PATCH/DELETE need the token
app.use_rate_limit(100, 60000)                 // per client IP; 429 + Retry-After
app.use_cors(["https://app.example.com"])      // preflight + headers; ["*"] for any origin
app.post("/login", req -> {
    Row? u = db.query_one("SELECT * FROM users WHERE name = ?", [name])
    if u == null || !verify_password(password, u.get_string("hash")) { throw HttpError(401, "wrong name or password") }
    req.session.set("user", name)              // req.session.get/has/remove/clear
    return Response.redirect("/")
})
// forms: csrf_field(req) inside <form method="post">; fetch: header X-CSRF-Token: csrf_token(req)
```

The session lives in the cookie itself (base64url JSON + expiry, signed), so it needs no
server storage and works across server processes; keep it small (about 4 KB). Cookies are
`HttpOnly; SameSite=Lax`, plus `Secure` over HTTPS. Behind a proxy that does the HTTPS, call
`app.behind_proxy()`. Store only password hashes from `hash_password` (argon2id).

## Testing

`tests/fullstack.sh` scaffolds and builds a `--web` project, builds `examples/fullstack-todo`
for deployment, checks its JSON API with curl, drives the page in headless Chrome when Chrome
and playwright-core are available (add two to-dos, toggle one, delete one, reload, check that
the state persisted in SQLite; `tests/fullstack/browser.mjs`) and checks `firefly dev --once`.
`tests/programs/json_derive.ffx` (all backends, wasm included) and
`tests/programs/fetch_native.ffx` (native) are golden tests. It also builds `examples/chat`
and has two headless Chrome pages chat over WebSockets. `tests/programs/websocket.ffx`
(server + native clients in one program), `sessions.ffx` and `auth.ffx` are golden tests;
`tests/server.sh` covers many connections, limits, timeouts, graceful shutdown, HTTPS/wss and
PostgreSQL (with `FIREFLY_PG_URL`).

## Limitations

* `fetch` hands over whole bodies, and can't cancel a request or limit its time in the browser (native requests
  time out after 60 s). WebSockets: no subprotocols or extensions (no permessage-deflate);
  browsers cannot set handshake headers (use cookies or a token in the URL).
* `firefly dev` restarts the server when its code changes, so what it holds in memory is lost
  (the example keeps its data in SQLite).
* Derived JSON uses the static type of class values (subclass fields are not included) and
  uses the fields of nested types, not their own `to_json`.
* The client must be a program that works on the wasm target (no threads, sockets or SQLite
  in the browser — those belong on the server).
