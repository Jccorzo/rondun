//! The body of every refused request (plan 01, 4.1): the code, a sentence, and the current
//! state, so the caller can react without another request.

use crate::views::*;
use crate::word::OpenWord;
use rules::Code;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// `{"error": {"code": …, "message": …}, "current": {…}}`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ErrorBody {
    pub error: ErrorDetail,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub current: Option<Current>,
    /// For a move refused because the target team has the repository already (`wrong_state`,
    /// `rules::moves::move_check`): the team's own repository, so the person can switch to it.
    /// A field of its own, not a `current`, because a client that doesn't know a `current`
    /// can't read the body at all; one that doesn't know this field skips it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub team_copy: Option<Box<crate::views::TeamCopy>>,
    /// For `rate_limited` (429): how long to wait before trying again, in milliseconds, from
    /// `rules::limit::refusal`. The server also sends the `Retry-After` header in whole seconds
    /// (`rules::limit::retry_after_seconds`). Left out for every other code and by older servers.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub retry_after_ms: Option<i64>,
}

/// The code and its sentence.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ErrorDetail {
    pub code: OpenWord<Code>,
    pub message: String,
}

/// The current state of what the request was about; `about` names its kind.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "about", rename_all = "snake_case")]
pub enum Current {
    Item(ItemView),
    Claim(ClaimView),
    Session(SessionView),
    Takeover(TakeoverView),
    /// For `already_answered`: the question with its first answer.
    Message(MessageView),
    Note(NoteView),
    Fence(FenceView),
    MachineSettings(crate::local::MachineSettings),
    Settings(SettingsView),
    /// For an override refused as `stale`: the pull request's check now.
    GateCheck(GateCheckView),
    /// For `update_required` (426): the version to install.
    Version(VersionView),
    /// For a settings change refused as `stale`: the new preview.
    Preview(crate::local::SetupPreviewView),
    /// For a project file write refused as `stale`: the file now, and the copy that keeps the
    /// caller's content.
    ProjectFile(Box<crate::project::ProjectFileNow>),
    /// For `name_taken`, `id_reused` and a repository move refused as `stale`: the project in
    /// the way.
    Project(crate::project::ProjectView),
    /// For a shortcut refused as `id_reused`: the shortcut with that id.
    Shortcut(crate::project::ShortcutView),
    /// For a local folder decision refused as `stale`: the project on this machine now.
    LocalProject(Box<crate::project::LocalProjectView>),
    /// The invitation as it is now, in every 409 of the invitation routes:
    ///
    /// - `invitation_create` by email, `wrong_state` because the address has an open invitation
    ///   already: that invitation, to send again or revoke;
    /// - `invitation_accept`, `invitation_revoke` and `invitation_resend`, refused `wrong_state`,
    ///   `expired` or `stale`: the invitation the request was about. The message says what
    ///   happened to it (`rules::people::invitation_refusal`), and `status` with `accepted_by`
    ///   lets a screen say it again (`rules::people::invitation_outcome`). Its `actions` are the
    ///   reader's: on the invitation page, someone outside the team has none allowed.
    ///
    /// Only clients that know this `current` call these routes: the web app, and the desktop app
    /// since it has a People screen.
    Invitation(InvitationView),
}

impl ErrorBody {
    /// The body for a refusal from `rules`.
    pub fn from_refusal(r: &rules::Refusal, current: Option<Current>) -> ErrorBody {
        ErrorBody {
            error: ErrorDetail {
                code: r.code.into(),
                message: r.message.clone(),
            },
            current,
            team_copy: None,
            retry_after_ms: None,
        }
    }

    /// The body for a refusal that may be tried again after `wait` (`rate_limited`).
    pub fn with_retry_after(mut self, wait: rules::Millis) -> ErrorBody {
        self.retry_after_ms = Some(wait.0.max(0));
        self
    }

    /// The HTTP status for this body: the code's, or 409 for a code this version doesn't know.
    pub fn http_status(&self) -> u16 {
        self.error.code.known().map_or(409, Code::http_status)
    }
}
