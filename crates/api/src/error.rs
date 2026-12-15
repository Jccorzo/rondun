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
        }
    }

    /// The HTTP status for this body: the code's, or 409 for a code this version doesn't know.
    pub fn http_status(&self) -> u16 {
        self.error.code.known().map_or(409, Code::http_status)
    }
}
