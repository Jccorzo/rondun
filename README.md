# rondun

rondun shows which coding agent works on what, warns before two agents edit the same files,
and lets one agent continue another's work, in another tool or on another machine.

This repository holds the command (`rondun`), the background process, the desktop app and
the shared contract (`crates/rules`, `crates/api`). It is in beta.

## Install the beta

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
