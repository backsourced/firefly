#!/usr/bin/env bash
# Builds Firefly from its Rust source, as a start that needs no older Firefly, and then the parts of the compiler that
# are written in Firefly with it. In the archive `firefly-source.tar.xz` of a release this works without the internet.
# Needs Rust (SOURCE.txt names a version that works) and a C compiler. See docs/bootstrap.md.
# Usage: bash packaging/from-source.sh
set -euo pipefail
cd "$(dirname "$0")/.."
say() { printf '\n== %s\n' "$*"; }
offline=; [ ! -d vendor ] || offline=--offline
exe=; case "$(uname -s)" in MINGW*|MSYS*) exe=.exe ;; esac
if [ -f SOURCE.txt ]; then cat SOURCE.txt; fi
say "1. the compiler, from Rust ($(rustc --version))"
cargo build --release --locked $offline
ff=$PWD/target/release/firefly$exe
say "2. the parts written in Firefly, with it"
"$ff" build selfhost/main.ffx -o target/release/selfhost
"target/release/selfhost$exe" syntax selfhost/parser.ffx | cmp - <("$ff" emit-syntax selfhost/parser.ffx)
echo "they read their own source, and make the same of it as those in Rust"
say "3. a compiler in Firefly that builds programs and itself"
bash tests/bootstrap.sh
say "done: $ff"
"$ff" --version
