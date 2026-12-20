//! The shell channel (KD/AD-5, KD/AD-7; story E02 S2): one attached shell
//! at a time over a `tokio::net::UnixStream`, `keeper.wire.v1`'s JSON lines.
//!
//! S2's contract (D2.3 extends it): `keeperd` says
//! `{"type":"hello","wire":["keeper.wire.v1"],"client":"keeperd"}`; within
//! [`ATTACH_WITHIN`] the shell answers
//! `{"type":"attach","wire":"keeper.wire.v1","modules":[…],"domains":[{"server",
//! "domain","actor","eligible":null|"<reason>"}],"vaults":[…]}` and may later
//! send `{"type":"domains",…}` to replace that report. `keeperd` sends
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

use std::collections::HashMap;
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::task::{Context, Poll};
use std::time::Duration;

use keeper_runtime_api::{stream_error, BoxStream, Caller, Door, ErrorCode, OpError, Reply};
use keeper_wire_api::{Code, WireError, WIRE_V1};
use serde::Deserialize;
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt as _, AsyncReadExt as _, AsyncWriteExt as _, BufReader};
use tokio::net::unix::OwnedReadHalf;
use tokio::net::UnixStream;
use tokio::sync::{mpsc, oneshot};

/// How long a shell has to answer `hello` with its `attach` report.
pub const ATTACH_WITHIN: Duration = Duration::from_secs(5);

/// One domain the shell holds, as its report says it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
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
}

/// Why a shell did not attach.
#[derive(Debug)]
pub enum AttachError {
    /// A shell is attached already.
    Attached,
    Io(std::io::Error),
    /// The shell's first line was not an `attach` of `keeper.wire.v1`.
    Protocol(String),
    /// No `attach` within [`ATTACH_WITHIN`].
    Timeout,
}

impl std::fmt::Display for AttachError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Attached => f.write_str("a shell is attached already"),
            Self::Io(error) => write!(f, "the shell channel failed: {error}"),
            Self::Protocol(why) => write!(f, "the shell's attach: {why}"),
            Self::Timeout => f.write_str("the shell did not attach in time"),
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

/// `UNAVAILABLE` (`window_unstarted`): no shell to focus, and this build
/// starts none (D2.3 does).
#[must_use]
pub fn window_unstarted() -> OpError {
    OpError::new(
        ErrorCode::Unavailable,
        "window_unstarted",
        "keeper's background service cannot open keeper's window in this build",
    )
}

/// The channel to the attached shell, shared by every proxy.
#[derive(Clone, Default)]
pub struct ShellLink {
    state: Arc<Mutex<State>>,
}

fn line(value: &Value) -> Vec<u8> {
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

    /// Attach the shell at the other end of `stream`: say `hello`, read its
    /// `attach` within [`ATTACH_WITHIN`], then serve it until it hangs up.
    pub async fn attach(&self, stream: UnixStream) -> Result<(), AttachError> {
        {
            let mut state = self.lock();
            if state.attached.is_some() || state.attaching {
                return Err(AttachError::Attached);
            }
            state.attaching = true;
        }
        // Cleared however the handshake ends, its future dropped included:
        // a cancelled attach never wedges the next one.
        let _attaching = Attaching(self);
        self.handshake(stream).await
    }

    async fn handshake(&self, stream: UnixStream) -> Result<(), AttachError> {
        let (read, mut write) = stream.into_split();
        let hello = json!({"type": "hello", "wire": [WIRE_V1], "client": "keeperd"});
        write
            .write_all(&line(&hello))
            .await
            .map_err(AttachError::Io)?;
        let mut read = BufReader::new(read);
        let first = tokio::time::timeout(ATTACH_WITHIN, read_line(&mut read))
            .await
            .map_err(|_| AttachError::Timeout)?
            .map_err(AttachError::Io)?
            .ok_or_else(|| AttachError::Protocol("the shell hung up".into()))?;
        let frame: AttachFrame = serde_json::from_slice(&first)
            .map_err(|_| AttachError::Protocol("not an attach frame".into()))?;
        if frame.kind != "attach" {
            return Err(AttachError::Protocol(format!("a `{}` frame", frame.kind)));
        }
        if frame.wire != WIRE_V1 {
            return Err(AttachError::Protocol(format!("envelope {}", frame.wire)));
        }
        let (writer, mut queue) = mpsc::unbounded_channel::<Vec<u8>>();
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
                },
                writer,
                waiters: HashMap::new(),
            });
            generation
        };
        tracing::info!(target: "keeper::daemon", generation, "a shell attached");
        let link = self.clone();
        tokio::spawn(async move {
            while let Some(bytes) = queue.recv().await {
                if write.write_all(&bytes).await.is_err() {
                    break;
                }
            }
            let _ = write.shutdown().await;
            link.detach(generation);
        });
        let link = self.clone();
        tokio::spawn(async move {
            while let Ok(Some(bytes)) = read_line(&mut read).await {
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
}

/// An attach in progress: its drop lets the next one try.
struct Attaching<'a>(&'a ShellLink);

impl Drop for Attaching<'_> {
    fn drop(&mut self) {
        self.0.lock().attaching = false;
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

/// One line of at most `keeper.wire.v1`'s bound; `None` at the end.
async fn read_line(read: &mut BufReader<OwnedReadHalf>) -> std::io::Result<Option<Vec<u8>>> {
    let mut buf = Vec::new();
    let limit = keeper_wire_api::MAX_LINE_BYTES as u64;
    let n = (&mut *read).take(limit).read_until(b'\n', &mut buf).await?;
    if n == 0 || buf.last() != Some(&b'\n') {
        return Ok(None);
    }
    Ok(Some(buf))
}
