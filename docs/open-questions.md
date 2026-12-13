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
18. **The download places** are named once, in `crates/settings-writer/src/release.conf`:
    `DOWNLOAD_BASE` (a `.invalid` placeholder until there is a domain, which the scripts skip)
    and `GITHUB_REPOSITORY` (a placeholder, `agent-sync/agent-sync`, until the repository is on
    GitHub). release.yml fills them into the install scripts; `connect --cloud` writes them into
    the cloud install script. The file sits in `settings-writer/src` because `include_str!` may
    only read inside a crate's `src/` (xtask scopes).
19. **Archive names.** dist names archives after the package, `cli-<target>`; release.yml
    renames them to `agent-sync-<target>.tar.gz` / `.zip` before checksums. If the `cli`
    package is renamed `agent-sync`, drop that step.
20. **`connect --cloud` and the settings writer.** `settings_writer::cloud` writes a JSON file
    only when it doesn't exist (`.claude/settings.json`, `.cursor/hooks.json`,
    `.cursor/environment.json`, `.agents/environment.json`); for an existing one it shows the
    entries to add by hand. The settings writer's insert-as-text engine should take these over
    (a cloud line form: `sh "<repo>/.agent-sync/cloud/hook.sh" hook <event> --agent <tool>`).
    Its cloud hook lists copy the local ones of `tools.rs` minus what each cloud doesn't run
    (Grok Build cloud: no `sessionStart`/`sessionEnd`); one table in `adapters` should hold both.
    Writes go through a local temp-and-rename in `cmd/cloud.rs` until `platform::replace_file`
    lands; switch to it then.
21. **How a hook knows it is in a cloud.** `hook.sh` runs only when the install step ran in this
    sandbox (`~/.agent-sync/cloud/installed`), or `CLAUDE_CODE_REMOTE=true`, or
    `AGENT_SYNC_CLOUD` is set. So on a teammate's laptop the committed hooks do nothing and
    nothing is counted twice. Grok Build's own cloud variable is unknown (probe 2); its
    `.cursor/environment.json` install step leaves the mark instead.
22. **A committed hook on Windows without Git Bash.** Claude Code runs the cloud hook line in
    PowerShell there, where `sh` may not exist: the hook fails (not blocking) on each event.
    Probe 7 decides the form (05, 4.4). Until then the line stays `sh "…/hook.sh" …`.
23. **`agent-sync checkpoint --agent <tool>`** is what the `AGENTS.md` sections for Codex Cloud
    and Remote Agents ask the agent to run. The checkpoint area owns that command; today it has
    only `show` and `delete`.
24. **Updating the command on Windows.** `install.ps1` does the rename steps with a stamp file
    per version (`update-<version>.stamp`). `agent-sync update` and the command's own start
    should run the same steps (finish a crashed update, delete `agent-sync.old-*.exe` nothing
    runs): `platform` owns that code. install.ps1 and scripts/test-install.ps1 were reviewed but
    not run: this Mac has no PowerShell, and the PowerShell container hung under emulation. Run
    `pwsh -File scripts/test-install.ps1` on Windows (probe 7) or add it to CI's Windows job.
25. **The server's lowest version, in a sandbox.** The cloud install script asks
    `<server>/v0/version` without a key, so that route must answer without one (it is `Both`
    in `api::ROUTES`). `connect --cloud --server <url>` names the server until the team
    commands store it.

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
