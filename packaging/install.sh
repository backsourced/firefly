#!/bin/sh
# Firefly installer for Linux and macOS.
#
#   curl -fsSL https://raw.githubusercontent.com/backsourced/firefly/main/packaging/install.sh | sh
#
# Downloads the latest release for this OS/CPU from GitHub (FIREFLY_REPO=owner/name, default
# below; FIREFLY_VERSION=v1.0.0 for a specific one) into ~/.firefly (FIREFLY_HOME), puts
# `firefly` in ~/.firefly/bin and adds that folder to your PATH. Run inside a Firefly source
# checkout with --from-source to build it with cargo instead.
set -eu
REPO="${FIREFLY_REPO:-backsourced/firefly}"
HOME_DIR="${FIREFLY_HOME:-$HOME/.firefly}"
VERSION="${FIREFLY_VERSION:-latest}"

say() { printf '%s\n' "$*"; }
die() { printf 'firefly install: %s\n' "$*" >&2; exit 1; }

if [ "${1:-}" = "--from-source" ]; then
    [ -f Cargo.toml ] && [ -f install.sh ] || die "run --from-source inside the Firefly source folder"
    FIREFLY_HOME="$HOME_DIR" exec ./install.sh
else
    os=$(uname -s); arch=$(uname -m)
    case "$os" in Linux) os=linux ;; Darwin) os=macos ;; *) die "unsupported OS '$os' (use install.ps1 on Windows)" ;; esac
    case "$arch" in x86_64|amd64) arch=x64 ;; aarch64|arm64) arch=arm64 ;; *) die "unsupported CPU '$arch'" ;; esac
    asset="firefly-$os-$arch.tar.gz"
    if [ "$VERSION" = latest ]; then
        url="https://github.com/$REPO/releases/latest/download/$asset"
    else
        url="https://github.com/$REPO/releases/download/$VERSION/$asset"
    fi
    tmp=$(mktemp -d); trap 'rm -rf "$tmp"' EXIT
    say "downloading $url"
    if command -v curl >/dev/null; then curl -fL --progress-bar -o "$tmp/$asset" "$url" || die "download failed"
    elif command -v wget >/dev/null; then wget -q -O "$tmp/$asset" "$url" || die "download failed"
    else die "need curl or wget"; fi
    if command -v curl >/dev/null; then want=$(curl -fsL "$url.sha256"); else want=$(wget -q -O - "$url.sha256"); fi || die "cannot read the checksum"
    if command -v sha256sum >/dev/null; then got=$(sha256sum "$tmp/$asset"); else got=$(shasum -a 256 "$tmp/$asset"); fi
    [ "${want%% *}" = "${got%% *}" ] || die "the download does not match its checksum; nothing was installed"
    tar -xzf "$tmp/$asset" -C "$tmp"
    # the files are at the top of the archive, or in one folder
    root="$tmp"; [ -d "$tmp/bin" ] || for d in "$tmp"/*/; do if [ -f "$d/bin/firefly" ]; then root="$d"; fi; done
    chmod +x "$root/bin/firefly"
    "$root/bin/firefly" --version >/dev/null 2>&1 || die "the downloaded firefly does not start on this system; nothing was changed"
    mkdir -p "$HOME_DIR/bin" "$HOME_DIR/lib"
    cp "$root/bin/firefly" "$HOME_DIR/bin/firefly.new" && mv -f "$HOME_DIR/bin/firefly.new" "$HOME_DIR/bin/firefly"
    if [ -d "$root/lib" ]; then cp "$root"/lib/*.ffx "$HOME_DIR/lib/"; fi
fi
say ""
say "Firefly installed in $HOME_DIR/bin/firefly"
# (FIREFLY_NO_PATH=1: leave the settings of the shell alone; versions before 1.1 have no `setup`)
if [ -n "${FIREFLY_NO_PATH:-}" ] || ! "$HOME_DIR/bin/firefly" setup 2>/dev/null; then
    say "Add it to your PATH, e.g. in ~/.bashrc or ~/.zshrc:"
    say "    export PATH=\"$HOME_DIR/bin:\$PATH\""
fi
command -v cc >/dev/null || command -v gcc >/dev/null || command -v clang >/dev/null || \
    say "note: install a C compiler (gcc or clang) for 'firefly build'; 'firefly run' works without one"
say "Try:  firefly new --app hello && cd hello && firefly run"
