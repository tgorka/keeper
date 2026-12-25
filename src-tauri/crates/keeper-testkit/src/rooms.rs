//! A domain's rooms server for multi-replica client tests (epic-rooms story 6.3,
//! CV/AD-10): mirrors `keeper-hq`'s `server/src/rooms/{check,commands,scopes,reactions}.ts`
//! so two or more replicas can sync, go offline and come back, observe scope
//! revocation when removed while connected, paginate via `roomPage`, exchange
//! presence, and meet every `rooms.*` refusal code.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use keeper_ports::{
    BlobBody, CommandResult, Covered, Delivery, LinkState, Peer, Refusal, RefusedCommit, Rejection,
    Replica, ReplicaError, ReplicaState, RowOp, RowWrites, Source, Unit, UploadRefusal, WindowBase,
    WindowState, CONFLICT,
};
use keeper_rooms_api::validate::{
    is_ulid, utc_month, valid_id_segment, valid_room_id, validate_body, validate_metadata,
    validate_title,
};
use keeper_rooms_api::{LIMITS, REMOVE_MEMBER_COMMAND, ROOM_PAGE_QUERY_ID};
use serde_json::{json, Map, Value};
use tokio::sync::watch;

const SERVICE_ACTOR: &str = "service-alpha";
const SERVICE_CLIENT: &str = "service-alpha";

/// An actor registered in the test server's directory.
#[derive(Debug, Clone)]
struct DirectoryActor {
    kind: String,
    display_name: String,
    has_file_read: bool,
}

#[derive(Default)]
struct ServerState {
    domain: String,
    now_ms: i64,
    seq: i64,
    actors: BTreeMap<String, DirectoryActor>,
    files: BTreeMap<String, Map<String, Value>>,
    rooms: BTreeMap<String, (Map<String, Value>, i64)>,
    members: BTreeMap<String, (Map<String, Value>, i64)>,
    messages: BTreeMap<String, (Map<String, Value>, i64)>,
    added_at_floor: BTreeMap<String, i64>,
    presence: BTreeMap<String, Vec<Peer>>,
    command_cache: BTreeMap<String, Result<CommandResult, ReplicaError>>,
    /// Connected replica watchers notified when server state or presence changes.
    replicas: Vec<std::sync::Weak<RoomsReplica>>,
    /// Optional forced refusal for the next commit matching `(table, needle)`.
    forced_refusals: Vec<(String, String, Rejection)>,
    /// When true, `room.members` reactions are queued instead of running inline,
    /// simulating the real async durable-reaction lag between a room create/invite
    /// commit and its `room_members` materialization.
    defer_member_reactions: bool,
    pending_member_reactions: Vec<(String, Vec<String>, String)>,
}

/// In-memory multi-replica rooms server implementing the rooms contract.
#[derive(Clone)]
pub struct RoomsServer {
    state: Arc<Mutex<ServerState>>,
}

impl RoomsServer {
    /// Create a rooms server for `domain` at initial clock `now_ms`.
    #[must_use]
    pub fn new(domain: &str, now_ms: i64) -> Self {
        Self {
            state: Arc::new(Mutex::new(ServerState {
                domain: domain.to_owned(),
                now_ms,
                ..ServerState::default()
            })),
        }
    }

    /// Set the server clock in UTC epoch milliseconds.
    pub fn set_now(&self, now_ms: i64) {
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .now_ms = now_ms;
    }

    /// Defer `room.members` reactions until [`Self::flush_member_reactions`] is called.
    pub fn set_defer_member_reactions(&self, defer: bool) {
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .defer_member_reactions = defer;
    }

    /// Run all deferred `room.members` reactions and notify connected replicas.
    pub fn flush_member_reactions(&self) {
        let replicas = {
            let mut s = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            let pending = std::mem::take(&mut s.pending_member_reactions);
            materialize_member_reactions(&mut s, pending);
            live_replicas(&mut s)
        };
        for replica in replicas {
            replica.pull_only();
        }
    }

    /// Register a person in this domain's `actors` directory.
    pub fn add_person(&self, actor_id: &str, display_name: &str, has_file_read: bool) {
        let mut s = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        s.actors.insert(
            actor_id.to_owned(),
            DirectoryActor {
                kind: "person".to_owned(),
                display_name: display_name.to_owned(),
                has_file_read,
            },
        );
    }

    /// Register an agent in this domain's `actors` directory.
    pub fn add_agent(&self, actor_id: &str, display_name: &str) {
        let mut s = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        s.actors.insert(
            actor_id.to_owned(),
            DirectoryActor {
                kind: "agent".to_owned(),
                display_name: display_name.to_owned(),
                has_file_read: false,
            },
        );
    }

    /// Register a live file entry in this domain's `files_entries`.
    pub fn add_file(&self, entry_id: &str, drive_key: &str, name: &str) {
        self.add_entry(entry_id, drive_key, "", name, "file");
    }

    /// Register a live file or folder entry with an explicit parent id.
    pub fn add_entry(
        &self,
        entry_id: &str,
        drive_key: &str,
        parent_id: &str,
        name: &str,
        kind: &str,
    ) {
        let mut s = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let domain = s.domain.clone();
        let row = json_obj(json!({
            "id": entry_id,
            "domain": domain,
            "drive_key": drive_key,
            "parent_id": parent_id,
            "name": name,
            "name_fold": name.to_lowercase(),
            "kind": kind,
            "lifecycle": "live",
        }));
        s.files.insert(entry_id.to_owned(), row);
    }

    /// Seed a message directly on the server (e.g., an older month for `roomPage`
    /// or an agent message).
    pub fn seed_message(&self, row: Map<String, Value>) {
        let mut s = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(id) = row.get("id").and_then(Value::as_str).map(str::to_owned) {
            s.seq += 1;
            let version = s.seq;
            s.messages.insert(id, (row, version));
        }
    }

    /// Force the server to refuse any commit writing to `table` whose JSON
    /// contains `needle` with `rejection`.
    pub fn refuse_matching(&self, table: &str, needle: &str, rejection: Rejection) {
        let mut s = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        s.forced_refusals
            .push((table.to_owned(), needle.to_owned(), rejection));
    }

    /// Clear forced refusals.
    pub fn clear_refusals(&self) {
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .forced_refusals
            .clear();
    }

    /// Attach a device replica for `actor_id` / `client_id`.
    #[must_use]
    pub fn device(&self, actor_id: &str, client_id: &str) -> (Source, Arc<RoomsReplica>) {
        let domain = self
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .domain
            .clone();
        let local = LocalState {
            online: true,
            closed: false,
            rows_rev: 0,
            presence_rev: 0,
            directory_rev: 0,
            commit_seq: 0,
            pulled: BTreeMap::new(),
            outbox: Vec::new(),
            applied: BTreeSet::new(),
            refused: Vec::new(),
            set_aside: BTreeSet::new(),
            units: BTreeSet::new(),
            window_rooms: BTreeSet::new(),
            window_pages: BTreeSet::new(),
            revoked_rooms: BTreeSet::new(),
            revoked_pages: BTreeSet::new(),
            granted_rooms: BTreeSet::new(),
            recorded_queries: Vec::new(),
        };
        let (watch_tx, _) = watch::channel(local.snapshot());
        let replica = Arc::new(RoomsReplica {
            server: self.clone(),
            actor_id: actor_id.to_owned(),
            client_id: client_id.to_owned(),
            local: Mutex::new(local),
            watch_tx,
            drop_next_command_reply: AtomicBool::new(false),
        });
        {
            let mut s = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            s.replicas.push(Arc::downgrade(&replica));
        }
        let dyn_replica: Arc<dyn Replica> = replica.clone();
        let source = Source {
            database: domain,
            replica: dyn_replica,
            actor: actor_id.to_owned(),
            client: client_id.to_owned(),
        };
        (source, replica)
    }

    /// Sync all currently online replicas attached to this server.
    pub fn sync_all_online(&self) {
        let live: Vec<Arc<RoomsReplica>> = {
            let mut s = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            s.replicas.retain(|w| w.strong_count() > 0);
            s.replicas.iter().filter_map(|w| w.upgrade()).collect()
        };
        for replica in live {
            if replica.is_online() {
                replica.sync_now();
            }
        }
    }

    /// Read all server rows for a room's messages (for test assertions).
    #[must_use]
    pub fn messages_of(&self, room_id: &str) -> Vec<Map<String, Value>> {
        let s = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let mut out: Vec<Map<String, Value>> = s
            .messages
            .values()
            .filter(|(r, _)| text(r, "room_id") == room_id)
            .map(|(r, _)| r.clone())
            .collect();
        out.sort_by(|a, b| {
            int(a, "created_at_ms")
                .cmp(&int(b, "created_at_ms"))
                .then_with(|| text(a, "id").cmp(text(b, "id")))
        });
        out
    }

    /// Read all server rows for a room's members.
    #[must_use]
    pub fn members_of(&self, room_id: &str) -> Vec<Map<String, Value>> {
        let s = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        s.members
            .values()
            .filter(|(r, _)| text(r, "room_id") == room_id)
            .map(|(r, _)| r.clone())
            .collect()
    }
}

struct LocalState {
    online: bool,
    closed: bool,
    rows_rev: u64,
    presence_rev: u64,
    directory_rev: u64,
    commit_seq: u64,
    pulled: BTreeMap<(String, String), (Map<String, Value>, i64)>,
    outbox: Vec<(String, Vec<RowOp>)>,
    applied: BTreeSet<String>,
    refused: Vec<RefusedCommit>,
    set_aside: BTreeSet<String>,
    units: BTreeSet<BTreeMap<String, String>>,
    window_rooms: BTreeSet<String>,
    window_pages: BTreeSet<String>,
    revoked_rooms: BTreeSet<String>,
    revoked_pages: BTreeSet<String>,
    granted_rooms: BTreeSet<String>,
    recorded_queries: Vec<(String, Vec<Value>)>,
}

impl LocalState {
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
            directory: self.directory_rev,
            rows: self.rows_rev,
            claims: 0,
            presence: self.presence_rev,
            presence_known: self.online && !self.closed,
        }
    }
}

/// One device's replica connected to a [`RoomsServer`].
pub struct RoomsReplica {
    server: RoomsServer,
    actor_id: String,
    client_id: String,
    local: Mutex<LocalState>,
    watch_tx: watch::Sender<ReplicaState>,
    drop_next_command_reply: AtomicBool,
}

impl RoomsReplica {
    /// Toggle online/offline state for this replica.
    pub fn set_online(&self, online: bool) {
        let state = {
            let mut local = self.local.lock().unwrap_or_else(PoisonError::into_inner);
            local.online = online;
            local.snapshot()
        };
        self.watch_tx.send_replace(state);
        if online {
            self.sync_now();
        }
    }

    /// Whether this replica is currently online.
    #[must_use]
    pub fn is_online(&self) -> bool {
        let local = self.local.lock().unwrap_or_else(PoisonError::into_inner);
        local.online && !local.closed
    }

    /// Simulate a dropped network reply on the next `remote_command` call
    /// (after the server executes it!) to test idempotent `request_id` replay.
    pub fn drop_next_command_reply(&self) {
        self.drop_next_command_reply.store(true, Ordering::SeqCst);
    }

    /// Queries issued against this replica since the last [`Self::clear_recorded_queries`].
    #[must_use]
    pub fn recorded_queries(&self) -> Vec<(String, Vec<Value>)> {
        self.local
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .recorded_queries
            .clone()
    }

    /// Clear the recorded SQL query log on this replica.
    pub fn clear_recorded_queries(&self) {
        self.local
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .recorded_queries
            .clear();
    }

    fn pull_only(&self) {
        let state = {
            let mut local = self.local.lock().unwrap_or_else(PoisonError::into_inner);
            if !local.online || local.closed {
                return;
            }
            let s = self
                .server
                .state
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            apply_pull(&s, &self.actor_id, &self.client_id, &mut local);
            local.rows_rev += 1;
            local.snapshot()
        };
        self.watch_tx.send_replace(state);
    }

    fn bump_presence(&self) {
        let state = {
            let mut local = self.local.lock().unwrap_or_else(PoisonError::into_inner);
            if !local.online || local.closed {
                return;
            }
            local.presence_rev += 1;
            local.snapshot()
        };
        self.watch_tx.send_replace(state);
    }
}

impl Replica for RoomsReplica {
    fn mutate(&self, ops: Vec<RowOp>) -> Result<String, ReplicaError> {
        self.mutate_superseding(ops, Vec::new())
    }

    fn mutate_superseding(
        &self,
        ops: Vec<RowOp>,
        earlier: Vec<String>,
    ) -> Result<String, ReplicaError> {
        let (commit_id, state) = {
            let mut local = self.local.lock().unwrap_or_else(PoisonError::into_inner);
            local.set_aside.extend(earlier);
            local.commit_seq += 1;
            let commit_id = format!("{}-{}", self.client_id, local.commit_seq);
            local.outbox.push((commit_id.clone(), ops));
            local.rows_rev += 1;
            (commit_id, local.snapshot())
        };
        self.watch_tx.send_replace(state);
        Ok(commit_id)
    }

    fn query(&self, sql: &str, params: &[Value]) -> Result<Vec<Map<String, Value>>, ReplicaError> {
        let table = extract_table(sql)?;
        let alias = sql
            .split_once("_sync_version AS ")
            .and_then(|(_, rest)| rest.split([' ', ',']).next())
            .filter(|a| !a.is_empty())
            .unwrap_or("version");

        let mut local = self.local.lock().unwrap_or_else(PoisonError::into_inner);
        local
            .recorded_queries
            .push((sql.to_owned(), params.to_vec()));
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
                        if let Some(id) = values.get("id").and_then(Value::as_str) {
                            view.insert(id.to_owned(), values.clone());
                        }
                    }
                    RowOp::Patch { values, .. } => {
                        if let Some(id) = values.get("id").and_then(Value::as_str) {
                            let entry = view.entry(id.to_owned()).or_default();
                            for (k, v) in values {
                                entry.insert(k.clone(), v.clone());
                            }
                        }
                    }
                    RowOp::Delete { row_id, .. } => {
                        view.remove(row_id);
                    }
                }
            }
        }

        let mut rows: Vec<Map<String, Value>> = view
            .into_iter()
            .map(|(id, mut row)| {
                let version = local
                    .pulled
                    .get(&(table.to_owned(), id))
                    .map_or(Value::Null, |(_, v)| Value::from(*v));
                row.insert(alias.to_owned(), version);
                row
            })
            .collect();

        if sql.contains("WHERE id = ?1") {
            if let Some(id) = params.first().and_then(Value::as_str) {
                rows.retain(|r| text(r, "id") == id);
            }
        } else if sql.contains("WHERE room_id = ?1") {
            if let Some(room_id) = params.first().and_then(Value::as_str) {
                rows.retain(|r| text(r, "room_id") == room_id);
            }
            if sql.contains("created_at_ms < ?2") {
                if let (Some(before_ms), Some(before_id)) = (
                    params.get(1).and_then(Value::as_i64),
                    params.get(2).and_then(Value::as_str),
                ) {
                    rows.retain(|r| {
                        let ms = int(r, "created_at_ms").unwrap_or(0);
                        let id = text(r, "id");
                        ms < before_ms || (ms == before_ms && id < before_id)
                    });
                }
            }
        }

        if sql.contains("ORDER BY created_at_ms DESC") {
            rows.sort_by(|a, b| {
                int(b, "created_at_ms")
                    .unwrap_or(0)
                    .cmp(&int(a, "created_at_ms").unwrap_or(0))
                    .then_with(|| text(b, "id").cmp(text(a, "id")))
            });
        } else if sql.contains("ORDER BY created_at_ms ASC") {
            rows.sort_by(|a, b| {
                int(a, "created_at_ms")
                    .unwrap_or(0)
                    .cmp(&int(b, "created_at_ms").unwrap_or(0))
                    .then_with(|| text(a, "id").cmp(text(b, "id")))
            });
        }

        if let Some((_, tail)) = sql.rsplit_once("LIMIT ") {
            let token = tail.split_whitespace().next().unwrap_or("");
            let limit = if let Some(idx_str) = token.strip_prefix('?') {
                idx_str
                    .parse::<usize>()
                    .ok()
                    .and_then(|idx| idx.checked_sub(1))
                    .and_then(|idx| params.get(idx))
                    .and_then(Value::as_i64)
                    .and_then(|n| usize::try_from(n).ok())
            } else {
                token.parse::<usize>().ok()
            };
            if let Some(limit) = limit {
                rows.truncate(limit);
            }
        }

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
        if let Some(room_id) = unit.scopes.get("room") {
            local.window_rooms.insert(room_id.clone());
            local.revoked_rooms.remove(room_id);
        }
        if let Some(page_key) = unit.scopes.get("room_page") {
            local.window_pages.insert(page_key.clone());
            local.revoked_pages.remove(page_key);
        }
        local.units.insert(unit.scopes);
        Ok(())
    }

    fn set_window(&self, base: &WindowBase, units: &[String]) -> Result<(), ReplicaError> {
        let mut local = self.local.lock().unwrap_or_else(PoisonError::into_inner);
        let next: BTreeSet<String> = units.iter().cloned().collect();
        match base.variable.as_str() {
            "room" => {
                local.window_rooms = next.clone();
                local.revoked_rooms.retain(|r| next.contains(r));
                // Evict pulled rows of rooms removed from window.
                local
                    .pulled
                    .retain(|(table, _), (row, _)| match table.as_str() {
                        "rooms" => next.contains(text(row, "id")),
                        "room_members" => {
                            text(row, "actor_id") == self.actor_id
                                || next.contains(text(row, "room_id"))
                        }
                        _ => true,
                    });
            }
            "room_page" => {
                local.window_pages = next.clone();
                local.revoked_pages.retain(|p| next.contains(p));
                local
                    .pulled
                    .retain(|(table, _), (row, _)| match table.as_str() {
                        "room_messages" => next.contains(text(row, "page_key")),
                        _ => true,
                    });
            }
            _ => {}
        }
        Ok(())
    }

    fn window_state(&self, base: &WindowBase) -> Result<WindowState, ReplicaError> {
        let local = self.local.lock().unwrap_or_else(PoisonError::into_inner);
        let units = match base.variable.as_str() {
            "room" => local.window_rooms.iter().cloned().collect(),
            "room_page" => local.window_pages.iter().cloned().collect(),
            _ => Vec::new(),
        };
        Ok(WindowState {
            units,
            pending: Vec::new(),
        })
    }

    fn set_presence(&self, scope_key: &str, doc: Option<Value>) -> Result<(), ReplicaError> {
        if !self.is_online() {
            return Err(ReplicaError::NotSyncing);
        }
        let live: Vec<Arc<RoomsReplica>> = {
            let mut s = self
                .server
                .state
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            let peers = s.presence.entry(scope_key.to_owned()).or_default();
            peers.retain(|p| !(p.actor_id == self.actor_id && p.client_id == self.client_id));
            if let Some(doc) = doc {
                peers.push(Peer {
                    actor_id: self.actor_id.clone(),
                    client_id: self.client_id.clone(),
                    doc,
                });
            }
            s.replicas.iter().filter_map(|w| w.upgrade()).collect()
        };
        for r in live {
            r.bump_presence();
        }
        Ok(())
    }

    fn presence(&self, scope_key: &str) -> Result<Vec<Peer>, ReplicaError> {
        if !self.is_online() {
            return Ok(Vec::new());
        }
        let s = self
            .server
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        Ok(s.presence.get(scope_key).cloned().unwrap_or_default())
    }

    fn commit_with_blobs(
        &self,
        _blobs: Vec<BlobBody>,
        ops: Vec<RowOp>,
    ) -> Result<String, ReplicaError> {
        self.mutate(ops)
    }

    fn fetch_blob(&self, _blob: &str) -> Result<Vec<u8>, ReplicaError> {
        Err(ReplicaError::Client(
            "no blobs in rooms test server".to_owned(),
        ))
    }

    fn cached_blob(&self, _blob: &str) -> Result<Vec<u8>, ReplicaError> {
        Err(ReplicaError::Client(
            "no blobs in rooms test server".to_owned(),
        ))
    }

    fn delivery(&self, commit_id: &str) -> Result<Delivery, ReplicaError> {
        let local = self.local.lock().unwrap_or_else(PoisonError::into_inner);
        if local.outbox.iter().any(|(id, _)| id == commit_id) {
            return Ok(Delivery::Pending);
        }
        if local.applied.contains(commit_id) {
            return Ok(Delivery::Applied);
        }
        if let Some(refused) = local.refused.iter().find(|r| r.commit_id == commit_id) {
            return Ok(Delivery::Refused(refused.rejection.clone()));
        }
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
            .map(|(id, _)| id.clone())
            .collect();
        let refused = local
            .refused
            .iter()
            .filter(|rc| !local.set_aside.contains(&rc.commit_id))
            .filter(|rc| {
                rc.rows.iter().any(|(t, vals)| {
                    t == table && vals.get("id").and_then(Value::as_str) == Some(row_id)
                })
            })
            .map(|rc| Refusal {
                commit_id: rc.commit_id.clone(),
                rejection: rc.rejection.clone(),
            })
            .collect();
        Ok(RowWrites { pending, refused })
    }

    fn refused_commits(&self, table: &str) -> Result<Vec<RefusedCommit>, ReplicaError> {
        let local = self.local.lock().unwrap_or_else(PoisonError::into_inner);
        Ok(local
            .refused
            .iter()
            .filter(|rc| !local.set_aside.contains(&rc.commit_id))
            .filter(|rc| rc.rows.iter().any(|(t, _)| t == table))
            .cloned()
            .collect())
    }

    fn granted(&self, table: &str, variable: &str) -> Result<Vec<String>, ReplicaError> {
        if table == "rooms" && variable == "room" {
            let local = self.local.lock().unwrap_or_else(PoisonError::into_inner);
            return Ok(local.granted_rooms.iter().cloned().collect());
        }
        Ok(Vec::new())
    }

    fn revoked_units(&self, base: &WindowBase) -> Result<Vec<String>, ReplicaError> {
        let local = self.local.lock().unwrap_or_else(PoisonError::into_inner);
        match base.variable.as_str() {
            "room" => Ok(local.revoked_rooms.iter().cloned().collect()),
            "room_page" => Ok(local.revoked_pages.iter().cloned().collect()),
            _ => Ok(Vec::new()),
        }
    }

    fn upload_refusals(&self) -> Vec<UploadRefusal> {
        Vec::new()
    }

    fn blob_cache_bytes(&self) -> Result<u64, ReplicaError> {
        Ok(0)
    }

    fn remote_query(
        &self,
        operation_id: &str,
        params: Value,
    ) -> Result<Vec<Map<String, Value>>, ReplicaError> {
        if !self.is_online() {
            return Err(ReplicaError::NotSyncing);
        }
        if operation_id != ROOM_PAGE_QUERY_ID {
            return Err(ReplicaError::Remote {
                code: "operation.unknown".to_owned(),
                message: "unknown query".to_owned(),
                retryable: false,
            });
        }
        let page_key = params
            .get("pageKey")
            .and_then(Value::as_str)
            .ok_or_else(|| ReplicaError::Remote {
                code: "operation.invalid_request".to_owned(),
                message: "missing pageKey".to_owned(),
                retryable: false,
            })?;
        let before_ms = params
            .get("beforeMs")
            .and_then(Value::as_i64)
            .ok_or_else(|| ReplicaError::Remote {
                code: "operation.invalid_request".to_owned(),
                message: "missing beforeMs".to_owned(),
                retryable: false,
            })?;
        let before_id = params
            .get("beforeId")
            .and_then(Value::as_str)
            .ok_or_else(|| ReplicaError::Remote {
                code: "operation.invalid_request".to_owned(),
                message: "missing beforeId".to_owned(),
                retryable: false,
            })?;
        let page_size = params
            .get("pageSize")
            .and_then(Value::as_i64)
            .unwrap_or(10_000)
            .clamp(1, 10_000) as usize;

        let room_id = page_key.split_once('/').map_or("", |(r, _)| r);
        let s = self
            .server
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let member_key = format!("{room_id}/{}", self.actor_id);
        if !s.members.contains_key(&member_key) {
            return Err(ReplicaError::Remote {
                code: "sync.forbidden".to_owned(),
                message: "rooms.not_member".to_owned(),
                retryable: false,
            });
        }

        let mut rows: Vec<Map<String, Value>> = s
            .messages
            .values()
            .filter(|(r, _)| text(r, "page_key") == page_key)
            .filter(|(r, _)| {
                let ms = int(r, "created_at_ms").unwrap_or(0);
                let id = text(r, "id");
                ms < before_ms || (ms == before_ms && id < before_id)
            })
            .map(|(r, _)| r.clone())
            .collect();
        rows.sort_by(|a, b| {
            int(b, "created_at_ms")
                .cmp(&int(a, "created_at_ms"))
                .then_with(|| text(b, "id").cmp(text(a, "id")))
        });
        rows.truncate(page_size);
        Ok(rows)
    }

    fn remote_command(
        &self,
        operation_id: &str,
        request_id: &str,
        params: Value,
    ) -> Result<CommandResult, ReplicaError> {
        if !self.is_online() {
            return Err(ReplicaError::NotSyncing);
        }
        if operation_id != REMOVE_MEMBER_COMMAND {
            return Err(ReplicaError::Remote {
                code: "operation.unknown".to_owned(),
                message: "unknown command".to_owned(),
                retryable: false,
            });
        }

        let outcome = {
            let mut s = self
                .server
                .state
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            if let Some(cached) = s.command_cache.get(request_id) {
                let mut res = cached.clone();
                if let Ok(ref mut ok) = res {
                    ok.cached = true;
                }
                return res;
            }

            let res =
                run_remove_member(&mut s, &self.actor_id, &self.client_id, request_id, &params);
            s.command_cache.insert(request_id.to_owned(), res.clone());
            res
        };

        // Notify all connected replicas so a removed member immediately sees
        // revocation while connected!
        if outcome.is_ok() {
            let live: Vec<Arc<RoomsReplica>> = {
                let s = self
                    .server
                    .state
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner);
                s.replicas.iter().filter_map(|w| w.upgrade()).collect()
            };
            for r in live {
                if r.is_online() {
                    r.pull_only();
                }
            }
        }

        if self.drop_next_command_reply.swap(false, Ordering::SeqCst) {
            return Err(ReplicaError::Unheard {
                code: "transport.failed".to_owned(),
                message: "simulated dropped command reply".to_owned(),
                retryable: true,
            });
        }

        outcome
    }

    fn sync_now(&self) {
        let mut changed_server = false;
        let state = {
            let mut local = self.local.lock().unwrap_or_else(PoisonError::into_inner);
            if !local.online || local.closed {
                return;
            }
            let mut s = self
                .server
                .state
                .lock()
                .unwrap_or_else(PoisonError::into_inner);

            let outbox = std::mem::take(&mut local.outbox);
            for (commit_id, ops) in outbox {
                match validate_and_apply_commit(&mut s, &self.actor_id, &self.client_id, &ops) {
                    Ok(()) => {
                        local.applied.insert(commit_id);
                        changed_server = true;
                    }
                    Err(rejection) => {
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
                    }
                }
            }

            apply_pull(&s, &self.actor_id, &self.client_id, &mut local);
            local.rows_rev += 1;
            local.directory_rev += 1;
            local.snapshot()
        };
        self.watch_tx.send_replace(state);

        if changed_server {
            let others: Vec<Arc<RoomsReplica>> = {
                let s = self
                    .server
                    .state
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner);
                s.replicas
                    .iter()
                    .filter_map(|w| w.upgrade())
                    .filter(|r| !std::ptr::eq(Arc::as_ptr(r), self))
                    .collect()
            };
            for other in others {
                if other.is_online() {
                    other.pull_only();
                }
            }
        }
    }

    fn state(&self) -> ReplicaState {
        self.local
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .snapshot()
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

// ---------------------------------------------------------------------------
// Server validation, commands, reactions, and scoped pulls
// ---------------------------------------------------------------------------

fn run_remove_member(
    s: &mut ServerState,
    caller_actor: &str,
    caller_client: &str,
    request_id: &str,
    params: &Value,
) -> Result<CommandResult, ReplicaError> {
    let Some(room_id) = params
        .get("roomId")
        .and_then(Value::as_str)
        .filter(|v| !v.is_empty())
    else {
        return Err(ReplicaError::Remote {
            code: "operation.invalid_request".to_owned(),
            message: "operation.invalid_request".to_owned(),
            retryable: false,
        });
    };
    let Some(actor_id) = params
        .get("actorId")
        .and_then(Value::as_str)
        .filter(|v| !v.is_empty())
    else {
        return Err(ReplicaError::Remote {
            code: "operation.invalid_request".to_owned(),
            message: "operation.invalid_request".to_owned(),
            retryable: false,
        });
    };
    let Some(expected_added_at_ms) = params.get("expectedAddedAtMs").and_then(Value::as_i64) else {
        return Err(ReplicaError::Remote {
            code: "operation.invalid_request".to_owned(),
            message: "operation.invalid_request".to_owned(),
            retryable: false,
        });
    };

    let caller_is_person = s
        .actors
        .get(caller_actor)
        .is_some_and(|a| a.kind == "person");
    let own_key = format!("{room_id}/{caller_actor}");
    let is_owner = caller_is_person
        && s.members
            .get(&own_key)
            .is_some_and(|(m, _)| text(m, "role") == "owner");
    if !is_owner {
        return Err(ReplicaError::Remote {
            code: "operation.forbidden".to_owned(),
            message: "rooms.remove_member.not_owner".to_owned(),
            retryable: false,
        });
    }
    if actor_id == caller_actor {
        return Err(ReplicaError::Remote {
            code: "operation.forbidden".to_owned(),
            message: "rooms.remove_member.self".to_owned(),
            retryable: false,
        });
    }
    let target_key = format!("{room_id}/{actor_id}");
    let Some((target, _)) = s.members.get(&target_key) else {
        return Err(ReplicaError::Remote {
            code: "operation.forbidden".to_owned(),
            message: "rooms.remove_member.not_member".to_owned(),
            retryable: false,
        });
    };
    if text(target, "role") == "owner" {
        return Err(ReplicaError::Remote {
            code: "operation.forbidden".to_owned(),
            message: "rooms.remove_member.owner".to_owned(),
            retryable: false,
        });
    }
    if int(target, "added_at_ms") != Some(expected_added_at_ms) {
        return Err(ReplicaError::Remote {
            code: "operation.forbidden".to_owned(),
            message: "rooms.member_changed".to_owned(),
            retryable: false,
        });
    }

    // Remove from rooms.invite and delete room_members row in one transaction.
    s.members.remove(&target_key);
    if let Some((room_row, _)) = s.rooms.get(room_id).cloned() {
        let invite: Vec<String> = parse_string_array(&room_row, "invite")
            .unwrap_or_default()
            .into_iter()
            .filter(|a| a != actor_id)
            .collect();
        let mut updated = room_row;
        updated.insert(
            "invite".to_owned(),
            Value::String(serde_json::to_string(&invite).unwrap_or_else(|_| "[]".to_owned())),
        );
        updated.insert("author_actor".to_owned(), Value::from(caller_actor));
        updated.insert("author_client".to_owned(), Value::from(caller_client));
        s.seq += 1;
        let ver = s.seq;
        s.rooms.insert(room_id.to_owned(), (updated, ver));
    }

    // Also clear any presence of the removed actor in this room.
    if let Some(peers) = s.presence.get_mut(&format!("room:{room_id}")) {
        peers.retain(|p| p.actor_id != actor_id);
    }

    s.seq += 1;
    Ok(CommandResult {
        request_id: request_id.to_owned(),
        commit_seq: Some(s.seq),
        cached: false,
    })
}

fn validate_and_apply_commit(
    s: &mut ServerState,
    caller_actor: &str,
    caller_client: &str,
    ops: &[RowOp],
) -> Result<(), Rejection> {
    // Check forced test refusals first.
    for (table, needle, rej) in &s.forced_refusals {
        if ops.iter().any(|op| {
            op_table(op) == table
                && match op {
                    RowOp::Upsert { values, .. } | RowOp::Patch { values, .. } => {
                        Value::Object(values.clone()).to_string().contains(needle)
                    }
                    RowOp::Delete { row_id, .. } => row_id.contains(needle),
                }
        }) {
            return Err(rej.clone());
        }
    }

    // Check optimistic concurrency base_version conflicts.
    for op in ops {
        if let Some(expected) = op_base_version(op) {
            if let Some(id) = op_row_id(op) {
                let current = match op_table(op) {
                    "rooms" => s.rooms.get(id).map_or(0, |(_, v)| *v),
                    "room_members" => s.members.get(id).map_or(0, |(_, v)| *v),
                    "room_messages" => s.messages.get(id).map_or(0, |(_, v)| *v),
                    _ => expected,
                };
                if current != expected {
                    return Err(Rejection::new(CONFLICT, "the row changed on the server"));
                }
            }
        }
    }

    let caller_actor_rec = s.actors.get(caller_actor);
    let caller_kind = caller_actor_rec.map(|a| a.kind.as_str()).unwrap_or("tool");

    // Pre-scan rooms inserted or updated in this commit.
    let mut inserted_rooms: BTreeMap<String, Map<String, Value>> = BTreeMap::new();
    let mut upserted_rooms: BTreeMap<String, Map<String, Value>> = BTreeMap::new();
    for op in ops {
        if let RowOp::Upsert { table, values, .. } = op {
            if table == "rooms" {
                let id = text(values, "id");
                if !s.rooms.contains_key(id) {
                    inserted_rooms.insert(id.to_owned(), values.clone());
                }
                upserted_rooms.insert(id.to_owned(), values.clone());
            }
        }
    }

    // Validate every op before mutating server state (atomic commit).
    for op in ops {
        match op_table(op) {
            "rooms" => check_room_op(s, op, ops, caller_actor, caller_client, caller_kind)?,
            "room_members" => check_room_member_op(
                s,
                op,
                &inserted_rooms,
                caller_actor,
                caller_client,
                caller_kind,
            )?,
            "room_messages" => check_room_message_op(
                s,
                op,
                &inserted_rooms,
                &upserted_rooms,
                caller_actor,
                caller_client,
                caller_kind,
            )?,
            _ => {}
        }
    }

    // Apply all ops and collect durable reactions.
    let mut invited_reactions: Vec<(String, Vec<String>, String)> = Vec::new();
    let mut leave_reactions: Vec<(String, String)> = Vec::new();
    let mut activity_reactions: BTreeMap<String, i64> = BTreeMap::new();

    for op in ops {
        match op {
            RowOp::Upsert { table, values, .. } => {
                let id = text(values, "id").to_owned();
                s.seq += 1;
                let ver = s.seq;
                match table.as_str() {
                    "rooms" => {
                        let prev_invite = s
                            .rooms
                            .get(&id)
                            .and_then(|(r, _)| parse_string_array(r, "invite"))
                            .unwrap_or_default();
                        let next_invite = parse_string_array(values, "invite").unwrap_or_default();
                        let newly_invited: Vec<String> = next_invite
                            .into_iter()
                            .filter(|a| !prev_invite.contains(a))
                            .collect();
                        if !newly_invited.is_empty() {
                            invited_reactions.push((
                                id.clone(),
                                newly_invited,
                                caller_actor.to_owned(),
                            ));
                        }
                        s.rooms.insert(id, (values.clone(), ver));
                    }
                    "room_members" => {
                        s.members.insert(id, (values.clone(), ver));
                    }
                    "room_messages" => {
                        let room_id = text(values, "room_id").to_owned();
                        if let Some(at_ms) = int(values, "created_at_ms") {
                            let entry = activity_reactions.entry(room_id).or_insert(at_ms);
                            if at_ms > *entry {
                                *entry = at_ms;
                            }
                        }
                        s.messages.insert(id, (values.clone(), ver));
                    }
                    _ => {}
                }
            }
            RowOp::Delete { table, row_id, .. } => {
                if table == "room_members" {
                    if let Some((removed, _)) = s.members.remove(row_id) {
                        leave_reactions.push((
                            text(&removed, "room_id").to_owned(),
                            text(&removed, "actor_id").to_owned(),
                        ));
                    }
                }
            }
            RowOp::Patch { .. } => {}
        }
    }

    // Reaction: room.members (materialize invited members with strictly monotonic added_at_ms).
    if s.defer_member_reactions {
        s.pending_member_reactions.extend(invited_reactions);
    } else {
        materialize_member_reactions(s, invited_reactions);
    }

    // Reaction: room.leave (strip departed member from rooms.invite).
    for (room_id, actor_id) in leave_reactions {
        if let Some((mut room_row, _)) = s.rooms.get(&room_id).cloned() {
            let invite: Vec<String> = parse_string_array(&room_row, "invite")
                .unwrap_or_default()
                .into_iter()
                .filter(|a| a != &actor_id)
                .collect();
            room_row.insert(
                "invite".to_owned(),
                Value::String(serde_json::to_string(&invite).unwrap_or_else(|_| "[]".to_owned())),
            );
            room_row.insert("author_actor".to_owned(), Value::from(SERVICE_ACTOR));
            room_row.insert("author_client".to_owned(), Value::from(SERVICE_CLIENT));
            s.seq += 1;
            let ver = s.seq;
            s.rooms.insert(room_id, (room_row, ver));
        }
    }

    // Reaction: room.last_activity (bump rooms.last_activity_ms monotonically).
    for (room_id, at_ms) in activity_reactions {
        if let Some((mut room_row, _)) = s.rooms.get(&room_id).cloned() {
            let current = int(&room_row, "last_activity_ms").unwrap_or(0);
            if at_ms > current {
                room_row.insert("last_activity_ms".to_owned(), Value::from(at_ms));
                room_row.insert("author_actor".to_owned(), Value::from(SERVICE_ACTOR));
                room_row.insert("author_client".to_owned(), Value::from(SERVICE_CLIENT));
                s.seq += 1;
                let ver = s.seq;
                s.rooms.insert(room_id, (room_row, ver));
            }
        }
    }

    Ok(())
}

fn check_authorship(
    row: &Map<String, Value>,
    caller_actor: &str,
    caller_client: &str,
) -> Result<(), Rejection> {
    if text(row, "author_actor") != caller_actor || text(row, "author_client") != caller_client {
        return Err(Rejection::new("rooms.forged_author", "rooms.forged_author"));
    }
    Ok(())
}

fn check_room_op(
    s: &ServerState,
    op: &RowOp,
    all_ops: &[RowOp],
    caller_actor: &str,
    caller_client: &str,
    caller_kind: &str,
) -> Result<(), Rejection> {
    let RowOp::Upsert { values: row, .. } = op else {
        return Err(Rejection::new(
            "rooms.delete_refused",
            "rooms.delete_refused",
        ));
    };
    check_authorship(row, caller_actor, caller_client)?;

    let room_id = text(row, "id");
    let stored = s.rooms.get(room_id).map(|(r, _)| r);

    if let Some(stored) = stored {
        // Update of existing room: owner person only.
        let own_key = format!("{room_id}/{caller_actor}");
        let is_owner = caller_kind == "person"
            && s.members
                .get(&own_key)
                .is_some_and(|(m, _)| text(m, "role") == "owner");
        if !is_owner {
            return Err(Rejection::new("rooms.owner_only", "rooms.owner_only"));
        }
        if row.get("entry_id") != stored.get("entry_id")
            || text(row, "created_by_actor") != text(stored, "created_by_actor")
            || text(row, "created_by_client") != text(stored, "created_by_client")
            || int(row, "created_at_ms") != int(stored, "created_at_ms")
            || int(row, "last_activity_ms") != int(stored, "last_activity_ms")
        {
            return Err(Rejection::new(
                "rooms.field_immutable",
                "rooms.field_immutable",
            ));
        }
        validate_title(text(row, "title")).map_err(|c| Rejection::new(c, c))?;
        let Some(archived) = row.get("archived").and_then(Value::as_bool) else {
            return Err(Rejection::new("rooms.archived", "rooms.archived"));
        };
        let after_invite = parse_string_array(row, "invite")
            .ok_or_else(|| Rejection::new("rooms.invalid_invite", "rooms.invalid_invite"))?;
        let before_invite = parse_string_array(stored, "invite").unwrap_or_default();

        let member_roles: BTreeMap<String, String> = s
            .members
            .values()
            .filter(|(m, _)| text(m, "room_id") == room_id)
            .map(|(m, _)| (text(m, "actor_id").to_owned(), text(m, "role").to_owned()))
            .collect();

        for actor_id in &after_invite {
            if member_roles.get(actor_id).map(String::as_str) == Some("owner") {
                return Err(Rejection::new(
                    "rooms.invalid_invite",
                    "rooms.invalid_invite",
                ));
            }
        }
        for prev in &before_invite {
            if !after_invite.contains(prev) && member_roles.contains_key(prev) {
                return Err(Rejection::new(
                    "rooms.remove_via_command",
                    "rooms.remove_via_command",
                ));
            }
        }
        let added: Vec<&String> = after_invite
            .iter()
            .filter(|a| !before_invite.contains(*a))
            .collect();
        if !added.is_empty() {
            if archived {
                return Err(Rejection::new("rooms.archived", "rooms.archived"));
            }
            for actor_id in added {
                let valid = s
                    .actors
                    .get(actor_id)
                    .is_some_and(|a| a.kind == "person" || a.kind == "agent");
                if !valid {
                    return Err(Rejection::new("rooms.unknown_actor", "rooms.unknown_actor"));
                }
            }
        }
        let mut total: BTreeSet<&str> = member_roles.keys().map(String::as_str).collect();
        total.extend(after_invite.iter().map(String::as_str));
        if total.len() > LIMITS.max_members {
            return Err(Rejection::new(
                "rooms.invalid_invite",
                "rooms.invalid_invite",
            ));
        }
        return Ok(());
    }

    // Insert of a new room.
    if text(row, "created_by_actor") != caller_actor
        || text(row, "created_by_client") != caller_client
    {
        return Err(Rejection::new("rooms.forged_author", "rooms.forged_author"));
    }
    if caller_kind != "person" {
        return Err(Rejection::new(
            "rooms.agent_cannot_create",
            "rooms.agent_cannot_create",
        ));
    }
    if !valid_room_id(room_id, caller_client) {
        return Err(Rejection::new("rooms.invalid_id", "rooms.invalid_id"));
    }
    if row.get("archived") != Some(&Value::Bool(false)) {
        return Err(Rejection::new("rooms.archived", "rooms.archived"));
    }
    validate_title(text(row, "title")).map_err(|c| Rejection::new(c, c))?;
    let (Some(created_at), Some(last_activity)) =
        (int(row, "created_at_ms"), int(row, "last_activity_ms"))
    else {
        return Err(Rejection::new(
            "rooms.field_immutable",
            "rooms.field_immutable",
        ));
    };
    if last_activity < created_at {
        return Err(Rejection::new(
            "rooms.field_immutable",
            "rooms.field_immutable",
        ));
    }
    if let Some(entry_id) = row.get("entry_id").and_then(Value::as_str) {
        if !is_ulid(entry_id) {
            return Err(Rejection::new("rooms.invalid_entry", "rooms.invalid_entry"));
        }
        let has_read = s.actors.get(caller_actor).is_some_and(|a| a.has_file_read);
        let live_file = s
            .files
            .get(entry_id)
            .is_some_and(|f| text(f, "kind") == "file" && text(f, "lifecycle") == "live");
        if !has_read || !live_file {
            return Err(Rejection::new("rooms.invalid_entry", "rooms.invalid_entry"));
        }
    }
    let invite = parse_string_array(row, "invite")
        .ok_or_else(|| Rejection::new("rooms.invalid_invite", "rooms.invalid_invite"))?;
    if invite.iter().any(|a| a == caller_actor) || 1 + invite.len() > LIMITS.max_members {
        return Err(Rejection::new(
            "rooms.invalid_invite",
            "rooms.invalid_invite",
        ));
    }
    for actor_id in &invite {
        let valid = s
            .actors
            .get(actor_id)
            .is_some_and(|a| a.kind == "person" || a.kind == "agent");
        if !valid {
            return Err(Rejection::new("rooms.unknown_actor", "rooms.unknown_actor"));
        }
    }
    let has_owner_member = all_ops.iter().any(|o| {
        matches!(o, RowOp::Upsert { table, values, .. }
            if table == "room_members"
                && text(values, "room_id") == room_id
                && text(values, "actor_id") == caller_actor
                && text(values, "role") == "owner")
    });
    if !has_owner_member {
        return Err(Rejection::new(
            "rooms.missing_owner_member",
            "rooms.missing_owner_member",
        ));
    }
    Ok(())
}

fn check_room_member_op(
    s: &ServerState,
    op: &RowOp,
    inserted_rooms: &BTreeMap<String, Map<String, Value>>,
    caller_actor: &str,
    caller_client: &str,
    caller_kind: &str,
) -> Result<(), Rejection> {
    match op {
        RowOp::Delete { row_id, .. } => {
            let Some((stored, _)) = s.members.get(row_id) else {
                return Err(Rejection::new(
                    "rooms.member_write_refused",
                    "rooms.member_write_refused",
                ));
            };
            if text(stored, "actor_id") == caller_actor {
                if text(stored, "role") == "owner" {
                    return Err(Rejection::new(
                        "rooms.owner_cannot_leave",
                        "rooms.owner_cannot_leave",
                    ));
                }
                return Ok(());
            }
            Err(Rejection::new(
                "rooms.member_write_refused",
                "rooms.member_write_refused",
            ))
        }
        RowOp::Upsert { values: row, .. } => {
            check_authorship(row, caller_actor, caller_client)?;
            let id = text(row, "id");
            if let Some((stored, _)) = s.members.get(id) {
                if text(stored, "actor_id") != caller_actor || text(row, "actor_id") != caller_actor
                {
                    return Err(Rejection::new(
                        "rooms.member_write_refused",
                        "rooms.member_write_refused",
                    ));
                }
                if text(row, "room_id") != text(stored, "room_id")
                    || text(row, "role") != text(stored, "role")
                    || text(row, "added_by_actor") != text(stored, "added_by_actor")
                    || int(row, "added_at_ms") != int(stored, "added_at_ms")
                {
                    return Err(Rejection::new(
                        "rooms.field_immutable",
                        "rooms.field_immutable",
                    ));
                }
                return Ok(());
            }

            let room_id = text(row, "room_id");
            let actor_id = text(row, "actor_id");
            if !valid_id_segment(room_id)
                || !valid_id_segment(actor_id)
                || id != format!("{room_id}/{actor_id}")
            {
                return Err(Rejection::new("rooms.invalid_id", "rooms.invalid_id"));
            }
            if caller_kind != "person"
                || actor_id != caller_actor
                || text(row, "role") != "owner"
                || text(row, "added_by_actor") != caller_actor
                || row.get("read_until").is_some_and(|v| !v.is_null())
                || int(row, "added_at_ms").is_none()
                || !inserted_rooms.contains_key(room_id)
            {
                return Err(Rejection::new(
                    "rooms.member_write_refused",
                    "rooms.member_write_refused",
                ));
            }
            Ok(())
        }
        RowOp::Patch { .. } => Err(Rejection::new(
            "rooms.member_write_refused",
            "rooms.member_write_refused",
        )),
    }
}

fn check_room_message_op(
    s: &ServerState,
    op: &RowOp,
    inserted_rooms: &BTreeMap<String, Map<String, Value>>,
    upserted_rooms: &BTreeMap<String, Map<String, Value>>,
    caller_actor: &str,
    caller_client: &str,
    caller_kind: &str,
) -> Result<(), Rejection> {
    let RowOp::Upsert { values: row, .. } = op else {
        return Err(Rejection::new(
            "rooms.message_immutable",
            "rooms.message_immutable",
        ));
    };
    let id = text(row, "id");
    if s.messages.contains_key(id) {
        return Err(Rejection::new(
            "rooms.message_immutable",
            "rooms.message_immutable",
        ));
    }
    check_authorship(row, caller_actor, caller_client)?;
    if (caller_kind != "person" && caller_kind != "agent")
        || text(row, "author_kind") != caller_kind
    {
        return Err(Rejection::new("rooms.forged_author", "rooms.forged_author"));
    }
    if !is_ulid(id) {
        return Err(Rejection::new("rooms.invalid_id", "rooms.invalid_id"));
    }
    let room_id = text(row, "room_id");
    let room = upserted_rooms
        .get(room_id)
        .or_else(|| s.rooms.get(room_id).map(|(r, _)| r))
        .ok_or_else(|| Rejection::new("rooms.not_member", "rooms.not_member"))?;

    let mut member_roles: BTreeMap<String, String> = s
        .members
        .values()
        .filter(|(m, _)| text(m, "room_id") == room_id)
        .map(|(m, _)| (text(m, "actor_id").to_owned(), text(m, "role").to_owned()))
        .collect();
    if inserted_rooms.contains_key(room_id) {
        member_roles.insert(caller_actor.to_owned(), "owner".to_owned());
    }
    // The author must still be a current member (not merely listed in rooms.invite).
    if !member_roles.contains_key(caller_actor) {
        return Err(Rejection::new("rooms.not_member", "rooms.not_member"));
    }
    if room.get("archived") == Some(&Value::Bool(true)) {
        return Err(Rejection::new("rooms.archived", "rooms.archived"));
    }

    // Addressees may be current members or stand in the room's `rooms.invite` in the
    // commit's candidate state (their `room_members` row is written a moment after).
    let mut addressee_roles = member_roles;
    for invited in parse_string_array(room, "invite").unwrap_or_default() {
        let role = s.actors.get(&invited).map_or("person", |a| {
            if a.kind == "agent" {
                "agent"
            } else {
                "person"
            }
        });
        addressee_roles
            .entry(invited)
            .or_insert_with(|| role.to_owned());
    }

    let (Some(created_at), Some(room_created_at)) =
        (int(row, "created_at_ms"), int(room, "created_at_ms"))
    else {
        return Err(Rejection::new(
            "rooms.invalid_page_key",
            "rooms.invalid_page_key",
        ));
    };
    let msg_month = utc_month(created_at);
    let room_month = utc_month(room_created_at);
    let now_month = utc_month(s.now_ms);
    if text(row, "page_key") != format!("{room_id}/{msg_month}")
        || msg_month < room_month
        || msg_month > now_month
    {
        return Err(Rejection::new(
            "rooms.invalid_page_key",
            "rooms.invalid_page_key",
        ));
    }

    let to_actors = parse_string_array(row, "to_actors")
        .ok_or_else(|| Rejection::new("rooms.invalid_addressees", "rooms.invalid_addressees"))?;
    if to_actors.len() > LIMITS.max_members {
        return Err(Rejection::new(
            "rooms.invalid_addressees",
            "rooms.invalid_addressees",
        ));
    }
    if to_actors.iter().any(|a| a == caller_actor) {
        return Err(Rejection::new(
            "rooms.self_addressed",
            "rooms.self_addressed",
        ));
    }
    for target in &to_actors {
        let Some(role) = addressee_roles.get(target) else {
            return Err(Rejection::new(
                "rooms.addressee_not_member",
                "rooms.addressee_not_member",
            ));
        };
        if caller_kind == "agent"
            && (role == "agent" || s.actors.get(target).is_some_and(|a| a.kind == "agent"))
        {
            return Err(Rejection::new(
                "rooms.agent_cannot_address_agent",
                "rooms.agent_cannot_address_agent",
            ));
        }
    }

    if let Some(reply_to) = row.get("reply_to_id").and_then(Value::as_str) {
        if !is_ulid(reply_to) || reply_to == id {
            return Err(Rejection::new(
                "rooms.invalid_reply_target",
                "rooms.invalid_reply_target",
            ));
        }
        let target_msg = s.messages.get(reply_to).map(|(m, _)| m);
        if target_msg.is_none_or(|m| text(m, "room_id") != room_id) {
            return Err(Rejection::new(
                "rooms.invalid_reply_target",
                "rooms.invalid_reply_target",
            ));
        }
    }

    validate_body(text(row, "body")).map_err(|c| Rejection::new(c, c))?;

    if let Some(meta) = row.get("metadata").filter(|v| !v.is_null()) {
        let parsed = match meta {
            Value::String(raw) => serde_json::from_str::<Value>(raw)
                .map_err(|_| Rejection::new("rooms.metadata_invalid", "rooms.metadata_invalid"))?,
            other => other.clone(),
        };
        validate_metadata(&parsed).map_err(|c| Rejection::new(c, c))?;
    }

    Ok(())
}

fn apply_pull(s: &ServerState, actor_id: &str, client_id: &str, local: &mut LocalState) {
    let member_rooms: BTreeSet<String> = s
        .members
        .values()
        .filter(|(m, _)| text(m, "actor_id") == actor_id)
        .map(|(m, _)| text(m, "room_id").to_owned())
        .collect();

    // Update revoked units for subscribed rooms/pages this actor no longer holds.
    local.revoked_rooms.clear();
    for room_id in &local.window_rooms {
        if !member_rooms.contains(room_id) && !is_pregranted_for(s, client_id, room_id) {
            local.revoked_rooms.insert(room_id.clone());
        }
    }
    local.revoked_pages.clear();
    for pk in &local.window_pages {
        let rid = pk.split_once('/').map_or("", |(r, _)| r);
        if !member_rooms.contains(rid) && !is_pregranted_for(s, client_id, rid) {
            local.revoked_pages.insert(pk.clone());
        }
    }

    // Compute granted rooms: member rooms + pre-granted unused `<clientId>.<n>`.
    local.granted_rooms = member_rooms.clone();
    if s.actors.get(actor_id).is_some_and(|a| a.kind == "person") {
        let prefix = format!("{client_id}.");
        let next = s
            .rooms
            .keys()
            .filter_map(|id| id.strip_prefix(&prefix)?.parse::<u64>().ok())
            .max()
            .unwrap_or(0)
            + 1;
        for n in next..next + (LIMITS.unused_ids_window as u64) {
            local.granted_rooms.insert(format!("{prefix}{n}"));
        }
    }

    let mut pulled: BTreeMap<(String, String), (Map<String, Value>, i64)> = BTreeMap::new();

    // Directory actors (`dir:{domain}`).
    for (id, actor) in &s.actors {
        pulled.insert(
            ("actors".to_owned(), id.clone()),
            (
                json_obj(json!({
                    "id": id,
                    "kind": actor.kind,
                    "display_name": actor.display_name,
                    "dir": s.domain,
                })),
                1,
            ),
        );
    }

    // File entries.
    for (id, file) in &s.files {
        pulled.insert(("files_entries".to_owned(), id.clone()), (file.clone(), 1));
    }

    // Scoped rooms (`room:{roomId}`).
    for (id, (row, ver)) in &s.rooms {
        if member_rooms.contains(id) && local.window_rooms.contains(id) {
            pulled.insert(("rooms".to_owned(), id.clone()), (row.clone(), *ver));
        }
    }

    // Scoped room_members (`room_member:{actorId}` + `room:{roomId}`).
    let subscribed_self = local
        .units
        .iter()
        .any(|u| u.get("room_member").is_some_and(|v| v == actor_id));
    for (id, (row, ver)) in &s.members {
        let row_actor = text(row, "actor_id");
        let row_room = text(row, "room_id");
        let own_membership = subscribed_self && row_actor == actor_id;
        let room_member = member_rooms.contains(row_room) && local.window_rooms.contains(row_room);
        if own_membership || room_member {
            pulled.insert(("room_members".to_owned(), id.clone()), (row.clone(), *ver));
        }
    }

    // Scoped room_messages (`room_page:{pageKey}`).
    for (id, (row, ver)) in &s.messages {
        let row_room = text(row, "room_id");
        let row_pk = text(row, "page_key");
        if member_rooms.contains(row_room) && local.window_pages.contains(row_pk) {
            pulled.insert(
                ("room_messages".to_owned(), id.clone()),
                (row.clone(), *ver),
            );
        }
    }

    local.pulled = pulled;
}

fn is_pregranted_for(s: &ServerState, client_id: &str, room_id: &str) -> bool {
    let prefix = format!("{client_id}.");
    let Some(n) = room_id
        .strip_prefix(&prefix)
        .and_then(|v| v.parse::<u64>().ok())
    else {
        return false;
    };
    let next = s
        .rooms
        .keys()
        .filter_map(|id| id.strip_prefix(&prefix)?.parse::<u64>().ok())
        .max()
        .unwrap_or(0)
        + 1;
    n >= next && n < next + (LIMITS.unused_ids_window as u64)
}

fn op_table(op: &RowOp) -> &str {
    match op {
        RowOp::Upsert { table, .. } | RowOp::Patch { table, .. } | RowOp::Delete { table, .. } => {
            table
        }
    }
}

fn op_row_id(op: &RowOp) -> Option<&str> {
    match op {
        RowOp::Upsert { values, .. } | RowOp::Patch { values, .. } => {
            values.get("id").and_then(Value::as_str)
        }
        RowOp::Delete { row_id, .. } => Some(row_id),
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
            let mut m = Map::new();
            m.insert("id".to_owned(), Value::from(row_id.as_str()));
            (table.clone(), m)
        }
    }
}

fn parse_string_array(row: &Map<String, Value>, col: &str) -> Option<Vec<String>> {
    let parsed = match row.get(col)? {
        Value::String(raw) => serde_json::from_str::<Value>(raw).ok()?,
        other => other.clone(),
    };
    let items = parsed.as_array()?;
    let mut seen = BTreeSet::new();
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let s = item.as_str()?;
        if s.is_empty() || !seen.insert(s.to_owned()) {
            return None;
        }
        out.push(s.to_owned());
    }
    Some(out)
}

fn text<'a>(row: &'a Map<String, Value>, col: &str) -> &'a str {
    row.get(col).and_then(Value::as_str).unwrap_or("")
}

fn int(row: &Map<String, Value>, col: &str) -> Option<i64> {
    match row.get(col)? {
        Value::Number(n) => n.as_i64(),
        Value::String(s) => s.parse().ok(),
        _ => None,
    }
}

fn json_obj(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(m) => m,
        _ => Map::new(),
    }
}

fn extract_table(sql: &str) -> Result<&str, ReplicaError> {
    let bytes = sql.as_bytes();
    let mut start = None;
    for i in 0..bytes.len() {
        if bytes[i..].len() < 5 {
            break;
        }
        let boundary = i == 0 || bytes[i - 1].is_ascii_whitespace();
        if boundary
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

fn live_replicas(s: &mut ServerState) -> Vec<Arc<RoomsReplica>> {
    s.replicas.retain(|w| w.strong_count() > 0);
    s.replicas.iter().filter_map(|w| w.upgrade()).collect()
}

fn materialize_member_reactions(
    s: &mut ServerState,
    invited_reactions: Vec<(String, Vec<String>, String)>,
) {
    for (room_id, actors, added_by) in invited_reactions {
        for actor_id in actors {
            let member_id = format!("{room_id}/{actor_id}");
            if s.members.contains_key(&member_id) {
                continue;
            }
            let Some(actor) = s.actors.get(&actor_id) else {
                continue;
            };
            let role = if actor.kind == "agent" {
                "agent"
            } else {
                "person"
            };
            let floor = s.added_at_floor.get(&member_id).copied();
            let added_at_ms = match floor {
                Some(prev) => s.now_ms.max(prev + 1),
                None => s.now_ms,
            };
            s.added_at_floor.insert(member_id.clone(), added_at_ms);
            s.seq += 1;
            let ver = s.seq;
            s.members.insert(
                member_id.clone(),
                (
                    json_obj(json!({
                        "id": member_id,
                        "room_id": room_id,
                        "actor_id": actor_id,
                        "role": role,
                        "added_by_actor": added_by,
                        "added_at_ms": added_at_ms,
                        "read_until": null,
                        "author_actor": SERVICE_ACTOR,
                        "author_client": SERVICE_CLIENT,
                    })),
                    ver,
                ),
            );
        }
    }
}
