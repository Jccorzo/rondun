#!/bin/sh
# Packs the release binary, the .desktop file, the icon and install.sh into a tarball.
# Usage: desktop/packaging/linux/tarball.sh [out-dir]
set -eu
root=$(cd "$(dirname "$0")/../../.." && pwd)
out=${1:-"$root/target/dist"}
version=$(sed -n 's/^version = "\(.*\)"/\1/p' "$root/Cargo.toml" | head -1)
name="agent-sync-$version-linux-$(uname -m)"
stage="$out/$name"
rm -rf "$stage"
mkdir -p "$stage"
cp "$root/target/release/agent-sync-desktop" "$stage/"
cp "$root/desktop/packaging/linux/agent-sync.desktop" "$root/desktop/packaging/linux/install.sh" "$stage/"
cp "$root/brand/agent-sync-tile.svg" "$stage/agent-sync.svg"
tar -C "$out" -czf "$out/$name.tar.gz" "$name"
echo "$out/$name.tar.gz"
