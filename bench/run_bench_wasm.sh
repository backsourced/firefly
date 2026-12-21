#!/bin/bash
# Usage: cd bench && ./run_bench_wasm.sh   (after `cargo build --release`; needs zig and node)
# Per benchmark, best of 5: the native C backend (gcc -O3) vs `--target wasm` run under Node.
# "wasm main" times only the program (instance already compiled); "wasm total" is the whole
# `node` process. "alloc" (tests/programs/gc_stress.firefly) also shows the cost of the GC root
# slots: the same program built without them (FIREFLY_WASM_NO_ROOTS, with collection disabled
# so it stays correct) vs with them.
FIREFLY=../target/release/firefly
OUT=$(mktemp -d)
cat > $OUT/run.mjs <<'JS'
const m = await import(process.argv[2]);
const app = await m.load({ args: [] });
const t = performance.now();
const code = app.main();
process.stderr.write(`main_ms=${(performance.now() - t).toFixed(1)}\n`);
process.exitCode = code;
JS
best() { sort -n | head -1; }
ms() { local s=$(date +%s.%N); "$@" >/dev/null 2>$OUT/err; local e=$(date +%s.%N); echo "($e - $s) * 1000" | bc -l; }
printf "%-8s %10s | %10s %10s %7s   %s\n" bench "native ms" "wasm main" "wasm total" ratio "outputs match"
for n in ${BENCHES:-fib sieve mandel matmul alloc}; do
  src=$n.firefly; [ $n = alloc ] && src=../tests/programs/gc_stress.firefly
  $FIREFLY build $src -o $OUT/c_$n --backend c >/dev/null || exit 1
  $FIREFLY build --target wasm $src -o $OUT/w_$n >/dev/null || exit 1
  c=$(for i in 1 2 3 4 5; do ms $OUT/c_$n; done | best)
  wt=(); wm=()
  for i in 1 2 3 4 5; do
    wt+=($(ms node $OUT/run.mjs $OUT/w_$n.js)); wm+=($(sed -n 's/main_ms=//p' $OUT/err))
  done
  t=$(printf "%s\n" "${wt[@]}" | best); m=$(printf "%s\n" "${wm[@]}" | best)
  $OUT/c_$n >$OUT/c.out; node $OUT/run.mjs $OUT/w_$n.js >$OUT/w.out 2>/dev/null
  cmp -s $OUT/c.out $OUT/w.out && ok=yes || ok=no
  printf "%-8s %10.1f | %10.1f %10.1f %6.2fx   %s\n" $n $c $m $t $(echo "$m / $c" | bc -l) $ok
done
# cost of the root slots on an allocation-heavy program (no collections in either build)
FIREFLY_WASM_NO_ROOTS=1 $FIREFLY build --target wasm ../tests/programs/gc_stress.firefly -o $OUT/nr >/dev/null
a=(); b=()
for i in 1 2 3 4 5; do
  FIREFLY_GC_THRESHOLD=100000000000 node $OUT/run.mjs $OUT/nr.js >/dev/null 2>$OUT/err; a+=($(sed -n 's/main_ms=//p' $OUT/err))
  FIREFLY_GC_THRESHOLD=100000000000 node $OUT/run.mjs $OUT/w_alloc.js >/dev/null 2>$OUT/err; b+=($(sed -n 's/main_ms=//p' $OUT/err))
done
x=$(printf "%s\n" "${a[@]}" | best); y=$(printf "%s\n" "${b[@]}" | best)
printf "root slots on 'alloc' (GC off): without %.1f ms, with %.1f ms (%+.1f%%)\n" $x $y $(echo "($y - $x) * 100 / $x" | bc -l)
rm -rf $OUT
