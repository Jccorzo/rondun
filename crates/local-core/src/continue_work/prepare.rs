//! A command and a click select work differently. Both restore it and write the same handover.
use super::*;
use crate::config::SignIn;
use checkpoint::facts::Facts;
use rules::repository::Home;

pub enum Source<'a> {
    Click(&'a str),
    Command {
        repo: &'a Repo,
        team: Option<&'a store::RepositoryRow>,
        item: Option<String>,
    },
}

pub struct Request<'a> {
    pub source: Source<'a>,
    pub here: bool,
    pub worktree: Option<String>,
    /// None prints instructions without checking for an installation or starting anything.
    pub start: Option<Agent>,
    /// The arguments of the model and the effort the person chose for the start, from
    /// `rules::launch::choice_args`. Empty: the tool's own setting.
    pub chosen: Vec<String>,
}

pub struct Prepared {
    pub folder: PathBuf,
    pub session: String,
    pub seq: i64,
    pub team: bool,
    pub restored: bool,
    pub prompt: String,
    pub takeover: Option<String>,
    pub command: Option<launch::Launch>,
    pub launch: Option<LaunchId>,
}

struct Work {
    facts: Facts,
    repo: Repo,
    repository: Option<String>,
    bundle: PathBuf,
    plan: Option<String>,
    conversation: Result<transcript::Transcript, String>,
    takeover: Option<String>,
    restore: bool,
    team: bool,
}

fn wrong(s: impl Into<String>) -> Refusal {
    Refusal::with_message(Code::BadInput, s.into())
}
fn failed(e: impl std::fmt::Display) -> Refusal {
    Refusal::with_message(Code::Unavailable, e.to_string())
}

fn reason(kind: Option<StopKind>) -> TakeoverReason {
    match kind {
        Some(StopKind::Limit | StopKind::Billing) => TakeoverReason::Limit,
        Some(StopKind::LeaseRanOut) => TakeoverReason::Expired,
        _ => TakeoverReason::Person,
    }
}

fn checkout(
    local: &StoreLocal,
    row: &store::SessionRow,
    saved: Option<&Saved>,
) -> Result<Repo, Refusal> {
    saved
        .and_then(|v| Repo::discover(Path::new(&v.facts.folder)).ok())
        .or_else(|| {
            local
                .with(|s, t| s.checkouts(&row.repository_id, t))
                .ok()?
                .into_iter()
                .find_map(|p| Repo::discover(Path::new(&p)).ok())
        })
        .ok_or_else(|| failed("The repository folder for this session could not be found on disk."))
}

fn local_work(
    local: &StoreLocal,
    saved: Saved,
    repo: Repo,
    row: Option<&store::SessionRow>,
    click: bool,
    req: &Request<'_>,
) -> Result<Work, Refusal> {
    let f = &saved.facts;
    let kind = row.and_then(|r| rules::stop::stop_of(r.word, r.pause_reason));
    let takeover = local
        .with(|s, t| {
            let item = if row.is_some_and(|r| r.state.is_open()) {
                Some(s.ensure_session_item(&f.session, t)?)
            } else {
                f.item.as_ref().map(|i| i.id.clone())
            };
            let Some(id) = item else { return Ok(None) };
            match s.offer_takeover(&id, &f.session, reason(kind), t) {
                Ok(offer) => Ok(Some(offer.id)),
                Err(e) if !click && e.code() == Some(Code::WrongState) => Ok(None),
                Err(e) => Err(e),
            }
        })
        .map_err(store_refusal)?;
    let folder_live = Path::new(&f.folder).is_dir();
    let other_working = folder_live
        && row.is_some_and(|r| {
            local.with(|s, t| {
                s.open_sessions(&r.repository_id, t)
                    .unwrap_or_default()
                    .into_iter()
                    .any(|other| other.id != r.id && other.word == SessionWord::Working)
            })
        });
    // Continue in-place in the live folder whenever the stopped/idle session has no active editor
    // competing for it. Only spin up a sibling worktree when another session is actively Working,
    // a worktree path was explicitly requested, or the original folder is missing.
    let restore = req.worktree.is_some()
        || (!req.here
            && (row.is_some_and(|r| r.word == SessionWord::Working)
                || other_working
                || !folder_live));
    let conversation = match (&f.transcript, Agent::parse(&f.agent)) {
        (Some(path), Some(agent)) => transcript::read(agent, Path::new(path)),
        _ => Err(f
            .conversation_note
            .clone()
            .unwrap_or_else(|| "no conversation file was recorded".into())),
    };
    Ok(Work {
        bundle: saved.bundle(),
        plan: saved.plan(),
        conversation,
        repo,
        repository: row.map(|r| r.repository_id.clone()),
        facts: saved.facts,
        takeover,
        restore,
        team: false,
    })
}

pub fn prepare(
    local: &StoreLocal,
    folders: &Folders,
    sign_in: &SignIn,
    req: Request<'_>,
    now: Millis,
) -> Result<Prepared, Refusal> {
    let shelf = Shelf::new(folders.checkpoints());
    let work = match &req.source {
        Source::Command { repo, team, item } => {
            let list = of_this_repository(&shelf, repo, now);
            if let Some(row) = team {
                let wanted = item
                    .clone()
                    .or_else(|| list.first()?.facts.item.as_ref().map(|i| i.id.clone()))
                    .ok_or_else(|| wrong("name the item to continue, such as 42"))?;
                team_work(
                    local,
                    sign_in,
                    row,
                    repo,
                    TeamTarget::Command(&wanted),
                    &shelf,
                )?
            } else {
                let saved = match item {
                    None => list
                        .into_iter()
                        .next()
                        .ok_or_else(|| wrong("no saved work in this repository"))?,
                    Some(wanted) => list
                        .into_iter()
                        .find(|s| {
                            let same = |i: &ItemRef| {
                                i.id == *wanted
                                    || i.number.is_some_and(|n| {
                                        n.to_string() == wanted.trim_start_matches('#')
                                    })
                            };
                            s.facts.session == *wanted
                                || s.facts.item.as_ref().is_some_and(same)
                                || local
                                    .try_with(|db, t| held_item(db, &s.facts.session, t))
                                    .ok()
                                    .flatten()
                                    .as_ref()
                                    .is_some_and(same)
                        })
                        .ok_or_else(|| {
                            wrong(format!(
                                "no saved work for item or session {wanted} in this repository"
                            ))
                        })?,
                };
                let row = local.with(|s, t| s.session(&saved.facts.session, t)).ok();
                local_work(local, saved, (*repo).clone(), row.as_ref(), false, &req)?
            }
        }
        Source::Click(session_id) => {
            let session_id = *session_id;
            let row = local
                .with(|s, t| s.session(session_id, t))
                .map_err(store_refusal)?;
            if !row.state.is_open() {
                return Err(Refusal::with_message(
                    Code::WrongState,
                    "This session has already ended or been continued.",
                ));
            }
            let repository = local
                .with(|s, t| s.repository(&row.repository_id, t))
                .map_err(store_refusal)?;
            let saved = shelf.newest(session_id, now);
            if repository.home == Home::Team {
                let repo = checkout(local, &row, saved.as_ref())?;
                let wanted = local
                    .with(|s, t| s.continue_item(session_id, t))
                    .map_err(store_refusal)?
                    .or_else(|| Some(saved.as_ref()?.facts.item.as_ref()?.id.clone()))
                    .ok_or_else(|| wrong("This session has no team item."))?;
                team_work(
                    local,
                    sign_in,
                    &repository,
                    &repo,
                    TeamTarget::Click {
                        item: &wanted,
                        row: &row,
                        saved: saved.as_ref(),
                        request: &req,
                    },
                    &shelf,
                )?
            } else {
                let saved = match saved {
                    Some(saved) => saved,
                    None => fallback_checkpoint(local, &shelf, &row, now)?,
                };
                let repo = checkout(local, &row, Some(&saved))?;
                local_work(local, saved, repo, Some(&row), true, &req)?
            }
        }
    };
    if matches!(req.source, Source::Click(_)) && work.takeover.is_none() {
        return Err(Refusal::new(Code::WrongState));
    }
    let f = &work.facts;
    let (folder, drift) = if work.restore {
        let base = f
            .code
            .base
            .as_deref()
            .ok_or_else(|| wrong("the saved work has no base commit"))?;
        let (default, branch) = unique_worktree(&work.repo, &f.session, f.seq);
        if req.here {
            restore::into_folder(&work.repo.top, &work.bundle, base, &branch).map_err(wrong)?;
            (work.repo.top.clone(), Some(Vec::new()))
        } else {
            let path = req
                .worktree
                .filter(|p| !p.is_empty())
                .map(PathBuf::from)
                .unwrap_or(default);
            restore::into_worktree(&work.repo.top, &work.bundle, base, &path, &branch)
                .map_err(failed)?;
            (platform::canonical_path(&path).map_err(failed)?, None)
        }
    } else {
        let raw = PathBuf::from(&f.folder);
        let path = platform::canonical_path(&raw).unwrap_or(raw);
        let scratch = shelf.root().join(format!(".continue-{}", store::new_id()));
        let drift = restore::drift(&path, &scratch, &work.bundle).map_err(failed)?;
        (path, Some(drift))
    };
    let (live_plan_path, live_plan) = live_plan(
        local,
        folders,
        work.repository.as_deref(),
        &f.session,
        &folder,
    );
    let plan = work.plan.or(live_plan);
    let h = handover::build(
        &handover::Context {
            facts: f,
            conversation: work.conversation,
            drift,
            folder: &folder,
            plan: plan.as_deref(),
            live_plan_path: live_plan_path.as_deref(),
        },
        &Redactor::for_checkout(&folder),
    );
    handover::write(&folder, &h).map_err(failed)?;
    let mut launch = None;
    let mut command = None;
    if let Some(agent) = req.start {
        let exe = find_executable(agent).ok_or_else(|| {
            Refusal::with_message(
                Code::NotAllowed,
                format!(
                    "{} was not found on this computer. Use --print for manual instructions.",
                    agent.label()
                ),
            )
        })?;
        command = Some(
            launch::direct(
                agent,
                &folder,
                &h.prompt,
                work.takeover.as_deref().unwrap_or_default(),
                &req.chosen,
                exe.parent(),
            )
            .map_err(failed)?,
        );
        if let Some(offer) = &work.takeover {
            let id = store::new_id();
            local
                .with(|s, t| {
                    s.prepare_direct_launch(&id, offer, agent, &folder.to_string_lossy(), t)?;
                    s.move_launch(&id, LaunchMove::Start, t)
                })
                .map_err(store_refusal)?;
            launch = Some(LaunchId::new(id));
        }
    }
    Ok(Prepared {
        folder,
        session: f.session.clone(),
        seq: f.seq,
        team: work.team,
        restored: work.restore,
        prompt: h.prompt,
        takeover: work.takeover,
        command,
        launch,
    })
}
/// Mirrors the project's shared docs and plans into `<folder>/.rondun/files/<project>/`, so a
/// handover or a review can point at the session's live plan file. Returns that file's path
/// from the folder, or its full path when it is in another project, where this repository's
/// agents don't write (`handover::Context::live_plan_path`); and the plan's text.
pub(super) fn live_plan(
    local: &StoreLocal,
    folders: &Folders,
    repository: Option<&str>,
    session: &str,
    folder: &Path,
) -> (Option<String>, Option<String>) {
    use crate::files::{cloud::FILES_DIR, folder_of, mirror, views};
    let mirror = repository.and_then(|repository| {
        local
            .try_with(|s, t| {
                mirror::sync_checkout_for_repository(s, folders, repository, folder, t)
            })
            .ok()
            .flatten()
    });
    let Ok(read) = local.with(|s, t| views::session_plan(s, folders, session, t)) else {
        return (None, None);
    };
    let plan = read(folders);
    let own = repository.and_then(|r| local.with(|s, _| s.project_of(r)).ok().flatten());
    let path = plan
        .project
        .zip(plan.file_path)
        .and_then(|(project, path)| {
            if own.is_some_and(|own| own.id == project.as_str()) {
                let copy = mirror.as_ref()?.project_dir.file_name()?.to_str()?;
                Some(format!(
                    "{FILES_DIR}/{copy}/{}",
                    path.trim_start_matches('/')
                ))
            } else {
                let project = local.with(|s, _| s.project(project.as_str())).ok()?;
                let full = folder_of(folders, &project).join(path);
                Some(full.to_string_lossy().into_owned())
            }
        });
    (path, plan.markdown)
}

/// The checkpoints of this repository, any of its worktrees, newest first.
pub fn of_this_repository(shelf: &Shelf, repo: &Repo, now: Millis) -> Vec<Saved> {
    shelf
        .newest_of_each(now)
        .into_iter()
        .filter(|s| {
            Repo::discover(Path::new(&s.facts.folder))
                .map(|r| r.common_dir == repo.common_dir)
                .unwrap_or(false)
        })
        .collect()
}

/// The item the session holds in the store, if any.
pub fn held_item(store: &mut store::Store, session: &str, now: Millis) -> Option<ItemRef> {
    let claim = store.held_claim(session, now).ok()??;
    let item = store.item(&claim.item_id, now).ok()?;
    Some(ItemRef {
        id: item.id,
        number: item.number,
        title: Some(item.title),
    })
}

enum TeamTarget<'a> {
    Command(&'a str),
    Click {
        item: &'a str,
        row: &'a store::SessionRow,
        saved: Option<&'a Saved>,
        request: &'a Request<'a>,
    },
}

/// Called on a blocking worker in the core or from the synchronous command.
/// Keep the store unlocked while the runtime downloads the bundle.
fn team_work(
    local: &StoreLocal,
    sign_in: &SignIn,
    row: &store::RepositoryRow,
    repo: &Repo,
    target: TeamTarget<'_>,
    shelf: &Shelf,
) -> Result<Work, Refusal> {
    use crate::net::Reply;
    use api::requests::{One, TakeoverOffer};
    use api::views::TakeoverView;
    let (wanted, reason) = match target {
        TeamTarget::Command(item) => (item, TakeoverReason::Person),
        TeamTarget::Click { item, row, .. } => (
            item,
            reason(rules::stop::stop_of(row.word, row.pause_reason)),
        ),
    };

    // An item this machine never saw comes from the copy of the team's board.
    let item = local
        .with(|store, now| store.team_item(&row.id, wanted, now))
        .map_err(|_| wrong(format!("no item {wanted} in this repository")))?;
    let shared = local
        .with(|store, now| store.shared_id(&row.id, &item.id, now))
        .map_err(store_refusal)?
        .unwrap_or_else(|| item.id.clone());
    let (Some(team), Some(team_repo)) = (&row.team_id, &row.team_repository_id) else {
        return Err(wrong("this repository's join isn't finished yet"));
    };
    let server = sign_in.server()?;
    let runtime = tokio::runtime::Handle::try_current().map_err(failed)?;
    // The offer. Nobody holding the item leaves nothing to take over: the code still comes.
    let id = store::new_id();
    let offer = TakeoverOffer {
        item: api::ItemId::new(&shared),
        reason: api::Word(reason),
    };
    let params = [team.as_str(), team_repo.as_str(), id.as_str()];
    let offered: Option<TakeoverView> = match runtime.block_on(
        server.route::<_, One<TakeoverView>>("takeover_offer", &params, None, Some(&offer)),
    ) {
        Reply::Done { answer, .. } => Some(answer.view),
        Reply::Refused { body, .. } if body.error.code.known() == Some(rules::Code::WrongState) => {
            None
        }
        Reply::Refused { body, .. } | Reply::NotMember(body) | Reply::UpdateRequired(body) => {
            let code = body.error.code.known();
            return Err(Refusal::with_message(
                code.unwrap_or(Code::Unavailable),
                format!("the team refused the takeover: {}", body.error.message),
            ));
        }
        Reply::SignedOut => return Err(wrong("this machine was signed out: sign in again")),
        Reply::NoAnswer(why) => {
            return Err(failed(format!("the team server didn't answer: {why}")));
        }
    };

    // A stop can create a local claim after the server has closed the session.
    // Without a server holder there is no takeover and the item may have no saved work.
    // Only a click identifies the exact local session whose work can be continued.
    if offered.is_none()
        && let TeamTarget::Click {
            row,
            saved: Some(saved),
            request,
            ..
        } = target
    {
        return local_work(local, saved.clone(), repo.clone(), Some(row), true, request);
    }

    // The newest saved work of the item, opened.
    let incoming = runtime
        .block_on(crate::upload::download(
            server,
            team,
            team_repo,
            &api::ItemId::new(&shared),
        ))
        .map_err(|e| failed(format!("the saved work couldn't be read: {e:?}")))?
        .ok_or_else(|| wrong(format!("the team has no saved work for item {wanted}")))?;
    let mut facts: checkpoint::facts::Facts = serde_json::from_value(incoming.facts.clone())
        .map_err(|e| failed(format!("the saved work's facts: {e}")))?;
    // The facts name the item by the team's id; this machine knows it by its own.
    if let Some(i) = &mut facts.item {
        i.id = item.id.clone();
        i.number = item.number;
        i.title = Some(item.title.clone());
    }
    let session = incoming.checkpoint.session.as_str().to_owned();
    let seq = incoming.checkpoint.seq;
    let file = |name: &str| incoming.files.iter().find(|f| f.name == name);
    let bundle = file(checkpoint::capture::BUNDLE_FILE)
        .ok_or_else(|| failed("the saved work has no code bundle"))?;

    if !api::is_uuid(&session) {
        return Err(wrong("Invalid team session id."));
    }
    let dir = shelf.root().join(".incoming").join(format!(
        "{}-{seq}",
        session.chars().take(8).collect::<String>()
    ));
    std::fs::create_dir_all(&dir).map_err(failed)?;
    let bundle_path = dir.join(checkpoint::capture::BUNDLE_FILE);
    platform::replace_file(&bundle_path, &bundle.bytes).map_err(failed)?;
    // The plan travels in every sharing mode.
    let plan =
        file(checkpoint::shelf::PLAN_FILE).map(|f| String::from_utf8_lossy(&f.bytes).into_owned());
    let conversation = conversation_of(&incoming.files, &mut facts).map_err(failed)?;

    // The offer, recorded for this machine's hooks.
    if let Some(t) = &offered {
        local
            .with(|store, now| {
                store.record_team_offer(
                    t.id.as_str(),
                    &item.id,
                    t.from_session.as_str(),
                    t.reason.known().unwrap_or(TakeoverReason::Person),
                    Millis(t.offered_until.0),
                    now,
                )
            })
            .map_err(store_refusal)?;
    }

    facts.session = session;
    facts.seq = seq;
    Ok(Work {
        facts,
        repo: repo.clone(),
        repository: Some(row.id.clone()),
        bundle: bundle_path,
        plan,
        conversation,
        takeover: offered.map(|t| t.id.0),
        restore: true,
        team: true,
    })
}

/// What a teammate's saved work adds to its facts: the person's requests, which a `requests`
/// checkpoint carries in their own file and not in the facts, and the conversation when the team
/// stores it (`Err` inside says why there is none). `Err`: a file that came is damaged.
fn conversation_of(
    files: &[crate::upload::PlainFile],
    facts: &mut Facts,
) -> Result<Result<transcript::Transcript, String>, String> {
    let file = |name: &str| files.iter().find(|f| f.name == name);
    let requests = file(rules::checkpoint::REQUESTS_FILE);
    if let Some(f) = requests {
        facts.user_messages = checkpoint::requests::from_team(&f.bytes)?.user_messages;
    }
    let requests_mode =
        facts.mode == rules::ClosedList::as_str(rules::checkpoint::CheckpointMode::Requests);
    Ok(match file(checkpoint::shelf::CONVERSATION_FILE) {
        Some(f) => transcript::from_team(&f.bytes),
        None if requests.is_some() || requests_mode => {
            Err("this team stores the person's requests, not the whole conversation".into())
        }
        None => Err(facts
            .conversation_note
            .clone()
            .unwrap_or_else(|| "this team stores code only, not conversations".into())),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::upload::PlainFile;
    use checkpoint::CheckpointMode;
    use checkpoint::redact::Redactor;

    fn saved() -> Facts {
        checkpoint::facts::build(checkpoint::facts::Inputs {
            session: "s1",
            seq: 1,
            agent: rules::session::Agent::ClaudeCode,
            item: None,
            mode: CheckpointMode::Conversation,
            now: Millis(5),
            folder: Path::new("/nowhere"),
            code: checkpoint::capture::CodeFacts {
                base: None,
                branch: None,
                tree: "t".into(),
                commit: "c".into(),
                prerequisites: vec![],
                unpushed: vec![],
                changed: vec![],
                left_out: vec![],
                bundle_bytes: 1,
                bundle_sha256: "s".into(),
                over_limit: false,
            },
            code_same_as: None,
            transcript_path: None,
            hook_prompts: vec!["Fix the login page.".into(), "Keep the old API.".into()],
        })
    }

    /// A takeover on another machine got the code and none of what the person asked: the
    /// requirements that lived only in their messages were lost. A `requests` checkpoint
    /// brings every message back into the facts the handover is written from.
    #[test]
    fn a_requests_checkpoint_gives_the_next_agent_every_message() {
        let f = saved();
        let r = Redactor::new();
        let files = vec![PlainFile {
            name: rules::checkpoint::REQUESTS_FILE.into(),
            bytes: checkpoint::requests::for_team(&f, &r).unwrap().into_bytes(),
        }];
        let mut team = f.for_team(CheckpointMode::Requests, &r);
        assert!(team.user_messages.is_empty());
        let conversation = conversation_of(&files, &mut team).unwrap();
        assert_eq!(
            team.user_messages,
            ["Fix the login page.", "Keep the old API."]
        );
        assert!(conversation.unwrap_err().contains("requests"));
    }

    #[test]
    fn a_code_checkpoint_gives_no_messages_and_a_damaged_file_is_refused() {
        let mut team = saved().for_team(CheckpointMode::Code, &Redactor::new());
        let conversation = conversation_of(&[], &mut team).unwrap();
        assert!(team.user_messages.is_empty());
        assert!(!conversation.unwrap_err().contains("requests"));
        let damaged = vec![PlainFile {
            name: rules::checkpoint::REQUESTS_FILE.into(),
            bytes: b"{".to_vec(),
        }];
        assert!(conversation_of(&damaged, &mut team).is_err());
    }

    /// The plan of a session may come with a link from another project: the checkout has a copy
    /// of its own project's files only.
    #[test]
    fn the_live_plan_of_another_project_is_named_by_its_full_path() {
        let root = std::env::temp_dir().join(format!("rc-live-plan-{}", store::new_id()));
        let folder = root.join("web");
        std::fs::create_dir_all(&folder).unwrap();
        let init = std::process::Command::new("git")
            .args(["init", "-q"])
            .current_dir(&folder)
            .status();
        assert!(init.unwrap().success());
        let vars = platform::Vars {
            rondun_home: Some(root.join("home")),
            user_id: Some("test".into()),
            ..Default::default()
        };
        let folders = Folders::resolve(platform::Os::current(), &vars).unwrap();
        folders.create().unwrap();
        let mut db = Store::open_in_memory().unwrap();
        let event = store::Event {
            root_key: format!("path:{}", folder.display()),
            repository_name: "web".into(),
            agent: api::Word(Agent::Codex),
            external_id: "codex-1".into(),
            parent_id: None,
            event: api::Word(rules::session::HookEvent::Start),
            reason: None,
            attended: None,
            at: 5,
            seq: 1,
            paths: Vec::new(),
            tool_digests: Vec::new(),
            title: None,
            repeat_key: None,
            ran_shell: false,
            carries_context: true,
            takes_waiting: true,
            tool: None,
            transcript_path: None,
            prompt: None,
            folder: None,
            limit_resets_at: None,
        };
        let session = db.apply_event(&event, Millis(5)).unwrap().session.unwrap();
        let repository = session.repository_id.as_str();
        let own =
            crate::files::project_of_repository(&mut db, &folders, repository, Millis(5)).unwrap();
        let other = db.create_project("p-api", "Api", "api").unwrap();
        let local = StoreLocal::new(db, || Millis(9));
        // The plan it wrote last is the one it works on.
        let live = |project: &str, at: i64| {
            local.with(|s, _| {
                let (path, tool) = ("plans/login.md", rules::project_file::VersionSource::Tool);
                let id = Some(session.id.as_str());
                crate::files::write_text(
                    s,
                    &folders,
                    project,
                    path,
                    "# Login\n",
                    None,
                    tool,
                    id,
                    Millis(at),
                )
                .unwrap();
            });
            let (path, text) = live_plan(&local, &folders, Some(repository), &session.id, &folder);
            assert_eq!(text.as_deref(), Some("# Login\n"));
            path.unwrap()
        };
        let path = live(&own.id, 10);
        assert_eq!(path, ".rondun/files/web/plans/login.md");
        assert!(folder.join(path).is_file());
        let path = live(&other.id, 11);
        assert_eq!(
            Path::new(&path),
            folders.projects().join("api/plans/login.md")
        );
        assert!(Path::new(&path).is_file());
        let _ = std::fs::remove_dir_all(&root);
    }
}
