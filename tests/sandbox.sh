#!/usr/bin/env bash
# `firefly run --sandbox` and `--allow-…`: a program that tries to get out, and one that gets what it is
# allowed (after `cargo build --release`).
#   bash tests/sandbox.sh [path of another firefly]
cd "$(dirname "$0")/.." || exit 1
FF=${1:-$PWD/target/release/firefly}; [ -f "$FF.exe" ] && FF="$FF.exe"
work=$(mktemp -d)
command -v cygpath > /dev/null && work=$(cygpath -m "$work")
SERVER=
trap '[ -n "$SERVER" ] && kill "$SERVER" 2>/dev/null; wait 2>/dev/null; rm -rf "$work"' EXIT
here=$PWD
PY=$(command -v python3 || command -v python)
bad=0
ok() { echo "ok   $1"; }
no() { echo "FAIL $1"; bad=1; }

mkdir -p "$work"/in/{sub,tree,tree2,linked} "$work"/out/sub
echo hello > "$work/in/a.txt"; echo SECRET > "$work/out/secret.txt"; echo x > "$work/in/tree/f"
# (on Windows, links need a right that not everybody has)
export MSYS=winsymlinks:nativestrict
link() { ln -s "$1" "$2" 2>/dev/null || echo nothing > "$2"; }
link ../out "$work/in/away"; link ../out/secret.txt "$work/in/link.txt"; link ../out/secret.txt "$work/in/link2.txt"
link ../out/dangling "$work/in/dangling"; link ../in "$work/out/back"; link /proc "$work/in/proc"
link ../../out/tree-f "$work/in/tree2/f"; link ../../out "$work/in/linked/l"
before=$(cd "$work/out" && ls -laR | tail -n +2)

PORT=$("$PY" tests/free_port.py)
"$PY" - "$PORT" <<'P' & SERVER=$!
import http.server, sys
class H(http.server.BaseHTTPRequestHandler):
    def do_GET(s):
        there = s.path == '/redirect'
        s.send_response(302 if there else 200)
        if there: s.send_header('Location', f'http://127.0.0.1:{sys.argv[1]}/')
        s.send_header('Content-Length', '0' if there else '5'); s.end_headers()
        if not there: s.wfile.write(b'hello')
    def log_message(s, *a): pass
http.server.ThreadingHTTPServer(('127.0.0.1', int(sys.argv[1])), H).serve_forever()
P
for _ in $(seq 100); do curl -s "http://127.0.0.1:$PORT/" > /dev/null && break; sleep 0.1; done

limits=(--allow-read="$work/in" --allow-write="$work/in" --allow-net=localhost --allow-env=ALLOWED)
out=$(cd "$work/in" && unset http_proxy HTTP_PROXY ALL_PROXY all_proxy && "$FF" run "${limits[@]}" "$here/tests/sandbox/escape.ffx" "$work" "$PORT" 2>&1)
if [ "$(tr -d '\r' <<< "$out")" = done ]; then ok "a program that tries to get out"; else no "a program that tries to get out:"; echo "$out"; fi
[ "$before" = "$(cd "$work/out" && ls -laR | tail -n +2)" ] && [ "$(cat "$work/out/secret.txt")" = SECRET ] && ok "nothing outside has changed" || no "something outside has changed"

# says NAME, options, code, and a text that the output must have
says() {
  local got; got=$("$FF" run ${2:+$2} -e "$3" 2>&1)
  if grep -qF -- "$4" <<< "$got"; then ok "$1"; else no "$1: $got"; fi
}
t=$work/in/a.txt
says "without limits" "" "print(read_file(\"$t\"))" hello
says "--sandbox" --sandbox "print(read_file(\"$t\"))" "run --allow-read="
says "one option limits the rest" --allow-net "print(read_file(\"$t\"))" "run --allow-read="
says "--allow-read" --allow-read "print(read_file(\"$t\"))" hello
says "reading is not writing" --allow-read "write_file(\"$t\", \"x\")" "run --allow-write="
says "--allow-write" --allow-write "write_file(\"$work/in/w\", \"x\"); print(1)" 1
says "--allow-env" --allow-env 'print(env("PATH") != "")' true
says "--allow-run" --allow-run 'import std.process; print(run_program("git", ["--version"]).output)' "git version"
says "--allow-listen" --allow-listen 'import std.net; TcpServer.listen(0); print("listens")' listens
says "refusals can be caught" --sandbox 'try { env("HOME") } catch (Exception e) { print("caught") }' caught
says "unsafe" --sandbox 'unsafe { print(1) }' "--allow-unsafe"
says "--allow-unsafe" --allow-unsafe 'unsafe { print(1) }' 1
says "a wrong option" --allow-reading 'print(1)' "there is no option --allow-reading"
got=$("$FF" run -e 'print(args()[0])' --sandbox 2>&1); [ "${got%$'\r'}" = --sandbox ] && ok "options after the program are its own" || no "options after the program: $got"

for code in 'extern int abs(int x)' 'link "m"' 'asm("nop")'; do
  echo "$code" > "$work/raw.ffx"
  "$FF" run --sandbox "$work/raw.ffx" 2>&1 | grep -q -- --allow-unsafe && ok "refused: $code" || no "not refused: $code"
done

# a checked program (docs/ir.md) can hold raw code without a word that says so: refused as a whole
printf 'extern int abs(int x)\nunsafe { print("raw {abs(-7)}") }\n' > "$work/raw.ffx"
echo 'print("harmless")' > "$work/plain.ffx"
printf 'extern int abs(int x)\ntest "raw" { unsafe { print("raw {abs(-7)}") } }\n' > "$work/rawtest.ffx"
for f in raw plain rawtest; do "$FF" emit-ir "$work/$f.ffx" -o "$work/$f.ffir" || no "emit-ir $f"; done
"$FF" run "$work/raw.ffir" 2>&1 | grep -q "raw 7" && ok "a checked program without limits" || no "a checked program without limits"
"$FF" run --sandbox --allow-unsafe "$work/raw.ffir" 2>&1 | grep -q "raw 7" && ok "a checked program with --allow-unsafe" || no "a checked program with --allow-unsafe"
refused() { # NAME, command...
  local name=$1 got code=0; shift
  got=$("$@" 2>&1) || code=$?
  if [ $code != 0 ] && grep -q -- --allow-unsafe <<< "$got" && ! grep -q "raw 7\|harmless" <<< "$got"; then ok "refused: $name"; else no "not refused: $name (exit $code): $got"; fi
}
for f in raw plain; do
  refused "$f.ffir" "$FF" run --sandbox "$work/$f.ffir"
  refused "$f.ffir with --allow-read" "$FF" run --allow-read "$work/$f.ffir"
done
got=$("$FF" test --sandbox "$work/rawtest.ffir" 2>&1) && no "firefly test takes .ffir: $got"
grep -q "raw 7" <<< "$got" && no "firefly test with .ffir: $got" || ok "firefly test does not run .ffir"
self=$FF; command -v cygpath > /dev/null && self=$(cygpath -m "$FF")
got=$("$FF" run --allow-run -e "import std.process; ProcessResult r = run_program(\"$self\", [\"run\", \"$work/raw.ffir\"]); print(r.output + r.errors)" 2>&1)
grep -q -- --allow-unsafe <<< "$got" && ! grep -q "raw 7" <<< "$got" && ok "refused: a checked program that a limited one starts" || no "a checked program that a limited one starts: $got"

# a bundle, also when it has been run without limits before
echo "print(read_file(\"$t\"))" > "$work/b.ffx"
"$FF" bundle "$work/b.ffx" -o "$work/b.ffb" > /dev/null 2>&1
export FIREFLY_CACHE=$work/cache
"$FF" run "$work/b.ffb" 2>&1 | grep -q hello && ok "a bundle without limits" || no "a bundle without limits"
"$FF" run --sandbox "$work/b.ffb" 2>&1 | grep -q -- --allow-read && ok "a bundle with limits" || no "a bundle with limits"

mkdir -p "$work/p/tests"; printf '[package]\nname = "p"\n' > "$work/p/firefly.toml"
echo "test \"reads\" { assert(read_file(\"$t\").contains(\"hello\")) }" > "$work/p/tests/a.ffx"
(cd "$work/p" && "$FF" test > /dev/null 2>&1) && ok "firefly test" || no "firefly test"
(cd "$work/p" && "$FF" test --allow-read="$work/in" > /dev/null 2>&1) && ok "firefly test --allow-read" || no "firefly test --allow-read"
(cd "$work/p" && "$FF" test --sandbox 2>&1) | grep -q -- "--allow-read=" && ok "firefly test --sandbox" || no "firefly test --sandbox"
[ $bad = 0 ] && echo "sandbox: all passed" || { echo "sandbox: FAILED"; exit 1; }
