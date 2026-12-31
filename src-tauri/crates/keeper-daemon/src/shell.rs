//! The shell channel (KD/AD-5, KD/AD-7; stories E02 S2, S3): one attached
//! shell at a time, `keeper.wire.v1`'s JSON lines.
//!
//! The contract (S3: the shell speaks first). The shell's inherited socket
//! pair carries two conversations, told apart by `type`
//! ([`crate::pair::attach_pair`]): the shell's own requests, served by
//! `keeper-wire`'s connection code as `Caller::Local` (the shell's `hello`,
//! `call`, `watch`, `describe`, `cancel`), and this link's. Once `hello` is
//! answered, the shell sends, within the attach bound,
//! `{"type":"attach","wire":"keeper.wire.v1","modules":[…],"domains":[{"server",
//! "domain","actor","eligible":null|"<reason>"}],"vaults":[…],"server_url":<string|null>}`
//! and may later send `{"type":"domains",…}` (`domains`, `vaults` and
//! `modules`, each optional) to replace that report and
//! `{"type":"server_url","value":<string|null>}` when `agents.server_url`
//! changes (KD/AD-18: `keeperd` keeps a mirror). `keeperd` sends
//! `{"type":"call"|"watch","call_id","operation","input","caller":"wire",
//! "door":"cli"|"mcp"|"web"}` or `"caller":"local"` (never an absent door),
//! `{"type":"cancel","call_id"}` and `{"type":"open_window","call_id","link"}`;
//! the shell answers with `reply`, `event` and `end` frames.
//!
//! The shell only executes: every step of the dispatcher has run in
//! `keeperd` before a frame is sent (DR-6), and the caller is forwarded
//! verbatim. The shell's error comes back as an [`OpError`] whose code and
//! kind give the same fixed sentence `keeperd`'s wire answers. The end of the
//! stream detaches the shell: every call and stream in flight is answered
//! `UNAVAILABLE` (`window_closed`), and so is every later call, until a shell
//! attaches again. A second shell is refused while one is attached.

use std::collections::{BTreeMap, HashMap};
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::task::{Context, Poll};
use std::time::Duration;

use keeper_runtime_api::{stream_error, BoxStream, Caller, Door, ErrorCode, OpError, Reply};
use keeper_wire_api::{Code, WireError, WIRE_V1};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use tokio::sync::{mpsc, oneshot};

/// How long a shell has, once `hello` is answered, to send its `attach`
/// report when it is already running.
pub const ATTACH_WITHIN: Duration = Duration::from_secs(5);

/// What receives the shell's `agents.server_url` (KD/AD-18): `keeperd`
/// writes its mirror; `None` clears it.
pub type ServerUrlSink = Arc<dyn Fn(Option<String>) + Send + Sync>;

/// What runs when the attached shell detaches (its subscriptions end).
pub type DetachSink = Arc<dyn Fn() + Send + Sync>;

/// What closing this window would cut or lose, in counts: no name of a file or a session
/// crosses the pair. A missing fact is unknown.
#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WindowFacts {
    pub recording: Option<bool>,
    pub unsaved_files: Option<u32>,
    pub unsaved_drafts: Option<u32>,
    pub transcription: Option<bool>,
    pub uploads: Option<u32>,
}

/// One domain the shell holds, as its report says it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReportedDomain {
    pub server: String,
    pub domain: String,
    /// The device's person in this domain.
    #[serde(default)]
    pub actor: Option<String>,
    /// `None`: it may be listed now; else why not (MA/OQ-3).
    #[serde(default)]
    pub eligible: Option<String>,
}

/// What the attached shell hosts and holds.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Report {
    pub modules: Vec<String>,
    pub domains: Vec<ReportedDomain>,
    pub vaults: Vec<String>,
    pub vault_default_templates: BTreeMap<String, String>,
}

#[derive(Deserialize)]
struct AttachFrame {
    #[serde(rename = "type")]
    kind: String,
    wire: String,
    #[serde(default)]
    modules: Vec<String>,
    #[serde(default)]
    domains: Vec<ReportedDomain>,
    #[serde(default)]
    vaults: Vec<String>,
    #[serde(default)]
    vault_default_templates: BTreeMap<String, String>,
    #[serde(default)]
    server_url: Option<String>,
}

/// Why a shell did not attach.
#[derive(Debug)]
pub enum AttachError {
    /// A shell is attached already.
    Attached,
    Io(std::io::Error),
    /// The shell's first line was not an `attach` of `keeper.wire.v1`.
    Protocol(String),
    /// No `attach` within the bound.
    Timeout,
    /// keeperd stopped first.
    Stopping,
}

impl std::fmt::Display for AttachError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Attached => f.write_str("a shell is attached already"),
            Self::Io(error) => write!(f, "the shell channel failed: {error}"),
            Self::Protocol(why) => write!(f, "the shell's attach: {why}"),
            Self::Timeout => f.write_str("the shell did not attach in time"),
            Self::Stopping => f.write_str("keeperd stopped before the shell attached"),
        }
    }
}

impl std::error::Error for AttachError {}

enum Waiter {
    Call(oneshot::Sender<Reply>),
    Watch(mpsc::UnboundedSender<Reply>),
}

struct Attached {
    generation: u64,
    report: Report,
    writer: mpsc::UnboundedSender<Vec<u8>>,
    waiters: HashMap<String, Waiter>,
}

#[derive(Default)]
struct State {
    attached: Option<Attached>,
    attaching: bool,
    generation: u64,
}

/// `UNAVAILABLE` (`window_closed`): no shell, or none hosting the module.
#[must_use]
pub fn window_closed() -> OpError {
    OpError::new(
        ErrorCode::Unavailable,
        keeper_runtime::reason::WINDOW_CLOSED,
        "keeper's window is not open",
    )
}

/// `UNAVAILABLE` (`window_unstarted`): no shell to focus, and none could be
/// started (no starter in this build, or the installed `keeper` did not
/// start).
#[must_use]
pub fn window_unstarted() -> OpError {
    OpError::new(
        ErrorCode::Unavailable,
        "window_unstarted",
        "keeper's background service cannot open keeper's window in this build",
    )
}

/// `UNAVAILABLE` (`window_cooling_down`, retryable): the last start of
/// keeper's window failed, and its cooldown (1 s doubling to 60 s) has not
/// passed (security review MED 5). The wait itself is keeperd's log line,
/// never in the fixed sentence.
#[must_use]
pub fn window_cooling_down() -> OpError {
    OpError::new(
        ErrorCode::Unavailable,
        "window_cooling_down",
        "keeper's window failed to start recently; keeper tries again within a minute",
    )
}

/// `UNAVAILABLE` (`locked`, retryable): this device's data is protected and no
/// key is held yet (D-118, E02-REQ-16, E02-REQ-17).
#[must_use]
pub fn device_locked() -> OpError {
    OpError::new(
        ErrorCode::Unavailable,
        keeper_wire_api::STATE_LOCKED,
        keeper_wire_api::sentence(Code::Unavailable, keeper_wire_api::STATE_LOCKED),
    )
    .retryable(true)
}

/// `UNAVAILABLE` (`recovery`, not retryable): this device's protection is
/// missing, unreadable, or inconsistent and needs recovery (D-118, INV-6).
#[must_use]
pub fn device_recovery() -> OpError {
    OpError::new(
        ErrorCode::Unavailable,
        keeper_wire_api::STATE_RECOVERY,
        keeper_wire_api::sentence(Code::Unavailable, keeper_wire_api::STATE_RECOVERY),
    )
    .retryable(false)
}

/// The channel to the attached shell, shared by every proxy.
#[derive(Clone, Default)]
pub struct ShellLink {
    state: Arc<Mutex<State>>,
    server_url: Arc<OnceLock<ServerUrlSink>>,
    detached: Arc<OnceLock<DetachSink>>,
}

/// An attach in progress, taken by [`ShellLink::reserve`]: no other shell
/// attaches while it lives, and its drop lets the next one try.
pub struct Reservation {
    link: ShellLink,
}

impl Drop for Reservation {
    fn drop(&mut self) {
        self.link.lock().attaching = false;
    }
}

pub(crate) fn line(value: &Value) -> Vec<u8> {
    let mut bytes = serde_json::to_vec(value).unwrap_or_default();
    bytes.push(b'\n');
    bytes
}

/// The caller as the channel carries it: `local`, or `wire` with its door.
fn caller_fields(caller: &Caller) -> (&'static str, Option<&'static str>) {
    match caller {
        Caller::Local(_) => ("local", None),
        Caller::Wire { door: Door::Cli } => ("wire", Some("cli")),
        Caller::Wire { door: Door::Mcp } => ("wire", Some("mcp")),
        Caller::Wire { door: Door::Web } => ("wire", Some("web")),
    }
}

fn request(kind: &str, call_id: &str, operation: &str, input: Value, caller: &Caller) -> Value {
    let (who, door) = caller_fields(caller);
    let mut frame = json!({
        "type": kind,
        "call_id": call_id,
        "operation": operation,
        "input": input,
        "caller": who,
    });
    if let Some(door) = door {
        frame["door"] = Value::from(door);
    }
    frame
}

/// The shell's wire error as an [`OpError`] whose code and kind give the
/// same fixed sentence on `keeperd`'s wire.
fn op_error(error: WireError) -> OpError {
    let code = match error.code {
        Code::NotFound => ErrorCode::NotFound,
        Code::InvalidArgument => ErrorCode::InvalidArgument,
        Code::Refused => ErrorCode::Refused,
        Code::Unavailable => ErrorCode::Unavailable,
        Code::Conflict => ErrorCode::Conflict,
        Code::DeadlineExceeded => ErrorCode::DeadlineExceeded,
        Code::Cancelled => ErrorCode::Cancelled,
        Code::ResourceExhausted => ErrorCode::ResourceExhausted,
        Code::Internal => ErrorCode::Internal,
    };
    let reason = match (code, error.field, error.reason) {
        (ErrorCode::InvalidArgument, Some(field), _) => field,
        (_, _, Some(reason)) => reason,
        _ => String::new(),
    };
    OpError::new(code, reason, error.message).retryable(error.retryable)
}

/// A `reply` or an `end`'s answer.
fn answer_of(frame: &Value) -> Reply {
    match frame.get("error").filter(|error| !error.is_null()) {
        Some(error) => Err(serde_json::from_value::<WireError>(error.clone())
            .map(op_error)
            .unwrap_or_else(|_| {
                OpError::new(
                    ErrorCode::Internal,
                    "shell",
                    "an error frame keeperd cannot read",
                )
            })),
        None => Ok(frame.get("output").cloned().unwrap_or(Value::Null)),
    }
}

impl ShellLink {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Whether a shell is attached.
    #[must_use]
    pub fn attached(&self) -> bool {
        self.lock().attached.is_some()
    }

    /// Whether an attached shell registered `module`.
    #[must_use]
    pub fn hosts(&self, module: &str) -> bool {
        self.lock()
            .attached
            .as_ref()
            .is_some_and(|attached| attached.report.modules.iter().any(|m| m == module))
    }

    /// The attached shell's report, or `None`.
    #[must_use]
    pub fn report(&self) -> Option<Report> {
        self.lock()
            .attached
            .as_ref()
            .map(|attached| attached.report.clone())
    }

    /// Where the shell's `agents.server_url` goes (set once; `keeperd`'s
    /// mirror in `wire/state.db`).
    pub fn on_server_url(&self, sink: ServerUrlSink) {
        let _ = self.server_url.set(sink);
    }

    fn mirror(&self, value: Option<String>) {
        if let Some(sink) = self.server_url.get() {
            sink(value);
        }
    }

    /// What runs at each detach (set once; `keeperd` ends the window's
    /// subscriptions).
    pub fn on_detach(&self, sink: DetachSink) {
        let _ = self.detached.set(sink);
    }

    /// Take the right to attach: refused while a shell is attached or
    /// another attach is in progress.
    pub fn reserve(&self) -> Result<Reservation, AttachError> {
        let mut state = self.lock();
        if state.attached.is_some() || state.attaching {
            return Err(AttachError::Attached);
        }
        state.attaching = true;
        Ok(Reservation { link: self.clone() })
    }

    /// Attach the shell whose lines for this link arrive on `rx` and whose
    /// lines from it go to `tx` ([`crate::pair::attach_pair`] routes them):
    /// read its `attach` within `within`, then serve it until `rx` ends.
    pub async fn attach_lines(
        &self,
        reservation: Reservation,
        mut rx: mpsc::UnboundedReceiver<Vec<u8>>,
        tx: mpsc::UnboundedSender<Vec<u8>>,
        within: Duration,
    ) -> Result<(), AttachError> {
        let first = tokio::time::timeout(within, rx.recv())
            .await
            .map_err(|_| AttachError::Timeout)?
            .ok_or_else(|| AttachError::Protocol("the shell hung up".into()))?;
        let frame: AttachFrame = serde_json::from_slice(&first)
            .map_err(|_| AttachError::Protocol("not an attach frame".into()))?;
        if frame.kind != "attach" {
            return Err(AttachError::Protocol(format!("a `{}` frame", frame.kind)));
        }
        if frame.wire != WIRE_V1 {
            return Err(AttachError::Protocol(format!("envelope {}", frame.wire)));
        }
        let generation = {
            let mut state = self.lock();
            state.generation += 1;
            let generation = state.generation;
            state.attached = Some(Attached {
                generation,
                report: Report {
                    modules: frame.modules,
                    domains: frame.domains,
                    vaults: frame.vaults,
                    vault_default_templates: frame.vault_default_templates,
                },
                writer: tx,
                waiters: HashMap::new(),
            });
            generation
        };
        drop(reservation);
        // A sink is set only by a host that mirrors the window's address;
        // keeperd sets none since story E05 S2 (D-3): `wire/state.db` holds it.
        self.mirror(frame.server_url);
        tracing::info!(target: "keeper::daemon", generation, "a shell attached");
        let link = self.clone();
        tokio::spawn(async move {
            while let Some(bytes) = rx.recv().await {
                link.received(generation, &bytes);
            }
            link.detach(generation);
        });
        Ok(())
    }

    /// One frame from the shell.
    fn received(&self, generation: u64, bytes: &[u8]) {
        let Ok(frame) = serde_json::from_slice::<Value>(bytes) else {
            tracing::warn!(target: "keeper::daemon", "the shell sent a line that is not JSON");
            return;
        };
        if frame.get("type").and_then(Value::as_str) == Some("server_url") {
            if self.generation_is(generation) {
                let value = frame
                    .get("value")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                self.mirror(value);
            }
            return;
        }
        let mut state = self.lock();
        let Some(attached) = state
            .attached
            .as_mut()
            .filter(|attached| attached.generation == generation)
        else {
            return;
        };
        let call_id = frame
            .get("call_id")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        match frame.get("type").and_then(Value::as_str) {
            Some("domains") => {
                if let Some(domains) = frame
                    .get("domains")
                    .and_then(|d| serde_json::from_value(d.clone()).ok())
                {
                    attached.report.domains = domains;
                }
                if let Some(vaults) = frame
                    .get("vaults")
                    .and_then(|v| serde_json::from_value(v.clone()).ok())
                {
                    attached.report.vaults = vaults;
                }
                if let Some(templates) = frame
                    .get("vault_default_templates")
                    .and_then(|v| serde_json::from_value(v.clone()).ok())
                {
                    attached.report.vault_default_templates = templates;
                }
                // The modules the window hosts can change after its attach
                // (a binding made once it paired adds `sessions`, `agents`,
                // `hq`): a report that names them replaces the list.
                if let Some(modules) = frame
                    .get("modules")
                    .and_then(|m| serde_json::from_value(m.clone()).ok())
                {
                    attached.report.modules = modules;
                }
            }
            Some("reply") => {
                if let Some(Waiter::Call(tx)) = attached.waiters.remove(&call_id) {
                    let _ = tx.send(answer_of(&frame));
                }
            }
            Some("event") => {
                if let Some(Waiter::Watch(tx)) = attached.waiters.get(&call_id) {
                    let output = frame.get("output").cloned().unwrap_or(Value::Null);
                    let _ = tx.send(Ok(output));
                }
            }
            Some("end") => {
                if let Some(Waiter::Watch(tx)) = attached.waiters.remove(&call_id) {
                    if let Err(error) = answer_of(&frame) {
                        let _ = tx.send(Err(error));
                    }
                }
            }
            other => {
                tracing::warn!(target: "keeper::daemon", kind = ?other, "the shell sent an unknown frame");
            }
        }
    }

    fn generation_is(&self, generation: u64) -> bool {
        self.lock()
            .attached
            .as_ref()
            .is_some_and(|attached| attached.generation == generation)
    }

    /// The shell hung up: every call and stream in flight is answered
    /// `window_closed`.
    fn detach(&self, generation: u64) {
        let attached = {
            let mut state = self.lock();
            match &state.attached {
                Some(attached) if attached.generation == generation => state.attached.take(),
                _ => None,
            }
        };
        let Some(attached) = attached else {
            return;
        };
        if let Some(sink) = self.detached.get() {
            sink();
        }
        for (_, waiter) in attached.waiters {
            match waiter {
                Waiter::Call(tx) => {
                    let _ = tx.send(Err(window_closed()));
                }
                Waiter::Watch(tx) => {
                    let _ = tx.send(Err(window_closed()));
                }
            }
        }
        tracing::info!(target: "keeper::daemon", generation, "the shell detached");
    }

    /// keeperd stops: every stream still relayed from the shell ends with
    /// `error`, and the shell is told `cancel` for each (calls in flight
    /// keep their answers).
    pub fn end_streams(&self, error: OpError) {
        let mut state = self.lock();
        let Some(attached) = state.attached.as_mut() else {
            return;
        };
        let streams: Vec<String> = attached
            .waiters
            .iter()
            .filter(|(_, waiter)| matches!(waiter, Waiter::Watch(_)))
            .map(|(call_id, _)| call_id.clone())
            .collect();
        for call_id in streams {
            if let Some(Waiter::Watch(tx)) = attached.waiters.remove(&call_id) {
                let cancel = json!({"type": "cancel", "call_id": call_id});
                let _ = attached.writer.send(line(&cancel));
                let _ = tx.send(Err(error.clone()));
            }
        }
    }

    /// Enter `call_id`'s waiter and send `frame`, when a shell hosting
    /// `module` (any shell, for `None`) is attached.
    fn send(
        &self,
        module: Option<&str>,
        call_id: &str,
        waiter: Waiter,
        frame: &Value,
    ) -> Result<Sent, OpError> {
        let mut state = self.lock();
        let Some(attached) = state.attached.as_mut() else {
            return Err(window_closed());
        };
        if module.is_some_and(|module| !attached.report.modules.iter().any(|m| m == module)) {
            return Err(window_closed());
        }
        attached.waiters.insert(call_id.to_owned(), waiter);
        if attached.writer.send(line(frame)).is_err() {
            attached.waiters.remove(call_id);
            return Err(window_closed());
        }
        Ok(Sent {
            link: self.clone(),
            generation: attached.generation,
            call_id: call_id.to_owned(),
            armed: true,
        })
    }

    /// Forward one query or command of `module` to the shell, as `caller`.
    pub async fn call(
        &self,
        module: &str,
        operation: &str,
        input: Value,
        caller: &Caller,
    ) -> Reply {
        let call_id = ulid::Ulid::new().to_string();
        let (tx, rx) = oneshot::channel();
        let frame = request("call", &call_id, operation, input, caller);
        let mut sent = self.send(Some(module), &call_id, Waiter::Call(tx), &frame)?;
        let answer = rx.await.unwrap_or_else(|_| Err(window_closed()));
        sent.armed = false;
        answer
    }

    /// Forward one stream of `module` to the shell, as `caller`.
    pub fn watch(
        &self,
        module: &str,
        operation: &str,
        input: Value,
        caller: &Caller,
    ) -> BoxStream<'static, Reply> {
        let call_id = ulid::Ulid::new().to_string();
        let (tx, rx) = mpsc::unbounded_channel();
        let frame = request("watch", &call_id, operation, input, caller);
        match self.send(Some(module), &call_id, Waiter::Watch(tx), &frame) {
            Ok(sent) => Box::pin(Relayed {
                rx,
                sent: Some(sent),
            }),
            Err(error) => stream_error(error),
        }
    }

    /// Ask the attached window now. Never start one, or reuse an earlier answer.
    pub(crate) async fn close_facts(&self) -> WindowFacts {
        let call_id = ulid::Ulid::new().to_string();
        let (tx, rx) = oneshot::channel();
        let frame = json!({"type": "close_facts", "call_id": call_id});
        let Ok(mut sent) = self.send(None, &call_id, Waiter::Call(tx), &frame) else {
            return WindowFacts::default();
        };
        let Ok(Ok(answer)) = tokio::time::timeout(Duration::from_secs(1), rx).await else {
            return WindowFacts::default();
        };
        sent.armed = false;
        answer
            .ok()
            .and_then(|v| serde_json::from_value(v).ok())
            .unwrap_or_default()
    }

    /// The launcher frame, for the attached shell to focus its window and
    /// open `link`: `Ok` once it did. Only keeper's fixed errors come back,
    /// never what the shell said: `window_unstarted` while none is attached,
    /// `window_closed` when it refused or hung up.
    pub async fn open_window(&self, link: Option<String>) -> Result<(), OpError> {
        let call_id = ulid::Ulid::new().to_string();
        let (tx, rx) = oneshot::channel();
        let frame = json!({"type": "open_window", "call_id": call_id, "link": link});
        let mut sent = self
            .send(None, &call_id, Waiter::Call(tx), &frame)
            .map_err(|_| window_unstarted())?;
        let answer = rx.await.unwrap_or_else(|_| Err(window_closed()));
        sent.armed = false;
        answer.map(|_| ()).map_err(|_| window_closed())
    }

    /// Deliver one verified `window.show` event to the attached shell (CV/AD-7).
    pub async fn window_show(
        &self,
        event: &keeper_daemon_api::WindowShowEvent,
    ) -> Result<(), OpError> {
        let call_id = ulid::Ulid::new().to_string();
        let (tx, rx) = oneshot::channel();
        let frame = json!({"type": "window_show", "call_id": call_id, "event": event});
        let mut sent = self.send(None, &call_id, Waiter::Call(tx), &frame)?;
        let answer = rx.await.unwrap_or_else(|_| Err(window_closed()));
        sent.armed = false;
        answer.map(|_| ()).map_err(|_| window_closed())
    }
}

/// A frame sent and not yet answered: dropped before its answer, it tells
/// the shell `cancel`.
struct Sent {
    link: ShellLink,
    generation: u64,
    call_id: String,
    armed: bool,
}

impl Drop for Sent {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        let mut state = self.link.lock();
        let Some(attached) = state
            .attached
            .as_mut()
            .filter(|attached| attached.generation == self.generation)
        else {
            return;
        };
        if attached.waiters.remove(&self.call_id).is_some() {
            let cancel = json!({"type": "cancel", "call_id": self.call_id});
            let _ = attached.writer.send(line(&cancel));
        }
    }
}

/// A stream relayed from the shell: its events, then its end.
struct Relayed {
    rx: mpsc::UnboundedReceiver<Reply>,
    sent: Option<Sent>,
}

impl futures_core::Stream for Relayed {
    type Item = Reply;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Reply>> {
        let polled = self.rx.poll_recv(cx);
        match &polled {
            Poll::Ready(None | Some(Err(_))) => {
                if let Some(mut sent) = self.sent.take() {
                    sent.armed = false;
                }
                // An error is the stream's last item.
                self.rx.close();
            }
            Poll::Ready(Some(Ok(_))) | Poll::Pending => {}
        }
        polled
    }
}
