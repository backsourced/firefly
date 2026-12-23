#!/bin/bash
# Usage: tests/wasm.sh [--gc-threshold BYTES] [extra firefly build flags...]   (after `cargo build --release`)
# Builds every tests/programs/*.ffx and runnable examples/ for `--target wasm`, runs each
# under Node.js and compares stdout byte for byte with the .expected file (examples: with the
# JIT's output). Programs that use features the wasm target lacks (threads) are skipped with
# the compiler's reason. Each program is run a second time with a tiny GC threshold
# (FIREFLY_GC_THRESHOLD, default 4096 bytes) to stress the collector's root finding.
cd "$(dirname "$0")/.." || exit 1
FIREFLY=./target/release/firefly
GCT=4096
if [ "$1" = "--gc-threshold" ]; then GCT=$2; shift 2; fi
OUT=$(mktemp -d)
cat > $OUT/run.mjs <<'JS'
import { pathToFileURL } from "node:url";
const m = await import(pathToFileURL(process.argv[2]).href);
const app = await m.run({ args: process.argv.slice(3) });
process.exitCode = app.code;
JS
fail=0; n=0; skipped=()
check() { # name file expected-file
  local b=$1 js=$2 exp=$3
  timeout 120 node --stack-size=4000 $OUT/run.mjs $js >$OUT/$b.out 2>$OUT/$b.err </dev/null
  if [ -n "$MERGE" ]; then cat $OUT/$b.err >>$OUT/$b.out; fi
  if cmp -s $OUT/$b.out $exp; then r1=ok; else r1=FAIL; fi
  FIREFLY_GC_THRESHOLD=$GCT timeout 300 node --stack-size=4000 $OUT/run.mjs $js >$OUT/$b.gc 2>$OUT/$b.gcerr </dev/null
  if [ -n "$MERGE" ]; then cat $OUT/$b.gcerr >>$OUT/$b.gc; fi
  if cmp -s $OUT/$b.gc $exp; then r2=ok; else r2=FAIL; fi
  if [ $r1 = ok ] && [ $r2 = ok ]; then echo "ok   $b"; else
    echo "FAIL $b (normal: $r1, gc-threshold=$GCT: $r2)"
    if [ $r1 = FAIL ]; then diff $OUT/$b.out $exp | head -10; head -5 $OUT/$b.err; else diff $OUT/$b.gc $exp | head -10; head -5 $OUT/$b.gcerr; fi
    fail=1
  fi
  n=$((n+1))
}
build() { # name source -> 0 built, 1 skipped, 2 failed
  local b=$1 f=$2
  if $FIREFLY build --target wasm $f -o $OUT/$b "${@:3}" >$OUT/$b.build 2>&1; then return 0; fi
  if grep -q "cannot be built for wasm" $OUT/$b.build; then
    echo "skip $b: $(sed -n 's/.*cannot be built for wasm: //p' $OUT/$b.build | head -1)"
    skipped+=("$b"); return 1
  fi
  echo "BUILD FAIL $b"; head -20 $OUT/$b.build; fail=1; return 2
}
for f in tests/programs/*.ffx; do
  b=$(basename $f .ffx)
  build $b $f "$@" || continue
  MERGE= check $b $OUT/$b.js ${f%.ffx}.expected
done
for f in examples/*.ffx; do
  b=ex_$(basename $f .ffx)
  grep -q "^// no-autorun" $f && { echo "skip $b (no-autorun)"; skipped+=("$b"); continue; }
  FIREFLY_UI_HEADLESS=1 timeout 60 $FIREFLY run $f >$OUT/$b.ref 2>&1 </dev/null || { echo "skip $b (does not run standalone)"; skipped+=("$b"); continue; }
  build $b $f "$@" || continue
  MERGE=1 check $b $OUT/$b.js $OUT/$b.ref
done
# JavaScript interop: externs as imports, exports, strings (tests/wasm/interop.mjs)
if $FIREFLY build --target wasm tests/wasm/interop.ffx -o $OUT/interop "$@" >$OUT/interop.build 2>&1 \
   && node tests/wasm/interop.mjs $OUT >$OUT/interop.out 2>&1; then echo "ok   interop (JS imports/exports)"; else
  echo "FAIL interop"; cat $OUT/interop.build $OUT/interop.out | head -20; fail=1; fi
# headless browser: needs playwright-core (PLAYWRIGHT_CORE=<dir>) and Chrome (CHROME=<binary>)
if [ -n "$PLAYWRIGHT_CORE" ] || node -e 'require.resolve("playwright-core")' 2>/dev/null; then
  for b in hello oop_classes strings gc_stress; do
    f=tests/programs/$b.ffx; [ -f $f ] || f=examples/$b.ffx
    exp=${f%.ffx}.expected
    if [ ! -f $exp ]; then $FIREFLY run $f >$OUT/$b.ref 2>&1 </dev/null; exp=$OUT/$b.ref; fi
    $FIREFLY build --target wasm $f -o $OUT/br_$b "$@" >/dev/null 2>&1
    if timeout 120 node tests/wasm/browser.mjs $OUT br_$b $exp; then :; else fail=1; fi
  done
  # GUI examples, driven through the DOM (screenshots in the temp dir)
  for g in gui_counter gui_form gui_plot; do $FIREFLY build --target wasm examples/$g.ffx -o $OUT/gui/$g "$@" >/dev/null 2>&1 || { echo "BUILD FAIL $g"; fail=1; }; done
  timeout 300 node tests/wasm/gui_browser.mjs $OUT/gui || fail=1
else
  echo "skip browser tests (playwright-core not found; set PLAYWRIGHT_CORE)"
fi
rm -rf $OUT
echo "$n programs run, ${#skipped[@]} skipped: ${skipped[*]}"
[ $fail = 0 ] && echo "ALL OK" || echo "FAILURES"
exit $fail
