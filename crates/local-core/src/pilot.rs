//! Sends the pilot's rows (`store::pilot`) to the product's server, with no sign-in:
//! `POST /v0/site/pilot-counts` with a week's numbers, and `POST /v0/site/pilot-counts/forget`
//! after `rondun pilot leave`. A row stays until the server answers it; the store only makes
//! and returns counts while sharing is on.

use crate::net::{NetConfig, Reply, Server, http_client};
use crate::stored::StoreLocal;
use store::pilot::PilotSend;

/// The product's server for the pilot: this variable, else the team server named in
/// release.conf.
pub const SERVER_VARIABLE: &str = "RONDUN_PILOT_SERVER";
pub const COUNTS_PATH: &str = "/v0/site/pilot-counts";
pub const FORGET_PATH: &str = "/v0/site/pilot-counts/forget";

/// The product's server, without a token. `None`: this build names none.
pub fn server(net: &NetConfig) -> Option<Server> {
    let url = std::env::var(SERVER_VARIABLE)
        .ok()
        .filter(|v| !v.is_empty())
        .or_else(release::team_server)?;
    let url = crate::config::check_url(&url).ok()?;
    Some(Server::new(http_client(net).ok()?, &url, None))
}

/// The request a row makes: its path and its JSON. The send's time is the row's: a retry
/// carries the same.
pub fn request(send: &PilotSend) -> (&'static str, serde_json::Value) {
    if send.forget {
        return (FORGET_PATH, serde_json::json!({ "pilot": send.pilot }));
    }
    let mut body = serde_json::from_str::<serde_json::Value>(&send.counts)
        .ok()
        .filter(|v| v.is_object())
        .unwrap_or_else(|| serde_json::json!({}));
    body["pilot"] = send.pilot.clone().into();
    body["sent_at"] = send.made_at.0.into();
    (COUNTS_PATH, body)
}

/// What the server did with one request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Answer {
    Taken,
    /// Refused for good: the same request gets the same answer.
    Refused,
    /// No answer: the row is sent again next time.
    Later,
}

/// Posts one request to the product's server.
pub trait Post {
    fn post(
        &self,
        path: &'static str,
        body: &serde_json::Value,
    ) -> impl Future<Output = Answer> + Send;
}

impl Post for Server {
    async fn post(&self, path: &'static str, body: &serde_json::Value) -> Answer {
        match self.raw(api::Method::Post, path, Some(body)).await {
            Reply::Done { .. } => Answer::Taken,
            Reply::Refused { .. } | Reply::NotMember(_) => Answer::Refused,
            Reply::SignedOut | Reply::UpdateRequired(_) | Reply::NoAnswer(_) => Answer::Later,
        }
    }
}

/// Takes the number of links out of a week's counts. Whether it was there: it is left out when
/// there are none.
fn leave_links_out(body: &mut serde_json::Value) -> bool {
    let counts = body.get_mut("counts").and_then(|c| c.as_object_mut());
    counts.is_some_and(|c| c.remove("links").is_some())
}

/// Sends what waits, oldest first; stops at the first request with no answer. A server from
/// before links refuses a week that names their number, so it gets the week without. The pilot has
/// no team, whose board would say what the server knows. How many were answered.
pub async fn send(local: &StoreLocal, post: &impl Post) -> usize {
    let Ok(rows) = local.with(|s, t| s.pilot_unsent(t)) else {
        return 0;
    };
    let mut answered = 0;
    for row in rows {
        let (path, mut body) = request(&row);
        let mut answer = post.post(path, &body).await;
        if answer == Answer::Refused && leave_links_out(&mut body) {
            answer = post.post(path, &body).await;
        }
        if answer == Answer::Later {
            break;
        }
        let _ = local.with(|s, t| s.pilot_sent(&row, t));
        answered += 1;
    }
    answered
}

#[cfg(test)]
mod tests {
    use super::*;
    use rules::Millis;
    use rules::settings::{ContinueWith, ShareCounts, TeamFeatures};
    use std::sync::Mutex;

    const T: Millis = Millis(1_800_000_000_000);
    const PILOT: &str = "9f1e0000-0000-4000-8000-000000000001";

    #[derive(Default)]
    struct Recorded(Mutex<Vec<(&'static str, serde_json::Value)>>, bool);

    impl Post for Recorded {
        async fn post(&self, path: &'static str, body: &serde_json::Value) -> Answer {
            self.0.lock().unwrap().push((path, body.clone()));
            if self.1 { Answer::Later } else { Answer::Taken }
        }
    }

    /// A server from before links, and the weeks it took.
    #[derive(Default)]
    struct Older(Mutex<Vec<serde_json::Value>>);

    impl Post for Older {
        async fn post(&self, _: &'static str, body: &serde_json::Value) -> Answer {
            if body["counts"].get("links").is_some() {
                return Answer::Refused;
            }
            self.0.lock().unwrap().push(body["counts"].clone());
            Answer::Taken
        }
    }

    fn stopped_session(db: &mut store::Store) {
        use rules::session::{Agent, HookEvent, PauseReason};
        let e = store::Event {
            root_key: "path:/work/shop".into(),
            repository_name: "shop".into(),
            agent: api::Word(Agent::Codex),
            external_id: "codex-1".into(),
            parent_id: None,
            event: api::Word(HookEvent::TurnFailed),
            reason: Some(api::Word(PauseReason::RateLimit)),
            attended: Some(true),
            at: T.0,
            seq: 1,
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
        };
        db.apply_event(&e, T).unwrap();
    }

    fn share(local: &StoreLocal, on: ShareCounts) {
        local.with(|s, t| {
            let v = s.settings(t).unwrap().version;
            s.change_settings(
                &api::local::MachineSettingsChange {
                    seen_version: v,
                    continue_with: ContinueWith::Ask.into(),
                    team_features: TeamFeatures::Off.into(),
                    share_counts: on.into(),
                    new_repositories: None,
                    link_questions: None,
                },
                t,
            )
            .unwrap()
            .unwrap();
        });
    }

    fn run(f: impl Future<Output = usize>) -> usize {
        tokio::runtime::Builder::new_current_thread()
            .build()
            .unwrap()
            .block_on(f)
    }

    #[test]
    fn with_sharing_off_nothing_is_sent() {
        let mut db = store::Store::open_in_memory().unwrap();
        stopped_session(&mut db);
        let local = StoreLocal::new(db, || T + Millis::minutes(1));
        let post = Recorded::default();
        // Off by default, and turning it on outside the pilot keeps it off.
        assert!(!crate::ledger::queue_counts(&local));
        share(&local, ShareCounts::On);
        assert!(!crate::ledger::queue_counts(&local));
        assert_eq!(run(send(&local, &post)), 0);
        // In the pilot, then off before the send: nothing goes.
        local.with(|s, t| s.pilot_join(PILOT, t)).unwrap();
        assert!(crate::ledger::queue_counts(&local));
        share(&local, ShareCounts::Off);
        assert!(!crate::ledger::queue_counts(&local));
        assert_eq!(run(send(&local, &post)), 0);
        assert!(post.0.lock().unwrap().is_empty());
    }

    #[test]
    fn an_older_server_gets_the_pilots_week_without_its_links() {
        let mut db = store::Store::open_in_memory().unwrap();
        db.pilot_join(PILOT, T).unwrap();
        let week = |links| {
            let week = api::views::LedgerWeek {
                week: "2027-W02".into(),
                warnings: 3,
                links,
                ..Default::default()
            };
            serde_json::json!({ "counts": week }).to_string()
        };
        db.pilot_queue_counts("2027-W02", &week(1), T).unwrap();
        let local = StoreLocal::new(db, || T + Millis::minutes(1));
        let post = Older::default();
        assert_eq!(run(send(&local, &post)), 1);
        let took = post.0.lock().unwrap().clone();
        assert_eq!(took.len(), 1, "the numbers arrived");
        assert_eq!(took[0]["warnings"], 3);
        assert_eq!(run(send(&local, &post)), 0, "sent once");
        // A server that knows them gets them, in one request.
        local
            .with(|s, t| s.pilot_queue_counts("2027-W02", &week(2), t))
            .unwrap();
        let newer = Recorded::default();
        assert_eq!(run(send(&local, &newer)), 1);
        let sent = newer.0.lock().unwrap().clone();
        assert_eq!((sent.len(), &sent[0].1["counts"]["links"]), (1, &2.into()));
    }

    #[test]
    fn a_pilot_sends_numbers_once_and_leaving_asks_to_forget_until_answered() {
        let mut db = store::Store::open_in_memory().unwrap();
        stopped_session(&mut db);
        db.pilot_join(PILOT, T).unwrap();
        let local = StoreLocal::new(db, || T + Millis::minutes(1));
        assert!(crate::ledger::queue_counts(&local));
        // Nothing changed: nothing new.
        assert!(!crate::ledger::queue_counts(&local));
        let post = Recorded::default();
        assert_eq!(run(send(&local, &post)), 2);
        let sent = post.0.lock().unwrap().clone();
        let (path, body) = &sent[0];
        assert_eq!(*path, COUNTS_PATH);
        // Reviewed by hand: the pilot id, the send's time, and numbers.
        let keys: Vec<&str> = body
            .as_object()
            .unwrap()
            .keys()
            .map(|k| k.as_str())
            .collect();
        assert_eq!(keys, ["counts", "minutes", "pilot", "restated", "sent_at"]);
        assert_eq!(body["pilot"], PILOT);
        assert_eq!(body["sent_at"], (T + Millis::minutes(1)).0);
        assert_eq!(body["counts"]["stops_by_kind"]["limit"], 1);
        assert_eq!(
            body["restated"],
            serde_json::json!({"right": 0, "partly": 0, "wrong": 0})
        );
        assert!(!body.to_string().contains("Fix totals"));
        assert!(!body.to_string().contains("shop"));
        assert_eq!(run(send(&local, &post)), 0);

        local.with(|s, t| s.pilot_leave(t)).unwrap();
        let later = Recorded(Mutex::default(), true);
        assert_eq!(run(send(&local, &later)), 0);
        assert_eq!(
            later.0.lock().unwrap()[0],
            (FORGET_PATH, serde_json::json!({ "pilot": PILOT }))
        );
        assert_eq!(run(send(&local, &post)), 1);
        assert_eq!(run(send(&local, &post)), 0);
    }
}
