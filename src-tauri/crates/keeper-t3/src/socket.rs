//! The socket (protocol note §4): `GET /ws?orchestrationProtocol=2` with the
//! credential, then one JSON object per text frame.
//!
//! The upgrade is written here, on a connection whose far end was checked
//! ([`crate::peer`]), and not by `tungstenite`, whose handshake logs the
//! request it sends — the credential with it — at trace level (INV-4).
//!
//! From then on each connection is a non-blocking `tungstenite` client driven by
//! OS readiness (`tokio::net::TcpStream::readable` / `writable`) and bridged by
//! channels, with zero idle wakeups between keepalive `Ping`s. `tungstenite`
//! logs every message whole at trace level, titles and folders with it: every
//! call into `tungstenite` runs under [`NoSubscriber`], so nothing said on the
//! wire reaches a log, whatever level the person asks for. A continuous flood
//! yields after a short slice ([`NonBlocking`]), so between slices the task
//! sends what it was asked to and sees whether it is still wanted: it ends at
//! once when its [`Socket`] is dropped. Every `Chunk` is acknowledged the
//! moment it arrives, so a slow reader never stalls the server's stream; one
//! that takes nothing while more than the caps of [`limits`] arrives loses the
//! connection.

use std::io::{ErrorKind, Read, Write};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::{Duration, Instant};

use keeper_ports::companion::{CompanionError, Refusal};
use serde_json::{json, Value};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::mpsc;
use tracing::subscriber::{with_default, NoSubscriber};
use tungstenite::handshake::client::generate_key;
use tungstenite::handshake::derive_accept_key;
use tungstenite::protocol::{Role, WebSocketConfig};
use tungstenite::{Message, WebSocket};

use crate::credential::Token;
use crate::discover::Base;
use crate::http::{error_of, PROTOCOL_HEADER};
use crate::peer::Checked;
use crate::{bounded, limits, Timing, PROTOCOL};

/// Maximum bytes drained synchronously before yielding back to the async loop.
const DRAIN_BYTES: usize = 256 * 1024;

/// Run `work` with `tungstenite`'s trace logging silenced (INV-4).
fn quiet<T>(work: impl FnOnce() -> T) -> T {
    with_default(NoSubscriber::new(), work)
}

/// One connection, open. Dropping it closes it.
pub(crate) struct Socket {
    out: mpsc::Sender<String>,
    inc: mpsc::Receiver<Waiting>,
    /// The bytes of what waits in `inc`.
    waiting: Arc<AtomicUsize>,
    /// Timer wakeups fired on this connection (for idle-wakeup verification).
    #[cfg(test)]
    timer_wakeups: Arc<AtomicUsize>,
    next_id: u64,
    /// How long a call may take, whatever else the server says meanwhile.
    limit: Duration,
}

/// A message its reader has not taken, and how many bytes it came in.
type Waiting = (Value, usize);

/// What an upgrade the server refused means: 426 is the protocol, the rest
/// as an HTTP read's.
fn upgrade_refused(status: u16, body: &[u8], version: &str) -> CompanionError {
    if status == 426 {
        CompanionError::WrongVersion(version.to_owned())
    } else {
        error_of(status, body)
    }
}

/// Upgrade `connection` to a socket of `base` with `token`. `version` is
/// the server's, for a refusal that names it. The caller bounds it.
pub(crate) async fn open(
    connection: Checked,
    base: &Base,
    token: &Token,
    version: &str,
    timing: &Timing,
) -> Result<Socket, CompanionError> {
    let ws = handshake(connection, upgrade(base, token), version, timing).await?;
    let (out, out_rx) = mpsc::channel(limits::UNSENT_MESSAGES);
    let (inc_tx, inc) = mpsc::channel(limits::WAITING_MESSAGES);
    let waiting = Arc::new(AtomicUsize::new(0));
    let timer_wakeups = Arc::new(AtomicUsize::new(0));
    let driver = Driver {
        ws,
        timing: *timing,
        out: out_rx,
        inc: inc_tx,
        waiting: Arc::clone(&waiting),
        timer_wakeups: Arc::clone(&timer_wakeups),
    };
    tokio::spawn(driver.follow());
    Ok(Socket {
        out,
        inc,
        waiting,
        #[cfg(test)]
        timer_wakeups,
        next_id: 0,
        limit: timing.request,
    })
}

/// The result of an `Exit` frame (protocol note §4): its value, or why not.
/// Only a `Fail`'s `error.message` is the server's sentence.
pub(crate) fn exit(frame: &Value) -> Result<Value, CompanionError> {
    let exit = frame.get("exit").unwrap_or(&Value::Null);
    match exit.get("_tag").and_then(Value::as_str) {
        Some("Success") => Ok(exit.get("value").cloned().unwrap_or(Value::Null)),
        Some("Failure") => {
            let causes = match exit.get("cause") {
                Some(Value::Array(causes)) => causes.iter().collect(),
                Some(cause) => vec![cause],
                None => Vec::new(),
            };
            for cause in causes {
                match cause.get("_tag").and_then(Value::as_str) {
                    Some("Fail") => {
                        let message = cause
                            .get("error")
                            .and_then(|error| error.get("message"))
                            .and_then(Value::as_str)
                            .unwrap_or_default();
                        return Err(CompanionError::Refused(Refusal::new(message)));
                    }
                    Some("Interrupt") => return Err(CompanionError::Unreachable),
                    _ => {}
                }
            }
            Err(CompanionError::Protocol)
        }
        _ => Err(CompanionError::Protocol),
    }
}

/// Whether `frame` is a `Chunk` of request `id`.
pub(crate) fn chunks(frame: &Value, id: &str) -> bool {
    frame.get("_tag").and_then(Value::as_str) == Some("Chunk")
        && frame.get("requestId").and_then(Value::as_str) == Some(id)
}

/// Inspect a `Failure` `Exit` frame for a T3 `PeerLinkThreadReadError` reason
/// (or `PeerLinkError` reason), returning `(reason, message)` when present.
pub(crate) fn peer_link_error(frame: &Value) -> Option<(&str, &str)> {
    let exit = frame.get("exit")?;
    if exit.get("_tag").and_then(Value::as_str) != Some("Failure") {
        return None;
    }
    let causes: Vec<&Value> = match exit.get("cause") {
        Some(Value::Array(causes)) => causes.iter().collect(),
        Some(cause) => vec![cause],
        None => Vec::new(),
    };
    for cause in causes {
        if cause.get("_tag").and_then(Value::as_str) == Some("Fail") {
            let error = cause.get("error")?;
            let reason = error.get("reason").and_then(Value::as_str)?;
            let message = error
                .get("message")
                .and_then(Value::as_str)
                .unwrap_or_default();
            return Some((reason, message));
        }
    }
    None
}

/// Whether `frame` is the `Exit` of request `id`.
pub(crate) fn exits(frame: &Value, id: &str) -> bool {
    frame.get("_tag").and_then(Value::as_str) == Some("Exit")
        && frame.get("requestId").and_then(Value::as_str) == Some(id)
}

impl Socket {
    /// Send request `tag` with `payload` (and the `headers: []` T3 requires);
    /// its id.
    pub fn request(&mut self, tag: &str, payload: Value) -> Result<String, CompanionError> {
        self.next_id += 1;
        let id = self.next_id.to_string();
        let frame = json!({
            "_tag": "Request",
            "id": id,
            "tag": tag,
            "payload": payload,
            "headers": [],
        });
        self.out
            .try_send(frame.to_string())
            .map_err(|_| CompanionError::Unreachable)?;
        Ok(id)
    }

    /// The next frame; `None` once the connection is lost.
    pub async fn next(&mut self) -> Option<Value> {
        let (frame, size) = self.inc.recv().await?;
        self.waiting.fetch_sub(size, Ordering::AcqRel);
        Some(frame)
    }

    /// Check whether a linked environment's thread can be reached through this
    /// local loopback T3 server (`peerLinks.subscribeThread`): succeeds on the
    /// first `Chunk`, or maps T3's `PeerLinkThreadReadError` to `LinkNotPaired`
    /// / `LinkExpired` / `LinkRefused` / `PeerUnreachable` / `ThreadNotFound`.
    pub async fn probe_linked_thread(
        &mut self,
        environment_id: &str,
        thread_id: &str,
        limit: Duration,
    ) -> Result<(), CompanionError> {
        let result = bounded(limit, async {
            let id = self.request(
                "peerLinks.subscribeThread",
                json!({
                    "environmentId": environment_id,
                    "threadId": thread_id,
                }),
            )?;
            loop {
                let frame = self.next().await.ok_or(CompanionError::PeerUnreachable)?;
                if chunks(&frame, &id) {
                    return Ok(());
                }
                if exits(&frame, &id) {
                    if let Some((reason, message)) = peer_link_error(&frame) {
                        return Err(match reason {
                            // Links are switched off on this device, or there is none.
                            "unknown_link" | "disabled" => CompanionError::LinkNotPaired,
                            "expired" => CompanionError::LinkExpired,
                            "rejected" => CompanionError::LinkRefused,
                            "unreachable" => CompanionError::PeerUnreachable,
                            "thread_not_found" => CompanionError::ThreadNotFound,
                            "incompatible" => CompanionError::Refused(Refusal::new(message)),
                            _ => CompanionError::PeerUnreachable,
                        });
                    }
                    // A clean empty exit or unknown failure without a peer-link error.
                    return match exit(&frame) {
                        Ok(_) => Ok(()),
                        Err(CompanionError::Refused(refusal)) => {
                            Err(CompanionError::Refused(refusal))
                        }
                        Err(_) => Err(CompanionError::PeerUnreachable),
                    };
                }
            }
        })
        .await;
        match result {
            Err(CompanionError::Unreachable) => Err(CompanionError::PeerUnreachable),
            other => other,
        }
    }

    /// Check whether a paired linked environment answers right now (awake and
    /// reachable) through this local loopback T3 server (`peerLinks.subscribeThread`
    /// with a probe thread id). `thread_not_found` proves the remote machine
    /// answered; `unreachable` or timeout maps to `PeerUnreachable`; an unpaired, an
    /// expired and a revoked link each to its own (C5-REQ-11, matching 2.3).
    pub async fn probe_linked_peer(
        &mut self,
        environment_id: &str,
        limit: Duration,
    ) -> Result<(), CompanionError> {
        match self
            .probe_linked_thread(environment_id, "__keeper_workflow_probe__", limit)
            .await
        {
            Ok(()) | Err(CompanionError::ThreadNotFound) => Ok(()),
            Err(other) => Err(other),
        }
    }

    /// One call: its `Exit`'s value. Frames of other requests are passed by,
    /// and give it no more time.
    pub async fn call(&mut self, tag: &str, payload: Value) -> Result<Value, CompanionError> {
        bounded(self.limit, async {
            let id = self.request(tag, payload)?;
            loop {
                let frame = self.next().await.ok_or(CompanionError::Unreachable)?;
                if exits(&frame, &id) {
                    return exit(&frame);
                }
            }
        })
        .await
    }
}

/// The upgrade request: its bytes (the credential among them) and the key
/// the answer must name.
struct Upgrade {
    bytes: Vec<u8>,
    key: String,
}

fn upgrade(base: &Base, token: &Token) -> Upgrade {
    let key = generate_key();
    let host = base.origin().replacen("http://", "", 1);
    let mut bytes = format!(
        "GET /ws?orchestrationProtocol={PROTOCOL} HTTP/1.1\r\nHost: {host}\r\nConnection: Upgrade\r\n\
         Upgrade: websocket\r\nSec-WebSocket-Version: 13\r\nSec-WebSocket-Key: {key}\r\n\
         {PROTOCOL_HEADER}: {PROTOCOL}\r\nAuthorization: "
    )
    .into_bytes();
    bytes.extend_from_slice(token.bearer().as_bytes());
    bytes.extend_from_slice(b"\r\n\r\n");
    Upgrade { bytes, key }
}

/// The upgrade's answer: its status, its headers (names in lower case) and
/// what came after its head.
struct Answer {
    status: u16,
    headers: Vec<(String, String)>,
    rest: Vec<u8>,
}

impl Answer {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    }
}

async fn answer(stream: &mut tokio::net::TcpStream) -> Result<Answer, CompanionError> {
    let mut read = Vec::new();
    let mut buffer = [0u8; 4096];
    let end = loop {
        if let Some(at) = read.windows(4).position(|w| w == b"\r\n\r\n") {
            break at + 4;
        }
        if read.len() > limits::HEAD {
            return Err(CompanionError::Protocol);
        }
        let n = stream
            .read(&mut buffer)
            .await
            .map_err(|_| CompanionError::Unreachable)?;
        if n == 0 {
            return Err(CompanionError::Unreachable);
        }
        read.extend_from_slice(&buffer[..n]);
    };
    let head = String::from_utf8_lossy(&read[..end]).into_owned();
    let mut lines = head.split("\r\n");
    let status = lines
        .next()
        .and_then(|line| line.split(' ').nth(1))
        .and_then(|code| code.parse().ok())
        .ok_or(CompanionError::Protocol)?;
    let headers = lines
        .filter_map(|line| line.split_once(':'))
        .map(|(name, value)| (name.trim().to_ascii_lowercase(), value.trim().to_owned()))
        .collect();
    Ok(Answer {
        status,
        headers,
        rest: read[end..].to_vec(),
    })
}

/// Ask for the upgrade on `connection`, and be given it.
async fn handshake(
    connection: Checked,
    request: Upgrade,
    version: &str,
    timing: &Timing,
) -> Result<WebSocket<NonBlocking>, CompanionError> {
    let mut stream = connection.into_stream();
    let Upgrade { bytes, key } = request;
    stream
        .write_all(&bytes)
        .await
        .map_err(|_| CompanionError::Unreachable)?;
    drop(bytes);
    let mut answer = answer(&mut stream).await?;
    if answer.status != 101 {
        let length = answer
            .header("content-length")
            .and_then(|length| length.parse::<usize>().ok())
            .unwrap_or(0)
            .min(limits::SMALL_BODY);
        if answer.rest.len() < length {
            let mut more = vec![0u8; length - answer.rest.len()];
            if stream.read_exact(&mut more).await.is_ok() {
                answer.rest.extend_from_slice(&more);
            }
        }
        return Err(upgrade_refused(answer.status, &answer.rest, version));
    }
    let accepted = answer
        .header("upgrade")
        .is_some_and(|value| value.eq_ignore_ascii_case("websocket"))
        && answer.header("sec-websocket-accept")
            == Some(derive_accept_key(key.as_bytes()).as_str());
    if !accepted {
        return Err(CompanionError::Protocol);
    }
    let stream = NonBlocking::new(stream, timing);
    let config = WebSocketConfig::default()
        .max_message_size(Some(limits::MESSAGE))
        .max_frame_size(Some(limits::MESSAGE))
        .max_write_buffer_size(limits::UNSENT_BYTES);
    Ok(quiet(|| {
        WebSocket::from_partially_read(stream, answer.rest, Role::Client, Some(config))
    }))
}

/// Non-blocking stream adapter over [`tokio::net::TcpStream`]. It never blocks
/// in the kernel; during a continuous flood of incoming bytes it yields back to
/// the async select loop once `budget` or `slice` is reached.
struct NonBlocking {
    stream: tokio::net::TcpStream,
    slice: Duration,
    until: Instant,
    budget: usize,
    yielded: bool,
}

impl NonBlocking {
    fn new(stream: tokio::net::TcpStream, timing: &Timing) -> Self {
        let now = Instant::now();
        Self {
            stream,
            slice: timing.tick,
            until: now,
            budget: DRAIN_BYTES,
            yielded: false,
        }
    }

    fn begin_slice(&mut self) {
        self.until = Instant::now() + self.slice;
        self.budget = DRAIN_BYTES;
        self.yielded = false;
    }
}

impl Read for NonBlocking {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        if self.budget == 0 || Instant::now() >= self.until {
            self.yielded = true;
            return Err(ErrorKind::WouldBlock.into());
        }
        let max = buffer.len().min(self.budget);
        let n = self.stream.try_read(&mut buffer[..max])?;
        self.budget -= n;
        Ok(n)
    }
}

impl Write for NonBlocking {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.stream.try_write(bytes)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Flush any buffered bytes in `ws`; `false` on a fatal write error.
fn flush_ws(ws: &mut WebSocket<NonBlocking>, write_since: &mut Option<Instant>) -> bool {
    match quiet(|| ws.flush()) {
        Ok(()) => {
            *write_since = None;
            true
        }
        Err(tungstenite::Error::Io(error))
            if matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::Interrupted) =>
        {
            write_since.get_or_insert_with(Instant::now);
            true
        }
        Err(_) => false,
    }
}

/// Queue `text` and flush what the socket accepts right now; `false` when the
/// write buffer is full or the connection failed.
fn queue_and_flush(
    ws: &mut WebSocket<NonBlocking>,
    text: String,
    write_since: &mut Option<Instant>,
) -> bool {
    match quiet(|| ws.write(Message::text(text))) {
        Ok(()) => {}
        Err(tungstenite::Error::Io(error))
            if matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::Interrupted) => {}
        Err(_) => return false,
    }
    flush_ws(ws, write_since)
}

fn close_ws(mut ws: WebSocket<NonBlocking>) {
    let _ = quiet(|| ws.close(None));
    let _ = quiet(|| ws.flush());
}

enum ReadOutcome {
    /// Kernel socket buffer drained (`EAGAIN`); wait on `readable()`.
    Parked,
    /// Slice budget reached while bytes were still arriving; yield once and continue.
    Yielded,
    /// Send a clean WebSocket close and terminate.
    Close,
    /// Peer closed or fatal error; drop immediately.
    Ended,
}

fn drain_reads(
    ws: &mut WebSocket<NonBlocking>,
    inc: &mpsc::Sender<Waiting>,
    waiting: &AtomicUsize,
    heard: &mut Instant,
    write_since: &mut Option<Instant>,
) -> ReadOutcome {
    ws.get_mut().begin_slice();
    loop {
        match quiet(|| ws.read()) {
            Ok(Message::Text(text)) => {
                *heard = Instant::now();
                // A frame that is not JSON is passed by, as T3 does ours.
                let Ok(frame) = serde_json::from_str::<Value>(text.as_str()) else {
                    continue;
                };
                let tag = frame.get("_tag").and_then(Value::as_str);
                let request = frame.get("requestId").and_then(Value::as_str);
                let answer = match (tag, request) {
                    (Some("Chunk"), Some(id)) => Some(json!({ "_tag": "Ack", "requestId": id })),
                    (Some("Ping"), _) => Some(json!({ "_tag": "Pong" })),
                    _ => None,
                };
                if answer
                    .is_some_and(|answer| !queue_and_flush(ws, answer.to_string(), write_since))
                {
                    return ReadOutcome::Ended;
                }
                let size = text.as_str().len();
                let held = waiting.fetch_add(size, Ordering::AcqRel);
                if held.saturating_add(size) > limits::WAITING_BYTES
                    || inc.try_send((frame, size)).is_err()
                {
                    // Its reader is gone, or takes less than comes.
                    return ReadOutcome::Close;
                }
            }
            Ok(Message::Ping(_)) => {
                *heard = Instant::now();
                if !flush_ws(ws, write_since) {
                    return ReadOutcome::Ended;
                }
            }
            Ok(Message::Close(_)) => {
                let _ = flush_ws(ws, write_since);
                return ReadOutcome::Ended;
            }
            Ok(_) => *heard = Instant::now(),
            Err(tungstenite::Error::Io(error)) if error.kind() == ErrorKind::Interrupted => {}
            Err(tungstenite::Error::Io(error))
                if matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) =>
            {
                return if ws.get_ref().yielded {
                    ReadOutcome::Yielded
                } else {
                    ReadOutcome::Parked
                };
            }
            Err(_) => return ReadOutcome::Ended,
        }
    }
}

/// A connection's async readiness task and what it is bridged by.
struct Driver {
    ws: WebSocket<NonBlocking>,
    timing: Timing,
    out: mpsc::Receiver<String>,
    inc: mpsc::Sender<Waiting>,
    waiting: Arc<AtomicUsize>,
    timer_wakeups: Arc<AtomicUsize>,
}

impl Driver {
    /// Wait on OS socket readiness, outgoing channel messages, and keepalive
    /// deadlines until the connection is lost or no longer wanted.
    async fn follow(self) {
        let Self {
            mut ws,
            timing,
            mut out,
            inc,
            waiting,
            timer_wakeups,
        } = self;
        // The last whole message received, and the last Ping sent: only the
        // first says the server lives.
        let mut heard = Instant::now();
        let mut pinged = heard;
        let mut write_since: Option<Instant> = None;
        let mut need_read = true;

        loop {
            loop {
                match out.try_recv() {
                    Ok(text) => {
                        if !queue_and_flush(&mut ws, text, &mut write_since) {
                            return;
                        }
                    }
                    Err(mpsc::error::TryRecvError::Empty) => break,
                    Err(mpsc::error::TryRecvError::Disconnected) => return close_ws(ws),
                }
            }

            if need_read {
                match drain_reads(&mut ws, &inc, &waiting, &mut heard, &mut write_since) {
                    ReadOutcome::Parked => need_read = false,
                    ReadOutcome::Yielded => {}
                    ReadOutcome::Close => return close_ws(ws),
                    ReadOutcome::Ended => return,
                }
            }

            let now = Instant::now();
            if inc.is_closed() || now.saturating_duration_since(heard) >= timing.liveness {
                return close_ws(ws);
            }
            if write_since
                .is_some_and(|since| now.saturating_duration_since(since) >= timing.connect)
            {
                return;
            }
            if now.saturating_duration_since(heard) >= timing.ping
                && now.saturating_duration_since(pinged) >= timing.ping
            {
                if !queue_and_flush(
                    &mut ws,
                    json!({ "_tag": "Ping" }).to_string(),
                    &mut write_since,
                ) {
                    return;
                }
                pinged = Instant::now();
            }

            if need_read {
                tokio::task::yield_now().await;
                continue;
            }

            let liveness_at = heard + timing.liveness;
            let ping_at = (heard + timing.ping).max(pinged + timing.ping);
            let mut deadline = liveness_at.min(ping_at);
            if let Some(since) = write_since {
                deadline = deadline.min(since + timing.connect);
            }

            let pending_write = write_since.is_some();
            tokio::select! {
                biased;
                () = inc.closed() => return close_ws(ws),
                message = out.recv() => match message {
                    Some(text) => {
                        if !queue_and_flush(&mut ws, text, &mut write_since) {
                            return;
                        }
                    }
                    None => return close_ws(ws),
                },
                ready = ws.get_ref().stream.writable(), if pending_write => {
                    if ready.is_err() || !flush_ws(&mut ws, &mut write_since) {
                        return;
                    }
                }
                ready = ws.get_ref().stream.readable() => {
                    if ready.is_err() {
                        return;
                    }
                    need_read = true;
                }
                () = tokio::time::sleep_until(tokio::time::Instant::from_std(deadline)) => {
                    timer_wakeups.fetch_add(1, Ordering::Relaxed);
                }
            }
        }
    }
}

#[cfg(all(test, unix))]
#[allow(clippy::expect_used, clippy::unwrap_used)]
mod tests {
    use std::sync::atomic::Ordering;
    use std::time::{Duration, Instant};

    use serde_json::json;

    use crate::tests::{connected, provider_timed};

    /// An idle socket sleeps on OS readiness until its `Ping` deadline rather
    /// than polling every `tick`, and wakes immediately when a request is sent.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_idle_socket_does_zero_polling_wakeups_and_wakes_at_once_to_send() {
        let (scene, _) = connected().await;
        let provider = provider_timed(&scene, |timing| {
            timing.tick = Duration::from_millis(20);
            timing.ping = Duration::from_secs(20);
            timing.liveness = Duration::from_secs(45);
        });

        let mut socket = provider.open().await.expect("open");
        let wakeups = std::sync::Arc::clone(&socket.timer_wakeups);

        // Over 15 ticks (300 ms at tick=20 ms), the old 5 Hz SO_RCVTIMEO loop
        // woke 15 times; readiness waiting must fire zero timer wakeups.
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(wakeups.load(Ordering::Relaxed), 0);

        // Sending a request wakes the socket immediately without waiting for a tick.
        let started = Instant::now();
        let value = socket
            .call("orchestration.getArchivedShellSnapshot", json!({}))
            .await
            .expect("answered");
        assert!(value.get("snapshotSequence").is_some());
        assert!(started.elapsed() < Duration::from_secs(1));
        assert_eq!(wakeups.load(Ordering::Relaxed), 0);
    }
}
