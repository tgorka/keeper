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
//! device's `a2ui.sync_actions` is on. Both are read again at every
//! decision ([`PolicyFn`]): a surface that stops being replicable (an
//! agent's write to a person's surface, or the target leaving the reach
//! list) is withdrawn from the domain once, by a tombstone over its
//! definition row and the deletion of this device's state and action rows.
//! A draft is never a row (INV-5): only definitions and state blobs travel.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use keeper_a2ui_api::{
    reason, Arrival, Change, Floors, PeerId, PortError, Receipt, Remote, RemoteCallback,
    SnapshotRow, StateBackend, StoredSurface, SurfaceRow, LIMITS,
};
use keeper_ports::{LinkState, ReplicaError, RowOp, Source, Unit};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use tokio::sync::Notify;

use crate::clock::Clock;
use crate::sqlite::LocalSqliteBackend;
use crate::store::{definition_key, definition_key_of, DefinitionKey};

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

/// One surface's rows waiting for its window: per row, the last write
/// (`None` deletes it).
#[derive(Debug, Default)]
struct Pending {
    first_ms: u64,
    rows: BTreeMap<(Table, String), Option<Map<String, Value>>>,
}

impl Pending {
    fn ops(&self) -> Vec<RowOp> {
        self.rows
            .iter()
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
    key: (Table, String, Option<i64>),
    surface_id: String,
    remote: Remote,
    /// This device wrote it.
    own: bool,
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
    settled: BTreeSet<(Table, String, Option<i64>)>,
    /// The live surfaces whose definition row this device put in the
    /// replica or adopted from it: the ones it withdraws once they stop
    /// being replicable.
    replicated: BTreeSet<String>,
}

struct Inner {
    local: LocalSqliteBackend,
    source: Source,
    policy: PolicyFn,
    clock: Arc<dyn Clock>,
    /// Held for a whole [`SyncularBackend::flush`], so a commit's rows are
    /// queued either before a write takes them or after it.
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
        Ok(Self {
            inner: Arc::new(Inner {
                local,
                source,
                policy,
                clock,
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

    /// The policy as the device's settings stand now.
    fn policy(&self) -> SyncPolicy {
        (self.inner.policy)()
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
    /// forgotten; a row the replica holds is deleted.
    fn remove(state: &mut State, now: u64, surface_id: &str, table: Table, id: String, held: bool) {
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
    /// picks by epoch, and forget queued writes of that table it picks.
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
    fn queue(&self, changes: &[Change], origin: Origin) -> Result<(), PortError> {
        let revive = {
            let mut state = self.state()?;
            self.queue_in(&mut state, changes, origin)?
        };
        for surface_id in revive {
            if let Some(stored) = self.inner.local.surface(&surface_id)? {
                self.catch_up(std::slice::from_ref(&stored), Some(&surface_id))?;
            }
        }
        Ok(())
    }

    /// [`Self::queue`] under the state lock: answers the live surfaces that
    /// were not replicated and now are, whose document the replica lacks.
    fn queue_in(
        &self,
        state: &mut State,
        changes: &[Change],
        origin: Origin,
    ) -> Result<Vec<String>, PortError> {
        let now = self.inner.clock.now_ms();
        let policy = self.policy();
        let mut revive = Vec::new();
        for change in changes {
            match change {
                Change::PutSurface(row) => {
                    let id = row.surface_id.as_str();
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
                            if moved {
                                // A replica's newer document replaced ours:
                                // our rows of the old one go.
                                let epoch = row.epoch;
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
                                let values = self.surface_values(row, now);
                                let row_id = self.surface_row_id(id);
                                Self::put(state, now, id, Table::Surfaces, row_id, values);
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
                        Origin::Local => {}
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
                    if too_large(bytes) {
                        tracing::warn!(
                            surface = %surface_id,
                            bytes = bytes.len(),
                            "a2ui: a delta past a2uiBlobMaxBytes is not replicated"
                        );
                        continue;
                    }
                    let values = self.delta_values(surface_id, row.epoch, bytes, now);
                    let row_id = self.delta_row_id(surface_id, row.epoch, bytes);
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
                    let row = state.known.remove(surface_id);
                    state.actions.remove(surface_id);
                    let replicated = state.replicated.remove(surface_id);
                    if origin == Origin::Arrival {
                        continue;
                    }
                    match row {
                        Some(row) if replicated || replicable(&row, policy) => {
                            // A tombstone over the same document: every
                            // device takes it as greater than the definition.
                            self.tombstone(state, now, &row);
                            for table in [Table::Snapshots, Table::Deltas, Table::Actions] {
                                self.remove_own(state, now, surface_id, table, |_| true)?;
                            }
                        }
                        _ => {
                            state.queue.remove(surface_id);
                        }
                    }
                }
                Change::EvictSurface { surface_id } => {
                    // From this device only: the replica keeps it.
                    state.known.remove(surface_id);
                    state.actions.remove(surface_id);
                    state.queue.remove(surface_id);
                    state.replicated.remove(surface_id);
                }
            }
        }
        self.sweep(state, now, policy)?;
        state.queue.retain(|_, pending| !pending.rows.is_empty());
        Ok(revive)
    }

    /// Queue a tombstone over `row`'s definition row: the same document,
    /// `definition_rev + 1`, no definition and no title.
    fn tombstone(&self, state: &mut State, now: u64, row: &SurfaceRow) {
        let tombstone = SurfaceRow {
            definition_rev: row.definition_rev + 1,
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
            let held = !self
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
    /// it holds a lower key of or none, this device's snapshot when it holds
    /// another or none, the deltas it does not hold, and the deletion of
    /// this device's rows of an older document. A surface that is not
    /// replicable but whose live document the replica holds is withdrawn.
    fn catch_up(&self, stored: &[StoredSurface], surface: Option<&str>) -> Result<(), PortError> {
        let policy = self.policy();
        let surfaces = self.rows(
            Table::Surfaces,
            "id, owner_actor, surface_id, epoch, definition_rev, title, definition",
            surface,
        )?;
        // Per surface: the replica's key, and the epoch of a live
        // definition it holds.
        let mut replica_keys: BTreeMap<String, DefinitionKey> = BTreeMap::new();
        let mut replica_live: BTreeMap<String, u64> = BTreeMap::new();
        for row in &surfaces {
            let (Some(id), Some(epoch), Some(definition_rev)) = (
                text(row, "surface_id"),
                number(row, "epoch"),
                number(row, "definition_rev"),
            ) else {
                continue;
            };
            let definition = json_text(row, "definition");
            if definition.is_some() {
                replica_live.insert(id.clone(), epoch);
            }
            let key = definition_key_of(
                epoch,
                definition_rev,
                definition.as_deref(),
                row.get("title").and_then(Value::as_str),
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

        let now = self.inner.clock.now_ms();
        let mut state = self.state()?;
        let state = &mut *state;
        for surface in stored {
            let row = &surface.row;
            let id = row.surface_id.as_str();
            state.known.insert(id.to_owned(), row.clone());
            state.actions.insert(
                id.to_owned(),
                surface
                    .actions
                    .iter()
                    .map(|action| (action.seq, action.action_id.clone()))
                    .collect(),
            );
            if row.definition.is_some()
                && (replicable(row, policy) || replica_live.get(id) == Some(&row.epoch))
            {
                // Put below, or its live document is in the replica: the
                // sweep withdraws it if it may not be.
                state.replicated.insert(id.to_owned());
            }
            if !replicable(row, policy) {
                continue;
            }
            if replica_keys
                .get(id)
                .is_none_or(|replica| *replica < definition_key(row))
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
            let snapshot_id = self.snapshot_row_id(id);
            match (&surface.snapshot, snapshots.get(&snapshot_id)) {
                (Some(snapshot), held) if held != Some(&Some(snapshot.bytes.clone())) => {
                    if !too_large(&snapshot.bytes) {
                        let values = self.snapshot_values(id, row.epoch, &snapshot.bytes, now);
                        Self::put(state, now, id, Table::Snapshots, snapshot_id, values);
                    }
                }
                (None, Some(_)) => {
                    Self::remove(state, now, id, Table::Snapshots, snapshot_id, true)
                }
                _ => {}
            }
            for held in &delta_rows {
                if own(held)
                    && held.get("surface_id").and_then(Value::as_str) == Some(id)
                    && number(held, "epoch").unwrap_or(0) < row.epoch
                {
                    if let Some(row_id) = text(held, "id") {
                        Self::remove(state, now, id, Table::Deltas, row_id, true);
                    }
                }
            }
            for delta in &surface.deltas {
                let row_id = self.delta_row_id(id, row.epoch, delta);
                if !deltas.contains(&row_id) && !too_large(delta) {
                    let values = self.delta_values(id, row.epoch, delta, now);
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
    /// The state lock is held throughout, so no commit's rows are queued
    /// while a write has taken that surface's.
    ///
    /// # Errors
    /// [`PortError::Storage`]: a write failed (the others were made).
    pub fn flush(&self, now_ms: u64) -> Result<usize, PortError> {
        self.flush_where(now_ms, false)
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
    }

    fn flush_where(&self, now_ms: u64, all: bool) -> Result<usize, PortError> {
        let mut written = 0;
        let mut failed = None;
        {
            let mut state = self.state()?;
            let due: Vec<String> = state
                .queue
                .iter()
                .filter(|(_, pending)| {
                    !pending.rows.is_empty()
                        && (all
                            || now_ms.saturating_sub(pending.first_ms) >= LIMITS.coalesce_window_ms)
                })
                .map(|(id, _)| id.clone())
                .collect();
            for surface_id in due {
                let Some(pending) = state.queue.remove(&surface_id) else {
                    continue;
                };
                match self.inner.source.replica.mutate(pending.ops()) {
                    Ok(_) => written += 1,
                    Err(error) => {
                        tracing::warn!(surface = %surface_id, %error, "a2ui: rows wait for the next window");
                        failed = Some(replica_error(&error));
                        // Nothing was queued meanwhile: the lock is held.
                        state.queue.insert(
                            surface_id,
                            Pending {
                                first_ms: now_ms,
                                rows: pending.rows,
                            },
                        );
                    }
                }
            }
        }
        if written > 0 {
            self.inner.source.replica.sync_now();
        }
        match failed {
            Some(error) => Err(error),
            None => Ok(written),
        }
    }

    /// Every row other than this device's state rows the replica holds and
    /// the store has not settled; `seen` gains every such row's key,
    /// settled or not.
    fn held(
        &self,
        state: &mut State,
        seen: &mut BTreeSet<(Table, String, Option<i64>)>,
    ) -> Result<Vec<Held>, PortError> {
        let client = self.inner.source.client.as_str();
        let version = |row: &Map<String, Value>| row.get("sync_version").and_then(Value::as_i64);
        let mut held = Vec::new();
        for row in self.rows(
            Table::Surfaces,
            "id, owner_actor, surface_id, epoch, definition_rev, title, definition, author_client",
            None,
        )? {
            let (Some(id), Some(surface_id)) = (text(&row, "id"), text(&row, "surface_id")) else {
                continue;
            };
            let key = (Table::Surfaces, id, version(&row));
            seen.insert(key.clone());
            if state.settled.contains(&key) {
                continue;
            }
            let (Some(epoch), Some(definition_rev)) =
                (number(&row, "epoch"), number(&row, "definition_rev"))
            else {
                tracing::warn!(
                    surface = %surface_id,
                    reason = reason::DEFINITION,
                    "a2ui: a remote row was refused"
                );
                state.settled.insert(key);
                continue;
            };
            let remote = Remote::Surface {
                epoch,
                definition_rev,
                title: text(&row, "title"),
                definition: json_text(&row, "definition"),
            };
            held.push(Held {
                key,
                surface_id,
                remote,
                own: row.get("author_client").and_then(Value::as_str) == Some(client),
            });
        }
        for table in [Table::Snapshots, Table::Deltas] {
            for row in self.rows(
                table,
                "id, owner_actor, surface_id, epoch, bytes, author_client",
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
                seen.insert(key.clone());
                if state.settled.contains(&key) {
                    continue;
                }
                if hex_of(&row).is_some_and(hex_too_large) {
                    // Refused undecoded: its hex alone passes the bound.
                    tracing::warn!(
                        surface = %surface_id,
                        reason = reason::BLOB_BYTES,
                        "a2ui: a remote row was refused"
                    );
                    state.settled.insert(key);
                    continue;
                }
                let (Some(epoch), Some(bytes)) = (number(&row, "epoch"), bytes_of(&row)) else {
                    tracing::warn!(
                        surface = %surface_id,
                        reason = reason::CODEC,
                        "a2ui: a remote row was refused"
                    );
                    state.settled.insert(key);
                    continue;
                };
                held.push(Held {
                    key,
                    surface_id,
                    remote: Remote::State { epoch, bytes },
                    own: false,
                });
            }
        }
        Ok(held)
    }

    /// Hand the store what the replica holds that it has not taken:
    /// definitions greater than this device's first, then other devices'
    /// snapshots and deltas, the ones that wait for a dependency again for
    /// as long as a pass takes one. A definition the replica holds lower
    /// than this device's replicable one is written again; one this device
    /// wrote is never taken back over a surface it holds (its own
    /// tombstone of a withdrawn surface above all). A surface that stopped
    /// being replicable is withdrawn first. The callback runs with no lock
    /// of this backend held.
    ///
    /// # Errors
    /// [`PortError::Storage`]: the replica could not be read.
    pub fn pull(&self) -> Result<(), PortError> {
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
        let now = self.inner.clock.now_ms();
        let policy = self.policy();
        let (surfaces, mut states) = {
            let mut state = self.state()?;
            let state = &mut *state;
            self.sweep(state, now, policy)?;
            let mut surfaces = Vec::new();
            let mut states = Vec::new();
            let mut seen = BTreeSet::new();
            for held in self.held(state, &mut seen)? {
                match &held.remote {
                    Remote::Surface {
                        epoch,
                        definition_rev,
                        title,
                        definition,
                    } => {
                        let remote = definition_key_of(
                            *epoch,
                            *definition_rev,
                            definition.as_deref(),
                            title.as_deref(),
                        );
                        match state.known.get(&held.surface_id).cloned() {
                            Some(local) if remote <= definition_key(&local) => {
                                if remote < definition_key(&local) && replicable(&local, policy) {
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
                            _ => surfaces.push(held),
                        }
                    }
                    Remote::State { .. } => states.push(held),
                }
            }
            // Settled rows the replica no longer holds at that version.
            state.settled.retain(|key| seen.contains(key));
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

    /// Follow the replica until its state stream ends or it is closed: pull
    /// whenever it moves, write each surface's rows when its window closes,
    /// and, as it ends, every row still waiting
    /// ([`SyncularBackend::flush_all`]). The composition root spawns it; at
    /// shutdown it calls `flush_all` before it closes the replica (a closed
    /// replica may take no more writes), then lets this end.
    pub async fn run(self) {
        self.follow().await;
        let flushed = self.clone();
        let ended = tokio::task::spawn_blocking(move || {
            if let Err(error) = flushed.flush_all() {
                tracing::warn!(%error, "a2ui: rows were not written as the sync ended");
            }
        })
        .await;
        if ended.is_err() {
            tracing::warn!("a2ui: the last write did not run");
        }
    }

    /// [`SyncularBackend::run`]'s loop, until the replica's stream ends or
    /// the replica says it is closed.
    async fn follow(&self) {
        let mut moves = self.inner.source.replica.watch();
        let pulled = self.clone();
        if tokio::task::spawn_blocking(move || pulled.pull_logged())
            .await
            .is_err()
        {
            return;
        }
        loop {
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
    /// queued.
    fn load(&self) -> Result<Vec<StoredSurface>, PortError> {
        let stored = self.inner.local.load()?;
        self.catch_up(&stored, None)?;
        self.inner.wake.notify_one();
        Ok(stored)
    }

    fn surface(&self, surface_id: &str) -> Result<Option<StoredSurface>, PortError> {
        self.inner.local.surface(surface_id)
    }

    fn floors(&self) -> Result<Floors, PortError> {
        self.inner.local.floors()
    }

    /// `a2ui.db` first; then the rows the change means are queued.
    fn commit(&self, changes: &[Change]) -> Result<(), PortError> {
        self.inner.local.commit(changes)?;
        self.queue_logged(changes, Origin::Local);
        Ok(())
    }

    /// `a2ui.db` first; only deletions of this device's rows of an older
    /// document are queued.
    fn commit_arrival(&self, changes: &[Change]) -> Result<(), PortError> {
        self.inner.local.commit(changes)?;
        self.queue_logged(changes, Origin::Arrival);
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
    fn queue_logged(&self, changes: &[Change], origin: Origin) {
        if let Err(error) = self.queue(changes, origin) {
            tracing::warn!(%error, "a2ui: a change was not queued for the replica");
        }
        self.inner.wake.notify_one();
    }
}
