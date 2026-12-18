//! A repository: where its truth lives (its home), its settings, and the outbox that carries a
//! team repository's changes to the server (plan 01, 2 "Where the truth is" and 3.3).

use crate::checkpoint::CheckpointMode;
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
/// `WHERE home = <from>`. Every refusal says why in its own words: a join in the words of
/// [`confirm_join_refusal`], knowing nothing but the home.
pub fn home_step(from: Home, mv: HomeMove) -> Result<Home, Refusal> {
    use Home as H;
    use HomeMove as M;
    let no = |words: &str| Err(Refusal::with_message(Code::WrongState, words));
    match (from, mv) {
        (H::Machine, M::ConfirmJoin) => Ok(H::Joining),
        (H::Joining | H::Team | H::Leaving, M::ConfirmJoin) => {
            Err(confirm_join_refusal(from, JoinFrom::Unknown))
        }
        (
            H::Joining,
            M::JoinAnswered {
                pending_from_join: 0,
            },
        ) => Ok(H::Team),
        (H::Joining, M::JoinAnswered { .. }) => no("Some records of the join have no answer yet."),
        (H::Joining, M::CancelJoin) => Ok(H::Machine),
        (H::Machine, M::JoinAnswered { .. } | M::CancelJoin) => {
            no("This repository is on this machine only; it is not joining a team.")
        }
        (H::Team, M::JoinAnswered { .. }) => no("This repository is in its team already."),
        (H::Team, M::CancelJoin) => {
            no("This repository is in its team already; there is no join to cancel.")
        }
        (H::Leaving, M::JoinAnswered { .. } | M::CancelJoin) => {
            no("This repository is leaving its team; it is not joining one.")
        }
        (H::Team, M::Leave) => Ok(H::Leaving),
        (H::Machine, M::Leave) => {
            no("This repository is on this machine only; there is no team to leave.")
        }
        (H::Joining, M::Leave) => {
            no("This repository is still joining its team. Cancel the join instead.")
        }
        (H::Leaving, M::Leave) => no("This repository is leaving its team already."),
        (H::Leaving, M::LeftCleared) => Ok(H::Machine),
        (H::Machine, M::LeftCleared) => {
            no("This repository is on this machine only; it is not leaving a team.")
        }
        (H::Joining | H::Team, M::LeftCleared) => no("This repository is not leaving its team."),
        (H::Team, M::Rehome) => Ok(H::Team),
        (H::Machine, M::Rehome) => no(
            "This repository is on this machine only; only a repository in a team moves to another team.",
        ),
        (H::Joining, M::Rehome) => {
            no("This repository is still joining its team; it can move once it is in.")
        }
        (H::Leaving, M::Rehome) => no("This repository is leaving its team; it no longer moves."),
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

/// Where a repository is, for the words of a join that can't start: the team it is in (or
/// joining, or leaving), as far as the caller knows it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JoinFrom<'a> {
    /// Nothing is known but its home: the write's guard ([`home_step`]) knows only that.
    Unknown,
    /// The team the join asks for.
    ThatTeam,
    /// Another team, not the person's own workspace.
    OtherTeam,
    /// The person's own workspace. `team` names the team the join asks for as a command line
    /// does (`moves::team_argument`): from the workspace a repository moves, it doesn't join.
    OwnWorkspace { team: &'a str },
}

impl<'a> JoinFrom<'a> {
    /// The place of a repository in `in_team` (`own_workspace`: that team is the person's own
    /// workspace) for a join to the team `team`, which a command line names `argument`.
    pub fn of(
        in_team: Option<&str>,
        own_workspace: bool,
        team: &str,
        argument: &'a str,
    ) -> JoinFrom<'a> {
        match in_team {
            Some(t) if t == team => JoinFrom::ThatTeam,
            Some(_) if own_workspace => JoinFrom::OwnWorkspace { team: argument },
            Some(_) => JoinFrom::OtherTeam,
            None => JoinFrom::Unknown,
        }
    }
}

/// The text of [`confirm_join_refusal`] for a repository in the person's own workspace.
pub const JOIN_FROM_OWN_WORKSPACE: &str =
    "This repository is in your own workspace. Move it to the team instead: rondun move {team}";

/// The text of [`confirm_join_refusal`] for a repository joining the person's own workspace.
pub const JOIN_WHILE_JOINING_OWN_WORKSPACE: &str = "This repository is joining your own workspace. Once it is in, move it to the team: rondun move {team}";

/// Why a repository that is not on this machine only can't start a join
/// (`HomeMove::ConfirmJoin`), in words that say where it is and what to do first. The one text
/// of that refusal: [`join_ask`] and [`home_step`] both give it. Always `wrong_state`; a
/// repository on this machine only is not refused a join, so given one it can only have
/// changed meanwhile (`stale`).
pub fn confirm_join_refusal(home: Home, from: JoinFrom<'_>) -> Refusal {
    use JoinFrom as F;
    let fill = |text: &str, team: &str| crate::words::fill(text, &[("team", team)]);
    let words = match (home, from) {
        (Home::Machine, _) => return Refusal::new(Code::Stale),
        (Home::Leaving, _) => {
            "This repository is leaving its team. Share it again once it has left.".to_owned()
        }
        (Home::Joining, F::ThatTeam) => "This repository is joining that team already.".to_owned(),
        (Home::Team, F::ThatTeam) => "This repository is in that team already.".to_owned(),
        (Home::Joining, F::OwnWorkspace { team }) => fill(JOIN_WHILE_JOINING_OWN_WORKSPACE, team),
        (Home::Team, F::OwnWorkspace { team }) => fill(JOIN_FROM_OWN_WORKSPACE, team),
        (Home::Joining, F::OtherTeam) => "This repository is joining another team. Wait until it is in, or make it local only, then share it with this team.".to_owned(),
        (Home::Team, F::OtherTeam) => "This repository is in another team. Make it local only first, then share it with this team.".to_owned(),
        (Home::Joining, F::Unknown) => "This repository is joining a team already. Wait until it is in, or make it local only first.".to_owned(),
        (Home::Team, F::Unknown) => "This repository is in a team already. Make it local only first, or move it if it is in your own workspace.".to_owned(),
    };
    Refusal::with_message(Code::WrongState, words)
}

/// Decides a person's join of a repository to a team, from its home and where it is
/// ([`JoinFrom`]). A repository in (or joining, or leaving) another team is refused
/// `wrong_state`, in the words of [`confirm_join_refusal`].
pub fn join_ask(home: Home, from: JoinFrom<'_>) -> Result<JoinAsk, Refusal> {
    match (home, from) {
        (Home::Machine, _) => Ok(JoinAsk::Start),
        (Home::Joining | Home::Team, JoinFrom::ThatTeam) => Ok(JoinAsk::AlreadyThere),
        _ => Err(confirm_join_refusal(home, from)),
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
    /// What a repository's checkpoints save. `requests` adds what the person typed, word for
    /// word, to the code: the part a takeover loses most without; `conversation` adds the whole
    /// redacted conversation (the agent's answers and the commands' output too).
    pub enum CheckpointSetting("checkpoint_setting") {
        Off = "off", "Off",
        Code = "code", "Code",
        Requests = "requests", "Code and requests",
        Conversation = "conversation", "Code and conversation",
    }
}

impl CheckpointSetting {
    /// The mode a checkpoint is saved in under this setting; `None` when nothing is saved.
    pub fn mode(self) -> Option<CheckpointMode> {
        match self {
            CheckpointSetting::Off => None,
            CheckpointSetting::Code => Some(CheckpointMode::Code),
            CheckpointSetting::Requests => Some(CheckpointMode::Requests),
            CheckpointSetting::Conversation => Some(CheckpointMode::Conversation),
        }
    }

    /// Whether a checkpoint in `mode` may be stored under this setting: one that holds no more
    /// than the setting saves.
    pub fn allows(self, mode: CheckpointMode) -> bool {
        self.mode().is_some_and(|m| mode.holds() <= m.holds())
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
            checkpoints: CheckpointSetting::Requests,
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
/// Moving from `conversation` down to `requests` cuts every conversation part, the requests of
/// older `requests` checkpoints too: a cut is a time, not a kind.
pub fn setting_cuts(old: CheckpointSetting, new: CheckpointSetting) -> SettingCuts {
    use CheckpointSetting as C;
    let holds = |s: C| s.mode().map_or(0, CheckpointMode::holds);
    SettingCuts {
        code: old != C::Off && new == C::Off,
        conversations: holds(old) > CheckpointMode::Code.holds() && holds(new) < holds(old),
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

    /// Every move `home_step` refuses says why in words of its own, never the bare label of
    /// its code: the command line prints the message as it is.
    #[test]
    fn every_refused_home_move_says_why() {
        let moves = [
            HomeMove::ConfirmJoin,
            HomeMove::JoinAnswered {
                pending_from_join: 0,
            },
            HomeMove::JoinAnswered {
                pending_from_join: 2,
            },
            HomeMove::CancelJoin,
            HomeMove::Leave,
            HomeMove::LeftCleared,
            HomeMove::Rehome,
        ];
        let mut refused = 0;
        for &home in Home::ALL {
            for mv in moves {
                if let Err(r) = home_step(home, mv) {
                    refused += 1;
                    assert_eq!(r.code, Code::WrongState, "{home:?} {mv:?}");
                    assert_ne!(r.message, Code::WrongState.label(), "{home:?} {mv:?}");
                    assert!(r.message.ends_with('.'), "{home:?} {mv:?}: {}", r.message);
                }
            }
        }
        assert_eq!(refused, 22);
    }

    #[test]
    fn a_join_to_another_team_is_refused_in_plain_words() {
        let at =
            |in_team: Option<&'static str>, own: bool| JoinFrom::of(in_team, own, "t1", "Acme");
        assert_eq!(join_ask(Home::Machine, at(None, false)), Ok(JoinAsk::Start));
        assert_eq!(
            join_ask(Home::Team, at(Some("t1"), false)),
            Ok(JoinAsk::AlreadyThere)
        );
        assert_eq!(
            join_ask(Home::Joining, at(Some("t1"), true)),
            Ok(JoinAsk::AlreadyThere)
        );
        for home in [Home::Team, Home::Joining, Home::Leaving] {
            for own in [false, true] {
                let r = join_ask(home, at(Some("t2"), own)).unwrap_err();
                assert_eq!(r, confirm_join_refusal(home, at(Some("t2"), own)));
                assert_eq!(r.code, Code::WrongState);
                assert!(r.message.starts_with("This repository is"), "{}", r.message);
            }
        }
        // From the person's own workspace a repository moves: the words give the command.
        assert_eq!(
            join_ask(Home::Team, at(Some("ws"), true))
                .unwrap_err()
                .message,
            "This repository is in your own workspace. Move it to the team instead: rondun move Acme"
        );
        assert_eq!(
            join_ask(Home::Joining, at(Some("ws"), true))
                .unwrap_err()
                .message,
            "This repository is joining your own workspace. Once it is in, move it to the team: \
             rondun move Acme"
        );
        // The write's guard knows only the home, and says it in the same function's words.
        for home in [Home::Team, Home::Joining, Home::Leaving] {
            assert_eq!(
                home_step(home, HomeMove::ConfirmJoin),
                Err(confirm_join_refusal(home, JoinFrom::Unknown))
            );
        }
        assert_eq!(
            confirm_join_refusal(Home::Machine, JoinFrom::Unknown).code,
            Code::Stale
        );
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
        let conversations = SettingCuts {
            code: false,
            conversations: true,
        };
        assert_eq!(cuts(C::Requests, C::Code), conversations);
        assert_eq!(cuts(C::Conversation, C::Requests), conversations);
        assert_eq!(
            cuts(C::Requests, C::Off),
            SettingCuts {
                code: true,
                conversations: true
            }
        );
        assert_eq!(cuts(C::Code, C::Requests), SettingCuts::default());
        assert_eq!(cuts(C::Requests, C::Conversation), SettingCuts::default());
        assert_eq!(cuts(C::Requests, C::Requests), SettingCuts::default());
    }

    #[test]
    fn a_setting_allows_checkpoints_that_hold_no_more_than_it_saves() {
        use CheckpointMode as M;
        use CheckpointSetting as C;
        for m in M::ALL.iter().copied() {
            assert!(!C::Off.allows(m));
            assert!(C::Conversation.allows(m));
        }
        assert!(C::Code.allows(M::Code));
        assert!(!C::Code.allows(M::Requests));
        assert!(!C::Code.allows(M::Conversation));
        assert!(C::Requests.allows(M::Code));
        assert!(C::Requests.allows(M::Requests));
        assert!(!C::Requests.allows(M::Conversation));
        for s in C::ALL.iter().copied() {
            assert!(
                s.mode().is_none_or(|m| s.allows(m)),
                "{s} allows its own mode"
            );
        }
    }

    #[test]
    fn a_new_repository_saves_code_and_requests() {
        assert_eq!(Settings::default().checkpoints, CheckpointSetting::Requests);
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
