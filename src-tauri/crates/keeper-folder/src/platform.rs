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

/// Something one walk of the process table could not see, so it may not claim
/// `Closed` (AD-125). See [`probe_open_file_report`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlindSpot {
    /// The walk itself could not establish what it saw: the target did not
    /// stat, the process table had no resolvable `self`, did not list or
    /// stopped listing, or this process's own descriptor table was never read.
    Walk,
    /// A process whose descriptors this walk could not compare.
    Process(u32),
}

#[cfg(target_os = "linux")]
impl BlindSpot {
    /// The process's name as this machine's `/proc` gives it now, for a
    /// diagnostic line; `None` for [`BlindSpot::Walk`] or once it is gone.
    pub fn comm(self) -> Option<String> {
        let BlindSpot::Process(pid) = self else {
            return None;
        };
        std::fs::read_to_string(Path::new(PROC_ROOT).join(pid.to_string()).join("comm"))
            .ok()
            .map(|comm| comm.trim_end().to_owned())
    }
}

/// One walk's answer together with the blind spots it met.
///
/// Every walk that answers `Unknown` names at least one blind spot, and a walk
/// that met none answers `Closed` or `Open`. `Open` may still list blind spots
/// met before the opener.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpenFileReport {
    pub state: OpenFileState,
    pub blind_spots: Vec<BlindSpot>,
}

#[cfg(target_os = "linux")]
impl OpenFileReport {
    fn walk_blind() -> Self {
        Self {
            state: OpenFileState::Unknown,
            blind_spots: vec![BlindSpot::Walk],
        }
    }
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
/// On Linux the answer comes from [`open_file_state_under_proc`]. Everywhere
/// else `keeper-folder` returns [`OpenFileState::Unknown`] so business-logic
/// crates stay 100% `unsafe`-free; on macOS the `keeper` shell crate supplies
/// the audited `libproc` probe behind `keeper_files::local::Probes` (story
/// 119.1, decision 2 (R2), D-42). Phones and Windows keep `Unknown`.
#[cfg(target_os = "linux")]
pub fn probe_open_file_state(path: &Path) -> OpenFileState {
    open_file_state_under_proc(Path::new(PROC_ROOT), path)
}

/// [`probe_open_file_state`] together with the blind spots its walk met.
///
/// What a caller needs to tell "nothing holds the file" from "this machine has
/// a process keeper may not inspect": a runner whose own `systemd --user`
/// refuses `stat` on its descriptors answers `Unknown` for every file nothing
/// holds, and that is the right answer there, not a failure of the walk.
#[cfg(target_os = "linux")]
pub fn probe_open_file_report(path: &Path) -> OpenFileReport {
    open_file_report_under_proc_with(Path::new(PROC_ROOT), path, |descriptor| {
        std::fs::metadata(descriptor)
    })
}

/// Whether anything on this machine currently has `path` open — `Unknown` in
/// `keeper-folder` on every non-Linux target.
///
/// Not a stub: `Unknown` **refuses** (AD-125), keeping non-Linux callers
/// fail-closed unless a shell crate supplies a platform probe (such as the
/// macOS `libproc` probe in `keeper::macos_open_probe`). See the Linux arm and
/// `keeper_sync::platform::SyncPlatform::open_file_state`.
#[cfg(not(target_os = "linux"))]
pub fn probe_open_file_state(path: &Path) -> OpenFileState {
    // Bound rather than named `_path`, so the signature reads identically to
    // the Linux arm's and a reader comparing the two sees one difference.
    let _ = path;
    OpenFileState::Unknown
}

/// Truncates a Unix `MetadataExt::dev()` (`u64`) to its low 32-bit `dev_t`.
///
/// On Darwin, `dev_t` is signed `i32` (`st_dev`), and Rust's `MetadataExt::dev`
/// sign-extends it to `u64`, whereas `libproc`'s `vinfo_stat::vst_dev` is
/// unsigned `u32`. Comparing in `u32` matches the two even when bit 31 is set.
#[must_use]
pub fn dev_u32(dev: u64) -> u32 {
    #[allow(clippy::cast_possible_truncation)]
    {
        dev as u32
    }
}

/// Compares a `MetadataExt` `(dev, ino)` pair against a 32-bit `vst_dev` and
/// 64-bit `vst_ino` (such as macOS `libproc`'s `vinfo_stat`).
#[must_use]
pub fn dev_ino_matches_u32(target_dev: u64, target_ino: u64, vst_dev: u32, vst_ino: u64) -> bool {
    dev_u32(target_dev) == vst_dev && target_ino == vst_ino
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
/// uid — root included — is not looked into, and neither is one whose
/// descriptors the kernel refuses for its credentials ([`Credentials`]: a
/// capability this process lacks, another group); this is the one narrowing
/// the answer carries. It is stated rather than discovered because the
/// alternative is worse: demanding *total* completeness makes the answer
/// `Unknown` on every Linux box that has ever booted (pid 1 alone guarantees
/// it), which is the refuse-everything failure mode Story 56.11 exists to end.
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
/// # Every blind spot refuses `Closed`, none hides `Open`
///
/// `Open` is returned on the first match and is definitive. Everything the walk
/// cannot see makes the answer `Unknown` rather than `Closed`, which
/// `keeper_sync::engine::Engine::dehydrate_entry` turns
/// into a refusal: a target that cannot be stat'ed, a `proc_root` that cannot
/// be read or has no resolvable `self`, a dirent that cannot be enumerated
/// (in `<proc_root>` *or* inside a `<pid>/fd`), a `<pid>` that cannot be
/// entered, a descriptor whose `stat` fails for any reason but "it is gone" —
/// or, when the `stat` is refused, still refuses while its table reads every
/// time it is asked again — and any `read_dir` error that is neither "gone"
/// nor "not yours".
///
/// The discipline is applied at every level on purpose. A partially enumerated
/// descriptor table is the same defect as a partially enumerated `/proc`: it
/// finds no opener because it stopped looking, and reporting that as `Closed`
/// is the one direction AD-125 forbids.
///
/// A blind spot inside the process table does not stop the walk, though: one
/// process the walk cannot see says nothing about the processes it can, and
/// stopping there reported a file a readable process held as `Unknown` instead
/// of `Open` whenever a blind spot sorted before the opener. So the walk
/// remembers the blind spot, goes on looking for an opener, and answers
/// `Unknown` only when it found none.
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
    open_file_report_under_proc_with(proc_root, path, stat_descriptor).state
}

/// The walk itself: [`open_file_state_under_proc_with`]'s answer together
/// with every blind spot it met.
#[cfg(target_os = "linux")]
fn open_file_report_under_proc_with(
    proc_root: &Path,
    path: &Path,
    stat_descriptor: impl Fn(&Path) -> std::io::Result<std::fs::Metadata>,
) -> OpenFileReport {
    use std::os::unix::fs::MetadataExt as _;

    // `metadata` and not `symlink_metadata`: whoever has this file open opened
    // the *resolved* file, so the identity to compare against is the target's,
    // never a symlink's own inode.
    let Ok(target) = std::fs::metadata(path) else {
        return OpenFileReport::walk_blind();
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
        return OpenFileReport::walk_blind();
    };

    let Ok(processes) = std::fs::read_dir(proc_root) else {
        return OpenFileReport::walk_blind();
    };

    let mut own_seen = false;
    // The blind spots met so far: the walk goes on looking for an opener, but
    // may no longer answer `Closed`. See this function's doc.
    let mut blind_spots: Vec<BlindSpot> = Vec::new();
    // When this walk stops asking refused descriptors again: set by the first
    // refusal, shared by every one after it. See [`REFUSED_DESCRIPTORS_BUDGET`].
    let mut reask_until: Option<std::time::Instant> = None;
    // This walk's own credentials, read at its first lasting refusal. See
    // [`Credentials`].
    let mut reader: Option<Option<Credentials>> = None;

    'processes: for entry in processes {
        // A `/proc` this process cannot enumerate is a blind spot, not an empty
        // machine; and an enumeration that failed once cannot be trusted to
        // go on, so the walk stops listing here.
        let Ok(entry) = entry else {
            note_blind_spot(&mut blind_spots, BlindSpot::Walk);
            break;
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
                        note_blind_spot(&mut blind_spots, BlindSpot::Process(pid));
                        continue 'processes;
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
                        // being torn down or replaced. Measured under process
                        // churn (a parallel build): about one walk in a hundred
                        // met such a process, and a release refused as
                        // `OpenUnknown` a file nothing held (DW-E109-21).
                        //
                        // So ask again, and give the descriptor the answer the
                        // walk would have given it had it arrived a moment
                        // later. See [`ask_a_refused_descriptor_again`].
                        Err(err) if err.kind() == std::io::ErrorKind::PermissionDenied => {
                            match ask_a_refused_descriptor_again(
                                &entry.path(),
                                &fd.path(),
                                &stat_descriptor,
                                *reask_until.get_or_insert_with(|| {
                                    std::time::Instant::now() + REFUSED_DESCRIPTORS_BUDGET
                                }),
                            ) {
                                Reasked::Answered(open) => open,
                                Reasked::DescriptorGone => continue,
                                Reasked::ProcessGone => continue 'processes,
                                Reasked::Refused => {
                                    // A refusal the kernel's own rule
                                    // explains is a table this walk is not
                                    // permitted to read: the documented
                                    // narrowing, as for another uid's.
                                    let mine = reader.get_or_insert_with(|| {
                                        Credentials::read(&proc_root.join("self"))
                                    });
                                    if mine.as_ref().is_some_and(|mine| {
                                        Credentials::read(&entry.path())
                                            .is_some_and(|target| mine.is_refused(&target))
                                    }) {
                                        continue 'processes;
                                    }
                                    note_blind_spot(&mut blind_spots, BlindSpot::Process(pid));
                                    continue;
                                }
                            }
                        }
                        // Anything else — ESTALE off a network mount, EIO —
                        // means this descriptor was never compared, so the
                        // walk cannot claim it did not match.
                        Err(_) => {
                            note_blind_spot(&mut blind_spots, BlindSpot::Process(pid));
                            continue;
                        }
                    };
                    if open.ino() == ino && open.dev() == dev {
                        return OpenFileReport {
                            state: OpenFileState::Open,
                            blind_spots,
                        };
                    }
                }
                if pid == own {
                    own_seen = true;
                }
            }
            Err(err) => {
                if unreadable_table_blinds(&entry.path(), &err) {
                    note_blind_spot(&mut blind_spots, BlindSpot::Process(pid));
                }
            }
        }
    }

    if !own_seen {
        // `self` named a pid the enumeration did not produce, or whose
        // descriptor table did not read: the walk never showed that it reads
        // descriptor tables at all.
        note_blind_spot(&mut blind_spots, BlindSpot::Walk);
    }
    if blind_spots.is_empty() {
        OpenFileReport {
            state: OpenFileState::Closed,
            blind_spots,
        }
    } else {
        // A blind spot and no opener: this walk never established that it saw
        // everything it may claim to have seen, so it claims nothing.
        OpenFileReport {
            state: OpenFileState::Unknown,
            blind_spots,
        }
    }
}

/// Record `spot` once: a process with several refused descriptors is one
/// blind spot.
#[cfg(target_os = "linux")]
fn note_blind_spot(blind_spots: &mut Vec<BlindSpot>, spot: BlindSpot) {
    if !blind_spots.contains(&spot) {
        blind_spots.push(spot);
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

/// The credentials the kernel weighs before it lets one process read another's
/// descriptors, as `<pid>/status` gives them.
///
/// procfs answers `stat` on `<pid>/fd/<n>` only after
/// `ptrace_may_access(PTRACE_MODE_READ_FSCREDS)`, and that check refuses for
/// as long as the target keeps these credentials: the reader's fsuid and fsgid
/// must equal the target's real, effective and saved ids, and the target's
/// permitted capabilities must lie within the reader's effective ones
/// (`kernel/ptrace.c`, `security/commoncap.c`). Such a process is the same kind
/// of process `<pid>/fd`'s mode keeps out when its owner is another uid: one
/// whose descriptor table this walk is not permitted to read. Two everyday
/// shapes meet it with the owner's own uid:
///
/// * a capability raised by a NixOS `security.wrappers` entry, such as the
///   `cap_ipc_lock` NixOS's `services.gnome.gnome-keyring` gives the
///   `gnome-keyring-daemon` it starts through `/run/wrappers/bin`: its table
///   lists, but every descriptor in it refuses;
/// * a process of the same user started under another primary group.
///
/// Read only once a refusal has outlasted the asks this walk gives it, so a
/// process in passage (`exec`, exit) is asked again first, and the rule only
/// ever names a refusal the kernel keeps making while these credentials hold.
#[cfg(target_os = "linux")]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Credentials {
    /// Real, effective, saved and filesystem uid.
    uids: [u32; 4],
    /// Real, effective, saved and filesystem gid.
    gids: [u32; 4],
    permitted: u64,
    effective: u64,
}

#[cfg(target_os = "linux")]
impl Credentials {
    /// `CAP_SYS_PTRACE`: a reader holding it is refused for no credential.
    const CAP_SYS_PTRACE: u64 = 1 << 19;

    /// `<pid_dir>/status`'s credentials; `None` when it does not read or is
    /// missing a line, which explains no refusal.
    fn read(pid_dir: &Path) -> Option<Self> {
        Self::parse(&std::fs::read_to_string(pid_dir.join("status")).ok()?)
    }

    fn parse(status: &str) -> Option<Self> {
        let field = |name: &str| {
            status
                .lines()
                .find_map(|line| line.strip_prefix(name)?.strip_prefix(':'))
                .map(str::trim)
        };
        let ids = |name: &str| -> Option<[u32; 4]> {
            let mut ids = field(name)?.split_whitespace().map(str::parse::<u32>);
            let parsed = [
                ids.next()?.ok()?,
                ids.next()?.ok()?,
                ids.next()?.ok()?,
                ids.next()?.ok()?,
            ];
            ids.next().is_none().then_some(parsed)
        };
        let caps = |name: &str| u64::from_str_radix(field(name)?, 16).ok();
        Some(Self {
            uids: ids("Uid")?,
            gids: ids("Gid")?,
            permitted: caps("CapPrm")?,
            effective: caps("CapEff")?,
        })
    }

    /// Whether the kernel refuses this reader every look at `target`'s
    /// descriptors, for as long as both keep these credentials.
    fn is_refused(&self, target: &Self) -> bool {
        if self.effective & Self::CAP_SYS_PTRACE != 0 {
            return false;
        }
        let [.., fsuid] = self.uids;
        let [.., fsgid] = self.gids;
        target.uids[..3].iter().any(|&uid| uid != fsuid)
            || target.gids[..3].iter().any(|&gid| gid != fsgid)
            || target.permitted & !self.effective != 0
    }
}

/// How many times [`ask_a_refused_descriptor_again`] asks before it calls a
/// refusal genuine, and how long it lets the process move on between asks.
///
/// An `exec` or an exit is over in microseconds on an idle machine and in a
/// scheduler slice or two on a loaded one, so a process in passage normally
/// answers within these asks. Running out of them proves nothing about the
/// process; it only means this walk could not compare the descriptor and must
/// stay conservative.
#[cfg(target_os = "linux")]
const REFUSED_DESCRIPTOR_ASKS: u32 = 8;
#[cfg(target_os = "linux")]
const REFUSED_DESCRIPTOR_PAUSE: std::time::Duration = std::time::Duration::from_millis(2);

/// How long one walk spends asking refused descriptors again, all of them
/// together, counted from its first refusal.
///
/// The asks above bound one descriptor; this bounds the walk, which may meet
/// any number of them. Once it is spent, every further refusal is a blind spot
/// without being asked again — `Unknown`, never `Closed` (AD-125).
#[cfg(target_os = "linux")]
const REFUSED_DESCRIPTORS_BUDGET: std::time::Duration = std::time::Duration::from_millis(50);

/// What asking a refused descriptor again settled.
#[cfg(target_os = "linux")]
enum Reasked {
    /// The descriptor answered this time: compare it like any other.
    Answered(std::fs::Metadata),
    /// The descriptor closed in the meantime; it holds nothing.
    DescriptorGone,
    /// The table no longer reads, and [`unreadable_table_blinds`] says the
    /// process holds nothing the walk could claim to see.
    ProcessGone,
    /// Still refused while the table reads, or the table failed in a way that
    /// blinds the walk: this descriptor was never compared.
    Refused,
}

/// Ask a descriptor whose `stat` was refused again, after its table.
///
/// A refusal while the table still lists is what a process in passage looks
/// like: procfs checks ptrace access on the magic link, and a task caught
/// mid-`exec` or mid-exit fails it for a moment while its table, a plain
/// directory, still reads. Answering `Unknown` on the first refusal refuses a
/// release for as long as an `exec` takes — and a holder such as
/// `sh -c 'exec 3<file; exec sleep 30'` keeps the file open across its own
/// `exec`, so the same refusal can also hide the opener itself. So each ask
/// first reads the table (gone or not ours ends it, as it
/// does for every unreadable table), then the descriptor itself: an answer is
/// compared, a vanished descriptor holds nothing, and only a refusal that
/// outlasts every ask — or `until`, the walk's budget for asking again — is
/// genuine and stays `Unknown`. Never `Closed`: a descriptor this walk could
/// not compare may be the opener (AD-125).
#[cfg(target_os = "linux")]
fn ask_a_refused_descriptor_again(
    pid_dir: &Path,
    descriptor: &Path,
    stat_descriptor: &impl Fn(&Path) -> std::io::Result<std::fs::Metadata>,
    until: std::time::Instant,
) -> Reasked {
    for ask in 0..REFUSED_DESCRIPTOR_ASKS {
        let left = until.saturating_duration_since(std::time::Instant::now());
        if left.is_zero() {
            return Reasked::Refused;
        }
        if ask > 0 {
            std::thread::sleep(REFUSED_DESCRIPTOR_PAUSE.min(left));
        }
        if let Err(again) = std::fs::read_dir(pid_dir.join("fd")) {
            return if unreadable_table_blinds(pid_dir, &again) {
                Reasked::Refused
            } else {
                Reasked::ProcessGone
            };
        }
        match stat_descriptor(descriptor) {
            Ok(open) => return Reasked::Answered(open),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                return Reasked::DescriptorGone;
            }
            Err(err) if err.kind() == std::io::ErrorKind::PermissionDenied => {}
            Err(_) => return Reasked::Refused,
        }
    }
    Reasked::Refused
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

    /// The real probe's answer for a file nothing holds: `Closed`, unless the
    /// walk met a process this test may not inspect.
    ///
    /// GitHub's ubuntu runner has one: the runner user's own `systemd --user`
    /// refuses `stat` on its descriptor 0 on every walk, and there `Unknown` is
    /// the right answer (AD-125), not a failure. The walk's own report decides
    /// which answer is owed, and a run that met a blind spot prints which
    /// process it was. A walk that answers `Unknown` without naming a process
    /// fails: this host's procfs reads, so the walk itself was never blind. The
    /// `Closed` decision itself is proven over fixture roots
    /// (`a_permanent_blind_spot_outlasts_the_holder`).
    #[cfg(target_os = "linux")]
    fn assert_closed_unless_blind(path: &Path, why: &str) {
        let report = probe_open_file_report(path);
        assert!(
            !report.blind_spots.contains(&BlindSpot::Walk),
            "this host's procfs reads, so the walk itself may not be blind: {report:?}"
        );
        if report.blind_spots.is_empty() {
            assert_eq!(report.state, OpenFileState::Closed, "{why}");
        } else {
            assert_eq!(
                report.state,
                OpenFileState::Unknown,
                "a blind spot refuses `Closed`: {report:?}"
            );
            for spot in &report.blind_spots {
                eprintln!("blind spot on this host: {spot:?} comm={:?}", spot.comm());
            }
        }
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
        assert_closed_unless_blind(
            &path,
            "and with nothing holding it the release must be allowed to proceed",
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

        assert_closed_unless_blind(
            &path,
            "the walk completed and saw this process, so it may say so",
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
        assert_closed_unless_blind(
            &other_path,
            "identity is dev+ino, so the twin is releasable while its double is held",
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

    /// A descriptor refused once, on a table that still reads, and then
    /// answered, is compared on its answer: `Open` when it is the target.
    ///
    /// The shape of a holder caught in passage — `sh -c 'exec 3<file; exec
    /// sleep 30'` mid-`exec`, its table listing and its magic links refusing
    /// for a moment. Fails for a walk that answers `Unknown` on the first
    /// refusal of a table that still reads, and for a re-ask that clears
    /// an answered descriptor as if it held nothing.
    #[test]
    #[cfg(target_os = "linux")]
    fn a_descriptor_refused_in_passage_and_then_answered_is_compared() {
        let work = tempfile::tempdir().expect("temp dir");
        let file = work.path().join("clip.mp4");
        std::fs::write(&file, b"content").expect("write");
        let other = work.path().join("other.mp4");
        std::fs::write(&other, b"other").expect("write other");

        let root = answerable_proc_root(&work.path().join("proc"));
        let passing = root.join("1234");
        std::fs::create_dir_all(passing.join("fd")).expect("the passing pid directory");
        std::fs::write(passing.join("stat"), "1234 (sh) R 1 1 1 0\n").expect("write stat");
        let descriptor = passing.join("fd").join("3");
        std::fs::write(&descriptor, b"").expect("descriptor 3");

        // `held` is what descriptor 3 resolves to once the passage is over.
        let walk = |held: &Path| {
            let asks = std::cell::Cell::new(0_u32);
            let observed = open_file_state_under_proc_with(&root, &file, |path| {
                if path == descriptor {
                    asks.set(asks.get() + 1);
                    if asks.get() == 1 {
                        return Err(std::io::Error::from(std::io::ErrorKind::PermissionDenied));
                    }
                    return std::fs::metadata(held);
                }
                std::fs::metadata(path)
            });
            assert_eq!(asks.get(), 2, "refused once, then asked once more");
            observed
        };
        assert_eq!(
            walk(&file),
            OpenFileState::Open,
            "a process that held the file through its exec holds it"
        );
        assert_eq!(
            walk(&other),
            OpenFileState::Closed,
            "a descriptor that answered on another file is one that did not match"
        );
    }

    /// A descriptor refused while its table reads and then closed holds
    /// nothing; the walk goes on to an answer.
    ///
    /// Fails for a re-ask that refuses whenever the descriptor does not answer
    /// with metadata.
    #[test]
    #[cfg(target_os = "linux")]
    fn a_descriptor_refused_and_then_closed_holds_nothing() {
        let work = tempfile::tempdir().expect("temp dir");
        let file = work.path().join("clip.mp4");
        std::fs::write(&file, b"content").expect("write");

        let root = answerable_proc_root(&work.path().join("proc"));
        let closing = root.join("1234");
        std::fs::create_dir_all(closing.join("fd")).expect("the closing pid directory");
        std::fs::write(closing.join("stat"), "1234 (sh) R 1 1 1 0\n").expect("write stat");
        let descriptor = closing.join("fd").join("3");
        std::fs::write(&descriptor, b"").expect("descriptor 3");

        let observed = open_file_state_under_proc_with(&root, &file, |path| {
            if path == descriptor {
                if descriptor.exists() {
                    std::fs::remove_file(&descriptor).expect("the descriptor closes");
                    return Err(std::io::Error::from(std::io::ErrorKind::PermissionDenied));
                }
                return Err(std::io::Error::from(std::io::ErrorKind::NotFound));
            }
            std::fs::metadata(path)
        });
        assert_eq!(observed, OpenFileState::Closed);
    }

    /// An opener the walk can see is `Open` even when a blind spot comes
    /// before it in the process table; the blind spot alone stays `Unknown`.
    ///
    /// Fails for a walk that stops at the first blind spot: a process whose
    /// descriptor stays refused, listed before the holder, makes a file a
    /// readable process holds read as `Unknown` instead of `Open`. The roles
    /// are dealt in the order the walk will list the two tables, so the blind
    /// one is always met first.
    #[test]
    #[cfg(target_os = "linux")]
    fn a_blind_spot_before_the_opener_does_not_hide_it() {
        let work = tempfile::tempdir().expect("temp dir");
        let file = work.path().join("clip.mp4");
        std::fs::write(&file, b"content").expect("write");

        let root = answerable_proc_root(&work.path().join("proc"));
        for pid in ["1234", "5678"] {
            std::fs::create_dir_all(root.join(pid).join("fd")).expect("a pid directory");
            std::fs::write(
                root.join(pid).join("stat"),
                format!("{pid} (p) S 1 1 1 0\n"),
            )
            .expect("write stat");
            std::fs::write(root.join(pid).join("fd").join("3"), b"").expect("descriptor 3");
        }
        let listed: Vec<PathBuf> = std::fs::read_dir(&root)
            .expect("list the root")
            .map(|entry| entry.expect("an entry").path())
            .filter(|path| path.ends_with("1234") || path.ends_with("5678"))
            .collect();
        let blind = listed[0].join("fd").join("3");
        let opener = listed[1].join("fd").join("3");

        let walk = |opener_holds: bool| {
            let blind_asked = std::cell::Cell::new(false);
            let observed = open_file_state_under_proc_with(&root, &file, |path| {
                if path == blind {
                    blind_asked.set(true);
                    return Err(std::io::Error::from(std::io::ErrorKind::PermissionDenied));
                }
                if path == opener && opener_holds {
                    assert!(blind_asked.get(), "the blind spot is met before the opener");
                    return std::fs::metadata(&file);
                }
                std::fs::metadata(path)
            });
            assert!(blind_asked.get(), "the walk met the blind spot");
            observed
        };
        assert_eq!(
            walk(true),
            OpenFileState::Open,
            "a process the walk can see holding the file holds it"
        );
        assert_eq!(
            walk(false),
            OpenFileState::Unknown,
            "with no opener found, a blind spot still refuses `Closed`"
        );
    }

    /// A blind spot that never clears outlasts the holder: once the holder is
    /// gone the answer is `Unknown`, naming the blind process; with no blind
    /// spot the same departure answers `Closed`, naming none.
    ///
    /// The shape of GitHub's ubuntu runner, where the runner user's own
    /// `systemd --user` refuses `stat` on its descriptors on every walk. Fails
    /// for a walk that drops a blind spot once the opener it found is gone
    /// (`Closed` over a process it never compared), and for a report that does
    /// not name the process it could not see.
    #[test]
    #[cfg(target_os = "linux")]
    fn a_permanent_blind_spot_outlasts_the_holder() {
        let work = tempfile::tempdir().expect("temp dir");
        let file = work.path().join("clip.mp4");
        std::fs::write(&file, b"content").expect("write");

        let root = answerable_proc_root(&work.path().join("proc"));
        for pid in ["1422", "5678"] {
            std::fs::create_dir_all(root.join(pid).join("fd")).expect("a pid directory");
            std::fs::write(
                root.join(pid).join("stat"),
                format!("{pid} (p) S 1 1 1 0\n"),
            )
            .expect("write stat");
        }
        let blind = root.join("1422").join("fd").join("0");
        std::fs::write(&blind, b"").expect("the blind descriptor");
        let holder = root.join("5678");
        let held = holder.join("fd").join("3");
        std::fs::write(&held, b"").expect("the holder's descriptor");

        let walk = |blind_refuses: bool| {
            open_file_report_under_proc_with(&root, &file, |path| {
                if path == blind && blind_refuses {
                    return Err(std::io::Error::from(std::io::ErrorKind::PermissionDenied));
                }
                if path == held {
                    return std::fs::metadata(&file);
                }
                std::fs::metadata(path)
            })
        };
        assert_eq!(
            walk(true).state,
            OpenFileState::Open,
            "the holder is seen past the blind spot"
        );

        std::fs::remove_dir_all(&holder).expect("the holder exits");
        assert_eq!(
            walk(true),
            OpenFileReport {
                state: OpenFileState::Unknown,
                blind_spots: vec![BlindSpot::Process(1422)],
            },
            "the holder is gone but the blind process was never compared"
        );
        assert_eq!(
            walk(false),
            OpenFileReport {
                state: OpenFileState::Closed,
                blind_spots: Vec::new(),
            },
            "with nothing refused, the holder's departure releases the file"
        );
    }

    /// `<pid>/status` as procfs writes it, cut to the lines [`Credentials`]
    /// reads, every id of each kind equal.
    #[cfg(target_os = "linux")]
    fn status(uid: u32, gid: u32, permitted: u64, effective: u64) -> String {
        format!(
            "Name:\tp\nUid:\t{uid}\t{uid}\t{uid}\t{uid}\nGid:\t{gid}\t{gid}\t{gid}\t{gid}\n\
             CapInh:\t0000000000000000\nCapPrm:\t{permitted:016x}\nCapEff:\t{effective:016x}\n"
        )
    }

    /// A descriptor the kernel refuses for the holder's credentials is one
    /// this walk is not permitted to read: `Closed`, naming no blind spot, as
    /// for another uid's table — and only then.
    ///
    /// The shape of a NixOS desktop: `gnome-keyring-daemon`, started through
    /// `/run/wrappers/bin` with `cap_ipc_lock`, runs as the person's own uid
    /// and its table lists, but procfs refuses `stat` on every descriptor in
    /// it, so every walk answered `Unknown` and a file deleted on another
    /// device never left this one. Fails for a walk that blinds on a refusal
    /// the kernel's credential rule explains, and for one that narrows a
    /// refusal the rule does not explain (same credentials, a reader holding
    /// the capability or `CAP_SYS_PTRACE`, an unreadable `status`).
    #[test]
    #[cfg(target_os = "linux")]
    fn a_refusal_the_holders_credentials_explain_is_not_a_blind_spot() {
        const CAP_IPC_LOCK: u64 = 1 << 14;
        const CAP_SYS_PTRACE: u64 = 1 << 19;

        let work = tempfile::tempdir().expect("temp dir");
        let file = work.path().join("retire.md");
        std::fs::write(&file, b"soon gone").expect("write");
        let root = answerable_proc_root(&work.path().join("proc"));
        let me = root.join(std::process::id().to_string());
        let keyring = root.join("1422");
        std::fs::create_dir_all(keyring.join("fd")).expect("a pid directory");
        let refused = keyring.join("fd").join("0");
        std::fs::write(&refused, b"").expect("the refused descriptor");

        let walk = |reader: Option<String>, target: Option<String>| {
            for (dir, status) in [(&me, reader), (&keyring, target)] {
                let path = dir.join("status");
                match status {
                    Some(status) => std::fs::write(&path, status).expect("write status"),
                    None => {
                        let _ = std::fs::remove_file(&path);
                    }
                }
            }
            open_file_report_under_proc_with(&root, &file, |path| {
                if path == refused {
                    return Err(std::io::Error::from(std::io::ErrorKind::PermissionDenied));
                }
                std::fs::metadata(path)
            })
        };
        let closed = OpenFileReport {
            state: OpenFileState::Closed,
            blind_spots: Vec::new(),
        };
        let blind = OpenFileReport {
            state: OpenFileState::Unknown,
            blind_spots: vec![BlindSpot::Process(1422)],
        };

        assert_eq!(
            walk(
                Some(status(1000, 100, 0, 0)),
                Some(status(1000, 100, CAP_IPC_LOCK, CAP_IPC_LOCK))
            ),
            closed,
            "a capability this walk lacks: the kernel refuses for as long as it is held"
        );
        assert_eq!(
            walk(
                Some(status(1000, 100, 0, 0)),
                Some(status(1000, 1001, 0, 0))
            ),
            closed,
            "another primary group: the kernel refuses for as long as it is held"
        );
        assert_eq!(
            walk(Some(status(1000, 100, 0, 0)), Some(status(1000, 100, 0, 0))),
            blind,
            "the same credentials explain no refusal"
        );
        assert_eq!(
            walk(
                Some(status(1000, 100, CAP_IPC_LOCK, CAP_IPC_LOCK)),
                Some(status(1000, 100, CAP_IPC_LOCK, CAP_IPC_LOCK))
            ),
            blind,
            "a capability this walk holds too explains no refusal"
        );
        assert_eq!(
            walk(
                Some(status(1000, 100, CAP_SYS_PTRACE, CAP_SYS_PTRACE)),
                Some(status(1000, 1001, CAP_IPC_LOCK, CAP_IPC_LOCK))
            ),
            blind,
            "a reader with CAP_SYS_PTRACE is refused for no credential"
        );
        assert_eq!(
            walk(Some(status(1000, 100, 0, 0)), None),
            blind,
            "credentials that do not read explain nothing"
        );
        assert_eq!(
            walk(None, Some(status(1000, 100, CAP_IPC_LOCK, CAP_IPC_LOCK))),
            blind,
            "nor do the walk's own"
        );

        let holder = root.join("5678");
        std::fs::create_dir_all(holder.join("fd")).expect("a pid directory");
        std::os::unix::fs::symlink(&file, holder.join("fd").join("3")).expect("the holder");
        assert_eq!(
            walk(
                Some(status(1000, 100, 0, 0)),
                Some(status(1000, 100, CAP_IPC_LOCK, CAP_IPC_LOCK))
            )
            .state,
            OpenFileState::Open,
            "a process the walk may not read hides no other process's opener"
        );
    }

    /// This host's own `status` reads as [`Credentials`], so the rule is live
    /// on a real procfs and not only over fixtures. Fails for a parser that
    /// misses procfs's real layout, which would leave every refusal a blind
    /// spot again.
    #[test]
    #[cfg(target_os = "linux")]
    fn this_hosts_own_status_reads_as_credentials() {
        if !procfs_is_readable() {
            return;
        }
        let mine = Credentials::read(&Path::new(PROC_ROOT).join("self"))
            .expect("procfs's own status carries every credential line");
        assert_eq!(
            Credentials::read(&Path::new(PROC_ROOT).join(std::process::id().to_string())),
            Some(mine),
            "self and this pid are one process"
        );
    }

    /// A walk that meets many refused descriptors stops asking them again once
    /// its budget is spent, and every one it could not compare is a blind spot.
    ///
    /// Sixty-four processes, each with one descriptor refused on every ask. A
    /// walk that gives each its full asks spends sixty-four times the pauses —
    /// about a second here, and without bound as the table grows — and asks
    /// `64 × (1 + REFUSED_DESCRIPTOR_ASKS)` times. Within the budget a few
    /// descriptors are asked again at most (each re-ask after the first waits a
    /// pause), so the count stays well under two asks per descriptor on any
    /// machine. Fails for a walk with no budget across descriptors, and for one
    /// that answers `Closed` or drops a refusal once the budget is spent.
    #[test]
    #[cfg(target_os = "linux")]
    fn a_walk_full_of_refusals_spends_a_bounded_time_asking_again() {
        const PROCESSES: u32 = 64;

        let work = tempfile::tempdir().expect("temp dir");
        let file = work.path().join("clip.mp4");
        std::fs::write(&file, b"content").expect("write");

        let root = answerable_proc_root(&work.path().join("proc"));
        let pids: Vec<u32> = (0..PROCESSES).map(|n| 4_100_000 + n).collect();
        for pid in &pids {
            let dir = root.join(pid.to_string());
            std::fs::create_dir_all(dir.join("fd")).expect("a pid directory");
            std::fs::write(dir.join("stat"), format!("{pid} (p) S 1 1 1 0\n")).expect("write stat");
            std::fs::write(dir.join("fd").join("3"), b"").expect("descriptor 3");
        }

        let asks = std::cell::Cell::new(0_u32);
        let report = open_file_report_under_proc_with(&root, &file, |path| {
            if path.ends_with("fd/3") {
                asks.set(asks.get() + 1);
                return Err(std::io::Error::from(std::io::ErrorKind::PermissionDenied));
            }
            std::fs::metadata(path)
        });

        assert_eq!(report.state, OpenFileState::Unknown);
        let mut blind: Vec<BlindSpot> = report.blind_spots.clone();
        blind.sort_by_key(|spot| match spot {
            BlindSpot::Process(pid) => *pid,
            BlindSpot::Walk => 0,
        });
        assert_eq!(
            blind,
            pids.iter()
                .map(|pid| BlindSpot::Process(*pid))
                .collect::<Vec<_>>(),
            "every refusal past the budget is still a blind spot"
        );
        assert!(
            asks.get() < 2 * PROCESSES,
            "{} asks for {PROCESSES} refused descriptors: the walk kept asking past its budget",
            asks.get()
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

    #[test]
    fn dev_ino_matches_u32_handles_sign_extended_darwin_dev_t() {
        // Positive dev_t matches normally.
        assert!(super::dev_ino_matches_u32(0x0100_0004, 42, 0x0100_0004, 42));
        assert_eq!(super::dev_u32(0x0100_0004), 0x0100_0004);

        // Bit-31-set i32 dev_t sign-extended into u64 by std MetadataExt::dev()
        // must still match libproc's zero-extended u32 vst_dev.
        let sign_extended_max = (-1_i32) as i64 as u64;
        assert_eq!(sign_extended_max, 0xffff_ffff_ffff_ffff);
        assert_eq!(super::dev_u32(sign_extended_max), u32::MAX);
        assert!(super::dev_ino_matches_u32(
            sign_extended_max,
            99,
            u32::MAX,
            99,
        ));

        let high_bit_raw: u32 = 0x8000_0001;
        let sign_extended_high = (high_bit_raw as i32) as i64 as u64;
        assert_eq!(sign_extended_high, 0xffff_ffff_8000_0001);
        assert_eq!(super::dev_u32(sign_extended_high), high_bit_raw);
        assert!(super::dev_ino_matches_u32(
            sign_extended_high,
            7,
            high_bit_raw,
            7,
        ));

        // Mismatched dev or ino must not match.
        assert!(!super::dev_ino_matches_u32(
            sign_extended_high,
            7,
            high_bit_raw + 1,
            7,
        ));
        assert!(!super::dev_ino_matches_u32(
            sign_extended_high,
            7,
            high_bit_raw,
            8,
        ));
    }
}
