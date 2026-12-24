//! The socket (protocol note §4): `GET /ws?orchestrationProtocol=2` with the
//! credential, then one JSON object per text frame.
//!
//! The upgrade is written here, on a connection whose far end was checked
//! ([`crate::peer`]), and not by `tungstenite`, whose handshake logs the
//! request it sends — the credential with it — at trace level (INV-4).
//!
//! From then on each connection is a blocking `tungstenite` client on a thread
//! of its own, bridged to async by channels. `tungstenite` logs every message
//! whole at trace level, titles and folders with it: nothing said on that thread
//! reaches a log, whatever level the person asks for. The thread reads for a short
//! time at once, even while bytes trickle in ([`Paced`]), so between two reads
//! it sends what it was asked to and sees whether it is still wanted: it ends
//! within a moment of its [`Socket`] being dropped. Every `Chunk` is
//! acknowledged by the thread the moment it arrives, so a slow reader never
//! stalls the server's stream; one that takes nothing while more than the
//! caps of [`limits`] arrives loses the connection.

use std::io::{ErrorKind, Read, Write};
use std::net::TcpStream;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{self as std_mpsc, TryRecvError};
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

/// One connection, open. Dropping it closes it.
pub(crate) struct Socket {
    out: std_mpsc::SyncSender<String>,
    inc: mpsc::Receiver<Waiting>,
    /// The bytes of what waits in `inc`.
    waiting: Arc<AtomicUsize>,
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
    let (out, out_rx) = std_mpsc::sync_channel(limits::UNSENT_MESSAGES);
    let (inc_tx, inc) = mpsc::channel(limits::WAITING_MESSAGES);
    let waiting = Arc::new(AtomicUsize::new(0));
    let thread = Thread {
        ws,
        timing: *timing,
        out: out_rx,
        inc: inc_tx,
        waiting: Arc::clone(&waiting),
    };
    std::thread::Builder::new()
        .name("keeper-t3-socket".to_owned())
        .spawn(move || with_default(NoSubscriber::new(), || thread.follow()))
        .map_err(|_| CompanionError::Unreachable)?;
    Ok(Socket {
        out,
        inc,
        waiting,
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
    /// / `PeerUnreachable` / `ThreadNotFound`.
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
                            "unknown_link" | "expired" | "disabled" | "rejected" => {
                                CompanionError::LinkNotPaired
                            }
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
    /// answered; `unreachable` or timeout maps to `PeerUnreachable`; revoked/unpaired
    /// links map to `LinkNotPaired` (C5-REQ-11, matching 2.3).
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
) -> Result<WebSocket<Paced>, CompanionError> {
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
    let stream = Paced::new(stream, timing).map_err(|_| CompanionError::Unreachable)?;
    let config = WebSocketConfig::default()
        .max_message_size(Some(limits::MESSAGE))
        .max_frame_size(Some(limits::MESSAGE))
        .max_write_buffer_size(limits::UNSENT_BYTES);
    Ok(WebSocket::from_partially_read(
        stream,
        answer.rest,
        Role::Client,
        Some(config),
    ))
}

/// A blocking connection that reads and writes until `until` and then says
/// it would wait. A timeout on the socket itself bounds one read of it, and
/// a server that sends a byte before each one is up would hold the thread for
/// as long as it likes.
struct Paced {
    stream: TcpStream,
    until: Instant,
    /// How long reading, and writing, goes on at once.
    read: Duration,
    write: Duration,
}

impl Paced {
    fn new(stream: tokio::net::TcpStream, timing: &Timing) -> std::io::Result<Self> {
        let stream = stream.into_std()?;
        stream.set_nonblocking(false)?;
        stream.set_read_timeout(Some(timing.tick))?;
        stream.set_write_timeout(Some(timing.connect))?;
        Ok(Self {
            stream,
            until: Instant::now(),
            read: timing.tick,
            write: timing.connect,
        })
    }

    fn in_time(&self) -> std::io::Result<()> {
        if Instant::now() < self.until {
            Ok(())
        } else {
            Err(ErrorKind::WouldBlock.into())
        }
    }
}

impl Read for Paced {
    fn read(&mut self, buffer: &mut [u8]) -> std::io::Result<usize> {
        self.in_time()?;
        self.stream.read(buffer)
    }
}

impl Write for Paced {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.in_time()?;
        self.stream.write(bytes)
    }

    fn flush(&mut self) -> std::io::Result<()> {
        self.stream.flush()
    }
}

/// Send `text`; whether it went. One that could not go in time is a lost
/// connection.
fn send(ws: &mut WebSocket<Paced>, text: String) -> bool {
    let paced = ws.get_mut();
    paced.until = Instant::now() + paced.write;
    ws.send(Message::text(text)).is_ok()
}

fn close(mut ws: WebSocket<Paced>) {
    let paced = ws.get_mut();
    paced.until = Instant::now() + paced.read;
    let _ = ws.close(None);
    let _ = ws.flush();
}

/// A connection's thread and what it is bridged by.
struct Thread {
    ws: WebSocket<Paced>,
    timing: Timing,
    out: std_mpsc::Receiver<String>,
    inc: mpsc::Sender<Waiting>,
    waiting: Arc<AtomicUsize>,
}

impl Thread {
    /// Read and write until the connection is lost or no longer wanted.
    fn follow(self) {
        let Self {
            mut ws,
            timing,
            out,
            inc,
            waiting,
        } = self;
        // The last whole message received, and the last Ping sent: only the
        // first says the server lives.
        let mut heard = Instant::now();
        let mut pinged = Instant::now();
        loop {
            loop {
                match out.try_recv() {
                    Ok(text) => {
                        if !send(&mut ws, text) {
                            return;
                        }
                    }
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => return close(ws),
                }
            }
            if inc.is_closed() || heard.elapsed() >= timing.liveness {
                return close(ws);
            }
            if heard.elapsed() >= timing.ping && pinged.elapsed() >= timing.ping {
                if !send(&mut ws, json!({ "_tag": "Ping" }).to_string()) {
                    return;
                }
                pinged = Instant::now();
            }
            let paced = ws.get_mut();
            paced.until = Instant::now() + paced.read;
            match ws.read() {
                Ok(Message::Text(text)) => {
                    heard = Instant::now();
                    // A frame that is not JSON is passed by, as T3 does ours.
                    let Ok(frame) = serde_json::from_str::<Value>(text.as_str()) else {
                        continue;
                    };
                    let tag = frame.get("_tag").and_then(Value::as_str);
                    let request = frame.get("requestId").and_then(Value::as_str);
                    let answer = match (tag, request) {
                        (Some("Chunk"), Some(id)) => {
                            Some(json!({ "_tag": "Ack", "requestId": id }))
                        }
                        (Some("Ping"), _) => Some(json!({ "_tag": "Pong" })),
                        _ => None,
                    };
                    if answer.is_some_and(|answer| !send(&mut ws, answer.to_string())) {
                        return;
                    }
                    let size = text.as_str().len();
                    let held = waiting.fetch_add(size, Ordering::AcqRel);
                    if held.saturating_add(size) > limits::WAITING_BYTES
                        || inc.try_send((frame, size)).is_err()
                    {
                        // Its reader is gone, or takes less than comes.
                        return close(ws);
                    }
                }
                Ok(Message::Close(_)) => return,
                Ok(_) => heard = Instant::now(),
                Err(tungstenite::Error::Io(error))
                    if matches!(
                        error.kind(),
                        ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted
                    ) => {}
                Err(_) => return,
            }
        }
    }
}
