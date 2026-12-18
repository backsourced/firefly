#!/bin/bash
# Usage: cd bench && ./run_bench.sh   (after `cargo build --release`)
# Compiles each benchmark ahead-of-time with `firefly build` and the same algorithm with
# `rustc -C opt-level=3`, runs each 5 times and reports the best wall-clock time.
FIREFLY=../target/release/firefly
OUT=$(mktemp -d)
best() { sort -n | head -1; }
printf "%-8s %12s %12s %8s   %s\n" bench "firefly (ms)" "rust (ms)" ratio "outputs match"
for n in fib matmul sieve mandel; do
  $FIREFLY build $n.firefly -o $OUT/ff_$n >/dev/null || exit 1
  rustc -C opt-level=3 -o $OUT/rs_$n $n.rs 2>/dev/null || exit 1
  rt=(); rs=()
  for i in 1 2 3 4 5; do
    s=$(date +%s.%N); $OUT/ff_$n >$OUT/ff_out_$n; e=$(date +%s.%N)
    rt+=($(echo "($e - $s) * 1000" | bc -l))
    s=$(date +%s.%N); $OUT/rs_$n >$OUT/rs_out_$n; e=$(date +%s.%N)
    rs+=($(echo "($e - $s) * 1000" | bc -l))
  done
  a=$(printf "%s\n" "${rt[@]}" | best); b=$(printf "%s\n" "${rs[@]}" | best)
  ok=no; cmp -s $OUT/ff_out_$n $OUT/rs_out_$n && ok=yes
  printf "%-8s %12.1f %12.1f %7.2fx   %s\n" $n $a $b $(echo "$a / $b" | bc -l) $ok
done
rm -rf $OUT
