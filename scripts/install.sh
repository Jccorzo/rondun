#!/bin/sh
# Installs the agent-sync command on macOS or Linux:
#
#   curl -fsSL https://<domain>/install.sh | sh
#   curl -fsSL https://<domain>/install.sh | sh -s -- --version 1.2.3
#
# It puts one file, ~/.agent-sync/bin/agent-sync, in place and changes nothing else: no shell
# profile, no other folder. Steps:
#
# 1. Pick the build for this system from `uname -sm`.
# 2. Read the newest version (or take --version), from the product's domain, else from GitHub
#    Releases, the second copy.
# 3. Download the archive and SHA256SUMS from that same place, and refuse the archive unless its
#    SHA-256 matches.
# 4. Copy the binary to a temporary file beside the old one and rename it into place, so a half
#    download or a crash never leaves a broken command. A hook that runs meanwhile finishes with
#    the old file.
#
# Environment: AGENT_SYNC_VERSION (as --version), AGENT_SYNC_HOME (default ~/.agent-sync),
# AGENT_SYNC_DOWNLOAD_BASE and AGENT_SYNC_GITHUB_REPOSITORY (a mirror, or a test server).
# Windows: use install.ps1.
#
# Needs sh, curl or wget, tar with gzip, and sha256sum or shasum. No Node, Bun or Python.
set -eu

# Filled from crates/settings-writer/src/release.conf by release.yml when it publishes this file.
DOWNLOAD_BASE="${AGENT_SYNC_DOWNLOAD_BASE:-@DOWNLOAD_BASE@}"
GITHUB_REPOSITORY="${AGENT_SYNC_GITHUB_REPOSITORY:-@GITHUB_REPOSITORY@}"

say() { printf 'agent-sync install: %s\n' "$*" >&2; }
die() { say "$*"; exit 1; }

version="${AGENT_SYNC_VERSION:-}"
while [ $# -gt 0 ]; do
  case $1 in
    --version) [ $# -ge 2 ] || die "--version needs a value, such as 1.2.3"; version=$2; shift 2 ;;
    --version=*) version=${1#--version=}; shift ;;
    -h|--help) sed -n '2,24p' "$0" 2>/dev/null || true; exit 0 ;;
    *) die "unknown argument: $1" ;;
  esac
done

case $DOWNLOAD_BASE in @*) DOWNLOAD_BASE="" ;; esac
case $GITHUB_REPOSITORY in @*) GITHUB_REPOSITORY="" ;; esac
[ -n "$DOWNLOAD_BASE$GITHUB_REPOSITORY" ] ||
  die "this copy of install.sh wasn't filled in by a release; use the one on the product's site or on GitHub Releases"
# The placeholder domain never answers; skip it rather than wait.
case $DOWNLOAD_BASE in *.invalid|*.invalid/*) DOWNLOAD_BASE="" ;; esac
DOWNLOAD_BASE=${DOWNLOAD_BASE%/}

# 1. The build.
case "$(uname -s)" in
  Darwin) os=apple-darwin ;;
  Linux) os=unknown-linux-musl ;;
  MINGW*|MSYS*|CYGWIN*) die "on Windows, run in PowerShell: irm <domain>/install.ps1 | iex" ;;
  *) die "no build for $(uname -s); builds exist for macOS, Linux and Windows" ;;
esac
case "$(uname -m)" in
  x86_64|amd64) arch=x86_64 ;;
  arm64|aarch64) arch=aarch64 ;;
  *) die "no build for $(uname -m); builds exist for x86_64 and arm64" ;;
esac
# Rosetta: a shell translated to x86_64 on an arm64 Mac still gets the arm64 build.
if [ "$os" = apple-darwin ] && [ "$arch" = x86_64 ] &&
  [ "$(sysctl -n sysctl.proc_translated 2>/dev/null || echo 0)" = 1 ]; then
  arch=aarch64
fi
target="$arch-$os"
archive="agent-sync-$target.tar.gz"

# Downloads: curl, else wget. HTTPS only, except a test server on this machine.
fetch() { # url file
  proto='=https'
  case $1 in http://127.0.0.1[:/]*|http://localhost[:/]*) proto='=http,https' ;; esac
  if command -v curl >/dev/null 2>&1; then
    curl --proto "$proto" --tlsv1.2 -fsSL --retry 2 --connect-timeout 10 -o "$2" "$1"
  elif command -v wget >/dev/null 2>&1; then
    case $proto in *http,*) wget -q -O "$2" "$1" ;; *) wget -q --https-only -O "$2" "$1" ;; esac
  else
    die "needs curl or wget"
  fi
}

sha256_of() {
  if command -v sha256sum >/dev/null 2>&1; then sha256sum "$1" | cut -d' ' -f1
  elif command -v shasum >/dev/null 2>&1; then shasum -a 256 "$1" | cut -d' ' -f1
  elif command -v openssl >/dev/null 2>&1; then openssl dgst -sha256 -r "$1" | cut -d' ' -f1
  else die "needs sha256sum, shasum or openssl"
  fi
}

tmp=$(mktemp -d 2>/dev/null || mktemp -d -t agent-sync)
# The temporary folder goes on every exit, success or not.
trap 'rm -rf "$tmp"' EXIT
trap 'exit 1' HUP INT TERM

# Each place, as "<version url> <url of a version's folder, with VERSION for the version>".
places=""
[ -z "$DOWNLOAD_BASE" ] || places="$DOWNLOAD_BASE/download/latest $DOWNLOAD_BASE/download/VERSION"
[ -z "$GITHUB_REPOSITORY" ] || places="$places https://github.com/$GITHUB_REPOSITORY/releases/latest/download/latest https://github.com/$GITHUB_REPOSITORY/releases/download/vVERSION"

valid_version() {
  case $1 in
    ''|*[!0-9.]*|.*|*.|*..*) return 1 ;;
  esac
  [ "$(printf '%s' "$1" | tr -cd . | wc -c | tr -d ' ')" = 2 ]
}

# 2 and 3, from the first place that has everything.
installed_from=""
# Split on spaces on purpose: URLs hold none.
# shellcheck disable=SC2086
set -- $places
while [ $# -ge 2 ]; do
  latest_url=$1 folder=$2; shift 2
  want=$version
  if [ -z "$want" ]; then
    fetch "$latest_url" "$tmp/latest" 2>/dev/null || { say "no answer from $latest_url"; continue; }
    want=$(tr -d ' \r\n' < "$tmp/latest")
    valid_version "$want" || { say "$latest_url doesn't name a version"; continue; }
  fi
  url=$(printf '%s' "$folder" | sed "s/VERSION/$want/")
  fetch "$url/SHA256SUMS" "$tmp/SHA256SUMS" 2>/dev/null || { say "no SHA256SUMS at $url"; continue; }
  expected=$(awk -v f="$archive" '$2 == f || $2 == "*" f || $2 == "./" f { print $1; exit }' "$tmp/SHA256SUMS")
  [ -n "$expected" ] || { say "$url/SHA256SUMS has no line for $archive"; continue; }
  fetch "$url/$archive" "$tmp/$archive" 2>/dev/null || { say "can't download $url/$archive"; continue; }
  actual=$(sha256_of "$tmp/$archive")
  [ "$actual" = "$expected" ] || die "$archive from $url doesn't match its SHA-256 (got $actual, want $expected); nothing was installed"
  version=$want installed_from=$url
  break
done
[ -n "$installed_from" ] || die "couldn't download agent-sync${version:+ $version}; nothing was installed"

# 4. Into place.
mkdir -p "$tmp/x"
tar -xzf "$tmp/$archive" -C "$tmp/x"
binary=$(find "$tmp/x" -type f -name agent-sync | head -n 1)
[ -n "$binary" ] || die "$archive holds no agent-sync file; nothing was installed"

home="${AGENT_SYNC_HOME:-$HOME/.agent-sync}"
bin="$home/bin"
mkdir -p "$bin"
part="$bin/.agent-sync.part.$$"
cp "$binary" "$part"
chmod 755 "$part"
"$part" --version >/dev/null 2>&1 || { rm -f "$part"; die "the downloaded agent-sync doesn't run here; nothing was installed"; }
mv -f "$part" "$bin/agent-sync"

say "installed agent-sync $version in $bin/agent-sync (from $installed_from)"
case ":${PATH:-}:" in
  *":$bin:"*) ;;
  *) say "add it to your PATH: export PATH=\"$bin:\$PATH\" (in ~/.zshrc, ~/.bashrc or your shell's file)" ;;
esac
