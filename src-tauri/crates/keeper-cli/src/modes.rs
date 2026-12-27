//! Choosing a mode (story 123.5; MA/AD-7 modes 3–6, DR-4, SR-4, SR-7, CR-7,
//! XR-4, XR-11).
//!
//! The data directory is `--state`, else the app's. Its checks and the
//! socket path's length come first, then a dial of `<data dir>/wire/wire.sock`:
//!
//! - **connected**, the listener our own user's: a thin client;
//! - **no `--state`**: dial again every 250 ms for up to 2 s, then one
//!   answer. Under the app's data directory nothing is opened: the checks
//!   are `stat`s, the dial a `connect`; its lock is never looked at;
//! - **a `--state`**: claim it ([`crate::state::claim`]: one in the app's
//!   data directory, or holding the app's layout and no marker, is refused),
//!   then take its lock without
//!   waiting. Taken: in-process. Busy: dial again every 250 ms for up to 2 s
//!   (a `serve` may be starting), then "keeper is running here and its wire
//!   is off".

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use keeper_wire_api::client::{Client, ClientError};
use keeper_wire_api::{Code, DataLock, LockError, PlaceError, WireError};
use serde_json::{json, Value};

use crate::output::Printer;
use crate::{EXIT_FAILURE, EXIT_PREREQUISITE};

/// The one answer when nothing listens and no state was named (CR-7).
pub const NOT_RUNNING: &str = "keeper is not running, or its wire is off: start keeper and switch the wire on in Settings, or run `keeper-cli serve` on a state of its own";
/// A state whose lock a process holds that does not listen (SR-7).
pub const WIRE_OFF_HERE: &str = "keeper is running here and its wire is off";
/// A state a listener serves, asked for by a command no listener runs.
const SERVED_HERE: &str = "keeper serves this state; give this command a state of its own";
/// How often a dial or the lock is tried again.
pub const DIAL_EVERY: Duration = Duration::from_millis(250);
/// For how long.
pub const DIAL_FOR: Duration = Duration::from_secs(2);
/// The name a thin client gives in its `hello`.
const CLIENT_NAME: &str = "keeper-cli";

/// Why no mode was chosen: printed as the `--json` error document.
#[derive(Debug)]
pub struct Refusal {
    pub error: String,
    pub detail: String,
    pub exit: u8,
    /// A wire error's own fields (`retryable`, `field`, `request_id`).
    pub wire: Option<Box<WireError>>,
}

impl Refusal {
    fn new(error: &str, detail: impl Into<String>, exit: u8) -> Self {
        Self {
            error: error.to_owned(),
            detail: detail.into(),
            exit,
            wire: None,
        }
    }

    /// Refusal for a directory standing in a closed protection state (`Locked`
    /// or `Recovery`), matching the wire's JSON shape and exit codes (D-118).
    #[must_use]
    pub fn protection(closed: Option<crate::state::ClosedState>) -> Option<Self> {
        let error = match closed? {
            crate::state::ClosedState::Locked => {
                WireError::fixed(Code::Unavailable, keeper_wire_api::STATE_LOCKED)
            }
            crate::state::ClosedState::Recovery => {
                WireError::fixed(Code::Unavailable, keeper_wire_api::STATE_RECOVERY)
                    .retryable(false)
            }
        };
        Some(Self::from_wire(error))
    }

    /// Refusal derived from a running listener's `ServerHello.state` when it
    /// reports `"locked"` or `"recovery"` (authoritative daemon standing, I2).
    #[must_use]
    pub fn protection_from_hello(state: Option<&str>) -> Option<Self> {
        match state {
            Some(keeper_wire_api::STATE_LOCKED) => {
                Self::protection(Some(crate::state::ClosedState::Locked))
            }
            Some(keeper_wire_api::STATE_RECOVERY) => {
                Self::protection(Some(crate::state::ClosedState::Recovery))
            }
            _ => None,
        }
    }

    /// Construct a refusal directly from a wire error, preserving its exit
    /// code and JSON shape.
    #[must_use]
    pub fn from_wire(error: WireError) -> Self {
        Self {
            error: error.code.as_str().to_owned(),
            detail: error.message.clone(),
            exit: crate::thin::exit_for(&error),
            wire: Some(Box::new(error)),
        }
    }

    /// Whether this refusal is a closed-protection refusal (`EXIT_LOCKED` or
    /// `EXIT_RECOVERY`).
    #[must_use]
    pub fn is_protection(&self) -> bool {
        self.exit == crate::EXIT_LOCKED || self.exit == crate::EXIT_RECOVERY
    }

    /// The `--json` error document.
    #[must_use]
    pub fn document(&self) -> Value {
        match &self.wire {
            Some(error) => crate::thin::error_document(error, &self.detail),
            None => json!({"ok": false, "error": self.error, "detail": self.detail}),
        }
    }

    /// Print the refusal (the sentence, or the document) and return its code.
    pub fn print(&self, printer: &Printer) -> u8 {
        let detail = self.detail.clone();
        printer.answer(&self.document(), move |_| detail);
        self.exit
    }
}

/// What a dial found.
pub enum Dialled {
    Connected(Box<Client>),
    /// Nothing listens there (no directory, no `wire/`, no socket, a stale one).
    Absent,
    Refused(Refusal),
}

/// Check `dir` and the socket's path, and dial it once.
pub async fn dial(dir: &Path) -> Dialled {
    match Client::connect(dir, CLIENT_NAME).await {
        Ok(client) => Dialled::Connected(Box::new(client)),
        Err(ClientError::Place(PlaceError::Io { .. }) | ClientError::Connect(_)) => Dialled::Absent,
        Err(ClientError::Place(error)) => Dialled::Refused(Refusal::new(
            error.code(),
            error.to_string(),
            EXIT_PREREQUISITE,
        )),
        Err(error @ ClientError::Foreign { .. }) => Dialled::Refused(Refusal::new(
            "foreign_listener",
            error.to_string(),
            EXIT_PREREQUISITE,
        )),
        Err(ClientError::Refused(error)) => Dialled::Refused(Refusal {
            error: error.code.as_str().to_owned(),
            detail: error.message.clone(),
            exit: crate::thin::exit_for(&error),
            wire: Some(Box::new(error)),
        }),
        // The listener speaks no envelope this client does (its `close`
        // names `/wire`): keeper's own error for it, exit 2.
        Err(ClientError::Version { .. }) => {
            let error = WireError::fixed(Code::InvalidArgument, "version").with_field("/wire");
            Dialled::Refused(Refusal {
                error: error.code.as_str().to_owned(),
                detail: error.message.clone(),
                exit: crate::thin::exit_for(&error),
                wire: Some(Box::new(error)),
            })
        }
        Err(error @ ClientError::Protocol(_)) => {
            Dialled::Refused(Refusal::new("protocol", error.to_string(), EXIT_FAILURE))
        }
    }
}

/// The mode, as far as the dial decides it.
pub enum Mode {
    Thin(Box<Client>),
    /// Not connected, a `--state`: in-process once [`lock_local`] says so.
    Local(PathBuf),
}

/// Decide between a thin client and a state of keeper-cli's own. `patient`:
/// without a `--state`, dial again for [`DIAL_FOR`] (help asks once).
pub async fn decide(state: Option<&Path>, patient: bool) -> Result<Mode, Refusal> {
    if let Some(state) = state {
        return match dial(state).await {
            Dialled::Connected(client) => Ok(Mode::Thin(client)),
            Dialled::Absent => {
                if let Some(refusal) = Refusal::protection(crate::state::closed(state)) {
                    return Err(refusal);
                }
                Ok(Mode::Local(state.to_path_buf()))
            }
            Dialled::Refused(refusal) => Err(refusal),
        };
    }
    let not_running = || Refusal::new("not_running", NOT_RUNNING, EXIT_PREREQUISITE);
    let Some(dir) = crate::state::app_data_dir() else {
        return Err(not_running());
    };
    if !dir.exists() {
        if let Some(refusal) = Refusal::protection(crate::state::closed(&dir)) {
            return Err(refusal);
        }
    }
    let until = Instant::now() + DIAL_FOR;
    loop {
        match dial(&dir).await {
            Dialled::Connected(client) => return Ok(Mode::Thin(client)),
            Dialled::Refused(refusal) => return Err(refusal),
            Dialled::Absent => {}
        }
        if !patient || Instant::now() >= until {
            if let Some(refusal) = Refusal::protection(crate::state::closed(&dir)) {
                return Err(refusal);
            }
            return Err(not_running());
        }
        tokio::time::sleep(DIAL_EVERY).await;
    }
}

/// A state of keeper-cli's own, ready.
pub enum Local {
    /// In-process: the lock is held for as long as this lives.
    Locked(DataLock),
    /// A listener came up while the lock was busy.
    Thin(Box<Client>),
}

/// [`lock_local`] for a hand-written command that runs in-process alone: a
/// listener on `state` serves other operations, never this one, so finding
/// one refuses it.
pub fn hold(state: &Path, holder: &str) -> Result<DataLock, Refusal> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|error| Refusal::new("runtime", error.to_string(), EXIT_FAILURE))?;
    match runtime.block_on(lock_local(state, holder))? {
        Local::Locked(lock) => Ok(lock),
        Local::Thin(_) => Err(Refusal::new("served_here", SERVED_HERE, EXIT_PREREQUISITE)),
    }
}

/// Claim `state`, then take its lock without waiting; while another process
/// holds it, dial and ask again every [`DIAL_EVERY`] for up to [`DIAL_FOR`].
pub async fn lock_local(state: &Path, holder: &str) -> Result<Local, Refusal> {
    if let Some(refusal) = Refusal::protection(crate::state::closed(state)) {
        return Err(refusal);
    }
    crate::state::claim(state)
        .map_err(|sentence| Refusal::new("state_not_ours", sentence, EXIT_PREREQUISITE))?;
    let until = Instant::now() + DIAL_FOR;
    loop {
        match DataLock::acquire(state, holder) {
            Ok(lock) => return Ok(Local::Locked(lock)),
            Err(LockError::Held { .. }) => {}
            Err(error @ (LockError::Unsafe(_) | LockError::Unsupported { .. })) => {
                return Err(Refusal::new(
                    error.code(),
                    error.to_string(),
                    EXIT_PREREQUISITE,
                ))
            }
            Err(error @ LockError::Io { .. }) => {
                return Err(Refusal::new(error.code(), error.to_string(), EXIT_FAILURE))
            }
        }
        if Instant::now() >= until {
            return Err(Refusal::new("wire_off", WIRE_OFF_HERE, EXIT_PREREQUISITE));
        }
        tokio::time::sleep(DIAL_EVERY).await;
        match dial(state).await {
            Dialled::Connected(client) => return Ok(Local::Thin(client)),
            Dialled::Refused(refusal) => return Err(refusal),
            Dialled::Absent => {}
        }
    }
}
