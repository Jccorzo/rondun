#!/bin/sh
# Tests scripts/install.sh against a release folder served from this machine:
#
#   scripts/test-install.sh <folder with agent-sync-<target>.tar.gz files> <version>
#
# It serves <folder> as <base>/download/<version>/ with SHA256SUMS and <base>/download/latest,
# then checks, each in a new empty HOME:
#   1. the newest version installs, runs, and nothing else appears in HOME;
#   2. installing again replaces the file in place;
#   3. an archive that doesn't match its SHA-256 is refused and the old command stays;
#   4. a version that doesn't exist fails and installs nothing;
#   5. --version installs the named version.
# release.yml runs it on the Linux builds before publishing; it runs on a Mac the same way.
# Needs python3 for the test server. TEST_SH picks the shell that runs install.sh (default sh).
set -eu

[ $# -eq 2 ] || { echo "usage: $0 <folder> <version>" >&2; exit 2; }
src=$(cd "$1" && pwd)
version=$2
here=$(cd "$(dirname "$0")" && pwd)
install="$here/install.sh"

fail() { echo "test-install: FAIL: $*" >&2; exit 1; }
pass() { echo "test-install: ok: $*"; }

work=$(mktemp -d 2>/dev/null || mktemp -d -t test-install)
server_pid=""
cleanup() {
  [ -z "$server_pid" ] || kill "$server_pid" 2>/dev/null || true
  rm -rf "$work"
}
trap cleanup EXIT
trap 'exit 1' HUP INT TERM

sha256_of() {
  if command -v sha256sum >/dev/null 2>&1; then sha256sum "$1" | cut -d' ' -f1
  else shasum -a 256 "$1" | cut -d' ' -f1
  fi
}

# The served tree.
www="$work/www"
mkdir -p "$www/download/$version"
cp "$src"/agent-sync-*.tar.gz "$www/download/$version/"
(
  cd "$www/download/$version"
  for f in agent-sync-*.tar.gz; do printf '%s  %s\n' "$(sha256_of "$f")" "$f"; done > SHA256SUMS
)
printf '%s\n' "$version" > "$www/download/latest"

# A second, older version whose archive was tampered with after its checksums were written.
mkdir -p "$www/download/0.0.1"
for f in "$www/download/$version"/agent-sync-*.tar.gz; do
  name=$(basename "$f")
  printf 'not the real archive\n' > "$www/download/0.0.1/$name"
  printf '%s  %s\n' "$(sha256_of "$f")" "$name" >> "$www/download/0.0.1/SHA256SUMS"
done

port_file="$work/port"
python3 -I -c '
import http.server, socketserver, sys, functools
class Quiet(http.server.SimpleHTTPRequestHandler):
    def log_message(self, *args):
        pass
handler = functools.partial(Quiet, directory=sys.argv[1])
with socketserver.TCPServer(("127.0.0.1", 0), handler) as httpd:
    open(sys.argv[2], "w").write(str(httpd.server_address[1]))
    httpd.serve_forever()
' "$www" "$port_file" &
server_pid=$!
i=0
while [ ! -s "$port_file" ]; do
  i=$((i + 1)); [ $i -lt 100 ] || fail "the test server didn't start"
  sleep 0.1
done
base="http://127.0.0.1:$(cat "$port_file")"

run() { # home, then install.sh's arguments
  h=$1; shift
  HOME="$h" AGENT_SYNC_DOWNLOAD_BASE="$base" AGENT_SYNC_GITHUB_REPOSITORY="" ${TEST_SH:-sh} "$install" "$@"
}

# 1.
h1="$work/home1"; mkdir -p "$h1"
run "$h1" >/dev/null 2>"$work/err" || { cat "$work/err" >&2; fail "the newest version didn't install"; }
"$h1/.agent-sync/bin/agent-sync" --version | grep -q "$version" || fail "the installed command doesn't say $version"
left=$(cd "$h1" && find . -mindepth 1 | sort | tr '\n' ' ')
[ "$left" = "./.agent-sync ./.agent-sync/bin ./.agent-sync/bin/agent-sync " ] || fail "install left more than the command: $left"
pass "installs $version, and only the command"

# 2.
run "$h1" >/dev/null 2>&1 || fail "installing again failed"
[ -z "$(find "$h1/.agent-sync/bin" -name '.agent-sync.part.*')" ] || fail "a temporary file stayed"
pass "installs again in place"

# 3.
before=$(sha256_of "$h1/.agent-sync/bin/agent-sync")
if run "$h1" --version 0.0.1 >/dev/null 2>"$work/err"; then fail "a wrong checksum was accepted"; fi
grep -q "doesn't match its SHA-256" "$work/err" || { cat "$work/err" >&2; fail "a wrong checksum wasn't named as the reason"; }
[ "$(sha256_of "$h1/.agent-sync/bin/agent-sync")" = "$before" ] || fail "a refused archive changed the command"
pass "refuses an archive with a wrong checksum and keeps the old command"

# 4.
h4="$work/home4"; mkdir -p "$h4"
if run "$h4" --version 9.9.9 >/dev/null 2>&1; then fail "a missing version installed"; fi
[ ! -e "$h4/.agent-sync" ] || fail "a failed install left files"
pass "a missing version installs nothing"

# 5.
h5="$work/home5"; mkdir -p "$h5"
run "$h5" --version "$version" >/dev/null 2>&1 || fail "--version $version didn't install"
[ -x "$h5/.agent-sync/bin/agent-sync" ] || fail "--version installed nothing"
pass "--version installs the named version"
