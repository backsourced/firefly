#!/usr/bin/env bash
# Builds the example games for the browser (--target wasm), runs each in headless Chrome
# (WebGL2 through SwiftShader/llvmpipe) with a scripted input sequence, and saves screenshots.
# Needs Chrome (CHROME, default /usr/bin/google-chrome) and playwright-core (PLAYWRIGHT_CORE,
# default /tmp/pw/node_modules/playwright-core). Skips cleanly when either is missing.
set -u
cd "$(dirname "$0")/.."
ROOT=$PWD; FF=./target/release/firefly
CHROME=${CHROME:-/usr/bin/google-chrome}
export PLAYWRIGHT_CORE=${PLAYWRIGHT_CORE:-/tmp/pw/node_modules/playwright-core}
if [ ! -x "$CHROME" ] || [ ! -d "$PLAYWRIGHT_CORE" ]; then echo "skip web_game: Chrome or playwright-core not found"; exit 0; fi
OUT=$(mktemp -d); PORT=${PORT:-8791}
fail=0
build() { timeout 900 $FF build --target wasm "$1" -o "$OUT/$2" >"$OUT/$2.build.log" 2>&1 || { echo "FAIL build $2"; cat "$OUT/$2.build.log"; fail=1; }; }
build examples/game2d.ffx game2d
build examples/game3d.ffx game3d
build examples/character3d.ffx character3d
build examples/platformer/main.ffx platformer
(cd "$OUT" && exec python3 "$ROOT/tests/serve.py" $PORT >/dev/null 2>&1) & SRV=$!
trap 'kill $SRV 2>/dev/null; rm -rf "$OUT"' EXIT
sleep 1
shot() { # name script
  if timeout 400 node tests/web_game/shot.mjs "http://127.0.0.1:$PORT/$1.html" "$OUT/$1.png" "$2" >"$OUT/$1.log" 2>&1; then
    echo "ok   $1 ($(tail -1 "$OUT/$1.log" | sed 's/ on .*//'))"
  else echo "FAIL $1"; cat "$OUT/$1.log"; fail=1; fi
}
shot game2d "hold:D=20;frames:10"
shot game3d "frames:30"
shot character3d "frames:30;key:2;frames:20"
shot platformer "frames:20;key:Space;frames:30;hold:Right=60;key:Space;frames:10"
[ -n "${KEEP_SHOTS:-}" ] && cp "$OUT"/*.png "$KEEP_SHOTS"/
if [ $fail = 0 ]; then echo "web_game: all passed"; else echo "web_game: FAILURES"; exit 1; fi
