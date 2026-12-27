#!/usr/bin/env bash
# The compiler parts in selfhost/ must compile with the newest *published* Firefly, not only with this one: a compiler
# that needs itself to be built can't be built at all. So a new feature of the language may be used in there
# one release after it came. Usage: tests/last_release.sh [FIREFLY]; without one, the release is downloaded.
cd "$(dirname "$0")/.." || exit 1
last=$1
if [ -z "$last" ]; then
  work=$(mktemp -d); trap 'rm -rf "$work"' EXIT
  case "$(uname -s)-$(uname -m)" in
    Linux-x86_64) n=linux-x64 ;; Linux-aarch64) n=linux-arm64 ;; Darwin-arm64) n=macos-arm64 ;; Darwin-x86_64) n=macos-x64 ;;
    *) echo "no download for this system"; exit 1 ;;
  esac
  curl -fsSL --retry 3 -o "$work/f.tar.gz" "https://github.com/backsourced/firefly/releases/latest/download/firefly-$n.tar.gz" && tar -xzf "$work/f.tar.gz" -C "$work" || exit 1
  last=$(find "$work" -name firefly -type f | head -1)
fi
echo "with $("$last" --version)"
bad=0
for f in selfhost/*.ffx tests/bridge/tiny.ffx; do
  if out=$("$last" check "$f" 2>&1); then echo "ok   $f"; else echo "FAIL $f"; echo "$out" | head -20; bad=1; fi
done
# and it does the same there
new=target/release/firefly
for step in tokens syntax; do
  if [ "$("$last" run selfhost/main.ffx $step selfhost/parser.ffx)" = "$($new emit-$step selfhost/parser.ffx)" ]; then echo "ok   $step"; else echo "FAIL $step"; bad=1; fi
done
exit $bad
