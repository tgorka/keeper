//! The background work: one thread a domain, which keeps the index beside
//! its replica. It lists the replica's rows after a change of theirs, at most
//! once a second; between two passes it reads the texts that are due, and
//! when none is, it gives passages to the encoder. That one works on a thread
//! of its own and may take as long as it likes: each step here is short, so a
//! stop, or a change more urgent than what is done, is never far.
//!
//! Once all is read it sleeps until something changes: the replica, the files
//! on this device ([`crate::Texts::poll_news`]) or the lease of the texts that
//! are lent. What nobody tells it of is looked at once an hour.

use std::collections::{HashSet, VecDeque};
use std::future::poll_fn;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::{Duration, Instant};

use keeper_ports::{LinkState, ReplicaState};
use keeper_settings_api::search::SearchDoc;
use rusqlite::{Connection, ErrorCode};
use tokio::sync::watch;

use crate::drive::{lock, Drive};
use crate::encoder::{Embedded, Passage};
use crate::later::{Later, Waiting};
use crate::left;
use crate::store::{self, Trouble};
use crate::write::{self, Due, Halves, Looked, Places, Sweep};
use crate::{Lease, News};

/// The least time between two passes. A pass that took long is followed by
/// a longer rest: four times what it took.
const PASS_REST: Duration = Duration::from_secs(1);

/// When everything is compared again although nothing seems to have moved:
/// what a look may miss is missed no longer.
const WHOLE: Duration = Duration::from_secs(60 * 60);

/// When it is asked again what became of a change of what the drive leaves out.
const RULES: Duration = Duration::from_secs(2);

/// And when what it leaves out is not known: a domain whose documents came may
/// have none that is a list, and then no row says so.
const UNKNOWN: Duration = Duration::from_secs(10);

/// When a text that was not here is asked for again once its row changed, whose
/// bytes come some time later, or once it was told to have come; twice as late
/// every time, for a minute. Else once an hour: most files of a large drive are
/// not here, and asking for them all takes the processor for seconds.
const MISSING_FIRST: Duration = Duration::from_secs(2);
const MISSING_FEW: Duration = Duration::from_secs(32);
const MISSING_LAST: Duration = Duration::from_secs(60 * 60);

/// How often the lease of the texts that are lent is looked at, at least; and
/// while it is being renewed.
const LEASE: Duration = Duration::from_secs(60 * 60);
const RENEWING: Duration = Duration::from_secs(5);

/// How long texts whose lease is over are kept, silent. A renewal that broke off
/// leaves none, and is made up for in seconds or minutes: thousands of texts
/// would be deleted and written again.
const OVER: Duration = Duration::from_secs(10 * 60);

/// When an encoder that refused is asked again; then twice as late. Another
/// may only have it for a moment.
const REFUSED_FIRST: Duration = Duration::from_millis(250);
const REFUSED_LAST: Duration = Duration::from_secs(10 * 60);

/// When a passage the encoder could not take is given to it again.
const FAILED_PASSAGE_FIRST: Duration = Duration::from_millis(500);
const FAILED_PASSAGE_LAST: Duration = Duration::from_secs(4);

/// The passages one domain has with the encoder: few, so a change made now is
/// among the next, and every domain has its turn.
const AHEAD: usize = 4;

/// The vectors of one commit, and how long the first of them waits for it.
const VECTORS: usize = 16;
const VECTORS_WAIT: Duration = Duration::from_secs(1);

/// How long after things went their words are swept from the disk, and how
/// long after that again: it writes the whole word index anew.
const SWEEP: Duration = Duration::from_secs(5);
const SWEEP_REST: Duration = Duration::from_secs(60 * 60);

/// How long the vectors of passages that are gone are kept. A file edited or
/// moved is whole again well before.
const FORGET: Duration = Duration::from_secs(10 * 60);

/// How often the texts let go of what they brought here and need no more. Not at
/// a start, when the replica may still be filled.
#[cfg(not(test))]
const TIDY: Duration = Duration::from_secs(15 * 60);
#[cfg(test)]
const TIDY: Duration = Duration::from_millis(200);

/// When a text that took too long is tried again, all others read; then twice
/// as late.
const SLOW_FIRST: Duration = Duration::from_secs(60);
const SLOW_LAST: Duration = Duration::from_secs(60 * 60);

/// The rest after a failure; then twice as long.
const FAILED_FIRST: Duration = Duration::from_secs(2);
const FAILED_LAST: Duration = Duration::from_secs(5 * 60);

/// How many failures in a row are more than a moment's.
const FAILS: u32 = 3;

/// How long a stop waits.
const STOP: Duration = Duration::from_millis(200);

/// The threads at work, and whether they are asked to end.
#[derive(Default)]
pub struct Work {
    stopped: AtomicBool,
    running: Mutex<usize>,
    ended: Condvar,
}

impl Work {
    pub fn stop(&self, drives: &[Arc<Drive>]) {
        self.stopped.store(true, Ordering::Release);
        for encoder in drives.iter().filter_map(|drive| drive.encoder.as_ref()) {
            encoder.close();
        }
        let until = Instant::now() + STOP;
        let mut running = lock(&self.running);
        while *running > 0 {
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                // Inside a disk's call: it ends with that call and writes
                // nothing after it.
                tracing::debug!("search: a thread ends after its last call");
                return;
            }
            for drive in drives {
                drive.mail.wake.notify_one();
                if let Some(interrupt) = lock(&drive.interrupt).as_ref() {
                    interrupt.interrupt();
                }
            }
            // Again shortly: a statement may begin right after the first.
            running = self
                .ended
                .wait_timeout(running, left.min(Duration::from_millis(10)))
                .unwrap_or_else(PoisonError::into_inner)
                .0;
        }
    }

    fn stopping(&self) -> Result<(), Trouble> {
        match self.stopped.load(Ordering::Acquire) {
            true => Err(Trouble::Stopped),
            false => Ok(()),
        }
    }
}

/// One running thread, counted until it ends in whatever way.
struct Running(Arc<Work>);

impl Running {
    fn new(work: &Arc<Work>) -> Self {
        *lock(&work.running) += 1;
        Self(Arc::clone(work))
    }
}

impl Drop for Running {
    fn drop(&mut self) {
        *lock(&self.0.running) -= 1;
        self.0.ended.notify_all();
    }
}

pub fn start(drive: &Arc<Drive>, work: &Arc<Work>) {
    if !drive.keep || work.stopping().is_err() || drive.following.swap(true, Ordering::AcqRel) {
        return;
    }
    let running = Running::new(work);
    let drive = Arc::clone(drive);
    let thread = std::thread::Builder::new().name("keeper-search".to_owned());
    let started = thread.spawn(move || {
        behind_others();
        Writer::new(&drive, &running.0).run();
        // The file is let go before the thread counts as ended.
        drop(running);
    });
    if let Err(error) = started {
        tracing::warn!(%error, "search: the index is not kept");
    }
}

/// Gives this thread the least of the processor. Linux counts it by thread;
/// elsewhere it would slow the whole process, so there it is left alone.
pub fn behind_others() {
    #[cfg(target_os = "linux")]
    if let Err(error) = rustix::process::nice(15) {
        tracing::debug!(%error, "search: indexing keeps its priority");
    }
}

struct Writer<'a> {
    drive: &'a Drive,
    work: &'a Work,
    db: Option<Connection>,
    /// The vectors are known to be of the encoder's profile.
    settled: bool,
    states: watch::Receiver<ReplicaState>,
    /// The general domain's, while it is open.
    defaults: Option<watch::Receiver<ReplicaState>>,
    /// Told when a drive needs less of the room for source code, and whether it
    /// was while this one slept.
    freed: watch::Receiver<()>,
    roomier: bool,
    /// The replica's rows as the last pass found them, and the general domain's.
    seen: Option<Rows>,
    /// How they stood then, and when everything is compared all the same.
    looked: Option<Looked>,
    whole_at: Instant,
    /// What the drive left out then and whether that was known, and where its
    /// folders were.
    rules: Option<(SearchDoc, bool)>,
    places: Option<Places>,
    /// That is known: until then nothing is given to the encoder, and no source
    /// code is asked for.
    ruled: bool,
    /// When it is asked for again though no row moved.
    rules_at: Option<Instant>,
    /// When the next pass may begin.
    pass_at: Instant,
    missing: Waiting,
    /// All that was due since the index was made or opened was read: what is
    /// due from now on has just changed.
    caught_up: bool,
    /// When the lease of the texts that are lent is looked at.
    lease_at: Instant,
    /// Since when it is over, renewals that came to nothing included.
    over_since: Option<Instant>,
    /// Told while it slept.
    news: Option<News>,
    /// Texts were put aside that took too long.
    slow: Later,
    /// The passages to give the encoder next, and the digests of those it has
    /// or that were made and not written yet.
    line: VecDeque<Due>,
    given: HashSet<Vec<u8>>,
    /// What it made, and when that is written at the latest.
    made: Vec<(Vec<u8>, Option<Vec<i8>>)>,
    made_at: Option<Instant>,
    refused: Later,
    failed_passages: Later,
    /// Vectors may be left of passages that are gone.
    forget_at: Option<Instant>,
    tidy_at: Instant,
    /// The log may hold what was deleted.
    log: Later,
    /// The word index may: when it is swept, and whether that has begun.
    sweep_at: Option<Instant>,
    sweeping: Option<Sweep>,
    swept_at: Option<Instant>,
    /// More went since it began.
    sweep_again: bool,
    /// The disk is given back what the file does not need any more.
    shrinking: bool,
    failed: Later,
    failures: u32,
    /// The index is damaged and stays as it is: nothing is done until somebody
    /// says that it is made anew.
    shut: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
struct Rows {
    own: u64,
    default: Option<u64>,
}

enum Turn {
    /// There is more to do.
    Again,
    /// Nothing until then, or until something changes.
    Rest(Option<Instant>),
}

impl<'a> Writer<'a> {
    fn new(drive: &'a Drive, work: &'a Work) -> Self {
        let db = lock(&drive.writer).take();
        let mut writer = Self {
            drive,
            work,
            db: None,
            settled: false,
            states: drive.source.replica.watch(),
            defaults: drive.default.as_ref().map(|replica| replica.watch()),
            freed: drive.room.freed(),
            roomier: false,
            seen: None,
            looked: None,
            whole_at: Instant::now(),
            rules: None,
            places: None,
            ruled: false,
            rules_at: None,
            pass_at: Instant::now(),
            missing: Waiting::new(MISSING_FIRST, MISSING_FEW, MISSING_LAST),
            caught_up: false,
            lease_at: Instant::now(),
            over_since: None,
            news: None,
            slow: Later::new(SLOW_FIRST, SLOW_LAST),
            line: VecDeque::new(),
            given: HashSet::new(),
            made: Vec::new(),
            made_at: None,
            refused: Later::new(REFUSED_FIRST, REFUSED_LAST),
            failed_passages: Later::new(FAILED_PASSAGE_FIRST, FAILED_PASSAGE_LAST),
            forget_at: Some(Instant::now() + FORGET),
            tidy_at: Instant::now() + TIDY,
            log: Later::new(Duration::from_secs(1), Duration::from_secs(60)),
            sweep_at: None,
            sweeping: None,
            swept_at: None,
            sweep_again: false,
            shrinking: false,
            failed: Later::new(FAILED_FIRST, FAILED_LAST),
            failures: 0,
            shut: false,
        };
        writer.hold(db);
        writer
    }

    fn hold(&mut self, db: Option<Connection>) {
        *lock(&self.drive.interrupt) = db.as_ref().map(Connection::get_interrupt_handle);
        self.db = db;
        self.settled = false;
    }

    fn run(&mut self) {
        let runtime = match tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
        {
            Ok(runtime) => runtime,
            Err(error) => {
                tracing::warn!(%error, "search: the index is not kept");
                return;
            }
        };
        loop {
            let rest = match self.turn() {
                Ok(Turn::Again) => {
                    self.goes_on();
                    continue;
                }
                Ok(Turn::Rest(until)) => {
                    if !self.shut && !self.failed.ahead() {
                        self.goes_on();
                    }
                    until
                }
                Err(Trouble::Stopped) => break,
                Err(trouble) => self.after(trouble),
            };
            let states = &mut self.states;
            let defaults = &mut self.defaults;
            let (freed, roomier) = (&mut self.freed, &mut self.roomier);
            let news = &mut self.news;
            let woken = runtime.block_on(async {
                let rest = async {
                    match rest {
                        Some(until) => tokio::time::sleep_until(until.into()).await,
                        None => std::future::pending().await,
                    }
                };
                let default = async {
                    match defaults.as_mut() {
                        Some(states) => states.changed().await.is_ok(),
                        None => std::future::pending().await,
                    }
                };
                tokio::select! {
                    changed = states.changed() => changed.is_ok(),
                    open = default => {
                        if !open {
                            *defaults = None;
                        }
                        true
                    }
                    Ok(()) = freed.changed() => {
                        *roomier = true;
                        true
                    }
                    () = self.drive.mail.wake.notified() => true,
                    told = poll_fn(|cx| self.drive.texts.poll_news(cx)), if news.is_none() => {
                        *news = Some(told);
                        true
                    }
                    () = rest => true,
                }
            });
            // The replica's owner is gone: nothing changes any more.
            if !woken {
                break;
            }
        }
        if let Some(db) = &self.db {
            // A small file is quicker to open. It is as good with its log.
            if let Err(error) = store::empty_log(db) {
                tracing::debug!(%error, "search: the log is left to the next start");
            }
        }
        self.hold(None);
    }

    fn goes_on(&mut self) {
        self.failures = 0;
        self.failed.never();
        self.drive.well();
    }

    /// Nobody has the file open any more, but a question that is being answered.
    /// What was read of the replica was read into it: whatever is opened next,
    /// and whenever, may hold none of that.
    fn let_go(&mut self) {
        self.hold(None);
        self.drive.unload();
        self.seen = None;
        self.looked = None;
        self.places = None;
        self.line.clear();
    }

    /// Goes on with `db`, which was just made and holds nothing.
    fn begin(&mut self, db: Connection) -> Result<(), Trouble> {
        self.drive.load(&db)?;
        // A question may have opened the old file meanwhile.
        self.drive.readers.renew();
        self.hold(Some(db));
        self.shut = false;
        Ok(())
    }

    /// What follows a failure: the time of the next try.
    fn after(&mut self, trouble: Trouble) -> Option<Instant> {
        // Another may have the file by now, or it was deleted on purpose.
        if self.work.stopping().is_err() {
            return None;
        }
        self.failures += 1;
        let domain = &self.drive.source.database;
        let gives_way = self.drive.file.gives_way(&trouble);
        // A file cut short or taken away reads as a failing disk.
        let broken = match &trouble {
            Trouble::Storage(error) => {
                gives_way
                    && self.failures >= FAILS
                    && error.sqlite_error_code() == Some(ErrorCode::SystemIoFailure)
            }
            _ => gives_way,
        };
        tracing::warn!(%domain, error = %trouble, broken, "search: indexing met a failure");
        if broken {
            self.let_go();
            match self.drive.file.instead_of(trouble) {
                Ok(db) => {
                    if let Err(error) = self.begin(db) {
                        tracing::warn!(%domain, %error, "search: the index could not be made anew");
                    }
                }
                Err(error) => {
                    tracing::warn!(%domain, %error, "search: the index could not be made anew");
                    if self.failures >= FAILS {
                        self.drive.tell(&error);
                    }
                }
            }
            // At once the first time; a disk that keeps failing waits.
            if self.failures == 1 {
                self.pass_at = Instant::now();
                return Some(Instant::now());
            }
        } else if trouble.is_of_the_file() {
            // Opened anew the next time: it may be read then. One that is
            // damaged will not.
            self.let_go();
            self.shut = matches!(trouble, Trouble::Damaged(_));
            self.drive.tell(&trouble);
        } else if self.failures >= FAILS {
            self.drive.tell(&trouble);
        }
        self.failed.again();
        self.failed.at
    }

    fn turn(&mut self) -> Result<Turn, Trouble> {
        self.work.stopping()?;
        let state = *self.states.borrow_and_update();
        // Before the file is looked at: that of a domain that is let go, or of
        // a device that was refused, may be gone on purpose.
        match state.link {
            LinkState::Closed => return Err(Trouble::Stopped),
            // Nothing is answered from it, so nothing is made of it.
            _ if self.drive.refused() => {
                self.give_back()?;
                return Ok(Turn::Rest(None));
            }
            _ => {}
        }
        if self.drive.anew.swap(false, Ordering::AcqRel) {
            self.let_go();
            // Whatever comes of it, what is there then is looked at again.
            self.shut = false;
            let db = self.drive.file.anew()?;
            self.begin(db)?;
            self.pass_at = Instant::now();
            return Ok(Turn::Again);
        }
        let met = lock(&self.drive.met).take();
        if self.shut {
            return Ok(Turn::Rest(None));
        }
        if let Some(trouble) = met {
            return Err(trouble);
        }
        if self.failed.ahead() {
            return Ok(Turn::Rest(self.failed.at));
        }
        if self.db.is_none() {
            let db = self.drive.file.open()?;
            self.drive.load(&db)?;
            self.hold(Some(db));
        }
        let (drive, work) = (self.drive, self.work);
        let Some(db) = self.db.as_mut() else {
            return Ok(Turn::Again);
        };
        let stopping = || {
            // Looked at often, so a refusal between two turns is seen too.
            drive.refused();
            work.stopping()
        };
        if !self.settled {
            write::profile(drive, db)?;
            self.missing.clear();
            // They may have come while nobody looked.
            for thing in write::all_missing(db)? {
                self.missing.once(thing);
            }
            self.caught_up = false;
            // What took too long or failed before the last stop, and what was
            // not swept yet.
            self.slow.again();
            if drive.encoder.is_some() {
                self.failed_passages.again();
            }
            if write::to_sweep(db)? {
                self.log.at = Some(Instant::now());
                self.sweep_at = Some(Instant::now() + SWEEP);
            }
            self.shrinking = store::is_loose(db)?;
            self.settled = true;
        }
        if let Some(news) = &self.news {
            let (missing, gone) = write::news(drive, db, news, &stopping)?;
            for thing in missing {
                self.missing.soon(thing);
            }
            self.news = None;
            self.lease_at = Instant::now();
            if gone {
                self.gone();
            }
            return Ok(Turn::Again);
        }
        let lent = drive.progress().lent > 0;
        if lent && self.lease_at <= Instant::now() {
            let next = match drive.texts.lease() {
                Lease::Runs(left) => {
                    self.over_since = None;
                    left.min(LEASE)
                }
                Lease::Renewing => RENEWING,
                Lease::Over => {
                    let now = drive.clock.now();
                    let since = *self.over_since.get_or_insert(now);
                    let left = (since + OVER).saturating_duration_since(now);
                    if left.is_zero() {
                        let things = write::lent(db)?;
                        write::unlend(drive, db, &things, &stopping)?;
                        self.over_since = None;
                        self.caught_up = false;
                        self.gone();
                        return Ok(Turn::Again);
                    }
                    left
                }
            };
            self.lease_at = Instant::now() + next;
        }
        let default = self.defaults.as_mut();
        let now = Rows {
            own: state.rows,
            default: default.map(|states| states.borrow_and_update().rows),
        };
        let began = Instant::now();
        let changed = self.seen != Some(now) || self.rules_at.is_some_and(|at| at <= began);
        if changed && began >= self.pass_at {
            // What was only taken for want of better is no answer to go on with.
            let last = self.rules.as_ref().filter(|(_, known)| *known);
            let told = left::rules(drive, db, last.map(|(rules, _)| rules))?;
            self.ruled = told.known;
            self.rules_at = match (told.again, told.known) {
                (true, _) => Some(began + RULES),
                (false, false) => Some(began + UNKNOWN),
                (false, true) => None,
            };
            let rules = (told.rules, told.known);
            let ruled = self.rules.as_ref() != Some(&rules);
            if !ruled && self.seen.is_some_and(|seen| seen.own == now.own) {
                // A row of the general domain that says nothing of the search.
                self.seen = Some(now);
                return Ok(Turn::Again);
            }
            // Looked at before the pass: what comes during it moves the next.
            let looked = write::look(drive, &stopping)?;
            let halves = match &self.looked {
                Some(was) if began < self.whole_at && !ruled => looked.moved(was),
                _ => {
                    self.whole_at = began + WHOLE;
                    Halves {
                        files: true,
                        graph: true,
                    }
                }
            };
            if halves.files || halves.graph {
                // What it looked up is of the words as they were, and a pass
                // that fails has written some of them all the same.
                self.line.clear();
                let before = self.places.take().filter(|_| !ruled);
                let by = (&rules.0, rules.1);
                let (moved, places) = write::pass(drive, db, halves, by, before, &stopping)?;
                self.places = Some(places);
                if moved.any {
                    self.forget_at.get_or_insert(began + FORGET);
                }
                // Also what went with a pass that did not come to its end.
                let left = self.sweep_at.is_none() && write::to_sweep(db)?;
                if moved.gone || left {
                    self.gone();
                }
            }
            self.looked = Some(looked);
            self.seen = Some(now);
            self.rules = Some(rules);
            self.pass_at = Instant::now() + PASS_REST.max(began.elapsed() * 4);
            return Ok(Turn::Again);
        }
        if self.roomier || self.freed.has_changed().unwrap_or_default() {
            // Before the first pass nothing is known of what there is.
            let moved = match self.places.is_some() {
                true => Some(write::room(drive, db, self.ruled, &stopping)?),
                false => None,
            };
            self.freed.mark_unchanged();
            self.roomier = false;
            if let Some(moved) = moved {
                if moved.any {
                    if moved.gone {
                        self.gone();
                    }
                    return Ok(Turn::Again);
                }
            }
        }
        if self.log.come() {
            match store::empty_log(db)? {
                true => self.log.never(),
                false => self.log.again(),
            }
        }
        self.collect();
        let write_made = self.made.len() >= VECTORS
            || self.given.len() == self.made.len()
            || self.made_at.is_some_and(|at| at <= Instant::now());
        let Some(db) = self.db.as_mut() else {
            return Ok(Turn::Again);
        };
        if !self.made.is_empty() && write_made {
            let made = std::mem::take(&mut self.made);
            self.made_at = None;
            for (digest, _) in &made {
                self.given.remove(digest);
            }
            write::embedded(drive, db, made)?;
            return Ok(Turn::Again);
        }
        let took = write::texts(drive, db, &stopping)?;
        self.roomier |= took.roomier;
        if took.asked > 0 {
            self.line.clear();
            for thing in took.missing {
                match self.caught_up || took.soon.contains(&thing) {
                    true => self.missing.soon(thing),
                    false => self.missing.late(thing),
                }
            }
            if took.gone {
                self.gone();
            }
            // One of them may have taken too long.
            if self.slow.at.is_none() {
                self.slow.again();
            }
            return Ok(Turn::Again);
        }
        self.caught_up = true;
        let come = self.missing.come(write::BATCH);
        if !come.is_empty() {
            let things: Vec<i64> = come.iter().map(|(thing, _)| *thing).collect();
            let took = write::missing(drive, db, &things, &stopping);
            for (thing, wait) in come {
                match &took {
                    Ok(took) if took.missing.contains(&thing) => self.missing.again(thing, wait),
                    Ok(took) if !took.left.contains(&thing) => {}
                    // There was no time for it, or none of it was written.
                    _ => self.missing.still(thing, wait),
                }
            }
            took?;
            return Ok(Turn::Again);
        }
        if self.slow.come() {
            let took = write::slow(drive, db, &stopping)?;
            match took.asked {
                0 => self.slow.never(),
                _ => self.slow.again(),
            }
            for thing in took.missing {
                self.missing.soon(thing);
            }
            return Ok(Turn::Again);
        }
        self.feed()?;
        let Some(db) = self.db.as_mut() else {
            return Ok(Turn::Again);
        };
        if self.forget_at.is_some_and(|at| at <= Instant::now()) {
            // Not while the drive is away: then it is looked at again.
            self.forget_at = match write::forget(drive, db)? {
                true => None,
                false => Some(Instant::now() + FORGET),
            };
        }
        if self.tidy_at <= Instant::now() {
            drive.texts.tidy(&|| stopping().is_ok());
            self.tidy_at = Instant::now() + TIDY;
        }
        if self.sweep_at.is_some_and(|at| at <= Instant::now()) {
            let mut sweep = match self.sweeping.take() {
                Some(sweep) => sweep,
                None => Sweep::new(db)?,
            };
            if !sweep.go_on(db, self.sweep_again)? {
                self.sweeping = Some(sweep);
            } else {
                self.shrinking = store::is_loose(db)?;
                let now = Instant::now();
                let again = std::mem::take(&mut self.sweep_again);
                self.sweep_at = again.then(|| now + SWEEP_REST);
                self.swept_at = Some(now);
                self.log.at = Some(now);
            }
            return Ok(Turn::Again);
        }
        if self.shrinking {
            self.shrinking = !store::shrink(db)?;
            if !self.shrinking {
                self.log.at = Some(Instant::now());
            }
            return Ok(Turn::Again);
        }
        let next = [
            changed.then_some(self.pass_at),
            self.rules_at.map(|at| at.max(self.pass_at)),
            self.missing.next(),
            self.slow.at,
            self.made_at,
            self.refused.at.filter(|_| self.refused.ahead()),
            self.failed_passages.at.filter(|_| self.room()),
            self.forget_at,
            Some(self.tidy_at),
            self.log.at,
            self.sweep_at,
            lent.then_some(self.lease_at),
        ];
        Ok(Turn::Rest(next.into_iter().flatten().min()))
    }

    /// The server refused this device: what was lent goes at once, from the disk
    /// too, as nothing else is done here from now on.
    fn give_back(&mut self) -> Result<(), Trouble> {
        let (drive, work) = (self.drive, self.work);
        let Some(db) = self.db.as_mut().filter(|_| drive.progress().lent > 0) else {
            return Ok(());
        };
        let stopping = || work.stopping();
        let things = write::lent(db)?;
        write::unlend(drive, db, &things, &stopping)?;
        let mut sweep = Sweep::new(db)?;
        while !sweep.go_on(db, false)? {
            stopping()?;
        }
        store::empty_log(db)?;
        Ok(())
    }

    /// Words went that may be left on the disk: in the log, which is emptied
    /// now, and in the word index, which is swept later. Their vectors too.
    fn gone(&mut self) {
        // It may name a passage that went.
        self.line.clear();
        let now = Instant::now();
        self.forget_at.get_or_insert(now + FORGET);
        self.log.never();
        self.log.at = Some(now);
        self.sweep_again = self.sweeping.is_some();
        let soonest = self.swept_at.map_or(now, |at| at + SWEEP_REST);
        self.sweep_at.get_or_insert(soonest.max(now + SWEEP));
    }

    /// Takes in what the encoder made.
    fn collect(&mut self) {
        let mut refused = false;
        for (digest, embedded) in self.drive.mail.take() {
            let vector = match embedded {
                Embedded::Made(vector) => Some(vector),
                Embedded::Cannot => {
                    if self.failed_passages.at.is_none() {
                        self.failed_passages.again();
                    }
                    None
                }
                Embedded::Refused => {
                    self.given.remove(&digest);
                    refused = true;
                    continue;
                }
            };
            self.refused.never();
            self.made_at
                .get_or_insert_with(|| Instant::now() + VECTORS_WAIT);
            self.made.push((digest, vector));
        }
        if refused && !self.refused.ahead() {
            self.refused.again();
            // Looked up again after the rest, the newest first.
            self.line.clear();
        }
    }

    /// Whether the encoder may be given another passage.
    fn room(&self) -> bool {
        !self.refused.ahead() && self.given.len() < self.made.len() + AHEAD
    }

    /// Gives the encoder a few passages more, when it has few.
    fn feed(&mut self) -> Result<(), Trouble> {
        let (Some(encoder), Some(db)) = (&self.drive.encoder, &self.db) else {
            return Ok(());
        };
        if !self.ruled {
            return Ok(());
        }
        while self.room() {
            if self.line.is_empty() {
                let again = self.failed_passages.come();
                self.line = write::due(db, again, &self.given)?.into();
                if again {
                    match self.line.iter().any(|due| due.failed) {
                        true => self.failed_passages.again(),
                        false => self.failed_passages.never(),
                    }
                }
            }
            let Some(due) = self.line.pop_front() else {
                return Ok(());
            };
            let words = due.words(db)?;
            self.given.insert(due.digest.clone());
            encoder.give(Passage {
                digest: due.digest,
                words,
                mail: Arc::clone(&self.drive.mail),
            });
        }
        Ok(())
    }
}
