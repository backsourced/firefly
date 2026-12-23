#!/bin/bash
# Usage: tests/c_backend.sh [extra firefly build flags...]   (after `cargo build --release`)
# Builds every tests/programs/*.ffx (and runnable examples/) with `--backend c`, runs the
# executable and compares its stdout with the .expected file. Honors CC=gcc|clang.
cd "$(dirname "$0")/.." || exit 1
FIREFLY=./target/release/firefly
export FIREFLY_UI_HEADLESS=1   # GUI examples run one offscreen frame instead of opening a window
OUT=$(mktemp -d)
fail=0; n=0
# without the sign of a rounded zero: -0.000 or 0.000 depends on the system's sin and cos
same() { cmp -s <(sed 's/-\(0\.0*\)\([^0-9]\|$\)/\1\2/g' "$1") <(sed 's/-\(0\.0*\)\([^0-9]\|$\)/\1\2/g' "$2"); }
skip() { # programs that need a certain system or processor say so in a comment
  case "$(uname -s)" in MINGW*|MSYS*) grep -q "^// posix-only" $1 && return 0;; esac
  case "$(uname -m)" in x86_64|amd64) ;; *) grep -q "^// x86-64 only" $1 && return 0;; esac
  return 1
}
for f in tests/programs/*.ffx; do
  b=$(basename $f .ffx)
  skip $f && { echo "skip $b (not for this system)"; continue; }
  if ! $FIREFLY build $f -o $OUT/$b --backend c "$@" >$OUT/$b.build 2>&1; then
    echo "BUILD FAIL $b"; head -20 $OUT/$b.build; fail=1; continue
  fi
  $OUT/$b >$OUT/$b.out 2>$OUT/$b.err </dev/null
  if same $OUT/$b.out ${f%.ffx}.expected; then
    echo "ok   $b"
  else
    echo "FAIL $b"; diff $OUT/$b.out ${f%.ffx}.expected | head -10; head -5 $OUT/$b.err; fail=1
  fi
  n=$((n+1))
done
# examples that run without input: compare C backend against the Cranelift JIT
for f in examples/*.ffx; do
  b=ex_$(basename $f .ffx)
  grep -q "^// no-autorun" $f && { echo "skip $b (no-autorun)"; continue; }
  $FIREFLY run $f >$OUT/$b.ref 2>&1 </dev/null || { echo "skip $b (does not run standalone)"; continue; }
  if ! $FIREFLY build $f -o $OUT/$b --backend c "$@" >$OUT/$b.build 2>&1; then echo "BUILD FAIL $b"; head $OUT/$b.build; fail=1; continue; fi
  $OUT/$b >$OUT/$b.out 2>&1 </dev/null
  if same $OUT/$b.out $OUT/$b.ref; then echo "ok   $b (matches JIT)"; else echo "FAIL $b"; diff $OUT/$b.out $OUT/$b.ref | head; fail=1; fi
done
rm -rf $OUT
[ $fail = 0 ] && echo "ALL OK" || echo "FAILURES"
exit $fail
