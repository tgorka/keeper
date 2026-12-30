//! Runtime bindings for `files.live_*` operations (CV/AD-12, epic-rooms story 6.6).
//!
//! All live collaborative operations are local-window only (`Effect::Decide` / `wire_refuse`);
//! agents never open, edit, or follow live files.

use std::collections::HashMap;
use std::pin::Pin;
use std::sync::{Arc, Mutex, PoisonError};
use std::task::{Context, Poll};
use std::time::{Duration, Instant};

use futures_core::Stream;
use keeper_files_api::catalogue::DomainTarget;
use keeper_files_api::live_file::{
    refusal_sentence, LiveCheckpointInput, LiveEditInput, LiveFollowEvent, LiveFollowInput,
    LiveJoinAnswer, LiveJoinInput, LiveJoinStatus, LiveLeaveInput, LivePresenceAnswer,
    LivePresenceInput, LiveUndoAnswer, LiveUndoInput, LiveUnsavedDraft,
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
pub struct LiveRegistry {
    sessions: Mutex<HashMap<SessionKey, Open>>,
    /// One window opens a page at a time: two that open one file share its session.
    joining: Mutex<()>,
    grace: Duration,
}

/// One open file and the windows that have it.
struct Open {
    session: Arc<Mutex<LiveSession>>,
    /// How many opened it and did not leave.
    windows: usize,
    /// How many follow it. Every window does; its stream ends with it, also when it crashed.
    following: usize,
    joined_at: Instant,
    /// When a stream of it ended last: its window may follow again.
    ended_at: Option<Instant>,
}

/// How long a window that no longer follows its page may take to follow it again.
const GRACE: Duration = Duration::from_secs(10);

/// How many times [`GRACE`] a window that opened a page may take to follow it at all: it may have
/// been closed before it heard the answer.
const UNFOLLOWED: u32 = 3;

/// The longest token of a window.
const WRITER_MAX_CHARS: usize = 64;
/// How many windows an edit may name in `holds`.
const HOLDS_MAX: usize = 256;

impl Default for LiveRegistry {
    fn default() -> Self {
        Self::with_grace(GRACE)
    }
}

impl LiveRegistry {
    /// A registry that counts a window as gone `grace` after its stream ended.
    #[must_use]
    pub fn with_grace(grace: Duration) -> Self {
        Self {
            sessions: Mutex::default(),
            joining: Mutex::default(),
            grace,
        }
    }

    fn key(target: &DomainTarget, entry_id: &str) -> SessionKey {
        (
            target.server.clone(),
            target.domain.clone(),
            entry_id.to_owned(),
        )
    }

    fn map(&self) -> std::sync::MutexGuard<'_, HashMap<SessionKey, Open>> {
        self.sessions.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn active_keys_for_domain(&self, server: &str, domain: &str) -> Vec<String> {
        self.all()
            .into_iter()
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
        self.map()
            .get(&Self::key(target, entry_id))
            .map(|open| Arc::clone(&open.session))
    }

    /// Open `entry_id` for one more window: over the session that is there, or else over the
    /// one `join` makes.
    fn open_for(
        &self,
        target: &DomainTarget,
        entry_id: &str,
        source: &Source,
        unsaved: Option<LiveUnsavedDraft>,
        join: impl FnOnce(Option<LiveUnsavedDraft>) -> (LiveJoinAnswer, Option<Arc<Mutex<LiveSession>>>),
    ) -> LiveJoinAnswer {
        let _joining = self.joining.lock().unwrap_or_else(PoisonError::into_inner);
        let key = Self::key(target, entry_id);
        if let Some(there) = self.get(target, entry_id) {
            let mut session = there.lock().unwrap_or_else(PoisonError::into_inner);
            let same = Arc::ptr_eq(&session.source().replica, &source.replica);
            // Counted before its unsaved words go in: they are news to the other windows.
            let windows = same.then(|| self.count(&key, &there, |open| open.windows += 1));
            if let Some(windows) = windows.flatten() {
                session.set_windows(windows);
                if let Some(answer) = session.join_again(unsaved.clone()) {
                    if answer.status == LiveJoinStatus::TooLarge {
                        // This window goes on alone; the others keep the page.
                        let gone = |open: &mut Open| open.windows = open.windows.saturating_sub(1);
                        if let Some(windows) = self.count(&key, &there, gone) {
                            session.set_windows(windows);
                        }
                    }
                    return answer;
                }
            }
        }
        let (answer, session) = join(unsaved);
        if let Some(session) = session {
            self.map().insert(
                key,
                Open {
                    session,
                    windows: 1,
                    following: 0,
                    joined_at: Instant::now(),
                    ended_at: None,
                },
            );
        }
        answer
    }

    /// Change the counts of `session`, while it is the one open under `key`: how many windows
    /// have it then.
    fn count(
        &self,
        key: &SessionKey,
        session: &Arc<Mutex<LiveSession>>,
        change: impl FnOnce(&mut Open),
    ) -> Option<usize> {
        let mut map = self.map();
        let open = map
            .get_mut(key)
            .filter(|open| Arc::ptr_eq(&open.session, session))?;
        let before = open.windows;
        change(open);
        if open.windows > before {
            open.joined_at = Instant::now();
        }
        open.windows = open.windows.max(open.following);
        let windows = open.windows;
        if windows == 0 {
            map.remove(key);
        }
        Some(windows)
    }

    /// One window leaves: the session, and whether it was the last to have it.
    fn leave(
        &self,
        target: &DomainTarget,
        entry_id: &str,
    ) -> Option<(Arc<Mutex<LiveSession>>, bool)> {
        let key = Self::key(target, entry_id);
        let mut map = self.map();
        let open = map.get_mut(&key)?;
        open.windows = open.windows.saturating_sub(1);
        let session = Arc::clone(&open.session);
        let last = open.windows == 0;
        if last {
            map.remove(&key);
        }
        Some((session, last))
    }

    /// A stream of `session` ended with its window still counted: after the grace, whoever does
    /// not follow is gone, and the page is left with the last of them.
    async fn forget_the_gone(self: Arc<Self>, key: SessionKey, session: Arc<Mutex<LiveSession>>) {
        self.count(&key, &session, |open| {
            open.following = open.following.saturating_sub(1);
            open.ended_at = Some(Instant::now());
            // Its window counts until the grace is over, also when it was the only one.
            open.windows = open.windows.max(1);
        });
        loop {
            tokio::time::sleep(self.grace).await;
            let fresh = self
                .map()
                .get(&key)
                .is_some_and(|open| open.joined_at.elapsed() < self.grace);
            if !fresh {
                break;
            }
        }
        self.keep_the_following(key, session).await;
    }

    /// A window opened the page: unless it follows, or another opens it meanwhile, it is gone by
    /// the end of this. A follow counts it again, so one that comes late to a page others have
    /// open loses nothing.
    async fn forget_the_unfollowed(self: Arc<Self>, key: SessionKey) {
        let wait = self.grace * UNFOLLOWED;
        let Some(session) = self.map().get(&key).map(|open| Arc::clone(&open.session)) else {
            return;
        };
        tokio::time::sleep(wait).await;
        loop {
            let left = {
                let map = self.map();
                let Some(open) = map
                    .get(&key)
                    .filter(|open| Arc::ptr_eq(&open.session, &session))
                else {
                    return;
                };
                // Whoever opened it last has this waiting for it too.
                if open.windows <= open.following || open.joined_at.elapsed() < wait {
                    return;
                }
                open.ended_at
                    .and_then(|ended| self.grace.checked_sub(ended.elapsed()))
            };
            match left {
                Some(left) => tokio::time::sleep(left).await,
                None => break,
            }
        }
        self.keep_the_following(key, session).await;
    }

    /// Only the windows that follow `session` have it open; without one, the page is left.
    async fn keep_the_following(
        self: Arc<Self>,
        key: SessionKey,
        session: Arc<Mutex<LiveSession>>,
    ) {
        let gone = tokio::task::spawn_blocking(move || {
            let Some(windows) = self.count(&key, &session, |open| open.windows = open.following)
            else {
                return;
            };
            let mut open = session.lock().unwrap_or_else(PoisonError::into_inner);
            open.set_windows(windows);
            if windows == 0 {
                let remaining = self.active_keys_for_domain(&key.0, &key.1);
                open.leave(true, &remaining);
            }
        });
        if let Err(error) = gone.await {
            tracing::error!(%error, "a live page nobody has open was not left");
        }
    }

    fn all(&self) -> Vec<(SessionKey, Arc<Mutex<LiveSession>>)> {
        self.map()
            .iter()
            .map(|(key, open)| (key.clone(), Arc::clone(&open.session)))
            .collect()
    }

    /// How many live files are open.
    #[must_use]
    pub fn open(&self) -> usize {
        self.map().len()
    }

    fn remove_if_same(&self, key: &SessionKey, session: &Arc<Mutex<LiveSession>>) {
        let mut map = self.map();
        if map
            .get(key)
            .is_some_and(|open| Arc::ptr_eq(&open.session, session))
        {
            map.remove(key);
        }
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
                    if open.is_closed() {
                        drop(open);
                        self.remove_if_same(&key, &session);
                    }
                }
                _ => {
                    open.end();
                    drop(open);
                    self.remove_if_same(&key, &session);
                }
            }
        }
    }

    /// The app goes behind others and may be killed there ([`LiveSession::suspend`]). Blocking.
    /// Keeps every open page's draft on disk before handing any edit over to a replica, so one
    /// domain stuck in a network round cannot keep another page's draft off the disk.
    pub fn suspend(&self) {
        let sessions = self.all();
        for (_, session) in &sessions {
            session
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .suspend_draft();
        }
        for (_, session) in &sessions {
            session
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .suspend_push();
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
        let key = LiveRegistry::key(&input.target, &input.entry_id);
        registry.count(&key, &session_arc, |open| open.following += 1);
        follow(&tx, &session_arc, input.entry_id).await;
        registry.forget_the_gone(key, session_arc).await;
    });
    Box::pin(Channel(rx))
}

/// Tell `tx` of every change of `session`, until it ends or nobody listens.
async fn follow(tx: &mpsc::Sender<Reply>, session_arc: &Arc<Mutex<LiveSession>>, entry_id: String) {
    let (mut watched_replica, mut watch) = {
        let guard = session_arc.lock().unwrap_or_else(PoisonError::into_inner);
        let replica = Arc::clone(&guard.source().replica);
        let watch = replica.watch();
        (replica, watch)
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
        std::collections::BTreeMap<String, u64>,
        Option<String>,
        Option<String>,
        Vec<keeper_files_api::live_file::LivePeerVm>,
    );
    let mut last_emitted: Option<FollowFingerprint> = None;

    let mut tick = tokio::time::interval(Duration::from_millis(250));
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

    loop {
        let session_clone = Arc::clone(session_arc);
        let current_replica = Arc::clone(&watched_replica);
        let snap = match tokio::task::spawn_blocking(move || {
            let mut locked = session_clone.lock().unwrap_or_else(PoisonError::into_inner);
            let snap = locked.sync_from_replica(now_ms());
            let next_replica = Arc::clone(&locked.source().replica);
            let switched = !Arc::ptr_eq(&current_replica, &next_replica);
            let watch = (!snap.closed && (replica_ended || switched))
                .then(|| (Arc::clone(&next_replica), next_replica.watch()));
            (snap, watch)
        })
        .await
        {
            Ok((snap, again)) => {
                if let Some((next_replica, again)) = again {
                    watched_replica = next_replica;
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
            snap.applied.clone(),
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
                applied: snap.applied,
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
                    let key = LiveRegistry::key(&input.target, &input.entry_id);
                    tokio::task::spawn_blocking(move || {
                        let binding = chosen(&held, &input.target)?;
                        let files = (binding.open)().map_err(|e| internal(&e))?;
                        let answer = registry.open_for(
                            &input.target,
                            &input.entry_id,
                            &files.source,
                            input.unsaved,
                            |unsaved| {
                                files.join_live(&input.entry_id, unsaved, DEFAULT_COALESCE_WINDOW)
                            },
                        );
                        // From here, and not after the answer: nobody may be there to take it.
                        tokio::spawn(registry.forget_the_unfollowed(key));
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
                    if input.writer.as_ref().is_some_and(|writer| {
                        writer.is_empty() || writer.chars().count() > WRITER_MAX_CHARS
                    }) {
                        return Err(usage("a writer is a token of 1 to 64 characters"));
                    }
                    if input.holds.len() > HOLDS_MAX
                        || input.holds.keys().any(|window| {
                            window.is_empty() || window.chars().count() > WRITER_MAX_CHARS
                        })
                    {
                        return Err(usage(
                            "`holds` names at most 256 windows, each by a token of 1 to 64 characters",
                        ));
                    }
                    tokio::task::spawn_blocking(move || {
                        let session = registry
                            .get(&input.target, &input.entry_id)
                            .ok_or_else(not_open)?;
                        let answer = session
                            .lock()
                            .unwrap_or_else(PoisonError::into_inner)
                            .edit_holding(
                                input.writer.as_deref(),
                                input.base_version,
                                input.client_edit_id,
                                &input.splices,
                                &input.holds,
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
                        let (session, last) = registry
                            .leave(&input.target, &input.entry_id)
                            .ok_or_else(not_open)?;
                        let remaining = registry
                            .active_keys_for_domain(&input.target.server, &input.target.domain);
                        let mut open = session.lock().unwrap_or_else(PoisonError::into_inner);
                        let answer = if last {
                            open.leave(input.close_if_alone, &remaining)
                        } else {
                            open.hand_over()
                        };
                        drop(open);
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
