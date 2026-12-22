//! The background work: one thread a domain, which keeps the index beside
//! its replica. It lists the replica's rows after a change, at most once a
//! second; between two passes it reads the texts that are due, and when
//! none is, it embeds. Each step is short, so a stop, or a change more
//! urgent than what it does, is never far.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, PoisonError};
use std::time::{Duration, Instant};

use keeper_ports::{LinkState, ReplicaState};
use rusqlite::{Connection, ErrorCode};
use tokio::sync::watch;

use crate::drive::{lock, Drive};
use crate::store::{self, Trouble};
use crate::write::{self, Embedded};

/// The least time between two passes. A pass that took long is followed by
/// a longer rest: four times what it took.
const PASS_REST: Duration = Duration::from_secs(1);

/// When a text that was not here is asked for again after a change: its
/// bytes come some time after its row. Then twice as late every time.
const MISSING_FIRST: Duration = Duration::from_secs(2);
const MISSING_LAST: Duration = Duration::from_secs(5 * 60);

/// When an encoder that refused is asked again; then twice as late.
const REFUSED_FIRST: Duration = Duration::from_secs(5);
const REFUSED_LAST: Duration = Duration::from_secs(10 * 60);

/// How long the vectors of passages that are gone are kept. A file edited or
/// moved is whole again well before.
const FORGET: Duration = Duration::from_secs(10 * 60);

/// The rest after a failure; then twice as long.
const FAILED_FIRST: Duration = Duration::from_secs(2);
const FAILED_LAST: Duration = Duration::from_secs(5 * 60);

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
        let until = Instant::now() + STOP;
        let mut running = lock(&self.running);
        while *running > 0 {
            let left = until.saturating_duration_since(Instant::now());
            if left.is_zero() {
                // Inside a call of the encoder's or a disk's: it ends with
                // that call and writes nothing after it.
                tracing::debug!("search: a thread ends after its last call");
                return;
            }
            for drive in drives {
                drive.wake.notify_one();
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
fn behind_others() {
    #[cfg(target_os = "linux")]
    if let Err(error) = rustix::process::nice(15) {
        tracing::debug!(%error, "search: indexing keeps its priority");
    }
}

/// A time that comes later and later until it is set back.
struct Later {
    at: Option<Instant>,
    wait: Duration,
    first: Duration,
    last: Duration,
}

impl Later {
    fn new(first: Duration, last: Duration) -> Self {
        Self {
            at: None,
            wait: first,
            first,
            last,
        }
    }

    /// Set, and its time not come.
    fn ahead(&self) -> bool {
        self.at.is_some_and(|at| at > Instant::now())
    }

    fn come(&self) -> bool {
        self.at.is_some_and(|at| at <= Instant::now())
    }

    fn again(&mut self) {
        self.at = Some(Instant::now() + self.wait);
        self.wait = (self.wait * 2).min(self.last);
    }

    /// Soon, and not later for being told so again and again.
    fn soon(&mut self) {
        let at = Instant::now() + self.first;
        self.at = Some(self.at.map_or(at, |set| set.min(at)));
        self.wait = self.first * 2;
    }

    fn never(&mut self) {
        self.at = None;
        self.wait = self.first;
    }
}

struct Writer<'a> {
    drive: &'a Drive,
    work: &'a Work,
    db: Option<Connection>,
    /// The vectors are known to be of the encoder's profile.
    settled: bool,
    states: watch::Receiver<ReplicaState>,
    /// The replica's rows as the last pass found them.
    seen: Option<u64>,
    /// When the next pass may begin.
    pass_at: Instant,
    missing: Later,
    /// The last thing asked for again in this round.
    missing_after: i64,
    refused: Later,
    /// Vectors may be left of passages that are gone.
    forget_at: Option<Instant>,
    failed: Later,
    failures: u32,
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
            seen: None,
            pass_at: Instant::now(),
            missing: Later::new(MISSING_FIRST, MISSING_LAST),
            missing_after: 0,
            refused: Later::new(REFUSED_FIRST, REFUSED_LAST),
            forget_at: Some(Instant::now() + FORGET),
            failed: Later::new(FAILED_FIRST, FAILED_LAST),
            failures: 0,
        };
        // Those left at the last stop may have come since.
        writer.missing.soon();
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
                    self.failures = 0;
                    self.failed.never();
                    continue;
                }
                Ok(Turn::Rest(until)) => until,
                Err(Trouble::Stopped) => break,
                Err(trouble) => self.after(trouble),
            };
            let states = &mut self.states;
            let woken = runtime.block_on(async {
                let rest = async {
                    match rest {
                        Some(until) => tokio::time::sleep_until(until.into()).await,
                        None => std::future::pending().await,
                    }
                };
                tokio::select! {
                    changed = states.changed() => changed.is_ok(),
                    () = self.drive.wake.notified() => true,
                    () = rest => true,
                }
            });
            // The replica's owner is gone: nothing changes any more.
            if !woken {
                break;
            }
        }
        self.hold(None);
    }

    /// What follows a failure: the time of the next try.
    fn after(&mut self, trouble: Trouble) -> Option<Instant> {
        self.failures += 1;
        let domain = &self.drive.source.database;
        // A file cut short or taken away reads as a failing disk.
        let broken = match &trouble {
            Trouble::Damaged(_) => true,
            Trouble::Storage(error) => {
                self.failures >= 3 && error.sqlite_error_code() == Some(ErrorCode::SystemIoFailure)
            }
            _ => false,
        };
        tracing::warn!(%domain, error = %trouble, broken, "search: indexing met a failure");
        if broken {
            self.hold(None);
            self.drive.unload();
            match store::make(&self.drive.file).and_then(|db| {
                self.drive.load(&db)?;
                Ok(db)
            }) {
                Ok(db) => {
                    // A question may have opened the old file meanwhile.
                    self.drive.readers.renew();
                    self.hold(Some(db));
                    self.seen = None;
                }
                Err(error) => {
                    tracing::warn!(%domain, %error, "search: the index could not be made anew");
                }
            }
            // At once the first time; a disk that keeps failing waits.
            if self.failures == 1 {
                self.pass_at = Instant::now();
                return Some(Instant::now());
            }
        }
        self.failed.again();
        self.failed.at
    }

    fn turn(&mut self) -> Result<Turn, Trouble> {
        self.work.stopping()?;
        if self.drive.damaged.swap(false, Ordering::AcqRel) {
            return Err(Trouble::Damaged(rusqlite::Error::InvalidQuery));
        }
        if self.failed.ahead() {
            return Ok(Turn::Rest(self.failed.at));
        }
        if self.db.is_none() {
            let db = store::open(&self.drive.file)?;
            self.drive.load(&db)?;
            self.hold(Some(db));
        }
        let (drive, work) = (self.drive, self.work);
        let Some(db) = self.db.as_mut() else {
            return Ok(Turn::Again);
        };
        let stopping = || work.stopping();
        if !self.settled {
            write::profile(drive, db)?;
            self.settled = true;
        }
        let state = *self.states.borrow_and_update();
        match state.link {
            LinkState::Closed => return Err(Trouble::Stopped),
            // Nothing is answered from it, so nothing is made of it.
            LinkState::Refused => return Ok(Turn::Rest(None)),
            _ => {}
        }
        let changed = self.seen != Some(state.rows);
        let began = Instant::now();
        if changed && began >= self.pass_at {
            let moved = write::pass(drive, db, &stopping)?;
            let took = began.elapsed();
            self.seen = Some(state.rows);
            self.pass_at = Instant::now() + PASS_REST.max(took * 4);
            if moved.files {
                self.missing.soon();
            }
            if moved.any {
                self.forget_at.get_or_insert(began + FORGET);
            }
            return Ok(Turn::Again);
        }
        if write::texts(drive, db, &stopping)? {
            return Ok(Turn::Again);
        }
        if self.missing.come() {
            match write::missing(drive, db, self.missing_after, &stopping)? {
                Some(last) => self.missing_after = last,
                None => {
                    self.missing_after = 0;
                    match drive.progress().missing {
                        0 => self.missing.never(),
                        _ => self.missing.again(),
                    }
                }
            }
            return Ok(Turn::Again);
        }
        if !self.refused.ahead() {
            let (seen, pass_at) = (self.seen, self.pass_at);
            let urgent =
                || Instant::now() >= pass_at && seen != Some(drive.source.replica.state().rows);
            match write::embed(drive, db, &stopping, &urgent)? {
                Embedded::Some => {
                    self.refused.never();
                    return Ok(Turn::Again);
                }
                Embedded::Refused => self.refused.again(),
                Embedded::Nothing => self.refused.never(),
            }
        }
        if self.forget_at.is_some_and(|at| at <= Instant::now()) {
            write::forget(drive, db)?;
            self.forget_at = None;
        }
        let pass = changed.then_some(self.pass_at);
        let next = [pass, self.missing.at, self.refused.at, self.forget_at];
        Ok(Turn::Rest(next.into_iter().flatten().min()))
    }
}
