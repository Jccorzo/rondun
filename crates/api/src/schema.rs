//! The contract as one JSON document: every closed list with its words and labels, every route,
//! every MCP tool, and the JSON Schema of every type they name. `cargo xtask gen` writes it to
//! `contract/schema.json`; the private repository generates the web app's TypeScript from it.

use crate::account::*;
use crate::connector::*;
use crate::delivery::*;
use crate::error::ErrorBody;
use crate::feed::{FeedAnswer, FeedEvent};
use crate::local::*;
use crate::mcp::*;
use crate::me_feed::{MeFeedEvent, MeFeedReady};
use crate::project::*;
use crate::project_media::*;
use crate::requests::*;
use crate::socket::{Hello, HelloAnswer, SocketMessage, SocketRequest};
use crate::views::*;
use crate::word::type_name;
use serde_json::{Value, json};

/// The whole contract, deterministic: the same code gives the same bytes.
pub fn document() -> Value {
    let mut generator = schemars::generate::SchemaSettings::draft2020_12().into_generator();
    macro_rules! roots {
        ($($t:ty),+ $(,)?) => { $( generator.subschema_for::<$t>(); )+ };
    }
    roots!(
        VersionView,
        JoinRequest,
        JoinAnswer,
        MoveRequest,
        MoveAnswer,
        TeamCopiesRequest,
        TeamCopiesAnswer,
        BatchRequest,
        BatchAnswer,
        Board,
        Briefing,
        ClaimRequest,
        SessionLinkPut,
        SessionLinkAnswer,
        ClaimAnswer,
        ReleaseRequest,
        PathsRequest,
        IntakeRequest,
        CheckpointBegin,
        CheckpointBeginAnswer,
        CheckpointCommit,
        ItemCheckpointAnswer,
        CheckpointsAnswer,
        CheckpointReadAnswer,
        TakeoverOffer,
        TakeoverAccept,
        TakeoverAcceptAnswer,
        TakeoverConfirm,
        MessagePut,
        AnswerRequest,
        DeliveriesRequest,
        DeliveriesAnswer,
        NotePut,
        NoteDecision,
        HandoffPut,
        SettingsSave,
        SignInStart,
        SignInAnswer,
        SignInStatusAnswer,
        SignInUse,
        MachineToken,
        InvitationCreate,
        InvitationAccept,
        MemberChange,
        MembersAnswer,
        MeAnswer,
        TeamCreate,
        CloudKeyCreate,
        CloudKeysAnswer,
        NotesAnswer,
        WaitingAnswer,
        ToolsAnswer,
        RepositoriesAnswer,
        ScanRepositoriesAnswer,
        LocalRepositoryAdd,
        LocalRepositoryJoin,
        LocalJoinAll,
        LocalJoinAllAnswer,
        LocalTeamCopyAnswer,
        LocalFileCreate,
        LocalFileMove,
        One<LocalRepository>,
        FenceHook,
        FenceConfirm,
        FenceMessagesPrinted,
        FenceReply,
        FenceView,
        LocalStops,
        LocalSyncAnswer,
        LocalLedger,
        TakeoverGrade,
        One<LoopView>,
        WeekCountsPut,
        One<LedgerWeek>,
        TeamReport,
        One<StopView>,
        MachineSettings,
        MachineSettingsChange,
        ContinueStart,
        ContinueStarted,
        LocalReviewStart,
        LocalReviewStarted,
        LocalSessionsSummary,
        LocalCardAside,
        LocalCardBack,
        LocalAsides,
        LinkDecision,
        One<LinkChoices>,
        One<SessionLinks>,
        LocalPlans,
        LocalPlanOrderChange,
        LocalPlanOrderAnswer,
        One<LocalSessionPlan>,
        One<LocalSessionWorkspace>,
        SignInLine,
        AccountAnswer,
        SetupPreviewRequest,
        SetupApply,
        One<SetupPreviewView>,
        One<ToolView>,
        FeedAnswer,
        FeedEvent,
        MeFeedEvent,
        MeFeedReady,
        ErrorBody,
        Hello,
        HelloAnswer,
        SocketRequest,
        SocketMessage,
        One<SessionView>,
        One<ItemView>,
        One<ClaimView>,
        One<CheckpointView>,
        One<TakeoverView>,
        One<MessageView>,
        One<NoteView>,
        One<HandoffView>,
        One<SettingsView>,
        One<MemberView>,
        One<MachineView>,
        One<InvitationView>,
        One<TeamView>,
        One<CloudKeyView>,
        GateChecksAnswer,
        GateOverride,
        InstallationsAnswer,
        One<GateCheckView>,
        One<InstallationView>,
        One<GateSetupView>,
        BoardInput,
        ClaimInput,
        ReleaseInput,
        MessageInput,
        AnswerInput,
        LookupInput,
        LookupAnswer,
        ConfirmInput,
        HandoffInput,
        SuggestNoteInput,
        ProjectPut,
        ProjectDelete,
        RepositoryProjectSet,
        ShortcutPut,
        ProjectFileWrite,
        ProjectFileDelete,
        ProjectFileRestore,
        ProjectFileResolve,
        ProjectFileShare,
        ProjectFilesDelete,
        ProjectFilePurge,
        ProjectFilePurgeVersions,
        ProjectEmptyDeleted,
        One<ProjectFilesDeleted>,
        One<ProjectFilePurged>,
        One<ProjectEmptied>,
        One<Projects>,
        One<ProjectView>,
        One<RepositoryProject>,
        One<ShortcutView>,
        One<CloudKeyScope>,
        One<ProjectChanges>,
        PlanLaunchPut,
        PlanLaunchPoll,
        One<PlanInbox>,
        One<PlanActivity>,
        One<PlanLaunch>,
        One<ProjectFiles>,
        One<ProjectFileContent>,
        One<ProjectFileVersions>,
        One<ProjectFileWritten>,
        One<ProjectFileView>,
        One<LocalProjects>,
        One<LocalProjectFiles>,
        One<LocalFileVersions>,
        One<LocalFileContent>,
        One<LocalFileView>,
        One<LocalProjectView>,
        LocalFileRestore,
        LocalFilesDelete,
        One<LocalFilesDeleted>,
        LocalFileResolve,
        FolderDecision,
        FollowSet,
        ProjectShare,
        FilesEvent,
        FilesListInput,
        FilesList,
        FileReadInput,
        FileRead,
        FileWriteInput,
        FileWritten,
        FileHistoryInput,
        FileHistory,
        FilesSearchInput,
        FilesSearch,
        ProjectFileUploadBegin,
        ProjectFileUploadCommit,
        One<ProjectFileUpload>,
        One<ProjectFileLink>,
        ProjectFilePreviewsBegin,
        ProjectFilePreviewsCommit,
        One<ProjectFilePreviews>,
        One<ProjectFileVersionView>,
        LocalFilePut,
        One<LocalTransfers>,
        One<LocalFilesSettings>,
        LocalFilesSettingsChange,
        FileLookInput,
        FileLook,
        FileGetInput,
        FileGot,
        RemoteFileLookInput,
        RemoteFileLook,
        RemoteFileLinkInput,
        ConnectorGrantsAnswer,
        One<ConnectorGrantView>,
        PlacesInput,
        RemoteBoardInput,
        RemoteMessageInput,
        RemoteAnswerInput,
        ProjectsInput,
        RemoteFilesListInput,
        RemoteFileReadInput,
        RemoteFileRead,
        RemoteFileWriteInput,
        One<RemoteFileWritten>,
        RemoteFileHistoryInput,
        PairInput,
        PairAnswer,
        CloudEventsRequest,
        CloudEventsAnswer,
        RemoteProjectAttachInput,
        AuthMethods,
        EmailCodeStart,
        EmailCodeStarted,
        EmailCodeVerify,
        EmailLinkVerify,
        EmailRegister,
        EmailVerified,
        One<AccountMethods>,
        AccountEmailRemove,
        AccountGithubRemove,
        One<SignInApproval>,
        SignInDecide,
        InvitationResend,
        InvitationPreviewRequest,
        One<InvitationPreview>,
    );
    let definitions = generator.take_definitions(true);
    let mut lists = rules::every_list();
    lists.push(rules::ListInfo {
        list: <crate::feed::FeedKind as rules::ClosedList>::LIST,
        words: <crate::feed::FeedKind as rules::ClosedList>::ALL
            .iter()
            .map(|w| (rules::ClosedList::as_str(*w), rules::ClosedList::label(*w)))
            .collect(),
    });
    let lists: Vec<Value> = lists
        .iter()
        .map(|l| {
            json!({
                "list": l.list,
                "type": type_name(l.list),
                "words": l.words.iter().map(|(w, label)| json!({"word": w, "label": label})).collect::<Vec<_>>(),
            })
        })
        .collect();
    json!({
        "contract": "rondun",
        "version": crate::THIS_VERSION,
        "lists": lists,
        "screen_lists": rules::words::screen_words().iter().map(|l| l.list).collect::<Vec<_>>(),
        "templates": rules::words::templates().iter().map(|t| json!({"name": t.name, "text": t.text, "doc": t.doc})).collect::<Vec<_>>(),
        "calendar_words": rules::words::calendar_words().iter().map(|(name, words)| (name.to_string(), json!(words))).collect::<serde_json::Map<_, _>>(),
        "routes": crate::routes::ROUTES,
        "tools": TOOLS,
        "remote_tools": REMOTE_TOOLS,
        "definitions": definitions,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_named_type_is_defined() {
        let doc = document();
        let defs = doc["definitions"].as_object().expect("definitions");
        for r in crate::routes::ROUTES {
            assert!(
                defs.contains_key(r.answer),
                "route {}: no {}",
                r.name,
                r.answer
            );
            if let Some(req) = r.request {
                assert!(defs.contains_key(req), "route {}: no {}", r.name, req);
            }
        }
        for t in TOOLS.iter().chain(REMOTE_TOOLS) {
            assert!(
                defs.contains_key(t.input),
                "tool {}: no {}",
                t.name,
                t.input
            );
            assert!(
                defs.contains_key(t.answer),
                "tool {}: no {}",
                t.name,
                t.answer
            );
        }
    }

    #[test]
    fn the_document_is_deterministic() {
        assert_eq!(document(), document());
    }
}
