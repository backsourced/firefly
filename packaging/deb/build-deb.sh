#!/usr/bin/env bash
# Builds firefly_<version>_<arch>.deb from a built compiler (target/release/firefly).
# Usage: packaging/deb/build-deb.sh [out-dir]       (run from the source folder after cargo build)
set -eu
cd "$(dirname "$0")/../.."
ver=$(grep -m1 '^version' Cargo.toml | cut -d'"' -f2)
arch=$(dpkg --print-architecture)
out=${1:-dist}
root=$(mktemp -d); trap 'rm -rf "$root"' EXIT
install -Dm755 target/release/firefly "$root/usr/bin/firefly"
strip "$root/usr/bin/firefly" 2>/dev/null || true
mkdir -p "$root/usr/share/doc/firefly" "$root/usr/share/firefly"
cp README.md "$root/usr/share/doc/firefly/"
cp -r docs "$root/usr/share/doc/firefly/"
cp -r examples "$root/usr/share/firefly/"
install -Dm644 editors/vscode/syntaxes/firefly.tmLanguage.json "$root/usr/share/firefly/firefly.tmLanguage.json"
# double-click .ffb apps
install -Dm644 /dev/stdin "$root/usr/share/mime/packages/firefly.xml" <<'X'
<?xml version="1.0"?>
<mime-info xmlns="http://www.freedesktop.org/standards/shared-mime-info">
  <mime-type type="application/x-firefly-app"><comment>Firefly app</comment><glob pattern="*.ffb"/></mime-type>
  <mime-type type="text/x-firefly"><comment>Firefly source</comment><glob pattern="*.ffx"/></mime-type>
</mime-info>
X
install -Dm644 /dev/stdin "$root/usr/share/applications/firefly-app.desktop" <<'X'
[Desktop Entry]
Type=Application
Name=Firefly App
Exec=firefly %f
MimeType=application/x-firefly-app;
NoDisplay=true
Terminal=false
X
mkdir -p "$root/DEBIAN"
cat > "$root/DEBIAN/control" <<X
Package: firefly
Version: $ver
Architecture: $arch
Maintainer: Firefly <firefly@localhost>
Recommends: gcc | clang
Section: devel
Priority: optional
Description: Firefly programming language
 A fast, object-oriented language for games, websites and applications:
 compiler (native, WebAssembly, cross targets), JIT runner, formatter, linter,
 language server and package tools in one executable.
X
mkdir -p "$out"
dpkg-deb --build --root-owner-group "$root" "$out/firefly_${ver}_${arch}.deb" >/dev/null
echo "built $out/firefly_${ver}_${arch}.deb"
