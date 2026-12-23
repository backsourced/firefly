#!/bin/bash
# Full-stack web projects, end to end (after `cargo build --release`; needs zig for the wasm
# client, see docs/wasm.md):
#   1. `firefly new --web` scaffolds a project whose tests pass and that `firefly build`s;
#   2. examples/fullstack-todo is built with `firefly build` (native server + wasm client in
#      dist/), the server is started and its JSON API is checked with curl;
#   3. when Chrome and playwright-core are available (CHROME, PLAYWRIGHT_CORE), the page is
#      driven in headless Chrome: add two to-dos, toggle one, delete one, reload, check that
#      the state persisted (tests/fullstack/browser.mjs). Skipped otherwise.
#   4. `firefly dev --once` builds the client and serves the project.
#   5. examples/chat (WebSockets) is built; two headless Chrome pages chat (tests/fullstack/chat.mjs).
cd "$(dirname "$0")/.." || exit 1
ROOT=$(pwd)
FIREFLY=$ROOT/target/release/firefly
OUT=$(mktemp -d)
PIDS=()
cleanup() { for p in "${PIDS[@]}"; do kill "$p" 2>/dev/null; done; pkill -f "$OUT/" 2>/dev/null; rm -rf "$OUT"; }
trap cleanup EXIT
fail=0
ok() { echo "ok   $1"; }
bad() { echo "FAIL $1"; fail=1; }
# below the ports the system gives to outgoing connections, one of which could take it before the server does
free_port() { python3 tests/free_port.py; }
wait_http() { for _ in $(seq 1 150); do curl -s "$1" >/dev/null 2>&1 && return 0; sleep 0.2; done; return 1; }

if ! $FIREFLY info | grep -q "wasm target: available"; then
  echo "skip fullstack: no zig (wasm toolchain) found"; exit 0
fi

# ---- 1. scaffold
(cd $OUT && $FIREFLY new --web demo >/dev/null) || bad "new --web"
if (cd $OUT/demo && $FIREFLY test >$OUT/demo-test.log 2>&1); then ok "new --web: project tests"; else bad "new --web: project tests"; cat $OUT/demo-test.log; fi
if (cd $OUT/demo && $FIREFLY build >$OUT/demo-build.log 2>&1) && [ -x $OUT/demo/dist/demo ] && [ -f $OUT/demo/dist/public/app.wasm ] && [ -f $OUT/demo/dist/public/index.html ]; then
  ok "new --web: firefly build -> dist/"
else
  bad "new --web: firefly build"; cat $OUT/demo-build.log
fi
PORT=$(free_port)
(cd $OUT/demo/dist && PORT=$PORT exec ./demo >$OUT/demo-server.log 2>&1) & PIDS+=($!)
if wait_http "http://127.0.0.1:$PORT/api/todos" &&
   curl -s -XPOST -d '{"title":"x"}' "http://127.0.0.1:$PORT/api/todos" | grep -q '"title":"x"' &&
   curl -s "http://127.0.0.1:$PORT/" | grep -q 'app.js'; then
  ok "new --web: built server answers the API and serves the page"
else
  bad "new --web: built server"; cat $OUT/demo-server.log
fi

# ---- 2. the example app, built for deployment
cp -r examples/fullstack-todo $OUT/todo
rm -f $OUT/todo/todos.db $OUT/todo/public/app.*
if (cd $OUT/todo && $FIREFLY build >$OUT/todo-build.log 2>&1); then ok "fullstack-todo: firefly build"; else bad "fullstack-todo: firefly build"; cat $OUT/todo-build.log; exit 1; fi
PORT=$(free_port)
(cd $OUT/todo/dist && PORT=$PORT TODO_DB=$OUT/todo.db exec ./fullstack-todo >$OUT/todo-server.log 2>&1) & PIDS+=($!)
API="http://127.0.0.1:$PORT/api/todos"
if wait_http $API; then
  r1=$(curl -s $API)
  r2=$(curl -s -XPOST -d '{"title":"curl"}' $API)
  r3=$(curl -s -XPATCH -d '{"done":true}' $API/1)
  r4=$(curl -s -o /dev/null -w '%{http_code}' -XPOST -d '{"nope":1}' $API)
  r5=$(curl -s -o /dev/null -w '%{http_code}' -XDELETE $API/1)
  r6=$(curl -s $API)
  if [ "$r1" = "[]" ] && [ "$r2" = '{"id":1,"title":"curl","done":false}' ] && [ "$r3" = '{"id":1,"title":"curl","done":true}' ] && [ "$r4" = 400 ] && [ "$r5" = 204 ] && [ "$r6" = "[]" ]; then
    ok "fullstack-todo: JSON API (list, create, patch, validation, delete)"
  else
    bad "fullstack-todo: JSON API: $r1 | $r2 | $r3 | $r4 | $r5 | $r6"
  fi
else
  bad "fullstack-todo: server did not start"; cat $OUT/todo-server.log
fi

# ---- 3. the browser
PW=${PLAYWRIGHT_CORE:-}
[ -z "$PW" ] && [ -d /tmp/pw/node_modules/playwright-core ] && PW=/tmp/pw/node_modules/playwright-core
CHROME=${CHROME:-/usr/bin/google-chrome}
if [ -n "$PW" ] && [ -x "$CHROME" ] && command -v node >/dev/null; then
  SHOTS=${FULLSTACK_SHOTS:-$OUT}
  if PLAYWRIGHT_CORE=$PW CHROME=$CHROME timeout 180 node tests/fullstack/browser.mjs "http://127.0.0.1:$PORT" "$SHOTS"; then :; else fail=1; fi
else
  echo "skip fullstack-todo (browser): Chrome or playwright-core not found (set CHROME / PLAYWRIGHT_CORE)"
fi

# ---- 4. firefly dev
PORT=$(free_port)
(cd $OUT/todo && TODO_DB=$OUT/dev.db timeout 120 $FIREFLY dev --once --port $PORT >$OUT/dev.log 2>&1) & PIDS+=($!)
if wait_http "http://127.0.0.1:$PORT/api/todos" && curl -s "http://127.0.0.1:$PORT/app.js" | grep -q "firefly"; then
  ok "firefly dev: client built and server running"
else
  bad "firefly dev"; cat $OUT/dev.log
fi
pkill -f "$OUT/todo/server/main.ffx" 2>/dev/null
if [ -n "$PW" ] && [ -x "$CHROME" ] && command -v node >/dev/null; then
  mkdir -p $OUT/reload
  PLAYWRIGHT_CORE=$PW CHROME=$CHROME timeout 100 node tests/fullstack/reload.mjs "$FIREFLY" "$(cd $OUT/reload && pwd)" "$(free_port)" || fail=1
  pkill -f "$OUT/reload/server.ffx" 2>/dev/null
fi

# ---- 5. examples/chat: WebSockets between the wasm client and the server
cp -r examples/chat $OUT/chat
rm -rf $OUT/chat/dist $OUT/chat/public/app.*
if (cd $OUT/chat && $FIREFLY test >$OUT/chat-test.log 2>&1 && $FIREFLY build >$OUT/chat-build.log 2>&1); then
  ok "chat: tests + firefly build"
  PORT=$(free_port)
  (cd $OUT/chat/dist && PORT=$PORT exec ./chat >$OUT/chat-server.log 2>&1) & PIDS+=($!)
  if wait_http "http://127.0.0.1:$PORT/api/health"; then
    if [ -n "$PW" ] && [ -x "$CHROME" ] && command -v node >/dev/null; then
      if PLAYWRIGHT_CORE=$PW CHROME=$CHROME timeout 180 node tests/fullstack/chat.mjs "http://127.0.0.1:$PORT" "${SHOTS:-$OUT}"; then :; else fail=1; fi
    else
      echo "skip chat (browser): Chrome or playwright-core not found"
    fi
  else
    bad "chat: server did not start"; cat $OUT/chat-server.log
  fi
else
  bad "chat: build"; cat $OUT/chat-test.log $OUT/chat-build.log
fi

if [ $fail = 0 ]; then echo "fullstack: all passed"; else echo "fullstack: FAILED"; fi
exit $fail
