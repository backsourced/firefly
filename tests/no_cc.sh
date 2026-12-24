#!/bin/bash
# `firefly build` without a C compiler (CC=none): builds every tests/programs/*.ffx and compares what
# the executables print with the .expected files. (after `cargo build --release`)
cd "$(dirname "$0")/.." || exit 1
export FIREFLY=$PWD/target/release/firefly CC=none FIREFLY_UI_HEADLESS=1
export OUT=$(mktemp -d); trap 'rm -rf "$OUT"' EXIT
same() { cmp -s <(sed 's/-\(0\.0*\)\([^0-9]\|$\)/\1\2/g' "$1") <(sed 's/-\(0\.0*\)\([^0-9]\|$\)/\1\2/g' "$2"); }
one() {
  f=$1; b=$(basename "$f" .ffx)
  case "$(uname -s)" in MINGW*|MSYS*) grep -q "^// posix-only" "$f" && { echo "skip $b (not for this system)"; return 0; } ;; esac
  if ! "$FIREFLY" build "$f" -o "$OUT/$b" >"$OUT/$b.build" 2>&1; then
    # what only a C compiler can do says so
    if grep -q 'inline assembly\|variadic C function\|no C compiler found' "$OUT/$b.build"; then echo "skip $b (needs a C compiler, and says so)"; return 0; fi
    echo "BUILD FAIL $b"; head -20 "$OUT/$b.build"; return 1
  fi
  exe=$OUT/$b; [ -f "$exe" ] || exe=$exe.exe
  "$exe" >"$OUT/$b.out" 2>"$OUT/$b.err" </dev/null
  if same "$OUT/$b.out" "${f%.ffx}.expected"; then echo "ok   $b"; r=0
  else echo "FAIL $b"; diff "$OUT/$b.out" "${f%.ffx}.expected" | head -10; head -5 "$OUT/$b.err"; r=1; fi
  rm -f "$exe"
  return $r
}
export -f one same
if ls tests/programs/*.ffx | xargs -P "${JOBS:-4}" -I{} bash -c 'one {}'; then echo "no_cc: all passed"; else echo "no_cc: FAILURES"; exit 1; fi
