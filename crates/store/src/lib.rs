//! The local store: one SQLite file per person and machine (plan 01, section 2 "Storage").
//!
//! Tables mirror the server's, with whole numbers for times and without people and teams. The
//! derived states are SQLite views built from `rules::sql` at migration time, never written
//! twice. Each hook event is one short transaction that takes the write lock first
//! (`BEGIN IMMEDIATE`); if the lock isn't free in 500 ms, the event goes to `spool/`.

/// The store's file name inside the data folder.
pub const FILE_NAME: &str = "local.db";

#[cfg(test)]
mod tests {
    #[test]
    fn sqlite_is_bundled() {
        assert!(rusqlite::version_number() >= 3_045_000);
    }
}
