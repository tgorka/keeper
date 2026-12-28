//! The store's two ports (A2UI/AD-3): [`StateCodec`] turns a surface's state
//! document into bytes and back, and [`StateBackend`] keeps a device's
//! surfaces. Both are synchronous and `Send + Sync` (`keeper-a2ui` calls a
//! backend on `spawn_blocking`, as `keeper-ports::Replica` callers do), and
//! both deal in opaque bytes: only `keeper-a2ui` decodes them and merges
//! (INV-4).
//!
//! Every stored snapshot and delta starts with [`CODEC_HEADER`], one JSON
//! line, so keeper-hq's server checks which codec wrote a blob without the
//! codec itself (A2UI/AD-14).

use std::fmt;
use std::sync::Arc;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::origin::PanelOrigins;
use crate::saved::KeptWhy;

/// The codec every stored blob is written by.
pub const CODEC: &str = "loro";
/// The version of [`CODEC`]'s stored format.
pub const CODEC_VERSION: u32 = 1;
/// The line every stored snapshot and delta starts with.
pub const CODEC_HEADER: &[u8] = b"{\"codec\":\"loro\",\"codec_version\":1}\n";

/// The blob after its codec header.
///
/// # Errors
/// [`PortError::Header`]: `blob` does not start with [`CODEC_HEADER`].
pub fn strip_header(blob: &[u8]) -> Result<&[u8], PortError> {
    blob.strip_prefix(CODEC_HEADER).ok_or(PortError::Header)
}

/// A store's peer id: one random number per `a2ui.db`, created when the
/// database is initialized and used by every document opened from it
/// (A2UI/AD-4).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct PeerId(pub u64);

/// The authoritative local account identity that owns unsent typed text in
/// `a2ui.db`. Determined on the daemon side and never supplied by the
/// frontend.
///
/// Paired accounts hold `(server, person)`; a signed-out or unpaired device
/// uses [`TypedOwner::local_unpaired`] (empty strings, disjoint from every
/// paired identity) so signed-out typing never leaks into a signed-in account
/// and vice versa.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct TypedOwner {
    pub server: String,
    pub person: String,
}

impl TypedOwner {
    /// The distinct owner identity used when no account is signed in or paired.
    #[must_use]
    pub const fn local_unpaired() -> Self {
        Self {
            server: String::new(),
            person: String::new(),
        }
    }

    /// Nobody can say yet whose text it is: the device has not read who is
    /// signed in, or cannot. No row is ever written under it, so nothing is
    /// read by it either, and it is no paired identity, whose server is never
    /// empty.
    #[must_use]
    pub fn unknown() -> Self {
        Self {
            server: String::new(),
            person: "?".to_owned(),
        }
    }

    /// Whether it is somebody, or nobody signed in, and not [`Self::unknown`].
    #[must_use]
    pub fn is_known(&self) -> bool {
        !self.server.is_empty() || self.person.is_empty()
    }

    /// A paired account's owner identity.
    #[must_use]
    pub fn paired(server: impl Into<String>, person: impl Into<String>) -> Self {
        Self {
            server: server.into(),
            person: person.into(),
        }
    }
}

/// A point-in-time snapshot of the daemon's authoritative [`TypedOwner`]
/// paired with a monotonic transition `epoch`.
///
/// `epoch` strictly advances on every sign-in, sign-out, unpair, server
/// change, removal, or account switch so that even an unobserved `A -> B -> A`
/// cycle invalidates tokens issued before the transition.
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
pub struct OwnerSnapshot {
    pub owner: TypedOwner,
    pub epoch: u64,
}

impl OwnerSnapshot {
    /// Construct a snapshot from `owner` and its monotonic transition `epoch`.
    #[must_use]
    pub const fn new(owner: TypedOwner, epoch: u64) -> Self {
        Self { owner, epoch }
    }

    /// Snapshot for the distinct local-unpaired identity at `epoch`.
    #[must_use]
    pub const fn local_unpaired(epoch: u64) -> Self {
        Self {
            owner: TypedOwner::local_unpaired(),
            epoch,
        }
    }
}

/// Provides the current authoritative [`OwnerSnapshot`] for the local process:
/// [`TypedOwner::unknown`] while it cannot be said.
pub type OwnerProvider = Arc<dyn Fn() -> OwnerSnapshot + Send + Sync>;

/// What a port could not do.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PortError {
    /// The backend's storage failed: the store answers `INTERNAL` or
    /// `UNAVAILABLE` and changes nothing.
    Storage(String),
    /// The codec could not encode, decode or apply bytes or a value.
    Codec(String),
    /// A blob that does not start with [`CODEC_HEADER`].
    Header,
    /// A kept state named by a take or removal is no longer there.
    UnknownKept,
    /// A kept state holds unsent typed text belonging to another account and
    /// cannot be removed by the current account.
    OtherOwnerTyped,
    /// The authoritative signed-in account or panel document changed before
    /// the write committed.
    OwnerChanged,
}

impl fmt::Display for PortError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Storage(detail) => write!(f, "a2ui storage failed: {detail}"),
            Self::Codec(detail) => write!(f, "a2ui state codec failed: {detail}"),
            Self::Header => f.write_str("a2ui blob has no known codec header"),
            Self::UnknownKept => f.write_str("no such kept state"),
            Self::OtherOwnerTyped => {
                f.write_str("kept state holds unsent typed text for another account")
            }
            Self::OwnerChanged => f.write_str("signed-in account or panel changed before commit"),
        }
    }
}

impl std::error::Error for PortError {}

/// A surface's row: its definition and its counters, never its state.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SurfaceRow {
    pub surface_id: String,
    pub title: Option<String>,
    /// Bumped by every `a2ui.surface_upsert` that replaces the definition.
    pub definition_rev: u64,
    /// The definition's JSON text (catalog id, components); `None` once the
    /// person dismissed the surface.
    pub definition: Option<String>,
    /// Bumped by every change of the surface; what [`crate::A2uiBatchVm`]
    /// carries.
    pub revision: u64,
    /// The SHA-256 (hex) of the owner token; the token itself is never
    /// stored.
    pub owner_token_sha256: Option<String>,
    /// The last upsert, patch, action or dismissal, in ms since the epoch.
    pub last_active_ms: u64,
    /// The sequence number of the last action appended.
    pub action_seq: u64,
    /// The generation of the surface's state document: a create, a redraw,
    /// a dismissal and the adoption of a remote higher one start a new
    /// document at a higher epoch, so two documents are never merged; a
    /// definition replaced over the same document keeps it. A new epoch is a
    /// counter in the high bits with 20 random low bits, so two writers'
    /// documents of one surface differ even from the same last epoch; it
    /// never passes 2^53 - 1, and a store takes no remote one past
    /// 2^52 - 1, so every surface keeps 2^32 documents of headroom. Each
    /// surface counts its own: no surface's epoch raises another's.
    /// Carried in every replicated row.
    pub epoch: u64,
    /// Sticky: an agent upserted or patched the surface. Local only, never
    /// replicated: a replicating backend sends such a surface only to a
    /// target the wire reaches (A2UI/AD-14).
    pub wire_authored: bool,
    /// The panel's own id, 32 random lowercase hex characters, given when the
    /// surface is created and kept by a copy restored from a saved state, so
    /// it names a panel and not a row: two rows may have one (D-125). Local
    /// only: another device gives its own to a surface that arrives there.
    pub panel_id: String,
    /// The person drew it from a saved state. No agent holds a token of it,
    /// so it takes no action (D-125). Local only.
    pub restored: bool,
    /// The sequence number of the `surface_restored` action its agent has not
    /// been seen to read; 0, there is none. Until it is read the agent changes
    /// nothing (D-125). Local only.
    pub unread_restore: u64,
    /// Who drew it, as it was told (A2UI/AD-19). Local only, and one that cannot
    /// be read is not known: it takes nothing of the surface with it.
    pub origins: PanelOrigins,
}

/// A surface's state snapshot: the codec's bytes and the version they hold.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SnapshotRow {
    /// Headed by [`CODEC_HEADER`].
    pub bytes: Vec<u8>,
    /// The codec's version vector of the snapshot, opaque.
    pub version: Vec<u8>,
}

/// One entry of a surface's action log (never part of its state).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ActionRecord {
    /// Its place in the surface's log, from 1.
    pub seq: u64,
    /// The ULID the webview minted (or the store, for a system action).
    pub action_id: String,
    /// The component the person used, or [`crate::CHROME_SOURCE`].
    pub source_component_id: String,
    pub event: String,
    /// The explicitly bound context, and nothing else of the data model.
    pub context: Map<String, Value>,
    /// When it was appended, in ms since the epoch.
    pub at_ms: u64,
}

/// Everything a backend holds of one surface.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StoredSurface {
    pub row: SurfaceRow,
    /// The latest snapshot, if one was written.
    pub snapshot: Option<SnapshotRow>,
    /// The deltas after the snapshot, in arrival order, each headed by
    /// [`CODEC_HEADER`].
    pub deltas: Vec<Vec<u8>>,
    /// The retained action log, oldest first. An entry that cannot be read is
    /// left out, and stays in the backend until the log's bound takes it.
    pub actions: Vec<ActionRecord>,
    /// A text of `row` is not UTF-8, and stands there with replacement
    /// characters: nothing of the surface may be drawn or sent.
    pub unreadable: bool,
}

/// The exact post-restore surface version a [`KeptWhy::RestoredOver`] backup
/// was created to undo, binding terminal-slot Undo eligibility (when only one
/// counter transition remains) to the originating surface without intervening
/// mutations.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UndoTarget {
    pub epoch: u64,
    pub definition_rev: u64,
    pub revision: u64,
}

/// A panel's last state, to be kept on this device alone (D-125).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeptState {
    /// 32 random lowercase hex characters.
    pub kept_id: String,
    pub panel_id: String,
    /// The surface it was.
    pub surface_id: String,
    pub why: KeptWhy,
    /// The clock when it was kept.
    pub kept_at_ms: u64,
    pub wire_authored: bool,
    /// Who drew it, as it was told.
    pub origins: PanelOrigins,
    pub content: KeptContent,
    /// Present for a [`KeptWhy::RestoredOver`] backup that returned an `undo`
    /// id: the originating surface's post-restore `(epoch, definition_rev,
    /// revision)`.
    pub undo_target: Option<UndoTarget>,
}

impl KeptState {
    /// The bytes of its texts and its blob; 0 for what the backend holds.
    #[must_use]
    pub fn bytes(&self) -> u64 {
        let (title, rest) = match &self.content {
            KeptContent::Json {
                title,
                definition,
                state,
            } => (title, definition.len() + state.len()),
            KeptContent::Blob {
                title,
                definition,
                snapshot,
            } => (title, definition.len() + snapshot.len()),
            KeptContent::Held => return 0,
        };
        u64::try_from(rest + title.as_ref().map_or(0, String::len)).unwrap_or(u64::MAX)
    }
}

/// What of a panel is kept.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum KeptContent {
    /// The definition's text, which names its catalog, digest and slot, and
    /// `/state` as JSON.
    Json {
        title: Option<String>,
        definition: String,
        state: String,
    },
    /// The same, `/state` as a snapshot of the codec without its history: it
    /// nests deeper than JSON is read.
    Blob {
        title: Option<String>,
        definition: String,
        snapshot: Vec<u8>,
    },
    /// Whatever the backend holds of the surface, copied byte by byte, for it
    /// cannot be read.
    Held,
}

/// What a backend says of a kept state without its content.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeptRow {
    pub kept_id: String,
    pub panel_id: String,
    pub surface_id: String,
    pub title: Option<String>,
    pub why: KeptWhy,
    /// The clock when it was kept; where that is later than now, as long ago as
    /// it is old.
    pub kept_at_ms: u64,
    /// How long it has been kept, by a clock that is not believed at once when
    /// it jumps.
    pub age_ms: u64,
    pub wire_authored: bool,
    /// The bytes of its texts and blobs.
    pub bytes: u64,
    /// Its `/state` is not JSON.
    pub raw: bool,
    /// True when this kept state holds unsent typed text belonging to the
    /// queried [`TypedOwner`].
    pub has_typed: bool,
}

/// A kept state with its content.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct KeptWhole {
    pub row: KeptRow,
    /// It has a title, which is not UTF-8.
    pub title_lost: bool,
    /// Its stored `/state` cannot be read (non-UTF-8, wrong type, missing for a
    /// JSON-kept state, or empty/corrupted/mismatched raw blobs): never read as
    /// an empty `{}`.
    pub state_lost: bool,
    /// The queried [`TypedOwner`]'s stored unsent typed text cannot be read
    /// (non-UTF-8, wrong type, or invalid JSON/structure): never silently
    /// dropped as absent.
    pub typed_lost: bool,
    /// `None` where it is not UTF-8.
    pub definition: Option<String>,
    /// `/state` as JSON; `None` where it is in `blobs` or lost.
    pub state: Option<String>,
    /// A snapshot and the deltas after it, in order.
    pub blobs: Vec<Vec<u8>>,
    /// Who drew it, as it was told: nothing also where that cannot be read.
    pub origins: PanelOrigins,
    /// The queried [`TypedOwner`]'s unsent typed text as JSON, if any was kept
    /// with this state; always `None` for any other owner.
    pub typed: Option<String>,
    /// The originating post-restore surface version for a
    /// [`KeptWhy::RestoredOver`] backup, if recorded.
    pub undo_target: Option<UndoTarget>,
}

/// One change a commit applies.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Change {
    /// Write the surface's row, creating the surface if it is new.
    PutSurface(SurfaceRow),
    /// Remove the surface: its row, state, deltas and action log.
    DeleteSurface { surface_id: String },
    /// Remove the surface from this device only (an idle eviction): as
    /// [`Change::DeleteSurface`] here, and a replicating backend never sends
    /// it.
    EvictSurface { surface_id: String },
    /// Replace the snapshot and drop the first `covered` deltas, which it
    /// covers (compaction); `None` drops the snapshot too (a dismissal).
    /// `covered` never exceeds the deltas the surface holds: a backend
    /// refuses a commit that asks for more with [`PortError::Storage`] and
    /// applies nothing of it.
    ReplaceState {
        surface_id: String,
        snapshot: Option<SnapshotRow>,
        covered: usize,
    },
    /// Append one delta.
    AppendDelta { surface_id: String, bytes: Vec<u8> },
    /// Append one action.
    AppendAction {
        surface_id: String,
        action: ActionRecord,
    },
    /// Drop the actions up to and including `through_seq`.
    DropActions {
        surface_id: String,
        through_seq: u64,
    },
    /// Keep a panel's state, before the change of the same commit that removes
    /// or replaces it. The kept ones past a bound of `limits.json` go in the same
    /// transaction. What the person saved ([`KeptWhy::Saved`]) and all others have the
    /// states of a panel and the panels each for themselves, and the bytes together.
    /// The last to go is what this commit leaves of a panel that goes or that a person
    /// replaces, then what the person saved, then typed text, a higher
    /// [`KeptWhy::weight`] and the newer. The way back of a restore
    /// and what the person saves are there once this is committed: a backend that
    /// cannot keep one fails the commit. What is `a2uiKeptTtlMs` old
    /// goes as well. This and those below are this device's alone: a replicating
    /// backend hands nothing of them on.
    KeepState(KeptState),
    /// A kept state is drawn in the place of its panel, and kept no more for
    /// `owner` (preserving the row intact if another account holds `kept_typed`
    /// on it). Fails with [`PortError::UnknownKept`] if no matching row exists.
    TakeKept { kept_id: String, owner: TypedOwner },
    /// The person removes one kept state. Fails with [`PortError::UnknownKept`]
    /// if absent, or [`PortError::OtherOwnerTyped`] if another account holds
    /// `kept_typed` on it.
    RemoveKept { kept_id: String, owner: TypedOwner },
    /// The person removes every kept state of a panel that does not hold
    /// another account's `kept_typed` (and clears `owner`'s own `kept_typed`
    /// from any shared row). Fails with [`PortError::UnknownKept`] if none was
    /// there, or [`PortError::OtherOwnerTyped`] if all rows belong exclusively
    /// to another account's typing.
    RemoveKeptOf { panel_id: String, owner: TypedOwner },
    /// The person removes a surface the store left where it lies
    /// ([`StateBackend::set_aside`]), from this device only. Fails with
    /// [`PortError::OtherOwnerTyped`] if another account holds live `typed`
    /// text on it.
    RemoveLeft {
        surface_id: String,
        owner: TypedOwner,
    },
    /// Remove every kept state that is `a2uiKeptTtlMs` old at `now_ms`.
    ExpireKept { now_ms: u64 },
    /// Upsert one account's unsent typed text for a live surface on this device
    /// alone. Never replicated.
    PutTyped {
        surface_id: String,
        owner: TypedOwner,
        typed: String,
        bytes: u64,
        updated_at_ms: u64,
    },
    /// Delete one account's unsent typed text for a surface on this device
    /// alone, leaving any other account's rows untouched. Never replicated.
    DeleteTyped {
        surface_id: String,
        owner: TypedOwner,
    },
    /// Clear all accounts' live unsent typed text for a surface that has been
    /// dismissed or replaced (after `KeepState` has carried it into
    /// `kept_typed`). Never replicated.
    ClearSurfaceTyped { surface_id: String },
    /// Re-filter every owner's live unsent typed row on `surface_id` against
    /// newly secret-marked `/draft/...` paths after a definition update,
    /// stripping or deleting matching entries and marking disk erasure when any
    /// bytes were removed. Never replicated.
    StripTypedSecrets {
        surface_id: String,
        secret_paths: Vec<String>,
    },
}

/// What one surface id's removed documents leave behind: the highest epoch
/// a removed row of it had, and the highest revision its removal batches
/// carried (the removed row's revision + 1). A re-created surface of that
/// id starts above both, so no replica mistakes its new document for the
/// old one and no renderer drops its batches as seen. Floors are per
/// surface id: no row of one surface raises another's (Review 2 (Neon)).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Floor {
    pub epoch: u64,
    pub revision: u64,
    /// Set when the surface was deleted (not evicted) and its last row was
    /// the tombstone `(epoch, tombstone_rev)` (no definition, no title):
    /// a replicating store takes no definition of this id ordered at or
    /// below that tombstone. An eviction clears it: an evicted surface may
    /// be adopted again.
    pub tombstone_rev: Option<u64>,
}

impl Floor {
    /// The floor after `row` is removed: deleted (`Change::DeleteSurface`)
    /// or evicted (`Change::EvictSurface`).
    #[must_use]
    pub fn raised(self, row: &SurfaceRow, deleted: bool) -> Self {
        let tombstone_rev = if deleted && row.definition.is_none() && row.epoch >= self.epoch {
            Some(row.definition_rev)
        } else if row.epoch >= self.epoch {
            None
        } else {
            self.tombstone_rev
        };
        Self {
            epoch: self.epoch.max(row.epoch),
            revision: self.revision.max(row.revision.saturating_add(1)),
            tombstone_rev,
        }
    }
}

/// Every surface id's [`Floor`].
pub type Floors = std::collections::BTreeMap<String, Floor>;

/// What a replica holds of a surface, as a backend reports it: opaque to
/// the backend, decoded and validated only by the store (INV-4).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Remote {
    /// A definition row. `definition` is its JSON text (catalog id,
    /// components); `None` once the surface was dismissed or deleted on the
    /// device that wrote it, and then `title` is `None` too (a store refuses
    /// a tombstone that keeps a title).
    Surface {
        epoch: u64,
        definition_rev: u64,
        title: Option<String>,
        definition: Option<String>,
    },
    /// A snapshot or a delta of the surface's state document at `epoch`,
    /// headed by [`CODEC_HEADER`].
    State { epoch: u64, bytes: Vec<u8> },
}

/// A remote arrival a backend reports: one row of one surface.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Arrival {
    pub surface_id: String,
    pub remote: Remote,
}

/// What the store made of an [`Arrival`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Receipt {
    /// Taken, or nothing to take (older than what the store holds): the
    /// backend need not deliver it again until the row changes.
    Applied,
    /// Not applicable yet (a delta waiting for its dependency, a state
    /// whose definition has not arrived, a full store): deliver it again.
    Deferred,
    /// Refused (off the catalog, outside `/state`, malformed, too large):
    /// never delivered again until the row changes.
    Refused,
}

/// What a backend calls with each remote arrival.
pub type RemoteCallback = Arc<dyn Fn(Arrival) -> Receipt + Send + Sync>;

/// Where a device's surfaces are kept: `LocalSqliteBackend` (E01) or
/// `SyncularBackend` (E04). The composition root picks one per data
/// directory; no operation input names a backend. A backend never decodes
/// codec bytes.
pub trait StateBackend: Send + Sync {
    /// The store's peer id, created once with the database.
    ///
    /// # Errors
    /// [`PortError::Storage`].
    fn peer_id(&self) -> Result<PeerId, PortError>;

    /// Every surface held. The store calls it once, as it opens, before a
    /// replicating backend's loop runs (no row is written yet): the store
    /// then evicts the rows it refuses with one [`Change::EvictSurface`]
    /// commit, which drops whatever `load` queued for them.
    ///
    /// # Errors
    /// [`PortError::Storage`].
    fn load(&self) -> Result<Vec<StoredSurface>, PortError>;

    /// One surface, if it is held.
    ///
    /// # Errors
    /// [`PortError::Storage`].
    fn surface(&self, surface_id: &str) -> Result<Option<StoredSurface>, PortError>;

    /// The [`Floor`] of every surface id deleted or evicted, persisted with
    /// the surfaces.
    ///
    /// # Errors
    /// [`PortError::Storage`].
    fn floors(&self) -> Result<Floors, PortError>;

    /// Every kept state without its content, oldest first, with its age at
    /// `now_ms` and whether it holds unsent typed text for `owner`. One whose
    /// row cannot be read is passed over.
    ///
    /// # Errors
    /// [`PortError::Storage`].
    fn kept(&self, now_ms: u64, owner: &TypedOwner) -> Result<Vec<KeptRow>, PortError>;

    /// One kept state whole, if it is there and its row can be read, including
    /// only the unsent typed text belonging to `owner`.
    ///
    /// # Errors
    /// [`PortError::Storage`].
    fn kept_whole(
        &self,
        kept_id: &str,
        now_ms: u64,
        owner: &TypedOwner,
    ) -> Result<Option<KeptWhole>, PortError>;

    /// One surface's live unsent typed text JSON for `owner`, if any.
    ///
    /// # Errors
    /// [`PortError::Storage`].
    fn typed_get(&self, surface_id: &str, owner: &TypedOwner) -> Result<Option<String>, PortError>;

    /// Every owner's raw live `typed` JSON text for `surface_id` (`None` where
    /// a stored row is not valid UTF-8 text), so `restore_here` can validate
    /// displaced live typing before creating an Undo backup.
    ///
    /// # Errors
    /// [`PortError::Storage`].
    fn surface_typed_raw(&self, surface_id: &str) -> Result<Vec<Option<String>>, PortError>;

    /// How many kept states holding unsent typed text for `owner` have been
    /// dropped under a storage bound on this device.
    ///
    /// # Errors
    /// [`PortError::Storage`].
    fn typed_dropped(&self, owner: &TypedOwner) -> Result<u64, PortError>;

    /// Remove one kept state by `kept_id` on behalf of `owner`, refusing with
    /// [`PortError::OtherOwnerTyped`] if another account holds `kept_typed` on
    /// it. Returns the exact number of rows deleted in the transaction, or
    /// [`PortError::UnknownKept`] if zero rows matched.
    ///
    /// # Errors
    /// [`PortError::UnknownKept`], [`PortError::OtherOwnerTyped`], or
    /// [`PortError::Storage`].
    fn remove_kept(&self, kept_id: &str, owner: &TypedOwner) -> Result<u64, PortError>;

    /// As [`StateBackend::remove_kept`], evaluating `guard` inside the write
    /// transaction immediately before `COMMIT` and rolling back if `guard`
    /// fails.
    ///
    /// # Errors
    /// Any [`PortError`] returned by `guard` or [`StateBackend::remove_kept`];
    /// nothing is removed on error.
    fn remove_kept_guarded(
        &self,
        kept_id: &str,
        owner: &TypedOwner,
        guard: &dyn Fn() -> Result<(), PortError>,
    ) -> Result<u64, PortError> {
        guard()?;
        self.remove_kept(kept_id, owner)
    }

    /// Remove every kept state of `panel_id` on behalf of `owner`, preserving
    /// any kept row carrying another account's `kept_typed` (clearing only
    /// `owner`'s own `kept_typed` from shared rows). Returns the number of
    /// `kept` rows deleted, [`PortError::UnknownKept`] if zero rows matched, or
    /// [`PortError::OtherOwnerTyped`] if every row belonged exclusively to
    /// another account's typing.
    ///
    /// # Errors
    /// [`PortError::UnknownKept`], [`PortError::OtherOwnerTyped`], or
    /// [`PortError::Storage`].
    fn remove_kept_of(&self, panel_id: &str, owner: &TypedOwner) -> Result<u64, PortError>;

    /// As [`StateBackend::remove_kept_of`], evaluating `guard` inside the write
    /// transaction immediately before `COMMIT` and rolling back if `guard`
    /// fails.
    ///
    /// # Errors
    /// Any [`PortError`] returned by `guard` or [`StateBackend::remove_kept_of`];
    /// nothing is removed on error.
    fn remove_kept_of_guarded(
        &self,
        panel_id: &str,
        owner: &TypedOwner,
        guard: &dyn Fn() -> Result<(), PortError>,
    ) -> Result<u64, PortError> {
        guard()?;
        self.remove_kept_of(panel_id, owner)
    }

    /// Rewrite what is on the disk without the pieces of kept states that were
    /// removed, if any were since it was done last. It takes as long as the whole
    /// file does, so it is never done for an agent's call, and for what only a
    /// bound or an age let go at most once a day.
    ///
    /// # Errors
    /// [`PortError::Storage`]: it could not be done now and stays owed.
    fn wipe(&self, now_ms: u64) -> Result<(), PortError>;

    /// The surfaces the store leaves where they lie: it neither draws them nor
    /// could it let go of them. Called once, as the store opens. A backend with
    /// a remote side forgets what [`StateBackend::load`] queued for them and
    /// touches no row.
    fn set_aside(&self, _surface_ids: &[String]) {}

    /// Apply `changes` all or none, durably, before returning.
    /// [`Change::DeleteSurface`] and [`Change::EvictSurface`] raise the
    /// removed id's [`Floor`] ([`Floor::raised`]) in the same transaction.
    ///
    /// # Errors
    /// [`PortError::Storage`]: nothing of `changes` was applied.
    fn commit(&self, changes: &[Change]) -> Result<(), PortError>;

    /// Apply `changes` all or none, durably, only when `guard` succeeds
    /// immediately before commit. Transactional backends evaluate `guard`
    /// inside the write transaction immediately before `COMMIT`, rolling back
    /// every change if `guard` fails.
    ///
    /// # Errors
    /// Any [`PortError`] returned by `guard` or [`StateBackend::commit`];
    /// nothing of `changes` was committed.
    fn commit_guarded(
        &self,
        changes: &[Change],
        guard: &dyn Fn() -> Result<(), PortError>,
    ) -> Result<(), PortError> {
        guard()?;
        self.commit(changes)
    }

    /// Apply `changes` that came from a replica (an [`Arrival`] the store
    /// took): as [`StateBackend::commit`], and a replicating backend never
    /// sends them back.
    ///
    /// # Errors
    /// As [`StateBackend::commit`].
    fn commit_arrival(&self, changes: &[Change]) -> Result<(), PortError> {
        self.commit(changes)
    }

    /// Call `callback` with every remote arrival from now on, with no lock
    /// of the backend held. A backend with no remote side never calls it.
    fn on_remote(&self, callback: RemoteCallback);
}

/// A surface's state as a document of the codec, and its bytes. The only
/// implementation is `keeper-a2ui`'s `LoroCodec`.
pub trait StateCodec: Send + Sync {
    /// The codec's document.
    type Doc: Send;

    /// The line its stored blobs start with ([`CODEC_HEADER`]).
    fn header(&self) -> &'static [u8];

    /// An empty document of `peer`.
    ///
    /// # Errors
    /// [`PortError::Codec`].
    fn empty(&self, peer: PeerId) -> Result<Self::Doc, PortError>;

    /// A copy of `doc`, of the same peer, to apply a multi-patch batch or a
    /// remote import on: the store commits it (replacing `doc`) when every
    /// step succeeds and drops it otherwise, so a batch applies all or
    /// nothing and a failed import leaves `doc` as it was (I1).
    ///
    /// # Errors
    /// [`PortError::Codec`].
    fn fork(&self, doc: &Self::Doc) -> Result<Self::Doc, PortError>;

    /// Set the value at the JSON pointer `pointer`; `null` deletes it.
    ///
    /// # Errors
    /// [`PortError::Codec`]: the pointer does not address a settable place.
    fn set(&self, doc: &mut Self::Doc, pointer: &str, value: &Value) -> Result<(), PortError>;

    /// The whole document as a snapshot blob.
    ///
    /// # Errors
    /// [`PortError::Codec`].
    fn snapshot(&self, doc: &Self::Doc) -> Result<Vec<u8>, PortError>;

    /// The changes since the version `since` as a delta blob.
    ///
    /// # Errors
    /// [`PortError::Codec`]: `since` is not a version of the codec.
    fn delta(&self, doc: &Self::Doc, since: &[u8]) -> Result<Vec<u8>, PortError>;

    /// The document's version vector, opaque.
    ///
    /// # Errors
    /// [`PortError::Codec`].
    fn version(&self, doc: &Self::Doc) -> Result<Vec<u8>, PortError>;

    /// Merge a snapshot or delta blob; idempotent and order-free.
    ///
    /// # Errors
    /// [`PortError::Header`] or [`PortError::Codec`]: nothing was merged.
    fn import(&self, doc: &mut Self::Doc, blob: &[u8]) -> Result<(), PortError>;

    /// The document's deep value, as JSON.
    ///
    /// # Errors
    /// [`PortError::Codec`].
    fn value(&self, doc: &Self::Doc) -> Result<Value, PortError>;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_header_is_one_json_line_naming_the_codec() {
        let (line, rest) = CODEC_HEADER.split_at(CODEC_HEADER.len() - 1);
        assert_eq!(rest, b"\n");
        let header: Value = serde_json::from_slice(line).expect("a JSON line");
        assert_eq!(
            header,
            serde_json::json!({"codec": CODEC, "codec_version": CODEC_VERSION})
        );
        let mut blob = CODEC_HEADER.to_vec();
        blob.extend_from_slice(b"\x01\x02");
        assert_eq!(strip_header(&blob), Ok(&b"\x01\x02"[..]));
        assert_eq!(strip_header(b"\x01\x02"), Err(PortError::Header));
    }

    #[test]
    fn the_ports_are_object_safe_or_send_and_sync() {
        fn send_sync<T: Send + Sync + ?Sized>() {}
        send_sync::<dyn StateBackend>();
        send_sync::<RemoteCallback>();
    }

    /// A backend with no remote side commits an arrival as any change.
    #[test]
    fn an_arrival_commits_as_a_change_by_default() {
        #[derive(Default)]
        struct Counting(std::sync::Mutex<Vec<Change>>);
        impl StateBackend for Counting {
            fn peer_id(&self) -> Result<PeerId, PortError> {
                Ok(PeerId(1))
            }
            fn load(&self) -> Result<Vec<StoredSurface>, PortError> {
                Ok(Vec::new())
            }
            fn surface(&self, _: &str) -> Result<Option<StoredSurface>, PortError> {
                Ok(None)
            }
            fn floors(&self) -> Result<Floors, PortError> {
                Ok(Floors::default())
            }
            fn kept(&self, _: u64, _: &TypedOwner) -> Result<Vec<KeptRow>, PortError> {
                Ok(Vec::new())
            }
            fn kept_whole(
                &self,
                _: &str,
                _: u64,
                _: &TypedOwner,
            ) -> Result<Option<KeptWhole>, PortError> {
                Ok(None)
            }
            fn typed_get(&self, _: &str, _: &TypedOwner) -> Result<Option<String>, PortError> {
                Ok(None)
            }
            fn surface_typed_raw(&self, _: &str) -> Result<Vec<Option<String>>, PortError> {
                Ok(Vec::new())
            }
            fn typed_dropped(&self, _: &TypedOwner) -> Result<u64, PortError> {
                Ok(0)
            }
            fn remove_kept(&self, kept_id: &str, owner: &TypedOwner) -> Result<u64, PortError> {
                self.commit(&[Change::RemoveKept {
                    kept_id: kept_id.to_owned(),
                    owner: owner.clone(),
                }])?;
                Ok(1)
            }
            fn remove_kept_of(&self, panel_id: &str, owner: &TypedOwner) -> Result<u64, PortError> {
                self.commit(&[Change::RemoveKeptOf {
                    panel_id: panel_id.to_owned(),
                    owner: owner.clone(),
                }])?;
                Ok(1)
            }
            fn wipe(&self, _: u64) -> Result<(), PortError> {
                Ok(())
            }
            fn commit(&self, changes: &[Change]) -> Result<(), PortError> {
                self.0
                    .lock()
                    .map_err(|_| PortError::Storage("poisoned".to_owned()))?
                    .extend_from_slice(changes);
                Ok(())
            }
            fn on_remote(&self, _: RemoteCallback) {}
        }
        let backend = Counting::default();
        let change = Change::EvictSurface {
            surface_id: "orders".to_owned(),
        };
        backend
            .commit_arrival(std::slice::from_ref(&change))
            .expect("commit");
        assert_eq!(*backend.0.lock().expect("lock"), vec![change]);
        let callback: RemoteCallback = Arc::new(|_| Receipt::Deferred);
        let receipt = callback(Arrival {
            surface_id: "orders".to_owned(),
            remote: Remote::State {
                epoch: 1,
                bytes: CODEC_HEADER.to_vec(),
            },
        });
        assert_eq!(receipt, Receipt::Deferred);
    }
}
