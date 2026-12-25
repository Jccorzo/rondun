//! Session-only consent. A fresh nonce invalidates replies from any previous opt-in.
use crate::app::{AppModel, Out, Target};
use api::{
    ProjectId, TeamId, Word,
    project::{PlanLaunch, PlanLaunchPoll, PlanReceipt},
};
use rules::{
    Millis,
    project::Follow,
    project_file::{FileWord, launchable_plan},
    session::Agent,
    setup::ConnectionWord,
};

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Consent {
    id: api::LaunchId,
    user: api::UserId,
    team: TeamId,
    folder: String,
    work: String,
    receipt: Option<PlanReceipt>,
    pending: Option<u64>,
}

impl AppModel {
    pub(crate) fn web_scope(
        &self,
        project: &ProjectId,
    ) -> Option<(api::UserId, TeamId, String, String)> {
        let v = self.files.project(project)?;
        let me = self.account.signed_in()?;
        let team = v.team.as_ref()?;
        if !me.teams.iter().any(|t| &t.id == team) {
            return None;
        }
        let user = me.person.id.clone();
        if !self.connection.may_write()
            || v.follow.known() != Some(Follow::On)
            || v.folder_state.known() != Some(rules::project::FolderState::Ok)
            || v.folder.is_empty()
            || v.stopped.is_some()
        {
            return None;
        }
        Some((
            user,
            v.team.clone()?,
            v.folder.clone(),
            self.launch_folder_for_project(project)?,
        ))
    }

    fn web_agents(&self) -> Vec<Word<Agent>> {
        self.tool_views()
            .iter()
            .filter_map(|t| {
                let a = t.tool.known()?;
                (t.found
                    && a.can_launch()
                    && matches!(
                        t.connection.known(),
                        Some(ConnectionWord::Connected | ConnectionWord::WaitingFirstEvent)
                    )
                    && (a != Agent::Antigravity || !self.launch_args(a).is_empty()))
                .then_some(Word(a))
            })
            .collect()
    }

    pub(crate) fn web_toggle(
        &mut self,
        out: &mut Vec<Out>,
        project: ProjectId,
        enable: bool,
        id: api::LaunchId,
    ) {
        if enable {
            let Some((user, team, folder, work)) = self.web_scope(&project) else {
                return;
            };
            self.web_plans.insert(
                project.clone(),
                Consent {
                    id,
                    user,
                    team,
                    folder,
                    work,
                    receipt: None,
                    pending: None,
                },
            );
        }
        self.web_poll(out, &project, enable);
        if !enable {
            self.web_plans.remove(&project);
        }
    }

    pub(crate) fn web_poll(&mut self, out: &mut Vec<Out>, project: &ProjectId, enable: bool) {
        let Some(c) = self.web_plans.get(project) else {
            return;
        };
        if self.web_scope(project)
            != Some((
                c.user.clone(),
                c.team.clone(),
                c.folder.clone(),
                c.work.clone(),
            ))
        {
            self.web_plans.remove(project);
            return;
        }
        if enable && c.pending.is_some() {
            return;
        }
        let body = PlanLaunchPoll {
            consent: c.id.clone(),
            agents: if enable { self.web_agents() } else { vec![] },
            receipt: c.receipt.clone(),
        };
        let team = c.team.clone();
        let g = self.ask(
            out,
            Target::WebPlans(project.clone(), self.now),
            "plan_poll",
            &[team.as_str(), project.as_str()],
            Some(serde_json::json!(body)),
        );
        self.web_plans.get_mut(project).unwrap().pending = Some(g);
    }

    pub(crate) fn web_answer(
        &mut self,
        out: &mut Vec<Out>,
        project: ProjectId,
        g: u64,
        sent: Millis,
        now: Millis,
        answer: Option<api::requests::One<api::project::PlanInbox>>,
    ) {
        let Some(c) = self
            .web_plans
            .get_mut(&project)
            .filter(|c| c.pending == Some(g))
        else {
            return;
        };
        c.pending = None;
        let Some(answer) = answer else { return };
        c.receipt = None;
        let Some(job) = answer.view.launch else {
            return;
        };
        c.receipt = Some(PlanReceipt {
            id: job.id.clone(),
            opened: false,
        });
        if now.0 >= sent.0
            && now.0 - sent.0 < job.expires_at.0.saturating_sub(answer.server_time.0)
            && let Some(open) = self.web_terminal(&project, &job)
        {
            out.push(open);
        }
    }

    fn web_terminal(&self, project: &ProjectId, job: &PlanLaunch) -> Option<Out> {
        let c = self.web_plans.get(project)?;
        let (user, team, root, folder) = self.web_scope(project)?;
        let provider = job.agent.known()?;
        if user != c.user
            || team != c.team
            || root != c.folder
            || folder != c.work
            || !self.web_agents().contains(&Word(provider))
            || !launchable_plan(&job.path)
        {
            return None;
        }
        let file = self
            .files
            .lists
            .get(project)?
            .data()?
            .files
            .iter()
            .find(|f| f.id == job.file)?;
        if file.path != job.path
            || file.seen.as_ref() != Some(&job.sha256)
            || file.word.known() != Some(FileWord::Synced)
            || file.conflict_of.is_some()
        {
            return None;
        }
        let path = crate::files::full_path(&root, &file.path);
        let command = crate::work::plan_start_command_for(
            provider,
            &folder,
            &path,
            self.plan_work(project, &file.path),
            self.plan_waits(project, &file.path),
            &self.launch_args(provider),
        )?;
        Some(Out::WebTerminal {
            project: project.clone(),
            root,
            path,
            folder,
            command,
            hash: job.sha256.clone(),
        })
    }

    pub(crate) fn web_opened(&mut self, project: &ProjectId, opened: bool) {
        if let Some(receipt) = self
            .web_plans
            .get_mut(project)
            .and_then(|c| c.receipt.as_mut())
        {
            receipt.opened = opened;
        }
    }
}
