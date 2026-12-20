// Managed by rondun. Disconnect with rondun disconnect opencode.
import { execFile } from "node:child_process"

const program = __RONDUN_COMMAND__

export const rondun = async ({ directory, client }) => {
  const sessions = new Map()
  function hook(sessionID, event, fields = {}) {
    return new Promise(resolve => {
      const child = execFile(program, ["hook", event, "--agent", "opencode"],
        { cwd: directory, timeout: 4500, killSignal: "SIGKILL", maxBuffer: 65536 },
        (error, stdout) => {
          if (!error) {
            try {
              const reply = JSON.parse(stdout)
              if (reply?.hookSpecificOutput?.hookEventName === event) {
                resolve(reply.hookSpecificOutput)
                return
              }
            } catch {}
          }
          resolve({})
        })
      child.stdin?.on("error", () => {})
      child.stdin?.end(JSON.stringify({ session_id: sessionID, cwd: directory, ...fields }))
    }).catch(() => ({}))
  }

  function start(id, parent) {
    if (!sessions.has(id)) {
      const state = { warnings: new Map() }
      sessions.set(id, state)
      state.ready = hook(id, "SessionStart", { parent }).then(reply => {
        state.handle = reply.session
        state.brief = reply.additionalContext
      })
    }
    return sessions.get(id)
  }

  function edit(input, args) {
    const tool = input.tool
    if (tool !== "write" && tool !== "edit" && tool !== "apply_patch") return
    const tool_input = tool === "apply_patch"
      ? { patchText: args.patchText?.split("\n").filter(line => line.startsWith("*** ")).join("\n") }
      : { file_path: args.filePath }
    return { tool_name: tool, tool_use_id: input.callID, tool_input }
  }

  return {
    "chat.message": async ({ sessionID: id }, { message }) => {
      const state = start(id)
      await state.ready
      if (!message.id || state.turn === message.id) return
      state.turn = message.id
      state.failed = false
      state.retry = undefined
      const reply = await hook(id, "UserPromptSubmit", { prompt_id: message.id })
      state.handle = reply.session
      state.context = reply.additionalContext
    },
    "experimental.chat.system.transform": async ({ sessionID: id }, output) => {
      if (!id) return
      const state = start(id)
      await state.ready
      if (state.handle) output.system.push("Your rondun session is " + state.handle + ". Pass it as session to rondun tools.")
      if (state.brief) output.system.push(state.brief)
      if (state.context) output.system.push(state.context)
    },
    "tool.execute.before": async (input, { args }) => {
      const id = input.sessionID
      const state = start(id)
      await state.ready
      if (input.tool.startsWith("rondun_sync_")) {
        if (!state.handle) throw Error("No rondun session for this conversation.")
        args.session = state.handle
        return
      }
      const fields = edit(input, args)
      if (!fields) return
      const reply = await hook(id, "PreToolUse", fields)
      if (reply.permissionDecision === "deny" && typeof reply.permissionDecisionReason === "string") throw Error(reply.permissionDecisionReason)
      if (typeof reply.additionalContext === "string") {
        state.warnings.set(input.callID, reply.additionalContext)
        try {
          await Promise.race([
            client.tui.showToast({ body: { message: reply.additionalContext, variant: "warning" } }),
            new Promise(resolve => setTimeout(resolve, 300)),
          ])
        } catch {}
      }
    },
    "tool.execute.after": async (input, output) => {
      const state = sessions.get(input.sessionID)
      const warning = state?.warnings.get(input.callID)
      state?.warnings.delete(input.callID)
      const fields = edit(input, input.args ?? {})
      if (!fields) return
      const meta = output.metadata
      if (input.tool === "write" && !meta?.filepath) return
      if (input.tool === "edit" && !meta?.filediff) return
      if (input.tool === "apply_patch" && !meta?.files?.length) return
      const reply = await hook(input.sessionID, "PostToolUse", fields)
      if (warning) output.output += "\n" + warning
      if (reply.additionalContext) output.output += "\n" + reply.additionalContext
    },
    event: async ({ event: { type, properties: p } }) => {
      if (type === "session.created") {
        start(p.info.id, p.info.parentID)
        return
      }
      const id = p?.sessionID
      const state = sessions.get(id)
      if (type === "session.deleted") sessions.delete(p.info?.id)
      if (!state) return
      if (type === "session.error") state.failed = p.error?.data?.message || p.error?.name || "error"
      // OpenCode tries a failed model request again by itself; rondun reads why.
      if (type === "session.status" && p.status?.type === "retry" && state.turn) {
        state.retry = String(p.status.message ?? "")
        await hook(id, "SessionRetry",
          { prompt_id: state.turn, error: state.retry, retry_in_ms: p.status.next - Date.now() })
      }
      if (type === "session.status" && p.status?.type === "busy") state.retry = undefined
      if (type === "session.idle" && state.turn && state.done !== state.turn) {
        state.done = state.turn
        state.warnings.clear()
        await hook(id, state.failed ? "StopFailure" : "Stop",
          { prompt_id: state.turn, error: state.failed || undefined, retry_error: state.retry })
        state.retry = undefined
      }
    },
  }
}
