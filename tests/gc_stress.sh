#!/bin/bash
# GC stress: runs every program in tests/programs on the JIT and as a C-backend executable under
# collector stress settings and compares the output with the .expected file:
#   t4096     FIREFLY_GC_THRESHOLD=4096 FIREFLY_GC_POISON=1   (a cycle every few KiB; freed memory poisoned)
#   t1        FIREFLY_GC_THRESHOLD=1 FIREFLY_GC_POISON=1      (every allocation goes through the collector)
#   slices    FIREFLY_GC_THRESHOLD=4096 FIREFLY_GC_SLICE_BYTES=64 FIREFLY_GC_POISON=1
#             (tiny marking slices: marking is active almost all the time, so the write barrier
#              and allocate-black paths are exercised everywhere)
#   fast      FIREFLY_GC_THRESHOLD=1048576 FIREFLY_GC_POISON=1
#             (often, but still with several objects from one stretch of free memory, as normally)
#   stw       FIREFLY_GC_MODE=stw FIREFLY_GC_THRESHOLD=4096 FIREFLY_GC_POISON=1
# Usage: tests/gc_stress.sh [program-name...]     (after `cargo build --release`)
FIREFLY=${FIREFLY:-target/release/firefly}
OUT=$(mktemp -d)
fail=0
if [ $# -gt 0 ]; then progs="$*"; else progs=$(ls tests/programs/*.ffx | xargs -n1 basename | sed 's/\.ffx$//'); fi
configs=(
  "t4096|FIREFLY_GC_THRESHOLD=4096 FIREFLY_GC_POISON=1"
  "t1|FIREFLY_GC_THRESHOLD=1 FIREFLY_GC_POISON=1"
  "slices|FIREFLY_GC_THRESHOLD=4096 FIREFLY_GC_SLICE_BYTES=64 FIREFLY_GC_POISON=1"
  "fast|FIREFLY_GC_THRESHOLD=1048576 FIREFLY_GC_POISON=1"
  "stw|FIREFLY_GC_MODE=stw FIREFLY_GC_THRESHOLD=4096 FIREFLY_GC_POISON=1"
)
# text_scaling compares times, which mean nothing with the collector running all the time
[ $# -gt 0 ] || progs=$(echo "$progs" | grep -v '^text_scaling$')
total=0
for p in $progs; do
  src=tests/programs/$p.ffx
  $FIREFLY build $src -o $OUT/$p --backend c >/dev/null 2>$OUT/build_err || { echo "BUILD FAIL $p"; cat $OUT/build_err; fail=1; continue; }
  for cfg in "${configs[@]}"; do
    name=${cfg%%|*}; envs=${cfg#*|}
    for mode in jit c; do
      total=$((total + 1))
      if [ $mode = jit ]; then
        env $envs timeout 600 $FIREFLY run $src >$OUT/out 2>$OUT/err
      else
        env $envs timeout 600 $OUT/$p >$OUT/out 2>$OUT/err
      fi
      st=$?
      if ! cmp -s <(sed -e :a -e '/^\n*$/{$d;N;ba' -e '}' $OUT/out) <(sed -e :a -e '/^\n*$/{$d;N;ba' -e '}' tests/programs/$p.expected) || [ $st != 0 ]; then
        echo "FAIL $p [$name, $mode] (exit $st)"; head -3 $OUT/err; diff $OUT/out tests/programs/$p.expected | head -5
        fail=1
      fi
    done
  done
done
echo "gc_stress: $total runs, $([ $fail = 0 ] && echo all ok || echo FAILURES)"
rm -rf $OUT
exit $fail
