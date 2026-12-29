//! The store: one per data directory (A2UI/AD-12), the only owner of A2UI
//! state (INV-4). Every call validates its whole input first (A2UI/AD-6);
//! a change is applied to a fork of the surface's document, persisted, and
//! only then swapped in and emitted to `state_watch` subscribers, so a
//! refusal or a storage failure changes nothing (I1).
//!
//! The store is synchronous; an async caller runs it on `spawn_blocking`
//! (A2UI/AD-3). The mutating operations are crate-private: only the
//! module's facade (feature `module`) reaches them, behind the `Present`
//! (or, for `action_emit`, `Decide`) witness.

use std::collections::{BTreeMap, VecDeque};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock, RwLockReadGuard, RwLockWriteGuard};
use std::time::Instant;

use keeper_a2ui_api::op::{
    ActionAnswer, ActionEmitInput, ActionEmitOutput, ActionPollInput, ActionPollOutput,
    StateGetInput, StateGetOutput, StatePatchInput, StatePatchOutput, StateSnapshotOutput,
    StateWatchInput, SurfaceDeleteOutput, SurfaceInput, SurfaceUpsertInput, SurfaceUpsertOutput,
};
use keeper_a2ui_api::saved::KeptWhy;
use keeper_a2ui_api::{
    reason, A2uiBatchVm, A2uiMessage, A2uiPanelOrigin, A2uiSaveAsk, ActionRecord, Arrival, Catalog,
    Change, Floor, Floors, OwnerProvider, OwnerSnapshot, PanelOrigins, PeerId, PortError, Receipt,
    Remote, SnapshotRow, StateBackend, StateCodec, SurfaceRow, TypedOwner, CATALOG_ID,
    CHROME_SOURCE, DISMISSED_EVENT, LIMITS, RESTORED_EVENT,
};
use loro::{ContainerID, ContainerType, LoroDoc, VersionVector, ID};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use tokio::sync::mpsc::error::TrySendError;
use tokio::sync::mpsc::{channel, Receiver, Sender};
use tracing::field::Empty;

use crate::clock::Clock;
use crate::codec::{lookup, LoroCodec, STATE_ROOT};
use crate::error::{A2uiError, Code};
use crate::origin;
use crate::sqlite::LocalSqliteBackend;
use crate::validate::{self, Validators};

mod kept;
pub(crate) mod save_ask;
mod saved;
mod typed;

use kept::{last_state, noted};
use saved::new_panel_id;
pub(crate) use saved::{
    keys_in_order, parse_kept_definition, parse_kept_json_state, parse_kept_typed,
};

/// Who calls: the person, through keeper's shell, or an agent, through
/// keeper's socket (`Caller::Local` and `Caller::Wire` of the runtime).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Caller {
    /// Needs no owner token; dismisses rather than deletes.
    Person,
    /// Reaches an existing surface only with the token its create answered.
    Agent,
}

/// A surface's definition, as its row keeps it (JSON text) and the synced
/// envelope carries it (E03-REQ-17). A remote definition with any other
/// field is refused.
///
/// `catalog_digest` is the digest of the catalog that validated it
/// (E03-REQ-30). At `keeper:a2ui/v1`'s baseline, its history's first
/// digest, the key is left out and a missing one reads as the baseline
/// (E03-REQ-31), so such a row stays the `{"catalog_id", "components"}`
/// that earlier keepers and keeper-hq's server at its pin take. A
/// `keeper:graph/v1` definition always records its digest.
///
/// `slot` is the declared slot the surface asks for (RJ/AD-7), left out
/// when it has none, so an unslotted row stays readable by earlier keepers.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Definition {
    pub(crate) catalog_id: String,
    pub(crate) components: Vec<Map<String, Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) catalog_digest: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) slot: Option<String>,
}

/// The digest a definition validated under `catalog` records: the
/// catalog's always for a catalog other than `keeper:a2ui/v1`, and for v1
/// none at its baseline (E03-REQ-30, E03-REQ-31).
fn recorded_digest(catalog: &Catalog) -> Option<String> {
    (catalog.catalog_id != CATALOG_ID || catalog.digest != catalog.baseline())
        .then(|| catalog.digest.clone())
}

impl Definition {
    /// Its text as a row keeps it, within `a2uiBatchMaxBytes`: the next start
    /// reads it under that bound ([`stored_definition`]) and evicts a surface
    /// past it, so nothing larger is accepted. It may be larger than the input
    /// it came with, by the digest it records.
    fn stored(&self) -> Result<String, A2uiError> {
        let text = serde_json::to_string(self).map_err(|e| A2uiError::internal(e.to_string()))?;
        batch_bytes(text.len())?;
        Ok(text)
    }

    /// The digest of the catalog it was validated at: its own, or the
    /// baseline.
    fn digest<'a>(&'a self, catalog: &'a Catalog) -> &'a str {
        self.catalog_digest
            .as_deref()
            .unwrap_or_else(|| catalog.baseline())
    }

    /// Whether this keeper draws it: its catalog id names one of this
    /// keeper's catalogs and its digest is one of that catalog's history
    /// (E03-REQ-32). Anything else a store holds was drawn from a newer
    /// catalog and stays undrawn (E03-REQ-33).
    fn drawn(&self, catalogs: &Validators) -> bool {
        catalogs
            .catalog(&self.catalog_id)
            .is_some_and(|catalog| self.drawn_by(catalog))
    }

    /// Whether `catalog` draws it: its id and a digest of its history.
    fn drawn_by(&self, catalog: &Catalog) -> bool {
        self.catalog_id == catalog.catalog_id && catalog.knows_digest(self.digest(catalog))
    }
}

/// One surface in memory.
struct Live {
    row: SurfaceRow,
    /// `None` once the person dismissed it: not live, kept for its token
    /// and action log until it is evicted.
    definition: Option<Definition>,
    doc: LoroDoc,
    /// The deltas the backend holds after the snapshot.
    deltas_held: usize,
    /// The retained action log, oldest first.
    actions: Vec<ActionRecord>,
    /// The highest sequence number its agent has been shown the log up to, since
    /// this store opened. A poll moves it, under the read lock, and writes
    /// nothing: whoever holds the token polls again after a restart.
    told: AtomicU64,
    /// Standing ask by this panel's agent that the person save it (Story 3.1).
    /// In memory alone: never written to `a2ui.db` or replicated, goes with the
    /// panel, and gone after a restart.
    save_ask: Option<A2uiSaveAsk>,
}

impl Live {
    /// Refuse an agent that has not read yet that the person restored an earlier
    /// state of the panel: what it sends was thought for the other one (D-125).
    /// The person is never refused.
    fn heard(&self, caller: Caller) -> Result<(), A2uiError> {
        if caller == Caller::Agent && self.row.unread_restore > self.told.load(Ordering::SeqCst) {
            return Err(A2uiError::refuse(
                reason::RESTORED_SINCE,
                "the person restored an earlier state of this panel: read surface_restored with \
                 a2ui.action_poll and look at the panel before changing it",
            ));
        }
        Ok(())
    }

    /// What is left of the mark once `caller`, who was not refused, changed the
    /// panel.
    fn unread_restore(&self, caller: Caller) -> u64 {
        match caller {
            Caller::Agent => 0,
            Caller::Person => self.row.unread_restore,
        }
    }

    fn is_live(&self) -> bool {
        self.definition.is_some()
    }

    /// Live and drawn from a catalog this keeper knows.
    fn drawn(&self, catalogs: &Validators) -> bool {
        self.definition
            .as_ref()
            .is_some_and(|definition| definition.drawn(catalogs))
    }

    /// The slot its live definition asks for.
    fn slot(&self) -> Option<String> {
        self.definition
            .as_ref()
            .and_then(|definition| definition.slot.clone())
    }

    /// The mark a batch with its definition carries (D-125).
    fn restored(&self) -> Option<bool> {
        self.row.restored.then_some(true)
    }

    /// No agent here holds a token of it: it was restored, or it came from another
    /// device (A2UI/AD-19). A click on it would be kept and never read.
    fn unheard(&self) -> bool {
        self.row.owner_token_sha256.is_none()
    }

    /// Who drew what stands there, as such a batch says it (A2UI/AD-19).
    fn origin(&self) -> Option<A2uiPanelOrigin> {
        self.row.origins.shown().cloned()
    }

    /// Whether that is what a saved state says.
    fn shows_saved(&self) -> Option<bool> {
        self.row.origins.saved.is_some().then_some(true)
    }
}

struct Inner {
    surfaces: BTreeMap<String, Live>,
    /// Per surface id, what its removed documents left ([`Floor`]): the
    /// backend's, kept equal to it. No surface's row raises another's.
    floors: Floors,
    /// When a panel's state was last kept because it was only changed, by
    /// `panel_id` ([`Inner::keep_changed`]).
    kept_changed: BTreeMap<String, u64>,
    /// The ids of stored rows that could neither be drawn nor kept elsewhere
    /// ([`kept::let_go_of_refused`]): they are not among `surfaces`, and nothing
    /// is written over them.
    left: BTreeMap<String, kept::Left>,
    /// Surface ids for which the person pressed `Not now` on an agent's save
    /// ask (Story 3.1): bounded in memory for the life of this process.
    save_ask_not_now: VecDeque<String>,
    /// Monotonic sequence counter for `A2uiSaveAsk::seq`.
    save_ask_seq: u64,
}

impl Inner {
    fn floor(&self, id: &str) -> Floor {
        self.floors.get(id).copied().unwrap_or_default()
    }

    /// The epoch of a new document of `id`: above every one it had, the
    /// held row's and every removed one's ([`next_epoch`]).
    fn next_epoch(&self, id: &str) -> Result<u64, A2uiError> {
        let held = self.surfaces.get(id).map_or(0, |live| live.row.epoch);
        next_epoch(self.floor(id).epoch.max(held))
    }

    /// The first revision of a surface `id` created where none is.
    fn first_revision(&self, id: &str) -> u64 {
        self.floor(id).revision + 1
    }

    /// `row` was removed (as the backend's [`Floor::raised`] records it).
    fn removed(&mut self, row: &SurfaceRow, deleted: bool) {
        let raised = self.floor(&row.surface_id).raised(row, deleted);
        self.floors.insert(row.surface_id.clone(), raised);
        self.drop_kept_changed(&row.panel_id);
    }

    /// The key of the tombstone `id` was deleted under, if it was.
    fn tombstone_key(&self, id: &str) -> Option<DefinitionKey> {
        let floor = self.floors.get(id)?;
        let rev = floor.tombstone_rev?;
        Some(definition_key_of(floor.epoch, rev, None, None))
    }
}

/// How many batches a `state_watch` subscriber may hold unread. A
/// subscriber whose queue is full when a batch commits is cut off (see
/// [`Watch`]): the store never waits for a reader and never buffers more
/// than this per subscriber. No `a2ui*` bound of `limits.json` names a
/// watcher's queue, so the number lives here; the opening batches always
/// fit, since the queue is never shorter than `a2uiMaxSurfaces`.
pub const WATCH_CAPACITY: usize = 256;

struct Subscriber {
    /// The one surface followed, or every surface.
    surface: Option<String>,
    caller: Caller,
    tx: Sender<A2uiBatchVm>,
    /// Set when the subscriber was cut off for falling behind.
    lagged: Arc<AtomicBool>,
}

/// An `a2ui.state_watch` subscription: the opening batches, then every
/// batch as it commits, in revision order, over a queue of at most
/// [`WATCH_CAPACITY`] unread batches.
///
/// A subscriber that falls that far behind is dropped by the store: it
/// receives the batches already queued, then the end of the stream, and
/// [`Watch::lagged`] answers `true`. It has missed revisions, so it
/// resyncs: `a2ui.state_get` (or a new watch, whose opening batches carry
/// every visible surface whole). A stream also ends after an agent's
/// followed surface is deleted, and when the store is dropped.
#[derive(Debug)]
pub struct Watch {
    rx: Receiver<A2uiBatchVm>,
    lagged: Arc<AtomicBool>,
    /// How many opening batches were queued, under the read lock that
    /// also registered the watch.
    opening: usize,
}

impl Watch {
    /// The next batch; `None` once the stream has ended.
    pub async fn recv(&mut self) -> Option<A2uiBatchVm> {
        self.rx.recv().await
    }

    /// [`Watch::recv`] for a caller outside an async runtime (it panics
    /// inside one, as tokio's does).
    pub fn blocking_recv(&mut self) -> Option<A2uiBatchVm> {
        self.rx.blocking_recv()
    }

    /// How many of the first batches are the opening: one full batch per
    /// surface the caller could see as the watch opened, counted under the
    /// same read lock that registered it, so a surface committed after it
    /// is never among them (E03.1b review (Neon) 1).
    #[must_use]
    pub fn opening(&self) -> usize {
        self.opening
    }

    /// The store cut this subscriber off for falling [`WATCH_CAPACITY`]
    /// batches behind: what it has received is not every revision.
    #[must_use]
    pub fn lagged(&self) -> bool {
        self.lagged.load(Ordering::SeqCst)
    }

    /// A batch already queued, without waiting.
    #[cfg(test)]
    pub(crate) fn try_recv(
        &mut self,
    ) -> Result<A2uiBatchVm, tokio::sync::mpsc::error::TryRecvError> {
        self.rx.try_recv()
    }
}

/// Who reaches a surface, settled before it is looked up: the person, or
/// an agent with the SHA-256 of the token it presented. Hashing first
/// costs an unknown surface what a known one costs (Review 2).
#[derive(Clone, Copy)]
enum Key {
    Person,
    Agent(Option<[u8; 32]>),
}

impl Key {
    fn of(caller: Caller, token: Option<&str>) -> Self {
        match caller {
            Caller::Person => Self::Person,
            Caller::Agent => {
                Self::Agent(token.map(|token| Sha256::digest(token.as_bytes()).into()))
            }
        }
    }
}

/// The held token hash (hex) and the presented digest are one, compared
/// in constant time; a missing or malformed hash matches nothing.
fn token_matches(held: Option<&str>, presented: Option<&[u8; 32]>) -> bool {
    let (Some(held), Some(presented)) = (held, presented) else {
        return false;
    };
    let mut decoded = [0_u8; 32];
    if hex::decode_to_slice(held, &mut decoded).is_err() {
        return false;
    }
    decoded.ct_eq(presented).into()
}

/// What [`Store::import_state`] made of a blob.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Imported {
    /// Merged: the surface is at this revision.
    Applied(u64),
    /// Nothing new.
    Unchanged,
    /// It waits for a dependency: nothing was merged or persisted.
    Deferred,
}

/// The order of a surface's definitions across devices:
/// `(epoch, definition_rev, sha256(canonical definition ‖ 0x00 ‖ title))`,
/// compared lexicographically; an absent definition or title reads as
/// empty. The greater wins on every device.
pub(crate) type DefinitionKey = (u64, u64, [u8; 32]);

/// `value` as JSON with every object's keys sorted: what a definition's
/// key hashes, so a replica that re-serializes a JSON column changes no
/// key.
fn canonical_json(value: &Value, out: &mut String) {
    match value {
        Value::Object(map) => {
            out.push('{');
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            for (i, key) in keys.into_iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                out.push_str(&Value::String(key.clone()).to_string());
                out.push(':');
                if let Some(item) = map.get(key) {
                    canonical_json(item, out);
                }
            }
            out.push('}');
        }
        Value::Array(items) => {
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                canonical_json(item, out);
            }
            out.push(']');
        }
        scalar => out.push_str(&scalar.to_string()),
    }
}

/// The key of a definition's parts (see [`DefinitionKey`]).
pub(crate) fn definition_key_of(
    epoch: u64,
    definition_rev: u64,
    definition: Option<&str>,
    title: Option<&str>,
) -> DefinitionKey {
    let text = definition.unwrap_or("");
    let canonical = match serde_json::from_str::<Value>(text) {
        Ok(value) => {
            let mut out = String::with_capacity(text.len());
            canonical_json(&value, &mut out);
            out
        }
        Err(_) => text.to_owned(),
    };
    let mut hasher = Sha256::new();
    hasher.update(canonical.as_bytes());
    hasher.update([0_u8]);
    hasher.update(title.unwrap_or("").as_bytes());
    (epoch, definition_rev, hasher.finalize().into())
}

/// The key of a surface row's definition.
pub(crate) fn definition_key(row: &SurfaceRow) -> DefinitionKey {
    definition_key_of(
        row.epoch,
        row.definition_rev,
        row.definition.as_deref(),
        row.title.as_deref(),
    )
}

/// What [`Store::export_state`] answers: a headed blob and the version the
/// document is at.
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg(test)]
pub(crate) struct StateExport {
    pub(crate) blob: Vec<u8>,
    pub(crate) version: Vec<u8>,
}

/// How far a turn is that was given out before anybody was known. Keeping replaces
/// the whole of what its owner had typed on the panel, and that turn came with an
/// empty form, whatever they had there.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Early {
    /// They have not read since they are known: nothing is kept.
    Unread,
    /// They have. Whether what is kept next holds what they had is not to be
    /// known, so that goes to the panel's kept states first.
    Read,
}

/// Tracks the daemon's authoritative [`OwnerSnapshot`] and mints random 53-bit
/// non-zero turn tokens scoped to `(owner_snapshot, surface_id, surface_epoch)`.
///
/// Clearing `surface_turns` on every `(owner, epoch)` change ensures that even
/// an unobserved `A -> B -> A` cycle invalidates earlier tokens; minting via
/// `getrandom` inside `1..=MAX_SAFE` ensures a reopened store never accepts a
/// token from an earlier store lifetime; keying by `(surface_id, surface_epoch)`
/// ensures a delayed write from before a restore, dismissal, or replacement
/// cannot overwrite the newer document's typed text (C2, H1, H6).
struct OwnerTracker {
    provider: OwnerProvider,
    last: Option<OwnerSnapshot>,
    last_issued: u64,
    surface_turns: BTreeMap<(String, u64), u64>,
    /// Those of them that were given out before anybody was known, with an empty
    /// form, until something is kept with them.
    early: BTreeMap<(String, u64), Early>,
    /// Whether it was ever said whose this device is, since the store opened.
    ever_known: bool,
}

impl OwnerTracker {
    fn new(provider: OwnerProvider) -> Self {
        Self {
            provider,
            last: None,
            last_issued: 0,
            surface_turns: BTreeMap::new(),
            early: BTreeMap::new(),
            ever_known: false,
        }
    }

    fn set_provider(&mut self, provider: OwnerProvider) {
        self.provider = provider;
    }

    fn snapshot(&mut self) -> OwnerSnapshot {
        let now = (self.provider)();
        if self.last.as_ref() != Some(&now) {
            // Nothing was given out or kept while nobody had been known yet, and whoever
            // is known first is who typed meanwhile: those turns stay good.
            if self.ever_known {
                self.surface_turns.clear();
                self.early.clear();
            }
            self.ever_known |= now.owner.is_known();
            self.last = Some(now.clone());
        }
        now
    }

    /// Whose a turn is now. Before anybody was known it may be
    /// [`TypedOwner::unknown`]: panels are read and clicked then, and only what is
    /// kept needs an owner. Once somebody was known, not knowing any more refuses,
    /// for it may be another person by now.
    fn turns_owner(&mut self) -> Result<TypedOwner, A2uiError> {
        let owner = self.snapshot().owner;
        if self.ever_known {
            known(owner)
        } else {
            Ok(owner)
        }
    }

    fn mint_turn(&self) -> Result<u64, A2uiError> {
        loop {
            let mut bytes = [0_u8; 8];
            random(&mut bytes)?;
            let candidate = u64::from_le_bytes(bytes) & MAX_SAFE;
            if candidate != 0
                && candidate != self.last_issued
                && !self.surface_turns.values().any(|&v| v == candidate)
            {
                return Ok(candidate);
            }
        }
    }

    fn issue_turn(
        &mut self,
        surface_id: &str,
        surface_epoch: u64,
    ) -> Result<(TypedOwner, u64), A2uiError> {
        let owner = self.turns_owner()?;
        let key = (surface_id.to_owned(), surface_epoch);
        let turn = if let Some(&existing) = self.surface_turns.get(&key) {
            existing
        } else {
            let fresh = self.mint_turn()?;
            self.last_issued = fresh;
            if !owner.is_known() {
                self.early.insert(key.clone(), Early::Unread);
            }
            self.surface_turns.insert(key, fresh);
            fresh
        };
        Ok((owner, turn))
    }

    fn verify_turn(
        &mut self,
        surface_id: &str,
        surface_epoch: u64,
        presented: u64,
    ) -> Result<TypedOwner, A2uiError> {
        let owner = self.turns_owner()?;
        let key = (surface_id.to_owned(), surface_epoch);
        if self.surface_turns.get(&key) == Some(&presented) {
            Ok(owner)
        } else {
            Err(A2uiError::refuse(
                reason::TYPED_OWNER_CHANGED,
                "the signed-in account or panel changed; read typed text again before writing",
            ))
        }
    }

    fn early(&self, surface_id: &str, surface_epoch: u64) -> Option<Early> {
        self.early
            .get(&(surface_id.to_owned(), surface_epoch))
            .copied()
    }

    /// The known owner has been told what is kept of the surface.
    fn read(&mut self, surface_id: &str, surface_epoch: u64) {
        if let Some(early) = self.early.get_mut(&(surface_id.to_owned(), surface_epoch)) {
            *early = Early::Read;
        }
    }

    /// Something was kept with the surface's turn: it is as any other from now on.
    fn kept(&mut self, surface_id: &str, surface_epoch: u64) {
        self.early.remove(&(surface_id.to_owned(), surface_epoch));
    }

    fn prune_surface(&mut self, surface_id: &str, keep_epoch: Option<u64>) {
        self.early
            .retain(|(id, epoch), _| id != surface_id || keep_epoch == Some(*epoch));
        self.surface_turns
            .retain(|(id, epoch), _| id != surface_id || keep_epoch == Some(*epoch));
    }
}

/// `owner`, or a refusal while nobody can say whose this device is.
pub(crate) fn known(owner: TypedOwner) -> Result<TypedOwner, A2uiError> {
    if owner.is_known() {
        Ok(owner)
    } else {
        Err(A2uiError::refuse(
            reason::TYPED_OWNER_UNKNOWN,
            "keeper does not know yet who is signed in on this device",
        ))
    }
}

/// Default owner provider used when no account provider is injected: always the
/// distinct local-unpaired identity at epoch 0.
pub(crate) fn default_owner_provider() -> OwnerProvider {
    Arc::new(|| OwnerSnapshot::local_unpaired(0))
}

/// A device's A2UI surfaces.
pub struct Store {
    backend: Box<dyn StateBackend>,
    codec: LoroCodec,
    /// The catalogs this build draws, each with its digest and history.
    catalogs: &'static Validators,
    clock: Arc<dyn Clock>,
    peer: PeerId,
    /// Authoritative current owner `(server, person)` and monotonic turn token
    /// for unsent typed text isolation.
    owner: Mutex<OwnerTracker>,
    /// `a2uiKeptMaxBytes`, as one state may have it; a test gives less.
    keeps_at_most: AtomicU64,
    /// Packed `(generation << 1) | pending_bit`: bit 0 is set while a prior
    /// disk rewrite failed (e.g. a concurrent reader held the database open);
    /// the upper 63-bit generation strictly advances on every failure and never
    /// resets on clear, preventing ABA races between concurrent retries.
    erasure_pending: AtomicU64,
    inner: RwLock<Inner>,
    /// Locked only while `inner` is (lock order: `inner`, then this).
    subscribers: Mutex<Vec<Subscriber>>,
}

impl std::fmt::Debug for Store {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Store")
            .field("peer", &self.peer)
            .finish_non_exhaustive()
    }
}

fn poisoned() -> A2uiError {
    A2uiError::internal("the a2ui store's lock is poisoned")
}

fn sha256_hex(token: &str) -> String {
    hex::encode(Sha256::digest(token.as_bytes()))
}

fn random(bytes: &mut [u8]) -> Result<(), A2uiError> {
    getrandom::getrandom(bytes).map_err(|e| A2uiError::internal(e.to_string()))
}

/// 32 random bytes, hex: the plaintext owner token, answered once.
fn new_token() -> Result<String, A2uiError> {
    let mut bytes = [0_u8; 32];
    random(&mut bytes)?;
    Ok(hex::encode(bytes))
}

/// The largest integer a replica's JSON carries exactly: 2^53 − 1.
pub(crate) const MAX_SAFE: u64 = (1 << 53) - 1;

/// The largest epoch or `definition_rev` a store takes from a replica:
/// 2^52 − 1, half the safe range, so a surface that took the largest still
/// has 2^32 documents and 2^52 definition revisions of its own above it.
pub(crate) const REMOTE_MAX: u64 = MAX_SAFE >> 1;

/// How many low bits of an epoch are random.
const EPOCH_RANDOM_BITS: u32 = 20;

/// Whether `last` has room for `steps` sequential epoch transitions within
/// [`MAX_SAFE`].
pub(crate) fn has_epoch_headroom(last: u64, steps: u64) -> bool {
    (last >> EPOCH_RANDOM_BITS)
        .checked_add(steps)
        .is_some_and(|counter| counter <= MAX_SAFE >> EPOCH_RANDOM_BITS)
}

/// The epoch of a new document after `last`: a counter in the high bits,
/// one above `last`'s, and 20 random low bits, so two devices that start a
/// document of one surface from the same `last` (both offline) write two
/// different epochs, and the higher wins whole instead of a merge of two
/// documents under one epoch.
///
/// # Errors
/// `INTERNAL`: the counter would pass [`MAX_SAFE`], or no randomness.
pub(crate) fn next_epoch(last: u64) -> Result<u64, A2uiError> {
    let counter = (last >> EPOCH_RANDOM_BITS) + 1;
    if counter > MAX_SAFE >> EPOCH_RANDOM_BITS {
        return Err(A2uiError::internal("the surface epochs are exhausted"));
    }
    let mut bytes = [0_u8; 4];
    random(&mut bytes)?;
    let low = u64::from(u32::from_le_bytes(bytes)) & ((1 << EPOCH_RANDOM_BITS) - 1);
    Ok((counter << EPOCH_RANDOM_BITS) | low)
}

/// A ULID of `now_ms` and 80 random bits, for a system action.
fn new_ulid(now_ms: u64) -> Result<String, A2uiError> {
    const ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
    let mut entropy = [0_u8; 10];
    random(&mut entropy)?;
    let mut value = u128::from(now_ms & 0xFFFF_FFFF_FFFF) << 80;
    for (i, byte) in entropy.iter().enumerate() {
        value |= u128::from(*byte) << (72 - 8 * i);
    }
    Ok((0..26)
        .map(|i| {
            let index = (value >> (125 - 5 * i)) & 0x1F;
            char::from(ALPHABET[usize::try_from(index).unwrap_or(0)])
        })
        .collect())
}

/// The next entry of the action log of `live` that is keeper's own: `event`, with
/// no context.
fn chrome_action(live: &Live, event: &str, now: u64) -> Result<ActionRecord, A2uiError> {
    Ok(ActionRecord {
        seq: live.row.action_seq + 1,
        action_id: new_ulid(now)?,
        source_component_id: CHROME_SOURCE.to_owned(),
        event: event.to_owned(),
        context: Map::new(),
        at_ms: now,
    })
}

/// An input's bytes as compact JSON: what `a2uiBatchMaxBytes` bounds.
fn input_bytes<T: Serialize>(input: &T) -> Result<usize, A2uiError> {
    serde_json::to_vec(input)
        .map(|bytes| bytes.len())
        .map_err(|e| A2uiError::internal(e.to_string()))
}

fn batch_bytes(bytes: usize) -> Result<(), A2uiError> {
    if u64::try_from(bytes).unwrap_or(u64::MAX) > LIMITS.batch_max_bytes {
        return Err(A2uiError::refuse(
            reason::BATCH_BYTES,
            "a batch larger than a2uiBatchMaxBytes",
        ));
    }
    Ok(())
}

/// A codec failure of an import: bytes the codec cannot read.
fn codec_error(error: PortError) -> A2uiError {
    match error {
        PortError::Header | PortError::Codec(_) => {
            A2uiError::refuse(reason::CODEC, "a state blob the codec cannot read")
        }
        other => A2uiError::from(other),
    }
}

/// A remote row's epoch and `definition_rev` stay within [`REMOTE_MAX`], so
/// the surface keeps room for its own later documents and revisions.
fn remote_numbers(numbers: &[u64]) -> Result<(), A2uiError> {
    if numbers.iter().any(|n| *n > REMOTE_MAX) {
        return Err(A2uiError::refuse(
            reason::DEFINITION,
            "an epoch or definition_rev past 2^52 - 1",
        ));
    }
    Ok(())
}

/// The `definition_rev` after `rev`, within [`MAX_SAFE`].
fn next_definition_rev(rev: u64) -> Result<u64, A2uiError> {
    rev.checked_add(1)
        .filter(|next| *next <= MAX_SAFE)
        .ok_or_else(|| A2uiError::internal("the surface's definition revisions are exhausted"))
}

/// A remote definition, checked by [`check_definition`] before any lock:
/// everything but its fit with the held `/state`.
fn remote_definition(text: &str, title: Option<&str>) -> Result<Definition, A2uiError> {
    batch_bytes(text.len())?;
    let definition: Definition = serde_json::from_str(text)
        .map_err(|_| A2uiError::refuse(reason::DEFINITION, "a remote definition does not parse"))?;
    check_definition(&definition, title)?;
    Ok(definition)
}

/// A definition and its title, as a store holds them. One this keeper draws
/// (one of its catalog ids, a digest of that catalog's history) is validated
/// exactly as an upsert's (E03-REQ-32). One drawn from a newer catalog, a
/// later `keeper:a2ui/vN` or `keeper:graph/vN` id or a digest outside the
/// history, is held undrawn and checked for its bounds only: strings,
/// forbidden keys and pointers, depth, component count, title (E03-REQ-33).
/// Any other catalog id is refused, so a peer cannot fill a store with
/// arbitrary catalogs. A slot is checked for its grammar only: which slots a
/// composition declares is the upsert's question, never a peer's
/// (E03-REQ-17).
fn check_definition(definition: &Definition, title: Option<&str>) -> Result<(), A2uiError> {
    if let Some(digest) = &definition.catalog_digest {
        validate::catalog_digest(digest)?;
    }
    let catalogs = validate::validators()?;
    if catalogs.by_id(&definition.catalog_id).is_none()
        && !validate::newer_catalog_id(&definition.catalog_id)
    {
        return Err(A2uiError::refuse(
            reason::NOT_IN_CATALOG,
            "a definition draws from one of keeper's catalogs",
        ));
    }
    if let Some(slot) = &definition.slot {
        validate::slot_id(slot)?;
    }
    for component in &definition.components {
        validate::scan_map(component, true)?;
        validate::json_depth(component, validate::COMPONENT_DEPTH)?;
    }
    if let Some(title) = title {
        validate::scan(&Value::String(title.to_owned()), false)?;
    }
    match catalogs.by_id(&definition.catalog_id) {
        Some(validator) if definition.drawn(catalogs) => {
            validator.definition(&definition.catalog_id, &definition.components)?;
        }
        _ => {
            validate::component_count(&definition.components)?;
        }
    }
    Ok(())
}

/// A blob past `a2uiBlobMaxBytes`, refused before it is decoded.
fn blob_bytes(bytes: usize) -> Result<(), A2uiError> {
    if u64::try_from(bytes).unwrap_or(u64::MAX) > LIMITS.blob_max_bytes {
        return Err(A2uiError::refuse(
            reason::BLOB_BYTES,
            "a state blob larger than a2uiBlobMaxBytes",
        ));
    }
    Ok(())
}

/// A codec failure of a write: the pointer addresses no settable place.
fn path_error(error: PortError) -> A2uiError {
    match error {
        PortError::Codec(_) => A2uiError::refuse(
            reason::PATH,
            "a pointer that addresses no settable place under /state",
        ),
        other => A2uiError::from(other),
    }
}

/// A stored definition's text, read as an arrival's is: within
/// `a2uiBatchMaxBytes`, and parsing as a [`Definition`] (`a2ui_definition`
/// otherwise; the error names no payload).
fn stored_definition(text: &str) -> Result<Definition, A2uiError> {
    batch_bytes(text.len())?;
    serde_json::from_str(text)
        .map_err(|_| A2uiError::refuse(reason::DEFINITION, "a stored definition does not parse"))
}

fn components_of(live: &Live) -> &[Map<String, Value>] {
    live.definition
        .as_ref()
        .map_or(&[], |definition| definition.components.as_slice())
}

/// The batch that brings a renderer from nothing to `live` at its revision.
/// A surface drawn from a catalog this keeper does not know gets
/// `createSurface` and its `/state` but no `updateComponents`, and the batch
/// carries `newerCatalog` (E03-REQ-34).
fn full_batch(
    live: &Live,
    state: Map<String, Value>,
    catalogs: &Validators,
    turn: Option<u64>,
) -> A2uiBatchVm {
    let id = live.row.surface_id.as_str();
    let mut messages = Vec::with_capacity(3);
    let newer = live.is_live() && !live.drawn(catalogs);
    if let Some(definition) = &live.definition {
        messages.push(A2uiMessage::create_surface(id, &definition.catalog_id));
        if !newer {
            messages.push(A2uiMessage::update_components(
                id,
                definition.components.clone(),
            ));
        }
    }
    messages.push(A2uiMessage::update_data_model(
        id,
        "/state",
        Value::Object(state),
    ));
    A2uiBatchVm {
        surface_id: id.to_owned(),
        revision: live.row.revision,
        title: live.row.title.clone(),
        messages,
        newer_catalog: newer.then_some(true),
        slot: live.slot(),
        restored: live.restored(),
        unheard: live.unheard().then_some(true),
        turn,
        origin: live.origin(),
        from_saved: live.shows_saved(),
        save_ask: live.save_ask.clone(),
    }
}

/// `batch` as an agent that follows its own surface gets it: without what is
/// for the person's window alone, their turn, who drew the surface, and any
/// standing ask to save.
fn for_an_agent(batch: A2uiBatchVm) -> A2uiBatchVm {
    A2uiBatchVm {
        turn: None,
        origin: None,
        from_saved: None,
        save_ask: None,
        ..batch
    }
}

fn delete_batch(surface_id: &str, revision: u64) -> A2uiBatchVm {
    A2uiBatchVm {
        surface_id: surface_id.to_owned(),
        revision,
        title: None,
        messages: vec![A2uiMessage::delete_surface(surface_id)],
        newer_catalog: None,
        slot: None,
        restored: None,
        unheard: None,
        turn: None,
        origin: None,
        from_saved: None,
        save_ask: None,
    }
}

/// `/state/<key>`, the key escaped per RFC 6901.
fn state_key_pointer(key: &str) -> String {
    format!("/state/{}", key.replace('~', "~0").replace('/', "~1"))
}

/// Every container the changes `doc` gained past `before` touched lives
/// under the Map root `"state"`: an import may create no other root, a
/// root `"state"` of another type included (it would collide with the map
/// in the deep value). A container no longer reachable from a root (one a
/// concurrent write replaced) is left to the change that attached it.
fn only_state_containers(doc: &LoroDoc, before: &VersionVector) -> Result<(), A2uiError> {
    let outside = || A2uiError::refuse(reason::OUTSIDE_STATE, "an import writes outside /state");
    let after = doc.oplog_vv();
    for (peer, end) in after.iter() {
        let from = before.get(peer).copied().unwrap_or(0);
        let Ok(len) = usize::try_from(end.saturating_sub(from)) else {
            continue;
        };
        if len == 0 {
            continue;
        }
        for container in doc.get_changed_containers_in(ID::new(*peer, from), len) {
            // A root is its own root; a child (a mergeable one too, whose
            // id is a root's) resolves through its path.
            let root = if matches!(container, ContainerID::Root { .. }) && !container.is_mergeable()
            {
                Some(container)
            } else {
                doc.get_path_to_container(&container)
                    .and_then(|path| path.into_iter().next().map(|(id, _)| id))
            };
            match root {
                Some(ContainerID::Root {
                    name,
                    container_type,
                }) if name.as_str() != STATE_ROOT || container_type != ContainerType::Map => {
                    return Err(outside());
                }
                Some(ContainerID::Normal { .. }) => return Err(outside()),
                _ => {}
            }
        }
    }
    Ok(())
}

/// A surface id fit to log: the caller's (or a replica's) text only when
/// it is well formed.
pub(crate) fn shown(surface_id: &str) -> &str {
    if validate::surface_id(surface_id).is_ok() {
        surface_id
    } else {
        "<invalid>"
    }
}

/// Run a mutating call inside its `a2ui.apply` span, recording the revision
/// it reached and how long it took.
fn traced<T>(
    surface_id: &str,
    bytes: usize,
    call: impl FnOnce() -> Result<(T, u64), A2uiError>,
) -> Result<T, A2uiError> {
    let span = tracing::info_span!(
        "a2ui.apply",
        surface = %shown(surface_id),
        revision = Empty,
        bytes = bytes,
        elapsed_us = Empty,
    );
    let _entered = span.enter();
    let started = Instant::now();
    let outcome = call();
    if let Ok((_, revision)) = &outcome {
        span.record("revision", *revision);
    }
    span.record(
        "elapsed_us",
        u64::try_from(started.elapsed().as_micros()).unwrap_or(u64::MAX),
    );
    outcome.map(|(value, _)| value)
}

impl Store {
    /// The store over `backend`: every surface it holds, loaded with the
    /// database's one peer id (A2UI/AD-4), using the local-unpaired owner
    /// identity for unsent typed text.
    ///
    /// # Errors
    /// `INTERNAL`: the backend or the codec failed.
    pub fn open(backend: Box<dyn StateBackend>, clock: Arc<dyn Clock>) -> Result<Self, A2uiError> {
        Self::open_with_owner(backend, clock, default_owner_provider())
    }

    /// The store over `backend` with an authoritative [`OwnerProvider`] for
    /// per-account isolation of unsent typed text.
    ///
    /// # Errors
    /// `INTERNAL`: the backend or the codec failed.
    pub fn open_with_owner(
        backend: Box<dyn StateBackend>,
        clock: Arc<dyn Clock>,
        owner: OwnerProvider,
    ) -> Result<Self, A2uiError> {
        let codec = LoroCodec;
        let catalogs = validate::validators()?;
        let peer = backend.peer_id()?;
        let mut floors = backend.floors()?;
        let mut surfaces = BTreeMap::new();
        // A row whose definition does not parse (a field a later keeper
        // added, corrupt JSON) or passes `a2uiBatchMaxBytes`, or whose
        // snapshot or deltas the codec cannot read, is kept raw and evicted
        // with the others `let_go_of_refused` refuses; it never keeps the
        // store from opening (review of E03.2, important 1; D-125).
        let mut unreadable = Vec::new();
        for stored in backend.load()? {
            let read = if stored.unreadable {
                Err(A2uiError::refuse(
                    reason::DEFINITION,
                    "a stored text that is not UTF-8",
                ))
            } else {
                let definition = stored.row.definition.as_deref().map(stored_definition);
                definition.transpose()
            };
            let mut doc = codec.empty(peer)?;
            let read = read.and_then(|definition| {
                let snapshot = stored.snapshot.iter().map(|snapshot| &snapshot.bytes);
                for blob in snapshot.chain(&stored.deltas) {
                    codec.import(&mut doc, blob).map_err(codec_error)?;
                }
                Ok(definition)
            });
            let definition = match read {
                Ok(definition) => definition,
                Err(error) => {
                    tracing::warn!(
                        reason = error.reason().unwrap_or_default(),
                        "a2ui: a stored panel cannot be read"
                    );
                    unreadable.push(kept::Unreadable::of(stored));
                    continue;
                }
            };
            surfaces.insert(
                stored.row.surface_id.clone(),
                Live {
                    deltas_held: stored.deltas.len(),
                    row: stored.row,
                    definition,
                    doc,
                    actions: stored.actions,
                    told: AtomicU64::new(0),
                    save_ask: None,
                },
            );
        }
        let now = clock.now_ms();
        let left = kept::let_go_of_refused(
            backend.as_ref(),
            unreadable,
            &mut surfaces,
            &mut floors,
            now,
        )?;
        let (kept, erasure_pending) = kept::kept_at_opening(backend.as_ref(), now);
        let mut inner = Inner {
            surfaces,
            floors,
            kept_changed: kept::last_changed(&kept),
            left,
            save_ask_not_now: VecDeque::new(),
            save_ask_seq: 0,
        };
        inner.prune_kept_changed(now);
        Ok(Self {
            backend,
            codec,
            catalogs,
            clock,
            peer,
            owner: Mutex::new(OwnerTracker::new(owner)),
            keeps_at_most: AtomicU64::new(LIMITS.kept_max_bytes),
            erasure_pending: AtomicU64::new(if erasure_pending { (1 << 1) | 1 } else { 0 }),
            inner: RwLock::new(inner),
            subscribers: Mutex::new(Vec::new()),
        })
    }

    /// The store over `<data_dir>/a2ui/a2ui.db`.
    ///
    /// # Errors
    /// `INTERNAL`: the database cannot be opened or read.
    pub fn open_local(data_dir: &Path, clock: Arc<dyn Clock>) -> Result<Self, A2uiError> {
        Self::open_local_with_owner(data_dir, clock, default_owner_provider())
    }

    /// The store over `<data_dir>/a2ui/a2ui.db` with an authoritative
    /// [`OwnerProvider`] for unsent typed text isolation.
    ///
    /// # Errors
    /// `INTERNAL`: the database cannot be opened or read.
    pub fn open_local_with_owner(
        data_dir: &Path,
        clock: Arc<dyn Clock>,
        owner: OwnerProvider,
    ) -> Result<Self, A2uiError> {
        Self::open_with_owner(Box::new(LocalSqliteBackend::open(data_dir)?), clock, owner)
    }

    /// Replace the authoritative [`OwnerProvider`]; previously issued turns
    /// are invalidated automatically whenever the provider's [`OwnerSnapshot`]
    /// differs from the last observed snapshot.
    pub fn set_owner_provider(&self, provider: OwnerProvider) {
        if let Ok(mut tracker) = self.owner.lock() {
            tracker.set_provider(provider);
        }
    }

    /// The current authoritative [`OwnerSnapshot`] (owner + monotonic epoch).
    pub(super) fn owner_snapshot(&self) -> Result<OwnerSnapshot, A2uiError> {
        let mut tracker = self.owner.lock().map_err(|_| poisoned())?;
        Ok(tracker.snapshot())
    }

    /// Issue (or reuse for the unchanged snapshot and document epoch) the
    /// active turn token for `(surface_id, surface_epoch)`. One issued before
    /// anybody was known stays good for whoever is known first.
    pub(super) fn issue_typed_turn(
        &self,
        surface_id: &str,
        surface_epoch: u64,
    ) -> Result<(TypedOwner, u64), A2uiError> {
        let mut tracker = self.owner.lock().map_err(|_| poisoned())?;
        tracker.issue_turn(surface_id, surface_epoch)
    }

    /// Best-effort current account and panel document turn token for stamping
    /// onto local watch batches (`Caller::Person` only).
    pub(super) fn batch_turn(&self, surface_id: &str, surface_epoch: u64) -> Option<u64> {
        self.issue_typed_turn(surface_id, surface_epoch)
            .ok()
            .map(|(_, turn)| turn)
    }

    /// `typed_get` has given the known owner what is kept of the surface.
    pub(super) fn typed_was_read(
        &self,
        surface_id: &str,
        surface_epoch: u64,
    ) -> Result<(), A2uiError> {
        let mut tracker = self.owner.lock().map_err(|_| poisoned())?;
        tracker.read(surface_id, surface_epoch);
        Ok(())
    }

    /// `owner`, where they may keep typed text on the surface now: they are known,
    /// and have read since they are. With it, whether they keep with a turn from
    /// before for the first time ([`Early::Read`]).
    pub(super) fn may_keep_typed(
        &self,
        surface_id: &str,
        surface_epoch: u64,
        owner: TypedOwner,
    ) -> Result<(TypedOwner, bool), A2uiError> {
        let owner = known(owner)?;
        let tracker = self.owner.lock().map_err(|_| poisoned())?;
        match tracker.early(surface_id, surface_epoch) {
            None => Ok((owner, false)),
            Some(Early::Read) => Ok((owner, true)),
            Some(Early::Unread) => Err(A2uiError::refuse(
                reason::TYPED_OWNER_UNKNOWN,
                "it is known since a moment ago who is signed in; read typed text again before writing",
            )),
        }
    }

    /// `typed_keep` has kept something with the surface's turn.
    pub(super) fn typed_was_kept(
        &self,
        surface_id: &str,
        surface_epoch: u64,
    ) -> Result<(), A2uiError> {
        let mut tracker = self.owner.lock().map_err(|_| poisoned())?;
        tracker.kept(surface_id, surface_epoch);
        Ok(())
    }

    /// Verify that `presented` is the active Rust-issued turn token for the
    /// current owner snapshot and `(surface_id, surface_epoch)`.
    pub(super) fn verify_typed_turn(
        &self,
        surface_id: &str,
        surface_epoch: u64,
        presented: u64,
    ) -> Result<TypedOwner, A2uiError> {
        let mut tracker = self.owner.lock().map_err(|_| poisoned())?;
        tracker.verify_turn(surface_id, surface_epoch, presented)
    }

    /// Commit-time guard verifying `presented` is still the active turn token
    /// for the current owner snapshot and `(surface_id, surface_epoch)`.
    pub(super) fn guard_typed_turn(
        &self,
        surface_id: &str,
        surface_epoch: u64,
        presented: u64,
    ) -> Result<(), PortError> {
        match self.verify_typed_turn(surface_id, surface_epoch, presented) {
            Ok(_) => Ok(()),
            Err(error) if error.reason() == Some(reason::TYPED_OWNER_CHANGED) => {
                Err(PortError::OwnerChanged)
            }
            Err(error) => Err(PortError::Storage(error.to_string())),
        }
    }

    /// Commit-time guard verifying the authoritative owner snapshot still
    /// matches `expected`.
    pub(super) fn guard_owner_snapshot(&self, expected: &OwnerSnapshot) -> Result<(), PortError> {
        let current = self
            .owner_snapshot()
            .map_err(|error| PortError::Storage(error.to_string()))?;
        if current == *expected {
            Ok(())
        } else {
            Err(PortError::OwnerChanged)
        }
    }

    /// Drop issued turns for older document generations of `surface_id`.
    pub(super) fn prune_typed_turns(&self, surface_id: &str, keep_epoch: Option<u64>) {
        if let Ok(mut tracker) = self.owner.lock() {
            tracker.prune_surface(surface_id, keep_epoch);
        }
    }

    /// Physically rewrite freed pages off disk after clearing or stripping
    /// typed text, recording ABA-free `erasure_pending` if a reader delays it.
    pub(super) fn wipe_after_erasure(&self, now: u64) -> bool {
        let seen = self.erasure_pending.load(Ordering::Acquire);
        match self.backend.wipe(now) {
            Ok(()) => {
                self.clear_erasure_pending(seen);
                false
            }
            Err(error) => {
                self.mark_erasure_pending();
                tracing::warn!(
                    %error,
                    "a2ui: the file is rewritten later, typed text was cleared"
                );
                true
            }
        }
    }

    /// Whether a previously deferred physical disk rewrite is still pending.
    #[cfg_attr(
        not(any(test, feature = "module")),
        allow(dead_code, reason = "used by module.rs under the `module` feature")
    )]
    pub(crate) fn has_erasure_pending(&self) -> bool {
        (self.erasure_pending.load(Ordering::Acquire) & 1) != 0
    }

    /// Record that physical erasure is pending, strictly advancing the packed
    /// 63-bit generation and setting bit 0 so no in-flight retry that observed
    /// an earlier generation can clear this failure.
    pub(super) fn mark_erasure_pending(&self) {
        let _ = self
            .erasure_pending
            .try_update(Ordering::AcqRel, Ordering::Acquire, |cur| {
                let next_gen = (cur >> 1).wrapping_add(1);
                Some((next_gen << 1) | 1)
            });
    }

    /// Clear only the pending bit if the packed `(generation << 1) | 1` state
    /// is still `observed`; keeping the generation intact ensures no future
    /// failure can ever reuse `observed` (preventing ABA races).
    pub(super) fn clear_erasure_pending(&self, observed: u64) {
        if (observed & 1) != 0 {
            let _ = self.erasure_pending.compare_exchange(
                observed,
                observed & !1,
                Ordering::AcqRel,
                Ordering::Acquire,
            );
        }
    }

    /// Retry a previously deferred physical disk rewrite once readers release
    /// the database; cheap no-op (one atomic load, zero DB locks) when none is
    /// pending.
    pub(crate) fn retry_erasure(&self) {
        let observed = self.erasure_pending.load(Ordering::Acquire);
        if (observed & 1) == 0 {
            return;
        }
        match self.backend.wipe(self.clock.now_ms()) {
            Ok(()) => self.clear_erasure_pending(observed),
            Err(error) => {
                self.mark_erasure_pending();
                tracing::warn!(%error, "a2ui: the file is rewritten later, kept states were removed");
            }
        }
    }

    /// The store's peer id.
    #[must_use]
    pub fn peer(&self) -> PeerId {
        self.peer
    }

    fn read(&self) -> Result<RwLockReadGuard<'_, Inner>, A2uiError> {
        self.inner.read().map_err(|_| poisoned())
    }

    fn write(&self) -> Result<RwLockWriteGuard<'_, Inner>, A2uiError> {
        self.inner.write().map_err(|_| poisoned())
    }

    /// The surface `surface_id`, when `key` may reach it: an agent with
    /// its owner token, and a dismissed surface only when `dismissed` allows.
    /// Every other case is one answer, the unknown surface's. The token was
    /// hashed before the lookup ([`Key::of`]) and its digest is compared in
    /// constant time.
    fn reach<'a>(
        inner: &'a Inner,
        key: Key,
        surface_id: &str,
        dismissed: bool,
    ) -> Result<&'a Live, A2uiError> {
        let live = inner
            .surfaces
            .get(surface_id)
            .ok_or_else(A2uiError::unknown_surface)?;
        if let Key::Agent(presented) = key {
            if !token_matches(live.row.owner_token_sha256.as_deref(), presented.as_ref()) {
                return Err(A2uiError::unknown_surface());
            }
        }
        if !dismissed && !live.is_live() {
            return Err(A2uiError::unknown_surface());
        }
        Ok(live)
    }

    /// Send `batch` to every subscriber that follows its surface, pruning
    /// closed ones (whatever they follow), one whose queue is full (cut off
    /// as lagged, never waited for) and an agent's single-surface follow
    /// after a delete.
    /// Called with the write lock held.
    fn emit(&self, batch: &A2uiBatchVm, deleted: bool) {
        let Ok(mut subscribers) = self.subscribers.lock() else {
            tracing::warn!("a2ui subscribers' lock is poisoned; a batch was not sent");
            return;
        };
        subscribers.retain(|subscriber| {
            if subscriber.tx.is_closed() {
                return false;
            }
            if subscriber
                .surface
                .as_deref()
                .is_some_and(|followed| followed != batch.surface_id)
            {
                return true;
            }
            let outgoing = match subscriber.caller {
                Caller::Agent => for_an_agent(batch.clone()),
                Caller::Person => batch.clone(),
            };
            let sent = match subscriber.tx.try_send(outgoing) {
                Ok(()) => true,
                Err(TrySendError::Full(_)) => {
                    subscriber.lagged.store(true, Ordering::SeqCst);
                    tracing::warn!(
                        capacity = WATCH_CAPACITY,
                        "an a2ui state_watch subscriber fell behind and was cut off"
                    );
                    false
                }
                Err(TrySendError::Closed(_)) => false,
            };
            let ended =
                deleted && subscriber.caller == Caller::Agent && subscriber.surface.is_some();
            sent && !ended
        });
    }

    /// Send `batch` to every person (`Caller::Person`) subscriber following its
    /// surface, never to an agent. Used for in-memory chrome state (`save_ask`)
    /// that leaves `revision` untouched and must remain invisible to agents.
    /// Called with the write lock held.
    fn emit_person(&self, batch: &A2uiBatchVm) {
        let Ok(mut subscribers) = self.subscribers.lock() else {
            tracing::warn!("a2ui subscribers' lock is poisoned; a batch was not sent");
            return;
        };
        subscribers.retain(|subscriber| {
            if subscriber.tx.is_closed() {
                return false;
            }
            if subscriber.caller != Caller::Person {
                return true;
            }
            if subscriber
                .surface
                .as_deref()
                .is_some_and(|followed| followed != batch.surface_id)
            {
                return true;
            }
            match subscriber.tx.try_send(batch.clone()) {
                Ok(()) => true,
                Err(TrySendError::Full(_)) => {
                    subscriber.lagged.store(true, Ordering::SeqCst);
                    tracing::warn!(
                        capacity = WATCH_CAPACITY,
                        "an a2ui state_watch subscriber fell behind and was cut off"
                    );
                    false
                }
                Err(TrySendError::Closed(_)) => false,
            }
        });
    }

    /// The changes that persist `doc`'s new state: one appended delta, or,
    /// past `a2uiCompactAfterDeltas`, a snapshot covering every held delta
    /// (and the remote changes still waiting for a dependency). `delta` is
    /// the blob to append when it is not `doc`'s changes since `since`.
    fn state_changes(
        &self,
        surface_id: &str,
        doc: &LoroDoc,
        since: &[u8],
        held: usize,
        delta: Option<Vec<u8>>,
    ) -> Result<(Vec<Change>, usize), A2uiError> {
        let compact = u64::try_from(held + 1).unwrap_or(u64::MAX) > LIMITS.compact_after_deltas;
        if !compact {
            let bytes = match delta {
                Some(bytes) => bytes,
                None => self.codec.delta(doc, since)?,
            };
            return Ok((
                vec![Change::AppendDelta {
                    surface_id: surface_id.to_owned(),
                    bytes,
                }],
                held + 1,
            ));
        }
        let mut changes = vec![Change::ReplaceState {
            surface_id: surface_id.to_owned(),
            snapshot: Some(SnapshotRow {
                bytes: self.codec.snapshot(doc)?,
                version: self.codec.version(doc)?,
            }),
            covered: held,
        }];
        let mut now_held = 0;
        if let Some(pending) = LoroCodec::pending(doc)? {
            changes.push(Change::AppendDelta {
                surface_id: surface_id.to_owned(),
                bytes: pending,
            });
            now_held = 1;
        }
        Ok((changes, now_held))
    }

    /// The idle surfaces a create evicts so that it fits under
    /// `a2uiMaxSurfaces`, least recently active first: none when it fits
    /// already, and `SURFACE_LIMIT` when too few have been idle for
    /// `a2uiSurfaceIdleTtlMs`. More than one goes only when the store holds
    /// more than the bound (a database written under a larger one).
    fn evictable(inner: &Inner, now: u64) -> Result<Vec<String>, A2uiError> {
        let max = usize::try_from(LIMITS.max_surfaces).unwrap_or(usize::MAX);
        let excess = (inner.surfaces.len() + 1).saturating_sub(max);
        if excess == 0 {
            return Ok(Vec::new());
        }
        let mut idle: Vec<&Live> = inner
            .surfaces
            .values()
            .filter(|live| {
                now.saturating_sub(live.row.last_active_ms) >= LIMITS.surface_idle_ttl_ms
            })
            .collect();
        if idle.len() < excess {
            return Err(A2uiError::refuse(
                reason::SURFACE_LIMIT,
                "a2uiMaxSurfaces surfaces and too few idle",
            ));
        }
        idle.sort_by(|a, b| {
            a.row
                .last_active_ms
                .cmp(&b.row.last_active_ms)
                .then_with(|| a.row.surface_id.cmp(&b.row.surface_id))
        });
        Ok(idle
            .into_iter()
            .take(excess)
            .map(|live| live.row.surface_id.clone())
            .collect())
    }

    /// Drop the evicted surface `victim` from memory, as its commit dropped
    /// it from the backend: its floor rises, and its watchers get one
    /// `deleteSurface` (E01-REQ-34, a dismissed one's included).
    fn evicted(&self, inner: &mut Inner, victim: &str) {
        if let Some(gone) = inner.surfaces.remove(victim) {
            inner.removed(&gone.row, false);
            self.prune_typed_turns(victim, None);
            self.emit(&delete_batch(victim, gone.row.revision + 1), true);
        }
    }

    /// The idle dismissed surface an arrival of a new one may evict when
    /// the store is full: the least recently active, if any has been idle
    /// for `a2uiSurfaceIdleTtlMs`. A live surface is never evicted for an
    /// arrival.
    fn evictable_for_arrival(inner: &Inner, now: u64) -> Option<String> {
        inner
            .surfaces
            .values()
            .filter(|live| {
                !live.is_live()
                    && now.saturating_sub(live.row.last_active_ms) >= LIMITS.surface_idle_ttl_ms
            })
            .min_by(|a, b| {
                a.row
                    .last_active_ms
                    .cmp(&b.row.last_active_ms)
                    .then_with(|| a.row.surface_id.cmp(&b.row.surface_id))
            })
            .map(|live| live.row.surface_id.clone())
    }

    /// `a2ui.surface_upsert`: create a surface (answering its owner token
    /// once) or replace its definition, and its whole `/state` when
    /// `state` is given. A dismissed surface is drawn again. No slot is
    /// declared: a slotted upsert is refused `a2ui_slot` (E03-REQ-16).
    #[cfg_attr(
        not(test),
        allow(
            dead_code,
            reason = "the module binds the declared-slots variant; this one declares none"
        )
    )]
    pub(crate) fn surface_upsert(
        &self,
        caller: Caller,
        input: SurfaceUpsertInput,
    ) -> Result<SurfaceUpsertOutput, A2uiError> {
        self.surface_upsert_declared(caller, input, &[])
    }

    /// [`Store::surface_upsert`] in a composition whose modules declare the
    /// slots `declared` (RJ/AD-7): a surface may ask for one of them, and
    /// for no other (`a2ui_slot`, E03-REQ-16).
    #[cfg_attr(
        not(test),
        allow(
            dead_code,
            reason = "the module binds the variant that is told the conversation"
        )
    )]
    pub(crate) fn surface_upsert_declared(
        &self,
        caller: Caller,
        input: SurfaceUpsertInput,
        declared: &[&str],
    ) -> Result<SurfaceUpsertOutput, A2uiError> {
        self.surface_upsert_told(caller, input, declared, None)
    }

    /// [`Store::surface_upsert_declared`] of a caller of which T3's environment
    /// told `by_t3` ([`origin::by_t3`]): kept with the panel beside what the
    /// agent says of itself, and read by nothing else (A2UI/AD-19).
    #[cfg_attr(
        not(any(test, feature = "module")),
        allow(dead_code, reason = "bound by module.rs under the `module` feature")
    )]
    pub(crate) fn surface_upsert_told(
        &self,
        caller: Caller,
        input: SurfaceUpsertInput,
        declared: &[&str],
        by_t3: Option<A2uiPanelOrigin>,
    ) -> Result<SurfaceUpsertOutput, A2uiError> {
        self.retry_erasure();
        let bytes = input_bytes(&input)?;
        traced(&input.surface_id, bytes, || {
            let out = self.upsert(caller, &input, bytes, declared, by_t3)?;
            let revision = out.revision;
            Ok((out, revision))
        })
    }

    fn upsert(
        &self,
        caller: Caller,
        input: &SurfaceUpsertInput,
        bytes: usize,
        declared: &[&str],
        by_t3: Option<A2uiPanelOrigin>,
    ) -> Result<SurfaceUpsertOutput, A2uiError> {
        let id = input.surface_id.as_str();
        validate::surface_id(id)?;
        batch_bytes(bytes)?;
        // Every check that reads only the input runs before the write lock
        // (the catalog's schema compiles here on first use), so a slow
        // validation holds no other caller up. An invalid definition is
        // refused with its reason whether or not the id is held and
        // whatever token comes with it: that answer depends on the input
        // alone and reveals nothing about the surface (Review 2).
        let Some(validator) = self.catalogs.by_id(&input.catalog_id) else {
            return Err(A2uiError::refuse(
                reason::NOT_IN_CATALOG,
                "a definition draws from keeper:a2ui/v1 or keeper:graph/v1",
            ));
        };
        if let Some(slot) = &input.slot {
            validate::slot_id(slot)?;
            if !declared.contains(&slot.as_str()) {
                return Err(A2uiError::refuse(
                    reason::SLOT,
                    "a slot no module of this composition declares",
                ));
            }
        }
        if input.send_data_model == Some(true) {
            return Err(A2uiError::refuse(
                reason::SEND_DATA_MODEL,
                "sendDataModel is never true: an action sends only its bound context",
            ));
        }
        for component in &input.components {
            validate::scan_map(component, true)?;
            validate::json_depth(component, validate::COMPONENT_DEPTH)?;
        }
        if let Some(state) = &input.state {
            validate::scan_map(state, false)?;
        }
        if let Some(title) = &input.title {
            validate::scan(&Value::String(title.clone()), false)?;
        }
        let said = input
            .origin
            .as_ref()
            .map(|said| origin::said(said, by_t3.as_ref()))
            .transpose()?;
        validator.definition(&input.catalog_id, &input.components)?;
        // The digest of the catalog that validated it; none at v1's
        // baseline (E03-REQ-30, E03-REQ-31), always for a graph one.
        let definition = Definition {
            catalog_id: input.catalog_id.clone(),
            components: input.components.clone(),
            catalog_digest: recorded_digest(validator.catalog()),
            slot: input.slot.clone(),
        };
        let definition_text = definition.stored()?;

        let key = Key::of(caller, input.owner_token.as_deref());
        let mut inner = self.write()?;
        let previous = if inner.surfaces.contains_key(id) {
            let live = Self::reach(&inner, key, id, true)?;
            live.heard(caller)?;
            Some(live)
        } else if inner.left.contains_key(id) {
            return Err(A2uiError::refuse(
                reason::RESERVED,
                "a panel that cannot be read lies under this id",
            ));
        } else {
            None
        };

        let redraw = previous.is_none_or(|live| !live.is_live());
        let mut doc = match previous {
            Some(live) if live.is_live() => self.codec.fork(&live.doc)?,
            _ => self.codec.empty(self.peer)?,
        };
        let since = self.codec.version(&doc)?;
        if let Some(state) = &input.state {
            self.codec
                .set(&mut doc, "/state", &Value::Object(state.clone()))
                .map_err(path_error)?;
        }
        let state = LoroCodec::state(&doc);
        validate::post_state(&state, &input.components)?;

        let now = self.clock.now_ms();
        let mut changes = Vec::new();
        let evicted = match previous {
            None => Self::evictable(&inner, now)?,
            Some(_) => Vec::new(),
        };
        // From this device only: a replica keeps the surface. What stood in
        // each is kept first.
        for victim in &evicted {
            if let Some(live) = inner.surfaces.get(victim) {
                changes.extend(last_state(live, KeptWhy::Evicted, now)?.map(Change::KeepState));
            }
            changes.push(Change::EvictSurface {
                surface_id: victim.clone(),
            });
        }
        // Re-filter live `typed` and historical `kept_typed` rows BEFORE
        // snapshotting `replaced` into `kept` whenever a definition update
        // marks fields as secret, so reclassified secrets leave both live
        // `typed` and every kept snapshot for this panel at once (H7, H8).
        let mut strip_secrets_on_disk = false;
        if previous.is_some() {
            let new_secrets = validate::secret_draft_paths(&definition.components);
            if !new_secrets.is_empty() {
                changes.push(Change::StripTypedSecrets {
                    surface_id: id.to_owned(),
                    secret_paths: new_secrets.into_iter().collect(),
                });
                strip_secrets_on_disk = true;
            }
        }

        // Another definition, or another `/state` in place of the whole one:
        // what it was is kept too.
        let replaced = previous.filter(|live| {
            live.row.definition.as_ref() != Some(&definition_text)
                || live.row.title != input.title
                || LoroCodec::state(&live.doc) != state
        });
        let replaced = match replaced {
            Some(live) => inner.keep_replaced(live, caller, now)?,
            None => None,
        };
        let kept = noted(replaced.as_ref());
        changes.extend(replaced.map(Change::KeepState));
        // A new document (a create or a redraw) takes a new epoch above
        // every one this store had; a replaced definition keeps its
        // document's.
        let epoch = match previous {
            Some(live) if !redraw => live.row.epoch,
            _ => inner.next_epoch(id)?,
        };

        // Every create answers a token once (E01-REQ-29), the person's too:
        // whoever holds it is the only caller besides the person that reaches
        // the surface.
        let token = match previous {
            None => Some(new_token()?),
            Some(_) => None,
        };
        let row = SurfaceRow {
            surface_id: id.to_owned(),
            title: input.title.clone(),
            definition_rev: next_definition_rev(
                previous.map_or(0, |live| live.row.definition_rev),
            )?,
            definition: Some(definition_text),
            revision: previous
                .map_or_else(|| inner.first_revision(id), |live| live.row.revision + 1),
            owner_token_sha256: match previous {
                Some(live) => live.row.owner_token_sha256.clone(),
                None => token.as_deref().map(sha256_hex),
            },
            last_active_ms: now,
            action_seq: previous.map_or(0, |live| live.row.action_seq),
            epoch,
            wire_authored: caller == Caller::Agent
                || previous.is_some_and(|live| live.row.wire_authored),
            panel_id: match previous {
                Some(live) => live.row.panel_id.clone(),
                None => new_panel_id()?,
            },
            restored: previous.is_some_and(|live| live.row.restored),
            unread_restore: previous.map_or(0, |live| live.unread_restore(caller)),
            origins: PanelOrigins {
                // What was told of the panel before stays; this call fills what
                // is still open.
                own: origin::together([
                    previous.and_then(|live| live.row.origins.own.clone()),
                    by_t3,
                    said.flatten(),
                ]),
                // Its agent draws it, so it is what a saved state left no more;
                // but where the drawing brings no state of its own, the values
                // of the saved one stand there still.
                saved: previous
                    .filter(|_| !redraw && (caller == Caller::Person || input.state.is_none()))
                    .and_then(|live| live.row.origins.saved.clone()),
            },
        };
        changes.push(Change::PutSurface(row.clone()));
        let held = previous.map_or(0, |live| live.deltas_held);
        let mut deltas_held = held;
        if redraw {
            changes.push(Change::ReplaceState {
                surface_id: id.to_owned(),
                snapshot: Some(SnapshotRow {
                    bytes: self.codec.snapshot(&doc)?,
                    version: self.codec.version(&doc)?,
                }),
                covered: held,
            });
            if previous.is_some() {
                changes.push(Change::ClearSurfaceTyped {
                    surface_id: id.to_owned(),
                });
            }
            deltas_held = 0;
        } else if input.state.is_some() {
            let (state_changes, now_held) = self.state_changes(id, &doc, &since, held, None)?;
            changes.extend(state_changes);
            deltas_held = now_held;
        }
        let created = previous.is_none();
        // A surface held undrawn (a newer catalog's) is drawn anew: its
        // renderer holds no components to update. One that moves to another
        // catalog (v1 to graph, or back) is drawn whole too, so the renderer
        // learns its new catalog; its document and epoch stay.
        let was_undrawn = previous.is_some_and(|live| {
            live.is_live()
                && (!live.drawn(self.catalogs)
                    || live
                        .definition
                        .as_ref()
                        .is_some_and(|held| held.catalog_id != input.catalog_id))
        });
        let actions = previous
            .map(|live| live.actions.clone())
            .unwrap_or_default();
        let told = previous.map_or(0, |live| live.told.load(Ordering::SeqCst));
        let save_ask = previous
            .filter(|_| !redraw)
            .and_then(|live| live.save_ask.clone());

        self.backend.commit(&changes)?;

        if redraw {
            self.prune_typed_turns(id, Some(epoch));
        }
        inner.note_changed(kept, now);
        for victim in evicted {
            self.evicted(&mut inner, &victim);
        }
        let live = Live {
            row,
            definition: Some(definition),
            doc,
            deltas_held,
            actions,
            told: AtomicU64::new(told),
            save_ask,
        };
        let batch_turn = self.batch_turn(id, live.row.epoch);
        let batch = if redraw || was_undrawn {
            full_batch(&live, state, self.catalogs, batch_turn)
        } else {
            let mut messages = vec![A2uiMessage::update_components(id, input.components.clone())];
            if input.state.is_some() {
                messages.push(A2uiMessage::update_data_model(
                    id,
                    "/state",
                    Value::Object(state),
                ));
            }
            A2uiBatchVm {
                surface_id: id.to_owned(),
                revision: live.row.revision,
                title: live.row.title.clone(),
                messages,
                newer_catalog: None,
                slot: live.slot(),
                restored: live.restored(),
                unheard: live.unheard().then_some(true),
                turn: batch_turn,
                origin: live.origin(),
                from_saved: live.shows_saved(),
                save_ask: live.save_ask.clone(),
            }
        };
        let output = SurfaceUpsertOutput {
            surface_id: id.to_owned(),
            revision: live.row.revision,
            definition_rev: live.row.definition_rev,
            created,
            owner_token: token,
        };
        inner.surfaces.insert(id.to_owned(), live);
        self.emit(&batch, false);
        drop(inner);
        if strip_secrets_on_disk {
            let _ = self.wipe_after_erasure(now);
        }
        Ok(output)
    }

    /// `a2ui.state_patch`: set values under the surface's `/state`, every
    /// patch or none.
    #[cfg_attr(
        not(any(test, feature = "module")),
        allow(dead_code, reason = "bound by module.rs under the `module` feature")
    )]
    pub(crate) fn state_patch(
        &self,
        caller: Caller,
        input: StatePatchInput,
    ) -> Result<StatePatchOutput, A2uiError> {
        self.retry_erasure();
        let bytes = input_bytes(&input)?;
        traced(&input.surface_id, bytes, || {
            let out = self.patch(caller, &input, bytes)?;
            let revision = out.revision;
            Ok((out, revision))
        })
    }

    fn patch(
        &self,
        caller: Caller,
        input: &StatePatchInput,
        bytes: usize,
    ) -> Result<StatePatchOutput, A2uiError> {
        let id = input.surface_id.as_str();
        validate::surface_id(id)?;
        if input.patches.is_empty() {
            return Err(A2uiError::refuse(
                reason::PATH,
                "a patch names at least one path",
            ));
        }
        if u64::try_from(input.patches.len()).unwrap_or(u64::MAX) > LIMITS.batch_max_messages {
            return Err(A2uiError::refuse(
                reason::BATCH_MESSAGES,
                "more patches than a2uiBatchMaxMessages",
            ));
        }
        batch_bytes(bytes)?;
        let key = Key::of(caller, input.owner_token.as_deref());
        let mut inner = self.write()?;
        let live = Self::reach(&inner, key, id, false)?;
        live.heard(caller)?;
        // What the batch carries: the whole `/state` when a patch replaces
        // it, else each top-level key touched, in first-touch order.
        let mut whole = false;
        let mut touched: Vec<String> = Vec::new();
        for patch in &input.patches {
            let segments = validate::state_pointer(&patch.path)?;
            if segments.len() == 1 && !patch.value.is_object() {
                return Err(A2uiError::refuse(reason::PATH, "/state takes an object"));
            }
            validate::scan(&patch.value, false)?;
            match segments.get(1) {
                None => whole = true,
                Some(key) if !touched.contains(key) => touched.push(key.clone()),
                Some(_) => {}
            }
        }

        let mut doc = self.codec.fork(&live.doc)?;
        let since = self.codec.version(&doc)?;
        for patch in &input.patches {
            self.codec
                .set(&mut doc, &patch.path, &patch.value)
                .map_err(path_error)?;
        }
        let state = LoroCodec::state(&doc);
        validate::post_state(&state, components_of(live))?;

        let now = self.clock.now_ms();
        let replaced = if whole {
            inner.keep_replaced(live, caller, now)?
        } else {
            None
        };
        let kept = noted(replaced.as_ref());
        let mut row = live.row.clone();
        row.revision += 1;
        row.last_active_ms = now;
        row.wire_authored |= caller == Caller::Agent;
        row.unread_restore = live.unread_restore(caller);
        let mut changes: Vec<Change> = replaced.into_iter().map(Change::KeepState).collect();
        changes.push(Change::PutSurface(row.clone()));
        let (state_changes, held) = self.state_changes(id, &doc, &since, live.deltas_held, None)?;
        changes.extend(state_changes);

        self.backend.commit(&changes)?;
        inner.note_changed(kept, now);

        // Resolved values, never the raw pointers: `-`, a list's shifting
        // null and a codec-dropped null would make a renderer's model
        // diverge from the stored `/state`.
        let messages = if whole {
            vec![A2uiMessage::update_data_model(
                id,
                "/state",
                Value::Object(state),
            )]
        } else {
            touched
                .iter()
                .map(|key| {
                    let value = state.get(key).cloned().unwrap_or(Value::Null);
                    A2uiMessage::update_data_model(id, &state_key_pointer(key), value)
                })
                .collect()
        };
        let batch_turn = self.batch_turn(id, row.epoch);
        let batch = A2uiBatchVm {
            surface_id: id.to_owned(),
            revision: row.revision,
            title: None,
            messages,
            newer_catalog: None,
            slot: None,
            restored: None,
            unheard: None,
            turn: batch_turn,
            origin: None,
            from_saved: None,
            save_ask: None,
        };
        let revision = row.revision;
        if let Some(live) = inner.surfaces.get_mut(id) {
            live.row = row;
            live.doc = doc;
            live.deltas_held = held;
        }
        self.emit(&batch, false);
        Ok(StatePatchOutput {
            surface_id: id.to_owned(),
            revision,
        })
    }

    /// `a2ui.surface_delete`. The person dismisses: the definition and the
    /// state go, the token hash and the action log stay (until eviction),
    /// and the log gains one `surface_dismissed` action from keeper's
    /// chrome; a surface no agent here holds a token of goes whole. An agent
    /// deletes: row, state, token hash and actions. Either way the panel's last
    /// state is kept on this device for a while ([`kept`]), and the agent is not
    /// told.
    #[cfg_attr(
        not(any(test, feature = "module")),
        allow(dead_code, reason = "bound by module.rs under the `module` feature")
    )]
    pub(crate) fn surface_delete(
        &self,
        caller: Caller,
        input: SurfaceInput,
    ) -> Result<SurfaceDeleteOutput, A2uiError> {
        self.retry_erasure();
        let bytes = input_bytes(&input)?;
        traced(&input.surface_id, bytes, || {
            let revision = self.delete(caller, &input, bytes)?;
            Ok((
                SurfaceDeleteOutput {
                    surface_id: input.surface_id.clone(),
                },
                revision,
            ))
        })
    }

    fn delete(&self, caller: Caller, input: &SurfaceInput, bytes: usize) -> Result<u64, A2uiError> {
        let id = input.surface_id.as_str();
        validate::surface_id(id)?;
        batch_bytes(bytes)?;
        let key = Key::of(caller, input.owner_token.as_deref());
        let mut inner = self.write()?;
        match caller {
            Caller::Agent => {
                Self::reach(&inner, key, id, true)?.heard(caller)?;
                self.remove(&mut inner, id, KeptWhy::Deleted)
            }
            Caller::Person => {
                let live = Self::reach(&inner, key, id, false)?;
                if live.row.owner_token_sha256.is_none() {
                    // Restored here or adopted from another device: nobody here
                    // could poll what a dismissed row keeps, and it would hold a
                    // place for nothing.
                    return self.remove(&mut inner, id, KeptWhy::Dismissed);
                }
                let now = self.clock.now_ms();
                let action = chrome_action(live, DISMISSED_EVENT, now)?;
                // The emptied document is a new one (A2UI/AD-4): its epoch
                // is a new one, so no replica merges it with the old.
                let epoch = inner.next_epoch(id)?;
                let row = SurfaceRow {
                    title: None,
                    definition: None,
                    revision: live.row.revision + 1,
                    last_active_ms: now,
                    action_seq: action.seq,
                    epoch,
                    ..live.row.clone()
                };
                let mut changes: Vec<Change> = last_state(live, KeptWhy::Dismissed, now)?
                    .into_iter()
                    .map(Change::KeepState)
                    .collect();
                changes.extend([
                    Change::PutSurface(row.clone()),
                    Change::ReplaceState {
                        surface_id: id.to_owned(),
                        snapshot: None,
                        covered: live.deltas_held,
                    },
                    Change::ClearSurfaceTyped {
                        surface_id: id.to_owned(),
                    },
                    Change::AppendAction {
                        surface_id: id.to_owned(),
                        action: action.clone(),
                    },
                ]);
                let mut actions = live.actions.clone();
                actions.push(action);
                changes.extend(Self::trim_actions(id, &mut actions));
                let doc = self.codec.empty(self.peer)?;

                self.backend.commit(&changes)?;

                self.prune_typed_turns(id, None);
                let revision = row.revision;
                if let Some(live) = inner.surfaces.get_mut(id) {
                    live.row = row;
                    live.definition = None;
                    live.doc = doc;
                    live.deltas_held = 0;
                    live.actions = actions;
                    live.save_ask = None;
                }
                self.emit(&delete_batch(id, revision), true);
                Ok(revision)
            }
        }
    }

    /// Remove the held surface `id` whole, its row, state, token and actions. The
    /// last row is a tombstone over a new document (as a dismissal is): every
    /// device orders it above whatever any of them wrote of the old one, offline
    /// or not, and the floor it leaves outlives the surface (Review 2 (Neon),
    /// finding 9). The revision its removal is told at.
    fn remove(&self, inner: &mut Inner, id: &str, why: KeptWhy) -> Result<u64, A2uiError> {
        let live = inner
            .surfaces
            .get(id)
            .ok_or_else(A2uiError::unknown_surface)?;
        let was_live = live.is_live();
        let revision = live.row.revision + 1;
        let now = self.clock.now_ms();
        let tombstone = SurfaceRow {
            title: None,
            definition: None,
            definition_rev: next_definition_rev(live.row.definition_rev)?,
            epoch: inner.next_epoch(id)?,
            ..live.row.clone()
        };
        let mut changes: Vec<Change> = last_state(live, why, now)?
            .into_iter()
            .map(Change::KeepState)
            .collect();
        changes.push(Change::PutSurface(tombstone.clone()));
        changes.push(Change::DeleteSurface {
            surface_id: id.to_owned(),
        });
        self.backend.commit(&changes)?;
        self.prune_typed_turns(id, None);
        inner.surfaces.remove(id);
        inner.removed(&tombstone, true);
        if was_live {
            self.emit(&delete_batch(id, revision), true);
        }
        Ok(revision)
    }

    /// Write `surface_restored` into the log of `live`, whose document goes: `row`
    /// is what it becomes, `actions` its log in memory. The changes that store it.
    fn tell_restored(
        live: &Live,
        row: &mut SurfaceRow,
        actions: &mut Vec<ActionRecord>,
        now: u64,
    ) -> Result<Vec<Change>, A2uiError> {
        let surface_id = live.row.surface_id.as_str();
        let action = chrome_action(live, RESTORED_EVENT, now)?;
        row.action_seq = action.seq;
        row.unread_restore = action.seq;
        actions.push(action.clone());
        let mut changes = vec![Change::AppendAction {
            surface_id: surface_id.to_owned(),
            action,
        }];
        changes.extend(Self::trim_actions(surface_id, actions));
        Ok(changes)
    }

    /// Drop the oldest actions past `a2uiMaxRetainedActions`.
    fn trim_actions(surface_id: &str, actions: &mut Vec<ActionRecord>) -> Option<Change> {
        let max = usize::try_from(LIMITS.max_retained_actions).unwrap_or(usize::MAX);
        let excess = actions.len().checked_sub(max).filter(|n| *n > 0)?;
        let through_seq = actions[excess - 1].seq;
        actions.drain(..excess);
        Some(Change::DropActions {
            surface_id: surface_id.to_owned(),
            through_seq,
        })
    }

    /// `a2ui.action_emit`: the person used a component. A second emit of
    /// one action id answers the first and appends nothing (I5).
    #[cfg_attr(
        not(any(test, feature = "module")),
        allow(dead_code, reason = "bound by module.rs under the `module` feature")
    )]
    pub(crate) fn action_emit(
        &self,
        input: ActionEmitInput,
    ) -> Result<ActionEmitOutput, A2uiError> {
        self.retry_erasure();
        let bytes = input_bytes(&input)?;
        traced(&input.surface_id, bytes, || self.emit_action(&input, bytes))
    }

    fn emit_action(
        &self,
        input: &ActionEmitInput,
        bytes: usize,
    ) -> Result<(ActionEmitOutput, u64), A2uiError> {
        let id = input.surface_id.as_str();
        validate::surface_id(id)?;
        batch_bytes(bytes)?;
        let mut inner = self.write()?;
        let live = Self::reach(&inner, Key::Person, id, false)?;
        if live.row.restored {
            // No agent holds a token of it: a click would be kept and never
            // read (D-125).
            return Err(A2uiError::refuse(
                reason::RESTORED,
                "no agent is listening to a restored panel",
            ));
        }
        if live.unheard() {
            // It came from another device: its agent polls the store there, and
            // no click travels.
            return Err(A2uiError::refuse(
                reason::UNHEARD,
                "no agent on this device is listening to this panel",
            ));
        }
        validate::action_id(&input.action_id)?;
        if let Some(expected_turn) = input.turn {
            self.verify_typed_turn(id, live.row.epoch, expected_turn)?;
        }
        if let Some(seen) = live
            .actions
            .iter()
            .find(|action| action.action_id == input.action_id)
        {
            return Ok((
                ActionEmitOutput {
                    action_id: seen.action_id.clone(),
                    at_ms: seen.at_ms,
                },
                live.row.revision,
            ));
        }
        if !live.drawn(self.catalogs) {
            // Nothing of it is drawn, so no component of it was used
            // (E03-REQ-36); an action recorded before answers its receipt.
            return Err(A2uiError::refuse(
                reason::ACTION,
                "a surface of a newer catalog is not drawn and takes no action",
            ));
        }
        let Some(source_component) = components_of(live).iter().find(|component| {
            component.get("id").and_then(Value::as_str) == Some(input.source_component_id.as_str())
        }) else {
            return Err(A2uiError::refuse(
                reason::ACTION,
                "an action's source is a component of the surface",
            ));
        };
        if input.event.is_empty() {
            return Err(A2uiError::refuse(
                reason::ACTION,
                "an action names an event",
            ));
        }
        if input.turn.is_none()
            && validate::component_action_references_draft(source_component, &input.event)
        {
            return Err(A2uiError::refuse(
                reason::TYPED_OWNER_CHANGED,
                "a draft-bearing action requires the active account turn token",
            ));
        }
        validate::scan(&Value::String(input.event.clone()), false)?;
        validate::scan_map(&input.context, false)?;
        validate::json_depth(&input.context, 0)?;

        let now = self.clock.now_ms();
        let action = ActionRecord {
            seq: live.row.action_seq + 1,
            action_id: input.action_id.clone(),
            source_component_id: input.source_component_id.clone(),
            event: input.event.clone(),
            context: input.context.clone(),
            at_ms: now,
        };
        let mut row = live.row.clone();
        row.action_seq = action.seq;
        row.last_active_ms = now;
        let mut changes = vec![
            Change::PutSurface(row.clone()),
            Change::AppendAction {
                surface_id: id.to_owned(),
                action: action.clone(),
            },
        ];
        let mut actions = live.actions.clone();
        actions.push(action);
        changes.extend(Self::trim_actions(id, &mut actions));

        if let Some(expected_turn) = input.turn {
            let live_epoch = live.row.epoch;
            self.backend.commit_guarded(&changes, &|| {
                self.guard_typed_turn(id, live_epoch, expected_turn)
            })?;
        } else {
            self.backend.commit(&changes)?;
        }

        let revision = row.revision;
        if let Some(live) = inner.surfaces.get_mut(id) {
            live.row = row;
            live.actions = actions;
        }
        Ok((
            ActionEmitOutput {
                action_id: input.action_id.clone(),
                at_ms: now,
            },
            revision,
        ))
    }

    /// `a2ui.state_get`: the whole `/state`, or the value at a pointer under
    /// it (`null` where there is none).
    ///
    /// # Errors
    /// `NOT_FOUND` for an unknown, dismissed or (for an agent) unreached
    /// surface; `INVALID_ARGUMENT` for a bad id or pointer.
    pub fn state_get(
        &self,
        caller: Caller,
        input: StateGetInput,
    ) -> Result<StateGetOutput, A2uiError> {
        self.retry_erasure();
        validate::surface_id(&input.surface_id)?;
        let key = Key::of(caller, input.owner_token.as_deref());
        let inner = self.read()?;
        let live = Self::reach(&inner, key, &input.surface_id, false)?;
        let state = Value::Object(LoroCodec::state(&live.doc));
        let value = match &input.path {
            None => state,
            Some(path) => {
                let segments = validate::state_pointer(path)?;
                lookup(&state, &segments[1..])
                    .cloned()
                    .unwrap_or(Value::Null)
            }
        };
        Ok(StateGetOutput {
            surface_id: input.surface_id,
            revision: live.row.revision,
            value,
        })
    }

    /// `a2ui.state_snapshot`: the definition and the whole `/state` as JSON.
    ///
    /// # Errors
    /// As [`Store::state_get`].
    pub fn state_snapshot(
        &self,
        caller: Caller,
        input: SurfaceInput,
    ) -> Result<StateSnapshotOutput, A2uiError> {
        self.retry_erasure();
        validate::surface_id(&input.surface_id)?;
        let key = Key::of(caller, input.owner_token.as_deref());
        let inner = self.read()?;
        let live = Self::reach(&inner, key, &input.surface_id, false)?;
        let definition = live
            .definition
            .as_ref()
            .ok_or_else(A2uiError::unknown_surface)?;
        Ok(StateSnapshotOutput {
            surface_id: input.surface_id,
            revision: live.row.revision,
            definition_rev: live.row.definition_rev,
            title: live.row.title.clone(),
            catalog_id: definition.catalog_id.clone(),
            components: definition.components.clone(),
            state: LoroCodec::state(&live.doc),
        })
    }

    /// `a2ui.action_poll`: a page of the surface's retained actions, oldest
    /// first, dismissed surfaces included. The cursor is the last sequence
    /// number read; `next` is given only when more remain. `limit` is
    /// clamped to `1..=a2uiMaxRetainedActions`: a limit of 0 reads one, as
    /// keeper's other listings clamp a zero page up, never to none, so a
    /// pager always moves its cursor.
    ///
    /// It is a read: it writes no row and no revision. How far an agent has read
    /// is remembered in memory, for the panel the person restored an earlier
    /// state of ([`Live::heard`]); the agent's next change writes that down.
    ///
    /// # Errors
    /// As [`Store::state_get`]; `INVALID_ARGUMENT` `a2ui_cursor`.
    pub fn action_poll(
        &self,
        caller: Caller,
        input: ActionPollInput,
    ) -> Result<ActionPollOutput, A2uiError> {
        self.retry_erasure();
        validate::surface_id(&input.surface_id)?;
        let key = Key::of(caller, input.owner_token.as_deref());
        let inner = self.read()?;
        let live = Self::reach(&inner, key, &input.surface_id, true)?;
        let after = input.cursor.as_deref().map(validate::cursor).transpose()?;
        let max = usize::try_from(LIMITS.max_retained_actions).unwrap_or(usize::MAX);
        let limit = input
            .limit
            .map_or(max, |n| usize::try_from(n).unwrap_or(max))
            .clamp(1, max);
        let mut remaining = live
            .actions
            .iter()
            .filter(|action| after.is_none_or(|after| action.seq > after));
        let page: Vec<&ActionRecord> = remaining.by_ref().take(limit).collect();
        let more = remaining.next().is_some();
        if caller == Caller::Agent {
            // The page that holds `surface_restored` tells the agent of it, and
            // so does the end of the log: the event was trimmed, or the cursor
            // stands past it, and only a page that held it gives such a one.
            let restored = live.row.unread_restore;
            if !more || page.iter().any(|action| action.seq == restored) {
                live.told.fetch_max(restored, Ordering::SeqCst);
            }
        }
        Ok(ActionPollOutput {
            surface_id: input.surface_id,
            next: more
                .then(|| page.last().map(|last| last.seq.to_string()))
                .flatten(),
            actions: page
                .into_iter()
                .map(|action| ActionAnswer {
                    action_id: action.action_id.clone(),
                    source_component_id: action.source_component_id.clone(),
                    event: action.event.clone(),
                    context: action.context.clone(),
                    at_ms: action.at_ms,
                })
                .collect(),
        })
    }

    /// `a2ui.state_watch`: first one full batch per visible live surface at
    /// its current revision, then every batch as it commits, in revision
    /// order. The person sees every surface (or the one named); an agent
    /// names one, with its token. A subscriber that falls
    /// [`WATCH_CAPACITY`] batches behind is cut off and resyncs (see
    /// [`Watch`]).
    ///
    /// # Errors
    /// As [`Store::state_get`]; `INVALID_ARGUMENT` `a2ui_surface_id` for an
    /// agent naming none.
    pub fn watch(&self, caller: Caller, input: StateWatchInput) -> Result<Watch, A2uiError> {
        self.retry_erasure();
        self.watch_memory(caller, input)
    }

    /// Memory-only watch registration under the store's read lock, used by
    /// `module.rs` so opening a stream on the async runtime never blocks on
    /// disk I/O (deferred erasure, when pending, is offloaded via
    /// `spawn_blocking`).
    pub(crate) fn watch_memory(
        &self,
        caller: Caller,
        input: StateWatchInput,
    ) -> Result<Watch, A2uiError> {
        if caller == Caller::Agent && input.surface_id.is_none() {
            return Err(A2uiError::refuse(
                reason::SURFACE_ID,
                "an agent follows one surface",
            ));
        }
        if let Some(id) = &input.surface_id {
            validate::surface_id(id)?;
        }
        let key = Key::of(caller, input.owner_token.as_deref());
        let inner = self.read()?;
        let visible: Vec<&Live> = match &input.surface_id {
            Some(id) => vec![Self::reach(&inner, key, id, false)?],
            None => inner
                .surfaces
                .values()
                .filter(|live| live.is_live())
                .collect(),
        };
        let max = usize::try_from(LIMITS.max_surfaces).unwrap_or(usize::MAX);
        let (tx, rx) = channel(WATCH_CAPACITY.max(max));
        let opening = visible.len();
        for live in visible {
            // The queue holds at least `a2uiMaxSurfaces` batches and the
            // receiver is held here: the opening always fits.
            let turn = (caller == Caller::Person)
                .then(|| self.batch_turn(&live.row.surface_id, live.row.epoch))
                .flatten();
            let batch = full_batch(live, LoroCodec::state(&live.doc), self.catalogs, turn);
            tx.try_send(match caller {
                Caller::Agent => for_an_agent(batch),
                Caller::Person => batch,
            })
            .map_err(|_| A2uiError::internal("a state_watch opening did not fit its queue"))?;
        }
        let lagged = Arc::new(AtomicBool::new(false));
        let mut subscribers = self.subscribers.lock().map_err(|_| poisoned())?;
        // A dropped watch is pruned here as well as on the next batch, so
        // opening and dropping watches with no write between cannot grow
        // the list (audit C3): it holds the live watches and those dropped
        // since the last opening or batch.
        subscribers.retain(|subscriber| !subscriber.tx.is_closed());
        subscribers.push(Subscriber {
            surface: input.surface_id,
            caller,
            tx,
            lagged: Arc::clone(&lagged),
        });
        Ok(Watch {
            rx,
            lagged,
            opening,
        })
    }

    /// The surface's state as a headed blob: a snapshot, or the changes
    /// since the version `since` (the merge fuzz; replication sends the
    /// backend's own changes).
    #[cfg(test)]
    pub(crate) fn export_state(
        &self,
        surface_id: &str,
        since: Option<&[u8]>,
    ) -> Result<StateExport, A2uiError> {
        let inner = self.read()?;
        let live = Self::reach(&inner, Key::Person, surface_id, false)?;
        let blob = match since {
            Some(since) => self.codec.delta(&live.doc, since)?,
            None => self.codec.snapshot(&live.doc)?,
        };
        Ok(StateExport {
            blob,
            version: self.codec.version(&live.doc)?,
        })
    }

    /// The surface's state version, opaque: what [`Store::export_state`]
    /// takes as `since`.
    #[cfg(test)]
    pub(crate) fn state_version(&self, surface_id: &str) -> Result<Vec<u8>, A2uiError> {
        let inner = self.read()?;
        let live = Self::reach(&inner, Key::Person, surface_id, false)?;
        Ok(self.codec.version(&live.doc)?)
    }

    /// Merge a remote snapshot or delta into the surface, checked as a
    /// patch is: only `/state` may change, within its bounds. A blob past
    /// `a2uiBlobMaxBytes` is refused before it is decoded, one the codec
    /// cannot read is `a2ui_codec`, and one that waits for a dependency is
    /// deferred: nothing of it is merged or persisted, so the live document
    /// and `a2ui.db` never hold history that was not validated whole.
    #[cfg(test)]
    pub(crate) fn import_state(
        &self,
        surface_id: &str,
        blob: &[u8],
    ) -> Result<Imported, A2uiError> {
        self.retry_erasure();
        traced(surface_id, blob.len(), || {
            validate::surface_id(surface_id)?;
            blob_bytes(blob.len())?;
            let mut inner = self.write()?;
            self.import_in(&mut inner, surface_id, blob)
        })
    }

    /// [`Store::import_state`] under the write lock: the outcome and the
    /// surface's revision after it.
    fn import_in(
        &self,
        inner: &mut Inner,
        surface_id: &str,
        blob: &[u8],
    ) -> Result<(Imported, u64), A2uiError> {
        blob_bytes(blob.len())?;
        let live = Self::reach(inner, Key::Person, surface_id, false)?;
        let doc = self.codec.fork(&live.doc)?;
        let since = self.codec.version(&doc)?;
        let before = doc.oplog_vv();
        let imported = LoroCodec::import_status(&doc, blob).map_err(codec_error)?;
        if imported.pending {
            // The fork is dropped: whatever applied waits with the rest.
            return Ok((Imported::Deferred, live.row.revision));
        }
        if !imported.applied {
            return Ok((Imported::Unchanged, live.row.revision));
        }
        only_state_containers(&doc, &before)?;
        let whole = self.codec.value(&doc)?;
        if whole
            .as_object()
            .is_some_and(|roots| roots.keys().any(|root| root != STATE_ROOT))
        {
            return Err(A2uiError::refuse(
                reason::OUTSIDE_STATE,
                "an import writes outside /state",
            ));
        }
        let state = LoroCodec::state(&doc);
        validate::scan_map(&state, false)?;
        validate::post_state(&state, components_of(live))?;

        let now = self.clock.now_ms();
        // A panel that arrives comes in parts, its state after its definition:
        // the empty state in between is nothing to keep, and must not take the
        // hour of the one that follows.
        let changed = if LoroCodec::state(&live.doc).is_empty() {
            None
        } else {
            inner.keep_changed(live, KeptWhy::ChangedElsewhere, now)?
        };
        let kept = noted(changed.as_ref());
        let mut row = live.row.clone();
        row.revision += 1;
        row.last_active_ms = now;
        let mut changes: Vec<Change> = changed.into_iter().map(Change::KeepState).collect();
        changes.push(Change::PutSurface(row.clone()));
        let (state_changes, held) = self.state_changes(
            surface_id,
            &doc,
            &since,
            live.deltas_held,
            Some(blob.to_vec()),
        )?;
        changes.extend(state_changes);

        self.backend.commit_arrival(&changes)?;
        inner.note_changed(kept, now);

        let revision = row.revision;
        let batch_turn = self.batch_turn(surface_id, row.epoch);
        if let Some(live) = inner.surfaces.get_mut(surface_id) {
            live.row = row;
            live.doc = doc;
            live.deltas_held = held;
        }
        self.emit(
            &A2uiBatchVm {
                surface_id: surface_id.to_owned(),
                revision,
                title: None,
                messages: vec![A2uiMessage::update_data_model(
                    surface_id,
                    "/state",
                    Value::Object(state),
                )],
                newer_catalog: None,
                slot: None,
                restored: None,
                unheard: None,
                turn: batch_turn,
                origin: None,
                from_saved: None,
                save_ask: None,
            },
            false,
        );
        Ok((Imported::Applied(revision), revision))
    }

    /// Take what a replica holds of a surface (E04): a definition is
    /// validated as an upsert's and ordered by [`DefinitionKey`]; a state
    /// blob is imported only into the document of its own epoch. Nothing of
    /// a refused arrival changes, and none is retried until its row changes.
    #[must_use]
    pub fn arrive(&self, arrival: Arrival) -> Receipt {
        self.retry_erasure();
        let id = arrival.surface_id;
        if validate::surface_id(&id).is_err() {
            tracing::warn!(
                reason = reason::SURFACE_ID,
                "a2ui: a remote row was refused"
            );
            return Receipt::Refused;
        }
        let outcome = match arrival.remote {
            Remote::Surface {
                epoch,
                definition_rev,
                title,
                definition,
            } => self.arrive_surface(&id, epoch, definition_rev, title, definition),
            Remote::State { epoch, bytes } => self.arrive_state(&id, epoch, &bytes),
        };
        match outcome {
            Ok(receipt) => receipt,
            Err(error) if error.code() == Code::Internal => {
                tracing::warn!(surface = %id, error = %error, "a2ui: a remote row waits");
                Receipt::Deferred
            }
            Err(error) => {
                tracing::warn!(
                    surface = %id,
                    reason = error.reason().unwrap_or_default(),
                    "a2ui: a remote row was refused"
                );
                Receipt::Refused
            }
        }
    }

    /// Hand the backend a callback into [`Store::arrive`]. It holds the
    /// store weakly: once the store is dropped every arrival waits.
    pub fn listen(self: &Arc<Self>) {
        let store = Arc::downgrade(self);
        self.backend
            .on_remote(Arc::new(move |arrival| match store.upgrade() {
                Some(store) => store.arrive(arrival),
                None => Receipt::Deferred,
            }));
    }

    fn arrive_surface(
        &self,
        id: &str,
        epoch: u64,
        definition_rev: u64,
        title: Option<String>,
        definition: Option<String>,
    ) -> Result<Receipt, A2uiError> {
        // Everything that reads the row alone runs before the write lock:
        // the numbers' range, the tombstone's shape, the definition's
        // validation (as an upsert's) and its key (Review 2 (Neon), 4).
        remote_numbers(&[epoch, definition_rev])?;
        if definition.is_none() && title.is_some() {
            return Err(A2uiError::refuse(
                reason::DEFINITION,
                "a tombstone keeps no title",
            ));
        }
        let parsed = definition
            .as_deref()
            .map(|text| remote_definition(text, title.as_deref()))
            .transpose()?;
        let remote = definition_key_of(
            epoch,
            definition_rev,
            definition.as_deref(),
            title.as_deref(),
        );

        let mut inner = self.write()?;
        if inner.left.contains_key(id) {
            // What lies under this id could not be read, nor kept elsewhere: it
            // is not written over, and the row waits.
            return Ok(Receipt::Deferred);
        }
        let now = self.clock.now_ms();
        let local = inner.surfaces.get(id);
        if local.is_some_and(|live| remote <= definition_key(&live.row)) {
            return Ok(Receipt::Applied);
        }
        let mut evict = None;
        if local.is_none() {
            if inner
                .tombstone_key(id)
                .is_some_and(|deleted| remote <= deleted)
            {
                // Deleted here, under a tombstone this row does not pass.
                return Ok(Receipt::Applied);
            }
            if definition.is_none() {
                // Gone where it was written, and never here: nothing to do,
                // however full the store is.
                return Ok(Receipt::Applied);
            }
            if u64::try_from(inner.surfaces.len()).unwrap_or(u64::MAX) >= LIMITS.max_surfaces {
                // An arrival evicts only an idle dismissed surface; else it
                // waits for a free place.
                evict = Self::evictable_for_arrival(&inner, now);
                if evict.is_none() {
                    return Ok(Receipt::Deferred);
                }
            }
        }
        let (Some(parsed), Some(text)) = (parsed, definition) else {
            return self.arrive_tombstone(&mut inner, id, epoch, definition_rev, now);
        };

        let local = inner.surfaces.get(id);
        let same_doc = local.is_some_and(|live| live.row.epoch == epoch);
        let doc = match local {
            Some(_) if same_doc => None,
            _ => Some(self.codec.empty(self.peer)?),
        };
        let state = match (&doc, local) {
            (None, Some(live)) => LoroCodec::state(&live.doc),
            _ => Map::new(),
        };
        validate::post_state(&state, &parsed.components)?;

        let row = SurfaceRow {
            surface_id: id.to_owned(),
            title,
            definition_rev,
            definition: Some(text),
            revision: local.map_or_else(|| inner.first_revision(id), |live| live.row.revision + 1),
            owner_token_sha256: local.and_then(|live| live.row.owner_token_sha256.clone()),
            last_active_ms: now,
            action_seq: local.map_or(0, |live| live.row.action_seq),
            epoch,
            wire_authored: local.is_some_and(|live| live.row.wire_authored),
            // This device's own: no replica says what it is elsewhere.
            panel_id: match local {
                Some(live) => live.row.panel_id.clone(),
                None => new_panel_id()?,
            },
            restored: local.is_some_and(|live| live.row.restored),
            unread_restore: local.map_or(0, |live| live.row.unread_restore),
            // No replica says who drew it. A document of another device's is
            // not what was drawn here, so what was told of that one is not told
            // of this.
            origins: local
                .filter(|_| same_doc)
                .map(|live| live.row.origins.clone())
                .unwrap_or_default(),
        };
        // Another document in the place of the one an agent here has a token of,
        // or where its panel was until it was dismissed:
        // the person restored or drew it anew on another device. The agent finds
        // that in its log and changes nothing before it has read it (D-125). Its
        // own redraw is no arrival.
        let mut row = row;
        let mut actions = local.map(|live| live.actions.clone()).unwrap_or_default();
        let mut told = Vec::new();
        if let Some(live) = local.filter(|live| !same_doc && live.row.owner_token_sha256.is_some())
        {
            told = Self::tell_restored(live, &mut row, &mut actions, now)?;
        }
        let was_live = local.is_some_and(Live::is_live);
        // Only a definition change between two drawn ones of one catalog
        // updates the components alone; a change into, out of or within a
        // newer catalog, or to another catalog, redraws the surface whole, so
        // the renderer learns what it draws (E03-REQ-34).
        let drawn_both = local.is_some_and(|live| {
            live.drawn(self.catalogs)
                && live
                    .definition
                    .as_ref()
                    .is_some_and(|held| held.catalog_id == parsed.catalog_id)
        }) && parsed.drawn(self.catalogs);
        let mut changes: Vec<Change> = evict
            .iter()
            .map(|victim| Change::EvictSurface {
                surface_id: victim.clone(),
            })
            .collect();
        // Re-filter live `typed` and historical `kept_typed` rows BEFORE
        // snapshotting `local` into `kept` when an arrival reclassifies fields
        // as secret (H7, H8).
        let mut strip_secrets_on_disk = false;
        if local.is_some() {
            let new_secrets = validate::secret_draft_paths(&parsed.components);
            if !new_secrets.is_empty() {
                changes.push(Change::StripTypedSecrets {
                    surface_id: id.to_owned(),
                    secret_paths: new_secrets.into_iter().collect(),
                });
                strip_secrets_on_disk = true;
            }
        }
        // The document that goes is kept always, one that stays and is drawn
        // otherwise at most once an hour. The dismissed panel that gives way
        // has nothing to keep.
        let mut kept = None;
        if let Some(live) = local {
            let state = if same_doc {
                let changed = inner.keep_changed(live, KeptWhy::ChangedElsewhere, now)?;
                kept = noted(changed.as_ref());
                changed
            } else {
                last_state(live, KeptWhy::ReplacedElsewhere, now)?
            };
            changes.extend(state.map(Change::KeepState));
        }
        changes.push(Change::PutSurface(row.clone()));
        if let (Some(live), Some(_)) = (local, &doc) {
            changes.push(Change::ReplaceState {
                surface_id: id.to_owned(),
                snapshot: None,
                covered: live.deltas_held,
            });
            changes.push(Change::ClearSurfaceTyped {
                surface_id: id.to_owned(),
            });
        }
        changes.extend(told);
        self.backend.commit_arrival(&changes)?;
        if !same_doc {
            self.prune_typed_turns(id, Some(epoch));
        }

        inner.note_changed(kept, now);
        if let Some(victim) = evict {
            self.evicted(&mut inner, &victim);
        }
        let live = match inner.surfaces.remove(id) {
            Some(mut live) => {
                live.row = row;
                live.actions = actions;
                live.definition = Some(parsed);
                if let Some(doc) = doc {
                    live.doc = doc;
                    live.deltas_held = 0;
                    live.save_ask = None;
                }
                live
            }
            None => Live {
                row,
                definition: Some(parsed),
                doc: match doc {
                    Some(doc) => doc,
                    None => self.codec.empty(self.peer)?,
                },
                deltas_held: 0,
                actions: Vec::new(),
                told: AtomicU64::new(0),
                save_ask: None,
            },
        };
        let batch_turn = self.batch_turn(id, live.row.epoch);
        let batch = if was_live && same_doc && drawn_both {
            A2uiBatchVm {
                surface_id: id.to_owned(),
                revision: live.row.revision,
                title: live.row.title.clone(),
                messages: vec![A2uiMessage::update_components(
                    id,
                    components_of(&live).to_vec(),
                )],
                newer_catalog: None,
                slot: live.slot(),
                restored: live.restored(),
                unheard: live.unheard().then_some(true),
                turn: batch_turn,
                origin: live.origin(),
                from_saved: live.shows_saved(),
                save_ask: live.save_ask.clone(),
            }
        } else {
            full_batch(&live, state, self.catalogs, batch_turn)
        };
        inner.surfaces.insert(id.to_owned(), live);
        self.emit(&batch, false);
        drop(inner);
        if strip_secrets_on_disk {
            let _ = self.wipe_after_erasure(now);
        }
        Ok(Receipt::Applied)
    }

    /// A tombstone ordered above the held row of `id`: the surface was
    /// dismissed or deleted where it was written. A surface this device
    /// holds a token of (it created it here, an agent here may still poll
    /// its actions) is kept dismissed; one it only adopted is dropped, its
    /// floor raised to the tombstone, so no dismissed copy fills the store
    /// (Review 2 (Neon), finding 6).
    fn arrive_tombstone(
        &self,
        inner: &mut Inner,
        id: &str,
        epoch: u64,
        definition_rev: u64,
        now: u64,
    ) -> Result<Receipt, A2uiError> {
        let Some(live) = inner.surfaces.get(id) else {
            return Ok(Receipt::Applied);
        };
        let was_live = live.is_live();
        let revision = live.row.revision + 1;
        let mut changes: Vec<Change> = last_state(live, KeptWhy::RemovedElsewhere, now)?
            .into_iter()
            .map(Change::KeepState)
            .collect();
        let row = SurfaceRow {
            title: None,
            definition: None,
            definition_rev,
            epoch,
            revision,
            last_active_ms: now,
            ..live.row.clone()
        };
        if live.row.owner_token_sha256.is_none() {
            let tombstone = SurfaceRow {
                revision: live.row.revision,
                ..row
            };
            changes.push(Change::PutSurface(tombstone.clone()));
            changes.push(Change::DeleteSurface {
                surface_id: id.to_owned(),
            });
            self.backend.commit_arrival(&changes)?;
            self.prune_typed_turns(id, None);
            inner.surfaces.remove(id);
            inner.removed(&tombstone, true);
            if was_live {
                self.emit(&delete_batch(id, revision), true);
            }
            return Ok(Receipt::Applied);
        }
        changes.push(Change::PutSurface(row.clone()));
        changes.push(Change::ReplaceState {
            surface_id: id.to_owned(),
            snapshot: None,
            covered: live.deltas_held,
        });
        changes.push(Change::ClearSurfaceTyped {
            surface_id: id.to_owned(),
        });
        let doc = self.codec.empty(self.peer)?;
        self.backend.commit_arrival(&changes)?;
        self.prune_typed_turns(id, None);
        if let Some(live) = inner.surfaces.get_mut(id) {
            live.row = row;
            live.definition = None;
            live.doc = doc;
            live.deltas_held = 0;
            live.save_ask = None;
        }
        if was_live {
            self.emit(&delete_batch(id, revision), true);
        }
        Ok(Receipt::Applied)
    }

    fn arrive_state(&self, id: &str, epoch: u64, bytes: &[u8]) -> Result<Receipt, A2uiError> {
        remote_numbers(&[epoch])?;
        blob_bytes(bytes.len())?;
        let mut inner = self.write()?;
        let Some(live) = inner.surfaces.get(id) else {
            return Ok(Receipt::Deferred);
        };
        if epoch < live.row.epoch || (epoch == live.row.epoch && !live.is_live()) {
            return Ok(Receipt::Applied);
        }
        if epoch > live.row.epoch {
            return Ok(Receipt::Deferred);
        }
        Ok(match self.import_in(&mut inner, id, bytes)?.0 {
            Imported::Deferred => Receipt::Deferred,
            Imported::Applied(_) | Imported::Unchanged => Receipt::Applied,
        })
    }

    /// How many `state_watch` subscribers the store holds.
    #[cfg(test)]
    pub(crate) fn subscriber_count(&self) -> usize {
        self.subscribers
            .lock()
            .map_or(0, |subscribers| subscribers.len())
    }

    /// How many panels currently hold a replacement-throttle timestamp.
    #[cfg(test)]
    pub(crate) fn kept_changed_len(&self) -> usize {
        self.read().map_or(0, |inner| inner.kept_changed.len())
    }

    /// The peer id of the surface's in-memory document (one peer per
    /// database, A2UI/AD-4).
    #[cfg(test)]
    pub(crate) fn doc_peer(&self, surface_id: &str) -> Option<u64> {
        self.read()
            .ok()?
            .surfaces
            .get(surface_id)
            .map(|live| live.doc.peer_id())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Review 1: a new epoch's counter is one above `last`'s, its low 20
    /// bits random, and it never passes 2^53 − 1.
    #[test]
    fn epochs_count_in_the_high_bits_with_random_low_bits() {
        let first = next_epoch(0).expect("epoch");
        assert_eq!(first >> EPOCH_RANDOM_BITS, 1);
        let next = next_epoch(first).expect("epoch");
        assert_eq!(next >> EPOCH_RANDOM_BITS, 2);
        assert!(next > first);
        // A v1 row's epoch (a small counter) is passed too.
        assert!(next_epoch(7).expect("epoch") > 7);
        let lows: std::collections::BTreeSet<u64> = (0..16)
            .map(|_| next_epoch(0).expect("epoch") & ((1 << EPOCH_RANDOM_BITS) - 1))
            .collect();
        assert!(lows.len() > 1, "the low bits are random");
        let top = next_epoch(MAX_SAFE - (1 << EPOCH_RANDOM_BITS)).expect("the last counter");
        assert!(top <= MAX_SAFE);
        assert!(next_epoch(MAX_SAFE).is_err());
        assert!(next_epoch(top).is_err());
    }

    /// Review 14c: a definition's key reads its canonical JSON: the same
    /// definition with its object keys reordered has the same key.
    #[test]
    fn a_definition_key_ignores_key_order() {
        let one = r#"{"catalog_id":"keeper:a2ui/v1","components":[{"id":"root","component":"Text","text":"hi"}]}"#;
        let other = r#"{ "components": [ {"text": "hi", "component": "Text", "id": "root"} ], "catalog_id": "keeper:a2ui/v1" }"#;
        assert_eq!(
            definition_key_of(3, 2, Some(one), Some("T")),
            definition_key_of(3, 2, Some(other), Some("T"))
        );
        assert_ne!(
            definition_key_of(3, 2, Some(one), Some("T")),
            definition_key_of(3, 2, Some(one), Some("U"))
        );
        let reordered = r#"{"catalog_id":"keeper:a2ui/v1","components":[{"id":"root","component":"Text","text":"ho"}]}"#;
        assert_ne!(
            definition_key_of(3, 2, Some(one), Some("T")),
            definition_key_of(3, 2, Some(reordered), Some("T"))
        );
    }

    /// E03-REQ-28: the catalog file's `digest` is the SHA-256 of the
    /// canonical JSON (sorted keys, no whitespace) of its `catalogId`,
    /// `protocolVersion`, `components`, `functions`, `inputBindings` and
    /// `validationSchema`, recomputed here with the store's own
    /// `canonical_json`: the generator's TypeScript and Rust agree byte for
    /// byte.
    #[test]
    fn the_catalog_digest_is_the_sha256_of_its_canonical_json() {
        let file: Value =
            serde_json::from_str(keeper_a2ui_api::CATALOG_JSON).expect("the catalog file");
        let mut digested = Map::new();
        for key in [
            "catalogId",
            "protocolVersion",
            "components",
            "functions",
            "inputBindings",
            "validationSchema",
        ] {
            digested.insert(key.to_owned(), file[key].clone());
        }
        let mut canonical = String::new();
        canonical_json(&Value::Object(digested), &mut canonical);
        let digest = hex::encode(Sha256::digest(canonical.as_bytes()));
        let catalog = validate::catalog().expect("catalog");
        assert_eq!(file["digest"], Value::String(digest.clone()));
        assert_eq!(catalog.digest, digest);
        assert_eq!(catalog.digests.last(), Some(&digest));
    }

    /// E03-REQ-31: a definition without a digest reads as the baseline; one
    /// that names a digest of the history, or the baseline, is drawn, and
    /// one outside it, or under another catalog id, is not.
    #[test]
    fn a_missing_digest_reads_as_the_baseline() {
        let catalog = validate::catalog().expect("catalog");
        let definition = |id: &str, digest: Option<String>| Definition {
            catalog_id: id.to_owned(),
            components: Vec::new(),
            catalog_digest: digest,
            slot: None,
        };
        let bare = definition(CATALOG_ID, None);
        assert_eq!(bare.digest(catalog), catalog.baseline());
        assert!(bare.drawn_by(catalog));
        assert!(definition(CATALOG_ID, Some(catalog.baseline().to_owned())).drawn_by(catalog));
        assert!(definition(CATALOG_ID, Some(catalog.digest.clone())).drawn_by(catalog));
        assert!(!definition(CATALOG_ID, Some("f".repeat(64))).drawn_by(catalog));
        assert!(!definition("keeper:a2ui/v2", None).drawn_by(catalog));
        assert_eq!(
            serde_json::to_value(&bare).expect("json"),
            serde_json::json!({"catalog_id": CATALOG_ID, "components": []})
        );
    }

    /// E03-REQ-30: past the baseline, an upsert records the catalog's
    /// digest, and the definition is drawn under that catalog; at the
    /// baseline it records none.
    #[test]
    fn an_upsert_past_the_baseline_records_its_digest() {
        let one = validate::catalog().expect("catalog").clone();
        assert_eq!(recorded_digest(&one), None);
        let mut two = one.clone();
        let next = "a".repeat(64);
        two.digests.push(next.clone());
        two.digest = next.clone();
        assert_eq!(recorded_digest(&two), Some(next.clone()));
        let definition = Definition {
            catalog_id: CATALOG_ID.to_owned(),
            components: Vec::new(),
            catalog_digest: recorded_digest(&two),
            slot: None,
        };
        let text = serde_json::to_value(&definition).expect("json");
        assert_eq!(text["catalog_digest"], Value::String(next));
        assert!(definition.drawn_by(&two));
        // Under the one-entry catalog that digest is a newer one's.
        assert!(!definition.drawn_by(&one));
        let bare = Definition {
            catalog_digest: recorded_digest(&one),
            ..definition
        };
        assert!(serde_json::to_value(&bare)
            .expect("json")
            .get("catalog_digest")
            .is_none());
    }

    /// E03-REQ-02: a graph definition always records its catalog's digest,
    /// even at the first entry of its history; it is drawn under the graph
    /// catalog only, and a slot rides in the envelope only when it is set.
    #[test]
    fn a_graph_definition_always_records_its_digest() {
        let catalogs = validate::validators().expect("validators");
        let graph = catalogs
            .catalog(keeper_a2ui_api::GRAPH_CATALOG_ID)
            .expect("graph");
        assert_eq!(graph.digests.len(), 1, "the graph history starts here");
        assert_eq!(recorded_digest(graph), Some(graph.digest.clone()));
        let definition = Definition {
            catalog_id: keeper_a2ui_api::GRAPH_CATALOG_ID.to_owned(),
            components: Vec::new(),
            catalog_digest: recorded_digest(graph),
            slot: Some("graph/journey-finder-agent/v1".to_owned()),
        };
        assert!(definition.drawn(catalogs));
        assert!(!definition.drawn_by(validate::catalog().expect("v1")));
        assert_eq!(
            serde_json::to_value(&definition).expect("json"),
            serde_json::json!({
                "catalog_id": "keeper:graph/v1",
                "components": [],
                "catalog_digest": graph.digest,
                "slot": "graph/journey-finder-agent/v1",
            })
        );
        let newer = Definition {
            catalog_id: "keeper:graph/v2".to_owned(),
            ..definition.clone()
        };
        assert!(!newer.drawn(catalogs));
        let unknown_digest = Definition {
            catalog_digest: Some("f".repeat(64)),
            ..definition
        };
        assert!(!unknown_digest.drawn(catalogs));
    }

    #[test]
    fn system_action_ids_are_ulids() {
        let id = new_ulid(1_766_000_000_000).expect("ulid");
        assert_eq!(validate::action_id(&id), Ok(()));
        assert_ne!(id, new_ulid(1_766_000_000_000).expect("ulid"));
        assert!(new_ulid(0).expect("ulid").starts_with("0000000000"));
    }

    /// Review 2, finding 1: the digest of the presented token against the
    /// held hash; nothing matches a missing or malformed one.
    #[test]
    fn presented_tokens_match_only_their_own_hash() {
        let token = new_token().expect("token");
        let held = sha256_hex(&token);
        let digest = |caller, token: Option<&str>| match Key::of(caller, token) {
            Key::Agent(digest) => digest,
            Key::Person => None,
        };
        let presented = digest(Caller::Agent, Some(&token));
        assert!(token_matches(Some(&held), presented.as_ref()));
        assert!(digest(Caller::Person, Some(&token)).is_none());
        let other = digest(Caller::Agent, Some("not-the-token"));
        assert!(!token_matches(Some(&held), other.as_ref()));
        assert!(!token_matches(Some(&held), None));
        assert!(!token_matches(None, presented.as_ref()));
        assert!(!token_matches(Some(&held[..62]), presented.as_ref()));
        assert!(!token_matches(
            Some(&format!("{held}00")),
            presented.as_ref()
        ));
        assert!(!token_matches(Some(&"z".repeat(64)), presented.as_ref()));
    }

    #[test]
    fn tokens_are_64_hex_characters() {
        let token = new_token().expect("token");
        assert_eq!(token.len(), 64);
        assert!(token.bytes().all(|b| b.is_ascii_hexdigit()));
        assert_ne!(sha256_hex(&token), token);
    }

    /// MEDIUM 2 (R4): packed `(generation << 1) | pending_bit` state never
    /// resets its generation on clear, defeating the 5-step ABA race where a
    /// stale retry tries to clear a newer failure, and wraps cleanly at
    /// `u64::MAX`.
    #[test]
    fn erasure_pending_packed_generation_prevents_aba_and_wraps_cleanly() {
        let dir = tempfile::tempdir().expect("dir");
        let clock = Arc::new(crate::clock::SystemClock);
        let store = Store::open_local(dir.path(), clock).expect("open");
        assert!(!store.has_erasure_pending());
        assert_eq!(store.erasure_pending.load(Ordering::Acquire), 0);

        // Initial failure marks gen 1 (value = (1 << 1) | 1 = 3).
        store.mark_erasure_pending();
        let retry_a_observed = store.erasure_pending.load(Ordering::Acquire);
        assert_eq!(retry_a_observed, (1 << 1) | 1);
        assert!(store.has_erasure_pending());

        // Retry B observes gen 1 and clears ONLY the pending bit -> (1 << 1) = 2.
        let retry_b_observed = store.erasure_pending.load(Ordering::Acquire);
        store.clear_erasure_pending(retry_b_observed);
        assert!(!store.has_erasure_pending());
        assert_eq!(store.erasure_pending.load(Ordering::Acquire), 1 << 1);

        // New failure advances to gen 2 -> (2 << 1) | 1 = 5 (never reuses 3).
        store.mark_erasure_pending();
        let gen2 = store.erasure_pending.load(Ordering::Acquire);
        assert_eq!(gen2, (2 << 1) | 1);
        assert!(store.has_erasure_pending());

        // Stale Retry A wakes up and attempts to clear gen 1 -> CAS fails!
        store.clear_erasure_pending(retry_a_observed);
        assert!(
            store.has_erasure_pending(),
            "stale retry from gen 1 must not clear gen 2 failure"
        );
        assert_eq!(store.erasure_pending.load(Ordering::Acquire), gen2);

        // Subsequent retry clears gen 2 -> (2 << 1) = 4.
        store.clear_erasure_pending(gen2);
        assert!(!store.has_erasure_pending());
        assert_eq!(store.erasure_pending.load(Ordering::Acquire), 2 << 1);

        // Generation wraps cleanly at u64::MAX without losing the pending bit.
        store.erasure_pending.store(u64::MAX, Ordering::Release);
        store.mark_erasure_pending();
        let wrapped = store.erasure_pending.load(Ordering::Acquire);
        assert_eq!(wrapped, 1);
        assert!(store.has_erasure_pending());
        store.clear_erasure_pending(wrapped);
        assert!(!store.has_erasure_pending());
        assert_eq!(store.erasure_pending.load(Ordering::Acquire), 0);
    }
}
