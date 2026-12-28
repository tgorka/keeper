//! Application state, platform ports (`DesktopPlatform`/`IosPlatform`/`AndroidPlatform`),
//! `DesktopBbctlRunner`, and the single `CoreError -> IpcError` funnel.

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
#[cfg(any(desktop, target_os = "ios"))]
use std::sync::LazyLock;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

use keeper_core::error::{
    AccountError, ArchiveError, AuthError, BackupError, BridgeError, CoreError, InboxError,
    MediaError, NotOpened, PlatformError, RecordingError, SendError, SignalError, TimelineError,
    VerificationError,
};
use keeper_core::platform::Platform;
#[cfg(any(desktop, target_os = "ios"))]
use keeper_core::platform::SecretCache;
use keeper_core::vm::{IpcError, IpcErrorCode, NavState, NotifyTarget, RecordingStatusVm};
use keeper_matrix::account::AccountManager;
use keeper_matrix::auth::BeeperFlowRegistry;
use keeper_notes::NotesError;
use keeper_oidc::oauth::OAuthFlowRegistry;
use keeper_recorder::durability::RecordingDurabilityReader;
use keeper_recorder::{PauseControl, QuietAlarm};

use crate::recording_audio::SessionClock;

/// The build-target [`Recorder`] impl behind the recording IPC commands (Story
/// 16.5). The `Recorder` trait is not object-safe (its async methods are RPITIT),
/// so the concrete type is selected at compile time per target rather than held
/// as a trait object: the desktop recorder spawns `keeper-rec` per round-trip;
/// the phone and tablet one honestly answers [`CoreError::Unsupported`] (the
/// frontend never calls these commands there — the `recording` capability is
/// `false`).
#[cfg(desktop)]
type PlatformRecorder = keeper_recorder::DesktopRecorder;
#[cfg(mobile)]
type PlatformRecorder = keeper_recorder::MobileRecorder;

/// Tauri-managed application state holding the injected platform port and the
/// single-account supervisor.
///
/// Keeps the concrete [`Platform`] behind a trait object so the command layer
/// depends only on the port, never a concrete type (AD-24). The
/// [`AccountManager`] owns the live `Client`/`SyncService` and per-subscription
/// tasks (AD-19).
pub struct AppState {
    pub platform: Arc<dyn Platform>,
    pub accounts: AccountManager,
    /// In-flight Matrix OIDC (OAuth 2.0 / MSC3861) callback registry (Story
    /// 2.2). The deep-link `on_open_url` handler resolves incoming
    /// `dev.tgorka.keeper:/oauth/callback` URLs against it (iOS's sign-in
    /// sheet delivers there too); each `login_oidc` call
    /// registers its pending flow here, and `cancel_oidc` aborts all pending
    /// flows — which is why the organisation account keeps its own.
    pub oauth_flows: Arc<OAuthFlowRegistry>,
    /// In-flight organisation-account sign-ins (Epic 82): iOS's sign-in sheet,
    /// the loopback listener and `keeper://oauth/<id>/…` deep links resolve
    /// here, so cancelling a Matrix sign-in never ends an account's.
    pub account_flows: Arc<OAuthFlowRegistry>,
    /// In-flight Beeper email-code login registry (Story 2.3). Holds the
    /// intermediate login-request id between `beeper_request_code` and
    /// `login_beeper` (keyed by email) so it never crosses IPC; `cancel_beeper`
    /// drops one email's entry. All `api.beeper.com` HTTP is confined to
    /// `keeper-core`.
    pub beeper_flows: Arc<BeeperFlowRegistry>,
    /// Live archive-export jobs (Story 5.5). Maps each `exportId` to its shared
    /// `Arc<AtomicBool>` cancel flag: `export_start` registers a flag before
    /// spawning the blocking job, `export_cancel` sets it, and the job deregisters
    /// itself on any terminal phase. The `AtomicU64` mints monotonic ids.
    pub exports: Arc<ExportRegistry>,
    /// Live `bbctl` self-hosted-bridge runs (Story 6.7). Maps each `sessionId` to
    /// its driver-task abort handle, keyed also by `(accountId, networkId)` so a
    /// second run for the same target replaces the first rather than spawning a
    /// second unsupervised `bbctl run` daemon. `bbctl_run_start` reserves the target,
    /// spawns, and registers the handle atomically under one lock (so a fast-terminating
    /// task can never leave a resident handle); `bbctl_run_cancel` aborts and removes.
    pub bbctl_runs: Arc<BbctlRunRegistry>,
    /// When the app last reported `Background` (Story 14.4). A **wall-clock**
    /// [`SystemTime`] — never `Instant`, whose Apple `mach_absolute_time` base does not
    /// advance while the device sleeps, so an overnight suspension would read as
    /// near-zero elapsed and the matrix-rust-sdk#3935 stale-session restart would never
    /// trip. Earliest-wins: `Background` records only when this is `None` (a
    /// duplicate/late report can't shrink a long suspension); `Foreground` *takes* it.
    pub paused_at: Mutex<Option<SystemTime>>,
    /// The last phone-stack navigation level (Story 14.4) — nav *selection* only,
    /// never message/room data. Survives a jettisoned web-content process because it
    /// lives here in Rust; a true app kill starts fresh (`None` ⇒ cold launch ⇒ Inbox).
    pub nav_state: Mutex<Option<NavState>>,
    /// The `keeper-rec` sidecar port behind the recording pre-flight commands
    /// (Story 16.5). Compile-time-selected per target (see [`PlatformRecorder`]);
    /// every round-trip spawns a fresh child sidecar so TCC attributes the
    /// request to keeper (AD-36) — a persistent session is 16.6's concern.
    pub recorder: Arc<PlatformRecorder>,
    /// Whether Screen Recording has been requested this app lifetime (Story
    /// 16.5). The OS shows its one real prompt per app lifetime, so this session
    /// flag is what lifts the two-valued preflight into the honest tri-state
    /// (`notDetermined` + already-requested ⇒ denied-with-fix-path). Deliberately
    /// never persisted — a fresh session must never cache a denial (or a grant)
    /// optimistically.
    pub recording_permission_requested: AtomicBool,
    /// The (at most one) live recording session (Story 16.6): the graceful-stop
    /// trigger plus the status snapshot the driver task keeps current. `None`
    /// until the first `recording_start` of this app lifetime; a terminal
    /// session stays in the slot (its outcome is what `recording_status`
    /// reports) until the next start replaces it.
    pub recording_run: Mutex<Option<RecordingRun>>,
    /// The folders of live (or starting) recording sessions (Story 17.3): the
    /// live-session guard behind the orphan-recovery pass's `is_active`
    /// predicate. `recording_start` reserves its unique session folder here
    /// BEFORE `SessionManifest::create` (closing the create-before-
    /// `RecordingRun`-install window) and the [`LiveFolderReservation`] RAII
    /// guard removes it on every exit path — an early start error, the driver
    /// task's end after any terminal, and the quit kill-timeout's task abort.
    /// An on-disk `status:"recording"` cannot by itself distinguish a crashed
    /// orphan from a live session, so recovery skips any folder found in this
    /// set. `Arc`'d so the guard can ride into the `'static` driver task.
    pub reserved_recording_folders: Arc<Mutex<HashSet<PathBuf>>>,
    /// Serializes the two orphan-recovery call sites (Story 17.3) — the
    /// detached startup pass and the pre-record pass — so two scans never
    /// reconcile+`write` the same folder concurrently (`SessionManifest::
    /// write` uses a fixed `.manifest.json.tmp` name per folder; concurrent
    /// renames could interleave). Held around the whole scan; disjoint from
    /// the reserved-set lock, which the `is_active` predicate takes only
    /// briefly inside a scan (a consistent scan → set order, so no deadlock).
    pub recovery_scan: Mutex<()>,
}

/// The live half of one recording session (Story 16.6, AD-33): the shell owns
/// the process-facing pieces (the stop trigger and the polled status snapshot);
/// the platform-free state machine lives inside the driver task.
pub struct RecordingRun {
    /// The session's identity.
    #[cfg_attr(mobile, allow(dead_code))]
    pub(crate) session_id: String,
    /// Fires the graceful `stop` request into the session task (one-shot;
    /// `None` after a stop was requested).
    pub(crate) stop_tx: Option<tokio::sync::oneshot::Sender<()>>,
    /// The status snapshot shared with (and kept current by) the driver task.
    pub(crate) status: Arc<Mutex<RecordingStatusVm>>,
    /// The driver task (Story 18.2), here until the slot goes to another
    /// session, and it goes to none before the driver has ended.
    pub(crate) driver: Driver,
    /// The segment-size cap (decimal MB) captured from the segmentation settings
    /// at `recording_start` (Story 18.3) — the segment meter's denominator,
    /// surfaced as `RecordingStatusVm::segment_cap_mb` by [`recording_snapshot`].
    /// Session-captured so a mid-session settings edit (which applies to the next
    /// session) never skews a running meter.
    pub(crate) segment_cap_mb: u32,
    /// The resolved destination folder this session records into (Story 18.5),
    /// captured from `effective_destination_dir` at `recording_start` — the
    /// volume the live disk-space guard probes on its ~1 Hz tick. Session-
    /// captured for the same reason as the cap: a mid-session settings edit
    /// must never repoint a running guard at a different volume.
    pub(crate) destination_dir: PathBuf,
    /// This session's durability reader (Story 41.6), or `None` for a
    /// plain-folder destination — which is `local` by definition and has no
    /// engine to ask. Session-captured beside the cap and the destination for
    /// the same AD-25 reason: a mid-session settings edit must not repoint a
    /// running session's durability at a profile it never wrote into.
    ///
    /// `Arc`'d because the ~1 Hz status read clones it out of this slot and
    /// then releases the lock — the slot is never held across the read, exactly
    /// as it is never held across the `read_dir`/`stat` half.
    pub(crate) durability: Option<Arc<RecordingDurabilityReader>>,
    /// How this session is paused, or `None` when its recorder cannot.
    pub(crate) pause: Option<PauseControl>,
    /// How its recorder is told that the person knows of a silent microphone.
    pub(crate) quiet: QuietAlarm,
    /// What of its recorder can still write its files, where that is a thread of this
    /// process; `None` for a sidecar.
    #[cfg_attr(mobile, allow(dead_code))]
    pub(crate) writers: Option<keeper_recorder::writers::Writers>,
    /// The session's recorded time, the sink's own: read with each snapshot, because the
    /// computer may have slept since the last event.
    pub(crate) clock: SessionClock,
}

/// The task that drives one recording session. Its end comes after everything it does:
/// the snapshot says how a session ended before the manifest and the note are written.
/// Aborting it drops the `run_session` future, whose `kill_on_drop(true)` child then
/// force-terminates the `keeper-rec` sidecar — the only force-kill lever there is (the
/// child is a local inside `run_session`).
#[derive(Clone)]
pub(crate) struct Driver {
    #[cfg_attr(mobile, allow(dead_code))]
    abort: Option<tokio::task::AbortHandle>,
    ended: tokio::sync::watch::Receiver<Option<Ended>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Ended {
    /// It did all it had to: the manifest and the note are written.
    Through,
    /// It was aborted, or it panicked: what it had open is as it was then, and another
    /// thread or process may still be writing in it.
    CutOff,
}

/// Says how its task ended: cut off, unless that said otherwise before.
struct Ends(tokio::sync::watch::Sender<Option<Ended>>);

impl Drop for Ends {
    fn drop(&mut self) {
        self.0.send_if_modified(|ended| {
            let cut = ended.is_none();
            ended.get_or_insert(Ended::CutOff);
            cut
        });
    }
}

impl Driver {
    pub(crate) fn spawn(session: impl std::future::Future<Output = ()> + Send + 'static) -> Self {
        let (said, ended) = tokio::sync::watch::channel(None);
        let ends = Ends(said);
        let task = tauri::async_runtime::spawn(async move {
            let ends = ends;
            session.await;
            ends.0.send_replace(Some(Ended::Through));
        });
        Self {
            abort: Some(task.inner().abort_handle()),
            ended,
        }
    }

    /// One that has ended, for a slot whose session a test makes up.
    #[cfg(test)]
    pub(crate) fn over() -> Self {
        Self {
            abort: None,
            ended: tokio::sync::watch::channel(Some(Ended::Through)).1,
        }
    }

    pub(crate) fn has_ended(&self) -> bool {
        self.ended.borrow().is_some()
    }

    #[cfg(desktop)]
    pub(crate) async fn ended(&self) -> Ended {
        let mut ended = self.ended.clone();
        // An error is a sender that is gone without a word, which none is.
        let said = ended.wait_for(Option::is_some).await;
        said.ok().and_then(|said| *said).unwrap_or(Ended::CutOff)
    }

    #[cfg(desktop)]
    pub(crate) fn abort(&self) {
        if let Some(abort) = &self.abort {
            abort.abort();
        }
    }
}

/// Lock an optional-slot mutex, recovering a poisoned lock instead of propagating —
/// these slots hold plain data (a timestamp, a nav selection) with no invariant a
/// mid-write panic could break, and a resume/nav concern must never panic the app.
///
/// A recording that starts holds its slot for as long as its destination takes, so whoever
/// finds one taken waits beside the runtime ([`in_place`]).
pub(crate) fn slot_lock<T>(slot: &Mutex<Option<T>>) -> std::sync::MutexGuard<'_, Option<T>> {
    match slot.try_lock() {
        Ok(guard) => guard,
        Err(std::sync::TryLockError::Poisoned(poisoned)) => poisoned.into_inner(),
        Err(std::sync::TryLockError::WouldBlock) => {
            in_place(|| slot.lock().unwrap_or_else(|poisoned| poisoned.into_inner()))
        }
    }
}

/// Run `waits`, which may wait for a lock or a disk, where it is, and let the runtime's
/// other tasks go on meanwhile. A worker that waits without saying so may be the one that
/// drives the runtime's clock: then no time limit is over for as long as it waits, and an
/// end of keeper has several.
pub(crate) fn in_place<T>(waits: impl FnOnce() -> T) -> T {
    use tokio::runtime::{Handle, RuntimeFlavor};
    let on_workers = Handle::try_current()
        .is_ok_and(|runtime| runtime.runtime_flavor() == RuntimeFlavor::MultiThread);
    if on_workers {
        tokio::task::block_in_place(waits)
    } else {
        waits()
    }
}

/// Store a value into an optional slot (poison-recovering).
pub(crate) fn slot_set<T>(slot: &Mutex<Option<T>>, value: T) {
    *slot_lock(slot) = Some(value);
}

/// Read (clone) the current value of an optional slot (poison-recovering).
pub(crate) fn slot_get<T: Clone>(slot: &Mutex<Option<T>>) -> Option<T> {
    slot_lock(slot).clone()
}

/// Take (consume) the current value of an optional slot (poison-recovering).
pub(crate) fn slot_take<T>(slot: &Mutex<Option<T>>) -> Option<T> {
    slot_lock(slot).take()
}

/// The two registry maps, held under a single lock so target-reservation and
/// handle-insertion are one indivisible step (see [`BbctlRunRegistry::start`]).
#[derive(Default)]
struct BbctlRunInner {
    /// `sessionId → driver-task abort handle`.
    tasks: HashMap<u64, tokio::task::AbortHandle>,
    /// `(accountId, networkId) → sessionId` for in-flight dedupe.
    by_target: HashMap<(String, String), u64>,
}

/// The `bbctl` run registry (Story 6.7). Each in-flight run owns an entry keyed by
/// its `sessionId`, plus a `(accountId, networkId) → sessionId` index used to dedupe
/// an already-in-flight run for the same target. The `AtomicU64` mints monotonic
/// session ids.
#[derive(Default)]
pub struct BbctlRunRegistry {
    /// Monotonic session-id source.
    next_id: AtomicU64,
    /// Both maps under **one** lock so [`Self::start`] reserves the target, aborts any
    /// prior run for it, spawns, and inserts the new handle atomically.
    inner: Mutex<BbctlRunInner>,
}

impl BbctlRunRegistry {
    /// Mint a fresh session id (does not register anything — [`Self::start`] does).
    pub(crate) fn next_id(&self) -> u64 {
        self.next_id.fetch_add(1, Ordering::Relaxed) + 1
    }

    /// Reserve the `(accountId, networkId)` target for `session_id`, abort any run
    /// already in flight for it, invoke `spawn` (which spawns the driver task and
    /// returns its abort handle), and register that handle — **all under one lock**.
    ///
    /// Holding the lock across reserve + spawn + insert makes those three steps
    /// indivisible, closing two races the earlier reserve-then-spawn-then-insert
    /// shape left open: (a) a racing second start for the same target always observes
    /// this run's handle in `tasks` and aborts it (true dedupe — never two daemons),
    /// and (b) a fast-terminating driver can never run [`Self::finish`] before its
    /// handle is inserted (no resident stale handle leaks). `spawn` must only
    /// `tokio::spawn` and return the handle — it must not block or await.
    pub(crate) fn start(
        &self,
        account_id: &str,
        network_id: &str,
        session_id: u64,
        spawn: impl FnOnce() -> tokio::task::AbortHandle,
    ) {
        let Ok(mut inner) = self.inner.lock() else {
            return;
        };
        let key = (account_id.to_owned(), network_id.to_owned());
        // Abort any prior in-flight run for the same target (replace, never a second
        // unsupervised daemon).
        if let Some(prior_id) = inner.by_target.insert(key, session_id) {
            if let Some(handle) = inner.tasks.remove(&prior_id) {
                handle.abort();
            }
        }
        let handle = spawn();
        inner.tasks.insert(session_id, handle);
    }

    /// Deregister a run on natural completion (drops its handle + target index).
    /// Idempotent — a mismatched/unknown id is a no-op.
    pub(crate) fn finish(&self, account_id: &str, network_id: &str, session_id: u64) {
        let Ok(mut inner) = self.inner.lock() else {
            return;
        };
        inner.tasks.remove(&session_id);
        let key = (account_id.to_owned(), network_id.to_owned());
        // Only clear the index if it still points at THIS session (a newer run for
        // the same target may have replaced it).
        if inner.by_target.get(&key) == Some(&session_id) {
            inner.by_target.remove(&key);
        }
    }

    /// Cancel a run by `sessionId`: abort its driver task and remove it. Idempotent.
    pub(crate) fn cancel(&self, session_id: u64) {
        let Ok(mut inner) = self.inner.lock() else {
            return;
        };
        if let Some(handle) = inner.tasks.remove(&session_id) {
            handle.abort();
        }
        inner.by_target.retain(|_, id| *id != session_id);
    }
}

/// The archive-export cancel-flag registry (Story 5.5). Each running job owns an
/// entry keyed by its `exportId`; setting the flag makes the synchronous export
/// loop stop at its next between-events check. `rusqlite` is synchronous, so a
/// drop-based cancel cannot interrupt the loop — this shared flag is how cancel
/// reaches a blocking job.
#[derive(Default)]
pub struct ExportRegistry {
    /// Monotonic export-id source.
    next_id: AtomicU64,
    /// `exportId → cancel flag`. Held under a `Mutex` since it is mutated from the
    /// command tasks and the blocking job's deregistration.
    flags: Mutex<HashMap<u64, Arc<AtomicBool>>>,
}

impl ExportRegistry {
    /// Register a fresh job: mint an id and store a cleared cancel flag. Returns the
    /// `(exportId, flag)` the caller passes into the blocking job.
    pub(crate) fn register(&self) -> (u64, Arc<AtomicBool>) {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed) + 1;
        let flag = Arc::new(AtomicBool::new(false));
        if let Ok(mut flags) = self.flags.lock() {
            flags.insert(id, flag.clone());
        }
        (id, flag)
    }

    /// Set the cancel flag for a job id (idempotent; a no-op for an unknown/gone id).
    pub(crate) fn cancel(&self, export_id: u64) {
        if let Ok(flags) = self.flags.lock() {
            if let Some(flag) = flags.get(&export_id) {
                flag.store(true, Ordering::Relaxed);
            }
        }
    }

    /// Deregister a job on any terminal phase (drops its flag). Idempotent.
    pub(crate) fn deregister(&self, export_id: u64) {
        if let Ok(mut flags) = self.flags.lock() {
            flags.remove(&export_id);
        }
    }
}

impl AppState {
    /// Construct the app state with the platform implementation for this build
    /// target (Story 12.2): [`DesktopPlatform`] on desktop, [`IosPlatform`] on
    /// iOS, [`AndroidPlatform`] on Android (Epic 98, story 98.3).
    ///
    /// Resolves the platform data dir up front so the [`AccountManager`] can open
    /// the single app-wide `archive.db` and spawn its serialized writer (Story
    /// 5.1). If the data dir cannot be resolved (should not happen on a supported
    /// platform), fall back to the OS temp dir for the archive path so startup still
    /// succeeds — archiving degrades rather than aborting the app.
    pub fn new() -> Self {
        #[cfg(desktop)]
        let platform: Arc<dyn Platform> = Arc::new(DesktopPlatform);
        #[cfg(target_os = "ios")]
        let platform: Arc<dyn Platform> = Arc::new(IosPlatform::resolve());
        #[cfg(target_os = "android")]
        let platform: Arc<dyn Platform> = Arc::new(AndroidPlatform::resolve());
        // A mobile target that is neither iOS nor Android is `mobile` — so
        // `run()` still reaches this via the `#[cfg_attr(mobile, ...)]` entry
        // point — but binds no `platform` above. Fail loudly and specifically
        // here rather than with a bare "cannot find value `platform`"; such a
        // target needs its own `Platform` port impl.
        #[cfg(all(not(desktop), not(target_os = "ios"), not(target_os = "android")))]
        compile_error!(
            "no Platform implementation for this build target: the seam covers desktop, \
             iOS and Android; add a Platform port impl for other mobile targets"
        );
        let data_dir = platform.data_dir().unwrap_or_else(|e| {
            tracing::error!(error = %e, "could not resolve data dir; archive falls back to temp");
            std::env::temp_dir().join("dev.tgorka.keeper")
        });
        // Before the archive opens: a computer has told before its launcher.
        #[cfg(not(any(target_os = "macos", target_os = "linux")))]
        let _ = crate::tell_how_the_data_stands(keeper_keyed::begin(), Some(data_dir.clone()));
        // The recorder shares the platform port (for sidecar resolution) on
        // desktop; a phone or tablet is the honest Unsupported impl (see
        // `PlatformRecorder`).
        #[cfg(desktop)]
        let recorder = Arc::new(keeper_recorder::DesktopRecorder::new(platform.clone()));
        #[cfg(mobile)]
        let recorder = Arc::new(keeper_recorder::MobileRecorder);
        // The manager flags the `data_dir` root as backup-excluded through the
        // platform port (Story 14.7, FR-65) — best-effort, never startup-fatal.
        let accounts = AccountManager::new(platform.as_ref(), &data_dir);
        if let Some(archive) = accounts.archive() {
            keeper_recordings::archive_recordings::init_recordings_on_writer(&archive);
        }
        Self {
            accounts,
            platform,
            oauth_flows: Arc::new(OAuthFlowRegistry::new()),
            account_flows: Arc::new(OAuthFlowRegistry::new()),
            beeper_flows: Arc::new(BeeperFlowRegistry::new()),
            exports: Arc::new(ExportRegistry::default()),
            bbctl_runs: Arc::new(BbctlRunRegistry::default()),
            paused_at: Mutex::new(None),
            nav_state: Mutex::new(None),
            recorder,
            recording_permission_requested: AtomicBool::new(false),
            recording_run: Mutex::new(None),
            reserved_recording_folders: Arc::new(Mutex::new(HashSet::new())),
            recovery_scan: Mutex::new(()),
        }
    }
}

impl Default for AppState {
    fn default() -> Self {
        Self::new()
    }
}

/// Monotonic source of subscription ids handed back to the frontend.
pub(crate) static NEXT_SUBSCRIPTION_ID: AtomicU64 = AtomicU64::new(1);

/// macOS Keychain service name under which all keeper secrets are stored (AD-3).
/// Apple's keychains and the desktop's only: Android keeps its secrets in
/// `keeper_core::secret_file`, which has no service name.
// Linux reads `keeper_daemon::secrets::SERVICE` through the shared rule.
#[cfg(any(all(desktop, not(target_os = "linux")), target_os = "ios"))]
pub(crate) const KEYCHAIN_SERVICE: &str = "dev.tgorka.keeper";

/// keeperd reads and writes the same items (story E05 S1).
#[cfg(all(test, target_os = "macos"))]
mod keychain_service_tests {
    #[test]
    fn the_window_and_keeperd_use_one_keychain_service() {
        assert_eq!(super::KEYCHAIN_SERVICE, keeper_daemon::secrets::SERVICE);
    }
}

/// The desktop's OS secret store, by key: the Mac's Keychain through keyring.
/// Linux has its own (`keeper_daemon::linux_secrets`: Secret Service, keyutils
/// fallback), the rule keeperd reads by too.
#[cfg(all(desktop, not(target_os = "linux")))]
mod os_secrets {
    use super::KEYCHAIN_SERVICE;

    fn entry(key: &str) -> Result<keyring::Entry, String> {
        keyring::Entry::new(KEYCHAIN_SERVICE, key)
            .map_err(|e| format!("could not open keychain entry: {e}"))
    }

    pub fn get(key: &str) -> Result<Option<String>, String> {
        match entry(key)?.get_password() {
            Ok(secret) => Ok(Some(secret)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(e) => Err(format!("could not read secret: {e}")),
        }
    }

    /// [`get`]: there is one store here, and a read writes nothing.
    pub fn get_in_place(key: &str) -> Result<Option<String>, String> {
        get(key)
    }

    /// Non-mutating read for read-only previews.
    pub fn get_quiet(key: &str) -> Result<Option<String>, String> {
        get_in_place(key)
    }

    pub fn set(key: &str, value: &str) -> Result<(), String> {
        entry(key)?
            .set_password(value)
            .map_err(|e| format!("could not store secret: {e}"))
    }

    pub fn delete(key: &str) -> Result<(), String> {
        match entry(key)?.delete_credential() {
            // Deleting a missing entry is a no-op (rollback safety).
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(format!("could not delete secret: {e}")),
        }
    }
}
// One rule with keeperd's (story E05 S1): `keeper-daemon`'s.
#[cfg(target_os = "linux")]
mod os_secrets {
    //! `keeper_daemon::linux_secrets`, and keeperd's debug seam beside it: a
    //! debug build with `KEEPER_TEST_SECRETS` reads and writes that file as
    //! keeperd does, so an embedded window in an end-to-end test holds the
    //! same credential with no desktop keyring (epic-daemon-pure-client S5).
    //! A release build has no such seam.
    use keeper_daemon::linux_secrets;

    #[cfg(debug_assertions)]
    fn test_store() -> Option<std::sync::Arc<dyn keeper_daemon::secrets::Secrets>> {
        static STORE: std::sync::OnceLock<
            Option<std::sync::Arc<dyn keeper_daemon::secrets::Secrets>>,
        > = std::sync::OnceLock::new();
        STORE
            .get_or_init(|| {
                std::env::var_os(keeper_daemon::secrets::TEST_SECRETS_VAR)
                    .map(|_| keeper_daemon::secrets::this_install())
            })
            .clone()
    }

    #[cfg(not(debug_assertions))]
    fn test_store() -> Option<std::sync::Arc<dyn keeper_daemon::secrets::Secrets>> {
        None
    }

    pub fn get(key: &str) -> Result<Option<String>, String> {
        match test_store() {
            Some(store) => store.get(key).map_err(|error| error.to_string()),
            None => linux_secrets::get(key),
        }
    }

    /// [`get`], moving nothing between the two stores.
    pub fn get_in_place(key: &str) -> Result<Option<String>, String> {
        match test_store() {
            Some(store) => store.get(key).map_err(|error| error.to_string()),
            None => linux_secrets::get_in_place(key),
        }
    }

    /// Strictly non-mutating, non-prompting read for read-only previews
    /// (Story S2): never moves a legacy keyutils copy into Secret Service and
    /// never deletes anything.
    pub fn get_quiet(key: &str) -> Result<Option<String>, String> {
        match test_store() {
            Some(store) => store.get(key).map_err(|error| error.to_string()),
            None => linux_secrets::get_quiet(key),
        }
    }

    pub fn set(key: &str, value: &str) -> Result<(), String> {
        match test_store() {
            Some(store) => store.set(key, value).map_err(|error| error.to_string()),
            None => linux_secrets::set(key, value),
        }
    }

    pub fn delete(key: &str) -> Result<(), String> {
        match test_store() {
            Some(store) => store.delete(key).map_err(|error| error.to_string()),
            None => linux_secrets::delete(key),
        }
    }
}

/// The Tauri app handle used by the desktop `Platform::notify` port to post native
/// notifications (Story 10.1). Set exactly once in `lib.rs` `setup()` via
/// [`set_notify_app_handle`]; the write-once `OnceLock` is the one permitted global
/// (mirroring how `sidecar_path` reaches process state — `DesktopPlatform` stays a
/// unit struct). When unset (headless / CI), `notify` returns an honest `Unsupported`
/// rather than panicking.
pub(crate) static NOTIFY_APP: OnceLock<tauri::AppHandle> = OnceLock::new();

/// Store the app handle for the desktop notifier port (Story 10.1). Called once from
/// `lib.rs` `setup()`. Idempotent — a second call is ignored (the handle is write-once).
pub fn set_notify_app_handle(handle: tauri::AppHandle) {
    let _ = NOTIFY_APP.set(handle);
}

/// The handle [`set_notify_app_handle`] stored; `None` before keeper started, and without a window.
pub fn notify_app() -> Option<&'static tauri::AppHandle> {
    NOTIFY_APP.get()
}

/// The "last notification target" recorded at dispatch time (Story 10.4, Option B).
///
/// The kept `tauri-plugin-notification` desktop backend has NO per-notification click
/// callback, so exact per-notification routing is impossible on this backend (deferred to
/// Epic 11). Instead `Platform::notify` records the target of the most recently posted
/// notification here, and on the next app activation the shell emits a **coarse** navigate
/// event derived from its KIND (Message → Inbox, Bridge → Bridges). This is deliberately
/// coarse — it is NEVER exact-message routing. Guarded by a `Mutex`; the honest default is
/// [`NotifyTarget::None`] (a plain summon+focus with no view switch).
static LAST_NOTIFY_TARGET: OnceLock<Mutex<NotifyTarget>> = OnceLock::new();

fn last_notify_target_slot() -> &'static Mutex<NotifyTarget> {
    LAST_NOTIFY_TARGET.get_or_init(|| Mutex::new(NotifyTarget::None))
}

/// Record the target of the notification just posted (Story 10.4). A poisoned lock is
/// recovered rather than propagated — recording a coarse landing target must never panic.
fn record_last_notify_target(target: &NotifyTarget) {
    let mut slot = match last_notify_target_slot().lock() {
        Ok(slot) => slot,
        Err(poisoned) => poisoned.into_inner(),
    };
    *slot = target.clone();
}

/// Read the "last notification target" recorded at dispatch (Story 10.4), for the coarse
/// navigate emit on app activation. A poisoned lock recovers to the stored value.
///
/// Apple-platform only: the sole caller is the `RunEvent::Reopen` (dock re-activation)
/// arm, a variant that exists nowhere else. A `desktop` gate would leave this dead on
/// the Linux/Windows shells, where `-D warnings` turns dead code into a build failure.
#[cfg(target_os = "macos")]
pub fn last_notify_target() -> NotifyTarget {
    match last_notify_target_slot().lock() {
        Ok(slot) => slot.clone(),
        Err(poisoned) => poisoned.into_inner().clone(),
    }
}

/// The Tauri event the shell emits to the webview on app activation following a
/// notification (Story 10.4). Carries the recorded [`NotifyTarget`]; the frontend routes
/// its KIND to a coarse view (Message → Inbox, Bridge → Bridges). Once consumed the
/// target is reset to [`NotifyTarget::None`] so a later plain dock-click does not re-emit
/// a stale landing.
#[cfg(target_os = "macos")]
pub const NOTIFY_NAVIGATE_EVENT: &str = "notify://navigate";

/// Emit the coarse navigate event to the main window from the last recorded notification
/// target (Story 10.4, Option B), then reset the target so it fires once per notification.
///
/// A [`NotifyTarget::None`] (no notification since the last activation, e.g. a plain
/// dock-click) is a no-op — only Message/Bridge targets emit. Best-effort: a missing
/// window or an emit failure is logged at `warn`, never a panic.
#[cfg(target_os = "macos")]
pub fn emit_notify_navigate(app: &tauri::AppHandle) {
    use tauri::{Emitter, Manager};

    let target = last_notify_target();
    if matches!(target, NotifyTarget::None) {
        // No pending notification landing — a plain activation. Nothing to navigate to.
        return;
    }
    // Reset so the same target is not re-emitted on a subsequent plain activation.
    record_last_notify_target(&NotifyTarget::None);

    let Some(window) = app.get_webview_window(MAIN_WINDOW_LABEL) else {
        tracing::warn!("notify: main window not found; cannot emit navigate event");
        return;
    };
    if let Err(error) = window.emit(NOTIFY_NAVIGATE_EVENT, &target) {
        tracing::warn!(%error, "notify: could not emit coarse navigate event");
    }
}

/// The label of the main window (matches `tauri.conf.json` / the default capability),
/// whose dock badge the desktop `Platform::set_badge_count` port drives (Story 10.3).
#[cfg(desktop)]
const MAIN_WINDOW_LABEL: &str = "main";

/// The Tauri app handle used by the desktop `Platform::set_badge_count` port to set the
/// OS dock badge on the main window (Story 10.3). Set once in `lib.rs` `setup()` via
/// [`set_badge_app_handle`]; the write-once `OnceLock` mirrors [`NOTIFY_APP`]. When unset
/// (headless / CI / before setup), `set_badge_count` is an honest no-op rather than a
/// panic — the badge computation still runs in core, it simply reaches no OS dock.
static BADGE_APP: OnceLock<tauri::AppHandle> = OnceLock::new();

/// Store the app handle for the desktop dock-badge port (Story 10.3). Called once from
/// `lib.rs` `setup()`. Idempotent — a second call is ignored (the handle is write-once).
pub fn set_badge_app_handle(handle: tauri::AppHandle) {
    let _ = BADGE_APP.set(handle);
}

/// The one memo in front of this process's login keychain (Story: keychain-prompt
/// reduction).
///
/// Process-wide rather than a field on [`DesktopPlatform`] for two reasons. The
/// struct is deliberately a unit struct that reaches process state through
/// write-once globals (the same shape as [`NOTIFY_APP`] and [`BADGE_APP`]). And,
/// decisively, the shell hands out *fresh* adapters over the very same keychain —
/// `crate::sync::sync_platform` builds a new `ShellSyncPlatform` per IPC call —
/// so a per-instance memo would split one keychain across several caches with
/// several invalidation domains, and a credential corrected through one of them
/// would keep being spent by another. One keychain, one cache.
///
/// Every `Platform` keychain call in this impl goes through it: reads memoized,
/// writes and deletes invalidating. `ShellSyncPlatform`'s `secret_*` methods
/// delegate to these three, so the folder-sync engine's credential reads are
/// covered by this same instance and must NOT gain a second one.
///
/// One answer is never held on desktop: [`held_here`].
#[cfg(any(desktop, target_os = "ios"))]
static KEYCHAIN_CACHE: LazyLock<SecretCache> = LazyLock::new(SecretCache::new);

/// Whether the answer for `key` may be held for the life of this process: not
/// the account's session while keeper's background service runs beside the
/// window (`beside`). The service refreshes it too (D-102), and each refresh
/// spends the refresh token a held answer still names; sent once more, it ends
/// the person's sign-in.
#[cfg(desktop)]
pub(super) fn held_here(key: &str, beside: bool) -> bool {
    !(beside && keeper_core::org_account::session::is_item(key))
}

/// The opener plugin's `error` as the kind of failure it is — never its
/// words: the `open` crate's error quotes the command it ran, page included,
/// and the page may be a sign-in's authorization request (R522).
fn not_opened(error: &tauri_plugin_opener::Error) -> CoreError {
    use tauri_plugin_opener::Error;
    let kind = match error {
        Error::Io(error) => NotOpened::of_io(error),
        Error::UnknownProgramName(_) | Error::UnsupportedPlatform => NotOpened::NoHandler,
        Error::ForbiddenUrl { .. } | Error::ForbiddenPath { .. } => NotOpened::PermissionDenied,
        _ => NotOpened::Failed,
    };
    PlatformError::NotOpened(kind).into()
}

/// Concrete [`Platform`] implementation for the desktop shell.
///
/// The data-dir port is fully wired via `dirs`; the remaining ports return
/// [`CoreError::Unsupported`] until later stories fill them (honest, never
/// panicking).
#[cfg(desktop)]
pub struct DesktopPlatform;

#[cfg(desktop)]
impl Platform for DesktopPlatform {
    fn data_dir(&self) -> Result<PathBuf, CoreError> {
        let base = dirs::data_dir().ok_or_else(|| {
            PlatformError::DirUnavailable("no OS data directory available".to_owned())
        })?;
        Ok(base.join("dev.tgorka.keeper"))
    }

    fn keychain_set(&self, key: &str, value: &str) -> Result<(), CoreError> {
        let written = os_secrets::set(key, value);
        // Invalidate after the attempt and regardless of its outcome: a write that
        // failed part-way may still have replaced the stored item, and continuing
        // to hand out the pre-write value would spend a credential the user has
        // already corrected — a failure strictly worse than the prompt the cache
        // removes.
        KEYCHAIN_CACHE.invalidate(key);
        written.map_err(PlatformError::Keychain)?;
        Ok(())
    }

    /// Read a secret, reaching the OS at most once per key per process.
    ///
    /// macOS re-evaluates a keychain item's ACL on every read that *returns
    /// data*, so an unmemoized read is one "keeper wants to use your confidential
    /// information stored in dev.tgorka.keeper in your keychain" dialog **per
    /// read** until the item's ACL trusts this exact binary. That is why a machine
    /// syncing continuously kept being asked all session long: the folder-sync
    /// credential was read again on every push and every fetch.
    ///
    /// The account's session in daemon mode is the exception ([`held_here`]).
    fn keychain_get(&self, key: &str) -> Result<Option<String>, CoreError> {
        let worded = |error| PlatformError::Keychain(error).into();
        if held_here(key, crate::hq_ipc::in_daemon_mode()) {
            KEYCHAIN_CACHE.read_through(key, || os_secrets::get(key).map_err(worded))
        } else {
            os_secrets::get_in_place(key).map_err(worded)
        }
    }

    /// Non-mutating keychain read for Story S2 live preview: returns any
    /// already-cached value, otherwise calls `os_secrets::get_quiet` (which on
    /// Linux reads Secret Service / keyutils in-place with ZERO migration,
    /// ZERO deletion, and ZERO unlock prompt).
    fn keychain_get_readonly(&self, key: &str) -> Result<Option<String>, CoreError> {
        if let Some(cached) = KEYCHAIN_CACHE.peek(key) {
            return Ok(cached);
        }
        os_secrets::get_quiet(key).map_err(|error| PlatformError::Keychain(error).into())
    }

    fn keychain_delete(&self, key: &str) -> Result<(), CoreError> {
        let deleted = os_secrets::delete(key);
        // Same reasoning as `keychain_set`: drop the memo after the attempt
        // whatever it reported, so a half-failed delete cannot leave this process
        // serving a secret that is no longer there.
        KEYCHAIN_CACHE.invalidate(key);
        deleted.map_err(|e| PlatformError::Keychain(e).into())
    }

    fn open_url(&self, url: &str) -> Result<(), CoreError> {
        // Open in the system default browser (no explicit `with` program). Used
        // by the OIDC flow to present the OAuth authorization URL for consent.
        tauri_plugin_opener::open_url(url, None::<&str>).map_err(|e| not_opened(&e))
    }

    fn notify(&self, title: &str, body: &str, target: &NotifyTarget) -> Result<(), CoreError> {
        use tauri_plugin_notification::NotificationExt;

        // Record the click-through target as the "last notification target" (Story 10.4,
        // Option B): the kept backend has no per-notification click callback, so on the
        // next app activation the shell emits a coarse navigate event derived from this
        // target's KIND (Message → Inbox, Bridge → Bridges). Recorded before the post so
        // the target is set even if the OS notifier itself errors.
        record_last_notify_target(target);

        // The app handle is set once in `setup()`; when it is unset (headless / CI)
        // this is an honest `Unsupported`, never a panic. `DesktopPlatform` stays a
        // unit struct — it reaches the handle through the write-once global.
        let app = NOTIFY_APP.get().ok_or_else(|| {
            CoreError::Unsupported("notification app handle is not set (headless)".to_owned())
        })?;
        app.notification()
            .builder()
            .title(title)
            .body(body)
            .show()
            .map_err(|e| CoreError::Internal(format!("could not post notification: {e}")))
    }

    fn set_badge_count(&self, count: Option<u32>) -> Result<(), CoreError> {
        use tauri::Manager;

        // The badge app handle is set once in `setup()`; when it is unset (headless /
        // CI / pre-setup) this is an honest no-op — the badge is a comfort signal and
        // must never block or abort the inbox merge. `DesktopPlatform` stays a unit
        // struct, reaching the handle through the write-once global.
        let Some(app) = BADGE_APP.get() else {
            return Ok(());
        };
        let Some(window) = app.get_webview_window(MAIN_WINDOW_LABEL) else {
            // No main window yet (very early startup) — nothing to badge; honest no-op.
            return Ok(());
        };
        window
            .set_badge_count(count.map(i64::from))
            .map_err(|e| CoreError::Internal(format!("could not set dock badge count: {e}")))
    }

    fn exclude_from_backup(&self, _path: &Path) -> Result<(), CoreError> {
        // Per-path backup exclusion is an iOS-only concept (NSURLIsExcludedFromBackupKey);
        // desktop has no equivalent, so this is an honest no-op (Story 14.7, FR-65).
        Ok(())
    }

    fn sidecar_path(&self, name: &str) -> Result<PathBuf, CoreError> {
        // Tauri lays sidecars next to the running executable under two layouts:
        // in dev the per-arch source name keeps its target-triple suffix (e.g.
        // `keeper-rec-aarch64-apple-darwin`), while the bundler STRIPS the suffix
        // when packaging (`Contents/MacOS/keeper-rec` in the .app). Probe both —
        // triple-suffixed first (dev), bare name second (bundle). Resolve via
        // `current_exe()` — `DesktopPlatform` is a unit struct with no `AppHandle`.
        // With neither present (e.g. CI with no bundled binary) → an honest
        // `Unsupported`, which is the guided-install path (Story 6.7, AC-2),
        // never a panic.
        let exe = std::env::current_exe().map_err(|e| {
            CoreError::Unsupported(format!("could not resolve the running executable: {e}"))
        })?;
        let dir = exe.parent().ok_or_else(|| {
            CoreError::Unsupported("running executable has no parent directory".to_owned())
        })?;
        let triple = tauri::utils::platform::target_triple()
            .map_err(|e| CoreError::Unsupported(format!("could not resolve target triple: {e}")))?;
        for base in [format!("{name}-{triple}"), name.to_owned()] {
            let mut candidate = dir.join(base);
            if cfg!(target_os = "windows") {
                candidate.set_extension("exe");
            }
            if candidate.is_file() {
                return Ok(candidate);
            }
        }
        Err(CoreError::Unsupported(format!(
            "sidecar {name:?} not found next to the executable"
        )))
    }
}

/// Concrete [`Platform`] implementation for the iOS shell (Story 12.2).
///
/// The Apple-shared ports (keychain via the Security framework, browser-open
/// via the opener plugin, notifications via the notification plugin) mirror the
/// desktop bodies. The data directory is decided once, at start
/// ([`IosPlatform::resolve`]): the App Group container's when the build has
/// one, the app's own container's otherwise. The desktop-only ports are honest
/// about their absence: `sidecar_path` returns [`CoreError::Unsupported`]
/// (no child processes / sidecars on iOS — ever), and `set_badge_count` goes
/// through `UNUserNotificationCenter` rather than a dock.
#[cfg(target_os = "ios")]
pub struct IosPlatform {
    /// `None` only when iOS answered no data directory at all.
    data_dir: Option<PathBuf>,
}

// The App Group and the data directory's name are keeper-core's, so the
// notification extension (`keeper-nse`) opens exactly where this moves to.
#[cfg(target_os = "ios")]
use keeper_core::container::{APP_GROUP, DATA_DIR_NAME};

#[cfg(target_os = "ios")]
impl IosPlatform {
    /// Decide the data directory, moving it into the App Group container the
    /// first time there is one (Epic 98, story 98.1 #6; the plan's Q3).
    ///
    /// Runs in [`AppState::new`] before anything opens a store, which is the
    /// whole of what makes the move safe: nothing holds a file in either
    /// directory while it moves. Three outcomes:
    /// - **No group container** — a free Personal Team strips every
    ///   entitlement (`scripts/install-ios.sh`, `KEEPER_IOS_FREE_TEAM`), so iOS
    ///   answers nil: the app's own `Library/Application Support/
    ///   dev.tgorka.keeper`, exactly as before.
    /// - **The move finished** (now, earlier, or there was nothing to move) —
    ///   the group container's `Library/Application Support/dev.tgorka.keeper`,
    ///   even when only its done marker could not be written (the next start
    ///   writes it).
    /// - **The move refused or failed** — the app's own directory, kept whole
    ///   by `keeper_core::container` (a put-back that itself failed says it is
    ///   not), and the refusal's sentence in the log. The next start tries
    ///   again, except after a clash — a name on both sides — which the
    ///   refusal says will not resolve itself (DW-1241).
    pub fn resolve() -> Self {
        let Some(own) = dirs::data_dir().map(|base| base.join(DATA_DIR_NAME)) else {
            tracing::error!("iOS answered no data directory");
            return Self { data_dir: None };
        };
        let Some(group) = app_group_container() else {
            tracing::info!(
                group = APP_GROUP,
                "no App Group container (this build carries no App Group entitlement); \
                 keeper keeps its data in the app's own container"
            );
            return Self {
                data_dir: Some(own),
            };
        };
        let shared = keeper_core::container::group_data_dir(&group);
        let data_dir = match keeper_core::container::move_into_group_container(&own, &shared) {
            Ok(moved) => {
                tracing::info!(?moved, path = %shared.display(), "data directory: the App Group container");
                shared
            }
            Err(refusal) => {
                tracing::error!(%refusal, "data directory: the app's own container");
                own
            }
        };
        Self {
            data_dir: Some(data_dir),
        }
    }
}

/// The App Group container's root, or `None` when this build's signature
/// carries no App Group entitlement — iOS answers nil then, never a path the
/// sandbox would refuse.
#[cfg(target_os = "ios")]
fn app_group_container() -> Option<PathBuf> {
    use objc2_foundation::{NSFileManager, NSString};

    let url = NSFileManager::defaultManager()
        .containerURLForSecurityApplicationGroupIdentifier(&NSString::from_str(APP_GROUP))?;
    Some(PathBuf::from(url.path()?.to_string()))
}

/// `errSecItemNotFound` (`-25300`) — the Security Framework status returned when no
/// keychain item matches. `security_framework` does not re-export it, and although
/// `security-framework-sys` (which does) is already in the tree transitively, using its
/// constant would mean declaring a direct `-sys` dependency. Since this is a stable,
/// ABI-fixed Apple `OSStatus`, a local `const` is safe; `Error::code()` yields an `i32`,
/// so the comparison is a plain numeric match (Story 12.3, AD-29).
#[cfg(target_os = "ios")]
const ERR_SEC_ITEM_NOT_FOUND: i32 = -25300;

#[cfg(target_os = "ios")]
impl Platform for IosPlatform {
    /// The single root for all account state on iOS, decided once by
    /// [`IosPlatform::resolve`]: `accounts/<ulid>/sdk`, `keeper.db`,
    /// `archive.db`, `sync.db` and the phone's folders under `sync/` all live
    /// here (Story 12.3; Epic 98 for the App Group container).
    fn data_dir(&self) -> Result<PathBuf, CoreError> {
        self.data_dir.clone().ok_or_else(|| {
            PlatformError::DirUnavailable("no OS data directory available".to_owned()).into()
        })
    }

    fn keychain_set(&self, key: &str, value: &str) -> Result<(), CoreError> {
        use security_framework::access_control::{ProtectionMode, SecAccessControl};
        use security_framework::passwords::{
            delete_generic_password, set_generic_password_options, PasswordOptions,
        };

        // Pin the item to `AfterFirstUnlockThisDeviceOnly` via a protection-only
        // access control (flags = 0, no biometry/passcode/user-presence): readable
        // headless by the resumed sync loop, never iCloud-synced, invisible to other
        // apps (Story 12.3, AD-29).
        //
        // No `kSecAttrAccessGroup` (Epic 98): the item lands in the first entry of
        // `keychain-access-groups`, `$(AppIdentifierPrefix)dev.tgorka.keeper` — the
        // app's own application identifier, which is where every item written before
        // that entitlement already lives — and the notification extension names the
        // same group to read it. A free Personal Team strips the entitlement and the
        // default is that same identifier, so naming the group here would only make
        // those installs fail with `errSecMissingEntitlement`.
        let access_control = SecAccessControl::create_with_protection(
            Some(ProtectionMode::AccessibleAfterFirstUnlockThisDeviceOnly),
            0,
        )
        .map_err(|e| PlatformError::Keychain(format!("could not build access control: {e}")))?;
        let mut options = PasswordOptions::new_generic_password(KEYCHAIN_SERVICE, key);
        options.set_access_control(access_control);
        // Delete any prior item so the fresh `SecItemAdd` carries the protection class
        // (an update whose match query carries `kSecAttrAccessControl` is fragile). A
        // missing item is fine — this is a best-effort clear before the authoritative add.
        // The two calls are not atomic, but keychain keys here are write-once per account
        // (`session/<ulid>`, `store_passphrase/<ulid>`); a failure between them surfaces as
        // an `Err` and degrades to re-login (a session-less account is skipped on restore),
        // never silent corruption.
        let _ = delete_generic_password(KEYCHAIN_SERVICE, key);
        let written = set_generic_password_options(value.as_bytes(), options)
            .map_err(|e| PlatformError::Keychain(format!("could not store secret: {e}")));
        KEYCHAIN_CACHE.invalidate(key);
        written?;
        Ok(())
    }

    fn keychain_get(&self, key: &str) -> Result<Option<String>, CoreError> {
        use security_framework::passwords::get_generic_password;

        KEYCHAIN_CACHE.read_through(key, || match get_generic_password(KEYCHAIN_SERVICE, key) {
            Ok(bytes) => {
                let secret = String::from_utf8(bytes).map_err(|e| {
                    PlatformError::Keychain(format!("stored secret was not valid UTF-8: {e}"))
                })?;
                Ok(Some(secret))
            }
            // A missing item is `Ok(None)`, not an error (accessibility is not part of
            // the match query, so an AC-protected item is still found with no prompt).
            Err(e) if e.code() == ERR_SEC_ITEM_NOT_FOUND => Ok(None),
            Err(e) => Err(PlatformError::Keychain(format!("could not read secret: {e}")).into()),
        })
    }

    fn keychain_delete(&self, key: &str) -> Result<(), CoreError> {
        use security_framework::passwords::delete_generic_password;

        let deleted = match delete_generic_password(KEYCHAIN_SERVICE, key) {
            Ok(()) => Ok(()),
            // Deleting a missing entry is a no-op (rollback safety).
            Err(e) if e.code() == ERR_SEC_ITEM_NOT_FOUND => Ok(()),
            Err(e) => Err(PlatformError::Keychain(format!("could not delete secret: {e}")).into()),
        };
        KEYCHAIN_CACHE.invalidate(key);
        deleted
    }

    fn open_url(&self, url: &str) -> Result<(), CoreError> {
        // "Open in browser" stays `tauri_plugin_opener::open_url` on iOS too —
        // it hands the URL to the OS (Safari / the default handler).
        tauri_plugin_opener::open_url(url, None::<&str>).map_err(|e| not_opened(&e))
    }

    /// The account sign-in (Epic 82, AD-311): `ASWebAuthenticationSession`
    /// over the main window, which returns the callback itself rather than
    /// through a `keeper://` link Launch Services has to deliver.
    fn start_web_auth(&self, url: &str, callback_scheme: &str) -> Result<(), CoreError> {
        if crate::web_auth::sheet_can_deliver(callback_scheme) {
            crate::web_auth::start(url, callback_scheme)
        } else {
            self.open_url(url)
        }
    }

    fn notify(&self, title: &str, body: &str, target: &NotifyTarget) -> Result<(), CoreError> {
        use tauri_plugin_notification::NotificationExt;

        // Mirror the desktop port: record the coarse click-through target, then
        // post through the (mobile-capable) notification plugin. When the handle
        // is unset this is an honest `Unsupported`, never a panic.
        record_last_notify_target(target);
        crate::notify_permission::needed();
        let app = NOTIFY_APP.get().ok_or_else(|| {
            CoreError::Unsupported("notification app handle is not set (headless)".to_owned())
        })?;
        app.notification()
            .builder()
            .title(title)
            .body(body)
            .show()
            .map_err(|e| CoreError::Internal(format!("could not post notification: {e}")))
    }

    fn set_badge_count(&self, count: Option<u32>) -> Result<(), CoreError> {
        // Story 14.3 fix (FR-62): `WebviewWindow::set_badge_count` is `#[cfg(desktop)]`
        // in Tauri and does not exist on iOS (found by Story 15.4's compile gate).
        // Use `UNUserNotificationCenter::setBadgeCount` instead — the modern iOS 16+
        // API, and a SAFE binding in objc2-user-notifications (no unsafe block).
        // `None`/0 clears the badge. Best-effort by design: the completion handler is
        // omitted, so a runtime refusal (e.g. badge permission denied) is silently
        // ignored — the badge is a comfort signal and must never fail the caller.
        use objc2_user_notifications::UNUserNotificationCenter;

        let center = UNUserNotificationCenter::currentNotificationCenter();
        let value = count.map_or(0isize, |c| isize::try_from(c).unwrap_or(isize::MAX));
        center.setBadgeCount_withCompletionHandler(value, None);
        Ok(())
    }

    /// Exclude `path` from iCloud/iTunes device backups by setting
    /// `NSURLIsExcludedFromBackupKey` on its file URL (Story 14.7, FR-65).
    ///
    /// This is the codebase's single authorized `unsafe` FFI: `isExcludedFromBackup`
    /// has no safe binding, so the setter is reached through objc2-foundation behind
    /// this port — function-level `#[allow(unsafe_code)]`, `// SAFETY:`-documented,
    /// and listed in the audit inventory in `docs/constraints-and-limitations.md`
    /// (coordinator policy amendment, 2026-07-11). Directory-level exclusion covers
    /// the whole subtree, which is how each store's SQLite `-wal`/`-shm` sidecars
    /// are kept out of backup. Precondition: callers pass absolute, already-created
    /// **directories** rooted under `data_dir` (the `data_dir` root and each
    /// `accounts/<ulid>/sdk`), hence `fileURLWithPath_isDirectory` with
    /// `is_directory = true` — no extra stat.
    #[allow(unsafe_code)]
    fn exclude_from_backup(&self, path: &Path) -> Result<(), CoreError> {
        // objc2 types are used inside the method body only, so no iOS-only import
        // leaks to the desktop compile (mirrors the 12.3 keychain pattern).
        use objc2_foundation::{NSNumber, NSString, NSURLIsExcludedFromBackupKey, NSURL};

        // App-container paths are ASCII in practice; a non-UTF-8 path is near-
        // unreachable and surfaces as an Err the (best-effort) callers log.
        let path_str = path.to_str().ok_or_else(|| {
            PlatformError::BackupExclusion(format!("path is not valid UTF-8: {}", path.display()))
        })?;
        let ns_path = NSString::from_str(path_str);
        let url = NSURL::fileURLWithPath_isDirectory(&ns_path, true);
        let value = NSNumber::new_bool(true);
        // SAFETY: `NSURLIsExcludedFromBackupKey` is Apple's documented, process-
        // lifetime `NSURLResourceKey` extern static — reading it carries no other
        // obligation. `setResourceValue:forKey:error:` requires a valid file URL
        // and a value of the key's documented type: `url` is a file URL built just
        // above, `value` is the boolean `NSNumber` the key documents, and both are
        // owned `Retained` references that outlive the call. The setter only
        // writes the URL's resource cache + the path's extended attribute; a
        // runtime failure (e.g. the path does not exist) is returned as
        // `Err(NSError)`, never undefined behavior.
        let result = unsafe {
            url.setResourceValue_forKey_error(Some(&value), NSURLIsExcludedFromBackupKey)
        };
        result.map_err(|e| {
            PlatformError::BackupExclusion(format!(
                "could not set NSURLIsExcludedFromBackupKey on {}: {e}",
                path.display()
            ))
            .into()
        })
    }

    fn sidecar_path(&self, name: &str) -> Result<PathBuf, CoreError> {
        // No child processes / sidecars on iOS, ever (Story 12.2 boundary). The
        // `Unsupported` funnels through `to_ipc_error` to
        // `IpcErrorCode::Unsupported` (`retriable: false`) at the command edge.
        Err(CoreError::Unsupported(format!(
            "sidecar {name:?} is not available on iOS"
        )))
    }
}

/// Concrete [`Platform`] implementation for the Android shell (Epic 98,
/// story 98.3; AD-414).
///
/// - **Data directory:** the app's private files directory, as
///   `MainActivity` reports it ([`crate::android::files_dir`]). Android
///   removes it with the app; the manifest's backup rules keep it out of
///   cloud backups and device transfers, which is why
///   [`Platform::exclude_from_backup`] has nothing left to do per path.
/// - **Secrets:** `keeper_core::secret_file` — one AEAD file in that
///   directory, keyed by the data key the Android Keystore wraps
///   ([`crate::android::KeystoreKey`]). Never `keyring`.
/// - **Browser and sign-in:** a link opens in a Custom Tab (the opener
///   plugin); a sign-in's authorization page in an Auth Tab, whose callback
///   comes back as the activity's result (`web_auth.rs`, story 98.3).
/// - **Notifications:** the notification plugin, as on iOS. No badge — an
///   Android launcher draws its own from the notifications — and no sidecar.
#[cfg(target_os = "android")]
pub struct AndroidPlatform {
    /// `None` only when the activity reported no files directory.
    data_dir: Option<PathBuf>,
    secrets: Option<crate::secret_file::SecretFile<crate::android::KeystoreKey>>,
}

#[cfg(target_os = "android")]
impl AndroidPlatform {
    /// Read the files directory once, before any store opens.
    pub fn resolve() -> Self {
        let data_dir = crate::android::files_dir();
        if data_dir.is_none() {
            tracing::error!(
                "Android reported no files directory (MainActivity sets KEEPER_ANDROID_FILES_DIR \
                 before the app starts); keeper has nowhere to keep its data"
            );
        }
        let secrets = data_dir.as_ref().map(|dir| {
            crate::secret_file::SecretFile::new(
                dir.join(crate::secret_file::FILE_NAME),
                crate::android::KeystoreKey::default(),
            )
        });
        Self { data_dir, secrets }
    }

    fn secrets(
        &self,
    ) -> Result<&crate::secret_file::SecretFile<crate::android::KeystoreKey>, CoreError> {
        self.secrets.as_ref().ok_or_else(|| {
            PlatformError::DirUnavailable("no files directory for the secret store".to_owned())
                .into()
        })
    }
}

#[cfg(target_os = "android")]
impl Platform for AndroidPlatform {
    fn data_dir(&self) -> Result<PathBuf, CoreError> {
        self.data_dir.clone().ok_or_else(|| {
            PlatformError::DirUnavailable("Android reported no files directory".to_owned()).into()
        })
    }

    fn keychain_set(&self, key: &str, value: &str) -> Result<(), CoreError> {
        self.secrets()?.set(key, value)
    }

    fn keychain_get(&self, key: &str) -> Result<Option<String>, CoreError> {
        self.secrets()?.get(key)
    }

    fn keychain_delete(&self, key: &str) -> Result<(), CoreError> {
        self.secrets()?.delete(key)
    }

    /// A Custom Tab, through the opener plugin's Android half (`inAppBrowser`).
    /// Not the crate's free `open_url`: that is the `open` crate, which on
    /// Android spawns a desktop opener that is not there.
    fn open_url(&self, url: &str) -> Result<(), CoreError> {
        use tauri_plugin_opener::OpenerExt;

        let app = NOTIFY_APP.get().ok_or_else(|| {
            CoreError::Unsupported(
                "the browser is not reachable before keeper has started".to_owned(),
            )
        })?;
        app.opener()
            .open_url(url, Some("inAppBrowser"))
            .map_err(|e| not_opened(&e))
    }

    /// The account sign-in (Epic 82, AD-311; story 98.3): an Auth Tab, which
    /// hands the callback back as the activity's result rather than as an
    /// intent another app could claim (`web_auth::start_in`).
    fn start_web_auth(&self, url: &str, callback_scheme: &str) -> Result<(), CoreError> {
        if crate::web_auth::sheet_can_deliver(callback_scheme) {
            crate::web_auth::start(url, callback_scheme)
        } else {
            self.open_url(url)
        }
    }

    fn notify(&self, title: &str, body: &str, target: &NotifyTarget) -> Result<(), CoreError> {
        use tauri_plugin_notification::NotificationExt;

        record_last_notify_target(target);
        crate::notify_permission::needed();
        let app = NOTIFY_APP.get().ok_or_else(|| {
            CoreError::Unsupported("notification app handle is not set (headless)".to_owned())
        })?;
        app.notification()
            .builder()
            .title(title)
            .body(body)
            .show()
            .map_err(|e| CoreError::Internal(format!("could not post notification: {e}")))
    }

    /// Android has no app badge to set: a launcher that shows one counts the
    /// app's notifications itself.
    fn set_badge_count(&self, _count: Option<u32>) -> Result<(), CoreError> {
        Ok(())
    }

    /// The manifest does this for the whole app (`android:allowBackup="false"`
    /// and `data_extraction_rules.xml`, which exclude every domain from cloud
    /// backup and device transfer), so there is nothing to do per path.
    fn exclude_from_backup(&self, _path: &Path) -> Result<(), CoreError> {
        Ok(())
    }

    fn sidecar_path(&self, name: &str) -> Result<PathBuf, CoreError> {
        Err(CoreError::Unsupported(format!(
            "sidecar {name:?} is not available on Android"
        )))
    }
}

/// The logical sidecar name for the Beeper `bbctl` CLI (Story 6.7). Resolved per-arch
/// next to the executable via [`Platform::sidecar_path`].
const BBCTL_SIDECAR_NAME: &str = "bbctl";

/// The desktop [`BbctlRunner`] (Story 6.7, FR-29). `is_available` is simply whether
/// the `bbctl` sidecar resolves; `run` spawns it via `tokio::process` on the resolved
/// path — no `tauri-plugin-shell`, no `externalBin`, no new capability.
///
/// The runner **pipes AND reads BOTH stdout and stderr** (bbctl is a Go CLI that logs
/// progress/markers to stderr), merging their lines through `on_line`. It honors an
/// `on_line` `Stop` by ending the read promptly and returning
/// [`BbctlRunExit::StoppedEarly`] — it does NOT `child.wait()` and does NOT kill the
/// child (a `bbctl run` daemon keeps running, launch-and-leave). A single non-UTF-8
/// line is skipped (NOT treated as clean EOF), and the reader keeps going.
/// Aborts the wrapped task when dropped. Wraps the `bbctl` stdout/stderr reader
/// tasks so they are torn down whenever the `run` future is dropped — including a
/// `bbctl_run_cancel` that aborts the driver task mid-stream — leaving no reader
/// task or pipe fd leaked. The launched `bbctl run` daemon itself is untouched
/// (launch-and-leave); only keeper's readers stop.
struct AbortOnDrop(tokio::task::JoinHandle<()>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        self.0.abort();
    }
}

pub struct DesktopBbctlRunner {
    platform: Arc<dyn Platform>,
}

impl DesktopBbctlRunner {
    /// Construct a runner sharing the app's platform port (for sidecar resolution).
    pub fn new(platform: Arc<dyn Platform>) -> Self {
        Self { platform }
    }
}

impl keeper_matrix::bridges::bbctl::BbctlRunner for DesktopBbctlRunner {
    fn is_available(&self) -> bool {
        self.platform.sidecar_path(BBCTL_SIDECAR_NAME).is_ok()
    }

    async fn run(
        &self,
        args: Vec<String>,
        mut on_line: Box<dyn FnMut(&str) -> keeper_matrix::bridges::bbctl::LineControl + Send>,
    ) -> Result<keeper_matrix::bridges::bbctl::BbctlRunExit, BridgeError> {
        use keeper_matrix::bridges::bbctl::{BbctlRunExit, LineControl};
        use tokio::io::{AsyncBufReadExt, BufReader};

        let path = self
            .platform
            .sidecar_path(BBCTL_SIDECAR_NAME)
            .map_err(|e| BridgeError::Bbctl(format!("bbctl is unavailable: {e}")))?;

        let mut child = tokio::process::Command::new(&path)
            .args(&args)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .spawn()
            .map_err(|e| BridgeError::Bbctl(format!("could not launch bbctl: {e}")))?;

        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| BridgeError::Bbctl("could not capture bbctl stdout".to_owned()))?;
        let stderr = child
            .stderr
            .take()
            .ok_or_else(|| BridgeError::Bbctl("could not capture bbctl stderr".to_owned()))?;

        // Merge stdout + stderr lines onto one channel so a single `on_line` loop
        // sees both streams in arrival order. Each reader task streams `Vec<u8>`
        // lines (byte-level so a non-UTF-8 line is skipped, never a false EOF).
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel::<Vec<u8>>();
        let out_tx = tx.clone();
        // Wrapped in `AbortOnDrop` so the readers are torn down whenever this `run`
        // future is dropped (early stop OR a driver-cancel), never leaking.
        let _out_reader = AbortOnDrop(tokio::spawn(async move {
            let mut reader = BufReader::new(stdout);
            let mut buf = Vec::new();
            loop {
                buf.clear();
                match reader.read_until(b'\n', &mut buf).await {
                    Ok(0) => break,
                    Ok(_) => {
                        if out_tx.send(buf.clone()).is_err() {
                            break;
                        }
                    }
                    // A read error ends this stream only — never treated as the
                    // whole run's clean EOF.
                    Err(_) => break,
                }
            }
        }));
        let _err_reader = AbortOnDrop(tokio::spawn(async move {
            let mut reader = BufReader::new(stderr);
            let mut buf = Vec::new();
            loop {
                buf.clear();
                match reader.read_until(b'\n', &mut buf).await {
                    Ok(0) => break,
                    Ok(_) => {
                        if tx.send(buf.clone()).is_err() {
                            break;
                        }
                    }
                    Err(_) => break,
                }
            }
        }));

        // Consume merged lines. A `Stop` resolves `StoppedEarly` immediately —
        // WITHOUT `child.wait()` and WITHOUT killing the child (launch-and-leave).
        let mut early_stop = false;
        while let Some(raw) = rx.recv().await {
            // Decode lossily; a non-UTF-8 line is not an EOF — we still get a line
            // (replacement chars) and keep reading.
            let line = String::from_utf8_lossy(&raw);
            let trimmed = line.trim_end_matches(['\n', '\r']);
            if trimmed.is_empty() {
                continue;
            }
            if on_line(trimmed) == LineControl::Stop {
                early_stop = true;
                break;
            }
        }

        if early_stop {
            // Leave the child running; the reader tasks are aborted when their
            // `AbortOnDrop` guards drop at scope exit. A `bbctl_run_cancel` that
            // aborts the driver task mid-stream drops this whole future — and with
            // it the guards — so the readers never leak either.
            return Ok(BbctlRunExit::StoppedEarly);
        }

        // Both streams reached EOF (the process is exiting) — reap the status.
        let status = child
            .wait()
            .await
            .map_err(|e| BridgeError::Bbctl(format!("bbctl did not exit cleanly: {e}")))?;
        Ok(BbctlRunExit::Exited(status.code().unwrap_or(-1)))
    }
}

/// The single `CoreError -> IpcError` mapping (AD-21). Every fallible command
/// funnels its errors through here exactly once.
pub(crate) fn to_ipc_error(err: CoreError) -> IpcError {
    let (code, retriable) = match &err {
        CoreError::Platform(PlatformError::Unsupported(_)) | CoreError::Unsupported(_) => {
            (IpcErrorCode::Unsupported, false)
        }
        CoreError::NotBuilt(_) => (IpcErrorCode::Unsupported, false),
        CoreError::Platform(PlatformError::DirUnavailable(_)) => (IpcErrorCode::Internal, false),
        CoreError::Platform(PlatformError::Keychain(_) | PlatformError::Keystore(_)) => {
            (IpcErrorCode::Internal, false)
        }
        // Story 14.7: backup exclusion is best-effort hardening — keeper-core logs and
        // swallows it at every call site, so it should never reach a command edge. If it
        // ever does, it is an internal, non-retriable condition (mirrors Keychain).
        CoreError::Platform(PlatformError::BackupExclusion(_)) => (IpcErrorCode::Internal, false),
        // A page the system would not open: as before, an internal failure
        // (its message now says only what kind, R522).
        CoreError::Platform(PlatformError::NotOpened(_)) => (IpcErrorCode::Internal, false),
        CoreError::Internal(_) => (IpcErrorCode::Internal, false),
        CoreError::Auth(AuthError::ServerUnreachable(_)) => (IpcErrorCode::ServerUnreachable, true),
        // The server did not answer before the browser opened: the message
        // is the sentence naming it, retriable once the network allows.
        CoreError::Auth(AuthError::NoAnswer(_)) => (IpcErrorCode::NoAnswer, true),
        CoreError::Auth(AuthError::InvalidCredentials) => (IpcErrorCode::InvalidCredentials, false),
        CoreError::Auth(AuthError::UnsupportedLoginType(_)) => {
            (IpcErrorCode::UnsupportedLoginType, false)
        }
        CoreError::Auth(AuthError::SlidingSyncUnsupported) => {
            (IpcErrorCode::SlidingSyncUnsupported, false)
        }
        // OIDC not offered by the homeserver: nothing to retry — the user must
        // pick a different login mechanism.
        CoreError::Auth(AuthError::OAuthUnsupported) => (IpcErrorCode::OauthUnsupported, false),
        // A cancelled / timed-out / failed OIDC flow is retriable: the user can
        // start the browser sign-in again.
        CoreError::Auth(AuthError::OAuthCancelled) => (IpcErrorCode::OauthCancelled, true),
        CoreError::Auth(AuthError::OAuthTimedOut) => (IpcErrorCode::OauthTimedOut, true),
        CoreError::Auth(AuthError::OAuthFailed(_)) => (IpcErrorCode::OauthFailed, true),
        // Every Beeper failure (non-2xx / timeout / transport / shape change /
        // abandoned flow / JWT-login rejection) collapses to this one retriable
        // code: the UI returns to the email step to start a fresh flow.
        CoreError::Auth(AuthError::BeeperUnavailable(_)) => (IpcErrorCode::BeeperUnavailable, true),
        // Any account activation / sync-start failure is retriable: the
        // frontend can attempt the subscribe again.
        CoreError::Account(
            AccountError::SessionMissing
            | AccountError::RestoreFailed(_)
            | AccountError::SyncStart(_),
        ) => (IpcErrorCode::SyncUnavailable, true),
        // A merged-inbox stream start failure is retriable: the frontend can
        // re-subscribe the inbox.
        CoreError::Inbox(InboxError::StreamStart(_)) => (IpcErrorCode::SyncUnavailable, true),
        // A room-not-found or timeline-build failure is retriable: the frontend
        // can attempt the subscribe again.
        CoreError::Timeline(TimelineError::RoomNotFound | TimelineError::Build(_)) => {
            (IpcErrorCode::TimelineUnavailable, true)
        }
        // Any enqueue-time send failure is retriable: the frontend can attempt
        // the send/retry again. Asynchronous delivery failures never reach here —
        // they surface as the `Failed` send-state on the timeline item.
        CoreError::Send(
            SendError::RoomNotFound
            | SendError::NoOpenTimeline
            | SendError::EchoNotFound
            | SendError::NotSure
            | SendError::Dispatch(_)
            | SendError::Upload(_),
        ) => (IpcErrorCode::SendFailed, true),
        // A reply/edit target that isn't in the live timeline, an edit of a
        // non-own/non-text message, or an approve of an empty draft is *not*
        // retriable — re-issuing the same request won't help (Story 3.4, 7.3).
        // Same `SendFailed` code, `false`. The empty-body guard exists so the
        // frontend's catch retains the draft rather than clearing unsent text.
        CoreError::Send(
            SendError::TargetNotFound
            | SendError::NotEditable
            | SendError::EmptyBody
            | SendError::NotEncrypted,
        ) => (IpcErrorCode::SendFailed, false),
        // Any verification failure (crypto not ready / flow not found / SDK action
        // failure) is retriable: the user can restart verification.
        CoreError::Verification(
            VerificationError::Unavailable(_)
            | VerificationError::FlowNotFound
            | VerificationError::Action(_),
        ) => (IpcErrorCode::VerificationFailed, true),
        // Key-backup errors carry *named* codes so an invalid recovery key is
        // never a generic failure (FR-14): a malformed key and a
        // well-formed-but-wrong key are distinguished, and an existing-backup
        // race offers restore. All are retriable — the user can try again.
        CoreError::Backup(BackupError::MalformedRecoveryKey) => {
            (IpcErrorCode::BackupMalformedKey, true)
        }
        CoreError::Backup(BackupError::IncorrectRecoveryKey) => {
            (IpcErrorCode::BackupIncorrectKey, true)
        }
        CoreError::Backup(BackupError::AlreadyExistsOnServer) => (IpcErrorCode::BackupExists, true),
        CoreError::Backup(
            BackupError::Unavailable(_) | BackupError::RestoreFailed(_) | BackupError::Action(_),
        ) => (IpcErrorCode::BackupFailed, true),
        // A best-effort receipt/typing signal dispatch failure (Story 3.9, AD-14).
        // In practice receipts/typing are swallowed in the core (never surfaced),
        // so this arm keeps the funnel exhaustive; if one ever surfaces it is a
        // non-retriable, best-effort signal failure.
        CoreError::Signal(SignalError::Dispatch(_)) => (IpcErrorCode::SignalDispatchFailed, false),
        // Media resolution/fetch errors never reach the IPC command surface —
        // decrypted bytes travel only over the `keeper-media://` protocol, which
        // maps these to HTTP status codes itself (Story 3.6, AD-4). This arm keeps
        // the funnel exhaustive; a media failure is an internal, non-retriable IPC
        // error should one ever surface here.
        CoreError::Media(MediaError::NotFound | MediaError::Fetch(_)) => {
            (IpcErrorCode::Internal, false)
        }
        // Archive Sqlite/serialization errors (Story 5.1) surface only at archive
        // setup and never cross the IPC command surface — a runtime write failure is
        // swallowed inside the writer task. This arm keeps the funnel exhaustive: an
        // internal, non-retriable IPC error should one ever reach here.
        CoreError::Archive(ArchiveError::Sqlite(_) | ArchiveError::Serialization(_)) => {
            (IpcErrorCode::Internal, false)
        }
        // An export IO failure (Story 5.5) — e.g. a read-only destination folder — is
        // surfaced to the export UI's persistent alert. Marked retriable: the user
        // can pick a writable destination and start the export again. (Terminal
        // export failures are normally streamed on the `Failed` batch; this arm
        // covers the `export_start`-time / synchronous-setup path.)
        CoreError::Archive(ArchiveError::ExportIo(_)) => (IpcErrorCode::Internal, true),
        // A malformed embedded bridge data file (Story 6.1) is an internal invariant
        // violation, not a user-actionable retry — the JSON is compiled in. The
        // Bridges view shows an error state and there is nothing to retry.
        CoreError::Bridge(BridgeError::Data(_)) => (IpcErrorCode::Internal, false),
        // Bridge discovery (Story 6.2) against an account that is not live — the
        // account must be activated first. Not user-actionable as a retry.
        CoreError::Bridge(BridgeError::AccountNotFound(_)) => (IpcErrorCode::Internal, false),
        // A total bridge-discovery transport failure (Story 6.2) — the homeserver
        // may be transiently unreachable. Retriable: the Bridges view can retry.
        CoreError::Bridge(BridgeError::Discovery(_)) => (IpcErrorCode::SyncUnavailable, true),
        // A native bridge-login provisioning failure (Story 6.3) — the bridge
        // returned an error, no provisioning API was reachable, or a step failed.
        // Retriable: the login Sheet offers Retry. The message is the bridge's own
        // verbatim text.
        CoreError::Bridge(BridgeError::Provisioning(_)) => (IpcErrorCode::SyncUnavailable, true),
        // A Bridge Bot fallback-login failure (Story 6.4) — the bot didn't respond,
        // its reply couldn't be classified, or the bot DM couldn't be resolved.
        // Retriable, mirroring the provisioning arm: the login Sheet offers Retry and
        // the message is the bot's own verbatim text.
        CoreError::Bridge(BridgeError::Bot(_)) => (IpcErrorCode::SyncUnavailable, true),
        // A bbctl self-hosted-bridge run failure or refusal (Story 6.7) — a
        // non-Beeper gate, an unsupported network, an absent sidecar, or a bbctl
        // process error. Retriable: the run Sheet offers Retry. The message is
        // bbctl's own verbatim text (or keeper's honest gate/install reason).
        CoreError::Bridge(BridgeError::Bbctl(_)) => (IpcErrorCode::SyncUnavailable, true),
        // A rejected recording destination (Story 19.5) — the validate-on-Start
        // pre-flight blocked capture before any session folder or sidecar
        // existed. Retriable, mirroring the `ExportIo` destination arm: the user
        // can free space or choose another folder and press Start again. The
        // message is the rejection's actionable, secret-free `Display`.
        CoreError::Recording(RecordingError::DestinationInvalid { .. }) => {
            (IpcErrorCode::Internal, true)
        }
        // A rejected recording path template (Story 40.2). NOT retriable: the
        // request carried a template that cannot parse, so resubmitting it can
        // only fail identically — the user edits the field, and the message is
        // the parse reason telling them what to edit. Its own code rather than
        // `internal` for the reason `NotesInvalid` carries: the input is what is
        // wrong, and a surface that can name the fault must be able to tell this
        // apart from a backend failure it should not blame the user for.
        CoreError::Recording(RecordingError::TemplateInvalid { .. }) => {
            (IpcErrorCode::RecordingTemplateInvalid, false)
        }
        // Other recording errors (Story 16.2) do not cross the IPC command surface
        // in this story — the recording session machine and its `keeper-rec` port
        // are driven shell-side, not from a command. This arm keeps the funnel
        // exhaustive; a dedicated recording IPC surface (with its own honest codes)
        // arrives in a later recording story (16.3+). Until then, an internal,
        // non-retriable error.
        CoreError::Recording(_) => (IpcErrorCode::Internal, false),
        // Notes (Phase 5). The split is the one the phase's build contract fixes,
        // and it is a real distinction rather than a formality: a malformed name,
        // space query, template or frontmatter block is something the CALLER can
        // fix, so it is `InvalidInput` and the surface can say what to change. A
        // missing note or an unknown vault is not — by the time a notes command
        // runs, both ids came from a view model keeper itself produced, so either
        // one means the index and the caller disagree, which is internal.
        CoreError::Notes(
            NotesError::Frontmatter { .. }
            | NotesError::Name(_)
            | NotesError::Query { .. }
            | NotesError::Template(_),
        ) => (IpcErrorCode::NotesInvalid, false),
        CoreError::Notes(NotesError::NotFound(_) | NotesError::VaultUnknown(_)) => {
            (IpcErrorCode::Internal, false)
        }
    };
    IpcError {
        code,
        message: err.to_string(),
        account_id: None,
        retriable,
    }
}

/// Run a blocking body on the runtime's blocking pool and await it (AD-34-5).
///
/// Tauri v2 invokes a non-`async` `#[tauri::command]` on the main thread, which on
/// macOS is the same thread `startDragging` resolves to `performWindowDragWithEvent`
/// on — so a `read_dir`/`stat`/`keeper.db` read there is a window that will not
/// move while it runs. Marking the command `async` gets it off the main thread, but
/// it then occupies a runtime worker for the duration, which is what starves
/// messaging (the same reason [`export_start`] hands its job to
/// `tokio::task::spawn_blocking`). Both hazards go away by handing the synchronous
/// body to the blocking pool.
///
/// A join failure means the body panicked or the runtime is shutting down; neither
/// is retriable, so it funnels through [`to_ipc_error`] as `Internal`.
pub(crate) async fn off_async_runtime<T, F>(body: F) -> Result<T, IpcError>
where
    F: FnOnce() -> T + Send + 'static,
    T: Send + 'static,
{
    tokio::task::spawn_blocking(body).await.map_err(|error| {
        to_ipc_error(CoreError::Internal(format!(
            "a blocking command task failed: {error}"
        )))
    })
}

/// Read a required raw-string request header (ASCII value), mapping a missing /
/// non-ASCII value to a retriable `SendFailed` IPC error. Used by the raw-body
/// pasted-attachment command for `accountId`/`roomId`/`mime` (all ASCII).
pub(crate) fn required_header(
    headers: &tauri::http::HeaderMap,
    name: &str,
) -> Result<String, IpcError> {
    headers
        .get(name)
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned)
        .ok_or_else(|| {
            to_ipc_error(CoreError::Send(SendError::Upload(format!(
                "pasted attachment is missing the `{name}` header"
            ))))
        })
}

/// Read an optional percent-encoded request header and decode it back to a UTF-8
/// string (`None` when absent or malformed). Used for `filename`/`caption`, which
/// may contain non-ASCII that an ASCII-only header value cannot carry verbatim.
pub(crate) fn decode_header(headers: &tauri::http::HeaderMap, name: &str) -> Option<String> {
    let raw = headers.get(name)?.to_str().ok()?;
    percent_encoding::percent_decode_str(raw)
        .decode_utf8()
        .ok()
        .map(|cow| cow.into_owned())
        .filter(|s| !s.is_empty())
}

/// Whether `data_dir` is currently open for account settings preview and sync
/// work (Story S2 single lock seam). Plain unprotected devices always return
/// `true`; locked protected devices fail closed (`false`).
#[must_use]
pub(crate) fn may_work_now(data_dir: &Path) -> bool {
    #[cfg(test)]
    if test_shut::is_shut(data_dir) {
        return false;
    }
    !keeper_keyed::is_dir_shut(data_dir)
}

/// Plain refusal sentence when [`may_work_now`] is `false`.
#[must_use]
pub(crate) fn locked_sentence() -> &'static str {
    keeper_keyed::Why::Locked.sentence()
}

/// Current wall-clock time in milliseconds since the Unix epoch (UTC).
///
/// A skewed clock is clamped (never panics), but the anomaly is surfaced via
/// `tracing` rather than swallowed — a silently-wrong timestamp is a debugging
/// trap for later timeline-ordering stories that consume `ts`.
pub(crate) fn now_ms() -> i64 {
    match SystemTime::now().duration_since(UNIX_EPOCH) {
        Ok(d) => i64::try_from(d.as_millis()).unwrap_or_else(|_| {
            tracing::warn!("system clock beyond i64::MAX ms; clamping timestamp to i64::MAX");
            i64::MAX
        }),
        Err(_) => {
            tracing::warn!("system clock is before the Unix epoch; clamping timestamp to 0");
            0
        }
    }
}

#[cfg(test)]
pub(crate) mod test_shut {
    use std::collections::HashMap;
    use std::path::{Path, PathBuf};
    use std::sync::{LazyLock, Mutex, PoisonError};

    static SHUT_DIRS: LazyLock<Mutex<HashMap<PathBuf, usize>>> =
        LazyLock::new(|| Mutex::new(HashMap::new()));

    fn key(dir: &Path) -> PathBuf {
        std::fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf())
    }

    pub(crate) struct Guard(PathBuf);

    impl Drop for Guard {
        fn drop(&mut self) {
            let mut map = SHUT_DIRS.lock().unwrap_or_else(PoisonError::into_inner);
            if let Some(count) = map.get_mut(&self.0) {
                *count = count.saturating_sub(1);
                if *count == 0 {
                    map.remove(&self.0);
                }
            }
        }
    }

    pub(crate) fn shut(dir: &Path) -> Guard {
        let k = key(dir);
        let mut map = SHUT_DIRS.lock().unwrap_or_else(PoisonError::into_inner);
        *map.entry(k.clone()).or_insert(0) += 1;
        Guard(k)
    }

    pub(crate) fn is_shut(dir: &Path) -> bool {
        let k = key(dir);
        let map = SHUT_DIRS.lock().unwrap_or_else(PoisonError::into_inner);
        map.keys().any(|root| k.starts_with(root))
    }
}
