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
//! data directory's lock is handed back. A failed pass is one `warn` line, and
//! the ones after it that fail for the same reason are `debug` ones.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use keeper_files::writeback::{Cards, WriteBack, WriteBackVm};
use keeper_hq_client::Hq;
use keeper_ports::LinkState;

/// How often the success edge is looked for.
pub const ROUND_POLL: Duration = Duration::from_secs(30);
/// Legacy tick constant; write-back now parks on a `Condvar` until woken,
/// `next_settle_ms`, or [`WRITE_BACK_SWEEP`].
pub const WRITE_BACK_TICK: Duration = Duration::from_secs(1);
/// The longest write-back goes without a full look while domains are held.
pub const WRITE_BACK_SWEEP: Duration = Duration::from_secs(60);
/// How long the stop waits for a write-back pass under way.
const STOP_WAIT: Duration = Duration::from_secs(10);

#[derive(Default)]
struct WriteBackQueue {
    woken: HashSet<String>,
    nudged: bool,
    stopping: bool,
}

#[derive(Default)]
struct WriteBackSignal {
    state: Mutex<WriteBackQueue>,
    ready: Condvar,
}

impl WriteBackSignal {
    fn wake(&self, domain: &str) {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        state.woken.insert(domain.to_owned());
        self.ready.notify_all();
    }

    fn nudge(&self) {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        state.nudged = true;
        self.ready.notify_all();
    }

    fn stop(&self) {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        state.stopping = true;
        self.ready.notify_all();
    }

    fn take_wake(&self, domain: &str) -> bool {
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .woken
            .remove(domain)
    }

    fn clear_nudge(&self) {
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .nudged = false;
    }

    /// Park until woken by `wake`, `nudge` or `stop`, or until `timeout`
    /// elapses (`None` parks indefinitely). Returns `false` once stopping.
    fn wait(&self, timeout: Option<Duration>) -> bool {
        let guard = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let pending = |s: &WriteBackQueue| s.stopping || s.nudged || !s.woken.is_empty();
        let mut guard = match timeout {
            Some(Duration::ZERO) => guard,
            Some(duration) => {
                self.ready
                    .wait_timeout_while(guard, duration, |s| !pending(s))
                    .unwrap_or_else(PoisonError::into_inner)
                    .0
            }
            None => self
                .ready
                .wait_while(guard, |s| !pending(s))
                .unwrap_or_else(PoisonError::into_inner),
        };
        if guard.stopping {
            return false;
        }
        guard.nudged = false;
        true
    }
}

/// Which of a domain's two passes failed.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Pass {
    Round,
    WriteBack,
}

/// Why each domain's passes failed last, so that a reason is said once and
/// not with every pass.
#[derive(Default)]
struct Said(HashMap<(Pass, String), String>);

impl Said {
    /// Whether `ran`, what came of `domain`'s `pass`, is an error to be said:
    /// another one than the last time. A pass that ran ends what was said.
    fn is_news(&mut self, pass: Pass, domain: &str, ran: Result<(), &str>) -> bool {
        let key = (pass, domain.to_owned());
        match ran {
            Ok(()) => {
                self.0.remove(&key);
                false
            }
            Err(error) => self.0.insert(key, error.to_owned()).as_deref() != Some(error),
        }
    }
}

/// The drives' drivers, and what they share with the window's commands.
pub struct Drives {
    cards: Mutex<HashMap<String, Cards>>,
    /// The domains whose folders were looked through to the end, the last time too: their
    /// cards are as things are.
    looked: Mutex<HashSet<String>>,
    said: Mutex<Said>,
    signal: WriteBackSignal,
    stopping: Arc<AtomicBool>,
    /// Wakes the round driver's wait at the stop.
    stop_round: tokio::sync::watch::Sender<bool>,
    round: Mutex<Option<tokio::task::JoinHandle<()>>>,
    write_back: Mutex<Option<std::thread::JoinHandle<()>>>,
    /// How often each driver looks ([`ROUND_POLL`], [`WRITE_BACK_SWEEP`]).
    every: (Duration, Duration),
    /// Rounds run (tests).
    rounds: std::sync::atomic::AtomicU64,
    /// [`Self::pretend_once_a_look_failed`].
    #[cfg(test)]
    pretends: AtomicBool,
}

impl Default for Drives {
    fn default() -> Self {
        Self::with_intervals(ROUND_POLL, WRITE_BACK_SWEEP)
    }
}

impl Drives {
    /// The drivers looking every `round` and `sweep`.
    #[must_use]
    pub fn with_intervals(round: Duration, sweep: Duration) -> Self {
        Self {
            cards: Mutex::new(HashMap::new()),
            looked: Mutex::default(),
            said: Mutex::default(),
            signal: WriteBackSignal::default(),
            stopping: Arc::new(AtomicBool::new(false)),
            stop_round: tokio::sync::watch::channel(false).0,
            round: Mutex::new(None),
            write_back: Mutex::new(None),
            every: (round, sweep),
            rounds: std::sync::atomic::AtomicU64::new(0),
            #[cfg(test)]
            pretends: AtomicBool::new(false),
        }
    }

    fn cards(&self) -> MutexGuard<'_, HashMap<String, Cards>> {
        self.cards.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn looked(&self) -> MutexGuard<'_, HashSet<String>> {
        self.looked.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// What came of `domain`'s `pass`, in the log.
    fn note(&self, pass: Pass, domain: &str, ran: Result<(), &str>) {
        if pass == Pass::WriteBack {
            let mut looked = self.looked();
            if ran.is_ok() {
                looked.insert(domain.to_owned());
            } else {
                looked.remove(domain);
            }
        }
        let mut said = self.said.lock().unwrap_or_else(PoisonError::into_inner);
        let is_news = said.is_news(pass, domain, ran);
        let Err(error) = ran else {
            return;
        };
        if is_news {
            tracing::warn!(target: "keeper::daemon", domain, ?pass, %error, "files: a pass did not run");
        } else {
            tracing::debug!(target: "keeper::daemon", domain, ?pass, %error, "files: a pass did not run again");
        }
    }

    /// `drive`'s write-back card in `domain`, after the last pass.
    #[must_use]
    pub fn card(&self, domain: &str, drive: &str) -> Option<WriteBackVm> {
        let cards = self.cards().get(domain).cloned()?;
        let cards = cards.lock().unwrap_or_else(PoisonError::into_inner);
        cards.get(drive).cloned()
    }

    /// Clear a resolved `OpenUnknown` line from `drive`'s cached write-back
    /// card immediately after `files_remove_deleted_here` removes it.
    pub fn clear_open_unknown(&self, domain: &str, drive: &str, path: &str) {
        if let Some(cards) = self.cards().get(domain).cloned() {
            keeper_files::writeback::clear_open_unknown(&cards, drive, path);
        }
    }

    /// How many places in the folders of `domain`'s drives have a change that is not sent;
    /// `None` until write-back has looked through them once to the end, which takes its time
    /// in a large folder, and after a pass that failed: the cards are as the one before it
    /// found things. Nor is it known where the folder of a drive is here and could not be
    /// looked through; one that is not here owes nothing that closing keeper would take from it.
    /// A save that waits in the queue by a request of `queued` is counted there, and not here.
    pub(crate) fn unsent(&self, domain: &str, queued: &BTreeSet<String>) -> Option<u32> {
        let is_known = self.looked().contains(domain);
        #[cfg(test)]
        let is_known = is_known || self.pretends.load(Ordering::SeqCst);
        if !is_known {
            return None;
        }
        let cards = self.cards().get(domain).cloned()?;
        let cards = cards.lock().unwrap_or_else(PoisonError::into_inner);
        let owed = cards
            .values()
            .map(|card| card.unsent(|request| queued.contains(request)));
        u32::try_from(owed.sum::<Option<usize>>()?).ok()
    }

    /// Whether a look at the folders of `domain` has ended by now, and failed.
    #[cfg(test)]
    pub(crate) fn has_failed(&self, domain: &str) -> bool {
        let said = self.said.lock().unwrap_or_else(PoisonError::into_inner);
        said.0.contains_key(&(Pass::WriteBack, domain.to_owned()))
    }

    /// [`Self::has_failed`], and if so every failed look is from here on as good as one that
    /// ran: a test's domain that no server links has none.
    #[cfg(test)]
    pub(crate) fn pretend_once_a_look_failed(&self, domain: &str) -> bool {
        let failed = self.has_failed(domain);
        self.pretends.fetch_or(failed, Ordering::SeqCst);
        failed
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
        self.signal.wake(domain);
    }

    fn take_wake(&self, domain: &str) -> bool {
        self.signal.take_wake(domain)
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
        let mut domains = Some(hq.domains());
        let mut status = Some(hq.status());
        let mut next_round = tokio::time::Instant::now() + self.every.0;
        loop {
            tokio::select! {
                () = tokio::time::sleep_until(next_round) => {
                    next_round = tokio::time::Instant::now() + self.every.0;
                }
                _ = stop.wait_for(|stopping| *stopping) => return,
                () = watch_changed(&mut domains) => {
                    self.signal.nudge();
                    continue;
                }
                () = watch_changed(&mut status) => {
                    self.signal.nudge();
                    continue;
                }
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
                let (hq, name) = (Arc::clone(&hq), domain.clone());
                let ran = tokio::task::spawn_blocking(move || {
                    crate::ports::open_files(&hq, &name)?
                        .on_round()
                        .map(|_| ())
                        .map_err(|error| error.to_string())
                })
                .await;
                if let Ok(ran) = ran {
                    self.note(
                        Pass::Round,
                        &domain,
                        ran.as_ref().copied().map_err(String::as_str),
                    );
                }
            }
        }
    }

    fn write_back_loop(&self, hq: &Arc<Hq>) {
        let mut domains: HashMap<String, (WriteBack, Option<Instant>)> = HashMap::new();
        loop {
            if self.stopping.load(Ordering::Acquire) {
                return;
            }
            self.signal.clear_nudge();
            let names = held(hq);
            domains.retain(|name, _| names.contains(name));
            self.cards().retain(|name, _| names.contains(name));
            for domain in names {
                if self.stopping.load(Ordering::Acquire) {
                    return;
                }
                let server_there = |wb: &WriteBack| {
                    let link = hq.domain_link(&domain);
                    let there = link.is_some_and(|link| {
                        link.source.replica.state().link == LinkState::Connected
                    });
                    // The look after a stop needs more: an up-to-date list of the drive.
                    there
                        && (!wb.is_looking()
                            || crate::ports::open_files(hq, &domain)
                                .is_ok_and(|files| files.may_look_on().unwrap_or(false)))
                };
                let look = |wb: &mut WriteBack| {
                    let files = crate::ports::open_files(hq, &domain)?;
                    let looked = files.write_back(wb).map_err(|error| error.to_string());
                    looked.map(|_| ())
                };
                self.write_back_domain(&domain, &mut domains, server_there, look);
            }
            let now_ms = i64::try_from(keeper_runtime::system_now_ms()).unwrap_or(i64::MAX);
            let wait = next_write_back_wait(&domains, now_ms, self.every.1);
            if !self.signal.wait(wait) {
                return;
            }
        }
    }

    /// `look` goes through the domain's folders once; `server_there` says whether the server is
    /// reachable (and ready for any post-stop look still under way).
    fn write_back_domain(
        &self,
        domain: &str,
        domains: &mut HashMap<String, (WriteBack, Option<Instant>)>,
        server_there: impl Fn(&WriteBack) -> bool,
        look: impl Fn(&mut WriteBack) -> Result<(), String>,
    ) {
        let sweep = self.every.1;
        let (wb, last) = domains.entry(domain.to_owned()).or_insert_with(|| {
            let wb = WriteBack::new();
            // Empty cards of one that came, or came back: nobody has looked yet.
            self.looked().remove(domain);
            self.cards().insert(domain.to_owned(), wb.cards());
            (wb, None)
        });
        let now_ms = i64::try_from(keeper_runtime::system_now_ms()).unwrap_or(i64::MAX);
        let there = server_there(wb);
        let due = wb.note_the_server(there)
            || self.take_wake(domain)
            || wb.wait(Duration::ZERO)
            || wb.next_settle_ms(now_ms).is_some_and(|at| at <= now_ms)
            || last.is_none_or(|at| at.elapsed() >= sweep);
        if !due {
            return;
        }
        *last = Some(Instant::now());
        let ran = match look(wb) {
            Ok(()) if wb.wait(Duration::ZERO) && !self.stopping.load(Ordering::Acquire) => {
                *last = Some(Instant::now());
                look(wb)
            }
            ran => ran,
        };
        let ran = ran.as_ref().copied().map_err(String::as_str);
        self.note(Pass::WriteBack, domain, ran);
    }

    /// Stop both drivers, each after its pass under way (the round's
    /// `on_round` runs off the async workers, and the round task awaits it),
    /// both waited for within one [`STOP_WAIT`]; a bound that expires is one
    /// warning. `false` when a pass may still be running: the caller keeps
    /// the data directory's lock until it exits, so nothing runs over the
    /// replicas unseen once it is handed back (INV-1).
    pub async fn stop(&self) -> bool {
        self.stopping.store(true, Ordering::Release);
        self.signal.stop();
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

/// Put what keeper wrote in the drives' folders on their disks and note that it is all
/// there, once both drivers have stopped; without the note the next run of the system
/// looks at the files once.
pub fn end_whole(hq: &Hq, within: Duration) {
    let until = Instant::now() + within;
    for domain in held(hq) {
        match crate::ports::open_files_here(hq, &domain) {
            Ok(files) => files.end_whole(until.saturating_duration_since(Instant::now())),
            Err(error) => {
                tracing::debug!(target: "keeper::daemon", %error, "files: the end is not noted");
            }
        }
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

async fn watch_changed<T>(rx: &mut Option<tokio::sync::watch::Receiver<T>>) {
    match rx {
        Some(inner) => {
            if inner.changed().await.is_err() {
                *rx = None;
                std::future::pending::<()>().await;
            }
        }
        None => std::future::pending::<()>().await,
    }
}

fn next_write_back_wait(
    domains: &HashMap<String, (WriteBack, Option<Instant>)>,
    now_ms: i64,
    sweep: Duration,
) -> Option<Duration> {
    if domains.is_empty() {
        return None;
    }
    let mut wait = sweep;
    for (wb, last) in domains.values() {
        if let Some(at_ms) = wb.next_settle_ms(now_ms) {
            let due_ms = u64::try_from(at_ms.saturating_sub(now_ms).max(0)).unwrap_or(0);
            wait = wait.min(Duration::from_millis(due_ms));
        }
        let sweep_due = last.map_or(Duration::ZERO, |at| sweep.saturating_sub(at.elapsed()));
        wait = wait.min(sweep_due);
        if wb.awaits_the_server() {
            wait = wait.min(WRITE_BACK_TICK);
        }
    }
    Some(wait)
}

#[cfg(test)]
mod tests {
    use std::collections::{BTreeSet, HashMap};
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use super::{
        next_write_back_wait, Drives, Pass, Said, WriteBack, WriteBackSignal, WRITE_BACK_SWEEP,
    };

    /// With an empty queue.
    fn unsent(drives: &Drives, domain: &str) -> Option<u32> {
        drives.unsent(domain, &BTreeSet::new())
    }

    /// The first look into a large folder takes its time, and until its end nobody knows what
    /// is there. So it is again for a domain that went and comes back.
    #[test]
    fn safe_to_close_cannot_tell_while_the_first_look_goes_on() {
        let drives = Drives::default();
        for _ in 0..2 {
            let mut domains = HashMap::new();
            let during = std::cell::Cell::new(Some(0));
            drives.write_back_domain(
                "alpha",
                &mut domains,
                |_| false,
                |_| {
                    during.set(unsent(&drives, "alpha"));
                    Ok(())
                },
            );
            assert_eq!(during.get(), None);
            assert_eq!(unsent(&drives, "alpha"), Some(0));
        }
    }

    /// Asked whether keeper may be closed, a card says what it still owes the drive, and not
    /// what waits for a person alone.
    #[test]
    fn safe_to_close_counts_what_the_cards_of_a_domain_owe() {
        use keeper_files::writeback::{WriteBackProblem, WriteBackProblemVm, WriteBackVm};
        let drives = Drives::default();
        assert_eq!(unsent(&drives, "alpha"), None, "nobody looked");
        let cards = WriteBack::new().cards();
        drives.cards().insert("alpha".to_owned(), cards.clone());
        assert_eq!(
            unsent(&drives, "alpha"),
            None,
            "nobody has looked to the end"
        );
        drives.note(Pass::WriteBack, "alpha", Ok(()));
        assert_eq!(unsent(&drives, "alpha"), Some(0));
        let line = |problem: WriteBackProblem| WriteBackProblemVm {
            path: format!("{problem:?}.txt"),
            escaped: None,
            problem,
            sentence: problem.sentence().to_owned(),
        };
        let card = |problems: &[WriteBackProblem], settling: usize| WriteBackVm {
            domain: "alpha".to_owned(),
            drive: "own".to_owned(),
            warning: None,
            error: None,
            problems: problems.iter().copied().map(line).collect(),
            settling: vec!["b.txt".to_owned(); settling],
            uploading: None,
            conflicts: vec!["c.txt".to_owned()],
            undeleted: 0,
            queued: Vec::new(),
            unlooked: false,
        };
        let theirs = card(
            &[WriteBackProblem::NameRefused, WriteBackProblem::HeldDeleted],
            0,
        );
        let put = |drive: &str, card: WriteBackVm| {
            cards.lock().expect("cards").insert(drive.to_owned(), card);
        };
        put("theirs", theirs);
        assert_eq!(unsent(&drives, "alpha"), Some(0));
        let own = card(
            &[
                WriteBackProblem::WaitingForNetwork,
                WriteBackProblem::Failed,
            ],
            1,
        );
        put("own", own.clone());
        assert_eq!(unsent(&drives, "alpha"), Some(3));
        // It waits behind another version of itself, which has a line of its own.
        let mut behind = card(&[WriteBackProblem::AfterASave, WriteBackProblem::Failed], 0);
        for line in &mut behind.problems {
            line.path = "plan.md".to_owned();
        }
        // The other version waits in the queue, and is counted there for as long as it does.
        behind.queued = vec![("plan.md".to_owned(), "r-1".to_owned())];
        put("own", behind);
        let queue = |request: &str| BTreeSet::from([request.to_owned()]);
        assert_eq!(unsent(&drives, "alpha"), Some(1));
        assert_eq!(
            drives.unsent("alpha", &queue("r-1")),
            Some(1),
            "on the disk"
        );
        let mut queued = card(&[WriteBackProblem::WaitingForNetwork], 0);
        queued.queued = vec![(queued.problems[0].path.clone(), "r-2".to_owned())];
        put("own", queued);
        assert_eq!(
            drives.unsent("alpha", &queue("r-2")),
            Some(0),
            "in the queue"
        );
        assert_eq!(drives.unsent("alpha", &queue("r-3")), Some(1), "no more");
        put("own", own.clone());
        assert_eq!(unsent(&drives, "beta"), None);
        put(
            "own",
            WriteBackVm {
                undeleted: 2,
                ..own
            },
        );
        assert_eq!(unsent(&drives, "alpha"), Some(5));
        let unlooked = WriteBackVm {
            unlooked: true,
            ..card(&[], 0)
        };
        put("theirs", unlooked);
        assert_eq!(unsent(&drives, "alpha"), None, "one of its folders is shut");
        put("theirs", card(&[], 0));
        drives.note(Pass::Round, "alpha", Err("full"));
        assert_eq!(
            unsent(&drives, "alpha"),
            Some(5),
            "not a look at the folders"
        );
        drives.note(Pass::WriteBack, "alpha", Err("full"));
        assert_eq!(
            unsent(&drives, "alpha"),
            None,
            "the cards are of the look before"
        );
        drives.note(Pass::WriteBack, "alpha", Ok(()));
        assert_eq!(unsent(&drives, "alpha"), Some(5));
    }

    #[test]
    fn a_failed_pass_is_said_once_until_it_is_another_or_one_ran() {
        let mut said = Said::default();
        assert!(said.is_news(Pass::WriteBack, "alpha", Err("full")));
        assert!(!said.is_news(Pass::WriteBack, "alpha", Err("full")));
        assert!(said.is_news(Pass::Round, "alpha", Err("full")), "its own");
        assert!(
            said.is_news(Pass::WriteBack, "beta", Err("full")),
            "its own"
        );
        assert!(said.is_news(Pass::WriteBack, "alpha", Err("unreadable")));
        assert!(
            said.is_news(Pass::WriteBack, "alpha", Err("full")),
            "again another"
        );
        assert!(!said.is_news(Pass::WriteBack, "alpha", Ok(())));
        assert!(
            said.is_news(Pass::WriteBack, "alpha", Err("full")),
            "after one ran"
        );
    }

    #[test]
    fn write_back_signal_wakes_immediately_on_enqueue_and_shuts_down_cleanly() {
        let signal = Arc::new(WriteBackSignal::default());
        let worker = Arc::clone(&signal);
        let (tx, rx) = std::sync::mpsc::channel();
        let thread = std::thread::spawn(move || {
            while worker.wait(None) {
                if worker.take_wake("tgdrive") {
                    tx.send("flushed").expect("sent");
                }
            }
            tx.send("stopped").expect("sent");
        });

        assert!(
            rx.recv_timeout(Duration::from_millis(60)).is_err(),
            "idle queue performs zero wakeups"
        );

        let enqueued = Instant::now();
        signal.wake("tgdrive");
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(1)).expect("woken"),
            "flushed"
        );
        assert!(enqueued.elapsed() < Duration::from_millis(250));

        let stopping = Instant::now();
        signal.stop();
        assert_eq!(
            rx.recv_timeout(Duration::from_secs(1)).expect("stopped"),
            "stopped"
        );
        thread.join().expect("joined");
        assert!(stopping.elapsed() < Duration::from_millis(250));
    }

    #[test]
    fn next_write_back_wait_is_indefinite_when_empty_and_caps_at_sweep() {
        let mut domains = HashMap::new();
        assert_eq!(
            next_write_back_wait(&domains, 1_000, WRITE_BACK_SWEEP),
            None
        );

        domains.insert(
            "tgdrive".to_owned(),
            (WriteBack::new().without_watcher(), Some(Instant::now())),
        );
        let wait = next_write_back_wait(&domains, 1_000, WRITE_BACK_SWEEP).expect("bounded");
        assert!(wait <= WRITE_BACK_SWEEP && wait > Duration::from_secs(50));

        let drives = Drives::default();
        drives.wake("tgdrive");
        assert!(drives.take_wake("tgdrive"));
        assert!(!drives.take_wake("tgdrive"));
    }
}
