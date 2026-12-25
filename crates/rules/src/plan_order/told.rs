//! What an agent is told of the order in a plan's text that it saved.

use std::collections::{BTreeSet, HashSet};

use super::files::{Files, Found};
use super::shown::{Far, first_said, joined, names, waits_for_no_plan, waits_for_plans};
use super::*;
use crate::plan_lines::{Ignored, Waited, in_other_words, key_of, lines, out_of_place, read};
use crate::project_file::is_plan_path;

/// One sentence for each thing that the text `is` says new, says no longer, or says in a way that
/// counts for nothing. None when its lines say what those of `was` said, but for the name of a
/// private plan in a shared one: that is told each time. It never says that a plan can begin:
/// nobody here knows that.
///
/// `plans[plan]` has the lines of `is`. Of one kind there are at most two sentences and a number.
pub fn told(plans: &[PlanFacts<'_>], plan: usize, was: &str, is: &str) -> Vec<String> {
    let (old, new) = (read(&lines(was)), plans[plan].lines);
    let mut facts = plans.to_vec();
    facts[plan].lines = &old;
    let (before, after) = (plan_order(&facts, None), plan_order(plans, None));
    let at = &after.placed[plan];
    let mut out = Told::default();
    if old != *new {
        let change = Change {
            files: Files::of(plans),
            plan,
            old: &old,
            new,
            before: &before,
            after: &after,
            circles: [circles(&facts, plan, &before), circles(plans, plan, &after)],
        };
        if !at.done {
            change.waits(&mut out);
        }
        change.whole(&mut out);
        change.done(&mut out);
        if !at.done {
            change.gone(&mut out);
        }
    }
    let known = out_of_place(was);
    for line in out_of_place(is).iter().filter(|l| !known.contains(l)) {
        out.say(TOLD_OUT_OF_PLACE, &[("line", name(line))]);
    }
    other_words(plans, plan, was, is, &mut out);
    if at.notes.contains(&Note::NamesPrivate) {
        out.say(TOLD_NAMES_PRIVATE, &[]);
    }
    out.sentences()
}

/// The same for the text of a file that is no plan: a line about a plan counts for nothing in it.
pub fn told_elsewhere(was: &str, is: &str) -> Vec<String> {
    let mut out = Told::default();
    let known = lines(was);
    for line in lines(is).into_iter().filter(|l| !known.contains(l)) {
        let says = read(std::slice::from_ref(&line));
        let names_a_plan = says.waits.iter().any(|w| matches!(w.what, Waited::Path(_)));
        if names_a_plan || says.part_of.is_some() {
            out.say(TOLD_NO_PLAN, &[("line", name(line.trim()))]);
        }
    }
    out.sentences()
}

/// The new lines that say in other words what a line of the order says, with the paths of plans.
/// Each of these is named, or what is written in the place of a private one's.
fn other_words(plans: &[PlanFacts<'_>], plan: usize, was: &str, is: &str, out: &mut Told) {
    let files = Files::of(plans);
    let known = in_other_words(was);
    for one in in_other_words(is).iter().filter(|l| !known.contains(l)) {
        let (words, line, paths) = one;
        let plain = |text: &str| Sentence::from(Piece::Plain(text.to_owned()));
        let mut private = false;
        let named = paths.iter().filter(|path| match files.find(plan, path) {
            Found::Private => {
                private = true;
                false
            }
            Found::NotThere => is_plan_path(path),
            Found::Other => false,
            Found::Plan(_) | Found::Several(_) => true,
        });
        let named = named.map(|path| files.for_a_screen(plan, path));
        let mut seen = HashSet::new();
        let named = named.filter(|path| seen.insert(key_of(path)));
        if let Some(paths) = joined(named.map(|path| name(&path)), ", ") {
            let values = [
                ("words", plain(words)),
                ("line", plain(line)),
                ("paths", paths),
            ];
            out.say(TOLD_OTHER_WORDS, &values);
        }
        if private {
            out.say(TOLD_OTHER_PRIVATE, &[("words", plain(words))]);
        }
    }
}

/// The sentences by their kinds, in the order in which each kind came first.
#[derive(Default)]
struct Told(Vec<(&'static str, Vec<String>)>);

impl Told {
    fn say(&mut self, kind: &'static str, values: &[(&str, Sentence)]) {
        self.add(kind, Sentence::of(kind, values).quoted());
    }

    /// A sentence that a screen shows without its full stop.
    fn note(&mut self, note: &'static str) {
        self.add(note, format!("{note}."));
    }

    fn add(&mut self, kind: &'static str, sentence: String) {
        match self.0.iter_mut().find(|(other, _)| *other == kind) {
            Some((_, all)) => all.push(sentence),
            None => self.0.push((kind, vec![sentence])),
        }
    }

    /// The first two of each kind, and how many more there are.
    fn sentences(self) -> Vec<String> {
        const MOST: usize = 2;
        let mut out = Vec::new();
        for (_, all) in self.0 {
            let more = all.len().saturating_sub(MOST);
            out.extend(all.into_iter().take(MOST));
            if more > 0 {
                let more = fill(AND_MORE, &[("n", &more.to_string())]);
                out.push(format!("{}.", large_first(&more)));
            }
        }
        out
    }
}

fn name(text: &str) -> Sentence {
    Piece::Name(text.to_owned()).into()
}

fn number(n: usize) -> Sentence {
    Piece::Plain(n.to_string()).into()
}

/// One plan whose lines were changed. The other plans are the same before and after.
struct Change<'a> {
    files: Files<'a>,
    plan: usize,
    old: &'a PlanLines,
    new: &'a PlanLines,
    before: &'a Order,
    after: &'a Order,
    /// Those that may be told, before and after.
    circles: [Circles; 2],
}

/// The waits that stand in a circle: the plan that waits, and the one it waits for.
type Circles = HashSet<(usize, usize)>;

/// The circles of an order that the answer to a plan may tell. An agent may write into a shared
/// plan what it is told of it, so there it is told those that everyone sees: private plans wait
/// for nothing in them.
fn circles(plans: &[PlanFacts<'_>], plan: usize, order: &Order) -> Circles {
    let all = order.circles();
    let private = |plan: usize| order.plans[plan].private;
    if private(plan) || !all.iter().any(|(from, to)| private(*from) || private(*to)) {
        return all;
    }
    let nothing = PlanLines::default();
    let lines = |(i, at)| match private(i) {
        true => PlanFacts {
            lines: &nothing,
            ..at
        },
        false => at,
    };
    let everyone: Vec<PlanFacts<'_>> = plans.iter().copied().enumerate().map(lines).collect();
    plan_order(&everyone, None).circles()
}

impl Change<'_> {
    /// What it waits for now, and which of its waits count for nothing.
    fn waits(&self, out: &mut Told) {
        let was = &self.before.placed[self.plan];
        let at = &self.after.placed[self.plan];
        let new = at.waits.iter().filter(|w| lacks(was, w));
        let plans: Vec<usize> = new.filter_map(OpenWait::plan).collect();
        if !plans.is_empty() {
            let stands = self.after.stands(|_| None);
            let waits = waits_for_plans(self.after, &stands, &plans, Far::Said, None);
            out.say(TOLD_WAITS, &[("waits", waits.small_first())]);
        }
        for wait in &at.waits {
            let of_an_owner = matches!(waited(self.new, wait), Some(Waited::Owner(_)));
            match &wait.on {
                On::Several { name: file, count } => {
                    out.say(TOLD_SEVERAL, &[("n", number(*count)), ("file", name(file))]);
                }
                On::Words(words) if words.is_empty() => out.say(TOLD_EMPTY, &[]),
                On::Words(_) if of_an_owner => out.say(TOLD_NAME_THEM, &[]),
                _ if !lacks(was, wait) => {}
                On::Words(words) => {
                    let private = self.after.plans[self.plan].private;
                    let told = if private { TOLD_WORDS_OWN } else { TOLD_WORDS };
                    out.say(told, &[("what", name(words))]);
                }
                On::You(what) => out.say(TOLD_OWNER, &[("what", name(what))]),
                // TOLD_NAMES_PRIVATE speaks of it.
                On::Private { mine: true, .. } => {}
                on => {
                    if let Some(waits) = waits_for_no_plan(on) {
                        out.say(TOLD_WAITS, &[("waits", waits.small_first())]);
                    }
                }
            }
        }
        if at.started && at.waits.iter().any(|w| lacks(was, w)) {
            out.say(TOLD_BEGUN, &[]);
        }
        for over in at.over.iter().filter(|plan| !was.over.contains(plan)) {
            out.say(TOLD_OVER, &[("name", name(&self.after.name(*over)))]);
        }
        for gone in &at.missing {
            out.say(TOLD_NOT_THERE, &[("path", name(&gone.path))]);
        }
        let circle = self.circle();
        if !circle.is_empty() {
            let names = names(self.after, &circle, None);
            out.say(TOLD_CIRCLE, &[("names", names)]);
        }
        if self.new.nothing.is_some() && !at.waits.is_empty() {
            out.say(TOLD_NOTHING_BESIDE, &[]);
        }
        let ignored = at.notes.iter().filter(|n| **n != Note::NamesPrivate);
        ignored.for_each(|note| out.note(note.sentence()));
    }

    /// The plans of a circle that the lines close or that this plan stands in, itself first.
    fn circle(&self) -> Vec<usize> {
        let [known, circles] = &self.circles;
        let here = circles.iter().copied();
        let here = here.filter(|wait| wait.0 == self.plan || !known.contains(wait));
        let all: BTreeSet<usize> = here.flat_map(|(from, to)| [from, to]).collect();
        let mut all: Vec<usize> = all.into_iter().collect();
        all.sort_by_key(|plan| *plan != self.plan);
        all
    }

    /// Whose part it is: the plan that its own line names, also when that one is a part itself.
    fn whole(&self, out: &mut Told) {
        for line in &self.new.ignored {
            if let Ignored::PartOf(written) = line {
                out.say(TOLD_NO_WHOLE, &[("written", name(written))]);
            }
        }
        let Some(path) = &self.new.part_of else {
            return;
        };
        let written = name(&self.files.for_a_screen(self.plan, path));
        let same = |old: &String| key_of(old) == key_of(path);
        match self.files.find(self.plan, path) {
            Found::Plan(whole) if whole == self.plan => out.note(NAMES_ITSELF),
            Found::Plan(_) if self.after.placed[self.plan].whole.is_none() => {
                out.say(TOLD_WHOLE_IS_PART, &[("written", written)]);
            }
            Found::Plan(_) if self.old.part_of.as_ref().is_some_and(same) => {}
            Found::Plan(whole) => self.part_of(whole, out),
            Found::Several(n) => out.say(TOLD_SEVERAL, &[("n", number(n)), ("file", written)]),
            // TOLD_NAMES_PRIVATE speaks of it.
            Found::Private => {}
            Found::NotThere | Found::Other => out.say(TOLD_NO_WHOLE, &[("written", written)]),
        }
    }

    /// A new whole: the plan that the line names, or the top one with what it waits for if this
    /// plan waits with it.
    fn part_of(&self, whole: usize, out: &mut Told) {
        let order = self.after;
        let called = |plan: usize| ("name", name(&order.name(plan)));
        let stands = order.stands(|_| None);
        let at = &order.placed[self.plan];
        let held = stands[self.plan].held && !at.started && !at.done;
        let waits = at.whole.filter(|_| held).and_then(|top| {
            let on = &first_said(&order.placed[top])?.on;
            let waits = match on {
                On::You(what) => Sentence::of(TOLD_ITS_OWNER, &[("what", name(what))]),
                _ => waits_for_no_plan(on).unwrap_or_else(|| {
                    let plans = &order.plans[top].on;
                    waits_for_plans(order, &stands, plans, Far::LeftOut, None)
                }),
            };
            Some((top, waits.small_first()))
        });
        match waits {
            Some((top, waits)) => out.say(TOLD_PART_WAITS, &[called(top), ("waits", waits)]),
            None => out.say(TOLD_PART, &[called(whole)]),
        }
    }

    fn done(&self, out: &mut Told) {
        let no_day = |line: &Ignored| matches!(line, Ignored::Done(_));
        if self.new.done.is_none() && self.new.ignored.iter().any(no_day) {
            out.say(TOLD_DONE_DAY, &[]);
        }
        let plan = &self.after.plans[self.plan];
        if self.new.done.is_some() && plan.done < plan.total {
            let steps = |n: u32| Sentence::from(Piece::Plain(n.to_string()));
            let values = [("done", steps(plan.done)), ("total", steps(plan.total))];
            out.say(TOLD_DONE_STEPS, &values);
        }
    }

    /// The open waits that the lines no longer say.
    fn gone(&self, out: &mut Told) {
        let (was, at) = (
            &self.before.placed[self.plan],
            &self.after.placed[self.plan],
        );
        let whole = self.files.whole_of(self.plan, self.new);
        let says_more = at.waits.iter().any(|w| lacks(was, w))
            || at.over.iter().any(|plan| !was.over.contains(plan))
            || at.missing.iter().any(|gone| !was.missing.contains(gone));
        for wait in was.waits.iter().filter(|w| lacks(at, w)) {
            let written = wait.written.first().map_or("", String::as_str);
            let written = [("written", name(written))];
            if let Some(what) = waited(self.old, wait).and_then(does) {
                // Now somebody else does it, or somebody who has a name.
                let goes_on = self.new.waits.iter().any(|w| does(&w.what) == Some(what));
                if !goes_on {
                    out.say(TOLD_PERSON_GONE, &written);
                }
                continue;
            }
            match &wait.on {
                On::Plan(plan) if whole == Some(*plan) => {}
                On::Plan(_) => out.say(TOLD_GONE, &written),
                // It was not known what it means. Something new in its place says it better.
                _ if says_more => {}
                On::Words(words) if words.is_empty() => {}
                On::Private { .. } => out.say(TOLD_PRIVATE_GONE, &[]),
                _ => out.say(TOLD_GONE, &written),
            }
        }
    }
}

/// Whether a plan does not wait for the same.
fn lacks(plan: &Placed, wait: &OpenWait) -> bool {
    !plan.waits.iter().any(|w| w.on == wait.on)
}

/// The item of a plan's lines that a wait comes from.
fn waited<'a>(lines: &'a PlanLines, wait: &OpenWait) -> Option<&'a Waited> {
    let mut items = lines.waits.iter();
    let item = items.find(|item| wait.written.contains(&item.written))?;
    Some(&item.what)
}

/// What a person does.
fn does(wait: &Waited) -> Option<&str> {
    match wait {
        Waited::Owner(what) | Waited::Named { what, .. } => Some(what),
        Waited::Path(_) | Waited::Words(_) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plan_lines::{lines, read};

    const READER: &str = "personal/plans/card-reader.md";
    const TILL: &str = "plans/till.md";

    /// Steps done, being done and left.
    type Steps = (u32, u32, u32);

    /// The other plans of the shop: path, title, steps, lines.
    const SHOP: [(&str, &str, Steps, &str); 12] = [
        ("plans/order-online.md", "Order online", (2, 1, 3), ""),
        ("plans/stock.md", "shop: count the stock", (0, 0, 2), ""),
        ("personal/plans/prices.md", "New prices", (0, 1, 2), ""),
        ("plans/lamps.md", "Lamps", (3, 0, 0), ""),
        ("plans/2026/menu.md", "Menu", (0, 0, 1), ""),
        ("plans/2027/menu.md", "Menu for spring", (0, 0, 1), ""),
        ("plans/launch.md", "Spring launch", (0, 0, 0), ""),
        (
            "plans/mails.md",
            "Mails",
            (0, 0, 1),
            "Part of: plans/launch.md",
        ),
        (
            "plans/labels.md",
            "Print labels",
            (0, 0, 1),
            "Waits for: plans/till.md",
        ),
        (
            "plans/scanner.md",
            "Scanner",
            (0, 0, 1),
            "Part of: plans/till.md",
        ),
        (
            "plans/post.md",
            "Post",
            (0, 0, 1),
            "Waits for: plans/labels.md",
        ),
        (
            "personal/plans/sign.md",
            "A sign",
            (0, 0, 1),
            "Waits for: the owner: choose the colour",
        ),
    ];

    /// What an agent is told that changes the lines of the plan at `path` from `was` to `is`.
    fn told_at(path: &str, steps: Steps, was: &str, is: &str) -> Vec<String> {
        let text = |lines: &str| format!("# The till\n\n{lines}\n\nWe sell.\n");
        told_of(path, steps, &text(was), &text(is))
    }

    fn told_of(path: &str, steps: Steps, was: &str, is: &str) -> Vec<String> {
        let read = |text: &str| read(&lines(text));
        let this = read(is);
        let shop: Vec<PlanLines> = SHOP.iter().map(|p| read(p.3)).collect();
        let facts = |path, title, (done, doing, left), lines| PlanFacts {
            project: "p1",
            project_name: "shop",
            folder: "shop",
            path,
            title,
            done,
            doing,
            left,
            lines,
        };
        let mut plans = vec![facts(path, "The till", steps, &this)];
        let shop = SHOP.iter().zip(&shop);
        plans.extend(shop.map(|(p, lines)| facts(p.0, p.1, p.2, lines)));
        told(&plans, 0, was, is)
    }

    #[test]
    fn each_new_wait_is_told_as_it_was_read() {
        for (path, lines, wanted) in [
            (TILL, "", &[][..]),
            (
                TILL,
                "Waits for: plans/order-online.md",
                &["It waits for “Order online”, 2 of 6 done."],
            ),
            (
                READER,
                "Waits for: plans/prices.md",
                &["It waits for “New prices”, in progress."],
            ),
            (
                TILL,
                "Waits for: plans/order-online.md, plans/stock.md",
                &["It waits for “Order online” and “Count the stock”."],
            ),
            (
                READER,
                "Waits for: plans/stock.md\nWaits for: plans/order-online.md\n\
                 Waits for: plans/mails.md\nWaits for: 2026/menu.md, plans/2026/menu.md",
                &[
                    "It waits for “Count the stock”, “Order online” and 2 more.",
                    "It waits for the words “2026/menu.md”, not for a plan or a person. A plan is \
                     written as its path (`plans/….md`), your person as `the owner: what they do`, \
                     anybody else as `@name: what they do`.",
                ],
            ),
            (
                READER,
                "Waits for: the owner: buy the test laptop",
                &[
                    "It waits for the owner of the plan: “buy the test laptop”. Don't do it \
                     yourself.",
                ],
            ),
            (
                TILL,
                "Waits for: @ana: choose the colours",
                &["It waits for @ana: “choose the colours”."],
            ),
            (
                TILL,
                "Waits for: @ana: a private plan",
                &["It waits for @ana: a private plan."],
            ),
            (
                TILL,
                "Waits for: the price table",
                &[
                    "It waits for the words “the price table”, not for a plan or a person. A plan is \
                     written as its path (`plans/….md`), a person as `@name: what they do`.",
                ],
            ),
            // A list below the line is not read.
            (
                TILL,
                "Waits for:\n- plans/stock.md",
                &[
                    "A line `Waits for:` is empty, so the plan waits for something that nobody \
                   knows. Write what it waits for behind the colon, one line for each thing.",
                ],
            ),
            (
                TILL,
                "Waits for: plans/lamps.md",
                &["“Lamps” is done already, so the plan does not wait for it."],
            ),
            (
                TILL,
                "Part of: plans/launch.md",
                &["It is part of “Spring launch”."],
            ),
            // The plan of the line is named, not the one above it.
            (TILL, "Part of: plans/mails.md", &["It is part of “Mails”."]),
            (TILL, "Waits for: nothing", &[]),
            (TILL, "Done: 2026-12-24", &[]),
        ] {
            assert_eq!(told_at(path, (0, 0, 0), "", lines), wanted, "{lines}");
        }
    }

    #[test]
    fn a_line_that_counts_for_nothing_says_why() {
        for (path, lines, wanted) in [
            (
                TILL,
                "Waits for: plans/tills.md",
                &[
                    "“plans/tills.md” is not among the plans of this project on this machine, so \
                   the plan does not wait for it until it is there.",
                ][..],
            ),
            // Of a path into another project only the name.
            (
                TILL,
                "Waits for: ~/rondun/projects/cafe/plans/stock.md",
                &[
                    "“stock.md” is not among the plans of this project on this machine, so the \
                   plan does not wait for it until it is there.",
                ],
            ),
            (
                TILL,
                "Waits for: menu.md",
                &["2 plans are called “menu.md”: write the whole path."],
            ),
            (
                TILL,
                "Part of: menu.md",
                &["2 plans are called “menu.md”: write the whole path."],
            ),
            (
                TILL,
                "Waits for: plans/labels.md",
                &[
                    "It waits for “Print labels”.",
                    "These wait for each other: “The till” and “Print labels”. One must go \
                     first: take its wait away.",
                ],
            ),
            (
                TILL,
                "Waits for: plans/post.md",
                &[
                    "It waits for “Post”.",
                    "These wait for each other: “The till”, “Print labels” and 1 more. One must \
                     go first: take its wait away.",
                ],
            ),
            (
                TILL,
                "Waits for: nothing\nWaits for: plans/stock.md",
                &[
                    "It waits for “Count the stock”.",
                    "`Waits for: nothing` does not count beside another wait.",
                ],
            ),
            // Nothing is open, so both lines say the same.
            (
                TILL,
                "Waits for: nothing\nWaits for: plans/lamps.md",
                &["“Lamps” is done already, so the plan does not wait for it."],
            ),
            (
                TILL,
                "Waits for: plans/till.md",
                &["It names itself; that line is ignored."],
            ),
            (
                TILL,
                "Part of: till.md",
                &["It names itself; that line is ignored."],
            ),
            (
                TILL,
                "Part of: plans/launch.md\nWaits for: plans/launch.md",
                &[
                    "A plan and its part don’t wait for each other; that line is ignored.",
                    "It is part of “Spring launch”.",
                ],
            ),
            (
                TILL,
                "Part of: Spring launch",
                &[
                    "`Part of:` “Spring launch” is not the path of a plan here, so the line counts \
                   for nothing.",
                ],
            ),
            (
                TILL,
                "Part of: plans/shop.md",
                &[
                    "`Part of:` “plans/shop.md” is not the path of a plan here, so the line counts \
                   for nothing.",
                ],
            ),
            (
                TILL,
                "Part of: plans/scanner.md",
                &[
                    "`Part of:` “plans/scanner.md” counts for nothing: that plan is a part of this \
                   one.",
                ],
            ),
            (
                TILL,
                "Done: the first draft",
                &[
                    "A line `Done:` counts for nothing without a day. It says that the whole plan \
                   is finished, as in `Done: 2026-12-24`.",
                ],
            ),
            (
                TILL,
                "Waits for: the owner: sign the lease",
                &[
                    "Nobody knows who the owner of a shared plan is. Name the person: `Waits for: \
                   @name: …`.",
                ],
            ),
        ] {
            assert_eq!(told_at(path, (0, 0, 0), "", lines), wanted, "{lines}");
        }
        let done = "Done: 2026-12-24";
        assert_eq!(
            told_at(TILL, (4, 1, 2), "", done),
            ["`Done:` is ignored: the plan has steps, and 4 of 7 are done."]
        );
        assert_eq!(told_at(TILL, (7, 0, 0), "", done), [""; 0]);
    }

    #[test]
    fn a_wait_of_a_plan_that_has_begun_is_told_to_hold_nothing_back() {
        let wait = "Waits for: plans/labels.md";
        assert_eq!(
            told_at(TILL, (1, 0, 1), "", wait),
            [
                "It waits for “Print labels”.",
                "This plan has begun already, so what it waits for does not hold it back.",
            ]
        );
        let with_words = format!("{wait}\nWaits for: the permit");
        assert_eq!(
            told_at(TILL, (0, 1, 1), wait, &with_words).len(),
            2,
            "a new wait"
        );
        assert_eq!(
            told_at(TILL, (1, 0, 1), &with_words, "Waits for: the permit").len(),
            1,
            "only one that is gone"
        );
    }

    #[test]
    fn an_agent_may_call_its_person_by_other_words() {
        let owner = |what: &str| {
            format!("It waits for the owner of the plan: “{what}”. Don't do it yourself.")
        };
        for who in [
            "@owner",
            "@the-owner",
            "@user",
            "@me",
            "@you",
            "@Owner",
            "@ME",
        ] {
            let line = format!("Waits for: {who}: buy a lamp");
            assert_eq!(told_at(READER, (0, 0, 0), "", &line), [owner("buy a lamp")]);
            // In a shared plan nobody knows who that is.
            let shared = told_at(TILL, (0, 0, 0), "", &line);
            assert_eq!(
                shared,
                [
                    "Nobody knows who the owner of a shared plan is. Name the person: `Waits for: \
                     @name: …`."
                ]
            );
        }
        // In a private plan the answer names the words for its person.
        assert_eq!(
            told_at(READER, (0, 0, 0), "", "Waits for: the price table"),
            [
                "It waits for the words “the price table”, not for a plan or a person. A plan is \
                 written as its path (`plans/….md`), your person as `the owner: what they do`, \
                 anybody else as `@name: what they do`."
            ]
        );
    }

    #[test]
    fn a_part_of_a_plan_that_waits_is_told_that_it_waits_too() {
        let part = |of: &str, steps| told_at(READER, steps, "", &format!("Part of: {of}"));
        let waits = "It is part of “Post”, which waits for “Print labels”, so it waits too.";
        assert_eq!(part("plans/post.md", (0, 0, 1)), [waits]);
        // “Print labels” waits for this one, and that is told by itself.
        let ring = told_at(TILL, (0, 0, 1), "", "Part of: plans/post.md");
        assert!(ring[0].starts_with("These wait for each other"));
        assert_eq!(ring[1..], [waits]);
        // One that has begun goes on.
        assert_eq!(part("plans/post.md", (1, 0, 1)), ["It is part of “Post”."]);
        // "You" would be the agent.
        assert_eq!(
            told_at(READER, (0, 0, 1), "", "Part of: personal/plans/sign.md"),
            [
                "It is part of “A sign”, which waits for its owner: “choose the colour”, so it \
                 waits too."
            ]
        );
    }

    #[test]
    fn words_that_rondun_does_not_read_are_told_with_the_right_ones() {
        let not_read = |words: &str, line: &str, path: &str| {
            format!(
                "`{words}:` is not read. Write `{line}:` “{path}” in its place, under the title."
            )
        };
        for (line, words, right) in [
            ("Depends on: plans/stock.md", "Depends on", "Waits for"),
            (
                "**Blocked by:** `plans/stock.md`",
                "Blocked by",
                "Waits for",
            ),
            ("- requires: plans/stock.md", "Requires", "Waits for"),
            (
                "Waiting for: plans/stock.md (the count)",
                "Waiting for",
                "Waits for",
            ),
            (
                "Wait for: [the stock](plans/stock.md)",
                "Wait for",
                "Waits for",
            ),
            ("Waits on: plans/stock.md", "Waits on", "Waits for"),
            ("Parent: plans/stock.md", "Parent", "Part of"),
        ] {
            let wanted = [not_read(words, right, "plans/stock.md")];
            assert_eq!(told_at(TILL, (0, 0, 1), "", line), wanted, "{line}");
            let below = format!("## Order\n\n{line}");
            assert_eq!(told_at(TILL, (0, 0, 1), "", &below), wanted, "{line}");
            // Once is enough.
            assert_eq!(told_at(TILL, (0, 0, 1), line, line), [""; 0], "{line}");
        }
        // Each path of the line is named, and each kind of them told as it is.
        let of_two = "`Depends on:` is not read. Write `Waits for:` “plans/stock.md”, “order-online.md” \
                      in its place, under the title.";
        let private = "`Depends on:` is not read. A wait for a private plan is written `Waits for: \
                       @name: a private plan`, with the first name of the person whose plan it is.";
        for (line, wanted) in [
            ("plans/stock.md, order-online.md", &[of_two][..]),
            (
                "`plans/stock.md`, [the order](order-online.md) and stock.md",
                &[
                    "`Depends on:` is not read. Write `Waits for:` “plans/stock.md”, \
                   “order-online.md”, “stock.md” in its place, under the title.",
                ],
            ),
            ("docs/till.md, plans/stock.md, order-online.md", &[of_two]),
            (
                "plans/stock.md, personal/plans/prices.md, order-online.md",
                &[of_two, private],
            ),
            // One path that is written in several ways is named once.
            (
                "plans/stock.md, ./plans/stock.md, order-online.md, plans/Stock.md, \
                 ~/rondun/projects/shop/plans/stock.md",
                &[of_two],
            ),
        ] {
            let line = format!("Depends on: {line}");
            assert_eq!(told_at(TILL, (0, 0, 1), "", &line), wanted, "{line}");
        }
        // One more is something new.
        let (one, two) = (
            "Depends on: stock.md",
            "Depends on: stock.md, plans/lamps.md",
        );
        assert_eq!(told_at(TILL, (0, 0, 1), one, two).len(), 1);
        // A plan is a part of one other.
        assert_eq!(
            told_at(
                TILL,
                (0, 0, 1),
                "",
                "Parent: plans/launch.md, plans/stock.md"
            ),
            [not_read("Parent", "Part of", "plans/launch.md")]
        );
        // In a block of code it is somebody's example.
        for mark in ["```", "~~~~"] {
            let code = format!("{mark}yaml\nDepends on: plans/stock.md\n{mark}");
            assert_eq!(told_at(TILL, (0, 0, 1), "", &code), [""; 0], "{code}");
            let behind = format!("## Order\n\n{code}\nRequires: stock.md");
            assert_eq!(
                told_at(TILL, (0, 0, 1), "", &behind),
                [not_read("Requires", "Waits for", "stock.md")]
            );
        }
        // A plan's name alone is enough when there is such a plan.
        assert_eq!(
            told_at(TILL, (0, 0, 1), "", "Depends on: stock.md"),
            [not_read("Depends on", "Waits for", "stock.md")]
        );
        // Nobody writes the name of a private plan into a shared one for this answer.
        assert_eq!(
            told_at(TILL, (0, 0, 1), "", "Depends on: personal/plans/prices.md"),
            [
                "`Depends on:` is not read. A wait for a private plan is written `Waits for: \
                 @name: a private plan`, with the first name of the person whose plan it is."
            ]
        );
        // These are lines of many texts.
        for line in [
            "Requires: a new lamp",
            "Depends on: docs/till.md",
            "Parent: Ana",
            "It depends on: plans/stock.md",
        ] {
            assert_eq!(told_at(TILL, (0, 0, 1), "", line), [""; 0], "{line}");
        }
    }

    #[test]
    fn a_line_in_the_wrong_place_is_told_of_once() {
        let text = "# The till\n\nWe sell.\n\n## Order\n\nWaits for: plans/stock.md\n";
        let wanted = [
            "“Waits for: plans/stock.md” counts for nothing there. Such a line stands under the \
             title, before the next heading, and not in a block of code.",
        ];
        assert_eq!(told_of(TILL, (0, 0, 1), "", text), wanted);
        let code = "# The till\n\n```\nWaits for: plans/stock.md\n```\n";
        assert_eq!(told_of(TILL, (0, 0, 1), "", code), wanted);
        let more = format!("{text}\n- [ ] Open the till\n");
        assert_eq!(told_of(TILL, (0, 0, 1), text, &more), [""; 0]);
        // `Done:` with words is a line of many texts, and steps are no lines of the order.
        let log = "# The till\n\n## Log\n\nDone: the drawer\n- [ ] Waits for: Ana\n";
        assert_eq!(told_of(TILL, (0, 0, 1), "", log), [""; 0]);
    }

    #[test]
    fn in_a_file_that_is_no_plan_a_line_about_a_plan_counts_for_nothing() {
        let wait = "Waits for: `plans/stock.md`";
        let part = "Part of: spring.md";
        let text = format!("# Ideas\n\n{wait}\n{part}\nDone: 2026-12-24\nWaits for: rain\n");
        let told = |line: &str| {
            format!(
                "“{line}” counts for nothing in this file. Such a line is read only in a file \
                 under `plans/` or `personal/plans/`."
            )
        };
        assert_eq!(told_elsewhere("", &text), [told(wait), told(part)]);
        assert_eq!(told_elsewhere(&text, &text), [""; 0]);
        assert_eq!(told_elsewhere("", "# Ideas\n\nBuy a lamp.\n"), [""; 0]);
    }

    #[test]
    fn a_line_that_is_gone_is_told_of() {
        let gone = |line: &str| {
            format!(
                "The text no longer says `Waits for:` “{line}”. If the plan still waits, write \
                 the line again."
            )
        };
        let person = |line: &str| {
            format!(
                "The text no longer says `Waits for:` “{line}”. Only a person ends this wait: if \
                 nobody told you that it is over, write the line again."
            )
        };
        let stock = "It waits for “Count the stock”.".to_owned();
        for (path, was, is, wanted) in [
            (
                TILL,
                "Waits for: plans/order-online.md",
                "",
                vec![gone("plans/order-online.md")],
            ),
            (
                TILL,
                "Waits for: plans/order-online.md",
                "Waits for: nothing",
                vec![gone("plans/order-online.md")],
            ),
            (
                TILL,
                "Waits for: plans/order-online.md",
                "Waits for: plans/stock.md",
                vec![stock.clone(), gone("plans/order-online.md")],
            ),
            (
                READER,
                "Waits for: the owner: buy a lamp",
                "Waits for: nothing (done: buy a lamp)",
                vec![person("the owner: buy a lamp")],
            ),
            (
                TILL,
                "Waits for: @ana: a private plan",
                "",
                vec![person("@ana: a private plan")],
            ),
            (TILL, "Waits for: the permit", "", vec![gone("the permit")]),
            // It was over, or held nothing.
            (TILL, "Waits for: plans/lamps.md", "", vec![]),
            (TILL, "Waits for: plans/tills.md", "", vec![]),
            (TILL, "Waits for:", "", vec![]),
            // The same wait in other words.
            (
                TILL,
                "Waits for: stock.md",
                "- **Waits for:** `plans/stock.md`",
                vec![],
            ),
            // What an agent does that was told how to write it.
            (
                TILL,
                "Waits for: Count the stock",
                "Waits for: plans/stock.md",
                vec![stock.clone()],
            ),
            (
                TILL,
                "Waits for: menu.md",
                "Waits for: plans/2026/menu.md",
                vec!["It waits for “Menu”.".into()],
            ),
            (
                TILL,
                "Waits for: the owner: sign the lease",
                "Waits for: @sam: sign the lease",
                vec!["It waits for @sam: “sign the lease”.".into()],
            ),
            (
                TILL,
                "Waits for: plans/launch.md",
                "Part of: plans/launch.md",
                vec!["It is part of “Spring launch”.".into()],
            ),
            // The words are gone, and what is left was there before.
            (
                TILL,
                "Waits for: stock.md\nWaits for: the permit",
                "Waits for: plans/stock.md",
                vec![gone("the permit")],
            ),
            // A plan that is finished waits for nothing.
            (
                TILL,
                "Waits for: plans/stock.md",
                "Done: 2026-12-24",
                vec![],
            ),
        ] {
            assert_eq!(told_at(path, (0, 0, 0), was, is), wanted, "{was} -> {is}");
        }
    }

    #[test]
    fn the_same_lines_say_nothing_new() {
        let lines = "Waits for: plans/labels.md\nWaits for: plans/tills.md\nPart of: the shop";
        assert_eq!(told_at(TILL, (0, 0, 2), lines, lines), [""; 0]);
        assert_eq!(told_at(TILL, (1, 0, 1), lines, lines), [""; 0]);
    }

    #[test]
    fn the_name_of_a_private_plan_in_a_shared_one_is_told_of_each_time() {
        let everyone = "Everyone who gets this file can read the name of your person's private \
                        plan. In its place write `Waits for: @name: a private plan`, with your \
                        person's first name.";
        let named = "Waits for: personal/plans/prices.md";
        let to = |path: &str, was: &str, is: &str| told_at(path, (0, 0, 0), was, is);
        assert_eq!(to(TILL, named, named), [everyone]);
        assert_eq!(
            to(TILL, named, &format!("{named}\nWaits for: plans/stock.md")),
            ["It waits for “Count the stock”.", everyone]
        );
        // The way out that it was told.
        assert_eq!(
            to(TILL, named, "Waits for: @sam: a private plan"),
            ["It waits for @sam: a private plan."]
        );
        assert_eq!(
            to(TILL, named, ""),
            [
                "The text no longer waits for a private plan. If it still does, write `Waits for: \
              @name: a private plan`, with the first name of the person whose plan it is."
            ]
        );
        assert_eq!(to(READER, named, named), [""; 0]);
    }

    /// The answer to a private plan names the plans of the circle. That to a shared one names no
    /// private plan: what an agent reads there it may write into the file.
    #[test]
    fn a_circle_over_a_private_plan_is_told_to_that_plan_only() {
        let text = |lines: &str| format!("# Any\n\n{lines}\n");
        let read = |text: &str| read(&lines(text));
        let window = "Waits for: personal/plans/card-reader.md";
        let told_to = |this: usize, was: &str, is: [&str; 3]| {
            let all = is.map(text);
            let lines = [&all[0], &all[1], &all[2]].map(|t| read(t));
            let plans = [
                (READER, "The card reader"),
                ("plans/window.md", "The shop window"),
                (TILL, "The till"),
            ];
            let facts = |((path, title), lines)| PlanFacts {
                project: "p1",
                project_name: "shop",
                folder: "shop",
                path,
                title,
                done: 0,
                doing: 0,
                left: 1,
                lines,
            };
            let facts: Vec<PlanFacts<'_>> = plans.into_iter().zip(&lines).map(facts).collect();
            told(&facts, this, &text(was), &all[this])
        };
        let waits = "Waits for: plans/window.md";
        assert_eq!(
            told_to(0, "", [waits, window, ""]),
            [
                "It waits for “The shop window”.",
                "These wait for each other: “The card reader” and “The shop window”. One must go \
                 first: take its wait away.",
            ]
        );
        let everyone = told_to(1, window, ["", window, ""]);
        assert_eq!(everyone.len(), 1);
        assert_eq!(told_to(1, window, [waits, window, ""]), everyone);
        // Half of a longer one would be false: for everyone else the window waits for no till.
        let to_window = "It waits for “The shop window”.";
        let over_two = ["Waits for: plans/till.md", window, waits];
        assert_eq!(told_to(2, "", over_two), [to_window]);
        // Nor when the private one is a part of the shared one.
        let a_part = "Part of: plans/window.md\nWaits for: plans/till.md";
        assert_eq!(told_to(2, "", [a_part, "", waits]), [to_window]);
        // A circle of shared ones is told, whatever private one stands in it too.
        let both = "Waits for: plans/till.md\nWaits for: personal/plans/card-reader.md";
        let circle = "These wait for each other: “The till” and “The shop window”. One must go \
                      first: take its wait away.";
        let private = "Waits for: plans/till.md";
        assert_eq!(told_to(2, "", [private, both, waits]), [to_window, circle]);
    }

    #[test]
    fn of_one_kind_two_are_told_and_the_rest_is_a_number() {
        let lines = "Waits for: @ana: a\nWaits for: @ben: b\nWaits for: @eva: c\n\
                     Waits for: @luis: d\nWaits for: plans/x.md";
        assert_eq!(
            told_at(TILL, (0, 0, 0), "", lines),
            [
                "It waits for @ana: “a”.",
                "It waits for @ben: “b”.",
                "And 2 more.",
                "“plans/x.md” is not among the plans of this project on this machine, so the \
                 plan does not wait for it until it is there.",
            ]
        );
    }

    #[test]
    fn words_of_a_file_stay_on_one_line_and_in_quotes() {
        let long = "x".repeat(80);
        let lines = format!("Waits for: @ana: buy\u{3} tape {long}\nPart of: a\u{7}b");
        assert_eq!(
            told_at(TILL, (0, 0, 0), "", &lines),
            [
                format!("It waits for @ana: “buy tape {}…”.", "x".repeat(51)),
                "`Part of:` “ab” is not the path of a plan here, so the line counts for nothing."
                    .into()
            ]
        );
    }
}
