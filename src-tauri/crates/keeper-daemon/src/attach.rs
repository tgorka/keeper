//! The shell's end of its inherited socket pair (KD/AD-7, story E02 S3;
//! E02-REQ-15, E02-REQ-16, E02-REQ-18, E02-REQ-31): a client of `keeperd`
//! that knows nothing of Tauri, so it is tested with a real `Headless` and
//! a real `UnixStream::pair()`.
//!
//! [`ShellChannel::connect`] says `hello`, reads `keeperd`'s `ServerHello`,
//! refuses before it sends anything else when the catalogue digests differ
//! (E02-REQ-18: one release, one catalogue), and sends its `attach` report.
//! From then on it carries the shell's own requests ([`ShellChannel::call`],
//! [`ShellChannel::watch`], [`ShellChannel::describe`]), which `keeperd`
//! runs as `Caller::Local`, and runs what `keeperd` relays to the shell's
//! hosted modules through its [`RelayHost`], with the caller `keeperd`
//! names, deciding nothing (DR-6).

use std::collections::{BTreeMap, HashMap};
use std::pin::Pin;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::task::{Context, Poll};
use std::time::Duration;

use keeper_runtime::Relayed;
use keeper_runtime_api::{BoxFuture, BoxStream, Door, ErrorCode, OpError, Reply};
use keeper_wire_api::{
    new_call_id, Code, DescribeOutput, Detail, OperationEntry, ServerHello, WireError,
    MAX_LINE_BYTES, WIRE_V1,
};
use serde::Serialize;
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt as _, AsyncReadExt as _, AsyncWriteExt as _, BufReader};
use tokio::net::unix::OwnedReadHalf;
use tokio::net::UnixStream;
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::AbortHandle;

use crate::shell::ReportedDomain;

/// How long `keeperd` has to answer the shell's `hello`.
pub const HELLO_WITHIN: Duration = Duration::from_secs(5);

/// What the shell reports when it attaches (KD/AD-5, KD/AD-18).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct AttachReport {
    /// The shell-hosted modules its runtime binds.
    pub modules: Vec<String>,
    /// The domains it holds, with whether each may be listed now.
    pub domains: Vec<ReportedDomain>,
    /// The notes vaults it holds, by id.
    pub vaults: Vec<String>,
    /// Each vault's configured default template name (when set), by vault id.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub vault_default_templates: BTreeMap<String, String>,
    /// `agents.server_url` as the window's `keeper.db` holds it: since story
    /// E05 S2 (D-3) a `keeperd` keeps its own in `wire/state.db` and changes
    /// nothing for it; a `keeperd` of before it mirrors this.
    pub server_url: Option<String>,
}

/// Why the shell did not attach.
#[derive(Debug)]
pub enum AttachRefusal {
    /// `keeperd` runs another catalogue: another version of keeper.
    Digest {
        ours: String,
        theirs: String,
    },
    Io(std::io::Error),
    Protocol(String),
    /// `keeperd` did not answer `hello` in time.
    Timeout,
}

impl std::fmt::Display for AttachRefusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Digest { ours, theirs } => write!(
                f,
                "keeper's background service runs a different version of keeper (catalogue {theirs}, this window {ours})"
            ),
            Self::Io(error) => write!(f, "the channel to keeper's background service failed: {error}"),
            Self::Protocol(why) => write!(f, "keeper's background service: {why}"),
            Self::Timeout => f.write_str("keeper's background service did not answer in time"),
        }
    }
}

impl std::error::Error for AttachRefusal {}

/// What runs `keeperd`'s relays in the shell: its live runtime's
/// `LocalDispatcher::relayed`, and its window.
pub trait RelayHost: Send + Sync + 'static {
    /// A relayed query or command, as `caller`.
    fn relayed_call(
        &self,
        caller: Relayed,
        operation: String,
        input: Value,
    ) -> BoxFuture<'static, Reply>;
    /// A relayed stream, as `caller`.
    fn relayed_watch(
        &self,
        caller: Relayed,
        operation: String,
        input: Value,
    ) -> BoxStream<'static, Reply>;
    /// Read the window's close facts, without showing or focusing a window.
    fn close_facts(&self) -> crate::shell::WindowFacts {
        crate::shell::WindowFacts::default()
    }
    /// Show and focus keeper's window, opening `link` when one is given.
    fn open_window(&self, link: Option<String>) -> BoxFuture<'static, Result<(), ()>>;
    /// Deliver one verified `window.show` event to keeper's window (CV/AD-7).
    fn window_show(
        &self,
        event: keeper_daemon_api::WindowShowEvent,
    ) -> BoxFuture<'static, Result<(), ()>> {
        let _ = event;
        Box::pin(std::future::ready(Err(())))
    }
}

enum Waiter {
    Call(oneshot::Sender<Reply>),
    Watch(mpsc::UnboundedSender<Reply>),
}

#[derive(Default)]
struct Pending {
    ended: bool,
    waiters: HashMap<String, Waiter>,
    /// The relays running for `keeperd`, by its `call_id`.
    relays: HashMap<String, AbortHandle>,
    /// What `keeperd` may relay back as `"caller":"local"`, by the `call_id`
    /// of the window's own request in flight that allows it (security
    /// review HIGH 1): nothing else runs as the person.
    expects: HashMap<String, Expect>,
}

/// Whether a relay is a call or a stream.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RelayKind {
    Call,
    Watch,
}

/// What one of the window's own requests lets `keeperd` relay back to it as
/// the person, once.
#[derive(Clone, Debug)]
enum Expect {
    /// The window's own call or stream of a module the window hosts:
    /// keeperd's proxy relays it with the operation and input verbatim.
    Relay {
        kind: RelayKind,
        operation: String,
        input: Value,
    },
    /// The window's own `wire.proposal_decide`: keeperd's `wire` module
    /// decides it through the proposal's module's own `decide`
    /// (`keeper_graph::wire_list::decide_input`'s shape), relayed back here.
    Decide {
        proposal_id: String,
        revision: String,
        digest: String,
        approve: bool,
    },
}

/// What the window's own request `operation` with `input` lets keeperd
/// relay back as the person.
fn expect_of(kind: RelayKind, operation: &str, input: &Value) -> Option<Expect> {
    if kind == RelayKind::Call && operation == "wire.proposal_decide" {
        let text = |key: &str| input.get(key).and_then(Value::as_str).map(str::to_owned);
        return Some(Expect::Decide {
            proposal_id: text("proposal_id")?,
            revision: text("revision")?,
            digest: text("digest")?,
            approve: input.get("approve").and_then(Value::as_bool)?,
        });
    }
    Some(Expect::Relay {
        kind,
        operation: operation.to_owned(),
        input: input.clone(),
    })
}

/// Whether a relay of `kind`, `operation` and `input` is what `expect`
/// allows. `serde_json::Value` compares objects as maps, so key order never
/// matters.
fn allows(expect: &Expect, kind: RelayKind, operation: &str, input: &Value) -> bool {
    match expect {
        Expect::Relay {
            kind: want,
            operation: op,
            input: want_input,
        } => *want == kind && op == operation && want_input == input,
        Expect::Decide {
            proposal_id,
            revision,
            digest,
            approve,
        } => {
            // `decide_input`'s shapes carry no change set: a relayed decide
            // that names one is not the decision the window rendered.
            if kind != RelayKind::Call || input.get("change_set").is_some() {
                return false;
            }
            let decision = if *approve { "approve" } else { "reject" };
            match operation {
                "graph.decide" => {
                    input.get("proposal_id").and_then(Value::as_str) == Some(proposal_id)
                        && input.get("proposal_revision").and_then(Value::as_str) == Some(revision)
                        && input.get("proposal_digest").and_then(Value::as_str) == Some(digest)
                        && input.get("decision").and_then(Value::as_str) == Some(decision)
                }
                "files.decide" => {
                    let other = if *approve { "reject" } else { "approve" };
                    input.get("ids") == Some(&json!([format!("{proposal_id}/{revision}")]))
                        && input.get(decision) == Some(&Value::Bool(true))
                        && input.get(other).is_none()
                }
                _ => false,
            }
        }
    }
}

impl Pending {
    /// The window's request `call_id` is done (answered, ended or dropped):
    /// its waiter and what it allowed go together (security re-check: an
    /// idle window's `wire.settings` poll left one entry a poll behind).
    fn forget(&mut self, call_id: &str) -> Option<Waiter> {
        self.expects.remove(call_id);
        self.waiters.remove(call_id)
    }

    /// Consume the one expectation, of a request of the window's still in
    /// flight, that allows this relay as the person.
    fn take_local(&mut self, kind: RelayKind, operation: &str, input: &Value) -> bool {
        let waiters = &self.waiters;
        self.expects
            .retain(|call_id, _| waiters.contains_key(call_id));
        let found = self
            .expects
            .iter()
            .find(|(_, expect)| allows(expect, kind, operation, input))
            .map(|(call_id, _)| call_id.clone());
        found.is_some_and(|call_id| self.expects.remove(&call_id).is_some())
    }
}

struct Inner {
    pending: Mutex<Pending>,
    writer: mpsc::UnboundedSender<Vec<u8>>,
    closed: watch::Sender<bool>,
}

impl Inner {
    fn lock(&self) -> MutexGuard<'_, Pending> {
        self.pending.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn send(&self, frame: &Value) -> bool {
        self.writer.send(crate::shell::line(frame)).is_ok()
    }

    /// The pair ended: every request in flight is answered `UNAVAILABLE`,
    /// every relay stops.
    fn end(&self) {
        let (waiters, relays) = {
            let mut pending = self.lock();
            pending.ended = true;
            pending.expects.clear();
            (
                std::mem::take(&mut pending.waiters),
                std::mem::take(&mut pending.relays),
            )
        };
        for (call_id, waiter) in waiters {
            let error = op_error(&WireError::connection_ended(&call_id));
            match waiter {
                Waiter::Call(tx) => {
                    let _ = tx.send(Err(error));
                }
                Waiter::Watch(tx) => {
                    let _ = tx.send(Err(error));
                }
            }
        }
        for (_, relay) in relays {
            relay.abort();
        }
        self.closed.send_replace(true);
    }
}

/// The shell's attached channel to `keeperd`.
pub struct ShellChannel {
    inner: Arc<Inner>,
    hello: ServerHello,
    tasks: Vec<AbortHandle>,
}

impl Drop for ShellChannel {
    fn drop(&mut self) {
        for task in &self.tasks {
            task.abort();
        }
    }
}

/// keeper.wire.v1's error back as an [`OpError`]: the code, the kind (or
/// for `INVALID_ARGUMENT` the field) as the reason, the sentence as the
/// detail.
#[must_use]
pub fn op_error(error: &WireError) -> OpError {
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
    let reason = match (&error.reason, &error.field) {
        (Some(reason), _) => reason.clone(),
        (None, Some(field)) if code == ErrorCode::InvalidArgument => {
            field.trim_start_matches('/').replace('/', ".")
        }
        // An unknown id is answered with no kind on the wire: the person's
        // seam names it as the embedded runtime does.
        (None, _) if code == ErrorCode::NotFound => "unknown_operation".to_owned(),
        (None, _) => String::new(),
    };
    OpError::new(code, reason, error.message.clone()).retryable(error.retryable)
}

/// An [`OpError`] as the relay's answer carries it back to `keeperd`
/// (`keeper_daemon::shell`'s reading): the code, the kind, the detail.
fn wire_of(error: &OpError) -> Value {
    let code = match error.code {
        ErrorCode::NotFound => Code::NotFound,
        ErrorCode::InvalidArgument => Code::InvalidArgument,
        ErrorCode::Refused => Code::Refused,
        ErrorCode::Unavailable => Code::Unavailable,
        ErrorCode::Conflict => Code::Conflict,
        ErrorCode::DeadlineExceeded => Code::DeadlineExceeded,
        ErrorCode::Cancelled => Code::Cancelled,
        ErrorCode::ResourceExhausted => Code::ResourceExhausted,
        ErrorCode::Internal => Code::Internal,
    };
    let mut wire = json!({
        "code": code,
        "message": error.detail,
        "retryable": error.retryable,
        "reason": error.reason,
    });
    if code == Code::InvalidArgument {
        wire["field"] = Value::from(error.reason.clone());
    }
    wire
}

/// One line of at most `MAX_LINE_BYTES`; `None` at the end.
async fn read_line(read: &mut BufReader<OwnedReadHalf>) -> std::io::Result<Option<Vec<u8>>> {
    let mut buf = Vec::new();
    let n = (&mut *read)
        .take(MAX_LINE_BYTES as u64)
        .read_until(b'\n', &mut buf)
        .await?;
    if n == 0 || buf.last() != Some(&b'\n') {
        return Ok(None);
    }
    Ok(Some(buf))
}

/// The caller a relay names, or `None` for a frame `keeperd` never sends.
fn relayed_caller(frame: &Value) -> Option<Relayed> {
    match (
        frame.get("caller").and_then(Value::as_str),
        frame.get("door").and_then(Value::as_str),
    ) {
        (Some("local"), None) => Some(Relayed::Local),
        (Some("wire"), Some("cli")) => Some(Relayed::Wire(Door::Cli)),
        (Some("wire"), Some("mcp")) => Some(Relayed::Wire(Door::Mcp)),
        (Some("wire"), Some("web")) => Some(Relayed::Wire(Door::Web)),
        _ => None,
    }
}

impl ShellChannel {
    /// Attach to `keeperd` over `stream`, the shell's end of the pair:
    /// `hello`, `keeperd`'s `ServerHello` within [`HELLO_WITHIN`], the
    /// digest check against `own_digest` (a mismatch sends nothing more and
    /// closes the pair), then `report`.
    pub async fn connect(
        stream: UnixStream,
        own_digest: &str,
        report: AttachReport,
        host: Arc<dyn RelayHost>,
    ) -> Result<Self, AttachRefusal> {
        let (read, mut write) = stream.into_split();
        let mut read = BufReader::new(read);
        let hello = json!({"type": "hello", "wire": [WIRE_V1], "client": "keeper-shell"});
        write
            .write_all(&crate::shell::line(&hello))
            .await
            .map_err(AttachRefusal::Io)?;
        let first = tokio::time::timeout(HELLO_WITHIN, read_line(&mut read))
            .await
            .map_err(|_| AttachRefusal::Timeout)?
            .map_err(AttachRefusal::Io)?
            .ok_or_else(|| AttachRefusal::Protocol("the pair closed before hello".into()))?;
        let frame: Value = serde_json::from_slice(&first)
            .map_err(|_| AttachRefusal::Protocol("a line that is not a frame".into()))?;
        if frame.get("type").and_then(Value::as_str) != Some("hello") {
            return Err(AttachRefusal::Protocol(
                "the first frame was not hello".into(),
            ));
        }
        let hello: ServerHello = serde_json::from_value(frame)
            .map_err(|_| AttachRefusal::Protocol("an unreadable hello".into()))?;
        if hello.catalogue_digest != own_digest {
            let _ = write.shutdown().await;
            return Err(AttachRefusal::Digest {
                ours: own_digest.to_owned(),
                theirs: hello.catalogue_digest,
            });
        }
        let mut attach =
            serde_json::to_value(&report).map_err(|e| AttachRefusal::Protocol(e.to_string()))?;
        attach["type"] = Value::from("attach");
        attach["wire"] = Value::from(WIRE_V1);
        write
            .write_all(&crate::shell::line(&attach))
            .await
            .map_err(AttachRefusal::Io)?;

        let (writer, mut queue) = mpsc::unbounded_channel::<Vec<u8>>();
        let inner = Arc::new(Inner {
            pending: Mutex::new(Pending::default()),
            writer,
            closed: watch::channel(false).0,
        });
        let writing = tokio::spawn(async move {
            while let Some(bytes) = queue.recv().await {
                if write.write_all(&bytes).await.is_err() {
                    break;
                }
            }
            let _ = write.shutdown().await;
        });
        let reader_inner = Arc::clone(&inner);
        let reading = tokio::spawn(async move {
            while let Ok(Some(bytes)) = read_line(&mut read).await {
                received(&reader_inner, &host, &bytes);
            }
            reader_inner.end();
        });
        Ok(Self {
            inner,
            hello,
            tasks: vec![writing.abort_handle(), reading.abort_handle()],
        })
    }

    /// `keeperd`'s `hello`.
    #[must_use]
    pub fn server_hello(&self) -> &ServerHello {
        &self.hello
    }

    /// Resolves once the pair has ended.
    pub async fn closed(&self) {
        let mut closed = self.inner.closed.subscribe();
        let _ = closed.wait_for(|ended| *ended).await;
    }

    /// Whether the pair has ended.
    #[must_use]
    pub fn is_closed(&self) -> bool {
        *self.inner.closed.borrow()
    }

    /// How many of the window's requests still allow a relay as the person
    /// (tests: none once every request is done).
    #[cfg(test)]
    pub(crate) fn expectations(&self) -> usize {
        self.inner.lock().expects.len()
    }

    fn register(
        &self,
        call_id: &str,
        waiter: Waiter,
        expect: Option<Expect>,
    ) -> Result<Guard, OpError> {
        let mut pending = self.inner.lock();
        if pending.ended {
            return Err(op_error(&WireError::connection_ended(call_id)));
        }
        pending.waiters.insert(call_id.to_owned(), waiter);
        if let Some(expect) = expect {
            pending.expects.insert(call_id.to_owned(), expect);
        }
        Ok(Guard {
            inner: Arc::clone(&self.inner),
            call_id: call_id.to_owned(),
            armed: true,
        })
    }

    async fn one(&self, frame: Value, expect: Option<Expect>) -> Reply {
        let call_id = frame["call_id"].as_str().unwrap_or_default().to_owned();
        let (tx, rx) = oneshot::channel();
        let mut guard = self.register(&call_id, Waiter::Call(tx), expect)?;
        if !self.inner.send(&frame) {
            return Err(op_error(&WireError::connection_ended(&call_id)));
        }
        let answer = rx
            .await
            .unwrap_or_else(|_| Err(op_error(&WireError::connection_ended(&call_id))));
        guard.armed = false;
        answer
    }

    /// One query or command, as the person.
    pub async fn call(&self, operation: &str, input: Value) -> Reply {
        let expect = expect_of(RelayKind::Call, operation, &input);
        self.one(
            json!({"type": "call", "call_id": new_call_id(),
                   "operation": operation, "input": input}),
            expect,
        )
        .await
    }

    /// One stream, as the person; dropping it before its end sends
    /// `cancel`.
    pub fn watch(&self, operation: &str, input: Value) -> BoxStream<'static, Reply> {
        let call_id = new_call_id();
        let (tx, rx) = mpsc::unbounded_channel();
        let expect = expect_of(RelayKind::Watch, operation, &input);
        let guard = match self.register(&call_id, Waiter::Watch(tx), expect) {
            Ok(guard) => guard,
            Err(error) => return keeper_runtime_api::stream_error(error),
        };
        let frame = json!({"type": "watch", "call_id": call_id,
                           "operation": operation, "input": input});
        if !self.inner.send(&frame) {
            return keeper_runtime_api::stream_error(op_error(&WireError::connection_ended(
                &call_id,
            )));
        }
        Box::pin(Watching {
            rx,
            guard: Some(guard),
        })
    }

    /// The catalogue `keeperd` serves the person.
    pub async fn describe(&self, detail: Detail) -> Result<Vec<OperationEntry>, OpError> {
        let detail = match detail {
            Detail::Full => "full",
            Detail::Concise => "concise",
        };
        let output = self
            .one(
                json!({"type": "describe", "call_id": new_call_id(), "detail": detail}),
                None,
            )
            .await?;
        serde_json::from_value::<DescribeOutput>(output)
            .map(|described| described.operations)
            .map_err(|e| OpError::new(ErrorCode::Internal, "describe", e.to_string()))
    }

    /// Replace the report's domains, vaults and hosted modules.
    pub fn domains(&self, report: &AttachReport) {
        self.inner.send(&json!({
            "type": "domains",
            "domains": report.domains,
            "vaults": report.vaults,
            "vault_default_templates": report.vault_default_templates,
            "modules": report.modules,
        }));
    }

    /// `agents.server_url` changed: `keeperd`'s mirror follows.
    pub fn server_url(&self, value: Option<String>) {
        self.inner
            .send(&json!({"type": "server_url", "value": value}));
    }
}

/// A request not yet answered: dropped before its answer, it sends `cancel`.
struct Guard {
    inner: Arc<Inner>,
    call_id: String,
    armed: bool,
}

impl Drop for Guard {
    fn drop(&mut self) {
        if !self.armed {
            return;
        }
        if self.inner.lock().forget(&self.call_id).is_some() {
            self.inner
                .send(&json!({"type": "cancel", "call_id": self.call_id}));
        }
    }
}

struct Watching {
    rx: mpsc::UnboundedReceiver<Reply>,
    guard: Option<Guard>,
}

impl futures_core::Stream for Watching {
    type Item = Reply;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Reply>> {
        let polled = self.rx.poll_recv(cx);
        if matches!(polled, Poll::Ready(None | Some(Err(_)))) {
            if let Some(mut guard) = self.guard.take() {
                guard.armed = false;
            }
            self.rx.close();
        }
        polled
    }
}

/// One frame from `keeperd`: an answer to the shell's own request, or a
/// relay to run.
fn received(inner: &Arc<Inner>, host: &Arc<dyn RelayHost>, bytes: &[u8]) {
    let Ok(frame) = serde_json::from_slice::<Value>(bytes) else {
        tracing::warn!(target: "keeper::shell", "keeperd sent a line that is not JSON");
        return;
    };
    let call_id = frame
        .get("call_id")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    match frame.get("type").and_then(Value::as_str) {
        Some("reply") => {
            let waiter = inner.lock().forget(&call_id);
            if let Some(Waiter::Call(tx)) = waiter {
                let _ = tx.send(answer_of(&frame));
            }
        }
        Some("event") => {
            let pending = inner.lock();
            if let Some(Waiter::Watch(tx)) = pending.waiters.get(&call_id) {
                let _ = tx.send(Ok(frame.get("output").cloned().unwrap_or(Value::Null)));
            }
        }
        Some("end") => {
            let waiter = inner.lock().forget(&call_id);
            if let Some(Waiter::Watch(tx)) = waiter {
                if let Err(error) = answer_of(&frame) {
                    let _ = tx.send(Err(error));
                }
            }
        }
        // `keeperd` closes the shell's connection: the pair ends with it.
        Some("close") => {
            tracing::info!(target: "keeper::shell", "keeper's background service closed the shell's channel");
        }
        Some("call") => relay_call(inner, host, call_id, &frame),
        Some("watch") => relay_watch(inner, host, call_id, &frame),
        Some("cancel") => {
            if let Some(relay) = inner.lock().relays.remove(&call_id) {
                relay.abort();
            }
        }
        Some("close_facts") => {
            let host = Arc::clone(host);
            let inner = Arc::clone(inner);
            tokio::task::spawn_blocking(move || {
                let facts = host.close_facts();
                inner.send(&json!({"type": "reply", "call_id": call_id, "output": facts}));
            });
        }
        Some("open_window") => {
            let link = frame.get("link").and_then(Value::as_str).map(str::to_owned);
            let opening = host.open_window(link);
            let inner = Arc::clone(inner);
            tokio::spawn(async move {
                let answer = match opening.await {
                    Ok(()) => json!({"type": "reply", "call_id": call_id,
                                     "output": {"window": "focused"}}),
                    Err(()) => json!({"type": "reply", "call_id": call_id,
                                      "error": wire_of(&OpError::new(ErrorCode::Unavailable,
                                          "window_closed", "keeper's window is not open"))}),
                };
                inner.send(&answer);
            });
        }
        Some("window_show") => {
            let event = frame
                .get("event")
                .cloned()
                .and_then(|v| serde_json::from_value::<keeper_daemon_api::WindowShowEvent>(v).ok());
            let inner = Arc::clone(inner);
            let Some(event) = event else {
                inner.send(&json!({"type": "reply", "call_id": call_id,
                    "error": wire_of(&OpError::invalid_argument("/event", "invalid window_show event"))}));
                return;
            };
            let showing = host.window_show(event);
            tokio::spawn(async move {
                let answer = match showing.await {
                    Ok(()) => json!({"type": "reply", "call_id": call_id,
                                     "output": {"status": "shown"}}),
                    Err(()) => json!({"type": "reply", "call_id": call_id,
                                      "error": wire_of(&OpError::new(ErrorCode::Unavailable,
                                          "window_closed", "keeper's window is not open"))}),
                };
                inner.send(&answer);
            });
        }
        other => {
            tracing::warn!(target: "keeper::shell", kind = ?other, "keeperd sent an unknown frame");
        }
    }
}

fn answer_of(frame: &Value) -> Reply {
    match frame.get("error").filter(|error| !error.is_null()) {
        Some(error) => Err(
            serde_json::from_value::<WireError>(error.clone()).map_or_else(
                |_| {
                    OpError::new(
                        ErrorCode::Internal,
                        "shell",
                        "an error frame the shell cannot read",
                    )
                },
                |error| op_error(&error),
            ),
        ),
        None => Ok(frame.get("output").cloned().unwrap_or(Value::Null)),
    }
}

/// A relay the window will not run, answered exactly as an unknown
/// operation (`LocalDispatcher::relayed`'s answer, byte for byte).
fn refused(inner: &Inner, call_id: &str, terminal: &str, operation: &str) {
    let error = wire_of(&OpError::new(
        ErrorCode::NotFound,
        "unknown_operation",
        operation,
    ));
    inner.send(&json!({"type": terminal, "call_id": call_id, "error": error}));
}

/// The relay's caller, its operation and input, when the window runs it: a
/// wire caller with its door, or the person only for what one of the
/// window's own requests in flight allows (once). `None`: refused.
fn admitted(
    inner: &Inner,
    kind: RelayKind,
    frame: &Value,
) -> Result<(Relayed, String, Value), String> {
    let operation = frame
        .get("operation")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    let input = frame.get("input").cloned().unwrap_or(Value::Null);
    let Some(caller) = relayed_caller(frame) else {
        tracing::warn!(target: "keeper::shell", operation = %operation, "a relay named no caller the window knows; refused");
        return Err(operation);
    };
    if caller == Relayed::Local && !inner.lock().take_local(kind, &operation, &input) {
        tracing::warn!(target: "keeper::shell", operation = %operation, "a relay as the person matched no request of this window; refused");
        return Err(operation);
    }
    Ok((caller, operation, input))
}

fn relay_call(inner: &Arc<Inner>, host: &Arc<dyn RelayHost>, call_id: String, frame: &Value) {
    let (caller, operation, input) = match admitted(inner, RelayKind::Call, frame) {
        Ok(admitted) => admitted,
        Err(operation) => {
            refused(inner, &call_id, "reply", &operation);
            return;
        }
    };
    let work = host.relayed_call(caller, operation, input);
    let done = Arc::clone(inner);
    let id = call_id.clone();
    let mut pending = inner.lock();
    if pending.ended {
        return;
    }
    let task = tokio::spawn(async move {
        let answer = work.await;
        if done.lock().relays.remove(&id).is_none() {
            return;
        }
        let frame = match answer {
            Ok(output) => json!({"type": "reply", "call_id": id, "output": output}),
            Err(error) => json!({"type": "reply", "call_id": id, "error": wire_of(&error)}),
        };
        done.send(&frame);
    });
    pending.relays.insert(call_id, task.abort_handle());
}

fn relay_watch(inner: &Arc<Inner>, host: &Arc<dyn RelayHost>, call_id: String, frame: &Value) {
    let (caller, operation, input) = match admitted(inner, RelayKind::Watch, frame) {
        Ok(admitted) => admitted,
        Err(operation) => {
            refused(inner, &call_id, "end", &operation);
            return;
        }
    };
    let mut stream = host.relayed_watch(caller, operation, input);
    let done = Arc::clone(inner);
    let id = call_id.clone();
    let mut pending = inner.lock();
    if pending.ended {
        return;
    }
    let task = tokio::spawn(async move {
        let mut seq: u64 = 0;
        loop {
            let item = std::future::poll_fn(|cx| stream.as_mut().poll_next(cx)).await;
            let frame = match item {
                Some(Ok(output)) => {
                    seq += 1;
                    json!({"type": "event", "call_id": id, "seq": seq, "output": output})
                }
                Some(Err(error)) => {
                    json!({"type": "end", "call_id": id, "error": wire_of(&error)})
                }
                None => json!({"type": "end", "call_id": id}),
            };
            let last = frame["type"] == "end";
            if last && done.lock().relays.remove(&id).is_none() {
                return;
            }
            if !done.send(&frame) || last {
                return;
            }
        }
    });
    pending.relays.insert(call_id, task.abort_handle());
}
