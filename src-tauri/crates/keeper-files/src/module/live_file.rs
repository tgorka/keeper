//! Runtime bindings for `files.live_*` operations (CV/AD-12, epic-rooms story 6.6).
//!
//! All live collaborative operations are local-window only (`Effect::Decide` / `wire_refuse`);
//! agents never open, edit, or follow live files.

use std::collections::HashMap;
use std::pin::Pin;
use std::sync::{Arc, Mutex, PoisonError};
use std::task::{Context, Poll};
use std::time::Duration;

use futures_core::Stream;
use keeper_files_api::catalogue::DomainTarget;
use keeper_files_api::live_file::{
    refusal_sentence, LiveCheckpointInput, LiveEditInput, LiveFollowEvent, LiveFollowInput,
    LiveJoinInput, LiveLeaveInput, LivePresenceAnswer, LivePresenceInput, LiveUndoAnswer,
    LiveUndoInput,
};
use keeper_ports::Source;
use keeper_runtime_api::{
    Bindings, BoxStream, CallContext, Decide, ErrorCode, OpError, Read, Reply,
};
use serde_json::Value;
use tokio::sync::mpsc;

use super::{chosen, usage, FilesBinding};
use crate::live_editor::{now_ms, LiveSession, DEFAULT_COALESCE_WINDOW};

type SessionKey = (String, String, String);

/// The live files keeper's window has open. One for the life of the process: the modules are
/// bound anew whenever a domain comes or goes, and an open page outlives that.
#[derive(Default)]
pub struct LiveRegistry {
    sessions: Mutex<HashMap<SessionKey, Arc<Mutex<LiveSession>>>>,
}

impl LiveRegistry {
    fn key(target: &DomainTarget, entry_id: &str) -> SessionKey {
        (
            target.server.clone(),
            target.domain.clone(),
            entry_id.to_owned(),
        )
    }

    fn active_keys_for_domain(&self, server: &str, domain: &str) -> Vec<String> {
        let guard = self.sessions.lock().unwrap_or_else(PoisonError::into_inner);
        guard
            .iter()
            .filter(|((s, d, _), _)| s == server && d == domain)
            .filter_map(|(_, session)| {
                session
                    .lock()
                    .ok()
                    .map(|locked| locked.live_key().to_owned())
            })
            .collect()
    }

    fn get(&self, target: &DomainTarget, entry_id: &str) -> Option<Arc<Mutex<LiveSession>>> {
        self.sessions
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&Self::key(target, entry_id))
            .cloned()
    }

    fn insert(&self, target: &DomainTarget, entry_id: &str, session: Arc<Mutex<LiveSession>>) {
        self.sessions
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(Self::key(target, entry_id), session);
    }

    fn all(&self) -> Vec<(SessionKey, Arc<Mutex<LiveSession>>)> {
        self.sessions
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .map(|(key, session)| (key.clone(), Arc::clone(session)))
            .collect()
    }

    /// How many live files are open.
    #[must_use]
    pub fn open(&self) -> usize {
        self.sessions
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .len()
    }

    /// The device holds `held` on `server` from now on. A page whose domain was opened anew goes
    /// on over the new replica; one whose domain is gone, or is another person's by now, ends.
    /// Blocking.
    pub fn hold(&self, server: &str, held: &[Source]) {
        for (key, session) in self.all() {
            let source = held
                .iter()
                .find(|source| key.0 == server && key.1 == source.database);
            let mut open = session.lock().unwrap_or_else(PoisonError::into_inner);
            match source {
                Some(source) if Arc::ptr_eq(&source.replica, &open.source().replica) => {}
                Some(source) if source.actor == open.source().actor => {
                    open.move_to(source.clone());
                }
                _ => {
                    open.end();
                    drop(open);
                    self.sessions
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .remove(&key);
                }
            }
        }
    }

    /// The app goes behind others and may be killed there ([`LiveSession::suspend`]). Blocking.
    pub fn suspend(&self) {
        for (_, session) in self.all() {
            session
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .suspend();
        }
    }

    /// The app is in front again ([`LiveSession::came_back`]). Blocking.
    pub fn came_back(&self) {
        for (_, session) in self.all() {
            session
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .came_back();
        }
    }

    fn remove(&self, target: &DomainTarget, entry_id: &str) -> Option<Arc<Mutex<LiveSession>>> {
        self.sessions
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(&Self::key(target, entry_id))
    }
}

fn agent_refused() -> OpError {
    OpError::new(
        ErrorCode::Refused,
        "files_live.agent_refused",
        refusal_sentence("files_live.agent_refused"),
    )
}

fn not_open() -> OpError {
    OpError::new(
        ErrorCode::NotFound,
        "files_live.not_open",
        refusal_sentence("files_live.not_open"),
    )
}

fn internal(error: &impl std::fmt::Display) -> OpError {
    OpError::new(ErrorCode::Internal, "client.error", error.to_string())
}

struct Channel(mpsc::Receiver<Reply>);

impl Stream for Channel {
    type Item = Reply;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        self.0.poll_recv(cx)
    }
}

fn follow_stream(
    registry: Arc<LiveRegistry>,
    input: LiveFollowInput,
    is_local: bool,
) -> BoxStream<'static, Reply> {
    let (tx, rx) = mpsc::channel::<Reply>(32);
    tokio::spawn(async move {
        if !is_local {
            let _ = tx.send(Err(agent_refused())).await;
            return;
        }
        let Some(session_arc) = registry.get(&input.target, &input.entry_id) else {
            let _ = tx.send(Err(not_open())).await;
            return;
        };
        let mut watch = {
            let guard = session_arc.lock().unwrap_or_else(PoisonError::into_inner);
            guard.source().replica.watch()
        };
        let _ = watch.borrow_and_update();
        // The replica `watch` is of ended: the session goes on over another one, or ends.
        let mut replica_ended = false;
        let mut text_seen: Option<u64> = None;

        type FollowFingerprint = (
            u64,
            String,
            u32,
            bool,
            bool,
            Option<String>,
            Option<String>,
            Vec<keeper_files_api::live_file::LivePeerVm>,
        );
        let entry_id = input.entry_id.clone();
        let mut last_emitted: Option<FollowFingerprint> = None;

        let mut tick = tokio::time::interval(Duration::from_millis(250));
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

        loop {
            let session_clone = Arc::clone(&session_arc);
            let snap = match tokio::task::spawn_blocking(move || {
                let mut locked = session_clone.lock().unwrap_or_else(PoisonError::into_inner);
                let snap = locked.sync_from_replica(now_ms());
                (snap, replica_ended.then(|| locked.source().replica.watch()))
            })
            .await
            {
                Ok((snap, again)) => {
                    if let Some(again) = again {
                        replica_ended = again.has_changed().is_err();
                        watch = again;
                    }
                    snap
                }
                Err(_) => return,
            };

            let key = (
                snap.doc_version,
                snap.link_state.clone(),
                snap.outbox_pending,
                snap.dirty,
                snap.no_eligible_writer,
                snap.refused_code.clone(),
                snap.message.clone(),
                snap.peers.clone(),
            );
            // Not `text_changed`: whoever reads a change first (a save, an undo) would keep it
            // from the page.
            let new_text = text_seen != Some(snap.text_seq);
            let should_send =
                new_text || snap.closed || snap.role_lost || last_emitted.as_ref() != Some(&key);

            if should_send {
                let kind = if snap.closed {
                    "closed"
                } else if snap.role_lost {
                    "role_lost"
                } else {
                    "sync"
                };
                let event = LiveFollowEvent {
                    kind: kind.to_owned(),
                    entry_id: entry_id.clone(),
                    doc_version: snap.doc_version,
                    last_applied_edit_id: snap.last_applied_edit_id,
                    text: new_text.then(|| snap.text.clone()),
                    base_revision: snap.base_revision.clone(),
                    dirty: snap.dirty,
                    role: snap.role,
                    can_undo: snap.can_undo,
                    can_redo: snap.can_redo,
                    no_eligible_writer: snap.no_eligible_writer,
                    link_state: snap.link_state.clone(),
                    outbox_pending: snap.outbox_pending,
                    peers: snap.peers.clone(),
                    refused_code: snap.refused_code.clone(),
                    message: snap.message.clone(),
                };
                last_emitted = Some(key);
                text_seen = Some(snap.text_seq);
                let val = serde_json::to_value(event).unwrap_or(Value::Null);
                if tx.send(Ok(val)).await.is_err() || snap.closed {
                    return;
                }
            }

            tokio::select! {
                () = tx.closed() => return,
                changed = watch.changed(), if !replica_ended => {
                    replica_ended = changed.is_err();
                    if !replica_ended {
                        let _ = watch.borrow_and_update();
                    }
                }
                _ = tick.tick() => {}
            }
        }
    });
    Box::pin(Channel(rx))
}

/// Registers all `files.live_*` operations on `bindings`.
pub(super) fn bind(
    bindings: &mut Bindings,
    held: &Arc<Vec<FilesBinding>>,
    registry: &Arc<LiveRegistry>,
) {
    // files.live_join
    {
        let held = Arc::clone(held);
        let registry = Arc::clone(registry);
        bindings.decide(
            "files.live_join",
            move |ctx: CallContext<Decide>, raw: Value| {
                let held = Arc::clone(&held);
                let registry = Arc::clone(&registry);
                let local = ctx.caller().is_local();
                async move {
                    if !local {
                        return Err(agent_refused());
                    }
                    let input: LiveJoinInput =
                        serde_json::from_value(raw).map_err(|e| usage(&e.to_string()))?;
                    tokio::task::spawn_blocking(move || {
                        let binding = chosen(&held, &input.target)?;
                        let files = (binding.open)().map_err(|e| internal(&e))?;
                        let (answer, session) = files.join_live(
                            &input.entry_id,
                            input.unsaved,
                            DEFAULT_COALESCE_WINDOW,
                        );
                        if let Some(session) = session {
                            registry.insert(&input.target, &input.entry_id, session);
                        }
                        serde_json::to_value(answer).map_err(|e| internal(&e))
                    })
                    .await
                    .map_err(|e| internal(&e))?
                }
            },
        );
    }

    // files.live_edit
    {
        let registry = Arc::clone(registry);
        bindings.decide(
            "files.live_edit",
            move |ctx: CallContext<Decide>, raw: Value| {
                let registry = Arc::clone(&registry);
                let local = ctx.caller().is_local();
                async move {
                    if !local {
                        return Err(agent_refused());
                    }
                    let input: LiveEditInput =
                        serde_json::from_value(raw).map_err(|e| usage(&e.to_string()))?;
                    tokio::task::spawn_blocking(move || {
                        let session = registry
                            .get(&input.target, &input.entry_id)
                            .ok_or_else(not_open)?;
                        let answer = session
                            .lock()
                            .unwrap_or_else(PoisonError::into_inner)
                            .edit_at(
                                input.base_version,
                                input.client_edit_id,
                                &input.splices,
                                input.flush,
                            );
                        serde_json::to_value(answer).map_err(|e| internal(&e))
                    })
                    .await
                    .map_err(|e| internal(&e))?
                }
            },
        );
    }

    // files.live_undo
    {
        let registry = Arc::clone(registry);
        bindings.decide(
            "files.live_undo",
            move |ctx: CallContext<Decide>, raw: Value| {
                let registry = Arc::clone(&registry);
                let local = ctx.caller().is_local();
                async move {
                    if !local {
                        return Err(agent_refused());
                    }
                    let input: LiveUndoInput =
                        serde_json::from_value(raw).map_err(|e| usage(&e.to_string()))?;
                    tokio::task::spawn_blocking(move || {
                        let session = registry
                            .get(&input.target, &input.entry_id)
                            .ok_or_else(not_open)?;
                        let mut locked = session.lock().unwrap_or_else(PoisonError::into_inner);
                        let (changed, text) = locked.undo();
                        let snap = locked.sync_from_replica(now_ms());
                        let answer = LiveUndoAnswer {
                            changed,
                            text,
                            doc_version: locked.doc_version(),
                            last_applied_edit_id: locked.last_applied_edit_id(),
                            dirty: snap.dirty,
                            can_undo: snap.can_undo,
                            can_redo: snap.can_redo,
                            message: snap.message,
                        };
                        serde_json::to_value(answer).map_err(|e| internal(&e))
                    })
                    .await
                    .map_err(|e| internal(&e))?
                }
            },
        );
    }

    // files.live_redo
    {
        let registry = Arc::clone(registry);
        bindings.decide(
            "files.live_redo",
            move |ctx: CallContext<Decide>, raw: Value| {
                let registry = Arc::clone(&registry);
                let local = ctx.caller().is_local();
                async move {
                    if !local {
                        return Err(agent_refused());
                    }
                    let input: LiveUndoInput =
                        serde_json::from_value(raw).map_err(|e| usage(&e.to_string()))?;
                    tokio::task::spawn_blocking(move || {
                        let session = registry
                            .get(&input.target, &input.entry_id)
                            .ok_or_else(not_open)?;
                        let mut locked = session.lock().unwrap_or_else(PoisonError::into_inner);
                        let (changed, text) = locked.redo();
                        let snap = locked.sync_from_replica(now_ms());
                        let answer = LiveUndoAnswer {
                            changed,
                            text,
                            doc_version: locked.doc_version(),
                            last_applied_edit_id: locked.last_applied_edit_id(),
                            dirty: snap.dirty,
                            can_undo: snap.can_undo,
                            can_redo: snap.can_redo,
                            message: snap.message,
                        };
                        serde_json::to_value(answer).map_err(|e| internal(&e))
                    })
                    .await
                    .map_err(|e| internal(&e))?
                }
            },
        );
    }

    // files.live_checkpoint
    {
        let registry = Arc::clone(registry);
        bindings.decide(
            "files.live_checkpoint",
            move |ctx: CallContext<Decide>, raw: Value| {
                let registry = Arc::clone(&registry);
                let local = ctx.caller().is_local();
                async move {
                    if !local {
                        return Err(agent_refused());
                    }
                    let input: LiveCheckpointInput =
                        serde_json::from_value(raw).map_err(|e| usage(&e.to_string()))?;
                    tokio::task::spawn_blocking(move || {
                        let session = registry
                            .get(&input.target, &input.entry_id)
                            .ok_or_else(not_open)?;
                        let answer = session
                            .lock()
                            .unwrap_or_else(PoisonError::into_inner)
                            .checkpoint()
                            .map_err(|msg| {
                                OpError::new(ErrorCode::Refused, "files_live.checkpoint", msg)
                            })?;
                        serde_json::to_value(answer).map_err(|e| internal(&e))
                    })
                    .await
                    .map_err(|e| internal(&e))?
                }
            },
        );
    }

    // files.live_leave
    {
        let registry = Arc::clone(registry);
        bindings.decide(
            "files.live_leave",
            move |ctx: CallContext<Decide>, raw: Value| {
                let registry = Arc::clone(&registry);
                let local = ctx.caller().is_local();
                async move {
                    if !local {
                        return Err(agent_refused());
                    }
                    let input: LiveLeaveInput =
                        serde_json::from_value(raw).map_err(|e| usage(&e.to_string()))?;
                    tokio::task::spawn_blocking(move || {
                        let session = registry
                            .remove(&input.target, &input.entry_id)
                            .ok_or_else(not_open)?;
                        let remaining = registry
                            .active_keys_for_domain(&input.target.server, &input.target.domain);
                        let answer = session
                            .lock()
                            .unwrap_or_else(PoisonError::into_inner)
                            .leave(input.close_if_alone, &remaining);
                        serde_json::to_value(answer).map_err(|e| internal(&e))
                    })
                    .await
                    .map_err(|e| internal(&e))?
                }
            },
        );
    }

    // files.live_presence
    {
        let registry = Arc::clone(registry);
        bindings.decide(
            "files.live_presence",
            move |ctx: CallContext<Decide>, raw: Value| {
                let registry = Arc::clone(&registry);
                let local = ctx.caller().is_local();
                async move {
                    if !local {
                        return Err(agent_refused());
                    }
                    let input: LivePresenceInput =
                        serde_json::from_value(raw).map_err(|e| usage(&e.to_string()))?;
                    tokio::task::spawn_blocking(move || {
                        let session = registry
                            .get(&input.target, &input.entry_id)
                            .ok_or_else(not_open)?;
                        let published = session
                            .lock()
                            .unwrap_or_else(PoisonError::into_inner)
                            .set_presence(input.anchor, input.head);
                        serde_json::to_value(LivePresenceAnswer { published })
                            .map_err(|e| internal(&e))
                    })
                    .await
                    .map_err(|e| internal(&e))?
                }
            },
        );
    }

    // files.live_follow
    {
        let registry = Arc::clone(registry);
        bindings.stream(
            "files.live_follow",
            move |ctx: CallContext<Read>, input: LiveFollowInput| {
                follow_stream(Arc::clone(&registry), input, ctx.caller().is_local())
            },
        );
    }
}
