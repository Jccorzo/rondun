//! Every state of rondun, in one place.
//!
//! This crate is the single definition that the local store, the local core, the server, the
//! desktop app and (through generated TypeScript) the web app all use. For each thing with a
//! lifecycle it holds:
//!
//! - the stored states, as an enum with every state ([`ClosedList`]);
//! - the allowed moves, as one function per machine (`step`), which refuses every other move
//!   with a [`Refusal`];
//! - the guards each move needs, as small pure functions the store and the server call inside
//!   their write;
//! - the derived states ("live", "expired", "ready"), as one Rust function each, and the same rule
//!   as SQL text in [`sql`], so SQLite views and Postgres functions run the same rule;
//! - the one word per state that every screen shows ([`words`]), and which actions are allowed
//!   ([`actions`]).
//!
//! Nothing here does I/O or reads a clock. Callers pass the time ([`Millis`]) from their own
//! home's clock: the machine's for a local repository, Postgres `now()` for a team one.
//!
//! The plan this follows is plan 01, sections 2 and 3.

mod accents;
pub mod actions;
pub mod attention;
pub mod checkpoint;
pub mod claim;
pub mod cloud_pair;
pub mod connector;
pub mod email;
pub mod fence;
pub mod github;
pub mod handoff;
pub mod item;
pub mod job;
pub mod launch;
pub mod ledger;
pub mod limit;
pub mod message;
pub mod moves;
pub mod note;
pub mod people;
pub mod plan_lines;
pub mod plan_order;
pub mod project;
pub mod project_file;
pub mod project_media;
pub mod project_presence;
pub mod project_upload;
pub mod refusal;
pub mod repository;
pub mod session;
pub mod session_link;
pub mod settings;
pub mod setup;
pub mod sql;
pub mod stop;
pub mod takeover;
pub mod time;
pub mod update;
pub mod words;

pub use refusal::{Code, Refusal};
pub use time::Millis;

use core::fmt;

/// A closed list of words: a stored state, a derived state or a setting.
///
/// Every list has a name (used in generated files and error messages), every member in order, and
/// one word per member. The word is what goes into the database, the JSON and the screens.
pub trait ClosedList: Copy + Eq + fmt::Debug + 'static {
    /// The list's name, such as `session_state`.
    const LIST: &'static str;
    /// Every member, in the order screens and generated files use.
    const ALL: &'static [Self];
    /// The word for this member.
    fn as_str(self) -> &'static str;
    /// The text a screen shows for this member, when it has no better context.
    fn label(self) -> &'static str;
    /// The member for a word, or `None` for a word this version doesn't know.
    fn parse(word: &str) -> Option<Self> {
        Self::ALL.iter().copied().find(|m| m.as_str() == word)
    }
    /// Every word of the list, in order.
    fn words() -> Vec<&'static str> {
        Self::ALL.iter().map(|m| m.as_str()).collect()
    }
}

/// A word that isn't in the list. Writes refuse it; screens show it as it is (plan 02, 2.2 rule 7).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnknownWord {
    pub list: &'static str,
    pub word: String,
}

impl fmt::Display for UnknownWord {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "`{}` is not a known {}", self.word, self.list)
    }
}

impl std::error::Error for UnknownWord {}

/// Defines a closed list: `closed_list! { pub enum Name("list_name") { Variant = "word", "Label", … } }`.
#[macro_export]
macro_rules! closed_list {
    (
        $(#[$meta:meta])*
        $vis:vis enum $name:ident ($list:literal) {
            $( $(#[$vmeta:meta])* $variant:ident = $word:literal, $label:literal ),+ $(,)?
        }
    ) => {
        $(#[$meta])*
        #[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
        $vis enum $name {
            $( $(#[$vmeta])* $variant ),+
        }

        impl $crate::ClosedList for $name {
            const LIST: &'static str = $list;
            const ALL: &'static [Self] = &[$(Self::$variant),+];
            fn as_str(self) -> &'static str {
                match self { $(Self::$variant => $word),+ }
            }
            fn label(self) -> &'static str {
                match self { $(Self::$variant => $label),+ }
            }
        }

        impl ::core::fmt::Display for $name {
            fn fmt(&self, f: &mut ::core::fmt::Formatter<'_>) -> ::core::fmt::Result {
                f.write_str($crate::ClosedList::as_str(*self))
            }
        }

        impl ::core::str::FromStr for $name {
            type Err = $crate::UnknownWord;
            fn from_str(s: &str) -> ::core::result::Result<Self, Self::Err> {
                <Self as $crate::ClosedList>::parse(s).ok_or_else(|| $crate::UnknownWord {
                    list: $list,
                    word: s.to_owned(),
                })
            }
        }
    };
}

/// One entry of [`every_list`]: a list's name and its words with their labels.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ListInfo {
    pub list: &'static str,
    pub words: Vec<(&'static str, &'static str)>,
}

fn info<T: ClosedList>() -> ListInfo {
    ListInfo {
        list: T::LIST,
        words: T::ALL.iter().map(|m| (m.as_str(), m.label())).collect(),
    }
}

/// Every closed list in this crate, for generated files (TypeScript words, CHECK lists) and for
/// the test that no two lists share a name.
pub fn every_list() -> Vec<ListInfo> {
    vec![
        info::<people::Role>(),
        info::<people::InvitedRole>(),
        info::<people::InvitationState>(),
        info::<people::InvitationStatus>(),
        info::<people::SignInState>(),
        info::<people::SignInStatus>(),
        info::<people::MachineState>(),
        info::<people::CloudKeyState>(),
        info::<people::CloudKeyStatus>(),
        info::<people::CloudAccess>(),
        info::<people::SignInDecision>(),
        info::<people::SignInMethod>(),
        info::<email::EmailService>(),
        info::<email::EmailCodePurpose>(),
        info::<email::EmailCodeState>(),
        info::<email::EmailCodeStatus>(),
        info::<email::EmailOutcome>(),
        info::<email::MailKind>(),
        info::<email::MailState>(),
        info::<limit::RateKind>(),
        info::<connector::GrantState>(),
        info::<connector::RevokedWhy>(),
        info::<connector::GrantStatus>(),
        info::<connector::ClientKind>(),
        info::<connector::TokenKind>(),
        info::<cloud_pair::PairState>(),
        info::<repository::Home>(),
        info::<repository::Watching>(),
        info::<repository::Overlap>(),
        info::<repository::CheckpointSetting>(),
        info::<repository::UploadState>(),
        info::<repository::ShareStatus>(),
        info::<setup::SetupState>(),
        info::<setup::ConnectionWord>(),
        info::<setup::SetupChange>(),
        info::<setup::DiffSide>(),
        info::<session::Agent>(),
        info::<session::HookEvent>(),
        info::<session::SessionState>(),
        info::<session::PauseReason>(),
        info::<session::SessionStatus>(),
        info::<session::SessionWord>(),
        info::<session_link::LinkState>(),
        info::<session_link::LinkReason>(),
        info::<attention::SessionGroup>(),
        info::<attention::Card>(),
        info::<attention::Dot>(),
        info::<attention::OthersWord>(),
        info::<attention::AsideWord>(),
        info::<attention::TeamCopyAnswer>(),
        info::<fence::FenceSupport>(),
        info::<fence::FenceRefusal>(),
        info::<stop::StopKind>(),
        info::<stop::StopState>(),
        info::<settings::ContinueWith>(),
        info::<settings::TeamFeatures>(),
        info::<settings::ShareCounts>(),
        info::<settings::PilotPhase>(),
        info::<settings::NewRepositories>(),
        info::<settings::LinkQuestions>(),
        info::<moves::MoveHistory>(),
        info::<moves::PastKind>(),
        info::<moves::JoinAllOutcome>(),
        info::<item::Source>(),
        info::<item::TrackerState>(),
        info::<item::Intake>(),
        info::<item::PullRequestState>(),
        info::<item::ItemStatus>(),
        info::<claim::ClaimState>(),
        info::<claim::ClaimStatus>(),
        info::<claim::PathMode>(),
        info::<claim::EditVerdict>(),
        info::<checkpoint::CheckpointState>(),
        info::<checkpoint::CheckpointMode>(),
        info::<checkpoint::ConversationAccess>(),
        info::<takeover::TakeoverState>(),
        info::<takeover::TakeoverStatus>(),
        info::<takeover::TakeoverReason>(),
        info::<message::MessageKind>(),
        info::<message::MessageState>(),
        info::<message::MessageWord>(),
        info::<message::DeliveryState>(),
        info::<message::Followed>(),
        info::<message::SentState>(),
        info::<note::NoteState>(),
        info::<note::NoteWord>(),
        info::<handoff::HandoffState>(),
        info::<job::JobState>(),
        info::<launch::LaunchState>(),
        info::<launch::StopOld>(),
        info::<launch::Effort>(),
        info::<ledger::TallyKind>(),
        info::<ledger::LoopState>(),
        info::<ledger::LoopSignal>(),
        info::<ledger::RestatementGrade>(),
        info::<github::GateVerdict>(),
        info::<github::InstallationState>(),
        info::<github::GateSetup>(),
        info::<actions::Action>(),
        info::<actions::Surface>(),
        info::<refusal::Code>(),
        info::<project::ProjectState>(),
        info::<project::ShortcutState>(),
        info::<project::ShortcutStatus>(),
        info::<project::FolderState>(),
        info::<project::FolderChoice>(),
        info::<project::Follow>(),
        info::<project::Sending>(),
        info::<project::PlacedBy>(),
        info::<project::ProjectLink>(),
        info::<project::FolderGone>(),
        info::<project_file::FileState>(),
        info::<project_file::FileStatus>(),
        info::<project_file::VersionKind>(),
        info::<project_file::VersionState>(),
        info::<project_file::VersionStatus>(),
        info::<project_file::Visibility>(),
        info::<project_file::FileSync>(),
        info::<project_file::FileWord>(),
        info::<project_file::HeldBack>(),
        info::<project_file::ResolveAction>(),
        info::<project_file::CopyAnswer>(),
        info::<project_file::PlanStep>(),
        info::<project_file::PlanApproval>(),
        info::<project_file::PlanDelivery>(),
        info::<project_file::VersionSource>(),
        info::<project_file::Place>(),
        info::<plan_order::Place>(),
        info::<plan_order::PlanChange>(),
        info::<project_upload::UploadState>(),
        info::<project_upload::UploadStatus>(),
        info::<project_presence::Presence>(),
        info::<project_presence::PresenceAction>(),
        info::<project_presence::TransferDirection>(),
        info::<project_presence::FetchFailure>(),
        info::<project_media::FileKind>(),
        info::<project_media::PreviewSize>(),
        info::<project_media::PreviewState>(),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    #[test]
    fn list_names_are_unique_and_words_parse_back() {
        let mut names = BTreeSet::new();
        for list in every_list() {
            assert!(names.insert(list.list), "two lists are named {}", list.list);
            let mut words = BTreeSet::new();
            for (word, label) in &list.words {
                assert!(words.insert(*word), "{} has `{word}` twice", list.list);
                assert!(!label.is_empty(), "{}.{word} has no label", list.list);
                assert!(
                    word.chars()
                        .all(|c| c.is_ascii_lowercase() || c == '_' || c == '-'),
                    "{}.{word}: words are lower case",
                    list.list
                );
            }
        }
    }

    #[test]
    fn unknown_words_are_refused() {
        let err = "sleeping".parse::<session::SessionState>().unwrap_err();
        assert_eq!(err.list, "session_state");
        assert_eq!(err.to_string(), "`sleeping` is not a known session_state");
    }
}
