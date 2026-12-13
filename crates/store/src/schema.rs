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

use rules::ClosedList;
use rules::claim::{ClaimState, PathMode};
use rules::item::{Intake, PullRequestState, Source, TrackerState};
use rules::repository::{Home, Overlap, UploadState, Watching};
use rules::session::{Agent, PauseReason, SessionState};
use rules::sql::{
    CLAIM_STATUS, ITEM_STATUS, SESSION_STATUS, SESSION_WORD, SHARE_STATUS, check_in, inline,
};

/// The schema's version, kept in `PRAGMA user_version`.
pub const VERSION: i64 = 3;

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

/// The SQL that makes version 3 from version 2: settings changes (plan 01, 2 "Changing a tool's
/// settings"), kept before in the settings writer's own file.
pub fn version_3() -> String {
    use rules::setup::SetupState;
    let live = quoted(&[SetupState::Planned, SetupState::Applied]);
    let kept = quoted(&[SetupState::Applied, SetupState::Undone]);
    format!(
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

-- One change of one tool's settings file. At most one planned or applied change per tool and
-- file. A file we created had nothing to copy; a copy is named only once the change is applied.
CREATE TABLE setup_changes (
  id TEXT PRIMARY KEY,
  tool TEXT NOT NULL {tool},
  file TEXT NOT NULL CHECK (length(file) > 0),
  sha_before TEXT NOT NULL CHECK (length(sha_before) = 64),
  -- The exact texts inserted, and the members created as paths of keys: JSON lists.
  pieces TEXT NOT NULL CHECK (json_valid(pieces) AND json_type(pieces) = 'array'),
  created TEXT NOT NULL CHECK (json_valid(created) AND json_type(created) = 'array'),
  created_file INTEGER NOT NULL CHECK (created_file IN (0, 1)),
  backup TEXT,
  state TEXT NOT NULL {state},
  changed_ms INTEGER NOT NULL,
  CHECK (created_file = 0 OR (backup IS NULL AND sha_before = '{nothing}')),
  CHECK (backup IS NULL OR state IN ({kept}))
) STRICT;
CREATE UNIQUE INDEX setup_one_live ON setup_changes (tool, file) WHERE state IN ({live});
"#,
        tool = check_in::<Agent>("tool"),
        state = check_in::<SetupState>("state"),
        nothing = crate::setup::SHA_OF_NOTHING,
    ) + &sessions_without_handle()
}

/// `sessions` made again without its `handle` column: a session's handle is derived from its
/// id (`rules::session::handle`) wherever it is shown, as the server derives it, so the store
/// and the team never show two handles for one session. SQLite can't drop a UNIQUE column in
/// place, so the table is made again and its rows copied; [`crate::Store`] turns foreign keys
/// off around the migration, or dropping the old table would delete every row that refers to
/// it.
fn sessions_without_handle() -> String {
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
CREATE TABLE sessions_3 (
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
  CHECK ((state = '{paused}') = (pause_reason IS NOT NULL)),
  CHECK ((state IN ({closed})) = (ended_at IS NOT NULL))
) STRICT;
INSERT INTO sessions_3 (id, repository_id, attended, agent, external_id, machine_id, generation,
    state, pause_reason, started_at, last_event_at, last_event_seq, fresh_until, ended_at,
    parent_external_id, title, pending_warning, transcript_path)
  SELECT id, repository_id, attended, agent, external_id, machine_id, generation, state,
    pause_reason, started_at, last_event_at, last_event_seq, fresh_until, ended_at,
    parent_external_id, title, pending_warning, transcript_path FROM sessions;
DROP TABLE sessions;
ALTER TABLE sessions_3 RENAME TO sessions;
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
                "INSERT INTO sessions (id, repository_id, handle, agent, external_id, machine_id,
                   state, pause_reason, started_at, last_event_at, last_event_seq, fresh_until, ended_at)
                 VALUES (?1, 'r', ?1, 'claude-code', ?1, 'm', ?2, ?3, 0, 0, 0, ?4, ?5)",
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
            "INSERT INTO sessions (id, repository_id, handle, agent, external_id, machine_id, state,
               started_at, last_event_at, last_event_seq, fresh_until) VALUES
               ('x', 'r', 'x', 'claude-code', 'x', 'm', 'paused', 0, 0, 0, 0)",
            // An ended session without its end time.
            "INSERT INTO sessions (id, repository_id, handle, agent, external_id, machine_id, state,
               started_at, last_event_at, last_event_seq, fresh_until) VALUES
               ('x', 'r', 'x', 'claude-code', 'x', 'm', 'ended', 0, 0, 0, 0)",
            // A word the rules don't know.
            "INSERT INTO sessions (id, repository_id, handle, agent, external_id, machine_id, state,
               started_at, last_event_at, last_event_seq, fresh_until) VALUES
               ('x', 'r', 'x', 'claude-code', 'x', 'm', 'sleeping', 0, 0, 0, 0)",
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
        // Bad claimed paths.
        for path in ["/abs", "a/../b", "a*", "a\\b", "C:/x", ""] {
            assert!(
                s.conn()
                    .execute(
                        "INSERT INTO claim_paths (claim_id, path, mode) VALUES ('c1', ?1, 'shared')",
                        [path],
                    )
                    .is_err(),
                "{path}"
            );
        }
    }
}
