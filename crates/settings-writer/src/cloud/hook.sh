#!/bin/sh
# agent-sync cloud hook. Written by `agent-sync connect --cloud`; the next connect replaces edits
# and `agent-sync disconnect --cloud` removes it.
#
# The repository's hook files call it with agent-sync's own arguments:
#   sh .agent-sync/cloud/hook.sh hook <event> --agent <tool>
#
# On a laptop it does nothing: the person's own hooks already record the session there, so no
# event is counted twice. In a cloud sandbox (the install step ran here, or the cloud says so
# with CLAUDE_CODE_REMOTE=true or AGENT_SYNC_CLOUD) it runs agent-sync, installing it first when
# no install step ran. On any failure it exits 0 and the tool goes on.
home="${AGENT_SYNC_HOME:-$HOME/.agent-sync}"
if [ ! -f "$home/cloud/installed" ] && [ "${CLAUDE_CODE_REMOTE:-}" != true ] &&
  [ -z "${AGENT_SYNC_CLOUD:-}" ]; then
  exit 0
fi
bin="$home/bin/agent-sync"
if [ ! -f "$home/cloud/installed" ] || [ ! -x "$bin" ]; then
  # Not on stdin, which holds the tool's event, and not on stdout, which the tool reads.
  sh "$(dirname "$0")/install.sh" </dev/null >&2 || exit 0
fi
[ -x "$bin" ] || exit 0
exec "$bin" "$@"
