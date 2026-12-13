//! Answers only the local core gives, on its socket: the repositories this machine watches, and
//! the reviewed change of a tool's settings file (desktop/experience.md, sections 2 and 3).
//!
//! A settings change is previewed first and applied with the hash of the file the person saw.
//! If the file changed since, nothing is written: the answer is `409 stale` with the new preview
//! as `current`. A read-only file is `403 not_allowed`, a file that isn't valid JSON is
//! `400 bad_input`; in both nothing is written.

use crate::common::*;
use crate::views::RepositoryRef;
use crate::word::{OpenWord, Word};
use rules::session::Agent;
use rules::setup::{DiffSide, SetupChange};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// A repository this machine watches, with its folder.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct LocalRepository {
    pub repository: RepositoryRef,
    /// The folder of its main checkout, as the system writes it.
    pub folder: String,
}

/// `GET /v0/local/repositories`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct RepositoriesAnswer {
    pub server_time: Time,
    pub repositories: Vec<LocalRepository>,
}

/// `POST /v0/local/tools/{tool}/preview`: what connecting or disconnecting would write.
/// Nothing is written.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SetupPreviewRequest {
    pub change: Word<SetupChange>,
    /// `None`: the tool's file in the home folder, for every folder. Otherwise the project
    /// file of this one folder.
    pub folder: Option<String>,
}

/// One line of the file as it would be.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct DiffLine {
    pub side: OpenWord<DiffSide>,
    pub text: String,
}

/// The preview of a settings change.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SetupPreviewView {
    pub tool: OpenWord<Agent>,
    pub change: OpenWord<SetupChange>,
    pub folder: Option<String>,
    /// The settings file.
    pub file: String,
    /// SHA-256 of the file as read for this preview, 64 hexadecimal digits; `None` when the
    /// file doesn't exist yet and applying creates it.
    pub file_sha256: Option<String>,
    /// The whole file as it would be, line by line.
    pub lines: Vec<DiffLine>,
    /// Where the copy of the file goes before it is changed; `None` when it is created.
    pub backup: Option<String>,
}

/// `POST /v0/local/tools/{tool}/apply`: write the change the person saw.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SetupApply {
    pub change: Word<SetupChange>,
    pub folder: Option<String>,
    /// The preview's `file_sha256`, as the person saw it.
    pub seen_sha256: Option<String>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_new_file_has_no_hash_and_no_backup() {
        let p = SetupPreviewView {
            tool: Agent::ClaudeCode.into(),
            change: SetupChange::Connect.into(),
            folder: None,
            file: "~/.claude/settings.json".into(),
            file_sha256: None,
            lines: vec![DiffLine {
                side: DiffSide::Added.into(),
                text: "{".into(),
            }],
            backup: None,
        };
        let json = serde_json::to_value(&p).unwrap();
        assert_eq!(json["file_sha256"], serde_json::Value::Null);
        assert_eq!(json["lines"][0]["side"], "added");
        assert_eq!(serde_json::from_value::<SetupPreviewView>(json).unwrap(), p);
    }
}
