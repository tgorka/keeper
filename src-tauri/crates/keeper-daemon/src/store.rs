//! The one place `keeperd`'s composition says it opens a store (E02-REQ-03):
//! every open of `wire/state.db`, of the ledger and of `keeper.db` (the
//! one-time migration's read) passes [`opened`] first.
//!
//! A debug build with `KEEPER_DAEMON_STORE_LOG=<file>` appends the store's
//! name to that file, one line per open, so a test of the real process can
//! tell what it opened, and when; a release build has no such seam.

/// The debug build's variable naming the store-open log.
pub const STORE_LOG_VAR: &str = "KEEPER_DAEMON_STORE_LOG";

/// `name` (a path under the data directory, e.g. `wire/state.db`) is about
/// to be opened.
pub fn opened(name: &str) {
    tracing::debug!(target: "keeper::daemon", store = name, "store opened");
    #[cfg(debug_assertions)]
    if let Some(path) = std::env::var_os(STORE_LOG_VAR) {
        use std::io::Write as _;
        let appended = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&path)
            .and_then(|mut file| writeln!(file, "{name}"));
        if let Err(error) = appended {
            tracing::warn!(%error, "the store-open log could not be written");
        }
    }
}
