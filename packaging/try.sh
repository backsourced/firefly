#!/usr/bin/env bash
# Tries an installed Firefly (~/.firefly) the way a new user would. RUN_ONLY=true: on a computer
# without a C compiler (elsewhere this is tried with CC=none). EXPECT=<version>: the version it must be.
set -euo pipefail
F=$HOME/.firefly/bin/firefly
rm -rf try-out; mkdir try-out; cd try-out
# (reads everything first: a program still printing to a closed pipe would fail)
has() { local text; text=$(cat); grep -qF -- "$1" <<<"$text" || { echo "FAIL: expected '$1'"; exit 1; }; echo "ok   $2"; }
"$F" --version | has "firefly ${EXPECT:-}" "$("$F" --version)"
printf 'data class Pet { string name\n string hello() { return "Hello from {name}!" } }\nprint(Pet("Rex").hello())\n' > hello.ffx
"$F" run hello.ffx | has "Hello from Rex!" "firefly run"
"$F" bundle hello.ffx -o hello.ffb >/dev/null && "$F" hello.ffb | has "Hello from Rex!" "a .ffb bundle"
printf 'int[] a = [1]\nprint(a[3])\n' > bad.ffx
{ "$F" run bad.ffx 2>&1 || true; } | has "(line 2)" "an error names the line"
"$F" new --app app >/dev/null
(cd app && "$F" test) | has "0 failed" "firefly new --app, firefly test"
(cd app && FIREFLY_UI_SCRIPT="dump" "$F" run) | has "div " "the app starts"
# (what the releases page holds is not this program's fault: installed.yml looks at that)
{ "$F" upgrade --check 2>&1 || true; } | has "irefly" "firefly upgrade --check"
[ "${RUN_ONLY:-}" = true ] || export CC=none
"$F" build hello.ffx -o plain >/dev/null && ./plain | has "Hello from Rex!" "firefly build without a C compiler"
(cd app && "$F" build -o plain >/dev/null && FIREFLY_UI_SCRIPT="dump" ./plain | has "div " "and an app")
if [ "${RUN_ONLY:-}" != true ]; then
  unset CC
  "$F" build hello.ffx -o hello >/dev/null && ./hello | has "Hello from Rex!" "firefly build"
  (cd app && "$F" build >/dev/null) && echo "ok   firefly build in a project"
fi
"$F" build --target wasm hello.ffx -o page && [ -s page.wasm ] && echo "ok   a web page, with a fetched zig"
echo "try: all passed"
