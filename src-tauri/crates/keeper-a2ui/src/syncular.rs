//! `SyncularBackend`, the E04 [`StateBackend`] (A2UI/AD-3, AD-14): the
//! device's own `a2ui.db` ([`LocalSqliteBackend`]) stays the truth, and every
//! committed change of a replicable surface is also written, as rows of
//! schema 19's four `a2ui_*` tables, into one domain's replica, coalesced per
//! surface into one `Replica::mutate` per `a2uiCoalesceWindowMs`. Remote
//! rows go to the store ([`crate::Store::arrive`]), which validates and
//! merges them; this backend moves state bytes as they are, undecoded
//! (INV-4), and never reads a replicated action row back (INV-2).
//!
//! A surface an agent wrote (`wire_authored`) replicates only when the sync
//! target is also on the wire's reach list; action rows only when the
//! device's `a2ui.sync_actions` is on. Both are read again ([`PolicyFn`])
//! before every pull and every write, never inside a store write (a
//! commit's decisions take the last answer): a surface that stops being
//! replicable (an agent's write to a person's surface, or the target
//! leaving the reach list) is withdrawn from the domain once, by a
//! tombstone over its definition row and the deletion of this device's
//! state and action rows.
//! A draft is never a row (INV-5): only definitions and state blobs travel.
//!
//! A commit the server refuses (an older keeper-hq refusing a
//! `keeper:graph/v1` definition with `hq.a2ui.definition`, RJ/AD-6) leaves
//! the surface on this device: after each sync round the backend reads the
//! replica's standing refusals of `a2ui_surfaces` commits and logs each
//! once, its surface id when well formed and its rejection code, never a
//! payload (E03-REQ-11). The local store is never touched by it.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use keeper_a2ui_api::{
    reason, Arrival, Change, Floors, KeptRow, KeptWhole, PeerId, PortError, Receipt, Remote,
    RemoteCallback, SnapshotRow, StateBackend, StoredSurface, SurfaceRow, TypedOwner, LIMITS,
};
use keeper_ports::{LinkState, RefusedCommit, ReplicaError, RowOp, Source, Unit};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use tokio::sync::Notify;

use crate::clock::Clock;
use crate::sqlite::{LocalSqliteBackend, Origins};
use crate::store::{definition_key, definition_key_of, shown, DefinitionKey, REMOTE_MAX};

/// The scope variable of the four tables, valued by the owner's actor id.
const OWNER_SCOPE: &str = "a2ui_owner";

/// The four tables, in the order one commit writes them: a definition
/// before its state, a snapshot before the deletes of the deltas it covers.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Table {
    Surfaces,
    Snapshots,
    Deltas,
    Actions,
}

impl Table {
    fn name(self) -> &'static str {
        match self {
            Self::Surfaces => "a2ui_surfaces",
            Self::Snapshots => "a2ui_snapshots",
            Self::Deltas => "a2ui_deltas",
            Self::Actions => "a2ui_actions",
        }
    }
}

/// Every Syncular table this backend writes to, in commit order.
#[cfg(test)]
pub(crate) fn table_names() -> [&'static str; 4] {
    [
        Table::Surfaces.name(),
        Table::Snapshots.name(),
        Table::Deltas.name(),
        Table::Actions.name(),
    ]
}

/// What a device chose for its replication: whether action rows travel
/// (`a2ui.sync_actions`) and whether the target is on the wire's reach
/// list, which lets an agent's surfaces travel too.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SyncPolicy {
    pub sync_actions: bool,
    pub wire_reach: bool,
}

/// The device's [`SyncPolicy`] as its settings stand now: the backend asks
/// at every decision (a commit's rows, a pull, a catch-up), so a changed
/// setting takes effect without a restart.
pub type PolicyFn = Arc<dyn Fn() -> SyncPolicy + Send + Sync>;

impl SyncPolicy {
    /// A policy that never changes.
    #[must_use]
    pub fn fixed(self) -> PolicyFn {
        Arc::new(move || self)
    }
}

/// A surface leaves this device only when no agent wrote it or the target
/// is on the wire's reach list.
fn replicable(row: &SurfaceRow, policy: SyncPolicy) -> bool {
    !row.wire_authored || policy.wire_reach
}

/// One row's last write, by table and id: `None` deletes it.
type Rows = BTreeMap<(Table, String), Option<Map<String, Value>>>;

/// A replica row as the backend settles it: its table, id and version.
type RowKey = (Table, String, Option<i64>);

/// One surface's rows waiting for its window: per row, the last write
/// (`None` deletes it).
#[derive(Debug, Default)]
struct Pending {
    first_ms: u64,
    rows: Rows,
}

/// The replica's operations for `rows`.
fn ops(rows: &Rows) -> Vec<RowOp> {
    rows.iter()
        .map(|((table, id), values)| match values {
            Some(values) => RowOp::Upsert {
                table: table.name().to_owned(),
                values: values.clone(),
                base_version: None,
            },
            None => RowOp::Delete {
                table: table.name().to_owned(),
                row_id: id.clone(),
                base_version: None,
            },
        })
        .collect()
}

/// Where a commit came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Origin {
    /// This device's own change: replicated.
    Local,
    /// A replica's, taken by the store: never sent back.
    Arrival,
}

/// One row a replica holds, as the backend reads it: its table, id and
/// server version (what settles it), and what the store is handed.
struct Held {
    key: RowKey,
    surface_id: String,
    remote: Remote,
    /// A definition row's [`DefinitionKey`], computed with no lock held.
    order: Option<DefinitionKey>,
    /// This device wrote it.
    own: bool,
}

/// What a read of the replica found that the store has not settled: rows
/// to deliver, rows refused by their shape (with the reason to log), and
/// every row's key, settled or not.
#[derive(Default)]
struct Found {
    held: Vec<Held>,
    refused: Vec<(RowKey, String, &'static str)>,
    seen: BTreeSet<RowKey>,
}

/// A definition row as [`SyncularBackend::definition_shape`] takes it: the
/// owner's, numbered within what a store takes, bounded.
struct Shape {
    epoch: u64,
    definition_rev: u64,
    title: Option<String>,
    definition: Option<String>,
}

/// What [`SyncularBackend::queue_in`] leaves to do with no state lock held.
#[derive(Default)]
struct Queued {
    /// The live surfaces that just became replicable: their document goes
    /// whole.
    revive: Vec<String>,
    /// The surfaces deleted here that never left this device: their floor
    /// keeps no tombstone (Review 3 (Neon), finding 5).
    unshared: Vec<String>,
}

#[derive(Default)]
struct State {
    /// Every surface this device holds: its last local row.
    known: BTreeMap<String, SurfaceRow>,
    /// Every surface's retained action log: `(seq, action_id)`.
    actions: BTreeMap<String, Vec<(u64, String)>>,
    /// The rows owed to the replica, per surface.
    queue: BTreeMap<String, Pending>,
    /// Replica rows the store took or refused, at the version it saw:
    /// never delivered again until the row changes.
    settled: BTreeSet<RowKey>,
    /// The live surfaces whose definition row this device put in the
    /// replica or adopted from it: the ones it withdraws once they stop
    /// being replicable.
    replicated: BTreeSet<String>,
    /// The rows a flush is writing now, per surface, taken out of `queue`
    /// while the replica takes them (the state lock is not held across a
    /// write): a commit that deletes one of them queues its delete, and a
    /// failed write gives back only the rows nothing newer replaced.
    in_flight: BTreeMap<String, Rows>,
    /// The surfaces deleted here, under their tombstone `(epoch,
    /// definition_rev)`: a replica row ordered below it is answered with
    /// the tombstone again (Review 2 (Neon), finding 9).
    deleted: BTreeMap<String, (u64, u64)>,
    /// The surfaces whose definition arrived from a replica (the last
    /// change of it was an arrival's): never written back as this
    /// device's own, an undrawn one of a newer catalog, which this device
    /// never validated, above all (review of E03.2, important 2).
    adopted: BTreeSet<String>,
    /// The refused `a2ui_surfaces` commits already logged: each refusal is
    /// logged once while it stands, across restarts too (E03-REQ-11).
    /// `None` until read from `a2ui.db`.
    refusals_logged: Option<BTreeSet<String>>,
    /// The definitions the server refused while its refusal stands, as
    /// `(surface_id, epoch, definition_rev)`: never written again until
    /// the surface's definition changes, so a refusal is no upload loop.
    /// `None` until the outcome journal has been read once: unknown is
    /// never read as "nothing refused" (Neon round 3, finding 1).
    refused_definitions: Option<BTreeSet<Refused>>,
    /// The surfaces a catch-up skipped because the journal could not be
    /// read: caught up by the first pull that reads it (Neon round 3,
    /// finding 2).
    catch_up_pending: BTreeSet<String>,
    /// Whether this outage of the journal was warned about already.
    journal_outage_warned: bool,
}

impl State {
    /// Nothing of `surface_id` is held here any more, nor owed to the replica.
    fn forget(&mut self, surface_id: &str) {
        self.known.remove(surface_id);
        self.adopted.remove(surface_id);
        self.actions.remove(surface_id);
        self.queue.remove(surface_id);
        self.in_flight.remove(surface_id);
        self.replicated.remove(surface_id);
    }
}

/// Whether `row`'s definition is known refused; unknown is not.
fn known_refused(refused: Option<&BTreeSet<Refused>>, row: &SurfaceRow) -> bool {
    refused.is_some_and(|refused| is_refused(refused, row))
}

/// A refused definition: its surface, epoch and definition revision.
type Refused = (String, u64, u64);

/// The `(surface_id, epoch, definition_rev)` of each `a2ui_surfaces` row
/// the commits in `refused` wrote.
fn refused_definitions(refused: &[RefusedCommit]) -> BTreeSet<Refused> {
    let table = Table::Surfaces.name();
    refused
        .iter()
        .flat_map(|commit| commit.rows.iter())
        .filter(|(row_table, _)| row_table == table)
        .filter_map(|(_, values)| {
            let surface_id = values.get("surface_id").and_then(Value::as_str)?;
            let epoch = values.get("epoch").and_then(Value::as_u64)?;
            let rev = values.get("definition_rev").and_then(Value::as_u64)?;
            Some((surface_id.to_owned(), epoch, rev))
        })
        .collect()
}

/// Whether `op` writes a row of `table` (an upsert, a patch or a delete).
fn op_writes_surface(op: &RowOp, table: &str) -> bool {
    match op {
        RowOp::Upsert { table: t, .. }
        | RowOp::Patch { table: t, .. }
        | RowOp::Delete { table: t, .. } => t == table,
    }
}

/// The ids of the standing refused commits in `refused` that wrote an
/// `a2ui_surfaces` row of `surface_id`.
fn refused_commits_of(refused: &[RefusedCommit], surface_id: &str) -> Vec<String> {
    let table = Table::Surfaces.name();
    refused
        .iter()
        .filter(|commit| {
            commit.rows.iter().any(|(row_table, values)| {
                row_table == table
                    && values.get("surface_id").and_then(Value::as_str) == Some(surface_id)
            })
        })
        .map(|commit| commit.commit_id.clone())
        .collect()
}

/// Whether `row`'s definition is one the server refused.
fn is_refused(refused: &BTreeSet<Refused>, row: &SurfaceRow) -> bool {
    refused.contains(&(row.surface_id.clone(), row.epoch, row.definition_rev))
}

/// A rejection code fit to log: the server's text only when it is a short
/// dotted or underscored identifier, never a sentence or a payload.
fn shown_code(code: &str) -> &str {
    let well_formed = (1..=64).contains(&code.len())
        && code
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'));
    if well_formed {
        code
    } else {
        "<invalid>"
    }
}

struct Inner {
    local: LocalSqliteBackend,
    source: Source,
    policy: PolicyFn,
    /// The policy's last answer: what a commit's decisions read, so no
    /// store write reads the device's settings ([`SyncularBackend::refresh`]).
    policy_now: Mutex<SyncPolicy>,
    clock: Arc<dyn Clock>,
    /// Held for a whole flush, so two flushes never write one surface's
    /// rows at once; the state lock is not held across a write.
    flush_lock: Mutex<()>,
    state: Mutex<State>,
    callback: Mutex<Option<RemoteCallback>>,
    /// Wakes [`SyncularBackend::run`] when a commit queued rows.
    wake: Notify,
}

/// The device's surfaces in `a2ui.db`, replicated into one domain.
#[derive(Clone)]
pub struct SyncularBackend {
    inner: Arc<Inner>,
}

impl std::fmt::Debug for SyncularBackend {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SyncularBackend")
            .field("database", &self.inner.source.database)
            .finish_non_exhaustive()
    }
}

fn replica_error(error: &ReplicaError) -> PortError {
    PortError::Storage(format!("the a2ui replica failed: {error}"))
}

fn text(row: &Map<String, Value>, column: &str) -> Option<String> {
    row.get(column).and_then(Value::as_str).map(str::to_owned)
}

fn number(row: &Map<String, Value>, column: &str) -> Option<u64> {
    row.get(column).and_then(Value::as_u64)
}

/// A `bytes` column's value: `{"$bytes": "<hex>"}`.
fn bytes_value(bytes: &[u8]) -> Value {
    json!({ "$bytes": hex::encode(bytes) })
}

/// A JSON column's text: a replica may hand it as the stored string or
/// already parsed; `null` (or absent) is none.
fn json_text(row: &Map<String, Value>, column: &str) -> Option<String> {
    match row.get(column)? {
        Value::Null => None,
        Value::String(text) => Some(text.clone()),
        other => Some(other.to_string()),
    }
}

/// A `bytes` column's hex, undecoded.
fn hex_of(row: &Map<String, Value>) -> Option<&str> {
    row.get("bytes")
        .and_then(|value| value.get("$bytes"))
        .and_then(Value::as_str)
}

fn bytes_of(row: &Map<String, Value>) -> Option<Vec<u8>> {
    hex_of(row).and_then(|hex| hex::decode(hex).ok())
}

/// Hex longer than twice `a2uiBlobMaxBytes`: refused before it is decoded.
fn hex_too_large(hex: &str) -> bool {
    u64::try_from(hex.len()).unwrap_or(u64::MAX) > LIMITS.blob_max_bytes.saturating_mul(2)
}

fn too_large(bytes: &[u8]) -> bool {
    u64::try_from(bytes.len()).unwrap_or(u64::MAX) > LIMITS.blob_max_bytes
}

/// Text longer than `max` bytes.
fn too_long(text: &str, max: u64) -> bool {
    u64::try_from(text.len()).unwrap_or(u64::MAX) > max
}

impl SyncularBackend {
    /// The backend over `local`, replicating into `source`'s domain:
    /// subscribes the owner's `a2ui_owner` unit, so the replica pulls the
    /// person's rows and no one else's.
    ///
    /// # Errors
    /// [`PortError::Storage`]: the replica refused the subscription.
    pub fn open(
        local: LocalSqliteBackend,
        source: Source,
        policy: PolicyFn,
        clock: Arc<dyn Clock>,
    ) -> Result<Self, PortError> {
        source
            .replica
            .subscribe(Unit::of(OWNER_SCOPE, &source.actor))
            .map_err(|e| replica_error(&e))?;
        let policy_now = Mutex::new(policy());
        Ok(Self {
            inner: Arc::new(Inner {
                local,
                source,
                policy,
                policy_now,
                clock,
                flush_lock: Mutex::new(()),
                state: Mutex::new(State::default()),
                callback: Mutex::new(None),
                wake: Notify::new(),
            }),
        })
    }

    fn state(&self) -> Result<MutexGuard<'_, State>, PortError> {
        self.inner
            .state
            .lock()
            .map_err(|_| PortError::Storage("the a2ui sync state is poisoned".to_owned()))
    }

    /// The policy as the device's settings stood at the last
    /// [`Self::refresh`].
    fn policy(&self) -> SyncPolicy {
        self.inner
            .policy_now
            .lock()
            .map_or_else(|poisoned| *poisoned.into_inner(), |policy| *policy)
    }

    /// Read the device's settings again: before a pull and a write, with
    /// no lock of the store and not this backend's state lock held (Review
    /// 2 (Neon), finding 10).
    fn refresh(&self) -> SyncPolicy {
        let now = (self.inner.policy)();
        match self.inner.policy_now.lock() {
            Ok(mut policy) => *policy = now,
            Err(poisoned) => *poisoned.into_inner() = now,
        }
        now
    }

    fn owner(&self) -> &str {
        &self.inner.source.actor
    }

    fn surface_row_id(&self, surface_id: &str) -> String {
        format!("{}:{surface_id}", self.owner())
    }

    fn snapshot_row_id(&self, surface_id: &str) -> String {
        format!("{}:{surface_id}:{}", self.owner(), self.inner.source.client)
    }

    fn delta_row_id(&self, surface_id: &str, epoch: u64, bytes: &[u8]) -> String {
        format!(
            "{}:{surface_id}:{epoch}:{}",
            self.owner(),
            hex::encode(Sha256::digest(bytes))
        )
    }

    fn action_row_id(&self, surface_id: &str, action_id: &str) -> String {
        format!("{}:{surface_id}:{action_id}", self.owner())
    }

    /// The columns every row carries.
    fn base(&self, surface_id: &str, epoch: u64) -> Map<String, Value> {
        let source = &self.inner.source;
        let mut values = Map::new();
        values.insert("owner_actor".to_owned(), json!(source.actor));
        values.insert("surface_id".to_owned(), json!(surface_id));
        values.insert("epoch".to_owned(), json!(epoch));
        values.insert("author_actor".to_owned(), json!(source.actor));
        values.insert("author_client".to_owned(), json!(source.client));
        values
    }

    /// A tombstone's definition row: no definition, no title.
    fn tombstone_values(
        &self,
        surface_id: &str,
        epoch: u64,
        rev: u64,
        now: u64,
    ) -> Map<String, Value> {
        let mut values = self.base(surface_id, epoch);
        values.insert("id".to_owned(), json!(self.surface_row_id(surface_id)));
        values.insert("definition_rev".to_owned(), json!(rev));
        values.insert("title".to_owned(), Value::Null);
        values.insert("definition".to_owned(), Value::Null);
        values.insert("updated_at_ms".to_owned(), json!(now));
        values
    }

    fn surface_values(&self, row: &SurfaceRow, now: u64) -> Map<String, Value> {
        let mut values = self.base(&row.surface_id, row.epoch);
        values.insert("id".to_owned(), json!(self.surface_row_id(&row.surface_id)));
        values.insert("definition_rev".to_owned(), json!(row.definition_rev));
        values.insert("title".to_owned(), json!(row.title));
        values.insert("definition".to_owned(), json!(row.definition));
        values.insert("updated_at_ms".to_owned(), json!(now));
        values
    }

    fn snapshot_values(
        &self,
        surface_id: &str,
        epoch: u64,
        bytes: &[u8],
        now: u64,
    ) -> Map<String, Value> {
        let mut values = self.base(surface_id, epoch);
        values.insert("id".to_owned(), json!(self.snapshot_row_id(surface_id)));
        values.insert("bytes".to_owned(), bytes_value(bytes));
        values.insert("updated_at_ms".to_owned(), json!(now));
        values
    }

    fn delta_values(
        &self,
        surface_id: &str,
        epoch: u64,
        bytes: &[u8],
        now: u64,
    ) -> Map<String, Value> {
        let mut values = self.base(surface_id, epoch);
        values.insert(
            "id".to_owned(),
            json!(self.delta_row_id(surface_id, epoch, bytes)),
        );
        values.insert("bytes".to_owned(), bytes_value(bytes));
        values.insert("created_at_ms".to_owned(), json!(now));
        values
    }

    /// The rows of `table` the replica holds for the owner (and only
    /// `surface`'s, when one is named: `columns` then name `surface_id`),
    /// its own writes waiting in the outbox included, each with its server
    /// version.
    fn rows(
        &self,
        table: Table,
        columns: &str,
        surface: Option<&str>,
    ) -> Result<Vec<Map<String, Value>>, PortError> {
        let owner = self.owner();
        let mut sql = format!(
            "SELECT {columns}, _sync_version AS sync_version FROM {} WHERE owner_actor = ?1",
            table.name()
        );
        let mut params = vec![json!(owner)];
        if let Some(surface) = surface {
            sql.push_str(" AND surface_id = ?2");
            params.push(json!(surface));
        }
        Ok(self
            .inner
            .source
            .replica
            .query(&sql, &params)
            .map_err(|e| replica_error(&e))?
            .into_iter()
            .filter(|row| {
                row.get("owner_actor").and_then(Value::as_str) == Some(owner)
                    && surface.is_none_or(|surface| {
                        row.get("surface_id").and_then(Value::as_str) == Some(surface)
                    })
            })
            .collect())
    }

    /// The rows of `table` this client wrote for `surface_id`: `(id, epoch)`.
    fn own_rows(&self, table: Table, surface_id: &str) -> Result<Vec<(String, u64)>, PortError> {
        let client = self.inner.source.client.as_str();
        Ok(self
            .rows(
                table,
                "id, owner_actor, surface_id, epoch, author_client",
                Some(surface_id),
            )?
            .iter()
            .filter(|row| row.get("author_client").and_then(Value::as_str) == Some(client))
            .filter_map(|row| Some((text(row, "id")?, number(row, "epoch").unwrap_or(0))))
            .collect())
    }

    /// Queue `values` as the last write of its row.
    fn put(
        state: &mut State,
        now: u64,
        surface_id: &str,
        table: Table,
        id: String,
        values: Map<String, Value>,
    ) {
        let pending = state.queue.entry(surface_id.to_owned()).or_default();
        if pending.rows.is_empty() {
            pending.first_ms = now;
        }
        pending.rows.insert((table, id), Some(values));
    }

    /// Delete a row: a queued write that never reached the replica is
    /// forgotten; a row the replica holds, or a flush is writing now, is
    /// deleted.
    fn remove(state: &mut State, now: u64, surface_id: &str, table: Table, id: String, held: bool) {
        let held = held
            || state
                .in_flight
                .get(surface_id)
                .is_some_and(|rows| matches!(rows.get(&(table, id.clone())), Some(Some(_))));
        let pending = state.queue.entry(surface_id.to_owned()).or_default();
        if held {
            if pending.rows.is_empty() {
                pending.first_ms = now;
            }
            pending.rows.insert((table, id), None);
        } else {
            pending.rows.remove(&(table, id));
        }
    }

    /// Delete this client's rows of `table` for `surface_id` that `drop`
    /// picks by epoch, the ones a flush is writing now included, and forget
    /// queued writes of that table it picks.
    fn remove_own(
        &self,
        state: &mut State,
        now: u64,
        surface_id: &str,
        table: Table,
        drop: impl Fn(u64) -> bool,
    ) -> Result<(), PortError> {
        for (id, epoch) in self.own_rows(table, surface_id)? {
            if drop(epoch) {
                Self::remove(state, now, surface_id, table, id, true);
            }
        }
        let flying: Vec<String> = state
            .in_flight
            .get(surface_id)
            .into_iter()
            .flatten()
            .filter(|((queued, _), values)| {
                *queued == table
                    && values
                        .as_ref()
                        .and_then(|values| number(values, "epoch"))
                        .is_some_and(&drop)
            })
            .map(|((_, id), _)| id.clone())
            .collect();
        for id in flying {
            Self::remove(state, now, surface_id, table, id, true);
        }
        if let Some(pending) = state.queue.get_mut(surface_id) {
            pending.rows.retain(|(queued, _), values| {
                *queued != table
                    || values.is_none()
                    || !values
                        .as_ref()
                        .and_then(|values| number(values, "epoch"))
                        .is_some_and(&drop)
            });
        }
        Ok(())
    }

    /// Queue what `changes` mean for the replica; then the document of
    /// every surface that just became replicable goes whole.
    fn queue(&self, changes: &[Change], origin: Origin, now: u64) -> Result<(), PortError> {
        let Queued { revive, unshared } = {
            let mut state = self.state()?;
            self.queue_in(&mut state, changes, origin, now)?
        };
        if !unshared.is_empty() {
            self.inner.local.forget_tombstones(&unshared)?;
        }
        for surface_id in revive {
            if let Some(stored) = self.inner.local.surface(&surface_id)? {
                let origins = self.inner.local.origins(&surface_id)?;
                self.catch_up(&[(stored, origins)], Some(&surface_id), false)?;
            }
        }
        Ok(())
    }

    /// [`Self::queue`] under the state lock: answers the live surfaces that
    /// were not replicated and now are, whose document the replica lacks,
    /// and the deleted ones that never left this device. `now` is the time
    /// the commit recorded with its deltas.
    fn queue_in(
        &self,
        state: &mut State,
        changes: &[Change],
        origin: Origin,
        now: u64,
    ) -> Result<Queued, PortError> {
        let policy = self.policy();
        let mut revive = Vec::new();
        let mut unshared = Vec::new();
        for change in changes {
            match change {
                Change::PutSurface(row) => {
                    let id = row.surface_id.as_str();
                    state.deleted.remove(id);
                    let before = state.known.insert(id.to_owned(), row.clone());
                    let moved = before.as_ref().is_some_and(|b| b.epoch < row.epoch);
                    match origin {
                        Origin::Arrival => {
                            // Adopted: withdrawn like this device's own if it
                            // stops being replicable here.
                            if row.definition.is_some() && replicable(row, policy) {
                                state.replicated.insert(id.to_owned());
                            } else {
                                state.replicated.remove(id);
                            }
                            let key_moved = before
                                .as_ref()
                                .is_none_or(|b| definition_key(b) != definition_key(row));
                            if key_moved {
                                state.adopted.insert(id.to_owned());
                            }
                            if key_moved {
                                // A replica's greater definition replaced
                                // ours: our own still waiting is older and
                                // must not be written over it (Review 2
                                // (Neon), finding 7), nor given back by a
                                // write of it that is held now and fails
                                // (Review 3 (Neon), finding 1).
                                let key = (Table::Surfaces, self.surface_row_id(id));
                                if let Some(pending) = state.queue.get_mut(id) {
                                    pending.rows.remove(&key);
                                }
                                if let Some(flying) = state.in_flight.get_mut(id) {
                                    flying.remove(&key);
                                    if flying.is_empty() {
                                        state.in_flight.remove(id);
                                    }
                                }
                            }
                            let epoch = row.epoch;
                            if row.definition.is_none() {
                                // A tombstone, of a new document (a
                                // dismissal, a delete) or of this one (a
                                // withdrawal): no state row of ours at or
                                // below it stays (Review 3 (Neon), 6).
                                self.remove_own(state, now, id, Table::Snapshots, |e| e <= epoch)?;
                                self.remove_own(state, now, id, Table::Deltas, |e| e <= epoch)?;
                            } else if moved {
                                // A replica's newer document replaced ours:
                                // our rows of the old one go.
                                self.remove_own(state, now, id, Table::Snapshots, |e| e < epoch)?;
                                self.remove_own(state, now, id, Table::Deltas, |e| e < epoch)?;
                            }
                        }
                        Origin::Local if replicable(row, policy) => {
                            // A definition row only when the definition's
                            // key moved: a patch changes none.
                            let key_moved = before
                                .as_ref()
                                .is_none_or(|b| definition_key(b) != definition_key(row));
                            if key_moved {
                                state.adopted.remove(id);
                                let values = self.surface_values(row, now);
                                let row_id = self.surface_row_id(id);
                                Self::put(state, now, id, Table::Surfaces, row_id, values);
                                // A refused definition replaced: the state
                                // held back while it stood goes with it.
                                if row.definition.is_some()
                                    && before.as_ref().is_some_and(|before| {
                                        known_refused(state.refused_definitions.as_ref(), before)
                                    })
                                {
                                    revive.push(id.to_owned());
                                }
                            } else if row.definition.is_some() && !state.replicated.contains(id) {
                                // Held here before the policy let it go.
                                revive.push(id.to_owned());
                            }
                            if row.definition.is_some() {
                                state.replicated.insert(id.to_owned());
                            } else {
                                state.replicated.remove(id);
                            }
                            // A new document (a create, a redraw, a
                            // dismissal): our rows of any older one go.
                            if before.is_none() || moved {
                                let epoch = row.epoch;
                                self.remove_own(state, now, id, Table::Snapshots, |e| e < epoch)?;
                                self.remove_own(state, now, id, Table::Deltas, |e| e < epoch)?;
                            }
                        }
                        // An agent's surface the target may not reach:
                        // nothing of it leaves this device, and what left
                        // before is withdrawn below.
                        Origin::Local => {
                            if before
                                .as_ref()
                                .is_none_or(|b| definition_key(b) != definition_key(row))
                            {
                                state.adopted.remove(id);
                            }
                        }
                    }
                }
                Change::ReplaceState {
                    surface_id,
                    snapshot,
                    ..
                } => {
                    let Some(row) = state.known.get(surface_id).cloned() else {
                        continue;
                    };
                    if origin == Origin::Arrival || !replicable(&row, policy) {
                        continue;
                    }
                    // A refused definition's state waits for a definition
                    // the server takes (Neon round 3, finding 4).
                    if known_refused(state.refused_definitions.as_ref(), &row) {
                        continue;
                    }
                    match snapshot {
                        Some(SnapshotRow { bytes, .. }) if too_large(bytes) => {
                            tracing::warn!(
                                surface = %surface_id,
                                bytes = bytes.len(),
                                "a2ui: a snapshot past a2uiBlobMaxBytes is not replicated"
                            );
                        }
                        Some(SnapshotRow { bytes, .. }) => {
                            let values = self.snapshot_values(surface_id, row.epoch, bytes, now);
                            let row_id = self.snapshot_row_id(surface_id);
                            Self::put(state, now, surface_id, Table::Snapshots, row_id, values);
                            // The snapshot covers every delta of ours.
                            self.remove_own(state, now, surface_id, Table::Deltas, |_| true)?;
                        }
                        None => {
                            self.remove_own(state, now, surface_id, Table::Snapshots, |_| true)?;
                            self.remove_own(state, now, surface_id, Table::Deltas, |_| true)?;
                        }
                    }
                }
                Change::AppendDelta { surface_id, bytes } => {
                    let Some(row) = state.known.get(surface_id).cloned() else {
                        continue;
                    };
                    if origin == Origin::Arrival || !replicable(&row, policy) {
                        continue;
                    }
                    if known_refused(state.refused_definitions.as_ref(), &row) {
                        continue;
                    }
                    if too_large(bytes) {
                        tracing::warn!(
                            surface = %surface_id,
                            bytes = bytes.len(),
                            "a2ui: a delta past a2uiBlobMaxBytes is not replicated"
                        );
                        continue;
                    }
                    let row_id = self.delta_row_id(surface_id, row.epoch, bytes);
                    let key = (Table::Deltas, row_id.clone());
                    let waiting = state
                        .queue
                        .get(surface_id.as_str())
                        .is_some_and(|pending| matches!(pending.rows.get(&key), Some(Some(_))))
                        || state
                            .in_flight
                            .get(surface_id.as_str())
                            .is_some_and(|rows| matches!(rows.get(&key), Some(Some(_))));
                    if waiting {
                        // The same bytes again: one row, written once, with
                        // the time it was first written.
                        continue;
                    }
                    let values = self.delta_values(surface_id, row.epoch, bytes, now);
                    Self::put(state, now, surface_id, Table::Deltas, row_id, values);
                }
                Change::AppendAction { surface_id, action } => {
                    state
                        .actions
                        .entry(surface_id.clone())
                        .or_default()
                        .push((action.seq, action.action_id.clone()));
                    let Some(row) = state.known.get(surface_id).cloned() else {
                        continue;
                    };
                    if origin == Origin::Arrival
                        || !policy.sync_actions
                        || !replicable(&row, policy)
                    {
                        continue;
                    }
                    let mut values = self.base(surface_id, row.epoch);
                    let row_id = self.action_row_id(surface_id, &action.action_id);
                    values.insert("id".to_owned(), json!(row_id));
                    values.insert("action_id".to_owned(), json!(action.action_id));
                    values.insert(
                        "source_component_id".to_owned(),
                        json!(action.source_component_id),
                    );
                    values.insert("event".to_owned(), json!(action.event));
                    let context = serde_json::to_string(&action.context)
                        .map_err(|e| PortError::Storage(e.to_string()))?;
                    values.insert("context".to_owned(), json!(context));
                    values.insert("at_ms".to_owned(), json!(action.at_ms));
                    Self::put(state, now, surface_id, Table::Actions, row_id, values);
                }
                Change::DropActions {
                    surface_id,
                    through_seq,
                } => {
                    let dropped: Vec<String> = match state.actions.get_mut(surface_id) {
                        Some(log) => {
                            let (gone, kept) = log
                                .drain(..)
                                .partition::<Vec<_>, _>(|(seq, _)| seq <= through_seq);
                            *log = kept;
                            gone.into_iter().map(|(_, action_id)| action_id).collect()
                        }
                        None => Vec::new(),
                    };
                    if dropped.is_empty() {
                        continue;
                    }
                    let held: BTreeSet<String> = self
                        .own_rows(Table::Actions, surface_id)?
                        .into_iter()
                        .map(|(id, _)| id)
                        .collect();
                    for action_id in dropped {
                        let row_id = self.action_row_id(surface_id, &action_id);
                        let is_held = held.contains(&row_id);
                        Self::remove(state, now, surface_id, Table::Actions, row_id, is_held);
                    }
                }
                Change::DeleteSurface { surface_id } => {
                    state.adopted.remove(surface_id);
                    let row = state.known.remove(surface_id);
                    state.actions.remove(surface_id);
                    let replicated = state.replicated.remove(surface_id);
                    if let Some(row) = row.as_ref().filter(|row| row.definition.is_none()) {
                        // Its last row is a tombstone: one ordered below it
                        // is answered with it again.
                        state
                            .deleted
                            .insert(surface_id.clone(), (row.epoch, row.definition_rev));
                    }
                    if origin == Origin::Arrival {
                        // Dropped under a replica's tombstone (of its
                        // document or, a withdrawal's, of the same one):
                        // nothing of ours stays with it.
                        for table in [Table::Snapshots, Table::Deltas, Table::Actions] {
                            self.remove_own(state, now, surface_id, table, |_| true)?;
                        }
                        continue;
                    }
                    match row {
                        Some(row) if replicated || replicable(&row, policy) => {
                            // A tombstone (the store wrote it over a new
                            // document): every device takes it as greater
                            // than any definition of the old one.
                            self.tombstone(state, now, &row);
                            for table in [Table::Snapshots, Table::Deltas, Table::Actions] {
                                self.remove_own(state, now, surface_id, table, |_| true)?;
                            }
                        }
                        _ => {
                            // It never left this device: nor does its
                            // tombstone, at a restart either.
                            state.queue.remove(surface_id);
                            state.in_flight.remove(surface_id);
                            state.deleted.remove(surface_id);
                            unshared.push(surface_id.clone());
                        }
                    }
                }
                Change::EvictSurface { surface_id } => {
                    // From this device only: the replica keeps it, and a
                    // write of it that fails is not given back.
                    state.forget(surface_id);
                }
                // Kept states and unsent typed text are this device's alone
                // (D-125, AD-18): nothing of them is ever a row of the replica,
                // whatever the policy says.
                Change::KeepState(_)
                | Change::TakeKept { .. }
                | Change::RemoveKept { .. }
                | Change::RemoveKeptOf { .. }
                | Change::ExpireKept { .. }
                | Change::PutTyped { .. }
                | Change::DeleteTyped { .. }
                | Change::ClearSurfaceTyped { .. }
                | Change::StripTypedSecrets { .. } => {}
                Change::RemoveLeft { surface_id, .. } => state.forget(surface_id),
            }
        }
        self.sweep(state, now, policy)?;
        state.queue.retain(|_, pending| !pending.rows.is_empty());
        Ok(Queued { revive, unshared })
    }

    /// Queue a tombstone over `row`'s definition row: `row` itself when it
    /// is one (a deletion's), else the same document at `definition_rev +
    /// 1`, no definition and no title (a withdrawal's).
    fn tombstone(&self, state: &mut State, now: u64, row: &SurfaceRow) {
        let tombstone = SurfaceRow {
            definition_rev: if row.definition.is_none() {
                row.definition_rev
            } else {
                row.definition_rev.saturating_add(1)
            },
            definition: None,
            title: None,
            ..row.clone()
        };
        let values = self.surface_values(&tombstone, now);
        let row_id = self.surface_row_id(&row.surface_id);
        Self::put(state, now, &row.surface_id, Table::Surfaces, row_id, values);
    }

    /// Withdraw, once, every surface this device replicated that is no
    /// longer replicable under `policy`: what waits for its window is
    /// dropped; a definition row the replica holds gets a tombstone; this
    /// device's state and action rows of it are deleted.
    fn sweep(&self, state: &mut State, now: u64, policy: SyncPolicy) -> Result<(), PortError> {
        let mut gone = Vec::new();
        let mut withdrawn = Vec::new();
        for id in &state.replicated {
            match state.known.get(id) {
                None => gone.push(id.clone()),
                Some(row) if !replicable(row, policy) => withdrawn.push(row.clone()),
                Some(_) => {}
            }
        }
        for id in gone {
            state.replicated.remove(&id);
        }
        for row in withdrawn {
            let id = row.surface_id.as_str();
            state.replicated.remove(id);
            state.queue.remove(id);
            let row_id = self.surface_row_id(id);
            let flying = state
                .in_flight
                .get(id)
                .is_some_and(|rows| matches!(rows.get(&(Table::Surfaces, row_id)), Some(Some(_))));
            let held = flying
                || !self
                    .rows(Table::Surfaces, "id, owner_actor, surface_id", Some(id))?
                    .is_empty();
            if held {
                self.tombstone(state, now, &row);
            }
            for table in [Table::Snapshots, Table::Deltas, Table::Actions] {
                self.remove_own(state, now, id, table, |_| true)?;
            }
            tracing::info!(surface = %id, "a2ui: a surface stopped replicating and is withdrawn");
        }
        Ok(())
    }

    /// Queue what the replica lacks of what `stored` holds, as a restart
    /// finds it (rows queued before it were not kept), or as a surface that
    /// just became replicable finds it (`surface` names it): a definition
    /// it holds a lower key of or none; then, unless it holds a greater one
    /// (the next pull takes that, and this document goes), this device's
    /// own snapshot when it holds another or none, this device's own deltas
    /// it does not hold, and the deletion of this device's rows of an older
    /// document and of its deltas the own snapshot covers. Nothing that
    /// arrived from a replica is ever written as this device's (Review 2
    /// (Neon), findings 3 and 12). A surface that is not replicable but
    /// whose live document the replica holds is withdrawn.
    ///
    /// `retry` is a pull's retry of surfaces an earlier catch-up skipped
    /// (Neon round 4): it runs beside the store's writes, so each surface's
    /// row is taken only while this backend still knows it as loaded; one
    /// deleted meanwhile is dropped, one changed meanwhile is read again by
    /// the next pull.
    fn catch_up(
        &self,
        stored: &[(StoredSurface, Origins)],
        surface: Option<&str>,
        retry: bool,
    ) -> Result<(), PortError> {
        let policy = self.policy();
        let surfaces = self.rows(
            Table::Surfaces,
            "id, owner_actor, surface_id, epoch, definition_rev, title, definition, author_actor",
            surface,
        )?;
        // Per surface: the replica's key, and the epoch of a live
        // definition it holds. A row `found` refuses is as none: it never
        // holds this device's upload back, and nothing of it is parsed
        // (Review 3 (Neon), finding 2).
        let mut replica_keys: BTreeMap<String, DefinitionKey> = BTreeMap::new();
        let mut replica_live: BTreeMap<String, u64> = BTreeMap::new();
        for row in &surfaces {
            let (Some(row_id), Some(id)) = (text(row, "id"), text(row, "surface_id")) else {
                continue;
            };
            let Ok(shape) = self.definition_shape(row, &row_id, &id) else {
                continue;
            };
            if shape.definition.is_some() {
                replica_live.insert(id.clone(), shape.epoch);
            }
            let key = definition_key_of(
                shape.epoch,
                shape.definition_rev,
                shape.definition.as_deref(),
                shape.title.as_deref(),
            );
            replica_keys.insert(id, key);
        }
        let client = self.inner.source.client.as_str();
        let own = |row: &Map<String, Value>| {
            row.get("author_client").and_then(Value::as_str) == Some(client)
        };
        // This device's snapshot rows, by id, and its delta rows, per
        // surface with their epochs; every delta row id.
        let snapshots: BTreeMap<String, Option<Vec<u8>>> = self
            .rows(
                Table::Snapshots,
                "id, owner_actor, surface_id, bytes, author_client",
                surface,
            )?
            .iter()
            .filter(|row| own(row))
            .filter_map(|row| Some((text(row, "id")?, bytes_of(row))))
            .collect();
        let delta_rows = self.rows(
            Table::Deltas,
            "id, owner_actor, surface_id, epoch, author_client",
            surface,
        )?;
        let deltas: BTreeSet<String> = delta_rows
            .iter()
            .filter_map(|row| text(row, "id"))
            .collect();

        // A definition the server refused is not written again (E03-REQ-11);
        // while the journal cannot be read, no surface's rows are written
        // here at all, since any of them might be (Neon re-check, finding 1).
        let refused = self.refused_definitions();
        let now = self.inner.clock.now_ms();
        let mut state = self.state()?;
        let state = &mut *state;
        match &refused {
            Some(refused) => {
                state.refused_definitions = Some(refused.clone());
                state.journal_outage_warned = false;
            }
            None if !state.journal_outage_warned => {
                state.journal_outage_warned = true;
                tracing::warn!(
                    "a2ui: the replica's refusals cannot be read; surfaces catch up once they can"
                );
            }
            None => {}
        }
        for (surface, origins) in stored {
            let row = &surface.row;
            let id = row.surface_id.as_str();
            if surface.unreadable {
                // Nothing of it is sent: the store keeps it raw and lets go of
                // the row as it opens.
                state.catch_up_pending.remove(id);
                continue;
            }
            if retry {
                if state.deleted.contains_key(id) || !state.known.contains_key(id) {
                    // Deleted since it was read: nothing of it goes.
                    state.catch_up_pending.remove(id);
                    continue;
                }
                let same = state.known.get(id).is_some_and(|known| {
                    (known.epoch, known.definition_rev, known.revision)
                        == (row.epoch, row.definition_rev, row.revision)
                });
                if !same {
                    // Changed since it was read: the next pull reads it
                    // again (it stays pending).
                    continue;
                }
            }
            // A retry's row and actions were read beside the store's writes:
            // what this backend holds of them is already live (an action
            // emitted since moves no key the check above reads), so only a
            // load takes them from `a2ui.db` (Neon round 5).
            if !retry {
                state.known.insert(id.to_owned(), row.clone());
                state.actions.insert(
                    id.to_owned(),
                    surface
                        .actions
                        .iter()
                        .map(|action| (action.seq, action.action_id.clone()))
                        .collect(),
                );
            }
            if row.definition.is_some()
                && (replicable(row, policy) || replica_live.get(id) == Some(&row.epoch))
            {
                // Put below, or its live document is in the replica: the
                // sweep withdraws it if it may not be.
                state.replicated.insert(id.to_owned());
            }
            if origins.definition_arrived {
                state.adopted.insert(id.to_owned());
            } else {
                state.adopted.remove(id);
            }
            // Refused (or unknown): neither its definition nor its snapshot
            // and deltas go again until the definition changes (Neon
            // re-check, findings 1 and 4). Its replica rows were read above,
            // so a pending retry of it is done here, whatever comes next.
            let Some(refused) = &refused else {
                state.catch_up_pending.insert(id.to_owned());
                continue;
            };
            state.catch_up_pending.remove(id);
            if !replicable(row, policy) {
                continue;
            }
            if is_refused(refused, row) {
                continue;
            }
            let local_key = definition_key(row);
            let replica_key = replica_keys.get(id);
            // An adopted definition is another device's: never written as
            // this device's own.
            if !origins.definition_arrived && replica_key.is_none_or(|replica| *replica < local_key)
            {
                let values = self.surface_values(row, now);
                Self::put(
                    state,
                    now,
                    id,
                    Table::Surfaces,
                    self.surface_row_id(id),
                    values,
                );
            }
            if replica_key.is_some_and(|replica| *replica > local_key) {
                // A greater definition (or a tombstone) waits in the
                // replica: the next pull takes it, and this document goes.
                continue;
            }
            // Only this device's own snapshot and deltas are its to write.
            let own_snapshot = surface
                .snapshot
                .as_ref()
                .filter(|snapshot| !origins.snapshot_arrived && !too_large(&snapshot.bytes));
            let snapshot_id = self.snapshot_row_id(id);
            match (own_snapshot, snapshots.get(&snapshot_id)) {
                (Some(snapshot), held) if held != Some(&Some(snapshot.bytes.clone())) => {
                    let values = self.snapshot_values(id, row.epoch, &snapshot.bytes, now);
                    Self::put(state, now, id, Table::Snapshots, snapshot_id, values);
                }
                (None, Some(_)) if surface.snapshot.is_none() => {
                    Self::remove(state, now, id, Table::Snapshots, snapshot_id, true);
                }
                _ => {}
            }
            let local_deltas: BTreeSet<String> = surface
                .deltas
                .iter()
                .map(|delta| self.delta_row_id(id, row.epoch, delta))
                .collect();
            for held in &delta_rows {
                if !own(held) || held.get("surface_id").and_then(Value::as_str) != Some(id) {
                    continue;
                }
                let Some(row_id) = text(held, "id") else {
                    continue;
                };
                let epoch = number(held, "epoch").unwrap_or(0);
                // An older document's, or one the own snapshot covers (a
                // compaction whose deletes were lost).
                let covered =
                    own_snapshot.is_some() && epoch == row.epoch && !local_deltas.contains(&row_id);
                if epoch < row.epoch || covered {
                    Self::remove(state, now, id, Table::Deltas, row_id, true);
                }
            }
            for (i, delta) in surface.deltas.iter().enumerate() {
                // An unknown origin is taken as a replica's: never written.
                if origins.deltas_arrived.get(i).copied().unwrap_or(true) {
                    continue;
                }
                let row_id = self.delta_row_id(id, row.epoch, delta);
                if !deltas.contains(&row_id) && !too_large(delta) {
                    // Sent again with the time it was first written: the
                    // agents server refuses a changed `created_at_ms`.
                    let created = origins
                        .deltas_created_ms
                        .get(i)
                        .copied()
                        .flatten()
                        .unwrap_or(now);
                    let values = self.delta_values(id, row.epoch, delta, created);
                    Self::put(state, now, id, Table::Deltas, row_id, values);
                }
            }
        }
        self.sweep(state, now, policy)?;
        state.queue.retain(|_, pending| !pending.rows.is_empty());
        Ok(())
    }

    /// The earliest time a surface's window closes, if any rows wait.
    #[must_use]
    pub fn next_flush_ms(&self) -> Option<u64> {
        let state = self.state().ok()?;
        state
            .queue
            .values()
            .filter(|pending| !pending.rows.is_empty())
            .map(|pending| pending.first_ms.saturating_add(LIMITS.coalesce_window_ms))
            .min()
    }

    /// Write every surface whose window closed by `now_ms` into the replica,
    /// one `Replica::mutate` per surface, then ask for a round. A failed
    /// write keeps its rows for the next window. Answers the writes made.
    /// The state lock is not held while the replica takes a write (a real
    /// replica's owner thread may be in a sync round): a commit meanwhile
    /// queues its rows and sees the ones being written ([`State::in_flight`]).
    ///
    /// # Errors
    /// [`PortError::Storage`]: a write failed (the others were made).
    pub fn flush(&self, now_ms: u64) -> Result<usize, PortError> {
        self.flush_where(now_ms, false)
            .map_err(|error| replica_error(&error))
    }

    /// Write every surface's waiting rows now, whatever its window: what
    /// [`SyncularBackend::run`] does when it ends, and what a composition
    /// root that stops it otherwise calls at shutdown, so no row queued in
    /// a window is lost.
    ///
    /// # Errors
    /// [`PortError::Storage`]: a write failed (the others were made).
    pub fn flush_all(&self) -> Result<usize, PortError> {
        self.flush_where(self.inner.clock.now_ms(), true)
            .map_err(|error| replica_error(&error))
    }

    /// [`Self::flush`]; a failure answers the replica's (last) error.
    fn flush_where(&self, now_ms: u64, all: bool) -> Result<usize, ReplicaError> {
        let storage = |error: PortError| ReplicaError::Client(error.to_string());
        let _flushing =
            self.inner.flush_lock.lock().map_err(|_| {
                storage(PortError::Storage("the a2ui flush lock is poisoned".into()))
            })?;
        let policy = self.refresh();
        let due: Vec<(String, Vec<RowOp>)> = {
            let mut state = self.state().map_err(storage)?;
            let state = &mut *state;
            // What the settings no longer let travel goes before anything
            // of it is written.
            self.sweep(state, now_ms, policy).map_err(storage)?;
            state.queue.retain(|_, pending| !pending.rows.is_empty());
            let ids: Vec<String> = state
                .queue
                .iter()
                .filter(|(_, pending)| {
                    all || now_ms.saturating_sub(pending.first_ms) >= LIMITS.coalesce_window_ms
                })
                .map(|(id, _)| id.clone())
                .collect();
            let mut due = Vec::new();
            for id in ids {
                if let Some(pending) = state.queue.remove(&id) {
                    due.push((id.clone(), ops(&pending.rows)));
                    state.in_flight.insert(id, pending.rows);
                }
            }
            due
        };

        // A new definition row (or tombstone) of a surface sets aside the
        // standing refusals of its earlier ones, so a refused surface keeps
        // at most one refused commit however often it is written (Neon
        // re-check, finding 2). An unreadable journal supersedes nothing.
        let standing = self.standing_refusals().unwrap_or_default();
        let mut written = 0;
        let mut outcomes = Vec::with_capacity(due.len());
        for (surface_id, ops) in due {
            let writes_definition = ops
                .iter()
                .any(|op| op_writes_surface(op, Table::Surfaces.name()));
            let earlier: Vec<String> = if writes_definition {
                refused_commits_of(&standing, &surface_id)
            } else {
                Vec::new()
            };
            let outcome = if earlier.is_empty() {
                self.inner.source.replica.mutate(ops)
            } else {
                self.inner.source.replica.mutate_superseding(ops, earlier)
            };
            if outcome.is_ok() {
                written += 1;
            }
            outcomes.push((surface_id, outcome));
        }

        let mut failed = None;
        {
            let mut state = self.state().map_err(storage)?;
            for (surface_id, outcome) in outcomes {
                // Gone when the surface was evicted or never left this
                // device meanwhile: nothing to give back.
                let flown = state.in_flight.remove(&surface_id);
                let Err(error) = outcome else {
                    continue;
                };
                tracing::warn!(surface = %surface_id, %error, "a2ui: rows wait for the next window");
                failed = Some(error);
                let Some(flown) = flown else {
                    continue;
                };
                let pending = state.queue.entry(surface_id).or_default();
                if pending.rows.is_empty() {
                    pending.first_ms = now_ms;
                }
                for (key, values) in flown {
                    // A newer write (or delete) of the row stands; a row a
                    // replica's superseded meanwhile is no longer here
                    // (Review 3 (Neon), finding 1).
                    pending.rows.entry(key).or_insert(values);
                }
            }
            state.queue.retain(|_, pending| !pending.rows.is_empty());
        }
        if written > 0 {
            self.inner.source.replica.sync_now();
        }
        match failed {
            Some(error) => Err(error),
            None => Ok(written),
        }
    }

    /// A definition row `row_id` of `surface_id`, as both [`Self::found`]
    /// and [`Self::catch_up`] take it before anything of it is parsed or
    /// hashed: refused (with the reason) when its id is not its surface's,
    /// another actor wrote it, an epoch or `definition_rev` is missing or
    /// past [`REMOTE_MAX`], its definition passes `a2uiBatchMaxBytes` or its
    /// title `a2uiStringMaxBytes`, or it is a tombstone that keeps a title
    /// (Review 2 (Neon), findings 4 and 8; Review 3 (Neon), finding 2).
    fn definition_shape(
        &self,
        row: &Map<String, Value>,
        row_id: &str,
        surface_id: &str,
    ) -> Result<Shape, &'static str> {
        if row_id != self.surface_row_id(surface_id)
            || row.get("author_actor").and_then(Value::as_str) != Some(self.owner())
        {
            return Err(reason::DEFINITION);
        }
        let title = text(row, "title");
        let definition = json_text(row, "definition");
        if definition
            .as_ref()
            .is_some_and(|text| too_long(text, LIMITS.batch_max_bytes))
        {
            return Err(reason::BATCH_BYTES);
        }
        if title
            .as_ref()
            .is_some_and(|text| too_long(text, LIMITS.string_max_bytes))
        {
            return Err(reason::STRING_LENGTH);
        }
        if definition.is_none() && title.is_some() {
            return Err(reason::DEFINITION);
        }
        match (number(row, "epoch"), number(row, "definition_rev")) {
            (Some(epoch), Some(definition_rev))
                if epoch <= REMOTE_MAX && definition_rev <= REMOTE_MAX =>
            {
                Ok(Shape {
                    epoch,
                    definition_rev,
                    title,
                    definition,
                })
            }
            _ => Err(reason::DEFINITION),
        }
    }

    /// Every row other than this device's state rows the replica holds and
    /// `settled` does not name, read with no lock held: a definition row
    /// [`Self::definition_shape`] refuses, a state row another actor wrote
    /// or a blob whose hex alone passes `a2uiBlobMaxBytes` is refused before
    /// anything of it is parsed, hashed or decoded (Review 2 (Neon),
    /// findings 4 and 8).
    fn found(&self, settled: &BTreeSet<RowKey>) -> Result<Found, PortError> {
        let owner = self.owner();
        let client = self.inner.source.client.as_str();
        let version = |row: &Map<String, Value>| row.get("sync_version").and_then(Value::as_i64);
        let by_owner = |row: &Map<String, Value>| {
            row.get("author_actor").and_then(Value::as_str) == Some(owner)
        };
        let mut found = Found::default();
        for row in self.rows(
            Table::Surfaces,
            "id, owner_actor, surface_id, epoch, definition_rev, title, definition, \
             author_actor, author_client",
            None,
        )? {
            let (Some(id), Some(surface_id)) = (text(&row, "id"), text(&row, "surface_id")) else {
                continue;
            };
            let key = (Table::Surfaces, id, version(&row));
            found.seen.insert(key.clone());
            if settled.contains(&key) {
                continue;
            }
            let Shape {
                epoch,
                definition_rev,
                title,
                definition,
            } = match self.definition_shape(&row, &key.1, &surface_id) {
                Ok(shape) => shape,
                Err(why) => {
                    found.refused.push((key, surface_id, why));
                    continue;
                }
            };
            let order = definition_key_of(
                epoch,
                definition_rev,
                definition.as_deref(),
                title.as_deref(),
            );
            found.held.push(Held {
                key,
                surface_id,
                remote: Remote::Surface {
                    epoch,
                    definition_rev,
                    title,
                    definition,
                },
                order: Some(order),
                own: row.get("author_client").and_then(Value::as_str) == Some(client),
            });
        }
        for table in [Table::Snapshots, Table::Deltas] {
            for row in self.rows(
                table,
                "id, owner_actor, surface_id, epoch, bytes, author_actor, author_client",
                None,
            )? {
                if row.get("author_client").and_then(Value::as_str) == Some(client) {
                    continue;
                }
                let (Some(id), Some(surface_id)) = (text(&row, "id"), text(&row, "surface_id"))
                else {
                    continue;
                };
                let key = (table, id, version(&row));
                found.seen.insert(key.clone());
                if settled.contains(&key) {
                    continue;
                }
                if !by_owner(&row) {
                    found.refused.push((key, surface_id, reason::DEFINITION));
                    continue;
                }
                if hex_of(&row).is_some_and(hex_too_large) {
                    // Refused undecoded: its hex alone passes the bound.
                    found.refused.push((key, surface_id, reason::BLOB_BYTES));
                    continue;
                }
                let (Some(epoch), Some(bytes)) = (number(&row, "epoch"), bytes_of(&row)) else {
                    found.refused.push((key, surface_id, reason::CODEC));
                    continue;
                };
                found.held.push(Held {
                    key,
                    surface_id,
                    remote: Remote::State { epoch, bytes },
                    order: None,
                    own: false,
                });
            }
        }
        Ok(found)
    }

    /// Hand the store what the replica holds that it has not taken:
    /// definitions greater than this device's first, then other devices'
    /// snapshots and deltas, the ones that wait for a dependency again for
    /// as long as a pass takes one. A definition the replica holds lower
    /// than this device's replicable one is written again, as is the
    /// tombstone of a surface deleted here over a lower one; one this
    /// device wrote is never taken back over a surface it holds (its own
    /// tombstone of a withdrawn surface above all). A surface that stopped
    /// being replicable is withdrawn first. The device's settings are read
    /// first; the replica is read and its rows checked with no lock held,
    /// and the callback runs with no lock of this backend held.
    ///
    /// # Errors
    /// [`PortError::Storage`]: the replica could not be read.
    pub fn pull(&self) -> Result<(), PortError> {
        let journal_read = self.log_refusals();
        self.retry_catch_up()?;
        let callback = match self.inner.callback.lock() {
            Ok(callback) => callback.clone(),
            Err(_) => {
                return Err(PortError::Storage(
                    "the a2ui callback is poisoned".to_owned(),
                ))
            }
        };
        let Some(callback) = callback else {
            return Ok(());
        };
        let policy = self.refresh();
        let settled = self.state()?.settled.clone();
        let found = self.found(&settled)?;
        let now = self.inner.clock.now_ms();
        let (surfaces, mut states) = {
            let mut state = self.state()?;
            let state = &mut *state;
            self.sweep(state, now, policy)?;
            for (key, surface_id, why) in found.refused {
                if state.settled.insert(key) {
                    tracing::warn!(
                        surface = %shown(&surface_id),
                        reason = why,
                        "a2ui: a remote row was refused"
                    );
                }
            }
            let mut surfaces = Vec::new();
            let mut states = Vec::new();
            for held in found.held {
                if state.settled.contains(&held.key) {
                    continue;
                }
                let Some(remote) = held.order else {
                    states.push(held);
                    continue;
                };
                let deleted = state
                    .deleted
                    .get(&held.surface_id)
                    .map(|&(epoch, rev)| (epoch, rev, definition_key_of(epoch, rev, None, None)));
                match state.known.get(&held.surface_id).cloned() {
                    Some(local) if remote <= definition_key(&local) => {
                        if remote < definition_key(&local)
                            && replicable(&local, policy)
                            && !state.adopted.contains(&held.surface_id)
                        {
                            let refused = if journal_read {
                                state.refused_definitions.as_ref()
                            } else {
                                None
                            };
                            let Some(refused) = refused else {
                                // Unknown whether ours was refused: neither
                                // written again nor settled; the next pull
                                // that reads the journal decides.
                                continue;
                            };
                            if is_refused(refused, &local) {
                                state.settled.insert(held.key);
                                continue;
                            }
                            let values = self.surface_values(&local, now);
                            let row_id = self.surface_row_id(&local.surface_id);
                            Self::put(
                                state,
                                now,
                                &local.surface_id,
                                Table::Surfaces,
                                row_id,
                                values,
                            );
                        }
                        state.settled.insert(held.key);
                    }
                    Some(_) if held.own => {
                        state.settled.insert(held.key);
                    }
                    None if deleted.is_some_and(|(_, _, tombstone)| remote <= tombstone) => {
                        if let Some((epoch, rev, tombstone)) = deleted {
                            if remote < tombstone {
                                // Deleted here: the domain takes the
                                // tombstone again over what was written of
                                // the old document.
                                let values =
                                    self.tombstone_values(&held.surface_id, epoch, rev, now);
                                let row_id = self.surface_row_id(&held.surface_id);
                                Self::put(
                                    state,
                                    now,
                                    &held.surface_id,
                                    Table::Surfaces,
                                    row_id,
                                    values,
                                );
                            }
                        }
                        state.settled.insert(held.key);
                    }
                    _ => surfaces.push(held),
                }
            }
            // Settled rows the replica no longer holds at that version.
            state.settled.retain(|key| found.seen.contains(key));
            (surfaces, states)
        };

        let mut settle = Vec::new();
        for held in surfaces {
            let receipt = callback(Arrival {
                surface_id: held.surface_id,
                remote: held.remote,
            });
            if receipt != Receipt::Deferred {
                settle.push(held.key);
            }
        }
        loop {
            let mut progress = false;
            let mut waiting = Vec::new();
            for held in states {
                let receipt = callback(Arrival {
                    surface_id: held.surface_id.clone(),
                    remote: held.remote.clone(),
                });
                match receipt {
                    Receipt::Applied => {
                        progress = true;
                        settle.push(held.key);
                    }
                    Receipt::Refused => settle.push(held.key),
                    Receipt::Deferred => waiting.push(held),
                }
            }
            states = waiting;
            if !progress || states.is_empty() {
                break;
            }
        }
        self.state()?.settled.extend(settle);
        self.inner.wake.notify_one();
        Ok(())
    }

    /// Catch up the surfaces a catch-up skipped while the journal could
    /// not be read, once it can (Neon round 3, finding 2).
    fn retry_catch_up(&self) -> Result<(), PortError> {
        let pending: Vec<String> = {
            let state = self.state()?;
            if state.refused_definitions.is_none() || state.catch_up_pending.is_empty() {
                return Ok(());
            }
            state.catch_up_pending.iter().cloned().collect()
        };
        let mut stored = Vec::with_capacity(pending.len());
        let mut gone = Vec::new();
        for surface_id in &pending {
            match self.inner.local.surface(surface_id)? {
                Some(surface) => {
                    let origins = self.inner.local.origins(surface_id)?;
                    stored.push((surface, origins));
                }
                None => gone.push(surface_id),
            }
        }
        if !gone.is_empty() {
            let mut state = self.state()?;
            for surface_id in gone {
                state.catch_up_pending.remove(surface_id);
            }
        }
        // Each surface leaves the pending set only once its replica rows
        // were read: a failed read keeps it for the next pull (Neon round 4).
        if !stored.is_empty() {
            self.catch_up(&stored, None, true)?;
        }
        Ok(())
    }

    /// The standing refusals of commits this device wrote to
    /// `a2ui_surfaces`, as the replica's outcome journal keeps them; `None`
    /// when it cannot be read, which a caller never reads as "none": it
    /// keeps what it knew and writes nothing it might have refused.
    fn standing_refusals(&self) -> Option<Vec<RefusedCommit>> {
        match self
            .inner
            .source
            .replica
            .refused_commits(Table::Surfaces.name())
        {
            Ok(refused) => Some(refused),
            Err(error) => {
                tracing::debug!(%error, "a2ui: the replica's refusals were not read");
                None
            }
        }
    }

    /// The definitions the server refused while its refusal stands
    /// (E03-REQ-11): `(surface_id, epoch, definition_rev)` of each refused
    /// commit's `a2ui_surfaces` row; `None` when the journal cannot be read.
    fn refused_definitions(&self) -> Option<BTreeSet<Refused>> {
        self.standing_refusals()
            .map(|refused| refused_definitions(&refused))
    }

    /// Log, once each, the standing refusals of commits this device wrote to
    /// `a2ui_surfaces` (E03-REQ-11): an older keeper-hq refuses a graph
    /// definition, and the surface stays here. Only the surface id (when
    /// well formed) and the rejection code are logged; which refusals were
    /// logged is kept in `a2ui.db`, so a restart does not log one again,
    /// and a refusal no longer standing is forgotten. The refused
    /// definitions are kept too: pull and catch-up never write one again
    /// until the surface's definition changes. Nothing of the store changes.
    ///
    /// Answers whether the journal was read: a pull that could not read it
    /// neither writes a lower remote's surface again nor settles it, while
    /// the last known refusals still hold back what they name (Neon round
    /// 4, finding 3).
    fn log_refusals(&self) -> bool {
        let table = Table::Surfaces.name();
        // A journal that cannot be read changes nothing: neither what is
        // known refused nor what was logged (Neon re-check, finding 1).
        let Some(refused) = self.standing_refusals() else {
            if let Ok(mut state) = self.state() {
                if !state.journal_outage_warned {
                    state.journal_outage_warned = true;
                    tracing::warn!(
                        "a2ui: the replica's refusals cannot be read; surfaces catch up once they can"
                    );
                }
            }
            return false;
        };
        let Ok(mut state) = self.state() else {
            return false;
        };
        state.refused_definitions = Some(refused_definitions(&refused));
        state.journal_outage_warned = false;
        let mut logged = match state.refusals_logged.take() {
            Some(logged) => logged,
            None => match self.inner.local.logged_refusals() {
                Ok(logged) => logged,
                Err(error) => {
                    // Unknown: log nothing now rather than everything again.
                    tracing::debug!(%error, "a2ui: the logged refusals were not read");
                    return true;
                }
            },
        };
        let standing: BTreeSet<&str> = refused.iter().map(|c| c.commit_id.as_str()).collect();
        let gone: Vec<String> = logged
            .iter()
            .filter(|id| !standing.contains(id.as_str()))
            .cloned()
            .collect();
        let mut added = Vec::new();
        for commit in &refused {
            if logged.contains(&commit.commit_id) {
                continue;
            }
            added.push(commit.commit_id.clone());
            let surfaces: Vec<&str> = commit
                .rows
                .iter()
                .filter(|(row_table, _)| row_table == table)
                .filter_map(|(_, values)| values.get("surface_id").and_then(Value::as_str))
                .collect();
            if surfaces.is_empty() {
                tracing::warn!(
                    code = shown_code(&commit.rejection.code),
                    "a2ui: the server refused a surface; it stays on this device"
                );
            }
            for surface_id in surfaces {
                tracing::warn!(
                    surface = %shown(surface_id),
                    code = shown_code(&commit.rejection.code),
                    "a2ui: the server refused a surface; it stays on this device"
                );
            }
        }
        if !gone.is_empty() || !added.is_empty() {
            // Only the rows that changed: what stopped standing goes, what
            // was logged now is added.
            match self.inner.local.change_logged_refusals(&gone, &added) {
                Ok(()) => {
                    for id in &gone {
                        logged.remove(id);
                    }
                    logged.extend(added);
                }
                Err(error) => {
                    // Kept in memory: this process logs it once all the same.
                    tracing::debug!(%error, "a2ui: the logged refusals were not kept");
                    for id in &gone {
                        logged.remove(id);
                    }
                    logged.extend(added);
                }
            }
        }
        state.refusals_logged = Some(logged);
        true
    }

    /// Test seam: `surface_id` as `a2ui.db` holds it now, as a pull's retry
    /// reads it before it takes the state lock.
    #[cfg(test)]
    pub(crate) fn stored(&self, surface_id: &str) -> Result<Option<StoredSurface>, PortError> {
        self.inner.local.surface(surface_id)
    }

    /// Test seam: the action ids this backend holds of `surface_id`.
    #[cfg(test)]
    pub(crate) fn action_ids(&self, surface_id: &str) -> Result<Vec<String>, PortError> {
        Ok(self
            .state()?
            .actions
            .get(surface_id)
            .map(|actions| actions.iter().map(|(_, id)| id.clone()).collect())
            .unwrap_or_default())
    }

    /// Test seam: a pull's retry of catch-up with `stored` read earlier, as
    /// when the store wrote the surface between the read and the write.
    #[cfg(test)]
    pub(crate) fn retry_with(&self, stored: StoredSurface) -> Result<(), PortError> {
        let origins = self.inner.local.origins(&stored.row.surface_id)?;
        self.catch_up(&[(stored, origins)], None, true)
    }

    /// Follow the replica until its state stream ends or it is closed: pull
    /// whenever it moves, write each surface's rows when its window closes,
    /// and, as it ends, every row still waiting
    /// ([`SyncularBackend::flush_all`]). The composition root spawns it; at
    /// shutdown it calls `flush_all` before it closes the replica (a closed
    /// replica takes no more writes: what it refuses waits for the next
    /// start's catch-up), then lets this end.
    pub async fn run(self) {
        self.follow().await;
        let flushed = self.clone();
        let ended = tokio::task::spawn_blocking(move || {
            match flushed.flush_where(flushed.inner.clock.now_ms(), true) {
                Ok(_) => {}
                Err(ReplicaError::Closed) => {
                    tracing::info!("a2ui: the replica closed first; rows wait for the next start");
                }
                Err(error) => {
                    tracing::warn!(%error, "a2ui: rows were not written as the sync ended");
                }
            }
        })
        .await;
        if ended.is_err() {
            tracing::warn!("a2ui: the last write did not run");
        }
    }

    /// [`SyncularBackend::run`]'s loop, until the replica's stream ends or
    /// the replica says it is closed, whether it closed before the loop
    /// began to follow it or after (Review 2 (Neon), finding 5).
    async fn follow(&self) {
        let mut moves = self.inner.source.replica.watch();
        let closed = |moves: &mut tokio::sync::watch::Receiver<keeper_ports::ReplicaState>| {
            moves.borrow_and_update().link == LinkState::Closed
        };
        if closed(&mut moves) {
            return;
        }
        let pulled = self.clone();
        if tokio::task::spawn_blocking(move || pulled.pull_logged())
            .await
            .is_err()
        {
            return;
        }
        loop {
            if closed(&mut moves) {
                break;
            }
            let wait = self
                .next_flush_ms()
                .map(|at| Duration::from_millis(at.saturating_sub(self.inner.clock.now_ms())));
            tokio::select! {
                changed = moves.changed() => {
                    if changed.is_err() || moves.borrow().link == LinkState::Closed {
                        break;
                    }
                    let pulled = self.clone();
                    if tokio::task::spawn_blocking(move || pulled.pull_logged()).await.is_err() {
                        break;
                    }
                }
                () = self.inner.wake.notified() => {}
                () = sleep(wait) => {
                    let flushed = self.clone();
                    let now = self.inner.clock.now_ms();
                    if tokio::task::spawn_blocking(move || flushed.flush_logged(now)).await.is_err() {
                        break;
                    }
                }
            }
        }
    }

    fn pull_logged(&self) {
        if let Err(error) = self.pull() {
            tracing::warn!(%error, "a2ui: the replica was not read");
        }
    }

    fn flush_logged(&self, now_ms: u64) {
        if let Err(error) = self.flush(now_ms) {
            tracing::warn!(%error, "a2ui: rows were not written");
        }
    }
}

/// Sleep for `wait`, or forever when nothing waits.
async fn sleep(wait: Option<Duration>) {
    match wait {
        Some(wait) => tokio::time::sleep(wait).await,
        None => std::future::pending().await,
    }
}

impl StateBackend for SyncularBackend {
    fn peer_id(&self) -> Result<PeerId, PortError> {
        self.inner.local.peer_id()
    }

    /// Every surface `a2ui.db` holds; what the replica lacks of them is
    /// queued, and the tombstones of the surfaces deleted here are known
    /// again. Called by `Store::open` before [`SyncularBackend::run`] or a
    /// flush writes anything (`compose` spawns neither first): the rows the
    /// store refuses as it opens are evicted by one commit that drops what
    /// this queued for them, so none of them is written.
    fn load(&self) -> Result<Vec<StoredSurface>, PortError> {
        let stored = self.inner.local.load()?;
        let with_origins = stored
            .iter()
            .map(|surface| {
                self.inner
                    .local
                    .origins(&surface.row.surface_id)
                    .map(|origins| (surface.clone(), origins))
            })
            .collect::<Result<Vec<_>, _>>()?;
        {
            let held: BTreeSet<&str> = stored.iter().map(|s| s.row.surface_id.as_str()).collect();
            let mut state = self.state()?;
            for (id, floor) in self.inner.local.floors()? {
                if let Some(rev) = floor.tombstone_rev.filter(|_| !held.contains(id.as_str())) {
                    state.deleted.insert(id, (floor.epoch, rev));
                }
            }
        }
        self.catch_up(&with_origins, None, false)?;
        self.inner.wake.notify_one();
        Ok(stored)
    }

    fn surface(&self, surface_id: &str) -> Result<Option<StoredSurface>, PortError> {
        self.inner.local.surface(surface_id)
    }

    fn floors(&self) -> Result<Floors, PortError> {
        self.inner.local.floors()
    }

    fn kept(&self, now_ms: u64, owner: &TypedOwner) -> Result<Vec<KeptRow>, PortError> {
        self.inner.local.kept(now_ms, owner)
    }

    fn kept_whole(
        &self,
        kept_id: &str,
        now_ms: u64,
        owner: &TypedOwner,
    ) -> Result<Option<KeptWhole>, PortError> {
        self.inner.local.kept_whole(kept_id, now_ms, owner)
    }

    fn typed_get(&self, surface_id: &str, owner: &TypedOwner) -> Result<Option<String>, PortError> {
        self.inner.local.typed_get(surface_id, owner)
    }

    fn surface_typed_raw(&self, surface_id: &str) -> Result<Vec<Option<String>>, PortError> {
        self.inner.local.surface_typed_raw(surface_id)
    }

    fn typed_dropped(&self, owner: &TypedOwner) -> Result<u64, PortError> {
        self.inner.local.typed_dropped(owner)
    }

    fn remove_kept(&self, kept_id: &str, owner: &TypedOwner) -> Result<u64, PortError> {
        self.inner.local.remove_kept(kept_id, owner)
    }

    fn remove_kept_guarded(
        &self,
        kept_id: &str,
        owner: &TypedOwner,
        guard: &dyn Fn() -> Result<(), PortError>,
    ) -> Result<u64, PortError> {
        self.inner.local.remove_kept_guarded(kept_id, owner, guard)
    }

    fn remove_kept_of(&self, panel_id: &str, owner: &TypedOwner) -> Result<u64, PortError> {
        self.inner.local.remove_kept_of(panel_id, owner)
    }

    fn remove_kept_of_guarded(
        &self,
        panel_id: &str,
        owner: &TypedOwner,
        guard: &dyn Fn() -> Result<(), PortError>,
    ) -> Result<u64, PortError> {
        self.inner
            .local
            .remove_kept_of_guarded(panel_id, owner, guard)
    }

    fn wipe(&self, now_ms: u64) -> Result<(), PortError> {
        self.inner.local.wipe(now_ms)
    }

    /// Nothing of a row the store left where it lies is sent, not now and not by
    /// a later catch-up.
    fn set_aside(&self, surface_ids: &[String]) {
        match self.state() {
            Ok(mut state) => {
                for surface_id in surface_ids {
                    state.forget(surface_id);
                    state.catch_up_pending.remove(surface_id);
                }
            }
            Err(error) => tracing::warn!(%error, "a2ui: rows left behind were not forgotten"),
        }
    }

    /// `a2ui.db` first; then the rows the change means are queued.
    fn commit(&self, changes: &[Change]) -> Result<(), PortError> {
        let now = self.inner.clock.now_ms();
        self.inner.local.commit_at(changes, now)?;
        self.queue_logged(changes, Origin::Local, now);
        Ok(())
    }

    /// `a2ui.db` first, guarded inside `BEGIN IMMEDIATE` right before commit;
    /// rows are queued only after the guarded commit succeeds.
    fn commit_guarded(
        &self,
        changes: &[Change],
        guard: &dyn Fn() -> Result<(), PortError>,
    ) -> Result<(), PortError> {
        let now = self.inner.clock.now_ms();
        self.inner.local.commit_at_guarded(changes, now, guard)?;
        self.queue_logged(changes, Origin::Local, now);
        Ok(())
    }

    /// `a2ui.db` first, its blobs marked as a replica's; only deletions of
    /// this device's rows of an older document are queued.
    fn commit_arrival(&self, changes: &[Change]) -> Result<(), PortError> {
        self.inner.local.commit_arrival(changes)?;
        self.queue_logged(changes, Origin::Arrival, self.inner.clock.now_ms());
        Ok(())
    }

    fn on_remote(&self, callback: RemoteCallback) {
        match self.inner.callback.lock() {
            Ok(mut slot) => *slot = Some(callback),
            Err(_) => tracing::warn!("a2ui: the callback slot is poisoned; arrivals wait"),
        }
    }
}

impl SyncularBackend {
    /// The change is durable in `a2ui.db`: a failure to queue its rows is
    /// logged, never answered as the commit's failure.
    fn queue_logged(&self, changes: &[Change], origin: Origin, now: u64) {
        if let Err(error) = self.queue(changes, origin, now) {
            tracing::warn!(%error, "a2ui: a change was not queued for the replica");
        }
        self.inner.wake.notify_one();
    }
}
