//! Whether any process still writes a session, asked of the kernel.
//!
//! Each session has a lock file in keeper's data directory. keeper locks it before the
//! recorder begins, and a recorder of its own process inherits a second descriptor of
//! that same lock ([`SessionLock::hand_over`]). So the lock is there until the last of
//! the two is gone, however each of them ends, and nothing of it can go stale: a sidecar
//! that outlives a killed keeper, and is still closing its files, keeps it.

use std::fs::{File, TryLockError};
use std::path::Path;

#[derive(Debug)]
pub struct SessionLock(File);

impl SessionLock {
    /// Lock `at`, a file for this session alone.
    pub fn take(at: &Path) -> std::io::Result<Self> {
        let file = File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(at)?;
        file.try_lock()?;
        Ok(Self(file))
    }

    /// Run `spawn`, which starts the recorder: the process it starts inherits the lock.
    /// Every descriptor of keeper's is closed in a child but this one, and this one only
    /// until `spawn` is over. Were another child started in that moment, it would keep the
    /// lock as well: the session is finished later then, and never too early.
    #[cfg(unix)]
    pub fn hand_over<T>(&self, spawn: impl FnOnce() -> T) -> std::io::Result<T> {
        // `dup` makes the one kind of descriptor that is not closed at `exec`.
        let inherited = rustix::io::dup(&self.0)?;
        let started = spawn();
        drop(inherited);
        Ok(started)
    }
}

/// Whether somebody still has the lock at `at`. No file is no proof of anything, as for a
/// session an older keeper made; one that cannot be asked counts as held.
pub fn is_held(at: &Path) -> bool {
    let file = match File::options().write(true).open(at) {
        Ok(file) => file,
        Err(error) => return error.kind() != std::io::ErrorKind::NotFound,
    };
    match file.try_lock() {
        // Let go of again with the file.
        Ok(()) => false,
        Err(TryLockError::WouldBlock | TryLockError::Error(_)) => true,
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use std::process::{Child, Command, Stdio};

    fn child(lock: &SessionLock, does: &str) -> Child {
        let spawn = || {
            Command::new("sh")
                .args(["-c", does])
                .stdin(Stdio::piped())
                .spawn()
        };
        lock.hand_over(spawn)
            .expect("handed over")
            .expect("started")
    }

    /// keeper is gone, and what it started goes on for a while: the lock says so until
    /// that ends as well, by itself or by a kill.
    #[test]
    fn a_lock_lives_as_long_as_the_last_who_has_it() {
        let place = tempfile::tempdir().expect("a place");
        let at = place.path().join("s.lock");
        assert!(!is_held(&at), "there is none");
        for kill in [false, true] {
            let lock = SessionLock::take(&at).expect("free");
            assert!(is_held(&at));
            // One that was started beside it keeps nothing.
            let mut other = Command::new("sleep").arg("30").spawn().expect("started");
            let mut writer = child(&lock, "read line");
            drop(lock);
            assert!(is_held(&at), "its child writes on");
            if kill {
                writer.kill().expect("killed");
            }
            drop(writer.stdin.take());
            writer.wait().expect("ended");
            assert!(!is_held(&at), "nobody is left");
            other.kill().expect("killed");
            other.wait().expect("ended");
        }
    }
}
