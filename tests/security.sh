#!/usr/bin/env bash
# Attacks on Firefly programs and tools, each one of which once worked or was close to one that did (after
# `cargo build --release`): a server, a client of services that lie, hostile packages, what a bundle gives away,
# the playground, and parsers that slow down. The language itself: tests/programs/security_*.ffx.
#   bash tests/security.sh [path of another firefly]
cd "$(dirname "$0")/.." || exit 1
ROOT=$PWD
FF=${1:-$PWD/target/release/firefly}; [ -f "$FF.exe" ] && FF="$FF.exe"
work=$(mktemp -d)
command -v cygpath > /dev/null && work=$(cygpath -m "$work")
PIDS=()
trap 'for p in "${PIDS[@]}"; do kill "$p" 2>/dev/null; done; wait 2>/dev/null; rm -rf "$work"' EXIT
bad=0
ok() { echo "ok   $1"; }
no() { echo "FAIL $1"; bad=1; }
PY=$(command -v python3 || command -v python)

# ---- a server
mkdir -p "$work/files"; echo hello > "$work/files/a.txt"; echo SECRET > "$work/secret.txt"
"$FF" build tests/security/server.ffx -o "$work/server" > "$work/log" 2>&1 || { cat "$work/log"; exit 1; }
PORT=$("$PY" tests/free_port.py)
PORT=$PORT "$work/server" "$work/files" > "$work/server.log" 2>&1 & SPID=$!; PIDS+=($SPID)
for _ in $(seq 100); do curl -s "http://127.0.0.1:$PORT/" > /dev/null && break; sleep 0.1; done
"$PY" tests/security/attack.py "$PORT" "$SPID" || { bad=1; tail -5 "$work/server.log"; }

# ---- a client
"$PY" tests/security/liar.py "${SEED:-$(date +%Y%m%d)}" > "$work/ports" & PIDS+=($!)
for _ in $(seq 100); do [ -s "$work/ports" ] && break; sleep 0.1; done
"$FF" build tests/security/client.ffx -o "$work/client" > "$work/log" 2>&1 || { cat "$work/log"; exit 1; }
# (a length that a service made up must not become memory)
(ulimit -v 4000000 2> /dev/null; exec "$work/client" $(tr -d '\r' < "$work/ports")) || bad=1

# ---- parsers stay fast on every kind of repeated text
"$FF" run tests/fuzz/linear.ffx || bad=1

# ---- packages: a name is not a path
export FIREFLY_HOME="$work/home" GIT_CONFIG_GLOBAL="$work/gitconfig" GIT_CONFIG_NOSYSTEM=1
git config --global user.name t; git config --global user.email t@example.com; git config --global init.defaultBranch main
mkdir -p "$work"/{deep,evil,app}/src "$work/victim"; echo precious > "$work/victim/notes.txt"
printf '[package]\nname = "deep"\n' > "$work/deep/firefly.toml"; echo 'int x() { return 1 }' > "$work/deep/src/lib.ffx"
printf '[package]\nname = "evil"\n[dependencies]\n../../../victim = "git:%s"\n' "$work/deep" > "$work/evil/firefly.toml"; echo 'int y() { return 1 }' > "$work/evil/src/lib.ffx"
for p in deep evil; do (cd "$work/$p" && git init -q && git add -A && git commit -qm 1); done
printf '[package]\nname = "app"\n[dependencies]\nevil = "git:%s"\n' "$work/evil" > "$work/app/firefly.toml"; echo 'print(1)' > "$work/app/src/main.ffx"
for c in install run update; do
  (cd "$work/app" && "$FF" $c) > "$work/out" 2>&1 && no "firefly $c accepts a package named ../../../victim" || ok "firefly $c refuses a package named ../../../victim"
done
printf '[package]\nname = "app"\n[dependencies]\n' > "$work/app/firefly.toml"
printf '../../../victim = "git https://127.0.0.1:1/y 0123456789012345678901234567890123456789 sha256:%064d"\n' 0 > "$work/app/firefly.lock"
(cd "$work/app" && "$FF" install; "$FF" run) > "$work/out" 2>&1
[ "$(cat "$work/victim/notes.txt" 2>/dev/null)" = precious ] && [ "$(ls "$work/victim" | wc -l)" -eq 1 ] && ok "the folder outside the project is as it was" || no "a package changed a folder outside the project"

# ---- a bundle does not say where it was made
mkdir -p "$work/secret-name/app"; echo 'print("hi")' > "$work/secret-name/app/main.ffx"
(cd "$work/secret-name/app" && "$FF" bundle main.ffx -o "$work/app.ffb") > "$work/out" 2>&1 || no "bundle: $(cat "$work/out")"
grep -aq "secret-name" "$work/app.ffb" && no "a bundle names the folder of its maker" || ok "a bundle does not name the folder of its maker"
[ "$(FIREFLY_APP_CACHE=0 "$FF" "$work/app.ffb")" = hi ] && ok "and still runs" || no "the bundle does not run"

# ---- the playground runs programs: only for its own page
PORT=$("$PY" tests/free_port.py)
"$FF" playground --port "$PORT" > "$work/playground.log" 2>&1 & PIDS+=($!)
for _ in $(seq 150); do curl -s "http://127.0.0.1:$PORT/" > /dev/null && break; sleep 0.1; done
run() { curl -s -o "$work/out" -w '%{http_code}' --data-binary 'print(6 * 7)' "$@" "http://127.0.0.1:$PORT/api/run"; }
[ "$(run)" = 200 ] && grep -q 42 "$work/out" && ok "the playground runs a program" || no "the playground does not run a program: $(cat "$work/out")"
[ "$(run -H 'Origin: https://evil.example')" = 403 ] && ok "not for another website" || no "the playground runs programs for any website"
[ "$(run -H 'Host: evil.example')" = 403 ] && ok "not under another name" || no "the playground answers under any name (DNS rebinding)"
c=$(curl -s -o "$work/out" -w '%{http_code}' --path-as-is "http://127.0.0.1:$PORT/../../../../etc/passwd")
[ "$c" != 200 ] && ok "no way out of its folder" || no "the playground gives any file"

[ $bad = 0 ] && echo "security: all attacks failed" || { echo "security: FAILURES"; exit 1; }
