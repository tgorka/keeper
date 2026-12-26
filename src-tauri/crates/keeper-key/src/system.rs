//! What is asked of the system: which process is a unit's main one, in
//! which login session the person sits, and whether this program is still the
//! one that is installed. systemd and logind answer, over D-Bus.
//!
//! A question makes its own connection, and the one that is asked for days makes
//! a new one after every silence: a restart of a bus is only an answer that
//! comes late.

use std::io;
use std::os::fd::OwnedFd;
use std::os::unix::fs::MetadataExt as _;
use std::path::Path;
use std::time::Duration;

use nix::sys::socket::{getsockopt, sockopt};
use tokio::io::unix::AsyncFd;
use tokio::net::UnixStream;
use tokio::time::{sleep, Instant};
use zbus::zvariant::{OwnedObjectPath, OwnedValue};
use zbus::Connection;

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
}

impl Default for Pace {
    fn default() -> Self {
        Self {
            patience: Duration::from_secs(10),
            look: Duration::from_secs(10),
            silence: Duration::from_secs(60),
        }
    }
}

/// The two buses. A test names its own.
#[derive(Clone, Default)]
pub(crate) struct System {
    pub user_bus: Option<String>,
    pub system_bus: Option<String>,
    pub pace: Pace,
}

/// A login session, by logind's name of it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Session {
    path: OwnedObjectPath,
}

/// Whether a session still stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Standing {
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

/// logind has no such session or user. Any other error says nothing about it.
fn is_unknown(error: &zbus::Error) -> bool {
    let zbus::Error::MethodError(name, _, _) = error else {
        return false;
    };
    matches!(
        name.as_str(),
        "org.freedesktop.login1.NoSuchSession" | "org.freedesktop.DBus.Error.UnknownObject"
    )
}

impl System {
    async fn user(&self) -> zbus::Result<Connection> {
        match &self.user_bus {
            Some(address) => {
                zbus::connection::Builder::address(address.as_str())?
                    .build()
                    .await
            }
            None => Connection::session().await,
        }
    }

    async fn system(&self) -> zbus::Result<Connection> {
        match &self.system_bus {
            Some(address) => {
                zbus::connection::Builder::address(address.as_str())?
                    .build()
                    .await
            }
            None => Connection::system().await,
        }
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
        in_time(async {
            let bus = self.user().await?;
            let unit = Self::unit(&bus, unit).await?;
            property(&bus, SYSTEMD, &unit, SERVICE, "MainPID").await
        })
        .await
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

    /// Whether systemd would start another program than this one now, because a
    /// newer keeper was installed. When nobody can tell, it would not.
    pub async fn another_is_installed(&self) -> bool {
        match in_time(self.starts_next()).await {
            Ok(Some(next)) => match (which(&next), which("/proc/self/exe".as_ref())) {
                (Ok(next), Ok(own)) => next != own,
                _ => false,
            },
            Ok(None) => false,
            Err(error) => {
                tracing::debug!(%error, "systemd did not say what it would start");
                false
            }
        }
    }

    /// The program of the holder's own unit, as systemd knows it now.
    async fn starts_next(&self) -> zbus::Result<Option<std::path::PathBuf>> {
        // The program, its arguments, and what became of it the last time.
        type Exec = (String, Vec<String>, bool, u64, u64, u64, u64, u32, i32, i32);
        let bus = self.user().await?;
        let unit = Self::unit(&bus, HOLDER).await?;
        let main: u32 = property(&bus, SYSTEMD, &unit, SERVICE, "MainPID").await?;
        if main != std::process::id() {
            // Started by hand, or by another unit: this one is not ours.
            return Ok(None);
        }
        let starts: Vec<Exec> = property(&bus, SYSTEMD, &unit, SERVICE, "ExecStart").await?;
        Ok(starts
            .into_iter()
            .next()
            .map(|(program, ..)| program.into()))
    }

    /// [`Self::session`], asked again for a while when logind is silent. `None`
    /// when it did not say.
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
        in_time(async {
            let bus = self.system().await?;
            let user = rustix::process::geteuid().as_raw();
            let reply = bus
                .call_method(
                    Some(LOGIND),
                    LOGIND_AT,
                    Some(LOGIND_MANAGER),
                    "GetUser",
                    &(user),
                )
                .await?;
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
        .await
    }

    /// Asks over `bus`, and lets go of it when nobody answered.
    async fn stands(&self, bus: &mut Option<Connection>, session: &Session) -> Standing {
        let known = bus.take();
        let asked = async {
            let bus = match known {
                Some(bus) => bus,
                None => self.system().await?,
            };
            let stands = Self::ask_session(&bus, session).await?;
            Ok((bus, stands))
        };
        match in_time(asked).await {
            Ok((answered, stands)) => {
                *bus = Some(answered);
                stands
            }
            Err(error) => {
                tracing::debug!(%error, "logind did not say how the session stands");
                Standing::Unknown
            }
        }
    }

    /// Waits until the session is gone or closing, or logind has been silent for
    /// [`Pace::silence`] of waking time.
    pub async fn session_ends(&self, session: &Session) {
        let mut heard = Instant::now();
        let mut bus = None;
        loop {
            match self.stands(&mut bus, session).await {
                Standing::There => heard = Instant::now(),
                Standing::Gone => return,
                Standing::Unknown if heard.elapsed() >= self.pace.silence => {
                    tracing::warn!("logind has been silent for too long");
                    return;
                }
                Standing::Unknown => {}
            }
            sleep(self.pace.look).await;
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

/// Which file a path leads to now.
fn which(path: &Path) -> io::Result<(u64, u64)> {
    let found = std::fs::metadata(path)?;
    Ok((found.dev(), found.ino()))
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
