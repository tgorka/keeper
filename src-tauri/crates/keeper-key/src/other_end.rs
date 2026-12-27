//! The other ends of the line: keeperd's, and that of the program that asks a
//! person for the key.

use std::future::Future;
use std::io;
use std::os::unix::net::UnixStream as StdStream;
use std::path::Path;
use std::time::Duration;

use keeper_vault::{KeyName, RootInHand, SingleKey};
use tokio::io::AsyncWriteExt as _;
use tokio::net::unix::{OwnedReadHalf, OwnedWriteHalf};
use tokio::net::UnixStream;
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::AbortHandle;
use tokio::time::timeout;

use crate::holder::{Reason, Refusal, State};
use crate::line::{self, garbled, Answer, Ask, Hello, Role, Told};
use crate::system::{Peer, System, HOLDER};

/// How often to say [`Line::at_work`]: two of the words may get lost in a busy
/// moment before the third is missed.
pub const AT_WORK_EVERY: Duration = Duration::from_secs(20);
/// How long to drain already-buffered frames from the socket after the holder's
/// process exits or the write half breaks, so a final `State::Locked` is not
/// lost to a race with `pidfd` or `EPIPE`.
const DRAIN: Duration = Duration::from_millis(500);

/// Why the line did not do what it was asked.
#[derive(Debug, thiserror::Error)]
pub enum LineError {
    #[error("the keeper of the key cannot be reached: {0}")]
    Io(#[from] io::Error),
    /// Whatever listens there is not the main process of the holder's unit. It
    /// is told nothing, and gets no key.
    #[error("what listens on the key's line is not the keeper of the key")]
    Stranger,
    /// Locked it stays, and the key that the holder may have stays as it is. A
    /// holder that has none is replaced when keeperd says hello; one that has
    /// the key, at the next full lock.
    #[error("the keeper of the key was built from {build} and speaks another line")]
    OtherVersion { build: String },
    #[error(transparent)]
    Refused(#[from] Refusal),
    #[error("the line to the keeper of the key ended")]
    Ended,
}

/// What the holder last said, or that it says nothing any more.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Seen {
    State(State),
    /// The line ended, and this is its last word: whatever works with a key
    /// ends now.
    Ended(Lost),
}

/// Why everything that worked with a key has ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lost {
    /// The holder said that it has no key.
    Locked,
    /// The line ended before that. Whether the holder still has the key is not known, and
    /// makes no difference.
    Line,
}

/// Connects and finds out whether the holder is there. The connection carries
/// this process's name, also when another process speaks on it.
async fn reach(stream: &UnixStream, system: &System) -> Result<Peer, LineError> {
    if stream.peer_cred()?.uid() != rustix::process::geteuid().as_raw() {
        return Err(LineError::Stranger);
    }
    let holder = system.admit(stream, HOLDER).await?;
    holder.ok_or(LineError::Stranger)
}

async fn greet(stream: &mut UnixStream, role: Role, build: &str) -> Result<(), LineError> {
    let ours = Hello::new(role, build);
    stream.write_all(&ours.frame()).await?;
    let theirs = Hello::read(stream).await?;
    if theirs.role != Role::Holder {
        return Err(LineError::Stranger);
    }
    let common = ours.common(&theirs);
    common.map(|_| ()).ok_or(LineError::OtherVersion {
        build: theirs.build,
    })
}

/// Does what a line begins with, while the holder is there and not for ever.
async fn begins<T>(
    holder: &Peer,
    system: &System,
    begin: impl Future<Output = Result<T, LineError>>,
) -> Result<T, LineError> {
    tokio::select! {
        begun = timeout(system.pace.hello, begin) => begun.map_err(io::Error::from)?,
        () = holder.ends() => Err(LineError::Ended),
    }
}

type Question = (Ask, oneshot::Sender<Answer>);

/// keeperd's line to the holder. Everything on it ends when this is dropped.
pub struct Line {
    asks: mpsc::Sender<Question>,
    seen: watch::Receiver<Seen>,
    speaking: AbortHandle,
}

impl Drop for Line {
    fn drop(&mut self) {
        self.speaking.abort();
    }
}

impl Line {
    /// Reaches the holder behind `socket` and hears what stands. `build` is what
    /// this program was built from.
    pub async fn connect(socket: &Path, build: &str) -> Result<Self, LineError> {
        Self::connect_on(System::default(), socket, build).await
    }

    pub(crate) async fn connect_on(
        system: System,
        socket: &Path,
        build: &str,
    ) -> Result<Self, LineError> {
        let mut stream = UnixStream::connect(socket).await?;
        let holder = reach(&stream, &system).await?;
        let begin = async {
            greet(&mut stream, Role::Keeperd, build).await?;
            let (mut read, write) = stream.into_split();
            // It tells what stands first of all, unasked.
            match next(&mut read).await? {
                Some(Told::State(state)) => Ok((read, write, state)),
                _ => Err(LineError::Ended),
            }
        };
        let (read, write, state) = begins(&holder, &system, begin).await?;
        let (say, seen) = watch::channel(Seen::State(state));
        let (asks, asked) = mpsc::channel(1);
        let speaking = tokio::spawn(async move {
            let (answered, mut answers) = mpsc::channel(1);
            let mut waiting: Option<oneshot::Sender<Answer>> = None;
            let hearing = hears(read, &say, answered);
            tokio::pin!(hearing);
            let (ended, drain) = tokio::select! {
                () = holder.ends() => (Ok(()), true),
                ended = &mut hearing => (ended, false),
                ended = speaks(write, asked, &mut answers, &mut waiting) => (ended, true),
            };
            // The holder may have written a final answer and/or `State::Locked`
            // right before exiting: finish reading whatever is already buffered
            // without cancelling `hearing` mid-frame.
            let ended = if drain {
                match timeout(DRAIN, &mut hearing).await {
                    Ok(drained) => ended.and(drained),
                    Err(_) => ended,
                }
            } else {
                ended
            };
            // If `hearing` delivered an answer and immediately hit EOF (or
            // `holder.ends()` fired right after the holder flushed its reply),
            // forward that buffered answer instead of dropping the waiter with
            // `LineError::Ended`.
            if ended.is_ok() {
                if let (Some(answer), Ok(said)) = (waiting.take(), answers.try_recv()) {
                    let _ = answer.send(said);
                }
            }
            if let Err(error) = ended {
                tracing::warn!(%error, "the line to the keeper of the key broke");
            }
            say.send_modify(|seen| {
                *seen = Seen::Ended(match seen {
                    Seen::State(State::Locked) => Lost::Locked,
                    _ => Lost::Line,
                });
            });
        });
        Ok(Self {
            asks,
            seen,
            speaking: speaking.abort_handle(),
        })
    }

    /// What the holder says, from now on. When the sender is gone the line is.
    pub fn seen(&self) -> watch::Receiver<Seen> {
        self.seen.clone()
    }

    /// Waits until the holder has the key.
    pub async fn opens(&self) -> Result<(), Lost> {
        let mut seen = self.seen();
        let open = |seen: &Seen| match seen {
            Seen::State(state) => matches!(state, State::Open { .. } | State::Closing { .. }),
            Seen::Ended(_) => true,
        };
        let reached = seen.wait_for(open).await.map(|seen| *seen);
        match reached {
            Ok(Seen::State(_)) => Ok(()),
            Ok(Seen::Ended(lost)) => Err(lost),
            Err(_) => Err(Lost::Line),
        }
    }

    /// Does `work`, which has a key, for as long as the holder has it too, and
    /// drops it in the middle when that is over: when the line ends, whatever
    /// the reason, or when everything is locked.
    ///
    /// [`State::Closing`] and [`State::Shutting`] do not end it. It hears them in
    /// [`Self::seen`], saves and closes, and says so. What it started elsewhere,
    /// in a task or a thread of its own, it has to end itself.
    pub async fn while_open<T>(&self, work: impl Future<Output = T>) -> Result<T, Lost> {
        let mut seen = self.seen();
        let over = |seen: &Seen| matches!(seen, Seen::State(State::Locked) | Seen::Ended(_));
        tokio::select! {
            biased;
            seen = seen.wait_for(over) => match seen.map(|seen| *seen) {
                Ok(Seen::State(_)) => Err(Lost::Locked),
                Ok(Seen::Ended(lost)) => Err(lost),
                Err(_) => Err(Lost::Line),
            },
            done = work => Ok(done),
        }
    }

    async fn ask(&self, ask: Ask) -> Result<Answer, LineError> {
        let (answer, answered) = oneshot::channel();
        let sent = self.asks.send((ask, answer)).await;
        sent.map_err(|_| LineError::Ended)?;
        match answered.await {
            Ok(Answer::Refused(refusal)) => Err(refusal.into()),
            Ok(answer) => Ok(answer),
            Err(_) => Err(LineError::Ended),
        }
    }

    async fn say(&self, ask: Ask) -> Result<(), LineError> {
        match self.ask(ask).await? {
            Answer::Done => Ok(()),
            _ => Err(garbled().into()),
        }
    }

    /// One key below the root. Use it inside [`Self::while_open`].
    pub async fn key(&self, name: KeyName) -> Result<SingleKey, LineError> {
        let answer = self.ask(Ask::Key(name.clone())).await?;
        Ok(answer.key(name)?)
    }

    /// A person answered the system's question for the window (AD-8).
    pub async fn person_answered(&self) -> Result<(), LineError> {
        self.say(Ask::Answered).await
    }

    pub async fn lock_by_hand(&self) -> Result<(), LineError> {
        self.say(Ask::Lock(Reason::ByHand)).await
    }

    /// This device was cut off.
    pub async fn lock_cut_off(&self) -> Result<(), LineError> {
        self.say(Ask::Lock(Reason::CutOff)).await
    }

    /// While closing: something is still being saved or ended. Say it every
    /// [`AT_WORK_EVERY`]: a minute of silence ends the closing, except ahead of
    /// the long limit.
    pub async fn at_work(&self) -> Result<(), LineError> {
        self.say(Ask::AtWork).await
    }

    /// While closing: what was typed is saved, and nothing is under way.
    pub async fn settled(&self) -> Result<(), LineError> {
        self.say(Ask::Settled).await
    }

    /// While shutting: every store is closed. The holder ends after it, and the
    /// line with it: that is an answer too.
    pub async fn closed(&self) -> Result<(), LineError> {
        match self.say(Ask::Closed).await {
            Err(LineError::Ended) => Ok(()),
            said => said,
        }
    }

    /// Flushes ciphertext metadata (`gocryptfs.diriv`, `*.name`, directory and
    /// parents) for a relative path inside the closed folder (`Q-9`).
    pub async fn flush_ciphertext(&self, rel_path: &str) -> Result<(), LineError> {
        self.say(Ask::FlushCiphertext(rel_path.to_owned())).await
    }

    /// Returns drive prefixes whose deletions must be held because an unclean
    /// stop left orphaned `gocryptfs.longname.*` entries (`AD-5`), or `["*"]`
    /// when all drives must be held.
    pub async fn unclean_orphans(&self) -> Result<Vec<String>, LineError> {
        match self.ask(Ask::UncleanOrphans).await? {
            Answer::Orphans(drives) => Ok(drives),
            _ => Err(garbled().into()),
        }
    }
}

async fn next(from: &mut OwnedReadHalf) -> io::Result<Option<Told>> {
    match line::read(from).await? {
        Some((kind, body)) => Told::read(kind, body).map(Some),
        None => Ok(None),
    }
}

async fn hears(
    mut from: OwnedReadHalf,
    say: &watch::Sender<Seen>,
    answered: mpsc::Sender<Answer>,
) -> io::Result<()> {
    while let Some(told) = next(&mut from).await? {
        match told {
            Told::State(state) => {
                say.send_replace(Seen::State(state));
            }
            // An answer that nobody asked for (`Full`). While draining after
            // `speaks` ended (`Closed`), skip answers so a trailing State is
            // still read.
            Told::Answer(answer) => match answered.try_send(answer) {
                Ok(()) | Err(mpsc::error::TrySendError::Closed(_)) => {}
                Err(mpsc::error::TrySendError::Full(_)) => return Err(garbled()),
            },
        }
    }
    Ok(())
}

/// One question at a time. Who asked may have gone meanwhile: the answer is
/// still waited for, so that the next one gets its own.
async fn speaks(
    mut to: OwnedWriteHalf,
    mut asked: mpsc::Receiver<Question>,
    answers: &mut mpsc::Receiver<Answer>,
    waiting: &mut Option<oneshot::Sender<Answer>>,
) -> io::Result<()> {
    while let Some((ask, answer)) = asked.recv().await {
        to.write_all(&ask.frame()).await?;
        *waiting = Some(answer);
        let Some(said) = answers.recv().await else {
            break;
        };
        if let Some(answer) = waiting.take() {
            let _ = answer.send(said);
        }
    }
    Ok(())
}

/// A connection for the program that asks a person for the key, made by
/// keeperd's main process: it bears that process's name, ends with it, and is
/// given to the other program as an open file. Not blocking.
pub fn lend(socket: &Path) -> io::Result<StdStream> {
    let stream = StdStream::connect(socket)?;
    stream.set_nonblocking(true)?;
    Ok(stream)
}

/// The end of the program that asks a person for the key. The root goes from
/// here to the holder, and keeperd, which lent the connection, never has it.
pub struct Handing {
    stream: Option<UnixStream>,
    holder: Peer,
    wait: Duration,
}

impl Handing {
    /// Speaks to the holder over a connection that keeperd lent. It comes before
    /// the person is asked, so that they do not type a key for nothing.
    pub async fn over(lent: StdStream, build: &str) -> Result<Self, LineError> {
        Self::over_on(System::default(), lent, build).await
    }

    pub(crate) async fn over_on(
        system: System,
        lent: StdStream,
        build: &str,
    ) -> Result<Self, LineError> {
        lent.set_nonblocking(true)?;
        let mut stream = UnixStream::from_std(lent)?;
        let holder = reach(&stream, &system).await?;
        begins(&holder, &system, greet(&mut stream, Role::Handing, build)).await?;
        let wait = system.pace.hello.saturating_add(system.pace.patience);
        Ok(Self {
            stream: Some(stream),
            holder,
            wait,
        })
    }

    /// Gives the root of the vault that the person opened
    /// ([`keeper_vault::Vault::hand_over`]). Everything is open when it is `Ok`.
    ///
    /// On timeout, cancellation, or framing error the connection is closed at
    /// once so a later call can never read a late reply meant for the first.
    pub async fn give(&mut self, root: RootInHand) -> Result<(), LineError> {
        let mut stream = self.stream.take().ok_or(LineError::Ended)?;
        let give = async {
            stream.write_all(&Ask::Open(root).frame()).await?;
            let told = line::read(&mut stream).await?;
            let (kind, body) = told.ok_or(LineError::Ended)?;
            match Told::read(kind, body)? {
                Told::Answer(Answer::Done) => Ok((stream, Ok(()))),
                Told::Answer(Answer::Refused(refusal)) => Ok((stream, Err(refusal.into()))),
                _ => Err(garbled().into()),
            }
        };
        let outcome = tokio::select! {
            answered = timeout(self.wait, give) => answered.map_err(io::Error::from)?,
            () = self.holder.ends() => Err(LineError::Ended),
        };
        match outcome {
            Ok((stream, result)) => {
                self.stream = Some(stream);
                result
            }
            Err(error) => Err(error),
        }
    }
}
