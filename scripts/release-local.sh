#!/bin/sh
# Builds, signs and writes a beta release on the owner's Mac, without CI:
#
#   scripts/release-local.sh [--dry-run] <out folder> [<version>]
#
# --dry-run checks the settings below and prints what a release would sign, notarize and write,
# then stops: it builds nothing, writes nothing and talks to no Apple service. It works with
# or without the signing variables.
#
# The version defaults to the workspace's (Cargo.toml). It builds, on an Apple silicon Mac:
#   - rondun for aarch64-apple-darwin, and the desktop app as rondun.app, signed ad hoc by
#     default. Set RONDUN_SIGN_IDENTITY and RONDUN_NOTARY_PROFILE together to sign
#     with Developer ID and submit both programs to Apple.
#   - rondun for x86_64-unknown-linux-musl, with cargo-zigbuild (`cargo install cargo-zigbuild`,
#     `brew install zig`, `rustup target add x86_64-unknown-linux-musl`).
#   - With RONDUN_WINDOWS_DIR, include both tested Windows beta artifacts from the
#     matching GitHub Actions build (ZIP, MSI and target.version for each architecture).
#   - To free Mac build intermediates before cross-building, save the two Mac
#     binaries and the output of git rev-parse HEAD (as commit) in a private
#     folder. Pass that folder as RONDUN_MAC_BUILD on the same clean revision.
# Then it writes, in <out folder>:
#   download/<version>/  rondun-<target> (the program the updater and install.sh take),
#                        rondun-<target>.tar.gz (what the cloud install script takes),
#                        rondun.app-aarch64-apple-darwin.tar.gz, versions.json and .sig,
#                        install.sh, SHA256SUMS
#   download/versions.json and .sig   the updater's list (the same bytes)
#   download/latest                   the version
#   install.sh                        filled in with release.conf's DOWNLOAD_BASE and UPDATE_KEY
# deploy/vm/publish-downloads.sh in the private repository publishes that folder.
#
# The list is signed with the key in RONDUN_RELEASE_KEY (default
# ~/.config/rondun-release/update-signing-key: the 32-byte ed25519 seed in hex, mode 600). It is
# read into UPDATE_SIGNING_KEY for `cargo xtask versions-list`, which signs only when its public
# half is release.conf's UPDATE_KEY, and is never printed.
#
# A version folder is written once: if download/<version> is there already, nothing is built.
# The folder is made beside it under another name and renamed into place when whole; then the
# files that point at it (the lists, install.sh, latest) are each replaced by a rename. Last,
# scripts/test-install.sh installs it from a server on this machine.
set -eu

dry=0
if [ "${1:-}" = --dry-run ]; then
  dry=1
  shift
fi
[ $# -ge 1 ] && [ $# -le 2 ] || { echo "usage: $0 [--dry-run] <out folder> [<version>]" >&2; exit 2; }
root=$(cd "$(dirname "$0")/.." && pwd)
version=${2:-$(sed -n 's/^version = "\(.*\)"/\1/p' "$root/Cargo.toml" | head -n 1)}
say() { printf 'release-local: %s\n' "$*" >&2; }
die() { say "$*"; exit 1; }

identity=${RONDUN_SIGN_IDENTITY:-}
profile=${RONDUN_NOTARY_PROFILE:-}
if [ -z "$identity" ] && [ -z "$profile" ]; then
  say "not notarized"
elif [ -z "$identity" ] || [ -z "$profile" ]; then
  die "set RONDUN_SIGN_IDENTITY and RONDUN_NOTARY_PROFILE together"
fi

case $version in ''|*[!0-9.]*|.*|*.|*..*) die "\"$version\" isn't a version such as 1.2.3" ;; esac

windows=${RONDUN_WINDOWS_DIR:-}
win_targets="x86_64-pc-windows-msvc aarch64-pc-windows-msvc"
if [ -n "$windows" ]; then
  for target in $win_targets; do
    [ "$(cat "$windows/$target.version")" = "$version" ] || die "wrong Windows release for $target"
    [ -s "$windows/rondun-$target.msi" ] || die "missing MSI for $target"
    unzip -tq "$windows/rondun-$target.zip" >/dev/null || die "bad archive for $target"
  done
  say "including Windows x64 and ARM64 from $windows"
fi

if [ "$dry" = 1 ]; then
  conf="$root/crates/release/src/release.conf"
  base=$(sed -n 's/^DOWNLOAD_BASE=//p' "$conf")
  say "dry run: rondun $version into $1/download/$version (nothing is built or written)"
  if [ -n "$identity" ]; then
    say "would sign rondun-aarch64-apple-darwin and rondun.app with \"$identity\" and the hardened runtime"
    say "would submit both to Apple with the notarytool profile \"$profile\", wait, and staple rondun.app"
    say "would write no release unless Apple answers Accepted"
  else
    say "would sign rondun.app ad hoc; nothing is notarized"
  fi
  [ "$(uname -sm)" = "Darwin arm64" ] || say "note: a real run needs an Apple silicon Mac"
  command -v cargo-zigbuild >/dev/null 2>&1 || say "note: a real run needs cargo-zigbuild and zig"
  [ -f "${RONDUN_RELEASE_KEY:-$HOME/.config/rondun-release/update-signing-key}" ] ||
    say "note: a real run needs the update signing key (RONDUN_RELEASE_KEY)"
  case $base in ''|*.invalid|*.invalid/*) say "note: $conf's DOWNLOAD_BASE is not set" ;; esac
  exit 0
fi
mkdir -p "$1"
out=$(cd "$1" && pwd)
[ "$(uname -sm)" = "Darwin arm64" ] || die "builds on an Apple silicon Mac only"
key_file=${RONDUN_RELEASE_KEY:-$HOME/.config/rondun-release/update-signing-key}
[ -f "$key_file" ] || die "no signing key at $key_file"
case "$(stat -f %Lp "$key_file")" in 600|400) ;; *) die "$key_file must be mode 600" ;; esac
if [ -n "$(git -C "$root" status --porcelain)" ] && [ "${RONDUN_RELEASE_DIRTY:-}" != 1 ]; then
  die "the tree has uncommitted changes; commit them, or set RONDUN_RELEASE_DIRTY=1"
fi
final="$out/download/$version"
[ ! -e "$final" ] || die "$final exists: a published version never changes. Use a new version."
command -v cargo-zigbuild >/dev/null 2>&1 || die "needs cargo-zigbuild (cargo install cargo-zigbuild) and zig"

conf="$root/crates/release/src/release.conf"
base=$(sed -n 's/^DOWNLOAD_BASE=//p' "$conf")
key=$(sed -n 's/^UPDATE_KEY=//p' "$conf")
[ -n "$base" ] && [ -n "$key" ] || die "$conf names no DOWNLOAD_BASE or UPDATE_KEY"
case $base in *.invalid|*.invalid/*) die "$conf's DOWNLOAD_BASE is still the placeholder" ;; esac

mac=aarch64-apple-darwin
linux=x86_64-unknown-linux-musl

say "building rondun $version for $mac, the desktop app, and rondun for $linux"
(
  cd "$root"
  if [ -z "${RONDUN_MAC_BUILD:-}" ]; then
    cargo build --release --locked -p cli --bin rondun
    cargo desktop-release
  else
    [ "$(cat "$RONDUN_MAC_BUILD/commit")" = "$(git rev-parse HEAD)" ] || die "Mac build revision mismatch"
  fi
  cargo zigbuild --release --locked -p cli --bin rondun --target "$linux"
)
mac_dir=${RONDUN_MAC_BUILD:-$root/target/release}
mac_bin="$mac_dir/rondun"
desktop_bin="$mac_dir/rondun-desktop"
file "$desktop_bin" | grep -q 'Mach-O 64-bit executable arm64' || die "unexpected Mac desktop binary"
linux_bin="$root/target/$linux/release/rondun"
"$mac_bin" --version | grep -q "$version" || die "the built rondun doesn't say $version"
file "$linux_bin" | grep -q "ELF 64-bit.*x86-64" || die "$linux_bin isn't an x86-64 Linux program"

stage="$out/download/.$version.part.$$"
work=$(mktemp -d 2>/dev/null || mktemp -d -t release-local)
cleanup() { rm -rf "$work" "$stage"; }
trap cleanup EXIT
trap 'exit 1' HUP INT TERM
mkdir -p "$stage"

# The programs, and an archive of each with the notices (what dist's archives hold).
for pair in "$mac:$mac_bin" "$linux:$linux_bin"; do
  target=${pair%%:*} bin=${pair#*:}
  cp "$bin" "$stage/rondun-$target"
  chmod 755 "$stage/rondun-$target"
  if [ "$target" = "$mac" ] && [ -n "$identity" ]; then
    codesign --force --options runtime --timestamp --sign "$identity" "$stage/rondun-$target"
    codesign --verify --strict "$stage/rondun-$target"
  fi
  dir="$work/rondun-$target"
  mkdir -p "$dir"
  cp "$stage/rondun-$target" "$dir/rondun"
  for f in README.md LICENSE NOTICE THIRD-PARTY-NOTICES.md TRADEMARKS.md; do
    [ ! -f "$root/$f" ] || cp "$root/$f" "$dir/"
  done
  COPYFILE_DISABLE=1 tar --no-mac-metadata -czf "$stage/rondun-$target.tar.gz" -C "$work" "rondun-$target"
done

# rondun.app, as desktop/packaging/macos/build.sh lays it out.
app="$work/app/rondun.app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp "$desktop_bin" "$app/Contents/MacOS/rondun-desktop"
sed "s/@VERSION@/$version/g" "$root/desktop/packaging/macos/Info.plist" > "$app/Contents/Info.plist"
cp "$root/desktop/packaging/macos/AppIcon.icns" "$app/Contents/Resources/AppIcon.icns"
if [ -n "$identity" ]; then
  codesign --force --options runtime --timestamp --sign "$identity" \
    --entitlements "$root/desktop/packaging/macos/entitlements.plist" "$app"
  # Submit exactly the command the updater installs, alongside the desktop app.
  cp "$stage/rondun-$mac" "$work/app/rondun"
  ditto -c -k --keepParent "$work/app" "$work/programs.zip"
  xcrun notarytool submit "$work/programs.zip" --keychain-profile "$profile" \
    --wait --output-format json > "$work/result.json"
  status=$(plutil -extract status raw -o - "$work/result.json")
  [ "$status" = Accepted ] || die "Apple returned $status. No release was written."
  xcrun stapler staple "$app"
  xcrun stapler validate "$app"
  spctl --assess --type execute "$app"
else
  codesign --force --sign - --timestamp=none "$app"
fi
codesign --verify --strict "$app"
COPYFILE_DISABLE=1 tar --no-mac-metadata -czf "$stage/rondun.app-$mac.tar.gz" -C "$work/app" rondun.app

# install.sh with the download base and the key.
for f in install.sh; do
  sed -e "s|@DOWNLOAD_BASE@|$base|g" -e "s|@UPDATE_KEY@|$key|g" "$root/scripts/$f" > "$stage/$f"
  ! grep -n '@DOWNLOAD_BASE@\|@UPDATE_KEY@' "$stage/$f" || die "$f still has a placeholder"
done

targets="$mac,$linux"
if [ -n "$windows" ]; then
  for target in $win_targets; do
    name="rondun-$target"
    cp "$windows/$name.zip" "$windows/$name.msi" "$stage/"
    unzip -p "$stage/$name.zip" rondun.exe > "$stage/$name.exe"
    case "$target" in
      x86_64-*) machine="x86-64" ;;
      aarch64-*) machine="Aarch64|ARM64" ;;
    esac
    file "$stage/$name.exe" | grep -Ei "PE32.*($machine)" >/dev/null || die "unexpected program for $target"
    targets="$targets,$target"
  done
  # This release is hosted only on the product domain. Do not fall back to an unrelated mirror.
  sed -e "s|@DOWNLOAD_BASE@|$base|g" -e 's|@GITHUB_REPOSITORY@||g' "$root/scripts/install.ps1" > "$stage/install.ps1"
fi

# The signed list. The key goes in through the environment only.
(
  cd "$root"
  UPDATE_SIGNING_KEY=$(tr -d ' \r\n' < "$key_file")
  export UPDATE_SIGNING_KEY
  cargo xtask versions-list "$stage" "$version" --targets "$targets"
)

(
  cd "$stage"
  shasum -a 256 rondun-* rondun.app-* install.* versions.json versions.json.sig > SHA256SUMS
)

# The version folder, whole, then what points at it.
mv "$stage" "$final"
put() { # source destination
  cp "$1" "$2.part.$$"
  mv -f "$2.part.$$" "$2"
}
put "$final/versions.json.sig" "$out/download/versions.json.sig"
put "$final/versions.json" "$out/download/versions.json"
put "$final/install.sh" "$out/install.sh"
if [ -n "$windows" ]; then put "$final/install.ps1" "$out/install.ps1"; fi
printf '%s\n' "$version" > "$out/download/latest.part.$$"
mv -f "$out/download/latest.part.$$" "$out/download/latest"

say "wrote $final; testing install.sh against it"
"$root/scripts/test-install.sh" "$final" "$version"
say "done: rondun $version in $out (publish it with the private repository's deploy/vm/publish-downloads.sh $out)"
