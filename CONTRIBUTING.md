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
can read. A change that breaks existing programs needs a rule in `firefly upgrade` that converts them.

Good places to start are the [known gaps](README.md#not-included-honest-list) and testing on
**Windows, macOS and ARM64**, where Firefly has not been tested on real machines yet.

## Build it

You need [Rust](https://rustup.rs) and a C compiler (gcc or clang).

```sh
git clone https://github.com/backsourced/firefly
cd firefly
(cd rt && cargo build --release)
cargo build --release
./target/release/firefly run examples/hello.ffx
```

The first build takes 5 to 12 minutes. Compiling 0.7.0 with a recent Rust can need more than 13 GB of
memory in the last step.

For the browser and cross-compiling targets, also run `pip install ziglang`.

## Test it

| Command | Checks | When to run it |
|---|---|---|
| `tests/quick.sh` | every program in `tests/programs` | while you work, takes seconds |
| `cargo test --release` | the language, error messages and documentation examples | before every pull request |
| `(cd rt && cargo test --release)` | the runtime | after a change in `rt/` |
| `bash tests/c_backend.sh` | programs made with `firefly build` | after a change in `src/cgen*.rs` or `rt-c/` |
| `bash tests/wasm.sh`, `tests/ui.sh`, `tests/server.sh`, ... | one area each | after a change in that area |
| `bash tests/gc_stress.sh`, `tests/parallel_stress.sh` | memory and threads, about 20 minutes each | after a change to either |

A test is a program `tests/programs/name.ffx` next to `name.expected`, which holds its exact output.

## Where things are

The compiler is in `src/`, the standard library in `src/std/` (written in Firefly), the runtime in
`rt/` (Rust) and `rt-c/` (C, for the browser and cross-compiling). The README has the
[full layout](README.md#repository-layout).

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
