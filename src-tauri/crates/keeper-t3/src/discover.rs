//! Finding the person's own server (CO/AD-2, E01-REQ-04).
//!
//! A server is accepted only when all of these hold, checked in this order on
//! every call:
//!
//! 1. `<home>/userdata/server-runtime.json` is a regular file of the
//!    person's, in folders that from `/` down are the person's or root's, all
//!    writable by nobody else ([`crate::trust`]);
//! 2. the pid it names lives;
//! 3. its host and origin are loopback (`127.0.0.1`, `::1`, `localhost`)
//!    over `http`; `localhost` is `127.0.0.1`, or `::1` when the person's
//!    server listens there alone;
//! 4. every socket listening where a connection to it could land is the
//!    person's;
//! 5. `GET /.well-known/t3/environment` (no credential) answers on a
//!    connection the person's own program took ([`crate::peer`]), with no
//!    redirect followed and no proxy used.
//!
//! Stale or missing is [`CompanionError::NotRunning`]; another owner, an
//! owner that cannot be told, a non-loopback place or a redirect is
//! [`CompanionError::NotYours`]. Nothing is sent before step 5, and no
//! credential at all. Finding it vouches for no later connection: each one is
//! checked for itself.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::path::PathBuf;

use keeper_ports::companion::{CompanionError, ServerFacts, THREAD_ID_MAX};
use serde::Deserialize;
use serde_json::Value;
use url::{Host, Url};

use crate::http::{self, Answer};
use crate::{limits, Inner};

/// Where T3 says it runs, below its home.
pub(crate) const RUNTIME_FILE: &str = "userdata/server-runtime.json";

/// A server that passed every check, now.
#[derive(Clone, Debug)]
pub(crate) struct Found {
    pub facts: ServerFacts,
    /// The address keeper connects to.
    pub base: Base,
    /// T3's home, resolved: where the command line runs, and what it is told.
    pub home: PathBuf,
}

/// A loopback address and port.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Base {
    pub ip: IpAddr,
    pub port: u16,
}

impl Base {
    pub fn address(&self) -> SocketAddr {
        SocketAddr::new(self.ip, self.port)
    }

    /// `http://127.0.0.1:<port>` or `http://[::1]:<port>`.
    pub fn origin(&self) -> String {
        match self.ip {
            IpAddr::V4(ip) => format!("http://{ip}:{}", self.port),
            IpAddr::V6(ip) => format!("http://[{ip}]:{}", self.port),
        }
    }

    /// The URL of `segments` (each escaped) and `query` on this server.
    pub fn url(&self, segments: &[&str], query: Option<&str>) -> Url {
        // The origin is made here of an address and a port: it parses.
        let mut url = Url::parse(&self.origin()).unwrap_or_else(|_| {
            Url::parse("http://127.0.0.1/").unwrap_or_else(|_| unreachable!("a literal URL"))
        });
        if let Ok(mut path) = url.path_segments_mut() {
            path.clear().extend(segments);
        }
        url.set_query(query);
        url
    }
}

/// What keeper reads of the runtime file (protocol note §1). Other fields
/// are ignored, missing and null alike.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub(crate) struct Runtime {
    pid: Option<i64>,
    host: Option<String>,
    port: Option<u64>,
    origin: Option<String>,
}

/// `home` resolved, and the runtime file under it, when both are the
/// person's.
#[cfg(unix)]
pub(crate) fn read_runtime(
    home: &std::path::Path,
    uid: Option<u32>,
) -> Result<(PathBuf, Runtime), CompanionError> {
    use std::io::Read;

    use crate::trust::{folder, open_in_home, Untrusted};

    let home = folder(home, uid);
    let opened = home.and_then(|home| Ok((open_in_home(&home, RUNTIME_FILE, uid)?, home)));
    let (file, home) = opened.map_err(|why| match why {
        Untrusted::Missing => CompanionError::NotRunning,
        Untrusted::Others => CompanionError::NotYours,
    })?;
    let mut text = Vec::new();
    file.take(limits::RUNTIME_FILE as u64 + 1)
        .read_to_end(&mut text)
        .map_err(|_| CompanionError::NotRunning)?;
    if text.len() > limits::RUNTIME_FILE {
        return Err(CompanionError::Protocol);
    }
    // A file half written by a server that starts is as good as none.
    let runtime = serde_json::from_slice(&text).map_err(|_| CompanionError::NotRunning)?;
    Ok((home, runtime))
}

/// Where the person's ownership cannot be told, nothing is accepted.
#[cfg(not(unix))]
pub(crate) fn read_runtime(
    _home: &std::path::Path,
    _uid: Option<u32>,
) -> Result<(PathBuf, Runtime), CompanionError> {
    Err(CompanionError::NotYours)
}

/// Whether a runtime file's `pid` lives and whether this user may signal it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PidState {
    /// No such live process (or invalid / non-positive pid).
    Dead,
    /// Live process that this user can signal (`kill(pid, 0) == 0`).
    Owned,
    /// Live process that refused `kill(pid, 0)` with `EPERM`, proving another
    /// user owns it (CO/AD-2): never memoized so socket/peer ownership checks
    /// fail closed with `NotYours`.
    Foreign,
}

/// Whether `pid` names a process that lives, and whether this user owns it.
fn pid_state(pid: Option<i64>) -> PidState {
    let Some(pid) = pid.and_then(|pid| i32::try_from(pid).ok()) else {
        return PidState::Dead;
    };
    #[cfg(unix)]
    {
        // 0 and below name process groups, not a process.
        let Some(pid) = rustix::process::Pid::from_raw(pid).filter(|_| pid > 0) else {
            return PidState::Dead;
        };
        match rustix::process::test_kill_process(pid) {
            Ok(()) => PidState::Owned,
            Err(rustix::io::Errno::PERM) => PidState::Foreign,
            Err(_) => PidState::Dead,
        }
    }
    #[cfg(not(unix))]
    {
        if pid > 0 {
            PidState::Owned
        } else {
            PidState::Dead
        }
    }
}

/// Whether `name` is one of the loopback names keeper accepts.
fn loopback_name(name: &str) -> bool {
    let name = name.trim_start_matches('[').trim_end_matches(']');
    name.eq_ignore_ascii_case("localhost") || name == "127.0.0.1" || name == "::1"
}

/// The loopback addresses the runtime file names, or why not: one, and both
/// for `localhost`, which does not say on which its server listens.
pub(crate) fn places(runtime: &Runtime) -> Result<Vec<Base>, CompanionError> {
    let origin = runtime
        .origin
        .as_deref()
        .ok_or(CompanionError::NotRunning)?;
    let url = Url::parse(origin).map_err(|_| CompanionError::NotYours)?;
    if url.scheme() != "http" || !url.username().is_empty() || url.password().is_some() {
        return Err(CompanionError::NotYours);
    }
    let ips: Vec<IpAddr> = match url.host() {
        Some(Host::Domain(name)) if name.eq_ignore_ascii_case("localhost") => {
            vec![Ipv4Addr::LOCALHOST.into(), Ipv6Addr::LOCALHOST.into()]
        }
        Some(Host::Ipv4(ip)) if ip == Ipv4Addr::LOCALHOST => vec![ip.into()],
        Some(Host::Ipv6(ip)) if ip == Ipv6Addr::LOCALHOST => vec![ip.into()],
        _ => return Err(CompanionError::NotYours),
    };
    if runtime
        .host
        .as_deref()
        .is_some_and(|host| !loopback_name(host))
    {
        return Err(CompanionError::NotYours);
    }
    let port = url
        .port_or_known_default()
        .ok_or(CompanionError::NotYours)?;
    if runtime.port.is_some_and(|named| named != u64::from(port)) {
        return Err(CompanionError::NotYours);
    }
    Ok(ips.into_iter().map(|ip| Base { ip, port }).collect())
}

/// The first of `places` where only the person's sockets listen. None of
/// them, and somebody else's or one that is not told: not the person's.
async fn listening(inner: &Inner, places: Vec<Base>) -> Result<Base, CompanionError> {
    let mut why = CompanionError::NotRunning;
    for base in places {
        match inner.sockets.listeners(base.address()).await {
            Ok(owners) if owners.is_empty() => {}
            Ok(owners) if owners.iter().all(|owner| Some(*owner) == inner.uid) => return Ok(base),
            Ok(_) | Err(()) => why = CompanionError::NotYours,
        }
    }
    Err(why)
}

/// Whether an address can hold `id` as a segment of its own: `.` and `..` no
/// URL holds, whatever they are escaped to.
fn segment(id: &str) -> bool {
    !matches!(id, "" | "." | "..")
}

/// Whether `id` may name a secret, and the first segment of a conversation's
/// address: T3's environment ids are UUIDs.
pub(crate) fn plain_id(id: &str) -> bool {
    segment(id)
        && id.len() <= 128
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
}

/// Whether `id` may name a conversation. T3's rule for one is any trimmed text
/// (`makeEntityId`): what an agent began is `mcp:launch:<hash>`, and what it
/// delegated holds a `%`. [`Base::url`] makes one segment of it, escaped once,
/// and T3's client and its server each unescape a segment once.
pub(crate) fn thread_id(id: &str) -> bool {
    segment(id) && id.chars().count() <= THREAD_ID_MAX && !id.chars().any(char::is_control)
}

/// The server's facts from its environment document (protocol note §1):
/// protocol absent is 1; the capabilities are the flags that are `true`.
pub(crate) fn facts(body: &[u8], base: &Base) -> Result<ServerFacts, CompanionError> {
    let body: Value = serde_json::from_slice(body).map_err(|_| CompanionError::Protocol)?;
    let environment_id = body
        .get("environmentId")
        .and_then(Value::as_str)
        .filter(|id| plain_id(id))
        .ok_or(CompanionError::Protocol)?
        .to_owned();
    let version = body
        .get("serverVersion")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .chars()
        .take(64)
        .collect();
    let protocol = body
        .get("orchestrationProtocolVersion")
        .and_then(Value::as_u64)
        .map_or(1, |version| u32::try_from(version).unwrap_or(u32::MAX));
    let mut capabilities: Vec<String> = body
        .get("capabilities")
        .and_then(Value::as_object)
        .map(|flags| {
            flags
                .iter()
                .filter(|(_, on)| **on == Value::Bool(true))
                .map(|(name, _)| name.clone())
                .collect()
        })
        .unwrap_or_default();
    capabilities.sort();
    Ok(ServerFacts {
        environment_id,
        version,
        protocol,
        origin: base.origin(),
        capabilities,
    })
}

/// Local checks on `userdata/server-runtime.json` (ownership, regular file,
/// live process, loopback origin/host/port) before any socket walk or HTTP.
#[derive(Clone, Debug)]
pub(crate) struct RuntimeCheck {
    pub home: PathBuf,
    pub pid: i64,
    /// `true` only when `kill(pid, 0)` succeeded (`Ok(())` on Unix), never when
    /// it returned `EPERM` (which proves another user owns the PID, CO/AD-2).
    pub pid_owned: bool,
    pub origin: String,
    pub places: Vec<Base>,
}

/// Run steps 1–3 of discovery locally (no socket-table walk, no HTTP).
pub(crate) fn check_runtime(inner: &Inner) -> Result<RuntimeCheck, CompanionError> {
    let home = inner
        .config
        .environment
        .t3()
        .ok_or(CompanionError::NotRunning)?;
    let (home, runtime) = read_runtime(&home, inner.uid)?;
    let (pid, pid_owned) = match (runtime.pid, pid_state(runtime.pid)) {
        (Some(pid), PidState::Owned) => (pid, true),
        (Some(pid), PidState::Foreign) => (pid, false),
        (_, PidState::Dead) | (None, _) => return Err(CompanionError::NotRunning),
    };
    let places = places(&runtime)?;
    let origin = runtime.origin.ok_or(CompanionError::NotRunning)?;
    Ok(RuntimeCheck {
        home,
        pid,
        pid_owned,
        origin,
        places,
    })
}

/// Complete steps 4–5 of discovery (listener-owner check and loopback HTTP
/// `/.well-known/t3/environment` over an owner-checked connection) from a
/// verified [`RuntimeCheck`].
pub(crate) async fn discover_checked(
    inner: &Inner,
    checked: RuntimeCheck,
) -> Result<Found, CompanionError> {
    let base = listening(inner, checked.places).await?;
    let url = base.url(&[".well-known", "t3", "environment"], None);
    let answer = http::get(inner, &url, None, inner.timing.probe, limits::SMALL_BODY).await?;
    let facts = facts(&Answer::ok(answer)?, &base)?;
    Ok(Found {
        facts,
        base,
        home: checked.home,
    })
}

/// The person's own server, found and checked now.
pub(crate) async fn discover(inner: &Inner) -> Result<Found, CompanionError> {
    let checked = check_runtime(inner)?;
    discover_checked(inner, checked).await
}
