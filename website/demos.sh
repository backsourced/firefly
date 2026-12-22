#!/bin/sh
# usage: sh demos.sh <firefly program>   (needs zig: pip install ziglang)
# Compiles content/demos/{game,app}.ffx for the browser into assets/demo/.
F=$(realpath "$1"); cd "$(dirname "$0")" && mkdir -p assets/demo && T=$(mktemp -d) || exit 1
for n in game app; do
  "$F" build --target wasm content/demos/$n.ffx -o "$T/$n" || exit 1
  cp "$T/$n.js" "$T/$n.wasm" assets/demo/
  sed "s/@NAME@/$n/g" demo.html > assets/demo/$n.html
done
rm -r "$T"
