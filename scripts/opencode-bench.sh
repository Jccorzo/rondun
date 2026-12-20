#!/bin/sh
# Runs the OpenCode cases of the real-tool suite (crates/cli/tests/real_limits.rs) against one
# OpenCode version: handover from Claude Code and Codex to OpenCode, and from OpenCode to them,
# with and without OpenCode's conversation, and from OpenCode stopped on a usage limit. macOS
# arm64 only; Claude Code and Codex must be installed. Every tool runs in a throwaway home with a
# loopback model (scripts/limit-bench.sh).
#
#   scripts/opencode-bench.sh <version> [--prefix <npm prefix>] [extra nextest arguments]
#
# Without --prefix it installs opencode-darwin-arm64@<version> and @opencode-ai/plugin@<version>
# from npm into a temporary folder.
set -eu

version=${1:-}
case "$version" in ''|-*) echo "usage: $0 <version> [--prefix <dir>] [nextest arguments]" >&2; exit 2;; esac
shift
prefix=""
if [ "${1:-}" = --prefix ]; then
  prefix=$2
  shift 2
fi
if [ "$(uname -s) $(uname -m)" != "Darwin arm64" ]; then
  echo "opencode-bench: OpenCode is tested on Apple silicon Macs only" >&2
  exit 1
fi

work=$(mktemp -d /private/tmp/rn-ocbench.XXXXXX)
trap 'rm -rf "$work"' EXIT INT TERM
if [ -z "$prefix" ]; then
  prefix="$work/npm"
  mkdir "$prefix"
  npm install --prefix "$prefix" --no-audit --no-fund --silent \
    "opencode-darwin-arm64@$version" "@opencode-ai/plugin@$version"
fi
found=$("$prefix/node_modules/opencode-darwin-arm64/bin/opencode" --version)
if [ "$found" != "$version" ]; then
  echo "opencode-bench: $prefix has OpenCode $found, not $version" >&2
  exit 1
fi

RONDUN_OPENCODE_PREFIX=$(cd "$prefix" && pwd -P) \
  "$(dirname "$0")/limit-bench.sh" opencode "$@"
