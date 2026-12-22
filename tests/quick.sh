#!/bin/bash
# Every golden program under the JIT, in parallel: a fast check that lists all differences.
# usage: tests/quick.sh [name...]
F=${FIREFLY:-target/release/firefly}
export F
one() { b=$(basename $1 .ffx); timeout 120 $F run $1 2>/tmp/quick_$b.err | diff - ${1%.ffx}.expected >/tmp/quick_$b.diff || { echo "FAIL $b"; head -8 /tmp/quick_$b.diff /tmp/quick_$b.err; }; }
export -f one
if [ $# -gt 0 ]; then ls $(printf 'tests/programs/%s.ffx ' "$@"); else ls tests/programs/*.ffx; fi | xargs -P 4 -I{} bash -c 'one {}'
echo done
