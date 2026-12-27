# Contributing to Firefly

Bug reports, fixes, documentation, examples and ideas are all welcome. You don't need to know the
compiler to help: a small program that breaks Firefly is one of the most useful things you can send.

## Report a bug

[Open an issue](https://github.com/backsourced/firefly/issues/new/choose) with the smallest program
that shows the problem, what you expected, what happened, and the output of `firefly info`.

If the bug is a security problem, such as a way around the login or session helpers, report it
privately with "Report a vulnerability" on the
[Security tab](https://github.com/backsourced/firefly/security) instead.

## Suggest a change to the language

Open an issue before you write code. Say what you are trying to do, how you do it today, and show how
the new code would look. Firefly aims for written-out types, little boilerplate, and code a beginner
can read. A change that breaks existing programs needs a rule in `firefly upgrade <folder>` that converts them.

Good places to start are the [known gaps](docs/limits.md), and trying Firefly on systems that
[compatibility.md](docs/compatibility.md#platforms) calls untested.

## Build it

You need [Rust](https://rustup.rs) and a C compiler (gcc or clang).

```sh
git clone https://github.com/backsourced/firefly
cd firefly
(cd rt && cargo build --release)
cargo build --release
./target/release/firefly run examples/hello.ffx
```

The first build takes 5 to 12 minutes and about 6 GB of memory.

For the browser and cross-compiling targets, also run `pip install ziglang`.

## Test it

| Command | Checks | When to run it |
|---|---|---|
| `tests/quick.sh` | every program in `tests/programs` | while you work, takes seconds |
| `cargo test --release` | the language, error messages and documentation examples | before every pull request |
| `(cd rt && cargo test --release)` | the runtime | after a change in `rt/` |
| `bash tests/c_backend.sh` | programs made with `firefly build` | after a change in `src/cgen*.rs` or `rt-c/` |
| `bash tests/c_parts.sh` | the same programs, compiled in small parts as large ones are | after a change in `src/cparts.rs` or `src/cgen*.rs` |
| `python3 tests/selfhost.py` | the first two steps of the compiler written in Firefly (`selfhost/`) against those in Rust | after a change in `src/lexer.rs`, `src/macros.rs`, `src/parser.rs` or `src/ast.rs`: make the same one in `selfhost/` |
| `python3 tests/steps.py` | every step of the compiler gives the same each time, and the written-down form loses nothing | after a change in the checker, `src/hir.rs` or `src/ir.rs`: make the same one in `selfhost/`, and raise the version of the form |
| `bash tests/bootstrap.sh` | the same file from every folder, and a compiler in Firefly that builds programs and itself | after a change in `src/backend.rs`, `src/image.rs`, `src/cgen.rs` or `src/debuginfo.rs` |
| `bash tests/last_release.sh` | the newest release can still compile `selfhost/` | after a change in `selfhost/`: new features of the language have to wait one release |
| `python3 tests/limits.py` | time and memory for a program of 30,900 lines | after a change that could make the compiler slower |
| `bash tests/wasm.sh`, `tests/ui.sh`, `tests/server.sh`, ... | one area each | after a change in that area |
| `bash tests/gc_stress.sh`, `tests/parallel_stress.sh` | memory and threads, about 20 minutes each | after a change to either |
| `bash tests/security.sh`, `tests/fuzz.sh` | attacks, random and damaged input | after a change to anything that reads what comes from outside |
| `bash tests/upgrade.sh`, `tests/packages.sh`, `tests/release.sh` | changed downloads and packages, wrong keys | after a change to `src/selfupdate.rs`, `src/packages.rs`, `src/signing.rs` or `packaging/` |

A test is a program `tests/programs/name.ffx` next to `name.expected`, which holds its exact output.

## Code that strangers can reach

Each of these rules stands for a hole that Firefly once had. Before you change the server, the client, a reader of data, the package manager or `unsafe` code in the
runtime:

1. **A length from outside is a wish.** Compare it with the bytes that are there before you use it as an index or reserve memory. Add and multiply
   sizes with `checked_` or `saturating_` functions, in C with 64 bits: `size_t` has 32 in WebAssembly.
2. **Never look at the same bytes twice.** Keep a position. Searching, or removing from the front, again for each piece makes the time grow with
   the square of the length. Add the new text to `tests/fuzz/linear.ffx`.
3. **Everything that can grow has a limit:** what is read, what waits to be sent, how deep it nests, how many parts it has.
4. **A name from outside is not a path, an option or a line.** Say which characters it may have; don't look for the bad ones. Line breaks and
   NUL never go into a header, an address, a command or a file name.
5. **User code can run in the middle.** `equals`, `hash`, `toString`, a comparison or a waiting call can change the very list or map that is being worked on,
   or fail. Take pointers and lengths again afterwards, and let go of locks with `defer`.
6. **An optimisation needs a proof.** Leave a check out only when nothing between the proof and the use can change the length. When in doubt, the check stays.
7. **A type is all of a type.** Compare type arguments as well as names.
8. **Text for another language is written by a function for that language:** `Html`, SQL parameters, C literals, JSON.
9. **Temporary files** come from `scratch::folder`, never from a name that others can guess. What is private is private from the moment it is created.
10. **A failure must not end the program.** The runtime is built with `panic = "abort"`: an index past the end in Rust stops the user's whole server. Return an error.
11. **A fix comes with the attack:** a test that fails without it.

## Release a version

For the maintainer. A new version number on `main` with a section in `CHANGELOG.md` makes the `release` workflow build, sign and publish it, once all tests pass on all systems. There is nothing else to do.

For this, GitHub needs your key once:

```
bash packaging/automatic.sh
```

tries the key (`~/.minisign/firefly.key`) and its password, and stores both as secrets of the environment `release`, which only `main` can use. `--off` takes them away again.
Without them, each version waits as a draft for

```
bash packaging/sign.sh 1.3.0
```

on your own computer, which checks the draft, shows what changed since the last release, asks, signs and publishes. Both need
[minisign](https://jedisct1.github.io/minisign/) and [gh](https://cli.github.com). A key is made with `minisign -G -E -s FILE.key -p FILE.pub` (leave out `-E` before minisign 2);
its public half begins with `RW`. To replace a key, put the new public key into `src/release-keys.txt`, sign that version with
a key that the last release knows (the spare one, if the other is lost), and then run `automatic.sh` with the new key.

## Where things are

The compiler is in `src/`, the standard library in `src/std/` (written in Firefly), the runtime in
`rt/` (Rust) and `rt-c/` (C, for the browser and cross-compiling). There is a
[full layout](docs/internals.md#repository-layout). [bootstrap.md](docs/bootstrap.md) says how the compiler is being moved to Firefly.

## Send a pull request

1. Fork the repository and make a branch.
2. Make one change. Keep unrelated clean-ups out of it.
3. Add a test that fails without your change.
4. Update the documentation and add a line to `CHANGELOG.md`.
5. If you add an error, give it a code, an entry in `src/explain.rs`, and a message that says how to fix it.
6. Run the tests and open the pull request.

A feature is finished when it has tests, documentation and clear error messages. If a change could
affect speed, include numbers from `bench/`.

## The documentation website

The site is built from `website/` and published when `website/dist` changes on `main`.

```sh
pip install markdown
sh website/run.sh .        # needs target/release/firefly
python3 -m http.server -d website/dist
```

The build runs every example with the real compiler. Edit the pages in `website/content/`; the
library reference comes from the source code and `website/desc.txt`.

## Be kind

Be patient with beginners, criticise code and not people, and assume good intent. Maintainers may
remove comments and block people who don't.

## Licence

Firefly is available under [MIT](LICENSE-MIT) or [Apache 2.0](LICENSE-APACHE), at the user's choice.
Unless you say otherwise, anything you contribute is licensed the same way, without extra conditions.
