//! Fence checks belong to one tool version and one OS build.
use crate::{Result, Store};
use rules::{
    ClosedList, Millis,
    fence::{FenceRefusal, FenceSupport, Os, ProbeResult},
    session::Agent,
};
use rusqlite::params;

#[derive(Debug, Clone)]
pub struct Probe {
    pub agent: Agent,
    pub version: String,
    pub system: String,
    pub checked_at: Millis,
    pub result: std::result::Result<(), FenceRefusal>,
}

impl Probe {
    pub fn as_result(&self) -> ProbeResult<'_> {
        let os = if let Some(build) = self.system.strip_prefix("macos:") {
            Os::MacOs(build)
        } else if let Some(build) = self.system.strip_prefix("linux:") {
            Os::Linux(build)
        } else {
            Os::Windows
        };
        ProbeResult {
            agent: self.agent,
            os,
            tool_version: &self.version,
            checked_at: self.checked_at,
            result: self.result,
        }
    }
}

impl Store {
    pub fn record_probe(&mut self, p: &Probe) -> Result<bool> {
        self.write(p.checked_at, |tx| {
            let support = if p.result.is_ok() {
                FenceSupport::Fenced
            } else {
                FenceSupport::Refused
            };
            Ok(tx.execute(
                "INSERT INTO fence_probes(agent,tool_version,os,result,refusal,checked_at)
                VALUES (?1,?2,?3,?4,?5,?6) ON CONFLICT(agent) DO UPDATE SET
                tool_version=excluded.tool_version, os=excluded.os, result=excluded.result,
                refusal=excluded.refusal, checked_at=excluded.checked_at
                WHERE excluded.checked_at > fence_probes.checked_at",
                params![
                    p.agent.as_str(),
                    p.version,
                    p.system,
                    support.as_str(),
                    p.result.err().map(|r| r.as_str()),
                    p.checked_at.0
                ],
            )? == 1)
        })
    }
    pub fn probe(&mut self, agent: Agent, now: Millis) -> Result<Option<Probe>> {
        self.read(now, |tx| {
            let mut stmt = tx.prepare(
                "SELECT tool_version,os,refusal,checked_at FROM fence_probes WHERE agent=?1",
            )?;
            let mut rows = stmt.query([agent.as_str()])?;
            let Some(r) = rows.next()? else {
                return Ok(None);
            };
            let refusal: Option<String> = r.get(2)?;
            Ok(Some(Probe {
                agent,
                version: r.get(0)?,
                system: r.get(1)?,
                checked_at: Millis(r.get(3)?),
                result: match refusal {
                    None => Ok(()),
                    Some(reason) => Err(reason.parse()?),
                },
            }))
        })
    }
}
#[test]
fn a_slower_probe_cannot_overwrite_a_newer_one() {
    let mut s = crate::test_support::store();
    let mut p = Probe {
        agent: Agent::Codex,
        version: "1".into(),
        system: "macos:1".into(),
        checked_at: Millis(222),
        result: Err(FenceRefusal::ProbeFailed),
    };
    assert!(s.record_probe(&p).unwrap());
    p.checked_at = Millis(221);
    p.result = Ok(());
    assert!(!s.record_probe(&p).unwrap());
    assert_eq!(
        s.probe(p.agent, Millis(223)).unwrap().unwrap().result,
        Err(FenceRefusal::ProbeFailed)
    );
}
