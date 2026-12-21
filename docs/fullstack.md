# Full-stack web apps

One language on both ends: the browser client is Firefly compiled to WebAssembly, the server
is Firefly running natively, and the types they exchange are defined once in `shared/`.

```
firefly new --web todo      # scaffold a project
cd todo
firefly dev                 # build the client, run the server on :8080, rebuild on changes
firefly build               # deployable dist/: native server executable + public/
firefly test                # tests/*.firefly (e.g. JSON round trips of the shared model)
```

## Project layout

```
todo/
  firefly.toml          [package] + [web] (below)
  shared/model.firefly  types used by both sides: struct Todo { int id, string title, bool done }
  server/main.firefly   HTTP API (std Server) + static files from public/
  client/main.firefly   ui_app(...) UI that calls the API with fetch_json/post_json
  public/index.html     the page; loads app.js (the built client)
  tests/
```

```toml
[package]
name = "todo"
main = "server/main.firefly"     # what `firefly run` runs

[web]
client = "client/main.firefly"   # built to <public>/app.wasm + app.js
server = "server/main.firefly"
public = "public"
port = 8080                      # given to the server as the PORT environment variable
```

Both sides `import "shared/model"`: the project root is on the import path. A `[web]` section is
what makes `dev` and argument-less `build` treat the project as a web project.

* **`firefly dev [--port N] [--once]`** builds the client into `public/` (the first build
  compiles the wasm runtime, about 30 s; later builds take well under a second), starts the
  server with the JIT (`firefly run server/main.firefly`, working directory = project root,
  `PORT` and `FIREFLY_DEV=1` set) and prints the URL. It polls the project's `.firefly` files
  and `firefly.toml`; on a change it rebuilds the client and restarts the server — reload the
  page. A client that fails to compile prints the error and keeps the previous build. `--once`
  builds and serves without watching.
* **`firefly build [-o dir]`** (no file argument) writes `dist/` (or `dir`): the server as a
  native executable (`dist/<name>`, C backend) and a copy of `public/` with the freshly built
  client. Deploy the folder and run the executable from inside it (`PORT=80 ./todo`).

## Shared types: derived JSON

Every struct, class, enum, tuple, `List`, array, `Map` and `Option` type converts to and from
JSON without hand-written code; the converters are generated at compile time for the types
actually used.

```firefly
struct Todo { int id, string title, bool done }

Json j = to_json(Todo(1, "milk", false))           // or todo.to_json()
string text = j.to_string()                          // {"id":1,"title":"milk","done":false}
Result<Todo, string> t = Todo::from_json(text)       // from a JSON string or a Json value
Result<List<Todo>, string> all = from_json(body)     // any type, given by the expected type
```

| Firefly | JSON |
|---|---|
| `int`, sized ints | number (decoding accepts integral floats) |
| `float`, `f32`, `float<unit>` | number |
| `bool`, `string` | boolean, string |
| `char` | one-character string |
| struct / class | object, one member per field (function-valued fields are skipped) |
| null class reference | `null` (and `null` decodes to a null reference) |
| enum | variant name for payload-less variants: `"Empty"`; otherwise `{"tag": "Rect", "values": [2.0, 3.5]}` |
| `Option<T>` | the value, or `null`; a missing member decodes to `None` |
| `List<T>`, `T[]`, tuples | array |
| `Map<string, V>`, `Map<int, V>` | object (int keys as strings) |
| `Json` | itself |

Decoding never panics. The first problem is reported with its JSON path:
`Err("$.todos[1].title: expected a string, found null")`, `Err("$[2]: 'Hexagon' is not a
variant of Shape")`, `Err("invalid JSON: ...")`. Unknown members are ignored. Classes are
created without running a constructor (every field is set from the JSON); interfaces and
abstract classes cannot be decoded (compile-time error), and a class value is encoded with the
fields of its static type. Recursive types work. A generic type is converted at its concrete
instance (`Page<Todo>`); `List<T>::from_json` is not valid syntax, use the expected-type form.

## Non-blocking HTTP: `fetch`

The same API in the browser and natively (std/web.firefly):

```firefly
fetch_json("/api/todos", resp -> {                  // GET, Accept: application/json
    Result<List<Todo>, string> r = from_json(resp.body)
    if let Ok(xs) = r { todos = xs }
})
post_json("/api/todos", to_json(NewTodo("milk")), resp -> reload())
put_json(url, json, cb)     send_json("PATCH", url, json, cb)     fetch_delete(url, cb)
fetch(url, cb)              fetch(url, new FetchOptions().with_method("PUT").with_header("X-A", "1").with_body(s), cb)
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
`firefly run client/main.firefly`), and the same code can be tested natively.

**Implementation.** Callbacks live in a Firefly map keyed by request id (so the GC keeps them
alive); the runtime only sees `__fetch_start(method, url, headers, body, deliver, background)`
and hands back finished results as string lists (`__fetch_next`). On wasm, `rt-c/net.c` pins
the `deliver` closure while JavaScript holds it, `web/glue.js` performs the `fetch`, queues the
result and calls the closure through the `ff_call_closure0` export, then unpins it and asks the
UI backend (`web/ui.js`) to redraw. Results are copied into the Firefly heap only when the
program takes them, after a GC poll. Natively, `rt/src/fetch.rs` runs requests on plain threads
that never touch Firefly values; results wait in a queue for the program's thread.

## Testing

`tests/fullstack.sh` scaffolds and builds a `--web` project, builds `examples/fullstack-todo`
for deployment, checks its JSON API with curl, drives the page in headless Chrome when Chrome
and playwright-core are available (add two to-dos, toggle one, delete one, reload, check that
the state persisted in SQLite; `tests/fullstack/browser.mjs`) and checks `firefly dev --once`.
`tests/programs/json_derive.firefly` (all backends, wasm included) and
`tests/programs/fetch_native.firefly` (native) are golden tests.

## Limitations

* No WebSocket API yet (request/response only), no streaming bodies, no request cancellation
  or timeouts in the browser (native requests time out after 60 s).
* `firefly dev` restarts the server on any change (state in server memory is lost; the
  example keeps its data in SQLite) and does not reload the browser for you.
* Derived JSON uses the static type of class values (subclass fields are not included) and
  ignores custom `to_json` methods of nested types.
* The client must be a program that works on the wasm target (no threads, sockets or SQLite
  in the browser — those belong on the server).
