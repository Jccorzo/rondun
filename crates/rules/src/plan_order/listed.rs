//! What an agent that lists the project files is told of each plan.

use std::collections::HashSet;

use super::shown::{
    Far, free, in_a_circle, in_progress, joined, said_in_turn, waits_for_no_plan, waits_for_plans,
};
use super::*;

/// Where a file stands in the list. An agent may be shown only the beginning of a long answer, so
/// what it can take comes first and what is done last.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Turn {
    CanStart,
    InProgress,
    /// It waits, it goes with another plan, or nothing is written about its order.
    NotNow,
    /// A file that is no plan, or a plan of which nothing is said.
    NoPlan,
    Done,
}

/// One plan in the list of files.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Listed {
    pub turn: Turn,
    /// As the screen has it, on one line and cut.
    pub title: String,
    /// "Can start", "In progress, 2 of 6 done", "Waits for “plans/stock.md”".
    pub state: String,
}

/// Where each plan stands, for an agent of the person `me`: the place that the screen gives it and
/// the sentence of its row. `on_it`: as for [`Order::stands`].
///
/// On the screen a plan is in progress as soon as a session has it open, also when that one only
/// wrote or read it. Here its steps say whether it is, and the session is told beside that, or an
/// agent would leave a plan that nobody has begun.
///
/// A plan has its path in the place of its name, since an agent reads it by that, and never cut.
pub fn listed(
    plans: &[PlanFacts<'_>],
    me: Option<&str>,
    on_it: impl Fn(usize) -> Option<OnIt>,
) -> Vec<Listed> {
    let order = plan_order(plans, me);
    let (stands, with_sessions) = (order.stands(|_| None), order.stands(on_it));
    let told = for_an_agent(plans, &order);
    let paths: HashSet<&str> = plans.iter().map(|p| p.path).collect();
    let name = |name: &str| match paths.contains(name) {
        true => name.to_owned(),
        false => cut(name),
    };
    let one = |plan| {
        let (turn, state) = state(&told, &stands, plan, with_sessions[plan].begun);
        Listed {
            turn,
            title: cut(order.title(plan)),
            state: state.quoted_by(name),
        }
    };
    (0..plans.len()).map(one).collect()
}

/// The same order with the plans called by their paths. The reader's part is its owner's, whose
/// agent is somebody else, and their private plan is nobody's.
fn for_an_agent(plans: &[PlanFacts<'_>], order: &Order) -> Order {
    let mut order = order.clone();
    for (plan, facts) in order.plans.iter_mut().zip(plans) {
        (plan.title, plan.told_by) = (facts.path.to_owned(), None);
    }
    for at in &mut order.placed {
        // As another person it would come behind those who stand before it.
        at.waits.sort_by_key(|w| !matches!(w.on, On::You(_)));
        for wait in &mut at.waits {
            match &mut wait.on {
                On::You(what) => {
                    let (who, what) = (ITS_OWNER.to_owned(), std::mem::take(what));
                    wait.on = On::Person { who, what };
                }
                On::Private { mine, .. } => *mine = false,
                _ => {}
            }
        }
    }
    order
}

/// The place, then what the row says of it. "Waits for …" and "Part of …" are the place already.
/// `open`: a session has the plan or a part of it open, or it has begun.
fn state(order: &Order, stands: &[Stand], plan: usize, open: bool) -> (Turn, Sentence) {
    let (at, stand) = (&order.placed[plan], &stands[plan]);
    let plain = |text: String| Sentence::from(Piece::Plain(text));
    if stand.place == Place::Done {
        return (Turn::Done, plain(stand.place.label().to_owned()));
    }
    let waits = waits(order, stands, plan);
    let with_its_whole = at.whole.is_some() && stand.place == Place::Waits;
    let said = waits.is_some() || with_its_whole;
    let label = match stand.place {
        // Its owner is not the one who reads this.
        Place::NeedsYou => Place::Waits.label(),
        place => place.label(),
    };
    let place = if stand.begun {
        Some(in_progress(order, plan))
    } else if at.note {
        None
    } else if open {
        Some(fill(HAS_IT_OPEN, &[("group", label)]))
    } else {
        (!said).then(|| label.to_owned())
    };
    let turn = match stand.place {
        _ if stand.begun => Turn::InProgress,
        Place::CanStart if !at.note => Turn::CanStart,
        _ => Turn::NotNow,
    };
    let why = waits.or_else(|| free(order, stand, plan));
    let all = place.map(plain).into_iter().chain(why);
    (turn, joined(all, ". ").unwrap_or_default())
}

/// All that a plan waits for, where a row of the screen has room for the first thing only: up to
/// three that are no plan, each by itself, then a circle, then the plans. What is not named is
/// counted.
fn waits(order: &Order, stands: &[Stand], plan: usize) -> Option<Sentence> {
    const MOST: usize = 3;
    let waits = &order.placed[plan].waits;
    let circle = waits.iter().find(|w| w.ring.is_some());
    let mut others: Vec<&OpenWait> = waits.iter().filter(|w| Some(*w) != circle).collect();
    others.sort_by_key(|w| said_in_turn(w));
    let others = others.into_iter().filter_map(|w| waits_for_no_plan(&w.on));
    let (mut named, mut more) = (Vec::new(), 0);
    for says in others {
        // Two private plans read the same, since neither has a name here.
        if named.len() < MOST && !named.contains(&says) {
            named.push(says);
        } else {
            more += 1;
        }
    }
    if let Some(last) = named.last_mut().filter(|_| more > 0) {
        last.push(Piece::Plain(", ".to_owned()));
        let more = Piece::Plain(more.to_string()).into();
        last.append(Sentence::of(AND_MORE, &[("n", more)]));
    }
    let in_it = circle.and_then(OpenWait::plan);
    let circle = circle.and_then(|w| in_a_circle(order, plan, w, None));
    let circle = circle.map(|name| Sentence::of(WAITS_FOR, &[("names", name)]));
    let on = order.plans[plan].on.iter().copied();
    let on: Vec<usize> = on.filter(|p| Some(*p) != in_it).collect();
    let on = (!on.is_empty()).then(|| waits_for_plans(order, stands, &on, Far::Said, None));
    joined(named.into_iter().chain(circle).chain(on), ". ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::plan_lines::{PlanLines, lines, read};

    /// A plan: path, title, steps (done, being done, left), lines.
    type Shop<'a> = (&'a str, &'a str, (u32, u32, u32), &'a str);

    const STOCK: Shop<'_> = ("plans/stock.md", "shop: count the stock", (0, 0, 2), "");
    const ONLINE: Shop<'_> = ("plans/order-online.md", "Order online", (2, 1, 3), "");

    /// What an agent of Sam Reed is told of the plans; `on_it`: the group of the session on each.
    fn told(plans: &[Shop<'_>], on_it: &[Option<SessionGroup>]) -> Vec<Listed> {
        let lines: Vec<PlanLines> = plans
            .iter()
            .map(|p| read(&lines(&format!("# Title\n\n{}\n", p.3))))
            .collect();
        let facts = plans.iter().zip(&lines).map(|(p, lines)| PlanFacts {
            project: "p1",
            project_name: "shop",
            folder: "shop",
            path: p.0,
            title: p.1,
            done: p.2.0,
            doing: p.2.1,
            left: p.2.2,
            lines,
        });
        let facts: Vec<PlanFacts<'_>> = facts.collect();
        listed(&facts, Some("Sam Reed"), |plan| {
            let group = on_it.get(plan).copied().flatten()?;
            Some(OnIt { group, who: None })
        })
    }

    /// The state of the first plan, beside [`STOCK`] and [`ONLINE`].
    fn state(path: &str, steps: (u32, u32, u32), lines: &str) -> String {
        let this = (path, "This one", steps, lines);
        told(&[this, STOCK, ONLINE], &[]).swap_remove(0).state
    }

    const TILL: &str = "plans/till.md";
    const READER: &str = "personal/plans/card-reader.md";
    const LEFT: (u32, u32, u32) = (0, 0, 2);
    const NO_STEPS: (u32, u32, u32) = (0, 0, 0);

    #[test]
    fn an_agent_reads_where_a_plan_stands_and_the_path_of_what_holds_it() {
        #[rustfmt::skip]
        let cases = [
            (TILL, LEFT, "Waits for: nothing", "Can start"),
            (TILL, LEFT, "Waits for: plans/stock.md", "Waits for “plans/stock.md”"),
            (TILL, LEFT, "Waits for: order-online.md",
                "Waits for “plans/order-online.md”, 2 of 6 done"),
            (TILL, LEFT, "Waits for: stock.md, order-online.md",
                "Waits for “plans/stock.md” and “plans/order-online.md”"),
            (TILL, LEFT, "Waits for: @ana: send the font", "Waits for @ana: “send the font”"),
            (TILL, LEFT, "Waits for: the permit", "Waits for “the permit”"),
            (TILL, (1, 1, 2), "", "In progress, 1 of 4 done"),
            (TILL, (0, 1, 2), "Waits for: plans/stock.md",
                "In progress. Waits for “plans/stock.md”"),
            (TILL, (3, 0, 0), "Waits for: plans/stock.md", "Done"),
            (TILL, NO_STEPS, "Done: 2026-12-24", "Done"),
            (TILL, LEFT, "Waits for: plans/gone.md",
                "Can start. Should wait for “plans/gone.md”, which is not there"),
            (TILL, LEFT, "Waits for: nothing\nPart of: plans/stock.md",
                "Can start. Part of “plans/stock.md”"),
            (TILL, (1, 0, 1), "Part of: plans/stock.md",
                "In progress, 1 of 2 done. Part of “plans/stock.md”"),
            // A part without steps has no start of its own.
            (TILL, NO_STEPS, "Part of: plans/stock.md", "Part of “plans/stock.md”"),
        ];
        for (path, steps, lines, says) in cases {
            assert_eq!(state(path, steps, lines), says, "{lines}");
        }
    }

    /// The screen speaks to the person: "Waits for you". The agent is somebody else.
    #[test]
    fn the_person_is_the_owner_of_the_plan() {
        let lines = "Waits for: @ana: send the font\nWaits for: the owner: buy a lamp";
        let owner = "Waits for its owner: “buy a lamp”";
        let and = format!("{owner}. Waits for @ana: “send the font”");
        assert_eq!(state(READER, LEFT, lines), and, "its own person first");
        let lines = "Waits for: plans/stock.md\nWaits for: @sam: buy a lamp";
        let and = format!("{owner}. Waits for “plans/stock.md”");
        assert_eq!(state(TILL, LEFT, lines), and);
        let begun = format!("In progress, 1 of 2 done. {owner}");
        let lines = "Waits for: the owner: buy a lamp";
        assert_eq!(state(READER, (1, 0, 1), lines), begun);
    }

    #[test]
    fn a_plan_that_waits_with_another_one_says_so() {
        let shop = [
            ("plans/till.md", "Till", LEFT, "Waits for: plans/stock.md"),
            ("plans/mails.md", "Mails", LEFT, "Part of: plans/till.md"),
            STOCK,
            // Only its parts say how far it is.
            ("plans/launch.md", "Launch", NO_STEPS, "Waits for: gone.md"),
            (
                "plans/poster.md",
                "Poster",
                LEFT,
                "Part of: plans/launch.md\nWaits for: plans/stock.md",
            ),
        ];
        let states = told(&shop, &[]).into_iter().map(|p| p.state);
        assert_eq!(
            states.collect::<Vec<_>>(),
            [
                "Waits for “plans/stock.md”",
                "Waits with “plans/till.md”",
                "Can start",
                "Waits. Should wait for “gone.md”, which is not there",
                "Waits for “plans/stock.md”",
            ]
        );
    }

    /// Who wrote or read a plan last has begun nothing by that.
    #[test]
    fn a_plan_that_only_a_session_has_open_is_not_in_progress() {
        let of = |steps, lines, group| {
            let till = (TILL, "Till", steps, lines);
            told(&[till, STOCK], &[Some(group)]).swap_remove(0).state
        };
        let live = [
            SessionGroup::Working,
            SessionGroup::YourTurn,
            // It stopped, so on the screen it needs the person.
            SessionGroup::NeedsYou,
        ];
        #[rustfmt::skip]
        let cases = [
            (LEFT, "Waits for: nothing", "Can start; a session has it open"),
            (LEFT, "", "Not started; a session has it open"),
            (LEFT, "Waits for: nothing\nPart of: plans/stock.md",
                "Can start; a session has it open. Part of “plans/stock.md”"),
            (LEFT, "Waits for: plans/stock.md",
                "Waits; a session has it open. Waits for “plans/stock.md”"),
            (LEFT, "Waits for: @sam: buy a lamp",
                "Waits; a session has it open. Waits for its owner: “buy a lamp”"),
            // It has no step to take, and goes with that plan.
            (NO_STEPS, "Part of: plans/stock.md", "Part of “plans/stock.md”"),
            ((0, 1, 1), "Waits for: nothing", "In progress"),
            ((1, 0, 1), "Waits for: nothing", "In progress, 1 of 2 done"),
            ((2, 0, 0), "Waits for: nothing", "Done"),
        ];
        for (steps, lines, says) in cases {
            for group in live {
                assert_eq!(of(steps, lines, group), says, "{lines}");
            }
        }
        let quiet = of(LEFT, "Waits for: nothing", SessionGroup::Quiet);
        assert_eq!(quiet, "Can start");
    }

    /// One session wrote three plans and began none. The last one is where the screen has it.
    #[test]
    fn plans_that_a_session_only_wrote_can_all_start() {
        let mails = ("plans/mails.md", "Mails", LEFT, "Waits for: plans/stock.md");
        let shop = [STOCK, (TILL, "Till", LEFT, ""), mails];
        let states = told(&shop, &[Some(SessionGroup::Working)]).into_iter();
        assert_eq!(
            states.map(|p| p.state).collect::<Vec<_>>(),
            [
                "Can start; a session has it open",
                "Can start",
                // Nor is it said here that the other one has begun.
                "Waits for “plans/stock.md”",
            ]
        );
    }

    #[test]
    fn all_that_a_plan_waits_for_is_named_or_counted() {
        let more = [1, 2, 3, 4, 5].map(|n| format!("Waits for: @ana: lamp {n}"));
        #[rustfmt::skip]
        let cases = [
            ("Waits for: the permit\nWaits for: @ana: send the font\nWaits for: @sam: buy a lamp",
                "Waits for its owner: “buy a lamp”. Waits for @ana: “send the font”. Waits for “the \
                 permit”"),
            ("Waits for: @ana: a private plan\nWaits for: plans/order-online.md, plans/stock.md",
                "Waits for @ana: a private plan. Waits for “plans/order-online.md” and \
                 “plans/stock.md”"),
            ("Waits for: personal/plans/paid.md\nWaits for: plans/order-online.md",
                "Waits for a private plan. Waits for “plans/order-online.md”, 2 of 6 done"),
            // Two that nobody may name.
            ("Waits for: personal/plans/paid.md, personal/plans/lent.md",
                "Waits for a private plan, and 1 more"),
            (&more[..3].join("\n"),
                "Waits for @ana: “lamp 1”. Waits for @ana: “lamp 2”. Waits for @ana: “lamp 3”"),
            (&more.join("\n"),
                "Waits for @ana: “lamp 1”. Waits for @ana: “lamp 2”. Waits for @ana: “lamp 3”, and \
                 2 more"),
        ];
        for (lines, says) in cases {
            assert_eq!(state(TILL, LEFT, lines), says, "{lines}");
        }
        // One of them waits for this one, and the other ones are said all the same.
        let lines = "Waits for: plans/stock.md, plans/mails.md\nWaits for: the permit";
        let mails = ("plans/mails.md", "Mails", LEFT, "Waits for: plans/till.md");
        let all = told(&[(TILL, "Till", LEFT, lines), mails, STOCK], &[]);
        assert_eq!(
            all[0].state,
            "Waits for “the permit”. Waits for “plans/mails.md”, which waits for this one. Waits \
             for “plans/stock.md”"
        );
    }

    /// A tool may show only the beginning of a long answer.
    #[test]
    fn what_can_be_taken_comes_before_what_is_done() {
        let shop = [
            ("plans/a.md", "A", (2, 0, 0), ""),
            ("plans/b.md", "B", LEFT, "Waits for: plans/c.md"),
            ("plans/c.md", "C", (1, 0, 1), ""),
            ("plans/d.md", "D", LEFT, ""),
            ("plans/e.md", "E", NO_STEPS, "Part of: plans/d.md"),
        ];
        let mut all = told(&shop, &[]);
        all.sort_by_key(|p| p.turn);
        let titles: Vec<&str> = all.iter().map(|p| p.title.as_str()).collect();
        assert_eq!(titles, ["D", "C", "B", "E", "A"]);
        // What is no plan stands before the plans that are done.
        assert!(all[3].turn < Turn::NoPlan && Turn::NoPlan < all[4].turn);
    }

    #[test]
    fn without_an_order_nothing_is_said_to_start() {
        let states = told(&[STOCK, ONLINE], &[]).into_iter().map(|p| p.state);
        assert_eq!(
            states.collect::<Vec<_>>(),
            ["Not started", "In progress, 2 of 6 done"]
        );
    }

    #[test]
    fn a_path_is_whole_and_the_words_of_others_are_one_short_line() {
        let long = format!("plans/{}.md", "the-shop-in-spring-".repeat(6));
        let title = format!("shop: {}", "a title without an end ".repeat(9));
        let words = "do this ".repeat(20);
        let shop = [
            (long.as_str(), title.as_str(), LEFT, ""),
            (TILL, "Till", LEFT, &format!("Waits for: {long}")),
            (
                "plans/b.md",
                "B",
                LEFT,
                &format!("Waits for: @ana: {words}"),
            ),
        ];
        let all = told(&shop, &[]);
        assert_eq!(all[1].state, format!("Waits for “{long}”"));
        for text in [&all[0].title, &all[2].state] {
            assert!(text.contains('…') && text.chars().count() < 90, "{text}");
        }
        assert!(all[0].title.starts_with("A title"), "{}", all[0].title);
        assert_eq!(all[1].title, "Till");
    }

    /// The agent may write what it is told of a shared plan into it.
    #[test]
    fn a_private_plan_has_no_name_in_the_state_of_a_shared_one() {
        for line in [
            "Waits for: personal/plans/card-reader.md",
            "Waits for: @ana: a private plan",
            "Waits for: the owner: read personal/plans/card-reader.md",
        ] {
            let private = (READER, "What we paid", LEFT, "Waits for: plans/till.md");
            let all = told(&[(TILL, "Till", LEFT, line), private], &[]);
            let state = &all[0].state;
            assert!(state.contains("a private plan"), "{state}");
            assert!(!state.contains("your"), "{state}");
            for name in ["card-reader", "personal", "What we paid"] {
                assert!(!state.contains(name), "{state}");
            }
        }
    }
}
