//! The local workflows live stream (`workflows.subscribe`, C5-REQ-10, C5-REQ-11):
//! `watch_workflows()`.
//!
//! Subscribes to `workflows.subscribe` `{}` on protocol 2 (whole-list frames, and
//! also handles incremental `_tag: "changed"` frames defensively). When the
//! connection drops, emits [`WorkflowsWatchEvent::Lost`] and reconnects with
//! growing backoff; fatal errors (`ends_watch`) end the stream.
//!
//! Like [`crate::watch`] and [`crate::thread_watch`], this is one async step at
//! a time with no detached task: dropping the stream closes its WebSocket
//! immediately.

use std::collections::VecDeque;
use std::time::Duration;

use keeper_ports::companion::{BoxStream, CompanionError, WorkflowsSnapshot, WorkflowsWatchEvent};
use serde_json::{json, Value};
use tokio::time::Instant;

use crate::socket::{exit, exits, Socket};
use crate::{decode, T3Server};

struct WorkflowsWatcher {
    server: T3Server,
    environment_id: String,
    last_snapshot: Option<WorkflowsSnapshot>,
    socket: Option<(Socket, String)>,
    live_by: Option<Instant>,
    pending: VecDeque<WorkflowsWatchEvent>,
    ended: bool,
    waits: bool,
    pause: Duration,
    said: Option<CompanionError>,
}

pub(crate) fn stream(server: T3Server) -> BoxStream<'static, WorkflowsWatchEvent> {
    let pause = server.inner().timing.backoff_first;
    let watcher = WorkflowsWatcher {
        server,
        environment_id: String::new(),
        last_snapshot: None,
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

async fn step(mut watcher: WorkflowsWatcher) -> Option<(WorkflowsWatchEvent, WorkflowsWatcher)> {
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

impl WorkflowsWatcher {
    async fn connect(&mut self) {
        if self.waits {
            tokio::time::sleep(self.pause).await;
            let max = self.server.inner().timing.backoff_max;
            self.pause = (self.pause * 2).min(max);
        }
        self.waits = true;
        match self.subscribe().await {
            Ok((env_id, socket, id)) => {
                self.environment_id = env_id;
                self.socket = Some((socket, id));
                self.live_by = Some(Instant::now() + self.server.inner().timing.request);
            }
            Err(error) => self.lose(error),
        }
    }

    async fn subscribe(&self) -> Result<(String, Socket, String), CompanionError> {
        let (env_id, mut socket) = self.server.open_with_env().await?;
        let id = socket.request("workflows.subscribe", json!({}))?;
        Ok((env_id, socket, id))
    }

    fn lose(&mut self, error: CompanionError) {
        self.socket = None;
        let fatal = error.ends_watch() || matches!(error, CompanionError::Refused(_));
        if fatal {
            self.pending.push_back(WorkflowsWatchEvent::Lost(error));
            self.ended = true;
            return;
        }
        if self.said.as_ref() != Some(&error) {
            self.pending
                .push_back(WorkflowsWatchEvent::Lost(error.clone()));
        }
        self.said = Some(error);
    }

    fn frame(&mut self, frame: &Value) {
        let Some(id) = self.socket.as_ref().map(|(_, id)| id.clone()) else {
            return;
        };
        if exits(frame, &id) {
            let why = match exit(frame) {
                Err(error) => error,
                Ok(_) => CompanionError::Unreachable,
            };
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

    fn item(&mut self, item: &Value) {
        let is_change = item.get("_tag").and_then(Value::as_str) == Some("changed");
        if is_change {
            let snapshot = self.last_snapshot.get_or_insert_with(|| WorkflowsSnapshot {
                environment_id: self.environment_id.clone(),
                ..WorkflowsSnapshot::default()
            });
            decode::apply_workflows_change(snapshot, item);
            let cloned = snapshot.clone();
            self.pending
                .push_back(WorkflowsWatchEvent::Snapshot(Box::new(cloned)));
        } else {
            match decode::workflows_snapshot(self.environment_id.clone(), item) {
                Ok(snapshot) => {
                    self.last_snapshot = Some(snapshot.clone());
                    self.pending
                        .push_back(WorkflowsWatchEvent::Snapshot(Box::new(snapshot)));
                }
                Err(error) => {
                    self.lose(error);
                    return;
                }
            }
        }
        if self.live_by.is_some() {
            self.live_by = None;
            self.said = None;
            self.pause = self.server.inner().timing.backoff_first;
            self.pending.push_back(WorkflowsWatchEvent::Live);
        }
    }
}
