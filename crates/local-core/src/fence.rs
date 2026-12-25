//! A separate listener per launch. A connection carries one bounded request,
//! never a feed subscription or a request forwarded to the team server.
use crate::stored::StoreLocal;
use api::local::{FenceConfirm, FenceHook, FenceMessages, FenceMessagesPrinted, FenceReply};
use api::socket::{SocketAnswer, SocketRequest};
use checkpoint::{Shelf, Take, handover};
use platform::{CoreAddress, CoreLock, Folders, socket::CoreListener};
use rules::session::HookEvent;
use rules::{Code, Millis, Refusal, claim::EditVerdict, launch::LaunchState};
use std::{
    io,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use store::Launch;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};

pub fn address(folders: &Folders, id: &str) -> PathBuf {
    folders.run().join(format!("fence-{id}.sock"))
}

fn refuse(code: Code) -> Refusal {
    Refusal::new(code)
}
fn unavailable(_: impl std::fmt::Display) -> Refusal {
    refuse(Code::Unavailable)
}
fn store_error(e: store::StoreError) -> Refusal {
    refuse(e.code().unwrap_or(Code::Unavailable))
}

struct Endpoint {
    local: Arc<StoreLocal>,
    shelf: Shelf,
    id: String,
}

impl Endpoint {
    fn running(&self) -> Result<Launch, Refusal> {
        let launch = self
            .local
            .with(|s, now| s.launch(&self.id, now))
            .map_err(store_error)?;
        if launch.state != LaunchState::Running {
            return Err(refuse(Code::NotAllowed));
        }
        Ok(launch)
    }

    fn hook(&self, launch: &Launch, h: FenceHook) -> Result<FenceReply, Refusal> {
        let (takeover, clock) = self
            .local
            .with(|s, now| s.takeover(&launch.takeover, now).map(|t| (t, now)))
            .map_err(store_error)?;
        let from = if launch.session.is_none() {
            self.shelf
                .newest(&takeover.from_session, clock)
                .map(|c| c.seq())
        } else {
            None
        };
        let (answer, now) = self
            .local
            .with(|s, now| s.fenced_event(&launch.id, &h, from, now).map(|a| (a, now)))
            .map_err(store_error)?;
        let mut reply = FenceReply {
            verdict: answer.verdict.unwrap_or(EditVerdict::Allow).into(),
            context: answer.context,
            checkpoint_due: false,
            messages: None,
        };
        if h.event.0 == HookEvent::BeforeEdit
            && rules::takeover::edits_wait_for_confirm(Some(takeover.state))
            && (h.paths.is_empty() || !h.paths.iter().all(|p| handover::is_restatement(p)))
        {
            reply.verdict = EditVerdict::Refuse.into();
            reply.context = Some(handover::confirm_hint());
        }
        if let Some(s) = &answer.session
            && h.wants_messages()
        {
            // An empty line goes between the two.
            let used = reply.context.as_ref().map_or(0, |c| c.chars().count() + 2);
            let room = api::requests::BRIEFING_MAX_CHARS.saturating_sub(used);
            // The event is recorded: when this fails, the messages wait for the next one.
            reply.messages = self
                .local
                .with(|store, now| store.take_messages(&s.id, room, now))
                .ok()
                .flatten()
                .map(|t| FenceMessages {
                    text: t.text,
                    messages: t.messages,
                });
        }
        if let Some(s) = answer.session {
            reply.checkpoint_due = match h.event.0 {
                HookEvent::TurnDone | HookEvent::TurnFailed => true,
                HookEvent::AfterTools => checkpoint::due(
                    self.shelf
                        .newest(&s.id, now)
                        .map(|c| Millis::from(c.facts.saved_at)),
                    now,
                ),
                _ => false,
            };
        }
        Ok(reply)
    }

    fn checkpoint(&self, launch: &Launch, session: &str) -> Result<(), Refusal> {
        let (item, prompts, now) = self
            .local
            .with(|s, now| -> store::Result<_> {
                let t = s.takeover(&launch.takeover, now)?;
                if t.to_session.as_deref() != Some(session) {
                    return Err(refuse(Code::NotAllowed).into());
                }
                let item = s.item(&t.item_id, now)?;
                Ok((
                    checkpoint::facts::ItemRef {
                        id: item.id,
                        number: item.number,
                        title: Some(item.title),
                    },
                    s.prompts(session, now)?,
                    now,
                ))
            })
            .map_err(store_error)?;
        let folder = Path::new(&launch.folder);
        if platform::canonical_path(folder).map_err(unavailable)? != folder {
            return Err(refuse(Code::NotAllowed));
        }
        // Use prompts already recorded by the core. Never read a transcript at
        // a path supplied by the process inside the fence.
        self.shelf
            .take(Take {
                session,
                agent: launch.agent,
                item: Some(item),
                mode: checkpoint::CheckpointMode::Code,
                now,
                folder,
                transcript_path: None,
                hook_prompts: prompts,
                redactor: &checkpoint::redact::Redactor::for_checkout(folder),
                plan: None,
            })
            .map_err(unavailable)?;
        Ok(())
    }

    fn dispatch(&self, req: SocketRequest) -> Result<FenceReply, Refusal> {
        let route = api::routes::find(req.method, &req.path)
            .ok_or_else(|| refuse(Code::NotFound))?
            .route;
        if !matches!(
            route.name,
            "fence_hook_event"
                | "fence_checkpoint_save"
                | "fence_confirm"
                | "fence_messages_printed"
        ) {
            return Err(refuse(Code::NotFound));
        }
        let launch = self.running()?;
        let input = || refuse(Code::BadInput);
        if route.name == "fence_hook_event" {
            let event = serde_json::from_value(req.body.ok_or_else(input)?).map_err(|_| input())?;
            return self.hook(&launch, event);
        }
        let session = launch
            .session
            .as_deref()
            .ok_or_else(|| refuse(Code::NotAllowed))?;
        if route.name == "fence_checkpoint_save" {
            if req.body.is_some() {
                return Err(input());
            }
            self.checkpoint(&launch, session)?;
        } else if route.name == "fence_messages_printed" {
            let printed: FenceMessagesPrinted =
                serde_json::from_value(req.body.ok_or_else(input)?).map_err(|_| input())?;
            self.local
                .with(|s, now| s.messages_printed_by_id(session, &printed.messages, now))
                .map_err(store_error)?;
        } else {
            let confirm: FenceConfirm =
                serde_json::from_value(req.body.ok_or_else(input)?).map_err(|_| input())?;
            let r = handover::parse_restated(
                &confirm.restated,
                handover::has_plan(Path::new(&launch.folder)),
            )
            .map_err(|why| Refusal::with_message(Code::BadInput, why))?;
            let written = store::Restated {
                goal: r.goal,
                done: r.done,
                failed: r.failed,
                next: r.next,
                test_result: r.test_result,
                plan: r.plan,
            };
            self.local
                .with(|s, now| s.confirm_takeover(&launch.takeover, &written, now))
                .map_err(store_error)?;
        }
        Ok(FenceReply {
            verdict: EditVerdict::Allow.into(),
            context: None,
            checkpoint_due: false,
            messages: None,
        })
    }

    fn respond(&self, request: SocketRequest) -> SocketAnswer {
        let id = request.id;
        let (status, body) = match self.dispatch(request) {
            Ok(r) => (200, serde_json::json!(r)),
            Err(r) => (
                r.code.http_status(),
                serde_json::json!(api::ErrorBody::from_refusal(&r, None)),
            ),
        };
        SocketAnswer { id, status, body }
    }
}

async fn serve(endpoint: Arc<Endpoint>, mut listener: CoreListener, path: PathBuf) {
    let mut tasks = tokio::task::JoinSet::new();
    let mut tick = tokio::time::interval(Duration::from_secs(1));
    loop {
        tokio::select! {
            _=tick.tick()=>if endpoint.running().is_err(){break;},
            _=tasks.join_next(),if !tasks.is_empty()=>{},
            stream=listener.accept(),if tasks.len()<8=>{
                let Ok(mut stream)=stream else {break};
                let endpoint=endpoint.clone();
                tasks.spawn(async move {
                    let mut line=Vec::new();
                    let cap=crate::socket::MAX_LINE;
                    let mut reader=BufReader::new((&mut stream).take((cap+1) as u64));
                    let read=reader.read_until(b'\n',&mut line);
                    if !matches!(tokio::time::timeout(Duration::from_secs(2),read).await,Ok(Ok(n)) if n<=cap) || !line.ends_with(b"\n") {return;}
                    let Ok(req)=serde_json::from_slice(&line) else{return};
                    let Ok(answer)=tokio::task::spawn_blocking(move ||endpoint.respond(req)).await else{return};
                    let Ok(mut bytes)=serde_json::to_vec(&answer) else{return};
                    bytes.push(b'\n');
                    let _=tokio::time::timeout(Duration::from_secs(2),stream.write_all(&bytes)).await;
                });
            }
        }
    }
    drop(listener);
    let _ = std::fs::remove_file(path);
}

/// Bind before handing a tool its socket name. Only the core holds the lock.
pub fn listen(
    local: Arc<StoreLocal>,
    folders: &Folders,
    lock: &CoreLock,
    launch: &Launch,
) -> io::Result<()> {
    let path = address(folders, &launch.id);
    if !api::is_uuid(&launch.id)
        || Path::new(&launch.socket) != path
        || launch.state != LaunchState::Running
    {
        return Err(io::Error::other("Invalid fence socket."));
    }
    let listener = CoreListener::bind(&CoreAddress::Socket(path.clone()), lock)?;
    serve_bound(local, folders, launch, listener);
    Ok(())
}

/// The command has already bound this launch's unique socket for its probe.
pub fn serve_bound(
    local: Arc<StoreLocal>,
    folders: &Folders,
    launch: &Launch,
    listener: CoreListener,
) {
    let path = address(folders, &launch.id);
    let endpoint = Arc::new(Endpoint {
        local,
        shelf: Shelf::new(folders.checkpoints()),
        id: launch.id.clone(),
    });
    tokio::spawn(serve(endpoint, listener, path));
}

pub(crate) fn restart(
    local: Arc<StoreLocal>,
    folders: &Folders,
    lock: &CoreLock,
) -> io::Result<()> {
    let launches = local
        .with(|s, now| s.running_launches(now))
        .map_err(io::Error::other)?;
    for entry in std::fs::read_dir(folders.run())? {
        let path = entry?.path();
        if let Some(id) = path
            .file_name()
            .and_then(|n| n.to_str())
            .and_then(|n| n.strip_prefix("fence-"))
            .and_then(|n| n.strip_suffix(".sock"))
            && api::is_uuid(id)
            && platform::socket::stale_socket(&path)
            && !launches.iter().any(|l| l.id == id)
        {
            std::fs::remove_file(path)?;
        }
    }
    for launch in launches {
        let path = address(folders, &launch.id);
        if !path.exists() || platform::socket::stale_socket(&path) {
            listen(local.clone(), folders, lock, &launch)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::daemon::system_now;
    use rules::{launch::LaunchMove, session::Agent, takeover::TakeoverReason};
    use std::{fs, process::Command};

    fn request(path: &str) -> SocketRequest {
        SocketRequest {
            id: 1,
            method: api::Method::Post,
            path: path.into(),
            body: None,
        }
    }

    #[tokio::test]
    async fn a_core_restart_removes_sockets_of_ended_launches() {
        if platform::Os::current() == platform::Os::Windows {
            return;
        }
        let root = Path::new("/tmp").join(format!("rn-{}", &store::new_id()[..12]));
        fs::create_dir(&root).unwrap();
        let vars = platform::Vars {
            rondun_home: Some(root.clone()),
            user_id: Some("test".into()),
            ..Default::default()
        };
        let folders = Folders::resolve(platform::Os::current(), &vars).unwrap();
        folders.create().unwrap();
        let local = Arc::new(StoreLocal::new(
            store::Store::open_in_memory().unwrap(),
            system_now,
        ));
        let lock = CoreLock::try_acquire(&folders).unwrap().unwrap();
        let path = address(&folders, &store::new_id());
        drop(CoreListener::bind_new(&path).unwrap());
        let other = address(&folders, &store::new_id());
        fs::write(&other, []).unwrap();
        restart(local, &folders, &lock).unwrap();
        assert!(!path.exists() && other.exists());
        drop(lock);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn the_fence_socket_answers_no_board() {
        let endpoint = Endpoint {
            local: Arc::new(StoreLocal::new(
                store::Store::open_in_memory().unwrap(),
                system_now,
            )),
            shelf: Shelf::new("unused"),
            id: store::new_id(),
        };
        for route in api::ROUTES.iter().filter(|r| !r.name.starts_with("fence_")) {
            let mut req = request(route.path);
            req.method = route.method;
            assert_eq!(endpoint.respond(req).status, 404, "{}", route.name);
        }
    }

    #[test]
    fn the_core_gives_messages_and_saves_a_checkpoint_through_the_socket() {
        let root = std::env::temp_dir().join(store::new_id());
        let work = root.join("work");
        fs::create_dir_all(&work).unwrap();
        let work = platform::canonical_path(&work).unwrap();
        let git = |args: &[&str]| {
            assert!(
                Command::new("git")
                    .current_dir(&work)
                    .args(args)
                    .status()
                    .unwrap()
                    .success()
            )
        };
        git(&["init", "-q"]);
        git(&[
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.invalid",
            "commit",
            "-qm",
            "first",
            "--allow-empty",
        ]);
        fs::write(work.join("change.txt"), "unsaved").unwrap();
        let now = system_now();
        let mut db = store::Store::open_in_memory().unwrap();
        let edit = store::Event {
            root_key: "path:/repo".into(),
            repository_name: "repo".into(),
            agent: Agent::ClaudeCode.into(),
            external_id: "old".into(),
            parent_id: None,
            event: HookEvent::AfterTools.into(),
            reason: None,
            attended: None,
            at: now.0,
            seq: 1,
            paths: vec!["change.txt".into()],
            tool_digests: vec![],
            title: None,
            repeat_key: None,
            ran_shell: false,
            carries_context: true,
            takes_waiting: true,
            transcript_path: None,
            prompt: None,
            folder: None,
            limit_resets_at: None,
            tool: None,
        };
        let answer = db.apply_event(&edit, now).unwrap();
        let offer = db
            .offer_takeover(
                &answer.item.unwrap(),
                &answer.session.unwrap().id,
                TakeoverReason::Person,
                now,
            )
            .unwrap();
        let id = store::new_id();
        db.prepare_launch(
            &id,
            &offer.id,
            Agent::Codex,
            work.to_str().unwrap(),
            "private",
            now,
        )
        .unwrap();
        db.move_launch(&id, LaunchMove::Start, now).unwrap();
        let endpoint = Endpoint {
            local: Arc::new(StoreLocal::new(db, system_now)),
            shelf: Shelf::new(root.join("shelf")),
            id,
        };
        let mut start = request("/v0/local/fence/hook");
        start.body = Some(
            serde_json::json!({"agent":"codex","external_id":"next","event":"start","paths":[],"ran_shell":false,"carries_context":true}),
        );
        assert_eq!(endpoint.respond(start).status, 200);
        let session = endpoint.running().unwrap().session.unwrap();
        // The hook says it when it gives messages after a tool, and when it gives none at a start.
        let message = serde_json::from_value(serde_json::json!({
            "id": "m-1", "kind": "notice", "word": "sent", "to_session": session,
            "body": "The tests moved.", "created_at": now.0, "actions": []}))
        .unwrap();
        let saved = endpoint
            .local
            .with(|s, t| s.save_messages(&session, &[message], &[], t));
        saved.unwrap();
        let given = |event: &str, gives: Option<bool>| {
            let mut tool = request("/v0/local/fence/hook");
            let mut body = serde_json::json!({"agent":"codex","external_id":"next","event":event,"paths":[],"ran_shell":false,"carries_context":true});
            if let Some(gives) = gives {
                body["gives_messages"] = gives.into();
            }
            tool.body = Some(body);
            let answer = endpoint.respond(tool);
            assert_eq!(answer.status, 200, "{:?}", answer.body);
            answer.body["messages"]["messages"].clone()
        };
        for (event, gives) in [
            ("after_tools", None),
            ("after_tools", Some(false)),
            ("start", Some(false)),
            ("prompt", Some(false)),
        ] {
            assert!(given(event, gives).is_null(), "{event} {gives:?}");
        }
        let taken = given("after_tools", Some(true));
        assert_eq!(taken, serde_json::json!(["m-1"]));
        // An edit may be a subagent's, which the hook doesn't say. It leaves what waits for the
        // session's own agent.
        let waits = |s: &mut store::Store, t| {
            s.settle_save_nudge(&session, None, Some("Save the plan."), t)
        };
        endpoint.local.with(waits).unwrap();
        let said = |event: &str| {
            let mut tool = request("/v0/local/fence/hook");
            tool.body = Some(
                serde_json::json!({"agent":"codex","external_id":"next","event":event,
                "paths":["a.rs"],"ran_shell":false,"carries_context":true}),
            );
            endpoint.respond(tool).body["context"].clone()
        };
        let reason = said("before_edit").to_string();
        assert!(!reason.contains("Save the plan."), "{reason}");
        assert_eq!(said("after_tools"), "Save the plan.");
        let result = endpoint.respond(request("/v0/local/fence/checkpoint"));
        assert_eq!(result.status, 200, "{:?}", result.body);
        assert!(endpoint.shelf.newest(&session, system_now()).is_some());
        // Git's object files are read-only, which some Windows won't delete as they are.
        platform::remove_tree(root).unwrap();
    }
}
