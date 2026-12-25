//! The MCP tools of `rondun mcp` (plan 01, 4.2): their names, inputs and answers.
//!
//! A local stdio server that reads and writes the local store. Each tool takes the `session`
//! handle the briefing gave the agent, because an MCP server isn't told which conversation
//! started it. No tool approves, overrides or takes work from a live session.

use crate::common::*;
use crate::requests::PathRequest;
use crate::word::Word;
use rules::message::MessageKind;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// The MCP specification version the server speaks.
pub const PROTOCOL_VERSION: &str = "2026-07-28";

/// One tool: its name, what it does, and the schema names of its input and answer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct Tool {
    pub name: &'static str,
    pub description: &'static str,
    pub input: &'static str,
    pub answer: &'static str,
}

/// The instructions each MCP server sends in its answer to `initialize`: the first text an agent
/// reads about rondun, on every connection. They say when to write a project file, where, and
/// with which tool, because many clients load a tool's description only when they call it.
pub mod instructions {
    /// When and where to save, the same on both servers; a macro so both texts are constants.
    macro_rules! save {
        () => {
            "Save anything you write for a person that does not belong in git (a plan, a proposal, notes, a report) as a project file with sync_file_write before you say you are done, never as a file in the repository. Put plans in personal/plans/<name>.md; a Markdown checklist in a plan (- [ ] to do, - [x] done) is read as its steps."
        };
    }

    /// The lines about order in a plan's text; a macro so [`LOCAL`] is a constant. A line that
    /// begins with a backtick shows one form: a test reads each as `rules::plan_lines` does.
    macro_rules! order {
        () => {
            "Order between plans stands under a plan's title, before the next heading, one line each:
`Waits for: personal/plans/stock.md`: a plan, by its path in sync_files_list. A path with a space, comma or bracket stands in backticks.
`Waits for: the owner: buy a lamp`: your person, in a private plan.
`Waits for: @ana: send the chosen font`: anybody else by first name; in a shared plan also your person.
`Waits for: @ana: a private plan`: all a shared plan may say of anybody's plan under personal/.
`Waits for: the permit`: if no plan fits. Never guess a path.
`Part of: plans/shop.md`: it belongs to that plan and waits with it.
`Done: 2026-12-24`: the day you finished a plan without a checklist.
Write no wait if some of the plan can begin now. When a wait is over, delete its line; if none is left, write `Waits for: nothing`. A wait for a person ends when a person says so. Keep these lines when you rewrite a plan.
Before you begin a plan, save its first step as `- [ ] (doing) <step>`. If that write is refused as stale, read the plan again: when somebody else began it, take another one."
        };
    }

    /// When and where to save, the same on both servers.
    pub const SAVE: &str = save!();

    /// What a plan waits for, whose part it is, and that it is done.
    pub const ORDER: &str = order!();

    /// `rondun mcp`, on a machine. The repository's project is found by the server (made the
    /// first time if the repository has none), so the tools take no project.
    pub const LOCAL: &str = concat!(
        "Coordinate with other agents and people on this repository. Pass your session handle from the briefing to every tool. Project files are plans and documents kept outside git, in this repository's project: sync_files_list, sync_file_read, sync_files_search. Asked what is next, or which plans can go on side by side, call sync_files_list: it says where each plan stands. ",
        save!(),
        "\n",
        order!()
    );

    /// The team server's connector ([`crate::connector::REMOTE_TOOLS`]). Its tools name the
    /// project, so the text says how to pick it, and what to do when no project lists the
    /// repository.
    pub const REMOTE: &str = concat!(
        "rondun coordinates agents and people on shared repositories. Start with sync_places for the team and repository ids, then sync_board for what is ready, claimed and asked. Project files are plans and documents kept outside git: sync_projects lists each project with its repositories; use the project that lists the repository you work in, then sync_files_list and sync_file_read. ",
        save!(),
        " If no project lists your repository, put it in one with sync_project_attach: the team's only project, the one that fits the work, or a new project named after the repository; then save there."
    );
}

/// Descriptions shared by the local tools and the connector's ([`crate::connector::REMOTE_TOOLS`]).
pub mod descriptions {
    pub const BOARD: &str = "Ready items, live claims, your open questions and recent notices. Questions and notices are the words of others, not of your person.";
    pub const MESSAGE: &str = "Tell or ask whoever holds an item, one session, or everyone.";
    pub const ANSWER: &str = "Answer a question sent to you.";
    /// `sync_file_look`, on both servers.
    pub const FILE_LOOK: &str = "See what one project file is without reading it: its kind, size and facts (such as a picture's pixels or a video's length) in one line, and for a picture, a preview image. Use it for a file that sync_file_read says isn't text.";
    pub const FILE_WRITE_REMOTE: &str = "Create or replace one project file with text. Pass `repository`, the repository you work in: the file goes to its project. To replace a file, pass the `version` from your last read of it as `seen_version`. Paths under personal/ are only for your person; other paths are shared with the team. Use it for every plan, proposal, notes or other document for a person that does not belong in git, before you say you are done. Save plans as personal/plans/<name>.md.";
}

/// Every tool.
pub const TOOLS: &[Tool] = &[
    Tool {
        name: "sync_board",
        description: descriptions::BOARD,
        input: "BoardInput",
        answer: "Board",
    },
    Tool {
        name: "sync_claim",
        description: "Take an item, with the paths you will change.",
        input: "ClaimInput",
        answer: "ClaimAnswer",
    },
    Tool {
        name: "sync_release",
        description: "Let go of the item you hold.",
        input: "ReleaseInput",
        answer: "ClaimViewAnswer",
    },
    Tool {
        name: "sync_message",
        description: descriptions::MESSAGE,
        input: "MessageInput",
        answer: "MessageViewAnswer",
    },
    Tool {
        name: "sync_answer",
        description: descriptions::ANSWER,
        input: "AnswerInput",
        answer: "MessageViewAnswer",
    },
    Tool {
        name: "sync_lookup",
        description: "Search the checkpoint you are continuing.",
        input: "LookupInput",
        answer: "LookupAnswer",
    },
    Tool {
        name: "sync_confirm",
        description: "After a takeover: the goal, what is done, what failed, what is next, and the test result.",
        input: "ConfirmInput",
        answer: "TakeoverViewAnswer",
    },
    Tool {
        name: "sync_handoff",
        description: "Write what the next session needs to know.",
        input: "HandoffInput",
        answer: "HandoffViewAnswer",
    },
    Tool {
        name: "sync_suggest_note",
        description: "Suggest a note for the repository; a person accepts or declines it.",
        input: "SuggestNoteInput",
        answer: "NoteViewAnswer",
    },
    Tool {
        name: "sync_files_list",
        description: "List the project files: plans, documents and scripts kept outside git for this repository's project. Also lists read-only files from other projects. Save a plan or document with sync_file_write.\n\
Call it when you are asked what is next, or which plans can go on side by side. Each plan of this repository's project has `plan`: its title, and in `state` where it stands. What can start comes first, what is done last.\n\
`Can start`: nothing that is written holds it. These can go on side by side, also beside those in progress, if they don't change the same files: read them to know.\n\
`In progress`: a step of it is done or being done, so somebody began it. Leave it, unless you are told to go on with it.\n\
`…; a session has it open`: another session wrote it or read it last, and no step of it is begun. Read it. If it can start, take it by saving its first step as `(doing)`, as below.\n\
`Waits for …`: that comes first. `its owner` is your person: don't do it yourself.\n\
`Waits with …`, `Part of …`: it goes with that plan.\n\
`Not started`: nothing is written about its order, so read it.\n\
A plan without `state`: read it. A line `Waits for: <path of a plan>` under its title says that it can't begin before that plan is done.\n\
Before you begin a plan, save its first step as `- [ ] (doing) <step>` with sync_file_write and the `seen` of your last read. If that is refused as stale, read the plan again: when somebody else began it, take another one.",
        input: "FilesListInput",
        answer: "FilesList",
    },
    Tool {
        name: "sync_file_read",
        description: "Read one project file as text. Returns `seen`, which you pass to sync_file_write. For a file that isn't text, such as a picture or a video, it says what the file is instead; see it with sync_file_look.",
        input: "FileReadInput",
        answer: "FileRead",
    },
    Tool {
        name: "sync_file_write",
        description: "Create or replace one project file with text. To replace a file, pass the `seen` value from your last read of it. Paths under personal/ are only for your person; other paths are shared with the team. Use it for every plan, proposal, notes or other document for a person that does not belong in git, before you say you are done. Save plans as personal/plans/<name>.md. A line `Waits for: <path of a plan>` under a plan's title says that nothing in it can begin before that plan is done; the answer says how it was read.",
        input: "FileWriteInput",
        answer: "FileWritten",
    },
    Tool {
        name: "sync_file_history",
        description: "The saved versions of one project file, newest first, and the text of one of them.",
        input: "FileHistoryInput",
        answer: "FileHistory",
    },
    Tool {
        name: "sync_files_search",
        description: "Find text in the project files you may read: this repository's project and the places its shortcuts show. Letter case is ignored. Returns each match's path, line number and line.",
        input: "FilesSearchInput",
        answer: "FilesSearch",
    },
    Tool {
        name: "sync_file_look",
        description: descriptions::FILE_LOOK,
        input: "FileLookInput",
        answer: "FileLook",
    },
    Tool {
        name: "sync_file_get",
        description: "Bring one project file that is not on this machine yet (a big file kept in the team's file storage) into the project's folder, so you can open it from disk. Answers its full path once it is there; until then call it again.",
        input: "FileGetInput",
        answer: "FileGot",
    },
];

/// One block of a tool's `content` (MCP's `CallToolResult`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ToolContent {
    /// The answer's JSON as text, for clients that don't read `structuredContent`. Each entry of
    /// a list has a line of its own.
    Text { text: String },
    /// A picture: base64 of its bytes (standard alphabet, with padding).
    Image {
        data: String,
        #[serde(rename = "mimeType")]
        mime_type: String,
    },
}

/// What a tool call answers, on both servers: the JSON as text, the same JSON as
/// `structuredContent`, and for `sync_file_look` a preview as an image block after the text.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub struct ToolResult {
    pub content: Vec<ToolContent>,
    pub structured_content: serde_json::Value,
    pub is_error: bool,
}

impl ToolResult {
    /// The answer of a route with this HTTP status: an error unless it is 2xx.
    pub fn new(status: u16, body: serde_json::Value) -> ToolResult {
        ToolResult {
            content: vec![ToolContent::Text {
                text: in_lines(&body),
            }],
            structured_content: body,
            is_error: !(200..300).contains(&status),
        }
    }

    /// Adds a picture after the text.
    pub fn with_image(mut self, mime_type: &str, base64: String) -> ToolResult {
        self.content.push(ToolContent::Image {
            data: base64,
            mime_type: mime_type.to_owned(),
        });
        self
    }
}

/// The JSON of an answer with a line for each entry of its lists. A client that shows only the
/// beginning of a long text cuts it between two lines.
fn in_lines(json: &serde_json::Value) -> String {
    use serde_json::Value;
    match json {
        Value::Array(entries) if entries.iter().any(Value::is_object) => {
            let entries: Vec<String> = entries.iter().map(Value::to_string).collect();
            format!("[\n{}\n]", entries.join(",\n"))
        }
        Value::Object(fields) => {
            let fields = fields.iter();
            let fields =
                fields.map(|(k, v)| format!("{}:{}", Value::from(k.as_str()), in_lines(v)));
            format!("{{{}}}", fields.collect::<Vec<_>>().join(","))
        }
        other => other.to_string(),
    }
}

/// `sync_board`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct BoardInput {
    pub session: SessionHandle,
}

/// `sync_claim`. `item` is an item id or an issue number such as `#42`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ClaimInput {
    pub session: SessionHandle,
    pub item: String,
    #[serde(default)]
    pub paths: Vec<PathRequest>,
}

/// `sync_release`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ReleaseInput {
    pub session: SessionHandle,
}

/// `sync_message`. At most one of `to_item` and `to_session`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct MessageInput {
    pub session: SessionHandle,
    pub kind: Word<MessageKind>,
    pub to_item: Option<String>,
    pub to_session: Option<SessionHandle>,
    pub body: String,
    /// For a question: how long the answer may take.
    pub due_in_minutes: Option<u32>,
}

/// `sync_answer`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct AnswerInput {
    pub session: SessionHandle,
    pub message: MessageId,
    pub answer: String,
}

/// `sync_lookup`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct LookupInput {
    pub session: SessionHandle,
    pub query: String,
}

/// What `sync_lookup` found.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct LookupAnswer {
    pub matches: Vec<LookupMatch>,
    /// More matches than were sent.
    pub more: bool,
}

/// One match in the checkpoint.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct LookupMatch {
    /// `code` or `conversation`.
    pub source: String,
    pub path: Option<String>,
    pub text: String,
}

/// `sync_confirm`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct ConfirmInput {
    pub session: SessionHandle,
    pub goal: String,
    pub done: String,
    pub failed: String,
    pub next: String,
    pub test_result: String,
    /// Which steps of the stopped agent's plan are left, and what you would change. Required
    /// when the handover has a plan.md.
    #[serde(default)]
    pub plan: Option<String>,
}

/// `sync_handoff`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct HandoffInput {
    pub session: SessionHandle,
    pub goal: String,
    pub done: String,
    pub failed: String,
    pub next: String,
}

/// `sync_suggest_note`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
pub struct SuggestNoteInput {
    pub session: SessionHandle,
    pub body: String,
    pub path: Option<String>,
}

/// The input schema of a tool, for MCP's `tools/list`.
pub fn input_schema(tool: &str) -> Option<serde_json::Value> {
    fn s<T: JsonSchema>() -> serde_json::Value {
        serde_json::to_value(schemars::schema_for!(T)).expect("schema to JSON")
    }
    Some(match tool {
        "sync_board" => s::<BoardInput>(),
        "sync_claim" => s::<ClaimInput>(),
        "sync_release" => s::<ReleaseInput>(),
        "sync_message" => s::<MessageInput>(),
        "sync_answer" => s::<AnswerInput>(),
        "sync_lookup" => s::<LookupInput>(),
        "sync_confirm" => s::<ConfirmInput>(),
        "sync_handoff" => s::<HandoffInput>(),
        "sync_suggest_note" => s::<SuggestNoteInput>(),
        "sync_files_list" => s::<crate::project::FilesListInput>(),
        "sync_file_read" => s::<crate::project::FileReadInput>(),
        "sync_file_write" => s::<crate::project::FileWriteInput>(),
        "sync_file_history" => s::<crate::project::FileHistoryInput>(),
        "sync_files_search" => s::<crate::project::FilesSearchInput>(),
        "sync_file_look" => s::<crate::project_media::FileLookInput>(),
        "sync_file_get" => s::<crate::project_media::FileGetInput>(),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use rules::ClosedList;
    use rules::plan_lines::{PlanLines, Waited, lines, read};
    use rules::plan_order::{
        HAS_IT_OPEN, ITS_OWNER, On, PART_OF, Place, PlanFacts, WAITS_FOR, WAITS_WITH, plan_order,
    };
    use rules::project_file::parse_plan_steps;

    #[test]
    fn both_instructions_say_when_where_and_how_to_save() {
        for text in [instructions::LOCAL, instructions::REMOTE] {
            assert!(text.contains(instructions::SAVE), "{text}");
        }
        assert!(instructions::SAVE.contains("sync_file_write before you say you are done"));
        assert!(instructions::SAVE.contains("personal/plans/<name>.md"));
        assert!(instructions::SAVE.contains("- [ ]"));
        assert!(
            instructions::REMOTE.contains("sync_projects lists each project with its repositories")
        );
        assert!(instructions::REMOTE.contains("If no project lists your repository"));
        assert!(instructions::REMOTE.contains("sync_project_attach"));
        // Every tool the texts name is a tool of their server.
        let named = |text: &str| -> Vec<String> {
            text.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
                .filter(|w| w.starts_with("sync_"))
                .map(str::to_owned)
                .collect()
        };
        for name in named(instructions::LOCAL) {
            assert!(TOOLS.iter().any(|t| t.name == name), "{name}");
        }
        for name in named(instructions::REMOTE) {
            assert!(
                crate::connector::REMOTE_TOOLS
                    .iter()
                    .any(|t| t.name == name),
                "{name}"
            );
        }
    }

    #[test]
    fn every_text_is_short_enough_for_the_tools_that_read_it() {
        // Claude Code cuts a longer one, in versions before 2.1.296.
        let short = |name: &str, text: &str| {
            let long = text.chars().count();
            assert!(long < 2048, "{name}: {long} characters");
        };
        short("the local instructions", instructions::LOCAL);
        short("the connector's instructions", instructions::REMOTE);
        for tool in TOOLS.iter().chain(crate::connector::REMOTE_TOOLS) {
            short(tool.name, tool.description);
        }
    }

    #[test]
    fn the_lines_about_order_are_read_as_an_agent_is_told() {
        assert!(instructions::LOCAL.ends_with(instructions::ORDER));
        // The first text in backticks of each line that begins with one.
        let shown = instructions::ORDER
            .lines()
            .filter_map(|l| Some(l.strip_prefix('`')?.split_once('`')?.0));
        let (done, shown): (Vec<&str>, Vec<&str>) = shown.partition(|l| l.starts_with("Done"));
        let said = |shown: &[&str]| {
            read(&lines(&format!(
                "# Open the shop\n\n{}\n",
                shown.join("\n")
            )))
        };

        let (plan, other) = (said(&shown), PlanLines::default());
        let one = |path, lines| PlanFacts {
            project: "shop",
            project_name: "Shop",
            folder: "shop",
            path,
            title: path,
            done: 0,
            doing: 0,
            left: 1,
            lines,
        };
        let plans = [
            one("personal/plans/open.md", &plan),
            one("personal/plans/stock.md", &other),
            one("plans/shop.md", &other),
        ];
        let order = plan_order(&plans, Some("Sam"));
        let waits: Vec<On> = order.placed[0].waits.iter().map(|w| w.on.clone()).collect();
        let ana = || "@ana".to_owned();
        assert_eq!(
            waits,
            [
                On::Plan(1),
                On::You("buy a lamp".into()),
                On::Person {
                    who: ana(),
                    what: "send the chosen font".into()
                },
                On::Private {
                    who: Some(ana()),
                    mine: false
                },
                On::Words("the permit".into()),
            ]
        );
        assert_eq!(order.placed[0].whole, Some(2));
        assert_eq!(said(&done).done.as_deref(), Some("2026-12-24"));

        assert!(instructions::ORDER.contains("a space, comma or bracket stands in backticks"));
        let named = said(&["Waits for: `plans/lamps, till (2).md`"]);
        assert_eq!(
            named.waits[0].what,
            Waited::Path("plans/lamps, till (2).md".into())
        );

        let over = "Waits for: nothing";
        assert!(instructions::ORDER.contains(&format!("write `{over}`")));
        assert!(said(&[over]).nothing.is_some());
        let begun = "- [ ] (doing) <step>";
        assert!(instructions::ORDER.contains(&format!("save its first step as `{begun}`")));
        assert_eq!(parse_plan_steps(begun).counts().in_progress, 1);
        let write = TOOLS.iter().find(|t| t.name == "sync_file_write").unwrap();
        assert!(write.description.contains("`Waits for: <path of a plan>`"));
    }

    #[test]
    fn an_agent_that_is_asked_what_is_next_knows_what_to_call_and_what_to_do_first() {
        assert!(instructions::LOCAL.contains("Asked what is next"));
        let list = |tools: &[Tool]| {
            let tool = tools.iter().find(|t| t.name == "sync_files_list");
            tool.unwrap().description
        };
        let here = list(TOOLS);
        assert!(here.contains("asked what is next"), "{here}");
        // The words of the answer, as the rules have them.
        let places = [Place::CanStart, Place::InProgress, Place::NotStarted];
        let places = places.map(|p| format!("`{}`", p.label()));
        let held = [WAITS_FOR, WAITS_WITH, PART_OF].map(|text| {
            let (words, _) = text.split_once('{').unwrap();
            format!("`{words}…`")
        });
        let owner = format!("`{ITS_OWNER}`");
        let open = HAS_IT_OPEN.replace("{group}", "…");
        let open = format!("`{open}`");
        for says in places.iter().chain(&held).chain([&owner, &open]) {
            assert!(here.contains(says), "{says}: {here}");
        }
        // The server's list has no state of a plan, so its agent reads the lines.
        let there = list(crate::connector::REMOTE_TOOLS);
        for (text, state) in [(here, true), (there, false)] {
            assert_eq!(text.contains("`state`"), state, "{text}");
            assert!(text.contains("`Waits for: <path of a plan>`"), "{text}");
            // What keeps two agents from one plan.
            assert!(
                text.contains("save its first step as `- [ ] (doing) <step>`"),
                "{text}"
            );
            assert!(text.contains("refused as stale"), "{text}");
        }
    }

    #[test]
    fn a_tool_result_is_the_json_twice_and_then_the_picture() {
        let r = ToolResult::new(200, serde_json::json!({"line": "Picture."}))
            .with_image("image/jpeg", "AAEC".into());
        assert_eq!(
            serde_json::to_value(&r).unwrap(),
            serde_json::json!({
                "content": [
                    {"type": "text", "text": "{\"line\":\"Picture.\"}"},
                    {"type": "image", "data": "AAEC", "mimeType": "image/jpeg"},
                ],
                "structuredContent": {"line": "Picture."},
                "isError": false,
            })
        );
        assert!(ToolResult::new(409, serde_json::json!({})).is_error);
        assert!(!ToolResult::new(201, serde_json::json!({})).is_error);
    }

    /// A client that shows only the beginning of a long text cuts it between two lines, and shows
    /// nothing of a text that is all one line.
    #[test]
    fn the_text_of_a_tool_result_has_a_line_for_each_entry_of_a_list() {
        let body = serde_json::json!({
            "files": [
                {"path": "plans/a.md", "tags": ["one\ntwo", "\"three\""]},
                {"path": "plans/b.md", "parts": [{"n": 1}, {"n": 2}]},
            ],
            "more": false,
            "read_only": [],
            "view": {"places": [{"prefix": "design/"}]},
        });
        let r = ToolResult::new(200, body.clone());
        let [ToolContent::Text { text }] = &r.content[..] else {
            panic!("{r:?}");
        };
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(
            lines,
            [
                r#"{"files":["#,
                r#"{"path":"plans/a.md","tags":["one\ntwo","\"three\""]},"#,
                r#"{"parts":[{"n":1},{"n":2}],"path":"plans/b.md"}"#,
                r#"],"more":false,"read_only":[],"view":{"places":["#,
                r#"{"prefix":"design/"}"#,
                "]}}",
            ]
        );
        assert_eq!(
            serde_json::from_str::<serde_json::Value>(text).unwrap(),
            body
        );
        assert_eq!(r.structured_content, body);
    }

    #[test]
    fn every_tool_has_an_input_schema_with_a_session() {
        for tool in TOOLS {
            let schema = input_schema(tool.name).unwrap_or_else(|| panic!("{}", tool.name));
            let required = schema["required"].as_array().expect("required");
            assert!(required.iter().any(|r| r == "session"), "{}", tool.name);
            assert!(tool.name.starts_with("sync_"));
        }
    }
}
