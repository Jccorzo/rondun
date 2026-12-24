//! Walks along plans that point at other plans. None of them calls itself: a chain of plans may be
//! longer than a stack is deep.

/// For each plan, the number of its circle. Plans that lead to each other have one number, every
/// other plan has its own. A plan never leads to a greater number than its own.
pub(super) fn circles(next: &[Vec<usize>]) -> Vec<usize> {
    const NONE: usize = usize::MAX;
    let mut circle = vec![NONE; next.len()];
    // When the walk came to a plan, and the first plan of the open ones that it leads back to.
    let mut came = vec![NONE; next.len()];
    let mut back = vec![NONE; next.len()];
    let (mut steps, mut found) = (0, 0);
    // The plans whose circle isn't known yet, and the way from the first plan to this one with
    // how many of its pointers were followed.
    let (mut open, mut way) = (Vec::new(), Vec::new());
    for first in 0..next.len() {
        if came[first] != NONE {
            continue;
        }
        way.push((first, 0));
        while let Some((plan, followed)) = way.last_mut() {
            let plan = *plan;
            if *followed == 0 && came[plan] == NONE {
                (came[plan], back[plan]) = (steps, steps);
                steps += 1;
                open.push(plan);
            }
            if let Some(&to) = next[plan].get(*followed) {
                *followed += 1;
                if came[to] == NONE {
                    way.push((to, 0));
                } else if circle[to] == NONE {
                    back[plan] = back[plan].min(came[to]);
                }
                continue;
            }
            way.pop();
            if let Some(&(before, _)) = way.last() {
                back[before] = back[before].min(back[plan]);
            }
            if back[plan] == came[plan] {
                while let Some(member) = open.pop() {
                    circle[member] = found;
                    if member == plan {
                        break;
                    }
                }
                found += 1;
            }
        }
    }
    circle
}

/// The plans in an order in which each comes after all that it leads to, but for its circle.
pub(super) fn last_first(circle: &[usize]) -> Vec<usize> {
    let mut plans: Vec<usize> = (0..circle.len()).collect();
    plans.sort_by_key(|p| circle[*p]);
    plans
}

/// Which plans these lead to. One of them is only among them when a plan leads to it.
pub(super) fn led_to(next: &[Vec<usize>], from: impl IntoIterator<Item = usize>) -> Vec<bool> {
    let mut there = vec![false; next.len()];
    let mut todo: Vec<usize> = from.into_iter().collect();
    while let Some(plan) = todo.pop() {
        for &to in &next[plan] {
            if !there[to] {
                there[to] = true;
                todo.push(to);
            }
        }
    }
    there
}

/// The same plans with every pointer turned around.
pub(super) fn turned(next: &[Vec<usize>]) -> Vec<Vec<usize>> {
    let mut back = vec![Vec::new(); next.len()];
    for (plan, to) in next.iter().enumerate() {
        for &to in to {
            back[to].push(plan);
        }
    }
    back
}

/// How many other plans each plan leads to.
pub(super) fn how_many(next: &[Vec<usize>]) -> Vec<usize> {
    let circle = circles(next);
    let order = last_first(&circle);
    // For 128 plans at a time: which of them each circle leads to, itself among them.
    let mut reached = vec![0_u128; next.len()];
    let mut many = vec![0; next.len()];
    for block in (0..next.len()).step_by(128) {
        reached.fill(0);
        for &plan in &order {
            let own = plan.checked_sub(block).filter(|bit| *bit < 128);
            let mut seen = own.map_or(0, |bit| 1 << bit);
            for &to in &next[plan] {
                seen |= reached[circle[to]];
            }
            reached[circle[plan]] |= seen;
        }
        for (many, reached) in many.iter_mut().zip(&reached) {
            *many += reached.count_ones() as usize;
        }
    }
    circle.iter().map(|c| many[*c] - 1).collect()
}

/// What goes before a plan, in the order of the work: each one behind all that goes before it.
pub(super) fn before<'a>(
    plan: usize,
    next: impl Fn(usize) -> &'a [usize],
    plans: usize,
) -> Vec<usize> {
    let mut seen = vec![false; plans];
    seen[plan] = true;
    let (mut out, mut way) = (Vec::new(), vec![(plan, 0)]);
    while let Some((at, followed)) = way.last_mut() {
        if let Some(&to) = next(*at).get(*followed) {
            *followed += 1;
            if !seen[to] {
                seen[to] = true;
                way.push((to, 0));
            }
        } else {
            out.push(*at);
            way.pop();
        }
    }
    out.pop();
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 0 → 1 → 2 → 3 → 1, 3 → 4, 5 → 4.
    fn plans() -> Vec<Vec<usize>> {
        vec![vec![1], vec![2], vec![3], vec![1, 4], vec![], vec![4]]
    }

    #[test]
    fn plans_that_lead_to_each_other_are_one_circle() {
        let circle = circles(&plans());
        assert!(circle[1] == circle[2] && circle[2] == circle[3]);
        assert!(circle[4] < circle[1] && circle[1] < circle[0]);
        assert!(circle[4] < circle[5] && circle[5] != circle[0]);
        let order = last_first(&circle);
        assert_eq!(order[0], 4);
    }

    #[test]
    fn a_plan_leads_to_all_behind_it_and_counts_each_once() {
        assert_eq!(how_many(&plans()), [4, 3, 3, 3, 0, 1]);
        let led = |from| -> Vec<usize> {
            let there = led_to(&plans(), [from]);
            (0..there.len()).filter(|p| there[*p]).collect()
        };
        assert_eq!(led(0), [1, 2, 3, 4]);
        assert_eq!(led(2), [1, 2, 3, 4]);
        assert_eq!(led(5), [4]);
        assert_eq!(turned(&plans())[4], [3, 5]);
        // Two ways to the same plans, in more than one block.
        let wide: Vec<Vec<usize>> = (0..300)
            .map(|p| (p + 1..(p + 3).min(300)).collect())
            .collect();
        let many: Vec<usize> = (0..300).map(|p| 299 - p).collect();
        assert_eq!(how_many(&wide), many);
    }

    #[test]
    fn what_goes_before_stands_in_the_order_of_the_work() {
        let next = [vec![1, 2], vec![3], vec![3, 1], vec![], vec![0]];
        assert_eq!(before(4, |p| &next[p], 5), [3, 1, 2, 0]);
        let all = plans();
        assert_eq!(before(1, |p| &all[p], 6), [4, 3, 2]);
        assert!(before(4, |p| &all[p], 6).is_empty());
    }
}
