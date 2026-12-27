#!/usr/bin/env bash
# Lets GitHub sign and publish new versions by itself (.github/workflows/release.yml).
#   bash packaging/automatic.sh          stores the key and its password as secrets of the repository
#   bash packaging/automatic.sh --off    removes them; packaging/sign.sh signs again
# Once is enough. Only workflows of the branch main can use the secrets, and nobody can read them on
# GitHub's pages. But whoever can change main can use them, too: see SECURITY.md. Needs `minisign`,
# and `gh` that is logged in as an owner. The key is ~/.minisign/firefly.key, or $FIREFLY_SIGN_KEY.
set -euo pipefail
repo=${FIREFLY_REPO:-backsourced/firefly}
key=${FIREFLY_SIGN_KEY:-$HOME/.minisign/firefly.key}
stop() { echo "automatic: $*" >&2; exit 1; }
case "$*" in "" | --off) ;; *) echo "usage: bash packaging/automatic.sh [--off]" >&2; exit 2 ;; esac
command -v gh > /dev/null || stop "this needs the program 'gh'"
admin=$(gh api "repos/$repo" --jq .permissions.admin) || stop "cannot ask GitHub (is \`gh auth login\` done?)"
[ "$admin" = true ] || stop "only an owner of $repo can do this (\`gh auth status\` says who you are)"

if [ "${1:-}" = --off ]; then
  for s in FIREFLY_SIGN_KEY FIREFLY_SIGN_PASSWORD; do gh secret delete $s --env release --repo "$repo" || stop "cannot remove $s"; done
  echo "GitHub has no key any more. New versions wait for: bash packaging/sign.sh VERSION"
  exit
fi

command -v minisign > /dev/null || stop "this needs the program 'minisign'"
[ -f "$key" ] || stop "there is no key at $key (\$FIREFLY_SIGN_KEY names another place)"
read -r -s -p "The password of $key (you won't see it while you type): " password; echo
[ -n "$password" ] || stop "a password is needed. Nothing was changed"

# would the installed Fireflies accept what this key signs?
work=$(mktemp -d); trap 'rm -rf "$work"' EXIT
echo "a try" > "$work/try"
minisign -S -l -s "$key" -m "$work/try" <<< "$password" > /dev/null 2>&1 || stop "the key can't be opened: is the password right? Nothing was changed"
last=$(gh api "repos/$repo/releases/latest" --jq .tag_name) || stop "cannot ask for the last release. Nothing was changed"
keys=$(gh api -H "Accept: application/vnd.github.raw+json" "repos/$repo/contents/src/release-keys.txt?ref=$last") || stop "cannot read the keys of $last. Nothing was changed"
good=
for k in $(grep '^RW' <<< "$keys"); do minisign -V -q -P "$k" -m "$work/try" > /dev/null 2>&1 && good=1; done
[ -n "$good" ] || stop "this key is none of those in src/release-keys.txt of $last. Nothing was changed"
echo "The key and the password are right."

# first the fence, then what is inside
gh api -X PUT "repos/$repo/environments/release" --input - > /dev/null <<< '{"deployment_branch_policy": {"protected_branches": false, "custom_branch_policies": true}}' || stop "cannot make the environment 'release'"
rules="repos/$repo/environments/release/deployment-branch-policies"
names=$(gh api "$rules" --jq '.branch_policies[].name') || stop "cannot read the rules of the environment"
if [ -z "$names" ]; then
  gh api -X POST "$rules" -f name=main > /dev/null || stop "cannot limit the environment to main"
  names=$(gh api "$rules" --jq '.branch_policies[].name') || stop "cannot read the rules of the environment"
fi
[ "$names" = main ] || stop "the environment 'release' should be for main only, but it is for: $(tr '\n' ' ' <<< "$names")(https://github.com/$repo/settings/environments)"
gh secret set FIREFLY_SIGN_KEY --env release --repo "$repo" < "$key" || stop "cannot store the key"
printf '%s' "$password" | gh secret set FIREFLY_SIGN_PASSWORD --env release --repo "$repo" || stop "cannot store the password"
echo "Done. From now on GitHub signs and publishes each new version by itself."
