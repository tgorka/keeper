//! Several in-memory replicas of one domain and the server between them, so a
//! test proves what two devices end with after a sync round. A commit whose
//! `base_version` the server's row no longer has is refused with
//! [`CONFLICT`], as syncular's push refuses it, and stands until a superseding
//! write sets it aside. Rows are keyed by their table's primary key
//! ([`key_column`]).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex, PoisonError};

use keeper_ports::{
    BlobBody, CommandResult, Covered, Delivery, LinkState, Peer, Refusal, RefusedCommit, Rejection,
    Replica, ReplicaError, ReplicaState, RowOp, RowWrites, Source, Unit, UploadRefusal, WindowBase,
    WindowState, CONFLICT,
};
use serde_json::{Map, Value};
use tokio::sync::watch;

/// The primary key column of `table`: the settings contract's two tables
/// that are not keyed by `id` (`settings_devices`, `config_values`) and
/// `job_claims` (keyed by its job), else `id`.
pub fn key_column(table: &str) -> &'static str {
    match table {
        "settings_devices" => "device_id",
        "config_values" => "key",
        "job_claims" => "job_id",
        _ => "id",
    }
}

fn id_of<'a>(table: &str, values: &'a Map<String, Value>) -> Option<&'a str> {
    values.get(key_column(table)).and_then(Value::as_str)
}

/// The tables a unit scopes, as `(table, variable, column)`: keeper's
/// `syncular/syncular.json` serves `settings_values` and `settings_devices`
/// only to a replica holding the `settings_owner` unit of the row's owner,
/// and the four A2UI tables (schema 19) only to one holding its
/// `a2ui_owner` unit, as syncular's pull does. Every other table reaches
/// every replica.
const SCOPED: &[(&str, &str, &str)] = &[
    ("settings_values", "settings_owner", "owner_actor"),
    ("settings_devices", "settings_owner", "owner_actor"),
    ("a2ui_surfaces", "a2ui_owner", "owner_actor"),
    ("a2ui_snapshots", "a2ui_owner", "owner_actor"),
    ("a2ui_deltas", "a2ui_owner", "owner_actor"),
    ("a2ui_actions", "a2ui_owner", "owner_actor"),
];

fn scope_of(table: &str) -> Option<(&'static str, &'static str)> {
    SCOPED
        .iter()
        .find_map(|&(name, variable, column)| (name == table).then_some((variable, column)))
}

/// Whether a pull brings `row` of `table` to a replica holding `units`.
fn visible(
    units: &BTreeSet<BTreeMap<String, String>>,
    table: &str,
    row: &Map<String, Value>,
) -> bool {
    let Some((variable, column)) = scope_of(table) else {
        return true;
    };
    let Some(owner) = row.get(column).and_then(Value::as_str) else {
        return false;
    };
    units
        .iter()
        .any(|scopes| scopes.get(variable).is_some_and(|value| value == owner))
}

#[derive(Default)]
struct Server {
    rows: BTreeMap<(String, String), (Map<String, Value>, i64)>,
    blobs: BTreeMap<String, Vec<u8>>,
    seq: i64,
    /// Hold `settings_values` writes to the settings contract
    /// ([`Hub::checking_settings`]).
    settings_checks: bool,
    /// Commits refused whole ([`Hub::refuse_writes`]): a write to the
    /// table whose values' JSON contains the needle.
    refusals: Vec<WriteRefusal>,
    /// How many commits the server refused by a [`WriteRefusal`].
    refused_commits: usize,
}

/// A server rule refusing a commit, as a server's validator would.
struct WriteRefusal {
    table: String,
    needle: String,
    rejection: Rejection,
}

/// The rejection of the first rule that refuses a commit of `ops`.
fn write_refusal(server: &Server, ops: &[RowOp]) -> Option<Rejection> {
    server.refusals.iter().find_map(|rule| {
        ops.iter()
            .any(|op| {
                op_table(op) == rule.table
                    && match op {
                        RowOp::Upsert { values, .. } | RowOp::Patch { values, .. } => {
                            Value::Object(values.clone())
                                .to_string()
                                .contains(&rule.needle)
                        }
                        RowOp::Delete { .. } => false,
                    }
            })
            .then(|| rule.rejection.clone())
    })
}

/// In-memory sync server connecting multiple replicas of one domain.
#[derive(Clone)]
pub struct Hub {
    server: Arc<Mutex<Server>>,
}

impl Default for Hub {
    fn default() -> Self {
        Self::new()
    }
}

impl Hub {
    /// Creates an empty hub with no rows or blobs.
    pub fn new() -> Self {
        Self {
            server: Arc::new(Mutex::new(Server::default())),
        }
    }

    /// A hub whose server refuses a `settings_values` write the settings
    /// contract refuses (`check_value_write`), as keeper-hq's server does:
    /// above all, a device-keyed record from a client its `settings_devices`
    /// record does not bind.
    pub fn checking_settings() -> Self {
        Self {
            server: Arc::new(Mutex::new(Server {
                settings_checks: true,
                ..Server::default()
            })),
        }
    }

    /// From now on, refuse whole every commit that writes a row of `table`
    /// whose values' JSON contains `needle`, with `rejection`, as a
    /// server's validator refuses a write it does not take (an older
    /// keeper-hq refusing a newer catalog's definition). The commit's rows
    /// come back through the writer's outcome journal
    /// ([`Replica::refused_commits`]) and its local writes are gone.
    pub fn refuse_writes(&self, table: &str, needle: &str, rejection: Rejection) {
        let mut server = self.server.lock().unwrap_or_else(PoisonError::into_inner);
        server.refusals.push(WriteRefusal {
            table: table.to_owned(),
            needle: needle.to_owned(),
            rejection,
        });
    }

    /// How many commits [`Hub::refuse_writes`]' rules refused.
    pub fn refused_writes(&self) -> usize {
        self.server
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .refused_commits
    }

    /// Creates a new online replica attached to this hub for `client`.
    pub fn replica(&self, client: &str) -> Arc<HubReplica> {
        let local = Local {
            online: true,
            held: false,
            closed: false,
            directory: 0,
            pulled: BTreeMap::new(),
            outbox: Vec::new(),
            refused: Vec::new(),
            set_aside: BTreeSet::new(),
            cached_blobs: BTreeMap::new(),
            queued_blobs: BTreeSet::new(),
            commit_seq: 0,
            units: BTreeSet::new(),
            granted: BTreeSet::new(),
            recorded_queries: Vec::new(),
        };
        let (watch_tx, _) = watch::channel(local.snapshot());
        Arc::new(HubReplica {
            server: Arc::clone(&self.server),
            client: client.to_owned(),
            local: Mutex::new(local),
            watch_tx,
        })
    }

    /// Creates a replica and wraps it in a `Source` for `database`, `actor`, and `client`.
    pub fn source(&self, database: &str, actor: &str, client: &str) -> (Source, Arc<HubReplica>) {
        let replica = self.replica(client);
        let dyn_replica: Arc<dyn Replica> = replica.clone();
        let source = Source {
            database: database.to_owned(),
            replica: dyn_replica,
            actor: actor.to_owned(),
            client: client.to_owned(),
        };
        (source, replica)
    }

    /// [`Hub::source`] for a device that already holds `actor`'s
    /// `settings_owner` unit (as linking subscribes it): its pulls bring the
    /// person's settings rows. A bare [`Hub::source`] holds no unit and is
    /// served none of them.
    pub fn owner_source(
        &self,
        database: &str,
        actor: &str,
        client: &str,
    ) -> (Source, Arc<HubReplica>) {
        let (source, replica) = self.source(database, actor, client);
        let mut local = replica.local.lock().unwrap_or_else(PoisonError::into_inner);
        local.units.insert(BTreeMap::from([(
            "settings_owner".to_owned(),
            actor.to_owned(),
        )]));
        drop(local);
        (source, replica)
    }

    /// Returns the server's rows for `table`, sorted by row id, each with its
    /// server version as `_sync_version`.
    pub fn rows(&self, table: &str) -> Vec<Map<String, Value>> {
        let server = self.server.lock().unwrap_or_else(PoisonError::into_inner);
        server
            .rows
            .iter()
            .filter(|((row_table, _), _)| row_table == table)
            .map(|(_, (row, version))| {
                let mut out = row.clone();
                out.insert("_sync_version".to_owned(), Value::from(*version));
                out
            })
            .collect()
    }

    /// Writes a row directly on the server, bumping the sequence number and row version.
    pub fn put(&self, table: &str, values: Map<String, Value>) {
        let Some(id) = id_of(table, &values).map(str::to_owned) else {
            return;
        };
        let mut server = self.server.lock().unwrap_or_else(PoisonError::into_inner);
        server.seq += 1;
        let version = server.seq;
        server
            .rows
            .insert((table.to_owned(), id), (values, version));
    }
}

struct Local {
    online: bool,
    /// Its commits stay on their way ([`HubReplica::set_held`]).
    held: bool,
    closed: bool,
    directory: u64,
    pulled: BTreeMap<(String, String), (Map<String, Value>, i64)>,
    outbox: Vec<(String, Vec<RowOp>)>,
    refused: Vec<RefusedCommit>,
    set_aside: BTreeSet<String>,
    cached_blobs: BTreeMap<String, Vec<u8>>,
    queued_blobs: BTreeSet<String>,
    commit_seq: u64,
    /// Every unit this replica asked for ([`Replica::subscribe`]).
    units: BTreeSet<BTreeMap<String, String>>,
    /// The units its last pull covered: what [`Replica::granted`] answers.
    granted: BTreeSet<BTreeMap<String, String>>,
    /// Every SQL statement passed to [`Replica::query`], in call order.
    recorded_queries: Vec<String>,
}

impl Local {
    fn snapshot(&self) -> ReplicaState {
        let link = if self.closed {
            LinkState::Closed
        } else if self.online {
            LinkState::Connected
        } else {
            LinkState::Offline
        };
        ReplicaState {
            link,
            outbox: self.outbox.len(),
            directory: self.directory,
            rows: u64::try_from(self.pulled.len()).unwrap_or(u64::MAX),
            claims: 0,
            presence: 0,
            presence_known: false,
        }
    }
}

/// In-memory replica connected to a `Hub`.
pub struct HubReplica {
    server: Arc<Mutex<Server>>,
    client: String,
    local: Mutex<Local>,
    watch_tx: watch::Sender<ReplicaState>,
}

impl HubReplica {
    /// Every SQL statement passed to [`Replica::query`] so far, in order.
    #[must_use]
    pub fn recorded_queries(&self) -> Vec<String> {
        self.local
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .recorded_queries
            .clone()
    }

    /// Sets whether this replica can talk to the hub during sync and blob fetches.
    pub fn set_online(&self, on: bool) {
        let state = {
            let mut local = self.local.lock().unwrap_or_else(PoisonError::into_inner);
            local.online = on;
            local.snapshot()
        };
        self.watch_tx.send_replace(state);
    }

    /// While `on`, no round runs though the replica is connected: its commits
    /// stay on their way, sent and unanswered.
    pub fn set_held(&self, on: bool) {
        let mut local = self.local.lock().unwrap_or_else(PoisonError::into_inner);
        local.held = on;
    }

    /// Returns whether this replica is currently online.
    pub fn online(&self) -> bool {
        let local = self.local.lock().unwrap_or_else(PoisonError::into_inner);
        local.online
    }

    /// Returns the number of local commits waiting in the outbox.
    pub fn outbox_len(&self) -> usize {
        let local = self.local.lock().unwrap_or_else(PoisonError::into_inner);
        local.outbox.len()
    }
}

fn op_table(op: &RowOp) -> &str {
    match op {
        RowOp::Upsert { table, .. } | RowOp::Patch { table, .. } | RowOp::Delete { table, .. } => {
            table.as_str()
        }
    }
}

fn op_row_id(op: &RowOp) -> Option<&str> {
    match op {
        RowOp::Upsert { table, values, .. } | RowOp::Patch { table, values, .. } => {
            id_of(table, values)
        }
        RowOp::Delete { row_id, .. } => Some(row_id.as_str()),
    }
}

fn op_base_version(op: &RowOp) -> Option<i64> {
    match op {
        RowOp::Upsert { base_version, .. }
        | RowOp::Patch { base_version, .. }
        | RowOp::Delete { base_version, .. } => *base_version,
    }
}

fn op_refused_row(op: &RowOp) -> (String, Map<String, Value>) {
    match op {
        RowOp::Upsert { table, values, .. } | RowOp::Patch { table, values, .. } => {
            (table.clone(), values.clone())
        }
        RowOp::Delete { table, row_id, .. } => {
            let mut values = Map::new();
            values.insert(key_column(table).to_owned(), Value::String(row_id.clone()));
            (table.clone(), values)
        }
    }
}

fn validate_ops(ops: &[RowOp]) -> Result<(), ReplicaError> {
    if ops.is_empty() {
        return Err(ReplicaError::Client(
            "commit must contain at least one op".to_owned(),
        ));
    }
    for op in ops {
        if op_row_id(op).is_none() {
            return Err(ReplicaError::Client(
                "row op must include a string id".to_owned(),
            ));
        }
    }
    Ok(())
}

/// The settings contract's refusal of a commit, on a hub that checks
/// ([`Hub::checking_settings`]): each `settings_values` op is held to
/// `check_value_write` as the person's own write in their personal domain,
/// against the server's `settings_devices` row its device names.
fn settings_refusal(server: &Server, client: &str, ops: &[RowOp]) -> Option<Rejection> {
    use keeper_settings_api::limits;
    use keeper_settings_api::travel::Travel;
    use keeper_settings_api::write::{
        check_value_write, Bound, Domain, DomainKind, Op, ValueRow, Writer, WriterKind,
    };

    if !server.settings_checks {
        return None;
    }
    let text = |row: &Map<String, Value>, column: &str| {
        row.get(column)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned()
    };
    let travel = Travel::contract();
    let limits = limits();
    for op in ops {
        if op_table(op) != "settings_values" {
            continue;
        }
        let (kind, values) = match op {
            RowOp::Upsert { values, .. } | RowOp::Patch { values, .. } => (Op::Upsert, values),
            RowOp::Delete { row_id, .. } => {
                let Some((values, _)) = server
                    .rows
                    .get(&("settings_values".to_owned(), row_id.clone()))
                else {
                    continue;
                };
                (Op::Delete, values)
            }
        };
        let row = ValueRow {
            id: text(values, "id"),
            owner_actor: text(values, "owner_actor"),
            device: text(values, "device"),
            key: text(values, "key"),
            value: values
                .get("value")
                .and_then(Value::as_str)
                .map(str::to_owned),
            value_blob: values.get("value_blob").is_some_and(|v| !v.is_null()),
        };
        let writer = Writer {
            kind: WriterKind::Person,
            actor: row.owner_actor.clone(),
            client: client.to_owned(),
        };
        let domain = Domain {
            kind: DomainKind::Personal,
            owner_actor: Some(row.owner_actor.clone()),
        };
        let bound = (row.device != "*")
            .then(|| {
                server
                    .rows
                    .get(&("settings_devices".to_owned(), row.device.clone()))
            })
            .flatten()
            .map(|(device, _)| Bound {
                owner_actor: text(device, "owner_actor"),
                client_id: text(device, "client_id"),
            });
        if let Err(refusal) = check_value_write(
            &travel,
            &limits,
            &writer,
            &domain,
            kind,
            &row,
            bound.as_ref(),
        ) {
            return Some(Rejection::new(
                refusal.code(),
                "refused by the settings contract",
            ));
        }
    }
    None
}

fn extract_table(sql: &str) -> Result<&str, ReplicaError> {
    let bytes = sql.as_bytes();
    let mut start = None;
    for i in 0..bytes.len() {
        if bytes[i..].len() < 5 {
            break;
        }
        let boundary_ok = i == 0 || bytes[i - 1].is_ascii_whitespace();
        if boundary_ok
            && bytes[i..i + 4].eq_ignore_ascii_case(b"from")
            && bytes[i + 4].is_ascii_whitespace()
        {
            start = Some(i + 5);
            break;
        }
    }
    let start = start
        .ok_or_else(|| ReplicaError::Client(format!("missing FROM clause in query: {sql}")))?;
    let table = sql[start..]
        .split_whitespace()
        .next()
        .unwrap_or("")
        .trim_end_matches(';');
    if table.is_empty() {
        return Err(ReplicaError::Client(format!(
            "missing table name in query: {sql}"
        )));
    }
    Ok(table)
}

impl Replica for HubReplica {
    fn mutate(&self, ops: Vec<RowOp>) -> Result<String, ReplicaError> {
        self.commit_with_blobs(Vec::new(), ops)
    }

    /// The table after the first `FROM`; WHERE clauses are ignored. Each row
    /// carries its pulled server version (null before its first pull) under
    /// the query's `_sync_version AS <alias>`, else `version`.
    fn query(&self, sql: &str, _params: &[Value]) -> Result<Vec<Map<String, Value>>, ReplicaError> {
        let table = extract_table(sql)?;
        let alias = sql
            .split_once("_sync_version AS ")
            .and_then(|(_, rest)| rest.split([' ', ',']).next())
            .filter(|alias| !alias.is_empty())
            .unwrap_or("version");
        let mut local = self.local.lock().unwrap_or_else(PoisonError::into_inner);
        local.recorded_queries.push(sql.to_owned());
        let mut view: BTreeMap<String, Map<String, Value>> = local
            .pulled
            .iter()
            .filter(|((row_table, _), _)| row_table == table)
            .map(|((_, id), (row, _))| (id.clone(), row.clone()))
            .collect();

        for (_, ops) in &local.outbox {
            for op in ops {
                if op_table(op) != table {
                    continue;
                }
                match op {
                    RowOp::Upsert { values, .. } => {
                        if let Some(id) = id_of(table, values) {
                            view.insert(id.to_owned(), values.clone());
                        }
                    }
                    RowOp::Patch { values, .. } => {
                        if let Some(id) = id_of(table, values) {
                            let entry = view.entry(id.to_owned()).or_default();
                            for (col, val) in values {
                                entry.insert(col.clone(), val.clone());
                            }
                        }
                    }
                    RowOp::Delete { row_id, .. } => {
                        view.remove(row_id);
                    }
                }
            }
        }

        let rows = view
            .into_iter()
            .map(|(id, mut row)| {
                let version = local
                    .pulled
                    .get(&(table.to_owned(), id))
                    .map_or(Value::Null, |(_, version)| Value::from(*version));
                row.insert(alias.to_owned(), version);
                row
            })
            .collect();

        Ok(rows)
    }

    fn query_covered(
        &self,
        sql: &str,
        params: &[Value],
        _base: &WindowBase,
        _units: &[String],
    ) -> Result<Covered, ReplicaError> {
        Ok((self.query(sql, params)?, Vec::new()))
    }

    fn subscribe(&self, unit: Unit) -> Result<(), ReplicaError> {
        let mut local = self.local.lock().unwrap_or_else(PoisonError::into_inner);
        local.units.insert(unit.scopes);
        Ok(())
    }

    fn awaited(&self, unit: &Unit) -> Result<bool, ReplicaError> {
        let local = self.local.lock().unwrap_or_else(PoisonError::into_inner);
        Ok(local.units.contains(&unit.scopes) && !local.granted.contains(&unit.scopes))
    }

    fn unsubscribe(&self, unit: Unit) -> Result<(), ReplicaError> {
        let mut local = self.local.lock().unwrap_or_else(PoisonError::into_inner);
        local.units.remove(&unit.scopes);
        local.granted.remove(&unit.scopes);
        Ok(())
    }

    fn set_window(&self, _base: &WindowBase, _units: &[String]) -> Result<(), ReplicaError> {
        Ok(())
    }

    fn window_state(&self, _base: &WindowBase) -> Result<WindowState, ReplicaError> {
        Ok(WindowState::default())
    }

    fn set_presence(&self, _scope_key: &str, _doc: Option<Value>) -> Result<(), ReplicaError> {
        Ok(())
    }

    fn presence(&self, _scope_key: &str) -> Result<Vec<Peer>, ReplicaError> {
        Ok(Vec::new())
    }

    fn commit_with_blobs(
        &self,
        blobs: Vec<BlobBody>,
        ops: Vec<RowOp>,
    ) -> Result<String, ReplicaError> {
        self.commit_with_blobs_superseding(blobs, ops, Vec::new())
    }

    fn commit_with_blobs_superseding(
        &self,
        blobs: Vec<BlobBody>,
        ops: Vec<RowOp>,
        earlier: Vec<String>,
    ) -> Result<String, ReplicaError> {
        validate_ops(&ops)?;
        for blob in &blobs {
            if crate::blob_id(&blob.bytes) != blob.id {
                return Err(ReplicaError::Client(format!(
                    "blob id mismatch for {}",
                    blob.id
                )));
            }
        }
        let (commit_id, state) = {
            let mut local = self.local.lock().unwrap_or_else(PoisonError::into_inner);
            for blob in blobs {
                local.queued_blobs.insert(blob.id.clone());
                local.cached_blobs.insert(blob.id, blob.bytes);
            }
            local.set_aside.extend(earlier);
            local.commit_seq += 1;
            let commit_id = format!("{}-{}", self.client, local.commit_seq);
            local.outbox.push((commit_id.clone(), ops));
            let state = local.snapshot();
            (commit_id, state)
        };
        self.watch_tx.send_replace(state);
        Ok(commit_id)
    }

    fn fetch_blob(&self, blob: &str) -> Result<Vec<u8>, ReplicaError> {
        let mut local = self.local.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(bytes) = local.cached_blobs.get(blob) {
            return Ok(bytes.clone());
        }
        if !local.online {
            return Err(ReplicaError::Client(format!(
                "blob {blob} not cached while offline"
            )));
        }
        let bytes = {
            let server = self.server.lock().unwrap_or_else(PoisonError::into_inner);
            server
                .blobs
                .get(blob)
                .cloned()
                .ok_or_else(|| ReplicaError::Client(format!("blob {blob} not found")))?
        };
        local.cached_blobs.insert(blob.to_owned(), bytes.clone());
        Ok(bytes)
    }

    fn cached_blob(&self, blob: &str) -> Result<Vec<u8>, ReplicaError> {
        let local = self.local.lock().unwrap_or_else(PoisonError::into_inner);
        local
            .cached_blobs
            .get(blob)
            .cloned()
            .ok_or_else(|| ReplicaError::Client(format!("blob {blob} not cached")))
    }

    fn delivery(&self, _commit_id: &str) -> Result<Delivery, ReplicaError> {
        Ok(Delivery::Unknown)
    }

    fn row_writes(
        &self,
        table: &str,
        row_id: &str,
        _field: Option<&str>,
    ) -> Result<RowWrites, ReplicaError> {
        let local = self.local.lock().unwrap_or_else(PoisonError::into_inner);
        let pending = local
            .outbox
            .iter()
            .filter(|(_, ops)| {
                ops.iter()
                    .any(|op| op_table(op) == table && op_row_id(op) == Some(row_id))
            })
            .map(|(commit_id, _)| commit_id.clone())
            .collect();

        let refused = local
            .refused
            .iter()
            .filter(|rc| !local.set_aside.contains(&rc.commit_id))
            .filter(|rc| {
                rc.rows.iter().any(|(row_table, values)| {
                    row_table == table && id_of(row_table, values) == Some(row_id)
                })
            })
            .map(|rc| Refusal {
                commit_id: rc.commit_id.clone(),
                rejection: Rejection::new(rc.rejection.code.clone(), rc.rejection.message.clone()),
            })
            .collect();

        Ok(RowWrites { pending, refused })
    }

    fn refused_commits(&self, table: &str) -> Result<Vec<RefusedCommit>, ReplicaError> {
        let local = self.local.lock().unwrap_or_else(PoisonError::into_inner);
        let commits = local
            .refused
            .iter()
            .filter(|rc| !local.set_aside.contains(&rc.commit_id))
            .filter(|rc| rc.rows.iter().any(|(row_table, _)| row_table == table))
            .cloned()
            .collect();
        Ok(commits)
    }

    fn granted(&self, table: &str, variable: &str) -> Result<Vec<String>, ReplicaError> {
        if scope_of(table).is_some_and(|(scoped, _)| scoped != variable) {
            return Ok(Vec::new());
        }
        let local = self.local.lock().unwrap_or_else(PoisonError::into_inner);
        let mut values: Vec<String> = local
            .granted
            .iter()
            .filter_map(|scopes| scopes.get(variable).cloned())
            .collect();
        values.sort();
        values.dedup();
        Ok(values)
    }

    fn revoked_units(&self, _base: &WindowBase) -> Result<Vec<String>, ReplicaError> {
        Ok(Vec::new())
    }

    fn upload_refusals(&self) -> Vec<UploadRefusal> {
        Vec::new()
    }

    fn blob_cache_bytes(&self) -> Result<u64, ReplicaError> {
        let local = self.local.lock().unwrap_or_else(PoisonError::into_inner);
        let total = local
            .cached_blobs
            .values()
            .map(|bytes| u64::try_from(bytes.len()).unwrap_or(u64::MAX))
            .fold(0u64, u64::saturating_add);
        Ok(total)
    }

    fn mutate_superseding(
        &self,
        ops: Vec<RowOp>,
        earlier: Vec<String>,
    ) -> Result<String, ReplicaError> {
        validate_ops(&ops)?;
        let (commit_id, state) = {
            let mut local = self.local.lock().unwrap_or_else(PoisonError::into_inner);
            local.set_aside.extend(earlier);
            local.commit_seq += 1;
            let commit_id = format!("{}-{}", self.client, local.commit_seq);
            local.outbox.push((commit_id.clone(), ops));
            let state = local.snapshot();
            (commit_id, state)
        };
        self.watch_tx.send_replace(state);
        Ok(commit_id)
    }

    fn remote_query(
        &self,
        _operation_id: &str,
        _params: Value,
    ) -> Result<Vec<Map<String, Value>>, ReplicaError> {
        Err(ReplicaError::NotSyncing)
    }

    fn remote_command(
        &self,
        _operation_id: &str,
        _request_id: &str,
        _params: Value,
    ) -> Result<CommandResult, ReplicaError> {
        Err(ReplicaError::NotSyncing)
    }

    fn sync_now(&self) {
        let state = {
            let mut local = self.local.lock().unwrap_or_else(PoisonError::into_inner);
            if !local.online || local.held {
                return;
            }
            let mut server = self.server.lock().unwrap_or_else(PoisonError::into_inner);

            let queued = std::mem::take(&mut local.queued_blobs);
            for blob_id in queued {
                if let Some(bytes) = local.cached_blobs.get(&blob_id) {
                    server.blobs.insert(blob_id, bytes.clone());
                }
            }

            let outbox = std::mem::take(&mut local.outbox);
            for (commit_id, ops) in outbox {
                let conflicts = ops.iter().any(|op| {
                    let Some(expected) = op_base_version(op) else {
                        return false;
                    };
                    let Some(id) = op_row_id(op).map(str::to_owned) else {
                        return false;
                    };
                    let key = (op_table(op).to_owned(), id);
                    let current = server.rows.get(&key).map_or(0, |(_, version)| *version);
                    current != expected
                });

                if conflicts {
                    if !local.set_aside.contains(&commit_id) {
                        let rows = ops.iter().map(op_refused_row).collect();
                        local.refused.insert(
                            0,
                            RefusedCommit {
                                commit_id,
                                rejection: Rejection::new(
                                    CONFLICT,
                                    "the row changed on the server",
                                ),
                                rows,
                            },
                        );
                    }
                    continue;
                }

                if let Some(rejection) = write_refusal(&server, &ops) {
                    server.refused_commits += 1;
                    if !local.set_aside.contains(&commit_id) {
                        let rows = ops.iter().map(op_refused_row).collect();
                        local.refused.insert(
                            0,
                            RefusedCommit {
                                commit_id,
                                rejection,
                                rows,
                            },
                        );
                    }
                    continue;
                }

                if let Some(rejection) = settings_refusal(&server, &self.client, &ops) {
                    if !local.set_aside.contains(&commit_id) {
                        let rows = ops.iter().map(op_refused_row).collect();
                        local.refused.insert(
                            0,
                            RefusedCommit {
                                commit_id,
                                rejection,
                                rows,
                            },
                        );
                    }
                    continue;
                }

                for op in ops {
                    match op {
                        RowOp::Upsert { table, values, .. } => {
                            if let Some(id) = id_of(&table, &values).map(str::to_owned) {
                                server.seq += 1;
                                let version = server.seq;
                                server.rows.insert((table, id), (values, version));
                            }
                        }
                        RowOp::Patch { table, values, .. } => {
                            if let Some(id) = id_of(&table, &values).map(str::to_owned) {
                                server.seq += 1;
                                let version = server.seq;
                                let key = (table, id);
                                let mut merged = server
                                    .rows
                                    .get(&key)
                                    .map_or_else(Map::new, |(existing, _)| existing.clone());
                                for (col, val) in values {
                                    merged.insert(col, val);
                                }
                                server.rows.insert(key, (merged, version));
                            }
                        }
                        RowOp::Delete { table, row_id, .. } => {
                            server.seq += 1;
                            server.rows.remove(&(table, row_id));
                        }
                    }
                }
            }

            // A pull brings a scoped table's row only under a unit this
            // replica holds; a unit asked for is granted by its first pull.
            let pulled = server
                .rows
                .iter()
                .filter(|((table, _), (row, _))| visible(&local.units, table, row))
                .map(|(key, row)| (key.clone(), row.clone()))
                .collect();
            local.pulled = pulled;
            local.granted = local.units.clone();
            drop(server);
            local.directory += 1;
            local.snapshot()
        };
        self.watch_tx.send_replace(state);
    }

    fn state(&self) -> ReplicaState {
        let local = self.local.lock().unwrap_or_else(PoisonError::into_inner);
        local.snapshot()
    }

    fn watch(&self) -> watch::Receiver<ReplicaState> {
        self.watch_tx.subscribe()
    }

    fn close(&self) {
        let state = {
            let mut local = self.local.lock().unwrap_or_else(PoisonError::into_inner);
            local.closed = true;
            local.snapshot()
        };
        self.watch_tx.send_replace(state);
    }

    fn join(&self) -> bool {
        self.close();
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn must<T, E>(res: Result<T, E>) -> T {
        match res {
            Ok(value) => value,
            Err(_) => panic!("unexpected replica error"),
        }
    }

    fn note_row(id: &str, title: &str) -> Map<String, Value> {
        let mut map = Map::new();
        map.insert("id".to_owned(), json!(id));
        map.insert("title".to_owned(), json!(title));
        map
    }

    #[test]
    fn write_reaches_another_replica_after_both_sync() {
        let hub = Hub::new();
        let a = hub.replica("device-a");
        let b = hub.replica("device-b");

        let commit_id = must(a.mutate(vec![RowOp::Upsert {
            table: "notes".to_owned(),
            values: note_row("n1", "hello"),
            base_version: None,
        }]));
        assert_eq!(commit_id, "device-a-1");
        assert_eq!(a.outbox_len(), 1);

        let local_rows = must(a.query("SELECT * FROM notes", &[]));
        assert_eq!(local_rows.len(), 1);
        assert_eq!(local_rows[0].get("title"), Some(&json!("hello")));
        assert_eq!(local_rows[0].get("version"), Some(&Value::Null));

        a.sync_now();
        b.sync_now();

        assert_eq!(a.outbox_len(), 0);
        let synced_rows = must(b.query("SELECT * FROM notes", &[]));
        assert_eq!(synced_rows.len(), 1);
        assert_eq!(synced_rows[0].get("id"), Some(&json!("n1")));
        assert_eq!(synced_rows[0].get("title"), Some(&json!("hello")));
        assert_eq!(synced_rows[0].get("version"), Some(&json!(1)));

        let server_rows = hub.rows("notes");
        assert_eq!(server_rows.len(), 1);
        assert_eq!(server_rows[0].get("title"), Some(&json!("hello")));
    }

    #[test]
    fn offline_stale_write_is_refused_and_superseding_write_wins() {
        let hub = Hub::new();
        let a = hub.replica("device-a");
        let b = hub.replica("device-b");

        must(a.mutate(vec![RowOp::Upsert {
            table: "notes".to_owned(),
            values: note_row("n1", "v1"),
            base_version: None,
        }]));
        a.sync_now();
        b.sync_now();

        b.set_online(false);
        assert!(!b.online());

        must(a.mutate(vec![RowOp::Patch {
            table: "notes".to_owned(),
            values: note_row("n1", "v2"),
            base_version: Some(1),
        }]));
        a.sync_now();

        let refused_id = must(b.mutate(vec![RowOp::Patch {
            table: "notes".to_owned(),
            values: note_row("n1", "stale"),
            base_version: Some(1),
        }]));
        b.sync_now();
        assert_eq!(b.outbox_len(), 1);

        b.set_online(true);
        b.sync_now();

        let refused = must(b.refused_commits("notes"));
        assert_eq!(refused.len(), 1);
        assert_eq!(refused[0].commit_id, refused_id);
        assert_eq!(refused[0].rejection.code, CONFLICT);

        let writes = must(b.row_writes("notes", "n1", None));
        assert!(writes.pending.is_empty());
        assert_eq!(writes.refused.len(), 1);
        assert_eq!(writes.refused[0].commit_id, refused_id);
        assert_eq!(writes.refused[0].rejection.code, CONFLICT);

        let rows_after_refusal = must(b.query("SELECT * FROM notes", &[]));
        assert_eq!(rows_after_refusal[0].get("title"), Some(&json!("v2")));
        assert_eq!(rows_after_refusal[0].get("version"), Some(&json!(2)));

        must(b.mutate_superseding(
            vec![RowOp::Patch {
                table: "notes".to_owned(),
                values: note_row("n1", "resolved"),
                base_version: Some(2),
            }],
            vec![refused_id],
        ));
        assert!(must(b.refused_commits("notes")).is_empty());

        b.sync_now();
        a.sync_now();

        let rows_a = must(a.query("SELECT * FROM notes", &[]));
        let rows_b = must(b.query("SELECT * FROM notes", &[]));
        assert_eq!(rows_a[0].get("title"), Some(&json!("resolved")));
        assert_eq!(rows_a[0].get("version"), Some(&json!(3)));
        assert_eq!(rows_b[0].get("title"), Some(&json!("resolved")));
        assert_eq!(rows_b[0].get("version"), Some(&json!(3)));
        assert!(must(b.refused_commits("notes")).is_empty());
    }

    #[test]
    fn a_scoped_row_reaches_only_a_replica_holding_its_unit() {
        let hub = Hub::new();
        let a = hub.replica("a");
        let b = hub.replica("b");
        let c = hub.replica("c");
        must(a.subscribe(Unit::of("settings_owner", "ana")));
        must(c.subscribe(Unit::of("settings_owner", "bob")));

        must(a.mutate(vec![RowOp::Upsert {
            table: "settings_values".to_owned(),
            values: Map::from_iter([
                ("id".to_owned(), json!("*/k")),
                ("owner_actor".to_owned(), json!("ana")),
                ("value".to_owned(), json!("v")),
            ]),
            base_version: None,
        }]));
        must(a.mutate(vec![RowOp::Upsert {
            table: "notes".to_owned(),
            values: note_row("n1", "unscoped"),
            base_version: None,
        }]));
        a.sync_now();
        b.sync_now();
        c.sync_now();

        assert_eq!(must(a.query("SELECT * FROM settings_values", &[])).len(), 1);
        assert!(must(b.query("SELECT * FROM settings_values", &[])).is_empty());
        assert!(must(c.query("SELECT * FROM settings_values", &[])).is_empty());
        assert_eq!(must(b.query("SELECT * FROM notes", &[])).len(), 1);

        must(b.subscribe(Unit::of("a2ui_owner", "ana")));
        must(a.mutate(vec![RowOp::Upsert {
            table: "a2ui_surfaces".to_owned(),
            values: Map::from_iter([
                ("id".to_owned(), json!("ana:orders")),
                ("owner_actor".to_owned(), json!("ana")),
            ]),
            base_version: None,
        }]));
        a.sync_now();
        b.sync_now();
        c.sync_now();
        assert_eq!(must(b.query("SELECT * FROM a2ui_surfaces", &[])).len(), 1);
        assert!(must(c.query("SELECT * FROM a2ui_surfaces", &[])).is_empty());

        assert_eq!(
            must(a.granted("settings_values", "settings_owner")),
            vec!["ana"]
        );
        assert!(must(b.granted("settings_values", "settings_owner")).is_empty());
        let fresh = hub.replica("fresh");
        must(fresh.subscribe(Unit::of("settings_owner", "ana")));
        assert!(
            must(fresh.granted("settings_values", "settings_owner")).is_empty(),
            "a unit is granted by its first pull, not by asking"
        );
    }
}
