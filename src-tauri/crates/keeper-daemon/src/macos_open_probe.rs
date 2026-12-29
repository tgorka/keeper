//! macOS open-file probe for drive release (story 119.1, decision 2 (R2), D-42).
//!
//! Lives in the composition root, which keeper's window and `keeperd` share,
//! and wires into `keeper-files` through `keeper_files::local::Probes`
//! ([`crate::ports::probes`]) so business-logic crates (`keeper-folder`,
//! `keeper-files`, `keeper-core`, `keeper-cli`) stay 100% `unsafe`-free.
//!
//! Every C call is isolated in its own narrow, function-level
//! `#[allow(unsafe_code)]` helper documented under `## Audited unsafe FFI
//! inventory` in `docs/constraints-and-limitations.md`.

use std::collections::HashSet;
use std::ffi::c_void;
use std::mem::{size_of, zeroed};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::Path;
use std::ptr;
use std::sync::Arc;

use keeper_files::local::{dev_ino_matches_u32, dev_u32, OpenFileState, OpenProbe};

/// XNU `PROC_ALL_PIDS` (`<sys/proc_info.h>`): enumerate all process IDs.
const PROC_ALL_PIDS: u32 = 1;
/// XNU `PROC_PIDFDVNODEINFO` (`<sys/proc_info.h>`): vnode stat for one fd.
const PROC_PIDFDVNODEINFO: libc::c_int = 1;
/// XNU `PROC_PIDT_SHORTBSDINFO` (`<sys/proc_info.h>`): 64-byte short BSD info.
const PROC_PIDT_SHORTBSDINFO: libc::c_int = 13;
/// Expected byte size of [`ProcBsdShortInfo`].
const PROC_BSD_SHORT_INFO_SIZE: libc::c_int = 64;
/// `PROX_FDTYPE_VNODE` as `u32` to match `libc::proc_fdinfo::proc_fdtype`.
const PROX_FDTYPE_VNODE_U32: u32 = 1;
const _: () = assert!(libc::PROX_FDTYPE_VNODE == 1);

/// Number of buffer-growth attempts before failing closed on truncation.
const MAX_GROW_ATTEMPTS: u32 = 4;
/// Extra PID slots reserved above the size probe on attempt 0.
const PID_LIST_HEADROOM: usize = 64;
/// Upper bound on PID buffer entries (4 MiB) to prevent runaway allocation.
const MAX_PIDS: usize = 1_048_576;
/// Extra fd slots reserved above the size probe on attempt 0.
const FD_LIST_HEADROOM: usize = 32;

/// XNU `struct proc_fileinfo` (`<sys/proc_info.h>`), absent from `libc 0.2.186`.
#[repr(C)]
#[allow(dead_code)]
struct ProcFileInfo {
    fi_openflags: u32,
    fi_status: u32,
    fi_offset: libc::off_t,
    fi_type: i32,
    fi_guardflags: u32,
}
const _: () = assert!(size_of::<ProcFileInfo>() == 24);

/// XNU `struct vnode_fdinfo` (`<sys/proc_info.h>`), absent from `libc 0.2.186`.
#[repr(C)]
#[allow(dead_code)]
struct VnodeFdInfo {
    pfi: ProcFileInfo,
    pvi: libc::vnode_info,
}
const _: () = assert!(size_of::<VnodeFdInfo>() == 24 + size_of::<libc::vnode_info>());

/// XNU `struct proc_bsdshortinfo` (`<sys/proc_info.h>`), absent from `libc 0.2.186`.
#[repr(C)]
#[allow(dead_code)]
struct ProcBsdShortInfo {
    pbsi_pid: u32,
    pbsi_ppid: u32,
    pbsi_pgid: u32,
    pbsi_status: u32,
    pbsi_comm: [u8; 16],
    pbsi_flags: u32,
    pbsi_uid: libc::uid_t,
    pbsi_gid: libc::gid_t,
    pbsi_ruid: libc::uid_t,
    pbsi_rgid: libc::gid_t,
    pbsi_svuid: libc::uid_t,
    pbsi_svgid: libc::gid_t,
    pbsi_rfu: u32,
}
const _: () = assert!(size_of::<ProcBsdShortInfo>() == 64);
const _: () = assert!(std::mem::offset_of!(ProcBsdShortInfo, pbsi_uid) == 36);

#[allow(unsafe_code)]
fn clear_errno() {
    // SAFETY: `libc::__error()` returns a valid, aligned pointer to this
    // thread's `errno` storage on Darwin; writing `0` has no aliasing hazard.
    unsafe {
        *libc::__error() = 0;
    }
}

#[allow(unsafe_code)]
fn last_errno() -> libc::c_int {
    // SAFETY: `libc::__error()` returns a valid, aligned pointer to this
    // thread's `errno` storage on Darwin.
    unsafe { *libc::__error() }
}

#[allow(unsafe_code)]
fn current_euid() -> libc::uid_t {
    // SAFETY: `libc::geteuid()` takes no pointers and returns this process's
    // effective UID.
    unsafe { libc::geteuid() }
}

#[allow(unsafe_code)]
fn proc_list_all_pids(buf: Option<&mut [libc::pid_t]>) -> Option<libc::c_int> {
    let (ptr, bytes) = match buf {
        None => (ptr::null_mut(), 0),
        Some(slice) => {
            let byte_len = slice.len().checked_mul(size_of::<libc::pid_t>())?;
            let bytes = libc::c_int::try_from(byte_len).ok()?;
            (slice.as_mut_ptr().cast::<c_void>(), bytes)
        }
    };
    clear_errno();
    // SAFETY: Either `ptr` is null with `bytes == 0` (the documented XNU size
    // probe for `proc_listpids`), or `ptr` points to `bytes` writable bytes of
    // a live `pid_t` slice. `libc::proc_listpids` writes at most `bytes` bytes.
    Some(unsafe { libc::proc_listpids(PROC_ALL_PIDS, 0, ptr, bytes) })
}

#[allow(unsafe_code)]
fn proc_short_bsd_uid(pid: libc::pid_t) -> (libc::c_int, libc::uid_t) {
    // SAFETY: `ProcBsdShortInfo` is `#[repr(C)]` composed solely of integer
    // primitives and a byte array, so all-zeroes is a valid bit pattern.
    let mut info: ProcBsdShortInfo = unsafe { zeroed() };
    clear_errno();
    // SAFETY: `&mut info` points to `PROC_BSD_SHORT_INFO_SIZE` (64) writable
    // bytes matching `size_of::<ProcBsdShortInfo>()` (asserted at compile time)
    // for `libc::proc_pidinfo(..., PROC_PIDT_SHORTBSDINFO, ...)`.
    let got = unsafe {
        libc::proc_pidinfo(
            pid,
            PROC_PIDT_SHORTBSDINFO,
            0,
            ptr::from_mut(&mut info).cast::<c_void>(),
            PROC_BSD_SHORT_INFO_SIZE,
        )
    };
    (got, info.pbsi_uid)
}

#[allow(unsafe_code)]
fn proc_list_fds_size(pid: libc::pid_t) -> libc::c_int {
    clear_errno();
    // SAFETY: Passing a null buffer with `buffersize == 0` is the documented
    // Darwin size probe for `libc::proc_pidinfo(..., PROC_PIDLISTFDS, ...)`.
    unsafe { libc::proc_pidinfo(pid, libc::PROC_PIDLISTFDS, 0, ptr::null_mut(), 0) }
}

#[allow(unsafe_code)]
fn proc_list_fds_fill(
    pid: libc::pid_t,
    cap: usize,
) -> Option<(libc::c_int, Vec<libc::proc_fdinfo>)> {
    let byte_len = cap.checked_mul(size_of::<libc::proc_fdinfo>())?;
    let buf_bytes = libc::c_int::try_from(byte_len).ok()?;
    // SAFETY: `libc::proc_fdinfo` is a plain `#[repr(C)]` struct of two integer
    // fields (`proc_fd: i32`, `proc_fdtype: u32`), so all-zeroes is valid.
    let zero_fd: libc::proc_fdinfo = unsafe { zeroed() };
    let mut fds = vec![zero_fd; cap];
    clear_errno();
    // SAFETY: `fds` holds `cap` elements whose exact byte size is `buf_bytes`,
    // so `fds.as_mut_ptr()` points to `buf_bytes` writable bytes for
    // `libc::proc_pidinfo(..., PROC_PIDLISTFDS, ...)`.
    let got = unsafe {
        libc::proc_pidinfo(
            pid,
            libc::PROC_PIDLISTFDS,
            0,
            fds.as_mut_ptr().cast::<c_void>(),
            buf_bytes,
        )
    };
    Some((got, fds))
}

#[allow(unsafe_code)]
fn proc_fd_vnode_info(pid: libc::pid_t, fd: libc::c_int) -> (libc::c_int, libc::c_int, u32, u64) {
    let Ok(expected) = libc::c_int::try_from(size_of::<VnodeFdInfo>()) else {
        return (0, 0, 0, 0);
    };
    // SAFETY: `VnodeFdInfo` is a plain `#[repr(C)]` struct of integer fields,
    // so all-zeroes is a valid bit pattern.
    let mut info: VnodeFdInfo = unsafe { zeroed() };
    clear_errno();
    // SAFETY: `&mut info` points to `expected == size_of::<VnodeFdInfo>()`
    // writable bytes for `libc::proc_pidfdinfo(..., PROC_PIDFDVNODEINFO, ...)`.
    let got = unsafe {
        libc::proc_pidfdinfo(
            pid,
            fd,
            PROC_PIDFDVNODEINFO,
            ptr::from_mut(&mut info).cast::<c_void>(),
            expected,
        )
    };
    (
        got,
        expected,
        info.pvi.vi_stat.vst_dev,
        info.pvi.vi_stat.vst_ino,
    )
}

fn list_all_pids() -> Option<Vec<libc::pid_t>> {
    let pid_size = size_of::<libc::pid_t>();
    for attempt in 0..MAX_GROW_ATTEMPTS {
        let needed = proc_list_all_pids(None)?;
        if needed <= 0 {
            return None;
        }
        let needed_usize = usize::try_from(needed).ok()?;
        let headroom = PID_LIST_HEADROOM.checked_shl(attempt)?;
        let cap = needed_usize.div_ceil(pid_size).checked_add(headroom)?;
        if cap > MAX_PIDS {
            return None;
        }
        let mut pids: Vec<libc::pid_t> = vec![0; cap];
        let got = proc_list_all_pids(Some(&mut pids))?;
        if got <= 0 {
            return None;
        }
        let got_usize = usize::try_from(got).ok()?;
        if !got_usize.is_multiple_of(pid_size) {
            return None;
        }
        let count = got_usize / pid_size;
        if count >= cap {
            continue;
        }
        pids.truncate(count);
        return Some(pids);
    }
    None
}

enum PidFds {
    Fds(Vec<libc::proc_fdinfo>),
    Skip,
    Unknown,
}

fn classify_listfds_nonpositive(
    pid: libc::pid_t,
    own_pid: libc::pid_t,
    my_uid: libc::uid_t,
    ret: libc::c_int,
    err: libc::c_int,
) -> PidFds {
    if ret == 0 && err == 0 {
        return PidFds::Fds(Vec::new());
    }
    if pid == own_pid {
        return PidFds::Unknown;
    }
    if err == libc::ESRCH {
        return PidFds::Skip;
    }
    if err == libc::EPERM {
        let (got, uid) = proc_short_bsd_uid(pid);
        if got == PROC_BSD_SHORT_INFO_SIZE && uid != my_uid {
            return PidFds::Skip;
        }
        if got <= 0 && last_errno() == libc::ESRCH {
            return PidFds::Skip;
        }
    }
    PidFds::Unknown
}

fn list_pid_fds(pid: libc::pid_t, own_pid: libc::pid_t, my_uid: libc::uid_t) -> PidFds {
    let fd_size = size_of::<libc::proc_fdinfo>();
    for attempt in 0..MAX_GROW_ATTEMPTS {
        let needed = proc_list_fds_size(pid);
        if needed <= 0 {
            return classify_listfds_nonpositive(pid, own_pid, my_uid, needed, last_errno());
        }
        let Ok(needed_usize) = usize::try_from(needed) else {
            return PidFds::Unknown;
        };
        let Some(headroom) = FD_LIST_HEADROOM.checked_shl(attempt) else {
            return PidFds::Unknown;
        };
        let Some(cap) = needed_usize.div_ceil(fd_size).checked_add(headroom) else {
            return PidFds::Unknown;
        };
        let Some((got, mut fds)) = proc_list_fds_fill(pid, cap) else {
            return PidFds::Unknown;
        };
        if got <= 0 {
            return classify_listfds_nonpositive(pid, own_pid, my_uid, got, last_errno());
        }
        let Ok(got_usize) = usize::try_from(got) else {
            return PidFds::Unknown;
        };
        if !got_usize.is_multiple_of(fd_size) {
            return PidFds::Unknown;
        }
        let count = got_usize / fd_size;
        if count >= cap {
            continue;
        }
        fds.truncate(count);
        return PidFds::Fds(fds);
    }
    PidFds::Unknown
}

enum VisitAction {
    Continue,
    Stop,
}

/// Walks every readable vnode descriptor across visible processes.
///
/// Returns `Ok(true)` if `on_vnode` stopped early, `Ok(false)` if the full
/// table was scanned cleanly (and this process was seen), or `Err(())` if any
/// error or blind spot requires failing closed to [`OpenFileState::Unknown`].
fn walk_open_vnodes(mut on_vnode: impl FnMut(u32, u64) -> VisitAction) -> Result<bool, ()> {
    let own_pid = libc::pid_t::try_from(std::process::id()).map_err(|_| ())?;
    let my_uid = current_euid();
    let pids = list_all_pids().ok_or(())?;
    let mut saw_own_pid = false;

    for pid in pids {
        if pid <= 0 {
            continue;
        }
        let fds = match list_pid_fds(pid, own_pid, my_uid) {
            PidFds::Fds(fds) => fds,
            PidFds::Skip => continue,
            PidFds::Unknown => return Err(()),
        };
        if pid == own_pid {
            saw_own_pid = true;
        }
        for fd in fds {
            if fd.proc_fdtype != PROX_FDTYPE_VNODE_U32 {
                continue;
            }
            let (got, expected, vst_dev, vst_ino) = proc_fd_vnode_info(pid, fd.proc_fd);
            if got <= 0 {
                let err = last_errno();
                if err == libc::EBADF {
                    continue;
                }
                if err == libc::ESRCH {
                    if pid == own_pid {
                        return Err(());
                    }
                    break;
                }
                if err == libc::EPERM && pid != own_pid {
                    // Documented blind spot (D-42): per-fd `PROC_PIDFDVNODEINFO`
                    // `EPERM` on another process (e.g. same-UID system daemons
                    // such as `routined`).
                    continue;
                }
                return Err(());
            }
            if got != expected {
                return Err(());
            }
            if matches!(on_vnode(vst_dev, vst_ino), VisitAction::Stop) {
                return Ok(true);
            }
        }
    }

    if !saw_own_pid {
        return Err(());
    }
    Ok(false)
}

/// Whether this process can open `path` itself without following a symlink and macOS
/// reports the matching `(dev, ino)` for that own handle via `PROC_PIDFDVNODEINFO`.
///
/// [`walk_open_vnodes`] passes over another process's descriptor that refuses with `EPERM`
/// (D-42); cross-process `EPERM` on `pid != own_pid` remains a D-42 blind spot that this
/// self-handle check cannot detect. A file is said to be closed only after this self-handle
/// check succeeds; otherwise the probe returns [`OpenFileState::Unknown`] and the file stays.
fn is_told_of(path: &Path, target_dev: u64, target_ino: u64) -> bool {
    let flags = libc::O_NOFOLLOW | libc::O_NONBLOCK;
    let mut options = std::fs::OpenOptions::new();
    let Ok(held) = options.read(true).custom_flags(flags).open(path) else {
        return false;
    };
    let Ok(own_pid) = libc::pid_t::try_from(std::process::id()) else {
        return false;
    };
    let (got, expected, vst_dev, vst_ino) = proc_fd_vnode_info(own_pid, held.as_raw_fd());
    got > 0 && got == expected && dev_ino_matches_u32(target_dev, target_ino, vst_dev, vst_ino)
}

/// `Closed` only for a regular file that passes [`is_told_of`]; directories, FIFOs,
/// symlinks, devices, and unreadable files stay [`OpenFileState::Unknown`] without opening
/// non-regular paths.
fn closed_if_told(path: &Path, meta: &std::fs::Metadata) -> OpenFileState {
    if !meta.file_type().is_file() {
        return OpenFileState::Unknown;
    }
    if is_told_of(path, meta.dev(), meta.ino()) {
        OpenFileState::Closed
    } else {
        OpenFileState::Unknown
    }
}

/// Single-file open-file probe used by `dehydrate()`.
pub(crate) fn probe_open_file_state(path: &Path) -> OpenFileState {
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return OpenFileState::Unknown;
    };
    let target_dev = meta.dev();
    let target_ino = meta.ino();
    match walk_open_vnodes(|vst_dev, vst_ino| {
        if dev_ino_matches_u32(target_dev, target_ino, vst_dev, vst_ino) {
            VisitAction::Stop
        } else {
            VisitAction::Continue
        }
    }) {
        Ok(true) => OpenFileState::Open,
        Ok(false) => closed_if_told(path, &meta),
        Err(()) => OpenFileState::Unknown,
    }
}

/// Captures one `(vst_dev, vst_ino)` snapshot for an entire `release()` sweep
/// pass behind `keeper_files::local::Probes::open_pass`.
pub(crate) fn snapshot_open_probe() -> OpenProbe {
    let mut open_vnodes = HashSet::new();
    let snapshot = match walk_open_vnodes(|vst_dev, vst_ino| {
        open_vnodes.insert((vst_dev, vst_ino));
        VisitAction::Continue
    }) {
        Ok(_) => Some(open_vnodes),
        Err(()) => None,
    };
    Arc::new(move |path: &Path| {
        let Some(open_set) = snapshot.as_ref() else {
            return OpenFileState::Unknown;
        };
        let Ok(meta) = std::fs::symlink_metadata(path) else {
            return OpenFileState::Unknown;
        };
        if open_set.contains(&(dev_u32(meta.dev()), meta.ino())) {
            OpenFileState::Open
        } else {
            closed_if_told(path, &meta)
        }
    })
}

#[cfg(all(test, target_os = "macos"))]
mod macos_tests {
    use std::fs::{self, File};
    use std::io::Read;
    use std::os::unix::fs::PermissionsExt;
    use std::path::PathBuf;
    use std::process::{Command, Stdio};
    use std::sync::atomic::{AtomicU64, Ordering};

    use keeper_files::local::OpenFileState;

    use super::{probe_open_file_state, snapshot_open_probe};

    static NEXT_DIR: AtomicU64 = AtomicU64::new(0);

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(label: &str) -> Self {
            let seq = NEXT_DIR.fetch_add(1, Ordering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "keeper-macos-open-probe-{label}-{}-{seq}",
                std::process::id()
            ));
            fs::create_dir_all(&path).expect("create temp dir");
            Self(path)
        }

        fn path(&self) -> &std::path::Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn detects_own_fd_hardlink_twin_and_missing_path() {
        let dir = TempDir::new("own-fd");
        let target = dir.path().join("target.bin");
        let link = dir.path().join("target-link.bin");
        let twin = dir.path().join("twin.bin");
        let missing = dir.path().join("does-not-exist.bin");

        fs::write(&target, b"target bytes").expect("write target");
        fs::hard_link(&target, &link).expect("hard link target");
        fs::write(&twin, b"twin bytes").expect("write twin");

        assert_eq!(probe_open_file_state(&target), OpenFileState::Closed);
        assert_eq!(probe_open_file_state(&link), OpenFileState::Closed);
        assert_eq!(probe_open_file_state(&twin), OpenFileState::Closed);
        assert_eq!(probe_open_file_state(&missing), OpenFileState::Unknown);

        let held = File::open(&target).expect("open target");
        assert_eq!(probe_open_file_state(&target), OpenFileState::Open);
        assert_eq!(probe_open_file_state(&link), OpenFileState::Open);
        assert_eq!(probe_open_file_state(&twin), OpenFileState::Closed);
        assert_eq!(probe_open_file_state(&missing), OpenFileState::Unknown);

        let snap = snapshot_open_probe();
        assert_eq!(snap(&target), OpenFileState::Open);
        assert_eq!(snap(&link), OpenFileState::Open);
        assert_eq!(snap(&twin), OpenFileState::Closed);
        assert_eq!(snap(&missing), OpenFileState::Unknown);

        drop(held);
        assert_eq!(probe_open_file_state(&target), OpenFileState::Closed);
        assert_eq!(probe_open_file_state(&link), OpenFileState::Closed);

        let snap_after = snapshot_open_probe();
        assert_eq!(snap_after(&target), OpenFileState::Closed);
        assert_eq!(snap_after(&link), OpenFileState::Closed);
    }

    /// A file this process cannot open itself is not said to be closed.
    #[test]
    fn a_file_this_process_is_not_told_of_is_not_said_to_be_closed() {
        if super::current_euid() == 0 {
            return;
        }
        let dir = TempDir::new("not-told");
        let target = dir.path().join("shut.bin");
        fs::write(&target, b"shut").expect("write target");
        assert_eq!(probe_open_file_state(&target), OpenFileState::Closed);

        let mode = |mode| fs::set_permissions(&target, fs::Permissions::from_mode(mode));
        mode(0o000).expect("shut it");
        let snap = snapshot_open_probe();
        assert_eq!(probe_open_file_state(&target), OpenFileState::Unknown);
        assert_eq!(snap(&target), OpenFileState::Unknown);

        mode(0o600).expect("open it again");
        assert_eq!(snap(&target), OpenFileState::Closed);
    }

    /// Non-regular paths (directories, FIFOs, symlinks) stay `Unknown` without opening them.
    #[test]
    fn non_regular_paths_are_not_said_to_be_closed() {
        let dir = TempDir::new("non-regular");
        let regular = dir.path().join("regular.bin");
        fs::write(&regular, b"regular").expect("write regular");

        let subdir = dir.path().join("folder");
        fs::create_dir(&subdir).expect("create subdir");

        let link = dir.path().join("link.bin");
        std::os::unix::fs::symlink(&regular, &link).expect("create symlink");

        let fifo = dir.path().join("pipe.fifo");
        let status = Command::new("mkfifo")
            .arg(&fifo)
            .status()
            .expect("run mkfifo");
        assert!(status.success(), "mkfifo failed: {status}");

        let snap = snapshot_open_probe();
        for non_regular in [&subdir, &link, &fifo] {
            assert_eq!(
                probe_open_file_state(non_regular),
                OpenFileState::Unknown,
                "single-file probe must not say Closed for {non_regular:?}"
            );
            assert_eq!(
                snap(non_regular),
                OpenFileState::Unknown,
                "snapshot probe must not say Closed for {non_regular:?}"
            );
        }
    }

    #[test]
    fn detects_child_process_holding_file_until_exit() {
        let dir = TempDir::new("child-fd");
        let target = dir.path().join("held-by-child.bin");
        let twin = dir.path().join("closed-twin.bin");
        fs::write(&target, b"child payload").expect("write target");
        fs::write(&twin, b"twin payload").expect("write twin");

        assert_eq!(probe_open_file_state(&target), OpenFileState::Closed);

        let mut child = Command::new("/bin/sh")
            .arg("-c")
            .arg("exec 3< \"$1\"; printf 'R'; read dummy || true")
            .arg("_")
            .arg(&target)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn child holding fd");

        let mut stdout = child.stdout.take().expect("child stdout");
        let mut ready = [0_u8; 1];
        stdout
            .read_exact(&mut ready)
            .expect("read child ready byte");
        assert_eq!(ready, *b"R");

        assert_eq!(probe_open_file_state(&target), OpenFileState::Open);
        assert_eq!(probe_open_file_state(&twin), OpenFileState::Closed);

        let snap = snapshot_open_probe();
        assert_eq!(snap(&target), OpenFileState::Open);
        assert_eq!(snap(&twin), OpenFileState::Closed);

        drop(child.stdin.take());
        let status = child.wait().expect("wait child");
        assert!(status.success(), "child exited cleanly: {status}");

        assert_eq!(probe_open_file_state(&target), OpenFileState::Closed);
        let snap_after = snapshot_open_probe();
        assert_eq!(snap_after(&target), OpenFileState::Closed);
    }
}
