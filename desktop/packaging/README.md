# Packaging the desktop app

The pieces that need no certificate. Signing and notarizing are the owner's steps
(docs/owner-steps.md); the scripts here leave them to environment variables and skip them when
the variables are not set, so an unsigned build works on the machine that made it.

| System | What | How |
|---|---|---|
| macOS | `rondun.app` in a `.dmg` | `desktop/packaging/macos/build.sh` |
| Windows | a per-user MSI | `desktop/packaging/windows/rondun.wxs` (WiX 4) |
| Linux | a per-user tarball with an install script; a `.deb` later | `desktop/packaging/linux/` |

All three start from `cargo desktop-release` (`target/release/rondun-desktop`).

## Windows

`cargo desktop-release` on Windows makes `target\release\rondun-desktop.exe`, the file the MSI
takes as `Bin`. The MSI installs the app only; the app starts the command from
`%USERPROFILE%\.rondun\bin\rondun.exe`, which `scripts/install.ps1` installs. The exe carries no
icon of ours yet (no `.ico` and no resource file), so the window, the taskbar and the tray show
the system's application icon.

Not built here: WiX runs only on Windows. On Linux, `wix build` (the .NET tool, 5.0.2) stops
with "Directory/@Name ... is not a relative path" for every folder name, after warning that it
supports Windows only, and msitools' `wixl` reads only the WiX 3 schema. The app itself was
built for Windows with `cargo build --target x86_64-pc-windows-gnu -p desktop`. No workflow
builds the app or the MSI yet: release.yml builds the command only, for
`x86_64-pc-windows-msvc` and `aarch64-pc-windows-msvc`.

