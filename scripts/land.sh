#!/usr/bin/env bash
# Lands a branch on main: scripts/land.sh <branch>
#
# 1. Takes the landing lock: a folder made with mkdir under the repository's .git, so two landings
#    never interleave. It is released on every exit. A lock whose process is gone is taken over.
# 2. Merges main into the branch, in the branch's own worktree. A conflict stops here: the merge
#    is aborted and the branch is left as it was.
# 3. Runs the commands `hushrun ready` prints for the merged code, then asks again: every check
#    must have passed here or be one only CI can run.
# 4. Fast-forwards main in the main checkout to the branch, only if main is still the commit
#    that was merged (compare and set). If main moved, it merges again (at most 3 times).
#
# It never force-pushes, rebases or rewrites a commit, and it pushes nothing.
# Environment: LAND_LOCK_WAIT, seconds to wait for the lock (default 3600).
set -euo pipefail

die() { echo "land: $*" >&2; exit 1; }

[ $# -eq 1 ] || die "usage: scripts/land.sh <branch>"
branch=$1
[ "$branch" != main ] || die "main lands nothing on itself"

common=$(git rev-parse --path-format=absolute --git-common-dir)
git -C "$common" rev-parse --verify --quiet "refs/heads/$branch" >/dev/null || die "no branch $branch"

# The worktree that has each branch checked out.
worktree_of() {
  git -C "$common" worktree list --porcelain | awk -v ref="refs/heads/$1" '
    /^worktree / { path = substr($0, 10) }
    $0 == "branch " ref { print path; exit }'
}
main_dir=$(worktree_of main)
branch_dir=$(worktree_of "$branch")
[ -n "$main_dir" ] || die "main isn't checked out anywhere; check it out in the main checkout"
[ -n "$branch_dir" ] || die "$branch isn't checked out in a worktree"

clean() { [ -z "$(git -C "$1" status --porcelain --untracked-files=normal)" ]; }
clean "$branch_dir" || die "$branch_dir has uncommitted changes; commit them first"

# 1. The lock.
lock="$common/agent-sync-land.lock"
wait_max=${LAND_LOCK_WAIT:-3600}
waited=0
have_lock=0
release() {
  if [ "$have_lock" = 1 ]; then rm -rf "$lock"; fi
}
trap release EXIT
trap 'exit 130' INT TERM HUP
while ! mkdir "$lock" 2>/dev/null; do
  holder=$(cat "$lock/pid" 2>/dev/null || true)
  if [ -n "$holder" ] && ! kill -0 "$holder" 2>/dev/null; then
    # The landing that held it is gone; take its lock over in one rename, so two waiters can't
    # both do it.
    if mv "$lock" "$lock.stale.$$" 2>/dev/null; then
      rm -rf "$lock.stale.$$"
      echo "land: removed the lock of a landing that stopped (pid $holder)"
    fi
    continue
  fi
  [ "$waited" -lt "$wait_max" ] || die "waited ${wait_max}s for the landing lock (held by pid ${holder:-?})"
  if [ $((waited % 30)) = 0 ]; then echo "land: waiting for the landing lock (held by pid ${holder:-?})"; fi
  sleep 1
  waited=$((waited + 1))
done
have_lock=1
echo $$ > "$lock/pid"
echo "$branch" > "$lock/branch"

trailer=$(git -C "$branch_dir" log -1 --format='%(trailers:key=Claude-Session,valueonly)' "refs/heads/$branch" -- | head -1)

for attempt in 1 2 3; do
  # 2. Merge main into the branch.
  base=$(git -C "$common" rev-parse refs/heads/main)
  if git -C "$branch_dir" merge-base --is-ancestor "$base" HEAD; then
    echo "land: $branch already contains main"
  else
    # The sign-off first and the Claude-Session line last, as on every commit here.
    signer=$(git -C "$branch_dir" var GIT_COMMITTER_IDENT | sed 's/ [0-9]* [-+][0-9]*$//')
    message="Merge main into $branch

Signed-off-by: $signer"
    if [ -n "$trailer" ]; then message="$message
Claude-Session: $trailer"; fi
    if ! git -C "$branch_dir" merge --no-ff -m "$message" "$base"; then
      git -C "$branch_dir" merge --abort || true
      die "main doesn't merge cleanly into $branch: merge it yourself, commit, and run this again"
    fi
  fi
  tip=$(git -C "$branch_dir" rev-parse HEAD)

  # 3. The checks hushrun ready lists for the merged code.
  plan=$(cd "$branch_dir" && hushrun ready --format json 2>/dev/null || true)
  [ -n "$plan" ] || die "hushrun ready gave no answer in $branch_dir"
  commands=$(printf '%s' "$plan" | python3 -c 'import json,sys; print("\n".join(json.load(sys.stdin)["next"]))')
  if [ -n "$commands" ]; then
    while IFS= read -r command; do
      echo "land: $command"
      (cd "$branch_dir" && bash -c "$command") || die "a check failed on $branch merged with main: $command"
    done <<< "$commands"
  fi
  (cd "$branch_dir" && hushrun ready) || die "hushrun ready doesn't say $branch is ready"

  # 4. Fast-forward main, only from the commit that was merged.
  clean "$main_dir" || die "the main checkout $main_dir has uncommitted changes"
  if [ "$(git -C "$main_dir" rev-parse HEAD)" != "$base" ]; then
    echo "land: main moved while checking; merging again"
    continue
  fi
  git -C "$main_dir" merge --ff-only --quiet "$tip"
  echo "land: main is now $(git -C "$main_dir" rev-parse --short HEAD) ($branch)"
  exit 0
done
die "main kept moving; run this again"
