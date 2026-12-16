#!/bin/bash
# Usage: ./run_bench.sh   (from the bench/ directory, after `cargo build --release`)
# Runs each benchmark 5 times for Firefly and for the equivalent Rust (rustc -O) and reports the best time.
FIREFLY=../target/release/firefly
best() { # prints min of numbers on stdin
  sort -n | head -1
}
printf "%-8s %12s %12s %8s   %s\n" bench "firefly (ms)" "rust (ms)" ratio "outputs match"
for n in fib matmul sieve mandel; do
  rt=(); rs=()
  for i in 1 2 3 4 5; do
    t=$( { $FIREFLY run --time $n.firefly >/tmp/firefly_out_$n 2>/tmp/firefly_err_$n; } ; grep -o 'run [0-9.]*' /tmp/firefly_err_$n | awk '{print $2}')
    rt+=($t)
    s=$(date +%s.%N); ./rs_$n >/tmp/rs_out_$n; e=$(date +%s.%N)
    rs+=($(echo "($e - $s) * 1000" | bc -l))
  done
  a=$(printf "%s\n" "${rt[@]}" | best); b=$(printf "%s\n" "${rs[@]}" | best)
  ok=no; cmp -s /tmp/firefly_out_$n /tmp/rs_out_$n && ok=yes
  printf "%-8s %12.1f %12.1f %7.2fx   %s\n" $n $a $b $(echo "$a / $b" | bc -l) $ok
done
