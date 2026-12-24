//! Local companion workflows (`companion.workflows`, `companion.workflow_answer`,
//! `companion.workflow_cancel`, `companion.workflow_start`, story 5.4, C5-REQ-10,
//! C5-REQ-11, C5-REQ-12):
//!
//! - `companion.workflows` (`Effect::Secret`, long-poll with `afterRevision`) follows
//!   protocol 2's `workflows.subscribe` on the local loopback companion server and
//!   passes every text field through keeper's redactor before answering.
//! - `companion.workflow_answer` (`Effect::Decide`, window-only) answers an open local
//!   question once per caller-chosen `answerId` (deduplicated locally and on T3),
//!   enforcing `requireReason` before sending.
//! - `companion.workflow_cancel` (`Effect::Decide`, window-only) cancels a local run.
//! - `companion.workflow_start` (`Effect::Decide`, window-only) starts a local workflow
//!   with an idempotency key and a plain JSON object input bounded at 16 KiB.

use std::collections::{HashSet, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures_util::StreamExt as _;
use keeper_companion_api::{
    CompanionReason, CompanionWorkflowsVm, WorkflowAnswerInput, WorkflowAnsweredVm,
    WorkflowAskKindVm, WorkflowCancelInput, WorkflowCancelledVm, WorkflowQuestionChoiceVm,
    WorkflowQuestionLinkVm, WorkflowQuestionVm, WorkflowRunStepVm, WorkflowRunVm,
    WorkflowStartInput, WorkflowStartedVm, WorkflowSummaryVm, WorkflowsInput,
};
use keeper_ports::companion::{
    CompanionError, CompanionServer, WorkflowsSnapshot, WorkflowsWatchEvent,
};
use serde_json::Value;
use tokio::sync::watch;
use tokio::task::JoinHandle;

use crate::{lock, Companion, Fault};

/// Maximum time an opening `companion.workflows` call waits for the first snapshot.
pub const OPEN_WAIT: Duration = Duration::from_secs(10);

/// Maximum time an incremental `companion.workflows` poll waits before returning unchanged.
pub const POLL_WAIT: Duration = Duration::from_secs(20);

/// Idle timeout after which an unpolled workflows watch closes its socket.
const IDLE_TIMEOUT: Duration = Duration::from_secs(60);

/// Maximum UTF-8 bytes of a workflow answer's free-text reason.
const REASON_MAX_BYTES: usize = 8_192;

/// Maximum UTF-8 bytes of a workflow's JSON object input (16 KiB, C5-REQ-01 / C5-REQ-12).
pub const WORKFLOW_INPUT_MAX_BYTES: usize = 16_384;

/// Maximum length of an identifier (run id, question name, workflow name, idempotency key).
const ID_MAX_BYTES: usize = 128;

/// Maximum completed `answerId` values remembered for idempotent retry deduplication.
const ANSWER_DEDUP_CAP: usize = 512;

/// Active local workflows stream and answer deduplication state, owned by [`Companion`].
pub struct Slot {
    stream: Mutex<Option<Arc<WorkflowsStream>>>,
    idle_timeout: Mutex<Duration>,
    answered: Mutex<AnswerDedup>,
}

#[derive(Default)]
struct AnswerDedup {
    seen: HashSet<String>,
    order: VecDeque<String>,
}

impl AnswerDedup {
    fn contains(&self, id: &str) -> bool {
        self.seen.contains(id)
    }

    fn insert(&mut self, id: String) {
        if self.seen.insert(id.clone()) {
            self.order.push_back(id);
            while self.order.len() > ANSWER_DEDUP_CAP {
                if let Some(oldest) = self.order.pop_front() {
                    self.seen.remove(&oldest);
                }
            }
        }
    }

    fn clear(&mut self) {
        self.seen.clear();
        self.order.clear();
    }
}

impl Default for Slot {
    fn default() -> Self {
        Self {
            stream: Mutex::new(None),
            idle_timeout: Mutex::new(IDLE_TIMEOUT),
            answered: Mutex::new(AnswerDedup::default()),
        }
    }
}

impl Slot {
    fn get_or_start(&self, server: &Arc<dyn CompanionServer>) -> (Arc<WorkflowsStream>, bool) {
        let idle_timeout = *lock(&self.idle_timeout);
        let mut slot = lock(&self.stream);
        if let Some(existing) = slot.as_ref() {
            if !existing.is_ended() {
                existing.touch();
                return (Arc::clone(existing), false);
            }
        }
        let stream = WorkflowsStream::spawn(Arc::clone(server), idle_timeout);
        *slot = Some(Arc::clone(&stream));
        (stream, true)
    }

    fn remove_if_same(&self, stream: &Arc<WorkflowsStream>) {
        let mut slot = lock(&self.stream);
        if slot
            .as_ref()
            .is_some_and(|current| Arc::ptr_eq(current, stream))
        {
            *slot = None;
        }
    }

    fn current_snapshot(&self) -> Option<WorkflowsSnapshot> {
        let stream = lock(&self.stream).as_ref().cloned()?;
        let state = lock(&stream.state);
        state.snapshot.clone()
    }

    fn stop_all(&self) {
        if let Some(stream) = lock(&self.stream).take() {
            stream.abort();
        }
        lock(&self.answered).clear();
    }
}

/// Stop any active workflows watch and forget in-memory state (when `companion.enabled` turns off).
pub fn stopped(companion: &Companion) {
    companion.workflows().stop_all();
}

struct StreamState {
    snapshot: Option<WorkflowsSnapshot>,
    revision: u64,
    live: bool,
    fatal: Option<CompanionError>,
    ended: bool,
    last_polled: Instant,
}

struct WorkflowsStream {
    state: Mutex<StreamState>,
    moved: watch::Sender<u64>,
    task: Mutex<Option<JoinHandle<()>>>,
    idle_timeout: Duration,
}

impl WorkflowsStream {
    fn spawn(server: Arc<dyn CompanionServer>, idle_timeout: Duration) -> Arc<Self> {
        let stream = Arc::new(Self {
            state: Mutex::new(StreamState {
                snapshot: None,
                revision: 0,
                live: false,
                fatal: None,
                ended: false,
                last_polled: Instant::now(),
            }),
            moved: watch::Sender::new(0),
            task: Mutex::new(None),
            idle_timeout,
        });
        let runner = Arc::clone(&stream);
        let handle = tokio::spawn(async move {
            runner.follow(server).await;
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

    async fn follow(&self, server: Arc<dyn CompanionServer>) {
        let mut upstream = server.watch_workflows();
        loop {
            let remaining = {
                let last = lock(&self.state).last_polled;
                self.idle_timeout.saturating_sub(last.elapsed())
            };
            if remaining.is_zero() {
                break;
            }
            match tokio::time::timeout(remaining, upstream.next()).await {
                Err(_) => {
                    if lock(&self.state).last_polled.elapsed() >= self.idle_timeout {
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

    fn apply(&self, event: WorkflowsWatchEvent) {
        let mut state = lock(&self.state);
        match event {
            WorkflowsWatchEvent::Snapshot(snapshot) => {
                state.snapshot = Some(*snapshot);
                state.fatal = None;
                state.revision = state.revision.saturating_add(1);
            }
            WorkflowsWatchEvent::Live => {
                if !state.live {
                    state.live = true;
                    state.fatal = None;
                    state.revision = state.revision.saturating_add(1);
                }
            }
            WorkflowsWatchEvent::Lost(error) => {
                let was_live = state.live;
                state.live = false;
                if was_live {
                    state.revision = state.revision.saturating_add(1);
                }
                let fatal = error.ends_watch() || matches!(error, CompanionError::Refused(_));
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

fn invalid(field: &'static str, detail: &str) -> Fault {
    Fault::Invalid {
        field,
        detail: detail.to_owned(),
    }
}

fn check_token<'a>(field: &'static str, value: &'a str) -> Result<&'a str, Fault> {
    let trimmed = value.trim();
    if trimmed.is_empty() || trimmed.len() > ID_MAX_BYTES || trimmed.chars().any(|c| c.is_control())
    {
        return Err(invalid(field, "must be a non-empty identifier"));
    }
    // `start` hands these to T3's command line, where a leading dash is an option.
    if trimmed.starts_with('-') {
        return Err(invalid(field, "must not begin with a dash"));
    }
    Ok(trimmed)
}

fn is_safe_http_url(url: &str) -> bool {
    let trimmed = url.trim();
    !trimmed.is_empty()
        && trimmed == url
        && !trimmed.chars().any(|c| c.is_control())
        && (trimmed.starts_with("https://") || trimmed.starts_with("http://"))
}

fn snapshot_vm(
    companion: &Companion,
    snapshot: &WorkflowsSnapshot,
    revision: u64,
    live: bool,
) -> CompanionWorkflowsVm {
    CompanionWorkflowsVm {
        environment_id: snapshot.environment_id.clone(),
        revision,
        live,
        workflows: snapshot
            .workflows
            .iter()
            .map(|w| WorkflowSummaryVm {
                name: companion.clean(&w.name),
                version: w.version,
                triggers: w.triggers.iter().map(|t| companion.clean(t)).collect(),
                asks: w
                    .asks
                    .iter()
                    .map(|a| WorkflowAskKindVm {
                        kind: a.kind.clone(),
                        label: companion.clean(&a.label),
                    })
                    .collect(),
            })
            .collect(),
        runs: snapshot
            .runs
            .iter()
            .map(|r| WorkflowRunVm {
                run_id: r.run_id.clone(),
                workflow: companion.clean(&r.workflow),
                version: r.version,
                title: companion.clean(&r.title),
                status: r.status.clone(),
                detail: r.detail.as_deref().map(|d| companion.clean(d)),
                result_preview: r.result_preview.as_deref().map(|p| companion.clean(p)),
                pauses: r.pauses,
                retired: r.retired,
                resumes_at_ms: r.resumes_at_ms,
                parent_run_id: r.parent_run_id.clone(),
                tags: r.tags.iter().map(|t| companion.clean(t)).collect(),
                done_steps: r.done_steps,
                failed_steps: r.failed_steps,
                current_step: r.current_step.as_ref().map(|s| WorkflowRunStepVm {
                    name: companion.clean(&s.name),
                    kind: s.kind.clone(),
                    status: s.status.clone(),
                    started_at_ms: s.started_at_ms,
                }),
                started_at_ms: r.started_at_ms,
                updated_at_ms: r.updated_at_ms,
                ended_at_ms: r.ended_at_ms,
            })
            .collect(),
        questions: snapshot
            .questions
            .iter()
            .map(|q| WorkflowQuestionVm {
                run_id: q.run_id.clone(),
                name: q.name.clone(),
                kind: q.kind.clone(),
                title: companion.clean(&q.title),
                choices: q
                    .choices
                    .iter()
                    .map(|c| WorkflowQuestionChoiceVm {
                        value: companion.clean(&c.value),
                        description: c.description.as_deref().map(|d| companion.clean(d)),
                        require_reason: c.require_reason,
                    })
                    .collect(),
                body: q.body.as_deref().map(|b| companion.clean(b)),
                links: q
                    .links
                    .iter()
                    .filter(|l| is_safe_http_url(&l.url))
                    .map(|l| WorkflowQuestionLinkVm {
                        label: companion.clean(&l.label),
                        url: l.url.clone(),
                    })
                    .collect(),
                asked_at_ms: q.asked_at_ms,
                thread_id: q.thread_id.clone(),
                thread_environment_id: q.thread_environment_id.clone(),
            })
            .collect(),
        definition_problem: snapshot
            .definition_problem
            .as_deref()
            .map(|p| companion.clean(p)),
        unlisted_runs: snapshot.unlisted_runs,
        unlisted_questions: snapshot.unlisted_questions,
    }
}

/// `companion.workflows` (`secret`): read the current snapshot or long-poll for changes.
pub async fn workflows(
    companion: &Companion,
    input: WorkflowsInput,
) -> Result<CompanionWorkflowsVm, Fault> {
    let server = Arc::clone(companion.server().map_err(Fault::Unavailable)?);
    let (stream, started_new) = companion.workflows().get_or_start(&server);
    let mut rx = stream.moved.subscribe();

    match (input.after_revision, started_new) {
        (None, _) | (Some(_), true) => {
            let until = tokio::time::Instant::now() + OPEN_WAIT;
            loop {
                stream.touch();
                {
                    let state = lock(&stream.state);
                    if let Some(snapshot) = state.snapshot.as_ref() {
                        return Ok(snapshot_vm(companion, snapshot, state.revision, state.live));
                    }
                    if let Some(error) = state.fatal.clone() {
                        drop(state);
                        companion.workflows().remove_if_same(&stream);
                        return Err(companion.fault(error));
                    }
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
        (Some(after), false) => {
            let until = tokio::time::Instant::now() + POLL_WAIT;
            loop {
                stream.touch();
                {
                    let state = lock(&stream.state);
                    if let Some(error) = state.fatal.clone() {
                        drop(state);
                        companion.workflows().remove_if_same(&stream);
                        return Err(companion.fault(error));
                    }
                    if let Some(snapshot) = state.snapshot.as_ref() {
                        if state.revision > after || after > state.revision {
                            return Ok(snapshot_vm(
                                companion,
                                snapshot,
                                state.revision,
                                state.live,
                            ));
                        }
                    }
                }
                let wait = tokio::time::timeout_at(until, rx.changed());
                match companion.until_off(wait).await {
                    Err(reason) => return Err(Fault::Unavailable(reason)),
                    Ok(Err(_)) => {
                        let state = lock(&stream.state);
                        if let Some(error) = state.fatal.clone() {
                            return Err(companion.fault(error));
                        }
                        let Some(snapshot) = state.snapshot.as_ref() else {
                            return Err(Fault::Unavailable(CompanionReason::NotRunning));
                        };
                        return Ok(snapshot_vm(
                            companion,
                            snapshot,
                            state.revision.max(after),
                            state.live,
                        ));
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

/// `companion.workflow_answer` (`decide`): answer an open local workflow question once.
pub async fn answer(
    companion: &Companion,
    input: WorkflowAnswerInput,
) -> Result<WorkflowAnsweredVm, Fault> {
    companion.server().map_err(Fault::Unavailable)?;
    let run_id = check_token("runId", &input.run_id)?;
    let name = check_token("name", &input.name)?;
    let answer_id = check_token("answerId", &input.answer_id)?;
    let choice = input.choice.trim();
    if choice.is_empty() || choice.len() > ID_MAX_BYTES || choice.chars().any(|c| c.is_control()) {
        return Err(invalid("choice", "must be a non-empty choice"));
    }
    let reason = match input.reason.as_deref() {
        Some(text) if !text.trim().is_empty() => {
            if text.len() > REASON_MAX_BYTES {
                return Err(invalid("reason", "exceeds the maximum reason size"));
            }
            Some(text.trim())
        }
        _ => None,
    };

    if lock(&companion.workflows().answered).contains(answer_id) {
        return Ok(WorkflowAnsweredVm {
            answer_id: answer_id.to_owned(),
            already_answered: true,
        });
    }

    if let Some(snapshot) = companion.workflows().current_snapshot() {
        if let Some(question) = snapshot
            .questions
            .iter()
            .find(|q| q.run_id == run_id && q.name == name)
        {
            if let Some(chosen) = question.choices.iter().find(|c| c.value == choice) {
                if chosen.require_reason && reason.is_none() {
                    return Err(invalid("reason", "this choice requires a reason"));
                }
            }
        }
    }

    companion
        .ask(|server| server.answer_workflow_question(run_id, name, choice, reason))
        .await?;
    lock(&companion.workflows().answered).insert(answer_id.to_owned());
    Ok(WorkflowAnsweredVm {
        answer_id: answer_id.to_owned(),
        already_answered: false,
    })
}

/// `companion.workflow_cancel` (`decide`): cancel a local workflow run.
pub async fn cancel(
    companion: &Companion,
    input: WorkflowCancelInput,
) -> Result<WorkflowCancelledVm, Fault> {
    companion.server().map_err(Fault::Unavailable)?;
    let run_id = check_token("runId", &input.run_id)?;
    let reason = match input.reason.as_deref() {
        Some(text) if !text.trim().is_empty() => {
            if text.len() > REASON_MAX_BYTES {
                return Err(invalid("reason", "exceeds the maximum reason size"));
            }
            Some(text.trim())
        }
        _ => None,
    };
    companion
        .ask(|server| server.cancel_workflow_run(run_id, reason))
        .await?;
    Ok(WorkflowCancelledVm {
        run_id: run_id.to_owned(),
    })
}

/// `companion.workflow_start` (`decide`): start a local workflow with an
/// idempotency key and plain JSON object input (<= 16 KiB).
pub async fn start(
    companion: &Companion,
    input: WorkflowStartInput,
) -> Result<WorkflowStartedVm, Fault> {
    companion.server().map_err(Fault::Unavailable)?;
    let workflow = check_token("workflow", &input.workflow)?;
    let idempotency_key = check_token("idempotencyKey", &input.idempotency_key)?;
    let parsed: Value = serde_json::from_str(&input.input_json)
        .map_err(|_| invalid("inputJson", "workflow input must be valid JSON"))?;
    if !matches!(parsed, Value::Object(_)) {
        return Err(invalid("inputJson", "workflow input must be a JSON object"));
    }
    let input_json = serde_json::to_string(&parsed)
        .map_err(|_| invalid("inputJson", "workflow input could not be serialized"))?;
    if input_json.len() > WORKFLOW_INPUT_MAX_BYTES {
        return Err(invalid(
            "inputJson",
            "workflow input exceeds the 16 KiB size limit",
        ));
    }
    let run_id = companion
        .ask(|server| server.start_workflow(workflow, idempotency_key, &input_json))
        .await?;
    Ok(WorkflowStartedVm {
        run_id,
        workflow: workflow.to_owned(),
    })
}
