#!/usr/bin/env bash
# Portable .ffb bundles: build one, run it (JIT + background native build into the cache), run
# it again (cached native executable), arguments and exit codes pass through.
set -u
cd "$(dirname "$0")/.."
FF=$PWD/target/release/firefly
OUT=$(mktemp -d); trap 'rm -rf $OUT' EXIT
export FIREFLY_CACHE=$OUT/cache
fail=0
cat > $OUT/app.ffx <<'P'
print("args: {args().len()}")
int sum = 0
for i in 0..1000 { sum += i }
print(sum)
exit(if args().len() == 2 { 7 } else { 0 })
P
(cd $OUT && $FF bundle app.ffx -o app.ffb >/dev/null) || { echo "FAIL bundle"; exit 1; }
r1=$($FF $OUT/app.ffb a b); c1=$?
# (while it is being built, the file has another name: NAME.tmp123)
built() { ls "$OUT/cache/apps" 2>/dev/null | grep -qv '\.tmp'; }
for i in $(seq 1 120); do built && break; sleep 1; done
built && echo "ok   native build cached after the first run" || { echo "FAIL no cached build"; fail=1; }
r2=$($FF $OUT/app.ffb a b); c2=$?
[ "$r1" = "$r2" ] && [ $c1 = 7 ] && [ $c2 = 7 ] && echo "ok   cached run: same output and exit code" || { echo "FAIL outputs: '$r1' ($c1) vs '$r2' ($c2)"; fail=1; }
FIREFLY_APP_CACHE=0 $FF $OUT/app.ffb >/dev/null && echo "ok   FIREFLY_APP_CACHE=0 runs without the cache" || { echo "FAIL cache off"; fail=1; }
# embedded files travel inside a bundle and an executable; the program knows its own path
mkdir -p $OUT/proj/src $OUT/proj/res $OUT/away; printf '[package]\nname = "e"\n[build]\nmain = "src/main.ffx"\n' > $OUT/proj/firefly.toml
printf '\377\000\n\001' > $OUT/proj/res/logo.bin; echo "import part" > $OUT/proj/src/main.ffx
echo 'print(part.logo(), file_name(program_path()))' >> $OUT/proj/src/main.ffx
echo 'string logo() { return "{Bytes.from_text(embed("../res/logo.bin"))}" }' > $OUT/proj/src/part.ffx
(cd $OUT/proj && $FF bundle src/main.ffx -o ../away/e.ffb && $FF build src/main.ffx -o ../away/e.exe) >/dev/null || { echo "FAIL building with embed"; fail=1; }
mv $OUT/proj $OUT/gone
r1=$(FIREFLY_APP_CACHE=0 $FF $OUT/away/e.ffb); r2=$($OUT/away/e.exe)
[ "${r1%%]*}" = "[ff 00 0a 01" ] && [ "$r2" = "[ff 00 0a 01] e.exe" ] && echo "ok   embedded files, program_path" || { echo "FAIL embed: '$r1' '$r2'"; fail=1; }
[ $fail = 0 ] && echo "bundle: all passed" || { echo "bundle: FAILURES"; exit 1; }
