//! The data directory's one A2UI surfaces store (A2UI/AD-12; E02, E03,
//! E04 story 1), opened once per process and kept for it, so every
//! composition of the app's core (`keeper_daemon::Core`, KD/AD-1) that lists
//! the `a2ui` module reaches the same store through [`slot`]
//! (`A2uiModule::opening`): the start's (in `run()` before any window, so
//! the `a2ui` panel kind is listed and the webview's `core_call` /
//! `core_watch` reach the store once it opens), each switch-on's (the
//! socket's and, from then on, the shell's), and Settings' transient ones.
//! The desktop only: iOS and Android link no A2UI crate.
//!
//! Who opens it, and when ([`will_open`]): only the process holding the
//! data directory's lock, at the top of the holder's task
//! (`crate::wire::start`), before the wire's first composition. macOS takes
//! the lock in `run()`; Linux at the head of that task, after the
//! single-instance plugin has ended a second launch, so a second keeper the
//! plugin did not end (no usable session bus) never opens `a2ui.db` beside
//! the first: it marks the opening settled with no store ([`none_opens`]).
//! The opening never blocks the start: a command that needs the store waits
//! for it ([`opened`]), bounded.
//!
//! Its backend (A2UI/AD-3, AD-14; E04 story 1) is chosen as it opens, from
//! the device's `a2ui.sync_target` ([`crate::a2ui_sync`]): with none, or one
//! the agents server does not link in time, `LocalSqliteBackend` alone;
//! with one linked, a `SyncularBackend` over that domain's replica, whose
//! run loop follows the replica on the app's async runtime until the
//! replica closes or the app quits ([`stop_for_quit`]). The choice holds for
//! the process: a target changed later, or a replica the agents server
//! closes (a server change, the domain left), takes effect at the next
//! start.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock, Mutex, OnceLock, PoisonError};
use std::time::Duration;

use keeper_a2ui::{Clock, Store, SyncLink, SyncularBackend, SystemClock};
use tauri::async_runtime::JoinHandle;

static STORE: OnceLock<Arc<Store>> = OnceLock::new();

/// `true` once an [`open`] has finished, whether the store opened or not:
/// what [`opened`] waits for.
static SETTLED: LazyLock<tokio::sync::watch::Sender<bool>> =
    LazyLock::new(|| tokio::sync::watch::Sender::new(false));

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

/// Said once a store opened with no replication.
const LOCAL_ONLY: &str =
    "a2ui: surfaces stay on this device; a sync target set later takes effect at the next start";

struct Running {
    backend: SyncularBackend,
    task: JoinHandle<()>,
}

/// Marks [`SETTLED`] when dropped, so every way out of [`open`] marks it.
struct Settles;

impl Drop for Settles {
    fn drop(&mut self) {
        settle();
    }
}

/// Set once this process tried to open the store and has none: it will not
/// try again, so the `a2ui` module answers non-retryable `UNAVAILABLE`
/// (`keeper_a2ui::FAILED_REASON`) instead of "not open yet". A process that is
/// not to open one ([`none_opens`]) has not failed.
static FAILED: AtomicBool = AtomicBool::new(false);

/// Mark the opening settled, and failed when it left no store.
fn settle() {
    if STORE.get().is_none() {
        FAILED.store(true, Ordering::Release);
    }
    SETTLED.send_replace(true);
}

/// Whether this process may open the store, asked when the registry
/// composes in `run()`: on macOS only the holder of the data directory's
/// lock (`lock_holder` is `None` exactly then; a process that cannot ask for
/// the lock opens no store), on Linux always, since its lock is asked for
/// only later, in `setup`'s task. A Linux keeper refused the lock then marks
/// the opening settled with no store ([`none_opens`]), so its commands
/// answer `UNAVAILABLE` at once.
pub(crate) fn will_open() -> bool {
    #[cfg(target_os = "macos")]
    {
        crate::wire::lock_holder().is_none()
    }
    #[cfg(not(target_os = "macos"))]
    {
        true
    }
}

/// The slot the store is kept in and the flag set when its opening
/// settled without one, for the core's `a2ui` module
/// (`A2uiModule::opening(..).with_failure(..)`).
pub(crate) fn slot() -> keeper_daemon::A2uiSlot {
    keeper_daemon::A2uiSlot {
        store: &STORE,
        failed: &FAILED,
    }
}

/// Open `<data dir>/a2ui/a2ui.db` once, on the backend the device's sync
/// target picks. Only the holder of the data directory's lock calls it
/// (`crate::wire::start`). A store that does not open is
/// logged and left out: keeper runs on with no store, never panics. With a
/// target set this waits (bounded, [`crate::a2ui_sync`]) for the agents
/// server to link the target's domain; with none it opens at once.
pub(crate) async fn open(data_dir: PathBuf) {
    let _settles = Settles;
    if STORE.get().is_some() {
        return;
    }
    let Some((link, target_set)) = sync_link(&data_dir).await else {
        return;
    };
    let opened =
        tauri::async_runtime::spawn_blocking(move || open_in(&STORE, &data_dir, link)).await;
    let backend = match opened {
        Ok(Some(backend)) => backend,
        Ok(None) => {
            if STORE.get().is_some() && !target_set {
                tracing::info!("{LOCAL_ONLY}");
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

/// The link the device's sync target picks and whether a target is set,
/// or `None` when the settings could not be read (nothing opens).
async fn sync_link(data_dir: &Path) -> Option<(Option<SyncLink>, bool)> {
    let read_dir = data_dir.to_path_buf();
    let state = crate::wire::state();
    let read_state = state.clone();
    let Ok((settings, stored_server)) = tauri::async_runtime::spawn_blocking(move || {
        (
            crate::a2ui_sync::settings(read_state.as_ref()),
            crate::a2ui_sync::stored_server(&read_dir),
        )
    })
    .await
    else {
        tracing::error!("a2ui: the sync settings were not read; agents cannot draw surfaces");
        return None;
    };
    let link = crate::a2ui_sync::sync_link(
        state,
        &settings,
        stored_server.as_deref(),
        crate::hq_ipc::service(),
    )
    .await;
    Some((link, settings.target.is_some()))
}

/// Mark the opening settled with no store: this process does not hold the
/// data directory's lock and will never open one, so [`opened`] answers
/// `None` at once instead of waiting out its bound. No store failed: another
/// keeper has it open, and this one's window says of it nothing.
pub(crate) fn none_opens() {
    SETTLED.send_replace(true);
}

/// The store, once its opening has finished: at once when it is open,
/// else after waiting up to `wait` for [`open`] to settle. `None` when it
/// did not open, or no opening finished in time (or none will: a process
/// that does not hold the lock, a data directory that did not resolve).
pub(crate) async fn opened(wait: Duration) -> Option<Arc<Store>> {
    if let Some(store) = get() {
        return Some(store);
    }
    let mut settled = SETTLED.subscribe();
    let _ = tokio::time::timeout(wait, settled.wait_for(|done| *done)).await;
    get()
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
    let owner = keeper_daemon::typed_owner_provider(crate::hq_ipc::service, crate::hq_ipc::started);
    let linked = link.is_some();
    let composed = match keeper_a2ui::compose_with_owner(
        data_dir,
        Arc::clone(&clock),
        link,
        Arc::clone(&owner),
    ) {
        // The target's replica did not take the store (its subscription
        // failed): the store still opens, on this device alone.
        Err(error) if linked => {
            tracing::warn!(%error, "a2ui: the sync target's replica did not take the store; surfaces stay on this device until the next start");
            keeper_a2ui::compose_with_owner(data_dir, clock, None, owner)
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
            crate::quitting::left(QUIT_FLUSH),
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

    /// `wire/state.db` in `dir`, opened under its lock (kept for the
    /// test), as the embedded app's holder task opens it.
    fn state_in(dir: &Path) -> crate::a2ui_sync::State {
        let lock = keeper_wire_api::DataLock::acquire(dir, "a2ui test").expect("the lock");
        let lock: &'static keeper_wire_api::DataLock = Box::leak(Box::new(lock));
        Arc::new(keeper_daemon::state::StateStore::open(lock).expect("the session state"))
    }

    /// E04-REQ-04, E02-REQ-34: the settings read: with no target stored
    /// they name none; with one stored they name it (macOS and Linux). Since
    /// E02 S3 from `wire/state.db`, migrated once from `keeper.db`.
    #[test]
    fn no_target_stored_means_local_only() {
        let dir = tempfile::tempdir().expect("dir");
        assert!(crate::a2ui_sync::settings(None).target.is_none());
        keeper_core::registry::set_setting(
            dir.path(),
            "a2ui.sync_target",
            r#"{"server": "https://hq.example", "domain": "tgdrive"}"#,
        )
        .expect("set the setting");
        let state = state_in(dir.path());
        let target = crate::a2ui_sync::settings(Some(&state))
            .target
            .expect("a target, migrated");
        assert_eq!(target.domain, "tgdrive");
        state.remove("a2ui.sync_target").expect("cleared");
        assert!(crate::a2ui_sync::settings(Some(&state)).target.is_none());
    }

    /// E02-REQ-34: the store reads its sync target through [`sync_link`] on
    /// Linux too, from the process's `wire/state.db`: a stored target with
    /// no agents server started links nothing, and is reported as set.
    /// (The process's slot: nextest runs each test in its own process.)
    #[tokio::test]
    async fn a_stored_target_is_read_through_the_sync_link() {
        let dir = tempfile::tempdir().expect("dir");
        let state = state_in(dir.path());
        state
            .set(
                "a2ui.sync_target",
                r#"{"server": "https://hq.example", "domain": "tgdrive"}"#,
            )
            .expect("set the setting");
        assert!(crate::wire::STATE.set(state).is_ok(), "the process's slot");
        let Some((link, target_set)) = sync_link(dir.path()).await else {
            panic!("the settings were read");
        };
        assert!(link.is_none(), "no agents server runs here");
        assert!(target_set);
    }
}
