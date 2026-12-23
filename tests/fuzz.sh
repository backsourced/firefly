#!/bin/bash
# Damaged and random input for everything that reads what comes from outside (after `cargo build --release`):
#   bash tests/fuzz.sh [seed] [rounds]
# The same seed gives the same input. Without arguments: another seed each day, about one minute.
cd "$(dirname "$0")/.." || exit 1
FIREFLY=$PWD/target/release/firefly
SEED=${1:-$(date +%Y%m%d)}
ROUNDS=${2:-4000}
OUT=$(mktemp -d)
PIDS=()
trap 'for p in "${PIDS[@]}"; do kill "$p" 2>/dev/null; done; rm -rf "$OUT"' EXIT
fail=0
echo "seed $SEED, $ROUNDS rounds"
for p in data server client; do
  "$FIREFLY" build "tests/fuzz/$p.ffx" -o "$OUT/$p" >"$OUT/log" 2>&1 || { cat "$OUT/log"; exit 1; }
done
# (a small input that wants endless memory shall fail here, not stop the machine)
(ulimit -v 8000000 2>/dev/null; "$OUT/data" "$SEED" $((ROUNDS * 5))) || { echo "FAIL data"; fail=1; }

PORT=$(python3 tests/free_port.py)
PORT=$PORT "$OUT/server" >"$OUT/server.log" 2>&1 & SPID=$!; PIDS+=($SPID)
for _ in $(seq 100); do curl -s "http://127.0.0.1:$PORT/" >/dev/null && break; sleep 0.1; done
python3 tests/fuzz/server.py "$PORT" "$SEED" "$ROUNDS" "$SPID" || { echo "FAIL server"; tail -5 "$OUT/server.log"; fail=1; }

python3 tests/fuzz/answers.py "$SEED" >"$OUT/port" & PIDS+=($!)
for _ in $(seq 100); do [ -s "$OUT/port" ] && break; sleep 0.1; done
timeout 300 "$OUT/client" "$(cat "$OUT/port")" "$ROUNDS" || { echo "FAIL client"; fail=1; }

python3 tests/fuzz/compiler.py "$FIREFLY" "$SEED" $((ROUNDS / 4)) || { echo "FAIL compiler"; fail=1; }
exit $fail
