//! Whole lists of plans: the cases of `cases.txt`, which plan a path means, what may be written,
//! many made-up groups, and very long ones.

use std::collections::HashSet;

use super::*;
use crate::plan_lines::{self, LineChange, Waited};

const ME: Option<&str> = Some("Sam Reed");

/// One plan with its file and the session on it.
#[derive(Clone, Debug, Default)]
struct Made {
    project: String,
    path: String,
    title: String,
    /// Done, being done, left.
    steps: (u32, u32, u32),
    text: String,
    lines: PlanLines,
    session: Option<OnIt>,
}

impl Made {
    fn new(path: &str, title: &str, steps: (u32, u32, u32), lines: &[&str]) -> Made {
        let mut made = Made {
            project: "shop".into(),
            path: path.into(),
            title: title.into(),
            steps,
            ..Made::default()
        };
        made.say(lines);
        made
    }

    /// Gives the plan these lines of the order and no others.
    fn say(&mut self, lines: &[&str]) {
        self.text = format!("# Title\n\n{}\n", lines.join("\n"));
        let found = plan_lines::lines(&self.text);
        assert_eq!(found, lines);
        self.lines = plan_lines::read(&found);
    }

    /// Changes one line as a person does it on the screen.
    fn change(&mut self, change: LineChange<'_>) {
        if let Some(text) = plan_lines::change(&self.text, change) {
            self.lines = plan_lines::read(&plan_lines::lines(&text));
            self.text = text;
        }
    }
}

fn facts(plans: &[Made]) -> Vec<PlanFacts<'_>> {
    let facts = plans.iter().map(|p| PlanFacts {
        project: &p.project,
        project_name: &p.project,
        folder: &p.project,
        path: &p.path,
        title: &p.title,
        done: p.steps.0,
        doing: p.steps.1,
        left: p.steps.2,
        lines: &p.lines,
    });
    facts.collect()
}

fn both(plans: &[Made]) -> (Order, Vec<Stand>) {
    let order = plan_order(&facts(plans), ME);
    let stands = order.stands(|p| plans[p].session.clone());
    (order, stands)
}

// ---- The cases of the file ----

fn marked(sentence: &Sentence) -> String {
    let pieces = sentence.0.iter().map(|p| match p {
        Piece::Plain(t) => t.clone(),
        Piece::Name(t) | Piece::Person(t) => format!("**{t}**"),
        Piece::Warning(t) | Piece::WarningName(t) => format!("[!{t}]"),
    });
    pieces.collect::<String>().replace("][!", "")
}

fn session(on: &OnIt) -> String {
    match &on.who {
        Some(who) => format!("{} {who}", on.group.as_str()),
        None => on.group.as_str().to_owned(),
    }
}

fn shown_button(button: &Button) -> (&'static str, Option<&WaitToEnd>) {
    match button {
        Button::DidIt(wait) => (I_DID_IT, Some(wait)),
        Button::DoThisFirst(wait) => (DO_THIS_FIRST, Some(wait)),
        Button::ContinueNow => ("Continue now", None),
        Button::Continue => (CONTINUE, None),
        Button::Start => (START, None),
        Button::None => ("-", None),
    }
}

fn shown_row(order: &Order, stands: &[Stand], plan: usize) -> String {
    let row = row(order, stands, plan, true);
    let tag = row.tag.map_or_else(String::new, |t| {
        format!(
            " [{}]",
            stands[t].session.as_ref().map_or("?".into(), session)
        )
    });
    let says = match (&row.sentence, row.marked) {
        (Some(sentence), None) => marked(sentence),
        (None, Some(marked)) => marked,
        (None, None) => "-".into(),
        (Some(sentence), Some(also)) => format!("{} and {also}", marked(sentence)),
    };
    let button = match shown_button(&row.button) {
        (words, Some(wait)) => format!("{words}: {}", wait.name),
        (words, None) => words.to_owned(),
    };
    let mut out = format!("  {}{tag} | {says} | {button}\n", order.title(plan));
    for under in row.under {
        let arrow = if under.arrow { "-> " } else { "" };
        out.push_str(&format!("    {arrow}{}\n", marked(&under.words)));
    }
    out
}

fn shown_list(order: &Order, stands: &[Stand], found: Option<&[usize]>) -> String {
    let head = header(order, stands, found);
    let button = head.can_start.map(|c| format!("[{c}]"));
    let parts = [Some(head.plans), head.needs_you, head.in_progress, button];
    let mut out = parts.into_iter().flatten().collect::<Vec<_>>().join(" · ");
    out.push('\n');
    let mut rows = HashSet::new();
    for group in groups(order, stands, found) {
        out.push_str(&format!("{} {}", group.place.label(), group.rows.len()));
        if !group.words.is_empty() {
            out.push_str(&format!(" | {}", marked(&group.words)));
        }
        out.push('\n');
        for plan in group.rows {
            assert!(rows.insert(plan), "a plan has two rows");
            out.push_str(&shown_row(order, stands, plan));
        }
    }
    if found.is_none() {
        for plan in (0..stands.len()).filter(|p| !rows.contains(p)) {
            let place = stands[plan].place.label();
            out.push_str(&format!("  ({}: {place})\n", order.title(plan)));
        }
    }
    out
}

fn shown_box(order: &Order, stands: &[Stand], plan: usize) -> String {
    let state = state(order, stands, plan);
    let mut out = format!("{} | {state}\n", order.title(plan));
    for row in opened(order, stands, plan, true) {
        out.push_str(&format!("  {}\n", row.title.unwrap_or("-")));
        for item in row.items {
            out.push_str(&format!("    {}", marked(&item.words)));
            out.push_str(match item.button {
                Some(BoxButton::DidIt(_)) => " [I did it]\n",
                Some(BoxButton::DoThisFirst(_)) => " [Do this first]\n",
                Some(BoxButton::RemoveWait(_)) => " [Remove wait]\n",
                Some(BoxButton::Remove) => " [Remove]\n",
                None => "\n",
            });
            for under in &item.under {
                out.push_str(&format!("      {}\n", marked(under)));
            }
        }
        for says in &row.says {
            out.push_str(&format!("    {}\n", marked(says)));
        }
    }
    out
}

/// `Order online | plans/orders.md | 2 1 3 | shop | working @Ana`
fn made(line: &str) -> Made {
    let fields: Vec<&str> = line.split(" | ").collect();
    let [title, path, steps, project, session] = fields[..] else {
        panic!("not a plan: {line}");
    };
    let steps: Vec<u32> = steps.split(' ').map(|n| n.parse().expect(line)).collect();
    let (group, who) = session.split_once(' ').unwrap_or((session, ""));
    Made {
        project: project.into(),
        steps: (steps[0], steps[1], steps[2]),
        session: (session != "-").then(|| OnIt {
            group: SessionGroup::parse(group).expect(line),
            who: Some(who.to_owned()).filter(|w| !w.is_empty()),
        }),
        ..Made::new(path, title, (0, 0, 0), &[])
    }
}

/// The cases of a text like `cases.txt` that come out otherwise, each with both answers.
fn wrong(text: &str) -> (usize, Vec<String>) {
    let mut wrong = Vec::new();
    let cases: Vec<&str> = text.split("\n== ").skip(1).collect();
    for case in &cases {
        let mut lines = case.trim_end().lines().peekable();
        let name = lines.next().unwrap_or_default();
        let mut plans: Vec<(Made, Vec<&str>)> = Vec::new();
        while let Some(line) = lines.next_if(|l| !l.starts_with("--")) {
            match (line.strip_prefix("    "), plans.last_mut()) {
                _ if line.starts_with('#') => {}
                (Some(line), Some((_, lines))) => lines.push(line),
                _ => plans.push((made(line), Vec::new())),
            }
        }
        let plans: Vec<Made> = plans
            .into_iter()
            .map(|(mut plan, lines)| {
                plan.say(&lines);
                plan
            })
            .collect();
        let at = |file: &str| {
            let at = plans.iter().position(|p| p.path == file);
            at.unwrap_or_else(|| panic!("{name}: no plan {file}"))
        };
        let (order, stands) = both(&plans);
        let mut first = true;
        while let Some(what) = lines.next() {
            let files: Vec<usize> = what
                .strip_prefix("-- ")
                .map_or_else(Vec::new, |files| files.split(", ").map(at).collect());
            let answer = match files[..] {
                [] => shown_list(&order, &stands, None),
                _ if first => shown_list(&order, &stands, Some(&files)),
                [plan] => shown_box(&order, &stands, plan),
                _ => panic!("{name}: one plan is opened at a time"),
            };
            first = false;
            let mut wanted = String::new();
            while let Some(line) = lines.next_if(|l| !l.starts_with("--")) {
                wanted.push_str(line);
                wanted.push('\n');
            }
            if answer != wanted {
                wrong.push(format!(
                    "== {name}\n{what}\n---- wanted\n{wanted}---- is\n{answer}"
                ));
            }
        }
    }
    (cases.len(), wrong)
}

#[test]
fn each_case_of_the_file_is_shown_as_it_says() {
    let (cases, wrong) = wrong(include_str!("cases.txt"));
    assert_eq!(cases, 124);
    assert!(
        wrong.is_empty(),
        "{} are different.\n{}",
        wrong.len(),
        wrong.join("\n")
    );
}

#[test]
fn a_tag_shows_the_session_that_says_the_most() {
    let on_it = |group| Some(OnIt { group, who: None });
    let quiet = on_it(SessionGroup::Quiet);
    let working = on_it(SessionGroup::Working);
    let whole = Made::new("plans/a.md", "A", (0, 0, 1), &[]);
    let part = Made::new("plans/b.md", "B", (0, 0, 1), &["Part of: plans/a.md"]);
    for (on_whole, on_part, tag) in [
        (&working, &working, Some(0)),
        (&on_it(SessionGroup::NeedsYou), &working, Some(0)),
        (&quiet, &working, Some(1)),
        (&None, &working, Some(1)),
        (&quiet, &quiet, Some(0)),
        (&None, &quiet, None),
        (&None, &None, None),
    ] {
        let mut plans = [whole.clone(), part.clone()];
        plans[0].session.clone_from(on_whole);
        plans[1].session.clone_from(on_part);
        let (order, stands) = both(&plans);
        let row = row(&order, &stands, 0, true);
        assert_eq!(row.tag, tag, "{on_whole:?}, {on_part:?}");
    }
}

// ---- Which plan a path means ----

/// What one plan at `path` waits for beside these other plans, as text.
fn waits_of(path: &str, line: &str, others: &[&str]) -> String {
    let mut plans = vec![Made::new(path, "This one", (0, 0, 1), &[line])];
    plans.extend(others.iter().map(|o| Made::new(o, o, (0, 0, 1), &[])));
    let (order, _) = both(&plans);
    let at = &order.placed[0];
    let mut out: Vec<String> = at
        .waits
        .iter()
        .map(|w| match &w.on {
            On::Plan(plan) => plans[*plan].path.clone(),
            On::You(what) => format!("you: {what}"),
            On::Person { who, what } => format!("{who}: {what}"),
            On::Words(words) => format!("words: {words}"),
            On::Several { name, count } => format!("{count} plans: {name}"),
            On::Private { who, mine } => format!("private, {who:?}, mine: {mine}"),
        })
        .collect();
    out.extend(at.missing.iter().map(|m| format!("not there: {}", m.path)));
    if at.notes.contains(&Note::NamesPrivate) {
        out.push("others read the name".into());
    }
    out.join("; ")
}

#[test]
fn a_path_means_the_plan_that_its_reader_may_see() {
    let files = [
        "plans/order.md",
        "personal/plans/order.md",
        "personal/plans/prices.md",
        "plans/shop/readme.md",
        "plans/till/readme.md",
        "personal/notes/x.md",
    ];
    let (mine, shared) = ("personal/plans/a.md", "plans/a.md");
    for (written, plan, means) in [
        ("plans/order.md", mine, "plans/order.md"),
        ("plans/prices.md", mine, "personal/plans/prices.md"),
        (
            "personal/plans/prices.md",
            shared,
            "private, None, mine: true; others read the name",
        ),
        ("personal/plans/x.md", shared, "private, None, mine: false"),
        ("prices.md", mine, "personal/plans/prices.md"),
        ("readme.md", shared, "2 plans: readme.md"),
        ("order.md", shared, "plans/order.md"),
        ("order.md", mine, "2 plans: order.md"),
        ("docs/x.md", shared, "words: docs/x.md"),
        ("PLANS/Order.md", shared, "plans/order.md"),
        // In a shared plan these are not there. The reader whose private plan has the name is
        // told that others read it.
        (
            "plans/prices.md",
            shared,
            "not there: plans/prices.md; others read the name",
        ),
        (
            "prices.md",
            shared,
            "not there: prices.md; others read the name",
        ),
        ("plans/gone.md", shared, "not there: plans/gone.md"),
        ("plans/gone.md", mine, "not there: plans/gone.md"),
        // Of a file outside of the project only the name is said.
        (
            "/Users/ana/shop/plans/stock.md",
            shared,
            "not there: stock.md",
        ),
        ("C:\\shop\\docs\\stock.md", mine, "words: stock.md"),
        // No plan, though the list has it.
        ("personal/notes/x.md", mine, "words: personal/notes/x.md"),
    ] {
        let line = format!("Waits for: {written}");
        assert_eq!(waits_of(plan, &line, &files), means, "{written} in {plan}");
    }
}

#[test]
fn a_path_into_the_folder_of_another_project_finds_no_plan_here() {
    let files = ["plans/prices.md", "personal/plans/costs.md"];
    let (mine, shared) = ("personal/plans/a.md", "plans/a.md");
    for (written, plan, means) in [
        (
            "/Users/sam/rondun/projects/shop/plans/prices.md",
            shared,
            "plans/prices.md",
        ),
        (
            r"C:\Users\sam\rondun\projects\Shop\plans\prices.md",
            shared,
            "plans/prices.md",
        ),
        (
            ".rondun/files/shop/plans/prices.md",
            mine,
            "plans/prices.md",
        ),
        (
            "/Users/sam/rondun/projects/shop/plans/costs.md",
            mine,
            "personal/plans/costs.md",
        ),
        (
            "/Users/sam/rondun/projects/brand/plans/prices.md",
            shared,
            "not there: prices.md",
        ),
        (
            ".rondun/files/brand/plans/prices.md",
            mine,
            "not there: prices.md",
        ),
        (
            "/Users/sam/rondun/projects/brand/prices.md",
            mine,
            "not there: prices.md",
        ),
        (
            "/Users/sam/rondun/projects/brand/personal/plans/costs.md",
            shared,
            "private, None, mine: false",
        ),
        // A path of this project that names no plan is said from its top.
        (
            "/Users/sam/rondun/projects/shop/plans/gone.md",
            shared,
            "not there: plans/gone.md",
        ),
    ] {
        let line = format!("Waits for: {written}");
        assert_eq!(waits_of(plan, &line, &files), means, "{written} in {plan}");
    }
}

#[test]
fn a_project_is_known_by_its_folder_and_by_its_name() {
    for (written, found) in [("shop-2", true), ("Körbe", true), ("shop", false)] {
        let line = format!("Waits for: /Users/sam/rondun/projects/{written}/plans/b.md");
        let plans = [
            Made::new("plans/a.md", "A", (0, 0, 1), &[&line]),
            Made::new("plans/b.md", "B", (0, 0, 1), &[]),
        ];
        let mut facts = facts(&plans);
        for f in &mut facts {
            (f.project_name, f.folder) = ("körbe", "shop-2");
        }
        let order = plan_order(&facts, ME);
        assert_eq!(order.plans[0].on == [1], found, "{written}");
    }
}

#[test]
fn an_accent_can_be_written_in_two_ways() {
    let (one, two) = ("plans/dise\u{f1}o.md", "plans/disen\u{303}o.md");
    for (written, file) in [(one, two), (two, one)] {
        let line = format!("Waits for: {written}");
        assert_eq!(waits_of("plans/a.md", &line, &[file]), file);
        let part = Made::new(
            "plans/a.md",
            "A",
            (0, 0, 1),
            &[&format!("Part of: {written}")],
        );
        let (order, _) = both(&[part, Made::new(file, "B", (0, 0, 1), &[])]);
        assert_eq!(order.placed[0].whole, Some(1));
    }
    // Without the accent it is another file.
    assert_eq!(
        waits_of("plans/a.md", "Waits for: plans/diseno.md", &[one]),
        "not there: plans/diseno.md"
    );
}

#[test]
fn a_person_is_known_by_a_name_without_its_accents() {
    for (me, who, known) in [
        ("José Núñez", "@jose", true),
        ("José Núñez", "@Jose\u{301}", true),
        ("Jose\u{301} Nun\u{303}ez", "@José-Núñez", true),
        ("Jose Nunez", "@JOSÉ", true),
        ("María-José Paz", "@Maria-Jose", true),
        ("Søren Lund", "@soren", true),
        ("Ana García", "@Ana-Garcia", true),
        ("Ana García", "@Anna", false),
        ("José Núñez", "@Jos", false),
    ] {
        let line = format!("Waits for: {who}: buy tape");
        let plans = [Made::new("plans/a.md", "A", (0, 0, 1), &[&line])];
        let order = plan_order(&facts(&plans), Some(me));
        let is_me = matches!(order.placed[0].waits[0].on, On::You(_));
        assert_eq!(is_me, known, "{who} for {me}");
    }
}

#[test]
fn a_plan_that_moved_between_private_and_shared_is_found_by_a_private_one() {
    let shared = ["plans/x.md"];
    let mine = ["personal/plans/x.md"];
    for line in ["Waits for: plans/x.md", "Waits for: personal/plans/x.md"] {
        assert_eq!(waits_of("personal/plans/a.md", line, &shared), shared[0]);
        assert_eq!(waits_of("personal/plans/a.md", line, &mine), mine[0]);
    }
    let private = "private, None, mine: false";
    assert_eq!(
        waits_of("plans/a.md", "Waits for: personal/plans/x.md", &shared),
        private
    );
}

#[test]
fn a_second_file_with_the_same_name_changes_only_waits_by_name() {
    let (one, two) = (
        ["plans/stock.md"],
        ["plans/stock.md", "plans/till/stock.md"],
    );
    for (line, before, after) in [
        ("Waits for: stock.md", "plans/stock.md", "2 plans: stock.md"),
        (
            "Waits for: plans/stock.md",
            "plans/stock.md",
            "plans/stock.md",
        ),
    ] {
        assert_eq!(waits_of("plans/a.md", line, &one), before);
        assert_eq!(waits_of("plans/a.md", line, &two), after);
    }
    // Another project's plan is never meant.
    let mut plans = vec![
        Made::new("plans/a.md", "A", (0, 0, 1), &["Waits for: plans/b.md"]),
        Made::new("plans/b.md", "B", (0, 0, 1), &[]),
    ];
    plans[1].project = "brand".into();
    let (order, _) = both(&plans);
    assert_eq!(order.placed[0].missing[0].path, "plans/b.md");
}

#[test]
fn the_owner_is_the_reader_only_in_a_private_plan() {
    let (mine, shared) = ("personal/plans/a.md", "plans/a.md");
    for (line, plan, means) in [
        ("Waits for: the owner: buy tape", mine, "you: buy tape"),
        ("Waits for: me: buy tape", mine, "you: buy tape"),
        (
            "Waits for: me: buy tape",
            shared,
            "words: the owner: buy tape",
        ),
        ("Waits for: @sam: buy tape", shared, "you: buy tape"),
        ("Waits for: @Sam-Reed: buy tape", shared, "you: buy tape"),
        ("Waits for: @reed: buy tape", shared, "@reed: buy tape"),
        ("Waits for: @Samuel: buy tape", shared, "@Samuel: buy tape"),
        (
            "Waits for: @Ana: a private plan",
            shared,
            "private, Some(\"@Ana\"), mine: false",
        ),
        // Who says so of himself still sees no more than the others.
        (
            "Waits for: @Sam: a private plan",
            mine,
            "private, Some(\"@Sam\"), mine: false",
        ),
        (
            "Waits for: @Ana: a private plan for the shop",
            shared,
            "@Ana: a private plan for the shop",
        ),
    ] {
        assert_eq!(waits_of(plan, line, &[]), means, "{line} in {plan}");
    }
    // Without a name nobody is the reader.
    let plans = [Made::new(
        shared,
        "A",
        (0, 0, 1),
        &["Waits for: @Sam: buy tape"],
    )];
    let order = plan_order(&facts(&plans), None);
    assert!(matches!(order.placed[0].waits[0].on, On::Person { .. }));
}

#[test]
fn items_that_mean_one_plan_are_one_wait_with_all_their_texts() {
    let plans = [
        Made::new(
            "personal/plans/a.md",
            "A",
            (0, 0, 1),
            &[
                "Waits for: plans/b.md, `plans/b.md`",
                "Waits for: [B](b.md), the owner: buy tape",
                "Waits for: me: buy tape",
                "Waits for: plans/gone.md, gone.md, plans/done.md",
                "Waits for: Gone.md, PLANS/done.md",
            ],
        ),
        Made::new("plans/b.md", "B", (0, 0, 1), &[]),
        Made::new("plans/done.md", "Done", (1, 0, 0), &[]),
    ];
    let (order, _) = both(&plans);
    let at = &order.placed[0];
    let texts = |wait: &OpenWait| wait.written.join(" + ");
    assert_eq!(at.waits.len(), 2);
    assert_eq!(texts(&at.waits[0]), "plans/b.md + `plans/b.md` + [B](b.md)");
    assert_eq!(texts(&at.waits[1]), "the owner: buy tape + me: buy tape");
    assert_eq!(at.over, [2]);
    let gone: Vec<String> = at.missing.iter().map(|m| m.written.join(" + ")).collect();
    assert_eq!(gone, ["plans/gone.md", "gone.md + Gone.md"]);
    // One press on a button ends all of them.
    let ends = order.waits_to_end(0).into_iter().map(|w| w.written);
    let all = at.waits.iter().map(|w| w.written.clone());
    let all = all.chain(at.missing.iter().map(|m| m.written.clone()));
    assert!(ends.eq(all));
    // One who removes a wait sees which of two with one name it is.
    let two = [
        "Waits for: personal/plans/x.md, personal/plans/y.md",
        "Waits for: @Luis: order paper",
        "Waits for: @Ana: order paper",
    ];
    let (order, stands) = both(&[Made::new("plans/a.md", "A", (0, 0, 1), &two)]);
    let names = order.waits_to_end(0).into_iter().map(|w| w.name);
    assert_eq!(
        names.collect::<Vec<_>>(),
        [
            "a private plan (1 of 2)",
            "a private plan (2 of 2)",
            "order paper (1 of 2)",
            "order paper (2 of 2)",
        ]
    );
    let opened = shown_box(&order, &stands, 0);
    assert!(opened.contains("**A private plan (2 of 2)** [Remove wait]"));
    // Two private plans are two, though they are called the same.
    let shared = "Waits for: personal/plans/x.md, personal/plans/y.md";
    let private = "private, None, mine: false";
    assert_eq!(
        waits_of("plans/a.md", shared, &[]),
        format!("{private}; {private}")
    );
}

// ---- What may be written ----

/// Whether plan `a` may wait for `b`, and whether it may be made a part of `b`.
fn both_may(plans: &[Made], a: usize, b: usize) -> [Result<(), WhyNot>; 2] {
    let facts = facts(plans);
    let path = &plans[b].path;
    let changes = [
        LineChange::Wait(&Waited::Path(path.clone())),
        LineChange::PartOf(path),
    ];
    changes.map(|change| {
        let mut new = plans[a].clone();
        new.change(change);
        may(&facts, ME, a, &new.lines, Some(b))
    })
}

#[test]
fn a_plan_that_can_not_be_chosen_says_why() {
    let plan = |path: &str, steps, lines: &[&str]| Made::new(path, path, steps, lines);
    let mut plans = vec![
        plan("plans/orders.md", (0, 0, 1), &["Waits for: plans/mails.md"]),
        plan("plans/mails.md", (0, 0, 1), &[]),
        plan("plans/cards.md", (1, 0, 1), &["Waits for: plans/hours.md"]),
        plan("plans/hours.md", (0, 0, 1), &[]),
        plan("plans/spring.md", (0, 0, 1), &[]),
        plan("plans/home.md", (0, 0, 1), &["Part of: plans/spring.md"]),
        plan("plans/ideas.md", (0, 0, 0), &["Part of: plans/spring.md"]),
        plan("plans/logo.md", (1, 0, 0), &[]),
        plan("plans/notes.md", (0, 0, 0), &[]),
        // The list can have files that are no plans, and plans of other projects.
        plan("docs/notes.md", (0, 0, 1), &[]),
        plan("docs/done.md", (1, 0, 0), &[]),
        plan("plans/brand.md", (0, 0, 1), &[]),
        // In a line `%20` is a space.
        plan("plans/a%20b.md", (0, 0, 1), &[]),
    ];
    plans[4].title = "Spring launch".into();
    plans[11].project = "brand".into();
    let [orders, mails, cards, hours, spring, home, ideas, logo] = [0, 1, 2, 3, 4, 5, 6, 7];
    let [notes, doc, done_doc, brand, odd] = [8, 9, 10, 11, 12];
    let both_ways = |why: fn() -> WhyNot| (Err(why()), Err(why()));
    let (no_plan, not_here) = (
        both_ways(|| WhyNot::NoPlan),
        both_ways(|| WhyNot::OtherProject),
    );
    let no_line = both_ways(|| WhyNot::NoLine);
    let goes = || Err(WhyNot::GoesWith("Spring launch".into()));
    for (plan, other, wait, part) in [
        (
            mails,
            orders,
            Err(WhyNot::WaitsForThis),
            Err(WhyNot::WaitsForThis),
        ),
        (
            orders,
            mails,
            Err(WhyNot::WaitsForIt),
            Err(WhyNot::WaitsForIt),
        ),
        (hours, orders, Ok(()), Ok(())),
        // The other one has begun, so it no longer waits. As its part this one still would.
        (hours, cards, Ok(()), Err(WhyNot::WaitsForThis)),
        (hours, hours, Err(WhyNot::ThisPlan), Err(WhyNot::ThisPlan)),
        (
            spring,
            home,
            Err(WhyNot::PartOfThis),
            Err(WhyNot::PartOfThis),
        ),
        (
            home,
            spring,
            Err(WhyNot::ThisIsPartOfIt),
            Err(WhyNot::ThisIsPartOfIt),
        ),
        (home, ideas, goes(), Err(WhyNot::IsPart)),
        (mails, ideas, goes(), Err(WhyNot::IsPart)),
        (mails, logo, Err(WhyNot::Done), Ok(())),
        (mails, home, Ok(()), Err(WhyNot::IsPart)),
        (spring, mails, Ok(()), Err(WhyNot::HasParts)),
        // As a part of a done plan, one without steps would be done with it at once.
        (notes, logo, Err(WhyNot::Done), Err(WhyNot::Done)),
        (notes, spring, Ok(()), Ok(())),
        (mails, doc, no_plan.0.clone(), no_plan.1.clone()),
        (mails, done_doc, no_plan.0, no_plan.1),
        (mails, brand, not_here.0, not_here.1),
        (mails, odd, no_line.0, no_line.1),
        // Nothing holds a plan that is done.
        (logo, mails, Err(WhyNot::ThisIsDone), Ok(())),
    ] {
        let names = (&plans[plan].path, &plans[other].path);
        assert_eq!(both_may(&plans, plan, other), [wait, part], "{names:?}");
    }
    // What does nothing is refused, and what ends a wait may always be written.
    let ask = |plan: usize, change| {
        let mut new = plans[plan].clone();
        new.change(change);
        may(&facts(&plans), ME, plan, &new.lines, None)
    };
    let day = LineChange::Done("2026-12-24");
    assert_eq!(ask(mails, day), Err(WhyNot::StepsSayDone));
    assert_eq!(ask(notes, day), Ok(()));
    let thing = Waited::Named {
        who: "@ana".into(),
        what: "buy tape".into(),
    };
    assert_eq!(ask(logo, LineChange::Wait(&thing)), Err(WhyNot::ThisIsDone));
    assert_eq!(ask(mails, LineChange::Wait(&thing)), Ok(()));
    let mut new = plans[orders].clone();
    new.change(LineChange::NoWait(&["plans/mails.md".into()]));
    assert_eq!(may(&facts(&plans), ME, orders, &new.lines, None), Ok(()));
    assert!(new.lines.waits.is_empty());
}

/// The time of a picker is that of its plans, and not of all plans for each of them.
#[test]
fn only_the_plans_that_can_matter_are_looked_at_for_each_choice() {
    let plans: Vec<Made> = (0..1_000)
        .map(|n| {
            let wait = format!("Waits for: plans/{}.md", n + 1);
            let lines = [wait.as_str()];
            let lines = if n % 5 < 4 { &lines[..] } else { &[] };
            Made::new(
                &format!("plans/{n}.md"),
                &format!("Plan {n}"),
                (0, 0, 1),
                lines,
            )
        })
        .collect();
    let facts = facts(&plans);
    let near = files::Near::of(&facts);
    let mut new = plans[7].clone();
    new.change(LineChange::Wait(&Waited::Path("plans/501.md".into())));
    let near = near.to(&plans[7].path, &new.lines);
    assert_eq!(near, [5, 6, 7, 8, 9, 500, 501, 502, 503, 504]);
}

/// The name that goes into a line is read by one person of the team and by nobody else.
#[test]
fn a_person_is_written_so_that_only_they_know_themselves_by_it() {
    let team = [
        "José Ruiz",
        "Jose Perez",
        "André Roux",
        "Andre Silva",
        "Ana García",
        "Luis O'Neil",
        "You Chen",
        "  Mary-Ann  J. Lee ",
        "Bo",
    ];
    for (name, written) in [
        ("José Ruiz", "@José-Ruiz"),
        ("Jose Perez", "@Jose-Perez"),
        ("André Roux", "@André-Roux"),
        ("Andre Silva", "@Andre-Silva"),
        ("Ana García", "@Ana"),
        ("Luis O'Neil", "@Luis"),
        // `@you` is whose plan it is.
        ("You Chen", "@You-Chen"),
        ("  Mary-Ann  J. Lee ", "@Mary-Ann"),
        ("Bo", "@Bo"),
    ] {
        let who = person_as_written(name, Some(&team));
        assert_eq!(who.as_deref(), Some(written));
        let line = format!("Waits for: {written}: buy tape");
        let plans = [Made::new("personal/plans/a.md", "A", (0, 0, 1), &[&line])];
        let read_by = |me: &&str| {
            let order = plan_order(&facts(&plans), Some(me));
            matches!(order.placed[0].waits[0].on, On::You(_))
        };
        let readers: Vec<&str> = team.into_iter().filter(read_by).collect();
        assert_eq!(readers, [name], "{written}");
    }
    // Nobody else is in it, and nobody knows who is.
    assert_eq!(
        person_as_written("Ana García", Some(&[])).as_deref(),
        Some("@Ana")
    );
    assert_eq!(
        person_as_written("Ana García", None).as_deref(),
        Some("@Ana-García")
    );
    assert_eq!(person_as_written(" (:) ", Some(&[])), None);
}

#[test]
fn what_a_person_does_is_one_line_of_at_most_200_letters() {
    let long = "é".repeat(200);
    let ana = |what: &str| person_does(Some(" @Ana "), what);
    let named = |what: &str| Waited::Named {
        who: "@Ana".into(),
        what: what.into(),
    };
    assert_eq!(ana(" buy tape "), Ok(named("buy tape")));
    assert_eq!(ana(&long), Ok(named(&long)));
    assert_eq!(
        person_does(None, "buy tape"),
        Ok(Waited::Owner("buy tape".into()))
    );
    for what in ["", "  ", &format!("{long}!"), "buy\ntape", "buy\u{7}tape"] {
        assert_eq!(ana(what), Err(ONE_LINE_ONLY), "{what:?}");
    }
}

/// A person in a shared plan has a name, or each reader would take "the owner" for somebody else.
#[test]
fn a_shared_plan_names_the_person_who_does_something() {
    let old = "Waits for: the owner: buy tape";
    let plans = [
        Made::new("plans/a.md", "A", (0, 0, 1), &[]),
        Made::new("personal/plans/b.md", "B", (0, 0, 1), &[]),
        Made::new("plans/c.md", "C", (0, 0, 1), &[old]),
    ];
    let ask = |plan: usize, lines: &[&str]| {
        let mut new = plans[plan].clone();
        new.say(lines);
        may(&facts(&plans), ME, plan, &new.lines, None)
    };
    assert_eq!(ask(0, &[old]), Err(WhyNot::NoName));
    assert_eq!(ask(1, &[old]), Ok(()));
    assert_eq!(ask(0, &["Waits for: @sam: buy tape"]), Ok(()));
    // What stood there may stay.
    assert_eq!(ask(2, &[old, "Waits for: @ana: a paper"]), Ok(()));
}

/// A whole and its part don't wait for each other, so making a part of a plan must not take away
/// what somebody wrote.
#[test]
fn no_choice_takes_away_the_wait_of_another_line() {
    let plan = |path: &str, steps, lines: &[&str]| Made::new(path, path, steps, lines);
    // The whole has one such line already, and the second one would be ignored too.
    let plans = [
        plan(
            "plans/spring.md",
            (0, 0, 1),
            &["Waits for: plans/home.md, plans/mails.md"],
        ),
        plan("plans/home.md", (0, 0, 1), &["Part of: plans/spring.md"]),
        plan("plans/mails.md", (0, 0, 1), &[]),
        plan("plans/cards.md", (0, 0, 1), &[]),
    ];
    assert_eq!(both_may(&plans, 2, 0)[1], Err(WhyNot::WaitsForThis));
    assert_eq!(both_may(&plans, 3, 0)[1], Ok(()));
    // Also when the line names a part without steps, for which its whole stands.
    let plans = [
        plan("plans/spring.md", (0, 0, 1), &[]),
        plan("plans/ideas.md", (0, 0, 0), &["Part of: plans/spring.md"]),
        plan("plans/mails.md", (0, 0, 1), &["Waits for: plans/ideas.md"]),
    ];
    assert_eq!(both_may(&plans, 2, 0)[1], Err(WhyNot::WaitsForIt));
}

/// A person who marked a plan done, or made it a part, can always take that back. What it brings
/// to light is shown.
#[test]
fn a_change_that_chooses_no_plan_is_not_refused_for_a_circle() {
    let plan = |path: &str, steps, lines: &[&str]| Made::new(path, path, steps, lines);
    let mut plans = vec![
        plan(
            "plans/a.md",
            (0, 0, 0),
            &["Waits for: plans/b.md", "Done: 2026-12-24"],
        ),
        plan("plans/b.md", (0, 0, 1), &["Waits for: plans/a.md"]),
    ];
    let mut new = plans[0].clone();
    new.change(LineChange::NotDone);
    assert_eq!(may(&facts(&plans), ME, 0, &new.lines, None), Ok(()));
    plans[0] = new;
    assert_eq!(both(&plans).0.circles().len(), 2);
}

#[test]
fn a_plan_that_stays_done_can_not_be_taken_back() {
    let plan = |path: &str, steps, lines: &[&str]| Made::new(path, path, steps, lines);
    let done = "Done: 2026-12-24";
    let plans = [
        // Its whole is done, and so is every part without steps and lines.
        plan("plans/spring.md", (1, 0, 0), &[]),
        plan(
            "plans/ideas.md",
            (0, 0, 0),
            &["Part of: plans/spring.md", done],
        ),
        // All its parts are done.
        plan("plans/summer.md", (0, 0, 0), &[done]),
        plan("plans/home.md", (2, 0, 0), &["Part of: plans/summer.md"]),
    ];
    let ask = |plan: usize| {
        let mut new = plans[plan].clone();
        new.change(LineChange::NotDone);
        may(&facts(&plans), ME, plan, &new.lines, None)
    };
    assert_eq!(ask(1), Err(WhyNot::GoesWith("plans/spring.md".into())));
    assert_eq!(ask(2), Err(WhyNot::PartsAreDone));
}

#[test]
fn a_circle_through_a_third_plan_can_not_be_written() {
    let plan = |path: &str, steps, lines: &[&str]| Made::new(path, path, steps, lines);
    let chain = |steps| {
        [
            plan("plans/spring.md", steps, &[]),
            plan("plans/home.md", (0, 0, 1), &["Waits for: plans/cards.md"]),
            plan("plans/cards.md", (0, 0, 1), &["Waits for: plans/spring.md"]),
        ]
    };
    let (circle, fine) = (Err(WhyNot::WaitsForThis), Ok(()));
    // Without steps the whole would be done by its part, which waits for it.
    assert_eq!(
        both_may(&chain((0, 0, 0)), 1, 0)[1],
        Err(WhyNot::WaitsForIt)
    );
    assert_eq!(both_may(&chain((0, 0, 1)), 1, 0)[1], fine);
    assert_eq!(both_may(&chain((0, 0, 1)), 0, 1)[0], circle);
    // A circle that is there already refuses nothing that has no part in it.
    let mut plans = vec![
        plan("plans/a.md", (0, 0, 1), &["Waits for: plans/b.md"]),
        plan("plans/b.md", (0, 0, 1), &["Waits for: plans/a.md"]),
        plan("plans/c.md", (0, 0, 1), &[]),
        plan("plans/a.md", (0, 0, 1), &[]),
    ];
    plans[3].project = "brand".into();
    assert_eq!(both_may(&plans, 2, 0), [Ok(()), Ok(())]);
    // The plan of another project with the same path is another plan.
    let other = Err(WhyNot::OtherProject);
    assert_eq!(both_may(&plans, 2, 3), [other.clone(), other]);
}

/// The shared plan names the private one already. Its reader is told, as the row does it, before the
/// private one closes the circle.
#[test]
fn a_circle_over_a_private_plan_can_not_be_written() {
    let plan = |path: &str, lines: &[&str]| Made::new(path, path, (0, 0, 1), lines);
    let (this, fine) = (Err(WhyNot::WaitsForThis), Ok(()));
    let mut plans = vec![
        plan("personal/plans/cards.md", &[]),
        plan("plans/points.md", &["Waits for: personal/plans/cards.md"]),
        plan("plans/mails.md", &["Waits for: plans/points.md"]),
        plan("plans/hours.md", &[]),
    ];
    assert_eq!(both_may(&plans, 0, 1)[0], this);
    assert_eq!(both_may(&plans, 0, 2), [this.clone(), this.clone()]);
    assert_eq!(both_may(&plans, 0, 3), [fine.clone(), fine.clone()]);
    // Also for a shared plan in the middle. Who doesn't have the private one is not refused.
    plans[0].say(&["Waits for: plans/hours.md"]);
    assert_eq!(both_may(&plans, 3, 2)[0], this);
    assert_eq!(both_may(&plans[1..], 2, 1)[0], fine);
}

#[test]
fn a_shared_plan_can_not_be_given_the_name_of_a_private_one() {
    let plans = [
        Made::new("plans/a.md", "A", (0, 0, 1), &[]),
        Made::new("personal/plans/prices.md", "Prices", (0, 0, 1), &[]),
        Made::new("personal/plans/b.md", "B", (0, 0, 1), &[]),
        Made::new("plans/c.md", "C", (0, 0, 1), &["Waits for: prices.md"]),
    ];
    let ask = |plan: usize, line: &str, picked| {
        let mut new = plans[plan].clone();
        new.say(&[line]);
        may(&facts(&plans), ME, plan, &new.lines, picked)
    };
    for line in [
        "Waits for: personal/plans/prices.md",
        "Waits for: personal/plans/somebodys.md",
        "Waits for: prices.md",
        "Waits for: @ana: read personal/plans/prices.md",
        "Waits for: nothing (done: read `personal/plans/prices.md`)",
        "Part of: personal/plans/prices.md",
    ] {
        assert_eq!(ask(0, line, None), Err(WhyNot::OnlyYou), "{line}");
        assert_eq!(ask(0, line, Some(1)), Err(WhyNot::OnlyYou), "{line}");
        assert_eq!(ask(2, line, None), Ok(()), "{line}");
    }
    // The name stood there before, so nobody learns it by this.
    assert_eq!(ask(3, "Waits for: prices.md, plans/a.md", None), Ok(()));
    assert_eq!(ask(0, "Waits for: @ana: a private plan", None), Ok(()));
    // But it can't be waited for by it either.
    let again = ask(3, "Waits for: prices.md", Some(1));
    assert_eq!(again, Err(WhyNot::OnlyYou));
    // A plan that is done can be a whole, so that is not what stands in the way.
    let mut done = plans.clone();
    done[1].steps = (1, 0, 0);
    assert_eq!(both_may(&done, 0, 1)[1], Err(WhyNot::OnlyYou));
}

// ---- The menu, and the line after a change ----

/// The menu of a plan: its lines with ` · ` between them, its groups with ` | `.
fn shown_menu(plans: &[Made], plan: usize, can_change: bool) -> String {
    let (order, stands) = both(plans);
    let groups = menu(&order, &stands, plan, can_change).into_iter();
    let groups = groups.map(|lines| {
        let words: Vec<String> = lines.iter().map(MenuLine::words).collect();
        words.join(" · ")
    });
    groups.collect::<Vec<_>>().join(" | ")
}

#[test]
fn a_menu_has_only_lines_that_can_be_used() {
    let on = |group| Some(OnIt { group, who: None });
    let mut plans = vec![
        Made::new(
            "personal/plans/orders.md",
            "Order online",
            (0, 0, 2),
            &[
                "Waits for: plans/spring.md, plans/stock.md, readme.md",
                "Waits for: @Luis: order two scanners",
                "Waits for: @Ana: a private plan",
                "Waits for:",
            ],
        ),
        Made::new("plans/spring.md", "Spring launch", (0, 0, 0), &[]),
        Made::new(
            "plans/home.md",
            "Spring launch: the home page",
            (1, 0, 1),
            &["Part of: plans/spring.md"],
        ),
        Made::new(
            "plans/ideas.md",
            "Ideas",
            (0, 0, 0),
            &["Part of: plans/spring.md"],
        ),
        Made::new(
            "plans/cups.md",
            "Count the cups",
            (0, 0, 0),
            &["Done: 2026-12-24"],
        ),
        Made::new("plans/logo.md", "A new logo", (3, 0, 0), &[]),
        Made::new("notes/till.md", "The till", (0, 0, 1), &[]),
    ];
    for (plan, menu) in [
        (
            0,
            "Open plan | Add a wait… · Make it part of… · Remove wait for Spring launch · \
             Remove wait for order two scanners · Remove wait for @Ana: a private plan · \
             Remove wait for something · Remove wait for plans/stock.md · \
             Remove wait for readme.md | Start anyway",
        ),
        (1, "Open plan | Add a wait… | Mark done"),
        (
            2,
            "Open plan | Add a wait… · Make it part of… · Remove from Spring launch",
        ),
        (
            3,
            "Open plan | Add a wait… · Make it part of… · Remove from Spring launch | Mark done",
        ),
        (4, "Open plan | Make it part of… | Not done after all"),
        (5, "Open plan | Make it part of…"),
        // No line of the order means a file outside of a folder plans.
        (6, "Open plan"),
    ] {
        assert_eq!(shown_menu(&plans, plan, true), menu, "{}", plans[plan].path);
    }
    // A session saves its plan by itself: its lines can't be changed here.
    assert_eq!(shown_menu(&plans, 0, false), "Open plan | Start anyway");
    assert_eq!(shown_menu(&plans, 4, false), "Open plan");
    // Somebody works on it.
    plans[0].session = on(SessionGroup::Working);
    assert!(!shown_menu(&plans, 0, true).contains(START_ANYWAY));
    // It has begun, and its row says Continue.
    plans[0].session = None;
    plans[0].steps = (1, 0, 1);
    assert!(!shown_menu(&plans, 0, true).contains(START_ANYWAY));
    // It would stay done with its whole.
    plans[1].say(&["Done: 2026-12-24"]);
    plans[3].say(&["Part of: plans/spring.md", "Done: 2026-12-24"]);
    assert!(!shown_menu(&plans, 3, true).contains(NOT_DONE_AFTER_ALL));
    // Alone in its project it can be part of nothing: no plan of another project counts, nor a
    // file that no line can mean.
    let mut few = plans.split_off(4);
    assert!(shown_menu(&few, 0, true).contains(MAKE_PART_OF));
    few[1].project = "brand".into();
    assert_eq!(shown_menu(&few, 0, true), "Open plan | Not done after all");
}

#[test]
fn a_plan_that_a_session_saves_offers_no_change_of_its_lines() {
    let on = |group| Some(OnIt { group, who: None });
    let plan = |steps, lines: &[&str]| {
        let mut plans = vec![
            Made::new("personal/plans/a.md", "A", steps, lines),
            Made::new(
                "personal/plans/b.md",
                "B",
                (0, 0, 1),
                &["Waits for: personal/plans/a.md"],
            ),
            Made::new("plans/c.md", "C", (0, 0, 1), &[]),
            Made::new("personal/plans/d.md", "D", (0, 0, 1), &["Part of: a.md"]),
        ];
        // No line means it, and none in it is changed here.
        plans.push(Made::new("personal/till.md", "The till", steps, lines));
        plans
    };
    let mine = "Waits for: the owner: buy tape";
    let (new, begun) = ((0, 0, 1), (1, 0, 1));
    for (steps, lines, session, may, may_not) in [
        (new, &[mine][..], None, I_DID_IT, "-"),
        (begun, &[mine], None, I_DID_IT, CONTINUE),
        (begun, &[mine], on(SessionGroup::Quiet), I_DID_IT, CONTINUE),
        (begun, &[mine], on(SessionGroup::Working), I_DID_IT, "-"),
        (
            begun,
            &[mine],
            on(SessionGroup::NeedsYou),
            I_DID_IT,
            "Continue now",
        ),
        (new, &["Waits for: b.md"], None, DO_THIS_FIRST, "-"),
        (new, &["Waits for: c.md"], None, "-", "-"),
        (new, &[], None, START, START),
        (begun, &["Waits for: c.md"], None, CONTINUE, CONTINUE),
    ] {
        let mut plans = plan(steps, lines);
        for made in [0, 4] {
            plans[made].session.clone_from(&session);
        }
        let (order, stands) = both(&plans);
        let button = |plan, can_change| {
            let row = row(&order, &stands, plan, can_change);
            shown_button(&row.button).0
        };
        assert_eq!(button(0, true), may, "{lines:?}, {session:?}");
        assert_eq!(button(0, false), may_not, "{lines:?}, {session:?}");
        let outside = [true, false].map(|can_change| button(4, can_change));
        assert!(
            !outside.contains(&I_DID_IT) && !outside.contains(&DO_THIS_FIRST),
            "{lines:?}, {session:?}"
        );
        // The box says the same, with nothing to press.
        for plan in 0..plans.len() {
            let mut rows = opened(&order, &stands, plan, true);
            let items = rows.iter_mut().flat_map(|r| &mut r.items);
            items.for_each(|item| item.button = None);
            assert_eq!(opened(&order, &stands, plan, false), rows);
        }
    }
}

#[test]
fn the_line_after_a_change_names_what_can_start_and_what_still_holds() {
    let after = |plans: &[Made], plan: usize, change: LineChange<'_>, what| {
        let mut new = plans.to_vec();
        new[plan].change(change);
        let ((order, stands), (was, stood)) = (both(&new), both(plans));
        then(what, plan, (&was, &stood), (&order, &stands))
    };
    let can = |names: &[&str]| Then::CanStart(names.iter().map(|n| (*n).to_owned()).collect());
    let tape = ["the owner: buy tape".to_owned()];
    let done = |plans: &[Made]| after(plans, 0, LineChange::DidIt(&tape), PlanChange::DidIt);
    let mine = |lines: &[&str]| {
        let mut all = vec!["Waits for: the owner: buy tape"];
        all.extend(lines);
        [
            Made::new("personal/plans/a.md", "A", (0, 0, 1), &all),
            Made::new("personal/plans/b.md", "B", (0, 0, 1), &[]),
            Made::new("personal/plans/c.md", "C", (0, 0, 1), &[]),
            Made::new("personal/plans/d.md", "D", (0, 0, 1), &[]),
        ]
    };
    for (lines, left) in [
        (&[][..], can(&["A"])),
        (&["Waits for: b.md"], Then::StillWaits("B".into())),
        (
            &["Waits for: b.md, c.md"],
            Then::StillWaits("B and C".into()),
        ),
        (
            &["Waits for: b.md, c.md, d.md"],
            Then::StillWaits("B, C and 1 more".into()),
        ),
        (
            &["Waits for: b.md", "Waits for: the owner: sign the contract"],
            Then::StillWaits("you: sign the contract, and for B".into()),
        ),
        (
            &["Waits for: @Luis: order two scanners"],
            Then::StillWaits("@Luis: order two scanners".into()),
        ),
        (
            &["Waits for: @Ana: a private plan"],
            Then::StillWaits("@Ana: a private plan".into()),
        ),
        (&["Waits for:"], Then::StillWaits("something".into())),
        // It waits with its whole, or stands under another title.
        (&["Waits for: gone.md"], can(&["A"])),
    ] {
        assert_eq!(done(&mine(lines)), left, "{lines:?}");
    }
    let mut begun = mine(&["Waits for: b.md"]);
    begun[0].steps = (1, 0, 1);
    assert_eq!(done(&begun), Then::Nothing);
    let mut held = mine(&["Part of: b.md"]);
    held[1].say(&["Waits for: c.md"]);
    assert_eq!(done(&held), Then::Nothing);

    // Marked done, also as the last part of what others wait for.
    let day = LineChange::Done("2026-12-24");
    let plans = [
        Made::new("plans/cups.md", "Cups", (0, 0, 0), &["Part of: spring.md"]),
        Made::new("plans/spring.md", "Spring launch", (0, 0, 0), &[]),
        Made::new("plans/a.md", "A", (0, 0, 1), &["Waits for: cups.md"]),
        Made::new("plans/b.md", "B", (0, 0, 1), &["Waits for: spring.md"]),
        Made::new(
            "plans/c.md",
            "C",
            (0, 0, 1),
            &["Waits for: spring.md, d.md"],
        ),
        Made::new("plans/d.md", "D", (0, 0, 1), &[]),
        Made::new("plans/e.md", "E", (0, 1, 1), &["Waits for: cups.md"]),
    ];
    let marked = after(&plans, 0, day, PlanChange::Done);
    assert_eq!(marked, can(&["A", "B"]));
    let alone = after(&plans[..2], 0, day, PlanChange::Done);
    assert_eq!(alone, can(&[]));
    let wait = LineChange::NoWait(&["cups.md".to_owned()]);
    let removed = after(&plans, 2, wait, PlanChange::NoWait);
    assert_eq!(removed, Then::Nothing);
}

// ---- What others must not read ----

#[test]
fn a_path_through_personal_is_taken_out_of_the_words_of_a_shared_plan() {
    for (words, read) in [
        (
            "read personal/plans/a.md first",
            "read a private plan first",
        ),
        ("(personal/plans/a.md)", "(a private plan)"),
        (
            "`Personal/plans/two words.md`, personal\\notes\\x, then go",
            "`a private plan`, a private plan, then go",
        ),
        (
            "see /Users/sam/rondun/projects/shop/personal/x",
            "see a private plan",
        ),
        ("read personal/plans/two words.md", "read a private plan"),
        (
            "read personal/plans/prices, then plans/b.md",
            "read a private plan, then plans/b.md",
        ),
        (
            "read personal/plans/prices and plans/b.md",
            "read a private plan and plans/b.md",
        ),
        (
            "read personal/plans/prices. Then b.md",
            "read a private plan. Then b.md",
        ),
        ("see:personal/plans/a.md", "see:a private plan"),
        ("look--personal/plans/a.md", "look--a private plan"),
        ("ask @personal/plans/a.md", "ask a private plan"),
        ("read personal/notes.txt!", "read a private plan!"),
        (
            "read “personal/prices, two.md” first",
            "read “a private plan” first",
        ),
        ("open ~/personal/prices", "open a private plan"),
        // No folder of this name.
        ("buy personal cards", "buy personal cards"),
        (
            "impersonal/a and non-personal/b",
            "impersonal/a and non-personal/b",
        ),
        ("ask about “Körbe”", "ask about “Körbe”"),
        // The words of somebody who writes "or" as a stroke.
        (
            "agree on the personal/business split",
            "agree on the personal/business split",
        ),
        (
            "split personal/team costs, then write them into plans/costs.md",
            "split personal/team costs, then write them into plans/costs.md",
        ),
        (
            "put the personal/ photos away, print the flyers and then read plans/b.md",
            "put the personal/ photos away, print the flyers and then read plans/b.md",
        ),
        (
            "sort work/personal/family time",
            "sort work/personal/family time",
        ),
    ] {
        let line = format!("Waits for: @ana: {words}");
        assert_eq!(waits_of("plans/a.md", &line, &[]), format!("@ana: {read}"));
        assert_eq!(
            waits_of("personal/plans/a.md", &line, &[]),
            format!("@ana: {words}")
        );
    }
}

/// Every text that the screens have for these plans.
fn all_texts(plans: &[Made]) -> String {
    let (order, stands) = both(plans);
    let mut out = shown_list(&order, &stands, None);
    let all: Vec<usize> = (0..plans.len()).collect();
    out.push_str(&shown_list(&order, &stands, Some(&all)));
    for plan in all {
        out.push_str(&shown_box(&order, &stands, plan));
        for wait in order.waits_to_end(plan) {
            out.push_str(&format!("{REMOVE_WAIT_FOR}: {}\n", wait.name));
        }
    }
    out
}

#[test]
fn a_shared_plan_never_shows_the_title_or_the_path_of_a_private_one() {
    let warned = NAMES_PRIVATE;
    for (line, by_name) in [
        ("Waits for: personal/plans/lamps.md", false),
        ("Waits for: PERSONAL\\Plans\\Lamps.md", false),
        (
            "Waits for: /Users/sam/rondun/projects/shop/personal/plans/lamps.md",
            false,
        ),
        ("Waits for: [the lamps](personal/plans/lamps.md)", false),
        ("Waits for: the owner: read personal/plans/lamps.md", false),
        (
            "Waits for: @ana: read `personal/plans/lamps.md` first",
            false,
        ),
        ("Waits for: @sam: read personal/plans/lamps.md", false),
        (
            "Waits for: nothing (done: read personal/plans/lamps.md)",
            false,
        ),
        ("Part of: personal/plans/lamps.md", false),
        // Nobody can know that this name is a private plan's, but its owner.
        ("Waits for: lamps.md", true),
        ("Waits for: plans/lamps.md", true),
        ("Part of: lamps.md", true),
    ] {
        let shared = Made::new("plans/a.md", "Order online", (0, 0, 1), &[line]);
        let private = Made::new(
            "personal/plans/lamps.md",
            "What we paid",
            (0, 0, 1),
            &["Waits for: plans/a.md"],
        );
        let theirs = all_texts(std::slice::from_ref(&shared));
        let mine = all_texts(&[shared.clone(), private.clone()]);
        assert!(mine.contains(warned), "{line}: {mine}");
        assert!(!theirs.contains(warned), "{line}: {theirs}");
        // Nor that the two wait for each other.
        assert!(!theirs.contains(WHICH_WAITS_FOR_THIS), "{line}: {theirs}");
        assert!(
            by_name || !theirs.to_lowercase().contains("lamps.md"),
            "{line}: {theirs}"
        );
        assert!(
            !theirs.to_lowercase().contains("personal"),
            "{line}: {theirs}"
        );
        // The owner's own private plan has its rows; nothing of it stands in those of the other,
        // also when the private one waits for the shared one.
        let mut alone = private.clone();
        alone.say(&[]);
        for (private, waits) in [(alone, false), (private, true)] {
            let (order, stands) = both(&[shared.clone(), private]);
            let mut row = shown_row(&order, &stands, 0) + &shown_box(&order, &stands, 0);
            if waits {
                // What comes after it is its reader's own.
                row = row.replace("After this: **What we paid**", "");
                row = row.replace("  After this\n    **What we paid**\n", "");
            }
            assert!(!row.contains("What we paid"), "{line}: {row}");
            assert!(
                by_name || !row.to_lowercase().contains("lamps.md"),
                "{line}: {row}"
            );
            assert!(!row.to_lowercase().contains("personal"), "{line}: {row}");
            assert_eq!(order.placed[1].parts, [0; 0], "{line}");
        }
    }
}

/// Any sign can stand before a path, and behind it.
#[test]
fn no_sign_around_a_private_path_brings_its_name_to_others() {
    let private = Made::new("personal/plans/lamps.md", "What we paid", (0, 0, 1), &[]);
    let signs = (' '..='~').filter(|c| !c.is_alphanumeric());
    let mut around: Vec<(String, String)> = Vec::new();
    for sign in signs.map(String::from).chain(["**".into(), "see:".into()]) {
        around.push((sign.clone(), String::new()));
        around.push((sign.clone(), sign));
    }
    for (open, close) in [
        "‘’",
        "“”",
        "«»",
        "„“",
        "()",
        "[]",
        "<>",
        "—–",
        "\u{200b}\u{200b}",
    ]
    .map(|pair| pair.split_at(pair.chars().next().map_or(0, char::len_utf8)))
    {
        around.push((open.into(), close.into()));
    }
    let paths = [
        "personal/plans/lamps.md",
        "personal%2Fplans%2Flamps.md",
        r"Personal\plans\Lamps.md",
        "personal/plans/lamps",
        "/Users/sam/rondun/projects/shop/personal/plans/lamps.md",
    ];
    for ((open, close), path) in around
        .iter()
        .flat_map(|a| paths.iter().map(move |p| (a, p)))
    {
        let path = format!("{open}{path}{close}");
        for line in [
            format!("Waits for: {path}"),
            format!("Waits for: plans/b.md, {path}"),
            format!("Waits for: {path}: buy one"),
            format!("Part of: {path}"),
            format!("Waits for: @ana: read {path} first"),
            format!("Waits for: @sam: {path}"),
            format!("Waits for: the owner: read {path}"),
            format!("Waits for: the list in {path}"),
            format!("Waits for: nothing (done: read {path})"),
        ] {
            let mut shared = Made::new("plans/a.md", "Order online", (0, 0, 1), &[]);
            shared.lines = plan_lines::read(std::slice::from_ref(&line));
            let named = shared.lines != PlanLines::default();
            let theirs = all_texts(std::slice::from_ref(&shared)).to_lowercase();
            assert!(!theirs.contains("lamps"), "{line}: {theirs}");
            let mine = all_texts(&[shared.clone(), private.clone()]);
            // In a note or in a `Part of:` that names no path nothing is shown.
            let shown = theirs.contains("a private plan") || mine.contains(NAMES_PRIVATE);
            let before = [
                Made::new("plans/a.md", "Order online", (0, 0, 1), &[]),
                private.clone(),
            ];
            let may = may(&facts(&before), ME, 0, &shared.lines, None);
            if shown {
                assert_eq!(may, Err(WhyNot::OnlyYou), "{line}");
            }
            let has_path = !line.starts_with("Part of") && !line.contains("plans/b.md");
            assert!(shown || !named || !has_path, "{line}: {mine}");
        }
    }
}

#[test]
fn a_shared_plan_may_have_the_word_personal() {
    let plans = [Made::new("plans/a.md", "A", (0, 0, 1), &[])];
    for words in [
        "agree on the personal/business split",
        "split personal/team costs, then write them into plans/costs.md",
        "put the personal/ photos away, print the flyers and then read plans/b.md",
    ] {
        let mut new = plans[0].clone();
        new.say(&[&format!("Waits for: @ana: {words}")]);
        assert_eq!(may(&facts(&plans), ME, 0, &new.lines, None), Ok(()));
    }
}

#[test]
fn a_private_name_is_the_same_however_it_is_written() {
    let plans = [
        Made::new(
            "plans/a.md",
            "A",
            (0, 0, 1),
            &["Waits for: personal/plans/lamps.md"],
        ),
        Made::new("personal/plans/lamps.md", "Lamps", (0, 0, 1), &[]),
    ];
    for line in [
        "Waits for: @personal/plans/lamps.md, @ana: a paper",
        "Waits for: /Users/sam/rondun/projects/shop/personal/plans/Lamps.md",
        "Waits for: @ana: read see:personal/plans/lamps.md",
    ] {
        let mut new = plans[0].clone();
        new.say(&[line]);
        assert_eq!(
            may(&facts(&plans), ME, 0, &new.lines, None),
            Ok(()),
            "{line}"
        );
    }
}

/// The time grows with the length of the words and not with its square, or this would not end.
#[test]
fn a_megabyte_of_words_about_a_folder_is_read_in_one_pass() {
    for sign in [
        "personal/ ",
        "personal/",
        "personal/x ",
        "personal/x/y ",
        "personal/x.y ",
        "“personal/ ",
        "`personal/ ",
        "-personal/",
        "the ",
        ".md ",
    ] {
        let words = sign.repeat(1_048_576 / sign.len());
        for line in [
            format!("Waits for: @ana: {words}"),
            format!("Waits for: a.md, {words}"),
        ] {
            let mut plan = Made::new("plans/a.md", "A", (0, 0, 1), &[]);
            let old = [plan.clone()];
            plan.lines = plan_lines::read(&[line]);
            _ = plan_order(&facts(std::slice::from_ref(&plan)), ME);
            _ = may(&facts(&old), ME, 0, &plan.lines, None);
        }
    }
}

// ---- Many made-up groups ----

/// Throws that look random and are the same in every run.
struct Dice(u64);

impl Dice {
    fn throw(&mut self, sides: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 >> 16) as usize % sides
    }

    fn in_a_hundred(&mut self, times: usize) -> bool {
        self.throw(100) < times
    }

    fn pick<T: Copy>(&mut self, from: &[T]) -> T {
        from[self.throw(from.len())]
    }
}

/// Up to seven plans that wait for each other and are parts of each other. `full`: also with
/// things that persons do, names that fit no plan, private plans, sessions, and plans that were
/// marked done.
fn made_up(dice: &mut Dice, project: &str, full: bool) -> Vec<Made> {
    let count = 2 + dice.throw(6);
    let paths: Vec<String> = (0..count)
        .map(|n| {
            let folder = if full && dice.in_a_hundred(20) {
                "personal/"
            } else {
                ""
            };
            format!("{folder}plans/{}.md", (b'a' + n as u8) as char)
        })
        .collect();
    let mut plans = Vec::new();
    for (at, path) in paths.iter().enumerate() {
        let steps = dice.in_a_hundred(60);
        let mut lines: Vec<String> = Vec::new();
        for (other, path) in paths.iter().enumerate() {
            if other != at && dice.in_a_hundred(22) {
                lines.push(format!("Waits for: {path}"));
            }
        }
        if full {
            for (line, times) in [
                ("Waits for: @Sam: buy tape", 8),
                ("Waits for: @Luis: order paper", 6),
                ("Waits for: @Ana: a private plan", 4),
                ("Waits for: personal/plans/hers.md", 2),
                ("Waits for: the price table", 4),
                ("Waits for: plans/gone.md", 5),
            ] {
                if dice.in_a_hundred(times) {
                    lines.push(line.to_owned());
                }
            }
            if lines.is_empty() && dice.in_a_hundred(10) {
                let did = ["Waits for: nothing", "Waits for: nothing (done: buy tape)"];
                lines.push(dice.pick(&did).to_owned());
            }
            if !steps && dice.in_a_hundred(8) {
                lines.push("Done: 2026-12-24".to_owned());
            }
        }
        if dice.in_a_hundred(35) {
            lines.push(format!("Part of: {}", paths[dice.throw(count)]));
        }
        let lines: Vec<&str> = lines.iter().map(String::as_str).collect();
        let steps = match steps {
            true => (
                dice.pick(&[0, 0, 1]),
                u32::from(full && dice.in_a_hundred(10)),
                dice.pick(&[1, 2]),
            ),
            false => (0, 0, 0),
        };
        let mut plan = Made::new(path, &path.to_uppercase(), steps, &lines);
        plan.project = project.to_owned();
        plan.session = (full && dice.in_a_hundred(20)).then(|| OnIt {
            group: dice.pick(SessionGroup::ALL),
            who: dice.pick(&[None, Some("@Ana")]).map(str::to_owned),
        });
        plans.push(plan);
    }
    plans
}

/// All that is said of each plan, in an order of its own, with the plans by their paths.
fn answers(plans: &[Made]) -> Vec<String> {
    let (order, stands) = both(plans);
    let name = |p: usize| (&plans[p].project, &plans[p].path);
    let names = |some: &[usize]| {
        let mut some: Vec<_> = some.iter().map(|p| name(*p)).collect();
        some.sort();
        some
    };
    let one = |p: usize| {
        let (at, stand) = (&order.placed[p], &stands[p]);
        let mut rings: Vec<_> = at
            .waits
            .iter()
            .filter_map(|w| Some((name(w.leads_to()?), w.ring)))
            .collect();
        rings.sort_by_key(|(name, _)| *name);
        format!(
            "{:?}: {:?} {} {} {} {rings:?} {:?} {} {} {:?} {:?} {:?}",
            name(p),
            stand.place,
            stand.begun,
            stand.held,
            stand.own_row,
            names(&stand.after),
            stand.behind,
            order.written(&plans[p].project),
            at.whole.map(name),
            names(&at.parts),
            names(&at.over),
        )
    };
    let mut all: Vec<String> = (0..plans.len()).map(one).collect();
    all.sort();
    all
}

/// Works until nothing moves: each person does their thing, and each plan that can go on is
/// finished. Gives the plans as they are then.
fn worked_off(plans: &[Made]) -> Vec<Made> {
    let mut plans = plans.to_vec();
    plans.iter_mut().for_each(|p| p.session = None);
    'work: loop {
        let (order, stands) = both(&plans);
        for (p, plan) in plans.iter_mut().enumerate() {
            let at = &order.placed[p];
            if at.done {
                continue;
            }
            let others = at.waits.iter().filter(|w| w.plan().is_none());
            let theirs: Vec<String> = others.flat_map(|w| w.written.clone()).collect();
            if !theirs.is_empty() {
                plan.change(LineChange::DidIt(&theirs));
                continue 'work;
            }
            let goes = matches!(
                stands[p].place,
                Place::CanStart | Place::InProgress | Place::NotStarted
            );
            if goes && !at.note && !order.plans[p].by_parts {
                match plan.steps {
                    (0, 0, 0) => plan.change(LineChange::Done("2026-12-24")),
                    (done, doing, left) => plan.steps = (done + doing + left, 0, 0),
                }
                continue 'work;
            }
        }
        return plans;
    }
}

/// What an agent is told of each plan beside the group that the screen puts it in when no session is
/// on a plan: it can start where the screen says so then and nowhere else, and what is in progress
/// has begun by its steps. A session on it is said, and nothing that it waits for is kept from it.
fn check_the_list_of_an_agent(plans: &[Made]) {
    let (order, with_sessions) = both(plans);
    let stands = order.stands(|_| None);
    let told = listed(&facts(plans), ME, |p| plans[p].session.clone());
    for (p, (stand, told)) in stands.iter().zip(&told).enumerate() {
        let state = &told.state;
        let says = |place: Place| state.starts_with(place.label());
        let why = format!("{state}\n{}", shown_list(&order, &stands, None));
        let at = &order.placed[p];
        let open = !stand.begun && stand.place != Place::Done;
        let part = at.note && open;
        assert_eq!(
            says(Place::CanStart),
            stand.place == Place::CanStart && !part,
            "{why}"
        );
        assert_eq!(says(Place::Done), stand.place == Place::Done, "{why}");
        assert_eq!(
            says(Place::InProgress),
            stand.begun && stand.place != Place::Done,
            "{why}"
        );
        if stand.place == Place::Waits && open {
            assert!(says(Place::Waits), "{why}");
        }
        assert_eq!(
            state.contains("; a session has it open"),
            open && !part && with_sessions[p].begun,
            "{why}"
        );
        for wait in &at.waits {
            let named = match &wait.on {
                On::Plan(plan) => plans[*plan].path.as_str(),
                On::You(what) | On::Person { what, .. } | On::Words(what) => what,
                On::Several { name, .. } => name,
                On::Private { .. } => "a private plan",
            };
            assert!(state.contains(named) || state.contains(" more"), "{why}");
        }
        // Nobody but the person is "you", and the state is never left out.
        assert!(!state.is_empty() && !state.contains("you"), "{why}");
    }
}

/// What the rows, the titles of the groups and the boxes say, held against the files.
fn check_the_words(plans: &[Made]) {
    let (order, stands) = both(plans);
    let list = shown_list(&order, &stands, None);
    let groups = groups(&order, &stands, None);
    let mut rows: Vec<usize> = groups.iter().flat_map(|g| g.rows.clone()).collect();
    rows.sort_unstable();
    let own: Vec<usize> = (0..plans.len()).filter(|p| stands[*p].own_row).collect();
    assert_eq!(rows, own, "{list}");
    let can_start = groups.iter().find(|g| g.place == Place::CanStart);
    let number = can_start.map(|g| g.rows.len()).filter(|n| *n > 0);
    let header = header(&order, &stands, None);
    assert_eq!(header.can_start, number.map(|n| format!("{n} can start")));

    let needs = order.waits_in_the_end();
    let of_a_begun_whole = |p: usize| {
        let whole = order.placed[p].whole;
        whole.is_some_and(|w| order.placed[w].started)
    };
    for group in &groups {
        let words = group.words.text();
        if ![NEITHER_WAITS, NONE_WAITS].contains(&words.as_str()) {
            continue;
        }
        for &plan in &group.rows {
            let before = graph::led_to(&needs, [plan]);
            for &other in group.rows.iter().filter(|p| before[**p] && **p != plan) {
                // It goes on, though its whole waits: that one has begun.
                let on = of_a_begun_whole(plan) || of_a_begun_whole(other);
                let one = [plan, other].map(|p| order.placed[p].whole);
                let together = one.contains(&Some(plan)) || one.contains(&Some(other));
                assert!(on || together, "{words}\n{list}");
            }
        }
    }
    for (p, stand) in stands.iter().enumerate() {
        let at = &order.placed[p];
        let row = row(&order, &stands, p, true);
        let sentence = row.sentence.map_or_else(String::new, |s| s.text());
        let under: Vec<String> = row.under.iter().map(|u| u.words.text()).collect();
        let says = |what: &str| sentence.contains(what) || under.iter().any(|u| u.contains(what));
        let why = format!("{:?}\n{list}", plans[p].path);
        let ordered = order.written(&plans[p].project);
        match stand.place {
            Place::CanStart | Place::Waits => assert!(ordered, "{why}"),
            Place::NotStarted => {
                assert!(row.under.iter().all(|u| !u.arrow), "{why}");
                let mut open = order.real_parts(p).filter(|p| !order.placed[*p].done);
                let said = at.says_order || open.any(|p| order.placed[p].says_order);
                assert!(!(ordered && said && stand.own_row), "{why}");
            }
            Place::NeedsYou | Place::InProgress | Place::Done => {}
        }
        if row.button == Button::Start {
            assert!(at.waits.is_empty() && !stand.held, "{why}");
        }
        if let Button::DidIt(end) | Button::DoThisFirst(end) = &row.button {
            let own = at.waits.iter().any(|w| w.written == end.written);
            assert!(own && says(&end.name), "{why}");
        }
        if sentence.ends_with(" is done") {
            assert!(
                at.waits.is_empty() && stand.place == Place::CanStart,
                "{why}"
            );
        }
        if stand.own_row {
            if !at.waits.is_empty() {
                assert!(says("aits for"), "{why}");
            }
            if stand.place == Place::Waits {
                assert!(
                    says("ait") || says("needs you") || says("need you"),
                    "{why}"
                );
            }
            if stand.place == Place::InProgress && row.button == Button::None {
                assert!(works_on_it(&order, &stands, p), "{why}");
            }
            if at.whole.is_some_and(|w| !order.placed[w].done) {
                assert!(
                    matches!(stand.place, Place::NeedsYou | Place::CanStart),
                    "{why}"
                );
            }
        }
        let opened = opened(&order, &stands, p, true);
        let has = |title| opened.iter().any(|r| r.title == Some(title));
        assert!(stand.place != Place::Done || !has(BOX_AFTER), "{why}");
        assert!(!has(BOX_BESIDE) || at.waits.is_empty(), "{why}");
        for item in opened.iter().flat_map(|r| &r.items) {
            let first = item.under.iter().flat_map(|u| &u.0);
            let names = first.filter(|p| matches!(p, Piece::Name(_))).count();
            assert_eq!(item.first.len(), names, "{why}");
        }
    }
}

fn works_on_it(order: &Order, stands: &[Stand], plan: usize) -> bool {
    let all = order.placed[plan].parts.iter().chain([&plan]);
    let mut sessions = all.filter_map(|p| stands[*p].session.as_ref());
    sessions.any(OnIt::live)
}

/// A picker asks of all plans at once and looks only at those that can matter. Each answer is the
/// one for that plan alone with all plans of the project looked at.
fn check_a_picker(dice: &mut Dice, plans: &[Made]) {
    let facts = facts(plans);
    let plan = dice.throw(plans.len());
    let others: Vec<(PlanLines, Option<usize>)> = (0..plans.len())
        .map(|other| {
            let mut new = plans[plan].clone();
            let path = plans[other].path.as_str();
            let wait = Waited::Path(path.to_owned());
            new.change(match dice.in_a_hundred(50) {
                true => LineChange::Wait(&wait),
                false => LineChange::PartOf(path),
            });
            (new.lines, Some(other))
        })
        .collect();
    let answers = may_each(&facts, ME, plan, others.iter().map(|(new, to)| (new, *to)));
    let project = files::Project::of(&facts, ME, plan);
    let all: Vec<usize> = (0..plans.len()).collect();
    for ((new, to), answer) in others.iter().zip(answers) {
        let why = || format!("{} and {to:?}\n{}", plans[plan].path, all_texts(plans));
        assert_eq!(answer, project.may_among(&all, new, *to), "{}", why());
        assert_eq!(answer, may(&facts, ME, plan, new, *to), "{}", why());
    }
}

/// What each allowed change of these plans does.
fn check_the_changes(dice: &mut Dice, plans: &[Made], allowed: &mut [usize; 2]) {
    let before = both(plans).0;
    let (a, b) = (dice.throw(plans.len()), dice.throw(plans.len()));
    let path = plans[b].path.clone();
    let after = |change: LineChange<'_>| {
        let mut after = plans.to_vec();
        after[a].change(change);
        let order = both(&after).0;
        let closes = !order.circles().is_subset(&before.circles());
        (after[a].lines.clone(), order, closes)
    };
    let why = || format!("{} and {path}\n{}", plans[a].path, all_texts(plans));
    // Every other plan waits for what it waited for, but for what is done now. Whoever names a part
    // without steps waits for its whole, and this plan can become such a part or be one no more.
    let keeps = |order: &Order| {
        let meant = |order: &Order| {
            let whole = order.placed[a].whole.filter(|_| order.placed[a].note);
            whole.unwrap_or(a)
        };
        (0..plans.len()).filter(|p| *p != a).all(|p| {
            let now = &order.plans[p].on;
            let same = |on: usize| {
                now.contains(&on)
                    || order.placed[on].done
                    || (on == meant(&before) && now.contains(&meant(order)))
            };
            order.placed[p].done || before.plans[p].on.iter().all(|on| same(*on))
        })
    };

    let [wait, part] = both_may(plans, a, b);
    if wait.is_ok() {
        allowed[0] += 1;
        let (_, order, closes) = after(LineChange::Wait(&Waited::Path(path.clone())));
        assert!(!closes, "{}", why());
        assert!(order.plans[a].on.contains(&b), "{}", why());
        assert!(keeps(&order), "{}", why());
    }
    if part.is_ok() {
        allowed[1] += 1;
        let (_, order, closes) = after(LineChange::PartOf(&path));
        assert!(!closes, "{}", why());
        assert_eq!(order.placed[a].whole, Some(b), "{}", why());
        assert!(keeps(&order), "{}", why());
        assert!(!order.placed[a].done || before.placed[a].done, "{}", why());
    }

    // What takes a line away is always allowed, and marking a plan done if that does something.
    let facts = facts(plans);
    let written: Vec<Vec<String>> = (before.waits_to_end(a).iter())
        .map(|end| end.written.clone())
        .collect();
    let mut ends: Vec<LineChange<'_>> = Vec::new();
    ends.extend(written.iter().map(|w| LineChange::NoWait(w)));
    ends.extend(written.iter().map(|w| LineChange::DidIt(w)));
    ends.push(LineChange::NotPartOf);
    for change in ends {
        let (new, _, closes) = after(change);
        assert_eq!(may(&facts, ME, a, &new, None), Ok(()), "{}", why());
        assert!(!closes || change == LineChange::NotPartOf, "{}", why());
    }
    let has_steps = plans[a].steps != (0, 0, 0);
    for (change, done) in [
        (LineChange::Done("2026-12-24"), true),
        (LineChange::NotDone, false),
    ] {
        let (new, order, _) = after(change);
        let turns = before.placed[a].done != done && order.placed[a].done == done;
        let does_it = new == plans[a].lines || turns && !has_steps;
        let may = may(&facts, ME, a, &new, None);
        assert_eq!(may.is_ok(), does_it, "{may:?} {}", why());
        // The menu has the line if it does something.
        let line = if done { MARK_DONE } else { NOT_DONE_AFTER_ALL };
        let shown = shown_menu(plans, a, true).contains(line);
        assert_eq!(shown, does_it && new != plans[a].lines, "{line} {}", why());
    }
}

#[test]
fn many_made_up_groups_come_to_an_end_and_say_nothing_false() {
    let mut dice = Dice(0x9e37_79b9_7f4a_7c15);
    // How many groups end with all done, and how many at a circle; how many changes were allowed.
    let (mut ends, mut stops, mut allowed) = (0, 0, [0; 2]);
    // How many have a shared plan in a circle over a private one.
    let mut over_private = 0;
    for run in 0..2_000 {
        let plans = made_up(&mut dice, "shop", run % 2 == 1);
        let mine = answers(&plans);
        let placed = both(&plans).0.placed;
        let mut waits = placed.iter().flat_map(|at| &at.waits);
        over_private += usize::from(waits.any(|w| w.plan().is_none() && w.ring.is_some()));

        // The order of the plans changes no answer, and another project none either.
        let mut mixed = plans.clone();
        for at in (1..mixed.len()).rev() {
            mixed.swap(at, dice.throw(at + 1));
        }
        assert_eq!(answers(&mixed), mine);
        let other = made_up(&mut dice, "brand", true);
        let mut both_projects = [mine.clone(), answers(&other)].concat();
        both_projects.sort();
        assert_eq!(answers(&[mixed, other].concat()), both_projects);

        check_the_words(&plans);
        check_the_list_of_an_agent(&plans);
        check_without_lines(&plans);
        check_the_changes(&mut dice, &plans, &mut allowed);
        check_a_picker(&mut dice, &plans);

        let mut left = worked_off(&plans);
        let order = both(&left).0;
        if order.placed.iter().all(|at| at.done) {
            ends += 1;
            continue;
        }
        stops += 1;
        let shown = all_texts(&left);
        assert!(shown.contains(WHICH_WAITS_FOR_THIS) || shown.contains(WHICH_WAITS_FOR_PART));
        assert!(!order.circles().is_empty(), "{shown}");
        // "Do this first" until no circle is left.
        loop {
            let (order, _) = both(&left);
            let ringed = |at: &Placed| at.waits.iter().position(|w| w.ring.is_some());
            let mut all = order.placed.iter().enumerate();
            let Some((plan, wait)) = all.find_map(|(p, at)| Some((p, ringed(at)?))) else {
                break;
            };
            let written = &order.placed[plan].waits[wait].written;
            left[plan].change(LineChange::NoWait(written));
        }
        let end = both(&worked_off(&left)).0;
        assert!(end.placed.iter().all(|at| at.done), "{}", all_texts(&left));
    }
    // Enough of each kind was tried.
    assert!(ends > 500 && stops > 200, "{ends} end, {stops} stop");
    assert!(allowed.iter().all(|n| *n > 400), "{allowed:?}");
    assert!(over_private > 50, "{over_private}");
}

/// A plan without lines that no other plan names stands where it stands alone; only what is not
/// started can start when its project has an order. Without any line the groups are those of the
/// steps and the sessions.
fn check_without_lines(plans: &[Made]) {
    let (order, stands) = both(plans);
    let named = order.plans.iter().flat_map(|p| &p.on_all);
    let named: HashSet<usize> = named.copied().collect();
    let mut bare = plans.to_vec();
    bare.iter_mut().for_each(|p| p.say(&[]));
    let (bare_order, bare_stands) = both(&bare);
    for (p, plan) in plans.iter().enumerate() {
        let today = match (plan.steps, plan.session.as_ref().map(|s| s.group)) {
            ((1.., 0, 0), _) => Place::Done,
            (_, Some(SessionGroup::NeedsYou)) => Place::NeedsYou,
            ((0, 0, _), None | Some(SessionGroup::Quiet)) => Place::NotStarted,
            _ => Place::InProgress,
        };
        assert_eq!(bare_stands[p].place, today);
        let under = row(&bare_order, &bare_stands, p, true).under;
        assert!(bare_stands[p].own_row && under.is_empty());
        let at = &order.placed[p];
        let apart = at.parts.is_empty() && !named.contains(&p);
        if apart && plan.lines == PlanLines::default() {
            let has_steps = plan.steps != (0, 0, 0);
            let among = match today {
                Place::NotStarted if has_steps && order.written(&plan.project) => Place::CanStart,
                today => today,
            };
            assert_eq!(stands[p].place, among);
        }
    }
    let groups = groups(&bare_order, &bare_stands, None);
    assert!(
        groups
            .iter()
            .all(|g| g.words.is_empty() && g.place != Place::CanStart)
    );
}

// ---- Long chains ----

/// Each plan waits for the one behind it, and the last one can start.
fn chain(length: usize) -> Vec<Made> {
    let plans = (0..length).map(|n| {
        let wait = format!("Waits for: plans/{}.md", n + 1);
        let line = if n + 1 == length {
            "Waits for: nothing"
        } else {
            wait.as_str()
        };
        let path = format!("plans/{n}.md");
        Made::new(&path, &format!("Plan {n}"), (0, 0, 1), &[line])
    });
    plans.collect()
}

#[test]
fn a_chain_of_a_hundred_thousand_plans_does_not_run_out_of_stack() {
    let length = 100_000;
    let mut plans = chain(length);
    let (order, stands) = both(&plans);
    assert!(order.circles().is_empty());
    assert_eq!(stands[length - 1].behind, length - 1);
    let groups = groups(&order, &stands, None);
    let waits: Vec<usize> = (0..length - 1).rev().collect();
    assert_eq!(groups[1].rows, waits);
    assert_eq!(
        opened(&order, &stands, 0, true)[0].items[0].first.len(),
        length - 2
    );
    // One circle of all of them.
    plans[length - 1].say(&["Waits for: plans/0.md"]);
    let order = plan_order(&facts(&plans), ME);
    assert_eq!(order.circles().len(), length);
    // Parts of parts, all of them the last plan's.
    for (n, plan) in plans.iter_mut().enumerate() {
        plan.say(&[format!("Part of: plans/{}.md", n + 1).as_str()]);
    }
    let order = plan_order(&facts(&plans), ME);
    assert_eq!(order.placed[length - 1].parts.len(), length - 1);
}
