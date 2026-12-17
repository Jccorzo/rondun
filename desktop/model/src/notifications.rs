//! Whether the system lets rondun show notifications. The system keeps the person's choice;
//! the app asks once per run, at start, and keeps the answer only to explain it. macOS shows
//! its prompt the first time a signed app asks and answers from the saved choice after that,
//! so the person is asked once. A stop shows in Now and in the menu bar badge whatever the
//! answer is.

use api::SessionId;
use rules::session::Agent;
use rules::{ClosedList as _, Millis};

use crate::app::Msg;

/// The tag of "No terminal opened". It names no session.
pub const TERMINAL_TAG: &str = "terminal";
/// The tag of "Plan ready for …". It names no session.
pub const START_PLAN_TAG: &str = "start-plan";

const SESSION_TAG: &str = "session:";

/// The tag of a notification about a session.
pub fn session_tag(session: &SessionId) -> String {
    format!("{SESSION_TAG}{}", session.as_str())
}

/// The session a notification's tag names, if it names one.
pub fn session_of_tag(tag: &str) -> Option<SessionId> {
    tag.strip_prefix(SESSION_TAG)
        .filter(|id| !id.is_empty())
        .map(SessionId::new)
}

/// What a click on a notification, or on its button `action`, opens. `None` when the
/// notification is about no session: the window is shown and nothing else changes.
pub fn response(tag: &str, action: Option<&str>, now: Millis) -> Option<Msg> {
    let session = session_of_tag(tag)?;
    Some(match action {
        Some("continue:ask") => Msg::OpenWorkHandover { session },
        Some(id) => match id.strip_prefix("continue:").and_then(Agent::parse) {
            Some(tool) => Msg::QuickContinue {
                session,
                tool: Some(tool),
                now,
            },
            None => Msg::OpenWork { session },
        },
        None => Msg::OpenWork { session },
    })
}

/// What the system said when the app asked.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NotificationAnswer {
    Allowed,
    /// The person said no, now or earlier, or turned them off in System Settings.
    Denied,
    /// This build can't post notifications (not run from a signed app bundle).
    Unavailable,
}

/// The app's view of notification permission.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum NotificationAccess {
    /// Nothing asked yet in this run.
    #[default]
    NotAsked,
    /// Asked; the system hasn't answered (it may be showing its prompt).
    Asking,
    Answered(NotificationAnswer),
}

impl NotificationAccess {
    /// The one move that asks: from `NotAsked` only. True when the app should ask now.
    pub fn ask(&mut self) -> bool {
        if *self == NotificationAccess::NotAsked {
            *self = NotificationAccess::Asking;
            true
        } else {
            false
        }
    }

    /// The system's answer. Taken only while asking: a second answer changes nothing.
    pub fn answer(&mut self, answer: NotificationAnswer) {
        if *self == NotificationAccess::Asking {
            *self = NotificationAccess::Answered(answer);
        }
    }

    /// The line in Settings.
    pub fn line(self) -> &'static str {
        match self {
            NotificationAccess::Answered(NotificationAnswer::Denied) => {
                "Notifications are off for rondun. Stops still show in Now and on the menu bar icon. To get them, turn on notifications for rondun in System Settings, then open rondun again."
            }
            NotificationAccess::Answered(NotificationAnswer::Unavailable) => {
                "This build can't show notifications. Stops still show in Now and on the menu bar icon."
            }
            _ => "Desktop notifications fire once when a session stops at a limit or goes quiet.",
        }
    }

    /// True when the person won't see a notification for a stop.
    pub fn off(self) -> bool {
        matches!(
            self,
            NotificationAccess::Answered(
                NotificationAnswer::Denied | NotificationAnswer::Unavailable
            )
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn asks_once_and_keeps_the_first_answer() {
        let mut a = NotificationAccess::default();
        a.answer(NotificationAnswer::Denied);
        assert_eq!(a, NotificationAccess::NotAsked, "no answer before asking");
        assert!(a.ask());
        assert!(!a.ask());
        a.answer(NotificationAnswer::Denied);
        a.answer(NotificationAnswer::Allowed);
        assert_eq!(a, NotificationAccess::Answered(NotificationAnswer::Denied));
        assert!(!a.ask());
        assert!(a.off());
    }

    #[test]
    fn only_a_notification_about_a_session_opens_one() {
        let now = Millis(1_000);
        let s = SessionId::new("sess-a");
        let tag = session_tag(&s);
        assert_eq!(
            response(&tag, None, now),
            Some(Msg::OpenWork { session: s.clone() })
        );
        assert_eq!(
            response(&tag, Some("continue:ask"), now),
            Some(Msg::OpenWorkHandover { session: s.clone() })
        );
        assert_eq!(
            response(&tag, Some("continue:codex"), now),
            Some(Msg::QuickContinue {
                session: s.clone(),
                tool: Some(Agent::Codex),
                now
            })
        );
        // "No terminal opened" and "Plan ready" are about no session: nothing opens.
        assert_eq!(response(TERMINAL_TAG, None, now), None);
        assert_eq!(response(START_PLAN_TAG, None, now), None);
        assert_eq!(response("", None, now), None);
        assert_eq!(response(SESSION_TAG, None, now), None);
    }
}
