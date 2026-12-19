//! Big project files on this machine: what a file is (its kind and facts), whether its bytes are
//! here, Get, Free and Cancel, the machine's transfers, adding a file from anywhere on this
//! machine, and the setting "Auto-download project files up to".
//!
//! The core decides all of it (`rules::project_presence`, `rules::project_media`) and sends it
//! on each file (`LocalFileView::stored`). This keeps what it sent and the state of the buttons,
//! and makes the props. A file without `stored` (an older core, or a file not sent yet) is drawn
//! as before.

use std::collections::BTreeMap;

use api::project::LocalFileView;
use api::project_media::{LocalFilesSettings, LocalTransferView, LocalTransfers};
use api::{OpenWord, ProjectFileId, ProjectId};
use hot_ui::HotValue;
use rules::project_file::{Place, size_words};
use rules::project_media::{FileKind, facts_line};
use rules::project_presence::{Presence, PresenceAction};
use rules::{ClosedList, Millis};

use crate::files::{Act, ActMove};
use crate::load::{Failure, Load};
use crate::style::Tone;

/// The choices of "Auto-download project files up to", in bytes; only those within the bounds the
/// core gives are offered, and the value now is always one of them.
pub const FETCH_CHOICES: [i64; 5] = [
    1_048_576,
    25 * 1_048_576,
    100 * 1_048_576,
    1_073_741_824,
    5 * 1_073_741_824,
];

/// The setting's title on Settings.
pub const FETCH_UP_TO_TITLE: &str = "Auto-download project files up to";

/// What Files keeps about big files.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Media {
    /// Get, Free or Cancel of each file: one at a time per file.
    pub acts: BTreeMap<ProjectFileId, Act<PresenceAction>>,
    /// Every transfer of this machine, read while any runs.
    pub transfers: Load<LocalTransfers>,
    /// The machine's setting of project files.
    pub settings: Load<LocalFilesSettings>,
    pub settings_busy: bool,
    /// Why the last change of the setting didn't happen.
    pub settings_said: Option<String>,
    /// Files being added, by request: the project and the file's name.
    pub puts: BTreeMap<u64, (ProjectId, String)>,
    /// Why the last file added wasn't, and in which project.
    pub put_said: Option<(ProjectId, String)>,
}

/// The kind of a file, as `rules` words it.
fn kind_of(s: &api::project_media::LocalStoredView) -> Option<FileKind> {
    s.kind.as_ref().and_then(OpenWord::known)
}

/// The picture drawn for a file of this kind where it has no preview: no service makes
/// previews of videos, sounds, PDFs or archives, and a picture's may not be made yet. `file`
/// for text and for a file whose kind the core didn't read; `kind-other` for a kind this
/// version doesn't know. The web app draws the same pictures (`web/src/screens/kind-picture.tsx`
/// in the server's repository).
pub fn kind_icon(kind: Option<FileKind>, read: bool) -> &'static str {
    match kind {
        Some(FileKind::Picture) => "kind-picture",
        Some(FileKind::Video) => "kind-video",
        Some(FileKind::Sound) => "kind-sound",
        Some(FileKind::Pdf) => "kind-pdf",
        Some(FileKind::Archive) => "kind-archive",
        Some(FileKind::Other) => "kind-other",
        Some(FileKind::Text) => "file",
        None if read => "kind-other",
        None => "file",
    }
}

fn label<T: ClosedList>(w: &OpenWord<T>) -> String {
    w.known()
        .map_or_else(|| w.as_str().to_owned(), |k| k.label().to_owned())
}

/// The tone of where a big file is.
pub fn presence_tone(p: Option<Presence>) -> Tone {
    match p {
        Some(Presence::Here) => Tone::Ok,
        Some(Presence::Coming | Presence::Going) => Tone::Wait,
        Some(Presence::NotHere) | None => Tone::Off,
    }
}

/// "12 MiB of 38 MiB".
pub fn done_of_total(done: i64, total: i64) -> String {
    format!(
        "{} of {}",
        size_words(done.max(0)),
        size_words(total.max(0))
    )
}

/// One transfer, as a line.
pub fn transfer_props(t: &LocalTransferView) -> TransferProps {
    let fraction = if t.total_bytes > 0 {
        (t.done_bytes as f64 / t.total_bytes as f64).clamp(0.0, 1.0) as f32
    } else {
        0.0
    };
    TransferProps {
        file: t.file.as_str().to_owned(),
        path: t.path.clone(),
        direction: label(&t.direction),
        line: done_of_total(t.done_bytes, t.total_bytes),
        fraction,
    }
}

impl Media {
    /// The transfers of this machine now, as the last read said.
    pub fn transfers_now(&self) -> &[LocalTransferView] {
        self.transfers
            .data()
            .map_or(&[], |t| t.transfers.as_slice())
    }

    /// Whether the transfers are worth reading on the clock: one ran at the last read, or a
    /// file on screen says its bytes are going.
    pub fn wants_transfers<'a>(&self, files: impl IntoIterator<Item = &'a LocalFileView>) -> bool {
        !self.transfers_now().is_empty()
            || files.into_iter().any(|f| {
                f.stored.as_ref().is_some_and(|s| {
                    s.transfer.is_some()
                        || matches!(
                            s.presence.as_ref().and_then(OpenWord::known),
                            Some(Presence::Coming | Presence::Going)
                        )
                })
            })
    }

    /// A file's own transfer: the newest read of the machine's transfers, else the file's.
    fn transfer_of<'a>(&'a self, f: &'a LocalFileView) -> Option<&'a LocalTransferView> {
        let from_file = f.stored.as_ref().and_then(|s| s.transfer.as_ref());
        match self.transfers.data() {
            Some(t) if self.transfers.generation() > 0 => t
                .transfers
                .iter()
                .find(|t| {
                    t.file == f.id && from_file.is_none_or(|own| own.direction == t.direction)
                })
                .or(from_file),
            _ => from_file,
        }
    }

    /// What a file is and where its bytes are, for its row and its view. `None` for a file
    /// without `stored`: it is drawn as before.
    pub fn stored_props(&self, f: &LocalFileView, enabled: bool) -> Option<StoredProps> {
        let s = f.stored.as_ref()?;
        let kind = kind_of(s);
        let presence = s.presence.as_ref().and_then(OpenWord::known);
        let in_bucket = s.place.known() == Some(Place::Bucket);
        let act = self.acts.get(&f.id);
        let busy = act.and_then(Act::asked).copied();
        let actions = s
            .actions
            .iter()
            .map(|a| {
                let known = a.action.known();
                PresenceButtonProps {
                    action: a.action.as_str().to_owned(),
                    label: label(&a.action),
                    enabled: enabled && a.allowed && busy.is_none(),
                    allowed: a.allowed,
                    reason: (!a.allowed).then(|| a.reason.clone()).flatten(),
                    busy: busy.is_some() && busy == known,
                }
            })
            .collect();
        let facts = match (kind, &s.media_type, f.size) {
            (Some(k), Some(m), Some(size)) if k != FileKind::Text => Some(facts_line(
                k,
                m,
                size,
                &s.facts.as_ref().map(|x| x.rules()).unwrap_or_default(),
            )),
            _ => None,
        };
        Some(StoredProps {
            kind: s.kind.as_ref().map(label),
            text: kind == Some(FileKind::Text),
            picture: kind == Some(FileKind::Picture),
            presence: if in_bucket {
                s.presence.as_ref().map(label)
            } else {
                None
            },
            presence_tone: presence_tone(presence),
            here: !in_bucket || presence == Some(Presence::Here),
            preview: s.preview_path.clone(),
            icon: kind_icon(kind, s.kind.is_some()).to_owned(),
            transfer: self.transfer_of(f).map(transfer_props),
            actions,
            said: act.and_then(Act::sentence),
            facts,
        })
    }

    /// Sends Get, Free or Cancel unless one is already waiting for this file. The request's
    /// generation is the one given.
    pub fn send(&mut self, file: &ProjectFileId, action: PresenceAction, generation: u64) {
        let act = self.acts.remove(file).unwrap_or_default();
        self.acts.insert(
            file.clone(),
            act.step(ActMove::Send {
                ask: action,
                generation,
            }),
        );
    }

    /// Whether an action of this file waits for the core.
    pub fn busy(&self, file: &ProjectFileId) -> bool {
        self.acts.get(file).is_some_and(Act::busy)
    }

    /// The core answered an action: its answer is the file now, already put in the list, so
    /// the button is settled at once.
    pub fn answered(&mut self, file: &ProjectFileId, generation: u64, result: Result<(), Failure>) {
        if let Some(act) = self.acts.remove(file) {
            let act = act
                .step(ActMove::Answered {
                    generation,
                    result,
                    read: generation,
                })
                .step(ActMove::Read { generation });
            if act != Act::Idle {
                self.acts.insert(file.clone(), act);
            }
        }
    }

    /// The setting's props, once the core said it.
    pub fn settings_props(&self, may_write: bool) -> Option<FetchSettingProps> {
        let s = self.settings.data()?;
        let mut values: Vec<i64> = FETCH_CHOICES
            .iter()
            .copied()
            .filter(|v| (s.fetch_up_to_min..=s.fetch_up_to_max).contains(v))
            .collect();
        if !values.contains(&s.fetch_up_to) {
            values.push(s.fetch_up_to);
            values.sort_unstable();
        }
        Some(FetchSettingProps {
            title: FETCH_UP_TO_TITLE.to_owned(),
            note: format!(
                "Larger files appear as \u{201c}{}\u{201d} until you select Get.",
                Presence::NotHere.label()
            ),
            choices: values
                .into_iter()
                .map(|v| FetchChoiceProps {
                    bytes: v,
                    label: size_words(v),
                    selected: v == s.fetch_up_to,
                })
                .collect(),
            enabled: may_write && !self.settings_busy,
            said: self.settings_said.clone(),
        })
    }

    /// The machine's transfers, a line each.
    pub fn transfer_rows(&self) -> Vec<TransferProps> {
        self.transfers_now().iter().map(transfer_props).collect()
    }

    /// Adding files to `project`: what is being added, and why the last one wasn't.
    pub fn add_props(&self, project: &ProjectId, enabled: bool) -> AddFileProps {
        let names: Vec<&str> = self
            .puts
            .values()
            .filter(|(p, _)| p == project)
            .map(|(_, n)| n.as_str())
            .collect();
        AddFileProps {
            enabled,
            adding: (!names.is_empty()).then(|| format!("Adding {}…", names.join(", "))),
            said: self
                .put_said
                .as_ref()
                .filter(|(p, _)| p == project)
                .map(|(_, s)| s.clone()),
        }
    }
}

/// The last part of a path on this machine, as the file's name in the project.
pub fn file_name(path: &str) -> Option<String> {
    let name = path
        .trim_end_matches(['/', '\\'])
        .rsplit(['/', '\\'])
        .next()?;
    (!name.is_empty()).then(|| name.to_owned())
}

/// What a file is and where its bytes are.
#[derive(Clone, Debug, PartialEq, HotValue)]
pub struct StoredProps {
    /// "Picture", "Video": `rules`' word for its kind, when the core read it.
    pub kind: Option<String>,
    /// Its kind is text: it is shown as before.
    pub text: bool,
    pub picture: bool,
    /// For a file in the bucket: "Not on this machine", "Coming to this machine".
    pub presence: Option<String>,
    pub presence_tone: Tone,
    /// Its bytes are in the folder.
    pub here: bool,
    /// A preview picture on this machine, as a full path. It may be missing or unreadable: the
    /// screen draws [`StoredProps::icon`] then.
    pub preview: Option<String>,
    /// The picture of the file's kind, drawn where it has no preview ([`kind_icon`]).
    pub icon: String,
    pub transfer: Option<TransferProps>,
    /// Get, Free, Cancel as the core offers them, in its order.
    pub actions: Vec<PresenceButtonProps>,
    /// What the last action ended with, when it didn't happen.
    pub said: Option<String>,
    /// "Picture, image/png, 6000 × 4000 pixels, 38 MiB." for a file that isn't text.
    pub facts: Option<String>,
}

/// One action about where a file is.
#[derive(Clone, Debug, PartialEq, HotValue)]
pub struct PresenceButtonProps {
    /// `get`, `free`, `cancel`.
    pub action: String,
    /// "Get", "Free", "Cancel".
    pub label: String,
    /// The core allows it now.
    pub allowed: bool,
    /// It may be pressed: allowed, writes on, and no action of this file waiting.
    pub enabled: bool,
    /// Why not, from the core.
    pub reason: Option<String>,
    /// It was pressed and waits for the core.
    pub busy: bool,
}

/// A transfer of a big file.
#[derive(Clone, Debug, PartialEq, HotValue)]
pub struct TransferProps {
    pub file: String,
    pub path: String,
    /// "Getting", "Sending".
    pub direction: String,
    /// "12 MiB of 38 MiB".
    pub line: String,
    /// Done, from 0 to 1.
    pub fraction: f32,
}

/// "Auto-download project files up to" on Settings.
#[derive(Clone, Debug, PartialEq, HotValue)]
pub struct FetchSettingProps {
    pub title: String,
    pub note: String,
    pub choices: Vec<FetchChoiceProps>,
    pub enabled: bool,
    pub said: Option<String>,
}

/// One choice of the setting.
#[derive(Clone, Debug, PartialEq, HotValue)]
pub struct FetchChoiceProps {
    pub bytes: i64,
    /// "25 MiB".
    pub label: String,
    pub selected: bool,
}

/// Adding a file from this machine to the open project.
#[derive(Clone, Debug, PartialEq, Default, HotValue)]
pub struct AddFileProps {
    pub enabled: bool,
    /// "Adding talk.mov…" while the core copies it.
    pub adding: Option<String>,
    /// Why the last file wasn't added.
    pub said: Option<String>,
}

/// Whether the transfers are due again on the clock: `every` after the last answer, or after a
/// request that got no answer for six times as long (an answer the core never sent).
pub fn transfers_due(load: &Load<LocalTransfers>, now: Millis, every: Millis) -> bool {
    match load {
        Load::Waiting { since, .. } => !(*since + Millis(every.0 * 6)).is_after(now),
        _ => load
            .last()
            .is_none_or(|shown| !(shown.at + every).is_after(now)),
    }
}
