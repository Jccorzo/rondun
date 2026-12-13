//! Every screen as the app reaches it: testkit's fake core answers the model's requests, and
//! the model gives the props. Shared by the screen tests and the `screens` example.
#![allow(dead_code)]

use std::sync::Arc;

use desktop_model::app::{Ask, Section};
use desktop_model::clock::Offset;
use desktop_model::props::{ScreenProps, ShellProps};
use desktop_model::{AppModel, Msg, Out};
use rules::Millis;
use rules::session::{Agent, PauseReason};
use rules::words::SessionWord;
use testkit::core::{ApplyFailure, FakeCore, REPO, STOPPED};

pub const TAKEOVER: &str = "7a4e0000-0000-4000-8000-0000000000d1";

/// A model and the fake core it talks to, without a socket.
pub struct Scene {
    pub core: Arc<FakeCore>,
    pub model: AppModel,
    pub now: Millis,
}

impl Scene {
    pub fn new(core: Arc<FakeCore>) -> Scene {
        let now = Millis(api::examples::NOW.0);
        let mut s = Scene {
            core,
            model: AppModel::new(Offset(0)),
            now,
        };
        s.send(Msg::Connected {
            core_version: "0.1.0".into(),
            compatible: true,
            now,
        });
        s.model.welcome_if_first_open();
        s
    }

    /// Sends a message and answers every request it leads to, as the core would.
    pub fn send(&mut self, msg: Msg) {
        let mut queue = self.model.update(msg);
        while let Some(out) = queue.pop() {
            if let Out::Ask(Ask {
                id,
                method,
                path,
                body,
            }) = out
            {
                let (status, body) = self.core.answer(&api::socket::SocketRequest {
                    id,
                    method,
                    path,
                    body,
                });
                queue.extend(self.model.update(Msg::Answer {
                    id,
                    status,
                    body,
                    now: self.now,
                }));
            }
        }
    }

    /// Tells the model what the core's feed would.
    pub fn feed(&mut self, kind: api::feed::FeedKind, entity: &str) {
        self.send(Msg::Event {
            repository: api::RepositoryId::new(REPO),
            kind: kind.into(),
            entity: entity.into(),
            now: self.now,
        });
    }

    pub fn props(&self) -> (ShellProps, ScreenProps) {
        (self.model.shell_props(), self.model.screen_props(self.now))
    }
}

/// The first open: no tool connected yet.
pub fn welcome() -> Scene {
    Scene::new(FakeCore::first_open(api::examples::NOW))
}

/// The four tools after "Look for tools", before anything is connected.
pub fn tools_found() -> Scene {
    let mut s = welcome();
    let now = s.now;
    s.send(Msg::LookForTools { now });
    s
}

/// The four tools on a busy computer: two connected.
pub fn tools_connected() -> Scene {
    let mut s = now();
    let now = s.now;
    s.send(Msg::Show {
        section: Section::Tools,
        now,
    });
    s
}

/// The review of connecting Claude Code.
pub fn review() -> Scene {
    let mut s = tools_found();
    let now = s.now;
    s.send(Msg::Connect {
        tool: Agent::ClaudeCode,
        now,
    });
    s
}

/// The review after the settings file turned out to be read-only.
pub fn review_denied() -> Scene {
    let mut s = review();
    s.core.fail_next_apply(ApplyFailure::ReadOnly);
    let now = s.now;
    s.send(Msg::Apply { now });
    s
}

/// The review after the file changed since the preview: the new lines are shown.
pub fn review_changed() -> Scene {
    let mut s = review();
    s.core.fail_next_apply(ApplyFailure::Changed);
    let now = s.now;
    s.send(Msg::Apply { now });
    s
}

/// Waiting for the first session after connecting.
pub fn first_steps() -> Scene {
    let mut s = review();
    let now = s.now;
    s.send(Msg::Apply { now });
    s
}

/// Now on a busy computer: one stopped, one quiet, working and waiting sessions, one ended.
pub fn now() -> Scene {
    Scene::new(FakeCore::demo(api::examples::NOW))
}

/// Now ordered by project.
pub fn now_by_project() -> Scene {
    let mut s = now();
    s.send(Msg::SetOrder(desktop_model::now::Order::ByProject));
    s
}

/// Now with the core gone: the banner, and writes off.
pub fn now_offline() -> Scene {
    let mut s = now();
    let now = Millis(s.now.0 + 60_000);
    s.now = now;
    s.send(Msg::Disconnected { now });
    s
}

/// Now with a tool connected and nothing running yet.
pub fn now_empty() -> Scene {
    let mut s = first_steps();
    let now = s.now;
    s.send(Msg::Show {
        section: Section::Now,
        now,
    });
    s
}

/// The stopped piece of work.
pub fn work_stopped() -> Scene {
    let mut s = now();
    s.send(Msg::OpenWork {
        session: api::SessionId::new(STOPPED),
    });
    s
}

/// Continue: Antigravity picked.
pub fn continue_picking() -> Scene {
    let mut s = work_stopped();
    s.send(Msg::OpenContinue);
    s.send(Msg::PickTool(Agent::Antigravity));
    s
}

/// Continue: offered, waiting for Antigravity to start.
pub fn continue_waiting() -> Scene {
    let mut s = continue_picking();
    let now = s.now;
    s.send(Msg::Continue {
        takeover: api::TakeoverId::new(TAKEOVER),
        now,
    });
    s
}

/// Continued: Antigravity started; the old session shows the joint.
pub fn continued() -> Scene {
    let mut s = continue_waiting();
    s.core.accept_takeover(TAKEOVER, Agent::Antigravity);
    s.feed(api::feed::FeedKind::Takeover, TAKEOVER);
    s.feed(api::feed::FeedKind::Session, STOPPED);
    s
}

/// History after the takeover.
pub fn history() -> Scene {
    let mut s = continued();
    let now = s.now;
    s.send(Msg::Show {
        section: Section::History,
        now,
    });
    s
}

/// A session stops while the app watches: Now shows it on top.
pub fn now_after_a_stop() -> Scene {
    let mut s = now();
    let id = s
        .core
        .board()
        .sessions
        .iter()
        .find(|v| v.word.known() == Some(SessionWord::Working))
        .map(|v| v.id.as_str().to_owned())
        .expect("a working session");
    s.core
        .set_word(&id, SessionWord::Stopped, Some(PauseReason::RateLimit));
    s.feed(api::feed::FeedKind::Session, &id);
    s
}

/// Every scene, by the name its pictures get.
pub fn all() -> Vec<(&'static str, Scene)> {
    vec![
        ("welcome", welcome()),
        ("tools-found", tools_found()),
        ("tools-connected", tools_connected()),
        ("review", review()),
        ("review-denied", review_denied()),
        ("review-changed", review_changed()),
        ("first-steps", first_steps()),
        ("now", now()),
        ("now-by-project", now_by_project()),
        ("now-offline", now_offline()),
        ("now-empty", now_empty()),
        ("work-stopped", work_stopped()),
        ("continue-picking", continue_picking()),
        ("continue-waiting", continue_waiting()),
        ("continued", continued()),
        ("history", history()),
    ]
}
