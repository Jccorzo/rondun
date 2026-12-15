#!/bin/sh
# Builds rondun.app and a .dmg from the release binary. Signs and notarizes only when the
# owner's variables are set (docs/owner-steps.md):
#   RONDUN_SIGN_IDENTITY   "Developer ID Application: …"
#   RONDUN_NOTARY_PROFILE  a notarytool keychain profile
# Usage: desktop/packaging/macos/build.sh [--dry-run] [out-dir]
# --dry-run prints what would be signed and notarized, with or without the variables, and
# builds, writes and submits nothing.
set -eu
dry=0
if [ "${1:-}" = --dry-run ]; then
  dry=1
  shift
fi
root=$(cd "$(dirname "$0")/../../.." && pwd)
out=${1:-"$root/target/dist"}
version=$(sed -n 's/^version = "\(.*\)"/\1/p' "$root/Cargo.toml" | head -1)
bin="$root/target/release/rondun-desktop"
if [ "$dry" = 1 ]; then
  echo "build: dry run: $out/rondun.app and $out/rondun-$version.dmg (nothing is built or written)" >&2
  if [ -n "${RONDUN_SIGN_IDENTITY:-}" ]; then
    echo "build: would sign the app with \"$RONDUN_SIGN_IDENTITY\" and the hardened runtime" >&2
  else
    echo "build: RONDUN_SIGN_IDENTITY not set; the app would not be signed" >&2
  fi
  if [ -n "${RONDUN_SIGN_IDENTITY:-}" ] && [ -n "${RONDUN_NOTARY_PROFILE:-}" ]; then
    echo "build: would sign the .dmg, submit it with the notarytool profile \"$RONDUN_NOTARY_PROFILE\" and staple it" >&2
  else
    echo "build: not notarized (needs RONDUN_SIGN_IDENTITY and RONDUN_NOTARY_PROFILE)" >&2
  fi
  [ -x "$bin" ] || echo "build: note: a real run needs 'cargo desktop-release' first" >&2
  exit 0
fi
[ -x "$bin" ] || { echo "build: run 'cargo desktop-release' first" >&2; exit 1; }

app="$out/rondun.app"
rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp "$bin" "$app/Contents/MacOS/rondun-desktop"
sed "s/@VERSION@/$version/g" "$root/desktop/packaging/macos/Info.plist" > "$app/Contents/Info.plist"
cp "$root/desktop/packaging/macos/AppIcon.icns" "$app/Contents/Resources/AppIcon.icns"

if [ -n "${RONDUN_SIGN_IDENTITY:-}" ]; then
  codesign --force --options runtime --timestamp \
    --entitlements "$root/desktop/packaging/macos/entitlements.plist" \
    --sign "$RONDUN_SIGN_IDENTITY" "$app"
else
  echo "build: RONDUN_SIGN_IDENTITY not set; the app is not signed" >&2
fi

dmg="$out/rondun-$version.dmg"
rm -f "$dmg"
hdiutil create -quiet -volname rondun -srcfolder "$app" -ov -format UDZO "$dmg"

if [ -n "${RONDUN_SIGN_IDENTITY:-}" ] && [ -n "${RONDUN_NOTARY_PROFILE:-}" ]; then
  codesign --sign "$RONDUN_SIGN_IDENTITY" --timestamp "$dmg"
  xcrun notarytool submit "$dmg" --keychain-profile "$RONDUN_NOTARY_PROFILE" --wait
  xcrun stapler staple "$dmg"
fi
echo "$dmg"
