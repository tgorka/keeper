//! The fd hand-over of KD/AD-7: the daemon makes exactly one end of a socket
//! pair inheritable and names it in `KEEPER_SHELL_FD`; the shell adopts it,
//! makes it close-on-exec again and forgets the variable, so nothing the
//! shell starts inherits the person's authority.

use std::os::fd::{AsFd, AsRawFd as _, BorrowedFd, FromRawFd as _, OwnedFd, RawFd};

use rustix::fs::FileType;
use rustix::io::FdFlags;

/// The variable naming the shell's end of the pair.
pub const SHELL_FD_VAR: &str = "KEEPER_SHELL_FD";

/// Clear `FD_CLOEXEC` on `fd` alone: every other descriptor the daemon holds
/// keeps the close-on-exec flag Rust's standard library sets on all of them.
pub fn make_inheritable(fd: impl AsFd) -> rustix::io::Result<()> {
    rustix::io::fcntl_setfd(fd, FdFlags::empty())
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
/// stream, a socket) through a borrow that only `fcntl` and `fstat` use.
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
    // SAFETY: `fd` is not -1 (checked above). No code in this process has
    // opened, closed or taken ownership of a descriptor yet (see the doc
    // comment: single-threaded, no descriptor of our own), so the borrow
    // cannot alias an owner; it is
    // used only for `fcntl(F_GETFD)` and `fstat`, which answer `EBADF` for a
    // descriptor that is not open, and it ends before anything else runs.
    let borrowed = unsafe { BorrowedFd::borrow_raw(fd) };
    rustix::io::fcntl_getfd(borrowed).map_err(|e| AdoptError::NotOpen(fd, e))?;
    let stat = rustix::fs::fstat(borrowed).map_err(|e| AdoptError::NotOpen(fd, e))?;
    if FileType::from_raw_mode(stat.st_mode) != FileType::Socket {
        return Err(AdoptError::NotASocket(fd));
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
