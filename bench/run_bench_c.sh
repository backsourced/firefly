#!/bin/bash
# Usage: cd bench && ./run_bench_c.sh   (after `cargo build --release`)
# Compares, per benchmark (best of 5 wall-clock runs): rustc -C opt-level=3, firefly Cranelift AOT,
# firefly C backend with gcc and with clang (if installed). Extra flags for the C builds: $FLAGS (e.g. --native).
FIREFLY=../target/release/firefly
OUT=$(mktemp -d)
best() { sort -n | head -1; }
timeit() { # exe outfile
  local r=()
  for i in 1 2 3 4 5; do
    s=$(date +%s.%N); $1 >$2; e=$(date +%s.%N)
    r+=($(echo "($e - $s) * 1000" | bc -l))
  done
  printf "%s\n" "${r[@]}" | best
}
printf "%-8s %9s | %9s %6s | %9s %6s | %9s %6s   %s\n" bench "rust ms" "cranelift" ratio "c+gcc" ratio "c+clang" ratio "outputs match"
for n in ${BENCHES:-fib matmul sieve mandel}; do
  rustc -C opt-level=3 -o $OUT/rs_$n $n.rs 2>/dev/null || exit 1
  $FIREFLY build $n.firefly -o $OUT/cl_$n --backend cranelift >/dev/null || exit 1
  CC=gcc $FIREFLY build $n.firefly -o $OUT/gcc_$n --backend c $FLAGS >/dev/null || exit 1
  have_clang=1; CC=clang $FIREFLY build $n.firefly -o $OUT/clang_$n --backend c $FLAGS >/dev/null 2>&1 || have_clang=0
  rs=$(timeit $OUT/rs_$n $OUT/rs_out_$n)
  cl=$(timeit $OUT/cl_$n $OUT/cl_out_$n)
  gc=$(timeit $OUT/gcc_$n $OUT/gcc_out_$n)
  ok=yes; for k in cl gcc; do cmp -s $OUT/${k}_out_$n $OUT/rs_out_$n || ok=no; done
  if [ $have_clang = 1 ]; then
    cg=$(timeit $OUT/clang_$n $OUT/clang_out_$n); cmp -s $OUT/clang_out_$n $OUT/rs_out_$n || ok=no
  else cg=0; fi
  printf "%-8s %9.1f | %9.1f %5.2fx | %9.1f %5.2fx | %9.1f %5.2fx   %s\n" $n $rs $cl $(echo "$cl / $rs" | bc -l) $gc $(echo "$gc / $rs" | bc -l) $cg $(echo "$cg / $rs" | bc -l) $ok
done
rm -rf $OUT
