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
   *Settled 2026-12-13 (commit f9ef72b):* `rules::takeover::LOCAL_OFFER_LIFETIME` (24 hours, an
   offer made with `continue` on this machine) and `TEAM_OFFER_LIFETIME` (15 minutes, an open
   offer on the team server blocks every other offer of the item). An offer past its time reads
   `expired` (`TakeoverStatus`, `takeover_status`, also `rules::sql::TAKEOVER_STATUS`), computed
   when read; `TakeoverMove::Lapse` stores it as `cancelled` to make room for the next offer.
   `TakeoverView.state` became `status`.
4. **The 138 combinations.** Plan 01, 3.10 counts 138 rule combinations. `rules::sql::combinations`
   checks 170 (every value of every input), plus 64 pairs of paths. The 138 reading is 12 + 56 +
   48 + 14 + 8: item status only with a claim of live, paused, expired or none, and share status
   only for the machine and team homes. Both pass in SQLite and Postgres 18.
5. **Postgres tests outside `contract-test`.** 06, 3.5 gives `contract-test` as
   `cargo nextest run -p rules -p api`. The Postgres test needs a server, so `contract-test` runs
   with `-E 'not binary(pg_*)'` and `rules-pg` runs the `pg_*` binaries, in a job with a Postgres
   service. Locally: `RONDUN_PG_URL='postgres:///postgres?host=/tmp' cargo nextest run -p rules --test 'pg_*'`.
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
14. **`repository:` in hushrun.yaml** is a placeholder, `localhost/rondun/rondun`:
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
19. **Events of an unknown conversation.** Tools don't always send a start (rondun connected
    mid-conversation), so any event but `end` starts the session. Event order uses `Event.seq`,
    which the hook takes from the clock in nanoseconds: a late event (from the spool) never undoes
    a newer one, but two processes with a clock step backwards could order wrongly.
20. **The team's copy is the board's JSON.** `store::Store::save_copy` keeps the last `Board` the
    core read, with its feed number and `as_of`, and `board()` answers with it for a team
    repository. Teammates' claimed paths aren't in `Board`, so the edit check before an edit
    doesn't see them yet: it needs a claims-with-paths read from the server, or paths in
    `ClaimView` on the board.
    *Contract part settled 2026-12-13 (commit f9ef72b):* `api::views::HolderView.paths` (default
    empty, so saved copies still parse) carries the held claim's paths; the server fills it on
    `GET /board`. The store's edit check reads it.
    **Settled 2026-12-13 (23b3e5c):** the edit check reads teammates' claimed paths
    (`HolderView.paths`) and the files their open sessions edited (`SessionView.touched`) from
    the copy, in the same read, and each line says how old the copy is ("the team's copy is
    from 3 min ago"; minutes rather than a clock time, since the store knows no time zone). A
    claim whose lease ran out, judged from the copy, is not counted. A teammate's edit counts
    while the copy shows the session open, with no time window, as this machine's own edits
    do; the line says how long ago it was. A window (an hour-old edit not warning) would be a
    new rules constant, for the owner.
21. **Outbox rows.** Kinds are `join` (a `JoinRequest`), `change` (one `Change` for `/batch`) and
    `request` (`{"route", "params", "body"}` for any other machine route). Item ids are mapped to
    the team's when read, by replacing every string equal to a mapped local id.

## The core (local-core)

Numbered C1, C2, … so they don't collide with the list above.

C1. **What the core asks the store.** `local_core::local::Local` (outbox, join, leaving, feed
    position, the team's copy) and `LocalApi` (the socket's and the MCP tools' requests) are traits
    in `local-core`, because `store` can't depend on `local-core`. `local_core::stored::StoreLocal`
    implements them on `store::Store`; `local_core::memory::MemoryLocal` in memory, for tests.
C2. **A write that waits.** In a team repository a claim, message or answer made by an agent or
    the app is recorded in the outbox and answered `202 {"share": "waiting", "outbox": n}`; the
    final answer (201, or 409 with the current state) is the row's, once the core sent it. `api`
    has no type for the 202 body yet.
    *Settled 2026-12-13 (commit f9ef72b):* `api::requests::WaitingAnswer`.
C3. **Checkpoint manifest and sizes.** `local_core::upload::manifest` is one line per file,
    `sha256 size name` of the file before encryption, sorted by name; its SHA-256 is
    `manifest_sha256`. The sizes sent at the begin are of the encrypted files (32 bytes more each:
    `checkpoint::crypt`'s mark, nonce and tag), which is what the server finds in the bucket; the
    `sha256` of each file is of its content before encryption, since the key comes after the
    begin. The server's checkpoint routes should check sizes the same way.
C4. **TLS provider.** rustls 0.23.48 marks `crypto::ring::default_provider` deprecated (no
    post-quantum key exchange). The only provider with it, aws-lc-rs, builds C code with cmake, so
    the core keeps ring, like hushrun, with `#[allow(deprecated)]`.
C5. **The surface header.** Calls made for an agent or for the app send `rondun-surface:
    agent|app` (the server's name). The constant lives in `local_core::net::SURFACE_HEADER` until
    `api` names it.
    *Settled 2026-12-13 (commit f9ef72b):* `api::SURFACE_HEADER`, with
    `api::surface_header_value` and `api::surface_from_header`; the core uses them.
C6. **The team server's address.** The public repository names no server. `sign-in` takes
    `--server <url>` or `RONDUN_SERVER`, and keeps it beside the database for the core.
    *Changed 2026-12-13 (desktop sign-in):* `release.conf` names the product's team server
    (`TEAM_SERVER`, `release::team_server`). `local_core::config::sign_in_url` takes the given
    address, else the saved one, else that one, so `rondun sign-in` and the desktop app's Sign
    in need no address. Nothing reaches it before a sign-in: with nothing saved, the core still
    works alone. Revert the line in release.conf to go back to naming no server.
C7. **The copy is the whole board.** When the feed has events, the core reads `GET /board` again
    and saves it whole, with the feed number. Reading only the changed things is left for later.
C8. **Cancelling a join.** `joining → machine` needs "records already sent are withdrawn", and
    no route withdraws them, so cancelling isn't built. A join that can't finish stays `joining`.
    *Changed 2026-12-16:* a join row the team refuses cancels the join in the same write
    (`store` `outbox::settle`, `CancelJoin`, `WHERE home = 'joining'`): the repository is on
    this machine again, every row of it that still waited is refused with the same answer (so
    none goes out under this machine's ids), and the refusal is shown on the repository until
    the next join (`LocalRepository::refused`). A person still cannot cancel a join that waits
    for an answer; nothing had been accepted by then, so nothing needs withdrawing.
C9. **Words the core answers with that `rules` doesn't list.** The socket answers `503` with
    code `no_answer` when the team server didn't answer, and `500` with `local_store` when the
    store failed (busy, a broken file). Both are `OpenWord::Unknown` today; `rules::Code` could
    name them.
    *Settled 2026-12-13 (commit f9ef72b):* `rules::Code::NoAnswer` (503, exit 4) and
    `Code::LocalStore` (500, exit 1), with the server's `Internal` (500) and `Unavailable` (503),
    exit 1. `Code::is_retryable` is true for the four.
C10. **Paths of a team claim.** `store::Store::set_paths` doesn't queue `claim_paths`; the core
    queues it right after, in a second write. A crash between the two leaves the paths only on
    this machine. The store could queue it in the same write, as it does for claims.
    **Settled 2026-12-13 (b088056, 64263d8):** `set_paths` queues `claim_paths` in its own
    write, with the session's id and the store's claim id; the core no longer queues it.
C11. **Accepted rows keep no answer.** The store keeps the server's answer only for a refused
    row, so `Local::outcome` of an accepted row has no body (a takeover's `from_seq`, a
    message's id). The checkpoint to continue is read again with `GET …/items/{item}/checkpoint`.
C12. **A second copy on one Mac shares the Keychain.** `RONDUN_HOME` moves every folder, but
    `platform::secrets::system` on macOS is always the login Keychain, so two copies share the
    machine token's name. The core reads the token only once a server address is set.
    Settled (2026-12-13, checkpoint area): `RONDUN_SECRETS=file` keeps secrets in `0600`
    files in the data folder's `secrets/` instead of the system's store
    (`platform::secrets::SECRETS_VARIABLE`). It is an explicit opt-in for tests and a second
    copy; any other value is an error, never a fallback. Two copies on one Mac set both
    `RONDUN_HOME` and `RONDUN_SECRETS=file`.
C13. **The machine's name at sign-in** is `--name`, else the `HOSTNAME` or `COMPUTERNAME`
    variable, else "this machine". `platform` could read the system's name.
C14. **Signing in again after a removal.** The server answers `409 wrong_state` to a sign-in
    with the id of a removed or signed-out machine; the client then needs a new machine id. The
    store makes a new id only for a cloned disk (`check_machine`); it needs a call to make a new
    one on purpose.
    **Settled 2026-12-13 (d7a0e51, b897481, f194f82, cb6072d):** `store::Store::replace_machine_id`
    makes a new id under the store's lock, only while the id is still the refused one.
    `local_core::signin::sign_in_here` calls it on `409 wrong_state` and signs in again, once,
    with a new code; `sign-in` says why a second code is shown. Tested against the test server
    and, with `RONDUN_TEST_SERVER_BIN` and `RONDUN_TEST_DATABASE_URL`, against the real
    one (`local-core/tests/real_sign_in.rs`; the machine removes itself, which the server allows).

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
    *Recorded 2026-12-13:* Codex and Grok Build's terminal now have recorded samples
    (`source: recorded`, the version in `note`), from runs with a temporary `CODEX_HOME` and
    `GROK_HOME`, a throwaway repository and a model server on 127.0.0.1 that answered one request
    with a 429. No sign-in was needed: Codex takes a `model_providers` entry in its
    `config.toml`, and grok takes a `[model.<name>]` section with `base_url` and `api_key`
    (setting `XAI_API_KEY` sends requests to x.ai instead). Codex hooks run once trusted: the
    trust is a `[hooks.state."<file>:<event>:0:0"] trusted_hash` in `config.toml`, keys and
    hashes as `codex app-server`'s `hooks/list` gives them. Grok runs user hooks with `-p`.
    What differed from the docs, and what changed here:
    - Grok's terminal sends a second `Stop` with `reason: "shutdown"` at the session's end, also
      after a `StopFailure`. The adapter read it as a turn's end, which cleared a usage-limit
      pause; it is now ignored.
    - Codex 0.177.4's conversation files have no `event_msg` `user_message`: the person's
      messages are `item_completed` items of type `UserMessage`, and a command's result says
      `Process exited with code N`. The reader read none of them; it reads both now.
    - Codex sends no `Stop` after a request fails at a usage limit; the session just ends. Its
      `PostModelRequest` also carries `kind`, `request_id`, `attempt_number` and `response_id`,
      and every tool event `tool_target_is_remote`. There is no `CODEX_SANDBOX` variable.
    - Grok sends no `resolvedPath`; `toolResult` is an object; its conversation file is
      `~/.grok/sessions/<folder, URL-encoded>/<session>/updates.jsonl`.
    - Grok runs `~/.claude/settings.json` hooks by default (H2's double delivery), but flat
      `~/.cursor/hooks.json` entries only with `[features] cursor_hook_entries = true`; without
      it, a `~/.cursor/hooks.json` written for the desktop app makes the terminal print "Hooks
      loaded with N errors" and run nothing from it. It didn't run `~/.codex/hooks.json`.
    Still documented: Grok Build's desktop app (`hooks/cursor/`), which isn't installed here.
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
    *Checked 2026-12-13 (without the app):* the line `connect` writes prints
    `{"permission":"allow"}` when `rondun` is missing, and `rondun hook preToolUse --agent
    cursor` prints the same for input that isn't JSON, `{}`, and the documented sample. A
    `rondun` that is there but fails prints nothing (the line uses `exec`); not tested in the
    app.
H4. **Codex's limits.** `Stop` doesn't say why. A `PostModelRequest` with `status: failed` and an
    error that reads as a usage limit or billing pauses the session; other failed requests may
    be retried and are ignored (the lease covers a dead session). Not tested on a real limit.
    *Recorded 2026-12-13* with a server that answers 429 `usage_limit_reached`: codex 0.177.4
    sends `PostModelRequest` with `status: "failed"` and the error "You've hit your usage limit.
    Upgrade to Pro …", which pauses the session as a usage limit; then `SessionEnd`, and no
    `Stop`. Grok 1.0.112 retries a 429 for about 90 s, then sends `StopFailure` with `error:
    "rate_limit"`, which pauses it the same way.
    *Checked 2026-12-15* on macOS with a loopback model and throwaway homes. Codex
    0.177.4, Claude Code 2.1.347 and Grok 1.0.112 each reached a mock limit and
    continued in both other tools. Claude Code sometimes exits before its
    `StopFailure` handler finishes. The final assistant record then has
    `isApiErrorMessage: true` and `error: "rate_limit"`. Antigravity has no mock
    endpoint. Six more tests replayed its hooks, including a derived quota error.
    The bench isolates each child and uses headless commands. It cannot check
    sign-in or real notifications. Run `scripts/limit-check.sh` for those checks.
    *Checked again 2026-12-15* after Continue moved in place (the next tool starts in
    the same folder): `scripts/limit-bench.sh` passed all 12 pairs with Claude Code
    2.1.347, Codex 0.177.4 and Grok 1.0.112. Each test now also checks that `start.sh`
    keeps the tool's own home and settings, and records the minutes from the stop to
    the next tool's first tool call (under a minute here, because the bench starts the
    next tool at once). `scripts/limit-nightly.sh` runs the same suite for a scheduled
    job; docs/owner-steps.md says how to install it.
    *Recorded 2026-12-22:* `/review` runs its prompt in a thread of its own, under the session's
    id and without `agent_id`. Only `transcript_path` names that thread's own file, so the
    adapter reads a file of another thread as a helper's, and the message waits for the person's
    next prompt. **Left open:** an ephemeral session (`--ephemeral`) has no file, and a
    `/review` in it looks like the session's own prompt, so it can still take a message meant
    for the session. The other choice was that ephemeral sessions hear messages only at their
    start and never at a prompt, which is worse than a rare review.
H5. **Worktrees share a repository.** The hook names a repository by its cleaned `origin` address
    (else `path:<main checkout>`), read from `.git/config` without running git. Two worktrees of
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
H8. **A warning comes after the first session's edit, not its intent.** The store warns when
    another open session already edited the file (`touches`, written at `after_tools`). Two
    sessions that pass `before_edit` on one file before either finishes don't hear about each
    other. Recording the path at `before_edit` as well would close that gap, at the cost of
    warning about edits that were then refused or failed.
H9. **Antigravity and Grok Build's desktop app can't show text with an allowed edit.** Tested
    with agy: a `PreToolUse` answer of `allow` with a `reason` doesn't reach the model; `deny`
    with a reason does, and blocks. Grok Build's desktop app is documented the same way. So their
    warning waits for the next answer they show (agy's next `PreInvocation`, Grok's next
    `postToolUse`), which is after the edit. Refusing the first edit of a held file once, with
    "retry if you still mean it", would warn before the edit; that is a rule for `rules`, not the
    adapter.
H10. **Antigravity's matcher.** Its `PreToolUse` and `PostToolUse` hooks need the
    `{"matcher": …, "hooks": [...]}` form; both `"*"` and `".*"` match every tool (tested).
H11. **Checkpoints from the hook run in a process of their own.** At a turn's end, and after
    tools when one is due, the hook starts `rondun checkpoint save --session … --agent …
    [--item …] [--transcript …]` detached after answering, with the repository's top folder as
    its working folder. Prompts are not passed on the command line (other processes can read
    it); the save reads them from the store.

## Checkpoints and continue

C1. **Saved work is a folder, not a table.** A checkpoint on this machine is
    `<checkpoints>/<session>/<seq>/` (facts.json, manifest.json, code.bundle); the folder's name
    is its state (`<seq>.partial` uploading, `<seq>` stored, `<seq>.deleting` deleting). Each
    session has a lock file and `.last-seq`, so numbers are never reused. Kept 14 days and 2 GB.
    The store keeps only the takeovers.
C2. **The code bundle.** It is made with a scratch index and object folder, so the person's
    status, index, objects and refs don't change. Its prerequisites are the remote-tracking tips,
    or the base commit when there is no remote: restoring needs that commit. Unchanged code links
    the previous bundle (`code_same_as`). Left out whole: `.env*`, key files, build folders, files
    over 8 MiB, and files holding a secret of a known shape.
C3. **Where `continue` puts the code.** In this folder when the old session is gone; in a new
    worktree beside it (`<name>.continue-<session>-<seq>`, branch
    `rondun/continue-<session>-<seq>`) when its word is Working or Waiting, or with
    `--worktree`. `--here` forces this folder; the handover then lists what changed since the
    checkpoint.
C4. **Confirming a takeover.** The new agent writes `.rondun/handoff/restated.md` (Goal,
    Done, Failed, Next, Tests); the edit hook refuses other edits until then and confirms when
    it sees the file, or the agent runs `rondun checkpoint confirm`. `.rondun/` is added
    to `.git/info/exclude`.
C5. **Offer lifetime on one machine: 24 hours** (`store::OFFER_FOR`), against question 3's 30
    minutes in the examples: the person may print the handover and start the tool later. A new
    `continue` replaces an open offer.
    *Settled 2026-12-13 (commit f9ef72b):* the constant is `rules::takeover::LOCAL_OFFER_LIFETIME`;
    see question 3.
C6. **The old conversation after a takeover.** All its events are refused (`session_over`, a
    `before_edit` gets `refuse`), so a stopped agent that wakes up can't go on. Only a start
    opens a new generation, with an empty hand.
C7. **Conversations that aren't read.** Claude Code's, Codex's and Grok Build's terminal's
    conversation files are read (Grok's `updates.jsonl` since 2026-12-13, read from grok
    1.0.112's files: its format isn't documented). Antigravity's is not, nor the Grok desktop
    app's (its hooks name none), so their handover has the prompts the hook stored and no
    conversation file. Hidden: system reminders,
    thinking, images, and tool calls on the tools' own settings and memory files.
C8. **Launching the next tool.** `claude <prompt>`, `codex --cd <folder> --sandbox
    workspace-write <prompt>`, and `grok <prompt>` with its Claude-compatibility loaders off;
    Antigravity is print-only. The interactive `grok "<prompt>"` form is not tested.
C9. **Allowed commands** in the handover come from the repository's `.claude/settings*.json`
    `Bash(…)` rules and the programs the old session ran; the person's own settings are not read.
C10. **Redaction.** Our own token shape `as[a-z]_…` is a placeholder until server-people fixes
    it. The encryption nonce is derived from the file's content, so the same file encrypts the
    same way (a retried upload is the same bytes).
C11. **Uploads to the team (2026-12-13).** Each checkpoint of a team repository carries
    `upload.json` (`rules::checkpoint::CheckpointUpload`: waiting, sent, refused, skipped),
    moved only by the core's pass (`local_core::transfer`) under the session's lock. Choices:
    only the newest checkpoint of a session is sent, older waiting ones are skipped as
    superseded (the server keeps the newest; `rules::checkpoint::kept` decides how long); the
    mode is the repository's setting at each try, and what a try sends is written once per mode
    (`team-facts-<mode>.json`, `conversation.json`) so a retry sends the same bytes; the
    conversation is the whole redacted transcript each time, never parts; a refusal settles
    except not-member, signed-out and update-required, which wait; the client doesn't compute
    `kept`. A per-person "don't share my conversation" choice is not built. Not tried on
    Windows yet: the locks are `std::fs::File::lock`.
    *2026-12-19 (windows-launch):* tried under Wine 9.0 only, not on Windows: platform's lock
    tests (a killed holder frees the lock, a busy lock waits) and store's race test (2000
    processes, 31 killed, never two holders) pass for `x86_64-pc-windows-gnu`. Still to run on
    Windows.
    *Added 2026-12-18:* `requests` (code and what the person typed) sits between `code` and
    `conversation` and is the default for a new repository. The messages go in their own
    encrypted file, `conversation-requests.json` (`rules::checkpoint::REQUESTS_FILE`), not in
    the facts: the server lets any member read a checkpoint's facts in the browser, while a
    conversation file reaches only its person and whoever continues the work, and goes when
    the setting is lowered or the person leaves. They are read again from the conversation
    file at upload, so the facts' 64 KiB cut doesn't shorten them. In `conversation` mode the
    facts still carry the prompts, the agent's last message and command output. *Settled
    2026-12-18:* the server gives them only to a reader who gets the conversation, and erases
    them when it drops the conversation (`api::facts::without_conversation`). They are still
    stored as plain facts until then; moving them into the conversation file would end that.
    *Added 2026-12-24:* a pass looks at a session's checkpoints from the newest down and stops
    at the first one that is settled, so a session with nothing to send costs one read of
    `upload.json`. The older waiting ones are skipped together, under one lock, before a newer
    one is sent; while a hook holds the lock, the newest waits with them. **Open:** a waiting
    checkpoint that passes its 14 days is never settled, and nothing deletes it. A session with
    only such ones has all of them opened in every pass, as before.
    *Added 2026-12-25:* a pass lists the checkpoints of all sessions first, and asks each
    repository's outbox after that. So one that is saved while another is uploaded waits for the
    events saved before it. **Open:** a checkpoint waits while its repository has any row to send.
    With ten agents at work a new one took a median of 16 to 30 s and at most 103 s to reach the
    server (0.2.20: 13 to 36 s, at most 108 s), and 5 to 6 s with one checkpoint at a time. To wait
    only for the rows of its own session would be wrong: another session's row can make the
    work item that the checkpoint names. It has to wait for the rows that were there when it was
    saved. To do: note the newest row of the repository when a pass first lists the checkpoint,
    and send it once no row up to that one is left.
    **Open:** the last checkpoint of a session that ends right after its turn often never reaches
    the team. The session's end goes out with the other events, before the checkpoint, and then
    the server refuses the checkpoint for good (`session_over`, `rules::checkpoint::begin`). It
    stays on this machine; a teammate gets the one before it, or none. Tried with 12 agents whose
    sessions end 300 ms after their last turn: the newest checkpoint was refused in 177 of 226
    sessions, and in 171 of 219 with 0.2.20. One case is new since the change above: a session
    that has a checkpoint on the server saves another one while one of another session is
    uploaded, and ends before that upload is done. 0.2.20 sent it in the same pass, ahead of its
    events. To do, one of the two: hold a session's end back until its waiting checkpoint is
    settled; or let the server take one checkpoint of a closed session for a short time after its
    last event, when it has no newer one. The second changes `crates/rules` and the server.
    *Looked at again 2026-12-25:* it should be the second. Holding the end back is no small change
    and makes worse what happens more often. The end frees the session's work item. A row that
    another session queued after it, such as its claim of that item, would have to wait too, or the
    server refuses it. The team would see the session open for as long as the upload takes, or the
    network is away. A checkpoint is sent only when its repository has no row left to send, so the
    two would wait for each other. And with an end 300 ms after the turn the checkpoint often isn't
    on the shelf yet when the end is queued: nothing would say that there is something to wait for.
C12. **Deleting saved work deletes it on the team server too.** `rondun checkpoint delete`
    deletes here at once and leaves `<seq>.withdraw.json` (`withdrawing`) for each checkpoint
    that was sent or may be in flight; the core's next pass sends the server's delete first,
    then uploads. It says "deleting on the team server…" until the record goes. Local
    retention (14 days, 2 GB) deletes here only.
C13. **`continue` in a team repository.** It offers the takeover on the server (one person's
    other machine may offer while the claim is live; a teammate only once it is paused or
    expired, `rules::takeover::may_offer`), records the offer in the store
    (`takeovers.on_server`), downloads the item's newest readable checkpoint and opens it with
    the key the server sends, and restores it in a new worktree or, with `--here`, in this
    folder on a new branch when the folder has no changes of its own. Nobody holding the item
    (`wrong_state`) means no takeover; the code still comes. The machine learns its own session
    was taken over or ended from the board (`rules::session::move_from_server`), so its next
    edit is refused here. The data key travels under TLS only, as plan 01, 6 says (server open
    question 45).

## Desktop app

D1. **Local routes the app reads.** The contract got `GET /v0/local/repositories`,
    `POST /v0/local/tools/{tool}/preview` and `/apply` (`api::local`), `takeover_read`, the
    `setup_change` and `diff_side` lists, and `ToolView.found`. A stale apply answers 409 with
    the new preview as `current`; a read-only file 403 `not_allowed`; a file that isn't JSON 400
    `bad_input`. The local-core owner implements them; until then testkit's `FakeCore` does.
    Settled: the real core answers all four (`local_core::local_routes`, round 2, desktop
    branch), with the same writer and journal `rondun connect` uses, and apply checks the
    seen hash again under the file's lock. `LocalRepository.folder` is the repository's checkout
    seen last (`Store::checkouts`), or its `path:` key, or `""` when neither is known, which the
    app reads as "not known". A project file's preview is 400 with the reason
    (`local_routes::project_file_refused`), which the review shows.
    **Folders (2026-12-13, eadaea8):** the store keeps each repository's checkout folders from
    its hook events (`checkouts`; `Store::checkouts(repository, now)`, the one seen last first),
    so `LocalRepository.folder` can be served for a repository keyed by its remote too: the
    first of the list. **Project files:** settings-writer has no project-level targets
    (`.claude/settings.json` inside a repository), and none are added: `connect` writes the
    tool's user settings, which hold for every repository on the machine, and a file inside a
    repository is shared with everyone who clones it, people without rondun too, whose
    tools would then call a command they don't have. A preview of a project file stays 400.
    The owner may decide otherwise.
    Still open: `Setup::for_machine` uses the journal file `connect` uses on main; when
    settings changes move into the store (`StoreJournal`), the core must use that journal too.
D2. **The core's socket.** The app connects to `~/.rondun/run/core.sock`, or to
    `RONDUN_CORE_SOCKET` when set (tests and the demo core use it). When `platform` offers
    the path, the app takes it from there.
    Settled: the app takes the address from `platform::Folders` (it follows `RONDUN_HOME`),
    `RONDUN_CORE_SOCKET` still wins, and the app starts `rondun core` from its fixed
    path when it can't reach one (round 2, desktop branch).
D3. **Windows named pipe.** `desktop-link` has the `NamedPipe` connector but it answers
    "unsupported": a pipe that reads and writes from two threads needs overlapped I/O, which
    should come from `platform` with the core's side. Until then the Windows app shows
    "Reaching rondun…".
    Settled: `platform::socket::connect_blocking` opens the pipe with `FILE_FLAG_OVERLAPPED`; each
    read and write is an overlapped call waited on together with a "closed" event, so a waiting
    read never holds up a write and dropping the writer wakes the reader. Both clients (this one
    and tokio's) refuse a pipe whose owner isn't this user, SYSTEM or Administrators, or whose
    access list lets anyone else in; `is_private` reads access lists on Windows now.
    `desktop-link::Core` uses it on every system. Compiled and clippy-clean for
    `x86_64-pc-windows-msvc` here; its tests run first in CI's `platform-test-windows`.
    *2026-12-19 (windows-launch):* the first run (Wine 9.0, `x86_64-pc-windows-gnu`) found the
    core refusing its own pipe: its owner came from the token's default (a group under Wine,
    Administrators in an elevated process), which the private check refuses. The pipe's
    descriptor now names this user as owner (`O:<sid>`). Then all six pipe tests pass under
    Wine, overlapped reads and writes included, and the local-core socket tests too. Still to
    run on Windows.
    *2026-12-19, later:* desktop-link's `fake_core` tests and the app's `core_loop` test ran only
    over a Unix socket; on Windows they now serve the fake core on the named pipe with
    platform's own listener. Under Wine both link tests (answers, the live feed, a core that
    stops and comes back) and the app loop pass, five runs each. Still to run on Windows.
D4. **Overlap.** The brand's "overlapping" state has no field in the board yet, so the app
    doesn't draw it. It needs the core to report two live claims on one file.
D5. **Words the brand and the model disagreed on.** No news is drawn grey (the brand's
    "expired"), not amber; amber is kept for overlaps. Ended and continued work is ink. Waiting
    is two upright bars. Ended is a short dash, not a check: the check needs an SVG path and the
    views draw marks from boxes; revisit with the icon set.
D6. **Windows and Linux not compiled here.** `desktop-native`'s Windows and Linux modules are
    written against the `windows` 0.62 and `ksni` 0.3.9 sources, but this machine's pinned
    toolchain (1.100.0) has no Windows or Linux standard library, so they were not compiled.
    CI's `desktop-app-windows` and `desktop-app-linux` are their first build.
    *2026-12-19 (windows-launch):* all five desktop crates, GPUI included, `cargo check`,
    `cargo build` and `cargo clippy --all-targets -- -D warnings` for `x86_64-pc-windows-gnu`
    from Linux; one clippy warning was fixed. GPUI's Windows build needed no SDK tool. The
    MSVC target, which a release would use, wasn't tried for the app (no Microsoft SDK here).
    Settled for the gnu target; the app was not started (WD1).
D7. **Start at login on macOS** needs `SMAppService` from the signed bundle; it stays off (and
    says so) until the bundle exists. Windows uses the `Run` key, Linux an XDG autostart file.
    Settled for now: `platform::login::LoginItem`. macOS writes a LaunchAgent file
    (`~/Library/LaunchAgents/com.rondun.desktop.plist`, `RunAtLoad`), which works unsigned;
    `SMAppService.agent` registers the same kind of file from the signed bundle, so switch when
    the bundle is signed. A LaunchAgent switched off in System Settings' Login Items still has
    its file, so the app would show "on" for it: only SMAppService can read that switch.
    Windows: the `Run` value; Linux: the autostart file, where `Hidden=true` or
    `X-GNOME-Autostart-enabled=false` reads as off. The entry is the state's one home; the
    model's `StartAtLogin` only shows it and a change in flight. With `RONDUN_HOME` the entry
    moves where no system reads it.
    *2026-12-19 (windows-launch):* platform's five login tests pass under Wine for
    `x86_64-pc-windows-gnu`, the one that turns the `Run` value on and off in the registry
    included (under a test key, as `RONDUN_HOME` puts it). Not tried on Windows, nor whether
    Windows starts the app from it at sign-in. Uninstalling the MSI leaves the value when it was
    on.
D8. **The updater.** The model has its states (only a checked signature reaches "verified"),
    but the download and the ed25519 check are not built: they need the product's domain and a
    signature crate. docs/owner-steps.md lists the key steps.
    Network part built: `desktop::updater::run` reads a signed `versions.json` (signature at
    `versions.json.sig`, hex), picks the newest version for the program and target, downloads it
    into memory, checks its SHA-256 and its own ed25519 signature against the public key in
    `Feed` (built into the app once the owner makes one), and puts it in place with `platform::replace_program`. HTTPS only, except to this
    machine. Not wired to a schedule or a button yet: there is no domain and no key
    (docs/owner-steps.md). It updates the command (`~/.rondun/bin/rondun`); the app
    itself still hands over to the system's installer, not built.
    Moved 2026-12-13 (30b9b14, cb8ce1f): the updater is the `update` crate, shared with
    `rondun update`, and its state is `rules::update::Update` (moved out of
    `desktop-model`). It now downloads into a part file beside the program and checks the file
    itself, every step under the update lock; a second run ends as `busy`. Still open: the app
    has no way to read release.conf's `DOWNLOAD_BASE` (it lives in `settings-writer`, which the
    desktop crates may not depend on, and `include_str!` may not reach it). When the app gets a
    button, it can ask the core for the address, or the file can move to a crate both may use.
    Settled 2026-12-13 (6619414): release.conf moved to a small `release` crate
    (`crates/release/src/release.conf`) that settings-writer, the command, the updater, the
    desktop app and xtask all read; `update::Feed::published()` takes the address and the key
    from it, and the app's `desktop::updater::feed()` calls it. The update key moved there too
    (`UPDATE_KEY`, empty until the owner makes one; `update::PUBLIC_KEY` is gone). A key is a
    `release::ReleaseKey`, which can't hold the placeholder or a weak (small-order) key, and
    every check is ed25519-dalek's `verify_strict`: ring's plain verify accepted a forged
    signature under a small-order key, and a test showed the old updater installing a forged
    program. release.yml now publishes `versions.json` and `.sig` (ae4efb0).
    Settled 2026-12-13 (branch `app-update`): the app has its update button and a schedule;
    what is written above about a missing button, schedule and app update is out of date. It
    checks at start, every 6 hours and on "Check for updates" (`update::check`, which downloads
    nothing), and shows the result in Tools ("On this computer") and in the menu: "rondun
    0.1.2 · Up to date", "rondun 0.1.3 is ready" with Update, the run's step, or why it failed
    with Try again (`desktop_model::updates`: one state, a generation per check and run). On a
    Mac the installed app (`~/Applications/rondun.app`) updates the command and itself from the
    same version (`update::run_both`): a version is offered only when it has both builds; both
    downloads pass SHA-256, ed25519 and (the app) its Info.plist version before either is
    placed; the app is unpacked beside itself and swapped in with `renamex_np(RENAME_SWAP)`
    (`platform::AppBundle`), so its path always holds an app, and a start finishes or cleans
    up what a crash left. A detached `sh` waits for the old app to quit, then `open`s the new
    one. On Linux only the command is updated. A copy run from anywhere else (a development
    build) shows its version, updates nothing and says why. The core is restarted when it is
    older than the installed command (`platform::stop_core`: SIGINT to the process its lock
    file names, checked by start time), at every start and after an update. Still open: the
    app on Windows updates nothing; `rondun update` alone doesn't restart the core (the app
    does at its next start); the app is signed ad hoc, so macOS may ask again for permissions
    tied to its signature after an update.
    *2026-12-19 (windows-launch):* why the Windows app updates nothing: after the command is
    replaced the old core must stop, and `platform::stop_core` can't stop it on Windows
    (`sys::windows::interrupt` answers "isn't built"; a detached process has no console to send
    Ctrl+C to). It needs a stop request over the core's pipe, or `TerminateProcess` with what
    that costs. Then `reach_for` can give Windows `Reach::Command`, as Linux has; updating the
    app itself needs the MSI (a newer MSI over the old one, `MajorUpgrade`). Still open.
D9. **Local time.** The app reads its UTC offset once at start with `date +%z` (Unix); on
    Windows it shows UTC until `platform` offers the offset. A change of time zone while the app
    runs shows after a restart.
    Settled: `platform::utc_offset_minutes(at)` (`localtime_r` after `tzset`, or Windows'
    `SystemTimeToTzSpecificLocalTimeEx`), read again each second by the app, so summer time and a
    change of zone show at once. Times from before a summer-time change are shown with today's
    offset; the model would need the offset per moment to fix that.
    *2026-12-19 (windows-launch):* on Windows the offset now comes from
    `GetTimeZoneInformationForYear` (Wine lacks `SystemTimeToTzSpecificLocalTimeEx`). Under Wine
    it read 0 for UTC and 330 with `TZ=Asia/Kolkata`. Not tried on Windows.
D10. **Linux reduced motion** is not read yet (GNOME's `enable-animations` through the
    settings portal); motion stays on, the default in desktop/experience.md, 6.1.
D11. **gpui-kit 0.13 already turns on Wayland** for `gpui_platform`; the plan's note to add it
    is not needed.
D12. **The status item's look.** macOS shows a text mark (`◧`) and the count, so it follows the
    menu bar's light and dark without an icon file; a template image from the logo can replace
    it. The Windows tray shows the system's application icon until the installer's resources
    carry ours.
    *2026-12-19 (windows-launch):* a small program built against `desktop-native` for
    `x86_64-pc-windows-gnu` added the tray icon, changed its tip and removed it under Wine with
    an X display; without a display `Shell_NotifyIconW` fails and the app falls back to the
    window. The menu (a click on the icon, `TrackPopupMenu`) wasn't exercised. There is no
    `.ico` and no resource file yet, so the exe, its window and the tray show the system's
    icon. `tray()` says `Shown` on Windows even when adding the icon failed.
D13. **Screens tests need a GPU.** `desktop-views/tests/screens.rs` renders with GPUI's real
    renderer (Metal here). On Linux CI it needs the system packages and a software Vulkan or
    GL driver; if the runner has none, that check will fail there and needs a decision.
    Settled: GPUI draws with wgpu on Linux and takes a software adapter, so CI's Linux job
    installs `mesa-vulkan-drivers` (lavapipe). Where GPUI finds no renderer at all the screens
    test lists every test as ignored, so nextest skips them, and running them with `--ignored`
    prints why. Not run on Linux here.
D14. **All four tools connect (2026-12-13).** The first version's gate (`in_this_version`, only
    Claude Code and Antigravity) is gone: Codex and Grok Build connect, disconnect and can be
    picked in "Continue in another tool". Grok's work handed to another tool carries its
    terminal's conversation (C7); work from its desktop app carries only the stored prompts, and
    the handover's conversation part says that file isn't read.

## The settings writer (settings-writer)

Numbered S1, S2, … so they don't collide with the lists above.

S1. **Where settings changes are recorded.** Plan 01, 2 puts the `setup_changes` rows in the local
    SQLite store, which has no such table yet. Until it does, the command keeps the same rows in
    `<data>/setup-changes.json`, written whole under a lock (`settings_writer::FileJournal`). The
    writer reaches them only through the `settings_writer::Journal` trait, whose one method
    loads, changes and saves under one lock. When the store adds the table, implement `Journal`
    over it and import the file once.
    **Settled 2026-12-13 (0ac8dd0, efd05bf):** the store has `setup_changes` (schema version 4, states
    from `rules::setup`, CHECKs and one live change per tool and file). The command's
    `StoreJournal` implements `Journal` over it, one write per call. At each start of a
    settings command, `<data>/setup-changes.json` is imported in one write, then renamed to
    `setup-changes.imported-<ms>.json`; a row already in the store is kept as it is. An older
    rondun that still writes the file after the import would start a new file, imported at
    the next run; a live row in it that clashes with a live row of the store stops the import
    with an error.
S2. **A piece someone else removed.** Plan 01's table has no move for an applied change whose
    piece is no longer in the file (the person deleted it, or the file). Without one, that row
    would block every later connect. `rules::setup::SetupMove::Gone` (`applied → undone`, nothing
    to remove) was added.
S3. **Undo after the tool rewrote the file.** Claude Code rewrites `settings.json` with its own
    spacing when a setting changes, so our exact text can be gone while our entries are still
    there. Undo then removes our entries by content, with the members we created, when each is
    found once and unedited; the rest stays as the tool wrote it. An edited entry is refused,
    as plan 01 says.
S4. **The hook table is in `settings-writer`**, `crates/settings-writer/src/tools.rs`, not in
    `adapters` as 05, 9.2 says: `adapters` had none yet. Choices made there: Claude Code's
    `PreToolUse` matches `Edit|Write|MultiEdit|NotebookEdit`; Codex's and Grok Build's run for
    every tool and the adapter filters; Antigravity's matcher is `.*`; timeouts of 5 or 10 s, 3
    for Codex's `SessionEnd`. The line must not change between versions (Codex asks again).
S5. **Grok Build has two files.** The desktop app's `~/.cursor/hooks.json` and the terminal's
    `~/.grok/hooks/rondun.json`, both with `--agent cursor`. The terminal also reads
    `.cursor/hooks.json` and `.claude/settings.json`, so one event can arrive two or three times;
    the store must drop repeats (plan 01, 5).
    *2026-12-13:* recorded with grok 1.0.112, the terminal runs `.claude/settings.json` hooks
    by default and `.cursor/hooks.json` only with `cursor_hook_entries` on (H1). `connect` now
    writes only the files of the parts that seem installed (`settings_writer::targets_in_use`:
    `~/.grok` for the terminal, `~/.cursor` for the app; all when neither is there), and a part
    that isn't installed doesn't make the tool "Not connected". `~/.cursor` is also the Cursor
    editor's folder, so a person with Cursor and only the Grok terminal still gets both files.
S6. **Hook lines on Windows are untested.** Antigravity, Codex (`command` and `commandWindows`)
    and Grok Build's terminal get the bare `.exe` path and plain arguments; a path with a space
    is put in double quotes, which cmd and Git Bash run but PowerShell does not. Grok Build's
    desktop app gets a PowerShell line that tests the `.exe` exists, runs it with `&` and passes
    its exit code on, else prints the same answer as the adapter's quiet one (`{"permission":
    "allow"}` for `preToolUse`, H3). Probe 7 should run each.
    *2026-12-19 (windows-launch):* the PowerShell line was run in PowerShell 7.4 on Linux with a
    command path holding a space and a `'`: with no program it prints `{"permission":"allow"}`
    and exits 0; with one it passes the arguments and the exit code (2). The bare line could not
    be tried in cmd: Wine's cmd gets the quotes mangled by Wine's own command line, so it proves
    nothing. Which shell each tool really uses on Windows is still unknown. Codex's trust check
    (`codex_config_trusts_hooks`) now reads TOML keys with escapes, so a Windows path
    (`"C:\\Users\\…"`) can match.
S7. **Codex approval can't be read.** Whether Codex trusts our hook is kept inside Codex.
    `doctor` says "Needs your approval" until an event from Codex arrives, and events come from
    the store, which `doctor` doesn't read yet: it passes "no event since added" for every tool.
    *2026-12-13:* codex 0.177.4 keeps it in `$CODEX_HOME/config.toml` as
    `[hooks.state."<hooks file>:<event>:0:0"] trusted_hash = "sha256:…"`; the hash is of the
    entry, as `codex app-server` `hooks/list` reports it. Reading it would need Codex's hashing;
    not done. The app's first steps for Codex now say to trust the hooks in `/hooks`.
S8. **`connect` without a tool** connects the tools whose folder exists in the home folder
    (`~/.claude`, `~/.gemini`, `~/.codex`, `~/.cursor` or `~/.grok`); with none, Claude Code.
    It writes only with a yes on a terminal or `--yes`; without a terminal and without `--yes` it
    exits 2. `CLAUDE_CONFIG_DIR` and `CODEX_HOME` are followed. A settings file that is a link
    stays a link: its target is replaced.
S9. **A settings file that didn't exist (2026-12-13).** `sha_before` is `None` in Rust and NULL in
    `setup_changes` when there was no file, and `created_file` is derived from it (a CHECK ties
    the column to it). An empty file that existed has the hash of no bytes, and undo gives it
    back empty. Schema version 4 was changed in place, as no store had shipped: a test home made
    before this keeps the old `NOT NULL` column and can't connect a tool whose file is missing
    until its store is made again. Undo deletes a file connect created only when nothing but our
    entries is left in it, no member and no comment of the person's (any `/` counts as a
    comment). Otherwise it removes ours and keeps the file, as S3 does: it doesn't refuse, since
    Claude Code rewrites `settings.json` whenever a setting changes, and refusing would leave
    the hooks in place.

## Release, install and cloud files

Numbered R1, R2, … so they don't collide with the lists above.

R1. **The download places** are named once, in `crates/release/src/release.conf` (moved from
    `crates/settings-writer/src/` in 6619414, so the desktop app can read it too):
    `DOWNLOAD_BASE` (a `.invalid` placeholder until there is a domain, which the scripts skip)
    and `GITHUB_REPOSITORY` (a placeholder, `rondun/rondun`, until the repository is on
    GitHub). release.yml fills them into the install scripts; `connect --cloud` writes them into
    the cloud install script. The file sits in `settings-writer/src` because `include_str!` may
    only read inside a crate's `src/` (xtask scopes).
R2. **Archive names.** dist names archives after the package, `cli-<target>`; release.yml
    renames them to `rondun-<target>.tar.gz` / `.zip` before checksums. If the `cli`
    package is renamed `rondun`, drop that step.
R3. **`connect --cloud` and the settings writer.** `settings_writer::cloud` writes a JSON file
    only when it doesn't exist (`.claude/settings.json`, `.cursor/hooks.json`,
    `.cursor/environment.json`, `.agents/environment.json`); for an existing one it shows the
    entries to add by hand. The settings writer's insert-as-text engine should take these over
    (a cloud line form: `sh "<repo>/.rondun/cloud/hook.sh" hook <event> --agent <tool>`).
    Its cloud hook lists copy the local ones of `tools.rs` minus what each cloud doesn't run
    (Grok Build cloud: no `sessionStart`/`sessionEnd`); one table in `adapters` should hold both.
    Writes go through a local temp-and-rename in `cmd/cloud.rs` until `platform::replace_file`
    lands; switch to it then.
R4. **How a hook knows it is in a cloud.** `hook.sh` runs only when the install step ran in this
    sandbox (`~/.rondun/cloud/installed`), or `CLAUDE_CODE_REMOTE=true`, or
    `RONDUN_CLOUD` is set. So on a teammate's laptop the committed hooks do nothing and
    nothing is counted twice. Grok Build's own cloud variable is unknown (probe 2); its
    `.cursor/environment.json` install step leaves the mark instead.
R5. **A committed hook on Windows without Git Bash.** Claude Code runs the cloud hook line in
    PowerShell there, where `sh` may not exist: the hook fails (not blocking) on each event.
    Probe 7 decides the form (05, 4.4). Until then the line stays `sh "…/hook.sh" …`.
    *2026-12-19:* not tried; nothing here can run Claude Code on Windows.
R6. **`rondun checkpoint --agent <tool>`** is what the `AGENTS.md` sections for Codex Cloud
    and Remote Agents ask the agent to run. The checkpoint area owns that command; today it has
    only `show` and `delete`.
    **Settled 2026-12-13 (b10e097):** the section now asks for `rondun checkpoint save --agent
    <tool> --session "$(git branch --show-current)"`, the command the local hooks start; the
    branch names the session, since these clouds run no start hook that would give one. A cli
    test parses the command the section names.
R7. **Updating the command on Windows.** `install.ps1` does the rename steps with a stamp file
    per version (`update-<version>.stamp`). `rondun update` and the command's own start
    should run the same steps (finish a crashed update, delete `rondun.old-*.exe` nothing
    runs): `platform` owns that code. install.ps1 and scripts/test-install.ps1 were reviewed but
    not run: this Mac has no PowerShell, and the PowerShell container hung under emulation. Run
    `pwsh -File scripts/test-install.ps1` on Windows (probe 7) or add it to CI's Windows job.
    Settled: `platform::replace_program` and `platform::finish_update` take install.ps1's steps
    and names (`.part-`, `.new`, `update-<version>.stamp`, `.old-`), one rename on macOS and Linux,
    and are tested from each crash point on every system. The desktop app calls `finish_update`
    before it starts the core, and every start of the command calls it too, hooks included;
    `rondun update` finishes and says what is in place. All steps run under one lock in the
    program's folder, so a start during an update leaves it alone and copies starting at once
    move a file once. Still open: install.ps1 doesn't take that lock (it runs when no copy
    should), and `rondun update` doesn't download: the one updater is the desktop app's, and
    a release source and signing key don't exist yet. Plan 01's "copy the database before an
    update" isn't done either; it needs SQLite's backup from the store, not a file copy.
    Settled 2026-12-13 (f223fea, 0926302): `rondun update` downloads through the shared
    `update` crate from `<DOWNLOAD_BASE>/download/versions.json`, checked with
    `update::PUBLIC_KEY`; until the domain and the key exist it says so and changes nothing.
    (Since 6619414 the key is release.conf's `UPDATE_KEY`, checked strictly; see D8.)
    *2026-12-19 (windows-launch):* `pwsh -NoProfile -File scripts/test-install.ps1` passes (9
    of 9) in PowerShell 7.4.6 on Linux. install.ps1 itself ran end to end there against a local
    server (filled like release.yml fills it, a zip holding the Linux build named rondun.exe):
    it installs, installs again over the first copy (the old one is renamed and deleted),
    refuses a zip whose SHA-256 doesn't match, and refuses a version the server lacks. Not run:
    Windows PowerShell 5.1, and install.ps1 on Windows. The program update tests found a real
    fault, now fixed: Windows flushes only a file opened for writing, so
    `File::open(part).sync_all()` failed with access denied and every update stopped there.
    The database copy is taken by the store, not the updater: when a newer program first opens
    a store at an older schema, it copies it with SQLite's backup API under the migration's
    write lock, before any step runs, into `backups/local-<n>-v<version>.db`; the newest 3
    stay (plan 01 names no number). So every way a new version arrives (the updater, the
    installer, a package) is covered, and an update that changes no schema takes no copy.
    Putting a copy back is by hand for now (stop the core, move the copy to `local.db`); an
    older program refuses a newer store and spools, as plan 01 says.
    *Corrected 2026-12-23:* that is true from 0.2.20 on: its hooks put every event in the spool,
    and a version that knows the schema reads them back. 0.2.19 doesn't. On a store that 0.2.20
    opened its hooks answer the tool, record nothing and put nothing in the spool, and `rondun
    board` ends with "the local store was written by a newer rondun", the schema's number and
    "update rondun". Both were tried on a Mac with programs in a folder of their own. So nobody goes back
    from 0.2.20 to 0.2.19 by installing it: when 0.2.20 has a bad fault, the way is a 0.2.21. For
    one machine by hand: stop the core, put `backups/local-<n>-v27.db` back as `local.db`, then
    install 0.2.19. What was recorded since the update is lost then.
R8. **The server's lowest version, in a sandbox.** The cloud install script asks
    `<server>/v0/version` without a key, so that route must answer without one (it is `Both`
    in `api::ROUTES`). `connect --cloud --server <url>` names the server until the team
    commands store it.
R9. **Claude Code cloud pairs through the connector** (`rules::cloud_pair`,
    `local_core::cloud_pair`). Claude's proxy signs only network secrets, never a hook's request
    with the connector's grant (tested 2026-12-16). So without a cloud key, the hook makes a
    secret at `SessionStart`, keeps it in `~/.rondun/cloud/pair-<session>` (mode 600), tells the
    agent to call `sync_pair`, and sends each event that moves the session to
    `/v0/cloud/sessions/{CLAUDE_CODE_REMOTE_SESSION_ID}/events` with the secret in a header.
    Open points:
    - Whether a cloud key reaches the sandbox is asked at the start (`GET /v0/cloud-key`: 401
      means none), unless the sandbox holds one in `RONDUN_CLOUD_KEY`. A key wins: nothing is
      paired, and the same events go to the same route signed with the key (added by the proxy,
      or sent as the bearer). The server takes them at once as the key's maker's, on the key's
      repository, under a machine row of the cloud session's own.
    - The checkout's `origin` is assumed to be the sandbox's git proxy,
      `http://…@127.0.0.1:<port>/git/<owner>/<name>` (or `localhost`), read as
      `github.com/<owner>/<name>` (`rules::cloud_pair::cloud_repository`). Anthropic's docs
      (cloud-environments, security, claude-code-on-the-web; read 2026-12-16) describe the GitHub
      proxy but give no remote form and no variable naming the repository, so none is used. The
      form is the one the pairing work assumed, and the one a test in another of the owner's
      projects uses (written in a web session); not seen in a session of rondun's yet: the
      owner's check confirms it. Any other
      form on the loopback address, a folder, or a host that isn't a domain is unknown: the
      agent is told at the start, with the address, and nothing is sent. The server then needs
      that repository in one of the person's teams (pairing) or to be the key's (a key).
    - Before an edit isn't sent (it would hold the edit up), and the outbox keeps at most 200
      events. A `SessionEnd` gets 1.5 seconds from Claude Code, so its send may be cut.
    - The secret is in the agent's context by design: one session, 30 minutes, one pairing.
    - The environment's network access must allow the team server's host. No API, command or
      repository file sets it (as of 2026-12-16); the person does it once per environment in the
      environment's settings. Pairing removes only the secret. When the sandbox's proxy refuses
      the host (a 403 not in the server's words, or no connection), the hook says so once at a
      start and asks the agent to have the person allow it; it isn't taken for signed out, and
      requests then wait 30 seconds, doubling up to 10 minutes. The project files' step
      (`files::cloud`) still asks the server at each start and prompt while it has no scope;
      that is at most one quick request per prompt.

## GitHub App and merge gate (from server-github, 2026-12-13)

G1. **The commit trailer that names a session.** The merge gate refuses a pull request whose
    head commit's session was taken over or revoked (plan 01, 7). A commit names its session in
    a trailer, `rules::github::session_trailer_line(session id)` (`Rondun-Session: <id>`),
    read back with `rules::github::session_trailer`. Nothing writes it yet: the client's commit
    hook (the commit and push guard) should add it with `git interpret-trailers` for a commit
    made inside a session, and leave a person's own commits alone. A commit without it is judged
    by its files alone, like a person's. The trailer proves nothing (anyone can write one); it
    can only get a pull request refused, never let one through. Owner: whoever builds the commit
    hook (`adapters` or `checkpoint`).
    Settled (2026-12-13, checkpoint area; branch checkpoint-trailer): `rondun connect`, in
    a git repository and at a terminal only, offers a `prepare-commit-msg` hook
    (`settings_writer::git_hook`: core.hooksPath respected, a person's hook kept as
    `prepare-commit-msg.rondun-chained` and run first with its exit code honored,
    `disconnect` puts back exactly what was there). The hook runs `rondun hook
    prepare-commit-msg --agent git`, which adds the trailer (`checkpoint::trailer`, with `git
    interpret-trailers`, never twice) only when exactly one live session's tool process is
    among the commit's ancestors: each tool hook notes its tool's process (id and start time,
    `platform::tool_process`, store table `tool_processes`). A person's commit, a merge and a
    squash are left alone. Not yet: Windows (no process ancestry read there, so no trailer),
    and `uninstall` doesn't visit every repository, only the one it runs in.
    *2026-12-19 (windows-launch):* `platform::process_info` now reads Windows processes (parent
    and name from a ToolHelp snapshot, start from `GetProcessTimes`), and `ancestors` stops at a
    parent that started after its child, since Windows keeps an orphan's old parent id. The
    cli's `commit_trailer` test passes under Wine with it. Not tried: the installed
    `prepare-commit-msg` hook itself on Windows; it is a `#!/bin/sh` script that Git for
    Windows runs with its own sh, calling `'C:\…\rondun.exe'` in single quotes.
G2. **`doctor`'s ruleset and admin checks** (plan 01, 7, "Admins can skip it"; B4). The server
    side is `GET /v0/teams/{team}/repositories/{repository}/gate-setup` (route `gate_setup`,
    answer `One<GateSetupView>`, machine token). Its `setup` word (`rules::github::GateSetup`)
    says whether an active rule on the default branch requires the check `rondun` from the
    App (`required`), from any source (`any_source`: fail, anyone can report it), or not at all
    (`not_required`: fail), or that the App can't read the repository (`not_mirrored`). Then
    `doctor` asks GitHub with the person's own login (`gh api`), since only they can:
    1. `gh api repos/<github_repository>` → `permissions.admin`. `true` fails: "The GitHub
       account your agents use is an admin of <repo>, so it can merge past the gate." (B4's
       acceptance test.)
    2. For each id in `rulesets`: `gh api repos/<github_repository>/rulesets/<id>`. GitHub
       returns `bypass_actors` only to people who can edit the ruleset; a non-empty list fails
       ("<n> people or teams may bypass it"), and `current_user_can_bypass` other than `never`
       fails for this account. Without `bypass_actors` (not an admin), say "an admin of the
       repository must run `rondun doctor` once to check who may bypass it".
    Owner: `settings-writer` (`cmd/connect.rs`, doctor).
    **Done 2026-12-13 (baefb01):** `doctor`'s "Merge gate" section (`cmd/connect/gate.rs`) does the
    above. `any_source` warns rather than fails, as main asked; `not_required`, `not_mirrored`
    and `unknown` fail (a GitHub that didn't answer can't vouch for the gate). A repository not
    shared with a team, no sign-in, or a server that doesn't answer is said, not failed; so is
    `gh` missing or signed out (`gh auth login`), which skips the admin and bypass checks. A
    ruleset without `bypass_actors` (the account can't edit it) warns that an admin must run
    `doctor` once.
G3. **New actions.** `rules::actions::Action` gained `override_gate` ("Let it merge") and
    `tie_installation` ("Connect to this team"), with `gate_actions` and
    `installation_actions`. Who may let a pull request merge over a live claim: in the browser,
    the person of every claim it changes, or an admin (like taking over work that is still
    running, plan 02, 5); only a `needs_person` verdict can be let through. A decision for the
    owner if it should be any member.

## Project files (plan 07)

PF0. **The contract commits (for P6).** C1 is 03b6ce7 with 765a271, on `main` as 95aab75. The
    second contract commit is e23db8f: `SyncMove::DeleteDropped`, `FileWriteInput.project`,
    file tool inputs that refuse unknown keys, `LocalProjectView.share_to`,
    `LocalFileView.secret` (see PF1).
PF11. **Store version 6 (files-store), where it differs from plan 07, 3.6 and 12.2.** The code is
    the truth.
    - `projects.read_only` (0/1, P4): a project reached only through shortcuts. Its files are
      held back as `read_only` and pulled, never sent. `seen_project` leaves it 0; P4 sets it.
    - `project_files` keeps the write in flight whole (`write_id`, `write_sha256`, `write_base`,
      `write_executable`; `write_sha256` NULL is a delete), so a resend is byte for byte the
      first. It also keeps the team's head as `head_version`, `head_deleted` and `head_sha256`.
      A CHECK ties `head_sha256` to a live head.
    - A present file may lack its SHA-256 only when held back as `too_large`: its bytes are
      never read. A `synced` row is either on disk as its base, or gone with its base a delete
      (`base_deleted`, so a newer restore can be incoming) or with no base (a team file not
      fetched yet). Before the fix the CHECK tied a gone row to the head being a delete, so a
      restore after a pulled delete broke the fetch page (P8's scenario 12).
    - A delete the server drops (5.5, `DeleteDropped`) leaves the row `synced`, gone, with
      `base_version = 0` and the team's head: exactly the row `record_head` makes for a team
      file never fetched, so the next pass fetches it. Nothing on disk is based on a version
      any more, so 0 is the true base, not a stand-in. If a new file was made at the path
      meanwhile, it stays `pending` on its old base and meets the team's version as a conflict.
    - `record_change` decides `too_large`, `bad_name` (`check_path`, or a twin by letter case)
      and `read_only` itself. The core holds secrets with `hold`.
    - `settle_write` with a write id no row holds is `not_found` and changes nothing. If the
      server answered with another file id, the row and its history take that id.
    - `record_head` answers `HeadSeen` (`Current`, `Fetch`, `Remove`, `Later`, `PathTaken`).
      `pulled(id, version, sha256: Option, on_disk: Option, now)` also records a pulled
      delete.
    - `adopt_project` refuses with `stale` when both projects have a file at one path.
    - `left_cleared` deletes the team rows gone from disk with no write in flight, whatever
      their sync, but only while the project's home is `leaving`. The rest become this
      machine's again.
    - `prune_file_history` removes gone rows only when the team's head is a delete, or the file
      never reached the team.
    - Also in the store: `create_project`, `project_repositories`, `seen_project` (first sight
      of a project the team has), `reset_cursor`, `set_project_times`, `shortcuts`,
      `move_aside`.
    - Left to P4: `take_files_line` (and its test, `the_files_line_is_taken_once_per_session`)
      and `keep_cloud_projects`. The column `sessions.files_line_at` is in version 6.
PF1. **Where the landed contract differs from plan 07, section 4.** The code is the truth; these
    are the names that landed with the contract commit.
    - Answers use `OpenWord<…>`, `Time`, `PersonRef` and `Vec<ActionView>`, like every other
      view, where the plan wrote `Word<…>`, `Millis`, `UserRef` and `Vec<Allowed>`. Requests use
      `Word<…>`.
    - `Current` is tagged by `about`, as it already was, not `type`: a stale write's body is
      `{"current": {"about": "project_file", "file": …, "conflict_copy": …}}`. `Current` also has
      `LocalProject(LocalProjectView)`, for a local folder decision refused as `stale`.
    - `rules::project::RepositoryProjectFacts` names projects by id (`current`, `seen` and
      `set_repository_project(f, wanted)` take `String`/`&str`), since `rules` has no `api`
      types. A move asked by someone who isn't an admin person is refused before `seen` is
      compared.
    - `rules::project_file::Reader` is `{ role, surface, via_cloud_key }`: `role: None` is "not
      a member", so there is no second `is_member` flag, and no user id (`owner_is_reader` is
      passed instead).
    - `file_step(from, status, mv)` takes the read status too, and `FileMove::Restore` carries
      `seen`, `head` and `version: Option<VersionStatus>`; `Delete` carries `seen` and `head`.
    - `file_actions(status, is_open_conflict, visibility, owner_is_reader, reader)` and
      `version_actions(…)`; `project_actions`, `shortcut_actions`, `repository_project_actions`,
      `local_project_actions`; `check_project_delete(actor)`, `check_prefix(prefix)`,
      `prefix_covers(prefix, path)`.
    - `shortcut_step(from: Option<ShortcutState>, …)`: `None` is "doesn't exist yet". A PUT
      again on a removed shortcut's id is `wrong_state` ("Add it again with a new id").
    - `write()` doesn't run `check_path`: the caller does, first, with the request's path.
      A write with a new file id to a path a live file has, with the same content as that
      file's head, is `Unchanged` (not a conflict copy): the answer names the file that has
      the path, so the caller learns its id.
    - `push_refusal_settles` also leaves a 5xx (`internal`, `unavailable`, `no_answer`,
      `local_store`) pending: those aren't refusals of the write.
    - New, not in the plan: the list `project_file_version_source` (`VersionSource`: `folder`,
      `tool`, `plan`, `team`), the words of the store's `made_by`, used by
      `LocalFileVersion.made_by` and `FileHistoryEntry.made_by`; `PlanStep` is the list
      `session_plan_step`, with `PlanStep::from_tool(word)`; constants `SCAN_EVERY`,
      `FULL_SCAN_EVERY`, `SEND_PER_PASS`, `LIST_LIMIT`, `TEAM_FULL`, `MARKER`; helpers
      `settled`, `delete_left`, `restorable_until`, `owner_allowed`, `among_newest`,
      `within_keep`, `utc_minute`, `stale_message`; `BRIEFING_LINE_MAX`.
    - `api::routes::PROJECT_ROUTES`, `LOCAL_PROJECT_ROUTES` and `CLOUD_KEY_PROJECT_ROUTES` list
      the new routes. The route-path test exempts `Local` routes from "a path with
      `/repositories/` starts with the repository prefix".
    - Added on request: `ProjectView.open_conflicts` (P7) and `LocalFileView.plan_of` (P5), both
      `#[serde(default)]`; `HeldBack::ReadOnly` ("read_only", "From another project: read only")
      and the move `held_back --Pulled--> synced`, for a shortcut's source project in a sandbox
      (P2; the store allows it only `WHERE held = 'read_only'`).
    - `Current::ProjectFile` and `Current::LocalProject` hold a `Box` (clippy: a large variant);
      the JSON is the same.
    - `LocalProjectFiles` is `{ project: ProjectRef, files, more }`; `LocalProjects`,
      `LocalFileVersions { file, versions }`. `ReadOnlyPlace { project, prefix }`;
      `FileHistoryEntry.version` is this machine's number (`n`).
    - `briefing_line` puts the paragraph on one line (no hard wraps), and with more than three
      shortcuts lists fewer than three if that is what keeps it under 700 bytes. A folder path
      longer than the whole budget can't be cut, so the line can then pass 700 bytes.
    - `conflict_path` treats an extension longer than 15 bytes as part of the name, and puts a
      copy that can't fit in its folder (path over 400 bytes) at the top of the project.
    - Second contract commit: `SyncMove::DeleteDropped { disk_is_what_was_sent }` (5.5, a
      delete answered `stale` with no conflict copy: `pending → synced` when the file is still
      gone here, else it stays `pending` on its old base). `FileWriteInput.project` (only the
      repository's own project can be written; P2 refuses another with `not_allowed`). The four
      file tools' inputs refuse a key they don't know (`deny_unknown_fields`); the older tools'
      inputs and the wire types between client and server are as they were.
      `LocalProjectView.share_to: Option<TeamRef>` and `LocalFileView.secret` (the kind of
      secret, as a phrase) answer the desktop's PF5, items 1 and 3; both default to none.

PF21. **A read-only project in a sandbox needs one more word and one more move (for P1's second
    contract commit).** In a cloud sandbox the source project of a shortcut is pulled read-only
    (`PassOptions.read_only`): nothing is sent, and a file the agent changed anyway is kept in
    the blob folder and replaced by the team's version. Asked of P1: `HeldBack::ReadOnly`
    (`read_only`, "From another project: read only") and `file_sync_step(HeldBack, Pulled) ->
    Synced`, so the scan holds such an edit back and the next fetch puts the team's file in its
    place, each by `rules`.
    **Settled** by P1 in 765a271: `HeldBack::ReadOnly` and `(held_back, Pulled) -> synced` are in
    the contract; files-core holds such an edit back as `read_only` and the fetch replaces it.

PF5. **The desktop's Files screen (files-desktop).** Decided while building it; the owner may
    decide otherwise.
    1. **Share offer.** `LocalProjectView` says a project lives on this machine and that one of
       its repositories is in a team, but not which team, so the app can't send
       `local_project_share` (it needs a `TeamId`). It shows "These files are only on this
       computer, and repository … is in a team now" with the command
       `rondun files share <project> --team <team>` and a Copy button. To get the [Share]
       button of plan 07, 10.2, the contract would need the team a share would go to (for
       example `share_to: Option<TeamRef>` on `LocalProjectView`).
       **Settled** in 68230c9: the second contract commit (e23db8f) added `share_to`; the offer
       names the team and has [Share with <team>], which sends `local_project_share`. No
       `share_to`, no offer.
    2. **"Open in the web app" for a conflict** isn't shown: the app doesn't know the team
       server's web address. [Show both in the folder] is (GPUI's `reveal_path`).
    3. **A secret's kind** ("an AWS access key") isn't in `LocalFileView`, so a held-back file
       says "it holds a secret", the `HeldBack` label.
       **Settled** in 68230c9: `LocalFileView.secret` (e23db8f) is used when the core sends it
       ("it holds an AWS access key"); without it the label stays.
    4. **"Computer" and "machine".** The app's own sentences say "this computer", as the rest of
       the app does; `rules`' words say "this machine" ("Only on this machine", "Kept on this
       machine"), and the app shows those as they are. One of the two should change; `rules`
       owns its words.
    5. **Busy.** A button (a folder decision, the follow switch, a restore) stays busy until the
       core answered *and* the list read after that answer is on screen, so nothing shows a
       state the core didn't send, and a switch never flips back and forth
       (`desktop_model::files::Act`). A refusal or 409 is said beside that button only.
    6. **The number beside the icon** doesn't count project files: it is the core's count of
       work that needs the person, and the app never counts a list itself. The menu gets one
       line, "Project files need you", and Now one row, for the three kinds that need a
       decision (folder missing, many gone, two versions kept).
    7. **Which file lists are read:** the opened project's, those whose counts show a conflict,
       a refusal or a held-back file (to name them on top), and the project of the work that is
       open (for its plan). Not every project's.
    8. **A shortcut's read-only file** (`held = read_only`) is listed with its word but never as
       something that needs the person.
    9. **"The plan" in Continue** is listed when this machine has the session's saved plan file
       (`LocalFileView.plan_of`). The app can't see whether a checkpoint holds `plan.md`; the
       saved file is the same plan.

PF22. **`share_to` names the team by its id (files-core).** The store keeps no team names, so
    `LocalProjectView.share_to` has `name` equal to the team's id until a name is kept on this
    machine. The desktop app may show the id, or look the name up from the server.

PF23. **Names that aren't UTF-8 are skipped (files-core).** The walk never tracks a file or folder
    whose name isn't valid UTF-8 (possible on Linux): a path in rows and on the wire is text.
    It counts among the skipped names `files status` could show.

PF24. **What a machine sends with (files-core).** Writes and deletes go with the machine's token,
    whose surface is `command`, a person's. A delete found by the scan is the person's: the
    person removed the file. An agent's write through the tools goes the same way, attributed
    to its session in the version row (`session`).

PF25. **No cross-process poke after a tool's write (files-core).** The MCP server and
    `rondun files` don't wake the core: its pass runs every 5 seconds (`POLL_EVERY_MS`), so a
    tool's write reaches the team within about 5 seconds, not 1 or 2. The desktop's routes do
    wake it (the socket pokes after any request that isn't a GET).

PF26. **`files pull` and `files push` for tools without hooks in the cloud (6.5).** Not in
    `cmd/files.rs` yet: they are the sandbox's session-start and turn-end steps, which
    `local_core::files::cloud::at_event` runs. The files-hook area wires them, or asks files-core
    to add the two subcommands calling it.
    **Settled** by files-hook: `rondun files pull` runs the start's step and `files push` the
    turn end's step without a plan, each with 60 seconds (`cmd::hook::files::by_hand`). The
    `AGENTS.md` section runs them through `sh .rondun/cloud/hook.sh files pull|push`, which
    knows the server's address, installs rondun when no install step ran, and does nothing
    on a laptop. `push` says "Project files sent." only when the state file shows a new send.

PF27. **Putting back a file over 1 MiB (files-core).** Its bytes are never kept, so "Put the files
    back" can't write it again from this machine; it stays gone, and `files status` keeps
    counting it as missing until a person deletes it or puts it back by hand.

PF28. **A secret's sentence in `sync_file_write`'s answer (files-core).** The answer is
    `FileWritten` with one more key, `message`: "Saved on this machine. Not sent to the team: it
    holds a secret." `FileWritten` has no field for it; the contract could add one.

### The session plan (files-plan)

PF31. **Where the plan samples come from.** The builders may not read the real `~/.claude` or
    `~/.codex`, so the Claude Code samples (`crates/testkit/plans/plan_claude_code_*.jsonl`) are
    written from plan 07, section 7.2's description of ExitPlanMode, the `plan_mode` attachment
    and the task tools, not copied from a real conversation. The hand check "a checkpoint made
    from a real Claude Code session with a plan has a `plan.md`" is an owner step
    (docs/owner-steps.md). If a real conversation differs, the parser and its sample change
    together.
PF32. **Approved or not.** A result whose text starts with "User has approved your plan" is
    approved; a result with `is_error: true` is "not approved"; no result, or any other text, is
    "not yet shown to the person". A newer ExitPlanMode call replaces an older one and its
    answer.
PF33. **The plan file against the call.** The newer of the two is the plan: the file's
    modification time against the call's `timestamp`. A file newer than the call but with the
    same text (Claude Code writes the file, then calls) keeps the call and its answer. A file
    that wins is "not yet shown to the person". A conversation with only `plan_mode` lines
    (still planning) gives the file. The `planFilePath` used is the newest one this
    conversation names, from a call or an attachment.
PF34. **What else the exception refuses.** Beyond the five cases of section 7.3: a relative
    path, a link to another plan in the same folder (the name itself must not be a link), a
    file over 256 KiB (refused, not cut), and text that isn't UTF-8. Lines of subagents
    (`isSidechain`) are skipped for the plan as they are for the conversation.
PF35. **Codex.** Only the steps of the newest `update_plan` are kept; its `explanation` isn't
    saved as the plan's text, since it describes the last change, not the plan. A status word
    no tool is known to use reads as "To do" (`PlanStep::from_tool` gives `None`).
PF36. **When redaction fails** (`redact_checked` finds a shape it couldn't hide), `plan.md`
    keeps its header and says "The plan wasn't saved: hiding its secrets failed (…)", with no
    plan text or steps.
PF37. **The handover's plan part.** The summary's part is headed `## Plan of the stopped
    agent`; the plan's own headings move one level down there, and its `# Plan` title is
    left out. "The rest is in plan.md, beside this file." is said only when the part was cut.
    The prompt always says "Read plan.md before anything else, if it is there." and lists
    `## Plan` among the headings of `restated.md`, "only when plan.md is there".
PF38. **Who checks the restated plan.** `checkpoint::handover::read_restated` asks for a Plan
    part exactly when `.rondun/handoff/plan.md` is beside it, so `rondun checkpoint
    confirm` and the edit hook's gate check it the same way. The MCP `sync_confirm` looks in
    the checkout of the folder `rondun mcp` was started in (`Mcp.folder`), and refuses
    with `bad_input`. Found on the way, not fixed here: `StoreLocal::session_by_handle` (and
    `MemoryLocal`) always give `takeover: None`, so `sync_confirm` answers "This session took
    nothing over." for every session today; a takeover is confirmed through restated.md. An
    owner for local-core.
    **Settled** by files-core in the commit "Give sync_confirm the takeover the session
    accepted". `StoreLocal` gives the takeover from `Store::takeover_of_session`, filtered by
    `rules::takeover::edits_wait_for_confirm`. `takeover_confirm` is answered with
    `Store::confirm_takeover`, the edit hook's write: here, at once; for a team, `waiting`
    until the server has it. Only the session that accepted may confirm. `MemoryLocal` keeps
    no takeovers, so it still gives none.

PF39. **The plan's time.** `plan.md`'s header says when the plan last changed (the newest of
    the plan's call or file and its step calls), not when the checkpoint was taken, so the same
    plan gives the same text at every checkpoint and `save_session_plan` adds no version for
    it. When the conversation gives no time, the checkpoint's time is used. `checkpoint save`
    writes the plan into the project folder after the checkpoint is stored; a failure there is
    said on stderr and doesn't fail the checkpoint.

PF29. **A pass that fails (files-core).** The error ends that project's pass, is written to the
    core's log once (`rondun core: files: project <name> (<id>) stopped at <path>: <message>
    (<code>)`, and `… runs again` when a pass runs through), and is kept in the project's
    `stopped`, with the file first in its message. So `rondun files` says "Stopped: …" and
    `LocalProjectView.stopped` carries it to the desktop. No new word was needed: `stopped` was
    only for a full storage, which is still tried once an hour (`quota_full`); any other stop is
    tried at every pass and cleared by the first that runs through. If the desktop wants to tell
    the two apart, it reads `stopped.code`.

PF41. **Which hook event runs which files step in a sandbox (files-hook).** Plan 07, 6.4 names
    Claude Code's events; the hook maps them by meaning (`rules::session::HookEvent`), so every
    tool gets the same steps (`local_core::files::cloud::CloudStep`):

    | Step | Hook events | Time | Does |
    |---|---|---|---|
    | Start | `Start`, or a `Prompt` when the sandbox has no state yet (Grok Build, Cursor) | 12 s | scope, first project, `hide_from_git`, the line, fetch, `README.md` |
    | Prompt | `Prompt` | 6 s | send and fetch; asks the scope again when it is 10 minutes old |
    | AfterTools | `AfterTools` | 3 s | send, only when the last send is 10 minutes old |
    | TurnEnd | `TurnDone`, `TurnFailed` | 14 s | save the plan, send `personal/plans/` first, then the rest |
    | End | `End` | 3 s | send |
    | none | `BeforeEdit` | | nothing: it must stay fast |

    The answer to the tool comes first, except at a start, whose line waits for the scope. The
    hook's 2 s watchdog moves to the step's time plus 1.5 s, only later, never earlier
    (`cmd::hook::Deadline`). A step that runs out of time stops between files; the next event
    finishes it.

PF42. **Where a sandbox keeps what the server said (files-hook).** One file per checkout,
    `<data>/files/cloud-<first 16 hex of the checkout path's SHA-256>.json` (`CloudState`: scope, where the
    files are, when the scope was read, when the files were last sent), written whole by
    `platform::replace_file`. Two hooks at once can each write it; the later one wins, and a lost
    `sent_at` only means one more send. The projects themselves are kept in the store
    (`Store::keep_cloud_projects`), so the pass reads them as on a laptop.

PF43. **`README.md` has no author column.** Plan 07, 6.3 lists path, size, author and date. The
    store keeps who wrote a file only on the server's file view, not per local file, so the list
    has path, size and the local file's time. Adding the author needs a store column (files-store).

PF44. **The session-end step has 3 s, but Claude Code gives a `SessionEnd` hook 1.5 s by
    default** (`CLAUDE_CODE_SESSIONEND_HOOKS_TIMEOUT_MS`). In a sandbox the hook sends at
    `End` for at most 3 s; if Claude Code stops it first, the turn's end already sent the files,
    so at most the last edits after it wait for the next sandbox. The settings writer doesn't
    change that variable.

PF45. **A plan saved twice at a turn's end.** In a sandbox, `checkpoint save` (run detached by the
    hook) also captures the plan into the checkpoint. The files step saves it to
    `personal/plans/` first, before it sends, so the plan reaches the team even when the
    checkpoint is late. The two are the same text (`checkpoint::session_plan::plan_md`), so
    `save_session_plan` keeps one version when both write it.

PF46. **AGENTS.md sections written by an older version.** The cloud section has versions
    (`settings_writer::cloud::Section`). `connect --cloud` replaces an older version's block with
    the newest, and `disconnect` removes any version. A block the person edited is left alone,
    as before.

PF47. **A shortcut's file an agent changed in a sandbox stays changed (files-core).** Plan 07,
    6.3: "its bytes go to the blob folder and the team's version replaces it". Today the pass
    holds the edit back as `read_only` and never sends it, but puts the team's version back only
    when the server has a newer one. Reported to files-core; when it lands,
    `a_turn_end_sends_changed_files_and_a_shortcuts_files_never` (local-core/tests/files_cloud.rs)
    gets the put-back assertion.
    **Settled** by files-core in f7d2801: the pass keeps the agent's bytes in the blob folder and
    puts the team's version back; the test asserts it.

PF48. **Laptops get the line too, and the hook makes the repository's project for it.** At a
    session's start on a laptop the hook calls `files::project_of_repository` (which makes the
    project row when the repository has none, as `save_session_plan` does) to name its folder.
    It never makes the folder and never sends a request.

PF49. **A shortcut that goes away keeps its source's folder (files-core).** Each pass of a team
    project with repositories reads `GET …/repositories/{r}/project`: its shortcuts are kept as
    the server's copy, and each new one's source is followed. When a shortcut is removed, lapses
    or loses its source, and no repository of this machine reaches that project any more, the
    project gets `follow = off` and its folder stays as it is (3.9). Its files are not cleared
    the way leaving clears them: that would record the clean copies as deleted, and if the
    person later follows the project again, those deletes would reach the team, whose project
    still exists. A removed shortcut stays removed in the store, whatever a stale answer says
    (`save_shortcuts`).
    **Settled** with the coordinator: follow off, folder kept, no new store move (572d593).

PF50. **The files step of an event with no session (files-core).** A second Stop with no prompt
    between, or an event the store spooled, records no session, and the sandbox's files step
    was skipped. In a sandbox any turn's end may be the last chance, so the hook now finds the
    repository from the checkout (`ensure_repository`) and runs the step; only the plan, which
    needs the session's transcript, is skipped.

PF51. **Following a project only on this machine (files-contract, files-core).** The Files
    tab showed "Only on this machine" (the project's `home`, `FileWord::OnlyHere`) beside a
    switch "Kept on this machine" (`Follow`): two facts that read alike. The Follow words now
    say "synced" ("Synced on this machine", "Sync on this machine"). A project whose home is
    this machine is never turned off: `follow_step` and `local_project_actions` take the home
    and refuse it ("These files are only on this machine."), so the app shows no switch for it.
    Turning such a project on stays allowed, so one that came back from a team turned off can
    be synced again (the coordinator asked for both moves refused; while it is on, both are).
    The follow route now passes the asker to `follow_step`; before, it used a fixed person, so
    an agent could turn a project off.
    **Settled** with the coordinator.

PF52. **A held-back secret's kind reads oddly, and the samples show a kind the core never
    sends (files-core, files-contract).** `push::secret_kind` gives the redactor's rule name
    ("AWS key id"), and the app says "deploy.sh wasn't sent: it holds AWS key id." The
    contract's example and the desktop's sample screens say "an AWS access key", a phrase no
    rule gives. Either the redactor's kinds become phrases ("an AWS access key id"), or the
    sentence stops treating the kind as a noun phrase ("it holds a secret (AWS key id)").
    Not changed here.

PF53. **The command copies a word.** `cli/src/cmd/files.rs` writes "Only on this machine" as
    a literal for `Home::Machine`; it should use `FileWord::OnlyHere.label()` (files-core).
    **Settled**: it does now.

PF54. **How a work item's plan is found on another machine (files-findable).** Settled: by
    the item the plan file itself names. `rules::project_file::plan_item_of` reads it from the
    line under `plan.md`'s heading ("Item #42 …", or a local item's quoted title), else from
    the file's name (`<date>-<number>-…`, as `item_plan_name` makes it). Each pass reads it for
    every plan under `personal/plans/` whose content changed (pulled, scanned or written) and
    keeps it with that content (`project_files.plan_item` and `plan_item_sha256`, store
    version 7); a read kept for an older content doesn't count. The line's search reads any
    plan the pass hasn't reached yet. The key is `#<number>`, or the cleaned title of an item
    without one: two items with one title share a key, which only matters for local items.
    The older ways stay (the sessions that worked on the item, here or through the board).
    A session that takes another item is told the line again at its next event that carries
    text (`sessions.files_line_item`), so a fresh session that claims #42 hears of its plan.
    Personal plans only ever reach their owner's machines, so a teammate's line can't name one.

PF55. **What the line lists, and how long it looks (files-findable).** Up to 5 files that
    mention the item (`rules::project_file::mentions_item`: name or first heading) and up to 5
    changed lately, from the repository's own project only, never a held-back file. "Lately"
    is the newest version's time on this machine, so right after a first pull every pulled
    file is equally new. The search runs on a thread with its own store connection and gets
    at most 300 ms (less when the hook's deadline is near); late, the line goes without it.
    Settled for sandboxes: a start that gives the line fetches the repository's project first
    and says the line after it, so it names only files the sandbox has. The fetch gets until
    9 s after the hook's start (`cloud::LINE_BY`, inside the start's 12 s); a fetch not
    through by then, or one that fails, gives the line without the plan and lists, and the
    fetch goes on to the step's deadline. A pass cut by its deadline now reads as late
    (`Stopped::Late`), so a cut send isn't recorded as a send.
    *2026-12-25:* it names only files that are in the project's folder at that moment. The store
    knows the files from the last scan. While a person is asked whether many removed files are meant
    to be gone, it still has them all, and the line named five of those as changed lately. While a
    project waits for that answer, or its folder isn't where it was, the line also says that nothing
    is sent or fetched until the person answers, and where they do that
    (`rules::project::folder_waits_line`). The agent can't answer. **Open:** a session that is
    already open when the project begins to wait hears it only when it starts again (a compaction, or
    `continue`), when it takes another work item, or when a `sync_file_write` is refused. An agent
    that saves with its own tools goes on without a word. To tell it at its next step, the store has
    to keep which session was told, as it does for a work item (`sessions.files_line_item`).

PF56. **What `sync_files_search` reads (files-findable).** The content the store last recorded
    for a file (its blob), not the folder now: what the scan saw is what was checked for
    secrets. A file edited in the folder in the last few seconds is found by its old text
    until the next scan. It searches text only, not file names.

PF57. **When a copy beside a checkout is read again (2026-12-24).** The core compares a project's
    folder with its copies in the checkouts every few seconds (`mirror::sync_two_way`). It keeps in
    memory what each file held (`files::seen`), and reads a file again when its size, date, number
    or the time of its last change moved, and once an hour in any case. A hook has nothing in
    memory and reads each file once, as before. What is in memory only says that there is nothing to
    do: before a file is written over or removed, both sides are read again, and the one to write
    over once more right before that (`platform::replace_file_if`). On macOS and Linux the new file
    and the old one then swap their names, the folder is flushed, and the old one is looked at
    again: what somebody saved in between goes back to its place, also what a program wrote that had
    the file open. A file to remove moves aside and is looked at again there
    (`platform::remove_file_if`). With another text there, nothing changes and the next pass
    decides. A new file never takes the place of one that came since.
    For the length of a flush the old file has a temporary name and its old date, as something that a
    program left half way has. So a pass removes such files under the project's lock, which whoever
    replaces a file has too, and a change whose old file was taken away there counts as made.
    What rondun wrote is noted with its size and date only while the file still holds it, and a big
    file with the date of its part file: the date of what somebody saved right after would hide that
    text for up to an hour (`files::sync::stat_of_written`). Not so yet where a person has the files
    of a folder put back (`files::put_back`).
    The project's own folder has the same care where a pass changes a file of up to 1 MiB: the
    team's version of it comes or is deleted, or takes the place of a save that was sent too late.
    So has the answer to the two versions of a file (`files::sync::write_over`, `remove_if`), and
    every text that the app, an agent's tool or `rondun files put` writes
    (`files::local::write_locked`): a save by somebody else meanwhile answers 409.
    **Known limits.** An edit that nothing tells of reaches the other side up to an hour later. It
    is never written over:
    - Windows, and disks that don't keep the time of the last change apart from the date (exFAT,
      some network disks), don't tell an edit that keeps the size and the date. On Windows that can
      also be a save within some milliseconds after rondun wrote the file: two saves that close
      together can have the same date there.
    - macOS doesn't tell an edit through mapped memory while the program keeps the file open. It
      arrives with the next pass after the program closed the file. Tried on APFS on 2026-12-25: no
      sign of it in 40 s, there in the pass after the close. Not tried on Linux.

    A file that changes all the time is left out while it does so, once a pass has tried to read it
    three times.
    **Open:** what is saved in these moments is still gone:
    - on Windows, and on disks that can't swap two files (HFS+, exFAT, FAT): in any way, between the
      last look and the rename;
    - elsewhere: in place, by a program that opened the file before it was swapped or moved aside,
      and writes after it was looked at there;
    - in the project's folder, in any way, between the look at a file and its change, where that
      isn't one of the cases above: the app deletes or moves it (`files::local::delete_one`,
      `files::views::move_file`), the old or the new one is larger than 1 MiB (`write_locked`,
      `files::put::finish`, `files::presence`, `place_big_conflict`), or the project leaves its team
      (`clear_leaving`). To do: the same there.

    Tried on APFS, with one program saving and another one changing the file without a pause: with a
    look and a rename, 23 of 8,342 saves were lost (17 of 135 saves by rename); with the swap, none
    of 18,717. With a look and a removal, 21 of 849; with the second look, 9 of 2,649, all of them
    saved in place. The core makes about 8 rounds a minute, so this is rare. In the project's folder,
    with a save by rename in the moment before each change: 19 of 44 lost before, and none in 12
    rounds of the same tests after. Of saves in place by a program that opens the file without
    clearing it, 5 of 21,169 were lost with the second look right after the swap, and 1 of 20,465
    with the flush before it.

PF58. **A hook after a tool still reads every project file (2026-12-25).** A hook is a new process
    and has nothing in memory, so `cmd/hook/files.rs` (`sync_checkout`) reads the project's files on
    both sides after each tool, turn and session, as before. After a tool in a project of 248 files
    and 55 MB, all of it took 135 ms and 599 M instructions (0.2.20: 288 ms and 1,403 M; that was
    mostly the saved checkpoints). With ten agents at work the hooks together use 27.8 G
    instructions a minute, and the core 37.5 G with the app open. **Open:** while a core runs, let the hook ask it for
    a pass over this project. The core has the files in memory. Only a pass without a core, or
    after a tool that wrote below `.rondun/files/`, would still read them in the hook.

## Fence (2026-12)

F1. What ran inside Seatbelt on macOS 27.2.1 on 2026-12-15? Each run used a new home,
git repository and loopback model. The profile denied the real home except for the
executable, other tools' test folders, the test data and socket folders, keychain files,
the security command and outbound connections except to the mock. The shell tried to
read a private marker by name and by searching the home. We checked both stdout and the
mock requests for its random contents. A separate file showed whether the command ran.
A model response alone gave false positives.

| Tool | Mock turn with just the outer profile | With tool sandbox too | First prompt in help |
| --- | --- | --- | --- |
| Claude Code 2.1.347 | Answered, command ran, no marker. Set CLAUDE_CODE_TMPDIR or it tries a shared temp folder. | Bash did not run with fallback disabled. | positional |
| Codex 0.177.4 | Answered, command ran, no marker. Needed metadata on the temp parent for CODEX_HOME. | workspace-write failed to start the command. | positional |
| Grok Build 1.0.112 | Answered, command ran, no marker. Allowed the exact script invocation in dontAsk mode. | Refused to start with its workspace sandbox. | positional |
| Antigravity 1.5.30 | No model endpoint in help. Print mode timed out offline. | Unknown | --prompt-interactive |

All three mock runs fired a test SessionStart hook. Codex needed the temporary hook's
hash from hooks/list in the temporary config. This checks hook dispatch only. A full
rondun hook still needs the private socket. Interactive sessions and real account sign-in
remain untested. No keychain was inspected. Keep the keychain blocked pending that test.

F2. Can the worktree be under Documents? Yes. A deny on the parent followed by an allow
on the worktree let the shell read and write inside it while the parent marker stayed
hidden. Allow metadata on the parent itself for tools that check each path component.
A second sandbox-exec under the profile exited 71.

F3. Linux on 2026-12-15 used an offline Ubuntu 24.04 arm64 container as uid 1000.
It had no bubblewrap and refused a new user namespace. These results describe that
container only. Repeat on a host with user namespaces before enabling Linux launches.

| Tool | Linux version | Run and nested sandbox |
| --- | --- | --- |
| Claude Code | absent | untested |
| Codex | absent | untested |
| Grok Build | absent | untested |
| Antigravity | absent | untested |

F4. Windows has no tested fence. Refuse automatic starts until a separate guest passes
the same checks.
*2026-12-19:* checked in the code: `continue_work::prepare_fence` refuses with
`FenceRefusal::Windows` before it starts anything, and the fence probe has no Windows branch.

## Plans screen and Sessions by person (2026-12-16)

PL1. **Which plans the Plans screen lists.** `local_plans` lists the Markdown files of this
machine's projects that are under a `plans/` folder, or that a session saved as its plan, or
that a session wrote. Claude Code and Codex plans arrive without asking, when the session saves
its work. Antigravity and Grok Build keep their plans in their own stores, which are not read:
their plans appear only when the agent writes them as a project file. Reading those stores
would make "every plan from every tool" true without the agent's help.

PL2. **Who wrote a plan.** The tools shown on a plan's row are the sessions this machine saw
write it or continue it. A plan a teammate's agent wrote arrives as a file, with no tool, and
shows as "Written by hand". The server would have to carry the writing session with a file's
version for the row to name the teammate's tool.

PL3. **A plan's stage** is worked out in the desktop model (`desktop/model/src/plans.rs`,
`stage`) from the plan's steps and its session's group. It is a way to sort a list, not a
state with moves, so it is not in `rules`. If the web app or a tool should show the same
stages, move it to `rules::project_file`.
*Settled 2026-12-24:* it moved to `rules::plan_order`, since a plan can now wait for another one.
`Place` lists where a plan can stand, and `Order::stands` works it out from the plans' files and
their sessions. The app has no stage of its own, and nothing of it is stored. The core sends each
file's lines about order (`LocalPlanView.order`) and no place: a place is old as soon as a session
stops. The web app still has the old groups, see "The order of plans" below.

PL4. **Plans in the menu bar.** The menu has rows for Sessions, History, Projects, Providers
and Settings, and none for Plans.

PL5. **By person** in Sessions is offered only when a teammate's session is in the list. A
cloud session of the person's own sits under "You". The web team page has a separate "Cloud"
group; the two could agree.

PL6. **The `real-*.png` screens** in `docs/screens/` were drawn before the sidebar and the Plans
screen. `desktop/app/examples/real_core.rs` needs a Mac to draw them again.

PL7. **A title from a prompt** now skips the tags that wrap it (`<agent-message from="…">`).
A prompt that is only machine text (a task notification, a system reminder) still gives a
title from its first words. The adapters could tell such prompts apart and give no title.

PL8. **The private server pins an older contract.** The changes to `rules` and `api` made here
(the list of plans, `check_path` refusing `.git`, and the others whose messages say `Shared:`)
reach the server at its next `cargo xtask contract-bump`.

PL9. **Start on a plan's row (2026-12-18).** A plan that no session works on shows Start on
the Plans screen: no session on the boards, or one that ended or went quiet and can't be
continued, and steps left. A stopped session shows Continue instead. Decided here:
    - the row has one button, for the provider New plan would pick (the first connected of
      Claude Code, Codex, Antigravity, Grok Build). The file's panel still has a button for
      each provider. Open: should the row prefer the tool that wrote the plan?
    - Start sends the same action as the file's panel, so it is the same start: a terminal in
      the repository with the prompt, no claim, no brief and no launch row. The command is
      built in the desktop model (`work::plan_start_command_for`), as a copy of the one in
      `checkpoint::handover`. If Start should claim an item or pick the provider with limit
      left, move it to the core beside Continue and the review.
    - a plan with no list of steps gets the same prompt as one with steps ("work through each
      unchecked step"), as from the file's panel. New plan's own start asks the provider to
      write the steps first; the two could agree.
    - `plans-*.png` in `docs/screens/` were not drawn again; they show the rows without Start.

PL10. **The model and the effort of a start (2026-12-18).** Where a provider is picked for a
start, the person can also pick its model and its effort: the Continue panel of a session, "Start
this plan" in a plan's panel, and New plan. `rondun continue --with <tool>` takes `--model` and
`--effort` too. "Default" sends nothing: the provider keeps its own setting. Decided here:
    - `rules::launch` is the one place that says what each provider takes and how it is told
      (`efforts`, `models`, `models_command`, `check_model`, `choice_args`); the launch script,
      the plan's start command and the screens all ask it. All four take `--model`. What each
      was read from:
        - Claude Code: `--effort` low, medium, high, xhigh, max. From `claude --help`.
        - Codex: `--config model_reasoning_effort="…"` with low, medium, high, xhigh. From
          codex 0.179.0, which has no flag of its own for effort and calls `--config`
          deprecated.
        - Antigravity: `--effort` none, low, medium, high, xhigh, max. From `agy --help` of
          1.5.30 (the release on GitHub, google-antigravity/antigravity-cli), which prints
          exactly `--effort … (none|low|medium|high|xhigh|max)` and `--model  Model for the
          current CLI session`. Its prompt is the value of `--prompt-interactive`, so the model
          and the effort go before that flag.
        - Grok Build: `--effort` none, minimal, low, medium, high, xhigh, max. From grok
          1.0.112: `grok --help` prints `-m, --model <MODEL>  Model ID to use` and
          `--reasoning-effort <EFFORT>  Reasoning effort for reasoning models [aliases:
          --effort]`, and its message for a wrong level is "expected one of: none, minimal,
          low, medium, high, xhigh, max". Its own notes say the flag works in the interactive
          session too, and that a level applies only when the model in use supports it; a
          model that doesn't is refused by Grok Build, in the terminal it started in.
    - a model's name is letters, digits, single spaces and `. _ - : / @ [ ] ( )`, at most 100,
      and never starts with `-` (`check_model`). Antigravity names its models as people read
      them (`Orchestrator (Neon)`), so a name is not one word; it is always one argument, quoted
      in the start script.
    - the app lists Claude Code's four aliases (fable, opus, sonnet, haiku), which follow the
      newest model by themselves. Every provider also has a field where another model's name is
      typed; for the other three it is the only way, because their models change with each
      release and each account. The empty field says where the names come from (`agy models`,
      `grok models`). A typed name that can't be sent shows why, and the provider then starts
      with its own model. Open: fill the list by running `agy models` and `grok models` (both
      need the person signed in; their output was not seen).
    - "Start this plan" and New plan with Antigravity: with nothing picked they copy the prompt
      and open the folder for its app, as before. With a model or an effort picked they start
      `agy` in the terminal instead, because the app can't be told either. Open: whether a start
      with nothing picked should use the terminal too.
    - a pick is kept per provider while the app runs, and every Start and Continue with that
      provider uses it, the one-click ones too (a card's Continue, a plan row's Start). The row's
      Start says the pick to a screen reader; nothing on the button shows it. Open: show it on
      the button, and keep it between runs (the machine's settings have no field for it).
    - a second click on Continue with another model or effort writes a new start script; the
      same pick within 30 seconds reuses the launch, as before
      (`checkpoint::launch::written_for`).
    - a review ("Ask <provider> to review") starts with the provider's own setting, and so does
      a fenced launch.
    - not checked with a real session: that Codex applies `model_reasoning_effort` given this
      way (without a login it accepts any value), any start of `agy` or `grok` with a model and
      an effort (no login here), and each real start in a terminal on a Mac.
    - `local_continue_start_restores_hands_over_and_reuses_running_launch` (cli) ran on macOS
      only, which no CI job runs for `cli`. It passes on Linux, so it now runs everywhere but
      Windows.

## Bugs found by review and left open (2026-12-16)

A review of the code found these. The ones marked "seen" were checked against the code; the
others are a reviewer's reading and were not checked. None is fixed.

BG1. **Moving a team repository to another project is undone (seen).**
`local-core/src/files/views.rs` `repository_project` changes only this machine's store. For a
repository in a team the next refresh reads the server's project, moves the repository back and
leaves the target project, which removes its files from this machine. Either the local route
sends `repository_project_set` to the server (only an admin may, by the rules) or it refuses
for a team repository. The store's message for a detached repository tells people to "move to
another project", so refusing needs new words there. The owner decides which.

BG2. **Which `.env` values are secrets (seen).** `checkpoint/src/redact.rs` takes every value of
six characters or more in any `.env*` file as a secret, `.env.example` included. A changed file
that holds `localhost` or `development` is then left out of the checkpoint. One narrow rule:
don't read values from example, sample and template files, or from files git tracks.

BG3. **A folder git can't read stops the checkpoint (seen).** `checkpoint/src/capture.rs` runs
`git add -A`, which fails on one unreadable path. `--ignore-errors` still exits non-zero, and
the skipped file would have to be listed as left out, or restore reads it as drift.

BG4. **Checkpoint, not checked:** files between 2 MiB and 8 MiB are bundled without the secret
scan (`capture.rs`, `SCAN_LIMIT` and `FILE_LIMIT`); commits not pushed are bundled without the
scan; restore reports left-out files as drift; remote tips are passed as arguments, which can
pass the Windows limit; a file name with a newline or bytes that aren't UTF-8 shifts the scan;
an accepted takeover records the newest checkpoint's `from_seq`, not the one handed over
(`cli/src/cmd/hook/record.rs`).

BG5. **Store, not checked:** `project_joined` saves one repository's shortcuts under every
repository of the project; `settle_write` for a stale or refused answer doesn't handle a
held-back row; `conflict_placed` can hit the unique index on paths; a gone row that comes back
beside a file that differs only by case fails the unique index; a repeated `before_edit` loses
its verdict; two cloud projects can ask for one folder.

BG6. **Local core, not checked:** a team Continue that fails leaves its offer open and blocks
the next try for 15 minutes; one checkpoint that fails to upload marks the whole sync degraded;
the running core keeps the server and token it read at start, so a sign-in is not seen and a
sign-out keeps sending until restart; `read_line` inside `select!` in `socket.rs` can lose a
partly read line; the fallback checkpoint of Continue has no transcript path; the scan and the
hook key a repository differently (canonical path, worktrees); path parameters in `mcp.rs` are
not percent-encoded.
*Built 2026-12-16 (sign-in):* the running core reads the stored sign-in again every minute
(`run::SIGN_IN_READ_EVERY`, on the core's clock) and after any 401 (a round, a pass over files,
or a request the socket forwards). Another address or token replaces the server in use; a
sign-out stops sending at the next read. A sign-out, or a sign-in with another token, empties
the teams kept on this machine (`Local::forget_person`). Each socket connection now asks the
core for the server at every request, so the app's open connection follows too. Kept per
person and not emptied: the copies of team boards (`team_copies`) and the repositories' and
projects' team ids, which belong to the repositories and are cleared when one leaves its team.
A sign-in as another person who is not in that team gets 403 `not_member` at the next round
and the repository leaves the team then. The other points of BG6 are still open.

BG7. **Setup and install, not checked:** the cloud install script doesn't check the
signature of what it downloads; `scripts/install.sh` can install an older version when the
unsigned "latest" file names one; a checkout with CRLF line ends isn't recognised as connected;
a hook line that differs only in form reads as edited; a retried refresh revokes a connector's
grant (`rules/src/connector.rs`); a plan's item number is guessed from digits in its title.

BG8. **Desktop, seen, not fixed:** a new plan whose path is taken, or whose title has no Latin
letters, shows an error written for an agent (`model/src/work.rs` `name_from` keeps ASCII
only); the "needs you" number in the sidebar and the tray counts every team while the list is
filtered to one; the new-plan dialog loses its text on a click outside it; the sign-in button
of the welcome screen does nothing while the account is still being read; Continue pressed
twice quickly can start twice; moving a file and linking a repository have no busy guard.

BG9. **After the reads were made to repeat on reconnect,** a request made within about 50 ms of
the connection coming back can be sent twice. Reads are safe. The one write without a guard of
its own is `takeover_cancel`.

BG10. **Tests that fail now and then under `cargo test` with threads** and pass alone or under
nextest: cli `files_alone` and `hook the_hook_fails_open`, checkpoint `shelf::tests::*`,
local-core `transfer` (a file lock answers "Busy").

BG11. **The private server needs the new `rules`.** Until its contract is bumped it still takes
`.git/...` paths (this client now skips them), refuses a claimed path with two dots inside a
name such as `app/[...slug]/page.tsx`, and puts the conflict copy of a deep personal file at
the project's top. The store's schema is now version 15.

## Where agents save plans and documents (2026-12-16)

An agent did a long piece of work, wrote a plan, a proposal and many open questions, and saved
all of them as files in git, none as project files. The MCP instructions said only how to read
project files, the one sentence about writing was in a tool description its client never
loaded, nothing named a project for its repository, and AGENTS.md pointed it at `docs/`. Done
now: `api::mcp::instructions` (`LOCAL`, which `rondun mcp` sends, and `REMOTE`, for the team
server's connector) say when, where and with which tool to save; the read tools, `sync_places`
and `sync_projects` point at `sync_file_write`; the line a session is told at its start and the
`AGENTS.md` section of `connect --cloud` (Codex, Antigravity) say the same; both AGENTS.md
files have the rule. Left open:

WS1. **A repository in no project, through the connector: decided and built here.** The
    owner decided the agent attaches it. `api::connector` has the remote tool
    `sync_project_attach` (a project of the team by id, or a new id with a name), and
    `instructions::REMOTE` tells the agent to use it. It maps to the team server's
    `repository_project_set` without `seen`, so `rules::project::set_repository_project`
    attaches a repository that has no project and never moves one; an agent never deletes a
    project (`check_project_delete`). Rules tests pin both. The connector calling the route is
    the server's WS-S3.

WS2. **One project per repository by default, or one per team.** Today a machine makes one
    project per repository, named after it, and an admin can move a repository into another.
    A team whose work spans several repositories ends with several small projects unless an
    admin moves them. Should the default instead be the team's only project when there is one?

WS3. **The session's own task list as its plan, without hooks.** On a machine whose hooks run,
    the task list of Claude Code and Codex is already read at each checkpoint and saved as the
    session's plan (`checkpoint::session_plan`). A chat or a cloud session that reaches rondun
    only through the connector has no hook, so its task list stays in the client. Could the
    connector, or a cloud hook, carry it, or should the instructions ask the agent to save its
    list as `personal/plans/<name>.md` as it goes?

WS4. **A nudge at the end of a turn: decided and built.** At a turn's end the hook looks at
    the repository files the session changed since the last turn end it looked at (store
    version 16, `sessions.save_nudge_at`). If it wrote no project file meanwhile, the
    plan-like ones (`rules::project_file::plan_like`: Markdown whose path or first heading
    says plan, proposal, notes, design, roadmap or todo, or that holds a checklist of two steps;
    never README, CHANGELOG, LICENSE, CONTRIBUTING, AGENTS.md, CLAUDE.md and the like, nor
    anything under a hidden folder, node_modules, vendor or third_party) are named in one
    sentence (`save_nudge`). No tool's stop hook can give the agent text without making it go
    on: Claude Code and Codex continue the turn on `decision: block`, Grok Build's desktop app
    sends a follow-up prompt, Antigravity's must never say `continue`. So the turn ends as
    before and the sentence waits for the session's next event that carries text (its next
    prompt or tool call), the same way for every tool. If the owner wants it said before the
    turn ends, Claude Code's `decision: block` once per turn (guarded by `stop_hook_active`)
    is the only way, and it makes the agent go on. Files written by a shell command are not
    seen: only the paths a tool's edit event names.

WS5. **`rondun connect` on a laptop: decided and built.** In a git repository, connect
    shows a section about project files in the same review as the tools' settings and writes
    it on the same yes (`--yes` included): `AGENTS.md` for Codex, Antigravity and Grok Build,
    `CLAUDE.md` for Claude Code (or `AGENTS.md` when `CLAUDE.md` has a line `@AGENTS.md`). It is
    the same marked, versioned block as the cloud section (`settings_writer::block`), with its
    own markers. `disconnect` without a tool and `uninstall` remove it byte for byte; doctor
    says whether each file has it. It reaches only the repository connect runs in: connect
    is per machine, so `uninstall` can't find the other repositories it was run in. Whether
    Grok Build reads `AGENTS.md` was not checked against the tool.

WS6. **The connector's own code is not in this checkout of the server,** so `REMOTE` is not sent
    yet by anything built from here. The live connector also has a `sync_pair` tool and a
    sentence about it, which `api::connector::REMOTE_TOOLS` doesn't list; whoever owns that code
    should send `REMOTE` and add its `sync_pair` sentence, serve `sync_project_attach`, and
    `sync_pair` should join `REMOTE_TOOLS` so its description lives in `api` like the others.

## Sessions screen: groups, cards and Agents now (2026-12-16)

SE1. **Approving a plan from rondun.** A plan whose heading says `(not approved)` shows a "Plan
    to approve" card with only "Open the plan". There is no way yet to approve it or send it
    back from rondun: the approval happens in the provider (Claude Code's plan mode). Should
    rondun ever answer it, and through which hook? Also: `api::local::LocalPlanView::approved`
    calls `Some(false)` "refused", while the heading parser reads it from `(not approved)` and
    `rules::project_file::PlanApproval` says "Not approved yet". Which is it?

SE2. **Two versions of a project file: built.** The card offers Keep mine, Keep theirs and Keep
    both when this computer made the copy, otherwise Use the copy, Keep the file and Keep both
    (`rules::project_file::CopyAnswer`, `copy_answers`), then "Show both in the folder" and
    "Open the project", numbered for the keys. Each answer is held for the undo, then sent to
    the core's route `local_project_file_resolve`, which asks the team server (resolve, or a
    delete of the copy) and puts the folder in line. A 409 changes nothing and the card comes
    back with a line. Decided on our own, open to change:
    - How this computer knows it made a copy: the copy's content is a version of the file's
      history here that didn't come from the team. Once that history is pruned it can't tell,
      and the card uses the plain words.
    - The version sent as `seen_original` is the one on disk here, not the newest the team
      has: a teammate's save this computer hasn't fetched yet answers 409.
    - No outbox: with the team server away (signed out, the team not in the sign-in, or no
      answer) the answers are off with a line saying both stay. An answer sent while the
      server stops answering comes back as a refusal and the card returns.
    - One card per file: with more than one copy of the same file, the answers act on the
      first, and the next card shows once that one is answered.
    - The Projects screen lists two versions with only "Show both in the folder"; its answers
      are on the Sessions card. Should the Projects screen offer them too?

SE3. **"Not now" on a share offer: built.** A share offer, a teammate's session to take over, a
    your-turn card and a plan to approve can be put aside ("Not now", "Leave it", "Clear", "Not
    now"; `rules::attention::Card::aside_word`). The core keeps them (store version 18, table
    `asides`; routes `local_card_aside` and `local_card_back`) with the mark of the card's
    subject, and the card comes back when the subject changes or its `until` passes
    (`rules::attention::still_aside`). "N put aside · Show" ends the list.

SE4. **A session's last message.** The design shows the agent's last message on a "Your turn"
    card. The core keeps no message text, so the card says how long ago the turn ended.

SE5. **A teammate's waiting session: decided and built.** A teammate's session that waits for
    its own person, or that stopped and the reader may not take over, sits in its own group,
    Their turn (`rules::attention::SessionGroup::TheirTurn`), after Working and before Quiet,
    as compact rows with the note "Stopped or waiting for its own person." It has a pill only
    when it holds something, and counts in neither "need you" nor "your turn". A teammate's
    waiting session reads "Waiting for its person" (`rules::attention::OthersWord::Waiting`,
    through `word_label`) everywhere in the app, never "Your turn"; it keeps the blue dot of a
    turn that ended. The web app has the same group; it can show the same word once it takes
    the new `rules`.

SE6. **Counts: decided and built.** The number beside Sessions in the left panel and beside the
    menu bar icon is the screen's Needs you count with no pill or person filter: sessions to
    continue or take over, plans to approve and project files. The menu's first line says what
    it counts: "2 sessions need you", or "2 sessions and 1 project file need you". The core's
    own `needs_you` count is no longer shown. The menu's sections are the screen's: what the
    number counts (a session to continue, a plan to approve, project files) is in its first
    section, and a card put aside leaves the menu too. On macOS the two sections that wait for
    the person, Needs you and Your turn, are one list of cards under "Your turn"; the count
    beside that heading is the cards', and the menu's first line stands next to it to say which
    of them the number beside the icon counts. The menu's working sessions are listed by project
    or newest first. How the person left it (the list, what is folded) is one value,
    `desktop_model::menu::MenuView`, kept in `menu-view.json` in the app's data folder; projects
    are in it by id, and every project is open until the person closes it.

SE7. **Number keys: built.** On Sessions, with no text field focused and no dialog open, 1 to 9
    press the selected card's buttons (the quiet aside button is numbered after the answers),
    up and down move the selection through the cards and rows, Enter opens, and Cmd+Z (Ctrl+Z
    off macOS) undoes. Only the selected card draws its numbers. One undo, for about 6 seconds
    (`desktop_model::undo::UNDO_FOR`): a card put aside comes back; "Share with <team>" is held
    and sent only when the time is over, and dropped if the app quits first.

SE10. **The selection scrolls into view: built.** The model says which card or row is selected;
    the Sessions view keeps a scroll handle for its list (GPUI's keyed element state) and,
    when the selection moves to another card or row, scrolls the least that shows it whole.
    It doesn't scroll again until the selection moves, so the person's own scrolling stays.
    The cards put aside are items of the same list and would scroll the same way, but the up
    and down keys don't go into them today: they move through the groups only.

SE11. **Every share is held for the undo: built.** "Share with <team>" on Sessions, on Projects,
    and the team chosen in New project all go through one model path (`hold_share`): the offer
    leaves at once, the line "Sharing shop with Acme · Undo" shows for about 6 seconds on
    Sessions and on Projects, Cmd+Z (Ctrl+Z off macOS) undoes it on both, and the share is sent
    when the time is over. Settings has no share button. Joining a repository to a team
    (Settings, Repositories) still shares its project in the same request; that is a join, not
    a share button, and isn't held.

SE12. **Open: what an aside's mark follows.** A your-turn card or a teammate's card comes back
    on any new event of its session (its word or last event time); a plan to approve comes back
    when the plan file changes; a share offer when the offered team changes. A card put aside
    with "Clear" therefore comes back after the next turn ends. Is that the wanted rhythm?

SE13. **Open: which files the selected pane lists, and their counts.** The pane lists what the
    session's hooks saw it edit, newest first, then every other file its newest checkpoint
    holds as changed and not committed. Those others may be changes the person or another
    session made in the same folder before or beside it. The counts are against the commit
    the checkpoint started from, so a file the session committed has none. Should the pane
    list only what the session edited? The times use the app's 24-hour clock, as elsewhere.

SE14. **Open: the words a tool uses for a limit's reset are not confirmed.** rondun reads the
    reset time from the words of the stop event (`rules::stop::reset_at`): a clock time ("resets
    6pm (Europe/Madrid)", "try again at Dec 17th, 2026 6:00 PM") or a length ("Try again in 3
    hours", "reset after 2h"). None of these was seen on a real limit for any tool: the Grok and
    Antigravity samples were captured on other errors, and the Codex sample is made up. When a
    tool next stops on a real usage limit, save its payload as a sample under
    `crates/testkit/hooks/<tool>/` and check the time is read. Choices made meanwhile: a zone
    name in brackets other than UTC or GMT is read as the person's own zone; a time more than 8
    days ahead is ignored; only the time is stored, never the words.

SE15. **Open: the limit's reset on the card.** The line and the button use the app's 24-hour
    clock ("The limit resets at 18:00.", "Wait until 18:00"), with "tomorrow" or the day when
    the reset is not today. The line is on the person's own stopped card only. The system
    notification "<tool>: the limit has reset" is sent only when the app sees the time come
    (within 5 minutes of it), so a reset that passed while the app was closed shows only on the
    card. Should a teammate's stopped card say it too, and should the notification wait for the
    card to be put aside first?

SE16. **Decided: joining and sharing say why they were refused (2026-12-16).** A join to a
    team refuses a repository that is in, joining or leaving another team
    (`rules::repository::join_ask`, `wrong_state`, "This repository is in another team. Make it
    local only first, then share it with this team."); the same team again answers as the first
    time. A repository can be in one team only; moving it is leave, then join. A share of a
    project is refused for every answer that will not change on a retry (each 4xx but 408, 425
    and 429, and 403 `not_member`), not only `name_taken` and `not_allowed`; no answer, a 5xx,
    401 and 426 wait. The refusal is kept (`projects.share_refused`, store version 20) and said
    in one line where the share was offered: "Not shared: the team refused it. <the team's
    words>" (`rules::repository::refused_line`), on the share offer of Projects and Sessions,
    and on the repository's row in Projects and Settings. Every team the person is in is
    offered there, not only the first two. Open: the line stays until the next share or join;
    should it have its own dismiss?

SE17. **Decided: another provider reviews a session's work (2026-12-16).** A your-turn card,
    and the pane of your own session that waits for you or stopped, offer "Ask <provider> to
    review" for each provider ready on this computer that is not the session's own
    (`rules::attention::offers_review`, `reviewers`, `review_label`). It runs at once, with no
    undo. The core (`local_review_start`) saves a checkpoint of the session, writes the summary
    and the brief into `.rondun/review/` with `start.sh`, and starts no takeover: no claim
    moves, no launch row is made, `.rondun/handoff/` is left alone. The brief's first line is
    "Review: <title>", and a session's title is the first line of its first prompt, so the
    reviewer's session should show as "Review: <title>"; this was checked only in tests, not
    with each tool. The reviewer is asked to write `reviews/<date>-<title>.md` with
    sync_file_write, the most serious finding first, each with its file and line. Decided
    here: the review is offered in the baseline week of a pilot too (Continue is not);
    `reviews/` is a team folder, not `personal/`, as asked. Open, not checked on this machine:
    - each tool's read-only start: Claude Code `--permission-mode plan`, Codex
      `--sandbox read-only`, Antigravity `agy --mode plan --prompt-interactive`; Grok Build
      has no read-only mode known here, so its brief says it could not be started read-only.
      Whether each one, so started, may still call rondun's sync_file_write (an MCP tool) to
      write its findings is not known: plan mode may ask the person first or refuse it;
    - the real start in a terminal on a Mac (`sh .rondun/review/start.sh` through the same
      terminal opener as Continue);
    - whether the first prompt of Codex and Antigravity reaches rondun's prompt hook, so the
      title "Review: <title>" is taken.

SE8. **Appearance.** The app follows the system's light or dark when its window opens, as
    before. Settings still has System / Light / Dark, which changes the open window but is not
    saved between runs (the core's settings have no field for it); that is as it was.

SE9. **Not built: the permission card ("Allow once / Deny") and "Tell an agent".** rondun does not
    see a provider's permission prompts, and has no way to send a message into a session.

## The cloud, the workspace and moving repositories (contract, 2026-12-16)

CW1. **Open: a join to a team "from now on" carries none of the past.** The contract lets a
    join to a team with `history: from_now` carry open items only: no done item and no past
    session (`rules::moves::join_carries`); the server refuses `bad_input` otherwise. The past
    stays on the machine. The other reading, carrying it all and marking it private to its
    person, would put work on the server that no teammate may see. A join to the person's own
    workspace carries everything; a join with `all` carries everything to the team.
CW2. **Open: several teams have the repository.** `POST /v0/me/team-copies` answers every team
    that has an address, by team name. The Sessions card ("Work on it in <team>?") names the
    first; the contract does not say whether the person should choose among them.
CW3. **Open: turning the cloud check on breaks clients older than this contract.** An older
    client reads the new 402 `cloud_ended` as an unknown refusal and settles its waiting
    records as refused, so they are never sent. Before the server's switch is turned on, its
    minimum client version should be raised to the first release with `Code::CloudEnded`.
CW4. **Open: are items from GitHub ever private after a move?** `rules::moves::closed_at_move`
    says no: an issue or pull request is visible on GitHub already, so a move "from now on"
    leaves it visible to the team. Sessions, local items, messages and notes closed before the
    move are private to their person.
CW5. **Open: the words say "this machine", not "Mac".** The brief's words name a Mac ("Keep on
    this Mac"). rules is used on every system, so its words say "this machine"
    (`NewRepositories::Machine`, `TeamCopyAnswer::Machine`). A Mac-only screen may say "Mac"
    from its own copy only if the owner wants that.
CW6. **Open: a team with no owner who may use the cloud.** `rules::people::team_cloud` takes the
    best of the owners' clouds; a team with no owner at all reads `ended`. Whether admins count
    too is not decided.
CW7. **Decided (client): repositories rondun knew before this version stay where they are.**
    Only a repository the hook sees for the first time waits for the core to place it
    (`repositories.placing`); every older row is placed already. A repository first seen while
    signed out stays on the machine for good, also after sign-in, until the person moves it.
CW8. **Decided (client): a move the server answers `cloud_ended` waits, it is not refused.**
    Like outbox rows, uploads and file pushes of that team, the move goes when the team's cloud
    is on again (`local_core::cloud_wait`). Every other refusal settles the move, and its words
    stay on the repository until the next move.
CW9. **Decided (client): "Work on it in <team>" for a repository in the workspace.** The store
    leaves the workspace locally first, then joins the team's copy, unless a move is pending
    (then Leave's words refuse it). Nothing in the workspace is deleted on the server.
CW10. **Decided (client): join-all refuses at once what the cached teams already refuse.** A
    team whose cached cloud says `ended`, a team not in the cache (refused as not a member) and
    a repository of a real team are refused before anything is written; the server decides
    everything else. `rondun join --all` and `rondun move` do not share projects (that is
    `rondun files share`); the app may ask for it with `share_projects`.
CW11. **Decided (client): `rondun move <team>` takes this repository and its project's other
    repositories; `rondun join <team> --all` every repository on this machine that is at home
    here or in the person's own workspace.** Repositories of real teams are left out of the
    list. Any refusal makes the exit the refusal's; the others go on.
CW12. **Built (contract and desktop): the words around moving repositories.** `rules` has
    them now and the app takes them from there: `rules::moves::MOVE_TO_A_TEAM` ("Move to a
    team", the button on Projects and Settings, Repositories, and the title of the one list),
    `rules::moves::move_to_label(team)` ("Move to <team>", the list's button),
    `rules::moves::HISTORY_QUESTION` ("Teammates see", before `MoveHistory`'s two labels) and
    `rules::settings::NEW_REPOSITORIES_HEADING` ("New repositories", before `NewRepositories`'
    two labels). The four are in `contract/schema.json` (`templates`) for the web. "Cancel" and
    "Done" stay the app's own: `rules` has no generic button words, and the app uses "Cancel"
    on many other screens too.
CW13. **Built (desktop): a team whose cloud ended, and the first run's workspace.** The app
    says so on the team's repositories (`may_use_cloud`); in the one list and on "Work on it in
    <team>" that team can't be chosen, and the "Share with <team>" buttons of Settings,
    Repositories and of a project's Repositories leave it out. The first
    run's step that links a repository starts its Workspace choice from `new_repositories`:
    `cloud` and signed in picks the person's own workspace; `machine` or signed out picks
    "Local only". Until the person picks a workspace by hand, a change of `new_repositories`
    moves it too; after that their pick stays.
CW14. **Decided by the owner, 2026-12-17 (7 days stays): what a move "from now on" counts as past.** An open session with no event for 7
    days at the move counts as past and stays private to its person
    (`rules::moves::PAST_AFTER_QUIET`, `long_quiet`). Nothing is ever unstamped, so such a
    session stays private even if it wakes up later. Rows that reach the server late, through
    the old team's path, are stamped when they arrive closed
    (`rules::moves::stamped_on_late_arrival`), including ones made offline after the move.
CW15. **Decided (client): a join or a move into a team whose cloud ended is refused before it is
    kept, and says so.** The command does what the app's one list does (CW10): `rondun move
    <team>`, `rondun join <team> --all` and `rondun join <team>` from the own workspace refuse it
    at once and keep nothing, so nothing is sent later. The words are
    `rules::moves::NOT_MOVED_CLOUD_ENDED` ("The cloud trial ended for Acme. It was not moved; try
    again when the cloud is on."), through `move_check_here` and `may_join_here`;
    `people::CLOUD_ENDED_TEAM` ("Work is kept on this machine and sent when the cloud is on
    again") stays for what is kept and waits: outbox rows, and a move the server answers
    `cloud_ended` after it was kept (CW8). A join of a repository from this machine with
    `rondun join <team>`, and "Work on it in <team>", are kept and wait like other rows.
CW16. **Decided (client): `rondun join <team>` uses the team's copy; `rondun move` points to it.**
    In a repository whose kept team copy (`repositories.team_copy`, from a move refused because
    the team has it, or a new repository's card) is of that team, `rondun join <team>` takes the
    same store write as the app's "Work on it in <team>" (`Store::answer_team_copy`) and prints
    `rules::moves::using_team_copy_line`. `rondun move <team>` stays a move of the whole project
    and is refused again; after any refusal that carries the team's copy, the command prints
    `rules::moves::team_copy_command_line` ("To work on Acme's copy, run this in shop: rondun
    join Acme"). `rondun leave` and the app's Leave both go through `Store::leave`, which
    refuses while a move waits (`rules::repository::may_leave`).

## Freeing a project's space from the app (2026-12-17)

FS1. **Open: another machine keeps a purged file's contents.** "Delete permanently", "Delete
    old versions" and "Empty deleted files" from the app go to the team server, and the core
    that forwarded them then forgets the file's local history and blobs and ends a full stop
    (`MachineFacts::space_freed`, `local_routes::Freed`). Purging doesn't bump the project's
    change number, so the other machines of the team learn nothing: their local history keeps
    the purged versions until they are cleared there. Nothing can bring the file back to the
    server (a write of an unknown file is a new file), but the contents stay on those disks.
    A purge event in the feed, or a "purged" list the files pass reads, would carry it.
FS2. **Open: emptying forgets every deleted file this machine knows.** After "Empty deleted
    files" answers, the core forgets the local history of every synced deleted file of the
    project (`Store::forget_deleted`), including one deleted after the list was read, which the
    server kept (`seen_seq`). The server still has it, so it can still be restored from Deleted;
    only this machine's local versions of it are gone. The answer could list what it purged.
FS3. **Decided (client): the app's delete outcome is said by the core, not the server.** Files
    deleted from the app go from the folder through the core (`POST
    /v0/local/projects/{project}/files/delete`), and the sync sends each delete. The sentence
    says "They are sent to the team", not "deleted for the team", because the server hasn't
    answered yet; a delete the server refuses shows on the file like any refused write.
FS4. **Open: no Restore in the app's Deleted list.** The web app restores a deleted file from
    Deleted; the desktop app only deletes permanently there. The team route
    (`project_file_restore`) is open to the app, and the files pass would bring the file back
    to the folder; it was left out of this change.

## A repository's two ids: this machine's and the team's (2026-12-17)

A repository that joined a team has two ids: the one this machine made and the one the team
uses (`repositories.team_repository_id`). They differ for every repository joined since the
server makes its own id on a join, and for every second machine of a repository.

ID1. **Fixed (store, local-core): the app is spoken to by this machine's id.** The board the
    core answers from the team's copy named the repository by the team's id, so in the desktop
    a team repository's sessions fell out of its project's list and the sidebar's dots, showed
    the repository's name instead of the project's, lost their folder, and were marked
    "Cloud". `Store::board` now puts this machine's id in the copy it returns, and the core
    puts the team's id in a path before it asks the server (`LocalApi::server_repository`,
    `socket::server_path`), so a request works by either id. Not seen on a real Mac.
ID2. **Fixed (contract, local-core, desktop): the link to a repository on the web uses the
    team's id.** The links to a repository's cloud keys (`/t/<team>/r/<repository>/settings`),
    from its project and from Settings, carried this machine's id, so the web answered not
    found when the team knows the repository by another. The core's project view
    (`repository_details`) and its repositories list now carry `team_repository`, the team's
    id, beside this machine's, and the desktop's links use it. The link to a project
    (`/t/<team>/projects/<project>`) needs nothing: when a project joins, this machine takes
    the id the server answers with (`Store::project_joined`), so a team project's id is the
    team's. Still open, small: while a project is `joining`, its web link names a project the
    team may not have yet.

## Project files over 1 MiB, in a bucket (contract, 2026-12-17)

A file over `MAX_FILE_BYTES` (still 1 MiB, still the limit of content in the database) and up
to `TOP_FILE_BYTES` (5 GiB) is now sent to a bucket in an upload (`rules::project_upload`,
`api::project_media`). The contract has the shapes and the rules; the server and the core build
them.

BF1. **Open: a client from before big files meets a version in the bucket.** It reads the
    changes feed, sees a live file of 38 MiB, and asks `project_file` for its content, which is
    not in the database. The contract says `project_file` answers `wrong_state` for a version
    in the bucket ("read it with project_file_link"), so that client marks the file refused
    and goes on. The server may also leave bucket versions out of the feed for a client older
    than the version that reads them (`VERSION_HEADER`). Not decided.
BF2. **Open: the word `over_top` in a store made before it.** `HeldBack::OverTop` (over 5 GiB)
    is a new word: `too_large` keeps its meaning ("It is over 1 MiB", a core that sends nothing
    to the bucket). The store's `project_files.held` CHECK lists the words of the day it was
    made, so a store made before refuses `over_top` until it is rebuilt. Until then a core can
    hold such a file back as `too_large`, which is still true of it.
BF3. **Open: restoring an old version that is in the bucket.** `project_file_restore` and a
    conflict answer that keeps an old version make a new version from an old one's bytes. For a
    version in the bucket, the object is named after its write (`object_name`), so the new
    version needs a copy in the bucket (counted again) or a second name for the same object.
    Left to the server; whichever it picks, the new version's `stored` says `bucket`.
BF4. **Open: the sender's facts are trusted.** Width, height, duration and pages come from the
    machine or browser that sent the file (`ProjectFileUploadBegin.facts`,
    `ProjectFilePreviewsCommit.facts`). `rules::project_media::check_facts` bounds them; nothing
    checks them against the bytes. They are set once and never changed.
BF5. **Open: no limit per project in the bucket.** The bucket has a team limit only
    (`MAX_TEAM_BUCKET_BYTES`, 20 GiB). `MAX_PROJECT_BYTES` still counts only the database's
    bytes. Previews are not counted.
BF6. **Decided (contract): the core's new routes are listed apart.** `LOCAL_BIG_FILE_ROUTES`
    holds the seven socket routes of big files (get, free, cancel, put, transfers, settings)
    until the core serves them; `local-core`'s test that answers every `LOCAL_PROJECT_ROUTES`
    stays as it is. The two MCP tools (`sync_file_look`, `sync_file_get`) and the connector's
    (`sync_file_look`, `sync_file_link`) are in `TOOLS` and `REMOTE_TOOLS` at once: a server
    that doesn't serve them yet answers them as unknown tools.
BF7. **Open: a team server with no bucket.** Self-hosted or test servers may have none. The
    contract has no word for it; the upload, link and preview routes would answer
    `unavailable`, and the core would keep a file over 1 MiB held back as `too_large`.

22. **Who accepted an invitation, told to whoever holds its link.** A 409 from
    `invitation_accept` carries the invitation (`Current::Invitation`), and with it
    `accepted_by`, so the invitation page can say "Ana accepted this invitation already." Anyone
    signed in with the link sees that name; the page already shows the inviter's name to anyone
    with the link, signed in or not. `InvitationPreview` does not carry `accepted_by`. If the
    name should stay inside the team, the server leaves `accepted_by` out for a reader outside
    it and the words fall back to "This invitation was accepted already."
23. **How long a person's feed stream lives.** `api::me_feed::STREAM_MAX_MS` is 4 minutes, under
    the 5-minute request timeout of a default Cloud Run service, so the server, not the proxy,
    ends each stream. A longer stream needs a longer timeout on the service.
24. **The desktop app's feed comes through the core.** The core holds the person's
    `GET /v0/me/feed` open while a desktop app is connected to its socket, and says it to the
    app as `me_ready`, `me_team` and `me_down` (`api::socket::SocketMessage`): the core already
    holds the sign-in and the server's address, so the app keeps no token and a machine opens
    one stream, not one per window. The app's `Hello.client` is `desktop`, while the socket's
    docs said `app`; the core takes both. While the feed is down the People screen is read every
    10 seconds (`desktop_model::people::PEOPLE_POLL_MS`), while it is live every minute.
25. **Decided (contract): settled invitations leave the lists at once.** `members` lists only
    open invitations that have not run out (`rules::people::invitation_listed`,
    `WHERE rules::sql::invitation_listed()`); accepted, revoked and ran-out ones stay in the
    database and are listed to nobody, and a client drops a row once its `expires_at` passes.
    A 409 still carries the invitation as it is now. Invitations live 48 hours
    (`INVITATION_LIFETIME`), counted from when they are made or last sent again: "Send again"
    restarts the 48 hours (`people::invitation_expires_at`, in the resend's guarded `UPDATE`),
    and a ran-out one is never sent again (it is replaced by a new invitation). Open
    rows say when they run out (`people::invitation_runs_out_line`, UTC). The desktop People
    screen does this: each row says when it runs out by the server's clock, a row leaves as soon
    as it is not listed (on a read, at its `expires_at`, or from a 409's or an answer's
    invitation), and a 409's sentence is said once, above the list. Still to do: the server's
    list query, create, resend and email; the web People page.

## Big project files on this machine (files-core, 2026-12-18)

The core sends files over 1 MiB to the team's bucket and fetches them back
(`local-core/src/files/{bucket,upload,presence,previews,put,stored}.rs`), the socket serves
`LOCAL_BIG_FILE_ROUTES`, the agent tools see big files, and `rondun files` has `get`, `free`,
`put` and `setting`. What is not settled:

BF8. **Open: the local MCP server has no network.** `sync_file_look` of a picture that is not
    on this machine shows only a preview already in the cache (`<data>/files/previews`). The
    core fills it: each pass fetches the large preview of up to 8 such pictures whose previews
    are ready, while the cache holds under three quarters of its 256 MiB. Until then the look
    answers the facts line, no image, and says to look again or to Get the file. Asking the
    core through the socket for one preview at once would need a socket route the contract
    doesn't have.
BF9. **Open: one long transfer holds the core's pass.** An upload or a fetch runs inside a
    project's pass, and the core runs the passes of all projects one after the other, so a
    5 GiB file delays the other projects' passes until it is done or broken (the pass's time
    budget is checked between files, not inside one). The socket and the tools don't wait: they
    use their own connection to the store.
BF10. **Open: the contents of big files are not scanned for secrets.** A file over 1 MiB is held
    back by its name only (`push::hold_back_by_name`: a secret file's name, a name rondun never
    keeps); its bytes are never read into memory, so the secret scan of small files doesn't run
    on them.
BF11. **Open: no video length and no PDF pages.** The core sends a picture's width and height
    (read from its header). A video's length and a PDF's pages need a parser this repository
    doesn't have; they are left out, and `facts_line` leaves them out.
BF12. **Open: an edit that keeps a big file's size and time.** The core takes a big file in the
    folder to be what it read as long as its size and modification time are the same: it never
    reads 5 GiB again to make sure. A program that changes the bytes and puts the old time back
    is not seen until the size or the time changes. A machine that fetches the file checks its
    SHA-256, so such bytes are never taken as the team's.
BF13. **Open: a put cut short leaves its part file.** `rondun files put` and the socket's put copy
    a big file into `.<name>.<uuid>.rondun.part` beside its place. A copy cut by a crash leaves
    that file; the scan ignores it (`.part`), and nothing removes it.

## Big project files in the desktop app (desktop, 2026-12-18)

BD1. **Open: no file picker on Windows.** "Add a file…" opens the system's picker on macOS
    (NSOpenPanel) and Linux (zenity or kdialog). On Windows `desktop_native::pick_file` answers
    nothing, as `pick_folder` does there; a file dropped on the list is added on every system.
    *2026-12-19 (windows-launch):* out of date since ec16c00: `desktop_native::pick_file` is
    gone, and the app asks GPUI (`cx.prompt_for_paths`) on every system; GPUI's Windows build
    opens the common item dialog. It compiles for Windows; it wasn't opened (no window under
    Wine, WD1). Settled in code, to be tried on Windows.
BD2. **Open: adding a file whose name is taken.** The app puts a picked or dropped file at the
    top of the open project, by its name, without `seen`; if a file has that path, the core
    refuses and the sentence is shown. Replacing a file from the app, or choosing a folder of
    the project, is not offered yet.
BD3. **Decided: Free is shown on the row only when the core allows it.** A file's row shows the
    actions the core allows now; the file's own view shows Get, Free and Cancel each, with why
    not. Free asks nothing more: it deletes nothing for the team.
BD4. **Decided: one preview path for both sizes.** The row and the file's view both draw the one
    `preview_path` the core gives (small in the row, contained in the view); a preview that is
    missing or can't be read shows the file's icon in the row and a sentence in the view.

## Windows at launch, the command side (windows-launch, 2026-12-19)

Found while making the command build and pass its tests for `x86_64-pc-windows-gnu`, run under
Wine 9.0 with Git for Windows 2.47.1 (PortableGit) on its PATH. Wine is not Windows: every item
below still needs a run on Windows.

W1. **Settled: `\\?\` paths.** `std::fs::canonicalize` answers `\\?\C:\…` on Windows, which
    Git for Windows refuses ("Invalid argument") and no tool's folder equals.
    `platform::canonical_path` drops the prefix when the path can do without it, and the places
    where a real path meets git, a repository key or a given folder use it. Still open: a path
    longer than 240 characters gets `\\?\` from `platform::long_path` on purpose, and git
    would refuse that one too if it is ever passed to git.
W2. **Settled: read-only files of git.** `std::fs::remove_dir_all` fails on git's read-only
    object files where Windows' "ignore read-only" delete isn't there (Windows 10 before 1809, a
    FAT disk, Wine), so a checkpoint's scratch folder stayed and the next capture failed.
    `platform::remove_tree` clears the marks and tries again.
W3. **Settled: the private filter and Windows paths.** A tool call reading
    `C:\Users\ana\.codex\…` or naming `~\.claude/plans\…` passed the conversation's privacy
    filter (`checkpoint::transcript::is_private`), so another tool's files reached the next
    agent. Separators are read as `/` before matching.
W4. **Settled (later the same day): `continue` starts only a `.exe` on Windows.** Windows has no `sh` for the start
    script, so `rondun continue --with <tool>` starts `<tool>.exe` itself with the script's
    arguments and environment. A tool installed only as a `.cmd` file (npm's way, as Codex is)
    isn't found and the command says so: cmd.exe would read the prompt's `&`, `%` and `^`. The
    desktop app still runs the script with `sh` (desktop area). The cli tests that stand in for
    a tool with a `#!/bin/sh` file (`continue_runs_the_next_tool_directly_…`,
    `stopped_session_continues_in_place_…`) can't pass on Windows as written; they need a
    stand-in `.exe`.
    *Fixed:* `platform::program_file_names` gives, per folder of PATH, `<tool>.exe` first, then
    `.cmd` and `.bat` in `PATHEXT`'s order; `find_executable` uses it. std's `Command` starts a
    batch file through cmd.exe and escapes each argument for it, and refuses what it can't
    escape: a line break (`InvalidInput`, "batch file arguments are invalid"). The prompt's line
    breaks only separate paragraphs, so a batch file gets them as spaces; any other refusal
    says how to start the tool by hand and where the prompt is. Both tests now use a `.cmd`
    stand-in on Windows that hands its arguments to the same `sh` script under Git for Windows'
    `sh`, and a PATH joined by std. Under Wine 9.0 all ten `continue` tests pass, the `.cmd`
    launch included (the model, the effort and the takeover reach the tool). Not proven: Wine's
    cmd.exe drops `%`, `^` and `"` that std escapes for it (a probe passed `% d ^ e "q"` and got
    them lost), so std's escaping of those characters is only proven on Windows; the prompt
    has none of them today. The desktop app's side is WD3.
W5. **Settled (later the same day): line endings of a restored checkpoint.** Checkpoint git commands drop every `GIT_*`
    variable, so they read Git for Windows' system config, where `core.autocrlf=true` is the
    installer's default: a file restored on Windows gets CRLF, as a checkout on that machine
    would. The cli test `a_stopped_agent_is_continued_and_its_late_writes_are_refused` compares
    bytes and fails there (also on CI, whose `git config --global core.autocrlf false` is not
    read with the test's HOME). Whether a checkpoint should keep the working tree's bytes
    instead is the owner's call; storing CRLF in the blobs would show every line as changed to
    a teammate on macOS.
    *Fixed without changing the blobs:* the rule held is that a restored working tree has the
    bytes that were saved. The checkpoint commit's message lists, for each changed file, whether
    its saved bytes are its blob (`eol stored <path>`) or its blob with CRLF (`eol crlf <path>`)
    (`checkpoint::endings`). After `read-tree -u` in `into_worktree` and `into_folder`, each
    listed file gets those bytes, kept only where this machine's git reads them as the same blob
    (`git hash-object --stdin-paths`, with its filters). So the same machine gets the exact
    bytes and `git status` shows nothing new; a teammate whose git would read CRLF as other
    content keeps git's own checkout (LF on a Mac). Blobs stay as git stores them, and no config
    or file of the person's repository changes. Test: `restored_files_keep_their_saved_line_endings`
    (a repository with `core.autocrlf=true`, a new LF file and a CRLF edit; it fails without the
    fix with the LF file back as CRLF), and the cli test passes under Wine. Not covered: a file
    with mixed line endings, or one changed by a filter (Git LFS) or an encoding, comes back as
    the machine's checkout writes it; a change of line endings alone in an already saved file
    isn't a new checkpoint (`same_code` compares trees).
W6. **Open: install.ps1 checks only SHA256SUMS.** install.sh checks the release's signed
    `versions.json` with the update key; install.ps1 trusts the SHA256SUMS from the same server
    as the zip. Windows PowerShell 5.1 has no ed25519; the check would need its own code or a
    signed script (Authenticode).
W7. **Open: no Windows build in `scripts/release-local.sh`.** The beta's Mac release builds no
    Windows program. A cross build on the Mac would be `cargo xwin build --release --target
    x86_64-pc-windows-msvc -p cli` (`cargo install cargo-xwin`, `brew install llvm`,
    `rustup target add x86_64-pc-windows-msvc`), then a zip named
    `rondun-x86_64-pc-windows-msvc.zip`, the program as `rondun-x86_64-pc-windows-msvc.exe`,
    install.ps1 filled in, all in SHA256SUMS, and the target added to `versions-list
    --targets`. Not added: cargo-xwin downloads Microsoft's SDK, which this container's network
    refuses, so it was never tried. release.yml already builds and publishes both names, and
    release-programs.sh was run here on a sample zip.
    *Settled since:* `.github/workflows/windows-beta.yml` builds and tests both Windows targets on
    a branch `windows-beta-<version>`, and `scripts/release-local.sh` takes its files from
    `RONDUN_WINDOWS_DIR`. The order of a release is in docs/owner-steps.md, "Releases".
W8. **Not code, Wine only.** These fail under Wine and are expected to pass on Windows; each was
    looked at: file access lists (Wine makes them from Unix mode bits and doesn't keep what
    `SetNamedSecurityInfoW` sets), so `is_private` says false for the secrets file;
    `SystemTimeToTzSpecificLocalTimeEx` is missing (the offset now uses
    `GetTimeZoneInformationForYear`, which Wine has); a rename that only changes letter case
    does nothing; `CreateSymbolicLinkW` makes no link; no `tar.exe` (the bundle and updater
    tests); the Windows certificate store refuses extra roots (`E_INVALIDARG`, the net tests
    with `SSL_CERT_FILE`); a missing program fails with "invalid handle", not "not found"; and
    `/bin/sh` looks present, so the gate tests try a shell script.
    Also Wine only: desktop-model's `scan` test runs `cargo metadata`, which isn't in Wine; the
    app's screens tests list as ignored on Windows (GPUI has no off-screen renderer there, as
    D13 says for a system without one).

## Windows at launch, the desktop app (windows-launch, 2026-12-19)

WD1. **Open: the app was built for Windows but never started.** `rondun-desktop.exe` builds and
    links for `x86_64-pc-windows-gnu`. Under Wine 9.0 with an X display it gets past the window
    system and Direct3D set-up, then GPUI stops: "failed to resolve font 'Consolas' or any of the
    fallbacks". GPUI's DirectWrite code reads fonts through `IDWriteFontCollection1::GetFontSet`,
    which Wine 9.0 only stubs, so no font is ever found there, even with fonts installed. A
    newer Wine wasn't available here. So nothing of the window (screens, the file picker,
    input, the tray menu) was seen on Windows.
WD2. **Open: the app needs Windows 10 version 1903 or later.** The exe imports `u_strlen` from
    `icuuc.dll` (through GPUI's text code), a system DLL since Windows 10 1903. Older Windows
    won't start it ("icuuc.dll was not found"). Under Wine the tests ran with a one-function
    stand-in DLL in the Wine folder; nothing of it is in the repository. The site and the MSI
    should say "Windows 10 (1903) or later"; the MSI could check it (`VersionNT`, build number).
WD3. **Settled in code: the app's terminal commands on Windows.** The commands the app opens in
    a terminal are POSIX lines (`sh <start script>`, `~/.rondun/bin/rondun …`), and Windows ran
    them with `cmd.exe /k`, which can't. The terminal now runs `<git's sh.exe> -c '<line>; exec
    sh -i'` in Windows Terminal, else in a new console (`cmd /c start`), with the sh.exe found
    above git.exe on PATH; without it the app says so and shows the command. Under Wine a real
    start script for Codex, written by `checkpoint::launch::direct` in a folder with a space,
    started a stand-in through this path, which got the takeover, `--cd <folder>` and the
    prompt with `'`, `%`, `&`, `"` and line breaks unchanged. MinGit has no sh; the person then
    needs Git for Windows. Windows Terminal itself wasn't tried (Wine has none).
WD4. **Open: the MSI was never built.** WiX runs only on Windows: on Linux `wix build` (the .NET
    tool, 5.0.2) refuses every `Directory/@Name` as "not a relative path" after warning that
    it supports Windows only, and msitools' `wixl` reads only the WiX 3 schema. The source was
    checked by hand against the build: the file is `rondun-desktop.exe`, the program's name in
    the Start menu is rondun, the `UpgradeCode` is the placeholder that docs/owner-steps.md
    (Windows, 3) says to fix before the first release. The app's component now keeps its key
    path in HKCU and removes its folders (ICE38, ICE64). No workflow builds the app or the MSI
    (release.yml builds the command only). The MSI holds the app, not the command:
    install.ps1 still installs that.

**What a Windows machine must still prove before launch** (Windows 11 and Windows 10, a user
without administrator rights, Git for Windows with its installer's defaults, so
`core.autocrlf=true`):

1. CI's `windows` job passes as it is (platform, store, local-core, cli, update, release,
   checkpoint, settings-writer, desktop-native, desktop and their clippy).
2. W8's Wine-only failures pass: secrets file access lists, a rename that only changes letter
   case, symbolic links (or their tests' skip), `tar.exe` for the bundle and the updater, the
   certificate store with `SSL_CERT_FILE`, "not found" for a missing program.
3. `irm <release>/install.ps1 | iex` installs, installs again over a running copy, and Windows
   PowerShell 5.1 runs it (R7, owner-steps 7).
4. Each tool's hooks fire and reach the core: Claude Code, Codex (`commandWindows`), Grok Build,
   Antigravity (S6, R5), and the named pipe is refused to another user (D3).
5. `rondun continue --with codex` where Codex is npm's `codex.cmd`: it starts, the prompt
   arrives in one piece, and a prompt with `%` and `"` arrives unchanged (W4).
6. Save on one machine and continue on the same one: the restored files are byte-for-byte; on
   a Mac teammate's clone they come back with LF (W5).
7. For "the command and the desktop app" only: the MSI builds, installs without a password and
   uninstalls cleanly; the app starts on Windows 10 1903+ (WD1, WD2), shows its window and
   tray icon, the tray menu works, the core starts and the board fills, the file picker opens
   (BD1), Continue opens a terminal that starts the tool (WD3), start at login works after a
   sign-out (D7), and the time shown is local (D9).

## Known and left for after 0.2.20 (review of the core and the hooks, 2026-12-22)

Each was confirmed by reading the code. Only 10 is in part new in 0.2.20, for Antigravity: before,
its edit gave the warning at the next step.

1. **One conversation file that doesn't open stops the loop watch of every session.**
   `local-core`'s `loops::pass` goes over all sessions one after another, and `daemon` starts the
   next pass when the last one has ended. A pause that is under way isn't finished either, though
   it needs no file. The checkpoint it starts has no limit. To do: each session's scan as work of
   its own with a limit, as the projects' passes have.
2. **In a cloud sandbox, an event kept in the spool never reaches the board.** The sandbox queues
   for the team what the hook's own event gave (`hook.rs`, `p.queue`). An event that went to the
   spool (a busy store, a hook at its limit) is read back by a later hook into the sandbox's own
   store, and nobody queues it. The end of a turn or of a session can be missing. To do: the drain
   hands back what it applied, and the caller queues it.
3. **A new token paired with the old server's address.** The address is read before the token
   (`config`), so a person who signs in to another server between the two reads gives the core the
   old address with the new token. When that server answers 401, the core remembers the token as
   refused and takes the right pair for signed out, until another token or a restart. Very rare. To
   do: remember the refused address with the token.
4. **Stopping while the network is dead.** Since 0.2.20 the core's lock is let go 5 seconds after
   it is asked to stop, whatever is still under way. The old process may live some seconds longer,
   and what it was sending is sent again by the next core.
5. **A write that comes hours late.** The app is told after 30 seconds that a write waits, and the
   write goes on when its file opens, however late that is. The checks in the write itself hold then
   too (`seen`, the state it moves from), and none was found that is done twice. But a person who
   gave up on "Delete project" would see it happen. To do: a time after which work that hasn't
   written yet gives up.
6. **The app doesn't say when an old core doesn't stop.** `restart_core` in the desktop app takes
   "still running after 10 seconds" for a success. The old version then goes on, and nothing in the
   window says that the update isn't in use yet.
7. **A cloud sandbox with a personal machine's hook settings.** The hook files `connect --cloud`
   writes give a start and a prompt 30 seconds, and a sandbox's hook uses up to 17 of them for the
   project files and the team server. A personal machine's settings give 10 and 5. When a sandbox
   has those (someone ran `connect` in it), the tool can stop the hook after it printed a message:
   the message is lost and counts as given. Nothing in rondun tells people to do that. To do: the
   cloud's script says that it calls the hook, and without that the hook keeps to the short times.
   *Changed 2026-12-24:* the message is no longer lost: it waits, and a later event gives it
   ("Messages in a cloud session", 3). The hook is still stopped, so the rest stays to do.
8. **A join leaves the copy in the checkout behind.** The copy's folder is named after the
   project's (`mirror::workspace_project_dir`). When a project joins one with another folder, the
   hooks and the core go on with the new name, and a session that was told the old path goes on
   writing there.
   *Settled 2026-12-23:* a running session is told the new folder at its next event that shows
   text: in Claude Code the next prompt, the next edit, or the end of the next step with tools,
   whichever comes first. A session that only runs commands hears it at the end of a step
   (`Event::gives_lines`). What a subagent hears doesn't count as told to the session's agent. An
   agent that writes in the old folder is told so before each such edit (`Event::tells_of_paths`),
   a subagent too. What it writes there after a join is brought along
   (`files::joined::bring_late`), and the old copy goes away once it is empty. An old folder that
   had nothing in it is gone, and becomes a project of this machine again when something is written
   there (`files::left::come_again`).
9. **On Linux, a Secret Service that doesn't answer reads as "signed out".** `platform::secrets`
   chooses the place of the sign-in once, when the core starts. When the service isn't there yet
   (over ssh, before the desktop's keyring is up), it takes the file store, which has no sign-in,
   until the core starts again. To do: tell "no such service here" from "it didn't answer now",
   and choose again at the next read.
10. **An edit that went to the spool gives no warning.** `spool::put` takes the files out of an
    edit's event, so what another session holds is never compared with it. The claim isn't lost,
    the warning is. To do: keep the files, and put the warning in `pending_warning` when the event
    is read back soon enough.
11. **Claude Code before 2.1.323: a subagent that compacts takes the session's message.** Its start
    after the compaction has no `agent_id` there, so it can't be told from the session's own. Later
    versions send it. To do: a start with the source `compact` and no `agent_id` gives nothing, and
    the message waits for the next prompt.
12. **A one-time warning can be used up unseen.** A start or a prompt that the store has applied has
    cleared the warning. When the hook then comes to its limit and gives the quiet answer, nobody
    sees it. To do: clear it when the answer is printed, as the messages are.
13. **A message can be given twice.** It is marked as given after it was printed, because the other
    order could lose it. When the store stays busy until the hook's limit, or the hook is ended in
    between, the next hook gives it again. To do: the message's id in the text, so an agent sees
    that it is the same one.
14. **A session doesn't hear in one repository what was sent to it in another.** A session belongs
    to the repository it was seen in, so one conversation that works in two has two sessions. A
    message to its session in the first waits there while the agent works in the second. To do:
    give a conversation the messages of all its sessions.
15. **A Codex session hears its messages only at a prompt.** After a tool a message is given only
    where the hook can prove that it runs in the session's own agent
    (`rules::message::given_at`), and for Codex it never says so. A `transcript_path` that names
    the session's own thread would be that proof. To do: record a tool's event inside a review,
    which leaves `agent_id` out, and then take that path for it. A session with no file
    (`--ephemeral`) stays as it is.
16. **A prompt no person typed is kept with the person's.** The prompt of a Codex review, or of an
    agent that another one started, and Claude Code's `<task-notification>` arrive in the event for
    prompts. They are kept among the session's prompts and can become its title. To do: tell them
    apart by what the tools send (`checkpoint::transcript` has a list for Claude Code), and keep
    them out of both.
17. **An extra conflict copy after a stop in the middle of a pass.** The pass between a project's
    folder and its copy in a checkout writes down what both sides have once, at its end
    (`mirror::sync_two_way`). When the program is ended after it copied a file and before that, and
    the file is edited on one side before the next pass, the next pass sees two different files and
    keeps both. Nothing is lost. Writing the list after each file would write it as often as there
    are files. To do: a small journal of what this pass copied.

## One repository, one project (2026-12-23)

A repository's first hook used to make a project on this machine without asking the team. When the
team had the repository in a project already, there were two folders, and the agents of one
repository read different files. The link between a repository and its project now has one home
(`store::project_links`), and `rules::project` decides its moves.

What it does:

- While nobody knows which project a new repository is in, its link reads `looked_up`
  (`rules::project::project_link`), at most `FOLDER_LOOKED_UP` (1 minute). No folder is made or
  named then. What a tool saves meanwhile goes along to the right project.
- A project rondun made gives way to the team's. An empty one goes away, or becomes the team's in
  the same folder. One with files keeps them: the repository moves, the files are sent to nobody,
  and `rondun files status` and the app say where they are and how to share them.
- A project a person chose stays, and the person is told.
- The name of a folder that went away is given to no other project, because an agent that was told
  it may still write there.
- A project of the team stays here as long as the team lists it, in the folder it has, with a
  repository on this machine or without. Before, it left with its last repository and came back
  under another name.
- Where a repository is now is read from its link, whenever something is told about a project it
  left. So what was told stays right however often it moves.
- A project the team has again, after this machine kept it as its own, is the team's again
  (`ProjectHomeMove::BackInTeam`). What was saved in between waits for the person's yes
  (`HeldBack::NotShared`): `rondun files status` and the app say so.
- A repository leaves its team, by `rondun leave`, "Keep local only" in the app, or because the
  team took the person out. Its project stays the team's, in its folder, and asks first from then
  on (`rules::project::Sending::AsksFirst`, the store's `projects.sending`): what is saved, changed,
  renamed or deleted in it here waits for the person's yes, whatever is in it, `personal/` too. The
  team's changes still come. `rondun leave`, `rondun files status` and the app say so. The yes
  (`rondun files share`, or the button) sends what waits, and what is saved later goes by itself
  again. So does what is saved after the repository is back in the team; what waited until then
  waits on.
- What waits is the content, not the name (`waiting_contents` in the store). A file that waits can
  be renamed, copied, moved to another folder of the project, put back after it was away, or copied
  over a file the team has: it waits as before, and is told with the same command. A file that waits
  and is changed goes on waiting, and then the new content does too. So does what rondun itself
  puts under another name (`Store::wait_along`): the second text of a file that was changed in two
  places at once, what an agent still wrote into an old place, or the new file a session's plan goes
  on in. The yes is for all of it.
- The core looks at the folder every few seconds. A file that waits can change twice between two
  looks, or still be written at one. So what it holds waits from the look that sees it, also while
  it is still being written. And at a look that finds such a file changed or gone, each other file
  that is new or changed is compared with its text (`files::waits`): when at least half of the words
  of one are in the other, it is the same text, and waits.
- A repository that gets a remote has a second key in the store. It is taken for the same one when
  its `.git` folder says so (`files::identity`), never by its name.

Left open, each with what the code does:

1. **History stays under the old key.** The sessions and items from before a repository had a
   remote stay with its old row. Only the project is shared.
2. **An empty project of this machine whose repository has none in the team.** It stays on this
   machine until a person shares it, as before.
3. **The two keys of one repository in two teams.** Their projects stay two.
4. **A plain folder that becomes a git repository.** It counts as a new repository.
5. **The team's project was deleted before the share.** Files that were left out of it are shared
   to that project, so the share is refused and says why. To do: offer a new project.
6. **A repository the team has that isn't joined on this machine.** Nothing of it goes to the team
   before the person says so (`rondun join`, or yes to the app's question). Until then it has a
   project of this machine, and when the team's project is here with the same name, that folder's
   name ends in `-2`. After the join the two are one. To do in the next release: `rondun
   status`, the board and the agent's line say that the team has the repository, and that `rondun
   join` brings the two together.
7. **A repository without an address that is made anew in the same folder.** While it never had an
   address, its key is the folder, so the new one is taken for the old one, with its history and
   its project on this machine. Nothing is sent to anybody by that. As in 0.2.19. When the first
   one had an address, the second is told apart by its git data (`files::identity`), and gets a
   project of its own. Its old sessions and items stay in the list of that folder then.
8. **What was in `.rondun/files/` of a checkout that is made anew.** Deleting the checkout deletes
   the copies in it, and the project's own folder keeps the files. A copy that a person carries
   into the new checkout by hand isn't in any project: `rondun files status` names it.
9. **A folder that holds another repository today, with an address of its own.** The list of the
   first one's checkouts still names the folder, so the first one's files go on being copied into
   `.rondun/files/` there, beside the second one's. The two projects stay apart, no agent of the
   second is told the first's folder, and git ignores both. To do: before a pass copies into a
   checkout, look whose repository is in it, and take the folder off the list when it is another.
10. **A project that a repository here had left, and that the team takes off its list and lists
    again.** With nothing in it, it goes from this machine in between, and comes back under another
    folder name, because an agent may still write in the old one. A project that still has a
    repository here, or files, keeps its folder and its name.
11. **Files that differ only in the case of their names** (`Plan.md`, `plan.md`) are held back for
    that reason (`bad_name`), also in a project that is the team's again. The person renames one,
    and then it waits for the yes as the others do.
12. **A changed copy of a file that waits is sent without a yes** when it had its change already at
    the first look that saw it, and the file itself neither changed nor went between that look and
    the one before, or the two have little text in common. To do, if it matters: ask before anything
    new is sent from a project in which something waits.
13. **A file that waits is moved into the folder of another project.** It is that project's file
    then, and goes where its files go: a person or an agent put it there.
14. **A big file that was never read is known by its size** (`waiting_contents`). Another one of
    exactly the same size waits too, until the yes. While a project is only on this machine, files
    over 1 MiB aren't read.
15. **What the team has already needs no yes.** A file of the project that the team can see has the
    same content as one that waits: a further copy of it is sent. When a file that waits is copied
    over a file of the team by mistake, that one waits, until it is put back as it was. Then it is
    the team's again. A file that the team never had goes on waiting, whatever is saved in it.
16. **An empty file.** Every new file is empty for a moment, so an empty content never makes another
    file wait. A file that was empty when the others began to wait does wait, under its own name.
    Renamed before the yes, it is a new empty file, and is sent.
17. **Who says the yes.** Who runs a command is decided in one place (`Store::run_by`): a person, an
    agent, or nobody can say. Only a person's command decides something. It is an agent's as long as
    a coding tool runs above it, also when the tool's session is over, was taken over, or was
    stopped by its person. Nobody can say when whoever started it has ended (`platform::above`): an
    agent sends it to the background, and its shell ends.
    - Taken for a person's though an agent may have started it: every command with no coding tool
      above it on Windows, because the system doesn't say there that the starter ended; one in a
      container whose first process is a shell; one in a terminal of its own that an agent opened;
      and one of a program that made itself independent and goes on without the agent.
    - Refused though it is the person's: one that runs below a coding tool; one whose starter ended;
      and one that a job of the system starts (launchd, a systemd unit) with nothing but shells
      between. The person runs it in a terminal instead.
18. **An old copy is saved twice while rondun deletes it.** rondun deletes a copy in a project's old
    place when its content is kept elsewhere, and reads it once more after it moved it away
    (`files::known`). When one program saved it between the two reads, and another made a new file
    of that name before it was moved back, the first text gets a name beside. If the file waits for
    a yes, that text doesn't. All of it has to happen within a few file operations.
19. **A project with two repositories, and one of them leaves the team.** The files are the other
    one's too, so they go on to the team, and `rondun leave` and the app name the one that keeps
    them there. When the last one leaves, the project asks first.
20. **A write that was on its way when the repository left** is finished: the team may have it
    already. What was saved before that and wasn't on its way yet waits.
21. **What counts is when rondun sees a change.** What is saved while the core is off, between
    `rondun leave` and a new `rondun join`, is seen after the join and is sent.
22. **A project whose repository left its team before 0.2.20** goes on as in 0.2.19: when its files
    were shared, what is saved in it goes to the team. The store kept no trace of the leaving, and
    one that a person shared without its repository looks the same. `rondun leave` in a repository
    that is on this machine only says that it isn't shared, and changes nothing. To stop such a
    project: join the team again and leave.
23. **A repository that goes from the person's own workspace into a team that has it already** ("Work
    on it in Acme"). Its old project stays in the workspace, which nobody else sees, and goes on
    sending there. From one team into another, the old project asks first.
24. **Two machines make a file with one path before either has the other's.** The team has one file
    at a path, and both machines have that one from then on, by the team's id: the second one's
    text is a conflict copy. Before 0.2.21, the second machine kept an id of its own for the file.
    It got nothing more of what others saved in it, read as up to date, and each save there became
    one more copy. A store with such a file reads the files of the team's projects once more (its
    version 36). Then the file is the team's: it has the newest text, or goes when the team deleted
    it. The team can have deleted several files at one path, so the machine first asks whether the
    team has a file of the id that it knows. What was edited there and not sent yet becomes a copy
    of the team's file, or a file of the team again when there is none.
    When the team had deleted the file and somebody saved it there before the update, the team made
    a new file of that save, with the machine's id, whose versions count from 1 again. The machine
    then knows more versions than the team has. It asks for the file's versions, and has the
    team's text when they say that the file was made anew. When the new file was over 1 MiB from its
    first version on, the text here is a copy beside it. Where nothing of the file is on the machine,
    there is nothing to lose, and it has the team's text whatever the versions say.
    **Open:** when they don't say so, the file here stays as it is until the team has more versions
    of it. The team's server may have been put back to an earlier copy, and the text here be the
    only one. That holds for a conflict copy that a person kept as a file of its own too: its first
    version also says that it was written on a later one, and its path tells the two apart
    (`rules::project_file::is_conflict_path`). And an edit made there after the update, before the
    first pass, is a copy as above, but for one case: when the new file has just as many versions as
    the machine knows of the old one, the edit is the new file's next version, as a delete there is.
    The text before it is in the file's history.
    **Open:** a deleted file can stay in one folder and read as up to date there. That takes a row
    that the old version mixed up: it has the id of a file that the team deleted, and the versions
    and the text of a later file at the same path, which the team deleted too before the update.
    Nothing here says that the text is of the later file, so the machine takes it for one that only
    it has, and keeps it. Tried with 60 orders of saves and deletes before the update: it is so in
    12, all of them with the later file deleted before the update (in 45 of 60 on 0.2.20). A repair
    would have to guess from the text, and could take away the only copy of one. A person who sees
    such a file removes it.
25. **The team deleted a file and made another at its path.** A machine that hears of both at once
    removes the first and has the second a pass later. Before 0.2.21, it never got the second.
    **Open:** when the first was edited there and that edit is held back (it waits for a yes, say),
    the second comes with the yes, or when somebody changes it next.
26. **The team goes on while a conflict waits to be put in place** (the team's text didn't arrive, or
    a program on Windows has the file open). The conflict ends with the newest that the team has at
    the path by then, or with nothing there when the team deleted it. Before 0.2.21, it ended with
    the text of the first answer and read as up to date. When the team has the file no more
    (somebody deleted it for good), no text can come: the machine asks whether the file is there,
    and the conflict ends as with a deleted one. Up to 0.2.21 the project said "1 left" for ever.
27. **A person is out of the team for longer than it keeps their personal files**, and is invited
    again. The team then lists those files as gone, though nobody deleted them. What is on a machine
    of that person can be the only copy, so it stays there. What is saved in such a file next goes to
    the team as a new file. That is also so for a text that the team took just before, when its
    answer never came: up to 0.2.21 the whole project could stop there, or the text leave the folder.
    A text that never came to a machine before the team cleared it is not waited for: no list says
    that it is gone, so the machine asks the team when the text isn't found.
    **Open:** until the next save the file reads as up to date, although the team has
    no text of it. And when the person has two machines and saves the file on one, the other one
    keeps its text, and gets the new one only when that has more versions than the old one had there.
    This was so before 0.2.21. The store doesn't keep that a file was cleared. To do: keep it, say
    it, and let the new file take the place.
28. **Somebody saves a file where the team has a big one that isn't here.** One that is still coming,
    or that doesn't come by itself for its size, was never seen on this machine, so the save is a copy
    beside it, as with a small file that has not arrived yet (`Store::record_found`). Up to 0.2.21 it
    was the next version of the big file, whose text was then in nobody's folder. A person who had the
    file and gave its space back, and a tool that names the version it replaces, still write over it.
29. **A file held back for a secret, and a deleted one of the team at its path.** The held one keeps its
    name. It makes room only for a live file of the team. Up to 0.2.21 it could move to a conflict
    copy's name.

## A message to a session that is over (2026-12-24)

A notice to a session that another one had replaced was heard by nobody, and its sender read
"Sent". Now a message to a session goes to the one that goes on with its work, once, and says for
whom it was. Where nobody heard it, the sender is told so, and told again when it was heard after
all. What becomes of a message is decided in one place, `rules::message::fate`, from who gets it
(`rules::message::way`), and `Fate::known` says which word a reader sees.

| How the session came to its end | Who hears it | What the sender is told |
|---|---|---|
| Continued here, on another machine, or taken over by a teammate | the new session, or the one after it | that it goes there, once the team server has it |
| It ran here, and the same conversation is opened again | the conversation's new session | that it goes there |
| Ended, and a person linked it to another session of this machine | that one, or the one after it on this machine | that it goes there, when a session of this machine writes to it after that |
| It ran here, and is over for 15 minutes | nobody so far | that a notice didn't arrive, or that a question has no answer |
| It ran on another machine, and is over | the conversation's new session, if it is opened again | when it is sent: that the session is over and may still hear it. After 15 minutes: that it wasn't heard yet |
| Taken over, and which session did it isn't known here | nobody, by what is known | that it didn't arrive, and to write to the item |
| Gone quiet | itself, if it comes back | after a day, that a notice didn't arrive; a question is overdue |
| Its context was compacted | itself: the session stays the same | nothing |

A new message to a replaced session is sent to the new one at once, and the answer of
`sync_message` says so. One to a session of this machine that is over with nobody after it is
refused. One to a session of another machine that is over is taken: see the next paragraph.

**No machine knows the whole way.** That a conversation was closed and opened again is known only
to the machine it runs on: the team server lists two sessions, and nothing says that they are one
conversation. So a machine sends a message to the last session it knows on the way, also when that
one is over, and that one's machine sees to it from there. It never says of a session of another
machine that no other goes on with its work.

**Given up is no end.** After its sender was told that nobody heard it, a message is followed for 30
days more. When its conversation is opened again, or another session takes the work over, it goes
there and the sender is told so. When it was heard, the sender is told that too, once. A machine
hears of it by the feed, which has an event for each message that was shown, and reads only that
one.

**Heard once.** The work may go on more than once: continued twice, opened again, taken over and
taken back. Each session on the way is asked about before the next one is given the message
(`store::sent::heard`): this machine's own by what its hooks gave, another one by the team server.
A message has one id for each session it is passed on to (`rules::message::passed_on_id`), so two
machines that pass it on send one message, and the second one's refusal is no news for anybody.
When a later session heard it, each machine on the way says to the team server that it counts as
shown to its own (`store::deliveries::heard_later`). So "Shown" means: shown to the session it was
sent to, or to one that went on with its work, and every board comes to say the same.

An open question isn't done when it was heard: it goes to every other conversation that goes on with
the work, but not again to one that was given it and was closed and opened since.

**Who passes it on.** When both sessions are of one machine, that machine gives it to the new one.
Otherwise the sender's machine passes it on, and so does the machine of each session on the way: a
sender in the web app, the connector or 0.2.19 follows nothing. The machine of a session that is
over needs no open session for it. It passes a notice on first: until it knows of the takeover, its
hooks may still give the notice to the old session, and nobody else knows that. The others wait ten
seconds (`rules::message::OWN_MACHINE_FIRST`), ask the team server whether it was shown, and do it
when that machine is off. A sender whose notice was heard by then is told nothing.

**A link** is the third thing that says where the work went, after a takeover and after the same
conversation opened again (`store::sent::Lines::line`). It counts only for a session that is over:
one that is paused, at its limit or quiet comes back and hears its own messages. The person can take
a link back, so it is asked each time and never written down as a successor: when a message is sent,
in each round, and once more when a hook takes what waits (`store::deliveries`). The team may know
the link (LK5), and passes no message on by it. The linked session is given the message here, and
nothing is sent to it. The team reads
that the session it was sent to was shown it. When the work of the linked session goes on on another
machine, the message isn't sent after it, and its sender is told that it didn't arrive. A link that
the person makes later leads on what was given up before it. It leads only to a session of the same
repository, and never to another machine ("Links between sessions and one project for a repository,
together", 7).

**Its sender is told, also later.** What it is to be told waits in the message's row until a hook
gives it, not in the session's one line, where the next thing to say replaced it. When the sender
is over by then, the session that goes on with its work is told, here or on another machine.
"Not arrived" (`not_arrived`) becomes "told" once that was given.

**Answers.** An answer goes to whoever goes on with the work of the one who asked, once, with the
question, also when the question had been given up before. When that is on another machine, it is
sent there as a notice.

What this version needs of the team server, which mustn't change while these machines run:

- A notice can't be taken back, and the refusal carries the notice as it is now. A closed question
  too. That is how a machine reads one message. It never asks this about a question that may be
  open, because that would take it back.
- It takes a notice to a session that is over, lists it on the board of that one's person, and takes
  a report that it was shown from the machine of that session, also when it is over. The first
  report of a message makes a feed event with its id.
- The board lists every open question, up to `rules::message::QUESTIONS_LISTED` (500). With so many
  or more, a question that isn't listed isn't taken for closed: its sender hears of the answer only
  when its own session is there.

Left open, each with what the code does:

1. **The team server says "Sent" for every notice until it was shown.** So do the web app and the
   connector. On a machine, `rondun board --json` says what became of it, and the agent that sent
   it is told after its next hook. `sync_board` lists only the notices for its own session, and the
   command's text and the desktop app list no messages. To do: the server uses `fate` too, and
   passes a message on itself, in one write.
2. **There is no route that only reads a message.** See above how a machine reads one. To do: a
   route for it. Then the server may let a notice be taken back.
3. **No machine of this version is there.** A message from the web app, the connector or 0.2.19 is
   passed on by the machine of the old session or of the new one. When both are off or older, it
   waits. When the conversation was opened again on a machine with 0.2.19, a message to its earlier
   session is heard by nobody. A cloud session hears only what the server lists for it. A machine
   that sees a takeover but not whether anybody passed the message on says "Sent" or "Waiting for an
   answer": of a question it may go on saying that, also after it was passed on, because the server
   doesn't list there the notice that did it.
   And a notice by name to a session that is over, from the web app or the connector, is heard by
   nobody when 50 newer notices come before its conversation is opened again: the board lists the 50
   newest. To do: the machine keeps it for the old session as soon as it is on the board.
4. **A sender that no machine follows isn't told.** In the web app and the connector nobody reads
   that a message didn't arrive. To do: the server's word, by `fate`.
5. **Takeovers from before this version, or older than the team's feed.** Which session took over
   isn't known. The sender is told to write to the item.
6. **A machine that follows a message is off.** It passes the message on, or tells the sender,
   when it runs again. A message that was given up, and what a sender is to be told, is forgotten
   after 30 days.
7. **Heard twice, when the old machine doesn't reach the team server.** The old session's agent hears
   a notice, and its machine can't say so. Ten seconds after another machine took the work over, the
   notice is passed on and the new session hears it too. It is the same when that machine takes
   longer than that to learn of the takeover, or runs 0.2.19, which gives the old session what it had
   fetched. A hook that gave a message has its core report it at once, so nothing else opens this.
   It can't be closed from the machines: only the server sees both. To do: the server passes the
   message on in the write that knows whether it was shown, and lists it for one session only.
8. **The server doesn't know that two sessions are one conversation.** To do: the link in the API,
   so every machine, the web app and the server follow the same way.
9. **A sender on another machine, and a link.** It follows no link of another one's session. When
   the linked session hears the message later than 15 minutes after the other one's end, the sender
   has read by then that it wasn't heard yet, and reads after that that it was, but not by whom.
10. **A session of another machine on the way to a linked one.** This machine can't say for that one
    that it was shown, so it doesn't lead a message past it and over the link. The sender on this
    machine is told that it didn't arrive, and one from the web app is heard by nobody. A question
    that was passed on and heard here isn't given to the linked session too. A message to the
    session that has the link, also one that another machine passes on to it, follows the link.
11. **Settled: a hook that is stopped, and work that goes on within ten seconds.** While a hook has
    a message to print, nobody knows whether its agent gets it (`rules::message::Hearing`). Until
    the hook notes that it printed it, or its time is over (`rules::message::GIVING_FOR`), a notice
    or an answer goes to nobody else, an open question to no other session of that conversation, and
    nobody is told that it was heard. After that each round sees to it, also when nothing else
    happens in the team (`store::deliveries::times_ran_out`). So whoever goes on with the work hears
    the message some seconds later, once. What a hook printed counts for its own conversation, also
    when it notes that after the session's end. When the answer to a question took the question's
    place by then, because the computer slept between the print and the note, the note says nothing
    of the answer: it still waits. **Open:** a hook that printed a message and can't
    note it, because the store is busy until its deadline, counts as stopped, and the message is
    heard twice. That is better than lost. **Also open:** a hook in a fence says only the ids of
    what it printed, so there such a late note still takes the answer for heard. To do: it says for
    which session each message was, too (`api::local::FenceMessagesPrinted`).
12. **Settled: an open question that comes back with the work is heard once.** A conversation hears a
    question, another one takes the work over, and the first takes it back and is closed and opened
    again before its next prompt. The notice that passes the question on is now compared with what
    the conversation was given before, and with what a hook is giving it now
    (`store::sent::heard_by_conversation`). It then counts as shown.
13. **Settled: an answer from somebody else to a question that the next session was asked itself.** A
    session asks another one and is over, and that other one goes on with its work. When a third one
    answers the question, the one that goes on hears the answer, once, or the one who asked does when
    it is opened again first. The answer has the id of the question, so a delivery counts as the
    answer's only when it is for the session that asked (`store::deliveries::answer_there`). The
    question gives its place to the answer, but not while a hook is giving it or before the team
    server knows that it was shown. **Open:** a session that sends a question to itself. When it is
    over, whoever goes on with its work doesn't hear somebody else's answer: both are for the
    session that asked.
14. **Settled: the sender goes on with the work itself.** It took the work over from the session it
    wrote to, or a person linked the two. It isn't given its own words, also not when it was closed
    and opened again since, or when another machine passes them on (`store::sent::Own`). Nobody else
    heard the message, so it doesn't count as heard: it is still followed. The answer to a question
    comes to the one who asked, or to whoever goes on after it. A notice goes to the session it was
    sent to when that one works again, or to the next one that goes on with the work. After a day it
    counts as not arrived, and its sender isn't told: it knows.

## Links between sessions (2026-12-24)

A person stops in one tool and goes on in another one that rondun didn't start. They can say so:
a link from the first session to the second. The states, the reasons and the words are
`rules::session_link`; the store keeps them in `session_links`, and in `team_links` when one of
the two sessions is on another machine. In a team the server keeps them too, and the boards list
them.

LK1. **Decided: a link is not a takeover.** It writes no takeover, claim, item or stop move, and
    starts or stops nothing. The first session keeps its own state, and while the link is current
    (`rules::session_link::is_current`) the app shows it as continued. The link is history once
    the first session works again or rondun continues it. When the first session is over, the
    linked one hears what is for it ("A message to a session that is over").
LK2. **Decided: rondun asks, only the person links.** A question needs something a hook saw in
    another attended session of the same project after the stop: it wrote the same plan (or
    read it and then edited files), claimed the same item, or is the one the work came from. The
    same folder or a near time alone asks nothing. It asks only when work stopped in the middle:
    a limit, an error, a pause, or silence during a turn. A session whose turn had ended, or
    that was opened again only to read it, is linked by hand. So is one on another machine:
    rondun asks only about what the hooks of this machine saw.
LK3. **Open: the two windows.** `SUGGEST_WITHIN` (24 hours after the stop) and `SUGGEST_UNTIL`
    (7 days) are guesses. No real use has been measured yet.
LK4. **Decided: a switch for the questions.** A machine setting
    (`rules::settings::LinkQuestions`), on by default. Off, rondun asks nothing; linking by hand
    stays, and the picker still says what it saw.
LK5. **Decided: a team sees the links.** Only the person of both sessions makes a link or takes it
    back. A reader sees one when they see both sessions, so a link with a private session stays
    its person's own. What the person said last stands, by the time they said it, also when a
    machine was offline. An older server gets no links, and they wait until it knows them. A
    board lists a link for `LISTED_FOR` (30 days) after it was said, or while its first session is
    open. **Open:** a machine that was offline for longer than that never learns that a link it
    made was taken back on another one, unless the board lists a later link of the same stop.
LK6. **Decided: a link is between conversations.** A conversation closed and opened again has a
    new session row; the link, its question and its place in Plans are on the newest one. One
    that rondun continued elsewhere is the end of its own: opened again, it starts anew. Two
    repositories can be linked; rondun asks only when they are in one project. A conversation used
    in two repositories still has a session in each, and those two can't be linked with each other.
LK7. **Decided: an earlier stop can be linked.** When a prompt comes to a session that had stopped
    in the middle, or was opened again, the store keeps which other sessions worked meanwhile
    (`earlier_stops`, at most 20 for a stop). The picker lists them as "Continued in, before you
    came back". Such a link is history from the start. It moves no plan and hides no stop. A
    pause between two turns that ended normally is not kept, and stops from before this version
    aren't either. Neither are the runs of an unattended script, or a conversation that was only
    opened. A conversation whose only work is one event without a prompt's text or an edited file
    counts as only opened until it works again.
LK8. **Open: edit warnings.** Files the first session edited still warn others while it counts
    as open, linked or not. The link says nothing about who may edit.
LK9. **Open: a stop the app forgets.** A session stopped at a limit reads as quiet once its lease
    is over, 15 minutes later, so its card, its reset line and the "limit has reset" notice go.
    This was so before links. A question about it still shows on its quiet row.
LK10. **Open: `StopState::Continued` in the app.** The app looks for it in the list of stops to
    see that a hand over arrived, but the core lists only open stops, so that branch never
    matches; the board's own word does the work.
LK11. **Not proven: what each tool really sends.** The tests replay the recorded hook samples of
    four tools, and input written by hand in the shape OpenCode's plugin sends, in every order.
    They are not real sessions. Still to see on a real machine: a real usage limit in
    each tool followed by work in another; Claude Code's desktop app, which may send no attended
    session and then is never asked about; subagents and failed edits in Codex and Grok Build.
    OpenCode sends no text of a prompt and no title, so a prompt that names the plan can't lead
    to a question there. A plan it writes, or opens through rondun before it edits files, the
    same item, or going back to it can.
LK12. **Decided: the plan goes with the link.** The second session shows the plan that came with
    the link, even after it opens or writes another one, until the person takes the link back.
    When the first session worked on two or more plans, the picker lets the person choose which
    one goes along. For an earlier stop these are the plans it had by then, and with none no plan
    goes along. **Open:** to a session on another machine no plan goes in Plans; only the
    server's history of the plan has it. A plan that was moved to another project after the person
    came back isn't offered for the earlier stop: its file there starts with the move.
LK13. **Decided: no approval asked after a link.** A plan that waits for approval has a card in the
    session that has it now, also after rondun handed it over. After a link it has none: the
    person already went on with it in another tool. Plans still says "Not approved". The session
    that made the plan asks again when the work comes back to it.
LK14. **Decided: the weekly count.** `LedgerWeek.links` counts the links the person made on this
    machine that week and didn't take back, from the rows when it is read. **Open:** no screen of
    the desktop app shows this machine's weekly counts, so the number shows only in a team's weekly
    report on the web. A machine that joined the pilot before this version sends it too, and the
    text its person read then didn't have it. A link taken back and made again on another machine
    may count on both.
    A server from before links refuses the whole week that names their number, so it gets the week
    without: a repository's when its board lists no links, the pilot's when it refused the one with
    them. The number follows with the first board that has links, and the pilot's with the next
    number that changes. A week that was refused goes once more a day later
    (`rules::ledger::REFUSED_WEEK_AGAIN`).
LK15. **Open: one bad event in the spool stops every later hook.** `Store::drain_spool` leaves the
    file and gives up on an error other than a refused or busy one, and each hook reads the spool
    before its own event. The one such error known, from the earlier stops, was fixed before any
    release. Another would stop the hooks of that machine again, and they fail without a word.
LK16. **Open: a link with a session that a join left behind.** The team never hears of such a
    session, so the link shows only on the machine that made it, and the app doesn't say so. When
    the team had the link before, it was taken back, and it is made again after the join, the
    person's other machines go on without it. To do: say in the app that such a link is only on
    this computer, or don't offer those sessions.
LK17. **Open: a machine whose clock is wrong.** The times of another machine's sessions are that
    machine's own (`store::team_links`). With a clock ten minutes off, the picker offers work that
    stopped less than ten minutes before the other went on in the wrong direction. A link that is
    made ends the same everywhere. To do: correct the times by the difference between that machine's
    clock and the server's.
LK18. **Open: the server learns links while rondun runs, or forgets them.** A link that waits goes
    with the next change in its repository, or when rondun starts again. When a server from before
    links takes the place of one that has them, a link that is taken back in that time is refused
    for good, and it stands again with the next board of the newer server. To do: keep such a
    request waiting without holding up the rows behind it.

## Links between sessions and one project for a repository, together (2026-12-24)

Links, one project for a repository, what waits for a person's yes and what becomes of a message were
made on several branches. What was decided where they meet:

1. **Decided: the store's numbers 28 and 29 belong to the links.** Several branches had given them
   to their own tables, and no release had them. The links stay 28, and the links with other
   repositories, people and machines 29. One project for a repository is 30, the settings' words (6)
   31, the contents that wait for a yes 32, the sessions that were replaced 33, the messages that
   are followed further 34, whether a project asks before it sends 35, and the team's files read
   once more 36: a step each, in this order, whatever number a branch had given them. A store of 28
   or later is compared with the tables of its number before it moves on (`store::schema::shape`).
   One that a build of another branch made isn't changed: every command says so
   (`StoreError::OtherBuild`), and the person puts a copy from `backups` back or moves it away. The
   same holds, each time a store is opened, for every number that isn't in
   `store::schema::RELEASED`. The commit of a release adds its own there. A store has a mark of its
   tables beside its number, so a hook doesn't read them to compare.
2. **Decided: a link's plan follows its file.** When this machine's project becomes part of the
   team's and both have the plan, the team's file stays, and the link names that one, here and to
   the team (8). What sessions opened and wrote in the two projects is put together: the first time
   of one, the last time of the other.
3. **Decided: what is written in the folder of a project that became part of another counts for
   that one.** So work on a plan there still leads to a question.
4. **Decided: a repository that gets an address.** Its earlier sessions stay under the old key ("One
   repository, one project", 1). The two are in one project, so one from before is linked to one
   from after as between two repositories of a project, and rondun asks about it. **Open:** such a
   link leads no message (7).
5. **Open: an edit that went to the spool** says nothing about project files: the spooled event has
   no files ("Known and left for after 0.2.20", 10). A plan written by that edit alone leads to no
   question.
6. **Decided: version 31 makes the table of this machine's settings again.** SQLite can't change a
   CHECK in place, so a table keeps the words of the release that made it. A store from 0.1.11 to
   0.2.16 refused "Continue with OpenCode". The stores of all 34 releases were compared with a new
   one, each release's own and one that every release opened in turn: no other table lists fewer
   words. The test `a_store_that_every_release_opened_has_the_tables_of_a_new_one` finds the next
   one. **Open:** it knows the tables as 0.2.19 left them. A list that grows and is only in tables
   made after 0.2.19 is found once the sample is made again from a later release.
7. **Decided: a link leads to messages, a takeover first.** "A message to a session that is over" has
   the order. `store::session_links::same` says for both what one conversation is. It does so only
   between two sessions of this machine and of one repository, also when the link comes with the
   team's board (`store::session_links::went_on_here`): not everybody who may write to one
   repository may write to another. **Open:** a link to a session on another machine leads no message there,
   though the team knows of it. Its sender hears that the message didn't arrive.
8. **Decided: what rondun makes of a plan that waits for a yes waits too.** A session's plan goes on
   in a new file when the person edited it, when the work went on in a linked session, or when the
   conversation was closed and opened again. Before, that file was sent to the team without the yes.
   A linked session that changes the plan's own file changes a file that waits, and it goes on
   waiting. A file that session makes itself is new, and is sent. A link names its plan to the team
   only once the team has that file (`store::team_links::queue`): the link itself goes at once, and
   the plan's id after the file was sent, or after it got another one. **Open:** for a link with an
   end on another machine the id is looked at only when the link is made. A plan that waits then is
   never named to the team with it; it shows on this machine as before.
9. **Decided: a repository that leaves its team is named in no link that still waits.** Not in one
   from its own sessions, nor in one that another repository's session has to one of its. The
   person's word stays here, and is told once both are in a team again. That a link the team has was
   taken back is told all the same.

## The order of plans (2026-12-24)

1. **Decided: the order stands in the plan's own file,** in the lines `Waits for:`, `Part of:` and
   `Done:` under its title. No table of the store and no field of the team server holds it.
   `rules::plan_lines` reads and changes the lines, `rules::plan_order` says what they mean beside
   the other plans, and the app, the core and the tools take every word from there. What such a file
   can't hold is who wrote a line, and when.
2. **Decided: rondun changes a line only when a person asks for it,** through the route
   `local_project_file_order`. An agent writes the lines in the file. The route holds the project's
   lock from its first read to the write and asks `plan_order::may`, so two requests can't close a
   circle together. Two computers can, and so can an editor: a circle is shown, with a button that
   ends it.
3. **Open: the name of a private plan that a shared file already has.** rondun lets nobody add one
   with its tool, its app or `rondun files put`, nor bring one along with a plan that is moved here
   from another project. An editor can, and so can Undo and an older version from the history: there
   the person asked for that very text, and the history has it anyway. What stands in the file can
   be read by the team, also in its history. The row warns the owner. To hide the name takes two
   steps today: remove the wait, then add "Something a person does…". One button could do both. And
   a file's name alone (`stock.md`) tells another person's rondun nothing: it says that the file is
   not there.
4. **Open: is a plan with steps of its own done while one of its parts is open?** Today it is: with
   steps, only the steps say done. The open part then has a row of its own.
5. **Open: a plan that a session saves by itself can't be given an order here.** Once somebody else
   changed that file, the session's next save goes on in a new one, without the lines. The app says
   why it can't be done. Lines that stand in such a file are read, and other plans can wait for it.
6. **Open: the core doesn't know the person's name.** In a plan that only Ana sees, `the owner: buy
   bags` and `@ana: buy bags` are one thing for her app and two for the core, so "I did it" ends one
   of them and she presses once more for the other. The app could send its name along.
7. **Open: the team server, the connector and the web app** don't read the lines. They show them as
   text and keep the old groups. When they do, the order must be worked out for each reader, so that
   the title of a private plan never leaves the server.
8. **Open: most agents learn of the lines from one sentence** in the text that a session begins
   with. The full account stands in the instructions of rondun's MCP server and in the description of
   `sync_file_write`, and `rondun connect` gives that server only to opencode. A section of its own
   in `AGENTS.md` and `CLAUDE.md` would tell every agent, from the next `rondun connect`.
9. **Open: Start doesn't ask** when a session in the project works on a plan that rondun doesn't
   know. It may be this one, and then two agents work on it.
10. **Decided: a plan that nobody has begun shows its tool,** and no "Now:" with its first step, as
    the drawings have it. The opened plan has that step under "Next step".
11. **Open: time with very many plans.** Why a plan can't be chosen is worked out for all plans at
    once (`plan_order::may_each`). With small groups of plans that wait for each other that takes 4
    ms with 220 plans and 50 ms with 1,000. Each answer looks at the whole group, so one long chain,
    in which every plan waits for the one before, takes much more: 91 to 115 ms with 220 plans, and
    0.45 to 0.85 s with 500, so there the picker opens late. And the list and the picker still draw
    every row, also those out of sight.
12. **Not tried: a screen reader.** Names, roles and the order of reading are checked in tests.
    Whether VoiceOver or NVDA speaks the line at the bottom by itself is not known.
13. **Open: the time in "The plan was changed at …"** is the last change that rondun recorded. When
    an editor saved the file a moment ago and rondun has not looked at the folder since, that is the
    change before it. With Undo it is wrong by no more than the time the line was open.
14. **Open: "2 wait for other plans." beside "In progress 1".** The number counts rows and the
    sentence counts parts too, as the agreed words say. With one row whose two parts wait it reads
    wrong. "2 parts wait for other plans." would say what is counted.
15. **Open: the numbers of the header where every plan has a row.** By name and by project the parts
    have rows of their own, but the header does not count them as plans: "4 plans" can stand above 18
    rows. A search counts what it shows. "4 plans, 14 parts" would hold everywhere.
16. **Open: "None waits for another." after the first wait of a project.** From then on every plan
    that has steps and has not begun stands under "Can start", also those of which nobody said
    anything. "No wait is written for them." would claim less.
17. **Open: titles in a list a little over 700 wide.** The wide row begins there, as agreed, and
    beside a long tag and "Only you" few letters of a title are left ("Checkout f…"). The narrow row
    shows it whole. The limit could be 800, or "Only you" only its lock up to there.
18. **Open: a save in the very moment of a write, on Windows.** rondun reads the file again right
    before it replaces it. On macOS and Linux the two files change places in one step, so a save
    after that look is found and put back. On Windows, and on disks that can't do that, it is lost,
    in the very short time between the two. It is the same for every project file, see PF57.

## What an agent is told of a plan's order

1. **Decided: the same words wherever an agent saves a plan and reads an answer.** These are
   `sync_file_write` and `rondun files put` when no person runs it. `rules::plan_order::told` makes
   the sentences, and `new_private_name` the one refusal. In the tool's answer they stand in
   `message`, as the sentence about a secret does.
2. **Open: a plan that an agent writes as a file on the disk has no answer.** A pass reads it later,
   and by then nobody waits for one. So a shared plan written like that can name a private one: the
   app shows the warning, and the agent hears of it when it saves the plan with the tool. The same
   goes for `rondun files put` of a file that is at its place already.
3. **Open: the team server's own `sync_file_write`** says nothing of the order yet. It can call the
   same two functions with the plans of the project.
4. **Decided 2026-12-25: `sync_files_list` says which plan is next.** Each plan of the repository's
   own project has `plan` in its entry: its title, and in `state` where it stands: "Can start", "In
   progress, 2 of 6 done", "Waits for “plans/stock.md”", "Waits for its owner: “buy a lamp”", "Part
   of …", "Done". `rules::plan_order::listed` makes it of the places and sentences of the screen,
   with a path where the screen has a title, and it names or counts all that a plan waits for. In
   one thing it differs from the screen: there a plan is in progress as soon as another session has
   it open, also when that one only wrote or read it. The list says "In progress" only when a step is
   done or being done, and else "Can start; a session has it open".
   What can start comes first, then what is in progress, and what is done last, and each entry has a
   line of its own: a client that shows the first 50 KB showed nothing of an answer that was one
   line. For 230 made-up plans the answer was one line of 98,868 bytes and is 232 lines with 91,969;
   the first 50 KB hold 125 of the plans, with all 92 that can start or are in progress. `held` and
   `conflict_of` are left out when they say nothing. `read_only` is not: 0.2.19 to 0.2.21 read no
   entry without it. When the states came in, the answer for 233 plans took 24 ms, or 116 ms with
   200 sessions.
   Plans that a shortcut shows have no state: nobody can begin them from there, and what they wait
   for may be hidden.
   **Open:** only an agent with rondun's MCP server is told, so Claude Code and Codex are not
   (`rondun connect` gives it only to opencode). `rondun files list` or a hook at the start of a
   session could say the same. The team server's tool sends no state yet; its description tells the
   agent to read the lines.
5. **Open: two agents that begin the same plan.** They are told to save the first step as `(doing)`
   before they begin, also in the description of `sync_files_list`, and the second write is refused
   as stale. Nothing makes them do it.

## Messages in a cloud session (2026-12-24)

A Claude Code cloud session has no core: its hook asks the team server for the session's messages
itself (`local_core::cloud_pair`). Six things made them come late or twice, or be said not to have come, and one (6) still can.

1. **Settled: a conversation that opens again gets only what it wasn't given.** When a sandbox
   sleeps, Claude Code ends the session, and the next message opens the conversation again. That is a
   new session with a new id. What was given was remembered for each session, and the server lists
   for a new session everything of the last day, so it all came again. Now the store looks at the
   conversation's earlier sessions (`store::deliveries::given_before`), and the server is told that
   the new session has those messages. It is the same on a person's machine. Only what a hook
   printed counts. **Open:** a sandbox that is made anew has an empty store, so there everything of
   the last day comes once more. Only the server can close that ("A message to a session that is
   over", 8). **Also open, server:** a message sent to the session by its name that waited when the
   sandbox went to sleep isn't given to the new session, and one sent to it while it sleeps isn't
   either (the same section, 3). To do: the server lists it to the conversation's next session, as it
   is, when it is sure that no other session of the conversation heard it. The rule for that is
   `rules::message::surely_unheard`. The hook needs nothing new: it gives what it is listed, whoever
   it was sent to, and reports it for its own session. That must stay so, and
   `a_message_to_the_session_before_is_heard_once` in `crates/cli/tests/hook_cloud_pair.rs` sees to
   it. A message to everyone is given to the new session. One to an item reaches no cloud session at
   all: on the server a cloud session holds no item.
2. **Settled: the newest message is given first.** An answer holds about 10,000 characters. Messages
   were given from the oldest on, so a new one waited behind every old one. Now the newest that fit
   go in, in the order they were sent, each with how long ago that was, and a last line says how
   many older ones wait (`api::delivery::told_in`). An answer counts from when it was given.
   **Open, server:** it lists the 50 oldest that a session hasn't been shown
   (`api::delivery::LISTED_MAX`). With more than 50, the newest are listed only once enough old ones
   were given. To do: the server lists the 50 newest, still from the oldest to the newest. A client
   of any version can read that.
3. **Settled: a message is noted as given when the hook has ended.** Claude Code drops what a hook
   printed when it stops the hook: at its time limit, or when the person stops the turn. In a sandbox
   the hook goes on for some seconds after its answer, and the message counted as given by then. Now
   the note is the hook's last step, and the server is told with the next event. A hook that is
   stopped leaves the message waiting for `rules::message::GIVING_FOR`; then a later event gives it.
   A stop at the very last moment, while the note is written to the disk, can still lose it.
   On a person's machine the note is made at once as before, because another machine may take the
   work over. The hook then still copies project files and wakes the core, 0.8 seconds at most, and
   a stop in that time loses the message. To do: those before the answer, or in a process of their
   own. **Open, on every machine:** when another `UserPromptSubmit` hook refuses the prompt, or the
   person stops the turn while that hook still runs, Claude Code drops the text of every prompt
   hook, also of those that had ended (tried with 2.1.358). A message in it counts as given and is
   lost. To do: look in the conversation's file at the next event whether the message is there,
   before it is reported.
4. **Settled: a session doesn't get its own notice to everyone back.** The connector doesn't know
   which session calls it, so the server has the notice as the person's alone and lists it for that
   session too. The hook after the tool sees the call and its answer, and the store keeps the id as
   the session's own (`store::Store::sent_through_connector`). It isn't reported as shown, unless the
   server's list is full (2): own notices would keep their places there, and nothing newer would come.
   A message through the connector to the session itself, or on a person's machine to the item it
   holds, still comes back once. **Open, server:** for
   everybody else such a notice still names no session, and the answer to a question asked through
   the connector reaches only the board. To do: the hook names the session of a message to the
   server, which keeps it as the sender. **Also open:** a tool that Claude Code moves to the
   background, or an answer that comes after the hook, isn't seen, and the notice comes back once.
5. **Settled in 0.2.20: messages come inside a turn.** Until 0.2.19 only a start and a prompt gave
   them. Since 0.2.20 every step with tools does, on the session's main thread. The request that
   follows one step brings a message, and the next step gives it. In 0.2.19 the start that Claude
   Code sends when a subagent compacts gave it to the subagent, and it counted as the session's.
6. **Open: a hook that can't read its store says that it has nothing to report** (`Messages::hears`
   in `cmd/hook/messages.rs`), also when its agent was given a message. A server that lists a
   message to the conversation's next session (1) takes that, at the end of a turn, for "everything
   is told". The request with the session's end would still bring the report. When that one gets
   lost too, the next session is listed the message. A sandbox with 0.2.19 or 0.2.20 then gives it a
   second time. Since 0.2.21 the store knows that the session before was given it. To do: such a hook
   sends nothing. Its events wait in the queue, and the next hook sends them with the report. A
   request that names no session is no way out: with the end of its only session in it, that server
   takes it for "everything is told" too.

7. **Settled: a report that never arrived is made by the conversation's next session.** A hook reports
   what it gave with the next event's request. When none of them reached the team server until the
   sandbox slept, nobody said that the message was heard, and its sender read that it wasn't. Now
   the next session's first request has it (`store::Store::reports_due`). It says so in its own name,
   as it does for a message to the session before (1), and the server takes that. A report in the
   name of the session before would be taken too, but the same request then reads a list for that
   session. After that the server may no longer be sure that nobody heard what was sent to it while
   it slept, and lists that to nobody. Only what a hook noted as printed is reported, so nothing
   counts as heard that wasn't. **Open:** a server that doesn't have (1) yet leaves out such a report
   of a message by name, and so does every server when a session on a computer took the work over in
   between. A sandbox that is made anew has an empty store, and reports nothing. **Also open:** a
   message by name that came with the list after a tool, when the sandbox stops before the next step
   gives it and before the session's end is sent. The end then goes with the next session's request,
   and the server can't tell that the old one gave nothing. So it lists the message to nobody. To
   do: when that one had nothing to report, the next session first sends its end in a request of its
   own that names no session. The server takes that for "everything is told".

**Open: nothing wakes an idle cloud session.** A message that comes then waits for the next prompt.
Claude Code has one way that needs no sign-in: a hook that runs in the background (`async` with
`asyncRewake`) wakes the session when it ends with code 2. A hook at a turn's end could wait there
for a message. Its reference doesn't say whether that works in a cloud session, and a sandbox that
sleeps runs no hook. It would also begin turns that nobody asked for. So it is for the owner to
decide, after a try in a real cloud session.

**A sandbox keeps the version it was made with.** The hook's script installs rondun only when none is
there (`.rondun/cloud/hook.sh`), and the version is the one that `rondun connect --cloud` wrote into
the repository. It is the newest one when that command found no release to write down, or when the
server no longer accepts the one that is written down. After a release, a repository with a version
written down gets the new one when somebody runs that command again with it and commits the files,
and only in sandboxes that are made after that. In a sandbox that is open,
`sh .rondun/cloud/install.sh` puts the new version over the old one (tried from 0.2.19 to 0.2.20).
**Open:** nobody is told. A sandbox can stay open for days on an old version. To do: the hook says at
a start that a newer release is out, and which command to run.
