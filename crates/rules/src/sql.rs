//! The rules of plan 01, section 2, as SQL text that reads the same in SQLite and Postgres.
//!
//! Each rule is one expression over named parameters, in `src/sql/<name>.sql`. Nobody writes it
//! twice: `server-db` turns each into a Postgres function ([`postgres_function`]) in its
//! migrations, and `store` inlines it into SQLite views ([`inline`]). The Rust function of the
//! same name gives the same answer for every combination of inputs; [`combinations`] lists them
//! and the tests run them in both databases.

use crate::ClosedList;
use crate::claim::{ClaimState, ClaimStatus, claim_status, paths_overlap};
use crate::email::{EmailCodePurpose, EmailCodeState, MailKind, MailState};
use crate::item::{Intake, Source, TrackerState, item_status};
use crate::limit::RateKind;
use crate::message::MessageState;
use crate::moves::{PastRecord, closed_at_move, visible_to};
use crate::project::{ShortcutState, shortcut_status};
use crate::project_file::{
    FileState, FileSync, MAX_FILE_BYTES, Place, TOP_FILE_BYTES, VersionState, file_status,
    file_word, version_status,
};
use crate::project_media::{FileKind, PreviewState};
use crate::project_upload::{MAX_PIECES, UploadState as FileUploadState, upload_status};
use crate::repository::{Home, UploadState, share_status};
use crate::session::{SessionState, SessionStatus, session_status, session_word};
use crate::takeover::{TakeoverState, takeover_status};

/// The type of a rule's parameter or result.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SqlType {
    Text,
    Bool,
}

impl SqlType {
    fn postgres(self) -> &'static str {
        match self {
            SqlType::Text => "text",
            SqlType::Bool => "boolean",
        }
    }
}

/// One rule: its name, its parameters in order, its result type and its expression.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Rule {
    pub name: &'static str,
    pub params: &'static [(&'static str, SqlType)],
    pub returns: SqlType,
    pub body: &'static str,
}

pub const SESSION_STATUS: Rule = Rule {
    name: "session_status",
    params: &[("state", SqlType::Text), ("allowed", SqlType::Bool)],
    returns: SqlType::Text,
    body: include_str!("sql/session_status.sql"),
};

pub const CLAIM_STATUS: Rule = Rule {
    name: "claim_status",
    params: &[
        ("claim", SqlType::Text),
        ("lease_left", SqlType::Bool),
        ("session", SqlType::Text),
    ],
    returns: SqlType::Text,
    body: include_str!("sql/claim_status.sql"),
};

pub const ITEM_STATUS: Rule = Rule {
    name: "item_status",
    params: &[
        ("tracker", SqlType::Text),
        ("in_review", SqlType::Bool),
        ("claim", SqlType::Text),
        ("intake", SqlType::Text),
    ],
    returns: SqlType::Text,
    body: include_str!("sql/item_status.sql"),
};

pub const SESSION_WORD: Rule = Rule {
    name: "session_word",
    params: &[("session", SqlType::Text), ("fresh", SqlType::Bool)],
    returns: SqlType::Text,
    body: include_str!("sql/session_word.sql"),
};

pub const SHARE_STATUS: Rule = Rule {
    name: "share_status",
    params: &[("home", SqlType::Text), ("upload", SqlType::Text)],
    returns: SqlType::Text,
    body: include_str!("sql/share_status.sql"),
};

pub const PATHS_OVERLAP: Rule = Rule {
    name: "paths_overlap",
    params: &[("a", SqlType::Text), ("b", SqlType::Text)],
    returns: SqlType::Bool,
    body: include_str!("sql/paths_overlap.sql"),
};

pub const TAKEOVER_STATUS: Rule = Rule {
    name: "takeover_status",
    params: &[("state", SqlType::Text), ("offer_left", SqlType::Bool)],
    returns: SqlType::Text,
    body: include_str!("sql/takeover_status.sql"),
};

pub const SHORTCUT_STATUS: Rule = Rule {
    name: "shortcut_status",
    params: &[
        ("state", SqlType::Text),
        ("maker_is_member", SqlType::Bool),
        ("source_live", SqlType::Bool),
    ],
    returns: SqlType::Text,
    body: include_str!("sql/shortcut_status.sql"),
};

pub const FILE_STATUS: Rule = Rule {
    name: "file_status",
    params: &[
        ("state", SqlType::Text),
        ("delete_left", SqlType::Bool),
        ("owner_allowed", SqlType::Bool),
    ],
    returns: SqlType::Text,
    body: include_str!("sql/file_status.sql"),
};

pub const FILE_VERSION_STATUS: Rule = Rule {
    name: "file_version_status",
    params: &[
        ("state", SqlType::Text),
        ("among_newest", SqlType::Bool),
        ("within_keep", SqlType::Bool),
    ],
    returns: SqlType::Text,
    body: include_str!("sql/file_version_status.sql"),
};

pub const FILE_WORD: Rule = Rule {
    name: "file_word",
    params: &[
        ("home", SqlType::Text),
        ("sync", SqlType::Text),
        ("incoming", SqlType::Bool),
    ],
    returns: SqlType::Text,
    body: include_str!("sql/file_word.sql"),
};

pub const VISIBLE_TO: Rule = Rule {
    name: "visible_to",
    params: &[("private_to", SqlType::Text), ("reader", SqlType::Text)],
    returns: SqlType::Bool,
    body: include_str!("sql/visible_to.sql"),
};

/// `moves::closed_at_move`. Its third argument, `written_before`, is the flag of
/// `moves::PastRecord::sql_args`: for a session, the session is long quiet
/// (`moves::long_quiet`, its last event more than `moves::PAST_AFTER_QUIET` before the move's
/// `now()`); for a note, it was written before the move; other kinds ignore it. Never NULL. The
/// name stays `written_before` because `CREATE OR REPLACE FUNCTION` cannot rename an argument
/// of a function that a database has already.
pub const CLOSED_AT_MOVE: Rule = Rule {
    name: "closed_at_move",
    params: &[
        ("kind", SqlType::Text),
        ("state", SqlType::Text),
        ("written_before", SqlType::Bool),
    ],
    returns: SqlType::Bool,
    body: include_str!("sql/closed_at_move.sql"),
};

/// Every rule, in the order they were added. A database made before a rule was added needs a
/// migration of its own that creates it ([`postgres_function`] is `CREATE OR REPLACE`).
/// The rule of [`crate::project_upload::upload_status`]: `time_left` is `begun_at +
/// ABANDON_AFTER > now()`.
pub const FILE_UPLOAD_STATUS: Rule = Rule {
    name: "file_upload_status",
    params: &[("state", SqlType::Text), ("time_left", SqlType::Bool)],
    returns: SqlType::Text,
    body: include_str!("sql/file_upload_status.sql"),
};

pub const RULES: &[Rule] = &[
    SESSION_STATUS,
    CLAIM_STATUS,
    ITEM_STATUS,
    SESSION_WORD,
    SHARE_STATUS,
    PATHS_OVERLAP,
    TAKEOVER_STATUS,
    SHORTCUT_STATUS,
    FILE_STATUS,
    FILE_VERSION_STATUS,
    FILE_WORD,
    VISIBLE_TO,
    CLOSED_AT_MOVE,
    FILE_UPLOAD_STATUS,
];

/// The Postgres function for a rule, named `<schema>.r_<name>` (plan 01, 3.1).
pub fn postgres_function(rule: &Rule, schema: &str) -> String {
    let params: Vec<String> = rule
        .params
        .iter()
        .map(|(name, ty)| format!("{name} {}", ty.postgres()))
        .collect();
    format!(
        "CREATE OR REPLACE FUNCTION {schema}.r_{}({}) RETURNS {} LANGUAGE sql IMMUTABLE AS $rule$\n  SELECT {}\n$rule$;\n",
        rule.name,
        params.join(", "),
        rule.returns.postgres(),
        rule.body.trim_end()
    )
}

/// The rule's expression with each parameter replaced by the given SQL expression, for a view
/// or a query. Text inside single quotes is left alone, so `'in_review'` stays a literal while
/// the parameter `in_review` is replaced.
pub fn inline(rule: &Rule, args: &[&str]) -> String {
    assert_eq!(
        rule.params.len(),
        args.len(),
        "{} takes {} arguments",
        rule.name,
        rule.params.len()
    );
    let body = rule.body.trim_end();
    let mut out = String::with_capacity(body.len() + 32);
    let mut chars = body.char_indices().peekable();
    while let Some((start, c)) = chars.next() {
        if c == '\'' {
            out.push(c);
            for (_, q) in chars.by_ref() {
                out.push(q);
                if q == '\'' {
                    break;
                }
            }
        } else if c.is_ascii_alphabetic() || c == '_' {
            let mut end = start + c.len_utf8();
            while let Some(&(i, n)) = chars.peek() {
                if n.is_ascii_alphanumeric() || n == '_' {
                    end = i + n.len_utf8();
                    chars.next();
                } else {
                    break;
                }
            }
            let word = &body[start..end];
            match rule.params.iter().position(|(p, _)| *p == word) {
                Some(i) => {
                    out.push('(');
                    out.push_str(args[i]);
                    out.push(')');
                }
                None => out.push_str(word),
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// `CHECK (<column> IN ('a','b',…))` for a closed list, so a table's CHECK and the Rust enum
/// can't disagree.
pub fn check_in<T: ClosedList>(column: &str) -> String {
    let words: Vec<String> = T::ALL.iter().map(|w| format!("'{}'", w.as_str())).collect();
    format!("CHECK ({column} IN ({}))", words.join(","))
}

/// `CHECK (<column> BETWEEN <lo> AND <hi>)`.
pub fn check_between(column: &str, lo: i64, hi: i64) -> String {
    format!("CHECK ({column} BETWEEN {lo} AND {hi})")
}

/// `<column> IN ('a','b')` for the members of a list that `keep` keeps: the predicate of a
/// partial index or a CHECK about some states.
pub fn in_list<T: ClosedList>(column: &str, keep: impl Fn(T) -> bool) -> String {
    let words: Vec<String> = T::ALL
        .iter()
        .filter(|w| keep(**w))
        .map(|w| format!("'{}'", w.as_str()))
        .collect();
    format!("{column} IN ({})", words.join(","))
}

// ---- The CHECKs of the people and email tables ----
//
// The server's migrations write these texts as they are, and a test there asserts the
// migration contains each one, as it does for `check_in`.

/// `rondun.users`: GitHub and a verified email are the two ways to sign in; an account has at
/// least one. `github_id` and `login` are nullable; `email_folded` (unique), `email_display` and
/// `email_verified_at` are new and NULL together: only a verified address is stored.
pub fn user_checks() -> Vec<String> {
    vec![
        "CHECK ((github_id IS NULL) = (login IS NULL))".to_owned(),
        "CHECK ((email_folded IS NULL) = (email_verified_at IS NULL))".to_owned(),
        "CHECK ((email_folded IS NULL) = (email_display IS NULL))".to_owned(),
        "CHECK (github_id IS NOT NULL OR email_folded IS NOT NULL)".to_owned(),
        format!(
            "CHECK (octet_length(email_folded) <= {})",
            crate::email::MAX_ADDRESS
        ),
        format!(
            "CHECK (octet_length(email_display) <= {})",
            crate::email::MAX_ADDRESS
        ),
    ]
}

/// The states of an open email code: one per browser start (`UNIQUE (browser_binding_sha256)
/// WHERE <this>`), and not settled.
pub fn email_code_open() -> String {
    in_list::<EmailCodeState>("state", EmailCodeState::is_open)
}

/// `rondun.email_codes (id, purpose, email_folded, email_display, code_hmac,
/// link_secret_sha256, browser_binding_sha256, next_path, attempts, state, user_id, created_at,
/// expires_at, settled_at)`.
pub fn email_code_checks() -> Vec<String> {
    let max = crate::email::MAX_ATTEMPTS;
    vec![
        check_in::<EmailCodePurpose>("purpose"),
        check_in::<EmailCodeState>("state"),
        check_between("attempts", 0, i64::from(max)),
        format!("CHECK (({}) = (settled_at IS NULL))", email_code_open()),
        "CHECK ((purpose = 'add_email') = (user_id IS NOT NULL))".to_owned(),
        "CHECK (state <> 'verified' OR purpose = 'sign_in')".to_owned(),
        format!("CHECK (state <> 'pending' OR attempts < {max})"),
        format!("CHECK (state <> 'failed' OR attempts = {max})"),
        format!(
            "CHECK (octet_length(email_folded) <= {})",
            crate::email::MAX_ADDRESS
        ),
        "CHECK (octet_length(code_hmac) = 32)".to_owned(),
        "CHECK (octet_length(link_secret_sha256) = 32)".to_owned(),
        "CHECK (octet_length(browser_binding_sha256) = 32)".to_owned(),
        "CHECK (next_path IS NULL OR length(next_path) <= 2000)".to_owned(),
    ]
}

/// `rondun.invitations` gains `email_folded`, `email_display` (NULL for a link invitation),
/// `sent_count` (default 0) and `last_sent_at`. A link invitation is never sent.
pub fn invitation_email_checks() -> Vec<String> {
    vec![
        "CHECK ((email_folded IS NULL) = (email_display IS NULL))".to_owned(),
        "CHECK ((email_folded IS NULL) = (last_sent_at IS NULL))".to_owned(),
        "CHECK ((email_folded IS NULL) = (sent_count = 0))".to_owned(),
        check_between(
            "sent_count",
            0,
            i64::from(crate::people::INVITATION_SENDS_MAX),
        ),
        format!(
            "CHECK (octet_length(email_folded) <= {})",
            crate::email::MAX_ADDRESS
        ),
    ]
}

/// `rondun.invitations` gains `opened_at timestamptz` (NULL until the link is first opened,
/// `people::records_opening`). It is set while open and before the invitation ran out, never
/// after `settled_at`, and every accepted invitation has it, because accepting opens the link.
/// Rows accepted before the column existed get `opened_at = settled_at` before these CHECKs
/// are added.
pub fn invitation_opened_checks() -> Vec<String> {
    vec![
        "CHECK (state <> 'accepted' OR opened_at IS NOT NULL)".to_owned(),
        "CHECK (opened_at IS NULL OR opened_at >= created_at)".to_owned(),
        "CHECK (opened_at IS NULL OR opened_at < expires_at)".to_owned(),
        "CHECK (opened_at IS NULL OR settled_at IS NULL OR opened_at <= settled_at)".to_owned(),
    ]
}

/// One open invitation per team and address: `UNIQUE (team_id, email_folded) WHERE <this>`.
/// An expired open invitation still counts, so making a new one revokes it first.
pub fn open_email_invitation() -> String {
    "state = 'open' AND email_folded IS NOT NULL".to_owned()
}

/// The invitations a list answers (`people::invitation_listed`): `WHERE <this>` on
/// `rondun.invitations`, read with the database's own `now()`. Accepted, revoked and ran-out
/// rows stay in the table and are listed to nobody.
pub fn invitation_listed() -> String {
    "state = 'open' AND expires_at > now()".to_owned()
}

/// `rondun.sign_ins`: `sign_ins_device` becomes this, so a code rondun made (no GitHub device
/// code) is valid, and the GitHub rows already there still are.
pub fn sign_in_device_check() -> String {
    "CHECK (state = 'waiting' OR device_sealed IS NULL)".to_owned()
}

/// `rondun.email_outbox (id, kind, to_folded, payload_sealed, state, attempts, next_try_at,
/// provider_id, created_at, settled_at)`. The sealed payload is kept only while pending.
pub fn email_outbox_checks() -> Vec<String> {
    vec![
        check_in::<MailKind>("kind"),
        check_in::<MailState>("state"),
        check_between("attempts", 0, i64::from(crate::email::MAIL_MAX_ATTEMPTS)),
        "CHECK ((state = 'pending') = (payload_sealed IS NOT NULL))".to_owned(),
        "CHECK ((state = 'pending') = (next_try_at IS NOT NULL))".to_owned(),
        "CHECK ((state = 'pending') = (settled_at IS NULL))".to_owned(),
        "CHECK ((state = 'sent') = (provider_id IS NOT NULL))".to_owned(),
    ]
}

/// `rondun.rate_counters (kind, subject_sha256, window_start, count)`, primary key
/// `(kind, subject_sha256, window_start)` (`limit`).
pub fn rate_counter_checks() -> Vec<String> {
    vec![
        check_in::<RateKind>("kind"),
        "CHECK (count >= 1)".to_owned(),
        "CHECK (octet_length(subject_sha256) = 32)".to_owned(),
    ]
}

// ---- The CHECKs of big project files ----
//
// Suggested texts for the server's migrations, with the column names each function documents;
// a test there can assert the migration contains each one, as it does for `check_in`.

/// `rondun.project_file_uploads`: one row per upload, keyed by its write id, with `state`,
/// `size` (the declared bytes), `pieces` (0 for one request, else the count of
/// [`crate::project_upload::sending`]), `sha256` (32 bytes) and `settled_at` (when it left
/// `begun`).
pub fn project_file_upload_checks() -> Vec<String> {
    vec![
        check_in::<FileUploadState>("state"),
        check_between("size", MAX_FILE_BYTES as i64 + 1, TOP_FILE_BYTES),
        check_between("pieces", 0, i64::from(MAX_PIECES)),
        "CHECK ((state = 'begun') = (settled_at IS NULL))".to_owned(),
        "CHECK (octet_length(sha256) = 32)".to_owned(),
    ]
}

/// `rondun.project_file_versions` gains `place`, `file_kind`, `media_type`, `facts` and
/// `preview` (NULL for a delete, like `size`), and `size` becomes `bigint` up to the top size.
/// The old `size BETWEEN 0 AND 1048576` CHECK is dropped by the migration that adds these. A
/// version's place follows its size ([`crate::project_file::place_for`]). A version made before
/// has no place, kind or preview (NULL: read as `database`, not known yet); a version in the
/// bucket always has its kind, read by the server at commit.
pub fn project_file_version_checks() -> Vec<String> {
    vec![
        check_in::<Place>("place"),
        check_in::<FileKind>("file_kind"),
        check_in::<PreviewState>("preview"),
        format!("CHECK (size IS NULL OR size BETWEEN 0 AND {TOP_FILE_BYTES})"),
        format!(
            "CHECK (size IS NULL OR place IS NULL OR (place = 'database') = (size <= {MAX_FILE_BYTES}))"
        ),
        "CHECK (size IS NOT NULL OR place IS NULL)".to_owned(),
        "CHECK (place IS DISTINCT FROM 'bucket' OR (file_kind IS NOT NULL AND media_type IS NOT NULL AND preview IS NOT NULL))".to_owned(),
        "CHECK (place IS DISTINCT FROM 'bucket' OR content IS NULL)".to_owned(),
    ]
}

/// A value in a combination: a word, a boolean or NULL.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Value {
    Text(&'static str),
    Bool(bool),
    Null,
}

impl Value {
    /// The literal, the same in SQLite (3.23 or newer) and Postgres.
    pub fn literal(self) -> String {
        match self {
            Value::Text(t) => format!("'{}'", t.replace('\'', "''")),
            Value::Bool(true) => "TRUE".to_owned(),
            Value::Bool(false) => "FALSE".to_owned(),
            Value::Null => "NULL".to_owned(),
        }
    }

    /// How a database prints the value in the test queries: the word, `1` or `0` for a boolean
    /// (each query turns booleans into integers), or an empty string for NULL.
    pub fn printed(self) -> String {
        match self {
            Value::Text(t) => t.to_owned(),
            Value::Bool(b) => if b { "1" } else { "0" }.to_owned(),
            Value::Null => String::new(),
        }
    }
}

/// One input combination of one rule, with the answer the Rust function gives.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Case {
    pub rule: Rule,
    pub args: Vec<Value>,
    pub expected: Value,
}

fn word<T: ClosedList>(w: T) -> Value {
    Value::Text(w.as_str())
}

fn opt_word<T: ClosedList>(w: Option<T>) -> Value {
    w.map_or(Value::Null, word)
}

/// Sample paths for `paths_overlap`: files, folders, a prefix that is not a folder.
pub const SAMPLE_PATHS: &[&str] = &["a", "a/", "a/b", "a/b/", "a/bc", "ab", "b/", "b/a"];

/// Every input combination of every word rule, and every pair of [`SAMPLE_PATHS`], each with the
/// Rust function's answer.
///
/// Inputs that are words run over the whole list of the input's type, plus NULL where the input
/// may be missing (`item_status`'s claim when the item has no held claim, `share_status`'s
/// upload when the record has no outbox row). That is 12 + 56 + 72 + 14 + 16 = 170 combinations,
/// plus 8 of `takeover_status`, 8 + 12 + 8 + 40 of the project file rules, and 6 of `visible_to`
/// and 28 of `closed_at_move` (each kind with the states of its own list, and both values of
/// its flag), and 6 of `file_upload_status`.
/// Plan 01 reports 138; it doesn't list its inputs. One reading that gives exactly 138 limits
/// `item_status`'s claim to what a held claim can read as (`live`, `paused`, `expired`, none)
/// and `share_status`'s home to `machine` and `team`: 12 + 56 + 48 + 14 + 8. This list is a
/// superset of that reading.
pub fn combinations() -> Vec<Case> {
    let bools = [false, true];
    let mut out = Vec::new();
    for &state in SessionState::ALL {
        for allowed in bools {
            out.push(Case {
                rule: SESSION_STATUS,
                args: vec![word(state), Value::Bool(allowed)],
                expected: word(session_status(state, allowed)),
            });
        }
    }
    for &claim in ClaimState::ALL {
        for lease_left in bools {
            for &session in SessionStatus::ALL {
                out.push(Case {
                    rule: CLAIM_STATUS,
                    args: vec![word(claim), Value::Bool(lease_left), word(session)],
                    expected: word(claim_status(claim, lease_left, session)),
                });
            }
        }
    }
    let claims: Vec<Option<ClaimStatus>> = ClaimStatus::ALL
        .iter()
        .copied()
        .map(Some)
        .chain([None])
        .collect();
    for &tracker in TrackerState::ALL {
        for in_review in bools {
            for &claim in &claims {
                for &intake in Intake::ALL {
                    out.push(Case {
                        rule: ITEM_STATUS,
                        args: vec![
                            word(tracker),
                            Value::Bool(in_review),
                            opt_word(claim),
                            word(intake),
                        ],
                        expected: word(item_status(tracker, in_review, claim, intake)),
                    });
                }
            }
        }
    }
    for &session in SessionStatus::ALL {
        for fresh in bools {
            out.push(Case {
                rule: SESSION_WORD,
                args: vec![word(session), Value::Bool(fresh)],
                expected: word(session_word(session, fresh)),
            });
        }
    }
    let uploads: Vec<Option<UploadState>> = UploadState::ALL
        .iter()
        .copied()
        .map(Some)
        .chain([None])
        .collect();
    for &home in Home::ALL {
        for &upload in &uploads {
            out.push(Case {
                rule: SHARE_STATUS,
                args: vec![word(home), opt_word(upload)],
                expected: word(share_status(home, upload)),
            });
        }
    }
    for &state in TakeoverState::ALL {
        for offer_left in bools {
            out.push(Case {
                rule: TAKEOVER_STATUS,
                args: vec![word(state), Value::Bool(offer_left)],
                expected: word(takeover_status(state, offer_left)),
            });
        }
    }
    for &state in ShortcutState::ALL {
        for maker_is_member in bools {
            for source_live in bools {
                out.push(Case {
                    rule: SHORTCUT_STATUS,
                    args: vec![
                        word(state),
                        Value::Bool(maker_is_member),
                        Value::Bool(source_live),
                    ],
                    expected: word(shortcut_status(state, maker_is_member, source_live)),
                });
            }
        }
    }
    for &state in FileState::ALL {
        for delete_left in bools {
            for owner_allowed in bools {
                out.push(Case {
                    rule: FILE_STATUS,
                    args: vec![
                        word(state),
                        Value::Bool(delete_left),
                        Value::Bool(owner_allowed),
                    ],
                    expected: word(file_status(state, delete_left, owner_allowed)),
                });
            }
        }
    }
    for &state in VersionState::ALL {
        for among_newest in bools {
            for within_keep in bools {
                out.push(Case {
                    rule: FILE_VERSION_STATUS,
                    args: vec![
                        word(state),
                        Value::Bool(among_newest),
                        Value::Bool(within_keep),
                    ],
                    expected: word(version_status(state, among_newest, within_keep)),
                });
            }
        }
    }
    for &home in Home::ALL {
        for &sync in FileSync::ALL {
            for incoming in bools {
                out.push(Case {
                    rule: FILE_WORD,
                    args: vec![word(home), word(sync), Value::Bool(incoming)],
                    expected: word(file_word(home, sync, incoming)),
                });
            }
        }
    }
    for private_to in [Value::Null, Value::Text("p1"), Value::Text("p2")] {
        for reader in ["p1", "p2"] {
            let p = match private_to {
                Value::Text(t) => Some(t),
                _ => None,
            };
            out.push(Case {
                rule: VISIBLE_TO,
                args: vec![private_to, Value::Text(reader)],
                expected: Value::Bool(visible_to(p, reader)),
            });
        }
    }
    // Sessions and notes carry the flag; items and messages ignore it, so they run with both.
    let mut flagged: Vec<PastRecord> = Vec::new();
    for &state in SessionState::ALL {
        for long_quiet in bools {
            flagged.push(PastRecord::Session { state, long_quiet });
        }
    }
    for written_before_move in bools {
        flagged.push(PastRecord::Note {
            written_before_move,
        });
    }
    for record in flagged {
        let (kind, state, flag) = record.sql_args().expect("a stamped kind");
        out.push(Case {
            rule: CLOSED_AT_MOVE,
            args: vec![word(kind), Value::Text(state), Value::Bool(flag)],
            expected: Value::Bool(closed_at_move(record)),
        });
    }
    let mut unflagged: Vec<PastRecord> = Vec::new();
    unflagged.extend(TrackerState::ALL.iter().map(|&tracker| PastRecord::Item {
        source: Source::Local,
        tracker,
    }));
    unflagged.extend(MessageState::ALL.iter().map(|&m| PastRecord::Message(m)));
    for record in unflagged {
        for flag in bools {
            let (kind, state, _) = record.sql_args().expect("a stamped kind");
            out.push(Case {
                rule: CLOSED_AT_MOVE,
                args: vec![word(kind), Value::Text(state), Value::Bool(flag)],
                expected: Value::Bool(closed_at_move(record)),
            });
        }
    }
    for &state in FileUploadState::ALL {
        for time_left in bools {
            out.push(Case {
                rule: FILE_UPLOAD_STATUS,
                args: vec![word(state), Value::Bool(time_left)],
                expected: word(upload_status(state, time_left)),
            });
        }
    }
    for &a in SAMPLE_PATHS {
        for &b in SAMPLE_PATHS {
            out.push(Case {
                rule: PATHS_OVERLAP,
                args: vec![Value::Text(a), Value::Text(b)],
                expected: Value::Bool(paths_overlap(a, b)),
            });
        }
    }
    out
}

/// One query that evaluates `rule` for every case given, in either database. It returns two
/// columns, the case's index and the result as text (booleans as `1` or `0`), ordered by index.
/// With `call`, the rule is called as that function (such as `pg_temp.r_session_status`);
/// without, its expression is inlined.
pub fn query(rule: &Rule, cases: &[(usize, &Case)], call: Option<&str>) -> String {
    let columns: Vec<&str> = rule.params.iter().map(|(p, _)| *p).collect();
    let rows: Vec<String> = cases
        .iter()
        .map(|(i, case)| {
            let values: Vec<String> = case.args.iter().map(|v| v.literal()).collect();
            format!("({i}, {})", values.join(", "))
        })
        .collect();
    let refs: Vec<String> = columns.iter().map(|c| format!("t.{c}")).collect();
    let expr = match call {
        Some(function) => format!("{function}({})", refs.join(", ")),
        None => inline(rule, &refs.iter().map(String::as_str).collect::<Vec<_>>()),
    };
    let result = match rule.returns {
        SqlType::Text => expr,
        SqlType::Bool => format!("CASE WHEN {expr} THEN '1' ELSE '0' END"),
    };
    format!(
        "WITH t(i, {}) AS (VALUES\n  {}\n)\nSELECT t.i, {} FROM t ORDER BY t.i;\n",
        columns.join(", "),
        rows.join(",\n  "),
        result
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inline_replaces_parameters_and_leaves_literals() {
        let sql = inline(
            &ITEM_STATUS,
            &["i.tracker_state", "r.open", "c.status", "i.intake"],
        );
        assert!(sql.contains("WHEN (r.open) THEN 'in_review'"), "{sql}");
        assert!(sql.contains("(i.tracker_state) <> 'open'"), "{sql}");
        assert!(!sql.contains(" claim "), "{sql}");
    }

    #[test]
    fn every_rule_names_only_its_parameters() {
        let keywords = [
            "CASE", "WHEN", "THEN", "ELSE", "END", "IN", "NOT", "AND", "OR", "IS", "NULL", "TRUE",
            "FALSE", "substr", "length",
        ];
        for rule in RULES {
            let args: Vec<String> = rule.params.iter().map(|(p, _)| format!("x_{p}")).collect();
            let sql = inline(rule, &args.iter().map(String::as_str).collect::<Vec<_>>());
            let mut rest = String::new();
            let mut in_quote = false;
            for c in sql.chars() {
                if c == '\'' {
                    in_quote = !in_quote;
                } else if !in_quote {
                    rest.push(c);
                }
            }
            for word in rest.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_')) {
                if word.is_empty()
                    || word.starts_with("x_")
                    || word.chars().all(|c| c.is_ascii_digit())
                {
                    continue;
                }
                assert!(
                    keywords.contains(&word),
                    "{}: unknown name `{word}`",
                    rule.name
                );
            }
        }
    }

    #[test]
    fn there_is_one_case_per_combination() {
        let cases = combinations();
        let count = |r: Rule| cases.iter().filter(|c| c.rule == r).count();
        assert_eq!(count(SESSION_STATUS), 12);
        assert_eq!(count(CLAIM_STATUS), 56);
        assert_eq!(count(ITEM_STATUS), 72);
        assert_eq!(count(SESSION_WORD), 14);
        assert_eq!(count(SHARE_STATUS), 16);
        assert_eq!(count(TAKEOVER_STATUS), 8);
        assert_eq!(count(SHORTCUT_STATUS), 8);
        assert_eq!(count(FILE_STATUS), 12);
        assert_eq!(count(FILE_VERSION_STATUS), 8);
        assert_eq!(count(FILE_WORD), 40);
        assert_eq!(count(VISIBLE_TO), 6);
        assert_eq!(count(CLOSED_AT_MOVE), 28);
        assert_eq!(count(FILE_UPLOAD_STATUS), 6);
        assert_eq!(
            count(PATHS_OVERLAP),
            SAMPLE_PATHS.len() * SAMPLE_PATHS.len()
        );
    }

    #[test]
    fn check_lists_come_from_the_enum() {
        assert_eq!(
            check_in::<crate::claim::ClaimState>("state"),
            "CHECK (state IN ('held','released','expired','taken_over'))"
        );
        assert_eq!(email_code_open(), "state IN ('pending','verified')");
        assert_eq!(
            email_code_checks()[..4],
            [
                "CHECK (purpose IN ('sign_in','add_email'))",
                "CHECK (state IN ('pending','verified','used','failed','replaced'))",
                "CHECK (attempts BETWEEN 0 AND 5)",
                "CHECK ((state IN ('pending','verified')) = (settled_at IS NULL))",
            ]
        );
        assert_eq!(
            invitation_email_checks()[3],
            "CHECK (sent_count BETWEEN 0 AND 6)"
        );
        assert_eq!(
            email_outbox_checks()[..2],
            [
                "CHECK (kind IN ('sign_in_code','add_email_code','invitation','methods_changed'))",
                "CHECK (state IN ('pending','sent','failed'))",
            ]
        );
        assert!(
            rate_counter_checks()[0].starts_with("CHECK (kind IN ('codes_per_address_minute',")
        );
        assert_eq!(
            invitation_opened_checks()[0],
            "CHECK (state <> 'accepted' OR opened_at IS NOT NULL)"
        );
        assert_eq!(user_checks().len(), 6);
        assert_eq!(
            project_file_upload_checks()[..3],
            [
                "CHECK (state IN ('begun','committed','abandoned'))",
                "CHECK (size BETWEEN 1048577 AND 5368709120)",
                "CHECK (pieces BETWEEN 0 AND 10000)",
            ]
        );
        assert_eq!(
            project_file_version_checks()[0],
            "CHECK (place IN ('database','bucket'))"
        );
        assert_eq!(
            sign_in_device_check(),
            "CHECK (state = 'waiting' OR device_sealed IS NULL)"
        );
        let f = postgres_function(&SESSION_STATUS, "sync");
        assert!(f.starts_with("CREATE OR REPLACE FUNCTION sync.r_session_status(state text, allowed boolean) RETURNS text"));
    }
}
