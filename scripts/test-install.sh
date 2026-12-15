#!/bin/sh
# Tests scripts/install.sh against a release's version folder, served from this machine:
#
#   scripts/test-install.sh <version folder> <version>
#
# <version folder> is what a release publishes as <base>/download/<version>/: the program
# files, versions.json and its .sig, and install.sh filled in with the download base and the
# release key (scripts/release-local.sh writes one; release.yml's target/publish is one). The
# test serves it as <base>/download/<version>/ with <base>/download/latest, and runs that
# install.sh with RONDUN_DOWNLOAD_BASE pointing here, each time in a new empty HOME:
#   1. the newest version installs and runs: the command in ~/.rondun/bin, its link in
#      ~/.local/bin, on a Mac the app in ~/Applications, and nothing else in HOME; it says how to
#      add ~/.local/bin to PATH and to run `rondun connect`;
#   2. installing again replaces them in place and leaves no temporary file;
#   3. a program file that doesn't match the signed list is refused and the old command stays;
#   4. a list that isn't the release key's is refused;
#   5. a version that doesn't exist fails and installs nothing;
#   6. --version installs the named version;
#   7. the signature is checked the same with Perl and with OpenSSL 3 (when this machine has it).
# The build for this system must be in the folder: it is run.
# Needs python3 for the test server. TEST_SH picks the shell that runs install.sh (default sh).
set -eu

[ $# -eq 2 ] || { echo "usage: $0 <version folder> <version>" >&2; exit 2; }
src=$(cd "$1" && pwd)
version=$2
[ -f "$src/install.sh" ] && [ -f "$src/versions.json" ] && [ -f "$src/versions.json.sig" ] ||
  { echo "test-install: $src needs install.sh, versions.json and versions.json.sig" >&2; exit 2; }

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

# The served tree: the release, and (below) two broken copies of it.
www="$work/www"
mkdir -p "$www/download"
cp -R "$src" "$www/download/$version"
printf '%s\n' "$version" > "$www/download/latest"
install="$work/install.sh"
cp "$src/install.sh" "$install"

case "$(uname -s)" in Darwin) on_mac=1 ;; *) on_mac=0 ;; esac
case "$(uname -s)-$(uname -m)" in
  Darwin-*) target=aarch64-apple-darwin ;;
  Linux-x86_64) target=x86_64-unknown-linux-musl ;;
  *) fail "no build to test on $(uname -sm)" ;;
esac
[ -f "$src/rondun-$target" ] || fail "$src has no rondun-$target to run here"

# A second root whose program file isn't the one the signed list names.
tampered="$work/tampered"
mkdir -p "$tampered/download"
cp -R "$src" "$tampered/download/$version"
printf 'not the real program\n' >> "$tampered/download/$version/rondun-$target"
printf '%s\n' "$version" > "$tampered/download/latest"
# And a third whose list was changed after it was signed.
forged="$work/forged"
mkdir -p "$forged/download"
cp -R "$src" "$forged/download/$version"
sed 's/"size": \([0-9]*\)/"size": \1 /' "$src/versions.json" > "$forged/download/$version/versions.json"
cmp -s "$src/versions.json" "$forged/download/$version/versions.json" && fail "couldn't change the list"
printf '%s\n' "$version" > "$forged/download/latest"

serve() { # root port-file
  python3 -I -c '
import http.server, socketserver, sys, functools
class Quiet(http.server.SimpleHTTPRequestHandler):
    def log_message(self, *args):
        pass
handler = functools.partial(Quiet, directory=sys.argv[1])
with socketserver.TCPServer(("127.0.0.1", 0), handler) as httpd:
    open(sys.argv[2], "w").write(str(httpd.server_address[1]))
    httpd.serve_forever()
' "$1" "$2" &
}
# One server for the three roots: each is a folder under $work/roots.
mkdir -p "$work/roots"
mv "$www" "$work/roots/good"; mv "$tampered" "$work/roots/tampered"; mv "$forged" "$work/roots/forged"
serve "$work/roots" "$work/port"
server_pid=$!
i=0
while [ ! -s "$work/port" ]; do
  i=$((i + 1)); [ $i -lt 100 ] || fail "the test server didn't start"
  sleep 0.1
done
root="http://127.0.0.1:$(cat "$work/port")"

run() { # root-name home, then install.sh's arguments
  r=$1 h=$2; shift 2
  HOME="$h" PATH="/usr/bin:/bin:/usr/sbin:/sbin" RONDUN_DOWNLOAD_BASE="$root/$r" \
    ${TEST_SH:-sh} "$install" "$@"
}

expected_files() {
  if [ "$on_mac" = 1 ]; then
    echo "./.local ./.local/bin ./.local/bin/rondun ./.rondun ./.rondun/bin ./.rondun/bin/rondun ./Applications ./Applications/rondun.app "
  else
    echo "./.local ./.local/bin ./.local/bin/rondun ./.rondun ./.rondun/bin ./.rondun/bin/rondun "
  fi
}

# 1.
h1="$work/home1"; mkdir -p "$h1"
run good "$h1" >/dev/null 2>"$work/err" || { cat "$work/err" >&2; fail "the newest version didn't install"; }
"$h1/.rondun/bin/rondun" --version | grep -q "$version" || fail "the installed command doesn't say $version"
[ -L "$h1/.local/bin/rondun" ] || fail "HOME/.local/bin/rondun isn't a link"
[ "$(readlink "$h1/.local/bin/rondun")" = "$h1/.rondun/bin/rondun" ] || fail "HOME/.local/bin/rondun doesn't point at the command"
"$h1/.local/bin/rondun" --version | grep -q "$version" || fail "the link doesn't run the command"
left=$(cd "$h1" && find . -mindepth 1 -not -path './Applications/rondun.app/*' | sort | tr '\n' ' ')
[ "$left" = "$(expected_files)" ] || fail "install left other files: $left"
if [ "$on_mac" = 1 ]; then
  [ -x "$h1/Applications/rondun.app/Contents/MacOS/rondun-desktop" ] || fail "no app in ~/Applications"
  codesign --verify "$h1/Applications/rondun.app" 2>"$work/cs" || { cat "$work/cs" >&2; fail "the app's signature doesn't verify"; }
  if [ -n "${RONDUN_SIGN_IDENTITY:-}" ] && [ -n "${RONDUN_NOTARY_PROFILE:-}" ]; then
    codesign --verify --strict "$h1/.rondun/bin/rondun" || fail "the command's signature doesn't verify"
    spctl --assess --type execute "$h1/Applications/rondun.app" || fail "Gatekeeper refused the app"
    xcrun stapler validate "$h1/Applications/rondun.app" || fail "the app has no valid ticket"
  fi
  [ -z "$(xattr "$h1/Applications/rondun.app" 2>/dev/null | grep quarantine || true)" ] || fail "the app is quarantined"
fi
grep -q "isn't on your PATH" "$work/err" || fail "it didn't say how to add ~/.local/bin to PATH"
grep -q "run 'rondun connect'" "$work/err" || fail "it didn't say to run rondun connect"
pass "installs $version: the command, its link$([ "$on_mac" = 1 ] && echo ", the app"), nothing else"

# 2.
app_before=""
# The app folder's inode: a new one means the app was replaced, not written into.
inode() { find "$1" -maxdepth 0 -exec ls -di {} + | awk '{ print $1 }'; }
[ "$on_mac" = 1 ] && app_before=$(inode "$h1/Applications/rondun.app")
run good "$h1" >/dev/null 2>&1 || fail "installing again failed"
[ -z "$(find "$h1/.rondun/bin" "$h1/.local/bin" -name '.rondun.*')" ] || fail "a temporary file stayed"
left=$(cd "$h1" && find . -mindepth 1 -not -path './Applications/rondun.app/*' | sort | tr '\n' ' ')
[ "$left" = "$(expected_files)" ] || fail "installing again left other files: $left"
if [ "$on_mac" = 1 ]; then
  [ "$(inode "$h1/Applications/rondun.app")" != "$app_before" ] || fail "the app wasn't replaced"
fi
"$h1/.local/bin/rondun" --version | grep -q "$version" || fail "installing again broke the command"
pass "installs again in place"

# 3.
before=$(sha256_of "$h1/.rondun/bin/rondun")
if run tampered "$h1" >/dev/null 2>"$work/err"; then fail "a changed program was accepted"; fi
grep -q "not the .* the signed list gives\|doesn't match the SHA-256 the signed list gives" "$work/err" ||
  { cat "$work/err" >&2; fail "a changed program wasn't named as the reason"; }
[ "$(sha256_of "$h1/.rondun/bin/rondun")" = "$before" ] || fail "a refused program changed the command"
pass "refuses a program the signed list doesn't name and keeps the old command"

# 4.
h4="$work/home4"; mkdir -p "$h4"
if run forged "$h4" >/dev/null 2>"$work/err"; then fail "a changed list was accepted"; fi
grep -q "isn't signed with the release key" "$work/err" || { cat "$work/err" >&2; fail "a changed list wasn't named as the reason"; }
[ -z "$(ls -A "$h4")" ] || fail "a refused list left files"
pass "refuses a list the release key didn't sign, and installs nothing"

# 5.
h5="$work/home5"; mkdir -p "$h5"
if run good "$h5" --version 9.9.9 >/dev/null 2>&1; then fail "a missing version installed"; fi
[ -z "$(ls -A "$h5")" ] || fail "a failed install left files"
pass "a missing version installs nothing"

# 6.
h6="$work/home6"; mkdir -p "$h6"
run good "$h6" --version "$version" >/dev/null 2>&1 || fail "--version $version didn't install"
[ -x "$h6/.rondun/bin/rondun" ] || fail "--version installed nothing"
pass "--version installs the named version"

# 7.
h7="$work/home7"; mkdir -p "$h7"
RONDUN_VERIFY_WITH=perl run good "$h7" >/dev/null 2>"$work/err" || { cat "$work/err" >&2; fail "Perl didn't accept the release's signature"; }
if RONDUN_VERIFY_WITH=perl run forged "$h7" >/dev/null 2>&1; then fail "Perl accepted a changed list"; fi
openssl3=""
for o in openssl /opt/homebrew/opt/openssl@3/bin/openssl /usr/local/opt/openssl@3/bin/openssl; do
  case "$("$o" version 2>/dev/null)" in "OpenSSL "[3-9]*) openssl3=$(command -v "$o"); break ;; esac
done
if [ -n "$openssl3" ]; then
  h8="$work/home8"; mkdir -p "$h8"
  mkdir -p "$work/ossl"; ln -s "$openssl3" "$work/ossl/openssl"
  PATH_FIRST="$work/ossl"
  # OpenSSL 3 goes first on PATH, ahead of a system openssl that may be LibreSSL.
  HOME="$h8" PATH="$PATH_FIRST:/usr/bin:/bin:/usr/sbin:/sbin" RONDUN_DOWNLOAD_BASE="$root/good" RONDUN_VERIFY_WITH=openssl \
    ${TEST_SH:-sh} "$install" >/dev/null 2>"$work/err" || { cat "$work/err" >&2; fail "OpenSSL 3 didn't accept the release's signature"; }
  if HOME="$h8" PATH="$PATH_FIRST:/usr/bin:/bin:/usr/sbin:/sbin" RONDUN_DOWNLOAD_BASE="$root/forged" RONDUN_VERIFY_WITH=openssl \
    ${TEST_SH:-sh} "$install" >/dev/null 2>&1; then fail "OpenSSL 3 accepted a changed list"; fi
  pass "the signature checks the same with Perl and with OpenSSL 3"
else
  pass "the signature checks with Perl (no OpenSSL 3 here to compare)"
fi
