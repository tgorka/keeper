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

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock, RwLockReadGuard, RwLockWriteGuard};
use std::time::Instant;

use keeper_a2ui_api::op::{
    ActionAnswer, ActionEmitInput, ActionEmitOutput, ActionPollInput, ActionPollOutput,
    StateGetInput, StateGetOutput, StatePatchInput, StatePatchOutput, StateSnapshotOutput,
    StateWatchInput, SurfaceDeleteOutput, SurfaceInput, SurfaceUpsertInput, SurfaceUpsertOutput,
};
use keeper_a2ui_api::{
    reason, A2uiBatchVm, A2uiMessage, ActionRecord, Change, PeerId, PortError, SnapshotRow,
    StateBackend, StateCodec, SurfaceRow, CHROME_SOURCE, DISMISSED_EVENT, LIMITS,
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
use crate::error::A2uiError;
use crate::sqlite::LocalSqliteBackend;
use crate::validate::{self, validator};

/// Who calls: the person, through keeper's shell, or an agent, through
/// keeper's socket (`Caller::Local` and `Caller::Wire` of the runtime).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Caller {
    /// Needs no owner token; dismisses rather than deletes.
    Person,
    /// Reaches an existing surface only with the token its create answered.
    Agent,
}

/// A surface's definition, as its row keeps it (JSON text).
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
struct Definition {
    catalog_id: String,
    components: Vec<Map<String, Value>>,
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
}

impl Live {
    fn is_live(&self) -> bool {
        self.definition.is_some()
    }
}

struct Inner {
    surfaces: BTreeMap<String, Live>,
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

/// What [`Store::export_state`] answers: a headed blob and the version the
/// document is at.
#[derive(Clone, Debug, PartialEq, Eq)]
#[cfg_attr(
    not(test),
    allow(dead_code, reason = "E04's Syncular replication reads it")
)]
pub(crate) struct StateExport {
    pub(crate) blob: Vec<u8>,
    pub(crate) version: Vec<u8>,
}

/// A device's A2UI surfaces.
pub struct Store {
    backend: Box<dyn StateBackend>,
    codec: LoroCodec,
    clock: Arc<dyn Clock>,
    peer: PeerId,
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

fn parse_definition(text: &str) -> Result<Definition, A2uiError> {
    serde_json::from_str(text)
        .map_err(|e| A2uiError::internal(format!("a stored definition does not parse: {e}")))
}

fn components_of(live: &Live) -> &[Map<String, Value>] {
    live.definition
        .as_ref()
        .map_or(&[], |definition| definition.components.as_slice())
}

/// The batch that brings a renderer from nothing to `live` at its revision.
fn full_batch(live: &Live, state: Map<String, Value>) -> A2uiBatchVm {
    let id = live.row.surface_id.as_str();
    let mut messages = Vec::with_capacity(3);
    if let Some(definition) = &live.definition {
        messages.push(A2uiMessage::create_surface(id, &definition.catalog_id));
        messages.push(A2uiMessage::update_components(
            id,
            definition.components.clone(),
        ));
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
    }
}

fn delete_batch(surface_id: &str, revision: u64) -> A2uiBatchVm {
    A2uiBatchVm {
        surface_id: surface_id.to_owned(),
        revision,
        title: None,
        messages: vec![A2uiMessage::delete_surface(surface_id)],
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

/// A surface id fit to log: the caller's text only when it is well formed.
fn shown(surface_id: &str) -> &str {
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
    /// database's one peer id (A2UI/AD-4).
    ///
    /// # Errors
    /// `INTERNAL`: the backend or the codec failed.
    pub fn open(backend: Box<dyn StateBackend>, clock: Arc<dyn Clock>) -> Result<Self, A2uiError> {
        let codec = LoroCodec;
        let peer = backend.peer_id()?;
        let mut surfaces = BTreeMap::new();
        for stored in backend.load()? {
            let mut doc = codec.empty(peer)?;
            if let Some(snapshot) = &stored.snapshot {
                codec.import(&mut doc, &snapshot.bytes)?;
            }
            for delta in &stored.deltas {
                codec.import(&mut doc, delta)?;
            }
            let definition = stored
                .row
                .definition
                .as_deref()
                .map(parse_definition)
                .transpose()?;
            surfaces.insert(
                stored.row.surface_id.clone(),
                Live {
                    deltas_held: stored.deltas.len(),
                    row: stored.row,
                    definition,
                    doc,
                    actions: stored.actions,
                },
            );
        }
        Ok(Self {
            backend,
            codec,
            clock,
            peer,
            inner: RwLock::new(Inner { surfaces }),
            subscribers: Mutex::new(Vec::new()),
        })
    }

    /// The store over `<data_dir>/a2ui/a2ui.db`.
    ///
    /// # Errors
    /// `INTERNAL`: the database cannot be opened or read.
    pub fn open_local(data_dir: &Path, clock: Arc<dyn Clock>) -> Result<Self, A2uiError> {
        Self::open(Box::new(LocalSqliteBackend::open(data_dir)?), clock)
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
            let sent = match subscriber.tx.try_send(batch.clone()) {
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

    /// `a2ui.surface_upsert`: create a surface (answering its owner token
    /// once) or replace its definition, and its whole `/state` when
    /// `state` is given. A dismissed surface is drawn again.
    #[cfg_attr(
        not(any(test, feature = "module")),
        allow(dead_code, reason = "bound by module.rs under the `module` feature")
    )]
    pub(crate) fn surface_upsert(
        &self,
        caller: Caller,
        input: SurfaceUpsertInput,
    ) -> Result<SurfaceUpsertOutput, A2uiError> {
        let bytes = input_bytes(&input)?;
        traced(&input.surface_id, bytes, || {
            self.upsert(caller, &input, bytes).map(|out| {
                let revision = out.revision;
                (out, revision)
            })
        })
    }

    fn upsert(
        &self,
        caller: Caller,
        input: &SurfaceUpsertInput,
        bytes: usize,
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
        if input.catalog_id != keeper_a2ui_api::CATALOG_ID {
            return Err(A2uiError::refuse(
                reason::NOT_IN_CATALOG,
                "a definition draws from keeper:a2ui/v1",
            ));
        }
        if input.send_data_model == Some(true) {
            return Err(A2uiError::refuse(
                reason::SEND_DATA_MODEL,
                "sendDataModel is never true: an action sends only its bound context",
            ));
        }
        for component in &input.components {
            validate::scan_map(component, true)?;
        }
        if let Some(state) = &input.state {
            validate::scan_map(state, false)?;
        }
        if let Some(title) = &input.title {
            validate::scan(&Value::String(title.clone()), false)?;
        }
        validator()?.definition(&input.catalog_id, &input.components)?;

        let key = Key::of(caller, input.owner_token.as_deref());
        let mut inner = self.write()?;
        let previous = if inner.surfaces.contains_key(id) {
            Some(Self::reach(&inner, key, id, true)?)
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
        changes.extend(evicted.iter().map(|victim| Change::DeleteSurface {
            surface_id: victim.clone(),
        }));

        // Every create answers a token once (E01-REQ-29), the person's too:
        // whoever holds it is the only caller besides the person that reaches
        // the surface.
        let token = match previous {
            None => Some(new_token()?),
            Some(_) => None,
        };
        let definition = Definition {
            catalog_id: input.catalog_id.clone(),
            components: input.components.clone(),
        };
        let definition_text =
            serde_json::to_string(&definition).map_err(|e| A2uiError::internal(e.to_string()))?;
        let row = SurfaceRow {
            surface_id: id.to_owned(),
            title: input.title.clone(),
            definition_rev: previous.map_or(0, |live| live.row.definition_rev) + 1,
            definition: Some(definition_text),
            revision: previous.map_or(0, |live| live.row.revision) + 1,
            owner_token_sha256: match previous {
                Some(live) => live.row.owner_token_sha256.clone(),
                None => token.as_deref().map(sha256_hex),
            },
            last_active_ms: now,
            action_seq: previous.map_or(0, |live| live.row.action_seq),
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
            deltas_held = 0;
        } else if input.state.is_some() {
            let (state_changes, now_held) = self.state_changes(id, &doc, &since, held, None)?;
            changes.extend(state_changes);
            deltas_held = now_held;
        }
        let created = previous.is_none();
        let actions = previous
            .map(|live| live.actions.clone())
            .unwrap_or_default();

        self.backend.commit(&changes)?;

        for victim in evicted {
            // E01-REQ-34: one `deleteSurface` per evicted surface, a
            // dismissed one's included.
            if let Some(gone) = inner.surfaces.remove(&victim) {
                self.emit(&delete_batch(&victim, gone.row.revision + 1), true);
            }
        }
        let live = Live {
            row,
            definition: Some(definition),
            doc,
            deltas_held,
            actions,
        };
        let batch = if redraw {
            full_batch(&live, state)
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
        let bytes = input_bytes(&input)?;
        traced(&input.surface_id, bytes, || {
            self.patch(caller, &input, bytes).map(|out| {
                let revision = out.revision;
                (out, revision)
            })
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

        let mut row = live.row.clone();
        row.revision += 1;
        row.last_active_ms = self.clock.now_ms();
        let mut changes = vec![Change::PutSurface(row.clone())];
        let (state_changes, held) = self.state_changes(id, &doc, &since, live.deltas_held, None)?;
        changes.extend(state_changes);

        self.backend.commit(&changes)?;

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
        let batch = A2uiBatchVm {
            surface_id: id.to_owned(),
            revision: row.revision,
            title: None,
            messages,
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
    /// chrome. An agent deletes: row, state, token hash and actions.
    #[cfg_attr(
        not(any(test, feature = "module")),
        allow(dead_code, reason = "bound by module.rs under the `module` feature")
    )]
    pub(crate) fn surface_delete(
        &self,
        caller: Caller,
        input: SurfaceInput,
    ) -> Result<SurfaceDeleteOutput, A2uiError> {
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
                let live = Self::reach(&inner, key, id, true)?;
                let was_live = live.is_live();
                let revision = live.row.revision + 1;
                self.backend.commit(&[Change::DeleteSurface {
                    surface_id: id.to_owned(),
                }])?;
                inner.surfaces.remove(id);
                if was_live {
                    self.emit(&delete_batch(id, revision), true);
                }
                Ok(revision)
            }
            Caller::Person => {
                let live = Self::reach(&inner, key, id, false)?;
                let now = self.clock.now_ms();
                let action = ActionRecord {
                    seq: live.row.action_seq + 1,
                    action_id: new_ulid(now)?,
                    source_component_id: CHROME_SOURCE.to_owned(),
                    event: DISMISSED_EVENT.to_owned(),
                    context: Map::new(),
                    at_ms: now,
                };
                let row = SurfaceRow {
                    title: None,
                    definition: None,
                    revision: live.row.revision + 1,
                    last_active_ms: now,
                    action_seq: action.seq,
                    ..live.row.clone()
                };
                let mut changes = vec![
                    Change::PutSurface(row.clone()),
                    Change::ReplaceState {
                        surface_id: id.to_owned(),
                        snapshot: None,
                        covered: live.deltas_held,
                    },
                    Change::AppendAction {
                        surface_id: id.to_owned(),
                        action: action.clone(),
                    },
                ];
                let mut actions = live.actions.clone();
                actions.push(action);
                changes.extend(Self::trim_actions(id, &mut actions));
                let doc = self.codec.empty(self.peer)?;

                self.backend.commit(&changes)?;

                let revision = row.revision;
                if let Some(live) = inner.surfaces.get_mut(id) {
                    live.row = row;
                    live.definition = None;
                    live.doc = doc;
                    live.deltas_held = 0;
                    live.actions = actions;
                }
                self.emit(&delete_batch(id, revision), true);
                Ok(revision)
            }
        }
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
        validate::action_id(&input.action_id)?;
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
        let known_source = components_of(live).iter().any(|component| {
            component.get("id").and_then(Value::as_str) == Some(input.source_component_id.as_str())
        });
        if !known_source {
            return Err(A2uiError::refuse(
                reason::ACTION,
                "an action's source is a component of the surface",
            ));
        }
        if input.event.is_empty() {
            return Err(A2uiError::refuse(
                reason::ACTION,
                "an action names an event",
            ));
        }
        validate::scan(&Value::String(input.event.clone()), false)?;
        validate::scan_map(&input.context, false)?;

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

        self.backend.commit(&changes)?;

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
    /// # Errors
    /// As [`Store::state_get`]; `INVALID_ARGUMENT` `a2ui_cursor`.
    pub fn action_poll(
        &self,
        caller: Caller,
        input: ActionPollInput,
    ) -> Result<ActionPollOutput, A2uiError> {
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
        for live in visible {
            // The queue holds at least `a2uiMaxSurfaces` batches and the
            // receiver is held here: the opening always fits.
            tx.try_send(full_batch(live, LoroCodec::state(&live.doc)))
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
        Ok(Watch { rx, lagged })
    }

    /// The surface's state as a headed blob: a snapshot, or the changes
    /// since the version `since` (E04's replication and the merge fuzz).
    #[cfg_attr(
        not(test),
        allow(dead_code, reason = "E04's Syncular replication calls it")
    )]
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
    #[cfg_attr(
        not(test),
        allow(dead_code, reason = "E04's Syncular replication calls it")
    )]
    pub(crate) fn state_version(&self, surface_id: &str) -> Result<Vec<u8>, A2uiError> {
        let inner = self.read()?;
        let live = Self::reach(&inner, Key::Person, surface_id, false)?;
        Ok(self.codec.version(&live.doc)?)
    }

    /// Merge a remote snapshot or delta into the surface, checked as a
    /// patch is: only `/state` may change, within its bounds. Answers the
    /// revision; an import that changes nothing commits nothing.
    #[cfg_attr(
        not(test),
        allow(dead_code, reason = "E04's Syncular replication calls it")
    )]
    pub(crate) fn import_state(&self, surface_id: &str, blob: &[u8]) -> Result<u64, A2uiError> {
        traced(surface_id, blob.len(), || {
            let revision = self.import(surface_id, blob)?;
            Ok((revision, revision))
        })
    }

    fn import(&self, surface_id: &str, blob: &[u8]) -> Result<u64, A2uiError> {
        validate::surface_id(surface_id)?;
        let mut inner = self.write()?;
        let live = Self::reach(&inner, Key::Person, surface_id, false)?;
        let doc = self.codec.fork(&live.doc)?;
        let since = self.codec.version(&doc)?;
        let before = doc.oplog_vv();
        let imported = LoroCodec::import_status(&doc, blob)?;
        if !imported.applied && !imported.pending {
            return Ok(live.row.revision);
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

        let mut row = live.row.clone();
        if imported.applied {
            row.revision += 1;
            row.last_active_ms = self.clock.now_ms();
        }
        let mut changes = vec![Change::PutSurface(row.clone())];
        let (state_changes, held) = self.state_changes(
            surface_id,
            &doc,
            &since,
            live.deltas_held,
            Some(blob.to_vec()),
        )?;
        changes.extend(state_changes);

        self.backend.commit(&changes)?;

        let revision = row.revision;
        if let Some(live) = inner.surfaces.get_mut(surface_id) {
            live.row = row;
            live.doc = doc;
            live.deltas_held = held;
        }
        if imported.applied {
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
                },
                false,
            );
        }
        Ok(revision)
    }

    /// How many `state_watch` subscribers the store holds.
    #[cfg(test)]
    pub(crate) fn subscriber_count(&self) -> usize {
        self.subscribers
            .lock()
            .map_or(0, |subscribers| subscribers.len())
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
}
