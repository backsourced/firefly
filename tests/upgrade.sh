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
  sign "$1"
}
# release.txt for that version, signed with a key ("mine", unless another is named), as the newest one
sign() { # version, key
  local d=$T/www/download/v$1
  { echo "firefly $1"; echo "commit 0123456789012345678901234567890123456789"; (cd "$d" && sum "$A" | sed 's/ \*/  /'); } > "$d/release.txt"
  FIREFLY_PUBLISH_KEY=$T/${2:-mine}.key "$FF" __sign-release "$d/release.txt" > "$T/${2:-mine}.pub"
  cp "$d"/release.txt* "$T/www/latest/download/"
}
files() { ls "$T/home/bin" | grep -cv "\.old$"; }   # Windows keeps the program that was running as .old
fresh() { rm -rf "$T/home"; mkdir -p "$T/home/bin" "$T/home/lib"; cp "$FF$EXE" "$T/home/bin/firefly$EXE"; echo old > "$T/home/lib/core.ffx"; }
mkdir -p "$T/www"
python3 tests/serve.py 0 "$T/www" > "$T/srv.log" 2>&1 & SRV=$!
for _ in $(seq 200); do PORT=$(sed -n 's/.*port \([0-9]*\).*/\1/p' "$T/srv.log" | head -1); [ -n "$PORT" ] && break; sleep 0.1; done
export FIREFLY_UPGRADE_URL=http://127.0.0.1:$PORT
F=$T/home/bin/firefly
FIREFLY_PUBLISH_KEY=$T/mine.key "$FF" __sign-release "$T/srv.log" > "$T/mine.pub"
export FIREFLY_UPGRADE_KEY=$(cat "$T/mine.pub")
L=$T/www/latest/download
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
# whoever has taken over the releases page can change all of it, but has not the key
D=$T/www/download/v99.0.0
same() { check "$1: nothing changed" 0 "firefly $ver" "$F" --version; [ "$(cat "$T/home/lib/core.ffx")" = old ] && [ "$(files)" = 1 ] || { echo "FAIL $1 left something behind"; fails=1; }; }
cp "$D/$A" "$T/good"
echo x >> "$D/$A"; (cd "$D" && sum "$A" > "$A.sha256")
check "a changed file" 1 "is not the file that was released" "$F" upgrade; same "a changed file"
sign 99.0.0 thief
check "signed by somebody else" 1 "it is signed with a key that is not Firefly's" "$F" upgrade; same "signed by somebody else"
check "also with --check" 1 "can't be trusted" "$F" upgrade --check
python3 - "$L/release.txt.minisig" "$(cat "$T/mine.pub")" <<'E'
import base64, sys
lines = open(sys.argv[1]).read().split("\n")
theirs = base64.b64decode(lines[1])
lines[1] = base64.b64encode(theirs[:2] + base64.b64decode(sys.argv[2])[2:10] + theirs[10:]).decode()
open(sys.argv[1], "w", newline="\n").write("\n".join(lines))
E
check "with the number of the right key" 1 "it was changed after it was signed" "$F" upgrade; same "with the number of the right key"
cp "$T/good" "$D/$A"; sign 99.0.0; sed -i.bak 's/firefly 99.0.0/firefly 99.0.7/' "$L/release.txt"
check "another version written in" 1 "it was changed after it was signed" "$F" upgrade
rm "$L/release.txt.minisig"
check "without its signature" 1 "its signature is missing" "$F" upgrade
echo hello > "$L/release.txt.minisig"
check "something that is no signature" 1 "its signature is damaged" "$F" upgrade; same "something that is no signature"
rm "$L/release.txt"
check "as before 1.3, without any signature" 1 "is not signed" "$F" upgrade; same "as before 1.3"
publish 0.0.2 0.0.2; echo 99.0.0 > "$L/version.txt"
check "an old release offered as a new one" 0 "is the newest version" "$F" upgrade; same "an old release"
FIREFLY_UPGRADE_KEY= check "a page with a key of its own needs that key" 1 "Nothing was changed" "$F" upgrade
publish 99.0.0 99.0.0; printf 'firefly 99.0.0\ncommit 0\n' > "$D/release.txt"
FIREFLY_PUBLISH_KEY=$T/mine.key "$FF" __sign-release "$D/release.txt" > /dev/null; cp "$D"/release.txt* "$L/"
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
