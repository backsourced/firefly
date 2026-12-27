#!/bin/bash
# Large programs go to the C compiler in parts (src/cparts.rs). Here every program in tests/programs does, in
# very small ones, and has to print the same.
# Usage: tests/c_parts.sh [program-name...]     (after `cargo build --release`)
FIREFLY=$(realpath "${FIREFLY:-target/release/firefly}")
OUT=$(mktemp -d)
trap 'rm -rf "$OUT"' EXIT
export FIREFLY OUT FIREFLY_CACHE=$OUT/cache
if [ $# -gt 0 ]; then progs="$*"; else progs=$(ls tests/programs/*.ffx | xargs -n1 basename | sed 's/\.ffx$//' | grep -v '^text_scaling$'); fi
one() {
  p=$1
  # (a cache of its own: a program that can only be built in one piece must not go unnoticed)
  if ! FIREFLY_KEEP_C=1 TMPDIR=$OUT FIREFLY_C_PART_SIZE=3000 "$FIREFLY" build "tests/programs/$p.ffx" -o "$OUT/$p" --backend c >"$OUT/$p.log" 2>&1; then
    echo "BUILD FAIL $p"; cat "$OUT/$p.log"; return 1
  fi
  if grep -q 'error:' "$OUT/$p.log"; then echo "ONE PIECE $p"; head -5 "$OUT/$p.log"; return 1; fi
  "$OUT/$p" >"$OUT/$p.out" 2>/dev/null </dev/null
  cmp -s "$OUT/$p.out" "tests/programs/$p.expected" || { echo "DIFFERS $p"; diff "$OUT/$p.out" "tests/programs/$p.expected" | head -5; return 1; }
}
export -f one
if echo $progs | tr ' ' '\n' | xargs -P "$(nproc)" -I{} bash -c 'one {}'; then echo "c_parts: $(echo $progs | wc -w) programs, all ok"; else echo "c_parts: FAILURES"; exit 1; fi
