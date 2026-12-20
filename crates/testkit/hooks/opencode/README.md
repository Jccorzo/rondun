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
