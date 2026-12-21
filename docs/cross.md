# Cross-compiling

```
firefly build --target windows-x64 prog.firefly -o prog       # prog.exe
firefly build --target linux-arm64 prog.firefly -o prog-arm64
firefly build --target macos-arm64 prog.firefly -o prog-mac
firefly build --target linux-x64-static prog.firefly           # portable static Linux binary
firefly info                                                   # lists the targets, says whether zig was found
```

| `--target` | zig triple | output | aliases |
|---|---|---|---|
| `linux-x64` | `x86_64-linux-musl` | static ELF | `linux` (on x86-64), `x86_64-linux-musl`, `linux-amd64` |
| `linux-arm64` | `aarch64-linux-musl` | static ELF | `aarch64-linux`, `linux-aarch64` |
| `windows-x64` | `x86_64-windows-gnu` | `.exe` (console) | `windows`, `win64`, `x86_64-windows-gnu` |
| `windows-arm64` | `aarch64-windows-gnu` | `.exe` (console) | `windows-arm64` |
| `macos-x64` | `x86_64-macos.11.0` | Mach-O | `x86_64-macos`, `darwin-x64` |
| `macos-arm64` | `aarch64-macos.11.0` | Mach-O (ad-hoc signed) | `macos`, `mac`, `aarch64-macos` |

A target that is the host itself (`--target linux-x64` on x86-64 Linux, `native`) is the
ordinary build with the full Rust runtime. Append `-static` (`linux-x64-static`) or name the
musl triple to get the zig-built static binary for the host too. Windows outputs get `.exe`
when `-o` has no extension.

**Toolchain.** zig is the C compiler, linker and libc provider for every target (it ships
musl, MinGW-w64 and macOS libSystem stubs). It is found as for the wasm target:
`$FIREFLY_ZIG`, `zig` on PATH, or `python3 -m ziglang` (`pip install ziglang`). Nothing else
is needed — no SDKs, no sysroots. The first build per target compiles the C runtime and libc
(10–30 s); later builds take about a second. `FIREFLY_CROSS_CFLAGS` adds zig cc flags,
`FIREFLY_KEEP_C=1` keeps the generated C next to the output.

## What works

Everything the [wasm target](wasm.md) supports, with the operating system behind it instead
of JavaScript: classes, closures, generics, exceptions, collections, strings, units, autodiff,
maps, `unsafe` raw memory, JSON/HTML/URL helpers, real files, stdin, command-line arguments,
environment variables, time, random numbers, `sleep_ms`, `exit`, and `extern` calls to libc
and libm functions. Output (including float formatting and libm results) is byte-identical to
host builds for every test program.

Rejected at build time with the reason:

| feature | error |
|---|---|
| `go`, `async`/`await`, `Channel`, `Mutex`, `Atomic`, `parallel_for` | threads are not available when cross-compiling for *target* |
| HTTP server/client, sockets | networking ... is not available when cross-compiling for *target* |
| `db_open` & co. | SQLite databases are not available ... |
| `ui_app` (desktop GUI) | the desktop GUI (ui_app) is not available ... |
| `__catch` (panic recovery) | recovering from panics (__catch) is not available ... |
| `link "foo"` (a C library other than libc/libm) | it links the C library 'foo' (`link`), and no copy of it for *target* is available here |
| `asm` that does not assemble for the target's CPU | its inline assembly (`asm`) does not compile for aarch64 ... |

x86-64 inline assembly works on the x86-64 targets (Linux, Windows, macOS).

## How it works

The Rust runtime (`rt/`) cannot be cross-compiled here (no Rust standard library for other
targets is available), so cross builds use the C runtime written for WebAssembly (`rt-c/`),
which mirrors the Rust runtime's object layouts, output formatting and error messages:

```
typed IR ─ cgen (C backend) ─ C ─ src/cross.rs (small rewrite) ─ zig cc -target <triple> ─ executable
                                                                   + rt-c/*.c (C runtime)
```

* **`rt-c/native.c`** is the operating-system layer that replaces the WASI/JavaScript parts of
  `sys.c` (those are compiled only for `__wasm__`): the C `main`, arguments, environment and
  files through libc on Linux/macOS and the Win32 API on Windows (UTF-16 ↔ UTF-8 for
  arguments, environment and paths; stdout/stderr in binary mode, so `\n` is not turned into
  `\r\n`; the console code page is set to UTF-8). File errors read like Rust's
  (`No such file or directory (os error 2)`; Windows: the system message). The program runs on a
  thread with a 1 GiB reserved stack, like the Rust runtime, so deep recursion behaves alike.
* **Garbage collection: conservative native stack scanning.** The wasm target needs per-frame
  root slots because WebAssembly locals are invisible to the collector. Native machine stacks
  are scannable, so the generated C is used without root slots, exactly as the host build
  does with the Rust runtime: the collector spills callee-saved registers
  (`__builtin_unwind_init`) and scans `[sp, stack top)` word by word, plus registered globals.
  The heap is the same non-moving segregated-fit heap as on wasm, with a two-level page table
  over the 48-bit address space instead of the flat 4 GiB table (`rt-c/gc.c`). This is simpler
  and faster than the slot rewrite (no extra stores) and was checked by disabling the scan:
  the GC tests then fail immediately. `FIREFLY_GC_THRESHOLD` and `FIREFLY_GC_POISON` work.
* **The rewrite** (`src/cross.rs`): safepoint polls compile to nothing (single-threaded
  runtime); `sin`, `pow`, `exp`, ... are mapped to the runtime's glibc-compatible libm
  (`rt-c/fmath.c`), so musl, MinGW and macOS print the same digits as glibc builds;
  `abs`/`labs` externs get width-correct adapters (`long` is 32-bit on Windows); every runtime
  function the program calls is checked against the C runtime.
* Linux binaries are fully static (musl). Windows binaries use the Universal CRT that ships
  with Windows 10 and later (plus kernel32/shell32). macOS binaries need macOS 11 or later and
  link only libSystem; arm64 binaries carry the ad-hoc signature macOS requires.

## What was tested

`tests/cross.sh` builds every test program and example for each target, checks the format with
`file`, and runs what can run here, comparing stdout byte for byte with the expected output —
each run twice, the second time with a 4 KiB GC threshold:

| target | built | run | how |
|---|---|---|---|
| linux-x64 (static musl) | 40 / 40 eligible | 40, all match | directly |
| linux-arm64 | 39 / 39 | 39, all match | `qemu-aarch64-static` (user-mode emulation) |
| windows-x64 | 40 / 40 | 40, all match | Wine 9.0 (64-bit) |
| macos-x64 | 31 / 31 (tests only) | not run | Mach-O x86_64 header checked; no macOS here |
| macos-arm64 | 30 / 30 (tests only) | not run | Mach-O arm64 header + code signature checked |
| windows-arm64 | built by hand only | not run | PE header checked |

(Eligible: 31 of the 39 test programs plus 9 examples; the other 8 use threads, networking,
SQLite or the GUI and are rejected with the errors above. On arm64 `inline_asm` is rejected
as well: its assembly is x86-64.)

Typical sizes (stripped): hello world 63 KB (linux-x64), 71 KB (linux-arm64), 108 KB
(windows-x64), 33/71 KB (macos-x64/arm64); `tests/programs/json` 82–127 KB. A host build with
the Rust runtime is about 6 MB, dynamically linked against glibc.

## Limitations

* No threads, sockets, HTTP, SQLite, desktop GUI or panic recovery on cross targets. Porting
  threads means making the C collector multi-threaded (stop-the-world with safepoints and
  per-thread stack scanning, as `rt/` does) plus channels, mutexes and atomics in C — not a
  small change, so they remain host-only for now. Build on the target OS (with the Rust
  runtime) for those features.
* `extern` is limited to libc/libm functions; `link "lib"` libraries are not available.
* macOS binaries were never run (no macOS machine was available); Windows was tested under
  Wine, not on real Windows.
* `cpu_count()` returns 1.
