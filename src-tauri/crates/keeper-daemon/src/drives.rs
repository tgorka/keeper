//! The drives' drivers in `keeperd` (story E05 S2, OKR-2): what keeper's
//! window runs for its own `Hq` in embedded mode (`files_ipc`'s
//! `spawn_round_driver` and `spawn_write_back_driver`), run by `keeperd` over
//! its own, so the drives keep their pins, release and write-back while no
//! window is open.
//!
//! - The round driver: every [`ROUND_POLL`], each held domain whose replica
//!   is connected with nothing in its outbox has completed a round, and
//!   `keeper-files` runs what follows it (`Files::on_round`).
//! - The write-back driver: one `WriteBack` per held domain on a thread of
//!   its own (a pass blocks on uploads); a pass runs when the watcher names a
//!   change, a settling path's window is over, *Sync now* asked
//!   ([`Drives::wake`]), and at least every [`WRITE_BACK_SWEEP`]. Its cards
//!   are what the Files view shows ([`Drives::card`]).
//!
//! Both start with keeperd's `Hq` and stop at `Headless::stop`, before the
//! data directory's lock is handed back. A failed pass is one `debug` line.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use keeper_files::writeback::{Cards, WriteBack, WriteBackVm};
use keeper_hq_client::Hq;
use keeper_ports::LinkState;

/// How often the success edge is looked for.
pub const ROUND_POLL: Duration = Duration::from_secs(30);
/// How often write-back asks whether a pass is due.
pub const WRITE_BACK_TICK: Duration = Duration::from_secs(1);
/// The longest write-back goes without a full look.
pub const WRITE_BACK_SWEEP: Duration = Duration::from_secs(60);
/// How long the stop waits for a write-back pass under way.
const STOP_WAIT: Duration = Duration::from_secs(10);

/// The drives' drivers, and what they share with the window's commands.
pub struct Drives {
    cards: Mutex<HashMap<String, Cards>>,
    wake: Mutex<HashSet<String>>,
    stopping: Arc<AtomicBool>,
    /// Wakes the round driver's wait at the stop.
    stop_round: tokio::sync::watch::Sender<bool>,
    round: Mutex<Option<tokio::task::JoinHandle<()>>>,
    write_back: Mutex<Option<std::thread::JoinHandle<()>>>,
    /// How often each driver looks ([`ROUND_POLL`], [`WRITE_BACK_TICK`]).
    every: (Duration, Duration),
    /// Rounds run (tests).
    rounds: std::sync::atomic::AtomicU64,
}

impl Default for Drives {
    fn default() -> Self {
        Self::with_intervals(ROUND_POLL, WRITE_BACK_TICK)
    }
}

impl Drives {
    /// The drivers looking every `round` and `tick`.
    #[must_use]
    pub fn with_intervals(round: Duration, tick: Duration) -> Self {
        Self {
            cards: Mutex::new(HashMap::new()),
            wake: Mutex::new(HashSet::new()),
            stopping: Arc::new(AtomicBool::new(false)),
            stop_round: tokio::sync::watch::channel(false).0,
            round: Mutex::new(None),
            write_back: Mutex::new(None),
            every: (round, tick),
            rounds: std::sync::atomic::AtomicU64::new(0),
        }
    }

    fn cards(&self) -> MutexGuard<'_, HashMap<String, Cards>> {
        self.cards.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// `drive`'s write-back card in `domain`, after the last pass.
    #[must_use]
    pub fn card(&self, domain: &str, drive: &str) -> Option<WriteBackVm> {
        let cards = self.cards().get(domain).cloned()?;
        let cards = cards.lock().unwrap_or_else(PoisonError::into_inner);
        cards.get(drive).cloned()
    }

    /// The domains write-back follows now.
    #[must_use]
    pub fn followed(&self) -> Vec<String> {
        let mut domains: Vec<String> = self.cards().keys().cloned().collect();
        domains.sort();
        domains
    }

    /// The success-edge passes looked for so far.
    #[must_use]
    pub fn rounds(&self) -> u64 {
        self.rounds.load(Ordering::Relaxed)
    }

    /// *Sync now* asked for a write-back pass of `domain`.
    pub fn wake(&self, domain: &str) {
        self.wake
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(domain.to_owned());
    }

    fn take_wake(&self, domain: &str) -> bool {
        self.wake
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remove(domain)
    }

    /// Start both drivers over `hq`. Must run inside a tokio runtime.
    pub fn start(self: &Arc<Self>, hq: Arc<Hq>) {
        let (drives, round_hq) = (Arc::clone(self), Arc::clone(&hq));
        *self.round.lock().unwrap_or_else(PoisonError::into_inner) = Some(tokio::spawn(
            async move { drives.round_loop(round_hq).await },
        ));
        let drives = Arc::clone(self);
        let spawned = std::thread::Builder::new()
            .name("keeperd-write-back".to_owned())
            .spawn(move || drives.write_back_loop(&hq));
        match spawned {
            Ok(thread) => {
                *self
                    .write_back
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner) = Some(thread);
            }
            Err(error) => {
                tracing::warn!(target: "keeper::daemon", %error, "files: write-back did not start");
            }
        }
        tracing::info!(target: "keeper::daemon", "the drives' round and write-back drivers run in keeper's background service");
    }

    async fn round_loop(&self, hq: Arc<Hq>) {
        let mut stop = self.stop_round.subscribe();
        loop {
            tokio::select! {
                () = tokio::time::sleep(self.every.0) => {}
                _ = stop.wait_for(|stopping| *stopping) => return,
            }
            if self.stopping.load(Ordering::Acquire) {
                return;
            }
            self.rounds.fetch_add(1, Ordering::Relaxed);
            for domain in held(&hq) {
                if self.stopping.load(Ordering::Acquire) {
                    return;
                }
                let Some(link) = hq.domain_link(&domain) else {
                    continue;
                };
                let state = link.source.replica.state();
                if state.link != LinkState::Connected || state.outbox != 0 {
                    continue;
                }
                let hq = Arc::clone(&hq);
                let ran = tokio::task::spawn_blocking(move || {
                    crate::ports::open_files(&hq, &domain)?
                        .on_round()
                        .map(|_| ())
                        .map_err(|error| error.to_string())
                })
                .await;
                if let Ok(Err(error)) = ran {
                    tracing::debug!(target: "keeper::daemon", %error, "files: a round's pins and release did not run");
                }
            }
        }
    }

    fn write_back_loop(&self, hq: &Arc<Hq>) {
        let mut domains: HashMap<String, (WriteBack, Option<Instant>)> = HashMap::new();
        loop {
            std::thread::sleep(self.every.1);
            if self.stopping.load(Ordering::Acquire) {
                return;
            }
            let names = held(hq);
            domains.retain(|name, _| names.contains(name));
            self.cards().retain(|name, _| names.contains(name));
            for domain in names {
                if self.stopping.load(Ordering::Acquire) {
                    return;
                }
                self.write_back_domain(hq, &domain, &mut domains);
            }
        }
    }

    fn write_back_domain(
        &self,
        hq: &Arc<Hq>,
        domain: &str,
        domains: &mut HashMap<String, (WriteBack, Option<Instant>)>,
    ) {
        let (wb, last) = domains.entry(domain.to_owned()).or_insert_with(|| {
            let wb = WriteBack::new();
            self.cards().insert(domain.to_owned(), wb.cards());
            (wb, None)
        });
        let now_ms = i64::try_from(keeper_runtime::system_now_ms()).unwrap_or(i64::MAX);
        let due = self.take_wake(domain)
            || wb.wait(Duration::ZERO)
            || wb.next_settle_ms(now_ms).is_some_and(|at| at <= now_ms)
            || last.is_none_or(|at| at.elapsed() >= WRITE_BACK_SWEEP);
        if !due {
            return;
        }
        *last = Some(Instant::now());
        let ran = crate::ports::open_files(hq, domain)
            .and_then(|files| files.write_back(wb).map_err(|error| error.to_string()));
        if let Err(error) = ran {
            tracing::debug!(target: "keeper::daemon", %error, "files: a write-back pass did not run");
        }
    }

    /// Stop both drivers, each after its pass under way (the round's
    /// `on_round` runs off the async workers, and the round task awaits it),
    /// both waited for within one [`STOP_WAIT`]; a bound that expires is one
    /// warning. `false` when a pass may still be running: the caller keeps
    /// the data directory's lock until it exits, so nothing runs over the
    /// replicas unseen once it is handed back (INV-1).
    pub async fn stop(&self) -> bool {
        self.stopping.store(true, Ordering::Release);
        self.stop_round.send_replace(true);
        let until = tokio::time::Instant::now() + STOP_WAIT;
        let mut stopped = true;
        let round = self
            .round
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(mut round) = round {
            if tokio::time::timeout_at(until, &mut round).await.is_err() {
                tracing::warn!(target: "keeper::daemon", "files: a round's pins and release were still running at the stop");
                round.abort();
                stopped = false;
            }
        }
        let thread = self
            .write_back
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(thread) = thread {
            let joined =
                tokio::time::timeout_at(until, tokio::task::spawn_blocking(move || thread.join()))
                    .await;
            if joined.is_err() {
                tracing::warn!(target: "keeper::daemon", "files: a write-back pass was still running at the stop");
                stopped = false;
            }
        }
        stopped
    }
}

/// Every domain the agents server holds open here, by name (its replicas:
/// a domain listed but not open has no drive to drive).
fn held(hq: &Hq) -> Vec<String> {
    let mut names: Vec<String> = hq
        .sources()
        .into_iter()
        .map(|source| source.database)
        .collect();
    names.sort();
    names.dedup();
    names
}
