//! The fenced hook has no fallback to the main socket or the spool.
use adapters::{Event, Reply, ToolPath};
use api::local::{FenceConfirm, FenceHook, FenceMessages, FenceMessagesPrinted, FenceReply};
use api::socket::{SocketAnswer, SocketRequest};
use checkpoint::handover;
use rules::{claim::EditVerdict, session::HookEvent};
use std::{
    io::{BufRead, BufReader, Read, Write},
    path::{Path, PathBuf},
    time::Duration,
};

pub fn socket() -> Option<PathBuf> {
    std::env::var_os("RONDUN_FENCE_SOCKET").map(PathBuf::from)
}

fn request(socket: &Path, name: &str, body: Option<serde_json::Value>) -> Option<FenceReply> {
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
    if answer.id != request.id || answer.status != 200 {
        return None;
    }
    serde_json::from_value(answer.body).ok()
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
    let hook = FenceHook {
        agent: ev.agent.into(),
        external_id: ev.session.clone(),
        event: ev.event.into(),
        reason: ev.pause.map(Into::into),
        attended: ev.attended,
        paths,
        title: ev.title.clone(),
        repeat_key: ev.repeat_key(),
        ran_shell: ev.ran_shell,
        carries_context: adapters::carries_context(ev.agent, ev.dialect, &ev.tool_event),
        gives_messages: None,
        prompt: ev.prompt.clone(),
    };
    let answer = request(socket, "fence_hook_event", Some(serde_json::json!(hook)))?;
    let reply = super::record::reply_of(ev.event, Some(answer.verdict.known()?), answer.context);
    Some(Recorded {
        reply,
        save: answer.checkpoint_due,
        messages: answer.messages,
    })
}

/// The answer with `messages` was printed.
pub fn printed(socket: &Path, messages: FenceMessages) {
    let body = FenceMessagesPrinted {
        messages: messages.messages,
    };
    let _ = request(
        socket,
        "fence_messages_printed",
        Some(serde_json::json!(body)),
    );
}

pub fn save(socket: &Path) {
    let _ = request(socket, "fence_checkpoint_save", None);
}
