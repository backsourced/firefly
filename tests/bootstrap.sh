#!/usr/bin/env bash
# What a compiler that builds itself relies on (after `cargo build --release`):
#   1. the same program gives the same file, whatever folder it is built in, and the file does not tell which
#   2. a compiler written in Firefly can use the back end (selfhost/backend.ffx): it runs programs and builds them,
#      and a compiler that it builds gives the same as it does itself
cd "$(dirname "$0")/.." || exit 1
exe=; case "$(uname -s)" in MINGW*|MSYS*) exe=.exe ;; esac
FF=$PWD/target/release/firefly
work=$(mktemp -d); trap 'rm -rf "$work"' EXIT
export FIREFLY_BUILD_CACHE=0
bad=0
ok() { echo "ok   $1"; }
no() { echo "FAIL $1"; bad=1; }

# ---- 1. the same file ----
mkdir -p "$work/one/src" "$work/a longer name/two/src"
for d in "$work/one" "$work/a longer name/two"; do
  printf '[package]\nname = "same"\nversion = "1.0.0"\n' > "$d/firefly.toml"
  printf 'import "text"\nMap<string, int> m = {"a": 1}\nfor k in m.keys() { print(shout(k), m[k]) }\n' > "$d/src/main.ffx"
  printf 'string shout(string s) {\n    if s.is_empty() { throw_away(s) }\n    return s.to_upper() + "!"\n}\nvoid throw_away(string s) { print(s) }\n' > "$d/src/text.ffx"
done
build() { # folder, name, compiler
  (cd "$1" && CC=$3 "$FF" build src/main.ffx -o "$2") > "$work/log" 2>&1 || { cat "$work/log"; return 1; }
}
real=$(command -v cc gcc clang 2>/dev/null | head -1)
[ -n "$exe" ] && real=$(command -v clang || true)
for how in none "$real"; do
  [ -z "$how" ] && continue
  name=$([ "$how" = none ] && echo "without a C compiler" || echo "with a C compiler")
  build "$work/one" out "$how" && build "$work/a longer name/two" out "$how" || { no "$name: the build"; continue; }
  a=$work/one/out$exe b="$work/a longer name/two/out$exe"
  [ "$("$a" | tr -d '\r')" = "A! 1" ] || no "$name: the output"
  if cmp "$a" "$b"; then ok "$name: the same file from two folders"; else no "$name: the files differ"; fi
  if grep -qaF "$(basename "$work")" "$a"; then no "$name: the file holds the folder it was built in"; else ok "$name: the file does not hold the folder"; fi
done
ir() { (cd "$1" && "$FF" emit-ir src/main.ffx); }
if [ "$(ir "$work/one")" = "$(ir "$work/a longer name/two")" ]; then ok "the same written-down form"; else no "the written-down form differs"; fi

# ---- 2. a compiler written in Firefly ----
tiny=tests/bridge/tiny.ffx sample=tests/bridge/sample.ffx
want=$'odd primes below 1000: 167\n832040'
same() { if [ "$2" = "$want" ]; then ok "$1"; else no "$1"; echo "$2" | head -10; fi; }
same "it runs a program" "$("$FF" run $tiny run $sample 2>&1 | tr -d '\r' | tail -n +2)"
for how in "" cranelift; do
  "$FF" run $tiny build $sample "$work/p" $how > "$work/log" 2>&1 || cat "$work/log"
  same "it builds a program${how:+ ($how)}" "$("$work/p$exe" 2>&1 | tr -d '\r')"
  rm -f "$work/p$exe"
done
"$FF" build --with-backend $tiny -o "$work/first" > "$work/log" 2>&1 || { cat "$work/log"; no "a compiler as an executable"; }
same "a compiler as an executable runs a program" "$("$work/first$exe" run $sample 2>&1 | tr -d '\r' | tail -n +2)"
if "$FF" build $tiny -o "$work/x" 2>&1 | grep -q "build it with .firefly build --with-backend"; then ok "without the back end it says what to do"; else no "without the back end"; fi
"$FF" emit-ir $tiny > "$work/tiny.ffir"
"$work/first$exe" build $sample "$work/a" with-backend > /dev/null && "$FF" build --with-backend "$work/tiny.ffir" -o "$work/second" > /dev/null && "$work/second$exe" build $sample "$work/b" with-backend > /dev/null
if cmp "$work/first$exe" "$work/second$exe" && cmp "$work/a$exe" "$work/b$exe"; then ok "the same compiler again, and the same from both"; else no "the compilers differ"; fi
out=$(printf 'int x = 1\nint y = z\n' > "$work/wrong.ffx"; "$work/first$exe" run "$work/wrong.ffx" 2>&1 | tr -d '\r')
if [ "$out" = "line 2: there is no variable 'z'" ]; then ok "it reports mistakes"; else no "it reports mistakes: $out"; fi
# the form of another version, and a damaged one, are refused with a message
sed 's/^firefly-ir .*/firefly-ir 999/' "$work/tiny.ffir" > "$work/new.ffir"
if "$FF" run "$work/new.ffir" 2>&1 | grep -q "version 999"; then ok "another version of the form is refused"; else no "another version of the form"; fi
head -c 20000 "$work/tiny.ffir" > "$work/cut.ffir"
if "$FF" run "$work/cut.ffir" 2>&1 | grep -q "cut.ffir: line"; then ok "a cut file is refused"; else no "a cut file"; fi

[ $bad = 0 ] && echo "bootstrap: all passed" || { echo "bootstrap: FAILURES"; exit 1; }
