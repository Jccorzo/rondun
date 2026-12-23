//! Updates of rondun, as the Tools tab and the menu show them: the version, whether a newer one
//! is ready, the run's progress, and why it failed.
//!
//! The run itself is `rules::update::Update`, moved by the `update` crate; this is the app's
//! side of it: when to check (at start, every 6 hours, and on the button), which answer counts
//! (each check and each run has a generation; an answer from an older one is dropped), and what
//! comes after `Replaced` (the app opens again on a Mac). One [`UpdateState`], moved only by
//! the methods of [`AppUpdate`].
//!
//! | State | Shows | Button | Next |
//! |---|---|---|---|
//! | `Idle` | the version | none | `Checking` at start |
//! | `Checking` | "Looking for a newer version…" | none | `UpToDate`, `Ready`, `Failed` |
//! | `UpToDate` | "rondun 0.1.2 · Up to date" | Check for updates | `Checking` |
//! | `Ready` | "rondun 0.1.3 is ready" | Update | `Running`, `Checking` |
//! | `Running` | the run's step | none | `Relaunching` (Mac), `UpToDate`, `Failed` |
//! | `Relaunching` | "Opening rondun 0.1.3…" | none | the app quits; `Failed` if it can't open |
//! | `Failed` | why | Try again | `Checking` or `Running` |
//!
//! A copy that may not update ([`Reach::Nothing`]: a development build run from elsewhere than
//! `~/Applications/rondun.app`) stays `Idle`, shows its version and says why.
//!
//! The core is restarted when the installed command is newer than the core that answers
//! ([`AppUpdate::core_is_stale`]): after an update, and at every start, so a crash between the
//! update and the restart is finished by the next start.

use hot_ui::HotValue;
use rules::Millis;
use rules::update::Update;

use crate::menu::{MenuAction, MenuRow, MenuSection};

/// How often the app looks for a newer version, besides at start and on the button.
pub const CHECK_EVERY_MS: i64 = 6 * 60 * 60 * 1000;

/// The version of this copy of the app.
pub const THIS_VERSION: &str = env!("CARGO_PKG_VERSION");

/// What this copy of the app may update.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Reach {
    /// The installed app on a Mac: the command and the app, from the same version.
    CommandAndApp,
    /// The command only (Linux, where the app is the system's package).
    Command,
    /// Nothing: why, in plain words.
    Nothing(String),
}

/// What "Try again" does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Retry {
    Check,
    Update,
}

/// The app's update, as one state.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub enum UpdateState {
    /// Nothing asked yet.
    #[default]
    Idle,
    Checking {
        generation: u64,
    },
    UpToDate,
    /// The signed list offers `version`.
    Ready {
        version: String,
    },
    /// The run, at `step`.
    Running {
        generation: u64,
        version: String,
        step: Update,
    },
    /// `version` is in place; the app quits and opens again. Busy until it does.
    Relaunching {
        version: String,
    },
    Failed {
        why: String,
        retry: Option<Retry>,
    },
}

/// What the app does for an update.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum UpdateOut {
    /// Read the signed list; answer with `Msg::UpdateChecked`.
    Check { generation: u64 },
    /// Run the update; report each step and the end.
    Run { generation: u64 },
    /// Open the new app once this process ends, then quit.
    Relaunch,
}

/// The update, with what it needs to decide its moves.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppUpdate {
    /// What this copy may update; `None` until the app says.
    reach: Option<Reach>,
    /// The version shown: the app's, or on Linux the command's.
    version: String,
    /// When the last check started, for the 6-hour schedule.
    last_check: Option<Millis>,
    next_generation: u64,
    /// The installed command's version, when read.
    command: Option<String>,
    /// The (core, command) versions a restart was asked for, so it is asked once.
    restarted_for: Option<(String, String)>,
    state: UpdateState,
}

impl Default for AppUpdate {
    fn default() -> AppUpdate {
        AppUpdate {
            reach: None,
            version: THIS_VERSION.into(),
            last_check: None,
            next_generation: 1,
            command: None,
            restarted_for: None,
            state: UpdateState::Idle,
        }
    }
}

impl AppUpdate {
    pub fn state(&self) -> &UpdateState {
        &self.state
    }

    pub fn version(&self) -> &str {
        &self.version
    }

    fn may_update(&self) -> bool {
        matches!(self.reach, Some(Reach::CommandAndApp | Reach::Command))
    }

    fn generation(&mut self) -> u64 {
        let g = self.next_generation;
        self.next_generation += 1;
        g
    }

    /// The app says what this copy may update, and its version. The first check starts now.
    pub fn set_reach(&mut self, reach: Reach, version: String, now: Millis) -> Option<UpdateOut> {
        self.reach = Some(reach);
        self.version = version;
        self.check(now)
    }

    /// Starts a check, when one may start: this copy updates, and no check or run is under
    /// way. The button and the schedule both come here.
    pub fn check(&mut self, now: Millis) -> Option<UpdateOut> {
        let idle = matches!(
            self.state,
            UpdateState::Idle
                | UpdateState::UpToDate
                | UpdateState::Ready { .. }
                | UpdateState::Failed { .. }
        );
        if !(self.may_update() && idle) {
            return None;
        }
        let generation = self.generation();
        self.last_check = Some(now);
        self.state = UpdateState::Checking { generation };
        Some(UpdateOut::Check { generation })
    }

    /// The clock: a check every [`CHECK_EVERY_MS`], counted from the last one.
    pub fn tick(&mut self, now: Millis) -> Option<UpdateOut> {
        let due = self
            .last_check
            .is_none_or(|at| !(at + Millis(CHECK_EVERY_MS)).is_after(now));
        if due { self.check(now) } else { None }
    }

    /// A check's answer: the version offered, none, or why it couldn't read the list.
    pub fn checked(&mut self, generation: u64, answer: Result<Option<String>, String>) {
        if self.state != (UpdateState::Checking { generation }) {
            return;
        }
        self.state = match answer {
            Ok(None) => UpdateState::UpToDate,
            Ok(Some(version)) => UpdateState::Ready { version },
            Err(why) => UpdateState::Failed {
                why,
                retry: Some(Retry::Check),
            },
        };
    }

    /// Update pressed: from `Ready`, or "Try again" after a failed run.
    pub fn update(&mut self) -> Option<UpdateOut> {
        let version = match &self.state {
            UpdateState::Ready { version } => version.clone(),
            UpdateState::Failed {
                retry: Some(Retry::Update),
                ..
            } => String::new(),
            _ => return None,
        };
        if !self.may_update() {
            return None;
        }
        let generation = self.generation();
        self.state = UpdateState::Running {
            generation,
            version,
            step: Update::Idle,
        };
        Some(UpdateOut::Run { generation })
    }

    /// "Try again": what failed, again.
    pub fn retry(&mut self, now: Millis) -> Option<UpdateOut> {
        match self.state {
            UpdateState::Failed {
                retry: Some(Retry::Update),
                ..
            } => self.update(),
            _ => self.check(now),
        }
    }

    /// A step of the run.
    pub fn step(&mut self, generation: u64, step: Update) {
        if let UpdateState::Running {
            generation: g,
            version,
            step: s,
        } = &mut self.state
            && *g == generation
        {
            if let Update::Downloading { version: v } = &step {
                *version = v.clone();
            }
            *s = step;
        }
    }

    /// The run's end. `Replaced` on a Mac opens the new app; on Linux the command is the new
    /// version and the app goes on.
    pub fn ended(&mut self, generation: u64, end: Update) -> Option<UpdateOut> {
        match &self.state {
            UpdateState::Running { generation: g, .. } if *g == generation => {}
            _ => return None,
        }
        let says = end.says(&self.version);
        let (state, out) = match end {
            Update::Replaced { version } => {
                self.command = Some(version.clone());
                if self.reach == Some(Reach::CommandAndApp) {
                    (
                        UpdateState::Relaunching { version },
                        Some(UpdateOut::Relaunch),
                    )
                } else {
                    self.version = version;
                    (UpdateState::UpToDate, None)
                }
            }
            Update::Idle => (UpdateState::UpToDate, None),
            Update::Busy | Update::Failed(_) => (
                UpdateState::Failed {
                    why: says,
                    retry: Some(Retry::Update),
                },
                None,
            ),
            // A run reports only an ended state last; anything else is a bug, shown as such.
            other => (
                UpdateState::Failed {
                    why: format!("The update stopped at: {}", other.says(&self.version)),
                    retry: Some(Retry::Update),
                },
                None,
            ),
        };
        self.state = state;
        out
    }

    /// The new app couldn't be opened: it is in place, and opens at the next start.
    pub fn relaunch_failed(&mut self, why: String) {
        if let UpdateState::Relaunching { version } = &self.state {
            self.state = UpdateState::Failed {
                why: format!(
                    "rondun {version} is in place, but it didn't open ({why}). Quit rondun and open it again."
                ),
                retry: None,
            };
        }
    }

    /// The installed command's version, as read from it (`None`: not installed or didn't run).
    pub fn set_command(&mut self, version: Option<String>) {
        self.command = version;
    }

    /// Whether the core that answers (`core_version`) is older than the installed command, and
    /// a restart wasn't asked for this pair yet. Asking marks it, so it is asked once.
    pub fn core_is_stale(&mut self, core_version: &str) -> bool {
        let Some(command) = self.command.clone() else {
            return false;
        };
        let (Some(core), Some(cmd)) = (
            api::Version::parse(core_version),
            api::Version::parse(&command),
        ) else {
            return false;
        };
        let pair = (core_version.to_owned(), command);
        if cmd > core && self.restarted_for.as_ref() != Some(&pair) {
            self.restarted_for = Some(pair);
            true
        } else {
            false
        }
    }

    /// What the Tools tab shows.
    pub fn props(&self) -> UpdateProps {
        let v = &self.version;
        let mut p = UpdateProps {
            line: format!("rondun {v}"),
            ..UpdateProps::default()
        };
        if let Some(Reach::Nothing(why)) = &self.reach {
            p.note = Some(why.clone());
            return p;
        }
        match &self.state {
            UpdateState::Idle | UpdateState::Checking { .. } => {
                p.line = format!("rondun {v} · Looking for a newer version…");
            }
            UpdateState::UpToDate => {
                p.line = format!("rondun {v} · Up to date");
                p.button = Some("Check for updates".into());
            }
            UpdateState::Ready { version } => {
                p.line = format!("rondun {version} is ready");
                p.button = Some("Update".into());
                p.update_now = true;
            }
            UpdateState::Running { version, step, .. } => {
                p.line = match step {
                    Update::Idle if version.is_empty() => "Updating rondun…".into(),
                    Update::Idle => format!("Updating to rondun {version}…"),
                    other => other.says(v),
                };
            }
            UpdateState::Relaunching { version } => {
                p.line = format!("rondun {version} is in place. Opening it…");
            }
            UpdateState::Failed { why, retry } => {
                p.failed = Some(why.clone());
                p.short = Some(match retry {
                    Some(Retry::Check) => "Couldn't look for updates".into(),
                    _ => "The update failed".into(),
                });
                if retry.is_some() {
                    p.button = Some("Try again".into());
                    p.update_now = *retry == Some(Retry::Update);
                }
            }
        }
        p
    }
}

/// The update line of Tools ("On this computer") and of the menu.
#[derive(Clone, Debug, PartialEq, Default, HotValue)]
pub struct UpdateProps {
    /// "rondun 0.1.2 · Up to date", "rondun 0.1.3 is ready", or the run's step.
    pub line: String,
    /// "Check for updates", "Update" or "Try again"; none while busy.
    pub button: Option<String>,
    /// What the button does: update (`true`) or look for a newer version.
    pub update_now: bool,
    /// Why the last check or update failed.
    pub failed: Option<String>,
    /// The failure in a few words, for the menu.
    pub short: Option<String>,
    /// Why this copy doesn't update itself.
    pub note: Option<String>,
}

impl UpdateProps {
    /// The menu's rows: the line, and the button as a row of its own.
    pub fn menu_rows(&self) -> Vec<MenuRow> {
        let text = match &self.short {
            Some(s) => format!("{} · {s}", self.line),
            None => self.line.clone(),
        };
        let mut rows = vec![MenuRow {
            text,
            detail: String::new(),
            tone: None,
            agent: None,
            plan_badge: None,
            context: None,
            provenance: None,
            continue_action: None,
            section: MenuSection::Footer,
            action: MenuAction::OpenSettings,
            separated: true,
        }];
        if let Some(label) = &self.button {
            rows.push(MenuRow {
                text: label.clone(),
                detail: String::new(),
                tone: None,
                agent: None,
                plan_badge: None,
                context: None,
                provenance: None,
                continue_action: None,
                section: MenuSection::Footer,
                action: if self.update_now {
                    MenuAction::Update
                } else {
                    MenuAction::CheckForUpdates
                },
                separated: false,
            });
        }
        rows
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const T0: Millis = Millis(1_797_163_200_000);

    fn mac() -> (AppUpdate, u64) {
        let mut u = AppUpdate::default();
        let out = u.set_reach(Reach::CommandAndApp, "0.1.2".into(), T0);
        let Some(UpdateOut::Check { generation }) = out else {
            panic!("the first check starts at once: {out:?}");
        };
        (u, generation)
    }

    #[test]
    fn up_to_date_then_ready_then_updated_then_relaunching() {
        let (mut u, g) = mac();
        assert_eq!(
            u.props().line,
            "rondun 0.1.2 · Looking for a newer version…"
        );
        assert_eq!(u.props().button, None, "busy while it looks");
        u.checked(g, Ok(None));
        assert_eq!(u.props().line, "rondun 0.1.2 · Up to date");
        assert_eq!(u.props().button.as_deref(), Some("Check for updates"));
        let Some(UpdateOut::Check { generation: g }) = u.check(T0) else {
            panic!("the button checks");
        };
        u.checked(g, Ok(Some("0.1.3".into())));
        let p = u.props();
        assert_eq!(
            (p.line.as_str(), p.button.as_deref(), p.update_now),
            ("rondun 0.1.3 is ready", Some("Update"), true)
        );
        let Some(UpdateOut::Run { generation: r }) = u.update() else {
            panic!("Update runs");
        };
        assert_eq!(u.props().line, "Updating to rondun 0.1.3…");
        assert_eq!(u.update(), None, "one run at a time");
        assert_eq!(u.check(T0), None, "no check while it runs");
        u.step(
            r,
            Update::Downloading {
                version: "0.1.3".into(),
            },
        );
        assert_eq!(u.props().line, "Downloading rondun 0.1.3…");
        assert_eq!(u.props().button, None);
        let out = u.ended(
            r,
            Update::Replaced {
                version: "0.1.3".into(),
            },
        );
        assert_eq!(out, Some(UpdateOut::Relaunch));
        assert_eq!(
            u.state(),
            &UpdateState::Relaunching {
                version: "0.1.3".into()
            }
        );
        assert_eq!(u.props().button, None, "busy until the app quits");
        assert_eq!(u.check(T0), None);
    }

    #[test]
    fn an_answer_from_an_older_check_or_run_is_dropped() {
        let (mut u, first) = mac();
        u.checked(first, Err("offline".into()));
        let Some(UpdateOut::Check { generation: second }) = u.retry(T0) else {
            panic!("Try again checks");
        };
        // The first check's answer, late: dropped.
        u.checked(first, Ok(Some("0.1.3".into())));
        assert_eq!(u.state(), &UpdateState::Checking { generation: second });
        u.checked(second, Ok(Some("0.1.3".into())));
        let Some(UpdateOut::Run { generation: run }) = u.update() else {
            panic!()
        };
        u.step(
            run + 1,
            Update::Verified {
                version: "9.9.9".into(),
            },
        );
        assert_eq!(
            u.ended(
                run + 1,
                Update::Replaced {
                    version: "9.9.9".into()
                }
            ),
            None
        );
        assert!(matches!(
            u.state(),
            UpdateState::Running {
                step: Update::Idle,
                ..
            }
        ));
    }

    #[test]
    fn a_failure_says_why_and_try_again_repeats_what_failed() {
        let (mut u, g) = mac();
        u.checked(g, Err("Couldn't read the list of versions: offline".into()));
        let p = u.props();
        assert_eq!(
            p.failed.as_deref(),
            Some("Couldn't read the list of versions: offline")
        );
        assert_eq!(
            (p.button.as_deref(), p.update_now),
            (Some("Try again"), false)
        );
        let Some(UpdateOut::Check { generation }) = u.retry(T0) else {
            panic!()
        };
        u.checked(generation, Ok(Some("0.1.3".into())));
        let Some(UpdateOut::Run { generation: run }) = u.update() else {
            panic!()
        };
        let end = Update::Failed(rules::update::UpdateFailure::Signature);
        assert_eq!(u.ended(run, end), None);
        let p = u.props();
        assert_eq!(
            p.failed.as_deref(),
            Some("The download isn't signed with our key. It was deleted; nothing changed.")
        );
        assert_eq!(
            (p.button.as_deref(), p.update_now),
            (Some("Try again"), true)
        );
        assert!(matches!(u.retry(T0), Some(UpdateOut::Run { .. })));
        // Another update running (`rondun update` in a terminal) is a failure to try again.
        let UpdateState::Running { generation, .. } = u.state().clone() else {
            panic!()
        };
        u.ended(generation, Update::Busy);
        assert_eq!(
            u.props().failed.as_deref(),
            Some("Another update is running. Try again when it ends.")
        );
    }

    #[test]
    fn it_checks_at_start_and_every_six_hours() {
        let (mut u, g) = mac();
        u.checked(g, Ok(None));
        assert_eq!(u.tick(T0 + Millis(CHECK_EVERY_MS - 1)), None);
        let out = u.tick(T0 + Millis(CHECK_EVERY_MS));
        assert!(matches!(out, Some(UpdateOut::Check { .. })), "{out:?}");
        // The button resets the clock: the next scheduled check is 6 hours after it.
        let UpdateState::Checking { generation } = u.state().clone() else {
            panic!()
        };
        u.checked(generation, Ok(None));
        let pressed = T0 + Millis(CHECK_EVERY_MS + 1000);
        assert!(u.check(pressed).is_some());
        assert_eq!(u.tick(pressed + Millis(CHECK_EVERY_MS - 1)), None);
    }

    #[test]
    fn a_development_build_shows_its_version_and_updates_nothing() {
        let mut u = AppUpdate::default();
        let why = "This copy runs from /Users/ana/src/rondun/target/debug, not ~/Applications/rondun.app, so it doesn't update itself.";
        assert_eq!(
            u.set_reach(Reach::Nothing(why.into()), "0.1.2".into(), T0),
            None
        );
        assert_eq!(u.tick(T0 + Millis(CHECK_EVERY_MS)), None);
        assert_eq!(u.check(T0), None);
        assert_eq!(u.update(), None);
        let p = u.props();
        assert_eq!(p.line, "rondun 0.1.2");
        assert_eq!(p.button, None);
        assert_eq!(p.note.as_deref(), Some(why));
    }

    #[test]
    fn on_linux_the_command_is_updated_and_the_app_goes_on() {
        let mut u = AppUpdate::default();
        let Some(UpdateOut::Check { generation }) = u.set_reach(Reach::Command, "0.1.2".into(), T0)
        else {
            panic!()
        };
        u.checked(generation, Ok(Some("0.1.3".into())));
        let Some(UpdateOut::Run { generation: run }) = u.update() else {
            panic!()
        };
        assert_eq!(
            u.ended(
                run,
                Update::Replaced {
                    version: "0.1.3".into()
                }
            ),
            None
        );
        assert_eq!(u.props().line, "rondun 0.1.3 · Up to date");
        assert!(u.core_is_stale("0.1.2"), "the core runs the old command");
    }

    #[test]
    fn a_core_older_than_the_command_is_restarted_once() {
        let mut u = AppUpdate::default();
        assert!(
            !u.core_is_stale("0.1.2"),
            "the command's version isn't known yet"
        );
        u.set_command(Some("0.1.3".into()));
        assert!(u.core_is_stale("0.1.2"));
        assert!(!u.core_is_stale("0.1.2"), "asked once for this pair");
        assert!(!u.core_is_stale("0.1.3"));
        assert!(!u.core_is_stale("0.1.4"), "a newer core is left alone");
        assert!(!u.core_is_stale("not a version"));
    }

    #[test]
    fn a_relaunch_that_fails_says_what_to_do() {
        let (mut u, g) = mac();
        u.checked(g, Ok(Some("0.1.3".into())));
        let Some(UpdateOut::Run { generation }) = u.update() else {
            panic!()
        };
        u.ended(
            generation,
            Update::Replaced {
                version: "0.1.3".into(),
            },
        );
        u.relaunch_failed("no such file".into());
        let p = u.props();
        assert_eq!(
            p.failed.as_deref(),
            Some(
                "rondun 0.1.3 is in place, but it didn't open (no such file). Quit rondun and open it again."
            )
        );
        assert_eq!(p.button, None);
    }

    #[test]
    fn the_menu_has_the_line_and_the_button() {
        let (mut u, g) = mac();
        u.checked(g, Ok(Some("0.1.3".into())));
        let rows = u.props().menu_rows();
        let texts: Vec<_> = rows.iter().map(|r| r.text.as_str()).collect();
        assert_eq!(texts, ["rondun 0.1.3 is ready", "Update"]);
        assert_eq!(rows[1].action, MenuAction::Update);
        let (mut u, g) = mac();
        u.checked(g, Err("offline".into()));
        let rows = u.props().menu_rows();
        assert_eq!(rows[0].text, "rondun 0.1.2 · Couldn't look for updates");
        assert_eq!(rows[1].action, MenuAction::CheckForUpdates);
    }

    /// The app's wiring: at every start the core is compared with the command, so a crash
    /// between an update and the restart is finished by the next start.
    #[test]
    fn the_app_restarts_a_core_older_than_the_command_at_start_and_after_an_update() {
        use crate::{AppModel, Msg, Out};
        let connected = |m: &mut AppModel, core: &str| {
            m.update(Msg::Connected {
                core_version: core.into(),
                compatible: true,
                now: T0,
            })
        };
        // At start: the command was updated before a crash; the old core still runs.
        let mut m = AppModel::new(crate::clock::Offset(0));
        m.update(Msg::CommandVersion(Some("0.1.3".into())));
        assert!(connected(&mut m, "0.1.2").contains(&Out::RestartCore));
        // The new core answers: nothing more.
        m.update(Msg::Disconnected { now: T0 });
        assert!(!connected(&mut m, "0.1.3").contains(&Out::RestartCore));

        // After an update on Linux, while connected to the old core.
        let mut m = AppModel::new(crate::clock::Offset(0));
        m.update(Msg::CommandVersion(Some("0.1.2".into())));
        assert!(!connected(&mut m, "0.1.2").contains(&Out::RestartCore));
        let out = m.update(Msg::UpdatesReach {
            reach: Reach::Command,
            version: "0.1.2".into(),
            now: T0,
        });
        let Some(Out::CheckForUpdates { generation }) = out.into_iter().next() else {
            panic!("it checks at start")
        };
        m.update(Msg::UpdateChecked {
            generation,
            answer: Ok(Some("0.1.3".into())),
        });
        let Some(Out::RunUpdate { generation }) = m.update(Msg::UpdateNow).into_iter().next()
        else {
            panic!("Update runs")
        };
        let out = m.update(Msg::UpdateEnded {
            generation,
            end: Update::Replaced {
                version: "0.1.3".into(),
            },
        });
        assert_eq!(out, [Out::RestartCore]);
        assert_eq!(m.tools_props(T0).update.line, "rondun 0.1.3 · Up to date");
    }
}
