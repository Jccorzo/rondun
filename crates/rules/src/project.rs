//! A project: a group of repositories in a team, with one tree of files (plan 07, sections 3.1 to
//! 3.4, 3.8, 3.9 and 4.5). Its home on a machine, which project a repository is in, shortcuts
//! into other projects, the folder on a machine, and whether a machine follows it.
//!
//! People reach every project of their team. Projects limit agents: an agent reaches its own
//! repository's project, and other projects only through an active shortcut, read only
//! ([`agent_reach`]). Nothing about reach is stored; every request works it out again.

use crate::actions::{
    Action, Actor, Allowed, IN_BROWSER, IN_BROWSER_OR_APP, NOT_FOR_AGENTS, NOT_MEMBER, Surface, no,
    yes,
};
use crate::closed_list;
use crate::people::Role;
use crate::project_file::{Visibility, check_path, path_key, visibility};
use crate::refusal::{Code, Refusal, refuse};
use crate::repository::Home;
use crate::time::Millis;

closed_list! {
    /// A project's stored state on the team server. Its sealed data key exists exactly while it
    /// is `active`.
    pub enum ProjectState("project_state") {
        Active = "active", "Active",
        Deleting = "deleting", "Deleting",
        Deleted = "deleted", "Deleted",
    }
}

closed_list! {
    /// A shortcut's stored state.
    pub enum ShortcutState("shortcut_state") {
        Active = "active", "Active",
        Removed = "removed", "Removed",
    }
}

closed_list! {
    /// A shortcut as every reader sees it. `lapsed` and `source_gone` are decided on read
    /// ([`shortcut_status`]).
    pub enum ShortcutStatus("shortcut_status") {
        Active = "active", "Active",
        Lapsed = "lapsed", "Its maker left the team",
        SourceGone = "source_gone", "The other project was deleted",
        Removed = "removed", "Removed",
    }
}

closed_list! {
    /// The project's folder on this machine. Stored in the store's `projects.folder_state`.
    pub enum FolderState("project_folder") {
        Ok = "ok", "In place",
        /// The folder, or its `.rondun-project` file, isn't there.
        Missing = "missing", "Folder not found",
        /// So many files are gone at once that it may be a mistake.
        ManyMissing = "many_missing", "Many files are gone",
    }
}

closed_list! {
    /// A person's answer when the folder is missing or many files are gone.
    pub enum FolderChoice("project_folder_choice") {
        PutBack = "put_back", "Put the files back",
        DeleteThem = "delete_them", "Yes, they are deleted",
    }
}

closed_list! {
    /// Whether a project is synced to this machine. A row never disappears by itself: this
    /// column decides, never "is there a row".
    pub enum Follow("project_follow") {
        On = "on", "Synced on this machine",
        Off = "off", "Not synced on this machine",
    }
}

closed_list! {
    /// Whether what is saved or deleted in a project of a team goes there by itself. Stored in the
    /// store's `projects.sending`, moved only by [`sending_step`], and read only through
    /// [`sending`].
    pub enum Sending("project_sending") {
        ByItself = "by_itself", "Sends by itself",
        /// A repository in it left its team, by the person's word or the team's: this machine
        /// sends nothing new before a person says so. What there is waits as
        /// `crate::project_file::HeldBack::NotShared`. The team's changes still come.
        AsksFirst = "asks_first", "Sends only with your yes",
    }
}

closed_list! {
    /// Who put a repository into its project on this machine.
    pub enum PlacedBy("placed_by") {
        Unknown = "unknown", "Not recorded",
        Rondun = "rondun", "rondun",
        Person = "person", "A person",
    }
}

// ---- 3.1 Project ----

/// A move of a project's stored state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProjectMove {
    /// An admin deletes it, in the browser. Its key is cleared in the same write.
    Delete,
    /// The sweep cleared every content.
    Cleared,
}

/// The one function that moves a project's stored state. Repeating a delete gives the same
/// answer.
pub fn project_step(from: ProjectState, mv: ProjectMove) -> Result<ProjectState, Refusal> {
    use ProjectState as S;
    match (from, mv) {
        (S::Active | S::Deleting, ProjectMove::Delete) => Ok(S::Deleting),
        (S::Deleted, ProjectMove::Delete) => Ok(S::Deleted),
        (S::Deleting | S::Deleted, ProjectMove::Cleared) => Ok(S::Deleted),
        (S::Active, ProjectMove::Cleared) => refuse(Code::WrongState),
    }
}

/// The guard of who deletes a project: a member who is an admin, in the browser. Read under the
/// team's lock.
pub fn check_project_delete(actor: &Actor) -> Result<(), Refusal> {
    check_project_action(Action::DeleteProject, actor)
}

/// The guard of "Empty deleted files": an admin, in the browser or the desktop app (never an
/// agent, never the command). It purges every deleted file the admin may delete (team files,
/// and their own personal ones), so their bytes are freed now instead of after 30 days. Read
/// under the project's lock.
pub fn check_empty_deleted(actor: &Actor) -> Result<(), Refusal> {
    check_project_action(Action::EmptyDeleted, actor)
}

fn check_project_action(action: Action, actor: &Actor) -> Result<(), Refusal> {
    let verdict = project_actions(ProjectState::Active, actor)
        .into_iter()
        .find(|a| a.action == action)
        .expect("project_actions lists every project action");
    match verdict {
        Allowed { allowed: true, .. } => Ok(()),
        _ if actor.role.is_none() => refuse(Code::NotMember),
        Allowed { reason, .. } => Err(Refusal::with_message(
            Code::NotAllowed,
            reason.unwrap_or("You can't do this."),
        )),
    }
}

/// The buttons of a project, for this actor: delete it (an admin, in the browser), and empty
/// its deleted files (an admin, in the browser or the desktop app).
pub fn project_actions(state: ProjectState, actor: &Actor) -> Vec<Allowed> {
    let verdict =
        |a: Action, surfaces: &[Surface], where_: &'static str, only_admin: &'static str| {
            if actor.role.is_none() {
                no(a, NOT_MEMBER)
            } else if state != ProjectState::Active {
                no(a, "It is being deleted already.")
            } else if !surfaces.contains(&actor.surface) {
                no(a, where_)
            } else if !actor.role.is_some_and(Role::is_admin) {
                no(a, only_admin)
            } else {
                yes(a)
            }
        };
    vec![
        verdict(
            Action::DeleteProject,
            &[Surface::Browser],
            IN_BROWSER,
            "Only an admin deletes a project.",
        ),
        verdict(
            Action::EmptyDeleted,
            &[Surface::Browser, Surface::App],
            IN_BROWSER_OR_APP,
            "Only an admin empties a project's deleted files.",
        ),
    ]
}

/// Validate a display name independently of the project id and local folder.
pub fn check_name(name: &str) -> Result<(), Refusal> {
    let ok = name.len() <= 63
        && name.starts_with(|c: char| c.is_ascii_alphanumeric())
        && !name.ends_with(' ')
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b' ' | b'-'));
    if ok {
        Ok(())
    } else {
        Err(Refusal::with_message(
            Code::BadInput,
            "Use 1 to 63 letters (A-Z, a-z), digits, spaces or hyphens. Start with a letter or digit and end without a space.",
        ))
    }
}

/// A folder or file slug made from any text: lower case, every other
/// character becomes `-`, runs of `-` become one, no `-` at either end, at most 63 characters.
/// An empty result is `project`. The result always passes [`check_name`].
pub fn name_from(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars().flat_map(char::to_lowercase) {
        let c = if c.is_ascii_lowercase() || c.is_ascii_digit() {
            c
        } else {
            '-'
        };
        if c == '-' && (out.is_empty() || out.ends_with('-')) {
            continue;
        }
        out.push(c);
    }
    out.truncate(63);
    while out.ends_with('-') {
        out.pop();
    }
    if out.is_empty() {
        "project".to_owned()
    } else {
        out
    }
}

/// The `n`th name to try when `name` is taken: `next_name("shop", 2)` is `shop-2`, cut so it
/// still fits 63 characters.
pub fn next_name(name: &str, n: u32) -> String {
    let suffix = format!("-{n}");
    let base: String = name.chars().take(63 - suffix.len()).collect();
    let base = base.trim_end_matches([' ', '-']);
    format!("{base}{suffix}")
}

// ---- 3.2 A project's home on a machine ----

/// A move of a project's home on a machine. The same four words as a repository's home.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProjectHomeMove {
    /// The person shares a project of this machine with a team. `machine → joining`.
    Share,
    /// The server answered the project's PUT: it exists there now. `joining → team`.
    Joined,
    /// The server refused it (`name_taken`, `not_allowed`), or the person cancels.
    /// `joining → machine`.
    JoinRefused,
    /// The server says "not a member" or "no such project", or the person leaves.
    /// `team → leaving`.
    Leave,
    /// Clean copies of the team's files are removed from this machine. `leaving → machine`.
    LeftCleared,
    /// The team has a project that is only this machine's here: this machine left the team, or an
    /// older program left the project, and what wasn't sent stayed. `machine → team`. What is in
    /// it waits for a person's yes (`crate::project_file::HeldBack::NotShared`).
    BackInTeam,
    /// The project moved to another team with its repositories (`crate::moves`), once the
    /// server accepted the move. `team → team`, with another team; the store's write carries
    /// the old team in its `WHERE`, as `repository::HomeMove::Rehome`'s does.
    Rehome,
}

/// The one function that moves a project's home on a machine. The store puts `from` in its
/// `WHERE`. A repeated answer (`Joined` or `BackInTeam` on `team`, `Leave` on `leaving`) changes
/// nothing. One that is `leaving` is put away first: its files on disk are half way.
pub fn project_home_step(from: Home, mv: ProjectHomeMove) -> Result<Home, Refusal> {
    use ProjectHomeMove as M;
    match (from, mv) {
        (Home::Machine, M::Share) => Ok(Home::Joining),
        (Home::Joining | Home::Team, M::Joined) => Ok(Home::Team),
        (Home::Joining, M::JoinRefused) => Ok(Home::Machine),
        (Home::Team | Home::Leaving, M::Leave) => Ok(Home::Leaving),
        (Home::Leaving, M::LeftCleared) => Ok(Home::Machine),
        (Home::Machine | Home::Team, M::BackInTeam) => Ok(Home::Team),
        (Home::Team, M::Rehome) => Ok(Home::Team),
        _ => refuse(Code::WrongState),
    }
}

/// A move of what a project does with what is new in it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SendingMove {
    /// A repository in it left the project's team. `to_a_team`: it went from the person's own
    /// workspace into a team, in one write. Nobody else sees that workspace, and the person kept
    /// the repository shared: what is in its project there goes on.
    RepositoryLeft { to_a_team: bool },
    /// A repository in it is in the project's team. `others_left`: another one in it isn't.
    RepositoryJoined { others_left: bool },
    /// A person shares the project, or what waits in it.
    Shared,
}

/// The one function that moves [`Sending`].
pub fn sending_step(from: Sending, mv: SendingMove) -> Sending {
    match mv {
        SendingMove::RepositoryLeft { to_a_team: false } => Sending::AsksFirst,
        SendingMove::RepositoryLeft { to_a_team: true }
        | SendingMove::RepositoryJoined { others_left: true } => from,
        SendingMove::RepositoryJoined { others_left: false } | SendingMove::Shared => {
            Sending::ByItself
        }
    }
}

/// The one place that says whether what is new in a project goes to its team by itself. `None`:
/// the project isn't in a team, so nothing goes. `has_one_in_the_team`: a repository in the project
/// is in the project's team on this machine, or on its way there: the project's files are that
/// one's too, so they go.
pub fn sending(home: Home, stored: Sending, has_one_in_the_team: bool) -> Option<Sending> {
    match home {
        Home::Team if has_one_in_the_team => Some(Sending::ByItself),
        Home::Team => Some(stored),
        Home::Machine | Home::Joining | Home::Leaving => None,
    }
}

/// What two projects do that become one: when one of them asks first, the one they become does.
pub fn sending_of_both(one: Sending, other: Sending) -> Sending {
    match (one, other) {
        (Sending::ByItself, Sending::ByItself) => Sending::ByItself,
        _ => Sending::AsksFirst,
    }
}

/// What the person reads of a repository that is on this machine only while its project is a
/// team's: what becomes of the project's files. `in_the_team`: the project's other repositories
/// here that are in a team.
pub fn files_of_a_left_one(
    project: &str,
    team: &str,
    sending: Sending,
    in_the_team: &[&str],
) -> String {
    match (sending, in_the_team) {
        (Sending::AsksFirst, _) => format!(
            "Its project {project} stays in team {team}. What is saved or deleted in it on this computer waits for your yes."
        ),
        (Sending::ByItself, []) => format!(
            "Its project {project} is shared with team {team}: what is saved in it goes there."
        ),
        (Sending::ByItself, others) => format!(
            "Its project {project} stays in team {team}, with {}: what is saved in it still goes there.",
            others.join(", ")
        ),
    }
}

/// What the person reads of a project of a team in which something waits for their yes, or that asks
/// first, beside the button or the command that shares it.
pub fn waits_for_a_yes(project: &str, team: &str, sending: Sending) -> String {
    match sending {
        Sending::ByItself => format!(
            "Some changes in project {project} wait for your yes. Team {team} doesn't have them. Sharing sends them."
        ),
        Sending::AsksFirst => format!(
            "The repository of project {project} left team {team}. What is saved or deleted in the project on this computer waits for your yes. Sharing sends it, and what comes later."
        ),
    }
}

// ---- 3.3 A repository's project ----

/// What `PUT …/repositories/{repository}/project` finds, read under the locks. Projects are
/// named by their ids.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RepositoryProjectFacts {
    /// Surface and role, re-read under the team's lock.
    pub actor: Actor,
    /// The repository's project now.
    pub current: Option<String>,
    /// The project named in the request exists and is active.
    pub wanted_exists: bool,
    /// It is in the repository's team (meaningful only when it exists).
    pub wanted_same_team: bool,
    /// The project the caller saw the repository in, when it asks for a move.
    pub seen: Option<String>,
}

/// What happens to a repository in a project of this machine when the project its team has it in
/// is another one.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Elsewhere {
    /// It stays where it is, and nothing is said.
    Stays,
    /// It stays, and the person is told that the team has it in another project.
    StaysTold,
    /// It goes to the team's project. The files of the one it leaves stay on this machine.
    Goes,
}

/// What this machine knows of the project a repository is in here.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HereFacts {
    pub home: Home,
    pub placed: PlacedBy,
    /// The project has the name rondun gives a project it makes for this repository.
    pub named_after_it: bool,
    pub has_files: bool,
}

/// A project rondun made for the repository, before it knew the team's, gives way: the repository
/// goes to the team's, or its agents would save where nobody else looks. One a person chose is
/// their word, and they are told. When it isn't recorded who chose, a project with the
/// repository's own name counts as rondun's, and so does an empty one.
///
/// This is about the link alone. The files of the project here never go to the team before a
/// person says so.
pub fn team_has_it_elsewhere(here: &HereFacts) -> Elsewhere {
    match (here.home, here.placed) {
        // These learn from the server by themselves.
        (Home::Joining | Home::Team | Home::Leaving, _) => Elsewhere::Stays,
        (Home::Machine, PlacedBy::Person) => Elsewhere::StaysTold,
        (Home::Machine, PlacedBy::Rondun) => Elsewhere::Goes,
        (Home::Machine, PlacedBy::Unknown) if here.named_after_it || !here.has_files => {
            Elsewhere::Goes
        }
        (Home::Machine, PlacedBy::Unknown) => Elsewhere::StaysTold,
    }
}

/// One of the two projects of a repository that rondun knows under two keys, because it saw the
/// repository before that had an address.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KeySide {
    pub home: Home,
    /// Nothing is in it, rondun made it, and no other repository is in it.
    pub is_spare: bool,
    /// The repository may be in it under its other key too: a project of this machine, or one of
    /// the team that the repository is in.
    pub takes_the_other: bool,
}

/// What brings the two projects of such a repository together.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OneProject {
    /// Nothing to do, or nothing yet: one of them is on its way, or the team has both.
    AsTheyAre,
    /// Its new key goes to the project of the old one.
    NowIntoFormers,
    /// Its old key goes to the project of the new one.
    FormerIntoNows,
    /// Both stay: files are in the old one, and the person is told.
    Told,
}

/// The older project is kept when it can be: its folder has been named to agents and has the
/// plain name. No file moves by this.
pub fn one_project(former: Option<&KeySide>, now: Option<&KeySide>) -> OneProject {
    let Some(former) = former else {
        return OneProject::AsTheyAre;
    };
    let settled = |s: &KeySide| matches!(s.home, Home::Machine | Home::Team);
    let Some(now) = now else {
        return if settled(former) && former.takes_the_other {
            OneProject::NowIntoFormers
        } else {
            OneProject::AsTheyAre
        };
    };
    if !settled(former) || !settled(now) {
        return OneProject::AsTheyAre;
    }
    if now.is_spare && former.takes_the_other {
        OneProject::NowIntoFormers
    } else if former.is_spare && now.takes_the_other {
        OneProject::FormerIntoNows
    } else if former.home == Home::Machine && !former.is_spare {
        OneProject::Told
    } else {
        OneProject::AsTheyAre
    }
}

closed_list! {
    /// Where a repository of this machine stands with its project, derived when it is read
    /// ([`project_link`]).
    pub enum ProjectLink("project_link") {
        LookedUp = "looked_up", "Looking for its project",
        Here = "here", "In this project",
        Elsewhere = "elsewhere", "Its team has it in another project",
    }
}

closed_list! {
    /// Why a folder name that was a project's is no project's now. Nobody else gets the name: an
    /// agent that was told it may still write there.
    pub enum FolderGone("folder_gone") {
        /// What is still written there goes to that project.
        Joined = "joined", "Its project became part of another",
        /// The project had nothing in it. What is still written there makes it a project of this
        /// machine again, which a person can share: nobody said that it can go to the project its
        /// repository is in now.
        Cleared = "cleared", "Its project had nothing in it and is gone",
    }
}

/// How long a new repository's folder is looked up. After that no answer is on its way (no
/// network, no core), and the folder on this machine is named.
pub const FOLDER_LOOKED_UP: Millis = Millis::MINUTE;

/// What [`project_link`] goes by.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LinkFacts {
    /// The person is in a team, so there is somebody to ask.
    pub has_teams: bool,
    /// Where the new repository goes isn't decided yet.
    pub placing: bool,
    pub repository: Home,
    /// The home of the project it is in here, if it is in one.
    pub project: Option<Home>,
    /// The team has it in another project ([`Elsewhere::StaysTold`]).
    pub elsewhere: bool,
    /// Since when it is looked up: when the new repository was seen first, when it began to join
    /// its team, or when its joining project was made.
    pub since: Millis,
}

/// The one place that says whether the folder of a repository's project can be named. Not before
/// it is known where a new repository goes and which project its team has it in: until then the
/// folder may not be the one that stays. What is saved meanwhile goes along to the right one.
pub fn project_link(f: &LinkFacts, now: Millis) -> ProjectLink {
    let asked = f.placing
        || f.project == Some(Home::Joining)
        || (f.project.is_none() && f.repository == Home::Joining);
    // A clock that was set back must not make this longer.
    let soon = (Millis::ZERO..FOLDER_LOOKED_UP).contains(&(now - f.since));
    if f.has_teams && asked && soon {
        ProjectLink::LookedUp
    } else if f.elsewhere {
        ProjectLink::Elsewhere
    } else {
        ProjectLink::Here
    }
}

/// What setting a repository's project does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SetOutcome {
    /// The repository had no project: the row is inserted (and the project made, if new).
    Attached,
    /// Nothing changes: the answer is the project it is in. This is how two machines that both
    /// propose a default project end with one.
    Same,
    /// An admin moved it from the project they saw.
    Moved,
}

/// The one function that decides a repository's project (plan 07, 3.3). A repository is in
/// exactly one project; only an admin, as a person, moves it, and only from the project they saw.
pub fn set_repository_project(
    f: &RepositoryProjectFacts,
    wanted: &str,
) -> Result<SetOutcome, Refusal> {
    if f.actor.role.is_none() {
        return refuse(Code::NotMember);
    }
    if f.wanted_exists && !f.wanted_same_team {
        return refuse(Code::NotFound);
    }
    let Some(current) = f.current.as_deref() else {
        return Ok(SetOutcome::Attached);
    };
    let Some(seen) = f.seen.as_deref() else {
        return Ok(SetOutcome::Same);
    };
    if current == wanted {
        return Ok(SetOutcome::Same);
    }
    if !f.actor.surface.is_person() || !f.actor.role.is_some_and(Role::is_admin) {
        return Err(Refusal::with_message(
            Code::NotAllowed,
            "Only an admin moves a repository to another project.",
        ));
    }
    if seen != current {
        return refuse(Code::Stale);
    }
    Ok(SetOutcome::Moved)
}

/// The button to move a repository to another project, for this actor.
pub fn repository_project_actions(actor: &Actor) -> Vec<Allowed> {
    let a = Action::MoveRepository;
    let verdict = if actor.role.is_none() {
        no(a, NOT_MEMBER)
    } else if !actor.surface.is_person() {
        no(a, NOT_FOR_AGENTS)
    } else if !actor.role.is_some_and(Role::is_admin) {
        no(a, "Only an admin moves a repository to another project.")
    } else {
        yes(a)
    };
    vec![verdict]
}

/// A project as the connector's `sync_file_write` names it: its id, its name and the names of its
/// repositories.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NamedProject<'a> {
    pub id: &'a str,
    pub name: &'a str,
    pub repositories: Vec<&'a str>,
}

/// The repository a connector write names, as the server found it in the team.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WriteRepository<'a> {
    pub name: &'a str,
    /// The project it is in now; `None` while it is in none.
    pub project: Option<NamedProject<'a>>,
}

/// The words when the connector's write names neither a repository nor a project.
pub const PASS_REPOSITORY: &str = "Pass repository: the id of the repository you work in, from sync_places. The file goes to its project. Nothing was saved.";

/// The words when the repository of a connector write is in no project yet.
pub fn no_project_words(repository: &str) -> String {
    format!(
        "The repository {repository} is in no project yet. Put it in one with sync_project_attach first, then write again. Nothing was saved."
    )
}

/// The words when a connector write names a project that is not its repository's.
pub fn other_project_words(repository: &str, own: &NamedProject<'_>, given: &str) -> String {
    format!(
        "The repository {repository} is in the project {} ({}, with the repositories {}), not in {given}. Leave project out: the file goes to the project of the repository you pass. Nothing was saved.",
        own.name,
        own.id,
        own.repositories.join(", "),
    )
}

/// Which project the connector's `sync_file_write` writes in. With the repository the agent works
/// in, it is that repository's project, so a project id noted before the repository moved can't
/// send a file to the wrong project; a project given as well must be the same one. A project
/// alone is for a session that works in no repository. On a machine, `rondun mcp` writes only
/// the session's own project in the same way.
pub fn remote_write_project<'a>(
    repository: Option<&WriteRepository<'a>>,
    project: Option<&'a str>,
) -> Result<&'a str, Refusal> {
    let Some(repository) = repository else {
        return project.ok_or_else(|| Refusal::with_message(Code::BadInput, PASS_REPOSITORY));
    };
    let Some(own) = &repository.project else {
        return Err(Refusal::with_message(
            Code::WrongState,
            no_project_words(repository.name),
        ));
    };
    match project {
        Some(given) if !given.eq_ignore_ascii_case(own.id) => Err(Refusal::with_message(
            Code::NotAllowed,
            other_project_words(repository.name, own, given),
        )),
        _ => Ok(own.id),
    }
}

// ---- 3.4 Shortcut ----

/// A shortcut as every reader sees it (the twin of the SQL rule `shortcut_status`). It works only
/// while its maker is in the team and its source project is active.
pub fn shortcut_status(
    state: ShortcutState,
    maker_is_member: bool,
    source_live: bool,
) -> ShortcutStatus {
    match state {
        ShortcutState::Removed => ShortcutStatus::Removed,
        ShortcutState::Active if !source_live => ShortcutStatus::SourceGone,
        ShortcutState::Active if !maker_is_member => ShortcutStatus::Lapsed,
        ShortcutState::Active => ShortcutStatus::Active,
    }
}

/// A move of a shortcut.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ShortcutMove {
    Create,
    Remove,
}

/// The one function that moves a shortcut. `from: None`: it doesn't exist yet. Only a person
/// adds one; its maker or an admin removes it. A `PUT` again with the same id and content, or a
/// second remove, gives the same state; the caller compares the content for `id_reused`.
pub fn shortcut_step(
    from: Option<ShortcutState>,
    mv: ShortcutMove,
    actor: &Actor,
    is_maker: bool,
) -> Result<ShortcutState, Refusal> {
    if actor.role.is_none() {
        return refuse(Code::NotMember);
    }
    match mv {
        ShortcutMove::Create => {
            if !actor.surface.is_person() {
                return Err(Refusal::with_message(
                    Code::NotAllowed,
                    "Only a person adds a shortcut.",
                ));
            }
            match from {
                None | Some(ShortcutState::Active) => Ok(ShortcutState::Active),
                Some(ShortcutState::Removed) => Err(Refusal::with_message(
                    Code::WrongState,
                    "This shortcut was removed. Add it again with a new id.",
                )),
            }
        }
        ShortcutMove::Remove => {
            if !actor.surface.is_person() {
                return Err(Refusal::with_message(
                    Code::NotAllowed,
                    "Only a person removes a shortcut.",
                ));
            }
            if !(is_maker || actor.role.is_some_and(Role::is_admin)) {
                return Err(Refusal::with_message(
                    Code::NotAllowed,
                    "Only its maker or an admin removes a shortcut.",
                ));
            }
            match from {
                None => refuse(Code::NotFound),
                Some(_) => Ok(ShortcutState::Removed),
            }
        }
    }
}

/// Whether `prefix` can be a shortcut's prefix: empty (the whole project), or a path that passes
/// [`check_path`] once a trailing `/` is taken off, and isn't under `personal/`.
pub fn check_prefix(prefix: &str) -> Result<(), Refusal> {
    if prefix.is_empty() {
        return Ok(());
    }
    let bare = prefix.strip_suffix('/').unwrap_or(prefix);
    check_path(bare)?;
    if path_key(bare) == "personal" || visibility(bare) == Visibility::Personal {
        return Err(Refusal::with_message(
            Code::BadInput,
            "A shortcut never shows personal/ files.",
        ));
    }
    Ok(())
}

/// Whether a shortcut with `prefix` shows `path`: the whole project for `''`; for a prefix, the
/// path itself and everything under it. Letter case doesn't count, as for any path.
pub fn prefix_covers(prefix: &str, path: &str) -> bool {
    let prefix = path_key(prefix.strip_suffix('/').unwrap_or(prefix));
    if prefix.is_empty() {
        return true;
    }
    let path = path_key(path);
    path == prefix
        || path
            .strip_prefix(prefix.as_str())
            .is_some_and(|rest| rest.starts_with('/'))
}

/// The buttons of a shortcut, for this actor.
pub fn shortcut_actions(status: ShortcutStatus, is_maker: bool, actor: &Actor) -> Vec<Allowed> {
    let a = Action::RemoveShortcut;
    let verdict = if actor.role.is_none() {
        no(a, NOT_MEMBER)
    } else if status == ShortcutStatus::Removed {
        no(a, "It is removed already.")
    } else if !actor.surface.is_person() {
        no(a, NOT_FOR_AGENTS)
    } else if is_maker || actor.role.is_some_and(Role::is_admin) {
        yes(a)
    } else {
        no(a, "Only its maker or an admin removes it.")
    };
    vec![verdict]
}

/// What an agent of one repository reaches: its own project's id, and for each shortcut whose
/// status is `active`, the source project's id and the prefix.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Scope {
    pub own: Option<String>,
    pub shortcuts: Vec<(String, String)>,
}

/// How far an agent reaches one path of one project.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reach {
    Write,
    Read,
    None,
}

/// What an agent (or a cloud key) of a repository may do with `path` in `project`: write in its
/// own project; read a team path under an active shortcut's prefix; nothing else. Never
/// `personal/` through a shortcut. Whether a personal file is the agent's person's own is
/// [`crate::project_file::can_read`]'s.
pub fn agent_reach(scope: &Scope, project: &str, path: &str) -> Reach {
    if scope.own.as_deref() == Some(project) {
        return Reach::Write;
    }
    if visibility(path) == Visibility::Personal {
        return Reach::None;
    }
    if scope
        .shortcuts
        .iter()
        .any(|(source, prefix)| source == project && prefix_covers(prefix, path))
    {
        Reach::Read
    } else {
        Reach::None
    }
}

// ---- 3.8 The project folder on a machine ----

/// A move of the folder's state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FolderMove {
    /// A scan finds no folder, or no marker file in it.
    NotFound,
    /// A scan finds [`many_missing`] true.
    ManyGone,
    /// The person says "they are deleted".
    DeleteThem,
    /// The person says "put them back".
    PutBack,
    /// A scan finds the folder with its marker again.
    FoundAgain,
}

impl From<FolderChoice> for FolderMove {
    fn from(c: FolderChoice) -> FolderMove {
        match c {
            FolderChoice::PutBack => FolderMove::PutBack,
            FolderChoice::DeleteThem => FolderMove::DeleteThem,
        }
    }
}

/// The one function that moves a project folder's state. A person decides `DeleteThem` and
/// `PutBack` (the caller checks it is a person); the scan the rest. A repeated scan finding
/// changes nothing.
pub fn folder_step(from: FolderState, mv: FolderMove) -> Result<FolderState, Refusal> {
    use FolderMove as M;
    use FolderState as S;
    match (from, mv) {
        (S::Ok | S::Missing | S::ManyMissing, M::NotFound) => Ok(S::Missing),
        (S::Ok | S::ManyMissing, M::ManyGone) => Ok(S::ManyMissing),
        (S::Missing | S::ManyMissing, M::DeleteThem | M::PutBack) => Ok(S::Ok),
        (S::Ok | S::Missing, M::FoundAgain) => Ok(S::Ok),
        _ => refuse(Code::WrongState),
    }
}

/// Whether so many files are gone at once that it may be a mistake: 10 or more that didn't
/// reappear under another path, and more than half of all the folder's tracked files.
pub fn many_missing(tracked: usize, gone_unmatched: usize) -> bool {
    gone_unmatched >= 10 && gone_unmatched * 2 > tracked
}

// ---- 3.9 Following ----

/// Why a project whose home is this machine has no follow switch: it is always synced here, and
/// a person who doesn't want it any more deletes the project.
pub const ONLY_ON_THIS_MACHINE: &str = "These files are only on this machine.";

/// The one function that turns following a project on or off, from a person. A project whose
/// home is this machine is never turned off: its files are nowhere else, so turning it off
/// would only stop recording them. Turning one on is allowed, so a project that came back from
/// a team turned off can be synced again.
pub fn follow_step(from: Follow, to: Follow, home: Home, actor: &Actor) -> Result<Follow, Refusal> {
    let _ = from;
    if !actor.surface.is_person() {
        return Err(Refusal::with_message(
            Code::NotAllowed,
            "Ask your person to run this.",
        ));
    }
    if home == Home::Machine && to == Follow::Off {
        return Err(Refusal::with_message(
            Code::NotAllowed,
            ONLY_ON_THIS_MACHINE,
        ));
    }
    Ok(to)
}

/// The buttons of a project on this machine: follow or not, and the person's decision on a
/// missing folder. A project whose home is this machine has neither follow button while it is
/// synced ([`follow_step`]).
pub fn local_project_actions(
    follow: Follow,
    home: Home,
    folder: FolderState,
    actor: &Actor,
) -> Vec<Allowed> {
    let person = |a: Action, ok: Result<(), &'static str>| match ok {
        _ if !actor.surface.is_person() => no(a, NOT_FOR_AGENTS),
        Ok(()) => yes(a),
        Err(why) => no(a, why),
    };
    let needs = if folder == FolderState::Ok {
        Err("The folder is in place.")
    } else {
        Ok(())
    };
    let machine = home == Home::Machine;
    vec![
        person(
            Action::FollowProject,
            match follow {
                Follow::On if machine => Err(ONLY_ON_THIS_MACHINE),
                Follow::On => Err("It is synced here already."),
                Follow::Off => Ok(()),
            },
        ),
        person(
            Action::UnfollowProject,
            if machine {
                Err(ONLY_ON_THIS_MACHINE)
            } else if follow == Follow::Off {
                Err("It isn't synced here.")
            } else {
                Ok(())
            },
        ),
        person(Action::PutBack, needs),
        person(Action::ConfirmDeletes, needs),
    ]
}

// ---- 4.5 The line an agent is told ----

/// The most bytes of the line, when the folder paths are of a usual length.
pub const BRIEFING_LINE_MAX: usize = 900;

/// The line an agent is told at the start of a session about its project's files (plan 07, 4.5).
/// `folder`: the project's folder, ending with `/`, as the agent should use it (a full path on a
/// laptop, `.rondun/files/<project>/` in a sandbox); `project`: its name; `read_only`: the
/// folders of active shortcuts, each ending with `/`. `tools`: the `sync_file_*` tools are there;
/// `cloud`: a sandbox, where files are sent when each turn ends; `sending`: what the project does
/// with what is new in it ([`sending`]). With more than three shortcuts it lists three (fewer if
/// the line would pass [`BRIEFING_LINE_MAX`]) and says how many more.
pub fn briefing_line(
    folder: &str,
    project: &str,
    read_only: &[String],
    tools: bool,
    cloud: bool,
    sending: Option<Sending>,
) -> String {
    let mut first = format!("Project files (not in git): {folder}");
    if cloud {
        let parent = folder
            .strip_suffix('/')
            .unwrap_or(folder)
            .strip_suffix(project)
            .unwrap_or(folder);
        first.push_str(&format!("   (list: {parent}README.md)"));
    }
    let mut how = String::from(
        "Plans, documents and scripts for this project live there. Read and write them as normal files",
    );
    if tools {
        how.push_str(", or use the sync_file_* tools");
    }
    if cloud {
        how.push_str("; they are sent to the team when each turn ends");
    }
    how.push_str(". Files under personal/ are only your person's");
    how.push_str(match sending {
        Some(Sending::AsksFirst) => {
            ". The repository left the team: what is new there waits here for your person's yes"
        }
        Some(Sending::ByItself) | None => "; the rest is shared with the team",
    });
    how.push_str(
        ". Save your plan there as personal/plans/<name>.md, and any proposal, notes or other document for a person, before you say you are done; not in the repository. If nothing in a plan can begin before another plan is done, write `Waits for: personal/plans/<name>.md` under its title; in a part of a bigger plan `Part of: personal/plans/<name>.md`. ",
    );
    how.push_str(if cloud {
        "Never `git add` anything under .rondun/."
    } else {
        "Never copy these files into a commit."
    });
    let head = format!("{first}\n{how}");
    if read_only.is_empty() {
        return head;
    }
    let line = |shown: usize| {
        let mut s = format!(
            "{head}\nRead only, from other projects: {}",
            read_only[..shown].join(", ")
        );
        let more = read_only.len() - shown;
        if more > 0 {
            if shown > 0 {
                s.push_str(", ");
            }
            s.push_str(&format!("and {more} more: see the list"));
        }
        s
    };
    let mut shown = read_only.len().min(3);
    while shown > 0 && line(shown).len() > BRIEFING_LINE_MAX {
        shown -= 1;
    }
    line(shown)
}

/// What an agent is told when it saved something in `old`, the folder of a project its repository
/// isn't in any more. `goes_along`: that project became part of the one in `new`.
pub fn moved_line(old: &str, new: &str, goes_along: bool) -> String {
    if goes_along {
        format!(
            "{old} is no longer the folder of this repository's project: it is {new} now. What you \
             just saved in the old one is brought along. Save in the new one from now on."
        )
    } else {
        format!(
            "{old} is no longer the folder of this repository's project, and what you save there \
             doesn't reach it. The folder is {new} now: save it again there."
        )
    }
}

/// Instead of [`briefing_line`], while the folder is looked up ([`ProjectLink::LookedUp`]): what
/// the tools save goes along to the right project.
pub fn looked_up_line() -> String {
    "Project files (not in git): the folder of this repository's project is being looked up, and one of your next steps tells it to you. To save a plan or another document before that, use the sync_file_write tool (personal/plans/<name>.md for your plan): it brings the file to the right project. Don't save it in the repository."
        .to_owned()
}

/// What an agent is told beside [`briefing_line`] while the project's folder waits for a person's
/// answer ([`folder_step`]); `None` when it is in place. The answer is the person's alone, so the
/// line asks the agent to tell them, and gives no command that answers.
pub fn folder_waits_line(folder: FolderState) -> Option<&'static str> {
    match folder {
        FolderState::Ok => None,
        FolderState::Missing => Some(
            "The files of this project stand still: its folder isn't where it was. Nothing is sent or fetched until your person answers. Tell them now: they answer in the rondun app under Files, or in a terminal, where `rondun files status` says how. You can't answer for them.",
        ),
        FolderState::ManyMissing => Some(
            "The files of this project stand still: many of them are gone from its folder at once. Nothing is sent or fetched until your person says whether that was meant. Tell them now: they answer in the rondun app under Files, or in a terminal, where `rondun files status` says how. You can't answer for them.",
        ),
    }
}

/// What the line names besides the folders (plan 07, 4.5): the saved plan of the session's work
/// item, files that mention the item, and files changed lately. Paths are in the project's
/// folder, as the tools take them. The caller finds them; [`briefing`] says them.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Found {
    /// The session's work item, as [`item_label`] names it.
    pub item: Option<String>,
    /// The item's saved plan, newest first when there are several.
    pub plan: Option<String>,
    /// Files whose name or first heading mention the item
    /// ([`crate::project_file::mentions_item`]), newest first.
    pub mentions: Vec<String>,
    /// Files changed lately, newest first.
    pub recent: Vec<String>,
}

/// The most files each list of [`Found`] names.
pub const FOUND_LIST_MAX: usize = 5;
/// The most bytes [`briefing`] adds to [`briefing_line`] for what was found, whatever the paths.
pub const FOUND_MAX: usize = 700;

/// A work item as the line names it: `#42`, or its title in quotes, cut to 60 bytes.
pub fn item_label(number: Option<i64>, title: &str) -> String {
    if let Some(n) = number {
        return format!("#{n}");
    }
    let mut end = title.len().min(60);
    while !title.is_char_boundary(end) {
        end -= 1;
    }
    format!("\"{}\"", title[..end].trim())
}

/// [`briefing_line`], then what was found: a few lines, at most [`FOUND_MAX`] bytes more.
pub fn briefing(
    folder: &str,
    project: &str,
    read_only: &[String],
    tools: bool,
    cloud: bool,
    sending: Option<Sending>,
    found: &Found,
) -> String {
    let line = briefing_line(folder, project, read_only, tools, cloud, sending);
    match found_lines(found) {
        Some(more) => format!("{line}\n{more}"),
        None => line,
    }
}

/// The lines of [`briefing`] about what was found, or `None` when nothing was. A path is named
/// once, in its first place: the plan, then the mentions, then the recent files. Lists lose
/// their last paths until the whole fits [`FOUND_MAX`]; the plan goes last.
fn found_lines(found: &Found) -> Option<String> {
    let item = found.item.as_deref().filter(|i| !i.is_empty());
    let plan = found.plan.as_deref().filter(|_| item.is_some());
    let mut named: Vec<String> = plan.into_iter().map(str::to_owned).collect();
    let pick = |list: &[String], named: &mut Vec<String>| -> Vec<String> {
        let mut out: Vec<String> = Vec::new();
        for p in list {
            if out.len() == FOUND_LIST_MAX {
                break;
            }
            if !named.contains(p) && !out.contains(p) {
                out.push(p.clone());
            }
        }
        named.extend(out.iter().cloned());
        out
    };
    let mut mentions = if item.is_some() {
        pick(&found.mentions, &mut named)
    } else {
        Vec::new()
    };
    let mut recent = pick(&found.recent, &mut named);
    let text = |plan: Option<&str>, mentions: &[String], recent: &[String]| {
        let mut lines = Vec::new();
        if let (Some(i), Some(p)) = (item, plan) {
            lines.push(format!(
                "A plan for {i} exists: {p}. Read it before you plan."
            ));
        }
        if let (Some(i), false) = (item, mentions.is_empty()) {
            lines.push(format!("Files that mention {i}: {}", mentions.join(", ")));
        }
        if !recent.is_empty() {
            lines.push(format!("Changed lately: {}", recent.join(", ")));
        }
        lines.join("\n")
    };
    loop {
        let t = text(plan, &mentions, &recent);
        if t.is_empty() {
            return None;
        }
        if t.len() <= FOUND_MAX {
            return Some(t);
        }
        if recent.pop().is_none() && mentions.pop().is_none() {
            // Only the plan is left, and its path alone is too long.
            return None;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ClosedList;

    fn actor(surface: Surface, role: Option<Role>) -> Actor {
        Actor {
            surface,
            role,
            is_holders_person: false,
            is_sender: false,
        }
    }

    fn facts(current: Option<&str>, seen: Option<&str>, a: Actor) -> RepositoryProjectFacts {
        RepositoryProjectFacts {
            actor: a,
            current: current.map(str::to_owned),
            wanted_exists: true,
            wanted_same_team: true,
            seen: seen.map(str::to_owned),
        }
    }

    #[test]
    fn a_shortcut_is_lapsed_when_its_maker_left_and_source_gone_wins() {
        use ShortcutState as S;
        use ShortcutStatus as T;
        assert_eq!(shortcut_status(S::Active, true, true), T::Active);
        assert_eq!(shortcut_status(S::Active, false, true), T::Lapsed);
        assert_eq!(shortcut_status(S::Active, true, false), T::SourceGone);
        assert_eq!(shortcut_status(S::Active, false, false), T::SourceGone);
        for m in [false, true] {
            for l in [false, true] {
                assert_eq!(shortcut_status(S::Removed, m, l), T::Removed);
            }
        }
    }

    #[test]
    fn an_agent_reaches_its_own_project_and_only_team_paths_under_a_shortcut() {
        let scope = Scope {
            own: Some("shop".into()),
            shortcuts: vec![
                ("brand".into(), "design/".into()),
                ("ops".into(), "plans/rollout.md".into()),
                ("all".into(), String::new()),
            ],
        };
        assert_eq!(agent_reach(&scope, "shop", "personal/x.md"), Reach::Write);
        assert_eq!(agent_reach(&scope, "shop", "notes.md"), Reach::Write);
        assert_eq!(agent_reach(&scope, "brand", "design/logo.svg"), Reach::Read);
        assert_eq!(agent_reach(&scope, "brand", "Design/a/b.md"), Reach::Read);
        assert_eq!(agent_reach(&scope, "brand", "designs/x.md"), Reach::None);
        assert_eq!(agent_reach(&scope, "brand", "notes.md"), Reach::None);
        assert_eq!(agent_reach(&scope, "ops", "plans/rollout.md"), Reach::Read);
        assert_eq!(
            agent_reach(&scope, "ops", "plans/rollout.md.bak"),
            Reach::None
        );
        assert_eq!(agent_reach(&scope, "all", "x/y.md"), Reach::Read);
        assert_eq!(agent_reach(&scope, "all", "personal/x.md"), Reach::None);
        assert_eq!(agent_reach(&scope, "all", "PERSONAL/x.md"), Reach::None);
        assert_eq!(agent_reach(&scope, "payroll", "x.md"), Reach::None);
        assert_eq!(agent_reach(&Scope::default(), "shop", "x.md"), Reach::None);
        assert!(check_prefix("personal/").is_err());
        assert!(check_prefix("Personal/plans/").is_err());
        assert!(check_prefix("personal").is_err());
        assert!(check_prefix("design/").is_ok());
        assert!(check_prefix("").is_ok());
        assert!(check_prefix("../x/").is_err());
    }

    #[test]
    fn a_repository_gets_one_project_and_the_second_proposal_gets_the_first() {
        let agent = actor(Surface::Agent, Some(Role::Member));
        let mut f = facts(None, None, agent);
        f.wanted_exists = false;
        assert_eq!(set_repository_project(&f, "p1"), Ok(SetOutcome::Attached));
        // The second machine proposes its own default: it gets the first one's.
        let f = facts(Some("p1"), None, agent);
        assert_eq!(set_repository_project(&f, "p2"), Ok(SetOutcome::Same));
        assert_eq!(set_repository_project(&f, "p1"), Ok(SetOutcome::Same));
        // A project of another team reads as not found.
        let mut f = facts(None, None, agent);
        f.wanted_same_team = false;
        assert_eq!(
            set_repository_project(&f, "x").unwrap_err().code,
            Code::NotFound
        );
        let f = facts(None, None, actor(Surface::Browser, None));
        assert_eq!(
            set_repository_project(&f, "x").unwrap_err().code,
            Code::NotMember
        );
    }

    #[test]
    fn an_agent_attaches_a_repository_with_no_project_but_never_moves_or_deletes() {
        for role in [Role::Member, Role::Admin, Role::Owner] {
            let agent = actor(Surface::Agent, Some(role));
            // To a new project, or to one the team has.
            let mut new = facts(None, None, agent);
            new.wanted_exists = false;
            assert_eq!(set_repository_project(&new, "p1"), Ok(SetOutcome::Attached));
            let existing = facts(None, None, agent);
            assert_eq!(
                set_repository_project(&existing, "p1"),
                Ok(SetOutcome::Attached)
            );
            // Asked again once it is in: the project it has, whatever it names.
            let attached = facts(Some("p1"), None, agent);
            assert_eq!(
                set_repository_project(&attached, "p1"),
                Ok(SetOutcome::Same)
            );
            assert_eq!(
                set_repository_project(&attached, "p2"),
                Ok(SetOutcome::Same)
            );
            // A move, even by an agent of the owner: refused.
            let mv = facts(Some("p1"), Some("p1"), agent);
            assert_eq!(
                set_repository_project(&mv, "p2").unwrap_err().code,
                Code::NotAllowed
            );
            assert!(!repository_project_actions(&agent)[0].allowed);
            // And never a delete.
            assert_eq!(
                check_project_delete(&agent).unwrap_err().code,
                Code::NotAllowed
            );
        }
    }

    #[test]
    fn only_an_admin_moves_a_repository_and_only_from_the_project_they_saw() {
        let admin = actor(Surface::Browser, Some(Role::Admin));
        assert_eq!(
            set_repository_project(&facts(Some("p"), Some("p"), admin), "q"),
            Ok(SetOutcome::Moved)
        );
        assert_eq!(
            set_repository_project(&facts(Some("p"), Some("o"), admin), "q")
                .unwrap_err()
                .code,
            Code::Stale
        );
        let command = actor(Surface::Command, Some(Role::Owner));
        assert_eq!(
            set_repository_project(&facts(Some("p"), Some("p"), command), "q"),
            Ok(SetOutcome::Moved)
        );
        for a in [
            actor(Surface::Browser, Some(Role::Member)),
            actor(Surface::Agent, Some(Role::Owner)),
        ] {
            let r = set_repository_project(&facts(Some("p"), Some("p"), a), "q").unwrap_err();
            assert_eq!(r.code, Code::NotAllowed);
            assert!(!repository_project_actions(&a)[0].allowed);
        }
        assert!(repository_project_actions(&admin)[0].allowed);
    }

    const SHOP: &str = "9a0e0000-0000-4000-8000-000000000001";
    const PLANS: &str = "9a0e0000-0000-4000-8000-000000000002";

    fn shop_repository(project: Option<NamedProject<'static>>) -> WriteRepository<'static> {
        WriteRepository {
            name: "shop",
            project,
        }
    }

    fn shop_project() -> NamedProject<'static> {
        NamedProject {
            id: SHOP,
            name: "shop",
            repositories: vec!["shop", "web"],
        }
    }

    #[test]
    fn a_connector_write_with_a_repository_goes_to_its_project() {
        let repo = shop_repository(Some(shop_project()));
        assert_eq!(remote_write_project(Some(&repo), None), Ok(SHOP));
        // The same project given as well, in any letter case, is the same.
        assert_eq!(remote_write_project(Some(&repo), Some(SHOP)), Ok(SHOP));
        let upper = SHOP.to_uppercase();
        assert_eq!(remote_write_project(Some(&repo), Some(&upper)), Ok(SHOP));
    }

    #[test]
    fn a_connector_write_to_another_project_than_its_repositorys_is_refused() {
        let repo = shop_repository(Some(shop_project()));
        let r = remote_write_project(Some(&repo), Some(PLANS)).unwrap_err();
        assert_eq!(r.code, Code::NotAllowed);
        assert_eq!(
            r.message,
            format!(
                "The repository shop is in the project shop ({SHOP}, with the repositories shop, web), not in {PLANS}. Leave project out: the file goes to the project of the repository you pass. Nothing was saved."
            )
        );
    }

    #[test]
    fn a_connector_write_for_a_repository_in_no_project_says_to_attach_it() {
        let repo = shop_repository(None);
        for given in [None, Some(PLANS)] {
            let r = remote_write_project(Some(&repo), given).unwrap_err();
            assert_eq!(r.code, Code::WrongState);
            assert!(r.message.contains("sync_project_attach first"), "{r}");
            assert!(r.message.contains("The repository shop"), "{r}");
        }
    }

    #[test]
    fn a_connector_write_with_only_a_project_is_for_a_session_with_no_repository() {
        assert_eq!(remote_write_project(None, Some(PLANS)), Ok(PLANS));
        let r = remote_write_project(None, None).unwrap_err();
        assert_eq!(r.code, Code::BadInput);
        assert_eq!(r.message, PASS_REPOSITORY);
        assert!(r.message.starts_with("Pass repository"));
    }

    #[test]
    fn ten_files_gone_and_more_than_half_is_many_missing_and_nine_is_not() {
        assert!(many_missing(10, 10));
        assert!(many_missing(19, 10));
        assert!(!many_missing(20, 10));
        assert!(!many_missing(9, 9));
        assert!(!many_missing(12, 9));
        assert!(many_missing(2_000, 1_001));
    }

    #[test]
    fn the_folder_waits_for_a_persons_decision() {
        use FolderMove as M;
        use FolderState as S;
        assert_eq!(folder_step(S::Ok, M::NotFound), Ok(S::Missing));
        assert_eq!(folder_step(S::Ok, M::ManyGone), Ok(S::ManyMissing));
        assert_eq!(folder_step(S::Missing, M::FoundAgain), Ok(S::Ok));
        assert!(folder_step(S::ManyMissing, M::FoundAgain).is_err());
        for from in [S::Missing, S::ManyMissing] {
            for c in FolderChoice::ALL {
                assert_eq!(folder_step(from, (*c).into()), Ok(S::Ok));
            }
        }
        assert!(folder_step(S::Ok, M::PutBack).is_err());
        assert!(folder_step(S::Missing, M::ManyGone).is_err());
        let agent = actor(Surface::Agent, Some(Role::Owner));
        assert!(
            local_project_actions(Follow::On, Home::Team, S::Missing, &agent)
                .iter()
                .all(|a| !a.allowed)
        );
        let me = actor(Surface::App, Some(Role::Owner));
        let acts = local_project_actions(Follow::On, Home::Team, S::Missing, &me);
        assert_eq!(acts.iter().filter(|a| a.allowed).count(), 3);
        assert!(follow_step(Follow::On, Follow::Off, Home::Team, &agent).is_err());
        assert_eq!(
            follow_step(Follow::On, Follow::Off, Home::Team, &me),
            Ok(Follow::Off)
        );
    }

    #[test]
    fn a_project_only_on_this_machine_is_never_turned_off() {
        let me = actor(Surface::App, Some(Role::Owner));
        let r = follow_step(Follow::On, Follow::Off, Home::Machine, &me).unwrap_err();
        assert_eq!(r.code, Code::NotAllowed);
        assert_eq!(r.message, ONLY_ON_THIS_MACHINE);
        // One that came back from a team turned off can be synced again.
        assert_eq!(
            follow_step(Follow::Off, Follow::On, Home::Machine, &me),
            Ok(Follow::On)
        );
        let follow_buttons = |f: Follow, h: Home| {
            local_project_actions(f, h, FolderState::Ok, &me)
                .into_iter()
                .filter(|a| {
                    a.allowed && matches!(a.action, Action::FollowProject | Action::UnfollowProject)
                })
                .count()
        };
        assert_eq!(follow_buttons(Follow::On, Home::Machine), 0);
        assert_eq!(follow_buttons(Follow::Off, Home::Machine), 1);
        for h in [Home::Joining, Home::Team, Home::Leaving] {
            assert_eq!(follow_buttons(Follow::On, h), 1, "{h:?}");
        }
    }

    #[test]
    fn a_project_rondun_made_here_gives_way_to_the_teams_and_a_persons_does_not() {
        use Elsewhere as E;
        use PlacedBy as P;
        let on = |home, placed, named_after_it, has_files| {
            team_has_it_elsewhere(&HereFacts {
                home,
                placed,
                named_after_it,
                has_files,
            })
        };
        for (named, files) in [(true, true), (true, false), (false, true), (false, false)] {
            assert_eq!(on(Home::Machine, P::Rondun, named, files), E::Goes);
            assert_eq!(on(Home::Machine, P::Person, named, files), E::StaysTold);
            for home in [Home::Joining, Home::Team, Home::Leaving] {
                for placed in [P::Unknown, P::Rondun, P::Person] {
                    assert_eq!(
                        on(home, placed, named, files),
                        E::Stays,
                        "{home:?} {placed:?}"
                    );
                }
            }
        }
        // From before it was recorded who chose: only files in a project with a name of its own
        // count as a person's choice.
        assert_eq!(on(Home::Machine, P::Unknown, true, true), E::Goes);
        assert_eq!(on(Home::Machine, P::Unknown, true, false), E::Goes);
        assert_eq!(on(Home::Machine, P::Unknown, false, false), E::Goes);
        assert_eq!(on(Home::Machine, P::Unknown, false, true), E::StaysTold);
    }

    #[test]
    fn a_repository_known_under_two_keys_comes_into_one_project() {
        use OneProject as O;
        let side = |home, is_spare, takes_the_other| KeySide {
            home,
            is_spare,
            takes_the_other,
        };
        let (empty, files) = (
            side(Home::Machine, true, true),
            side(Home::Machine, false, true),
        );
        let (team, of_another) = (
            side(Home::Team, false, true),
            side(Home::Team, false, false),
        );
        assert_eq!(one_project(None, Some(&files)), O::AsTheyAre);
        assert_eq!(one_project(Some(&files), None), O::NowIntoFormers);
        assert_eq!(one_project(Some(&team), None), O::NowIntoFormers);
        assert_eq!(one_project(Some(&of_another), None), O::AsTheyAre);
        // The older one stays when the newer one is spare, also when both are.
        assert_eq!(one_project(Some(&empty), Some(&empty)), O::NowIntoFormers);
        assert_eq!(one_project(Some(&files), Some(&empty)), O::NowIntoFormers);
        assert_eq!(one_project(Some(&empty), Some(&files)), O::FormerIntoNows);
        assert_eq!(one_project(Some(&empty), Some(&team)), O::FormerIntoNows);
        // Files on both sides: nothing moves by itself.
        assert_eq!(one_project(Some(&files), Some(&team)), O::Told);
        assert_eq!(one_project(Some(&files), Some(&files)), O::Told);
        assert_eq!(one_project(Some(&team), Some(&team)), O::AsTheyAre);
        assert_eq!(one_project(Some(&team), Some(&files)), O::AsTheyAre);
        // The older one has nothing to tell of, and the newer one's team doesn't take it.
        assert_eq!(one_project(Some(&empty), Some(&of_another)), O::AsTheyAre);
        for home in [Home::Joining, Home::Leaving] {
            let on_its_way = side(home, true, true);
            assert_eq!(one_project(Some(&on_its_way), None), O::AsTheyAre);
            for other in [&empty, &files, &team] {
                assert_eq!(one_project(Some(&on_its_way), Some(other)), O::AsTheyAre);
                assert_eq!(one_project(Some(other), Some(&on_its_way)), O::AsTheyAre);
            }
        }
    }

    #[test]
    fn a_new_repositorys_folder_is_named_when_it_is_known_or_nobody_answers() {
        use ProjectLink as L;
        let at = Millis(1_000_000);
        let known = LinkFacts {
            has_teams: true,
            placing: false,
            repository: Home::Team,
            project: Some(Home::Team),
            elsewhere: false,
            since: at,
        };
        let soon = at + Millis(5_000);
        let looked_up = [
            LinkFacts {
                placing: true,
                repository: Home::Machine,
                project: None,
                ..known
            },
            LinkFacts {
                placing: true,
                repository: Home::Machine,
                project: Some(Home::Machine),
                ..known
            },
            LinkFacts {
                repository: Home::Joining,
                project: None,
                ..known
            },
            LinkFacts {
                project: Some(Home::Joining),
                ..known
            },
        ];
        for f in looked_up {
            assert_eq!(project_link(&f, soon), L::LookedUp, "{f:?}");
            // Nobody answered for a minute, or nobody can be asked.
            assert_eq!(project_link(&f, at + FOLDER_LOOKED_UP), L::Here, "{f:?}");
            let alone = LinkFacts {
                has_teams: false,
                ..f
            };
            assert_eq!(project_link(&alone, soon), L::Here, "{f:?}");
            // The clock was set back an hour.
            assert_eq!(project_link(&f, at - Millis::HOUR), L::Here, "{f:?}");
        }
        assert_eq!(project_link(&known, soon), L::Here);
        let machine = LinkFacts {
            repository: Home::Machine,
            project: None,
            ..known
        };
        assert_eq!(project_link(&machine, soon), L::Here);
        let told = LinkFacts {
            project: Some(Home::Machine),
            elsewhere: true,
            ..known
        };
        assert_eq!(project_link(&told, soon), L::Elsewhere);
    }

    #[test]
    fn homes_move_one_step_at_a_time() {
        use ProjectHomeMove as M;
        assert_eq!(
            project_home_step(Home::Machine, M::Share),
            Ok(Home::Joining)
        );
        assert_eq!(project_home_step(Home::Joining, M::Joined), Ok(Home::Team));
        assert_eq!(project_home_step(Home::Team, M::Joined), Ok(Home::Team));
        assert_eq!(
            project_home_step(Home::Joining, M::JoinRefused),
            Ok(Home::Machine)
        );
        assert_eq!(project_home_step(Home::Team, M::Leave), Ok(Home::Leaving));
        assert_eq!(
            project_home_step(Home::Leaving, M::LeftCleared),
            Ok(Home::Machine)
        );
        assert!(project_home_step(Home::Machine, M::Joined).is_err());
        assert!(project_home_step(Home::Team, M::Share).is_err());
        assert!(project_home_step(Home::Machine, M::Leave).is_err());
        assert_eq!(
            project_home_step(Home::Machine, M::BackInTeam),
            Ok(Home::Team)
        );
        assert_eq!(project_home_step(Home::Team, M::BackInTeam), Ok(Home::Team));
        // A person's share is on its way, or the files on disk are half way out.
        assert!(project_home_step(Home::Joining, M::BackInTeam).is_err());
        assert!(project_home_step(Home::Leaving, M::BackInTeam).is_err());
        assert_eq!(project_home_step(Home::Team, M::Rehome), Ok(Home::Team));
        assert!(project_home_step(Home::Joining, M::Rehome).is_err());
    }

    #[test]
    fn a_project_asks_first_from_when_its_repository_left_until_it_is_back_or_shared() {
        use SendingMove as M;
        for from in Sending::ALL {
            let all_in = M::RepositoryJoined { others_left: false };
            let one_out = M::RepositoryJoined { others_left: true };
            let left = |to_a_team| sending_step(*from, M::RepositoryLeft { to_a_team });
            assert_eq!(left(false), Sending::AsksFirst, "{from}");
            assert_eq!(left(true), *from, "out of the own workspace into a team");
            assert_eq!(sending_step(*from, all_in), Sending::ByItself, "{from}");
            assert_eq!(sending_step(*from, one_out), *from);
            assert_eq!(sending_step(*from, M::Shared), Sending::ByItself, "{from}");
            // Another repository in it is in the team: its files are that one's too.
            assert_eq!(sending(Home::Team, *from, true), Some(Sending::ByItself));
            assert_eq!(sending(Home::Team, *from, false), Some(*from));
            for home in [Home::Machine, Home::Joining, Home::Leaving] {
                assert_eq!(sending(home, *from, false), None, "{home}: nothing goes");
            }
            let asks = Sending::AsksFirst;
            assert_eq!(sending_of_both(*from, Sending::ByItself), *from);
            assert_eq!(sending_of_both(Sending::ByItself, *from), *from);
            assert_eq!(sending_of_both(*from, asks), asks);
        }
    }

    #[test]
    fn a_left_repository_says_what_becomes_of_its_projects_files() {
        let line = |sending, others: &[&str]| files_of_a_left_one("shop", "Acme", sending, others);
        assert!(line(Sending::AsksFirst, &[]).ends_with("waits for your yes."));
        assert!(line(Sending::ByItself, &[]).ends_with("what is saved in it goes there."));
        assert_eq!(
            line(Sending::ByItself, &["web", "api"]),
            "Its project shop stays in team Acme, with web, api: what is saved in it still goes there."
        );
    }

    #[test]
    fn what_waits_says_what_sharing_does() {
        let line = |sending| waits_for_a_yes("shop", "Acme", sending);
        assert!(line(Sending::ByItself).ends_with("Sharing sends them."));
        assert!(line(Sending::AsksFirst).ends_with("Sharing sends it, and what comes later."));
    }

    #[test]
    fn a_project_is_deleted_once_by_an_admin_in_the_browser() {
        assert_eq!(
            project_step(ProjectState::Active, ProjectMove::Delete),
            Ok(ProjectState::Deleting)
        );
        assert_eq!(
            project_step(ProjectState::Deleting, ProjectMove::Delete),
            Ok(ProjectState::Deleting)
        );
        assert_eq!(
            project_step(ProjectState::Deleting, ProjectMove::Cleared),
            Ok(ProjectState::Deleted)
        );
        assert!(project_step(ProjectState::Active, ProjectMove::Cleared).is_err());
        assert!(check_project_delete(&actor(Surface::Browser, Some(Role::Admin))).is_ok());
        assert_eq!(
            check_project_delete(&actor(Surface::App, Some(Role::Owner)))
                .unwrap_err()
                .code,
            Code::NotAllowed
        );
        assert_eq!(
            check_project_delete(&actor(Surface::Browser, Some(Role::Member)))
                .unwrap_err()
                .code,
            Code::NotAllowed
        );
        assert_eq!(
            check_project_delete(&actor(Surface::Browser, None))
                .unwrap_err()
                .code,
            Code::NotMember
        );
    }

    #[test]
    fn only_an_admin_in_the_browser_or_the_app_empties_a_projects_deleted_files() {
        assert!(check_empty_deleted(&actor(Surface::Browser, Some(Role::Admin))).is_ok());
        assert!(check_empty_deleted(&actor(Surface::Browser, Some(Role::Owner))).is_ok());
        assert!(check_empty_deleted(&actor(Surface::App, Some(Role::Admin))).is_ok());
        assert!(check_empty_deleted(&actor(Surface::App, Some(Role::Owner))).is_ok());
        for a in [
            actor(Surface::Browser, Some(Role::Member)),
            actor(Surface::App, Some(Role::Member)),
            actor(Surface::Agent, Some(Role::Owner)),
            actor(Surface::Command, Some(Role::Owner)),
        ] {
            assert_eq!(
                check_empty_deleted(&a).unwrap_err().code,
                Code::NotAllowed,
                "{a:?}"
            );
        }
        assert_eq!(
            check_empty_deleted(&actor(Surface::Browser, None))
                .unwrap_err()
                .code,
            Code::NotMember
        );
        let acts = project_actions(
            ProjectState::Deleting,
            &actor(Surface::Browser, Some(Role::Admin)),
        );
        assert!(acts.iter().all(|a| !a.allowed));
        // The reasons a screen shows beside a button it can't offer.
        let reason = |surface, role| {
            project_actions(ProjectState::Active, &actor(surface, role))
                .into_iter()
                .find(|a| a.action == Action::EmptyDeleted)
                .and_then(|a| a.reason)
        };
        assert_eq!(
            reason(Surface::App, Some(Role::Member)),
            Some("Only an admin empties a project's deleted files.")
        );
        for surface in [Surface::Agent, Surface::Command] {
            assert_eq!(reason(surface, Some(Role::Owner)), Some(IN_BROWSER_OR_APP));
        }
        // Deleting the project stays the browser's.
        assert_eq!(
            check_project_delete(&actor(Surface::App, Some(Role::Owner)))
                .unwrap_err()
                .code,
            Code::NotAllowed
        );
    }

    #[test]
    fn names_are_made_safe_and_numbered() {
        assert_eq!(name_from("My Shop!"), "my-shop");
        assert_eq!(name_from("--rondun--rs--"), "rondun-rs");
        assert_eq!(name_from("Ünïcödé"), "n-c-d");
        assert_eq!(name_from("!!!"), "project");
        assert_eq!(name_from(""), "project");
        let long = "a".repeat(100);
        assert!(check_name(&name_from(&long)).is_ok());
        assert_eq!(next_name("shop", 2), "shop-2");
        let n = next_name(&"b".repeat(63), 12);
        assert_eq!(n.len(), 63);
        assert!(n.ends_with("-12"));
        assert!(check_name(&n).is_ok());
        assert!(check_name("Mobile  App-2").is_ok());
        assert_eq!(next_name("Mobile App", 2), "Mobile App-2");
        for bad in ["", "-a", " A", "A ", "a/b", "a_b", &"c".repeat(64)] {
            assert!(check_name(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn the_briefing_line_says_how_a_plan_names_what_it_waits_for() {
        for cloud in [false, true] {
            let line = briefing_line("shop/", "shop", &[], true, cloud, None);
            let mut forms = line
                .split('`')
                .filter(|t| crate::plan_lines::lines(t).len() == 1);
            let plan = |form: Option<&str>| {
                let form = form
                    .map(|f| f.replace("<name>", "stock"))
                    .unwrap_or_default();
                crate::plan_lines::read(&[form])
            };
            let waits = plan(forms.next()).waits;
            let stock = crate::plan_lines::Waited::Path("personal/plans/stock.md".into());
            assert_eq!(waits.first().map(|w| &w.what), Some(&stock), "{line}");
            let part_of = plan(forms.next()).part_of;
            assert_eq!(
                part_of.as_deref(),
                Some("personal/plans/stock.md"),
                "{line}"
            );
        }
    }

    #[test]
    fn the_briefing_line_fits_its_limit_with_ten_shortcuts() {
        let folder = "/Users/ana/rondun/projects/shop/";
        let places: Vec<String> = (0..10)
            .map(|i| format!("/Users/ana/rondun/projects/brand-{i}/design/"))
            .collect();
        let line = briefing_line(folder, "shop", &places, true, false, None);
        assert!(
            line.len() <= BRIEFING_LINE_MAX,
            "{} bytes:\n{line}",
            line.len()
        );
        assert!(line.contains("and 7 more: see the list"), "{line}");
        assert!(line.starts_with("Project files (not in git): /Users/ana/rondun/projects/shop/\n"));
        assert!(line.contains("or use the sync_file_* tools"));
        assert!(line.contains("Never copy these files into a commit."));
        assert!(line.contains(
            "any proposal, notes or other document for a person, before you say you are done"
        ));
        let alone = briefing_line(folder, "shop", &[], true, false, None);
        assert_eq!(alone.lines().count(), 2);
        let shared = "; the rest is shared with the team.";
        assert!(alone.contains(shared), "{alone}");
        let asks = briefing_line(
            folder,
            "shop",
            &places,
            true,
            false,
            Some(Sending::AsksFirst),
        );
        assert!(asks.contains("waits here for your person's yes."), "{asks}");
        assert!(!asks.contains(shared), "{asks}");
        assert!(asks.len() <= BRIEFING_LINE_MAX, "{} bytes", asks.len());
        let cloud = briefing_line(
            ".rondun/files/shop/",
            "shop",
            &[".rondun/files/brand/design/".into()],
            false,
            true,
            Some(Sending::ByItself),
        );
        assert!(cloud.starts_with(
            "Project files (not in git): .rondun/files/shop/   (list: .rondun/files/README.md)\n"
        ), "{cloud}");
        assert!(cloud.contains("they are sent to the team when each turn ends"));
        assert!(cloud.contains("Never `git add` anything under .rondun/."));
        assert!(!cloud.contains("sync_file_"));
        assert!(cloud.ends_with("Read only, from other projects: .rondun/files/brand/design/"));
        assert!(cloud.len() <= BRIEFING_LINE_MAX);
    }

    #[test]
    fn every_refused_project_action_says_why() {
        for s in Surface::ALL {
            for role in [None, Some(Role::Member), Some(Role::Admin)] {
                let a = actor(*s, role);
                let mut all = Vec::new();
                for st in ProjectState::ALL {
                    all.extend(project_actions(*st, &a));
                }
                for st in ShortcutStatus::ALL {
                    for m in [false, true] {
                        all.extend(shortcut_actions(*st, m, &a));
                    }
                }
                for f in Follow::ALL {
                    for h in Home::ALL {
                        for fs in FolderState::ALL {
                            all.extend(local_project_actions(*f, *h, *fs, &a));
                        }
                    }
                }
                all.extend(repository_project_actions(&a));
                for x in all {
                    assert_eq!(x.allowed, x.reason.is_none(), "{x:?}");
                }
            }
        }
    }

    const FOLDER: &str = "/Users/ana/rondun/projects/shop/";

    #[test]
    fn the_line_names_the_items_plan_and_says_to_read_it_first() {
        let found = Found {
            item: Some(item_label(Some(42), "Add CSV export")),
            plan: Some("personal/plans/2026-12-13-42-add-csv-export.md".into()),
            mentions: vec!["notes/csv-ideas.md".into()],
            recent: vec!["notes/rollout.md".into(), "scripts/deploy.sh".into()],
        };
        let line = briefing(FOLDER, "shop", &[], true, false, None, &found);
        let base = briefing_line(FOLDER, "shop", &[], true, false, None);
        assert_eq!(
            line,
            format!(
                "{base}\n\
                 A plan for #42 exists: personal/plans/2026-12-13-42-add-csv-export.md. Read it before you plan.\n\
                 Files that mention #42: notes/csv-ideas.md\n\
                 Changed lately: notes/rollout.md, scripts/deploy.sh"
            )
        );
    }

    #[test]
    fn an_agent_is_told_that_the_folder_waits_for_its_person() {
        for state in FolderState::ALL {
            let line = folder_waits_line(*state);
            assert_eq!(line.is_some(), *state != FolderState::Ok);
            let Some(line) = line else { continue };
            assert!(line.contains("Nothing is sent or fetched until your person"));
            assert!(line.contains("`rondun files status`"));
            // No command that answers: that is the person's.
            assert!(!line.contains("rondun files folder"));
        }
    }

    #[test]
    fn no_plan_means_no_plan_sentence() {
        let found = Found {
            item: Some(item_label(None, "Work in shop")),
            plan: None,
            mentions: vec![],
            recent: vec!["notes/rollout.md".into()],
        };
        let line = briefing(FOLDER, "shop", &[], true, false, None, &found);
        assert!(!line.contains("A plan for"), "{line}");
        assert!(
            line.ends_with("\nChanged lately: notes/rollout.md"),
            "{line}"
        );
        // Nothing found: the line as before.
        assert_eq!(
            briefing(FOLDER, "shop", &[], true, false, None, &Found::default()),
            briefing_line(FOLDER, "shop", &[], true, false, None)
        );
        assert_eq!(item_label(Some(7), "x"), "#7");
        assert_eq!(item_label(None, "Work in shop"), "\"Work in shop\"");
        assert!(item_label(None, &"long ".repeat(40)).len() <= 62);
    }

    #[test]
    fn what_was_found_is_at_most_five_of_each_and_never_past_its_limit() {
        let long = |i: usize| format!("{}/{i}.md", "deep-folder-name/".repeat(20));
        let found = Found {
            item: Some(item_label(Some(42), "Add CSV export")),
            plan: Some(format!("personal/plans/{}.md", "p".repeat(370))),
            mentions: (0..9).map(long).collect(),
            recent: (0..9).map(long).collect(),
        };
        let base = briefing_line(FOLDER, "shop", &[], true, false, None);
        let line = briefing(FOLDER, "shop", &[], true, false, None, &found);
        assert!(line.len() <= base.len() + 1 + FOUND_MAX, "{}", line.len());
        assert!(
            line.contains("A plan for #42 exists"),
            "the plan stays: {line}"
        );
        // Short paths: five of each, the plan named once.
        let found = Found {
            item: Some("#42".into()),
            plan: Some("personal/plans/p.md".into()),
            mentions: (0..9).map(|i| format!("m{i}.md")).collect(),
            recent: std::iter::once("personal/plans/p.md".to_owned())
                .chain((0..9).map(|i| format!("r{i}.md")))
                .collect(),
        };
        let line = briefing(FOLDER, "shop", &[], true, false, None, &found);
        assert_eq!(line.matches("personal/plans/p.md").count(), 1, "{line}");
        assert!(line.contains("m4.md") && !line.contains("m5.md"), "{line}");
        assert!(line.contains("r4.md") && !line.contains("r5.md"), "{line}");
        assert_eq!(line.lines().count(), base.lines().count() + 3);
    }
}
