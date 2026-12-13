# Packaging the desktop app

The pieces that need no certificate. Signing and notarizing are the owner's steps
(docs/owner-steps.md); the scripts here leave them to environment variables and skip them when
the variables are not set, so an unsigned build works on the machine that made it.

| System | What | How |
|---|---|---|
| macOS | `agent-sync.app` in a `.dmg` | `desktop/packaging/macos/build.sh` |
| Windows | a per-user MSI | `desktop/packaging/windows/agent-sync.wxs` (WiX 4) |
| Linux | a per-user tarball with an install script; a `.deb` later | `desktop/packaging/linux/` |

All three start from `cargo desktop-release` (`target/release/agent-sync-desktop`).
