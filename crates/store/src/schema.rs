//! The tables (plan 01, 2 and 3), and the views that apply the rules.
//!
//! Tables mirror the server's, with whole milliseconds for times and without people and teams.
//! Every CHECK list of words comes from the `rules` enum ([`rules::sql::check_in`]), so a table
//! and the Rust type can't disagree.
//!
//! The derived states are views whose expressions are the rule texts of `rules::sql`, inlined.
//! They depend on the time, which SQLite views can't take as a parameter, so they are TEMP views
//! made on every connection, reading `now` from a one-row TEMP table that each read sets first
//! ([`crate::Store`] does it). A verdict that depends on time is therefore computed when read,
//! never stored.

use crate::StoreError;
use rules::ClosedList;
use rules::claim::{ClaimState, PathMode};
use rules::item::{Intake, PullRequestState, Source, TrackerState};
use rules::message::SentState;
use rules::project::{FolderGone, PlacedBy, Sending};
use rules::repository::{Home, Overlap, UploadState, Watching};
use rules::session::{Agent, PauseReason, SessionState};
use rules::sql::{
    CLAIM_STATUS, FILE_WORD, ITEM_STATUS, SESSION_STATUS, SESSION_WORD, SHARE_STATUS, check_in,
    inline,
};
use rusqlite::Connection;

/// The schema's version, kept in `PRAGMA user_version`.
pub const VERSION: i64 = 36;

/// The versions the releases of rondun have made, the oldest first: the newest is 0.2.19's. The
/// commit of a release adds [`VERSION`] (docs/owner-steps.md, "Releases"; without it
/// scripts/release-local.sh refuses).
///
/// Every other number is nobody's: two branches can give the same one to different tables, and a
/// store that a build of one of them made looks like the other's by its number. The tables of such
/// a store are compared with those of its version each time it is opened ([`version_of`]). A store
/// that a release made is never asked.
pub const RELEASED: &[i64] = &[7, 8, 9, 10, 11, 14, 21, 24, 25, 26, 27, 35];

/// The [`mark`] of [`VERSION`] and its tables. A store has its own beside its number, in
/// `PRAGMA application_id`, so one that is up to date is told without reading its tables, which
/// every hook would wait for. The test `the_mark_is_of_the_newest_tables` says the new one.
const MARK: i32 = -1_210_265_806;

/// Each version's step from the one before, in order: version `n` is the `n`th. A new version
/// adds its step here and its rows to the test's `ROWS_ADDED_AT`; whoever lands second after
/// another branch's new version takes the next number (the test refuses two of one number).
pub const MIGRATIONS: &[(i64, Step)] = &[
    (1, version_1),
    (2, version_2),
    (3, version_3),
    (4, version_4),
    (5, version_tool_process),
    (6, version_project_files),
    (7, version_plan_items),
    (8, version_teams_and_workspace_access),
    (9, version_tool_heartbeats),
    (10, version_continue),
    (11, version_tests),
    (12, version_loops),
    (13, version_loop_folder),
    (14, version_pilot),
    (15, version_loop_tool_repeats),
    (16, version_claim_path_parts),
    (17, version_save_nudge),
    (18, version_asides),
    (19, version_limit_resets),
    (20, version_share_refused),
    (21, version_moves),
    (22, version_big_files),
    (23, version_fetch_failed),
    (24, version_ask_to_send),
    (25, version_removed_projects),
    (26, version_opencode),
    (27, version_message_deliveries),
    (28, version_session_links),
    (29, version_links_everywhere),
    (30, version_one_project),
    (31, version_settings_words),
    (32, version_waiting_contents),
    (33, version_replaced_sessions),
    (34, version_followed_further),
    (35, version_project_sending),
    (36, version_files_listed_again),
];

/// Reads the files of the team's projects from the first change on, once. When two machines had
/// made a file with one path, the second kept an id of its own for it, and its cursor passed each
/// version the team had of the file: it read as up to date with an old text. Now such a file takes
/// the team's id when its change is read (`project_files`), and those changes are behind the
/// cursor. A file that is up to date stays as it is.
fn version_files_listed_again() -> String {
    format!(
        "UPDATE projects SET cursor = 0 WHERE home = '{}';",
        Home::Team
    )
}

/// Whether what is new in a project goes to its team by itself ([`Sending`]). The projects of an
/// older store do what they did: nothing there says that a repository left its team, and one that a
/// person shared without its repository goes on.
///
/// And an index of what still waits in the outbox, which is asked for every few seconds: the rows
/// that were answered stay, and are most of the table.
fn version_project_sending() -> String {
    format!(
        "
ALTER TABLE projects ADD COLUMN sending TEXT NOT NULL DEFAULT '{by_itself}' {sending};
CREATE INDEX outbox_waiting ON outbox (repository_id, seq) WHERE upload = 'pending';",
        by_itself = Sending::ByItself,
        sending = check_in::<Sending>("sending"),
    )
}

/// What waits for a person's yes as `not_shared` (`rules::project_file::HeldBack`), by its content,
/// so that it waits under every name. An empty file isn't in it: it tells nobody anything, and any
/// new file is empty at first.
///
/// A store of version 30 or 31 can have files that wait already. What was saved in them, and never
/// sent, waits from now on.
///
/// And `session_links.sent_plan`: a link names its plan to the team once the team has the file, so
/// one that waits is named later (`team_links::queue`).
fn version_waiting_contents() -> String {
    "
CREATE TABLE waiting_contents (
  project_id TEXT NOT NULL REFERENCES projects ON DELETE CASCADE ON UPDATE CASCADE,
  size INTEGER NOT NULL CHECK (size > 0),
  -- Null for a big file that was never read: only its size is known.
  sha256 TEXT CHECK (length(sha256) > 0)
) STRICT;
CREATE UNIQUE INDEX waiting_contents_once
  ON waiting_contents (project_id, size, coalesce(sha256, ''));
INSERT INTO waiting_contents (project_id, size, sha256)
  SELECT f.project_id, v.size, v.sha256
    FROM project_file_versions v JOIN project_files f ON f.id = v.file_id
   WHERE f.held = 'not_shared' AND v.sha256 IS NOT NULL AND v.size > 0
     AND v.server_version IS NULL
  UNION
  SELECT project_id, disk_size, disk_sha256 FROM project_files
   WHERE held = 'not_shared' AND disk = 'present' AND disk_size > 0;
-- The plan last queued for the team server with the link. NULL: none.
ALTER TABLE session_links ADD COLUMN sent_plan TEXT;
"
    .to_owned()
}

/// What is known of messages to sessions that are over (`rules::message::way`):
///
/// - `successors`: which session took over the work of another, from the team server's takeovers.
///   Those this machine takes part in are in `takeovers` too;
/// - `sent_messages`: the messages that this machine follows until a session hears them or their
///   sender is told (`rules::message::SentState`), and what the sender is still to be told;
/// - `message_deliveries.for_session`: the session a message was for, when it is given to the one
///   that goes on with its work.
///
/// Messages from before this step aren't followed: nothing says to whom they were sent.
fn version_replaced_sessions() -> String {
    format!(
        r#"
CREATE TABLE successors (
  -- Any of the team's sessions, so none of them need be in `sessions`.
  session_id TEXT PRIMARY KEY,
  repository_id TEXT NOT NULL REFERENCES repositories ON DELETE CASCADE,
  to_session TEXT NOT NULL,
  CHECK (to_session <> session_id)
) STRICT;
CREATE TABLE sent_messages (
  -- As its sender sent it.
  id TEXT PRIMARY KEY,
  -- What it and every notice that passes it on have in common (`rules::message::message_key`): a
  -- message is followed once.
  key TEXT NOT NULL UNIQUE,
  repository_id TEXT NOT NULL REFERENCES repositories ON DELETE CASCADE,
  why TEXT NOT NULL {why},
  kind TEXT NOT NULL {kind},
  from_session TEXT,
  -- Who sent it, as what passes it on says it.
  from_whom TEXT,
  -- The session its sender named, and the one it was sent to: another one when the first was
  -- replaced by then. None of them: it is to an item or to everyone.
  named TEXT,
  first_to TEXT,
  state TEXT NOT NULL {state},
  -- The message that is with the team server now, and to whom: this one, or the notice that
  -- passes it on.
  under_id TEXT NOT NULL UNIQUE,
  to_session TEXT,
  -- Its own text, until nothing more is to be done.
  body TEXT,
  -- When the team server took it, by this machine's clock, and the feed number of the board's
  -- copy by then: a later copy knows it.
  sent_at INTEGER,
  taken_seq INTEGER,
  done_at INTEGER,
  -- What the session that sent it is to be told, until a hook gave it to that one's agent or to
  -- the one that goes on with its work.
  line TEXT,
  CHECK ((first_to IS NOT NULL) = (named IS NOT NULL)),
  CHECK ((to_session IS NOT NULL) = (named IS NOT NULL)),
  CHECK (named IS NOT NULL OR (why = 'sent' AND under_id = id)),
  CHECK ((body IS NOT NULL) = (state IN ('queued', 'under_way'))),
  CHECK ((sent_at IS NOT NULL) = (state = 'under_way')),
  CHECK ((taken_seq IS NOT NULL) = (state = 'under_way')),
  CHECK ((done_at IS NOT NULL) = (state IN ('heard', 'not_arrived', 'told'))),
  -- Only a session of this machine is told, and it always is when its message didn't arrive.
  CHECK (line IS NULL OR (why = 'sent' AND from_session IS NOT NULL)),
  CHECK (state <> 'not_arrived' OR line IS NOT NULL OR why = 'found' OR from_session IS NULL),
  CHECK (state <> 'told' OR (line IS NULL AND why = 'sent' AND from_session IS NOT NULL))
) STRICT;
CREATE INDEX sent_messages_under_way ON sent_messages (repository_id) WHERE state = 'under_way';
-- Looked at by every hook event.
CREATE INDEX sent_messages_to_tell ON sent_messages (repository_id) WHERE line IS NOT NULL;
ALTER TABLE message_deliveries ADD COLUMN for_session TEXT
  CHECK (for_session IS NULL OR for_session <> session_id);
"#,
        why = check_in::<rules::message::Followed>("why"),
        kind = check_in::<rules::message::MessageKind>("kind"),
        // The words of this step's day: the next one makes the table again, with today's.
        state = "CHECK (state IN ('queued','under_way','heard','not_arrived','told'))",
    )
}

/// `sent_messages` made again, for messages that are followed further after their sender was told
/// that nobody heard them (`rules::message::SentState::given_up`): such a row keeps the text and
/// what a followed one has. And a machine that finds a message with a later session on its way than
/// the one it follows it from follows it from there too (`since`).
///
/// A row of version 33 that was given up has no text any more, so it can't be followed further: it
/// becomes `refused`, and what its sender is still to be told stays.
///
/// And `successors` made again with when this machine learned of each
/// (`rules::message::others_may_pass_on`). Those of version 33 count as known for long.
fn version_followed_further() -> String {
    let columns = "id, key, repository_id, why, kind, from_session, from_whom, named, first_to, \
        under_id, to_session, body, sent_at, taken_seq, done_at, line";
    format!(
        r#"
CREATE TABLE sent_messages_34 (
  row INTEGER PRIMARY KEY,
  -- As its sender sent it.
  id TEXT NOT NULL,
  -- What it and every notice that passes it on have in common (`rules::message::message_key`).
  key TEXT NOT NULL,
  repository_id TEXT NOT NULL REFERENCES repositories ON DELETE CASCADE,
  why TEXT NOT NULL {why},
  kind TEXT NOT NULL {kind},
  from_session TEXT,
  -- Who sent it, as what passes it on says it.
  from_whom TEXT,
  -- The session its sender named, and the one it was sent to: another one when the first was
  -- replaced by then. None of them: it is to an item or to everyone.
  named TEXT,
  first_to TEXT,
  -- The session this machine follows it from: the one it was sent to, or one it was found with
  -- when nothing here says how it got there.
  since TEXT,
  state TEXT NOT NULL {state},
  -- The message that is with the team server now, and to whom: this one, or the notice that
  -- passes it on.
  under_id TEXT NOT NULL,
  to_session TEXT,
  -- Its own text, until nothing more is to be done.
  body TEXT,
  -- When the team server took it, by this machine's clock, and the feed number of the board's
  -- copy by then: a later copy knows it.
  sent_at INTEGER,
  taken_seq INTEGER,
  -- When it was heard, refused or given up. It is forgotten a while after that.
  done_at INTEGER,
  -- What the session that sent it is to be told, until a hook gave it to that one's agent or to
  -- the one that goes on with its work.
  line TEXT,
  CHECK ((first_to IS NOT NULL) = (named IS NOT NULL)),
  CHECK ((since IS NOT NULL) = (named IS NOT NULL)),
  CHECK (why = 'found' OR since IS first_to),
  CHECK ((to_session IS NOT NULL) = (named IS NOT NULL)),
  CHECK (named IS NOT NULL OR (why = 'sent' AND under_id = id)),
  CHECK ((body IS NULL) = (state IN ({done}))),
  CHECK ((sent_at IS NOT NULL) = (state IN ({followed}))),
  CHECK ((taken_seq IS NOT NULL) = (state IN ({followed}))),
  CHECK ((done_at IS NOT NULL) = (state IN ({done}) OR state IN ({given_up}))),
  -- Only a session of this machine is told, and it always is when its message didn't arrive.
  CHECK (line IS NULL OR (why = 'sent' AND from_session IS NOT NULL)),
  CHECK (state <> 'not_arrived' OR line IS NOT NULL OR why = 'found' OR from_session IS NULL),
  CHECK (state <> 'told' OR (line IS NULL AND why = 'sent' AND from_session IS NOT NULL))
) STRICT;
INSERT INTO sent_messages_34 (state, since, {columns})
  SELECT CASE WHEN state IN ({given_up}) THEN '{refused}' ELSE state END, first_to, {columns}
    FROM sent_messages ORDER BY rowid;
DROP TABLE sent_messages;
ALTER TABLE sent_messages_34 RENAME TO sent_messages;
-- Followed once from each session.
CREATE UNIQUE INDEX sent_messages_once ON sent_messages (key, ifnull(since, ''));
CREATE INDEX sent_messages_under ON sent_messages (under_id);
CREATE INDEX sent_messages_followed ON sent_messages (repository_id) WHERE body IS NOT NULL;
-- Looked at by every hook event.
CREATE INDEX sent_messages_to_tell ON sent_messages (repository_id) WHERE line IS NOT NULL;
CREATE TABLE successors_34 (
  -- Any of the team's sessions, so none of them need be in `sessions`.
  session_id TEXT PRIMARY KEY,
  repository_id TEXT NOT NULL REFERENCES repositories ON DELETE CASCADE,
  to_session TEXT NOT NULL,
  -- When this machine learned it, by its own clock.
  known_at INTEGER NOT NULL,
  CHECK (to_session <> session_id)
) STRICT;
INSERT INTO successors_34 (session_id, repository_id, to_session, known_at)
  SELECT session_id, repository_id, to_session, 0 FROM successors;
DROP TABLE successors;
ALTER TABLE successors_34 RENAME TO successors;
"#,
        why = check_in::<rules::message::Followed>("why"),
        kind = check_in::<rules::message::MessageKind>("kind"),
        state = check_in::<SentState>("state"),
        done = crate::sent::states(SentState::is_done),
        followed = crate::sent::states(SentState::is_followed),
        given_up = crate::sent::states(SentState::given_up),
        refused = SentState::Refused,
    )
}

/// `machine_settings` made again as it is since version 29, for its CHECKs to list the words of
/// today. One from before OpenCode could be chosen (releases 0.1.11 to 0.2.16) kept the words of its
/// day, and refused "Continue with OpenCode".
fn version_settings_words() -> String {
    use rules::settings::{
        ContinueWith, LinkQuestions, NewRepositories, PilotPhase, ShareCounts, TeamFeatures,
    };
    let columns = "id, continue_with, team_features, share_counts, pilot_phase, version, \
        pilot_id, new_repositories, link_questions";
    format!(
        r#"
CREATE TABLE machine_settings_31 (
  id INTEGER PRIMARY KEY CHECK (id = 1),
  continue_with TEXT NOT NULL {tool},
  team_features TEXT NOT NULL {team},
  share_counts TEXT NOT NULL {share},
  pilot_phase TEXT NOT NULL {phase},
  version INTEGER NOT NULL CHECK (version >= 0),
  pilot_id TEXT CHECK (pilot_id IS NULL OR length(pilot_id) = 36),
  new_repositories TEXT NOT NULL DEFAULT '{default}' {new},
  link_questions TEXT NOT NULL DEFAULT '{asks}' {asking},
  CHECK (pilot_id IS NOT NULL OR (share_counts = 'off' AND pilot_phase = 'none'))
) STRICT;
INSERT INTO machine_settings_31 ({columns}) SELECT {columns} FROM machine_settings;
DROP TABLE machine_settings;
ALTER TABLE machine_settings_31 RENAME TO machine_settings;
"#,
        tool = check_in::<ContinueWith>("continue_with"),
        team = check_in::<TeamFeatures>("team_features"),
        share = check_in::<ShareCounts>("share_counts"),
        phase = check_in::<PilotPhase>("pilot_phase"),
        default = NewRepositories::default(),
        new = check_in::<NewRepositories>("new_repositories"),
        asks = LinkQuestions::default(),
        asking = check_in::<LinkQuestions>("link_questions"),
    )
}

/// What one repository needs to be in one project on this machine:
///
/// - who put it into its project, and when (`placed_by`, `placed_at`);
/// - `left_projects`: a project whose files are not where its repository is. The repository left it
///   (`now_in` is null: where it is now is what `project_repositories` says), or it stays in it
///   because a person chose it, and its team has it in `now_in` (`rules::project::Elsewhere`).
///   Files that are only on this machine stay here until a person shares them;
/// - `gone_folders`: a folder name that was a project's and is none's now
///   (`rules::project::FolderGone`): with the project it joined, or, for one that was cleared, with
///   a repository that had left it. That one is known as long as the repository is;
/// - `project_files` made again for the word `not_shared` (`rules::project_file::HeldBack`);
/// - `repositories.became`: the same repository under its address, for one rondun first saw before
///   it had any (`path:…`), and `checkouts.git_made_at`, by which that is found out.
///
/// A program from before this step that still has the store open goes on writing: what it puts
/// into a project counts as `unknown`.
fn version_one_project() -> String {
    format!(
        r#"
ALTER TABLE project_repositories ADD COLUMN placed_by TEXT NOT NULL DEFAULT '{unknown}' {placed_by};
ALTER TABLE project_repositories ADD COLUMN placed_at INTEGER NOT NULL DEFAULT 0;
-- `ON UPDATE`: a project that joins its team can take another id.
CREATE TABLE left_projects (
  repository_id TEXT NOT NULL REFERENCES repositories ON DELETE CASCADE,
  project_id TEXT NOT NULL REFERENCES projects ON DELETE CASCADE ON UPDATE CASCADE,
  -- Only for a repository that stays: the project its team has it in.
  now_in TEXT REFERENCES projects ON DELETE CASCADE ON UPDATE CASCADE,
  PRIMARY KEY (repository_id, project_id),
  CHECK (project_id <> now_in)
) STRICT;
CREATE INDEX left_projects_project ON left_projects (project_id);
CREATE INDEX left_projects_now_in ON left_projects (now_in);
CREATE TABLE gone_folders (
  folder TEXT PRIMARY KEY CHECK (length(folder) > 0),
  how TEXT NOT NULL {how},
  -- The project it became part of. When that one goes, the store makes the row `cleared` first.
  project_id TEXT REFERENCES projects ON DELETE CASCADE ON UPDATE CASCADE,
  -- A repository that had left its project. The name stays taken when that one is forgotten.
  repository_id TEXT REFERENCES repositories ON DELETE SET NULL,
  CHECK ((how = '{joined}') = (project_id IS NOT NULL)),
  CHECK (how = '{cleared}' OR repository_id IS NULL)
) STRICT;
CREATE INDEX gone_folders_project ON gone_folders (project_id);
ALTER TABLE checkouts ADD COLUMN git_made_at INTEGER;
ALTER TABLE repositories ADD COLUMN became TEXT REFERENCES repositories ON DELETE SET NULL
  CHECK (became IS NULL OR became <> id);
CREATE INDEX repositories_became ON repositories (became) WHERE became IS NOT NULL;
{files}"#,
        unknown = PlacedBy::Unknown,
        placed_by = check_in::<PlacedBy>("placed_by"),
        how = check_in::<FolderGone>("how"),
        joined = FolderGone::Joined,
        cleared = FolderGone::Cleared,
        files = project_files_again("project_files_30"),
    )
}

/// Links between two repositories, of stops of the past, and with other people and machines
/// (`rules::session_link`):
///
/// - the machine setting `link_questions` (`rules::settings::LinkQuestions`);
/// - `earlier_stops`: a stop the session worked past since, once for each session that worked
///   meanwhile. The marks of a session are only its last ones, so this is written with the prompt
///   that ends the stop;
/// - `session_links.back_at`: a link of such a stop, and when its session worked again;
/// - `session_links.sent`: what the team server was last told of a link;
/// - `team_links`: the links with a session that is not this machine's;
/// - `machine.person_id`: who is signed in here.
fn version_links_everywhere() -> String {
    use rules::session_link::LinkState;
    use rules::settings::LinkQuestions;
    format!(
        r#"
ALTER TABLE machine_settings ADD COLUMN link_questions TEXT NOT NULL DEFAULT '{asks}' {asking};

CREATE TABLE earlier_stops (
  session_id TEXT NOT NULL REFERENCES sessions ON DELETE CASCADE,
  -- Its mark when it stopped, and the time of that work.
  mark INTEGER NOT NULL,
  at INTEGER NOT NULL,
  -- The prompt that ended the stop.
  back_mark INTEGER NOT NULL,
  back_at INTEGER NOT NULL,
  -- A session that worked meanwhile, with its mark when the prompt came, and the time of that.
  other_session TEXT NOT NULL REFERENCES sessions ON DELETE CASCADE,
  other_mark INTEGER NOT NULL,
  other_at INTEGER NOT NULL,
  PRIMARY KEY (session_id, mark, other_session),
  CHECK (session_id <> other_session),
  CHECK (mark < other_mark AND other_mark <= back_mark)
) STRICT;
CREATE INDEX earlier_stops_other ON earlier_stops (other_session);

-- For a link of an earlier stop: when from_session worked again. Its to_mark is the other
-- session's from before that, so the link is never current.
ALTER TABLE session_links ADD COLUMN back_at INTEGER;
-- The state last queued for the team server. NULL: it was told nothing of this link.
ALTER TABLE session_links ADD COLUMN sent TEXT {sent};

-- The links with an end that is not a session of this machine, as the team's boards list them,
-- and those made here that wait to be sent. Times, not marks: two machines have two clocks.
CREATE TABLE team_links (
  -- The repository here whose team lists it.
  repository_id TEXT NOT NULL REFERENCES repositories ON DELETE CASCADE,
  from_session TEXT NOT NULL,
  to_session TEXT NOT NULL,
  -- The last work of from_session, and of to_session when the person said it.
  from_at INTEGER NOT NULL,
  to_at INTEGER NOT NULL,
  state TEXT NOT NULL {state},
  -- When the person said it.
  at INTEGER NOT NULL,
  -- The link as the board shows it (`api::views::SessionLink`).
  view TEXT NOT NULL CHECK (json_valid(view)),
  -- As in session_links.
  sent TEXT {sent},
  PRIMARY KEY (repository_id, from_session, from_at, to_session)
) STRICT;
CREATE INDEX team_links_from ON team_links (from_session);

-- The person signed in on this machine, as `GET /v0/me` named them: their sessions on other
-- machines are theirs to link. NULL while nobody is.
ALTER TABLE machine ADD COLUMN person_id TEXT;
"#,
        asks = LinkQuestions::default().as_str(),
        asking = check_in::<LinkQuestions>("link_questions"),
        state = check_in::<LinkState>("state"),
        sent = check_in_or_null::<LinkState>("sent"),
    )
}

/// Links between sessions (`rules::session_link`):
/// - a session's mark, its last event that shows work. Empty in a row from before: its last
///   event stands in, until its next one;
/// - the first time a session opened or wrote a project file, beside the last one; empty in a
///   row from before;
/// - `session_links`: what the person said about a pair, for one mark of the session that
///   stopped.
fn version_session_links() -> String {
    use rules::session_link::LinkState;
    format!(
        r#"
ALTER TABLE sessions ADD COLUMN worked_seq INTEGER;
ALTER TABLE sessions ADD COLUMN worked_at INTEGER;
ALTER TABLE session_project_access ADD COLUMN first_at INTEGER;

CREATE TABLE session_links (
  from_session TEXT NOT NULL REFERENCES sessions ON DELETE CASCADE,
  -- The mark of from_session it belongs to, and its time.
  from_mark INTEGER NOT NULL,
  from_at INTEGER NOT NULL,
  to_session TEXT NOT NULL REFERENCES sessions ON DELETE CASCADE,
  -- The mark of to_session when the person said it.
  to_mark INTEGER NOT NULL,
  state TEXT NOT NULL {state},
  plan_file TEXT REFERENCES project_files ON DELETE SET NULL,
  at INTEGER NOT NULL,
  PRIMARY KEY (from_session, from_mark, to_session),
  CHECK (from_session <> to_session),
  CHECK (state <> '{linked}' OR to_mark > from_mark)
) STRICT;
CREATE UNIQUE INDEX session_links_one ON session_links (from_session, from_mark)
  WHERE state = '{linked}';
CREATE INDEX session_links_to ON session_links (to_session);
CREATE INDEX session_links_plan ON session_links (plan_file) WHERE plan_file IS NOT NULL;
"#,
        state = check_in::<LinkState>("state"),
        linked = LinkState::Linked.as_str(),
    )
}

/// Messages on their way to this machine's agents (`rules::message::DeliveryState`), and the
/// feed number they were last read at. A store from before reads them at its next round.
fn version_message_deliveries() -> String {
    format!(
        r#"
CREATE TABLE message_deliveries (
  session_id TEXT NOT NULL REFERENCES sessions ON DELETE CASCADE,
  message_id TEXT NOT NULL,
  state TEXT NOT NULL {state},
  -- The message as the team server listed it (`api::views::MessageView`), until it is given.
  view TEXT,
  -- While a hook prints it: until when no other hook takes it.
  giving_until INTEGER,
  -- When the message was sent, by the server's clock: the oldest is given first.
  sent_at INTEGER NOT NULL,
  given_at INTEGER,
  PRIMARY KEY (session_id, message_id),
  CHECK ((view IS NOT NULL) = (state IN ('waiting', 'giving'))),
  CHECK ((giving_until IS NOT NULL) = (state = 'giving')),
  CHECK ((given_at IS NOT NULL) = (state IN ('given', 'reported')))
) STRICT;
-- What waits, and what is to be reported: few rows, asked for at every prompt.
CREATE INDEX message_deliveries_open ON message_deliveries (session_id)
  WHERE state <> 'reported';
-- The feed number the messages were last read at, and the time of that answer by the server's
-- clock, so an older answer that comes late is left aside.
ALTER TABLE team_copies ADD COLUMN messages_seq INTEGER NOT NULL DEFAULT -1;
ALTER TABLE team_copies ADD COLUMN messages_as_of INTEGER NOT NULL DEFAULT 0;
"#,
        state = check_in::<rules::message::DeliveryState>("state"),
    )
}

// SQLite cannot widen a CHECK in place. These four tables have no incoming
// references. Recreate their indexes with the original definitions after the
// old tables have been renamed. Sessions have incoming references, so use
// the existing copy-and-swap migration for them.
fn version_opencode() -> String {
    rebuild_sessions(26)
        + r#"
DROP INDEX setup_one_live;
DROP INDEX launches_one_active;
ALTER TABLE setup_changes RENAME TO old_setup_changes;
ALTER TABLE launches RENAME TO old_launches;
ALTER TABLE fence_probes RENAME TO old_fence_probes;
ALTER TABLE tool_heartbeats RENAME TO old_tool_heartbeats;
"# + &setup_table()
        + &launch_tables()
        + &version_tool_heartbeats()
        + r#"
INSERT INTO setup_changes SELECT * FROM old_setup_changes;
INSERT INTO launches SELECT * FROM old_launches;
INSERT INTO fence_probes SELECT * FROM old_fence_probes;
INSERT INTO tool_heartbeats SELECT * FROM old_tool_heartbeats;
DROP TABLE old_setup_changes;
DROP TABLE old_launches;
DROP TABLE old_fence_probes;
DROP TABLE old_tool_heartbeats;
"#
}

fn version_removed_projects() -> String {
    "CREATE TABLE removed_projects (id TEXT PRIMARY KEY NOT NULL);".to_owned()
}

/// Tool-call repetition digests on `loop_watch`, clearing any stale `NoChange` warnings left by
/// earlier versions (warned rows with neither failing-test nor command repeats).
fn version_loop_tool_repeats() -> String {
    r#"
ALTER TABLE loop_watch ADD COLUMN tool_fingerprint BLOB CHECK(length(tool_fingerprint)=32);
ALTER TABLE loop_watch ADD COLUMN tool_repeats INTEGER NOT NULL DEFAULT 0 CHECK(tool_repeats>=0);
UPDATE loop_watch
   SET state = 'clear', warned_at = NULL
 WHERE state = 'warned'
   AND failing_repeats = 0
   AND command_repeats = 0;
"#
    .to_owned()
}

/// Where new repositories go and moves between homes (`rules::moves`):
///
/// - the machine setting `new_repositories` (`rules::settings::NewRepositories`);
/// - `repositories.placing`: 1 for a repository rondun saw for the first time, until the core
///   took `rules::moves::new_repository_step` for it. Rows from before this version are 0:
///   only a repository new from now on is placed;
/// - `repositories.team_copy`: one of the person's teams has this repository (an
///   `api::views::TeamCopy`, as JSON), for the card `rules::attention::Card::TeamHasIt`, and
///   `team_copy_answer`, the person's answer (`rules::attention::TeamCopyAnswer`): once set,
///   the card is not asked again;
/// - `moves` and `move_repositories`: a move of repositories from the person's own workspace
///   to a team, sent as `PUT …/moves/{move}` with its id, its upload state moved by
///   `rules::repository::upload_step`; a refused one keeps the server's answer;
/// - `join_sessions`: the past sessions of a repository when its join started, and whether the
///   join carried each one (the server took it). Checkpoints of a session left behind are never
///   sent;
/// - `teams.cloud`: the team's cloud as `GET /v0/me` said it (`api::views::CloudView`, JSON);
/// - `asides` again with the cards of today in its check, so the card
///   `rules::attention::Card::TeamHasIt` can be put aside in a store made before it existed.
fn version_moves() -> String {
    use rules::attention::TeamCopyAnswer;
    use rules::moves::MoveHistory;
    use rules::settings::NewRepositories;
    let refused = UploadState::Refused.as_str();
    format!(
        r#"
ALTER TABLE machine_settings ADD COLUMN new_repositories TEXT NOT NULL DEFAULT '{default}'
  {setting};
ALTER TABLE repositories ADD COLUMN placing INTEGER NOT NULL DEFAULT 0
  CHECK (placing IN (0, 1));
ALTER TABLE repositories ADD COLUMN team_copy TEXT
  CHECK (team_copy IS NULL OR json_valid(team_copy));
ALTER TABLE repositories ADD COLUMN team_copy_answer TEXT {answer};
ALTER TABLE teams ADD COLUMN cloud TEXT CHECK (cloud IS NULL OR json_valid(cloud));

CREATE TABLE moves (
  id TEXT PRIMARY KEY,
  from_team TEXT NOT NULL CHECK (length(from_team) > 0),
  to_team TEXT NOT NULL CHECK (length(to_team) > 0 AND to_team <> from_team),
  history TEXT NOT NULL {history},
  -- New names for projects whose name the target has: `api::requests::ProjectName`, JSON.
  project_names TEXT NOT NULL DEFAULT '[]' CHECK (json_valid(project_names)),
  upload TEXT NOT NULL DEFAULT 'pending' {upload},
  -- The server's refusal (`api::ErrorBody`, JSON).
  answer TEXT CHECK (answer IS NULL OR json_valid(answer)),
  at INTEGER NOT NULL,
  settled_at INTEGER,
  CHECK ((upload = '{refused}') = (answer IS NOT NULL))
) STRICT;

CREATE TABLE move_repositories (
  move_id TEXT NOT NULL REFERENCES moves ON DELETE CASCADE,
  repository_id TEXT NOT NULL REFERENCES repositories ON DELETE CASCADE,
  PRIMARY KEY (move_id, repository_id)
) STRICT;
CREATE INDEX move_repositories_repository ON move_repositories (repository_id);

CREATE TABLE join_sessions (
  session_id TEXT PRIMARY KEY REFERENCES sessions ON DELETE CASCADE,
  repository_id TEXT NOT NULL REFERENCES repositories ON DELETE CASCADE,
  carried INTEGER NOT NULL CHECK (carried IN (0, 1))
) STRICT;

CREATE TABLE asides_now (
    card TEXT NOT NULL {card},
    subject TEXT NOT NULL CHECK (subject <> ''),
    mark TEXT NOT NULL,
    until INTEGER,
    at INTEGER NOT NULL,
    PRIMARY KEY (card, subject)
);
INSERT INTO asides_now (card, subject, mark, until, at)
  SELECT card, subject, mark, until, at FROM asides;
DROP TABLE asides;
ALTER TABLE asides_now RENAME TO asides;
"#,
        card = check_in::<rules::attention::Card>("card"),
        default = NewRepositories::default().as_str(),
        setting = check_in::<NewRepositories>("new_repositories"),
        answer = check_in_or_null::<TeamCopyAnswer>("team_copy_answer"),
        history = check_in::<MoveHistory>("history"),
        upload = check_in::<UploadState>("upload"),
    )
}

/// A big file changed in a sandbox waits, unread, as `ask_to_send` (`rules::project_file::
/// HeldBack::AskToSend`). `project_files` is made again for its CHECKs: `held` lists the words
/// of today, and a file present without a hash may be held as `ask_to_send` too.
fn version_ask_to_send() -> String {
    project_files_again("project_files_24")
}

/// Makes `project_files` again, as it is since version 24, with the words of today in its CHECKs.
/// `new`: its name while the rows are copied.
fn project_files_again(new: &str) -> String {
    use rules::project_file::{FileSync, HeldBack, Place};
    use rules::project_media::{FileKind, PreviewState};
    use rules::project_presence::{FetchFailure, Presence};
    let columns = "id, project_id, path, path_key, personal, disk, disk_sha256, disk_size, \
        disk_mtime_ns, executable, base_version, base_sha256, base_deleted, head_version, \
        head_deleted, head_sha256, sync, held, answer, write_id, write_sha256, write_base, \
        write_executable, conflict_of, plan_of_session, changed_at, plan_item, plan_item_sha256, \
        presence, head_size, head_place, head_kind, head_media_type, head_facts, head_preview, \
        write_size, fetch_failed, fetch_failed_version";
    format!(
        r#"
CREATE TABLE {new} (
  id TEXT PRIMARY KEY,
  project_id TEXT NOT NULL REFERENCES projects ON DELETE CASCADE,
  path TEXT NOT NULL CHECK (length(path) > 0),
  path_key TEXT NOT NULL,
  personal INTEGER NOT NULL CHECK (personal IN (0, 1)),
  -- What the last scan found on disk. A file over 1 MiB is read too (its bytes are not kept);
  -- only one held back unread is present without a hash.
  disk TEXT NOT NULL CHECK (disk IN ('present','gone')),
  disk_sha256 TEXT, disk_size INTEGER, disk_mtime_ns INTEGER,
  executable INTEGER NOT NULL DEFAULT 0 CHECK (executable IN (0, 1)),
  base_version INTEGER NOT NULL DEFAULT 0 CHECK (base_version >= 0),
  base_sha256 TEXT,
  base_deleted INTEGER NOT NULL DEFAULT 0 CHECK (base_deleted IN (0, 1)),
  head_version INTEGER NOT NULL DEFAULT 0 CHECK (head_version >= base_version),
  head_deleted INTEGER NOT NULL DEFAULT 0 CHECK (head_deleted IN (0, 1)),
  head_sha256 TEXT,
  sync TEXT NOT NULL DEFAULT '{pending}' {sync},
  held TEXT {held},
  answer TEXT CHECK (answer IS NULL OR json_valid(answer)),
  write_id TEXT, write_sha256 TEXT, write_base INTEGER, write_executable INTEGER
    CHECK (write_executable IS NULL OR write_executable IN (0, 1)),
  conflict_of TEXT,
  plan_of_session TEXT UNIQUE,
  changed_at INTEGER NOT NULL,
  plan_item TEXT,
  plan_item_sha256 TEXT CHECK (plan_item_sha256 IS NOT NULL OR plan_item IS NULL),
  -- For a file whose newest version is in the bucket: whether it is in the folder.
  presence TEXT {presence},
  -- What the team's newest version is, as the server said.
  head_size INTEGER CHECK (head_size IS NULL OR head_size >= 0),
  head_place TEXT {place},
  head_kind TEXT {kind},
  head_media_type TEXT,
  head_facts TEXT CHECK (head_facts IS NULL OR json_valid(head_facts)),
  head_preview TEXT {preview},
  -- The size a claimed write of a big file sends.
  write_size INTEGER CHECK (write_size IS NULL OR write_size >= 0),
  -- The version whose fetch failed for good, and why.
  fetch_failed TEXT {why},
  fetch_failed_version INTEGER CHECK (fetch_failed_version IS NULL OR fetch_failed_version > 0)
    CHECK ((fetch_failed_version IS NULL) = (fetch_failed IS NULL)),
  CHECK (personal = (path_key LIKE 'personal/%')),
  CHECK (disk = 'present' OR disk_sha256 IS NULL),
  CHECK (disk = 'gone' OR disk_sha256 IS NOT NULL
         OR held IN ('{too_large}','{over_top}','{ask_to_send}','{not_shared}')),
  CHECK ((sync = '{held_back}') = (held IS NOT NULL)),
  CHECK ((sync IN ('{refused}','{conflict}')) = (answer IS NOT NULL)),
  CHECK (base_version > 0 OR base_deleted = 0),
  CHECK ((base_version = 0 OR base_deleted = 1) = (base_sha256 IS NULL)),
  -- Up to date: gone with its base a delete, a file the team has that never was here, or a big
  -- file not in the folder (its base is the team's newest); or on disk exactly as its base.
  CHECK (sync <> '{synced}' OR (disk = 'gone' AND (base_deleted = 1 OR base_version = 0
           OR coalesce(presence IN ('{not_here}','{coming}'), 0)))
         OR (disk = 'present' AND disk_sha256 = base_sha256)),
  CHECK ((head_version = 0 OR head_deleted = 1) = (head_sha256 IS NULL)),
  CHECK (head_version > 0 OR head_deleted = 0),
  CHECK ((write_id IS NULL) = (write_base IS NULL)),
  CHECK ((write_id IS NULL) = (write_executable IS NULL)),
  CHECK (write_id IS NOT NULL OR write_sha256 IS NULL),
  CHECK (write_id IS NOT NULL OR write_size IS NULL),
  CHECK (sync <> '{conflict}' OR write_id IS NOT NULL),
  -- Only a file whose newest version is in the bucket has a presence, and one that is not in
  -- the folder is not on disk.
  CHECK (presence IS NULL OR head_place = '{bucket}'),
  CHECK (presence IS NULL OR presence NOT IN ('{not_here}','{coming}') OR disk = 'gone')
) STRICT;
INSERT INTO {new} ({columns}) SELECT {columns} FROM project_files;
DROP TABLE project_files;
ALTER TABLE {new} RENAME TO project_files;
CREATE UNIQUE INDEX project_files_path ON project_files (project_id, path_key)
  WHERE disk = 'present' AND (held IS NULL OR held <> '{bad_name}');
CREATE INDEX project_files_sync ON project_files (project_id, sync);
CREATE UNIQUE INDEX project_files_write ON project_files (write_id) WHERE write_id IS NOT NULL;
CREATE INDEX project_files_plan_item ON project_files (project_id, plan_item)
  WHERE plan_item IS NOT NULL;
"#,
        pending = FileSync::Pending.as_str(),
        sync = check_in::<FileSync>("sync"),
        held = check_in_or_null::<HeldBack>("held"),
        presence = check_in_or_null::<Presence>("presence"),
        place = check_in_or_null::<Place>("head_place"),
        kind = check_in_or_null::<FileKind>("head_kind"),
        preview = check_in_or_null::<PreviewState>("head_preview"),
        why = check_in_or_null::<FetchFailure>("fetch_failed"),
        too_large = HeldBack::TooLarge.as_str(),
        over_top = HeldBack::OverTop.as_str(),
        ask_to_send = HeldBack::AskToSend.as_str(),
        not_shared = HeldBack::NotShared.as_str(),
        bad_name = HeldBack::BadName.as_str(),
        held_back = FileSync::HeldBack.as_str(),
        refused = FileSync::Refused.as_str(),
        conflict = FileSync::Conflict.as_str(),
        synced = FileSync::Synced.as_str(),
        not_here = Presence::NotHere.as_str(),
        coming = Presence::Coming.as_str(),
        bucket = Place::Bucket.as_str(),
    )
}

/// A version of a big file whose fetch failed for good (`rules::project_presence::FetchFailure`):
/// why, and which version. It isn't fetched by itself again until a newer one comes.
fn version_fetch_failed() -> String {
    format!(
        r#"
ALTER TABLE project_files ADD COLUMN fetch_failed TEXT {why};
ALTER TABLE project_files ADD COLUMN fetch_failed_version INTEGER
  CHECK ((fetch_failed_version IS NULL) = (fetch_failed IS NULL))
  CHECK (fetch_failed_version IS NULL OR fetch_failed_version > 0);
"#,
        why = check_in_or_null::<rules::project_presence::FetchFailure>("fetch_failed"),
    )
}

/// Big project files (`rules::project_upload`, `rules::project_media`,
/// `rules::project_presence`). `project_files` is made again, because SQLite can't change a
/// CHECK in place:
///
/// - `held` lists the words of today, `over_top` among them, whatever the store was made with;
/// - a file over 1 MiB is read now (its SHA-256 is kept, its bytes are not): only one held back
///   as `too_large` (a server without a bucket, or a store from before) or `over_top` is present
///   without a hash;
/// - `presence`: for a file whose newest version is in the bucket, whether it is in the folder
///   (`rules::project_presence::Presence`, moved only by `presence_step`). A file `not_here` or
///   `coming` is not on disk, and is up to date with the team: its base is the team's newest;
/// - `head_size`, `head_place`, `head_kind`, `head_media_type`, `head_facts`, `head_preview`:
///   what the team's newest version is, as the server said;
/// - `write_size`: the size a claimed write of a big file sends; its `write_id` is the upload's
///   id, kept until the upload ends, so a crash resumes the same upload.
///
/// Also `projects.bucket` (the team server of the project keeps big files: its `ProjectView`
/// has `bucket`), `file_transfers` (the bytes of a big file going now, for the screens) and
/// `files_settings` ("fetch by itself up to", with its version).
fn version_big_files() -> String {
    use rules::project_file::{FileSync, HeldBack, Place};
    use rules::project_media::{FileKind, PreviewState};
    use rules::project_presence::{
        FETCH_UP_TO_DEFAULT, FETCH_UP_TO_MAX, FETCH_UP_TO_MIN, Presence, TransferDirection,
    };
    let columns = "id, project_id, path, path_key, personal, disk, disk_sha256, disk_size, \
        disk_mtime_ns, executable, base_version, base_sha256, base_deleted, head_version, \
        head_deleted, head_sha256, sync, held, answer, write_id, write_sha256, write_base, \
        write_executable, conflict_of, plan_of_session, changed_at, plan_item, plan_item_sha256";
    format!(
        r#"
CREATE TABLE project_files_22 (
  id TEXT PRIMARY KEY,
  project_id TEXT NOT NULL REFERENCES projects ON DELETE CASCADE,
  path TEXT NOT NULL CHECK (length(path) > 0),
  path_key TEXT NOT NULL,
  personal INTEGER NOT NULL CHECK (personal IN (0, 1)),
  -- What the last scan found on disk. A file over 1 MiB is read too (its bytes are not kept);
  -- only one held back as too large is present without a hash.
  disk TEXT NOT NULL CHECK (disk IN ('present','gone')),
  disk_sha256 TEXT, disk_size INTEGER, disk_mtime_ns INTEGER,
  executable INTEGER NOT NULL DEFAULT 0 CHECK (executable IN (0, 1)),
  base_version INTEGER NOT NULL DEFAULT 0 CHECK (base_version >= 0),
  base_sha256 TEXT,
  base_deleted INTEGER NOT NULL DEFAULT 0 CHECK (base_deleted IN (0, 1)),
  head_version INTEGER NOT NULL DEFAULT 0 CHECK (head_version >= base_version),
  head_deleted INTEGER NOT NULL DEFAULT 0 CHECK (head_deleted IN (0, 1)),
  head_sha256 TEXT,
  sync TEXT NOT NULL DEFAULT '{pending}' {sync},
  held TEXT {held},
  answer TEXT CHECK (answer IS NULL OR json_valid(answer)),
  write_id TEXT, write_sha256 TEXT, write_base INTEGER, write_executable INTEGER
    CHECK (write_executable IS NULL OR write_executable IN (0, 1)),
  conflict_of TEXT,
  plan_of_session TEXT UNIQUE,
  changed_at INTEGER NOT NULL,
  plan_item TEXT,
  plan_item_sha256 TEXT CHECK (plan_item_sha256 IS NOT NULL OR plan_item IS NULL),
  -- For a file whose newest version is in the bucket: whether it is in the folder.
  presence TEXT {presence},
  -- What the team's newest version is, as the server said.
  head_size INTEGER CHECK (head_size IS NULL OR head_size >= 0),
  head_place TEXT {place},
  head_kind TEXT {kind},
  head_media_type TEXT,
  head_facts TEXT CHECK (head_facts IS NULL OR json_valid(head_facts)),
  head_preview TEXT {preview},
  -- The size a claimed write of a big file sends.
  write_size INTEGER CHECK (write_size IS NULL OR write_size >= 0),
  CHECK (personal = (path_key LIKE 'personal/%')),
  CHECK (disk = 'present' OR disk_sha256 IS NULL),
  CHECK (disk = 'gone' OR disk_sha256 IS NOT NULL OR held IN ('{too_large}','{over_top}')),
  CHECK ((sync = '{held_back}') = (held IS NOT NULL)),
  CHECK ((sync IN ('{refused}','{conflict}')) = (answer IS NOT NULL)),
  CHECK (base_version > 0 OR base_deleted = 0),
  CHECK ((base_version = 0 OR base_deleted = 1) = (base_sha256 IS NULL)),
  -- Up to date: gone with its base a delete, a file the team has that never was here, or a big
  -- file not in the folder (its base is the team's newest); or on disk exactly as its base.
  CHECK (sync <> '{synced}' OR (disk = 'gone' AND (base_deleted = 1 OR base_version = 0
           OR coalesce(presence IN ('{not_here}','{coming}'), 0)))
         OR (disk = 'present' AND disk_sha256 = base_sha256)),
  CHECK ((head_version = 0 OR head_deleted = 1) = (head_sha256 IS NULL)),
  CHECK (head_version > 0 OR head_deleted = 0),
  CHECK ((write_id IS NULL) = (write_base IS NULL)),
  CHECK ((write_id IS NULL) = (write_executable IS NULL)),
  CHECK (write_id IS NOT NULL OR write_sha256 IS NULL),
  CHECK (write_id IS NOT NULL OR write_size IS NULL),
  CHECK (sync <> '{conflict}' OR write_id IS NOT NULL),
  -- Only a file whose newest version is in the bucket has a presence, and one that is not in
  -- the folder is not on disk.
  CHECK (presence IS NULL OR head_place = '{bucket}'),
  CHECK (presence IS NULL OR presence NOT IN ('{not_here}','{coming}') OR disk = 'gone')
) STRICT;
INSERT INTO project_files_22 ({columns}) SELECT {columns} FROM project_files;
DROP TABLE project_files;
ALTER TABLE project_files_22 RENAME TO project_files;
CREATE UNIQUE INDEX project_files_path ON project_files (project_id, path_key)
  WHERE disk = 'present' AND (held IS NULL OR held <> '{bad_name}');
CREATE INDEX project_files_sync ON project_files (project_id, sync);
CREATE UNIQUE INDEX project_files_write ON project_files (write_id) WHERE write_id IS NOT NULL;
CREATE INDEX project_files_plan_item ON project_files (project_id, plan_item)
  WHERE plan_item IS NOT NULL;

ALTER TABLE projects ADD COLUMN bucket INTEGER NOT NULL DEFAULT 0 CHECK (bucket IN (0, 1));

-- The bytes of one big file going between this machine and the bucket now.
CREATE TABLE file_transfers (
  file_id TEXT PRIMARY KEY REFERENCES project_files ON DELETE CASCADE,
  direction TEXT NOT NULL {direction},
  -- The version fetched; 0 for a file being sent.
  version INTEGER NOT NULL CHECK (version >= 0),
  sha256 TEXT NOT NULL,
  total_bytes INTEGER NOT NULL CHECK (total_bytes >= 0),
  done_bytes INTEGER NOT NULL DEFAULT 0 CHECK (done_bytes >= 0 AND done_bytes <= total_bytes),
  started_at INTEGER NOT NULL
) STRICT;

-- This machine's settings of project files.
CREATE TABLE files_settings (
  one INTEGER PRIMARY KEY CHECK (one = 1),
  fetch_up_to INTEGER NOT NULL CHECK (fetch_up_to BETWEEN {min} AND {max}),
  version INTEGER NOT NULL DEFAULT 1 CHECK (version >= 1)
) STRICT;
INSERT INTO files_settings (one, fetch_up_to) VALUES (1, {default});
"#,
        pending = FileSync::Pending.as_str(),
        sync = check_in::<FileSync>("sync"),
        held = check_in_or_null::<HeldBack>("held"),
        presence = check_in_or_null::<Presence>("presence"),
        place = check_in_or_null::<Place>("head_place"),
        kind = check_in_or_null::<FileKind>("head_kind"),
        preview = check_in_or_null::<PreviewState>("head_preview"),
        too_large = HeldBack::TooLarge.as_str(),
        over_top = HeldBack::OverTop.as_str(),
        bad_name = HeldBack::BadName.as_str(),
        held_back = FileSync::HeldBack.as_str(),
        refused = FileSync::Refused.as_str(),
        conflict = FileSync::Conflict.as_str(),
        synced = FileSync::Synced.as_str(),
        not_here = Presence::NotHere.as_str(),
        coming = Presence::Coming.as_str(),
        bucket = Place::Bucket.as_str(),
        direction = check_in::<TransferDirection>("direction"),
        min = FETCH_UP_TO_MIN,
        max = FETCH_UP_TO_MAX,
        default = FETCH_UP_TO_DEFAULT,
    )
}

/// Why the team refused a project's last share (the refusal, as JSON), kept while the project is
/// on this machine only again; cleared by the next share.
fn version_share_refused() -> String {
    "ALTER TABLE projects ADD COLUMN share_refused TEXT
       CHECK (share_refused IS NULL OR json_valid(share_refused));"
        .to_owned()
}

/// When a session stopped at a usage limit can work again, when its tool said
/// (`rules::stop::reset_at`). Cleared when the session works again.
fn version_limit_resets() -> String {
    "ALTER TABLE sessions ADD COLUMN limit_resets_at INTEGER;".to_owned()
}

/// Cards of the Sessions screen put aside (`crate::asides`): one row per card and subject. The
/// mark is what the card's subject was when it was put aside; `until`, when set, ends it.
fn version_asides() -> String {
    format!(
        "CREATE TABLE asides (
    card TEXT NOT NULL {},
    subject TEXT NOT NULL CHECK (subject <> ''),
    mark TEXT NOT NULL,
    until INTEGER,
    at INTEGER NOT NULL,
    PRIMARY KEY (card, subject)
);",
        check_in::<rules::attention::Card>("card")
    )
}

/// The nudge at a turn's end: when the session's changed files were last looked at
/// (`crate::save_nudge`).
fn version_save_nudge() -> String {
    "ALTER TABLE sessions ADD COLUMN save_nudge_at INTEGER;".to_owned()
}

/// A claimed path may have two dots inside a name (`app/[...slug]/page.tsx`): only a part that
/// is `..` is refused, as `rules::claim::check_claim_path` says. The table's check refused two
/// dots anywhere. SQLite can't change a check, so the table is made again with its rows.
fn version_claim_path_parts() -> String {
    format!(
        r#"
CREATE TABLE claim_paths_15 (
  claim_id TEXT NOT NULL REFERENCES claims ON DELETE CASCADE,
  path TEXT NOT NULL CHECK (
    length(CAST(path AS BLOB)) BETWEEN 1 AND {path_max}
    AND substr(path, 1, 1) <> '/' AND instr(path, '*') = 0
    AND path <> '..' AND substr(path, 1, 3) <> '../' AND substr(path, -3) <> '/..'
    AND instr(path, '/../') = 0
    AND instr(path, char(92)) = 0 AND NOT (substr(path, 2, 1) = ':')),
  mode TEXT NOT NULL {path_mode},
  PRIMARY KEY (claim_id, path)
) STRICT;
INSERT INTO claim_paths_15 (claim_id, path, mode) SELECT claim_id, path, mode FROM claim_paths;
DROP TABLE claim_paths;
ALTER TABLE claim_paths_15 RENAME TO claim_paths;
"#,
        path_max = rules::claim::PATH_MAX_BYTES,
        path_mode = check_in::<PathMode>("mode"),
    )
}

/// The pilot: a random id made on this machine when it joins, the sends to the product's server
/// waiting or done, and the person's grade of each takeover's restatement. No session text.
fn version_pilot() -> String {
    use rules::ledger::RestatementGrade;
    format!(
        r#"
-- No pilot id existed before: nothing can have been shared.
UPDATE machine_settings SET share_counts = 'off', pilot_phase = 'none';
ALTER TABLE machine_settings ADD COLUMN pilot_id TEXT
  CHECK (pilot_id IS NULL OR length(pilot_id) = 36)
  CHECK (pilot_id IS NOT NULL OR (share_counts = 'off' AND pilot_phase = 'none'));

-- What goes to the product's server: one week's counts (made again only when a number changed),
-- or the request to forget a pilot id that left. A row is sent until the server answers.
CREATE TABLE pilot_sends (
  id INTEGER PRIMARY KEY AUTOINCREMENT,
  pilot_id TEXT NOT NULL CHECK (length(pilot_id) = 36),
  kind TEXT NOT NULL CHECK (kind IN ('counts', 'forget')),
  week TEXT,
  -- The numbers, as JSON; an empty object for a forget.
  counts TEXT NOT NULL,
  made_at INTEGER NOT NULL,
  sent_at INTEGER,
  CHECK ((kind = 'counts') = (week IS NOT NULL))
) STRICT;
CREATE UNIQUE INDEX pilot_sends_week ON pilot_sends (pilot_id, week) WHERE kind = 'counts';
CREATE UNIQUE INDEX pilot_sends_forget ON pilot_sends (pilot_id) WHERE kind = 'forget';

-- The counts last queued for a team repository's week (`team_week_counts_put` in the outbox):
-- a week is queued again only when a number changed.
CREATE TABLE week_sends (
  repository_id TEXT NOT NULL REFERENCES repositories ON DELETE CASCADE,
  week TEXT NOT NULL,
  counts TEXT NOT NULL,
  at INTEGER NOT NULL,
  PRIMARY KEY (repository_id, week)
) STRICT;

CREATE TABLE restatement_grades (
  takeover_id TEXT PRIMARY KEY REFERENCES takeovers ON DELETE CASCADE,
  grade TEXT NOT NULL {grade},
  at INTEGER NOT NULL
) STRICT;
"#,
        grade = check_in::<RestatementGrade>("grade")
    )
}

/// The checkout folder a watched session works in, from its hook events: "Pause and save"
/// takes its checkpoint there.
fn version_loop_folder() -> String {
    "ALTER TABLE loop_watch ADD COLUMN folder TEXT CHECK (folder IS NULL OR length(folder) > 0);"
        .to_owned()
}

/// SQLite needs a table rebuild to accept the new personal pause reason.
/// Preserve both project file columns added after the original rebuild.
fn version_loops() -> String {
    use rules::ledger::LoopState;
    rebuild_sessions(12)
        + &format!(
            r#"
CREATE TABLE loop_watch(
    session_id TEXT PRIMARY KEY REFERENCES sessions ON DELETE CASCADE,
    transcript_offset INTEGER NOT NULL DEFAULT 0 CHECK(transcript_offset>=0),
    failing_fingerprint BLOB CHECK(length(failing_fingerprint)=32),
    failing_repeats INTEGER NOT NULL DEFAULT 0 CHECK(failing_repeats>=0),
    command_fingerprint BLOB CHECK(length(command_fingerprint)=32),
    command_repeats INTEGER NOT NULL DEFAULT 0 CHECK(command_repeats>=0),
    tool_calls_since_change INTEGER NOT NULL DEFAULT 0 CHECK(tool_calls_since_change>=0),
    last_change_at INTEGER NOT NULL,
    last_tool_at INTEGER,
    state TEXT NOT NULL DEFAULT 'clear' {state},
    warned_at INTEGER,
    pause_pid INTEGER,
    pause_started INTEGER,
    CHECK((pause_pid IS NULL)=(pause_started IS NULL)),
    CHECK(pause_pid IS NULL OR state IN ('pausing','paused')),
    CHECK((state!='clear')=(warned_at IS NOT NULL))
) STRICT;
"#,
            state = check_in::<LoopState>("state")
        )
}

/// A transcript can already contain older runs when a session accepts a takeover.
fn version_tests() -> String {
    "ALTER TABLE takeovers ADD COLUMN accepted_at INTEGER;
     ALTER TABLE takeovers ADD COLUMN tests_offset INTEGER CHECK(tests_offset >= 0);
     ALTER TABLE takeovers ADD COLUMN tests_path TEXT;
     ALTER TABLE takeovers ADD COLUMN grok_desktop INTEGER NOT NULL DEFAULT 0 CHECK(grok_desktop IN (0,1));"
        .into()
}

/// Version 10 adds stops and settings without rewriting session or takeover history.
pub fn version_continue() -> String {
    use rules::{launch, ledger, settings, stop};
    format!(
        r#"
ALTER TABLE takeovers ADD COLUMN stop_old TEXT NOT NULL DEFAULT 'none' {old};
ALTER TABLE takeovers ADD COLUMN tests_seen_at INTEGER;

CREATE TABLE stops (
  id TEXT PRIMARY KEY,
  session_id TEXT NOT NULL REFERENCES sessions ON DELETE CASCADE,
  source_seq INTEGER NOT NULL,
  kind TEXT NOT NULL {kind},
  state TEXT NOT NULL {state},
  stopped_at INTEGER NOT NULL,
  notified_at INTEGER,
  ended_at INTEGER,
  takeover_id TEXT REFERENCES takeovers,
  CHECK ((state = 'open') = (ended_at IS NULL)),
  CHECK ((state = 'continued') = (takeover_id IS NOT NULL)),
  UNIQUE(session_id, source_seq)
) STRICT;
CREATE UNIQUE INDEX stops_one_open ON stops(session_id) WHERE state = 'open';

CREATE TABLE tallies (
  week TEXT NOT NULL,
  repository_id TEXT NOT NULL REFERENCES repositories ON DELETE CASCADE,
  kind TEXT NOT NULL {tally},
  n INTEGER NOT NULL CHECK(n >= 0),
  PRIMARY KEY(week, repository_id, kind)
) STRICT;

CREATE TABLE machine_settings (
  id INTEGER PRIMARY KEY CHECK (id=1),
  continue_with TEXT NOT NULL {tool},
  team_features TEXT NOT NULL {team},
  share_counts TEXT NOT NULL {share},
  pilot_phase TEXT NOT NULL {phase},
  version INTEGER NOT NULL CHECK(version>=0)
) STRICT;
INSERT INTO machine_settings VALUES (1,'{with}','{features}','{counts}','{pilot}',0);

"#,
        old = check_in::<launch::StopOld>("stop_old"),
        kind = check_in::<stop::StopKind>("kind"),
        state = check_in::<stop::StopState>("state"),
        tally = check_in::<ledger::TallyKind>("kind"),
        tool = check_in::<settings::ContinueWith>("continue_with"),
        team = check_in::<settings::TeamFeatures>("team_features"),
        share = check_in::<settings::ShareCounts>("share_counts"),
        phase = check_in::<settings::PilotPhase>("pilot_phase"),
        with = settings::ContinueWith::default(),
        features = settings::TeamFeatures::default(),
        counts = settings::ShareCounts::default(),
        pilot = settings::PilotPhase::default(),
    ) + &launch_tables()
}

fn launch_tables() -> String {
    use rules::{fence, launch};
    format!(
        r#"
CREATE TABLE launches (
  id TEXT PRIMARY KEY,
  takeover_id TEXT NOT NULL REFERENCES takeovers ON DELETE CASCADE,
  agent TEXT NOT NULL {agent},
  folder TEXT NOT NULL,
  fenced INTEGER NOT NULL CHECK (fenced IN (0,1)),
  state TEXT NOT NULL {launch},
  session_id TEXT REFERENCES sessions,
  socket TEXT NOT NULL,
  started_at INTEGER NOT NULL,
  first_tool_at INTEGER,
  ended_at INTEGER,
  CHECK ((state = 'ended') = (ended_at IS NOT NULL)),
  CHECK (first_tool_at IS NULL OR session_id IS NOT NULL)
) STRICT;
CREATE UNIQUE INDEX launches_one_active ON launches(takeover_id) WHERE state != 'ended';

CREATE TABLE fence_probes (
  agent TEXT PRIMARY KEY {agent},
  tool_version TEXT NOT NULL,
  os TEXT NOT NULL,
  result TEXT NOT NULL {support},
  refusal TEXT {refusal},
  checked_at INTEGER NOT NULL,
  CHECK ((result = 'refused') = (refusal IS NOT NULL))
) STRICT;
"#,
        agent = check_in::<Agent>("agent"),
        launch = check_in::<launch::LaunchState>("state"),
        support = check_in::<fence::FenceSupport>("result"),
        refusal = check_in_or_null::<fence::FenceRefusal>("refusal")
    )
}

/// The SQL that makes version 9 from version 8: last seen hook event per provider, recorded even
/// when a hook fires outside a tracked repository.
pub fn version_tool_heartbeats() -> String {
    let agent = check_in::<Agent>("agent");
    format!(
        r#"
CREATE TABLE tool_heartbeats (
  agent TEXT PRIMARY KEY {agent},
  last_event_at INTEGER NOT NULL
) STRICT;
"#
    )
}

/// The SQL that makes version 8 from version 7: cached team names/roles and per-session project
/// file reads and writes.
pub fn version_teams_and_workspace_access() -> String {
    let role = check_in::<rules::people::Role>("role");
    format!(
        r#"
CREATE TABLE teams (
  id TEXT PRIMARY KEY,
  name TEXT NOT NULL CHECK (length(name) > 0),
  role TEXT NOT NULL {role},
  is_personal INTEGER NOT NULL DEFAULT 0 CHECK (is_personal IN (0, 1)),
  updated_at INTEGER NOT NULL
) STRICT;

CREATE TABLE session_project_access (
  session_id TEXT NOT NULL REFERENCES sessions ON DELETE CASCADE,
  project_id TEXT NOT NULL REFERENCES projects ON DELETE CASCADE,
  path TEXT NOT NULL CHECK (length(path) > 0),
  access TEXT NOT NULL CHECK (access IN ('read', 'write')),
  source TEXT NOT NULL CHECK (length(source) > 0),
  at INTEGER NOT NULL,
  PRIMARY KEY (session_id, project_id, path, access)
) STRICT;
CREATE INDEX session_project_access_session
  ON session_project_access (session_id, at DESC);
"#
    )
}

/// The SQL that makes version 7 from version 6: the work item each saved plan file names, read
/// from the file itself, and the item a session was last told the files line for.
pub fn version_plan_items() -> String {
    r#"
-- The work item a saved plan names (`rules::project_file::plan_item_of`: `#42`, or a cleaned
-- title), and the content it was read from. Counted only while that content is still on disk;
-- the files pass reads a newer content again. A read that found no item keeps the content and
-- no key.
ALTER TABLE project_files ADD COLUMN plan_item TEXT;
ALTER TABLE project_files ADD COLUMN plan_item_sha256 TEXT
  CHECK (plan_item_sha256 IS NOT NULL OR plan_item IS NULL);
CREATE INDEX project_files_plan_item ON project_files (project_id, plan_item)
  WHERE plan_item IS NOT NULL;
-- The work item the files line was last told for: a session that takes another item is told
-- again, with that item's plan.
ALTER TABLE sessions ADD COLUMN files_line_item TEXT;
"#
    .to_owned()
}

/// The SQL of one version's step.
pub type Step = fn() -> String;

/// What a store's tables are: each column with its table, type and default, and each index. The
/// words a CHECK allows are not part of it: a step made today lists today's words.
pub(crate) fn shape(conn: &Connection) -> rusqlite::Result<Vec<String>> {
    let mut stmt = conn.prepare(
        "SELECT t.name || '.' || c.name || ' ' || c.type || ' ' || c.\"notnull\" || ' '
             || coalesce(c.dflt_value, '') || ' ' || c.pk
           FROM main.sqlite_schema t, pragma_table_info(t.name) c WHERE t.type = 'table'
         UNION ALL SELECT 'index ' || name FROM main.sqlite_schema WHERE type = 'index'
         ORDER BY 1",
    )?;
    stmt.query_map([], |r| r.get(0))?.collect()
}

/// [`shape`] of a store that `steps` made, up to `version`.
pub(crate) fn shape_at(steps: &[(i64, Step)], version: i64) -> rusqlite::Result<Vec<String>> {
    let conn = Connection::open_in_memory()?;
    conn.execute_batch("PRAGMA foreign_keys = OFF;")?;
    for (_, sql) in steps.iter().filter(|(step, _)| *step <= version) {
        conn.execute_batch(&sql())?;
    }
    shape(&conn)
}

/// A number for a version and its [`shape`], the same on every system (FNV-1a, 32 bits).
fn mark(version: i64, shape: &[String]) -> i32 {
    shape
        .iter()
        .flat_map(|line| line.bytes().chain(*b"\n"))
        .chain(version.to_string().bytes())
        .fold(0x811c_9dc5_u32, |n, byte| {
            (n ^ u32::from(byte)).wrapping_mul(0x0100_0193)
        })
        .cast_signed()
}

/// Whether the store's tables are those that `steps` give `version`.
fn has_the_tables_of(
    conn: &Connection,
    steps: &[(i64, Step)],
    version: i64,
) -> rusqlite::Result<bool> {
    let of: i32 = conn.query_row("PRAGMA application_id", [], |r| r.get(0))?;
    if version == VERSION && of == MARK {
        return Ok(true);
    }
    // Another build's, or one from a build that left no mark.
    Ok(shape(conn)? == shape_at(steps, version)?)
}

/// Writes that the store is at `version` now, with the mark of the tables it has.
pub(crate) fn set_version(conn: &Connection, version: i64) -> rusqlite::Result<()> {
    let mark = mark(version, &shape(conn)?);
    conn.execute_batch(&format!(
        "PRAGMA user_version = {version}; PRAGMA application_id = {mark};"
    ))
}

/// The version of the store, for a program whose newest one is `target`; 0 for a new store.
/// Refused: a newer one, and one whose number no release has had when its tables aren't those that
/// `steps` give it. Call it in a transaction, so the number and the tables are of one moment.
pub(crate) fn version_of(
    conn: &Connection,
    steps: &[(i64, Step)],
    target: i64,
) -> Result<i64, StoreError> {
    let version: i64 = conn.query_row("PRAGMA user_version", [], |r| r.get(0))?;
    if version > target {
        return Err(StoreError::NewerSchema(version));
    }
    if version != 0 && !RELEASED.contains(&version) && !has_the_tables_of(conn, steps, version)? {
        return Err(StoreError::OtherBuild(version));
    }
    Ok(version)
}

/// `CHECK (<col> IN (…))`, or NULL.
fn check_in_or_null<T: ClosedList>(column: &str) -> String {
    let words: Vec<String> = T::ALL.iter().map(|w| format!("'{}'", w.as_str())).collect();
    format!(
        "CHECK ({column} IS NULL OR {column} IN ({}))",
        words.join(",")
    )
}

/// The words of a list, quoted, for `IN (…)`.
fn quoted<T: ClosedList>(members: &[T]) -> String {
    members
        .iter()
        .map(|m| format!("'{}'", m.as_str()))
        .collect::<Vec<_>>()
        .join(",")
}

/// The SQL that makes version 1.
pub fn version_1() -> String {
    let open = quoted(
        &SessionState::ALL
            .iter()
            .copied()
            .filter(|s| s.is_open())
            .collect::<Vec<_>>(),
    );
    let closed = quoted(
        &SessionState::ALL
            .iter()
            .copied()
            .filter(|s| !s.is_open())
            .collect::<Vec<_>>(),
    );
    let paused = SessionState::Paused.as_str();
    let held = ClaimState::Held.as_str();
    let machine = Home::Machine.as_str();
    let github = Source::Github.as_str();
    let refused = UploadState::Refused.as_str();
    format!(
        r#"
-- This machine: its id, made here, and the hardware id it was made on (plan 01, "Cloned
-- laptops"). One row.
CREATE TABLE machine (
  one INTEGER PRIMARY KEY CHECK (one = 1),
  id TEXT NOT NULL,
  hardware_id TEXT,
  name TEXT NOT NULL DEFAULT ''
) STRICT;

CREATE TABLE repositories (
  id TEXT PRIMARY KEY,
  root_key TEXT NOT NULL UNIQUE,
  name TEXT NOT NULL,
  watching TEXT NOT NULL DEFAULT 'on' {watching},
  home TEXT NOT NULL DEFAULT 'machine' {home},
  team_id TEXT,
  team_repository_id TEXT,
  overlap TEXT NOT NULL DEFAULT 'warn' {overlap},
  lease_ms INTEGER NOT NULL DEFAULT {lease},
  idle_ms INTEGER NOT NULL DEFAULT {idle},
  version INTEGER NOT NULL DEFAULT 1,
  CHECK ((home = '{machine}') = (team_id IS NULL))
) STRICT;

CREATE TABLE sessions (
  id TEXT PRIMARY KEY,
  repository_id TEXT NOT NULL REFERENCES repositories ON DELETE CASCADE,
  handle TEXT NOT NULL UNIQUE,
  attended INTEGER NOT NULL DEFAULT 1 CHECK (attended IN (0, 1)),
  agent TEXT NOT NULL {agent},
  external_id TEXT NOT NULL,
  machine_id TEXT NOT NULL,
  generation INTEGER NOT NULL DEFAULT 1 CHECK (generation >= 1),
  state TEXT NOT NULL DEFAULT 'working' {session_state},
  pause_reason TEXT {pause_reason},
  started_at INTEGER NOT NULL,
  last_event_at INTEGER NOT NULL,
  -- The machine's number of the last event applied: a late event never undoes a newer one.
  last_event_seq INTEGER NOT NULL,
  -- last_event_at plus the lease that applied then; "fresh" is `fresh_until > now`, on read.
  fresh_until INTEGER NOT NULL,
  ended_at INTEGER,
  -- The conversation this one belongs to, when the tool says.
  parent_external_id TEXT,
  -- The first prompt's title: the title of work without a ticket.
  title TEXT,
  -- A warning that waits for an event whose answer the tool shows.
  pending_warning TEXT,
  -- The tool's own transcript file, from the start hook, for checkpoints.
  transcript_path TEXT,
  CHECK ((state = '{paused}') = (pause_reason IS NOT NULL)),
  CHECK ((state IN ({closed})) = (ended_at IS NOT NULL))
) STRICT;
CREATE UNIQUE INDEX sessions_one_open ON sessions (repository_id, agent, machine_id, external_id)
  WHERE state IN ({open});
CREATE UNIQUE INDEX sessions_generation
  ON sessions (repository_id, agent, machine_id, external_id, generation);

CREATE TABLE items (
  id TEXT PRIMARY KEY,
  repository_id TEXT NOT NULL REFERENCES repositories ON DELETE CASCADE,
  source TEXT NOT NULL {source},
  number INTEGER,
  title TEXT NOT NULL CHECK (length(CAST(title AS BLOB)) BETWEEN 1 AND {title_max}),
  tracker_state TEXT NOT NULL DEFAULT 'open' {tracker},
  tracker_updated_at INTEGER,
  intake TEXT NOT NULL DEFAULT 'open' {intake},
  version INTEGER NOT NULL DEFAULT 1,
  created_at INTEGER NOT NULL,
  -- The session that started it, for work without a ticket.
  started_by TEXT REFERENCES sessions ON DELETE SET NULL,
  CHECK ((source = '{github}') = (number IS NOT NULL)),
  CHECK ((source = '{github}') = (tracker_updated_at IS NOT NULL)),
  UNIQUE (repository_id, number)
) STRICT;

CREATE TABLE pull_requests (
  repository_id TEXT NOT NULL REFERENCES repositories ON DELETE CASCADE,
  number INTEGER NOT NULL,
  item_id TEXT REFERENCES items ON DELETE SET NULL,
  state TEXT NOT NULL {pr_state},
  head_sha TEXT NOT NULL,
  github_updated_at INTEGER NOT NULL,
  PRIMARY KEY (repository_id, number)
) STRICT;

CREATE TABLE claims (
  id TEXT PRIMARY KEY,
  item_id TEXT NOT NULL REFERENCES items ON DELETE CASCADE,
  session_id TEXT NOT NULL REFERENCES sessions ON DELETE CASCADE,
  state TEXT NOT NULL DEFAULT 'held' {claim_state},
  lease_until INTEGER NOT NULL,
  created_at INTEGER NOT NULL,
  ended_at INTEGER,
  paths_version INTEGER NOT NULL DEFAULT 1,
  CHECK ((state = '{held}') = (ended_at IS NULL))
) STRICT;
CREATE UNIQUE INDEX claims_one_per_item ON claims (item_id) WHERE state = '{held}';
CREATE UNIQUE INDEX claims_one_per_session ON claims (session_id) WHERE state = '{held}';

CREATE TABLE claim_paths (
  claim_id TEXT NOT NULL REFERENCES claims ON DELETE CASCADE,
  path TEXT NOT NULL CHECK (
    length(CAST(path AS BLOB)) BETWEEN 1 AND {path_max}
    AND substr(path, 1, 1) <> '/' AND instr(path, '..') = 0 AND instr(path, '*') = 0
    AND instr(path, char(92)) = 0 AND NOT (substr(path, 2, 1) = ':')),
  mode TEXT NOT NULL {path_mode},
  PRIMARY KEY (claim_id, path)
) STRICT;

-- What was really edited. Never confused with what was claimed.
CREATE TABLE touches (
  session_id TEXT NOT NULL REFERENCES sessions ON DELETE CASCADE,
  path TEXT NOT NULL,
  first_at INTEGER NOT NULL,
  last_at INTEGER NOT NULL,
  PRIMARY KEY (session_id, path)
) STRICT;

-- The person's messages, word for word, as the prompt hook saw them. They stay on this machine;
-- a checkpoint redacts them before anything leaves.
CREATE TABLE prompts (
  session_id TEXT NOT NULL REFERENCES sessions ON DELETE CASCADE,
  seq INTEGER NOT NULL,
  at INTEGER NOT NULL,
  text TEXT NOT NULL,
  PRIMARY KEY (session_id, seq)
) STRICT;

-- Repeat keys of events already applied: the same event delivered twice is applied once.
CREATE TABLE applied_keys (
  key TEXT PRIMARY KEY,
  at INTEGER NOT NULL
) STRICT;

-- Changes of a team repository, waiting for the server (plan 01, "Where the truth is").
CREATE TABLE outbox (
  seq INTEGER PRIMARY KEY AUTOINCREMENT,
  repository_id TEXT NOT NULL REFERENCES repositories ON DELETE CASCADE,
  -- A resend carries the same id and gets the same answer.
  change_id TEXT NOT NULL UNIQUE,
  kind TEXT NOT NULL CHECK (kind IN ('join','change','request')),
  entity TEXT NOT NULL,
  body TEXT NOT NULL,
  at INTEGER NOT NULL,
  -- Part of the list the person confirmed when joining.
  from_join INTEGER NOT NULL DEFAULT 0 CHECK (from_join IN (0, 1)),
  upload TEXT NOT NULL DEFAULT 'pending' {upload},
  answer TEXT,
  CHECK ((upload = '{refused}') = (answer IS NOT NULL))
) STRICT;
CREATE INDEX outbox_entity ON outbox (entity, seq);

-- What the server answered when this machine joined: the shared id of each local record.
CREATE TABLE join_mappings (
  repository_id TEXT NOT NULL REFERENCES repositories ON DELETE CASCADE,
  local_id TEXT NOT NULL,
  shared_id TEXT NOT NULL,
  PRIMARY KEY (repository_id, local_id)
) STRICT;

-- The copy of a team repository's state: the board the core last read, the number of the last
-- feed event it is current to, and when it was read by the server's clock (its "as of").
-- Replaced only by a copy at least as new (compare and set on last_seq).
CREATE TABLE team_copies (
  repository_id TEXT PRIMARY KEY REFERENCES repositories ON DELETE CASCADE,
  last_seq INTEGER NOT NULL CHECK (last_seq >= 0),
  as_of INTEGER NOT NULL,
  board TEXT NOT NULL
) STRICT;
"#,
        watching = check_in::<Watching>("watching"),
        home = check_in::<Home>("home"),
        overlap = check_in::<Overlap>("overlap"),
        lease = rules::repository::LEASE_DEFAULT.0,
        idle = rules::repository::IDLE_LEASE_DEFAULT.0,
        agent = check_in::<Agent>("agent"),
        session_state = check_in::<SessionState>("state"),
        pause_reason = check_in_or_null::<PauseReason>("pause_reason"),
        source = check_in::<Source>("source"),
        title_max = rules::item::TITLE_MAX_BYTES,
        tracker = check_in::<TrackerState>("tracker_state"),
        intake = check_in::<Intake>("intake"),
        pr_state = check_in::<PullRequestState>("state"),
        claim_state = check_in::<ClaimState>("state"),
        path_max = rules::claim::PATH_MAX_BYTES,
        path_mode = check_in::<PathMode>("mode"),
        upload = check_in::<UploadState>("upload"),
    )
}

/// The SQL that makes version 2 from version 1: takeovers (plan 01, 3.7).
/// The process of the tool each session runs in, so a git hook below it knows which session a
/// commit comes from (open question G1). Named by its id and start time, so a reused id doesn't
/// match. Refreshed at each hook event.
pub fn version_tool_process() -> String {
    r#"
CREATE TABLE tool_processes (
  session_id TEXT PRIMARY KEY REFERENCES sessions ON DELETE CASCADE,
  pid INTEGER NOT NULL CHECK (pid > 1),
  started INTEGER NOT NULL,
  seen_at INTEGER NOT NULL
) STRICT;
CREATE INDEX tool_processes_pid ON tool_processes (pid, started);
"#
    .to_owned()
}

pub fn version_2() -> String {
    use rules::takeover::{TakeoverReason, TakeoverState};
    let accepted = quoted(&[TakeoverState::Accepted, TakeoverState::Confirmed]);
    format!(
        r#"
-- Another session continues an item's work. At most one open offer per item.
CREATE TABLE takeovers (
  id TEXT PRIMARY KEY,
  item_id TEXT NOT NULL REFERENCES items ON DELETE CASCADE,
  from_session TEXT NOT NULL REFERENCES sessions ON DELETE CASCADE,
  reason TEXT NOT NULL {reason},
  state TEXT NOT NULL {state},
  to_session TEXT REFERENCES sessions ON DELETE CASCADE,
  -- The checkpoint it continues from, fixed when accepted.
  from_seq INTEGER,
  -- What the new session restated, as JSON: exactly when confirmed.
  restated TEXT,
  offered_at INTEGER NOT NULL,
  offered_until INTEGER NOT NULL,
  CHECK ((state IN ({accepted})) = (to_session IS NOT NULL)),
  CHECK ((state = '{confirmed}') = (restated IS NOT NULL)),
  CHECK (to_session IS NULL OR to_session <> from_session)
) STRICT;
CREATE UNIQUE INDEX takeovers_one_offer ON takeovers (item_id) WHERE state = '{offered}';
CREATE INDEX takeovers_to ON takeovers (to_session);
"#,
        reason = check_in::<TakeoverReason>("reason"),
        state = check_in::<TakeoverState>("state"),
        confirmed = TakeoverState::Confirmed.as_str(),
        offered = TakeoverState::Offered.as_str(),
    )
}

/// The SQL that makes version 3 from version 2: a takeover offered on the team server is kept
/// too (`on_server = 1`), so this machine's start hook can accept it and its edit hook can wait
/// for the confirmation. Its old session may be a teammate's, which this machine never saw, so
/// `from_session` no longer references `sessions`. The table is made again and its rows copied:
/// SQLite can't drop a reference in place.
pub fn version_3() -> String {
    use rules::takeover::{TakeoverReason, TakeoverState};
    let accepted = quoted(&[TakeoverState::Accepted, TakeoverState::Confirmed]);
    format!(
        r#"
CREATE TABLE takeovers_3 (
  id TEXT PRIMARY KEY,
  item_id TEXT NOT NULL REFERENCES items ON DELETE CASCADE,
  -- The session the work comes from: this machine's, or (on_server = 1) any of the team's.
  from_session TEXT NOT NULL,
  -- 1: the team server made the offer and decides its moves; this machine keeps a copy and
  -- sends its accept and confirm through the outbox. 0: made and decided on this machine.
  on_server INTEGER NOT NULL DEFAULT 0 CHECK (on_server IN (0, 1)),
  reason TEXT NOT NULL {reason},
  state TEXT NOT NULL {state},
  to_session TEXT REFERENCES sessions ON DELETE CASCADE,
  -- The checkpoint it continues from, fixed when accepted.
  from_seq INTEGER,
  -- What the new session restated, as JSON: exactly when confirmed.
  restated TEXT,
  offered_at INTEGER NOT NULL,
  offered_until INTEGER NOT NULL,
  CHECK ((state IN ({accepted})) = (to_session IS NOT NULL)),
  CHECK ((state = '{confirmed}') = (restated IS NOT NULL)),
  CHECK (to_session IS NULL OR to_session <> from_session)
) STRICT;
INSERT INTO takeovers_3 (id, item_id, from_session, on_server, reason, state, to_session,
                         from_seq, restated, offered_at, offered_until)
  SELECT id, item_id, from_session, 0, reason, state, to_session, from_seq, restated,
         offered_at, offered_until FROM takeovers;
DROP TABLE takeovers;
ALTER TABLE takeovers_3 RENAME TO takeovers;
CREATE UNIQUE INDEX takeovers_one_offer ON takeovers (item_id) WHERE state = '{offered}';
CREATE INDEX takeovers_to ON takeovers (to_session);
"#,
        reason = check_in::<TakeoverReason>("reason"),
        state = check_in::<TakeoverState>("state"),
        confirmed = TakeoverState::Confirmed.as_str(),
        offered = TakeoverState::Offered.as_str(),
    )
}

/// The SQL that makes version 4 from version 3: settings changes (plan 01, 2 "Changing a tool's
/// settings"), kept before in the settings writer's own file.
pub fn version_4() -> String {
    String::from(
        r#"
-- The checkout folders a repository was seen in, from hook events: one repository can have
-- several (worktrees). The app opens the one seen last.
CREATE TABLE checkouts (
  repository_id TEXT NOT NULL REFERENCES repositories ON DELETE CASCADE,
  folder TEXT NOT NULL CHECK (length(folder) > 0),
  first_seen_at INTEGER NOT NULL,
  last_seen_at INTEGER NOT NULL CHECK (last_seen_at >= first_seen_at),
  PRIMARY KEY (repository_id, folder)
) STRICT;

"#,
    ) + &setup_table()
        + &rebuild_sessions(4)
}

fn setup_table() -> String {
    use rules::setup::SetupState;
    let live = quoted(&[SetupState::Planned, SetupState::Applied]);
    let kept = quoted(&[SetupState::Applied, SetupState::Undone]);
    format!(
        r#"
-- One change of one tool's settings file. At most one planned or applied change per tool and
-- file. `sha_before` is the SHA-256 of the file before the change, or NULL when there was no
-- file: then the change created it (`created_file`), and there was nothing to copy. An empty
-- file has the hash of no bytes, and undo gives it back empty. A copy is named only once the
-- change is applied.
CREATE TABLE setup_changes (
  id TEXT PRIMARY KEY,
  tool TEXT NOT NULL {tool},
  file TEXT NOT NULL CHECK (length(file) > 0),
  sha_before TEXT CHECK (sha_before IS NULL OR length(sha_before) = 64),
  -- The exact texts inserted, and the members created as paths of keys: JSON lists.
  pieces TEXT NOT NULL CHECK (json_valid(pieces) AND json_type(pieces) = 'array'),
  created TEXT NOT NULL CHECK (json_valid(created) AND json_type(created) = 'array'),
  created_file INTEGER NOT NULL CHECK (created_file IN (0, 1)),
  backup TEXT,
  state TEXT NOT NULL {state},
  changed_ms INTEGER NOT NULL,
  CHECK (created_file = (sha_before IS NULL)),
  CHECK (created_file = 0 OR backup IS NULL),
  CHECK (backup IS NULL OR state IN ({kept}))
) STRICT;
CREATE UNIQUE INDEX setup_one_live ON setup_changes (tool, file) WHERE state IN ({live});
"#,
        tool = check_in::<Agent>("tool"),
        state = check_in::<SetupState>("state"),
    )
}

/// `sessions` made again without its `handle` column: a session's handle is derived from its
/// id (`rules::session::handle`) wherever it is shown, as the server derives it, so the store
/// and the team never show two handles for one session. SQLite can't drop a UNIQUE column in
/// place, so the table is made again and its rows copied; [`crate::Store`] turns foreign keys
/// off around the migration, or dropping the old table would delete every row that refers to
/// it.
fn rebuild_sessions(version: i64) -> String {
    let (extra, columns) = if version >= 26 {
        (
            "files_line_at INTEGER, files_line_item TEXT, save_nudge_at INTEGER, limit_resets_at INTEGER,",
            ", files_line_at, files_line_item, save_nudge_at, limit_resets_at",
        )
    } else if version >= 12 {
        (
            "files_line_at INTEGER, files_line_item TEXT,",
            ", files_line_at, files_line_item",
        )
    } else {
        ("", "")
    };
    let state_list = |open: bool| {
        quoted(
            &SessionState::ALL
                .iter()
                .copied()
                .filter(|s| s.is_open() == open)
                .collect::<Vec<_>>(),
        )
    };
    format!(
        r#"
CREATE TABLE sessions_new (
  id TEXT PRIMARY KEY,
  repository_id TEXT NOT NULL REFERENCES repositories ON DELETE CASCADE,
  attended INTEGER NOT NULL DEFAULT 1 CHECK (attended IN (0, 1)),
  agent TEXT NOT NULL {agent},
  external_id TEXT NOT NULL,
  machine_id TEXT NOT NULL,
  generation INTEGER NOT NULL DEFAULT 1 CHECK (generation >= 1),
  state TEXT NOT NULL DEFAULT 'working' {session_state},
  pause_reason TEXT {pause_reason},
  started_at INTEGER NOT NULL,
  last_event_at INTEGER NOT NULL,
  -- The machine's number of the last event applied: a late event never undoes a newer one.
  last_event_seq INTEGER NOT NULL,
  -- last_event_at plus the lease that applied then; "fresh" is `fresh_until > now`, on read.
  fresh_until INTEGER NOT NULL,
  ended_at INTEGER,
  -- The conversation this one belongs to, when the tool says.
  parent_external_id TEXT,
  -- The first prompt's title: the title of work without a ticket.
  title TEXT,
  -- A warning that waits for an event whose answer the tool shows.
  pending_warning TEXT,
  -- The tool's own transcript file, from the start hook, for checkpoints.
  transcript_path TEXT,
  {extra}
  CHECK ((state = '{paused}') = (pause_reason IS NOT NULL)),
  CHECK ((state IN ({closed})) = (ended_at IS NOT NULL))
) STRICT;
INSERT INTO sessions_new (id, repository_id, attended, agent, external_id, machine_id, generation,
    state, pause_reason, started_at, last_event_at, last_event_seq, fresh_until, ended_at,
    parent_external_id, title, pending_warning, transcript_path{columns})
  SELECT id, repository_id, attended, agent, external_id, machine_id, generation, state,
    pause_reason, started_at, last_event_at, last_event_seq, fresh_until, ended_at,
    parent_external_id, title, pending_warning, transcript_path{columns} FROM sessions;
DROP TABLE sessions;
ALTER TABLE sessions_new RENAME TO sessions;
CREATE UNIQUE INDEX sessions_one_open ON sessions (repository_id, agent, machine_id, external_id)
  WHERE state IN ({open});
CREATE UNIQUE INDEX sessions_generation
  ON sessions (repository_id, agent, machine_id, external_id, generation);
"#,
        agent = check_in::<Agent>("agent"),
        session_state = check_in::<SessionState>("state"),
        pause_reason = check_in_or_null::<PauseReason>("pause_reason"),
        paused = SessionState::Paused.as_str(),
        closed = state_list(false),
        open = state_list(true),
    )
}

/// The SQL that makes version 6 from version 5: project files (plan 07, 3.6). Five tables and
/// one nullable column; no data changes, since projects are made at first use.
pub fn version_project_files() -> String {
    use rules::project::{FolderState, Follow, ShortcutState};
    use rules::project_file::{FileSync, HeldBack, VersionKind, VersionSource};
    let machine = Home::Machine.as_str();
    format!(
        r#"
-- A project this machine keeps: its home, its folder, and how far it is in step with the team.
CREATE TABLE projects (
  id TEXT PRIMARY KEY,
  name TEXT NOT NULL CHECK (length(name) > 0),
  home TEXT NOT NULL DEFAULT '{machine}' {home},
  team_id TEXT,
  follow TEXT NOT NULL DEFAULT '{on}' {follow},
  -- 1: this machine reaches the project only through shortcuts. Its files are pulled, never
  -- sent.
  read_only INTEGER NOT NULL DEFAULT 0 CHECK (read_only IN (0, 1)),
  -- The folder: a name under the projects folder, or a full path (a cloud sandbox).
  folder TEXT NOT NULL UNIQUE CHECK (length(folder) > 0),
  folder_state TEXT NOT NULL DEFAULT '{ok}' {folder_state},
  -- The server's change number this machine is current to. Only moves forward.
  cursor INTEGER NOT NULL DEFAULT 0 CHECK (cursor >= 0),
  last_scan_at INTEGER,
  last_sync_at INTEGER,
  -- Why sending stopped for the whole project (the server's refusal, as JSON); NULL: running.
  stopped TEXT CHECK (stopped IS NULL OR json_valid(stopped)),
  CHECK ((home = '{machine}') = (team_id IS NULL))
) STRICT;

-- The project of each repository: one row per repository, so it is in one project only.
CREATE TABLE project_repositories (
  repository_id TEXT PRIMARY KEY REFERENCES repositories ON DELETE CASCADE,
  project_id TEXT NOT NULL REFERENCES projects ON DELETE CASCADE
) STRICT;
CREATE INDEX project_repositories_project ON project_repositories (project_id);

CREATE TABLE project_shortcuts (
  id TEXT PRIMARY KEY,
  repository_id TEXT NOT NULL REFERENCES repositories ON DELETE CASCADE,
  source_project_id TEXT NOT NULL,
  source_name TEXT NOT NULL,
  prefix TEXT NOT NULL,
  state TEXT NOT NULL DEFAULT '{active}' {shortcut_state},
  -- For a team repository: the server's last answer. Always 1 for a local one.
  maker_is_member INTEGER NOT NULL DEFAULT 1 CHECK (maker_is_member IN (0, 1)),
  source_live INTEGER NOT NULL DEFAULT 1 CHECK (source_live IN (0, 1))
) STRICT;
CREATE UNIQUE INDEX project_shortcuts_one ON project_shortcuts
  (repository_id, source_project_id, prefix) WHERE state = '{active}';

CREATE TABLE project_files (
  id TEXT PRIMARY KEY,
  project_id TEXT NOT NULL REFERENCES projects ON DELETE CASCADE,
  path TEXT NOT NULL CHECK (length(path) > 0),
  path_key TEXT NOT NULL,
  personal INTEGER NOT NULL CHECK (personal IN (0, 1)),
  -- What the last scan found on disk. A file over 1 MiB is present without a hash: its bytes
  -- are never read.
  disk TEXT NOT NULL CHECK (disk IN ('present','gone')),
  disk_sha256 TEXT, disk_size INTEGER, disk_mtime_ns INTEGER,
  executable INTEGER NOT NULL DEFAULT 0 CHECK (executable IN (0, 1)),
  -- The server version the disk's content is based on, and that version's SHA-256. 0: none.
  base_version INTEGER NOT NULL DEFAULT 0 CHECK (base_version >= 0),
  base_sha256 TEXT,
  -- The base version is a delete: a gone file is then up to date with it.
  base_deleted INTEGER NOT NULL DEFAULT 0 CHECK (base_deleted IN (0, 1)),
  -- The newest server version this machine knows of, and whether it is a delete.
  head_version INTEGER NOT NULL DEFAULT 0 CHECK (head_version >= base_version),
  head_deleted INTEGER NOT NULL DEFAULT 0 CHECK (head_deleted IN (0, 1)),
  -- That version's SHA-256, so a fetch cut short after the file was replaced is finished here
  -- rather than taken for an edit.
  head_sha256 TEXT,
  sync TEXT NOT NULL DEFAULT '{pending}' {sync},
  held TEXT {held},
  -- The server's answer: the refusal, or the 409 with the conflict copy.
  answer TEXT CHECK (answer IS NULL OR json_valid(answer)),
  -- A write being sent: its id and exactly what it sends (no SHA-256: a delete). Kept until the
  -- server answers, so a retry sends the same bytes.
  write_id TEXT, write_sha256 TEXT, write_base INTEGER, write_executable INTEGER
    CHECK (write_executable IS NULL OR write_executable IN (0, 1)),
  conflict_of TEXT,
  -- This file is the saved plan of that session.
  plan_of_session TEXT UNIQUE,
  changed_at INTEGER NOT NULL,
  CHECK (personal = (path_key LIKE 'personal/%')),
  CHECK (disk = 'present' OR disk_sha256 IS NULL),
  CHECK (disk = 'gone' OR disk_sha256 IS NOT NULL OR held = '{too_large}'),
  CHECK ((sync = '{held_back}') = (held IS NOT NULL)),
  CHECK ((sync IN ('{refused}','{conflict}')) = (answer IS NOT NULL)),
  CHECK (base_version > 0 OR base_deleted = 0),
  CHECK ((base_version = 0 OR base_deleted = 1) = (base_sha256 IS NULL)),
  -- Up to date: gone with its base a delete (a newer restore may be incoming), or a file the
  -- team has that never was here; or on disk exactly as its base.
  CHECK (sync <> '{synced}' OR (disk = 'gone' AND (base_deleted = 1 OR base_version = 0))
         OR (disk = 'present' AND disk_sha256 = base_sha256)),
  CHECK ((head_version = 0 OR head_deleted = 1) = (head_sha256 IS NULL)),
  CHECK (head_version > 0 OR head_deleted = 0),
  CHECK ((write_id IS NULL) = (write_base IS NULL)),
  CHECK ((write_id IS NULL) = (write_executable IS NULL)),
  CHECK (write_id IS NOT NULL OR write_sha256 IS NULL),
  -- A conflict keeps the write the server answered with its copy.
  CHECK (sync <> '{conflict}' OR write_id IS NOT NULL)
) STRICT;
-- One file per path. A second file that differs only by letter case (possible on Linux) is
-- held back as `bad_name` and stays outside this index.
CREATE UNIQUE INDEX project_files_path ON project_files (project_id, path_key)
  WHERE disk = 'present' AND (held IS NULL OR held <> '{bad_name}');
CREATE INDEX project_files_sync ON project_files (project_id, sync);
CREATE UNIQUE INDEX project_files_write ON project_files (write_id) WHERE write_id IS NOT NULL;

-- Every content this machine saw for a file: its own saves and the versions it pulled.
CREATE TABLE project_file_versions (
  file_id TEXT NOT NULL REFERENCES project_files ON DELETE CASCADE,
  n INTEGER NOT NULL CHECK (n > 0),
  kind TEXT NOT NULL {kind},
  sha256 TEXT, size INTEGER,
  executable INTEGER NOT NULL DEFAULT 0 CHECK (executable IN (0, 1)),
  at INTEGER NOT NULL,
  made_by TEXT NOT NULL {made_by},
  session_id TEXT,
  -- The server's number for this content, once known.
  server_version INTEGER,
  PRIMARY KEY (file_id, n),
  CHECK ((kind = '{delete}') = (sha256 IS NULL)),
  CHECK ((sha256 IS NULL) = (size IS NULL))
) STRICT;

-- When this session was told where the project files are. Set once.
ALTER TABLE sessions ADD COLUMN files_line_at INTEGER;
"#,
        home = check_in::<Home>("home"),
        on = Follow::On.as_str(),
        follow = check_in::<Follow>("follow"),
        ok = FolderState::Ok.as_str(),
        folder_state = check_in::<FolderState>("folder_state"),
        active = ShortcutState::Active.as_str(),
        shortcut_state = check_in::<ShortcutState>("state"),
        pending = FileSync::Pending.as_str(),
        sync = check_in::<FileSync>("sync"),
        held = check_in_or_null::<HeldBack>("held"),
        too_large = HeldBack::TooLarge.as_str(),
        bad_name = HeldBack::BadName.as_str(),
        held_back = FileSync::HeldBack.as_str(),
        refused = FileSync::Refused.as_str(),
        conflict = FileSync::Conflict.as_str(),
        synced = FileSync::Synced.as_str(),
        kind = check_in::<VersionKind>("kind"),
        made_by = check_in::<VersionSource>("made_by"),
        delete = VersionKind::Delete.as_str(),
    )
}

/// The TEMP clock and views, made on every connection.
pub fn views() -> String {
    let now = "(SELECT now FROM temp.clock)";
    let session_status = inline(&SESSION_STATUS, &["s.state", "TRUE"]);
    let session_word = inline(
        &SESSION_WORD,
        &[&session_status, &format!("s.fresh_until > {now}")],
    );
    let claim_status = inline(
        &CLAIM_STATUS,
        &["c.state", &format!("c.lease_until > {now}"), "sn.status"],
    );
    let in_review = format!(
        "EXISTS (SELECT 1 FROM main.pull_requests p WHERE p.item_id = i.id AND p.state = '{}')",
        PullRequestState::Open.as_str()
    );
    let item_status = inline(
        &ITEM_STATUS,
        &["i.tracker_state", &in_review, "hc.status", "i.intake"],
    );
    let last_upload = |entity: &str| {
        format!(
            "(SELECT o.upload FROM main.outbox o WHERE o.entity = {entity} ORDER BY o.seq DESC LIMIT 1)"
        )
    };
    let session_share = inline(&SHARE_STATUS, &["r.home", &last_upload("s.id")]);
    let item_share = inline(&SHARE_STATUS, &["r.home", &last_upload("i.id")]);
    let held = ClaimState::Held.as_str();
    let file_word = inline(
        &FILE_WORD,
        &[
            "p.home",
            "f.sync",
            "(f.head_version > f.base_version AND NOT (f.head_deleted = 1 AND f.disk = 'gone')
              AND f.presence IS NOT 'not_here')",
        ],
    );
    format!(
        r#"
CREATE TEMP TABLE clock (one INTEGER PRIMARY KEY CHECK (one = 1), now INTEGER NOT NULL);
INSERT INTO temp.clock VALUES (1, 0);

CREATE TEMP VIEW session_now AS
SELECT s.*, {session_status} AS status, {session_word} AS word, {session_share} AS share
FROM main.sessions s JOIN main.repositories r ON r.id = s.repository_id;

CREATE TEMP VIEW claim_now AS
SELECT c.*, {claim_status} AS status
FROM main.claims c JOIN temp.session_now sn ON sn.id = c.session_id;

CREATE TEMP VIEW item_now AS
SELECT i.*, hc.id AS claim_id, hc.session_id AS holder, hc.status AS claim_status,
  hc.lease_until AS lease_until, {item_status} AS status, {item_share} AS share
FROM main.items i
  JOIN main.repositories r ON r.id = i.repository_id
  LEFT JOIN temp.claim_now hc ON hc.item_id = i.id AND hc.state = '{held}';

-- The word a screen shows for a file on this machine, from the one rule. `incoming`: the team
-- has a newer version than the one on disk.
CREATE TEMP VIEW project_file_words AS
SELECT f.id, f.project_id, f.path, {file_word} AS word
FROM main.project_files f JOIN main.projects p ON p.id = f.project_id;
"#
    )
}

#[cfg(test)]
mod tests {
    //! The views give the Rust rule's answer for every combination of stored facts: the store's
    //! use of the rules, row by row. (`rules` itself tests the rule texts in SQLite and Postgres.)

    use crate::Store;
    use crate::test_support::T0;
    use rules::claim::{ClaimState, ClaimStatus, claim_status};
    use rules::item::{Intake, ItemStatus, TrackerState, item_status};
    use rules::repository::{Home, ShareStatus, UploadState, share_status};
    use rules::session::{SessionState, SessionWord, session_status, session_word};
    use rules::{ClosedList, Millis};
    use rusqlite::params;

    fn insert_session(s: &Store, id: &str, state: SessionState, fresh: bool) {
        let closed = !state.is_open();
        s.conn()
            .execute(
                "INSERT INTO sessions (id, repository_id, agent, external_id, machine_id,
                   state, pause_reason, started_at, last_event_at, last_event_seq, fresh_until, ended_at)
                 VALUES (?1, 'r', 'claude-code', ?1, 'm', ?2, ?3, 0, 0, 0, ?4, ?5)",
                params![
                    id,
                    state.as_str(),
                    (state == SessionState::Paused).then_some("error"),
                    if fresh { T0.0 + 1 } else { T0.0 },
                    closed.then_some(1),
                ],
            )
            .unwrap();
    }

    fn store() -> Store {
        let s = Store::open_in_memory().unwrap();
        s.conn()
            .execute(
                "INSERT INTO repositories (id, root_key, name) VALUES ('r', 'k', 'n')",
                [],
            )
            .unwrap();
        s.conn()
            .execute("UPDATE temp.clock SET now = ?1", [T0.0])
            .unwrap();
        s
    }

    #[test]
    fn session_status_and_word_follow_the_rules() {
        let s = store();
        let mut n = 0;
        for &state in SessionState::ALL {
            for fresh in [false, true] {
                let id = format!("s{n}");
                n += 1;
                insert_session(&s, &id, state, fresh);
                let (status, word): (String, String) = s
                    .conn()
                    .query_row(
                        "SELECT status, word FROM temp.session_now WHERE id = ?1",
                        [&id],
                        |r| Ok((r.get(0)?, r.get(1)?)),
                    )
                    .unwrap();
                let want = session_status(state, true);
                assert_eq!(status, want.as_str(), "{state} {fresh}");
                assert_eq!(word, session_word(want, fresh).as_str(), "{state} {fresh}");
                let _: SessionWord = word.parse().unwrap();
            }
        }
    }

    #[test]
    fn claim_and_item_status_follow_the_rules() {
        let s = store();
        let mut n = 0;
        for &session in SessionState::ALL {
            for &claim in ClaimState::ALL {
                for lease_left in [false, true] {
                    for &tracker in TrackerState::ALL {
                        for in_review in [false, true] {
                            for &intake in Intake::ALL {
                                n += 1;
                                let (sid, iid, cid) =
                                    (format!("s{n}"), format!("i{n}"), format!("c{n}"));
                                insert_session(&s, &sid, session, true);
                                s.conn()
                                    .execute(
                                        "INSERT INTO items (id, repository_id, source, title, tracker_state,
                                           intake, created_at) VALUES (?1, 'r', 'local', 't', ?2, ?3, 0)",
                                        params![iid, tracker.as_str(), intake.as_str()],
                                    )
                                    .unwrap();
                                if in_review {
                                    s.conn()
                                        .execute(
                                            "INSERT INTO pull_requests (repository_id, number, item_id, state,
                                               head_sha, github_updated_at) VALUES ('r', ?1, ?2, 'open', 'x', 0)",
                                            params![n, iid],
                                        )
                                        .unwrap();
                                }
                                let lease = if lease_left { T0 + Millis::SECOND } else { T0 };
                                s.conn()
                                    .execute(
                                        "INSERT INTO claims (id, item_id, session_id, state, lease_until,
                                           created_at, ended_at) VALUES (?1, ?2, ?3, ?4, ?5, 0, ?6)",
                                        params![
                                            cid,
                                            iid,
                                            sid,
                                            claim.as_str(),
                                            lease.0,
                                            (claim != ClaimState::Held).then_some(1)
                                        ],
                                    )
                                    .unwrap();
                                let got: String = s
                                    .conn()
                                    .query_row(
                                        "SELECT status FROM temp.claim_now WHERE id = ?1",
                                        [&cid],
                                        |r| r.get(0),
                                    )
                                    .unwrap();
                                let want =
                                    claim_status(claim, lease_left, session_status(session, true));
                                assert_eq!(got, want.as_str(), "{claim} {lease_left} {session}");
                                // The item reads its held claim only.
                                let held = (claim == ClaimState::Held).then_some(want);
                                let got: String = s
                                    .conn()
                                    .query_row(
                                        "SELECT status FROM temp.item_now WHERE id = ?1",
                                        [&iid],
                                        |r| r.get(0),
                                    )
                                    .unwrap();
                                assert_eq!(
                                    got,
                                    item_status(tracker, in_review, held, intake).as_str(),
                                    "{tracker} {in_review} {held:?} {intake}"
                                );
                                let _: ItemStatus = got.parse().unwrap();
                                let _: ClaimStatus = want;
                            }
                        }
                    }
                }
            }
        }
        // Items with no claim at all.
        for &tracker in TrackerState::ALL {
            for &intake in Intake::ALL {
                n += 1;
                let iid = format!("i{n}");
                s.conn()
                    .execute(
                        "INSERT INTO items (id, repository_id, source, title, tracker_state, intake, created_at)
                         VALUES (?1, 'r', 'local', 't', ?2, ?3, 0)",
                        params![iid, tracker.as_str(), intake.as_str()],
                    )
                    .unwrap();
                let got: String = s
                    .conn()
                    .query_row(
                        "SELECT status FROM temp.item_now WHERE id = ?1",
                        [&iid],
                        |r| r.get(0),
                    )
                    .unwrap();
                assert_eq!(got, item_status(tracker, false, None, intake).as_str());
            }
        }
    }

    #[test]
    fn share_status_follows_the_rules() {
        let s = store();
        insert_session(&s, "s", SessionState::Working, true);
        let uploads: Vec<Option<UploadState>> = UploadState::ALL
            .iter()
            .copied()
            .map(Some)
            .chain([None])
            .collect();
        for &home in Home::ALL {
            for upload in &uploads {
                s.conn().execute("DELETE FROM outbox", []).unwrap();
                s.conn()
                    .execute(
                        "UPDATE repositories SET home = ?1, team_id = CASE WHEN ?1 = 'machine' THEN NULL ELSE 't' END",
                        [home.as_str()],
                    )
                    .unwrap();
                if let Some(u) = upload {
                    s.conn()
                        .execute(
                            "INSERT INTO outbox (repository_id, change_id, kind, entity, body, at, upload, answer)
                             VALUES ('r', 'c', 'change', 's', '{}', 0, ?1, ?2)",
                            params![u.as_str(), (*u == UploadState::Refused).then_some("{}")],
                        )
                        .unwrap();
                }
                let got: String = s
                    .conn()
                    .query_row(
                        "SELECT share FROM temp.session_now WHERE id = 's'",
                        [],
                        |r| r.get(0),
                    )
                    .unwrap();
                assert_eq!(
                    got,
                    share_status(home, *upload).as_str(),
                    "{home} {upload:?}"
                );
                let _: ShareStatus = got.parse().unwrap();
            }
        }
    }

    #[test]
    fn impossible_rows_are_refused_by_the_table() {
        let s = store();
        let bad = [
            // A paused session without its reason.
            "INSERT INTO sessions (id, repository_id, agent, external_id, machine_id, state,
               started_at, last_event_at, last_event_seq, fresh_until) VALUES
               ('x', 'r', 'claude-code', 'x', 'm', 'paused', 0, 0, 0, 0)",
            // An ended session without its end time.
            "INSERT INTO sessions (id, repository_id, agent, external_id, machine_id, state,
               started_at, last_event_at, last_event_seq, fresh_until) VALUES
               ('x', 'r', 'claude-code', 'x', 'm', 'ended', 0, 0, 0, 0)",
            // A word the rules don't know.
            "INSERT INTO sessions (id, repository_id, agent, external_id, machine_id, state,
               started_at, last_event_at, last_event_seq, fresh_until) VALUES
               ('x', 'r', 'claude-code', 'x', 'm', 'sleeping', 0, 0, 0, 0)",
            // A team home without a team.
            "INSERT INTO repositories (id, root_key, name, home) VALUES ('r2', 'k2', 'n', 'team')",
            // A GitHub item without its number.
            "INSERT INTO items (id, repository_id, source, title, created_at, tracker_updated_at)
               VALUES ('i', 'r', 'github', 't', 0, 0)",
            // A refused outbox row without the answer.
            "INSERT INTO outbox (repository_id, change_id, kind, entity, body, at, upload)
               VALUES ('r', 'c', 'change', 'e', '{}', 0, 'refused')",
        ];
        for sql in bad {
            assert!(s.conn().execute(sql, []).is_err(), "accepted: {sql}");
        }
        // Two held claims on one item.
        insert_session(&s, "a", SessionState::Working, true);
        insert_session(&s, "b", SessionState::Working, true);
        s.conn()
            .execute(
                "INSERT INTO items (id, repository_id, source, title, created_at) VALUES ('i', 'r', 'local', 't', 0)",
                [],
            )
            .unwrap();
        s.conn()
            .execute(
                "INSERT INTO claims (id, item_id, session_id, lease_until, created_at) VALUES ('c1', 'i', 'a', 0, 0)",
                [],
            )
            .unwrap();
        assert!(
            s.conn()
                .execute(
                    "INSERT INTO claims (id, item_id, session_id, lease_until, created_at) VALUES ('c2', 'i', 'b', 0, 0)",
                    [],
                )
                .is_err()
        );
        // Claimed paths: the same verdicts as `rules::claim::check_claim_path`.
        for path in [
            "/abs",
            "a/../b",
            "a*",
            "a\\b",
            "C:/x",
            "",
            "..",
            "../a",
            "a/..",
            "a/../",
            "app/[...slug]/page.tsx",
            "notes/v1..v2.md",
            "..hidden",
            "src/",
            "a",
        ] {
            let stored = s
                .conn()
                .execute(
                    "INSERT INTO claim_paths (claim_id, path, mode) VALUES ('c1', ?1, 'shared')",
                    [path],
                )
                .is_ok();
            assert_eq!(
                stored,
                rules::claim::check_claim_path(path).is_ok(),
                "{path}"
            );
        }
    }
}

#[cfg(test)]
mod migration_tests {
    use super::*;
    use crate::Store;
    use rusqlite::{Connection, OptionalExtension};

    /// Realistic rows added at each version, in the schema of that version: what a person's
    /// store holds by then. A new version adds its own.
    const ROWS_ADDED_AT: &[(i64, &str)] = &[
        (
            1,
            r#"
INSERT INTO machine (one, id, hardware_id, name) VALUES (1, 'mach-1', 'hw-1', 'ana-mac');
INSERT INTO repositories (id, root_key, name) VALUES ('repo-here', 'path:/work/notes', 'notes');
INSERT INTO repositories (id, root_key, name, home, team_id, team_repository_id, version)
  VALUES ('repo-team', 'github:1001', 'shop', 'team', 'team-1', 'srv-repo-1', 3);
INSERT INTO sessions (id, repository_id, handle, agent, external_id, machine_id, state,
    started_at, last_event_at, last_event_seq, fresh_until, title, transcript_path)
  VALUES ('sess-working', 'repo-team', 's_aaaaaa', 'claude-code', 'conv-1', 'mach-1', 'working',
    1000, 2000, 7, 900000, 'Fix the login page', '/home/ana/.claude/x.jsonl');
INSERT INTO sessions (id, repository_id, handle, agent, external_id, machine_id, state,
    pause_reason, started_at, last_event_at, last_event_seq, fresh_until)
  VALUES ('sess-paused', 'repo-team', 's_bbbbbb', 'codex', 'conv-2', 'mach-1', 'paused',
    'rate_limit', 1000, 3000, 4, 900000);
INSERT INTO sessions (id, repository_id, handle, agent, external_id, machine_id, state,
    started_at, last_event_at, last_event_seq, fresh_until, ended_at)
  VALUES ('sess-ended', 'repo-here', 's_cccccc', 'claude-code', 'conv-3', 'mach-1', 'ended',
    500, 600, 3, 900, 600);
INSERT INTO items (id, repository_id, source, number, title, tracker_updated_at, created_at)
  VALUES ('item-42', 'repo-team', 'github', 42, 'Fix the login page', 100, 100);
INSERT INTO items (id, repository_id, source, title, created_at, started_by)
  VALUES ('item-note', 'repo-here', 'local', 'Tidy the notes', 600, 'sess-ended');
INSERT INTO pull_requests (repository_id, number, item_id, state, head_sha, github_updated_at)
  VALUES ('repo-team', 7, 'item-42', 'open', 'abc123', 2000);
INSERT INTO claims (id, item_id, session_id, lease_until, created_at, paths_version)
  VALUES ('claim-1', 'item-42', 'sess-working', 900000, 1500, 2);
INSERT INTO claims (id, item_id, session_id, state, lease_until, created_at, ended_at)
  VALUES ('claim-old', 'item-note', 'sess-ended', 'released', 600, 550, 600);
INSERT INTO claim_paths (claim_id, path, mode) VALUES ('claim-1', 'src/login/', 'exclusive');
INSERT INTO touches (session_id, path, first_at, last_at)
  VALUES ('sess-working', 'src/login/form.rs', 1800, 1900);
INSERT INTO prompts (session_id, seq, at, text) VALUES ('sess-working', 1, 1000, 'Fix the login');
INSERT INTO applied_keys (key, at) VALUES ('conv-1:7', 2000);
INSERT INTO outbox (repository_id, change_id, kind, entity, body, at)
  VALUES ('repo-team', 'chg-1', 'request', 'claim-1',
    '{"route":"claim","params":["claim-1"],"body":{"item":"item-42","session":"sess-working"}}', 1500);
INSERT INTO outbox (repository_id, change_id, kind, entity, body, at, upload, answer)
  VALUES ('repo-team', 'chg-2', 'request', 'claim-1',
    '{"route":"claim_release","params":["claim-1"],"body":{"session":"sess-working"}}', 1600,
    'refused', '{"error":{"code":"stale","message":"Stale."}}');
INSERT INTO join_mappings (repository_id, local_id, shared_id)
  VALUES ('repo-team', 'item-42', 'srv-item-42');
INSERT INTO team_copies (repository_id, last_seq, as_of, board)
  VALUES ('repo-team', 12, 2500, '{BOARD}');
"#,
        ),
        (
            2,
            r#"
INSERT INTO takeovers (id, item_id, from_session, reason, state, offered_at, offered_until)
  VALUES ('take-1', 'item-42', 'sess-paused', 'limit', 'offered', 3000, 3600000);
"#,
        ),
        (
            3,
            r#"
INSERT INTO items (id, repository_id, source, number, title, tracker_updated_at, created_at)
  VALUES ('item-43', 'repo-team', 'github', 43, 'Speed up the search', 100, 3000);
INSERT INTO takeovers (id, item_id, from_session, on_server, reason, state, offered_at,
    offered_until)
  VALUES ('take-team', 'item-43', 'sess-of-a-teammate', 1, 'limit', 'offered', 3100, 3600000);
"#,
        ),
        (
            4,
            r#"
INSERT INTO checkouts (repository_id, folder, first_seen_at, last_seen_at)
  VALUES ('repo-team', '/home/ana/work/shop', 1000, 2000);
INSERT INTO checkouts (repository_id, folder, first_seen_at, last_seen_at)
  VALUES ('repo-team', '/home/ana/work/shop-fix-login', 1500, 1500);
INSERT INTO setup_changes (id, tool, file, sha_before, pieces, created, created_file, backup,
    state, changed_ms)
  VALUES ('chg-claude', 'claude-code', '/home/ana/.claude/settings.json',
    'aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa',
    '["\"hooks\": {}"]', '[["hooks"]]', 0, '/home/ana/.rondun/backups/settings.json.1',
    'applied', 900);
-- A file connect created: there was none before, so there is no hash and no copy.
INSERT INTO setup_changes (id, tool, file, sha_before, pieces, created, created_file, backup,
    state, changed_ms)
  VALUES ('chg-codex', 'codex', '/home/ana/.codex/hooks.json', NULL,
    '["{\n  \"hooks\": {}\n}\n"]', '[["hooks"]]', 1, NULL, 'applied', 950);
"#,
        ),
        (
            5,
            r#"
INSERT INTO tool_processes (session_id, pid, started, seen_at)
  VALUES ('sess-working', 4242, 1700000000, 2000);
"#,
        ),
        (
            6,
            r#"
INSERT INTO projects (id, name, folder) VALUES ('proj-here', 'notes', 'notes');
INSERT INTO projects (id, name, home, team_id, folder, cursor)
  VALUES ('proj-team', 'shop', 'team', 'team-1', 'shop', 12);
INSERT INTO projects (id, name, home, team_id, read_only, folder)
  VALUES ('proj-lib', 'lib', 'team', 'team-1', 1, 'lib');
INSERT INTO project_repositories (repository_id, project_id) VALUES ('repo-here', 'proj-here');
INSERT INTO project_repositories (repository_id, project_id) VALUES ('repo-team', 'proj-team');
INSERT INTO project_shortcuts (id, repository_id, source_project_id, source_name, prefix)
  VALUES ('short-1', 'repo-team', 'proj-lib', 'lib', 'docs/');
-- Synced, with two versions.
INSERT INTO project_files (id, project_id, path, path_key, personal, disk, disk_sha256,
    disk_size, base_version, base_sha256, head_version, head_sha256, sync, changed_at)
  VALUES ('file-synced', 'proj-team', 'docs/a.md', 'docs/a.md', 0, 'present', 'aa', 2, 2, 'aa',
    2, 'aa', 'synced', 100);
INSERT INTO project_file_versions (file_id, n, kind, sha256, size, at, made_by, server_version)
  VALUES ('file-synced', 1, 'write', 'a0', 1, 50, 'folder', 1),
         ('file-synced', 2, 'write', 'aa', 2, 100, 'team', 2);
-- Pending, with its write claimed.
INSERT INTO project_files (id, project_id, path, path_key, personal, disk, disk_sha256,
    disk_size, base_version, base_sha256, head_version, head_sha256, sync, write_id, write_sha256,
    write_base, write_executable, changed_at)
  VALUES ('file-pending', 'proj-team', 'Notes.md', 'notes.md', 0, 'present', 'bb', 3, 1, 'b0',
    1, 'b0', 'pending', 'write-1', 'bb', 1, 0, 200);
-- Held back: too large, never read.
INSERT INTO project_files (id, project_id, path, path_key, personal, disk, disk_size, sync,
    held, changed_at)
  VALUES ('file-big', 'proj-team', 'big.bin', 'big.bin', 0, 'present', 2000000, 'held_back',
    'too_large', 300);
-- A conflict: the server's 409 is kept with the write it answered.
INSERT INTO project_files (id, project_id, path, path_key, personal, disk, disk_sha256,
    disk_size, base_version, base_sha256, head_version, head_sha256, sync, answer, write_id,
    write_sha256, write_base, write_executable, plan_of_session, changed_at)
  VALUES ('file-conflict', 'proj-team', 'personal/plan.md', 'personal/plan.md', 1, 'present',
    'cc', 4, 1, 'c0', 3, 'c3', 'conflict', '{"error":{"code":"stale"}}', 'write-2', 'cc', 1, 0,
    'sess-working', 400);
UPDATE sessions SET files_line_at = 2500 WHERE id = 'sess-working';
"#,
        ),
        (
            7,
            r#"
-- A plan read for its item, and one read that names none.
INSERT INTO project_files (id, project_id, path, path_key, personal, disk, disk_sha256,
    disk_size, sync, plan_item, plan_item_sha256, changed_at)
  VALUES ('file-plan-42', 'proj-team', 'personal/plans/2026-12-13-42-fix-the-login-page.md',
    'personal/plans/2026-12-13-42-fix-the-login-page.md', 1, 'present', 'dd', 9, 'pending',
    '#42', 'dd', 500);
INSERT INTO project_files (id, project_id, path, path_key, personal, disk, disk_sha256,
    disk_size, sync, plan_item_sha256, changed_at)
  VALUES ('file-plan-none', 'proj-team', 'personal/plans/2026-12-13-s-aaaaaa.md',
    'personal/plans/2026-12-13-s-aaaaaa.md', 1, 'present', 'ee', 9, 'pending', 'ee', 500);
UPDATE sessions SET files_line_item = 'item-42' WHERE id = 'sess-working';
"#,
        ),
        (
            8,
            r#"
INSERT INTO teams (id, name, role, is_personal, updated_at)
  VALUES ('team-1', 'Acme', 'owner', 0, 500);
INSERT INTO session_project_access (session_id, project_id, path, access, source, at)
  VALUES ('sess-working', 'proj-team', 'notes/rollout.md', 'write', 'MCP write', 500);
"#,
        ),
        (
            9,
            r#"
INSERT INTO tool_heartbeats (agent, last_event_at)
  VALUES ('antigravity', 500);
"#,
        ),
        (
            10,
            r#"
INSERT INTO stops (id, session_id, source_seq, kind, state, stopped_at)
  VALUES ('stop-1', 'sess-paused', 1, 'limit', 'open', 500);
INSERT INTO launches (id,takeover_id,agent,folder,fenced,state,socket,started_at)
  VALUES ('launch-1','take-1','codex','/work',1,'preparing','socket',500);
INSERT INTO tallies VALUES ('2026-W53','repo-team','edit_warning',2);
INSERT INTO fence_probes VALUES ('codex','1','test','refused','probe_failed',500);
UPDATE machine_settings SET continue_with = 'codex', team_features = 'on', version = 3;
"#,
        ),
        (
            11,
            "UPDATE takeovers SET accepted_at=500, tests_offset=0 WHERE id='take-1';",
        ),
        (
            12,
            "INSERT INTO loop_watch(session_id,last_change_at) VALUES ('sess-working', 500);",
        ),
        (
            13,
            "UPDATE loop_watch SET folder='/work/app' WHERE session_id='sess-working';",
        ),
        (
            14,
            "UPDATE machine_settings SET pilot_id='00000000-0000-4000-8000-000000000001', share_counts='on', pilot_phase='baseline';
INSERT INTO pilot_sends (pilot_id, kind, week, counts, made_at)
  VALUES ('00000000-0000-4000-8000-000000000001', 'counts', '2026-W53', '{}', 500);
INSERT INTO restatement_grades VALUES ('take-1', 'right', 500);",
        ),
        (
            15,
            "UPDATE loop_watch SET tool_fingerprint = zeroblob(32), tool_repeats = 2 WHERE session_id = 'sess-working';",
        ),
        (
            16,
            "INSERT INTO claim_paths (claim_id, path, mode)
  VALUES ('claim-1', 'app/[...slug]/page.tsx', 'shared');",
        ),
        (
            17,
            "UPDATE sessions SET save_nudge_at = 3000 WHERE id = 'sess-working';",
        ),
        (
            18,
            "INSERT INTO asides (card, subject, mark, until, at)
  VALUES ('your_turn', 'sess-working', 'session:waiting:2000', NULL, 2500);",
        ),
        (
            19,
            "UPDATE sessions SET limit_resets_at = 9000 WHERE id = 'sess-working';",
        ),
        (
            20,
            r#"UPDATE projects SET share_refused = '{"code":"name_taken","message":"Taken."}';"#,
        ),
        (
            21,
            r#"UPDATE machine_settings SET new_repositories = 'machine';
INSERT INTO repositories (id, root_key, name, placing, team_copy)
  VALUES ('repo-new', 'github:1002', 'site', 1,
    '{"team":"team-2","team_name":"Acme","repository":{"id":"srv-repo-2","name":"site","home":"team","team":"team-2"},"root_key":"github:1002"}');
INSERT INTO moves (id, from_team, to_team, history, at) VALUES ('move-1', 'team-1', 'team-2', 'from_now', 2400);
INSERT INTO move_repositories (move_id, repository_id) VALUES ('move-1', 'repo-team');
INSERT INTO join_sessions (session_id, repository_id, carried) VALUES ('sess-paused', 'repo-team', 0);
UPDATE teams SET cloud = '{"access":"trial","trial_ends":1800000000000}';"#,
        ),
        (
            22,
            r#"UPDATE projects SET bucket = 1 WHERE id = 'proj-team';
-- A big file sent from here, its newest version in the bucket.
INSERT INTO project_files (id, project_id, path, path_key, personal, disk, disk_sha256,
    disk_size, base_version, base_sha256, head_version, head_sha256, sync, changed_at, presence,
    head_size, head_place, head_kind, head_media_type, head_facts, head_preview)
  VALUES ('file-video', 'proj-team', 'media/demo.mp4', 'media/demo.mp4', 0, 'present', 'ff',
    40000000, 1, 'ff', 1, 'ff', 'synced', 600, 'here', 40000000, 'bucket', 'video', 'video/mp4',
    '{"width":1920,"height":1080}', 'none');
-- A teammate's big file, not on this machine.
INSERT INTO project_files (id, project_id, path, path_key, personal, disk, base_version,
    base_sha256, head_version, head_sha256, sync, changed_at, presence, head_size, head_place)
  VALUES ('file-away', 'proj-team', 'media/raw.mov', 'media/raw.mov', 0, 'gone', 2, '11', 2,
    '11', 'synced', 700, 'not_here', 900000000, 'bucket');
INSERT INTO file_transfers (file_id, direction, version, sha256, total_bytes, done_bytes,
    started_at)
  VALUES ('file-video', 'sending', 0, 'ff', 40000000, 16777216, 650);
UPDATE files_settings SET fetch_up_to = 104857600, version = 2;"#,
        ),
        (
            23,
            "UPDATE project_files SET fetch_failed = 'bad_bytes', fetch_failed_version = 2
               WHERE id = 'file-away';",
        ),
        (
            24,
            "INSERT INTO project_files (id, project_id, path, path_key, personal, disk,
                 disk_size, disk_mtime_ns, sync, held, changed_at)
               VALUES ('file-waits', 'proj-team', 'media/new.mov', 'media/new.mov', 0, 'present',
                 90000000, 800, 'held_back', 'ask_to_send', 800);",
        ),
        (25, "INSERT INTO removed_projects (id) VALUES ('removed');"),
        (26, "INSERT INTO tool_heartbeats VALUES ('opencode', 900);"),
        (
            27,
            r#"INSERT INTO message_deliveries (session_id, message_id, state, view, sent_at)
  VALUES ('sess-working', 'message-1', 'waiting', '{}', 2000);
INSERT INTO message_deliveries (session_id, message_id, state, view, giving_until, sent_at)
  VALUES ('sess-working', 'message-2', 'giving', '{}', 2500, 2001);
INSERT INTO message_deliveries (session_id, message_id, state, sent_at, given_at)
  VALUES ('sess-working', 'message-3', 'given', 2002, 2600);
UPDATE team_copies SET messages_seq = last_seq, messages_as_of = as_of;"#,
        ),
        (
            28,
            r#"UPDATE sessions SET worked_seq = 6, worked_at = 1900 WHERE id = 'sess-working';
INSERT INTO session_project_access (session_id, project_id, path, access, source, at, first_at)
  VALUES ('sess-working', 'proj-team', 'plans/shop.md', 'write', 'MCP write', 1900, 1600);
INSERT INTO session_links VALUES
  ('sess-paused', 3, 1500, 'sess-working', 6, 'linked', 'file-away', 2100);
INSERT INTO session_links VALUES
  ('sess-paused', 3, 1500, 'sess-ended', 2, 'dismissed', NULL, 2000);"#,
        ),
        (
            29,
            r#"UPDATE machine_settings SET link_questions = 'off';
UPDATE machine SET person_id = 'user-ana';
INSERT INTO earlier_stops VALUES
  ('sess-working', 2, 1200, 4, 1700, 'sess-paused', 3, 1500);
INSERT INTO session_links (from_session, from_mark, from_at, to_session, to_mark, state, at,
    back_at, sent)
  VALUES ('sess-working', 2, 1200, 'sess-paused', 3, 'linked', 2200, 1700, 'linked');
INSERT INTO team_links VALUES ('repo-team', 'sess-working', 'sess-elsewhere', 1900, 2300,
  'linked', 2400, '{}', NULL);"#,
        ),
        (
            30,
            "UPDATE project_repositories SET placed_by = 'rondun', placed_at = 700
  WHERE repository_id = 'repo-team';
INSERT INTO left_projects (repository_id, project_id) VALUES ('repo-team', 'proj-here');
INSERT INTO left_projects (repository_id, project_id, now_in)
  VALUES ('repo-here', 'proj-here', 'proj-team');
INSERT INTO gone_folders (folder, how, project_id) VALUES ('shop-2', 'joined', 'proj-team');
INSERT INTO gone_folders (folder, how, repository_id) VALUES ('shop-3', 'cleared', 'repo-team');
INSERT INTO project_files (id, project_id, path, path_key, personal, disk, disk_size, sync, held,
    changed_at)
  VALUES ('file-meanwhile', 'proj-team', 'meanwhile.mov', 'meanwhile.mov', 0, 'present', 90000000,
    'held_back', 'not_shared', 900);
UPDATE repositories SET became = 'repo-team' WHERE id = 'repo-here';",
        ),
        (
            31,
            "UPDATE machine_settings SET continue_with = 'opencode', version = version + 1;",
        ),
        (
            32,
            "INSERT INTO waiting_contents (project_id, size) VALUES ('proj-team', 80000000);
INSERT INTO waiting_contents (project_id, size, sha256) VALUES ('proj-team', 3, 'aa');
UPDATE session_links SET sent = 'linked', sent_plan = 'file-away' WHERE plan_file = 'file-away';",
        ),
        (
            33,
            r#"INSERT INTO successors (session_id, repository_id, to_session)
  VALUES ('sess-elsewhere', 'repo-team', 'sess-working');
INSERT INTO sent_messages (id, key, repository_id, why, kind, from_session, from_whom, named,
    first_to, state, under_id, to_session, body)
  VALUES ('message-4', 'message-4', 'repo-team', 'sent', 'notice', 'sess-working', 's_working',
    'sess-elsewhere', 'sess-elsewhere', 'queued', 'message-4', 'sess-elsewhere',
    'The tests moved.');
INSERT INTO sent_messages (id, key, repository_id, why, kind, from_whom, named, first_to, state,
    under_id, to_session, body, sent_at, taken_seq)
  VALUES ('message-5', 'message-5', 'repo-team', 'found', 'question', 'Ana', 'sess-elsewhere',
    'sess-elsewhere', 'under_way', 'message-6', 'sess-other', 'Which port?', 2700, 8);
INSERT INTO sent_messages (id, key, repository_id, why, kind, named, first_to, state, under_id,
    to_session, done_at)
  VALUES ('message-7', 'message-7', 'repo-team', 'sent', 'notice', 'sess-elsewhere',
    'sess-elsewhere', 'heard', 'message-7', 'sess-elsewhere', 2800);
INSERT INTO sent_messages (id, key, repository_id, why, kind, from_session, named, first_to, state,
    under_id, to_session, done_at, line)
  VALUES ('message-9', 'message-9', 'repo-team', 'sent', 'notice', 'sess-working',
    'sess-elsewhere', 'sess-elsewhere', 'not_arrived', 'message-9', 'sess-elsewhere', 2800,
    'Your notice did not arrive.');
INSERT INTO sent_messages (id, key, repository_id, why, kind, from_session, named, first_to, state,
    under_id, to_session, done_at)
  VALUES ('message-10', 'message-10', 'repo-team', 'sent', 'notice', 'sess-working',
    'sess-elsewhere', 'sess-elsewhere', 'told', 'message-10', 'sess-elsewhere', 2800);
INSERT INTO sent_messages (id, key, repository_id, why, kind, from_session, from_whom, state,
    under_id, body, sent_at, taken_seq)
  VALUES ('message-11', 'message-11', 'repo-team', 'sent', 'question', 'sess-working', 's_working',
    'under_way', 'message-11', 'To the item: which port?', 2700, 8);
INSERT INTO message_deliveries (session_id, message_id, state, view, sent_at, for_session)
  VALUES ('sess-working', 'message-8', 'waiting', '{}', 2003, 'sess-elsewhere');"#,
        ),
        (
            34,
            r#"INSERT INTO successors (session_id, repository_id, to_session, known_at)
  VALUES ('sess-further', 'repo-team', 'sess-elsewhere', 2700);
INSERT INTO sent_messages (id, key, repository_id, why, kind, from_session, named, first_to,
    since, state, under_id, to_session, body, sent_at, taken_seq, done_at, line)
  VALUES ('message-12', 'message-12', 'repo-team', 'sent', 'notice', 'sess-working',
    'sess-elsewhere', 'sess-elsewhere', 'sess-elsewhere', 'not_arrived', 'message-12',
    'sess-elsewhere', 'The tests moved.', 2700, 8, 2800, 'Your notice was not heard yet.');
INSERT INTO sent_messages (id, key, repository_id, why, kind, from_session, named, first_to,
    since, state, under_id, to_session, body, sent_at, taken_seq, done_at)
  VALUES ('message-13', 'message-13', 'repo-team', 'sent', 'notice', 'sess-working',
    'sess-elsewhere', 'sess-elsewhere', 'sess-elsewhere', 'told', 'message-13',
    'sess-elsewhere', 'The docs moved.', 2700, 8, 2800);
INSERT INTO sent_messages (id, key, repository_id, why, kind, from_session, named, first_to,
    since, state, under_id, to_session, done_at, line)
  VALUES ('message-14', 'message-14', 'repo-team', 'sent', 'notice', 'sess-working',
    'sess-elsewhere', 'sess-elsewhere', 'sess-elsewhere', 'refused', 'message-14',
    'sess-elsewhere', 2800, 'The team refused it.');
-- Found with two sessions on its way.
INSERT INTO sent_messages (id, key, repository_id, why, kind, from_whom, named, first_to, since,
    state, under_id, to_session, body, sent_at, taken_seq)
  VALUES ('message-15', 'message-15', 'repo-team', 'found', 'notice', 'Ana', 'sess-elsewhere',
    'sess-elsewhere', 'sess-elsewhere', 'under_way', 'message-15', 'sess-elsewhere', 'Hi', 2700, 8),
    ('message-15', 'message-15', 'repo-team', 'found', 'notice', 'Ana', 'sess-elsewhere',
    'sess-elsewhere', 'sess-other', 'under_way', 'message-16', 'sess-other', 'Hi', 2700, 8);"#,
        ),
        (
            35,
            "UPDATE projects SET sending = 'asks_first' WHERE id = 'proj-team';",
        ),
        (
            36,
            "UPDATE projects SET cursor = 9 WHERE id = 'proj-team';",
        ),
    ];

    #[test]
    fn version_11_store_with_paused_sessions_migrates_to_12_keeping_pause_reasons() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("PRAGMA foreign_keys=OFF").unwrap();
        for (_, step) in MIGRATIONS.iter().take(11) {
            conn.execute_batch(&step().replace(",'person'", "").replace(", 'person'", ""))
                .unwrap();
        }
        conn.execute_batch(
            "INSERT INTO repositories(id,root_key,name) VALUES ('r','path:/shop','Shop');",
        )
        .unwrap();
        for reason in ["rate_limit", "billing", "error"] {
            conn.execute("INSERT INTO sessions(id,repository_id,agent,external_id,machine_id,state,pause_reason,started_at,last_event_at,last_event_seq,fresh_until,files_line_at,files_line_item) VALUES (?1,'r','codex',?1,'m','paused',?1,1,2,3,4,55,'note')",[reason]).unwrap();
        }
        assert!(
            conn.execute("UPDATE sessions SET pause_reason='person'", [])
                .is_err()
        );
        conn.execute_batch("PRAGMA user_version=11").unwrap();
        let db = Store::setup(conn).unwrap();
        assert_eq!(db.conn().query_row("SELECT count(*) FROM sessions WHERE id=pause_reason AND files_line_at=55 AND files_line_item='note'",[],|r|r.get::<_,i64>(0)).unwrap(),3);
        assert_eq!(
            db.conn()
                .execute("UPDATE sessions SET pause_reason='person'", [])
                .unwrap(),
            3
        );
    }

    #[test]
    fn version_15_clears_stale_no_change_warnings_and_keeps_repetition_warnings() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("PRAGMA foreign_keys=OFF").unwrap();
        for (_, step) in MIGRATIONS.iter().take(14) {
            conn.execute_batch(&step()).unwrap();
        }
        conn.execute_batch(
            "INSERT INTO repositories(id,root_key,name) VALUES ('r','path:/shop','Shop');
             INSERT INTO sessions(id,repository_id,agent,external_id,machine_id,state,started_at,last_event_at,last_event_seq,fresh_until)
               VALUES ('s-stale','r','claude-code','c1','m','working',1,2,3,4),
                      ('s-real','r','claude-code','c2','m','working',1,2,3,4);
             INSERT INTO loop_watch(session_id,last_change_at,last_tool_at,tool_calls_since_change,state,warned_at)
               VALUES ('s-stale',1,2,20,'warned',2);
             INSERT INTO loop_watch(session_id,last_change_at,last_tool_at,failing_fingerprint,failing_repeats,state,warned_at)
               VALUES ('s-real',1,2,zeroblob(32),3,'warned',2);
             PRAGMA user_version=14;",
        )
        .unwrap();
        let db = Store::setup(conn).unwrap();
        let row = |id: &str| -> (String, Option<i64>) {
            db.conn()
                .query_row(
                    "SELECT state, warned_at FROM loop_watch WHERE session_id=?1",
                    [id],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .unwrap()
        };
        assert_eq!(row("s-stale"), ("clear".into(), None));
        assert_eq!(row("s-real"), ("warned".into(), Some(2)));
    }

    /// A store of version 31, in which only the row said that a file waits for a person's yes. What
    /// was saved in it waits from now on; what the team has, and what doesn't wait, isn't listed.
    #[test]
    fn version_32_lists_what_waits_already() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("PRAGMA foreign_keys=OFF").unwrap();
        for (_, step) in MIGRATIONS.iter().take(31) {
            conn.execute_batch(&step()).unwrap();
        }
        conn.execute_batch(
            "INSERT INTO projects(id,name,folder,home) VALUES ('p','shop','shop','machine');
             INSERT INTO project_files(id,project_id,path,path_key,personal,disk,disk_sha256,
                 disk_size,sync,held,changed_at)
               VALUES ('waits','p','a.md','a.md',0,'present','a2',5,'held_back','not_shared',1),
                      ('empty','p','b.md','b.md',0,'present','b1',0,'held_back','not_shared',1),
                      ('unread','p','c.mov','c.mov',0,'present',NULL,9000,'held_back','not_shared',1),
                      ('secret','p','d.md','d.md',0,'present','d1',6,'held_back','secret',1);
             INSERT INTO project_file_versions(file_id,n,kind,sha256,size,at,made_by,server_version)
               VALUES ('waits',1,'write','team',4,1,'team',1),
                      ('waits',2,'write','a1',4,1,'folder',NULL),
                      ('waits',3,'write','a2',5,1,'folder',NULL),
                      ('empty',1,'write','b1',0,1,'folder',NULL),
                      ('secret',1,'write','d1',6,1,'folder',NULL);
             PRAGMA user_version=31;",
        )
        .unwrap();
        let db = Store::setup(conn).unwrap();
        let mut stmt = db
            .conn()
            .prepare("SELECT size, sha256 FROM waiting_contents ORDER BY size")
            .unwrap();
        let listed: Vec<(i64, Option<String>)> = stmt
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        let want = [(4, Some("a1".into())), (5, Some("a2".into())), (9000, None)];
        assert_eq!(listed, want);
    }

    /// A store of version 33, where a message that was given up kept no text. It isn't followed
    /// further, and its sender is still told what waited; the others are followed as before.
    #[test]
    fn version_34_keeps_what_was_followed_and_told() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("PRAGMA foreign_keys=OFF").unwrap();
        for (_, step) in MIGRATIONS.iter().take(33) {
            conn.execute_batch(&step()).unwrap();
        }
        conn.execute_batch(
            "INSERT INTO repositories(id,root_key,name) VALUES ('r','path:/shop','shop');
             INSERT INTO successors(session_id,repository_id,to_session) VALUES ('a','r','b');
             INSERT INTO sent_messages(id,key,repository_id,why,kind,from_session,named,first_to,
                 state,under_id,to_session,body,sent_at,taken_seq,done_at,line)
               VALUES ('z','z','r','sent','notice','s','a','a','queued','z','a','T',NULL,NULL,NULL,NULL),
                      ('w','w','r','sent','notice','s','a','a','under_way','w2','b','T',5,6,NULL,'goes'),
                      ('h','h','r','sent','notice','s','a','a','heard','h','a',NULL,NULL,NULL,7,NULL),
                      ('n','n','r','sent','notice','s','a','a','not_arrived','n','a',NULL,NULL,NULL,7,'no'),
                      ('f','f','r','found','notice',NULL,'a','a','not_arrived','f','a',NULL,NULL,NULL,7,NULL),
                      ('t','t','r','sent','notice','s','a','a','told','t','a',NULL,NULL,NULL,7,NULL),
                      ('i','i','r','sent','question','s',NULL,NULL,'under_way','i',NULL,'Q',5,6,NULL,NULL);
             PRAGMA user_version=33;",
        )
        .unwrap();
        let db = Store::setup(conn).unwrap();
        let mut stmt = db
            .conn()
            .prepare("SELECT id, state, since, line, body FROM sent_messages ORDER BY row")
            .unwrap();
        let rows: Vec<[String; 5]> = stmt
            .query_map([], |r| {
                let text = |at| {
                    r.get::<_, Option<String>>(at)
                        .map(Option::unwrap_or_default)
                };
                Ok([text(0)?, text(1)?, text(2)?, text(3)?, text(4)?])
            })
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        let want = [
            ["z", "queued", "a", "", "T"],
            ["w", "under_way", "a", "goes", "T"],
            ["h", "heard", "a", "", ""],
            ["n", "refused", "a", "no", ""],
            ["f", "refused", "a", "", ""],
            ["t", "refused", "a", "", ""],
            ["i", "under_way", "", "", "Q"],
        ];
        assert_eq!(rows, want);
        let known: (String, String, i64) = db
            .conn()
            .query_row(
                "SELECT session_id, to_session, known_at FROM successors",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .unwrap();
        assert_eq!(known, ("a".into(), "b".into(), 0));
    }

    #[test]
    fn versions_are_numbered_one_by_one_up_to_the_newest() {
        let steps: Vec<i64> = MIGRATIONS.iter().map(|(v, _)| *v).collect();
        let expected: Vec<i64> = (1..=VERSION).collect();
        assert_eq!(
            steps, expected,
            "MIGRATIONS must be 1, 2, … VERSION, once each"
        );
        let rows: Vec<i64> = ROWS_ADDED_AT.iter().map(|(v, _)| *v).collect();
        assert_eq!(rows, expected, "each version adds rows to ROWS_ADDED_AT");
        assert!(RELEASED.is_sorted() && RELEASED.last() <= Some(&VERSION));
    }

    /// [`MARK`] is written by hand, so that opening a store makes no tables to compare it with.
    #[test]
    fn the_mark_is_of_the_newest_tables() {
        let now = mark(VERSION, &shape_at(MIGRATIONS, VERSION).unwrap());
        assert_eq!(MARK, now, "the newest tables are others: MARK is {now} now");
    }

    /// The steps up to 29 are fixed: builds of `main` made stores with them. Such a store opens only
    /// while they make the tables that it has.
    #[test]
    fn the_tables_of_version_29_stay_as_they_were() {
        let then = mark(29, &shape_at(MIGRATIONS, 29).unwrap());
        assert_eq!(then, 2_030_146_146);
    }

    /// The projects of a store of version 34 do what they did: one of a team sends, also one whose
    /// repository is on this machine only, because a person shared it. From then on the repository
    /// that leaves its team makes its project ask.
    #[test]
    fn version_35_projects_go_on_as_they_did() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("PRAGMA foreign_keys=OFF").unwrap();
        for (_, step) in MIGRATIONS.iter().take(34) {
            conn.execute_batch(&step()).unwrap();
        }
        conn.execute_batch(
            "INSERT INTO repositories(id,root_key,name,home,team_id,team_repository_id)
               VALUES ('in','github:1','shop','team','t','tr'),
                      ('here','path:/notes','notes','machine',NULL,NULL);
             INSERT INTO projects(id,name,folder,home,team_id)
               VALUES ('p','shop','shop','team','t'), ('shared','notes','notes','team','t'),
                      ('mine','mine','mine','machine',NULL);
             INSERT INTO project_repositories(repository_id,project_id)
               VALUES ('in','p'), ('here','shared');
             INSERT INTO project_files(id,project_id,path,path_key,personal,disk,disk_sha256,
                 disk_size,sync,held,changed_at)
               VALUES ('goes','p','a.md','a.md',0,'present','a1',4,'pending',NULL,1),
                      ('waits','p','b.md','b.md',0,'present','b1',4,'held_back','not_shared',1),
                      ('goes-too','shared','c.md','c.md',0,'present','c1',4,'pending',NULL,1);
             INSERT INTO outbox(repository_id,change_id,kind,entity,body,at,upload)
               VALUES ('in','c1','request','e1','{}',1,'accepted'),
                      ('in','c2','request','e2','{}',2,'pending');
             PRAGMA user_version=34;",
        )
        .unwrap();
        let mut db = Store::setup(conn).unwrap();
        let goes = Some(Sending::ByItself);
        for (project, sending) in [("p", goes), ("shared", goes), ("mine", None)] {
            assert_eq!(db.project(project).unwrap().sending, sending, "{project}");
        }
        let now = rules::Millis(5);
        assert_eq!(db.pending("in", 9, now).unwrap().len(), 1);
        db.leave("in", now).unwrap();
        assert_eq!(db.project("p").unwrap().sending, Some(Sending::AsksFirst));
        for (file, goes) in [("goes", false), ("waits", false), ("goes-too", true)] {
            let claimed = db.claim_write(file, &format!("w-{file}")).unwrap();
            assert_eq!(claimed.is_some(), goes, "{file}");
        }
    }

    /// A store of version 35 whose plan has an id of its own, while the team is at version 4 and the
    /// cursor passed that. The plan is up to date after the next reading, and only the projects of
    /// a team are read again.
    #[test]
    fn version_36_reads_the_files_of_the_teams_projects_again() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("PRAGMA foreign_keys=OFF").unwrap();
        for (_, step) in MIGRATIONS.iter().take(35) {
            conn.execute_batch(&step()).unwrap();
        }
        conn.execute_batch(
            "INSERT INTO projects(id,name,folder,home,team_id,cursor)
               VALUES ('p','shop','shop','team','t',92), ('goes','notes','notes','joining','t',7),
                      ('mine','mine','mine','machine',NULL,3);
             INSERT INTO project_files(id,project_id,path,path_key,personal,disk,disk_sha256,
                 disk_size,base_version,base_sha256,head_version,head_sha256,sync,conflict_of,
                 changed_at)
               VALUES ('own','p','plan.md','plan.md',0,'present','a1',3,1,'a1',1,'a1','synced',NULL,1),
                      ('copy','p','plan (conflict).md','plan (conflict).md',0,'present','b1',3,1,
                        'b1',1,'b1','synced','own',1),
                      ('ok','p','b.md','b.md',0,'present','c1',3,2,'c1',2,'c1','synced',NULL,1);
             INSERT INTO project_file_versions(file_id,n,kind,sha256,size,at,made_by,server_version)
               VALUES ('own',1,'write','b1',3,1,'folder',NULL), ('own',2,'write','a1',3,2,'team',1),
                      ('copy',1,'write','b1',3,2,'team',1), ('ok',1,'write','c1',3,1,'team',2);
             PRAGMA user_version=35;",
        )
        .unwrap();
        let mut db = Store::setup(conn).unwrap();
        for (project, cursor) in [("p", 0), ("goes", 7), ("mine", 3)] {
            assert_eq!(db.project(project).unwrap().cursor, cursor, "{project}");
        }
        use crate::HeadSeen::{Current, Fetch};
        use crate::project_files::tests::view;
        let mut read = |v: api::project::ProjectFileView| db.record_head("p", &v, false).unwrap();
        assert!(matches!(
            read(view("ok", "b.md", 2, Some("c1"))),
            Current(_)
        ));
        let mut copy = view("copy", "plan (conflict).md", 1, Some("b1"));
        copy.conflict_of = Some(api::project::ConflictOf {
            file: api::ProjectFileId::new("team"),
            path: "plan.md".into(),
            base_version: 0,
        });
        assert!(matches!(read(copy), Current(_)));
        let plan = read(view("team", "plan.md", 4, Some("d1")));
        assert!(matches!(plan, Fetch(ref r) if (r.id.as_str(), r.base_version) == ("team", 1)));
        let its = db.file("copy").unwrap().conflict_of;
        assert_eq!(its.as_deref(), Some("team"));
    }

    /// The outbox keeps what was answered. What still waits is found without reading that.
    #[test]
    fn what_waits_in_the_outbox_is_found_by_its_index() {
        let db = Store::open_in_memory().unwrap();
        let how: String = db
            .conn()
            .query_row(
                "EXPLAIN QUERY PLAN SELECT * FROM outbox
                  WHERE repository_id = ?1 AND upload = 'pending' ORDER BY seq LIMIT ?2",
                rusqlite::params!["r", 9],
                |r| r.get(3),
            )
            .unwrap();
        assert_eq!(
            how,
            "SEARCH outbox USING INDEX outbox_waiting (repository_id=?)"
        );
    }

    /// While no release has had the newest number, its tables are looked at too. A store that has
    /// the mark is told by it; one from a build that left none is told by its tables.
    #[test]
    fn a_store_of_another_builds_newest_is_refused() {
        let made = |extra: &str| {
            let conn = Connection::open_in_memory().unwrap();
            conn.execute_batch("PRAGMA foreign_keys = OFF;").unwrap();
            for (_, sql) in MIGRATIONS {
                conn.execute_batch(&sql()).unwrap();
            }
            conn.execute_batch(extra).unwrap();
            conn.pragma_update(None, "user_version", VERSION).unwrap();
            Store::setup(conn).map(|_| ())
        };
        made("").expect("the same tables, and no mark");
        let other = made("CREATE TABLE extra (id TEXT);");
        if RELEASED.contains(&VERSION) {
            other.expect("a released number is nobody else's");
        } else {
            assert!(
                matches!(other, Err(StoreError::OtherBuild(VERSION))),
                "{other:?}"
            );
        }
        let new = Store::open_in_memory().unwrap();
        let of: i32 = new
            .conn()
            .query_row("PRAGMA application_id", [], |r| r.get(0))
            .unwrap();
        assert_eq!(of, MARK, "a new store is told without reading its tables");
    }

    /// Two branches gave the number 28 to different tables before either was released. A store
    /// that a build of the other one made, or an early build of this one, is told by its tables. It
    /// is left as it is: nothing is written, and no copy pushes out the ones from before.
    #[test]
    fn a_store_of_another_builds_28_is_refused_and_left_as_it_is() {
        let early = || {
            let first = "ALTER TABLE session_project_access ADD COLUMN first_at INTEGER;";
            assert!(version_session_links().contains(first));
            version_session_links().replace(first, "")
        };
        let others: [(&str, String); 2] = [
            ("the other branch", version_one_project()),
            ("an early build", early()),
        ];
        for (whose, step) in others {
            let dir = std::env::temp_dir().join(format!("as-other-28-{}", crate::new_id()));
            std::fs::create_dir_all(&dir).unwrap();
            let file = dir.join("store.db");
            let conn = Connection::open(&file).unwrap();
            for (_, sql) in MIGRATIONS.iter().filter(|(v, _)| *v <= 27) {
                conn.execute_batch(&sql()).unwrap();
            }
            conn.execute_batch(&step).unwrap();
            conn.execute_batch(
                "INSERT INTO repositories (id, root_key, name) VALUES ('r', 'path:/shop', 'shop');
                 PRAGMA user_version = 28;",
            )
            .unwrap();
            let before = (shape(&conn).unwrap(), counts(&conn));
            match Store::open(&file) {
                Err(e @ crate::StoreError::OtherBuild(28)) => {
                    assert!(e.to_string().contains("test build"), "{whose}: {e}");
                }
                other => panic!("{whose}: {:?}", other.map(|_| "opened")),
            }
            let version: i64 = conn
                .query_row("PRAGMA user_version", [], |r| r.get(0))
                .unwrap();
            assert_eq!(version, 28, "{whose}");
            assert_eq!((shape(&conn).unwrap(), counts(&conn)), before, "{whose}");
            assert!(crate::copies::list(&file).unwrap().is_empty(), "{whose}");
            drop(conn);
            std::fs::remove_dir_all(&dir).unwrap();
        }
    }

    fn counts(conn: &Connection) -> Vec<(String, i64)> {
        let tables: Vec<String> = conn
            .prepare("SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%' ORDER BY name")
            .unwrap()
            .query_map([], |r| r.get(0))
            .unwrap()
            .map(|r| r.unwrap())
            .collect();
        tables
            .into_iter()
            .map(|t| {
                let n = conn
                    .query_row(&format!("SELECT count(*) FROM \"{t}\""), [], |r| r.get(0))
                    .unwrap();
                (t, n)
            })
            .collect()
    }

    /// A store made at each version, with the rows written in it and in the versions before,
    /// opens at the newest and keeps every row.
    #[test]
    fn a_store_of_each_earlier_version_moves_to_the_newest_and_keeps_its_rows() {
        use rules::settings::{
            ContinueWith,
            ShareCounts::{Off, On},
            TeamFeatures,
        };
        for at in 1..=VERSION {
            let dir = std::env::temp_dir().join(format!("as-migrate-{}-{at}", crate::new_id()));
            std::fs::create_dir_all(&dir).unwrap();
            let file = dir.join("store.db");
            let before = {
                let conn = Connection::open(&file).unwrap();
                // The contract's example board, as the core saves a copy.
                let board = api::examples::all()
                    .into_iter()
                    .find(|e| e.name == "board")
                    .expect("an example board")
                    .json
                    .to_string()
                    .replace('\'', "''");
                // As the store lived: each version's step, then the rows written in it. Foreign
                // keys are off around the steps, as the store turns them off.
                for (step, sql) in MIGRATIONS.iter().filter(|(v, _)| *v <= at) {
                    conn.execute_batch("PRAGMA foreign_keys = OFF;").unwrap();
                    // A store made before the word `over_top` lists the words of its day.
                    let sql = if *step == 6 {
                        sql().replace(",'over_top'", "")
                    } else {
                        sql()
                    };
                    let sql = if *step < 26 {
                        sql.replace(",'opencode'", "")
                    } else {
                        sql
                    };
                    let sql = if *step < 30 {
                        sql.replace(",'not_shared'", "")
                    } else {
                        sql
                    };
                    conn.execute_batch(&sql)
                        .unwrap_or_else(|e| panic!("version {step}: {e}"));
                    conn.execute_batch("PRAGMA foreign_keys = ON;").unwrap();
                    for (_, rows) in ROWS_ADDED_AT.iter().filter(|(v, _)| v == step) {
                        conn.execute_batch(&rows.replace("{BOARD}", &board))
                            .unwrap_or_else(|e| panic!("rows of version {step}: {e}"));
                    }
                }
                conn.execute_batch(&format!("PRAGMA user_version = {at}"))
                    .unwrap();
                counts(&conn)
            };
            let mut store = Store::open(&file).unwrap_or_else(|e| panic!("from {at}: {e}"));
            assert_eq!(
                shape(store.conn()).unwrap(),
                shape_at(MIGRATIONS, VERSION).unwrap(),
                "from {at}"
            );
            let version: i64 = store
                .conn()
                .query_row("PRAGMA user_version", [], |r| r.get(0))
                .unwrap();
            assert_eq!(version, VERSION, "from {at}");
            for (table, column) in [
                ("sessions", "agent"),
                ("launches", "agent"),
                ("setup_changes", "tool"),
                ("tool_heartbeats", "agent"),
                ("fence_probes", "agent"),
            ] {
                let ddl: String = store
                    .conn()
                    .query_row(
                        "SELECT sql FROM sqlite_schema WHERE type='table' AND name=?1",
                        [table],
                        |row| row.get(0),
                    )
                    .unwrap();
                assert!(
                    ddl.contains(&check_in::<Agent>(column)),
                    "{table} from {at}"
                );
            }
            let indexes: i64 = store.conn().query_row("SELECT count(*) FROM sqlite_schema WHERE type='index' AND name IN ('sessions_one_open','sessions_generation','setup_one_live','launches_one_active')", [], |row| row.get(0)).unwrap();
            assert_eq!(indexes, 4);
            let after = counts(store.conn());
            for (table, n) in &before {
                let kept = after.iter().find(|(t, _)| t == table).map(|(_, n)| *n);
                assert_eq!(kept, Some(*n), "from {at}: rows of {table}");
            }
            let problems: Vec<String> = store
                .conn()
                .prepare("PRAGMA foreign_key_check")
                .unwrap()
                .query_map([], |r| r.get::<_, String>(0))
                .unwrap()
                .map(|r| r.unwrap())
                .collect();
            assert!(problems.is_empty(), "from {at}: {problems:?}");
            // The store reads them.
            let now = rules::Millis(2500);
            let s = store
                .session(&rules::session::handle("sess-working"), now)
                .unwrap();
            assert_eq!(s.repository_id, "repo-team");
            assert!(store.held_claim("sess-working", now).unwrap().is_some());
            store
                .board("repo-team", rules::actions::Surface::Command, now)
                .unwrap();
            assert!(!store.pending("repo-team", 10, now).unwrap().is_empty());
            // A store from before version 18 has no card put aside; one from it keeps its own.
            assert_eq!(store.asides(now).unwrap().len(), usize::from(at >= 18));
            assert_eq!(
                store.new_repositories(now).unwrap(),
                if at >= 21 {
                    rules::settings::NewRepositories::Machine
                } else {
                    rules::settings::NewRepositories::Cloud
                }
            );
            // The person's choices stay, and every tool of today may be chosen.
            let was = store.settings(now).unwrap();
            let was = (
                was.continue_with.known().unwrap(),
                was.team_features.known().unwrap(),
                was.share_counts.known().unwrap(),
                was.version,
            );
            let sharing = if at >= 14 { On } else { Off };
            let chosen = match at {
                ..10 => (ContinueWith::Ask, TeamFeatures::Off, sharing, 0),
                10..31 => (ContinueWith::Codex, TeamFeatures::On, sharing, 3),
                _ => (ContinueWith::OpenCode, TeamFeatures::On, sharing, 4),
            };
            assert_eq!(was, chosen, "from {at}");
            for (n, tool) in (was.3..).zip(ContinueWith::ALL) {
                let change = api::local::MachineSettingsChange {
                    seen_version: n,
                    continue_with: (*tool).into(),
                    team_features: was.1.into(),
                    share_counts: was.2.into(),
                    new_repositories: None,
                    link_questions: None,
                };
                let saved = store
                    .change_settings(&change, now)
                    .unwrap_or_else(|e| panic!("from {at}: {tool}: {e}"));
                assert_eq!(saved.unwrap().continue_with.known(), Some(*tool));
            }
            // And whether rondun asks where work went on, in the table that version 31 makes again.
            let asks = store.settings(now).unwrap().link_questions;
            assert_eq!(
                asks.and_then(|w| w.known()),
                Some(if at >= 29 {
                    rules::settings::LinkQuestions::Off
                } else {
                    rules::settings::LinkQuestions::On
                }),
                "from {at}"
            );
            // Every card of today may be put aside, whatever version the store was made at.
            store
                .put_aside(
                    rules::attention::Card::TeamHasIt,
                    "repo-new",
                    "repository:team-2",
                    None,
                    now,
                )
                .unwrap_or_else(|e| panic!("from {at}: {e}"));
            // Big files: the setting is there, and a store made before `over_top` takes it.
            assert_eq!(
                store.files_settings().unwrap().fetch_up_to,
                if at >= 22 {
                    100 * 1_048_576
                } else {
                    rules::project_presence::FETCH_UP_TO_DEFAULT
                }
            );
            if at >= 6 {
                store
                    .conn()
                    .execute(
                        "UPDATE project_files SET held = 'over_top' WHERE id = 'file-big'",
                        [],
                    )
                    .unwrap_or_else(|e| panic!("from {at}: {e}"));
                assert_eq!(
                    store.file("file-big").unwrap().held,
                    Some(rules::project_file::HeldBack::OverTop)
                );
                store
                    .conn()
                    .execute(
                        "UPDATE project_files SET held = 'not_shared' WHERE id = 'file-big'",
                        [],
                    )
                    .unwrap_or_else(|e| panic!("from {at}: {e}"));
            }
            // From version 28 the person's links are there, with the plan that went along, though
            // the plans' table is made again after it.
            let link = store.conn().query_row(
                "SELECT l.state, f.id, a.first_at FROM session_links l
                   LEFT JOIN project_files f ON f.id = l.plan_file
                   JOIN session_project_access a ON a.session_id = l.to_session
                    AND a.path = 'plans/shop.md'
                  WHERE l.to_session = 'sess-working'",
                [],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            );
            let link: Option<(String, String, i64)> = link.optional().unwrap();
            let kept = ("linked".to_owned(), "file-away".to_owned(), 1600);
            assert_eq!(link, (at >= 28).then_some(kept), "from {at}");
            // From version 19 a session keeps when its limit resets; before, none is known.
            assert_eq!(s.limit_resets_at, (at >= 19).then_some(rules::Millis(9000)));
            drop(store);
            std::fs::remove_dir_all(&dir).unwrap();
        }
    }

    /// The SQL of each table and index, by name, without comments and white space.
    fn texts(conn: &Connection) -> Vec<(String, String)> {
        let of = |sql: &str| -> String {
            sql.lines()
                .map(|line| line.split("--").next().unwrap_or_default())
                .flat_map(str::split_whitespace)
                .collect()
        };
        conn.prepare("SELECT name, sql FROM main.sqlite_schema WHERE sql IS NOT NULL ORDER BY name")
            .unwrap()
            .query_map([], |r| Ok((r.get(0)?, of(&r.get::<_, String>(1)?))))
            .unwrap()
            .map(|r| r.unwrap())
            .collect()
    }

    /// SQLite can't change a CHECK in place, so a table keeps the words of the release that made
    /// it. When a list of `rules` gets a word, a step has to make every table again that has the
    /// list, or older stores refuse the word: this test says which. The store is one that every
    /// release from 0.1.1 to 0.2.19 opened in turn, as they left its tables.
    #[test]
    fn a_store_that_every_release_opened_has_the_tables_of_a_new_one() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(include_str!("released-0.2.19.sql"))
            .unwrap();
        conn.execute_batch(
            "INSERT INTO machine (one, id, name) VALUES (1, 'mach-1', 'ana-mac');
             INSERT INTO repositories (id, root_key, name) VALUES ('r', 'github:1001', 'shop');
             INSERT INTO machine_settings (id, continue_with, team_features, share_counts,
                 pilot_phase, version, pilot_id, new_repositories)
               VALUES (1, 'cursor', 'on', 'on', 'continue', 12,
                 '00000000-0000-4000-8000-000000000001', 'machine');
             PRAGMA user_version = 27;",
        )
        .unwrap();
        let settings = |conn: &Connection| -> String {
            conn.query_row(
                "SELECT json_array(id, continue_with, team_features, share_counts, pilot_phase,
                     version, pilot_id, new_repositories) FROM machine_settings",
                [],
                |r| r.get(0),
            )
            .unwrap()
        };
        let before = settings(&conn);
        let moved = Store::setup(conn).unwrap();
        assert_eq!(settings(moved.conn()), before);
        let new = Store::open_in_memory().unwrap();
        let (moved, new) = (texts(moved.conn()), texts(new.conn()));
        for (moved, new) in moved.iter().zip(&new) {
            assert_eq!(moved, new, "a step has to make {} again", new.0);
        }
        assert_eq!(moved.len(), new.len());
    }
}
