#!/usr/bin/env bash
# The component UI (std/app.ffx), end to end:
#   desktop: scripted headless runs of the examples (layout checked through the `dump` step),
#   browser: the same examples built with --target wasm, driven in headless Chrome
#   (tests/ui/web.mjs), and the examples/website project (SSR + hydration + routing + form).
# Needs zig for wasm; the browser part needs Chrome + playwright-core (skipped otherwise).
set -u
cd "$(dirname "$0")/.."
ROOT=$PWD; FF=$ROOT/target/release/firefly
OUT=$(mktemp -d)
fail=0
ok() { echo "ok   $1"; }
bad() { echo "FAIL $1"; fail=1; }
has() { grep -q -- "$2" "$1" && ok "$3" || { bad "$3"; head -40 "$1"; }; }

# ---- desktop (headless, virtual clock)
FIREFLY_UI_SCRIPT="click:Shopping;dump" timeout 300 $FF examples/notes-app/main.ffx >$OUT/n1 2>&1
has $OUT/n1 'bread.ncoffee' "desktop notes: selecting a note shows it"
FIREFLY_UI_SCRIPT="click:Search notes;type:idea;dump" timeout 300 $FF examples/notes-app/main.ffx >$OUT/n2 2>&1
grep -q '"Ideas"' $OUT/n2 && ! grep -q '"Shopping"' $OUT/n2 && ok "desktop notes: search filters" || bad "desktop notes: search filters"
FIREFLY_UI_SCRIPT="click:Jobs;frames:2;dump" timeout 300 $FF examples/dashboard.ffx >$OUT/d1 2>&1
has $OUT/d1 '"build-919-macos"' "desktop dashboard: Jobs table rows"
FIREFLY_UI_SNAPSHOT=$OUT/notes.png timeout 300 $FF examples/notes-app/main.ffx >$OUT/n3 2>&1 && [ -s $OUT/notes.png ] && ok "desktop notes: snapshot" || { bad "desktop notes: snapshot"; cat $OUT/n3; }

# ---- project templates
(cd $OUT && $FF new --app tapp >/dev/null && cd tapp && FIREFLY_UI_SCRIPT="click:Something to do;type:buy milk;click:Add;click:Done;dump" timeout 300 $FF run >$OUT/t1 2>&1)
has $OUT/t1 '"✓ buy milk"' "new --app: the template app runs"
(cd $OUT && $FF new --game tgame >/dev/null && cd tgame && FIREFLY_GFX_SCRIPT="hold:D=30" timeout 300 $FF run >$OUT/t2 2>&1) && ok "new --game: the template game runs" || { bad "new --game"; cat $OUT/t2; }

# ---- browser
CHROME=${CHROME:-/usr/bin/google-chrome}
export PLAYWRIGHT_CORE=${PLAYWRIGHT_CORE:-/tmp/pw/node_modules/playwright-core}
if [ -x "$CHROME" ] && [ -d "$PLAYWRIGHT_CORE" ]; then
  mkdir -p $OUT/web
  timeout 900 $FF build --target wasm examples/notes-app/main.ffx -o $OUT/web/notes >$OUT/b1 2>&1 || { bad "build notes (wasm)"; cat $OUT/b1; }
  timeout 900 $FF build --target wasm examples/dashboard.ffx -o $OUT/web/dash >$OUT/b2 2>&1 || { bad "build dashboard (wasm)"; cat $OUT/b2; }
  (cd examples/website && timeout 1200 $FF build -o $OUT/site >$OUT/b3 2>&1) || { bad "build website"; cat $OUT/b3; }
  PORT=${PORT:-8793}; SPORT=$((PORT + 1))
  (cd $OUT/web && exec python3 "$ROOT/tests/serve.py" $PORT >/dev/null 2>&1) & SRV=$!
  (cd $OUT/site && PORT=$SPORT exec ./website >$OUT/site.log 2>&1) & SITE_PID=$!
  trap 'kill $SRV $SITE_PID 2>/dev/null' EXIT
  sleep 2
  SITE=http://127.0.0.1:$SPORT timeout 600 node tests/ui/web.mjs http://127.0.0.1:$PORT $OUT || fail=1
  [ -n "${KEEP_SHOTS:-}" ] && cp $OUT/*.png "$KEEP_SHOTS"/ 2>/dev/null
else
  echo "skip browser part: Chrome or playwright-core not found"
fi
rm -rf $OUT
if [ $fail = 0 ]; then echo "ui: all passed"; else echo "ui: FAILURES"; exit 1; fi
