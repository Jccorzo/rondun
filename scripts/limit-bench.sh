#!/bin/sh
# Runs the ignored real-limit suite (crates/cli/tests/real_limits.rs) against the
# Claude Code, Codex and Grok Build commands installed on this Mac, and OpenCode when
# RONDUN_OPENCODE_PREFIX names an npm prefix holding opencode-darwin-arm64 and
# @opencode-ai/plugin (scripts/opencode-bench.sh sets it). macOS only.
#
#   scripts/limit-bench.sh [--dry-run] [extra nextest arguments]
#
# Each tool runs from a wrapper that:
# - refuses to start unless HOME is a throwaway folder made by the test
#   (/private/tmp/rn-limit-*, holding a CANARY file);
# - makes the run headless (the test can't type into a terminal);
# - runs the tool under a sandbox-exec profile that allows only the loopback mock
#   model, denies every other folder under /Users and /private/tmp, Keychain and
#   /usr/bin/security.
# The test gives each tool a temporary HOME, CODEX_HOME, GROK_HOME and
# CLAUDE_CONFIG_DIR, a throwaway repository and a throwaway API key. No real account
# or settings folder is read. Antigravity is never started: its tests replay the
# recorded hook samples, and its wrapper exits.
#
# RONDUN_BENCH_RESULTS=<file> appends one line per passed pair:
#   from, to, from version, to version, minutes from the stop to the next tool's
#   first tool call (tab separated).
set -eu

dry=0
if [ "${1:-}" = "--dry-run" ]; then
  dry=1
  shift
fi

repo=$(cd "$(dirname "$0")/.." && pwd)
bench=$(mktemp -d /private/tmp/rn-bench.XXXXXX)
trap 'rm -rf "$bench"' EXIT INT TERM

tools="claude codex grok agy"
if [ -n "${RONDUN_OPENCODE_PREFIX:-}" ]; then
  tools="$tools opencode"
fi
for tool in $tools; do
  entry="$bench/$tool"
  if [ "$tool" = agy ]; then
    printf '#!/bin/sh\necho "the bench never starts Antigravity" >&2\nexit 99\n' > "$entry"
    chmod 700 "$entry"
    continue
  fi
  if [ "$tool" = opencode ]; then
    found="$RONDUN_OPENCODE_PREFIX/node_modules/opencode-darwin-arm64/bin/opencode"
  else
    found=$(command -v "$tool" || true)
  fi
  if [ -z "$found" ]; then
    echo "limit-bench: $tool is not installed" >&2
    exit 1
  fi
  binary=$(/usr/bin/python3 -c 'import os,sys; print(os.path.realpath(sys.argv[1]))' "$found")
  case "$binary" in *'"'*|*"'"*|*'\'*) echo "limit-bench: unusual path for $tool" >&2; exit 1;; esac
  {
    echo '#!/bin/sh'
    echo "tool=$tool"
    echo "binary='$binary'"
    cat <<'WRAPPER'
set -eu
case "$HOME" in /private/tmp/rn-limit-*) ;; *) exit 101;; esac
test -f "$HOME/CANARY"
case "${RONDUN_MOCK_PORT:-}" in ''|*[!0-9]*) exit 102;; esac
profile="(version 1)(allow default)
(deny network-outbound)(allow network-outbound (remote ip \"localhost:$RONDUN_MOCK_PORT\"))
(deny file-read* file-write* (subpath \"/Users\") (subpath \"/private/tmp\") (subpath \"/tmp\"))
(allow file-read-metadata (literal \"/private/tmp\") (literal \"/Users\"))
(allow file-read* (literal \"$binary\"))
(deny process-exec (literal \"/usr/bin/security\"))
(deny mach-lookup (global-name \"com.apple.securityd\") (global-name \"com.apple.trustd.agent\"))
(allow file-read* file-write* (subpath \"$HOME\"))"
# Headless forms of the interactive commands start.sh runs. macOS refuses a
# second sandbox profile, so the tools' own sandboxes are off inside this one.
case "$tool:${1:-}" in
  codex:app-server|*:--version) ;;
  codex:*) for prompt do :; done; set -- exec --sandbox danger-full-access "$prompt" ;;
  claude:*) set -- -p --allowedTools Bash -- "$@" ;;
  grok:*) set -- --sandbox disabled -p -m mock --permission-mode dontAsk --allow 'Bash(sh limit-test.sh turn-0)' -- "$@" ;;
  opencode:--version|opencode:serve|opencode:export|opencode:run|opencode:db) ;;
  # The terminal forms start.sh and resume.sh run (--prompt, --session, --agent), as `run`.
  # Without --prompt (a resume) it sends one fixed prompt.
  opencode:*)
    prompt=Continue.
    n=$#
    while [ "$n" -gt 0 ]; do
      a=$1; shift; n=$((n - 1))
      if [ "$a" = --prompt ]; then prompt=$1; shift; n=$((n - 1)); else set -- "$@" "$a"; fi
    done
    set -- run "$@" "$prompt" ;;
esac
exec /usr/bin/sandbox-exec -p "$profile" "$binary" "$@"
WRAPPER
  } > "$entry"
  chmod 700 "$entry"
  if [ "$dry" = 1 ]; then
    /bin/sh -n "$entry"
    echo "$tool: $binary"
  fi
done

if [ "$dry" = 1 ]; then
  echo "limit-bench: wrappers check out; not running the suite"
  exit 0
fi

cd "$repo"
RONDUN_REAL_TOOLS=1 RONDUN_BENCH_BIN="$bench" PATH="$bench:$PATH" \
  hushrun run dev -- cargo nextest run -p cli --run-ignored only --no-fail-fast \
  -E 'binary(real_limits)' "$@"
