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

## Desktop app

D1. **Local routes the app reads.** The contract got `GET /v0/local/repositories`,
    `POST /v0/local/tools/{tool}/preview` and `/apply` (`api::local`), `takeover_read`, the
    `setup_change` and `diff_side` lists, and `ToolView.found`. A stale apply answers 409 with
    the new preview as `current`; a read-only file 403 `not_allowed`; a file that isn't JSON 400
    `bad_input`. The local-core owner implements them; until then testkit's `FakeCore` does.
D2. **The core's socket.** The app connects to `~/.agent-sync/run/core.sock`, or to
    `AGENT_SYNC_CORE_SOCKET` when set (tests and the demo core use it). When `platform` offers
    the path, the app takes it from there.
D3. **Windows named pipe.** `desktop-link` has the `NamedPipe` connector but it answers
    "unsupported": a pipe that reads and writes from two threads needs overlapped I/O, which
    should come from `platform` with the core's side. Until then the Windows app shows
    "Reaching agent-sync…".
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
D7. **Start at login on macOS** needs `SMAppService` from the signed bundle; it stays off (and
    says so) until the bundle exists. Windows uses the `Run` key, Linux an XDG autostart file.
D8. **The updater.** The model has its states (only a checked signature reaches "verified"),
    but the download and the ed25519 check are not built: they need the product's domain and a
    signature crate. docs/owner-steps.md lists the key steps.
D9. **Local time.** The app reads its UTC offset once at start with `date +%z` (Unix); on
    Windows it shows UTC until `platform` offers the offset. A change of time zone while the app
    runs shows after a restart.
D10. **Linux reduced motion** is not read yet (GNOME's `enable-animations` through the
    settings portal); motion stays on, the default in desktop/experience.md, 6.1.
D11. **gpui-kit 0.13 already turns on Wayland** for `gpui_platform`; the plan's note to add it
    is not needed.
D12. **The status item's look.** macOS shows a text mark (`◧`) and the count, so it follows the
    menu bar's light and dark without an icon file; a template image from the logo can replace
    it. The Windows tray shows the system's application icon until the installer's resources
    carry ours.
D13. **Screens tests need a GPU.** `desktop-views/tests/screens.rs` renders with GPUI's real
    renderer (Metal here). On Linux CI it needs the system packages and a software Vulkan or
    GL driver; if the runner has none, that check will fail there and needs a decision.
