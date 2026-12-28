//! `companion.about_node` (`secret`, main window only, Story 3.4): bounded
//! reverse lookup joining saved Chat Log references (`t3_about` frontmatter
//! and `okf:links_to` edges from `Drives::about_node`) with bounded in-memory
//! local subject evidence from checked local conversations.
//!
//! Opening the Inspector makes **zero T3 requests**. Every read is bounded by
//! a single-flight slot, a 250 ms cooldown between starts (separate from
//! forward neighbours' 5 s network cooldown), a 2 s total wall-clock deadline,
//! an owned single blocking permit held inside `spawn_blocking` until exit,
//! cooperative cancellation, and strict lock ordering (`listing` -> `index`,
//! with `neighbours.state` and `about_node.state` as strict leaf locks).

use std::cmp::Reverse;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use keeper_companion_api::{
    AboutLiveVm, AboutNodeInput, AboutNodeVm, AboutRelation, AboutRowVm, CompanionReason,
    ThreadNeeds, ThreadState,
};
use keeper_link_api::{Link, Resource};
use keeper_ports::companion::{
    is_forbidden_subject_escape, is_valid_subject_node_id, AboutDriveCandidate, AboutDriveError,
    AboutDriveRelation, AboutDriveReply, AboutDriveTarget, ProjectRecord, SourceLook, ThreadRecord,
    ABOUT_SUBJECT_MAX_BYTES, THREAD_ID_MAX,
};
use tokio::sync::{watch, OwnedSemaphorePermit, Semaphore};

use crate::history::render;
use crate::index::state::{needs_of, state as thread_state};
use crate::neighbours::{AboutLeafConnectedCheck, SubjectThreadFreshness};
use crate::{lock, Companion, Connection, Fault};

/// Total wall-clock deadline for one `companion.about_node` invocation
/// (including coalesced waits, blocking drive scan, and final rechecks).
pub const DEADLINE: Duration = Duration::from_secs(2);

/// Minimum cooldown between blocking `companion.about_node` starts (250 ms),
/// completely separate from `companion.neighbours`'s 5 s network cooldown.
pub const COOLDOWN_MS: u64 = 250;

/// How often an answer is read again because a conversation went on while it was
/// checked. Between such a reading and its check nothing is waited for, so an
/// agent that writes all the time comes between them now and then, not each time.
const ROW_REREADS: usize = 8;

/// Maximum rows returned in [`AboutNodeVm`].
pub const MAX_ROWS: usize = 24;

/// Maximum actual JSON-encoded byte size of [`AboutNodeVm`] (64 KiB).
pub const MAX_ENCODED_BYTES: usize = 65_536;

/// Maximum Unicode scalar characters kept in a cleaned/redacted row title.
pub const MAX_TITLE_CHARS: usize = 120;

/// Maximum UTF-8 bytes of a T3 environment identifier (`plain_id`).
const MAX_ENV_ID_BYTES: usize = 128;

/// Maximum Unicode scalar characters of a T3 project or thread identifier.
const MAX_ENTITY_ID_CHARS: usize = THREAD_ID_MAX;

#[derive(Clone, PartialEq, Eq, Hash)]
enum ReadMode {
    /// Enabled AND connected with every Story 3.3 authority check satisfied.
    Connected {
        env: String,
        conn_gen: u64,
        refusal_seq: u64,
    },
    /// Enabled while disconnected/unready: fresh independently authorised
    /// saved-only read with zero live evidence.
    SavedOnly { conn_gen: u64 },
}

impl std::fmt::Debug for ReadMode {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Connected {
                conn_gen,
                refusal_seq,
                ..
            } => f
                .debug_struct("Connected")
                .field("conn_gen", conn_gen)
                .field("refusal_seq", refusal_seq)
                .finish_non_exhaustive(),
            Self::SavedOnly { conn_gen } => f
                .debug_struct("SavedOnly")
                .field("conn_gen", conn_gen)
                .finish(),
        }
    }
}

impl ReadMode {
    fn conn_gen(&self) -> u64 {
        match *self {
            Self::Connected { conn_gen, .. } | Self::SavedOnly { conn_gen } => conn_gen,
        }
    }
}

#[derive(Clone, PartialEq, Eq, Hash)]
struct FlightKey {
    target: AboutDriveTarget,
    switch_gen: (u64, u64),
    drives_gen: u64,
    binding_rev: u64,
    drives_revision: u64,
    mode: ReadMode,
}

type SharedReply = Result<AboutDriveReply, Fault>;

#[cfg(test)]
type AfterCaptureHook = Arc<dyn Fn() + Send + Sync>;

#[cfg(any(test, feature = "test-support"))]
pub type BeforeFinalSwitchHook = Arc<dyn Fn(bool) + Send + Sync>;

struct AboutFlight {
    key: FlightKey,
    done: watch::Sender<Option<SharedReply>>,
    cancelled: Arc<AtomicBool>,
    waiters: watch::Sender<usize>,
}

#[derive(Default)]
struct AboutState {
    in_flight: Option<Arc<AboutFlight>>,
    last_start_ms: Option<u64>,
}

/// Single-flight reverse lookup state, cooldown, and owned blocking worker
/// permit owned by [`Companion`].
///
/// Lock order: `state` is a strict leaf lock — never acquire `listing`,
/// `index`, or `neighbours.state` while holding it.
pub struct Slot {
    state: Mutex<AboutState>,
    blocking_permit: Arc<Semaphore>,
    #[cfg(test)]
    after_capture_hook: Mutex<Option<AfterCaptureHook>>,
    #[cfg(any(test, feature = "test-support"))]
    before_final_switch_hook: Mutex<Option<BeforeFinalSwitchHook>>,
}

impl Default for Slot {
    fn default() -> Self {
        Self {
            state: Mutex::new(AboutState::default()),
            blocking_permit: Arc::new(Semaphore::new(1)),
            #[cfg(test)]
            after_capture_hook: Mutex::new(None),
            #[cfg(any(test, feature = "test-support"))]
            before_final_switch_hook: Mutex::new(None),
        }
    }
}

enum AboutPlan {
    Lead(Arc<AboutFlight>, OwnedSemaphorePermit),
    Wait(watch::Receiver<Option<SharedReply>>),
}

impl Slot {
    /// Cancel any in-flight reverse read because the companion stopped or
    /// switched off, and reset cooldown state.
    pub(crate) fn cancel_off(&self) {
        let active = {
            let mut state = lock(&self.state);
            state.last_start_ms = None;
            state.in_flight.take()
        };
        if let Some(active) = active {
            active.cancelled.store(true, Ordering::Release);
            let _ = active
                .done
                .send_replace(Some(Err(Fault::Unavailable(CompanionReason::Off))));
        }
    }

    /// Cancel any in-flight reverse read because drives/bindings changed.
    pub(crate) fn cancel_busy(&self) {
        let active = lock(&self.state).in_flight.take();
        if let Some(active) = active {
            active.cancelled.store(true, Ordering::Release);
            let _ = active.done.send_replace(Some(Err(Fault::Busy)));
        }
    }

    /// Cancel any in-flight reverse read when connection generation changes.
    pub(crate) fn cancel_connection_change(&self, fenced: Option<CompanionReason>) {
        let active = lock(&self.state).in_flight.take();
        if let Some(active) = active {
            active.cancelled.store(true, Ordering::Release);
            let fault = match active.key.mode {
                ReadMode::Connected { .. } => {
                    Fault::Unavailable(fenced.unwrap_or(CompanionReason::NotConnected))
                }
                ReadMode::SavedOnly { .. } => {
                    if fenced == Some(CompanionReason::Off) {
                        Fault::Unavailable(CompanionReason::Off)
                    } else {
                        Fault::Busy
                    }
                }
            };
            let _ = active.done.send_replace(Some(Err(fault)));
        }
    }

    /// Acquire the single-flight slot WITHOUT calling `companion.switched_on()`
    /// (SQLite) or acquiring any other lock while holding `self.state`
    /// (Story 3.4).
    fn acquire(
        &self,
        companion: &Companion,
        key: &FlightKey,
        now_ms: u64,
    ) -> Result<AboutPlan, Fault> {
        if companion.neighbours().fenced_reason() == Some(CompanionReason::Off) {
            return Err(Fault::Unavailable(CompanionReason::Off));
        }
        let mut state = lock(&self.state);
        if companion.switch_generation() != key.switch_gen {
            return Err(Fault::Busy);
        }
        if let Some(active) = &state.in_flight {
            if active.key == *key {
                active.waiters.send_modify(|n| *n = n.saturating_add(1));
                return Ok(AboutPlan::Wait(active.done.subscribe()));
            }
            return Err(Fault::Busy);
        }
        if state
            .last_start_ms
            .is_some_and(|prev| prev <= now_ms && now_ms - prev < COOLDOWN_MS)
        {
            return Err(Fault::Busy);
        }
        let Ok(permit) = Arc::clone(&self.blocking_permit).try_acquire_owned() else {
            return Err(Fault::Busy);
        };
        state.last_start_ms = Some(now_ms);
        let flight = Arc::new(AboutFlight {
            key: key.clone(),
            done: watch::Sender::new(None),
            cancelled: Arc::new(AtomicBool::new(false)),
            waiters: watch::Sender::new(0),
        });
        state.in_flight = Some(Arc::clone(&flight));
        Ok(AboutPlan::Lead(flight, permit))
    }

    /// Watch receiver for the current in-flight reverse lookup's coalesced
    /// waiter count, allowing deterministic synchronization without sleeps.
    #[must_use]
    pub fn in_flight_waiters_rx(&self) -> Option<watch::Receiver<usize>> {
        lock(&self.state)
            .in_flight
            .as_ref()
            .map(|f| f.waiters.subscribe())
    }

    /// Whether the single blocking worker permit is currently free.
    #[must_use]
    pub fn blocking_permit_available(&self) -> bool {
        self.blocking_permit.available_permits() > 0
    }

    /// Wait until any currently running blocking worker has exited and released
    /// the single blocking permit.
    pub async fn wait_blocking_idle(&self) {
        if let Ok(permit) = Arc::clone(&self.blocking_permit).acquire_owned().await {
            drop(permit);
        }
    }

    #[cfg(test)]
    pub(crate) fn in_flight_waiters(&self) -> Option<usize> {
        lock(&self.state)
            .in_flight
            .as_ref()
            .map(|f| *f.waiters.borrow())
    }

    #[cfg(test)]
    pub(crate) fn reset_cooldown(&self) {
        lock(&self.state).last_start_ms = None;
    }

    #[cfg(test)]
    pub(crate) fn set_after_capture_hook(&self, hook: Option<AfterCaptureHook>) {
        *lock(&self.after_capture_hook) = hook;
    }

    #[cfg(test)]
    fn invoke_after_capture_hook(&self) {
        let hook = lock(&self.after_capture_hook).clone();
        if let Some(hook) = hook {
            hook();
        }
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn set_before_final_switch_hook(&self, hook: Option<BeforeFinalSwitchHook>) {
        *lock(&self.before_final_switch_hook) = hook;
    }

    #[cfg(any(test, feature = "test-support"))]
    fn invoke_before_final_switch_hook(&self, is_waiter: bool) {
        let hook = lock(&self.before_final_switch_hook).clone();
        if let Some(hook) = hook {
            hook(is_waiter);
        }
    }
}

struct AboutFlightGuard<'a> {
    slot: &'a Slot,
    flight: Arc<AboutFlight>,
    finished: bool,
}

impl AboutFlightGuard<'_> {
    fn clear_slot(&self) {
        let mut state = lock(&self.slot.state);
        if state
            .in_flight
            .as_ref()
            .is_some_and(|cur| Arc::ptr_eq(cur, &self.flight))
        {
            state.in_flight = None;
        }
    }

    fn finish(mut self, result: SharedReply) {
        self.finished = true;
        if result.is_err() {
            self.flight.cancelled.store(true, Ordering::Release);
        }
        self.clear_slot();
        let _ = self.flight.done.send_if_modified(|slot| {
            if slot.is_none() {
                *slot = Some(result);
                true
            } else {
                false
            }
        });
    }
}

impl Drop for AboutFlightGuard<'_> {
    fn drop(&mut self) {
        if !self.finished {
            self.flight.cancelled.store(true, Ordering::Release);
            self.clear_slot();
            let _ = self.flight.done.send_if_modified(|slot| {
                if slot.is_none() {
                    *slot = Some(Err(Fault::Busy));
                    true
                } else {
                    false
                }
            });
        }
    }
}

struct CallContext {
    target: AboutDriveTarget,
    switch_gen: (u64, u64),
    drives_gen_before: u64,
    binding_rev_before: u64,
    drives_revision_before: u64,
    mode: ReadMode,
    deadline: tokio::time::Instant,
}

/// `companion.about_node` (`secret`, main window only): saved and checked
/// local conversations about or linking to one graph node.
pub async fn about_node(
    companion: &Companion,
    input: AboutNodeInput,
) -> Result<AboutNodeVm, Fault> {
    let result = about_node_inner(companion, input).await;
    if let Err(fault) = &result {
        tracing::debug!(fault = fault.word(), "companion: about_node refused");
    }
    result
}

async fn about_node_inner(
    companion: &Companion,
    input: AboutNodeInput,
) -> Result<AboutNodeVm, Fault> {
    let deadline = tokio::time::Instant::now() + DEADLINE;
    // Read authoritative switch OUTSIDE all flight/evidence/listing locks via
    // bounded coalesced `spawn_blocking` (Story 3.4).
    let switch_gen = companion
        .check_switched_on_before_deadline(deadline, Fault::AboutTimeout)
        .await?;
    if companion.neighbours().fenced_reason() == Some(CompanionReason::Off) {
        return Err(Fault::Unavailable(CompanionReason::Off));
    }

    let target = validate_input(input)?;

    let mut invalidated = companion.neighbours().subscribe_invalidated();
    let mut drives_rev_rx = companion.notices().subscribe_drives_revision();

    let ctx = capture_call_context(companion, target, switch_gen, deadline)?;
    recheck_call_valid(companion, &ctx)?;

    let key = FlightKey {
        target: ctx.target.clone(),
        switch_gen: ctx.switch_gen,
        drives_gen: ctx.drives_gen_before,
        binding_rev: ctx.binding_rev_before,
        drives_revision: ctx.drives_revision_before,
        mode: ctx.mode.clone(),
    };
    let now_ms = companion.now_ms();

    let plan = match companion.about_node().acquire(companion, &key, now_ms) {
        Ok(plan) => plan,
        Err(Fault::Busy) if companion.switch_generation() != ctx.switch_gen => {
            let _ = companion
                .check_switched_on_before_deadline(deadline, Fault::AboutTimeout)
                .await?;
            return Err(Fault::Busy);
        }
        Err(fault) => return Err(fault),
    };

    let (reply, is_waiter) = match plan {
        AboutPlan::Lead(flight, permit) => {
            let guard = AboutFlightGuard {
                slot: companion.about_node(),
                flight: Arc::clone(&flight),
                finished: false,
            };
            let result = run_lead(
                companion,
                &ctx,
                &flight,
                permit,
                &mut invalidated,
                &mut drives_rev_rx,
            )
            .await;
            guard.finish(result.clone());
            (result?, false)
        }
        AboutPlan::Wait(rx) => (
            run_wait(companion, &ctx, rx, &mut invalidated, &mut drives_rev_rx).await?,
            true,
        ),
    };

    finalize_about_node(
        companion,
        &ctx,
        &reply,
        is_waiter,
        &mut invalidated,
        &mut drives_rev_rx,
    )
    .await
}

fn capture_call_context(
    companion: &Companion,
    target: AboutDriveTarget,
    switch_gen: (u64, u64),
    deadline: tokio::time::Instant,
) -> Result<CallContext, Fault> {
    let conn_gen = companion.connection_generation();
    let refusal_seq = companion.neighbours().refusal_seq();
    let fenced = companion.neighbours().fenced_reason();
    if fenced == Some(CompanionReason::Off) {
        return Err(Fault::Unavailable(CompanionReason::Off));
    }
    if companion.switch_generation() != switch_gen {
        return Err(Fault::Busy);
    }
    let drives_gen_before = companion.neighbours().drives_gen();
    let binding_rev_before = companion.drives().binding_revision();
    let drives_revision_before = companion.notices().drives_revision();

    let conn_state = *companion.notices().connection().borrow();
    let index_reason = companion.index().reason();
    let probe_env = companion.environment();
    let (is_live, has_as_of, listed_env) = companion.listing(|listing| {
        (
            listing.live(),
            listing.as_of_ms().is_some(),
            listing.environment().to_owned(),
        )
    });

    let live_ready = fenced.is_none()
        && conn_state != Connection::Disconnected
        && index_reason.is_none()
        && is_live
        && has_as_of
        && !listed_env.is_empty()
        && probe_env.as_deref() == Some(listed_env.as_str())
        && companion.connection_generation() == conn_gen
        && companion.neighbours().refusal_seq() == refusal_seq
        && companion.neighbours().fenced_reason().is_none()
        && companion.switch_generation() == switch_gen;

    let mode = if live_ready {
        ReadMode::Connected {
            env: listed_env,
            conn_gen,
            refusal_seq,
        }
    } else {
        ReadMode::SavedOnly { conn_gen }
    };

    Ok(CallContext {
        target,
        switch_gen,
        drives_gen_before,
        binding_rev_before,
        drives_revision_before,
        mode,
        deadline,
    })
}

fn is_live_authority_ready(companion: &Companion, expected_switch_gen: (u64, u64)) -> bool {
    if companion.switch_generation() != expected_switch_gen
        || companion.neighbours().fenced_reason().is_some()
    {
        return false;
    }
    if *companion.notices().connection().borrow() == Connection::Disconnected {
        return false;
    }
    if companion.index().reason().is_some() {
        return false;
    }
    let Some(probe_env) = companion.environment() else {
        return false;
    };
    companion.listing(|listing| {
        listing.live()
            && listing.as_of_ms().is_some()
            && !listing.environment().is_empty()
            && listing.environment() == probe_env
    })
}

fn recheck_call_valid(companion: &Companion, ctx: &CallContext) -> Result<(), Fault> {
    if !companion.has_server() {
        return Err(Fault::Unavailable(CompanionReason::Unavailable));
    }
    let fenced = companion.neighbours().fenced_reason();
    if fenced == Some(CompanionReason::Off) {
        return Err(Fault::Unavailable(CompanionReason::Off));
    }
    if companion.switch_generation() != ctx.switch_gen {
        return Err(Fault::Unavailable(CompanionReason::Off));
    }

    match &ctx.mode {
        ReadMode::Connected {
            env,
            conn_gen,
            refusal_seq,
        } => {
            if let Some(reason) = fenced {
                return Err(Fault::Unavailable(reason));
            }
            if *companion.notices().connection().borrow() == Connection::Disconnected {
                return Err(Fault::Unavailable(CompanionReason::NotConnected));
            }
            if let Some(reason) = companion.index().reason() {
                return Err(Fault::Unavailable(reason));
            }
            if companion.connection_generation() != *conn_gen
                || companion.neighbours().refusal_seq() != *refusal_seq
            {
                let reason = companion
                    .neighbours()
                    .fenced_reason()
                    .or_else(|| companion.index().reason())
                    .unwrap_or(CompanionReason::NotConnected);
                return Err(Fault::Unavailable(reason));
            }
            let listing_ok = companion.listing(|listing| {
                listing.live()
                    && listing.as_of_ms().is_some()
                    && !listing.environment().is_empty()
                    && listing.environment() == env
            });
            if !listing_ok {
                let reason = companion
                    .neighbours()
                    .fenced_reason()
                    .or_else(|| companion.index().reason())
                    .unwrap_or(CompanionReason::NotConnected);
                return Err(Fault::Unavailable(reason));
            }
            if companion.environment().as_deref() != Some(env.as_str()) {
                return Err(Fault::Unavailable(CompanionReason::NotConnected));
            }
        }
        ReadMode::SavedOnly { conn_gen } => {
            if companion.connection_generation() != *conn_gen
                || is_live_authority_ready(companion, ctx.switch_gen)
            {
                return Err(Fault::Busy);
            }
        }
    }

    if companion.neighbours().drives_gen() != ctx.drives_gen_before
        || companion.drives().binding_revision() != ctx.binding_rev_before
        || companion.notices().drives_revision() != ctx.drives_revision_before
    {
        return Err(Fault::Busy);
    }
    Ok(())
}

async fn run_lead(
    companion: &Companion,
    ctx: &CallContext,
    flight: &Arc<AboutFlight>,
    permit: OwnedSemaphorePermit,
    invalidated: &mut watch::Receiver<u64>,
    drives_rev_rx: &mut watch::Receiver<u64>,
) -> SharedReply {
    if tokio::time::Instant::now() >= ctx.deadline {
        flight.cancelled.store(true, Ordering::Release);
        return Err(Fault::AboutTimeout);
    }
    recheck_call_valid(companion, ctx)?;

    // Strict lock ordering: in Connected mode, copy local subject evidence
    // under the neighbours leaf lock and release immediately before touching
    // `listing` -> `index.cached`, and release all locks before blocking work.
    if let ReadMode::Connected { env, conn_gen, .. } = &ctx.mode {
        let snap = companion.neighbours().snapshot_subjects_for_target(
            &ctx.target,
            env,
            *conn_gen,
            ctx.binding_rev_before,
        );
        if !snap.matches.is_empty() {
            let stale: Vec<String> = companion.listing(|listing| {
                if !listing.live() || listing.environment() != env {
                    return Vec::new();
                }
                snap.matches
                    .iter()
                    .filter(|m| {
                        companion
                            .index()
                            .lookup_local_state(listing, &m.thread_id)
                            .is_none_or(|(row, _, from_archive)| {
                                let now = SubjectThreadFreshness::from_record(&row, from_archive);
                                from_archive != m.from_archive || !m.freshness.went_on(&now)
                            })
                    })
                    .map(|m| m.thread_id.clone())
                    .collect()
            });
            companion.neighbours().evict_stale_subjects(env, &stale);
        }
    }

    let drives = companion.drives();
    let target = ctx.target.clone();
    let cancel_flag = Arc::clone(&flight.cancelled);
    let handle = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        let reply = drives.about_node(&target, &cancel_flag);
        drop(_permit);
        reply
    });
    let work = tokio::time::timeout_at(ctx.deadline, companion.until_off(handle));
    tokio::pin!(work);

    let outcome = loop {
        tokio::select! {
            biased;
            changed = invalidated.changed() => {
                if changed.is_err() {
                    flight.cancelled.store(true, Ordering::Release);
                    return Err(recheck_call_valid(companion, ctx).err().unwrap_or(Fault::Busy));
                }
                if let Err(fault) = recheck_call_valid(companion, ctx) {
                    flight.cancelled.store(true, Ordering::Release);
                    return Err(fault);
                }
            }
            changed = drives_rev_rx.changed() => {
                if changed.is_err() {
                    flight.cancelled.store(true, Ordering::Release);
                    return Err(Fault::Busy);
                }
                if let Err(fault) = recheck_call_valid(companion, ctx) {
                    flight.cancelled.store(true, Ordering::Release);
                    return Err(fault);
                }
            }
            res = &mut work => break res,
        }
    };

    match outcome {
        Err(_) => {
            flight.cancelled.store(true, Ordering::Release);
            Err(Fault::AboutTimeout)
        }
        Ok(Err(reason)) => {
            flight.cancelled.store(true, Ordering::Release);
            Err(Fault::Unavailable(reason))
        }
        Ok(Ok(Ok(Ok(reply)))) => {
            recheck_call_valid(companion, ctx)?;
            Ok(reply)
        }
        Ok(Ok(Ok(Err(AboutDriveError::Unavailable)))) => {
            recheck_call_valid(companion, ctx)?;
            Err(Fault::AboutNodeUnavailable)
        }
        Ok(Ok(Ok(Err(AboutDriveError::Stale)))) => {
            recheck_call_valid(companion, ctx)?;
            Err(Fault::Busy)
        }
        Ok(Ok(Ok(Err(AboutDriveError::Cancelled)))) => {
            if tokio::time::Instant::now() >= ctx.deadline {
                return Err(Fault::AboutTimeout);
            }
            recheck_call_valid(companion, ctx)?;
            Err(Fault::Busy)
        }
        Ok(Ok(Err(_))) => {
            flight.cancelled.store(true, Ordering::Release);
            recheck_call_valid(companion, ctx)?;
            Err(Fault::AboutNodeUnavailable)
        }
    }
}

async fn run_wait(
    companion: &Companion,
    ctx: &CallContext,
    mut rx: watch::Receiver<Option<SharedReply>>,
    invalidated: &mut watch::Receiver<u64>,
    drives_rev_rx: &mut watch::Receiver<u64>,
) -> SharedReply {
    let rx_peek = rx.clone();
    let sleep_deadline = tokio::time::sleep_until(ctx.deadline);
    tokio::pin!(sleep_deadline);

    loop {
        let switch_changed = companion.switch_changed();
        if companion.neighbours().fenced_reason() == Some(CompanionReason::Off) {
            return Err(Fault::Unavailable(CompanionReason::Off));
        }
        if companion.switch_generation() != ctx.switch_gen {
            let _ = companion
                .check_switched_on_before_deadline(ctx.deadline, Fault::AboutTimeout)
                .await?;
            return Err(Fault::Busy);
        }
        tokio::select! {
            biased;
            changed = invalidated.changed() => {
                if let Some(Err(fault)) = rx_peek.borrow().clone() {
                    return match fault {
                        Fault::Busy => {
                            recheck_call_valid(companion, ctx)?;
                            Err(Fault::Busy)
                        }
                        other => Err(other),
                    };
                }
                if changed.is_err() {
                    return Err(recheck_call_valid(companion, ctx).err().unwrap_or(Fault::Busy));
                }
                recheck_call_valid(companion, ctx)?;
            }
            changed = drives_rev_rx.changed() => {
                if let Some(Err(fault)) = rx_peek.borrow().clone() {
                    return match fault {
                        Fault::Busy => {
                            recheck_call_valid(companion, ctx)?;
                            Err(Fault::Busy)
                        }
                        other => Err(other),
                    };
                }
                if changed.is_err() {
                    return Err(Fault::Busy);
                }
                recheck_call_valid(companion, ctx)?;
            }
            () = switch_changed => {
                match companion
                    .check_switched_on_before_deadline(ctx.deadline, Fault::AboutTimeout)
                    .await
                {
                    Ok(gen_now) if gen_now == ctx.switch_gen => {}
                    Ok(_) => return Err(Fault::Busy),
                    Err(fault) => return Err(fault),
                }
            }
            () = &mut sleep_deadline => {
                return Err(Fault::AboutTimeout);
            }
            res = async {
                rx.wait_for(Option::is_some)
                    .await
                    .map(|guard| guard.as_ref().cloned())
            } => {
                return match res {
                    Ok(value) => value.unwrap_or(Err(Fault::Busy)),
                    Err(_) => {
                        recheck_call_valid(companion, ctx)?;
                        Err(Fault::Busy)
                    }
                };
            }
        }
    }
}

/// What the listing holds of one local conversation, as an answer shows it.
#[derive(Clone, PartialEq)]
struct LiveRowInfo {
    project_id: String,
    project: Option<ProjectRecord>,
    title: String,
    state: ThreadState,
    needs: Option<ThreadNeeds>,
    updated_at_ms: u64,
    freshness: SubjectThreadFreshness,
    from_archive: bool,
}

impl LiveRowInfo {
    fn from_record(
        row: &ThreadRecord,
        project: Option<ProjectRecord>,
        from_archive: bool,
        now_ms: u64,
    ) -> Self {
        let st = thread_state(row, now_ms, from_archive);
        let needs = (st == ThreadState::NeedsYou)
            .then_some(row.pending)
            .flatten()
            .and_then(needs_of);
        Self {
            project_id: row.project_id.clone(),
            project,
            title: row.title.clone(),
            state: st,
            needs,
            updated_at_ms: row.updated_at_ms,
            freshness: SubjectThreadFreshness::from_record(row, from_archive),
            from_archive,
        }
    }

    fn of(
        companion: &Companion,
        listing: &crate::Listing,
        thread_id: &str,
        now_ms: u64,
    ) -> Option<Self> {
        let (row, project, from_archive) =
            companion.index().lookup_local_state(listing, thread_id)?;
        Some(Self::from_record(&row, project, from_archive, now_ms))
    }
}

/// What became of the rows an answer was read of.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Since {
    Same,
    /// A conversation went on: the answer is true, and no longer the latest.
    WentOn,
    /// One was moved, archived, taken away or put in the way.
    Withdrawn,
}

impl Since {
    fn of(read: Option<&LiveRowInfo>, now: Option<&LiveRowInfo>) -> Self {
        match (read, now) {
            _ if read == now => Self::Same,
            (Some(read), Some(now))
                if read.project == now.project
                    && read.from_archive == now.from_archive
                    && read.freshness.went_on(&now.freshness) =>
            {
                Self::WentOn
            }
            _ => Self::Withdrawn,
        }
    }
}

/// An answer as read of the listing and the evidence at one moment, and what of
/// them it stands on.
struct AboutRead {
    vm: AboutNodeVm,
    live: HashMap<String, LiveRowInfo>,
    live_subjects: HashMap<String, (SubjectThreadFreshness, bool)>,
    /// EVERY local-env saved candidate's observed listing state (`None` if
    /// absent) so a newly listed conflicting (or matching) local row or evicted
    /// project is rejected before publication.
    local_saved: HashMap<String, Option<LiveRowInfo>>,
    subject_mutation_gen: Option<u64>,
}

#[derive(Default)]
struct ConversationGroup {
    live_subject: Option<LiveRowInfo>,
    saved: Vec<AboutDriveCandidate>,
}

struct CancelOnDrop(Arc<AtomicBool>);

impl Drop for CancelOnDrop {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Release);
    }
}

/// Recipient-side drive source freshness check (Story 3.4): acquires the
/// single owned blocking permit cooperatively within `ctx.deadline`, reads
/// `Drives::neighbours_stamp`, and requires it to still match `expected_stamp`
/// so an incoming-edge or replica mutation after the scan (even without a
/// `drives_revision` bump) rejects stale evidence for BOTH leader and joined
/// waiters independently.
async fn verify_recipient_drive_stamp(
    companion: &Companion,
    ctx: &CallContext,
    expected_stamp: &str,
    invalidated: &mut watch::Receiver<u64>,
    drives_rev_rx: &mut watch::Receiver<u64>,
) -> Result<(), Fault> {
    if tokio::time::Instant::now() >= ctx.deadline {
        return Err(Fault::AboutTimeout);
    }
    recheck_call_valid(companion, ctx)?;

    let permit = {
        let acquire_fut = tokio::time::timeout_at(
            ctx.deadline,
            companion
                .until_off(Arc::clone(&companion.about_node().blocking_permit).acquire_owned()),
        );
        tokio::pin!(acquire_fut);
        loop {
            tokio::select! {
                biased;
                changed = invalidated.changed() => {
                    if changed.is_err() {
                        return Err(recheck_call_valid(companion, ctx).err().unwrap_or(Fault::Busy));
                    }
                    recheck_call_valid(companion, ctx)?;
                }
                changed = drives_rev_rx.changed() => {
                    if changed.is_err() {
                        return Err(Fault::Busy);
                    }
                    recheck_call_valid(companion, ctx)?;
                }
                res = &mut acquire_fut => {
                    break match res {
                        Err(_) => return Err(Fault::AboutTimeout),
                        Ok(Err(reason)) => return Err(Fault::Unavailable(reason)),
                        Ok(Ok(Ok(permit))) => permit,
                        Ok(Ok(Err(_))) => return Err(Fault::Busy),
                    };
                }
            }
        }
    };

    if tokio::time::Instant::now() >= ctx.deadline {
        drop(permit);
        return Err(Fault::AboutTimeout);
    }
    recheck_call_valid(companion, ctx)?;

    let cancel_flag = Arc::new(AtomicBool::new(false));
    let _cancel_guard = CancelOnDrop(Arc::clone(&cancel_flag));
    let drives = companion.drives();
    let worker_cancel = Arc::clone(&cancel_flag);
    let handle = tokio::task::spawn_blocking(move || {
        let _permit = permit;
        let stamp = drives.neighbours_stamp(&worker_cancel);
        drop(_permit);
        stamp
    });
    let work = tokio::time::timeout_at(ctx.deadline, companion.until_off(handle));
    tokio::pin!(work);

    let outcome = loop {
        tokio::select! {
            biased;
            changed = invalidated.changed() => {
                if changed.is_err() {
                    cancel_flag.store(true, Ordering::Release);
                    return Err(recheck_call_valid(companion, ctx).err().unwrap_or(Fault::Busy));
                }
                if let Err(fault) = recheck_call_valid(companion, ctx) {
                    cancel_flag.store(true, Ordering::Release);
                    return Err(fault);
                }
            }
            changed = drives_rev_rx.changed() => {
                if changed.is_err() {
                    cancel_flag.store(true, Ordering::Release);
                    return Err(Fault::Busy);
                }
                if let Err(fault) = recheck_call_valid(companion, ctx) {
                    cancel_flag.store(true, Ordering::Release);
                    return Err(fault);
                }
            }
            res = &mut work => break res,
        }
    };

    match outcome {
        Err(_) => {
            cancel_flag.store(true, Ordering::Release);
            Err(Fault::AboutTimeout)
        }
        Ok(Err(reason)) => {
            cancel_flag.store(true, Ordering::Release);
            Err(Fault::Unavailable(reason))
        }
        Ok(Ok(Ok(Some(fresh_stamp)))) => {
            recheck_call_valid(companion, ctx)?;
            if fresh_stamp != expected_stamp {
                return Err(Fault::Busy);
            }
            Ok(())
        }
        Ok(Ok(Ok(None))) => {
            if tokio::time::Instant::now() >= ctx.deadline {
                return Err(Fault::AboutTimeout);
            }
            recheck_call_valid(companion, ctx)?;
            Err(Fault::Busy)
        }
        Ok(Ok(Err(_))) => {
            cancel_flag.store(true, Ordering::Release);
            recheck_call_valid(companion, ctx)?;
            Err(Fault::Busy)
        }
    }
}

/// Read the answer of `reply`, the listing and the local evidence as they are
/// now, without waiting for anything.
fn read_about_rows(
    companion: &Companion,
    ctx: &CallContext,
    reply: &AboutDriveReply,
) -> Result<AboutRead, Fault> {
    let mut partial = reply.partial;
    let now_ms = companion.now_ms();

    let mut live_subjects: HashMap<String, LiveRowInfo> = HashMap::new();
    let mut live_by_thread: HashMap<String, LiveRowInfo> = HashMap::new();
    let mut local_saved_checked: HashMap<String, Option<LiveRowInfo>> = HashMap::new();
    let shelf_rev: u64;
    let mut subject_mutation_gen: Option<u64> = None;

    match &ctx.mode {
        ReadMode::Connected { env, conn_gen, .. } => {
            // 1. Capture shelf revision BEFORE evidence capture: rows that move
            //    from here on are told apart by it before publication.
            shelf_rev = companion.notices().revision();

            // 2. Copy local subject evidence and `subject_mutation_gen` under
            //    the neighbours leaf lock and release IMMEDIATELY before
            //    locking `listing`.
            let subject_snap = companion.neighbours().snapshot_subjects_for_target(
                &ctx.target,
                env,
                *conn_gen,
                ctx.binding_rev_before,
            );
            if subject_snap.partial {
                partial = true;
            }

            // 3. Lock `listing` -> `index.cached` to validate subject matches
            //    and independently look up current local rows for ALL local-env
            //    saved candidates (recording both present and absent rows!).
            let mut stale_threads = Vec::new();
            let listed_ok = companion.listing(|listing| {
                if !listing.live() || listing.as_of_ms().is_none() || listing.environment() != env {
                    return false;
                }
                for m in &subject_snap.matches {
                    if m.environment_id != *env {
                        stale_threads.push(m.thread_id.clone());
                        continue;
                    }
                    match LiveRowInfo::of(companion, listing, &m.thread_id, now_ms) {
                        Some(info)
                            if info.from_archive == m.from_archive
                                && m.freshness.went_on(&info.freshness) =>
                        {
                            live_by_thread.insert(m.thread_id.clone(), info.clone());
                            live_subjects.insert(m.thread_id.clone(), info);
                        }
                        _ => {
                            stale_threads.push(m.thread_id.clone());
                        }
                    }
                }
                for cand in &reply.candidates {
                    if cand.environment_id == *env
                        && !local_saved_checked.contains_key(&cand.thread_id)
                    {
                        let info = live_by_thread.get(&cand.thread_id).cloned().or_else(|| {
                            LiveRowInfo::of(companion, listing, &cand.thread_id, now_ms)
                        });
                        if let Some(info) = &info {
                            live_by_thread.insert(cand.thread_id.clone(), info.clone());
                        }
                        local_saved_checked.insert(cand.thread_id.clone(), info);
                    }
                }
                true
            });
            if !listed_ok {
                let reason = companion
                    .neighbours()
                    .fenced_reason()
                    .or_else(|| companion.index().reason())
                    .unwrap_or(CompanionReason::NotConnected);
                return Err(Fault::Unavailable(reason));
            }

            // 4. Evict any stale subjects discovered above AFTER releasing
            //    `listing`, confirming `subject_mutation_gen` has not moved
            //    concurrently.
            let gen_after_evict = companion.neighbours().evict_stale_subjects_checked(
                env,
                &stale_threads,
                subject_snap.mutation_gen,
            )?;
            subject_mutation_gen = Some(gen_after_evict);
        }
        ReadMode::SavedOnly { .. } => {
            shelf_rev = companion.notices().revision();
        }
    }

    #[cfg(test)]
    companion.about_node().invoke_after_capture_hook();

    // Determine self-exclusion pair from `reply.target_saved`.
    let excluded_self: Option<(String, String)> = reply.target_saved.as_ref().and_then(|saved| {
        let valid = valid_env_id(&saved.environment_id)
            && valid_entity_id(&saved.project_id)
            && valid_entity_id(&saved.thread_id)
            && !is_redacted(companion, &saved.environment_id)
            && !is_redacted(companion, &saved.project_id)
            && !is_redacted(companion, &saved.thread_id);
        if !valid {
            partial = true;
        }
        let env = saved.environment_id.trim();
        let tid = saved.thread_id.trim();
        (!env.is_empty() && !tid.is_empty()).then(|| (env.to_owned(), tid.to_owned()))
    });

    let is_excluded_self = |env: &str, tid: &str| {
        excluded_self
            .as_ref()
            .is_some_and(|(self_env, self_tid)| self_env == env && self_tid == tid)
    };

    // Group saved candidates and live subject evidence by tuple
    // `(environment_id, thread_id)` (never concatenated strings).
    let mut groups: BTreeMap<(String, String), ConversationGroup> = BTreeMap::new();

    for cand in &reply.candidates {
        if !valid_saved_candidate(companion, cand) {
            partial = true;
            continue;
        }
        if is_excluded_self(&cand.environment_id, &cand.thread_id) {
            continue;
        }
        groups
            .entry((cand.environment_id.clone(), cand.thread_id.clone()))
            .or_default()
            .saved
            .push(cand.clone());
    }

    if let ReadMode::Connected { env, .. } = &ctx.mode {
        if valid_env_id(env) && !is_redacted(companion, env) {
            for (tid, info) in live_subjects {
                if !valid_entity_id(&tid)
                    || !valid_entity_id(&info.project_id)
                    || is_redacted(companion, &tid)
                    || is_redacted(companion, &info.project_id)
                {
                    partial = true;
                    continue;
                }
                if is_excluded_self(env, &tid) {
                    continue;
                }
                groups.entry((env.clone(), tid)).or_default().live_subject = Some(info);
            }
        }
    }

    let local_env = match &ctx.mode {
        ReadMode::Connected { env, .. } => Some(env.as_str()),
        ReadMode::SavedOnly { .. } => None,
    };

    let mut rows: Vec<AboutRowVm> = Vec::with_capacity(groups.len());
    let mut live_checked: HashMap<String, LiveRowInfo> = HashMap::new();
    let mut live_subject_checked: HashMap<String, (SubjectThreadFreshness, bool)> = HashMap::new();

    for ((env_id, thread_id), group) in groups {
        let local_live_row = (local_env == Some(env_id.as_str()))
            .then(|| live_by_thread.get(&thread_id))
            .flatten()
            .filter(|info| {
                valid_entity_id(&info.project_id) && !is_redacted(companion, &info.project_id)
            });

        // Validate saved candidates' project_id consistency.
        let saved_projects: HashSet<&str> =
            group.saved.iter().map(|c| c.project_id.as_str()).collect();
        let saved_project_conflict = saved_projects.len() > 1;
        let single_saved_project = (saved_projects.len() == 1)
            .then(|| saved_projects.into_iter().next())
            .flatten();

        let live_saved_conflict = match (single_saved_project, local_live_row) {
            (Some(saved_proj), Some(live_info)) => live_info.project_id != saved_proj,
            _ => false,
        };

        if saved_project_conflict || live_saved_conflict {
            partial = true;
            // A conflict cannot attach a saved file to a live thread: keep
            // independently proven live evidence only.
            if let Some(live_info) = group.live_subject {
                let title = clean_title(companion, &live_info.title);
                live_checked.insert(thread_id.clone(), live_info.clone());
                live_subject_checked.insert(
                    thread_id.clone(),
                    (live_info.freshness.clone(), live_info.from_archive),
                );
                rows.push(AboutRowVm {
                    environment_id: env_id,
                    project_id: live_info.project_id,
                    thread_id,
                    title,
                    relation: AboutRelation::About,
                    saved_node_id: None,
                    live: Some(AboutLiveVm {
                        state: live_info.state,
                        needs: live_info.needs,
                        updated_at_ms: live_info.updated_at_ms,
                    }),
                });
            }
            continue;
        }

        // No project conflict: resolve consistent project_id, coalesced saved
        // destination, relation, and live enrichment.
        let (saved_node_id, saved_title, saved_relation, saved_ambiguous) =
            coalesce_saved_candidates(&group.saved);
        if saved_ambiguous {
            partial = true;
        }

        let relation =
            if group.live_subject.is_some() || saved_relation == Some(AboutDriveRelation::About) {
                AboutRelation::About
            } else {
                AboutRelation::LinksHere
            };

        let live_info = group.live_subject.as_ref().or(local_live_row);
        let project_id = match (live_info, single_saved_project) {
            (Some(live), _) => live.project_id.clone(),
            (None, Some(proj)) => proj.to_owned(),
            (None, None) => {
                partial = true;
                continue;
            }
        };

        // Omit any row with neither a verified live destination nor a unique
        // saved destination, marking partial.
        if live_info.is_none() && saved_node_id.is_none() {
            partial = true;
            continue;
        }

        let raw_title = match (live_info, saved_title) {
            (Some(live), _) => live.title.as_str(),
            (None, Some(title)) => title,
            (None, None) => "",
        };
        let title = clean_title(companion, raw_title);

        if let Some(subj_live) = &group.live_subject {
            live_subject_checked.insert(
                thread_id.clone(),
                (subj_live.freshness.clone(), subj_live.from_archive),
            );
        }

        let live = live_info.map(|info| {
            live_checked.insert(thread_id.clone(), info.clone());
            AboutLiveVm {
                state: info.state,
                needs: info.needs,
                updated_at_ms: info.updated_at_ms,
            }
        });

        rows.push(AboutRowVm {
            environment_id: env_id,
            project_id,
            thread_id,
            title,
            relation,
            saved_node_id,
            live,
        });
    }

    rows.sort_by(|a, b| sort_key(a).cmp(&sort_key(b)));

    if rows.len() > MAX_ROWS {
        rows.truncate(MAX_ROWS);
        partial = true;
    }

    let mut vm = AboutNodeVm {
        rows,
        partial,
        revision: shelf_rev,
        drives_revision: ctx.drives_revision_before,
    };
    enforce_encoded_ceiling(&mut vm);
    Ok(AboutRead {
        vm,
        live: live_checked,
        live_subjects: live_subject_checked,
        local_saved: local_saved_checked,
        subject_mutation_gen,
    })
}

async fn finalize_about_node(
    companion: &Companion,
    ctx: &CallContext,
    reply: &AboutDriveReply,
    #[cfg_attr(not(test), allow(unused_variables))] is_waiter: bool,
    invalidated: &mut watch::Receiver<u64>,
    drives_rev_rx: &mut watch::Receiver<u64>,
) -> Result<AboutNodeVm, Fault> {
    if tokio::time::Instant::now() >= ctx.deadline {
        return Err(Fault::AboutTimeout);
    }
    recheck_call_valid(companion, ctx)?;
    let mut read = read_about_rows(companion, ctx, reply)?;

    // Complete ALL awaited work BEFORE the final synchronous validation so
    // ZERO `.await` points stand between the final evidence/authority checks
    // and returning `Ok(vm)` for EVERY recipient (both leader and coalesced
    // waiters, Story 3.4):
    // 1. Recipient-side drive source freshness check (`reply.stamp` vs fresh
    //    `neighbours_stamp`), catching edge-only or replica changes after scan.
    verify_recipient_drive_stamp(companion, ctx, &reply.stamp, invalidated, drives_rev_rx).await?;

    // 2. Final authoritative switch check OUTSIDE all locks, verifying
    //    `switch_generation()` both BEFORE and AFTER the awaited settings read.
    #[cfg(any(test, feature = "test-support"))]
    companion
        .about_node()
        .invoke_before_final_switch_hook(is_waiter);

    //    From here on, all of it again whenever somebody else holds the source
    //    for a moment: who only reads it changes nothing, and none of the checks
    //    below counts after a wait. The stamp above, which reads the disk, is
    //    not taken again: a drive changed there meanwhile is told by the watcher.
    //    And again when a conversation only went on: the answer is then read
    //    anew after the waits, so it says how each conversation stands now.
    let mut held_waits = SourceLook::HELD_WAITS.iter();
    let mut rereads = 0..ROW_REREADS;
    let mut went_on = false;
    loop {
        if companion.switch_generation() != ctx.switch_gen {
            let _ = companion
                .check_switched_on_before_deadline(ctx.deadline, Fault::AboutTimeout)
                .await?;
            return Err(Fault::Busy);
        }
        let final_switch_gen = companion
            .check_switched_on_before_deadline(ctx.deadline, Fault::AboutTimeout)
            .await?;
        if final_switch_gen != ctx.switch_gen || companion.switch_generation() != ctx.switch_gen {
            return Err(Fault::Busy);
        }

        // --- ZERO `.await` points on the `Ok(vm)` publication path below ---

        // 3. Synchronous deadline, authority, opaque in-memory source freshness,
        //    shelf revision, listing rows, projects, and saved-pair conflict
        //    validation under `listing` -> `index.cached`, bracketed by `shelf_rev`
        //    and released BEFORE leaf lock. Source freshness is evaluated strictly
        //    OUTSIDE listing and leaf locks.
        if tokio::time::Instant::now() >= ctx.deadline {
            return Err(Fault::AboutTimeout);
        }
        recheck_call_valid(companion, ctx)?;
        match reply.source_freshness.as_ref().map(|source| source.look()) {
            None | Some(SourceLook::Fresh) => {}
            Some(SourceLook::Changed) => return Err(Fault::Busy),
            Some(SourceLook::Held) => {
                let wait = held_waits.next().ok_or(Fault::Busy)?;
                tokio::time::sleep(*wait).await;
                continue;
            }
        }
        if went_on {
            rereads.next().ok_or(Fault::Busy)?;
            read = read_about_rows(companion, ctx, reply)?;
        }

        let mut since = Since::Same;
        let mut live_subject_checks: Vec<(String, SubjectThreadFreshness, bool)> = Vec::new();
        if let ReadMode::Connected { env, .. } = &ctx.mode {
            for row in &read.vm.rows {
                if let Some((freshness, from_archive)) = read.live_subjects.get(&row.thread_id) {
                    live_subject_checks.push((
                        row.thread_id.clone(),
                        freshness.clone(),
                        *from_archive,
                    ));
                }
            }
            let now_ms = companion.now_ms();
            let rows_since = companion.listing(|listing| {
                if !listing.live() || listing.as_of_ms().is_none() || listing.environment() != env {
                    return None;
                }
                let now = |tid: &str| LiveRowInfo::of(companion, listing, tid, now_ms);
                let shown = read
                    .vm
                    .rows
                    .iter()
                    .filter(|row| row.live.is_some())
                    .map(|row| {
                        let tid = row.thread_id.as_str();
                        match read.live.get(tid) {
                            Some(info) => Since::of(Some(info), now(tid).as_ref()),
                            None => Since::Withdrawn,
                        }
                    });
                // Validate saved-pair conflict decisions for EVERY local-env saved
                // candidate (including previously saved-only rows with no local
                // listing row at capture time).
                let saved = read
                    .local_saved
                    .iter()
                    .map(|(tid, info)| Since::of(info.as_ref(), now(tid).as_ref()));
                shown.chain(saved).max().or(Some(Since::Same))
            });
            match rows_since {
                None => {
                    let reason = companion
                        .neighbours()
                        .fenced_reason()
                        .or_else(|| companion.index().reason())
                        .unwrap_or(CompanionReason::NotConnected);
                    return Err(Fault::Unavailable(reason));
                }
                Some(Since::Withdrawn) => return Err(Fault::Busy),
                Some(rows) => since = rows,
            }
        }

        // 4. Strict leaf-lock check LAST (never acquires `listing` or `index`,
        //    never awaits, never calls SQLite `switched_on()`): verifies
        //    `conn_gen`, `refusal_seq`, `drives_gen`, `binding_rev`,
        //    `drives_revision`, `switch_gen`, `subject_mutation_gen`, and live
        //    subject membership.
        let connected_check = match (&ctx.mode, read.subject_mutation_gen) {
            (
                ReadMode::Connected {
                    env, refusal_seq, ..
                },
                Some(mut_gen),
            ) => Some(AboutLeafConnectedCheck {
                target: &ctx.target,
                env,
                refusal_seq: *refusal_seq,
                subject_mutation_gen: mut_gen,
                live_subject_checks: &live_subject_checks,
            }),
            _ => None,
        };
        let leaf_res = companion.neighbours().verify_about_leaf(
            companion,
            ctx.switch_gen,
            ctx.mode.conn_gen(),
            ctx.drives_gen_before,
            ctx.binding_rev_before,
            ctx.drives_revision_before,
            connected_check,
        );
        if let Err(fault) = leaf_res {
            if fault == Fault::Busy && companion.switch_generation() != ctx.switch_gen {
                let _ = companion
                    .check_switched_on_before_deadline(ctx.deadline, Fault::AboutTimeout)
                    .await?;
            }
            return Err(fault);
        }

        // 5. Final synchronous post-leaf switch generation, connection, shelf
        //    revision, opaque in-memory source freshness (strictly OUTSIDE listing
        //    and leaf locks), and deadline guards immediately before returning `Ok(vm)`.
        if companion.switch_generation() != ctx.switch_gen {
            let _ = companion
                .check_switched_on_before_deadline(ctx.deadline, Fault::AboutTimeout)
                .await?;
            return Err(Fault::Busy);
        }
        if matches!(ctx.mode, ReadMode::Connected { .. })
            && *companion.notices().connection().borrow() == Connection::Disconnected
        {
            return Err(Fault::Unavailable(CompanionReason::NotConnected));
        }
        // No evidence was taken back, and still the list moved: a conversation
        // went on, or one that is not in this answer did.
        went_on = since != Since::Same || companion.notices().revision() != read.vm.revision;
        if went_on {
            continue;
        }
        match reply.source_freshness.as_ref().map(|source| source.look()) {
            None | Some(SourceLook::Fresh) => {}
            Some(SourceLook::Changed) => return Err(Fault::Busy),
            Some(SourceLook::Held) => {
                let wait = held_waits.next().ok_or(Fault::Busy)?;
                tokio::time::sleep(*wait).await;
                continue;
            }
        }
        if tokio::time::Instant::now() >= ctx.deadline {
            return Err(Fault::AboutTimeout);
        }

        return Ok(read.vm);
    }
}

/// Deduplicate saved candidates by `(drive_id, saved_node_id)` and coalesce
/// sequential distinct parts on one drive: prefer `part == Some(1)` when
/// verified among distinct parts on one drive, else the single referencing
/// part. Multiple ambiguous copies yield `saved_node_id = None` and
/// `ambiguous = true` (never guessing a file).
fn coalesce_saved_candidates(
    candidates: &[AboutDriveCandidate],
) -> (
    Option<String>,
    Option<&str>,
    Option<AboutDriveRelation>,
    bool,
) {
    if candidates.is_empty() {
        return (None, None, None, false);
    }

    struct UniqueFile<'a> {
        saved_node_id: &'a str,
        drive_id: &'a str,
        title: &'a str,
        part: Option<u32>,
        relation: AboutDriveRelation,
    }

    let mut by_file: BTreeMap<(&str, &str), UniqueFile<'_>> = BTreeMap::new();
    let mut ambiguous = false;
    let mut overall_relation: Option<AboutDriveRelation> = None;

    for cand in candidates {
        overall_relation = match (overall_relation, cand.relation) {
            (Some(AboutDriveRelation::About), _) | (_, AboutDriveRelation::About) => {
                Some(AboutDriveRelation::About)
            }
            _ => Some(AboutDriveRelation::LinksHere),
        };
        let key = (cand.drive_id.as_str(), cand.saved_node_id.as_str());
        match by_file.get_mut(&key) {
            Some(existing) => {
                if existing.part != cand.part {
                    ambiguous = true;
                }
                if cand.relation == AboutDriveRelation::About {
                    existing.relation = AboutDriveRelation::About;
                }
            }
            None => {
                by_file.insert(
                    key,
                    UniqueFile {
                        saved_node_id: cand.saved_node_id.as_str(),
                        drive_id: cand.drive_id.as_str(),
                        title: cand.title.as_str(),
                        part: cand.part,
                        relation: cand.relation,
                    },
                );
            }
        }
    }

    let files: Vec<UniqueFile<'_>> = by_file.into_values().collect();
    if ambiguous {
        return (None, None, overall_relation, true);
    }
    if files.len() == 1 {
        let only = &files[0];
        return (
            Some(only.saved_node_id.to_owned()),
            Some(only.title),
            overall_relation,
            false,
        );
    }

    // Multiple distinct saved files: must all live on ONE drive, each carrying
    // a distinct valid part >= 1 forming a CONTIGUOUS sequential series
    // `1..=files.len()` (e.g. `[1, 2]` -> pick part 1; gapped `[1, 3]` is
    // ambiguous because part 2 is unverified).
    let first_drive = files[0].drive_id;
    let same_drive = files.iter().all(|f| f.drive_id == first_drive);
    if !same_drive {
        return (None, None, overall_relation, true);
    }

    let Ok(expected_len) = u32::try_from(files.len()) else {
        return (None, None, overall_relation, true);
    };
    let mut seen_parts: HashSet<u32> = HashSet::with_capacity(files.len());
    let mut part_one: Option<&UniqueFile<'_>> = None;
    for file in &files {
        let Some(p) = file.part.filter(|p| *p >= 1) else {
            return (None, None, overall_relation, true);
        };
        if !seen_parts.insert(p) {
            return (None, None, overall_relation, true);
        }
        if p == 1 {
            part_one = Some(file);
        }
    }
    let contiguous = (1..=expected_len).all(|expected| seen_parts.contains(&expected));
    if !contiguous {
        return (None, None, overall_relation, true);
    }

    match part_one {
        Some(first) => (
            Some(first.saved_node_id.to_owned()),
            Some(first.title),
            overall_relation,
            false,
        ),
        None => (None, None, overall_relation, true),
    }
}

fn sort_key(row: &AboutRowVm) -> (u8, u8, Reverse<u64>, &str, &str, &str, Option<&str>) {
    let rel_rank = match row.relation {
        AboutRelation::About => 0,
        AboutRelation::LinksHere => 1,
    };
    let status_rank = match row.live {
        Some(live) if live.state == ThreadState::NeedsYou => 0,
        Some(live) if live.state == ThreadState::Working => 1,
        Some(_) => 2,
        None => 3,
    };
    let updated = row.live.map_or(0, |live| live.updated_at_ms);
    (
        rel_rank,
        status_rank,
        Reverse(updated),
        row.environment_id.as_str(),
        row.project_id.as_str(),
        row.thread_id.as_str(),
        row.saved_node_id.as_deref(),
    )
}

fn validate_input(input: AboutNodeInput) -> Result<AboutDriveTarget, Fault> {
    if input.server.is_empty()
        || input.server.len() > ABOUT_SUBJECT_MAX_BYTES
        || input
            .server
            .chars()
            .any(|c| c.is_control() || c.is_whitespace() || is_forbidden_invisible(c))
    {
        return Err(Fault::Invalid {
            field: "server",
            detail: "must be a valid server identifier".to_owned(),
        });
    }
    if !keeper_files_api::agent_write::is_domain_name(&input.domain) {
        return Err(Fault::Invalid {
            field: "domain",
            detail: "must be a valid domain name".to_owned(),
        });
    }
    if !keeper_graph_protocol::is_ulid(&input.node_id)
        || !is_valid_subject_node_id(&input.node_id)
        || input.node_id.chars().any(char::is_whitespace)
    {
        return Err(Fault::Invalid {
            field: "nodeId",
            detail: "must be a valid graph node identifier".to_owned(),
        });
    }
    let link = keeper_link_api::node_link(&input.domain, &input.node_id);
    let round_tripped = !is_forbidden_subject_escape(&link)
        && link.len() <= ABOUT_SUBJECT_MAX_BYTES
        && matches!(
            keeper_link_api::parse(&link),
            Ok(Link::Resource(Resource::Node { domain, node }))
                if domain == input.domain && node == input.node_id
        );
    if !round_tripped {
        return Err(Fault::Invalid {
            field: "nodeId",
            detail: "must be a valid graph node identifier".to_owned(),
        });
    }
    Ok(AboutDriveTarget {
        server: input.server,
        domain: input.domain,
        node_id: input.node_id,
    })
}

fn is_forbidden_invisible(c: char) -> bool {
    matches!(
        c,
        '\u{00ad}'
            | '\u{034f}'
            | '\u{061c}'
            | '\u{115f}'..='\u{1160}'
            | '\u{17b4}'..='\u{17b5}'
            | '\u{180b}'..='\u{180f}'
            | '\u{200b}'..='\u{200f}'
            | '\u{2028}'..='\u{202e}'
            | '\u{2060}'..='\u{206f}'
            | '\u{2800}'
            | '\u{3164}'
            | '\u{fe00}'..='\u{fe0f}'
            | '\u{feff}'
            | '\u{ffa0}'
            | '\u{fff0}'..='\u{fffb}'
            | '\u{1bca0}'..='\u{1bca3}'
            | '\u{1d173}'..='\u{1d17a}'
            | '\u{e0000}'..='\u{e0fff}'
    )
}

/// Environment ID follows `plain_id` (128 ASCII bytes: alnum, `-`, `_`, `.`,
/// neither `.` nor `..`).
fn valid_env_id(id: &str) -> bool {
    !matches!(id, "" | "." | "..")
        && id.len() <= MAX_ENV_ID_BYTES
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

/// Project and thread IDs: non-empty, trimmed, control-free, neither `.` nor
/// `..`, at most 512 Unicode scalars, preserving punctuation and project
/// slashes.
fn valid_entity_id(id: &str) -> bool {
    !id.is_empty()
        && id.trim() == id
        && !matches!(id, "." | "..")
        && id.chars().count() <= MAX_ENTITY_ID_CHARS
        && !id.chars().any(char::is_control)
}

fn valid_saved_candidate(companion: &Companion, cand: &AboutDriveCandidate) -> bool {
    valid_env_id(&cand.environment_id)
        && valid_entity_id(&cand.project_id)
        && valid_entity_id(&cand.thread_id)
        && is_valid_subject_node_id(&cand.saved_node_id)
        && !cand.saved_node_id.chars().any(char::is_whitespace)
        && !cand.drive_id.is_empty()
        && cand.drive_id.trim() == cand.drive_id
        && !cand.drive_id.chars().any(char::is_control)
        && cand.part.is_none_or(|p| p >= 1)
        && !is_redacted(companion, &cand.environment_id)
        && !is_redacted(companion, &cand.project_id)
        && !is_redacted(companion, &cand.thread_id)
        && !is_redacted(companion, &cand.saved_node_id)
        && !is_redacted(companion, &cand.drive_id)
}

fn is_redacted(companion: &Companion, value: &str) -> bool {
    let redacted = companion.redact(value);
    redacted.count > 0 || redacted.text != value
}

fn clean_title(companion: &Companion, raw: &str) -> String {
    let normalized = render::normal(raw);
    let cleaned = companion.clean(&normalized);
    let plain = render::plain(&cleaned);
    if plain.chars().count() <= MAX_TITLE_CHARS {
        return plain;
    }
    let cut: String = plain.chars().take(MAX_TITLE_CHARS - 1).collect();
    format!("{}…", cut.trim_end())
}

fn enforce_encoded_ceiling(vm: &mut AboutNodeVm) {
    let fits = |vm: &AboutNodeVm| matches!(serde_json::to_vec(vm), Ok(bytes) if bytes.len() <= MAX_ENCODED_BYTES);
    if fits(vm) {
        return;
    }
    vm.partial = true;
    while !fits(vm) {
        if vm.rows.pop().is_none() {
            break;
        }
    }
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::panic)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Arc;
    use std::time::Duration;

    use keeper_companion_api::{
        AboutNodeInput, AboutRelation, CompanionReason, NeighboursInput, ThreadNeeds, ThreadState,
    };
    use keeper_ports::companion::{
        AboutDriveCandidate, AboutDriveError, AboutDriveRelation, AboutDriveReply,
        AboutDriveTarget, AboutSavedSelf, AboutSourceFreshness, AboutSubjectLink, DriveError,
        DriveFacts, Drives, NeighbourFacts, Pending, ProjectRecord, SessionFile, Snapshot,
        SourceLook, ThreadRecord,
    };
    use keeper_testkit::companion::{
        FakeClock, FakeCompanionServer, FakeSwitch, MemoryHistory, Script, ENVIRONMENT,
    };

    use super::*;
    use crate::bench::{settle, soon, Bench, Planted};
    use crate::{connect, neighbours, Lent};

    const SERVER: &str = "https://hq.example";
    const DOMAIN: &str = "work";
    const NODE_ID: &str = "01JN0000000000000000000001";
    const OTHER_NODE_ID: &str = "01JN0000000000000000000002";
    const MISSING_NODE_ID: &str = "01JN0000000000000000000099";

    fn target() -> AboutDriveTarget {
        AboutDriveTarget {
            server: SERVER.to_owned(),
            domain: DOMAIN.to_owned(),
            node_id: NODE_ID.to_owned(),
        }
    }

    fn input(server: &str, domain: &str, node_id: &str) -> AboutNodeInput {
        AboutNodeInput {
            server: server.to_owned(),
            domain: domain.to_owned(),
            node_id: node_id.to_owned(),
        }
    }

    fn valid_input() -> AboutNodeInput {
        input(SERVER, DOMAIN, NODE_ID)
    }

    fn project(id: &str) -> ProjectRecord {
        ProjectRecord {
            id: id.to_owned(),
            title: format!("Project {id}"),
            workspace_root: Some("/drives/work/repo".to_owned()),
            pinned_at_ms: None,
            archived: false,
        }
    }

    fn thread(id: &str, project_id: &str, updated_at_ms: u64) -> ThreadRecord {
        ThreadRecord {
            id: id.to_owned(),
            project_id: project_id.to_owned(),
            title: format!("Live {id}"),
            updated_at_ms,
            ..ThreadRecord::default()
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn saved_cand(
        saved_node_id: &str,
        drive_id: &str,
        env: &str,
        proj: &str,
        tid: &str,
        title: &str,
        part: Option<u32>,
        relation: AboutDriveRelation,
    ) -> AboutDriveCandidate {
        AboutDriveCandidate {
            saved_node_id: saved_node_id.to_owned(),
            drive_id: drive_id.to_owned(),
            environment_id: env.to_owned(),
            project_id: proj.to_owned(),
            thread_id: tid.to_owned(),
            title: title.to_owned(),
            part,
            relation,
        }
    }

    async fn connected_bench(script: Script, secrets: Vec<&str>) -> Bench {
        let planted: Vec<String> = secrets.into_iter().map(str::to_owned).collect();
        let bench = Bench::redacting(script, Arc::new(Planted(planted)));
        bench.clock.set(100_000);
        bench.companion.probe().await.expect("probe");
        let snapshot = {
            let mut snap = Snapshot {
                environment_id: ENVIRONMENT.to_owned(),
                sequence: 1,
                ..Snapshot::default()
            };
            bench.fake.script(|s| {
                snap.projects = s.projects.clone();
                snap.threads = s.threads.clone();
                snap.older_settled = u32::try_from(s.older_settled.len()).unwrap_or(0);
            });
            snap
        };
        bench.companion.listing(|listing| {
            listing.replace(snapshot, 100_000);
            listing.set_live(true, 100_000);
        });
        bench.drives.set_neighbours_stamp("stamp-1");
        bench
    }

    #[tokio::test]
    async fn validates_inputs_without_echoing_and_makes_zero_drive_or_t3_calls() {
        let bench = connected_bench(Script::connected(), Vec::new()).await;

        let bad_cases = [
            (input("", DOMAIN, NODE_ID), "server"),
            (input("https://hq example", DOMAIN, NODE_ID), "server"),
            (input("https://hq\n.example", DOMAIN, NODE_ID), "server"),
            (
                input(&"s".repeat(ABOUT_SUBJECT_MAX_BYTES + 1), DOMAIN, NODE_ID),
                "server",
            ),
            (input(SERVER, "", NODE_ID), "domain"),
            (input(SERVER, "Work", NODE_ID), "domain"),
            (input(SERVER, "ab", NODE_ID), "domain"),
            (input(SERVER, "work/bad", NODE_ID), "domain"),
            (input(SERVER, DOMAIN, ""), "nodeId"),
            (input(SERVER, DOMAIN, "abc"), "nodeId"),
            (
                input(SERVER, DOMAIN, "01JNODE0000000000000000001"),
                "nodeId",
            ),
            (
                input(SERVER, DOMAIN, "81JN0000000000000000000001"),
                "nodeId",
            ),
            (
                input(SERVER, DOMAIN, "01jn0000000000000000000001"),
                "nodeId",
            ),
            (input(SERVER, DOMAIN, "."), "nodeId"),
            (input(SERVER, DOMAIN, ".."), "nodeId"),
            (input(SERVER, DOMAIN, "a/b"), "nodeId"),
            (input(SERVER, DOMAIN, "a\\b"), "nodeId"),
            (input(SERVER, DOMAIN, "node\u{202e}id"), "nodeId"),
            (input(SERVER, DOMAIN, "node%id"), "nodeId"),
            (input(SERVER, DOMAIN, " spaced "), "nodeId"),
            (
                input(SERVER, DOMAIN, &"n".repeat(ABOUT_SUBJECT_MAX_BYTES + 1)),
                "nodeId",
            ),
        ];

        for (bad, expected_field) in bad_cases {
            let sentinel = format!("{}|{}|{}", bad.server, bad.domain, bad.node_id);
            match about_node(&bench.companion, bad).await {
                Err(Fault::Invalid { field, detail }) => {
                    assert_eq!(field, expected_field);
                    assert!(
                        !detail.contains(&sentinel),
                        "error detail must never echo input"
                    );
                }
                other => panic!("expected Invalid({expected_field}), got {other:?}"),
            }
        }
        assert!(bench.drives.about_calls().is_empty());
        assert_eq!(bench.fake.calls(), ["probe"]);
    }

    #[tokio::test]
    async fn off_refuses_while_enabled_disconnected_permits_saved_only_with_zero_t3_calls() {
        let bench = Bench::redacting(Script::default(), Arc::new(Planted(Vec::new())));
        bench.clock.set(100_000);
        bench.drives.set_neighbours_stamp("stamp-offline");
        bench.drives.set_about_node(
            target(),
            Ok(AboutDriveReply {
                candidates: vec![saved_cand(
                    "saved-1",
                    "drive-a",
                    ENVIRONMENT,
                    "org/repo",
                    "t-saved",
                    "Saved title",
                    Some(1),
                    AboutDriveRelation::About,
                )],
                target_saved: None,
                stamp: "stamp-offline".to_owned(),
                partial: false,
                source_freshness: None,
            }),
        );

        // 1. Switched off -> UNAVAILABLE/off, zero drive calls.
        bench.switch.turn(false);
        assert_eq!(
            about_node(&bench.companion, valid_input()).await,
            Err(Fault::Unavailable(CompanionReason::Off))
        );
        assert!(bench.drives.about_calls().is_empty());

        // 2. Enabled but disconnected (no probe, no live listing, T3 not running) ->
        //    saved-only read succeeds with ZERO T3 server calls!
        bench.switch.turn(true);
        let vm = about_node(&bench.companion, valid_input())
            .await
            .expect("disconnected saved-only read succeeds");
        assert!(bench.fake.calls().is_empty(), "zero T3 calls allowed");
        assert!(!vm.partial);
        assert_eq!(vm.rows.len(), 1);
        assert_eq!(vm.rows[0].environment_id, ENVIRONMENT);
        assert_eq!(vm.rows[0].project_id, "org/repo");
        assert_eq!(vm.rows[0].thread_id, "t-saved");
        assert_eq!(vm.rows[0].title, "Saved title");
        assert_eq!(vm.rows[0].relation, AboutRelation::About);
        assert_eq!(vm.rows[0].saved_node_id.as_deref(), Some("saved-1"));
        assert!(vm.rows[0].live.is_none());
    }

    /// A source that tells what a test says at each look, and then the last of
    /// it again.
    struct ScriptedSource {
        looks: &'static [SourceLook],
        looked: AtomicUsize,
    }

    impl AboutSourceFreshness for ScriptedSource {
        fn look(&self) -> SourceLook {
            let at = self.looked.fetch_add(1, Ordering::SeqCst);
            self.looks[at.min(self.looks.len() - 1)]
        }
    }

    /// Somebody who reads the source at the moment of the last checks changes
    /// nothing: they are made again once it is let go. A source that changed
    /// meanwhile, or is held on, refuses, and promptly.
    #[tokio::test(start_paused = true)]
    async fn a_source_held_for_a_moment_is_looked_at_again() {
        use SourceLook::{Changed, Fresh, Held};

        for (looks, answered) in [
            (&[Fresh][..], true),
            (&[Held, Fresh], true),
            (&[Fresh, Held, Fresh], true),
            (&[Held, Held, Held, Held, Held, Fresh], true),
            (&[Changed], false),
            (&[Held, Changed], false),
            (&[Fresh, Held, Changed], false),
            (&[Fresh, Changed], false),
            (&[Held], false),
        ] {
            let bench = Bench::redacting(Script::default(), Arc::new(Planted(Vec::new())));
            bench.clock.set(100_000);
            bench.drives.set_neighbours_stamp("stamp-held");
            bench.drives.set_about_node(
                target(),
                Ok(AboutDriveReply {
                    candidates: vec![saved_cand(
                        "saved-1",
                        "drive-a",
                        ENVIRONMENT,
                        "org/repo",
                        "t-saved",
                        "Saved title",
                        Some(1),
                        AboutDriveRelation::About,
                    )],
                    target_saved: None,
                    stamp: "stamp-held".to_owned(),
                    partial: false,
                    source_freshness: Some(Arc::new(ScriptedSource {
                        looks,
                        looked: AtomicUsize::new(0),
                    })),
                }),
            );
            let from = tokio::time::Instant::now();
            let answer = about_node(&bench.companion, valid_input()).await;
            if answered {
                assert_eq!(answer.expect("answered").rows.len(), 1, "{looks:?}");
            } else {
                assert_eq!(answer, Err(Fault::Busy), "{looks:?}");
            }
            let waits: Duration = SourceLook::HELD_WAITS.iter().sum();
            assert!(from.elapsed() <= waits * 2, "{looks:?}");
        }
    }

    #[tokio::test]
    async fn connected_merges_live_subjects_saved_enrichment_self_exclusion_conflicts_and_parts() {
        let mut script = Script::connected();
        script.projects = vec![project("p1"), project("org/repo")];
        script.threads = vec![
            // t-live-subj: checked live subject, NOT saved, working
            ThreadRecord {
                active: true,
                ..thread("t-live-subj", "p1", 500)
            },
            // t-saved-live: NOT checked for forward subjects, saved via LinksHere,
            // MUST still be independently enriched with live state (NeedsYou)!
            ThreadRecord {
                pending: Some(Pending::Approval),
                ..thread("t-saved-live", "org/repo", 600)
            },
            // t-conflict-live: checked live subject in p1, saved copy falsely says p-other ->
            // conflict drops saved file, keeps independently proven live evidence, sets partial!
            thread("t-conflict-live", "p1", 400),
            // t-conflict-saved-only: NO cached subject, saved copy says p-wrong while live row says p1 ->
            // conflict omits row completely and sets partial!
            thread("t-conflict-saved-only", "p1", 300),
            // t-self: inspected node itself is a saved Chat Log of t-self ->
            // excluded completely (both saved parts AND live subject)!
            thread("t-self", "p1", 900),
            // t-other-same-id: local live thread whose id collides with another machine's saved thread!
            thread("t-shared-id", "p1", 700),
        ];
        let subj = AboutSubjectLink {
            domain: DOMAIN.to_owned(),
            node_id: NODE_ID.to_owned(),
            uri: keeper_link_api::node_link(DOMAIN, NODE_ID),
        };
        for tid in ["t-live-subj", "t-conflict-live", "t-self"] {
            script.neighbour_facts.insert(
                tid.to_owned(),
                NeighbourFacts {
                    explicit_subjects: vec![subj.clone()],
                    ..NeighbourFacts::default()
                },
            );
        }

        let bench = connected_bench(script, vec!["SECRET-VAL"]).await;
        bench.drives.verify_subject(SERVER, DOMAIN, NODE_ID);

        // Populate local subject index via forward `companion.neighbours`.
        for tid in ["t-live-subj", "t-conflict-live", "t-self"] {
            let _ = neighbours::neighbours(
                &bench.companion,
                NeighboursInput {
                    environment_id: ENVIRONMENT.to_owned(),
                    thread_id: tid.to_owned(),
                },
            )
            .await
            .expect("neighbours ok");
            bench.clock.advance(neighbours::GLOBAL_COOLDOWN_MS + 1);
        }

        let calls_before = bench.fake.calls().len();
        bench.drives.set_about_node(
            target(),
            Ok(AboutDriveReply {
                candidates: vec![
                    // Self (part 1 & part 2) -> excluded completely!
                    saved_cand(
                        "self-p1",
                        "d1",
                        ENVIRONMENT,
                        "p1",
                        "t-self",
                        "Self 1",
                        Some(1),
                        AboutDriveRelation::About,
                    ),
                    saved_cand(
                        "self-p2",
                        "d1",
                        ENVIRONMENT,
                        "p1",
                        "t-self",
                        "Self 2",
                        Some(2),
                        AboutDriveRelation::LinksHere,
                    ),
                    // Multi-part saved + live enrichment -> coalesces to part 1!
                    saved_cand(
                        "sl-p2",
                        "d1",
                        ENVIRONMENT,
                        "org/repo",
                        "t-saved-live",
                        "Old saved title",
                        Some(2),
                        AboutDriveRelation::LinksHere,
                    ),
                    saved_cand(
                        "sl-p1",
                        "d1",
                        ENVIRONMENT,
                        "org/repo",
                        "t-saved-live",
                        "Old saved title",
                        Some(1),
                        AboutDriveRelation::LinksHere,
                    ),
                    // Conflicting project on live subject -> drops saved file, keeps live!
                    saved_cand(
                        "conf-1",
                        "d1",
                        ENVIRONMENT,
                        "p-other",
                        "t-conflict-live",
                        "Conf",
                        Some(1),
                        AboutDriveRelation::About,
                    ),
                    // Conflicting project without live subject -> omitted!
                    saved_cand(
                        "conf-2",
                        "d1",
                        ENVIRONMENT,
                        "p-wrong",
                        "t-conflict-saved-only",
                        "Conf2",
                        Some(1),
                        AboutDriveRelation::About,
                    ),
                    // Another machine's saved thread with same threadId as local `t-shared-id` ->
                    // MUST stay saved-only (never enriched with local live thread)!
                    saved_cand(
                        "remote-1",
                        "d1",
                        "env-other-machine",
                        "p1",
                        "t-shared-id",
                        "Remote SECRET-VAL",
                        Some(1),
                        AboutDriveRelation::About,
                    ),
                    // Same file appearing as both LinksHere and About -> dedupes & upgrades to About!
                    saved_cand(
                        "both-1",
                        "d1",
                        "env-other-2",
                        "p-ok",
                        "t-both",
                        "Both",
                        Some(3),
                        AboutDriveRelation::LinksHere,
                    ),
                    saved_cand(
                        "both-1",
                        "d1",
                        "env-other-2",
                        "p-ok",
                        "t-both",
                        "Both",
                        Some(3),
                        AboutDriveRelation::About,
                    ),
                    // Ambiguous duplicate part-1 copies on saved-only thread -> omitted (no destination), partial=true!
                    saved_cand(
                        "dup-a",
                        "d1",
                        "env-dup",
                        "p1",
                        "t-dup",
                        "Dup A",
                        Some(1),
                        AboutDriveRelation::About,
                    ),
                    saved_cand(
                        "dup-b",
                        "d2",
                        "env-dup",
                        "p1",
                        "t-dup",
                        "Dup B",
                        Some(1),
                        AboutDriveRelation::About,
                    ),
                    // Malformed candidate (bad env id + redacted thread id) -> rejected, partial=true!
                    saved_cand(
                        "bad-1",
                        "d1",
                        "bad/env",
                        "p1",
                        "t-bad",
                        "Bad",
                        Some(1),
                        AboutDriveRelation::About,
                    ),
                    saved_cand(
                        "bad-2",
                        "d1",
                        "env-ok",
                        "p1",
                        "SECRET-VAL",
                        "Bad2",
                        Some(1),
                        AboutDriveRelation::About,
                    ),
                ],
                target_saved: Some(AboutSavedSelf {
                    environment_id: ENVIRONMENT.to_owned(),
                    project_id: "p1".to_owned(),
                    thread_id: "t-self".to_owned(),
                }),
                stamp: "stamp-1".to_owned(),
                partial: false,
                source_freshness: None,
            }),
        );

        let vm = about_node(&bench.companion, valid_input())
            .await
            .expect("about_node ok");
        assert_eq!(
            bench.fake.calls().len(),
            calls_before,
            "about_node must make ZERO T3 calls"
        );
        assert!(vm.partial);

        // Verify exact row set and sort order:
        // 1. About + Working: t-live-subj
        // 2. About + Other live (Idle): t-conflict-live (saved_node_id = None due to conflict)
        // 3. About + Saved-only: env-other-2/t-both, env-other-machine/t-shared-id
        // 4. LinksHere + NeedsYou: t-saved-live (live title & state win, coalesced to sl-p1!)
        let summary: Vec<_> = vm
            .rows
            .iter()
            .map(|r| {
                (
                    r.environment_id.as_str(),
                    r.thread_id.as_str(),
                    r.relation,
                    r.saved_node_id.as_deref(),
                    r.live.map(|l| l.state),
                )
            })
            .collect();
        assert_eq!(
            summary,
            vec![
                (
                    ENVIRONMENT,
                    "t-live-subj",
                    AboutRelation::About,
                    None,
                    Some(ThreadState::Working)
                ),
                (
                    ENVIRONMENT,
                    "t-conflict-live",
                    AboutRelation::About,
                    None,
                    Some(ThreadState::Idle)
                ),
                (
                    "env-other-2",
                    "t-both",
                    AboutRelation::About,
                    Some("both-1"),
                    None
                ),
                (
                    "env-other-machine",
                    "t-shared-id",
                    AboutRelation::About,
                    Some("remote-1"),
                    None
                ),
                (
                    ENVIRONMENT,
                    "t-saved-live",
                    AboutRelation::LinksHere,
                    Some("sl-p1"),
                    Some(ThreadState::NeedsYou)
                ),
            ]
        );
        // Live title wins on t-saved-live, and NeedsYou carries Approval.
        assert_eq!(vm.rows[4].title, "Live t-saved-live");
        assert_eq!(
            vm.rows[4].live.expect("live").needs,
            Some(ThreadNeeds::Approval)
        );
        // Saved title on remote row passed redactor.
        assert!(!vm.rows[3].title.contains("SECRET-VAL"));
        assert!(vm.rows[3].title.contains("[REDACTED"));
    }

    #[tokio::test]
    async fn coalescing_busy_cooldown_and_separate_from_forward_cooldown() {
        let mut script = Script::connected();
        script.projects = vec![project("p1")];
        script.threads = vec![thread("t1", "p1", 100)];
        script
            .neighbour_facts
            .insert("t1".to_owned(), NeighbourFacts::default());
        let bench = connected_bench(script, Vec::new()).await;

        bench.drives.set_about_node(
            target(),
            Ok(AboutDriveReply {
                candidates: Vec::new(),
                target_saved: None,
                stamp: "stamp-1".to_owned(),
                partial: false,
                source_freshness: None,
            }),
        );

        // 1. Forward neighbours 5 s cooldown does NOT block about_node!
        let _ = neighbours::neighbours(
            &bench.companion,
            NeighboursInput {
                environment_id: ENVIRONMENT.to_owned(),
                thread_id: "t1".to_owned(),
            },
        )
        .await
        .expect("neighbours");

        let (entered, release) = bench.drives.hold_about_node();
        let mut entered_wait = Box::pin(entered.notified());
        entered_wait.as_mut().enable();
        let c1 = Arc::clone(&bench.companion);
        let t1 = tokio::spawn(async move { about_node(&c1, valid_input()).await });
        soon(entered_wait).await;

        // 2. Identical request coalesces onto the single blocking scan.
        let c2 = Arc::clone(&bench.companion);
        let t2 = tokio::spawn(async move { about_node(&c2, valid_input()).await });
        soon(async {
            while bench.companion.about_node().in_flight_waiters() != Some(1) {
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
        })
        .await;

        // 3. Different target while in flight gets REFUSED / neighbours_busy!
        assert_eq!(
            about_node(&bench.companion, input(SERVER, DOMAIN, OTHER_NODE_ID)).await,
            Err(Fault::Busy)
        );

        release();
        let (r1, r2) = (
            soon(t1).await.expect("join1"),
            soon(t2).await.expect("join2"),
        );
        assert!(r1.is_ok() && r2.is_ok());
        assert_eq!(bench.drives.about_calls().len(), 1, "coalesced to 1 scan");

        // 4. 250 ms cooldown refuses immediate next start with Fault::Busy.
        bench.clock.advance(COOLDOWN_MS - 1);
        assert_eq!(
            about_node(&bench.companion, valid_input()).await,
            Err(Fault::Busy)
        );
        bench.clock.advance(1);
        assert!(about_node(&bench.companion, valid_input()).await.is_ok());
        assert_eq!(bench.drives.about_calls().len(), 2);
    }

    #[tokio::test]
    async fn mid_call_connection_loss_and_rebind_cancel_immediately() {
        // 1. Disconnect mid-call cancels AtomicBool and returns Unavailable(NotConnected).
        let bench = connected_bench(Script::connected(), Vec::new()).await;
        bench.drives.set_about_node(
            target(),
            Ok(AboutDriveReply {
                candidates: Vec::new(),
                target_saved: None,
                stamp: "stamp-1".to_owned(),
                partial: false,
                source_freshness: None,
            }),
        );
        let (entered, release) = bench.drives.hold_about_node();
        let mut entered_wait = Box::pin(entered.notified());
        entered_wait.as_mut().enable();
        let c1 = Arc::clone(&bench.companion);
        let call = tokio::spawn(async move { about_node(&c1, valid_input()).await });
        soon(entered_wait).await;
        let _ = connect::disconnect(&bench.companion).await;
        release();
        assert_eq!(
            soon(call).await.expect("join"),
            Err(Fault::Unavailable(CompanionReason::NotConnected))
        );

        // 2. Drives bound anew or rows changed mid-call cancels and returns Fault::Busy.
        for changed in [
            Companion::neighbours_rebound,
            Companion::neighbours_rows_changed,
        ] {
            let bench2 = connected_bench(Script::connected(), Vec::new()).await;
            bench2.drives.set_about_node(
                target(),
                Ok(AboutDriveReply {
                    candidates: Vec::new(),
                    target_saved: None,
                    stamp: "stamp-1".to_owned(),
                    partial: false,
                    source_freshness: None,
                }),
            );
            let (entered2, release2) = bench2.drives.hold_about_node();
            let mut entered_wait2 = Box::pin(entered2.notified());
            entered_wait2.as_mut().enable();
            let c2 = Arc::clone(&bench2.companion);
            let call2 = tokio::spawn(async move { about_node(&c2, valid_input()).await });
            soon(entered_wait2).await;
            changed(&bench2.companion);
            release2();
            assert_eq!(soon(call2).await.expect("join2"), Err(Fault::Busy));
        }

        // 3. `drives_moved()` mid-call cancels and returns Fault::Busy.
        let bench3 = connected_bench(Script::connected(), Vec::new()).await;
        bench3.drives.set_about_node(
            target(),
            Ok(AboutDriveReply {
                candidates: Vec::new(),
                target_saved: None,
                stamp: "stamp-1".to_owned(),
                partial: false,
                source_freshness: None,
            }),
        );
        let (entered3, release3) = bench3.drives.hold_about_node();
        let mut entered_wait3 = Box::pin(entered3.notified());
        entered_wait3.as_mut().enable();
        let c3 = Arc::clone(&bench3.companion);
        let call3 = tokio::spawn(async move { about_node(&c3, valid_input()).await });
        soon(entered_wait3).await;
        let _ = bench3.companion.notices().drives_moved();
        release3();
        assert_eq!(soon(call3).await.expect("join3"), Err(Fault::Busy));
    }

    /// An agent at work moves its conversation's row all the time: while the
    /// drives are read, before the settings are, and between a reading of the
    /// rows and its check. The answer is given all the same, and says how the
    /// conversation stands at its last step, never at two of them. Only a row
    /// that moves within each and every reading has the question asked again.
    #[tokio::test]
    async fn an_agent_at_work_does_not_hold_up_the_answer() {
        for (within, answered) in [
            (0, true),
            (1, true),
            (ROW_REREADS, true),
            (usize::MAX, false),
        ] {
            let mut script = Script::connected();
            script.projects = vec![project("p1")];
            script.threads = vec![thread("t-live", "p1", 500)];
            script.neighbour_facts.insert(
                "t-live".to_owned(),
                NeighbourFacts {
                    explicit_subjects: vec![AboutSubjectLink {
                        domain: DOMAIN.to_owned(),
                        node_id: NODE_ID.to_owned(),
                        uri: keeper_link_api::node_link(DOMAIN, NODE_ID),
                    }],
                    ..NeighbourFacts::default()
                },
            );
            let bench = connected_bench(script, Vec::new()).await;
            bench.drives.set_neighbours_stamp("stamp-1");
            bench.drives.verify_subject(SERVER, DOMAIN, NODE_ID);
            bench.drives.set_about_node(
                target(),
                Ok(AboutDriveReply {
                    candidates: Vec::new(),
                    target_saved: None,
                    stamp: "stamp-1".to_owned(),
                    partial: false,
                    source_freshness: None,
                }),
            );
            let _ = neighbours::neighbours(
                &bench.companion,
                NeighboursInput {
                    environment_id: ENVIRONMENT.to_owned(),
                    thread_id: "t-live".to_owned(),
                },
            )
            .await
            .expect("found");

            // Working and asking by turns, its title saying which step it is.
            let steps = Arc::new(AtomicUsize::new(0));
            let step = {
                let companion = Arc::downgrade(&bench.companion);
                let steps = Arc::clone(&steps);
                move || {
                    let companion = companion.upgrade().expect("it is there");
                    let n = steps.fetch_add(1, Ordering::SeqCst) + 1;
                    let row = ThreadRecord {
                        title: format!("Step {n}"),
                        active: true,
                        pending: n
                            .is_multiple_of(2)
                            .then_some(keeper_ports::companion::Pending::Question),
                        ..thread("t-live", "p1", 500 + n as u64)
                    };
                    let now_ms = companion.now_ms();
                    companion.listing(|listing| {
                        let change = keeper_ports::companion::Change::Row(Box::new(row.clone()));
                        let _ = listing.apply(100 + n as u64, change, now_ms);
                    });
                    companion
                        .neighbours()
                        .invalidate_thread_changed(&row, now_ms);
                    companion.notices().moved();
                }
            };
            let looks = AtomicUsize::new(0);
            let at_reading = step.clone();
            bench
                .companion
                .about_node()
                .set_after_capture_hook(Some(Arc::new(move || {
                    if looks.fetch_add(1, Ordering::SeqCst) < within {
                        at_reading();
                    }
                })));
            let at_settings = step.clone();
            bench
                .companion
                .about_node()
                .set_before_final_switch_hook(Some(Arc::new(move |_| at_settings())));

            let (entered, release) = bench.drives.hold_about_node();
            let mut entered = Box::pin(entered.notified());
            entered.as_mut().enable();
            let companion = Arc::clone(&bench.companion);
            let asked = tokio::spawn(async move { about_node(&companion, valid_input()).await });
            soon(entered).await;
            step();
            release();
            let answer = soon(asked).await.expect("join");
            if !answered {
                assert_eq!(answer, Err(Fault::Busy), "it is asked again");
                continue;
            }
            let rows = answer.expect("it is answered").rows;
            assert_eq!(rows.len(), 1);
            let last = steps.load(Ordering::SeqCst);
            assert_eq!(last, within + 2, "it moved at each look");
            let live = rows[0].live.as_ref().expect("it is live");
            assert_eq!(rows[0].title, format!("Step {last}"));
            assert_eq!(live.updated_at_ms, 500 + last as u64);
            let asks = last.is_multiple_of(2);
            assert_eq!(live.state == ThreadState::NeedsYou, asks);
            assert_eq!(live.state == ThreadState::Working, !asks);
            assert_eq!(live.needs.is_some(), asks);
        }
    }

    #[tokio::test]
    async fn timeout_and_owned_blocking_permit_prevent_overlapping_workers() {
        struct StallingAboutDrives {
            calls: AtomicUsize,
            entered: Arc<tokio::sync::Notify>,
            exited: Arc<tokio::sync::Notify>,
            gate: Arc<(Mutex<bool>, std::sync::Condvar)>,
            saw_cancelled: AtomicBool,
        }

        impl Drives for StallingAboutDrives {
            fn drives(&self) -> Vec<DriveFacts> {
                Vec::new()
            }
            fn keeps_path(&self, _id: &str, _path: &str) -> Result<bool, DriveError> {
                Ok(false)
            }
            fn session_template(&self, _: &str, _: &str, _: &str) -> Vec<SessionFile> {
                Vec::new()
            }
            fn neighbours_stamp(&self, cancelled: &AtomicBool) -> Option<String> {
                (!cancelled.load(Ordering::Acquire)).then(|| "ok".to_owned())
            }
            fn about_node(
                &self,
                _target: &AboutDriveTarget,
                cancelled: &AtomicBool,
            ) -> Result<AboutDriveReply, AboutDriveError> {
                let n = self.calls.fetch_add(1, Ordering::SeqCst);
                if n == 0 {
                    self.entered.notify_one();
                    let (m, cv) = &*self.gate;
                    let mut released = lock(m);
                    while !*released {
                        released = cv
                            .wait(released)
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                    }
                    self.saw_cancelled
                        .store(cancelled.load(Ordering::Acquire), Ordering::SeqCst);
                    self.exited.notify_one();
                    return Err(AboutDriveError::Cancelled);
                }
                Ok(AboutDriveReply {
                    candidates: Vec::new(),
                    target_saved: None,
                    stamp: "ok".to_owned(),
                    partial: false,
                    source_freshness: None,
                })
            }
        }

        let entered = Arc::new(tokio::sync::Notify::new());
        let exited = Arc::new(tokio::sync::Notify::new());
        let gate = Arc::new((Mutex::new(false), std::sync::Condvar::new()));
        let drives = Arc::new(StallingAboutDrives {
            calls: AtomicUsize::new(0),
            entered: Arc::clone(&entered),
            exited: Arc::clone(&exited),
            gate: Arc::clone(&gate),
            saw_cancelled: AtomicBool::new(false),
        });
        let fake = FakeCompanionServer::new(Script::connected());
        let clock = FakeClock::at(100_000);
        let companion = Companion::new(Lent {
            server: Some(Arc::new(fake)),
            switch: Arc::new(FakeSwitch::new(true)),
            redactor: Arc::new(Planted(Vec::new())),
            clock: Arc::new(clock.clone()),
            history: Arc::new(MemoryHistory::default()),
            drives: Arc::clone(&drives) as Arc<dyn Drives>,
        });

        // 1. Trigger rebind while worker is stalled -> caller gets Fault::Busy,
        //    permit remains held inside stalled worker.
        let c1 = Arc::clone(&companion);
        let call1 = tokio::spawn(async move { about_node(&c1, valid_input()).await });
        soon(entered.notified()).await;
        assert_eq!(
            companion.about_node().blocking_permit.available_permits(),
            0
        );
        companion.neighbours_rebound();
        assert_eq!(soon(call1).await.expect("join"), Err(Fault::Busy));
        assert_eq!(
            companion.about_node().blocking_permit.available_permits(),
            0
        );

        // 2. Subsequent call past cooldown still gets Fault::Busy and spawns
        //    ZERO overlapping blocking workers!
        clock.advance(COOLDOWN_MS + 10);
        assert_eq!(
            about_node(&companion, valid_input()).await,
            Err(Fault::Busy)
        );
        assert_eq!(drives.calls.load(Ordering::SeqCst), 1);

        // 3. Release stalled worker -> saw cancelled == true, permit released,
        //    next call succeeds.
        {
            let (m, cv) = &*gate;
            *lock(m) = true;
            cv.notify_all();
        }
        soon(exited.notified()).await;
        assert!(drives.saw_cancelled.load(Ordering::SeqCst));
        soon(async {
            while companion.about_node().blocking_permit.available_permits() == 0 {
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
        })
        .await;
        let ok = about_node(&companion, valid_input())
            .await
            .expect("succeeds after permit release");
        assert!(ok.rows.is_empty());
        assert_eq!(drives.calls.load(Ordering::SeqCst), 2);
    }

    #[tokio::test(start_paused = true)]
    async fn deadline_returns_about_timeout_and_sets_cancelled() {
        let bench = connected_bench(Script::connected(), Vec::new()).await;
        bench.drives.set_about_node(
            target(),
            Ok(AboutDriveReply {
                candidates: Vec::new(),
                target_saved: None,
                stamp: "stamp-1".to_owned(),
                partial: false,
                source_freshness: None,
            }),
        );
        let (entered, release) = bench.drives.hold_about_node();
        let mut entered_wait = Box::pin(entered.notified());
        entered_wait.as_mut().enable();
        let c = Arc::clone(&bench.companion);
        let call = tokio::spawn(async move { about_node(&c, valid_input()).await });
        entered_wait.await;
        tokio::time::advance(DEADLINE + Duration::from_millis(50)).await;
        settle().await;
        assert_eq!(call.await.expect("join"), Err(Fault::AboutTimeout));
        release();
    }

    #[tokio::test]
    async fn enforces_row_cap_encoded_byte_cap_title_cap_and_unavailable_mapping() {
        let bench = connected_bench(Script::connected(), Vec::new()).await;

        // 1. Unscripted target -> AboutDriveError::Unavailable -> Fault::AboutNodeUnavailable.
        assert_eq!(
            about_node(&bench.companion, valid_input()).await,
            Err(Fault::AboutNodeUnavailable)
        );

        // 2. > 24 rows truncated to 24 with partial = true, and long title capped to 120 scalars.
        bench.clock.advance(COOLDOWN_MS + 1);
        let long_title = "ą".repeat(200);
        let candidates: Vec<AboutDriveCandidate> = (0..30)
            .map(|i| {
                saved_cand(
                    &format!("n-{i:02}"),
                    "d1",
                    "env-other",
                    "p1",
                    &format!("t-{i:02}"),
                    &long_title,
                    Some(1),
                    AboutDriveRelation::About,
                )
            })
            .collect();
        bench.drives.set_about_node(
            target(),
            Ok(AboutDriveReply {
                candidates,
                target_saved: None,
                stamp: "stamp-1".to_owned(),
                partial: false,
                source_freshness: None,
            }),
        );
        let vm = about_node(&bench.companion, valid_input())
            .await
            .expect("24-row cap");
        assert_eq!(vm.rows.len(), MAX_ROWS);
        assert!(vm.partial);
        assert_eq!(vm.rows[0].title.chars().count(), MAX_TITLE_CHARS);
        assert!(vm.rows[0].title.ends_with('…'));

        // 3. Actual JSON byte ceiling (64 KiB): 24 huge-id rows exceeding 64 KiB
        //    must drop complete rows from the tail and keep `serde_json::to_vec <= 65_536`.
        bench.clock.advance(COOLDOWN_MS + 1);
        let huge_proj = "p".repeat(512);
        let huge_tid_prefix = "t".repeat(500);
        let huge_saved_prefix = "s".repeat(900);
        let huge_title = "é".repeat(120); // 240 UTF-8 bytes
        let huge_cands: Vec<AboutDriveCandidate> = (0..24)
            .map(|i| {
                saved_cand(
                    &format!("{huge_saved_prefix}-{i:02}"),
                    "d1",
                    &"e".repeat(128),
                    &huge_proj,
                    &format!("{huge_tid_prefix}-{i:02}"),
                    &huge_title,
                    Some(1),
                    AboutDriveRelation::About,
                )
            })
            .collect();
        bench.drives.set_about_node(
            target(),
            Ok(AboutDriveReply {
                candidates: huge_cands,
                target_saved: None,
                stamp: "stamp-1".to_owned(),
                partial: false,
                source_freshness: None,
            }),
        );
        let vm_bytes = about_node(&bench.companion, valid_input())
            .await
            .expect("byte ceiling");
        let encoded = serde_json::to_vec(&vm_bytes).expect("json");
        assert!(encoded.len() <= MAX_ENCODED_BYTES);
    }

    #[tokio::test]
    async fn hundred_reads_make_zero_t3_calls_and_logs_leak_no_sensitive_values() {
        #[derive(Clone, Default)]
        struct Capture(Arc<Mutex<Vec<u8>>>);
        impl std::io::Write for Capture {
            fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
                self.0.lock().expect("lock").extend_from_slice(buf);
                Ok(buf.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }

        let bench = connected_bench(Script::connected(), Vec::new()).await;
        let sentinel_target = AboutDriveTarget {
            server: "https://SENTINEL-SERVER.example".to_owned(),
            domain: "work".to_owned(),
            node_id: NODE_ID.to_owned(),
        };
        bench.drives.set_about_node(
            sentinel_target.clone(),
            Ok(AboutDriveReply {
                candidates: vec![saved_cand(
                    "SENTINEL-SAVED",
                    "d1",
                    "env-other",
                    "p1",
                    "SENTINEL-THREAD",
                    "SENTINEL-TITLE",
                    Some(1),
                    AboutDriveRelation::About,
                )],
                target_saved: None,
                stamp: "stamp-1".to_owned(),
                partial: false,
                source_freshness: None,
            }),
        );

        let calls_before = bench.fake.calls().len();
        let capture = Capture::default();
        let writer = capture.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_max_level(tracing::Level::TRACE)
            .with_writer(move || writer.clone())
            .finish();
        let _guard = tracing::subscriber::set_default(subscriber);

        for _ in 0..100 {
            bench.companion.about_node().reset_cooldown();
            let vm = about_node(
                &bench.companion,
                input(
                    &sentinel_target.server,
                    &sentinel_target.domain,
                    &sentinel_target.node_id,
                ),
            )
            .await
            .expect("ok");
            assert_eq!(vm.rows.len(), 1);
        }
        // Also trigger a refusal to verify debug log prints only fixed fault word.
        bench.companion.about_node().reset_cooldown();
        assert_eq!(
            about_node(
                &bench.companion,
                input(&sentinel_target.server, "work", MISSING_NODE_ID),
            )
            .await,
            Err(Fault::AboutNodeUnavailable)
        );
        assert_eq!(
            bench.fake.calls().len(),
            calls_before,
            "100 about_node reads must add ZERO T3 server calls"
        );
        let logs = String::from_utf8(capture.0.lock().expect("lock").clone()).expect("utf8");
        assert!(
            !logs.contains("SENTINEL"),
            "logs leaked sensitive data: {logs}"
        );
    }

    #[tokio::test]
    async fn ambiguous_part_rules_sort_order_self_exclusion_clean_partial_and_disconnect_isolation()
    {
        let mut script = Script::connected();
        script.projects = vec![project("p1")];
        script.threads = vec![
            ThreadRecord {
                pending: Some(Pending::Question),
                ..thread("t-needs-old", "p1", 100)
            },
            ThreadRecord {
                pending: Some(Pending::Approval),
                ..thread("t-needs-new", "p1", 200)
            },
            ThreadRecord {
                active: true,
                ..thread("t-work-new", "p1", 500)
            },
            ThreadRecord {
                settled: true,
                ..thread("t-settled", "p1", 900)
            },
            thread("t-live-only", "p1", 50),
        ];
        let subj = AboutSubjectLink {
            domain: DOMAIN.to_owned(),
            node_id: NODE_ID.to_owned(),
            uri: keeper_link_api::node_link(DOMAIN, NODE_ID),
        };
        script.neighbour_facts.insert(
            "t-live-only".to_owned(),
            NeighbourFacts {
                explicit_subjects: vec![subj],
                ..NeighbourFacts::default()
            },
        );
        let bench = connected_bench(script, Vec::new()).await;
        bench.drives.verify_subject(SERVER, DOMAIN, NODE_ID);
        let _ = neighbours::neighbours(
            &bench.companion,
            NeighboursInput {
                environment_id: ENVIRONMENT.to_owned(),
                thread_id: "t-live-only".to_owned(),
            },
        )
        .await
        .expect("neighbours");

        // 1. Clean self-exclusion + contiguous part coalescing ([1, 2] on one drive) -> partial = false!
        bench.drives.set_about_node(
            target(),
            Ok(AboutDriveReply {
                candidates: vec![
                    saved_cand(
                        "self-p1",
                        "d1",
                        ENVIRONMENT,
                        "p1",
                        "t-self",
                        "Self",
                        Some(1),
                        AboutDriveRelation::About,
                    ),
                    saved_cand(
                        "ok-p2",
                        "d1",
                        ENVIRONMENT,
                        "p1",
                        "t-needs-old",
                        "Saved",
                        Some(2),
                        AboutDriveRelation::About,
                    ),
                    saved_cand(
                        "ok-p1",
                        "d1",
                        ENVIRONMENT,
                        "p1",
                        "t-needs-old",
                        "Saved",
                        Some(1),
                        AboutDriveRelation::About,
                    ),
                    saved_cand(
                        "n2",
                        "d1",
                        ENVIRONMENT,
                        "p1",
                        "t-needs-new",
                        "Saved",
                        Some(1),
                        AboutDriveRelation::About,
                    ),
                    saved_cand(
                        "w1",
                        "d1",
                        ENVIRONMENT,
                        "p1",
                        "t-work-new",
                        "Saved",
                        Some(1),
                        AboutDriveRelation::About,
                    ),
                    saved_cand(
                        "s1",
                        "d1",
                        ENVIRONMENT,
                        "p1",
                        "t-settled",
                        "Saved",
                        Some(1),
                        AboutDriveRelation::About,
                    ),
                    saved_cand(
                        "off-b",
                        "d1",
                        "env-b",
                        "p1",
                        "t-off",
                        "Off B",
                        Some(1),
                        AboutDriveRelation::About,
                    ),
                    saved_cand(
                        "off-a",
                        "d1",
                        "env-a",
                        "p1",
                        "t-off",
                        "Off A",
                        Some(1),
                        AboutDriveRelation::About,
                    ),
                    saved_cand(
                        "link-1",
                        "d1",
                        "env-z",
                        "p1",
                        "t-link",
                        "Link",
                        Some(2),
                        AboutDriveRelation::LinksHere,
                    ),
                ],
                target_saved: Some(AboutSavedSelf {
                    environment_id: ENVIRONMENT.to_owned(),
                    project_id: "p1".to_owned(),
                    thread_id: "t-self".to_owned(),
                }),
                stamp: "stamp-1".to_owned(),
                partial: false,
                source_freshness: None,
            }),
        );
        let vm = about_node(&bench.companion, valid_input())
            .await
            .expect("clean sort");
        assert!(
            !vm.partial,
            "clean self-exclusion + distinct parts with part 1 must not be partial"
        );
        let ordered: Vec<(&str, &str, Option<&str>)> = vm
            .rows
            .iter()
            .map(|r| {
                (
                    r.environment_id.as_str(),
                    r.thread_id.as_str(),
                    r.saved_node_id.as_deref(),
                )
            })
            .collect();
        assert_eq!(
            ordered,
            vec![
                (ENVIRONMENT, "t-needs-new", Some("n2")),
                (ENVIRONMENT, "t-needs-old", Some("ok-p1")),
                (ENVIRONMENT, "t-work-new", Some("w1")),
                (ENVIRONMENT, "t-settled", Some("s1")),
                (ENVIRONMENT, "t-live-only", None),
                ("env-a", "t-off", Some("off-a")),
                ("env-b", "t-off", Some("off-b")),
                ("env-z", "t-link", Some("link-1")),
            ]
        );

        // 2. Ambiguous parts: [2, 3] without part 1, [1, None], and [1, 1] same drive.
        //    Saved-only ambiguous rows are omitted; live ambiguous row keeps live with saved_node_id = None.
        bench.clock.advance(COOLDOWN_MS + 1);
        bench.drives.set_about_node(
            target(),
            Ok(AboutDriveReply {
                candidates: vec![
                    // [2, 3] on saved-only -> omitted, partial = true
                    saved_cand(
                        "p2",
                        "d1",
                        "env-amb",
                        "p1",
                        "t-23",
                        "A",
                        Some(2),
                        AboutDriveRelation::About,
                    ),
                    saved_cand(
                        "p3",
                        "d1",
                        "env-amb",
                        "p1",
                        "t-23",
                        "A",
                        Some(3),
                        AboutDriveRelation::About,
                    ),
                    // [1, None] on saved-only -> omitted, partial = true
                    saved_cand(
                        "q1",
                        "d1",
                        "env-amb",
                        "p1",
                        "t-1n",
                        "B",
                        Some(1),
                        AboutDriveRelation::About,
                    ),
                    saved_cand(
                        "qn",
                        "d1",
                        "env-amb",
                        "p1",
                        "t-1n",
                        "B",
                        None,
                        AboutDriveRelation::About,
                    ),
                    // [1, 1] on live thread -> keeps live with saved_node_id = None, partial = true
                    saved_cand(
                        "d1a",
                        "d1",
                        ENVIRONMENT,
                        "p1",
                        "t-work-new",
                        "C",
                        Some(1),
                        AboutDriveRelation::About,
                    ),
                    saved_cand(
                        "d1b",
                        "d1",
                        ENVIRONMENT,
                        "p1",
                        "t-work-new",
                        "C",
                        Some(1),
                        AboutDriveRelation::About,
                    ),
                ],
                target_saved: None,
                stamp: "stamp-1".to_owned(),
                partial: false,
                source_freshness: None,
            }),
        );
        let amb = about_node(&bench.companion, valid_input())
            .await
            .expect("ambiguous handled");
        assert!(amb.partial);
        assert_eq!(amb.rows.len(), 2); // t-work-new (live, saved_node_id=None) + t-live-only
        let work_row = amb
            .rows
            .iter()
            .find(|r| r.thread_id == "t-work-new")
            .expect("live thread preserved");
        assert!(work_row.saved_node_id.is_none());
        assert!(work_row.live.is_some());

        // 3. Disconnect discards prior live evidence; subsequent saved-only read
        //    sees ONLY saved rows with `live: None` and never leaks `t-live-only`!
        let _ = connect::disconnect(&bench.companion).await;
        bench.clock.advance(COOLDOWN_MS + 1);
        bench.drives.set_about_node(
            target(),
            Ok(AboutDriveReply {
                candidates: vec![saved_cand(
                    "after-disc",
                    "d1",
                    ENVIRONMENT,
                    "p1",
                    "t-work-new",
                    "Saved after disconnect",
                    Some(1),
                    AboutDriveRelation::About,
                )],
                target_saved: None,
                stamp: "stamp-1".to_owned(),
                partial: false,
                source_freshness: None,
            }),
        );
        let offline = about_node(&bench.companion, valid_input())
            .await
            .expect("saved-only after disconnect");
        assert!(!offline.partial);
        assert_eq!(offline.rows.len(), 1);
        assert_eq!(offline.rows[0].thread_id, "t-work-new");
        assert_eq!(offline.rows[0].title, "Saved after disconnect");
        assert!(
            offline.rows[0].live.is_none(),
            "no stale live state after disconnect"
        );
        assert_eq!(offline.rows[0].saved_node_id.as_deref(), Some("after-disc"));

        // 4. AboutDriveError::Stale -> Fault::Busy.
        bench.clock.advance(COOLDOWN_MS + 1);
        bench
            .drives
            .set_about_node(target(), Err(AboutDriveError::Stale));
        assert_eq!(
            about_node(&bench.companion, valid_input()).await,
            Err(Fault::Busy)
        );
    }

    /// Story 3.4: Multipart saved-file coalescing matrix:
    /// - `[1, 2]` on one drive -> picks part 1, `partial = false`
    /// - `[1, 3]` on one drive (gapped, missing part 2!) -> ambiguous (`saved_node_id = None`, `partial = true`)
    /// - `[3]` sole referencing part -> picks part 3, `partial = false`
    /// - duplicates (`[1, 1]`) and mixed drives (`[1]` on d1, `[2]` on d2) -> ambiguous
    /// Covers both saved-only (omitted when ambiguous) and verified live destination (kept with `saved_node_id = None`).
    #[tokio::test]
    async fn story_3_4_gapped_multipart_coalescing_matrix() {
        let mut script = Script::connected();
        script.projects = vec![project("p1")];
        script.threads = vec![
            thread("t-live-12", "p1", 500),
            thread("t-live-13", "p1", 400),
            thread("t-live-3", "p1", 300),
            thread("t-live-dup", "p1", 200),
            thread("t-live-mix", "p1", 100),
        ];
        let bench = connected_bench(script, Vec::new()).await;

        // Clean cases: [1, 2] and sole [3], both live and saved-only -> partial == false.
        bench.drives.set_about_node(
            target(),
            Ok(AboutDriveReply {
                candidates: vec![
                    saved_cand(
                        "l12-p2",
                        "d1",
                        ENVIRONMENT,
                        "p1",
                        "t-live-12",
                        "L12",
                        Some(2),
                        AboutDriveRelation::About,
                    ),
                    saved_cand(
                        "l12-p1",
                        "d1",
                        ENVIRONMENT,
                        "p1",
                        "t-live-12",
                        "L12",
                        Some(1),
                        AboutDriveRelation::About,
                    ),
                    saved_cand(
                        "l3-p3",
                        "d1",
                        ENVIRONMENT,
                        "p1",
                        "t-live-3",
                        "L3",
                        Some(3),
                        AboutDriveRelation::About,
                    ),
                    saved_cand(
                        "s12-p2",
                        "d1",
                        "env-other",
                        "p1",
                        "t-saved-12",
                        "Saved 1-2",
                        Some(2),
                        AboutDriveRelation::About,
                    ),
                    saved_cand(
                        "s12-p1",
                        "d1",
                        "env-other",
                        "p1",
                        "t-saved-12",
                        "Saved 1-2",
                        Some(1),
                        AboutDriveRelation::About,
                    ),
                    saved_cand(
                        "s3-p3",
                        "d1",
                        "env-other",
                        "p1",
                        "t-saved-3",
                        "Saved 3",
                        Some(3),
                        AboutDriveRelation::About,
                    ),
                ],
                target_saved: None,
                stamp: "stamp-1".to_owned(),
                partial: false,
                source_freshness: None,
            }),
        );
        let clean = about_node(&bench.companion, valid_input())
            .await
            .expect("clean multipart");
        assert!(
            !clean.partial,
            "contiguous [1,2] and sole [3] must not be partial"
        );
        fn by_tid<'a>(vm: &'a AboutNodeVm, tid: &str) -> Option<&'a AboutRowVm> {
            vm.rows.iter().find(|r| r.thread_id == tid)
        }
        assert_eq!(
            by_tid(&clean, "t-live-12").and_then(|r| r.saved_node_id.as_deref()),
            Some("l12-p1")
        );
        assert_eq!(
            by_tid(&clean, "t-live-3").and_then(|r| r.saved_node_id.as_deref()),
            Some("l3-p3")
        );
        assert_eq!(
            by_tid(&clean, "t-saved-12").and_then(|r| r.saved_node_id.as_deref()),
            Some("s12-p1")
        );
        assert_eq!(
            by_tid(&clean, "t-saved-3").and_then(|r| r.saved_node_id.as_deref()),
            Some("s3-p3")
        );

        // Ambiguous cases: gapped [1, 3], duplicate [1, 1], and mixed drives [1 on d1, 2 on d2],
        // each tested with BOTH a verified live destination AND saved-only.
        bench.clock.advance(COOLDOWN_MS + 1);
        bench.drives.set_about_node(
            target(),
            Ok(AboutDriveReply {
                candidates: vec![
                    // Gapped [1, 3] on live thread -> keeps live with saved_node_id = None
                    saved_cand(
                        "l13-p1",
                        "d1",
                        ENVIRONMENT,
                        "p1",
                        "t-live-13",
                        "L13",
                        Some(1),
                        AboutDriveRelation::About,
                    ),
                    saved_cand(
                        "l13-p3",
                        "d1",
                        ENVIRONMENT,
                        "p1",
                        "t-live-13",
                        "L13",
                        Some(3),
                        AboutDriveRelation::About,
                    ),
                    // Gapped [1, 3] on saved-only thread -> omitted!
                    saved_cand(
                        "s13-p1",
                        "d1",
                        "env-other",
                        "p1",
                        "t-saved-13",
                        "Saved 1-3",
                        Some(1),
                        AboutDriveRelation::About,
                    ),
                    saved_cand(
                        "s13-p3",
                        "d1",
                        "env-other",
                        "p1",
                        "t-saved-13",
                        "Saved 1-3",
                        Some(3),
                        AboutDriveRelation::About,
                    ),
                    // Duplicate [1, 1] on live & saved-only
                    saved_cand(
                        "ldup-a",
                        "d1",
                        ENVIRONMENT,
                        "p1",
                        "t-live-dup",
                        "LD",
                        Some(1),
                        AboutDriveRelation::About,
                    ),
                    saved_cand(
                        "ldup-b",
                        "d1",
                        ENVIRONMENT,
                        "p1",
                        "t-live-dup",
                        "LD",
                        Some(1),
                        AboutDriveRelation::About,
                    ),
                    saved_cand(
                        "sdup-a",
                        "d1",
                        "env-other",
                        "p1",
                        "t-saved-dup",
                        "SD",
                        Some(1),
                        AboutDriveRelation::About,
                    ),
                    saved_cand(
                        "sdup-b",
                        "d1",
                        "env-other",
                        "p1",
                        "t-saved-dup",
                        "SD",
                        Some(1),
                        AboutDriveRelation::About,
                    ),
                    // Mixed drives [1 on d1, 2 on d2] on live & saved-only
                    saved_cand(
                        "lmix-1",
                        "d1",
                        ENVIRONMENT,
                        "p1",
                        "t-live-mix",
                        "LM",
                        Some(1),
                        AboutDriveRelation::About,
                    ),
                    saved_cand(
                        "lmix-2",
                        "d2",
                        ENVIRONMENT,
                        "p1",
                        "t-live-mix",
                        "LM",
                        Some(2),
                        AboutDriveRelation::About,
                    ),
                    saved_cand(
                        "smix-1",
                        "d1",
                        "env-other",
                        "p1",
                        "t-saved-mix",
                        "SM",
                        Some(1),
                        AboutDriveRelation::About,
                    ),
                    saved_cand(
                        "smix-2",
                        "d2",
                        "env-other",
                        "p1",
                        "t-saved-mix",
                        "SM",
                        Some(2),
                        AboutDriveRelation::About,
                    ),
                ],
                target_saved: None,
                stamp: "stamp-1".to_owned(),
                partial: false,
                source_freshness: None,
            }),
        );
        let amb = about_node(&bench.companion, valid_input())
            .await
            .expect("ambiguous multipart");
        assert!(
            amb.partial,
            "gapped/duplicate/mixed multipart must set partial"
        );
        for live_tid in ["t-live-13", "t-live-dup", "t-live-mix"] {
            let row = by_tid(&amb, live_tid).expect("verified live row preserved");
            assert!(row.live.is_some());
            assert_eq!(
                row.saved_node_id, None,
                "{live_tid} must drop ambiguous saved id"
            );
        }
        for saved_tid in ["t-saved-13", "t-saved-dup", "t-saved-mix"] {
            assert!(
                by_tid(&amb, saved_tid).is_none(),
                "{saved_tid} with no live destination and ambiguous saved parts must be omitted"
            );
        }
    }

    /// Story 3.4: Barriers AFTER evidence capture AND DURING redaction for
    /// BOTH leader AND joined waiter independently:
    /// 1. Clear index (`invalidate_and_clear` + `notices().moved()`, like `Change::Project`)
    /// 2. Replace with empty subjects keeping the EXACT SAME thread freshness
    /// 3. Introduce a conflicting local row for a previously saved-only row
    /// 4. Change ONLY an incoming edge / drive stamp after scan (without bumping `drives_revision`)
    /// Neither leader nor joined waiter may publish the old row!
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn story_3_4_barriers_after_capture_and_during_redaction_reject_stale_leader_and_waiter()
    {
        use keeper_ports::companion::{Redacted, Redactor};

        #[derive(Clone, Copy, Debug)]
        enum BarrierStage {
            AfterCapture,
            DuringRedaction,
        }

        #[derive(Clone, Copy, Debug)]
        enum MutationKind {
            ClearIndex,
            ReplaceWithEmptySameFreshness,
            IntroduceConflictingLocalRow,
            ChangeOnlyEdgeStamp,
        }

        struct ReleaseOnDrop(Arc<(Mutex<bool>, std::sync::Condvar)>);
        impl Drop for ReleaseOnDrop {
            fn drop(&mut self) {
                let (m, cv) = &*self.0;
                *lock(m) = true;
                cv.notify_all();
            }
        }

        struct TwoPartyRedactor {
            trigger: String,
            armed: AtomicBool,
            arrived: Arc<AtomicUsize>,
            both_arrived: Arc<tokio::sync::Notify>,
            gate: Arc<(Mutex<bool>, std::sync::Condvar)>,
        }

        impl Redactor for TwoPartyRedactor {
            fn redact(&self, text: &str) -> Redacted {
                if self.armed.load(Ordering::SeqCst) && text.contains(&self.trigger) {
                    tokio::task::block_in_place(|| {
                        if self.arrived.fetch_add(1, Ordering::SeqCst) + 1 >= 2 {
                            self.both_arrived.notify_waiters();
                        }
                        let (m, cv) = &*self.gate;
                        let mut released = lock(m);
                        while !*released {
                            released = cv
                                .wait(released)
                                .unwrap_or_else(std::sync::PoisonError::into_inner);
                        }
                    });
                }
                Redacted {
                    text: text.to_owned(),
                    count: 0,
                }
            }
        }

        for stage in [BarrierStage::AfterCapture, BarrierStage::DuringRedaction] {
            for kind in [
                MutationKind::ClearIndex,
                MutationKind::ReplaceWithEmptySameFreshness,
                MutationKind::IntroduceConflictingLocalRow,
                MutationKind::ChangeOnlyEdgeStamp,
            ] {
                let mut script = Script::connected();
                script.projects = vec![project("p1"), project("p-conflict")];
                script.threads = vec![thread("t-live", "p1", 500)];
                let subj = AboutSubjectLink {
                    domain: DOMAIN.to_owned(),
                    node_id: NODE_ID.to_owned(),
                    uri: keeper_link_api::node_link(DOMAIN, NODE_ID),
                };
                script.neighbour_facts.insert(
                    "t-live".to_owned(),
                    NeighbourFacts {
                        explicit_subjects: vec![subj],
                        ..NeighbourFacts::default()
                    },
                );

                let arrived = Arc::new(AtomicUsize::new(0));
                let both_ready = Arc::new(tokio::sync::Notify::new());
                let release_both_gate = Arc::new((Mutex::new(false), std::sync::Condvar::new()));
                let _release_guard = ReleaseOnDrop(Arc::clone(&release_both_gate));
                let redactor = Arc::new(TwoPartyRedactor {
                    trigger: "Live t-live".to_owned(),
                    armed: AtomicBool::new(false),
                    arrived: Arc::clone(&arrived),
                    both_arrived: Arc::clone(&both_ready),
                    gate: Arc::clone(&release_both_gate),
                });

                let bench_run =
                    Bench::redacting(script, Arc::clone(&redactor) as Arc<dyn Redactor>);
                bench_run.clock.set(100_000);
                bench_run.companion.probe().await.expect("probe");
                let snap = Snapshot {
                    environment_id: ENVIRONMENT.to_owned(),
                    sequence: 1,
                    projects: vec![project("p1"), project("p-conflict")],
                    threads: vec![thread("t-live", "p1", 500)],
                    older_settled: 0,
                };
                bench_run.companion.listing(|listing| {
                    listing.replace(snap, 100_000);
                    listing.set_live(true, 100_000);
                });
                bench_run.drives.set_neighbours_stamp("stamp-initial");
                bench_run.drives.verify_subject(SERVER, DOMAIN, NODE_ID);

                // Seed live subject evidence for `t-live`.
                let _ = neighbours::neighbours(
                    &bench_run.companion,
                    NeighboursInput {
                        environment_id: ENVIRONMENT.to_owned(),
                        thread_id: "t-live".to_owned(),
                    },
                )
                .await
                .expect("seed live subject");

                // Seed a saved-only local-env candidate `t-saved-only` (absent from listing)
                // AND an edge-linked saved candidate `t-edge-only`.
                bench_run.drives.set_about_node(
                    target(),
                    Ok(AboutDriveReply {
                        candidates: vec![
                            saved_cand(
                                "saved-conflict-cand",
                                "d1",
                                ENVIRONMENT,
                                "p1",
                                "t-saved-only",
                                "Saved only row",
                                Some(1),
                                AboutDriveRelation::About,
                            ),
                            saved_cand(
                                "saved-edge-cand",
                                "d1",
                                "env-remote",
                                "p1",
                                "t-edge-only",
                                "Edge only row",
                                Some(1),
                                AboutDriveRelation::LinksHere,
                            ),
                        ],
                        target_saved: None,
                        stamp: "stamp-initial".to_owned(),
                        partial: false,
                        source_freshness: None,
                    }),
                );

                match stage {
                    BarrierStage::AfterCapture => {
                        let count = Arc::clone(&arrived);
                        let notify = Arc::clone(&both_ready);
                        let gate = Arc::clone(&release_both_gate);
                        bench_run
                            .companion
                            .about_node()
                            .set_after_capture_hook(Some(Arc::new(move || {
                                tokio::task::block_in_place(|| {
                                    if count.fetch_add(1, Ordering::SeqCst) + 1 >= 2 {
                                        notify.notify_waiters();
                                    }
                                    let (m, cv) = &*gate;
                                    let mut released = lock(m);
                                    while !*released {
                                        released = cv
                                            .wait(released)
                                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                                    }
                                });
                            })));
                    }
                    BarrierStage::DuringRedaction => {
                        redactor.armed.store(true, Ordering::SeqCst);
                    }
                }

                let (scan_entered2, release_scan2) = bench_run.drives.hold_about_node();
                let mut scan_wait2 = Box::pin(scan_entered2.notified());
                scan_wait2.as_mut().enable();

                let mut both_ready_wait = Box::pin(both_ready.notified());
                both_ready_wait.as_mut().enable();

                let c1 = Arc::clone(&bench_run.companion);
                let c2 = Arc::clone(&bench_run.companion);
                let leader = tokio::spawn(async move { about_node(&c1, valid_input()).await });
                tokio::time::timeout(Duration::from_secs(2), scan_wait2)
                    .await
                    .unwrap_or_else(|_| panic!("scan entered ({stage:?}, {kind:?})"));

                // Deterministically wait for waiter to join the exact in-flight scan!
                let mut waiters_rx = bench_run
                    .companion
                    .about_node()
                    .in_flight_waiters_rx()
                    .expect("in-flight active");
                let waiter = tokio::spawn(async move { about_node(&c2, valid_input()).await });
                tokio::time::timeout(Duration::from_secs(2), async {
                    waiters_rx
                        .wait_for(|&n| n >= 1)
                        .await
                        .expect("waiter joined");
                })
                .await
                .unwrap_or_else(|_| panic!("waiter joined ({stage:?}, {kind:?})"));

                // Release scan -> BOTH leader and waiter enter finalize and pause at barrier!
                release_scan2();
                if tokio::time::timeout(Duration::from_secs(2), both_ready_wait)
                    .await
                    .is_err()
                {
                    let (m, cv) = &*release_both_gate;
                    *lock(m) = true;
                    cv.notify_all();
                    let l = leader.await.ok();
                    let w = waiter.await.ok();
                    panic!(
                        "both arrived ({stage:?}, {kind:?}), arrived={}, leader={l:?}, waiter={w:?}",
                        arrived.load(Ordering::SeqCst)
                    );
                }

                // Apply the race mutation while BOTH recipients hold captured evidence!
                match kind {
                    MutationKind::ClearIndex => {
                        bench_run.companion.neighbours().invalidate_and_clear();
                        bench_run.companion.notices().moved();
                    }
                    MutationKind::ReplaceWithEmptySameFreshness => {
                        bench_run.fake.script(|s| {
                            s.neighbour_facts
                                .insert("t-live".to_owned(), NeighbourFacts::default());
                        });
                        bench_run
                            .clock
                            .advance(neighbours::IDENTITY_COOLDOWN_MS + 1);
                        let _ = neighbours::neighbours(
                            &bench_run.companion,
                            NeighboursInput {
                                environment_id: ENVIRONMENT.to_owned(),
                                thread_id: "t-live".to_owned(),
                            },
                        )
                        .await
                        .expect("empty same-freshness refresh");
                    }
                    MutationKind::IntroduceConflictingLocalRow => {
                        let now_ms = bench_run.companion.now_ms();
                        bench_run.companion.listing(|listing| {
                            let _ = listing.apply(
                                2,
                                keeper_ports::companion::Change::Row(Box::new(thread(
                                    "t-saved-only",
                                    "p-conflict",
                                    900,
                                ))),
                                now_ms,
                            );
                        });
                    }
                    MutationKind::ChangeOnlyEdgeStamp => {
                        // Incoming edge changed in replica -> source stamp changes WITHOUT
                        // bumping `drives_revision` or `binding_revision`!
                        bench_run.drives.set_neighbours_stamp("stamp-edge-changed");
                    }
                }

                // Release both paused recipients!
                {
                    let (m, cv) = &*release_both_gate;
                    *lock(m) = true;
                    cv.notify_all();
                }

                let l_res = soon(leader).await.expect("leader join");
                let w_res = soon(waiter).await.expect("waiter join");
                assert_eq!(
                    l_res,
                    Err(Fault::Busy),
                    "leader must reject stale evidence after mutation"
                );
                assert_eq!(
                    w_res,
                    Err(Fault::Busy),
                    "joined waiter must reject stale evidence after mutation"
                );
            }
        }
    }

    /// Story 3.4: A stalled settings database reader (`Switch::on`) never
    /// blocks `about_node.state` or `neighbours.state`; concurrent `rebound()`
    /// obtains both leaf locks immediately, and releasing after deadline
    /// produces zero late success.
    #[tokio::test(start_paused = true)]
    async fn story_3_4_stalled_settings_reader_never_blocks_leaf_lock_or_returns_late() {
        struct BarrierSwitch {
            on: AtomicBool,
            gen: std::sync::atomic::AtomicU64,
            block: AtomicBool,
            entered: Arc<tokio::sync::Notify>,
            gate: Arc<(Mutex<bool>, std::sync::Condvar)>,
            changed: watch::Sender<u64>,
        }
        impl keeper_ports::companion::Switch for BarrierSwitch {
            fn on(&self) -> bool {
                if self.block.swap(false, Ordering::SeqCst) {
                    self.entered.notify_waiters();
                    let (m, cv) = &*self.gate;
                    let mut released = lock(m);
                    while !*released {
                        released = cv
                            .wait(released)
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                    }
                }
                self.on.load(Ordering::SeqCst)
            }
            fn changed(&self) -> keeper_ports::companion::BoxFuture<'static, ()> {
                let mut rx = self.changed.subscribe();
                Box::pin(async move {
                    if rx.changed().await.is_err() {
                        std::future::pending::<()>().await;
                    }
                })
            }
            fn generation(&self) -> u64 {
                self.gen.load(Ordering::SeqCst)
            }
        }

        let entered = Arc::new(tokio::sync::Notify::new());
        let gate = Arc::new((Mutex::new(false), std::sync::Condvar::new()));
        let switch = Arc::new(BarrierSwitch {
            on: AtomicBool::new(true),
            gen: std::sync::atomic::AtomicU64::new(1),
            block: AtomicBool::new(true),
            entered: Arc::clone(&entered),
            gate: Arc::clone(&gate),
            changed: watch::Sender::new(0),
        });
        let drives = Arc::new(keeper_testkit::companion::FixedDrives::default());
        drives.set_neighbours_stamp("stamp-stalled-switch");
        drives.set_about_node(
            target(),
            Ok(AboutDriveReply {
                candidates: vec![saved_cand(
                    "s1",
                    "d1",
                    "env-other",
                    "p1",
                    "t1",
                    "Title",
                    Some(1),
                    AboutDriveRelation::About,
                )],
                target_saved: None,
                stamp: "stamp-stalled-switch".to_owned(),
                partial: false,
                source_freshness: None,
            }),
        );
        let companion = Companion::new(Lent {
            server: Some(Arc::new(FakeCompanionServer::new(Script::connected()))),
            switch: Arc::clone(&switch) as Arc<dyn keeper_ports::companion::Switch>,
            redactor: Arc::new(Planted(Vec::new())),
            clock: Arc::new(FakeClock::at(100_000)),
            history: Arc::new(MemoryHistory::default()),
            drives: Arc::clone(&drives) as Arc<dyn Drives>,
        });

        let mut entered_wait = Box::pin(entered.notified());
        entered_wait.as_mut().enable();
        let c = Arc::clone(&companion);
        let call = tokio::spawn(async move { about_node(&c, valid_input()).await });
        entered_wait.await;

        // Concurrent cancellation & rebind MUST obtain both leaf locks promptly!
        companion.neighbours_rebound();
        companion.about_node().cancel_off();

        tokio::time::advance(DEADLINE + Duration::from_millis(50)).await;
        settle().await;
        assert_eq!(call.await.expect("join"), Err(Fault::AboutTimeout));
        assert!(drives.about_calls().is_empty());

        // Release stalled reader after deadline -> zero late drive work.
        {
            let (m, cv) = &*gate;
            *lock(m) = true;
            cv.notify_all();
        }
        companion.wait_switch_probe_idle().await;
        assert!(drives.about_calls().is_empty());
    }

    /// Story 3.4: Place a barrier specifically in the FINAL `Switch::on()` read
    /// of `finalize_about_node` for BOTH leader AND joined waiter (simultaneously
    /// coalesced AND with the explicitly identified joined waiter paused
    /// independently after the leader completed). Mutate while paused in that
    /// final settings read:
    /// (a) replace same-freshness subject set with empty,
    /// (b) evict a project (both full watch-style eviction and raw listing eviction),
    /// (c) add a conflicting local listing row,
    /// (d) disconnect while the device switch stays on,
    /// (e) remove a sole incoming `okf:links_to` edge without changing visibility
    ///     revision, `binding_revision`, shelf, project, listing, or connection.
    /// Release the settings reader and assert every paused recipient refuses to
    /// publish a stale VM (and for edge-only removal, a fresh read returns empty).
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn story_3_4_final_settings_read_barrier_rejects_stale_leader_and_waiter() {
        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        enum FinalMutation {
            ReplaceSameFreshnessEmpty,
            EvictProjectWithShelfBump,
            EvictProjectRawListing,
            AddConflictingLocalRow,
            DisconnectSwitchStaysOn,
            EdgeOnlyRemovalUnchangedVisibility,
        }

        #[derive(Clone, Copy, Debug)]
        enum RecipientMode {
            BothPausedTogether,
            WaiterPausedIndependently,
        }

        #[derive(Default)]
        struct HookBarrierState {
            seen_leader: bool,
            seen_waiter: bool,
            release_waiter: bool,
            aborted: bool,
        }

        struct ReleaseOnDrop(Arc<(Mutex<bool>, std::sync::Condvar)>);
        impl Drop for ReleaseOnDrop {
            fn drop(&mut self) {
                let (m, cv) = &*self.0;
                *lock(m) = true;
                cv.notify_all();
            }
        }

        struct ReleaseHookState(Arc<(Mutex<HookBarrierState>, std::sync::Condvar)>);
        impl Drop for ReleaseHookState {
            fn drop(&mut self) {
                let (m, cv) = &*self.0;
                let mut st = lock(m);
                st.seen_leader = true;
                st.seen_waiter = true;
                st.release_waiter = true;
                st.aborted = true;
                cv.notify_all();
            }
        }

        struct ArmableBarrierSwitch {
            on: AtomicBool,
            gen: std::sync::atomic::AtomicU64,
            armed: AtomicBool,
            entered: Arc<tokio::sync::Notify>,
            gate: Arc<(Mutex<bool>, std::sync::Condvar)>,
            changed: watch::Sender<u64>,
        }

        impl keeper_ports::companion::Switch for ArmableBarrierSwitch {
            fn on(&self) -> bool {
                if self.armed.swap(false, Ordering::SeqCst) {
                    self.entered.notify_waiters();
                    let (m, cv) = &*self.gate;
                    let mut released = lock(m);
                    while !*released {
                        released = cv
                            .wait(released)
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                    }
                }
                self.on.load(Ordering::SeqCst)
            }
            fn changed(&self) -> keeper_ports::companion::BoxFuture<'static, ()> {
                let mut rx = self.changed.subscribe();
                Box::pin(async move {
                    if rx.changed().await.is_err() {
                        std::future::pending::<()>().await;
                    }
                })
            }
            fn generation(&self) -> u64 {
                self.gen.load(Ordering::SeqCst)
            }
        }

        for mode in [
            RecipientMode::BothPausedTogether,
            RecipientMode::WaiterPausedIndependently,
        ] {
            for mutation in [
                FinalMutation::ReplaceSameFreshnessEmpty,
                FinalMutation::EvictProjectWithShelfBump,
                FinalMutation::EvictProjectRawListing,
                FinalMutation::AddConflictingLocalRow,
                FinalMutation::DisconnectSwitchStaysOn,
                FinalMutation::EdgeOnlyRemovalUnchangedVisibility,
            ] {
                let mut script = Script::connected();
                script.projects = vec![project("p1"), project("p-conflict")];
                script.threads = vec![thread("t-live", "p1", 500)];
                let subj = AboutSubjectLink {
                    domain: DOMAIN.to_owned(),
                    node_id: NODE_ID.to_owned(),
                    uri: keeper_link_api::node_link(DOMAIN, NODE_ID),
                };
                if mutation != FinalMutation::EdgeOnlyRemovalUnchangedVisibility {
                    script.neighbour_facts.insert(
                        "t-live".to_owned(),
                        NeighbourFacts {
                            explicit_subjects: vec![subj],
                            ..NeighbourFacts::default()
                        },
                    );
                }

                let switch_entered = Arc::new(tokio::sync::Notify::new());
                let switch_gate = Arc::new((Mutex::new(false), std::sync::Condvar::new()));
                let _release_switch = ReleaseOnDrop(Arc::clone(&switch_gate));
                let switch = Arc::new(ArmableBarrierSwitch {
                    on: AtomicBool::new(true),
                    gen: std::sync::atomic::AtomicU64::new(1),
                    armed: AtomicBool::new(false),
                    entered: Arc::clone(&switch_entered),
                    gate: Arc::clone(&switch_gate),
                    changed: watch::Sender::new(0),
                });
                let fake = Arc::new(FakeCompanionServer::new(script));
                let clock = Arc::new(FakeClock::at(100_000));
                let drives = Arc::new(keeper_testkit::companion::FixedDrives::default());
                let companion = Companion::new(Lent {
                    server: Some(
                        Arc::clone(&fake) as Arc<dyn keeper_ports::companion::CompanionServer>
                    ),
                    switch: Arc::clone(&switch) as Arc<dyn keeper_ports::companion::Switch>,
                    redactor: Arc::new(Planted(Vec::new())),
                    clock: Arc::clone(&clock) as Arc<dyn keeper_ports::companion::Clock>,
                    history: Arc::new(MemoryHistory::default()),
                    drives: Arc::clone(&drives) as Arc<dyn Drives>,
                });

                companion.probe().await.expect("probe");
                let snap = Snapshot {
                    environment_id: ENVIRONMENT.to_owned(),
                    sequence: 1,
                    projects: vec![project("p1"), project("p-conflict")],
                    threads: vec![thread("t-live", "p1", 500)],
                    older_settled: 0,
                };
                companion.listing(|listing| {
                    listing.replace(snap, 100_000);
                    listing.set_live(true, 100_000);
                });
                drives.set_neighbours_stamp("stamp-final-barrier");
                drives.verify_subject(SERVER, DOMAIN, NODE_ID);

                if mutation != FinalMutation::EdgeOnlyRemovalUnchangedVisibility {
                    // Seed live subject evidence for `t-live`.
                    let _ = neighbours::neighbours(
                        &companion,
                        NeighboursInput {
                            environment_id: ENVIRONMENT.to_owned(),
                            thread_id: "t-live".to_owned(),
                        },
                    )
                    .await
                    .expect("seed live subject");
                }

                // Seed the saved candidate(s): for edge-only removal, qualify
                // solely by one incoming `okf:links_to` edge; for the other
                // cases, seed a local-env saved-only candidate absent from listing.
                let initial_candidate =
                    if mutation == FinalMutation::EdgeOnlyRemovalUnchangedVisibility {
                        saved_cand(
                            "saved-edge-cand",
                            "d1",
                            "env-remote",
                            "p1",
                            "t-edge-only",
                            "Saved edge-only row",
                            Some(1),
                            AboutDriveRelation::LinksHere,
                        )
                    } else {
                        saved_cand(
                            "saved-local-cand",
                            "d1",
                            ENVIRONMENT,
                            "p1",
                            "t-saved-only",
                            "Saved local row",
                            Some(1),
                            AboutDriveRelation::About,
                        )
                    };
                drives.set_about_node(
                    target(),
                    Ok(AboutDriveReply {
                        candidates: vec![initial_candidate],
                        target_saved: None,
                        stamp: "stamp-final-barrier".to_owned(),
                        partial: false,
                        source_freshness: None,
                    }),
                );

                // Synchronize recipients right before the FINAL `Switch::on()` read,
                // explicitly distinguishing leader (`is_waiter == false`) from
                // joined waiter (`is_waiter == true`).
                let hook_gate = Arc::new((
                    Mutex::new(HookBarrierState::default()),
                    std::sync::Condvar::new(),
                ));
                let _release_hook = ReleaseHookState(Arc::clone(&hook_gate));
                let waiter_parked_notify = Arc::new(tokio::sync::Notify::new());

                match mode {
                    RecipientMode::BothPausedTogether => {
                        let sw = Arc::clone(&switch);
                        let gate = Arc::clone(&hook_gate);
                        companion
                            .about_node()
                            .set_before_final_switch_hook(Some(Arc::new(move |is_waiter| {
                                tokio::task::block_in_place(|| {
                                    let (m, cv) = &*gate;
                                    let mut st = lock(m);
                                    if is_waiter {
                                        st.seen_waiter = true;
                                    } else {
                                        st.seen_leader = true;
                                    }
                                    if st.seen_leader && st.seen_waiter {
                                        // Both leader and joined waiter finished drive stamp check!
                                        // Arm barrier right before BOTH enter final Switch::on().
                                        sw.armed.store(true, Ordering::SeqCst);
                                        cv.notify_all();
                                    } else {
                                        while !(st.seen_leader && st.seen_waiter) {
                                            st = cv
                                                .wait(st)
                                                .unwrap_or_else(std::sync::PoisonError::into_inner);
                                        }
                                    }
                                });
                            })));
                    }
                    RecipientMode::WaiterPausedIndependently => {
                        let sw = Arc::clone(&switch);
                        let gate = Arc::clone(&hook_gate);
                        let arrived_notify = Arc::clone(&waiter_parked_notify);
                        companion
                            .about_node()
                            .set_before_final_switch_hook(Some(Arc::new(move |is_waiter| {
                                if !is_waiter {
                                    // Explicitly identify leader: completes cleanly before mutation.
                                    let (m, _) = &*gate;
                                    lock(m).seen_leader = true;
                                    return;
                                }
                                // Explicitly identify joined waiter: park until leader has
                                // returned `Ok`, then arm barrier for the waiter's OWN final read.
                                tokio::task::block_in_place(|| {
                                    let (m, cv) = &*gate;
                                    let mut st = lock(m);
                                    st.seen_waiter = true;
                                    arrived_notify.notify_waiters();
                                    while !st.release_waiter {
                                        st = cv
                                            .wait(st)
                                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                                    }
                                    if !st.aborted {
                                        sw.armed.store(true, Ordering::SeqCst);
                                    }
                                });
                            })));
                    }
                }

                let (scan_entered, release_scan) = drives.hold_about_node();
                let mut scan_wait = Box::pin(scan_entered.notified());
                scan_wait.as_mut().enable();

                let mut switch_entered_wait = Box::pin(switch_entered.notified());
                switch_entered_wait.as_mut().enable();
                let mut waiter_parked_wait = Box::pin(waiter_parked_notify.notified());
                waiter_parked_wait.as_mut().enable();

                let c1 = Arc::clone(&companion);
                let c2 = Arc::clone(&companion);
                let leader = tokio::spawn(async move { about_node(&c1, valid_input()).await });
                tokio::time::timeout(Duration::from_secs(2), scan_wait)
                    .await
                    .unwrap_or_else(|_| panic!("scan entered ({mode:?}, {mutation:?})"));

                let mut waiters_rx = companion
                    .about_node()
                    .in_flight_waiters_rx()
                    .expect("in-flight active");
                let waiter = tokio::spawn(async move { about_node(&c2, valid_input()).await });
                tokio::time::timeout(Duration::from_secs(2), async {
                    waiters_rx
                        .wait_for(|&n| n >= 1)
                        .await
                        .expect("waiter joined");
                })
                .await
                .unwrap_or_else(|_| panic!("waiter joined ({mode:?}, {mutation:?})"));

                release_scan();

                enum PendingRecipients {
                    Both(
                        tokio::task::JoinHandle<Result<AboutNodeVm, Fault>>,
                        tokio::task::JoinHandle<Result<AboutNodeVm, Fault>>,
                    ),
                    JoinedWaiter(tokio::task::JoinHandle<Result<AboutNodeVm, Fault>>),
                }

                let pending = match mode {
                    RecipientMode::BothPausedTogether => {
                        tokio::time::timeout(Duration::from_secs(2), switch_entered_wait)
                            .await
                            .unwrap_or_else(|_| {
                                panic!("final switch entered ({mode:?}, {mutation:?})")
                            });
                        // Confirm the second recipient ALSO coalesced into the final settings read!
                        let mut probe_waiters_rx = companion
                            .switch_probe_waiters_rx()
                            .expect("final switch probe active");
                        tokio::time::timeout(Duration::from_secs(2), async {
                            probe_waiters_rx
                                .wait_for(|&n| n >= 1)
                                .await
                                .expect("second recipient joined final switch probe");
                        })
                        .await
                        .unwrap_or_else(|_| {
                            panic!(
                                "both recipients paused in final switch ({mode:?}, {mutation:?})"
                            )
                        });
                        PendingRecipients::Both(leader, waiter)
                    }
                    RecipientMode::WaiterPausedIndependently => {
                        // Wait for the explicitly identified joined waiter to park at
                        // `before_final_switch_hook` AND await the leader directly
                        // (no `select!`) to prove the leader completed cleanly while
                        // the joined waiter itself holds the independent final barrier.
                        tokio::time::timeout(Duration::from_secs(2), waiter_parked_wait)
                            .await
                            .unwrap_or_else(|_| {
                                panic!("joined waiter reached hook ({mode:?}, {mutation:?})")
                            });
                        let leader_res = soon(leader).await.expect("leader join");
                        let leader_vm = leader_res.unwrap_or_else(|err| {
                            panic!(
                                "leader must complete cleanly before mutation ({mutation:?}): {err:?}"
                            )
                        });
                        if mutation == FinalMutation::EdgeOnlyRemovalUnchangedVisibility {
                            assert_eq!(leader_vm.rows.len(), 1);
                            assert_eq!(leader_vm.rows[0].thread_id, "t-edge-only");
                            assert_eq!(leader_vm.rows[0].relation, AboutRelation::LinksHere);
                        }

                        // Release the explicitly identified joined waiter into its OWN
                        // final `Switch::on()` read.
                        {
                            let (m, cv) = &*hook_gate;
                            lock(m).release_waiter = true;
                            cv.notify_all();
                        }
                        tokio::time::timeout(Duration::from_secs(2), switch_entered_wait)
                            .await
                            .unwrap_or_else(|_| {
                                panic!(
                                    "joined waiter independent final switch entered ({mode:?}, {mutation:?})"
                                )
                            });
                        PendingRecipients::JoinedWaiter(waiter)
                    }
                };

                let binding_rev_before = drives.binding_revision();
                let drives_rev_before = companion.notices().drives_revision();
                let shelf_rev_before = companion.notices().revision();

                // Mutate while paused specifically inside the FINAL Switch::on() read!
                match mutation {
                    FinalMutation::ReplaceSameFreshnessEmpty => {
                        companion.neighbours().replace_thread_subjects_for_test(
                            companion.connection_generation(),
                            companion.drives().binding_revision(),
                            ENVIRONMENT,
                            "t-live",
                            SubjectThreadFreshness {
                                project_id: "p1".to_owned(),
                                updated_at_ms: 500,
                                active: false,
                                finished_run_id: None,
                                archived: false,
                            },
                            false,
                            Vec::new(),
                        );
                    }
                    FinalMutation::EvictProjectWithShelfBump => {
                        let now_ms = companion.now_ms();
                        companion.listing(|listing| {
                            let _ = listing.apply(
                                2,
                                keeper_ports::companion::Change::ProjectGone("p1".to_owned()),
                                now_ms,
                            );
                        });
                        companion.neighbours().invalidate_and_clear();
                        companion.notices().moved();
                    }
                    FinalMutation::EvictProjectRawListing => {
                        let now_ms = companion.now_ms();
                        companion.listing(|listing| {
                            let _ = listing.apply(
                                2,
                                keeper_ports::companion::Change::ProjectGone("p1".to_owned()),
                                now_ms,
                            );
                        });
                    }
                    FinalMutation::AddConflictingLocalRow => {
                        let now_ms = companion.now_ms();
                        companion.listing(|listing| {
                            let _ = listing.apply(
                                2,
                                keeper_ports::companion::Change::Row(Box::new(thread(
                                    "t-saved-only",
                                    "p-conflict",
                                    900,
                                ))),
                                now_ms,
                            );
                        });
                    }
                    FinalMutation::DisconnectSwitchStaysOn => {
                        let now_ms = companion.now_ms();
                        companion.notices().connection_is(Connection::Disconnected);
                        companion.listing(|listing| listing.set_live(false, now_ms));
                        companion
                            .neighbours()
                            .fence_and_clear(CompanionReason::NotConnected);
                        companion.bump_connection_generation();
                    }
                    FinalMutation::EdgeOnlyRemovalUnchangedVisibility => {
                        // Simulate edge-only removal: replica rows/outbox advance
                        // (changing the drive stamp) while visibility revision,
                        // `binding_revision`, shelf, project, listing, and
                        // connection all stay completely unchanged.
                        drives.set_neighbours_stamp("stamp-after-edge-removed");
                        drives.set_about_node(
                            target(),
                            Ok(AboutDriveReply {
                                candidates: Vec::new(),
                                target_saved: None,
                                stamp: "stamp-after-edge-removed".to_owned(),
                                partial: false,
                                source_freshness: None,
                            }),
                        );
                        assert_eq!(drives.binding_revision(), binding_rev_before);
                        assert_eq!(companion.notices().drives_revision(), drives_rev_before);
                        assert_eq!(companion.notices().revision(), shelf_rev_before);
                    }
                }

                // Release the final settings read barrier (device switch stays ON!).
                {
                    let (m, cv) = &*switch_gate;
                    *lock(m) = true;
                    cv.notify_all();
                }

                let expected_err = match mutation {
                    FinalMutation::DisconnectSwitchStaysOn => {
                        Err(Fault::Unavailable(CompanionReason::NotConnected))
                    }
                    _ => Err(Fault::Busy),
                };

                match pending {
                    PendingRecipients::Both(leader, waiter) => {
                        let l_res = soon(leader).await.expect("leader join");
                        let w_res = soon(waiter).await.expect("waiter join");
                        assert_eq!(
                            l_res, expected_err,
                            "leader must reject stale VM ({mode:?}, {mutation:?})"
                        );
                        assert_eq!(
                            w_res, expected_err,
                            "waiter must reject stale VM ({mode:?}, {mutation:?})"
                        );
                    }
                    PendingRecipients::JoinedWaiter(paused_waiter) => {
                        let paused_res = soon(paused_waiter).await.expect("joined waiter join");
                        assert_eq!(
                            paused_res, expected_err,
                            "independently paused joined waiter must reject stale VM ({mutation:?})"
                        );
                    }
                }

                if mutation == FinalMutation::EdgeOnlyRemovalUnchangedVisibility {
                    companion.about_node().set_before_final_switch_hook(None);
                    clock.advance(COOLDOWN_MS + 1);
                    let fresh = about_node(&companion, valid_input())
                        .await
                        .expect("fresh read after edge removal");
                    assert!(
                        fresh.rows.is_empty(),
                        "fresh read after edge-only removal must be empty ({mode:?}): {fresh:?}"
                    );
                }
            }
        }
    }

    /// Story 3.4: Stalling `Switch::on()` at a barrier and flooding identical
    /// AND competing keys across deadlines keeps active and spawned blocking
    /// settings jobs strictly bounded (`<= 1`), refuses callers promptly at
    /// their deadlines, and recovers cleanly once the barrier releases.
    #[tokio::test(start_paused = true)]
    async fn story_3_4_stalled_settings_reader_bounds_blocking_jobs_under_flood() {
        struct CountingBarrierSwitch {
            on: AtomicBool,
            gen: std::sync::atomic::AtomicU64,
            block: AtomicBool,
            active: Arc<AtomicUsize>,
            peak_active: Arc<AtomicUsize>,
            total_spawned: Arc<AtomicUsize>,
            entered: Arc<tokio::sync::Notify>,
            gate: Arc<(Mutex<bool>, std::sync::Condvar)>,
            changed: watch::Sender<u64>,
        }

        impl keeper_ports::companion::Switch for CountingBarrierSwitch {
            fn on(&self) -> bool {
                self.total_spawned.fetch_add(1, Ordering::SeqCst);
                let now_active = self.active.fetch_add(1, Ordering::SeqCst) + 1;
                let mut prev = self.peak_active.load(Ordering::SeqCst);
                while now_active > prev {
                    match self.peak_active.compare_exchange_weak(
                        prev,
                        now_active,
                        Ordering::SeqCst,
                        Ordering::SeqCst,
                    ) {
                        Ok(_) => break,
                        Err(actual) => prev = actual,
                    }
                }
                if self.block.load(Ordering::SeqCst) {
                    self.entered.notify_waiters();
                    let (m, cv) = &*self.gate;
                    let mut released = lock(m);
                    while !*released {
                        released = cv
                            .wait(released)
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                    }
                }
                self.active.fetch_sub(1, Ordering::SeqCst);
                self.on.load(Ordering::SeqCst)
            }
            fn changed(&self) -> keeper_ports::companion::BoxFuture<'static, ()> {
                let mut rx = self.changed.subscribe();
                Box::pin(async move {
                    if rx.changed().await.is_err() {
                        std::future::pending::<()>().await;
                    }
                })
            }
            fn generation(&self) -> u64 {
                self.gen.load(Ordering::SeqCst)
            }
        }

        struct ReleaseOnDrop(Arc<(Mutex<bool>, std::sync::Condvar)>);
        impl Drop for ReleaseOnDrop {
            fn drop(&mut self) {
                let (m, cv) = &*self.0;
                *lock(m) = true;
                cv.notify_all();
            }
        }

        let active = Arc::new(AtomicUsize::new(0));
        let peak_active = Arc::new(AtomicUsize::new(0));
        let total_spawned = Arc::new(AtomicUsize::new(0));
        let entered = Arc::new(tokio::sync::Notify::new());
        let gate = Arc::new((Mutex::new(false), std::sync::Condvar::new()));
        let _release_on_drop = ReleaseOnDrop(Arc::clone(&gate));
        let switch = Arc::new(CountingBarrierSwitch {
            on: AtomicBool::new(true),
            gen: std::sync::atomic::AtomicU64::new(1),
            block: AtomicBool::new(true),
            active: Arc::clone(&active),
            peak_active: Arc::clone(&peak_active),
            total_spawned: Arc::clone(&total_spawned),
            entered: Arc::clone(&entered),
            gate: Arc::clone(&gate),
            changed: watch::Sender::new(0),
        });
        let drives = Arc::new(keeper_testkit::companion::FixedDrives::default());
        drives.set_neighbours_stamp("stamp-flood");
        drives.set_about_node(
            target(),
            Ok(AboutDriveReply {
                candidates: vec![saved_cand(
                    "s-ok",
                    "d1",
                    "env-other",
                    "p1",
                    "t-ok",
                    "Recovered row",
                    Some(1),
                    AboutDriveRelation::About,
                )],
                target_saved: None,
                stamp: "stamp-flood".to_owned(),
                partial: false,
                source_freshness: None,
            }),
        );
        let clock = Arc::new(FakeClock::at(100_000));
        let companion = Companion::new(Lent {
            server: Some(Arc::new(FakeCompanionServer::new(Script::connected()))),
            switch: Arc::clone(&switch) as Arc<dyn keeper_ports::companion::Switch>,
            redactor: Arc::new(Planted(Vec::new())),
            clock: Arc::clone(&clock) as Arc<dyn keeper_ports::companion::Clock>,
            history: Arc::new(MemoryHistory::default()),
            drives: Arc::clone(&drives) as Arc<dyn Drives>,
        });

        let competing_node = "01JNODE0000000000000000099";
        let mut entered_wait = Box::pin(entered.notified());
        entered_wait.as_mut().enable();

        // Wave 1: 12 concurrent calls across identical AND competing keys plus neighbours.
        let mut wave1 = Vec::new();
        for i in 0..10 {
            let c = Arc::clone(&companion);
            let node_id = if i % 2 == 0 { NODE_ID } else { competing_node };
            wave1.push(tokio::spawn(async move {
                about_node(
                    &c,
                    AboutNodeInput {
                        server: SERVER.to_owned(),
                        domain: DOMAIN.to_owned(),
                        node_id: node_id.to_owned(),
                    },
                )
                .await
            }));
        }
        let mut wave1_neighbours = Vec::new();
        for i in 0..2 {
            let c = Arc::clone(&companion);
            wave1_neighbours.push(tokio::spawn(async move {
                neighbours::neighbours(
                    &c,
                    NeighboursInput {
                        environment_id: ENVIRONMENT.to_owned(),
                        thread_id: format!("t-flood-{i}"),
                    },
                )
                .await
            }));
        }

        entered_wait.await;
        settle().await;
        assert_eq!(active.load(Ordering::SeqCst), 1);
        assert_eq!(peak_active.load(Ordering::SeqCst), 1);
        assert_eq!(total_spawned.load(Ordering::SeqCst), 1);

        // Expire Wave 1 deadlines while settings reader stays stalled.
        tokio::time::advance(neighbours::DEADLINE + Duration::from_millis(50)).await;
        settle().await;
        for handle in wave1 {
            assert_eq!(handle.await.expect("join"), Err(Fault::AboutTimeout));
        }
        for handle in wave1_neighbours {
            assert_eq!(
                handle.await.expect("join"),
                Err(Fault::Unavailable(CompanionReason::NotRunning))
            );
        }

        // Wave 2: 10 MORE sequential/concurrent calls AFTER Wave 1 timed out while still stalled!
        let mut wave2 = Vec::new();
        for i in 0..10 {
            let c = Arc::clone(&companion);
            let node_id = if i % 2 == 0 { NODE_ID } else { competing_node };
            wave2.push(tokio::spawn(async move {
                about_node(
                    &c,
                    AboutNodeInput {
                        server: SERVER.to_owned(),
                        domain: DOMAIN.to_owned(),
                        node_id: node_id.to_owned(),
                    },
                )
                .await
            }));
        }
        settle().await;
        tokio::time::advance(DEADLINE + Duration::from_millis(50)).await;
        settle().await;
        for handle in wave2 {
            assert_eq!(handle.await.expect("join"), Err(Fault::AboutTimeout));
        }

        // Fixed bound proof: across 22 flooded calls over 2 deadline waves, AT MOST 1 blocking
        // settings job was ever active or spawned!
        assert_eq!(
            peak_active.load(Ordering::SeqCst),
            1,
            "active settings jobs must never exceed 1"
        );
        assert_eq!(
            total_spawned.load(Ordering::SeqCst),
            1,
            "flooded calls while stalled must coalesce onto the single in-flight probe"
        );
        assert!(drives.about_calls().is_empty());

        // Release barrier and confirm clean recovery under real wall-clock time!
        switch.block.store(false, Ordering::SeqCst);
        {
            let (m, cv) = &*gate;
            *lock(m) = true;
            cv.notify_all();
        }
        companion.wait_switch_probe_idle().await;
        assert_eq!(active.load(Ordering::SeqCst), 0);

        tokio::time::resume();
        clock.advance(COOLDOWN_MS + 1);
        let recovered = about_node(&companion, valid_input())
            .await
            .expect("clean recovery after stalled switch release");
        assert_eq!(recovered.rows.len(), 1);
        assert_eq!(recovered.rows[0].thread_id, "t-ok");
        assert!(
            peak_active.load(Ordering::SeqCst) <= 1,
            "peak active settings jobs must remain <= 1 after recovery"
        );
    }
}
