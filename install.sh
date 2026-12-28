#!/usr/bin/env bash
# Builds Violetear's newest release from source and installs it into ~/.local, or takes it away
# again. README.md has the line that runs this. VIOLETEAR_REF names another tag or branch to build.
set -euo pipefail

REPO=stroblme/violetear

ensure_rust() {
    local found
    found=$(rustc --version 2>/dev/null | cut -d' ' -f2) || true
    if command -v cargo >/dev/null && printf '%s\n' "$2" "$found" | sort -VC; then
        return
    fi
    echo "Installing a temporary Rust toolchain (Rust >= $2 needed, found ${found:-none})"
    export RUSTUP_HOME=$1/rustup CARGO_HOME=$1/cargo
    curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs |
        sh -s -- -y --quiet --profile minimal --no-modify-path >/dev/null
    export PATH=$CARGO_HOME/bin:$PATH
}

# All of it in a function, so a download cut short runs nothing.
main() {
    if [ "$(id -u)" = 0 ]; then
        echo "Run this as your own user, as it installs into ~/.local and asks sudo only for packages."
        exit 1
    fi
    if ! command -v make >/dev/null; then
        echo "Violetear builds with make, so install it with your package manager and run this again."
        exit 1
    fi
    # On disk and not in /tmp, as a release build takes several gigabytes.
    local cache=${XDG_CACHE_HOME:-$HOME/.cache}
    mkdir -p "$cache"
    work=$(mktemp -d "$cache/violetear-install.XXXXXX")
    trap 'rm -rf "$work"' EXIT

    case ${1:-} in
    "") ;;
    --uninstall)
        # The newest Makefile names every file a recent version installs, and reads a Cargo.toml.
        touch "$work/Cargo.toml"
        curl -fsSL "https://raw.githubusercontent.com/$REPO/${VIOLETEAR_REF:-main}/Makefile" -o "$work/Makefile"
        make --no-print-directory -C "$work" uninstall
        return ;;
    *)
        echo "Usage: install.sh [--uninstall]"
        exit 1 ;;
    esac

    local ref=${VIOLETEAR_REF:-}
    if [ -z "$ref" ]; then
        # The newest version tag, each of which is a release.
        ref=$(curl -fsSL "https://api.github.com/repos/$REPO/tags?per_page=100" |
            sed -n 's/.*"name": *"\(v[0-9][^"]*\)".*/\1/p' | sort -V | tail -n 1)
        [ -n "$ref" ] || { echo "Violetear has no release yet."; exit 1; }
    fi
    echo "Building Violetear $ref"
    mkdir "$work/violetear"
    curl -fsSL "https://github.com/$REPO/archive/$ref.tar.gz" |
        tar -xz --strip-components=1 -C "$work/violetear"
    cd "$work/violetear"

    ensure_rust "$work" "$(sed -n 's/^rust-version = "\(.*\)"/\1/p' Cargo.toml)"
    if ! make --no-print-directory requirements; then
        make --no-print-directory install-requirements
        make --no-print-directory requirements || {
            echo "This distribution's GNOME libraries are older than Violetear needs, which are those of"
            echo "GNOME 49, as in Fedora 43, openSUSE Tumbleweed, Debian testing, Ubuntu 26.04 and Arch."
            exit 1
        }
    fi
    make --no-print-directory install
}

main "$@"
