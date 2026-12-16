//! A repository: where its truth lives (its home), its settings, and the outbox that carries a
//! team repository's changes to the server (plan 01, 2 "Where the truth is" and 3.3).

use crate::refusal::{Code, Refusal, refuse};
use crate::{ClosedList, Millis, closed_list};

closed_list! {
    /// Where a repository's truth lives. Moving to a team is a step with its own state.
    pub enum Home("home") {
        /// This machine only.
        Machine = "machine", "This machine",
        /// The person confirmed the list; the uploads are under way.
        Joining = "joining", "Joining a team",
        /// The team server.
        Team = "team", "Team",
        /// Leaving the team; copies of other people's data are being deleted.
        Leaving = "leaving", "Leaving the team",
    }
}

/// A move of a repository's home.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HomeMove {
    /// The person confirmed the list of what will be sent. `machine → joining`.
    ConfirmJoin,
    /// Every row of the join has an answer. `joining → team`, only when none is still pending.
    JoinAnswered { pending_from_join: u32 },
    /// The person cancels; records already sent are withdrawn. `joining → machine`.
    CancelJoin,
    /// The person leaves, or the server says "not a member". `team → leaving`.
    Leave,
    /// Copies of other people's data are deleted; own records stay. `leaving → machine`.
    LeftCleared,
    /// The repository moved to another team (`crate::moves`): the server accepted a move.
    /// `team → team`, with another team. Only the answer of an accepted move takes it: the
    /// store's write carries the old team in its `WHERE`
    /// (`… SET team = <new> WHERE id = ? AND home = 'team' AND team = <old>`), so an answer
    /// that comes twice, or after the person left, changes nothing. The server's write is the
    /// same: `UPDATE repositories SET team_id = <to> WHERE id = ? AND team_id = <from>`.
    Rehome,
}

/// The one function that moves a repository's home. Each move is guarded in the write by
/// `WHERE home = <from>`.
pub fn home_step(from: Home, mv: HomeMove) -> Result<Home, Refusal> {
    match (from, mv) {
        (Home::Machine, HomeMove::ConfirmJoin) => Ok(Home::Joining),
        (
            Home::Joining,
            HomeMove::JoinAnswered {
                pending_from_join: 0,
            },
        ) => Ok(Home::Team),
        (Home::Joining, HomeMove::JoinAnswered { .. }) => Err(Refusal::with_message(
            Code::WrongState,
            "Some records of the join have no answer yet.",
        )),
        (Home::Joining, HomeMove::CancelJoin) => Ok(Home::Machine),
        (Home::Team, HomeMove::Leave) => Ok(Home::Leaving),
        (Home::Leaving, HomeMove::LeftCleared) => Ok(Home::Machine),
        (Home::Team, HomeMove::Rehome) => Ok(Home::Team),
        _ => refuse(Code::WrongState),
    }
}

/// The guard for a person who makes a repository local only (`local_repository_leave`): refused
/// while one of its moves is pending (a move row of the store in `UploadState::Pending`). A
/// "not a member" answer of the server is not a person's choice: it moves the repository to
/// `leaving` whatever is pending, and the pending move is settled as refused with that answer.
pub fn may_leave(move_pending: bool) -> Result<(), Refusal> {
    if move_pending {
        return Err(Refusal::with_message(
            Code::WrongState,
            "Wait for the move to finish.",
        ));
    }
    Ok(())
}

/// What a person's join of a repository to a team does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JoinAsk {
    /// The repository is on this machine only: the join starts (`ConfirmJoin`).
    Start,
    /// It is in that team already, or joining it: nothing to start; the answer is the same as
    /// the first time.
    AlreadyThere,
}

/// Decides a person's join of a repository to `team`, from its home and the team it is in now.
/// A repository in (or joining, or leaving) another team is refused `wrong_state`, in words
/// that say what to do first.
pub fn join_ask(home: Home, in_team: Option<&str>, team: &str) -> Result<JoinAsk, Refusal> {
    match home {
        Home::Machine => Ok(JoinAsk::Start),
        Home::Joining | Home::Team if in_team == Some(team) => Ok(JoinAsk::AlreadyThere),
        Home::Joining => Err(Refusal::with_message(
            Code::WrongState,
            "This repository is joining another team. Wait until it is in, or make it local only, then share it with this team.",
        )),
        Home::Team => Err(Refusal::with_message(
            Code::WrongState,
            "This repository is in another team. Make it local only first, then share it with this team.",
        )),
        Home::Leaving => Err(Refusal::with_message(
            Code::WrongState,
            "This repository is leaving its team. Share it again once it has left.",
        )),
    }
}

/// The line shown where a join or a share was offered, once the team refused it: the words of
/// `ShareStatus::Refused`, then the team's reason.
pub fn refused_line(reason: &str) -> String {
    let reason = reason.trim();
    if reason.is_empty() {
        format!("{}.", ShareStatus::Refused.label())
    } else {
        format!("{}. {reason}", ShareStatus::Refused.label())
    }
}

/// Which clock decides leases for this home: the machine's own for `machine`, else the server's
/// (plan 01, "One clock per home").
pub fn server_clock_decides(home: Home) -> bool {
    !matches!(home, Home::Machine)
}

closed_list! {
    /// Whether rondun records this repository.
    pub enum Watching("watching") {
        On = "on", "On",
        Off = "off", "Off",
    }
}

closed_list! {
    /// What happens when two sessions touch one path.
    pub enum Overlap("overlap") {
        Warn = "warn", "Warn",
        Block = "block", "Block",
    }
}

closed_list! {
    /// What a repository's checkpoints save.
    pub enum CheckpointSetting("checkpoint_setting") {
        Off = "off", "Off",
        Code = "code", "Code",
        Conversation = "conversation", "Code and conversation",
    }
}

/// The default lease while an agent works (plan 01, decision 3).
pub const LEASE_DEFAULT: Millis = Millis::minutes(15);
/// The default lease while an attended agent waits for its person.
pub const IDLE_LEASE_DEFAULT: Millis = Millis::hours(2);
/// The bounds of `lease` (`CHECK (lease BETWEEN '5 minutes' AND '2 hours')`).
pub const LEASE_BOUNDS: (Millis, Millis) = (Millis::minutes(5), Millis::hours(2));
/// The bounds of `idle_lease` (`CHECK (idle_lease BETWEEN '5 minutes' AND '24 hours')`).
pub const IDLE_LEASE_BOUNDS: (Millis, Millis) = (Millis::minutes(5), Millis::hours(24));

/// The bounds of `keep`, how long checkpoints are kept after their session's last event: an
/// admin shortens the 30 days of `checkpoint::KEEP_AFTER_LAST_EVENT`, never lengthens them.
pub const KEEP_BOUNDS: (Millis, Millis) = (Millis::DAY, crate::checkpoint::KEEP_AFTER_LAST_EVENT);

/// A repository's settings, as an admin saves them in the browser.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Settings {
    pub overlap: Overlap,
    pub checkpoints: CheckpointSetting,
    pub lease: Millis,
    pub idle_lease: Millis,
    /// How long checkpoints are kept after their session's last event ([`KEEP_BOUNDS`]).
    pub keep: Millis,
}

impl Default for Settings {
    fn default() -> Settings {
        Settings {
            overlap: Overlap::Warn,
            checkpoints: CheckpointSetting::Code,
            lease: LEASE_DEFAULT,
            idle_lease: IDLE_LEASE_DEFAULT,
            keep: crate::checkpoint::KEEP_AFTER_LAST_EVENT,
        }
    }
}

/// What a change of the checkpoint setting deletes, at once (plan 01, 6: turning conversations
/// off also deletes the ones already stored). Each `true` is a cut: what was saved before it is
/// gone (`checkpoint::KeepFacts::code_cut_at`, `conversation_cut_at`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SettingCuts {
    pub code: bool,
    pub conversations: bool,
}

/// The cuts of moving the checkpoint setting from `old` to `new`: what `new` no longer allows.
pub fn setting_cuts(old: CheckpointSetting, new: CheckpointSetting) -> SettingCuts {
    use CheckpointSetting as C;
    SettingCuts {
        code: old != C::Off && new == C::Off,
        conversations: old == C::Conversation && new != C::Conversation,
    }
}

/// The guard for saving settings: values in range, and `WHERE version = $seen`, else 409 `stale`.
pub fn save_settings(
    new: &Settings,
    seen_version: i64,
    current_version: i64,
) -> Result<(), Refusal> {
    let within = |v: Millis, (lo, hi): (Millis, Millis)| lo <= v && v <= hi;
    if !within(new.lease, LEASE_BOUNDS) {
        return Err(Refusal::with_message(
            Code::BadInput,
            "The lease must be between 5 minutes and 2 hours.",
        ));
    }
    if !within(new.idle_lease, IDLE_LEASE_BOUNDS) {
        return Err(Refusal::with_message(
            Code::BadInput,
            "The waiting lease must be between 5 minutes and 24 hours.",
        ));
    }
    if !within(new.keep, KEEP_BOUNDS) {
        return Err(Refusal::with_message(
            Code::BadInput,
            "Checkpoints are kept between 1 and 30 days.",
        ));
    }
    crate::refusal::check_version(seen_version, current_version)
}

closed_list! {
    /// An outbox row's upload state. A pending move of a repository to another team
    /// (`crate::moves`) is a row of the store with this state too, moved by [`upload_step`]:
    /// `pending` while it waits for the server, `accepted` once the server moved it (then
    /// [`HomeMove::Rehome`]), `refused` with the server's answer.
    pub enum UploadState("upload_state") {
        Pending = "pending", "Waiting to send",
        Accepted = "accepted", "Accepted",
        Refused = "refused", "Refused",
    }
}

/// The one function that moves an outbox row: `pending → accepted | refused`. A refused row keeps
/// the server's answer (`CHECK ((upload = 'refused') = (answer IS NOT NULL))`). Repeats of the
/// same answer are no-ops, so a resend after a crash converges.
pub fn upload_step(from: UploadState, answer: UploadState) -> Result<UploadState, Refusal> {
    match (from, answer) {
        (UploadState::Pending, UploadState::Accepted | UploadState::Refused) => Ok(answer),
        (a, b) if a == b && a != UploadState::Pending => Ok(a),
        _ => refuse(Code::WrongState),
    }
}

closed_list! {
    /// Whether work is on the team server yet (plan 01, 3.10). Derived by `share_status`.
    pub enum ShareStatus("share_status") {
        OnlyHere = "only_here", "Only on this machine",
        Waiting = "waiting", "Waiting to share",
        Shared = "shared", "Shared",
        Refused = "refused", "Not shared: the team refused it",
    }
}

/// The rule `share_status(home, upload)` of plan 01, section 2. The same text is
/// `sql/share_status.sql`. `upload` is `None` when the record has no outbox row.
pub fn share_status(home: Home, upload: Option<UploadState>) -> ShareStatus {
    match (home, upload) {
        (Home::Machine, _) => ShareStatus::OnlyHere,
        (_, Some(UploadState::Accepted)) => ShareStatus::Shared,
        (_, Some(UploadState::Refused)) => ShareStatus::Refused,
        _ => ShareStatus::Waiting,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ClosedList;

    #[test]
    fn joining_is_a_state_of_its_own() {
        assert_eq!(
            home_step(Home::Machine, HomeMove::ConfirmJoin),
            Ok(Home::Joining)
        );
        assert_eq!(
            home_step(
                Home::Joining,
                HomeMove::JoinAnswered {
                    pending_from_join: 2
                }
            )
            .unwrap_err()
            .code,
            Code::WrongState
        );
        assert_eq!(
            home_step(
                Home::Joining,
                HomeMove::JoinAnswered {
                    pending_from_join: 0
                }
            ),
            Ok(Home::Team)
        );
        assert_eq!(
            home_step(Home::Joining, HomeMove::CancelJoin),
            Ok(Home::Machine)
        );
        assert_eq!(home_step(Home::Team, HomeMove::Leave), Ok(Home::Leaving));
        assert_eq!(
            home_step(Home::Leaving, HomeMove::LeftCleared),
            Ok(Home::Machine)
        );
        // A second confirm while joining changes nothing: the write's guard refuses it.
        assert_eq!(
            home_step(Home::Joining, HomeMove::ConfirmJoin)
                .unwrap_err()
                .code,
            Code::WrongState
        );
        assert_eq!(home_step(Home::Team, HomeMove::Rehome), Ok(Home::Team));
        for home in [Home::Machine, Home::Joining, Home::Leaving] {
            assert_eq!(
                home_step(home, HomeMove::Rehome).unwrap_err().code,
                Code::WrongState
            );
        }
        assert!(may_leave(false).is_ok());
        let r = may_leave(true).unwrap_err();
        assert_eq!(
            (r.code, r.message.as_str()),
            (Code::WrongState, "Wait for the move to finish.")
        );
        assert!(!server_clock_decides(Home::Machine));
        assert!(server_clock_decides(Home::Team));
    }

    #[test]
    fn a_join_to_another_team_is_refused_in_plain_words() {
        assert_eq!(join_ask(Home::Machine, None, "t1"), Ok(JoinAsk::Start));
        assert_eq!(
            join_ask(Home::Team, Some("t1"), "t1"),
            Ok(JoinAsk::AlreadyThere)
        );
        assert_eq!(
            join_ask(Home::Joining, Some("t1"), "t1"),
            Ok(JoinAsk::AlreadyThere)
        );
        for home in [Home::Team, Home::Joining, Home::Leaving] {
            let r = join_ask(home, Some("t2"), "t1").unwrap_err();
            assert_eq!(r.code, Code::WrongState);
            assert!(r.message.starts_with("This repository is"), "{}", r.message);
        }
        assert_eq!(
            refused_line("Another project of this team has that name."),
            "Not shared: the team refused it. Another project of this team has that name."
        );
        assert_eq!(refused_line(" "), "Not shared: the team refused it.");
    }

    #[test]
    fn settings_are_bounded_and_versioned() {
        let ok = Settings::default();
        assert!(save_settings(&ok, 1, 1).is_ok());
        assert_eq!(save_settings(&ok, 1, 2).unwrap_err().code, Code::Stale);
        let short = Settings {
            lease: Millis::minutes(4),
            ..ok
        };
        assert_eq!(
            save_settings(&short, 1, 1).unwrap_err().code,
            Code::BadInput
        );
        let long = Settings {
            idle_lease: Millis::hours(25),
            ..ok
        };
        assert_eq!(save_settings(&long, 1, 1).unwrap_err().code, Code::BadInput);
        let forever = Settings {
            keep: Millis::days(31),
            ..ok
        };
        assert_eq!(
            save_settings(&forever, 1, 1).unwrap_err().code,
            Code::BadInput
        );
    }

    #[test]
    fn turning_storage_down_cuts_what_was_stored() {
        use CheckpointSetting as C;
        let cuts = |a, b| setting_cuts(a, b);
        assert_eq!(
            cuts(C::Conversation, C::Code),
            SettingCuts {
                code: false,
                conversations: true
            }
        );
        assert_eq!(
            cuts(C::Conversation, C::Off),
            SettingCuts {
                code: true,
                conversations: true
            }
        );
        assert_eq!(
            cuts(C::Code, C::Off),
            SettingCuts {
                code: true,
                conversations: false
            }
        );
        assert_eq!(cuts(C::Off, C::Conversation), SettingCuts::default());
        assert_eq!(cuts(C::Code, C::Code), SettingCuts::default());
    }

    #[test]
    fn an_outbox_row_settles_once() {
        assert_eq!(
            upload_step(UploadState::Pending, UploadState::Accepted),
            Ok(UploadState::Accepted)
        );
        assert_eq!(
            upload_step(UploadState::Accepted, UploadState::Accepted),
            Ok(UploadState::Accepted)
        );
        assert_eq!(
            upload_step(UploadState::Accepted, UploadState::Refused)
                .unwrap_err()
                .code,
            Code::WrongState
        );
        assert_eq!(
            upload_step(UploadState::Pending, UploadState::Pending)
                .unwrap_err()
                .code,
            Code::WrongState
        );
    }

    #[test]
    fn share_status_covers_every_home() {
        for upload in UploadState::ALL.iter().copied().map(Some).chain([None]) {
            assert_eq!(share_status(Home::Machine, upload), ShareStatus::OnlyHere);
        }
        assert_eq!(share_status(Home::Team, None), ShareStatus::Waiting);
        assert_eq!(
            share_status(Home::Joining, Some(UploadState::Accepted)),
            ShareStatus::Shared
        );
        assert_eq!(
            share_status(Home::Leaving, Some(UploadState::Refused)),
            ShareStatus::Refused
        );
    }
}
