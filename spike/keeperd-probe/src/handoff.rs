//! The fd hand-over of KD/AD-7: the daemon clears `FD_CLOEXEC` on exactly one
//! end of a socket pair inside the forked child only, at its own number
//! (`command-fds`' `preserved_fds`, see `daemon.rs`), and names that number
//! in `KEEPER_SHELL_FD`; the shell adopts it,
//! makes it close-on-exec again and forgets the variable, so nothing the
//! shell starts inherits the person's authority.

use std::os::fd::{AsFd, AsRawFd as _, BorrowedFd, FromRawFd as _, OwnedFd, RawFd};

use rustix::fs::FileType;
use rustix::io::FdFlags;

/// The variable naming the shell's end of the pair.
pub const SHELL_FD_VAR: &str = "KEEPER_SHELL_FD";

/// Whether descriptor `fd`, owned elsewhere in this process (by a live
/// `Command`), is close-on-exec right now; `None` when it is not open.
#[allow(unsafe_code)]
pub fn cloexec_of_raw(fd: RawFd) -> Option<bool> {
    // SAFETY: `fcntl(F_GETFD)` on any integer is sound: it only reads the
    // descriptor table and answers -1 for a number that is not open; no
    // borrow or ownership is created.
    let flags = unsafe { libc::fcntl(fd, libc::F_GETFD) };
    (flags != -1).then_some(flags & libc::FD_CLOEXEC != 0)
}

/// Why the shell holds no pair end.
#[derive(Debug)]
pub enum AdoptError {
    /// `KEEPER_SHELL_FD` is not set: a launcher run, never a shell.
    Unset,
    NotANumber(String),
    /// 0, 1 or 2: never a pair end.
    Stdio(RawFd),
    /// `fcntl(F_GETFD)` refused it: no such open descriptor.
    NotOpen(RawFd, rustix::io::Errno),
    /// Open, but not a socket.
    NotASocket(RawFd),
    /// A socket, but not a Unix stream socket.
    NotUnixStream(RawFd, String),
    Cloexec(rustix::io::Errno),
}

impl std::fmt::Display for AdoptError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unset => write!(f, "{SHELL_FD_VAR} is not set"),
            Self::NotANumber(v) => write!(f, "{SHELL_FD_VAR}={v:?} is not a descriptor number"),
            Self::Stdio(fd) => write!(f, "{SHELL_FD_VAR}={fd} names a standard stream"),
            Self::NotOpen(fd, e) => write!(f, "{SHELL_FD_VAR}={fd} is not open: {e}"),
            Self::NotASocket(fd) => write!(f, "{SHELL_FD_VAR}={fd} is not a socket"),
            Self::NotUnixStream(fd, what) => {
                write!(f, "{SHELL_FD_VAR}={fd} is not a Unix stream socket: {what}")
            }
            Self::Cloexec(e) => write!(f, "could not set close-on-exec again: {e}"),
        }
    }
}

impl std::error::Error for AdoptError {}

/// Adopt the pair end the daemon handed down. Runs first in the shell's
/// role, before any thread exists and before the process opens a descriptor
/// of its own (only the tracing subscriber is installed earlier, and it
/// writes to the inherited stderr), so the number cannot name a descriptor
/// anything else in the process owns.
///
/// The one `unsafe` of the probe: a descriptor number from the environment
/// becomes an owned descriptor. It is validated first (open, not a standard
/// stream, a Unix stream socket) with a raw `fcntl(F_GETFD)` first, then
/// through a borrow that only `fstat`, `getsockname` and `SO_TYPE` use.
///
/// Precondition for E02 S3's audited-FFI inventory: it runs before any
/// thread exists, because `std::env::remove_var` is not thread-safe.
#[allow(unsafe_code)]
pub fn adopt_shell_fd() -> Result<OwnedFd, AdoptError> {
    let raw = std::env::var(SHELL_FD_VAR).map_err(|_| AdoptError::Unset)?;
    // Forget it at once: a child the shell starts must not even learn the number.
    std::env::remove_var(SHELL_FD_VAR);
    let fd: RawFd = raw
        .trim()
        .parse()
        .map_err(|_| AdoptError::NotANumber(raw.clone()))?;
    if fd <= 2 {
        return Err(AdoptError::Stdio(fd));
    }
    // SAFETY: `fcntl(F_GETFD)` on any integer is sound: it reads the
    // descriptor table and answers -1/EBADF for a number that is not open.
    // It runs before any borrow exists, so no `BorrowedFd` is ever made of a
    // descriptor that is not open (review MED 4).
    if unsafe { libc::fcntl(fd, libc::F_GETFD) } == -1 {
        return Err(AdoptError::NotOpen(fd, rustix::io::Errno::BADF));
    }
    // SAFETY: `fd` is open (F_GETFD answered just above) and, per this
    // function's precondition (first code of the shell's role, single
    // threaded, no descriptor of its own yet), nothing in this process owns
    // or closes it; the borrow is used only for `fstat`, `getsockname` and
    // `SO_TYPE`, and ends before ownership is taken below.
    let borrowed = unsafe { BorrowedFd::borrow_raw(fd) };
    let stat = rustix::fs::fstat(borrowed).map_err(|e| AdoptError::NotOpen(fd, e))?;
    if FileType::from_raw_mode(stat.st_mode) != FileType::Socket {
        return Err(AdoptError::NotASocket(fd));
    }
    let family = rustix::net::getsockname(borrowed)
        .map(|addr| addr.address_family())
        .map_err(|e| AdoptError::NotUnixStream(fd, e.to_string()))?;
    if family != rustix::net::AddressFamily::UNIX {
        return Err(AdoptError::NotUnixStream(fd, format!("family {family:?}")));
    }
    let kind = rustix::net::sockopt::socket_type(borrowed)
        .map_err(|e| AdoptError::NotUnixStream(fd, e.to_string()))?;
    if kind != rustix::net::SocketType::STREAM {
        return Err(AdoptError::NotUnixStream(fd, format!("type {kind:?}")));
    }
    // SAFETY: `fd` is open (F_GETFD answered) and is a socket; the daemon
    // handed it to this process alone through exec, nothing else in this
    // process refers to it, and from here the `OwnedFd` is its only owner.
    let owned = unsafe { OwnedFd::from_raw_fd(fd) };
    rustix::io::fcntl_setfd(&owned, FdFlags::CLOEXEC).map_err(AdoptError::Cloexec)?;
    Ok(owned)
}

/// The inode of a socket descriptor, to find it in `/proc/<pid>/fd`.
pub fn socket_inode(fd: impl AsFd) -> Option<u64> {
    rustix::fs::fstat(fd).ok().map(|s| s.st_ino)
}

/// Whether `fd` is close-on-exec now.
pub fn is_cloexec(fd: impl AsFd) -> bool {
    rustix::io::fcntl_getfd(fd).is_ok_and(|f| f.contains(FdFlags::CLOEXEC))
}

/// The raw number, for a log line.
pub fn number(fd: &impl AsFd) -> RawFd {
    fd.as_fd().as_raw_fd()
}
