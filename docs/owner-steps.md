# Steps only the owner can take

Things that need the owner's accounts, certificates or money. The code around each one is
built and works without it; the step below turns it on.

## Desktop app: signing and installers

The unsigned pieces are in `desktop/packaging/` and build on any machine
(`desktop/packaging/README.md`). These steps make downloads that the systems trust.

### macOS: Developer ID and notarization

1. Join the Apple Developer Program (paid, yearly) with the organization that will publish.
2. In Xcode or on developer.apple.com, create a **Developer ID Application** certificate and
   install it in the login keychain of the machine that builds releases (or in CI as a
   base64 `.p12` with its password, imported into a temporary keychain).
3. Make an app-specific password, or better an App Store Connect API key, and store it for
   `notarytool`:
   `xcrun notarytool store-credentials rondun --apple-id … --team-id … --password …`
4. Build and sign:
   `cargo desktop-release && RONDUN_SIGN_IDENTITY="Developer ID Application: … (TEAMID)" RONDUN_NOTARY_PROFILE=rondun desktop/packaging/macos/build.sh`
   The script signs with the hardened runtime and `entitlements.plist`, makes the `.dmg`,
   notarizes it and staples the ticket.
   Before the first real run, check the settings with a dry run, which builds, writes and
   submits nothing: `desktop/packaging/macos/build.sh --dry-run` and
   `scripts/release-local.sh --dry-run <out folder>`. Both read the identity and the profile
   from `RONDUN_SIGN_IDENTITY` and `RONDUN_NOTARY_PROFILE`, and work without them too.
5. The bundle id is `com.rondun.desktop` (in `Info.plist`), from the product's domain,
   rondun.com. Changing it later loses notification permission and the login item.
6. Start at login on macOS uses `SMAppService`, which only works from the signed bundle; it is
   off until then (docs/open-questions.md, D7).

### Windows: Authenticode

1. Buy an OV code signing certificate. Since 2023 the private key must live in hardware: a
   cloud HSM (DigiCert KeyLocker, SSL.com eSigner) or Azure Trusted Signing (cheapest for a
   small publisher; needs an Azure account and identity checks).
2. Sign `rondun-desktop.exe`, build the MSI with WiX 4
   (`desktop/packaging/windows/rondun.wxs`), then sign the `.msi`, both with a timestamp
   server (`signtool sign /fd sha256 /tr <timestamp-url> /td sha256 …`, or the vendor's tool).
3. Fix the MSI's `UpgradeCode` before the first release and never change it after.
4. SmartScreen warns about new downloads until the certificate gains reputation; nothing to do
   but publish signed builds.

### Linux

1. Nothing to sign for the tarball (`desktop/packaging/linux/tarball.sh`): the app's updater
   checks our own signature (below).
2. When a `.deb` repository exists: make a GPG key for it, keep it offline, and sign the
   repository's `Release` file with it. Publish the public key on the product's domain.

### The updater's signing key (all systems)

The updater reads a signed list of versions from the product's domain, downloads, checks the
signature and the hash, then puts the program in place (`crates/update`, used by
`rondun update` and the desktop app; docs/open-questions.md, D8 and R7). Its tests use a
key made in the test. While release.conf's `UPDATE_KEY` is empty (or all zeros), or its
`DOWNLOAD_BASE` is the placeholder, the updater refuses to check or install anything and says
why. Checks are strict (`verify_strict`), so a weak key is refused too.

**Done for the beta (2026-12-13):** the key was made on the owner's Mac into
`~/.config/rondun-release/update-signing-key` (the 32-byte seed in hex, mode 600, never printed
or committed), and its public half is release.conf's `UPDATE_KEY`.
`scripts/release-local.sh` signs with it. Keep a copy offline; to use it in release.yml, add it
as the secret of step 3. The steps below make a new one instead:

1. Make an ed25519 key pair on an offline machine with OpenSSL 3 (macOS's own `openssl` is
   LibreSSL and has no ed25519; use Homebrew's):
   `openssl genpkey -algorithm ed25519 -out updates.pem`.
2. Put the **public** key in `UPDATE_KEY` in `crates/release/src/release.conf`, as 64 hex
   digits: `openssl pkey -in updates.pem -pubout -outform DER | tail -c 32 | xxd -p -c 64`.
3. In the GitHub environment `release`, add the secret **`UPDATE_SIGNING_KEY`**: the private
   key's 32-byte seed as 64 hex digits,
   `openssl pkey -in updates.pem -outform DER | tail -c 32 | xxd -p -c 64`. Never commit it or
   paste it anywhere else; keep `updates.pem` in a password manager or offline. release.yml
   (`cargo xtask versions-list`) signs only with the private half of release.conf's
   `UPDATE_KEY`, so a wrong secret fails the release instead of publishing a list nobody can
   check. Without the secret, a release publishes no list.
4. Serve downloads from the product's domain (below) and add `DOWNLOADS_BUCKET` (Releases, step 2): the list
   is published only to `<DOWNLOAD_BASE>/download/versions.json` and `.sig`. release.yml
   writes it from the release's program files (`rondun-<target>`, `.exe` on Windows, taken
   out of the archives), each with its size, SHA-256 and own signature, and uploads the
   signature and then the list after every other file.

## Releases

1. Put the repository on GitHub, then set `GITHUB_REPOSITORY` in
   `crates/release/src/release.conf` to its `owner/name`.
2. Create the environment `release` (required reviewer: the owner; deployment branches: tags
   `v*` only). Once the private repository's Terraform has `github_owner`, add its variables
   `GCP_WORKLOAD_IDENTITY_PROVIDER`, `GCP_RELEASER` and `DOWNLOADS_BUCKET` (from
   `terraform output` there). Without them releases go to GitHub Releases only.
3. Pin `actions/download-artifact`, `google-github-actions/auth` and `setup-gcloud` in
   `.github/workflows/release.yml` to commit SHAs (each carries a comment).
4. Signing: an Apple Developer ID for the Mac files and an Authenticode certificate for the
   Windows `.exe` (plan 01, question 17). Their keys go into the `release` environment only.
5. Release: bump `version` in the root `Cargo.toml`. When the store has a version that no release
   has had (`VERSION` in `crates/store/src/schema.rs`), add it to `RELEASED` there in the same
   commit: both ways of releasing refuse without it (`scripts/schema-released.sh`). Commit, tag
   `v<version>`, push the tag, approve the `release` environment.

That is the way through GitHub alone (`release.yml`). Until the signing keys of step 4 are in that
environment, a release is built on the owner's Mac, in this order. Each step waits for the one
before it:

1. The commit with the new version, and with the store's version in `RELEASED` (step 5 above), is on
   main, and every job of `ci.yml` is green for exactly that commit, the Windows jobs too.
   `hushrun ready` on a Mac doesn't run those.
2. Push the same commit as the branch `windows-beta-<version>`. `windows-beta.yml` builds and tests
   the command and the app for both Windows targets. When it is green, download its two artifacts
   (`windows-x64`, `windows-arm64`) into one folder; GitHub keeps them 3 days.
3. `RONDUN_WINDOWS_DIR=<that folder> scripts/release-local.sh <out folder>`. Without that variable
   the release has no Windows programs, and Windows machines aren't offered the update.
4. Publish the folder it wrote (the private repository's docs say how), and look at
   `<DOWNLOAD_BASE>/download/latest`.
5. Deploy the site that names the new version, last: before that its links lead to nothing.

## Domain for downloads

The product's domain is rondun.com. Once `https://rondun.com/download/…`, `/install.sh` and
`/install.ps1` are served from the downloads bucket (the private repository's
docs/owner-steps.md), set `DOWNLOAD_BASE=https://rondun.com` in
`crates/release/src/release.conf`. That is the only place that names it; until then it stays the
`.invalid` placeholder, so nothing tries to download from an address that doesn't serve yet.

## Cloud probes

Each probe takes one to three hours and needs the owner's sign-ins (plan 05, section 8). Use a
throwaway public repository with no secrets, and a request logger on a throwaway host (for
example a small Cloud Run service that logs headers and bodies; call its URL `$LOG`). Write
down the date and each tool's version. Record the answers as a yes/no table in
docs/open-questions.md.

Prepare the repository once, with a release of rondun published (or the stand-in from
`scripts/test-cloud-install.sh`) and this repository's command built:

```sh
git init probe && cd probe
rondun connect --cloud claude-code --server "$LOG"    # writes .claude/settings.json and .rondun/cloud/
rondun connect --cloud cursor                           # .cursor/hooks.json, .cursor/environment.json
rondun connect --cloud codex                            # AGENTS.md section
rondun connect --cloud antigravity                      # .agents/environment.json, AGENTS.md section
git add -A && git commit -m probe && git push
```

For the probes, also add a logging hook beside ours that posts each event to `$LOG`:
`curl -s -X POST --data-binary @- "$LOG/<tool>/<event>"`.

### 1. Claude Code cloud

1. In claude.ai, make a cloud environment for the repository; add a network secret, type
   Bearer, for `$LOG`'s host; setup script `sh .rondun/cloud/install.sh`.
2. Start a cloud session; run three turns. Check at `$LOG`: every event (SessionStart,
   UserPromptSubmit, PreToolUse, PostToolBatch, Stop, SessionEnd) arrives; `Authorization`
   carries the real value while `env` in the sandbox doesn't show it;
   `CLAUDE_CODE_REMOTE_SESSION_ID` is set; the hook can read `transcript_path`.
3. From `Stop`, upload 15 MB to `$LOG`; note whether it finishes. Leave the session idle; note
   what fires when the sandbox pauses.
4. In the setup script and again in a hook, download a release asset of a repository not
   attached to the session, and from `$LOG`'s host; note which work.
5. Note `uname -m`, and whether `curl`, `tar`, `gzip` and `sha256sum` exist. Run
   `~/.rondun/bin/rondun --version`.
6. Start a session with two repositories; confirm nothing arrives.

### 2. Grok Build cloud

1. Add an HTTP secret, scheme Bearer, for `$LOG`'s exact host. Start a cloud agent on the
   repository.
2. Check: `.cursor/environment.json`'s install ran (`~/.rondun/cloud/installed` exists);
   each hook of `.cursor/hooks.json` arrives; whether `.claude/settings.json` fires too; which
   environment variable says "cloud"; whether `conversation_id` is the agent's `bc-` id.
3. With a personal API key: create an agent with `startingRef` and a `webhook`, cancel its
   run, archive it; check the webhook's signature and whether a retry keeps `X-Webhook-ID`.
4. As probe 1, steps 4 and 5.

### 3. Codex Cloud

1. Make an environment with an environment-owned network secret for `$LOG`'s host, setup
   script `sh .rondun/cloud/install.sh`, and the package managers preset.
2. Commit a `.codex/hooks.json` with a `SessionStart` hook that posts to `$LOG`; note whether
   it runs.
3. Run 10 tasks. Count how many times the `AGENTS.md` section's checkpoint command reaches
   `$LOG` (until the command exists, have the section post to `$LOG` instead).
4. Note the branch names Codex pushes, `uname -m`, and whether `~/.rondun/bin/rondun`
   from the setup script is still there in the next task.

### 4. Antigravity Remote Agents

1. Add a network secret for `$LOG`'s host in Settings > Environment.
2. Start a remote conversation on the repository. Check whether `.agents/environment.json`'s
   `install` ran (`~/.rondun/cloud/installed`), whether a `.agents/hooks.json` posting to
   `$LOG` fires, and whether an install that writes `~/.gemini/config/hooks.json` makes hooks
   fire.
3. The `AGENTS.md` count as in probe 3. Note branch names and `uname -m`.

### 5. Claude's own bundle upload

In a repository with one tracked edit, one new untracked file and one `.env` edit, run
`CCR_FORCE_BUNDLE=1 claude --cloud "list the changed files"`. Note which arrive.

### 6. Scheduled-task trigger

Make a Claude Code scheduled task whose prompt says to follow the fire text; add an API
trigger; POST a `text` with an offer id. Check that the run starts within a minute, that the
`SessionStart` or prompt hook sees the text, and that regenerating the token stops the old one.

### 7. Windows laptop

On a clean Windows 11 user: `irm <release>/install.ps1 | iex` (from the GitHub release's
asset until the domain exists); check `%USERPROFILE%\.rondun\bin\rondun.exe`. Run it
again while `rondun.exe` is running (for example `rondun mcp` in another window): the
update must succeed, leaving `rondun.old-*.exe` until that process ends. Then the four
tools' hooks as plan 05, section 8, probe 7 lists, including the committed
`.claude/settings.json` above on a machine without Git Bash (does it fail, and how loudly).

## Claude Code cloud with only the connector

After the server with cloud pairing is deployed and a release of rondun has it:

1. In claude.ai, add rondun's connector (Settings > Connectors; the URL is under Settings >
   Claude connector in the web app). Make a cloud environment for a repository of your team
   that ran `rondun connect --cloud claude-code`, with no rondun network secret.
   In the environment's network access, allow `api.rondun.com` (the team server's host). Nothing
   can set this for you: it is a one-time step per environment. Pairing removes only the
   token paste. Without the host the agent says it can't reach it and asks you to allow it.
2. Start a session and send a first prompt. The agent should call `sync_pair` before anything
   else. Within a minute the board (web app, or `sync_board` through the connector) shows the
   session as yours, with its title.
3. If it doesn't: note what `sync_pair` answered, and in the sandbox
   `git remote get-url origin` (the hook reads `github.com/<owner>/<name>` from the git
   proxy's address), and `ls -l ~/.rondun/cloud/`. Don't paste the secret anywhere.

## Check that a real Claude Code plan reaches plan.md

The session plan reader was built from plan 07's description of Claude Code's conversation
lines; the builders may not open `~/.claude`. Once, on a Mac with rondun connected:

1. In a repository with rondun's hooks, start `claude`, switch to plan mode, let it write a
   plan, and approve it. Let it create a task or two and finish a turn.
2. `rondun checkpoint show` gives the checkpoint's folder; open `plan.md` in it. It should
   start with `# Plan`, have `## Plan (approved by the person)` with the plan's text, and the
   tasks under `## Steps`.
3. If it is missing or wrong, save the conversation's lines (with paths and text replaced) as a
   new `crates/testkit/plans/plan_*.jsonl` sample and open an issue: the reader follows the
   real format.

## Real usage limits

The ignored suite `crates/cli/tests/real_limits.rs` runs Claude Code, Codex and Grok Build's
terminal against a model server on 127.0.0.1 that answers once, then refuses with each tool's
limit error. Each tool gets a temporary `HOME`, `CODEX_HOME`, `GROK_HOME` and
`CLAUDE_CONFIG_DIR`, a throwaway API key and a throwaway repository; Antigravity is replayed
from recorded hook samples. It checks the stop, the continue into each other tool, and the
minutes from the stop to the next tool's first tool call. It cannot check a real sign-in or a
real notification: that is the manual check below.

Run it by hand from any worktree: `scripts/limit-bench.sh` (`--dry-run` only builds and
checks the tool wrappers). Set `RONDUN_BENCH_RESULTS=<file>` to collect one line per pair.

### Nightly run (not installed)

`scripts/limit-nightly.sh <worktree> <log folder>` runs the suite once against the tools
installed at that moment and appends to `limit-nightly.log` and `limit-results.tsv` in the log
folder. It is not for CI. To schedule it on the Mac that builds releases:

1. Make a worktree that only the job uses:
   `git -C <repo> worktree add ../wt/limit-nightly-job -b limit-nightly-job main`.
2. Try it once: `scripts/limit-nightly.sh <that worktree> <log folder> --dry-run`, then
   without `--dry-run`, and read the log.
3. Write `~/Library/LaunchAgents/local.rondun.limits.plist` with `Label`
   `local.rondun.limits`, `ProgramArguments` `/bin/bash`, the script's full path, the
   worktree and the log folder, and `StartCalendarInterval` `Hour` 3, `Minute` 15.
   Load it with `launchctl bootstrap gui/$(id -u) <the plist>`.
4. Remove it with `launchctl bootout gui/$(id -u)/local.rondun.limits` and delete the plist.

The job refuses to run if the worktree has changes, isn't on its own branch, can't
fast-forward to `main`, or less than 30 GB is free. It deletes its `target/` after each run.

### Manual check on real accounts

Once per tool, the next time it hits a real usage limit (`scripts/limit-check.sh` prints the
same list). Use the signed build for the notification. Record the date, macOS version, both
tools' versions and the answers in `docs/open-questions.md` under H4. Leave out account
details, paths and messages.

- [ ] A notification appeared within a minute of the stop.
- [ ] One click on "Continue in <tool>" started the chosen tool in the same folder.
- [ ] The tool kept its sign-in, its settings and its normal hooks.
- [ ] The old session read "Continued elsewhere" once the new one started.
- [ ] The handover listed every instruction you gave and the expected test results.
- [ ] Any file read outside the repository is noted, or marked "not observed".
