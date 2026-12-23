//! The core reads back what hooks left in the spool, so an event counts also when no hook runs
//! again.

use api::Word;
use local_core::daemon::system_now;
use local_core::stored::StoreLocal;
use rules::session::{Agent, HookEvent};
use store::Store;

fn event(kind: HookEvent, seq: i64) -> store::Event {
    store::Event {
        root_key: "path:/work/shop".into(),
        repository_name: "shop".into(),
        agent: Word(Agent::ClaudeCode),
        external_id: "conv-1".into(),
        parent_id: None,
        event: Word(kind),
        reason: None,
        attended: None,
        at: system_now().0,
        seq,
        paths: vec![],
        tool_digests: vec![],
        title: None,
        repeat_key: None,
        ran_shell: false,
        carries_context: false,
        takes_waiting: false,
        transcript_path: None,
        prompt: None,
        folder: None,
        limit_resets_at: None,
        tool: None,
    }
}

/// The last hook of a conversation had no time to find the repository, or to wait for the store.
#[test]
fn the_core_ends_a_session_whose_last_hook_was_out_of_time() {
    let spool = std::env::temp_dir().join(format!("rondun-core-spool-{}", store::new_id()));
    let mut store = Store::open_in_memory().unwrap();
    let start = store.apply_event(&event(HookEvent::Start, 1), system_now());
    let repository = start.unwrap().session.unwrap().repository_id;
    let end = store::spool::Unplaced::new(event(HookEvent::End, 2));
    store::spool::write_unplaced(&spool, &end).unwrap();

    let local = StoreLocal::new(store, system_now);
    let open = || {
        let open = local.with(|s, now| s.open_sessions(&repository, now));
        open.unwrap().len()
    };
    assert_eq!(open(), 1);
    assert!(local.tidy(&spool), "something moved");
    assert_eq!(open(), 0);
    assert_eq!(std::fs::read_dir(&spool).unwrap().count(), 0);
    std::fs::remove_dir_all(&spool).unwrap();
}
