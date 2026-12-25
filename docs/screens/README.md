# Desktop screens

Drawn off screen by `desktop-views/examples/screens.rs` from testkit's fake core, the same
scenes `desktop-views/tests/screens.rs` checks. To draw every screen in light and dark:

```sh
cargo run -p desktop-views --features test-support,hot-ui --example screens -- target/screens
```

`plans-*.png` are the Plans screen (every plan from every provider, by status and by provider),
`work-stop-hero-*.png` a session stopped at its usage limit, and `continue-picking-light.png` the
choice of the provider that continues it. The marketing site's pictures are made from these.
`continue-with-model-light.png` is that choice with Claude Code picked: under the providers, its
model and its effort, here Opus and High. `continue-with-named-model-light.png` is the same with
Antigravity picked and its model typed by name. `files-plan-start-light.png` is a plan's panel
in Projects: "Start this plan" with a button for each provider, and each one's model and effort.

`plans-order-*.png` are the Plans screen when plans say what they wait for: what can start has a
Start button, a plan that waits says for what, and under a plan stands what comes after it or
its parts. `plans-order-narrow-*.png` are the same plans in a window 620 wide, and
`plans-order-circle-*.png` plans that wait for each other, each with "Do this first".
`plans-order-picker-*.png` is "Add a wait…" pressed in a plan's menu: "What must be done first?",
with a search, the other plans of the project, the one that can't be chosen in grey with its
reason, and "Something a person does…". `plans-order-opened-*.png` is a project's own tab of
plans, by order, with a plan opened beside the list: a box says what it waits for and names its
parts, and each name leads to that plan. `plans-order-shared-*.png` is the same tab in a team,
with a shared plan that waits for a private plan of Ana's.

`now-*.png` are Sessions: the groups Needs you, Your turn, Working and Quiet, with a card for
what asks for an answer and a row for the rest, the pill filters, and "Agents now" at the bottom
of the left panel. `now-light.png` and `now-dark.png` are one person's sessions;
`now-team-dark.png` the same in a team, with each person's badge and name; `now-person-dark.png`
filtered to Ben's sessions from his name under "Agents now"; `now-pill-dark.png` the Working
pill; `now-their-turn-dark.png` Their turn, a teammate's sessions that wait for their own person
or that Ana may not take over; `now-cards-*.png` every kind of card (stopped, take over, plan to approve, two versions,
share offer); and `now-wide-dark.png` a wide window, with the selected session beside the list.
`now-aside-light.png` is Sessions after Clear on a your-turn card: the card left the list and
the counts, "1 put aside · Show" ends the list and the line at the bottom offers Undo;
`now-aside-shown-dark.png` the cards put aside shown again, with Bring back;
`now-sharing-dark.png` "Share with Acme" held for its undo ("Sharing brand with Acme · Undo");
and `now-keys-light.png` the card of a file kept in two versions selected with the arrow keys,
its buttons showing their number keys: the copy was made on this computer, so the answers are
Keep mine, Keep theirs and Keep both. `now-two-versions-plain-*.png` is the same card for a copy
made on another computer (Use the copy, Keep the file, Keep both), and `now-keeping-*.png`
Keep mine held for its undo ("Keeping your version of notes/rollout.md · Undo").
`now-keys-down-*.png` is the selection moved with the arrow keys to a card that started below
the window: the list scrolled it into view. `files-sharing-*.png` is "Share with Acme" pressed on
Projects: held for its undo, with the same line as on Sessions. `files-share-refused-*.png` is the
offer to share once the team refused the last share: the line "Not shared: the team refused it."
with the team's words. `settings-share-refused-*.png` is Settings, Repositories for a person in
five teams: each repository only on this computer offers every team, the buttons wrap, and the
one whose join was refused says why under them. `now-ask-review-*.png` is the session that
waits for its next message, selected in a wide window: its card and its pane offer "Ask
Antigravity to review" with the same number key; `now-ask-review-refused-*.png` the same after
the review could not start, with the reason in one line on both. `now-changed-*.png` is the selected
session's files in a wide window: "+31 −4" beside each file the newest checkpoint counted, a
binary file and a file only the checkpoint lists, and the line that says the counts are the
lines not committed yet at that checkpoint. `now-changed-plain-*.png` is the same pane for a
folder without git: the edited files, with no counts and no line about them. `now-limit-today-*.png`
is the stopped card of a session whose usage limit resets later today: the line "The limit
resets at 18:00." and the button "Wait until 18:00", which puts the card aside until then.
`now-limit-tomorrow-*.png` is the same for a reset tomorrow, and `now-limit-reset-*.png` is the
card once the time has passed: "The limit has reset." and its usual answers. The selected card shows its keys in the other `now-*` pictures too.
`now-link-ask-light.png` is a stopped session whose work seems to have gone on in another
provider: the question "Did you continue in Antigravity?" with its reason, Link sessions, Choose
another session and Dismiss; `now-link-ask-small-dark.png` the same in a small window.
`link-picker-light.png` is "Choose another session": the sessions the work may have gone on in or
come from, and the line that says a link changes only the history. `work-linked-dark.png` is the
stopped session's own screen once it is linked: "Continued in Antigravity", Open that session and
Remove link, and nothing left to hand over.
`move-*.png` are repositories that go to the cloud and to a team. `move-team-has-it-*.png` is
the card on Sessions for a repository a team has already: "Work on it in Acme?", with Work on it
in Acme, Keep on this machine and Not now. `move-list-light.png` is "Move to a team" pressed on
Projects: one list of every repository that can move, all ticked, one choice of what teammates
see and one button; `move-sent-light.png` the same list once the move was sent, each repository
with what happened to it, and the one Acme refused with its words and the button to work on
Acme's copy. `move-moving-light.png` is Settings, Repositories with "Moving to Acme" on a
repository whose move waits for the server, and `move-cloud-ended-light.png` the line on a
team's repository once that team's cloud trial ended (no "Share with" that team is offered).
`move-first-run-light.png` is the first run's step that links a repository, signed in, with
where new repositories go and the Workspace that starts from it (the person's own workspace);
`move-settings-choice-light.png` the same choice in Settings, General; and
`move-trial-light.png` Settings, Account with the days left in the trial.
`settings-share-refused-*.png` also shows "Move to a team" beside "+ Track folder…".
`people-*.png` are a team's People screen, reached from "Invite people…" in the team menu and
from "People" beside each team in Settings, Account: `people-list-light.png` a team Ana owns,
with invite by email, the invitation link, each open invitation's email state (Sending, Sent,
Couldn't send), whether its link was opened, when it runs out (UTC), and Send again held for
its 10 minutes with the countdown; `people-member-dark.png` the same team read by a member, every write off with the
server's reason said once; `people-link-made-light.png` a link invitation just made, shown in
full once with Copy link; and `people-accepted-conflict-light.png` a Revoke the server refused
because Erin had accepted: her row left the list, and the server's sentence is said once, above
it. Only open invitations with time left are listed. The screen is read again
as soon as the person's live feed says the team changed. `team-menu-choose-light.png` is
"Invite people…" pressed in All workspaces when Ana may invite to two teams: it asks which.
The other pictures were drawn before the darker theme and "Agents now", and show the older
colours until they are drawn again.

The `real-*.png` pictures were drawn before the sidebar and the Plans screen, and show the older
layout until `real_core.rs` is run again on a Mac. They are the app against the real core: `rondun core` with a
temporary `RONDUN_HOME` and `HOME`, two recorded Claude Code sessions from testkit's hook
samples, and the app's own link, model and wiring, drawn by `desktop/app/examples/real_core.rs`:

```sh
cargo build -p cli
RONDUN_BIN=target/debug/rondun \
  cargo run -p desktop --features test-support,hot-ui --example real_core -- docs/screens
```

`files-*.png`, `now-files-need-you-light.png` and `work-with-plan-light.png` are the Files
screen's scenes (project files): up to date, with the switch "Synced on this machine"; a project
only on this machine, which has no switch (its files are nowhere else); many files gone from the
folder; two versions kept; a file held back; the offer to share with a team; a file's local
history; and the stopped work with its saved plan. The scenes name the plan and the conflict
copy with the same `rules` functions the core uses (`item_plan_name`, `plan_path`,
`conflict_path`), from the sample work item and machine.

Against the real core, `real_core.rs` makes the repository's project (`rondun files project
shop`), puts a file in its folder (`real-files-project`: the project is only on this machine, so
it has no switch), removes the folder by hand (`real-files-folder-missing`) and presses Put the
files back (`real-files-put-back`): the folder and the file are back on disk. Then it puts five
plans in that folder and uses the Plans screen on them: a wait from the menu (`real-plans-waits`)
and its Undo, "I did it", a wait that an agent's edit made impossible meanwhile
(`real-plans-not-saved`), an Undo that comes too late, and a plan that was renamed. It compares the
files and the sentences with what they should be, and stops at the first difference.
