#!/usr/bin/env bash
# Packs everything that Firefly is built from, also the libraries that others wrote, into
#   <out>/firefly-source.tar.xz and .sha256
# so that this version can still be built when a library or its server is gone: packaging/from-source.sh, which is
# in the archive, does it without the internet. docs/bootstrap.md says what this is for.
# Usage: packaging/source.sh [out-dir]     (needs git, cargo, GNU tar and xz)
set -euo pipefail
cd "$(dirname "$0")/.."
mkdir -p "${1:-dist}"; out=$(cd "${1:-dist}" && pwd)
version=$(grep -m1 '^version' Cargo.toml | cut -d'"' -f2)
commit=$(git rev-parse HEAD) when=$(git log -1 --format=%ct)
tmp=$(mktemp -d); trap 'rm -rf "$tmp"' EXIT
root=$tmp/firefly-$version-source
mkdir "$root"
git archive HEAD | tar -x -C "$root"
cd "$root"
cargo vendor --quiet --locked --sync rt/Cargo.toml vendor > /dev/null
cat >> .cargo/config.toml << 'X'

# this archive holds the libraries: nothing is fetched
[source.crates-io]
replace-with = "vendored-sources"
[source.vendored-sources]
directory = "vendor"
[net]
offline = true
X
{ echo "Firefly $version"; echo "commit $commit"; echo "tried with $(rustc --version)"; echo; echo "Build it: bash packaging/from-source.sh"; } > SOURCE.txt
cd "$tmp"
tar --sort=name --owner=0 --group=0 --numeric-owner --mtime="@$when" -cf - "firefly-$version-source" | xz -T0 -6 > "$out/firefly-source.tar.xz"
cd "$out"
sha256sum firefly-source.tar.xz > firefly-source.tar.xz.sha256
echo "packed $out/firefly-source.tar.xz ($(du -h firefly-source.tar.xz | cut -f1))"
