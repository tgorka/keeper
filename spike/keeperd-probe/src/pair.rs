//! The shell channel as the probe speaks it: JSON lines over the socket pair.
//! Shell → daemon `{"id", "op", "input"}`; daemon → shell `{"id", "ok"}`,
//! `{"id", "error": {"code", "reason"}}`, or an event `{"event", …}`.
//! Routing the pair through keeper-wire's `conn` with a local caller is E02
//! S3's work; the probe proves the authority, not the framing.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use keeper_runtime::LocalDispatcher;
use serde_json::{json, Value};
use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _, BufReader};
use tokio::net::unix::OwnedWriteHalf;
use tokio::net::UnixStream;
use tokio::sync::{broadcast, mpsc, oneshot};

fn line(frame: &Value) -> Vec<u8> {
    let mut bytes = serde_json::to_vec(frame).unwrap_or_default();
    bytes.push(b'\n');
    bytes
}

/// The daemon's end: every frame on it is `Caller::Local`, because only
/// `LocalDispatcher` answers it. Links from `probe.link` are pushed as
/// events. Returns when the shell closes its end.
pub async fn serve(
    stream: UnixStream,
    local: LocalDispatcher,
    mut links: broadcast::Receiver<String>,
) {
    let (read, mut write) = stream.into_split();
    let (tx, mut rx) = mpsc::unbounded_channel::<Value>();
    let writer = tokio::spawn(async move {
        while let Some(frame) = rx.recv().await {
            if write.write_all(&line(&frame)).await.is_err() {
                break;
            }
        }
    });
    let events = tx.clone();
    let forward = tokio::spawn(async move {
        loop {
            match links.recv().await {
                Ok(url) => {
                    if events.send(json!({"event": "link", "url": url})).is_err() {
                        break;
                    }
                }
                Err(broadcast::error::RecvError::Lagged(_)) => continue,
                Err(broadcast::error::RecvError::Closed) => break,
            }
        }
    });
    let mut lines = BufReader::new(read).lines();
    while let Ok(Some(text)) = lines.next_line().await {
        let request: Value = match serde_json::from_str(&text) {
            Ok(value) => value,
            Err(_) => {
                let _ = tx.send(
                    json!({"id": null, "error": {"code": "INVALID_ARGUMENT", "reason": "frame"}}),
                );
                continue;
            }
        };
        let id = request.get("id").cloned().unwrap_or(Value::Null);
        let op = request
            .get("op")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let input = request.get("input").cloned().unwrap_or_else(|| json!({}));
        let local = local.clone();
        let tx = tx.clone();
        tokio::spawn(async move {
            let reply = local.call(&op, input).await;
            let frame = match reply {
                Ok(ok) => json!({"id": id, "ok": ok}),
                Err(error) => {
                    json!({"id": id, "error": {"code": error.code.as_str(), "reason": error.reason}})
                }
            };
            if op != "probe.ping" {
                tracing::info!(channel = "pair", operation = %op, answer = %frame, "pair call answered");
            }
            let _ = tx.send(frame);
        });
    }
    tracing::info!("the shell closed its end of the pair");
    forward.abort();
    drop(tx);
    let _ = writer.await;
}

type Pending = Arc<Mutex<HashMap<u64, oneshot::Sender<Value>>>>;

/// The shell's end.
pub struct PairClient {
    write: tokio::sync::Mutex<OwnedWriteHalf>,
    pending: Pending,
    next: AtomicU64,
}

impl PairClient {
    /// The client, and the daemon's events (closed when the daemon's end is).
    pub fn new(stream: UnixStream) -> (Self, mpsc::UnboundedReceiver<Value>) {
        let (read, write) = stream.into_split();
        let pending: Pending = Arc::default();
        let (events, rx) = mpsc::unbounded_channel();
        let waiting = Arc::clone(&pending);
        tokio::spawn(async move {
            let mut lines = BufReader::new(read).lines();
            while let Ok(Some(text)) = lines.next_line().await {
                let Ok(frame) = serde_json::from_str::<Value>(&text) else {
                    continue;
                };
                if frame.get("event").is_some() {
                    let _ = events.send(frame);
                } else if let Some(id) = frame.get("id").and_then(Value::as_u64) {
                    let waiter = waiting
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .remove(&id);
                    if let Some(waiter) = waiter {
                        let _ = waiter.send(frame);
                    }
                }
            }
            waiting
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clear();
        });
        let client = Self {
            write: tokio::sync::Mutex::new(write),
            pending,
            next: AtomicU64::new(1),
        };
        (client, rx)
    }

    /// One call: `Ok(output)` or `Err(error object)`.
    pub async fn call(&self, op: &str, input: Value) -> Result<Value, Value> {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        self.pending
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(id, tx);
        let frame = json!({"id": id, "op": op, "input": input});
        if self
            .write
            .lock()
            .await
            .write_all(&line(&frame))
            .await
            .is_err()
        {
            return Err(json!({"code": "UNAVAILABLE", "reason": "pair_closed"}));
        }
        match rx.await {
            Ok(mut frame) => match frame.get_mut("ok") {
                Some(ok) => Ok(ok.take()),
                None => Err(frame
                    .get_mut("error")
                    .map(Value::take)
                    .unwrap_or(Value::Null)),
            },
            Err(_) => Err(json!({"code": "UNAVAILABLE", "reason": "pair_closed"})),
        }
    }
}
