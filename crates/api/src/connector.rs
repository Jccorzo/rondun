//! The Claude connector: the team server's MCP endpoint, which a person adds to claude.ai under
//! Connectors, signs in to with OAuth, and then reaches from Claude's chats, cloud sessions and
//! desktop app. Its states and moves are `rules::connector`.
//!
//! Here: the web app's view of a person's grants, and the remote tools. The remote tools have no
//! session handle (claude.ai doesn't run a rondun session): each names the team and repository or
//! project it acts on, as `sync_places` lists them, and acts for the signed-in person as an agent.
//! Their names, descriptions and answers are the local tools' where the meaning is the same.

use crate::common::*;
use crate::mcp::{Tool, descriptions};
use crate::project::{ProjectFileView, ProjectFileWritten};
use crate::requests::{Change, ChangeResult};
use crate::views::{ActionView, MessageView};
use crate::word::{OpenWord, Word};
use rules::cloud_pair::PairState;
use rules::connector::{GrantStatus, RevokedWhy};
use rules::message::MessageKind;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// The MCP endpoint's path on the team server; the URL a person pastes is the server's public
/// address followed by this.
pub const MCP_PATH: &str = "/mcp";

/// One grant: the person's yes to one client, as the web app lists it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ConnectorGrantView {
    pub id: ConnectorGrantId,
    /// The client's name as the person saw it when they said yes, such as `Claude`.
    pub client: String,
    /// The host the client's sign-in returned to, such as `claude.ai`.
    pub redirect_host: String,
    pub status: OpenWord<GrantStatus>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revoked_why: Option<OpenWord<RevokedWhy>>,
    pub created_at: Time,
    /// When the client first used the grant's code.
    pub connected_at: Option<Time>,
    /// When the client last called a tool (to the minute).
    pub last_used_at: Option<Time>,
    pub actions: Vec<ActionView>,
}

/// `GET /v0/connector/grants`: the signed-in person's grants, newest first.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ConnectorGrantsAnswer {
    pub server_time: Time,
    /// The URL to paste into claude.ai's "Add custom connector".
    pub connector_url: String,
    pub grants: Vec<ConnectorGrantView>,
}

// ---- Remote tools ----

/// The connector's tools. Each acts for the signed-in person, who must still be a member of the
/// team it names: that is read again on every call.
pub const REMOTE_TOOLS: &[Tool] = &[
    Tool {
        name: "sync_places",
        description: "Your teams and their repositories: the team and repository ids the other tools take. Then sync_projects shows which project holds each repository's plans and documents.",
        input: "PlacesInput",
        answer: "MeAnswer",
    },
    Tool {
        name: "sync_board",
        description: descriptions::BOARD,
        input: "RemoteBoardInput",
        answer: "Board",
    },
    Tool {
        name: "sync_message",
        description: descriptions::MESSAGE,
        input: "RemoteMessageInput",
        answer: "MessageViewAnswer",
    },
    Tool {
        name: "sync_answer",
        description: descriptions::ANSWER,
        input: "RemoteAnswerInput",
        answer: "MessageViewAnswer",
    },
    Tool {
        name: "sync_notes",
        description: "The repository's notes: accepted ones go into every briefing; suggested ones wait for a person.",
        input: "RemoteBoardInput",
        answer: "NotesAnswer",
    },
    Tool {
        name: "sync_projects",
        description: "The team's projects: plans, documents and scripts kept outside git, and the repositories in each. Save a plan or document with sync_file_write and the repository you work in: it goes to that repository's project. If no project lists the repository, put it in one with sync_project_attach.",
        input: "ProjectsInput",
        answer: "ProjectsAnswer",
    },
    Tool {
        name: "sync_project_attach",
        description: "Put the repository you work in into a project, when sync_projects shows no project that lists it: one the team has, by its id, or a new one, with an id you make (a UUID) and a name. Send the same id again to retry. A repository that already has a project keeps it, and the answer is that project: only a person moves a repository to another project.",
        input: "RemoteProjectAttachInput",
        answer: "RepositoryProjectAnswer",
    },
    Tool {
        name: "sync_files_list",
        description: "List one project's files. Paths under personal/ are only yours. Save a plan or document with sync_file_write.\n\
It doesn't say which plan is next: read the plans for that. A line `Waits for: <path of a plan>` under a plan's title says that it can't begin before that plan is done, and `Part of:` that it goes with that plan.\n\
Before you begin a plan, save its first step as `- [ ] (doing) <step>` with sync_file_write and the `version` of your last read. If that is refused as stale, read the plan again: when somebody else began it, take another one.",
        input: "RemoteFilesListInput",
        answer: "ProjectFilesAnswer",
    },
    Tool {
        name: "sync_file_read",
        description: "Read one project file as text. Returns its `version`, which you pass to sync_file_write as `seen_version`. For a file that isn't text, such as a picture or a video, it says what the file is instead; see it with sync_file_look, or download it with sync_file_link.",
        input: "RemoteFileReadInput",
        answer: "RemoteFileRead",
    },
    Tool {
        name: "sync_file_write",
        description: descriptions::FILE_WRITE_REMOTE,
        input: "RemoteFileWriteInput",
        answer: "RemoteFileWrittenAnswer",
    },
    Tool {
        name: "sync_file_history",
        description: "The saved versions of one project file, newest first. Read an older one with sync_file_read and its `version`.",
        input: "RemoteFileHistoryInput",
        answer: "ProjectFileVersionsAnswer",
    },
    Tool {
        name: "sync_file_look",
        description: descriptions::FILE_LOOK,
        input: "RemoteFileLookInput",
        answer: "RemoteFileLook",
    },
    Tool {
        name: "sync_file_link",
        description: "A link, good for a few minutes, to download one project file or a picture's preview. Use it for a file that sync_file_read says isn't text, or is too big to read.",
        input: "RemoteFileLinkInput",
        answer: "ProjectFileLinkAnswer",
    },
    Tool {
        name: "sync_pair",
        description: "Pair this cloud session with you, so it shows on your team's board as yours. Pass the cloud_session and secret rondun's hook gave at the session's start. Call it once, before other work.",
        input: "PairInput",
        answer: "PairAnswer",
    },
];

/// `sync_places`: no input.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PlacesInput {}

/// `sync_board` and `sync_notes`: one repository of one team.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RemoteBoardInput {
    pub team: TeamId,
    pub repository: RepositoryId,
}

/// `sync_message`. At most one of `to_item` and `to_session`; neither: everyone.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RemoteMessageInput {
    pub team: TeamId,
    pub repository: RepositoryId,
    pub kind: Word<MessageKind>,
    pub to_item: Option<ItemId>,
    pub to_session: Option<SessionId>,
    pub body: String,
    /// For a question: how long the answer may take.
    pub due_in_minutes: Option<u32>,
}

/// `sync_answer`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RemoteAnswerInput {
    pub team: TeamId,
    pub repository: RepositoryId,
    pub message: MessageId,
    pub answer: String,
}

/// `sync_projects`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProjectsInput {
    pub team: TeamId,
}

/// `sync_project_attach`: the team server's `repository_project_set` with no `seen`, so it
/// attaches a repository that has no project and never moves one
/// (`rules::project::set_repository_project`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RemoteProjectAttachInput {
    pub team: TeamId,
    pub repository: RepositoryId,
    /// A project of the team from sync_projects, or a new id (a UUID) for a new project.
    pub project: ProjectId,
    /// The new project's name. Leave out for a project the team has.
    pub name: Option<String>,
}

/// `sync_files_list`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RemoteFilesListInput {
    pub team: TeamId,
    pub project: ProjectId,
    /// Only paths that start with this. Example: "plans/".
    pub prefix: Option<String>,
}

/// `sync_file_read`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RemoteFileReadInput {
    pub team: TeamId,
    pub project: ProjectId,
    pub path: String,
    /// A version from sync_file_history. Default: the newest.
    pub version: Option<i64>,
}

/// What `sync_file_read` answers.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct RemoteFileRead {
    pub file: ProjectFileView,
    /// The version read.
    pub version: i64,
    /// Empty when `not_text` is set.
    pub text: String,
    /// For a file that isn't text, or is kept in the bucket: what it is, in place of its bytes.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub not_text: Option<crate::project_media::NotText>,
}

/// `sync_file_write`. With `repository`, the server writes in that repository's project, and
/// refuses another one (`rules::project::remote_write_project`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RemoteFileWriteInput {
    pub team: TeamId,
    /// The repository you work in, from sync_places. The file goes into its project. Give it
    /// whenever you work in a repository.
    pub repository: Option<RepositoryId>,
    /// Only for a session that works in no repository: the project to write in. Leave it out
    /// when you give repository.
    pub project: Option<ProjectId>,
    pub path: String,
    pub text: String,
    /// The `version` from your last read of this file. Leave out only for a new file.
    pub seen_version: Option<i64>,
}

/// The project a file went to, in the answer of the connector's `sync_file_write`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct WrittenProject {
    pub id: ProjectId,
    pub name: String,
    /// The names of the repositories in it.
    pub repositories: Vec<String>,
}

/// What the connector's `sync_file_write` answers: the write, and the project the file went to.
/// Its schema is `RemoteFileWrittenAnswer`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct RemoteFileWritten {
    #[serde(flatten)]
    pub written: ProjectFileWritten,
    /// The project the file went to.
    pub project: WrittenProject,
}

/// `sync_file_history`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct RemoteFileHistoryInput {
    pub team: TeamId,
    pub project: ProjectId,
    pub path: String,
}

/// `sync_pair`: the cloud session's id and the secret its hook made (`rules::cloud_pair`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct PairInput {
    /// The cloud session's id, as the hook gave it (not a rondun session handle).
    pub cloud_session: String,
    /// The secret, as the hook gave it: 64 hexadecimal digits.
    pub secret: String,
    /// Only when the repository is in more than one of your teams: which one, from sync_places.
    pub team: Option<TeamId>,
}

/// What `sync_pair` answers.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct PairAnswer {
    pub state: OpenWord<PairState>,
    pub team: TeamId,
    pub repository: RepositoryId,
    pub repository_name: String,
    /// How many of the events that waited for the pairing were applied now.
    pub events_applied: u32,
}

// ---- A cloud session's events, before and after it pairs ----

/// The header that carries a cloud session's pairing secret on the events route. Never logged.
pub const PAIR_SECRET_HEADER: &str = "rondun-pair-secret";

/// `POST /v0/cloud/sessions/{session}/events`: a cloud session's hook events, keyed by the
/// cloud's own session id, with the pairing secret in [`PAIR_SECRET_HEADER`]. No sign-in: the
/// first request makes the pairing and owns it. Only `session_event` changes are taken.
///
/// With a cloud key (`Authorization: Bearer asc_…`, added by the cloud's proxy or sent by the
/// hook), no secret is needed and none is used: the events count at once as the key's maker's,
/// on the key's repository, which must be `repository`. The answer's state is then `paired`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CloudEventsRequest {
    /// The repository's cleaned remote address, such as `github.com/acme/shop`.
    pub repository: String,
    pub repository_name: String,
    /// At most `requests::BATCH_MAX`, in order. Empty when the request only asks or reports.
    pub changes: Vec<Change>,
    /// The session that asks for its messages: the answer then lists those it hasn't been shown.
    /// `None` from a client that doesn't show messages.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session: Option<SessionId>,
    /// The messages the hook gave to that session's agent (`crate::delivery`), at most
    /// [`crate::delivery::SHOWN_MAX`]. Sent again until an answer lists `messages`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub shown: Vec<MessageId>,
}

/// One answer per change: 202 when it is held until the session pairs.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct CloudEventsAnswer {
    pub server_time: Time,
    pub state: OpenWord<PairState>,
    pub results: Vec<ChangeResult>,
    /// What the asking session hasn't been shown, oldest first, after the request's `shown` was
    /// dealt with. `None` when nobody asked, before the session pairs, and from a server that
    /// doesn't say.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub messages: Option<Vec<MessageView>>,
}

/// The input schema of a remote tool, for MCP's `tools/list`.
pub fn remote_input_schema(tool: &str) -> Option<serde_json::Value> {
    fn s<T: JsonSchema>() -> serde_json::Value {
        serde_json::to_value(schemars::schema_for!(T)).expect("schema to JSON")
    }
    Some(match tool {
        "sync_places" => s::<PlacesInput>(),
        "sync_board" | "sync_notes" => s::<RemoteBoardInput>(),
        "sync_message" => s::<RemoteMessageInput>(),
        "sync_answer" => s::<RemoteAnswerInput>(),
        "sync_projects" => s::<ProjectsInput>(),
        "sync_project_attach" => s::<RemoteProjectAttachInput>(),
        "sync_files_list" => s::<RemoteFilesListInput>(),
        "sync_file_read" => s::<RemoteFileReadInput>(),
        "sync_file_write" => s::<RemoteFileWriteInput>(),
        "sync_file_history" => s::<RemoteFileHistoryInput>(),
        "sync_file_look" => s::<crate::project_media::RemoteFileLookInput>(),
        "sync_file_link" => s::<crate::project_media::RemoteFileLinkInput>(),
        "sync_pair" => s::<PairInput>(),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_remote_tool_has_an_input_schema_without_a_session() {
        for tool in REMOTE_TOOLS {
            let schema = remote_input_schema(tool.name).unwrap_or_else(|| panic!("{}", tool.name));
            assert_eq!(schema["type"], "object", "{}", tool.name);
            let required = schema["required"].as_array().cloned().unwrap_or_default();
            assert!(!required.iter().any(|r| r == "session"), "{}", tool.name);
            assert!(tool.name.starts_with("sync_"));
        }
    }

    #[test]
    fn a_file_write_takes_the_repository_and_old_callers_still_read() {
        let team = "7ea30000-0000-4000-8000-000000000001";
        let id = "9a0e0000-0000-4000-8000-000000000001";
        let new: RemoteFileWriteInput = serde_json::from_value(serde_json::json!({
            "team": team, "repository": id, "path": "a.md", "text": "a"
        }))
        .unwrap();
        assert_eq!(new.repository.as_ref().map(RepositoryId::as_str), Some(id));
        assert_eq!(new.project, None);
        let old: RemoteFileWriteInput = serde_json::from_value(serde_json::json!({
            "team": team, "project": id, "path": "a.md", "text": "a"
        }))
        .unwrap();
        assert_eq!(old.repository, None);
        assert_eq!(old.project.as_ref().map(ProjectId::as_str), Some(id));
        let schema = remote_input_schema("sync_file_write").unwrap();
        let required = schema["required"].as_array().unwrap();
        assert!(!required.iter().any(|r| r == "project" || r == "repository"));
        assert!(
            schema["properties"]["repository"]["description"]
                .as_str()
                .unwrap()
                .contains("The file goes into its project")
        );
    }

    #[test]
    fn a_file_write_answer_names_the_project() {
        let examples = crate::examples::all();
        let found = examples
            .iter()
            .find(|e| e.name == "remote_file_written")
            .expect("an example");
        let answer: crate::requests::One<RemoteFileWritten> =
            serde_json::from_value(found.json.clone()).unwrap();
        assert_eq!(answer.view.project.name, "shop");
        assert_eq!(found.json["created"], true);
        assert_eq!(found.json["project"]["repositories"][0], "shop");
        let tool = REMOTE_TOOLS
            .iter()
            .find(|t| t.name == "sync_file_write")
            .unwrap();
        assert_eq!(tool.answer, "RemoteFileWrittenAnswer");
    }

    #[test]
    fn a_tool_on_both_servers_has_one_description() {
        for remote in REMOTE_TOOLS {
            if let Some(local) = crate::mcp::TOOLS.iter().find(|t| t.name == remote.name)
                && local.answer == remote.answer
            {
                assert_eq!(local.description, remote.description, "{}", remote.name);
            }
        }
    }
}
