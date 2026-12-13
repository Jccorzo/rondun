# Desktop screens

Drawn off screen by `desktop-views/examples/screens.rs` from testkit's fake core, the same
scenes `desktop-views/tests/screens.rs` checks. To draw every screen in light and dark:

```sh
cargo run -p desktop-views --features test-support,hot-ui --example screens -- target/screens
```

The `real-*.png` pictures are the app against the real core: `agent-sync core` with a
temporary `AGENT_SYNC_HOME` and `HOME`, two recorded Claude Code sessions from testkit's hook
samples, and the app's own link, model and wiring, drawn by `desktop/app/examples/real_core.rs`:

```sh
cargo build -p cli
AGENT_SYNC_BIN=target/debug/agent-sync \
  cargo run -p desktop --features test-support,hot-ui --example real_core -- docs/screens
```

`files-*.png`, `now-files-need-you-light.png` and `work-with-plan-light.png` are the Files
screen's scenes (project files): up to date, many files gone from the folder, two versions
kept, a file held back, the offer to share with a team, and a file's local history. Against
the real core, `real_core.rs` makes the repository's project (`agent-sync files project shop`),
puts a file in its folder (`real-files-project`), removes the folder by hand
(`real-files-folder-missing`) and presses Put the files back (`real-files-put-back`): the
folder and the file are back on disk.
