#!/usr/bin/env bash
# packaging/sign.sh with a pretended GitHub: it signs and publishes a good draft, and nothing else.
# Needs minisign and jq (Linux and macOS). Usage: tests/release.sh
set -u
cd "$(dirname "$0")/.." || exit 1
FF=$PWD/target/release/firefly
SIGN=$PWD/packaging/sign.sh
T=$(mktemp -d); trap 'rm -rf "$T"' EXIT
fails=0
sum() { if command -v sha256sum >/dev/null; then sha256sum "$@"; else shasum -a 256 "$@"; fi; }
mkdir "$T/bin"
# the few questions that sign.sh asks; the answers are files in $GH
cat > "$T/bin/gh" <<'E2'
#!/usr/bin/env bash
if [ "$1 $2" = "release upload" ]; then cp "$4" "$GH/files/"; exit; fi
shift; method=GET; jq=; args=()
while [ $# -gt 0 ]; do case $1 in -X) method=$2; shift ;; -H | -F | -f) shift ;; --jq) jq=$2; shift ;; *) args+=("$1") ;; esac; shift; done
url=${args[0]#repos/me/x/}
echo "$method $url" >> "$GH/log"
say() { if [ -n "$jq" ]; then jq -r "$jq"; else cat; fi; }
case "$method $url" in
  "GET releases?per_page=100") say < "$GH/releases" ;;
  "GET releases/7/assets?per_page=100")
    (cd "$GH/files" && ls) | jq -R -n --arg by "$(cat "$GH/by")" '[inputs | {id: ., name: ., uploader: {login: $by}}]' | say ;;
  "GET releases/assets/"*) cat "$GH/files/${url##*/}" ;;
  "DELETE releases/assets/"*) rm "$GH/files/${url##*/}" ;;
  "GET compare/main..."*) jq -n --arg s "$(cat "$GH/status")" '{status: $s}' | say ;;
  "GET compare/v1.2.0..."*) echo '{"commits": [{"sha": "0123456789ab", "commit": {"author": {"date": "2026-12-25T00:00:00Z", "name": "me"}, "message": "The change\n\nmore"}, "author": null}]}' | say ;;
  "GET releases/latest") echo '{"tag_name": "v1.2.0"}' | say ;;
  "GET contents/src/release-keys.txt?ref=v1.2.0") [ -f "$GH/oldkeys" ] && cat "$GH/oldkeys" || { echo '{"message": "Not Found"}'; exit 1; } ;;
  "GET contents/src/release-keys.txt?ref="*) cat "$GH/keys" ;;
  "GET git/ref/tags/"*) [ -f "$GH/tag" ] || { echo "Not Found" >&2; exit 1; } ;;
  "PATCH releases/7") touch "$GH/published"; echo '{"html_url": "https://example.com/v9.9.9", "immutable": true}' | say ;;
  *) echo "the pretended GitHub does not know: $method $url" >&2; exit 1 ;;
esac
E2
chmod +x "$T/bin/gh"
C=0123456789012345678901234567890123456789
for k in mine other; do # (minisign 2 makes another kind of key without -E, which older ones don't know)
  minisign -G -E -W -p "$T/$k.pub" -s "$T/$k.key" > /dev/null 2>&1 || minisign -G -W -p "$T/$k.pub" -s "$T/$k.key" > /dev/null || exit 1
done
list() { (cd "$GH/files" && { echo "firefly 9.9.9"; echo "commit $C"; sum *.tar.gz *.zip *.vsix; } > release.txt); }
fresh() {
  export GH=$T/github; rm -rf "$GH"; mkdir -p "$GH/files"
  for f in linux-x64.tar.gz linux-arm64.tar.gz macos-arm64.tar.gz macos-x64.tar.gz windows-x64.tar.gz windows-x64.zip; do
    echo "$f" > "$GH/files/firefly-$f"; (cd "$GH/files" && sum "firefly-$f" > "firefly-$f.sha256")
  done
  echo vsix > "$GH/files/firefly-lang-9.9.9.vsix"; echo 9.9.9 > "$GH/files/version.txt"; list
  echo "[{\"id\": 7, \"tag_name\": \"v9.9.9\", \"draft\": true, \"target_commitish\": \"$C\"}, {\"id\": 6, \"tag_name\": \"v1.2.0\", \"draft\": false, \"target_commitish\": \"main\"}]" > "$GH/releases"
  echo "github-actions[bot]" > "$GH/by"; echo behind > "$GH/status"
  { echo "# keys"; tail -1 "$T/other.pub"; tail -1 "$T/mine.pub"; } > "$GH/keys"
}
run() { echo "${answer:-yes}" | PATH="$T/bin:$PATH" FIREFLY_REPO=me/x FIREFLY_SIGN_KEY=${key:-$T/mine.key} bash "$SIGN" "${1:-9.9.9}" > "$T/out" 2>&1; }
refuses() { # name, text; the pretended GitHub was changed before
  if run "${3:-}"; then echo "FAIL $1: it was published"; fails=1
  elif [ -e "$GH/published" ] || ! grep -qF -- "$2" "$T/out"; then echo "FAIL $1, looked for: $2"; cat "$T/out"; fails=1
  else echo "ok   $1"; fi
  fresh
}
fresh
if run && [ -e "$GH/published" ] && grep -q "locked its files" "$T/out" && grep -q "01234567  2026-12-25  me  The change" "$T/out"; then echo "ok   a good draft is signed and published"; else echo "FAIL a good draft"; cat "$T/out"; fails=1; fi
minisign -V -q -P "$(tail -1 "$T/mine.pub")" -m "$GH/files/release.txt" && echo "ok   minisign accepts it" || { echo "FAIL minisign"; fails=1; }
# and so does firefly upgrade
mkdir -p "$T/www/latest/download"; cp "$GH"/files/release.txt* "$T/www/latest/download/"
python3 tests/serve.py 0 "$T/www" > "$T/srv.log" 2>&1 & SRV=$!
for _ in $(seq 100); do PORT=$(sed -n 's/.*port \([0-9]*\).*/\1/p' "$T/srv.log" | head -1); [ -n "$PORT" ] && break; sleep 0.1; done
out=$(cd "$T" && FIREFLY_UPGRADE_URL=http://127.0.0.1:$PORT FIREFLY_UPGRADE_KEY=$(tail -1 "$T/mine.pub") "$FF" upgrade --check 2>&1)
kill $SRV; grep -q "Firefly 9.9.9 is available" <<< "$out" && echo "ok   firefly upgrade accepts it" || { echo "FAIL firefly upgrade: $out"; fails=1; }
fresh; echo x > "$GH/files/release.txt.minisig"; run && minisign -V -q -P "$(tail -1 "$T/mine.pub")" -m "$GH/files/release.txt" && echo "ok   a signature of an earlier try is replaced" || { echo "FAIL an earlier try"; cat "$T/out"; fails=1; }
fresh
answer=no refuses "without a yes" "you did not say yes"
answer=y refuses "yes is the whole word" "you did not say yes"
echo "[]" > "$GH/releases"; refuses "no draft" "there is no draft of 9.9.9"
sed -i.bak 's/"draft": true/"draft": false/' "$GH/releases"; refuses "already published" "already published"
sed -i.bak 's/v1.2.0/v9.9.9/' "$GH/releases"; refuses "two of them" "more than one release"
echo mallory > "$GH/by"; refuses "files uploaded by a person" "uploaded by 'mallory'"
echo x >> "$GH/files/firefly-linux-x64.tar.gz"; refuses "a changed file" "are not the ones in release.txt"
echo x > "$GH/files/more.zip"; refuses "a file too many" "are not the ones in release.txt"
rm "$GH/files/firefly-macos-x64.tar.gz"; list; refuses "a system is missing" "firefly-macos-x64.tar.gz is missing"
echo "$(printf '0%.0s' $(seq 64))  x" > "$GH/files/firefly-linux-x64.tar.gz.sha256"; refuses "another checksum for the installer" "does not fit its file"
echo 9.9.8 > "$GH/files/version.txt"; refuses "another version.txt" "version.txt says something else"
sed -i.bak 's/firefly 9.9.9/firefly 9.9.8/' "$GH/files/release.txt"; rm "$GH/files/release.txt.bak"; refuses "another version" "release.txt is not about 9.9.9"
sed -i.bak "s/$C/main/" "$GH/releases"; refuses "another commit" "the draft is for commit main"
echo diverged > "$GH/status"; refuses "a commit that is not on main" "is not part of the branch main"
touch "$GH/tag"; refuses "a tag that is there already" "there is already a tag"
key=$T/other.key; echo "$(tail -1 "$T/mine.pub")" > "$GH/keys"; refuses "a key that Firefly does not know" "your key is none of those"; key=
tail -1 "$T/other.pub" > "$GH/oldkeys"; refuses "a key that the last release does not know" "of v1.2.0, so"
key=$T/none; refuses "no key" "there is no key at"; key=
refuses "no version" "is not a version" "../x"
[ $fails = 0 ] && echo "release: all passed" || { echo "release: FAILED"; exit 1; }
