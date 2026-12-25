//! The plans of the fake core: files in memory. A change of the lines about order goes through
//! the same rules as in the real core ([`rules::plan_lines`], [`rules::plan_order`]); only the
//! disk is missing.

use std::cmp::Reverse;

use api::local::{
    LocalPlanOrder, LocalPlanOrderAnswer, LocalPlanOrderChange, LocalPlanView, LocalPlans,
    PlanSummary,
};
use api::project::{LocalFileRestore, LocalFileView, ProjectRef};
use api::requests::One;
use api::{ProjectFileId, ProjectId, Time};
use rules::plan_lines::{self, LineChange, PlanLines, Waited};
use rules::plan_order::{self as order, On, PlanChange, PlanFacts, WaitToEnd};
use rules::project_file::{self as pf, PlanCounts};
use rules::{ClosedList, Code};
use serde::de::DeserializeOwned;
use serde_json::Value;

use super::{FakeCore, State, ok, refuse};

/// The longest text of what a person does, as [`order::ONE_LINE_ONLY`] says it.
const WHAT_MAX: usize = 200;

/// How the next change of a plan's lines fails.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OrderFailure {
    /// An editor wrote the file at the same time, twice: `409 stale`.
    Changed,
    /// The disk refuses the write.
    NotWritten,
}

/// One plan's file. Its title, its steps and its lines are read from its text.
pub(super) struct PlanFile {
    id: ProjectFileId,
    project: ProjectRef,
    path: String,
    /// Every content it had, the first one first: the number of a version is its place, from 1.
    versions: Vec<String>,
    /// Else somebody took the file away. Its versions stay.
    on_disk: bool,
    saved_by_session: bool,
    changed_at: Time,
}

/// What a plan's text says.
struct Read {
    title: String,
    counts: PlanCounts,
    lines: PlanLines,
}

/// A refusal: its code and its sentence.
type Refused = (Code, String);

impl FakeCore {
    /// Puts a plan in a project (its id and its name). For a file that is there already it is
    /// what an editor or a rename does: another text, or another path.
    pub fn put_plan(
        &self,
        project: (&str, &str),
        file: &str,
        path: &str,
        text: &str,
        changed_at: Time,
    ) {
        let mut s = self.state();
        if let Some(plan) = s.plans.iter_mut().find(|p| p.id.as_str() == file) {
            path.clone_into(&mut plan.path);
            // The same bytes again are no new version.
            if plan.text() != text {
                plan.versions.push(text.to_owned());
            }
            plan.on_disk = true;
            plan.changed_at = changed_at;
            return;
        }
        s.plans.push(PlanFile {
            id: ProjectFileId::new(file),
            project: ProjectRef {
                id: ProjectId::new(project.0),
                name: project.1.to_owned(),
            },
            path: path.to_owned(),
            versions: vec![text.to_owned()],
            on_disk: true,
            saved_by_session: false,
            changed_at,
        });
    }

    /// Takes a plan's file away.
    pub fn remove_plan(&self, file: &str) {
        let mut s = self.state();
        let plan = s.plans.iter_mut().find(|p| p.id.as_str() == file);
        plan.expect("a plan of this fake core").on_disk = false;
    }

    /// From now on a session saves this plan by itself.
    pub fn session_saves_plan(&self, file: &str) {
        let mut s = self.state();
        let plan = s.plans.iter_mut().find(|p| p.id.as_str() == file);
        plan.expect("a plan of this fake core").saved_by_session = true;
    }

    /// The text of a plan as it is now.
    pub fn plan_text(&self, file: &str) -> String {
        let s = self.state();
        let plan = s.plans.iter().find(|p| p.id.as_str() == file);
        plan.expect("a plan of this fake core").text().to_owned()
    }

    /// Makes the next change of a plan's lines fail this way.
    pub fn fail_next_order(&self, how: OrderFailure) {
        self.state().fail_next_order = Some(how);
    }
}

impl PlanFile {
    fn text(&self) -> &str {
        self.versions.last().map_or("", String::as_str)
    }

    /// The hash of what is on the disk. `None`: no file.
    fn sha256(&self) -> Option<String> {
        let sha = || crate::server::sha_hex(self.text().as_bytes());
        self.on_disk.then(sha)
    }

    fn read(&self) -> Read {
        Read {
            title: pf::plan_title(&self.path, Some(self.text())),
            counts: pf::parse_plan_steps(self.text()).counts(),
            lines: plan_lines::read(&plan_lines::lines(self.text())),
        }
    }

    fn facts<'a>(&'a self, read: &'a Read) -> PlanFacts<'a> {
        PlanFacts {
            project: self.project.id.as_str(),
            project_name: &self.project.name,
            folder: &self.project.name,
            path: &self.path,
            title: &read.title,
            done: read.counts.done,
            doing: read.counts.in_progress,
            left: read.counts.pending,
            lines: &read.lines,
        }
    }

    fn order(&self) -> LocalPlanOrder {
        LocalPlanOrder {
            lines: plan_lines::lines(self.text()),
            folder: self.project.name.clone(),
            saved_by_session: self.saved_by_session,
        }
    }

    fn view(&self) -> LocalPlanView {
        let read = self.read();
        LocalPlanView {
            project: self.project.clone(),
            file: self.id.clone(),
            path: self.path.clone(),
            title: read.title,
            visibility: pf::visibility(&self.path).into(),
            approved: None,
            summary: PlanSummary {
                done: read.counts.done,
                in_progress: read.counts.in_progress,
                pending: read.counts.pending,
                dropped: read.counts.dropped,
                current_step: read.counts.current_step,
            },
            session: None,
            agents: Vec::new(),
            turns: Vec::new(),
            order: Some(self.order()),
            changed_at: self.changed_at,
        }
    }
}

/// `local_plans`: the plan changed last first. A file that is no plan is left out: the real core
/// lists one only while a session works from it.
pub(super) fn list(s: &State) -> (u16, Value) {
    let plans = newest_first(&s.plans).into_iter();
    ok(&LocalPlans {
        server_time: s.now,
        plans: plans
            .filter(|p| p.saved_by_session || pf::is_plan_path(&p.path))
            .map(PlanFile::view)
            .collect(),
    })
}

/// `local_project_file_order`: one change of the lines about order in a plan's file.
pub(super) fn change(s: &mut State, project: &str, file: &str, body: Value) -> (u16, Value) {
    let answer = parsed(body).and_then(|body| changed(s, project, file, &body));
    match answer {
        Ok(answer) => ok(&answer),
        Err((code, why)) => refuse(code, &why, None),
    }
}

/// `local_project_file_restore`, for a plan: an old content becomes a new version, if the file is
/// still as the person saw it.
pub(super) fn restore(s: &mut State, project: &str, file: &str, body: Value) -> (u16, Value) {
    let answer = parsed(body).and_then(|body| restored(s, project, file, &body));
    match answer {
        Ok(view) => ok(&One {
            server_time: s.now,
            view,
        }),
        Err((code, why)) => refuse(code, &why, None),
    }
}

fn parsed<T: DeserializeOwned>(body: Value) -> Result<T, Refused> {
    serde_json::from_value(body).map_err(|e| {
        let why = format!("The request's body doesn't fit: {e}");
        (Code::BadInput, why)
    })
}

/// Whether a request says what its change needs, and no more.
fn fits(body: &LocalPlanOrderChange) -> bool {
    let has = [
        body.plan.is_some(),
        body.written.is_some(),
        body.who.is_some(),
        body.what.is_some(),
        body.day.is_some(),
    ];
    let plan = [true, false, false, false, false];
    let written = [false, true, false, false, false];
    match body.change.0 {
        PlanChange::WaitFor => has == plan || matches!(has, [false, false, _, true, false]),
        PlanChange::NoWait => has == plan || has == written,
        PlanChange::DidIt => has == written,
        PlanChange::PartOf => has == plan,
        PlanChange::Done => has == [false, false, false, false, true],
        PlanChange::NotPartOf | PlanChange::NotDone => has == [false; 5],
    }
}

/// The plans that are on the disk.
fn newest_first(plans: &[PlanFile]) -> Vec<&PlanFile> {
    let mut plans: Vec<&PlanFile> = plans.iter().filter(|p| p.on_disk).collect();
    plans.sort_by_key(|p| {
        (
            Reverse(p.changed_at),
            p.project.name.clone(),
            p.path.clone(),
        )
    });
    plans
}

fn changed(
    s: &mut State,
    project: &str,
    file: &str,
    body: &LocalPlanOrderChange,
) -> Result<LocalPlanOrderAnswer, Refused> {
    let refused = |code, why: &str| (code, why.to_owned());
    if !fits(body) {
        let change = body.change.0;
        let why = format!("The request's body doesn't fit the change {change}.");
        return Err((Code::BadInput, why));
    }
    let does = match &body.what {
        Some(what) => Some(does(body.who.as_deref(), what)?),
        None => None,
    };
    let plans = newest_first(&s.plans);
    let at = |id: &str| plans.iter().position(|p| p.id.as_str() == id);
    let this = at(file).filter(|this| plans[*this].project.id.as_str() == project);
    let this = this.ok_or_else(|| refused(Code::NotFound, order::MOVED_OR_RENAMED))?;
    let plan = plans[this];
    if !pf::is_plan_path(&plan.path) {
        return Err(refused(Code::WrongState, order::NOT_A_PLAN));
    }
    if plan.saved_by_session {
        return Err(refused(Code::WrongState, order::SAVED_BY_SESSION));
    }
    let other = match &body.plan {
        Some(id) => {
            Some(at(id.as_str()).ok_or_else(|| refused(Code::NotFound, order::PICKED_IS_GONE))?)
        }
        None => None,
    };

    let read: Vec<Read> = plans.iter().map(|p| p.read()).collect();
    let facts: Vec<PlanFacts<'_>> = plans.iter().zip(&read).map(|(p, r)| p.facts(r)).collect();
    let before = order::plan_order(&facts, None);
    // Every text of a wait goes with it: one that stayed would still hold the plan.
    let texts_of = |is_it: &dyn Fn(&WaitToEnd) -> bool| {
        let mut waits = before.waits_to_end(this).into_iter();
        waits.find(is_it).map_or_else(Vec::new, |wait| wait.written)
    };
    let texts_with = |written: &str| texts_of(&|w| w.written.iter().any(|x| x == written));
    let to = |change: LineChange<'_>| plan_lines::change(plan.text(), change);
    let (written, day) = (body.written.as_deref(), body.day.as_deref());
    let new = match (body.change.0, other, written, &does, day) {
        (PlanChange::WaitFor, Some(other), ..) => {
            let mut waits = before.placed[this].waits.iter();
            match waits.any(|w| w.on == On::Plan(other)) {
                true => None,
                false => to(LineChange::Wait(&Waited::Path(plans[other].path.clone()))),
            }
        }
        (PlanChange::WaitFor, _, _, Some(does), _) => to(LineChange::Wait(does)),
        (PlanChange::NoWait, Some(other), ..) => {
            to(LineChange::NoWait(&texts_of(&|w| w.plan == Some(other))))
        }
        (PlanChange::NoWait, _, Some(written), ..) => to(LineChange::NoWait(&texts_with(written))),
        (PlanChange::DidIt, _, Some(written), ..) => to(LineChange::DidIt(&texts_with(written))),
        (PlanChange::PartOf, Some(other), ..) => match before.placed[this].whole == Some(other) {
            true => None,
            false => to(LineChange::PartOf(&plans[other].path)),
        },
        (PlanChange::NotPartOf, ..) => to(LineChange::NotPartOf),
        (PlanChange::Done, _, _, _, Some(day)) => to(LineChange::Done(day)),
        (PlanChange::NotDone, ..) => to(LineChange::NotDone),
        // The body fits its change.
        _ => None,
    };
    let now = s.now;
    let Some(new) = new else {
        return Ok(LocalPlanOrderAnswer {
            server_time: now,
            order: plan.order(),
            changed: false,
            undo: None,
        });
    };

    // The text is read again: a name or words may read as something else.
    let lines = plan_lines::read(&plan_lines::lines(&new));
    let says_so = match (&does, day) {
        (Some(does), _) => lines.waits.iter().any(|w| w.what == *does),
        (None, Some(day)) => lines.done.as_deref() == Some(day),
        (None, None) => true,
    };
    if !says_so {
        return Err(refused(Code::BadInput, order::NOT_READ_BACK));
    }
    // Only a choice is refused for what the other plan is.
    let is_choice = matches!(body.change.0, PlanChange::WaitFor | PlanChange::PartOf);
    let picked = other.filter(|_| is_choice);
    order::may(&facts, None, this, &lines, picked).map_err(|why| {
        let name = picked.map(|plan| before.name(plan));
        (Code::WrongState, why.refusal(name.as_deref()))
    })?;
    match s.fail_next_order.take() {
        Some(OrderFailure::Changed) => {
            return Err(refused(Code::Stale, Code::Stale.label()));
        }
        Some(OrderFailure::NotWritten) => {
            return Err(refused(Code::LocalStore, order::CANT_BE_WRITTEN));
        }
        None => {}
    }

    let id = plan.id.clone();
    let plan = s.plans.iter_mut().find(|p| p.id == id);
    let plan = plan.ok_or_else(|| refused(Code::NotFound, order::MOVED_OR_RENAMED))?;
    let n = plan.versions.len() as i64;
    plan.versions.push(new);
    plan.changed_at = now;
    Ok(LocalPlanOrderAnswer {
        server_time: now,
        order: plan.order(),
        changed: true,
        undo: Some(LocalFileRestore {
            n,
            seen: plan.sha256(),
        }),
    })
}

/// What a person does, as a line says it. Without `who` it is the person whose plan it is.
fn does(who: Option<&str>, what: &str) -> Result<Waited, Refused> {
    let what = what.trim().to_owned();
    if what.is_empty() || what.chars().count() > WHAT_MAX || what.contains(char::is_control) {
        return Err((Code::BadInput, order::ONE_LINE_ONLY.to_owned()));
    }
    Ok(match who {
        Some(who) => Waited::Named {
            who: who.trim().to_owned(),
            what,
        },
        None => Waited::Owner(what),
    })
}

fn restored(
    s: &mut State,
    project: &str,
    file: &str,
    body: &LocalFileRestore,
) -> Result<LocalFileView, Refused> {
    let now = s.now;
    let gone = |why: &str| (Code::NotFound, why.to_owned());
    let plan = s.plans.iter_mut().find(|p| p.id.as_str() == file);
    let plan = plan.ok_or_else(|| gone(Code::NotFound.label()))?;
    if plan.project.id.as_str() != project {
        return Err(gone("No such file in this project."));
    }
    let old = usize::try_from(body.n - 1).ok();
    let old = old.and_then(|at| plan.versions.get(at)).cloned();
    let old = old.ok_or_else(|| gone(&format!("No version {} of {}.", body.n, plan.path)))?;
    if body.seen != plan.sha256() {
        return Err((Code::Stale, Code::Stale.label().to_owned()));
    }
    plan.versions.push(old);
    plan.on_disk = true;
    plan.changed_at = now;
    let example = crate::example("local.project_files")["files"][0].clone();
    let example: LocalFileView = serde_json::from_value(example).expect("a file");
    Ok(LocalFileView {
        id: plan.id.clone(),
        path: plan.path.clone(),
        visibility: pf::visibility(&plan.path).into(),
        size: Some(plan.text().len() as i64),
        changed_at: now,
        seen: plan.sha256(),
        plan_of: None,
        ..example
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use api::examples::NOW;
    use api::routes::Method;
    use api::socket::SocketRequest;
    use serde_json::json;
    use std::sync::Arc;

    const ONLINE: &str = "# Order online\n\n- [x] Basket\n- [ ] Pay\n";
    const MAIL: &str =
        "# Send a mail when the order is ready\n\nWaits for: plans/online.md\n\nText.\n";
    const HOURS: &str = "# Opening hours on holidays\n";

    /// Two plans of a shop, one after the other, and a third one alone.
    fn shop() -> Arc<FakeCore> {
        let core = FakeCore::new();
        for (file, path, text) in [
            ("f1", "plans/online.md", ONLINE),
            ("f2", "plans/mail.md", MAIL),
            ("f3", "plans/hours.md", HOURS),
        ] {
            core.put_plan(("p1", "shop"), file, path, text, Time(NOW.0 - 60_000));
        }
        core
    }

    fn post(core: &FakeCore, file: &str, route: &str, body: Value) -> (u16, Value) {
        core.answer(&SocketRequest {
            id: 1,
            method: Method::Post,
            path: format!("/v0/local/projects/p1/files/{file}/{route}"),
            body: Some(body),
        })
    }

    fn refusal(answer: (u16, Value)) -> (u16, String) {
        let message = answer.1["error"]["message"].as_str();
        let message = message.unwrap_or_else(|| panic!("no refusal: {}", answer.1));
        (answer.0, message.to_owned())
    }

    #[test]
    fn a_change_is_written_and_undone() {
        let core = shop();
        let (status, answer) = post(
            &core,
            "f3",
            "order",
            json!({"change": "wait_for", "plan": "f1"}),
        );
        assert_eq!((status, &answer["changed"]), (200, &json!(true)));
        assert_eq!(
            answer["order"]["lines"],
            json!(["Waits for: plans/online.md"])
        );
        let changed = "# Opening hours on holidays\n\nWaits for: plans/online.md\n";
        assert_eq!(core.plan_text("f3"), changed);

        // The same again changes nothing.
        let (status, again) = post(
            &core,
            "f3",
            "order",
            json!({"change": "wait_for", "plan": "f1"}),
        );
        assert_eq!((status, &again["changed"]), (200, &json!(false)));
        assert_eq!(again.get("undo"), None);

        let (status, file) = post(&core, "f3", "restore", answer["undo"].clone());
        assert_eq!((status, &file["path"]), (200, &json!("plans/hours.md")));
        assert_eq!(core.plan_text("f3"), HOURS);
        // The file is not as it was after the change any more.
        let (status, _) = post(&core, "f3", "restore", answer["undo"].clone());
        assert_eq!(status, 409);
    }

    #[test]
    fn a_change_is_refused_with_the_words_of_the_rules() {
        let core = shop();
        let order = |file: &str, body: Value| refusal(post(&core, file, "order", body));
        core.put_plan(
            ("p1", "shop"),
            "f1",
            "plans/online.md",
            "# Order online\n",
            NOW,
        );
        let circle = "Send a mail when the order is ready: already waits for this one.";
        let wait = |plan: &str| json!({"change": "wait_for", "plan": plan});
        assert_eq!(order("f1", wait("f2")), (409, circle.into()));
        assert_eq!(order("f9", wait("f2")).1, order::MOVED_OR_RENAMED);
        assert_eq!(order("f1", wait("f9")).1, order::PICKED_IS_GONE);
        let words = |who: &str, what: &str| json!({"change": "wait_for", "who": who, "what": what});
        assert_eq!(order("f1", words("@Ana", " ")).1, order::ONE_LINE_ONLY);
        assert_eq!(
            order("f1", words("@Ana Garcia", "buy it")).1,
            order::NOT_READ_BACK
        );
        assert_eq!(order("f1", json!({"change": "part_of"})).0, 400);
        core.session_saves_plan("f1");
        assert_eq!(order("f1", wait("f3")).1, order::SAVED_BY_SESSION);

        core.fail_next_order(OrderFailure::NotWritten);
        assert_eq!(order("f3", wait("f1")).1, order::CANT_BE_WRITTEN);
        core.fail_next_order(OrderFailure::Changed);
        let (status, answer) = post(&core, "f3", "order", wait("f1"));
        assert_eq!((status, &answer["error"]["code"]), (409, &json!("stale")));
        assert_eq!(core.plan_text("f3"), HOURS);
    }

    #[test]
    fn a_wait_goes_by_one_of_its_texts_with_all_others() {
        let core = shop();
        let twice =
            "# Mail\n\nWaits for: plans/online.md, online.md\nWaits for: @luis: buy paper\n";
        core.put_plan(("p1", "shop"), "f2", "plans/mail.md", twice, NOW);
        let no_wait = |written: &str| json!({"change": "no_wait", "written": written});
        post(&core, "f2", "order", no_wait("online.md"));
        assert_eq!(
            core.plan_text("f2"),
            "# Mail\n\nWaits for: @luis: buy paper\n"
        );
        let did = json!({"change": "did_it", "written": "@luis: buy paper"});
        post(&core, "f2", "order", did);
        let left = "# Mail\n\nWaits for: nothing (done: buy paper)\n";
        assert_eq!(core.plan_text("f2"), left);
    }

    #[test]
    fn the_list_has_the_newest_plan_first() {
        let core = shop();
        core.put_plan(("p1", "shop"), "f3", "plans/holidays.md", HOURS, NOW);
        core.remove_plan("f2");
        let (_, list) = core.answer(&SocketRequest {
            id: 1,
            method: Method::Get,
            path: "/v0/local/plans".into(),
            body: None,
        });
        let list: LocalPlans = serde_json::from_value(list).unwrap();
        let plans: Vec<_> = list
            .plans
            .iter()
            .map(|p| (p.path.as_str(), p.summary.done))
            .collect();
        assert_eq!(plans, [("plans/holidays.md", 0), ("plans/online.md", 1)]);
        assert_eq!(list.plans[1].title, "Order online");
    }
}
