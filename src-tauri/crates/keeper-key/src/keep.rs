//! The holder at work: one task that owns the key and hears everything, and a
//! task for each connection, which sees no more than what is said on it.

use std::collections::HashMap;
use std::future::Future;
use std::io;
use std::os::fd::AsFd as _;
use std::path::{Path, PathBuf};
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
use crate::folder::{self, FolderConfig, FolderError, MountedFolder};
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
/// How long a cancelled in-flight open task is given to finish unmounting.
const CANCEL_CLEANUP: Duration = Duration::from_secs(15);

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

/// Test-only hooks for deterministic cancellation and teardown-failure tests
/// without requiring FUSE privileges.
#[cfg(test)]
#[derive(Clone, Default)]
pub(crate) struct TestHooks {
    pub during_open: Option<DuringOpenHook>,
    pub fail_close: Option<std::sync::Arc<dyn Fn() -> Option<FolderError> + Send + Sync>>,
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
        opening: None,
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
        opening: None,
        lines: JoinSet::new(),
        cuts: HashMap::new(),
        events,
    };
    keeping.run(streams, heard, stop, report).await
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
        answer: oneshot::Sender<Tell>,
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

/// One in-flight unlock task (envelope + optional closed-folder mount/pair/scan).
/// Kept out of the main loop's `await` so shutdown, logout, client timeout, and
/// child death can cancel it immediately before `State::Open` is ever published.
struct Opening {
    started_at: BootNs,
    session: Session,
    session_number: u64,
    session_watch: AbortHandle,
    answer: oneshot::Sender<Tell>,
    cancel: watch::Sender<bool>,
    task: JoinHandle<Result<(Vault, Option<OpenFolder>), Refusal>>,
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
    opening: Option<Opening>,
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
        match folder::clean_closed_folder(&self.place.data_dir).await {
            Ok(false) => {}
            Ok(true) => tracing::info!("bare closed folder verified and locked"),
            Err(error) => {
                tracing::warn!(%error, "bare closed folder check failed at startup; staying locked");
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
            if stopping && !self.holder.holds_key() && self.opening.is_none() {
                self.farewell().await;
                return Ok(Ended::Stopped);
            }
            if let Some(reason) = locked {
                tracing::info!(?reason, "everything is locked, and the key is wiped");
                self.farewell().await;
                return Ok(Ended::Renew);
            }
            // A clock that cannot ring would keep the key for ever.
            self.timer.set(self.holder.wake_at(now))?;
            tokio::select! {
                rang = self.timer.rings() => rang?,
                () = &mut stop, if !stopping => {
                    stopping = true;
                    if let Some(opening) = self.opening.take() {
                        self.cancel_opening(opening, Refusal::Shutting).await;
                    }
                    self.holder.stop(self.clock.now());
                }
                opening_event = async {
                    match self.opening.as_mut() {
                        Some(opening) => tokio::select! {
                            () = opening.answer.closed() => None,
                            outcome = &mut opening.task => Some(outcome),
                        },
                        None => std::future::pending().await,
                    }
                } => {
                    if let Some(opening) = self.opening.take() {
                        match opening_event {
                            None => {
                                tracing::info!("unlock caller disconnected or timed out during open; cancelling");
                                self.cancel_opening(opening, Refusal::Shutting).await;
                            }
                            Some(outcome) => {
                                self.finish_opening(opening, outcome, stopping, &mut report).await;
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
                        self.farewell().await;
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
                if self
                    .opening
                    .as_ref()
                    .is_some_and(|op| op.session_number == number)
                {
                    if let Some(opening) = self.opening.take() {
                        tracing::info!("the login session ended during open; cancelling");
                        self.cancel_opening(opening, Refusal::NoSession).await;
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
                if self.opening.is_some() {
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

    /// Starts unlocking: synchronous when already holding `K` (`given_again`),
    /// or spawns a cancellable background task when locked so shutdown, logout,
    /// client timeout, and `gocryptfs` exit are observed immediately.
    fn start_opening(
        &mut self,
        root: RootInHand,
        session: Session,
        answer: oneshot::Sender<Tell>,
        now: BootNs,
        stopping: bool,
        report: &mut impl FnMut(&State),
    ) {
        self.holder.look(now);
        if stopping {
            let _ = answer.send(Tell::Refused(Refusal::Shutting));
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
                    Tell::Done
                }
                Err(refusal) => Tell::Refused(refusal),
            };
            self.tell(now, report);
            let _ = answer.send(said);
            return;
        }
        if self.opening.is_some() {
            let _ = answer.send(Tell::Refused(Refusal::Shutting));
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
        #[cfg(test)]
        let during_open = self.hooks.during_open.clone();

        let task = tokio::spawn(async move {
            open_unlocked(
                root,
                data_dir,
                runtime_dir,
                cancel_rx,
                #[cfg(test)]
                during_open,
            )
            .await
        });

        self.opening = Some(Opening {
            started_at: now,
            session,
            session_number,
            session_watch,
            answer,
            cancel,
            task,
        });
    }

    /// Cancels an in-flight unlock, waits bounded time for clean unmount, and
    /// refuses the caller (never publishing `State::Open`).
    async fn cancel_opening(&mut self, opening: Opening, refusal: Refusal) {
        opening.session_watch.abort();
        opening.cancel.send_replace(true);
        if let Ok(Ok(Ok((_vault, Some(open))))) = timeout(CANCEL_CLEANUP, opening.task).await {
            let _ = open.mounted.unmount().await;
        }
        let _ = opening.answer.send(Tell::Refused(refusal));
    }

    /// Commits a finished unlock task only after re-checking shutdown, caller
    /// presence, login-session standing, and live `gocryptfs` child/mount.
    async fn finish_opening(
        &mut self,
        opening: Opening,
        outcome: Result<Result<(Vault, Option<OpenFolder>), Refusal>, tokio::task::JoinError>,
        stopping: bool,
        report: &mut impl FnMut(&State),
    ) {
        let (vault, mut open_folder) = match outcome {
            Ok(Ok(opened)) => opened,
            Ok(Err(refusal)) => {
                opening.session_watch.abort();
                let _ = opening.answer.send(Tell::Refused(refusal));
                return;
            }
            Err(_) => {
                opening.session_watch.abort();
                let _ = opening.answer.send(Tell::Refused(Refusal::FolderMount));
                return;
            }
        };

        let abort_refusal = if stopping || opening.answer.is_closed() {
            Some(Refusal::Shutting)
        } else if self.system.session_stands(&opening.session).await == Standing::Gone {
            Some(Refusal::NoSession)
        } else if open_folder
            .as_mut()
            .is_some_and(|open| !open.mounted.is_alive())
        {
            Some(Refusal::FolderMount)
        } else {
            None
        };

        if let Some(refusal) = abort_refusal {
            opening.session_watch.abort();
            drop(vault);
            if let Some(open) = open_folder {
                let _ = open.mounted.unmount().await;
            }
            let _ = opening.answer.send(Tell::Refused(refusal));
            return;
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
        let _ = opening.answer.send(Tell::Done);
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
        if self.holder.closed_cleanly() {
            if let Some(vault) = self.holder.vault() {
                if let Err(error) = self.seal_pair_on_stop(vault, &open).await {
                    tracing::warn!(%error, "could not write clean pair stop before unmount");
                }
            }
        } else {
            tracing::warn!("stores did not close cleanly; leaving pair open for unclean recovery");
        }
        let busy = open.mounted.unmount().await?;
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

    async fn seal_pair_on_stop(&self, vault: &Vault, open: &OpenFolder) -> Result<(), String> {
        let real_data = real(&self.place.data_dir).map_err(|e| e.to_string())?;
        let env_dir = Dir::open(&envelope_folder(&real_data)).map_err(|e| e.to_string())?;
        let mut sealed = SealedFiles::new(env_dir);
        let pair_file = FileName::new(PAIR_SEALED).map_err(|e| e.to_string())?;
        let pair_key = vault.pair_key(open.folder_id).map_err(|e| e.to_string())?;
        let marker_dir = Dir::open(&open.mounted.pair_marker_dir()).map_err(|e| e.to_string())?;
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
        durability::flush_ciphertext(
            open.mounted.cipher_dir(),
            Some(open.mounted.cipher_dev_ino()),
            open.mounted.ctl_path(),
            &MountedFolder::pair_marker_rel(),
        )
        .await
        .map_err(|e| e.to_string())?;
        Ok(())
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
    async fn farewell(&mut self) {
        self.keeperd = None;
        let ended = async { while self.lines.join_next().await.is_some() {} };
        let _ = timeout(FAREWELL, ended).await;
    }
}

fn protection_for(data_dir: &Path) -> Result<Protection<Dir, Dir>, VaultError> {
    let folders = Folders {
        envelopes: Dir::open(&envelope_folder(&real(data_dir)?))?,
        latches: Dir::open(&latch_folder(data_dir)?)?,
    };
    Ok(Protection::new(Platform::Linux, folders))
}

/// Cancellable unlock worker: opens the envelope, optionally mounts/pairs/scans
/// the closed folder, and cleans up cleanly on cancellation or child death.
async fn open_unlocked(
    root: RootInHand,
    data_dir: PathBuf,
    runtime_dir: Option<PathBuf>,
    mut cancel: watch::Receiver<bool>,
    #[cfg(test)] during_open: Option<DuringOpenHook>,
) -> Result<(Vault, Option<OpenFolder>), Refusal> {
    if *cancel.borrow() {
        return Err(Refusal::Shutting);
    }
    let opened = protection_for(&data_dir).and_then(|mut it| it.take_over(root));
    let (vault, latch) = opened.map_err(|error| {
        tracing::warn!(%error, "a key was given that opened nothing");
        match error {
            VaultError::KeyRefused => Refusal::KeyRefused,
            _ => Refusal::Envelope,
        }
    })?;
    tracing::info!(?latch, "a person's key opened the envelope");

    #[cfg(test)]
    if let Some(hook) = during_open {
        hook(cancel.clone()).await?;
    }

    if *cancel.borrow() {
        return Err(Refusal::Shutting);
    }
    let folder_cfg = FolderConfig::load(&data_dir).map_err(|error| {
        tracing::warn!(%error, "closed folder configuration could not be read");
        map_folder_error(&error)
    })?;
    let open_folder = match folder_cfg {
        Some(cfg) => Some(
            open_folder_cancellable(&vault, cfg, &data_dir, runtime_dir.as_deref(), &mut cancel)
                .await?,
        ),
        None => None,
    };
    if *cancel.borrow() {
        if let Some(open) = open_folder {
            let _ = open.mounted.unmount().await;
        }
        return Err(Refusal::Shutting);
    }
    Ok((vault, open_folder))
}

/// Opens the closed `gocryptfs` folder, verifies and advances both pair halves
/// (`AD-24`, ¶57–62), flushes the pair marker's ciphertext (`Q-9`), and scans
/// for longname orphans on **every** open (`AD-5`), watching child exit and
/// cancellation throughout.
async fn open_folder_cancellable(
    vault: &Vault,
    cfg: FolderConfig,
    data_dir: &Path,
    runtime_dir: Option<&Path>,
    cancel: &mut watch::Receiver<bool>,
) -> Result<OpenFolder, Refusal> {
    let real_data = real(data_dir).map_err(|_| Refusal::Envelope)?;
    let env_dir = Dir::open(&envelope_folder(&real_data)).map_err(|_| Refusal::Envelope)?;
    let mut sealed = SealedFiles::new(env_dir);
    let pair_file = FileName::new(PAIR_SEALED).map_err(|_| Refusal::PairDamaged)?;
    let pair_sealing = vault
        .sealing_key(Purpose::Pair)
        .map_err(|_| Refusal::PairDamaged)?;
    let found_dir = pair::find_directory(&pair_sealing, &sealed, pair_file);
    let Some(dir_half) = found_dir.half().copied() else {
        let why = found_dir.refusal().unwrap_or(PairRefused::Missing);
        tracing::warn!(%why, "directory pair half could not be opened");
        return Err(map_pair_refusal(why));
    };
    let folder_id = dir_half.folder();
    let password = vault
        .folder_password(folder_id)
        .map_err(|_| Refusal::FolderMount)?;
    let pair_key = vault
        .pair_key(folder_id)
        .map_err(|_| Refusal::PairDamaged)?;

    let runtime_dir = runtime_dir.ok_or(Refusal::FolderMount)?;
    let mut mounted = MountedFolder::mount(cfg, &password, runtime_dir, cancel)
        .await
        .map_err(|error| {
            tracing::warn!(%error, "could not mount closed folder");
            map_folder_error(&error)
        })?;

    if *cancel.borrow() {
        let _ = mounted.unmount().await;
        return Err(Refusal::Shutting);
    }

    let marker_dir = match Dir::open(&mounted.pair_marker_dir()) {
        Ok(dir) => dir,
        Err(error) => {
            tracing::warn!(%error, "could not open pair marker directory inside closed folder");
            let _ = mounted.unmount().await;
            return Err(Refusal::PairDamaged);
        }
    };
    let found_marker = pair_key.find_marker(&marker_dir, PAIR_MARKER);
    let PairStart { clean, steps } = match pair::start(&found_dir, &found_marker) {
        Ok(started) => started,
        Err(refusal) => {
            tracing::warn!(%refusal, "data directory and closed folder pair refused");
            let _ = mounted.unmount().await;
            return Err(map_pair_refusal(refusal));
        }
    };
    let place = PairPlace {
        files: &mut sealed,
        file: pair_file,
        closed: &marker_dir,
        marker: PAIR_MARKER,
    };
    if let Err(error) = pair_key.carry_out(steps, place, None) {
        tracing::warn!(%error, "could not advance pair halves on open");
        let _ = mounted.unmount().await;
        return Err(Refusal::PairDamaged);
    }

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
            let _ = mounted.clean_after_death().await;
            return Err(Refusal::FolderMount);
        }
        _ = cancel.changed(), if !*cancel.borrow() => {
            let _ = mounted.unmount().await;
            return Err(Refusal::Shutting);
        }
    };
    if let Err(error) = flush_res {
        tracing::warn!(%error, "could not flush pair marker ciphertext");
        let _ = mounted.unmount().await;
        return Err(Refusal::FolderMount);
    }

    // Scan the ciphertext tree for longname orphans on EVERY open (not only
    // when `!clean`) so unresolved orphans never vanish across a clean lock
    // and reopen. Watch child exit and cancellation throughout the scan!
    let scan_res = tokio::select! {
        res = durability::scan_orphans_with_ctl(&cipher_dir, cipher_dev_ino, &ctl_path) => res,
        status = mounted.wait_exit() => {
            tracing::error!(?status, "gocryptfs died during longname orphan scan");
            let _ = mounted.clean_after_death().await;
            return Err(Refusal::FolderMount);
        }
        _ = cancel.changed(), if !*cancel.borrow() => {
            let _ = mounted.unmount().await;
            return Err(Refusal::Shutting);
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
        let _ = mounted.unmount().await;
        return Err(Refusal::Shutting);
    }
    if !mounted.is_alive() {
        let _ = mounted.clean_after_death().await;
        return Err(Refusal::FolderMount);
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
                let (answer, said) = oneshot::channel();
                let _ = events
                    .send(Event::Asks {
                        id: tokio::task::id(),
                        ask,
                        answer,
                    })
                    .await;
                said.await.ok()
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
    said.await.ok()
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
