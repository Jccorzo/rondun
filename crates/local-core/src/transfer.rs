//! The checkpoint outbox: the core uploads each checkpoint the hooks save for a team repository
//! (plan 01, 6: "`local-core` uploads what it makes").
//!
//! The state of each upload is a file beside the checkpoint (`checkpoint::shelf::UploadRecord`,
//! `rules::checkpoint::CheckpointUpload`): `waiting` when saved, then `sent`, `refused` or
//! `skipped`, moved only by [`pass`] through `rules::checkpoint::checkpoint_upload_step`, under
//! the session's lock, written whole.
//!
//! A pass first deletes on the server what the person deleted here (`rondun checkpoint
//! delete` leaves `<seq>.withdraw.json`, `withdrawing`): deleted, not found or any refusal but
//! not-member, signed-out and update-required settles it (`rules::checkpoint::withdraw_settles`);
//! no answer leaves it for the next pass. Then, for every session with checkpoints on this
//! machine whose repository is a team's:
//!
//! 1. the store says whether the session may send at all (its repository, the team's cloud, a
//!    join that left it behind). None of its files is opened before that;
//! 2. `rules::checkpoint::upload_plan` picks the newest checkpoint to send and the older waiting
//!    ones to skip as superseded, from what `Shelf::uploads` finds at the top. A session with
//!    nothing to send ends here;
//! 3. it waits while the repository's outbox has rows to send, so a checkpoint never reaches
//!    the server before the session events saved before it. Asked once a pass, and only after the
//!    checkpoints of all sessions were listed: one saved since, while another is uploaded, isn't
//!    in that list and waits for the next pass;
//! 4. it skips the older ones. While a hook holds the session's lock, the newest waits with them;
//! 5. it reads the repository's setting: `off` skips it; `code` sends the facts without prompt
//!    or answer text, the bundle, and the session's `plan.md` when it has one; `requests` adds
//!    what the person typed, redacted, in its own file (`checkpoint::requests`); `conversation`
//!    sends the facts with their text and adds the redacted conversation. The plan goes in every
//!    mode: it is the agent's summary of the work, not the conversation;
//! 6. it uploads (`upload::upload`) and settles the record with the server's answer.
//!
//! What is sent is written into the checkpoint's folder at the first try and read back at each
//! retry, so a retry sends the same bytes and the server answers the same. No answer leaves the
//! record `waiting`: the next pass, or the first pass after the core starts again, sends it
//! again. That is the startup pass that finishes a half-done upload.

use crate::cloud_wait::CloudWaits;
use crate::local::{Local, LocalError};
use crate::net::{Reply, Server};
use crate::sync::Stop;
use crate::upload::{self, Outgoing, PlainFile, TransferError};
use api::requests::One;
use api::views::{CheckpointView, SettingsView};
use api::{ItemId, RepositoryId, SessionId};
use checkpoint::shelf::{CONVERSATION_FILE, PLAN_FILE, SettleError, team_facts_file};
use checkpoint::{Saved, Shelf};
use rules::Millis;
use rules::checkpoint::{
    CheckpointMode, REQUESTS_FILE, UploadMove, UploadPlan, UploadSkip, upload_plan,
};
use rules::repository::{CheckpointSetting, Home};
use std::collections::HashMap;

/// What one pass did.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Pass {
    /// `(session, seq)` stored on the server in this pass.
    pub sent: Vec<(String, i64)>,
    pub refused: Vec<(String, i64)>,
    pub skipped: Vec<(String, i64)>,
    /// Deleted on the server after the person deleted them here.
    pub withdrawn: Vec<(String, i64)>,
}

/// Uploads what is due. Stops at the first upload without an answer: it is tried again later.
pub async fn pass<L: Local>(
    local: &L,
    server: &Server,
    shelf: &Shelf,
    now: Millis,
) -> Result<Pass, Stop> {
    pass_waiting(local, server, shelf, now, &CloudWaits::default()).await
}

/// [`pass`], with the core's teams whose cloud ended: their uploads wait, neither sent nor
/// settled, until the team may send again; a 402 `cloud_ended` adds the team to them. A session
/// a join left behind (`Local::left_behind`) is never sent: the server does not know it.
pub async fn pass_waiting<L: Local>(
    local: &L,
    server: &Server,
    shelf: &Shelf,
    now: Millis,
    waits: &CloudWaits,
) -> Result<Pass, Stop> {
    let mut done = Pass::default();
    let repos: HashMap<RepositoryId, crate::local::Repo> = local
        .team_repositories()?
        .into_iter()
        .filter(|r| r.home == Home::Team)
        .map(|r| (r.id.clone(), r))
        .collect();
    // First what the person deleted here: before any upload, so nothing deleted is sent.
    for (session, seq) in shelf.withdrawals() {
        let team = match local.session_repository(&SessionId::new(&session))? {
            Some(r) => repos.get(&r).and_then(|r| r.server_segments()),
            None => None,
        };
        // Not a team repository's (or no longer): no server of this machine has it.
        let Some((team, team_repo)) = team else {
            settle_withdrawal(shelf, &session, seq)?;
            continue;
        };
        let seq_text = seq.to_string();
        match server
            .route::<(), One<CheckpointView>>(
                "checkpoint_delete",
                &[team, team_repo, session.as_str(), seq_text.as_str()],
                None,
                None,
            )
            .await
        {
            Reply::Done { .. } => {}
            Reply::Refused { body, .. }
                if body
                    .error
                    .code
                    .known()
                    .is_none_or(rules::checkpoint::withdraw_settles) => {}
            Reply::Refused { .. } => return Ok(done),
            Reply::NoAnswer(why) => return Err(Stop::NoAnswer(why)),
            Reply::SignedOut => return Err(Stop::SignedOut),
            Reply::UpdateRequired(body) => return Err(Stop::UpdateRequired(Box::new(body))),
            Reply::NotMember(_) => return Ok(done),
        }
        settle_withdrawal(shelf, &session, seq)?;
        done.withdrawn.push((session, seq));
    }
    // The repository and team of a session that may send now.
    let may_send = |session: &str| -> Result<_, Stop> {
        let session = SessionId::new(session);
        let repo = local.session_repository(&session)?;
        let Some(repo) = repo.and_then(|id| repos.get(&id)) else {
            return Ok(None);
        };
        let Some((team, team_repo)) = repo.server_segments() else {
            return Ok(None);
        };
        let team_id = api::TeamId::new(team);
        let may = waits.may_send(&team_id, now) && !local.left_behind(&session)?;
        Ok(may.then_some((repo, team_id, team, team_repo)))
    };
    // Every session is listed before the first outbox is asked, and an upload takes a while: what
    // is saved after this is for the next pass, with its events.
    let mut due = Vec::new();
    for session in shelf.sessions() {
        if may_send(&session)?.is_none() {
            continue;
        }
        let plan = upload_plan(&shelf.uploads(&session, now));
        if plan != UploadPlan::default() {
            due.push((session, plan));
        }
    }
    let mut settings: HashMap<RepositoryId, Option<CheckpointSetting>> = HashMap::new();
    let mut busy: HashMap<RepositoryId, bool> = HashMap::new();
    for (session, plan) in due {
        // Asked again: the uploads before this one may have said that the team's cloud ended.
        let Some((repo, team_id, team, team_repo)) = may_send(&session)? else {
            continue;
        };
        let repo_id = repo.id.clone();
        let has_rows = match busy.get(&repo_id) {
            Some(b) => *b,
            None => {
                let b = !local.pending(&repo_id, 1)?.is_empty();
                busy.insert(repo_id.clone(), b);
                b
            }
        };
        if has_rows {
            continue;
        }
        match shelf.skip_superseded(&session, &plan.superseded, now) {
            Ok(skipped) => done
                .skipped
                .extend(skipped.into_iter().map(|seq| (session.clone(), seq))),
            // Sent now, the newest would cover the older ones, and they would wait for ever.
            Err(SettleError::Busy) => continue,
            Err(e) => return Err(Stop::Local(LocalError(e.to_string()))),
        }
        let Some(seq) = plan.send else {
            continue;
        };
        let Some(saved) = shelf.load(&session, seq) else {
            continue;
        };
        let setting = match settings.get(&repo_id) {
            Some(s) => *s,
            None => {
                let s = setting(server, team, team_repo).await?;
                settings.insert(repo_id.clone(), s);
                s
            }
        };
        let mode = match setting.map(CheckpointSetting::mode) {
            // The server gave no setting it knows: leave it for later.
            None => continue,
            Some(Some(mode)) => mode,
            Some(None) => {
                if settle(
                    shelf,
                    &session,
                    seq,
                    UploadMove::Skip(UploadSkip::Off),
                    None,
                    now,
                )? {
                    done.skipped.push((session.clone(), seq));
                }
                continue;
            }
        };
        let item = match &saved.facts.item {
            Some(i) => Some(local.shared_item(&repo_id, &ItemId::new(&i.id))?),
            None => None,
        };
        let out = match outgoing(shelf, &saved, mode, item) {
            Ok(o) => o,
            Err(SettleError::Busy) => continue,
            Err(e) => return Err(Stop::Local(LocalError(e.to_string()))),
        };
        match upload::upload(server, team, team_repo, &out).await {
            Ok(_) => {
                waits.ended_wait(&team_id);
                if settle(shelf, &session, seq, UploadMove::Stored, None, now)? {
                    done.sent.push((session.clone(), seq));
                }
            }
            Err(TransferError::Refused(body)) if crate::cloud_wait::is_cloud_ended(&body) => {
                // Not settled: it waits with its team, and the other teams' uploads go on.
                waits.ended(&team_id, *body, now);
            }
            Err(TransferError::Refused(body)) => {
                let code = body.error.code.known();
                if code.is_some_and(|c| !rules::checkpoint::upload_refusal_settles(c)) {
                    // Not a member, signed out, update required: the sending loop handles it.
                    return Ok(done);
                }
                let answer = serde_json::to_string(&body).ok();
                if settle(shelf, &session, seq, UploadMove::Refused, answer, now)? {
                    done.refused.push((session.clone(), seq));
                }
            }
            Err(TransferError::NoAnswer(why)) | Err(TransferError::Damaged(why)) => {
                return Err(Stop::NoAnswer(why));
            }
        }
    }
    Ok(done)
}

fn settle_withdrawal(shelf: &Shelf, session: &str, seq: i64) -> Result<(), Stop> {
    match shelf.settle_withdrawal(session, seq) {
        // Busy: the next pass settles it; the server answers the same again.
        Ok(()) | Err(SettleError::Busy) => Ok(()),
        Err(e) => Err(Stop::Local(LocalError(e.to_string()))),
    }
}

/// Moves one record. `false`: it was busy (a checkpoint being saved) or is gone; the next pass
/// looks again.
fn settle(
    shelf: &Shelf,
    session: &str,
    seq: i64,
    mv: UploadMove,
    answer: Option<String>,
    now: Millis,
) -> Result<bool, Stop> {
    match shelf.settle_upload(session, seq, mv, answer, now) {
        Ok(_) => Ok(true),
        Err(SettleError::Busy | SettleError::Gone) => Ok(false),
        Err(e) => Err(Stop::Local(LocalError(e.to_string()))),
    }
}

/// The repository's checkpoint setting. `None`: a word this client doesn't know.
async fn setting(
    server: &Server,
    team: &str,
    repository: &str,
) -> Result<Option<CheckpointSetting>, Stop> {
    match server
        .route::<(), One<SettingsView>>("settings", &[team, repository], None, None)
        .await
    {
        Reply::Done { answer, .. } => Ok(answer.view.checkpoints.known()),
        Reply::NoAnswer(why) => Err(Stop::NoAnswer(why)),
        Reply::SignedOut => Err(Stop::SignedOut),
        Reply::UpdateRequired(body) => Err(Stop::UpdateRequired(Box::new(body))),
        Reply::NotMember(_) | Reply::Refused { .. } => Ok(None),
    }
}

/// What a checkpoint sends in `mode` (the repository's setting now), made once per mode and
/// kept in its folder, so a retry in the same mode sends the same bytes. A setting lowered to
/// `code` between two tries sends the code facts, never the conversation prepared before.
fn outgoing(
    shelf: &Shelf,
    saved: &Saved,
    mode: CheckpointMode,
    item: Option<ItemId>,
) -> Result<Outgoing, SettleError> {
    let session = saved.facts.session.clone();
    let seq = saved.seq();
    let io = |e: serde_json::Error| SettleError::Io(std::io::Error::other(e));
    let folder = std::path::PathBuf::from(&saved.facts.folder);
    let redactor = checkpoint::redact::Redactor::for_checkout(&folder);
    let mut files = vec![PlainFile {
        name: checkpoint::capture::BUNDLE_FILE.to_owned(),
        bytes: std::fs::read(saved.bundle())?,
    }];
    // Written whole into the checkpoint before it was stored, so a retry reads the same bytes.
    match std::fs::read(saved.dir.join(PLAN_FILE)) {
        Ok(bytes) => files.push(PlainFile {
            name: PLAN_FILE.to_owned(),
            bytes,
        }),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e.into()),
    }
    let mut missing = None;
    if mode == CheckpointMode::Conversation {
        let mut why = String::new();
        let conversation = shelf.prepare(&session, seq, CONVERSATION_FILE, || {
            match checkpoint::transcript::for_team(&saved.facts, &redactor) {
                Ok(text) => text.into_bytes(),
                Err(e) => {
                    why = e;
                    Vec::new()
                }
            }
        })?;
        if conversation.is_empty() {
            missing = Some(format!(
                "the conversation stayed on its machine: {}",
                if why.is_empty() {
                    "it couldn't be read"
                } else {
                    why.as_str()
                }
            ));
        } else {
            files.push(PlainFile {
                name: CONVERSATION_FILE.to_owned(),
                bytes: conversation,
            });
        }
    }
    if mode == CheckpointMode::Requests {
        let mut why = String::new();
        let requests =
            shelf.prepare(
                &session,
                seq,
                REQUESTS_FILE,
                || match checkpoint::requests::for_team(&saved.facts, &redactor) {
                    Ok(text) => text.into_bytes(),
                    Err(e) => {
                        why = e;
                        Vec::new()
                    }
                },
            )?;
        if requests.is_empty() {
            missing = Some(format!(
                "the person's requests stayed on their machine: {}",
                if why.is_empty() {
                    "they couldn't be read"
                } else {
                    why.as_str()
                }
            ));
        } else {
            files.push(PlainFile {
                name: REQUESTS_FILE.to_owned(),
                bytes: requests,
            });
        }
    }
    // The server refuses a file the checkpoint's mode doesn't hold.
    files.retain(|f| mode.may_hold(&f.name));
    let facts = shelf.prepare(&session, seq, &team_facts_file(mode), || {
        let mut f = saved.facts.for_team(mode, &redactor);
        f.missing.extend(missing);
        serde_json::to_vec(&f).expect("facts serialize")
    })?;
    let facts: serde_json::Value = serde_json::from_slice(&facts).map_err(io)?;
    Ok(Outgoing {
        session: SessionId::new(&session),
        seq,
        item,
        mode,
        base_sha: saved.manifest.base_sha.clone(),
        facts,
        files,
    })
}
