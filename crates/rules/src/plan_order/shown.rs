//! What stands on a screen: the groups and their rows, the line above them, and the box of an
//! opened plan. All words come from [`super::words`].

use core::cmp::Reverse;
use std::collections::HashSet;

use super::*;
use crate::words::fill;

/// The groups of the list. `found`: the plans a search found; then each has a row of its own and
/// no title has words, since they would speak of the plans that were not found.
///
/// Can start is there, also empty, when an order is written in any project of the list.
pub fn groups(order: &Order, stands: &[Stand], found: Option<&[usize]>) -> Vec<Group> {
    let mut rows: Vec<usize> = match found {
        Some(found) => found.to_vec(),
        None => (0..stands.len()).filter(|p| stands[*p].own_row).collect(),
    };
    rows.sort_unstable();
    rows.dedup();
    rows.sort_by_key(|p| order.newest(*p));
    let ordered = found.is_none() && order.plans.iter().any(|p| p.ordered);
    let groups = Place::ALL.iter().map(|place| {
        let here = rows.iter().copied();
        let mut rows: Vec<usize> = here.filter(|p| stands[*p].place == *place).collect();
        match place {
            Place::InProgress | Place::CanStart => {
                rows.sort_by_key(|p| Reverse(stands[*p].behind));
            }
            Place::Waits => rows = each_below_what_it_waits_for(order, &rows),
            Place::NeedsYou | Place::NotStarted | Place::Done => {}
        }
        let words = if ordered {
            heading(order, *place, &rows)
        } else {
            Sentence::default()
        };
        Group {
            place: *place,
            rows,
            words,
        }
    });
    groups
        .filter(|g| !g.rows.is_empty() || (ordered && g.place == Place::CanStart))
        .collect()
}

/// The rows of Waits: first what waits for something else than a plan, then each plan below the
/// one it waits for, then the circles.
fn each_below_what_it_waits_for(order: &Order, rows: &[usize]) -> Vec<usize> {
    let waits = |p: usize| order.placed[p].waits.iter();
    let (mut out, rest): (Vec<usize>, Vec<usize>) = rows
        .iter()
        .partition(|p| waits(**p).any(|w| w.plan().is_none()));
    let (rings, rest): (Vec<usize>, Vec<usize>) = rest
        .iter()
        .partition(|p| waits(**p).any(|w| w.ring.is_some()));
    // For how many plans of the rest each one still waits, and who waits for it.
    let among: HashSet<usize> = rest.iter().copied().collect();
    let mut open = vec![0_usize; order.plans.len()];
    let mut next = vec![Vec::new(); order.plans.len()];
    for &plan in &rest {
        for &on in order.plans[plan].on.iter().filter(|on| among.contains(on)) {
            open[plan] += 1;
            next[on].push(plan);
        }
    }
    let free: Vec<usize> = rest.iter().copied().filter(|p| open[*p] == 0).collect();
    let mut way: Vec<usize> = free.into_iter().rev().collect();
    while let Some(plan) = way.pop() {
        out.push(plan);
        next[plan].iter().for_each(|p| open[*p] -= 1);
        way.extend(next[plan].iter().rev().filter(|p| open[**p] == 0));
    }
    out.extend(rest.into_iter().filter(|p| open[*p] > 0));
    out.extend(rings);
    out
}

/// The words behind a group's title, in a list with an order.
fn heading(order: &Order, place: Place, rows: &[usize]) -> Sentence {
    // The plans of the rows and all their parts, each once.
    let all: HashSet<usize> = rows
        .iter()
        .flat_map(|p| order.placed[*p].parts.iter().chain([p]))
        .copied()
        .collect();
    let waits = |is: fn(&OpenWait) -> bool| {
        let plans = all
            .iter()
            .filter(|p| order.placed[**p].waits.iter().any(is));
        plans.count()
    };
    let for_a_plan =
        || waits(|w| matches!(w.on, On::Plan(_) | On::Private { .. } | On::Several { .. }));
    let words = match place {
        Place::CanStart if rows.is_empty() => NOTHING_NOW,
        Place::InProgress | Place::CanStart => {
            let waiting = for_a_plan();
            if waiting > 0 && place == Place::InProgress {
                return Piece::Plain(count(waiting, ONE_WAITS, MANY_WAIT)).into();
            }
            let Some(first) = rows.first().map(|p| &order.plans[*p]) else {
                return Sentence::default();
            };
            let mut projects = rows.iter().map(|p| &order.plans[*p].project);
            let known = first.ordered && projects.all(|p| *p == first.project);
            match rows.len() {
                2 if waiting == 0 && known => NEITHER_WAITS,
                3.. if waiting == 0 && known => NONE_WAITS,
                _ => return Sentence::default(),
            }
        }
        Place::Waits if waits(|w| w.ring.is_some()) > 0 => {
            return Piece::Warning(IN_A_CIRCLE.to_owned()).into();
        }
        Place::NotStarted if rows.len() == 1 => NO_ORDER_ONE,
        Place::NotStarted => NO_ORDER_MANY,
        Place::NeedsYou | Place::Waits | Place::Done => return Sentence::default(),
    };
    Piece::Plain(words.to_owned()).into()
}

/// The line above the list. A part is not counted as a plan, but in its group when it has a row
/// there.
pub fn header(order: &Order, stands: &[Stand], found: Option<&[usize]>) -> Header {
    let groups = groups(order, stands, found);
    let of = |place: Place| {
        groups
            .iter()
            .find(|g| g.place == place)
            .map(|g| g.rows.len())
    };
    let plans = found.map_or_else(
        || order.placed.iter().filter(|p| p.whole.is_none()).count(),
        <[usize]>::len,
    );
    Header {
        plans: count(plans, PLANS_ONE, PLANS_MANY),
        needs_you: of(Place::NeedsYou).map(|n| count(n, NEEDS_YOU_ONE, NEED_YOU_MANY)),
        in_progress: of(Place::InProgress).map(|n| count(n, COUNT_IN_PROGRESS, COUNT_IN_PROGRESS)),
        can_start: of(Place::CanStart)
            .filter(|n| *n > 0)
            .map(|n| count(n, COUNT_CAN_START, COUNT_CAN_START)),
    }
}

/// What the list says about one plan. `can_change`: as for [`menu`]. Without it no button changes a
/// line.
pub fn row(order: &Order, stands: &[Stand], plan: usize, can_change: bool) -> Row {
    let (at, stand) = (&order.placed[plan], &stands[plan]);
    let on_it = works_on(order, stands, plan);
    let sentence = match stand.place {
        Place::Done => None,
        _ if order.waits_for_reader(plan) || !stand.begun => {
            waits_for(order, stands, plan, Far::Said, None).or_else(|| free(order, stand, plan))
        }
        _ => None,
    };
    let can_change = may_change(order, plan, can_change);
    let wait = |which: fn(&OpenWait) -> bool| {
        let ends = can_change.then(|| order.wait_to_end(plan, which));
        ends.flatten()
    };
    let asks = stand.session.as_ref().map(|s| s.group) == Some(SessionGroup::NeedsYou);
    let button = match (stand.place, wait(|w| matches!(w.on, On::You(_)))) {
        (Place::Done, _) => Button::None,
        (_, Some(wait)) => Button::DidIt(wait),
        (Place::NeedsYou, _) if asks => Button::ContinueNow,
        (Place::Waits, _) => wait(|w| w.ring.is_some()).map_or(Button::None, Button::DoThisFirst),
        (Place::NeedsYou | Place::InProgress, _) if stand.begun && on_it.is_none() => {
            Button::Continue
        }
        // A note only stands where its whole does.
        (Place::CanStart | Place::NotStarted, _) if !at.note => Button::Start,
        (Place::NeedsYou | Place::InProgress | Place::CanStart | Place::NotStarted, _) => {
            Button::None
        }
    };
    let tag = match (&stand.session, on_it) {
        _ if stand.place == Place::Done => None,
        // A quiet session says less than a part that somebody works on.
        (Some(own), Some(part)) if own.group == SessionGroup::Quiet => Some(part),
        (Some(_), _) => Some(plan),
        (None, part) => part,
    };
    Row {
        sentence,
        marked: at.by_hand.as_deref().and_then(marked_done_on),
        under: under(order, stands, plan),
        button,
        tag,
    }
}

/// Whether a line of a plan can be changed here: also not when no line can stand in its file.
fn may_change(order: &Order, plan: usize, can_change: bool) -> bool {
    can_change && order.plans[plan].in_plans
}

/// The plan itself or its newest part that somebody works on now.
fn works_on(order: &Order, stands: &[Stand], plan: usize) -> Option<usize> {
    let mut all = [plan].into_iter().chain(order.placed[plan].parts.clone());
    all.find(|p| stands[*p].session.as_ref().is_some_and(OnIt::live))
}

/// The sentence of a plan that has not begun and has no open wait of its own.
pub(super) fn free(order: &Order, stand: &Stand, plan: usize) -> Option<Sentence> {
    let at = &order.placed[plan];
    let under = |template, whole| {
        let name = called(order, whole, None);
        Some(Sentence::of(template, &[("name", name)]))
    };
    // Why it waits comes before a file that is not there, which holds nothing back.
    if let Some(whole) = at.whole.filter(|_| stand.place == Place::Waits) {
        return under(WAITS_WITH, whole);
    }
    if let Some(gone) = at.missing.first() {
        let path = Piece::Name(gone.path.clone()).into();
        return Some(Sentence::of(SHOULD_WAIT, &[("path", path)]).warning());
    }
    if let Some(whole) = at.whole {
        return under(PART_OF, whole);
    }
    if stand.place != Place::CanStart {
        return None;
    }
    if let Some(over) = at.over.last() {
        return Some(Sentence::of(
            IS_DONE,
            &[("name", called(order, *over, None))],
        ));
    }
    let did = Sentence::from(Piece::Name(at.did.clone()?));
    Some(Sentence::of(THING_IS_DONE, &[("what", did)]))
}

/// Whether the sentence of a wait says how far the other plan is.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Far {
    Said,
    LeftOut,
}

/// The wait that the sentence of a plan names first.
pub(super) fn first_said(at: &Placed) -> Option<&OpenWait> {
    at.waits.iter().min_by_key(|w| said_in_turn(w))
}

/// The order in which waits are said: something the reader does, then another person, a private
/// plan, a name that fits several, words, a circle, and only then the plans.
pub(super) fn said_in_turn(wait: &OpenWait) -> u8 {
    match (&wait.on, wait.ring) {
        (_, Some(_)) => 5,
        (On::You(_), None) => 0,
        (On::Person { .. }, None) => 1,
        (On::Private { .. }, None) => 2,
        (On::Several { .. }, None) => 3,
        (On::Words(_), None) => 4,
        (On::Plan(_), None) => 6,
    }
}

/// "Waits for Order online, 2 of 6 done", from the lines of the plan's own file. `None` when
/// nothing in it is open. `whole`: the sentence stands under this plan, whose name its parts lose.
/// A circle is always said: a person must choose, whatever else the plan waits for.
fn waits_for(
    order: &Order,
    stands: &[Stand],
    plan: usize,
    far: Far,
    whole: Option<usize>,
) -> Option<Sentence> {
    let at = &order.placed[plan];
    let first = first_said(at)?;
    let on = &order.plans[plan].on;
    let plans = || names(order, on, whole);
    let in_a_circle = |wait: &OpenWait| in_a_circle(order, plan, wait, whole);
    let mut out = match (in_a_circle(first), waits_for_no_plan(&first.on)) {
        (Some(name), _) => return Some(Sentence::of(WAITS_FOR, &[("names", name)])),
        (None, Some(waits)) => waits,
        (None, None) => waits_for_plans(order, stands, on, far, whole),
    };
    let and_plans = matches!(first.on, On::You(_) | On::Person { .. } | On::Words(_));
    let circle = at.waits.iter().find_map(in_a_circle);
    if let Some(names) = circle.or_else(|| (and_plans && !on.is_empty()).then(plans)) {
        out.append(Sentence::of(AND_FOR, &[("names", names)]));
    }
    Some(out)
}

/// "Order online, which waits for this one": what a wait of `plan` that closes a circle is for.
/// `None` for one that closes none.
pub(super) fn in_a_circle(
    order: &Order,
    plan: usize,
    wait: &OpenWait,
    whole: Option<usize>,
) -> Option<Sentence> {
    let which = match wait.ring? {
        Ring::ThisOne => WHICH_WAITS_FOR_THIS,
        Ring::APartOfIt => WHICH_WAITS_FOR_PART,
    };
    let mut out = match wait.plan() {
        Some(to) => called(order, to, whole),
        None => Piece::Plain(order.wait_to_end(plan, |w| w == wait)?.name).into(),
    };
    out.push(Piece::Warning(which.to_owned()));
    Some(out)
}

/// The sentence of a wait for something else than a plan that its reader sees. `None` for a plan.
pub(super) fn waits_for_no_plan(on: &On) -> Option<Sentence> {
    let name = |text: &str| Sentence::from(Piece::Name(text.to_owned()));
    let person = |who: &str| Sentence::from(Piece::Person(who.to_owned()));
    Some(match on {
        On::Plan(_) => return None,
        On::You(what) => Sentence::of(WAITS_FOR_YOU, &[("what", name(what))]),
        On::Person { who, what } => {
            let values = [("who", person(who)), ("what", name(what))];
            Sentence::of(WAITS_FOR_PERSON, &values)
        }
        On::Private { mine: true, .. } => Sentence::of(WAITS_FOR_YOUR_PRIVATE, &[]),
        On::Private { who: Some(who), .. } => {
            Sentence::of(WAITS_FOR_PRIVATE_OF, &[("who", person(who))])
        }
        On::Private { who: None, .. } => Sentence::of(WAITS_FOR_PRIVATE, &[]),
        On::Several { name: file, count } => {
            let count = Piece::Plain(count.to_string()).into();
            Sentence::of(WAITS_FOR_SEVERAL, &[("file", name(file)), ("n", count)])
        }
        On::Words(words) if words.is_empty() => Sentence::of(WAITS_FOR_NOTHING_SAID, &[]),
        On::Words(words) => Sentence::of(WAITS_FOR, &[("names", name(words))]),
    })
}

/// The sentence of a wait for these plans: of one that has begun also how far it is.
pub(super) fn waits_for_plans(
    order: &Order,
    stands: &[Stand],
    on: &[usize],
    far: Far,
    whole: Option<usize>,
) -> Sentence {
    match on {
        [to] if far == Far::Said && stands[*to].begun => {
            let far = Piece::Plain(how_far(order, *to)).into();
            let values = [("name", called(order, *to, whole)), ("far", far)];
            Sentence::of(WAITS_FOR_BEGUN, &values)
        }
        on => Sentence::of(WAITS_FOR, &[("names", names(order, on, whole))]),
    }
}

/// How far a plan is that has begun: "2 of 6 done" or "in progress".
fn how_far(order: &Order, plan: usize) -> String {
    let p = &order.plans[plan];
    if p.done == 0 {
        return IN_PROGRESS.to_owned();
    }
    let (done, total) = (p.done.to_string(), p.total.to_string());
    fill(STEPS_DONE, &[("done", &done), ("total", &total)])
}

/// The name of a plan in a sentence, drawn as a name.
fn called(order: &Order, plan: usize, whole: Option<usize>) -> Sentence {
    Piece::Name(order.name_under(plan, whole)).into()
}

/// "A", "A and B", "A, B and 2 more"
pub(super) fn names(order: &Order, plans: &[usize], whole: Option<usize>) -> Sentence {
    let name = |at: usize| called(order, plans[at], whole);
    match plans.len() {
        0 => Sentence::default(),
        1 => name(0),
        2 => Sentence::of(TWO_NAMES, &[("a", name(0)), ("b", name(1))]),
        n => {
            let more = Piece::Plain((n - 2).to_string()).into();
            Sentence::of(MORE_NAMES, &[("a", name(0)), ("b", name(1)), ("n", more)])
        }
    }
}

/// The lines under a plan.
fn under(order: &Order, stands: &[Stand], plan: usize) -> Vec<Under> {
    let (at, stand) = (&order.placed[plan], &stands[plan]);
    let done = stand.place == Place::Done;
    let begun = (!done && stand.begun && !order.waits_for_reader(plan))
        .then(|| waits_for(order, stands, plan, Far::LeftOut, None))
        .flatten()
        .map(|waits| Sentence::of(BEGUN_THOUGH, &[("waits", waits.small_first())]));
    let mut out: Vec<Under> = begun
        .into_iter()
        .chain(parts_line(order, stands, plan))
        .map(|words| Under {
            words,
            arrow: false,
        })
        .collect();
    // Under Not started it would speak against the title: a shared plan stands there although a
    // plan waits for its private part.
    let goes_on = matches!(
        stand.place,
        Place::NeedsYou | Place::InProgress | Place::CanStart
    );
    if goes_on && !stand.after.is_empty() {
        let after = names(order, &stand.after, None);
        let more = stand.behind - stand.after.len();
        let words = if more > 0 {
            let more = Piece::Plain(more.to_string()).into();
            Sentence::of(AFTER_THIS_MORE, &[("names", after), ("n", more)])
        } else {
            Sentence::of(AFTER_THIS, &[("names", after)])
        };
        out.push(Under { words, arrow: true });
    }
    out.extend(warnings(at, stand).map(|words| Under {
        words,
        arrow: false,
    }));
    out
}

fn warnings(at: &Placed, stand: &Stand) -> impl Iterator<Item = Sentence> {
    let notes = at.notes.iter().filter(|_| stand.place != Place::Done);
    notes.map(|n| Piece::Warning(n.sentence().to_owned()).into())
}

/// Where a part stands, for the order of the parts and for their numbers. A note is only what its
/// whole is, so it is counted by itself.
#[derive(Clone, Copy, PartialEq, Eq)]
enum PartPlace {
    In(Place),
    Note,
}

fn part_place(order: &Order, stands: &[Stand], part: usize) -> PartPlace {
    let stand = &stands[part];
    if order.placed[part].note && !stand.begun && stand.place != Place::Done {
        PartPlace::Note
    } else {
        PartPlace::In(stand.place)
    }
}

/// The parts of a plan as they are named: the done ones first, those without steps last, then the
/// newest.
fn parts_in_order(order: &Order, stands: &[Stand], plan: usize) -> Vec<usize> {
    let mut parts = order.placed[plan].parts.clone();
    parts.sort_by_key(|p| match part_place(order, stands, *p) {
        PartPlace::In(Place::Done) => 0,
        PartPlace::In(Place::NeedsYou) => 1,
        PartPlace::In(Place::InProgress) => 2,
        PartPlace::In(Place::CanStart) => 3,
        PartPlace::In(Place::Waits) => 4,
        PartPlace::In(Place::NotStarted) => 5,
        PartPlace::Note => 6,
    });
    parts
}

/// "Parts: A (2 of 4 done), B": up to three by name, more by numbers only.
fn parts_line(order: &Order, stands: &[Stand], plan: usize) -> Option<Sentence> {
    const COUNTED: [(PartPlace, &str, &str); 7] = [
        (PartPlace::In(Place::NeedsYou), NEEDS_YOU_ONE, NEED_YOU_MANY),
        (
            PartPlace::In(Place::InProgress),
            COUNT_IN_PROGRESS,
            COUNT_IN_PROGRESS,
        ),
        (
            PartPlace::In(Place::CanStart),
            COUNT_CAN_START,
            COUNT_CAN_START,
        ),
        (PartPlace::In(Place::Waits), WAITS_ONE, WAIT_MANY),
        (
            PartPlace::In(Place::NotStarted),
            COUNT_NOT_STARTED,
            COUNT_NOT_STARTED,
        ),
        (PartPlace::Note, COUNT_NO_STEPS, COUNT_NO_STEPS),
        (PartPlace::In(Place::Done), COUNT_DONE, COUNT_DONE),
    ];
    let parts = &order.placed[plan].parts;
    if parts.len() > 3 {
        let places: Vec<PartPlace> = parts
            .iter()
            .map(|p| part_place(order, stands, *p))
            .collect();
        let counts = COUNTED.iter().filter_map(|(place, one, many)| {
            let n = places.iter().filter(|p| *p == place).count();
            (n > 0).then(|| count(n, one, many))
        });
        let counts = counts.collect::<Vec<_>>().join(", ");
        return Some(Sentence::of(
            PARTS,
            &[("parts", Piece::Plain(counts).into())],
        ));
    }
    let alone = parts.len() == 1;
    let named = parts_in_order(order, stands, plan)
        .into_iter()
        .map(|p| part_named(order, stands, p, plan, alone));
    let all = joined(named, ", ")?;
    Some(match alone {
        true => Sentence::of(ONE_PART, &[("part", all)]),
        false => Sentence::of(PARTS, &[("parts", all)]),
    })
}

/// Sentences behind each other. `None` for none.
pub(super) fn joined(all: impl Iterator<Item = Sentence>, between: &str) -> Option<Sentence> {
    all.reduce(|mut out, next| {
        out.push(Piece::Plain(between.to_owned()));
        out.append(next);
        out
    })
}

/// "The home page (2 of 4 done)": a part under its whole, with its own state if it has one.
/// `alone`: the tag of the whole says already that somebody works on it.
fn part_named(order: &Order, stands: &[Stand], part: usize, whole: usize, alone: bool) -> Sentence {
    let (at, stand) = (&order.placed[part], &stands[part]);
    let plain = |text: String| Sentence::from(Piece::Plain(text));
    let live = stand.session.as_ref().filter(|s| s.live());
    let worked_on = live.and_then(|s| match &s.who {
        None => Some(WORKED_ON_NOW.to_owned()),
        // While it waits for its own person nobody works on it.
        Some(_) if s.group != SessionGroup::Working => None,
        Some(who) => Some(fill(WORKS_ON_IT, &[("who", who)])),
    });
    // The tag says all that is known of a part without steps while somebody works on it.
    let tag_says_it = alone && live.is_some() && order.plans[part].total == 0;
    let state = if part_place(order, stands, part) == PartPlace::Note {
        None
    } else if at.done {
        Some(plain(PART_DONE.to_owned()))
    } else if let Some(worked_on) = worked_on.filter(|_| !alone) {
        Some(plain(worked_on))
    } else if stand.begun && !tag_says_it {
        Some(plain(how_far(order, part)))
    } else if stand.place == Place::CanStart {
        Some(plain(PART_CAN_START.to_owned()))
    } else {
        let waits = waits_for(order, stands, part, Far::LeftOut, Some(whole));
        waits.map(Sentence::small_first)
    };
    let name = called(order, part, Some(whole));
    match state {
        Some(state) => Sentence::of(PART_STATE, &[("name", name), ("state", state)]),
        None => name,
    }
}

/// The box of an opened plan. It is empty for a plan in no order. `can_change`: as for [`menu`].
/// Without it no item has a button.
pub fn opened(order: &Order, stands: &[Stand], plan: usize, can_change: bool) -> Vec<BoxRow> {
    let (at, stand) = (&order.placed[plan], &stands[plan]);
    let can_change = may_change(order, plan, can_change);
    let done = stand.place == Place::Done;
    let ringed = at.waits.iter().any(|w| w.ring.is_some());
    let row = |title, items: Vec<BoxItem>, says| {
        let row = BoxRow { title, items, says };
        (!row.items.is_empty() || !row.says.is_empty()).then_some(row)
    };
    let named = |plans: &[usize]| -> Vec<BoxItem> {
        let item = |p: &usize| BoxItem::plan(called(order, *p, None), *p);
        plans.iter().map(item).collect()
    };

    let waits = if done {
        Vec::new()
    } else {
        waits_in_the_box(order, stands, plan, can_change)
    };
    let beside = beside(order, stands, plan);
    let mut says: Vec<Sentence> = Vec::new();
    if beside.len() > 3 {
        says.push(Piece::Plain(count(beside.len() - 3, AND_MORE, AND_MORE)).into());
    }
    if !beside.is_empty() {
        says.push(Piece::Plain(SAME_FILES.to_owned()).into());
    }
    let after: &[usize] = if ringed || done { &[] } else { &stand.after };
    let parts = parts_in_order(order, stands, plan)
        .into_iter()
        .map(|p| BoxItem::plan(part_named(order, stands, p, plan, false), p))
        .collect::<Vec<_>>();
    let parts_title = if parts.len() == 1 {
        BOX_PART
    } else {
        BOX_PARTS
    };
    let whole = at.whole.map(|whole| {
        let with = stand.held && stand.place == Place::Waits && at.waits.is_empty();
        let says = match at.note {
            true => Some(GOES_WITH_IT),
            false => with.then_some(WAITS_WITH_IT),
        };
        let says = says.map(|s| Piece::Plain(s.to_owned()).into());
        BoxItem {
            under: says.into_iter().collect(),
            button: can_change.then_some(BoxButton::Remove),
            ..BoxItem::plan(called(order, whole, None), whole)
        }
    });
    [
        row(Some(BOX_WAITS_FOR), waits, Vec::new()),
        row(
            Some(BOX_BESIDE),
            named(&beside[..beside.len().min(3)]),
            says,
        ),
        row(Some(BOX_AFTER), named(after), Vec::new()),
        row(Some(parts_title), parts, Vec::new()),
        row(Some(BOX_PART_OF), whole.into_iter().collect(), Vec::new()),
        row(None, Vec::new(), warnings(at, stand).collect()),
    ]
    .into_iter()
    .flatten()
    .collect()
}

/// The menu of a plan: its groups with a line between them, without what can't be used.
/// `can_change`: its lines can be changed here. A session that saves its plan by itself would write
/// over them.
pub fn menu(order: &Order, stands: &[Stand], plan: usize, can_change: bool) -> Vec<Vec<MenuLine>> {
    let (at, p) = (&order.placed[plan], &order.plans[plan]);
    let can_change = may_change(order, plan, can_change);
    let mut lines = Vec::new();
    if can_change {
        lines.extend((!at.done).then_some(MenuLine::AddWait));
        let mut others = order.plans.iter().enumerate();
        let another = others.any(|(i, o)| i != plan && o.in_plans && o.project == p.project);
        lines.extend((another && at.parts.is_empty()).then_some(MenuLine::MakePartOf));
        lines.extend(
            order
                .waits_to_end(plan)
                .into_iter()
                .map(MenuLine::RemoveWait),
        );
        let whole = at.whole.map(|whole| order.name(whole));
        lines.extend(whole.map(MenuLine::RemoveFrom));
    }
    let waits = !at.waits.is_empty() || stands[plan].held;
    let starts = waits && !at.note && works_on(order, stands, plan).is_none();
    let row = || row(order, stands, plan, can_change).button;
    let has_one = || {
        matches!(
            row(),
            Button::Start | Button::Continue | Button::ContinueNow
        )
    };
    let mut last = Vec::new();
    last.extend((!at.done && starts && !has_one()).then_some(MenuLine::StartAnyway));
    if can_change && p.total == 0 {
        last.extend((!at.done).then_some(MenuLine::MarkDone));
        let undoes = at.by_hand.is_some() && !p.stays_done;
        last.extend(undoes.then_some(MenuLine::NotDone));
    }
    let groups = [vec![MenuLine::Open], lines, last].into_iter();
    groups.filter(|g| !g.is_empty()).collect()
}

/// What a change that was saved leaves, for the line after it. `before` and `after` are the same
/// plans in the same places of their list.
pub fn then(
    change: PlanChange,
    plan: usize,
    before: (&Order, &[Stand]),
    after: (&Order, &[Stand]),
) -> Then {
    let (order, stands) = after;
    match change {
        PlanChange::DidIt if stands[plan].begun => Then::Nothing,
        PlanChange::DidIt => match (still_waits(order, plan), stands[plan].place) {
            (Some(other), _) => Then::StillWaits(other),
            (None, Place::CanStart) => Then::CanStart(vec![order.name(plan)]),
            (None, _) => Then::Nothing,
        },
        PlanChange::Done => {
            // A plan done by its parts can be done with this one.
            let ended = [Some(plan), before.0.placed[plan].whole];
            let waited = |p: &usize| {
                let mut on = before.0.plans[*p].on.iter();
                on.any(|on| ended.contains(&Some(*on)))
            };
            let free = |p: &usize| {
                before.1[*p].place != Place::CanStart && stands[*p].place == Place::CanStart
            };
            let plans = (0..stands.len()).filter(waited).filter(free);
            Then::CanStart(plans.map(|p| order.name(p)).collect())
        }
        PlanChange::WaitFor
        | PlanChange::NoWait
        | PlanChange::PartOf
        | PlanChange::NotPartOf
        | PlanChange::NotDone => Then::Nothing,
    }
}

/// What a plan waits for, as it goes on behind "still waits for": what its row says first.
fn still_waits(order: &Order, plan: usize) -> Option<String> {
    let first = first_said(&order.placed[plan])?;
    let plans = || names(order, &order.plans[plan].on, None).text();
    let mut out = match &first.on {
        On::Plan(_) => return Some(plans()),
        On::You(what) => fill(YOU_DO, &[("what", what)]),
        On::Person { who, what } => fill(BOX_PERSON, &[("who", who), ("what", what)]),
        On::Private { .. } | On::Several { .. } | On::Words(_) => {
            order.wait_to_end(plan, |w| w.on == first.on)?.name
        }
    };
    if !order.plans[plan].on.is_empty() {
        out.push_str(&fill(AND_FOR, &[("names", &plans())]));
    }
    Some(out)
}

impl BoxItem {
    fn plan(words: Sentence, plan: usize) -> BoxItem {
        BoxItem {
            words,
            plan: Some(plan),
            under: Vec::new(),
            first: Vec::new(),
            button: None,
        }
    }
}

/// Each open wait of a plan, then the plans it names that are not there.
fn waits_in_the_box(
    order: &Order,
    stands: &[Stand],
    plan: usize,
    can_change: bool,
) -> Vec<BoxItem> {
    let at = &order.placed[plan];
    let name = |text: String| Sentence::from(Piece::Name(text));
    let plain = |text: String| Sentence::from(Piece::Plain(text));
    let warning = |text: &str| Sentence::from(Piece::Warning(text.to_owned()));
    let mut to_end = order.waits_to_end(plan);
    let gone = to_end.split_off(at.waits.len());
    let waits = at.waits.iter().zip(to_end).map(|(wait, to_end)| {
        let mut first = Vec::new();
        let ring = wait.ring.map(|ring| match ring {
            Ring::ThisOne => warning(IT_WAITS_FOR_THIS),
            Ring::APartOfIt => warning(IT_WAITS_FOR_PART),
        });
        let (words, under) = match &wait.on {
            On::Plan(to) => {
                let under = match ring {
                    Some(ring) => vec![ring],
                    None => {
                        // What this plan waits for itself has an item of its own.
                        first = order.before(stands, *to);
                        first.retain(|p| !order.plans[plan].on.contains(p));
                        let names = first.iter().map(|p| called(order, *p, None));
                        let names = joined(names, THEN);
                        let first = names.map(|n| Sentence::of(FIRST, &[("names", n)]));
                        let state = plain(state(order, stands, *to));
                        [state].into_iter().chain(first).collect()
                    }
                };
                (called(order, *to, None), under)
            }
            On::You(what) => (name(fill(BOX_YOU, &[("what", what)])), Vec::new()),
            On::Person { who, what } => {
                let words = fill(BOX_PERSON, &[("who", who), ("what", what)]);
                (name(words), Vec::new())
            }
            On::Private { who, .. } => {
                let who = who.as_deref().map(|w| w.trim_start_matches('@'));
                let says = who.map(|who| plain(fill(ONLY_THEY_SEE, &[("name", who)])));
                let under = says.into_iter().chain(ring).collect();
                (name(large_first(&to_end.name)), under)
            }
            On::Several { name: file, count } => {
                let says = fill(BOX_SEVERAL, &[("n", &count.to_string())]);
                (name(file.clone()), vec![plain(says)])
            }
            On::Words(words) if words.is_empty() => (plain(BOX_EMPTY.to_owned()), Vec::new()),
            On::Words(words) => (name(words.clone()), Vec::new()),
        };
        BoxItem {
            words,
            plan: wait.plan(),
            under,
            first,
            button: can_change.then_some(match (&wait.on, wait.ring) {
                (On::You(_), _) => BoxButton::DidIt(to_end),
                (_, Some(_)) => BoxButton::DoThisFirst(to_end),
                (_, None) => BoxButton::RemoveWait(to_end),
            }),
        }
    });
    let missing = gone.into_iter().map(|gone| BoxItem {
        words: name(gone.name.clone()),
        plan: None,
        under: vec![warning(BOX_NOT_THERE)],
        first: Vec::new(),
        button: can_change.then_some(BoxButton::RemoveWait(gone)),
    });
    waits.chain(missing).collect()
}

/// The plans in progress in the project of a plan that does not wait, where neither waits for the
/// other; the newest first.
fn beside(order: &Order, stands: &[Stand], plan: usize) -> Vec<usize> {
    let (at, stand) = (&order.placed[plan], &stands[plan]);
    let waits = !at.waits.is_empty() || stand.held || stand.place == Place::Waits;
    if waits || at.done || at.note || !order.plans[plan].ordered {
        return Vec::new();
    }
    let needs = order.waits_in_the_end();
    let before = graph::led_to(&needs, [plan]);
    let these = at.parts.iter().copied().chain([plan]);
    let behind = graph::led_to(&graph::turned(&needs), these);
    let apart = |p: usize| {
        !behind[p] && !before[p] && !order.placed[p].parts.iter().any(|part| before[*part])
    };
    let mut out: Vec<usize> = (0..stands.len())
        .filter(|p| stands[*p].place == Place::InProgress && stands[*p].own_row)
        .filter(|p| *p != plan && at.whole != Some(*p) && order.placed[*p].whole != Some(plan))
        .filter(|p| order.plans[*p].project == order.plans[plan].project && apart(*p))
        .collect();
    out.sort_by_key(|p| order.newest(*p));
    out
}

/// Where a plan stands, as the picker and the box say it under its name: "In progress, 2 of 6
/// done". Only in progress it says how far.
pub fn state(order: &Order, stands: &[Stand], plan: usize) -> String {
    match stands[plan].place {
        Place::InProgress => in_progress(order, plan),
        place => place.label().to_owned(),
    }
}

/// "In progress, 2 of 6 done"
pub(super) fn in_progress(order: &Order, plan: usize) -> String {
    let group = Place::InProgress.label();
    if order.plans[plan].done == 0 {
        return group.to_owned();
    }
    fill(
        STATE_FAR,
        &[("group", group), ("far", &how_far(order, plan))],
    )
}
