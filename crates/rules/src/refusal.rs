//! Why a move was refused, or why a request failed: one closed list of codes, each with its HTTP
//! status, the command's exit code and a default sentence (plan 01, 4.1 and 4.3).

use crate::closed_list;
use core::fmt;

closed_list! {
    /// The `error.code` of an answer that refuses a request, or of one that failed (the last
    /// four: 500 and 503).
    pub enum Code("refusal_code") {
        /// Someone else holds the item.
        ItemTaken = "item_taken", "Someone else holds this item.",
        /// The item is closed or gone in its tracker.
        ItemClosed = "item_closed", "This item is closed.",
        /// The session was taken over, ended or revoked: stop writing, don't start a new one.
        SessionOver = "session_over", "This session is over. Stop writing; don't start a new session by itself.",
        /// The session already holds another item.
        SessionBusy = "session_busy", "This session already holds another item. Release it first.",
        /// An exclusive path of another claim.
        PathHeld = "path_held", "Another claim holds this path.",
        /// The takeover was accepted by another, cancelled or is too old.
        TakeoverGone = "takeover_gone", "This takeover was accepted by another session, cancelled or is too old.",
        /// A takeover of this item is already offered.
        TakeoverOpen = "takeover_open", "A takeover of this item is already offered.",
        /// The caller saved an old version.
        Stale = "stale", "This changed since you read it. Nothing was saved.",
        /// The same id was sent before with other content: a bug in the caller.
        IdReused = "id_reused", "This id was used before with other content.",
        /// A question was already answered; the answer carries the first answer.
        AlreadyAnswered = "already_answered", "This question was already answered.",
        /// The move isn't allowed from the current state.
        WrongState = "wrong_state", "This can't be done in its current state.",
        /// The invitation, sign-in code or offer ran out.
        Expired = "expired", "This ran out.",
        /// The team would have no owner left.
        LastOwner = "last_owner", "A team needs an owner. Make someone else owner first.",
        /// The email address or GitHub account is another rondun account's
        /// (`people::may_add_email`, `people::may_connect_github`). Accounts are never merged.
        MethodTaken = "method_taken", "This belongs to another rondun account.",
        /// The sign-in method is the account's only one (`people::may_remove_method`).
        LastMethod = "last_method", "This is your only way to sign in. Add another one first.",
        /// Another active project of the team has that name.
        NameTaken = "name_taken", "Another project of this team has that name.",
        /// A project file write would pass a limit of the project or the team.
        QuotaFull = "quota_full", "This project is full (2,000 files or 200 MiB). Deleting a file frees its place; to free its space, delete it permanently. Deleting old versions frees space too.",
        /// The caller may not do this.
        NotAllowed = "not_allowed", "You can't do this.",
        /// The caller is not a member of the team any more.
        NotMember = "not_member", "You are not in this team any more.",
        /// An invitation by email is accepted only by the account with that verified address
        /// (`people::invitation_step`). The invitation stays open.
        WrongEmail = "wrong_email", "This invitation is for another email address. Sign in with that address.",
        /// The server sends no email: it is off, or its daily ceiling was reached
        /// (`email::email_available`). Link invitations and GitHub sign-in still work.
        EmailOff = "email_off", "Email is off on this server. Continue with GitHub.",
        /// This machine must sign in again.
        SignedOut = "signed_out", "Sign in again.",
        /// The cloud may not be used: the trial of the person (or of every owner of the team)
        /// ended and nobody paid (`people::may_use_cloud`). Answered to a write that sends work
        /// to the cloud (join, batch, a checkpoint, a project file, a move); reads still work.
        /// The client keeps what it was sending, waiting, and stops sending to that team: it
        /// never settles it as refused, and work on the machine goes on. The default sentence
        /// is for the person's own workspace; for a team, `people::may_use_cloud` names it.
        ///
        /// An older client does not know this code: it reads any 4xx it doesn't know as a
        /// refusal and would settle what it was sending as refused. So the server must not
        /// answer `cloud_ended` to a client older than the first one that knows it; the simplest
        /// way is to raise the server's minimum client version to that one before the cloud
        /// check is turned on.
        CloudEnded = "cloud_ended", "Your cloud trial ended. Your work stays on this machine.",
        /// Too many requests of one kind (`limit::RateKind`): the answer carries
        /// `retry_after_ms` and the HTTP header `Retry-After` (`limit::retry_after_seconds`).
        /// Sent again after that wait, the same request may succeed.
        RateLimited = "rate_limited", "Too many tries. Wait a little and try again.",
        /// Nothing has this id.
        NotFound = "not_found", "Not found.",
        /// The request is malformed or a value is out of range.
        BadInput = "bad_input", "This request isn't valid.",
        /// The client is older than the server accepts (plan 01, decision 19).
        UpdateRequired = "update_required", "update rondun",
        /// The team server failed. Try again.
        Internal = "internal", "Something failed on the server. Try again.",
        /// The team server can't serve this now (no database, a service it needs is down or
        /// not set up).
        Unavailable = "unavailable", "The team server can't do this right now. Try again later.",
        /// The local core didn't get an answer from the team server.
        NoAnswer = "no_answer", "The team server didn't answer. Try again when it can be reached.",
        /// The local store on this machine failed: busy, or a broken file.
        LocalStore = "local_store", "rondun's store on this machine failed. Try again.",
    }
}

impl Code {
    /// The HTTP status the server and the local socket answer with.
    pub fn http_status(self) -> u16 {
        match self {
            Code::ItemTaken
            | Code::ItemClosed
            | Code::SessionOver
            | Code::SessionBusy
            | Code::PathHeld
            | Code::TakeoverGone
            | Code::TakeoverOpen
            | Code::Stale
            | Code::IdReused
            | Code::AlreadyAnswered
            | Code::WrongState
            | Code::Expired
            | Code::LastOwner
            | Code::MethodTaken
            | Code::LastMethod
            | Code::NameTaken
            | Code::QuotaFull => 409,
            Code::NotAllowed | Code::NotMember | Code::WrongEmail | Code::EmailOff => 403,
            Code::RateLimited => 429,
            Code::SignedOut => 401,
            Code::CloudEnded => 402,
            Code::NotFound => 404,
            Code::BadInput => 400,
            Code::UpdateRequired => 426,
            Code::Internal | Code::LocalStore => 500,
            Code::Unavailable | Code::NoAnswer => 503,
        }
    }

    /// The `rondun` command's exit code (plan 01, 4.3): 1 unexpected, 2 wrong use,
    /// 3 conflict, 4 server not reached.
    pub fn exit_code(self) -> i32 {
        match self {
            Code::NoAnswer => 4,
            Code::Internal | Code::Unavailable | Code::LocalStore => 1,
            _ if self.http_status() == 409 => 3,
            _ => 2,
        }
    }

    /// The request may succeed if sent again unchanged: the failure was not about the request.
    pub fn is_retryable(self) -> bool {
        self.http_status() >= 500
    }
}

/// A refused move: its code and a sentence for the person.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Refusal {
    pub code: Code,
    pub message: String,
}

impl Refusal {
    /// A refusal with the code's default sentence.
    pub fn new(code: Code) -> Refusal {
        Refusal {
            code,
            message: crate::ClosedList::label(code).to_owned(),
        }
    }

    /// A refusal with a sentence that names who or what, such as
    /// "#42 is held by Ana's agent (claude-code), 11 minutes left".
    pub fn with_message(code: Code, message: impl Into<String>) -> Refusal {
        Refusal {
            code,
            message: message.into(),
        }
    }
}

impl fmt::Display for Refusal {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "{}: {}",
            crate::ClosedList::as_str(self.code),
            self.message
        )
    }
}

impl std::error::Error for Refusal {}

/// Shorthand for a refusal with the default sentence.
pub fn refuse<T>(code: Code) -> Result<T, Refusal> {
    Err(Refusal::new(code))
}

/// The guard for "every write sends what the person saw": `WHERE version = $seen`, else 409
/// `stale` (plan 01, 3.3; plan 02, 2.2 rule 8).
pub fn check_version(seen: i64, current: i64) -> Result<(), Refusal> {
    if seen == current {
        Ok(())
    } else {
        refuse(Code::Stale)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ClosedList;

    #[test]
    fn conflicts_exit_3_failures_1_or_4_and_the_rest_2() {
        for code in Code::ALL {
            let exit = code.exit_code();
            assert_eq!(exit == 3, code.http_status() == 409, "{code}");
            assert_eq!(exit == 1 || exit == 4, code.is_retryable(), "{code}");
            if code.http_status() < 500 {
                assert!(exit == 2 || exit == 3, "{code}");
            }
        }
        assert_eq!(Code::NoAnswer.exit_code(), 4);
        assert_eq!(Code::LocalStore.http_status(), 500);
        assert_eq!(Code::UpdateRequired.label(), "update rondun");
        assert_eq!(Code::CloudEnded.http_status(), 402);
        assert_eq!(Code::CloudEnded.exit_code(), 2);
        assert!(!Code::CloudEnded.is_retryable());
        assert_eq!(Code::RateLimited.http_status(), 429);
        assert_eq!(Code::RateLimited.exit_code(), 2);
        assert!(!Code::RateLimited.is_retryable());
        for c in [Code::WrongEmail, Code::EmailOff] {
            assert_eq!(c.http_status(), 403, "{c}");
        }
        for c in [Code::MethodTaken, Code::LastMethod] {
            assert_eq!(c.http_status(), 409, "{c}");
            assert_eq!(c.exit_code(), 3, "{c}");
        }
    }

    #[test]
    fn a_stale_version_is_refused() {
        assert!(check_version(3, 3).is_ok());
        assert_eq!(check_version(2, 3).unwrap_err().code, Code::Stale);
    }
}
