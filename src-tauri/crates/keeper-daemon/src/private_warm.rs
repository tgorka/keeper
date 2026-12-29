//! Quiet background warming of `private.db` for the held domains of a
//! [`crate::Core`].
//!
//! Runs on a single managed background thread after a live binding starts (and
//! again when replica rows move or previously uncached files arrive locally) so
//! CLI/MCP queries such as `graph.search` over large drives do not stall on a
//! cold judgement cache.
//!
//! - Reads strictly from this device's local cache and bound drive folders via
//!   `Shell::open_files_here` (no network transfer, no sync subscription, and
//!   no work once the server has removed this device).
//! - Processes local files in small batches with a brief interruptible yield
//!   between batches (on both cache hits and misses) and logs only aggregate
//!   counts and sanitized error categories (never filenames, paths, or text).
//! - Joins the single managed worker thread in [`Warmer::stop`] (called by
//!   `Core::stop_search` and `Core::drop`) so every replica, `Hq`, and shell
//!   handle owned by the warmer is guaranteed released before replicas close.

use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use keeper_files::Files;
use keeper_hq_client::Hq;
use keeper_ports::{LinkState, ReplicaError, Source};
use keeper_private::{At, Door, Texts};

use crate::desktop::Shell;

/// Gentle pause between persisted batches so background warming yields disk and
/// CPU to foreground desktop, CLI, and MCP calls.
#[cfg(not(test))]
const BATCH_PAUSE: Duration = Duration::from_millis(10);
#[cfg(test)]
const BATCH_PAUSE: Duration = Duration::ZERO;

/// Calm check interval for replica row changes once a domain has no remaining
/// unread entries (reads an in-memory atomic counter only).
#[cfg(not(test))]
const IDLE_RECHECK: Duration = Duration::from_secs(30);
#[cfg(test)]
const IDLE_RECHECK: Duration = Duration::from_millis(25);

/// Initial retry interval when unread entries were not yet present on disk
/// (for example while the search index's quiet fetcher is bringing blobs in).
#[cfg(not(test))]
const REMAINING_INITIAL: Duration = Duration::from_secs(15);
#[cfg(test)]
const REMAINING_INITIAL: Duration = Duration::from_millis(25);

/// Upper bound on backoff when unread entries remain absent from this device.
#[cfg(not(test))]
const REMAINING_MAX: Duration = Duration::from_secs(300);
#[cfg(test)]
const REMAINING_MAX: Duration = Duration::from_millis(100);

/// What a live binding passes to [`Warmer::bind`].
pub(crate) struct WarmPlan {
    pub(crate) door: Door,
    pub(crate) server: String,
    pub(crate) hq: Option<Arc<Hq>>,
    pub(crate) sources: Vec<Source>,
}

struct ActivePlan {
    binding: u64,
    cancel: Arc<AtomicBool>,
    door: Door,
    server: String,
    hq: Arc<Hq>,
    sources: Vec<Source>,
    shell: Arc<dyn Shell>,
}

/// Manages quiet background `private.db` warming for one [`crate::Core`] using
/// at most one joined worker thread.
///
/// Lock order is strictly `worker` -> `state` (the worker thread locks `state`
/// only and never touches `worker`).
pub(crate) struct Warmer {
    state: Mutex<State>,
    moved: Condvar,
    worker: Mutex<Option<JoinHandle<()>>>,
}

struct State {
    binding: u64,
    stopped: bool,
    cancel: Arc<AtomicBool>,
    pending: Option<ActivePlan>,
    passes: u64,
}

impl Default for Warmer {
    fn default() -> Self {
        Self {
            state: Mutex::new(State {
                binding: 0,
                stopped: false,
                cancel: Arc::new(AtomicBool::new(false)),
                pending: None,
                passes: 0,
            }),
            moved: Condvar::default(),
            worker: Mutex::new(None),
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl State {
    fn wants(&self, binding: u64) -> bool {
        !self.stopped && self.binding == binding
    }
}

/// Sanitized category for replica errors so no database paths enter logs.
fn replica_error_kind(error: &ReplicaError) -> &'static str {
    match error {
        ReplicaError::Client(_) => "replica_client",
        ReplicaError::Remote { .. } => "replica_remote",
        ReplicaError::Rejected { .. } => "replica_rejected",
        _ => "replica_error",
    }
}

/// Local-only [`Texts`] adapter backed by `Shell::open_files_here`: opens
/// `Files` lazily at most once per domain pass, never opens a transfer or
/// subscription, and never contacts the server.
struct LocalDomainTexts {
    hq: Arc<Hq>,
    shell: Arc<dyn Shell>,
    domain: String,
    files: OnceLock<Option<Files>>,
}

impl Texts for LocalDomainTexts {
    fn here(&self, at: At<'_>, content: &str, most: u64) -> Option<Vec<u8>> {
        let files = self
            .files
            .get_or_init(|| self.shell.open_files_here(&self.hq, &self.domain).ok())
            .as_ref()?;
        files.read_here(at.entry, content, most)
    }

    fn fetch(&self, _: At<'_>, _: &str, _: u64, _: u64) -> Option<Vec<u8>> {
        None
    }
}

struct DomainState {
    last_rows: Option<u64>,
    last_bindings_rev: u64,
    /// `(entry_id, content_id)` pairs already probed locally and found absent;
    /// skipped on row-change delta passes and cleared on full backoff or
    /// binding-change passes so thousands of remote files are not re-probed
    /// every sync tick, while locally bound copies sharing a `content_id` with
    /// an unbound entry are still probed.
    absent: HashSet<(String, String)>,
    remaining: usize,
    next_retry_at: Option<Instant>,
    backoff: Duration,
}

impl Default for DomainState {
    fn default() -> Self {
        Self {
            last_rows: None,
            last_bindings_rev: keeper_files::read_only::bindings_revision(),
            absent: HashSet::new(),
            remaining: 1,
            next_retry_at: None,
            backoff: REMAINING_INITIAL,
        }
    }
}

impl Warmer {
    /// Start or replace quiet background warming for `plan`, cancelling any
    /// prior binding first. Returns immediately without blocking the caller.
    pub(crate) fn bind(self: &Arc<Self>, plan: WarmPlan, shell: Arc<dyn Shell>) {
        let mut worker = lock(&self.worker);
        let mut state = lock(&self.state);
        if state.stopped {
            return;
        }
        state.binding += 1;
        state.cancel.store(true, Ordering::Release);
        let cancel = Arc::new(AtomicBool::new(false));
        state.cancel = Arc::clone(&cancel);
        let binding = state.binding;

        let active = plan
            .hq
            .filter(|hq| !plan.server.is_empty() && !plan.sources.is_empty() && !hq.removed())
            .map(|hq| ActivePlan {
                binding,
                cancel,
                door: plan.door,
                server: plan.server,
                hq,
                sources: plan.sources,
                shell,
            });
        state.pending = active;

        if state.pending.is_some() && worker.is_none() {
            let warmer = Arc::clone(self);
            let thread = std::thread::Builder::new().name("keeper-private-warm".to_owned());
            match thread.spawn(move || warmer.worker_loop()) {
                Ok(handle) => *worker = Some(handle),
                Err(error) => {
                    state.pending = None;
                    tracing::warn!(
                        kind = ?error.kind(),
                        "private: background warming did not start"
                    );
                }
            }
        }
        self.moved.notify_all();
    }

    fn wants(&self, binding: u64) -> bool {
        lock(&self.state).wants(binding)
    }

    /// Pause gently between batches, returning `false` immediately if `binding`
    /// was superseded or stopped.
    fn pause_between_batches(&self, binding: u64) -> bool {
        let state = lock(&self.state);
        if !state.wants(binding) {
            return false;
        }
        if BATCH_PAUSE.is_zero() {
            return true;
        }
        let (state, _) = self
            .moved
            .wait_timeout_while(state, BATCH_PAUSE, |state| state.wants(binding))
            .unwrap_or_else(PoisonError::into_inner);
        state.wants(binding)
    }

    fn worker_loop(&self) {
        loop {
            let plan = {
                let mut state = lock(&self.state);
                loop {
                    if state.stopped {
                        state.pending = None;
                        return;
                    }
                    if let Some(plan) = state.pending.take() {
                        break plan;
                    }
                    state = self
                        .moved
                        .wait(state)
                        .unwrap_or_else(PoisonError::into_inner);
                }
            };
            self.run_plan(&plan);
            // Explicitly drop the plan before waiting for the next binding so
            // no retired replica or Hq handle stays alive while idle.
            drop(plan);
        }
    }

    fn run_plan(&self, plan: &ActivePlan) {
        let binding = plan.binding;
        if !self.wants(binding) || plan.hq.removed() {
            return;
        }
        let mut states: Vec<DomainState> = plan
            .sources
            .iter()
            .map(|_| DomainState::default())
            .collect();
        loop {
            if !self.wants(binding) || plan.hq.removed() {
                return;
            }
            for (source, state) in plan.sources.iter().zip(states.iter_mut()) {
                if !self.wants(binding) || plan.hq.removed() {
                    return;
                }
                if source.replica.state().link == LinkState::Closed {
                    state.next_retry_at = None;
                    continue;
                }
                let rows = source.replica.state().rows;
                let bindings_rev = keeper_files::read_only::bindings_revision();
                let rows_changed = state.last_rows != Some(rows);
                let bindings_changed = bindings_rev != state.last_bindings_rev;
                let due_remaining = state.remaining > 0
                    && state.next_retry_at.is_none_or(|at| Instant::now() >= at);
                if !rows_changed && !bindings_changed && !due_remaining {
                    continue;
                }
                let full_scan = due_remaining || bindings_changed || state.last_rows.is_none();
                if full_scan {
                    state.absent.clear();
                }
                let texts = LocalDomainTexts {
                    hq: Arc::clone(&plan.hq),
                    shell: Arc::clone(&plan.shell),
                    domain: source.database.clone(),
                    files: OnceLock::new(),
                };
                let mut newly_absent = Vec::new();
                let started = Instant::now();
                match plan.door.warm_here_skipping(
                    &plan.server,
                    source,
                    &texts,
                    &state.absent,
                    &mut newly_absent,
                    &plan.cancel,
                    || !plan.hq.removed() && self.pause_between_batches(binding),
                ) {
                    Ok(warmed) => {
                        if warmed.stopped || plan.hq.removed() {
                            return;
                        }
                        state.last_rows = Some(rows);
                        state.last_bindings_rev = bindings_rev;
                        state.remaining = warmed.remaining;
                        if warmed.remaining == 0 {
                            state.absent.clear();
                        } else {
                            state.absent.extend(newly_absent);
                        }
                        if warmed.persisted < warmed.judged {
                            tracing::warn!(
                                target: "keeper::private",
                                domain = %source.database,
                                judged = warmed.judged,
                                persisted = warmed.persisted,
                                "private: judged local files in memory but persistence failed"
                            );
                        }
                        if warmed.judged > 0 {
                            if full_scan {
                                state.backoff = REMAINING_INITIAL;
                                state.next_retry_at =
                                    (warmed.remaining > 0).then(|| Instant::now() + state.backoff);
                            } else if warmed.remaining == 0 {
                                state.next_retry_at = None;
                                state.backoff = REMAINING_INITIAL;
                            } else if state.next_retry_at.is_none() {
                                state.next_retry_at = Some(Instant::now() + state.backoff);
                            }
                            let elapsed_ms =
                                u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
                            tracing::info!(
                                target: "keeper::private",
                                domain = %source.database,
                                judged = warmed.judged,
                                persisted = warmed.persisted,
                                remaining = warmed.remaining,
                                elapsed_ms,
                                "private.warmed"
                            );
                        } else if warmed.remaining > 0 {
                            if full_scan {
                                state.next_retry_at = Some(Instant::now() + state.backoff);
                                state.backoff = state.backoff.saturating_mul(2).min(REMAINING_MAX);
                            } else if state.next_retry_at.is_none() {
                                state.next_retry_at = Some(Instant::now() + state.backoff);
                            }
                        } else {
                            state.next_retry_at = None;
                            state.backoff = REMAINING_INITIAL;
                        }
                    }
                    Err(error) => {
                        tracing::debug!(
                            target: "keeper::private",
                            domain = %source.database,
                            kind = replica_error_kind(&error),
                            "private: background warming deferred"
                        );
                        state.next_retry_at = Some(Instant::now() + state.backoff);
                        state.backoff = state.backoff.saturating_mul(2).min(REMAINING_MAX);
                    }
                }
            }
            let now = Instant::now();
            let wait_for = plan
                .sources
                .iter()
                .zip(states.iter())
                .filter(|(source, _)| source.replica.state().link != LinkState::Closed)
                .filter_map(|(_, state)| state.next_retry_at)
                .map(|at| {
                    at.saturating_duration_since(now)
                        .max(Duration::from_millis(1))
                })
                .fold(IDLE_RECHECK, Duration::min);
            let mut state = lock(&self.state);
            state.passes += 1;
            self.moved.notify_all();
            if !state.wants(binding) {
                return;
            }
            let (state, _) = self
                .moved
                .wait_timeout_while(state, wait_for, |state| state.wants(binding))
                .unwrap_or_else(PoisonError::into_inner);
            if !state.wants(binding) {
                return;
            }
        }
    }

    /// Stop background warming for good and join the managed worker thread so
    /// every replica, `Hq`, and shell handle is released before returning.
    /// Serialized on `worker` (after releasing `state`) so concurrent callers
    /// never return before the join completes.
    pub(crate) fn stop(&self) {
        let mut worker = lock(&self.worker);
        {
            let mut state = lock(&self.state);
            state.stopped = true;
            state.binding += 1;
            state.cancel.store(true, Ordering::Release);
            state.pending = None;
            self.moved.notify_all();
        }
        if let Some(handle) = worker.take() {
            let _ = handle.join();
        }
    }

    /// Wait until at least `target` warming passes have completed (or `timeout`
    /// expires). Returns whether the target pass count was reached.
    #[cfg(test)]
    pub(crate) fn wait_passes(&self, target: u64, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        let mut state = lock(&self.state);
        while state.passes < target && !state.stopped {
            let Some(left) = deadline.checked_duration_since(Instant::now()) else {
                return false;
            };
            let (next, _) = self
                .moved
                .wait_timeout(state, left)
                .unwrap_or_else(PoisonError::into_inner);
            state = next;
        }
        state.passes >= target
    }
}
