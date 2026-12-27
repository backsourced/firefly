#!/usr/bin/env bash
# Signs a release that GitHub's machines have built and tested, and publishes it.
#   bash packaging/sign.sh 1.3.0          shows what is new, asks, and lets minisign ask for the password
#   bash packaging/sign.sh 1.3.0 --yes    asks nothing: this is how the `release` workflow calls it
# The workflow has the key since packaging/automatic.sh was run; without it, this runs on the
# maintainer's own computer. Needs `minisign`, and `gh` that is logged in. The key is
# ~/.minisign/firefly.key, or $FIREFLY_SIGN_KEY; its password can be in $FIREFLY_SIGN_PASSWORD.
set -euo pipefail
repo=${FIREFLY_REPO:-backsourced/firefly}
key=${FIREFLY_SIGN_KEY:-$HOME/.minisign/firefly.key}
stop() { echo "sign: $*" >&2; echo "Nothing was published." >&2; exit 1; }
yes=; [ "${2:-}" != --yes ] || yes=1
[ $# = $((1 + ${yes:-0})) ] || { echo "usage: bash packaging/sign.sh VERSION [--yes]" >&2; exit 2; }
version=${1#v}
[[ $version =~ ^[0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.]+)?$ ]] || stop "'$1' is not a version like 1.3.0"
for tool in gh minisign; do command -v $tool > /dev/null || stop "this needs the program '$tool'"; done
[ -f "$key" ] || stop "there is no key at $key (\$FIREFLY_SIGN_KEY names another place)"
sum() { if command -v sha256sum > /dev/null; then sha256sum "$@"; else shasum -a 256 "$@"; fi; }
work=$(mktemp -d); trap 'rm -rf "$work"' EXIT
mkdir "$work/files"

# the draft
gh api "repos/$repo/releases?per_page=100" --jq ".[] | select(.tag_name == \"v$version\") | [.id, .draft, .target_commitish] | @tsv" > "$work/found" || stop "cannot ask GitHub (is \`gh auth login\` done?)"
[ -s "$work/found" ] || stop "there is no draft of $version yet. It appears when all tests of the 'release' workflow are through: https://github.com/$repo/actions"
[ "$(wc -l < "$work/found")" -eq 1 ] || stop "there is more than one release called v$version: https://github.com/$repo/releases"
IFS=$'\t' read -r id draft target < "$work/found"
[ "$draft" = true ] || stop "$version is already published"
gh api "repos/$repo/releases/$id/assets?per_page=100" --jq '.[] | [.id, .name, .uploader.login] | @tsv' > "$work/assets" || stop "cannot list the files of the draft"
echo "Fetching the draft of Firefly $version..."
while IFS=$'\t' read -r asset name by; do
  [[ $name =~ ^[A-Za-z0-9][A-Za-z0-9._-]*$ ]] || stop "a file of the draft has a strange name: $name"
  [ "$name" != release.txt.minisig ] || continue # of an earlier try
  [ "$by" = "github-actions[bot]" ] || stop "$name was not made by the release workflow, but uploaded by '$by'"
  gh api -H "Accept: application/octet-stream" "repos/$repo/releases/assets/$asset" > "$work/files/$name" < /dev/null || stop "cannot fetch $name"
done < "$work/assets"

# is it what it says?
cd "$work/files"
[ -f release.txt ] || stop "the draft has no release.txt"
[ "$(sed -n 1p release.txt)" = "firefly $version" ] || stop "release.txt is not about $version"
commit=$(sed -n '2s/^commit //p' release.txt)
[[ $commit =~ ^[0-9a-f]{40}$ ]] || stop "release.txt names no commit"
[ "$commit" = "$target" ] || stop "the draft is for commit $target, but release.txt says $commit"
{ sed -n 1,2p release.txt; sum *.tar.gz *.tar.xz *.zip *.vsix; } > "$work/again"
cmp -s "$work/again" release.txt || stop "the files of the draft are not the ones in release.txt"
[ -f firefly-source.tar.xz ] || stop "firefly-source.tar.xz is missing"
for f in linux-x64 linux-arm64 macos-arm64 macos-x64 windows-x64; do [ -f "firefly-$f.tar.gz" ] || stop "firefly-$f.tar.gz is missing"; done
# (these two are not signed, but the installers and older versions of Firefly read them)
[ "$(cat version.txt)" = "$version" ] || stop "version.txt says something else"
for f in *.sha256; do
  [ "$(cut -d' ' -f1 "$f")" = "$(sum "${f%.sha256}" | cut -d' ' -f1)" ] || stop "$f does not fit its file"
done
where=$(gh api "repos/$repo/compare/main...$commit" --jq .status) || stop "cannot look up commit $commit"
case $where in identical | behind) ;; *) stop "commit $commit is not part of the branch main" ;; esac
if gh api "repos/$repo/git/ref/tags/v$version" > /dev/null 2>&1; then stop "there is already a tag v$version: https://github.com/$repo/tags"; fi

# what is new, for a last look
last=$(gh api "repos/$repo/releases/latest" --jq .tag_name 2> /dev/null) || last=
echo
echo "Firefly $version, commit $commit"
if [ -n "$last" ]; then
  echo "Changes since $last (https://github.com/$repo/compare/$last...$commit):"
  gh api "repos/$repo/compare/$last...$commit" --jq '.commits[] | "  \(.sha[0:8])  \(.commit.author.date[0:10])  \(.author.login // .commit.author.name)  \(.commit.message | split("\n")[0])"' || stop "cannot list the changes"
fi
echo
if [ -z "$yes" ]; then
  read -r -p "Do you know all of these changes, and should $version go out to everybody? Type yes: " answer
  [ "$answer" = yes ] || stop "you did not say yes"
fi

# the plain form of the signature (-l): the one that Firefly reads
sign() { minisign -S -l -s "$key" -m release.txt -x release.txt.minisig -c "Firefly $version" -t "firefly $version"; }
if [ -n "${FIREFLY_SIGN_PASSWORD:-}" ]; then sign <<< "$FIREFLY_SIGN_PASSWORD"; else sign; fi || stop "it could not be signed (Firefly needs an Ed25519 key; minisign 2 makes one only with \`minisign -G -E\`)"
# would those who have Firefly accept it? They have the keys of the last release, new users those of this one
for at in "$commit" $last; do
  keys=$(gh api -H "Accept: application/vnd.github.raw+json" "repos/$repo/contents/src/release-keys.txt?ref=$at" 2> /dev/null) || { [ "$at" = "$last" ] && continue; stop "cannot read the keys of $at"; }
  good=
  for k in $(grep '^RW' <<< "$keys"); do minisign -V -q -P "$k" -m release.txt -x release.txt.minisig > /dev/null 2>&1 && good=1; done
  [ -n "$good" ] || stop "your key is none of those in src/release-keys.txt of $at, so \`firefly upgrade\` would refuse this release"
done

old=$(awk -F'\t' '$2 == "release.txt.minisig" {print $1}' "$work/assets")
[ -z "$old" ] || gh api -X DELETE "repos/$repo/releases/assets/$old" > /dev/null || stop "cannot replace the signature of an earlier try"
gh release upload "v$version" release.txt.minisig --repo "$repo" || stop "cannot upload the signature"
case $version in *-*) latest=false ;; *) latest=true ;; esac
gh api -X PATCH "repos/$repo/releases/$id" -F draft=false -f make_latest=$latest --jq '"Published: \(.html_url)", (if .immutable then "GitHub has locked its files." else "Its files can still be exchanged: switch on immutable releases in https://github.com/'"$repo"'/settings" end)' || stop "GitHub did not publish it"
