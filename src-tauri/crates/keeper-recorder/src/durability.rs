//! Pure recording sync durability and archive-row seams.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use keeper_core::vm::{
    RecordingDestinationKind, RecordingDurabilityState, RecordingDurabilityVm, RecordingStatusVm,
};
use keeper_recordings::archive_recordings::recordings::{
    fallback_session_id, relative_session_path, RecordingRow, RecordingSegmentRow,
};
use keeper_recordings::archive_recordings::RecordingsArchiveExt as _;
use keeper_recordings::recording::{
    current_segment_bytes_on_disk, session_bytes_on_disk, HeldSession, SegmentEntry,
    SessionManifest,
};

use crate::destination::RecordingDestination;
use crate::error::plain_lock;

/// The disk half of `recording_snapshot`: enrich the driver-kept snapshot with
/// the read-time byte figures, the session-captured cap (Story 18.3), and the
/// durability reading (Story 41.6).
pub fn with_disk_figures(
    mut snapshot: RecordingStatusVm,
    segment_cap_mb: u32,
    durability: Option<&RecordingDurabilityReader>,
) -> RecordingStatusVm {
    if let Some(folder) = snapshot.output_path.as_deref() {
        let folder = Path::new(folder);
        snapshot.on_disk_bytes = session_bytes_on_disk(folder);
        snapshot.current_segment_bytes = current_segment_bytes_on_disk(folder);
    }
    snapshot.segment_cap_mb = segment_cap_mb;
    snapshot.durability = match (durability, snapshot.output_path.as_deref()) {
        (Some(reader), Some(folder)) => reader.read(Path::new(folder)),
        _ => RecordingDurabilityVm::local(),
    };
    snapshot
}

/// What the engine knows LOCALLY about one path's durability (Story 41.6,
/// FR-138) — the four facts, and nothing derived.
///
/// A shell-local mirror of `keeper_sync::engine::PathDurability`:
/// the type has to exist on a platform
/// `keeper-sync` is not linked into, so the port stays platform-free and the
/// mapping into a [`RecordingDurabilityVm`] is one total function that compiles
/// and is tested on a machine with no `git` at all.
///
/// The three booleans are independent readings rather than one enum because
/// that is how the engine holds them; collapsing them is the DERIVATION
/// ([`durability_state`]), and doing it in exactly one place is what keeps the
/// banner and the tray from ranking them differently.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SegmentDurability {
    /// The path is in a commit in this profile.
    pub committed: bool,
    /// That commit is on the remote.
    pub pushed: bool,
    /// The engine has verified the pushed objects.
    pub verified: bool,
    /// Why publication has not happened, in the engine's own words — a push the
    /// remote refused, an unreachable remote. `None` when nothing is wrong.
    pub problem: Option<String>,
}

/// Everything a recording session asks of the sync engine (Stories 41.5 +
/// 41.6), and nothing else.
///
/// A trait rather than an `Arc<Engine>` for two reasons. The engine is
/// desktop-only while this sink is not, so a recorder holding one would not
/// compile on iOS; and an `Engine` can commit, push, pause and delete profiles,
/// none of which a recorder may do (AD-68) — the inbound direction 41.4
/// established is the whole point. Five questions is the whole surface: four a
/// session ASKS while it records, and one — [`Self::path_durability`] — the
/// status poll asks ABOUT what it recorded. The COUNTS 41.5's acceptance
/// criteria are stated in are all countable through it, and so is 41.6's whole
/// I/O matrix.
///
/// **Every method is total.** A refusal is a value, never a `?`: capture never
/// degrades (NFR-34), so there is nothing here for a sink to propagate, nothing
/// that can fail a command, and nothing that can stop a recorder. The one
/// `Result` is [`Self::path_durability`]'s, and its caller swallows it too — it
/// exists so the degrade has a sentence to log.
pub trait RecordingSyncPort: Send + Sync {
    /// Ensure this profile's `.gitattributes` carries the LFS rule for
    /// `extension`, writing it at most once (FR-137). `Ok(true)` means this call
    /// wrote it.
    ///
    /// The error is a sentence for a log line rather than a `SyncError`, for
    /// [`DestinationProfileTable`]'s reason: the type has to exist on a platform
    /// `keeper-sync` is not linked into.
    fn ensure_lfs_rule(&self, profile_id: &str, extension: &str) -> Result<bool, String>;

    /// Assert that `path` — a segment that just closed — will never be written
    /// again (Story 41.4, FR-134). `false` means the assertion was dropped and
    /// the file takes the ordinary settle window, which is exactly what would
    /// have happened if this seam did not exist.
    fn note_finished(&self, profile_id: &str, path: &Path) -> bool;

    /// Ask this profile to push if its own policy says now.
    ///
    /// Returns nothing because it cannot honestly return anything: publishing an
    /// LFS object that may be gigabytes is a network operation, and it must not
    /// run on the driver task. The implementation hands it to the runtime and the
    /// outcome is logged where it lands (NFR-32).
    fn request_push(&self, profile_id: &str);

    /// What the engine knows LOCALLY about `path` right now (Story 41.6,
    /// FR-138) — is it committed, is that commit pushed, has it been verified,
    /// and is there a recorded reason it has not been published.
    ///
    /// **Cheap and local-only, because this is on the ~1 Hz poll path.** It may
    /// never do a network round trip: if the honest answer needs the wire, the
    /// answer is the last thing keeper knows locally. `Err` is a transient read
    /// failure — a sentence for one log line — and the caller degrades to the
    /// last known state rather than propagating it, because a status poll must
    /// not be able to fail.
    fn path_durability(&self, profile_id: &str, path: &Path) -> Result<SegmentDurability, String>;
}

/// The sync half of one recording session, resolved ONCE at start and carried
/// into the driver task (Story 41.5).
///
/// `None` on a [`RecordingSink`] is a plain-folder destination, and it says so
/// structurally: there is no profile to assert to, no policy to obey, and no
/// engine call to make.
pub struct RecordingSyncSession {
    /// The destination profile's id — every call names it.
    pub profile_id: String,
    /// The profile's resolved recordings root. Carried so a path that cannot
    /// possibly be inside it is never asserted: the engine refuses such an
    /// assertion by contract (Story 41.4), and 48 refusals would be 48 warn lines
    /// about a fact that was already known before the first rotation.
    pub recordings_root: PathBuf,
    /// The engine seam itself.
    pub port: Arc<dyn RecordingSyncPort>,
}

/// Open the sync half of a session (Story 41.5): resolve the destination profile
/// once, read the push policy in force, and write the session's LFS rule before a
/// recorder exists.
///
/// **Why the rule is written here.** `.gitattributes` is a tracked file, so
/// writing it IS a working-tree change; writing it on the first commit would
/// change the tree under a running recorder, and a rotation is the worst moment
/// to do that (FR-137). Written before the sidecar spawns, it is a change that
/// happened while nothing was recording.
///
/// A plain-folder destination returns `None` without touching the port at all —
/// there is nothing to ask a profile that is not there.
pub fn begin_recording_sync(
    destination: &RecordingDestination,
    media_extension: &str,
    port: Option<Arc<dyn RecordingSyncPort>>,
) -> Option<RecordingSyncSession> {
    let profile_id = destination.profile_id.clone()?;
    // No engine means no usable `git` (AD-41), which is a degrade this epic is
    // built to survive: the session records to disk and commits nothing.
    let port = port?;
    match port.ensure_lfs_rule(&profile_id, media_extension) {
        Ok(true) => tracing::info!(
            profile = %profile_id,
            extension = media_extension,
            "recordings sync: this session's media LFS rule was written before capture started"
        ),
        Ok(false) => tracing::debug!(
            profile = %profile_id,
            extension = media_extension,
            "recordings sync: this session's media LFS rule is already in place"
        ),
        // A missing rule costs LFS on this session's segments, not the session:
        // they commit as ordinary blobs and the recorder never learns.
        Err(reason) => tracing::warn!(
            %reason,
            profile = %profile_id,
            extension = media_extension,
            "recordings sync: the LFS rule could not be written; this session's segments commit without it"
        ),
    }
    Some(RecordingSyncSession {
        profile_id,
        recordings_root: destination.root.clone(),
        port,
    })
}

/// Collapse the engine's four local facts into the one state a person reads
/// (Story 41.6, FR-138). The single definition of the ranking — the banner, the
/// tray and the tests all come through here, so they cannot disagree.
///
/// Deliberately ordered strongest-first: `verified` implies `pushed` implies
/// `committed` in the engine's own bookkeeping, and reading the strongest true
/// fact means a partially-updated set can only ever be optimistic by one rung,
/// never nonsense.
pub fn durability_state(facts: &SegmentDurability) -> RecordingDurabilityState {
    if facts.verified {
        RecordingDurabilityState::Verified
    } else if facts.pushed {
        RecordingDurabilityState::Pushed
    } else if facts.committed {
        RecordingDurabilityState::Committed
    } else {
        RecordingDurabilityState::Local
    }
}

/// One session's durability reading, kept as a FLOOR (Story 41.6, FR-138,
/// NFR-34).
///
/// **Why a floor.** The line answers "would what I have recorded survive?", and
/// that is a question about the worst case of everything already captured, not
/// about the newest segment. A four-hour session pushes segment 3 and is still
/// settling segment 4; reporting segment 4's `local` would walk the banner
/// backwards and tell the person their recording became less safe, which is the
/// opposite of what happened. So the state only ever climbs: `floor.max(observed)`.
///
/// The `detail` does NOT floor. It is the current reason publication is stuck,
/// so it appears when a push is refused and disappears when a later one
/// succeeds — a reason that latched forever would outlive the problem it names.
///
/// **Why it degrades instead of failing.** A transient engine read failure on a
/// ~1 Hz poll must not blank the line, turn `pushed` back into `local`, or fail
/// the command: capture never degrades (NFR-34), and neither does reading about
/// it. The failure keeps the last known answer and spends exactly one `warn`
/// line per outage — [`Self::degraded`] latches so an hour of failures is one
/// line, not 3600, and clears on the next success so a NEW outage is heard.
pub struct RecordingDurabilityReader {
    /// The destination profile every question names.
    profile_id: String,
    /// The engine seam — the same one this session's sink commits through.
    port: Arc<dyn RecordingSyncPort>,
    /// The highest state this session has reached, plus the current reason
    /// publication is stuck. Interior-mutable because the status read takes
    /// `&self`: the reader is shared with the slot and read from the blocking
    /// pool.
    floor: Mutex<RecordingDurabilityVm>,
    /// Whether the current outage has already been logged.
    degraded: AtomicBool,
    /// The archive half of this session (Story 42.1), or `None` when the app has
    /// no `archive.db` open. The same [`Arc`] the sink holds: the row the sink
    /// created is the row this updates.
    archive: Option<Arc<RecordingArchiveSession>>,
}

impl RecordingDurabilityReader {
    /// Open a reader over one session's destination profile. The floor starts at
    /// `local`, which is exactly true: nothing has been committed yet.
    pub fn new(
        profile_id: String,
        port: Arc<dyn RecordingSyncPort>,
        archive: Option<Arc<RecordingArchiveSession>>,
    ) -> Self {
        Self {
            profile_id,
            port,
            floor: Mutex::new(RecordingDurabilityVm::local()),
            degraded: AtomicBool::new(false),
            archive,
        }
    }

    /// Whether the last durability read failed and the outage warning is latched.
    pub fn is_degraded(&self) -> bool {
        self.degraded.load(Ordering::Relaxed)
    }

    /// Ask the engine about `folder` and fold the answer into the floor,
    /// returning what the surface should show. Never fails.
    pub fn read(&self, folder: &Path) -> RecordingDurabilityVm {
        let answer = self.port.path_durability(&self.profile_id, folder);
        let mut floor = plain_lock(&self.floor);
        match answer {
            Ok(facts) => {
                if self.degraded.swap(false, Ordering::Relaxed) {
                    tracing::info!(
                        profile = %self.profile_id,
                        "recordings durability: the engine is answering again"
                    );
                }
                let observed = durability_state(&facts);
                if observed > floor.state {
                    floor.state = observed;
                    // Story 42.1: the index learns the advance HERE, and only
                    // here. This `>` IS the floor moving — it is the single
                    // assignment in the app that changes a live session's
                    // durability, so entering this branch is how the send site
                    // knows the state actually climbed rather than merely being
                    // observed again. A ~1 Hz poll of a settled session takes the
                    // other path and writes nothing; a session that walks
                    // local → committed → pushed sends exactly three updates.
                    if let Some(archive) = self.archive.as_ref() {
                        archive.durability(observed);
                    }
                }
                floor.detail = facts.problem;
            }
            // The last known state IS the answer here. Anything else would be a
            // worse lie than a slightly stale truth: `local` after `pushed`
            // claims the recording got less safe, and an error on the poll path
            // would blank a banner over a read that will very likely succeed a
            // second from now.
            Err(reason) => {
                if !self.degraded.swap(true, Ordering::Relaxed) {
                    tracing::warn!(
                        %reason,
                        profile = %self.profile_id,
                        state = ?floor.state,
                        "recordings durability: the engine could not be read, so the last known state stands"
                    );
                }
            }
        }
        floor.clone()
    }
}

// --- Story 42.1: a session is a row --------------------------------------

/// The archive seam for one recording session (Story 42.1): the four writes the
/// recording path makes into `archive.db`, and nothing else.
///
/// A trait rather than a bare [`keeper_core::archive::ArchiveHandle`], for the
/// same reason [`RecordingSyncPort`] is one: this story's acceptance criteria are
/// COUNTS — one insert per start, one row per closed segment, one completion per
/// finalize, one update per durability MOVE — and a count is only assertable
/// against something a test can hold. The real implementation forwards to the
/// app's one serialized writer; a test's forwards to a `Vec`.
///
/// Every method returns `()`, and that is the contract rather than an omission:
/// the index is a cache of what the session folders already say, so nothing it
/// does may reach a recorder. A closed channel, a full queue and a failed write
/// are all logged inside the writer half and never travel back up here.
pub trait RecordingArchivePort: Send + Sync {
    /// The session's row at start: identity, place, `started_ts`.
    fn record_started(&self, row: RecordingRow);
    /// One closed segment's row.
    fn record_segment(&self, row: RecordingSegmentRow);
    /// The same session row, completed at finalize (`INSERT OR REPLACE` on the
    /// session id, so this replaces the start row rather than adding a second).
    fn record_finalized(&self, row: RecordingRow);
    /// The session's durability, sent when (and only when) 41.6's floor climbed.
    fn record_durability(&self, session_id: &str, state: RecordingDurabilityState);
    /// The session's new home after a Story 40.4 retitle moved the folder. Only
    /// the path travels: the row is keyed on identity, and the codec and frame
    /// rate it also holds live in no manifest, so a retitle has nothing else
    /// truthful to say.
    fn record_moved(&self, session_id: &str, relative_path: &str);
}

/// The real seam: the app's single serialized archive writer (Story 42.1).
///
/// Four forwards and nothing else. [`keeper_core::archive::ArchiveHandle`] is
/// already non-blocking (an unbounded channel) and already swallows a closed
/// channel with an ids-only log line, so there is no decision left for this
/// layer to make — which is exactly why the recording path may call it from a
/// driver task that is also folding sidecar events.
pub struct WriterChannelArchive(pub keeper_core::archive::ArchiveHandle);

impl RecordingArchivePort for WriterChannelArchive {
    fn record_started(&self, row: RecordingRow) {
        self.0.recording_started(row);
    }

    fn record_segment(&self, row: RecordingSegmentRow) {
        self.0.recording_segment(row);
    }

    fn record_finalized(&self, row: RecordingRow) {
        self.0.recording_finalized(row);
    }

    fn record_durability(&self, session_id: &str, state: RecordingDurabilityState) {
        self.0.recording_durability(session_id, state);
    }

    fn record_moved(&self, session_id: &str, relative_path: &str) {
        self.0
            .recording_moved(session_id.to_owned(), relative_path.to_owned());
    }
}

/// [`index_retitled_session`] with the seam passed in rather than resolved — the
/// whole decision, and the half worth testing.
///
/// Split out for the reason the rest of this story's seams are: the behaviour is
/// "which id, which path, and when nothing is sent at all", and none of that
/// needs an `AppState`, a registry or an `archive.db` to be true.
pub fn index_retitled_session_on(
    port: &dyn RecordingArchivePort,
    root: &Path,
    destination: &Path,
    manifest: &SessionManifest,
) {
    let Some(relative_path) = relative_session_path(root, destination) else {
        tracing::debug!(
            destination = %destination.display(),
            "recordings archive: a retitled session outside the destination root is not repointed (a row may hold no absolute path)"
        );
        return;
    };
    // The same identity rule the row was written under, so the update finds the
    // row the start created: `meta.session_id` when Story 40.3 minted one, and
    // the path-derived fallback otherwise. For a legacy session the fallback is
    // derived from the NEW path and therefore matches nothing — see the caller.
    let session_id = manifest
        .meta
        .as_ref()
        .and_then(|meta| meta.session_id.clone())
        .unwrap_or_else(|| fallback_session_id(&relative_path));
    port.record_moved(&session_id, &relative_path);
}

/// Callback notified whenever a recording row is written with its canonical tags.
pub type TagReporter = Arc<dyn Fn(&str, &[String]) + Send + Sync>;

/// The archive half of one recording session, resolved ONCE at start and shared
/// by the driver task's sink and the status path's durability reader (Story
/// 42.1).
///
/// It carries what every row needs and the recording path would otherwise
/// re-derive per write: the session's identity, the destination root that every
/// stored path is relative to, and the two encode settings `manifest.json` does
/// not record. Session-captured for AD-25's reason — a mid-session settings edit
/// must not change what a running session's rows say about where it went or how
/// it was encoded.
pub struct RecordingArchiveSession {
    /// The writer seam itself.
    port: Arc<dyn RecordingArchivePort>,
    /// `<device ULID>-<session ULID>` (Story 40.3): the row's key, and the reason
    /// a retitle can move the folder without orphaning the row. Held because a
    /// durability update names the session and nothing else — the row writes take
    /// it from the manifest, which is where it also came from.
    session_id: String,
    /// The destination root every stored path is relative to. FR-145's rule
    /// extended to the index: a relative row survives the folder being retitled
    /// and the tree being cloned onto another machine.
    root: PathBuf,
    /// Which kind of destination that root is — `"folder"` or `"profile"`.
    root_kind: &'static str,
    /// The destination profile, when the root is one.
    profile_id: Option<String>,
    /// The video codec this session encodes with and the frame rate it captures
    /// at. Carried because `manifest.json` records NEITHER — they are settings
    /// this start read, and the row is the only place they are ever written
    /// down. (A rebuild can only reproduce what the folders say, so it sends
    /// them as `None` — and the write preserves whatever the live path already
    /// stored rather than nulling it, which is what keeps these two facts alive
    /// across a reindex.)
    codec: String,
    fps: u32,
    on_tags: Option<TagReporter>,
}

impl RecordingArchiveSession {
    /// Open the archive half from the resolved destination and the identity the
    /// start just minted.
    pub fn open(
        port: Arc<dyn RecordingArchivePort>,
        session_id: String,
        destination: &RecordingDestination,
        codec: String,
        fps: u32,
    ) -> Self {
        Self {
            session_id,
            root: destination.root.clone(),
            // Exhaustive, no `_` arm: which word a new destination kind is filed
            // under is a decision about how a person will later find their
            // recordings, and `_` would make it silently.
            root_kind: match destination.kind {
                RecordingDestinationKind::Folder => "folder",
                RecordingDestinationKind::Profile => "profile",
            },
            profile_id: destination.profile_id.clone(),
            port,
            codec,
            fps,
            on_tags: None,
        }
    }

    /// Attach a callback notified whenever a session row is written with its canonical tags.
    pub fn with_tag_reporter(mut self, on_tags: TagReporter) -> Self {
        self.on_tags = Some(on_tags);
        self
    }

    /// Build this session's row from the manifest as it currently stands.
    ///
    /// The manifest is the whole input on purpose: [`RecordingRow::from_manifest`]
    /// is the SAME constructor `rebuild_from_disk` calls after reading a
    /// `manifest.json` off disk, so a live row and a rebuilt row are identical
    /// rather than merely similar. Only the two things a manifest cannot carry are
    /// set afterwards.
    ///
    /// `None` when the folder is not under the destination root: no column may
    /// hold an absolute path, and a row that cannot say where the session is would
    /// be worse than no row.
    pub fn row(&self, manifest: &SessionManifest) -> Option<RecordingRow> {
        let relative_path = self.relative(manifest.folder())?;
        let mut row = RecordingRow::from_manifest(
            manifest,
            relative_path,
            self.root_kind,
            self.profile_id.as_deref(),
        );
        row.codec = Some(self.codec.clone());
        row.fps = Some(self.fps);
        // `durability` is left exactly as the constructor set it (`local`). The
        // floor lives on the status path (Story 41.6), so the sink cannot know how
        // far this session got — and does not have to: `upsert_recording` applies
        // the same never-regressing floor, so a session that reached `pushed` is
        // not walked back by its own finalize.
        //
        // `width`/`height` are left null for a plainer reason: nothing in this app
        // knows a session's encoded frame size. The sidecar never reports it and
        // the manifest has no video block, so the honest answer is "unknown" until
        // a later story probes the media itself.
        Some(row)
    }

    /// Send this session's row at start.
    pub fn started(&self, manifest: &SessionManifest) {
        if let Some(row) = self.row(manifest) {
            self.report_tags(&row);
            self.port.record_started(row);
        }
    }

    /// Send the same row completed, once the session is closed.
    pub fn finalized(&self, closed: &HeldSession) {
        if let Some(row) = self.row(closed.manifest()) {
            self.report_tags(&row);
            self.port.record_finalized(row);
        }
    }

    /// Hand this session's canonical tags to the tag tree's second producer
    /// (Story 42.5, FR-143).
    ///
    /// The row's own `tags_json`, decoded — never the manifest's text — so the
    /// tree counts exactly what the `recordings` row says and the two cannot
    /// disagree about a tag. Called on both write paths for the same reason
    /// `upsert_recording` is: a finalize replaces a start, and a session that
    /// gained or lost a tag between them must be re-credited, which
    /// `keeper_notes::index::RecordingTagDelta::Upsert` does by
    /// retracting the previous list first.
    ///
    /// Desktop-only because the tag tree is: `notes_vault` does not exist on
    /// iOS, where there is no notes surface and no sidebar to count into.
    fn report_tags(&self, row: &RecordingRow) {
        if let Some(on_tags) = self.on_tags.as_ref() {
            on_tags(&row.session_id, &row.tags());
        }
    }

    /// Send one closed segment's row. `folder` is the session folder the ledger
    /// line's basename lives in; `closed_ts` is when this host saw it close.
    ///
    /// The row is built by [`RecordingSegmentRow::from_entry`] from the SAME
    /// [`SegmentEntry`] the ledger is about to record, so the row and the ledger
    /// line cannot disagree about a segment, and the relative path is joined the
    /// one way `rebuild_from_disk` joins it.
    pub fn segment(&self, folder: &Path, entry: &SegmentEntry, closed_ts: i64) {
        let Some(session_relative_path) = self.relative(folder) else {
            return;
        };
        let mut row =
            RecordingSegmentRow::from_entry(&self.session_id, &session_relative_path, entry);
        // The one thing a manifest cannot carry, so the one thing the constructor
        // leaves unset: a manifest records no per-segment close time, which is why
        // a rebuilt row has none and a live one does.
        row.closed_ts = Some(closed_ts);
        self.port.record_segment(row);
    }

    /// Send the session's new durability. Called only where the floor moved.
    pub fn durability(&self, state: RecordingDurabilityState) {
        self.port.record_durability(&self.session_id, state);
    }

    /// `path` relative to the destination root, or `None` with one debug line.
    ///
    /// Debug rather than warn, for [`RecordingSink::commit_finished_segment`]'s
    /// reason turned inside out: a session recording outside its own destination
    /// root is already visible in that path's logs, and the index has nothing to
    /// add beyond declining to store an absolute path.
    fn relative(&self, path: &Path) -> Option<String> {
        let relative = relative_session_path(&self.root, path);
        if relative.is_none() {
            tracing::debug!(
                session = %self.session_id,
                "recordings archive: this path is not under the destination root, so it is not indexed (a row may hold no absolute path)"
            );
        }
        relative
    }
}
