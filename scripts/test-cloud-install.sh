#!/bin/sh
# The commands in single quotes run in the containers, so they expand there.
# shellcheck disable=SC2016
# Tests the cloud install step and hook that `agent-sync connect --cloud` writes, in clean
# Ubuntu 24.04 containers on x86_64 and arm64, with no Node, Bun, Python or Rust:
#
#   scripts/test-cloud-install.sh <agent-sync built for this machine>
#
# A stand-in Linux `agent-sync` (a shell script that records its arguments and input) is served
# as two releases, 0.1.0 and 0.2.0, by a web server container whose network the test containers
# share. The scripts are written by the real `connect --cloud`, pinned to 0.1.0. Checks:
#   1. without a cloud mark, the hook does nothing and installs nothing (a teammate's laptop);
#   2. the install step installs the pinned version; the hook then runs it with the tool's
#      arguments and input;
#   3. a pinned SHA-256 that doesn't match is refused, the step still exits 0, and the hook
#      does nothing;
#   4. when the server's minimum is above the pin, the newest release is installed instead,
#      checked against its SHA256SUMS;
#   5. with CLAUDE_CODE_REMOTE=true and no install step, the first hook installs and runs it.
# Needs docker, git, and network for the images and Ubuntu's curl package.
set -eu

[ $# -eq 1 ] || { echo "usage: $0 <agent-sync>" >&2; exit 2; }
agent_sync=$(cd "$(dirname "$1")" && pwd)/$(basename "$1")
work=$(mktemp -d 2>/dev/null || mktemp -d -t cloud-test)
web=""
cleanup() {
  [ -z "$web" ] || docker rm -f "$web" >/dev/null 2>&1 || true
  rm -rf "$work"
}
trap cleanup EXIT
trap 'exit 1' HUP INT TERM

fail() { echo "test-cloud-install: FAIL: $*" >&2; exit 1; }
pass() { echo "test-cloud-install: ok: $*"; }
sha() { if command -v sha256sum >/dev/null 2>&1; then sha256sum "$1"; else shasum -a 256 "$1"; fi | cut -d' ' -f1; }

# The served releases.
www="$work/www"
for v in 0.1.0 0.2.0; do
  mkdir -p "$www/download/$v"
  for arch in x86_64 aarch64; do
    d="$work/build/$v-$arch/cli-$arch-unknown-linux-musl"
    mkdir -p "$d"
    cat > "$d/agent-sync" <<EOF
#!/bin/sh
if [ "\${1:-}" = --version ]; then echo "agent-sync $v"; exit 0; fi
{ echo "args: \$*"; echo "input: \$(cat)"; } >> "\$HOME/hook.log"
EOF
    chmod 755 "$d/agent-sync"
    tar -czf "$www/download/$v/agent-sync-$arch-unknown-linux-musl.tar.gz" -C "$(dirname "$d")" "$(basename "$d")"
  done
  (cd "$www/download/$v" && for f in *.tar.gz; do printf '%s  %s\n' "$(sha "$f")" "$f"; done > SHA256SUMS)
done
echo 0.2.0 > "$www/download/latest"
mkdir -p "$www/server/v0"
printf '{"server_version":"0.3.0","minimum_client_version":"0.2.0"}\n' > "$www/server/v0/version"

# Scripts written by the real command, in a throwaway git repository.
write_scripts() { # folder sums-file server
  mkdir -p "$1"
  git -C "$1" init -q
  (cd "$1" && "$agent_sync" connect --cloud claude-code --sha256sums "$2" ${3:+--server "$3"} >/dev/null) ||
    fail "connect --cloud didn't write the scripts"
}
# connect --cloud pins its own version; the stand-in releases are 0.1.0, as this build is.
"$agent_sync" --version | grep -q ' 0.1.0$' || fail "this test expects a 0.1.0 build"
good="$work/repo-good"; write_scripts "$good" "$www/download/0.1.0/SHA256SUMS" ""
sed 's/^[0-9a-f]\{64\}/0000000000000000000000000000000000000000000000000000000000000000/' \
  "$www/download/0.1.0/SHA256SUMS" > "$work/bad-sums"
bad="$work/repo-bad"; write_scripts "$bad" "$work/bad-sums" ""
newer="$work/repo-newer"; write_scripts "$newer" "$www/download/0.1.0/SHA256SUMS" "http://localhost:8080/server"

web=$(docker run -d --rm -v "$www:/srv:ro" caddy:2.11.9-alpine caddy file-server --root /srv --listen :8080)

run() { # platform repo command
  docker run --rm --platform "$1" --network "container:$web" -v "$2:/repo:ro" \
    -e AGENT_SYNC_DOWNLOAD_BASE=http://localhost:8080 -e AGENT_SYNC_GITHUB_REPOSITORY= \
    ubuntu:24.04 sh -c "apt-get -qq update >/dev/null && apt-get -qq install -y curl >/dev/null 2>&1 && cd /repo && $3"
}

for platform in linux/amd64 linux/arm64; do
  out=$(run "$platform" "$good" '
    echo "{\"e\":1}" | sh .agent-sync/cloud/hook.sh hook Stop --agent claude-code; echo "no-mark exit $?"
    [ -e "$HOME/.agent-sync" ] && echo "LEFT FILES"
    command -v node bun python3 rustc cargo || true
    sh .agent-sync/cloud/install.sh 2>&1; echo "install exit $?"
    cat "$HOME/.agent-sync/cloud/installed"
    echo "{\"e\":2}" | sh .agent-sync/cloud/hook.sh hook Stop --agent claude-code; echo "hook exit $?"
    cat "$HOME/hook.log"') || fail "$platform: the container failed"
  echo "$out" | grep -q 'no-mark exit 0' || fail "$platform: the hook without a mark: $out"
  ! echo "$out" | grep -q 'LEFT FILES' || fail "$platform: the hook without a mark left files"
  ! echo "$out" | grep -qE '/(node|bun|python3|rustc|cargo)$' || fail "$platform: the image has a runtime: $out"
  pass "$platform: without a cloud mark the hook does nothing (a teammate's laptop)"
  echo "$out" | grep -q 'agent-sync 0.1.0 is ready' || fail "$platform: no install: $out"
  echo "$out" | grep -qx '0.1.0' || fail "$platform: installed isn't 0.1.0: $out"
  echo "$out" | grep -q 'args: hook Stop --agent claude-code' || fail "$platform: the hook didn't pass its arguments: $out"
  echo "$out" | grep -q 'input: {"e":2}' || fail "$platform: the hook didn't pass its input: $out"
  pass "$platform: the install step installs the pinned version; the hook runs it"

  out=$(run "$platform" "$bad" '
    sh .agent-sync/cloud/install.sh 2>&1; echo "install exit $?"
    echo x | CLAUDE_CODE_REMOTE=true sh .agent-sync/cloud/hook.sh hook Stop --agent claude-code; echo "hook exit $?"
    [ -e "$HOME/.agent-sync/bin/agent-sync" ] && echo "INSTALLED"; [ -e "$HOME/hook.log" ] && echo "RAN"; true') ||
    fail "$platform: the container failed"
  echo "$out" | grep -q "doesn't match its SHA-256" || fail "$platform: a wrong checksum wasn't refused: $out"
  echo "$out" | grep -q 'install exit 0' || fail "$platform: a refused install didn't exit 0"
  echo "$out" | grep -q 'hook exit 0' || fail "$platform: the hook didn't exit 0"
  ! echo "$out" | grep -qE 'INSTALLED|RAN' || fail "$platform: a refused binary was installed or run: $out"
  pass "$platform: a wrong checksum is refused and the tool keeps working"

  out=$(run "$platform" "$newer" 'sh .agent-sync/cloud/install.sh 2>&1; cat "$HOME/.agent-sync/cloud/installed"') ||
    fail "$platform: the container failed"
  echo "$out" | grep -qx '0.2.0' || fail "$platform: the server's minimum didn't move it to 0.2.0: $out"
  pass "$platform: a pin older than the server accepts gives way to the newest release"

  out=$(run "$platform" "$good" '
    echo "{\"e\":3}" | CLAUDE_CODE_REMOTE=true sh .agent-sync/cloud/hook.sh hook SessionStart --agent claude-code 2>/dev/null
    cat "$HOME/hook.log"') || fail "$platform: the container failed"
  echo "$out" | grep -q 'args: hook SessionStart --agent claude-code' || fail "$platform: the first hook didn't install and run: $out"
  pass "$platform: without an install step the first hook installs and runs it"
done
