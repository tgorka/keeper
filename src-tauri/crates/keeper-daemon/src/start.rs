//! `keeperd` starts keeper's window (KD/AD-7 as amended by the E02 S1
//! spike, story E02 S3; E02-REQ-14), on Linux and macOS (owner decision
//! 2026-12-19, answer "b": `command-fds` `preserved_fds` on both). On macOS
//! the executable is the bundle's own `Contents/MacOS/keeper`, beside
//! `keeperd`, exec'd directly: no LaunchServices, `open` or NSWorkspace.
//!
//! [`ShellStarter::start`] is the one spawn path that hands a child the
//! person's authority:
//!
//! 1. `UnixStream::pair()`: both ends close-on-exec in `keeperd`, for their
//!    whole life here. `FD_CLOEXEC` is never cleared in this process, so no
//!    spawn racing on another runtime thread inherits an end.
//! 2. The installed `keeper` beside `keeperd`'s own executable — never a
//!    path a caller names — with the shell's end passed at its own number
//!    through `command-fds`' `preserved_fds` (an `fcntl(F_SETFD, 0)` in the
//!    forked child's `pre_exec`, async-signal-safe), and that number in
//!    `KEEPER_SHELL_FD`. Never a `dup2` onto a fixed number, which can
//!    overwrite std's exec-error channel and turn a failed `exec` into `Ok`.
//! 3. A failed `exec` is the spawn's `Err`, and nothing is written on the
//!    pair. After the spawn, the parent's copy of the shell's end is read
//!    back close-on-exec (`/proc/self/fdinfo` on Linux; macOS has no such
//!    read without `unsafe`, so it logs none) and logged, then closed.
//!
//! The soundness boundary and the fork-safety invariant are recorded in
//! `docs/constraints-and-limitations.md` (`command-fds` 0.3.4): this is the
//! one spawn path of the shell, and its closure calls only `fcntl`.

use std::io::Write as _;
use std::os::fd::{AsRawFd as _, OwnedFd};
use std::path::PathBuf;

use command_fds::CommandFdExt as _;
use zeroize::Zeroizing;

/// The variable naming the shell's end of the pair.
pub const SHELL_FD_VAR: &str = "KEEPER_SHELL_FD";

/// The variable naming the read end of the one-shot key-bundle pipe handed to
/// `Mode::Shell` on a protected device (`E02-REQ-25`, `E02-REQ-26`).
pub const SHELL_KEY_FD_VAR: &str = "KEEPER_SHELL_KEY_FD";

/// The variable naming the unlock window's end of its JSON-lines control
/// socket pair with `keeperd` (carries zero key material).
pub const UNLOCK_CTRL_FD_VAR: &str = "KEEPER_UNLOCK_CTRL_FD";

/// The variable naming the lent `keeper-key` connection descriptor handed to
/// the unlock window (`AD-12`: `keeperd` connects and lends the fd; `K` travels
/// directly from the unlock window to `keeper-key`).
pub const UNLOCK_KEY_FD_VAR: &str = "KEEPER_UNLOCK_KEY_FD";

/// How keeperd's unit has glibc keep freed memory. Measured for keeperd alone,
/// so the window it starts has none of them.
pub(crate) const ALLOCATOR_VARS: [&str; 3] = [
    "MALLOC_ARENA_MAX",
    "MALLOC_MMAP_THRESHOLD_",
    "MALLOC_TRIM_THRESHOLD_",
];

/// A debug build's override of the shell's executable, for tests.
#[cfg(debug_assertions)]
pub const SHELL_BIN_VAR: &str = "KEEPER_SHELL_BIN";

/// The shell's executable's name beside `keeperd`.
const SHELL_NAME: &str = "keeper";

/// What a start handed back.
pub struct Started {
    /// The shell's process, for its reaper.
    pub child: tokio::process::Child,
    /// `keeperd`'s end of the pair.
    pub stream: tokio::net::UnixStream,
    /// Whether the parent's copy of the shell's end was still close-on-exec
    /// after the spawn (`None`: it could not be read).
    pub parent_cloexec: Option<bool>,
}

/// What starting the standalone unlock window handed back.
pub struct StartedUnlock {
    /// The unlock window's process, for its reaper.
    pub child: tokio::process::Child,
    /// `keeperd`'s end of the control socket pair (JSON lines, zero secrets).
    pub ctrl: tokio::net::UnixStream,
    /// Whether the parent's copy of the control end was still close-on-exec
    /// after the spawn (`None`: it could not be read).
    pub parent_cloexec: Option<bool>,
}

/// Starts keeper's window with one end of a socket pair.
#[derive(Clone, Debug)]
pub struct ShellStarter {
    exe: PathBuf,
    args: Vec<String>,
}

impl ShellStarter {
    /// The installed `keeper` beside `keeperd`'s own executable (a debug
    /// build may name another in `KEEPER_SHELL_BIN`, for tests).
    pub fn installed() -> std::io::Result<Self> {
        #[cfg(debug_assertions)]
        if let Some(bin) = std::env::var_os(SHELL_BIN_VAR) {
            return Ok(Self {
                exe: PathBuf::from(bin),
                args: Vec::new(),
            });
        }
        let own = std::env::current_exe()?;
        let dir = own.parent().ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::NotFound,
                "keeperd's executable has no directory",
            )
        })?;
        Ok(Self {
            exe: dir.join(SHELL_NAME),
            args: Vec::new(),
        })
    }

    /// A starter of `exe` with `args`: tests only.
    #[cfg(test)]
    pub(crate) fn command(exe: impl Into<PathBuf>, args: &[&str]) -> Self {
        Self {
            exe: exe.into(),
            args: args.iter().map(|a| (*a).to_owned()).collect(),
        }
    }

    /// The executable this starter runs.
    #[must_use]
    pub fn exe(&self) -> &std::path::Path {
        &self.exe
    }

    /// Start the shell with the pair's other end. Must run inside a tokio
    /// runtime. `Err`: the pair could not be made, or the shell could not
    /// be executed (nothing was written on the pair).
    pub fn start(&self) -> std::io::Result<Started> {
        self.start_with_key_bytes(None)
    }

    /// Start the shell with the pair's other end and, on a protected device,
    /// the read end of a one-shot close-on-exec pipe holding the opaque
    /// encoded derived-key bundle (`E02-REQ-25`, `E02-REQ-26`).
    pub fn start_with_key_bytes(
        &self,
        key_bytes: Option<Zeroizing<Vec<u8>>>,
    ) -> std::io::Result<Started> {
        let (ours, theirs) = std::os::unix::net::UnixStream::pair()?;
        let theirs = OwnedFd::from(theirs);
        let fd = theirs.as_raw_fd();
        let mut env_vars = vec![(SHELL_FD_VAR, fd.to_string())];
        let mut fds = vec![theirs];
        if let Some(bytes) = key_bytes {
            let (reader, mut writer) = std::io::pipe()?;
            writer.write_all(&bytes)?;
            drop(writer);
            drop(bytes);
            let key_fd = OwnedFd::from(reader);
            env_vars.push((SHELL_KEY_FD_VAR, key_fd.as_raw_fd().to_string()));
            fds.push(key_fd);
        }
        let (child, parent_cloexec) = self.spawn_with_fds(&env_vars, fds)?;
        let ours_cloexec = rustix::io::fcntl_getfd(&ours)
            .ok()
            .map(|flags| flags.contains(rustix::io::FdFlags::CLOEXEC));
        tracing::info!(
            target: "keeper::daemon",
            shell_pid = child.id(),
            fd,
            parent_cloexec = ?parent_cloexec,
            ours_cloexec = ?ours_cloexec,
            exe = %self.exe.display(),
            "keeperd started keeper's window with one end of a socket pair"
        );
        ours.set_nonblocking(true)?;
        let stream = tokio::net::UnixStream::from_std(ours)?;
        Ok(Started {
            child,
            stream,
            parent_cloexec,
        })
    }

    /// Start the standalone unlock window (`unlock_mode`) with its JSON-lines
    /// control socket pair and an optional lent connection to `keeper-key`.
    pub fn start_unlock(&self, key_fd: Option<OwnedFd>) -> std::io::Result<StartedUnlock> {
        let (ours, theirs) = std::os::unix::net::UnixStream::pair()?;
        let theirs = OwnedFd::from(theirs);
        let ctrl_fd = theirs.as_raw_fd();
        let mut env_vars = vec![(UNLOCK_CTRL_FD_VAR, ctrl_fd.to_string())];
        let mut fds = vec![theirs];
        if let Some(kfd) = key_fd {
            rustix::io::fcntl_setfd(&kfd, rustix::io::FdFlags::CLOEXEC)
                .map_err(std::io::Error::from)?;
            env_vars.push((UNLOCK_KEY_FD_VAR, kfd.as_raw_fd().to_string()));
            fds.push(kfd);
        }
        let (child, parent_cloexec) = self.spawn_with_fds(&env_vars, fds)?;
        tracing::info!(
            target: "keeper::daemon",
            unlock_pid = child.id(),
            fd = ctrl_fd,
            parent_cloexec = ?parent_cloexec,
            exe = %self.exe.display(),
            "keeperd started keeper's unlock window"
        );
        ours.set_nonblocking(true)?;
        let ctrl = tokio::net::UnixStream::from_std(ours)?;
        Ok(StartedUnlock {
            child,
            ctrl,
            parent_cloexec,
        })
    }

    /// The single fork-to-exec spawn path in `keeperd` and `keeper-daemon`.
    fn spawn_with_fds(
        &self,
        env_vars: &[(&str, String)],
        fds: Vec<OwnedFd>,
    ) -> std::io::Result<(tokio::process::Child, Option<bool>)> {
        let first_fd = fds.first().map(|fd| fd.as_raw_fd());
        let mut command = tokio::process::Command::new(&self.exe);
        command
            .args(&self.args)
            // keeperd's own readiness channel when a systemd unit runs it
            // (`Type=notify`, E03 S1): the window never speaks for keeperd.
            .env_remove("NOTIFY_SOCKET")
            // Strip any stale FD variables from the parent environment before
            // installing only the variables for this spawn.
            .env_remove(SHELL_FD_VAR)
            .env_remove(SHELL_KEY_FD_VAR)
            .env_remove(UNLOCK_CTRL_FD_VAR)
            .env_remove(UNLOCK_KEY_FD_VAR)
            .kill_on_drop(false);
        for ours in ALLOCATOR_VARS {
            command.env_remove(ours);
        }
        for (name, value) in env_vars {
            command.env(name, value);
        }
        command.preserved_fds(fds);
        let child = command.spawn()?;
        // The parent's copy, still owned by `command`, read back (never
        // assumed), then closed with it: `keeperd` keeps no copy.
        let parent_cloexec = first_fd.and_then(cloexec_of);
        drop(command);
        Ok((child, parent_cloexec))
    }
}

/// Whether this process's descriptor `fd` is close-on-exec, read from
/// `/proc/self/fdinfo/<fd>`'s `flags` (octal; `O_CLOEXEC` is `02000000`)
/// with no borrow of a descriptor this code does not own.
#[cfg(target_os = "linux")]
fn cloexec_of(fd: i32) -> Option<bool> {
    const O_CLOEXEC: u32 = 0o2_000_000;
    let info = std::fs::read_to_string(format!("/proc/self/fdinfo/{fd}")).ok()?;
    let flags = info
        .lines()
        .find_map(|line| line.strip_prefix("flags:"))
        .and_then(|value| u32::from_str_radix(value.trim(), 8).ok())?;
    Some(flags & O_CLOEXEC != 0)
}

/// macOS has no `/proc`, and reading another owner's descriptor flags would
/// need `unsafe`: not read.
#[cfg(not(target_os = "linux"))]
fn cloexec_of(_fd: i32) -> Option<bool> {
    None
}

/// Reap `child` in a task, logging how it ended; the task ends when the
/// window has exited (`Headless::stop` waits for it, story E03 S1).
pub fn reap(mut child: tokio::process::Child) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        match child.wait().await {
            Ok(status) => {
                tracing::info!(target: "keeper::daemon", %status, "keeper's window exited");
            }
            Err(error) => {
                tracing::warn!(target: "keeper::daemon", %error, "keeper's window could not be reaped");
            }
        }
    })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use std::time::Duration;

    use tokio::io::{AsyncBufReadExt as _, AsyncReadExt as _, BufReader};

    use super::*;

    /// A missing executable is the spawn's `Err`, and nothing reaches the
    /// pair (spike S2/S3 Decision: a failed exec never answers `Ok`).
    #[tokio::test]
    async fn a_missing_shell_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let starter = ShellStarter::command(dir.path().join("keeper"), &[]);
        let error = starter.start().err().expect("no shell to start");
        assert_eq!(error.kind(), std::io::ErrorKind::NotFound, "{error}");
    }

    /// An executable that is not one: `Err` too.
    #[tokio::test]
    async fn a_shell_that_cannot_run_is_an_error() {
        use std::os::unix::fs::PermissionsExt as _;
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("keeper");
        std::fs::write(&path, b"not a program").unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        assert!(ShellStarter::command(path, &[]).start().is_err());
    }

    // Both socket probes use Bash. Ubuntu's /bin/sh (dash) rejects a
    // redirection to a descriptor above 9, even when it is open.
    /// Security review MED 6: keeperd's `NOTIFY_SOCKET` (its unit's
    /// readiness channel) never reaches the window it starts.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_window_never_gets_keeperds_notify_socket() {
        std::env::set_var("NOTIFY_SOCKET", "/run/user/notify-test");
        let script = r#"echo "notify=${NOTIFY_SOCKET-unset}" >&"$KEEPER_SHELL_FD""#;
        let started = ShellStarter::command("bash", &["-c", script])
            .start()
            .expect("the shell starts");
        std::env::remove_var("NOTIFY_SOCKET");
        let mut lines = BufReader::new(started.stream).lines();
        let line = tokio::time::timeout(Duration::from_secs(5), lines.next_line())
            .await
            .expect("the child writes")
            .unwrap()
            .expect("a line");
        assert_eq!(line, "notify=unset");
        let mut child = started.child;
        let _ = child.wait().await;
    }

    /// What the unit tells glibc about keeperd's memory is not the window's.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_window_never_gets_keeperds_allocator_settings() {
        // Values no child of another test is hurt by.
        for name in ALLOCATOR_VARS {
            std::env::set_var(name, "1048576");
        }
        let script = r#"echo "${MALLOC_ARENA_MAX-no} ${MALLOC_MMAP_THRESHOLD_-no} ${MALLOC_TRIM_THRESHOLD_-no}" >&"$KEEPER_SHELL_FD""#;
        let started = ShellStarter::command("bash", &["-c", script])
            .start()
            .expect("the shell starts");
        for name in ALLOCATOR_VARS {
            std::env::remove_var(name);
        }
        let mut lines = BufReader::new(started.stream).lines();
        let line = tokio::time::timeout(Duration::from_secs(5), lines.next_line())
            .await
            .expect("the child writes")
            .unwrap()
            .expect("a line");
        assert_eq!(line, "no no no");
        let mut child = started.child;
        let _ = child.wait().await;
    }

    /// The child finds an open socket at the number `KEEPER_SHELL_FD` names
    /// and talks to `keeperd` over it; the parent's copy stayed close-on-
    /// exec; a sibling `keeperd` spawns afterwards holds neither end.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_child_holds_its_end_at_the_number_it_is_told() {
        // Exercise a multi-digit descriptor even on a quiet test runner.
        let _held = (0..10)
            .map(|_| std::fs::File::open("/dev/null").unwrap())
            .collect::<Vec<_>>();
        let script = r#"test -S "/dev/fd/$KEEPER_SHELL_FD" || exit 9; echo "ok $KEEPER_SHELL_FD" >&"$KEEPER_SHELL_FD"; exec sleep 5"#;
        let starter = ShellStarter::command("bash", &["-c", script]);
        let started = starter.start().expect("the shell starts");
        #[cfg(target_os = "linux")]
        assert_eq!(started.parent_cloexec, Some(true));
        let ours_inode = rustix::fs::fstat(&started.stream).unwrap().st_ino;
        let mut lines = BufReader::new(started.stream).lines();
        let line = tokio::time::timeout(Duration::from_secs(5), lines.next_line())
            .await
            .expect("the child writes")
            .unwrap()
            .expect("a line");
        let number: i32 = line.strip_prefix("ok ").unwrap().parse().unwrap();
        assert!(number >= 10, "{line}");

        // A sibling spawned now inherits neither end of the pair (Linux:
        // `/proc` names a socket's inode).
        #[cfg(target_os = "linux")]
        {
            let sibling = tokio::process::Command::new("/bin/sh")
                .args(["-c", "ls -l /proc/self/fd/ 2>/dev/null; env"])
                .output()
                .await
                .unwrap();
            let seen = String::from_utf8_lossy(&sibling.stdout);
            assert!(
                !seen.contains(&format!("socket:[{ours_inode}]")),
                "the sibling holds keeperd's end: {seen}"
            );
            assert!(!seen.contains(SHELL_FD_VAR), "{seen}");
        }
        #[cfg(not(target_os = "linux"))]
        let _ = ours_inode;

        let mut child = started.child;
        let _ = child.kill().await;
        // The pair ends with the shell: keeperd kept no copy of its end.
        let mut rest = Vec::new();
        let ended = tokio::time::timeout(
            Duration::from_secs(5),
            lines.into_inner().read_to_end(&mut rest),
        )
        .await;
        assert!(matches!(ended, Ok(Ok(_))), "the pair ends with the shell");
    }

    /// `start_with_key_bytes` passes the encoded key bundle over a close-on-exec
    /// pipe at `KEEPER_SHELL_KEY_FD` and closes the parent's write end so the
    /// child sees EOF immediately after the exact payload.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn start_with_key_bytes_delivers_pipe_payload_and_closes_write_end() {
        let script = r#"test -p "/dev/fd/$KEEPER_SHELL_KEY_FD" || exit 8; cat <&"$KEEPER_SHELL_KEY_FD" >&"$KEEPER_SHELL_FD""#;
        let starter = ShellStarter::command("bash", &["-c", script]);
        let payload = Zeroizing::new(b"opaque-bundle-payload".to_vec());
        let mut started = starter
            .start_with_key_bytes(Some(payload))
            .expect("the shell starts with key pipe");
        let mut got = Vec::new();
        tokio::time::timeout(Duration::from_secs(5), started.stream.read_to_end(&mut got))
            .await
            .expect("child responds")
            .unwrap();
        assert_eq!(got, b"opaque-bundle-payload");
        let status = started.child.wait().await.unwrap();
        assert!(status.success(), "{status}");
    }

    /// `start_unlock` delivers the control pair and optional lent key fd without
    /// setting `KEEPER_SHELL_FD`.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn start_unlock_delivers_ctrl_and_optional_key_fd() {
        let (_key_peer, key_end) = std::os::unix::net::UnixStream::pair().unwrap();
        let script = r#"test -z "${KEEPER_SHELL_FD-}" || exit 7; test -S "/dev/fd/$KEEPER_UNLOCK_CTRL_FD" || exit 8; test -S "/dev/fd/$KEEPER_UNLOCK_KEY_FD" || exit 9; echo "unlock-ok" >&"$KEEPER_UNLOCK_CTRL_FD""#;
        let starter = ShellStarter::command("bash", &["-c", script]);
        let mut started = starter
            .start_unlock(Some(OwnedFd::from(key_end)))
            .expect("unlock starts");
        let mut lines = BufReader::new(started.ctrl).lines();
        let line = tokio::time::timeout(Duration::from_secs(5), lines.next_line())
            .await
            .expect("unlock writes")
            .unwrap()
            .expect("line");
        assert_eq!(line, "unlock-ok");
        let status = started.child.wait().await.unwrap();
        assert!(status.success(), "{status}");
    }
}
