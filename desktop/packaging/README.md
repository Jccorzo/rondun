# Packaging the desktop app

The pieces that need no certificate. Signing and notarizing are the owner's steps
(docs/owner-steps.md); the scripts here leave them to environment variables and skip them when
the variables are not set, so an unsigned build works on the machine that made it.

| System | What | How |
|---|---|---|
| macOS | `rondun.app` in a `.dmg` | `desktop/packaging/macos/build.sh` |
| Windows | a per-user MSI | `desktop/packaging/windows/rondun.wxs` (WiX 5) |
| Linux | a per-user tarball with an install script; a `.deb` later | `desktop/packaging/linux/` |

All three start from `cargo desktop-release` (`target/release/rondun-desktop`).

## Windows

The Windows beta workflow builds both programs for x64 and ARM64. Each native runner
tests the per-user MSI and the standalone PowerShell installer in a clean profile.
The MSI installs the app in `%LOCALAPPDATA%\Programs\rondun` and the command in
`%USERPROFILE%\.rondun\bin`. The ZIP and PowerShell installer are for CLI-only setups.
The MSI owns the installed command, so uninstalling the MSI removes it too.

Download both packages from the same successful workflow run into a single directory.
Pass that directory as `RONDUN_WINDOWS_DIR` to `scripts/release-local.sh`. The Mac signs
the update list locally. The MSI and EXEs have no Authenticode signature.
