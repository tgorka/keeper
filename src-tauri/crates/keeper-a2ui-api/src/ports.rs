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
}

impl fmt::Display for PortError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Storage(detail) => write!(f, "a2ui storage failed: {detail}"),
            Self::Codec(detail) => write!(f, "a2ui state codec failed: {detail}"),
            Self::Header => f.write_str("a2ui blob has no known codec header"),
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
    /// The retained action log, oldest first.
    pub actions: Vec<ActionRecord>,
}

/// One change a commit applies.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Change {
    /// Write the surface's row, creating the surface if it is new.
    PutSurface(SurfaceRow),
    /// Remove the surface: its row, state, deltas and action log.
    DeleteSurface { surface_id: String },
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
}

/// A remote arrival a backend reports: the surface whose bytes changed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Arrival {
    pub surface_id: String,
}

/// What a backend calls with each remote arrival.
pub type RemoteCallback = Arc<dyn Fn(Arrival) + Send + Sync>;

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

    /// Every surface held.
    ///
    /// # Errors
    /// [`PortError::Storage`].
    fn load(&self) -> Result<Vec<StoredSurface>, PortError>;

    /// One surface, if it is held.
    ///
    /// # Errors
    /// [`PortError::Storage`].
    fn surface(&self, surface_id: &str) -> Result<Option<StoredSurface>, PortError>;

    /// Apply `changes` all or none, durably, before returning.
    ///
    /// # Errors
    /// [`PortError::Storage`]: nothing of `changes` was applied.
    fn commit(&self, changes: &[Change]) -> Result<(), PortError>;

    /// Call `callback` with every remote arrival from now on. A backend with
    /// no remote side never calls it.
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
}
