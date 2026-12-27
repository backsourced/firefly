# Firefly built in Firefly

Firefly's compiler is written in Rust. The plan is to write it in Firefly itself, step by step. This page says what exists, what the rules are, and how
to get back if something goes wrong.

## What exists

| Part | In Rust | In Firefly (`selfhost/`) |
|---|---|---|
| Words and signs, macros, syntax tree | yes | yes, with the same result and the same messages |
| Modules, types, all other checks | yes | no |
| The checked program ([ir.md](ir.md)) | yes | reader and writer |
| Machine code (Cranelift), and the way through a C compiler | yes | used from Firefly through a bridge |
| Runtime: memory, threads, files, network | yes | stays in Rust |

The parts in Firefly are not used by the released compiler yet.

**The bridge** (`selfhost/backend.ffx`, `src/backend.rs`) lets a compiler written in Firefly hand its program to the back end:

```
import "selfhost/backend"
build(program, "app")           // an executable
run_next(program, ["argument"]) // runs it as soon as this one has ended
```

`firefly run` has the back end at hand. For an executable, `firefly build --with-backend compiler.ffx` puts it in; the result is as large as Firefly itself.
`tests/bridge/tiny.ffx` is a small compiler in 180 lines that does all this. It runs on Linux, Windows and macOS in the tests.

## The rules

1. **One step back.** The source in `selfhost/` has to compile with the newest *released* Firefly, not only with the one being made. A new feature of the language can be used there one
   release after it came. `tests/last_release.sh` downloads that release and tries.
2. **Two at once.** As long as a step exists twice, a change goes into both. `tests/selfhost.py` compares words, syntax trees and messages on every program here and on
   thousands of damaged ones, `tests/steps.py` the checked programs.
3. **The same in, the same out.** One program gives one executable, byte for byte, in every folder and on every run (with the same Firefly, options and C compiler on the same system). Then a compiler that has built itself can be compared with one built by
   it: `tests/bootstrap.sh`. Debug builds (`--debug`) and profiles are left out: they name the folder of the source.
4. **It stays fast.** `tests/limits.py` sets limits for time and memory on a program of 30,900 lines, and for the steps in Firefly next to those in Rust.

## The way back

A compiler that needs itself to be built is lost if the last working copy is lost. So there has to be a way to a working compiler that needs no Firefly at all:

1. Every release since 2.2 comes with **`firefly-source.tar.xz`**: the source of that version, and of every library it uses. Its checksum is in the signed `release.txt`.
2. Unpack it, and start `bash packaging/from-source.sh` in it. It needs Rust, a C compiler and about 10 minutes, but no internet. `SOURCE.txt` names a version of Rust that works.
3. The script builds the compiler from Rust, builds the parts in Firefly with it, and lets a compiler in Firefly build itself.
4. From there, each later version can be built with the one before it.

This way is tried before each release on a machine that is cut off from the network, and four times a year for the newest release, with the Rust of its time and with today's.

When the compiler in Firefly becomes the one that is released, the last version in Rust stays available like this, and the parts that stay in Rust (runtime, Cranelift) keep coming in the same archive.
To replace a broken release by the way back, publish a new version from the last good commit; `firefly upgrade` installs it like any other.
