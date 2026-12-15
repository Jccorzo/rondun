#!/bin/bash
# One nightly run of the real-limit suite, for a scheduled job on the owner's Mac.
# Not for CI: it uses the tools installed on this Mac, at whatever version they are.
#
#   scripts/limit-nightly.sh <worktree> <log folder> [--dry-run]
#
# <worktree> is a worktree kept only for this job, on its own branch. The run:
# 1. refuses if the worktree has changes or its branch isn't the one it was made with;
# 2. fast-forwards that branch to the local main (never merges, never rewrites);
# 3. refuses if less than 30 GB is free;
# 4. runs scripts/limit-bench.sh and appends to <log folder>/limit-nightly.log
#    (output) and <log folder>/limit-results.tsv (date, commit, from, to, versions,
#    minutes from stop to the next tool's first tool call);
# 5. deletes the worktree's target/ on every exit.
# It installs nothing and updates no tool. docs/owner-steps.md says how to schedule it.
set -euo pipefail

if [ $# -lt 2 ]; then
  echo "usage: $0 <worktree> <log folder> [--dry-run]" >&2
  exit 2
fi
worktree=$1
logs=$2
dry=${3:-}

export PATH="$HOME/.cargo/bin:$HOME/.local/bin:$HOME/.grok/bin:/opt/homebrew/bin:/usr/local/bin:/usr/bin:/bin:/usr/sbin:/sbin"
mkdir -p "$logs"
log="$logs/limit-nightly.log"
results="$logs/limit-results.tsv"
exec >>"$log" 2>&1

echo "== $(date -u +%Y-%m-%dT%H:%M:%SZ)"
cd "$worktree"
branch=$(git branch --show-current)
case "$branch" in
  ''|main) echo "refused: $worktree must be on its own branch, not main"; exit 1;;
esac
if [ -n "$(git status --porcelain)" ]; then
  echo "refused: $worktree has changes"
  exit 1
fi
git merge --ff-only main
test "$(git rev-parse HEAD)" = "$(git rev-parse main)"
free_kb=$(df -k / | awk 'NR==2 {print $4}')
if [ "$free_kb" -lt 31457280 ]; then
  echo "refused: less than 30 GB free"
  exit 1
fi
commit=$(git rev-parse --short HEAD)
echo "commit $commit"

if [ "$dry" = "--dry-run" ]; then
  scripts/limit-bench.sh --dry-run
  exit 0
fi

trap 'rm -rf "$worktree/target"' EXIT
pairs=$(mktemp "${TMPDIR:-/tmp}/rn-results.XXXXXX")
status=0
RONDUN_BENCH_RESULTS="$pairs" scripts/limit-bench.sh --success-output immediate || status=$?
day=$(date -u +%Y-%m-%d)
while IFS= read -r line; do
  printf '%s\t%s\t%s\n' "$day" "$commit" "$line" >> "$results"
done < "$pairs"
rm -f "$pairs"
echo "exit $status"
exit "$status"
