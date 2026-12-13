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
18. **Where settings changes are recorded.** Plan 01, 2 puts the `setup_changes` rows in the local
    SQLite store, which has no such table yet. Until it does, the command keeps the same rows in
    `<data>/setup-changes.json`, written whole under a lock (`settings_writer::FileJournal`). The
    writer reaches them only through the `settings_writer::Journal` trait, whose one method
    loads, changes and saves under one lock. When the store adds the table, implement `Journal`
    over it and import the file once.
19. **A piece someone else removed.** Plan 01's table has no move for an applied change whose
    piece is no longer in the file (the person deleted it, or the file). Without one, that row
    would block every later connect. `rules::setup::SetupMove::Gone` (`applied → undone`, nothing
    to remove) was added.
20. **Undo after the tool rewrote the file.** Claude Code rewrites `settings.json` with its own
    spacing when a setting changes, so our exact text can be gone while our entries are still
    there. Undo then removes our entries by content, with the members we created, when each is
    found once and unedited; the rest stays as the tool wrote it. An edited entry is refused,
    as plan 01 says.
21. **The hook table is in `settings-writer`**, `crates/settings-writer/src/tools.rs`, not in
    `adapters` as 05, 9.2 says: `adapters` had none yet. Choices made there: Claude Code's
    `PreToolUse` matches `Edit|Write|MultiEdit|NotebookEdit`; Codex's and Grok Build's run for
    every tool and the adapter filters; Antigravity's matcher is `.*`; timeouts of 5 or 10 s, 3
    for Codex's `SessionEnd`. The line must not change between versions (Codex asks again).
22. **Grok Build has two files.** The desktop app's `~/.cursor/hooks.json` and the terminal's
    `~/.grok/hooks/agent-sync.json`, both with `--agent cursor`. The terminal also reads
    `.cursor/hooks.json` and `.claude/settings.json`, so one event can arrive two or three times;
    the store must drop repeats (plan 01, 5).
23. **Hook lines on Windows are untested.** Antigravity, Codex (`command` and `commandWindows`)
    and Grok Build's terminal get the bare `.exe` path and plain arguments; a path with a space
    is put in double quotes, which cmd and Git Bash run but PowerShell does not. Grok Build's
    desktop app gets `& 'path' …` for PowerShell. Probe 7 should run each.
24. **Codex approval can't be read.** Whether Codex trusts our hook is kept inside Codex.
    `doctor` says "Needs your approval" until an event from Codex arrives, and events come from
    the store, which `doctor` doesn't read yet: it passes "no event since added" for every tool.
25. **`connect` without a tool** connects the tools whose folder exists in the home folder
    (`~/.claude`, `~/.gemini`, `~/.codex`, `~/.cursor` or `~/.grok`); with none, Claude Code.
    It writes only with a yes on a terminal or `--yes`; without a terminal and without `--yes` it
    exits 2. `CLAUDE_CONFIG_DIR` and `CODEX_HOME` are followed. A settings file that is a link
    stays a link: its target is replaced.
