# rondun

rondun is a workspace for coding agents: Antigravity, Claude Code, Codex and Grok Build. It
shows every agent session from every tool in one list, keeps plans and project files outside
git with a version for every save, saves a stopped session's work so another tool can continue
it, and warns before two agents edit the same file.

- **It does not run your agents.** They run where they run now, in their own tools and
  accounts.
- **No account needed.** The command and the desktop app work alone on one machine. Your
  sessions, plans and files leave the machine only once you sign in to a team server. Without
  signing in, the desktop app still checks for updates, and weekly counts are sent only if you
  join the pilot (`rondun pilot`).
- **Licences.** The command, the background process and the desktop app in this repository
  are open source under Apache 2.0, and free. The team server, which shares sessions, plans
  and files between your machines and your teammates, is closed source and hosted by us.
- **Price.** The hosted team server is the paid part: one price per team, paid by the team's
  owners, not per seat. It is free during the beta; the price isn't decided.

This repository holds the command (`rondun`), the background process, the desktop app and
the shared contract (`crates/rules`, `crates/api`). It is in beta.

## Install the beta

On Windows, choose the [x64 or ARM64 MSI](https://rondun.com/download/) for the app
and the command. Open rondun from Start after installation. This beta has no Windows
publisher signature, so you may see an unknown publisher warning. The download page
links to the SHA-256 checksums.

For the command alone, run these lines in PowerShell. The installer checks the ZIP's
SHA-256 and leaves PATH unchanged.

```powershell
irm https://rondun.com/install.ps1 | iex
& "$HOME\.rondun\bin\rondun.exe" connect
```

On macOS or Linux, run this in a terminal.

```sh
curl -fsSL https://rondun.com/install.sh | sh
```

Builds: macOS on Apple silicon (the command and the desktop app) and Linux on x86_64 (the
command). The script (`scripts/install.sh`) checks the release's ed25519 signature and each
file's SHA-256 before it installs anything. It puts the command in `~/.rondun/bin`, links it
from `~/.local/bin`, and on a Mac puts `rondun.app` in `~/Applications`. Then run
`rondun connect`.

The Mac app has only an ad-hoc signature: it isn't signed with an Apple developer ID or
notarized yet. Installed with the line above it opens, because curl doesn't mark the files it
downloads as quarantined. A copy downloaded with a browser would be quarantined, and macOS
would refuse to open it.

Licence: Apache-2.0 (`LICENSE`). Name and logo: `TRADEMARKS.md`.
