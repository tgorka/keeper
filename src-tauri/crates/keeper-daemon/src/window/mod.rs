//! The `window` module (story E05 S2, decision D-1): keeper's window,
//! attached to `keeperd` in daemon mode, reaches the agents server keeperd
//! owns — the Agents window, pairing, drives, the device's name, Settings'
//! proposal statuses — through four operations over its socket pair, as the
//! person.
//!
//! - `window.call` runs one of the window's commands ([`calls`]) on
//!   keeperd's `Hq`, its arguments named as the window's Rust command names
//!   them. A command's refusal travels in the answer (`error`), with the
//!   agents server's own sentence: the envelope would answer an error with
//!   keeper's fixed sentence alone.
//! - `window.subscribe`, `window.next` and `window.unsubscribe` follow one
//!   of the window's streams ([`streams`]) as a bounded long poll.
//!
//! Every operation is `decide` or `secret`: the wire dispatcher keeps every
//! door out of them, so on `wire.sock` each answers `NOT_FOUND`, the bytes
//! of an unknown id (E05-REQ-06). Only `keeperd` composes the module, never
//! the embedded runtime (the window's own commands run its own `Hq` there).
//! The settings the agents server reads (D-3) are written to
//! `wire/state.db` and fed to keeper-core through its account-layer slot;
//! no command here writes `keeper.db`.

pub mod arrivals;
pub mod calls;
pub mod drives;
pub mod settings_preview;
pub mod show;
pub mod streams;

use std::path::PathBuf;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use keeper_daemon_api::window::{
    WindowCall, WindowDone, WindowError, WindowNext, WindowShowInput, WindowSubscribe,
    WindowUnsubscribe, WINDOW_MODULE, WINDOW_OPERATIONS, WINDOW_SHOW,
};
use keeper_hq_client::{Hq, HqError};
use keeper_runtime::WeakLocalDispatcher;
use keeper_runtime_api::{Bindings, Contributions, ErrorCode, Manifest, Module, OpError};
use serde::{Deserialize, Serialize};

use crate::drives::Drives;
use crate::state::StateStore;
use crate::Core;

pub use show::{ShowDeliver, ShowHost};
pub use streams::{Bounds, Subscriptions};

/// What the window's commands run over in `keeperd`.
pub struct WindowHost {
    /// keeperd's agents server; `None` in a keeperd with none (a test's).
    pub hq: Option<Arc<Hq>>,
    /// `wire/state.db`: the agents server's settings (D-3).
    pub store: Arc<StateStore>,
    /// The inner core over keeperd's `Hq` (the wire's view of the domains).
    pub inner: Arc<Core>,
    pub data_dir: PathBuf,
    /// The drives' drivers: the write-back cards and *Sync now*'s wake.
    pub drives: Arc<Drives>,
    /// The agents server's keys a settings file sets: the file keeps
    /// deciding them ([`crate::daemon_hq::apply_agent_layers`]).
    pub file_set: Vec<&'static str>,
    /// The uploads running, and those asked to stop, by the run id the
    /// window gave them.
    pub(crate) uploads: Uploads,
    /// Bumped when a held drive's folder or roles change through the
    /// window: the `files_held` stream reads the list again.
    pub(crate) held_moved: tokio::sync::watch::Sender<u64>,
    /// The latest resolved `settings/keeper.toml` layer from `keeperd`'s `Hq`,
    /// streamed to the window over `drive_settings`.
    pub(crate) drive_settings: tokio::sync::watch::Sender<Option<keeper_core::config::DriveLayers>>,
    /// Serializes Story S2 opt-in, opt-out, and background follower binding
    /// so `set_opt_in` and `follow_opt_in` never interleave or race opt-out.
    pub(crate) opt_in_gate: Arc<tokio::sync::Mutex<()>>,
    /// Monotonic epoch bumped by `hq_server_forget` and
    /// `account_settings_preview_forget` under `opt_in_gate` so any queued
    /// `account_settings_preview_opt_in` that entered before or during a
    /// server/account forget is rejected instead of restoring consent.
    pub(crate) opt_in_epoch: std::sync::atomic::AtomicU64,
    /// Read-only OIDC principal state reader bound to `keeperd`'s descriptor
    /// and secret store so Story S2 consent is disqualified whenever an
    /// account is configured without a matching signed-in principal.
    pub(crate) subject_reader: Option<crate::daemon_hq::SubjectReader>,
    /// Immediate quiet re-check wake for `DaemonHq`'s closed-keyring retry
    /// loop (bounded by a cooldown) when a window opens Settings.
    pub(crate) retry_wake: Option<Arc<dyn Fn() + Send + Sync>>,
}

/// The window's uploads in keeperd (the security review): each runs on a
/// blocking thread that checks its own cancel token before its next file.
///
/// - A run is registered ([`Uploads::register`]) before its subscription and
///   task exist, under an id of its own (two runs may share the window's run
///   id), and is forgotten when its [`UploadTicket`] drops: in the blocking
///   job once it ends, or with the task when it is aborted before the job
///   starts.
/// - It is asked to stop by `files_upload_cancel` (every run of that run
///   id; one that comes before its run is kept for it), by its subscription's
///   end (unsubscribed, the window detached), and by keeperd's stop ([`Uploads::cancel_all`]), which also refuses every
///   later registration and then waits for the runs ([`Uploads::wait`]).
#[derive(Clone, Default)]
pub struct Uploads(Arc<Mutex<UploadSets>>);

#[derive(Default)]
struct UploadSets {
    next: u64,
    stopping: bool,
    runs: std::collections::HashMap<u64, UploadRun>,
    /// The run ids asked to stop that no run had then, the oldest first: the
    /// window's upload and its stop are two calls, and either may come first.
    early: std::collections::VecDeque<String>,
}

/// How many stops without a run are kept. One that came after its run's end
/// stays among them until others push it out.
const EARLY_STOPS: usize = 32;

struct UploadRun {
    run_id: String,
    cancel: Arc<std::sync::atomic::AtomicBool>,
}

/// One registered upload: its cancel token, and its registration, which
/// ends when this drops.
pub struct UploadTicket {
    uploads: Uploads,
    id: u64,
    cancel: Arc<std::sync::atomic::AtomicBool>,
}

impl UploadTicket {
    /// Whether this run was asked to stop.
    #[must_use]
    pub fn cancelled(&self) -> bool {
        self.cancel.load(std::sync::atomic::Ordering::Acquire)
    }

    /// A handle that asks this run to stop (its subscription's end).
    pub fn stopper(&self) -> impl FnOnce() + Send + 'static {
        let cancel = Arc::clone(&self.cancel);
        move || cancel.store(true, std::sync::atomic::Ordering::Release)
    }
}

impl Drop for UploadTicket {
    fn drop(&mut self) {
        self.uploads.lock().runs.remove(&self.id);
    }
}

impl Uploads {
    fn lock(&self) -> std::sync::MutexGuard<'_, UploadSets> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Register a run of the window's `run_id`; `None` once keeperd is
    /// stopping (no upload starts then).
    #[must_use]
    pub fn register(&self, run_id: &str) -> Option<UploadTicket> {
        let mut sets = self.lock();
        if sets.stopping {
            return None;
        }
        sets.next += 1;
        let id = sets.next;
        let early = sets.early.iter().position(|asked| asked == run_id);
        let stopped = early.and_then(|at| sets.early.remove(at)).is_some();
        let cancel = Arc::new(std::sync::atomic::AtomicBool::new(stopped));
        sets.runs.insert(
            id,
            UploadRun {
                run_id: run_id.to_owned(),
                cancel: Arc::clone(&cancel),
            },
        );
        Some(UploadTicket {
            uploads: self.clone(),
            id,
            cancel,
        })
    }

    /// Ask every run of the window's `run_id` to stop before its next file,
    /// or the next one of that id before its first, when none has begun.
    pub fn cancel(&self, run_id: &str) {
        let mut sets = self.lock();
        let mut begun = false;
        for run in sets.runs.values().filter(|run| run.run_id == run_id) {
            run.cancel.store(true, std::sync::atomic::Ordering::Release);
            begun = true;
        }
        if !begun {
            if sets.early.len() == EARLY_STOPS {
                sets.early.pop_front();
            }
            sets.early.push_back(run_id.to_owned());
        }
    }

    /// keeperd is stopping: every run is asked to stop, and no other is
    /// registered from now on.
    pub fn cancel_all(&self) {
        let mut sets = self.lock();
        sets.stopping = true;
        for run in sets.runs.values() {
            run.cancel.store(true, std::sync::atomic::Ordering::Release);
        }
    }

    /// How many runs are registered.
    #[must_use]
    pub fn running(&self) -> usize {
        self.lock().runs.len()
    }

    /// Wait up to `within` for every run to end: `false` when one still runs.
    pub async fn wait(&self, within: std::time::Duration) -> bool {
        let until = tokio::time::Instant::now() + within;
        while self.running() > 0 {
            if tokio::time::Instant::now() >= until {
                return false;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        true
    }
}

impl WindowHost {
    #[must_use]
    pub fn new(
        hq: Option<Arc<Hq>>,
        store: Arc<StateStore>,
        inner: Arc<Core>,
        drives: Arc<Drives>,
        file_set: Vec<&'static str>,
    ) -> Self {
        let data_dir = store.data_dir().to_path_buf();
        drives::clear_staged(&data_dir);
        Self {
            hq,
            store,
            inner,
            data_dir,
            drives,
            file_set,
            uploads: Uploads::default(),
            held_moved: tokio::sync::watch::channel(0).0,
            drive_settings: tokio::sync::watch::channel(keeper_core::config::drive_layers()).0,
            opt_in_gate: Arc::new(tokio::sync::Mutex::new(())),
            opt_in_epoch: std::sync::atomic::AtomicU64::new(0),
            subject_reader: None,
            retry_wake: None,
        }
    }

    /// Attach a read-only OIDC subject reader so Story S2 window calls verify
    /// subject-scoped consent against the signed-in principal.
    #[must_use]
    pub fn with_subject_reader(mut self, reader: crate::daemon_hq::SubjectReader) -> Self {
        self.subject_reader = Some(reader);
        self
    }

    /// Attach a wake callback for `DaemonHq`'s closed-keyring retry loop.
    #[must_use]
    pub fn with_retry_wake(mut self, wake: Arc<dyn Fn() + Send + Sync>) -> Self {
        self.retry_wake = Some(wake);
        self
    }

    /// Nudge `DaemonHq`'s closed-keyring retry loop if configured.
    pub(crate) fn wake_retry(&self) {
        if let Some(wake) = &self.retry_wake {
            wake();
        }
    }

    /// Publish the latest resolved `settings/keeper.toml` layer to any
    /// attached window subscribed to `drive_settings`.
    pub(crate) fn set_drive_settings(&self, layers: Option<keeper_core::config::DriveLayers>) {
        // The first look at the drive mostly finds what the window was told already: told again,
        // it would read all of its settings anew for nothing.
        self.drive_settings.send_if_modified(|told| {
            let moved = *told != layers;
            *told = layers;
            moved
        });
    }

    /// Subscribe to `keeperd`'s resolved `settings/keeper.toml` layer.
    pub(crate) fn drive_settings(
        &self,
    ) -> tokio::sync::watch::Receiver<Option<keeper_core::config::DriveLayers>> {
        self.drive_settings.subscribe()
    }

    /// A held drive's folder or roles changed: the `files_held` stream
    /// reads the list again and companion neighbour state is invalidated.
    pub(crate) fn held_moved(&self) {
        self.held_moved.send_modify(|at| *at = at.wrapping_add(1));
        self.inner.notify_drives_changed();
    }

    /// keeperd's agents server, or why there is none.
    pub(crate) fn hq(&self) -> Result<Arc<Hq>, WindowError> {
        self.hq.clone().ok_or_else(no_agents_server)
    }

    /// Feed keeper-core `wire/state.db`'s agents keys again (after a write).
    pub(crate) fn apply_layers(&self) {
        crate::daemon_hq::apply_agent_layers(&self.store, &self.file_set);
    }

    /// The window's uploads.
    #[must_use]
    pub fn uploads(&self) -> &Uploads {
        &self.uploads
    }
}

/// The refusal with no agents server in keeperd.
#[must_use]
pub fn no_agents_server() -> WindowError {
    WindowError {
        code: ErrorCode::Unavailable.as_str().to_owned(),
        reason: "no_agents_server".to_owned(),
        detail: "keeper's background service holds no agents server".to_owned(),
        retryable: false,
    }
}

/// An agents server's refusal as the window shows it: its sentence, and
/// retryable while what was asked for is still arriving.
#[must_use]
pub fn hq_refusal(error: &HqError) -> WindowError {
    WindowError {
        code: ErrorCode::Internal.as_str().to_owned(),
        reason: "hq".to_owned(),
        detail: error.to_string(),
        retryable: matches!(error, HqError::Arriving(_)),
    }
}

/// A refusal in words (`reason` its kind).
#[must_use]
pub fn refusal(reason: &str, detail: impl Into<String>, retryable: bool) -> WindowError {
    WindowError {
        code: ErrorCode::Internal.as_str().to_owned(),
        reason: reason.to_owned(),
        detail: detail.into(),
        retryable,
    }
}

/// What a spoken turn's stream (`spoken_answer`) hands the window's voice
/// turn, item by item, as keeper-core's `SpokenStep`s say it, after the
/// send itself (`sent`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum SpokenItem {
    /// The question was written: the session, the question as sent, and the
    /// agent's name.
    Sent {
        database: String,
        session_id: String,
        question: String,
        agent_name: String,
    },
    FirstText {
        after_ms: u64,
    },
    Anchored,
    Sentence {
        text: String,
        end: usize,
    },
    Complete {
        #[serde(default)]
        rest: Option<SpokenSentence>,
    },
    Failed {
        why: String,
    },
}

/// One sentence of a spoken answer, as keeper-core's `Sentence`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SpokenSentence {
    pub text: String,
    pub end: usize,
}

/// An upload's stream (`files_upload`): each file's progress, then the
/// run's answer.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum UploadItem {
    Progress { step: serde_json::Value },
    Done { run: serde_json::Value },
}

/// The agents server's directory of this person's devices as keeperd's
/// replicas hold it (keeper-core's `device_name::DirectoryRead`), so the
/// window's rename plans against it (`device_directory`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum DeviceDirectory {
    Read {
        taken: Vec<String>,
        instances: Vec<(String, String)>,
        bound: Option<String>,
        enrolled: Option<String>,
        pinned: Option<String>,
    },
    Unread {
        database: Option<String>,
        host_unknown: bool,
    },
}

impl From<keeper_core::device_name::DirectoryRead> for DeviceDirectory {
    fn from(read: keeper_core::device_name::DirectoryRead) -> Self {
        match read {
            Ok(directory) => Self::Read {
                taken: directory.taken,
                instances: directory.instances,
                bound: directory.bound,
                enrolled: directory.enrolled,
                pinned: directory.pinned,
            },
            Err(unread) => Self::Unread {
                database: unread.database,
                host_unknown: unread.host_unknown,
            },
        }
    }
}

impl From<DeviceDirectory> for keeper_core::device_name::DirectoryRead {
    fn from(directory: DeviceDirectory) -> Self {
        match directory {
            DeviceDirectory::Read {
                taken,
                instances,
                bound,
                enrolled,
                pinned,
            } => Ok(keeper_core::device_name::Directory {
                taken,
                instances,
                bound,
                enrolled,
                pinned,
            }),
            DeviceDirectory::Unread {
                database,
                host_unknown,
            } => Err(keeper_core::device_name::Unread {
                database,
                host_unknown,
            }),
        }
    }
}

/// The `window` module: keeperd's four person-only window operations plus
/// `window.show` (CV/AD-7). In embedded mode, composed with `host: None` so
/// `window.show` runs over the embedded core while `window.call`/`subscribe`/
/// `next`/`unsubscribe` remain local-only and answer `no_agents_server`.
pub struct WindowModule {
    host: Option<Arc<WindowHost>>,
    subscriptions: Option<Arc<Subscriptions>>,
    local: Option<Arc<OnceLock<WeakLocalDispatcher>>>,
    show: Arc<ShowHost>,
}

impl WindowModule {
    #[must_use]
    pub fn new(
        host: Arc<WindowHost>,
        subscriptions: Arc<Subscriptions>,
        show: Arc<ShowHost>,
    ) -> Self {
        Self {
            host: Some(host),
            subscriptions: Some(subscriptions),
            local: None,
            show,
        }
    }

    /// Embedded mode: `window.show` runs against the core's live local
    /// dispatcher (`local`), while the daemon-only `window.call`/`subscribe`/
    /// `next`/`unsubscribe` answer `no_agents_server`.
    #[must_use]
    pub fn show_only(local: Arc<OnceLock<WeakLocalDispatcher>>, show: Arc<ShowHost>) -> Self {
        Self {
            host: None,
            subscriptions: None,
            local: Some(local),
            show,
        }
    }
}

impl Module for WindowModule {
    fn manifest(&self) -> Manifest {
        Manifest {
            id: WINDOW_MODULE,
            requires: &[],
            operations: WINDOW_OPERATIONS,
            contributions: &Contributions::NONE,
        }
    }

    fn bind(&self, bindings: &mut Bindings) {
        let host = self.host.clone();
        bindings.decide("window.call", move |_, input: WindowCall| {
            let host = host.clone();
            async move {
                match host {
                    Some(host) => calls::call(&host, input).await,
                    None => Ok(keeper_daemon_api::WindowCalled {
                        output: serde_json::Value::Null,
                        error: Some(no_agents_server()),
                    }),
                }
            }
        });
        let (host, subscriptions) = (self.host.clone(), self.subscriptions.clone());
        bindings.decide("window.subscribe", move |_, input: WindowSubscribe| {
            let (host, subscriptions) = (host.clone(), subscriptions.clone());
            async move {
                match (host, subscriptions) {
                    (Some(host), Some(subscriptions)) => {
                        streams::subscribe(&host, &subscriptions, input)
                    }
                    _ => Ok(keeper_daemon_api::WindowSubscribed {
                        subscription: String::new(),
                        error: Some(no_agents_server()),
                    }),
                }
            }
        });
        let subscriptions = self.subscriptions.clone();
        bindings.secret("window.next", move |_, input: WindowNext| {
            let subscriptions = subscriptions.clone();
            async move {
                match subscriptions {
                    Some(subscriptions) => {
                        subscriptions.next(&input.subscription, input.after).await
                    }
                    None => Ok(keeper_daemon_api::WindowItems {
                        items: Vec::new(),
                        end: Some(keeper_daemon_api::WindowEnd {
                            error: Some(no_agents_server()),
                        }),
                    }),
                }
            }
        });
        let subscriptions = self.subscriptions.clone();
        bindings.decide("window.unsubscribe", move |_, input: WindowUnsubscribe| {
            if let Some(subscriptions) = &subscriptions {
                subscriptions.unsubscribe(&input.subscription);
            }
            async move { Ok::<_, OpError>(WindowDone {}) }
        });
        let (host, local_slot, show) = (
            self.host.clone(),
            self.local.clone(),
            Arc::clone(&self.show),
        );
        bindings.present(WINDOW_SHOW, move |ctx, input: WindowShowInput| {
            let (host, local_slot, show) = (host.clone(), local_slot.clone(), Arc::clone(&show));
            let caller = ctx.caller().clone();
            async move {
                let local = if let Some(host) = host {
                    host.inner.local()
                } else if let Some(local) =
                    local_slot.and_then(|slot| slot.get().and_then(WeakLocalDispatcher::upgrade))
                {
                    local
                } else {
                    return Err(crate::shell::window_closed());
                };
                show.show(&local, &caller, input).await
            }
        });
    }
}
