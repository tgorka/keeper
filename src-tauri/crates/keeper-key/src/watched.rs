//! A descriptor of the kernel's that the runtime waits on.

use std::io;
use std::os::fd::OwnedFd;

use tokio::io::unix::AsyncFd;
use tokio::io::Interest;

/// Waits for `fd` to become readable. Inside a tokio runtime only.
///
/// tokio calls the safe constructor deprecated because a type may answer with a
/// descriptor that is closed, or with another one each time, and offers one that
/// is `unsafe` instead. An [`OwnedFd`] does neither: it owns its descriptor and
/// always names it. So the safe one is right here, and only here.
#[allow(deprecated)]
pub(crate) fn watched(fd: OwnedFd) -> io::Result<AsyncFd<OwnedFd>> {
    AsyncFd::with_interest(fd, Interest::READABLE)
}
