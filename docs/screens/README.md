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
screen's scenes (project files): up to date, with the switch "Synced on this machine"; a project
only on this machine, which has no switch (its files are nowhere else); many files gone from the
folder; two versions kept; a file held back; the offer to share with a team; a file's local
history; and the stopped work with its saved plan. The scenes name the plan and the conflict
copy with the same `rules` functions the core uses (`item_plan_name`, `plan_path`,
`conflict_path`), from the sample work item and machine.

Against the real core, `real_core.rs` makes the repository's project (`agent-sync files project
shop`), puts a file in its folder (`real-files-project`: the project is only on this machine, so
it has no switch), removes the folder by hand (`real-files-folder-missing`) and presses Put the
files back (`real-files-put-back`): the folder and the file are back on disk.
