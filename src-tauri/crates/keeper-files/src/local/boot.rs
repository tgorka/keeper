//! Which run of the system this is, from its start to its stop.
//!
//! A program that ends takes nothing with it that it wrote: the system still
//! has it and puts it on the disk. A system that stops does not: what it had
//! not put there yet is gone. So what a store says of a file that is not proven to
//! be on the disk is asked again once in the next run of the system.
//!
//! Linux and a Mac have a name for each run. Elsewhere it is told by when the system
//! started, which a clock that is set a little moves a little, and a start by more.

use std::sync::LazyLock;

use keeper_folder::stability::FileSample;

/// How far apart two answers to when the system started may be, in seconds.
const ONE_START: u64 = 10;

/// This run, by the kernel's name for it or when it started.
static RUN: LazyLock<String> = LazyLock::new(|| kernels().unwrap_or_else(started));

/// Whether this is still the run that was once called `last`.
pub(super) fn is(last: &str) -> bool {
    let (run, at) = (run(), |run: &str| {
        run.strip_prefix("at:")?.parse::<i64>().ok()
    });
    let near = |(one, other): (i64, i64)| one.abs_diff(other) <= ONE_START;
    run == last || at(&run).zip(at(last)).is_some_and(near)
}

/// This run of the system.
pub(super) fn run() -> String {
    #[cfg(test)]
    if let Some(run) = seam::RUN.with(|run| run.borrow().clone()) {
        return run;
    }
    RUN.clone()
}

#[cfg(any(target_os = "linux", target_os = "android"))]
fn kernels() -> Option<String> {
    let id = std::fs::read_to_string("/proc/sys/kernel/random/boot_id").ok()?;
    let id = id.trim();
    (!id.is_empty()).then(|| id.to_owned())
}

#[cfg(target_os = "macos")]
fn kernels() -> Option<String> {
    let said = std::process::Command::new("/usr/sbin/sysctl")
        .args(["-n", "kern.bootsessionuuid"])
        .output()
        .ok()
        .filter(|said| said.status.success())?;
    let id = String::from_utf8(said.stdout).ok()?;
    let id = id.trim();
    (!id.is_empty()).then(|| id.to_owned())
}

#[cfg(not(any(target_os = "linux", target_os = "android", target_os = "macos")))]
fn kernels() -> Option<String> {
    None
}

fn started() -> String {
    let at = started_at().map(|ns| ns / 1_000_000_000);
    at.map_or_else(|| ulid::Ulid::new().to_string(), |at| format!("at:{at}"))
}

/// Whether what was last changed at `ns` was so before the system started, by a clock that
/// may have been set since.
pub(crate) fn before_start(ns: i128) -> bool {
    started_ns().is_some_and(|at| ns < at)
}

/// When this run of the system started, by a clock that can be believed.
pub(crate) struct Start(Option<i128>);

impl Start {
    /// `known` is the last time known from before the stop: a clock that has the system
    /// start before that is wrong, and nothing is concluded from it.
    pub(crate) fn after(known: Option<i128>) -> Self {
        let can_be = |at: &i128| known.is_some_and(|known| known < *at);
        Self(started_ns().filter(can_be))
    }

    /// Whether the file of `sample` was written since: then no stop took anything of it.
    pub(crate) fn is_before(&self, sample: &FileSample) -> bool {
        let now = std::time::UNIX_EPOCH.elapsed().unwrap_or_default();
        let now = i128::try_from(now.as_nanos()).unwrap_or_default();
        let since = |at: i128| (at..=now).contains(&sample.mtime_ns) && sample.ctime_ns >= at;
        self.0.is_some_and(since)
    }
}

fn started_ns() -> Option<i128> {
    #[cfg(test)]
    if let Some(at) = seam::STARTED.with(std::cell::Cell::get) {
        return Some(at);
    }
    started_at()
}

/// The time now less the time the system has run, asleep or awake, in nanoseconds; not
/// told everywhere.
fn started_at() -> Option<i128> {
    #[cfg(unix)]
    {
        use rustix::time::{clock_gettime, ClockId};
        #[cfg(any(target_os = "linux", target_os = "android"))]
        let runs = ClockId::Boottime;
        // Apple's goes on while the device sleeps.
        #[cfg(not(any(target_os = "linux", target_os = "android")))]
        let runs = ClockId::Monotonic;
        let ns = |clock| {
            let at = clock_gettime(clock);
            i128::from(at.tv_sec) * 1_000_000_000 + i128::from(at.tv_nsec)
        };
        Some(ns(ClockId::Realtime) - ns(runs))
    }
    #[cfg(not(unix))]
    None
}

/// Advance past any timestamp already assigned to a file on non-Linux systems so a
/// simulated boot boundary falls strictly between prior and subsequent writes.
#[cfg(test)]
fn portable_boot_boundary() -> i128 {
    let now_ns = || -> i128 {
        #[cfg(unix)]
        {
            use rustix::time::{clock_gettime, ClockId};
            let at = clock_gettime(ClockId::Realtime);
            i128::from(at.tv_sec) * 1_000_000_000 + i128::from(at.tv_nsec)
        }
        #[cfg(not(unix))]
        {
            let elapsed = std::time::UNIX_EPOCH.elapsed().unwrap_or_default();
            i128::try_from(elapsed.as_nanos()).unwrap_or_default()
        }
    };
    let before = now_ns();
    std::thread::sleep(std::time::Duration::from_millis(2));
    let mut at = now_ns();
    while at <= before {
        std::thread::yield_now();
        at = now_ns();
    }
    at
}

#[cfg(test)]
pub(crate) mod seam {
    use std::cell::{Cell, RefCell};

    thread_local! {
        /// The run of the system this thread's stores are opened in.
        pub(crate) static RUN: RefCell<Option<String>> = const { RefCell::new(None) };
        /// From when on a file counts as written lately.
        pub(crate) static LATELY: Cell<Option<i128>> = const { Cell::new(None) };
        /// How much higher the disks are numbered than at first: a start may give them others.
        pub(crate) static RENUMBERED: Cell<u64> = const { Cell::new(0) };
        /// When it started, in nanoseconds.
        pub(crate) static STARTED: Cell<Option<i128>> = const { Cell::new(None) };
    }

    /// The system stops and starts again: stores opened from here on are in
    /// its next run.
    pub(crate) fn next_run() {
        RUN.with(|run| *run.borrow_mut() = Some(ulid::Ulid::new().to_string()));
        RENUMBERED.with(|by| by.set(by.get() + 1_000));
        // By the clock files get their times from: what is written from now on has another.
        #[cfg(target_os = "linux")]
        let at = {
            use rustix::time::{clock_gettime, ClockId};
            let now = || {
                let at = clock_gettime(ClockId::RealtimeCoarse);
                i128::from(at.tv_sec) * 1_000_000_000 + i128::from(at.tv_nsec)
            };
            // Its last step may be a little behind what a file got, the one after is not.
            let mut at = now();
            for _ in 0..2 {
                let last = at;
                while at == last {
                    std::thread::yield_now();
                    at = now();
                }
            }
            at
        };
        #[cfg(not(target_os = "linux"))]
        let at = super::portable_boot_boundary();
        STARTED.with(|started| started.set(Some(at)));
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used)]
    use super::*;

    #[test]
    fn one_run_has_one_name_whoever_asks() {
        let here = run();
        assert_eq!(run(), here);
        assert_eq!(std::thread::spawn(run).join().expect("asked"), here);
        assert!(is(&here));
        seam::next_run();
        assert_ne!(run(), here);
        assert!(!is(&here));
    }

    #[test]
    fn a_clock_that_is_set_a_little_makes_no_new_run() {
        seam::RUN.with(|run| *run.borrow_mut() = Some("at:1000".to_owned()));
        assert!(is("at:1000") && is("at:993") && is("at:1010"));
        assert!(!is("at:1060") && !is("at:900") && !is("at:x") && !is("1000"));
        assert!(started().starts_with("at:"));
    }

    #[test]
    fn portable_boot_clock_separates_writes_before_and_after() {
        let before = std::time::UNIX_EPOCH.elapsed().unwrap_or_default();
        let before = i128::try_from(before.as_nanos()).unwrap_or_default();
        let boundary = portable_boot_boundary();
        assert!(boundary > before);
        seam::STARTED.with(|started| started.set(Some(boundary)));
        let start = Start::after(Some(before));
        let earlier = FileSample {
            size: 4,
            mtime_ns: before,
            ctime_ns: before,
            inode: 1,
        };
        assert!(!start.is_before(&earlier));
        let after = FileSample {
            size: 4,
            mtime_ns: boundary,
            ctime_ns: boundary,
            inode: 1,
        };
        assert!(start.is_before(&after));
    }
}
