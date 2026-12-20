//! Telling the service manager what `keeperd` is doing (KD/AD-12, story E03
//! S1, E03-REQ-03): the `sd_notify` protocol, one datagram per state to the
//! socket systemd names in `$NOTIFY_SOCKET` — a path, or `@name` in the
//! abstract namespace. A unit of `Type=notify` (`deploy/linux/keeperd.service`)
//! counts `keeperd` started only once `READY=1` arrives, and `keeperd` sends
//! it only after it holds the data directory's lock and `wire.sock` is bound.
//!
//! It is a client of that socket, never a listener: `UnixDatagram::unbound`
//! and one `send_to`. With no `$NOTIFY_SOCKET` (not started by systemd) it
//! sends nothing, and off Linux it is a no-op (macOS's LaunchAgent is story
//! E03 S2's). A failed send is logged and `keeperd` keeps serving: a service
//! manager that does not hear `READY=1` times the start out itself.

/// Send `state` (`READY=1`, `STOPPING=1`, `STATUS=…`, newline-separated) to
/// the service manager, when one listens.
#[cfg(target_os = "linux")]
pub fn notify(state: &str) {
    let Some(target) = std::env::var_os("NOTIFY_SOCKET") else {
        return;
    };
    if let Err(error) = send(&target, state) {
        tracing::warn!(
            target: "keeper::daemon",
            socket = %target.to_string_lossy(),
            %error,
            "keeperd could not tell the service manager its state"
        );
    }
}

/// Off Linux nothing listens: a no-op.
#[cfg(not(target_os = "linux"))]
pub fn notify(state: &str) {
    let _ = state;
}

#[cfg(target_os = "linux")]
fn send(target: &std::ffi::OsStr, state: &str) -> std::io::Result<()> {
    use std::io::{Error, ErrorKind};
    use std::os::linux::net::SocketAddrExt as _;
    use std::os::unix::ffi::OsStrExt as _;
    use std::os::unix::net::{SocketAddr, UnixDatagram};

    let bytes = target.as_bytes();
    let socket = UnixDatagram::unbound()?;
    let sent = if let Some(name) = bytes.strip_prefix(b"@") {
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
