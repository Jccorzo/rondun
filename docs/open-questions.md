# Open questions

Questions found while setting up the workspace, each with what the code does until someone
decides. Add new ones at the end; when one is decided, write the decision and the date under it.

1. **Time on the wire.** `api::Time` is milliseconds since the Unix epoch, as a JSON number, the
   same as `rules::Millis`. Plan 01 doesn't say. RFC 3339 strings would be easier to read in logs;
   numbers are what the rules compare. Kept as numbers.
2. **The local team segment.** A repository whose home is this machine uses `local` as the
   `{team}` segment of the routes (`api::LOCAL_TEAM`), so the local socket and the server share
   paths. Plan 01, 4.1 doesn't name it.
3. **Takeover offer lifetime.** Plan 01, 3.6 has no length for an open offer, so
   `rules::takeover` has no expiry move. `api::views::TakeoverView` carries `offered_until`, 30
   minutes in the examples. If offers should lapse, add the move and the constant to
   `rules::takeover`, evaluated when read.
4. **The 138 combinations.** Plan 01, 3.10 counts 138 rule combinations. `rules::sql::combinations`
   checks 170 (every value of every input), plus 64 pairs of paths. The 138 reading is 12 + 56 +
   48 + 14 + 8: item status only with a claim of live, paused, expired or none, and share status
   only for the machine and team homes. Both pass in SQLite and Postgres 18.
5. **Postgres tests outside `contract-test`.** 06, 3.5 gives `contract-test` as
   `cargo nextest run -p rules -p api`. The Postgres test needs a server, so `contract-test` runs
   with `-E 'not binary(pg_*)'` and `rules-pg` runs the `pg_*` binaries, in a job with a Postgres
   service. Locally: `AGENT_SYNC_PG_URL='postgres:///postgres?host=/tmp' cargo nextest run -p rules --test 'pg_*'`.
6. **settings-writer depends on platform.** 06, 2.2 lists `settings-writer` with no internal
   dependency, but 2.1 says files are replaced only through `platform::replace_file`. The manifest
   has the edge; the scopes follow it.
7. **Clippy groups.** 06, 3.5 has one `local-clippy` over the local crates. Here each group's
   `-p` list equals its test's, so a scope holds whole every crate its clippy lints:
   `settings-writer-clippy`, `checkpoint-clippy` and `platform-clippy` are their own checks.
8. **macOS deployment target.** desktop/experience.md, 12.5 mentions `MACOSX_DEPLOYMENT_TARGET`.
   `.cargo/config.toml` holds only the aliases for now; the desktop work decides whether to set it
   there (it changes every compiled crate's key) or only in the bundle step.
9. **TLS stack.** hushrun uses rustls with ring. `deny.toml` bans OpenSSL and native-tls; which
   provider the HTTP client uses is left to the `local-core` owner.
10. **GPUI not compiled yet.** `gpui-kit = "=0.13.0"` and `hot-ui = "=0.2.0"` are pinned in
    `[workspace.dependencies]`, but no desktop crate uses them, so Cargo warns that they are
    unused. The desktop work adds them, with the Cargo.lock change, in its own commit.
11. **Brand fonts.** Inter and IBM Plex Mono are not in `brand/fonts` yet: the Fontsource
    packages named in the brand guidelines weren't found on this machine. Add the static files,
    unmodified, with `OFL.txt` beside them.
12. **The repository's URL.** `[workspace.package] repository` is left out until the repository
    has its final name; cargo-dist's installers need it before the first release.
13. **Release workflow.** `release.yml` is written by hand (06, 5.4 wants it to run only on a
    `v*` tag in the `release` environment, and dist's generated file also runs on pull requests).
    `actions/download-artifact` is pinned by tag, not commit; pin it before the first release.
14. **`repository:` in hushrun.yaml** is a placeholder, `localhost/agent-sync/agent-sync`:
    `hushrun ready` refuses to run without one, and there is no remote yet. `backend` is written
    by `hushrun init`, the owner's step. Until then results stay on each machine and CI runs
    every check.
15. **Example answers' reader.** Each file in `contract/examples/` shows the actions for one
    reader: the holder's own person, an owner, in the desktop app. Other readers' actions are
    computed by `rules::actions` and tested there, not written as files.
16. **The answer to a question.** The request is `AnswerRequest` (route `message_answer`), so
    that `MessageAnswer` isn't confused with the `One<MessageView>` answer, which is named
    `MessageViewAnswer`.
17. **Action paths.** Plan 01, 4.1 writes actions as `{claim}:release`. Axum (matchit) matches
    one parameter per segment and no text after it, so actions are their own segment:
    `/claims/{claim}/release`. A test in `api::routes` keeps every path that way.
18. **The store's views read the time.** SQLite views can't take a parameter, and `claim_status`
    and `session_word` depend on `now`. The store makes them TEMP views on every connection, from
    `rules::sql`, reading `now` from a one-row TEMP table that each read sets first. A verdict
    that depends on time is computed on read; `sqlite3` on `local.db` sees only the tables.
19. **Events of an unknown conversation.** Tools don't always send a start (agent-sync connected
    mid-conversation), so any event but `end` starts the session. Event order uses `Event.seq`,
    which the hook takes from the clock in nanoseconds: a late event (from the spool) never undoes
    a newer one, but two processes with a clock step backwards could order wrongly.
20. **The team's copy is the board's JSON.** `store::Store::save_copy` keeps the last `Board` the
    core read, with its feed number and `as_of`, and `board()` answers with it for a team
    repository. Teammates' claimed paths aren't in `Board`, so the edit check before an edit
    doesn't see them yet: it needs a claims-with-paths read from the server, or paths in
    `ClaimView` on the board.
21. **Outbox rows.** Kinds are `join` (a `JoinRequest`), `change` (one `Change` for `/batch`) and
    `request` (`{"route", "params", "body"}` for any other machine route). Item ids are mapped to
    the team's when read, by replacing every string equal to a mapped local id.

## Hooks and adapters

Numbered H1, H2, … so they don't collide with the list above.

H1. **Hook samples that are documented, not recorded.** Claude Code 2.1.346 and agy 1.5.30
    events in `crates/testkit/hooks/` are recorded from real runs in a throwaway repository with
    project-level hooks. Codex (codex-cli 0.177.4) and Grok Build's terminal (grok 1.0.112) are
    installed, but neither runs project hooks without trust saved in the person's own `~/.codex`
    or `~/.grok`, and with a temporary home they have no sign-in; the desktop app isn't
    installed. Their samples are written from the hook references (Grok's also from the docs
    built into the `grok` binary) and say so in `source`. Record them once someone can run them
    with a throwaway account.
H2. **What the tools do with our answers (tested 2026-12-13).** Claude Code: `additionalContext`
    on `PreToolUse` with no decision reaches the model and the edit goes ahead; a hook command
    that doesn't exist (exec form) only prints a notice at the session end. agy 1.5.30: `deny`
    with `reason` reaches the model; `allow` with `reason` does not, so a warning before an edit
    waits for the session's next `PreInvocation`, where `injectSteps` reaches it; a missing hook
    command lets every tool call through. Plan 01, section 5 says Grok Build's terminal has no
    documented way to warn: the docs inside grok 1.0.112 document `additionalContext` on
    `PreToolUse` and `PostToolUse`, so the adapter uses it there (not tested).
H3. **Grok Build's desktop app blocks a `preToolUse` whose output isn't valid JSON.** So even the
    fail-open answer prints `{"permission":"allow"}` there. A hook command that doesn't exist
    exits non-zero with no output, which the docs say fails open; not tested.
H4. **Codex's limits.** `Stop` doesn't say why. A `PostModelRequest` with `status: failed` and an
    error that reads as a usage limit or billing pauses the session; other failed requests may
    be retried and are ignored (the lease covers a dead session). Not tested on a real limit.
H5. **Worktrees share a repository.** The hook names a repository by its cleaned `origin` address
    (else `path:<top folder>`), read from `.git/config` without running git. Two worktrees of
    one repository are then one repository, and edits of one file in both warn. If separate
    worktrees should not warn each other, key by the top folder as well.
H6. **Hook budget and input size.** The hook answers within 2 s (0.7 s for a session end: Claude
    Code gives all end hooks 1.5 s together, Codex 1 s), else it prints the "nothing to say"
    answer and exits 0. It reads at most 8 MiB of input: a `Write` of a larger file is dropped
    whole, so it gets no warning.
H7. **Claude Code's attended flag.** `claude -p` sets `CLAUDE_CODE_SESSION_ATTENDED=0` for its
    hooks (seen in a recorded run; not documented). The adapter reads it only when the input is
    Claude Code's own, because Claude Code's variables leak into every program it starts (agy's
    recorded hooks saw `CLAUDECODE=1`).
22. **Where settings changes are recorded.** Plan 01, 2 puts the `setup_changes` rows in the local
    SQLite store, which has no such table yet. Until it does, the command keeps the same rows in
    `<data>/setup-changes.json`, written whole under a lock (`settings_writer::FileJournal`). The
    writer reaches them only through the `settings_writer::Journal` trait, whose one method
    loads, changes and saves under one lock. When the store adds the table, implement `Journal`
    over it and import the file once.
23. **A piece someone else removed.** Plan 01's table has no move for an applied change whose
    piece is no longer in the file (the person deleted it, or the file). Without one, that row
    would block every later connect. `rules::setup::SetupMove::Gone` (`applied → undone`, nothing
    to remove) was added.
24. **Undo after the tool rewrote the file.** Claude Code rewrites `settings.json` with its own
    spacing when a setting changes, so our exact text can be gone while our entries are still
    there. Undo then removes our entries by content, with the members we created, when each is
    found once and unedited; the rest stays as the tool wrote it. An edited entry is refused,
    as plan 01 says.
25. **The hook table is in `settings-writer`**, `crates/settings-writer/src/tools.rs`, not in
    `adapters` as 05, 9.2 says: `adapters` had none yet. Choices made there: Claude Code's
    `PreToolUse` matches `Edit|Write|MultiEdit|NotebookEdit`; Codex's and Grok Build's run for
    every tool and the adapter filters; Antigravity's matcher is `.*`; timeouts of 5 or 10 s, 3
    for Codex's `SessionEnd`. The line must not change between versions (Codex asks again).
26. **Grok Build has two files.** The desktop app's `~/.cursor/hooks.json` and the terminal's
    `~/.grok/hooks/agent-sync.json`, both with `--agent cursor`. The terminal also reads
    `.cursor/hooks.json` and `.claude/settings.json`, so one event can arrive two or three times;
    the store must drop repeats (plan 01, 5).
27. **Hook lines on Windows are untested.** Antigravity, Codex (`command` and `commandWindows`)
    and Grok Build's terminal get the bare `.exe` path and plain arguments; a path with a space
    is put in double quotes, which cmd and Git Bash run but PowerShell does not. Grok Build's
    desktop app gets `& 'path' …` for PowerShell. Probe 7 should run each.
28. **Codex approval can't be read.** Whether Codex trusts our hook is kept inside Codex.
    `doctor` says "Needs your approval" until an event from Codex arrives, and events come from
    the store, which `doctor` doesn't read yet: it passes "no event since added" for every tool.
29. **`connect` without a tool** connects the tools whose folder exists in the home folder
    (`~/.claude`, `~/.gemini`, `~/.codex`, `~/.cursor` or `~/.grok`); with none, Claude Code.
    It writes only with a yes on a terminal or `--yes`; without a terminal and without `--yes` it
    exits 2. `CLAUDE_CONFIG_DIR` and `CODEX_HOME` are followed. A settings file that is a link
    stays a link: its target is replaced.
