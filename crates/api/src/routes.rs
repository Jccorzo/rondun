//! Every path of the API, once (plan 01, 4.1). The local core serves them on its socket and the
//! team server on HTTPS; both take them from here.
//!
//! Repository paths start with `/v0/teams/{team}/repositories/{repository}`. The local core
//! answers for a repository whose home is this machine under the team [`crate::LOCAL_TEAM`].
//! Machines send the machine token; people use the web app's cookie.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// An HTTP method.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "UPPERCASE")]
pub enum Method {
    Get,
    Put,
    Post,
}

/// Who may call a route.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum Caller {
    /// A machine's core, with the machine token.
    Machine,
    /// A person in the web app, with the cookie: the decisions only a person makes.
    Browser,
    /// Either.
    Both,
    /// Only the local core's socket.
    Local,
}

/// One route: its name, method, path, the schema names of its request and answer, and who may
/// call it.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct Route {
    pub name: &'static str,
    pub method: Method,
    pub path: &'static str,
    pub request: Option<&'static str>,
    pub answer: &'static str,
    pub caller: Caller,
}

/// The prefix of every repository path.
pub const REPOSITORY: &str = "/v0/teams/{team}/repositories/{repository}";

macro_rules! routes {
    ($( $name:literal $method:ident $path:literal $req:tt => $ans:literal $caller:ident ),+ $(,)?) => {
        /// Every route, in the order of plan 01's table.
        pub const ROUTES: &[Route] = &[$(
            Route {
                name: $name,
                method: Method::$method,
                path: $path,
                request: routes!(@req $req),
                answer: $ans,
                caller: Caller::$caller,
            }
        ),+];
    };
    (@req -) => { None };
    (@req $r:literal) => { Some($r) };
}

routes! {
    "version"            Get  "/v0/version" - => "VersionView" Both,
    "join"               Post "/v0/teams/{team}/repositories/{repository}/join" "JoinRequest" => "JoinAnswer" Machine,
    "batch"              Post "/v0/teams/{team}/repositories/{repository}/batch" "BatchRequest" => "BatchAnswer" Machine,
    "session_revoke"     Post "/v0/teams/{team}/repositories/{repository}/sessions/{session}/revoke" - => "SessionViewAnswer" Both,
    "session_link"       Put  "/v0/teams/{team}/repositories/{repository}/sessions/{session}/links/{to}" "SessionLinkPut" => "SessionLinkAnswer" Both,
    "board"              Get  "/v0/teams/{team}/repositories/{repository}/board" - => "Board" Both,
    "briefing"           Get  "/v0/teams/{team}/repositories/{repository}/briefing" - => "Briefing" Machine,
    "claim"              Put  "/v0/teams/{team}/repositories/{repository}/claims/{claim}" "ClaimRequest" => "ClaimAnswer" Machine,
    "claim_release"      Post "/v0/teams/{team}/repositories/{repository}/claims/{claim}/release" "ReleaseRequest" => "ClaimViewAnswer" Both,
    "claim_paths"        Put  "/v0/teams/{team}/repositories/{repository}/claims/{claim}/paths" "PathsRequest" => "ClaimViewAnswer" Machine,
    "item_intake"        Post "/v0/teams/{team}/repositories/{repository}/items/{item}/intake" "IntakeRequest" => "ItemViewAnswer" Browser,
    "item_close"         Post "/v0/teams/{team}/repositories/{repository}/items/{item}/close" - => "ItemViewAnswer" Both,
    "checkpoint_begin"   Put  "/v0/teams/{team}/repositories/{repository}/sessions/{session}/checkpoints/{seq}" "CheckpointBegin" => "CheckpointBeginAnswer" Machine,
    "checkpoint_commit"  Post "/v0/teams/{team}/repositories/{repository}/sessions/{session}/checkpoints/{seq}/commit" "CheckpointCommit" => "CheckpointViewAnswer" Machine,
    "checkpoint_delete"  Post "/v0/teams/{team}/repositories/{repository}/sessions/{session}/checkpoints/{seq}/delete" - => "CheckpointViewAnswer" Both,
    "item_checkpoint"    Get  "/v0/teams/{team}/repositories/{repository}/items/{item}/checkpoint" - => "ItemCheckpointAnswer" Machine,
    "session_checkpoints" Get "/v0/teams/{team}/repositories/{repository}/sessions/{session}/checkpoints" - => "CheckpointsAnswer" Browser,
    "checkpoint_read"    Get  "/v0/teams/{team}/repositories/{repository}/sessions/{session}/checkpoints/{seq}" - => "CheckpointReadAnswer" Browser,
    "takeover_offer"     Put  "/v0/teams/{team}/repositories/{repository}/takeovers/{takeover}" "TakeoverOffer" => "TakeoverViewAnswer" Both,
    "takeover_accept"    Post "/v0/teams/{team}/repositories/{repository}/takeovers/{takeover}/accept" "TakeoverAccept" => "TakeoverAcceptAnswer" Machine,
    "takeover_confirm"   Post "/v0/teams/{team}/repositories/{repository}/takeovers/{takeover}/confirm" "TakeoverConfirm" => "TakeoverViewAnswer" Machine,
    "takeover_read"      Get  "/v0/teams/{team}/repositories/{repository}/takeovers/{takeover}" - => "TakeoverViewAnswer" Both,
    "takeover_cancel"    Post "/v0/teams/{team}/repositories/{repository}/takeovers/{takeover}/cancel" - => "TakeoverViewAnswer" Both,
    "message"            Put  "/v0/teams/{team}/repositories/{repository}/messages/{message}" "MessagePut" => "MessageViewAnswer" Both,
    "message_deliveries" Post "/v0/teams/{team}/repositories/{repository}/deliveries" "DeliveriesRequest" => "DeliveriesAnswer" Machine,
    "message_answer"     Post "/v0/teams/{team}/repositories/{repository}/messages/{message}/answer" "AnswerRequest" => "MessageViewAnswer" Both,
    "message_withdraw"   Post "/v0/teams/{team}/repositories/{repository}/messages/{message}/withdraw" - => "MessageViewAnswer" Both,
    "note"               Put  "/v0/teams/{team}/repositories/{repository}/notes/{note}" "NotePut" => "NoteViewAnswer" Machine,
    "note_accept"        Post "/v0/teams/{team}/repositories/{repository}/notes/{note}/accept" "NoteDecision" => "NoteViewAnswer" Browser,
    "note_reject"        Post "/v0/teams/{team}/repositories/{repository}/notes/{note}/reject" "NoteDecision" => "NoteViewAnswer" Browser,
    "note_retire"        Post "/v0/teams/{team}/repositories/{repository}/notes/{note}/retire" - => "NoteViewAnswer" Browser,
    "handoff"            Put  "/v0/teams/{team}/repositories/{repository}/handoffs/{handoff}" "HandoffPut" => "HandoffViewAnswer" Machine,
    "feed"               Get  "/v0/teams/{team}/repositories/{repository}/feed" - => "FeedAnswer" Both,
    "notes"              Get  "/v0/teams/{team}/repositories/{repository}/notes" - => "NotesAnswer" Both,
    "settings"           Get  "/v0/teams/{team}/repositories/{repository}/settings" - => "SettingsViewAnswer" Both,
    "cloud_keys"         Get  "/v0/teams/{team}/repositories/{repository}/cloud-keys" - => "CloudKeysAnswer" Browser,
    "cloud_key_create"   Post "/v0/teams/{team}/repositories/{repository}/cloud-keys" "CloudKeyCreate" => "CloudKeyViewAnswer" Browser,
    "cloud_key_revoke"   Post "/v0/teams/{team}/repositories/{repository}/cloud-keys/{key}/revoke" - => "CloudKeyViewAnswer" Browser,
    "settings_save"      Put  "/v0/teams/{team}/repositories/{repository}/settings" "SettingsSave" => "SettingsViewAnswer" Browser,
    "pulls"              Get  "/v0/teams/{team}/repositories/{repository}/pulls" - => "GateChecksAnswer" Both,
    "pull_override"      Post "/v0/teams/{team}/repositories/{repository}/pulls/{pull}/override" "GateOverride" => "GateCheckViewAnswer" Browser,
    "gate_setup"         Get  "/v0/teams/{team}/repositories/{repository}/gate-setup" - => "GateSetupViewAnswer" Both,
    "sign_in_start"      Post "/v0/sign-ins" "SignInStart" => "SignInAnswer" Machine,
    "sign_in_status"     Get  "/v0/sign-ins/{code}" - => "SignInStatusAnswer" Machine,
    "sign_in_use"        Post "/v0/sign-ins/{code}/use" "SignInUse" => "MachineToken" Machine,
    "me"                 Get  "/v0/me" - => "MeAnswer" Both,
    // Only a server-sent event stream (`crate::me_feed`): the answer names each event's data.
    "me_feed"            Get  "/v0/me/feed" - => "MeFeedEvent" Both,
    "connector_grants"   Get  "/v0/connector/grants" - => "ConnectorGrantsAnswer" Browser,
    "connector_grant_revoke" Post "/v0/connector/grants/{grant}/revoke" - => "ConnectorGrantViewAnswer" Browser,
    "cloud_session_events" Post "/v0/cloud/sessions/{session}/events" "CloudEventsRequest" => "CloudEventsAnswer" Machine,
    "team_create"        Put  "/v0/teams/{team}" "TeamCreate" => "TeamViewAnswer" Both,
    "move"               Put  "/v0/teams/{team}/moves/{move}" "MoveRequest" => "MoveAnswer" Both,
    "team_copies"        Post "/v0/me/team-copies" "TeamCopiesRequest" => "TeamCopiesAnswer" Machine,
    // Lists only open invitations with time left (`rules::people::invitation_listed`).
    "members"            Get  "/v0/teams/{team}/members" - => "MembersAnswer" Both,
    "member_change"      Put  "/v0/teams/{team}/members/{user}" "MemberChange" => "MemberViewAnswer" Browser,
    "member_remove"      Post "/v0/teams/{team}/members/{user}/remove" - => "MemberViewAnswer" Browser,
    "machine_remove"     Post "/v0/teams/{team}/machines/{machine}/remove" - => "MachineViewAnswer" Browser,
    "invitation_create"  Post "/v0/teams/{team}/invitations" "InvitationCreate" => "InvitationViewAnswer" Both,
    "installations"      Get  "/v0/teams/{team}/github/installations" - => "InstallationsAnswer" Browser,
    "installation_tie"   Post "/v0/teams/{team}/github/installations/{installation}/tie" - => "InstallationViewAnswer" Browser,
    "invitation_accept"  Post "/v0/invitations/{invitation}/accept" "InvitationAccept" => "MemberViewAnswer" Browser,
    "invitation_revoke"  Post "/v0/invitations/{invitation}/revoke" - => "InvitationViewAnswer" Both,
    "invitation_resend"  Post "/v0/invitations/{invitation}/resend" "InvitationResend" => "InvitationViewAnswer" Both,
    "invitation_preview" Post "/v0/invitations/{invitation}/preview" "InvitationPreviewRequest" => "InvitationPreviewAnswer" Browser,
    "sign_in_preview"    Get  "/v0/sign-ins/{code}/preview" - => "SignInApprovalAnswer" Browser,
    "sign_in_decide"     Post "/v0/sign-ins/{code}/decide" "SignInDecide" => "SignInApprovalAnswer" Browser,
    "auth_methods"       Get  "/v0/auth/methods" - => "AuthMethods" Browser,
    "email_code_start"   Post "/v0/auth/email/start" "EmailCodeStart" => "EmailCodeStarted" Browser,
    "email_code_verify"  Post "/v0/auth/email/verify" "EmailCodeVerify" => "EmailVerified" Browser,
    "email_link"         Post "/v0/auth/email/link" "EmailLinkVerify" => "EmailVerified" Browser,
    "email_register"     Post "/v0/auth/email/register" "EmailRegister" => "EmailVerified" Browser,
    "account"            Get  "/v0/me/account" - => "AccountMethodsAnswer" Browser,
    "account_email_remove" Post "/v0/me/account/email/remove" "AccountEmailRemove" => "AccountMethodsAnswer" Browser,
    "account_github_remove" Post "/v0/me/account/github/remove" "AccountGithubRemove" => "AccountMethodsAnswer" Browser,
    "local_tools"        Get  "/v0/local/tools" - => "ToolsAnswer" Local,
    "local_repositories" Get  "/v0/local/repositories" - => "RepositoriesAnswer" Local,
    "local_repositories_scan" Post "/v0/local/repositories/scan" - => "ScanRepositoriesAnswer" Local,
    "local_repository_add" Post "/v0/local/repositories/add" "LocalRepositoryAdd" => "LocalRepositoryAnswer" Local,
    "local_repository_join" Post "/v0/local/repositories/{repository}/join" "LocalRepositoryJoin" => "LocalRepositoryAnswer" Local,
    "local_repository_leave" Post "/v0/local/repositories/{repository}/leave" - => "LocalRepositoryAnswer" Local,
    "local_repositories_join_all" Post "/v0/local/repositories/join-all" "LocalJoinAll" => "LocalJoinAllAnswer" Local,
    "local_repository_team_copy" Post "/v0/local/repositories/{repository}/team-copy" "LocalTeamCopyAnswer" => "LocalRepositoryAnswer" Local,
    "local_team_create"  Post "/v0/local/teams" "TeamCreate" => "TeamViewAnswer" Local,
    "fence_hook_event" Post "/v0/local/fence/hook" "FenceHook" => "FenceReply" Local,
    "fence_checkpoint_save" Post "/v0/local/fence/checkpoint" - => "FenceReply" Local,
    "fence_confirm" Post "/v0/local/fence/confirm" "FenceConfirm" => "FenceReply" Local,
    "fence_messages_printed" Post "/v0/local/fence/messages" "FenceMessagesPrinted" => "FenceReply" Local,
    "local_ledger" Get "/v0/local/ledger" - => "LocalLedger" Local,
    "local_takeover_grade" Post "/v0/local/takeovers/{takeover}/grade" "TakeoverGrade" => "LocalLedger" Local,
    "local_loop_dismiss" Post "/v0/local/sessions/{session}/loop/dismiss" - => "LoopViewAnswer" Local,
    "local_session_pause_and_save" Post "/v0/local/sessions/{session}/pause-and-save" - => "LoopViewAnswer" Local,
    "team_week_counts_put" Put "/v0/teams/{team}/repositories/{repository}/weeks/{week}/counts" "WeekCountsPut" => "LedgerWeekAnswer" Machine,
    "team_report" Get "/v0/teams/{team}/report" - => "TeamReport" Browser,
    "local_stops" Get "/v0/local/stops" - => "LocalStops" Local,
    "local_stop_notified" Post "/v0/local/stops/{stop}/notified" - => "StopViewAnswer" Local,
    "local_stop_drop" Post "/v0/local/stops/{stop}/drop" - => "StopViewAnswer" Local,
    "local_sync" Post "/v0/local/sync" - => "LocalSyncAnswer" Local,
    "local_settings" Get "/v0/local/settings" - => "MachineSettings" Local,
    "local_settings_change" Put "/v0/local/settings" "MachineSettingsChange" => "MachineSettings" Local,
    "local_continue_start" Post "/v0/local/continue/start" "ContinueStart" => "ContinueStarted" Local,
    "local_review_start" Post "/v0/local/review/start" "LocalReviewStart" => "LocalReviewStarted" Local,
    "local_sessions_summary" Get "/v0/local/sessions/summary" - => "LocalSessionsSummary" Local,
    "local_card_aside" Post "/v0/local/cards/aside" "LocalCardAside" => "LocalAsides" Local,
    "local_card_back" Post "/v0/local/cards/back" "LocalCardBack" => "LocalAsides" Local,
    "local_session_links" Get "/v0/local/sessions/{session}/links" - => "LinkChoicesAnswer" Local,
    "local_link_decide" Post "/v0/local/links" "LinkDecision" => "SessionLinksAnswer" Local,
    "local_plans" Get "/v0/local/plans" - => "LocalPlans" Local,
    "local_session_plan" Get "/v0/local/sessions/{session}/plan" - => "LocalSessionPlanAnswer" Local,
    "local_session_workspace" Get "/v0/local/sessions/{session}/workspace" - => "LocalSessionWorkspaceAnswer" Local,
    "local_tool_preview" Post "/v0/local/tools/{tool}/preview" "SetupPreviewRequest" => "SetupPreviewViewAnswer" Local,
    "local_tool_apply"   Post "/v0/local/tools/{tool}/apply" "SetupApply" => "ToolViewAnswer" Local,
    "local_tool_approve" Post "/v0/local/tools/{tool}/approve" - => "ToolViewAnswer" Local,
    "projects"           Get  "/v0/teams/{team}/projects" - => "ProjectsAnswer" Both,
    "project"            Put  "/v0/teams/{team}/projects/{project}" "ProjectPut" => "ProjectViewAnswer" Both,
    "project_delete"     Post "/v0/teams/{team}/projects/{project}/delete" "ProjectDelete" => "ProjectViewAnswer" Browser,
    "repository_project" Get  "/v0/teams/{team}/repositories/{repository}/project" - => "RepositoryProjectAnswer" Both,
    "repository_project_set" Put "/v0/teams/{team}/repositories/{repository}/project" "RepositoryProjectSet" => "RepositoryProjectAnswer" Both,
    "shortcut"           Put  "/v0/teams/{team}/repositories/{repository}/shortcuts/{shortcut}" "ShortcutPut" => "ShortcutViewAnswer" Both,
    "shortcut_remove"    Post "/v0/teams/{team}/repositories/{repository}/shortcuts/{shortcut}/remove" - => "ShortcutViewAnswer" Both,
    "cloud_key_scope"    Get  "/v0/cloud-key" - => "CloudKeyScopeAnswer" Machine,
    "project_changes"    Get  "/v0/teams/{team}/projects/{project}/changes" - => "ProjectChangesAnswer" Both,
    "plan_activity" Get "/v0/teams/{team}/projects/{project}/plan-activity" - => "PlanActivityAnswer" Browser,
    "plan_launch" Put "/v0/teams/{team}/projects/{project}/files/{file}/launches/{launch}" "PlanLaunchPut" => "PlanLaunchAnswer" Browser,
    "plan_poll" Post "/v0/teams/{team}/projects/{project}/launch-poll" "PlanLaunchPoll" => "PlanInboxAnswer" Machine,
    "project_files"      Get  "/v0/teams/{team}/projects/{project}/files" - => "ProjectFilesAnswer" Both,
    "project_file"       Get  "/v0/teams/{team}/projects/{project}/files/{file}" - => "ProjectFileContentAnswer" Both,
    "project_file_versions" Get "/v0/teams/{team}/projects/{project}/files/{file}/versions" - => "ProjectFileVersionsAnswer" Both,
    "project_file_write" Put  "/v0/teams/{team}/projects/{project}/files/{file}/writes/{write}" "ProjectFileWrite" => "ProjectFileWrittenAnswer" Both,
    "project_file_delete" Post "/v0/teams/{team}/projects/{project}/files/{file}/delete" "ProjectFileDelete" => "ProjectFileViewAnswer" Both,
    "project_file_restore" Post "/v0/teams/{team}/projects/{project}/files/{file}/restore" "ProjectFileRestore" => "ProjectFileViewAnswer" Both,
    "project_file_resolve" Post "/v0/teams/{team}/projects/{project}/files/{file}/resolve" "ProjectFileResolve" => "ProjectFileViewAnswer" Both,
    "project_file_share" Post "/v0/teams/{team}/projects/{project}/files/{file}/share" "ProjectFileShare" => "ProjectFileViewAnswer" Both,
    "project_file_purge" Post "/v0/teams/{team}/projects/{project}/files/{file}/purge" "ProjectFilePurge" => "ProjectFilePurgedAnswer" Both,
    "project_file_purge_versions" Post "/v0/teams/{team}/projects/{project}/files/{file}/purge-versions" "ProjectFilePurgeVersions" => "ProjectFilePurgedAnswer" Both,
    "project_files_delete" Post "/v0/teams/{team}/projects/{project}/delete-files" "ProjectFilesDelete" => "ProjectFilesDeletedAnswer" Both,
    "project_empty_deleted" Post "/v0/teams/{team}/projects/{project}/empty-deleted" "ProjectEmptyDeleted" => "ProjectEmptiedAnswer" Both,
    "project_file_upload" Put "/v0/teams/{team}/projects/{project}/files/{file}/uploads/{write}" "ProjectFileUploadBegin" => "ProjectFileUploadAnswer" Both,
    "project_file_upload_read" Get "/v0/teams/{team}/projects/{project}/files/{file}/uploads/{write}" - => "ProjectFileUploadAnswer" Both,
    "project_file_upload_commit" Post "/v0/teams/{team}/projects/{project}/files/{file}/uploads/{write}/commit" "ProjectFileUploadCommit" => "ProjectFileWrittenAnswer" Both,
    "project_file_upload_abandon" Post "/v0/teams/{team}/projects/{project}/files/{file}/uploads/{write}/abandon" - => "ProjectFileUploadAnswer" Both,
    "project_file_link" Get "/v0/teams/{team}/projects/{project}/files/{file}/link" - => "ProjectFileLinkAnswer" Both,
    "project_file_previews" Put "/v0/teams/{team}/projects/{project}/files/{file}/versions/{version}/previews" "ProjectFilePreviewsBegin" => "ProjectFilePreviewsAnswer" Both,
    "project_file_previews_commit" Post "/v0/teams/{team}/projects/{project}/files/{file}/versions/{version}/previews/commit" "ProjectFilePreviewsCommit" => "ProjectFileVersionViewAnswer" Both,
    "local_projects"     Get  "/v0/local/projects" - => "LocalProjectsAnswer" Local,
    "local_project_files" Get "/v0/local/projects/{project}/files" - => "LocalProjectFilesAnswer" Local,
    "local_project_file_create" Post "/v0/local/projects/{project}/files/create" "LocalFileCreate" => "LocalFileViewAnswer" Local,
    "local_project_file_move" Post "/v0/local/projects/{project}/files/{file}/move" "LocalFileMove" => "LocalFileViewAnswer" Local,
    "local_project_file_content" Get "/v0/local/projects/{project}/files/{file}/content" - => "LocalFileContentAnswer" Local,
    "local_project_file_versions" Get "/v0/local/projects/{project}/files/{file}/versions" - => "LocalFileVersionsAnswer" Local,
    "local_project_file_restore" Post "/v0/local/projects/{project}/files/{file}/restore" "LocalFileRestore" => "LocalFileViewAnswer" Local,
    "local_project_file_order" Post "/v0/local/projects/{project}/files/{file}/order" "LocalPlanOrderChange" => "LocalPlanOrderAnswer" Local,
    "local_project_files_delete" Post "/v0/local/projects/{project}/files/delete" "LocalFilesDelete" => "LocalFilesDeletedAnswer" Local,
    "local_project_file_resolve" Post "/v0/local/projects/{project}/files/{file}/resolve" "LocalFileResolve" => "LocalFileViewAnswer" Local,
    "local_project_file_get" Post "/v0/local/projects/{project}/files/{file}/get" - => "LocalFileViewAnswer" Local,
    "local_project_file_free" Post "/v0/local/projects/{project}/files/{file}/free" - => "LocalFileViewAnswer" Local,
    "local_project_file_cancel" Post "/v0/local/projects/{project}/files/{file}/cancel" - => "LocalFileViewAnswer" Local,
    "local_project_file_put" Post "/v0/local/projects/{project}/files/put" "LocalFilePut" => "LocalFileViewAnswer" Local,
    "local_transfers" Get "/v0/local/transfers" - => "LocalTransfersAnswer" Local,
    "local_files_settings" Get "/v0/local/files/settings" - => "LocalFilesSettingsAnswer" Local,
    "local_files_settings_change" Put "/v0/local/files/settings" "LocalFilesSettingsChange" => "LocalFilesSettingsAnswer" Local,
    "local_project_delete" Post "/v0/local/projects/{project}/delete" - => "LocalProjectViewAnswer" Local,
    "local_project_folder" Post "/v0/local/projects/{project}/folder" "FolderDecision" => "LocalProjectViewAnswer" Local,
    "local_project_follow" Post "/v0/local/projects/{project}/follow" "FollowSet" => "LocalProjectViewAnswer" Local,
    "local_project_share" Post "/v0/local/projects/{project}/share" "ProjectShare" => "LocalProjectViewAnswer" Local,
    "local_project_sync" Post "/v0/local/projects/{project}/sync" - => "LocalProjectViewAnswer" Local,
    "local_repository_project" Put "/v0/local/repositories/{repository}/project" "RepositoryProjectSet" => "LocalProjectViewAnswer" Local,
    "local_repository_project_remove" Post "/v0/local/repositories/{repository}/project/remove" - => "LocalProjectViewAnswer" Local,
    "local_shortcut"     Put  "/v0/local/repositories/{repository}/shortcuts/{shortcut}" "ShortcutPut" => "ShortcutViewAnswer" Local,
    "local_shortcut_remove" Post "/v0/local/repositories/{repository}/shortcuts/{shortcut}/remove" - => "ShortcutViewAnswer" Local,
}

/// Routes only a person calls: the server refuses them `not_allowed` to an agent (a machine
/// token with the surface `agent`), a cloud key and a connector token, whatever their
/// `caller` says. `move` checks it in `rules::moves::move_check` (`by_person`).
pub const PERSON_ROUTES: &[&str] = &[
    "move",
    "session_link",
    "members",
    "me_feed",
    "invitation_create",
    "invitation_resend",
    "invitation_revoke",
];

/// Routes a person calls in the browser or the desktop app, never the command: the team's
/// people and its invitations. A machine token is refused `not_allowed` unless its surface is
/// `app` (`rules::people::may_manage_people_from`); each is also in [`PERSON_ROUTES`].
pub const BROWSER_AND_APP_ROUTES: &[&str] = &[
    "members",
    "invitation_create",
    "invitation_resend",
    "invitation_revoke",
];

/// Routes answered only as a server-sent event stream, to a request with
/// `Accept: text/event-stream` (any other request is `bad_input`): their `answer` is the data
/// of each event. The repository's `feed` is not one: it answers JSON too.
pub const STREAM_ROUTES: &[&str] = &["me_feed"];

/// Browser routes that answer without a session: the sign-in page, signing in by email, and
/// the invitation page before signing in. Every other browser route is 401 signed out.
/// `email_code_start` with `add_email` and `email_code_verify` of such a code need the session
/// they add the address to.
pub const SIGNED_OUT_ROUTES: &[&str] = &[
    "auth_methods",
    "email_code_start",
    "email_code_verify",
    "email_link",
    "email_register",
    "invitation_preview",
];

/// The routes of project files that a cloud key may call with its team's id (plan 07, 4.3):
/// the handler then checks `rules::project::agent_reach` for the key's repository.
pub const CLOUD_KEY_PROJECT_ROUTES: &[&str] = &[
    "project_changes",
    "project_files",
    "project_file",
    "project_file_versions",
    "project_file_write",
    "project_file_upload",
    "project_file_upload_read",
    "project_file_upload_commit",
    "project_file_upload_abandon",
    "project_file_link",
    "project_file_previews",
    "project_file_previews_commit",
];

/// The local socket routes of project files (plan 07, 4.6).
pub const LOCAL_PROJECT_ROUTES: &[&str] = &[
    "local_projects",
    "local_project_files",
    "local_project_file_versions",
    "local_project_file_restore",
    "local_project_files_delete",
    "local_project_file_resolve",
    "local_project_folder",
    "local_project_follow",
    "local_project_share",
    "local_project_sync",
    "local_repository_project",
    "local_repository_project_remove",
    "local_shortcut",
    "local_shortcut_remove",
];

/// The local socket routes of files over 1 MiB, kept in the bucket: getting and freeing a
/// file's bytes on this machine, saving a file from anywhere on the machine, the transfers going
/// now, and this machine's settings of project files. Listed apart from
/// [`LOCAL_PROJECT_ROUTES`] until the core serves them.
pub const LOCAL_BIG_FILE_ROUTES: &[&str] = &[
    "local_project_file_get",
    "local_project_file_free",
    "local_project_file_cancel",
    "local_project_file_put",
    "local_transfers",
    "local_files_settings",
    "local_files_settings_change",
];

/// The team routes of projects and project files (plan 07, 4.3). The local core doesn't serve
/// them for the team `local`: on one machine the folder is the interface.
pub const PROJECT_ROUTES: &[&str] = &[
    "projects",
    "project",
    "project_delete",
    "repository_project",
    "repository_project_set",
    "shortcut",
    "shortcut_remove",
    "cloud_key_scope",
    "project_changes",
    "plan_activity",
    "plan_launch",
    "plan_poll",
    "project_files",
    "project_file",
    "project_file_versions",
    "project_file_write",
    "project_file_delete",
    "project_file_restore",
    "project_file_resolve",
    "project_file_share",
    "project_file_purge",
    "project_file_purge_versions",
    "project_files_delete",
    "project_empty_deleted",
    "project_file_upload",
    "project_file_upload_read",
    "project_file_upload_commit",
    "project_file_upload_abandon",
    "project_file_link",
    "project_file_previews",
    "project_file_previews_commit",
];

/// The route of a name.
pub fn route(name: &str) -> Option<&'static Route> {
    ROUTES.iter().find(|r| r.name == name)
}

/// Fills a path's `{placeholders}` in order. Panics when the count is wrong: that is a bug.
pub fn fill(path: &str, values: &[&str]) -> String {
    let mut out = String::with_capacity(path.len() + 64);
    let mut rest = path;
    let mut values = values.iter();
    while let Some(start) = rest.find('{') {
        let end = rest[start..].find('}').expect("closing brace") + start;
        out.push_str(&rest[..start]);
        out.push_str(values.next().expect("a value for each placeholder"));
        rest = &rest[end + 1..];
    }
    out.push_str(rest);
    assert!(
        values.next().is_none(),
        "more values than placeholders in {path}"
    );
    out
}

/// A request matched to its route: the route, the values of its `{placeholders}` in order, and
/// the query string without its `?`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Matched<'a> {
    pub route: &'static Route,
    pub params: Vec<&'a str>,
    pub query: Option<&'a str>,
}

impl Matched<'_> {
    /// The value of a placeholder, by its name without braces.
    pub fn param(&self, name: &str) -> Option<&str> {
        self.route
            .path
            .split('/')
            .filter(|s| s.starts_with('{'))
            .position(|s| &s[1..s.len() - 1] == name)
            .and_then(|i| self.params.get(i).copied())
    }

    /// The value of a query parameter, as it is (no decoding: the API's values are ids and
    /// numbers).
    pub fn query_value(&self, name: &str) -> Option<&str> {
        self.query?.split('&').find_map(|pair| {
            let (k, v) = pair.split_once('=').unwrap_or((pair, ""));
            (k == name).then_some(v)
        })
    }
}

/// The route a method and a filled path (with an optional query string) belong to. The local
/// core's socket and test servers use this, so both match paths the same way. A placeholder
/// matches one non-empty segment.
pub fn find(method: Method, path_and_query: &str) -> Option<Matched<'_>> {
    let (path, query) = match path_and_query.split_once('?') {
        Some((p, q)) => (p, Some(q)),
        None => (path_and_query, None),
    };
    ROUTES.iter().filter(|r| r.method == method).find_map(|r| {
        let mut params = Vec::new();
        let mut want = r.path.split('/');
        let mut got = path.split('/');
        loop {
            match (want.next(), got.next()) {
                (None, None) => {
                    return Some(Matched {
                        route: r,
                        params,
                        query,
                    });
                }
                (Some(w), Some(g)) if w.starts_with('{') => {
                    if g.is_empty() {
                        return None;
                    }
                    params.push(g);
                }
                (Some(w), Some(g)) if w == g => {}
                _ => return None,
            }
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    #[test]
    fn find_matches_every_route_by_method_and_path() {
        for r in ROUTES {
            let values: Vec<String> = (0..r.path.matches('{').count())
                .map(|i| format!("v{i}"))
                .collect();
            let refs: Vec<&str> = values.iter().map(String::as_str).collect();
            let path = fill(r.path, &refs);
            let m = find(r.method, &path).unwrap_or_else(|| panic!("{}", r.name));
            assert_eq!(m.route.name, r.name);
            assert_eq!(m.params, refs);
        }
        let m = find(Method::Get, "/v0/teams/t/repositories/r/feed?after=8").unwrap();
        assert_eq!(m.route.name, "feed");
        assert_eq!(m.param("repository"), Some("r"));
        assert_eq!(m.query_value("after"), Some("8"));
        assert!(find(Method::Get, "/v0/teams/t/repositories//feed").is_none());
        assert!(find(Method::Post, "/v0/teams/t/repositories/r/feed").is_none());
    }

    #[test]
    fn names_and_method_paths_are_unique() {
        let mut names = BTreeSet::new();
        let mut paths = BTreeSet::new();
        for r in ROUTES {
            assert!(names.insert(r.name), "{} twice", r.name);
            assert!(
                paths.insert((r.method as u8, r.path)),
                "{:?} {} twice",
                r.method,
                r.path
            );
            assert!(r.path.starts_with("/v0/"), "{}", r.path);
            if r.path.contains("/repositories/") && r.caller != Caller::Local {
                assert!(r.path.starts_with(REPOSITORY), "{}", r.path);
            }
        }
    }

    #[test]
    fn the_project_route_lists_name_routes_that_exist() {
        for name in PROJECT_ROUTES
            .iter()
            .chain(LOCAL_PROJECT_ROUTES)
            .chain(LOCAL_BIG_FILE_ROUTES)
            .chain(CLOUD_KEY_PROJECT_ROUTES)
        {
            assert!(route(name).is_some(), "{name}");
        }
        for name in CLOUD_KEY_PROJECT_ROUTES {
            assert!(PROJECT_ROUTES.contains(name), "{name}");
        }
        for name in PERSON_ROUTES {
            assert!(route(name).is_some(), "{name}");
            assert!(!CLOUD_KEY_PROJECT_ROUTES.contains(name), "{name}");
        }
        for name in BROWSER_AND_APP_ROUTES {
            assert!(PERSON_ROUTES.contains(name), "{name}");
            assert_eq!(route(name).unwrap().caller, Caller::Both, "{name}");
        }
        for name in STREAM_ROUTES {
            let r = route(name).unwrap();
            assert_eq!((r.method, r.request), (Method::Get, None), "{name}");
            assert!(PERSON_ROUTES.contains(name), "{name}");
        }
        for name in SIGNED_OUT_ROUTES {
            assert_eq!(route(name).unwrap().caller, Caller::Browser, "{name}");
        }
        for name in LOCAL_PROJECT_ROUTES.iter().chain(LOCAL_BIG_FILE_ROUTES) {
            assert_eq!(route(name).unwrap().caller, Caller::Local, "{name}");
        }
        for name in LOCAL_BIG_FILE_ROUTES {
            assert!(!LOCAL_PROJECT_ROUTES.contains(name), "{name}");
        }
        // No project route uses the server's storage links path.
        for r in ROUTES {
            assert!(!r.path.starts_with("/v0/files"), "{}", r.name);
        }
    }

    #[test]
    fn fill_replaces_placeholders_in_order() {
        let claim = route("claim").unwrap();
        assert_eq!(
            fill(claim.path, &["local", "r1", "c1"]),
            "/v0/teams/local/repositories/r1/claims/c1"
        );
    }

    #[test]
    fn each_path_segment_is_one_parameter_or_plain_text() {
        // Axum, like most routers, can't match `{id}:action`: actions are their own segment.
        for r in ROUTES {
            for segment in r.path.split('/') {
                let braces = segment.matches('{').count();
                assert!(
                    braces == 0
                        || (segment.starts_with('{') && segment.ends_with('}') && braces == 1),
                    "{}: {segment}",
                    r.name
                );
            }
        }
    }
}
