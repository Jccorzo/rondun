//! One example answer per state, built from `rules`, for `contract/examples/`.
//!
//! `cargo xtask gen` writes each to `contract/examples/<name>.json`. The desktop, web and server
//! tests read the same files, at the same commit, and must show the same word, the same actions
//! and the same counts (plan 02, 2.2). Every example is deterministic: fixed ids and times, and
//! actions computed by `rules::actions` for one reader, the holder's own person in the desktop
//! app.

use crate::common::*;
use crate::error::{Current, ErrorBody};
use crate::feed::{FeedAnswer, FeedEvent, FeedKind};
use crate::project::*;
use crate::requests::*;
use crate::version::Version;
use crate::views::*;
use crate::views::{CloudView, TeamCopy};
use crate::word::OpenWord;
use rules::ClosedList;
use rules::actions::{self, Actor, Surface};
use rules::checkpoint::{CheckpointMode, CheckpointState};
use rules::claim::{ClaimStatus, PathMode};
use rules::email::{EmailCodePurpose, EmailOutcome, EmailService, MailState};
use rules::github::{GateSetup, GateVerdict, InstallationState};
use rules::item::{Intake, ItemStatus, Source};
use rules::message::{MessageKind, MessageState, MessageWord};
use rules::note::{NoteState, NoteWord};
use rules::people::{CloudKeyStatus, InvitationStatus, MachineState, Role, SignInStatus};
use rules::repository::{Home, ShareStatus};
use rules::session::{Agent, PauseReason, SessionState, SessionStatus, SessionWord};
use rules::setup::ConnectionWord;
use rules::takeover::{TakeoverReason, TakeoverStatus};
use serde::Serialize;

/// One example: its file name without `.json`, and its JSON.
#[derive(Clone, Debug, PartialEq)]
pub struct Example {
    pub name: String,
    pub json: serde_json::Value,
}

/// The fixed "now" of every example: 2026-12-13T12:00:00Z.
pub const NOW: Time = Time(1_797_163_200_000);
const MIN: i64 = 60_000;
/// An invitation made at [`NOW`] runs out this many minutes later.
const LIFETIME_MINUTES: i64 = rules::people::INVITATION_LIFETIME.0 / MIN;

fn at(minutes_from_now: i64) -> Time {
    Time(NOW.0 + minutes_from_now * MIN)
}

const REPO: &str = "0b8e3c3e-5d1a-4f2e-9b7a-1c2d3e4f5a60";
const SESSION: &str = "5e55a1c0-0000-4000-8000-000000000001";
const OTHER_SESSION: &str = "5e55a1c0-0000-4000-8000-000000000002";
const ITEM: &str = "17e40000-0000-4000-8000-000000000042";
const CLAIM: &str = "c1a10000-0000-4000-8000-000000000001";

fn reader() -> Actor {
    Actor {
        surface: Surface::App,
        role: Some(Role::Owner),
        is_holders_person: true,
        is_sender: true,
    }
}

fn ana() -> PersonRef {
    PersonRef {
        id: UserId::new("a0a00000-0000-4000-8000-000000000001"),
        name: "Ana".into(),
    }
}

fn bob() -> PersonRef {
    PersonRef {
        id: UserId::new("b0b00000-0000-4000-8000-000000000002"),
        name: "Bob".into(),
    }
}

fn repository() -> RepositoryRef {
    RepositoryRef {
        id: RepositoryId::new(REPO),
        name: "shop".into(),
        home: Home::Team.into(),
        team: Some(TeamId::new(ACME)),
    }
}

/// The team "Acme" of [`team`].
const ACME: &str = "7ea40000-0000-4000-8000-000000000001";
/// Ana's own workspace.
const ANA_WORKSPACE: &str = "7ea40000-0000-4000-8000-0000000000a1";

fn status_for_word(word: SessionWord) -> (SessionStatus, bool) {
    match word {
        SessionWord::Working => (SessionStatus::Working, true),
        SessionWord::Waiting => (SessionStatus::Idle, true),
        SessionWord::Stopped => (SessionStatus::Paused, true),
        SessionWord::Quiet => (SessionStatus::Working, false),
        SessionWord::TakenOver => (SessionStatus::TakenOver, true),
        SessionWord::Ended => (SessionStatus::Ended, true),
    }
}

/// A session showing `word`. The word is computed by `rules::session::session_word`.
pub fn session(word: SessionWord) -> SessionView {
    let (status, fresh) = status_for_word(word);
    let computed = rules::session::session_word(status, fresh);
    assert_eq!(computed, word, "the example's facts give its word");
    let closed = matches!(status, SessionStatus::TakenOver | SessionStatus::Ended);
    SessionView {
        id: SessionId::new(SESSION),
        handle: SessionHandle::new("s_7f3k"),
        agent: Agent::ClaudeCode.into(),
        person: Some(ana()),
        machine: MachineRef {
            id: MachineId::new("3ac40000-0000-4000-8000-000000000001"),
            name: "Ana's MacBook".into(),
        },
        word: computed.into(),
        pause_reason: (status == SessionStatus::Paused).then(|| PauseReason::RateLimit.into()),
        item: (!closed).then(|| ItemId::new(ITEM)),
        title: None,
        last_event_at: if fresh { at(-2) } else { at(-31) },
        ended_at: closed.then(|| at(-1)),
        share: ShareStatus::Shared.into(),
        actions: action_views(actions::session_actions(status, &reader())),
        touched: if closed {
            Vec::new()
        } else {
            vec![TouchView {
                path: "src/checkout/cart.rs".into(),
                at: at(-3),
            }]
        },
        // Filled by servers that know it; the examples leave the reset time out, as an older
        // server does.
        limit_resets_at: None,
        plan: (!closed).then_some(PlanProgress {
            done: 3,
            total: 6,
            approval: Some(rules::project_file::PlanApproval::Approved.into()),
        }),
        worked_at: (!closed).then(|| at(if fresh { -3 } else { -40 })),
    }
}

fn claim_for_item(status: ItemStatus) -> Option<ClaimStatus> {
    match status {
        ItemStatus::InProgress => Some(ClaimStatus::Live),
        ItemStatus::Paused => Some(ClaimStatus::Paused),
        _ => None,
    }
}

/// An item showing `status`, computed by `rules::item::item_status`.
pub fn item(status: ItemStatus) -> ItemView {
    use rules::item::TrackerState;
    let claim = claim_for_item(status);
    let tracker = if status == ItemStatus::Done {
        TrackerState::Closed
    } else {
        TrackerState::Open
    };
    let intake = if status == ItemStatus::Held {
        Intake::Held
    } else {
        Intake::Open
    };
    let computed = rules::item::item_status(tracker, status == ItemStatus::InReview, claim, intake);
    assert_eq!(computed, status, "the example's facts give its status");
    let facts = actions::ItemFacts {
        status,
        source: Source::Github,
        intake,
        claim,
        open_offer: false,
    };
    ItemView {
        id: ItemId::new(ITEM),
        source: Source::Github.into(),
        number: Some(42),
        title: "Checkout fails when the cart is empty".into(),
        status: status.into(),
        holder: claim.map(|c| HolderView {
            session: SessionId::new(SESSION),
            handle: SessionHandle::new("s_7f3k"),
            agent: Agent::ClaudeCode.into(),
            person: Some(ana()),
            claim: c.into(),
            lease_until: at(11),
            paths: vec![PathView {
                path: "src/checkout/".into(),
                mode: PathMode::Shared.into(),
            }],
        }),
        saved_work_at: (status == ItemStatus::Ready).then(|| at(-58)),
        version: 3,
        share: ShareStatus::Shared.into(),
        actions: action_views(actions::item_actions(&facts, &reader())),
    }
}

/// A claim showing `status`.
pub fn claim(status: ClaimStatus) -> ClaimView {
    ClaimView {
        id: ClaimId::new(CLAIM),
        item: ItemId::new(ITEM),
        session: SessionId::new(SESSION),
        status: status.into(),
        lease_until: if status == ClaimStatus::Expired {
            at(-3)
        } else {
            at(11)
        },
        paths: vec![
            PathView {
                path: "src/checkout/".into(),
                mode: PathMode::Exclusive.into(),
            },
            PathView {
                path: "src/cart.rs".into(),
                mode: PathMode::Shared.into(),
            },
        ],
        paths_version: 2,
    }
}

fn message(word: MessageWord) -> MessageView {
    use MessageKind::{Notice, Question};
    use rules::message::{Fate, NotArrived};
    let (kind, state, fate, due) = match word {
        MessageWord::Sent => (Notice, MessageState::Sent, Fate::Waits, None),
        MessageWord::Shown => (Notice, MessageState::Sent, Fate::Heard, None),
        MessageWord::PassedOn => (Notice, MessageState::Sent, Fate::PassOn(()), None),
        MessageWord::Waiting => (Question, MessageState::Open, Fate::Waits, Some(at(30))),
        MessageWord::Overdue => (Question, MessageState::Open, Fate::Waits, Some(at(-5))),
        MessageWord::Answered => (Question, MessageState::Answered, Fate::Heard, Some(at(30))),
        MessageWord::Undeliverable => (
            Question,
            MessageState::Open,
            Fate::NotArrived(NotArrived::Over),
            Some(at(30)),
        ),
        MessageWord::Withdrawn => (Question, MessageState::Withdrawn, Fate::Heard, Some(at(30))),
    };
    let to_session = matches!(fate, Fate::PassOn(_) | Fate::NotArrived(_));
    let heard = !matches!(word, MessageWord::Sent) && !to_session;
    let computed =
        rules::message::message_word(kind, state, due.map(Into::into), &fate, NOW.into());
    assert_eq!(computed, word);
    let answered = state == MessageState::Answered;
    MessageView {
        id: MessageId::new("3e550000-0000-4000-8000-000000000001"),
        kind: kind.into(),
        word: word.into(),
        to_item: (!to_session).then(|| ItemId::new(ITEM)),
        to_session: to_session.then(|| SessionId::new(SESSION)),
        from_session: Some(SessionId::new(OTHER_SESSION)),
        from_person: Some(PersonRef {
            id: UserId::new("b0b00000-0000-4000-8000-000000000002"),
            name: "Bob".into(),
        }),
        about_item: None,
        body: "Are you changing the cart's total? I need it for #43.".into(),
        answer: answered.then(|| "Yes, until about 15:00.".into()),
        answered_at: answered.then(|| at(-1)),
        due_at: due,
        created_at: at(-10),
        shown_at: heard.then(|| at(-9)),
        actions: action_views(actions::message_actions(kind, state, true, &reader())),
    }
}

fn note(word: NoteWord) -> NoteView {
    let state = match word {
        NoteWord::Suggested => NoteState::Suggested,
        NoteWord::Accepted | NoteWord::MayBeOld => NoteState::Accepted,
        NoteWord::Rejected => NoteState::Rejected,
        NoteWord::Retired => NoteState::Retired,
    };
    let review_after = if word == NoteWord::MayBeOld {
        Some(at(-1))
    } else {
        Some(at(60 * 24 * 30))
    };
    assert_eq!(
        rules::note::note_word(state, review_after.map(Into::into), NOW.into()),
        word
    );
    NoteView {
        id: NoteId::new("7e7e0000-0000-4000-8000-000000000001"),
        body: "Run the checkout tests with --test-threads=1: they share a port.".into(),
        path: Some("src/checkout/".into()),
        word: word.into(),
        suggested_by: Some(SessionId::new(SESSION)),
        suggested_person: Some(ana()),
        suggested_at: at(-60 * 24),
        decided_by: (state != NoteState::Suggested).then(bob),
        decided_at: (state != NoteState::Suggested).then(|| at(-60 * 20)),
        version: if state == NoteState::Suggested { 1 } else { 2 },
        review_after,
        actions: action_views(actions::note_actions(state, &reader())),
    }
}

fn checkpoint(state: CheckpointState) -> CheckpointView {
    let stored = matches!(
        state,
        CheckpointState::Stored | CheckpointState::Deleting | CheckpointState::Deleted
    );
    CheckpointView {
        session: SessionId::new(SESSION),
        seq: 7,
        item: Some(ItemId::new(ITEM)),
        state: state.into(),
        mode: CheckpointMode::Code.into(),
        base_sha: "4b825dc642cb6eb9a060e54bf8d69288fbee4904".into(),
        created_at: at(-20),
        stored_at: stored.then(|| at(-19)),
        delete_after: at(60 * 24 * 14),
        actions: action_views(actions::checkpoint_actions(state, &reader())),
    }
}

fn takeover(status: TakeoverStatus) -> TakeoverView {
    let accepted = matches!(status, TakeoverStatus::Accepted | TakeoverStatus::Confirmed);
    TakeoverView {
        id: TakeoverId::new("7a4e0000-0000-4000-8000-000000000001"),
        item: ItemId::new(ITEM),
        from_session: SessionId::new(SESSION),
        to_session: accepted.then(|| SessionId::new(OTHER_SESSION)),
        reason: TakeoverReason::Limit.into(),
        status: status.into(),
        offered_until: if status == TakeoverStatus::Expired {
            at(-1)
        } else {
            at(15)
        },
        from_seq: accepted.then_some(7),
    }
}

fn tool(word: ConnectionWord) -> ToolView {
    ToolView {
        tool: Agent::ClaudeCode.into(),
        connection: word.into(),
        found: true,
        file: "~/.claude/settings.json".into(),
    }
}

fn local_repositories() -> crate::local::RepositoriesAnswer {
    crate::local::RepositoriesAnswer {
        server_time: NOW,
        repositories: vec![crate::local::LocalRepository {
            repository: RepositoryRef {
                home: Home::Machine.into(),
                team: None,
                ..repository()
            },
            team_repository: None,
            folder: "/Users/ana/code/shop".into(),
            is_git: true,
            team: None,
            project: None,
            checkouts: vec!["/Users/ana/code/shop".into()],
            remote: None,
            cloud_agents: Vec::new(),
            refused: None,
            moving_to: None,
            team_copy: None,
        }],
    }
}

fn preview(change: rules::setup::SetupChange) -> crate::local::SetupPreviewView {
    use rules::setup::{DiffSide, SetupChange};
    let ours = [
        "  \"hooks\": {",
        "    \"Stop\": [{\"hooks\": [{\"type\": \"command\", \"command\": \"~/.rondun/bin/rondun hook claude-code\"}]}]",
        "  },",
    ];
    let ours_side = match change {
        SetupChange::Connect => DiffSide::Added,
        SetupChange::Disconnect => DiffSide::Removed,
    };
    let mut lines = vec![crate::local::DiffLine {
        side: DiffSide::Same.into(),
        text: "{".into(),
    }];
    lines.extend(ours.iter().map(|t| crate::local::DiffLine {
        side: ours_side.into(),
        text: (*t).into(),
    }));
    lines.extend(
        ["  \"theme\": \"dark\"", "}"]
            .iter()
            .map(|t| crate::local::DiffLine {
                side: DiffSide::Same.into(),
                text: (*t).into(),
            }),
    );
    crate::local::SetupPreviewView {
        tool: Agent::ClaudeCode.into(),
        change: change.into(),
        folder: None,
        file: "~/.claude/settings.json".into(),
        file_sha256: Some("5f0c".repeat(16)),
        lines,
        backup: Some(
            "~/Library/Application Support/rondun/backups/claude-settings-1797163200000.json"
                .into(),
        ),
    }
}

/// A link invitation from Ana. An accepted one was opened and accepted by Bob.
fn invitation(status: InvitationStatus) -> InvitationView {
    let accepted = status == InvitationStatus::Accepted;
    InvitationView {
        id: InvitationId::new("1a710000-0000-4000-8000-000000000001"),
        role: Role::Member.into(),
        status: status.into(),
        expires_at: if status == InvitationStatus::Expired {
            at(-60)
        } else {
            at(LIFETIME_MINUTES)
        },
        secret: None,
        email_display: None,
        sent_at: None,
        sent_count: 0,
        resend_after: None,
        mail: None,
        invited_by: Some(ana()),
        opened_at: accepted.then(|| at(-12)),
        accepted_by: accepted.then(bob),
        actions: action_views(actions::invitation_actions(
            &link_invitation_facts(status),
            &reader(),
        )),
    }
}

/// An open invitation by email to Bob, sent once `sent_minutes_ago`, read in the desktop app.
fn email_invitation(sent_minutes_ago: i64, sent_count: i32, mail: MailState) -> InvitationView {
    let sent_at = at(-sent_minutes_ago);
    let facts = actions::InvitationFacts {
        is_email: true,
        sent_count,
        last_sent_at: Some(sent_at.into()),
        ..link_invitation_facts(InvitationStatus::Open)
    };
    InvitationView {
        id: InvitationId::new("1a710000-0000-4000-8000-000000000002"),
        email_display: Some("Bob@example.com".into()),
        sent_at: Some(sent_at),
        sent_count,
        resend_after: rules::people::invitation_resend_after(Some(sent_at.into())).map(Time::from),
        mail: Some(mail.into()),
        actions: action_views(actions::invitation_actions(&facts, &reader())),
        ..invitation(InvitationStatus::Open)
    }
}

/// The facts of a link invitation of this status, read at [`NOW`].
fn link_invitation_facts(status: InvitationStatus) -> actions::InvitationFacts {
    actions::InvitationFacts {
        status,
        is_email: false,
        sent_count: 0,
        last_sent_at: None,
        expires_at: if status == InvitationStatus::Expired {
            at(-60).into()
        } else {
            at(LIFETIME_MINUTES).into()
        },
        now: NOW.into(),
        email: rules::email::EmailService::On,
    }
}

/// The team facts of the examples' team: not a personal workspace, email on.
fn team_facts() -> actions::TeamFacts {
    actions::TeamFacts {
        is_personal: false,
        email: rules::email::EmailService::On,
    }
}

fn machine(state: MachineState) -> MachineView {
    MachineView {
        id: MachineId::new("3ac40000-0000-4000-8000-000000000001"),
        name: "Ana's MacBook".into(),
        person: ana(),
        state: state.into(),
        actions: action_views(actions::machine_actions(state, true, &reader())),
    }
}

fn cloud_key(status: CloudKeyStatus) -> CloudKeyView {
    CloudKeyView {
        id: CloudKeyId::new("c10d0000-0000-4000-8000-000000000001"),
        repository: repository().id,
        cloud: Agent::ClaudeCode.into(),
        created_by: ana(),
        status: status.into(),
        visible_in_sandbox: false,
        created_at: NOW,
        expires_at: Time(NOW.0 + rules::people::CLOUD_KEY_LIFETIME.0),
        secret: None,
        actions: action_views(actions::cloud_key_actions(status, true, &browser_reader())),
    }
}

fn connector_grant(status: rules::connector::GrantStatus) -> crate::connector::ConnectorGrantView {
    use rules::connector::{GrantStatus, RevokedWhy};
    let used = !matches!(status, GrantStatus::Issued);
    crate::connector::ConnectorGrantView {
        id: ConnectorGrantId::new("c0aa0000-0000-4000-8000-000000000001"),
        client: "Claude".into(),
        redirect_host: "claude.ai".into(),
        status: status.into(),
        revoked_why: (status == GrantStatus::Revoked).then(|| RevokedWhy::Person.into()),
        created_at: NOW,
        connected_at: used.then_some(NOW),
        last_used_at: used.then_some(NOW),
        actions: action_views(rules::connector::grant_actions(status, Surface::Browser)),
    }
}

fn team() -> TeamView {
    TeamView {
        id: TeamId::new(ACME),
        name: "Acme".into(),
        role: Role::Owner.into(),
        is_personal: false,
        repositories: vec![repository()],
        cloud: Some(cloud(rules::people::CloudAccess::Paid)),
    }
}

/// A cloud of each access, read at [`NOW`], with the check on since a day before (20 days
/// before for `ended`).
fn cloud(access: rules::people::CloudAccess) -> CloudView {
    use rules::people::CloudAccess as A;
    let now = rules::Millis::from(NOW);
    let on = Some(now - rules::Millis::DAY);
    let c = match access {
        A::Free => rules::people::cloud(None, None, now, now),
        A::Paid => rules::people::cloud(on, Some(now + rules::Millis::days(30)), now, now),
        A::Trial => rules::people::cloud(on, None, now - rules::Millis::days(2), now),
        A::Ended => {
            let long_ago = now - rules::Millis::days(20);
            rules::people::cloud(Some(long_ago), None, long_ago, now)
        }
    };
    assert_eq!(c.access, access);
    c.into()
}

/// Ana's own workspace, with a repository of its own.
fn workspace() -> TeamView {
    TeamView {
        id: TeamId::new(ANA_WORKSPACE),
        name: "Ana".into(),
        role: Role::Owner.into(),
        is_personal: true,
        repositories: vec![RepositoryRef {
            id: RepositoryId::new("0b8e3c3e-5d1a-4f2e-9b7a-1c2d3e4f5a61"),
            name: "notes".into(),
            home: Home::Team.into(),
            team: Some(TeamId::new(ANA_WORKSPACE)),
        }],
        cloud: Some(cloud(rules::people::CloudAccess::Trial)),
    }
}

/// Acme's own copy of `shop`.
fn team_copy() -> TeamCopy {
    TeamCopy {
        team: TeamId::new(ACME),
        team_name: "Acme".into(),
        repository: repository(),
        root_key: "github:118842".into(),
    }
}

fn move_examples(out: &mut Vec<Example>) {
    use crate::local::*;
    use rules::moves::{JoinAllOutcome, MoveHistory};
    for a in rules::people::CloudAccess::ALL {
        push(out, format!("cloud.{a}"), &cloud(*a));
    }
    let moved = workspace().repositories[0].clone();
    push(
        out,
        "move.request".into(),
        &MoveRequest {
            to_team: TeamId::new(ACME),
            repositories: vec![moved.id.clone()],
            history: MoveHistory::FromNow.into(),
            project_names: vec![ProjectName {
                project: ProjectId::new(PROJECT),
                name: "shop notes".into(),
            }],
        },
    );
    push(
        out,
        "move.answer".into(),
        &MoveAnswer {
            server_time: NOW,
            team: TeamId::new(ACME),
            repositories: vec![RepositoryRef {
                team: Some(TeamId::new(ACME)),
                ..moved
            }],
            projects: vec![ProjectRef {
                id: ProjectId::new(PROJECT),
                name: "shop notes".into(),
            }],
        },
    );
    let facts = rules::moves::MoveFacts {
        by_person: true,
        from_own_workspace: true,
        same_team: false,
        to_personal: false,
        to_role: Some(Role::Member),
        to_name: "Acme",
        project_left_behind: None,
        target_has_it: true,
        project_name_taken: None,
        target_bytes: 0,
        moving_bytes: 0,
        target_cloud: rules::people::CloudAccess::Paid,
    };
    let refusal = rules::moves::move_check(&facts).expect_err("the team has it");
    let mut has_it = ErrorBody::from_refusal(&refusal, None);
    has_it.team_copy = Some(Box::new(team_copy()));
    push(out, "error.move_team_has_it".into(), &has_it);
    push(
        out,
        "team_copies".into(),
        &TeamCopiesAnswer {
            server_time: NOW,
            copies: vec![team_copy()],
        },
    );
    push(
        out,
        "join.request".into(),
        &JoinRequest {
            machine: MachineId::new("3ac40000-0000-4000-8000-000000000001"),
            repository: RepositoryId::new(REPO),
            root_key: "github:118842".into(),
            name: "shop".into(),
            items: vec![
                JoinItem {
                    local_id: ItemId::new(ITEM),
                    number: Some(42),
                    title: "Fix the login page".into(),
                    done: false,
                },
                JoinItem {
                    local_id: ItemId::new("17e40000-0000-4000-8000-000000000043"),
                    number: None,
                    title: "Move prices to one service".into(),
                    done: true,
                },
            ],
            history: Some(MoveHistory::All.into()),
            sessions: vec![JoinSession {
                id: SessionId::new(OTHER_SESSION),
                agent: Agent::OpenCode.into(),
                external_id: "ses_opencode_example".into(),
                generation: 1,
                attended: true,
                state: SessionState::Ended.into(),
                started_at: at(-600),
                last_event_at: at(-300),
                last_event_seq: 81,
                ended_at: at(-300),
                title: Some("Move prices to one service".into()),
                plan_path: Some("plans/prices.md".into()),
            }],
        },
    );
    push(
        out,
        "join.answer".into(),
        &JoinAnswer {
            server_time: NOW,
            repository: RepositoryId::new(REPO),
            items: vec![JoinMapping {
                local_id: ItemId::new(ITEM),
                id: ItemId::new(ITEM),
            }],
            skipped: vec![SessionId::new(SESSION)],
        },
    );
    let refused = ErrorBody::from_refusal(&refusal, None).error;
    let results = JoinAllOutcome::ALL
        .iter()
        .enumerate()
        .map(|(i, o)| LocalJoinResult {
            repository: RepositoryId::new(format!("0b8e3c3e-5d1a-4f2e-9b7a-1c2d3e4f5a7{i}")),
            outcome: (*o).into(),
            refused: (*o == JoinAllOutcome::Refused).then(|| refused.clone()),
            team_copy: (*o == JoinAllOutcome::Refused).then(team_copy),
        })
        .collect();
    push(
        out,
        "local.join_all".into(),
        &LocalJoinAllAnswer {
            server_time: NOW,
            results,
        },
    );
    session_links(out);
    let mut asked = local_repositories();
    asked.repositories[0].team_copy = Some(team_copy());
    let mut moving = asked.repositories[0].clone();
    moving.team_copy = None;
    moving.repository = workspace().repositories[0].clone();
    moving.team = Some(TeamId::new(ANA_WORKSPACE));
    moving.moving_to = Some(TeamId::new(ACME));
    asked.repositories.push(moving);
    push(out, "local.repositories_moving".into(), &asked);
    push(
        out,
        "local.settings".into(),
        &MachineSettings {
            version: 3,
            continue_with: rules::settings::ContinueWith::Ask.into(),
            team_features: rules::settings::TeamFeatures::On.into(),
            share_counts: rules::settings::ShareCounts::Off.into(),
            pilot_phase: rules::settings::PilotPhase::None.into(),
            new_repositories: Some(rules::settings::NewRepositories::Cloud.into()),
            link_questions: Some(rules::settings::LinkQuestions::On.into()),
        },
    );
}

const THIRD_SESSION: &str = "5e55a1c0-0000-4000-8000-000000000003";
const EARLIER_SESSION: &str = "5e55a1c0-0000-4000-8000-000000000004";

/// One end of a link on this machine.
fn link_end(session: &str, agent: Agent, title: &str) -> LinkEnd {
    LinkEnd {
        session: SessionId::new(session),
        agent: agent.into(),
        title: Some(title.into()),
        machine: None,
        person: None,
        repository: None,
    }
}

/// The same end as the server names it.
fn team_link_end(end: LinkEnd) -> LinkEnd {
    LinkEnd {
        machine: Some(MachineRef {
            id: MachineId::new("3ac40000-0000-4000-8000-000000000001"),
            name: "Ana's MacBook".into(),
        }),
        person: Some(ana()),
        repository: Some(repository()),
        ..end
    }
}

/// Work that stopped in Claude Code at a usage limit and went on in Codex.
fn current_link() -> SessionLink {
    SessionLink {
        from: link_end(SESSION, Agent::ClaudeCode, "Build the login page"),
        to: link_end(OTHER_SESSION, Agent::Codex, "Go on with the login page"),
        stopped_at: at(-40),
        back_at: None,
        current: true,
        pause_reason: Some(PauseReason::RateLimit.into()),
        limit_resets_at: Some(at(90)),
        actions: action_views(actions::session_link_actions(&reader())),
    }
}

/// The links of a team's board: a current one, and one its reader took back.
fn board_links() -> Vec<TeamLink> {
    let ends = |link: SessionLink| SessionLink {
        from: team_link_end(link.from),
        to: team_link_end(link.to),
        ..link
    };
    let taken_back = SessionLink {
        from: link_end(EARLIER_SESSION, Agent::OpenCode, "Try a login page"),
        stopped_at: at(-600),
        current: false,
        pause_reason: None,
        limit_resets_at: None,
        ..current_link()
    };
    use rules::session_link::LinkState;
    vec![
        TeamLink {
            link: ends(current_link()),
            state: LinkState::Linked.into(),
            to_worked_at: at(-12),
            said_at: at(-10),
        },
        TeamLink {
            link: ends(taken_back),
            state: LinkState::Dismissed.into(),
            to_worked_at: at(-590),
            said_at: at(-500),
        },
    ]
}

/// Links between sessions on one machine: one that is current, one of the past, and what rondun
/// asks about a third session.
fn session_links(out: &mut Vec<Example>) {
    use crate::local::*;
    use rules::session_link::{LinkReason, LinkState};
    let codex = || current_link().to;
    push(
        out,
        "local.session_links".into(),
        &One {
            server_time: NOW,
            view: SessionLinks {
                machine: MachineId::new("3ac00000-0000-4000-8000-000000000001"),
                links: vec![
                    current_link(),
                    SessionLink {
                        from: codex(),
                        to: current_link().from,
                        stopped_at: at(-300),
                        back_at: Some(at(-200)),
                        current: false,
                        pause_reason: None,
                        limit_resets_at: None,
                        ..current_link()
                    },
                ],
                suggestions: vec![LinkSuggestion {
                    from: SessionId::new(THIRD_SESSION),
                    stopped_at: at(-30),
                    to: codex(),
                    reason: LinkReason::SamePlan.into(),
                    at: at(-12),
                }],
            },
        },
    );
    let plan = |file: &str, path: &str, title: &str| LinkPlan {
        project: ProjectId::new(PROJECT),
        file: ProjectFileId::new(file),
        path: path.into(),
        title: title.into(),
    };
    push(
        out,
        "local.link_choices".into(),
        &One {
            server_time: NOW,
            view: LinkChoices {
                session: SessionId::new(THIRD_SESSION),
                went_on: vec![
                    LinkChoice {
                        other: codex(),
                        stopped_at: at(-30),
                        back_at: None,
                        word: SessionWord::Working.into(),
                        worked_at: at(-2),
                        folder: Some("/Users/ana/code/app".into()),
                        reason: Some(LinkReason::SamePlan.into()),
                        in_team: true,
                        plans: Vec::new(),
                    },
                    LinkChoice {
                        other: team_link_end(codex()),
                        stopped_at: at(-400),
                        back_at: Some(at(-200)),
                        word: SessionWord::Working.into(),
                        worked_at: at(-2),
                        folder: None,
                        reason: None,
                        in_team: true,
                        plans: Vec::new(),
                    },
                ],
                came_from: vec![LinkChoice {
                    other: link_end(EARLIER_SESSION, Agent::OpenCode, "Try a login page"),
                    stopped_at: at(-600),
                    back_at: None,
                    word: SessionWord::Ended.into(),
                    worked_at: at(-600),
                    folder: None,
                    reason: None,
                    in_team: false,
                    plans: vec![plan(
                        "f11e0000-0000-4000-8000-000000000009",
                        "sessions/login.md",
                        "Try a login page",
                    )],
                }],
                plans: vec![
                    plan(
                        "f11e0000-0000-4000-8000-000000000007",
                        "personal/plans/login.md",
                        "The login page",
                    ),
                    plan(
                        "f11e0000-0000-4000-8000-000000000008",
                        "personal/plans/sign-out.md",
                        "Signing out",
                    ),
                ],
            },
        },
    );
    let decision = LinkDecision {
        from: SessionId::new(THIRD_SESSION),
        to: SessionId::new(OTHER_SESSION),
        stopped_at: at(-30),
        back_at: None,
        decision: crate::Word(LinkState::Linked),
        plan: None,
    };
    push(out, "local.link_decision".into(), &decision);
    push(
        out,
        "local.link_decision_earlier".into(),
        &LinkDecision {
            stopped_at: at(-400),
            back_at: Some(at(-200)),
            plan: Some(ProjectFileId::new("f11e0000-0000-4000-8000-000000000008")),
            ..decision
        },
    );
    push(
        out,
        "session_link.put".into(),
        &SessionLinkPut {
            stopped_at: at(-40),
            to_worked_at: at(-12),
            back_at: None,
            plan: Some(ProjectFileId::new("f11e0000-0000-4000-8000-000000000007")),
            state: crate::Word(LinkState::Linked),
            said_at: Some(at(-10)),
        },
    );
    push(
        out,
        "session_link.answer".into(),
        &SessionLinkAnswer {
            server_time: NOW,
            state: LinkState::Linked.into(),
        },
    );
}

/// The reader in the browser, where people and settings are managed. `Owner`, like
/// [`reader`].
fn browser_reader() -> Actor {
    Actor {
        surface: Surface::Browser,
        ..reader()
    }
}

fn settings() -> SettingsView {
    use rules::repository::{Overlap, Settings};
    let defaults = Settings::default();
    SettingsView {
        repository: repository(),
        overlap: Overlap::Warn.into(),
        checkpoints: defaults.checkpoints.into(),
        lease_ms: defaults.lease.0,
        idle_lease_ms: defaults.idle_lease.0,
        checkpoint_keep_ms: defaults.keep.0,
        version: 4,
        changed_by: Some(bob()),
        changed_at: Some(at(-100)),
        admins: vec![ana(), bob()],
        actions: action_views(actions::settings_actions(&browser_reader())),
    }
}

fn members() -> MembersAnswer {
    use rules::people::MembershipFacts;
    let member = |person: PersonRef, role: Role, is_self: bool| MemberView {
        email_display: None,
        person,
        role: role.into(),
        actions: action_views(actions::member_actions(
            MembershipFacts {
                actor_role: Some(Role::Owner),
                actor_is_target: is_self,
                target_role: role,
                owners: 1,
            },
            Surface::Browser,
        )),
    };
    let mut open = invitation(InvitationStatus::Open);
    open.actions = action_views(actions::invitation_actions(
        &link_invitation_facts(InvitationStatus::Open),
        &browser_reader(),
    ));
    let mut laptop = machine(MachineState::Active);
    laptop.actions = action_views(actions::machine_actions(
        MachineState::Active,
        true,
        &browser_reader(),
    ));
    let mut by_email = email_invitation(30, 1, MailState::Sent);
    by_email.actions = action_views(actions::invitation_actions(
        &actions::InvitationFacts {
            is_email: true,
            sent_count: 1,
            last_sent_at: Some(at(-30).into()),
            ..link_invitation_facts(InvitationStatus::Open)
        },
        &browser_reader(),
    ));
    MembersAnswer {
        server_time: NOW,
        members: vec![
            member(ana(), Role::Owner, true),
            member(bob(), Role::Member, false),
        ],
        machines: vec![laptop],
        invitations: vec![open, by_email],
        actions: action_views(actions::team_actions(&browser_reader(), team_facts())),
    }
}

fn me() -> MeAnswer {
    MeAnswer {
        server_time: NOW,
        person: ana(),
        teams: vec![team(), workspace()],
        cloud: Some(cloud(rules::people::CloudAccess::Trial)),
    }
}

fn notes() -> NotesAnswer {
    let mut suggested = note(NoteWord::Suggested);
    suggested.actions = action_views(actions::note_actions(
        NoteState::Suggested,
        &browser_reader(),
    ));
    let mut accepted = note(NoteWord::Accepted);
    accepted.id = NoteId::new("7e7e0000-0000-4000-8000-000000000002");
    accepted.body = "The staging database is reset every night.".into();
    accepted.path = None;
    accepted.actions = action_views(actions::note_actions(
        NoteState::Accepted,
        &browser_reader(),
    ));
    NotesAnswer {
        server_time: NOW,
        repository: repository(),
        notes: vec![suggested, accepted],
        counts: NoteCounts {
            suggested: 1,
            accepted: 1,
        },
        warning: rules::note::briefing_warning(1),
    }
}

/// A pull request's check with each verdict, as the person whose claim it changes sees it in the
/// browser.
fn gate_check(verdict: GateVerdict) -> GateCheckView {
    let browser = Actor {
        surface: Surface::Browser,
        ..reader()
    };
    let held = verdict != GateVerdict::Pass;
    let overridden = verdict == GateVerdict::Overridden;
    GateCheckView {
        repository: RepositoryId::new(REPO),
        number: 57,
        head_sha: "9fceb02d0ae598e95dc970b74767f19372d61af8".into(),
        verdict: Some(verdict.into()),
        session: Some(SessionId::new(OTHER_SESSION)),
        session_state: Some(
            if verdict == GateVerdict::Refuse {
                SessionState::TakenOver
            } else {
                SessionState::Working
            }
            .into(),
        ),
        held: if held {
            vec![GateHeldView {
                claim: ClaimId::new(CLAIM),
                item: ItemId::new(ITEM),
                item_name: "#42".into(),
                paths: vec!["src/retry.ts".into()],
                holder: Some(ana()),
            }]
        } else {
            vec![]
        },
        overridden_by: overridden.then(ana),
        overridden_at: overridden.then(|| at(-2)),
        checked_at: Some(at(-1)),
        actions: action_views(actions::gate_actions(Some(verdict), &browser)),
    }
}

fn installations() -> InstallationsAnswer {
    let browser = Actor {
        surface: Surface::Browser,
        ..reader()
    };
    InstallationsAnswer {
        server_time: NOW,
        installations: vec![InstallationView {
            id: 41,
            account: "octo".into(),
            state: InstallationState::Active.into(),
            team: None,
            repositories: vec!["octo/shop".into()],
            actions: action_views(actions::installation_actions(
                InstallationState::Active,
                rules::github::Tied::No,
                true,
                true,
                &browser,
            )),
        }],
        install_url: Some("https://github.com/apps/rondun/installations/new".into()),
    }
}

fn gate_setup() -> GateSetupView {
    GateSetupView {
        setup: GateSetup::Required.into(),
        github_repository: Some("octo/shop".into()),
        default_branch: Some("main".into()),
        check_name: rules::github::CHECK_NAME.into(),
        app_id: Some("123456".into()),
        rulesets: vec![7],
        overlap: rules::repository::Overlap::Warn.into(),
    }
}

fn one<T>(view: T) -> One<T> {
    One {
        server_time: NOW,
        view,
    }
}

fn version_view() -> VersionView {
    VersionView {
        server_version: Version::new(0, 3, 0),
        minimum_client_version: Version::new(0, 2, 0),
    }
}

fn error(code: rules::Code) -> ErrorBody {
    let current = match code {
        rules::Code::ItemTaken => Some(Current::Item(item(ItemStatus::InProgress))),
        rules::Code::SessionOver => Some(Current::Session(session(SessionWord::TakenOver))),
        rules::Code::TakeoverGone | rules::Code::TakeoverOpen => {
            Some(Current::Takeover(takeover(TakeoverStatus::Accepted)))
        }
        rules::Code::AlreadyAnswered => Some(Current::Message(message(MessageWord::Answered))),
        rules::Code::PathHeld => Some(Current::Claim(claim(ClaimStatus::Live))),
        rules::Code::Stale => Some(Current::Settings(settings())),
        rules::Code::UpdateRequired => Some(Current::Version(version_view())),
        rules::Code::NameTaken => Some(Current::Project(project_view(
            rules::project::ProjectState::Active,
        ))),
        _ => None,
    };
    if code == rules::Code::RateLimited {
        // Five codes for one address this hour, asked for again 25 minutes into the hour.
        let (r, wait) = rules::limit::refusal(
            rules::limit::RateKind::CodesPerAddressHour,
            rules::Millis::from(NOW) + rules::Millis::minutes(25),
        );
        return ErrorBody::from_refusal(&r, None).with_retry_after(wait);
    }
    let refusal = match code {
        rules::Code::ItemTaken => rules::Refusal::with_message(
            code,
            "#42 is held by Ana's agent (claude-code), 11 minutes left",
        ),
        _ => rules::Refusal::new(code),
    };
    ErrorBody::from_refusal(&refusal, current)
}

// ---- Project files ----

const PROJECT: &str = "9a0e0000-0000-4000-8000-000000000001";
const BRAND: &str = "9a0e0000-0000-4000-8000-000000000002";
const FILE: &str = "f11e0000-0000-4000-8000-000000000001";
const COPY: &str = "f11e0000-0000-4000-8000-000000000002";
const TEAM: &str = "7ea30000-0000-4000-8000-000000000001";

fn file_reader() -> rules::project_file::Reader {
    rules::project_file::Reader::from_actor(&browser_reader(), false)
}

fn project_ref() -> ProjectRef {
    ProjectRef {
        id: ProjectId::new(PROJECT),
        name: "shop".into(),
    }
}

fn project_view(state: rules::project::ProjectState) -> ProjectView {
    ProjectView {
        id: ProjectId::new(PROJECT),
        team: TeamId::new(TEAM),
        name: "shop".into(),
        state: state.into(),
        repositories: vec![repository()],
        seq: 42,
        live_files: 12,
        stored_bytes: 81_920,
        max_files: rules::project_file::MAX_FILES as i64,
        max_bytes: rules::project_file::MAX_PROJECT_BYTES,
        open_conflicts: 1,
        created_at: at(-60 * 24 * 7),
        actions: action_views(rules::project::project_actions(state, &browser_reader())),
        bucket: Some(crate::project_media::BucketUse {
            bytes: PICTURE_SIZE,
            team_bytes: 157_286_400,
            team_max_bytes: rules::project_upload::MAX_TEAM_BUCKET_BYTES,
        }),
    }
}

fn author() -> FileAuthor {
    FileAuthor {
        user: Some(ana()),
        machine: Some("Ana's MacBook".into()),
        cloud: false,
        surface: Surface::Agent.into(),
        session: Some(SessionId::new(SESSION)),
    }
}

/// A project file showing `status`, read by an admin in the browser.
pub fn project_file(status: rules::project_file::FileStatus) -> ProjectFileView {
    use rules::project_file::{FileStatus, VersionKind, Visibility, file_actions};
    let deleted = status != FileStatus::Live;
    ProjectFileView {
        id: ProjectFileId::new(FILE),
        project: ProjectId::new(PROJECT),
        path: "notes/rollout.md".into(),
        visibility: Visibility::Team.into(),
        status: status.into(),
        version: 8,
        kind: if deleted {
            VersionKind::Delete
        } else {
            VersionKind::Write
        }
        .into(),
        seq: 41,
        size: (!deleted).then_some(2_311),
        sha256: (!deleted)
            .then(|| "9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08".into()),
        executable: false,
        changed_at: at(-5),
        changed_by: author(),
        conflict_of: None,
        open_conflicts: i64::from(status == FileStatus::Live),
        restorable_until: (status == FileStatus::Deleted)
            .then(|| rules::project_file::restorable_until(at(-5).into()).into()),
        actions: action_views(file_actions(
            status,
            false,
            true,
            Visibility::Team,
            false,
            &file_reader(),
        )),
        stored: (!deleted).then(text_stored),
    }
}

/// A text file's bytes, kept in the database.
fn text_stored() -> crate::project_media::StoredView {
    use rules::project_media::{FileKind, TEXT_MEDIA_TYPE, first_preview_state};
    crate::project_media::StoredView {
        place: rules::project_file::Place::Database.into(),
        kind: Some(FileKind::Text.into()),
        media_type: Some(TEXT_MEDIA_TYPE.into()),
        facts: None,
        preview: Some(first_preview_state(FileKind::Text, TEXT_MEDIA_TYPE).into()),
    }
}

fn conflict_copy() -> ProjectFileView {
    use rules::project_file::{FileStatus, Visibility, file_actions};
    let mut v = project_file(FileStatus::Live);
    v.id = ProjectFileId::new(COPY);
    v.path = rules::project_file::conflict_path(
        "notes/rollout.md",
        "Ana's MacBook",
        at(-1).into(),
        |_| false,
    );
    v.version = 1;
    v.seq = 42;
    v.open_conflicts = 0;
    v.changed_at = at(-1);
    v.conflict_of = Some(ConflictOf {
        file: ProjectFileId::new(FILE),
        path: "notes/rollout.md".into(),
        base_version: 6,
    });
    v.actions = action_views(file_actions(
        FileStatus::Live,
        true,
        false,
        Visibility::Team,
        false,
        &file_reader(),
    ));
    v
}

fn file_version(n: i64, status: rules::project_file::VersionStatus) -> ProjectFileVersionView {
    use rules::project_file::{FileStatus, VersionKind, Visibility, version_actions};
    ProjectFileVersionView {
        write: FileWriteId::new(format!("e1e00000-0000-4000-8000-{n:012}")),
        version: n,
        kind: VersionKind::Write.into(),
        status: status.into(),
        base_version: n - 1,
        size: Some(2_000 + n),
        sha256: Some(format!("{n:064x}")),
        executable: false,
        at: at(-60 * n),
        by: author(),
        actions: action_views(version_actions(
            status,
            VersionKind::Write,
            n == 8,
            FileStatus::Live,
            Visibility::Team,
            false,
            &file_reader(),
        )),
        stored: Some(text_stored()),
    }
}

/// A shortcut showing `status`.
pub fn shortcut(status: rules::project::ShortcutStatus) -> ShortcutView {
    ShortcutView {
        id: ShortcutId::new("5c0e0000-0000-4000-8000-000000000001"),
        repository: RepositoryId::new(REPO),
        source: ProjectRef {
            id: ProjectId::new(BRAND),
            name: "brand".into(),
        },
        prefix: "design/".into(),
        status: status.into(),
        created_by: Some(bob()),
        created_at: at(-60 * 24),
        actions: action_views(rules::project::shortcut_actions(
            status,
            false,
            &browser_reader(),
        )),
    }
}

fn local_project(folder: rules::project::FolderState) -> LocalProjectView {
    use rules::project::{FolderState, Follow, local_project_actions};
    LocalProjectView {
        project: project_ref(),
        home: Home::Team.into(),
        team: Some(TeamId::new(TEAM)),
        team_name: Some("Acme".into()),
        follow: Follow::On.into(),
        folder: "/Users/ana/rondun/projects/shop".into(),
        folder_state: folder.into(),
        missing: (folder == FolderState::ManyMissing).then(|| MissingFiles {
            count: 14,
            paths: vec!["notes/rollout.md".into(), "scripts/deploy.sh".into()],
        }),
        repositories: vec![repository()],
        repository_details: Vec::new(),
        shortcuts: vec![shortcut(rules::project::ShortcutStatus::Active)],
        counts: FileCounts {
            files: 12,
            pending: 1,
            held_back: 1,
            conflicts: 1,
            refused: 0,
            incoming: 1,
            not_here: 1,
        },
        last_sync_at: Some(at(-1)),
        stopped: None,
        sending: Some(rules::project::Sending::ByItself.into()),
        share_to: None,
        repository_now_in: None,
        share_refused: None,
        actions: action_views(local_project_actions(
            Follow::On,
            Home::Team,
            folder,
            &reader(),
        )),
    }
}

fn local_file(word: rules::project_file::FileWord) -> LocalFileView {
    use rules::project_file::{FileWord, HeldBack, Visibility};
    let plan = word == FileWord::Synced;
    LocalFileView {
        id: ProjectFileId::new(FILE),
        path: if plan {
            rules::project_file::plan_path("2026-12-13", "#42 Add CSV export")
        } else {
            "notes/rollout.md".into()
        },
        visibility: if plan {
            Visibility::Personal
        } else {
            Visibility::Team
        }
        .into(),
        word: word.into(),
        held: (word == FileWord::HeldBack).then(|| HeldBack::Secret.into()),
        secret: (word == FileWord::HeldBack).then(|| "an AWS access key".into()),
        refused: (word == FileWord::Refused).then(|| crate::error::ErrorDetail {
            code: rules::Code::QuotaFull.into(),
            message: rules::ClosedList::label(rules::Code::QuotaFull).into(),
        }),
        size: Some(2_311),
        changed_at: at(-3),
        conflict_of: None,
        seen: Some("9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08".into()),
        plan_of: plan.then(|| SessionId::new(SESSION)),
        copy: None,
        stored: Some(Box::new(crate::project_media::LocalStoredView {
            place: rules::project_file::Place::Database.into(),
            kind: Some(rules::project_media::FileKind::Text.into()),
            media_type: Some(rules::project_media::TEXT_MEDIA_TYPE.into()),
            facts: None,
            preview: Some(rules::project_media::PreviewState::None.into()),
            preview_path: None,
            presence: None,
            actions: Vec::new(),
            transfer: None,
            fetch_failed: None,
        })),
    }
}

/// The conflict copy this machine made of `notes/rollout.md`, with the answers it offers.
fn local_copy() -> LocalFileView {
    use rules::project_file::{CopyFacts, FileSync, FileWord, copy_answers};
    let mut f = local_file(FileWord::Synced);
    f.id = ProjectFileId::new(COPY);
    f.path = rules::project_file::conflict_path(
        "notes/rollout.md",
        "Ana's MacBook",
        at(-1).into(),
        |_| false,
    );
    f.visibility = rules::project_file::Visibility::Team.into();
    f.plan_of = None;
    f.conflict_of = Some("notes/rollout.md".into());
    f.copy = Some(LocalCopyView {
        original: ProjectFileId::new(FILE),
        made_here: true,
        answers: copy_answers(&CopyFacts {
            home: Home::Team,
            copy: FileSync::Synced,
            file: Some((FileSync::Synced, false)),
        })
        .into_iter()
        .map(Into::into)
        .collect(),
    });
    f
}

/// The plans of the shop with their order: one that a session works on, one that waits for it,
/// one that waits for its person, a plan and its part, one marked done, and one that a session
/// saves by itself. Then one change of each kind, and an answer.
fn plan_order_examples(out: &mut Vec<Example>) {
    use crate::Word;
    use crate::local::*;
    use rules::plan_order::PlanChange;
    let id = |n: u8| ProjectFileId::new(format!("f11e0000-0000-4000-8000-0000000000{n:02}"));
    let order = |lines: &[&str]| LocalPlanOrder {
        lines: lines.iter().map(|l| (*l).to_owned()).collect(),
        folder: "shop".into(),
        saved_by_session: false,
    };
    let plan = |n: u8, path: &str, title: &str, steps: (u32, u32, u32), lines: &[&str]| {
        let (done, in_progress, pending) = steps;
        LocalPlanView {
            project: project_ref(),
            file: id(n),
            path: path.into(),
            title: title.into(),
            visibility: rules::project_file::visibility(path).into(),
            approved: None,
            summary: PlanSummary {
                done,
                in_progress,
                pending,
                dropped: 0,
                current_step: None,
            },
            session: None,
            agents: Vec::new(),
            turns: Vec::new(),
            order: Some(order(lines)),
            changed_at: at(-10 * i64::from(n)),
        }
    };
    let mut worked_on = plan(11, "plans/order-online.md", "Order online", (2, 1, 3), &[]);
    worked_on.summary.current_step = Some("Keep the basket when the page closes".into());
    worked_on.session = Some(SessionId::new(SESSION));
    worked_on.agents = vec![Agent::ClaudeCode.into()];
    let mut saved = plan(
        17,
        "personal/plans/2026-12-13-opening-hours-on-holidays.md",
        "Opening hours on holidays",
        (0, 0, 3),
        &[],
    );
    saved.session = Some(SessionId::new(OTHER_SESSION));
    saved.agents = vec![Agent::Codex.into()];
    saved.order = Some(LocalPlanOrder {
        saved_by_session: true,
        ..order(&[])
    });
    push(
        out,
        "local.plans".into(),
        &LocalPlans {
            server_time: NOW,
            plans: vec![
                worked_on,
                plan(
                    12,
                    "plans/mail-when-ready.md",
                    "Send a mail when the order is ready",
                    (0, 0, 4),
                    &["Waits for: plans/order-online.md"],
                ),
                plan(
                    13,
                    "personal/plans/pay-with-a-card.md",
                    "Pay with a card",
                    (0, 0, 2),
                    &["Waits for: the owner: buy the card reader"],
                ),
                plan(
                    14,
                    "plans/spring-launch.md",
                    "Spring launch",
                    (0, 0, 0),
                    &[],
                ),
                plan(
                    15,
                    "plans/spring-launch-mail.md",
                    "Spring launch: the mail to customers",
                    (0, 0, 2),
                    &["Part of: plans/spring-launch.md", "Waits for: nothing"],
                ),
                plan(
                    16,
                    "plans/brand-words.md",
                    "Words we use in the shop",
                    (0, 0, 0),
                    &["Done: 2026-12-12"],
                ),
                saved,
            ],
        },
    );
    let none = |change| LocalPlanOrderChange {
        change: Word(change),
        plan: None,
        written: None,
        who: None,
        what: None,
        day: None,
    };
    for change in PlanChange::ALL {
        let body = match change {
            PlanChange::WaitFor | PlanChange::NoWait => LocalPlanOrderChange {
                plan: Some(id(11)),
                ..none(*change)
            },
            PlanChange::PartOf => LocalPlanOrderChange {
                plan: Some(id(14)),
                ..none(*change)
            },
            PlanChange::DidIt => LocalPlanOrderChange {
                written: Some("the owner: buy the card reader".into()),
                ..none(*change)
            },
            PlanChange::Done => LocalPlanOrderChange {
                day: Some("2026-12-13".into()),
                ..none(*change)
            },
            PlanChange::NotPartOf | PlanChange::NotDone => none(*change),
        };
        push(out, format!("local.plan_order_change.{change}"), &body);
    }
    push(
        out,
        "local.plan_order_change.wait_for_person".into(),
        &LocalPlanOrderChange {
            who: Some("@Luis".into()),
            what: Some("order two scanners".into()),
            ..none(PlanChange::WaitFor)
        },
    );
    push(
        out,
        "local.plan_order_changed".into(),
        &LocalPlanOrderAnswer {
            server_time: NOW,
            order: order(&[
                "Waits for: plans/order-online.md",
                "Waits for: @Luis: order two scanners",
            ]),
            changed: true,
            undo: Some(LocalFileRestore {
                n: 3,
                seen: Some(
                    "9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08".into(),
                ),
            }),
        },
    );
}

fn file_entry() -> FileEntry {
    use rules::project_file::{FileWord, Visibility};
    FileEntry {
        project: "shop".into(),
        path: "notes/rollout.md".into(),
        visibility: Visibility::Team.into(),
        size: 2_311,
        changed_at: at(-3),
        word: FileWord::Synced.into(),
        held: None,
        read_only: false,
        conflict_of: None,
        seen: "9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08".into(),
        stored: Some(crate::project_media::EntryStored {
            kind: Some(rules::project_media::FileKind::Text.into()),
            media_type: Some(rules::project_media::TEXT_MEDIA_TYPE.into()),
            facts: None,
            presence: None,
            preview_path: None,
            fetch_failed: None,
        }),
        plan: None,
    }
}

fn plan_entry() -> FileEntry {
    FileEntry {
        path: "plans/card-reader.md".into(),
        plan: Some(EntryPlan {
            title: "Card reader".into(),
            state: "Waits for “plans/order-online.md”, 2 of 6 done".into(),
        }),
        ..file_entry()
    }
}

fn project_examples(out: &mut Vec<Example>) {
    use rules::project::{FolderState, ProjectState, ShortcutStatus};
    use rules::project_file::{FileStatus, FileWord, VersionKind, VersionSource, VersionStatus};
    for s in ProjectState::ALL {
        push(out, format!("project.{s}"), &one(project_view(*s)));
    }
    push(
        out,
        "projects".into(),
        &one(Projects {
            projects: vec![project_view(ProjectState::Active)],
            team: Some(crate::project_media::TeamFilesUse {
                stored_bytes: 81_920,
                max_stored_bytes: rules::project_file::MAX_TEAM_BYTES,
                bucket_bytes: 157_286_400,
                max_bucket_bytes: rules::project_upload::MAX_TEAM_BUCKET_BYTES,
            }),
        }),
    );
    push(
        out,
        "repository_project".into(),
        &one(RepositoryProject {
            project: project_view(ProjectState::Active),
            shortcuts: vec![shortcut(ShortcutStatus::Active)],
            attached_now: false,
        }),
    );
    for s in ShortcutStatus::ALL {
        push(out, format!("shortcut.{s}"), &one(shortcut(*s)));
    }
    push(
        out,
        "cloud_key_scope".into(),
        &one(CloudKeyScope {
            team: TeamId::new(TEAM),
            repository: RepositoryId::new(REPO),
            repository_name: "shop".into(),
            person: ana(),
            project: Some(project_ref()),
            shortcuts: vec![shortcut(ShortcutStatus::Active)],
        }),
    );
    for s in FileStatus::ALL {
        push(out, format!("project_file.{s}"), &one(project_file(*s)));
    }
    push(
        out,
        "project_file.conflict_copy".into(),
        &one(conflict_copy()),
    );
    push(
        out,
        "project_files_deleted".into(),
        &one(ProjectFilesDeleted {
            results: vec![
                ProjectFileDeleteResult {
                    id: ProjectFileId::new(FILE),
                    file: Some(project_file(FileStatus::Deleted)),
                    error: None,
                },
                ProjectFileDeleteResult {
                    id: ProjectFileId::new(COPY),
                    file: None,
                    // Changed since the person saw it: the file now, as `delete` answers.
                    error: Some(ErrorBody::from_refusal(
                        &rules::Refusal::new(rules::Code::Stale),
                        Some(Current::ProjectFile(Box::new(ProjectFileNow {
                            file: project_file(FileStatus::Live),
                            conflict_copy: None,
                        }))),
                    )),
                },
            ],
        }),
    );
    push(
        out,
        "project_file_purged".into(),
        &one(ProjectFilePurged {
            file: project_file(FileStatus::Gone),
            freed_bytes: 18_488,
        }),
    );
    push(
        out,
        "project_emptied".into(),
        &one(ProjectEmptied {
            project: project_view(ProjectState::Active),
            files: 3,
            freed_bytes: 52_430,
        }),
    );
    push(
        out,
        "project_changes".into(),
        &one(ProjectChanges {
            project: project_ref(),
            files: vec![project_file(FileStatus::Live), conflict_copy()],
            next_after: 42,
            more: false,
            reset: false,
        }),
    );
    push(
        out,
        "project_files".into(),
        &one(ProjectFiles {
            project: project_view(ProjectState::Active),
            files: vec![project_file(FileStatus::Live), conflict_copy()],
            more: false,
        }),
    );
    push(
        out,
        "project_file_content".into(),
        &one(ProjectFileContent {
            file: project_file(FileStatus::Live),
            version: file_version(8, VersionStatus::Stored),
            content: "IyBSb2xsb3V0Cg==".into(),
        }),
    );
    push(
        out,
        "project_file_versions".into(),
        &one(ProjectFileVersions {
            file: project_file(FileStatus::Live),
            versions: VersionStatus::ALL
                .iter()
                .zip([8, 7, 6])
                .map(|(s, n)| file_version(n, *s))
                .collect(),
        }),
    );
    push(
        out,
        "project_file_written".into(),
        &one(ProjectFileWritten {
            file: project_file(FileStatus::Live),
            created: false,
            restored: false,
            unchanged: false,
        }),
    );
    let copy = conflict_copy();
    let stale = ErrorBody::from_refusal(
        &rules::Refusal::with_message(
            rules::Code::Stale,
            rules::project_file::stale_message(&copy.path),
        ),
        Some(Current::ProjectFile(Box::new(ProjectFileNow {
            file: project_file(FileStatus::Live),
            conflict_copy: Some(copy),
        }))),
    );
    push(out, "error.stale_project_file".into(), &stale);
    for s in FolderState::ALL {
        push(out, format!("local.project.{s}"), &one(local_project(*s)));
    }
    {
        // Only on this machine, and its repository is in a team now: the app offers to share.
        let mut offer = local_project(rules::project::FolderState::Ok);
        offer.home = Home::Machine.into();
        offer.team = None;
        offer.actions = action_views(rules::project::local_project_actions(
            rules::project::Follow::On,
            Home::Machine,
            rules::project::FolderState::Ok,
            &reader(),
        ));
        offer.sending = None;
        offer.share_to = Some(crate::project::TeamRef {
            id: TeamId::new(TEAM),
            name: "Acme".into(),
        });
        push(out, "local.project.share_offer".into(), &one(offer));
    }
    push(
        out,
        "local.projects".into(),
        &one(LocalProjects {
            projects: vec![local_project(FolderState::Ok)],
        }),
    );
    push(
        out,
        "local.project_files".into(),
        &one(LocalProjectFiles {
            project: project_ref(),
            files: FileWord::ALL
                .iter()
                .map(|w| local_file(*w))
                .chain([local_copy()])
                .collect(),
            more: false,
        }),
    );
    push(
        out,
        "local.files_deleted".into(),
        &one(LocalFilesDeleted {
            results: vec![
                LocalFileDeleteResult {
                    id: ProjectFileId::new(FILE),
                    file: Some(local_file(FileWord::Pending)),
                    error: None,
                },
                LocalFileDeleteResult {
                    id: ProjectFileId::new(COPY),
                    file: None,
                    // Edited on disk since the person saw it: it stays.
                    error: Some(ErrorBody::from_refusal(
                        &rules::Refusal::with_message(
                            rules::Code::Stale,
                            "This file changed since you saw it. It was not deleted.",
                        ),
                        None,
                    )),
                },
            ],
        }),
    );
    push(
        out,
        "local.file_versions".into(),
        &one(LocalFileVersions {
            file: local_file(FileWord::Synced),
            versions: VersionSource::ALL
                .iter()
                .zip(1..)
                .map(|(m, n)| LocalFileVersion {
                    n,
                    kind: VersionKind::Write.into(),
                    at: at(-10 * n),
                    made_by: (*m).into(),
                    size: Some(100 * n),
                    server_version: (*m == VersionSource::Team).then_some(n),
                    kept: true,
                })
                .collect(),
        }),
    );
    push(
        out,
        "files_list".into(),
        &FilesList {
            project: project_ref(),
            folder: Some("/Users/ana/rondun/projects/shop/".into()),
            files: vec![file_entry(), plan_entry()],
            read_only: vec![ReadOnlyPlace {
                project: "brand".into(),
                prefix: "design/".into(),
            }],
            more: false,
        },
    );
    push(
        out,
        "file_read".into(),
        &FileRead {
            file: file_entry(),
            text: "# Rollout\n".into(),
            not_text: None,
        },
    );
    push(
        out,
        "file_written".into(),
        &FileWritten {
            file: file_entry(),
            created: true,
        },
    );
    push(
        out,
        "file_history".into(),
        &FileHistory {
            file: file_entry(),
            versions: vec![FileHistoryEntry {
                version: 2,
                kind: VersionKind::Write.into(),
                at: at(-3),
                made_by: VersionSource::Tool.into(),
                size: Some(2_311),
                seen: Some(
                    "9f86d081884c7d659a2feaa0c55ad015a3bf4f1b2b0b822cd15d6c15b0f00a08".into(),
                ),
            }],
            text: None,
        },
    );
    push(
        out,
        "files_search".into(),
        &FilesSearch {
            matches: vec![FileMatch {
                project: "shop".into(),
                path: "notes/rollout.md".into(),
                line: 3,
                text: "Export the orders to CSV before the rollout.".into(),
                read_only: false,
            }],
            more: false,
        },
    );
}

// ---- Big files, kinds and previews ----

const PICTURE: &str = "f11e0000-0000-4000-8000-000000000003";
const PICTURE_WRITE: &str = "e1e00000-0000-4000-8000-000000000103";
const PICTURE_SHA: &str = "3a7bd3e2360a3d29eea436fcfb7e44c735d117c42d1c1835420b6b9942dd4f1b";
/// 38 MiB: in the bucket, sent in one request.
const PICTURE_SIZE: i64 = 39_845_888;
const PICTURE_PATH: &str = "design/hero.png";
const PICTURE_TYPE: &str = "image/png";
const LARGE_PREVIEW_BYTES: i64 = 412_004;
const SMALL_PREVIEW_BYTES: i64 = 18_220;

fn picture_facts() -> crate::project_media::FileFacts {
    crate::project_media::FileFacts {
        width: Some(6_000),
        height: Some(4_000),
        duration_ms: None,
        pages: None,
    }
}

fn picture_stored(preview: rules::project_media::PreviewState) -> crate::project_media::StoredView {
    crate::project_media::StoredView {
        place: rules::project_file::place_for(PICTURE_SIZE as u64).into(),
        kind: Some(rules::project_media::FileKind::Picture.into()),
        media_type: Some(PICTURE_TYPE.into()),
        facts: Some(picture_facts()),
        preview: Some(preview.into()),
    }
}

/// A 38 MiB picture in the bucket, with its previews ready.
fn picture_file() -> ProjectFileView {
    let mut v = project_file(rules::project_file::FileStatus::Live);
    v.id = ProjectFileId::new(PICTURE);
    v.path = PICTURE_PATH.into();
    v.version = 3;
    v.size = Some(PICTURE_SIZE);
    v.sha256 = Some(PICTURE_SHA.into());
    v.open_conflicts = 0;
    v.stored = Some(picture_stored(rules::project_media::PreviewState::Ready));
    v
}

fn picture_version(preview: rules::project_media::PreviewState) -> ProjectFileVersionView {
    let mut v = file_version(3, rules::project_file::VersionStatus::Stored);
    v.write = FileWriteId::new(PICTURE_WRITE);
    v.size = Some(PICTURE_SIZE);
    v.sha256 = Some(PICTURE_SHA.into());
    v.stored = Some(picture_stored(preview));
    v
}

/// A link of the example bucket. The real host and signature are the server's.
fn bucket_url(object: &str, query: &str) -> String {
    format!("https://files.example.com/{object}?{query}X-Amz-Expires=900&X-Amz-Signature=example")
}

fn upload(
    status: rules::project_upload::UploadStatus,
    size: i64,
) -> crate::project_media::FileUploadView {
    use rules::project_upload::{PIECE_BYTES, Sending, UploadStatus, abandon_at, sending};
    let pieces = match sending(size as u64).expect("a size an upload takes") {
        Sending::OneRequest => 0,
        Sending::Pieces { count } => i64::from(count),
    };
    let begun_at = if status == UploadStatus::Expired {
        at(-60 * 25)
    } else {
        at(-3)
    };
    crate::project_media::FileUploadView {
        write: FileWriteId::new(PICTURE_WRITE),
        file: ProjectFileId::new(PICTURE),
        path: PICTURE_PATH.into(),
        base_version: 2,
        size,
        sha256: PICTURE_SHA.into(),
        executable: false,
        status: status.into(),
        pieces,
        piece_bytes: if pieces == 0 {
            size
        } else {
            PIECE_BYTES as i64
        },
        begun_at,
        abandon_at: abandon_at(begun_at.into()).into(),
        received: Vec::new(),
    }
}

/// The links of a begun upload: one per piece, or one for the whole file.
fn piece_links(u: &crate::project_media::FileUploadView) -> Vec<crate::project_media::PieceLink> {
    use crate::project_media::{LinkHeader, PieceLink};
    let object = rules::project_upload::object_name(PROJECT, PICTURE, PICTURE_WRITE);
    if u.pieces == 0 {
        return vec![PieceLink {
            number: 1,
            start: 0,
            end: u.size,
            url: bucket_url(&object, ""),
            headers: vec![LinkHeader {
                name: "Content-Length".into(),
                value: u.size.to_string(),
            }],
        }];
    }
    (1..=u.pieces as u32)
        .map(|n| {
            let range = rules::project_upload::piece_range(u.size as u64, n).expect("a piece");
            PieceLink {
                number: i64::from(n),
                start: range.start as i64,
                end: range.end as i64,
                url: bucket_url(&object, &format!("partNumber={n}&uploadId=example&")),
                headers: Vec::new(),
            }
        })
        .collect()
}

fn picture_entry(presence: rules::project_presence::Presence) -> FileEntry {
    use rules::project_presence::Presence;
    FileEntry {
        project: "shop".into(),
        path: PICTURE_PATH.into(),
        visibility: rules::project_file::Visibility::Team.into(),
        size: PICTURE_SIZE,
        changed_at: at(-3),
        word: rules::project_file::FileWord::Synced.into(),
        held: None,
        read_only: false,
        conflict_of: None,
        seen: PICTURE_SHA.into(),
        stored: Some(crate::project_media::EntryStored {
            kind: Some(rules::project_media::FileKind::Picture.into()),
            media_type: Some(PICTURE_TYPE.into()),
            facts: Some(picture_facts()),
            presence: Some(presence.into()),
            preview_path: (presence != Presence::Going).then(preview_path),
            fetch_failed: None,
        }),
        plan: None,
    }
}

fn preview_path() -> String {
    format!("/Users/ana/Library/Caches/rondun/previews/{PICTURE_WRITE}.large.jpg")
}

fn transfer(
    direction: rules::project_presence::TransferDirection,
    done: i64,
) -> crate::project_media::LocalTransferView {
    crate::project_media::LocalTransferView {
        project: ProjectId::new(PROJECT),
        file: ProjectFileId::new(PICTURE),
        path: PICTURE_PATH.into(),
        direction: direction.into(),
        done_bytes: done,
        total_bytes: PICTURE_SIZE,
        started_at: at(-1),
    }
}

/// The picture as this machine has it: `presence`, and `unsent` when this machine changed it
/// and its upload is going.
fn local_picture(presence: rules::project_presence::Presence, unsent: bool) -> LocalFileView {
    use rules::project_file::FileWord;
    use rules::project_presence::{Presence, TransferDirection, presence_actions};
    let mut f = local_file(if unsent {
        FileWord::Pending
    } else {
        FileWord::Synced
    });
    f.id = ProjectFileId::new(PICTURE);
    f.path = PICTURE_PATH.into();
    f.visibility = rules::project_file::Visibility::Team.into();
    f.plan_of = None;
    f.size = Some(PICTURE_SIZE);
    let here = matches!(presence, Presence::Here | Presence::Going);
    f.seen = here.then(|| PICTURE_SHA.into());
    f.stored = Some(Box::new(crate::project_media::LocalStoredView {
        place: rules::project_file::Place::Bucket.into(),
        kind: Some(rules::project_media::FileKind::Picture.into()),
        media_type: Some(PICTURE_TYPE.into()),
        facts: Some(picture_facts()),
        preview: Some(rules::project_media::PreviewState::Ready.into()),
        preview_path: Some(preview_path()),
        presence: Some(presence.into()),
        actions: presence_actions(presence, unsent)
            .into_iter()
            .map(Into::into)
            .collect(),
        transfer: match presence {
            Presence::Coming => Some(transfer(TransferDirection::Getting, 12_582_912)),
            Presence::Here if unsent => Some(transfer(TransferDirection::Sending, 25_165_824)),
            _ => None,
        },
        fetch_failed: None,
    }));
    f
}

fn picture_line() -> String {
    rules::project_media::facts_line(
        rules::project_media::FileKind::Picture,
        PICTURE_TYPE,
        PICTURE_SIZE,
        &picture_facts().rules(),
    )
}

fn look_image() -> crate::project_media::LookImage {
    crate::project_media::LookImage {
        size: rules::project_media::PreviewSize::Large.into(),
        media_type: rules::project_media::PREVIEW_MEDIA_TYPE.into(),
        bytes: LARGE_PREVIEW_BYTES,
    }
}

fn picture_not_text() -> crate::project_media::NotText {
    use rules::project_media::{FileKind, not_text_line};
    crate::project_media::NotText {
        kind: FileKind::Picture.into(),
        media_type: PICTURE_TYPE.into(),
        facts: Some(picture_facts()),
        line: not_text_line(
            FileKind::Picture,
            PICTURE_TYPE,
            PICTURE_SIZE,
            &picture_facts().rules(),
        ),
    }
}

/// Uploads to the bucket, links, previews, a big file on this machine, and the tools that look
/// at a file that isn't text.
fn media_examples(out: &mut Vec<Example>) {
    use crate::project_media::*;
    use rules::project_media::{FileKind, PreviewSize, PreviewState, serve};
    use rules::project_presence::{
        FETCH_UP_TO_DEFAULT, FETCH_UP_TO_MAX, FETCH_UP_TO_MIN, Presence, TransferDirection,
    };
    use rules::project_upload::{LINK_LIFE, UploadMove, UploadState, UploadStatus, upload_step};

    push(out, "project_file.picture".into(), &one(picture_file()));
    push(
        out,
        "project_file_version.picture".into(),
        &one(picture_version(PreviewState::Ready)),
    );
    let links_expire_at: Time = (rules::Millis::from(NOW) + LINK_LIFE).into();

    // Uploads.
    push(
        out,
        "project_file_upload_begin".into(),
        &ProjectFileUploadBegin {
            path: PICTURE_PATH.into(),
            base_version: 2,
            size: PICTURE_SIZE,
            sha256: PICTURE_SHA.into(),
            executable: false,
            session: Some(SessionId::new(SESSION)),
            facts: Some(picture_facts()),
        },
    );
    for s in UploadStatus::ALL {
        let u = upload(*s, PICTURE_SIZE);
        let begun = *s == UploadStatus::Begun;
        let answer = ProjectFileUpload {
            links: if begun { piece_links(&u) } else { Vec::new() },
            links_expire_at: begun.then_some(links_expire_at),
            written: (*s == UploadStatus::Committed).then(|| ProjectFileWritten {
                file: picture_file(),
                created: false,
                restored: false,
                unchanged: false,
            }),
            upload: u,
        };
        push(out, format!("project_file_upload.{s}"), &one(answer));
    }
    {
        // 80 MiB, in five pieces; two are in the bucket already, after a break.
        let mut u = upload(UploadStatus::Begun, 83_886_080);
        u.received = (1..=2)
            .map(|n| PieceReceived {
                number: n,
                tag: format!("\"{n:032x}\""),
                size: rules::project_upload::PIECE_BYTES as i64,
            })
            .collect();
        let answer = ProjectFileUpload {
            links: piece_links(&u),
            links_expire_at: Some(links_expire_at),
            written: None,
            upload: u,
        };
        push(out, "project_file_upload.pieces".into(), &one(answer));
    }
    push(
        out,
        "project_file_upload_commit".into(),
        &ProjectFileUploadCommit {
            pieces: (1..=5)
                .map(|n| PieceTag {
                    number: n,
                    tag: format!("\"{n:032x}\""),
                })
                .collect(),
        },
    );
    let refused = |r: rules::Refusal| ErrorBody::from_refusal(&r, None);
    push(
        out,
        "error.team_bucket_full".into(),
        &refused(
            rules::project_upload::check_bucket_room(
                rules::project_upload::MAX_TEAM_BUCKET_BYTES - 1_048_576,
                PICTURE_SIZE,
            )
            .expect_err("full"),
        ),
    );
    push(
        out,
        "error.upload_size_differs".into(),
        &refused(
            upload_step(
                UploadState::Begun,
                UploadMove::Commit {
                    time_left: true,
                    said: PICTURE_SIZE,
                    found: Some(PICTURE_SIZE - 4_096),
                },
            )
            .expect_err("another size"),
        ),
    );
    push(
        out,
        "error.upload_expired".into(),
        &refused(
            upload_step(
                UploadState::Begun,
                UploadMove::Commit {
                    time_left: false,
                    said: PICTURE_SIZE,
                    found: Some(PICTURE_SIZE),
                },
            )
            .expect_err("expired"),
        ),
    );

    // Links.
    let shown = serve(FileKind::Picture, PICTURE_TYPE);
    push(
        out,
        "project_file_link".into(),
        &one(ProjectFileLink {
            file: ProjectFileId::new(PICTURE),
            version: 3,
            preview: None,
            url: bucket_url(
                &rules::project_upload::object_name(PROJECT, PICTURE, PICTURE_WRITE),
                "",
            ),
            expires_at: links_expire_at,
            size: PICTURE_SIZE,
            sha256: Some(PICTURE_SHA.into()),
            kind: FileKind::Picture.into(),
            media_type: PICTURE_TYPE.into(),
            inline: shown.inline,
            content_type: shown.content_type,
        }),
    );
    let preview_shown = serve(FileKind::Picture, rules::project_media::PREVIEW_MEDIA_TYPE);
    push(
        out,
        "project_file_link.preview".into(),
        &one(ProjectFileLink {
            file: ProjectFileId::new(PICTURE),
            version: 3,
            preview: Some(PreviewSize::Large.into()),
            url: bucket_url(
                &rules::project_upload::preview_object_name(
                    PROJECT,
                    PICTURE,
                    PICTURE_WRITE,
                    PreviewSize::Large,
                ),
                "",
            ),
            expires_at: links_expire_at,
            size: LARGE_PREVIEW_BYTES,
            sha256: None,
            kind: FileKind::Picture.into(),
            media_type: rules::project_media::PREVIEW_MEDIA_TYPE.into(),
            inline: preview_shown.inline,
            content_type: preview_shown.content_type,
        }),
    );

    // Previews.
    push(
        out,
        "project_file_previews_begin".into(),
        &ProjectFilePreviewsBegin {
            previews: [
                (PreviewSize::Large, LARGE_PREVIEW_BYTES),
                (PreviewSize::Small, SMALL_PREVIEW_BYTES),
            ]
            .into_iter()
            .map(|(size, bytes)| PreviewSend {
                size: size.into(),
                bytes,
                sha256: format!("{bytes:064x}"),
            })
            .collect(),
        },
    );
    push(
        out,
        "project_file_previews".into(),
        &one(ProjectFilePreviews {
            version: picture_version(PreviewState::Waiting),
            links: [PreviewSize::Large, PreviewSize::Small]
                .into_iter()
                .map(|size| PreviewLink {
                    size: size.into(),
                    url: bucket_url(
                        &rules::project_upload::preview_object_name(
                            PROJECT,
                            PICTURE,
                            PICTURE_WRITE,
                            size,
                        ),
                        "",
                    ),
                    headers: vec![LinkHeader {
                        name: "Content-Type".into(),
                        value: rules::project_media::PREVIEW_MEDIA_TYPE.into(),
                    }],
                })
                .collect(),
            links_expire_at: Some(links_expire_at),
        }),
    );
    push(
        out,
        "project_file_previews_commit".into(),
        &ProjectFilePreviewsCommit {
            made: Some(true),
            facts: Some(picture_facts()),
        },
    );

    // This machine.
    for p in Presence::ALL {
        push(
            out,
            format!("local.file.{p}"),
            &one(local_picture(*p, false)),
        );
    }
    push(
        out,
        "local.file.sending".into(),
        &one(local_picture(Presence::Here, true)),
    );
    let mut failed = local_picture(Presence::NotHere, false);
    if let Some(s) = failed.stored.as_mut() {
        s.fetch_failed = Some(crate::project_media::FetchFailedView::new(
            2,
            rules::project_presence::FetchFailure::BadBytes,
        ));
    }
    push(out, "local.file.fetch_failed".into(), &one(failed));
    push(
        out,
        "local.file_put".into(),
        &LocalFilePut {
            from: "/Users/ana/Desktop/hero.png".into(),
            path: PICTURE_PATH.into(),
            seen: None,
        },
    );
    push(
        out,
        "local.transfers".into(),
        &one(LocalTransfers {
            transfers: vec![
                transfer(TransferDirection::Getting, 12_582_912),
                transfer(TransferDirection::Sending, 25_165_824),
            ],
        }),
    );
    push(
        out,
        "local.files_settings".into(),
        &one(LocalFilesSettings {
            version: 1,
            fetch_up_to: FETCH_UP_TO_DEFAULT,
            fetch_up_to_min: FETCH_UP_TO_MIN,
            fetch_up_to_max: FETCH_UP_TO_MAX,
        }),
    );
    push(
        out,
        "local.files_settings_change".into(),
        &LocalFilesSettingsChange {
            seen_version: 1,
            fetch_up_to: 100 * 1_048_576,
        },
    );

    // Tools.
    push(
        out,
        "files_list.big".into(),
        &FilesList {
            project: project_ref(),
            folder: Some("/Users/ana/rondun/projects/shop/".into()),
            files: vec![picture_entry(Presence::NotHere), file_entry()],
            read_only: Vec::new(),
            more: false,
        },
    );
    push(
        out,
        "file_read.not_text".into(),
        &FileRead {
            file: picture_entry(Presence::NotHere),
            text: String::new(),
            not_text: Some(picture_not_text()),
        },
    );
    let look = FileLook {
        file: picture_entry(Presence::NotHere),
        line: picture_line(),
        image: Some(look_image()),
    };
    push(out, "file_look".into(), &look);
    push(
        out,
        "tool_result.file_look".into(),
        &crate::mcp::ToolResult::new(200, serde_json::to_value(&look).expect("JSON")).with_image(
            rules::project_media::PREVIEW_MEDIA_TYPE,
            "/9j/4AAQSkZJRgABAQAAAQABAAD".into(),
        ),
    );
    push(
        out,
        "file_got.coming".into(),
        &FileGot {
            file: picture_entry(Presence::Coming),
            disk_path: None,
            run: None,
        },
    );
    push(
        out,
        "file_got.sandbox".into(),
        &FileGot {
            file: picture_entry(Presence::NotHere),
            disk_path: None,
            run: Some(rules::project_presence::sandbox_get_command(
                PICTURE_PATH,
                None,
            )),
        },
    );
    push(
        out,
        "file_got.here".into(),
        &FileGot {
            file: picture_entry(Presence::Here),
            disk_path: Some(format!("/Users/ana/rondun/projects/shop/{PICTURE_PATH}")),
            run: None,
        },
    );
    push(
        out,
        "remote_file_look".into(),
        &RemoteFileLook {
            file: picture_file(),
            version: 3,
            line: picture_line(),
            image: Some(look_image()),
        },
    );
    push(
        out,
        "remote_file_read.not_text".into(),
        &crate::connector::RemoteFileRead {
            file: picture_file(),
            version: 3,
            text: String::new(),
            not_text: Some(picture_not_text()),
        },
    );
    push(
        out,
        "remote_file_written".into(),
        &one(crate::connector::RemoteFileWritten {
            written: ProjectFileWritten {
                file: project_file(rules::project_file::FileStatus::Live),
                created: true,
                restored: false,
                unchanged: false,
            },
            project: crate::connector::WrittenProject {
                id: ProjectId::new(PROJECT),
                name: "shop".into(),
                repositories: vec![repository().name],
            },
        }),
    );
}

pub fn board() -> Board {
    Board {
        server_time: NOW,
        repository: repository(),
        items: vec![item(ItemStatus::InProgress), item(ItemStatus::Ready)],
        sessions: vec![session(SessionWord::Working), session(SessionWord::Stopped)],
        questions: vec![message(MessageWord::Waiting)],
        notices: vec![message(MessageWord::Sent)],
        notes: vec![note(NoteWord::Suggested)],
        counts: Counts {
            needs_you: 2,
            ready: 1,
            in_progress: 1,
            open_questions: 1,
        },
        links: Some(board_links()),
        as_of: None,
    }
}

fn feed() -> FeedAnswer {
    FeedAnswer {
        server_time: NOW,
        events: vec![
            FeedEvent {
                seq: 41,
                kind: FeedKind::Claim.into(),
                entity: CLAIM.into(),
                at: at(-1),
            },
            FeedEvent {
                seq: 42,
                kind: FeedKind::Session.into(),
                entity: SESSION.into(),
                at: at(0),
            },
        ],
        last_seq: 42,
        reset: false,
    }
}

fn push<T: Serialize>(out: &mut Vec<Example>, name: String, value: &T) {
    out.push(Example {
        name,
        json: serde_json::to_value(value).expect("example to JSON"),
    });
}

/// Every example, in a fixed order.
pub fn all() -> Vec<Example> {
    let mut out = Vec::new();
    for w in SessionWord::ALL {
        push(&mut out, format!("session.{w}"), &one(session(*w)));
    }
    for s in ItemStatus::ALL {
        push(&mut out, format!("item.{s}"), &one(item(*s)));
    }
    for s in ClaimStatus::ALL {
        push(&mut out, format!("claim.{s}"), &one(claim(*s)));
    }
    for s in ShareStatus::ALL {
        let mut v = item(ItemStatus::Ready);
        v.share = (*s).into();
        push(&mut out, format!("share.{s}"), &one(v));
    }
    for w in MessageWord::ALL {
        push(&mut out, format!("message.{w}"), &one(message(*w)));
    }
    for w in NoteWord::ALL {
        push(&mut out, format!("note.{w}"), &one(note(*w)));
    }
    for s in CheckpointState::ALL {
        push(&mut out, format!("checkpoint.{s}"), &one(checkpoint(*s)));
    }
    for s in TakeoverStatus::ALL {
        push(&mut out, format!("takeover.{s}"), &one(takeover(*s)));
    }
    for w in ConnectionWord::ALL {
        let tools = ToolsAnswer {
            server_time: NOW,
            tools: vec![tool(*w)],
        };
        push(&mut out, format!("tool.{w}"), &tools);
    }
    for s in InvitationStatus::ALL {
        push(&mut out, format!("invitation.{s}"), &one(invitation(*s)));
    }
    for s in MachineState::ALL {
        push(&mut out, format!("machine.{s}"), &one(machine(*s)));
    }
    for s in CloudKeyStatus::ALL {
        push(&mut out, format!("cloud_key.{s}"), &one(cloud_key(*s)));
    }
    for s in rules::connector::GrantStatus::ALL {
        push(
            &mut out,
            format!("connector_grant.{s}"),
            &one(connector_grant(*s)),
        );
    }
    for c in rules::Code::ALL {
        push(&mut out, format!("error.{c}"), &error(*c));
    }
    for v in GateVerdict::ALL {
        let checks = GateChecksAnswer {
            server_time: NOW,
            checks: vec![gate_check(*v)],
        };
        push(&mut out, format!("gate.{v}"), &checks);
    }
    let mut stale_gate = error(rules::Code::Stale);
    stale_gate.current = Some(Current::GateCheck(gate_check(GateVerdict::NeedsPerson)));
    push(&mut out, "error.stale_gate".into(), &stale_gate);
    push(&mut out, "installations".into(), &installations());
    push(&mut out, "gate_setup".into(), &one(gate_setup()));
    push(&mut out, "board".into(), &board());
    push(&mut out, "settings".into(), &one(settings()));
    push(&mut out, "members".into(), &members());
    push(&mut out, "me".into(), &me());
    push(&mut out, "team".into(), &one(team()));
    push(&mut out, "notes".into(), &notes());
    push(&mut out, "feed".into(), &feed());
    push(
        &mut out,
        "me_feed.event".into(),
        &crate::me_feed::MeFeedEvent { team: team().id },
    );
    push(
        &mut out,
        "me_feed.ready".into(),
        &crate::me_feed::MeFeedReady { server_time: NOW },
    );
    push(&mut out, "version".into(), &version_view());
    push(&mut out, "local.repositories".into(), &local_repositories());
    let mut stale_preview = error(rules::Code::Stale);
    stale_preview.current = Some(Current::Preview(preview(
        rules::setup::SetupChange::Connect,
    )));
    push(&mut out, "error.stale_preview".into(), &stale_preview);
    for c in rules::setup::SetupChange::ALL {
        push(&mut out, format!("preview.{c}"), &one(preview(*c)));
    }
    let unknown = {
        let mut v = session(SessionWord::Working);
        v.word = OpenWord::Unknown("dreaming".into());
        v
    };
    push(&mut out, "session.unknown_word".into(), &one(unknown));
    project_examples(&mut out);
    plan_order_examples(&mut out);
    media_examples(&mut out);
    move_examples(&mut out);
    account_examples(&mut out);
    out
}

/// Email sign-in, sign-in methods, the machine-approval page and the invitation page.
fn account_examples(out: &mut Vec<Example>) {
    use crate::account::*;
    use rules::people::{InvitedRole, SignInDecision};
    for service in EmailService::ALL {
        let email_note = rules::email::email_available(*service, rules::email::EmailUse::SignIn)
            .err()
            .map(|r| r.message);
        let methods = AuthMethods {
            server_time: NOW,
            email: (*service).into(),
            github: true,
            email_note,
        };
        push(out, format!("auth_methods.{service}"), &methods);
    }
    push(
        out,
        "email_code_start".into(),
        &EmailCodeStart {
            email: "Ana@Example.com".into(),
            purpose: EmailCodePurpose::SignIn.into(),
            next: Some("/invitations/1a710000-0000-4000-8000-000000000002".into()),
        },
    );
    push(
        out,
        "email_code_started".into(),
        &EmailCodeStarted {
            server_time: NOW,
            sent_to: "Ana@Example.com".into(),
            expires_at: Time::from(rules::Millis::from(NOW) + rules::email::CODE_LIFETIME),
            resend_after: Time::from(rules::Millis::from(NOW) + rules::email::RESEND_AFTER),
        },
    );
    push(
        out,
        "email_code_verify".into(),
        &EmailCodeVerify {
            code: "123 456".into(),
        },
    );
    push(
        out,
        "email_link".into(),
        &EmailLinkVerify {
            id: EmailCodeId::new("e3a10000-0000-4000-8000-000000000001"),
            secret: "kQ2v7Xc1".repeat(5) + "kQ2",
        },
    );
    push(
        out,
        "email_register".into(),
        &EmailRegister { name: "Ana".into() },
    );
    for outcome in EmailOutcome::ALL {
        let needs_name = *outcome == EmailOutcome::NeedsName;
        let verified = EmailVerified {
            server_time: NOW,
            outcome: (*outcome).into(),
            next: if *outcome == EmailOutcome::EmailAdded {
                "/settings/account".into()
            } else {
                "/invitations/1a710000-0000-4000-8000-000000000002".into()
            },
            name_suggestion: needs_name
                .then(|| rules::email::name_from_address("ana.diaz@example.com")),
            person: (!needs_name).then(ana),
        };
        push(out, format!("email_verified.{outcome}"), &verified);
    }
    let account = |email: bool, github: bool| {
        let facts = actions::AccountFacts {
            methods: rules::people::Methods { email, github },
            email: EmailService::On,
            github_on: true,
        };
        One {
            server_time: NOW,
            view: AccountMethods {
                person: ana(),
                email: email.then(|| EmailMethod {
                    email: "Ana@Example.com".into(),
                    verified_at: at(-60 * 24),
                }),
                github: github.then(|| GithubMethod {
                    login: "ana".into(),
                }),
                actions: action_views(actions::account_actions(&facts, Surface::Browser)),
            },
        }
    };
    push(out, "account.both".into(), &account(true, true));
    push(out, "account.email_only".into(), &account(true, false));
    push(out, "account.github_only".into(), &account(false, true));
    push(
        out,
        "account_email_remove".into(),
        &AccountEmailRemove {
            email: "Ana@Example.com".into(),
        },
    );
    push(
        out,
        "account_github_remove".into(),
        &AccountGithubRemove {
            login: "ana".into(),
        },
    );
    for status in SignInStatus::ALL {
        let approval = One {
            server_time: NOW,
            view: SignInApproval {
                code: "WDJB-MJHT".into(),
                machine_name: "Ana's MacBook".into(),
                status: (*status).into(),
                expires_at: if *status == SignInStatus::Expired {
                    at(-1)
                } else {
                    at(9)
                },
                person: ana(),
                actions: action_views(actions::sign_in_actions(*status, Surface::Browser)),
            },
        };
        push(out, format!("sign_in_approval.{status}"), &approval);
    }
    push(
        out,
        "sign_in_decide".into(),
        &SignInDecide {
            decision: SignInDecision::Approve.into(),
        },
    );
    push(
        out,
        "sign_in_start_answer".into(),
        &SignInAnswer {
            server_time: NOW,
            code: "WDJB-MJHT".into(),
            approve_url: rules::people::device_url("https://app.rondun.com", "WDJB-MJHT"),
            expires_at: Time::from(rules::Millis::from(NOW) + rules::people::SIGN_IN_LIFETIME),
        },
    );
    push(
        out,
        "invitation_create.by_email".into(),
        &InvitationCreate {
            id: InvitationId::new("1a710000-0000-4000-8000-000000000002"),
            role: InvitedRole::Member.into(),
            email: Some("Bob@example.com".into()),
        },
    );
    push(
        out,
        "invitation.by_email".into(),
        &one(email_invitation(30, 1, MailState::Sent)),
    );
    push(
        out,
        "invitation.by_email_just_sent".into(),
        &one(email_invitation(2, 2, MailState::Pending)),
    );
    push(
        out,
        "invitation.by_email_failed".into(),
        &one(email_invitation(30, 1, MailState::Failed)),
    );
    push(
        out,
        "invitation_resend".into(),
        &InvitationResend { sent_count: 1 },
    );
    push(
        out,
        "invitation_preview_request".into(),
        &InvitationPreviewRequest {
            secret: "Zq8".repeat(14),
        },
    );
    // The invitation page, for Bob's address, as three readers see it.
    let preview = |reader: Option<(PersonRef, &str)>| {
        let facts = actions::AcceptFacts {
            state: rules::people::InvitationState::Open,
            expires_at: at(LIFETIME_MINUTES).into(),
            now: NOW.into(),
            signed_in: reader.is_some(),
            invited: Some("bob@example.com"),
            reader_email: reader.as_ref().map(|r| r.1),
            inviter_role: Some(Role::Owner),
            team_is_personal: false,
        };
        One {
            server_time: NOW,
            view: InvitationPreview {
                id: InvitationId::new("1a710000-0000-4000-8000-000000000002"),
                team: team().id,
                team_name: team().name,
                role: Role::Member.into(),
                invited_by: ana(),
                status: InvitationStatus::Open.into(),
                expires_at: at(LIFETIME_MINUTES),
                email: Some("Bob@example.com".into()),
                reader: reader.map(|r| r.0),
                actions: action_views(actions::accept_actions(&facts, Surface::Browser)),
            },
        }
    };
    push(out, "invitation_preview.signed_out".into(), &preview(None));
    push(
        out,
        "invitation_preview.for_reader".into(),
        &preview(Some((bob(), "bob@example.com"))),
    );
    push(
        out,
        "invitation_preview.wrong_email".into(),
        &preview(Some((ana(), "ana@example.com"))),
    );
    let mut wrong_email = ErrorBody::from_refusal(
        &rules::people::invitation_step(
            rules::people::InvitationState::Open,
            rules::people::InvitationMove::Accept {
                now: NOW.into(),
                expires_at: at(60).into(),
                inviter_role: Some(Role::Owner),
                invited: Some("bob@example.com"),
                accepter: Some("ana@example.com"),
            },
        )
        .unwrap_err(),
        None,
    );
    wrong_email.current = None;
    push(out, "error.invitation_wrong_email".into(), &wrong_email);
    let exists = ErrorBody::from_refusal(
        &rules::people::may_invite_address("Bob@example.com", false, true).unwrap_err(),
        Some(Current::Invitation(email_invitation(
            30,
            1,
            MailState::Sent,
        ))),
    );
    push(out, "error.invitation_exists".into(), &exists);
    invitation_conflict_examples(out);
}

/// What a request on an invitation that changed underneath it gets: the step's refusal in the
/// words of what happened (`rules::people::invitation_refusal`), with the invitation now.
fn invitation_conflict_examples(out: &mut Vec<Example>) {
    use rules::people::{
        InvitationMove, InvitationReader, InvitationState, invitation_refusal, invitation_step,
    };
    let mut opened = email_invitation(30, 1, MailState::Sent);
    opened.opened_at = Some(at(-3));
    push(out, "invitation.by_email_opened".into(), &one(opened));
    // Bob, outside the team, on the invitation page: no action is his.
    let outsider = Actor {
        role: None,
        surface: Surface::Browser,
        ..reader()
    };
    let as_reader = |status: InvitationStatus, actor: &Actor| {
        let mut v = invitation(status);
        v.actions = action_views(actions::invitation_actions(
            &link_invitation_facts(status),
            actor,
        ));
        v
    };
    let conflict = |state: InvitationState,
                    mv: InvitationMove<'_>,
                    status: InvitationStatus,
                    reader: InvitationReader<'_>,
                    view: InvitationView| {
        let refused = invitation_step(state, mv).expect_err("refused");
        let by = view.accepted_by.as_ref().map(|p| p.name.clone());
        ErrorBody::from_refusal(
            &invitation_refusal(refused, status, by.as_deref(), reader),
            Some(Current::Invitation(view)),
        )
    };
    let accept = InvitationMove::Accept {
        now: NOW.into(),
        expires_at: at(60).into(),
        inviter_role: Some(Role::Owner),
        invited: None,
        accepter: None,
    };
    // An admin revokes an invitation Bob accepted a moment ago.
    push(
        out,
        "error.invitation_accepted".into(),
        &conflict(
            InvitationState::Accepted,
            InvitationMove::Revoke,
            InvitationStatus::Accepted,
            InvitationReader::Admin,
            invitation(InvitationStatus::Accepted),
        ),
    );
    // Someone accepts an invitation that was revoked.
    push(
        out,
        "error.invitation_revoked".into(),
        &conflict(
            InvitationState::Revoked,
            accept,
            InvitationStatus::Revoked,
            InvitationReader::Invitee { in_team: None },
            as_reader(InvitationStatus::Revoked, &outsider),
        ),
    );
    // An admin sends again an invitation that ran out.
    let mut ran_out = email_invitation(60 * 24 * 7, 1, MailState::Sent);
    ran_out.status = InvitationStatus::Expired.into();
    ran_out.expires_at = at(-60);
    ran_out.resend_after = None;
    ran_out.actions = action_views(actions::invitation_actions(
        &actions::InvitationFacts {
            is_email: true,
            sent_count: 1,
            last_sent_at: Some(at(-60 * 24 * 7).into()),
            ..link_invitation_facts(InvitationStatus::Expired)
        },
        &reader(),
    ));
    push(
        out,
        "error.invitation_ran_out".into(),
        &conflict(
            InvitationState::Open,
            InvitationMove::Resend {
                now: NOW.into(),
                expires_at: at(-60).into(),
                is_email: true,
                sent_count: 1,
                last_sent_at: Some(at(-60 * 24 * 7).into()),
            },
            InvitationStatus::Expired,
            InvitationReader::Admin,
            ran_out,
        ),
    );
    // Someone in Acme already accepts an invitation that another person accepted.
    let team = team().name;
    push(
        out,
        "error.invitation_already_in_team".into(),
        &conflict(
            InvitationState::Accepted,
            accept,
            InvitationStatus::Accepted,
            InvitationReader::Invitee {
                in_team: Some(&team),
            },
            as_reader(
                InvitationStatus::Accepted,
                &Actor {
                    role: Some(Role::Member),
                    surface: Surface::Browser,
                    ..reader()
                },
            ),
        ),
    );
    // "Send again" with a count another admin moved: the invitation as it is now.
    push(
        out,
        "error.invitation_stale".into(),
        &ErrorBody::from_refusal(
            &rules::Refusal::new(rules::Code::Stale),
            Some(Current::Invitation(email_invitation(
                2,
                2,
                MailState::Pending,
            ))),
        ),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    #[test]
    fn names_are_unique_and_every_example_reads_back() {
        let all = all();
        let mut names = BTreeSet::new();
        for e in &all {
            assert!(names.insert(e.name.clone()), "{} twice", e.name);
        }
        for e in all.iter().filter(|e| e.name.starts_with("session.")) {
            let back: One<SessionView> = serde_json::from_value(e.json.clone()).expect(&e.name);
            assert_eq!(back.server_time, NOW);
        }
        for e in all.iter().filter(|e| e.name.starts_with("error.")) {
            let back: ErrorBody = serde_json::from_value(e.json.clone()).expect(&e.name);
            assert!(back.error.code.known().is_some());
        }
        let unknown: One<SessionView> = serde_json::from_value(
            all.iter()
                .find(|e| e.name == "session.unknown_word")
                .unwrap()
                .json
                .clone(),
        )
        .unwrap();
        assert_eq!(unknown.view.word.as_str(), "dreaming");
    }

    #[test]
    fn a_stale_write_body_carries_the_file_and_the_conflict_copy() {
        let all = all();
        let e = &all
            .iter()
            .find(|e| e.name == "error.stale_project_file")
            .unwrap()
            .json;
        assert_eq!(e["error"]["code"], "stale");
        assert_eq!(e["current"]["about"], "project_file");
        assert_eq!(e["current"]["file"]["path"], "notes/rollout.md");
        let copy = &e["current"]["conflict_copy"];
        assert_eq!(copy["version"], 1);
        assert_eq!(copy["conflict_of"]["path"], "notes/rollout.md");
        let path = copy["path"].as_str().unwrap();
        assert!(
            path.starts_with("notes/rollout (conflict, ana-s-macbook, 2026-12-13 "),
            "{path}"
        );
        assert!(e["error"]["message"].as_str().unwrap().contains(path));
        let back: ErrorBody = serde_json::from_value(e.clone()).unwrap();
        assert_eq!(back.http_status(), 409);
        let Some(Current::ProjectFile(now)) = back.current else {
            panic!("current is the file");
        };
        assert!(now.conflict_copy.is_some());
    }

    #[test]
    fn a_move_refused_because_the_team_has_it_carries_the_team_copy() {
        let all = all();
        let e = &all
            .iter()
            .find(|e| e.name == "error.move_team_has_it")
            .unwrap()
            .json;
        assert_eq!(e["error"]["code"], "wrong_state");
        assert_eq!(e["team_copy"]["team_name"], "Acme");
        assert!(e.get("current").is_none());
        let back: ErrorBody = serde_json::from_value(e.clone()).unwrap();
        assert_eq!(back.team_copy.unwrap().repository.name, "shop");
        let cloud = &all.iter().find(|e| e.name == "cloud.trial").unwrap().json;
        assert_eq!(cloud["access"], "trial");
        assert!(cloud["trial_ends"].is_i64());
    }

    #[test]
    fn invitations_by_email_show_what_each_reader_may_do() {
        let all = all();
        let ex = |name: &str| all.iter().find(|e| e.name == name).unwrap().json.clone();
        let members = ex("members");
        assert_eq!(members["actions"][0]["action"], "invite");
        assert_eq!(members["actions"][1]["action"], "invite_by_email");
        assert_eq!(members["actions"][1]["allowed"], true);
        // The list holds only open invitations with time left, made 48 hours before they run
        // out at the latest.
        for i in members["invitations"].as_array().unwrap() {
            let inv: InvitationView = serde_json::from_value(i.clone()).unwrap();
            let status = inv.status.known().unwrap();
            assert!(rules::people::invitation_listed(status), "{i}");
            assert!(inv.expires_at.0 > NOW.0, "{i}");
            assert!(
                inv.expires_at.0 - NOW.0 <= rules::people::INVITATION_LIFETIME.0,
                "{i}"
            );
        }
        let by_email = &members["invitations"][1];
        assert_eq!(by_email["email_display"], "Bob@example.com");
        assert_eq!(by_email["actions"][0]["action"], "resend_invitation");
        assert_eq!(by_email["actions"][0]["allowed"], true);
        assert!(by_email.get("secret").is_none());
        let soon = ex("invitation.by_email_just_sent");
        assert_eq!(soon["actions"][0]["allowed"], false);
        assert_eq!(soon["mail"], "pending");
        assert_eq!(soon["resend_after"], at(8).0);
        let link = ex("invitation.open");
        assert_eq!(link["sent_count"], 0);
        assert_eq!(link["actions"].as_array().unwrap().len(), 1);
        let reason = |name: &str| ex(name)["actions"][0]["reason"].clone();
        assert_eq!(reason("invitation_preview.signed_out"), "Sign in to join.");
        assert_eq!(
            reason("invitation_preview.for_reader"),
            serde_json::Value::Null
        );
        assert_eq!(
            reason("invitation_preview.wrong_email"),
            rules::Code::WrongEmail.label()
        );
        let wrong = ex("error.invitation_wrong_email");
        assert_eq!(
            wrong["error"]["message"],
            "This invitation is for bob@example.com. Sign in with that address."
        );
        let exists = ex("error.invitation_exists");
        assert_eq!(exists["current"]["about"], "invitation");
        assert_eq!(exists["current"]["email_display"], "Bob@example.com");
        assert_eq!(
            ex("sign_in_approval.waiting")["actions"][0]["allowed"],
            true
        );
        assert_eq!(ex("sign_in_approval.used")["actions"][0]["allowed"], false);
        assert_eq!(
            ex("auth_methods.paused")["email_note"],
            rules::email::EMAIL_PAUSED_SIGN_IN
        );
        assert!(ex("auth_methods.on").get("email_note").is_none());
        assert_eq!(
            ex("email_verified.needs_name")["name_suggestion"],
            "ana.diaz"
        );
    }

    /// Every 409 of an invitation route carries the invitation now, and its message says what
    /// happened to it, from the same fields a screen reads.
    #[test]
    fn a_late_invitation_request_says_what_happened() {
        let all = all();
        let ex = |name: &str| all.iter().find(|e| e.name == name).unwrap().json.clone();
        for (name, code, status, message) in [
            (
                "error.invitation_accepted",
                "wrong_state",
                "accepted",
                "Bob accepted this invitation already.",
            ),
            (
                "error.invitation_revoked",
                "wrong_state",
                "revoked",
                "This invitation was revoked. Ask for a new one.",
            ),
            (
                "error.invitation_ran_out",
                "expired",
                "expired",
                "This invitation ran out.",
            ),
            (
                "error.invitation_already_in_team",
                "wrong_state",
                "accepted",
                "You are in Acme already.",
            ),
            (
                "error.invitation_stale",
                "stale",
                "open",
                rules::Code::Stale.label(),
            ),
        ] {
            let e = ex(name);
            assert_eq!(e["error"]["code"], code, "{name}");
            assert_eq!(e["error"]["message"], message, "{name}");
            assert_eq!(e["current"]["about"], "invitation", "{name}");
            assert_eq!(e["current"]["status"], status, "{name}");
            let back: ErrorBody = serde_json::from_value(e).unwrap();
            assert_eq!(back.http_status(), 409, "{name}");
            let Some(Current::Invitation(view)) = back.current else {
                panic!("{name}: current is the invitation");
            };
            // The words come back from the view alone.
            if status != "open" && name != "error.invitation_already_in_team" {
                let reader = if name == "error.invitation_revoked" {
                    rules::people::InvitationReader::Invitee { in_team: None }
                } else {
                    rules::people::InvitationReader::Admin
                };
                assert_eq!(
                    rules::people::invitation_outcome(
                        view.status.known().unwrap(),
                        view.accepted_by.as_ref().map(|p| p.name.as_str()),
                        reader,
                    )
                    .as_deref(),
                    Some(message),
                    "{name}"
                );
            }
        }
        let accepted = ex("invitation.accepted");
        assert_eq!(accepted["accepted_by"]["name"], "Bob");
        assert!(accepted["opened_at"].is_i64());
        let opened = ex("invitation.by_email_opened");
        assert_eq!(opened["opened_at"], at(-3).0);
        assert!(ex("invitation.open").get("opened_at").is_none());
        assert!(ex("invitation.open").get("accepted_by").is_none());
        assert_eq!(ex("me_feed.event"), serde_json::json!({"team": ACME}));
        assert_eq!(ex("me_feed.ready")["server_time"], NOW.0);
    }

    #[test]
    fn a_plan_of_an_older_core_has_no_order() {
        use crate::local::{LocalPlanOrderChange, LocalPlans};
        let all = all();
        let ex = |name: &str| all.iter().find(|e| e.name == name).unwrap().json.clone();
        let mut json = ex("local.plans");
        let plans: LocalPlans = serde_json::from_value(json.clone()).unwrap();
        assert!(plans.plans.iter().all(|p| p.order.is_some()));
        for plan in json["plans"].as_array_mut().unwrap() {
            plan.as_object_mut().unwrap().remove("order");
        }
        let plans: LocalPlans = serde_json::from_value(json.clone()).unwrap();
        assert!(plans.plans.iter().all(|p| p.order.is_none()));
        assert_eq!(serde_json::to_value(&plans).unwrap(), json);

        // A change names what it needs and nothing else, and an unknown word is refused.
        let json = ex("local.plan_order_change.not_done");
        assert_eq!(json, serde_json::json!({"change": "not_done"}));
        for change in rules::plan_order::PlanChange::ALL {
            let name = format!("local.plan_order_change.{change}");
            let back: LocalPlanOrderChange = serde_json::from_value(ex(&name)).unwrap();
            assert_eq!(back.change.0, *change);
        }
        let later = serde_json::json!({"change": "wait_a_little"});
        assert!(serde_json::from_value::<LocalPlanOrderChange>(later).is_err());
    }

    #[test]
    fn a_rate_limited_answer_says_how_long_to_wait() {
        let e = error(rules::Code::RateLimited);
        let json = serde_json::to_value(&e).unwrap();
        assert_eq!(json["error"]["code"], "rate_limited");
        assert_eq!(json["retry_after_ms"], 35 * 60_000);
        assert_eq!(
            json["error"]["message"],
            "Too many codes were sent to this address. Try again in 35 minutes."
        );
        assert_eq!(e.http_status(), 429);
        assert_eq!(
            rules::limit::retry_after_seconds(rules::Millis(35 * 60_000)),
            2100
        );
        // Every other answer leaves it out.
        let other = serde_json::to_value(error(rules::Code::NotFound)).unwrap();
        assert!(other.get("retry_after_ms").is_none());
    }

    #[test]
    fn the_item_taken_answer_matches_plan_01() {
        let e = error(rules::Code::ItemTaken);
        let json = serde_json::to_value(&e).unwrap();
        assert_eq!(json["error"]["code"], "item_taken");
        assert_eq!(json["current"]["about"], "item");
        assert_eq!(json["current"]["status"], "in_progress");
        assert_eq!(e.http_status(), 409);
    }
}
