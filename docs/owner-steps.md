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
   `xcrun notarytool store-credentials agent-sync --apple-id … --team-id … --password …`
4. Build and sign:
   `cargo desktop-release && AGENT_SYNC_SIGN_IDENTITY="Developer ID Application: … (TEAMID)" AGENT_SYNC_NOTARY_PROFILE=agent-sync desktop/packaging/macos/build.sh`
   The script signs with the hardened runtime and `entitlements.plist`, makes the `.dmg`,
   notarizes it and staples the ticket.
5. Pick the bundle id for good (`org.agent-sync.desktop` is a placeholder in `Info.plist`) once
   the product's domain is decided. Changing it later loses notification permission and the
   login item.
6. Start at login on macOS uses `SMAppService`, which only works from the signed bundle; it is
   off until then (docs/open-questions.md, D7).

### Windows: Authenticode

1. Buy an OV code signing certificate. Since 2023 the private key must live in hardware: a
   cloud HSM (DigiCert KeyLocker, SSL.com eSigner) or Azure Trusted Signing (cheapest for a
   small publisher; needs an Azure account and identity checks).
2. Sign `agent-sync-desktop.exe`, build the MSI with WiX 4
   (`desktop/packaging/windows/agent-sync.wxs`), then sign the `.msi`, both with a timestamp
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
`agent-sync update` and the desktop app; docs/open-questions.md, D8 and R7). Its tests use a
key made in the test. Until both steps 2 and 4 are done, `agent-sync update` says there is
nothing to update from and changes nothing. Before it ships:

1. Make an ed25519 key pair on an offline machine (for example
   `openssl genpkey -algorithm ed25519 -out updates.pem`; the public key is the last 32 bytes
   of `openssl pkey -in updates.pem -pubout -outform DER`).
2. Put the **public** key in `PUBLIC_KEY` in `crates/update/src/lib.rs` (a `[u8; 32]`, all
   zeros now); keep the private key out of the repository and out of CI logs, in a password
   manager or a hardware token.
3. For each release, publish `versions.json` with one entry per program and target:
   `{"versions":[{"version":"0.2.0","program":"agent-sync","target":"aarch64-apple-darwin",
   "url":"https://<domain>/…","size":123,"sha256":"<hex>","signature":"<hex>"}]}`, where
   `signature` is the ed25519 signature of the file. Then sign the exact bytes of
   `versions.json` and publish the signature, as hex text, at `versions.json.sig`. Both go at
   `<DOWNLOAD_BASE>/download/versions.json` and `.sig` (release.conf's `DOWNLOAD_BASE`).
   release.yml doesn't write them yet.
4. Decide the product's domain; the updater's address and the bundle ids wait for it.

## Releases

1. Put the repository on GitHub, then set `GITHUB_REPOSITORY` in
   `crates/settings-writer/src/release.conf` to its `owner/name`.
2. Create the environment `release` (required reviewer: the owner; deployment branches: tags
   `v*` only). Once the private repository's Terraform has `github_owner`, add its variables
   `GCP_WORKLOAD_IDENTITY_PROVIDER`, `GCP_RELEASER` and `DOWNLOADS_BUCKET` (from
   `terraform output` there). Without them releases go to GitHub Releases only.
3. Pin `actions/download-artifact`, `google-github-actions/auth` and `setup-gcloud` in
   `.github/workflows/release.yml` to commit SHAs (each carries a comment).
4. Signing: an Apple Developer ID for the Mac files and an Authenticode certificate for the
   Windows `.exe` (plan 01, question 17). Their keys go into the `release` environment only.
5. Release: bump `version` in the root `Cargo.toml`, commit, tag `v<version>`, push the tag,
   approve the `release` environment.

## Domain for downloads

When the product has a name and a domain: serve `https://<domain>/download/…`, `/install.sh`
and `/install.ps1` from the downloads bucket (the private repository's docs/owner-steps.md),
then set `DOWNLOAD_BASE=https://<domain>` in `crates/settings-writer/src/release.conf`. That is
the only place that names it.

## Cloud probes

Each probe takes one to three hours and needs the owner's sign-ins (plan 05, section 8). Use a
throwaway public repository with no secrets, and a request logger on a throwaway host (for
example a small Cloud Run service that logs headers and bodies; call its URL `$LOG`). Write
down the date and each tool's version. Record the answers as a yes/no table in
docs/open-questions.md.

Prepare the repository once, with a release of agent-sync published (or the stand-in from
`scripts/test-cloud-install.sh`) and this repository's command built:

```sh
git init probe && cd probe
agent-sync connect --cloud claude-code --server "$LOG"    # writes .claude/settings.json and .agent-sync/cloud/
agent-sync connect --cloud cursor                           # .cursor/hooks.json, .cursor/environment.json
agent-sync connect --cloud codex                            # AGENTS.md section
agent-sync connect --cloud antigravity                      # .agents/environment.json, AGENTS.md section
git add -A && git commit -m probe && git push
```

For the probes, also add a logging hook beside ours that posts each event to `$LOG`:
`curl -s -X POST --data-binary @- "$LOG/<tool>/<event>"`.

### 1. Claude Code cloud

1. In claude.ai, make a cloud environment for the repository; add a network secret, type
   Bearer, for `$LOG`'s host; setup script `sh .agent-sync/cloud/install.sh`.
2. Start a cloud session; run three turns. Check at `$LOG`: every event (SessionStart,
   UserPromptSubmit, PreToolUse, PostToolBatch, Stop, SessionEnd) arrives; `Authorization`
   carries the real value while `env` in the sandbox doesn't show it;
   `CLAUDE_CODE_REMOTE_SESSION_ID` is set; the hook can read `transcript_path`.
3. From `Stop`, upload 15 MB to `$LOG`; note whether it finishes. Leave the session idle; note
   what fires when the sandbox pauses.
4. In the setup script and again in a hook, download a release asset of a repository not
   attached to the session, and from `$LOG`'s host; note which work.
5. Note `uname -m`, and whether `curl`, `tar`, `gzip` and `sha256sum` exist. Run
   `~/.agent-sync/bin/agent-sync --version`.
6. Start a session with two repositories; confirm nothing arrives.

### 2. Grok Build cloud

1. Add an HTTP secret, scheme Bearer, for `$LOG`'s exact host. Start a cloud agent on the
   repository.
2. Check: `.cursor/environment.json`'s install ran (`~/.agent-sync/cloud/installed` exists);
   each hook of `.cursor/hooks.json` arrives; whether `.claude/settings.json` fires too; which
   environment variable says "cloud"; whether `conversation_id` is the agent's `bc-` id.
3. With a personal API key: create an agent with `startingRef` and a `webhook`, cancel its
   run, archive it; check the webhook's signature and whether a retry keeps `X-Webhook-ID`.
4. As probe 1, steps 4 and 5.

### 3. Codex Cloud

1. Make an environment with an environment-owned network secret for `$LOG`'s host, setup
   script `sh .agent-sync/cloud/install.sh`, and the package managers preset.
2. Commit a `.codex/hooks.json` with a `SessionStart` hook that posts to `$LOG`; note whether
   it runs.
3. Run 10 tasks. Count how many times the `AGENTS.md` section's checkpoint command reaches
   `$LOG` (until the command exists, have the section post to `$LOG` instead).
4. Note the branch names Codex pushes, `uname -m`, and whether `~/.agent-sync/bin/agent-sync`
   from the setup script is still there in the next task.

### 4. Antigravity Remote Agents

1. Add a network secret for `$LOG`'s host in Settings > Environment.
2. Start a remote conversation on the repository. Check whether `.agents/environment.json`'s
   `install` ran (`~/.agent-sync/cloud/installed`), whether a `.agents/hooks.json` posting to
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
asset until the domain exists); check `%USERPROFILE%\.agent-sync\bin\agent-sync.exe`. Run it
again while `agent-sync.exe` is running (for example `agent-sync mcp` in another window): the
update must succeed, leaving `agent-sync.old-*.exe` until that process ends. Then the four
tools' hooks as plan 05, section 8, probe 7 lists, including the committed
`.claude/settings.json` above on a machine without Git Bash (does it fail, and how loudly).
