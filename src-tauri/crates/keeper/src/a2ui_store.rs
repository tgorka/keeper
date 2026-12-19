//! The data directory's one A2UI surfaces store (A2UI/AD-12; E02): opened
//! once by [`crate::wire::start`], only in the process holding the data
//! directory's lock and before the wire composes its first runtime, and kept for
//! the process, so every composition that lists the `a2ui` module (each wire
//! toggle recomposes the runtime) is handed the same `Arc`. macOS only, where
//! the wire and the data directory's lock exist; E03 widens the `cfg` when the
//! shell's own IPC needs it.
//!
//! Its backend (A2UI/AD-3, AD-14; E04 story 1) is chosen as it opens, from
//! the device's `a2ui.sync_target` ([`crate::a2ui_sync`]): with none, or one
//! the agents server does not link in time, `LocalSqliteBackend` alone; with
//! one linked, a `SyncularBackend` over that domain's replica, whose run
//! loop follows the replica on the app's async runtime until the replica
//! closes or the app quits ([`stop_for_quit`]). The choice holds for the
//! process: a target changed later, or a replica the agents server closes
//! (a server change, the domain left), takes effect at the next start.
//!
//! Edited by inspection: the shell crate does not build on the Linux dev
//! host, so CI's macOS job is this file's gate.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::Duration;

use keeper_a2ui::{Clock, Store, SyncLink, SyncularBackend, SystemClock};
use tauri::async_runtime::JoinHandle;

static STORE: OnceLock<Arc<Store>> = OnceLock::new();

/// The store's replication, while it runs: the backend (for the last write
/// at quit) and its run loop's task.
static SYNC: Mutex<Option<Running>> = Mutex::new(None);

/// Set once the app quits: the run loop's end is then expected, not a
/// closed link to report, and an opening that finishes after it starts no
/// run loop. Set and read under [`SYNC`]'s lock ([`quit`],
/// [`start_unless_quitting`]).
static QUITTING: AtomicBool = AtomicBool::new(false);

/// How long the quit waits for the rows still in the coalescing window to
/// reach the replica's outbox; what does not is sent by the next start's
/// catch-up.
const QUIT_FLUSH: Duration = Duration::from_secs(2);

struct Running {
    backend: SyncularBackend,
    task: JoinHandle<()>,
}

/// Open `<data dir>/a2ui/a2ui.db` once, on the backend the device's sync
/// target picks. A store that does not open is logged and left out: keeper
/// runs on with no `a2ui` module, never panics. With a target set this
/// waits (bounded, [`crate::a2ui_sync`]) for the agents server to link the
/// target's domain; with none it opens at once.
pub(crate) async fn open(data_dir: PathBuf) {
    if STORE.get().is_some() {
        return;
    }
    let read_dir = data_dir.clone();
    let Ok((settings, stored_server)) = tauri::async_runtime::spawn_blocking(move || {
        (
            crate::a2ui_sync::settings(&read_dir),
            crate::a2ui_sync::stored_server(&read_dir),
        )
    })
    .await
    else {
        tracing::error!("a2ui: the sync settings were not read; agents cannot draw surfaces");
        return;
    };
    let link = crate::a2ui_sync::sync_link(
        &data_dir,
        &settings,
        stored_server.as_deref(),
        crate::hq_ipc::service(),
    )
    .await;
    let opened =
        tauri::async_runtime::spawn_blocking(move || open_in(&STORE, &data_dir, link)).await;
    let backend = match opened {
        Ok(Some(backend)) => backend,
        Ok(None) => {
            if STORE.get().is_some() && settings.target.is_none() {
                tracing::info!(
                    "a2ui: surfaces stay on this device; a sync target set later takes effect at the next start"
                );
            }
            return;
        }
        Err(_) => {
            tracing::error!(
                "a2ui: the surfaces store's opening did not finish; agents cannot draw surfaces"
            );
            return;
        }
    };
    // A quit while the store opened took nothing to stop: no run loop
    // starts after it (Review 3 (Neon), finding 7).
    let started = start_unless_quitting(&SYNC, &QUITTING, || {
        let loop_backend = backend.clone();
        let task = tauri::async_runtime::spawn(async move {
            loop_backend.run().await;
            if !QUITTING.load(Ordering::Acquire) {
                tracing::warn!(
                    "a2ui: the sync target's replica closed; surfaces stay on this device until the next start"
                );
            }
        });
        Running { backend, task }
    });
    if started {
        tracing::info!(
            "a2ui: surfaces sync through the target's domain; a target changed later takes effect at the next start"
        );
    } else {
        tracing::info!(
            "a2ui: the app quits as the store opens; what waits is sent at the next start"
        );
    }
}

/// Run `start` and keep what it answers in `slot`, unless `quitting` is
/// set: checked under `slot`'s lock, where [`quit`] sets it and takes what
/// runs, so a run loop either starts before the quit (and the quit stops
/// it) or never. Answers whether it started.
fn start_unless_quitting<T>(
    slot: &Mutex<Option<T>>,
    quitting: &AtomicBool,
    start: impl FnOnce() -> T,
) -> bool {
    let mut running = slot.lock().unwrap_or_else(PoisonError::into_inner);
    if quitting.load(Ordering::Acquire) {
        return false;
    }
    *running = Some(start());
    true
}

/// Mark the quit and take what runs, under `slot`'s lock.
fn quit<T>(slot: &Mutex<Option<T>>, quitting: &AtomicBool) -> Option<T> {
    let mut running = slot.lock().unwrap_or_else(PoisonError::into_inner);
    quitting.store(true, Ordering::Release);
    running.take()
}

/// [`open`]'s blocking part, into `slot`: the process's [`STORE`], or a
/// test's own slot, so the test holds whatever else the test binary opened.
/// Answers the backend whose run loop the caller starts, when the store
/// opened over a link (and only the first time).
fn open_in(
    slot: &OnceLock<Arc<Store>>,
    data_dir: &Path,
    link: Option<SyncLink>,
) -> Option<SyncularBackend> {
    if slot.get().is_some() {
        return None;
    }
    let clock: Arc<dyn Clock> = Arc::new(SystemClock);
    let linked = link.is_some();
    let composed = match keeper_a2ui::compose(data_dir, Arc::clone(&clock), link) {
        // The target's replica did not take the store (its subscription
        // failed): the store still opens, on this device alone.
        Err(error) if linked => {
            tracing::warn!(%error, "a2ui: the sync target's replica did not take the store; surfaces stay on this device until the next start");
            keeper_a2ui::compose(data_dir, clock, None)
        }
        composed => composed,
    };
    match composed {
        Ok(composed) => {
            if slot.set(composed.store).is_err() {
                // Another opening won; its store, and its replication, stay.
                return None;
            }
            composed.sync
        }
        Err(error) => {
            tracing::error!(%error, "a2ui: the surfaces store did not open; agents cannot draw surfaces");
            None
        }
    }
}

/// The store, when it opened.
pub(crate) fn get() -> Option<Arc<Store>> {
    STORE.get().cloned()
}

/// At quit: stop the run loop and write, within [`QUIT_FLUSH`], every row
/// still waiting in a coalescing window to the replica's outbox. Called
/// once from the app's exit; a store with no replication does nothing.
pub(crate) fn stop_for_quit() {
    let Some(Running { backend, task }) = quit(&SYNC, &QUITTING) else {
        return;
    };
    task.abort();
    let flushed = tauri::async_runtime::block_on(async move {
        tokio::time::timeout(
            QUIT_FLUSH,
            tauri::async_runtime::spawn_blocking(move || backend.flush_all()),
        )
        .await
    });
    match flushed {
        Ok(Ok(Ok(_))) => {}
        Ok(Ok(Err(error))) => {
            tracing::warn!(%error, "a2ui: rows were not written at quit; the next start sends them");
        }
        Ok(Err(_)) => tracing::warn!("a2ui: the last write at quit did not finish"),
        Err(_) => tracing::warn!("a2ui: the last write exceeded the quit bound; exiting anyway"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// E02-REQ-15, E02-REQ-16: the store opens once for the process; a
    /// second `open` (a later wire start) keeps the same `Arc`. The test
    /// uses its own slot, so it holds under plain `cargo test` too, where
    /// another test of this binary may have opened the process's store.
    /// E04-REQ-04: with no link, no replication is started.
    #[test]
    fn the_store_opens_once_for_the_process() {
        let slot = OnceLock::new();
        let first = tempfile::tempdir().expect("dir");
        let second = tempfile::tempdir().expect("dir");
        assert!(open_in(&slot, first.path(), None).is_none(), "local only");
        let kept = slot.get().cloned().expect("the store opened");
        assert!(open_in(&slot, second.path(), None).is_none());
        assert!(Arc::ptr_eq(&kept, slot.get().expect("still open")));
        assert!(first.path().join("a2ui").join("a2ui.db").exists());
        assert!(!second.path().join("a2ui").exists());
    }

    /// Review 3 (Neon), finding 7: a quit while the store opens (it took
    /// nothing to stop) keeps the run loop from starting after it; with no
    /// quit, it starts and the quit takes it.
    #[test]
    fn a_quit_before_the_sync_starts_keeps_it_from_starting() {
        let slot = Mutex::new(None::<u8>);
        let quitting = AtomicBool::new(false);
        assert_eq!(quit(&slot, &quitting), None, "nothing runs yet");
        let mut called = false;
        assert!(!start_unless_quitting(&slot, &quitting, || {
            called = true;
            1
        }));
        assert!(!called, "nothing was spawned");
        assert!(slot.lock().expect("slot").is_none());
        let quitting = AtomicBool::new(false);
        assert!(start_unless_quitting(&slot, &quitting, || 2));
        assert_eq!(quit(&slot, &quitting), Some(2));
    }

    /// E04-REQ-04: with no target stored, the settings name none, so the
    /// store opens on the local backend alone.
    #[test]
    fn no_target_stored_means_local_only() {
        let dir = tempfile::tempdir().expect("dir");
        assert!(crate::a2ui_sync::settings(dir.path()).target.is_none());
        keeper_core::registry::set_setting(
            dir.path(),
            "a2ui.sync_target",
            r#"{"server": "https://hq.example", "domain": "tgdrive"}"#,
        )
        .expect("set the setting");
        let target = crate::a2ui_sync::settings(dir.path())
            .target
            .expect("a target");
        assert_eq!(target.domain, "tgdrive");
    }
}
