#!/bin/bash
# HTTP server benchmark: requests/s, latency percentiles and server CPU time per request
# (less sensitive to a busy machine than requests/s), plus memory/threads with many idle
# keep-alive connections. Usage (after `cargo build --release`):
#   bash bench/server_bench.sh [server-executable] [port]
# Without an executable, bench/hello_server.ffx is built. Needs bench/load (cargo build).
cd "$(dirname "$0")/.." || exit 1
ROOT=$(pwd)
(cd bench/load && cargo build --release -q) || exit 1
L=$ROOT/bench/load/target/release/ff-load
SRV=$1
PORT=${2:-8099}
if [ -z "$SRV" ]; then
  SRV=$(mktemp -d)/hello_server
  $ROOT/target/release/firefly build bench/hello_server.ffx -o $SRV >/dev/null || exit 1
fi
(PORT=$PORT exec $SRV >/dev/null 2>&1) & PID=$!
trap 'kill $PID 2>/dev/null' EXIT
sleep 1
cpu() { awk '{print $14 + $15}' /proc/$PID/stat; }   # clock ticks (user + system)
TCK=$(getconf CLK_TCK)
echo "load: $(cut -d' ' -f1-3 /proc/loadavg)"
run() { # path conns secs
  local c0 c1 out n
  c0=$(cpu)
  out=$($L rps 127.0.0.1:$PORT "$1" "$2" "$3")
  c1=$(cpu)
  n=$(echo "$out" | sed 's/.*requests=\([0-9]*\).*/\1/')
  # warm-up requests are not counted: CPU per request slightly overestimated
  echo "$out cpu/req=$(awk -v a=$c0 -v b=$c1 -v n=$n -v t=$TCK 'BEGIN { if (n > 0) printf "%.1fus", (b - a) / t * 1e6 / n; else print "-" }')"
}
for c in 1 16 64 256; do run / $c ${SECS:-4}; done
run /json 64 ${SECS:-4}
run /sleep 256 ${SECS:-4}
for n in ${IDLE:-1000 10000}; do
  $L idle 127.0.0.1:$PORT $n $PID 50 ${SECS:-4}
done
