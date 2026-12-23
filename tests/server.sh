#!/bin/bash
# The event-driven HTTP server end to end (after `cargo build --release`):
#   1. many idle keep-alive connections without a thread each (tests/server/many_conns.py)
#   2. limits and timeouts: oversized body (413), slow headers (408), malformed request (400)
#   3. graceful shutdown: a request in progress finishes, then serve() returns
#   4. HTTPS + wss:// with a self-signed certificate (needs openssl)
#   5. PostgreSQL (tests/server/postgres.ffx): with a temporary server when PG_BIN is the folder
#      of initdb and pg_ctl (not as root), or with the server FIREFLY_PG_URL names, e.g.
#      FIREFLY_PG_URL=postgres://ff:ffpass@127.0.0.1:5432/fftest bash tests/server.sh
#   6. MySQL and MariaDB with FIREFLY_MYSQL_URL; 7. streamed bodies and the HTTP client; 8. HTTP/2
cd "$(dirname "$0")/.." || exit 1
ROOT=$(pwd)
FIREFLY=$ROOT/target/release/firefly
OUT=$(mktemp -d)
PIDS=()
cleanup() {
  for p in "${PIDS[@]}"; do kill "$p" 2>/dev/null; done
  [ -d "$OUT/pg" ] && "$PG_BIN/pg_ctl" -D "$OUT/pg" -m immediate stop >/dev/null 2>&1
  rm -rf "$OUT"
}
trap cleanup EXIT
fail=0
ok() { echo "ok   $1"; }
bad() { echo "FAIL $1"; fail=1; }
# below the ports the system gives to outgoing connections, one of which could take it before the server does
free_port() { python3 tests/free_port.py; }
wait_http() { for _ in $(seq 1 150); do curl -s "$1" >/dev/null 2>&1 && return 0; sleep 0.2; done; return 1; }
N=${CONNS:-2000}

$FIREFLY build tests/server/smoke_server.ffx -o $OUT/smoke >/dev/null || { bad "build smoke server"; exit 1; }
PORT=$(free_port)
(PORT=$PORT exec $OUT/smoke >$OUT/smoke.log 2>&1) & SPID=$!; PIDS+=($SPID)
wait_http "http://127.0.0.1:$PORT/" || { bad "smoke server did not start"; cat $OUT/smoke.log; exit 1; }

# ---- 1. many connections
if r=$(python3 tests/server/many_conns.py $PORT $N $SPID); then ok "many connections: $r"; else bad "many connections: $r"; fi

# ---- 2. limits and timeouts
c=$(curl -s -o /dev/null -w '%{http_code}' -XPOST --data-binary "$(head -c 5000 /dev/zero | tr '\0' x)" http://127.0.0.1:$PORT/)
[ "$c" = 413 ] && ok "body over max_body -> 413" || bad "body limit: $c"
r=$(python3 - $PORT <<'EOF'
import socket, sys, time
s = socket.create_connection(("127.0.0.1", int(sys.argv[1])))
s.sendall(b"GET / HTTP/1.1\r\nHost: x\r\n")      # never finishes the header
t = time.time(); s.settimeout(5); d = b""
try:
    while True:
        c = s.recv(4096)
        if not c: break
        d += c
except Exception: pass
print(d.split(b"\r\n")[0].decode(), round(time.time() - t, 1))
EOF
)
case "$r" in "HTTP/1.1 408 Request Timeout"*) ok "slow headers -> 408 after header_timeout_ms ($r s)";; *) bad "header timeout: $r";; esac
r=$(printf 'NONSENSE\r\n\r\n' | timeout 5 python3 -c 'import socket,sys; s=socket.create_connection(("127.0.0.1",'$PORT')); s.sendall(sys.stdin.buffer.read()); print(s.recv(4096).split(b"\r\n")[0].decode())')
[ "$r" = "HTTP/1.1 400 Bad Request" ] && ok "malformed request -> 400" || bad "malformed: $r"

# ---- 3. graceful shutdown
curl -s http://127.0.0.1:$PORT/slow >$OUT/slow.txt & CP=$!
sleep 0.3
curl -s -XPOST http://127.0.0.1:$PORT/stop >/dev/null
wait $CP
for _ in $(seq 1 50); do kill -0 $SPID 2>/dev/null || break; sleep 0.2; done
if [ "$(cat $OUT/slow.txt)" = "slow done" ] && ! kill -0 $SPID 2>/dev/null && grep -q "server stopped cleanly" $OUT/smoke.log; then
  ok "graceful shutdown: request in progress finished, serve() returned"
else
  bad "graceful shutdown: slow='$(cat $OUT/slow.txt)'"; cat $OUT/smoke.log
fi

# ---- 4. TLS
if command -v openssl >/dev/null; then
  # a config file, not -addext: with macOS's LibreSSL that repeats an extension of the default config
  printf '%s\n' '[req]' 'distinguished_name=dn' 'x509_extensions=ext' 'prompt=no' '[dn]' 'CN=localhost' \
    '[ext]' 'subjectAltName=DNS:localhost' 'basicConstraints=critical,CA:FALSE' >$OUT/cert.cnf
  openssl req -x509 -newkey rsa:2048 -nodes -keyout $OUT/key.pem -out $OUT/cert.pem -days 2 -config $OUT/cert.cnf 2>/dev/null
  if r=$(CERT=$OUT/cert.pem KEY=$OUT/key.pem FIREFLY_CA_FILE=$OUT/cert.pem timeout 60 $FIREFLY run tests/server/tls.ffx 2>&1) &&
     [ "$r" = "$(printf '200 secure=true\ntrue ["tls echo: hi"]\ntrue\nsecure=true')" ]; then
    ok "HTTPS and wss:// (rustls)"
  else
    bad "TLS: $r"
  fi
  # each send used to wait for the reader's lock, sometimes for seconds
  if r=$(CERT=$OUT/cert.pem KEY=$OUT/key.pem FIREFLY_CA_FILE=$OUT/cert.pem timeout 30 $FIREFLY run tests/server/tls_sends.ffx 2>&1) &&
     [ "$r" = "300 replies, sending is quick: true" ]; then
    ok "wss:// client: 300 sends without waiting for the reader"
  else
    bad "wss:// sends: $r"
  fi
else
  echo "skip TLS: no openssl"
fi

# ---- 5. PostgreSQL
if [ -z "$FIREFLY_PG_URL" ] && [ -n "$PG_BIN" ]; then
  PGPORT=$(free_port); echo ffpass >$OUT/pw
  if "$PG_BIN/initdb" -D $OUT/pg -U ff -A scram-sha-256 --pwfile=$OUT/pw -E UTF8 --locale=C >$OUT/pg.log 2>&1 &&
     "$PG_BIN/pg_ctl" -D $OUT/pg -w -l $OUT/pg-server.log -o "-p $PGPORT -c listen_addresses=127.0.0.1 -c unix_socket_directories=" start >>$OUT/pg.log 2>&1; then
    export FIREFLY_PG_URL=postgres://ff:ffpass@127.0.0.1:$PGPORT/postgres
  else
    bad "PostgreSQL did not start"; cat $OUT/pg.log $OUT/pg-server.log
  fi
fi
if [ -n "$FIREFLY_PG_URL" ]; then
  if r=$(timeout 120 $FIREFLY run tests/server/postgres.ffx 2>/dev/null) && [ "$r" = "$(cat tests/server/postgres.expected)" ]; then
    ok "PostgreSQL: queries, types, transactions, pool from 16 threads, SCRAM auth"
  else
    bad "PostgreSQL"; diff <(echo "$r") tests/server/postgres.expected
  fi
else
  echo "skip PostgreSQL: set PG_BIN, or FIREFLY_PG_URL=postgres://user:password@host/db"
fi

# 6. MySQL or MariaDB: several addresses may be given, separated by spaces
for url in $FIREFLY_MYSQL_URL; do
  if r=$(FIREFLY_MYSQL_URL=$url timeout 120 $FIREFLY run tests/server/mysql.ffx 2>&1) && [ "$r" = "$(cat tests/server/mysql.expected)" ]; then
    ok "MySQL (${url##*@}): queries, types, transactions, pool from 16 threads, login"
  else
    bad "MySQL (${url##*@})"; diff <(echo "$r") tests/server/mysql.expected
  fi
done
[ -n "$FIREFLY_MYSQL_URL" ] || echo "skip MySQL: set FIREFLY_MYSQL_URL=mysql://user:password@host/db"

# 7. bodies in pieces, forms with files, the HTTP client
if r=$(timeout 120 $FIREFLY run tests/server/streaming.ffx 2>$OUT/err) && [ "$r" = "$(cat tests/server/streaming.expected)" ]; then
  ok "streamed bodies, files, forms, HTTP client"
else
  bad "streaming"; diff <(echo "$r") tests/server/streaming.expected; cat $OUT/err
fi

# 8. a whole service: its own tests, then a built program that is asked to stop during a request
if r=$(cd examples/links && timeout 120 $FIREFLY test 2>&1); then ok "examples/links: its tests"; else bad "examples/links: $r"; fi
cat >$OUT/stop.ffx <<'E'
Server app = Server()
app.get("/", req -> Response.text("up"))
app.get("/slow", req -> { sleep_ms(1500); return Response.text("slow done") })
at_exit(() -> print("cleaned up"))
app.listen(env("PORT").to_int())
print("after listen")
E
case "$(uname)" in
  MINGW*|MSYS*) echo "skip SIGTERM: Windows has none";;
  *)
    PORT=$(free_port)
    $FIREFLY build $OUT/stop.ffx -o $OUT/stop >/dev/null
    PORT=$PORT $OUT/stop >$OUT/stop.log 2>&1 & SPID=$!; PIDS+=($SPID)
    wait_http "http://127.0.0.1:$PORT/" || bad "stop.ffx did not start"
    curl -s http://127.0.0.1:$PORT/slow >$OUT/slow2.txt & CP=$!
    sleep 0.4; kill -TERM $SPID; wait $CP; wait $SPID; st=$?
    if [ $st = 0 ] && [ "$(cat $OUT/slow2.txt)" = "slow done" ] && [ "$(tail -n +2 $OUT/stop.log)" = "$(printf 'after listen\ncleaned up')" ]; then
      ok "SIGTERM: the open request is answered, then the program ends normally"
    else
      bad "SIGTERM: status $st, $(cat $OUT/slow2.txt $OUT/stop.log)"
    fi;;
esac

# 9. HTTP/2: with curl, and with h2spec (https://github.com/summerwind/h2spec) when H2SPEC names it
if curl --version | grep -q HTTP2; then
  PORT=$(free_port); mkdir -p $OUT/h2; head -c 3000000 /dev/urandom >$OUT/h2/in
  (cd $OUT/h2 && PORT=$PORT exec $FIREFLY run $ROOT/tests/server/http2.ffx >$OUT/h2.log 2>&1) & PIDS+=($!)
  wait_http "http://127.0.0.1:$PORT/" || bad "HTTP/2 server did not start: $(cat $OUT/h2.log)"
  C="curl -sS --max-time 20 --http2-prior-knowledge"; U=http://127.0.0.1:$PORT
  r=$($C $U/; $C $U/count; $C --data-binary @$OUT/h2/in $U/up/x -w ' %{http_code} %{http_version}\n'; $C -Z --parallel-immediate $(for i in $(seq 40); do echo "$U/item/$i -o /dev/null"; done) -w '%{http_code}\n' | sort | uniq -c | tr -s ' '; $C -T $OUT/h2/in -X POST $U/refuse -w ' %{http_code}\n')
  w=$(printf 'HTTP/2\nline 0\nline 1\nline 2\n3000000 200 2\n 40 200\nno 403')
  $C $U/up/x -o $OUT/h2/back
  if [ "$r" = "$w" ] && cmp -s $OUT/h2/in $OUT/h2/back; then ok "HTTP/2 with curl"; else bad "HTTP/2: $r"; cat $OUT/h2.log; fi
  if [ -n "$H2SPEC" ]; then
    # (without TLS an invalid start is answered in HTTP/1.1, which h2spec counts as a failure)
    r=$("$H2SPEC" -h 127.0.0.1 -p $PORT -o 3 2>&1 | tail -1)
    case "$r" in *" 145 passed, 0 skipped, 1 failed") ok "h2spec: $r";; *) bad "h2spec: $r";; esac
  fi
else
  echo "skip HTTP/2: this curl can't do it"
fi

if [ $fail = 0 ]; then echo "server: all passed"; else echo "server: FAILED"; fi
exit $fail
