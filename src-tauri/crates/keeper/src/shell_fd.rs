//! keeper's window adopts descriptors `keeperd` handed down (`KD/AD-7`,
//! story E02 S3, story 2.5):
//!
//! - `Mode::Shell`: `KEEPER_SHELL_FD` (Unix stream socket pair) plus optional
//!   `KEEPER_SHELL_KEY_FD` (one-shot pipe carrying `WindowKeysBundle`).
//! - `unlock_mode`: `KEEPER_UNLOCK_CTRL_FD` (Unix stream socket pair) plus
//!   optional `KEEPER_UNLOCK_KEY_FD` (lent `keeper-key` Unix stream socket).
//!
//! [`adopt_mode`] is called first in `main` (right after `companion_process`),
//! before any thread exists. [`adopt_var`] is the SINGLE audited
//! `#[allow(unsafe_code)]` function in this file (`docs/constraints-and-limitations.md`,
//! *Audited unsafe FFI*):
//!
//! 1. read and immediately remove the environment variable so no child learns it;
//! 2. reject non-numbers and standard streams (`fd <= 2`);
//! 3. verify the descriptor is open via raw `fcntl(F_GETFD)` before any borrow;
//! 4. verify exact kernel file type (`fstat`: pipe `Fifo`, or `Socket` + `AF_UNIX` + `SOCK_STREAM`);
//! 5. take ownership (`OwnedFd`) and restore `FD_CLOEXEC`;
//! 6. [`harden_process`]: set `RLIMIT_CORE = 0` and (on Linux) `PR_SET_DUMPABLE = 0`
//!    (leaving `PR_SET_DUMPABLE` unset only when debug-only `KEEPER_TEST_DUMPABLE=1`).

use std::os::fd::{BorrowedFd, FromRawFd as _, OwnedFd, RawFd};

/// The variable naming the shell's end of the pair.
pub const SHELL_FD_VAR: &str = "KEEPER_SHELL_FD";

/// The variable naming the shell's one-shot derived-key bundle pipe.
pub const SHELL_KEY_FD_VAR: &str = "KEEPER_SHELL_KEY_FD";

/// The variable naming the unlock window's end of its control socket pair.
pub const UNLOCK_CTRL_FD_VAR: &str = "KEEPER_UNLOCK_CTRL_FD";

/// The variable naming the unlock window's lent `keeper-key` socket.
pub const UNLOCK_KEY_FD_VAR: &str = "KEEPER_UNLOCK_KEY_FD";

/// Descriptors adopted for a `keeperd`-spawned `Mode::Shell` window.
#[derive(Debug)]
pub struct AdoptedShell {
    pub pair: OwnedFd,
    pub keys: Option<OwnedFd>,
}

/// Descriptors adopted for a `keeperd`-spawned standalone `unlock_mode` window.
#[derive(Debug)]
pub struct AdoptedUnlock {
    pub ctrl: OwnedFd,
    pub key_fd: Option<OwnedFd>,
}

/// Startup mode resolved from inherited descriptors before any thread exists.
#[derive(Debug)]
pub enum AdoptedMode {
    /// Normal desktop launch (no inherited `keeperd` descriptors).
    Launch,
    /// `keeperd`'s attached window (`KEEPER_SHELL_FD`, optional `KEEPER_SHELL_KEY_FD`).
    Shell(AdoptedShell),
    /// Standalone unlock window (`KEEPER_UNLOCK_CTRL_FD`, optional `KEEPER_UNLOCK_KEY_FD`).
    Unlock(AdoptedUnlock),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ExpectedFd {
    UnixStream,
    Pipe,
}

/// Why an inherited descriptor variable was rejected. Every error stops the
/// process before it opens any store or draws a window (exit 2).
#[derive(Debug, PartialEq, Eq)]
pub enum AdoptError {
    /// Not a descriptor number.
    NotANumber(String),
    /// 0, 1 or 2: a standard stream, never an inherited channel.
    Stdio(RawFd),
    /// `fcntl(F_GETFD)` refused it: no such open descriptor.
    NotOpen(RawFd),
    /// Open, but not a socket.
    NotASocket(RawFd),
    /// Open, but not a pipe (`Fifo`).
    NotAPipe(RawFd),
    /// A socket, but not a Unix stream socket.
    NotUnixStream(RawFd, String),
    /// Conflicting or orphaned descriptor variables (e.g. both shell and unlock,
    /// or key fd without its parent channel, or duplicate raw fd numbers).
    Conflicting(&'static str),
    /// Close-on-exec could not be set again.
    Cloexec(String),
    /// `RLIMIT_CORE = 0` or `PR_SET_DUMPABLE = 0` was refused.
    Dumpable(String),
}

impl std::fmt::Display for AdoptError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NotANumber(v) => write!(f, "inherited descriptor {v:?} is not a number"),
            Self::Stdio(fd) => write!(f, "inherited descriptor {fd} names a standard stream"),
            Self::NotOpen(fd) => write!(f, "inherited descriptor {fd} is not open"),
            Self::NotASocket(fd) => write!(f, "inherited descriptor {fd} is not a socket"),
            Self::NotAPipe(fd) => write!(f, "inherited descriptor {fd} is not a pipe"),
            Self::NotUnixStream(fd, what) => {
                write!(
                    f,
                    "inherited descriptor {fd} is not a Unix stream socket: {what}"
                )
            }
            Self::Conflicting(why) => write!(f, "conflicting inherited descriptors: {why}"),
            Self::Cloexec(error) => write!(f, "close-on-exec could not be set again: {error}"),
            Self::Dumpable(error) => write!(f, "process hardening was refused: {error}"),
        }
    }
}

impl std::error::Error for AdoptError {}

/// Parse a raw environment variable value into a non-stdio [`RawFd`] without
/// constructing any `OwnedFd`.
fn parse_fd(raw: &std::ffi::OsStr) -> Result<RawFd, AdoptError> {
    let text = raw.to_string_lossy().into_owned();
    let fd: RawFd = text
        .trim()
        .parse()
        .map_err(|_| AdoptError::NotANumber(text.clone()))?;
    if fd <= 2 {
        return Err(AdoptError::Stdio(fd));
    }
    Ok(fd)
}

/// Single audited `#[allow(unsafe_code)]` helper that validates, adopts, and
/// sets `FD_CLOEXEC` on one pre-parsed, deduplicated inherited descriptor.
///
/// Precondition: called from `main` before any thread exists or any local
/// descriptor is opened, after [`adopt_mode`] has removed all descriptor
/// environment variables and confirmed every parsed `RawFd` is distinct and
/// non-stdio (`> 2`).
#[allow(unsafe_code)]
fn adopt_var(fd: RawFd, expected: ExpectedFd) -> Result<OwnedFd, AdoptError> {
    // SAFETY: `fcntl(F_GETFD)` on any integer only inspects the process
    // descriptor table and returns -1 (`EBADF`) if closed, before any
    // `BorrowedFd` is constructed.
    if unsafe { libc::fcntl(fd, libc::F_GETFD) } == -1 {
        return Err(AdoptError::NotOpen(fd));
    }
    // SAFETY: `fd` is open (verified above) and, by precondition
    // (single-threaded at start of `main`, deduplicated across all variables),
    // owned by nothing else in this process; the borrow is read-only and ends
    // before `from_raw_fd`.
    let borrowed = unsafe { BorrowedFd::borrow_raw(fd) };
    check(fd, borrowed, expected)?;
    // SAFETY: `fd` is open and matched the expected kernel file type; from
    // here the returned `OwnedFd` is its sole owner.
    let owned = unsafe { OwnedFd::from_raw_fd(fd) };
    rustix::io::fcntl_setfd(&owned, rustix::io::FdFlags::CLOEXEC)
        .map_err(|error| AdoptError::Cloexec(error.to_string()))?;
    Ok(owned)
}

/// Disable core dumps (`RLIMIT_CORE = 0`) and (on Linux) `ptrace` /
/// `/proc/<pid>/fd` reads by same-uid processes (`PR_SET_DUMPABLE = 0`),
/// honoring debug-only `KEEPER_TEST_DUMPABLE=1` for `/proc/<pid>/fd` tests.
pub fn harden_process() -> Result<(), AdoptError> {
    let zero_core = rustix::process::Rlimit {
        current: Some(0),
        maximum: Some(0),
    };
    rustix::process::setrlimit(rustix::process::Resource::Core, zero_core)
        .map_err(|error| AdoptError::Dumpable(error.to_string()))?;
    #[cfg(target_os = "linux")]
    if !keep_dumpable() {
        rustix::process::set_dumpable_behavior(rustix::process::DumpableBehavior::NotDumpable)
            .map_err(|error| AdoptError::Dumpable(error.to_string()))?;
    }
    Ok(())
}

/// Adopt the startup mode from inherited descriptors, clearing every descriptor
/// variable from the environment unconditionally before returning.
pub fn adopt_mode() -> Result<AdoptedMode, AdoptError> {
    // Read and immediately remove ALL four environment variables up front so no
    // child ever learns them and refused values are never read again.
    let vars = [
        SHELL_FD_VAR,
        SHELL_KEY_FD_VAR,
        UNLOCK_CTRL_FD_VAR,
        UNLOCK_KEY_FD_VAR,
    ];
    let raw_vals: [Option<std::ffi::OsString>; 4] = vars.map(|var| {
        let val = std::env::var_os(var);
        std::env::remove_var(var);
        val
    });

    let has_shell = raw_vals[0].is_some() || raw_vals[1].is_some();
    let has_unlock = raw_vals[2].is_some() || raw_vals[3].is_some();
    if has_shell && has_unlock {
        return Err(AdoptError::Conflicting(
            "both shell and unlock descriptors were set",
        ));
    }

    // Parse all present variables into numeric `RawFd` values BEFORE any
    // `from_raw_fd` so different spellings of the same descriptor (e.g. `"3"`,
    // `"03"`, `"+3"`) are compared numerically and rejected without double-close.
    let mut parsed: [Option<RawFd>; 4] = [None; 4];
    for (slot, raw) in parsed.iter_mut().zip(raw_vals.iter()) {
        if let Some(val) = raw {
            *slot = Some(parse_fd(val)?);
        }
    }

    for i in 0..parsed.len() {
        if let Some(fd_a) = parsed[i] {
            for fd_b in parsed.iter().skip(i + 1).flatten() {
                if fd_a == *fd_b {
                    return Err(AdoptError::Conflicting(
                        "two variables named the same descriptor",
                    ));
                }
            }
        }
    }

    let [shell_pair_fd, shell_keys_fd, unlock_ctrl_fd, unlock_key_fd] = parsed;

    if unlock_key_fd.is_some() && unlock_ctrl_fd.is_none() {
        return Err(AdoptError::Conflicting(
            "KEEPER_UNLOCK_KEY_FD set without KEEPER_UNLOCK_CTRL_FD",
        ));
    }
    if shell_keys_fd.is_some() && shell_pair_fd.is_none() {
        return Err(AdoptError::Conflicting(
            "KEEPER_SHELL_KEY_FD set without KEEPER_SHELL_FD",
        ));
    }

    if let Some(ctrl_fd) = unlock_ctrl_fd {
        let ctrl = adopt_var(ctrl_fd, ExpectedFd::UnixStream)?;
        let key_fd = match unlock_key_fd {
            Some(fd) => Some(adopt_var(fd, ExpectedFd::UnixStream)?),
            None => None,
        };
        harden_process()?;
        return Ok(AdoptedMode::Unlock(AdoptedUnlock { ctrl, key_fd }));
    }
    if let Some(pair_fd) = shell_pair_fd {
        let pair = adopt_var(pair_fd, ExpectedFd::UnixStream)?;
        let keys = match shell_keys_fd {
            Some(fd) => Some(adopt_var(fd, ExpectedFd::Pipe)?),
            None => None,
        };
        harden_process()?;
        return Ok(AdoptedMode::Shell(AdoptedShell { pair, keys }));
    }
    Ok(AdoptedMode::Launch)
}

/// Compatibility entry point adopting `KEEPER_SHELL_FD` alone.
#[cfg(test)]
pub fn adopt() -> Result<Option<OwnedFd>, AdoptError> {
    let Some(raw) = std::env::var_os(SHELL_FD_VAR) else {
        return Ok(None);
    };
    std::env::remove_var(SHELL_FD_VAR);
    let fd = parse_fd(&raw)?;
    let adopted = adopt_var(fd, ExpectedFd::UnixStream)?;
    harden_process()?;
    Ok(Some(adopted))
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

/// Verify `fd` has the exact kernel file type expected.
fn check(fd: RawFd, borrowed: BorrowedFd<'_>, expected: ExpectedFd) -> Result<(), AdoptError> {
    let stat = rustix::fs::fstat(borrowed).map_err(|_| AdoptError::NotOpen(fd))?;
    let file_type = rustix::fs::FileType::from_raw_mode(stat.st_mode);
    match expected {
        ExpectedFd::Pipe => {
            if file_type != rustix::fs::FileType::Fifo {
                return Err(AdoptError::NotAPipe(fd));
            }
            Ok(())
        }
        ExpectedFd::UnixStream => {
            if file_type != rustix::fs::FileType::Socket {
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
    }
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

    fn clear_all_vars() {
        for var in [
            SHELL_FD_VAR,
            SHELL_KEY_FD_VAR,
            UNLOCK_CTRL_FD_VAR,
            UNLOCK_KEY_FD_VAR,
        ] {
            std::env::remove_var(var);
        }
    }

    fn refusal(value: &str) -> Result<(), AdoptError> {
        with_var(value).map(|_| ())
    }

    fn with_var(value: &str) -> Result<Option<OwnedFd>, AdoptError> {
        clear_all_vars();
        std::env::set_var(SHELL_FD_VAR, value);
        let adopted = adopt();
        assert!(
            std::env::var_os(SHELL_FD_VAR).is_none(),
            "the variable is forgotten whatever the answer"
        );
        adopted
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn an_adopted_window_is_not_dumpable_and_zeroes_rlimit_core() {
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
        let core_limit = rustix::process::getrlimit(rustix::process::Resource::Core);
        assert_eq!(core_limit.current, Some(0));
        assert_eq!(core_limit.maximum, Some(0));
    }

    #[test]
    fn no_variable_is_no_shell() {
        clear_all_vars();
        assert!(matches!(adopt_mode(), Ok(AdoptedMode::Launch)));
    }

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

    #[test]
    fn shell_key_fd_accepts_pipe_and_rejects_regular_file_or_socket() {
        clear_all_vars();
        // 1. Valid pipe alongside shell pair.
        let (_p1, pair) = UnixStream::pair().unwrap();
        let (reader, _writer) = std::io::pipe().unwrap();
        let key_fd = OwnedFd::from(reader);
        rustix::io::fcntl_setfd(&key_fd, rustix::io::FdFlags::empty()).unwrap();
        std::env::set_var(SHELL_FD_VAR, pair.into_raw_fd().to_string());
        std::env::set_var(SHELL_KEY_FD_VAR, key_fd.into_raw_fd().to_string());
        let AdoptedMode::Shell(adopted) = adopt_mode().unwrap() else {
            panic!("expected AdoptedMode::Shell");
        };
        let keys = adopted.keys.expect("pipe adopted");
        assert!(rustix::io::fcntl_getfd(&keys)
            .unwrap()
            .contains(rustix::io::FdFlags::CLOEXEC));
        assert!(std::env::var_os(SHELL_KEY_FD_VAR).is_none());

        // 2. Regular file rejected for SHELL_KEY_FD_VAR.
        let (_p2, pair2) = UnixStream::pair().unwrap();
        let file_raw = tempfile::tempfile().unwrap().into_raw_fd();
        std::env::set_var(SHELL_FD_VAR, pair2.into_raw_fd().to_string());
        std::env::set_var(SHELL_KEY_FD_VAR, file_raw.to_string());
        assert_eq!(adopt_mode().unwrap_err(), AdoptError::NotAPipe(file_raw));
        assert!(std::env::var_os(SHELL_KEY_FD_VAR).is_none());

        // 3. Socket rejected for SHELL_KEY_FD_VAR.
        let (_p3, pair3) = UnixStream::pair().unwrap();
        let (_s1, sock) = UnixStream::pair().unwrap();
        let sock_raw = sock.into_raw_fd();
        std::env::set_var(SHELL_FD_VAR, pair3.into_raw_fd().to_string());
        std::env::set_var(SHELL_KEY_FD_VAR, sock_raw.to_string());
        assert_eq!(adopt_mode().unwrap_err(), AdoptError::NotAPipe(sock_raw));
    }

    #[test]
    fn unlock_mode_adopts_ctrl_and_key_fd_and_rejects_conflicts() {
        clear_all_vars();
        let (_c1, ctrl) = UnixStream::pair().unwrap();
        let (_k1, key) = UnixStream::pair().unwrap();
        std::env::set_var(UNLOCK_CTRL_FD_VAR, ctrl.into_raw_fd().to_string());
        std::env::set_var(UNLOCK_KEY_FD_VAR, key.into_raw_fd().to_string());
        let AdoptedMode::Unlock(adopted) = adopt_mode().unwrap() else {
            panic!("expected AdoptedMode::Unlock");
        };
        assert!(adopted.key_fd.is_some());
        assert!(std::env::var_os(UNLOCK_CTRL_FD_VAR).is_none());
        assert!(std::env::var_os(UNLOCK_KEY_FD_VAR).is_none());

        // Duplicate raw FD rejected before creating two OwnedFds, including
        // distinct numeric spellings (`"N"` vs `"0N"` and `"+N"`).
        let (_x1, shared) = UnixStream::pair().unwrap();
        let raw_num = shared.as_raw_fd();
        let raw = raw_num.to_string();
        for alt in [raw.clone(), format!("0{raw_num}"), format!("+{raw_num}")] {
            std::env::set_var(UNLOCK_CTRL_FD_VAR, &raw);
            std::env::set_var(UNLOCK_KEY_FD_VAR, &alt);
            assert!(
                matches!(adopt_mode(), Err(AdoptError::Conflicting(_))),
                "duplicate raw fd spelling {raw:?} vs {alt:?} must be refused"
            );
            assert!(std::env::var_os(UNLOCK_CTRL_FD_VAR).is_none());
            assert!(std::env::var_os(UNLOCK_KEY_FD_VAR).is_none());
        }
        // Confirm `shared` was never adopted or closed by the refused calls.
        assert!(rustix::io::fcntl_getfd(&shared).is_ok());

        // Conflicting shell + unlock vars rejected.
        let (_a, sa) = UnixStream::pair().unwrap();
        let (_b, sb) = UnixStream::pair().unwrap();
        std::env::set_var(SHELL_FD_VAR, sa.as_raw_fd().to_string());
        std::env::set_var(UNLOCK_CTRL_FD_VAR, sb.as_raw_fd().to_string());
        assert!(matches!(adopt_mode(), Err(AdoptError::Conflicting(_))));
    }

    #[test]
    fn a_closed_number_is_refused() {
        let (_ours, theirs) = UnixStream::pair().unwrap();
        let raw = theirs.as_raw_fd();
        drop(theirs);
        assert_eq!(refusal(&raw.to_string()), Err(AdoptError::NotOpen(raw)));
    }

    #[test]
    fn a_file_is_refused() {
        let raw = tempfile::tempfile().unwrap().into_raw_fd();
        assert_eq!(refusal(&raw.to_string()), Err(AdoptError::NotASocket(raw)));
    }

    #[test]
    fn a_datagram_socket_is_refused() {
        let (one, _two) = UnixDatagram::pair().unwrap();
        let raw = one.into_raw_fd();
        assert!(matches!(
            with_var(&raw.to_string()),
            Err(AdoptError::NotUnixStream(fd, _)) if fd == raw
        ));
    }

    #[test]
    fn garbage_and_stdio_are_refused() {
        assert!(matches!(with_var("twelve"), Err(AdoptError::NotANumber(_))));
        assert_eq!(refusal("2"), Err(AdoptError::Stdio(2)));
        assert!(matches!(with_var("-5"), Err(AdoptError::Stdio(-5))));
    }
}
