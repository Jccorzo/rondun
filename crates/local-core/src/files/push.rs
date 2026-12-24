//! Sending (plan 07, 5.5): a `pending` file's write, claimed once with its id and exact bytes,
//! sent again byte for byte until the server answers, and each answer sorted into one
//! [`Sent`] so the pass reacts the same way whatever route gave it.

use crate::net::Reply;
use api::project::{ProjectFileDelete, ProjectFileView, ProjectFileWrite, ProjectFileWritten};
use api::requests::One;
use api::{Current, ErrorBody, FileWriteId};
use base64::Engine as _;
use rules::Code;
use rules::project_file::{self as pf, HeldBack};
use store::WriteAnswer;

/// The body of a write: the bytes as base64, with their SHA-256.
pub fn write_body(
    path: &str,
    base_version: i64,
    bytes: &[u8],
    sha256: &str,
    executable: bool,
    session: Option<&str>,
) -> ProjectFileWrite {
    ProjectFileWrite {
        path: path.to_owned(),
        base_version,
        content: base64::engine::general_purpose::STANDARD.encode(bytes),
        sha256: sha256.to_owned(),
        executable,
        session: session.map(api::SessionId::new),
    }
}

/// The body of a delete of a file this machine saw at `seen_version`.
pub fn delete_body(write: &str, seen_version: i64) -> ProjectFileDelete {
    ProjectFileDelete {
        write: FileWriteId::new(write),
        seen_version,
    }
}

/// Why a file isn't sent, from its name and its bytes, checked in this order before every send
/// (5.5, step 1). `None`: it may go.
pub fn hold_back(path: &str, bytes: &[u8], read_only: bool) -> Option<HeldBack> {
    if read_only {
        return Some(HeldBack::ReadOnly);
    }
    if checkpoint::redact::always_left_out(path).is_some() {
        return Some(HeldBack::SecretFile);
    }
    let text = String::from_utf8_lossy(bytes);
    if checkpoint::redact::Redactor::new()
        .holds_secret(&text)
        .is_some()
    {
        return Some(HeldBack::Secret);
    }
    if bytes.len() > pf::MAX_FILE_BYTES {
        return Some(HeldBack::TooLarge);
    }
    if pf::check_path(path).is_err() {
        return Some(HeldBack::BadName);
    }
    None
}

/// Why a big file isn't sent, from its name only: its bytes are not read for secrets (a scan of
/// gigabytes per change would be slow; a big file is a picture, a video, an archive). `None`: it
/// may go.
pub fn hold_back_by_name(path: &str) -> Option<HeldBack> {
    if checkpoint::redact::always_left_out(path).is_some() {
        return Some(HeldBack::SecretFile);
    }
    if pf::check_path(path).is_err() {
        return Some(HeldBack::BadName);
    }
    None
}

/// Which rule of the secret scan matched, for the app and the command: never the secret.
pub fn secret_kind(path: &str, bytes: &[u8]) -> Option<String> {
    if let Some(why) = checkpoint::redact::always_left_out(path) {
        return Some(why.to_owned());
    }
    checkpoint::redact::Redactor::new().holds_secret(&String::from_utf8_lossy(bytes))
}

/// How a write or a delete ended, sorted once.
// The views are read once per file; boxing would only add noise.
#[allow(clippy::large_enum_variant)]
#[derive(Clone, Debug, PartialEq)]
pub enum Sent {
    /// 200: stored (or `unchanged`), as the store settles it: the file as the server has it now,
    /// and whether this write made it.
    Stored(WriteAnswer),
    /// 409 `stale`: the file now, and the conflict copy that keeps what was sent (none for a
    /// delete that met a newer edit).
    Stale {
        file: ProjectFileView,
        copy: Option<ProjectFileView>,
        /// The answer as it came, which the store keeps.
        body: ErrorBody,
    },
    /// 404: the file is gone on the server. The row gets a new id and goes again as a new file.
    FileGone,
    /// 409 `quota_full`: this file is refused, and sending pauses for the whole project.
    QuotaFull(ErrorBody),
    /// Another refusal that settles the write (`push_refusal_settles`): kept and shown.
    Refused(ErrorBody),
    /// 403 `not_member`: the project moves to `leaving`.
    NotMember(ErrorBody),
    /// 401, 426, 5xx or no answer: nothing changes here; the core's handling applies.
    Wait(Wait),
}

/// Why a send waits, for the core's loop.
#[allow(clippy::large_enum_variant)]
#[derive(Clone, Debug, PartialEq)]
pub enum Wait {
    SignedOut,
    UpdateRequired(ErrorBody),
    /// 402 `cloud_ended`: the team's cloud ended; the write waits until it is on again.
    CloudEnded(ErrorBody),
    NoAnswer(String),
}

fn stale(body: ErrorBody) -> Sent {
    match &body.current {
        Some(Current::ProjectFile(now)) => Sent::Stale {
            file: now.file.clone(),
            copy: now.conflict_copy.clone(),
            body,
        },
        // A 409 stale without the file: the server is wrong; keep it as a refusal people see.
        _ => Sent::Refused(body),
    }
}

fn refused(status: u16, body: ErrorBody) -> Sent {
    match body.error.code.known() {
        Some(Code::Stale) => stale(body),
        Some(Code::QuotaFull) => Sent::QuotaFull(body),
        Some(Code::NotFound) if status == 404 => Sent::FileGone,
        Some(Code::NotMember) => Sent::NotMember(body),
        Some(Code::SignedOut) => Sent::Wait(Wait::SignedOut),
        Some(Code::UpdateRequired) => Sent::Wait(Wait::UpdateRequired(body)),
        Some(Code::CloudEnded) => Sent::Wait(Wait::CloudEnded(body)),
        Some(code) if !pf::push_refusal_settles(code) => {
            Sent::Wait(Wait::NoAnswer(body.error.message))
        }
        _ => Sent::Refused(body),
    }
}

/// A write, or an upload's commit, that the server took.
pub(super) fn stored(written: ProjectFileWritten) -> Sent {
    Sent::Stored(match written.created {
        true => WriteAnswer::Created(written.file),
        false => WriteAnswer::Stored(written.file),
    })
}

/// Sorts the answer to `project_file_write`.
pub fn sort_write(reply: Reply<One<ProjectFileWritten>>) -> Sent {
    match reply {
        Reply::Done { answer, .. } => stored(answer.view),
        Reply::Refused { status, body } => refused(status, body),
        Reply::SignedOut => Sent::Wait(Wait::SignedOut),
        Reply::NotMember(body) => Sent::NotMember(body),
        Reply::UpdateRequired(body) => Sent::Wait(Wait::UpdateRequired(body)),
        Reply::NoAnswer(why) => Sent::Wait(Wait::NoAnswer(why)),
    }
}

/// Sorts the answer to `project_file_delete`.
pub fn sort_delete(reply: Reply<One<ProjectFileView>>) -> Sent {
    match reply {
        Reply::Done { answer, .. } => Sent::Stored(WriteAnswer::Stored(answer.view)),
        Reply::Refused { status, body } => refused(status, body),
        Reply::SignedOut => Sent::Wait(Wait::SignedOut),
        Reply::NotMember(body) => Sent::NotMember(body),
        Reply::UpdateRequired(body) => Sent::Wait(Wait::UpdateRequired(body)),
        Reply::NoAnswer(why) => Sent::Wait(Wait::NoAnswer(why)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn body(code: Code) -> ErrorBody {
        ErrorBody::from_refusal(&rules::Refusal::new(code), None)
    }

    #[test]
    fn each_answer_is_sorted_once() {
        let r = |status, code| {
            sort_write(Reply::Refused {
                status,
                body: body(code),
            })
        };
        assert_eq!(r(404, Code::NotFound), Sent::FileGone);
        assert!(matches!(r(409, Code::QuotaFull), Sent::QuotaFull(_)));
        assert!(matches!(r(400, Code::BadInput), Sent::Refused(_)));
        assert!(matches!(r(403, Code::NotAllowed), Sent::Refused(_)));
        // A stale answer without the file is shown, never taken as a conflict.
        assert!(matches!(r(409, Code::Stale), Sent::Refused(_)));
        // What isn't a refusal of the write waits.
        assert!(matches!(r(503, Code::Unavailable), Sent::Wait(_)));
        assert_eq!(sort_write(Reply::SignedOut), Sent::Wait(Wait::SignedOut));
        assert!(matches!(
            sort_write(Reply::NotMember(body(Code::NotMember))),
            Sent::NotMember(_)
        ));
        assert!(matches!(
            sort_delete(Reply::NoAnswer("down".into())),
            Sent::Wait(Wait::NoAnswer(_))
        ));
    }

    #[test]
    fn a_secret_or_a_key_file_is_held_back_before_anything_else() {
        assert_eq!(hold_back(".env", b"A=1", false), Some(HeldBack::SecretFile));
        assert_eq!(
            hold_back("notes.md", b"key = AKIAIOSFODNN7EXAMPLE", false),
            Some(HeldBack::Secret)
        );
        assert_eq!(
            hold_back("big.bin", &vec![b'a'; pf::MAX_FILE_BYTES + 1], false),
            Some(HeldBack::TooLarge)
        );
        assert_eq!(hold_back("aux.md", b"x", false), Some(HeldBack::BadName));
        assert_eq!(hold_back("notes.md", b"plain", false), None);
        assert_eq!(
            hold_back("notes.md", b"plain", true),
            Some(HeldBack::ReadOnly)
        );
    }
}
