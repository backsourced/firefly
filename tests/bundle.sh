#!/usr/bin/env bash
# Portable .ffb bundles: build one, run it (JIT + background native build into the cache), run
# it again (cached native executable), arguments and exit codes pass through.
set -u
cd "$(dirname "$0")/.."
FF=$PWD/target/release/firefly
OUT=$(mktemp -d); trap 'rm -rf $OUT' EXIT
export FIREFLY_CACHE=$OUT/cache
fail=0
cat > $OUT/app.ffx <<'P'
print("args: {args().len()}")
int sum = 0
for i in 0..1000 { sum += i }
print(sum)
exit(if args().len() == 2 { 7 } else { 0 })
P
(cd $OUT && $FF bundle app.ffx -o app.ffb >/dev/null) || { echo "FAIL bundle"; exit 1; }
r1=$($FF $OUT/app.ffb a b); c1=$?
# (while it is being built, the file has another name: NAME.tmp123)
built() { ls "$OUT/cache/apps" 2>/dev/null | grep -qv '\.tmp'; }
for i in $(seq 1 120); do built && break; sleep 1; done
built && echo "ok   native build cached after the first run" || { echo "FAIL no cached build"; fail=1; }
r2=$($FF $OUT/app.ffb a b); c2=$?
[ "$r1" = "$r2" ] && [ $c1 = 7 ] && [ $c2 = 7 ] && echo "ok   cached run: same output and exit code" || { echo "FAIL outputs: '$r1' ($c1) vs '$r2' ($c2)"; fail=1; }
FIREFLY_APP_CACHE=0 $FF $OUT/app.ffb >/dev/null && echo "ok   FIREFLY_APP_CACHE=0 runs without the cache" || { echo "FAIL cache off"; fail=1; }
[ $fail = 0 ] && echo "bundle: all passed" || { echo "bundle: FAILURES"; exit 1; }
