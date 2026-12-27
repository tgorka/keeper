//! Quiet background warming of `private.db` for the held domains of a
//! [`crate::Core`].
//!
//! Runs after a live binding starts (and again when replica rows move or
//! previously uncached files arrive locally) so CLI/MCP queries such as
//! `graph.search` over large drives do not stall on a cold judgement cache.
//!
//! - Reads strictly from this device's local cache and bound drive folders via
//!   `Shell::open_files_here` (no network transfer, no sync subscription, and
//!   no work when the server has removed this device).
//! - Processes local files in small batches with a brief interruptible yield
//!   between batches and logs only aggregate counts (never filenames or text).
//! - Stops promptly on rebind, shutdown (`Core::stop_search`), or `Core::drop`
//!   before replicas close.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use keeper_files::Files;
use keeper_hq_client::Hq;
use keeper_ports::{LinkState, Source};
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

/// Manages quiet background `private.db` warming for one [`crate::Core`].
pub(crate) struct Warmer {
    held: Mutex<Held>,
    moved: Condvar,
    /// Held by the active worker thread so at most one binding warms at a time
    /// and [`Warmer::stop`] waits for it to release all replica handles.
    running: Mutex<()>,
}

struct Held {
    binding: u64,
    stopped: bool,
    cancel: Arc<AtomicBool>,
    passes: u64,
}

impl Default for Warmer {
    fn default() -> Self {
        Self {
            held: Mutex::new(Held {
                binding: 0,
                stopped: false,
                cancel: Arc::new(AtomicBool::new(false)),
                passes: 0,
            }),
            moved: Condvar::default(),
            running: Mutex::default(),
        }
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Held {
    fn wants(&self, binding: u64) -> bool {
        !self.stopped && self.binding == binding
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
    remaining: usize,
    next_retry_at: Option<Instant>,
    backoff: Duration,
}

impl Default for DomainState {
    fn default() -> Self {
        Self {
            last_rows: None,
            remaining: 1,
            next_retry_at: None,
            backoff: REMAINING_INITIAL,
        }
    }
}

impl Warmer {
    /// Start quiet background warming for `plan`, cancelling any prior
    /// binding's worker first. Returns immediately without blocking the caller.
    pub(crate) fn bind(self: &Arc<Self>, plan: WarmPlan, shell: Arc<dyn Shell>) {
        let Some((binding, cancel)) = self.next() else {
            return;
        };
        let Some(hq) = plan.hq.clone() else {
            return;
        };
        if plan.server.is_empty() || plan.sources.is_empty() || hq.removed() {
            return;
        }
        let warmer = Arc::clone(self);
        let thread = std::thread::Builder::new().name("keeper-private-warm".to_owned());
        let spawned = thread.spawn(move || {
            warmer.run(binding, &cancel, &plan, &hq, &shell);
        });
        if let Err(error) = spawned {
            tracing::warn!(%error, "private: background warming did not start");
        }
    }

    fn next(&self) -> Option<(u64, Arc<AtomicBool>)> {
        let mut held = lock(&self.held);
        if held.stopped {
            return None;
        }
        held.binding += 1;
        held.cancel.store(true, Ordering::Release);
        let cancel = Arc::new(AtomicBool::new(false));
        held.cancel = Arc::clone(&cancel);
        let binding = held.binding;
        self.moved.notify_all();
        Some((binding, cancel))
    }

    fn wants(&self, binding: u64) -> bool {
        lock(&self.held).wants(binding)
    }

    /// Pause gently between batches, returning `false` immediately if `binding`
    /// was superseded or stopped.
    fn pause_between_batches(&self, binding: u64) -> bool {
        let held = lock(&self.held);
        if !held.wants(binding) {
            return false;
        }
        if BATCH_PAUSE.is_zero() {
            return true;
        }
        let (held, _) = self
            .moved
            .wait_timeout_while(held, BATCH_PAUSE, |held| held.wants(binding))
            .unwrap_or_else(PoisonError::into_inner);
        held.wants(binding)
    }

    fn run(
        &self,
        binding: u64,
        cancel: &AtomicBool,
        plan: &WarmPlan,
        hq: &Arc<Hq>,
        shell: &Arc<dyn Shell>,
    ) {
        let _active = lock(&self.running);
        if !self.wants(binding) {
            return;
        }
        let mut states: Vec<DomainState> = plan
            .sources
            .iter()
            .map(|_| DomainState::default())
            .collect();
        loop {
            if !self.wants(binding) || hq.removed() {
                return;
            }
            for (source, state) in plan.sources.iter().zip(states.iter_mut()) {
                if !self.wants(binding) || hq.removed() {
                    return;
                }
                if source.replica.state().link == LinkState::Closed {
                    continue;
                }
                let rows = source.replica.state().rows;
                let rows_changed = state.last_rows != Some(rows);
                let due_remaining = state.remaining > 0
                    && state.next_retry_at.is_none_or(|at| Instant::now() >= at);
                if !rows_changed && !due_remaining {
                    continue;
                }
                let texts = LocalDomainTexts {
                    hq: Arc::clone(hq),
                    shell: Arc::clone(shell),
                    domain: source.database.clone(),
                    files: OnceLock::new(),
                };
                let started = Instant::now();
                match plan
                    .door
                    .warm_here_with(&plan.server, source, &texts, cancel, || {
                        self.pause_between_batches(binding)
                    }) {
                    Ok(warmed) => {
                        if warmed.stopped {
                            return;
                        }
                        state.last_rows = Some(rows);
                        state.remaining = warmed.remaining;
                        if warmed.judged > 0 {
                            state.backoff = REMAINING_INITIAL;
                            state.next_retry_at =
                                (warmed.remaining > 0).then(|| Instant::now() + state.backoff);
                            let elapsed_ms =
                                u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX);
                            tracing::info!(
                                target: "keeper::private",
                                domain = %source.database,
                                judged = warmed.judged,
                                remaining = warmed.remaining,
                                elapsed_ms,
                                "private.warmed"
                            );
                        } else if warmed.remaining > 0 {
                            if rows_changed {
                                state.backoff = REMAINING_INITIAL;
                            }
                            state.next_retry_at = Some(Instant::now() + state.backoff);
                            state.backoff = state.backoff.saturating_mul(2).min(REMAINING_MAX);
                        } else {
                            state.next_retry_at = None;
                            state.backoff = REMAINING_INITIAL;
                        }
                    }
                    Err(error) => {
                        tracing::debug!(
                            target: "keeper::private",
                            domain = %source.database,
                            %error,
                            "private: background warming deferred"
                        );
                        state.next_retry_at = Some(Instant::now() + state.backoff);
                        state.backoff = state.backoff.saturating_mul(2).min(REMAINING_MAX);
                    }
                }
            }
            let now = Instant::now();
            let wait_for = states
                .iter()
                .filter_map(|state| state.next_retry_at)
                .map(|at| {
                    at.saturating_duration_since(now)
                        .max(Duration::from_millis(1))
                })
                .fold(IDLE_RECHECK, Duration::min);
            let mut held = lock(&self.held);
            held.passes += 1;
            self.moved.notify_all();
            if !held.wants(binding) {
                return;
            }
            let (held, _) = self
                .moved
                .wait_timeout_while(held, wait_for, |held| held.wants(binding))
                .unwrap_or_else(PoisonError::into_inner);
            if !held.wants(binding) {
                return;
            }
        }
    }

    /// Stop background warming for good and wait until any active pass drops
    /// its replica handles. Blocking; completes within milliseconds.
    pub(crate) fn stop(&self) {
        {
            let mut held = lock(&self.held);
            held.stopped = true;
            held.cancel.store(true, Ordering::Release);
            self.moved.notify_all();
        }
        drop(lock(&self.running));
    }

    /// Wait until at least `target` warming passes have completed (or `timeout`
    /// expires). Returns whether the target pass count was reached.
    #[cfg(test)]
    pub(crate) fn wait_passes(&self, target: u64, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        let mut held = lock(&self.held);
        while held.passes < target && !held.stopped {
            let Some(left) = deadline.checked_duration_since(Instant::now()) else {
                return false;
            };
            let (next, _) = self
                .moved
                .wait_timeout(held, left)
                .unwrap_or_else(PoisonError::into_inner);
            held = next;
        }
        held.passes >= target
    }
}
