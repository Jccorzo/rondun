//! This computer's sign-in to the team server, as the window shows it. The one home of the fact
//! is the machine token in the system's secret store and the server's address beside the store.
//! The app reads and changes them only by running the command (`rondun account --json`,
//! `rondun sign-in --json`, `rondun sign-out`), so it keeps no copy of the sign-in. This is only
//! what the app last read, and a sign-in or a sign-out in flight. Nothing is shown as done until
//! it is read again.
//!
//! Every ask (a read, a sign-in, a sign-out) has a generation; only the answer to the newest ask
//! is taken, so an answer to a cancelled sign-in or an older read is dropped.
//!
//! The app also reads in the background ([`Account::recheck`]), when the window comes forward
//! and every minute, so a team made on the web shows without opening Settings; and when the
//! person's live feed says one of their teams changed ([`Account::wake`]).
//! A wake while a read is in flight reads once more after it, because that read may have been
//! asked before the change.

use api::local::AccountAnswer;
use api::requests::MeAnswer;
use hot_ui::HotValue;
use rules::ClosedList;

/// What the app last read.
#[derive(Clone, Debug, PartialEq, Default)]
pub enum Last {
    /// Not read yet.
    #[default]
    Unknown,
    /// The command couldn't be run, or its answer couldn't be read.
    Unreadable(String),
    /// What `rondun account --json` said.
    Read(AccountAnswer),
}

/// A change in flight.
#[derive(Clone, Debug, PartialEq, Default)]
pub enum Wait {
    #[default]
    None,
    /// A read the person asked for, or that ends a change: its answer is shown whatever it is.
    Reading(u64),
    /// A read nobody asked for (the window came forward, a minute passed), to pick up a team
    /// made elsewhere. An answer that can't tell (the server didn't answer, the command
    /// couldn't run) doesn't replace a signed-in read: the window would otherwise flash "not
    /// signed in" and lose its teams on a blip. A person's read shows it, as before.
    Rechecking(u64),
    /// Signing in; `code` once the server gave one.
    SigningIn {
        attempt: u64,
        code: Option<Code>,
    },
    SigningOut(u64),
}

/// The code to approve, and the page to approve it on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Code {
    pub code: String,
    pub url: String,
}

/// The account: what was read, what is in flight, and why the last change didn't happen.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Account {
    pub last: Last,
    pub wait: Wait,
    pub failed: Option<String>,
    /// The feed woke the account while a read was in flight: read once more after it.
    pub again: bool,
}

impl Account {
    fn waits_for(&self) -> Option<u64> {
        match &self.wait {
            Wait::None => None,
            Wait::Reading(g) | Wait::Rechecking(g) | Wait::SigningOut(g) => Some(*g),
            Wait::SigningIn { attempt, .. } => Some(*attempt),
        }
    }

    fn changing(&self) -> bool {
        matches!(self.wait, Wait::SigningIn { .. } | Wait::SigningOut(_))
    }

    /// Whether this computer is signed in, as last read, with a token the server takes. The
    /// one definition the footer and Tools both use.
    pub fn signed_in(&self) -> Option<&MeAnswer> {
        match &self.last {
            Last::Read(AccountAnswer::SignedIn { me, .. }) => Some(me),
            _ => None,
        }
    }

    /// Whether the last read says for sure that `team` isn't one of this sign-in's teams: signed
    /// out, the token refused, or signed in without it. Not known while a read or a change is
    /// in flight, or when the server didn't answer.
    pub fn lacks_team(&self, team: &api::TeamId) -> bool {
        if self.wait != Wait::None {
            return false;
        }
        match &self.last {
            Last::Read(AccountAnswer::SignedIn { me, .. }) => {
                !me.teams.iter().any(|t| &t.id == team)
            }
            Last::Read(AccountAnswer::SignedOut | AccountAnswer::Refused { .. }) => true,
            Last::Unknown | Last::Unreadable(_) | Last::Read(AccountAnswer::NoAnswer { .. }) => {
                false
            }
        }
    }

    /// The repositories of the sign-in's teams, none when signed out; `None` while the last read
    /// can't say.
    pub fn repositories(&self) -> Option<Vec<&api::RepositoryId>> {
        match &self.last {
            Last::Read(AccountAnswer::SignedIn { me, .. }) => Some(
                me.teams
                    .iter()
                    .flat_map(|t| t.repositories.iter().map(|r| &r.id))
                    .collect(),
            ),
            Last::Read(AccountAnswer::SignedOut) => Some(Vec::new()),
            _ => None,
        }
    }

    /// Whether the last read of the sign-in found the team server not answering.
    pub fn no_answer(&self) -> bool {
        matches!(self.last, Last::Read(AccountAnswer::NoAnswer { .. }))
    }

    /// Read again, unless a change is in flight (its end reads anyway). Returns whether to ask.
    pub fn read(&mut self, generation: u64) -> bool {
        if self.changing() {
            return false;
        }
        self.wait = Wait::Reading(generation);
        true
    }

    /// Read again in the background, only when nothing is in flight: a read already waiting
    /// answers soon enough, and a change reads at its end. Returns whether to ask.
    pub fn recheck(&mut self, generation: u64) -> bool {
        if self.wait != Wait::None {
            return false;
        }
        self.wait = Wait::Rechecking(generation);
        true
    }

    /// The person's feed says one of their teams changed: read again in the background now
    /// (returns `true`), or once more after the read in flight. A sign-in or a sign-out in
    /// flight reads at its end anyway.
    pub fn wake(&mut self, generation: u64) -> bool {
        match self.wait {
            Wait::None => self.recheck(generation),
            Wait::Reading(_) | Wait::Rechecking(_) => {
                self.again = true;
                false
            }
            Wait::SigningIn { .. } | Wait::SigningOut(_) => false,
        }
    }

    /// After an answer: whether the feed woke the account while that read was out, so it is
    /// read once more now. Clears the mark.
    pub fn read_again(&mut self) -> bool {
        if self.wait != Wait::None {
            return false;
        }
        std::mem::take(&mut self.again)
    }

    /// Whether the last read found a machine token: signed in, or signed in with the server
    /// not answering. Only then is it worth asking the server again on the clock.
    pub fn has_token(&self) -> bool {
        matches!(
            self.last,
            Last::Read(AccountAnswer::SignedIn { .. } | AccountAnswer::NoAnswer { .. })
        )
    }

    /// Whether Sign in is offered: not signed in, or the server no longer takes the token, and
    /// nothing in flight.
    pub fn may_sign_in(&self) -> bool {
        !self.changing()
            && matches!(
                self.last,
                Last::Read(AccountAnswer::SignedOut | AccountAnswer::Refused { .. })
            )
    }

    /// Whether Sign out is offered.
    pub fn may_sign_out(&self) -> bool {
        !self.changing()
            && matches!(
                self.last,
                Last::Read(AccountAnswer::SignedIn { .. } | AccountAnswer::NoAnswer { .. })
            )
    }

    /// The person asks to sign in. Returns whether the app should start it.
    pub fn sign_in(&mut self, attempt: u64) -> bool {
        if !self.may_sign_in() {
            return false;
        }
        self.wait = Wait::SigningIn {
            attempt,
            code: None,
        };
        self.failed = None;
        true
    }

    /// The server gave the code. Returns the page to open, the first time only.
    pub fn code(&mut self, attempt: u64, code: Code) -> Option<String> {
        match &mut self.wait {
            Wait::SigningIn {
                attempt: a,
                code: shown @ None,
            } if *a == attempt => {
                let url = code.url.clone();
                *shown = Some(code);
                Some(url)
            }
            _ => None,
        }
    }

    /// The person cancels a sign-in. Returns the attempt to stop; the account is read again
    /// under `generation`, so whatever the stopped attempt did is what is shown.
    pub fn cancel(&mut self, generation: u64) -> Option<u64> {
        let Wait::SigningIn { attempt, .. } = self.wait else {
            return None;
        };
        self.wait = Wait::Reading(generation);
        Some(attempt)
    }

    /// The person asks to sign out. Returns whether the app should do it.
    pub fn sign_out(&mut self, generation: u64) -> bool {
        if !self.may_sign_out() {
            return false;
        }
        self.wait = Wait::SigningOut(generation);
        self.failed = None;
        true
    }

    /// The app read the account after an ask. `failed`: why the change it ended didn't happen.
    /// An answer to anything but the newest ask is dropped. A background read that can't tell
    /// leaves a signed-in read as it was ([`Wait::Rechecking`]).
    pub fn answered(
        &mut self,
        generation: u64,
        read: Result<AccountAnswer, String>,
        failed: Option<String>,
    ) {
        if self.waits_for() != Some(generation) {
            return;
        }
        let rechecking = matches!(self.wait, Wait::Rechecking(_));
        self.wait = Wait::None;
        let cant_tell = matches!(read, Err(_) | Ok(AccountAnswer::NoAnswer { .. }));
        if rechecking && cant_tell && self.signed_in().is_some() {
            return;
        }
        self.last = match read {
            Ok(answer) => Last::Read(answer),
            Err(why) => Last::Unreadable(why),
        };
        // A background read ends no change, so it keeps why the last one didn't happen.
        if !rechecking {
            self.failed = failed;
        }
    }

    /// The footer's words, after the core's: who is signed in, and whether saved work leaves
    /// this computer.
    pub fn footer(&self) -> String {
        if let Some(me) = self.signed_in() {
            format!(
                "Signed in as {}. Saved work of team repositories goes to the team server.",
                me.person.name
            )
        } else if matches!(self.last, Last::Read(_)) {
            "Not signed in. Saved work stays on this computer.".into()
        } else {
            "Saved work stays on this computer.".into()
        }
    }

    /// What Tools shows.
    pub fn props(&self) -> AccountProps {
        let mut p = AccountProps {
            sign_in: self.may_sign_in(),
            sign_out: self.may_sign_out(),
            failed: self.failed.clone(),
            ..AccountProps::default()
        };
        match &self.wait {
            Wait::SigningIn { code: None, .. } => {
                p.line = "Signing in: asking the server for a code…".into();
                p.cancel = true;
                return p;
            }
            Wait::SigningIn {
                code: Some(code), ..
            } => {
                p.line = "Waiting for you to approve this computer".into();
                p.lines = vec![
                    rules::words::fill(
                        rules::people::SIGN_IN_APPROVE_ON_PAGE,
                        &[("url", &code.url)],
                    ),
                    rules::people::SIGN_IN_CODE_WORKS.into(),
                ];
                p.code = Some(code.code.clone());
                p.url = Some(code.url.clone());
                p.cancel = true;
                return p;
            }
            Wait::SigningOut(_) => {
                p.line = "Signing out…".into();
                return p;
            }
            Wait::None | Wait::Reading(_) | Wait::Rechecking(_) => {}
        }
        match &self.last {
            Last::Unknown => p.line = "Checking whether this computer is signed in…".into(),
            Last::Unreadable(why) => {
                p.line = format!("Can't tell whether this computer is signed in: {why}");
            }
            Last::Read(AccountAnswer::SignedOut) => {
                p.line = "Not signed in".into();
                p.lines = vec![rules::people::SIGNED_OUT_HINT.into()];
            }
            Last::Read(AccountAnswer::SignedIn { server, me }) => {
                p.line = format!("Signed in as {}", me.person.name);
                p.person_name = Some(me.person.name.clone());
                let base = web_origin(server);
                p.teams = me
                    .teams
                    .iter()
                    .map(|t| {
                        let role = t
                            .role
                            .known()
                            .map_or_else(|| t.role.as_str().to_owned(), |r| r.label().to_owned());
                        TeamItemProps {
                            id: t.id.as_str().to_owned(),
                            name: t.name.clone(),
                            role,
                            is_personal: t.is_personal,
                            github_url: Some(format!("{base}/t/{}/github", t.id.as_str())),
                        }
                    })
                    .collect();
                p.lines = if me.teams.is_empty() {
                    vec![format!(
                        "In no team yet. Create one below or open a teammate's invitation in the web app. Then run {} join <team> in a repository.",
                        crate::PRODUCT
                    )]
                } else {
                    me.teams
                        .iter()
                        .map(|t| {
                            let role = t.role.known().map_or_else(
                                || t.role.as_str().to_owned(),
                                |r| r.label().to_owned(),
                            );
                            format!("{} · {role}", t.name)
                        })
                        .collect()
                };
                p.server = Some(server.clone());
            }
            Last::Read(AccountAnswer::Refused { .. }) => {
                p.line = "Not signed in: the server no longer takes this computer's sign-in".into();
                p.lines = vec![
                    "It was removed from the team, or signed out elsewhere. Sign in again.".into(),
                ];
            }
            Last::Read(AccountAnswer::NoAnswer { server, why }) => {
                p.line = "Signed in".into();
                p.lines = vec![format!(
                    "The server didn't answer, so your teams aren't shown: {why}"
                )];
                p.server = Some(server.clone());
            }
        }
        p
    }
}

/// Converts a team API server URL (e.g. `https://api.rondun.com`) into its web dashboard origin
/// (`https://app.rondun.com`).
pub fn web_origin(server: &str) -> String {
    let trimmed = server.trim_end_matches('/');
    if let Some(rest) = trimmed.strip_prefix("https://api.") {
        format!("https://app.{rest}")
    } else if let Some(rest) = trimmed.strip_prefix("http://api.") {
        format!("http://app.{rest}")
    } else {
        trimmed.to_owned()
    }
}

/// One team or personal workspace the signed-in person belongs to.
#[derive(Clone, Debug, PartialEq, Eq, Default, HotValue)]
pub struct TeamItemProps {
    pub id: String,
    pub name: String,
    pub role: String,
    pub is_personal: bool,
    /// Web dashboard URL to connect or manage GitHub repositories for this team.
    pub github_url: Option<String>,
}

/// The Account part of Settings and Onboarding.
#[derive(Clone, Debug, PartialEq, Default, HotValue)]
pub struct AccountProps {
    /// "Not signed in", "Signed in as Ana".
    pub line: String,
    /// Signed-in person's display name, when signed in.
    pub person_name: Option<String>,
    /// The structured list of teams / personal workspace.
    pub teams: Vec<TeamItemProps>,
    /// The teams, or what to do next.
    pub lines: Vec<String>,
    /// The code to approve, while waiting.
    pub code: Option<String>,
    /// The page to approve it on.
    pub url: Option<String>,
    /// The server signed in to.
    pub server: Option<String>,
    pub sign_in: bool,
    pub sign_out: bool,
    pub cancel: bool,
    /// Why the last sign-in or sign-out didn't happen.
    pub failed: Option<String>,
    /// "12 days left in the trial", "Last day of the trial", "The cloud trial ended." for the
    /// person's own workspace (`rules::people::trial_line`).
    pub trial: Option<String>,
    /// The trial ended: the line is a warning.
    pub trial_ended: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    const SERVER: &str = "https://sync.example.com";

    fn me(name: &str, teams: &[&str]) -> MeAnswer {
        let mut answer: MeAnswer = serde_json::from_value(testkit::example("me")).unwrap();
        answer.person.name = name.into();
        let team = answer.teams[0].clone();
        answer.teams = teams
            .iter()
            .map(|n| api::views::TeamView {
                name: (*n).into(),
                ..team.clone()
            })
            .collect();
        answer
    }

    fn signed_in(name: &str, teams: &[&str]) -> Result<AccountAnswer, String> {
        Ok(AccountAnswer::SignedIn {
            server: SERVER.into(),
            me: me(name, teams),
        })
    }

    fn signed_out() -> Account {
        let mut a = Account::default();
        assert!(a.read(1));
        a.answered(1, Ok(AccountAnswer::SignedOut), None);
        a
    }

    #[test]
    fn signing_in_shows_the_code_then_only_what_is_read_again() {
        let mut a = signed_out();
        assert_eq!(a.props().line, "Not signed in");
        assert!(a.props().sign_in);
        assert!(a.footer().starts_with("Not signed in."));
        assert!(a.sign_in(2));
        assert!(!a.sign_in(3), "one sign-in at a time");
        assert!(!a.read(3), "no read while signing in");
        let p = a.props();
        assert!(p.cancel && !p.sign_in);
        let code = Code {
            code: "WDJB-MJHT".into(),
            url: "https://app.rondun.com/device?code=WDJB-MJHT".into(),
        };
        assert_eq!(
            a.code(2, code.clone()).as_deref(),
            Some("https://app.rondun.com/device?code=WDJB-MJHT")
        );
        assert_eq!(a.code(2, code), None, "the page opens once");
        assert_eq!(a.props().code.as_deref(), Some("WDJB-MJHT"));
        a.answered(2, signed_in("Ana", &["shop"]), None);
        let p = a.props();
        assert_eq!(p.line, "Signed in as Ana");
        assert_eq!(p.lines, vec!["shop · Owner".to_owned()]);
        assert!(p.sign_out && !p.sign_in && !p.cancel);
        assert!(a.footer().starts_with("Signed in as Ana."));
    }

    #[test]
    fn a_cancelled_sign_in_drops_its_late_answer_and_shows_what_is_read() {
        let mut a = signed_out();
        assert!(a.sign_in(2));
        assert_eq!(a.cancel(3), Some(2));
        // The stopped attempt's answer comes late: dropped.
        a.answered(2, signed_in("Ana", &[]), None);
        assert_eq!(a.wait, Wait::Reading(3));
        a.answered(3, Ok(AccountAnswer::SignedOut), None);
        assert_eq!(a.last, Last::Read(AccountAnswer::SignedOut));
        assert!(a.props().sign_in);
    }

    #[test]
    fn a_failed_sign_in_says_why_and_offers_sign_in_again() {
        let mut a = signed_out();
        assert!(a.sign_in(2));
        a.answered(
            2,
            Ok(AccountAnswer::SignedOut),
            Some("the code ran out; run sign-in again".into()),
        );
        let p = a.props();
        assert_eq!(
            p.failed.as_deref(),
            Some("the code ran out; run sign-in again")
        );
        assert!(p.sign_in);
        // The next try clears the old reason.
        assert!(a.sign_in(3));
        assert_eq!(a.props().failed, None);
    }

    #[test]
    fn sign_out_is_shown_done_only_once_read_again() {
        let mut a = Account::default();
        a.read(1);
        a.answered(1, signed_in("Ana", &["shop", "lab"]), None);
        assert_eq!(a.props().lines.len(), 2);
        assert!(a.sign_out(2));
        assert_eq!(a.props().line, "Signing out…");
        assert!(
            a.footer().starts_with("Signed in as Ana."),
            "still signed in until read again"
        );
        // The token couldn't be deleted: still signed in, and why.
        a.answered(
            2,
            signed_in("Ana", &["shop", "lab"]),
            Some("the keychain refused".into()),
        );
        assert_eq!(a.props().line, "Signed in as Ana");
        assert_eq!(a.props().failed.as_deref(), Some("the keychain refused"));
        assert!(a.sign_out(3));
        a.answered(3, Ok(AccountAnswer::SignedOut), None);
        assert_eq!(a.props().line, "Not signed in");
    }

    #[test]
    fn a_token_the_server_refuses_is_not_signed_in() {
        let mut a = Account::default();
        a.read(1);
        a.answered(
            1,
            Ok(AccountAnswer::Refused {
                server: SERVER.into(),
            }),
            None,
        );
        assert!(a.signed_in().is_none());
        assert!(a.props().sign_in && !a.props().sign_out);
        assert!(a.footer().starts_with("Not signed in"));
    }

    #[test]
    fn an_older_read_is_dropped() {
        let mut a = Account::default();
        a.read(1);
        a.read(2);
        a.answered(1, Ok(AccountAnswer::SignedOut), None);
        assert_eq!(a.last, Last::Unknown);
        a.answered(2, Err("no home folder".into()), None);
        assert!(a.props().line.starts_with("Can't tell"));
        assert!(
            !a.props().sign_in,
            "nothing is offered on what couldn't be read"
        );
        assert_eq!(a.footer(), "Saved work stays on this computer.");
    }

    #[test]
    fn a_recheck_never_stacks_and_never_runs_beside_a_change() {
        let mut a = Account::default();
        assert!(a.read(1));
        assert!(!a.recheck(2), "a read is waiting");
        a.answered(1, signed_in("Ana", &["shop"]), None);
        assert!(a.has_token());
        assert!(a.recheck(3));
        assert!(!a.recheck(4), "one at a time");
        // A read the person asks for takes over; the background answer is dropped.
        assert!(a.read(5));
        a.answered(3, signed_in("Ana", &[]), None);
        assert_eq!(a.props().lines, vec!["shop · Owner".to_owned()]);
        a.answered(5, signed_in("Ana", &["shop", "lab"]), None);
        assert!(a.sign_out(6));
        assert!(!a.recheck(7), "no read while signing out");
    }

    #[test]
    fn a_recheck_that_cant_tell_keeps_the_read_and_the_reason() {
        let mut a = Account::default();
        a.read(1);
        a.answered(1, signed_in("Ana", &["shop"]), None);
        assert!(a.sign_out(2));
        a.answered(
            2,
            signed_in("Ana", &["shop"]),
            Some("the keychain refused".into()),
        );
        a.recheck(3);
        a.answered(
            3,
            Ok(AccountAnswer::NoAnswer {
                server: SERVER.into(),
                why: "timed out".into(),
            }),
            None,
        );
        assert_eq!(a.props().line, "Signed in as Ana");
        assert_eq!(a.props().failed.as_deref(), Some("the keychain refused"));
        assert_eq!(a.wait, Wait::None);
        // A read the person asks for shows it.
        a.read(4);
        a.answered(
            4,
            Ok(AccountAnswer::NoAnswer {
                server: SERVER.into(),
                why: "timed out".into(),
            }),
            None,
        );
        assert!(a.no_answer());
        // Signed out elsewhere: a recheck shows it.
        a.recheck(5);
        a.answered(5, Ok(AccountAnswer::SignedOut), None);
        assert!(!a.has_token());
        assert_eq!(a.props().line, "Not signed in");
    }
}
