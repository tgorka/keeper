//! The open-file probe and the machine's UTC offset, moved from
//! `keeper_sync::platform` (story 119.1).

use std::path::Path;

/// Whether anything on this machine currently has a file open.
///
/// Three answers rather than a boolean, because the third one is a real state
/// this machine can be in — a platform with no descriptor table to read, a
/// procfs that hides processes — and a boolean would have to lie about it, in
/// the one direction that deletes data (AD-125). See
/// `keeper_sync::platform::SyncPlatform::open_file_state` for what each platform answers today, and
/// [`probe_open_file_state`] for the answer Linux gives.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OpenFileState {
    /// Some process holds a descriptor on it.
    Open,
    /// Nothing holds a descriptor on it.
    Closed,
    /// This platform cannot answer race-free, so it does not claim to.
    Unknown,
}

/// Whether anything on this machine currently has `path` open.
///
/// **The shared implementation both shipping platforms delegate to** (Story
/// 56.11): `LinuxPlatform` in `keeper-syncd` and `ShellSyncPlatform` in
/// `keeper` each override `keeper_sync::platform::SyncPlatform::open_file_state` with one call to
/// this function, so the daemon and the app cannot disagree about one folder on
/// one machine.
///
/// A free function rather than the trait's default body, and that is the whole
/// design: an implementor must **opt in**. `keeper_sync::platform::TestPlatform` keeps its injected
/// answer, and any future platform keeps the honest
/// [`OpenFileState::Unknown`] — which refuses — until somebody has thought
/// about what it can actually see. A default that reached for `/proc` would
/// silently make every new implementor claim an answer it had never checked.
///
/// On Linux the answer comes from [`open_file_state_under_proc`]. On macOS the
/// answer comes from `libproc` (`proc_listpids`, `proc_pidinfo`,
/// `proc_pidfdinfo`) under story 119.1 decision 2 (R2). Everywhere else
/// (Windows, iOS, Android) it is `Unknown`, so release refuses fail-closed.
#[cfg(target_os = "linux")]
pub fn probe_open_file_state(path: &Path) -> OpenFileState {
    open_file_state_under_proc(Path::new(PROC_ROOT), path)
}

/// Whether anything on this machine currently has `path` open — via `libproc`
/// on macOS (story 119.1, decision 2 (R2)).
///
/// Walks every visible process's vnode descriptors and compares `(st_dev,
/// st_ino)` against `path`. Any truncation, unreadable descriptor table of
/// this user's processes, unexpected `libproc` error, or missing own-process
/// visibility returns [`OpenFileState::Unknown`], which refuses fail-closed.
#[cfg(target_os = "macos")]
pub fn probe_open_file_state(path: &Path) -> OpenFileState {
    macos_open::probe_open_file_state(path)
}

/// Whether anything on this machine currently has `path` open — `Unknown` on
/// every target that is neither Linux nor macOS (Windows, iOS, Android).
///
/// Not a stub: `Unknown` **refuses** (AD-125), so this is the answer that keeps
/// phones and Windows fail-closed rather than the answer that makes them guess.
/// See the Linux and macOS arms and `keeper_sync::platform::SyncPlatform::open_file_state`.
#[cfg(not(any(target_os = "linux", target_os = "macos")))]
pub fn probe_open_file_state(path: &Path) -> OpenFileState {
    // Bound rather than named `_path`, so the signature reads identically to
    // the Linux arm's and a reader comparing the two sees one difference.
    let _ = path;
    OpenFileState::Unknown
}

#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
mod macos_open {
    use std::os::unix::fs::MetadataExt;
    use std::path::Path;
    use std::ptr;

    use super::OpenFileState;

    const PROC_ALL_PIDS: u32 = 1;
    const PROC_PIDFDVNODEINFO: libc::c_int = 1;

    // Apple `<sys/proc_info.h>` `struct proc_fileinfo` (24 bytes on 64-bit Darwin).
    #[repr(C)]
    #[allow(dead_code)]
    struct ProcFileInfo {
        fi_openflags: u32,
        fi_status: u32,
        fi_offset: libc::off_t,
        fi_type: i32,
        fi_guardflags: u32,
    }

    // Apple `<sys/proc_info.h>` `struct vnode_fdinfo`.
    #[repr(C)]
    struct VnodeFdInfo {
        #[allow(dead_code)]
        pfi: ProcFileInfo,
        pvi: libc::vnode_info,
    }

    const _: () = assert!(std::mem::size_of::<ProcFileInfo>() == 24);
    const _: () =
        assert!(std::mem::size_of::<VnodeFdInfo>() == 24 + std::mem::size_of::<libc::vnode_info>());

    enum FdList {
        Some(Vec<libc::proc_fdinfo>),
        Skip,
        Unknown,
    }

    fn clear_errno() {
        // SAFETY: `libc::__error()` returns the current thread's `errno` pointer on macOS.
        unsafe {
            *libc::__error() = 0;
        }
    }

    fn last_errno() -> libc::c_int {
        // SAFETY: `libc::__error()` returns a valid aligned pointer to the thread's `errno`.
        unsafe { *libc::__error() }
    }

    fn list_pids() -> Option<Vec<libc::pid_t>> {
        // SAFETY: Passing NULL buffer and 0 buffersize queries the current byte count needed.
        let estimated = unsafe { libc::proc_listpids(PROC_ALL_PIDS, 0, ptr::null_mut(), 0) };
        let estimated = usize::try_from(estimated).ok()?;
        if estimated == 0 {
            return None;
        }
        let pid_size = std::mem::size_of::<libc::pid_t>();
        let mut cap = estimated.div_ceil(pid_size).saturating_add(64);
        for _ in 0..2 {
            let byte_cap = cap.checked_mul(pid_size)?;
            let buf_bytes = libc::c_int::try_from(byte_cap).ok()?;
            let mut pids: Vec<libc::pid_t> = vec![0; cap];
            // SAFETY: `pids` holds `cap` writable `pid_t` elements (`buf_bytes` bytes).
            let written = unsafe {
                libc::proc_listpids(
                    PROC_ALL_PIDS,
                    0,
                    pids.as_mut_ptr().cast::<libc::c_void>(),
                    buf_bytes,
                )
            };
            let written = usize::try_from(written).ok()?;
            if written == 0 || written % pid_size != 0 {
                return None;
            }
            let count = written / pid_size;
            if count >= cap {
                cap = cap.checked_mul(2)?;
                continue;
            }
            pids.truncate(count);
            return Some(pids);
        }
        None
    }

    fn classify_pidinfo_failure(
        pid: libc::pid_t,
        own: libc::pid_t,
        my_uid: libc::uid_t,
        ret: libc::c_int,
        err: libc::c_int,
    ) -> FdList {
        if ret == 0 && err == 0 {
            return if pid == own {
                FdList::Unknown
            } else {
                FdList::Skip
            };
        }
        if err == libc::ESRCH {
            return if pid == own {
                FdList::Unknown
            } else {
                FdList::Skip
            };
        }
        if err == libc::EPERM {
            if pid == own {
                return FdList::Unknown;
            }
            let Ok(expected) = libc::c_int::try_from(std::mem::size_of::<libc::proc_bsdinfo>())
            else {
                return FdList::Unknown;
            };
            // SAFETY: `libc::proc_bsdinfo` is a plain C struct; all-zero is a valid bit pattern.
            let mut bsd: libc::proc_bsdinfo = unsafe { std::mem::zeroed() };
            clear_errno();
            // SAFETY: `bsd` is a valid writable `proc_bsdinfo` of `expected` bytes.
            let got = unsafe {
                libc::proc_pidinfo(
                    pid,
                    libc::PROC_PIDTBSDINFO,
                    0,
                    ptr::addr_of_mut!(bsd).cast::<libc::c_void>(),
                    expected,
                )
            };
            if got == expected {
                return if bsd.pbi_uid != my_uid {
                    FdList::Skip
                } else {
                    FdList::Unknown
                };
            }
            if got <= 0 && last_errno() == libc::ESRCH {
                return FdList::Skip;
            }
            return FdList::Unknown;
        }
        FdList::Unknown
    }

    fn list_fds(pid: libc::pid_t, own: libc::pid_t, my_uid: libc::uid_t) -> FdList {
        clear_errno();
        // SAFETY: Passing NULL buffer and 0 buffersize queries the byte size of `pid`'s fd table.
        let estimated =
            unsafe { libc::proc_pidinfo(pid, libc::PROC_PIDLISTFDS, 0, ptr::null_mut(), 0) };
        if estimated <= 0 {
            return classify_pidinfo_failure(pid, own, my_uid, estimated, last_errno());
        }
        let fd_size = std::mem::size_of::<libc::proc_fdinfo>();
        let Ok(estimated) = usize::try_from(estimated) else {
            return FdList::Unknown;
        };
        let mut cap = estimated.div_ceil(fd_size).saturating_add(16);
        for _ in 0..2 {
            let Some(byte_cap) = cap.checked_mul(fd_size) else {
                return FdList::Unknown;
            };
            let Ok(buf_bytes) = libc::c_int::try_from(byte_cap) else {
                return FdList::Unknown;
            };
            let mut fds: Vec<libc::proc_fdinfo> = (0..cap)
                .map(|_| {
                    // SAFETY: `libc::proc_fdinfo` is a plain C struct of integers; all-zero is valid.
                    unsafe { std::mem::zeroed() }
                })
                .collect();
            clear_errno();
            // SAFETY: `fds` holds `cap` writable `proc_fdinfo` elements (`buf_bytes` bytes).
            let written = unsafe {
                libc::proc_pidinfo(
                    pid,
                    libc::PROC_PIDLISTFDS,
                    0,
                    fds.as_mut_ptr().cast::<libc::c_void>(),
                    buf_bytes,
                )
            };
            if written <= 0 {
                return classify_pidinfo_failure(pid, own, my_uid, written, last_errno());
            }
            let Ok(written) = usize::try_from(written) else {
                return FdList::Unknown;
            };
            if written % fd_size != 0 {
                return FdList::Unknown;
            }
            let count = written / fd_size;
            if count >= cap {
                let Some(next) = cap.checked_mul(2) else {
                    return FdList::Unknown;
                };
                cap = next;
                continue;
            }
            fds.truncate(count);
            return FdList::Some(fds);
        }
        FdList::Unknown
    }

    pub(super) fn probe_open_file_state(path: &Path) -> OpenFileState {
        let Ok(meta) = std::fs::metadata(path) else {
            return OpenFileState::Unknown;
        };
        let target_dev = meta.dev();
        let target_ino = meta.ino();

        let Ok(own) = libc::pid_t::try_from(std::process::id()) else {
            return OpenFileState::Unknown;
        };
        // SAFETY: `geteuid()` has no preconditions and always succeeds.
        let my_uid = unsafe { libc::geteuid() };

        let Some(pids) = list_pids() else {
            return OpenFileState::Unknown;
        };
        let Ok(vnode_info_size) = libc::c_int::try_from(std::mem::size_of::<VnodeFdInfo>()) else {
            return OpenFileState::Unknown;
        };

        let mut own_seen = false;
        for pid in pids {
            if pid <= 0 {
                continue;
            }
            let fds = match list_fds(pid, own, my_uid) {
                FdList::Some(fds) => fds,
                FdList::Skip => continue,
                FdList::Unknown => return OpenFileState::Unknown,
            };
            if pid == own {
                own_seen = true;
            }
            for fd in fds {
                if i32::try_from(fd.proc_fdtype) != Ok(libc::PROX_FDTYPE_VNODE) {
                    continue;
                }
                // SAFETY: `VnodeFdInfo` is a plain `#[repr(C)]` struct of integer fields.
                let mut info: VnodeFdInfo = unsafe { std::mem::zeroed() };
                clear_errno();
                // SAFETY: `info` is a valid writable `VnodeFdInfo` of `vnode_info_size` bytes.
                let got = unsafe {
                    libc::proc_pidfdinfo(
                        pid,
                        fd.proc_fd,
                        PROC_PIDFDVNODEINFO,
                        ptr::addr_of_mut!(info).cast::<libc::c_void>(),
                        vnode_info_size,
                    )
                };
                if got <= 0 {
                    let err = last_errno();
                    if err == libc::EBADF {
                        continue;
                    }
                    if err == libc::ESRCH {
                        break;
                    }
                    return OpenFileState::Unknown;
                }
                if got != vnode_info_size {
                    return OpenFileState::Unknown;
                }
                if u64::from(info.pvi.vi_stat.vst_dev) == target_dev
                    && info.pvi.vi_stat.vst_ino == target_ino
                {
                    return OpenFileState::Open;
                }
            }
        }

        if own_seen {
            OpenFileState::Closed
        } else {
            OpenFileState::Unknown
        }
    }
}

/// The procfs mount every Linux host has, and the only one production asks.
///
/// Named rather than inlined because [`open_file_state_under_proc`] takes the
/// root as a parameter: a unit test can then point the walk at a directory that
/// is *not* procfs and assert that it refuses, which is the only way to cover
/// the "no procfs" and "a procfs that hides this process" branches without a
/// container.
#[cfg(target_os = "linux")]
const PROC_ROOT: &str = "/proc";

/// Walk `proc_root` looking for a descriptor on the same file as `path`.
///
/// # Identity, not paths
///
/// A match is `st_dev` + `st_ino` of `stat("<proc_root>/<pid>/fd/<n>")`, which
/// procfs resolves through the magic link to the **open file's** inode. That is
/// the kernel's own answer, and it is why no `read_link` string comparison
/// appears here. Every one of the four ways a string comparison is wrong is
/// dissolved by asking for the inode instead:
///
/// * the `read_link` of a deleted-but-open file carries a ` (deleted)` suffix,
///   and `/proc` gives no way to tell that suffix from a filename that
///   genuinely ends in it;
/// * a process in another mount namespace reports a different path prefix for
///   the same file;
/// * a hardlink is the same file under a second name, and a string comparison
///   would miss the opener entirely;
/// * `..` segments and symlink spellings make two different strings name one
///   file, so a comparison would need a `canonicalize` this does not.
///
/// # What `Closed` claims, exactly
///
/// **No process whose descriptor table this process is permitted to read holds
/// this inode open.** `<pid>/fd` is mode `0500`, so a process owned by another
/// uid — root included — is a blind spot, and this is the one narrowing the
/// answer carries. It is stated rather than discovered because the alternative
/// is worse: demanding *total* completeness makes the answer `Unknown` on every
/// Linux box that has ever booted (pid 1 alone guarantees it), which is the
/// refuse-everything failure mode Story 56.11 exists to end.
///
/// What is **not** narrowed is a process keeper cannot even *identify*: a
/// `<pid>` that is listed but cannot be entered, so even its world-readable
/// `stat` file is unreadable. That is the `hidepid=1` shape, and on such a host
/// keeper refuses every release — correctly, because it can see that there are
/// processes it knows nothing about.
///
/// `hidepid=2` is the opposite case and it is worth being exact about, because
/// the obvious reading is wrong: it makes other users' `<pid>` directories
/// *invisible* rather than merely unreadable, so an unprivileged keeper
/// enumerates only its own user's processes — every one of which it can read in
/// full. The walk therefore answers `Closed` there, and that answer is inside
/// the claim above rather than a violation of it: the processes that vanished
/// from the listing are exactly the ones whose descriptor tables keeper was
/// never permitted to read.
///
/// # Whose process table is this, anyway
///
/// The self-check does not compare against [`std::process::id`]: that is this
/// process's pid in *its* PID namespace, and `proc_root` may be a procfs from
/// another one — a container that bind-mounts a foreign `/proc`, or a process
/// that entered a new namespace without remounting. An unrelated process
/// carrying the same number would then satisfy a numeric comparison and the
/// check would be vacuously true over a process table that says nothing about
/// us. So `own` is read from `<proc_root>/self`, the magic link procfs resolves
/// to *the reader's own* directory in *that* procfs. A root with no resolvable
/// `self` is not a procfs this walk can reason about, and answers `Unknown`.
///
/// Requiring to then find that pid, and to read its descriptor table, is a free
/// self-check that the fd-reading limb works at all: a walk that never once
/// managed to read a descriptor table must not report the same word as a walk
/// that read every one of them.
///
/// # Every blind spot refuses
///
/// `Open` is returned on the first match and is definitive. Everything the walk
/// cannot see resolves to `Unknown`, which
/// `keeper_sync::engine::Engine::dehydrate_entry` turns
/// into a refusal: a target that cannot be stat'ed, a `proc_root` that cannot
/// be read or has no resolvable `self`, a dirent that cannot be enumerated
/// (in `<proc_root>` *or* inside a `<pid>/fd`), a `<pid>` that cannot be
/// entered, a descriptor whose `stat` fails for any reason but "it is gone" —
/// or, when the `stat` is refused, whose table still reads when asked again —
/// and any `read_dir` error that is neither "gone" nor "not yours".
///
/// The discipline is applied at every level on purpose. A partially enumerated
/// descriptor table is the same defect as a partially enumerated `/proc`: it
/// finds no opener because it stopped looking, and reporting that as `Closed`
/// is the one direction AD-125 forbids.
#[cfg(target_os = "linux")]
fn open_file_state_under_proc(proc_root: &Path, path: &Path) -> OpenFileState {
    open_file_state_under_proc_with(proc_root, path, |descriptor| std::fs::metadata(descriptor))
}

/// [`open_file_state_under_proc`] with the descriptor `stat` passed in.
///
/// A fixture root can stage every state a process can be in except one: a
/// process that leaves *between* the listing of its table and the `stat` of an
/// entry in it. The `stat` is the one call made inside that window, so passing
/// it in is what lets a test stand in the window.
#[cfg(target_os = "linux")]
fn open_file_state_under_proc_with(
    proc_root: &Path,
    path: &Path,
    stat_descriptor: impl Fn(&Path) -> std::io::Result<std::fs::Metadata>,
) -> OpenFileState {
    use std::os::unix::fs::MetadataExt as _;

    // `metadata` and not `symlink_metadata`: whoever has this file open opened
    // the *resolved* file, so the identity to compare against is the target's,
    // never a symlink's own inode.
    let Ok(target) = std::fs::metadata(path) else {
        return OpenFileState::Unknown;
    };
    let (dev, ino) = (target.dev(), target.ino());

    // Who this walk is, in the procfs it is about to read. See this function's
    // doc: a numeric comparison against `std::process::id()` would be answering
    // about a different namespace's process table.
    let own = std::fs::read_link(proc_root.join("self"))
        .ok()
        .and_then(|link| {
            link.file_name()
                .and_then(|name| name.to_str())
                .and_then(|name| name.parse::<u32>().ok())
        });
    let Some(own) = own else {
        return OpenFileState::Unknown;
    };

    let Ok(processes) = std::fs::read_dir(proc_root) else {
        return OpenFileState::Unknown;
    };

    let mut own_seen = false;

    'processes: for entry in processes {
        // A `/proc` this process cannot enumerate is a blind spot, not an empty
        // machine.
        let Ok(entry) = entry else {
            return OpenFileState::Unknown;
        };
        // `/proc` carries `self`, `net`, `meminfo` and dozens more; a numeric
        // name is the definition of a process entry.
        let Some(pid) = entry
            .file_name()
            .to_str()
            .and_then(|name| name.parse::<u32>().ok())
        else {
            continue;
        };

        match std::fs::read_dir(entry.path().join("fd")) {
            Ok(fds) => {
                for fd in fds {
                    // Same rule as the outer loop, and for the same reason: a
                    // descriptor table that stopped part-way through (EIO off a
                    // failing procfs, ENOMEM under pressure) has not been
                    // examined, and an unexamined table may not read as "this
                    // process holds nothing".
                    let Ok(fd) = fd else {
                        return OpenFileState::Unknown;
                    };
                    let open = match stat_descriptor(&fd.path()) {
                        Ok(open) => open,
                        // A descriptor that vanished between the `read_dir` and
                        // the `stat` is a descriptor that holds nothing.
                        Err(err) if err.kind() == std::io::ErrorKind::NotFound => continue,
                        // A table that listed a moment ago and now refuses one
                        // of its entries: procfs answers EACCES, not ENOENT,
                        // for a process caught exiting or mid-`exec`, because
                        // the magic link checks ptrace access to a task that is
                        // being torn down. Measured under process churn (a
                        // parallel build): about one walk in a hundred met
                        // such a process, and a release refused as
                        // `OpenUnknown` a file nothing held (DW-E109-21).
                        //
                        // So ask the table again, and give the process the
                        // answer the walk would have given it had it arrived a
                        // moment later: gone, or not ours, holds nothing this
                        // walk can claim to see. A table that still reads has
                        // refused a descriptor for some other reason, and that
                        // descriptor was never compared.
                        Err(err) if err.kind() == std::io::ErrorKind::PermissionDenied => {
                            match std::fs::read_dir(entry.path().join("fd")) {
                                Err(again) if !unreadable_table_blinds(&entry.path(), &again) => {
                                    continue 'processes;
                                }
                                _ => return OpenFileState::Unknown,
                            }
                        }
                        // Anything else — ESTALE off a network mount, EIO —
                        // means this descriptor was never compared, so the
                        // walk cannot claim it did not match.
                        Err(_) => return OpenFileState::Unknown,
                    };
                    if open.ino() == ino && open.dev() == dev {
                        return OpenFileState::Open;
                    }
                }
                if pid == own {
                    own_seen = true;
                }
            }
            Err(err) => {
                if unreadable_table_blinds(&entry.path(), &err) {
                    return OpenFileState::Unknown;
                }
            }
        }
    }

    if own_seen {
        OpenFileState::Closed
    } else {
        // `self` named a pid the enumeration did not produce, or whose
        // descriptor table did not read: this walk never established that it
        // can see anything, so it claims nothing.
        OpenFileState::Unknown
    }
}

/// Whether a `<pid>` whose descriptor table would not open leaves the walk
/// blind — `false` when the process holds nothing the walk could claim to see.
#[cfg(target_os = "linux")]
fn unreadable_table_blinds(pid_dir: &Path, err: &std::io::Error) -> bool {
    match err.kind() {
        // The process exited while the walk was running. It holds nothing, so
        // it changes no answer.
        std::io::ErrorKind::NotFound => false,
        // Another uid's descriptor table: `<pid>/fd` is `0500`. This is the one
        // documented narrowing of `Closed`, and the scan continues rather than
        // refusing — see [`open_file_state_under_proc`] for why demanding
        // completeness answers `Unknown` everywhere.
        //
        // But a process keeper cannot even IDENTIFY is a different thing and a
        // real blind spot: `hidepid=1` makes `<pid>` itself unenterable, and
        // then its `stat` file — which is world-readable on every ordinary
        // Linux — cannot be read either. That distinguishes "somebody else's
        // process" from "a process hidden from us", and only the second one is
        // grounds to stop claiming anything.
        std::io::ErrorKind::PermissionDenied => std::fs::metadata(pid_dir.join("stat"))
            .err()
            .is_some_and(|err| err.kind() == std::io::ErrorKind::PermissionDenied),
        // Anything else — a procfs that answered EIO, an `/proc` replaced by
        // something that is not one — is unclassified, and an unclassified
        // failure may not read as "nobody has it open".
        _ => true,
    }
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::*;
    use std::path::PathBuf;

    // -----------------------------------------------------------------------
    // The real probe, over the real `/proc` (Story 56.11)
    // -----------------------------------------------------------------------

    /// Whether this host publishes a readable process table at all.
    ///
    /// A capability skip in the manner of `tests/dehydrate_entry.rs`'s
    /// `if !init_repo(root) { return }`: on a Linux box whose `/proc` is masked
    /// or mounted `hidepid=1` (a hardened container, some CI sandboxes) the
    /// probe correctly answers `Unknown` and the assertions below have nothing
    /// falsifiable to say.
    ///
    /// Deliberately phrased as facts about the **host** — two `read_dir` calls
    /// std makes, not one call into the code under test — because a guard that
    /// asked `probe_open_file_state` whether it works would pass silently over
    /// a probe that had stopped working, which is the entire defect this story
    /// fixes.
    #[cfg(target_os = "linux")]
    fn procfs_is_readable() -> bool {
        std::fs::read_dir(PROC_ROOT).is_ok() && std::fs::read_dir("/proc/self/fd").is_ok()
    }

    /// A probe root that stands in for procfs: `self` resolving to this
    /// process's own (readable, empty) descriptor table, and nothing else.
    ///
    /// The walk reads `<proc_root>/self` to learn whose table it is looking at
    /// — see [`open_file_state_under_proc`] — so a fixture root without that
    /// link answers `Unknown` before it looks at anything, which is right but
    /// proves nothing about the branches below it.
    #[cfg(target_os = "linux")]
    fn answerable_proc_root(at: &Path) -> PathBuf {
        let pid = std::process::id().to_string();
        std::fs::create_dir_all(at.join(&pid).join("fd")).expect("this process's pid directory");
        std::os::unix::fs::symlink(&pid, at.join("self")).expect("the `self` magic link");
        at.to_path_buf()
    }

    /// A descriptor this test holds makes the answer `Open`; dropping it makes
    /// the same path answer `Closed`.
    ///
    /// **One test for both halves, so the pair cannot drift.** A probe that
    /// always answered `Open` would satisfy the first assertion and a probe
    /// that always answered `Closed` would satisfy the second; only asserting
    /// both against one path in one process rules out both. The first half is
    /// the bug this story exists to prevent — a release that deletes content
    /// somebody is reading — and it fails with the `Open` return removed from
    /// the walk. The second half is the bug the story exists to *fix*: an
    /// answer that never says `Closed` refuses every release forever.
    #[test]
    #[cfg(target_os = "linux")]
    fn a_descriptor_this_test_holds_makes_the_answer_open() {
        if !procfs_is_readable() {
            return;
        }
        let work = tempfile::tempdir().expect("temp dir");
        let path = work.path().join("clip.mp4");
        std::fs::write(&path, b"the content a reader is part-way through").expect("write");

        let held = std::fs::File::open(&path).expect("hold a real descriptor");
        assert_eq!(
            probe_open_file_state(&path),
            OpenFileState::Open,
            "this process is in /proc and its own descriptor table names this inode"
        );

        drop(held);
        assert_eq!(
            probe_open_file_state(&path),
            OpenFileState::Closed,
            "and with nothing holding it the release must be allowed to proceed"
        );
    }

    /// A file nobody has ever opened answers `Closed`.
    ///
    /// Fails for the defect Story 56.11 was written against: an answer that is
    /// `Unknown` (or `Open`) unconditionally makes `dehydrate` and the TTL
    /// sweep refuse `OpenUnknown` on every host that could have answered,
    /// which is Epic 56's release half never running once.
    #[test]
    #[cfg(target_os = "linux")]
    fn a_file_nobody_has_open_is_not_open() {
        if !procfs_is_readable() {
            return;
        }
        let work = tempfile::tempdir().expect("temp dir");
        let path = work.path().join("fresh.mp4");
        std::fs::write(&path, b"written and closed again").expect("write");

        assert_eq!(
            probe_open_file_state(&path),
            OpenFileState::Closed,
            "the walk completed and saw this process, so it may say so"
        );
    }

    /// A descriptor on a *different* file with the identical name, length and
    /// bytes does not make the other one look open.
    ///
    /// Fails for a probe that compares `read_link` strings or sizes instead of
    /// `st_dev` + `st_ino`. That defect is the expensive direction: it refuses
    /// a release for a path nothing is holding, forever, whenever some
    /// unrelated process happens to hold a file of the same name — and every
    /// media folder on a machine is full of `clip.mp4`.
    #[test]
    #[cfg(target_os = "linux")]
    fn a_descriptor_on_a_different_file_is_not_confused() {
        if !procfs_is_readable() {
            return;
        }
        let work = tempfile::tempdir().expect("temp dir");
        let held_dir = work.path().join("held");
        let other_dir = work.path().join("other");
        std::fs::create_dir(&held_dir).expect("held dir");
        std::fs::create_dir(&other_dir).expect("other dir");

        // Identical name, identical length, identical bytes. Only the inode
        // differs, which is the only thing the probe is allowed to look at.
        let content = vec![7u8; 64 * 1024];
        let held_path = held_dir.join("clip.mp4");
        let other_path = other_dir.join("clip.mp4");
        std::fs::write(&held_path, &content).expect("write the held file");
        std::fs::write(&other_path, &content).expect("write the twin");

        let held = std::fs::File::open(&held_path).expect("hold a real descriptor");
        assert_eq!(
            probe_open_file_state(&other_path),
            OpenFileState::Closed,
            "identity is dev+ino, so the twin is releasable while its double is held"
        );
        assert_eq!(
            probe_open_file_state(&held_path),
            OpenFileState::Open,
            "and the one actually held is still refused — the two must not have swapped"
        );
        drop(held);
    }

    /// A probe root that is not a working procfs answers `Unknown` — absent,
    /// empty, or naming a `self` the enumeration never produces.
    ///
    /// Fails for the worst defect this file can carry: a walk that finds no
    /// opener because it could not look, and reports that as `Closed`. Over an
    /// empty visible process set "nobody has it open" is vacuous, and a
    /// dangling `self` is a root that claims to be about a process the
    /// enumeration cannot show. The root is a parameter of
    /// [`open_file_state_under_proc`] precisely so these three are reachable
    /// without a container.
    ///
    /// It does **not** stand in for `hidepid=2`: that setting leaves this
    /// process visible and readable, so the walk answers `Closed` there, and
    /// the function's own doc says so.
    #[test]
    #[cfg(target_os = "linux")]
    fn a_probe_root_that_is_not_procfs_cannot_answer() {
        use std::os::unix::fs::PermissionsExt as _;

        let work = tempfile::tempdir().expect("temp dir");
        let file = work.path().join("clip.mp4");
        std::fs::write(&file, b"content").expect("write");

        assert_eq!(
            open_file_state_under_proc(&work.path().join("no-such-proc"), &file),
            OpenFileState::Unknown,
            "no procfs at all: the question was never asked, so nothing may be claimed"
        );

        let empty = work.path().join("empty-proc");
        std::fs::create_dir(&empty).expect("empty proc root");
        assert_eq!(
            open_file_state_under_proc(&empty, &file),
            OpenFileState::Unknown,
            "nothing here says whose process table this is, so it is not one"
        );

        // A `self` link is present but names a process the listing does not
        // contain: the walk never establishes that it can read a descriptor
        // table, so `own_seen` stays false.
        let dangling = work.path().join("dangling-proc");
        std::fs::create_dir(&dangling).expect("dangling proc root");
        std::os::unix::fs::symlink("9999999", dangling.join("self")).expect("dangling self");
        assert_eq!(
            open_file_state_under_proc(&dangling, &file),
            OpenFileState::Unknown,
            "a `self` the enumeration cannot show is a walk that proved nothing"
        );

        // A root whose `self` link resolves — search permission is enough for
        // that — but which cannot be listed. Mode `0o111` is the only way to
        // reach the enumeration guard separately from the `self` guard, since
        // the `self` read comes first.
        let unlistable = answerable_proc_root(&work.path().join("unlistable-proc"));
        let restore = || {
            std::fs::set_permissions(&unlistable, std::fs::Permissions::from_mode(0o700))
                .expect("restore the mode so the temp directory can be removed");
        };
        std::fs::set_permissions(&unlistable, std::fs::Permissions::from_mode(0o111))
            .expect("make the root searchable but not listable");
        // uid 0 ignores the DAC check, so there is nothing falsifiable on a root
        // runner. Read the answer before asserting, or a failure leaks the
        // directory (`TempDir::drop` swallows the error by design).
        if std::fs::read_dir(&unlistable).is_err() {
            let observed = open_file_state_under_proc(&unlistable, &file);
            restore();
            assert_eq!(
                observed,
                OpenFileState::Unknown,
                "a process table that cannot be enumerated is not an empty machine"
            );
        } else {
            restore();
        }
    }

    /// A target this process cannot `stat` cannot be answered about.
    ///
    /// The identity the whole walk compares against comes from one `metadata`
    /// call on the path. Fails for a probe that treats an unreadable target as
    /// "no inode, therefore no match, therefore `Closed`" — which would be the
    /// answer for a path on a disk that is failing, and the one direction that
    /// deletes data.
    #[test]
    #[cfg(target_os = "linux")]
    fn a_target_that_cannot_be_stat_ed_cannot_be_answered_about() {
        let work = tempfile::tempdir().expect("temp dir");
        let root = answerable_proc_root(&work.path().join("proc"));

        assert_eq!(
            open_file_state_under_proc(&root, &work.path().join("no-such-file")),
            OpenFileState::Unknown,
            "with no inode to compare against, the walk has asked nothing"
        );
    }

    /// A descriptor table keeper cannot read *through* answers `Unknown`.
    ///
    /// Two branches that a chmod cannot express, built out of what a filesystem
    /// can: a `<pid>/fd` that is not a directory at all — `ENOTDIR`, which is
    /// neither "gone" nor "not yours", the shape a `/proc` replaced by something
    /// that is not one has — and a descriptor entry whose `stat` fails for a
    /// reason other than "it is gone", which is the `ESTALE`-off-a-network-mount
    /// and `EIO`-off-a-failing-disk shape.
    ///
    /// Both fail for the same defect and it is the expensive one: a descriptor
    /// that was never compared read as a descriptor that did not match, so a
    /// truncated scan speaks with the confidence of a complete one (AD-125).
    #[test]
    #[cfg(target_os = "linux")]
    fn a_descriptor_table_that_cannot_be_read_through_refuses() {
        use std::os::unix::fs::PermissionsExt as _;

        let work = tempfile::tempdir().expect("temp dir");
        let file = work.path().join("clip.mp4");
        std::fs::write(&file, b"content").expect("write");

        // `<pid>/fd` is a regular file: `read_dir` answers `ENOTDIR`.
        let not_a_dir = answerable_proc_root(&work.path().join("notdir-proc"));
        std::fs::create_dir(not_a_dir.join("1234")).expect("a second pid directory");
        std::fs::write(not_a_dir.join("1234").join("fd"), b"not a directory")
            .expect("fd as a file");
        assert_eq!(
            open_file_state_under_proc(&not_a_dir, &file),
            OpenFileState::Unknown,
            "an unclassified failure to read a descriptor table is not an empty one"
        );

        // A descriptor entry pointing into an unsearchable directory: `stat`
        // answers `EACCES`, which is not "it is gone".
        let locked = work.path().join("locked");
        std::fs::create_dir(&locked).expect("locked dir");
        std::fs::write(locked.join("held"), b"content").expect("the file behind the lock");
        let unreachable = answerable_proc_root(&work.path().join("estale-proc"));
        let own_fd = unreachable.join(std::process::id().to_string()).join("fd");
        std::os::unix::fs::symlink(locked.join("held"), own_fd.join("3")).expect("descriptor 3");
        let restore = || {
            std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o700))
                .expect("restore the mode so the temp directory can be removed");
        };
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000))
            .expect("lock the directory");
        // uid 0 ignores the DAC check, so there is nothing falsifiable on a root
        // runner. Read the answer before asserting, or a failure leaks the
        // directory (`TempDir::drop` swallows the error by design).
        if std::fs::metadata(own_fd.join("3")).is_err() {
            let observed = open_file_state_under_proc(&unreachable, &file);
            restore();
            assert_eq!(
                observed,
                OpenFileState::Unknown,
                "a descriptor the walk could not compare is not a descriptor that did not match"
            );
        } else {
            restore();
        }
    }

    /// A process keeper cannot even identify makes the answer `Unknown`, over a
    /// probe root that is otherwise perfectly capable of answering `Closed`.
    ///
    /// The `hidepid=1` shape, built for real: a `<pid>` directory with mode
    /// `000`, so both `<pid>/fd` and the ordinarily world-readable
    /// `<pid>/stat` answer `EACCES`. Fails for a walk that treats every
    /// `EACCES` as "another uid's process, carry on" — which would report
    /// `Closed` on a hardened host where keeper can see nothing at all, and
    /// that is the one direction that deletes data (AD-125).
    ///
    /// **The root carries this process's own pid directory, and the `Closed`
    /// assertion comes first.** Without it the test would pass with the
    /// identifiability check deleted, because the fake root does not contain
    /// this process either and the walk's final `own_seen` gate would answer
    /// `Unknown` for a second, unrelated reason. Establishing `Closed` over the
    /// same root first is what makes the hidden process the only thing the
    /// second assertion can be attributing its answer to.
    #[test]
    #[cfg(target_os = "linux")]
    fn a_process_that_cannot_be_identified_refuses() {
        use std::os::unix::fs::PermissionsExt as _;

        let work = tempfile::tempdir().expect("temp dir");
        let file = work.path().join("clip.mp4");
        std::fs::write(&file, b"content").expect("write");

        // A root that CAN answer: `self` resolving to this process, whose
        // (empty) descriptor table is readable, so the walk completes and may
        // speak.
        let root = answerable_proc_root(&work.path().join("proc"));
        assert_eq!(
            open_file_state_under_proc(&root, &file),
            OpenFileState::Closed,
            "the fixture root is capable of a completed walk, or the assertion \
             below would prove nothing about the hidden process"
        );

        let hidden = root.join("1234");
        std::fs::create_dir_all(hidden.join("fd")).expect("build the pid directory");
        std::fs::write(hidden.join("stat"), "1234 (hidden) S 1 1 1 0\n").expect("write stat");
        let unenterable = std::fs::Permissions::from_mode(0o000);
        std::fs::set_permissions(&hidden, unenterable).expect("hide the pid directory");

        // uid 0 ignores the DAC check entirely, so on a root test runner the
        // fixture cannot express the shape under test and there is nothing
        // falsifiable left here. Restore the mode first, or the temp directory
        // cannot be cleaned up.
        let is_root = std::fs::read_dir(hidden.join("fd")).is_ok();
        let restore = || {
            std::fs::set_permissions(&hidden, std::fs::Permissions::from_mode(0o700))
                .expect("restore the mode so the temp directory can be removed");
        };
        if is_root {
            restore();
            return;
        }

        // Read the answer BEFORE asserting on it: a failing `assert_eq!` here
        // unwinds past the restore, `TempDir::drop` then cannot remove a
        // mode-000 directory and swallows the error by design, and every failing
        // run would leak one under the system temp directory.
        let observed = open_file_state_under_proc(&root, &file);
        restore();
        assert_eq!(
            observed,
            OpenFileState::Unknown,
            "a process whose very existence keeper cannot confirm is a blind spot, \
             not a process that holds nothing"
        );
    }

    /// A process that exits between the listing of its descriptor table and
    /// the `stat` of an entry in it holds nothing, and the walk still answers.
    ///
    /// procfs refuses that `stat` with `EACCES`, not `ENOENT`: the magic link
    /// checks ptrace access to a task being torn down. Under process churn about one
    /// walk in a hundred met such a process and answered `Unknown`, which is
    /// how `a_descriptor_this_test_holds_makes_the_answer_open` and
    /// `with_nothing_holding_it_the_release_actually_happens` failed under
    /// load, and how a real release was refused as `OpenUnknown` for a file
    /// nothing held. The stand-in `stat` is that moment: the process's
    /// directory goes, and the descriptor is refused.
    ///
    /// Fails for a walk that answers `Unknown` on every refused descriptor.
    /// The opposite bug — a refused descriptor on a table that still reads,
    /// skipped as if it held nothing — is
    /// `a_refused_descriptor_on_a_table_that_still_reads_refuses`'s.
    #[test]
    #[cfg(target_os = "linux")]
    fn a_process_that_exits_while_its_table_is_read_holds_nothing() {
        let work = tempfile::tempdir().expect("temp dir");
        let file = work.path().join("clip.mp4");
        std::fs::write(&file, b"content").expect("write");

        let root = answerable_proc_root(&work.path().join("proc"));
        let leaving = root.join("1234");
        std::fs::create_dir_all(leaving.join("fd")).expect("the leaving pid directory");
        std::fs::write(leaving.join("stat"), "1234 (leaving) R 1 1 1 0\n").expect("write stat");
        let descriptor = leaving.join("fd").join("3");
        std::fs::write(&descriptor, b"").expect("descriptor 3");

        let observed = open_file_state_under_proc_with(&root, &file, |path| {
            if path == descriptor {
                std::fs::remove_dir_all(&leaving).expect("the process exits");
                return Err(std::io::Error::from(std::io::ErrorKind::PermissionDenied));
            }
            std::fs::metadata(path)
        });
        assert!(
            !leaving.exists(),
            "the stand-in stat was asked about the leaving process"
        );
        assert_eq!(
            observed,
            OpenFileState::Closed,
            "a process that is gone holds nothing, however procfs spelled its going"
        );
    }

    /// A descriptor refused while its table still reads was never compared, so
    /// the walk refuses — even though every other table answered.
    ///
    /// The guard on the other side of
    /// `a_process_that_exits_while_its_table_is_read_holds_nothing`: asking the
    /// table again may only clear a process whose table no longer reads. Fails
    /// for a walk that skips every process with a refused descriptor, which
    /// reports `Closed` past a descriptor that may be the very opener (AD-125).
    /// The refused descriptor is another process's on purpose: this process's
    /// own table skipped would answer `Unknown` through the `own_seen` gate,
    /// and `a_descriptor_table_that_cannot_be_read_through_refuses` passes
    /// against that bug for exactly that reason.
    #[test]
    #[cfg(target_os = "linux")]
    fn a_refused_descriptor_on_a_table_that_still_reads_refuses() {
        let work = tempfile::tempdir().expect("temp dir");
        let file = work.path().join("clip.mp4");
        std::fs::write(&file, b"content").expect("write");

        let root = answerable_proc_root(&work.path().join("proc"));
        let staying = root.join("1234");
        std::fs::create_dir_all(staying.join("fd")).expect("the staying pid directory");
        std::fs::write(staying.join("stat"), "1234 (staying) S 1 1 1 0\n").expect("write stat");
        let descriptor = staying.join("fd").join("3");
        std::fs::write(&descriptor, b"").expect("descriptor 3");
        assert_eq!(
            open_file_state_under_proc(&root, &file),
            OpenFileState::Closed,
            "the root answers when nothing is refused, so the refusal below is \
             the only thing the second answer can be attributed to"
        );

        let observed = open_file_state_under_proc_with(&root, &file, |path| {
            if path == descriptor {
                return Err(std::io::Error::from(std::io::ErrorKind::PermissionDenied));
            }
            std::fs::metadata(path)
        });
        assert_eq!(
            observed,
            OpenFileState::Unknown,
            "a descriptor the walk could not compare is not a descriptor that did not match"
        );
    }

    /// A refused descriptor whose process then cannot even be identified — the
    /// `hidepid=1` shape, arriving inside the window — refuses.
    ///
    /// Asking the table again clears a process only through
    /// `unreadable_table_blinds`, the rule the walk applies to every unreadable
    /// table; this is that rule's blind answer, reached through the new arm.
    /// Fails for a re-ask that skips every process whose table no longer reads
    /// without asking whether it can be identified (RSF-02, mutant M3): that
    /// walk reports `Closed` over a process keeper knows nothing about.
    #[test]
    #[cfg(target_os = "linux")]
    fn a_refused_descriptor_whose_process_then_hides_refuses() {
        use std::os::unix::fs::PermissionsExt as _;

        let work = tempfile::tempdir().expect("temp dir");
        let file = work.path().join("clip.mp4");
        std::fs::write(&file, b"content").expect("write");

        // uid 0 ignores the DAC check, so a mode-000 directory hides nothing on
        // a root runner and there is nothing falsifiable here.
        let probe = work.path().join("mode-probe");
        std::fs::create_dir(&probe).expect("probe dir");
        std::fs::set_permissions(&probe, std::fs::Permissions::from_mode(0o000))
            .expect("lock the probe");
        let is_root = std::fs::read_dir(&probe).is_ok();
        std::fs::set_permissions(&probe, std::fs::Permissions::from_mode(0o700))
            .expect("unlock the probe");
        if is_root {
            return;
        }

        let root = answerable_proc_root(&work.path().join("proc"));
        let hiding = root.join("1234");
        std::fs::create_dir_all(hiding.join("fd")).expect("the hiding pid directory");
        std::fs::write(hiding.join("stat"), "1234 (hiding) S 1 1 1 0\n").expect("write stat");
        let descriptor = hiding.join("fd").join("3");
        std::fs::write(&descriptor, b"").expect("descriptor 3");
        assert_eq!(
            open_file_state_under_proc(&root, &file),
            OpenFileState::Closed,
            "the root answers when nothing is refused or hidden"
        );

        let observed = open_file_state_under_proc_with(&root, &file, |path| {
            if path == descriptor {
                std::fs::set_permissions(&hiding, std::fs::Permissions::from_mode(0o000))
                    .expect("hide the pid directory");
                return Err(std::io::Error::from(std::io::ErrorKind::PermissionDenied));
            }
            std::fs::metadata(path)
        });
        // Restore before asserting, or a failing run leaks a mode-000 directory
        // that `TempDir::drop` cannot remove.
        std::fs::set_permissions(&hiding, std::fs::Permissions::from_mode(0o700))
            .expect("restore the mode so the temp directory can be removed");
        assert_eq!(
            observed,
            OpenFileState::Unknown,
            "a process whose very existence keeper cannot confirm is a blind spot, \
             not a process that holds nothing"
        );
    }

    /// A refused descriptor whose table then fails for an unclassified reason
    /// refuses.
    ///
    /// The stand-in is `ENOTDIR` — `<pid>/fd` replaced by a regular file — for
    /// the same reason `a_descriptor_table_that_cannot_be_read_through_refuses`
    /// uses it: an `EIO` off procfs cannot be staged in a temp directory, and
    /// both land in the same arm, "neither gone nor not yours". Fails for a
    /// re-ask that skips every process whose table no longer reads (RSF-02,
    /// mutant M3).
    #[test]
    #[cfg(target_os = "linux")]
    fn a_refused_descriptor_whose_table_then_fails_unclassified_refuses() {
        let work = tempfile::tempdir().expect("temp dir");
        let file = work.path().join("clip.mp4");
        std::fs::write(&file, b"content").expect("write");

        let root = answerable_proc_root(&work.path().join("proc"));
        let failing = root.join("1234");
        std::fs::create_dir_all(failing.join("fd")).expect("the failing pid directory");
        std::fs::write(failing.join("stat"), "1234 (failing) S 1 1 1 0\n").expect("write stat");
        let descriptor = failing.join("fd").join("3");
        std::fs::write(&descriptor, b"").expect("descriptor 3");
        assert_eq!(
            open_file_state_under_proc(&root, &file),
            OpenFileState::Closed,
            "the root answers when nothing fails"
        );

        let observed = open_file_state_under_proc_with(&root, &file, |path| {
            if path == descriptor {
                std::fs::remove_dir_all(failing.join("fd")).expect("drop the table");
                std::fs::write(failing.join("fd"), b"not a directory").expect("fd as a file");
                return Err(std::io::Error::from(std::io::ErrorKind::PermissionDenied));
            }
            std::fs::metadata(path)
        });
        assert!(
            failing.join("fd").is_file(),
            "the stand-in stat was asked about the failing process"
        );
        assert_eq!(
            observed,
            OpenFileState::Unknown,
            "an unclassified failure to read a descriptor table is not an empty one"
        );
    }
}

#[cfg(all(test, target_os = "macos"))]
mod macos_tests {
    use std::io::Read;
    use std::process::{Command, Stdio};

    use super::{probe_open_file_state, OpenFileState};

    #[test]
    fn macos_child_holding_file_reports_open_and_closed_after_exit() {
        let work = tempfile::tempdir().expect("temp dir");
        let file = work.path().join("note.txt");
        std::fs::write(&file, b"hello").expect("write");
        assert_eq!(probe_open_file_state(&file), OpenFileState::Closed);

        let mut child = Command::new("/bin/sh")
            .args(["-c", "exec 3<\"$1\"; printf ready; exec sleep 30", "--"])
            .arg(&file)
            .stdout(Stdio::piped())
            .spawn()
            .expect("spawn sh");
        let mut stdout = child.stdout.take().expect("stdout");
        let mut ready = [0u8; 5];
        stdout.read_exact(&mut ready).expect("ready signal");
        assert_eq!(&ready, b"ready");

        assert_eq!(probe_open_file_state(&file), OpenFileState::Open);

        let _ = child.kill();
        let _ = child.wait();
        assert_eq!(probe_open_file_state(&file), OpenFileState::Closed);
    }

    #[test]
    fn macos_own_descriptor_and_hardlink_report_open_and_twin_reports_closed() {
        let work = tempfile::tempdir().expect("temp dir");
        let file = work.path().join("a.txt");
        let link = work.path().join("a-link.txt");
        let twin = work.path().join("twin.txt");
        std::fs::write(&file, b"same bytes").expect("write file");
        std::fs::hard_link(&file, &link).expect("hard link");
        std::fs::write(&twin, b"same bytes").expect("write twin");

        let _twin_handle = std::fs::File::open(&twin).expect("open twin");
        assert_eq!(probe_open_file_state(&file), OpenFileState::Closed);

        {
            let _handle = std::fs::File::open(&file).expect("open file");
            assert_eq!(probe_open_file_state(&file), OpenFileState::Open);
        }
        assert_eq!(probe_open_file_state(&file), OpenFileState::Closed);

        {
            let _link_handle = std::fs::File::open(&link).expect("open hardlink");
            assert_eq!(probe_open_file_state(&file), OpenFileState::Open);
        }
        assert_eq!(probe_open_file_state(&file), OpenFileState::Closed);
    }

    #[test]
    fn macos_missing_path_reports_unknown() {
        let work = tempfile::tempdir().expect("temp dir");
        assert_eq!(
            probe_open_file_state(&work.path().join("missing.txt")),
            OpenFileState::Unknown
        );
    }
}
