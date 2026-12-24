#!/usr/bin/env bash
# Build the ready-to-run download for the system this runs on:
#   <out>/firefly-<os>-<cpu>.tar.gz and .sha256 (Windows: also a .zip)
# with one folder, firefly-<os>-<cpu>: bin/, lib/, docs/, examples/ and the installer. `firefly
# upgrade` and the one-line installers depend on these names.
# Linux: linked against glibc 2.28 (2018), so it runs on older systems than the one it is built on;
# needs `rustup target add <cpu>-unknown-linux-gnu` and `pip install cargo-zigbuild ziglang`.
# macOS: runs on macOS 11 and newer. Windows: run it in Git Bash.
# Usage: packaging/release.sh [out-dir]
set -euo pipefail
cd "$(dirname "$0")/.."
mkdir -p "${1:-dist}"; out=$(cd "${1:-dist}" && pwd)
case "$(uname -m)" in x86_64|amd64) cpu=x64 rcpu=x86_64 ;; aarch64|arm64) cpu=arm64 rcpu=aarch64 ;; *) echo "no release for $(uname -m)" >&2; exit 1 ;; esac
target=${CARGO_TARGET_DIR:-target}
exe=
case "$(uname -s)" in
  Linux)
    os=linux
    cargo zigbuild --release --locked --target $rcpu-unknown-linux-gnu.2.28
    bin=$target/$rcpu-unknown-linux-gnu/release/firefly ;;
  Darwin)
    os=macos
    MACOSX_DEPLOYMENT_TARGET=11.0 cargo build --release --locked
    bin=$target/release/firefly ;;
  MINGW*|MSYS*)
    os=windows exe=.exe
    cargo build --release --locked
    bin=$target/release/firefly.exe ;;
  *) echo "no release for $(uname -s)" >&2; exit 1 ;;
esac
name=firefly-$os-$cpu
tmp=$(mktemp -d); trap 'rm -rf "$tmp"' EXIT
root=$tmp/$name
mkdir -p "$root/bin" "$root/lib"
cp "$bin" "$root/bin/firefly$exe"
cp src/std/*.ffx "$root/lib/"
cp -r README.md CHANGELOG.md LICENSE-MIT LICENSE-APACHE docs examples "$root/"
if [ $os = windows ]; then cp packaging/install.ps1 packaging/install.cmd "$root/"; else cp install.sh "$root/"; fi
owner=; [ $os = linux ] && owner="--owner=0 --group=0"
COPYFILE_DISABLE=1 tar -C "$tmp" $owner -czf "$out/$name.tar.gz" "$name"
sum() { if command -v sha256sum >/dev/null; then sha256sum "$1"; else shasum -a 256 "$1"; fi; }
cd "$out"
sum "$name.tar.gz" > "$name.tar.gz.sha256"
if [ $os = windows ]; then
  (cd "$tmp" && 7z a -bso0 "$(cygpath -w "$out/$name.zip")" "$name")
  sum "$name.zip" > "$name.zip.sha256"
fi
echo "built $out/$name.tar.gz"
