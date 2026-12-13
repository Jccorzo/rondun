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
    "takeover_offer"     Put  "/v0/teams/{team}/repositories/{repository}/takeovers/{takeover}" "TakeoverOffer" => "TakeoverViewAnswer" Both,
    "takeover_accept"    Post "/v0/teams/{team}/repositories/{repository}/takeovers/{takeover}/accept" "TakeoverAccept" => "TakeoverAcceptAnswer" Machine,
    "takeover_confirm"   Post "/v0/teams/{team}/repositories/{repository}/takeovers/{takeover}/confirm" "TakeoverConfirm" => "TakeoverViewAnswer" Machine,
    "takeover_read"      Get  "/v0/teams/{team}/repositories/{repository}/takeovers/{takeover}" - => "TakeoverViewAnswer" Both,
    "takeover_cancel"    Post "/v0/teams/{team}/repositories/{repository}/takeovers/{takeover}/cancel" - => "TakeoverViewAnswer" Both,
    "message"            Put  "/v0/teams/{team}/repositories/{repository}/messages/{message}" "MessagePut" => "MessageViewAnswer" Both,
    "message_answer"     Post "/v0/teams/{team}/repositories/{repository}/messages/{message}/answer" "AnswerRequest" => "MessageViewAnswer" Both,
    "message_withdraw"   Post "/v0/teams/{team}/repositories/{repository}/messages/{message}/withdraw" - => "MessageViewAnswer" Both,
    "note"               Put  "/v0/teams/{team}/repositories/{repository}/notes/{note}" "NotePut" => "NoteViewAnswer" Machine,
    "note_accept"        Post "/v0/teams/{team}/repositories/{repository}/notes/{note}/accept" "NoteDecision" => "NoteViewAnswer" Browser,
    "note_reject"        Post "/v0/teams/{team}/repositories/{repository}/notes/{note}/reject" "NoteDecision" => "NoteViewAnswer" Browser,
    "note_retire"        Post "/v0/teams/{team}/repositories/{repository}/notes/{note}/retire" - => "NoteViewAnswer" Browser,
    "handoff"            Put  "/v0/teams/{team}/repositories/{repository}/handoffs/{handoff}" "HandoffPut" => "HandoffViewAnswer" Machine,
    "feed"               Get  "/v0/teams/{team}/repositories/{repository}/feed" - => "FeedAnswer" Both,
    "settings"           Get  "/v0/teams/{team}/repositories/{repository}/settings" - => "SettingsViewAnswer" Both,
    "settings_save"      Put  "/v0/teams/{team}/repositories/{repository}/settings" "SettingsSave" => "SettingsViewAnswer" Browser,
    "sign_in_start"      Post "/v0/sign-ins" "SignInStart" => "SignInAnswer" Machine,
    "sign_in_status"     Get  "/v0/sign-ins/{code}" - => "SignInStatusAnswer" Machine,
    "sign_in_use"        Post "/v0/sign-ins/{code}/use" "SignInUse" => "MachineToken" Machine,
    "members"            Get  "/v0/teams/{team}/members" - => "MembersAnswer" Browser,
    "member_change"      Put  "/v0/teams/{team}/members/{user}" "MemberChange" => "MemberViewAnswer" Browser,
    "member_remove"      Post "/v0/teams/{team}/members/{user}/remove" - => "MemberViewAnswer" Browser,
    "machine_remove"     Post "/v0/teams/{team}/machines/{machine}/remove" - => "MachineViewAnswer" Browser,
    "invitation_create"  Post "/v0/teams/{team}/invitations" "InvitationCreate" => "InvitationViewAnswer" Browser,
    "invitation_accept"  Post "/v0/invitations/{invitation}/accept" "InvitationAccept" => "MemberViewAnswer" Browser,
    "invitation_revoke"  Post "/v0/invitations/{invitation}/revoke" - => "InvitationViewAnswer" Browser,
    "local_tools"        Get  "/v0/local/tools" - => "ToolsAnswer" Local,
    "local_repositories" Get  "/v0/local/repositories" - => "RepositoriesAnswer" Local,
    "local_tool_preview" Post "/v0/local/tools/{tool}/preview" "SetupPreviewRequest" => "SetupPreviewViewAnswer" Local,
    "local_tool_apply"   Post "/v0/local/tools/{tool}/apply" "SetupApply" => "ToolViewAnswer" Local,
}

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

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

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
            if r.path.contains("/repositories/") {
                assert!(r.path.starts_with(REPOSITORY), "{}", r.path);
            }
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
