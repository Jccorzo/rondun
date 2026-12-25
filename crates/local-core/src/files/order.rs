//! The order between plans on this machine: what a plan's file says about it, for the list of
//! plans, one change of that which a person asks for (`local_project_file_order`), and what an
//! agent is told of the text it saves and of the plans it lists.
//!
//! What a line means and which change may be made are the rules' ([`rules::plan_lines`],
//! [`rules::plan_order`]). Here are only the files. A change is asked about with the plans as they
//! are on the disk, and the project's lock is held from before the first read to after the write:
//! two changes at once can't close a circle that neither of them sees.

use super::blobs::sha256_hex;
use super::local::{IN_CONFLICT, READ_ONLY_HERE, check_size, told_to_a_person, write_locked};
use super::views::{read_plan_markdown, refused};
use super::{FilesError, folder_of, locked, ready_folder};
use api::local::{LocalPlanOrder, LocalPlanOrderAnswer, LocalPlanOrderChange};
use api::project::{EntryPlan, LocalFileRestore};
use rules::actions::Surface;
use rules::attention::session_group;
use rules::plan_lines::{self, LineChange, PlanLines, Waited};
use rules::plan_order::{
    self as order, On, OnIt, Order, Piece, PlanChange, PlanFacts, Sentence, Turn, WaitToEnd,
};
use rules::project_file::{self as pf, FileSync, PlanCounts, VersionSource};
use rules::{Code, Millis};
use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};
use std::path::Path;
use store::{FileRow, ProjectRow, Store, StoreError};

/// What the text of a plan's file says about the order.
pub(super) fn of_file(project: &ProjectRow, file: &FileRow, text: &str) -> LocalPlanOrder {
    LocalPlanOrder {
        lines: plan_lines::lines(text),
        folder: folder_name(project).to_owned(),
        saved_by_session: file.plan_of_session.is_some(),
    }
}

/// The name of the project's folder: the last part of the full path that a sandbox keeps.
fn folder_name(project: &ProjectRow) -> &str {
    let name = Path::new(&project.folder).file_name();
    name.and_then(|n| n.to_str()).unwrap_or(&project.folder)
}

/// `local_project_file_order`: one change of the lines about order in a plan's file. Only a
/// person asks for it: an agent writes the lines. The same change again changes nothing.
pub fn change(
    store: &mut Store,
    folders: &platform::Folders,
    project: &str,
    file: &str,
    body: &LocalPlanOrderChange,
    surface: Surface,
    now: Millis,
) -> Result<LocalPlanOrderAnswer, FilesError> {
    if !surface.is_person() {
        return Err(refused(Code::NotAllowed, order::ONLY_A_PERSON));
    }
    let ask = Ask::of(body)?;
    let answer = under_lock(store, folders, project, file, &ask, now);
    let answer = answer.map_err(|e| match e {
        FilesError::Io(_) | FilesError::Store(StoreError::Sql(_) | StoreError::Io(_)) => {
            refused(Code::LocalStore, order::CANT_BE_WRITTEN)
        }
        e => told_to_a_person(e),
    })?;
    if answer.changed {
        let _ = super::mirror::sync_project_mirrors(store, folders, project);
    }
    Ok(answer)
}

/// The change, with the project's lock from before the first read to after the write.
fn under_lock(
    store: &mut Store,
    folders: &platform::Folders,
    project: &str,
    file: &str,
    ask: &Ask<'_>,
    now: Millis,
) -> Result<LocalPlanOrderAnswer, FilesError> {
    // The project joined another one or was removed: the plan is not where the person saw it.
    let held = locked(store, folders, project).map_err(|e| match e {
        FilesError::Refused(r) if r.code == Code::NotFound => {
            refused(Code::NotFound, order::MOVED_OR_RENAMED)
        }
        e => e,
    })?;
    let mut once = || change_locked(store, folders, &held, file, ask, now);
    match once() {
        // No program of rondun writes now, but an editor did: once more, in its text.
        Err(e) if is_stale(&e) => once(),
        answer => answer,
    }
}

fn is_stale(e: &FilesError) -> bool {
    matches!(e, FilesError::Refused(r) if r.code == Code::Stale)
}

/// One change with what it needs, as the request says it. A plan is named by its file's id.
enum Ask<'a> {
    WaitForPlan(&'a str),
    WaitFor(Waited),
    NoWaitForPlan(&'a str),
    /// By one text of the wait, as in the file.
    NoWait(&'a str),
    DidIt(&'a str),
    PartOf(&'a str),
    NotPartOf,
    Done(&'a str),
    NotDone,
}

impl<'a> Ask<'a> {
    fn of(body: &'a LocalPlanOrderChange) -> Result<Ask<'a>, FilesError> {
        let plan = body.plan.as_ref().map(|id| id.as_str());
        let (written, who) = (body.written.as_deref(), body.who.as_deref());
        let (what, day) = (body.what.as_deref(), body.day.as_deref());
        Ok(match (body.change.0, plan, written, who, what, day) {
            (PlanChange::WaitFor, Some(plan), None, None, None, None) => Ask::WaitForPlan(plan),
            (PlanChange::WaitFor, None, None, who, Some(what), None) => {
                let does = order::person_does(who, what);
                Ask::WaitFor(does.map_err(|why| refused(Code::BadInput, why))?)
            }
            (PlanChange::NoWait, Some(plan), None, None, None, None) => Ask::NoWaitForPlan(plan),
            (PlanChange::NoWait, None, Some(written), None, None, None) => Ask::NoWait(written),
            (PlanChange::DidIt, None, Some(written), None, None, None) => Ask::DidIt(written),
            (PlanChange::PartOf, Some(plan), None, None, None, None) => Ask::PartOf(plan),
            (PlanChange::NotPartOf, None, None, None, None, None) => Ask::NotPartOf,
            (PlanChange::Done, None, None, None, None, Some(day)) => Ask::Done(day),
            (PlanChange::NotDone, None, None, None, None, None) => Ask::NotDone,
            (change, ..) => {
                let why = format!("The request's body doesn't fit the change {change}.");
                return Err(refused(Code::BadInput, why));
            }
        })
    }

    /// The other plan it names.
    fn plan(&self) -> Option<&'a str> {
        match self {
            Ask::WaitForPlan(id) | Ask::NoWaitForPlan(id) | Ask::PartOf(id) => Some(id),
            _ => None,
        }
    }

    /// Whether that plan is chosen, to wait for or as the whole: only a choice is refused for
    /// what that plan is ([`order::may`]).
    fn is_choice(&self) -> bool {
        matches!(self, Ask::WaitForPlan(_) | Ask::PartOf(_))
    }

    /// Whether the changed lines say what was asked. For a plan [`order::may`] says it.
    fn is_said_in(&self, new: &PlanLines) -> bool {
        match self {
            Ask::WaitFor(what) => new.waits.iter().any(|w| w.what == *what),
            Ask::Done(day) => new.done.as_deref() == Some(*day),
            _ => true,
        }
    }
}

/// What an agent is told of the order in the text that it saves as the file at `path`: how its
/// lines were read, and which are gone. A shared plan that would name a private one is refused.
/// Asked with the project's lock and before the write, so that the old text is still there.
pub(super) fn told(
    store: &mut Store,
    folders: &platform::Folders,
    p: &ProjectRow,
    path: &str,
    text: &str,
) -> Result<Vec<String>, FilesError> {
    let saving = Saving::of(store, folders, p, path, text)?;
    if !pf::is_plan_path(path) {
        let is_markdown = path.to_ascii_lowercase().ends_with(".md");
        return Ok(match is_markdown {
            true => order::told_elsewhere(&saving.was, text),
            false => Vec::new(),
        });
    }
    if let Some(name) = saving.new_private_name() {
        let name = Piece::Name(name).into();
        let why = Sentence::of(order::TOLD_PRIVATE_REFUSED, &[("name", name)]);
        return Err(refused(Code::BadInput, why.quoted()));
    }
    let mut facts = saving.facts();
    facts[0] = saving.new.facts();
    Ok(order::told(&facts, 0, &saving.was, text))
}

/// What the agent of the session `asks` is told of each plan of a project, by its file's id: what
/// [`super::views::plans`] gives the app, with the sessions of this machine on them, asked of the
/// same rules.
///
/// The session itself is not among them: it knows what it works on, and a plan that it read to see
/// whether it can take it is not begun. With each plan comes its turn in the list.
pub(super) fn listed(
    store: &mut Store,
    folders: &platform::Folders,
    p: &ProjectRow,
    asks: &str,
    now: Millis,
) -> Result<HashMap<String, (Turn, EntryPlan)>, FilesError> {
    let mut plans = super::views::plans(store, folders, Some(asks), now)?(folders).plans;
    plans.retain(|plan| plan.project.id.as_str() == p.id);
    let lines = plans.iter().map(|plan| match &plan.order {
        Some(order) => plan_lines::read(&order.lines),
        None => PlanLines::default(),
    });
    let lines: Vec<PlanLines> = lines.collect();
    let facts = plans.iter().zip(&lines).map(|(plan, lines)| PlanFacts {
        project: &p.id,
        project_name: &p.name,
        folder: folder_name(p),
        path: &plan.path,
        title: &plan.title,
        done: plan.summary.done,
        doing: plan.summary.in_progress,
        left: plan.summary.pending,
        lines,
    });
    let facts: Vec<PlanFacts<'_>> = facts.collect();
    // The sessions whose work went on in another one.
    let here = store.session_links(now)?.into_iter();
    let here = here.filter(|l| l.current).map(|l| l.from.id);
    let in_a_team = store.team_links(now)?.into_iter().filter(|l| l.current);
    let went_on: HashSet<String> = here
        .chain(in_a_team.filter_map(|l| Some(l.from?.id)))
        .collect();
    let mut on_it = Vec::with_capacity(plans.len());
    for plan in &plans {
        let Some(session) = plan.session.as_ref().map(|id| id.as_str()) else {
            on_it.push(None);
            continue;
        };
        // One of this machine is the person's own.
        let word = store.session(session, now)?.word;
        let holds_work = store.held_claim(session, now)?.is_some();
        let group = session_group(word, holds_work, true, false, went_on.contains(session));
        on_it.push(group.map(|group| OnIt { group, who: None }));
    }
    let listed = order::listed(&facts, None, |plan| on_it[plan].clone());
    let listed = plans.iter().zip(listed).map(|(plan, says)| {
        let (title, state) = (says.title, says.state);
        let plan = plan.file.as_str().to_owned();
        (plan, (says.turn, EntryPlan { title, state }))
    });
    Ok(listed.collect())
}

/// The same refusal for a plan that a person makes or brings here, in words for a person.
pub(super) fn names_no_private(
    store: &mut Store,
    folders: &platform::Folders,
    p: &ProjectRow,
    path: &str,
    text: &str,
) -> Result<(), FilesError> {
    if !pf::is_plan_path(path) {
        return Ok(());
    }
    let saving = Saving::of(store, folders, p, path, text)?;
    match saving.new_private_name() {
        Some(_) => Err(refused(
            Code::BadInput,
            order::WhyNot::OnlyYou.refusal(None),
        )),
        None => Ok(()),
    }
}

/// The text of a file on its way to the disk, beside what is there.
struct Saving<'a> {
    was: String,
    old: Plan<'a>,
    new: Plan<'a>,
    /// The other plans of the project. None when no text of this one says anything of an order:
    /// most don't, and then the others need not be read.
    others: Vec<(FileRow, Plan<'a>)>,
}

impl<'a> Saving<'a> {
    fn of(
        store: &mut Store,
        folders: &platform::Folders,
        p: &'a ProjectRow,
        path: &str,
        text: &str,
    ) -> Result<Saving<'a>, FilesError> {
        let row = store.file_at(&p.id, path)?;
        let path = row.as_ref().map_or(path, |f| &f.path);
        let at = folder_of(folders, p).join(path);
        let was = std::fs::read_to_string(platform::long_path(&at)).unwrap_or_default();
        let is_alone = !pf::is_plan_path(path)
            || plan_lines::says_nothing(&was) && plan_lines::says_nothing(text);
        let mut others = match is_alone {
            true => Vec::new(),
            false => plans_beside(store, folders, p, row.as_ref().map(|f| f.id.as_str()))?,
        };
        sort_as_listed(&mut others);
        Ok(Saving {
            old: Plan::of(p, path, &was),
            new: Plan::of(p, path, text),
            was,
            others,
        })
    }

    /// This plan as it was, then the others.
    fn facts(&self) -> Vec<PlanFacts<'_>> {
        let others = self.others.iter().map(|(_, plan)| plan.facts());
        [self.old.facts()].into_iter().chain(others).collect()
    }

    /// The first private plan that only the new text of a shared one names.
    fn new_private_name(&self) -> Option<String> {
        order::new_private_name(&self.facts(), 0, &self.new.lines)
    }
}

/// One plan, as its file says it.
struct Plan<'a> {
    project: &'a ProjectRow,
    path: String,
    title: String,
    counts: PlanCounts,
    lines: PlanLines,
}

impl<'a> Plan<'a> {
    fn of(project: &'a ProjectRow, path: &str, text: &str) -> Plan<'a> {
        Plan {
            project,
            path: path.to_owned(),
            title: pf::plan_title(path, Some(text)),
            counts: pf::parse_plan_steps(text).counts(),
            lines: plan_lines::read(&plan_lines::lines(text)),
        }
    }

    fn read(folders: &platform::Folders, project: &'a ProjectRow, file: &FileRow) -> Plan<'a> {
        let text = read_plan_markdown(folders, project, file).unwrap_or_default();
        Plan::of(project, &file.path, &text)
    }

    fn facts(&self) -> PlanFacts<'_> {
        PlanFacts {
            project: &self.project.id,
            project_name: &self.project.name,
            folder: folder_name(self.project),
            path: &self.path,
            title: &self.title,
            done: self.counts.done,
            doing: self.counts.in_progress,
            left: self.counts.pending,
            lines: &self.lines,
        }
    }
}

/// The plans of a project that are on the disk, but for the file `but`.
fn plans_beside<'a>(
    store: &mut Store,
    folders: &platform::Folders,
    p: &'a ProjectRow,
    but: Option<&str>,
) -> Result<Vec<(FileRow, Plan<'a>)>, FilesError> {
    let mut plans = Vec::new();
    for f in store.files(&p.id)? {
        let is_plan = pf::is_plan_path(&f.path) && f.on_disk && f.conflict_of.is_none();
        if is_plan && but != Some(f.id.as_str()) {
            let plan = Plan::read(folders, p, &f);
            plans.push((f, plan));
        }
    }
    Ok(plans)
}

/// As in the list of plans: of two paths that are one to a line, the first counts.
fn sort_as_listed(plans: &mut [(FileRow, Plan<'_>)]) {
    plans.sort_by(|(a, _), (b, _)| {
        (Reverse(a.changed_at), &a.path).cmp(&(Reverse(b.changed_at), &b.path))
    });
}

/// Reads the plan and the others, asks the rules and writes. `held`: from [`locked`].
fn change_locked(
    store: &mut Store,
    folders: &platform::Folders,
    held: &(platform::FileLock, ProjectRow),
    file: &str,
    ask: &Ask<'_>,
    now: Millis,
) -> Result<LocalPlanOrderAnswer, FilesError> {
    let p = &held.1;
    let row = plan_to_change(store, folders, p, file)?;
    let bytes = bytes_of(folders, p, &row)?;
    let old = sha256_hex(&bytes);
    let text =
        std::str::from_utf8(&bytes).map_err(|_| refused(Code::WrongState, order::NOT_TEXT))?;

    let picked = match ask.plan() {
        Some(id) => Some(picked(store, folders, id)?),
        None => None,
    };
    let mut plans = plans_beside(store, folders, p, Some(&row.id))?;
    plans.push((row.clone(), Plan::of(p, &row.path, text)));
    // Another project's plan, or a file that is none: the rules say why it can't be.
    if let Some((project, file)) = &picked
        && !plans.iter().any(|(f, _)| f.id == file.id)
    {
        plans.push((file.clone(), Plan::read(folders, project, file)));
    }
    sort_as_listed(&mut plans);
    let at = |id: &str| plans.iter().position(|(f, _)| f.id == id);
    let this = at(&row.id).unwrap_or_default();
    let other = ask.plan().and_then(at);
    let facts: Vec<PlanFacts<'_>> = plans.iter().map(|(_, plan)| plan.facts()).collect();
    let before = order::plan_order(&facts, None);

    let answer = |text: &str, changed: bool, undo: Option<LocalFileRestore>| LocalPlanOrderAnswer {
        server_time: now.into(),
        order: of_file(p, &row, text),
        changed,
        undo,
    };
    let Some(new) = changed_text(text, ask, &before, &facts, this, other) else {
        return Ok(answer(text, false, None));
    };
    let lines = plan_lines::read(&plan_lines::lines(&new));
    if !ask.is_said_in(&lines) {
        return Err(refused(Code::BadInput, order::NOT_READ_BACK));
    }
    let chosen = other.filter(|_| ask.is_choice());
    order::may(&facts, None, this, &lines, chosen).map_err(|why| {
        let name = chosen.map(|plan| before.name(plan));
        refused(Code::WrongState, why.refusal(name.as_deref()))
    })?;

    check_size(new.len())?;
    let (path, by) = (row.path.as_str(), VersionSource::Folder);
    let (new_bytes, seen) = (new.as_bytes(), Some(old.as_str()));
    let written = write_locked(store, folders, held, path, new_bytes, seen, by, None, now)?;
    let versions = store.versions(&row.id)?;
    let was = versions.iter().find(|v| v.sha256.as_ref() == Some(&old));
    let undo = was.map(|v| LocalFileRestore {
        n: v.n,
        seen: written.disk_sha256,
    });
    Ok(answer(&new, true, undo))
}

/// The text with the change. `None`: the plan is as was asked already, also when its file says so
/// in other words.
fn changed_text(
    text: &str,
    ask: &Ask<'_>,
    before: &Order,
    facts: &[PlanFacts<'_>],
    this: usize,
    other: Option<usize>,
) -> Option<String> {
    let at = &before.placed[this];
    // Every text of the wait goes: one that stayed would still hold the plan.
    let texts_of = |is_it: &dyn Fn(&WaitToEnd) -> bool| {
        let mut waits = before.waits_to_end(this).into_iter();
        waits.find(is_it).map(|wait| wait.written)
    };
    let texts_with = |written: &str| texts_of(&|w| w.written.iter().any(|x| x == written));
    let to = |change: LineChange<'_>| plan_lines::change(text, change);
    match ask {
        Ask::WaitForPlan(_) => {
            let plan = other?;
            if at.waits.iter().any(|w| w.on == On::Plan(plan)) {
                return None;
            }
            to(LineChange::Wait(&Waited::Path(facts[plan].path.to_owned())))
        }
        Ask::WaitFor(what) => to(LineChange::Wait(what)),
        Ask::NoWaitForPlan(_) => {
            let plan = other?;
            to(LineChange::NoWait(&texts_of(&|w| w.plan == Some(plan))?))
        }
        Ask::NoWait(written) => to(LineChange::NoWait(&texts_with(written)?)),
        Ask::DidIt(written) => to(LineChange::DidIt(&texts_with(written)?)),
        Ask::PartOf(_) if at.whole == other => None,
        Ask::PartOf(_) => to(LineChange::PartOf(facts[other?].path)),
        Ask::NotPartOf => to(LineChange::NotPartOf),
        Ask::Done(day) => to(LineChange::Done(day)),
        Ask::NotDone => to(LineChange::NotDone),
    }
}

/// The row of the plan to change, or why its lines can't be written here.
fn plan_to_change(
    store: &mut Store,
    folders: &platform::Folders,
    p: &ProjectRow,
    id: &str,
) -> Result<FileRow, FilesError> {
    if p.read_only {
        return Err(refused(Code::NotAllowed, READ_ONLY_HERE));
    }
    ready_folder(store, p, &folder_of(folders, p))?;
    let gone = || refused(Code::NotFound, order::MOVED_OR_RENAMED);
    let row = found(store, id)?.filter(|f| f.project_id == p.id);
    let row = row.ok_or_else(gone)?;
    let wrong = |why| Err(refused(Code::WrongState, why));
    if row.conflict_of.is_some() || !pf::is_plan_path(&row.path) {
        return wrong(order::NOT_A_PLAN);
    }
    if row.sync == FileSync::Conflict {
        return wrong(IN_CONFLICT);
    }
    if !row.on_disk {
        let is_the_teams = row.presence.is_some() && !row.head_deleted;
        return match is_the_teams {
            true => wrong(order::NOT_ON_THIS_COMPUTER),
            false => Err(gone()),
        };
    }
    if row.plan_of_session.is_some() {
        return wrong(order::SAVED_BY_SESSION);
    }
    Ok(row)
}

/// The bytes of the plan's file, read once: the text and what the write compares with are of the
/// same moment.
fn bytes_of(
    folders: &platform::Folders,
    p: &ProjectRow,
    row: &FileRow,
) -> Result<Vec<u8>, FilesError> {
    let at = platform::long_path(&folder_of(folders, p).join(&row.path));
    let gone = |e: std::io::Error| match e.kind() {
        std::io::ErrorKind::NotFound => refused(Code::NotFound, order::MOVED_OR_RENAMED),
        _ => e.into(),
    };
    let meta = std::fs::symlink_metadata(&at).map_err(gone)?;
    if !meta.is_file() {
        let why = format!("{} isn't a plain file.", row.path);
        return Err(refused(Code::BadInput, why));
    }
    check_size(usize::try_from(meta.len()).unwrap_or(usize::MAX))?;
    std::fs::read(&at).map_err(gone)
}

/// The other plan that a change names, with its project: a file that is there, and not one of two
/// versions of another.
fn picked(
    store: &mut Store,
    folders: &platform::Folders,
    id: &str,
) -> Result<(ProjectRow, FileRow), FilesError> {
    if let Some(row) = found(store, id)?
        && row.on_disk
        && row.conflict_of.is_none()
    {
        let project = store.project(&row.project_id)?;
        let at = folder_of(folders, &project).join(&row.path);
        if platform::long_path(&at).symlink_metadata().is_ok() {
            return Ok((project, row));
        }
    }
    Err(refused(Code::NotFound, order::PICKED_IS_GONE))
}

fn found(store: &mut Store, id: &str) -> Result<Option<FileRow>, FilesError> {
    match store.file(id) {
        Ok(row) => Ok(Some(row)),
        Err(StoreError::Refused(r)) if r.code == Code::NotFound => Ok(None),
        Err(e) => Err(e.into()),
    }
}
