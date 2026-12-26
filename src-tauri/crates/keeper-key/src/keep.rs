//! The holder at work: one task that owns the key and hears everything, and a
//! task for each connection, which sees no more than what is said on it.

use std::collections::HashMap;
use std::future::Future;
use std::io;
use std::path::PathBuf;
use std::time::Duration;

use keeper_paths::protection::{envelope_folder, latch_folder, real};
use keeper_vault::{BootNs, Dir, Folders, Platform, Protection, RootInHand, VaultError};
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::UnixStream;
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::{AbortHandle, Id, JoinSet};
use tokio::time::timeout;

use crate::clock::{Clock, Timer};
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
#[error("the keeper of the key cannot count time: {0}")]
pub struct KeepError(#[from] io::Error);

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
    lines: JoinSet<()>,
    cuts: HashMap<Id, AbortHandle>,
    events: mpsc::Sender<Event>,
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
        report(&self.told);
        loop {
            let now = self.clock.now();
            self.holder.look(now);
            let locked = self.holder.may_wipe();
            if locked.is_some() {
                // The closed folder is closed here, before the key goes (2.2).
                self.holder.wipe();
                self.session = None;
                self.active_session.send_replace(None);
            }
            self.tell(now, &mut report);
            if stopping && !self.holder.holds_key() {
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
                    self.holder.stop(self.clock.now());
                }
                Some(event) = heard.recv() => {
                    if self.hear(event, &mut report) {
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
    fn hear(&mut self, event: Event, report: &mut impl FnMut(&State)) -> bool {
        let now = self.clock.now();
        match event {
            Event::Speaks { id, role, say } => self.speaks(id, role, say, now),
            Event::Asks { id, ask, answer } => {
                if self
                    .keeperd
                    .as_ref()
                    .is_some_and(|keeperd| keeperd.id == id)
                {
                    let said = self.asked(ask, now);
                    // What it changed is told before it is answered.
                    self.tell(now, report);
                    let _ = answer.send(said);
                }
            }
            Event::Opens {
                root,
                session,
                answer,
            } => {
                let said = match self.open(root, session, now) {
                    Ok(()) => Tell::Done,
                    Err(refusal) => Tell::Refused(refusal),
                };
                self.tell(now, report);
                let _ = answer.send(said);
            }
            Event::SessionOver(number) => {
                let bound = self.session.as_ref().is_some_and(|it| it.number == number);
                if bound {
                    tracing::info!("the login session ended");
                    self.holder.lock(Reason::Logout, now);
                }
            }
            Event::Greets { build, understood } => self.greets(build, understood),
            Event::AnotherBuild { finding } => {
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
        // Never admit a replacement keeperd line once logout/cut-off closing
        // or shutting has begun: keep any existing line alive to finish saving
        // and closing, and refuse the newcomer.
        match state {
            State::Closing {
                reason: Reason::Logout | Reason::CutOff,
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
            // It comes with a session, or not at all.
            Ask::Open(_) => return Tell::Refused(Refusal::NotUnderstood),
        }
        Tell::Done
    }

    /// A person's key. Whoever sent it is not believed: it has to open the
    /// envelope that stands on the disk, or be the one that is held.
    fn open(&mut self, root: RootInHand, session: Session, now: BootNs) -> Result<(), Refusal> {
        self.holder.look(now);
        if self.holder.holds_key() {
            // The envelope is not read again: the vault that is held is the one
            // that was opened. So whoever changes a way in or the policy on the
            // disk while there is a key (stories 2.6 and 4.x) has to do it
            // through this holder, or tell it. Else it goes on with the limits
            // and the envelope of before.
            self.holder.given_again(&root, now)?;
        } else {
            let opened = self.protection().and_then(|mut it| it.take_over(root));
            let (vault, latch) = opened.map_err(|error| {
                tracing::warn!(%error, "a key was given that opened nothing");
                match error {
                    VaultError::KeyRefused => Refusal::KeyRefused,
                    _ => Refusal::Envelope,
                }
            })?;
            tracing::info!(?latch, "a person's key opened the envelope");
            // From when it came, not from when the disk was done.
            self.holder.opened(vault, now);
        }
        self.watch(session);
        Ok(())
    }

    fn protection(&self) -> Result<Protection<Dir, Dir>, VaultError> {
        let folders = Folders {
            envelopes: Dir::open(&envelope_folder(&real(&self.place.data_dir)?))?,
            latches: Dir::open(&latch_folder(&self.place.data_dir)?)?,
        };
        Ok(Protection::new(Platform::Linux, folders))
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
            (Role::Handing, Some(Ask::Open(root))) => opens(root, system, events).await,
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
