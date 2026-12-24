#!/usr/bin/env bash
# Install Firefly into $FIREFLY_HOME (default ~/.firefly), replacing an older version there.
# In the ready-to-run download this copies files; in the source folder it builds Firefly first.
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
home="${FIREFLY_HOME:-$HOME/.firefly}"

if [ -f "$here/Cargo.toml" ]; then
  command -v cargo >/dev/null || { echo "cargo not found: install Rust from https://rustup.rs, or use the ready-to-run download" >&2; exit 1; }
  echo "Building (release)…"
  ( cd "$here" && cargo build --release )
  bin="${CARGO_TARGET_DIR:-$here/target}/release/firefly"
  std="$here/src/std"
else
  bin="$here/bin/firefly"
  std="$here/lib"
fi
[ -x "$bin" ] || { echo "$bin is missing" >&2; exit 1; }
new="$("$bin" --version)" || { echo "$bin does not start on this system; build from the source download instead" >&2; exit 1; }

old=""
[ -x "$home/bin/firefly" ] && old="$("$home/bin/firefly" --version 2>/dev/null || true)"

mkdir -p "$home/bin" "$home/lib"
# copy beside the old program, then swap: works while Firefly (an editor's language server) is running
cp "$bin" "$home/bin/firefly.new"
mv -f "$home/bin/firefly.new" "$home/bin/firefly"
# the standard library is compiled into the binary; copying it lets `import` find shared library files
cp "$std"/*.ffx "$home/lib/"

echo
echo "Installed $new in $home/bin/firefly${old:+ (it was: $old)}"
# (FIREFLY_NO_PATH=1: leave the settings of the shell alone)
if [ -n "${FIREFLY_NO_PATH:-}" ]; then
  echo "Not on your PATH: $home/bin"
else
  "$home/bin/firefly" setup
fi
found="$(command -v firefly || true)"
[ -z "$found" ] || [ "$found" -ef "$home/bin/firefly" ] || echo "Note: your shell runs $found first, not this one."
command -v cc >/dev/null || command -v gcc >/dev/null || command -v clang >/dev/null || \
  echo "Note: 'firefly build' needs a C compiler (gcc or clang). 'firefly run' does not."
echo
echo "Try it:   firefly run \"$here/examples/shapes.ffx\""
