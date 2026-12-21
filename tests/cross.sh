#!/bin/bash
# Usage: tests/cross.sh [targets...]   (after `cargo build --release`; needs zig, see docs)
# Cross-compiles every tests/programs/*.firefly (and, where runnable, examples/) for
# each target (default: linux-x64-static linux-arm64 windows-x64 macos-x64 macos-arm64) and
#   - checks the executable format and architecture with `file`;
#   - runs it where possible and compares stdout byte for byte with the .expected file:
#       linux-x64   directly
# (every run is repeated with FIREFLY_GC_THRESHOLD=4096 to stress the collector; NO_GC_RUN=1 skips that)
#       linux-arm64 under qemu-aarch64 / qemu-aarch64-static, if installed
#       windows-x64 under wine, if installed (TMPDIR is unset: wine 9.0 crashes on it)
#       macos-*     never (no macOS here): format check only.
# Programs that use features the cross targets lack (threads, networking, SQLite, GUI) must
# fail with the compiler's "cannot be built for <target>" error and are reported as skipped.
cd "$(dirname "$0")/.." || exit 1
FIREFLY=./target/release/firefly
TARGETS=("$@")
[ ${#TARGETS[@]} = 0 ] && TARGETS=(linux-x64-static linux-arm64 windows-x64 macos-x64 macos-arm64)
OUT=$(mktemp -d)
QEMU=$(command -v qemu-aarch64 || command -v qemu-aarch64-static)
WINE=$(command -v wine || command -v wine64)
fail=0
declare -A built ran skipped
runner() { # target -> command prefix, or "none"
  case $1 in
    linux-x64*) [ "$(uname -m)" = x86_64 ] && echo "" || echo none ;;
    linux-arm64) [ "$(uname -m)" = aarch64 ] && echo "" || { [ -n "$QEMU" ] && echo "$QEMU" || echo none; } ;;
    windows-x64) [ -n "$WINE" ] && echo "env -u TMPDIR WINEDEBUG=-all $WINE" || echo none ;;
    *) echo none ;;
  esac
}
fmt() { # target -> expected `file` pattern
  case $1 in
    linux-x64*) echo "ELF 64-bit.*x86-64.*statically linked" ;;
    linux-arm64) echo "ELF 64-bit.*aarch64.*statically linked" ;;
    windows-x64) echo "PE32\+ executable \(console\) x86-64" ;;
    windows-arm64) echo "PE32\+ executable \(console\) Aarch64" ;;
    macos-x64) echo "Mach-O 64-bit x86_64 executable" ;;
    macos-arm64) echo "Mach-O 64-bit arm64 executable" ;;
  esac
}
for t in "${TARGETS[@]}"; do
  R=$(runner $t); P=$(fmt $t)
  built[$t]=0; ran[$t]=0; skipped[$t]=0
  [ "$R" = none ] && echo "== $t: build + format check only (no way to run it here)" || echo "== $t: build + run${R:+ via ${R##* }}"
  progs=(tests/programs/*.firefly)
  [ "$R" != none ] && progs+=(examples/*.firefly)
  for f in "${progs[@]}"; do
    b=$(basename $f .firefly); exp=${f%.firefly}.expected; merge=
    if [[ $f == examples/* ]]; then
      grep -q "^// no-autorun" $f && continue
      b=ex_$b; exp=$OUT/$b.ref; merge=1
      [ -f $exp ] || timeout 60 $FIREFLY run $f >$exp 2>&1 </dev/null || { rm -f $exp; continue; }
    fi
    exe=$OUT/$t-$b; [[ $t == windows* ]] && exe=$exe.exe
    # programs that call POSIX-only C functions (setenv, gmtime_r, ...) cannot link on Windows
    if [[ $t == windows* ]] && grep -q "^// posix-only" $f; then
      echo "skip $t $b: calls POSIX-only C functions"; skipped[$t]=$((skipped[$t]+1)); continue
    fi
    if ! $FIREFLY build --target $t $f -o $exe >$OUT/$t-$b.build 2>&1; then
      if grep -q "cannot be built for" $OUT/$t-$b.build; then
        echo "skip $t $b: $(sed -n 's/.*cannot be built for [a-z0-9-]*: //p' $OUT/$t-$b.build | head -1 | cut -c1-110)"
        skipped[$t]=$((skipped[$t]+1)); continue
      fi
      echo "BUILD FAIL $t $b"; head -20 $OUT/$t-$b.build; fail=1; continue
    fi
    if ! file -b $exe | grep -Eq "$P"; then echo "FORMAT FAIL $t $b: $(file -b $exe)"; fail=1; continue; fi
    built[$t]=$((built[$t]+1))
    [ "$R" = none ] && { echo "ok   $t $b (built, $(file -b $exe | cut -d, -f1-2))"; continue; }
    timeout 300 $R $exe >$OUT/$t-$b.out 2>$OUT/$t-$b.err </dev/null
    [ -n "$merge" ] && cat $OUT/$t-$b.err >>$OUT/$t-$b.out
    r1=ok; cmp -s $OUT/$t-$b.out $exp || r1=FAIL
    r2=ok
    if [ -z "$NO_GC_RUN" ]; then
      FIREFLY_GC_THRESHOLD=4096 timeout 300 $R $exe >$OUT/$t-$b.gc 2>$OUT/$t-$b.gcerr </dev/null
      [ -n "$merge" ] && cat $OUT/$t-$b.gcerr >>$OUT/$t-$b.gc
      cmp -s $OUT/$t-$b.gc $exp || r2=FAIL
    fi
    if [ $r1 = ok ] && [ $r2 = ok ]; then echo "ok   $t $b (ran)"; ran[$t]=$((ran[$t]+1)); else
      echo "FAIL $t $b (normal: $r1, gc-threshold=4096: $r2)"
      diff $OUT/$t-$b.out $exp | head -10; head -5 $OUT/$t-$b.err; fail=1
    fi
  done
done
echo
for t in "${TARGETS[@]}"; do echo "$t: built ${built[$t]}, ran+matched ${ran[$t]}, skipped (unsupported features) ${skipped[$t]}"; done
rm -rf $OUT
[ $fail = 0 ] && echo "ALL OK" || echo "FAILURES"
exit $fail
