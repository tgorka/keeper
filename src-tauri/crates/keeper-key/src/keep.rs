//! The holder at work: one task that owns the key and hears everything, and a
//! task for each connection, which sees no more than what is said on it.

use std::collections::HashMap;
use std::future::Future;
use std::io;
use std::os::fd::AsFd as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use keeper_paths::protection::{envelope_folder, latch_folder, real, PAIR_MARKER, PAIR_SEALED};
use keeper_vault::pair::{self, PairPlace, PairRefused, PairStart};
use keeper_vault::{
    BootNs, Dir, FileName, FolderId, Folders, Platform, Protection, Purpose, RootInHand,
    SealedFiles, Vault, VaultError,
};
use rustix::event::{self, PollFd, PollFlags, Timespec};
use tokio::io::AsyncReadExt as _;
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::UnixStream;
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::{AbortHandle, Id, JoinHandle, JoinSet};
use tokio::time::timeout;

use crate::clock::{Clock, Timer};
use crate::durability::{self, ALL_DRIVES};
use crate::folder::{self, wait_cancelled, FolderConfig, FolderError, MountedFolder};
use crate::holder::{Holder, Reason, Refusal, State};
use crate::line::{self, Ask, Frame, Hello, Role, Tell};
use crate::renewal::Renewal;
use crate::system::{Session, Standing, System, KEEPERD};

/// The most connections at once. keeperd needs two.
const MOST_LINES: usize = 8;
/// The most frames that wait for a peer. One that does not listen loses its
/// line, and nobody waits for it.
const MOST_WAITING: usize = 16;
/// How long a peer that was let in may take to say who it is. Longer than a
/// client's worst-case admission wait plus unlock-window startup.
const HELLO: Duration = Duration::from_secs(30);
/// How long the last word may take to be read.
const FAREWELL: Duration = Duration::from_secs(1);
/// How long clean `pair::stop` FUSE I/O is given before proceeding to unmount.
const PAIR_STOP_TIMEOUT: Duration = Duration::from_secs(5);

/// Which data directory, and what this program was built from.
pub struct Place {
    pub data_dir: PathBuf,
    pub build: String,
    /// The unit's runtime folder (`RuntimeDirectory=`), which is kept while
    /// systemd starts the unit anew by itself. Without it this holder never
    /// makes room for another build ahead of a full lock.
    pub runtime_dir: Option<PathBuf>,
}

/// Why [`keep`] ended. The key is wiped in either case.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Ended {
    /// It was told to end.
    Stopped,
    /// Everything locked, or keeperd was of another build while there was no
    /// key: whatever is installed now is to be started, with a memory in which
    /// no key ever was.
    Renew,
}

/// It cannot go on. The key is gone, and only a person brings it back.
#[derive(Debug, thiserror::Error)]
pub enum KeepError {
    #[error("the keeper of the key cannot count time: {0}")]
    Clock(#[from] io::Error),
    #[error("the closed folder did not close cleanly: {0}")]
    FolderClose(#[from] FolderError),
}

#[cfg(test)]
pub(crate) type DuringOpenFuture =
    std::pin::Pin<Box<dyn Future<Output = Result<(), Refusal>> + Send>>;

#[cfg(test)]
pub(crate) type DuringOpenHook =
    std::sync::Arc<dyn Fn(watch::Receiver<bool>) -> DuringOpenFuture + Send + Sync>;

/// Test-only hooks for deterministic cancellation (before and after mounting a
/// real `gocryptfs` child) and teardown/relock-failure tests.
#[cfg(test)]
#[derive(Clone, Default)]
pub(crate) struct TestHooks {
    pub during_open: Option<DuringOpenHook>,
    pub after_mount: Option<DuringOpenHook>,
    pub fail_close: Option<std::sync::Arc<dyn Fn() -> Option<FolderError> + Send + Sync>>,
    /// Simulates a `FolderError` returned from `MountedFolder::mount` (e.g.
    /// `RelockFailed` after the `0300` window) during `open_unlocked`.
    pub fail_open_mount: Option<std::sync::Arc<dyn Fn() -> Option<FolderError> + Send + Sync>>,
}

/// Keeps the key until it has to end. `streams` are connections of this user's
/// programs; who of them may speak is found out here. `report` hears every
/// change, for the service manager.
pub async fn keep(
    place: Place,
    streams: mpsc::Receiver<UnixStream>,
    stop: impl Future<Output = ()>,
    report: impl FnMut(&State),
) -> Result<Ended, KeepError> {
    let (system, clock) = (System::default(), Clock::default());
    keep_on(place, system, clock, streams, stop, report).await
}

/// [`keep`] with the buses and the clock given in.
pub(crate) async fn keep_on(
    place: Place,
    system: System,
    clock: Clock,
    streams: mpsc::Receiver<UnixStream>,
    stop: impl Future<Output = ()>,
    report: impl FnMut(&State),
) -> Result<Ended, KeepError> {
    #[cfg(test)]
    {
        keep_on_with_hooks(
            place,
            system,
            clock,
            streams,
            stop,
            report,
            TestHooks::default(),
        )
        .await
    }
    #[cfg(not(test))]
    {
        run_keeping(place, system, clock, streams, stop, report).await
    }
}

#[cfg(test)]
pub(crate) async fn keep_on_with_hooks(
    place: Place,
    system: System,
    clock: Clock,
    streams: mpsc::Receiver<UnixStream>,
    stop: impl Future<Output = ()>,
    report: impl FnMut(&State),
    hooks: TestHooks,
) -> Result<Ended, KeepError> {
    let (events, heard) = mpsc::channel(MOST_WAITING);
    let (active_session, _) = watch::channel(None);
    let keeping = Keeping {
        timer: clock.timer()?,
        renewal: Renewal::new(place.runtime_dir.clone()),
        place,
        system,
        clock,
        holder: Holder::new(),
        told: State::Locked,
        keeperd: None,
        session: None,
        active_session,
        sessions: 0,
        folder: None,
        folder_close_error: None,
        opening: OpeningSlot::Idle,
        lines: JoinSet::new(),
        cuts: HashMap::new(),
        events,
        hooks,
    };
    keeping.run(streams, heard, stop, report).await
}

#[cfg(not(test))]
async fn run_keeping(
    place: Place,
    system: System,
    clock: Clock,
    streams: mpsc::Receiver<UnixStream>,
    stop: impl Future<Output = ()>,
    report: impl FnMut(&State),
) -> Result<Ended, KeepError> {
    let (events, heard) = mpsc::channel(MOST_WAITING);
    let (active_session, _) = watch::channel(None);
    let keeping = Keeping {
        timer: clock.timer()?,
        renewal: Renewal::new(place.runtime_dir.clone()),
        place,
        system,
        clock,
        holder: Holder::new(),
        told: State::Locked,
        keeperd: None,
        session: None,
        active_session,
        sessions: 0,
        folder: None,
        folder_close_error: None,
        opening: OpeningSlot::Idle,
        lines: JoinSet::new(),
        cuts: HashMap::new(),
        events,
    };
    keeping.run(streams, heard, stop, report).await
}

/// Reply channel for [`Event::Opens`]: `Done` carries a one-shot gate released
/// right after `State::Open` is committed and reported, so:
/// 1. a dropped caller causes `answer.send(OpenReply::Done(..))` to fail BEFORE
///    `State::Open` is ever published (triggering clean rollback & unmount), and
/// 2. a live caller never observes `Tell::Done` before `State::Open` is visible.
enum OpenReply {
    Done(oneshot::Receiver<()>),
    Refused(Refusal),
}

/// Failure outcome of the background unlock worker.
enum OpenFailure {
    /// Unlock was refused and any partial mount was cleanly rolled back.
    Refused(Refusal),
    /// Rollback/unmount failed after a partial or cancelled mount; the holder
    /// must NOT stay up pretending everything is cleanly `State::Locked`.
    CloseFailed(Refusal, FolderError),
}

/// What a connection's task tells the holder.
enum Event {
    /// It said who it is, and hears what stands through `say`.
    Speaks {
        id: Id,
        role: Role,
        say: mpsc::Sender<Frame>,
    },
    Asks {
        id: Id,
        ask: Ask,
        answer: oneshot::Sender<Tell>,
    },
    /// A person's key, in the session it was given in.
    Opens {
        root: RootInHand,
        session: Session,
        answer: oneshot::Sender<OpenReply>,
    },
    /// The session with this number ended.
    SessionOver(u64),
    /// keeperd said hello, whether or not there is a line in common.
    Greets { build: String, understood: bool },
    /// It is of another build, and systemd would start a holder anew.
    AnotherBuild { finding: String },
    /// keeperd closed its write half; let its queued answers flush before ending.
    HalfClosed(Id),
}

/// keeperd's line.
struct Heard {
    id: Id,
    say: mpsc::Sender<Frame>,
}

/// The session the key is bound to, and who watches it.
struct Watched {
    number: u64,
    watch: AbortHandle,
}

impl Drop for Watched {
    fn drop(&mut self) {
        self.watch.abort();
    }
}

/// One mounted closed folder bound to the current unlock session.
struct OpenFolder {
    mounted: MountedFolder,
    folder_id: FolderId,
    /// Drive prefixes held because of `AD-5` longname orphans.
    unclean_orphans: Vec<String>,
}

type OpenOutcome = Result<(Vault, Option<OpenFolder>), OpenFailure>;

/// One in-flight unlock task (envelope + optional closed-folder mount/pair/scan).
/// Kept out of the main loop's `await` so shutdown, logout, `Ask::Lock`, client
/// disconnect/timeout, and child death can cancel it immediately before
/// `State::Open` is ever published.
struct Opening {
    started_at: BootNs,
    session: Session,
    session_number: u64,
    session_watch: AbortHandle,
    answer: oneshot::Sender<OpenReply>,
    cancel: watch::Sender<bool>,
    task: JoinHandle<OpenOutcome>,
}

/// An in-flight cancellation/rollback that retains ownership of the unlock
/// worker `JoinHandle` until unmount and bare-folder `0000` locking are
/// confirmed (never abandoned on a timeout).
struct CancellingOpening {
    refusal: Refusal,
    answer: Option<oneshot::Sender<OpenReply>>,
    lock_waiters: Vec<oneshot::Sender<Tell>>,
    cleanup: JoinHandle<Result<(), FolderError>>,
}

enum OpeningSlot {
    Idle,
    Running(Opening),
    Cancelling(CancellingOpening),
}

enum OpeningEvent {
    CallerGone,
    Finished(Box<Result<OpenOutcome, tokio::task::JoinError>>),
    CancelDone(Result<Result<(), FolderError>, tokio::task::JoinError>),
}

struct Keeping {
    place: Place,
    system: System,
    clock: Clock,
    timer: Timer,
    holder: Holder,
    renewal: Renewal,
    told: State,
    keeperd: Option<Heard>,
    session: Option<Watched>,
    /// Current bound session for immediate on-demand checks by connection tasks.
    active_session: watch::Sender<Option<(u64, Session)>>,
    sessions: u64,
    folder: Option<OpenFolder>,
    /// Recorded if `clean_after_death` failed after mid-session `gocryptfs` exit,
    /// so final teardown still wipes `K` but refuses to announce `State::Locked`.
    folder_close_error: Option<FolderError>,
    opening: OpeningSlot,
    lines: JoinSet<()>,
    cuts: HashMap<Id, AbortHandle>,
    events: mpsc::Sender<Event>,
    #[cfg(test)]
    hooks: TestHooks,
}

impl Keeping {
    async fn run(
        mut self,
        mut streams: mpsc::Receiver<UnixStream>,
        mut heard: mpsc::Receiver<Event>,
        stop: impl Future<Output = ()>,
        mut report: impl FnMut(&State),
    ) -> Result<Ended, KeepError> {
        let mut stop = std::pin::pin!(stop);
        let mut stopping = false;
        // If a closed folder is configured (`protection/folder.json` present),
        // clear any dead mount and verify/lock the bare folder before READY=1.
        // Any failure is fatal: NEVER announce `State::Locked` when startup
        // bare-folder verification or dead-mount cleanup failed (B5).
        match folder::clean_closed_folder(&self.place.data_dir).await {
            Ok(false) => {}
            Ok(true) => tracing::info!("bare closed folder verified and locked"),
            Err(error) => {
                tracing::error!(
                    %error,
                    "bare closed folder check failed at startup; refusing to announce Locked"
                );
                return Err(KeepError::FolderClose(error));
            }
        }
        report(&self.told);
        loop {
            let now = self.clock.now();
            self.holder.look(now);
            let locked = self.holder.may_wipe();
            if locked.is_some() {
                let close_result = self.close_folder().await;
                // ALWAYS wipe K and clear session before reporting any close error.
                self.holder.wipe();
                self.session = None;
                self.active_session.send_replace(None);
                if let Err(error) = close_result {
                    tracing::error!(
                        %error,
                        "closed folder did not close cleanly; key is wiped, refusing to announce Locked"
                    );
                    return Err(KeepError::FolderClose(error));
                }
            }
            self.tell(now, &mut report);
            if stopping && !self.holder.holds_key() && matches!(self.opening, OpeningSlot::Idle) {
                self.farewell(&mut heard).await;
                return Ok(Ended::Stopped);
            }
            if let Some(reason) = locked {
                tracing::info!(?reason, "everything is locked, and the key is wiped");
                self.farewell(&mut heard).await;
                return Ok(Ended::Renew);
            }
            // A clock that cannot ring would keep the key for ever.
            self.timer.set(self.holder.wake_at(now))?;
            tokio::select! {
                rang = self.timer.rings() => rang?,
                () = &mut stop, if !stopping => {
                    stopping = true;
                    // Bloker 1: only cancel an active `Running` open; NEVER
                    // overwrite an already-active `Cancelling` slot (preserve
                    // its cleanup `JoinHandle` and `lock_waiters` until done!).
                    if let Some(opening) = self.take_running_opening() {
                        self.begin_cancel_opening(opening, Refusal::Shutting, None);
                    }
                    self.holder.stop(self.clock.now());
                }
                opening_event = async {
                    match &mut self.opening {
                        OpeningSlot::Idle => std::future::pending().await,
                        OpeningSlot::Running(opening) => tokio::select! {
                            () = opening.answer.closed() => OpeningEvent::CallerGone,
                            outcome = &mut opening.task => OpeningEvent::Finished(Box::new(outcome)),
                        },
                        OpeningSlot::Cancelling(cancelling) => {
                            OpeningEvent::CancelDone((&mut cancelling.cleanup).await)
                        }
                    }
                } => {
                    match opening_event {
                        OpeningEvent::CallerGone => {
                            if let Some(opening) = self.take_running_opening() {
                                tracing::info!(
                                    "unlock caller disconnected or timed out during open; cancelling"
                                );
                                self.begin_cancel_opening(opening, Refusal::Shutting, None);
                            }
                        }
                        OpeningEvent::Finished(outcome) => {
                            if let Some(opening) = self.take_running_opening() {
                                self.finish_opening(opening, *outcome, stopping, &mut report)?;
                            }
                        }
                        OpeningEvent::CancelDone(outcome) => {
                            if let OpeningSlot::Cancelling(cancelling) =
                                std::mem::replace(&mut self.opening, OpeningSlot::Idle)
                            {
                                self.finish_cancel_opening(cancelling, outcome)?;
                            }
                        }
                    }
                }
                status = async {
                    match self.folder.as_mut() {
                        Some(open) => open.mounted.wait_exit().await,
                        None => std::future::pending().await,
                    }
                } => {
                    tracing::error!(?status, "gocryptfs exited unexpectedly while open; locking session");
                    if let Some(open) = self.folder.take() {
                        if let Err(error) = open.mounted.clean_after_death().await {
                            tracing::error!(%error, "could not clean closed folder after unexpected exit");
                            self.folder_close_error = Some(error);
                        }
                    }
                    self.holder.lock(Reason::FolderLost, self.clock.now());
                }
                Some(event) = heard.recv() => {
                    if self.hear(event, stopping, &mut report).await {
                        self.farewell(&mut heard).await;
                        return Ok(Ended::Renew);
                    }
                }
                Some(stream) = streams.recv() => self.attend(stream),
                Some(ended) = self.lines.join_next_with_id() => {
                    let id = match ended {
                        Ok((id, ())) => id,
                        Err(error) => error.id(),
                    };
                    self.gone(id);
                }
            }
        }
    }

    /// Tells what stands now, if it is not what was told last.
    fn tell(&mut self, now: BootNs, report: &mut impl FnMut(&State)) {
        let state = self.holder.state(now);
        if state == self.told {
            return;
        }
        self.told = state;
        tracing::info!(?state, "what stands");
        report(&state);
        let lost = self
            .keeperd
            .as_ref()
            .is_some_and(|keeperd| keeperd.say.try_send(Tell::State(state).frame()).is_err());
        if lost {
            self.cut_keeperd();
            self.holder.hears(false, now);
        }
    }

    /// Ends keeperd's line from this side.
    fn cut_keeperd(&mut self) {
        let cut = self.keeperd.take().and_then(|it| self.cuts.remove(&it.id));
        if let Some(cut) = cut {
            cut.abort();
        }
    }

    fn gone(&mut self, id: Id) {
        self.cuts.remove(&id);
        if self
            .keeperd
            .as_ref()
            .is_some_and(|keeperd| keeperd.id == id)
        {
            tracing::info!("keeperd is not on the line");
            self.keeperd = None;
            self.holder.hears(false, self.clock.now());
        }
    }

    fn attend(&mut self, stream: UnixStream) {
        if self.lines.len() >= MOST_LINES {
            tracing::warn!("too many connections to the keeper of the key");
            return;
        }
        let attending = attend(
            stream,
            self.system.clone(),
            Hello::new(Role::Holder, &self.place.build),
            self.events.clone(),
            self.active_session.subscribe(),
        );
        let cut = self.lines.spawn(async move {
            if let Err(error) = attending.await {
                tracing::debug!(%error, "a connection to the keeper of the key ended");
            }
        });
        self.cuts.insert(cut.id(), cut);
    }

    /// Whether another program has to take this one's place.
    async fn hear(
        &mut self,
        event: Event,
        stopping: bool,
        report: &mut impl FnMut(&State),
    ) -> bool {
        let now = self.clock.now();
        match event {
            Event::Speaks { id, role, say } => self.speaks(id, role, say, now),
            Event::Asks { id, ask, answer } => {
                if self
                    .keeperd
                    .as_ref()
                    .is_some_and(|keeperd| keeperd.id == id)
                {
                    if let Ask::FlushCiphertext(rel_path) = ask {
                        self.flush_ciphertext(rel_path, now, answer);
                    } else if matches!(ask, Ask::Lock(_))
                        && !matches!(self.opening, OpeningSlot::Idle)
                    {
                        // B3a: an explicit lock arriving while an unlock is in
                        // flight cancels `Opening` and waits for confirmed
                        // rollback/unmount before answering `Tell::Done`.
                        self.lock_during_opening(answer);
                    } else {
                        let said = self.asked(ask, now);
                        // What it changed is told before it is answered.
                        self.tell(now, report);
                        let _ = answer.send(said);
                    }
                }
            }
            Event::Opens {
                root,
                session,
                answer,
            } => {
                self.start_opening(root, session, answer, now, stopping, report);
            }
            Event::SessionOver(number) => {
                let matches_opening = matches!(
                    &self.opening,
                    OpeningSlot::Running(op) if op.session_number == number
                );
                if matches_opening {
                    if let OpeningSlot::Running(opening) =
                        std::mem::replace(&mut self.opening, OpeningSlot::Idle)
                    {
                        tracing::info!("the login session ended during open; cancelling");
                        self.begin_cancel_opening(opening, Refusal::NoSession, None);
                    }
                } else {
                    let bound = self.session.as_ref().is_some_and(|it| it.number == number);
                    if bound {
                        tracing::info!("the login session ended");
                        self.holder.lock(Reason::Logout, now);
                    }
                }
            }
            Event::Greets { build, understood } => self.greets(build, understood),
            Event::AnotherBuild { finding } => {
                if !matches!(self.opening, OpeningSlot::Idle) {
                    return false;
                }
                let renews = !self.holder.holds_key() && self.renewal.is_due(&finding);
                if renews {
                    tracing::info!(finding, "another build of keeper takes over");
                }
                return renews;
            }
            Event::HalfClosed(id) => {
                if self
                    .keeperd
                    .as_ref()
                    .is_some_and(|keeperd| keeperd.id == id)
                {
                    tracing::info!("keeperd closed its side of the line");
                    self.keeperd = None;
                    self.holder.hears(false, now);
                }
            }
        }
        false
    }

    fn speaks(&mut self, id: Id, role: Role, say: mpsc::Sender<Frame>, now: BootNs) {
        if role != Role::Keeperd {
            return;
        }
        let state = self.holder.state(now);
        // Never admit a replacement keeperd line once logout/cut-off/folder-lost
        // closing or shutting has begun: keep any existing line alive to finish
        // saving and closing, and refuse the newcomer.
        match state {
            State::Closing {
                reason: Reason::Logout | Reason::CutOff | Reason::FolderLost,
                ..
            } => {
                tracing::info!(?state, "refusing replacement keeperd line during teardown");
                return;
            }
            State::Shutting { .. } => {
                tracing::info!(?state, "refusing replacement keeperd line while shutting");
                return;
            }
            _ => {}
        }
        // It may have gone while its word was on the way.
        if say.try_send(Tell::State(state).frame()).is_err() {
            return;
        }
        // The one before makes room. That is not keeperd's going, which would end
        // a closing: if it has stores open, it says so on this line now.
        self.cut_keeperd();
        self.keeperd = Some(Heard { id, say });
        self.holder.hears(true, now);
    }

    /// A keeperd of another build: with a key this holder stays until the next
    /// full lock, and without one there is nothing to protect.
    fn greets(&self, theirs: String, understood: bool) {
        let ours = &self.place.build;
        if theirs == *ours && understood {
            return;
        }
        if self.holder.holds_key() {
            tracing::info!(
                ours,
                theirs,
                understood,
                "keeperd is of another build; the key stays here until the next full lock"
            );
            return;
        }
        let (system, events) = (self.system.clone(), self.events.clone());
        let builds = format!("{ours} -> {theirs}");
        tokio::spawn(async move {
            if let Some(program) = system.starts_next().await {
                let finding = format!("{builds}, {program}");
                let _ = events.send(Event::AnotherBuild { finding }).await;
            }
        });
    }

    fn asked(&mut self, ask: Ask, now: BootNs) -> Tell {
        match ask {
            Ask::Key(name) => match self.holder.key(&name, now) {
                Ok(key) => return Tell::Key(key),
                Err(refusal) => return Tell::Refused(refusal),
            },
            Ask::Answered => {
                if let Err(refusal) = self.holder.answered(now) {
                    return Tell::Refused(refusal);
                }
            }
            Ask::Lock(reason) => self.holder.lock(reason, now),
            Ask::AtWork => self.holder.at_work(now),
            Ask::Settled => self.holder.settled(now),
            Ask::Closed => self.holder.closed(now),
            Ask::UncleanOrphans => {
                self.holder.look(now);
                if !self.holder.holds_key() {
                    return Tell::Refused(Refusal::Locked);
                }
                match self.holder.state(now) {
                    State::Shutting { .. } => return Tell::Refused(Refusal::Shutting),
                    State::Closing {
                        reason: Reason::FolderLost,
                        ..
                    } => return Tell::Refused(Refusal::FolderMount),
                    _ => {}
                }
                let drives = self
                    .folder
                    .as_ref()
                    .map(|open| open.unclean_orphans.clone())
                    .unwrap_or_default();
                return Tell::Orphans(drives);
            }
            // Handled asynchronously in `hear`, or only via `Event::Opens`.
            Ask::FlushCiphertext(_) | Ask::Open(_) => {
                return Tell::Refused(Refusal::NotUnderstood);
            }
        }
        Tell::Done
    }

    fn flush_ciphertext(&mut self, rel_path: String, now: BootNs, answer: oneshot::Sender<Tell>) {
        self.holder.look(now);
        if !self.holder.holds_key() {
            let _ = answer.send(Tell::Refused(Refusal::Locked));
            return;
        }
        if matches!(self.holder.state(now), State::Shutting { .. }) {
            let _ = answer.send(Tell::Refused(Refusal::Shutting));
            return;
        }
        let Some(open) = self.folder.as_ref() else {
            let _ = answer.send(Tell::Refused(Refusal::FolderMount));
            return;
        };
        let cipher_dir = open.mounted.cipher_dir().to_path_buf();
        let cipher_dev_ino = Some(open.mounted.cipher_dev_ino());
        let ctl_path = open.mounted.ctl_path().to_path_buf();
        tokio::spawn(async move {
            let reply = match durability::flush_ciphertext(
                &cipher_dir,
                cipher_dev_ino,
                &ctl_path,
                &rel_path,
            )
            .await
            {
                Ok(()) => Tell::Done,
                Err(error) => {
                    tracing::warn!(%error, "ciphertext durability flush failed");
                    Tell::Refused(Refusal::FolderMount)
                }
            };
            let _ = answer.send(reply);
        });
    }

    /// Extracts `OpeningSlot::Running`, leaving `OpeningSlot::Cancelling` and
    /// `OpeningSlot::Idle` untouched (preventing `stop` from dropping an active
    /// rollback `JoinHandle` or its `lock_waiters`).
    fn take_running_opening(&mut self) -> Option<Opening> {
        if matches!(self.opening, OpeningSlot::Running(_)) {
            if let OpeningSlot::Running(opening) =
                std::mem::replace(&mut self.opening, OpeningSlot::Idle)
            {
                return Some(opening);
            }
        }
        None
    }

    /// Cancels an active `Opening` on `Ask::Lock` (or attaches to an already
    /// running cancellation), answering `Tell::Done` only after confirmed
    /// rollback/unmount completes.
    fn lock_during_opening(&mut self, answer: oneshot::Sender<Tell>) {
        match std::mem::replace(&mut self.opening, OpeningSlot::Idle) {
            OpeningSlot::Running(opening) => {
                tracing::info!("explicit lock arrived during open; cancelling");
                self.begin_cancel_opening(opening, Refusal::Shutting, Some(answer));
            }
            OpeningSlot::Cancelling(mut cancelling) => {
                cancelling.lock_waiters.push(answer);
                self.opening = OpeningSlot::Cancelling(cancelling);
            }
            OpeningSlot::Idle => {
                let _ = answer.send(Tell::Done);
            }
        }
    }

    /// Starts unlocking: synchronous when already holding `K` (`given_again`),
    /// or spawns a cancellable background task when locked so shutdown, logout,
    /// `Ask::Lock`, client disconnect/timeout, and `gocryptfs` exit are
    /// observed immediately without blocking a `current_thread` runtime.
    fn start_opening(
        &mut self,
        root: RootInHand,
        session: Session,
        answer: oneshot::Sender<OpenReply>,
        now: BootNs,
        stopping: bool,
        report: &mut impl FnMut(&State),
    ) {
        self.holder.look(now);
        if stopping {
            let _ = answer.send(OpenReply::Refused(Refusal::Shutting));
            return;
        }
        if self.holder.holds_key() {
            // The envelope is not read again: the vault that is held is the one
            // that was opened. So whoever changes a way in or the policy on the
            // disk while there is a key (stories 2.6 and 4.x) has to do it
            // through this holder, or tell it. Else it goes on with the limits
            // and the envelope of before.
            let said = match self.holder.given_again(&root, now) {
                Ok(()) => {
                    self.watch(session);
                    let (tx, rx) = oneshot::channel();
                    let _ = tx.send(());
                    OpenReply::Done(rx)
                }
                Err(refusal) => OpenReply::Refused(refusal),
            };
            self.tell(now, report);
            let _ = answer.send(said);
            return;
        }
        if !matches!(self.opening, OpeningSlot::Idle) {
            let _ = answer.send(OpenReply::Refused(Refusal::Shutting));
            return;
        }

        // Start watching the bound login session BEFORE mount/pair/scan begins.
        self.sessions += 1;
        let session_number = self.sessions;
        let (system_for_watch, events_for_watch, session_for_watch) =
            (self.system.clone(), self.events.clone(), session.clone());
        let session_watch = tokio::spawn(async move {
            system_for_watch.session_ends(&session_for_watch).await;
            let _ = events_for_watch
                .send(Event::SessionOver(session_number))
                .await;
        })
        .abort_handle();

        let (cancel, cancel_rx) = watch::channel(false);
        let data_dir = self.place.data_dir.clone();
        let runtime_dir = self.place.runtime_dir.clone();
        let system_for_open = self.system.clone();
        let session_for_open = session.clone();
        #[cfg(test)]
        let during_open = self.hooks.during_open.clone();
        #[cfg(test)]
        let after_mount = self.hooks.after_mount.clone();
        #[cfg(test)]
        let fail_open_mount = self.hooks.fail_open_mount.clone();

        let task = tokio::spawn(async move {
            open_unlocked(
                root,
                data_dir,
                runtime_dir,
                system_for_open,
                session_for_open,
                cancel_rx,
                #[cfg(test)]
                during_open,
                #[cfg(test)]
                after_mount,
                #[cfg(test)]
                fail_open_mount,
            )
            .await
        });

        self.opening = OpeningSlot::Running(Opening {
            started_at: now,
            session,
            session_number,
            session_watch,
            answer,
            cancel,
            task,
        });
    }

    /// Transitions an active `Opening` into `OpeningSlot::Cancelling`, retaining
    /// ownership of its `JoinHandle` until the worker finishes and any mounted
    /// folder is confirmed unmounted (never abandoned on a timer).
    fn begin_cancel_opening(
        &mut self,
        opening: Opening,
        refusal: Refusal,
        lock_waiter: Option<oneshot::Sender<Tell>>,
    ) {
        opening.session_watch.abort();
        opening.cancel.send_replace(true);
        let task = opening.task;
        let cleanup = tokio::spawn(async move {
            match task.await {
                Ok(Ok((vault, open_folder))) => {
                    drop(vault);
                    if let Some(open) = open_folder {
                        open.mounted.unmount().await?;
                    }
                    Ok(())
                }
                Ok(Err(OpenFailure::Refused(_))) => Ok(()),
                Ok(Err(OpenFailure::CloseFailed(_, err))) => Err(err),
                // Bloker 2: a worker panic/JoinError leaves teardown
                // unconfirmed; NEVER turn it into `Ok(())` / `Tell::Done`!
                Err(join_err) => Err(FolderError::UnmountFailed(format!(
                    "unlock worker failed before teardown could be confirmed: {join_err}"
                ))),
            }
        });
        let mut lock_waiters = Vec::new();
        if let Some(waiter) = lock_waiter {
            lock_waiters.push(waiter);
        }
        self.opening = OpeningSlot::Cancelling(CancellingOpening {
            refusal,
            answer: Some(opening.answer),
            lock_waiters,
            cleanup,
        });
    }

    /// Rolls back a freshly completed unlock (before `State::Open` is ever
    /// published) by unmounting `open_folder` inside `OpeningSlot::Cancelling`.
    fn rollback_opening(
        &mut self,
        session_watch: AbortHandle,
        vault: Vault,
        open_folder: Option<OpenFolder>,
        answer: Option<oneshot::Sender<OpenReply>>,
        refusal: Refusal,
    ) {
        session_watch.abort();
        drop(vault);
        match open_folder {
            Some(open) => {
                let cleanup = tokio::spawn(async move {
                    open.mounted.unmount().await?;
                    Ok(())
                });
                self.opening = OpeningSlot::Cancelling(CancellingOpening {
                    refusal,
                    answer,
                    lock_waiters: Vec::new(),
                    cleanup,
                });
            }
            None => {
                if let Some(answer) = answer {
                    let _ = answer.send(OpenReply::Refused(refusal));
                }
            }
        }
    }

    /// Finalizes a completed cancellation/rollback, replying to the original
    /// unlock caller and any waiting `Ask::Lock` callers, or failing fatally
    /// if unmount/locking failed.
    fn finish_cancel_opening(
        &mut self,
        cancelling: CancellingOpening,
        outcome: Result<Result<(), FolderError>, tokio::task::JoinError>,
    ) -> Result<(), KeepError> {
        if let Some(answer) = cancelling.answer {
            let _ = answer.send(OpenReply::Refused(cancelling.refusal));
        }
        match outcome {
            Ok(Ok(())) => {
                for waiter in cancelling.lock_waiters {
                    let _ = waiter.send(Tell::Done);
                }
                Ok(())
            }
            Ok(Err(error)) => {
                for waiter in cancelling.lock_waiters {
                    let _ = waiter.send(Tell::Refused(Refusal::FolderMount));
                }
                tracing::error!(
                    %error,
                    "closed folder did not close cleanly during cancelled open"
                );
                Err(KeepError::FolderClose(error))
            }
            Err(join_err) => {
                for waiter in cancelling.lock_waiters {
                    let _ = waiter.send(Tell::Refused(Refusal::FolderMount));
                }
                Err(KeepError::FolderClose(FolderError::UnmountFailed(
                    join_err.to_string(),
                )))
            }
        }
    }

    /// Commits a finished unlock task synchronously (zero `.await` points
    /// between final checks and commit, after `open_unlocked` already ran its
    /// cancellable `Standing::There` session check). Rolls back without
    /// publishing `State::Open` if stopping, caller gone, folder dead, OR
    /// `opening.answer.send(OpenReply::Done(..))` fails.
    fn finish_opening(
        &mut self,
        opening: Opening,
        outcome: Result<OpenOutcome, tokio::task::JoinError>,
        stopping: bool,
        report: &mut impl FnMut(&State),
    ) -> Result<(), KeepError> {
        let (vault, mut open_folder) = match outcome {
            Ok(Ok(opened)) => opened,
            Ok(Err(OpenFailure::Refused(refusal))) => {
                opening.session_watch.abort();
                let _ = opening.answer.send(OpenReply::Refused(refusal));
                return Ok(());
            }
            Ok(Err(OpenFailure::CloseFailed(refusal, error))) => {
                opening.session_watch.abort();
                let _ = opening.answer.send(OpenReply::Refused(refusal));
                return Err(KeepError::FolderClose(error));
            }
            Err(join_err) => {
                opening.session_watch.abort();
                let _ = opening
                    .answer
                    .send(OpenReply::Refused(Refusal::FolderMount));
                // Bloker 2: worker panic leaves mount/relock state unconfirmed.
                return Err(KeepError::FolderClose(FolderError::UnmountFailed(format!(
                    "unlock worker panicked before commit: {join_err}"
                ))));
            }
        };

        if stopping || opening.answer.is_closed() {
            self.rollback_opening(
                opening.session_watch,
                vault,
                open_folder,
                Some(opening.answer),
                Refusal::Shutting,
            );
            return Ok(());
        }
        // Bloker 3: pure non-blocking check (`child.try_wait` + procfs
        // `/proc/self/mountinfo` only, NEVER FUSE `statfs` on `current_thread`);
        // full blocking FUSE `statfs` verification already ran off-thread in
        // `open_unlocked`.
        if open_folder
            .as_mut()
            .is_some_and(|open| !open.mounted.is_alive_nonblocking())
        {
            self.rollback_opening(
                opening.session_watch,
                vault,
                open_folder,
                Some(opening.answer),
                Refusal::FolderMount,
            );
            return Ok(());
        }

        // Send `Done` gate BEFORE mutating `self.holder` or reporting `Open`:
        // if the caller dropped its receiver, roll back cleanly and NEVER enter
        // `State::Open` (B3a).
        let (committed_tx, committed_rx) = oneshot::channel();
        if opening.answer.send(OpenReply::Done(committed_rx)).is_err() {
            tracing::info!("unlock caller disappeared at commit; rolling back instead of opening");
            self.rollback_opening(
                opening.session_watch,
                vault,
                open_folder,
                None,
                Refusal::Shutting,
            );
            return Ok(());
        }

        self.folder = open_folder;
        self.folder_close_error = None;
        self.active_session
            .send_replace(Some((opening.session_number, opening.session)));
        self.session = Some(Watched {
            number: opening.session_number,
            watch: opening.session_watch,
        });
        // From when the unlock arrived, not from when the disk was done.
        self.holder.opened(vault, opening.started_at);
        self.tell(self.clock.now(), report);
        let _ = committed_tx.send(());
        Ok(())
    }

    /// Runs `pair::stop` (if stores closed cleanly) and unmounts the closed
    /// folder before `K` is wiped (`AD-5`, `AD-15`, `AD-24` ¶60). Returns an
    /// error if teardown failed so the caller still wipes `K` without claiming
    /// `State::Locked`.
    async fn close_folder(&mut self) -> Result<(), FolderError> {
        #[cfg(test)]
        if let Some(fail) = self.hooks.fail_close.as_ref().and_then(|hook| hook()) {
            let _ = self.folder.take();
            return Err(fail);
        }
        let prior_error = self.folder_close_error.take();
        let Some(open) = self.folder.take() else {
            return match prior_error {
                Some(err) => Err(err),
                None => Ok(()),
            };
        };
        let mut pending_stop_io = None;
        if self.holder.closed_cleanly() {
            if let Some(vault) = self.holder.vault() {
                match self.seal_pair_on_stop(vault, &open).await {
                    Ok(pending) => pending_stop_io = pending,
                    Err(error) => {
                        tracing::warn!(%error, "could not write clean pair stop before unmount");
                    }
                }
            }
        } else {
            tracing::warn!("stores did not close cleanly; leaving pair open for unclean recovery");
        }
        let unmount_result = open.mounted.unmount().await;
        // Bloker 3: if `pair::stop` timed out on a frozen FUSE mount,
        // `unmount()` (`fusermount3 -u -z` + killing `gocryptfs`) unblocks its
        // FUSE syscall with `ENOTCONN`; join it explicitly so `PairKey` is
        // zeroized before returning instead of detaching the blocking worker.
        if let Some(stop_io) = pending_stop_io {
            let _ = stop_io.await;
        }
        let busy = unmount_result?;
        if !busy.holders.is_empty() || busy.is_incomplete() {
            tracing::warn!(
                count = busy.holders.len(),
                incomplete = busy.is_incomplete(),
                "closed folder unmounted lazily with busy holders"
            );
        }
        match prior_error {
            Some(err) => Err(err),
            None => Ok(()),
        }
    }

    /// Writes clean `pair::stop` off the async runtime. If FUSE stalls beyond
    /// [`PAIR_STOP_TIMEOUT`], returns `Ok(Some(handle))` so [`Self::close_folder`]
    /// unmounts/kills `gocryptfs` first and then joins `handle` cleanly (never
    /// abandoning the worker holding `PairKey`).
    async fn seal_pair_on_stop(
        &self,
        vault: &Vault,
        open: &OpenFolder,
    ) -> Result<Option<JoinHandle<Result<(), String>>>, String> {
        let pair_key = vault.pair_key(open.folder_id).map_err(|e| e.to_string())?;
        let data_dir = self.place.data_dir.clone();
        let marker_dir_path = open.mounted.pair_marker_dir();
        let mut stop_io = tokio::task::spawn_blocking(move || -> Result<(), String> {
            let real_data = real(&data_dir).map_err(|e| e.to_string())?;
            let env_dir = Dir::open(&envelope_folder(&real_data)).map_err(|e| e.to_string())?;
            let mut sealed = SealedFiles::new(env_dir);
            let pair_file = FileName::new(PAIR_SEALED).map_err(|e| e.to_string())?;
            let marker_dir = Dir::open(&marker_dir_path).map_err(|e| e.to_string())?;
            let found_dir = pair_key.find_directory(&sealed, pair_file);
            let found_marker = pair_key.find_marker(&marker_dir, PAIR_MARKER);
            let steps = pair::stop(&found_dir, &found_marker).map_err(|e| e.to_string())?;
            let place = PairPlace {
                files: &mut sealed,
                file: pair_file,
                closed: &marker_dir,
                marker: PAIR_MARKER,
            };
            pair_key
                .carry_out(steps, place, None)
                .map_err(|e| e.to_string())?;
            Ok(())
        });
        match timeout(PAIR_STOP_TIMEOUT, &mut stop_io).await {
            Ok(joined) => {
                joined.map_err(|e| e.to_string())??;
            }
            Err(_) => {
                tracing::warn!(
                    "pair::stop timed out on closed folder; proceeding to unmount before joining worker"
                );
                return Ok(Some(stop_io));
            }
        }
        durability::flush_ciphertext(
            open.mounted.cipher_dir(),
            Some(open.mounted.cipher_dev_ino()),
            open.mounted.ctl_path(),
            &MountedFolder::pair_marker_rel(),
        )
        .await
        .map_err(|e| e.to_string())?;
        Ok(None)
    }

    /// Binds the key to the session a person gave it in.
    fn watch(&mut self, session: Session) {
        self.sessions += 1;
        let number = self.sessions;
        self.active_session
            .send_replace(Some((number, session.clone())));
        let (system, events) = (self.system.clone(), self.events.clone());
        let watching = tokio::spawn(async move {
            system.session_ends(&session).await;
            let _ = events.send(Event::SessionOver(number)).await;
        });
        self.session = Some(Watched {
            number,
            watch: watching.abort_handle(),
        });
    }

    /// Lets the last word be read, but waits for nobody.
    async fn farewell(&mut self, heard: &mut mpsc::Receiver<Event>) {
        // Drop any queued-but-unprocessed events so connections waiting on an
        // unhandled `Ask` release their writer handle immediately instead of
        // waiting out `FAREWELL`, while already-answered `Ask`s still flush
        // their reply frame before closing.
        heard.close();
        while heard.try_recv().is_ok() {}
        self.keeperd = None;
        let ended = async { while self.lines.join_next().await.is_some() {} };
        let _ = timeout(FAREWELL, ended).await;
    }
}

/// Latch folder adapter that tolerates a missing `<data>.latch/` directory
/// during read-only inspection (`vault-format §§48–49`) and creates it (`0700`)
/// ONLY when `Protection::take_over` writes the restored latch AFTER
/// authenticating the root key against the envelope MAC (`INV-6`).
struct LazyLatchDir {
    path: PathBuf,
    dir: std::cell::RefCell<Option<Dir>>,
}

impl LazyLatchDir {
    fn open(path: PathBuf) -> io::Result<Self> {
        match Dir::open(&path) {
            Ok(dir) => Ok(Self {
                path,
                dir: std::cell::RefCell::new(Some(dir)),
            }),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                match std::fs::symlink_metadata(&path) {
                    Err(meta) if meta.kind() == io::ErrorKind::NotFound => Ok(Self {
                        path,
                        dir: std::cell::RefCell::new(None),
                    }),
                    Ok(_) => Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "latch folder path is not a real directory",
                    )),
                    Err(meta) => Err(meta),
                }
            }
            Err(error) => Err(error),
        }
    }

    fn ensure_dir(&self) -> io::Result<std::cell::Ref<'_, Dir>> {
        if self.dir.borrow().is_none() {
            use std::os::unix::fs::DirBuilderExt as _;
            match std::fs::DirBuilder::new().mode(0o700).create(&self.path) {
                Ok(()) => {}
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(error),
            }
            let opened = Dir::open(&self.path)?;
            if let Some(parent) = self.path.parent() {
                let parent_dir = Dir::open(parent)?;
                keeper_vault::Folder::sync_folder(&parent_dir)?;
            }
            *self.dir.borrow_mut() = Some(opened);
        }
        std::cell::Ref::filter_map(self.dir.borrow(), Option::as_ref)
            .map_err(|_| io::Error::other("latch directory unavailable after open"))
    }
}

impl keeper_vault::Folder for LazyLatchDir {
    type New = <Dir as keeper_vault::Folder>::New;

    fn names(&self) -> io::Result<Vec<std::ffi::OsString>> {
        match self.dir.borrow().as_ref() {
            Some(dir) => dir.names(),
            None => Ok(Vec::new()),
        }
    }

    fn read(&self, name: &str, most: usize) -> io::Result<Option<Vec<u8>>> {
        match self.dir.borrow().as_ref() {
            Some(dir) => dir.read(name, most),
            None => Ok(None),
        }
    }

    fn create(&self, name: &str) -> io::Result<Self::New> {
        self.ensure_dir()?.create(name)
    }

    fn write(&self, new: &mut Self::New, bytes: &[u8]) -> io::Result<()> {
        self.ensure_dir()?.write(new, bytes)
    }

    fn sync(&self, new: Self::New) -> io::Result<()> {
        self.ensure_dir()?.sync(new)
    }

    fn sync_file(&self, name: &str) -> io::Result<bool> {
        match self.dir.borrow().as_ref() {
            Some(dir) => dir.sync_file(name),
            None => Ok(false),
        }
    }

    fn rename(&self, from: &str, to: &str) -> io::Result<()> {
        self.ensure_dir()?.rename(from, to)
    }

    fn remove(&self, name: &str) -> io::Result<bool> {
        match self.dir.borrow().as_ref() {
            Some(dir) => dir.remove(name),
            None => Ok(false),
        }
    }

    fn sync_folder(&self) -> io::Result<()> {
        match self.dir.borrow().as_ref() {
            Some(dir) => dir.sync_folder(),
            None => Ok(()),
        }
    }
}

fn protection_for(data_dir: &Path) -> Result<Protection<Dir, LazyLatchDir>, VaultError> {
    let folders = Folders {
        envelopes: Dir::open(&envelope_folder(&real(data_dir)?))?,
        latches: LazyLatchDir::open(latch_folder(data_dir)?)?,
    };
    Ok(Protection::new(Platform::Linux, folders))
}

async fn unmount_or_fail(mounted: MountedFolder, refusal: Refusal) -> OpenFailure {
    match mounted.unmount().await {
        Ok(_) => OpenFailure::Refused(refusal),
        Err(err) => {
            tracing::error!(%err, ?refusal, "rollback unmount failed during open");
            OpenFailure::CloseFailed(refusal, err)
        }
    }
}

async fn clean_death_or_fail(mounted: MountedFolder) -> OpenFailure {
    match mounted.clean_after_death().await {
        Ok(()) => OpenFailure::Refused(Refusal::FolderMount),
        Err(err) => {
            tracing::error!(%err, "cleanup after gocryptfs death failed during open");
            OpenFailure::CloseFailed(Refusal::FolderMount, err)
        }
    }
}

/// Cancellable unlock worker: offloads synchronous envelope/config/FUSE
/// pairing I/O off the `current_thread` runtime, optionally mounts/pairs/scans
/// the closed folder, runs a cancellable final `Standing::There` login-session
/// check, and cleanly rolls back on cancellation, session loss, or child death.
#[allow(clippy::too_many_arguments)]
async fn open_unlocked(
    root: RootInHand,
    data_dir: PathBuf,
    runtime_dir: Option<PathBuf>,
    system: System,
    session: Session,
    mut cancel: watch::Receiver<bool>,
    #[cfg(test)] during_open: Option<DuringOpenHook>,
    #[cfg(test)] after_mount: Option<DuringOpenHook>,
    #[cfg(test)] fail_open_mount: Option<
        std::sync::Arc<dyn Fn() -> Option<FolderError> + Send + Sync>,
    >,
) -> OpenOutcome {
    if *cancel.borrow() {
        return Err(OpenFailure::Refused(Refusal::Shutting));
    }

    // Offload envelope opening + latch write off the async worker thread.
    // Bloker 3: keep & join `env_task` on cancel so `root` / `Vault` (holding
    // `K`) is explicitly dropped & zeroized before cancellation completes.
    let dir_for_env = data_dir.clone();
    let mut env_task = tokio::task::spawn_blocking(move || {
        protection_for(&dir_for_env).and_then(|mut it| it.take_over(root))
    });
    let opened = tokio::select! {
        res = &mut env_task => res.map_err(|_| OpenFailure::Refused(Refusal::Envelope))?,
        () = wait_cancelled(&mut cancel) => {
            if let Ok(Ok((vault, _latch))) = env_task.await {
                drop(vault);
            }
            return Err(OpenFailure::Refused(Refusal::Shutting));
        }
    };
    let (vault, latch) = opened.map_err(|error| {
        tracing::warn!(%error, "a key was given that opened nothing");
        OpenFailure::Refused(match error {
            VaultError::KeyRefused => Refusal::KeyRefused,
            _ => Refusal::Envelope,
        })
    })?;
    tracing::info!(?latch, "a person's key opened the envelope");

    #[cfg(test)]
    if let Some(hook) = during_open {
        hook(cancel.clone()).await.map_err(OpenFailure::Refused)?;
    }

    #[cfg(test)]
    if let Some(error) = fail_open_mount.as_ref().and_then(|hook| hook()) {
        return Err(classify_mount_error(error));
    }

    if *cancel.borrow() {
        return Err(OpenFailure::Refused(Refusal::Shutting));
    }
    let dir_for_cfg = data_dir.clone();
    let mut cfg_task = tokio::task::spawn_blocking(move || FolderConfig::load(&dir_for_cfg));
    let folder_cfg = tokio::select! {
        res = &mut cfg_task => res
            .map_err(|_| OpenFailure::Refused(Refusal::FolderMount))?
            .map_err(|error| {
                tracing::warn!(%error, "closed folder configuration could not be read");
                OpenFailure::Refused(map_folder_error(&error))
            })?,
        () = wait_cancelled(&mut cancel) => {
            let _ = cfg_task.await;
            return Err(OpenFailure::Refused(Refusal::Shutting));
        }
    };
    let mut open_folder = match folder_cfg {
        Some(cfg) => Some(
            open_folder_cancellable(
                &vault,
                cfg,
                &data_dir,
                runtime_dir.as_deref(),
                &mut cancel,
                #[cfg(test)]
                after_mount,
            )
            .await?,
        ),
        None => None,
    };

    // B3a: final login-session check raced with cancellation and child death.
    // Requires `Standing::There` — NEVER commits `State::Open` on `Gone` OR
    // `Standing::Unknown`!
    let standing = tokio::select! {
        standing = system.session_stands(&session) => standing,
        status = async {
            match open_folder.as_mut() {
                Some(open) => open.mounted.wait_exit().await,
                None => std::future::pending().await,
            }
        } => {
            tracing::error!(?status, "gocryptfs died during final login-session check");
            if let Some(open) = open_folder {
                return Err(clean_death_or_fail(open.mounted).await);
            }
            return Err(OpenFailure::Refused(Refusal::FolderMount));
        }
        () = wait_cancelled(&mut cancel) => {
            if let Some(open) = open_folder {
                return Err(unmount_or_fail(open.mounted, Refusal::Shutting).await);
            }
            return Err(OpenFailure::Refused(Refusal::Shutting));
        }
    };
    if standing != Standing::There {
        tracing::info!(?standing, "login session no longer stands at open commit");
        if let Some(open) = open_folder {
            return Err(unmount_or_fail(open.mounted, Refusal::NoSession).await);
        }
        return Err(OpenFailure::Refused(Refusal::NoSession));
    }

    // Bloker 2/3: run the blocking FUSE `statfs` liveness check off-thread
    // (raced with child exit AND cancel) right before returning to synchronous
    // `finish_opening`.
    if let Some(open) = open_folder.as_mut() {
        match open.mounted.is_alive_cancellable(&mut cancel).await {
            Some(true) => {}
            Some(false) => {
                if let Some(open) = open_folder {
                    return Err(clean_death_or_fail(open.mounted).await);
                }
                return Err(OpenFailure::Refused(Refusal::FolderMount));
            }
            None => {
                if let Some(open) = open_folder {
                    return Err(unmount_or_fail(open.mounted, Refusal::Shutting).await);
                }
                return Err(OpenFailure::Refused(Refusal::Shutting));
            }
        }
    }

    if *cancel.borrow() {
        if let Some(open) = open_folder {
            return Err(unmount_or_fail(open.mounted, Refusal::Shutting).await);
        }
        return Err(OpenFailure::Refused(Refusal::Shutting));
    }
    Ok((vault, open_folder))
}

fn classify_mount_error(error: FolderError) -> OpenFailure {
    let refusal = map_folder_error(&error);
    if error.is_teardown_failure() {
        OpenFailure::CloseFailed(refusal, error)
    } else {
        OpenFailure::Refused(refusal)
    }
}

/// Opens the closed `gocryptfs` folder, verifies and advances both pair halves
/// off the async worker thread (`AD-24`, ¶57–62), flushes the pair marker's
/// ciphertext (`Q-9`), and scans for longname orphans on **every** open
/// (`AD-5`), watching child exit and cancellation throughout.
async fn open_folder_cancellable(
    vault: &Vault,
    cfg: FolderConfig,
    data_dir: &Path,
    runtime_dir: Option<&Path>,
    cancel: &mut watch::Receiver<bool>,
    #[cfg(test)] after_mount: Option<DuringOpenHook>,
) -> Result<OpenFolder, OpenFailure> {
    let pair_sealing = vault
        .sealing_key(Purpose::Pair)
        .map_err(|_| OpenFailure::Refused(Refusal::PairDamaged))?;
    let dir_for_pair = data_dir.to_path_buf();
    let mut dir_half_task = tokio::task::spawn_blocking(move || {
        let real_data = real(&dir_for_pair).map_err(|_| Refusal::Envelope)?;
        let env_dir = Dir::open(&envelope_folder(&real_data)).map_err(|_| Refusal::Envelope)?;
        let sealed = SealedFiles::new(env_dir);
        let pair_file = FileName::new(PAIR_SEALED).map_err(|_| Refusal::PairDamaged)?;
        let found_dir = pair::find_directory(&pair_sealing, &sealed, pair_file);
        let Some(dir_half) = found_dir.half().copied() else {
            let why = found_dir.refusal().unwrap_or(PairRefused::Missing);
            tracing::warn!(%why, "directory pair half could not be opened");
            return Err(map_pair_refusal(why));
        };
        Ok((real_data, dir_half.folder()))
    });
    let (real_data, folder_id) = tokio::select! {
        res = &mut dir_half_task => res
            .map_err(|_| OpenFailure::Refused(Refusal::PairDamaged))?
            .map_err(OpenFailure::Refused)?,
        () = wait_cancelled(cancel) => {
            let _ = dir_half_task.await;
            return Err(OpenFailure::Refused(Refusal::Shutting));
        }
    };
    let password = vault
        .folder_password(folder_id)
        .map_err(|_| OpenFailure::Refused(Refusal::FolderMount))?;
    let pair_key = vault
        .pair_key(folder_id)
        .map_err(|_| OpenFailure::Refused(Refusal::PairDamaged))?;

    let runtime_dir = runtime_dir.ok_or(OpenFailure::Refused(Refusal::FolderMount))?;
    let mut mounted = MountedFolder::mount(cfg, &password, runtime_dir, cancel)
        .await
        .map_err(|error| {
            tracing::warn!(%error, "could not mount closed folder");
            classify_mount_error(error)
        })?;

    if *cancel.borrow() {
        return Err(unmount_or_fail(mounted, Refusal::Shutting).await);
    }

    // Offload synchronous FUSE + disk pairing (`pair::start` + `carry_out`)
    // off the `current_thread` runtime while watching child exit and cancel!
    let marker_dir_path = mounted.pair_marker_dir();
    let mut pair_task = tokio::task::spawn_blocking(move || -> Result<bool, Refusal> {
        let env_dir = Dir::open(&envelope_folder(&real_data)).map_err(|_| Refusal::Envelope)?;
        let mut sealed = SealedFiles::new(env_dir);
        let pair_file = FileName::new(PAIR_SEALED).map_err(|_| Refusal::PairDamaged)?;
        let found_dir = pair_key.find_directory(&sealed, pair_file);
        let marker_dir = Dir::open(&marker_dir_path).map_err(|error| {
            tracing::warn!(%error, "could not open pair marker directory inside closed folder");
            Refusal::PairDamaged
        })?;
        let found_marker = pair_key.find_marker(&marker_dir, PAIR_MARKER);
        let PairStart { clean, steps } = pair::start(&found_dir, &found_marker).map_err(|r| {
            tracing::warn!(%r, "data directory and closed folder pair refused");
            map_pair_refusal(r)
        })?;
        let place = PairPlace {
            files: &mut sealed,
            file: pair_file,
            closed: &marker_dir,
            marker: PAIR_MARKER,
        };
        pair_key.carry_out(steps, place, None).map_err(|error| {
            tracing::warn!(%error, "could not advance pair halves on open");
            Refusal::PairDamaged
        })?;
        Ok(clean)
    });
    let clean = tokio::select! {
        res = &mut pair_task => match res {
            Ok(Ok(clean)) => clean,
            Ok(Err(refusal)) => return Err(unmount_or_fail(mounted, refusal).await),
            Err(_) => return Err(unmount_or_fail(mounted, Refusal::PairDamaged).await),
        },
        status = mounted.wait_exit() => {
            tracing::error!(?status, "gocryptfs died during pairing");
            let failure = clean_death_or_fail(mounted).await;
            let _ = pair_task.await;
            return Err(failure);
        }
        () = wait_cancelled(cancel) => {
            let failure = unmount_or_fail(mounted, Refusal::Shutting).await;
            let _ = pair_task.await;
            return Err(failure);
        }
    };

    // Flush pair marker ciphertext while watching child death and cancellation.
    let cipher_dir = mounted.cipher_dir().to_path_buf();
    let cipher_dev_ino = Some(mounted.cipher_dev_ino());
    let ctl_path = mounted.ctl_path().to_path_buf();
    let pair_rel = MountedFolder::pair_marker_rel();
    let flush_res = tokio::select! {
        res = durability::flush_ciphertext(&cipher_dir, cipher_dev_ino, &ctl_path, &pair_rel) => {
            res
        }
        status = mounted.wait_exit() => {
            tracing::error!(?status, "gocryptfs died during pair marker flush");
            return Err(clean_death_or_fail(mounted).await);
        }
        () = wait_cancelled(cancel) => {
            return Err(unmount_or_fail(mounted, Refusal::Shutting).await);
        }
    };
    if let Err(error) = flush_res {
        tracing::warn!(%error, "could not flush pair marker ciphertext");
        return Err(unmount_or_fail(mounted, Refusal::FolderMount).await);
    }

    #[cfg(test)]
    if let Some(hook) = after_mount {
        let hook_res = tokio::select! {
            res = hook(cancel.clone()) => res,
            status = mounted.wait_exit() => {
                tracing::error!(?status, "gocryptfs died during post-mount test hook");
                return Err(clean_death_or_fail(mounted).await);
            }
            () = wait_cancelled(cancel) => {
                return Err(unmount_or_fail(mounted, Refusal::Shutting).await);
            }
        };
        if let Err(refusal) = hook_res {
            return Err(unmount_or_fail(mounted, refusal).await);
        }
    }

    // Scan the ciphertext tree for longname orphans on EVERY open (not only
    // when `!clean`) so unresolved orphans never vanish across a clean lock
    // and reopen. Cooperatively cancel the blocking scan worker on cancel or
    // child exit and wait for it to stop before unmounting!
    let scan_cancel_flag = Arc::new(AtomicBool::new(*cancel.borrow()));
    let (scan_cancel_tx, scan_cancel_rx) = watch::channel(*cancel.borrow());
    let scan_flag_for_task = scan_cancel_flag.clone();
    let mut scan_task = tokio::spawn(async move {
        durability::scan_orphans_with_ctl(
            &cipher_dir,
            cipher_dev_ino,
            &ctl_path,
            scan_flag_for_task,
            scan_cancel_rx,
        )
        .await
    });
    let scan_res = tokio::select! {
        res = &mut scan_task => res.map_err(|e| io::Error::other(e.to_string())).and_then(|r| r),
        status = mounted.wait_exit() => {
            tracing::error!(?status, "gocryptfs died during longname orphan scan");
            scan_cancel_flag.store(true, Ordering::SeqCst);
            scan_cancel_tx.send_replace(true);
            let _ = scan_task.await;
            return Err(clean_death_or_fail(mounted).await);
        }
        () = wait_cancelled(cancel) => {
            scan_cancel_flag.store(true, Ordering::SeqCst);
            scan_cancel_tx.send_replace(true);
            let _ = scan_task.await;
            return Err(unmount_or_fail(mounted, Refusal::Shutting).await);
        }
    };
    let unclean_orphans = match scan_res {
        Ok(scan) => {
            if !scan.is_clean() {
                tracing::warn!(
                    orphans = scan.orphans,
                    held_drives = ?scan.held_drives,
                    clean_stop = clean,
                    "orphaned longname files found; holding deletions"
                );
            }
            scan.held_drives
        }
        Err(error) => {
            tracing::error!(
                %error,
                "orphan longname scan failed; holding all drives"
            );
            vec![ALL_DRIVES.to_owned()]
        }
    };

    if *cancel.borrow() {
        return Err(unmount_or_fail(mounted, Refusal::Shutting).await);
    }
    match mounted.is_alive_cancellable(cancel).await {
        Some(true) => {}
        Some(false) => return Err(clean_death_or_fail(mounted).await),
        None => return Err(unmount_or_fail(mounted, Refusal::Shutting).await),
    }

    tracing::info!(
        mount = %mounted.mount_point().display(),
        clean,
        orphans = unclean_orphans.len(),
        "closed folder mounted and paired"
    );
    Ok(OpenFolder {
        mounted,
        folder_id,
        unclean_orphans,
    })
}

/// Checks whether the currently bound login session still stands before
/// serving `State::Open`, keys or presence updates. Returns `true` if the
/// bound session was found gone (and [`Event::SessionOver`] was queued).
async fn check_session(
    system: &System,
    active: &watch::Receiver<Option<(u64, Session)>>,
    events: &mpsc::Sender<Event>,
) -> bool {
    let bound = active.borrow().clone();
    if let Some((number, session)) = bound {
        if system.session_stands(&session).await == Standing::Gone {
            let _ = events.send(Event::SessionOver(number)).await;
            return true;
        }
    }
    false
}

/// One connection, from the question who it is to its end.
async fn attend(
    mut stream: UnixStream,
    system: System,
    hello: Hello,
    events: mpsc::Sender<Event>,
    active_session: watch::Receiver<Option<(u64, Session)>>,
) -> io::Result<()> {
    let Some(peer) = system.admit(&stream, KEEPERD).await? else {
        return Ok(());
    };
    let theirs = timeout(HELLO, Hello::read(&mut stream)).await??;
    let (read, mut write) = {
        use tokio::io::AsyncWriteExt as _;
        stream.write_all(&hello.frame()).await?;
        stream.into_split()
    };
    let understood = hello.common(&theirs).is_some();
    if theirs.role == Role::Keeperd {
        // Before the line may end: a holder without a key makes room for one that
        // speaks this keeperd's.
        let build = theirs.build.clone();
        let _ = events.send(Event::Greets { build, understood }).await;
    }
    if !understood || theirs.role == Role::Holder {
        tracing::warn!(lines = ?theirs.lines, build = %theirs.build, "no line in common");
        return Ok(());
    }
    if theirs.role == Role::Keeperd && check_session(&system, &active_session, &events).await {
        // The bound login session is already gone: refuse the replacement line
        // while letting any existing line finish saving.
        tracing::info!("refusing replacement keeperd line after logout");
        return Ok(());
    }
    tracing::info!(role = ?theirs.role, build = %theirs.build, "on the key's line");
    let (say, mut said) = mpsc::channel(MOST_WAITING);
    let answers = say.downgrade();
    // keeperd's line is the holder's to end: it says its last word and lets go.
    let _kept = (theirs.role == Role::Handing).then(|| say.clone());
    let speaks = Event::Speaks {
        id: tokio::task::id(),
        role: theirs.role,
        say,
    };
    let _ = events.send(speaks).await;
    // A line lives as long as the process that made it, whoever holds its end.
    let writing = writes(&mut write, &mut said);
    tokio::pin!(writing);
    tokio::select! {
        () = peer.ends() => Ok(()),
        done = &mut writing => done,
        done = reads(read, theirs.role, &system, &events, &active_session, answers) => {
            drop(_kept);
            match done {
                Ok(()) => {
                    // The peer half-closed (`SHUT_WR`): drop the channel sender
                    // and flush any already-queued answers before returning.
                    let notify = async {
                        if theirs.role == Role::Keeperd {
                            let _ = events.send(Event::HalfClosed(tokio::task::id())).await;
                        }
                        std::future::pending::<()>().await
                    };
                    tokio::select! {
                        () = peer.ends() => Ok(()),
                        () = notify => unreachable!(),
                        written = timeout(FAREWELL, &mut writing) => written.unwrap_or(Ok(())),
                    }
                }
                Err(error) => Err(error),
            }
        }
    }
}

async fn writes(to: &mut OwnedWriteHalf, said: &mut mpsc::Receiver<Frame>) -> io::Result<()> {
    use tokio::io::AsyncWriteExt as _;
    while let Some(frame) = said.recv().await {
        to.write_all(&frame).await?;
    }
    Ok(())
}

/// Waits until a `Handing` peer either closes the full socket (`POLLHUP` /
/// `POLLERR`, e.g. `Handing::give` timed out and dropped its `UnixStream`) or
/// sends unexpected pipelined bytes while `Ask::Open` is still in flight.
///
/// Half-closing (`SHUT_WR`) leaves the peer's read half open (no `POLLHUP`) so
/// the holder still finishes opening and delivers its reply.
async fn handing_peer_gone(from: &mut OwnedReadHalf) -> io::Result<()> {
    let mut probe = [0u8; 1];
    match from.read(&mut probe).await {
        Ok(0) => {
            // Distinguish full close (`POLLHUP`/`POLLERR`) from `SHUT_WR`
            // half-close (peer still waiting for the answer).
            loop {
                if peer_hup(from.as_ref().as_fd()) {
                    return Ok(());
                }
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        }
        Err(_) => Ok(()),
        Ok(_) => Err(line::garbled()),
    }
}

fn peer_hup(fd: rustix::fd::BorrowedFd<'_>) -> bool {
    let mut fds = [PollFd::new(&fd, PollFlags::ERR | PollFlags::HUP)];
    let zero = Timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    match event::poll(&mut fds, Some(&zero)) {
        Ok(_) => fds[0]
            .revents()
            .intersects(PollFlags::HUP | PollFlags::ERR | PollFlags::NVAL),
        Err(_) => false,
    }
}

/// Takes one question after the other: the next is read when this one is
/// answered.
async fn reads(
    mut from: OwnedReadHalf,
    role: Role,
    system: &System,
    events: &mpsc::Sender<Event>,
    active_session: &watch::Receiver<Option<(u64, Session)>>,
    say: mpsc::WeakSender<Frame>,
) -> io::Result<()> {
    while let Some((kind, body)) = line::read(&mut from).await? {
        let said = match (role, Ask::read(kind, body)) {
            (Role::Handing, Some(Ask::Open(root))) => {
                // Watch for full peer disconnect/timeout while opening runs
                // (without aborting a `SHUT_WR` half-close): returning drops
                // the `oneshot::Receiver`, immediately waking
                // `Opening::answer.closed()` so any mount is cancelled cleanly.
                tokio::select! {
                    reply = opens(root, system, events) => reply,
                    gone = handing_peer_gone(&mut from) => return gone,
                }
            }
            (Role::Keeperd, Some(ask)) => {
                if matches!(ask, Ask::Key(_) | Ask::Answered) {
                    let _ = check_session(system, active_session, events).await;
                }
                // Keep a strong sender across the in-flight `Ask` so a reply
                // already sent right before `farewell()` (e.g. `Ask::Lock`
                // completing `Cancelling` on `stop`) is never lost when
                // `self.keeperd` is dropped before `reads` polls `said.await`.
                let Some(say_now) = say.upgrade() else {
                    return std::future::pending().await;
                };
                let (answer, said) = oneshot::channel();
                if events
                    .send(Event::Asks {
                        id: tokio::task::id(),
                        ask,
                        answer,
                    })
                    .await
                    .is_err()
                {
                    drop(say_now);
                    return std::future::pending().await;
                }
                match said.await.ok() {
                    Some(reply) => {
                        if say_now.send(reply.frame()).await.is_err() {
                            break;
                        }
                        continue;
                    }
                    None => {
                        drop(say_now);
                        return std::future::pending().await;
                    }
                }
            }
            _ => Some(Tell::Refused(Refusal::NotUnderstood)),
        };
        let (Some(said), Some(say)) = (said, say.upgrade()) else {
            // The holder let go of this line. Its last word may still be on the
            // way out: who writes it ends the line, not who reads.
            return std::future::pending().await;
        };
        if say.send(said.frame()).await.is_err() {
            break;
        }
    }
    Ok(())
}

/// A key is taken only where a person sits, for it goes when they do.
async fn opens(root: RootInHand, system: &System, events: &mpsc::Sender<Event>) -> Option<Tell> {
    let session = system.session_in_time().await;
    let Some(session) = session else {
        return Some(Tell::Refused(Refusal::NoSession));
    };
    let (answer, said) = oneshot::channel();
    let opens = Event::Opens {
        root,
        session,
        answer,
    };
    let _ = events.send(opens).await;
    match said.await.ok()? {
        OpenReply::Done(committed) => {
            let _ = committed.await;
            Some(Tell::Done)
        }
        OpenReply::Refused(refusal) => Some(Tell::Refused(refusal)),
    }
}

fn map_folder_error(error: &FolderError) -> Refusal {
    match error {
        FolderError::BareFolderNotEmpty => Refusal::BareFolderNotEmpty,
        FolderError::BareFolderDamaged(_) => Refusal::BareFolderDamaged,
        FolderError::GocryptfsTooOld { .. } => Refusal::GocryptfsTooOld,
        _ => Refusal::FolderMount,
    }
}

fn map_pair_refusal(refusal: PairRefused) -> Refusal {
    match refusal {
        PairRefused::FolderOlder => Refusal::FolderOlder,
        PairRefused::DirectoryOlder => Refusal::DirectoryOlder,
        PairRefused::OtherPair => Refusal::OtherPair,
        _ => Refusal::PairDamaged,
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod lazy_latch_tests {
    use std::os::unix::fs::PermissionsExt as _;

    use keeper_vault::{EntryKey, LatchFound, PersonKey, RecoveryKey};

    use super::*;

    #[test]
    fn missing_latch_directory_creates_nothing_on_refusal_and_restores_on_take_over() {
        let root = tempfile::tempdir().unwrap();
        let data = root.path().join("data");
        let env_dir = envelope_folder(&data);
        let latch_dir = latch_folder(&data).unwrap();
        for dir in [&env_dir, &latch_dir] {
            std::fs::create_dir_all(dir).unwrap();
            std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        let mut prot = Protection::new(
            Platform::Linux,
            Folders {
                envelopes: Dir::open(&env_dir).unwrap(),
                latches: Dir::open(&latch_dir).unwrap(),
            },
        );
        let entry = EntryKey::generate().unwrap();
        let recovery = RecoveryKey::generate().unwrap();
        let unlocked = prot.create(&entry, &recovery, false).unwrap();

        // Build a root from a foreign vault to exercise MAC refusal.
        let other = tempfile::tempdir().unwrap();
        let other_env = other.path().join("env");
        let other_latch = other.path().join("latch");
        std::fs::create_dir_all(&other_env).unwrap();
        std::fs::create_dir_all(&other_latch).unwrap();
        let mut other_prot = Protection::new(
            Platform::Linux,
            Folders {
                envelopes: Dir::open(&other_env).unwrap(),
                latches: Dir::open(&other_latch).unwrap(),
            },
        );
        let wrong_root = other_prot
            .create(
                &EntryKey::generate().unwrap(),
                &RecoveryKey::generate().unwrap(),
                false,
            )
            .unwrap()
            .vault
            .hand_over();

        // Remove the ENTIRE latch directory.
        std::fs::remove_dir_all(&latch_dir).unwrap();
        assert!(!latch_dir.exists());

        // 1. Wrong root: refused with KeyRefused, latch directory is NOT created.
        let err = protection_for(&data)
            .unwrap()
            .take_over(wrong_root)
            .err()
            .expect("foreign root refused");
        assert!(matches!(err, VaultError::KeyRefused), "{err}");
        assert!(
            !latch_dir.exists(),
            "refused take_over must not create missing latch directory"
        );

        // 2. Valid root: succeeds, reports LatchFound::Missing, and restores `<data>.latch/latch`.
        let valid_root = protection_for(&data)
            .unwrap()
            .unwrap_read_only(&PersonKey::Entry(&entry))
            .unwrap();
        assert!(!latch_dir.exists());
        let (vault, found) = protection_for(&data)
            .unwrap()
            .take_over(valid_root)
            .unwrap();
        assert_eq!(found, LatchFound::Missing);
        assert_eq!(
            vault.database_key().unwrap().raw(),
            unlocked.vault.database_key().unwrap().raw()
        );
        assert!(latch_dir.join("latch").is_file());
        let mode = std::fs::metadata(&latch_dir).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o700);
    }
}
