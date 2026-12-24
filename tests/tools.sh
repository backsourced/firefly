#!/usr/bin/env bash
# The developer tools on a sample project (tests/tools/shop): `firefly test` with everything a test
# can do wrong, coverage, reports, and `firefly bench`. Usage: tests/tools.sh [--record]
cd "$(dirname "$0")/.." || exit 1
export NO_COLOR=1
FF="$PWD/target/release/firefly"; [ -f "$FF.exe" ] && FF="$FF.exe"
here="$PWD/tests/tools"
work=$(mktemp -d); trap 'rm -rf "$work"' EXIT
cp -r "$here/shop" "$work/"; cd "$work/shop" || exit 1
bad=0
# times and paths differ from run to run
norm() { tr -d '\r' | tr '\\' '/' | sed -E 's/ +[0-9.]+ (ns|us|ms|s)$//; s/ in [0-9.]+ (ns|us|ms|s)$/ in TIME/; s/ time="[0-9.]*"//g; s/ +$//'; }
expect() { # name, command...
  local name=$1; shift
  "$@" > "$work/out" 2>&1; echo "exit $?" >> "$work/out"
  norm < "$work/out" > "$work/got"
  if [ -n "$record" ]; then cp "$work/got" "$here/$name.expected"; fi
  if diff <(tr -d '\r' < "$here/$name.expected") "$work/got" > "$work/diff"; then echo "ok    $name"; else echo "FAIL  $name"; head -30 "$work/diff"; bad=1; fi
}
[ "$1" = --record ] && record=1
expect test "$FF" test --timeout 2 --coverage --junit "$work/j.xml" --lcov "$work/l.info"
expect junit cat "$work/j.xml"
expect lcov cat "$work/l.info"
expect filter "$FF" test --filter NEAR --filter twice
expect list "$FF" test --list
expect nothing "$FF" test --filter "no such test"
expect option "$FF" test --color
expect missing "$FF" test cart
expect bench_list "$FF" bench --list
# numbers vary: look for the lines
"$FF" bench --save "$work/b.txt" > "$work/out" 2>&1; st=$?
if [ $st = 1 ] && grep -q 'sorting 10000 numbers .*±' "$work/out" && grep -q 'breaks *FAILED' "$work/out" && grep -q 'sum of 1000' "$work/b.txt"; then echo "ok    bench"; else echo "FAIL  bench"; cat "$work/out"; bad=1; fi
"$FF" bench --filter sum --compare "$work/b.txt" > "$work/out" 2>&1
if grep -Eq 'sum of 1000 .*(about the same|slower by|as fast)' "$work/out"; then echo "ok    bench --compare"; else echo "FAIL  bench --compare"; cat "$work/out"; bad=1; fi
# the profiler finds the function that does the work, and its line
cat > "$work/busy.ffx" <<'P'
int busy(int n) {
    int t = 0
    for i in 0..n {
        t = (t * 31 + i) % 1000003
    }
    return t
}
int idle(int n) { return n + 1 }
print(busy(150000000) + idle(1))
P
"$FF" profile --flame "$work/flame.html" "$work/busy.ffx" > "$work/out" 2>&1
if grep -Eq '^ *(100\.0|[5-9][0-9.]+)% +[0-9.]+%  (busy|main)$' "$work/out" && grep -Eq '%  .*busy.ffx:4 ' "$work/out" && grep -q '"busy"\|"main"' "$work/flame.html"; then echo "ok    profile"; else echo "FAIL  profile"; cat "$work/out"; bad=1; fi
"$FF" profile --exact "$work/busy.ffx" > "$work/out" 2>&1
if grep -Eq ' 1  busy$' "$work/out"; then echo "ok    profile --exact"; else echo "FAIL  profile --exact"; cat "$work/out"; bad=1; fi
# a line of code without a file; text inside strings survives the formatter
if [ "$("$FF" run -e 'print(1 + 2, args())' a b)" = '3 ["a", "b"]' ]; then echo "ok    run -e"; else echo "FAIL  run -e"; bad=1; fi
printf 'string s=r#"\n  a,b  \n"#\nprint(s.len(),[1,2]\n.map(x->x + 1))\n' > "$work/f.ffx"
a=$("$FF" run "$work/f.ffx"); "$FF" fmt "$work/f.ffx" > /dev/null; b=$("$FF" run "$work/f.ffx")
if [ "$a" = "$b" ] && [ "$(head -1 "$work/f.ffx")" = 'string s = r#"' ] && [ "$(tail -1 "$work/f.ffx")" = "    .map(x -> x + 1))" ]; then echo "ok    fmt"; else echo "FAIL  fmt: $a / $b"; cat "$work/f.ffx"; bad=1; fi
mkdir -p "$work/fp/src/deep"; echo "[package]" > "$work/fp/firefly.toml"; printf 'if true {\nprint(1)\n}\n' | tee "$work/fp/src/a.ffx" > "$work/fp/src/deep/b.ffx"
n=$(cd "$work/fp" && "$FF" fmt --check | grep -c "would reformat"; "$FF" fmt src >/dev/null; "$FF" fmt --check && sed -n 2p src/deep/b.ffx; cd "$work" && "$FF" fmt 2>&1 | grep -c "project")
if [ "$n" = "$(printf '2\n    print(1)\n1')" ]; then echo "ok    fmt of folders"; else echo "FAIL  fmt of folders: $n"; bad=1; fi
for ex in logstat dupes uptime; do
  (cd "$here/../../examples/$ex" && "$FF" test) > "$work/out" 2>&1 && echo "ok    examples/$ex" || { echo "FAIL  examples/$ex"; cat "$work/out"; bad=1; }
done
# new projects pass their own tests
for kind in "" --app --game --web; do
  (cd "$work" && "$FF" new $kind "p$kind" > /dev/null && cd "p$kind" && "$FF" test > "$work/out" 2>&1 && grep -q '0 failed' "$work/out") && echo "ok    new $kind" || { echo "FAIL  new $kind"; cat "$work/out"; bad=1; }
done
exit $bad
