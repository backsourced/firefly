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
rm -rf .firefly "$FIREFLY_HOME"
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
# somebody changes a published entry or its files
rm -rf .firefly "$FIREFLY_HOME" firefly.lock
cd "$work/l"; sum=$(grep checksum packages/deep/1.2.0.json); sed -i.bak "s/\"checksum\": \"......../\"checksum\": \"00000000/" packages/deep/1.2.0.json; rm packages/deep/*.bak; git commit -qam tamper; git push -q "$work/list.git" HEAD:packages
cd "$work/app2"; want "changed files are refused" fails 'is not what was published' "$FF" run
[ ! -e .firefly/deps/deep ] && ok "and not installed" || no "and not installed"
want "check-list finds it" fails 'another checksum' "$FF" check-list "$work/l" packages/deep/1.2.0.json
want "check-list accepts a good one" yes 'ok    packages/deep/1.1.0.json' "$FF" check-list "$work/l" packages/deep/1.1.0.json advisories/FF-1.json
# repositories and folders
cd "$work/app2"; manifest app2 0.1.0 "deep = \"git:$work/deep.git#v1.0.0\""
want "a tag of a repository" yes 'deep 1.0.0' "$FF" run
want "add a folder" yes 'added right ../right' "$FF" add right ../right
printf 'import deep\nimport right\nprint(deep.deep_version(), right.right_version())\n' > src/main.ffx
want "its needs are met by what the project has" yes 'deep 1.0.0 right 0.3.1 + deep 1.0.0' "$FF" run
sed -i.bak 's/^version.*/version = "0.1.0"\nfirefly = "99.0"/' firefly.toml
want "a project that needs a newer Firefly" fails 'needs Firefly 99.0' "$FF" run
exit $bad
