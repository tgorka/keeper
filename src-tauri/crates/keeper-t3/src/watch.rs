//! The shell stream (protocol note §5, E01-REQ-08): `watch(sequence)`.
//!
//! It subscribes with `afterSequence` and `httpSnapshotFallback`, and maps
//! the items to the port's changes. When the connection is lost it says
//! [`WatchEvent::Lost`], finds the server again (a restarted one may listen on
//! a new port), and subscribes again from the last sequence it applied, after
//! pauses of 1, 2, 4 … 30 s that start again once it is `Live`. It ends after
//! [`WatchEvent::Resync`] and after a loss nothing but the person can mend.
//!
//! The stream is one async step at a time with no task of its own: dropping it
//! drops its connection, whose thread then ends.

use std::collections::VecDeque;
use std::time::Duration;

use keeper_ports::companion::{BoxStream, Change, CompanionError, WatchEvent};
use serde_json::{json, Value};
use tokio::time::Instant;

use crate::decode;
use crate::socket::{exit, exits, Socket};
use crate::T3Server;

struct Watcher {
    server: T3Server,
    /// The last sequence applied.
    cursor: u64,
    socket: Option<(Socket, String)>,
    /// Until when this connection must have caught up; `None` once it has.
    /// What else it says gives it no more time.
    live_by: Option<Instant>,
    pending: VecDeque<WatchEvent>,
    ended: bool,
    /// Whether the next connect waits first.
    waits: bool,
    pause: Duration,
    /// The last loss said, so a server that stays down is said once.
    said: Option<CompanionError>,
}

pub(crate) fn stream(server: T3Server, sequence: u64) -> BoxStream<'static, WatchEvent> {
    let pause = server.inner().timing.backoff_first;
    let watcher = Watcher {
        server,
        cursor: sequence,
        socket: None,
        live_by: None,
        pending: VecDeque::new(),
        ended: false,
        waits: false,
        pause,
        said: None,
    };
    Box::pin(futures_util::stream::unfold(watcher, step))
}

async fn step(mut watcher: Watcher) -> Option<(WatchEvent, Watcher)> {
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
                // Silent or not caught up for too long, or closed (1000,
                // 1001, 1006 alike).
                Err(_) | Ok(None) => watcher.lose(CompanionError::Unreachable),
            },
        }
    }
}

impl Watcher {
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
        let id = socket.request(
            "orchestration.subscribeShell",
            json!({
                "requestCompletionMarker": true,
                "omitIdleSubagents": true,
                "omitOlderSettled": true,
                "afterSequence": self.cursor,
                "httpSnapshotFallback": true,
            }),
        )?;
        Ok((socket, id))
    }

    fn lose(&mut self, error: CompanionError) {
        self.socket = None;
        if error.ends_watch() {
            self.pending.push_back(WatchEvent::Lost(error));
            self.ended = true;
            return;
        }
        if self.said.as_ref() != Some(&error) {
            self.pending.push_back(WatchEvent::Lost(error.clone()));
        }
        self.said = Some(error);
    }

    fn end(&mut self, event: WatchEvent) {
        self.pending.push_back(event);
        self.ended = true;
        self.socket = None;
    }

    fn frame(&mut self, frame: &Value) {
        let Some(id) = self.socket.as_ref().map(|(_, id)| id.clone()) else {
            return;
        };
        if exits(frame, &id) {
            // The server ended the stream without saying it cannot replay.
            let why = exit(frame).err().unwrap_or(CompanionError::Unreachable);
            return self.lose(why);
        }
        let ours = frame.get("_tag").and_then(Value::as_str) == Some("Chunk")
            && frame.get("requestId").and_then(Value::as_str) == Some(id.as_str());
        if !ours {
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

    fn changed(&mut self, sequence: u64, change: Change) {
        self.cursor = self.cursor.max(sequence);
        self.pending
            .push_back(WatchEvent::Changed { sequence, change });
    }

    fn item(&mut self, item: &Value) {
        let sequence = item.get("sequence").and_then(Value::as_u64);
        let active = item
            .get("location")
            .and_then(Value::as_str)
            .is_none_or(|location| location == "active");
        match (item.get("kind").and_then(Value::as_str), sequence) {
            (Some("snapshot"), _) => {
                // Project identities only: its threads are empty and its
                // sequence is no cursor.
                if item.get("resolvedRepositoryIdentityRoots").is_some() {
                    return;
                }
                let at = item
                    .get("snapshot")
                    .and_then(|snapshot| snapshot.get("snapshotSequence"))
                    .and_then(Value::as_u64);
                if at.is_some_and(|at| at > self.cursor) {
                    self.end(WatchEvent::Resync);
                }
            }
            (Some("synchronized"), _) => {
                self.live_by = None;
                self.said = None;
                self.pause = self.server.inner().timing.backoff_first;
                self.pending.push_back(WatchEvent::Live {
                    sequence: self.cursor,
                });
            }
            (Some("snapshot-required"), _) => self.end(WatchEvent::Resync),
            (Some("thread.updated"), Some(sequence)) if active => {
                if let Some(row) = item.get("thread").and_then(decode::thread) {
                    self.changed(sequence, Change::Row(Box::new(row)));
                }
            }
            (Some("thread.removed"), Some(sequence)) if active => {
                if let Some(id) = item.get("threadId").and_then(Value::as_str) {
                    self.changed(sequence, Change::RowGone(id.to_owned()));
                }
            }
            (Some("project.updated"), Some(sequence)) => {
                if let Some(project) = item.get("project").and_then(decode::project) {
                    self.changed(sequence, Change::Project(project));
                }
            }
            (Some("project.removed"), Some(sequence)) => {
                if let Some(id) = item.get("projectId").and_then(Value::as_str) {
                    self.changed(sequence, Change::ProjectGone(id.to_owned()));
                }
            }
            // Unknown kinds, and what keeper did not ask for, are passed by.
            _ => {}
        }
    }
}
