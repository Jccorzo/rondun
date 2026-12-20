#!/bin/sh
# Re-runs the OpenCode fixtures (crates/testkit/hooks/opencode/capture.mjs) against one
# OpenCode version, in a throwaway home and repository with a loopback model. macOS arm64 only.
#
#   scripts/opencode-fixtures.sh <version> [--prefix <npm prefix>] [--write]
#
# Without --prefix it installs opencode-darwin-arm64@<version> and @opencode-ai/plugin@<version>
# from npm into a temporary folder. With --prefix it uses a folder where they are installed.
# It compares the result with crates/testkit/hooks/opencode/<version>/, or with the newest
# recorded version, and prints the differences: JSON files by shape, the others line by line.
# --write saves the result there instead, for a version not recorded yet.
# Exit 0: same shapes as recorded. 1: they differ, or the run failed. About ten seconds.
set -eu

version=${1:-}
case "$version" in ''|-*) echo "usage: $0 <version> [--prefix <dir>] [--write]" >&2; exit 2;; esac
shift
prefix=""
write=0
while [ $# -gt 0 ]; do
  case "$1" in
    --prefix) prefix=$2; shift 2;;
    --write) write=1; shift;;
    *) echo "opencode-fixtures: unknown argument $1" >&2; exit 2;;
  esac
done
if [ "$(uname -s) $(uname -m)" != "Darwin arm64" ]; then
  echo "opencode-fixtures: OpenCode is tested on Apple silicon Macs only" >&2
  exit 1
fi

repo=$(cd "$(dirname "$0")/.." && pwd)
dir="$repo/crates/testkit/hooks/opencode"
work=$(mktemp -d /private/tmp/rn-ocfix.XXXXXX)
trap 'rm -rf "$work"' EXIT INT TERM

if [ -z "$prefix" ]; then
  prefix="$work/npm"
  mkdir "$prefix"
  npm install --prefix "$prefix" --no-audit --no-fund --silent \
    "opencode-darwin-arm64@$version" "@opencode-ai/plugin@$version"
fi
found=$("$prefix/node_modules/opencode-darwin-arm64/bin/opencode" --version)
if [ "$found" != "$version" ]; then
  echo "opencode-fixtures: $prefix has OpenCode $found, not $version" >&2
  exit 1
fi

node "$dir/capture.mjs" "$prefix" "$work/out"
if [ "$write" = 1 ]; then
  rm -rf "${dir:?}/$version"
  cp -R "$work/out" "$dir/$version"
  echo "opencode-fixtures: wrote $dir/$version"
  exit 0
fi
recorded="$dir/$version"
if [ ! -d "$recorded" ]; then
  recorded="$dir/$(ls "$dir" | grep -E '^[0-9]+\.[0-9]+\.[0-9]+$' | sort -t. -k1,1n -k2,2n -k3,3n | tail -1)"
  echo "opencode-fixtures: nothing recorded for $version; comparing with $(basename "$recorded")" >&2
fi
# JSON files by shape (times, slugs and IDs change every run), the rest line by line except
# the version and OS lines.
status=0
for f in "$recorded"/*; do
  name=$(basename "$f")
  case "$name" in
    *.json)
      node "$dir/capture.mjs" shape "$f" > "$work/want"
      node "$dir/capture.mjs" shape "$work/out/$name" > "$work/got"
      diff -u --label "recorded $name" --label "new $name" "$work/want" "$work/got" || status=1;;
    version.txt) ;;
    *) diff -u --label "recorded $name" --label "new $name" "$f" "$work/out/$name" || status=1;;
  esac
done
if [ "$status" = 0 ] && [ "$recorded" = "$dir/$version" ]; then
  echo "opencode-fixtures: OpenCode $version matches the recorded fixtures"
elif [ "$status" = 0 ]; then
  echo "opencode-fixtures: same shapes as $(basename "$recorded"); rerun with --write to record $version"
else
  echo "opencode-fixtures: OpenCode $version differs from $(basename "$recorded")" >&2
  exit 1
fi
