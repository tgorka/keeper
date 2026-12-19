//! `spawn-check`: a shell path that cannot be executed must make `spawn` fail, never
//! answer `Ok` (Neon re-review MED A).
//!
//! std's fork path (taken whenever a `pre_exec` hook exists) creates its
//! exec-error channel (a `SOCK_SEQPACKET` pair on Linux, a pipe elsewhere)
//! after the command is set up and reports a failed `exec` by writing errno +
//! `NOEX` on its write end. With fd 0 free (a daemon whose stdin was closed)
//! and fd 3 free, the channel takes fds 0 and 3, so its write end is fd 3 in
//! the child:
//!
//! - `fd_mappings` onto a fixed child fd 3 `dup2`s the pair end over it, the
//!   parent reads EOF and answers `Ok`, and the errno lands on the shell's
//!   pair: the hazard;
//! - `preserved_fds` only clears `FD_CLOEXEC` on the pair end's own number,
//!   which the command keeps open, so the channel can never take it: `Err`.

use std::io::Read as _;
use std::os::fd::{AsRawFd as _, OwnedFd};
use std::os::unix::net::UnixStream;
use std::process::{Command, ExitCode};
use std::time::Duration;

use command_fds::{CommandFdExt as _, FdMapping};

use crate::BoxError;

const MISSING: &str = "/nonexistent/keeper-spike-d21-shell";

/// Close stdin, as a daemon started with it closed would have it. std
/// reopens closed standard fds onto /dev/null at start, so the role closes
/// it itself.
#[allow(unsafe_code)]
fn close_stdin() {
    // SAFETY: no `OwnedFd`/`File` in this process owns fd 0; std's `Stdin`
    // refers to it by number only and is never read by this role, so closing
    // it invalidates no owner (a later read would answer EBADF).
    unsafe {
        libc::close(0);
    }
}

/// Lay the descriptor table out so the next two fds the process opens are 0
/// and 3, with the pair's two ends above them; return the pair.
fn layout() -> Result<(UnixStream, UnixStream), BoxError> {
    let low = std::fs::File::open("/dev/null")?;
    let filler = std::fs::File::open("/dev/null")?;
    let (ours, theirs) = UnixStream::pair()?;
    tracing::info!(
        low = low.as_raw_fd(),
        filler = filler.as_raw_fd(),
        ours = ours.as_raw_fd(),
        theirs = theirs.as_raw_fd(),
        "spawn-check: descriptor layout before freeing the two low slots"
    );
    if low.as_raw_fd() != 0 || filler.as_raw_fd() != 3 {
        return Err("spawn-check: fds 0 and 3 were not the lowest free".into());
    }
    drop(filler);
    drop(low);
    Ok((ours, theirs))
}

/// What the daemon end received on the pair within 200 ms.
fn leaked(ours: &mut UnixStream) -> String {
    let _ = ours.set_read_timeout(Some(Duration::from_millis(200)));
    let mut buf = [0u8; 64];
    match ours.read(&mut buf) {
        Ok(n) if n > 0 => format!("{:?}", &buf[..n]),
        _ => "nothing".to_owned(),
    }
}

fn verdict(
    how: &str,
    spawned: std::io::Result<std::process::Child>,
    ours: &mut UnixStream,
) -> bool {
    match spawned {
        Ok(mut child) => {
            let status = child.wait().ok();
            tracing::warn!(
                how,
                ?status,
                pair_received = %leaked(ours),
                "spawn-check: spawn answered Ok for a path that cannot be executed"
            );
            false
        }
        Err(error) => {
            tracing::info!(
                how,
                %error,
                pair_received = %leaked(ours),
                "spawn-check: spawn answered Err for a path that cannot be executed"
            );
            true
        }
    }
}

pub fn main() -> Result<ExitCode, BoxError> {
    close_stdin();
    // The earlier probe's way: a fixed child fd 3 (shown, not required).
    let (mut ours, theirs) = layout()?;
    let mut mapped = Command::new(MISSING);
    mapped
        .fd_mappings(vec![FdMapping {
            parent_fd: OwnedFd::from(theirs),
            child_fd: 3,
        }])
        .map_err(|_| "duplicate child fd")?;
    let fixed_ok = verdict("fd_mappings onto fd 3", mapped.spawn(), &mut ours);
    drop(mapped);
    drop(ours);

    // The daemon's way since this commit: the end keeps its own number.
    let (mut ours, theirs) = layout()?;
    let mut preserved = Command::new(MISSING);
    preserved.preserved_fds(vec![OwnedFd::from(theirs)]);
    let preserved_ok = verdict("preserved_fds", preserved.spawn(), &mut ours);
    tracing::info!(
        fixed_fd_3_answers_err = fixed_ok,
        preserved_answers_err = preserved_ok,
        "spawn-check.summary"
    );
    Ok(if preserved_ok {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}
