//! The entry points the `rondun` command calls: `rondun core` and `rondun mcp`.
//! Each opens the store in the data folder and runs until it is told to stop.

use crate::config;
use crate::local_routes::{LocalRoutes, Setup};
use crate::mcp::{Mcp, serve as serve_mcp};
use crate::net::NetConfig;
use crate::run::Core;
use crate::stored::StoreLocal;
use platform::{CoreLock, Folders};
use rules::Millis;
use std::sync::Arc;
use std::time::Duration;

/// How often the core reads the spool back and tidies the claims (plan 01, section 2).
pub const TIDY_EVERY: Duration = Duration::from_secs(30);

/// The machine's clock, in milliseconds since 1970.
pub fn system_now() -> Millis {
    let since = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    Millis(since.as_millis() as i64)
}

fn open_store(folders: &Folders) -> Result<store::Store, String> {
    folders.create().map_err(|e| e.to_string())?;
    store::Store::open(&folders.data().join(store::FILE_NAME)).map_err(|e| e.to_string())
}

/// The store of the one core that runs, put right where only it can: call it with the core's
/// lock held.
fn open_core_store(folders: &Folders) -> Result<store::Store, String> {
    let mut store = open_store(folders)?;
    // A disk copied from another machine gets a new machine id here, before anything is sent.
    let hardware = platform::hardware_id().map_err(|e| e.to_string())?;
    store
        .check_machine(&hardware, system_now())
        .map_err(|e| e.to_string())?;
    // Retire any legacy Seatbelt-fenced launches left open from older versions.
    let _ = store.end_stale_fenced_launches(system_now());
    // An older core may have run until now, beside a newer command.
    let _ = store.read_boards_again_for_links(system_now());
    Ok(store)
}

/// How `rondun core` ended.
#[derive(Debug, PartialEq, Eq)]
pub enum CoreEnd {
    /// Stopped (Ctrl-C, or the system asked).
    Stopped,
    /// Another core of this person is running: nothing to do.
    AlreadyRunning,
}

/// Runs the core until Ctrl-C: the sending loop, the socket, the person's live feed, and the
/// tidy-up.
pub fn run_core(folders: &Folders) -> Result<CoreEnd, String> {
    let Some(lock) = CoreLock::try_acquire(folders).map_err(|e| e.to_string())? else {
        return Ok(CoreEnd::AlreadyRunning);
    };
    let local = Arc::new(StoreLocal::new(open_core_store(folders)?, system_now));
    local.keep_files_in(folders.clone());
    // Project files get their own connection: a pass holds it while it waits on the network.
    let files_store = open_store(folders)?;
    let secrets: Arc<dyn platform::secrets::Secrets + Send + Sync> =
        Arc::from(platform::secrets::system(folders).map_err(|e| e.to_string())?);
    let net = NetConfig::from_env().map_err(|e| e.to_string())?;
    let find = config::find_server(folders.clone(), secrets, &net)?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .map_err(|e| e.to_string())?;
    let spool = folders.spool();
    runtime.block_on(async move {
        let listener = platform::socket::CoreListener::bind(folders.core_address(), &lock)
            .map_err(|e| format!("the core's socket {}: {e}", folders.core_address()))?;
        crate::fence::restart(local.clone(), folders, &lock).map_err(|e| e.to_string())?;
        let routes = LocalRoutes {
            setup: Setup::for_machine(folders).map_err(|e| e.to_string()),
            facts: local.clone(),
            now: system_now,
        };
        let core = Core::serving(local.clone(), find, system_now, Some(Arc::new(routes)));
        let _ = core
            .shelf
            .set(checkpoint::Shelf::new(folders.checkpoints()));
        let _ = core
            .files
            .set(crate::run::FilesCtx::new(files_store, folders.clone()));
        let (stop_tx, stop_rx) = tokio::sync::watch::channel(false);
        let stopped = |mut rx: tokio::sync::watch::Receiver<bool>| async move {
            let _ = rx.wait_for(|s| *s).await;
        };
        let sync = tokio::spawn(core.clone().sync_loop(stopped(stop_rx.clone())));
        let serve = tokio::spawn(core.clone().serve_loop(listener, stopped(stop_rx.clone())));
        let me_feed = tokio::spawn(core.clone().me_feed_loop(stopped(stop_rx.clone())));
        let tidy_local = local.clone();
        let poke = core.poke.clone();
        let mut tidy_stop = stop_rx.clone();
        // The pilot's counts go to the product's server, not the team's: no sign-in.
        let pilot = crate::pilot::server(&net);
        let tidy = tokio::spawn(async move {
            loop {
                // What hooks spooled while the store was busy, and claims whose lease ran out.
                let moved = tidy_local.tidy(&spool);
                if moved {
                    poke.notify_one();
                }
                if let Some(p) = &pilot {
                    crate::pilot::send(&tidy_local, p).await;
                }
                tokio::select! {
                    _ = tidy_stop.wait_for(|s| *s) => return,
                    () = tokio::time::sleep(TIDY_EVERY) => {}
                }
            }
        });
        let _ = tokio::signal::ctrl_c().await;
        let _ = stop_tx.send(true);
        let _ = tokio::join!(sync, serve, tidy, me_feed);
        drop(lock);
        Ok(CoreEnd::Stopped)
    })
}

/// Runs the MCP server on standard input and output until the tool closes it. It answers from
/// the store; the core sends what it writes.
pub fn run_mcp(folders: &Folders) -> Result<(), String> {
    let store = open_store(folders)?;
    let local = StoreLocal::new(store, system_now);
    local.keep_files_in(folders.clone());
    local.in_sandbox(crate::files::cloud::in_sandbox(folders, |name| {
        std::env::var(name).ok()
    }));
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| e.to_string())?;
    runtime.block_on(async {
        let mcp = Mcp {
            api: &local,
            now: system_now,
            new_id: || uuid::Uuid::new_v4().to_string(),
            folder: std::env::current_dir().ok(),
        };
        serve_mcp(tokio::io::stdin(), tokio::io::stdout(), mcp)
            .await
            .map_err(|e| e.to_string())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_core_starts_with_the_boards_that_list_no_links_to_read_again() {
        let root = std::env::temp_dir().join(format!("rondun-start-{}", store::new_id()));
        let vars = platform::Vars {
            rondun_home: Some(root.clone()),
            user_id: Some("test".into()),
            ..Default::default()
        };
        let folders = Folders::resolve(platform::Os::current(), &vars).unwrap();
        let example = api::examples::all()
            .into_iter()
            .find(|e| e.name == "board")
            .expect("an example board");
        let mut board: api::requests::Board = serde_json::from_value(example.json).unwrap();
        board.links = None;
        let shop = store::RepositorySpec {
            root_key: "path:/work/shop".into(),
            name: "shop".into(),
        };
        // An older core saved it, on a store that a newer command had already moved on.
        let mut store = open_store(&folders).unwrap();
        let now = system_now();
        let shop = store.ensure_repository(&shop, now).unwrap().id;
        store.save_copy(&shop, &board, 7, now, now).unwrap();
        drop(store);

        let mut store = open_core_store(&folders).unwrap();
        assert_eq!(store.feed_position(&shop, now).unwrap(), 0);
        drop(store);
        std::fs::remove_dir_all(root).unwrap();
    }
}
