#!/bin/bash
# GC stress for parallel threads: runs the thread (and HTTP server) tests N times (default 50) on the JIT and as
# C-backend executables with FIREFLY_GC_THRESHOLD=4096 and =1, comparing outputs.
# Usage: tests/parallel_stress.sh [N]     (after `cargo build --release`)
N=${1:-50}
FIREFLY=${FIREFLY:-target/release/firefly}
OUT=$(mktemp -d)
fail=0
for p in ${PROGRAMS:-threads async_await parallel parallel_gc gc_barrier http exceptions}; do
  $FIREFLY build tests/programs/$p.ffx -o $OUT/$p --backend c >/dev/null || { echo "BUILD FAIL $p"; fail=1; continue; }
  for th in 4096 1; do
    for mode in jit c; do
      bad=0
      for i in $(seq $N); do
        if [ $mode = jit ]; then
          FIREFLY_GC_THRESHOLD=$th timeout 300 $FIREFLY run tests/programs/$p.ffx >$OUT/out 2>$OUT/err
        else
          FIREFLY_GC_THRESHOLD=$th timeout 300 $OUT/$p >$OUT/out 2>$OUT/err
        fi
        cmp -s $OUT/out tests/programs/$p.expected || { bad=$((bad+1)); cp $OUT/out $OUT/fail_${p}_${th}_$mode; }
      done
      echo "$p threshold=$th $mode: $((N-bad))/$N ok"
      [ $bad = 0 ] || { fail=1; head -5 $OUT/fail_${p}_${th}_$mode; }
    done
  done
done
rm -rf $OUT
exit $fail
