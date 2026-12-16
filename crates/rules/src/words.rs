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
        assert_eq!(screen_words().len(), 33);
    }
}
