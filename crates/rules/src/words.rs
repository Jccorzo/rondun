//! The words screens show: one word per state, from a closed list (plan 01, 3.10; plan 02, 2.1).
//!
//! The server and the local core send one word, the allowed actions ([`crate::actions`]) and
//! their own time. Screens show the word they receive; a word they don't know is shown as it is,
//! with "Update the app to see this properly", never mapped to the nearest known one.

pub use crate::claim::ClaimStatus;
pub use crate::item::ItemStatus;
pub use crate::message::MessageWord;
pub use crate::note::NoteWord;
pub use crate::project::{FolderState, ShortcutStatus};
pub use crate::project_file::{FileStatus, FileWord, HeldBack, VersionStatus, Visibility};
pub use crate::repository::ShareStatus;
pub use crate::session::SessionWord;
pub use crate::setup::ConnectionWord;

use crate::{ClosedList, ListInfo};

/// The sentence a screen shows beside a word it doesn't know.
pub const UNKNOWN_WORD_HINT: &str = "Update the app to see this properly";

/// The lists whose words reach screens, in the order generated files list them.
pub fn screen_words() -> Vec<ListInfo> {
    fn info<T: ClosedList>() -> ListInfo {
        ListInfo {
            list: T::LIST,
            words: T::ALL.iter().map(|m| (m.as_str(), m.label())).collect(),
        }
    }
    vec![
        info::<SessionWord>(),
        info::<crate::attention::SessionGroup>(),
        info::<crate::attention::Card>(),
        info::<crate::attention::Dot>(),
        info::<crate::attention::OthersWord>(),
        info::<crate::attention::AsideWord>(),
        info::<crate::attention::TeamCopyAnswer>(),
        info::<crate::project_file::PlanApproval>(),
        info::<crate::project_file::CopyAnswer>(),
        info::<crate::fence::FenceSupport>(),
        info::<crate::fence::FenceRefusal>(),
        info::<crate::stop::StopKind>(),
        info::<crate::stop::StopState>(),
        info::<crate::settings::ContinueWith>(),
        info::<crate::settings::TeamFeatures>(),
        info::<crate::settings::ShareCounts>(),
        info::<crate::settings::PilotPhase>(),
        info::<crate::settings::NewRepositories>(),
        info::<crate::moves::MoveHistory>(),
        info::<crate::moves::JoinAllOutcome>(),
        info::<crate::people::CloudAccess>(),
        info::<ItemStatus>(),
        info::<ClaimStatus>(),
        info::<ShareStatus>(),
        info::<MessageWord>(),
        info::<NoteWord>(),
        info::<ConnectionWord>(),
        info::<FileWord>(),
        info::<FileStatus>(),
        info::<VersionStatus>(),
        info::<Visibility>(),
        info::<HeldBack>(),
        info::<ShortcutStatus>(),
        info::<FolderState>(),
    ]
}

/// A sentence with `{placeholders}`, as the generated lists carry it: its name, its text, and
/// what fills each placeholder. Screens that are not Rust (the web app) fill these instead of
/// keeping their own copy of a sentence; Rust code calls the function named in `doc`, which
/// fills the same text with [`fill`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Template {
    pub name: &'static str,
    pub text: &'static str,
    pub doc: &'static str,
}

/// Fills `{name}` placeholders of `template` with `values`. A placeholder without a value is
/// left as it is.
pub fn fill(template: &str, values: &[(&str, &str)]) -> String {
    let mut out = template.to_owned();
    for (name, value) in values {
        out = out.replace(&format!("{{{name}}}"), value);
    }
    out
}

/// Every templated sentence screens show, for the generated lists (`templates` in
/// `contract/schema.json`), in a fixed order. Lists of words a template uses are in
/// [`calendar_words`].
pub fn templates() -> Vec<Template> {
    use crate::{attention, moves, people, settings, stop};
    vec![
        Template {
            name: "limit_has_reset",
            text: stop::LIMIT_HAS_RESET,
            doc: "stop::limit_reset_line, once the reset time has passed",
        },
        Template {
            name: "limit_resets_today",
            text: stop::LIMIT_RESETS_TODAY,
            doc: "stop::limit_reset_line, later today; {time} is HH:MM on the reader's clock",
        },
        Template {
            name: "limit_resets_tomorrow",
            text: stop::LIMIT_RESETS_TOMORROW,
            doc: "stop::limit_reset_line, tomorrow on the reader's clock",
        },
        Template {
            name: "limit_resets_on",
            text: stop::LIMIT_RESETS_ON,
            doc: "stop::limit_reset_line, a later day; {day} is reset_day",
        },
        Template {
            name: "wait_until_today",
            text: stop::WAIT_UNTIL_TODAY,
            doc: "stop::wait_until_label, later today",
        },
        Template {
            name: "wait_until_tomorrow",
            text: stop::WAIT_UNTIL_TOMORROW,
            doc: "stop::wait_until_label, tomorrow",
        },
        Template {
            name: "wait_until_on",
            text: stop::WAIT_UNTIL_ON,
            doc: "stop::wait_until_label, a later day; {day} is reset_day",
        },
        Template {
            name: "reset_day",
            text: stop::RESET_DAY,
            doc: "a later day: {weekday} from calendar_words.weekdays (Monday first), {date} the day of the month without a leading zero, {month} from calendar_words.months",
        },
        Template {
            name: "trial_days_left",
            text: people::TRIAL_DAYS_LEFT,
            doc: "people::trial_line, two days or more left; {days} is whole days, rounded up",
        },
        Template {
            name: "trial_last_day",
            text: people::TRIAL_LAST_DAY,
            doc: "people::trial_line, one day or less left",
        },
        Template {
            name: "trial_ended",
            text: people::TRIAL_ENDED,
            doc: "people::trial_line, once the trial ended",
        },
        Template {
            name: "cloud_ended_team",
            text: people::CLOUD_ENDED_TEAM,
            doc: "people::may_use_cloud for a team; {team} is its name",
        },
        Template {
            name: "moving_to",
            text: moves::MOVING_TO,
            doc: "moves::moving_line, while a move waits for the server",
        },
        Template {
            name: "move_to_a_team",
            text: moves::MOVE_TO_A_TEAM,
            doc: "moves::MOVE_TO_A_TEAM, the button that opens the list of repositories that can move to a team, and the list's title",
        },
        Template {
            name: "move_to",
            text: moves::MOVE_TO,
            doc: "moves::move_to_label, the list's button once a team is chosen; {team} is its name",
        },
        Template {
            name: "history_question",
            text: moves::HISTORY_QUESTION,
            doc: "moves::HISTORY_QUESTION, before the labels of move_history",
        },
        Template {
            name: "new_repositories_heading",
            text: settings::NEW_REPOSITORIES_HEADING,
            doc: "settings::NEW_REPOSITORIES_HEADING, before the labels of new_repositories",
        },
        Template {
            name: "team_copy_question",
            text: attention::TEAM_COPY_QUESTION,
            doc: "attention::team_copy_question, the question of the card team_has_it",
        },
        Template {
            name: "work_in_team",
            text: attention::WORK_IN_TEAM,
            doc: "attention::work_in_team_label, the button of the answer team",
        },
    ]
}

/// The lists of words templates use: `weekdays` (Monday first) and `months` (January first).
pub fn calendar_words() -> [(&'static str, &'static [&'static str]); 2] {
    [
        ("weekdays", &crate::stop::WEEKDAYS),
        ("months", &crate::stop::MONTHS),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_words_are_the_six_of_plan_01() {
        assert_eq!(
            SessionWord::words(),
            [
                "working",
                "waiting",
                "stopped",
                "quiet",
                "taken_over",
                "ended"
            ]
        );
        assert_eq!(
            ShareStatus::words(),
            ["only_here", "waiting", "shared", "refused"]
        );
        assert_eq!(
            ItemStatus::words(),
            [
                "ready",
                "in_progress",
                "paused",
                "in_review",
                "done",
                "held"
            ]
        );
        assert_eq!(screen_words().len(), 34);
    }

    #[test]
    fn templates_have_unique_names_and_fill_their_placeholders() {
        let mut names = std::collections::BTreeSet::new();
        for t in templates() {
            assert!(names.insert(t.name), "{} twice", t.name);
            assert!(!t.text.is_empty() && !t.doc.is_empty(), "{}", t.name);
        }
        assert_eq!(
            fill(
                crate::stop::LIMIT_RESETS_ON,
                &[("day", "Fri 18 Dec"), ("time", "10:00")]
            ),
            "The limit resets on Fri 18 Dec at 10:00."
        );
        assert_eq!(fill("a {b} {c}", &[("b", "x")]), "a x {c}");
    }
}
