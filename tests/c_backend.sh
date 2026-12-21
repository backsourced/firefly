#!/bin/bash
# Usage: tests/c_backend.sh [extra firefly build flags...]   (after `cargo build --release`)
# Builds every tests/programs/*.firefly (and runnable examples/) with `--backend c`, runs the
# executable and compares its stdout with the .expected file. Honors CC=gcc|clang.
cd "$(dirname "$0")/.." || exit 1
FIREFLY=./target/release/firefly
export FIREFLY_UI_HEADLESS=1   # GUI examples run one offscreen frame instead of opening a window
OUT=$(mktemp -d)
fail=0; n=0
for f in tests/programs/*.firefly; do
  b=$(basename $f .firefly)
  if ! $FIREFLY build $f -o $OUT/$b --backend c "$@" >$OUT/$b.build 2>&1; then
    echo "BUILD FAIL $b"; head -20 $OUT/$b.build; fail=1; continue
  fi
  $OUT/$b >$OUT/$b.out 2>$OUT/$b.err </dev/null
  if cmp -s $OUT/$b.out ${f%.firefly}.expected; then
    echo "ok   $b"
  else
    echo "FAIL $b"; diff $OUT/$b.out ${f%.firefly}.expected | head -10; head -5 $OUT/$b.err; fail=1
  fi
  n=$((n+1))
done
# examples that run without input: compare C backend against the Cranelift JIT
for f in examples/*.firefly; do
  b=ex_$(basename $f .firefly)
  grep -q "^// no-autorun" $f && { echo "skip $b (no-autorun)"; continue; }
  $FIREFLY run $f >$OUT/$b.ref 2>&1 </dev/null || { echo "skip $b (does not run standalone)"; continue; }
  if ! $FIREFLY build $f -o $OUT/$b --backend c "$@" >$OUT/$b.build 2>&1; then echo "BUILD FAIL $b"; head $OUT/$b.build; fail=1; continue; fi
  $OUT/$b >$OUT/$b.out 2>&1 </dev/null
  if cmp -s $OUT/$b.out $OUT/$b.ref; then echo "ok   $b (matches JIT)"; else echo "FAIL $b"; diff $OUT/$b.out $OUT/$b.ref | head; fail=1; fi
done
rm -rf $OUT
[ $fail = 0 ] && echo "ALL OK" || echo "FAILURES"
exit $fail
