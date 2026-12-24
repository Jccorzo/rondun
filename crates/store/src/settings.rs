//! A stale save returns the current choices read inside the same transaction.
use crate::{Result, Store};
use api::local::{MachineSettings, MachineSettingsChange};
use rules::{ClosedList, Code, Millis, Refusal, settings::*};
use rusqlite::{Transaction, params};

fn read(tx: &Transaction<'_>) -> Result<MachineSettings> {
    let mut stmt=tx.prepare("SELECT version, continue_with, team_features, share_counts, pilot_phase, new_repositories, link_questions FROM machine_settings WHERE id=1")?;
    let mut rows = stmt.query([])?;
    let r = rows.next()?.ok_or(rusqlite::Error::QueryReturnedNoRows)?;
    Ok(MachineSettings {
        version: r.get(0)?,
        continue_with: r.get::<_, String>(1)?.parse::<ContinueWith>()?.into(),
        team_features: r.get::<_, String>(2)?.parse::<TeamFeatures>()?.into(),
        share_counts: r.get::<_, String>(3)?.parse::<ShareCounts>()?.into(),
        pilot_phase: r.get::<_, String>(4)?.parse::<PilotPhase>()?.into(),
        new_repositories: Some(r.get::<_, String>(5)?.parse::<NewRepositories>()?.into()),
        link_questions: Some(r.get::<_, String>(6)?.parse::<LinkQuestions>()?.into()),
    })
}

/// Where new repositories go, inside a read or a write.
pub(crate) fn new_repositories(tx: &Transaction<'_>) -> Result<NewRepositories> {
    let word: String = tx.query_row(
        "SELECT new_repositories FROM machine_settings WHERE id = 1",
        [],
        |r| r.get(0),
    )?;
    crate::error::word(&word)
}

impl Store {
    /// Where new repositories go once this machine is signed in.
    pub fn new_repositories(&mut self, now: Millis) -> Result<NewRepositories> {
        self.read(now, new_repositories)
    }

    pub fn settings(&mut self, now: Millis) -> Result<MachineSettings> {
        self.read(now, read)
    }

    pub fn change_settings(
        &mut self,
        change: &MachineSettingsChange,
        now: Millis,
    ) -> Result<std::result::Result<MachineSettings, Box<api::ErrorBody>>> {
        self.write(now, |tx| {
            // Sharing needs a pilot id (`rondun pilot join`); without one it stays off.
            let n = tx.execute(
                "UPDATE machine_settings SET continue_with=?1,team_features=?2,
                share_counts=CASE WHEN pilot_id IS NULL THEN 'off' ELSE ?3 END,
                new_repositories=coalesce(?5, new_repositories),
                link_questions=coalesce(?6, link_questions),
                version=version+1 WHERE id=1 AND version=?4",
                params![
                    change.continue_with.0.as_str(),
                    change.team_features.0.as_str(),
                    change.share_counts.0.as_str(),
                    change.seen_version,
                    change.new_repositories.as_ref().map(|w| w.0.as_str()),
                    change.link_questions.as_ref().map(|w| w.0.as_str()),
                ],
            )?;
            // Turned off: counts made while it was on are not sent.
            crate::pilot::drop_unsent_counts(tx)?;
            let current = read(tx)?;
            if n == 1 {
                Ok(Ok(current))
            } else {
                Ok(Err(Box::new(api::ErrorBody::from_refusal(
                    &Refusal::new(Code::Stale),
                    Some(api::Current::MachineSettings(current)),
                ))))
            }
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::*;
    #[test]
    fn a_stale_settings_change_gets_409_with_the_current_row() {
        let mut s = store();
        let first = s.settings(T0).unwrap();
        assert_eq!(first.share_counts.known(), Some(ShareCounts::Off));
        let mut change = MachineSettingsChange {
            seen_version: first.version,
            continue_with: ContinueWith::Codex.into(),
            team_features: TeamFeatures::Off.into(),
            share_counts: ShareCounts::Off.into(),
            new_repositories: None,
            link_questions: None,
        };
        let saved = s.change_settings(&change, T0).unwrap().unwrap();
        change.share_counts = ShareCounts::On.into();
        let err = s.change_settings(&change, T0).unwrap().unwrap_err();
        assert_eq!(err.http_status(), 409);
        assert_eq!(
            err.current,
            Some(api::Current::MachineSettings(saved.clone()))
        );
        assert_eq!(s.settings(T0).unwrap(), saved);
    }

    #[test]
    fn where_new_repositories_go_is_kept_and_left_alone_when_not_given() {
        let mut s = store();
        let first = s.settings(T0).unwrap();
        assert_eq!(
            first.new_repositories.and_then(|w| w.known()),
            Some(NewRepositories::Cloud)
        );
        let mut change = MachineSettingsChange {
            seen_version: first.version,
            continue_with: ContinueWith::Ask.into(),
            team_features: TeamFeatures::Off.into(),
            share_counts: ShareCounts::Off.into(),
            new_repositories: Some(NewRepositories::Machine.into()),
            link_questions: None,
        };
        let saved = s.change_settings(&change, T0).unwrap().unwrap();
        assert_eq!(s.new_repositories(T0).unwrap(), NewRepositories::Machine);
        change.seen_version = saved.version;
        change.new_repositories = None;
        s.change_settings(&change, T0).unwrap().unwrap();
        assert_eq!(s.new_repositories(T0).unwrap(), NewRepositories::Machine);
    }

    #[test]
    fn the_questions_are_on_until_turned_off_and_left_alone_when_not_given() {
        let mut s = store();
        let asks = |v: &MachineSettings| v.link_questions.as_ref().and_then(|w| w.known());
        let first = s.settings(T0).unwrap();
        assert_eq!(asks(&first), Some(LinkQuestions::On));
        let mut change = MachineSettingsChange {
            seen_version: first.version,
            continue_with: ContinueWith::Ask.into(),
            team_features: TeamFeatures::Off.into(),
            share_counts: ShareCounts::Off.into(),
            new_repositories: None,
            link_questions: Some(LinkQuestions::Off.into()),
        };
        let saved = s.change_settings(&change, T0).unwrap().unwrap();
        assert_eq!(asks(&saved), Some(LinkQuestions::Off));
        change.seen_version = saved.version;
        change.link_questions = None;
        let saved = s.change_settings(&change, T0).unwrap().unwrap();
        assert_eq!(asks(&saved), Some(LinkQuestions::Off));
    }
}
