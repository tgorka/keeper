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

pub mod calls;
pub mod streams;

use std::collections::HashSet;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};

use keeper_core::hq::{Hq, HqError};
use keeper_daemon_api::window::{
    WindowCall, WindowDone, WindowError, WindowNext, WindowSubscribe, WindowUnsubscribe,
    WINDOW_MODULE, WINDOW_OPERATIONS,
};
use keeper_runtime_api::{Bindings, Contributions, ErrorCode, Manifest, Module, OpError};
use serde::{Deserialize, Serialize};

use crate::drives::Drives;
use crate::state::StateStore;
use crate::Core;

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
    /// The uploads asked to stop, by the run id the window gave them.
    pub(crate) cancelled: Mutex<HashSet<String>>,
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
        Self {
            hq,
            store,
            inner,
            data_dir,
            drives,
            file_set,
            cancelled: Mutex::new(HashSet::new()),
        }
    }

    /// keeperd's agents server, or why there is none.
    pub(crate) fn hq(&self) -> Result<Arc<Hq>, WindowError> {
        self.hq.clone().ok_or_else(no_agents_server)
    }

    /// Feed keeper-core `wire/state.db`'s agents keys again (after a write).
    pub(crate) fn apply_layers(&self) {
        crate::daemon_hq::apply_agent_layers(&self.store, &self.file_set);
    }

    pub(crate) fn cancelled(&self) -> std::sync::MutexGuard<'_, HashSet<String>> {
        self.cancelled
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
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

/// The `window` module, keeperd's alone.
pub struct WindowModule {
    host: Arc<WindowHost>,
    subscriptions: Arc<Subscriptions>,
}

impl WindowModule {
    #[must_use]
    pub fn new(host: Arc<WindowHost>, subscriptions: Arc<Subscriptions>) -> Self {
        Self {
            host,
            subscriptions,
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
        let host = Arc::clone(&self.host);
        bindings.decide("window.call", move |_, input: WindowCall| {
            let host = Arc::clone(&host);
            async move { calls::call(&host, input).await }
        });
        let (host, subscriptions) = (Arc::clone(&self.host), Arc::clone(&self.subscriptions));
        bindings.decide("window.subscribe", move |_, input: WindowSubscribe| {
            let (host, subscriptions) = (Arc::clone(&host), Arc::clone(&subscriptions));
            async move { streams::subscribe(&host, &subscriptions, input) }
        });
        let subscriptions = Arc::clone(&self.subscriptions);
        bindings.secret("window.next", move |_, input: WindowNext| {
            let subscriptions = Arc::clone(&subscriptions);
            async move { subscriptions.next(&input.subscription, input.after).await }
        });
        let subscriptions = Arc::clone(&self.subscriptions);
        bindings.decide("window.unsubscribe", move |_, input: WindowUnsubscribe| {
            subscriptions.unsubscribe(&input.subscription);
            async move { Ok::<_, OpError>(WindowDone {}) }
        });
    }
}
