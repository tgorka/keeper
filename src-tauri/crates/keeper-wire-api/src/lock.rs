//! The data directory's lock (MA/AD-4 *the lock, step by step*; A-2, DR-3,
//! SR-4): `<data dir>/keeper.lock`, opened `O_NOFOLLOW` and close-on-exec,
//! mode 0600, taken exclusively without waiting. The kernel releases it when
//! the process dies, so it is never stale. Three cases besides taken: held by
//! another process, cannot be asked, and a data directory that is unsafe
//! (refused before the lock is asked for).

use std::fmt;
use std::fs::{File, OpenOptions, TryLockError};
use std::io;
use std::os::unix::fs::OpenOptionsExt as _;
use std::path::{Path, PathBuf};

use crate::place::{check_data_dir, PlaceError};

/// The lock file's name in the data directory.
pub const LOCK_FILE: &str = "keeper.lock";
/// The shell's lock file in daemon mode (KD/AD-4, story E02 S3): keeper's
/// window takes it before it opens the stores it still owns, while
/// `keeperd` holds [`LOCK_FILE`].
pub const SHELL_LOCK_FILE: &str = "shell.lock";
/// The lock file of the program that keeps the key (D-118, AD-12): one for
/// each data directory, whoever holds [`LOCK_FILE`].
pub const KEY_LOCK_FILE: &str = "key.lock";

/// Why the lock was not taken.
#[derive(Debug)]
pub enum LockError {
    /// The data directory failed its check; the lock was not asked for.
    Unsafe(PlaceError),
    /// Another process holds it. `holder` is what that process wrote for a
    /// person to read; it decides nothing.
    Held { path: PathBuf, holder: String },
    /// The lock cannot be asked for here (`ENOLCK`, a file system without
    /// locks): not "held". The app opens its data and the wire stays off.
    Unsupported { path: PathBuf, error: io::Error },
    /// The lock file could not be opened.
    Io { path: PathBuf, error: io::Error },
}

impl LockError {
    #[must_use]
    pub fn code(&self) -> &'static str {
        match self {
            Self::Unsafe(error) => error.code(),
            Self::Held { .. } => "data_dir_locked",
            Self::Unsupported { .. } => "lock_unsupported",
            Self::Io { .. } => "lock_io",
        }
    }
}

impl fmt::Display for LockError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Unsafe(error) => error.fmt(f),
            Self::Held { path, holder } => {
                let holder = if holder.is_empty() {
                    "another keeper process"
                } else {
                    holder.as_str()
                };
                write!(
                    f,
                    "data_dir_locked: {holder} is using {}; keeper opened nothing there",
                    path.parent().unwrap_or(path).display()
                )
            }
            Self::Unsupported { path, error } => write!(
                f,
                "lock_unsupported: {} cannot be locked here ({error}); keeper's wire stays off",
                path.display()
            ),
            Self::Io { path, error } => write!(f, "lock_io: {}: {error}", path.display()),
        }
    }
}

impl std::error::Error for LockError {}

/// The lock, held for as long as this value lives.
#[derive(Debug)]
pub struct DataLock {
    file: File,
    data_dir: PathBuf,
}

/// The one function that asks the kernel for the lock. A debug build can
/// inject "not supported" here (`KEEPER_TEST_LOCK_UNSUPPORTED=1`) to test the
/// third case; a release build has no such seam.
fn ask(file: &File) -> Result<(), TryLockError> {
    #[cfg(debug_assertions)]
    if std::env::var_os("KEEPER_TEST_LOCK_UNSUPPORTED").is_some() {
        return Err(TryLockError::Error(io::Error::from_raw_os_error(
            rustix::io::Errno::NOLCK.raw_os_error(),
        )));
    }
    file.try_lock()
}

/// Write `holder`'s line over `file` from offset 0, then cut the file to
/// it: the file is never empty while it is rewritten (a launcher reading an
/// empty holder could take it for nobody's; security re-check of HIGH 2).
/// A reader may meet the old line's tail after the new line, or the new
/// line cut at the old length, for a moment: readers take the first
/// complete line ([`read_holder`]).
fn write_holder(file: &File, holder: &str) -> io::Result<()> {
    use std::os::unix::fs::FileExt as _;
    let line = format!("{holder}\n");
    file.write_all_at(line.as_bytes(), 0)?;
    file.set_len(line.len() as u64)
}

/// The holder line of a lock someone else holds: its first complete line
/// (ended by `\n`). A holder may be writing it at that moment
/// ([`write_holder`]), and a read racing a write can see the line cut short
/// at the old length, or half new and half old, so a line is taken once two
/// reads agree on it, and after a few tries what is there is taken as it is.
/// Read only to choose a sentence; a read failure leaves it empty.
fn read_holder(file: &File) -> String {
    use std::os::unix::fs::FileExt as _;
    const TRIES: usize = 64;
    let mut buffer = [0_u8; 512];
    let mut last = String::new();
    for _ in 0..TRIES {
        let Ok(read) = file.read_at(&mut buffer, 0) else {
            return String::new();
        };
        let text = String::from_utf8_lossy(&buffer[..read]);
        let complete = text.split_once('\n');
        let line = complete.map_or(&*text, |(line, _)| line).trim();
        if complete.is_some() && line == last {
            return last;
        }
        line.clone_into(&mut last);
        std::thread::yield_now();
    }
    last
}

/// Under keeperd's start mutex only. Never create a file or rewrite the
/// holder. A missing file in a checked directory has no holder.
#[must_use]
pub fn shell_is_free(data_dir: &Path) -> bool {
    if check_data_dir(data_dir).is_err() {
        return false;
    }
    match OpenOptions::new()
        .read(true)
        .write(true)
        .custom_flags((rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK).bits() as i32)
        .open(data_dir.join(SHELL_LOCK_FILE))
    {
        Ok(file) => file.metadata().is_ok_and(|m| m.is_file()) && ask(&file).is_ok(),
        Err(error) => error.kind() == io::ErrorKind::NotFound,
    }
}

impl DataLock {
    /// Check the data directory, then take its lock without waiting. `holder`
    /// names this process for a person who finds the directory busy
    /// (e.g. `keeper-cli serve, pid 4242`).
    pub fn acquire(data_dir: &Path, holder: &str) -> Result<Self, LockError> {
        Self::acquire_file(data_dir, LOCK_FILE, holder)
    }

    /// [`DataLock::acquire`] of `<data dir>/shell.lock` ([`SHELL_LOCK_FILE`]):
    /// keeper's window in daemon mode, attached to `keeperd`, which holds
    /// `keeper.lock`. The same checks and the same answers.
    pub fn acquire_shell(data_dir: &Path, holder: &str) -> Result<Self, LockError> {
        Self::acquire_file(data_dir, SHELL_LOCK_FILE, holder)
    }

    /// [`DataLock::acquire`] of `<data dir>/key.lock` ([`KEY_LOCK_FILE`]): the
    /// program that keeps the key. The same checks and the same answers.
    pub fn acquire_key(data_dir: &Path, holder: &str) -> Result<Self, LockError> {
        Self::acquire_file(data_dir, KEY_LOCK_FILE, holder)
    }

    fn acquire_file(data_dir: &Path, name: &str, holder: &str) -> Result<Self, LockError> {
        check_data_dir(data_dir).map_err(LockError::Unsafe)?;
        let path = data_dir.join(name);
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .custom_flags(rustix::fs::OFlags::NOFOLLOW.bits() as i32)
            .open(&path)
            .map_err(|error| LockError::Io {
                path: path.clone(),
                error,
            })?;
        match ask(&file) {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => {
                return Err(LockError::Held {
                    holder: read_holder(&file),
                    path,
                });
            }
            Err(TryLockError::Error(error)) => return Err(LockError::Unsupported { path, error }),
        }
        // For a person to read, and for keeper's launcher to choose which
        // sentence it shows (`keeperd, pid N` or the app); it never grants
        // anything.
        let _ = write_holder(&file, holder);
        Ok(Self {
            file,
            data_dir: data_dir.to_path_buf(),
        })
    }

    /// Write `holder` as this lock's holder line, keeping the lock: a
    /// launcher that hands the lock it decided under to the app it becomes
    /// names the app from then on (the line is read only to choose a
    /// sentence).
    pub fn set_holder(&self, holder: &str) -> io::Result<()> {
        write_holder(&self.file, holder)
    }

    /// The directory this lock is for.
    #[must_use]
    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    /// The open lock file (kept open until this value drops).
    #[must_use]
    pub fn file(&self) -> &File {
        &self.file
    }

    /// [`DataLock::acquire`], asked again every [`RETRY_EVERY`] while another
    /// process holds the lock, for up to `wait` (the app: ten seconds, then it
    /// opens nothing and names the holder). Every other answer is returned at
    /// once.
    pub fn acquire_waiting(
        data_dir: &Path,
        holder: &str,
        wait: std::time::Duration,
    ) -> Result<Self, LockError> {
        let until = std::time::Instant::now() + wait;
        loop {
            match Self::acquire(data_dir, holder) {
                Err(LockError::Held { .. }) if std::time::Instant::now() < until => {
                    std::thread::sleep(RETRY_EVERY);
                }
                answer => return answer,
            }
        }
    }
}

/// What a process that opens the data directory may do, answered before it
/// opens anything there (the app's start; story 123.3, A-2, SR-4).
#[derive(Debug)]
pub enum Admission {
    /// The lock is this process's: open the data; the socket may serve.
    Held(DataLock),
    /// The lock cannot be asked for here: open the data, keep the socket
    /// off, and log the sentence once.
    Unsupported(String),
    /// Another process holds the lock, or the directory is unsafe: open no
    /// data, and show the sentence (it names the holder).
    Refused(String),
}

/// Ask for the data directory's lock as the app does at its start: create a
/// missing directory (0700), ask again for up to `wait` while another process
/// holds the lock, then answer. A lock file that cannot be opened counts as
/// a lock that cannot be asked for, so a broken lock file never keeps a
/// person out of their data.
#[must_use]
pub fn admit(data_dir: &Path, holder: &str, wait: std::time::Duration) -> Admission {
    use std::os::unix::fs::DirBuilderExt as _;

    if !data_dir.exists() {
        let _ = std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(data_dir);
    }
    match DataLock::acquire_waiting(data_dir, holder, wait) {
        Ok(lock) => Admission::Held(lock),
        Err(error @ (LockError::Unsupported { .. } | LockError::Io { .. })) => {
            Admission::Unsupported(error.to_string())
        }
        Err(error @ (LockError::Held { .. } | LockError::Unsafe(_))) => {
            Admission::Refused(error.to_string())
        }
    }
}

/// How often [`DataLock::acquire_waiting`] asks again.
pub const RETRY_EVERY: std::time::Duration = std::time::Duration::from_millis(200);
