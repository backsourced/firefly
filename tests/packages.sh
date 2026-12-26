#!/usr/bin/env bash
# Packages from start to finish with a package list and repositories on this disk: publishing,
# choosing versions, firefly.lock, clashes, a tampered package, known holes. Usage: tests/packages.sh
cd "$(dirname "$0")/.." || exit 1
FF="$PWD/target/release/firefly"; [ -f "$FF.exe" ] && FF="$FF.exe"
work=$(mktemp -d); trap 'rm -rf "$work"' EXIT
command -v cygpath > /dev/null && work=$(cygpath -m "$work")
export FIREFLY_HOME="$work/home" FIREFLY_REGISTRY="$work/list.git#packages"
export GIT_CONFIG_GLOBAL="$work/gitconfig" GIT_CONFIG_NOSYSTEM=1
git config --global user.name t; git config --global user.email t@example.com
git config --global init.defaultBranch main; git config --global core.autocrlf true; git config --global core.safecrlf false
bad=0
ok() { echo "ok    $1"; }
no() { echo "FAIL  $1"; [ -f "$work/out" ] && sed 's/^/      /' "$work/out" | head -20; bad=1; }
# run a command and look for a text in what it says; `yes` or `fails`: how it should end
want() { # name, yes|fails, text, command...
  local name=$1 end=$2 text=$3; shift 3
  "$@" > "$work/out" 2>&1; local st=$?
  [ $end = yes ] && end=0 || end=1
  [ $st = $end ] && grep -qF -- "$text" "$work/out" && ok "$name" || no "$name (exit $st, looked for: $text)"
}
manifest() { # name, version, dependency lines
  printf '[package]\nname = "%s"\nversion = "%s"\ndescription = "The %s package"\nlicense = "MIT"\n\n[dependencies]\n%s\n' "$1" "$2" "$1" "$3" > firefly.toml
}
# a package repository with a version; the function `<name>_version` says which one it is
release() { # name, version, dependency lines, extra code
  mkdir -p "$work/$1/src" && cd "$work/$1" || exit 1
  [ -d .git ] || { git init -q; git init -q --bare "$work/$1.git"; git remote add origin "$work/$1.git"; }
  manifest "$1" "$2" "$3"
  printf '%s\nstring %s_version() { return "%s %s" + %s }\n' "$(grep -o '^[a-z]* =' <<< "$3" | sed 's/ =//; s/^/import /')" "$1" "$1" "$2" "${4:-\"\"}" > src/lib.ffx
  git add -A; git commit -qm "$2"; git push -q -f origin HEAD:main; git tag "v$2"; git push -q origin "v$2"
}
# an empty list
git init -q --bare "$work/list.git"; git init -q "$work/l"; cd "$work/l"; git checkout -q -b packages; mkdir packages; touch packages/.keep; git add -A; git commit -qm start; git push -q "$work/list.git" packages

release deep 1.0.0 ''
want "publish --dry-run" yes '"checksum"' "$FF" publish --dry-run
want "publish" yes 'published deep 1.0.0' "$FF" publish --push
want "a version is published once" fails 'already published' "$FF" publish --push
for v in 1.1.0 1.2.0 2.0.0; do release deep $v ''; "$FF" publish --push > /dev/null 2>&1 || no "publish deep $v"; done
release left 1.0.0 'deep = "^1.0"' '" + " + deep.deep_version()'; "$FF" publish --push > /dev/null 2>&1 || no "publish left"
release right 0.3.1 'deep = ">=1.0, <1.2"' '" + " + deep.deep_version()'; "$FF" publish --push > /dev/null 2>&1 || no "publish right"
release far 1.0.0 'deep = "^2"' '" + " + deep.deep_version()'; "$FF" publish --push > /dev/null 2>&1 || no "publish far"
sed -i.bak 's/^license.*//' firefly.toml; rm -f firefly.toml.bak
want "uncommitted files are not published" fails 'not committed' "$FF" publish --push
git commit -qam "no license"; want "a license is needed" fails 'license' "$FF" publish --push

mkdir -p "$work/app/src/sub"; cd "$work/app"; manifest app 0.1.0 '# packages'
printf 'import left\nprint(left.left_version())\n' > src/main.ffx
want "add" yes 'added left ^1.0' "$FF" add left
want "the newest that fits" yes 'left 1.0.0 + deep 1.2.0' "$FF" run
grep -q '^deep = "1.2.0 .* sha256:' firefly.lock && ok "the lock file has everything" || no "the lock file has everything"
want "one version for all" yes 'added right ^0.3.1' "$FF" add right
want "an older one when another needs it" yes 'deep 1.1.0' "$FF" run
want "tree" yes '└─ deep 1.1.0' "$FF" tree
cp firefly.toml "$work/before.toml"
want "a clash is explained" fails 'far 1.0.0 needs deep ^2' "$FF" add far
cmp -s firefly.toml "$work/before.toml" && ok "a failed add changes nothing" || no "a failed add changes nothing"
want "a typo" fails "did you mean 'left'" "$FF" add leftt
want "an impossible version" fails 'there are: 1.0.0' "$FF" add left@^7
want "search" yes 'The deep package' "$FF" search deep
want "remove" yes 'removed right' "$FF" remove right
want "the lock file is kept as it is" yes 'deep 1.1.0' "$FF" run
want "outdated" yes 'deep 1.1.0: 2.0.0 is out (other packages' "$FF" outdated
want "update" yes 'deep 1.2.0 (was 1.1.0)' "$FF" update
# from nothing but the two files, without the list
rm -rf .firefly "$FIREFLY_HOME/cache"
FIREFLY_REGISTRY="$work/nothing" want "install from the lock file alone" yes '2 packages ready' "$FF" install --locked
rm -rf .firefly; FIREFLY_REGISTRY="$work/nothing" want "run fetches what is missing" yes 'deep 1.2.0' "$FF" run
sed -i.bak 's/left = .*/left = "^3"/' firefly.toml
want "--locked never changes the lock file" fails 'does not fit' "$FF" install --locked
mv firefly.toml.bak firefly.toml
# known holes
cd "$work/l"; git pull -q "$work/list.git" packages; mkdir -p advisories
echo '{"id": "FF-1", "package": "deep", "affected": [">=1.1, <1.2.1"], "fixed": "1.2.1", "severity": "high", "title": "Reads any file", "url": "https://example.com/1"}' > advisories/FF-1.json
git add -A; git commit -qm hole; git push -q "$work/list.git" HEAD:packages
cd "$work/app"
want "audit" fails 'deep 1.2.0: Reads any file [high] (FF-1; fixed in 1.2.1)' "$FF" audit
want "sbom" yes '"bomFormat":"CycloneDX"' "$FF" sbom
grep -q 'pkg:generic/deep@1.2.0' "$work/out" && grep -q 'pkg:cargo/rustls' "$work/out" && ok "sbom names the parts" || no "sbom names the parts"
cd "$work/deep"; git checkout -q v1.2.0; release deep 1.2.1 ''; "$FF" publish --push > "$work/out" 2>&1 || no "publish deep 1.2.1"
cd "$work/app"; want "update to the fixed version" yes 'deep 1.2.1 (was 1.2.0)' "$FF" update deep
want "audit is content" yes '0 known security holes' "$FF" audit
# taken back
cd "$work/l"; git pull -q "$work/list.git" packages; sed -i.bak 's/"version": "1.2.1",/"version": "1.2.1", "yanked": "broken on Mondays",/' packages/deep/1.2.1.json; rm packages/deep/*.bak; git add -A; git commit -qm yank; git push -q "$work/list.git" HEAD:packages
cd "$work/app"; want "a version taken back is noted" yes 'broken on Mondays' "$FF" audit
mkdir -p "$work/app2/src"; cd "$work/app2"; manifest app2 0.1.0 'deep = "^1.2"'; printf 'import deep\nprint(deep.deep_version())\n' > src/main.ffx
want "and not chosen any more" yes 'deep 1.2.0' "$FF" run
# ---- somebody else has the list in their hands
list() { git -C "$work/l" reset -q --hard && git -C "$work/l" pull -q "$work/list.git" packages 2> /dev/null; }
edit() { sed -i.bak "$1" "$2" && rm "$2.bak"; }
send() { git -C "$work/l" add -A; git -C "$work/l" commit -qm change; git -C "$work/l" push -q "$work/list.git" HEAD:packages; }
tamper() { list; edit "$1" "$work/l/packages/$2.json"; send; }
back() { list; git -C "$work/l" revert --no-edit HEAD > /dev/null; git -C "$work/l" push -q "$work/list.git" HEAD:packages; } # undo the last change
project() { rm -rf "$work/$1"; mkdir -p "$work/$1/src"; cd "$work/$1"; manifest "$1" 0.1.0 "$2"; printf 'import deep\nprint(deep.deep_version())\n' > src/main.ffx; }
none() { [ ! -e .firefly/deps/deep ] && ok "$1: nothing installed" || no "$1: nothing installed"; }
key() { grep -o 'ed25519:[A-Za-z0-9+/=]*' | head -1; }
mine=$("$FF" key | key)
grep -qF "deep.key = \"$mine\"" "$work/app/firefly.lock" && ok "firefly.lock remembers the key" || no "firefly.lock remembers the key"
[ "$(uname -s | cut -c1-5)" = MINGW ] || { [ "$(ls -l "$FIREFLY_HOME/keys/publish.key" | cut -c1-10)" = -rw------- ] && ok "only its owner can read the key" || no "only its owner can read the key"; }
rm -rf "$FIREFLY_HOME/cache" # (so that nothing comes from before)
tamper 's/"checksum": "......../"checksum": "00000000/' deep/1.2.0
project app3 'deep = "=1.2.0"'; want "a changed checksum" fails 'was changed after its author signed it' "$FF" run; none "a changed checksum"
want "check-list finds it" fails 'was changed after its author signed it' "$FF" check-list "$work/l" packages/deep/1.2.0.json
back; tamper 's/"dependencies": {}/"dependencies": {"left": "*"}/' deep/1.2.0
want "a dependency slipped in" fails 'was changed after its author signed it' "$FF" run; none "a dependency slipped in"
back; tamper '/"key"/d; /"signature"/d' deep/1.2.0
echo 'signed = true' > "$FIREFLY_HOME/config"
want "a list that has to be signed" fails 'is not signed by its author' "$FF" run; none "a list that has to be signed"
rm "$FIREFLY_HOME/config"
# the public list always has to be (git takes this one in its place)
git config --global "url.$work/list.git.insteadOf" https://github.com/backsourced/firefly
FIREFLY_REGISTRY= want "the public list" fails 'is not signed by its author' "$FF" run; none "the public list"
want "a list of one's own may do without" yes 'deep 1.2.0' "$FF" run
cp firefly.lock "$work/unsigned.lock"; grep -q 'deep.key' firefly.lock && no "and then has no key" || ok "and then has no key"
back; FIREFLY_REGISTRY= want "the public list, signed" yes 'deep' "$FF" update
# a thief's version: files, entry and checksum all fit together, only the key is another
project app4 'deep = "^1"'; want "a project with the right version" yes 'deep 1.2.0' "$FF" run; cp firefly.lock "$work/good.lock"
export FIREFLY_PUBLISH_KEY="$work/thief.key"
release deep 1.3.0 '' '" (stolen)"'
want "publish without the key" fails 'there is no key here' "$FF" publish --push
[ ! -e "$work/thief.key" ] && ok "and makes none" || no "and makes none"
"$FF" key new > /dev/null; want "publish with another key" fails 'was signed with another key' "$FF" publish --push
want "publish --lost-key" yes 'published deep 1.3.0' "$FF" publish --push --lost-key; grep -q "will be asked" "$work/out" && ok "with a warning" || no "with a warning"
unset FIREFLY_PUBLISH_KEY
list; want "check-list refuses it" fails 'was signed with another key' "$FF" check-list "$work/l" packages/deep/1.3.0.json
cd "$work/app4"
want "update to a stolen version" fails 'is signed with another key than 1.2.0' "$FF" update; grep -qF "$mine" "$work/out" && ok "shows both keys" || no "shows both keys"
cmp -s firefly.lock "$work/good.lock" && ok "firefly.lock is as before" || no "firefly.lock is as before"
want "the project still runs" yes 'deep 1.2.0' "$FF" run; ! grep -q stolen "$work/out" && ok "with the right version" || no "with the right version"
want "--accept-key wants one name" fails 'one package at a time' "$FF" update --accept-key
want "--accept-key" yes 'with a new key of its author' "$FF" update deep --accept-key
want "from then on it is the right one" yes 'deep 1.3.0 (stolen)' "$FF" run
cp "$work/good.lock" firefly.lock
back; tamper '/"key"/d; /"signature"/d' deep/1.2.0
sed -i.bak 's/^deep = .*1.2.0/deep = "1.1.0/' firefly.lock
want "an unsigned version after a signed one" fails 'is not signed, but 1.1.0, which this project uses, is' "$FF" update
cp "$work/good.lock" firefly.lock; back
# the same version with other files, by the author's own key
list; mv "$work/l/packages/deep/1.2.0.json" "$work/120.json"; send
cd "$work/deep"; git checkout -q v1.2.0; echo '// more' >> src/lib.ffx; git commit -qam again; git push -q -f origin HEAD:refs/heads/again; "$FF" publish --push > "$work/out" 2>&1 || no "publish 1.2.0 again"
cd "$work/app4"; want "a published version that changed" fails 'is not what it was when this project began to use it' "$FF" update
list; cp "$work/120.json" "$work/l/packages/deep/1.2.0.json"; send
# a new key, signed by the old one
"$FF" key new > "$work/out" 2>&1; new=$(key < "$work/out"); [ "$new" != "$mine" ] && [ -n "$new" ] && ok "key new" || no "key new"
release deep 1.4.0 ''; want "publish with the new key" yes 'published deep 1.4.0' "$FF" publish --push
list; want "check-list accepts it" yes 'ok    packages/deep/1.4.0.json' "$FF" check-list "$work/l" packages/deep/1.4.0.json
cd "$work/app4"; want "a new key that the old one signed" yes 'deep 1.4.0 (was 1.2.0), with a new key' "$FF" update
grep -qF "deep.key = \"$new\"" firefly.lock && ok "firefly.lock has the new key" || no "firefly.lock has the new key"
edit 's/^deep = .*/deep = "=1.1.0"/' firefly.toml; want "back to a version by the old key" yes 'deep 1.1.0 (was 1.4.0)' "$FF" install
tamper 's/"signature": "[^"]*" }/"signature": "'"$(head -c 64 /dev/zero | base64 | tr -d '\n')"'" }/' deep/1.4.0
cp "$work/good.lock" "$work/app4/firefly.lock"; cd "$work/app4"; edit 's/^deep = .*/deep = "^1"/' firefly.toml
want "a new key that the old one did not sign" fails 'did not agree to the new one' "$FF" update; back
# somebody who still has the old key
printf '%s\n' "$(grep -v '^#' "$FIREFLY_HOME/keys/publish.key" | sed -n 2p)" > "$work/old.key"
cd "$work/app4"; "$FF" update > /dev/null; release deep 1.5.0 '' '" (old key)"'
FIREFLY_PUBLISH_KEY="$work/old.key" "$FF" publish --push --lost-key > "$work/out" 2>&1 || no "publish with the old key"
cd "$work/app4"; want "the old key does not count any more" fails 'is signed with another key than 1.4.0' "$FF" update; back
# take a version back
cd "$work/deep"
want "yank" yes 'took back deep 1.4.0' "$FF" publish --yank 1.4.0 "eats files" --push
want "yank once" fails 'already taken back: eats files' "$FF" publish --yank 1.4.0 "again" --push
want "yank what is not there" fails 'was never published' "$FF" publish --yank 7.0.0 "x" --push
FIREFLY_PUBLISH_KEY="$work/thief.key" want "yank by somebody else" fails 'which is not here' "$FF" publish --yank 1.1.0 "x" --push
list; want "check-list accepts it" yes 'ok    packages/deep/1.4.0.json' "$FF" check-list "$work/l" packages/deep/1.4.0.json
want "a version by the old key can be taken back, too" yes 'took back deep 1.1.0' bash -c "cd '$work/deep' && '$FF' publish --yank 1.1.0 'old' --push"
list; want "and check-list accepts it" yes 'ok    packages/deep/1.1.0.json' "$FF" check-list "$work/l" packages/deep/1.1.0.json
edit 's/eats files/is fine/' "$work/l/packages/deep/1.4.0.json"; want "a reason that the author did not write" fails 'only its author can take it back' "$FF" check-list "$work/l" packages/deep/1.4.0.json
cd "$work/app4"; want "those who use it keep it" yes 'deep 1.4.0' "$FF" run
project app5 'deep = "^1"'; want "others don't get it" yes 'deep 1.2.0' "$FF" run
# damaged key files
echo "not a key" > "$work/bad.key"; FIREFLY_PUBLISH_KEY="$work/bad.key" want "a damaged key" fails 'is damaged; put your copy' "$FF" key
FIREFLY_PUBLISH_KEY="$work/no.key" want "no key yet" fails 'you have no key yet' "$FF" key
tamper 's/"checksum": "......../"checksum": "00000000/; /"key"/d; /"signature"/d' right/0.3.1
project app6 'right = "*"'; want "changed files are refused, signed or not" fails 'is not what was published' "$FF" run
[ ! -e .firefly/deps/right ] && ok "and not installed" || no "and not installed"
back
list; want "check-list accepts a good one" yes 'ok    packages/left/1.0.0.json' "$FF" check-list "$work/l" packages/left/1.0.0.json advisories/FF-1.json
# repositories and folders
cd "$work/app2"; manifest app2 0.1.0 "deep = \"git:$work/deep.git#v1.0.0\""
want "a tag of a repository" yes 'deep 1.0.0' "$FF" run
want "add a folder" yes 'added right ../right' "$FF" add right ../right
printf 'import deep\nimport right\nprint(deep.deep_version(), right.right_version())\n' > src/main.ffx
want "its needs are met by what the project has" yes 'deep 1.0.0 right 0.3.1 + deep 1.0.0' "$FF" run
sed -i.bak 's/^version.*/version = "0.1.0"\nfirefly = "99.0"/' firefly.toml
want "a project that needs a newer Firefly" fails 'needs Firefly 99.0' "$FF" run
# what a package can reach is said before it comes into the project
release loud 1.0.0 '' '"!"'
"$FF" publish --push > /dev/null 2>&1 || no "publish loud"
printf 'import std.process\nstring loud_version() throws {\n    unsafe { }\n    return "{env("X")}" + http_get("http://localhost/").body + run_program("ls").output\n}\n' > src/lib.ffx
sed -i.bak 's/1.0.0/1.1.0/' firefly.toml; rm firefly.toml.bak; git commit -qam 1.1.0; git push -q origin HEAD:main; "$FF" publish --push > "$work/out" 2>&1 || no "publish loud 1.1.0"
project app7 ''
want "add a package that reaches nothing" yes 'loud 1.0.0 reaches nothing outside the program' "$FF" add loud@=1.0.0
want "inspect" yes 'other programs: run_program (src/lib.ffx:4)' "$FF" inspect loud; cp "$work/out" "$work/inspect"
for t in 'loud 1.1.0, from' 'signed with ed25519:' 'the network: http_get (src/lib.ffx:4)' 'environment variables: env (src/lib.ffx:4)' 'which no limit stops: unsafe (src/lib.ffx:3)'; do grep -qF "$t" "$work/inspect" && ok "inspect: $t" || no "inspect: $t"; done
grep -q files "$work/inspect" && no "inspect: no files" || ok "inspect: no files"
grep -q '^loud = "=1.0.0"' firefly.toml && ok "inspect changes nothing" || no "inspect changes nothing"
want "inspect a repository" yes 'can reach' "$FF" inspect "git:$work/loud.git"
want "inspect a folder" yes 'can reach' "$FF" inspect "$work/loud"
edit 's/^loud = .*/loud = "*"/' firefly.toml
want "an update that reaches more" yes 'loud 1.1.0 can now also reach' "$FF" update
want "add says it" yes '  other programs: run_program' bash -c "cd '$work' && rm -rf app8 && mkdir -p app8/src && cd app8 && printf '[package]\nname = \"app8\"\n' > firefly.toml && '$FF' add loud"
# (`script` gives it a terminal, where it asks; the BSD one takes other options)
if script -qec true /dev/null > /dev/null 2>&1; then
  for a in n y; do
    project app9 ''
    printf "$a\n" | script -qec "'$FF' add loud" /dev/null > "$work/out" 2>&1
    grep -qF 'use it? [y/N]' "$work/out" && ok "asks ($a)" || no "asks ($a)"
    if [ $a = n ]; then grep -q '^loud' firefly.toml && no "no is no" || ok "no is no"; else grep -q '^loud' firefly.toml && ok "yes is yes" || no "yes is yes"; fi
  done
fi
exit $bad
