//! The fenced hook has no fallback to the main socket or the spool.
use super::limits::Deadline;
use adapters::{Event, Reply, ToolPath};
use api::local::{FenceConfirm, FenceHook, FenceMessages, FenceMessagesPrinted, FenceReply};
use api::socket::{SocketAnswer, SocketRequest};
use checkpoint::handover;
use rules::{Code, claim::EditVerdict, session::HookEvent};
use std::{
    io::{BufRead, BufReader, Read, Write},
    path::{Path, PathBuf},
    time::Duration,
};

pub fn socket() -> Option<PathBuf> {
    std::env::var_os("RONDUN_FENCE_SOCKET").map(PathBuf::from)
}

/// One request on a connection of its own. `None`: the core didn't answer it.
fn ask(socket: &Path, name: &str, body: Option<serde_json::Value>) -> Option<SocketAnswer> {
    let route = api::routes::route(name)?;
    let request = SocketRequest {
        id: 1,
        method: route.method,
        path: route.path.into(),
        body,
    };
    let (read, mut write) =
        platform::socket::connect_blocking(&platform::CoreAddress::Socket(socket.into())).ok()?;
    let mut bytes = serde_json::to_vec(&request).ok()?;
    bytes.push(b'\n');
    write.write_all(&bytes).ok()?;
    write.flush().ok()?;
    let mut response = Vec::new();
    BufReader::new(read.take(local_core::socket::MAX_LINE as u64))
        .read_until(b'\n', &mut response)
        .ok()?;
    let answer: SocketAnswer = serde_json::from_slice(&response).ok()?;
    (answer.id == request.id).then_some(answer)
}

/// What the core said, unless it refused.
fn reply_in(answer: SocketAnswer) -> Option<FenceReply> {
    if answer.status != 200 {
        return None;
    }
    serde_json::from_value(answer.body).ok()
}

fn request(socket: &Path, name: &str, body: Option<serde_json::Value>) -> Option<FenceReply> {
    reply_in(ask(socket, name, body)?)
}

/// Sends the event. Right after an update the core can still be the one from before
/// `gives_messages`: it can't read a request with the field and records nothing of it. The event
/// goes again without the field, so it counts all the same.
fn send(socket: &Path, mut hook: FenceHook) -> Option<FenceReply> {
    const EVENT: &str = "fence_hook_event";
    let answer = ask(socket, EVENT, Some(serde_json::json!(hook)))?;
    if hook.gives_messages.is_none() || answer.status != Code::BadInput.http_status() {
        return reply_in(answer);
    }
    hook.gives_messages = None;
    request(socket, EVENT, Some(serde_json::json!(hook)))
}

pub fn confirm(socket: PathBuf, root: &Path) -> bool {
    let Ok(restated) = std::fs::read_to_string(root.join(handover::DIR).join(handover::RESTATED))
    else {
        return false;
    };
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let body = serde_json::json!(FenceConfirm { restated });
        let _ = tx.send(request(&socket, "fence_confirm", Some(body)));
    });
    matches!(rx.recv_timeout(Duration::from_secs(2)),Ok(Some(reply)) if reply.verdict.known()==Some(EditVerdict::Allow))
}

pub fn refused() -> Reply {
    Reply {
        verdict: EditVerdict::Refuse,
        reason: Some("The private connection to rondun is unavailable. Try the edit again.".into()),
        context: None,
    }
}

/// What the core said about one event.
#[derive(Default)]
pub struct Recorded {
    pub reply: Reply,
    pub save: bool,
    pub messages: Option<FenceMessages>,
}

/// The event as the core reads it. It says whether the hook gives messages only where the core
/// wouldn't know: a core from before that field refuses it.
fn fence_hook(ev: &Event, paths: Vec<String>) -> FenceHook {
    let mut hook = FenceHook {
        agent: ev.agent.into(),
        external_id: ev.session.clone(),
        event: ev.event.into(),
        reason: ev.pause.map(Into::into),
        attended: ev.attended,
        paths,
        title: ev.title.clone(),
        repeat_key: ev.repeat_key(),
        ran_shell: ev.ran_shell,
        // The reason of an edit goes to the agent that makes it, a subagent too. What waits for
        // the session's own agent the core gives with none.
        carries_context: ev.gives_lines() || (ev.event == HookEvent::BeforeEdit && ev.is_heard()),
        gives_messages: None,
        prompt: ev.prompt.clone(),
    };
    let gives = ev.gives_messages();
    if hook.wants_messages() != gives {
        hook.gives_messages = Some(gives);
    }
    hook
}

pub fn record(socket: &Path, ev: &Event) -> Option<Recorded> {
    let repo = super::resolve_repo(ev, None)?;
    let paths = ev.repo_paths(&ToolPath::new(&repo.root.to_string_lossy()));
    if ev.event == HookEvent::BeforeEdit
        && !paths.is_empty()
        && !paths.iter().all(|p| handover::is_restatement(p))
    {
        let file = repo.root.join(handover::DIR).join(handover::RESTATED);
        if let Ok(restated) = std::fs::read_to_string(file) {
            let _ = request(
                socket,
                "fence_confirm",
                Some(serde_json::json!(FenceConfirm { restated })),
            );
        }
    }
    let answer = send(socket, fence_hook(ev, paths))?;
    let reply = super::record::reply_of(ev.event, Some(answer.verdict.known()?), answer.context);
    Some(Recorded {
        reply,
        save: answer.checkpoint_due,
        // A core from before `gives_messages` gives them at every start and prompt, a subagent's
        // too. Not printed and not reported, they wait again when the time to print them is over.
        messages: answer.messages.filter(|_| ev.gives_messages()),
    })
}

/// The answer with `messages` was printed. The core notes it, asked again until the hook's
/// deadline while it doesn't answer or its store is busy (`super::messages::Messages::printed`).
pub fn printed(socket: &Path, messages: FenceMessages, deadline: &Deadline) {
    let body = serde_json::json!(FenceMessagesPrinted {
        messages: messages.messages,
    });
    let busy = Code::Unavailable.http_status();
    deadline.retry(|| {
        ask(socket, "fence_messages_printed", Some(body.clone())).is_some_and(|a| a.status != busy)
    });
}

pub fn save(socket: &Path) {
    let _ = request(socket, "fence_checkpoint_save", None);
}

#[cfg(test)]
mod tests {
    use super::*;
    use rules::ClosedList;
    use testkit::hooks::sample;

    fn sent(name: &str) -> serde_json::Value {
        let s = sample(name);
        let flag = adapters::Agent::parse(&s.agent_flag).unwrap();
        let env = adapters::Env(&s.env);
        let adapters::Parsed::Event(ev) = adapters::parse(flag, &s.event_arg, &s.input, env) else {
            panic!("{name} is ignored");
        };
        serde_json::json!(fence_hook(&ev, Vec::new()))
    }

    /// The core is told about messages only where it wouldn't know: after a tool on the main
    /// thread. Everywhere else an older core takes the event at once.
    #[test]
    fn the_core_hears_of_messages_only_where_the_event_does_not_say_it() {
        for name in [
            "claude-code/post-tool-batch-write",
            "antigravity/pre-invocation-later",
        ] {
            let hook = sent(name);
            assert_eq!(hook["gives_messages"], true, "{name}: {hook}");
            assert_eq!(hook["carries_context"], true, "{name}: {hook}");
        }
        for (name, carries) in [
            ("claude-code/post-tool-batch-subagent", false),
            ("claude-code/session-start-subagent-compact", false),
            ("codex/user-prompt-submit-review", false),
            ("claude-code/post-tool-use-edit", true),
            ("claude-code/pre-tool-use-edit", true),
            ("claude-code/session-start", true),
            ("claude-code/session-start-compact", true),
            ("claude-code/user-prompt-submit", true),
            ("codex/post-tool-use-bash", true),
            ("codex/user-prompt-submit", true),
            ("codex/user-prompt-submit-ephemeral", true),
            ("antigravity/pre-invocation-later-subagent", true),
        ] {
            let other = sent(name);
            assert!(other.get("gives_messages").is_none(), "{name}: {other}");
            assert_eq!(other["carries_context"], carries, "{name}: {other}");
        }
    }
}
