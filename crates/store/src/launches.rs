//! Direct launches and older private sockets. A socket names a launch. A caller cannot select another
//! repository or bind an existing session by supplying its external id.
use crate::{Result, Store, sessions, takeovers};
use api::local::FenceHook;
use rules::{
    ClosedList, Code, Millis, Refusal,
    launch::{LaunchMove, LaunchState, launch_step},
    session::{Agent, HookEvent},
};
use rusqlite::{Transaction, params};

#[derive(Clone, Debug)]
pub struct Launch {
    pub id: String,
    pub takeover: String,
    pub agent: Agent,
    pub folder: String,
    pub fenced: bool,
    pub socket: String,
    pub session: Option<String>,
    pub state: LaunchState,
    pub started_at: Millis,
    pub first_tool_at: Option<Millis>,
}

fn denied() -> crate::StoreError {
    Refusal::new(Code::NotAllowed).into()
}

fn get(tx: &Transaction<'_>, id: &str) -> Result<Launch> {
    get_filtered(tx, id, true)
}

fn get_any(tx: &Transaction<'_>, id: &str) -> Result<Launch> {
    get_filtered(tx, id, false)
}

fn get_filtered(tx: &Transaction<'_>, id: &str, fenced_only: bool) -> Result<Launch> {
    let sql = if fenced_only {
        "SELECT takeover_id,agent,folder,fenced,socket,session_id,state,started_at,first_tool_at FROM launches WHERE id=?1 AND fenced=1"
    } else {
        "SELECT takeover_id,agent,folder,fenced,socket,session_id,state,started_at,first_tool_at FROM launches WHERE id=?1"
    };
    let mut q = tx.prepare(sql)?;
    let mut rows = q.query([id])?;
    let row = rows.next()?.ok_or_else(denied)?;
    Ok(Launch {
        id: id.into(),
        takeover: row.get(0)?,
        agent: row.get::<_, String>(1)?.parse()?,
        folder: row.get(2)?,
        fenced: row.get::<_, i64>(3)? != 0,
        socket: row.get(4)?,
        session: row.get(5)?,
        state: row.get::<_, String>(6)?.parse()?,
        started_at: Millis(row.get(7)?),
        first_tool_at: row.get::<_, Option<i64>>(8)?.map(Millis),
    })
}

/// Normal hooks and older private sockets both apply their events through sessions.
pub(crate) fn note_session_event(
    tx: &Transaction<'_>,
    session: &str,
    event: HookEvent,
    at: Millis,
) -> Result<()> {
    match event {
        HookEvent::AfterTools => {
            tx.execute(
                "UPDATE launches SET first_tool_at=?1 WHERE session_id=?2 AND state='running'
                AND first_tool_at IS NULL",
                params![at.0, session],
            )?;
        }
        HookEvent::End => {
            let next = launch_step(LaunchState::Running, LaunchMove::End)?;
            tx.execute(
                "UPDATE launches SET state=?1,ended_at=?2 WHERE session_id=?3
                AND state='running'",
                params![next.as_str(), at.0, session],
            )?;
        }
        _ => {}
    }
    Ok(())
}
impl Store {
    pub fn prepare_launch(
        &mut self,
        id: &str,
        takeover: &str,
        agent: Agent,
        folder: &str,
        socket: &str,
        now: Millis,
    ) -> Result<Launch> {
        self.write(now, |tx| {
            if !api::is_uuid(id) {
                return Err(Refusal::new(Code::BadInput).into());
            }
            let n = tx.execute(
                "INSERT INTO launches (id,takeover_id,agent,folder,fenced,state,socket,started_at)
                SELECT ?1,id,?2,?3,1,'preparing',?4,?5 FROM takeovers
                WHERE id=?6 AND state='offered' AND offered_until>?5
                ON CONFLICT(takeover_id) WHERE state!='ended' DO NOTHING",
                params![id, agent.as_str(), folder, socket, now.0, takeover],
            )?;
            if n != 1 {
                return Err(Refusal::new(Code::WrongState).into());
            }
            get(tx, id)
        })
    }

    /// Prepares a direct (non-fenced) launch whose tool runs with its own sandbox and reports
    /// back through normal hooks with `RONDUN_TAKEOVER`.
    pub fn prepare_direct_launch(
        &mut self,
        id: &str,
        takeover: &str,
        agent: Agent,
        folder: &str,
        now: Millis,
    ) -> Result<Launch> {
        self.write(now, |tx| {
            if !api::is_uuid(id) {
                return Err(Refusal::new(Code::BadInput).into());
            }
            let n = tx.execute(
                "INSERT INTO launches (id,takeover_id,agent,folder,fenced,state,socket,started_at)
                SELECT ?1,id,?2,?3,0,'preparing','',?4 FROM takeovers
                WHERE id=?5 AND state='offered' AND offered_until>?4
                ON CONFLICT(takeover_id) WHERE state!='ended' DO NOTHING",
                params![id, agent.as_str(), folder, now.0, takeover],
            )?;
            if n != 1 {
                return Err(Refusal::new(Code::WrongState).into());
            }
            get_any(tx, id)
        })
    }

    pub fn move_launch(&mut self, id: &str, action: LaunchMove, now: Millis) -> Result<Launch> {
        self.write(now, |tx| {
            let old = get_any(tx, id)?.state;
            let next = launch_step(old, action)?;
            if tx.execute(
                "UPDATE launches SET state=?1, ended_at=?2 WHERE id=?3 AND state=?4",
                params![
                    next.as_str(),
                    (next == LaunchState::Ended).then_some(now.0),
                    id,
                    old.as_str()
                ],
            )? != 1
            {
                return Err(denied());
            }
            get_any(tx, id)
        })
    }

    pub fn launch(&mut self, id: &str, now: Millis) -> Result<Launch> {
        self.read(now, |tx| get_any(tx, id))
    }

    /// Marks any legacy `fenced=1` launches still open from earlier versions as ended so
    /// upgraded cores never reuse stale `sandbox-exec` launch scripts or sockets.
    pub fn end_stale_fenced_launches(&mut self, now: Millis) -> Result<usize> {
        self.write(now, |tx| {
            let n = tx.execute(
                "UPDATE launches SET state='ended', ended_at=?1 WHERE fenced=1 AND state!='ended'",
                params![now.0],
            )?;
            Ok(n)
        })
    }

    pub fn running_launches(&mut self, now: Millis) -> Result<Vec<Launch>> {
        self.read(now, |tx| {
            let mut q = tx.prepare("SELECT id FROM launches WHERE state='running' AND fenced=1")?;
            q.query_map([], |r| r.get::<_, String>(0))?
                .map(|id| get(tx, &id?))
                .collect()
        })
    }

    /// An active (`preparing` or `running`) launch for a takeover from `from_session`, if one
    /// already exists.
    pub fn active_launch_for_session(
        &mut self,
        from_session: &str,
        now: Millis,
    ) -> Result<Option<Launch>> {
        self.read(now, |tx| {
            let mut q = tx.prepare(
                "SELECT l.id FROM launches l
                 JOIN takeovers t ON t.id = l.takeover_id
                 WHERE t.from_session = ?1 AND l.state != 'ended'
                 ORDER BY l.started_at DESC LIMIT 1",
            )?;
            let mut rows = q.query([from_session])?;
            match rows.next()? {
                Some(r) => Ok(Some(get_any(tx, &r.get::<_, String>(0)?)?)),
                None => Ok(None),
            }
        })
    }

    /// The first start, session binding and takeover acceptance commit together.
    pub fn fenced_event(
        &mut self,
        id: &str,
        hook: &FenceHook,
        from_seq: Option<i64>,
        now: Millis,
    ) -> Result<sessions::EventAnswer> {
        self.write(now,|tx|{
            let launch=get(tx,id)?;
            if launch.state!=LaunchState::Running || launch.agent!=hook.agent.0 || hook.external_id.is_empty(){
                return Err(denied());
            }
            let (repo,name,key):(String,String,String)=tx.query_row(
                "SELECT r.id,r.name,r.root_key FROM repositories r JOIN items i ON i.repository_id=r.id
                JOIN takeovers t ON t.item_id=i.id WHERE t.id=?1",[&launch.takeover],
                |r|Ok((r.get(0)?,r.get(1)?,r.get(2)?)))?;
            let mut seq=now.0.saturating_mul(1_000_000);
            if let Some(bound)=&launch.session {
                let session=sessions::get(tx,bound)?;
                if session.external_id!=hook.external_id || !session.state.is_open(){return Err(denied());}
                seq=seq.max(session.last_event_seq.saturating_add(1));
            } else if hook.event.0!=HookEvent::Start || tx.query_row(
                "SELECT EXISTS(SELECT 1 FROM sessions WHERE repository_id=?1 AND agent=?2 AND external_id=?3)",
                params![repo,launch.agent.as_str(),hook.external_id],|r|r.get::<_,bool>(0))? {
                return Err(denied());
            }
            let event=sessions::Event{
                root_key:key,repository_name:name,agent:hook.agent,external_id:hook.external_id.clone(),
                parent_id:None,event:hook.event,reason:hook.reason,attended:hook.attended,at:now.0,seq,
                paths:hook.paths.clone(),tool_digests:Vec::new(),title:hook.title.clone(),repeat_key:hook.repeat_key.as_ref().map(|k|format!("{id}:{k}")),
                ran_shell:hook.ran_shell,carries_context:hook.carries_context,takes_waiting:hook.carries_context&&hook.event.0!=HookEvent::BeforeEdit,
                transcript_path:None,
                prompt:hook.prompt.clone(),folder:Some(launch.folder),
                limit_resets_at: None,
                tool: None,
            };
            let mut answer=sessions::apply(tx,&event,now)?;
            let Some(s)=answer.session.as_ref() else {
                if launch.session.is_some() && answer.outcome==sessions::EventOutcome::Repeated && hook.event.0!=HookEvent::BeforeEdit { return Ok(answer); }
                return Err(denied());
            };
            if let Some(bound)=&launch.session{
                if s.id!=*bound {return Err(denied());}
            }else{
                if tx.execute("UPDATE launches SET session_id=?1 WHERE id=?2 AND state='running' AND session_id IS NULL",params![s.id,id])?!=1{return Err(denied());}
                answer.item=Some(takeovers::accept_in(tx,&launch.takeover,&s.id,from_seq,None,false,now)?.item_id);
            }
            Ok(answer)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::*;
    use rules::takeover::TakeoverReason;

    #[test]
    fn direct_launch_records_the_first_tool_once_and_ends_with_the_session() {
        let mut db = store();
        let (old, new, item) = crate::takeovers::tests::setup(&mut db);
        let t = db
            .offer_takeover(&item, &old, TakeoverReason::Person, T0)
            .unwrap();
        let launch = db
            .prepare_direct_launch(&crate::new_id(), &t.id, Agent::Codex, "work", T0)
            .unwrap();
        db.move_launch(&launch.id, LaunchMove::Start, T0).unwrap();
        db.accept_takeover(&t.id, &new, None, T0).unwrap();
        let mut event = crate::sessions::tests::event(HookEvent::AfterTools, 5);
        event.agent = Agent::Codex.into();
        event.external_id = "new".into();
        for i in 1..=2 {
            event.seq += 1;
            event.at = T0.0 + i * 1000;
            db.apply_event(&event, T0 + Millis(i * 1000)).unwrap();
        }
        let first: Option<i64> = db
            .conn()
            .query_row("SELECT first_tool_at FROM launches", [], |r| r.get(0))
            .unwrap();
        assert_eq!(first, Some(T0.0 + 1000));
        event.event = HookEvent::End.into();
        event.seq += 1;
        db.apply_event(&event, T0 + Millis(3000)).unwrap();
        assert_eq!(
            db.launch(&launch.id, T0 + Millis(3000)).unwrap().state,
            LaunchState::Ended
        );
    }
    #[test]
    fn the_fence_socket_applies_only_its_own_session() {
        let mut store = store();
        let (old, other, item) = crate::takeovers::tests::setup(&mut store);
        let offer = store
            .offer_takeover(&item, &old, TakeoverReason::Person, T0)
            .unwrap();
        let launch = store
            .prepare_launch(
                &crate::new_id(),
                &offer.id,
                Agent::Codex,
                "work",
                "private",
                T0,
            )
            .unwrap();
        let mut e = FenceHook {
            agent: Agent::Codex.into(),
            external_id: "new".into(),
            event: HookEvent::Start.into(),
            reason: None,
            attended: None,
            paths: vec![],
            title: None,
            repeat_key: None,
            ran_shell: false,
            carries_context: true,
            gives_messages: None,
            prompt: None,
        };
        assert!(store.fenced_event(&launch.id, &e, None, T0).is_err());
        store
            .move_launch(&launch.id, LaunchMove::Start, T0)
            .unwrap();
        assert!(store.fenced_event(&launch.id, &e, None, T0).is_err());
        e.external_id = "own".into();
        let own = store
            .fenced_event(&launch.id, &e, None, T0)
            .unwrap()
            .session
            .unwrap();
        assert_ne!(own.id, other);
        assert_eq!(
            store.takeover(&offer.id, T0).unwrap().to_session.as_deref(),
            Some(own.id.as_str())
        );
        e.external_id = "wrong".into();
        assert_eq!(
            store
                .fenced_event(&launch.id, &e, None, T0)
                .unwrap_err()
                .code(),
            Some(Code::NotAllowed)
        );
        e.external_id = "own".into();
        e.event = HookEvent::AfterTools.into();
        store.fenced_event(&launch.id, &e, None, T0).unwrap();
        store
            .fenced_event(&launch.id, &e, None, T0 + Millis::SECOND)
            .unwrap();
        let first: i64 = store
            .conn()
            .query_row("SELECT first_tool_at FROM launches", [], |r| r.get(0))
            .unwrap();
        assert_eq!(first, T0.0);
        store.move_launch(&launch.id, LaunchMove::End, T0).unwrap();
        assert!(store.fenced_event(&launch.id, &e, None, T0).is_err());
    }
}
