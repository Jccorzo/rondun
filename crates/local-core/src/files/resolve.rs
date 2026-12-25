//! A person's answer to the two versions of a file: the file, and a conflict copy
//! beside it. What this machine offers for a copy ([`copy_view`]), and the answer itself
//! ([`resolve`]): asked of the team server, then put in the folder and the store.
//!
//! Which answers may be given is `rules::project_file::copy_answers`; the server decides again
//! with `rules::project_file::resolve` and its delete guard. Nothing changes on this machine
//! until the server took the answer: a refusal (the file or the copy changed meanwhile, the copy
//! is no longer open, the server doesn't answer) leaves the store and the folder as they were,
//! and the refusal goes back to the app as the server sent it.

use super::blobs::Blobs;
use super::sync::{as_scanned, disk_path, remove_if, stat_of_written, write_over};
use super::{FilesError, folder_of, lock_project, views};
use crate::config::SignIn;
use crate::net::{Reply, Surface};
use crate::stored::StoreLocal;
use api::project::{
    CopyAnswerView, LocalCopyView, LocalFileResolve, LocalFileView, ProjectFileDelete,
    ProjectFileResolve, ProjectFileView,
};
use api::requests::One;
use api::{ErrorBody, FileWriteId, Word};
use rules::project_file::{
    CopyAnswer, CopyFacts, CopyRequest, ResolveAction, VersionSource, copy_answers,
};
use rules::repository::Home;
use rules::{Code, Millis, Refusal};
use std::path::Path;
use store::{FileRow, HeadSeen, Store};

/// Whether this machine made the copy: the copy holds bytes that this machine wrote into the
/// file, as a version of the file's history here that didn't come from the team. That is what
/// happens when this machine's save comes second. When the history no longer has that version
/// (it is pruned after a while), this machine can't tell, and says no.
fn made_here(store: &mut Store, copy: &FileRow, original: &FileRow) -> bool {
    let Some(sha) = copy.base_sha256.as_deref() else {
        return false;
    };
    store.versions(&original.id).is_ok_and(|versions| {
        versions
            .iter()
            .any(|v| v.made_by != VersionSource::Team && v.sha256.as_deref() == Some(sha))
    })
}

fn facts(home: Home, copy: &FileRow, original: Option<&FileRow>) -> CopyFacts {
    CopyFacts {
        home,
        copy: copy.sync,
        file: original.map(|o| (o.sync, o.head_deleted)),
    }
}

/// What a file's view says of it as an open conflict copy: `None` for a file that isn't one
/// here. A deleted copy keeps its link to the file, as on the server, but is no longer open.
pub fn copy_view(store: &mut Store, f: &FileRow) -> Option<LocalCopyView> {
    if f.head_deleted {
        return None;
    }
    let original_id = f.conflict_of.clone()?;
    let home = store.project(&f.project_id).ok()?.home;
    let original = store.file(&original_id).ok();
    let made_here = original.as_ref().is_some_and(|o| made_here(store, f, o));
    Some(LocalCopyView {
        original: api::ProjectFileId::new(original_id),
        made_here,
        answers: copy_answers(&facts(home, f, original.as_ref()))
            .into_iter()
            .map(CopyAnswerView::from)
            .collect(),
    })
}

/// What [`resolve`] answers: the file that stays, or a refusal with its status, as the server
/// sent it or as this machine decided it.
#[derive(Debug)]
pub enum Answered {
    File(LocalFileView),
    Refused(u16, ErrorBody),
}

fn refused(r: Refusal) -> Box<Answered> {
    let body = ErrorBody::from_refusal(&r, None);
    Box::new(Answered::Refused(body.http_status(), body))
}

/// What an answer needs, read before the server is asked.
struct Asked {
    team: String,
    project: String,
    copy: FileRow,
    original: Option<FileRow>,
}

/// `local_project_file_resolve`: a person's answer on the copy `copy` of `project`. It runs
/// outside the socket's own tasks (it waits for the team server), on a thread of the core's
/// runtime.
pub fn resolve(
    local: &StoreLocal,
    folders: &platform::Folders,
    sign_in: &SignIn,
    project: &str,
    copy: &str,
    req: &LocalFileResolve,
    surface: Surface,
) -> Answered {
    match ask(
        local,
        folders,
        sign_in,
        project,
        copy,
        req.answer.0,
        surface,
    ) {
        Ok(view) => Answered::File(view),
        Err(a) => *a,
    }
}

fn ask(
    local: &StoreLocal,
    folders: &platform::Folders,
    sign_in: &SignIn,
    project: &str,
    copy: &str,
    answer: CopyAnswer,
    surface: Surface,
) -> Result<LocalFileView, Box<Answered>> {
    if !surface.is_person() {
        return Err(refused(Refusal::with_message(
            Code::NotAllowed,
            "Only a person answers the two versions of a file.",
        )));
    }
    // 1. What this machine has, and whether the answer may be given now.
    let asked = local
        .with(|s, _| read(s, project, copy, answer))
        .map_err(|e| refused(e.refusal()))?;
    let server = sign_in.server().map_err(refused)?.for_surface(Surface::App);
    let runtime = tokio::runtime::Handle::try_current().map_err(|e| {
        refused(Refusal::with_message(
            Code::Internal,
            format!("No runtime to ask the team server: {e}"),
        ))
    })?;
    // 2. The team server. A new write id for each press: the same press is never sent twice.
    let write = FileWriteId::new(super::new_id());
    let params = [
        asked.team.as_str(),
        asked.project.as_str(),
        asked.copy.id.as_str(),
    ];
    let reply: Reply<One<ProjectFileView>> = match answer.request() {
        CopyRequest::Resolve(action) => {
            let body = ProjectFileResolve {
                write,
                action: Word(action),
                // The version of the file on disk here: what the person saw.
                seen_original: asked.original.as_ref().map(|o| o.base_version),
            };
            runtime.block_on(server.route("project_file_resolve", &params, None, Some(&body)))
        }
        CopyRequest::DeleteCopy => {
            let body = ProjectFileDelete {
                write,
                seen_version: asked.copy.base_version,
            };
            runtime.block_on(server.route("project_file_delete", &params, None, Some(&body)))
        }
    };
    let view = match reply {
        Reply::Done { answer, .. } => answer.view,
        Reply::Refused { status, body } => return Err(Box::new(Answered::Refused(status, body))),
        Reply::NotMember(body) | Reply::UpdateRequired(body) => {
            return Err(Box::new(Answered::Refused(body.http_status(), body)));
        }
        Reply::SignedOut => return Err(refused(Refusal::new(Code::SignedOut))),
        Reply::NoAnswer(why) => {
            return Err(refused(Refusal::with_message(
                Code::NoAnswer,
                format!("The team server didn't answer: {why}"),
            )));
        }
    };
    // 3. The folder and the store, to match what the server did.
    local
        .with(|s, now| settle(s, folders, &asked, answer, &view, now))
        .map_err(|e| refused(e.refusal()))
}

fn read(s: &mut Store, project: &str, copy: &str, answer: CopyAnswer) -> Result<Asked, FilesError> {
    let p = s.project(project)?;
    let c = s.file(copy)?;
    if c.project_id != p.id {
        return Err(Refusal::with_message(Code::NotFound, "No such file in this project.").into());
    }
    let Some(original) = c.conflict_of.clone() else {
        return Err(Refusal::with_message(
            Code::WrongState,
            "This file isn't an open conflict copy.",
        )
        .into());
    };
    let o = s.file(&original).ok();
    let verdict = copy_answers(&facts(p.home, &c, o.as_ref()))
        .into_iter()
        .find(|v| v.answer == answer);
    if let Some(why) = verdict.and_then(|v| v.reason) {
        return Err(Refusal::with_message(Code::WrongState, why).into());
    }
    let Some(team) = p.team_id.clone() else {
        return Err(Refusal::with_message(
            Code::WrongState,
            "This project is only on this computer.",
        )
        .into());
    };
    Ok(Asked {
        team,
        project: p.id,
        copy: c,
        original: o,
    })
}

/// Puts the server's answer in the folder and the store, under the project's lock, as a pass
/// would put a team's change in place: a file edited since the last scan is left as it is, and
/// the next pass sends it, so no edit is lost.
fn settle(
    s: &mut Store,
    folders: &platform::Folders,
    asked: &Asked,
    answer: CopyAnswer,
    view: &ProjectFileView,
    now: Millis,
) -> Result<LocalFileView, FilesError> {
    let p = s.project(&asked.project)?;
    let folder = folder_of(folders, &p);
    let blobs = Blobs::new(folders);
    let _lock = lock_project(folders, &p.id)?;
    let shown = match answer.request() {
        // The copy is a file of its own: the server's view no longer links it.
        CopyRequest::Resolve(ResolveAction::KeepBoth) => {
            s.record_head(&p.id, view, false)?;
            asked.copy.id.clone()
        }
        // The file's new version has the copy's content, which this machine has; the copy is
        // deleted on the team, one version after the one here.
        CopyRequest::Resolve(ResolveAction::UseCopy) => {
            if let HeadSeen::Fetch(o) = s.record_head(&p.id, view, false)?
                && let Some(sha) = view.sha256.as_deref()
                && asked.copy.base_sha256.as_deref() == Some(sha)
                && let Ok(bytes) = blobs.get(sha)
            {
                put_in_place(s, &folder, &o, &bytes, sha, view, now)?;
            }
            let c = s.file(&asked.copy.id)?;
            remove(s, &folder, &c, c.base_version + 1, now)?;
            view.id.as_str().to_owned()
        }
        // The copy is deleted; the file stays as it is.
        CopyRequest::DeleteCopy => {
            if let HeadSeen::Remove(c) = s.record_head(&p.id, view, false)? {
                remove(s, &folder, &c, view.version, now)?;
            }
            asked
                .original
                .as_ref()
                .map_or_else(|| asked.copy.id.clone(), |o| o.id.clone())
        }
    };
    let row = s.file(&shown)?;
    Ok(views::file_view(s, &blobs, &row))
}

/// The file's new content, written over the one on disk while that is still what the store says. What
/// somebody saves before or right after that stays, and the next pass sends it.
fn put_in_place(
    s: &mut Store,
    folder: &Path,
    f: &FileRow,
    bytes: &[u8],
    sha: &str,
    view: &ProjectFileView,
    now: Millis,
) -> Result<(), FilesError> {
    let at = disk_path(folder, &f.path);
    if !write_over(&at, bytes, view.executable, |old| as_scanned(f, old))? {
        return Ok(());
    }
    let Some(stat) = stat_of_written(&at, sha, view.executable)? else {
        return Ok(());
    };
    s.pulled(&f.id, view.version, Some(sha), Some(&stat), None, now)?;
    Ok(())
}

/// The file removed from disk, while it is still what the store says, and recorded as the team's
/// delete at `version`.
fn remove(
    s: &mut Store,
    folder: &Path,
    f: &FileRow,
    version: i64,
    now: Millis,
) -> Result<(), FilesError> {
    let at = disk_path(folder, &f.path);
    if !as_scanned(f, &at)? {
        return Ok(());
    }
    if f.on_disk && !remove_if(folder, &at, |old| as_scanned(f, old))? {
        return Ok(());
    }
    s.pulled(&f.id, version, None, None, None, now)?;
    Ok(())
}
