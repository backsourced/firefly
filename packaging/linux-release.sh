#!/usr/bin/env bash
# Build the ready-to-run Linux x86-64 download: dist/firefly-v<version>-linux-x64.tar.gz.
# Linked against glibc 2.28 (2018), so it runs on older systems than the one it is built on.
# Needs: rustup target x86_64-unknown-linux-gnu, `pip install cargo-zigbuild ziglang`.
# Usage: packaging/linux-release.sh [out-dir]
set -euo pipefail
cd "$(dirname "$0")/.."
ver=$(grep -m1 '^version' Cargo.toml | cut -d'"' -f2)
out=${1:-dist}
target=x86_64-unknown-linux-gnu
cargo zigbuild --release --target $target.2.28
name=firefly-v$ver-linux-x64
tmp=$(mktemp -d); trap 'rm -rf "$tmp"' EXIT
# the folder has no version in its name, so the install steps are the same for every release
root=$tmp/firefly-linux-x64
mkdir -p "$root/bin" "$root/lib" "$out"
cp "${CARGO_TARGET_DIR:-target}/$target/release/firefly" "$root/bin/"
cp src/std/*.ffx "$root/lib/"
cp -r install.sh README.md CHANGELOG.md LICENSE-MIT LICENSE-APACHE docs examples "$root/"
tar -C "$tmp" --owner=0 --group=0 -czf "$out/$name.tar.gz" firefly-linux-x64
echo "built $out/$name.tar.gz"
