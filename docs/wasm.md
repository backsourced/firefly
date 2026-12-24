# WebAssembly target

```
firefly build --target wasm prog.ffx -o out     # out.wasm + out.js + out.html
firefly run   --target wasm prog.ffx [args...]  # build to a temp dir and run under Node.js
firefly info                                        # shows whether the wasm toolchain was found
```

`out.wasm` is the program, `out.js` an ES module that loads and runs it in browsers and in
Node.js (>= 18), and `out.html` a page that runs it, shows its output in a console panel and
mounts GUI programs. Serve the directory over HTTP to open the page (`python3 -m http.server`,
then `http://localhost:8000/out.html`); browsers do not load modules from `file://`.

**Toolchain.** zig is the C-to-Wasm compiler (it bundles clang, wasm-ld and wasi-libc). It is
looked up as `$FIREFLY_ZIG` (a path or a command line), `zig` on `PATH`, then
`python3 -m ziglang` (`pip install ziglang`). If there is none, Firefly
fetches it once ([tools.md](tools.md#with-and-without-a-c-compiler)). `run --target wasm` also needs `node` (or
`$FIREFLY_NODE`). The first build compiles the C runtime and wasi-libc (about 30 s); later
builds take well under a second.

Flags: `--no-bounds-checks` as for native builds; `--export f,g` exports functions (below).
Environment: `FIREFLY_WASM_STACK` (C shadow-stack bytes, default 16 MiB),
`FIREFLY_WASM_CFLAGS` (extra zig cc flags), `FIREFLY_KEEP_C=1` (also write `out.c`).

## What works

Everything in the language and the standard library that does not need threads, sockets,
SQLite or machine code: classes, closures, generics, exceptions, collections, strings,
units, autodiff, maps, unsafe raw memory, **JSON** (`parse_json`, builders, pretty printing,
`html_escape`, URL encoding), files (Node: the real file system; browser: an in-memory map),
stdin, args, env, time, random numbers, and the **GUI library** (`ui_app`, below).

Programs that use something unavailable are rejected at build time with the reason:

| feature | error |
|---|---|
| `go`, `async`/`await`, `Channel`, `Mutex`, `Atomic`, `parallel_for` | threads are not available on the wasm target yet |
| HTTP server, blocking client (`http_get`), sockets | networking (sockets, the HTTP server and client) is not available on the wasm target |
| `db_open` & co. | SQLite databases are not available on the wasm target |
| `__catch` (panic recovery, used by the HTTP server and `db.transaction`) | recovering from panics (__catch) is not available on the wasm target yet |
| `asm` blocks | inline assembly (`asm`) is machine code for x86-64/AArch64 ... |

`http_get`/`http_request` are deliberately not mapped to `fetch`: a blocking call cannot wait
for a Promise on the browser's main thread (it would need JSPI or a worker with synchronous
XHR). Use the non-blocking client instead — `fetch(url, cb)`, `fetch_json`, `post_json`, ... —
whose callback runs from the JavaScript event loop and redraws a mounted `ui_app`
([fullstack.md](fullstack.md)).

Safepoint polls that the multi-core runtime inserts into generated code (`FF_POLL()`) compile
to nothing on this single-threaded target.

## Using the module

```js
import run, { load } from "./out.js";

const app = await run({ args: ["a", "b"] });   // instantiate and run the top-level code
console.log(app.code);                         // exit code (0, or the code passed to exit())

const app2 = await load({                      // instantiate without running
  stdout: text => panel.append(text),          // default: process stdout (Node) / console (browser)
  stderr: text => panel.append(text),
  stdin: "line 1\nline 2\n",                   // default: process stdin (Node) / empty
  env: { FIREFLY_GC_THRESHOLD: "1000000" },    // default: process.env (Node) / {}
  files: { "data.txt": "1 2 3" },              // in-memory files (default under Node: the real fs)
  imports: { myfn: x => x * 2 },               // extern functions, see below
  ui: { root: document.getElementById("app") } // where GUI programs mount (default #ui-root / body)
});
app2.main();                                   // returns the exit code
```

Panics and runtime errors print the same messages as native builds (to stderr) and make
`main()` return 1; a Wasm trap (e.g. stack overflow) is reported as `runtime error: ...`.

## JavaScript interop

**Calling JavaScript (`extern`).** An `extern` function becomes a Wasm import from module
`env`, supplied in `options.imports`:

```firefly
extern float js_scale(float x)
extern void show(int v)
print(js_scale(1.5))
```
```js
await run({ imports: { js_scale: x => x * 2, show: v => console.log(v) } });
```

Extern signatures are limited to numbers, chars and bools by the checker. Floats arrive as JS
numbers; ints, chars and bools arrive as numbers too (converted from Wasm i64/BigInt) and a
returned number is truncated to an integer. Calling an extern that was not supplied raises
`extern function 'x' was not provided`. Externs that name a C math function with an all-float
signature (`sin`, `cbrt`, `hypot`, `pow`, ...) and `abs`/`labs`/`llabs` are bound to the
runtime's C library instead, so programs using libm through `extern` (tests/programs/ffi)
work unchanged. `link "..."` is ignored on this target.

**Calling Firefly (`// @export`).** Put `// @export` on the line before a top-level function
(or pass `--export name,...`); it is exported under its own name and wrapped in `app.exports`:

```firefly
// @export
int add(int a, int b) { return a + b }

// @export
string greet(string name) { return "Hello, " + name + "!" }
```
```js
const app = await run();
app.exports.add(2, 3);          // 5
app.exports.greet("web");       // "Hello, web!"
```

Parameters and results may be ints (sized ints, chars; passed as numbers or BigInts, returned
as numbers, exact up to 2^53), floats, bools and **strings** (converted to and from UTF-8).
Run `main()` (or `run`) before calling exports: it initialises the program's globals.
Lower-level helpers: `app.newString(s)` returns a Firefly string pointer, `app.readString(p)`
reads one, `app.pin(p)` / `app.unpin(p)` keep a value alive while JavaScript holds it,
`app.gc()`, `app.heapBytes()`, `app.instance`, `app.memory`.

## GUI programs in the browser

The UI library (`src/std/ui.ffx`, protocol in docs/ui-protocol.md) runs unchanged; the
three GUI examples were tested in headless Chrome by clicking, typing, selecting and sliding
(`tests/wasm/gui_browser.mjs`). The backend is `web/ui.js`, embedded into `out.js` when a
program uses the library; the runtime's 35 `__ui_*` builtins (`rt-c/ui.c`) are imports from
module `firefly_ui`.

* Each frame runs the view closure (runtime export `ff_call_closure0`); the builtins build a
  tree of widget records and answer from pending input; the frame re-runs while it reported an
  interaction (at most 4 times), then the tree is reconciled into the DOM. Elements are keyed by
  widget identity (`OK`, `OK#2`, `Color/Blue`), so focus and caret survive frames.
* rows/columns are flex boxes (gap 8 px), headings/text are blocks, `button`/`checkbox`/
  `range`/`text`/`select`/radio inputs/`progress` are native controls, canvases are `<canvas>`
  elements redrawn each frame from the recorded commands (2D context). DOM events become the
  next frame's input: a click makes `button` return true, an `input` event makes
  `text_input`/`slider` return the element's value, `change` updates checkbox/select/radio;
  pointer events over a canvas feed `mouse_x/mouse_y/mouse_down`. When the program changes a
  value (e.g. clears a field) the element follows.
* `__ui_run` cannot block a browser tab: in a page it mounts the app (in `#ui-root`, or
  `options.ui.root`) and returns, so statements after `ui_app(...)` run immediately (as the
  protocol allows); frames then run from events and from `requestAnimationFrame` while the
  view calls `request_redraw()`. `close()` removes the app.
* Scripted runs (`ui_script(...)` / `FIREFLY_UI_SCRIPT`), `FIREFLY_UI_HEADLESS=1`, and any run
  without a DOM (Node) are headless and synchronous: `__ui_run` returns after the script, as on
  the desktop. Script steps act on widgets by identity rather than pixel geometry, so
  tests/programs/ui_logic gives the same output as natively; `clickat:x,y` and `move:x,y` are
  not supported, and `FIREFLY_UI_SNAPSHOT` writes no PNG.

## How it works

```
typed IR ─ cgen (the C backend) ─ C ─ src/wasm.rs rewrite ─ zig cc -target wasm32-wasi ─ out.wasm
                                                                 + rt-c/*.c (C runtime)
```

* **C runtime (`rt-c/`).** A C implementation of the runtime functions in `rt/` (Rust's
  wasm32 standard library is not available here): `gc.c` (allocator + collector), `text.c`
  (strings, Rust-identical `{:?}` / `{:.N}` float formatting, lossy UTF-8, parsing with Rust's
  rules), `coll.c` (arrays, lists, insertion-ordered maps — same layouts and hashing), `sys.c`
  (output buffering, panics and runtime errors with identical messages, time, random numbers,
  args/env via WASI, files via small JS imports, the entry point and the JS-facing exports),
  `json.c` (JSON parser/quoting and web text helpers, same messages as `rt/src/json.rs`),
  `ui.c` (GUI builtins → JS), `net.c` (`fetch` → JavaScript `fetch`, see docs/fullstack.md),
`fmath.c` (see Floating point). Prototypes come from
  `firefly_rt::table()` as for the C backend; at build time every runtime function the program
  calls is checked against the C runtime, and missing ones give an error naming the feature.
* **Generated C rewrite (`src/wasm.rs`).** The C backend's output is used unchanged except for
  GC root slots (below), vtables (on wasm32 a pointer cast to a 64-bit integer is not a
  link-time constant, so entries become `{32-bit pointer, 0}` pairs with the same 8-byte
  little-endian layout), `FF_POLL()` as a no-op, extern bindings and export wrappers.
* **JS glue (`web/glue.js`).** Its own small WASI implementation (args, environ, clocks,
  fd_write/fd_read, poll_oneoff for `sleep_ms`, random_get, proc_exit), file imports, extern
  and export wrappers, and the UI backend when used. It does not use Node's `wasi` module, so
  the same file runs in browsers.

### Garbage collection

The native collector scans the machine stack conservatively. WebAssembly locals live outside
linear memory and cannot be scanned, so on this target:

* every function that may hold a heap pointer across a call gets a `volatile i64 ffr[N]`
  array, which clang must keep in the C shadow stack in linear memory, and the value is copied
  into its slot when assigned. The collector scans the shadow stack (`[sp, __stack_high)`)
  conservatively, plus registered globals and pinned values;
* the heap does not move, so the copy in the Wasm local stays valid: slots are write-only (no
  reloads) and the optimiser keeps working on the locals;
* only values that may be pointers get slots: pointer-typed variables (by their Firefly type),
  and temporaries whose definition is not provably numeric *and* that are live across a call
  that can allocate (textual liveness; uses inside a loop extend to the whole loop). Functions
  using raw-memory builtins (`unsafe`) root every integer;
* the runtime needs no roots of its own: a collection only starts when a runtime entry point
  polls, before it allocates anything, when all live values are in compiled frames. JS-created
  strings passed to exports are rooted by the callee's parameter slots.

Numeric code pays nothing: fib, sieve, mandel and matmul get 0–3 root stores, all outside
their loops. On an allocation-heavy program (tests/programs/gc_stress) the root stores cost
between −2% and +13% in repeated runs on a shared machine, i.e. close to noise (collection
disabled in both builds to compare). The heap is a segregated-fit
allocator (64 KiB blocks, 36 size classes, a page table for O(1) interior-pointer lookup;
objects over 16 KiB get their own spans). `FIREFLY_GC_THRESHOLD` works as natively;
`FIREFLY_GC_POISON=1` overwrites freed objects. `tests/wasm.sh` runs every program a second
time with a 4 KiB threshold; `--gc-threshold 1` collects at every allocation. Building with
`FIREFLY_WASM_NO_ROOTS=1` (root slots off) makes 34 of those runs fail, which shows the tests
exercise the root finding.

### Floating point

Float formatting is byte-identical to the Rust runtime. Native builds call the platform libm
(glibc on Linux); zig's wasm libm differs from glibc in the last bit for 1–50% of arguments
depending on the function. `rt-c/fmath.c` replaces it: `exp`, `log`, `pow`, `sin`, `cos`,
`tan`, `atan`, `atan2`, `asin`, `acos` are evaluated in double-double arithmetic and rounded
once (correctly rounded); `cbrt`, `hypot`, `log10`, `sinh`, `cosh`, `tanh` follow glibc's
algorithms. Against glibc 2.39 on 400 000 random arguments each, `cbrt` and `hypot` match
exactly and the others differ in 0.04–0.2% of results — cases where glibc itself is not
correctly rounded (verified with 60-digit arithmetic for samples). `sqrt`, `floor`, `ceil`,
`round`, `fmod` and arithmetic are exact everywhere.

## Limitations

* No threads, sockets, SQLite, panic recovery or inline assembly (build-time errors above).
  HTTP requests go through the non-blocking `fetch` API.
  `sleep_ms` works (busy-waits in a browser page), `cpu_count()` returns 1.
* Recursion depth is limited by the JS engine's stack (`firefly run --target wasm` runs Node
  with `--stack-size=4000`; browsers allow less); overflow reports
  `runtime error: stack overflow`.
* Exports take and return numbers, bools and strings only; externs only numbers.
* GUI: no pixel-geometry script steps or PNG snapshots in the browser backend; the look is
  the browser's native controls, not the desktop renderer's.
* Up to 4 GiB of memory (wasm32).

## Planned

* WebSocket, and a non-returning `__ui_run` through JSPI (`WebAssembly.Suspending` /
  `promising`), which lets a Wasm call wait for a Promise.
* Threads through Web Workers and shared memory.
