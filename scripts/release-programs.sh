#!/bin/sh
# Takes the command out of each of a release's archives, as the file the updater downloads:
#
#   scripts/release-programs.sh <folder>
#
# For each agent-sync-<target>.tar.gz and agent-sync-<target>.zip in <folder>, it writes
# <folder>/agent-sync-<target> (agent-sync-<target>.exe from a .zip), the same bytes as the
# archive's agent-sync file. The names are release::program_file_name's: `cargo xtask
# versions-list` refuses a release that lacks one. Each file is written whole (a temporary file,
# then a rename), so running it again gives the same folder. release.yml runs it after the
# archives are named and before the checksums.
#
# Needs sh, tar with gzip, unzip and find.
set -eu

[ $# -eq 1 ] || { echo "usage: $0 <folder>" >&2; exit 2; }
dir=$1
[ -d "$dir" ] || { echo "release-programs: $dir isn't a folder" >&2; exit 2; }

work=$(mktemp -d 2>/dev/null || mktemp -d -t release-programs)
trap 'rm -rf "$work"' EXIT
trap 'exit 1' HUP INT TERM

found=0
for archive in "$dir"/agent-sync-*.tar.gz "$dir"/agent-sync-*.zip; do
  [ -f "$archive" ] || continue
  name=$(basename "$archive")
  rm -rf "$work/x"
  mkdir "$work/x"
  case $name in
    *.tar.gz)
      target=${name#agent-sync-}; target=${target%.tar.gz}
      program=agent-sync out="agent-sync-$target"
      tar -xzf "$archive" -C "$work/x" ;;
    *)
      target=${name#agent-sync-}; target=${target%.zip}
      program=agent-sync.exe out="agent-sync-$target.exe"
      unzip -q "$archive" -d "$work/x" ;;
  esac
  binary=$(find "$work/x" -type f -name "$program" | head -n 1)
  [ -n "$binary" ] || { echo "release-programs: $name holds no $program" >&2; exit 1; }
  cp "$binary" "$dir/.$out.tmp"
  chmod 755 "$dir/.$out.tmp"
  mv -f "$dir/.$out.tmp" "$dir/$out"
  echo "release-programs: $out from $name"
  found=$((found + 1))
done
[ "$found" -gt 0 ] || { echo "release-programs: no agent-sync-*.tar.gz or .zip in $dir" >&2; exit 1; }
