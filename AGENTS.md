# rondun (public repository)

The `rondun` command, its background process, the desktop app, and the contract shared with
the private server: `crates/rules` (every state, move and word) and `crates/api` (every JSON
shape). Open questions are in `docs/open-questions.md`; add yours there instead of asking.

Plans, proposals, notes and other documents you write for the owner are not open questions:
save them as rondun project files with `sync_file_write`, in the project that holds this
repository (plans as `personal/plans/<name>.md`), before you say you are done. Not as files in
`docs/`. Through the connector, pass the repository and leave the project out; never reuse a
project id noted earlier.

Write plain, simple English in docs, comments and messages. No marketing words.

## State

Anything with a lifecycle has one representation and one place that decides its moves. Here that
place is `crates/rules`: an enum per machine, one `*_step` function per machine, the words people
see, and the actions each reader may take. Other crates call `rules`; they never keep a copy of a
state, a word or a guard. The guard sits in the write: SQL that changes a state checks the old
state in its `WHERE`, and versions come back as 409. Time is passed in (`rules::Millis`); a
verdict that depends on time is computed when read.

## Checks in this repository

- Before you push: commit, then `hushrun ready`. Run the commands it prints. Push only when it
  says the code is ready. The pre-push hook refuses an agent's push until then.
- While you work, run partial checks through hushrun too, so compiled crates are reused:
  `hushrun run dev -- cargo nextest run -p adapters`. Plain `cargo build` and `cargo test` work,
  but what they compile isn't kept, and later runs in this worktree reuse less.
- Work in your own git worktree. Passes and compiled crates are shared between worktrees on this
  machine.
- Don't set RUSTFLAGS, RUSTC_WRAPPER or CARGO_TARGET_DIR. Don't add a build.rs that reads the
  time, git or the environment. Each one stops compiled crates from being reused.
- OS-specific code goes in crates/platform only. Paths from a tool's event are text with a style,
  not std::path::Path. Files are replaced only through platform::replace_file. These crates
  are also tested on Windows: store, local-core, cli, checkpoint, settings-writer.
- This repository is public. No server code, no secret, no customer data, no private URL in it.
- Added a crate or a path dependency: run `cargo xtask scopes` and commit hushrun.yaml with it.
- Changed crates/rules or crates/api: run `cargo xtask gen` and commit the generated files.
  The private server picks the change up later, by its own commit.
- Every commit carries `Signed-off-by:` (`git commit -s`).
- Desktop: use the cargo aliases in .cargo/config.toml (run with hot-ui, test with
  test-support and hot-ui, release with none). Never `--all-features`: each other feature set
  compiles GPUI again.
- Keep a change to Cargo.lock in its own commit when you can: it reruns every Rust check.
- When you report back, say which checks hushrun skipped and which `hushrun ready` says CI
  still runs.

The checks and their exact commands are the `hushrun run` lines of `.github/workflows/ci.yml`.
The Postgres rule test needs a server: `RONDUN_PG_URL='postgres:///postgres?host=/tmp'`
(Postgres 18 runs on this machine).

## Parallel work

Several agents build this repository and the private one at the same time. Each owns an area.

### Your worktree

- Branch `<area>` from the table below, in a worktree at
  `/Users/camilo/Documents/rondun/wt/<area>`:
  `git -C /Users/camilo/Documents/rondun/rondun worktree add ../wt/<area> -b <area> main`.
  Branch names are unique across both repositories (the private ones start with `server-`, or
  are `web`, `site`, `deploy`).
- Never work in the main checkout (`rondun/`): `scripts/land.sh` moves `main` there.
- The remote is `origin`, the public GitHub repository `Jccorzo/rondun`. Push `main` only
  when the owner asks, and only after `hushrun ready` says it is ready. Never push other
  branches, except a `windows-beta-<version>` branch for a release's Windows build, and never
  force-push.

### Who owns what

| Area (branch) | Owns | cli module |
|---|---|---|
| `contract` | `crates/rules`, `crates/api`, `contract/` (shared, see below) | none |
| `adapters` | `crates/adapters`, hook samples under `crates/testkit/hooks/` | `cmd/hook.rs` |
| `settings-writer` | `crates/settings-writer` | `cmd/connect.rs` (connect, disconnect, doctor, uninstall) |
| `platform` | `crates/platform` | none |
| `checkpoint` | `crates/checkpoint` | `cmd/checkpoint.rs` (checkpoint, continue) |
| `store` | `crates/store` | `cmd/board.rs` (board, claim, release) |
| `local-core` | `crates/local-core` | `cmd/core.rs`, `cmd/mcp.rs` |
| `team` | sign-in, join and leave on the client; the server side is `server-people` | `cmd/team.rs` (sign-in, sign-out, join, leave) |
| `desktop` | `desktop/*` | none |
| `files-contract` | project files: `crates/rules/src/project*.rs`, `crates/api/src/project.rs` and their additions, generated files | none |
| `files-store` | project files: `crates/store/src/projects.rs`, `project_files.rs`, store version 6 | none |
| `files-core` | project files: `crates/local-core/src/files/`, the four tools, the socket routes, `platform` additions | `cmd/files.rs` |
| `files-plan` | the session plan: `crates/checkpoint` (`session_plan.rs`, handover), `local-core/src/transfer.rs` | `cmd/checkpoint.rs` |
| `files-hook` | project files in hooks and sandboxes: `cmd/hook*`, `local-core/src/files/cloud.rs`, `settings-writer` cloud files | `cmd/hook.rs` |
| `files-desktop` | the desktop app's project files: `desktop/*` | none |
| shared | `crates/testkit`, `crates/cli/src/main.rs` and `cmd/mod.rs`, `xtask/`, root `Cargo.toml`, `Cargo.lock`, `hushrun.yaml`, `.github/`, `scripts/`, this file | none |

In the private repository (`rondun-server`): `server-sync`, `server-checkpoints`,
`server-people`, `server-github`, `web`, `site` and `deploy`; its AGENTS.md has the table.

Stay inside your area. If you need a change in another area, write it as a small separate commit
and say so in its message, or leave a note in `docs/open-questions.md`.

### Shared files

`crates/rules`, `crates/api`, `crates/testkit`, the root `Cargo.toml` and `Cargo.lock` rerun
everyone's checks and conflict easily. Change them only in small commits of their own, with a
line in the message saying so (`Shared: adds rules::claim::renew_all.`), and land them quickly,
before the work that uses them. A new dependency in a crate's own `Cargo.toml` changes
`Cargo.lock`: commit the two together, apart from your code.

### Landing

`scripts/land.sh <area>` lands your branch on `main`:

1. it waits for the landing lock (`.git/rondun-land.lock`, released on every exit);
2. merges `main` into your branch, in your worktree (a conflict stops it: fix it, commit, rerun);
3. runs every check `hushrun ready` lists for the merged code, through hushrun, so checks this
   code already passed are skipped;
4. fast-forwards `main` in the main checkout to your branch.

It never force-pushes, rebases or rewrites a commit. Commit everything before you run it.

### Commits

- Plain messages that say what changed. Don't name plans or milestones.
- `git commit -s`, and end every message with
  `Claude-Session: https://claude.ai/code/session_0149PWr4zVUZZgf9HiZBK3XC`.

### Disk

Keep at least 25 GB free (`df -h /`). When you finish, delete your own worktree's `target/`
(`rm -rf /Users/camilo/Documents/rondun/wt/<area>/target`). Never delete anything you
didn't create.

<!-- hushrun:start (hushrun init writes this block; run it again to update it) -->
## Before you push: hushrun

This repository's checks run through hushrun, which skips a check when this exact code already
passed it: on this machine, and in CI once the repository shares its results. Commit, then run
`hushrun ready` (`npx hushrun ready` where hushrun is a dev dependency). Run the commands it
prints, fix what fails, and push once it says the code is ready.

The pre-push hook refuses a coding agent's push until then, and `hushrun ready` installs it in a
clone that has none. Don't use `--no-verify` unless a person asks you to. If a check can't run on
this machine, tell the person what it needs. When you report back, say which checks hushrun skipped
and which `hushrun ready` said CI still runs. Before you finish, run `hushrun flush`: it sends any
result that waited on this machine while the backend was out of reach. More:
https://hushrun.com/docs/for-agents.md
<!-- hushrun:end -->
