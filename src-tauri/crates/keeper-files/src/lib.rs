//! A domain's drives, read from its replica, with files fetched on demand
//! (story 116.4). The tree is the replica's `files_entries` rows: a folder
//! is listed by `parent_id`, a path is derived by walking `parent_id` to the
//! drive's root and joined only through `keeper-paths`, and a typed path is
//! resolved segment by segment under the stored fold (DF/AD-10, G-11). A
//! file's bytes are fetched only when asked for, into a device-local cache
//! keyed by content id — never inside the replica's SQLite file (DF/AD-13) —
//! and a put uploads its bytes, then commits `files.put`; offline it waits
//! in a device-local queue and is committed on the next flush.
//!
//! A byte grant names the operation's location, not just its digest. Creates
//! name the parent and leaf; replacements name the existing entry. Queue replay
//! uses the stored operation. Cold reads name the entry or the proposal revision
//! together with the content id, including when a signed URL is renewed.
//! A direct put leaves its single staging plan open for verification by the
//! naming command. A proposal or multipart upload needs confirmed placement:
//! `verifying` retains the plan and never submits the command.
//! A queued source keeps its multipart plan in a request-specific handoff until
//! the queue durably records placement. If that write fails, a later flush
//! recovers the same plan before opening the source, even after deletion.
//! If the server
//! hides a completed plan and does not attest presence to this caller, the
//! client reports `files.placement_pending` rather than treating 404 as success.
//!
//! - [`tree`]: the listing view model, drives, folders, paths.
//! - [`cache`]: the content-addressed cache and its digest check.
//! - [`queue`]: the puts waiting for their commit.
//! - [`review`]: proposals, decisions, acknowledgements, reversals and
//!   history (story 116.6): a proposal's bytes go up through the upload
//!   grant before `files.propose`, an open revision's come down through the
//!   download grant; the proposer's own revisions are read from the replica.
//! - [`versions`]: a file's versions (graph-modules E09): the list with the names
//!   a person gave, the bytes of one, one put back as the newest; and [`Files::copy`],
//!   a new file that holds the same, which a variant starts from.
//! - [`old_versions`]: which old versions the server lists to go, which went, and
//!   the owner's start of their removal (D-97).
//! - [`local`]: pinned, cached, placeholder (story 119.1): a drive's folder on
//!   this device, the files materialized there, pins, release and leaving.
//! - [`graph`]: a listing's graph node and tags, from replicated rows.
//! - [`facts`]: a listing's facts (story 122.6), from replicated rows.
//! - [`writeback`]: a pinned folder is real files (story 119.2): a watcher
//!   and the completeness gate per drive folder; what a person saves, moves
//!   or deletes there is uploaded, then named in the manifest.
//! - [`sync_view`]: the Sync view of the drives this device holds (each
//!   domain's link, its waiting puts, each drive's holdings and write-back),
//!   and what *Sync now* did.
//! - [`mirror`]: a folder that follows something outside (graph-modules E11):
//!   a change list with staged bytes becomes the folder's content.
//! - [`editor`]: which bytes keeper's own editor wrote, so the mark of a
//!   person's own writing goes before any other come (D-59, D-64).
//! - [`recordings`]: the recordings each drive's rows name, here or not.
//! - [`organise`]: a writable drive from the Files pane: an upload planned
//!   then run, rename, delete, a new folder, a file brought here to open.
//! - [`picked`]: the copies a phone makes of the files a person picks, and
//!   when each may go.
//! - [`Files`]: one domain of one server, as one device holds it.
//!
//! An implementation (DF/AD-2/3): it depends on the files contract, the
//! ports and the two leaves (`keeper-paths`, `keeper-folder`) only.

mod across;
pub mod after_stop;
pub mod cache;
mod command;
mod copy;
pub mod editor;
pub mod facts;
mod fetch;
mod folder;
pub mod graph;
mod keep;
#[cfg(feature = "module")]
pub mod live;
#[cfg(feature = "module")]
pub mod live_draft;
#[cfg(feature = "module")]
pub mod live_editor;
#[cfg(feature = "module")]
pub mod live_join;
mod live_tree;
#[cfg(feature = "module")]
pub mod live_waiting;
pub mod local;
pub mod log;
#[cfg(test)]
pub(crate) mod meanwhile;
pub mod mirror;
/// The module of keeper's runtime (story 123.7), behind the `module` feature.
#[cfg(feature = "module")]
pub mod module;
mod moved;
pub mod old_versions;
pub mod organise;
mod outside;
#[cfg(feature = "module")]
mod page_lines;
pub mod picked;
mod put;
pub mod queue;
pub mod quiet;
pub mod read_only;
pub mod readers;
pub mod readonly;
pub mod recordings;
pub mod review;
pub mod sync_view;
pub mod tree;
pub mod unreadable_drafts;
pub mod unsent;
pub mod versions;
pub mod writeback;
#[cfg(test)]
mod writeback_seam_tests;

use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex, PoisonError};
use std::time::Duration;

use keeper_files_api::refusal::Code;
use keeper_files_api::DomainRef;
use keeper_folder::stability::FileSample;
use keeper_ports::transfer::ScopedFileTransfer;
use keeper_ports::written::WrittenMarks;
use keeper_ports::{ReplicaError, Source, Unit, WindowBase};
use serde_json::Value;

pub use copy::Copied;
pub use fetch::Fetched;
pub use keep::{KeepReport, KeepRule};
pub use local::MarkCleanup;
pub use old_versions::{OldPage, Started};
pub use put::{Dropped, PutOutcome, PutReport, Relies};
pub use review::{Change, Committed, Opened, Proposed};
pub use tree::{Listed, Listing};
pub use versions::{Restored, VersionsPage};

use crate::cache::Cache;
use crate::local::{LocalStore, Probes};
use crate::queue::Queue;

/// The scope variable of a drive's entries (`<domain>/<drive>`).
pub const DRIVE_VARIABLE: &str = "files_drive";
/// The scope variable of a domain's head (its drives).
pub const DOMAIN_VARIABLE: &str = "files_domain";
/// The scope variable of a caller's own receipts.
pub const CLIENT_VARIABLE: &str = "files_client";
/// The scope variable of a proposer's own proposal revisions.
pub const PROPOSAL_VARIABLE: &str = "files_proposal";
/// The scope variable of a reviewer's proposal inbox.
pub const REVIEWER_VARIABLE: &str = "files_reviewer";
/// The scope variable of a domain's entry sources (`files_entry_sources`):
/// granted to agent instances and tools, never to a person.
pub const SOURCES_VARIABLE: &str = "files_sources";

/// A caller's client scope: `<a>:<actor_id><c>:<client_id>`, `a` and `c`
/// the UTF-8 byte lengths of each id (`syncular/README.md`, the client
/// scope; `files_client` is each caller's own `(actor, client)`).
#[must_use]
pub fn client_scope(actor_id: &str, client_id: &str) -> String {
    format!(
        "{}:{actor_id}{}:{client_id}",
        actor_id.len(),
        client_id.len()
    )
}

/// The units a replica of `domain` holds before it knows its drives: the
/// domain's head and this device's own receipts. Each drive is subscribed
/// once the head names it ([`Files::subscribe_drives`]).
#[must_use]
pub fn units(domain: &str, actor: &str, client: &str) -> Vec<Unit> {
    vec![
        Unit::of(DOMAIN_VARIABLE, domain),
        Unit::of(CLIENT_VARIABLE, &client_scope(actor, client)),
        Unit::of(PROPOSAL_VARIABLE, actor),
        Unit::of(REVIEWER_VARIABLE, actor),
        // A listing's node and tags (119.1, AC13): rows only, no graph query.
        Unit::of(graph::GRAPH_VARIABLE, domain),
        // A listing's facts (122.6): `<domain>` only, never a marker. Not on
        // the phone.
        #[cfg(not(any(target_os = "ios", target_os = "android")))]
        facts::unit(domain),
    ]
}

/// What a `get`, `put` or `ls` names: a drive and a path in it, or an
/// entry by its id.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    /// A drive's name and a drive-relative path (`""` is the root).
    Path { drive: String, path: String },
    /// An entry's id.
    Entry(String),
}

/// Why a files call did not do what it was asked.
#[derive(Debug, thiserror::Error)]
pub enum FilesError {
    /// `keeper-paths` refused the typed path; nothing was read or sent.
    #[error("path refused: {0}")]
    PathRefused(String),
    /// The name a put would give is not a name the contract admits.
    #[error("name refused: {0}")]
    NameRefused(String),
    /// No live entry, or no drive, answers the target.
    #[error("not found: {0}")]
    NotFound(String),
    /// The target is a file where a folder was asked for.
    #[error("not a folder: {0}")]
    NotAFolder(String),
    /// The target is a folder where a file was asked for.
    #[error("not a file: {0}")]
    NotAFile(String),
    /// The bytes are not on this device and it has no route to the store.
    #[error("offline: {0}")]
    Offline(String),
    /// The server refused the change for good (a refusal code of the
    /// contract other than `conflict`), and its detail.
    #[error("refused: {code:?}")]
    Refused { code: Code, detail: Option<Value> },
    /// The command was sent, but its receipt did not reach the replica within
    /// `receipt_wait`.
    #[error("sent; no receipt yet: {0}")]
    Unanswered(String),
    /// A row of the replica does not have the contract's shape.
    #[error("unreadable row: {0}")]
    Row(String),
    /// The file holds a note its person wrote in keeper, and the graph did not
    /// let keeper say that it is theirs no longer: other bytes would pass for
    /// their own words (D-59).
    #[error("{0}")]
    Marked(String),
    /// The cache, the queue or a local file could not be read or written.
    #[error("storage: {0}")]
    Storage(String),
    #[error(transparent)]
    Replica(#[from] ReplicaError),
    /// keeper did not fetch, publish or let go of a file's bytes here, and
    /// why (119.1).
    #[error("{}", .0.sentence())]
    Local(keeper_files_api::local::LocalRefusal),
    /// A release pass the drive's mode declined (119.1).
    #[error("{}", .0.sentence())]
    Declined(keeper_files_api::local::Declined),
    /// The entry at this path is labelled (its `sources` is not empty,
    /// ruling 56): a reader with no label is granted no byte of it, so it is
    /// left out.
    #[error("{0} is a labelled entry: left out")]
    Labelled(String),
    /// A capped fetch was asked for on a cache whose capped fetch this same
    /// thread is already running (119.6): a `get`'s progress callback called
    /// back into a capped fetch on the same cache. Refused at once, since
    /// waiting for the cache-wide lock would wait for itself.
    #[error("a capped fetch on the cache {0} is already running on this thread")]
    Reentrant(String),
    /// The file is not at the revision the caller's change was made from
    /// (`revision`: the one it has, `None` when it is gone or not known), or
    /// newer bytes of it still wait on this device. Nothing was written.
    #[error("the file has changed since it was read")]
    Changed {
        entry_id: String,
        revision: Option<String>,
        waiting: bool,
    },
    /// The name a new file was to get is taken. Nothing was written.
    #[error("a file or folder of that name is already there: {0}")]
    Exists(String),
    /// The server does not send this credential the synced file list for the
    /// drive, so paths and entries cannot be resolved from the local replica.
    #[error("{0}")]
    NoFileList(String),
    /// The file is marked private, or could not be read to tell.
    #[error("{}", keeper_private::SENTENCE)]
    Private,
    /// A process on this device holds the file open, so keeper did not remove it.
    #[error("\"{0}\" is open in another program, so keeper did not remove it.")]
    Open(String),
}

impl FilesError {
    pub(crate) fn storage(what: &str, error: &std::io::Error) -> Self {
        Self::Storage(format!("{what}: {error}"))
    }
}

/// The ending of words that were set aside from a live file, until its drive has them as a copy.
pub(crate) const LIVE_COPY_ENDING: &str = "copy";

/// Where a device keeps one domain's files state, beside (never inside) its
/// replica file: the cache, the put queue, the upload plans and the local
/// store (119.1: `materialized`, `pins`, `pending`).
#[derive(Debug, Clone)]
pub struct Layout {
    /// The content-addressed cache's directory.
    pub cache_dir: PathBuf,
    /// The put queue's file.
    pub queue_file: PathBuf,
    /// The upload plans' directory.
    pub plans_dir: PathBuf,
    /// The device-local store's SQLite file.
    pub local_db: PathBuf,
}

impl Layout {
    /// `cache/`, `files-queue.json`, `plans/` and `files.sqlite` under
    /// `state_dir`.
    #[must_use]
    pub fn under(state_dir: &Path) -> Self {
        Self {
            cache_dir: state_dir.join("cache"),
            queue_file: state_dir.join("files-queue.json"),
            plans_dir: state_dir.join("plans"),
            local_db: state_dir.join("files.sqlite"),
        }
    }

    /// How many live files still owe their server something, and copies of them their drive, by
    /// the names of their drafts alone: no text is read and no lock on them taken. One that is
    /// sealed counts too, and one that is damaged until a pass of this process has found that it
    /// stays where it is, whatever keeper does ([`LayoutLocks::left_alone`]). Refuses symlinks at
    /// `live-drafts` or among its entries without creating anything.
    pub fn live_draft_count(&self) -> std::io::Result<usize> {
        let dir = self.live_drafts_dir();
        #[cfg(unix)]
        {
            use std::ffi::OsStr;
            use std::os::unix::ffi::OsStrExt as _;

            use keeper_ports::sealed::{open_folder, LinkedFolder};
            use rustix::fs::{statat, AtFlags, Dir, FileType};
            use rustix::io::Errno;

            let Some(dir_fd) = open_folder(&dir, LinkedFolder::Refused)? else {
                // There is no such folder before the first draft.
                return Ok(0);
            };
            let locks = layout_locks(&self.local_db);
            let left_alone = locks
                .left_alone
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            let mut count = 0;
            for entry in Dir::read_from(&dir_fd)? {
                let entry = entry?;
                let raw_name = entry.file_name();
                if raw_name == c"." || raw_name == c".." {
                    continue;
                }
                let stat = match statat(&dir_fd, raw_name, AtFlags::SYMLINK_NOFOLLOW) {
                    Ok(stat) => stat,
                    // A draft may finish and unlink concurrently during iteration.
                    Err(Errno::NOENT) => continue,
                    Err(errno) => return Err(std::io::Error::from(errno)),
                };
                let kind = FileType::from_raw_mode(stat.st_mode);
                if kind == FileType::Symlink {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::InvalidInput,
                        "live-drafts entry is a symlink",
                    ));
                }
                if kind != FileType::RegularFile {
                    continue;
                }
                let name = OsStr::from_bytes(raw_name.to_bytes());
                if left_alone.has(name) {
                    continue;
                }
                let lower = name.to_string_lossy().to_ascii_lowercase();
                let plain = lower.strip_suffix(keeper_ports::sealed::SEALED_ENDING);
                let (_, ending) = plain.unwrap_or(&lower).rsplit_once('.').unwrap_or_default();
                count += usize::from(ending == "json" || ending == LIVE_COPY_ENDING);
            }
            Ok(count)
        }
        #[cfg(not(unix))]
        {
            match std::fs::symlink_metadata(&dir) {
                Ok(meta) if meta.file_type().is_dir() => {}
                Ok(_) => {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::InvalidInput,
                        "live-drafts is not a real directory",
                    ));
                }
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(0),
                Err(error) => return Err(error),
            }
            let items = match std::fs::read_dir(&dir) {
                Ok(items) => items,
                // There is no such folder before the first draft.
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(0),
                Err(error) => return Err(error),
            };
            let locks = layout_locks(&self.local_db);
            let left_alone = locks
                .left_alone
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            let mut count = 0;
            for item in items {
                let item = item?;
                let ft = item.file_type()?;
                if ft.is_symlink() {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::InvalidInput,
                        "live-drafts entry is a symlink",
                    ));
                }
                if !ft.is_file() {
                    continue;
                }
                let name = item.file_name();
                if left_alone.has(&name) {
                    continue;
                }
                let lower = name.to_string_lossy().to_ascii_lowercase();
                let plain = lower.strip_suffix(keeper_ports::sealed::SEALED_ENDING);
                let (_, ending) = plain.unwrap_or(&lower).rsplit_once('.').unwrap_or_default();
                count += usize::from(ending == "json" || ending == LIVE_COPY_ENDING);
            }
            Ok(count)
        }
    }

    /// Request ids of puts waiting to be sent in this domain's state directory, including any still
    /// laid by from an interrupted rejoin. Reads `laid-by/` before the active queue so a put moving
    /// back in `LaidBy::give_back` is never missed or double-counted, without collapsing entries in
    /// the active queue. Read-only: creates no file, takes no lock, and refuses symlinks.
    pub fn waiting_file_requests(&self) -> Result<Vec<String>, FilesError> {
        let laid = match self.queue_file.parent() {
            Some(state) => local::laid_by::waiting_requests_under(state)?,
            None => Vec::new(),
        };
        let mut active: Vec<String> = queue::Queue::new(self.queue_file.clone())
            .load_readonly_contained()?
            .into_iter()
            .filter(|put| !put.landed)
            .map(|put| put.request_id)
            .collect();
        if !laid.is_empty() {
            let active_ids: HashSet<String> = active.iter().cloned().collect();
            for id in laid {
                if !active_ids.contains(&id) {
                    active.push(id);
                }
            }
        }
        Ok(active)
    }

    /// [`Self::live_draft_count`], plus any live drafts still laid by under this domain's state
    /// directory from an interrupted rejoin. Reads `laid-by/` before `live-drafts/` so a draft
    /// moving back is never missed. Read-only: creates no file and takes no lock.
    pub fn waiting_live_draft_count(&self) -> Result<usize, FilesError> {
        let laid = match self.queue_file.parent() {
            Some(state) => local::laid_by::waiting_draft_count_under(state)?,
            None => 0,
        };
        let active = self
            .live_draft_count()
            .map_err(|error| FilesError::storage("live drafts", &error))?;
        Ok(laid.saturating_add(active))
    }

    /// Where the drafts of live files are kept. Known without the `module` feature too: whoever
    /// leaves a domain removes them.
    pub(crate) fn live_drafts_dir(&self) -> PathBuf {
        self.queue_file.with_file_name("live-drafts")
    }
}

pub(crate) struct LayoutLocks {
    pub(crate) queue: Mutex<()>,
    pub(crate) follow: Mutex<()>,
    /// Held while what a stop of the system left is looked at ([`after_stop`]).
    pub(crate) look: Mutex<()>,
    /// True while a non-blocking read-triggered background flush is scheduled or
    /// running for this layout so concurrent reads never spawn duplicate tasks.
    #[cfg(feature = "module")]
    pub(crate) bg_flush: std::sync::atomic::AtomicBool,
    /// Signals waiters ([`Files::wait_background_flush`]) once a spawned
    /// background flush finishes and resets `bg_flush`.
    #[cfg(feature = "module")]
    pub(crate) bg_flush_wait: (Mutex<bool>, std::sync::Condvar),
    /// The live files this process has open in the domain, by entry id.
    #[cfg(feature = "module")]
    pub(crate) live: Mutex<HashMap<String, std::sync::Weak<Mutex<live_editor::LiveSession>>>>,
    /// The live files, by entry id, whose last words got no draft before the replica was linked
    /// ([`live_waiting`]), until somebody opens them.
    #[cfg(feature = "module")]
    pub(crate) not_kept: Mutex<std::collections::BTreeSet<String>>,
    /// By entry id: held by whoever brings a live file's draft home, from reading it until it is
    /// written anew or gone.
    #[cfg(feature = "module")]
    pub(crate) bringing: Mutex<HashMap<String, Arc<live_join::Bringing>>>,
    /// Whether the last pass or round could not work the queue off for this device's own trouble.
    pub(crate) queue_fails: std::sync::atomic::AtomicBool,
    /// The waiting puts that failed since this process began, by request.
    pub(crate) trouble: Mutex<HashMap<String, put::Trouble>>,
    /// What the last passes left alone on purpose. It goes nowhere by itself.
    pub(crate) left_alone: Mutex<LeftAlone>,
    /// The files that waiting puts are sent from and that were read whole since this process
    /// began, each with the content it had and as it was then ([`unsent`]).
    pub(crate) proven: Mutex<HashMap<(PathBuf, String), FileSample>>,
}

/// The files of live drafts that stay where they are: one that does not read, one of another
/// person, and of copies two that want one place.
#[derive(Default)]
pub(crate) struct LeftAlone {
    pub(crate) drafts: HashSet<std::ffi::OsString>,
    pub(crate) copies: HashSet<std::ffi::OsString>,
}

impl LeftAlone {
    fn has(&self, name: &std::ffi::OsStr) -> bool {
        self.drafts.contains(name) || self.copies.contains(name)
    }
}

/// Whether a persisted draft or queued put stamped with `(membership, unverified)` belongs to
/// `current_departures` and may be recovered or sent.
pub(crate) fn membership_matches(
    membership: Option<i64>,
    unverified: bool,
    current_departures: i64,
) -> bool {
    if unverified {
        return false;
    }
    match membership {
        Some(generation) => generation == current_departures,
        // A legacy persisted entry without a generation is valid only while this device has never
        // left the domain. Once `departures > 0`, any unstamped entry may predate a departure.
        None => current_departures == 0,
    }
}

/// Whether a persisted entry stamped with `membership` is provably from an earlier (departed)
/// generation than `current_departures` and should be purged from disk. Entries from a newer
/// generation (`generation > current_departures`) are left alone by an older handle.
pub(crate) fn membership_is_stale(membership: Option<i64>, current_departures: i64) -> bool {
    match membership {
        Some(generation) => generation < current_departures,
        None => current_departures > 0,
    }
}

/// The time a domain was held from one joining to the next leaving, as whoever began in it knows it.
#[derive(Debug, Clone)]
pub(crate) struct Membership {
    local: Arc<LocalStore>,
    departures: i64,
}

impl Membership {
    pub(crate) fn now(local: &Arc<LocalStore>) -> Result<Self, FilesError> {
        Ok(Self {
            local: Arc::clone(local),
            departures: local.departures()?,
        })
    }

    pub(crate) fn departures(&self) -> i64 {
        self.departures
    }

    pub(crate) fn domain(&self) -> &str {
        self.local.domain()
    }

    pub(crate) fn local(&self) -> &Arc<LocalStore> {
        &self.local
    }

    /// Whether this membership still holds the domain (neither marked left nor superseded by a
    /// departure, here or in another process). Read-only; never held across disk I/O.
    pub(crate) fn is_held(&self) -> Result<bool, FilesError> {
        self.local.is_held(self.departures)
    }

    /// Nothing more is sent of a domain that was left.
    pub(crate) fn still(&self) -> Result<(), FilesError> {
        if self.is_held()? {
            Ok(())
        } else {
            Err(FilesError::Storage("the domain was left".into()))
        }
    }
}

fn layout_locks(local_db: &Path) -> Arc<LayoutLocks> {
    static LOCKS: LazyLock<Mutex<HashMap<PathBuf, Arc<LayoutLocks>>>> =
        LazyLock::new(|| Mutex::new(HashMap::new()));
    let key = std::path::absolute(local_db).unwrap_or_else(|_| local_db.to_path_buf());
    let mut guard = LOCKS.lock().unwrap_or_else(PoisonError::into_inner);
    guard
        .entry(key)
        .or_insert_with(|| {
            Arc::new(LayoutLocks {
                queue: Mutex::new(()),
                follow: Mutex::new(()),
                look: Mutex::new(()),
                #[cfg(feature = "module")]
                bg_flush: std::sync::atomic::AtomicBool::new(false),
                #[cfg(feature = "module")]
                bg_flush_wait: (Mutex::new(false), std::sync::Condvar::new()),
                #[cfg(feature = "module")]
                live: Mutex::new(HashMap::new()),
                #[cfg(feature = "module")]
                not_kept: Mutex::default(),
                #[cfg(feature = "module")]
                bringing: Mutex::new(HashMap::new()),
                queue_fails: std::sync::atomic::AtomicBool::new(false),
                trouble: Mutex::new(HashMap::new()),
                left_alone: Mutex::default(),
                proven: Mutex::new(HashMap::new()),
            })
        })
        .clone()
}

/// The phone's budget for fetched files that are not pinned (119.5
/// decision 3): 2 GiB, set by the shell's phone build with
/// [`Files::with_fetch_budget`]. A 200 MB video fits; past it the next fetch
/// is refused and nothing is released (policy (R1), D-42).
pub const PHONE_FETCH_BUDGET_BYTES: u64 = 2 * 1024 * 1024 * 1024;

/// One domain of one server, as this device holds it.
pub struct Files {
    at: DomainRef,
    source: Source,
    transfer: Option<Arc<dyn ScopedFileTransfer>>,
    cache: Cache,
    queue: Queue,
    receipt_wait: Duration,
    layout: Layout,
    local: Arc<LocalStore>,
    membership: Membership,
    probes: Probes,
    locks: Arc<LayoutLocks>,
    /// The most bytes of fetched files that are not pinned this device keeps
    /// (the phone, 119.5 decision 3); `None` (desktop): no budget.
    fetch_budget: Option<u64>,
    /// The most bytes the content-addressed cache keeps (119.6: a dev
    /// container's stated ceiling); past it the least recently used bodies
    /// go. `None`: no ceiling.
    cache_ceiling: Option<u64>,
    /// What takes the mark of a person's own writing off a file's nodes;
    /// `None`: nobody here can, so a marked file takes no other bytes.
    marks: Option<Arc<dyn WrittenMarks>>,
    /// The extractors' data file a listing reads facts through (122.6);
    /// `None` if the shipped file does not read, and then no facts show.
    facts: Option<Arc<keeper_files_api::facts::Catalogue>>,
    /// Whether the devices' logs are not there ([`Files::without_logs`]).
    logs_hidden: bool,
    /// Whether no pass runs over this store ([`Files::without_passes`]).
    passless: bool,
    /// This is for whoever is not the person ([`Files::behind`]).
    lesser: bool,
    /// The door attached by [`Files::behind`] or [`Files::view_behind`].
    door: Option<keeper_private::Door>,
    /// This crate's tests' hooks into a write-back pass (never in a build).
    #[cfg(test)]
    pub(crate) seam: writeback::Seam,
}

impl Files {
    /// `source`'s domain on `server`. `transfer` is `None` on a device with
    /// no route to the store (offline): reads answer from the replica and
    /// the cache, and a put waits in the queue.
    pub fn new(
        server: &str,
        source: Source,
        transfer: Option<Arc<dyn ScopedFileTransfer>>,
        layout: &Layout,
    ) -> Result<Self, FilesError> {
        let too_long = || {
            FilesError::Replica(keeper_ports::ReplicaError::Client(
                "search_too_long".to_owned(),
            ))
        };
        if keeper_private::deadline_over() {
            return Err(too_long());
        }
        let local = Arc::new(LocalStore::open(
            &layout.local_db,
            server,
            &source.database,
        )?);
        if keeper_private::deadline_over() {
            return Err(too_long());
        }
        local::refuse_opening_left(layout, &local)?;
        if keeper_private::deadline_over() {
            return Err(too_long());
        }
        let membership = Membership::now(&local)?;
        if keeper_private::deadline_over() {
            return Err(too_long());
        }
        let queue = Queue::new(layout.queue_file.clone()).of(membership.clone());
        queue.purge_stale(&layout.live_drafts_dir())?;
        if keeper_private::deadline_over() {
            return Err(too_long());
        }
        #[cfg(feature = "module")]
        live_draft::LiveDrafts::new(layout, &local, membership.clone()).purge_stale(&queue);
        if keeper_private::deadline_over() {
            return Err(too_long());
        }
        #[cfg(test)]
        meanwhile::happens();
        let cache = Cache::open(&layout.cache_dir)?;
        local::refuse_left_meanwhile(layout, &membership)?;
        Ok(Self {
            at: DomainRef {
                server: server.to_owned(),
                domain: source.database.clone(),
            },
            cache,
            queue,
            membership,
            local,
            layout: layout.clone(),
            source,
            transfer,
            receipt_wait: Duration::from_secs(10),
            probes: Probes::default(),
            fetch_budget: None,
            cache_ceiling: None,
            marks: None,
            locks: layout_locks(&layout.local_db),
            facts: facts::shipped(),
            logs_hidden: false,
            passless: false,
            lesser: false,
            door: None,
            #[cfg(test)]
            seam: writeback::Seam::default(),
        })
    }

    /// Replace the clock, disk and process probes (tests, and the shell's
    /// UTC offset).
    #[must_use]
    pub fn with_probes(mut self, probes: Probes) -> Self {
        self.probes = probes;
        self
    }

    /// Have `marks` take the mark of a person's own writing off a file before
    /// bytes that keeper's editor did not write go into it ([`editor`]).
    #[must_use]
    pub fn with_marks(mut self, marks: Arc<dyn WrittenMarks>) -> Self {
        self.marks = Some(marks);
        self
    }

    /// Refuse a fetch of a file that is not pinned once the fetched files
    /// that are not pinned would pass `bytes`
    /// ([`keeper_files_api::local::LocalRefusal::OverBudget`]).
    /// Nothing is released to make room (policy (R1)); a pin's fetch is not
    /// counted against it.
    #[must_use]
    pub fn with_fetch_budget(mut self, bytes: u64) -> Self {
        self.fetch_budget = Some(bytes);
        self
    }

    /// The budget [`Files::with_fetch_budget`] set, if any.
    #[must_use]
    pub fn fetch_budget(&self) -> Option<u64> {
        self.fetch_budget
    }

    /// Keep the cache under `bytes` (119.6): before a `get` fetches, the
    /// bodies used least recently go until the new one fits; a body that
    /// cannot fit is refused with the space sentence, and nothing is fetched.
    /// Capped fetches of one cache run one at a time; a `get`'s progress
    /// callback must not start another on the same cache (see [`Files::get`]).
    #[must_use]
    pub fn with_cache_ceiling(mut self, bytes: u64) -> Self {
        self.cache_ceiling = Some(bytes);
        self
    }

    /// Read facts through `catalogue` instead of the shipped data file: a
    /// test build's overlay (122.6-AC13).
    #[must_use]
    pub fn with_facts_catalogue(mut self, catalogue: keeper_files_api::facts::Catalogue) -> Self {
        self.facts = Some(Arc::new(catalogue));
        self
    }

    /// For whoever is not keeper's own Logs stone (D-94): the drive the devices
    /// send their logs to is not there, and neither is anything in it, by its
    /// path or by its id. What waits here to be sent into it still goes.
    #[must_use]
    pub fn without_logs(mut self) -> Self {
        self.logs_hidden = true;
        self
    }

    /// For a program that runs no write-back passes of its own: what a pass does first after
    /// a stop of the system, looking at each file in the drives' folders, it does before it
    /// sends something.
    #[must_use]
    pub fn without_passes(mut self) -> Self {
        self.passless = true;
        self
    }

    /// For whoever calls over the socket: the drives without what is marked
    /// private, by its path or by its id, and without a list, a count or a history
    /// that says anything of it.
    #[must_use]
    pub fn behind(mut self, door: &keeper_private::Door) -> Self {
        self.source = door.source(&self.at.server, &self.source);
        self.lesser = true;
        self.door = Some(door.clone());
        self
    }

    /// A view of this same opened store through `door`, sharing its local store
    /// and layout locks so maintenance can run on the full store while reads
    /// and choices see only what `door` lets out.
    #[must_use]
    pub fn view_behind(&self, door: &keeper_private::Door) -> Self {
        Self {
            at: self.at.clone(),
            source: door.source(&self.at.server, &self.source),
            transfer: self.transfer.clone(),
            cache: self.cache.clone(),
            queue: self.queue.clone(),
            receipt_wait: self.receipt_wait,
            layout: self.layout.clone(),
            local: Arc::clone(&self.local),
            membership: self.membership.clone(),
            probes: self.probes.clone(),
            locks: Arc::clone(&self.locks),
            fetch_budget: self.fetch_budget,
            cache_ceiling: self.cache_ceiling,
            marks: self.marks.clone(),
            facts: self.facts.clone(),
            logs_hidden: self.logs_hidden,
            passless: self.passless,
            lesser: true,
            door: Some(door.clone()),
            #[cfg(test)]
            seam: writeback::Seam::default(),
        }
    }
    /// How long a commit waits for its receipt to reach the replica before
    /// it is left in the queue as sent (default 10 s).
    #[must_use]
    pub fn with_receipt_wait(mut self, wait: Duration) -> Self {
        self.receipt_wait = wait;
        self
    }

    /// The `(server, domain)` this acts on.
    #[must_use]
    pub fn at(&self) -> &DomainRef {
        &self.at
    }

    /// The device's cache.
    #[must_use]
    pub fn cache(&self) -> &Cache {
        &self.cache
    }

    /// Keeps `bytes` in the domain's cache under their content id, where the cache keeps a
    /// body: a put of them ([`Files::put_by`]) that is queued while offline finds them there at
    /// its flush. Written beside it, then renamed into place, and on the disk with its name
    /// before the queue speaks of it, as nobody else may have it. A body that is there already
    /// may be one nobody needs ([`Files::tidy`]): it is the put's first, and only then looked for.
    pub fn stage_bytes(&self, bytes: &[u8]) -> Result<PathBuf, FilesError> {
        use sha2::{Digest as _, Sha256};

        let fail = |error: std::io::Error| FilesError::storage("stage", &error);
        let content_id = format!("sha256:{}", hex::encode(Sha256::digest(bytes)));
        let path = self.cache.path(&content_id)?;
        let size = u64::try_from(bytes.len()).unwrap_or(u64::MAX);
        self.local.forget_brought(&content_id)?;
        if self.cache.valid(&content_id, size)?.is_some() {
            // Kept by somebody who was cut off, or not told that it is on the disk.
            let kept = std::fs::File::options().write(true).open(&path);
            kept.and_then(|file| file.sync_all()).map_err(fail)?;
        } else {
            // Of its own: the same text may be kept twice at one moment.
            let staging = path.with_extension(format!("{}.inline", ulid::Ulid::new()));
            let placed = std::fs::File::create_new(&staging).and_then(|mut file| {
                std::io::Write::write_all(&mut file, bytes)?;
                file.sync_all()?;
                drop(file);
                std::fs::rename(&staging, &path)
            });
            if let Err(error) = placed {
                let _ = std::fs::remove_file(&staging);
                return Err(fail(error));
            }
        }
        // The cache's own folder may be new as well.
        for dir in path.ancestors().skip(1).take(2) {
            crate::local::sync_dir(dir)?;
        }
        Ok(path)
    }

    /// The puts waiting for their commit, oldest first.
    pub fn pending(&self) -> Result<Vec<queue::Pending>, FilesError> {
        let pending = self.queue.load()?;
        if !self.lesser {
            return Ok(pending);
        }
        let mut kept = Vec::with_capacity(pending.len());
        for put in pending {
            if self.pending_is_visible(&put)? {
                kept.push(put);
            }
        }
        Ok(kept)
    }

    /// Whether a queued put may be surfaced through a restricted view.
    ///
    /// Checks replica metadata visibility and, for taggable filenames, verifies
    /// the actual queued bytes (without following symbolic links) fail-closed
    /// when the content is not yet known open under the shared tag rule.
    pub(crate) fn pending_is_visible(&self, put: &queue::Pending) -> Result<bool, FilesError> {
        if !self.lesser {
            return Ok(true);
        }
        let Ok(place) = serde_json::to_value(put) else {
            return Ok(false);
        };
        if !self.source.replica.lets_out(&place)? {
            return Ok(false);
        }
        let (parent_id, name) = put.place();
        if let Ok(Some(parent)) = self.entry(parent_id) {
            if let Ok((drive, parent_path)) = self.path_of(&parent) {
                let full_path = if parent_path.is_empty() {
                    name.to_owned()
                } else {
                    format!("{parent_path}/{name}")
                };
                if !self
                    .source
                    .replica
                    .lets_out(&serde_json::json!({ "drive": drive, "path": full_path }))?
                {
                    return Ok(false);
                }
            }
        }
        if !keeper_private::can_hold_a_tag(name) {
            return Ok(self
                .door
                .as_ref()
                .is_none_or(|door| !door.is_content_known_private(&put.content_id)));
        }
        let max_bytes = keeper_private::max_bytes_for(name);
        if put.size > max_bytes {
            return Ok(false);
        }
        let open =
            match &put.body {
                Some(queue::PendingBody::Source(source_path)) => self.source_bytes_are_open(
                    &put.drive,
                    source_path,
                    name,
                    &put.content_id,
                    max_bytes,
                ),
                Some(queue::PendingBody::Placement { .. }) | None => {
                    if self.door.as_ref().is_some_and(|door| {
                        door.is_content_open(name, &put.content_id, Some(put.size))
                    }) {
                        true
                    } else if let Ok(cached) = self.cache.path(&put.content_id) {
                        self.source_bytes_are_open(
                            &put.drive,
                            &cached,
                            name,
                            &put.content_id,
                            max_bytes,
                        )
                    } else {
                        false
                    }
                }
            };
        Ok(open)
    }

    fn source_bytes_are_open(
        &self,
        drive: &str,
        source_path: &Path,
        name: &str,
        content_id: &str,
        max_bytes: u64,
    ) -> bool {
        use sha2::{Digest as _, Sha256};

        let bytes = if let Some(rel) = self
            .local
            .folder_binding(drive)
            .ok()
            .and_then(|binding| binding.folder)
            .and_then(|folder| {
                source_path
                    .strip_prefix(&folder)
                    .ok()
                    .and_then(Path::to_str)
                    .map(str::to_owned)
            }) {
            self.local_disk_bytes_in_drive(drive, &rel, max_bytes)
        } else {
            read_regular_no_follow(source_path, max_bytes)
        };
        let Some(bytes) = bytes else {
            return false;
        };
        let digest = format!("sha256:{:x}", Sha256::digest(&bytes));
        digest == content_id && keeper_private::judge_bytes(name, &bytes)
    }

    /// Subscribe each drive the head names (its `files_drive` value); the
    /// drives. Each is also held in the `files_drive` window, whose state
    /// tells when the drives have arrived ([`Files::drives_pending`]); the
    /// subscription keeps a drive's rows when a later head no longer names
    /// it, as before.
    pub fn subscribe_drives(&self) -> Result<Vec<keeper_files_api::view::DriveVm>, FilesError> {
        let too_long = || {
            FilesError::Replica(keeper_ports::ReplicaError::Client(
                "search_too_long".to_owned(),
            ))
        };
        if keeper_private::deadline_over() {
            return Err(too_long());
        }
        let drives = self.drives()?;
        if keeper_private::deadline_over() {
            return Err(too_long());
        }
        let keys: Vec<String> = drives
            .iter()
            .map(|drive| keeper_files_api::ids::drive_key(&self.at.domain, &drive.name))
            .collect();
        for key in &keys {
            if keeper_private::deadline_over() {
                return Err(too_long());
            }
            self.source
                .replica
                .subscribe(Unit::of(DRIVE_VARIABLE, key))?;
        }
        if keeper_private::deadline_over() {
            return Err(too_long());
        }
        self.source
            .replica
            .set_window(&WindowBase::along(DRIVE_VARIABLE), &keys)?;
        Ok(drives)
    }

    /// The names of `drives` (as [`Files::subscribe_drives`] answered them)
    /// whose rows have not arrived: not held yet, or their first pull not
    /// done. A drive whose unit the server revoked never arrives and is not
    /// named.
    pub fn drives_pending(
        &self,
        drives: &[keeper_files_api::view::DriveVm],
    ) -> Result<Vec<String>, FilesError> {
        let base = WindowBase::along(DRIVE_VARIABLE);
        let state = self.source.replica.window_state(&base)?;
        let revoked = self.source.replica.revoked_units(&base)?;
        Ok(drives
            .iter()
            .filter(|drive| {
                let key = keeper_files_api::ids::drive_key(&self.at.domain, &drive.name);
                !revoked.contains(&key)
                    && (!state.units.contains(&key) || state.pending.contains(&key))
            })
            .map(|drive| drive.name.clone())
            .collect())
    }

    fn client_scope(&self) -> String {
        client_scope(&self.source.actor, &self.source.client)
    }
}

/// Open a regular file at `path` once without following a final symbolic link
/// or reparse point, and read at most `limit` bytes from the same handle.
fn read_regular_no_follow(path: &Path, limit: u64) -> Option<Vec<u8>> {
    let (file, _, sample) = crate::folder::open_path_no_follow(path).ok()?;
    if sample.size > limit {
        return None;
    }
    crate::folder::read_bounded(file, limit).ok()
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::unwrap_used)]
mod close_containment_tests {
    use super::{queue, FilesError, Layout};

    #[test]
    fn absent_state_and_children_return_empty_without_creating_anything() {
        let root = tempfile::TempDir::new().expect("tempdir");

        let missing_state = root.path().join("never-made");
        let missing_layout = Layout::under(&missing_state);
        assert_eq!(
            missing_layout
                .waiting_file_requests()
                .expect("absent state"),
            Vec::<String>::new()
        );
        assert_eq!(
            missing_layout
                .waiting_live_draft_count()
                .expect("absent state"),
            0
        );
        assert!(
            !missing_state.exists(),
            "read-only check creates no state dir"
        );

        let empty_state = root.path().join("empty-state");
        std::fs::create_dir(&empty_state).expect("mkdir");
        let empty_layout = Layout::under(&empty_state);
        assert_eq!(
            empty_layout.waiting_file_requests().expect("absent queue"),
            Vec::<String>::new()
        );
        assert_eq!(
            empty_layout
                .waiting_live_draft_count()
                .expect("absent live-drafts"),
            0
        );
        assert!(!empty_layout.queue_file.exists());
        assert!(!empty_layout.live_drafts_dir().exists());
    }

    #[cfg(unix)]
    #[test]
    fn waiting_file_requests_refuses_symlinked_and_dangling_queue() {
        use std::os::unix::fs::symlink;

        let root = tempfile::TempDir::new().expect("tempdir");

        // Symlink pointing to a real empty JSON file must fail closed, not return empty.
        let outside = root.path().join("outside-empty.json");
        std::fs::write(&outside, b"[]").expect("outside queue");
        let state_real_link = root.path().join("state-real-link");
        std::fs::create_dir(&state_real_link).expect("mkdir");
        let layout_real_link = Layout::under(&state_real_link);
        symlink(&outside, &layout_real_link.queue_file).expect("symlink queue");
        assert!(
            matches!(
                layout_real_link.waiting_file_requests(),
                Err(FilesError::Storage(_))
            ),
            "symlink to real file at files-queue.json must fail closed"
        );

        // Dangling symlink at files-queue.json must fail closed, not be treated as absent.
        let state_dangling = root.path().join("state-dangling");
        std::fs::create_dir(&state_dangling).expect("mkdir");
        let layout_dangling = Layout::under(&state_dangling);
        symlink(
            root.path().join("missing-target.json"),
            &layout_dangling.queue_file,
        )
        .expect("dangling symlink queue");
        assert!(
            matches!(
                layout_dangling.waiting_file_requests(),
                Err(FilesError::Storage(_))
            ),
            "dangling symlink at files-queue.json must fail closed"
        );

        // Directory at files-queue.json must fail closed.
        let state_dir_queue = root.path().join("state-dir-queue");
        std::fs::create_dir_all(&Layout::under(&state_dir_queue).queue_file).expect("mkdir");
        assert!(
            matches!(
                Layout::under(&state_dir_queue).waiting_file_requests(),
                Err(FilesError::Storage(_))
            ),
            "directory at files-queue.json must fail closed"
        );

        // Symlinks ABOVE `state` (such as `/var` -> `/private/var` on macOS) must still work.
        let real_base = root.path().join("real-base");
        let real_state = real_base.join("state");
        std::fs::create_dir_all(&real_state).expect("mkdir");
        let alias_base = root.path().join("alias-base");
        symlink(&real_base, &alias_base).expect("ancestor symlink");
        let pending = queue::Pending {
            request_id: "01J0000000000000000000REQ1".to_owned(),
            drive: "notes".to_owned(),
            op: queue::PendingOp::Create {
                entry_id: "01J0000000000000000000ENT1".to_owned(),
                parent_id: "root".to_owned(),
                name: "a.md".to_owned(),
            },
            content_id: format!("sha256:{}", "a".repeat(64)),
            size: 4,
            mtime_ms: None,
            body: None,
            conflict_of: None,
            recreates: false,
            refused: None,
            written: false,
            landed: false,
            domain: Some("alpha".to_owned()),
            membership: Some(0),
            ambiguous_owner: false,
            again: None,
            typed: false,
            unseen_holder: None,
        };
        queue::Queue::new(Layout::under(&real_state).queue_file)
            .save(std::slice::from_ref(&pending))
            .expect("seed queue");
        assert_eq!(
            Layout::under(&alias_base.join("state"))
                .waiting_file_requests()
                .expect("ancestor symlink allowed"),
            vec!["01J0000000000000000000REQ1".to_owned()]
        );
    }

    #[cfg(unix)]
    #[test]
    fn waiting_live_draft_count_refuses_symlinked_dir_and_entries() {
        use std::os::unix::fs::symlink;

        let root = tempfile::TempDir::new().expect("tempdir");

        // Symlink pointing to a real empty dir at live-drafts must fail closed, not return 0.
        let outside_dir = root.path().join("outside-drafts");
        std::fs::create_dir(&outside_dir).expect("mkdir");
        let state_dir_link = root.path().join("state-dir-link");
        std::fs::create_dir(&state_dir_link).expect("mkdir");
        let layout_dir_link = Layout::under(&state_dir_link);
        symlink(&outside_dir, layout_dir_link.live_drafts_dir()).expect("symlink dir");
        assert!(
            matches!(
                layout_dir_link.waiting_live_draft_count(),
                Err(FilesError::Storage(_))
            ),
            "symlink to real dir at live-drafts must fail closed"
        );

        // Dangling symlink at live-drafts must fail closed, not return 0.
        let state_dangling_dir = root.path().join("state-dangling-dir");
        std::fs::create_dir(&state_dangling_dir).expect("mkdir");
        let layout_dangling_dir = Layout::under(&state_dangling_dir);
        symlink(
            root.path().join("missing-drafts"),
            layout_dangling_dir.live_drafts_dir(),
        )
        .expect("dangling dir symlink");
        assert!(
            matches!(
                layout_dangling_dir.waiting_live_draft_count(),
                Err(FilesError::Storage(_))
            ),
            "dangling symlink at live-drafts must fail closed"
        );

        // Symlink pointing to a real file inside live-drafts must fail closed.
        let outside_file = root.path().join("outside.json");
        std::fs::write(&outside_file, b"{}").expect("outside file");
        let state_entry_link = root.path().join("state-entry-link");
        let layout_entry_link = Layout::under(&state_entry_link);
        std::fs::create_dir_all(layout_entry_link.live_drafts_dir()).expect("mkdir");
        symlink(
            &outside_file,
            layout_entry_link.live_drafts_dir().join("one.json"),
        )
        .expect("symlink entry");
        assert!(
            matches!(
                layout_entry_link.waiting_live_draft_count(),
                Err(FilesError::Storage(_))
            ),
            "symlink entry inside live-drafts must fail closed"
        );

        // Dangling symlink entry inside live-drafts must fail closed.
        let state_dangling_entry = root.path().join("state-dangling-entry");
        let layout_dangling_entry = Layout::under(&state_dangling_entry);
        std::fs::create_dir_all(layout_dangling_entry.live_drafts_dir()).expect("mkdir");
        symlink(
            root.path().join("no-such-draft.json"),
            layout_dangling_entry
                .live_drafts_dir()
                .join("dangling.json"),
        )
        .expect("dangling symlink entry");
        assert!(
            matches!(
                layout_dangling_entry.waiting_live_draft_count(),
                Err(FilesError::Storage(_))
            ),
            "dangling symlink entry inside live-drafts must fail closed"
        );

        // Real regular draft entries under a symlinked ancestor above `state` count cleanly.
        let real_base = root.path().join("real-drafts-base");
        let real_state = real_base.join("state");
        let real_drafts = Layout::under(&real_state).live_drafts_dir();
        std::fs::create_dir_all(&real_drafts).expect("mkdir");
        std::fs::write(real_drafts.join("a.json"), b"{}").expect("json");
        std::fs::write(real_drafts.join("b.json.kseal"), b"{}").expect("sealed");
        std::fs::write(real_drafts.join("c.copy"), b"{}").expect("copy");
        std::fs::write(real_drafts.join("c.words"), b"words").expect("words");
        let alias_base = root.path().join("alias-drafts-base");
        symlink(&real_base, &alias_base).expect("ancestor symlink");
        assert_eq!(
            Layout::under(&alias_base.join("state"))
                .waiting_live_draft_count()
                .expect("regular drafts under ancestor symlink"),
            3
        );
    }
}
