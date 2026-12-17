//! Moving work to another home: a repository on this machine joins the person's own workspace
//! or a team, and a repository in the person's own workspace moves to a team they are in.
//!
//! A repository has one home at a time (`repository::Home`). Two ways move it:
//!
//! - **A join** (`POST …/join`), from this machine to the workspace or a team. It carries the
//!   open and done items and the heads of past sessions, as [`join_carries`] says.
//! - **A move** (`PUT /v0/teams/{team}/moves/{move}`), from the person's own workspace to a team
//!   they are a member of, decided by [`move_check`]. Only that way for now: never out of a real
//!   team, never into a workspace. A project's repositories move together, with the project.
//!
//! On a move to a team the person chooses what teammates see of the past ([`MoveHistory`]).
//! With "only from now on", what was already closed at the move is stamped private to the
//! person who moved it ([`stamped_at_move`]) and every read keeps it from others
//! ([`visible_to`], whose SQL twin is `sql::VISIBLE_TO`); a closed record that reaches the
//! server later through the old team's path is stamped when it arrives
//! ([`stamped_on_late_arrival`]). Files under `personal/` stay their owner's in every case
//! (`project_file::Visibility`).

use crate::item::{Source, TrackerState};
use crate::message::MessageState;
use crate::people::{CloudAccess, Role};
use crate::refusal::{Code, Refusal, refuse};
use crate::session::SessionState;
use crate::settings::NewRepositories;
use crate::{ClosedList, Millis, closed_list};

closed_list! {
    /// What teammates see of the past when work moves to a team. Chosen once per move or join,
    /// never stored on the repository.
    #[derive(Default)]
    pub enum MoveHistory("move_history") {
        /// What was closed before the move stays the person's own; open work is shared.
        #[default]
        FromNow = "from_now", "Only from now on",
        /// Past sessions, done items, closed messages and notes are shared too.
        All = "all", "Past sessions too",
    }
}

// ---- The move: from the person's own workspace to a team ----

/// What the server reads, in the move's transaction and under the locks of both teams, before
/// it moves repositories; the client fills the same facts from what it knows to turn its
/// buttons off with the same words. Names are for the words only.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MoveFacts<'a> {
    /// The caller is a person (`actions::Surface::is_person`): their machine's command or app,
    /// or the browser. An agent, a cloud key or a connector token never moves work.
    pub by_person: bool,
    /// The team the repositories leave (the path's `{team}`) is the caller's own workspace:
    /// `is_personal`, and the caller is its owner.
    pub from_own_workspace: bool,
    /// The target team is the same team as the one they leave.
    pub same_team: bool,
    /// The target is a personal workspace (anyone's).
    pub to_personal: bool,
    /// The caller's role in the target team; `None`: not a member.
    pub to_role: Option<Role>,
    /// The target's name, for the words.
    pub to_name: &'a str,
    /// A project of the moved repositories that has a repository the move leaves behind; its
    /// name. `None` when every project moves whole.
    pub project_left_behind: Option<&'a str>,
    /// The target has a repository with the same root key (the same address) as one in the
    /// move. The server's refusal then carries the target's own repository.
    pub target_has_it: bool,
    /// A project of the move whose name an active project of the target already has, after
    /// the names the request gives (`MoveRequest::project_names`); its name.
    pub project_name_taken: Option<&'a str>,
    /// The target's stored project file bytes now, and the bytes the moved projects add.
    pub target_bytes: i64,
    pub moving_bytes: i64,
    /// The target's cloud now (`people::team_cloud` of its owners).
    pub target_cloud: CloudAccess,
}

/// The one guard of a move, the server's verdict (authoritative) and the client's (to say why a
/// choice is off). The first refusal that applies, in this order:
///
/// 1. not a person: `not_allowed`, "Only a person moves a repository.";
/// 2. the same team: `wrong_state`, "It is in that team already.";
/// 3. not from the caller's own workspace: `not_allowed`, "Only a repository in your own
///    workspace can move to a team.";
/// 4. into a workspace: `not_allowed`, "A repository moves to a team, not to another
///    workspace.";
/// 5. not a member of the target: `not_member`;
/// 6. a project would be split: `bad_input`, "Move every repository of the project {name}
///    together.";
/// 7. the target has this repository: `wrong_state`, "{team} has this repository already. Use
///    the team's copy; your past sessions stay in your workspace." (no merge, ever);
/// 8. a project's name is taken in the target: `name_taken`, "{team} has a project named
///    {name}. Give it another name to move it.";
/// 9. the target's project files would pass its limit: `quota_full`
///    (`project_file::TEAM_FULL`);
/// 10. the target may not use the cloud: `cloud_ended`, in the words of
///     `people::may_use_cloud` for the team.
///
/// A repeated request with the same move id is answered from the move's row before this guard
/// runs (the repositories are in the target by then, so 3 would refuse it).
pub fn move_check(f: &MoveFacts<'_>) -> Result<(), Refusal> {
    if !f.by_person {
        return Err(Refusal::with_message(
            Code::NotAllowed,
            "Only a person moves a repository.",
        ));
    }
    if f.same_team {
        return Err(Refusal::with_message(
            Code::WrongState,
            "It is in that team already.",
        ));
    }
    if !f.from_own_workspace {
        return Err(Refusal::with_message(
            Code::NotAllowed,
            "Only a repository in your own workspace can move to a team.",
        ));
    }
    if f.to_personal {
        return Err(Refusal::with_message(
            Code::NotAllowed,
            "A repository moves to a team, not to another workspace.",
        ));
    }
    if f.to_role.is_none() {
        return refuse(Code::NotMember);
    }
    if let Some(name) = f.project_left_behind {
        return Err(Refusal::with_message(
            Code::BadInput,
            format!("Move every repository of the project {name} together."),
        ));
    }
    if f.target_has_it {
        return Err(Refusal::with_message(
            Code::WrongState,
            format!(
                "{} has this repository already. Use the team's copy; your past sessions stay in your workspace.",
                f.to_name
            ),
        ));
    }
    if let Some(name) = f.project_name_taken {
        return Err(Refusal::with_message(
            Code::NameTaken,
            format!(
                "{} has a project named {name}. Give it another name to move it.",
                f.to_name
            ),
        ));
    }
    if f.target_bytes.saturating_add(f.moving_bytes) > crate::project_file::MAX_TEAM_BYTES {
        return Err(Refusal::with_message(
            Code::QuotaFull,
            crate::project_file::TEAM_FULL,
        ));
    }
    crate::people::may_use_cloud(f.target_cloud, Some(f.to_name))
}

/// [`move_check`] as a machine runs it before it keeps a move (the one list, `rondun move`):
/// the same refusals in the same order, but a target whose cloud ended is refused in the words
/// of [`not_moved_cloud_ended`]. Nothing is kept then, so nothing is sent later; the server's
/// own `cloud_ended` for a move that was kept makes that move wait instead.
pub fn move_check_here(f: &MoveFacts<'_>) -> Result<(), Refusal> {
    move_check(f).map_err(|r| {
        if r.code == Code::CloudEnded {
            not_moved_cloud_ended(f.to_name)
        } else {
            r
        }
    })
}

/// The cloud check of a join a machine starts from the one list: like
/// `people::may_use_cloud` for the team, in the words of [`not_moved_cloud_ended`].
pub fn may_join_here(target_cloud: CloudAccess, team: &str) -> Result<(), Refusal> {
    crate::people::may_use_cloud(target_cloud, Some(team)).map_err(|_| not_moved_cloud_ended(team))
}

/// `cloud_ended` for a join or a move a machine refuses before it keeps anything:
/// "The cloud trial ended for Acme. It was not moved; try again when the cloud is on."
pub fn not_moved_cloud_ended(team: &str) -> Refusal {
    Refusal::with_message(
        Code::CloudEnded,
        crate::words::fill(NOT_MOVED_CLOUD_ENDED, &[("team", team)]),
    )
}

/// The text of [`not_moved_cloud_ended`].
pub const NOT_MOVED_CLOUD_ENDED: &str =
    "The cloud trial ended for {team}. It was not moved; try again when the cloud is on.";

/// What a person is told after a move refused because the team has the repository already
/// ([`move_check`]'s `target_has_it`), to use the team's copy from the command line:
/// "To work on Acme's copy, run this in shop: rondun join Acme". `argument` is how the command
/// names the team (its name, quoted when it needs to be, or its id).
pub fn team_copy_command_line(team: &str, repository: &str, argument: &str) -> String {
    crate::words::fill(
        TEAM_COPY_COMMAND,
        &[
            ("team", team),
            ("repository", repository),
            ("argument", argument),
        ],
    )
}

/// How a command line names a team the person gave as `given` (its name or its id, `id`):
/// as given when it holds only letters, digits, `.`, `_` and `-`; in double quotes when it
/// holds more; by its id when it holds a double quote.
pub fn team_argument(given: &str, id: &str) -> String {
    if !given.is_empty()
        && given
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))
    {
        given.to_owned()
    } else if given.contains('"') {
        id.to_owned()
    } else {
        format!("\"{given}\"")
    }
}

/// The text of [`team_copy_command_line`].
pub const TEAM_COPY_COMMAND: &str =
    "To work on {team}'s copy, run this in {repository}: rondun join {argument}";

/// What a join says when it uses the team's copy of the repository
/// (`attention::TeamCopyAnswer::Team`): "Using Acme's copy of this repository."
pub fn using_team_copy_line(team: &str) -> String {
    crate::words::fill(USING_TEAM_COPY, &[("team", team)])
}

/// The text of [`using_team_copy_line`].
pub const USING_TEAM_COPY: &str = "Using {team}'s copy of this repository.";

/// The line a repository shows while its move waits for the server (its move row is
/// `UploadState::Pending`): "Moving to Acme". Derived from the row; there is no `Home` for it.
pub fn moving_line(team: &str) -> String {
    crate::words::fill(MOVING_TO, &[("team", team)])
}

/// The text of [`moving_line`].
pub const MOVING_TO: &str = "Moving to {team}";

/// The button that opens the list of repositories that can move to a team, and that list's
/// title.
pub const MOVE_TO_A_TEAM: &str = "Move to a team";

/// The list's button once a team is chosen: "Move to Acme".
pub fn move_to_label(team: &str) -> String {
    crate::words::fill(MOVE_TO, &[("team", team)])
}

/// The text of [`move_to_label`].
pub const MOVE_TO: &str = "Move to {team}";

/// The words before the two labels of [`MoveHistory`], where the person chooses what teammates
/// see of the past.
pub const HISTORY_QUESTION: &str = "Teammates see";

// ---- What stays the person's own after a move "from now on" ----

closed_list! {
    /// The kinds of record a move "from now on" may keep private ([`stamped_at_move`]). Named
    /// for the SQL rule `sql::CLOSED_AT_MOVE`.
    pub enum PastKind("past_kind") {
        Session = "session", "Session",
        /// A work item started on rondun (`item::Source::Local`). A GitHub issue is never kept
        /// private: the tracker shows it to the team anyway.
        LocalItem = "local_item", "Work item",
        Message = "message", "Message",
        Note = "note", "Note",
    }
}

/// An open session with no event for this long at the move is counted as past, not as open
/// work: a session that crashed or was left long ago never ends, and its stored state stays
/// open ([`long_quiet`]).
pub const PAST_AFTER_QUIET: Millis = Millis::days(7);

/// Whether a session's last event is more than [`PAST_AFTER_QUIET`] before `now`, the clock of
/// the transaction that stamps (the move's `now()` on the server).
pub fn long_quiet(last_event_at: Millis, now: Millis) -> bool {
    now - last_event_at > PAST_AFTER_QUIET
}

/// One record of a moved repository, as a move "from now on" reads it in its own transaction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PastRecord {
    /// `long_quiet`: [`long_quiet`] of the session's last event and the move's `now()`.
    Session {
        state: SessionState,
        long_quiet: bool,
    },
    Item {
        source: Source,
        tracker: TrackerState,
    },
    Message(MessageState),
    /// `written_before_move`: the note was suggested before the move's transaction began (its
    /// `suggested_at` is before that transaction's `now()`).
    Note {
        written_before_move: bool,
    },
}

impl PastRecord {
    /// The record's kind, the word of its state and the flag, as `sql::CLOSED_AT_MOVE` takes
    /// them (`kind`, `state`, `written_before`); `None` for a GitHub issue, which is never
    /// stamped. The flag is `long_quiet` for a session and `written_before_move` for a note;
    /// other kinds pass `false`.
    pub fn sql_args(self) -> Option<(PastKind, &'static str, bool)> {
        match self {
            PastRecord::Session { state, long_quiet } => {
                Some((PastKind::Session, state.as_str(), long_quiet))
            }
            PastRecord::Item {
                source: Source::Local,
                tracker,
            } => Some((PastKind::LocalItem, tracker.as_str(), false)),
            PastRecord::Item { .. } => None,
            PastRecord::Message(m) => Some((PastKind::Message, m.as_str(), false)),
            PastRecord::Note {
                written_before_move,
            } => Some((PastKind::Note, "", written_before_move)),
        }
    }
}

/// Whether a record was closed at the move, and so stays visible only to the person who moved
/// it: a session that ended (ended, taken over, revoked), or that is open but [`long_quiet`]
/// (its last event is more than [`PAST_AFTER_QUIET`] before the move); a work item started on
/// rondun that is done (closed or gone); a message that is closed (a notice, an answered or a
/// withdrawn question); a note written before the move. Open work is shared from the moment of the move.
/// The same rule is `sql/closed_at_move.sql`, for the server's one `UPDATE … SET private_to`
/// per table.
pub fn closed_at_move(record: PastRecord) -> bool {
    match record {
        PastRecord::Session { state, long_quiet } => !state.is_open() || long_quiet,
        PastRecord::Item {
            source: Source::Local,
            tracker,
        } => tracker != TrackerState::Open,
        PastRecord::Item { .. } => false,
        PastRecord::Message(m) => m != MessageState::Open,
        PastRecord::Note {
            written_before_move,
        } => written_before_move,
    }
}

/// Whether a move with `history` stamps `record` private to the person who moves: with
/// [`MoveHistory::All`] nothing is; "from now on" stamps what was [`closed_at_move`].
///
/// The server sets `private_to = <the mover>` on each stamped row (a person's own workspace has
/// one member, so every record in it is theirs), in the move's transaction. A checkpoint, a
/// claim, a takeover or a handoff has no stamp of its own: it is seen by whoever sees its
/// session or item. Nothing is ever unstamped: a long quiet session stamped at the move stays
/// private if it wakes up later.
pub fn stamped_at_move(history: MoveHistory, record: PastRecord) -> bool {
    history == MoveHistory::FromNow && closed_at_move(record)
}

/// Whether a record that first reaches the server through the old team's path after a move is
/// stamped private to its person. After a move a machine that was offline still sends the rows
/// it queued under the old team (the person's own workspace); the server stores them in the
/// repository's team now. With "from now on", a row that arrives already closed is stamped,
/// by the same test as at the move ([`closed_at_move`]): a session that ended offline, a work
/// item made and closed offline, a closed message. A note that arrives late counts as written
/// before the move. Open work that arrives late is shared, as at the move. With
/// [`MoveHistory::All`] nothing is stamped.
///
/// The server calls it when it stores a row that came through the old path, in that write's
/// transaction, and sets `private_to` to the row's person (the workspace's one member). A
/// session's `long_quiet` is read against that transaction's `now()`. Like a stamp at the move,
/// it is never undone.
pub fn stamped_on_late_arrival(history: MoveHistory, record: PastRecord) -> bool {
    let record = match record {
        PastRecord::Note { .. } => PastRecord::Note {
            written_before_move: true,
        },
        other => other,
    };
    stamped_at_move(history, record)
}

/// Whether `reader` sees a record whose `private_to` is the given person: everyone sees a record
/// that is not private, and only its person sees one that is. Every read of the server filters
/// sessions, items, messages and notes with it (the board, the feed, the briefing, the web's
/// lists, counts included), through its SQL twin `sql::VISIBLE_TO`. Ids are compared as text.
pub fn visible_to(private_to: Option<&str>, reader: &str) -> bool {
    private_to.is_none_or(|p| p == reader)
}

// ---- What a join carries ----

/// The most past sessions one join carries.
pub const JOIN_MAX_SESSIONS: usize = 500;
/// A past session is carried only when its last event is this recent: older ones have no
/// checkpoint the server would keep (`checkpoint::KEEP_AFTER_LAST_EVENT`).
pub const JOIN_SESSIONS_WITHIN: Millis = crate::checkpoint::KEEP_AFTER_LAST_EVENT;

/// What a join from this machine carries, besides the repository and its open items.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct JoinCarry {
    /// Items that are done (closed or gone).
    pub done_items: bool,
    /// The heads of past sessions ([`join_takes_session`]).
    pub past_sessions: bool,
}

/// What a join carries: everything into the person's own workspace (`to_personal`), whatever
/// `history` says; into a team, the past only with [`MoveHistory::All`]. With "only from now
/// on" the past stays on the machine, the person's own; nothing of it is sent.
///
/// The client sends no more than this. The server refuses `bad_input` a join that sends done
/// items or sessions this excludes.
pub fn join_carries(to_personal: bool, history: MoveHistory) -> JoinCarry {
    let past = to_personal || history == MoveHistory::All;
    JoinCarry {
        done_items: past,
        past_sessions: past,
    }
}

/// Whether a join takes one past session's head: a closed session (an open one reaches the
/// server through the batch), whose last event is within [`JOIN_SESSIONS_WITHIN`] of `now`.
/// The client sends the newest [`JOIN_MAX_SESSIONS`] that pass; the server answers the ones it
/// did not take (these, and any it already knows with another repository) in
/// `JoinAnswer::skipped`. `now` is the server's clock on the server, the machine's on the
/// machine; a session near the edge may pass on one and not the other, and is then skipped.
pub fn join_takes_session(state: SessionState, last_event_at: Millis, now: Millis) -> bool {
    !state.is_open() && (last_event_at + JOIN_SESSIONS_WITHIN).is_after(now)
}

// ---- Moving every local repository at once ----

closed_list! {
    /// What asking to move many repositories at once (`local_repositories_join_all`) did with
    /// each one. The answer is given at once; the work goes on in the background (a join's
    /// uploads, a move's request), and each repository's home and its pending move say how it
    /// stands later.
    pub enum JoinAllOutcome("join_all_outcome") {
        /// On this machine: its join to the place started (`HomeMove::ConfirmJoin`).
        Joining = "joining", "Joining",
        /// In the person's own workspace: its move to the team was asked (a pending move).
        Moving = "moving", "Moving",
        /// It is in that place already, or on its way there: nothing new was started.
        AlreadyThere = "already_there", "Already there",
        /// Not started, with the reason (the words of `move_check` or `repository::join_ask`).
        Refused = "refused", "Not moved",
    }
}

// ---- A new repository ----

/// Where a repository rondun sees for the first time goes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NewRepositoryStep {
    /// It stays on this machine.
    StayHere,
    /// The core joins it to the person's own workspace, carrying everything.
    JoinWorkspace,
    /// One of the person's teams has it: the card `attention::Card::TeamHasIt` asks once,
    /// and it stays on this machine until the person answers.
    AskTeam,
}

/// The one rule for a new repository. Not signed in: it stays here, free. Signed in: by the
/// machine's setting (`settings::NewRepositories`), the workspace in the cloud or this machine;
/// but when one of the person's teams (not the workspace) already has it (`team_has_it`, from
/// the lookup of the teams that have an address), it never goes to the workspace by itself: the
/// person is asked. When the workspace may not use the cloud it stays here and nothing is sent.
pub fn new_repository_step(
    signed_in: bool,
    setting: NewRepositories,
    team_has_it: bool,
    workspace_cloud: CloudAccess,
) -> NewRepositoryStep {
    if !signed_in {
        return NewRepositoryStep::StayHere;
    }
    if team_has_it {
        return NewRepositoryStep::AskTeam;
    }
    match setting {
        NewRepositories::Cloud if workspace_cloud.may_send() => NewRepositoryStep::JoinWorkspace,
        _ => NewRepositoryStep::StayHere,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn facts() -> MoveFacts<'static> {
        MoveFacts {
            by_person: true,
            from_own_workspace: true,
            same_team: false,
            to_personal: false,
            to_role: Some(Role::Member),
            to_name: "Acme",
            project_left_behind: None,
            target_has_it: false,
            project_name_taken: None,
            target_bytes: 0,
            moving_bytes: 0,
            target_cloud: CloudAccess::Free,
        }
    }

    fn refusal(f: MoveFacts<'_>) -> (Code, String) {
        let r = move_check(&f).unwrap_err();
        (r.code, r.message)
    }

    #[test]
    fn a_move_goes_from_the_own_workspace_to_a_team_the_person_is_in() {
        assert!(move_check(&facts()).is_ok());
        let f = facts();
        assert_eq!(
            refusal(MoveFacts {
                by_person: false,
                ..f
            }),
            (Code::NotAllowed, "Only a person moves a repository.".into())
        );
        assert_eq!(
            refusal(MoveFacts {
                same_team: true,
                to_personal: true,
                ..f
            }),
            (Code::WrongState, "It is in that team already.".into())
        );
        assert_eq!(
            refusal(MoveFacts {
                from_own_workspace: false,
                ..f
            }),
            (
                Code::NotAllowed,
                "Only a repository in your own workspace can move to a team.".into()
            )
        );
        assert_eq!(
            refusal(MoveFacts {
                to_personal: true,
                ..f
            }),
            (
                Code::NotAllowed,
                "A repository moves to a team, not to another workspace.".into()
            )
        );
        assert_eq!(refusal(MoveFacts { to_role: None, ..f }).0, Code::NotMember);
        assert_eq!(
            refusal(MoveFacts {
                project_left_behind: Some("shop"),
                ..f
            }),
            (
                Code::BadInput,
                "Move every repository of the project shop together.".into()
            )
        );
        assert_eq!(
            refusal(MoveFacts {
                target_has_it: true,
                ..f
            }),
            (
                Code::WrongState,
                "Acme has this repository already. Use the team's copy; your past sessions stay in your workspace.".into()
            )
        );
        assert_eq!(
            refusal(MoveFacts {
                project_name_taken: Some("shop"),
                ..f
            }),
            (
                Code::NameTaken,
                "Acme has a project named shop. Give it another name to move it.".into()
            )
        );
        let full = MoveFacts {
            target_bytes: crate::project_file::MAX_TEAM_BYTES - 10,
            moving_bytes: 11,
            ..f
        };
        assert_eq!(
            refusal(full),
            (Code::QuotaFull, crate::project_file::TEAM_FULL.into())
        );
        assert!(
            move_check(&MoveFacts {
                moving_bytes: 10,
                ..full
            })
            .is_ok()
        );
        let ended = refusal(MoveFacts {
            target_cloud: CloudAccess::Ended,
            ..f
        });
        assert_eq!(ended.0, Code::CloudEnded);
        assert!(ended.1.contains("for Acme"), "{}", ended.1);
        assert_eq!(moving_line("Acme"), "Moving to Acme");
        assert_eq!(move_to_label("Acme"), "Move to Acme");
        assert_eq!(MOVE_TO_A_TEAM, "Move to a team");
        assert_eq!(HISTORY_QUESTION, "Teammates see");
        assert_eq!(MoveHistory::default(), MoveHistory::FromNow);
        assert_eq!(MoveHistory::FromNow.label(), "Only from now on");
        assert_eq!(MoveHistory::All.label(), "Past sessions too");
        assert_eq!(JoinAllOutcome::Refused.label(), "Not moved");
    }

    #[test]
    fn a_machine_that_refuses_before_keeping_says_nothing_was_moved() {
        let f = facts();
        let ended = MoveFacts {
            target_cloud: CloudAccess::Ended,
            ..f
        };
        let r = move_check_here(&ended).unwrap_err();
        assert_eq!(r.code, Code::CloudEnded);
        assert_eq!(
            r.message,
            "The cloud trial ended for Acme. It was not moved; try again when the cloud is on."
        );
        assert_eq!(may_join_here(CloudAccess::Ended, "Acme").unwrap_err(), r);
        assert!(may_join_here(CloudAccess::Trial, "Acme").is_ok());
        assert!(move_check_here(&f).is_ok());
        // Every other refusal keeps its words, in the same order.
        let has_it = MoveFacts {
            target_has_it: true,
            ..ended
        };
        assert_eq!(move_check_here(&has_it), move_check(&has_it));
        assert_eq!(
            team_copy_command_line("Acme", "shop", "Acme"),
            "To work on Acme's copy, run this in shop: rondun join Acme"
        );
        assert_eq!(
            using_team_copy_line("Acme"),
            "Using Acme's copy of this repository."
        );
        assert_eq!(team_argument("Acme", "t1"), "Acme");
        assert_eq!(team_argument("Acme Inc", "t1"), "\"Acme Inc\"");
        assert_eq!(team_argument("Say \"hi\"", "t1"), "t1");
        assert_eq!(team_argument("", "t1"), "\"\"");
    }

    #[test]
    fn from_now_on_keeps_what_was_closed_private_and_shares_open_work() {
        use PastRecord as P;
        for &state in SessionState::ALL {
            let session = |long_quiet| P::Session { state, long_quiet };
            assert_eq!(closed_at_move(session(false)), !state.is_open(), "{state}");
            assert!(closed_at_move(session(true)), "{state}");
            assert_eq!(session(true).sql_args().map(|a| a.2), Some(true));
        }
        let item = |source, tracker| P::Item { source, tracker };
        assert!(!closed_at_move(item(Source::Local, TrackerState::Open)));
        assert!(closed_at_move(item(Source::Local, TrackerState::Closed)));
        assert!(closed_at_move(item(Source::Local, TrackerState::Gone)));
        assert!(!closed_at_move(item(Source::Github, TrackerState::Closed)));
        assert!(!closed_at_move(P::Message(MessageState::Open)));
        assert!(closed_at_move(P::Message(MessageState::Sent)));
        assert!(closed_at_move(P::Message(MessageState::Answered)));
        assert!(closed_at_move(P::Message(MessageState::Withdrawn)));
        assert!(closed_at_move(P::Note {
            written_before_move: true
        }));
        assert!(!closed_at_move(P::Note {
            written_before_move: false
        }));
        let ended = P::Session {
            state: SessionState::Ended,
            long_quiet: false,
        };
        assert!(stamped_at_move(MoveHistory::FromNow, ended));
        assert!(!stamped_at_move(MoveHistory::All, ended));
        let quiet = P::Session {
            state: SessionState::Idle,
            long_quiet: true,
        };
        assert!(stamped_at_move(MoveHistory::FromNow, quiet));
        assert!(!stamped_at_move(MoveHistory::All, quiet));
        assert_eq!(item(Source::Github, TrackerState::Closed).sql_args(), None);
    }

    #[test]
    fn a_late_row_is_stamped_when_it_arrives_closed() {
        use MoveHistory::{All, FromNow};
        use PastRecord as P;
        let session = |state, long_quiet| P::Session { state, long_quiet };
        let item = |source, tracker| P::Item { source, tracker };
        let late = |r| stamped_on_late_arrival(FromNow, r);
        assert!(late(session(SessionState::Ended, false)));
        assert!(late(session(SessionState::Revoked, false)));
        assert!(!late(session(SessionState::Working, false)));
        assert!(late(session(SessionState::Paused, true)));
        assert!(late(item(Source::Local, TrackerState::Closed)));
        assert!(!late(item(Source::Local, TrackerState::Open)));
        assert!(!late(item(Source::Github, TrackerState::Closed)));
        assert!(late(P::Message(MessageState::Answered)));
        assert!(!late(P::Message(MessageState::Open)));
        for written_before_move in [false, true] {
            assert!(late(P::Note {
                written_before_move
            }));
        }
        for record in [
            session(SessionState::Ended, true),
            item(Source::Local, TrackerState::Gone),
            P::Message(MessageState::Sent),
            P::Note {
                written_before_move: true,
            },
        ] {
            assert!(!stamped_on_late_arrival(All, record), "{record:?}");
        }
    }

    #[test]
    fn a_session_is_long_quiet_after_seven_days_without_an_event() {
        let now = Millis::days(100);
        assert_eq!(PAST_AFTER_QUIET, Millis::days(7));
        assert!(!long_quiet(now, now));
        assert!(!long_quiet(Millis::days(93), now));
        assert!(long_quiet(Millis(Millis::days(93).0 - 1), now));
        assert!(long_quiet(Millis::days(1), now));
    }

    #[test]
    fn a_private_record_is_seen_only_by_its_person() {
        assert!(visible_to(None, "p1"));
        assert!(visible_to(Some("p1"), "p1"));
        assert!(!visible_to(Some("p1"), "p2"));
    }

    #[test]
    fn a_join_carries_the_past_into_the_workspace_and_into_a_team_only_when_asked() {
        let all = JoinCarry {
            done_items: true,
            past_sessions: true,
        };
        let none = JoinCarry {
            done_items: false,
            past_sessions: false,
        };
        assert_eq!(join_carries(true, MoveHistory::FromNow), all);
        assert_eq!(join_carries(true, MoveHistory::All), all);
        assert_eq!(join_carries(false, MoveHistory::All), all);
        assert_eq!(join_carries(false, MoveHistory::FromNow), none);
        let now = Millis::days(100);
        assert!(join_takes_session(
            SessionState::Ended,
            Millis::days(71),
            now
        ));
        assert!(!join_takes_session(
            SessionState::Ended,
            Millis::days(70),
            now
        ));
        assert!(!join_takes_session(SessionState::Idle, now, now));
        assert!(join_takes_session(SessionState::Revoked, now, now));
        assert_eq!(JOIN_MAX_SESSIONS, 500);
    }

    #[test]
    fn a_new_repository_goes_to_the_workspace_unless_a_team_has_it_or_the_person_said_no() {
        use NewRepositories as N;
        use NewRepositoryStep as S;
        let free = CloudAccess::Free;
        assert_eq!(
            new_repository_step(false, N::Cloud, true, free),
            S::StayHere
        );
        assert_eq!(
            new_repository_step(true, N::Cloud, false, free),
            S::JoinWorkspace
        );
        assert_eq!(
            new_repository_step(true, N::Machine, false, free),
            S::StayHere
        );
        assert_eq!(new_repository_step(true, N::Cloud, true, free), S::AskTeam);
        assert_eq!(
            new_repository_step(true, N::Machine, true, free),
            S::AskTeam
        );
        assert_eq!(
            new_repository_step(true, N::Cloud, false, CloudAccess::Ended),
            S::StayHere
        );
    }
}
