#!/bin/bash
# Checks that a store written by an older release opens with today's code and keeps its work.
#
#   scripts/upgrade-check.sh [<old commit>]
#
# The old commit defaults to the one whose subject is "Release 0.1.4". In a throwaway home it:
# 1. builds that commit's `rondun` in a detached worktree under a temporary folder;
# 2. with it, records a Claude Code session in a throwaway repository from that commit's own
#    hook samples (start, prompt, edit, usage limit), saves a checkpoint of uncommitted work, and
#    hands the work over to Codex (`continue --with codex --print`), which makes a takeover;
# 3. builds today's `rondun` and runs `board`, `checkpoint show` and a second
#    `continue --print` against the same home;
# 4. fails unless the store moved to today's version and kept its sessions, takeovers and
#    checkpoints, and the old checkpoint is still listed.
# No tool is started and no real home is read: HOME is the temporary folder, and every command
# runs with a cleared environment. The temporary folder, with the old build, is removed at the
# end. It changes no version.
set -euo pipefail

root=$(cd "$(dirname "$0")/.." && pwd)
old=${1:-$(git -C "$root" log --format=%h -1 --grep='^Release 0\.1\.4$')}
[ -n "$old" ] || { echo "upgrade-check: no old commit given or found" >&2; exit 2; }
command -v sqlite3 >/dev/null || { echo "upgrade-check: needs sqlite3" >&2; exit 2; }
say() { printf 'upgrade-check: %s\n' "$*" >&2; }
fail() { say "FAILED: $*"; exit 1; }

tmp=$(mktemp -d /private/tmp/rn-upgrade.XXXXXX)
cleanup() {
  git -C "$root" worktree remove --force "$tmp/old" >/dev/null 2>&1 || true
  if [ -n "${RONDUN_UPGRADE_KEEP:-}" ]; then say "kept $tmp/home"; rm -rf "$tmp/old"; else rm -rf "$tmp"; fi
}
trap cleanup EXIT

say "building rondun at $old"
git -C "$root" worktree add --detach --quiet "$tmp/old" "$old"
(cd "$tmp/old" && cargo build --quiet --locked -p cli --bin rondun)
old_bin="$tmp/old/target/debug/rondun"
say "building today's rondun"
(cd "$root" && hushrun run dev -- cargo build --quiet --locked -p cli --bin rondun >&2)
new_bin="$root/target/debug/rondun"

home="$tmp/home"
repo="$home/work/shop"
mkdir -p "$repo"
# Every command runs here, with nothing from the caller's environment but these.
run() { # dir program args…
  local dir=$1
  shift
  (cd "$dir" && env -i HOME="$home" PATH=/usr/bin:/bin:/usr/sbin:/sbin USER=tester \
    LANG=en_US.UTF-8 TMPDIR="$tmp" "$@")
}
run "$repo" git init -q
run "$repo" git -c user.name=Test -c user.email=test@example.invalid commit -q --allow-empty -m first
printf 'cart\n' > "$repo/cart.txt"

# The old release's own samples, with the sample's paths replaced by the throwaway ones.
event() { # sample name
  local file="$tmp/old/crates/testkit/hooks/claude-code/$1.json"
  local arg
  arg=$(/usr/bin/python3 -I -c 'import json,sys; print(json.load(open(sys.argv[1]))["event_arg"])' "$file")
  /usr/bin/python3 -I -c '
import json, sys
s = json.load(open(sys.argv[1]))
text = json.dumps(s["input"]).replace("/Users/someone/work/shop", sys.argv[2]).replace("/Users/someone", sys.argv[3])
print(text)' "$file" "$repo" "$home" > "$tmp/event.json"
  run "$repo" "$old_bin" hook "$arg" --agent claude-code < "$tmp/event.json" > /dev/null
}
say "recording a session with the old release"
session=$(/usr/bin/python3 -I -c 'import json,sys; print(json.load(open(sys.argv[1]))["input"]["session_id"])' \
  "$tmp/old/crates/testkit/hooks/claude-code/session-start.json")
for name in session-start user-prompt-submit post-tool-use-edit stop-failure-rate-limit; do
  event "$name"
done
store=$(find "$home" -name local.db -path '*rondun*' | head -n 1)
[ -n "$store" ] || fail "the old release wrote no store under the throwaway home"
# In that release a takeover is of an item; the edit made one, as a session's work.
item=$(sqlite3 "$store" 'SELECT id FROM items ORDER BY rowid LIMIT 1')
[ -n "$item" ] || fail "the old release made no item from the edit"
# The store's own id of the session, not the tool's.
session_id=$(sqlite3 "$store" "SELECT id FROM sessions WHERE external_id='$session'")
# The hooks start a save of their own in the background; wait for it, then save once more.
for _ in $(seq 1 40); do
  run "$repo" "$old_bin" checkpoint save --session "$session_id" --agent claude-code --item "$item" \
    > "$tmp/save.txt" 2>&1 || true
  grep -q "being saved now" "$tmp/save.txt" || break
  sleep 0.5
done
grep -q "Saved checkpoint" "$tmp/save.txt" || fail "the old release saved no checkpoint: $(cat "$tmp/save.txt")"
run "$repo" "$old_bin" continue --with codex --print > /dev/null
count() { sqlite3 "$store" "SELECT count(*) FROM $1"; }
before_version=$(sqlite3 "$store" 'PRAGMA user_version')
before_sessions=$(count sessions)
before_takeovers=$(count takeovers)
before_shown=$(run "$repo" "$old_bin" checkpoint show)
say "old store: version $before_version, $before_sessions sessions, $before_takeovers takeovers"
[ "$before_sessions" -ge 1 ] && [ "$before_takeovers" -ge 1 ] || fail "the old release recorded no session or takeover"
printf '%s\n' "$before_shown" | grep -q . || fail "the old release saved no checkpoint"

say "opening the same home with today's rondun"
run "$repo" "$new_bin" board > "$tmp/board.txt" || fail "board: $(cat "$tmp/board.txt")"
after_shown=$(run "$repo" "$new_bin" checkpoint show) || fail "checkpoint show"
after_version=$(sqlite3 "$store" 'PRAGMA user_version')
want_version=$(sed -n 's/^pub const VERSION: i64 = \([0-9]*\);/\1/p' "$root/crates/store/src/schema.rs")
[ "$after_version" = "$want_version" ] || fail "the store is at version $after_version, not $want_version"
[ "$(count sessions)" = "$before_sessions" ] || fail "sessions went from $before_sessions to $(count sessions)"
[ "$(count takeovers)" = "$before_takeovers" ] || fail "takeovers went from $before_takeovers to $(count takeovers)"
[ -z "$(sqlite3 "$store" 'PRAGMA foreign_key_check')" ] || fail "foreign keys don't hold after the move"
first_old=$(printf '%s\n' "$before_shown" | head -n 1 | awk '{print $1}')
printf '%s\n' "$after_shown" | grep -qF -- "$first_old" || fail "the old checkpoint ($first_old) is not listed any more"
run "$repo" "$new_bin" continue --with grok --print > /dev/null || fail "continue --print on the moved store"
say "passed: version $before_version to $after_version, $before_sessions sessions, $before_takeovers takeovers and the checkpoints kept"
