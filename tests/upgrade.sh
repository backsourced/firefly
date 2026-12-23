#!/usr/bin/env bash
# `firefly upgrade`: installs a newer release from a (local) releases page, and leaves the
# installed program alone when anything is wrong with it.
set -u
cd "$(dirname "$0")/.."
FF=$PWD/${FIREFLY:-target/release/firefly}
T=$(mktemp -d); trap 'kill $SRV 2>/dev/null; rm -rf "$T"' EXIT
fails=0
check() { # name, expected exit status, text that must appear, command...
  local name=$1 want=$2 text=$3; shift 3
  out=$("$@" 2>&1); st=$?; out=${out//\\//}   # the same paths on Windows
  if [ $st = "$want" ] && grep -qF -- "$text" <<<"$out"; then echo "ok   $name"; else echo "FAIL $name (status $st, wanted $want and '$text'):"; echo "$out"; fails=1; fi
}
EXE=
case "$(uname -s)" in Darwin) os=macos ;; MINGW*|MSYS*) os=windows EXE=.exe ;; *) os=linux ;; esac
case "$(uname -m)" in aarch64|arm64) cpu=arm64 ;; *) cpu=x64 ;; esac
A=firefly-$os-$cpu.tar.gz
sum() { if command -v sha256sum >/dev/null; then sha256sum "$1"; else shasum -a 256 "$1"; fi; }

# a releases page: publish <version> <what the program prints>
publish() {
  local d=$T/www/download/v$1 p=$T/pkg/firefly-v$1
  mkdir -p "$d" "$p/bin" "$p/lib" "$T/www/latest/download"
  if [ $os = windows ]; then # a script is no program there
    printf 'if args().len() > 0 && args()[0] == "upgrade" { exit(0) }\nprint("firefly %s")\n' "$2" > "$T/fake.ffx"
    "$FF" build "$T/fake.ffx" -o "$p/bin/firefly" >/dev/null || echo "FAIL build of the pretended release"
  else
    printf '#!/bin/sh\n[ "$1" = upgrade ] && exit 0\necho "firefly %s"\n' "$2" > "$p/bin/firefly"; chmod +x "$p/bin/firefly"
  fi
  echo "// new library" > "$p/lib/core.ffx"
  tar -czf "$d/$A" -C "$T/pkg" "firefly-v$1"
  (cd "$d" && sum "$A" > "$A.sha256")
  echo "$1" > "$T/www/latest/download/version.txt"
}
files() { ls "$T/home/bin" | grep -cv "\.old$"; }   # Windows keeps the program that was running as .old
fresh() { rm -rf "$T/home"; mkdir -p "$T/home/bin" "$T/home/lib"; cp "$FF$EXE" "$T/home/bin/firefly$EXE"; echo old > "$T/home/lib/core.ffx"; }
mkdir -p "$T/www"
python3 -u -m http.server 0 --bind 127.0.0.1 --directory "$T/www" > "$T/srv.log" 2>&1 & SRV=$!
for _ in $(seq 50); do PORT=$(sed -n 's/.*port \([0-9]*\).*/\1/p' "$T/srv.log" | head -1); [ -n "$PORT" ] && break; sleep 0.1; done
export FIREFLY_UPGRADE_URL=http://127.0.0.1:$PORT
F=$T/home/bin/firefly
ver=$("$FF" --version | cut -d' ' -f2)
cd "$T"

fresh
check "no release yet" 1 "no release has been published" "$F" upgrade
publish 0.0.1 0.0.1
check "an older release is not installed" 0 "Firefly $ver is the newest version" "$F" upgrade
publish 99.0.0 99.0.0
check "--check only reports" 0 "Firefly 99.0.0 is available" "$F" upgrade --check
check "still the old version" 0 "firefly $ver" "$F" --version
check "upgrade" 0 "Updated Firefly from $ver to 99.0.0" "$F" upgrade
check "the new version runs" 0 "firefly 99.0.0" "$F" --version
check "the library was updated" 0 "// new library" cat "$T/home/lib/core.ffx"
check "nothing left behind" 0 "firefly" ls "$T/home/bin"; [ "$(files)" = 1 ] || { echo "FAIL extra files: $(ls "$T/home/bin")"; fails=1; }

fresh
echo "$(printf '0%.0s' $(seq 64))  $A" > "$T/www/download/v99.0.0/$A.sha256"
check "wrong checksum" 1 "does not match its checksum" "$F" upgrade
rm "$T/www/download/v99.0.0/$A.sha256"
check "no download for this system" 1 "has no ready-to-run download for this system" "$F" upgrade
publish 99.0.1 "something else"
check "a program that does not start" 1 "does not start on this system" "$F" upgrade
check "the old version still runs" 0 "firefly $ver" "$F" --version
[ "$(files)" = 1 ] || { echo "FAIL extra files: $(ls "$T/home/bin")"; fails=1; }
FIREFLY_UPGRADE_URL=http://127.0.0.1:1 check "no connection" 1 "cannot check for a new version: cannot connect" "$F" upgrade

# code: only with a path, or as a hint inside a project
publish 0.0.1 0.0.1
mkdir -p "$T/proj/src"; printf '[package]\nname = "p"\nversion = "0.1.0"\n' > "$T/proj/firefly.toml"
printf 'class A { A() {} }\nA a = new A()\n' > "$T/proj/src/main.ffx"; cp "$T/proj/src/main.ffx" "$T/before"
cd "$T/proj"
check "old code in the project is reported" 0 'Run `firefly upgrade .` to convert it.' "$F" upgrade
check "and not changed" 0 "" cmp "$T/before" src/main.ffx
check "--check fails for old code" 1 "src/main.ffx" "$F" upgrade --check
check "with a path the code is converted" 0 "upgraded ./src/main.ffx" "$F" upgrade .
check "converted" 0 "A a = A()" cat src/main.ffx
check "a path that is not there" 1 "no such file or folder" "$F" upgrade nope
[ $fails = 0 ] && echo "upgrade: all passed" || { echo "upgrade: FAILED"; exit 1; }
