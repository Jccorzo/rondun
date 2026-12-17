//! Repositories that go to the cloud and to a team: the card of a repository a team already has
//! ("Work on it in Acme?"), the one list that moves many repositories at once, the line of a
//! repository on its way to a team, where new repositories go, the trial and a team's cloud that
//! ended. Every word and rule comes from `rules` (`attention`, `moves`, `settings`, `people`,
//! `repository`); the core decides, and this only shows what it says and sends what the person
//! chose.

use std::collections::{BTreeMap, BTreeSet};

use api::local::{LocalJoinAll, LocalJoinResult, LocalRepository, LocalTeamCopyAnswer};
use api::requests::MeAnswer;
use api::views::{TeamCopy, TeamView};
use api::{RepositoryId, TeamId, Word};
use hot_ui::HotValue;
use rules::ClosedList;
use rules::Millis;
use rules::attention::{TeamCopyAnswer, team_copy_question, work_in_team_label};
use rules::moves::{JoinAllOutcome, MoveHistory, move_to_label, moving_line};
use rules::people::{may_use_cloud, trial_line};
use rules::repository::Home;
use rules::settings::NewRepositories;

/// The words of the frame around a move, from `rules`, for the views (which take `rules` only
/// through this crate).
pub use rules::moves::{HISTORY_QUESTION, MOVE_TO_A_TEAM};
pub use rules::settings::NEW_REPOSITORIES_HEADING;

use crate::app::{AppModel, Out, Target};
use crate::load::Failure;
use crate::props::Action;
use crate::sessions::{AnswerProps, UndoLineProps};
use crate::style::Tone;
use crate::undo::{Held, UndoEvent};

/// A repository of this machine that one of the person's teams already has, and the person has
/// not answered yet: the card `Card::TeamHasIt`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TeamCopyNeed {
    pub repository: RepositoryId,
    pub name: String,
    pub folder: String,
    pub copy: TeamCopy,
}

/// The one list that moves repositories to a team, while it is open.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct MoveList {
    pub open: bool,
    /// Where to; `None` until the person's teams are known.
    pub team: Option<TeamId>,
    /// Every repository is ticked, but these.
    pub unticked: BTreeSet<RepositoryId>,
    pub history: MoveHistory,
    /// The move sent, until the core answers.
    pub sent: Option<u64>,
    /// What the core started for each repository.
    pub results: Vec<LocalJoinResult>,
    /// Why the move wasn't asked at all.
    pub failed: Option<String>,
    /// The names of the repositories sent, for the results.
    pub names: BTreeMap<RepositoryId, String>,
}

/// One choice of a few, drawn as a row of buttons.
#[derive(Clone, Debug, PartialEq, Eq, HotValue)]
pub struct ChoiceProps {
    /// The word sent back in the action.
    pub word: String,
    pub label: String,
    pub selected: bool,
}

/// "Where new repositories go": the machine's setting, shown only while signed in.
#[derive(Clone, Debug, PartialEq, Eq, HotValue)]
pub struct NewRepositoriesProps {
    /// From `rules::settings::NewRepositories`, the default first.
    pub choices: Vec<ChoiceProps>,
    /// The core can be reached and no change is on its way.
    pub enabled: bool,
    /// Why the last change didn't happen.
    pub failed: Option<String>,
}

/// A place the one list can move repositories to.
#[derive(Clone, Debug, PartialEq, Eq, HotValue)]
pub struct MoveTeamProps {
    pub id: String,
    pub name: String,
    pub selected: bool,
    /// `false` when the team's cloud ended (`reason` says so).
    pub enabled: bool,
    pub reason: Option<String>,
}

/// One repository of the one list.
#[derive(Clone, Debug, PartialEq, HotValue)]
pub struct MoveRepoProps {
    pub id: String,
    pub name: String,
    /// Where it is now: "This machine" or the workspace's name.
    pub from: String,
    pub ticked: bool,
    /// After the move was sent: what the core started (`rules::moves::JoinAllOutcome`).
    pub outcome: Option<String>,
    pub tone: Tone,
    /// Why it was not moved.
    pub refused: Option<String>,
    /// [Work on it in <team>]: the team has it already; switch to its copy.
    pub switch: Option<AnswerProps>,
}

/// The one list: where to, the repositories, what teammates see, and one button.
#[derive(Clone, Debug, PartialEq, HotValue)]
pub struct MoveListProps {
    pub teams: Vec<MoveTeamProps>,
    pub repos: Vec<MoveRepoProps>,
    /// What teammates see of the past (`rules::moves::MoveHistory`); `None` for the person's own
    /// workspace, which always takes everything.
    pub history: Option<Vec<ChoiceProps>>,
    pub button: String,
    pub can_send: bool,
    pub busy: bool,
    /// The move is held for its undo.
    pub undo: Option<UndoLineProps>,
    /// The core answered: each repository shows what happened.
    pub answered: bool,
    pub failed: Option<String>,
}

impl AppModel {
    fn me(&self) -> Option<&MeAnswer> {
        self.account.signed_in()
    }

    /// The repositories of this machine, as the core last listed them.
    pub fn local_repositories(&self) -> &[LocalRepository] {
        self.repositories
            .data()
            .map(|r| r.repositories.as_slice())
            .unwrap_or(&[])
    }

    fn local_repository(&self, id: &RepositoryId) -> Option<&LocalRepository> {
        self.local_repositories()
            .iter()
            .find(|r| &r.repository.id == id)
    }

    /// One of the person's teams, as the sign-in last read it.
    pub fn team_view(&self, team: &TeamId) -> Option<&TeamView> {
        self.me()?.teams.iter().find(|t| &t.id == team)
    }

    /// A team's name; its id when the sign-in doesn't list it.
    pub fn team_name(&self, team: &TeamId) -> String {
        self.team_view(team)
            .map_or_else(|| team.as_str().to_owned(), |t| t.name.clone())
    }

    /// The trial's line where the account is shown: "12 days left in the trial"
    /// (`rules::people::trial_line`); `None` when signed out or there is nothing to say.
    pub fn trial_line(&self, now: Millis) -> Option<String> {
        let cloud = self.me()?.cloud.as_ref()?.known()?;
        trial_line(cloud, now)
    }

    /// The account with the line of the trial of the person's own workspace.
    pub fn account_props(&self, now: Millis) -> crate::account::AccountProps {
        let mut p = self.account.props();
        p.trial = self.trial_line(now);
        p.trial_ended = p.trial.as_deref() == Some(rules::people::TRIAL_ENDED);
        p
    }

    /// The line of a team whose cloud ended: its repositories stop sending and stay readable
    /// (`rules::people::may_use_cloud`). `None` while it may send, or when not known.
    pub fn cloud_ended_line(&self, team: &TeamId) -> Option<String> {
        let t = self.team_view(team)?;
        let access = t.cloud.as_ref()?.access.known()?;
        let name = (!t.is_personal).then_some(t.name.as_str());
        may_use_cloud(access, name).err().map(|r| r.message)
    }

    /// "Moving to Acme" while a move of the repository waits for the server.
    pub fn moving_line_of(&self, r: &LocalRepository) -> Option<String> {
        r.moving_to
            .as_ref()
            .map(|t| moving_line(&self.team_name(t)))
    }

    /// A project's repository: "Moving to Acme" while its move waits, and its team's cloud that
    /// ended, from this machine's list of repositories.
    pub(crate) fn fill_move_lines(&self, d: &mut crate::files::ProjectRepoProps) {
        let id = RepositoryId::new(d.id.clone());
        let Some(r) = self.local_repository(&id) else {
            return;
        };
        d.moving = self.moving_line_of(r);
        d.cloud_ended = r.team.as_ref().and_then(|t| self.cloud_ended_line(t));
    }

    // ---- Where new repositories go ----

    /// The machine's setting; the default until the core says.
    pub fn new_repositories(&self) -> NewRepositories {
        self.machine_settings
            .data()
            .and_then(|s| s.new_repositories.as_ref())
            .and_then(|w| w.known())
            .unwrap_or_default()
    }

    /// The choice of where new repositories go: only while signed in, where it applies.
    pub fn new_repositories_props(&self) -> Option<NewRepositoriesProps> {
        self.me()?;
        let now = self.new_repositories();
        Some(NewRepositoriesProps {
            choices: NewRepositories::ALL
                .iter()
                .map(|c| ChoiceProps {
                    word: c.as_str().to_owned(),
                    label: c.label().to_owned(),
                    selected: *c == now,
                })
                .collect(),
            enabled: self.connection.may_write()
                && !self.settings_save_busy
                && self.machine_settings.data().is_some(),
            failed: self.settings_save_error.clone(),
        })
    }

    /// Where the first run links a repository unless the person picks: their own workspace
    /// when new repositories go to the cloud and they are signed in, else this machine only.
    pub fn first_run_team(&self) -> Option<TeamId> {
        if self.new_repositories() != NewRepositories::Cloud {
            return None;
        }
        self.me()?
            .teams
            .iter()
            .find(|t| t.is_personal)
            .map(|t| t.id.clone())
    }

    /// The first run's workspace follows where new repositories go until the person picks one.
    pub(crate) fn follow_new_repositories(&mut self) {
        if self.screen == crate::app::Screen::Welcome
            && !self.add_repo.open
            && !self.add_repo.team_picked
        {
            self.add_repo.team = self.first_run_team();
        }
    }

    /// The teams a repository may be shared with: every team of the account but one whose
    /// cloud ended (`may_use_cloud`); its repositories say why.
    pub(crate) fn teams_to_share_with(
        &self,
        account: &crate::account::AccountProps,
    ) -> Vec<(String, String)> {
        account
            .teams
            .iter()
            .filter(|t| self.cloud_ended_line(&TeamId::new(t.id.clone())).is_none())
            .map(|t| (t.id.clone(), t.name.clone()))
            .collect()
    }

    // ---- The card of a repository a team already has ----

    /// The repositories whose team's copy waits for the person's answer.
    pub fn team_copy_needs(&self) -> Vec<TeamCopyNeed> {
        self.local_repositories()
            .iter()
            .filter_map(|r| {
                Some(TeamCopyNeed {
                    repository: r.repository.id.clone(),
                    name: r.repository.name.clone(),
                    folder: r.folder.clone(),
                    copy: r.team_copy.clone()?,
                })
            })
            .collect()
    }

    /// The answer to the card of `repository` is held for the undo, or on its way.
    pub fn team_copy_held(&self, repository: &RepositoryId) -> bool {
        matches!(self.undo.held(), Some(Held::TeamCopy { repository: r, .. }) if r == repository)
            || self.team_copy_busy.contains(repository)
    }

    /// Why the last answer about `repository`'s team copy didn't happen.
    pub fn team_copy_said(&self, repository: &RepositoryId) -> Option<String> {
        self.team_copy_said.get(repository).cloned()
    }

    /// The two answers of the card: [Work on it in <team>] and [Keep on this machine].
    pub fn team_copy_answers(&self, n: &TeamCopyNeed) -> Vec<AnswerProps> {
        let id = n.repository.as_str();
        let ended = self.cloud_ended_line(&n.copy.team).is_some();
        let answer = |a: TeamCopyAnswer, label: String, enabled: bool| AnswerProps {
            id: format!("team-copy-{}-{id}", a.as_str()),
            label,
            key: String::new(),
            primary: a == TeamCopyAnswer::Team,
            agent_word: None,
            // Held: sent only when the time to undo it is over.
            action: Action::HoldTeamCopy {
                repo: id.to_owned(),
                answer: a.as_str().to_owned(),
                team: (a == TeamCopyAnswer::Team).then(|| n.copy.team.as_str().to_owned()),
            },
            enabled: enabled && !self.team_copy_busy.contains(&n.repository),
        };
        vec![
            answer(
                TeamCopyAnswer::Team,
                work_in_team_label(&n.copy.team_name),
                !ended,
            ),
            answer(
                TeamCopyAnswer::Machine,
                TeamCopyAnswer::Machine.label().to_owned(),
                true,
            ),
        ]
    }

    /// The card's question: "Work on it in Acme?".
    pub fn team_copy_title(n: &TeamCopyNeed) -> String {
        team_copy_question(&n.copy.team_name)
    }

    /// The line under the card's buttons: why the last answer didn't happen, or why the team's
    /// cloud can't take it now.
    pub fn team_copy_note(&self, n: &TeamCopyNeed) -> Option<String> {
        self.team_copy_said(&n.repository)
            .or_else(|| self.cloud_ended_line(&n.copy.team))
    }

    /// An answer about a team's copy: held for the undo, then sent. `team` names the team for
    /// `Team` (the card's, or the copy a refused move named); `None` takes the card's.
    pub(crate) fn hold_team_copy(
        &mut self,
        out: &mut Vec<Out>,
        repository: RepositoryId,
        answer: TeamCopyAnswer,
        team: Option<TeamId>,
        now: Millis,
    ) {
        if !self.connection.may_write() || self.team_copy_held(&repository) {
            return;
        }
        let Some(r) = self.local_repository(&repository) else {
            return;
        };
        let name = r.repository.name.clone();
        let team = match answer {
            TeamCopyAnswer::Team => {
                match team.or_else(|| r.team_copy.as_ref().map(|c| c.team.clone())) {
                    Some(t) => Some(t),
                    None => return,
                }
            }
            TeamCopyAnswer::Machine if r.team_copy.is_none() => return,
            TeamCopyAnswer::Machine => None,
        };
        let label = match &team {
            Some(t) => {
                let team_name = r
                    .team_copy
                    .as_ref()
                    .filter(|c| &c.team == t)
                    .map(|c| c.team_name.clone())
                    .unwrap_or_else(|| self.team_name(t));
                work_in_team_label(&team_name)
            }
            None => answer.label().to_owned(),
        };
        self.team_copy_said.remove(&repository);
        self.step_undo(
            out,
            UndoEvent::Hold(
                Held::TeamCopy {
                    repository,
                    answer,
                    team,
                },
                format!("{label}: {name}"),
            ),
            now,
        );
    }

    /// Sends an answer about a team's copy, once its time to undo is over.
    pub(crate) fn send_team_copy(
        &mut self,
        out: &mut Vec<Out>,
        repository: RepositoryId,
        answer: TeamCopyAnswer,
        team: Option<TeamId>,
    ) {
        let body = LocalTeamCopyAnswer {
            answer: Word(answer),
            team,
            history: None,
        };
        self.team_copy_busy.insert(repository.clone());
        self.ask(
            out,
            Target::TeamCopy(repository.clone()),
            "local_repository_team_copy",
            &[repository.as_str()],
            Some(serde_json::to_value(body).expect("JSON")),
        );
    }

    /// The core's answer about a team's copy: the repository is read again either way; a
    /// refusal shows on the card, which comes back.
    pub(crate) fn team_copy_answered(
        &mut self,
        out: &mut Vec<Out>,
        repository: RepositoryId,
        result: Result<serde_json::Value, Failure>,
        now: Millis,
    ) {
        self.team_copy_busy.remove(&repository);
        match result {
            Ok(_) => {
                self.team_copy_said.remove(&repository);
                self.read_after_moves(out, now);
            }
            Err(f) => {
                self.team_copy_said.insert(repository, f.message);
                if self.connection.may_write() {
                    self.read_repositories(out, now);
                }
            }
        }
    }

    // ---- The one list ----

    /// The places the one list moves to: the person's own workspace and every team they are in.
    fn move_teams(&self) -> Vec<&TeamView> {
        let Some(me) = self.me() else {
            return Vec::new();
        };
        let mut v: Vec<&TeamView> = me.teams.iter().collect();
        // The workspace last: the list is about moving to a team first.
        v.sort_by_key(|t| t.is_personal);
        v
    }

    /// The repositories that can move to `team` in the first version: those only on this
    /// machine, and those in the person's own workspace when `team` is a team. One on its way
    /// somewhere already is left out.
    pub fn movable_to(&self, team: &TeamId) -> Vec<&LocalRepository> {
        let to_personal = self.team_view(team).is_some_and(|t| t.is_personal);
        self.local_repositories()
            .iter()
            .filter(|r| r.moving_to.is_none())
            .filter(|r| match (&r.team, r.repository.home.known()) {
                (None, _) | (_, Some(Home::Machine)) => true,
                (Some(t), Some(Home::Team)) => {
                    !to_personal && t != team && self.team_view(t).is_some_and(|v| v.is_personal)
                }
                _ => false,
            })
            .collect()
    }

    /// [Move to a team], where repositories are listed: only while signed in and some
    /// repository can move.
    pub fn move_button(&self) -> Option<String> {
        self.move_teams()
            .iter()
            .any(|t| !self.movable_to(&t.id).is_empty())
            .then(|| MOVE_TO_A_TEAM.to_owned())
    }

    /// "Move to a team" opens the one list, every repository ticked.
    pub(crate) fn open_move_list(&mut self) {
        let team = self.move_teams().first().map(|t| t.id.clone());
        self.move_list = MoveList {
            open: true,
            team,
            ..MoveList::default()
        };
    }

    pub(crate) fn set_move_team(&mut self, team: TeamId) {
        if self.move_list.sent.is_none() && self.team_view(&team).is_some() {
            self.move_list.team = Some(team);
            self.move_list.results.clear();
            self.move_list.failed = None;
        }
    }

    pub(crate) fn toggle_move_repo(&mut self, repository: RepositoryId) {
        if self.move_list.sent.is_some() {
            return;
        }
        if !self.move_list.unticked.remove(&repository) {
            self.move_list.unticked.insert(repository);
        }
    }

    fn move_ticked(&self, team: &TeamId) -> Vec<&LocalRepository> {
        self.movable_to(team)
            .into_iter()
            .filter(|r| !self.move_list.unticked.contains(&r.repository.id))
            .collect()
    }

    /// The move is held for the undo.
    fn move_held(&self) -> bool {
        matches!(self.undo.held(), Some(Held::Move { .. }))
    }

    /// [Move]: held for the undo like a share, then sent as one `join-all`.
    pub(crate) fn hold_move(&mut self, out: &mut Vec<Out>, now: Millis) {
        let Some(team) = self.move_list.team.clone() else {
            return;
        };
        if !self.connection.may_write()
            || self.move_list.sent.is_some()
            || self.move_held()
            || self.cloud_ended_line(&team).is_some()
        {
            return;
        }
        let ticked: Vec<(RepositoryId, String)> = self
            .move_ticked(&team)
            .into_iter()
            .map(|r| (r.repository.id.clone(), r.repository.name.clone()))
            .collect();
        if ticked.is_empty() {
            return;
        }
        let personal = self.team_view(&team).is_some_and(|t| t.is_personal);
        self.move_list.names = ticked.iter().cloned().collect();
        self.move_list.results.clear();
        self.move_list.failed = None;
        let line = moving_line(&self.team_name(&team));
        self.step_undo(
            out,
            UndoEvent::Hold(
                Held::Move {
                    team,
                    repositories: ticked.into_iter().map(|(id, _)| id).collect(),
                    history: (!personal).then_some(self.move_list.history),
                },
                line,
            ),
            now,
        );
    }

    /// Sends the one list's move, once its time to undo is over.
    pub(crate) fn send_move(
        &mut self,
        out: &mut Vec<Out>,
        team: TeamId,
        repositories: Vec<RepositoryId>,
        history: Option<MoveHistory>,
    ) {
        let body = LocalJoinAll {
            team,
            repositories,
            // A project's repositories move together.
            share_projects: true,
            history: history.map(Word),
        };
        let g = self.ask(
            out,
            Target::JoinAll,
            "local_repositories_join_all",
            &[],
            Some(serde_json::to_value(body).expect("JSON")),
        );
        self.move_list.sent = Some(g);
    }

    /// The core's answer to the move: what it started for each repository.
    pub(crate) fn move_answered(
        &mut self,
        out: &mut Vec<Out>,
        id: u64,
        result: Result<api::local::LocalJoinAllAnswer, Failure>,
        now: Millis,
    ) {
        if self.move_list.sent != Some(id) {
            return;
        }
        self.move_list.sent = None;
        match result {
            Ok(a) => {
                self.move_list.results = a.results;
                self.read_after_moves(out, now);
            }
            Err(f) => self.move_list.failed = Some(f.message),
        }
    }

    fn move_outcome_tone(o: Option<JoinAllOutcome>) -> Tone {
        match o {
            Some(JoinAllOutcome::Joining | JoinAllOutcome::Moving) => Tone::Wait,
            Some(JoinAllOutcome::AlreadyThere) => Tone::Ok,
            Some(JoinAllOutcome::Refused) => Tone::Stop,
            None => Tone::Off,
        }
    }

    /// The one list as drawn; `None` while it is closed.
    pub fn move_list_props(&self, now: Millis) -> Option<MoveListProps> {
        if !self.move_list.open {
            return None;
        }
        let selected = self.move_list.team.clone();
        let teams = self
            .move_teams()
            .into_iter()
            .map(|t| {
                let reason = self.cloud_ended_line(&t.id);
                MoveTeamProps {
                    id: t.id.as_str().to_owned(),
                    name: t.name.clone(),
                    selected: selected.as_ref() == Some(&t.id),
                    enabled: reason.is_none(),
                    reason,
                }
            })
            .collect();
        let held = self.move_held();
        let busy = self.move_list.sent.is_some();
        let answered = !self.move_list.results.is_empty();
        let from = |r: &LocalRepository| match &r.team {
            Some(t) if r.repository.home.known() != Some(Home::Machine) => self.team_name(t),
            _ => Home::Machine.label().to_owned(),
        };
        let repos: Vec<MoveRepoProps> = if answered {
            self.move_list
                .results
                .iter()
                .map(|res| {
                    let outcome = res.outcome.known();
                    let r = self.local_repository(&res.repository);
                    let id = res.repository.as_str().to_owned();
                    MoveRepoProps {
                        name: self
                            .move_list
                            .names
                            .get(&res.repository)
                            .cloned()
                            .or_else(|| r.map(|r| r.repository.name.clone()))
                            .unwrap_or_else(|| id.clone()),
                        from: r.map(from).unwrap_or_default(),
                        ticked: true,
                        outcome: Some(outcome.map_or_else(
                            || res.outcome.as_str().to_owned(),
                            |o| o.label().to_owned(),
                        )),
                        tone: Self::move_outcome_tone(outcome),
                        refused: res.refused.as_ref().map(|e| e.message.clone()),
                        switch: res.team_copy.as_ref().map(|copy| AnswerProps {
                            id: format!("switch-{id}"),
                            label: work_in_team_label(&copy.team_name),
                            key: String::new(),
                            primary: false,
                            agent_word: None,
                            action: Action::HoldTeamCopy {
                                repo: id.clone(),
                                answer: TeamCopyAnswer::Team.as_str().to_owned(),
                                team: Some(copy.team.as_str().to_owned()),
                            },
                            enabled: self.connection.may_write()
                                && !self.team_copy_held(&res.repository),
                        }),
                        id,
                    }
                })
                .collect()
        } else {
            selected
                .as_ref()
                .map(|t| self.movable_to(t))
                .unwrap_or_default()
                .into_iter()
                .map(|r| MoveRepoProps {
                    id: r.repository.id.as_str().to_owned(),
                    name: r.repository.name.clone(),
                    from: from(r),
                    ticked: !self.move_list.unticked.contains(&r.repository.id),
                    outcome: None,
                    tone: Tone::Off,
                    refused: None,
                    switch: None,
                })
                .collect()
        };
        let personal = selected
            .as_ref()
            .and_then(|t| self.team_view(t))
            .is_none_or(|t| t.is_personal);
        let history = (!personal).then(|| {
            MoveHistory::ALL
                .iter()
                .map(|h| ChoiceProps {
                    word: h.as_str().to_owned(),
                    label: h.label().to_owned(),
                    selected: *h == self.move_list.history,
                })
                .collect()
        });
        let team_ok = selected
            .as_ref()
            .is_some_and(|t| self.cloud_ended_line(t).is_none());
        let ticked = repos.iter().filter(|r| r.ticked).count();
        Some(MoveListProps {
            teams,
            history,
            button: selected
                .as_ref()
                .map_or_else(String::new, |t| move_to_label(&self.team_name(t))),
            can_send: self.connection.may_write()
                && team_ok
                && ticked > 0
                && !held
                && !busy
                && !answered,
            busy,
            undo: held.then(|| self.undo_line_props(now)).flatten(),
            answered,
            failed: self.move_list.failed.clone(),
            repos,
        })
    }

    /// After a move or a team's copy: what changed shows where each repository is listed.
    fn read_after_moves(&mut self, out: &mut Vec<Out>, now: Millis) {
        if !self.connection.may_write() {
            return;
        }
        self.read_repositories(out, now);
        self.read_projects(out, now);
    }
}
