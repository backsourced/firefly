# What is missing

* **Syntax**:
  * Arrays (`int[]`) and `List` are two types with the same methods: arrays are fixed-size and
    compact, lists grow. An untyped `[...]` is a `List`; `.to_list()` and `.to_array()` convert.
  * There are no map literals, no `do ... while` and no `a ? b : c`.
  * `new` is still accepted; `firefly lint` flags it and `firefly upgrade <folder>` removes it.
* **Tools**:
  * The playground runs code on your own computer, not online.
  * `firefly package` cross-builds only programs that need no GPU, threads or networking; build
    those on each OS (the CI workflow does).
  * The VS Code debugger needs gdb 14+ (Linux/Windows) or lldb-dap (macOS).
* **Standard library**:
  * Regular expressions and gzip are native only (not in WebAssembly or cross-compiled
    builds).
  * `DateTime.now()` knows the local time zone on Linux, macOS and Windows; the browser uses UTC.
* **No borrow checker / compile-time memory safety** — intentional; the GC handles memory.
  `unsafe { }` raw-memory access is genuinely unsafe.
* **Collections are not thread-safe** (`List`/`Map`/objects need a `Mutex` when shared and
  mutated; most missing locks on a `List` or `Map` are reported). `async`/`await` is one OS thread per task (no green threads / event loop).
* **GC**: marking is incremental but runs on one thread at a time: there is no concurrent
  (background-thread) or parallel marking, and no generational collection. A program that
  allocates faster than its idle time can absorb pays for marking in its own frames, about 1 ms
  per slice. Throughput is ~15–25% below stop-the-world mode on GC-bound code. The pause target
  is a goal, not a hard real-time bound: a slice can only stop between objects (huge pointer
  arrays are scanned in 16 KiB pieces), and if marking falls far behind allocation (over 4× its
  budget) it is finished in one go. The collector is conservative: an integer that looks like a
  pointer can keep an object alive. Freed blocks are reused but never returned to the operating
  system. Wall-clock pauses on a loaded machine include preemption by other processes. While a
  thread holds the heap lock for a marking slice, other threads that need a new block wait for
  it; their wait is not counted in the pause statistics.
* **Autodiff**: reverse mode records one global tape, so run one `gradient` at a time (not from
  several threads at once); there is no GPU and no tensor library.
* **Macros are token macros** (hygienic for names they declare, but not AST macros; parameters
  are not substituted inside string interpolations).
* **Exceptions are checked by the compiler, not unwound**: a throwing call inside a non-throwing
  lambda is a compile error (mark the lambda `x throws -> ...`). Runtime errors can be caught, except a stack overflow,
  running out of memory and a deadlock.
* **Inline assembly** needs the C backend and a GCC-compatible compiler (gcc/clang).
* **Value types**: `self` is a copy (no mutating methods), at most 31 scalar fields, list/map
  elements and option/tuple/enum payloads hold boxed copies, and a value class is not passed
  by value to C (`extern struct` is still the FFI layout). **Null safety** narrows locals and
  parameters, not fields.
  **Generic bounds** are checked per instantiation (templates), not as separate type-checking
  of the generic body.
* **Lists use 8 bytes per element** whatever the element type (arrays are compact: `u8`/`i8`/`bool`
  1 byte, `i16`/`u16` 2, `i32`/`u32`/`f32`/`char` 4). Use an array for large byte/short data.
* **Games** (`run_game`):
  * Windows and macOS: the test machines have no real graphics card, so games were tried there only
    with the systems' software or virtual graphics.
  * Native gamepads work only on Linux; the browser supports gamepads everywhere.
  * Rendering: no cube-map skies, no point-light or cascaded shadows.
  * Physics: no joints and no continuous collision detection.
  * glTF: no morph targets.
  * Audio: no effects.
  * Speed: on a software rasteriser (llvmpipe), fill rate limits 2D to a few thousand sprites at
    60 fps.
  * See [docs/games.md](games.md).
* **Component UI** (`run_app`):
  * Desktop text input has no inline IME composition display.
  * The desktop has no accessibility tree; the browser gets the semantic DOM.
  * Menus are drawn inside the window, not native OS menus.
  * File dialogs need zenity or kdialog on Linux; Windows has none yet.
  * Layout is flexbox only, with no CSS grid.
  * The older immediate-mode `ui_app` has a fixed (non-stretching) layout and one window.
* **HTTP**: no HTTP/2 or HTTP/3, no streaming request/response bodies (whole bodies in memory,
  bounded by `max_body`), no sendfile for static files, one event-loop thread per server (it does
  all socket I/O and TLS; plenty for thousands of connections, but one core at most), and a
  single keep-alive connection sees ~50 µs CPU per request vs ~30 µs with the old
  thread-per-connection design (the cross-thread hand-off). A handler panic is turned into a 500
  on x86-64 and AArch64. TLS: certificate files only (no
  ACME, SNI with several certificates, or client certificates).
* **WebSockets**: no permessage-deflate or subprotocols; the native client uses one OS thread per
  connection (fine for clients, not for thousands of outgoing sockets).
* **Auth/DB**: sessions are signed cookies (not encrypted: do not store secrets in them; no
  server-side revocation except changing the secret); the rate limiter is per process and in
  memory; the databases have no LISTEN/NOTIFY, COPY or streamed results, and
  date/time/JSON/array columns arrive as text.
* **FFI**: no structs by value (returned or passed), no nested structs/arrays in `extern struct`,
  no capturing closures as C callbacks, variadic calls only through the C backend, pointer-carrying
  externs not on WebAssembly.
* **REPL**: redefining a struct/class drops variables of that type; overloads share a name, so
  redefining one replaces all of them; destructuring declarations (`var (a, b) = ...`) at top
  level are not kept between inputs; inline assembly and variadic externs are not available.
* **Units**: printing shows base units (`5 km` prints `5000.0 m`; use `.to(km)` / `.show(km)`);
  offset units such as `degC` cannot be combined with other units in one expression.
* **Diagnostics**: stack traces
  are not available on the wasm target; a debugger shows top-level
  variables as `ffglobal_N`, compiler temporaries as `tN`, and strings/objects as addresses;
  `--debug` and source-level stepping are C-backend only.
* **Cross-compiling** (`--target <os-arch>`): those executables have no threads, networking
  (server, WebSockets, PostgreSQL), crypto/auth helpers, SQLite, GUI or `link`ed libraries, and the macOS ones were never run here (Windows only under Wine).
* **Web**: derived JSON encodes class values by their static type.
