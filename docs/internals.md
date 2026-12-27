# How Firefly works inside

```
source → lexer → macro expansion → parser → type checker (Hindley–Milner inference,
monomorphization) → typed IR (HIR) → { Cranelift JIT | Cranelift object | C source }
```

* Generics are monomorphized; interface/class methods use virtual dispatch, devirtualized
  when a slot has a single implementation program-wide.
* Memory is managed by a conservative, non-moving, incremental mark-sweep garbage collector
  (scans stacks and registers; x86-64 and ARM64); see "Memory and GC" below. There is no
  borrow checker — the GC makes one unnecessary.
* `Thread` is a thread of the system, and they run in parallel. Light tasks (`go_light`, `spawn_light`)
  are far cheaper: a stack of their own each, run by a few system threads, and put aside while
  they wait for the network, a lock, a channel or a sleep. The collector's short stop-the-world steps use
  safepoints: compiled code polls a global flag at loop back-edges and at returns after calls
  (one load and a never-taken branch), and threads waiting in `join`, a lock, a channel,
  `sleep_ms` or a blocking OS call are in a *safe region* and need not stop. Each thread
  allocates from its own blocks, so allocation rarely touches the shared heap lock.
* `Mutex`, `Condition`, `Atomic` (sequentially consistent), `Channel`, `WaitGroup` and
  `RwLock` are thread-safe; **`List`, `Map`, `Set`, arrays and objects are not** — guard
  shared mutable collections with a `Mutex`. If every thread is blocked waiting on the others
  the program stops with `deadlock: all threads are blocked`. Closures copy captured locals they
  do not themselves assign, so share state between threads through objects, arrays or
  `Atomic`s rather than plain local variables.
* Exceptions are ordinary return values underneath: a method marked `throws` returns its value or the
  exception. Runtime errors (a bad index, a failed cast) unwind the stack.
* Whole-number arithmetic uses the processor's overflow flag; where the compiler can prove that nothing overflows, such as
  a loop counter below a length, the check is left out.
* Units of measure are checked then erased, so they cost nothing at run time.
* The runtime is a small Rust crate (`rt/`) linked into every native binary; `firefly build`
  needs no Rust at run time.
* Without a C compiler, `firefly build` makes its machine code with Cranelift, as `firefly run` does, and puts it
  behind a ready-made executable that holds the runtime (`src/image.rs`, `rt/src/program.rs`). At start-up that
  executable brings the code into memory and fills in the addresses of the runtime's functions, in about a millisecond. No
  linker takes part, so it is the same on every system.
* Between the checker and the code generators, a program can be written to a file and read again ([ir.md](ir.md)). The same source always gives
  the same executable, whatever folder it is in ([bootstrap.md](bootstrap.md#the-rules)).

## Speed techniques

**Bounds-check elimination** (`src/bce.rs`, both back ends): in a counted `for` loop whose
variable is not assigned in the body, an index `x[i + k]` in `for i in c..x.len() - d` (also via
`int n = x.len()`, and for-each loops) is proven statically. Otherwise, accesses executed on every
iteration whose index is affine in the loop variable (`x[i]`, `x[i + c]`, `x[i * n + j]` with
loop-invariant `n`, `c`) get one combined test before the loop (null, range of the first and last
index, and overflow bounds); if it passes, a copy of the loop without those checks runs, else the
original checked loop runs — same results and same errors either way. The indexed value must be a
local not assigned in the loop; for a `List`, the loop may not call anything that could change its
length (Firefly functions, methods, closures, or runtime calls taking non-scalar arguments).
Accesses under `if`/`match`/`&&`/`||` are only eliminated when statically proven; `while` loops,
fields and globals are not analysed.

`--no-bounds-checks` still removes all remaining array/list bounds checks program-wide — an
out-of-range index is then undefined behaviour instead of a clean error. Use it only on tested code.

**Compact arrays**: `u8`/`i8`/`bool` arrays use 1 byte per element, `i16`/`u16` 2,
`i32`/`u32`/`f32`/`char` 4 (`f32` stored as real 32-bit floats); a 100-million-element `u8[]`
takes ~100 MB peak RSS instead of ~785 MB. Lists use 8-byte slots.

**Value classes in lists** (`src/vlayout.rs`): a `List` of a `value class` with up to 31 fields holds the fields themselves, one slot of 8 bytes
each, and no pointers to objects. The flags of a list say how many slots an element takes (`rt/src/coll.rs`). Library functions that hand elements around one
by one still get them in a small object.

**Text**: `==` with a text written in the program, a `match` on texts and `byte_at` are compiled in place, and need no call.

**Large programs** (`src/cparts.rs`): when the generated C is longer than 600 KB, it goes to the C compiler in parts of about 250 KB, as many at a time as there
are processors. A part holds the functions of whole source files. Functions of up to 3000 bytes that other parts use are copied into those as
`inline`, so that the program is as fast as if it had been compiled in one piece. Finished parts are kept in the cache, by the hash of their text: after a small change
only one or two are compiled again. `FIREFLY_C_PART_SIZE=<bytes>` sets another size, for tests.

## Memory and GC

Firefly has a **conservative, non-moving, incremental mark-and-sweep collector** built for
programs that must not stutter: servers, interactive apps, anything that draws.

* **Heap**: segregated size classes in 64 KiB blocks plus a page table, so the "is this word a
  pointer?" test of conservative scanning is O(1). Each thread allocates from its own blocks, without a lock. Objects never move, so C code and raw pointers stay valid.
* **Allocation without a call**: while a program has one thread, the compiled code takes small objects out of a *window*, a run of free places that lie next to
  each other: compare, add, done (`Win` in `rt/src/gc.rs`). Only when the window is used up does the runtime look for the next one, by reading the states of
  eight objects at a time.
* **Incremental marking** (default): a cycle starts with a stop-the-world step that only scans
  stacks, registers and globals (tens of µs) and turns on a **write barrier**. Marking then runs
  in short slices (pause target 1 ms) paid for by allocation, or in idle time via `gc_step`. The
  barrier is snapshot-at-the-beginning (Yuasa): before a pointer field, element or global is
  overwritten while marking runs, the old value is logged; new objects are born marked. Stacks
  are never rescanned, and a second short stop-the-world step at the end collects the
  threads' barrier buffers. Outside marking the barrier is one load and a never-taken branch.
  Compilers emit it at pointer stores into existing objects and globals (Cranelift, C, and the
  wasm/cross targets via the C runtime); the runtime's own collection code uses it too.
* **Lazy sweeping**: dead objects are freed block by block: on demand when a size class needs a
  block, and a few blocks per allocation slow path. No step sweeps the whole heap.
* **Pacing**: marking starts after the program has allocated half the live heap's size since the
  last cycle (`FIREFLY_GC_TRIGGER=<percent>`). It is timed to finish before the heap reaches about
  2× live. A small heap is not worth collecting often, so there is a lowest amount: 16 MB, which doubles up to 64 MB while collecting takes more than a tenth of the time, and
  goes back when it takes less than a fiftieth. `FIREFLY_GC_THRESHOLD=<bytes>` fixes it. Work done in `gc_step` counts, so allocation only "assists" when marking falls behind.
* `gc_set_mode("stw")` (or `FIREFLY_GC_MODE=stw`) marks everything in one pause instead. This
  gives slightly higher throughput and long pauses.

```
gc_step(2000)                 // up to 2 ms of collector work now (end of a frame); true when idle
gc_collect()                  // full collection now (loading screens)
gc_set_mode("incremental")    // or "stw"
gc_set_pause_target_ms(0.5)   // longest collector slice the program should see
GcStats s = gc_stats()        // cycles, pauses (p50/p99/p99.9/max), stop-the-world steps, heap, live
gc_reset_stats()
```
`run_game` (std/gfx.ffx) calls `gc_step` with each frame's idle time automatically.
`FIREFLY_GC_STATS=1` prints a summary at exit.

**Measured** with `bench/gc_pause.ffx`, a game-like loop. It keeps a 100 MB long-lived scene
(374k nodes with vectors, names, child lists, arrays and an index map). Each frame spawns 1000
particles living 2–20 frames, re-allocates every particle position, re-positions 2000 random scene
nodes (pointer stores into the old heap) and builds HUD strings: about 1 MB of garbage per frame.
The program ran as a native executable (C backend) for 600 frames on a shared 2-core x86-64 box
(load average 2.7–4). A "pause" is any slice of collector work inside the program's thread;
wall-clock values include preemption by other processes, so the thread's CPU time is shown too.

| collector | 600 frames | GC pauses p50 / p99 / max (wall) | max (CPU time) | peak heap |
|-----------|-----------:|-----------------------------------|---------------:|----------:|
| before: stop-the-world, ordered-map heap | 14.0–16.1 s | 1705 / 2163 / 2163 ms | — | 192 MB |
| stop-the-world (`gc_set_mode("stw")`) | 1.8–2.2 s | 0.03 / 0.1 / **78–128 ms** | 78–121 ms | 199 MB |
| incremental (default), frames back to back | 2.2–2.8 s | 0.035 / 0.7–0.9 / 4–8 ms | **1.0–1.06 ms** | 141 MB |
| incremental, 60 fps with `gc_step` in idle time | — | 0.03 / 0.08 / **0.12–0.26 ms** | 0.26 ms | 162–171 MB |

* Stop-the-world steps of the incremental collector (root scan, end of marking): max 0.04–0.09 ms.
* The incremental collector's own work never exceeded ~1 ms of CPU per slice. The longer
  wall-clock outliers (4–8 ms, and up to 15 ms on runs at load ~5) were the OS running other
  processes on this shared machine.
* Throughput: incremental collection costs ~15–25% more time than stop-the-world on this
  GC-bound benchmark. Collector work is 30–40% of the run here: it runs 8 cycles instead of 6 and
  keeps the heap smaller. Programs that allocate less pay proportionally less.
* At 60 fps, about 1.6 s of the 10 s run was collector work moved into idle time; in-frame pauses
  stayed below 0.3 ms.
* WebAssembly (C runtime, single-threaded, same design): stop-the-world max pause 352 ms;
  incremental max 8–9.5 ms wall-clock under load 14, with p99 4.5 ms. The wasm build has no
  CPU-time clock; its sweeping slices landed on exact multiples of 4 ms, typical of preemption.

**Write-barrier cost** (best of 5–7, ms; "no barrier" = built with `FIREFLY_NO_WB=1`). fib,
sieve, mandel, matmul and nbody store no pointers in their loops and are unchanged within noise.
`bench/ptr_store.ffx` is a worst case: a tight loop of nothing but pointer stores (fields, list and
array elements) into old objects.

| benchmark | old runtime | new, no barrier | new, with barrier |
|-----------|------------:|----------------:|------------------:|
| ptr_store, C backend | 204 | 163 | 178–185 (+10%) |
| ptr_store, Cranelift | 182 | 168 | 222 (+32%) |
| sieve, C backend | 689 | 690 | 705 |
| fib / mandel / matmul / nbody (C) | 232 / 349 / 54 / 360 | 218 / 350 / 60 / 362 | 233 / 353 / 53 / 348 |

The Cranelift barrier calls a register-preserving stub (x86-64), so the never-taken call does not
force spills. On AArch64 it is an ordinary call.

**Testing.** `tests/gc_stress.sh` runs every test program on the JIT and as a C-backend
executable under five settings: allocation windows on as in a normal program, a 4 KiB threshold, a 1-byte threshold (every allocation through
the collector), tiny marking slices (`FIREFLY_GC_SLICE_BYTES=64`, so marking is active almost
all the time), and stop-the-world mode, all with freed memory poisoned (`FIREFLY_GC_POISON=1`).
That is about 700 runs. `tests/programs/gc_barrier.ffx` is a barrier torture test: four threads move
objects between array slots, fields, list elements, map values and globals while marking runs,
in exactly the pattern that loses objects without a barrier. It crashes with
`FIREFLY_GC_NO_BARRIER=1` and passes with the barrier. It is also part of `tests/parallel_stress.sh`.

## Repository layout

```
selfhost/         parts of the compiler in Firefly: lexer, macros, parser, the form of checked programs (ir.md) and the
                  way to the back end. bootstrap.md says how they are kept equal to those in src/
src/              compiler: lexer, macros, parser, modules.rs, checker (src/check/), HIR, bce.rs,
                  codegen.rs (Cranelift), cgen.rs (C), wasm.rs, cross.rs, lsp.rs, webproj.rs
src/std/*.ffx     standard library in Firefly: core, collections, units, autodiff, math3d, JSON,
                  HTTP/WebSockets/auth/SQL, gfx + game kit (game, physics2d/3d, model, audio,
                  assets), component UI (app, components, style), immediate-mode ui, gc
rt/               native runtime (Rust): GC, threads, collections, I/O; rt/src/backend (server
                  core, WebSockets, crypto, PostgreSQL), rt/src/gfx (wgpu engine), rt/src/audio,
                  rt/src/ui2 (component UI desktop host), rt/src/gui (immediate-mode GUI, main thread)
rt-c/             the runtime in C (WebAssembly and cross targets)
web/              JS glue, page template, browser hosts: ui.js (immediate GUI), app.js
                  (component UI), gfx.js (game engine on WebGL2 + WebAudio)
editors/vscode/   VS Code extension
docs/             the documentation; its examples are run by the tests
examples/         sample programs: links/ (web service), logstat/ (command-line tool), chat/,
                  fullstack-todo/, website/, notes-app/, dashboard, platformer/ (game), ...
tests/            programs/ (golden output), errors/, gfx/ (golden images), *.sh suites:
                  c_backend, wasm, cross, fullstack, server, web_game, ui, parallel_stress, gc_stress
bench/            benchmarks vs Rust; gc_pause, server_bench.sh + load/
.github/workflows CI for Linux, Windows and macOS
```
