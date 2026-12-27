#!/usr/bin/env bash
# The end-to-end suites that run on every system (after `cargo build --release`), one after the
# other; lists what failed at the end. Usage: tests/suites.sh [suite...]
cd "$(dirname "$0")/.." || exit 1
all=(bootstrap tools packages upgrade setup no_cc c_backend bundle server fullstack ui wasm web_game window fuzz security sandbox parallel_stress)
[ $# -gt 0 ] && all=("$@")
failed=()
for s in "${all[@]}"; do
  echo "::group::$s"
  arg=; [ "$s" = parallel_stress ] && arg=3
  bash "tests/$s.sh" $arg; st=$?
  echo "::endgroup::"
  if [ $st = 0 ]; then echo "PASSED $s"; else echo "FAILED $s"; failed+=("$s"); fi
done
[ ${#failed[@]} = 0 ] && echo "all suites passed" || { echo "failed: ${failed[*]}"; exit 1; }
