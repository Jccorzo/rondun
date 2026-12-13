#!/bin/sh
# Installs agent-sync for this user from the unpacked tarball: the program into
# ~/.local/share/agent-sync, a .desktop file and an icon. No root. Run from the tarball's folder.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
data=${XDG_DATA_HOME:-"$HOME/.local/share"}
mkdir -p "$data/agent-sync" "$data/applications" "$data/icons/hicolor/scalable/apps"
install -m 755 "$here/agent-sync-desktop" "$data/agent-sync/agent-sync-desktop"
sed "s#^Exec=.*#Exec=$data/agent-sync/agent-sync-desktop#" "$here/agent-sync.desktop" \
  > "$data/applications/agent-sync.desktop.tmp"
mv "$data/applications/agent-sync.desktop.tmp" "$data/applications/agent-sync.desktop"
install -m 644 "$here/agent-sync.svg" "$data/icons/hicolor/scalable/apps/agent-sync.svg"
echo "agent-sync is installed. Open it from your applications."
