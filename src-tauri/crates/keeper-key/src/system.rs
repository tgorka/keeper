//! What is asked of the system: which process is a unit's main one, in
//! which login session the person sits, and what would be started as the holder
//! now. systemd and logind answer, over D-Bus.
//!
//! One cached connection per bus is reused across questions (so retries do not
//! spawn extra D-Bus executor threads) and dropped on any failure so a restart
//! of a bus reconnects transparently.

use std::future::{poll_fn, Future};
use std::io;
use std::os::fd::OwnedFd;
use std::os::unix::fs::MetadataExt as _;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

use futures_core::Stream as _;
use nix::sys::socket::{getsockopt, sockopt};
use tokio::io::unix::AsyncFd;
use tokio::net::UnixStream;
use tokio::sync::{Mutex, Notify};
use tokio::task::AbortHandle;
use tokio::time::{sleep, Instant};
use zbus::message::Type as MessageType;
use zbus::zvariant::{OwnedObjectPath, OwnedValue};
use zbus::{Connection, MatchRule, MessageStream};

use crate::watched::watched;

/// The unit whose main process may ask.
pub(crate) const KEEPERD: &str = "keeperd.service";
/// The unit whose main process keeps the key.
pub(crate) const HOLDER: &str = "keeper-key.service";

const SYSTEMD: &str = "org.freedesktop.systemd1";
const SYSTEMD_AT: &str = "/org/freedesktop/systemd1";
const SYSTEMD_MANAGER: &str = "org.freedesktop.systemd1.Manager";
const SERVICE: &str = "org.freedesktop.systemd1.Service";
const LOGIND: &str = "org.freedesktop.login1";
const LOGIND_AT: &str = "/org/freedesktop/login1";
const LOGIND_MANAGER: &str = "org.freedesktop.login1.Manager";

/// The most one question may take.
const ANSWER: Duration = Duration::from_secs(5);
const ASK_AGAIN: Duration = Duration::from_millis(200);

/// How patient the holder is with systemd and logind. A test is less so.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Pace {
    /// How long a unit may take to have a main process, or a bus to come back.
    pub patience: Duration,
    /// How often logind is asked whether the session stands. It tells of a
    /// session that is closing to nobody who does not ask.
    pub look: Duration,
    /// How long logind may be silent, in a restart for example, before the
    /// session counts as gone.
    pub silence: Duration,
    /// How long the holder may take to say hello and what stands: longer than it
    /// takes to find out who asks.
    pub hello: Duration,
}

impl Default for Pace {
    fn default() -> Self {
        Self {
            patience: Duration::from_secs(10),
            look: Duration::from_secs(10),
            silence: Duration::from_secs(60),
            hello: Duration::from_secs(20),
        }
    }
}

/// One reused D-Bus connection, forgotten on failure so bus restarts reconnect.
#[derive(Clone, Default)]
struct Cached(Arc<Mutex<(u64, Option<Connection>)>>);

impl Cached {
    async fn get(
        &self,
        connect: impl Future<Output = zbus::Result<Connection>>,
    ) -> zbus::Result<(u64, Connection)> {
        let mut slot = self.0.lock().await;
        if let Some(conn) = &slot.1 {
            return Ok((slot.0, conn.clone()));
        }
        let conn = in_time(connect).await?;
        slot.0 = slot.0.wrapping_add(1);
        slot.1 = Some(conn.clone());
        Ok((slot.0, conn))
    }

    async fn forget(&self, generation: u64) {
        let mut slot = self.0.lock().await;
        if slot.0 == generation {
            slot.1 = None;
        }
    }

    #[cfg(test)]
    async fn snapshot(&self) -> (u64, Option<String>) {
        let slot = self.0.lock().await;
        let name = slot
            .1
            .as_ref()
            .and_then(|conn| conn.unique_name().map(|name| name.as_str().to_owned()));
        (slot.0, name)
    }
}

/// The two buses. A test names its own.
#[derive(Clone, Default)]
pub(crate) struct System {
    pub user_bus: Option<String>,
    pub system_bus: Option<String>,
    pub pace: Pace,
    user_conn: Cached,
    system_conn: Cached,
}

impl System {
    #[cfg(test)]
    pub(crate) fn on_bus(address: String, pace: Pace) -> Self {
        Self {
            user_bus: Some(address.clone()),
            system_bus: Some(address),
            pace,
            user_conn: Cached::default(),
            system_conn: Cached::default(),
        }
    }

    #[cfg(test)]
    pub(crate) async fn cached_connections(&self) -> [(u64, Option<String>); 2] {
        [
            self.user_conn.snapshot().await,
            self.system_conn.snapshot().await,
        ]
    }

    #[cfg(test)]
    pub(crate) async fn ping_cached(&self) -> [(u64, String); 2] {
        async fn ping(cached: &Cached) -> (u64, String) {
            let (generation, conn) = {
                let slot = cached.0.lock().await;
                (slot.0, slot.1.clone().expect("cached bus connection"))
            };
            let name = conn.unique_name().expect("unique name").as_str().to_owned();
            in_time(conn.call_method(
                Some("org.freedesktop.DBus"),
                "/org/freedesktop/DBus",
                Some("org.freedesktop.DBus.Peer"),
                "Ping",
                &(),
            ))
            .await
            .expect("cached bus connection must complete a D-Bus round trip after flag 0x80");
            (generation, name)
        }
        [ping(&self.user_conn).await, ping(&self.system_conn).await]
    }
}

/// A login session, by logind's name of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Session {
    path: OwnedObjectPath,
}

/// Whether a session still stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Standing {
    There,
    /// Gone, or closing: one program that is left over would keep it in that
    /// state for ever.
    Gone,
    /// logind did not say. It may be restarting.
    Unknown,
}

async fn in_time<T>(
    question: impl std::future::Future<Output = zbus::Result<T>>,
) -> zbus::Result<T> {
    let late = || zbus::Error::InputOutput(std::sync::Arc::new(io::ErrorKind::TimedOut.into()));
    let answer = tokio::time::timeout(ANSWER, question).await;
    answer.map_err(|_| late())?
}

async fn value(
    bus: &Connection,
    service: &str,
    path: &OwnedObjectPath,
    interface: &str,
    name: &str,
) -> zbus::Result<OwnedValue> {
    let reply = bus
        .call_method(
            Some(service),
            path,
            Some("org.freedesktop.DBus.Properties"),
            "Get",
            &(interface, name),
        )
        .await?;
    reply.body().deserialize()
}

async fn property<T: TryFrom<OwnedValue, Error = zbus::zvariant::Error>>(
    bus: &Connection,
    service: &str,
    path: &OwnedObjectPath,
    interface: &str,
    name: &str,
) -> zbus::Result<T> {
    Ok(value(bus, service, path, interface, name)
        .await?
        .try_into()?)
}

/// logind has no such session. Any other error says nothing about it.
fn is_unknown(error: &zbus::Error) -> bool {
    let zbus::Error::MethodError(name, _, _) = error else {
        return false;
    };
    matches!(
        name.as_str(),
        "org.freedesktop.login1.NoSuchSession" | "org.freedesktop.DBus.Error.UnknownObject"
    )
}

/// logind has no user record at all (nobody logged in and not lingering).
fn is_no_user(error: &zbus::Error) -> bool {
    matches!(
        error,
        zbus::Error::MethodError(name, _, _) if name.as_str() == "org.freedesktop.login1.NoSuchUser"
    )
}

impl System {
    async fn connect_user(&self) -> zbus::Result<Connection> {
        match &self.user_bus {
            Some(address) => {
                zbus::connection::Builder::address(address.as_str())?
                    .build()
                    .await
            }
            None => Connection::session().await,
        }
    }

    async fn connect_system(&self) -> zbus::Result<Connection> {
        match &self.system_bus {
            Some(address) => {
                zbus::connection::Builder::address(address.as_str())?
                    .build()
                    .await
            }
            None => Connection::system().await,
        }
    }

    async fn user(&self) -> zbus::Result<(u64, Connection)> {
        self.user_conn.get(self.connect_user()).await
    }

    async fn system(&self) -> zbus::Result<(u64, Connection)> {
        self.system_conn.get(self.connect_system()).await
    }

    async fn unit(bus: &Connection, unit: &str) -> zbus::Result<OwnedObjectPath> {
        let reply = bus
            .call_method(
                Some(SYSTEMD),
                SYSTEMD_AT,
                Some(SYSTEMD_MANAGER),
                "GetUnit",
                &(unit),
            )
            .await?;
        reply.body().deserialize()
    }

    /// The main process of one of the person's units; 0 while it has none.
    async fn main_process(&self, unit: &str) -> zbus::Result<u32> {
        let (generation, bus) = self.user().await?;
        let asked = in_time(async {
            let unit = Self::unit(&bus, unit).await?;
            property(&bus, SYSTEMD, &unit, SERVICE, "MainPID").await
        })
        .await;
        if asked.is_err() {
            self.user_conn.forget(generation).await;
        }
        asked
    }

    /// The process at the other end of `stream`, if it is the main one of
    /// `unit`, by its number and not by its control group: any program of this
    /// user can put itself into that. `None` for every other process.
    ///
    /// While the unit has no main process yet, or the bus is being restarted,
    /// the question is asked again for a while ([`Pace::patience`]).
    pub async fn admit(&self, stream: &UnixStream, unit: &str) -> io::Result<Option<Peer>> {
        let peer = Peer::of(stream)?;
        let until = Instant::now() + self.pace.patience;
        loop {
            match self.main_process(unit).await {
                Ok(main) if main == peer.pid => break,
                Err(_) | Ok(0) if Instant::now() < until => sleep(ASK_AGAIN).await,
                Ok(main) => {
                    tracing::warn!(unit, main, peer = peer.pid, "not the unit's main process");
                    return Ok(None);
                }
                Err(error) => {
                    tracing::warn!(unit, peer = peer.pid, %error, "systemd did not answer");
                    return Ok(None);
                }
            }
        }
        // It was there all the while, so the number asked about was its own.
        Ok(peer.is_there()?.then_some(peer))
    }

    /// What systemd would start as the holder now: the program its unit names
    /// and which file that is. `None` where this process is not the main one of
    /// that unit, for then nobody would start one, or where nobody can tell.
    /// Retries for [`Pace::patience`] if the bus is restarting.
    pub async fn starts_next(&self) -> Option<String> {
        // The program, its arguments, and what became of it the last time.
        type Exec = (String, Vec<String>, bool, u64, u64, u64, u64, u32, i32, i32);
        let until = Instant::now() + self.pace.patience;
        loop {
            let asked = async {
                let (generation, bus) = self.user().await?;
                let answer = in_time(async {
                    let unit = Self::unit(&bus, HOLDER).await?;
                    let main: u32 = property(&bus, SYSTEMD, &unit, SERVICE, "MainPID").await?;
                    if main == 0 {
                        return Ok(Some(None));
                    }
                    if main != std::process::id() {
                        return Ok(None);
                    }
                    let starts: Vec<Exec> =
                        property(&bus, SYSTEMD, &unit, SERVICE, "ExecStart").await?;
                    Ok(Some(starts.into_iter().next().map(|(program, ..)| program)))
                })
                .await;
                if answer.is_err() {
                    self.user_conn.forget(generation).await;
                }
                answer
            };
            match asked.await {
                Ok(Some(Some(program))) => {
                    return Some(match std::fs::metadata(&program) {
                        Ok(file) => format!("{program} ({}:{})", file.dev(), file.ino()),
                        Err(_) => program,
                    });
                }
                Ok(Some(None)) if Instant::now() < until => sleep(ASK_AGAIN).await,
                Ok(_) => return None,
                Err(_) if Instant::now() < until => sleep(ASK_AGAIN).await,
                Err(error) => {
                    tracing::debug!(%error, "systemd did not say what it would start");
                    return None;
                }
            }
        }
    }

    /// [`Self::session`], asked again for a while when logind is silent. `None`
    /// when it did not say or has no user/session.
    pub async fn session_in_time(&self) -> Option<Session> {
        let until = Instant::now() + self.pace.patience;
        loop {
            match self.session().await {
                Ok(session) => return session,
                Err(_) if Instant::now() < until => sleep(ASK_AGAIN).await,
                Err(error) => {
                    tracing::warn!(%error, "logind did not say where the person sits");
                    return None;
                }
            }
        }
    }

    /// The person's session: the graphical one where there is one, as logind
    /// elects it. `None` without a session, or when it is closing.
    async fn session(&self) -> zbus::Result<Option<Session>> {
        let (generation, bus) = self.system().await?;
        let asked = in_time(async {
            let user = rustix::process::geteuid().as_raw();
            let reply = match bus
                .call_method(
                    Some(LOGIND),
                    LOGIND_AT,
                    Some(LOGIND_MANAGER),
                    "GetUser",
                    &(user),
                )
                .await
            {
                Ok(reply) => reply,
                Err(error) if is_no_user(&error) => return Ok(None),
                Err(error) => return Err(error),
            };
            let user: OwnedObjectPath = reply.body().deserialize()?;
            let (id, path): (String, OwnedObjectPath) = property(
                &bus,
                LOGIND,
                &user,
                "org.freedesktop.login1.User",
                "Display",
            )
            .await?;
            if id.is_empty() {
                return Ok(None);
            }
            let session = Session { path };
            let stands = Self::ask_session(&bus, &session).await?;
            Ok((stands == Standing::There).then_some(session))
        })
        .await;
        if asked.is_err() {
            self.system_conn.forget(generation).await;
        }
        asked
    }

    /// Immediate check of whether `session` still stands.
    pub async fn session_stands(&self, session: &Session) -> Standing {
        let Ok((generation, bus)) = self.system().await else {
            return Standing::Unknown;
        };
        match in_time(Self::ask_session(&bus, session)).await {
            Ok(stands) => stands,
            Err(error) => {
                tracing::debug!(%error, "logind did not say how the session stands");
                self.system_conn.forget(generation).await;
                Standing::Unknown
            }
        }
    }

    /// Subscribes to logind signals and drains both streams in a background
    /// task, coalescing wakes into one [`Notify`] so a signal burst can never
    /// fill the broadcast buffer and stall zbus's shared socket reader.
    async fn watch_signals(
        generation: u64,
        bus: &Connection,
        session: &Session,
    ) -> Option<SignalWatch> {
        let props = MatchRule::builder()
            .msg_type(MessageType::Signal)
            .interface("org.freedesktop.DBus.Properties")
            .ok()?
            .member("PropertiesChanged")
            .ok()?
            .path(session.path.as_ref())
            .ok()?
            .build();
        let removed = MatchRule::builder()
            .msg_type(MessageType::Signal)
            .interface(LOGIND_MANAGER)
            .ok()?
            .member("SessionRemoved")
            .ok()?
            .path(LOGIND_AT)
            .ok()?
            .build();
        let mut props = in_time(MessageStream::for_match_rule(props, bus, Some(64)))
            .await
            .ok()?;
        let mut removed = in_time(MessageStream::for_match_rule(removed, bus, Some(64)))
            .await
            .ok()?;
        let wake = Arc::new(Notify::new());
        let broken = Arc::new(AtomicBool::new(false));
        let (wake_task, broken_task) = (wake.clone(), broken.clone());
        let task = tokio::spawn(async move {
            loop {
                let item = tokio::select! {
                    item = next_message(&mut props) => item,
                    item = next_message(&mut removed) => item,
                };
                match item {
                    Some(Ok(_)) => wake_task.notify_one(),
                    None | Some(Err(_)) => {
                        broken_task.store(true, Ordering::Release);
                        wake_task.notify_one();
                        break;
                    }
                }
            }
        });
        Some(SignalWatch {
            generation,
            wake,
            broken,
            task: task.abort_handle(),
        })
    }

    /// Waits until the session is gone or closing, or logind has been silent for
    /// [`Pace::silence`] of waking time. Wakes immediately on logind's own
    /// `PropertiesChanged` / `SessionRemoved` signals, with [`Pace::look`] as
    /// the fallback poll.
    pub async fn session_ends(&self, session: &Session) {
        let mut heard = Instant::now();
        let mut signals: Option<SignalWatch> = None;
        loop {
            let checked = match self.system().await {
                Ok((generation, bus)) => match in_time(Self::ask_session(&bus, session)).await {
                    Ok(stands) => Some((generation, bus, stands)),
                    Err(error) => {
                        tracing::debug!(%error, "logind did not say how the session stands");
                        self.system_conn.forget(generation).await;
                        None
                    }
                },
                Err(error) => {
                    tracing::debug!(%error, "the system bus did not answer");
                    None
                }
            };
            match checked {
                Some((_, _, Standing::Gone)) => return,
                Some((generation, bus, Standing::There)) => {
                    heard = Instant::now();
                    if !signals
                        .as_ref()
                        .is_some_and(|watch| watch.generation == generation)
                    {
                        signals = Self::watch_signals(generation, &bus, session).await;
                        if signals.is_some() {
                            // Re-check once after AddMatch is installed so a
                            // signal emitted before it cannot be missed.
                            continue;
                        }
                    }
                }
                Some((_, _, Standing::Unknown)) | None => {
                    signals = None;
                    if heard.elapsed() >= self.pace.silence {
                        tracing::warn!("logind has been silent for too long");
                        return;
                    }
                }
            }
            match &signals {
                Some(watch) => {
                    if !watch.broken.load(Ordering::Acquire) {
                        tokio::select! {
                            () = sleep(self.pace.look) => {}
                            () = watch.wake.notified() => {}
                        }
                    }
                    if watch.broken.load(Ordering::Acquire) {
                        let generation = watch.generation;
                        signals = None;
                        self.system_conn.forget(generation).await;
                    }
                }
                None => sleep(self.pace.look).await,
            }
        }
    }

    async fn ask_session(bus: &Connection, session: &Session) -> zbus::Result<Standing> {
        let interface = "org.freedesktop.login1.Session";
        let state: zbus::Result<String> =
            property(bus, LOGIND, &session.path, interface, "State").await;
        match state {
            Ok(state) if state == "closing" => Ok(Standing::Gone),
            Ok(_) => Ok(Standing::There),
            Err(error) if is_unknown(&error) => Ok(Standing::Gone),
            Err(error) => Err(error),
        }
    }
}

struct SignalWatch {
    generation: u64,
    wake: Arc<Notify>,
    broken: Arc<AtomicBool>,
    task: AbortHandle,
}

impl Drop for SignalWatch {
    fn drop(&mut self) {
        self.task.abort();
    }
}

async fn next_message(stream: &mut MessageStream) -> Option<zbus::Result<zbus::Message>> {
    poll_fn(|cx| Pin::new(&mut *stream).poll_next(cx)).await
}

/// The process at the other end of a connection, as the kernel noted it when it
/// connected, and held: while this stands and [`Self::is_there`], its number
/// belongs to no other process.
pub(crate) struct Peer {
    pid: u32,
    process: AsyncFd<OwnedFd>,
}

impl Peer {
    fn of(stream: &UnixStream) -> io::Result<Self> {
        let pid = stream
            .peer_cred()?
            .pid()
            .and_then(|pid| u32::try_from(pid).ok());
        let process = getsockopt(stream, sockopt::PeerPidfd)?;
        Ok(Self {
            pid: pid.ok_or(io::ErrorKind::NotFound)?,
            process: watched(process)?,
        })
    }

    fn is_there(&self) -> io::Result<bool> {
        use rustix::event::{poll, PollFd, PollFlags, Timespec};
        let mut asked = [PollFd::new(&self.process, PollFlags::IN)];
        let at_once = Timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        Ok(poll(&mut asked, Some(&at_once))? == 0)
    }

    /// Waits until the process has ended, whoever else holds its connection.
    pub async fn ends(&self) {
        if let Err(error) = self.process.readable().await {
            tracing::warn!(%error, "the key's line cannot watch its peer");
        }
    }
}
