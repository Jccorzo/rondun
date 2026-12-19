//! Big project files in the app: Get, Free and Cancel sent to the core and their answers put in
//! the list; the machine's transfers read while any runs; a file added from this machine (by
//! the picker or dropped on the list); and "Auto-download project files up to" on Settings. The
//! state and its props are `crate::media`.

use api::project::LocalFileView;
use api::project_media::{
    LocalFilePut, LocalFilesSettings, LocalFilesSettingsChange, LocalTransfers,
};
use api::requests::One;
use api::{ProjectFileId, ProjectId};
use rules::Millis;
use rules::project_presence::PresenceAction;

use super::{AppModel, Current, Out, Target, parse};
use crate::load::{Failure, Load};
use crate::media::file_name;

/// What a request about big files waits for.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MediaTarget {
    /// Get, Free or Cancel of a file.
    Act(ProjectId, ProjectFileId),
    /// The machine's transfers.
    Transfers,
    /// The machine's setting of project files.
    Settings,
    /// A change of it.
    SettingsChange,
    /// A file added to a project, by its name there.
    Put(ProjectId),
}

/// How often the transfers are read while one runs: as calm as the other reads on the clock.
pub const TRANSFERS_READ_EVERY: Millis = Millis(api::feed::POLL_EVERY_MS);

type Answer = Result<serde_json::Value, (Failure, Option<Current>)>;

impl AppModel {
    /// Get, Free or Cancel of a file, unless one of this file waits for the core or writes are
    /// off. The core decides whether it may: a refusal is said beside the buttons.
    pub(super) fn presence_act(
        &mut self,
        out: &mut Vec<Out>,
        project: ProjectId,
        file: ProjectFileId,
        action: PresenceAction,
    ) {
        if !self.connection.may_write() || self.files.media.busy(&file) {
            return;
        }
        let route = match action {
            PresenceAction::Get => "local_project_file_get",
            PresenceAction::Free => "local_project_file_free",
            PresenceAction::Cancel => "local_project_file_cancel",
        };
        let g = self.ask(
            out,
            Target::Media(MediaTarget::Act(project.clone(), file.clone())),
            route,
            &[project.as_str(), file.as_str()],
            None,
        );
        self.files.media.send(&file, action, g);
    }

    /// Reads the machine's transfers.
    pub(super) fn read_transfers(&mut self, out: &mut Vec<Out>, now: Millis) {
        let g = self.ask(
            out,
            Target::Media(MediaTarget::Transfers),
            "local_transfers",
            &[],
            None,
        );
        self.files.media.transfers =
            std::mem::take(&mut self.files.media.transfers).request(g, now);
    }

    /// On the clock: the transfers again while one runs or a file on screen says its bytes go.
    pub(super) fn poll_transfers(&mut self, out: &mut Vec<Out>, now: Millis) {
        let shown = self
            .files
            .lists
            .values()
            .filter_map(Load::data)
            .flat_map(|l| l.files.iter());
        if self.files.media.wants_transfers(shown)
            && crate::media::transfers_due(&self.files.media.transfers, now, TRANSFERS_READ_EVERY)
        {
            self.read_transfers(out, now);
        }
    }

    /// Reads the machine's setting of project files.
    pub(super) fn read_files_settings(&mut self, out: &mut Vec<Out>, now: Millis) {
        let g = self.ask(
            out,
            Target::Media(MediaTarget::Settings),
            "local_files_settings",
            &[],
            None,
        );
        self.files.media.settings = std::mem::take(&mut self.files.media.settings).request(g, now);
    }

    /// "Auto-download project files up to": sent against the version on screen.
    pub(super) fn set_fetch_up_to(&mut self, out: &mut Vec<Out>, bytes: i64) {
        let media = &self.files.media;
        let Some(seen) = media.settings.data().map(|s| s.version) else {
            return;
        };
        if !self.connection.may_write() || media.settings_busy {
            return;
        }
        let body = LocalFilesSettingsChange {
            seen_version: seen,
            fetch_up_to: bytes,
        };
        self.ask(
            out,
            Target::Media(MediaTarget::SettingsChange),
            "local_files_settings_change",
            &[],
            Some(serde_json::to_value(body).expect("JSON")),
        );
        self.files.media.settings_busy = true;
        self.files.media.settings_said = None;
    }

    /// Adds files from this machine to the open project, at its top, by their names.
    pub(super) fn put_files(&mut self, out: &mut Vec<Out>, paths: Vec<String>) {
        let Some(project) = self.files.open.clone() else {
            return;
        };
        if !self.connection.may_write() {
            return;
        }
        self.files.media.put_said = None;
        for from in paths {
            let Some(name) = file_name(&from) else {
                continue;
            };
            let body = LocalFilePut {
                from,
                path: name.clone(),
                seen: None,
            };
            let g = self.ask(
                out,
                Target::Media(MediaTarget::Put(project.clone())),
                "local_project_file_put",
                &[project.as_str()],
                Some(serde_json::to_value(body).expect("JSON")),
            );
            self.files.media.puts.insert(g, (project.clone(), name));
        }
    }

    /// Puts a file as the core answered it in its project's list, in place of the one there.
    fn put_in_list(&mut self, project: &ProjectId, file: LocalFileView) {
        if let Some(list) = self.files.lists.get_mut(project).and_then(Load::data_mut) {
            match list.files.iter_mut().find(|f| f.id == file.id) {
                Some(f) => *f = file,
                None => list.files.push(file),
            }
        }
    }

    pub(super) fn media_settled(
        &mut self,
        out: &mut Vec<Out>,
        id: u64,
        target: MediaTarget,
        result: Answer,
        now: Millis,
    ) {
        match target {
            MediaTarget::Act(project, file) => {
                let r = parse::<One<LocalFileView>>(result).map_err(|(f, _)| f);
                let ok = r.is_ok();
                let result = match r {
                    Ok(one) => {
                        self.put_in_list(&project, one.view);
                        Ok(())
                    }
                    Err(f) => Err(f),
                };
                self.files.media.answered(&file, id, result);
                if ok && self.connection.may_write() {
                    self.read_projects(out, now);
                    self.read_transfers(out, now);
                }
            }
            MediaTarget::Transfers => {
                let r = parse::<One<LocalTransfers>>(result)
                    .map(|o| o.view)
                    .map_err(|(f, _)| f);
                let before = self.files.media.transfers_now().len();
                self.files.media.transfers =
                    std::mem::take(&mut self.files.media.transfers).answer(id, r, now);
                // A transfer ended: the lists show where its file is now.
                if self.files.media.transfers.generation() == id
                    && self.files.media.transfers_now().len() < before
                    && self.connection.may_write()
                {
                    self.read_projects(out, now);
                }
            }
            MediaTarget::Settings => {
                let r = parse::<One<LocalFilesSettings>>(result)
                    .map(|o| o.view)
                    .map_err(|(f, _)| f);
                self.files.media.settings =
                    std::mem::take(&mut self.files.media.settings).answer(id, r, now);
            }
            MediaTarget::SettingsChange => {
                self.files.media.settings_busy = false;
                match parse::<One<LocalFilesSettings>>(result) {
                    Ok(saved) => {
                        self.files.media.settings = Load::Shown(crate::load::Shown {
                            data: saved.view,
                            at: now,
                            generation: id,
                        });
                    }
                    Err((f, _)) => {
                        // Another version than the one shown: read it again.
                        if f.status == 409 && self.connection.may_write() {
                            self.read_files_settings(out, now);
                        }
                        self.files.media.settings_said = Some(f.message);
                    }
                }
            }
            MediaTarget::Put(project) => {
                let name = self
                    .files
                    .media
                    .puts
                    .remove(&id)
                    .map(|(_, n)| n)
                    .unwrap_or_default();
                match parse::<One<LocalFileView>>(result) {
                    Ok(one) => {
                        self.put_in_list(&project, one.view);
                        if self.connection.may_write() {
                            self.read_projects(out, now);
                            self.read_transfers(out, now);
                        }
                    }
                    Err((f, _)) => {
                        self.files.media.put_said =
                            Some((project, format!("{name} wasn't added: {}", f.message)));
                    }
                }
            }
        }
    }
}
