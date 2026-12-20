# OpenCode 1.19.6 on macOS 27.2.1 arm64

Run only in a disposable home. Put probe.js in ~/.config/opencode/plugins/
and start opencode serve from a temporary Git repository. The probe appends
to ../events. The trace uses /repo and numbered IDs, preserves order and
repeated status events, and omits message bodies, outputs, session updates,
diffs and message updates. Each load marks a new server process.

A local OpenAI-compatible streaming stub requested one tool per prompt.
A local read-only MCP stub named probe exposed board with a string handle.
The first process refused a write to protected.txt containing "original".
The next model request included "probe refused". The file stayed unchanged
and no after hook ran. Resume kept the same ID without a new creation event.

The next write created warn.txt and returned "probe warning" to the model
after writing. Edit changed its text to "edited". A bash rename to moved.txt
exposed no structured paths. A model without apply_patch reported invalid.
The final run selected a model named gpt-5 on the stub. Its patch created
a.txt and b.txt. Only patchText was available before the call. File events
alone have no session ID. An after hook alone also occurs for invalid tools.

Fork and original concurrently called probe_board with a deliberately wrong
handle. The MCP stub received the two distinct brief-<sessionID> values.
The fork had no parent in session.created. The explore child of task did.
Each prompt produced one chat.message. Aborting a delayed response and
returning HTTP 400 both produced session.error followed by idle. A fresh
prompt succeeded on the same session. No end signal was observed on exit.
One restart with a missing model also produced an error before the patch run.

## What OpenCode stores, per version

`<version>/` holds what one OpenCode version stores for a conversation, recorded by
`capture.mjs` in a throwaway home and repository with a loopback model: `opencode export`
of a plain conversation (a write, two shell commands, a failed command, a subagent and a
failed turn), of the same one after a compaction, of one in plan mode (a `todowrite` list, the plan
agent's answer, then the build agent), the server API's copy, an export of a
deleted and of an unknown conversation, where the database is, and the plugin's events. The
events include a usage limit: OpenCode's retries (`session.status` with `retry`: once an hour
off after a `retry-after` header, else five times, 3 to 36 seconds apart) and the failed turn
that follows. Paths, IDs, ports and times are replaced. rondun reads the export
(`checkpoint::transcript::opencode`, and the plan in `checkpoint::session_plan`), and the
retries and failures as the plugin passes them on (`adapters::parse`).

For a new OpenCode version, run `scripts/opencode-fixtures.sh <version>`: it compares the
new version's shapes with the recorded ones, and `--write` records them. Then run
`scripts/opencode-bench.sh <version>`: handover to and from OpenCode, resume and review with
the real tools.
