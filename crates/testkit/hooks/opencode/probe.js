// Use only in a disposable home and repository with synthetic prompts.
import { appendFileSync } from "node:fs"

export const probe = async ({ directory }) => {
  const log = (type, fields) =>
    appendFileSync(directory + "/../events", JSON.stringify({ type, ...fields }) + "\n")
  log("load", { directory })
  return {
    event: async ({ event: { type, properties: p } }) => {
      if (!/^(session|file.edited)/.test(type)) return
      if (type === "session.updated" || type === "session.diff") return
      log(type, {
        keys: Object.keys(p),
        session: p.sessionID ?? p.info?.id,
        parent: p.info?.parentID,
        status: p.status?.type,
        // A retry OpenCode makes by itself: its fields, its message, and how far off it is.
        retry: p.status?.type === "retry"
          ? { keys: Object.keys(p.status), attempt: p.status.attempt, message: p.status.message,
              in: Math.round((p.status.next - Date.now()) / 1000) }
          : undefined,
        error: p.error ? { name: p.error.name, keys: Object.keys(p.error.data ?? {}),
          message: p.error.data?.message, status: p.error.data?.statusCode } : undefined,
        id: p.info?.id,
        file: p.file,
      })
    },
    "chat.message": async (input, output) =>
      log("prompt", { session: input.sessionID, id: output.message.id }),
    "experimental.chat.system.transform": async (input, output) => {
      log("system", { session: input.sessionID })
      output.system.push("brief-" + input.sessionID)
    },
    "tool.execute.before": async ({ tool, sessionID, callID }, { args }) => {
      log("before", { tool, sessionID, callID, keys: Object.keys(args), file: args.filePath })
      if (tool === "probe_board") args.handle = "brief-" + sessionID
      if (args.filePath?.endsWith("protected.txt")) throw Error("probe refused")
    },
    "tool.execute.after": async (input, output) => {
      if (input.args.filePath === "warn.txt") output.output += "probe warning"
      log("after", {
        tool: input.tool,
        session: input.sessionID,
        call: input.callID,
        keys: Object.keys(output.metadata ?? {}),
      })
    },
  }
}
