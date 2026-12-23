#!/usr/bin/env bash
# The fast maths functions of the C runtime (rt-c/fmath.c, used in the browser) against the slow,
# correctly rounded ones: the results must be the same to the last bit.
# Usage: tests/fmath.sh [seconds per function]      (needs a C compiler)
set -eu
cd "$(dirname "$0")/.."
OUT=$(mktemp -d); trap 'rm -rf "$OUT"' EXIT
CC=${CC:-cc}
sed 's/ff_m_/old_/g' rt-c/fmath.c > "$OUT/slow.c"
$CC -O2 -ffp-contract=off -DFF_MATH_SLOW -c "$OUT/slow.c" -o "$OUT/slow.o"
$CC -O2 -ffp-contract=off rt-c/fmath.c tests/fmath/check.c "$OUT/slow.o" -lm -o "$OUT/check"
pids=()
for seed in 1 2; do "$OUT/check" $seed "${1:-1}" & pids+=($!); done
fail=0
for p in "${pids[@]}"; do wait $p || fail=1; done
if [ $fail = 0 ]; then echo "fmath: all passed"; else echo "fmath: FAILED"; exit 1; fi
