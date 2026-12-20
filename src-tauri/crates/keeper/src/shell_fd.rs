//! keeper's window adopts the person's authority (KD/AD-7 as amended by the
//! E02 S1 spike, story E02 S3; E02-REQ-15): the one end of a socket pair
//! `keeperd` handed it, at the number `KEEPER_SHELL_FD` names.
//!
//! [`adopt`] is the first statement of `main`, before anything spawns a
//! thread, and the one audited `#[allow(unsafe_code)]` function of this
//! concern (`docs/constraints-and-limitations.md`, *Audited unsafe FFI*):
//!
//! 1. read `KEEPER_SHELL_FD` (absent: a launch, not a shell: `Ok(None)`);
//! 2. parse it (never 0, 1 or 2);
//! 3. a raw `fcntl(F_GETFD)` proves the number open before any borrow
//!    exists;
//! 4. through a borrow that only reads: `fstat` says a socket,
//!    `getsockname` says `AF_UNIX`, `SO_TYPE` says `SOCK_STREAM`;
//! 5. ownership, then close-on-exec set again, so no child of the shell
//!    inherits it;
//! 6. the variable removed, so no child learns the number (before any
//!    thread exists: `remove_var` is not thread-safe);
//! 7. Linux: `PR_SET_DUMPABLE 0`, so a same-uid process cannot `ptrace` the
//!    shell or `pidfd_getfd` the pair even where Yama's `ptrace_scope` is 0.
//!
//! Compiled and tested on Linux and macOS, where `keeperd` starts the shell
//! with one alike (owner decision 2026-12-19, answer "b").

use std::os::fd::{BorrowedFd, FromRawFd as _, OwnedFd, RawFd};

/// The variable naming the shell's end of the pair.
pub const SHELL_FD_VAR: &str = "KEEPER_SHELL_FD";

/// Why the end named in `KEEPER_SHELL_FD` was not adopted. Every one stops
/// the shell before it draws anything (exit 2).
#[derive(Debug, PartialEq, Eq)]
pub enum AdoptError {
    /// Not a descriptor number.
    NotANumber(String),
    /// 0, 1 or 2: a standard stream, never a pair end.
    Stdio(RawFd),
    /// `fcntl(F_GETFD)` refused it: no such open descriptor.
    NotOpen(RawFd),
    /// Open, but not a socket.
    NotASocket(RawFd),
    /// A socket, but not a Unix stream socket.
    NotUnixStream(RawFd, String),
    /// Close-on-exec could not be set again.
    Cloexec(String),
    /// Linux: `PR_SET_DUMPABLE 0` was refused.
    Dumpable(String),
}

impl std::fmt::Display for AdoptError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotANumber(v) => write!(f, "{SHELL_FD_VAR}={v:?} is not a descriptor number"),
            Self::Stdio(fd) => write!(f, "{SHELL_FD_VAR}={fd} names a standard stream"),
            Self::NotOpen(fd) => write!(f, "{SHELL_FD_VAR}={fd} is not open"),
            Self::NotASocket(fd) => write!(f, "{SHELL_FD_VAR}={fd} is not a socket"),
            Self::NotUnixStream(fd, what) => {
                write!(f, "{SHELL_FD_VAR}={fd} is not a Unix stream socket: {what}")
            }
            Self::Cloexec(error) => write!(f, "close-on-exec could not be set again: {error}"),
            Self::Dumpable(error) => write!(f, "PR_SET_DUMPABLE 0 was refused: {error}"),
        }
    }
}

impl std::error::Error for AdoptError {}

/// Adopt the pair end `keeperd` handed down, if any: `Ok(None)` for a
/// process started without one (a launch from a launcher, the Dock or a
/// link).
///
/// Precondition: the first code of `main`, before any thread exists and
/// before the process opens a descriptor of its own, so the number names no
/// descriptor anything else in the process owns, and `remove_var` races no
/// reader of the environment.
#[allow(unsafe_code)]
pub fn adopt() -> Result<Option<OwnedFd>, AdoptError> {
    let Some(raw) = std::env::var_os(SHELL_FD_VAR) else {
        return Ok(None);
    };
    // Forgotten at once, whatever follows: no child the shell starts learns
    // the number, and a refused value is not read again.
    std::env::remove_var(SHELL_FD_VAR);
    let text = raw.to_string_lossy().into_owned();
    let fd: RawFd = text
        .trim()
        .parse()
        .map_err(|_| AdoptError::NotANumber(text.clone()))?;
    if fd <= 2 {
        return Err(AdoptError::Stdio(fd));
    }
    // SAFETY: `fcntl(F_GETFD)` on any integer is sound: it only reads the
    // descriptor table and answers -1 (EBADF) for a number that is not
    // open. It runs before any `BorrowedFd` exists, so none is ever made of
    // a descriptor that is not open.
    if unsafe { libc::fcntl(fd, libc::F_GETFD) } == -1 {
        return Err(AdoptError::NotOpen(fd));
    }
    // SAFETY: `fd` is open (F_GETFD answered just above) and, per this
    // function's precondition (single-threaded, before the process opened a
    // descriptor of its own), nothing in this process owns or closes it; the
    // borrow is used only to read (`fstat`, `getsockname`, `SO_TYPE`) and
    // ends before ownership is taken below.
    let borrowed = unsafe { BorrowedFd::borrow_raw(fd) };
    check(fd, borrowed)?;
    // SAFETY: `fd` is open and is a Unix stream socket (checked above);
    // `keeperd` handed it to this process alone through `exec`, nothing
    // else in this process refers to it, and from here the `OwnedFd` is its
    // only owner.
    let owned = unsafe { OwnedFd::from_raw_fd(fd) };
    rustix::io::fcntl_setfd(&owned, rustix::io::FdFlags::CLOEXEC)
        .map_err(|error| AdoptError::Cloexec(error.to_string()))?;
    #[cfg(target_os = "linux")]
    if !keep_dumpable() {
        rustix::process::set_dumpable_behavior(rustix::process::DumpableBehavior::NotDumpable)
            .map_err(|error| AdoptError::Dumpable(error.to_string()))?;
    }
    Ok(Some(owned))
}

/// A debug build's seam (`KEEPER_TEST_DUMPABLE=1`) that leaves the window
/// dumpable, so an end-to-end test can read which stores it holds open
/// (`/proc/<pid>/fd`); a release build has no such seam and is always
/// non-dumpable.
#[cfg(all(target_os = "linux", debug_assertions))]
fn keep_dumpable() -> bool {
    std::env::var_os("KEEPER_TEST_DUMPABLE").is_some_and(|value| value == "1")
}

#[cfg(all(target_os = "linux", not(debug_assertions)))]
fn keep_dumpable() -> bool {
    false
}

/// `fd` is a Unix stream socket.
fn check(fd: RawFd, borrowed: BorrowedFd<'_>) -> Result<(), AdoptError> {
    let stat = rustix::fs::fstat(borrowed).map_err(|_| AdoptError::NotOpen(fd))?;
    if rustix::fs::FileType::from_raw_mode(stat.st_mode) != rustix::fs::FileType::Socket {
        return Err(AdoptError::NotASocket(fd));
    }
    let family = rustix::net::getsockname(borrowed)
        .map(|addr| addr.address_family())
        .map_err(|error| AdoptError::NotUnixStream(fd, error.to_string()))?;
    if family != rustix::net::AddressFamily::UNIX {
        return Err(AdoptError::NotUnixStream(fd, format!("family {family:?}")));
    }
    let kind = rustix::net::sockopt::socket_type(borrowed)
        .map_err(|error| AdoptError::NotUnixStream(fd, error.to_string()))?;
    if kind != rustix::net::SocketType::STREAM {
        return Err(AdoptError::NotUnixStream(fd, format!("type {kind:?}")));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    //! Each test sets the process's environment and hands `adopt` a
    //! descriptor it gave up (`into_raw_fd`): nextest runs each test in its
    //! own process, as `main` adopts in its own.
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use std::os::fd::{AsFd as _, AsRawFd as _, IntoRawFd as _};
    use std::os::unix::net::{UnixDatagram, UnixStream};

    use super::*;

    /// The refusal `value` meets (`Ok(())`: adopted).
    fn refusal(value: &str) -> Result<(), AdoptError> {
        with_var(value).map(|_| ())
    }

    fn with_var(value: &str) -> Result<Option<OwnedFd>, AdoptError> {
        std::env::set_var(SHELL_FD_VAR, value);
        let adopted = adopt();
        assert!(
            std::env::var_os(SHELL_FD_VAR).is_none(),
            "the variable is forgotten whatever the answer"
        );
        adopted
    }

    /// Security review MED 6: once a pair end is adopted, the window is not
    /// dumpable (a same-uid process cannot `ptrace` it or read its
    /// `/proc/<pid>/fd`), with the debug seam left unset.
    #[cfg(target_os = "linux")]
    #[test]
    fn an_adopted_window_is_not_dumpable() {
        std::env::remove_var("KEEPER_TEST_DUMPABLE");
        assert_eq!(
            rustix::process::dumpable_behavior().unwrap(),
            rustix::process::DumpableBehavior::Dumpable,
            "a test process starts dumpable"
        );
        let (_ours, theirs) = UnixStream::pair().unwrap();
        rustix::io::fcntl_setfd(theirs.as_fd(), rustix::io::FdFlags::empty()).unwrap();
        let _adopted = with_var(&theirs.into_raw_fd().to_string())
            .unwrap()
            .expect("adopted");
        assert_eq!(
            rustix::process::dumpable_behavior().unwrap(),
            rustix::process::DumpableBehavior::NotDumpable
        );
    }

    /// No variable: a launch, not a shell.
    #[test]
    fn no_variable_is_no_shell() {
        std::env::remove_var(SHELL_FD_VAR);
        assert_eq!(adopt().map(|fd| fd.is_some()), Ok(false));
    }

    /// A pair end handed down inheritable (as `preserved_fds` leaves it in
    /// the child) is adopted, close-on-exec again, and the variable is gone:
    /// a child of the shell sees neither. It is the pair: what the shell
    /// writes, `keeperd` reads.
    #[test]
    fn a_pair_end_is_adopted_and_a_child_sees_nothing() {
        let (ours, theirs) = UnixStream::pair().unwrap();
        rustix::io::fcntl_setfd(theirs.as_fd(), rustix::io::FdFlags::empty()).unwrap();
        let raw = theirs.into_raw_fd();
        let adopted = with_var(&raw.to_string()).unwrap().expect("adopted");
        assert_eq!(adopted.as_raw_fd(), raw);
        let flags = rustix::io::fcntl_getfd(&adopted).unwrap();
        assert!(flags.contains(rustix::io::FdFlags::CLOEXEC));
        let out = std::process::Command::new("/bin/sh")
            .arg("-c")
            .arg(format!(
                "if [ -e /dev/fd/{raw} ]; then echo open; else echo closed; fi; echo ${{{SHELL_FD_VAR}-unset}}"
            ))
            .output()
            .unwrap();
        assert_eq!(String::from_utf8_lossy(&out.stdout), "closed\nunset\n");
        let mut stream = UnixStream::from(adopted);
        std::io::Write::write_all(&mut stream, b"hello\n").unwrap();
        let mut got = [0_u8; 6];
        std::io::Read::read_exact(&mut &ours, &mut got).unwrap();
        assert_eq!(&got, b"hello\n");
    }

    /// A number that is not open is refused before any borrow.
    #[test]
    fn a_closed_number_is_refused() {
        let (_ours, theirs) = UnixStream::pair().unwrap();
        let raw = theirs.as_raw_fd();
        drop(theirs);
        assert_eq!(refusal(&raw.to_string()), Err(AdoptError::NotOpen(raw)));
    }

    /// A regular file is not a socket.
    #[test]
    fn a_file_is_refused() {
        let raw = tempfile::tempfile().unwrap().into_raw_fd();
        assert_eq!(refusal(&raw.to_string()), Err(AdoptError::NotASocket(raw)));
    }

    /// A datagram socket is not a stream.
    #[test]
    fn a_datagram_socket_is_refused() {
        let (one, _two) = UnixDatagram::pair().unwrap();
        let raw = one.into_raw_fd();
        assert!(matches!(
            with_var(&raw.to_string()),
            Err(AdoptError::NotUnixStream(fd, _)) if fd == raw
        ));
    }

    /// Garbage and the standard streams are refused.
    #[test]
    fn garbage_and_stdio_are_refused() {
        assert!(matches!(with_var("twelve"), Err(AdoptError::NotANumber(_))));
        assert_eq!(refusal("2"), Err(AdoptError::Stdio(2)));
        assert!(matches!(with_var("-5"), Err(AdoptError::Stdio(-5))));
    }
}
