//! Projects and project files in the test server (plan 07, 3.3 and 3.5, routes of 4.3): enough
//! for the core's pass to be tested against a server: projects, a repository's project, the
//! changes after a cursor, contents, versions, writes with their conflict copies, deletes, and
//! a person's resolve of a conflict copy. Every decision is `rules`': `set_repository_project`,
//! `project_file::write`, `file_step`, `project_file::resolve`. Shortcuts, restore and share
//! aren't answered here.

use super::{Answer, Caller, World, json, new_id, refusal, refusal_with};
use api::project::*;
use api::requests::One;
use api::views::RepositoryRef;
use api::*;
use base64::Engine as _;
use rules::actions::{Actor, Surface};
use rules::project::ProjectState;
use rules::project_file::{
    self as pf, FileState, FileStatus, ResolveAction, VersionKind, VersionStatus, Visibility,
    WriteFacts, WriteOutcome,
};
use rules::repository::Home;
use rules::{Code, Millis, Refusal};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap};

/// A project in the test server.
pub(super) struct Project {
    pub team: TeamId,
    pub name: String,
    pub state: ProjectState,
    pub last_seq: i64,
    pub created_at: Millis,
}

/// One version of a file.
#[derive(Clone)]
pub(super) struct Version {
    pub write: FileWriteId,
    pub version: i64,
    pub kind: VersionKind,
    pub base: i64,
    pub sha256: Option<String>,
    pub content: Option<Vec<u8>>,
    pub executable: bool,
    pub at: Millis,
    pub user: UserId,
    pub machine: Option<MachineId>,
    /// The size of its bytes; 0 for a delete.
    pub size: i64,
    /// For a version in the bucket: its object's name (its bytes are in `World::bucket`).
    pub object: Option<String>,
    /// What it is, read from its first bytes; `None` for a delete.
    pub meta: Option<super::big_files::Meta>,
    /// Purged: its bytes are gone; a version in the bucket keeps its object's name.
    pub purged: bool,
}

/// What a write or a commit finds ([`World::write_target`]).
pub(super) struct Target {
    pub existing: Option<(FileStatus, i64)>,
    pub taken_head: Option<i64>,
    /// The file the bytes are compared with: the file itself, or the path's live file.
    pub compared: Option<ProjectFileId>,
    pub same_as_head: bool,
    pub owner: Option<UserId>,
    pub live_files: usize,
}

/// A file in the test server.
pub(super) struct File {
    pub project: ProjectId,
    pub owner: Option<UserId>,
    pub path: String,
    pub state: FileState,
    pub seq: i64,
    pub conflict_of: Option<(ProjectFileId, i64)>,
    pub versions: Vec<Version>,
    pub deleted_at: Option<Millis>,
}

impl File {
    fn head(&self) -> &Version {
        self.versions.last().expect("a file has a version")
    }

    fn status(&self, now: Millis) -> FileStatus {
        pf::file_status(self.state, pf::delete_left(self.deleted_at, now), true)
    }
}

/// The projects and files of the test server.
#[derive(Default)]
pub(super) struct Files {
    pub projects: BTreeMap<ProjectId, Project>,
    /// A repository's project: one row per repository.
    pub repository_project: HashMap<RepositoryId, ProjectId>,
    pub files: BTreeMap<ProjectFileId, File>,
    /// The answer to a write that made a conflict copy, by its write id: (original, copy).
    pub copies: HashMap<FileWriteId, (ProjectFileId, ProjectFileId)>,
    /// A resolve done, by its write id: the copy it resolved and the file its answer showed.
    pub resolved: HashMap<FileWriteId, (ProjectFileId, ProjectFileId)>,
    /// Bytes counted as stored in a project beyond its files' versions (`fill_project`).
    pub filled: HashMap<ProjectId, i64>,
    /// The bucket of big files: uploads, and whether the server has one.
    pub big: super::big_files::Big,
}

pub(super) fn b64(bytes: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

pub(crate) fn sha_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// The size a view shows: the bytes kept, the object's for a version in the bucket, 0 for a
/// purged content (the server keeps the size; the fake keeps none), none for a delete.
fn version_size(v: &Version) -> Option<i64> {
    v.content
        .as_ref()
        .map(|c| c.len() as i64)
        .or(v.object.as_ref().map(|_| v.size))
        .or_else(|| v.sha256.as_ref().map(|_| 0))
}

pub(super) fn one<T: serde::Serialize>(status: u16, view: T, now: Millis) -> Answer {
    (
        status,
        json(&One {
            server_time: now.into(),
            view,
        }),
    )
}

fn bad(message: impl Into<String>) -> Answer {
    refusal(Refusal::with_message(Code::BadInput, message))
}

/// The surface of the request being answered, from its header.
fn surface_of(w: &World) -> Surface {
    api::surface_from_header(w.surfaces.last().and_then(|(_, s)| s.as_deref()))
}

impl World {
    fn project_view(&self, id: &ProjectId) -> ProjectView {
        let p = &self.files.projects[id];
        let live: Vec<&File> = self
            .files
            .files
            .values()
            .filter(|f| &f.project == id && f.state == FileState::Live)
            .collect();
        ProjectView {
            id: id.clone(),
            team: p.team.clone(),
            name: p.name.clone(),
            state: p.state.into(),
            repositories: self
                .files
                .repository_project
                .iter()
                .filter(|(_, pid)| *pid == id)
                .map(|(r, _)| RepositoryRef {
                    id: r.clone(),
                    name: self
                        .repositories
                        .get(r)
                        .map(|r| r.name.clone())
                        .unwrap_or_default(),
                    home: Home::Team.into(),
                    team: Some(p.team.clone()),
                })
                .collect(),
            seq: p.last_seq,
            live_files: live.len() as i64,
            stored_bytes: self.stored_bytes(id),
            max_files: pf::MAX_FILES as i64,
            max_bytes: pf::MAX_PROJECT_BYTES,
            open_conflicts: live.iter().filter(|f| f.conflict_of.is_some()).count() as i64,
            created_at: p.created_at.into(),
            actions: Vec::new(),
            bucket: self.bucket_use(id),
        }
    }

    pub(super) fn stored_bytes(&self, project: &ProjectId) -> i64 {
        self.files
            .files
            .values()
            .filter(|f| &f.project == project)
            .flat_map(|f| &f.versions)
            .filter_map(|v| v.content.as_ref().map(|c| c.len() as i64))
            .sum::<i64>()
            + self.files.filled.get(project).copied().unwrap_or(0)
    }

    pub(super) fn team_bytes(&self, team: &TeamId) -> i64 {
        let ids: Vec<ProjectId> = self
            .files
            .projects
            .iter()
            .filter(|(_, p)| &p.team == team)
            .map(|(id, _)| id.clone())
            .collect();
        ids.iter().map(|id| self.stored_bytes(id)).sum()
    }

    fn author(&self, v: &Version) -> FileAuthor {
        FileAuthor {
            user: Some(self.person(&v.user)),
            machine: v
                .machine
                .as_ref()
                .and_then(|m| self.machines.get(m))
                .map(|m| m.name.clone()),
            cloud: false,
            surface: Surface::Command.into(),
            session: None,
        }
    }

    pub(super) fn file_view(&self, id: &ProjectFileId, now: Millis) -> ProjectFileView {
        let f = &self.files.files[id];
        let head = f.head();
        let status = f.status(now);
        ProjectFileView {
            id: id.clone(),
            project: f.project.clone(),
            path: f.path.clone(),
            visibility: pf::visibility(&f.path).into(),
            status: status.into(),
            version: head.version,
            kind: head.kind.into(),
            seq: f.seq,
            size: version_size(head),
            sha256: head.sha256.clone(),
            executable: head.executable,
            changed_at: head.at.into(),
            changed_by: self.author(head),
            conflict_of: f.conflict_of.as_ref().map(|(of, base)| ConflictOf {
                file: of.clone(),
                path: self
                    .files
                    .files
                    .get(of)
                    .map(|o| o.path.clone())
                    .unwrap_or_default(),
                base_version: *base,
            }),
            open_conflicts: self
                .files
                .files
                .values()
                .filter(|c| {
                    c.state == FileState::Live && c.conflict_of.as_ref().is_some_and(|o| &o.0 == id)
                })
                .count() as i64,
            restorable_until: match status {
                FileStatus::Deleted => f.deleted_at.map(|d| pf::restorable_until(d).into()),
                _ => None,
            },
            actions: Vec::new(),
            stored: self.stored_view(head),
        }
    }

    pub(super) fn version_view(&self, v: &Version) -> ProjectFileVersionView {
        ProjectFileVersionView {
            write: v.write.clone(),
            version: v.version,
            kind: v.kind.into(),
            status: if v.purged {
                VersionStatus::Purged
            } else {
                VersionStatus::Stored
            }
            .into(),
            base_version: v.base,
            size: v
                .content
                .as_ref()
                .map(|c| c.len() as i64)
                .or(v.object.as_ref().map(|_| v.size)),
            sha256: v.sha256.clone(),
            executable: v.executable,
            at: v.at.into(),
            by: self.author(v),
            actions: Vec::new(),
            stored: self.stored_view(v),
        }
    }

    /// Whether the caller may see the file: a team file, or its own personal one.
    pub(super) fn sees(&self, user: &UserId, f: &File) -> bool {
        f.owner.as_ref().is_none_or(|o| o == user)
    }

    /// Whether `caller` may read the file: [`Self::sees`], and for a cloud key, its scope
    /// reaches the path (`rules::project::agent_reach`).
    pub(super) fn reaches(&self, caller: &Caller, f: &File) -> bool {
        self.sees(&caller.user, f)
            && caller.scope.as_ref().is_none_or(|s| {
                rules::project::agent_reach(s, f.project.as_str(), &f.path)
                    != rules::project::Reach::None
            })
    }

    /// Whether the caller finds this file of a project by its id. One that is gone for good answers
    /// as one that never was: only the list of changes names it.
    pub(super) fn finds(
        &self,
        caller: &Caller,
        project: &ProjectId,
        file: &ProjectFileId,
        now: Millis,
    ) -> bool {
        self.files.files.get(file).is_some_and(|f| {
            &f.project == project && f.status(now) != FileStatus::Gone && self.reaches(caller, f)
        })
    }

    /// The live file of a project at a path, for an audience.
    pub(super) fn live_at(
        &self,
        project: &ProjectId,
        owner: Option<&UserId>,
        path: &str,
    ) -> Option<ProjectFileId> {
        let key = pf::path_key(path);
        self.files
            .files
            .iter()
            .find(|(_, f)| {
                &f.project == project
                    && f.state == FileState::Live
                    && f.owner.as_ref() == owner
                    && pf::path_key(&f.path) == key
            })
            .map(|(id, _)| id.clone())
    }

    pub(super) fn next_seq(&mut self, project: &ProjectId) -> i64 {
        let p = self.files.projects.get_mut(project).expect("project");
        p.last_seq += 1;
        p.last_seq
    }

    /// Makes a project, or finds the one with this id. `name_taken` when another active project
    /// of the team has the name.
    fn put_project(
        &mut self,
        team: &TeamId,
        id: &ProjectId,
        name: &str,
        now: Millis,
    ) -> Result<bool, Answer> {
        rules::project::check_name(name).map_err(refusal)?;
        if let Some(p) = self.files.projects.get(id) {
            if &p.team != team {
                return Err(refusal(Refusal::new(Code::NotFound)));
            }
            if p.name != name {
                return Err(refusal_with(
                    Refusal::new(Code::IdReused),
                    Current::Project(self.project_view(id)),
                ));
            }
            return Ok(false);
        }
        if let Some((other, _)) = self
            .files
            .projects
            .iter()
            .find(|(_, p)| &p.team == team && p.name == name && p.state == ProjectState::Active)
        {
            let other = other.clone();
            return Err(refusal_with(
                Refusal::new(Code::NameTaken),
                Current::Project(self.project_view(&other)),
            ));
        }
        self.files.projects.insert(
            id.clone(),
            Project {
                team: team.clone(),
                name: name.to_owned(),
                state: ProjectState::Active,
                last_seq: 0,
                created_at: now,
            },
        );
        Ok(true)
    }

    fn free_name(&self, team: &TeamId, name: &str) -> String {
        let taken = |n: &str| {
            self.files
                .projects
                .values()
                .any(|p| &p.team == team && p.name == n && p.state == ProjectState::Active)
        };
        if !taken(name) {
            return name.to_owned();
        }
        (2..)
            .map(|n| rules::project::next_name(name, n))
            .find(|n| !taken(n))
            .expect("a free name")
    }

    /// The one write (3.5), as the server decides it. `None` for the machine: a test's own write.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn write_file(
        &mut self,
        user: &UserId,
        machine: Option<&MachineId>,
        project: &ProjectId,
        file: ProjectFileId,
        write: FileWriteId,
        req: &ProjectFileWrite,
        bytes: Vec<u8>,
        now: Millis,
    ) -> Answer {
        if let Err(r) = pf::check_path(&req.path) {
            return refusal(r);
        }
        let sha = sha_hex(&bytes);
        // The same write again.
        if let Some((fid, v)) = self.files.files.iter().find_map(|(id, f)| {
            f.versions
                .iter()
                .find(|v| v.write == write)
                .map(|v| (id.clone(), v.clone()))
        }) {
            let facts = WriteFacts {
                repeated: Some(pf::Repeated {
                    same_content: v.sha256.as_deref() == Some(sha.as_str()),
                    was_conflict_copy: false,
                }),
                file: None,
                path_taken_by: None,
                same_as_head: false,
                base_version: req.base_version,
                size: bytes.len(),
                live_files: 0,
                stored_bytes: 0,
                team_bytes: 0,
            };
            return match pf::write(&facts) {
                Err(r) => refusal(r),
                Ok(_) => match self.files.copies.get(&write).cloned() {
                    Some((original, copy)) => self.stale_with_copy(&original, &copy, now),
                    None => one(
                        200,
                        ProjectFileWritten {
                            file: self.file_view(&fid, now),
                            created: v.version == 1,
                            restored: v.kind == VersionKind::Restore,
                            unchanged: false,
                        },
                        now,
                    ),
                },
            };
        }
        let found =
            match self.write_target(user, project, &file, &req.path, &sha, req.executable, now) {
                Ok(f) => f,
                Err(a) => return a,
            };
        let team = self.files.projects[project].team.clone();
        let facts = WriteFacts {
            repeated: None,
            file: found.existing,
            path_taken_by: found.taken_head,
            same_as_head: found.same_as_head,
            base_version: req.base_version,
            size: bytes.len(),
            live_files: found.live_files,
            stored_bytes: self.stored_bytes(project),
            team_bytes: self.team_bytes(&team),
        };
        let outcome = match pf::write(&facts) {
            Ok(o) => o,
            Err(r) => return refusal(r),
        };
        let meta = self
            .files
            .big
            .on
            .then(|| super::big_files::Meta::of(&bytes));
        let template = Version {
            write: write.clone(),
            version: 0,
            kind: VersionKind::Write,
            base: req.base_version,
            sha256: Some(sha.clone()),
            size: bytes.len() as i64,
            content: Some(bytes),
            executable: req.executable,
            at: now,
            user: user.clone(),
            machine: machine.cloned(),
            object: None,
            meta,
            purged: false,
        };
        self.apply_write(outcome, project, file, &req.path, found, template, now)
    }

    /// What a write or an upload's commit finds: the file, the path's live file, and whether
    /// the bytes equal the head's. `Err`: the file is not the caller's to write.
    #[allow(clippy::too_many_arguments)]
    pub(super) fn write_target(
        &self,
        user: &UserId,
        project: &ProjectId,
        file: &ProjectFileId,
        path: &str,
        sha: &str,
        executable: bool,
        now: Millis,
    ) -> Result<Target, Answer> {
        let owner = (pf::visibility(path) == Visibility::Personal).then(|| user.clone());
        let existing = match self.files.files.get(file) {
            Some(f) if &f.project != project || !self.sees(user, f) => {
                return Err(refusal(Refusal::new(Code::NotFound)));
            }
            Some(f) => Some((f.status(now), f.head().version)),
            None => None,
        };
        let taken = match existing {
            Some(_) => None,
            None => self.live_at(project, owner.as_ref(), path),
        };
        let compared = if existing.is_some() {
            Some(file.clone())
        } else {
            taken.clone()
        };
        let same_as_head = compared.as_ref().is_some_and(|id| {
            let h = self.files.files[id].head();
            h.sha256.as_deref() == Some(sha) && h.executable == executable
        });
        let live_files = self
            .files
            .files
            .values()
            .filter(|f| &f.project == project && f.state == FileState::Live)
            .count();
        Ok(Target {
            existing,
            taken_head: taken.as_ref().map(|id| self.files.files[id].head().version),
            compared,
            same_as_head,
            owner,
            live_files,
        })
    }

    /// Makes what a write's or a commit's outcome says, from `template`: the new version's
    /// bytes and author (its number and kind are set here).
    #[allow(clippy::too_many_arguments)]
    pub(super) fn apply_write(
        &mut self,
        outcome: WriteOutcome,
        project: &ProjectId,
        file: ProjectFileId,
        path: &str,
        found: Target,
        template: Version,
        now: Millis,
    ) -> Answer {
        let write = template.write.clone();
        let Target {
            compared, owner, ..
        } = found;
        let version = |n: i64, kind: VersionKind| Version {
            version: n,
            kind,
            ..template.clone()
        };
        // Another live file took the path while this one was deleted: the content is a conflict
        // copy of that one, as for a create on a taken path.
        let (outcome, compared) = match (outcome, self.live_at(project, owner.as_ref(), path)) {
            (WriteOutcome::Restored, Some(taker)) => (WriteOutcome::ConflictCopy, Some(taker)),
            _ => (outcome, compared),
        };
        match outcome {
            WriteOutcome::Same => unreachable!("handled above"),
            WriteOutcome::Unchanged => {
                let id = compared.expect("unchanged names a file");
                one(
                    200,
                    ProjectFileWritten {
                        file: self.file_view(&id, now),
                        created: false,
                        restored: false,
                        unchanged: true,
                    },
                    now,
                )
            }
            WriteOutcome::Created => {
                let seq = self.next_seq(project);
                self.files.files.insert(
                    file.clone(),
                    File {
                        project: project.clone(),
                        owner,
                        path: path.to_owned(),
                        state: FileState::Live,
                        seq,
                        conflict_of: None,
                        versions: vec![version(1, VersionKind::Write)],
                        deleted_at: None,
                    },
                );
                one(
                    200,
                    ProjectFileWritten {
                        file: self.file_view(&file, now),
                        created: true,
                        restored: false,
                        unchanged: false,
                    },
                    now,
                )
            }
            WriteOutcome::NewVersion | WriteOutcome::Restored => {
                let seq = self.next_seq(project);
                let restored = outcome == WriteOutcome::Restored;
                let f = self.files.files.get_mut(&file).expect("file");
                let n = f.head().version + 1;
                f.versions.push(version(
                    n,
                    if restored {
                        VersionKind::Restore
                    } else {
                        VersionKind::Write
                    },
                ));
                f.state = FileState::Live;
                f.deleted_at = None;
                f.seq = seq;
                one(
                    200,
                    ProjectFileWritten {
                        file: self.file_view(&file, now),
                        created: false,
                        restored,
                        unchanged: false,
                    },
                    now,
                )
            }
            WriteOutcome::ConflictCopy => {
                let original = compared.expect("a conflict copy names a file");
                let who = template
                    .machine
                    .as_ref()
                    .and_then(|m| self.machines.get(m))
                    .map(|m| m.name.clone())
                    .unwrap_or_else(|| "cloud".to_owned());
                let copy_path = pf::conflict_path(path, &who, now, |p| {
                    self.live_at(project, owner.as_ref(), p).is_some()
                });
                let seq = self.next_seq(project);
                let copy = ProjectFileId::new(new_id());
                self.files.files.insert(
                    copy.clone(),
                    File {
                        project: project.clone(),
                        owner,
                        path: copy_path,
                        state: FileState::Live,
                        seq,
                        conflict_of: Some((original.clone(), template.base)),
                        versions: vec![version(1, VersionKind::Write)],
                        deleted_at: None,
                    },
                );
                self.files
                    .copies
                    .insert(write, (original.clone(), copy.clone()));
                self.stale_with_copy(&original, &copy, now)
            }
        }
    }

    pub(super) fn stale_with_copy(
        &self,
        original: &ProjectFileId,
        copy: &ProjectFileId,
        now: Millis,
    ) -> Answer {
        let copy_view = self.file_view(copy, now);
        refusal_with(
            Refusal::with_message(Code::Stale, pf::stale_message(&copy_view.path)),
            Current::ProjectFile(Box::new(ProjectFileNow {
                file: self.file_view(original, now),
                conflict_copy: Some(copy_view),
            })),
        )
    }

    pub(super) fn delete_file(
        &mut self,
        user: &UserId,
        machine: Option<&MachineId>,
        file: &ProjectFileId,
        req: &ProjectFileDelete,
        surface: Surface,
        now: Millis,
    ) -> Answer {
        let Some(f) = self.files.files.get(file).filter(|f| self.sees(user, f)) else {
            return refusal(Refusal::new(Code::NotFound));
        };
        if let Some(v) = f.versions.iter().find(|v| v.write == req.write) {
            return if v.kind == VersionKind::Delete {
                one(200, self.file_view(file, now), now)
            } else {
                refusal(Refusal::new(Code::IdReused))
            };
        }
        if !surface.is_person() {
            return refusal(Refusal::with_message(
                Code::NotAllowed,
                "Only a person deletes a project file.",
            ));
        }
        let head = f.head().version;
        if let Err(r) = pf::file_step(
            f.state,
            f.status(now),
            pf::FileMove::Delete {
                seen: req.seen_version,
                head,
            },
        ) {
            return match r.code {
                Code::Stale => refusal_with(
                    r,
                    Current::ProjectFile(Box::new(ProjectFileNow {
                        file: self.file_view(file, now),
                        conflict_copy: None,
                    })),
                ),
                _ => refusal(r),
            };
        }
        let project = f.project.clone();
        let seq = self.next_seq(&project);
        let f = self.files.files.get_mut(file).expect("file");
        f.versions.push(Version {
            write: req.write.clone(),
            version: head + 1,
            kind: VersionKind::Delete,
            base: req.seen_version,
            sha256: None,
            content: None,
            executable: false,
            at: now,
            user: user.clone(),
            machine: machine.cloned(),
            size: 0,
            object: None,
            meta: None,
            purged: false,
        });
        f.state = FileState::Deleted;
        f.deleted_at = Some(now);
        f.seq = seq;
        one(200, self.file_view(file, now), now)
    }

    /// A person's answer to a conflict copy, as the server takes it: keep both makes the copy a
    /// file of its own (no new version, a new change number); use the copy writes the copy's
    /// content as the original's next version and deletes the copy, together. The same write
    /// id again gets the same answer.
    pub(super) fn resolve_file(
        &mut self,
        caller: &Caller,
        team: &TeamId,
        copy: &ProjectFileId,
        req: &ProjectFileResolve,
        surface: Surface,
        now: Millis,
    ) -> Answer {
        let Some(c) = self
            .files
            .files
            .get(copy)
            .filter(|f| self.reaches(caller, f))
        else {
            return refusal(Refusal::new(Code::NotFound));
        };
        if let Some((done, shown)) = self.files.resolved.get(&req.write) {
            return if done == copy {
                one(200, self.file_view(shown, now), now)
            } else {
                refusal(Refusal::new(Code::IdReused))
            };
        }
        let action = req.action.0;
        let original = c.conflict_of.as_ref().map(|(o, _)| o.clone());
        let reader = pf::Reader {
            role: self.role(team, &caller.user),
            surface,
            via_cloud_key: caller.scope.is_some(),
        };
        let copy_status = c.status(now);
        let o = original.as_ref().and_then(|o| self.files.files.get(o));
        if let Err(r) = pf::resolve(
            action,
            copy_status,
            copy_status == FileStatus::Live && c.conflict_of.is_some(),
            o.map(|o| (o.status(now), o.head().version)),
            req.seen_original,
            &reader,
        ) {
            let shown = match (&original, r.code) {
                (Some(o), Code::Stale) => o.clone(),
                _ => copy.clone(),
            };
            return refusal_with(
                r,
                Current::ProjectFile(Box::new(ProjectFileNow {
                    file: self.file_view(&shown, now),
                    conflict_copy: None,
                })),
            );
        }
        let project = c.project.clone();
        let shown = match action {
            ResolveAction::KeepBoth => {
                let seq = self.next_seq(&project);
                let c = self.files.files.get_mut(copy).expect("copy");
                c.conflict_of = None;
                c.seq = seq;
                copy.clone()
            }
            ResolveAction::UseCopy => {
                let o = original.expect("the rule checked the original");
                if self.files.files[&o].state != FileState::Live {
                    return refusal_with(
                        Refusal::with_message(
                            Code::WrongState,
                            "The original file was deleted. Keep both, or restore the original first.",
                        ),
                        Current::ProjectFile(Box::new(ProjectFileNow {
                            file: self.file_view(&o, now),
                            conflict_copy: None,
                        })),
                    );
                }
                let head = self.files.files[copy].head().clone();
                let seq = self.next_seq(&project);
                let f = self.files.files.get_mut(&o).expect("original");
                let n = f.head().version + 1;
                let base = f.head().version;
                f.versions.push(Version {
                    write: req.write.clone(),
                    version: n,
                    kind: VersionKind::Write,
                    base,
                    at: now,
                    user: caller.user.clone(),
                    machine: Some(caller.machine.clone()),
                    ..head.clone()
                });
                f.seq = seq;
                let seq = self.next_seq(&project);
                let c = self.files.files.get_mut(copy).expect("copy");
                c.versions.push(Version {
                    write: FileWriteId::new(new_id()),
                    version: head.version + 1,
                    kind: VersionKind::Delete,
                    base: head.version,
                    sha256: None,
                    content: None,
                    executable: head.executable,
                    at: now,
                    user: caller.user.clone(),
                    machine: Some(caller.machine.clone()),
                    size: 0,
                    object: None,
                    meta: None,
                    purged: false,
                });
                c.state = FileState::Deleted;
                c.deleted_at = Some(now);
                c.conflict_of = None;
                c.seq = seq;
                o
            }
        };
        self.files
            .resolved
            .insert(req.write.clone(), (copy.clone(), shown.clone()));
        one(200, self.file_view(&shown, now), now)
    }
}

/// The answer to a project route, or `None` for any other route. The caller is a member of
/// `team` (checked before).
pub(super) fn route(
    w: &mut World,
    caller: &Caller,
    team: &TeamId,
    m: &api::routes::Matched<'_>,
    body: &[u8],
    now: Millis,
) -> Option<Answer> {
    let name = m.route.name;
    if !api::routes::PROJECT_ROUTES.contains(&name) {
        return None;
    }
    macro_rules! parse {
        () => {
            match super::parse(body) {
                Ok(v) => v,
                Err(a) => return Some(a),
            }
        };
    }
    let p = |n: &str| m.param(n).unwrap_or("").to_owned();
    // Routes of a repository.
    if name == "repository_project" || name == "repository_project_set" {
        let repo = RepositoryId::new(p("repository"));
        if !w.repositories.get(&repo).is_some_and(|r| &r.team == team) {
            return Some(refusal(Refusal::new(Code::NotFound)));
        }
        if name == "repository_project" {
            return Some(match w.files.repository_project.get(&repo).cloned() {
                Some(id) => one(
                    200,
                    RepositoryProject {
                        project: w.project_view(&id),
                        shortcuts: w.repository_shortcuts(&repo),
                        attached_now: false,
                    },
                    now,
                ),
                None => refusal(Refusal::new(Code::NotFound)),
            });
        }
        let req: RepositoryProjectSet = parse!();
        let actor = Actor {
            surface: surface_of(w),
            role: w.role(team, &caller.user),
            is_holders_person: false,
            is_sender: false,
        };
        let wanted = w.files.projects.get(&req.project);
        let facts = rules::project::RepositoryProjectFacts {
            actor,
            current: w
                .files
                .repository_project
                .get(&repo)
                .map(|p| p.as_str().to_owned()),
            wanted_exists: wanted.is_some_and(|p| p.state == ProjectState::Active),
            wanted_same_team: wanted.is_some_and(|p| &p.team == team),
            seen: req.seen.as_ref().map(|s| s.as_str().to_owned()),
        };
        return Some(
            match rules::project::set_repository_project(&facts, req.project.as_str()) {
                Err(r) if r.code == Code::Stale => {
                    let current = w.files.repository_project[&repo].clone();
                    refusal_with(r, Current::Project(w.project_view(&current)))
                }
                Err(r) => refusal(r),
                Ok(rules::project::SetOutcome::Same) => {
                    let current = w.files.repository_project[&repo].clone();
                    one(
                        200,
                        RepositoryProject {
                            project: w.project_view(&current),
                            shortcuts: w.repository_shortcuts(&repo),
                            attached_now: false,
                        },
                        now,
                    )
                }
                Ok(outcome) => {
                    if !w.files.projects.contains_key(&req.project) {
                        let wanted = req.name.clone().unwrap_or_else(|| {
                            rules::project::name_from(&w.repositories[&repo].name)
                        });
                        let name = w.free_name(team, &wanted);
                        if let Err(a) = w.put_project(team, &req.project, &name, now) {
                            return Some(a);
                        }
                    }
                    w.files
                        .repository_project
                        .insert(repo.clone(), req.project.clone());
                    one(
                        200,
                        RepositoryProject {
                            project: w.project_view(&req.project),
                            shortcuts: w.repository_shortcuts(&repo),
                            attached_now: outcome == rules::project::SetOutcome::Attached,
                        },
                        now,
                    )
                }
            },
        );
    }
    if name == "projects" {
        let ids: Vec<ProjectId> = w
            .files
            .projects
            .iter()
            .filter(|(_, p)| &p.team == team && p.state == ProjectState::Active)
            .map(|(id, _)| id.clone())
            .collect();
        let projects = ids.iter().map(|id| w.project_view(id)).collect();
        return Some(one(
            200,
            Projects {
                projects,
                team: None,
            },
            now,
        ));
    }
    let project = ProjectId::new(p("project"));
    if name == "project" {
        let req: ProjectPut = parse!();
        return Some(match w.put_project(team, &project, &req.name, now) {
            Ok(_) => one(200, w.project_view(&project), now),
            Err(a) => a,
        });
    }
    if !w
        .files
        .projects
        .get(&project)
        .is_some_and(|p| &p.team == team && p.state == ProjectState::Active)
    {
        return Some(refusal(Refusal::new(Code::NotFound)));
    }
    let file = ProjectFileId::new(p("file"));
    if let Some(a) = super::big_files::route(w, caller, &project, &file, m, body, now) {
        return Some(a);
    }
    let visible = |w: &World, id: &ProjectFileId| w.finds(caller, &project, id, now);
    Some(match name {
        "project_changes" => {
            let last = w.files.projects[&project].last_seq;
            let after: i64 = m
                .query_value("after")
                .and_then(|a| a.parse().ok())
                .unwrap_or(0);
            let limit: usize = m
                .query_value("limit")
                .and_then(|a| a.parse().ok())
                .unwrap_or(pf::LIST_LIMIT)
                .min(pf::LIST_LIMIT);
            let reset = after > last;
            let after = if reset { 0 } else { after };
            let mut changed: Vec<(i64, ProjectFileId)> = w
                .files
                .files
                .iter()
                .filter(|(_, f)| f.project == project && f.seq > after)
                .filter(|(_, f)| w.reaches(caller, f))
                .map(|(id, f)| (f.seq, id.clone()))
                .collect();
            changed.sort();
            let more = changed.len() > limit;
            changed.truncate(limit);
            let next_after = if more {
                changed.last().map_or(after, |(s, _)| *s)
            } else {
                last
            };
            let files = changed.iter().map(|(_, id)| w.file_view(id, now)).collect();
            one(
                200,
                ProjectChanges {
                    project: ProjectRef {
                        id: project.clone(),
                        name: w.files.projects[&project].name.clone(),
                    },
                    files,
                    next_after,
                    more,
                    reset,
                },
                now,
            )
        }
        "project_files" => {
            let prefix = m.query_value("prefix").unwrap_or("").to_owned();
            let state = if m.query_value("deleted") == Some("true") {
                FileState::Deleted
            } else {
                FileState::Live
            };
            let ids: Vec<ProjectFileId> = w
                .files
                .files
                .iter()
                .filter(|(_, f)| {
                    f.project == project
                        && f.state == state
                        && f.path.starts_with(&prefix)
                        && w.reaches(caller, f)
                })
                .map(|(id, _)| id.clone())
                .collect();
            let files = ids.iter().map(|id| w.file_view(id, now)).collect();
            one(
                200,
                ProjectFiles {
                    project: w.project_view(&project),
                    files,
                    more: false,
                },
                now,
            )
        }
        "project_file" => {
            if !visible(w, &file) {
                return Some(refusal(Refusal::new(Code::NotFound)));
            }
            let f = &w.files.files[&file];
            let wanted: Option<i64> = m.query_value("version").and_then(|v| v.parse().ok());
            let v = match wanted {
                Some(n) => f.versions.iter().find(|v| v.version == n),
                None => f
                    .versions
                    .iter()
                    .rev()
                    .find(|v| v.kind != VersionKind::Delete),
            };
            let Some(v) = v else {
                return Some(refusal(Refusal::new(Code::NotFound)));
            };
            if v.kind == VersionKind::Delete {
                return Some(refusal(Refusal::with_message(
                    Code::NotFound,
                    "That version is a delete: it has no content.",
                )));
            }
            // The server checks the place before the status: a purged version in the bucket
            // gets this answer too.
            if v.object.is_some() {
                return Some(refusal(Refusal::with_message(
                    Code::WrongState,
                    "This version is in file storage, not in the database: read it with its \
                     link (project_file_link).",
                )));
            }
            match &v.content {
                Some(content) => one(
                    200,
                    ProjectFileContent {
                        file: w.file_view(&file, now),
                        version: w.version_view(v),
                        content: b64(content),
                    },
                    now,
                ),
                None => refusal(Refusal::with_message(
                    Code::Expired,
                    "This version is no longer kept.",
                )),
            }
        }
        "project_file_versions" => {
            if !visible(w, &file) {
                return Some(refusal(Refusal::new(Code::NotFound)));
            }
            let versions = w.files.files[&file]
                .versions
                .iter()
                .rev()
                .map(|v| w.version_view(v))
                .collect();
            one(
                200,
                ProjectFileVersions {
                    file: w.file_view(&file, now),
                    versions,
                },
                now,
            )
        }
        "project_file_write" => {
            let req: ProjectFileWrite = parse!();
            let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(&req.content) else {
                return Some(bad("The content isn't base64."));
            };
            if sha_hex(&bytes) != req.sha256 {
                return Some(bad("The content doesn't match its SHA-256."));
            }
            let write = FileWriteId::new(p("write"));
            w.write_file(
                &caller.user,
                Some(&caller.machine),
                &project,
                file,
                write,
                &req,
                bytes,
                now,
            )
        }
        "project_file_delete" => {
            let req: ProjectFileDelete = parse!();
            let surface = surface_of(w);
            w.delete_file(
                &caller.user,
                Some(&caller.machine),
                &file,
                &req,
                surface,
                now,
            )
        }
        "project_file_purge" | "project_file_purge_versions" => {
            let whole = name == "project_file_purge";
            // `ProjectFilePurgeVersions` has the same one field.
            let req: ProjectFilePurge = parse!();
            let seen = req.seen_version;
            if !visible(w, &file) {
                return Some(refusal(Refusal::new(Code::NotFound)));
            }
            let f = w.files.files.get_mut(&file).expect("file");
            let wanted = if whole {
                FileState::Deleted
            } else {
                FileState::Live
            };
            if f.state != wanted {
                return Some(refusal(Refusal::new(Code::WrongState)));
            }
            let head = f.head().version;
            if seen != head {
                return Some(refusal(Refusal::new(Code::Stale)));
            }
            let mut freed = 0;
            let mut objects = Vec::new();
            for v in f
                .versions
                .iter_mut()
                .filter(|v| (whole || v.version != head) && !v.purged && v.sha256.is_some())
            {
                v.purged = true;
                freed += v.content.take().map_or(0, |c| c.len() as i64);
                // A version in the bucket keeps its object's name.
                if let Some(o) = &v.object {
                    freed += v.size;
                    objects.push(o.clone());
                }
            }
            // An object goes when no version kept still names it (a conflict copy can).
            for o in objects {
                let named = w
                    .files
                    .files
                    .values()
                    .flat_map(|f| &f.versions)
                    .any(|v| !v.purged && v.object.as_ref() == Some(&o));
                if !named {
                    w.bucket.remove(&o);
                }
            }
            let f = w.files.files.get_mut(&file).expect("file");
            if whole {
                f.state = FileState::Purged;
            }
            one(
                200,
                ProjectFilePurged {
                    file: w.file_view(&file, now),
                    freed_bytes: freed,
                },
                now,
            )
        }
        "project_empty_deleted" => {
            let req: ProjectEmptyDeleted = parse!();
            if !w.role(team, &caller.user).is_some_and(|r| r.is_admin()) {
                return Some(refusal(Refusal::new(Code::NotAllowed)));
            }
            let ids: Vec<ProjectFileId> = w
                .files
                .files
                .iter()
                .filter(|(_, f)| {
                    f.project == project
                        && f.state == FileState::Deleted
                        && f.seq <= req.seen_seq
                        && w.reaches(caller, f)
                })
                .map(|(id, _)| id.clone())
                .collect();
            let mut freed = 0;
            for id in &ids {
                let f = w.files.files.get_mut(id).expect("file");
                for v in &mut f.versions {
                    freed += v.content.take().map_or(0, |c| c.len() as i64);
                }
                f.state = FileState::Purged;
            }
            one(
                200,
                ProjectEmptied {
                    project: w.project_view(&project),
                    files: ids.len() as i64,
                    freed_bytes: freed,
                },
                now,
            )
        }
        "project_file_resolve" => {
            let req: ProjectFileResolve = parse!();
            let surface = surface_of(w);
            w.resolve_file(caller, team, &file, &req, surface, now)
        }
        _ => refusal(Refusal::with_message(
            Code::NotFound,
            format!("The test server doesn't answer {name}."),
        )),
    })
}

/// A file as a test reads it from the server.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServerFile {
    pub id: ProjectFileId,
    pub path: String,
    pub state: FileState,
    pub version: i64,
    /// The newest content; `None` after a delete.
    pub content: Option<Vec<u8>>,
    pub executable: bool,
    /// For a conflict copy: the file it was meant for.
    pub conflict_of: Option<ProjectFileId>,
}

impl super::FakeServer {
    /// Makes a project of a team, as a member would. Returns its id.
    pub fn add_project(&self, team: &TeamId, name: &str) -> ProjectId {
        let now = self.clock.now();
        let id = ProjectId::new(new_id());
        self.with(|w| w.put_project(team, &id, name, now).map(|_| ()))
            .unwrap_or_else(|a| panic!("project {name}: {a:?}"));
        id
    }

    /// The project of a repository, if it has one.
    pub fn project_of(&self, repository: &RepositoryId) -> Option<ProjectId> {
        self.with(|w| w.files.repository_project.get(repository).cloned())
    }

    /// Every file of a project, personal ones too, by path.
    pub fn project_files(&self, project: &ProjectId) -> Vec<ServerFile> {
        self.with(|w| {
            let mut out: Vec<ServerFile> = w
                .files
                .files
                .iter()
                .filter(|(_, f)| &f.project == project)
                .map(|(id, f)| ServerFile {
                    id: id.clone(),
                    path: f.path.clone(),
                    state: f.state,
                    version: f.head().version,
                    content: f.head().content.clone().or_else(|| {
                        f.head()
                            .object
                            .as_ref()
                            .and_then(|o| w.bucket.get(o).cloned())
                    }),
                    executable: f.head().executable,
                    conflict_of: f.conflict_of.as_ref().map(|c| c.0.clone()),
                })
                .collect();
            out.sort_by(|a, b| a.path.cmp(&b.path));
            out
        })
    }

    /// A teammate's save, as the server takes it: `base` is the version they saw (0: new).
    /// Returns the status and the answer.
    pub fn save_project_file(
        &self,
        person: &super::TestPerson,
        project: &ProjectId,
        path: &str,
        bytes: &[u8],
        base: i64,
    ) -> (u16, serde_json::Value) {
        let now = self.clock.now();
        self.with(|w| {
            let owner = (pf::visibility(path) == Visibility::Personal).then(|| person.id.clone());
            let file = w
                .live_at(project, owner.as_ref(), path)
                .or_else(|| {
                    w.files
                        .files
                        .iter()
                        .find(|(_, f)| &f.project == project && f.path == path)
                        .map(|(id, _)| id.clone())
                })
                .unwrap_or_else(|| ProjectFileId::new(new_id()));
            let req = ProjectFileWrite {
                path: path.to_owned(),
                base_version: base,
                content: b64(bytes),
                sha256: sha_hex(bytes),
                executable: false,
                session: None,
            };
            w.write_file(
                &person.id,
                None,
                project,
                file,
                FileWriteId::new(new_id()),
                &req,
                bytes.to_vec(),
                now,
            )
        })
    }

    /// Gives a stored file another path with no check: what a server with older rules, or one
    /// that isn't ours, may name.
    pub fn set_project_file_path(&self, file: &ProjectFileId, path: &str) {
        self.with(|w| {
            let f = w.files.files.get_mut(file).expect("the file");
            f.path = path.to_owned();
        })
    }

    /// Counts `bytes` more as stored in a project, as old versions would: what fills it to
    /// `quota_full` without writing 2 GiB. 0 takes it back.
    pub fn fill_project(&self, project: &ProjectId, bytes: i64) {
        self.with(|w| {
            w.files.filled.insert(project.clone(), bytes);
        })
    }

    /// A teammate deletes a file, having seen its newest version.
    pub fn delete_project_file(
        &self,
        person: &super::TestPerson,
        file: &ProjectFileId,
    ) -> (u16, serde_json::Value) {
        let now = self.clock.now();
        self.with(|w| {
            let Some(head) = w.files.files.get(file).map(|f| f.head().version) else {
                return refusal(Refusal::new(Code::NotFound));
            };
            let req = ProjectFileDelete {
                write: FileWriteId::new(new_id()),
                seen_version: head,
            };
            w.delete_file(&person.id, None, file, &req, Surface::Browser, now)
        })
    }

    /// The server clears a personal file, as it does once its person was out of the team for longer
    /// than their files are kept. It is no change that a list names: its version and place there stay.
    pub fn clear_personal_file(&self, file: &ProjectFileId) {
        let now = self.clock.now();
        self.with(|w| {
            let f = w.files.files.get_mut(file).expect("the file");
            assert!(f.owner.is_some(), "a shared file is never cleared");
            f.state = FileState::Purged;
            f.deleted_at.get_or_insert(now);
            for v in &mut f.versions {
                v.content = None;
                v.purged = true;
            }
        })
    }

    /// The server is put back to an earlier copy, from when the file was at `version`.
    pub fn put_back_project_file(&self, file: &ProjectFileId, version: i64) {
        self.with(|w| {
            let f = w.files.files.get_mut(file).expect("the file");
            f.versions.retain(|v| v.version <= version);
            f.state = match f.head().kind {
                VersionKind::Delete => FileState::Deleted,
                _ => FileState::Live,
            };
        })
    }

    /// Whether any request body so far held `needle` (a file's content goes as base64, so it is
    /// looked for both as it is and encoded).
    pub fn any_body_holds(&self, needle: &[u8]) -> bool {
        let encoded = b64(needle);
        self.with(|w| {
            w.bodies.iter().any(|b| {
                let has = |n: &[u8]| !n.is_empty() && b.windows(n.len()).any(|x| x == n);
                has(needle) || has(encoded.trim_end_matches('=').as_bytes())
            })
        })
    }
}
