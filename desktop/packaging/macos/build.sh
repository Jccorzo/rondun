#!/bin/sh
# Builds agent-sync.app and a .dmg from the release binary. Signs and notarizes only when the
# owner's variables are set (docs/owner-steps.md):
#   AGENT_SYNC_SIGN_IDENTITY   "Developer ID Application: …"
#   AGENT_SYNC_NOTARY_PROFILE  a notarytool keychain profile
# Usage: desktop/packaging/macos/build.sh [out-dir]
set -eu
root=$(cd "$(dirname "$0")/../../.." && pwd)
out=${1:-"$root/target/dist"}
version=$(sed -n 's/^version = "\(.*\)"/\1/p' "$root/Cargo.toml" | head -1)
bin="$root/target/release/agent-sync-desktop"
[ -x "$bin" ] || { echo "build: run 'cargo desktop-release' first" >&2; exit 1; }

app="$out/agent-sync.app"
rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp "$bin" "$app/Contents/MacOS/agent-sync-desktop"
sed "s/@VERSION@/$version/g" "$root/desktop/packaging/macos/Info.plist" > "$app/Contents/Info.plist"

if [ -n "${AGENT_SYNC_SIGN_IDENTITY:-}" ]; then
  codesign --force --options runtime --timestamp \
    --entitlements "$root/desktop/packaging/macos/entitlements.plist" \
    --sign "$AGENT_SYNC_SIGN_IDENTITY" "$app"
else
  echo "build: AGENT_SYNC_SIGN_IDENTITY not set; the app is not signed" >&2
fi

dmg="$out/agent-sync-$version.dmg"
rm -f "$dmg"
hdiutil create -quiet -volname agent-sync -srcfolder "$app" -ov -format UDZO "$dmg"

if [ -n "${AGENT_SYNC_SIGN_IDENTITY:-}" ] && [ -n "${AGENT_SYNC_NOTARY_PROFILE:-}" ]; then
  codesign --sign "$AGENT_SYNC_SIGN_IDENTITY" --timestamp "$dmg"
  xcrun notarytool submit "$dmg" --keychain-profile "$AGENT_SYNC_NOTARY_PROFILE" --wait
  xcrun stapler staple "$dmg"
fi
echo "$dmg"
