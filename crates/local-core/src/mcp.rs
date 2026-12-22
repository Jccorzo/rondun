//! `rondun mcp`: the local MCP server on standard input and output (plan 01, 4.2), with the
//! tools of `api::mcp`.
//!
//! It reads and writes the local store through [`LocalApi`], the same way the socket does, so
//! an agent can claim even with Claude Code's Bash sandbox on: MCP servers run outside that
//! sandbox, and nothing here needs the network or a running core. In a team repository a write
//! is recorded in the outbox and marked waiting; the core sends it.
//!
//! Each tool names the session by its handle (such as `s_7f3k`), because an MCP server isn't told
//! which conversation started it. No tool approves, overrides or takes work from a live session:
//! the tools only map to the routes an agent may call.
//!
//! The protocol is JSON-RPC 2.0, one message per line. Requests are answered whether or not
//! `initialize` came first (the 2026-07-28 specification makes requests stateless).

use crate::local::{ApiCall, LocalApi};
use crate::net::Surface;
use api::mcp::*;
use api::requests::{
    AnswerRequest, ClaimRequest, HandoffPut, MessagePut, NotePut, ReleaseRequest, TakeoverConfirm,
};
use api::routes::{Method, route};
use api::{ErrorBody, SessionHandle};
use rules::{Code, Millis, Refusal};
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};

/// JSON-RPC's error codes.
const PARSE_ERROR: i64 = -32700;
const INVALID_REQUEST: i64 = -32600;
const METHOD_NOT_FOUND: i64 = -32601;
const INVALID_PARAMS: i64 = -32602;

/// Makes ids for new claims, messages, notes and handoffs: the machine makes every id.
pub type NewId = fn() -> String;

/// The MCP server's context.
pub struct Mcp<'a, A: LocalApi> {
    pub api: &'a A,
    pub now: fn() -> Millis,
    pub new_id: NewId,
    /// The folder the tool started this server in. A takeover's handover is in its checkout,
    /// in `.rondun/handoff/`; when that has the stopped agent's `plan.md`, `sync_confirm`
    /// needs a restated plan. `None`: not known.
    pub folder: Option<std::path::PathBuf>,
}

/// Serves until standard input closes.
pub async fn serve<R, W, A>(input: R, mut output: W, mcp: Mcp<'_, A>) -> std::io::Result<()>
where
    R: AsyncRead + Unpin,
    W: AsyncWrite + Unpin,
    A: LocalApi,
{
    let mut lines = BufReader::new(input).lines();
    while let Some(line) = lines.next_line().await? {
        if line.trim().is_empty() {
            continue;
        }
        if let Some(reply) = mcp.handle_line(&line) {
            let mut bytes = serde_json::to_vec(&reply).map_err(std::io::Error::other)?;
            bytes.push(b'\n');
            output.write_all(&bytes).await?;
            output.flush().await?;
        }
    }
    Ok(())
}

// OpenCode 1.19 uses the earlier stdio handshake. Other clients keep the
// current protocol, including clients that send no version.
fn local_protocol(params: &Value) -> &'static str {
    match params["protocolVersion"].as_str() {
        Some("2025-11-25") => "2025-11-25",
        Some("2025-06-18") => "2025-06-18",
        _ => PROTOCOL_VERSION,
    }
}

#[test]
fn opencode_negotiates_stdio_without_changing_the_default() {
    assert_eq!(
        local_protocol(&json!({"protocolVersion":"2025-11-25"})),
        "2025-11-25"
    );
    assert_eq!(local_protocol(&json!({})), PROTOCOL_VERSION);
    assert_eq!(
        local_protocol(&json!({"protocolVersion":"unknown"})),
        PROTOCOL_VERSION
    );
}

fn rpc_error(id: Value, code: i64, message: &str) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
}

fn rpc_result(id: Value, result: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "result": result})
}

/// A tool's answer: the JSON the route gave, or the refusal with its current state.
fn tool_result(status: u16, body: Value) -> Value {
    let is_error = !(200..300).contains(&status);
    json!({
        "content": [{"type": "text", "text": body.to_string()}],
        "structuredContent": body,
        "isError": is_error,
    })
}

fn refusal(r: Refusal) -> (u16, Value) {
    let body = ErrorBody::from_refusal(&r, None);
    (
        body.http_status(),
        serde_json::to_value(body).unwrap_or(Value::Null),
    )
}

/// Leaves the board only the notices its session may act on: those to it, to the item it holds,
/// or to everyone. The board's copy has every session's of this machine's person.
fn only_notices_for(board: &mut Value, s: &crate::local::HandleRef) {
    let me = Some(s.session.as_str());
    // As the board says: the copy names items by the team's ids, not this machine's.
    let held: Vec<String> = board["items"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|i| i["holder"]["session"].as_str() == me)
        .filter_map(|i| i["id"].as_str().map(str::to_owned))
        .collect();
    let Some(notices) = board.get_mut("notices").and_then(Value::as_array_mut) else {
        return;
    };
    notices.retain(
        |n| match (n["to_session"].as_str(), n["to_item"].as_str()) {
            (None, None) => true,
            (to @ Some(_), _) => to == me,
            (None, Some(item)) => held.iter().any(|h| h == item),
        },
    );
}

impl<A: LocalApi> Mcp<'_, A> {
    /// Answers one line. Notifications get no answer.
    pub fn handle_line(&self, line: &str) -> Option<Value> {
        let msg: Value = match serde_json::from_str(line) {
            Ok(v) => v,
            Err(_) => return Some(rpc_error(Value::Null, PARSE_ERROR, "not JSON")),
        };
        let id = msg.get("id").cloned();
        let Some(method) = msg.get("method").and_then(Value::as_str) else {
            return id.map(|id| rpc_error(id, INVALID_REQUEST, "no method"));
        };
        // A notification (no id) never gets an answer.
        let id = id?;
        let params = msg.get("params").cloned().unwrap_or(Value::Null);
        Some(match method {
            "initialize" => rpc_result(
                id,
                json!({
                    "protocolVersion": local_protocol(&params),
                    "capabilities": {"tools": {"listChanged": false}},
                    "serverInfo": {"name": "rondun", "version": api::THIS_VERSION},
                    "instructions": instructions::LOCAL,
                }),
            ),
            "ping" => rpc_result(id, json!({})),
            "tools/list" => rpc_result(id, json!({ "tools": tool_list() })),
            "tools/call" => {
                let name = params.get("name").and_then(Value::as_str).unwrap_or("");
                let args = params.get("arguments").cloned().unwrap_or(json!({}));
                if name == "sync_file_look" {
                    return Some(match self.look(args) {
                        Ok(result) => rpc_result(id, result),
                        Err(message) => rpc_error(id, INVALID_PARAMS, &message),
                    });
                }
                match self.call(name, args) {
                    Ok((status, body)) => rpc_result(id, tool_result(status, body)),
                    Err(message) => rpc_error(id, INVALID_PARAMS, &message),
                }
            }
            _ => rpc_error(id, METHOD_NOT_FOUND, "unknown method"),
        })
    }

    /// Runs one tool. `Err`: the arguments don't fit the tool's input.
    pub fn call(&self, tool: &str, args: Value) -> Result<(u16, Value), String> {
        fn input<T: DeserializeOwned>(args: Value) -> Result<T, String> {
            serde_json::from_value(args).map_err(|e| format!("arguments: {e}"))
        }
        Ok(match tool {
            "sync_board" => {
                let i: BoardInput = input(args)?;
                self.with_session(&i.session, |s| {
                    let (status, mut board) = self.get("board", s, &[], None);
                    only_notices_for(&mut board, s);
                    (status, board)
                })
            }
            "sync_claim" => {
                let i: ClaimInput = input(args)?;
                self.with_session(&i.session, |s| {
                    let Some(item) = self.api.item_by_ref(&s.repository, &i.item).ok().flatten()
                    else {
                        return refusal(Refusal::with_message(
                            Code::NotFound,
                            format!("No item {} in this repository.", i.item),
                        ));
                    };
                    let claim = (self.new_id)();
                    let body = ClaimRequest {
                        item,
                        session: s.session.clone(),
                    };
                    let (status, answer) = self.write("claim", s, &[&claim], &body);
                    if !(200..300).contains(&status) || i.paths.is_empty() {
                        return (status, answer);
                    }
                    let seen = answer
                        .pointer("/claim/paths_version")
                        .and_then(Value::as_i64)
                        .unwrap_or(1);
                    let paths = api::requests::PathsRequest {
                        session: s.session.clone(),
                        paths: i.paths.clone(),
                        seen_version: seen,
                    };
                    self.write("claim_paths", s, &[&claim], &paths)
                })
            }
            "sync_release" => {
                let i: ReleaseInput = input(args)?;
                self.with_session(&i.session, |s| {
                    let Some(claim) = s.claim.clone() else {
                        return refusal(Refusal::with_message(
                            Code::WrongState,
                            "This session holds no item.",
                        ));
                    };
                    let body = ReleaseRequest {
                        session: s.session.clone(),
                    };
                    self.write("claim_release", s, &[claim.as_str()], &body)
                })
            }
            "sync_message" => {
                let i: MessageInput = input(args)?;
                self.with_session(&i.session, |s| {
                    let to_item = match &i.to_item {
                        None => None,
                        Some(r) => match self.api.item_by_ref(&s.repository, r).ok().flatten() {
                            Some(id) => Some(id),
                            None => {
                                return refusal(Refusal::with_message(
                                    Code::NotFound,
                                    format!("No item {r} in this repository."),
                                ));
                            }
                        },
                    };
                    let to_session = match &i.to_session {
                        None => None,
                        Some(h) => match self.api.session_by_handle(h).ok().flatten() {
                            Some(other) if other.repository == s.repository => Some(other.session),
                            _ => {
                                return refusal(Refusal::with_message(
                                    Code::NotFound,
                                    format!("No session {h} in this repository."),
                                ));
                            }
                        },
                    };
                    let due_at = i
                        .due_in_minutes
                        .map(|m| api::Time::from((self.now)() + Millis::minutes(i64::from(m))));
                    let body = MessagePut {
                        kind: i.kind,
                        to_item,
                        to_session,
                        from_session: Some(s.session.clone()),
                        about_item: s.item.clone(),
                        body: i.body.clone(),
                        due_at,
                    };
                    let id = (self.new_id)();
                    self.write("message", s, &[&id], &body)
                })
            }
            "sync_answer" => {
                let i: AnswerInput = input(args)?;
                self.with_session(&i.session, |s| {
                    let body = AnswerRequest {
                        session: Some(s.session.clone()),
                        answer: i.answer.clone(),
                    };
                    self.write("message_answer", s, &[i.message.as_str()], &body)
                })
            }
            "sync_confirm" => {
                let i: ConfirmInput = input(args)?;
                self.with_session(&i.session, |s| {
                    let Some(takeover) = s.takeover.clone() else {
                        return refusal(Refusal::with_message(
                            Code::WrongState,
                            "This session took nothing over.",
                        ));
                    };
                    // The handover had the stopped agent's plan: restating it is required, as
                    // `checkpoint::handover::parse_restated` requires it of restated.md.
                    let plan = i.plan.clone().filter(|p| !p.trim().is_empty());
                    if plan.is_none() && self.handover_has_plan() {
                        return refusal(Refusal::with_message(
                            Code::BadInput,
                            checkpoint::handover::PLAN_MISSING,
                        ));
                    }
                    let body = TakeoverConfirm {
                        session: s.session.clone(),
                        goal: i.goal.clone(),
                        done: i.done.clone(),
                        failed: i.failed.clone(),
                        next: i.next.clone(),
                        test_result: i.test_result.clone(),
                        plan,
                    };
                    self.write("takeover_confirm", s, &[takeover.as_str()], &body)
                })
            }
            "sync_handoff" => {
                let i: HandoffInput = input(args)?;
                self.with_session(&i.session, |s| {
                    let Some(item) = s.item.clone() else {
                        return refusal(Refusal::with_message(
                            Code::WrongState,
                            "This session holds no item to hand off.",
                        ));
                    };
                    let body = HandoffPut {
                        item,
                        session: s.session.clone(),
                        goal: i.goal.clone(),
                        done: i.done.clone(),
                        failed: i.failed.clone(),
                        next: i.next.clone(),
                    };
                    let id = (self.new_id)();
                    self.write("handoff", s, &[&id], &body)
                })
            }
            "sync_suggest_note" => {
                let i: SuggestNoteInput = input(args)?;
                self.with_session(&i.session, |s| {
                    let body = NotePut {
                        session: s.session.clone(),
                        body: i.body.clone(),
                        path: i.path.clone(),
                    };
                    let id = (self.new_id)();
                    self.write("note", s, &[&id], &body)
                })
            }
            "sync_lookup" => {
                let i: LookupInput = input(args)?;
                self.with_session(&i.session, |s| match self.api.lookup(s, &i.query) {
                    Ok(found) => (200, serde_json::to_value(found).unwrap_or(Value::Null)),
                    Err(r) => refusal(r),
                })
            }
            "sync_files_list" | "sync_file_read" | "sync_file_write" | "sync_file_history"
            | "sync_files_search" | "sync_file_get" => {
                use crate::local::FilesCall;
                let call = match tool {
                    "sync_files_list" => FilesCall::List(input(args)?),
                    "sync_file_read" => FilesCall::Read(input(args)?),
                    "sync_file_write" => FilesCall::Write(input(args)?),
                    "sync_files_search" => FilesCall::Search(input(args)?),
                    "sync_file_get" => FilesCall::Get(input(args)?),
                    _ => FilesCall::History(input(args)?),
                };
                let session = match &call {
                    FilesCall::List(i) => i.session.clone(),
                    FilesCall::Read(i) => i.session.clone(),
                    FilesCall::Write(i) => i.session.clone(),
                    FilesCall::History(i) => i.session.clone(),
                    FilesCall::Search(i) => i.session.clone(),
                    FilesCall::Get(i) => i.session.clone(),
                };
                self.with_session(&session, |s| match self.api.files_tool(s, &call) {
                    Ok(v) => (200, v),
                    Err(r) => refusal(r),
                })
            }
            _ => return Err(format!("unknown tool {tool}")),
        })
    }

    /// `sync_file_look`: the answer as any tool's, and the preview, when there is one, as an
    /// image block after the text (`{"type":"image","data":<base64>,"mimeType":"image/jpeg"}`).
    pub fn look(&self, args: Value) -> Result<Value, String> {
        use base64::Engine as _;
        let i: api::project_media::FileLookInput =
            serde_json::from_value(args).map_err(|e| format!("arguments: {e}"))?;
        let mut jpeg = None;
        let (status, body) = self.with_session(&i.session, |s| match self.api.file_look(s, &i) {
            Ok((v, bytes)) => {
                jpeg = bytes;
                (200, v)
            }
            Err(r) => refusal(r),
        });
        let mut result = ToolResult::new(status, body);
        if let Some(bytes) = jpeg {
            result = result.with_image(
                rules::project_media::PREVIEW_MEDIA_TYPE,
                base64::engine::general_purpose::STANDARD.encode(bytes),
            );
        }
        serde_json::to_value(result).map_err(|e| e.to_string())
    }

    fn with_session(
        &self,
        handle: &SessionHandle,
        f: impl FnOnce(&crate::local::HandleRef) -> (u16, Value),
    ) -> (u16, Value) {
        match self.api.session_by_handle(handle) {
            Ok(Some(s)) => f(&s),
            Ok(None) => refusal(Refusal::with_message(
                Code::NotFound,
                format!("No session {handle} on this machine. Use the handle from your briefing."),
            )),
            Err(e) => refusal(Refusal::with_message(Code::NotFound, e.0)),
        }
    }

    /// Whether the handover in this server's checkout has the stopped agent's `plan.md`.
    fn handover_has_plan(&self) -> bool {
        let Some(folder) = &self.folder else {
            return false;
        };
        let top = checkpoint::git::Repo::discover(folder)
            .map(|r| r.top)
            .unwrap_or_else(|_| folder.clone());
        checkpoint::handover::has_plan(&top)
    }

    fn path(&self, name: &str, s: &crate::local::HandleRef, rest: &[&str]) -> (Method, String) {
        let r = route(name).unwrap_or_else(|| panic!("no route {name}"));
        let mut params = vec![s.team.as_str(), s.repository.as_str()];
        params.extend_from_slice(rest);
        (r.method, api::routes::fill(r.path, &params))
    }

    fn get(
        &self,
        name: &str,
        s: &crate::local::HandleRef,
        rest: &[&str],
        query: Option<&str>,
    ) -> (u16, Value) {
        let (method, mut path) = self.path(name, s, rest);
        if let Some(q) = query {
            path.push('?');
            path.push_str(q);
        }
        self.run(method, &path, None)
    }

    fn write<B: serde::Serialize>(
        &self,
        name: &str,
        s: &crate::local::HandleRef,
        rest: &[&str],
        body: &B,
    ) -> (u16, Value) {
        let (method, path) = self.path(name, s, rest);
        let body = serde_json::to_value(body).unwrap_or(Value::Null);
        self.run(method, &path, Some(&body))
    }

    fn run(&self, method: Method, path: &str, body: Option<&Value>) -> (u16, Value) {
        let call = ApiCall {
            method,
            path,
            body,
            surface: Surface::Agent,
        };
        match self.api.answer(&call) {
            Some(a) => (a.status, a.body),
            None => refusal(Refusal::with_message(
                Code::NotFound,
                "The local store can't answer this; it needs the team server.",
            )),
        }
    }
}

/// `tools/list`: every tool with its input schema.
pub fn tool_list() -> Vec<Value> {
    TOOLS
        .iter()
        .map(|t| {
            json!({
                "name": t.name,
                "description": t.description,
                "inputSchema": input_schema(t.name).unwrap_or(json!({"type": "object"})),
            })
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::local::{ApiAnswer, HandleRef, LocalResult};
    use api::RepositoryId;
    use std::sync::Mutex;

    /// A session that accepted a takeover; it records what is written.
    #[derive(Default)]
    struct Taken {
        written: Mutex<Vec<Value>>,
    }

    impl LocalApi for Taken {
        fn answer(&self, call: &ApiCall<'_>) -> Option<ApiAnswer> {
            self.written
                .lock()
                .unwrap()
                .push(call.body.cloned().unwrap_or(Value::Null));
            Some(ApiAnswer {
                status: 200,
                body: json!({}),
            })
        }

        fn session_by_handle(&self, _: &SessionHandle) -> LocalResult<Option<HandleRef>> {
            Ok(Some(HandleRef {
                team: "t1".into(),
                repository: RepositoryId::new("r1"),
                session: api::SessionId::new("s-new"),
                item: None,
                claim: None,
                takeover: Some(api::TakeoverId::new("tk1")),
            }))
        }

        fn item_by_ref(&self, _: &RepositoryId, _: &str) -> LocalResult<Option<api::ItemId>> {
            Ok(None)
        }
    }

    fn confirm(folder: &std::path::Path, plan: Option<&str>) -> (u16, Value, usize) {
        let api = Taken::default();
        let mcp = Mcp {
            api: &api,
            now: || Millis(0),
            new_id: || "id".into(),
            folder: Some(folder.to_path_buf()),
        };
        let mut args = json!({"session": "s_new", "goal": "g", "done": "d", "failed": "",
                              "next": "n", "test_result": "3 passed"});
        if let Some(p) = plan {
            args["plan"] = json!(p);
        }
        let (status, answer) = mcp.call("sync_confirm", args).unwrap();
        let written = api.written.lock().unwrap();
        if let Some(body) = written.first() {
            assert_eq!(body["plan"].as_str(), plan.filter(|p| !p.trim().is_empty()));
        }
        (status, answer, written.len())
    }

    #[test]
    fn sync_confirm_needs_the_plan_when_the_handover_has_one() {
        let dir = std::env::temp_dir().join(format!("rondun-mcp-plan-{}", std::process::id()));
        let handoff = dir.join(checkpoint::handover::DIR);
        std::fs::create_dir_all(&handoff).unwrap();
        // No plan in the handover: the Plan part is optional.
        assert_eq!(confirm(&dir, None).0, 200);
        std::fs::write(handoff.join(checkpoint::handover::PLAN_FILE), "# Plan\n").unwrap();
        for missing in [None, Some("  ")] {
            let (status, answer, written) = confirm(&dir, missing);
            assert_eq!(status, 400, "{answer}");
            assert_eq!(
                answer["error"]["message"],
                checkpoint::handover::PLAN_MISSING
            );
            assert_eq!(written, 0, "nothing is sent");
        }
        assert_eq!(confirm(&dir, Some("Add tests is left.")).0, 200);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
