#!/usr/bin/env bash
# packaging/sign.sh with a pretended GitHub: it signs and publishes a good draft, and nothing else.
# And packaging/automatic.sh, which gives GitHub the key for that.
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
if [ "$1 $2 $4 $5 $6 $7" = "secret set --env release --repo me/x" ]; then echo "set $3" >> "$GH/log"; cat > "$GH/$3"; exit; fi
if [ "$1 $2 $4 $5 $6 $7" = "secret delete --env release --repo me/x" ]; then rm "$GH/$3"; exit; fi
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
  "GET repos/me/x") jq -n --argjson a "$(cat "$GH/admin")" '{permissions: {admin: $a}}' | say ;;
  "PUT environments/release") cat > "$GH/environment" ;;
  "GET environments/release/deployment-branch-policies") jq -R -n '{branch_policies: [inputs | {name: .}]}' < "$GH/branches" | say ;;
  "POST environments/release/deployment-branch-policies") echo main > "$GH/branches" ;;
  "PATCH releases/7") touch "$GH/published"; echo '{"html_url": "https://example.com/v9.9.9", "immutable": true}' | say ;;
  *) echo "the pretended GitHub does not know: $method $url" >&2; exit 1 ;;
esac
E2
chmod +x "$T/bin/gh"
C=0123456789012345678901234567890123456789
for k in mine other; do # (minisign 2 makes another kind of key without -E, which older ones don't know)
  minisign -G -E -W -p "$T/$k.pub" -s "$T/$k.key" > /dev/null 2>&1 || minisign -G -W -p "$T/$k.pub" -s "$T/$k.key" > /dev/null || exit 1
done
minisign -G -E -p "$T/locked.pub" -s "$T/locked.key" > /dev/null 2>&1 <<< $'secret 1\nsecret 1' || minisign -G -p "$T/locked.pub" -s "$T/locked.key" > /dev/null 2>&1 <<< $'secret 1\nsecret 1' || exit 1
list() { (cd "$GH/files" && { echo "firefly 9.9.9"; echo "commit $C"; sum *.tar.gz *.tar.xz *.zip *.vsix; } > release.txt); }
fresh() {
  export GH=$T/github; rm -rf "$GH"; mkdir -p "$GH/files"
  for f in linux-x64.tar.gz linux-arm64.tar.gz macos-arm64.tar.gz macos-x64.tar.gz windows-x64.tar.gz windows-x64.zip source.tar.xz; do
    echo "$f" > "$GH/files/firefly-$f"; (cd "$GH/files" && sum "firefly-$f" > "firefly-$f.sha256")
  done
  echo vsix > "$GH/files/firefly-lang-9.9.9.vsix"; echo 9.9.9 > "$GH/files/version.txt"; list
  echo "[{\"id\": 7, \"tag_name\": \"v9.9.9\", \"draft\": true, \"target_commitish\": \"$C\"}, {\"id\": 6, \"tag_name\": \"v1.2.0\", \"draft\": false, \"target_commitish\": \"main\"}]" > "$GH/releases"
  echo "github-actions[bot]" > "$GH/by"; echo behind > "$GH/status"
  echo true > "$GH/admin"; : > "$GH/branches"
  { echo "# keys"; tail -1 "$T/other.pub"; tail -1 "$T/mine.pub"; tail -1 "$T/locked.pub"; } > "$GH/keys"
}
run() { echo "${answer:-yes}" | PATH="$T/bin:$PATH" FIREFLY_REPO=me/x FIREFLY_SIGN_KEY=${key:-$T/mine.key} bash "$SIGN" "${1:-9.9.9}" ${more:-} > "$T/out" 2>&1; }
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

# as the release workflow does it: nobody to ask, and the password from a secret
export key=$T/locked.key more=--yes answer=no FIREFLY_SIGN_PASSWORD="secret 1"
if run && [ -e "$GH/published" ] && minisign -V -q -P "$(tail -1 "$T/locked.pub")" -m "$GH/files/release.txt"; then echo "ok   it signs without asking"; else echo "FAIL without asking"; cat "$T/out"; fails=1; fi
fresh
FIREFLY_SIGN_PASSWORD=wrong; refuses "a wrong password" "it could not be signed"
FIREFLY_SIGN_PASSWORD=; refuses "no password" "it could not be signed"
FIREFLY_SIGN_PASSWORD="secret 1"
echo x >> "$GH/files/firefly-linux-x64.tar.gz"; refuses "a changed file, without asking" "are not the ones in release.txt"
more=--no; refuses "an unknown option" "usage:"
unset FIREFLY_SIGN_PASSWORD more answer

auto() { PATH="$T/bin:$PATH" FIREFLY_REPO=me/x FIREFLY_SIGN_KEY=$key bash "$PWD/packaging/automatic.sh" "$@" > "$T/out" 2>&1 <<< "$password"; }
keeps() { # name, text
  if auto || [ -e "$GH/FIREFLY_SIGN_KEY" ] || [ -e "$GH/FIREFLY_SIGN_PASSWORD" ] || ! grep -qF -- "$2" "$T/out"; then echo "FAIL $1, looked for: $2"; cat "$T/out"; fails=1; else echo "ok   $1"; fi
  fresh
}
password="secret 1"; cp "$GH/keys" "$GH/oldkeys"
if auto && cmp -s "$GH/FIREFLY_SIGN_KEY" "$key" && [ "$(cat "$GH/FIREFLY_SIGN_PASSWORD")" = "secret 1" ] && [ "$(cat "$GH/branches")" = main ] &&
   jq -e .deployment_branch_policy.custom_branch_policies "$GH/environment" > /dev/null &&
   [ "$(grep -nE '^(POST|set) ' "$GH/log" | cut -d: -f2 | head -1)" = "POST environments/release/deployment-branch-policies" ] && ! grep -qF "secret 1" "$T/out"; then echo "ok   GitHub gets the key, for main only"; else echo "FAIL automatic.sh"; cat "$T/out"; fails=1; fi
auto && echo "ok   a second time" || { echo "FAIL a second time"; cat "$T/out"; fails=1; }
auto --off && [ ! -e "$GH/FIREFLY_SIGN_KEY" ] && [ ! -e "$GH/FIREFLY_SIGN_PASSWORD" ] && echo "ok   and takes it away again" || { echo "FAIL --off"; cat "$T/out"; fails=1; }
fresh
password=wrong; keeps "GitHub gets no key with a wrong password" "is the password right"
password=; keeps "nor without one" "a password is needed"; password="secret 1"
cp "$GH/keys" "$GH/oldkeys"; echo "*" > "$GH/branches"; keeps "nor when other branches can use it" "for main only"
tail -1 "$T/mine.pub" > "$GH/oldkeys"; keeps "nor one that the last release does not know" "none of those"
echo false > "$GH/admin"; keeps "nor from a stranger" "only an owner"
[ $fails = 0 ] && echo "release: all passed" || { echo "release: FAILED"; exit 1; }
