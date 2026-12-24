//! The rows of Now and History, built from the boards the core sent (desktop/experience.md,
//! sections 3 and 10). Every word and count comes from the answers; this only groups and orders.

use std::collections::BTreeMap;

use api::local::{SessionLink, SessionLinks};
use api::requests::Board;
use api::views::{ItemView, SessionView};
use api::{ItemId, RepositoryId, SessionId};
use hot_ui::HotValue;
use rules::ClosedList;
use rules::Millis;
use rules::attention::{SessionGroup, session_group, word_label};
use rules::session_link::continued_in;
use rules::words::SessionWord;

use crate::clock::{Offset, hh_mm, length};
use crate::style::{StateFacts, StateStyle, state_style};

/// The groups of Now, in the order they show: `rules::attention::SessionGroup`'s, then the
/// two the screen doesn't show as groups.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, HotValue)]
pub enum Group {
    /// Stopped (rate limit, billing, error), or went quiet while holding work, and the person
    /// may answer it.
    NeedsYou,
    /// The agent finished its turn and waits for the next message.
    YourTurn,
    Working,
    /// A teammate's session that waits for its own person, or that stopped and the person may
    /// not take over.
    TheirTurn,
    /// Went quiet with no active item or claim (e.g. an older chat you finished or closed).
    Quiet,
    /// A word this version doesn't know.
    Other,
    /// Ended or continued elsewhere: History, not Now.
    Ended,
}

impl Group {
    pub fn title(self) -> &'static str {
        match self.screen() {
            Some(g) => g.label(),
            None if self == Group::Other => "Other",
            None => "Ended",
        }
    }

    /// The group as `rules` names it; `None` for Other and Ended.
    pub fn screen(self) -> Option<SessionGroup> {
        match self {
            Group::NeedsYou => Some(SessionGroup::NeedsYou),
            Group::YourTurn => Some(SessionGroup::YourTurn),
            Group::Working => Some(SessionGroup::Working),
            Group::TheirTurn => Some(SessionGroup::TheirTurn),
            Group::Quiet => Some(SessionGroup::Quiet),
            Group::Other | Group::Ended => None,
        }
    }

    fn of(
        word: Option<SessionWord>,
        has_work: bool,
        mine: bool,
        may_take_over: bool,
        continued: bool,
    ) -> Group {
        let Some(word) = word else {
            return Group::Other;
        };
        match session_group(word, has_work, mine, may_take_over, continued) {
            Some(SessionGroup::NeedsYou) => Group::NeedsYou,
            Some(SessionGroup::YourTurn) => Group::YourTurn,
            Some(SessionGroup::Working) => Group::Working,
            Some(SessionGroup::TheirTurn) => Group::TheirTurn,
            Some(SessionGroup::Quiet) => Group::Quiet,
            None => Group::Ended,
        }
    }
}

/// The pill filters above the Sessions list.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, HotValue)]
pub enum Filter {
    #[default]
    All,
    NeedsYou,
    YourTurn,
    Working,
    TheirTurn,
    Quiet,
}

impl Filter {
    pub const ALL: [Filter; 6] = [
        Filter::All,
        Filter::NeedsYou,
        Filter::YourTurn,
        Filter::Working,
        Filter::TheirTurn,
        Filter::Quiet,
    ];

    /// The group it keeps; `None` keeps every group.
    pub fn group(self) -> Option<Group> {
        match self {
            Filter::All => None,
            Filter::NeedsYou => Some(Group::NeedsYou),
            Filter::YourTurn => Some(Group::YourTurn),
            Filter::Working => Some(Group::Working),
            Filter::TheirTurn => Some(Group::TheirTurn),
            Filter::Quiet => Some(Group::Quiet),
        }
    }

    pub fn label(self) -> &'static str {
        self.group().map_or("All", Group::title)
    }
}

/// Whose session a row is, for the person filter.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, HotValue)]
pub enum Whose {
    /// The person's own (or any session when nobody is signed in).
    Mine,
    /// A teammate's, by name.
    Teammate(String),
}

/// The order switch of Now.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, HotValue)]
pub enum Order {
    #[default]
    NeedsYouFirst,
    ByProject,
    /// Under the person whose session it is: the person's own first, then each teammate.
    ByPerson,
}

/// One piece of work: a session, its item and its repository.
#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    pub session: SessionId,
    pub repository: RepositoryId,
    pub item: Option<ItemId>,
    pub title: String,
    /// True when neither an item nor a captured prompt title exists yet.
    pub is_fallback_title: bool,
    /// The tool's name, from `rules`.
    pub tool: String,
    /// The repository's own name (distinct from `project` when multiple repos share one project).
    pub repo_name: String,
    /// The name of the repository's project; the repository's own name until the core says
    /// which project it is in.
    pub project: String,
    pub style: StateStyle,
    pub group: Group,
    pub last_event_at: Millis,
    pub ended_at: Option<Millis>,
    /// The claim's word on the item, such as `live` or `paused`, when this session holds it.
    pub claim: Option<String>,
    /// The item's actions, as the core sent them.
    pub item_view: Option<ItemView>,
    pub session_view: SessionView,
    /// The teammate whose session this is; `None` for the person's own.
    pub person: Option<String>,
    /// The person said this session's work went on in another one, and it is still there: the
    /// session asks for nothing and can't be handed over until the link is removed.
    pub continued: Option<SessionLink>,
}

impl Row {
    /// A provider without a reset estimate can be retried manually. Never start it
    /// automatically on a timer, or offer it before a known reset.
    pub(crate) fn excluded_provider(&self, now: Millis) -> Option<rules::session::Agent> {
        let view = &self.session_view;
        if self.person.is_none()
            && let Some(word) = view.word.known()
            && rules::stop::stop_of(word, view.pause_reason.as_ref().and_then(|p| p.known()))
                == Some(rules::stop::StopKind::Limit)
            && view
                .limit_resets_at
                .is_none_or(|at| !Millis::from(at).is_after(now))
        {
            return None;
        }
        view.agent.known()
    }

    /// The line a screen reader reads: state, work, tool, time.
    pub fn spoken(&self, offset: Offset) -> String {
        format!(
            "{}, {}, {}, last event {}",
            self.style.word,
            self.title,
            self.tool,
            hh_mm(self.last_event_at, offset)
        )
    }

    /// "for 12 min", from the last event to `now`.
    pub fn since(&self, now: Millis) -> String {
        length(now - self.last_event_at)
    }

    /// "12m": [`Row::since`] for the row's narrow column.
    pub fn short_since(&self, now: Millis) -> String {
        crate::clock::short_length(now - self.last_event_at)
    }

    /// Whose session this is.
    pub fn whose(&self) -> Whose {
        self.person.clone().map_or(Whose::Mine, Whose::Teammate)
    }

    /// True when the core allows taking over this session's item right now (`Action::TakeOver`).
    pub fn may_take_over(&self) -> bool {
        self.continued.is_none()
            && self.item_view.as_ref().is_some_and(|i| {
                i.actions.iter().any(|a| {
                    a.action.known() == Some(rules::actions::Action::TakeOver) && a.allowed
                })
            })
    }

    /// True when the core allows taking over this session's item right now (`Action::TakeOver`),
    /// or when the session is stopped and ready for one-click local handover (which creates a
    /// local work item if the session didn't record an edit-path hook yet).
    pub fn can_continue(&self) -> bool {
        self.may_take_over()
            || (self.continued.is_none()
                && self.person.is_none()
                && self.session_view.word.known() == Some(SessionWord::Stopped))
    }
}

/// Strip prompt scaffolding only from captured titles, leaving user-named items intact.
fn prompt_title(raw: &str) -> Option<&str> {
    let raw = raw.trim();
    let request = if raw.starts_with("# Files mentioned by the user:") {
        raw.split_once("## My request:")?.1
    } else {
        raw.strip_prefix("## My request:").unwrap_or(raw)
    };
    let line = request.trim().lines().next()?.trim();
    let title = line
        .strip_prefix("**")
        .and_then(|s| s.strip_suffix("**"))
        .unwrap_or(line)
        .trim();
    (!title.is_empty()).then_some(title)
}

/// Fallback prefix when a session has neither an item nor a captured prompt title yet.
pub const NO_TITLE: &str = "New session";

/// The project of each repository, by name, as the core's list of projects says.
pub type ProjectNames = BTreeMap<RepositoryId, String>;

/// Every session of every board, as rows. `projects` names each repository's project. Every
/// session is the person's own: nobody is signed in.
pub fn rows<'a>(
    boards: impl IntoIterator<Item = &'a Board>,
    offset: Offset,
    projects: &ProjectNames,
) -> Vec<Row> {
    rows_for(boards, offset, projects, None, None)
}

/// Every session of every board, as rows, for the person named `me`: a session whose person
/// has another name is a teammate's. `links`: this machine's links between sessions.
pub fn rows_for<'a>(
    boards: impl IntoIterator<Item = &'a Board>,
    offset: Offset,
    projects: &ProjectNames,
    me: Option<&str>,
    links: Option<&SessionLinks>,
) -> Vec<Row> {
    let mut out = Vec::new();
    for board in boards {
        for s in &board.sessions {
            let item = s
                .item
                .as_ref()
                .and_then(|id| {
                    board
                        .items
                        .iter()
                        .find(|i| &i.id == id && held_by(i, &s.id))
                })
                .or_else(|| {
                    s.item
                        .as_ref()
                        .and_then(|id| board.items.iter().find(|i| &i.id == id))
                });
            let mut style = state_style(StateFacts {
                word: &s.word,
                pause_reason: s.pause_reason.as_ref(),
                last_event_at: s.last_event_at.into(),
                offset,
            });
            let tool = agent_name(&s.agent);
            let (title, is_fallback_title) = if let Some(i) = item {
                (i.title.clone(), false)
            } else if let Some(t) = s.title.as_deref().and_then(prompt_title) {
                (t.to_owned(), false)
            } else {
                (format!("New {tool} session"), true)
            };
            let person = match &s.person {
                Some(p) if !p.name.is_empty() && me.is_some_and(|me| p.name != me) => {
                    Some(p.name.clone())
                }
                _ => None,
            };
            let may_take_over = item.is_some_and(|i| {
                i.actions.iter().any(|a| {
                    a.action.known() == Some(rules::actions::Action::TakeOver) && a.allowed
                })
            });
            // A teammate's waiting session waits for them, not for the reader.
            if person.is_some() && s.word.known() == Some(SessionWord::Waiting) {
                style.word = word_label(SessionWord::Waiting, false).to_owned();
            }
            let continued = links
                .and_then(|l| l.links.iter().find(|l| l.current && l.from.session == s.id))
                .cloned();
            if let Some(link) = &continued {
                style = StateStyle {
                    word: went_on_in(link),
                    ..state_style(StateFacts {
                        word: &SessionWord::TakenOver.into(),
                        pause_reason: None,
                        last_event_at: s.last_event_at.into(),
                        offset,
                    })
                };
            }
            out.push(Row {
                session: s.id.clone(),
                repository: board.repository.id.clone(),
                item: s.item.clone(),
                title,
                is_fallback_title,
                tool,
                repo_name: board.repository.name.clone(),
                project: projects
                    .get(&board.repository.id)
                    .unwrap_or(&board.repository.name)
                    .clone(),
                group: Group::of(
                    s.word.known(),
                    item.is_some(),
                    person.is_none(),
                    may_take_over,
                    continued.is_some(),
                ),
                style,
                last_event_at: s.last_event_at.into(),
                ended_at: s.ended_at.map(Into::into),
                claim: item
                    .and_then(|i| i.holder.as_ref())
                    .filter(|h| h.session == s.id)
                    .map(|h| h.claim.as_str().to_owned()),
                item_view: item.cloned(),
                session_view: s.clone(),
                person,
                continued,
            });
        }
    }
    out
}

fn held_by(item: &ItemView, session: &SessionId) -> bool {
    item.holder.as_ref().is_some_and(|h| &h.session == session)
}

/// "Continued in Codex", for the session a link starts at. For a tool this version doesn't
/// know, the word of any session that went on elsewhere.
pub(crate) fn went_on_in(link: &SessionLink) -> String {
    match (link.to.agent.known(), link.from.agent.known()) {
        (Some(to), Some(from)) => continued_in(to, from),
        _ => SessionWord::TakenOver.label().to_owned(),
    }
}

/// A tool's name: its label from `rules`, or the word as it is.
pub fn agent_name(agent: &api::OpenWord<rules::session::Agent>) -> String {
    agent
        .known()
        .map_or_else(|| agent.as_str().to_owned(), |a| a.label().to_owned())
}

/// The rows of Now (not ended), grouped and ordered.
pub fn now_rows(mut rows: Vec<Row>, order: Order) -> Vec<Row> {
    rows.retain(|r| r.group != Group::Ended);
    match order {
        // By person: this order, then the caller's stable sort by person keeps it inside each.
        Order::NeedsYouFirst | Order::ByPerson => rows.sort_by(|a, b| {
            (a.group, std::cmp::Reverse(a.last_event_at), &a.session.0).cmp(&(
                b.group,
                std::cmp::Reverse(b.last_event_at),
                &b.session.0,
            ))
        }),
        Order::ByProject => rows.sort_by(|a, b| {
            (&a.project, a.group, std::cmp::Reverse(a.last_event_at)).cmp(&(
                &b.project,
                b.group,
                std::cmp::Reverse(b.last_event_at),
            ))
        }),
    }
    rows
}

/// The rows of History: ended work, newest first.
pub fn history_rows(mut rows: Vec<Row>) -> Vec<Row> {
    rows.retain(|r| r.group == Group::Ended);
    rows.sort_by_key(|r| std::cmp::Reverse(r.ended_at.unwrap_or(r.last_event_at)));
    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn captured_titles_skip_attachment_headers() {
        assert_eq!(
            prompt_title(
                "# Files mentioned by the user:\nfile.rs\n## My request:\n**Fix search**\nmore"
            ),
            Some("Fix search")
        );
        assert_eq!(prompt_title("# Files mentioned by the user:"), None);
        assert_eq!(prompt_title("Keep **this**"), Some("Keep **this**"));
    }

    fn board() -> Board {
        serde_json::from_value(testkit::example("board")).unwrap()
    }

    fn with_session(word: &str, id: &str, at: i64) -> SessionView {
        let mut s: SessionView = serde_json::from_value(
            testkit::example(&format!("session.{word}"))
                .as_object()
                .unwrap()
                .clone()
                .into_iter()
                .filter(|(k, _)| k != "server_time")
                .collect(),
        )
        .unwrap();
        s.id = SessionId::new(id);
        s.last_event_at = api::Time(at);
        s
    }

    #[test]
    fn needs_you_comes_first_and_ended_work_goes_to_history() {
        let mut b = board();
        let mut quiet_no_work = with_session("quiet", "f", 0);
        quiet_no_work.item = None;
        b.sessions = vec![
            with_session("working", "a", 3),
            with_session("stopped", "b", 1),
            with_session("waiting", "c", 2),
            with_session("ended", "d", 4),
            with_session("quiet", "e", 0),
            quiet_no_work,
        ];
        let all = rows([&b], Offset(0), &ProjectNames::new());
        let ordered = now_rows(all.clone(), Order::NeedsYouFirst);
        let now: Vec<_> = ordered.iter().map(|r| r.session.0.as_str()).collect();
        assert_eq!(now, ["b", "e", "c", "a", "f"]);
        assert_eq!(ordered.last().unwrap().group, Group::Quiet);
        assert!(!ordered.last().unwrap().can_continue());
        let mut stopped_no_item = with_session("stopped", "g", 5);
        stopped_no_item.item = None;
        let mut b2 = board();
        b2.sessions = vec![stopped_no_item];
        let g_row = &rows([&b2], Offset(0), &ProjectNames::new())[0];
        assert_eq!(g_row.group, Group::NeedsYou);
        assert!(g_row.can_continue());
        let hist: Vec<_> = history_rows(all).into_iter().map(|r| r.session.0).collect();
        assert_eq!(hist, ["d"]);
    }

    #[test]
    fn rows_carry_their_projects_name_and_by_project_keeps_a_project_together() {
        let mut web = board();
        web.repository.id = RepositoryId::new("r-web");
        web.repository.name = "web".into();
        web.sessions = vec![with_session("working", "w", 3)];
        let mut api_board = web.clone();
        api_board.repository.id = RepositoryId::new("r-api");
        api_board.repository.name = "api".into();
        api_board.sessions = vec![with_session("working", "a", 2)];
        let mut alone = web.clone();
        alone.repository.id = RepositoryId::new("r-ink");
        alone.repository.name = "ink".into();
        alone.sessions = vec![with_session("working", "i", 1)];
        let names: ProjectNames = [
            (RepositoryId::new("r-web"), "shop".to_owned()),
            (RepositoryId::new("r-api"), "shop".to_owned()),
        ]
        .into();
        let all = rows([&web, &alone, &api_board], Offset(0), &names);
        let by: Vec<_> = now_rows(all, Order::ByProject)
            .into_iter()
            .map(|r| (r.project, r.session.0))
            .collect();
        assert_eq!(
            by,
            [
                ("ink".to_owned(), "i".to_owned()),
                ("shop".to_owned(), "w".to_owned()),
                ("shop".to_owned(), "a".to_owned()),
            ],
            "a repository alone keeps its own name; two of one project sit together"
        );
    }

    #[test]
    fn a_row_reads_as_state_work_tool_time() {
        let mut b = board();
        b.sessions = vec![with_session("stopped", "b", 1_797_163_200_000)];
        let r = &rows([&b], Offset(0), &ProjectNames::new())[0];
        assert_eq!(
            r.spoken(Offset(0)),
            format!(
                "{}, {}, Claude Code, last event 12:00",
                r.style.word, r.title
            )
        );
    }
}
