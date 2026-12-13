//! Start at login, as the window shows it. The system's own entry is the one home of the fact
//! (`platform::login::LoginItem`); this is only what the app last read from it, and a change in
//! flight. A change is never shown as done until the entry is read again and says so.

/// What the app knows of start at login.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub enum StartAtLogin {
    /// Not read yet.
    #[default]
    Unknown,
    /// The entry couldn't be read.
    Unreadable(String),
    /// As read from the entry. `failed`: why the last change didn't happen.
    Known { on: bool, failed: Option<String> },
    /// The app is changing it; the switch is busy until the entry is read again.
    Changing { to: bool },
}

impl StartAtLogin {
    /// The person asks for `to`. Returns the new state and whether the app should write it.
    pub fn ask(self, to: bool) -> (StartAtLogin, bool) {
        match self {
            StartAtLogin::Known { on, .. } if on != to => (StartAtLogin::Changing { to }, true),
            // Already so, still changing, or not known: nothing to write.
            other => (other, false),
        }
    }

    /// The entry was read: at start, or after a change. `write_error` is why a change failed.
    pub fn read(self, on: Result<bool, String>, write_error: Option<String>) -> StartAtLogin {
        match on {
            Err(e) => StartAtLogin::Unreadable(e),
            Ok(on) => {
                let failed = match (self, write_error) {
                    (_, Some(e)) => Some(e),
                    (StartAtLogin::Changing { to }, None) if to != on => {
                        Some("The system didn't keep the change.".to_owned())
                    }
                    _ => None,
                };
                StartAtLogin::Known { on, failed }
            }
        }
    }

    /// The settings line.
    pub fn line(&self) -> String {
        match self {
            StartAtLogin::Unknown => "Start at login: …".into(),
            StartAtLogin::Unreadable(e) => format!("Start at login: can't tell ({e})"),
            StartAtLogin::Known { on: true, .. } => "Start at login: on".into(),
            StartAtLogin::Known { on: false, .. } => "Start at login: off".into(),
            StartAtLogin::Changing { to: true } => "Start at login: turning on…".into(),
            StartAtLogin::Changing { to: false } => "Start at login: turning off…".into(),
        }
    }

    /// The button: its label and what it asks for. None while changing or not known.
    pub fn button(&self) -> Option<(&'static str, bool)> {
        match self {
            StartAtLogin::Known { on: true, .. } => Some(("Turn off", false)),
            StartAtLogin::Known { on: false, .. } => Some(("Turn on", true)),
            _ => None,
        }
    }

    pub fn failure(&self) -> Option<&str> {
        match self {
            StartAtLogin::Known {
                failed: Some(f), ..
            } => Some(f),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_change_shows_only_once_the_entry_says_so() {
        let s = StartAtLogin::Unknown.read(Ok(false), None);
        assert_eq!(s.line(), "Start at login: off");
        let (s, write) = s.ask(true);
        assert!(write);
        assert_eq!(s, StartAtLogin::Changing { to: true });
        assert_eq!(s.button(), None, "busy while changing");
        // Asking again while it changes writes nothing.
        let (s, write) = s.ask(false);
        assert!(!write);
        let done = s.clone().read(Ok(true), None);
        assert_eq!(
            done,
            StartAtLogin::Known {
                on: true,
                failed: None
            }
        );
        // The write said nothing went wrong, but the entry is still off: not "on".
        let kept_off = s.read(Ok(false), None);
        assert_eq!(kept_off.line(), "Start at login: off");
        assert!(kept_off.failure().is_some());
    }

    #[test]
    fn a_failed_change_keeps_what_the_entry_says() {
        let (s, _) = StartAtLogin::Unknown.read(Ok(true), None).ask(false);
        let s = s.read(Ok(true), Some("permission denied".into()));
        assert_eq!(s.line(), "Start at login: on");
        assert_eq!(s.failure(), Some("permission denied"));
        // Asking for what it already is writes nothing; the other way is offered.
        assert!(!s.clone().ask(true).1);
        assert_eq!(s.button(), Some(("Turn off", false)));
    }

    #[test]
    fn nothing_is_written_before_the_entry_was_read() {
        assert_eq!(
            StartAtLogin::Unknown.ask(true),
            (StartAtLogin::Unknown, false)
        );
        let s = StartAtLogin::Unknown.read(Err("no home folder".into()), None);
        assert!(!s.clone().ask(true).1);
        assert!(s.line().contains("can't tell"));
    }
}
