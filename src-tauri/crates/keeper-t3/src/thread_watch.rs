//! The per-conversation live stream (`orchestration.subscribeThread`, CV/AD-3,
//! CV/AD-4, C2-REQ-11, C2-REQ-12): `watch_thread(thread_id)`.
//!
//! Subscribes with `requestCompletionMarker: true` and `acceptTextDeltas: true`,
//! decoding the opening snapshot and every incremental text delta, turn item,
//! tool call, pending approval and run-state update into port events. When the
//! connection drops, emits [`ThreadWatchEvent::Lost`] and reconnects with
//! growing backoff; fatal errors (`Revoked`, `NotConnected`, `ThreadNotFound`,
//! `WrongVersion`, `NotYours`) end the stream.
//!
//! Like [`crate::watch`], this is one async step at a time with no detached
//! task: dropping the stream closes its WebSocket immediately.

use std::collections::VecDeque;
use std::time::Duration;

use keeper_ports::companion::{BoxStream, CompanionError, ThreadWatchEvent};
use serde_json::{json, Value};
use tokio::time::Instant;

use crate::socket::{chunks, exit, exits, Socket};
use crate::{decode, discover, T3Server};

/// Send one `orchestration.subscribeThread` request on `socket`, returning its
/// wire request id. Shared by [`stream`] and one-shot neighbour snapshot reads.
pub(crate) fn subscribe_thread_request(
    socket: &mut Socket,
    thread_id: &str,
    after_sequence: Option<u64>,
    accept_text_deltas: bool,
) -> Result<String, CompanionError> {
    let mut payload = json!({
        "threadId": thread_id,
        "requestCompletionMarker": true,
    });
    if accept_text_deltas {
        payload["acceptTextDeltas"] = json!(true);
    }
    if let Some(after_sequence) = after_sequence {
        payload["afterSequence"] = json!(after_sequence);
    }
    socket.request("orchestration.subscribeThread", payload)
}

/// Map an `Exit` frame of `orchestration.subscribeThread` to its port error,
/// translating a `"not found"` refusal to [`CompanionError::ThreadNotFound`].
pub(crate) fn subscribe_thread_exit(frame: &Value) -> CompanionError {
    match exit(frame) {
        Err(CompanionError::Refused(refusal))
            if refusal
                .sentence()
                .to_ascii_lowercase()
                .contains("not found") =>
        {
            CompanionError::ThreadNotFound
        }
        Err(error) => error,
        Ok(_) => CompanionError::Unreachable,
    }
}

struct ThreadWatcher {
    server: T3Server,
    thread_id: String,
    cursor: u64,
    socket: Option<(Socket, String)>,
    live_by: Option<Instant>,
    pending: VecDeque<ThreadWatchEvent>,
    ended: bool,
    waits: bool,
    pause: Duration,
    said: Option<CompanionError>,
}

pub(crate) fn stream(server: T3Server, thread_id: String) -> BoxStream<'static, ThreadWatchEvent> {
    let pause = server.inner().timing.backoff_first;
    let mut watcher = ThreadWatcher {
        server,
        thread_id,
        cursor: 0,
        socket: None,
        live_by: None,
        pending: VecDeque::new(),
        ended: false,
        waits: false,
        pause,
        said: None,
    };
    if !discover::thread_id(&watcher.thread_id) {
        watcher.lose(CompanionError::ThreadNotFound);
    }
    Box::pin(futures_util::stream::unfold(watcher, step))
}

async fn step(mut watcher: ThreadWatcher) -> Option<(ThreadWatchEvent, ThreadWatcher)> {
    loop {
        if let Some(event) = watcher.pending.pop_front() {
            return Some((event, watcher));
        }
        if watcher.ended {
            return None;
        }
        let silent = Instant::now() + watcher.server.inner().timing.liveness;
        let until = watcher.live_by.map_or(silent, |by| by.min(silent));
        match watcher.socket.as_mut() {
            None => watcher.connect().await,
            Some((socket, _)) => match tokio::time::timeout_at(until, socket.next()).await {
                Ok(Some(frame)) => watcher.frame(&frame),
                Err(_) | Ok(None) => watcher.lose(CompanionError::Unreachable),
            },
        }
    }
}

impl ThreadWatcher {
    async fn connect(&mut self) {
        if self.waits {
            tokio::time::sleep(self.pause).await;
            let max = self.server.inner().timing.backoff_max;
            self.pause = (self.pause * 2).min(max);
        }
        self.waits = true;
        match self.subscribe().await {
            Ok(subscribed) => {
                self.socket = Some(subscribed);
                self.live_by = Some(Instant::now() + self.server.inner().timing.request);
            }
            Err(error) => self.lose(error),
        }
    }

    async fn subscribe(&self) -> Result<(Socket, String), CompanionError> {
        let mut socket = self.server.open().await?;
        let after = (self.cursor > 0).then_some(self.cursor);
        let id = subscribe_thread_request(&mut socket, &self.thread_id, after, true)?;
        Ok((socket, id))
    }

    fn lose(&mut self, error: CompanionError) {
        self.socket = None;
        let fatal = error.ends_watch()
            || matches!(
                error,
                CompanionError::ThreadNotFound | CompanionError::Refused(_)
            );
        if fatal {
            self.pending.push_back(ThreadWatchEvent::Lost(error));
            self.ended = true;
            return;
        }
        if self.said.as_ref() != Some(&error) {
            self.pending
                .push_back(ThreadWatchEvent::Lost(error.clone()));
        }
        self.said = Some(error);
    }

    fn frame(&mut self, frame: &Value) {
        let Some(id) = self.socket.as_ref().map(|(_, id)| id.clone()) else {
            return;
        };
        if exits(frame, &id) {
            return self.lose(subscribe_thread_exit(frame));
        }
        if !chunks(frame, &id) {
            return;
        }
        let items = frame.get("values").and_then(Value::as_array);
        for item in items.into_iter().flatten() {
            self.item(item);
            if self.ended {
                return;
            }
        }
    }

    fn item(&mut self, item: &Value) {
        match item.get("kind").and_then(Value::as_str) {
            Some("snapshot") => match decode::thread_snapshot(&self.thread_id, item) {
                Ok(snapshot) => {
                    self.cursor = self.cursor.max(snapshot.sequence);
                    self.pending
                        .push_back(ThreadWatchEvent::Snapshot(Box::new(snapshot)));
                }
                Err(error) => self.lose(error),
            },
            Some("synchronized") => {
                self.live_by = None;
                self.said = None;
                self.pause = self.server.inner().timing.backoff_first;
                self.pending.push_back(ThreadWatchEvent::Live {
                    sequence: self.cursor,
                });
            }
            Some("event" | "text-delta") => {
                if let Some((sequence, delta)) = decode::thread_delta(item) {
                    if sequence > self.cursor {
                        self.cursor = sequence;
                    }
                    self.pending
                        .push_back(ThreadWatchEvent::Delta { sequence, delta });
                }
            }
            _ => {}
        }
    }
}
