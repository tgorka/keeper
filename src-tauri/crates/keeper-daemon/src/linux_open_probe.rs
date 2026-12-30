//! Linux open-file probe for remote deletes and drive release (Story 0.5, E00-REQ-11).
//!
//! Lives in the composition root, which keeper's window and `keeperd` share,
//! and wires into `keeper-files` through `keeper_files::local::Probes`
//! ([`crate::ports::probes`]) so business-logic crates (`keeper-folder`,
//! `keeper-files`, `keeper-core`, `keeper-cli`, and downstream `keeper-agentd`)
//! stay 100% `unsafe`-free and `libc`-free.
//!
//! On Linux local filesystems (`ext4`, `btrfs`, `xfs`, `tmpfs`), a process of
//! the same user carrying capabilities keeper lacks (such as `systemd --user`
//! or `gnome-keyring-daemon`) makes `/proc/<pid>/fd` return `EACCES`, forcing
//! the `/proc` walk to fail closed with `OpenFileState::Unknown`. Asking the
//! kernel directly via `fcntl(fd, F_SETLEASE, F_WRLCK)` answers definitively
//! whether any other open file description or memory mapping references the
//! inode without inspecting `/proc` at all. On filesystems or paths where
//! leases do not apply (FUSE, `gocryptfs`, NFS, non-owned files, symlinks,
//! non-regular files), every non-`EAGAIN` error falls back cleanly to
//! `keeper-folder`'s AD-125 `/proc` walk.
//!
//! Every C call is isolated in one of two narrow, function-level
//! `#[allow(unsafe_code)]` helpers documented under `## Audited unsafe FFI
//! inventory` in `docs/constraints-and-limitations.md`.

use std::fs::{self, OpenOptions};
use std::io;
use std::mem::zeroed;
use std::os::fd::{AsFd, AsRawFd, BorrowedFd};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;
use std::ptr;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};

use keeper_files::local::{
    proc_open_file_state, proc_snapshot_open_probe, OpenFileState, OpenProbe,
};

/// Result of attempting a kernel write lease (`F_SETLEASE(F_WRLCK)`) on a path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum LeaseOutcome {
    /// The kernel granted a write lease (and it was immediately released):
    /// no other descriptor or mapping references this inode.
    Closed,
    /// `F_SETLEASE(F_WRLCK)` returned `EAGAIN` / `EWOULDBLOCK`: another open
    /// file description or mapping references the same inode.
    Open,
    /// The path does not exist (`ENOENT`): fail closed under AD-125 without
    /// scanning `/proc` (matching `keeper-folder::platform` and
    /// `macos_open_probe.rs`).
    Unknown,
    /// Leases are unavailable or inapplicable here (symlink, non-regular file,
    /// FUSE/gocryptfs/NFS, non-owned file, container policy, or `SIGIO` setup
    /// failed): fall back to `keeper-folder`'s AD-125 `/proc` walk.
    Fallback,
}

static SIGIO_IGNORED: OnceLock<bool> = OnceLock::new();

#[allow(unsafe_code)]
fn ignore_sigio() -> io::Result<()> {
    // SAFETY: `libc::sigaction` is a plain C ABI struct on Linux whose fields
    // (including any architecture-specific padding) accept all-zeroes as a
    // valid initial bit pattern. We then set `sa_sigaction = SIG_IGN`,
    // `sa_flags = SA_RESTART`, and initialize `sa_mask` via `libc::sigemptyset`
    // on a valid mutable pointer to `sa.sa_mask`.
    //
    // Process-wide `SIGIO` audit (Story 0.5): scanning `src-tauri/` and linked
    // crates (`tokio`, `mio`, `notify`, `dbus`, `tao`, `wry`, `gio`, `glib`)
    // confirms nothing in `keeperd` or `keeper` installs a `SIGIO` handler or
    // uses `F_SETOWN` / `O_ASYNC`. Installing `SIG_IGN` with `SA_RESTART` once
    // before any `F_SETLEASE` prevents a concurrent opener breaking the lease
    // during the microsecond hold window from terminating the process via
    // `SIGIO`'s default disposition. Passing a valid `&sa` pointer and a null
    // `oldact` pointer satisfies Linux `sigaction(2)`.
    let mut sa: libc::sigaction = unsafe { zeroed() };
    sa.sa_sigaction = libc::SIG_IGN;
    sa.sa_flags = libc::SA_RESTART;
    if unsafe { libc::sigemptyset(ptr::from_mut(&mut sa.sa_mask)) } != 0 {
        return Err(io::Error::last_os_error());
    }
    if unsafe { libc::sigaction(libc::SIGIO, ptr::from_ref(&sa), ptr::null_mut()) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok(())
}

fn ensure_sigio_ignored() -> bool {
    *SIGIO_IGNORED.get_or_init(|| match ignore_sigio() {
        Ok(()) => true,
        Err(error) => {
            tracing::warn!(
                %error,
                "files: could not ignore SIGIO; disabling F_SETLEASE open-file probe and falling back to /proc"
            );
            false
        }
    })
}

#[allow(unsafe_code)]
fn probe_write_lease_fd(fd: BorrowedFd<'_>, while_held: impl FnOnce()) -> LeaseOutcome {
    struct LeaseGuard<'a>(BorrowedFd<'a>);

    impl Drop for LeaseGuard<'_> {
        fn drop(&mut self) {
            // SAFETY: `self.0` is a `BorrowedFd<'_>` borrowing an open
            // regular-file descriptor owned by the caller's `File`, which
            // strictly outlives this guard by Rust's borrow checker. Calling
            // `fcntl(fd, F_SETLEASE, F_UNLCK)` passes only integer arguments
            // (`c_long` matching glibc's variadic `va_arg` width) with no
            // pointers; retrying on `EINTR` ensures the lease is released
            // promptly before returning or unwinding.
            loop {
                let ret = unsafe {
                    libc::fcntl(
                        self.0.as_raw_fd(),
                        libc::F_SETLEASE,
                        libc::c_long::from(libc::F_UNLCK),
                    )
                };
                if ret == 0 {
                    break;
                }
                if io::Error::last_os_error().kind() != io::ErrorKind::Interrupted {
                    break;
                }
            }
        }
    }

    loop {
        // SAFETY: `fd` is a `BorrowedFd<'_>` referencing a valid, open
        // regular-file descriptor owned by the caller's `File` for the
        // duration of this call. The caller has already verified
        // `ensure_sigio_ignored()`, so a concurrent opener triggering a kernel
        // `SIGIO` lease break cannot terminate the process. `F_SETLEASE` takes
        // only integer arguments (`F_WRLCK`, passed as `c_long` to match
        // glibc's variadic `fcntl(2)` ABI). When the kernel returns `0`,
        // `LeaseGuard` releases the lease via `F_UNLCK` unconditionally on
        // return or unwind before `File` is dropped.
        let ret = unsafe {
            libc::fcntl(
                fd.as_raw_fd(),
                libc::F_SETLEASE,
                libc::c_long::from(libc::F_WRLCK),
            )
        };
        if ret == 0 {
            let guard = LeaseGuard(fd);
            while_held();
            drop(guard);
            return LeaseOutcome::Closed;
        }
        if ret != -1 {
            return LeaseOutcome::Fallback;
        }
        match io::Error::last_os_error().kind() {
            io::ErrorKind::Interrupted => continue,
            // On Linux both `EAGAIN` and `EWOULDBLOCK` map to `WouldBlock`.
            io::ErrorKind::WouldBlock => return LeaseOutcome::Open,
            // `EACCES`, `EPERM`, `EINVAL`, `EOPNOTSUPP`, `ENOSYS`, `EROFS`,
            // `EBADF`, or any unexpected errno: fall back safely to `/proc`.
            _ => return LeaseOutcome::Fallback,
        }
    }
}

/// Probes `path` using a transient kernel write lease (`F_SETLEASE(F_WRLCK)`).
pub(crate) fn probe_by_lease(path: &Path) -> LeaseOutcome {
    if !ensure_sigio_ignored() {
        return LeaseOutcome::Fallback;
    }
    // Check file type before calling `open(2)` so FIFOs, sockets, device nodes,
    // symlinks, and directories are never opened, and missing paths fail closed
    // (`Unknown`) under AD-125 without scanning `/proc`.
    match fs::symlink_metadata(path) {
        Ok(meta) => {
            if !meta.file_type().is_file() {
                return LeaseOutcome::Fallback;
            }
        }
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            return LeaseOutcome::Unknown;
        }
        Err(_) => return LeaseOutcome::Fallback,
    }
    let flags = libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK;
    let file = match OpenOptions::new().read(true).custom_flags(flags).open(path) {
        Ok(file) => file,
        Err(error) => {
            if error.raw_os_error() == Some(libc::ELOOP) {
                return LeaseOutcome::Fallback;
            }
            if error.kind() == io::ErrorKind::NotFound {
                return LeaseOutcome::Unknown;
            }
            return LeaseOutcome::Fallback;
        }
    };
    // Re-verify on the opened descriptor in case `path` was replaced between
    // `symlink_metadata` and `open` (TOCTOU).
    let Ok(meta) = file.metadata() else {
        return LeaseOutcome::Fallback;
    };
    if !meta.is_file() {
        return LeaseOutcome::Fallback;
    }
    probe_write_lease_fd(file.as_fd(), || {})
}

fn probe_open_file_state_with(
    path: &Path,
    lease: impl Fn(&Path) -> LeaseOutcome,
    fallback: impl Fn(&Path) -> OpenFileState,
) -> OpenFileState {
    match lease(path) {
        LeaseOutcome::Closed => OpenFileState::Closed,
        LeaseOutcome::Open => OpenFileState::Open,
        LeaseOutcome::Unknown => OpenFileState::Unknown,
        LeaseOutcome::Fallback => fallback(path),
    }
}

/// Single-file open-file probe on Linux: tries `F_SETLEASE(F_WRLCK)` first and
/// falls back to `keeper-folder`'s AD-125 `/proc` walk when leases do not apply.
pub(crate) fn probe_open_file_state(path: &Path) -> OpenFileState {
    probe_open_file_state_with(path, probe_by_lease, proc_open_file_state)
}

fn open_pass_with(
    lease: impl Fn(&Path) -> LeaseOutcome + Send + Sync + 'static,
    fallback_snapshot: impl Fn() -> OpenProbe + Send + Sync + 'static,
) -> OpenProbe {
    let proc_fallback: Mutex<Option<OpenProbe>> = Mutex::new(None);
    Arc::new(move |path: &Path| match lease(path) {
        LeaseOutcome::Closed => OpenFileState::Closed,
        LeaseOutcome::Open => OpenFileState::Open,
        LeaseOutcome::Unknown => OpenFileState::Unknown,
        LeaseOutcome::Fallback => {
            let probe = {
                let mut slot = proc_fallback.lock().unwrap_or_else(PoisonError::into_inner);
                Arc::clone(slot.get_or_insert_with(&fallback_snapshot))
            };
            probe(path)
        }
    })
}

/// Per-sweep open-file probe for `release()` on Linux behind
/// `keeper_files::local::Probes::open_pass`: checks `F_SETLEASE` first with
/// zero `/proc` I/O and lazily captures one `/proc` snapshot per sweep only if
/// a file returns [`LeaseOutcome::Fallback`].
pub(crate) fn open_pass() -> OpenProbe {
    open_pass_with(probe_by_lease, proc_snapshot_open_probe)
}

#[cfg(all(test, target_os = "linux"))]
mod linux_tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use std::fs::{self, File, OpenOptions};
    use std::io::Read;
    use std::os::fd::AsFd;
    use std::os::unix::fs::OpenOptionsExt;
    use std::path::Path;
    use std::process::{Command, Stdio};
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::{Arc, Barrier};
    use std::time::Duration;

    use keeper_files::local::OpenFileState;
    use tempfile::TempDir;

    use super::{
        ensure_sigio_ignored, open_pass, open_pass_with, probe_by_lease, probe_open_file_state,
        probe_open_file_state_with, probe_write_lease_fd, LeaseOutcome,
    };

    fn python3_available() -> bool {
        Command::new("python3")
            .arg("--version")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|status| status.success())
    }

    #[test]
    fn lease_probe_real_fs_closed_readers_writers_hardlink_missing_symlink_and_fifo() {
        let dir = TempDir::new().expect("temp dir");
        let target = dir.path().join("target.bin");
        let link = dir.path().join("target-link.bin");
        let twin = dir.path().join("twin.bin");
        let missing = dir.path().join("does-not-exist.bin");
        let subdir = dir.path().join("folder");
        let symlink = dir.path().join("symlink.bin");
        let fifo = dir.path().join("pipe.fifo");

        fs::write(&target, b"target payload").expect("write target");
        fs::hard_link(&target, &link).expect("hard link target");
        fs::write(&twin, b"twin payload").expect("write twin");
        fs::create_dir(&subdir).expect("create subdir");
        std::os::unix::fs::symlink(&target, &symlink).expect("create symlink");
        let mkfifo = Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .expect("run mkfifo");
        assert!(mkfifo.success(), "mkfifo failed: {mkfifo}");

        // Skip only if the test runner's temp filesystem itself refuses F_SETLEASE
        // (for instance a FUSE overlay), in which case fallback behavior is tested below.
        if probe_by_lease(&target) == LeaseOutcome::Fallback {
            return;
        }

        assert_eq!(probe_by_lease(&target), LeaseOutcome::Closed);
        assert_eq!(probe_by_lease(&link), LeaseOutcome::Closed);
        assert_eq!(probe_by_lease(&twin), LeaseOutcome::Closed);
        assert_eq!(probe_by_lease(&missing), LeaseOutcome::Unknown);
        assert_eq!(probe_open_file_state(&missing), OpenFileState::Unknown);
        assert_eq!(probe_open_file_state(&target), OpenFileState::Closed);

        // Symlinks, directories, and FIFOs are filtered before `open(2)`,
        // never claim Closed via F_SETLEASE, and never block.
        assert_eq!(probe_by_lease(&symlink), LeaseOutcome::Fallback);
        assert_eq!(probe_by_lease(&subdir), LeaseOutcome::Fallback);
        assert_eq!(probe_by_lease(&fifo), LeaseOutcome::Fallback);

        // Reader descriptor makes both the file and its hard link Open, while twin stays Closed.
        let reader = File::open(&target).expect("open reader");
        assert_eq!(probe_by_lease(&target), LeaseOutcome::Open);
        assert_eq!(probe_by_lease(&link), LeaseOutcome::Open);
        assert_eq!(probe_by_lease(&twin), LeaseOutcome::Closed);
        assert_eq!(probe_open_file_state(&target), OpenFileState::Open);
        assert_eq!(probe_open_file_state(&link), OpenFileState::Open);
        assert_eq!(probe_open_file_state(&twin), OpenFileState::Closed);
        let pass = open_pass();
        assert_eq!(pass(&target), OpenFileState::Open);
        assert_eq!(pass(&link), OpenFileState::Open);
        assert_eq!(pass(&twin), OpenFileState::Closed);
        drop(reader);

        assert_eq!(probe_by_lease(&target), LeaseOutcome::Closed);

        // Writer descriptor makes the file Open until closed.
        let writer = OpenOptions::new()
            .write(true)
            .open(&target)
            .expect("open writer");
        assert_eq!(probe_by_lease(&target), LeaseOutcome::Open);
        assert_eq!(probe_open_file_state(&target), OpenFileState::Open);
        drop(writer);
        assert_eq!(probe_by_lease(&target), LeaseOutcome::Closed);

        // Child process holding a descriptor makes the file Open until it exits.
        let mut child = Command::new("/bin/sh")
            .arg("-c")
            .arg("exec 3< \"$1\"; printf 'R'; read dummy || true")
            .arg("_")
            .arg(&target)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn child");
        let mut ready = [0_u8; 1];
        child
            .stdout
            .take()
            .expect("stdout")
            .read_exact(&mut ready)
            .expect("ready");
        assert_eq!(ready, *b"R");
        assert_eq!(probe_by_lease(&target), LeaseOutcome::Open);
        assert_eq!(probe_open_file_state(&target), OpenFileState::Open);
        drop(child.stdin.take());
        assert!(child.wait().expect("wait child").success());
        assert_eq!(probe_by_lease(&target), LeaseOutcome::Closed);
    }

    #[test]
    fn lease_probe_detects_mmap_after_close_and_ignores_inotify_watch() {
        if !python3_available() {
            return;
        }
        let dir = TempDir::new().expect("temp dir");
        let target = dir.path().join("mapped.bin");
        fs::write(&target, b"bytes mapped after close").expect("write target");
        if probe_by_lease(&target) == LeaseOutcome::Fallback {
            return;
        }

        // 1. A child process that maps the file and closes its fd still holds the inode open.
        let mut mapper = Command::new("python3")
            .arg("-c")
            .arg(
                "import mmap, os, sys; \
                 fd = os.open(sys.argv[1], os.O_RDONLY); \
                 m = mmap.mmap(fd, 0, access=mmap.ACCESS_READ); \
                 os.close(fd); \
                 sys.stdout.write('R'); sys.stdout.flush(); \
                 sys.stdin.read(1); \
                 m.close()",
            )
            .arg(&target)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn mmap child");
        let mut ready = [0_u8; 1];
        mapper
            .stdout
            .take()
            .expect("stdout")
            .read_exact(&mut ready)
            .expect("mmap ready");
        assert_eq!(ready, *b"R");
        assert_eq!(probe_by_lease(&target), LeaseOutcome::Open);
        drop(mapper.stdin.take());
        assert!(mapper.wait().expect("wait mapper").success());
        assert_eq!(probe_by_lease(&target), LeaseOutcome::Closed);

        // 2. An inotify watch on the file and its parent directory must NOT block a write lease.
        let mut watcher = Command::new("python3")
            .arg("-c")
            .arg(
                "import ctypes, os, sys; \
                 libc = ctypes.CDLL('libc.so.6', use_errno=True); \
                 ifd = libc.inotify_init1(0); \
                 assert ifd >= 0; \
                 assert libc.inotify_add_watch(ifd, os.fsencode(sys.argv[1]), 0x0fff) >= 0; \
                 assert libc.inotify_add_watch(ifd, os.fsencode(sys.argv[2]), 0x0fff) >= 0; \
                 sys.stdout.write('R'); sys.stdout.flush(); \
                 sys.stdin.read(1); \
                 os.close(ifd)",
            )
            .arg(dir.path())
            .arg(&target)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn inotify child");
        let mut watch_ready = [0_u8; 1];
        watcher
            .stdout
            .take()
            .expect("stdout")
            .read_exact(&mut watch_ready)
            .expect("inotify ready");
        assert_eq!(watch_ready, *b"R");
        assert_eq!(probe_by_lease(&target), LeaseOutcome::Closed);
        drop(watcher.stdin.take());
        assert!(watcher.wait().expect("wait watcher").success());
    }

    #[test]
    fn lease_probe_succeeds_under_blind_proc_and_skips_proc_snapshot() {
        let dir = TempDir::new().expect("temp dir");
        let target = dir.path().join("clean.txt");
        fs::write(&target, b"hello").expect("write target");
        if probe_by_lease(&target) == LeaseOutcome::Fallback {
            return;
        }

        // Single-file probe answers Closed without ever calling the blind `/proc` fallback.
        let single_fallbacks = AtomicUsize::new(0);
        let state = probe_open_file_state_with(&target, probe_by_lease, |_| {
            single_fallbacks.fetch_add(1, Ordering::SeqCst);
            OpenFileState::Unknown
        });
        assert_eq!(state, OpenFileState::Closed);
        assert_eq!(single_fallbacks.load(Ordering::SeqCst), 0);

        // Per-sweep `open_pass` answers Closed across repeated files with zero `/proc` snapshots.
        let snapshot_builds = Arc::new(AtomicUsize::new(0));
        let builds = Arc::clone(&snapshot_builds);
        let pass = open_pass_with(probe_by_lease, move || {
            builds.fetch_add(1, Ordering::SeqCst);
            Arc::new(|_: &Path| OpenFileState::Unknown)
        });
        assert_eq!(pass(&target), OpenFileState::Closed);
        let held = File::open(&target).expect("open target");
        assert_eq!(pass(&target), OpenFileState::Open);
        drop(held);
        assert_eq!(pass(&target), OpenFileState::Closed);
        assert_eq!(snapshot_builds.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn missing_path_fails_closed_as_unknown_without_proc_fallback() {
        let dir = TempDir::new().expect("temp dir");
        let missing = dir.path().join("does-not-exist.bin");

        assert_eq!(probe_by_lease(&missing), LeaseOutcome::Unknown);

        let single_fallbacks = AtomicUsize::new(0);
        let state = probe_open_file_state_with(&missing, probe_by_lease, |_| {
            single_fallbacks.fetch_add(1, Ordering::SeqCst);
            OpenFileState::Closed
        });
        assert_eq!(state, OpenFileState::Unknown);
        assert_eq!(single_fallbacks.load(Ordering::SeqCst), 0);

        let snapshot_builds = Arc::new(AtomicUsize::new(0));
        let builds = Arc::clone(&snapshot_builds);
        let pass = open_pass_with(probe_by_lease, move || {
            builds.fetch_add(1, Ordering::SeqCst);
            Arc::new(|_: &Path| OpenFileState::Closed)
        });
        assert_eq!(pass(&missing), OpenFileState::Unknown);
        assert_eq!(snapshot_builds.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn fallback_lazily_builds_proc_snapshot_once_per_sweep_and_never_claims_closed_blindly() {
        let dir = TempDir::new().expect("temp dir");
        let a = dir.path().join("a.txt");
        let b = dir.path().join("b.txt");
        fs::write(&a, b"a").expect("write a");
        fs::write(&b, b"b").expect("write b");

        let single =
            probe_open_file_state_with(&a, |_| LeaseOutcome::Fallback, |_| OpenFileState::Unknown);
        assert_eq!(single, OpenFileState::Unknown);

        let snapshot_builds = Arc::new(AtomicUsize::new(0));
        let builds = Arc::clone(&snapshot_builds);
        let open_target = a.clone();
        let pass = open_pass_with(
            |_| LeaseOutcome::Fallback,
            move || {
                builds.fetch_add(1, Ordering::SeqCst);
                let open_target = open_target.clone();
                Arc::new(move |path: &Path| {
                    if path == open_target {
                        OpenFileState::Open
                    } else {
                        OpenFileState::Unknown
                    }
                })
            },
        );
        assert_eq!(pass(&a), OpenFileState::Open);
        assert_eq!(pass(&b), OpenFileState::Unknown);
        assert_eq!(pass(&a), OpenFileState::Open);
        assert_eq!(
            snapshot_builds.load(Ordering::SeqCst),
            1,
            "fallback snapshot must be built lazily once per sweep"
        );
    }

    #[test]
    fn non_owned_regular_file_and_unsupported_fd_fall_back_to_proc() {
        use std::os::unix::fs::MetadataExt as _;

        // 1. Real kernel `EINVAL` inside `probe_write_lease_fd`: a directory
        // descriptor always fails `F_SETLEASE(F_WRLCK)` with `EINVAL` (even as
        // root) and must return `Fallback`, never `Closed`.
        let dir = TempDir::new().expect("temp dir");
        assert!(ensure_sigio_ignored());
        let dir_fd = File::open(dir.path()).expect("open temp dir");
        assert_eq!(
            probe_write_lease_fd(dir_fd.as_fd(), || {}),
            LeaseOutcome::Fallback
        );
        drop(dir_fd);

        // 2. Real kernel `EACCES` through `probe_by_lease`: a readable regular file
        // owned by another UID (such as `/etc/hosts` when running unprivileged)
        // passes `symlink_metadata`, `open`, and `is_file`, fails `F_SETLEASE` with
        // `EACCES`, returns `Fallback`, and delegates to `/proc` instead of
        // claiming `Closed`.
        let own_uid = fs::metadata(dir.path()).expect("dir meta").uid();
        let hosts = Path::new("/etc/hosts");
        if let Ok(meta) = fs::symlink_metadata(hosts) {
            if meta.file_type().is_file() && meta.uid() != own_uid && File::open(hosts).is_ok() {
                assert_eq!(probe_by_lease(hosts), LeaseOutcome::Fallback);
                let fallbacks = AtomicUsize::new(0);
                let state = probe_open_file_state_with(hosts, probe_by_lease, |_| {
                    fallbacks.fetch_add(1, Ordering::SeqCst);
                    OpenFileState::Unknown
                });
                assert_eq!(state, OpenFileState::Unknown);
                assert_eq!(fallbacks.load(Ordering::SeqCst), 1);
            }
        }
    }

    #[test]
    fn sigio_ignored_under_concurrent_open() {
        let dir = TempDir::new().expect("temp dir");
        let target = dir.path().join("concurrent.bin");
        fs::write(&target, b"lease break test").expect("write target");
        if probe_by_lease(&target) == LeaseOutcome::Fallback {
            return;
        }
        assert!(ensure_sigio_ignored());

        for _ in 0..8 {
            let start = Arc::new(Barrier::new(2));
            let opener_start = Arc::clone(&start);
            let opener_path = target.clone();
            let opener = std::thread::spawn(move || {
                opener_start.wait();
                // Entering `open()` while the lease is held triggers a real
                // kernel `SIGIO` lease break and blocks until `LeaseGuard`
                // releases `F_UNLCK`.
                let opened = File::open(&opener_path).expect("concurrent open succeeds");
                drop(opened);
            });

            let flags = libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK;
            let file = OpenOptions::new()
                .read(true)
                .custom_flags(flags)
                .open(&target)
                .expect("open for lease");
            let outcome = probe_write_lease_fd(file.as_fd(), || {
                start.wait();
                std::thread::sleep(Duration::from_millis(25));
            });
            drop(file);
            assert_eq!(outcome, LeaseOutcome::Closed);
            opener.join().expect("opener thread finished");
        }
    }

    #[test]
    fn take_remote_delete_and_release_succeed_with_lease_probe_under_blind_proc() {
        use std::sync::atomic::AtomicI64;

        use keeper_accounts_api::Role;
        use keeper_files::local::{Probes, DEFAULT_RELEASE_TTL_MS};
        use keeper_files::writeback::WriteBack;
        use keeper_files::{Files, Layout, Target};
        use keeper_files_api::local::Trigger;
        use keeper_ports::transfer::ScopedFileTransfer;
        use keeper_ports::{Replica as _, StoreSlot};
        use keeper_replica::transfer::{
            announced_store, HttpGrants, StoreTransfer, TransferConfig,
        };
        use keeper_testkit::files::{FilesReplica, FilesServer};
        use keeper_testkit::store::StandIn;

        const DOMAIN: &str = "alpha";
        const DRIVE: &str = "notes";

        let probe_check = TempDir::new().expect("probe check dir");
        let canary = probe_check.path().join("canary.txt");
        fs::write(&canary, b"canary").expect("write canary");
        if probe_by_lease(&canary) == LeaseOutcome::Fallback {
            return;
        }

        let store = Arc::new(StandIn::start(DOMAIN));
        let server = FilesServer::new(DOMAIN);
        let named = Arc::clone(&store);
        server.set_objects(move |cid| named.prepare_naming(cid));
        let root = server.create_drive("owner", DRIVE);
        let del_bytes = b"file deleted elsewhere";
        let rel_bytes = b"file to release via open_pass";
        let del_cid = store.seed(del_bytes);
        let rel_cid = store.seed(rel_bytes);
        let del_id = server.create_file(
            "owner",
            &root,
            "gone.md",
            &del_cid,
            u64::try_from(del_bytes.len()).expect("len"),
        );
        let _rel_id = server.create_file(
            "owner",
            &root,
            "release.md",
            &rel_cid,
            u64::try_from(rel_bytes.len()).expect("len"),
        );

        let replica = FilesReplica::new(Arc::clone(&server), "ana", "ana.1", Role::Editor);
        for unit in keeper_files::units(DOMAIN, "ana", "ana.1") {
            replica.subscribe(unit).expect("subscribe");
        }
        replica.pull();

        let state = TempDir::new().expect("state");
        let folder = TempDir::new().expect("folder");
        let wait = Duration::from_secs(5);
        let slot = StoreSlot::default();
        slot.set(announced_store(&store.server_url(), DOMAIN, store.token(), wait).expect("store"));
        let base = store.base_url();
        let grants = HttpGrants::new(&base, store.token(), wait).expect("grants");
        let transfer: Arc<dyn ScopedFileTransfer> = Arc::new(
            StoreTransfer::new(
                Arc::new(grants),
                &base,
                slot,
                TransferConfig::contract(state.path().join("plans")),
            )
            .expect("transfer"),
        );

        let now = Arc::new(AtomicI64::new(1_800_000_000_000));
        let clock_now = Arc::clone(&now);
        let proc_fallbacks = Arc::new(AtomicUsize::new(0));
        let single_fallbacks = Arc::clone(&proc_fallbacks);
        let pass_fallbacks = Arc::clone(&proc_fallbacks);

        let files = Files::new(
            "http://stand-in",
            replica.source(DOMAIN),
            Some(transfer),
            &Layout::under(state.path()),
        )
        .expect("files")
        .with_probes(Probes {
            clock: Arc::new(move || clock_now.load(Ordering::SeqCst)),
            open: Arc::new(move |path: &Path| {
                probe_open_file_state_with(path, probe_by_lease, |_| {
                    single_fallbacks.fetch_add(1, Ordering::SeqCst);
                    OpenFileState::Unknown
                })
            }),
            open_pass: Some(Arc::new(move || {
                let pass_fallbacks = Arc::clone(&pass_fallbacks);
                open_pass_with(probe_by_lease, move || {
                    pass_fallbacks.fetch_add(1, Ordering::SeqCst);
                    Arc::new(|_: &Path| OpenFileState::Unknown)
                })
            })),
            ..Probes::default()
        });
        files.subscribe_drives().expect("drives");
        replica.pull();
        files.set_folder(DRIVE, folder.path()).expect("folder");

        // Materialize both files onto disk.
        files
            .materialize(
                &Target::Path {
                    drive: DRIVE.to_owned(),
                    path: "gone.md".to_owned(),
                },
                &mut |_| {},
            )
            .expect("materialize gone.md");
        files
            .materialize(
                &Target::Path {
                    drive: DRIVE.to_owned(),
                    path: "release.md".to_owned(),
                },
                &mut |_| {},
            )
            .expect("materialize release.md");
        assert!(folder.path().join("gone.md").exists());
        assert!(folder.path().join("release.md").exists());

        // First write-back pass records `seen` rows before the remote delete.
        let mut wb = WriteBack::new().without_watcher();
        let _ = files.write_back(&mut wb).expect("initial write_back");

        // Delete `gone.md` remotely, pull, and run write-back: F_SETLEASE proves
        // it is Closed and removes it despite the blind `/proc` fallback.
        server.delete_entry("owner", &del_id);
        replica.pull();
        let wb_report = files.write_back(&mut wb).expect("write_back");
        assert!(
            !folder.path().join("gone.md").exists(),
            "remote delete must remove file via F_SETLEASE under blind /proc"
        );
        assert!(
            wb_report
                .drive(DRIVE)
                .is_none_or(|drive| drive.problems.is_empty()),
            "no OpenUnknown problem should remain"
        );

        // Advance past release TTL and run `release` (`open_pass`): F_SETLEASE
        // releases `release.md` cleanly with zero `/proc` fallback calls.
        now.fetch_add(
            i64::try_from(DEFAULT_RELEASE_TTL_MS).expect("ttl") + 10_000,
            Ordering::SeqCst,
        );
        let released = files.release(Trigger::Request).expect("release");
        assert!(
            !folder.path().join("release.md").exists(),
            "release_drive must release file via F_SETLEASE open_pass under blind /proc"
        );
        assert!(
            released.iter().all(|r| r.refused.is_empty()),
            "no OpenUnknown refusals expected: {released:?}"
        );
        assert_eq!(
            proc_fallbacks.load(Ordering::SeqCst),
            0,
            "F_SETLEASE handled both remote delete and release sweep without touching /proc"
        );
    }
}
