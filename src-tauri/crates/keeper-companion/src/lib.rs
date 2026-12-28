//! The companion module (CO/AD-3): keeper beside the person's own
//! coding-agent server on this device, through
//! [`keeper_ports::companion::CompanionServer`].
//!
//! [`Companion`] is the module's state. The composition root makes **one** per
//! data directory and hands it to every composition of the module, so what it
//! holds — the server's list, the index's and history's own state, whoever
//! waits for a change — outlives a new binding to this device's domains. It
//! lends it what [`Lent`] names; with no server composed every operation says
//! the companion is not available.
//!
//! **Closed doors (CO/AD-2).** While the switch is off the module asks the
//! server nothing, and what it was asking stops at once: everything goes
//! through [`Companion::ask`], which reads the switch before it asks, drops
//! the call the moment the switch goes off, and looks again before it answers.
//!
//! **The run.** [`Companion::follow`] starts the index and history when the
//! switch goes on ([`Companion::start`]) and stops them when it goes off
//! ([`Companion::stop`]). They speak to each other only through [`Notices`]
//! and the shared [`Listing`].
//!
//! One file per concern. [`index`] and [`organize`] are the list's story,
//! [`history`] the saved conversations'; the rest is the contract both stand
//! on.

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use keeper_companion_api::CompanionReason;
use keeper_ports::companion::{
    Clock, CompanionServer, Drives, History, Redacted, Redactor, ServerFacts, Switch,
};

pub mod about_node;
mod ask;
pub mod connect;
pub mod health;
pub mod history;
pub mod index;
pub mod listing;
pub mod machines;
pub mod neighbours;
pub mod notices;
pub mod organize;
pub mod run;
pub mod saved;
pub mod send;
pub mod settings;
pub mod speech;
pub mod status;
pub mod transcript;
pub mod window;
pub mod workflows;

#[cfg(feature = "module")]
pub mod module;

pub use health::Health;
pub use listing::Listing;
pub use notices::{Connection, Notice, Notices, Subscriber};
pub use run::{Running, Stop};

/// What the composition root lends the module.
#[derive(Clone)]
pub struct Lent {
    /// The person's server, or `None` while this build composes none.
    pub server: Option<Arc<dyn CompanionServer>>,
    pub switch: Arc<dyn Switch>,
    pub redactor: Arc<dyn Redactor>,
    pub clock: Arc<dyn Clock>,
    pub history: Arc<dyn History>,
    pub drives: Arc<dyn Drives>,
}

/// Why a call was not answered.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Fault {
    /// Not available now (`UNAVAILABLE`), for this reason, with its sentence.
    Unavailable(CompanionReason),
    /// The server refused it (`REFUSED`), in one sentence that has passed the
    /// redactor.
    Refused(String),
    /// The person must say yes first (`REFUSED`): no code was issued.
    AskFirst,
    /// The server holds no such conversation (`NOT_FOUND`).
    UnknownThread,
    /// The local companion server has not paired with the linked environment (`UNAVAILABLE`).
    LinkNotPaired,
    /// The linked environment's machine did not answer (asleep or offline; `UNAVAILABLE`).
    PeerUnreachable,
    /// The link to that environment has run out (`UNAVAILABLE`).
    LinkExpired,
    /// The linked environment does not take the link any more (`UNAVAILABLE`).
    LinkRefused,
    /// The linked environment's server does not give this (`UNAVAILABLE`).
    LinkTooOld,
    /// The conversation is on another machine, which keeper changes nothing on
    /// (`REFUSED`).
    OtherMachine,
    /// A neighbour lookup missed cache during the cooldown window or while
    /// another lookup is already in flight (`REFUSED`).
    Busy,
    /// `companion.about_node` could not verify or read the requested target
    /// node (`NOT_FOUND`).
    AboutNodeUnavailable,
    /// `companion.about_node` exceeded its shared wall-clock deadline
    /// (`UNAVAILABLE`).
    AboutTimeout,
    /// Local speech dictation failed or was refused (CV/AD-14, C2-REQ-21).
    Speech {
        kind: speech::SpeechRefusal,
        sentence: String,
    },
    /// An input the operation cannot take (`INVALID_ARGUMENT`): the field
    /// and what is wrong with it.
    Invalid { field: &'static str, detail: String },
}

impl Fault {
    /// What a log may hold of it: which one it is, in keeper's own word, never
    /// the server's sentence, which may name a conversation.
    #[must_use]
    pub fn word(&self) -> &'static str {
        match self {
            Self::Unavailable(reason) => reason.as_str(),
            Self::Refused(_) => keeper_companion_api::SERVER_REFUSED,
            Self::AskFirst => keeper_companion_api::ASK_FIRST,
            Self::UnknownThread => keeper_companion_api::UNKNOWN_THREAD,
            Self::LinkNotPaired => keeper_companion_api::LINK_NOT_PAIRED,
            Self::PeerUnreachable => keeper_companion_api::PEER_UNREACHABLE,
            Self::LinkExpired => keeper_companion_api::LINK_EXPIRED,
            Self::LinkRefused => keeper_companion_api::LINK_REFUSED,
            Self::LinkTooOld => keeper_companion_api::LINK_TOO_OLD,
            Self::OtherMachine => keeper_companion_api::OTHER_MACHINE,
            Self::Busy => keeper_companion_api::NEIGHBOURS_BUSY,
            Self::AboutNodeUnavailable => keeper_companion_api::ABOUT_NODE_UNAVAILABLE,
            Self::AboutTimeout => keeper_companion_api::ABOUT_TIMEOUT,
            Self::Speech { kind, .. } => kind.as_str(),
            Self::Invalid { field, .. } => field,
        }
    }
}

type SwitchGen = (u64, u64);
type SwitchProbeOutcome = Option<Result<(bool, SwitchGen), ()>>;

struct SwitchProbeFlight {
    gen_before: SwitchGen,
    done: tokio::sync::watch::Sender<SwitchProbeOutcome>,
    #[cfg(any(test, feature = "test-support"))]
    waiters: tokio::sync::watch::Sender<usize>,
}

/// Bounded, single-flight coalesced authoritative `Switch::on()` reader.
///
/// Holds a single semaphore permit inside `spawn_blocking` until `Switch::on()`
/// actually returns (or unwinds), so concurrent and repeated calls coalesce
/// without spawning unbounded blocking work even when the settings reader
/// stalls past caller deadlines.
///
/// Lock order: `state` is a strict leaf lock — never acquires any other lock
/// and never performs blocking I/O.
struct SwitchProbeSlot {
    state: Mutex<Option<Arc<SwitchProbeFlight>>>,
    permit: Arc<tokio::sync::Semaphore>,
}

impl Default for SwitchProbeSlot {
    fn default() -> Self {
        Self {
            state: Mutex::new(None),
            permit: Arc::new(tokio::sync::Semaphore::new(1)),
        }
    }
}

impl SwitchProbeSlot {
    /// `flight` ends, and its permit is free with it: whoever finds no flight
    /// to join takes the permit, never waits behind another who just did.
    fn end_flight(
        &self,
        flight: &Arc<SwitchProbeFlight>,
        permit: Option<tokio::sync::OwnedSemaphorePermit>,
    ) {
        let mut state = lock(&self.state);
        if state.as_ref().is_some_and(|cur| Arc::ptr_eq(cur, flight)) {
            *state = None;
        }
        drop(permit);
    }
}

struct SwitchProbeWorkerGuard {
    slot: Arc<SwitchProbeSlot>,
    flight: Arc<SwitchProbeFlight>,
    permit: Option<tokio::sync::OwnedSemaphorePermit>,
    published: bool,
}

impl Drop for SwitchProbeWorkerGuard {
    fn drop(&mut self) {
        if !self.published {
            self.slot.end_flight(&self.flight, self.permit.take());
            let _ = self.flight.done.send_replace(Some(Err(())));
        }
    }
}

/// The module's state, one per data directory.
pub struct Companion {
    lent: Lent,
    /// Serializes `connect`, `disconnect`, and `other_machines` across their
    /// credential and state transitions so concurrent calls cannot interleave
    /// a list switch-on between list and primary revocation (Core-B1).
    access_gate: tokio::sync::Mutex<()>,
    /// What the server said of itself last, since the switch went on.
    facts: Arc<Mutex<Option<ServerFacts>>>,
    listing: Arc<Mutex<Listing>>,
    notices: Notices,
    health: Health,
    index: Arc<index::Slot>,
    history: history::Slot,
    transcripts: transcript::Slot,
    workflows: workflows::Slot,
    neighbours: Arc<neighbours::Slot>,
    about_node: Arc<about_node::Slot>,
    connection_gen: Arc<AtomicU64>,
    /// Monotonic local switch/off fence bumped synchronously on stop/off and
    /// when an authoritative switch read observes off (Story 3.4).
    switch_gen: Arc<AtomicU64>,
    /// Single-flight coalesced, single-permit bounded authoritative switch probe.
    switch_probe: Arc<SwitchProbeSlot>,
}

pub(crate) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl Companion {
    #[must_use]
    pub fn new(lent: Lent) -> Arc<Self> {
        Arc::new(Self {
            lent,
            access_gate: tokio::sync::Mutex::new(()),
            facts: Arc::new(Mutex::default()),
            listing: Arc::new(Mutex::default()),
            notices: Notices::default(),
            health: Health::default(),
            index: Arc::new(index::Slot::default()),
            history: history::Slot::default(),
            transcripts: transcript::Slot::default(),
            workflows: workflows::Slot::default(),
            neighbours: Arc::new(neighbours::Slot::default()),
            about_node: Arc::new(about_node::Slot::default()),
            connection_gen: Arc::new(AtomicU64::new(0)),
            switch_gen: Arc::new(AtomicU64::new(0)),
            switch_probe: Arc::new(SwitchProbeSlot::default()),
        })
    }

    /// Whether a companion server provider is composed in this build.
    #[must_use]
    pub fn has_server(&self) -> bool {
        self.lent.server.is_some()
    }

    /// Whether the device switch is on now.
    #[must_use]
    pub fn switched_on(&self) -> bool {
        self.lent.switch.on()
    }

    /// Cheap, non-blocking monotonic switch generation combining this
    /// companion's local off-fence counter with the lent [`Switch`]'s own
    /// synchronized generation. Never locks a database or performs blocking
    /// I/O (Story 3.4).
    #[must_use]
    pub(crate) fn switch_generation(&self) -> (u64, u64) {
        (
            self.switch_gen.load(Ordering::SeqCst),
            self.lent.switch.generation(),
        )
    }

    /// Bump the local synchronized switch fence counter without touching any
    /// settings database (Story 3.4).
    pub(crate) fn bump_switch_generation(&self) {
        self.switch_gen.fetch_add(1, Ordering::SeqCst);
    }

    fn spawn_switch_probe_worker(
        &self,
        flight: Arc<SwitchProbeFlight>,
        permit: tokio::sync::OwnedSemaphorePermit,
    ) {
        let slot = Arc::clone(&self.switch_probe);
        let switch = Arc::clone(&self.lent.switch);
        let switch_gen = Arc::clone(&self.switch_gen);
        let _handle = tokio::task::spawn_blocking(move || {
            let mut guard = SwitchProbeWorkerGuard {
                slot,
                flight,
                permit: Some(permit),
                published: false,
            };
            let on = switch.on();
            if !on {
                switch_gen.fetch_add(1, Ordering::SeqCst);
            }
            let gen_after = (switch_gen.load(Ordering::SeqCst), switch.generation());
            let permit = guard.permit.take();
            guard.slot.end_flight(&guard.flight, permit);
            let _ = guard.flight.done.send_replace(Some(Ok((on, gen_after))));
            guard.published = true;
            drop(guard);
        });
    }

    /// Execute or coalesce onto the single bounded `spawn_blocking`
    /// authoritative `Switch::on()` probe within an optional `deadline`.
    /// Never holds any companion mutex across the settings read.
    pub(crate) async fn probe_switch_once(
        &self,
        deadline: Option<tokio::time::Instant>,
        timeout_fault: Fault,
    ) -> Result<(bool, (u64, u64), (u64, u64)), Fault> {
        enum Plan {
            Wait {
                rx: tokio::sync::watch::Receiver<SwitchProbeOutcome>,
                gen_before: SwitchGen,
            },
            Spawn {
                flight: Arc<SwitchProbeFlight>,
                rx: tokio::sync::watch::Receiver<SwitchProbeOutcome>,
                permit: tokio::sync::OwnedSemaphorePermit,
            },
            AwaitPermit,
        }

        loop {
            if deadline.is_some_and(|d| tokio::time::Instant::now() >= d) {
                return Err(timeout_fault);
            }
            let caller_gen = self.switch_generation();
            let plan = {
                let mut state = lock(&self.switch_probe.state);
                if let Some(active) = state.as_ref() {
                    #[cfg(any(test, feature = "test-support"))]
                    active.waiters.send_modify(|n| *n = n.saturating_add(1));
                    Plan::Wait {
                        rx: active.done.subscribe(),
                        gen_before: active.gen_before,
                    }
                } else if let Ok(permit) = Arc::clone(&self.switch_probe.permit).try_acquire_owned()
                {
                    let flight = Arc::new(SwitchProbeFlight {
                        gen_before: caller_gen,
                        done: tokio::sync::watch::Sender::new(None),
                        #[cfg(any(test, feature = "test-support"))]
                        waiters: tokio::sync::watch::Sender::new(0),
                    });
                    let rx = flight.done.subscribe();
                    *state = Some(Arc::clone(&flight));
                    Plan::Spawn { flight, rx, permit }
                } else {
                    Plan::AwaitPermit
                }
            };

            let (mut rx, gen_at_start, flight_gen_before) = match plan {
                Plan::Wait { rx, gen_before } => (rx, caller_gen, gen_before),
                Plan::Spawn { flight, rx, permit } => {
                    self.spawn_switch_probe_worker(flight, permit);
                    (rx, caller_gen, caller_gen)
                }
                Plan::AwaitPermit => {
                    let acquire = Arc::clone(&self.switch_probe.permit).acquire_owned();
                    let permit = match deadline {
                        Some(d) => match tokio::time::timeout_at(d, acquire).await {
                            Err(_) => return Err(timeout_fault),
                            Ok(Ok(permit)) => permit,
                            Ok(Err(_)) => return Err(Fault::Unavailable(CompanionReason::Off)),
                        },
                        None => match acquire.await {
                            Ok(permit) => permit,
                            Err(_) => return Err(Fault::Unavailable(CompanionReason::Off)),
                        },
                    };
                    if deadline.is_some_and(|d| tokio::time::Instant::now() >= d) {
                        drop(permit);
                        return Err(timeout_fault);
                    }
                    let gen_now = self.switch_generation();
                    let (flight, rx) = {
                        let mut state = lock(&self.switch_probe.state);
                        let flight = Arc::new(SwitchProbeFlight {
                            gen_before: gen_now,
                            done: tokio::sync::watch::Sender::new(None),
                            #[cfg(any(test, feature = "test-support"))]
                            waiters: tokio::sync::watch::Sender::new(0),
                        });
                        let rx = flight.done.subscribe();
                        *state = Some(Arc::clone(&flight));
                        (flight, rx)
                    };
                    self.spawn_switch_probe_worker(flight, permit);
                    (rx, gen_now, gen_now)
                }
            };

            let wait = async {
                rx.wait_for(Option::is_some)
                    .await
                    .ok()
                    .and_then(|guard| *guard)
            };
            let settled = match deadline {
                Some(d) => match tokio::time::timeout_at(d, wait).await {
                    Err(_) => return Err(timeout_fault),
                    Ok(val) => val,
                },
                None => wait.await,
            };
            match settled {
                Some(Ok((on, gen_after))) => {
                    if flight_gen_before != gen_at_start {
                        // Coalesced onto an earlier flight started before our
                        // observed switch generation; re-read within deadline.
                        continue;
                    }
                    return Ok((on, flight_gen_before, gen_after));
                }
                Some(Err(())) | None => {
                    return Err(Fault::Unavailable(CompanionReason::Off));
                }
            }
        }
    }

    /// Read the authoritative device switch OUTSIDE flight/evidence/listing
    /// locks using the bounded coalesced `spawn_blocking` probe, returning the
    /// synchronized switch generation observed when the switch was confirmed
    /// ON (Story 3.4). Never holds any companion mutex across the settings read.
    pub(crate) async fn check_switched_on_before_deadline(
        &self,
        deadline: tokio::time::Instant,
        timeout_fault: Fault,
    ) -> Result<(u64, u64), Fault> {
        if self.lent.server.is_none() {
            return Err(Fault::Unavailable(CompanionReason::Unavailable));
        }
        if tokio::time::Instant::now() >= deadline {
            return Err(timeout_fault);
        }
        let (on, gen_before, gen_after) = self
            .probe_switch_once(Some(deadline), timeout_fault.clone())
            .await?;
        if !on {
            return Err(Fault::Unavailable(CompanionReason::Off));
        }
        if gen_after != gen_before || self.switch_generation() != gen_after {
            let (on2, gen_before2, gen_after2) = self
                .probe_switch_once(Some(deadline), timeout_fault)
                .await?;
            if !on2 {
                return Err(Fault::Unavailable(CompanionReason::Off));
            }
            if gen_after2 != gen_before2 || self.switch_generation() != gen_after2 {
                return Err(Fault::Busy);
            }
            return Ok(gen_after2);
        }
        Ok(gen_after)
    }

    #[cfg(any(test, feature = "test-support"))]
    pub fn switch_probe_waiters_rx(&self) -> Option<tokio::sync::watch::Receiver<usize>> {
        lock(&self.switch_probe.state)
            .as_ref()
            .map(|flight| flight.waiters.subscribe())
    }

    #[cfg(test)]
    pub(crate) async fn wait_switch_probe_idle(&self) {
        if let Ok(permit) = Arc::clone(&self.switch_probe.permit).acquire_owned().await {
            drop(permit);
        }
    }

    /// Resolves the next time this device's companion switch changes.
    pub fn switch_changed(&self) -> keeper_ports::companion::BoxFuture<'static, ()> {
        self.lent.switch.changed()
    }

    /// The home of the server found since the switch went on: what history
    /// remembers is kept under it.
    #[must_use]
    pub fn environment(&self) -> Option<String> {
        lock(self.facts.as_ref())
            .as_ref()
            .map(|facts| facts.environment_id.clone())
    }

    /// `f` over what the server last listed. Never held across an await.
    pub fn listing<T>(&self, f: impl FnOnce(&mut Listing) -> T) -> T {
        f(&mut lock(self.listing.as_ref()))
    }

    /// Where the index and history tell each other, and the pages waiting,
    /// what changed.
    #[must_use]
    pub fn notices(&self) -> &Notices {
        &self.notices
    }

    /// What stops history, by drive.
    #[must_use]
    pub fn health(&self) -> &Health {
        &self.health
    }

    /// The index's own state.
    #[must_use]
    pub fn index(&self) -> &index::Slot {
        self.index.as_ref()
    }

    /// History's own state.
    #[must_use]
    pub fn history(&self) -> &history::Slot {
        &self.history
    }

    /// Active per-thread transcript streams.
    #[must_use]
    pub fn transcripts(&self) -> &transcript::Slot {
        &self.transcripts
    }

    /// Active local workflows stream and answer deduplication state.
    #[must_use]
    pub fn workflows(&self) -> &workflows::Slot {
        &self.workflows
    }

    /// Cached neighbour resolutions, in-flight coalescing, and cooldown state.
    #[must_use]
    pub fn neighbours(&self) -> &neighbours::Slot {
        self.neighbours.as_ref()
    }

    /// Single-flight reverse lookup state and cooldown for `companion.about_node`.
    #[must_use]
    pub fn about_node(&self) -> &about_node::Slot {
        self.about_node.as_ref()
    }

    /// Invalidate cached and in-flight neighbour lookups when this device's
    /// drive bindings or shell change (Story 3.3; Story 3.4).
    pub fn neighbours_rebound(&self) {
        self.neighbours.rebound();
        self.about_node.cancel_busy();
    }

    /// Invalidate the same lookups when only rows of the drives changed. Which
    /// conversations were found to be about a node is kept: that stands in the
    /// person's own message (Story 3.4).
    pub fn neighbours_rows_changed(&self) {
        self.neighbours.rows_changed();
        self.about_node.cancel_busy();
    }

    /// Monotonic connection generation; bumped whenever the companion connects,
    /// disconnects, stops, or switches server environment.
    #[must_use]
    pub(crate) fn connection_generation(&self) -> u64 {
        self.connection_gen.load(Ordering::SeqCst)
    }

    /// Bump the connection generation and discard any in-memory neighbour state.
    pub(crate) fn bump_connection_generation(&self) {
        self.connection_gen.fetch_add(1, Ordering::SeqCst);
        let fenced = self.neighbours.fenced_reason();
        self.neighbours.clear();
        self.about_node.cancel_connection_change(fenced);
    }

    /// History's memory across restarts. It reads this device's store on the
    /// caller's thread.
    #[must_use]
    pub fn remembered(&self) -> Arc<dyn History> {
        Arc::clone(&self.lent.history)
    }

    /// The drives a conversation may be kept in. It reads this device's
    /// stores on the caller's thread: run it with `spawn_blocking`.
    #[must_use]
    pub fn drives(&self) -> Arc<dyn Drives> {
        Arc::clone(&self.lent.drives)
    }

    /// The time, in milliseconds since the epoch.
    #[must_use]
    pub fn now_ms(&self) -> u64 {
        self.lent.clock.now_ms()
    }

    /// `text` with every secret the redactor knows taken out, and how many.
    #[must_use]
    pub fn redact(&self, text: &str) -> Redacted {
        self.lent.redactor.redact(text)
    }

    /// [`Companion::redact`]'s text alone.
    #[must_use]
    pub fn clean(&self, text: &str) -> String {
        self.redact(text).text
    }
}

#[cfg(test)]
pub(crate) mod bench;
#[cfg(test)]
mod tests;
