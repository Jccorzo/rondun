//! What follows from the plans' files alone: which plan a line means, what is done, what waits
//! and for what, and which lines may be written. No session is asked here.

use core::ops::Range;
use std::collections::{HashMap, HashSet};

use super::{
    BOX_PRIVATE, Missing, Note, ONE_LINE_ONLY, On, OpenWait, Order, Placed, Plan, PlanFacts, Ring,
    WhyNot, graph, small_first, without_front,
};
use crate::accents;
use crate::plan_lines::{
    Ignored, PAIRS, PlanLines, Waited, folder_and_path, from_the_top, is_the_owner, key_of,
    wait_as_written,
};
use crate::project_file::{Visibility, is_plan_path, visibility};

/// What the files say, for all plans of a list. `me` is the name of who reads, to know them by
/// `@name` in a file.
pub fn plan_order(plans: &[PlanFacts<'_>], me: Option<&str>) -> Order {
    let files = Files::of(plans);
    let (whole, parts) = wholes(&files);
    let mut made: Vec<Plan> = Vec::with_capacity(plans.len());
    for p in plans {
        made.push(Plan {
            project: p.project.to_owned(),
            title: without_front(p.title, p.project_name),
            short: String::new(),
            told_by: None,
            private: is_private(p.path),
            in_plans: is_plan_path(p.path),
            done: p.done,
            total: p.done + p.doing + p.left,
            by_parts: false,
            stays_done: false,
            ordered: false,
            on: Vec::new(),
            on_all: Vec::new(),
            ignored: Vec::new(),
        });
    }
    tell_apart(&mut made, plans, &whole);

    let placed = plans.iter().enumerate().map(|(i, p)| Placed {
        started: p.done + p.doing > 0,
        did: did_last(p.lines).map(|did| said(did, made[i].private)),
        whole: whole[i],
        note: whole[i].is_some()
            && made[i].total == 0
            && p.lines.done.is_none()
            && says_nothing_of_waits(p.lines),
        ..Placed::default()
    });
    let mut order = Order {
        placed: placed.collect(),
        plans: made,
    };
    for (at, parts) in order.placed.iter_mut().zip(parts) {
        at.parts = parts;
    }
    say_done(&mut order, plans);
    for (i, p) in plans.iter().enumerate() {
        add_waits(&mut order, i, &files, p.lines, me);
    }
    mark_rings(&mut order);

    let ordered: HashSet<&str> = plans
        .iter()
        .zip(&order.placed)
        .filter(|(_, at)| !at.done && (!at.waits.is_empty() || (at.says_order && !at.started)))
        .map(|(p, _)| p.project)
        .collect();
    for (plan, p) in order.plans.iter_mut().zip(plans) {
        plan.ordered = ordered.contains(p.project);
    }
    order
}

fn says_nothing_of_waits(lines: &PlanLines) -> bool {
    lines.waits.is_empty() && lines.nothing.is_none()
}

/// Finds what each plan is called in a sentence, so that no two of a project are called the same.
fn tell_apart(made: &mut [Plan], plans: &[PlanFacts<'_>], whole: &[Option<usize>]) {
    let mut titles: HashMap<(&str, &str), Vec<usize>> = HashMap::new();
    for (i, plan) in made.iter().enumerate() {
        let title = (plans[i].project, plan.title.as_str());
        titles.entry(title).or_default().push(i);
    }
    let mut told_by = vec![None; made.len()];
    for same in titles.values().filter(|same| same.len() > 1) {
        let mut files: HashMap<&str, usize> = HashMap::new();
        for i in same {
            *files.entry(name_of(plans[*i].path)).or_default() += 1;
        }
        for i in same {
            let file = name_of(plans[*i].path);
            let by = if files[file] > 1 {
                plans[*i].path
            } else {
                file
            };
            told_by[*i] = Some(by.to_owned());
        }
    }
    // A part without the name of its whole, and which titles are left of so much.
    let short = |(i, whole): (usize, &Option<usize>)| {
        whole.map(|whole| (whole, without_front(&made[i].title, &made[whole].title)))
    };
    let short: Vec<Option<(usize, String)>> = whole.iter().enumerate().map(short).collect();
    let mut left_of: HashMap<&(usize, String), HashSet<&str>> = HashMap::new();
    for (plan, short) in made.iter().zip(&short) {
        if let Some(short) = short {
            left_of.entry(short).or_default().insert(&plan.title);
        }
    }
    let short = short.iter().enumerate().map(|(i, short)| {
        let alone = short.as_ref().filter(|short| {
            left_of[short].len() == 1 && !titles.contains_key(&(plans[i].project, &short.1))
        });
        alone.map_or_else(|| made[i].title.clone(), |(_, short)| short.clone())
    });
    let short: Vec<String> = short.collect();
    for ((plan, short), told_by) in made.iter_mut().zip(short).zip(told_by) {
        (plan.short, plan.told_by) = (short, told_by);
    }
}

/// Whether the lines of `plan` may become `new`, for a change that a person asks for. `picked` is
/// the plan that was chosen, to wait for or to be the whole; `None` for every other change.
///
/// Asked with the lines as they would be, so that the picker, the change and the row can't say
/// different things about a circle. Only a choice is refused for a circle: who takes something
/// back may always do so, and what comes to light is shown. A change that would do nothing is
/// refused too, or the line after it would not be true.
pub fn may(
    plans: &[PlanFacts<'_>],
    me: Option<&str>,
    plan: usize,
    new: &PlanLines,
    picked: Option<usize>,
) -> Result<(), WhyNot> {
    let mut answers = may_each(plans, me, plan, [(new, picked)]);
    answers.pop().unwrap_or(Ok(()))
}

/// The answer of [`may`] for many changes of one plan, each by itself: a picker asks it of every
/// other plan. What is the same for all of them is worked out once.
pub fn may_each<'n>(
    plans: &[PlanFacts<'_>],
    me: Option<&str>,
    plan: usize,
    changes: impl IntoIterator<Item = (&'n PlanLines, Option<usize>)>,
) -> Vec<Result<(), WhyNot>> {
    let project = plans[plan].project;
    let here: Vec<usize> = (0..plans.len())
        .filter(|p| plans[*p].project == project)
        .collect();
    let here_at = |p: usize| here.partition_point(|h| *h < p);
    let facts: Vec<PlanFacts<'_>> = here.iter().map(|p| plans[*p]).collect();
    let among = Project::of(&facts, me, here_at(plan));
    let one = |(new, picked): (&PlanLines, Option<usize>)| {
        if let Some(to) = picked {
            if plans[to].project != project {
                return Err(WhyNot::OtherProject);
            }
            if !is_plan_path(plans[to].path) {
                return Err(WhyNot::NoPlan);
            }
        }
        among.may(new, picked.map(here_at))
    };
    changes.into_iter().map(one).collect()
}

/// Which plans of a project can matter to each other. A line finds a plan only by the name of its
/// file, so plans that are joined by no such name, not even over others, change nothing for each
/// other.
pub(super) struct Near {
    /// The number of the group that each file name belongs to.
    group: HashMap<String, usize>,
    /// The plans of each group.
    plans: HashMap<usize, Vec<usize>>,
}

impl Near {
    pub(super) fn of(plans: &[PlanFacts<'_>]) -> Near {
        // The names that go together, each with one above it; the top one gives the number.
        let mut number: HashMap<String, usize> = HashMap::new();
        let mut above: Vec<usize> = Vec::new();
        let mut at = |name: String, above: &mut Vec<usize>| {
            *number.entry(name).or_insert_with(|| {
                above.push(above.len());
                above.len() - 1
            })
        };
        fn top(above: &mut [usize], mut name: usize) -> usize {
            while above[name] != name {
                above[name] = above[above[name]];
                name = above[name];
            }
            name
        }
        let mut names = Vec::with_capacity(plans.len());
        for p in plans {
            let own = at(file_key(p.path), &mut above);
            for other in names_in(p.lines) {
                let other = at(other, &mut above);
                let (a, b) = (top(&mut above, own), top(&mut above, other));
                above[a] = b;
            }
            names.push(own);
        }
        let mut near = Near {
            group: HashMap::new(),
            plans: HashMap::new(),
        };
        for (plan, name) in names.into_iter().enumerate() {
            let group = top(&mut above, name);
            near.plans.entry(group).or_default().push(plan);
        }
        for (name, at) in number {
            near.group.insert(name, top(&mut above, at));
        }
        near
    }

    /// The plans that can matter when a plan with the file `path` gets these lines, in the order
    /// of the list.
    pub(super) fn to(&self, path: &str, new: &PlanLines) -> Vec<usize> {
        let names = names_in(new).chain([file_key(path)]);
        let groups: HashSet<usize> = names
            .filter_map(|name| self.group.get(&name).copied())
            .collect();
        let plans = groups.iter().filter_map(|group| self.plans.get(group));
        let mut plans: Vec<usize> = plans.flatten().copied().collect();
        plans.sort_unstable();
        plans
    }
}

/// The name of a file, as two paths to it have it both.
fn file_key(path: &str) -> String {
    let key = key_of(path);
    name_of(&key).to_owned()
}

/// The names of the files that lines wait for or are a part of.
fn names_in(lines: &PlanLines) -> impl Iterator<Item = String> + '_ {
    let waits = lines.waits.iter().filter_map(|w| match &w.what {
        Waited::Path(path) => Some(path),
        Waited::Owner(_) | Waited::Named { .. } | Waited::Words(_) => None,
    });
    waits.chain(&lines.part_of).map(|path| file_key(path))
}

/// The plans of one project, for questions about new lines of one of them.
pub(super) struct Project<'a> {
    files: Files<'a>,
    near: Near,
    before: Order,
    /// [`Order::circles`] of `before`.
    circles: HashSet<(usize, usize)>,
    me: Option<&'a str>,
    plan: usize,
}

impl<'a> Project<'a> {
    pub(super) fn of(facts: &'a [PlanFacts<'a>], me: Option<&'a str>, plan: usize) -> Project<'a> {
        let before = plan_order(facts, me);
        Project {
            files: Files::of(facts),
            near: Near::of(facts),
            circles: before.circles(),
            before,
            me,
            plan,
        }
    }

    fn may(&self, new: &PlanLines, picked: Option<usize>) -> Result<(), WhyNot> {
        let near = self.near.to(self.files.plans[self.plan].path, new);
        self.may_among(&near, new, picked)
    }

    /// [`may`], with the order after the change worked out for the plans `near` alone.
    pub(super) fn may_among(
        &self,
        near: &[usize],
        new: &PlanLines,
        picked: Option<usize>,
    ) -> Result<(), WhyNot> {
        let (plan, before) = (self.plan, &self.before);
        let old = self.files.plans[plan].lines;
        // Picked as the whole, or to wait for. When the lines stay as they are, what they say
        // already.
        let named_whole = self.files.whole_of(plan, new);
        let as_whole = new.part_of != old.part_of
            || new.waits == old.waits && picked.is_some() && named_whole == picked;
        if let Some(to) = picked {
            let (at, other) = (&before.placed[plan], &before.placed[to]);
            let why = if to == plan {
                Some(WhyNot::ThisPlan)
            } else if other.whole == Some(plan) {
                Some(WhyNot::PartOfThis)
            } else if at.whole == Some(to) {
                Some(WhyNot::ThisIsPartOfIt)
            } else if as_whole {
                if !at.parts.is_empty() {
                    Some(WhyNot::HasParts)
                } else {
                    other.whole.map(|_| WhyNot::IsPart)
                }
            } else if other.done {
                Some(WhyNot::Done)
            } else if let Some(whole) = other.whole.filter(|_| other.note) {
                Some(WhyNot::GoesWith(before.name(whole)))
            } else {
                let there = before.plans[plan].on.contains(&to);
                there.then_some(WhyNot::WaitsForIt)
            };
            // A shared plan may name a private one already, and still can't wait for it.
            let unseen = before.plans[to].private && !before.plans[plan].private;
            if let Some(why) = why.or(unseen.then_some(WhyNot::OnlyYou)) {
                return Err(why);
            }
        }
        if self.files.new_private_name(plan, new).is_some() {
            return Err(WhyNot::OnlyYou);
        }
        let had = |wait: &Waited| old.waits.iter().any(|w| w.what == *wait);
        let added: Vec<&Waited> = new.waits.iter().map(|w| &w.what).collect();
        let added: Vec<&Waited> = added.into_iter().filter(|w| !had(w)).collect();
        let nameless = added.iter().any(|w| matches!(w, Waited::Owner(_)));
        if nameless && !before.plans[plan].private {
            return Err(WhyNot::NoName);
        }
        if new.done != old.done && before.plans[plan].total > 0 {
            return Err(WhyNot::StepsSayDone);
        }

        let mut facts: Vec<PlanFacts<'_>> = near.iter().map(|p| self.files.plans[*p]).collect();
        let after_at = |p: usize| near.partition_point(|n| *n < p);
        facts[after_at(plan)].lines = new;
        let after = plan_order(&facts, self.me);
        let at = &after.placed[after_at(plan)];
        let whole = at.whole.map(|whole| near[whole]);
        if at.done {
            let its_whole = whole.filter(|_| at.note);
            if old.done.is_some() && new.done.is_none() {
                return Err(its_whole.map_or(WhyNot::PartsAreDone, |whole| {
                    WhyNot::GoesWith(before.name(whole))
                }));
            }
            if its_whole.is_some() && !before.placed[plan].done {
                return Err(WhyNot::Done);
            }
            let marked = old.done.is_none() && new.done.is_some();
            if !added.is_empty() || marked && before.placed[plan].done {
                return Err(WhyNot::ThisIsDone);
            }
        }
        let Some(to) = picked else { return Ok(()) };
        if as_whole && whole != picked {
            // Two plans that say they are parts of each other are nobody's part.
            let ring = named_whole == picked;
            return Err(if ring {
                WhyNot::PartOfThis
            } else {
                WhyNot::NoLine
            });
        }
        let waits_for = |to: &usize| near[*to];
        let mut on = after.plans[after_at(plan)].on.iter().map(waits_for);
        if !as_whole && !on.any(|on| on == to) {
            return Err(WhyNot::NoLine);
        }
        let ignores = after.plans.iter().zip(near).any(|(after, p)| {
            let mut ignored = after.ignored.iter().map(waits_for);
            ignored.any(|named| !before.plans[*p].ignored.contains(&named))
        });
        let mut circles = after.circles().into_iter();
        if ignores || circles.any(|(p, to)| !self.circles.contains(&(near[p], near[to]))) {
            // A whole that this plan waits for, and that doesn't wait for it.
            let only_this = as_whole && !before.leads(to)[plan];
            return Err(if only_this {
                WhyNot::WaitsForIt
            } else {
                WhyNot::WaitsForThis
            });
        }
        Ok(())
    }
}

/// Whether the lines `new` of a shared plan name a private one that its lines don't name yet, by a
/// path or by a file's name that only such a plan has. Everybody who gets the file would read it,
/// so nobody may write it: a person here, and an agent with a tool.
pub fn names_private(plans: &[PlanFacts<'_>], plan: usize, new: &PlanLines) -> bool {
    new_private_name(plans, plan, new).is_some()
}

/// The first name that [`names_private`] speaks of, to say it to who wrote it.
pub fn new_private_name(plans: &[PlanFacts<'_>], plan: usize, new: &PlanLines) -> Option<String> {
    Files::of(plans).new_private_name(plan, new)
}

// ---- Which plan a path means ----

fn is_private(path: &str) -> bool {
    visibility(path) == Visibility::Personal
}

fn name_of(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// What a path in a plan's lines means.
pub(super) enum Found {
    Plan(usize),
    /// So many plans have this file name.
    Several(usize),
    /// A shared plan names one that not everybody sees.
    Private,
    NotThere,
    /// It is no plan's path.
    Other,
}

/// The name of a private plan in a shared one.
struct PrivateName {
    path: String,
    key: String,
    /// It is one of this reader's own, on this computer.
    mine: bool,
}

/// The plans of a list by their paths. Paths are compared by [`key_of`].
pub(super) struct Files<'a> {
    plans: &'a [PlanFacts<'a>],
    by_path: HashMap<(&'a str, String), usize>,
    /// By the file's name alone.
    by_name: HashMap<(&'a str, String), Vec<usize>>,
}

impl<'a> Files<'a> {
    pub(super) fn of(plans: &'a [PlanFacts<'a>]) -> Files<'a> {
        let mut by_path = HashMap::new();
        let mut by_name: HashMap<_, Vec<usize>> = HashMap::new();
        for (i, p) in plans
            .iter()
            .enumerate()
            .filter(|(_, p)| is_plan_path(p.path))
        {
            let key = key_of(p.path);
            let name = name_of(&key).to_owned();
            by_name.entry((p.project, name)).or_default().push(i);
            by_path.entry((p.project, key)).or_insert(i);
        }
        Files {
            plans,
            by_path,
            by_name,
        }
    }

    /// What `path` means in the plan `from`. A shared plan finds only shared ones.
    pub(super) fn find(&self, from: usize, path: &str) -> Found {
        self.look(from, path, !is_private(self.plans[from].path))
    }

    /// The path from the top of the project of `from`. `None`: it leads into another project's
    /// folder.
    fn inside<'p>(&self, from: usize, path: &'p str) -> Option<&'p str> {
        let (folder, inside) = folder_and_path(path);
        let of = &self.plans[from];
        let ours = |f: &str| {
            [of.folder, of.project_name]
                .map(key_of)
                .contains(&key_of(f))
        };
        folder.is_none_or(ours).then_some(inside)
    }

    /// A path for a screen. Of one that leads through somebody's disk, or into another project,
    /// only the file's name.
    pub(super) fn for_a_screen(&self, from: usize, path: &str) -> String {
        let inside = self.inside(from, path);
        let of_a_disk = |p: &str| p.starts_with(['/', '~']) || p.as_bytes().get(1) == Some(&b':');
        let inside = inside.filter(|p| !of_a_disk(p));
        inside.unwrap_or_else(|| name_of(path)).to_owned()
    }

    fn look(&self, from: usize, path: &str, shared: bool) -> Found {
        let project = self.plans[from].project;
        let sees = |p: &usize| !shared || !is_private(self.plans[*p].path);
        let Some(path) = self.inside(from, path) else {
            return if shared && in_personal(&key_of(path)) {
                Found::Private
            } else {
                Found::NotThere
            };
        };
        let key = key_of(path);
        let at = |key: String| self.by_path.get(&(project, key)).copied().filter(sees);
        if let Some(plan) = at(key.clone()) {
            return Found::Plan(plan);
        }
        if shared && in_personal(&key) {
            return Found::Private;
        }
        if !shared {
            let other = match key.strip_prefix("personal/") {
                Some(rest) => rest.to_owned(),
                None => format!("personal/{key}"),
            };
            if let Some(plan) = at(other) {
                return Found::Plan(plan);
            }
        }
        if key.contains('/') {
            return if is_plan_path(&key) {
                Found::NotThere
            } else {
                Found::Other
            };
        }
        let same = self.by_name.get(&(project, key)).into_iter().flatten();
        let same: Vec<usize> = same.copied().filter(sees).collect();
        match same[..] {
            [] => Found::NotThere,
            [plan] => Found::Plan(plan),
            _ => Found::Several(same.len()),
        }
    }

    /// The plan that these lines of `plan` make its whole. Not the top one yet.
    pub(super) fn whole_of(&self, plan: usize, lines: &PlanLines) -> Option<usize> {
        match self.find(plan, lines.part_of.as_deref()?) {
            Found::Plan(whole) if whole != plan => Some(whole),
            _ => None,
        }
    }

    /// What a private plan would find by a path that the shared plan `from` can't follow.
    fn privately(&self, from: usize, path: &str) -> Found {
        match self.inside(from, path) {
            Some(path) => self.look(from, &from_personal(path), false),
            None => Found::NotThere,
        }
    }

    /// Whether such a path names a private plan that is on this computer.
    fn is_mine(&self, from: usize, path: &str) -> bool {
        match self.privately(from, path) {
            Found::Plan(plan) => is_private(self.plans[plan].path),
            Found::Several(_) => true,
            Found::Private | Found::NotThere | Found::Other => false,
        }
    }

    /// [`new_private_name`]
    fn new_private_name(&self, plan: usize, new: &PlanLines) -> Option<String> {
        if is_private(self.plans[plan].path) {
            return None;
        }
        let had = self.private_names(plan, self.plans[plan].lines);
        let had: HashSet<String> = had.map(|n| n.key).collect();
        let mut names = self.private_names(plan, new);
        let name = names.find(|n| !had.contains(&n.key))?;
        Some(self.for_a_screen(plan, &name.path))
    }

    /// The private plans that the lines of a shared plan name: by a path, by a file's name that
    /// only a private plan of this reader has, or by a path in somebody's words.
    fn private_names<'l>(
        &'l self,
        plan: usize,
        lines: &'l PlanLines,
    ) -> impl Iterator<Item = PrivateName> + 'l {
        let mut paths: Vec<String> = Vec::new();
        let mut words: Vec<&str> = did_last(lines).into_iter().collect();
        paths.extend(lines.part_of.clone());
        for wait in &lines.waits {
            match &wait.what {
                Waited::Path(path) => paths.push(path.clone()),
                Waited::Owner(what) | Waited::Named { what, .. } => words.push(what),
                Waited::Words(text) => words.push(text),
            }
        }
        words.extend(lines.ignored.iter().map(|ignored| match ignored {
            Ignored::PartOf(text) | Ignored::Done(text) => text.as_str(),
        }));
        let in_words = words.into_iter().flat_map(|w| without_private(w).1);
        paths.into_iter().chain(in_words).filter_map(move |path| {
            let mine = self.is_mine(plan, &path);
            let named = match self.look(plan, &path, true) {
                Found::Private => true,
                Found::NotThere => mine,
                Found::Plan(_) | Found::Several(_) | Found::Other => false,
            };
            named.then(|| PrivateName {
                key: from_personal(&path),
                path,
                mine,
            })
        })
    }
}

/// What a person did last.
fn did_last(lines: &PlanLines) -> Option<&str> {
    lines.nothing.as_ref()?.did.as_deref()
}

/// Somebody's words for a screen.
fn said(words: &str, private: bool) -> String {
    if private {
        words.to_owned()
    } else {
        without_private(words).0
    }
}

/// Somebody's words in a shared plan, with "a private plan" in the place of each path that goes
/// through a folder `personal`, and these paths.
fn without_private(words: &str) -> (String, Vec<String>) {
    // Lower case letters of ASCII only, so that every byte keeps its place.
    let lower = words.to_ascii_lowercase();
    let (mut out, mut paths) = (String::new(), Vec::new());
    let mut from = 0;
    for at in personal_folders(&lower) {
        if at < from {
            continue;
        }
        if let Some(path) = private_path(&lower, from, at) {
            out.push_str(&words[from..path.start]);
            out.push_str(&small_first(BOX_PRIVATE));
            from = path.end;
            paths.push(from_the_top(&words[path]));
        }
    }
    out.push_str(&words[from..]);
    (out, paths)
}

const PERSONAL: &str = "personal";

/// What stands between two folders of a path, also as an address writes it.
const SEPARATORS: [&str; 4] = ["/", "\\", "%2f", "%5c"];

/// Where each folder `personal` begins in a text in small letters. Any sign may stand before it,
/// but `impersonal/` and `non-personal/` are other words.
fn personal_folders(lower: &str) -> impl Iterator<Item = usize> + '_ {
    let all = lower.match_indices(PERSONAL).map(|(at, _)| at);
    all.filter(|at| {
        let (before, behind) = (&lower[..*at], &lower[at + PERSONAL.len()..]);
        let joined = before.strip_suffix(['-', '_']).unwrap_or(before);
        SEPARATORS.iter().any(|s| behind.starts_with(s))
            && (SEPARATORS.iter().any(|s| before.ends_with(s))
                || !joined.ends_with(char::is_alphanumeric))
    })
}

/// Whether a folder of this path is called `personal`.
fn in_personal(key: &str) -> bool {
    personal_folders(key).next().is_some()
}

/// What makes a path the same: of one through a folder `personal`, from there on.
fn from_personal(path: &str) -> String {
    let mut key = key_of(path);
    let at = personal_folders(&key).next();
    key.split_off(at.unwrap_or(0))
}

fn ends_path(c: char) -> bool {
    c.is_whitespace() || "`\"“”„‘«»<>()[],;|*".contains(c)
}

/// Where the first file of plans in `lower` ends, if one is named there.
fn md_end(lower: &str) -> Option<usize> {
    let mut ends = lower.match_indices(".md").map(|(at, md)| at + md.len());
    ends.find(|end| !lower[*end..].starts_with(char::is_alphanumeric))
}

/// The path that goes through the folder `personal` at `at`, in a text in small letters that is
/// read from `from` on. `None` when it is only a word with a stroke, as in "the personal/business
/// split": a path has more folders, ends in a file, or comes from the top of a disk.
fn private_path(lower: &str, from: usize, at: usize) -> Option<Range<usize>> {
    let sign_before = lower[from..at].char_indices().rfind(|(_, c)| ends_path(*c));
    let start = sign_before.map_or(from, |(sign, c)| from + sign + c.len_utf8());
    let front = &lower[start..at];
    let word = &lower[at..];
    let word = &word[..word.find(ends_path).unwrap_or(word.len())];

    // In quotes everything up to the closing sign can be its name.
    let closed_by = match sign_before {
        Some((_, sign)) if front.is_empty() => {
            PAIRS.iter().find_map(|p| (p.0 == sign).then_some(p.1))
        }
        _ => None,
    };
    let quoted = closed_by.and_then(|close| {
        let open = &lower[at..];
        let inside = &open[..open.find([sign_before?.1, close])?];
        let file = inside.trim_end();
        (inside.len() > word.len() && file.ends_with(".md")).then_some(file.len())
    });

    let word = word.trim_end_matches(|c: char| !c.is_alphanumeric());
    let has = |text: &str| SEPARATORS.iter().any(|s| text.contains(s));
    let long = quoted.or_else(|| {
        let name = &word[PERSONAL.len()..];
        let name = SEPARATORS.iter().find_map(|s| name.strip_prefix(s));
        let name = name.unwrap_or_default();
        let is_file = name.rsplit_once('.').is_some_and(|(name, ending)| {
            !name.is_empty() && ending.len() < 6 && ending.contains(|c: char| c.is_alphabetic())
        });
        let of_a_disk = front.starts_with(['/', '\\', '~', '.', ':'])
            || front.get(1..2) == Some(":")
            || SEPARATORS
                .iter()
                .map(|s| front.matches(s).count())
                .sum::<usize>()
                > 1;
        if !(is_file || of_a_disk || has(name)) {
            return None;
        }
        if let Some(end) = md_end(word) {
            return Some(end);
        }
        // `personal/plans/two words.md`: up to the sign that ends a part of a sentence.
        let rest = &lower[at + word.len()..];
        let stops = |c: char| (ends_path(c) && !c.is_whitespace()) || "/\\:\n".contains(c);
        let rest = &rest[..rest.find(stops).unwrap_or(rest.len())];
        let rest = &rest[..rest.find(". ").unwrap_or(rest.len())];
        Some(word.len() + md_end(rest).unwrap_or(0))
    })?;
    let start = if has(front) {
        start
    } else {
        at - usize::from(front.ends_with('@'))
    };
    Some(start..at + long)
}

// ---- Wholes, done, waits ----

/// The top plan that each plan is a part of, and the parts of each. Plans that are parts of each
/// other are nobody's part.
fn wholes(files: &Files<'_>) -> (Vec<Option<usize>>, Vec<Vec<usize>>) {
    let plans = files.plans;
    let mut up: Vec<Option<usize>> = plans
        .iter()
        .enumerate()
        .map(|(i, p)| files.whole_of(i, p.lines))
        .collect();
    let next: Vec<Vec<usize>> = up.iter().map(|w| w.iter().copied().collect()).collect();
    let circle = graph::circles(&next);
    let mut members = vec![0; plans.len()];
    circle.iter().for_each(|c| members[*c] += 1);
    let mut parts = vec![Vec::new(); plans.len()];
    for plan in graph::last_first(&circle) {
        if members[circle[plan]] > 1 {
            up[plan] = None;
        }
        if let Some(whole) = up[plan] {
            let top = up[whole].unwrap_or(whole);
            up[plan] = Some(top);
            parts[top].push(plan);
        }
    }
    parts.iter_mut().for_each(|p| p.sort_unstable());
    (up, parts)
}

/// Says of each plan whether it is done: by its steps, else by its line, else by its parts. A
/// note is done with its whole.
fn say_done(order: &mut Order, plans: &[PlanFacts<'_>]) {
    let own: Vec<bool> = plans
        .iter()
        .map(|p| match p.done + p.doing + p.left {
            0 => p.lines.done.is_some(),
            total => p.done == total,
        })
        .collect();
    for i in 0..plans.len() {
        let parts: Vec<usize> = order.real_parts(i).collect();
        let without_steps = order.plans[i].total == 0;
        let by_hand = plans[i].lines.done.clone().filter(|_| without_steps);
        let by_parts = without_steps && by_hand.is_none() && !parts.is_empty();
        let parts_done = !parts.is_empty() && parts.iter().all(|p| own[*p]);
        order.plans[i].by_parts = by_parts;
        order.plans[i].stays_done = by_hand.is_some() && parts_done;
        order.placed[i].by_hand = by_hand;
        order.placed[i].done = if by_parts { parts_done } else { own[i] };
    }
    for (i, p) in plans.iter().enumerate() {
        let Some(whole) = order.placed[i].whole else {
            continue;
        };
        let done = order.placed[whole].done;
        if order.placed[i].note {
            order.placed[i].done = done;
        } else if order.placed[i].by_hand.is_some() && says_nothing_of_waits(p.lines) {
            order.plans[i].stays_done = done;
        }
    }
}

/// Reads what a plan waits for from its lines: what is open, over, not there, and the lines that
/// count for nothing.
fn add_waits(order: &mut Order, i: usize, files: &Files<'_>, lines: &PlanLines, me: Option<&str>) {
    /// What makes two items one wait. Private plans are told apart by their paths, which nobody
    /// is shown.
    #[derive(PartialEq, Eq, Hash)]
    enum Same {
        Path(String),
        What(On),
    }
    let private = order.plans[i].private;
    let whole = order.placed[i].whole;
    let (mut waits, mut missing): (Vec<OpenWait>, Vec<Missing>) = (Vec::new(), Vec::new());
    let (mut over, mut notes) = (Vec::new(), Vec::new());
    let mut ignored = Vec::new();
    // Who waits for a note waits for its whole.
    let meant = |named: usize| {
        let whole = order.placed[named].whole;
        whole.filter(|_| order.placed[named].note).unwrap_or(named)
    };
    // Where each of them stands in its list.
    let mut seen: HashMap<Same, usize> = HashMap::new();
    let mut note = |note: Note| {
        if !notes.contains(&note) {
            notes.push(note);
        }
    };
    for wait in &lines.waits {
        let written = wait.written.clone();
        let mut own = None;
        let (on, same) = if let Waited::Path(path) = &wait.what {
            let same = Same::Path(key_of(files.inside(i, path).unwrap_or(path)));
            match files.find(i, path) {
                Found::Plan(to) if to == i => {
                    note(Note::Itself);
                    continue;
                }
                Found::Plan(named) => {
                    let to = meant(named);
                    if to == i || whole == Some(to) || order.placed[to].whole == Some(i) {
                        note(Note::WholeAndPart);
                        ignored.push(named);
                        continue;
                    }
                    let same = Same::What(On::Plan(to));
                    if order.placed[to].done {
                        if seen.insert(same, over.len()).is_none() {
                            over.push(to);
                        }
                        continue;
                    }
                    (On::Plan(to), same)
                }
                Found::Several(count) => {
                    let name = path.clone();
                    (On::Several { name, count }, same)
                }
                Found::Private => {
                    if let Found::Plan(named) = files.privately(i, path) {
                        let to = meant(named);
                        let other = &order.placed[to];
                        let holds = order.plans[to].private && !other.done;
                        own = (holds && other.whole != Some(i)).then_some(to);
                    }
                    let mine = files.is_mine(i, path);
                    (On::Private { who: None, mine }, same)
                }
                Found::NotThere => {
                    let at = *seen.entry(same).or_insert_with(|| {
                        missing.push(Missing {
                            written: Vec::new(),
                            path: files.for_a_screen(i, path),
                        });
                        missing.len() - 1
                    });
                    missing[at].written.push(written);
                    continue;
                }
                Found::Other => (On::Words(files.for_a_screen(i, path)), same),
            }
        } else {
            let on = no_path(&wait.what, private, me);
            (on.clone(), Same::What(on))
        };
        let at = *seen.entry(same).or_insert_with(|| {
            waits.push(OpenWait {
                written: Vec::new(),
                on,
                ring: None,
                private: own,
            });
            waits.len() - 1
        });
        waits[at].written.push(written);
    }
    if !private && files.private_names(i, lines).any(|n| n.mine) {
        note(Note::NamesPrivate);
    }
    let at = &mut order.placed[i];
    let nothing = lines.nothing.is_some();
    at.says_order = nothing || !(waits.is_empty() && over.is_empty() && missing.is_empty());
    if at.done {
        waits.clear();
    }
    let plan = &mut order.plans[i];
    plan.on = waits.iter().filter_map(OpenWait::plan).collect();
    plan.on_all = waits.iter().filter_map(OpenWait::leads_to).collect();
    plan.ignored = ignored;
    (at.waits, at.over, at.missing, at.notes) = (waits, over, missing, notes);
}

/// What holds a plan that waits for a person or for words.
fn no_path(what: &Waited, private: bool, me: Option<&str>) -> On {
    match what {
        Waited::Owner(what) if private => On::You(what.clone()),
        // `@ana: a private plan`, in exactly these words.
        Waited::Named { who, what } if what.eq_ignore_ascii_case(BOX_PRIVATE) => On::Private {
            who: Some(who.clone()),
            mine: false,
        },
        Waited::Named { who, what } if is_me(who, me) => On::You(said(what, private)),
        Waited::Named { who, what } => On::Person {
            who: who.clone(),
            what: said(what, private),
        },
        // In a shared plan nobody knows who the owner is, so that is words too.
        Waited::Owner(_) | Waited::Words(_) | Waited::Path(_) => {
            On::Words(said(&wait_as_written(what), private))
        }
    }
}

/// Whether `@name` in a file is the reader: by the first name or by the whole one, by its letters
/// and digits only, also without their accents.
fn is_me(who: &str, me: Option<&str>) -> bool {
    let plain = |name: &str| -> String {
        let mut name = accents::left_out(&name.to_lowercase());
        name.retain(char::is_alphanumeric);
        name
    };
    let who = plain(who);
    let me = me.unwrap_or_default();
    let first = me.split_whitespace().next().unwrap_or_default();
    !who.is_empty() && (who == plain(first) || who == plain(me))
}

/// How a line names a person: `@Ana`, or `@Ana-Garcia` where `@Ana` would be one more of the team
/// too, without any sign that ends a name in a line. `team`: the names of all people in it, this
/// one among them; `None` when nobody knows them. `None`: nothing is left of the name.
pub fn person_as_written(name: &str, team: Option<&[&str]>) -> Option<String> {
    let words = name.split_whitespace().map(|word| {
        let mut word = word.to_owned();
        word.retain(|c| c.is_alphanumeric() || matches!(c, '-' | '\''));
        word
    });
    let words: Vec<String> = words.filter(|w| !w.is_empty()).collect();
    let first = format!("@{}", words.first()?);
    let only_one = team.is_some_and(|team| {
        let so_called = team.iter().filter(|other| is_me(&first, Some(other)));
        so_called.count() < 2
    });
    Some(match only_one && !is_the_owner(&first) {
        true => first,
        false => format!("@{}", words.join("-")),
    })
}

/// The longest text of what a person does, as [`ONE_LINE_ONLY`] says it.
const WHAT_MAX: usize = 200;

/// What a person does, as a line says it. Without `who` it is the person whose plan it is. The
/// error is the sentence that says why it can't be written.
pub fn person_does(who: Option<&str>, what: &str) -> Result<Waited, &'static str> {
    let what = what.trim().to_owned();
    if what.is_empty() || what.chars().count() > WHAT_MAX || what.contains(char::is_control) {
        return Err(ONE_LINE_ONLY);
    }
    Ok(match who {
        Some(who) => Waited::Named {
            who: who.trim().to_owned(),
            what,
        },
        None => Waited::Owner(what),
    })
}

// ---- Circles ----

/// Marks each wait that leads back to its own plan, or only to a part of it.
///
/// A plan that is not done needs the plans it waits for and those its whole waits for, until one
/// of its steps is ticked (for the whole's waits: or one of the whole's); and a whole that is
/// done by its parts needs the open ones. A circle over a private plan is one for the reader who has
/// that plan, and for nobody else.
fn mark_rings(order: &mut Order) {
    let placed = &order.placed;
    let open_waits = |i: usize| -> &[usize] {
        let holds = !placed[i].done && !placed[i].started;
        if holds { &order.plans[i].on_all } else { &[] }
    };
    let needs: Vec<Vec<usize>> = placed
        .iter()
        .enumerate()
        .map(|(i, at)| {
            let mut needs = open_waits(i).to_vec();
            if at.done {
                return needs;
            }
            if let Some(whole) = at.whole.filter(|_| !at.started) {
                needs.extend(open_waits(whole));
            }
            if order.plans[i].by_parts {
                needs.extend(order.real_parts(i).filter(|p| !placed[*p].done));
            }
            needs
        })
        .collect();
    let circle = graph::circles(&needs);
    let mut rings: Vec<(usize, Vec<Option<Ring>>)> = Vec::new();
    for (i, at) in placed.iter().enumerate() {
        if open_waits(i).is_empty() {
            continue;
        }
        // A part that has not begun waits for what its whole waits for, so it stands in the same
        // circle. One that has begun goes on, and whoever waits for it comes after it.
        let held = at.parts.iter().filter(|p| !placed[**p].done);
        let held = held.filter(|p| !placed[**p].started);
        let held: HashSet<usize> = held.map(|p| circle[*p]).collect();
        let ring = |wait: &OpenWait| {
            let to = wait.leads_to()?;
            if circle[to] == circle[i] {
                Some(Ring::ThisOne)
            } else if held.contains(&circle[to]) {
                Some(Ring::APartOfIt)
            } else {
                None
            }
        };
        rings.push((i, at.waits.iter().map(ring).collect()));
    }
    for (i, rings) in rings {
        for (wait, ring) in order.placed[i].waits.iter_mut().zip(rings) {
            wait.ring = ring;
        }
    }
}

impl Order {
    /// The parts that say whether a whole without steps is done: no note, and in a shared plan no
    /// private one, or two people would read two answers.
    pub(super) fn real_parts(&self, whole: usize) -> impl Iterator<Item = usize> + '_ {
        let shared = !self.plans[whole].private;
        let parts = self.placed[whole].parts.iter().copied();
        parts.filter(move |p| !self.placed[*p].note && !(shared && self.plans[*p].private))
    }

    /// What each open plan waits for in the end, also when it has begun: its own waits, those of
    /// its whole, and its open parts.
    pub(super) fn waits_in_the_end(&self) -> Vec<Vec<usize>> {
        let plans = self.placed.iter().enumerate().map(|(i, at)| {
            if at.done {
                return Vec::new();
            }
            let mut on = self.plans[i].on_all.clone();
            on.extend(at.whole.iter().flat_map(|w| &self.plans[*w].on_all));
            on.extend(at.parts.iter().filter(|p| !self.placed[**p].done));
            on
        });
        plans.collect()
    }

    /// The waits that close a circle: the plan that waits, and the one it names.
    pub(super) fn circles(&self) -> HashSet<(usize, usize)> {
        let of = |(plan, at): (usize, &Placed)| -> Vec<(usize, usize)> {
            let ringed = at.waits.iter().filter(|w| w.ring.is_some());
            ringed.filter_map(|w| Some((plan, w.leads_to()?))).collect()
        };
        self.placed.iter().enumerate().flat_map(of).collect()
    }

    /// Which plans this one waits for in the end.
    fn leads(&self, plan: usize) -> Vec<bool> {
        graph::led_to(&self.waits_in_the_end(), [plan])
    }
}
