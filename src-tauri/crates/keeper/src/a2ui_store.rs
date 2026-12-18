//! The data directory's one A2UI surfaces store (A2UI/AD-12; E02): opened
//! once by [`crate::wire::start`], only in the process holding the data
//! directory's lock and before the wire composes its first runtime, and kept for
//! the process, so every composition that lists the `a2ui` module (each wire
//! toggle recomposes the runtime) is handed the same `Arc`. macOS only, where
//! the wire exists; E03 widens the `cfg` when the shell's own IPC needs it.
//!
//! Edited by inspection: the shell crate does not build on the Linux dev
//! host, so CI's macOS job is this file's gate.

use std::path::Path;
use std::sync::{Arc, OnceLock};

use keeper_a2ui::{Store, SystemClock};

static STORE: OnceLock<Arc<Store>> = OnceLock::new();

/// Open `<data dir>/a2ui/a2ui.db` once. A store that does not open is logged
/// and left out: keeper runs on with no `a2ui` module, never panics.
pub(crate) fn open(data_dir: &Path) {
    open_in(&STORE, data_dir);
}

/// [`open`] into `slot`: the process's [`STORE`], or a test's own slot, so
/// the test holds whatever else the test binary opened.
fn open_in(slot: &OnceLock<Arc<Store>>, data_dir: &Path) {
    if slot.get().is_some() {
        return;
    }
    match Store::open_local(data_dir, Arc::new(SystemClock)) {
        Ok(store) => {
            let _ = slot.set(Arc::new(store));
        }
        Err(error) => {
            tracing::error!(%error, "a2ui: the surfaces store did not open; agents cannot draw surfaces");
        }
    }
}

/// The store, when it opened.
pub(crate) fn get() -> Option<Arc<Store>> {
    STORE.get().cloned()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// E02-REQ-15, E02-REQ-16: the store opens once for the process; a
    /// second `open` (a later wire start) keeps the same `Arc`. The test
    /// uses its own slot, so it holds under plain `cargo test` too, where
    /// another test of this binary may have opened the process's store.
    #[test]
    fn the_store_opens_once_for_the_process() {
        let slot = OnceLock::new();
        let first = tempfile::tempdir().expect("dir");
        let second = tempfile::tempdir().expect("dir");
        open_in(&slot, first.path());
        let kept = slot.get().cloned().expect("the store opened");
        open_in(&slot, second.path());
        assert!(Arc::ptr_eq(&kept, slot.get().expect("still open")));
        assert!(first.path().join("a2ui").join("a2ui.db").exists());
        assert!(!second.path().join("a2ui").exists());
    }
}
