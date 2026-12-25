#!/usr/bin/env bash
# `firefly setup` and `firefly uninstall`, and ./install.sh, in a home folder of their own.
set -u
cd "$(dirname "$0")/.."
FF=$PWD/${FIREFLY:-target/release/firefly}; SRC=$PWD
case "$(uname -s)" in MINGW*|MSYS*) echo "setup: tried by packages.yml on Windows"; exit 0 ;; Darwin) bashrc=.bash_profile ;; *) bashrc=.bashrc ;; esac
T=$(cd "$(mktemp -d)" && pwd -P); trap 'rm -rf "$T"' EXIT
fails=0; VER=$("$FF" --version | cut -d" " -f2)
ok() { if "${@:2}"; then echo "ok   $1"; else echo "FAIL $1"; fails=1; fi; }
has() { grep -qF -- "$2" <<<"$1" || { echo "$1"; return 1; }; }
export HOME="$T/my home" PATH=/usr/bin:/bin
unset XDG_CONFIG_HOME XDG_CACHE_HOME ZDOTDIR FIREFLY_HOME FIREFLY_CACHE FIREFLY_NO_PATH FIREFLY_ZIG
F="$HOME/.firefly/bin/firefly"
# a download, unpacked
mkdir -p "$T/dl/bin" "$T/dl/lib"; cp "$FF" "$T/dl/bin/firefly"; cp src/std/*.ffx "$T/dl/lib/"; cp install.sh "$T/dl/"
fresh() { rm -rf "$HOME"; mkdir -p "$HOME"; printf 'alias a=b' > "$HOME/$bashrc"; }

for sh in bash zsh fish dash; do
  case $sh in bash) rc=$bashrc ;; zsh) rc=.zshrc ;; fish) rc=.config/fish/conf.d/firefly.fish ;; *) rc=.profile ;; esac
  fresh
  out=$(SHELL=/bin/$sh "$T/dl/install.sh" 2>&1)
  ok "$sh: the installer says where" has "$out" "Added Firefly to your PATH in $HOME/$rc"
  out=$(SHELL=/bin/$sh "$T/dl/install.sh" 2>&1)
  ok "$sh: only one line after a second time" [ "$(grep -c 'added by Firefly' "$HOME/$rc")" = 1 ]
  if command -v $sh >/dev/null; then
    ok "$sh: a new terminal finds firefly" has "$($sh -c ". '$HOME/$rc'; command -v firefly")" "$F"
  fi
  out=$("$F" uninstall --yes 2>&1)
  ok "$sh: uninstall" has "$out" "Firefly is removed"
  ok "$sh: nothing is left" [ ! -e "$HOME/.firefly" ]
  ok "$sh: the other settings stay" [ "$(cat "$HOME/$bashrc")" = "alias a=b" ]
  ok "$sh: the line is gone" [ -z "$(grep -r 'Firefly' "$HOME")" ]
done

fresh; out=$(FIREFLY_NO_PATH=1 SHELL=/bin/bash "$T/dl/install.sh" 2>&1)
ok "FIREFLY_NO_PATH leaves the settings alone" [ "$(cat "$HOME/$bashrc")" = "alias a=b" ]
mkdir -p "$HOME/.firefly/projects" "$HOME/.cache/firefly/builds" "$HOME/.cache/other"
ok "uninstall asks first" has "$(echo n | "$F" uninstall)" "Nothing was removed"
ok "and then removes nothing" [ -x "$F" ]
"$F" uninstall --yes >/dev/null
ok "other files in the folder stay" [ -d "$HOME/.firefly/projects" -a ! -e "$HOME/.firefly/bin" ]
ok "the cache goes, and only that" [ -d "$HOME/.cache/other" -a ! -e "$HOME/.cache/firefly" ]
# a VS Code that only says what it was asked, and a releases page
mkdir -p "$T/tools" "$T/www/download/v$VER"; echo 1 > "$T/www/download/v$VER/version.txt"; echo "the extension" > "$T/www/download/v$VER/firefly-lang-$VER.vsix"
printf '#!/bin/sh\necho "$@" >> "%s/asked"\n[ "$1" = --install-extension ] && cat "$2" >> "%s/asked"; true\n' "$T" "$T" > "$T/tools/code"; chmod +x "$T/tools/code"
python3 "$SRC/tests/serve.py" 0 "$T/www" > "$T/srv.log" 2>&1 & SRV=$!
for _ in $(seq 200); do PORT=$(sed -n 's/.*port \([0-9]*\).*/\1/p' "$T/srv.log" | head -1); [ -n "$PORT" ] && break; sleep 0.1; done
export FIREFLY_UPGRADE_URL=http://127.0.0.1:$PORT
out=$(PATH="$T/tools:$PATH" "$FF" setup --vscode 2>&1)
ok "an extension that nobody signed is not installed" has "$out" "is not signed"; ok "not even shown to VS Code" [ "$(grep -c "the extension" "$T/asked" 2>/dev/null || true)" != 1 ]
D=$T/www/download/v$VER
{ echo "firefly $VER"; echo "commit 0"; echo "$( (sha256sum "$D"/*.vsix || shasum -a 256 "$D"/*.vsix) 2>/dev/null | cut -c1-64 | tr -d '\\')  firefly-lang-$VER.vsix"; } > "$D/release.txt"
export FIREFLY_UPGRADE_KEY=$(FIREFLY_PUBLISH_KEY=$T/release.key "$FF" __sign-release "$D/release.txt")
out=$(PATH="$T/tools:$PATH" "$FF" setup --vscode 2>&1)
ok "the extension for VS Code" has "$out" "Firefly is in VS Code now"; ok "is the one of this version" has "$(cat "$T/asked")" "the extension"
echo "something else" > "$D/firefly-lang-$VER.vsix"
out=$(PATH="$T/tools:$PATH" "$FF" setup --vscode 2>&1)
ok "a changed extension is refused" has "$out" "is not the file that was released"
unset FIREFLY_UPGRADE_URL FIREFLY_UPGRADE_KEY
kill $SRV
echo 'print(1)' > "$T/a.ffx"
out=$(FIREFLY_NO_DOWNLOAD=1 "$FF" build --target wasm "$T/a.ffx" -o "$T/a" 2>&1)
if ! { command -v zig || python3 -m ziglang version; } >/dev/null 2>&1; then ok "without zig and downloads, it says what to do" has "$out" "FIREFLY_ZIG"; fi
out=$("$FF" uninstall --yes 2>&1); ok "a Firefly from a source folder does not remove itself" has "$out" "was not put here by the installer"
ok "it is still there" [ -x "$FF" ]
[ $fails = 0 ] && echo "setup: all passed" || { echo "setup: FAILED"; exit 1; }
