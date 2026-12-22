//! Whose program is at the far end of a connection (CO/AD-2).
//!
//! What listened on T3's port a moment ago says nothing of who takes the
//! next connection: T3 can stop and another user's program take its port
//! between the two. So every connection keeper makes is made here
//! ([`connect`]): after it stands and before a byte is written, the device is
//! asked which user holds the far end of **that** connection — its two
//! addresses and ports, established, and taken by a process. Only the
//! person's own user passes, and [`Checked`] is the one kind of connection
//! the HTTP reads and the socket are given.
//!
//! On Linux `/proc/net/tcp{,6}` lists every socket with its owner. On macOS
//! `lsof` shows a user their own processes and hides the others': there the
//! far end must be **seen** in one of the person's, and what is not seen is
//! refused. Elsewhere nothing is told, and nothing connects.

use std::net::{IpAddr, SocketAddr};
use std::time::Duration;

use keeper_ports::companion::{BoxFuture, CompanionError};
use tokio::net::TcpStream;

use crate::Inner;

/// Who holds the far end of a connection.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum FarEnd {
    /// A process of this user.
    Held(u32),
    /// Nobody seen: not taken from the listener yet, gone, or another user's
    /// where the device hides those.
    Unseen,
}

/// Who owns the TCP sockets of this device. `Err` is a device that did not
/// tell, or told in part.
pub(crate) trait Sockets: Send + Sync {
    /// The owner of every socket listening where a connection to `to` could
    /// land, the wildcard addresses included.
    fn listeners(&self, to: SocketAddr) -> BoxFuture<'_, Result<Vec<u32>, ()>>;
    /// Who holds the far end of the connection from `ours` to `theirs`.
    fn far_end(&self, ours: SocketAddr, theirs: SocketAddr) -> BoxFuture<'_, Result<FarEnd, ()>>;
}

/// This device.
pub(crate) struct System;

impl Sockets for System {
    fn listeners(&self, to: SocketAddr) -> BoxFuture<'_, Result<Vec<u32>, ()>> {
        Box::pin(system::listeners(to))
    }

    fn far_end(&self, ours: SocketAddr, theirs: SocketAddr) -> BoxFuture<'_, Result<FarEnd, ()>> {
        Box::pin(system::far_end(ours, theirs))
    }
}

/// A connection whose far end a process of the person's user holds. Nothing
/// was written to it.
pub(crate) struct Checked(TcpStream);

impl Checked {
    pub fn into_stream(self) -> TcpStream {
        self.0
    }
}

/// How long to wait before the far end is looked for again: a listener takes
/// a connection a moment after it stands.
const LOOK_AGAIN: Duration = Duration::from_millis(2);
const LOOK_AGAIN_MAX: Duration = Duration::from_millis(50);

/// Connect to `to` and check whose program took the connection. The caller
/// bounds it: a program that never takes it is waited for until then.
pub(crate) async fn connect(inner: &Inner, to: SocketAddr) -> Result<Checked, CompanionError> {
    let stream = TcpStream::connect(to).await.map_err(|error| {
        if error.kind() == std::io::ErrorKind::ConnectionRefused {
            CompanionError::NotRunning
        } else {
            CompanionError::Unreachable
        }
    })?;
    let _ = stream.set_nodelay(true);
    let ours = stream
        .local_addr()
        .map_err(|_| CompanionError::Unreachable)?;
    let mut pause = LOOK_AGAIN;
    loop {
        match inner.sockets.far_end(ours, to).await {
            Ok(FarEnd::Held(uid)) if Some(uid) == inner.uid => return Ok(Checked(stream)),
            Ok(FarEnd::Held(_)) | Err(()) => return Err(CompanionError::NotYours),
            Ok(FarEnd::Unseen) => {}
        }
        tokio::select! {
            () = tokio::time::sleep(pause) => {}
            // It was asked nothing: what there is to read is its end.
            _ = stream.readable() => {
                let quiet = matches!(
                    stream.try_read(&mut [0u8; 1]),
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock
                );
                if !quiet {
                    return Err(CompanionError::Unreachable);
                }
            }
        }
        pause = (pause * 2).min(LOOK_AGAIN_MAX);
    }
}

/// Whether a socket listening on `on` can be given a connection to `to`. An
/// IPv6 wildcard takes IPv4 as well unless told not to, and no list says
/// whether it was.
fn takes(on: IpAddr, to: IpAddr) -> bool {
    on == to || (on.is_unspecified() && (on.is_ipv6() || to.is_ipv4()))
}

/// `address` with an IPv4 one written as IPv6 made IPv4.
fn plain(address: SocketAddr) -> SocketAddr {
    SocketAddr::new(address.ip().to_canonical(), address.port())
}

/// One row of a socket table of `/proc/net`.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Row {
    local: SocketAddr,
    remote: SocketAddr,
    state: u8,
    uid: u32,
    /// 0 when no process holds it: a connection waiting to be taken, or one
    /// that is over.
    inode: u64,
}

const ESTABLISHED: u8 = 0x01;
const LISTENING: u8 = 0x0a;

/// An address as `/proc/net/tcp{,6}` writes it: 32-bit words in hexadecimal,
/// each in this machine's byte order, then the port.
fn proc_address(text: &str) -> Option<SocketAddr> {
    let (ip, port) = text.rsplit_once(':')?;
    let port = u16::from_str_radix(port, 16).ok()?;
    let word = |at: usize| {
        let word = ip.get(at * 8..at * 8 + 8)?;
        u32::from_str_radix(word, 16).ok().map(u32::to_ne_bytes)
    };
    let ip = match ip.len() {
        8 => IpAddr::from(word(0)?),
        32 => {
            let mut bytes = [0u8; 16];
            for (at, part) in bytes.as_chunks_mut().0.iter_mut().enumerate() {
                *part = word(at)?;
            }
            IpAddr::from(bytes)
        }
        _ => return None,
    };
    Some(plain(SocketAddr::new(ip, port)))
}

/// Every row of a `/proc/net/tcp` or `/proc/net/tcp6` table; `Err` when one
/// does not read.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) fn proc_rows(table: &str) -> Result<Vec<Row>, ()> {
    table
        .lines()
        .skip(1)
        .map(|line| {
            let fields: Vec<&str> = line.split_whitespace().collect();
            let field = |at: usize| fields.get(at).copied();
            Some(Row {
                local: proc_address(field(1)?)?,
                remote: proc_address(field(2)?)?,
                state: u8::from_str_radix(field(3)?, 16).ok()?,
                uid: field(7)?.parse().ok()?,
                inode: field(9)?.parse().ok()?,
            })
        })
        .collect::<Option<_>>()
        .ok_or(())
}

/// The owners of the sockets of `rows` a connection to `to` could land on.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) fn listening(rows: &[Row], to: SocketAddr) -> Vec<u32> {
    rows.iter()
        .filter(|row| {
            row.state == LISTENING
                && row.local.port() == to.port()
                && takes(row.local.ip(), to.ip())
        })
        .map(|row| row.uid)
        .collect()
}

/// Who holds the far end of the connection from `ours` to `theirs` in
/// `rows`: the row that is that connection seen from the other side,
/// established and taken.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) fn holding(rows: &[Row], ours: SocketAddr, theirs: SocketAddr) -> FarEnd {
    let (ours, theirs) = (plain(ours), plain(theirs));
    rows.iter()
        .find(|row| {
            row.state == ESTABLISHED && row.inode != 0 && row.local == theirs && row.remote == ours
        })
        .map_or(FarEnd::Unseen, |row| FarEnd::Held(row.uid))
}

/// One socket `lsof -F un` lists: its process's user, and its name.
type Listed<'a> = (u32, &'a str);

/// The sockets of `lsof -F un`'s answer: a process's `u<uid>`, then an
/// `n<name>` for each of its files. A name with no user is no answer.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(crate) fn lsof_sockets(text: &str) -> Result<Vec<Listed<'_>>, ()> {
    let mut uid = None;
    let mut sockets = Vec::new();
    for line in text.lines() {
        if line.starts_with('p') {
            uid = None;
        } else if let Some(user) = line.strip_prefix('u') {
            uid = Some(user.trim().parse().map_err(drop)?);
        } else if let Some(name) = line.strip_prefix('n') {
            sockets.push((uid.ok_or(())?, name.trim()));
        }
    }
    Ok(sockets)
}

/// An address as `lsof -nP` writes it: `*` is the wildcard of either family.
fn lsof_address(text: &str) -> Option<SocketAddr> {
    if let Some(port) = text.strip_prefix("*:") {
        return Some((std::net::Ipv6Addr::UNSPECIFIED, port.parse().ok()?).into());
    }
    text.parse().ok().map(plain)
}

/// The owners `lsof` lists where a connection to `to` could land.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(crate) fn lsof_listening(text: &str, to: SocketAddr) -> Result<Vec<u32>, ()> {
    let mut owners = Vec::new();
    for (uid, name) in lsof_sockets(text)? {
        let on = lsof_address(name).ok_or(())?;
        if on.port() == to.port() && takes(on.ip(), to.ip()) {
            owners.push(uid);
        }
    }
    Ok(owners)
}

/// Who `lsof` lists at the far end of the connection from `ours` to
/// `theirs`.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(crate) fn lsof_holding(text: &str, ours: SocketAddr, theirs: SocketAddr) -> Result<FarEnd, ()> {
    let (ours, theirs) = (plain(ours), plain(theirs));
    let held = lsof_sockets(text)?.into_iter().find(|(_, name)| {
        name.split_once("->").is_some_and(|(local, remote)| {
            lsof_address(local) == Some(theirs) && lsof_address(remote) == Some(ours)
        })
    });
    Ok(held.map_or(FarEnd::Unseen, |(uid, _)| FarEnd::Held(uid)))
}

/// How a table of `/proc/net` is read; a test gives its own.
#[cfg(target_os = "linux")]
pub(crate) type ReadTable = fn(&str) -> std::io::Result<String>;

#[cfg(target_os = "linux")]
pub(crate) mod system {
    use std::io::ErrorKind;
    use std::net::SocketAddr;

    use super::{holding, listening, plain, proc_rows, FarEnd, ReadTable, Row};

    fn four(read: ReadTable) -> Result<Vec<Row>, ()> {
        proc_rows(&read("/proc/net/tcp").map_err(drop)?)
    }

    /// The IPv6 table, for a connection to `to`. An IPv4 one can be taken by
    /// an IPv6 socket, so it is asked for both; a kernel without IPv6 has no
    /// such table, and for IPv4 that is a whole answer.
    fn six(read: ReadTable, to: SocketAddr) -> Result<Vec<Row>, ()> {
        match read("/proc/net/tcp6") {
            Ok(text) => proc_rows(&text),
            Err(error) if error.kind() == ErrorKind::NotFound && to.is_ipv4() => Ok(Vec::new()),
            Err(_) => Err(()),
        }
    }

    pub(crate) fn listeners_in(read: ReadTable, to: SocketAddr) -> Result<Vec<u32>, ()> {
        let to = plain(to);
        let mut owners = listening(&six(read, to)?, to);
        if to.is_ipv4() {
            owners.extend(listening(&four(read)?, to));
        }
        Ok(owners)
    }

    pub(crate) fn far_end_in(
        read: ReadTable,
        ours: SocketAddr,
        theirs: SocketAddr,
    ) -> Result<FarEnd, ()> {
        // The connection has one far end: found in one table, it is not in
        // the other.
        if plain(theirs).is_ipv4() {
            let held = holding(&four(read)?, ours, theirs);
            if held != FarEnd::Unseen {
                return Ok(held);
            }
        }
        Ok(holding(&six(read, plain(theirs))?, ours, theirs))
    }

    /// The kernel walks every socket it has to write a table, which takes a
    /// while on a large machine: off the runtime's workers.
    async fn off<T: Send + 'static>(
        work: impl FnOnce() -> Result<T, ()> + Send + 'static,
    ) -> Result<T, ()> {
        tokio::task::spawn_blocking(work).await.map_err(drop)?
    }

    pub(super) async fn listeners(to: SocketAddr) -> Result<Vec<u32>, ()> {
        off(move || listeners_in(|table| std::fs::read_to_string(table), to)).await
    }

    pub(super) async fn far_end(ours: SocketAddr, theirs: SocketAddr) -> Result<FarEnd, ()> {
        off(move || far_end_in(|table| std::fs::read_to_string(table), ours, theirs)).await
    }
}

#[cfg(target_os = "macos")]
mod system {
    use std::net::SocketAddr;
    use std::time::Duration;

    use super::{lsof_holding, lsof_listening, plain, FarEnd};

    /// What `lsof` lists on `port` in `state`: the sockets of the processes
    /// this user may see, their own.
    async fn lsof(port: u16, state: &str) -> Result<String, ()> {
        let mut command = tokio::process::Command::new("/usr/sbin/lsof");
        command.args([
            "-nP",
            &format!("-iTCP:{port}"),
            &format!("-sTCP:{state}"),
            "-Fun",
        ]);
        let ran = crate::cli::output(command, Duration::from_secs(2))
            .await
            .map_err(drop)?;
        // lsof says 1 when it found nothing to list.
        if matches!(ran.status.code(), Some(0 | 1)) {
            String::from_utf8(ran.stdout).map_err(drop)
        } else {
            Err(())
        }
    }

    pub(super) async fn listeners(to: SocketAddr) -> Result<Vec<u32>, ()> {
        let to = plain(to);
        lsof_listening(&lsof(to.port(), "LISTEN").await?, to)
    }

    pub(super) async fn far_end(ours: SocketAddr, theirs: SocketAddr) -> Result<FarEnd, ()> {
        let listed = lsof(theirs.port(), "ESTABLISHED").await?;
        lsof_holding(&listed, ours, theirs)
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
mod system {
    use std::net::SocketAddr;

    use super::FarEnd;

    pub(super) async fn listeners(_to: SocketAddr) -> Result<Vec<u32>, ()> {
        Err(())
    }

    pub(super) async fn far_end(_ours: SocketAddr, _theirs: SocketAddr) -> Result<FarEnd, ()> {
        Err(())
    }
}
