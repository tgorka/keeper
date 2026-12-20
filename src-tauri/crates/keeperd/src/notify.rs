//! Telling the service manager what `keeperd` is doing (KD/AD-12, story E03
//! S1, E03-REQ-03): the `sd_notify` protocol, one datagram per state to the
//! socket systemd names in `$NOTIFY_SOCKET` — a path, or `@name` in the
//! abstract namespace. A unit of `Type=notify` (`deploy/linux/keeperd.service`)
//! counts `keeperd` started only once `READY=1` arrives, and `keeperd` sends
//! it only after it holds the data directory's lock and `wire.sock` is bound.
//!
//! [`take`] reads `$NOTIFY_SOCKET` once, at the start of `main` while the
//! process has one thread, and removes it from the environment, so no child
//! `keeperd` starts (keeper's window, D2.3) inherits a socket that is not
//! its own. It is a client of that socket, never a listener:
//! `UnixDatagram::unbound`, non-blocking, and one `send_to`. With no
//! `$NOTIFY_SOCKET` (not started by systemd) it sends nothing, and off Linux
//! it is a no-op (macOS's LaunchAgent is story E03 S2's). A failed send is
//! logged and `keeperd` keeps serving: a service manager that does not hear
//! `READY=1` times the start out itself.

#![cfg_attr(not(any(target_os = "macos", target_os = "linux")), allow(dead_code))]

use std::ffi::OsString;

/// Where the service manager listens, as `$NOTIFY_SOCKET` named it.
pub struct Notifier {
    target: OsString,
}

/// Take `$NOTIFY_SOCKET` out of the environment: `None` when it is unset or
/// empty, or off Linux. Call it before any thread exists (`main`, before the
/// tokio runtime): it changes the process's environment.
pub fn take() -> Option<Notifier> {
    let target = std::env::var_os("NOTIFY_SOCKET")?;
    // Edition 2021: `remove_var` is safe to call; it is sound here because
    // no other thread exists yet to read the environment.
    std::env::remove_var("NOTIFY_SOCKET");
    if target.is_empty() || !cfg!(target_os = "linux") {
        return None;
    }
    Some(Notifier { target })
}

impl Notifier {
    /// Send `state` (`READY=1`, `STOPPING=1`, `STATUS=…`, newline-separated)
    /// to the service manager.
    pub fn notify(&self, state: &str) {
        if let Err(error) = send(&self.target, state) {
            tracing::warn!(
                target: "keeper::daemon",
                socket = %self.target.to_string_lossy(),
                %error,
                "keeperd could not tell the service manager its state"
            );
        }
    }
}

#[cfg(target_os = "linux")]
fn send(target: &std::ffi::OsStr, state: &str) -> std::io::Result<()> {
    use std::io::{Error, ErrorKind};
    use std::os::linux::net::SocketAddrExt as _;
    use std::os::unix::ffi::OsStrExt as _;
    use std::os::unix::net::{SocketAddr, UnixDatagram};

    let bytes = target.as_bytes();
    let socket = UnixDatagram::unbound()?;
    // A manager whose queue is full answers `WouldBlock` at once instead of
    // holding keeperd's start or stop.
    socket.set_nonblocking(true)?;
    let sent = if let Some(name) = bytes.strip_prefix(b"@") {
        if name.is_empty() {
            return Err(Error::new(
                ErrorKind::InvalidInput,
                "NOTIFY_SOCKET names an empty abstract address",
            ));
        }
        // The abstract namespace: systemd's own default for a user manager.
        let address = SocketAddr::from_abstract_name(name)?;
        socket.send_to_addr(state.as_bytes(), &address)?
    } else if bytes.first() == Some(&b'/') {
        socket.send_to(state.as_bytes(), std::path::Path::new(target))?
    } else {
        return Err(Error::new(
            ErrorKind::InvalidInput,
            "NOTIFY_SOCKET is neither an absolute path nor an @abstract name",
        ));
    };
    if sent == state.len() {
        Ok(())
    } else {
        Err(Error::new(
            ErrorKind::WriteZero,
            "the datagram was cut short",
        ))
    }
}

/// Off Linux nothing listens: [`take`] answers `None` there.
#[cfg(not(target_os = "linux"))]
fn send(target: &std::ffi::OsStr, state: &str) -> std::io::Result<()> {
    let _ = (target, state);
    Ok(())
}

#[cfg(test)]
#[cfg(target_os = "linux")]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    /// Review MED 6: taken once, gone from the environment, and a child
    /// spawned afterwards does not see it. (nextest runs each test in its
    /// own process, so changing the environment here touches no other test.)
    #[test]
    fn take_removes_notify_socket_so_a_child_does_not_inherit_it() {
        std::env::set_var("NOTIFY_SOCKET", "@keeperd-test-take");
        let notifier = take().expect("a target");
        assert_eq!(notifier.target, OsString::from("@keeperd-test-take"));
        assert!(std::env::var_os("NOTIFY_SOCKET").is_none());
        let child = std::process::Command::new("sh")
            .arg("-c")
            .arg("printf %s \"${NOTIFY_SOCKET-unset}\"")
            .output()
            .expect("sh runs");
        assert_eq!(String::from_utf8_lossy(&child.stdout), "unset");
        assert!(take().is_none(), "taken once");
    }

    #[test]
    fn an_empty_target_is_none() {
        std::env::set_var("NOTIFY_SOCKET", "");
        assert!(take().is_none());
        assert!(std::env::var_os("NOTIFY_SOCKET").is_none());
    }

    /// Review MED 6: `@` with no name is refused, never sent.
    #[test]
    fn an_empty_abstract_name_is_refused() {
        let error = send(std::ffi::OsStr::new("@"), "READY=1").unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput);
        let error = send(std::ffi::OsStr::new("relative"), "READY=1").unwrap_err();
        assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput);
    }

    /// A manager whose queue is full: the send answers at once
    /// (`WouldBlock`) instead of blocking keeperd.
    #[test]
    fn a_full_queue_does_not_block() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("notify.sock");
        let _listener = std::os::unix::net::UnixDatagram::bind(&path).unwrap();
        let target = path.as_os_str();
        let started = std::time::Instant::now();
        let mut refused = None;
        for _ in 0..100_000 {
            if let Err(error) = send(target, "STATUS=filling the queue") {
                refused = Some(error);
                break;
            }
        }
        let error = refused.expect("the queue fills");
        assert_eq!(error.kind(), std::io::ErrorKind::WouldBlock);
        assert!(started.elapsed() < std::time::Duration::from_secs(10));
    }
}
