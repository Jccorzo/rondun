//! What a tool's hook gets on stdin: one JSON object.
//!
//! Copied from hushrun's `crates/hushrun/src/cmd/hook_input.rs` at commit
//! `827d2ba0897d02274ecc5004fbd7d00774c2e1d8`, under hushrun's MIT licence (see
//! THIRD-PARTY-NOTICES.md). Changed here: it returns the bytes for `adapters` to read, not two
//! fields; the cap is 8 MiB, because a `Write` event carries the whole file; and the wait is a
//! parameter, so the hook can share one time budget between reading and recording.
//!
//! It is read at most [`MOST_READ`] bytes deep and for at most the wait given; a terminal isn't
//! read at all. What is past the cap is read and dropped in the background, so a writer with a
//! large payload never blocks on a full pipe. The payload holds the person's prompt: it is
//! never logged, stored or printed.

use std::io::{IsTerminal as _, Read as _};
use std::time::Duration;

/// The most bytes of stdin that are read: past it, the payload is dropped whole.
pub const MOST_READ: u64 = 8 << 20;

/// Reads the hook's payload on stdin, as the module says. `None` when there is none in time, or
/// it is too large.
pub fn read(wait: Duration) -> Option<Vec<u8>> {
    if std::io::stdin().is_terminal() {
        return None;
    }
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut stdin = std::io::stdin().lock();
        let mut bytes = Vec::new();
        let read = (&mut stdin).take(MOST_READ + 1).read_to_end(&mut bytes);
        let input = (read.is_ok() && bytes.len() as u64 <= MOST_READ).then_some(bytes);
        let _ = tx.send(input);
        // The rest is dropped unread, so the writer never waits on a full pipe.
        let _ = std::io::copy(&mut stdin, &mut std::io::sink());
    });
    rx.recv_timeout(wait).ok().flatten()
}
