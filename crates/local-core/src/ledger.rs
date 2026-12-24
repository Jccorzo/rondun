//! The weekly counts ("Saved"): numbers only, made on read from the store's stops and tallies.

use crate::stored::StoreLocal;
use api::requests::{MinuteCount, WeekCountsPut};
use api::views::{ContinueCounts, LedgerWeek};
use rules::ledger::{RestatementGrade, TallyKind, week_of};
use rules::repository::Home;
use rules::session::Agent;
use rules::settings::ShareCounts;
use rules::stop::{StopKind, StopState};
use rules::{Code, Millis, Refusal};
use store::{LedgerFacts, StopFact};

/// Weeks shown when the reader doesn't say: this one and the 4 before.
pub const WEEKS_DEFAULT: usize = 5;
/// The most weeks one read answers.
pub const WEEKS_MAX: usize = 53;
/// The weeks sent: this one, and the one before (its last stops can still go back to work).
pub const WEEKS_SENT: usize = 2;

/// The ISO weeks of `now` and the `n - 1` before, newest first.
pub fn weeks(now: Millis, n: usize) -> Vec<String> {
    (0..n as i64)
        .map(|i| week_of(now - Millis::days(7 * i)))
        .collect()
}

/// Whole minutes from the stop until work went on.
fn minutes(s: &StopFact) -> Option<u32> {
    let back = s.back_at?;
    (back >= s.stopped_at).then(|| ((back.0 - s.stopped_at.0) / 60_000) as u32)
}

/// How many stops of `week` went back to work after each whole number of minutes: the server
/// merges these across machines into one median.
pub fn minute_counts(facts: &LedgerFacts, week: &str) -> Vec<MinuteCount> {
    let mut counts: std::collections::BTreeMap<u32, u32> = Default::default();
    for m in facts
        .stops
        .iter()
        .filter(|s| week_of(s.stopped_at) == week)
        .filter_map(minutes)
    {
        *counts.entry(m).or_default() += 1;
    }
    counts
        .into_iter()
        .map(|(minutes, count)| MinuteCount { minutes, count })
        .collect()
}

/// The lower middle of the minutes: always one of them.
pub fn median(counts: &[MinuteCount]) -> Option<u32> {
    let total: u32 = counts.iter().map(|c| c.count).sum();
    if total == 0 {
        return None;
    }
    let middle = (total - 1) / 2;
    let mut seen = 0;
    for c in counts {
        seen += c.count;
        if seen > middle {
            return Some(c.minutes);
        }
    }
    None
}

/// One week's counts.
pub fn week(facts: &LedgerFacts, week: &str) -> LedgerWeek {
    let mut out = LedgerWeek {
        week: week.to_owned(),
        median_minutes_to_work: median(&minute_counts(facts, week)),
        links: facts
            .links
            .iter()
            .filter(|at| week_of(**at) == week)
            .count() as u32,
        ..Default::default()
    };
    for s in facts.stops.iter().filter(|s| week_of(s.stopped_at) == week) {
        let kind = &mut out.stops_by_kind;
        *match s.kind {
            StopKind::Limit => &mut kind.limit,
            StopKind::Billing => &mut kind.billing,
            StopKind::Error => &mut kind.error,
            StopKind::LeaseRanOut => &mut kind.lease,
        } += 1;
        if s.state == StopState::Continued
            && let Some(agent) = s.continued_with
        {
            *continued(&mut out.continues_by_tool, agent) += 1;
        }
    }
    for (_, kind, n) in facts.tallies.iter().filter(|(w, _, _)| w == week) {
        match kind {
            TallyKind::KeptUncommitted => out.kept_uncommitted += n,
            TallyKind::EditWarning | TallyKind::LoopWarning => out.warnings += n,
            TallyKind::LoopPaused => out.loops_paused += n,
            // The pilot's restatement grades are not in the weekly view.
            TallyKind::RestatedRight | TallyKind::RestatedPartly | TallyKind::RestatedWrong => {}
        }
    }
    out
}

fn continued(c: &mut ContinueCounts, agent: Agent) -> &mut u32 {
    match agent {
        Agent::OpenCode => &mut c.opencode,
        Agent::ClaudeCode => &mut c.claude_code,
        Agent::Codex => &mut c.codex,
        Agent::Antigravity => &mut c.antigravity,
        Agent::Cursor => &mut c.grok,
    }
}

/// The pilot's restatement grades of a week: counts of each answer.
pub fn restated(facts: &LedgerFacts, week: &str) -> serde_json::Value {
    let n = |g: RestatementGrade| -> u32 {
        facts
            .tallies
            .iter()
            .filter(|(w, k, _)| w == week && *k == g.tally())
            .map(|(_, _, n)| n)
            .sum()
    };
    serde_json::json!({
        "right": n(RestatementGrade::Right),
        "partly": n(RestatementGrade::Partly),
        "wrong": n(RestatementGrade::Wrong),
    })
}

/// Queues the weeks whose numbers changed since they were last queued: each team repository's
/// for its team (`team_week_counts_put`, through the outbox), and this machine's for the pilot,
/// only while sharing is on (`pilot_sends`). Run with every tidy pass; nothing about a session
/// but numbers is in either. Whether anything was queued.
pub fn queue_counts(local: &StoreLocal) -> bool {
    let now = local.clock();
    let names = weeks(now, WEEKS_SENT);
    let mut queued = false;
    let repos = local
        .with(|s, t| s.team_repositories(t))
        .unwrap_or_default();
    for r in repos.iter().filter(|r| r.home == Home::Team) {
        let Ok(f) = facts(local, &names, Some(&r.id)) else {
            continue;
        };
        for w in &names {
            let counts = week(&f, w);
            let minutes = minute_counts(&f, w);
            let key = serde_json::json!({ "counts": counts, "minutes": minutes }).to_string();
            let made = local.with(|s, t| {
                let body = |machine: &str| {
                    serde_json::to_value(WeekCountsPut {
                        machine: api::MachineId::new(machine),
                        sent_at: t.into(),
                        counts: counts.clone(),
                        minutes: minutes.clone(),
                    })
                    .unwrap_or_default()
                };
                s.queue_week_counts(&r.id, w, &key, body, t)
            });
            queued |= made.unwrap_or(false);
        }
    }
    let sharing = local
        .with(|s, t| s.settings(t))
        .is_ok_and(|m| m.share_counts.known() == Some(ShareCounts::On));
    if sharing && let Ok(f) = facts(local, &names, None) {
        for w in &names {
            let key = serde_json::json!({
                "counts": week(&f, w),
                "minutes": minute_counts(&f, w),
                "restated": restated(&f, w),
            })
            .to_string();
            queued |= local
                .with(|s, t| s.pilot_queue_counts(w, &key, t))
                .unwrap_or(false);
        }
    }
    queued
}

/// The facts the weeks need: stops since the oldest week's Monday (a day early, for clocks), of
/// one repository or all.
pub fn facts(
    local: &StoreLocal,
    weeks: &[String],
    repository: Option<&str>,
) -> Result<LedgerFacts, Refusal> {
    let oldest = weeks.last().cloned().unwrap_or_default();
    local
        .with(|s, now| {
            let since = now - Millis::days(7 * weeks.len() as i64 + 1);
            s.ledger_facts(since, &oldest, repository, now)
        })
        .map_err(|e| Refusal::with_message(Code::LocalStore, e.to_string()))
}

/// `GET /v0/local/ledger?weeks=`: the weeks, newest first, and the watched sessions' loops.
pub fn local_ledger(local: &StoreLocal, n: usize) -> Result<api::local::LocalLedger, Refusal> {
    let n = n.clamp(1, WEEKS_MAX);
    let now = local.clock();
    let names = weeks(now, n);
    let facts = facts(local, &names, None)?;
    let loops = local
        .with(|s, t| s.watched_sessions(t))
        .map_err(|e| Refusal::with_message(Code::LocalStore, e.to_string()))?
        .iter()
        .filter(|w| {
            (w.state == rules::ledger::LoopState::Warned && w.signal(now).is_some())
                || w.state == rules::ledger::LoopState::Pausing
        })
        .map(|w| crate::loops::view(w, now))
        .collect();
    Ok(api::local::LocalLedger {
        server_time: now.into(),
        weeks: names.iter().map(|w| week(&facts, w)).collect(),
        loops,
        ungraded: local
            .with(|s, t| s.ungraded_takeovers(t))
            .map_err(|e| Refusal::with_message(Code::LocalStore, e.to_string()))?
            .into_iter()
            .map(api::TakeoverId::new)
            .collect(),
    })
}

/// `weeks=N` from a path's query, if it has one.
pub fn weeks_param(path: &str) -> usize {
    path.split_once('?')
        .map(|(_, q)| q)
        .into_iter()
        .flat_map(|q| q.split('&'))
        .find_map(|kv| kv.strip_prefix("weeks="))
        .and_then(|n| n.parse().ok())
        .unwrap_or(WEEKS_DEFAULT)
}

#[cfg(test)]
mod tests {
    use super::*;
    use api::views::StopCounts;
    use rules::session::{HookEvent, PauseReason};
    use rules::takeover::TakeoverReason;

    const T: Millis = Millis(1_800_000_000_000);

    fn event(agent: Agent, external: &str, kind: HookEvent, seq: i64, at: Millis) -> store::Event {
        store::Event {
            root_key: "path:/work/shop".into(),
            repository_name: "shop".into(),
            agent: api::Word(agent),
            external_id: external.into(),
            parent_id: None,
            event: api::Word(kind),
            reason: (kind == HookEvent::TurnFailed).then_some(api::Word(PauseReason::RateLimit)),
            attended: Some(true),
            at: at.0,
            seq,
            paths: vec![],
            tool_digests: vec![],
            title: Some("Fix totals".into()),
            repeat_key: None,
            ran_shell: false,
            carries_context: true,
            takes_waiting: true,
            transcript_path: None,
            prompt: None,
            folder: Some("/work/shop".into()),
            limit_resets_at: None,
            tool: None,
        }
    }

    #[test]
    fn the_ledger_counts_a_continued_stop_and_its_minutes() {
        let mut db = store::Store::open_in_memory().unwrap();
        let old = db
            .apply_event(
                &event(Agent::Codex, "codex-1", HookEvent::TurnFailed, 1, T),
                T,
            )
            .unwrap();
        let old_id = old.session.unwrap().id;
        let item = old.item.unwrap();
        let back = T + Millis::minutes(12) + Millis(30_000);
        let new_id = db
            .apply_event(
                &event(Agent::ClaudeCode, "claude-1", HookEvent::Start, 2, back),
                back,
            )
            .unwrap()
            .session
            .unwrap()
            .id;
        let offer = db
            .offer_takeover(&item, &old_id, TakeoverReason::Limit, back)
            .unwrap();
        db.accept_takeover(&offer.id, &new_id, None, back).unwrap();
        let local = StoreLocal::new(db, || Millis(1_800_000_000_000 + 3_600_000));
        let ledger = local_ledger(&local, 2).unwrap();
        assert_eq!(ledger.weeks.len(), 2);
        let this = &ledger.weeks[0];
        assert_eq!(this.week, week_of(T));
        assert_eq!(this.stops_by_kind.limit, 1);
        assert_eq!(this.continues_by_tool.claude_code, 1);
        assert_eq!(this.median_minutes_to_work, Some(12));
        assert_eq!(ledger.weeks[1].stops_by_kind, StopCounts::default());
        assert_eq!(ledger.weeks[1].median_minutes_to_work, None);
    }

    /// A stop that OpenCode went on with counts for OpenCode, as the other tools' do.
    #[test]
    fn a_continue_with_opencode_is_counted() {
        let stop = |agent| store::StopFact {
            kind: StopKind::Limit,
            state: StopState::Continued,
            stopped_at: T,
            back_at: Some(T + Millis::minutes(3)),
            continued_with: Some(agent),
        };
        let facts = LedgerFacts {
            stops: vec![
                stop(Agent::OpenCode),
                stop(Agent::OpenCode),
                stop(Agent::Codex),
            ],
            tallies: Vec::new(),
            links: Vec::new(),
        };
        let counts = serde_json::to_value(week(&facts, &week_of(T)).continues_by_tool).unwrap();
        assert_eq!(counts["opencode"], 2, "{counts}");
        assert_eq!(counts["codex"], 1, "{counts}");
    }

    #[test]
    fn a_link_counts_in_the_week_the_person_made_it() {
        let before = T - Millis::minutes(8 * 24 * 60);
        let facts = LedgerFacts {
            links: vec![before, T, T + Millis::minutes(1)],
            ..LedgerFacts::default()
        };
        assert_eq!(week(&facts, &week_of(T)).links, 2);
        assert_eq!(week(&facts, &week_of(before)).links, 1);
    }

    #[test]
    fn the_median_is_one_of_the_minutes() {
        let c = |minutes, count| MinuteCount { minutes, count };
        assert_eq!(median(&[]), None);
        assert_eq!(median(&[c(4, 1)]), Some(4));
        assert_eq!(median(&[c(1, 1), c(9, 1)]), Some(1));
        assert_eq!(median(&[c(1, 1), c(5, 2), c(30, 1)]), Some(5));
    }

    #[test]
    fn weeks_come_from_the_query() {
        assert_eq!(weeks_param("/v0/local/ledger"), WEEKS_DEFAULT);
        assert_eq!(weeks_param("/v0/local/ledger?weeks=8"), 8);
        assert_eq!(weeks(T, 3).len(), 3);
        assert_eq!(weeks(T, 3)[0], week_of(T));
    }

    #[test]
    fn the_app_reads_the_ledger_and_only_a_person_dismisses() {
        use crate::local::{ApiCall, Surface};
        use crate::local_routes::{LocalRoutes, MachineFacts};
        let db = store::Store::open_in_memory().unwrap();
        let local = std::sync::Arc::new(StoreLocal::new(db, || T));
        let routes = LocalRoutes {
            setup: Err("not needed".into()),
            facts: local as std::sync::Arc<dyn MachineFacts>,
            now: || T,
        };
        let call = |method, path| {
            routes
                .answer(&ApiCall {
                    method,
                    path,
                    body: None,
                    surface: Surface::App,
                })
                .unwrap()
        };
        let read = call(api::Method::Get, "/v0/local/ledger?weeks=2");
        assert_eq!(read.status, 200, "{}", read.body);
        let ledger: api::local::LocalLedger = serde_json::from_value(read.body).unwrap();
        assert_eq!(ledger.weeks.len(), 2);
        let dismiss = call(api::Method::Post, "/v0/local/sessions/s_nope/loop/dismiss");
        assert_eq!(dismiss.status, 404, "{}", dismiss.body);
    }
}
