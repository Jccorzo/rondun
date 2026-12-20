// Records what one OpenCode version stores for a conversation, in a throwaway home and
// repository, with a loopback model. Run it through scripts/opencode-fixtures.sh.
//
//   node capture.mjs <npm prefix holding opencode-darwin-arm64 and @opencode-ai/plugin> <out dir>
//   node capture.mjs shape <file.json>
//
// Writes, sanitized: export-basic.json and export-compacted.json (`opencode export`),
// export-missing.txt (export of a deleted and of an unknown conversation), api.txt (whether the
// server API returns the same messages as the export), storage.txt (where and how the database
// keeps them), events.jsonl (the plugin events probe.js saw) and version.txt.
// Prompts are fixed test words. Nothing from the person's own home is read.
import { spawn, spawnSync } from "node:child_process"
import { randomBytes } from "node:crypto"
import fs from "node:fs"
import http from "node:http"
import net from "node:net"
import os from "node:os"
import path from "node:path"

// `node capture.mjs shape <file.json>` prints the file's shape instead: one line per field path
// and type, list items told apart by their role, type and tool. Values (times, slugs, text)
// change between runs; the shape must not.
if (process.argv[2] === "shape") {
  const lines = new Set()
  const walk = (v, at) => {
    if (Array.isArray(v)) return v.forEach(x => walk(x, at + "[" + kind(x) + "]"))
    if (v && typeof v === "object") return Object.entries(v).forEach(([k, x]) => walk(x, at + "." + k))
    lines.add(at + ": " + (v === null ? "null" : typeof v))
  }
  const kind = x => ["role", "type", "tool"].filter(k => typeof x?.[k] === "string" || typeof x?.info?.[k] === "string")
    .map(k => k + "=" + (x[k] ?? x.info[k])).join(",")
  walk(JSON.parse(fs.readFileSync(process.argv[3], "utf8")), "")
  console.log([...lines].sort().join("\n"))
  process.exit(0)
}
const [prefix, out] = process.argv.slice(2).map(p => p && path.resolve(p))
if (!prefix || !out) {
  console.error("usage: node capture.mjs <npm prefix> <out dir>")
  process.exit(2)
}
const bin = path.join(prefix, "node_modules/opencode-darwin-arm64/bin/opencode")
const here = path.dirname(new URL(import.meta.url).pathname)
const root = fs.realpathSync(fs.mkdtempSync(path.join(os.tmpdir(), "rn-oc-")))
const home = path.join(root, "home")
const repo = path.join(root, "repo")
const password = randomBytes(16).toString("hex")

// The model: each user turn takes the next scripted step; everything else gets plain text.
const steps = []
const model = http.createServer(async (req, res) => {
  let data = ""
  for await (const chunk of req) data += chunk
  const body = JSON.parse(data || "{}")
  const tools = body.tools ?? []
  const last = body.messages?.at(-1)
  let delta
  if (tools.length && last?.role === "user" && steps.length) {
    const step = steps.shift()
    if (step.fail) {
      res.writeHead(step.fail, { "content-type": "application/json", ...step.headers })
      return res.end(JSON.stringify({ error: { message: step.message ?? "stub failure" } }))
    }
    if (step.text) delta = { content: step.text }
    else delta = { tool_calls: [{ index: 0, id: "call_" + randomBytes(6).toString("hex"), type: "function",
      function: { name: step.tool, arguments: JSON.stringify(step.args) } }] }
  } else if (!tools.length && /summar/i.test(data)) {
    delta = { content: "Summary: notes.txt was written and checked." }
  } else {
    delta = { content: tools.length ? "Done." : "Stub title" }
  }
  const chunk = (d, finish) => JSON.stringify({ id: "chatcmpl-1", object: "chat.completion.chunk",
    model: "m1", created: 1, choices: [{ index: 0, delta: d, finish_reason: finish }] })
  res.writeHead(200, { "content-type": "text/event-stream" })
  res.write("data: " + chunk({ role: "assistant", ...delta }, null) + "\n\n")
  res.end("data: " + chunk({}, delta.tool_calls ? "tool_calls" : "stop") + "\n\ndata: [DONE]\n\n")
})
const free = () => new Promise(resolve => {
  const s = net.createServer().listen(0, "127.0.0.1", () => {
    const { port } = s.address()
    s.close(() => resolve(port))
  })
})

function sh(cmd, args, opts = {}) {
  const r = spawnSync(cmd, args, { cwd: repo, encoding: "utf8", ...opts })
  if (r.status !== 0 && !opts.allowFail) throw Error(`${cmd} ${args[0]} exited ${r.status}`)
  return r
}

const env = () => ({
  PATH: "/usr/bin:/bin:/usr/sbin:/sbin",
  HOME: home,
  TMPDIR: path.join(root, "tmp"),
  LANG: "en_US.UTF-8",
  OPENCODE_SERVER_PASSWORD: password,
  OPENCODE_DISABLE_AUTOUPDATE: "true",
  OPENCODE_DISABLE_MODELS_FETCH: "true",
  OPENCODE_DISABLE_LSP_DOWNLOAD: "true",
})
const oc = (args, opts) => sh(bin, args, { env: env(), ...opts })

const started = Date.now()
// Key order differs between the API and the export; the values must not.
const canonical = v => JSON.stringify(v, (k, x) =>
  x && typeof x === "object" && !Array.isArray(x) ? Object.fromEntries(Object.entries(x).sort()) : x)

async function main() {
  const version = sh(bin, ["--version"], { env: env(), cwd: root }).stdout.trim()
  for (const d of [repo, path.join(root, "tmp"), path.join(home, ".config/opencode/plugins")])
    fs.mkdirSync(d, { recursive: true })
  sh("git", ["init", "-q"])
  sh("git", ["-c", "user.name=Test", "-c", "user.email=test@example.invalid", "commit", "-qm", "first", "--allow-empty"])
  model.listen(0, "127.0.0.1")
  await new Promise(r => model.once("listening", r))
  const config = path.join(home, ".config/opencode")
  fs.writeFileSync(path.join(config, "opencode.json"), JSON.stringify({
    $schema: "https://opencode.ai/config.json",
    model: "stub/m1", small_model: "stub/m1", enabled_providers: ["stub"],
    autoupdate: false, share: "disabled", permission: "allow",
    provider: { stub: { npm: "@ai-sdk/openai-compatible", name: "stub",
      options: { baseURL: `http://127.0.0.1:${model.address().port}/v1`, apiKey: "stub" },
      models: { m1: { name: "m1", tool_call: true, limit: { context: 200000, output: 1000 } } } } },
  }))
  // The plugin's package, already installed by the script. Without a lock file OpenCode
  // installs it again at every start, which takes a minute or more.
  fs.writeFileSync(path.join(config, "package.json"),
    JSON.stringify({ dependencies: { "@opencode-ai/plugin": version } }))
  fs.copyFileSync(path.join(prefix, "package-lock.json"), path.join(config, "package-lock.json"))
  fs.cpSync(path.join(prefix, "node_modules"), path.join(config, "node_modules"), {
    recursive: true, filter: src => !/node_modules\/opencode-[^/]+$/.test(src) })
  fs.copyFileSync(path.join(here, "probe.js"), path.join(config, "plugins/probe.js"))

  const port = await free()
  const server = spawn(bin, ["serve", "--hostname", "127.0.0.1", "--port", String(port)],
    { cwd: repo, env: env(), stdio: "ignore" })
  const auth = "Basic " + Buffer.from("opencode:" + password).toString("base64")
  const api = async (method, p, body) => {
    for (let i = 0; ; i++) {
      try {
        const r = await fetch(`http://127.0.0.1:${port}${p}`, { method,
          headers: { authorization: auth, "content-type": "application/json" },
          body: body && JSON.stringify(body) })
        const text = await r.text()
        return text ? JSON.parse(text) : null
      } catch (e) {
        if (i > 100) throw e
        await new Promise(r => setTimeout(r, 100))
      }
    }
  }
  const say = async (id, text, agent, script) => {
    console.error(`${((Date.now() - started) / 1000).toFixed(1)}s ${text}`)
    steps.push(...script)
    await api("POST", `/session/${id}/message`, { ...(agent && { agent }), parts: [{ type: "text", text }] })
  }
  const prompt = (id, text, ...script) => say(id, text, undefined, script)
  // Into a file: through a non-blocking pipe (Node's) OpenCode 1.19.6 stops after 16 KiB.
  const exported = id => {
    const file = path.join(root, "export.json")
    const fd = fs.openSync(file, "w")
    try {
      const r = oc(["export", "--pure", id], { allowFail: true, stdio: ["ignore", fd, "pipe"] })
      return { ...r, stdout: fs.readFileSync(file, "utf8") }
    } finally {
      fs.closeSync(fd)
    }
  }
  try {
    const a = (await api("POST", "/session", { title: "basic" })).id
    await prompt(a, "Write the notes.", { tool: "write", args: { filePath: "notes.txt", content: "one\n" } })
    await prompt(a, "Show the notes.", { tool: "bash", args: { command: "cat notes.txt", description: "Show notes" } })
    await prompt(a, "Run the failing check.", { tool: "bash", args: { command: "sh -c 'exit 3'", description: "Fail" } })
    await prompt(a, "Ask a helper.", { tool: "task", args: { description: "Look", prompt: "Look at notes.txt", subagent_type: "explore" } })
    await prompt(a, "This turn fails.", { fail: 400 })
    const basic = exported(a)
    const viaApi = await api("GET", `/session/${a}/message`)
    const same = canonical(viaApi) === canonical(JSON.parse(basic.stdout).messages)
    await api("POST", `/session/${a}/summarize`, { providerID: "stub", modelID: "m1" })
    await prompt(a, "Edit after the summary.", { tool: "edit", args: { filePath: "notes.txt", oldString: "one", newString: "two" } })
    const compacted = exported(a)
    // Plan mode (the plan agent): a task list, then the plan as its answer, then the person
    // switches to the build agent.
    const c = (await api("POST", "/session", { title: "planned" })).id
    await say(c, "List the steps.", "plan", [{ tool: "todowrite", args: { todos: [
      { content: "Write notes.txt", status: "completed", priority: "high" },
      { content: "Check it", status: "in_progress", priority: "medium" },
      { content: "Check it again", status: "pending", priority: "low" },
      { content: "Ask Ana", status: "cancelled", priority: "low" }] } }])
    await say(c, "Plan the notes.", "plan", [{ text: "# Notes\n\n1. Write notes.txt.\n2. Check it." }])
    await say(c, "Go ahead.", "build", [{ tool: "write", args: { filePath: "planned.txt", content: "planned\n" } }])
    const planned = exported(c)
    // A usage limit: the provider answers 429. With a retry-after header OpenCode waits that
    // long before it tries again (the turn is stopped once it says so); without one it tries
    // five more times, up to 30 seconds apart, then the turn fails.
    const limit = "Rate limit reached for requests. Please try again later."
    const d = (await api("POST", "/session", { title: "limited" })).id
    console.error(`${((Date.now() - started) / 1000).toFixed(1)}s Hit the limit.`)
    steps.push({ fail: 429, headers: { "retry-after": "3600" }, message: limit })
    const waiting = api("POST", `/session/${d}/message`, { parts: [{ type: "text", text: "Hit the limit." }] })
    for (let i = 0; !fs.readFileSync(path.join(root, "events"), "utf8").includes(`"session":"${d}","status":"retry"`); i++) {
      if (i > 300) throw Error("OpenCode didn't say it would retry")
      await new Promise(r => setTimeout(r, 100))
    }
    await api("POST", `/session/${d}/abort`)
    await waiting
    steps.length = 0
    await prompt(d, "Hit it again.", ...Array.from({ length: 6 }, () => ({ fail: 429, message: limit })))
    const b = (await api("POST", "/session", { title: "gone" })).id
    await prompt(b, "Say something.")
    await api("DELETE", `/session/${b}`)
    const deleted = exported(b)
    const unknown = exported("ses_0000000000000000000000000")
    const dbPath = oc(["db", "path", "--pure"], { allowFail: true }).stdout.trim()
    const schema = oc(["db", "--pure", "--format", "tsv",
      "SELECT sql FROM sqlite_master WHERE type='table' AND name IN ('session','message','part') ORDER BY name"]).stdout
    const row = oc(["db", "--pure", "--format", "json",
      `SELECT data FROM message WHERE session_id='${a}' ORDER BY time_created, id LIMIT 1`]).stdout

    const last = text => text.replace(/\x1b\[[0-9;]*m/g, "").trim().split("\n").at(-1) ?? ""
    const outcome = (what, r) => `${what}: exit ${r.status}, stdout ${r.stdout.trim() ? "not empty" : "empty"}, stderr ${last(r.stderr).slice(0, 120)}\n`
    fs.mkdirSync(out, { recursive: true })
    const clean = sanitizer()
    const write = (name, text) => fs.writeFileSync(path.join(out, name), clean(text))
    write("version.txt", `${version}\n${process.platform} ${os.arch()} ${os.release()}\n`)
    write("export-basic.json", JSON.stringify(JSON.parse(basic.stdout), null, 2) + "\n")
    write("export-compacted.json", JSON.stringify(JSON.parse(compacted.stdout), null, 2) + "\n")
    write("export-plan.json", JSON.stringify(JSON.parse(planned.stdout), null, 2) + "\n")
    write("export-missing.txt", outcome("deleted", deleted) + outcome("unknown", unknown))
    write("api.txt", `GET /session/:id/message equals export messages: ${same}\n`)
    write("storage.txt", `${dbPath}\n\n${schema.trim()}\n\nfirst message row: ${row.trim()}\n`)
    const events = fs.readFileSync(path.join(root, "events"), "utf8")
    write("events.jsonl", events)
  } finally {
    server.kill()
    model.close()
  }
  fs.rmSync(root, { recursive: true, force: true })
}

// Numbered placeholders for IDs, hashes and times, in order of first appearance, and fixed
// names for the throwaway folders.
function sanitizer() {
  const seen = new Map()
  const name = (kind, key) => {
    const k = kind + ":" + key
    if (!seen.has(k)) seen.set(k, `${kind}_${[...seen.keys()].filter(x => x.startsWith(kind + ":")).length + 1}`)
    return seen.get(k)
  }
  return text => {
    // Times stay numbers in the same order, one second apart.
    const times = [...new Set(text.match(/\b1[0-9]{12}\b/g) ?? [])].sort()
    return text
      .replaceAll(home, "/home").replaceAll(repo, "/repo").replaceAll(root, "/run")
      .replace(/127\.0\.0\.1:\d+/g, "127.0.0.1:PORT")
      .replace(/"date": "[^"]*"/g, '"date": "DATE"')
      .replace(/\b(ses|msg|prt|call)_[A-Za-z0-9]+/g, (m, kind) => name(kind, m))
      .replace(/\b[0-9a-f]{40}\b/g, m => name("hash", m))
      .replace(/\b1[0-9]{12}\b/g, m => String(1700000000000 + 1000 * times.indexOf(m)))
  }
}

main().catch(e => {
  console.error(e.message)
  process.exit(1)
})
