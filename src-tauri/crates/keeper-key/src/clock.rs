//! The clock the long limit runs on: it runs since the boot and counts sleep,
//! and nobody sets it. A timer of systemd's would stand still in sleep.

use std::io;
use std::os::fd::OwnedFd;

use keeper_vault::BootNs;
use rustix::io::Errno;
use rustix::time::{
    clock_gettime, timerfd_create, timerfd_settime, ClockId, Itimerspec, TimerfdClockId,
    TimerfdFlags, TimerfdTimerFlags, Timespec,
};
use tokio::io::unix::AsyncFd;

use crate::watched::watched;

const SECOND: u64 = 1_000_000_000;

/// `CLOCK_BOOTTIME`.
#[derive(Clone, Default)]
pub(crate) struct Clock {
    /// How far a test has moved it.
    #[cfg(test)]
    pub ahead: std::sync::Arc<std::sync::atomic::AtomicU64>,
}

impl Clock {
    pub fn now(&self) -> BootNs {
        let now = clock_gettime(ClockId::Boottime);
        // The clock begins at 0 with the boot.
        let seconds = u64::try_from(now.tv_sec).unwrap_or(0);
        let rest = u64::try_from(now.tv_nsec).unwrap_or(0);
        let now = seconds.saturating_mul(SECOND).saturating_add(rest);
        BootNs(now.saturating_add(self.moved()))
    }

    #[cfg(test)]
    fn moved(&self) -> u64 {
        self.ahead.load(std::sync::atomic::Ordering::SeqCst)
    }

    #[cfg(not(test))]
    fn moved(&self) -> u64 {
        0
    }

    pub fn timer(&self) -> io::Result<Timer> {
        let flags = TimerfdFlags::NONBLOCK | TimerfdFlags::CLOEXEC;
        let fd = timerfd_create(TimerfdClockId::Boottime, flags)?;
        Ok(Timer {
            fd: watched(fd)?,
            clock: self.clone(),
        })
    }
}

/// Rings at a moment of [`Clock`], also when it passed in sleep.
pub(crate) struct Timer {
    fd: AsyncFd<OwnedFd>,
    clock: Clock,
}

impl Timer {
    /// Rings at `at` from now on, or never.
    pub fn set(&self, at: Option<BootNs>) -> io::Result<()> {
        let none = Timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        let value = match at {
            None => none,
            Some(BootNs(at)) => {
                // 0 would turn it off instead of ringing at once.
                let at = at.saturating_sub(self.clock.moved()).max(1);
                Timespec {
                    tv_sec: i64::try_from(at / SECOND).unwrap_or(i64::MAX),
                    tv_nsec: (at % SECOND).try_into().unwrap_or(0),
                }
            }
        };
        let once = Itimerspec {
            it_interval: none,
            it_value: value,
        };
        timerfd_settime(&self.fd, TimerfdTimerFlags::ABSTIME, &once)?;
        Ok(())
    }

    /// Waits until it rings, once for each time it was set. Can be given up at
    /// any moment.
    pub async fn rings(&self) -> io::Result<()> {
        loop {
            let mut ready = self.fd.readable().await?;
            match rustix::io::read(&self.fd, &mut [0; 8]) {
                Ok(_) => return Ok(()),
                Err(Errno::AGAIN) => ready.clear_ready(),
                Err(Errno::INTR) => {}
                Err(error) => return Err(error.into()),
            }
        }
    }
}
