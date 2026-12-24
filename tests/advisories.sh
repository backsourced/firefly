#!/usr/bin/env bash
# Known security holes in the Rust libraries that Firefly is built from, from https://rustsec.org.
# Needs cargo-audit (`cargo install cargo-audit --locked`). Usage: tests/advisories.sh
cd "$(dirname "$0")/.." || exit 1
command -v cargo-audit > /dev/null || { echo "cargo-audit is missing: cargo install cargo-audit --locked"; exit 1; }
bad=0
# libraries nobody maintains any more are shown, but only holes are an error
for lock in Cargo.lock rt/Cargo.lock; do echo "== $lock"; cargo-audit audit --file "$lock" || bad=1; done
exit $bad
