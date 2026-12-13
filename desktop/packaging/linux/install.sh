#!/bin/sh
# Installs rondun for this user from the unpacked tarball: the program into
# ~/.local/share/rondun, a .desktop file and an icon. No root. Run from the tarball's folder.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
data=${XDG_DATA_HOME:-"$HOME/.local/share"}
mkdir -p "$data/rondun" "$data/applications" "$data/icons/hicolor/scalable/apps"
install -m 755 "$here/rondun-desktop" "$data/rondun/rondun-desktop"
sed "s#^Exec=.*#Exec=$data/rondun/rondun-desktop#" "$here/rondun.desktop" \
  > "$data/applications/rondun.desktop.tmp"
mv "$data/applications/rondun.desktop.tmp" "$data/applications/rondun.desktop"
install -m 644 "$here/rondun.svg" "$data/icons/hicolor/scalable/apps/rondun.svg"
echo "rondun is installed. Open it from your applications."
