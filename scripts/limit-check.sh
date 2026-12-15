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
[ ] Continue opened the chosen tool in a new worktree in one click.
[ ] The tool kept its sign-in, settings and normal hooks.
[ ] The old session showed Continued elsewhere after the new one started.
[ ] restated.md listed every instruction and the expected test results.
[ ] Record any reads outside the worktree, or mark unknown if unobserved.
CHECK
done
