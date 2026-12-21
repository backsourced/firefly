#!/usr/bin/env bash
# Build Firefly and install it, with its standard library, into $FIREFLY_HOME (default ~/.firefly).
set -euo pipefail
here="$(cd "$(dirname "$0")" && pwd)"
home="${FIREFLY_HOME:-$HOME/.firefly}"

echo "Building (release)…"
( cd "$here" && cargo build --release )

bin="$here/target/release/firefly"
[ -x "$bin" ] || { echo "build did not produce $bin" >&2; exit 1; }

mkdir -p "$home/bin" "$home/lib"
cp "$bin" "$home/bin/firefly"
# the standard library is compiled into the binary; copying it lets `import` find shared library files
cp "$here"/src/std/*.firefly "$home/lib/" 2>/dev/null || true

echo
echo "Installed firefly -> $home/bin/firefly"
case ":$PATH:" in
  *":$home/bin:"*) echo "($home/bin is already on your PATH)";;
  *) echo "Add this to your shell profile:"; echo "    export FIREFLY_HOME=\"$home\""; echo "    export PATH=\"\$FIREFLY_HOME/bin:\$PATH\"";;
esac
echo
echo "Try it:   firefly run $here/examples/shapes.firefly"
