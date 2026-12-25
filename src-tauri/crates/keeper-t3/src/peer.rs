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

fn proc_row(line: &str) -> Option<Row> {
    let mut fields = line.split_whitespace();
    fields.next()?;
    let local = proc_address(fields.next()?)?;
    let remote = proc_address(fields.next()?)?;
    let state = u8::from_str_radix(fields.next()?, 16).ok()?;
    let uid = fields.nth(3)?.parse().ok()?;
    let inode = fields.nth(1)?.parse().ok()?;
    Some(Row {
        local,
        remote,
        state,
        uid,
        inode,
    })
}

/// Every row of a `/proc/net/tcp` or `/proc/net/tcp6` table; `Err` when one
/// does not read.
#[cfg(test)]
pub(crate) fn proc_rows(table: &str) -> Result<Vec<Row>, ()> {
    table
        .lines()
        .skip(1)
        .map(proc_row)
        .collect::<Option<_>>()
        .ok_or(())
}

/// Stream a `/proc/net/tcp{,6}` table line by line without per-row heap
/// allocations, collecting the owners of sockets a connection to `to` could
/// land on.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) fn scan_listening(
    mut reader: impl std::io::BufRead,
    to: SocketAddr,
    owners: &mut Vec<u32>,
) -> Result<(), ()> {
    let mut line = String::new();
    if reader.read_line(&mut line).map_err(drop)? == 0 {
        return Ok(());
    }
    loop {
        line.clear();
        if reader.read_line(&mut line).map_err(drop)? == 0 {
            return Ok(());
        }
        let row = proc_row(line.trim_end_matches(['\r', '\n'])).ok_or(())?;
        if row.state == LISTENING && row.local.port() == to.port() && takes(row.local.ip(), to.ip())
        {
            owners.push(row.uid);
        }
    }
}

/// Stream a `/proc/net/tcp{,6}` table line by line without per-row heap
/// allocations, short-circuiting as soon as the unique established 4-tuple
/// from `ours` to `theirs` is found.
#[cfg_attr(not(target_os = "linux"), allow(dead_code))]
pub(crate) fn scan_holding(
    mut reader: impl std::io::BufRead,
    ours: SocketAddr,
    theirs: SocketAddr,
) -> Result<FarEnd, ()> {
    let (ours, theirs) = (plain(ours), plain(theirs));
    let mut line = String::new();
    if reader.read_line(&mut line).map_err(drop)? == 0 {
        return Ok(FarEnd::Unseen);
    }
    loop {
        line.clear();
        if reader.read_line(&mut line).map_err(drop)? == 0 {
            return Ok(FarEnd::Unseen);
        }
        let row = proc_row(line.trim_end_matches(['\r', '\n'])).ok_or(())?;
        if row.state == ESTABLISHED && row.inode != 0 && row.local == theirs && row.remote == ours {
            return Ok(FarEnd::Held(row.uid));
        }
    }
}

/// The owners of the sockets of `rows` a connection to `to` could land on.
#[cfg(test)]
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
#[cfg(test)]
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

/// Arguments for `/usr/sbin/lsof` on `port` in `state`: narrowed to `uid`
/// (`-a -u`) for non-root callers so `lsof` skips probing root and other
/// users' processes, with warnings quieted (`-w`) and a 2 s stat bound (`-S 2`).
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
pub(crate) fn lsof_args(port: u16, state: &str, uid: u32) -> Vec<String> {
    let mut args = vec![
        "-nP".to_owned(),
        "-w".to_owned(),
        "-S".to_owned(),
        "2".to_owned(),
    ];
    if uid != 0 {
        args.extend(["-a".to_owned(), "-u".to_owned(), uid.to_string()]);
    }
    args.extend([
        format!("-iTCP:{port}"),
        format!("-sTCP:{state}"),
        "-Fun".to_owned(),
    ]);
    args
}

/// How a table of `/proc/net` is read; a test gives its own.
#[cfg(all(test, target_os = "linux"))]
pub(crate) type ReadTable = fn(&str) -> std::io::Result<String>;

#[cfg(target_os = "linux")]
pub(crate) mod system {
    use std::fs::File;
    #[cfg(test)]
    use std::io::Cursor;
    use std::io::{BufRead, BufReader, ErrorKind};
    use std::net::SocketAddr;

    #[cfg(test)]
    use super::ReadTable;
    use super::{plain, scan_holding, scan_listening, FarEnd};

    pub(crate) fn listeners_with<R: BufRead>(
        mut open: impl FnMut(&str) -> std::io::Result<R>,
        to: SocketAddr,
    ) -> Result<Vec<u32>, ()> {
        let to = plain(to);
        let mut owners = Vec::new();
        match open("/proc/net/tcp6") {
            Ok(reader) => scan_listening(reader, to, &mut owners)?,
            Err(error) if error.kind() == ErrorKind::NotFound && to.is_ipv4() => {}
            Err(_) => return Err(()),
        }
        if to.is_ipv4() {
            let reader = open("/proc/net/tcp").map_err(drop)?;
            scan_listening(reader, to, &mut owners)?;
        }
        Ok(owners)
    }

    pub(crate) fn far_end_with<R: BufRead>(
        mut open: impl FnMut(&str) -> std::io::Result<R>,
        ours: SocketAddr,
        theirs: SocketAddr,
    ) -> Result<FarEnd, ()> {
        // The connection has one far end: found in one table, it is not in
        // the other, and scanning stops at the matching row.
        let theirs = plain(theirs);
        if theirs.is_ipv4() {
            let reader = open("/proc/net/tcp").map_err(drop)?;
            let held = scan_holding(reader, ours, theirs)?;
            if held != FarEnd::Unseen {
                return Ok(held);
            }
        }
        match open("/proc/net/tcp6") {
            Ok(reader) => scan_holding(reader, ours, theirs),
            Err(error) if error.kind() == ErrorKind::NotFound && theirs.is_ipv4() => {
                Ok(FarEnd::Unseen)
            }
            Err(_) => Err(()),
        }
    }

    #[cfg(test)]
    pub(crate) fn listeners_in(read: ReadTable, to: SocketAddr) -> Result<Vec<u32>, ()> {
        listeners_with(|table| read(table).map(Cursor::new), to)
    }

    #[cfg(test)]
    pub(crate) fn far_end_in(
        read: ReadTable,
        ours: SocketAddr,
        theirs: SocketAddr,
    ) -> Result<FarEnd, ()> {
        far_end_with(|table| read(table).map(Cursor::new), ours, theirs)
    }

    fn open_file(table: &str) -> std::io::Result<BufReader<File>> {
        File::open(table).map(BufReader::new)
    }

    /// The kernel walks its socket table as lines are read: off the runtime's
    /// workers.
    async fn off<T: Send + 'static>(
        work: impl FnOnce() -> Result<T, ()> + Send + 'static,
    ) -> Result<T, ()> {
        tokio::task::spawn_blocking(work).await.map_err(drop)?
    }

    pub(super) async fn listeners(to: SocketAddr) -> Result<Vec<u32>, ()> {
        off(move || listeners_with(open_file, to)).await
    }

    pub(super) async fn far_end(ours: SocketAddr, theirs: SocketAddr) -> Result<FarEnd, ()> {
        off(move || far_end_with(open_file, ours, theirs)).await
    }
}

#[cfg(target_os = "macos")]
mod system {
    use std::net::SocketAddr;
    use std::time::Duration;

    use super::{lsof_args, lsof_holding, lsof_listening, plain, FarEnd};

    /// What `lsof` lists on `port` in `state`: the sockets of the processes
    /// this user may see, their own.
    async fn lsof(port: u16, state: &str) -> Result<String, ()> {
        let uid = rustix::process::getuid().as_raw();
        let mut command = tokio::process::Command::new("/usr/sbin/lsof");
        command.args(lsof_args(port, state, uid));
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

#[cfg(test)]
mod unit_tests {
    use std::io::{self, BufRead, Read};

    use super::*;

    /// A `BufRead` that yields `head` line-by-line and fails if the caller keeps
    /// reading past the matched row.
    struct GuardedReader {
        head: io::Cursor<Vec<u8>>,
        reads_after_head: usize,
    }

    impl GuardedReader {
        fn new(head: String) -> Self {
            Self {
                head: io::Cursor::new(head.into_bytes()),
                reads_after_head: 0,
            }
        }
    }

    impl Read for GuardedReader {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let n = self.head.read(buf)?;
            if n == 0 {
                self.reads_after_head += 1;
                return Err(io::Error::other("read past early-exit match"));
            }
            Ok(n)
        }
    }

    impl BufRead for GuardedReader {
        fn fill_buf(&mut self) -> io::Result<&[u8]> {
            if self.head.position() >= self.head.get_ref().len() as u64 {
                self.reads_after_head += 1;
                return Err(io::Error::other("filled buffer past early-exit match"));
            }
            self.head.fill_buf()
        }

        fn consume(&mut self, amt: usize) {
            self.head.consume(amt);
        }
    }

    #[cfg(target_endian = "little")]
    #[test]
    fn scan_holding_short_circuits_on_matching_established_row() {
        let ours: SocketAddr = "127.0.0.1:40000".parse().expect("ours");
        let theirs: SocketAddr = "127.0.0.1:3792".parse().expect("theirs");
        let chunk = concat!(
            "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n",
            "   0: 0100007F:9C40 0100007F:0ED0 01 00000000:00000000 00:00000000 00000000  1000        0 11 1 0000000000000000 100 0 0 10 0\n",
            "   1: 0100007F:0ED0 0100007F:9C40 01 00000000:00000000 00:00000000 00000000  1001        0 22 1 0000000000000000 100 0 0 10 0\n",
        );
        let mut reader = GuardedReader::new(chunk.to_owned());
        assert_eq!(
            scan_holding(&mut reader, ours, theirs),
            Ok(FarEnd::Held(1001))
        );
        assert_eq!(reader.reads_after_head, 0);
    }

    #[cfg(target_endian = "little")]
    #[test]
    fn scan_listening_and_holding_fail_closed_on_truncated_rows() {
        let to: SocketAddr = "127.0.0.1:3792".parse().expect("to");
        let ours: SocketAddr = "127.0.0.1:40000".parse().expect("ours");
        let truncated = concat!(
            "  sl  local_address rem_address   st tx_queue rx_queue tr tm->when retrnsmt   uid  timeout inode\n",
            "   0: 0100007F:0ED0 00000000:0000 0A 00000000:00000000\n",
        );
        let mut owners = Vec::new();
        assert_eq!(
            scan_listening(io::Cursor::new(truncated), to, &mut owners),
            Err(())
        );
        assert_eq!(scan_holding(io::Cursor::new(truncated), ours, to), Err(()));
    }

    #[test]
    fn lsof_args_filters_by_uid_for_non_root_and_omits_uid_for_root() {
        assert_eq!(
            lsof_args(3792, "LISTEN", 501),
            vec![
                "-nP",
                "-w",
                "-S",
                "2",
                "-a",
                "-u",
                "501",
                "-iTCP:3792",
                "-sTCP:LISTEN",
                "-Fun",
            ]
        );
        assert_eq!(
            lsof_args(3792, "ESTABLISHED", 0),
            vec![
                "-nP",
                "-w",
                "-S",
                "2",
                "-iTCP:3792",
                "-sTCP:ESTABLISHED",
                "-Fun",
            ]
        );
    }
}
