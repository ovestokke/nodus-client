#!/usr/bin/env bash
# Package only the files in a committed Git snapshot, never the working tree.
set -euo pipefail
cd "$(dirname "$0")/../.."
root=$(pwd -P)
commit=$(git rev-parse --verify 'HEAD^{commit}')
version=$(git show "$commit:Cargo.toml" | awk -F '"' '/^version = / && !v {v=$2} END {print v}')
[[ $version =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]] || { echo 'Unsupported Cargo version' >&2; exit 1; }
export NODUS_PACKAGE_VERSION="$version.r$(git rev-list --count "$commit").g${commit:0:12}"
mkdir -p "$root/target/arch-build" "$root/dist"
work=$(mktemp -d "$root/target/arch-build/build.XXXXXXXX")
cd "$work"
git -C "$root" archive --format=tar --prefix=nodus-client/ -o "$work/nodus-client.tar" "$commit"
git -C "$root" show "$commit:packaging/arch/PKGBUILD" > PKGBUILD
sum=$(sha256sum nodus-client.tar)
export NODUS_SOURCE_SHA256=${sum%% *}
export PKGDEST="$root/dist" CARGO_TARGET_DIR="$root/target/arch-cargo" PKGEXT='.pkg.tar.zst'
makepkg --force --clean
