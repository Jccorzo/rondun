//! The background process, `rondun core` (plan 01, section 2 and 4): it sends the outbox to
//! the team server, reads the live feed, uploads checkpoints, cleans up, and serves the desktop
//! app and the IDE on a private socket with `api`'s JSON. One core per person, held by a file
//! lock.
//!
//! - [`daemon`]: `rondun core` and `rondun mcp`, on the store in the data folder;
//! - [`config`]: where the team server is, and the machine's token;
//! - [`net`]: the HTTPS client (rustls, the system's trust store, proxies from the environment);
//! - [`backoff`]: when to ask the server again;
//! - [`local`]: what the core needs from the local store, as a trait;
//! - [`sync`]: sending the outbox and reading the feed into the store's copy;
//! - [`run`]: the core's loops: sending and reading, and serving the socket's clients;
//! - [`socket`]: the private socket's protocol, on any byte stream;
//! - [`me_feed`]: the person's live feed, held open for the desktop app;
//! - [`setup_journal`]: the settings writer's journal in the store;
//! - [`local_routes`]: the socket's own routes: the tools' settings files and the repositories;
//! - [`mcp`]: the MCP server's protocol and tools;
//! - [`signin`]: connecting this machine with a code approved in the browser;
//! - [`upload`]: sending a checkpoint encrypted, and opening a teammate's;
//! - [`transfer`]: the checkpoint outbox: each checkpoint saved for a team, uploaded once;
//! - [`files`]: project files: the folder, its history, and the pass that syncs it;
//! - [`stored`]: [`local::Local`] and [`local::LocalApi`] on the real store;
//! - [`memory`]: the same in memory, for tests that need no file.

pub mod backoff;
pub mod cloud_pair;
pub mod cloud_wait;
pub mod codex_trust;
pub mod config;
mod connections;
pub mod continue_work;
pub mod daemon;
pub mod fence;
pub mod files;
pub mod homes;
pub mod join_all;
pub mod ledger;
pub mod local;
pub mod local_routes;
pub mod loops;
pub mod mcp;
pub mod me_feed;
pub mod memory;
pub mod net;
pub mod pilot;
pub mod repo_scan;
pub mod run;
pub mod setup_journal;
pub mod signin;
pub mod socket;
pub mod stored;
pub mod sync;
pub mod transfer;
pub mod upload;
pub mod works;

// Dependency edges of the crate map, used by the code to come.
use tokio as _;

/// How long the core waits before it sends the outbox again, at most (plan 01, 4.4).
pub const MAX_RETRY: rules::Millis = rules::Millis::minutes(5);

#[cfg(test)]
mod tests {
    #[test]
    fn retries_stop_growing_at_five_minutes() {
        assert_eq!(super::MAX_RETRY, rules::Millis(300_000));
    }
}
