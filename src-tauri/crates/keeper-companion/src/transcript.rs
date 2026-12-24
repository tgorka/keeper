//! `companion.transcript` (`secret`, CV/AD-3, CV/AD-4, C2-REQ-09, C2-REQ-11,
//! C2-REQ-12): live per-conversation transcript snapshots and incremental
//! protocol updates for keeper's own windows alone.
//!
//! Because keeper's runtime reserves `Kind::Stream` for `Effect::Read` (which
//! every wire door reaches), `companion.transcript` is an `Effect::Secret`
//! query with long-poll continuation (`afterSequence`), matching
//! `companion.threads` + `companion.next`. That keeps it `NOT_FOUND` on CLI,
//! MCP and Web doors while streaming live text deltas, tool calls, run state
//! and pending approvals as they arrive over protocol 2.

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures_util::StreamExt as _;
use keeper_companion_api::{
    CompanionReason, CompanionTranscriptVm, PendingApprovalVm, RunPhaseVm, ThreadNeeds,
    ToolCallStatusVm, ToolCallVm, TranscriptDeltaVm, TranscriptEventVm, TranscriptInput,
    TranscriptItemVm, TranscriptRoleVm,
};
use keeper_ports::companion::{
    CompanionError, CompanionServer, Pending, PendingApproval, Role, RunPhase, ThreadDelta,
    ThreadItem, ThreadSnapshot, ThreadWatchEvent, ToolCallRecord, ToolCallStatus, THREAD_ID_MAX,
};
use tokio::sync::watch;
use tokio::task::JoinHandle;

use crate::{lock, Companion, Fault};

/// Maximum time an opening `companion.transcript` call waits for the first
/// snapshot from the companion server.
pub const OPEN_WAIT: Duration = Duration::from_secs(10);

/// Maximum time an incremental `companion.transcript` call waits for a new
/// event before answering empty so the caller can poll again.
pub const POLL_WAIT: Duration = Duration::from_secs(20);

/// Idle timeout after which an unpolled per-thread watch closes its socket.
const IDLE_TIMEOUT: Duration = Duration::from_secs(60);

/// Maximum incremental deltas retained per open thread before falling back to
/// a full snapshot reset.
const MAX_BUFFERED_EVENTS: usize = 512;

/// Active per-thread live streams, owned by [`Companion`].
#[derive(Default)]
pub struct Slot {
    streams: Mutex<HashMap<String, Arc<ThreadStream>>>,
}

impl Slot {
    fn get_or_start(
        &self,
        thread_id: &str,
        server: &Arc<dyn CompanionServer>,
    ) -> Arc<ThreadStream> {
        let mut map = lock(&self.streams);
        if let Some(existing) = map.get(thread_id) {
            if !existing.is_ended() {
                existing.touch();
                return Arc::clone(existing);
            }
        }
        let stream = ThreadStream::spawn(thread_id.to_owned(), Arc::clone(server));
        map.insert(thread_id.to_owned(), Arc::clone(&stream));
        stream
    }

    fn remove_if_same(&self, thread_id: &str, stream: &Arc<ThreadStream>) {
        let mut map = lock(&self.streams);
        if map
            .get(thread_id)
            .is_some_and(|current| Arc::ptr_eq(current, stream))
        {
            map.remove(thread_id);
        }
    }

    fn stop_all(&self) {
        let streams: Vec<Arc<ThreadStream>> = lock(&self.streams).drain().map(|(_, s)| s).collect();
        for stream in streams {
            stream.abort();
        }
    }
}

/// Stop every active thread watch (called when `companion.enabled` turns off).
pub fn stopped(companion: &Companion) {
    companion.transcripts().stop_all();
}

struct StreamState {
    snapshot: Option<ThreadSnapshot>,
    /// Sequence of the most recent full snapshot applied.
    snapshot_at_seq: u64,
    /// Highest sequence seen across snapshot and deltas.
    sequence: u64,
    /// Highest sequence dropped from `events` due to buffer bound.
    dropped_before: u64,
    events: VecDeque<(u64, ThreadDelta)>,
    live: bool,
    fatal: Option<CompanionError>,
    ended: bool,
    last_polled: Instant,
}

struct ThreadStream {
    state: Mutex<StreamState>,
    moved: watch::Sender<u64>,
    task: Mutex<Option<JoinHandle<()>>>,
}

impl ThreadStream {
    fn spawn(thread_id: String, server: Arc<dyn CompanionServer>) -> Arc<Self> {
        let stream = Arc::new(Self {
            state: Mutex::new(StreamState {
                snapshot: None,
                snapshot_at_seq: 0,
                sequence: 0,
                dropped_before: 0,
                events: VecDeque::new(),
                live: false,
                fatal: None,
                ended: false,
                last_polled: Instant::now(),
            }),
            moved: watch::Sender::new(0),
            task: Mutex::new(None),
        });
        let runner = Arc::clone(&stream);
        let handle = tokio::spawn(async move {
            runner.follow(server, &thread_id).await;
        });
        *lock(&stream.task) = Some(handle);
        stream
    }

    fn touch(&self) {
        lock(&self.state).last_polled = Instant::now();
    }

    fn is_ended(&self) -> bool {
        lock(&self.state).ended
    }

    fn abort(&self) {
        if let Some(handle) = lock(&self.task).take() {
            handle.abort();
        }
        let mut state = lock(&self.state);
        state.ended = true;
        drop(state);
        self.moved.send_modify(|n| *n = n.saturating_add(1));
    }

    fn bump(&self) {
        self.moved.send_modify(|n| *n = n.saturating_add(1));
    }

    async fn follow(&self, server: Arc<dyn CompanionServer>, thread_id: &str) {
        let mut upstream = server.watch_thread(thread_id);
        loop {
            let remaining = {
                let last = lock(&self.state).last_polled;
                IDLE_TIMEOUT.saturating_sub(last.elapsed())
            };
            if remaining.is_zero() {
                break;
            }
            match tokio::time::timeout(remaining, upstream.next()).await {
                Err(_) => {
                    // Check again in case another caller polled just before timeout.
                    if lock(&self.state).last_polled.elapsed() >= IDLE_TIMEOUT {
                        break;
                    }
                }
                Ok(None) => {
                    let mut state = lock(&self.state);
                    state.live = false;
                    state.ended = true;
                    if state.fatal.is_none() {
                        state.fatal = Some(CompanionError::Unreachable);
                    }
                    drop(state);
                    self.bump();
                    return;
                }
                Ok(Some(event)) => self.apply(event),
            }
        }
        let mut state = lock(&self.state);
        state.live = false;
        state.ended = true;
        drop(state);
        self.bump();
    }

    fn apply(&self, event: ThreadWatchEvent) {
        let mut state = lock(&self.state);
        match event {
            ThreadWatchEvent::Snapshot(snapshot) => {
                let seq = snapshot.sequence;
                state.sequence = state.sequence.max(seq);
                state.snapshot_at_seq = state.sequence;
                state.events.clear();
                state.dropped_before = 0;
                state.fatal = None;
                state.snapshot = Some(*snapshot);
            }
            ThreadWatchEvent::Delta { sequence, delta } => {
                // Keep sequence strictly monotonic so incremental polls never miss
                // deltas that share or omit a server sequence.
                let seq = if sequence > state.sequence {
                    sequence
                } else {
                    state.sequence.saturating_add(1)
                };
                state.sequence = seq;
                if let Some(snapshot) = state.snapshot.as_mut() {
                    snapshot.sequence = seq;
                    apply_delta(snapshot, &delta);
                }
                if state.events.len() >= MAX_BUFFERED_EVENTS {
                    if let Some((evicted_seq, _)) = state.events.pop_front() {
                        state.dropped_before = state.dropped_before.max(evicted_seq);
                    }
                }
                state.events.push_back((seq, delta));
            }
            ThreadWatchEvent::Live { sequence } => {
                state.sequence = state.sequence.max(sequence);
                state.live = true;
                state.fatal = None;
            }
            ThreadWatchEvent::Lost(error) => {
                state.live = false;
                let fatal = error.ends_watch()
                    || matches!(
                        error,
                        CompanionError::ThreadNotFound | CompanionError::Refused(_)
                    );
                if fatal {
                    state.fatal = Some(error);
                    state.ended = true;
                }
            }
        }
        drop(state);
        self.bump();
    }
}

/// Fold a [`ThreadDelta`] into the in-memory [`ThreadSnapshot`].
fn apply_delta(snapshot: &mut ThreadSnapshot, delta: &ThreadDelta) {
    match delta {
        ThreadDelta::RunState {
            run_id,
            phase,
            error,
        } => {
            if !run_id.is_empty() {
                snapshot.run_id = Some(run_id.clone());
            }
            snapshot.run_phase = if snapshot.pending.is_some() && *phase == RunPhase::Running {
                RunPhase::Waiting
            } else {
                *phase
            };
            if let Some(err) = error {
                snapshot.last_error = Some(err.clone());
            } else if *phase != RunPhase::Failed {
                snapshot.last_error = None;
            }
        }
        ThreadDelta::MessageUpdated {
            id,
            role,
            text,
            streaming,
            at_ms,
        } => {
            if let Some(ThreadItem::Message {
                text: existing,
                streaming: existing_streaming,
                ..
            }) = snapshot.items.iter_mut().find(|item| {
                matches!(item, ThreadItem::Message { id: existing_id, .. } if existing_id == id)
            }) {
                *existing = text.clone();
                *existing_streaming = *streaming;
            } else {
                snapshot.items.push(ThreadItem::Message {
                    id: id.clone(),
                    role: *role,
                    text: text.clone(),
                    streaming: *streaming,
                    at_ms: *at_ms,
                    inherited: false,
                    attachments: Vec::new(),
                });
            }
        }
        ThreadDelta::TextDelta {
            message_id,
            offset,
            chunk,
            done,
        } => {
            if let Some(ThreadItem::Message {
                text, streaming, ..
            }) = snapshot
                .items
                .iter_mut()
                .find(|item| matches!(item, ThreadItem::Message { id, .. } if id == message_id))
            {
                append_delta(text, *offset, chunk);
                *streaming = !done;
            } else {
                snapshot.items.push(ThreadItem::Message {
                    id: message_id.clone(),
                    role: Role::Model,
                    text: chunk.clone(),
                    streaming: !done,
                    at_ms: 0,
                    inherited: false,
                    attachments: Vec::new(),
                });
            }
        }
        ThreadDelta::ToolCallUpdated(tool) => {
            if let Some(ThreadItem::ToolCall(existing)) = snapshot
                .items
                .iter_mut()
                .find(|item| matches!(item, ThreadItem::ToolCall(tc) if tc.id == tool.id))
            {
                *existing = tool.clone();
            } else {
                snapshot.items.push(ThreadItem::ToolCall(tool.clone()));
            }
        }
        ThreadDelta::PendingApproval(approval) => {
            snapshot.pending = approval.clone();
            snapshot
                .items
                .retain(|item| !matches!(item, ThreadItem::PendingApproval(_)));
            if let Some(pending) = approval {
                snapshot.run_phase = RunPhase::Waiting;
                snapshot
                    .items
                    .push(ThreadItem::PendingApproval(pending.clone()));
            }
        }
        ThreadDelta::Error { id, message, at_ms } => {
            snapshot.last_error = Some(message.clone());
            if !snapshot.items.iter().any(
                |item| matches!(item, ThreadItem::Error { id: existing, .. } if existing == id),
            ) {
                snapshot.items.push(ThreadItem::Error {
                    id: id.clone(),
                    message: message.clone(),
                    at_ms: *at_ms,
                });
            }
        }
    }
}

/// Apply a UTF-8 safe text delta at `offset` (character offset or byte length).
fn append_delta(text: &mut String, offset: usize, chunk: &str) {
    if chunk.is_empty() {
        return;
    }
    if offset == text.len() {
        text.push_str(chunk);
        return;
    }
    if offset < text.len() && text.is_char_boundary(offset) {
        text.truncate(offset);
        text.push_str(chunk);
        return;
    }
    // Fallback: interpret offset as UTF-16/char index if smaller than char count.
    if let Some((byte_idx, _)) = text.char_indices().nth(offset) {
        text.truncate(byte_idx);
    }
    text.push_str(chunk);
}

/// `companion.transcript` (`secret`): read the current snapshot or long-poll
/// for incremental live updates past `afterSequence`.
pub async fn transcript(
    companion: &Companion,
    input: TranscriptInput,
) -> Result<CompanionTranscriptVm, Fault> {
    if input.thread_id.trim().is_empty() || input.thread_id.chars().count() > THREAD_ID_MAX {
        return Err(Fault::Invalid {
            field: "threadId",
            detail: "not a conversation's id".to_owned(),
        });
    }
    let server = Arc::clone(companion.server().map_err(Fault::Unavailable)?);
    let stream = companion
        .transcripts()
        .get_or_start(&input.thread_id, &server);
    let mut rx = stream.moved.subscribe();

    match input.after_sequence {
        None => {
            let until = tokio::time::Instant::now() + OPEN_WAIT;
            loop {
                stream.touch();
                if let Some(result) = read_opening(companion, &stream) {
                    if result.is_err() {
                        companion
                            .transcripts()
                            .remove_if_same(&input.thread_id, &stream);
                    }
                    return result;
                }
                let wait = tokio::time::timeout_at(until, rx.changed());
                match companion.until_off(wait).await {
                    Err(reason) => return Err(Fault::Unavailable(reason)),
                    Ok(Err(_)) | Ok(Ok(Err(_))) => {
                        return Err(Fault::Unavailable(CompanionReason::NotRunning));
                    }
                    Ok(Ok(Ok(()))) => {}
                }
            }
        }
        Some(after) => {
            let until = tokio::time::Instant::now() + POLL_WAIT;
            loop {
                stream.touch();
                if let Some(result) = read_incremental(companion, &stream, after) {
                    if result.is_err() {
                        companion
                            .transcripts()
                            .remove_if_same(&input.thread_id, &stream);
                    }
                    return result;
                }
                let wait = tokio::time::timeout_at(until, rx.changed());
                match companion.until_off(wait).await {
                    Err(reason) => return Err(Fault::Unavailable(reason)),
                    Ok(Err(_)) => {
                        // Poll timeout: return current metadata with empty events.
                        return read_timeout_reply(companion, &stream, after);
                    }
                    Ok(Ok(Err(_))) => {
                        return Err(Fault::Unavailable(CompanionReason::NotRunning));
                    }
                    Ok(Ok(Ok(()))) => {}
                }
            }
        }
    }
}

fn read_opening(
    companion: &Companion,
    stream: &ThreadStream,
) -> Option<Result<CompanionTranscriptVm, Fault>> {
    let state = lock(&stream.state);
    if let Some(snapshot) = state.snapshot.as_ref() {
        return Some(Ok(snapshot_vm(
            companion,
            snapshot,
            state.sequence,
            state.live,
        )));
    }
    if let Some(error) = state.fatal.clone() {
        return Some(Err(companion.fault(error)));
    }
    None
}

fn read_incremental(
    companion: &Companion,
    stream: &ThreadStream,
    after: u64,
) -> Option<Result<CompanionTranscriptVm, Fault>> {
    let state = lock(&stream.state);
    if let Some(error) = state.fatal.clone() {
        if state.events.iter().all(|(seq, _)| *seq <= after) {
            return Some(Err(companion.fault(error)));
        }
    }
    let snapshot = state.snapshot.as_ref()?;
    if state.snapshot_at_seq > after || state.dropped_before > after {
        return Some(Ok(snapshot_vm(
            companion,
            snapshot,
            state.sequence,
            state.live,
        )));
    }
    let events: Vec<TranscriptEventVm> = state
        .events
        .iter()
        .filter(|(seq, _)| *seq > after)
        .map(|(seq, delta)| TranscriptEventVm {
            sequence: *seq,
            delta: delta_vm(companion, delta),
        })
        .collect();
    if events.is_empty() {
        return None;
    }
    Some(Ok(CompanionTranscriptVm {
        thread_id: snapshot.thread_id.clone(),
        title: companion.clean(&snapshot.title),
        sequence: state.sequence,
        run_id: snapshot.run_id.clone(),
        run_phase: run_phase_vm(snapshot.run_phase),
        last_error: snapshot.last_error.as_deref().map(|e| companion.clean(e)),
        pending: snapshot.pending.as_ref().map(|p| pending_vm(companion, p)),
        reset: false,
        live: state.live,
        items: Vec::new(),
        events,
    }))
}

fn read_timeout_reply(
    companion: &Companion,
    stream: &ThreadStream,
    after: u64,
) -> Result<CompanionTranscriptVm, Fault> {
    let state = lock(&stream.state);
    if let Some(error) = state.fatal.clone() {
        return Err(companion.fault(error));
    }
    let Some(snapshot) = state.snapshot.as_ref() else {
        return Err(Fault::Unavailable(CompanionReason::NotRunning));
    };
    Ok(CompanionTranscriptVm {
        thread_id: snapshot.thread_id.clone(),
        title: companion.clean(&snapshot.title),
        sequence: state.sequence.max(after),
        run_id: snapshot.run_id.clone(),
        run_phase: run_phase_vm(snapshot.run_phase),
        last_error: snapshot.last_error.as_deref().map(|e| companion.clean(e)),
        pending: snapshot.pending.as_ref().map(|p| pending_vm(companion, p)),
        reset: false,
        live: state.live,
        items: Vec::new(),
        events: Vec::new(),
    })
}

fn snapshot_vm(
    companion: &Companion,
    snapshot: &ThreadSnapshot,
    sequence: u64,
    live: bool,
) -> CompanionTranscriptVm {
    CompanionTranscriptVm {
        thread_id: snapshot.thread_id.clone(),
        title: companion.clean(&snapshot.title),
        sequence,
        run_id: snapshot.run_id.clone(),
        run_phase: run_phase_vm(snapshot.run_phase),
        last_error: snapshot.last_error.as_deref().map(|e| companion.clean(e)),
        pending: snapshot.pending.as_ref().map(|p| pending_vm(companion, p)),
        reset: true,
        live,
        items: snapshot
            .items
            .iter()
            .map(|item| item_vm(companion, item))
            .collect(),
        events: Vec::new(),
    }
}

fn run_phase_vm(phase: RunPhase) -> RunPhaseVm {
    match phase {
        RunPhase::Idle => RunPhaseVm::Idle,
        RunPhase::Running => RunPhaseVm::Running,
        RunPhase::Waiting => RunPhaseVm::Waiting,
        RunPhase::Completed => RunPhaseVm::Completed,
        RunPhase::Interrupted => RunPhaseVm::Interrupted,
        RunPhase::Failed => RunPhaseVm::Failed,
    }
}

fn role_vm(role: Role) -> TranscriptRoleVm {
    match role {
        Role::Person => TranscriptRoleVm::User,
        Role::Model => TranscriptRoleVm::Assistant,
    }
}

fn tool_status_vm(status: ToolCallStatus) -> ToolCallStatusVm {
    match status {
        ToolCallStatus::Pending => ToolCallStatusVm::Pending,
        ToolCallStatus::Running => ToolCallStatusVm::Running,
        ToolCallStatus::Completed => ToolCallStatusVm::Completed,
        ToolCallStatus::Failed => ToolCallStatusVm::Failed,
        ToolCallStatus::Cancelled => ToolCallStatusVm::Cancelled,
    }
}

fn tool_vm(companion: &Companion, tool: &ToolCallRecord) -> ToolCallVm {
    ToolCallVm {
        id: tool.id.clone(),
        name: companion.clean(&tool.name),
        title: tool.title.as_deref().map(|t| companion.clean(t)),
        status: tool_status_vm(tool.status),
        at_ms: tool.at_ms,
    }
}

fn pending_vm(companion: &Companion, pending: &PendingApproval) -> PendingApprovalVm {
    PendingApprovalVm {
        request_id: pending.request_id.clone(),
        kind: match pending.kind {
            Pending::Question => ThreadNeeds::Question,
            Pending::Approval => ThreadNeeds::Approval,
        },
        label: pending.label.as_deref().map(|l| companion.clean(l)),
        prompt: pending.prompt.as_deref().map(|p| companion.clean(p)),
        at_ms: pending.at_ms,
    }
}

fn item_vm(companion: &Companion, item: &ThreadItem) -> TranscriptItemVm {
    match item {
        ThreadItem::Message {
            id,
            role,
            text,
            streaming,
            at_ms,
            inherited,
            attachments,
        } => TranscriptItemVm::Message {
            id: id.clone(),
            role: role_vm(*role),
            text: companion.clean(text),
            streaming: *streaming,
            at_ms: *at_ms,
            inherited: *inherited,
            attachments: attachments.iter().map(|a| companion.clean(a)).collect(),
        },
        ThreadItem::ToolCall(tool) => TranscriptItemVm::ToolCall {
            tool: tool_vm(companion, tool),
        },
        ThreadItem::PendingApproval(pending) => TranscriptItemVm::PendingApproval {
            pending: pending_vm(companion, pending),
        },
        ThreadItem::Error { id, message, at_ms } => TranscriptItemVm::Error {
            id: id.clone(),
            message: companion.clean(message),
            at_ms: *at_ms,
        },
    }
}

fn delta_vm(companion: &Companion, delta: &ThreadDelta) -> TranscriptDeltaVm {
    match delta {
        ThreadDelta::RunState {
            run_id,
            phase,
            error,
        } => TranscriptDeltaVm::RunState {
            run_id: run_id.clone(),
            phase: run_phase_vm(*phase),
            error: error.as_deref().map(|e| companion.clean(e)),
        },
        ThreadDelta::MessageUpdated {
            id,
            role,
            text,
            streaming,
            at_ms,
        } => TranscriptDeltaVm::MessageUpdated {
            id: id.clone(),
            role: role_vm(*role),
            text: companion.clean(text),
            streaming: *streaming,
            at_ms: *at_ms,
        },
        ThreadDelta::TextDelta {
            message_id,
            offset,
            chunk,
            done,
        } => TranscriptDeltaVm::TextDelta {
            message_id: message_id.clone(),
            offset: u64::try_from(*offset).unwrap_or(u64::MAX),
            chunk: companion.clean(chunk),
            done: *done,
        },
        ThreadDelta::ToolCallUpdated(tool) => TranscriptDeltaVm::ToolCallUpdated {
            tool: tool_vm(companion, tool),
        },
        ThreadDelta::PendingApproval(pending) => TranscriptDeltaVm::PendingApproval {
            pending: pending.as_ref().map(|p| pending_vm(companion, p)),
        },
        ThreadDelta::Error { id, message, at_ms } => TranscriptDeltaVm::Error {
            id: id.clone(),
            message: companion.clean(message),
            at_ms: *at_ms,
        },
    }
}
