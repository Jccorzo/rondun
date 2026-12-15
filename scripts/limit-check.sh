#!/bin/sh
set -eu
cat <<'CHECK'
Use this sheet when each tool next reaches a real usage limit.
Record the date, macOS version, source and destination versions and answers in
docs/open-questions.md under H4. Leave out account details, paths and messages.
CHECK
for tool in 'Claude Code' Codex 'Grok Build terminal' Antigravity; do
  printf '\n%s\n' "$tool"
  cat <<'CHECK'
[ ] One notification arrived within a minute of the stop.
[ ] One click started the chosen tool in the same folder (a new worktree only
    when another agent was working there).
[ ] The tool kept its sign-in, settings and normal hooks.
[ ] The old session showed Continued elsewhere after the new one started.
[ ] The handover (summary.md and the prompt) listed every instruction you gave
    and the expected test results.
[ ] Note any file read outside the repository, or mark it not observed.
CHECK
done
