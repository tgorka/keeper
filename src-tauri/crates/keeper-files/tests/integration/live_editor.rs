//! End-to-end integration tests for story 6.6 ("Several people edit one file at once",
//! C6-REQ-14, C6-REQ-15, CV/AD-12) over TWO real SQLite `SyncularReplica` instances and a real
//! HTTP + WebSocket SSP2 test server whose rules mirror `keeper-hq`'s `server/src/files/live.ts`
//! and are verified against every case in `syncular/files-live.vectors.json`.
//!
//! Covers:
//! 1. Contract vector parity: all 20 cases of `syncular/files-live.vectors.json` against the
//!    stand-in's rules.
//! 2. Two real SQLite clients editing concurrently at the exact same offset -> identical text.
//! 3. Offline and back (disconnect while both edit, plus server idle-close while offline ->
//!    reopen + diff merge -> zero letters lost).
//! 4. Per-client Undo (A edits, B edits at same place, A undoes -> only A's edit is undone).
//! 5. Hand-over in BOTH directions with unsaved text (ordinary -> live and live -> ordinary).
//! 6. Outside change (`files.put` / agent edit on disk) merged in by server without conflict copy.
//! 7. Reader watches live edits & presence cursors, refused on write (`files_live.not_editor`).
//! 8. Agent refused (`files_live.agent_refused`) on server AND `FilesModule` runtime.
//! 9. Role removal while typing (editor downgraded -> push refused & scope revoked -> read-only).
//! 10. `files_live.no_eligible_writer` (opener + last editor lose role -> stays open & unsaved ->
//!     third editor sees `no_eligible_writer` and saves via `files.live_checkpoint`).
//! 11. Server that does not know live files (`operation.unknown`) -> `Unsupported` (nothing shown).
//! 12. Ephemeral WebSocket presence cursors with display names from domain `actors` directory.
//! 13. 400 KiB file measurement: whole-state push vs coalesced incremental delta push.
//! 14. Privacy: zero file characters in tracing logs or settings rows.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use keeper_files::live_editor::{
    compute_three_way_splices, now_ms, sha256_content_id, LiveCrdtDoc, LiveSession,
    DEFAULT_COALESCE_WINDOW,
};
use keeper_files_api::live_file::{
    LiveJoinStatus, LiveRole, LiveTextSplice, LiveUnsavedDraft, FILES_LIVE_LIMITS,
};
use keeper_ports::transfer::StoreSlot;
use keeper_ports::{Link, LinkState, Replica, ReplicaSpec, Source, Unit};
use keeper_replica::SyncularReplica;
use serde_json::{json, Value};
use ssp2::decode::WIRE_VERSION;
use ssp2::model::{
    Change, EchoStatus, Frame, LiveStatus, Message, MsgKind, Op, OpResult, PushStatus, SubStatus,
};
use ssp2::primitives::Writer;
use ssp2::registration::{echo_digest, unit_id, UnitEcho};
use ssp2::segment::{
    decode_sparse_row, encode_row, encode_rows_segment, Column, ColumnType, ColumnValue,
    RowsSegment, SegmentRow, SparseSlot,
};
use ssp2::{decode_message, encode_message};
use tempfile::TempDir;
use tungstenite::Message as WsMessage;
use yrs::updates::decoder::Decode;
use yrs::{Doc, GetString, OffsetKind, Options, ReadTxn, StateVector, Text, Transact, Update};

/// Pages on a tablet, over the same stand-in server (keeperbook 4.1).
#[path = "live_pages.rs"]
mod pages;

// ---------------------------------------------------------------------------
// Server-side Yjs helpers (mirroring @syncular/crdt-yjs & server/src/files/live.ts)
// ---------------------------------------------------------------------------

fn server_seed_yjs(text: &str) -> Vec<u8> {
    let doc = Doc::with_options(Options {
        offset_kind: OffsetKind::Utf16,
        ..Options::default()
    });
    if !text.is_empty() {
        let ytext = doc.get_or_insert_text("text");
        let mut txn = doc.transact_mut();
        ytext.insert(&mut txn, 0, text);
    }
    let bytes = doc
        .transact()
        .encode_state_as_update_v1(&StateVector::default());
    bytes
}

fn server_merge_yjs(stored: &[u8], incoming: &[u8]) -> Result<(Vec<u8>, String), &'static str> {
    if incoming.is_empty() {
        return Err("files_live.invalid_crdt");
    }
    if incoming.len() > FILES_LIVE_LIMITS.crdt_max_bytes {
        return Err("files_live.too_large");
    }
    let doc = Doc::with_options(Options {
        offset_kind: OffsetKind::Utf16,
        ..Options::default()
    });
    if !stored.is_empty() {
        let u = Update::decode_v1(stored).map_err(|_| "files_live.invalid_crdt")?;
        doc.transact_mut()
            .apply_update(u)
            .map_err(|_| "files_live.invalid_crdt")?;
    }
    let inc = Update::decode_v1(incoming).map_err(|_| "files_live.invalid_crdt")?;
    doc.transact_mut()
        .apply_update(inc)
        .map_err(|_| "files_live.invalid_crdt")?;
    let merged = doc
        .transact()
        .encode_state_as_update_v1(&StateVector::default());
    if merged.len() > FILES_LIVE_LIMITS.crdt_max_bytes {
        return Err("files_live.too_large");
    }
    let text = doc.get_or_insert_text("text").get_string(&doc.transact());
    if text.len() > FILES_LIVE_LIMITS.max_bytes {
        return Err("files_live.too_large");
    }
    Ok((merged, text))
}

fn server_merge_outside_into_crdt(
    stored: &[u8],
    ancestor_text: &str,
    outside_text: &str,
) -> Result<(Vec<u8>, String), &'static str> {
    let doc = Doc::with_options(Options {
        offset_kind: OffsetKind::Utf16,
        ..Options::default()
    });
    let u = Update::decode_v1(stored).map_err(|_| "files_live.invalid_crdt")?;
    doc.transact_mut()
        .apply_update(u)
        .map_err(|_| "files_live.invalid_crdt")?;
    let ytext = doc.get_or_insert_text("text");
    let live_text = ytext.get_string(&doc.transact());
    let splices = compute_three_way_splices(ancestor_text, outside_text, &live_text);
    if !splices.is_empty() {
        let mut txn = doc.transact_mut();
        for s in splices {
            let del = s.to.saturating_sub(s.from);
            if del > 0 {
                ytext.remove_range(&mut txn, s.from, del);
            }
            if !s.insert.is_empty() {
                ytext.insert(&mut txn, s.from, &s.insert);
            }
        }
    }
    let merged = doc
        .transact()
        .encode_state_as_update_v1(&StateVector::default());
    let text = ytext.get_string(&doc.transact());
    if merged.len() > FILES_LIVE_LIMITS.crdt_max_bytes || text.len() > FILES_LIVE_LIMITS.max_bytes {
        return Err("files_live.too_large");
    }
    Ok((merged, text))
}

// ---------------------------------------------------------------------------
// Schema column descriptors matching syncular/syncular.ir.json (schema 20)
// ---------------------------------------------------------------------------

fn actors_columns() -> Vec<Column> {
    vec![
        col("id", ColumnType::String, false),
        col("kind", ColumnType::String, false),
        col("display_name", ColumnType::String, false),
        col("family", ColumnType::String, true),
        col("dir", ColumnType::String, false),
        col("created_at_ms", ColumnType::Integer, false),
        col("author_actor", ColumnType::String, false),
        col("author_client", ColumnType::String, false),
    ]
}

fn files_live_columns() -> Vec<Column> {
    vec![
        col("id", ColumnType::String, false),
        col("domain", ColumnType::String, false),
        col("live_key", ColumnType::String, false),
        col("drive_key", ColumnType::String, false),
        col("base_revision", ColumnType::String, false),
        col("base_content_id", ColumnType::String, false),
        col("crdt", ColumnType::Crdt, false),
        col("opened_by_actor", ColumnType::String, false),
        col("opened_at_ms", ColumnType::Integer, false),
        col("checkpoint_at_ms", ColumnType::Integer, true),
        col("updated_at_ms", ColumnType::Integer, false),
        col("author_actor", ColumnType::String, false),
        col("author_client", ColumnType::String, false),
    ]
}

fn col(name: &str, ty: ColumnType, nullable: bool) -> Column {
    Column {
        name: name.to_owned(),
        ty,
        nullable,
    }
}

// ---------------------------------------------------------------------------
// Real HTTP + WebSocket SSP2 Test Server (follows server/src/files/live.ts)
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct ServerActor {
    id: String,
    kind: String, // "person" | "agent" | "tool"
    role: String, // "owner" | "reviewer" | "editor" | "reader" | "none"
    display_name: String,
}

#[derive(Clone)]
struct ServerFile {
    drive_key: String,
    kind: String,      // "file" | "dir"
    lifecycle: String, // "live" | "deleted"
    is_utf8: bool,
    text: String,
    size: usize,
    revision: u64,
    content_id: String,
}

#[derive(Clone)]
struct ServerLiveRow {
    id: String,
    domain: String,
    live_key: String,
    drive_key: String,
    base_revision: String,
    base_content_id: String,
    base_text: String,
    crdt: Vec<u8>,
    opened_by_actor: String,
    opened_at_ms: i64,
    checkpoint_at_ms: Option<i64>,
    updated_at_ms: i64,
    last_editor_actor: Option<String>,
    server_version: i64,
}

struct CommitLogEntry {
    commit_seq: i64,
    created_at_ms: i64,
    actor_id: String,
    table: String,
    row_id: String,
    op: Op,
    row_version: i64,
    scopes: Vec<(String, String)>,
    row_bytes: Option<Vec<u8>>,
}

type BindingKey = (String, String, String, String);
type BindingOutcome = (String, Result<Vec<Value>, String>);

/// What becomes of the rounds of a device whose line stands, and that hears nothing any more. It
/// cannot tell the two apart.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Silence {
    /// The server never had them.
    Unheard,
    /// The server did what they asked, and its answer never comes.
    Unanswered,
}

struct LiveServerState {
    domain: String,
    now_ms: i64,
    seq: i64,
    live_supported: bool,
    actors: BTreeMap<String, ServerActor>,
    tokens: BTreeMap<String, (String, String)>, // token -> (actor_id, client_id)
    files: BTreeMap<String, ServerFile>,
    live: BTreeMap<String, ServerLiveRow>,
    commits: Vec<CommitLogEntry>,
    /// Offline network-cut switch per token (simulates broken line on server/network).
    offline_tokens: BTreeSet<String>,
    /// The devices, by token, that hear nothing.
    silences: BTreeMap<String, Silence>,
    /// What `files.live_status` is refused with, whoever asks.
    status_says: Option<&'static str>,
    /// What an edit of a live file is refused with.
    edits_say: Option<&'static str>,
    /// How long a save takes. The server writes down the time at its end, so the next round of
    /// its timer comes too early by as much, and saves nothing.
    saving_takes_ms: i64,
    /// How many openings from now on are answered, and closed before their row reaches anybody.
    openings_lost: u32,
    /// Presence: scope_key -> (actor_id, client_id) -> doc
    presence: BTreeMap<String, BTreeMap<(String, String), Value>>,
    /// Connected WebSocket senders for presence fanout.
    ws_peers: Vec<(String, std::sync::mpsc::Sender<WsMessage>)>,
    /// Server-logged events (e.g. `files_live.no_eligible_writer`).
    events: Vec<String>,
    /// Number of conflict copies ever created (must stay 0 while live!).
    conflict_copies: usize,
    /// Total push bytes received across all `/sync` requests.
    total_push_bytes: usize,
    /// Command idempotency cache: (actor, client, descriptor, request_id) -> (digest, result)
    bindings: BTreeMap<BindingKey, BindingOutcome>,
    /// Stored SSP2 §4.1 unit registrations per `client_id` (reused when a round omits `Frame::Unit`).
    client_units: BTreeMap<String, Vec<Vec<(String, String)>>>,
}

impl LiveServerState {
    fn is_editor_actor(&self, actor_id: &str) -> Result<(), &'static str> {
        let Some(actor) = self.actors.get(actor_id) else {
            return Err("files_live.not_editor");
        };
        if actor.kind == "agent" || actor.kind == "tool" {
            return Err("files_live.agent_refused");
        }
        if actor.kind != "person" {
            return Err("files_live.not_editor");
        }
        if !matches!(actor.role.as_str(), "editor" | "reviewer" | "owner") {
            return Err("files_live.not_editor");
        }
        Ok(())
    }

    fn is_reader_actor(&self, actor_id: &str) -> Result<(), &'static str> {
        let Some(actor) = self.actors.get(actor_id) else {
            return Err("files_live.not_editor");
        };
        if actor.kind == "agent" || actor.kind == "tool" {
            return Err("files_live.agent_refused");
        }
        if actor.kind != "person" {
            return Err("files_live.not_editor");
        }
        if !matches!(
            actor.role.as_str(),
            "reader" | "editor" | "reviewer" | "owner"
        ) {
            return Err("files_live.not_editor");
        }
        Ok(())
    }

    fn encode_live_row_bytes(row: &ServerLiveRow) -> Vec<u8> {
        let cols = files_live_columns();
        let vals = vec![
            Some(ColumnValue::String(row.id.clone())),
            Some(ColumnValue::String(row.domain.clone())),
            Some(ColumnValue::String(row.live_key.clone())),
            Some(ColumnValue::String(row.drive_key.clone())),
            Some(ColumnValue::String(row.base_revision.clone())),
            Some(ColumnValue::String(row.base_content_id.clone())),
            Some(ColumnValue::Crdt(row.crdt.clone())),
            Some(ColumnValue::String(row.opened_by_actor.clone())),
            Some(ColumnValue::Integer(row.opened_at_ms)),
            row.checkpoint_at_ms.map(ColumnValue::Integer),
            Some(ColumnValue::Integer(row.updated_at_ms)),
            Some(ColumnValue::String("service-alpha".to_owned())),
            Some(ColumnValue::String("service-alpha".to_owned())),
        ];
        let mut w = Writer::new();
        encode_row(&mut w, &cols, &vals);
        w.into_bytes()
    }

    fn encode_actor_row_values(actor: &ServerActor, domain: &str) -> Vec<Option<ColumnValue>> {
        vec![
            Some(ColumnValue::String(actor.id.clone())),
            Some(ColumnValue::String(actor.kind.clone())),
            Some(ColumnValue::String(actor.display_name.clone())),
            None,
            Some(ColumnValue::String(domain.to_owned())),
            Some(ColumnValue::Integer(1_792_454_400_000)),
            Some(ColumnValue::String("service-alpha".to_owned())),
            Some(ColumnValue::String("service-alpha".to_owned())),
        ]
    }

    fn record_live_commit(&mut self, actor_id: &str, row: &ServerLiveRow, op: Op) -> i64 {
        self.seq += 1;
        let seq = self.seq;
        // A delete is a version of its own: a client skips one that repeats the row's.
        let row_version = row.server_version + i64::from(op == Op::Delete);
        let row_bytes = if op == Op::Delete {
            None
        } else {
            Some(Self::encode_live_row_bytes(row))
        };
        self.commits.push(CommitLogEntry {
            commit_seq: seq,
            created_at_ms: self.now_ms,
            actor_id: actor_id.to_owned(),
            table: "files_live".to_owned(),
            row_id: row.id.clone(),
            op,
            row_version,
            scopes: vec![("files_live".to_owned(), row.live_key.clone())],
            row_bytes,
        });
        seq
    }

    fn open_live(&mut self, actor_id: &str, entry_id: &str) -> Result<Value, &'static str> {
        self.is_editor_actor(actor_id)?;
        if let Some(existing) = self.live.get(entry_id) {
            return Ok(json!({
                "id": existing.id,
                "live_key": existing.live_key,
                "base_revision": existing.base_revision,
                "opened_at_ms": existing.opened_at_ms,
            }));
        }
        let Some(file) = self.files.get(entry_id).cloned() else {
            return Err("files_live.entry_not_found");
        };
        if file.lifecycle != "live" {
            return Err("files_live.entry_not_found");
        }
        if file.kind != "file" {
            return Err("files_live.not_a_file");
        }
        if !file.is_utf8 {
            return Err("files_live.not_text");
        }
        if file.size > FILES_LIVE_LIMITS.max_bytes {
            return Err("files_live.too_large");
        }
        if self.live.len() >= FILES_LIVE_LIMITS.max_open_per_domain {
            return Err("files_live.too_many_open");
        }
        let crdt = server_seed_yjs(&file.text);
        if crdt.len() > FILES_LIVE_LIMITS.crdt_max_bytes {
            return Err("files_live.too_large");
        }
        let live_key = format!("{}/{}", self.domain, entry_id);
        if self.openings_lost > 0 {
            self.openings_lost -= 1;
            return Ok(json!({
                "id": entry_id,
                "live_key": live_key,
                "base_revision": file.revision.to_string(),
                "opened_at_ms": self.now_ms,
            }));
        }
        let row = ServerLiveRow {
            id: entry_id.to_owned(),
            domain: self.domain.clone(),
            live_key: live_key.clone(),
            drive_key: file.drive_key,
            base_revision: file.revision.to_string(),
            base_content_id: file.content_id,
            base_text: file.text,
            crdt,
            opened_by_actor: actor_id.to_owned(),
            opened_at_ms: self.now_ms,
            checkpoint_at_ms: None,
            updated_at_ms: self.now_ms,
            last_editor_actor: None,
            server_version: 1,
        };
        self.live.insert(entry_id.to_owned(), row.clone());
        self.record_live_commit("service-alpha", &row, Op::Upsert);
        Ok(json!({
            "id": row.id,
            "live_key": live_key,
            "base_revision": row.base_revision,
            "opened_at_ms": row.opened_at_ms,
        }))
    }

    fn checkpoint_live(
        &mut self,
        actor_id: &str,
        entry_id: &str,
    ) -> Result<(Value, bool), &'static str> {
        self.is_editor_actor(actor_id)?;
        let Some(mut row) = self.live.get(entry_id).cloned() else {
            return Err("files_live.not_open");
        };
        let Some(mut file) = self.files.get(entry_id).cloned() else {
            return Err("files_live.entry_deleted");
        };
        if file.lifecycle != "live" {
            return Err("files_live.entry_deleted");
        }
        if !file.is_utf8 {
            return Err("files_live.not_text");
        }
        let mut merged_outside = false;
        if file.revision.to_string() != row.base_revision {
            let (merged_crdt, _) =
                server_merge_outside_into_crdt(&row.crdt, &row.base_text, &file.text)?;
            row.crdt = merged_crdt;
            row.base_revision = file.revision.to_string();
            row.base_content_id = file.content_id.clone();
            row.base_text = file.text.clone();
            row.server_version += 1;
            merged_outside = true;
        }
        let (_, text) = server_merge_yjs(&[], &row.crdt)?;
        let content_id = sha256_content_id(&text);
        let checkpointed = content_id != row.base_content_id;
        if checkpointed {
            file.revision += 1;
            file.text = text.clone();
            file.size = text.len();
            file.content_id = content_id.clone();
            self.files.insert(entry_id.to_owned(), file.clone());
            row.base_revision = file.revision.to_string();
            row.base_content_id = content_id.clone();
            row.base_text = text;
            row.checkpoint_at_ms = Some(self.now_ms);
            row.updated_at_ms = self.now_ms;
            row.server_version += 1;
            self.live.insert(entry_id.to_owned(), row.clone());
            self.record_live_commit("service-alpha", &row, Op::Upsert);
        } else if merged_outside {
            row.updated_at_ms = self.now_ms;
            self.live.insert(entry_id.to_owned(), row.clone());
            self.record_live_commit("service-alpha", &row, Op::Upsert);
        }
        Ok((
            json!({
                "id": entry_id,
                "checkpointed": checkpointed,
                "merged_outside": merged_outside,
                "conflict_copy": false,
                "base_revision": row.base_revision,
                "base_content_id": row.base_content_id,
            }),
            checkpointed,
        ))
    }

    fn close_live(
        &mut self,
        actor_id: &str,
        entry_id: &str,
        expected_row_version: Option<i64>,
    ) -> Result<Value, &'static str> {
        self.is_editor_actor(actor_id)?;
        let Some(existing) = self.live.get(entry_id).cloned() else {
            return Ok(json!({ "id": entry_id, "closed": true }));
        };
        if let Some(exp) = expected_row_version {
            if existing.server_version != exp {
                return Err("files_live.conflict");
            }
        }
        let _ = self.checkpoint_live(actor_id, entry_id)?;
        let deleted = self.live.remove(entry_id).expect("checked above");
        self.record_live_commit("service-alpha", &deleted, Op::Delete);
        Ok(json!({ "id": entry_id, "closed": true }))
    }

    fn outside_put(&mut self, entry_id: &str, new_text: &str) {
        let Some(mut file) = self.files.get(entry_id).cloned() else {
            return;
        };
        file.revision += 1;
        file.text = new_text.to_owned();
        file.size = new_text.len();
        file.content_id = sha256_content_id(new_text);
        self.files.insert(entry_id.to_owned(), file.clone());

        // Proactive outside-change merge without creating a conflict copy (C6-REQ-15).
        if let Some(mut row) = self.live.get(entry_id).cloned() {
            if let Ok((merged_crdt, _)) =
                server_merge_outside_into_crdt(&row.crdt, &row.base_text, &file.text)
            {
                row.crdt = merged_crdt;
                row.base_revision = file.revision.to_string();
                row.base_content_id = file.content_id;
                row.base_text = file.text;
                row.updated_at_ms = self.now_ms;
                row.server_version += 1;
                self.live.insert(entry_id.to_owned(), row.clone());
                self.record_live_commit("service-alpha", &row, Op::Upsert);
            }
        }
    }

    fn sweep(&mut self) -> (Vec<String>, Vec<String>) {
        let mut checkpointed = Vec::new();
        let mut closed = Vec::new();
        let ids: Vec<String> = self.live.keys().cloned().collect();
        for id in ids {
            let Some(row) = self.live.get(&id).cloned() else {
                continue;
            };
            let scope_key = format!("files_live:{}", row.live_key);
            let has_presence = self.presence.get(&scope_key).is_some_and(|m| !m.is_empty());
            let last_active = row.opened_at_ms.max(row.updated_at_ms);
            let should_close =
                !has_presence && self.now_ms - last_active >= FILES_LIVE_LIMITS.idle_ttl_ms as i64;
            let last_ckpt = row.checkpoint_at_ms.unwrap_or(row.opened_at_ms);
            let should_ckpt = !should_close
                && self.now_ms - last_ckpt >= FILES_LIVE_LIMITS.checkpoint_interval_ms as i64;
            if !should_close && !should_ckpt {
                continue;
            }
            let eligible = if self.is_editor_actor(&row.opened_by_actor).is_ok() {
                Some(row.opened_by_actor.clone())
            } else {
                row.last_editor_actor
                    .clone()
                    .filter(|a| self.is_editor_actor(a).is_ok())
            };
            let Some(actor_id) = eligible else {
                self.events.push("files_live.no_eligible_writer".to_owned());
                continue;
            };
            if should_close {
                if self.close_live(&actor_id, &id, None).is_ok() {
                    closed.push(id);
                }
            } else {
                // The time of its end is written down; the timer goes on from its beginning.
                let began = self.now_ms;
                self.now_ms += self.saving_takes_ms;
                if let Ok((_, true)) = self.checkpoint_live(&actor_id, &id) {
                    checkpointed.push(id);
                }
                self.now_ms = began;
            }
        }
        (checkpointed, closed)
    }

    fn handle_sync_message(
        &mut self,
        actor_id: &str,
        client_id: &str,
        req_bytes: &[u8],
    ) -> Vec<u8> {
        self.total_push_bytes += req_bytes.len();
        let req = decode_message(req_bytes).expect("valid ssp2 request");
        let mut frames = vec![Frame::RespHeader {
            required_schema_version: None,
            latest_schema_version: None,
            log_epoch: "epoch-live-1".to_owned(),
            reset_required: false,
        }];

        // 1. Handle PushCommit frames.
        for frame in &req.frames {
            if let Frame::PushCommit {
                client_commit_id,
                operations,
                ..
            } = frame
            {
                let mut op_results = Vec::new();
                let mut failed = false;
                let mut commit_seq = None;

                for (idx, op) in operations.iter().enumerate() {
                    let op_index = idx as i32;
                    if op.table != "files_live" {
                        op_results.push(OpResult::Error {
                            op_index,
                            code: "files.command_only".to_owned(),
                            message: "files.command_only".to_owned(),
                            retryable: false,
                        });
                        failed = true;
                        break;
                    }
                    if let Err(code) = self.is_editor_actor(actor_id) {
                        op_results.push(OpResult::Error {
                            op_index,
                            code: code.to_owned(),
                            message: code.to_owned(),
                            retryable: false,
                        });
                        failed = true;
                        break;
                    }
                    if op.op == Op::Delete {
                        op_results.push(OpResult::Error {
                            op_index,
                            code: "files_live.close_via_command".to_owned(),
                            message: "files_live.close_via_command".to_owned(),
                            retryable: false,
                        });
                        failed = true;
                        break;
                    }
                    if let Some(code) = self.edits_say {
                        op_results.push(OpResult::Error {
                            op_index,
                            code: code.to_owned(),
                            message: code.to_owned(),
                            retryable: false,
                        });
                        failed = true;
                        break;
                    }
                    let Some(mut stored) = self.live.get(&op.row_id).cloned() else {
                        op_results.push(OpResult::Error {
                            op_index,
                            // It had one: only a command makes the first.
                            code: "sync.row_deleted".to_owned(),
                            message: "sync.row_deleted".to_owned(),
                            retryable: false,
                        });
                        failed = true;
                        break;
                    };
                    let Some(payload) = &op.payload else {
                        op_results.push(OpResult::Error {
                            op_index,
                            code: "files_live.invalid_crdt".to_owned(),
                            message: "files_live.invalid_crdt".to_owned(),
                            retryable: false,
                        });
                        failed = true;
                        break;
                    };
                    let cols = files_live_columns();
                    let sparse = match decode_sparse_row(&cols, 0, payload) {
                        Ok(s) => s,
                        Err(_) => {
                            op_results.push(OpResult::Error {
                                op_index,
                                code: "files_live.invalid_crdt".to_owned(),
                                message: "files_live.invalid_crdt".to_owned(),
                                retryable: false,
                            });
                            failed = true;
                            break;
                        }
                    };
                    // Check metadata immutability: only id (col 0) and crdt (col 6) may be present.
                    let mut metadata_changed = false;
                    let mut incoming_crdt: Option<Vec<u8>> = None;
                    for (ci, slot) in sparse.iter().enumerate() {
                        match (ci, slot) {
                            (0, _) => {}
                            (6, SparseSlot::Value(ColumnValue::Crdt(b))) => {
                                incoming_crdt = Some(b.clone());
                            }
                            (6, SparseSlot::Null) => {
                                incoming_crdt = Some(Vec::new());
                            }
                            (_, SparseSlot::Absent) => {}
                            _ => metadata_changed = true,
                        }
                    }
                    if metadata_changed {
                        op_results.push(OpResult::Error {
                            op_index,
                            code: "files_live.metadata_immutable".to_owned(),
                            message: "files_live.metadata_immutable".to_owned(),
                            retryable: false,
                        });
                        failed = true;
                        break;
                    }
                    let Some(incoming) = incoming_crdt else {
                        op_results.push(OpResult::Error {
                            op_index,
                            code: "files_live.invalid_crdt".to_owned(),
                            message: "files_live.invalid_crdt".to_owned(),
                            retryable: false,
                        });
                        failed = true;
                        break;
                    };
                    match server_merge_yjs(&stored.crdt, &incoming) {
                        Ok((merged, _)) => {
                            stored.crdt = merged;
                            stored.updated_at_ms = self.now_ms;
                            stored.last_editor_actor = Some(actor_id.to_owned());
                            stored.server_version += 1;
                            self.live.insert(stored.id.clone(), stored.clone());
                            let seq = self.record_live_commit(actor_id, &stored, Op::Upsert);
                            commit_seq = Some(seq);
                            op_results.push(OpResult::Applied { op_index });
                        }
                        Err(code) => {
                            op_results.push(OpResult::Error {
                                op_index,
                                code: code.to_owned(),
                                message: code.to_owned(),
                                retryable: false,
                            });
                            failed = true;
                            break;
                        }
                    }
                }

                frames.push(Frame::PushResult {
                    client_commit_id: client_commit_id.clone(),
                    status: if failed {
                        PushStatus::Rejected
                    } else {
                        PushStatus::Applied
                    },
                    commit_seq: if failed { None } else { commit_seq },
                    results: op_results,
                });
            }
        }

        // 2. Handle PullHeader + Units + Progress.
        let mut pull_cursor: Option<i64> = None;
        let mut incoming_units: Vec<Vec<(String, String)>> = Vec::new();
        let mut progresses: BTreeMap<String, i64> = BTreeMap::new();
        for frame in &req.frames {
            match frame {
                Frame::PullHeader { cursor, .. } => pull_cursor = Some(*cursor),
                Frame::Unit { scopes } => incoming_units.push(scopes.clone()),
                Frame::Progress { id, cursor, .. } => {
                    progresses.insert(id.clone(), *cursor);
                }
                _ => {}
            }
        }
        let units = if !incoming_units.is_empty() {
            self.client_units
                .insert(client_id.to_owned(), incoming_units.clone());
            incoming_units
        } else {
            self.client_units
                .get(client_id)
                .cloned()
                .unwrap_or_default()
        };

        if let Some(live_cursor) = pull_cursor {
            let mut echoes: Vec<(String, EchoStatus)> = Vec::new();
            let mut active_live_keys: BTreeSet<String> = BTreeSet::new();

            for scopes in &units {
                let uid = unit_id(scopes);
                let u_cursor = progresses.get(&uid).copied();
                let is_bootstrap = u_cursor.is_some();

                if let Some((_, dir_val)) = scopes.iter().find(|(k, _)| k == "dir") {
                    let granted = dir_val == &self.domain;
                    if !granted {
                        echoes.push((uid.clone(), EchoStatus::Revoked));
                        frames.push(Frame::SubStart {
                            id: uid,
                            status: SubStatus::Revoked,
                            reason_code: "sync.forbidden".to_owned(),
                            bootstrap: false,
                            fenced: Vec::new(),
                        });
                        frames.push(Frame::SubEnd {
                            next_cursor: self.seq,
                            bootstrap_state: None,
                        });
                        continue;
                    }
                    echoes.push((uid.clone(), EchoStatus::Active));
                    if is_bootstrap {
                        let rows: Vec<SegmentRow> = self
                            .actors
                            .values()
                            .map(|a| SegmentRow {
                                server_version: 1,
                                values: Self::encode_actor_row_values(a, &self.domain),
                            })
                            .collect();
                        let seg = RowsSegment {
                            table: "actors".to_owned(),
                            schema_version: 20,
                            columns: actors_columns(),
                            blocks: if rows.is_empty() {
                                Vec::new()
                            } else {
                                vec![rows]
                            },
                        };
                        let payload = encode_rows_segment(&seg);
                        frames.push(Frame::SubStart {
                            id: uid,
                            status: SubStatus::Active,
                            reason_code: String::new(),
                            bootstrap: true,
                            fenced: Vec::new(),
                        });
                        frames.push(Frame::UnitExtent {
                            rows_total: self.actors.len() as i64,
                            rows_done: self.actors.len() as i64,
                        });
                        if !self.actors.is_empty() {
                            frames.push(Frame::SegmentInline { payload });
                        }
                        frames.push(Frame::SubEnd {
                            next_cursor: self.seq,
                            bootstrap_state: None,
                        });
                    } else {
                        frames.push(Frame::SubStart {
                            id: uid,
                            status: SubStatus::Active,
                            reason_code: String::new(),
                            bootstrap: false,
                            fenced: Vec::new(),
                        });
                        frames.push(Frame::SubEnd {
                            next_cursor: self.seq,
                            bootstrap_state: None,
                        });
                    }
                } else if let Some((_, live_key)) = scopes.iter().find(|(k, _)| k == "files_live") {
                    // As `liveFileScopes`: a key is granted while its file is open.
                    let authorized = self.is_reader_actor(actor_id).is_ok()
                        && self.live.values().any(|row| &row.live_key == live_key);
                    if !authorized {
                        echoes.push((uid.clone(), EchoStatus::Revoked));
                        frames.push(Frame::SubStart {
                            id: uid,
                            status: SubStatus::Revoked,
                            reason_code: "sync.forbidden".to_owned(),
                            bootstrap: false,
                            fenced: Vec::new(),
                        });
                        frames.push(Frame::SubEnd {
                            next_cursor: self.seq,
                            bootstrap_state: None,
                        });
                        continue;
                    }
                    active_live_keys.insert(live_key.clone());
                    echoes.push((uid.clone(), EchoStatus::Active));
                    if is_bootstrap {
                        let matching: Vec<&ServerLiveRow> = self
                            .live
                            .values()
                            .filter(|r| &r.live_key == live_key)
                            .collect();
                        let rows: Vec<SegmentRow> = matching
                            .iter()
                            .map(|row| SegmentRow {
                                server_version: row.server_version,
                                values: vec![
                                    Some(ColumnValue::String(row.id.clone())),
                                    Some(ColumnValue::String(row.domain.clone())),
                                    Some(ColumnValue::String(row.live_key.clone())),
                                    Some(ColumnValue::String(row.drive_key.clone())),
                                    Some(ColumnValue::String(row.base_revision.clone())),
                                    Some(ColumnValue::String(row.base_content_id.clone())),
                                    Some(ColumnValue::Crdt(row.crdt.clone())),
                                    Some(ColumnValue::String(row.opened_by_actor.clone())),
                                    Some(ColumnValue::Integer(row.opened_at_ms)),
                                    row.checkpoint_at_ms.map(ColumnValue::Integer),
                                    Some(ColumnValue::Integer(row.updated_at_ms)),
                                    Some(ColumnValue::String("service-alpha".to_owned())),
                                    Some(ColumnValue::String("service-alpha".to_owned())),
                                ],
                            })
                            .collect();
                        let seg = RowsSegment {
                            table: "files_live".to_owned(),
                            schema_version: 20,
                            columns: files_live_columns(),
                            blocks: if rows.is_empty() {
                                Vec::new()
                            } else {
                                vec![rows]
                            },
                        };
                        let payload = encode_rows_segment(&seg);
                        frames.push(Frame::SubStart {
                            id: uid,
                            status: SubStatus::Active,
                            reason_code: String::new(),
                            bootstrap: true,
                            fenced: Vec::new(),
                        });
                        frames.push(Frame::UnitExtent {
                            rows_total: matching.len() as i64,
                            rows_done: matching.len() as i64,
                        });
                        if !matching.is_empty() {
                            frames.push(Frame::SegmentInline { payload });
                        }
                        frames.push(Frame::SubEnd {
                            next_cursor: self.seq,
                            bootstrap_state: None,
                        });
                    } else {
                        frames.push(Frame::SubStart {
                            id: uid,
                            status: SubStatus::Active,
                            reason_code: String::new(),
                            bootstrap: false,
                            fenced: Vec::new(),
                        });
                        frames.push(Frame::SubEnd {
                            next_cursor: self.seq,
                            bootstrap_state: None,
                        });
                    }
                } else {
                    echoes.push((uid.clone(), EchoStatus::Active));
                    frames.push(Frame::SubStart {
                        id: uid,
                        status: SubStatus::Active,
                        reason_code: String::new(),
                        bootstrap: is_bootstrap,
                        fenced: Vec::new(),
                    });
                    if is_bootstrap {
                        frames.push(Frame::UnitExtent {
                            rows_total: 0,
                            rows_done: 0,
                        });
                    }
                    frames.push(Frame::SubEnd {
                        next_cursor: self.seq,
                        bootstrap_state: None,
                    });
                }
            }

            // Live section: stream all commits after `live_cursor` matching active units.
            frames.push(Frame::LiveStart {
                status: LiveStatus::Active,
                reason_code: String::new(),
            });
            if live_cursor >= 0 {
                for entry in &self.commits {
                    if entry.commit_seq <= live_cursor {
                        continue;
                    }
                    let matches = entry.table == "files_live"
                        && entry
                            .scopes
                            .iter()
                            .any(|(k, v)| k == "files_live" && active_live_keys.contains(v));
                    if !matches {
                        continue;
                    }
                    frames.push(Frame::Commit {
                        commit_seq: entry.commit_seq,
                        created_at_ms: entry.created_at_ms,
                        actor_id: entry.actor_id.clone(),
                        tables: vec![entry.table.clone()],
                        changes: vec![Change {
                            table_index: 0,
                            row_id: entry.row_id.clone(),
                            op: entry.op,
                            row_version: entry.row_version,
                            scopes: entry.scopes.clone(),
                            row: entry.row_bytes.clone(),
                        }],
                    });
                }
            }
            let digest = echo_digest(echoes.iter().map(|(id, status)| UnitEcho {
                id: id.as_str(),
                status: *status,
                fenced: &[],
            }));
            frames.push(Frame::LiveEnd {
                through_seq: self.seq,
                echo_digest: Some(digest),
            });
        }

        encode_message(&Message {
            wire_version: WIRE_VERSION,
            msg_kind: MsgKind::Response,
            frames,
        })
    }

    fn handle_operations(&mut self, actor_id: &str, client_id: &str, body: &[u8]) -> Value {
        let raw_req: Value = serde_json::from_slice(body).unwrap_or(Value::Null);
        let req = decode_tagged_json(&raw_req);
        let kind = req.get("kind").and_then(Value::as_str).unwrap_or("");
        let op_id = req.get("operationId").and_then(Value::as_str).unwrap_or("");
        let params = req.get("params").cloned().unwrap_or(Value::Null);

        if !self.live_supported && op_id.starts_with("files.live_") {
            return json!({
                "revision": 1,
                "kind": "error",
                "code": "operation.unknown",
                "message": "operation.unknown",
                "retryable": false,
            });
        }

        if kind == "query" && op_id == "files.live_status" {
            let refused = self.status_says.map_or(Ok(()), Err);
            if let Err(code) = refused.and_then(|()| self.is_reader_actor(actor_id).map(|_| ())) {
                return json!({
                    "revision": 1,
                    "kind": "error",
                    "code": "operation.forbidden",
                    "message": code,
                    "retryable": false,
                });
            }
            let entry_id = params.get("entry_id").and_then(Value::as_str).unwrap_or("");
            let row = match self.live.get(entry_id) {
                Some(live) => json!({
                    "live": true,
                    "live_key": live.live_key,
                    "base_revision": live.base_revision,
                    "updated_at_ms": live.updated_at_ms,
                }),
                None => json!({
                    "live": false,
                    "live_key": null,
                    "base_revision": null,
                    "updated_at_ms": null,
                }),
            };
            return json!({
                "revision": 1,
                "kind": "query",
                "operationId": op_id,
                "rows": [row],
                "maxCommitSeq": self.seq,
            });
        }

        if kind == "command" {
            let request_id = req.get("requestId").and_then(Value::as_str).unwrap_or("");
            let version = params.get("version").and_then(Value::as_i64).unwrap_or(0);
            if version != 1 {
                return json!({
                    "revision": 1,
                    "kind": "error",
                    "code": "operation.forbidden",
                    "message": "files_live.unsupported_version",
                    "retryable": false,
                });
            }
            let payload = params.get("payload").cloned().unwrap_or(Value::Null);
            let digest = sha256_content_id(&format!("{op_id}:{payload}"));
            let bind_key = (
                actor_id.to_owned(),
                client_id.to_owned(),
                op_id.to_owned(),
                request_id.to_owned(),
            );
            if let Some((prev_digest, prev_res)) = self.bindings.get(&bind_key) {
                if prev_digest != &digest {
                    return json!({
                        "revision": 1,
                        "kind": "error",
                        "code": "operation.forbidden",
                        "message": "files_live.idempotency_mismatch",
                        "retryable": false,
                    });
                }
                return match prev_res {
                    Ok(results) => json!({
                        "revision": 1,
                        "kind": "command",
                        "operationId": op_id,
                        "requestId": request_id,
                        "status": "cached",
                        "commitSeq": self.seq.max(1),
                        "results": results,
                    }),
                    Err(code) => json!({
                        "revision": 1,
                        "kind": "error",
                        "code": "operation.forbidden",
                        "message": code,
                        "retryable": false,
                    }),
                };
            }

            let entry_id = payload
                .get("entry_id")
                .and_then(Value::as_str)
                .unwrap_or("");
            let res: Result<Vec<Value>, &'static str> = match op_id {
                "files.live_open" => self.open_live(actor_id, entry_id).map(|v| vec![v]),
                "files.live_checkpoint" => self
                    .checkpoint_live(actor_id, entry_id)
                    .map(|(v, _)| vec![v]),
                "files.live_close" => {
                    let exp = payload.get("expected_row_version").and_then(Value::as_i64);
                    self.close_live(actor_id, entry_id, exp).map(|v| vec![v])
                }
                _ => {
                    return json!({
                        "revision": 1,
                        "kind": "error",
                        "code": "operation.unknown",
                        "message": "operation.unknown",
                        "retryable": false,
                    });
                }
            };
            self.bindings
                .insert(bind_key, (digest, res.clone().map_err(str::to_owned)));
            return match res {
                Ok(results) => json!({
                    "revision": 1,
                    "kind": "command",
                    "operationId": op_id,
                    "requestId": request_id,
                    "status": "applied",
                    "commitSeq": self.seq.max(1),
                    "results": results,
                }),
                Err(code) => json!({
                    "revision": 1,
                    "kind": "error",
                    "code": "operation.forbidden",
                    "message": code,
                    "retryable": false,
                }),
            };
        }

        json!({
            "revision": 1,
            "kind": "error",
            "code": "operation.unknown",
            "message": "operation.unknown",
            "retryable": false,
        })
    }

    fn broadcast_presence(&mut self, msg: WsMessage) {
        self.ws_peers.retain(|(_, tx)| tx.send(msg.clone()).is_ok());
    }
}

struct LiveTestServer {
    port: u16,
    state: Arc<Mutex<LiveServerState>>,
    stop: Arc<AtomicBool>,
}

impl LiveTestServer {
    fn start(domain: &str) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback");
        let port = listener.local_addr().expect("addr").port();
        listener.set_nonblocking(true).expect("nonblocking");
        let state = Arc::new(Mutex::new(LiveServerState {
            domain: domain.to_owned(),
            now_ms: now_ms(),
            seq: 1,
            live_supported: true,
            actors: BTreeMap::new(),
            tokens: BTreeMap::new(),
            files: BTreeMap::new(),
            live: BTreeMap::new(),
            commits: Vec::new(),
            offline_tokens: BTreeSet::new(),
            silences: BTreeMap::new(),
            status_says: None,
            edits_say: None,
            saving_takes_ms: 0,
            openings_lost: 0,
            presence: BTreeMap::new(),
            ws_peers: Vec::new(),
            events: Vec::new(),
            conflict_copies: 0,
            total_push_bytes: 0,
            bindings: BTreeMap::new(),
            client_units: BTreeMap::new(),
        }));
        let stop = Arc::new(AtomicBool::new(false));
        let st = Arc::clone(&state);
        let stop_bg = Arc::clone(&stop);
        std::thread::spawn(move || {
            while !stop_bg.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((stream, _)) => {
                        let _ = stream.set_nonblocking(false);
                        let st_conn = Arc::clone(&st);
                        std::thread::spawn(move || serve_connection(stream, st_conn));
                    }
                    Err(err) if err.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    Err(_) => break,
                }
            }
        });
        Self { port, state, stop }
    }

    fn base_url(&self) -> String {
        let domain = self
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .domain
            .clone();
        format!("http://127.0.0.1:{}/{domain}", self.port)
    }

    fn add_actor(
        &self,
        actor_id: &str,
        client_id: &str,
        kind: &str,
        role: &str,
        name: &str,
    ) -> String {
        let token = format!("tok-{actor_id}-{client_id}");
        let mut s = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        s.actors.insert(
            actor_id.to_owned(),
            ServerActor {
                id: actor_id.to_owned(),
                kind: kind.to_owned(),
                role: role.to_owned(),
                display_name: name.to_owned(),
            },
        );
        s.tokens
            .insert(token.clone(), (actor_id.to_owned(), client_id.to_owned()));
        token
    }

    fn set_role(&self, actor_id: &str, role: &str) {
        let mut s = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(a) = s.actors.get_mut(actor_id) {
            a.role = role.to_owned();
        }
    }

    fn set_offline(&self, token: &str, offline: bool) {
        let mut s = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if offline {
            s.offline_tokens.insert(token.to_owned());
        } else {
            s.offline_tokens.remove(token);
        }
    }

    fn set_silence(&self, token: &str, silence: Option<Silence>) {
        let mut s = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        match silence {
            Some(silence) => s.silences.insert(token.to_owned(), silence),
            None => s.silences.remove(token),
        };
    }

    fn set_live_supported(&self, supported: bool) {
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .live_supported = supported;
    }

    fn advance_clock_ms(&self, delta_ms: i64) {
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .now_ms += delta_ms;
    }

    fn add_file(&self, entry_id: &str, text: &str) {
        let mut s = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let domain = s.domain.clone();
        s.files.insert(
            entry_id.to_owned(),
            ServerFile {
                drive_key: format!("{domain}/notes"),
                kind: "file".to_owned(),
                lifecycle: "live".to_owned(),
                is_utf8: true,
                text: text.to_owned(),
                size: text.len(),
                revision: 1,
                content_id: sha256_content_id(text),
            },
        );
    }

    fn outside_put(&self, entry_id: &str, new_text: &str) {
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .outside_put(entry_id, new_text);
    }

    fn file_text(&self, entry_id: &str) -> String {
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .files
            .get(entry_id)
            .map(|f| f.text.clone())
            .unwrap_or_default()
    }

    fn file_revision(&self, entry_id: &str) -> u64 {
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .files
            .get(entry_id)
            .map(|f| f.revision)
            .unwrap_or(0)
    }

    fn live_text(&self, entry_id: &str) -> Option<String> {
        let s = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let row = s.live.get(entry_id)?;
        server_merge_yjs(&[], &row.crdt).ok().map(|(_, t)| t)
    }

    fn sweep(&self) -> (Vec<String>, Vec<String>) {
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .sweep()
    }

    fn events(&self) -> Vec<String> {
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .events
            .clone()
    }

    fn open_sqlite_client(
        &self,
        dir: &TempDir,
        actor_id: &str,
        client_id: &str,
        token: &str,
    ) -> Source {
        let domain = self
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .domain
            .clone();
        let path = dir.path().join(format!("{client_id}.sqlite"));
        let replica: Arc<dyn Replica> = Arc::new(
            SyncularReplica::open(ReplicaSpec {
                database: domain.clone(),
                path,
                client_id: Some(client_id.to_owned()),
                link: Some(Link {
                    base_url: self.base_url(),
                    token: token.to_owned(),
                    store: StoreSlot::default(),
                }),
                units: vec![Unit::of("dir", &domain)],
                watch_presence: None,
            })
            .expect("open real sqlite SyncularReplica"),
        );
        let deadline = Instant::now() + Duration::from_secs(10);
        while replica.state().link != LinkState::Connected && Instant::now() < deadline {
            replica.sync_now();
            std::thread::sleep(Duration::from_millis(15));
        }
        Source {
            database: domain,
            replica,
            actor: actor_id.to_owned(),
            client: client_id.to_owned(),
        }
    }
}

impl Drop for LiveTestServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

fn serve_connection(mut stream: TcpStream, state: Arc<Mutex<LiveServerState>>) {
    let mut raw = Vec::new();
    let mut buf = [0u8; 8192];
    let head_end = loop {
        if let Some(pos) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos + 4;
        }
        match stream.read(&mut buf) {
            Ok(0) | Err(_) => return,
            Ok(n) => raw.extend_from_slice(&buf[..n]),
        }
    };
    let head = String::from_utf8_lossy(&raw[..head_end]).to_string();
    let mut first = head.lines().next().unwrap_or("").split_whitespace();
    let method = first.next().unwrap_or("");
    let path = first.next().unwrap_or("");

    let mut auth_token = String::new();
    let mut content_length = 0usize;
    let mut is_ws = false;
    let mut ws_key = String::new();
    for line in head.lines().skip(1) {
        if let Some((k, v)) = line.split_once(':') {
            let v = v.trim();
            if k.eq_ignore_ascii_case("authorization") {
                auth_token = v.strip_prefix("Bearer ").unwrap_or(v).to_owned();
            } else if k.eq_ignore_ascii_case("content-length") {
                content_length = v.parse().unwrap_or(0);
            } else if k.eq_ignore_ascii_case("upgrade") && v.eq_ignore_ascii_case("websocket") {
                is_ws = true;
            } else if k.eq_ignore_ascii_case("sec-websocket-key") {
                ws_key = v.to_owned();
            }
        }
    }

    // Check simulated network break for this token: drop socket immediately without status line!
    {
        let s = state.lock().unwrap_or_else(PoisonError::into_inner);
        if s.offline_tokens.contains(&auth_token) {
            return;
        }
    }

    let identity = {
        let s = state.lock().unwrap_or_else(PoisonError::into_inner);
        s.tokens.get(&auth_token).cloned()
    };
    let Some((actor_id, client_id)) = identity else {
        let _ = write!(
            stream,
            "HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        );
        return;
    };

    if is_ws && path.contains("/realtime") {
        serve_websocket(stream, ws_key, auth_token, actor_id, client_id, state);
        return;
    }

    while raw.len() < head_end + content_length {
        match stream.read(&mut buf) {
            Ok(0) | Err(_) => return,
            Ok(n) => raw.extend_from_slice(&buf[..n]),
        }
    }
    let body = &raw[head_end..head_end + content_length];

    if method == "POST" && path.ends_with("/sync") {
        let silence = silence_of(&state, &auth_token);
        if silence == Some(Silence::Unanswered) {
            let _ = state
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .handle_sync_message(&actor_id, &client_id, body);
        }
        if silence.is_some() {
            stay_silent(&state, &auth_token);
            return;
        }
        let resp = state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .handle_sync_message(&actor_id, &client_id, body);
        let _ = write!(
            stream,
            "HTTP/1.1 200 OK\r\nContent-Type: application/vnd.syncular.sync.v2\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            resp.len()
        );
        let _ = stream.write_all(&resp);
        return;
    }

    if method == "POST" && path.ends_with("/operations") {
        let resp_val = state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .handle_operations(&actor_id, &client_id, body);
        let resp = serde_json::to_vec(&encode_tagged_json(&resp_val)).unwrap_or_default();
        let _ = write!(
            stream,
            "HTTP/1.1 200 OK\r\nContent-Type: application/vnd.syncular.operations.v1+json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            resp.len()
        );
        let _ = stream.write_all(&resp);
        return;
    }

    let _ = write!(
        stream,
        "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
    );
}

/// How a device is met with silence, also while its line is being cut: what was read from it by
/// then is not heard any more either.
fn silence_of(state: &Mutex<LiveServerState>, token: &str) -> Option<Silence> {
    let s = state.lock().unwrap_or_else(PoisonError::into_inner);
    s.silences.get(token).copied()
}

/// Until the line of a device that hears nothing is cut, or it hears again.
fn stay_silent(state: &Mutex<LiveServerState>, token: &str) {
    let silent = || {
        let s = state.lock().unwrap_or_else(PoisonError::into_inner);
        s.silences.contains_key(token) && !s.offline_tokens.contains(token)
    };
    while silent() {
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn encode_tagged_json(value: &Value) -> Value {
    match value {
        Value::Null => json!({ "t": "null" }),
        Value::Bool(b) => json!({ "t": "boolean", "v": b }),
        Value::Number(n) => json!({ "t": "number", "v": n }),
        Value::String(s) => json!({ "t": "string", "v": s }),
        Value::Array(items) => json!({
            "t": "array",
            "v": items.iter().map(encode_tagged_json).collect::<Vec<_>>(),
        }),
        Value::Object(map) => json!({
            "t": "object",
            "v": map
                .iter()
                .map(|(k, v)| json!([k, encode_tagged_json(v)]))
                .collect::<Vec<_>>(),
        }),
    }
}

fn decode_tagged_json(value: &Value) -> Value {
    let Some(tag) = value.get("t").and_then(Value::as_str) else {
        return value.clone();
    };
    match tag {
        "null" => Value::Null,
        "boolean" | "number" | "string" => value.get("v").cloned().unwrap_or(Value::Null),
        "integer" => value
            .get("v")
            .and_then(Value::as_str)
            .and_then(|s| s.parse::<i64>().ok())
            .map(Value::from)
            .unwrap_or(Value::Null),
        "array" => Value::Array(
            value
                .get("v")
                .and_then(Value::as_array)
                .map(|items| items.iter().map(decode_tagged_json).collect())
                .unwrap_or_default(),
        ),
        "object" => {
            let mut map = serde_json::Map::new();
            if let Some(entries) = value.get("v").and_then(Value::as_array) {
                for entry in entries {
                    if let Some(pair) = entry.as_array() {
                        if let (Some(k), Some(v)) =
                            (pair.first().and_then(Value::as_str), pair.get(1))
                        {
                            map.insert(k.to_owned(), decode_tagged_json(v));
                        }
                    }
                }
            }
            Value::Object(map)
        }
        _ => Value::Null,
    }
}

fn serve_websocket(
    mut stream: TcpStream,
    ws_key: String,
    token: String,
    actor_id: String,
    client_id: String,
    state: Arc<Mutex<LiveServerState>>,
) {
    use sha2::Digest as _;
    // Standard RFC 6455 Sec-WebSocket-Accept uses SHA-1; tungstenite computes it for us!
    let accept = tungstenite::handshake::derive_accept_key(ws_key.as_bytes());
    let resp = format!(
        "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n\r\n"
    );
    if stream.write_all(resp.as_bytes()).is_err() {
        return;
    }
    let _ = stream.set_read_timeout(Some(Duration::from_millis(25)));
    let mut ws =
        tungstenite::WebSocket::from_raw_socket(stream, tungstenite::protocol::Role::Server, None);
    let (tx, rx) = std::sync::mpsc::channel::<WsMessage>();
    let _ = sha2::Sha256::new(); // keep import clean

    // Register peer and immediately deliver any existing presence docs.
    {
        let mut s = state.lock().unwrap_or_else(PoisonError::into_inner);
        s.ws_peers.push((token.clone(), tx.clone()));
        for (scope_key, peers) in &s.presence {
            for ((p_actor, p_client), doc) in peers {
                let fanout = json!({
                    "event": "presence",
                    "data": {
                        "scopeKey": scope_key,
                        "kind": "join",
                        "actorId": p_actor,
                        "clientId": p_client,
                        "doc": doc,
                    }
                });
                let _ = tx.send(WsMessage::Text(fanout.to_string().into()));
            }
        }
    }

    let mut round_buf: Vec<u8> = Vec::new();
    loop {
        if state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .offline_tokens
            .contains(&token)
        {
            let _ = ws.close(None);
            break;
        }
        while let Ok(out) = rx.try_recv() {
            if ws.send(out).is_err() {
                return;
            }
        }
        match ws.read() {
            Ok(WsMessage::Binary(bytes)) => {
                // §8.7: `0x01`-tagged chunks carry an in-flight sync round.
                if let Some((&0x01, chunk)) = bytes.split_first() {
                    round_buf.extend_from_slice(chunk);
                    if let Ok(_msg) = decode_message(&round_buf) {
                        let req_bytes = std::mem::take(&mut round_buf);
                        let silence = silence_of(&state, &token);
                        if silence == Some(Silence::Unheard) {
                            continue;
                        }
                        let resp = state
                            .lock()
                            .unwrap_or_else(PoisonError::into_inner)
                            .handle_sync_message(&actor_id, &client_id, &req_bytes);
                        if silence.is_some() {
                            continue;
                        }
                        let mut framed = Vec::with_capacity(resp.len() + 1);
                        framed.push(0x01);
                        framed.extend_from_slice(&resp);
                        if ws.send(WsMessage::Binary(framed.into())).is_err() {
                            break;
                        }
                    }
                }
            }
            Ok(WsMessage::Text(text)) => {
                if let Ok(val) = serde_json::from_str::<Value>(&text) {
                    if val.get("event").and_then(Value::as_str) == Some("presence") {
                        let scope_key = val
                            .pointer("/data/scopeKey")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_owned();
                        let doc = val.pointer("/data/doc").cloned();
                        let mut s = state.lock().unwrap_or_else(PoisonError::into_inner);
                        let key = (actor_id.clone(), client_id.clone());
                        let (kind, payload_doc) = match doc {
                            Some(Value::Object(map)) => {
                                let obj = Value::Object(map);
                                s.presence
                                    .entry(scope_key.clone())
                                    .or_default()
                                    .insert(key, obj.clone());
                                ("update", Some(obj))
                            }
                            _ => {
                                if let Some(m) = s.presence.get_mut(&scope_key) {
                                    m.remove(&key);
                                }
                                ("leave", None)
                            }
                        };
                        let mut data = json!({
                            "scopeKey": scope_key,
                            "kind": kind,
                            "actorId": actor_id,
                            "clientId": client_id,
                        });
                        if let Some(d) = payload_doc {
                            data["doc"] = d;
                        }
                        let fanout = json!({ "event": "presence", "data": data });
                        s.broadcast_presence(WsMessage::Text(fanout.to_string().into()));
                    }
                }
            }
            Ok(WsMessage::Close(_)) => break,
            Ok(_) => {}
            Err(tungstenite::Error::Io(ref err))
                if matches!(
                    err.kind(),
                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                ) => {}
            Err(_) => break,
        }
    }

    // Real Syncular server cleans up a disconnected socket's ephemeral presence and broadcasts
    // `leave` to remaining peers on those scopes.
    {
        let mut s = state.lock().unwrap_or_else(PoisonError::into_inner);
        let key = (actor_id.clone(), client_id.clone());
        let mut left_scopes = Vec::new();
        for (scope_key, peers) in &mut s.presence {
            if peers.remove(&key).is_some() {
                left_scopes.push(scope_key.clone());
            }
        }
        for scope_key in left_scopes {
            let fanout = json!({
                "event": "presence",
                "data": {
                    "scopeKey": scope_key,
                    "kind": "leave",
                    "actorId": actor_id,
                    "clientId": client_id,
                }
            });
            s.broadcast_presence(WsMessage::Text(fanout.to_string().into()));
        }
    }
}

fn sync_both_until(
    a: &mut LiveSession,
    b: &mut LiveSession,
    pred: impl Fn(&LiveSession, &LiveSession) -> bool,
) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        let _ = a.flush_now();
        let _ = b.flush_now();
        a.source().replica.sync_now();
        b.source().replica.sync_now();
        let _ = a.sync_from_replica(now_ms());
        let _ = b.sync_from_replica(now_ms());
        if pred(a, b) {
            return;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

fn sync_one_until(a: &mut LiveSession, pred: impl Fn(&LiveSession) -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while Instant::now() < deadline {
        let _ = a.flush_now();
        a.source().replica.sync_now();
        let _ = a.sync_from_replica(now_ms());
        if pred(a) {
            return;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

// ---------------------------------------------------------------------------
// 1. Contract vector parity: prove our stand-in matches files-live.vectors.json
// ---------------------------------------------------------------------------

#[test]
fn standin_matches_all_files_live_contract_vectors() {
    let raw = include_str!("../../../../../syncular/files-live.vectors.json");
    let doc: Value = serde_json::from_str(raw).expect("parse files-live.vectors.json");
    let cases = doc["cases"].as_array().expect("cases array");
    assert_eq!(cases.len(), 25, "all 25 contract vector cases");

    for case in cases {
        let name = case["name"].as_str().expect("case name");
        let st = &case["state"];
        let caller = &case["caller"];
        let action = &case["action"];
        let expect = &case["expect"];

        let domain = st["domain"].as_str().expect("domain");
        let open_count = st["open_count"].as_u64().unwrap_or(0) as usize;
        let actor_id = caller["actor_id"].as_str().expect("actor_id");
        let client_id = caller["client_id"].as_str().expect("client_id");

        let mut server = LiveServerState {
            domain: domain.to_owned(),
            now_ms: 1_792_454_400_000,
            seq: 1,
            live_supported: true,
            actors: BTreeMap::new(),
            tokens: BTreeMap::new(),
            files: BTreeMap::new(),
            live: BTreeMap::new(),
            commits: Vec::new(),
            offline_tokens: BTreeSet::new(),
            silences: BTreeMap::new(),
            status_says: None,
            edits_say: None,
            saving_takes_ms: 0,
            openings_lost: 0,
            presence: BTreeMap::new(),
            ws_peers: Vec::new(),
            events: Vec::new(),
            conflict_copies: 0,
            total_push_bytes: 0,
            bindings: BTreeMap::new(),
            client_units: BTreeMap::new(),
        };

        if let Some(actors) = st["actors"].as_object() {
            for (aid, def) in actors {
                server.actors.insert(
                    aid.clone(),
                    ServerActor {
                        id: aid.clone(),
                        kind: def["kind"].as_str().unwrap_or("other").to_owned(),
                        role: def["role"].as_str().unwrap_or("none").to_owned(),
                        display_name: aid.clone(),
                    },
                );
            }
        }
        if let Some(entries) = st["entries"].as_object() {
            for (eid, def) in entries {
                let size = def["size"].as_u64().unwrap_or(0) as usize;
                server.files.insert(
                    eid.clone(),
                    ServerFile {
                        drive_key: format!("{domain}/notes"),
                        kind: def["kind"].as_str().unwrap_or("file").to_owned(),
                        lifecycle: def["lifecycle"].as_str().unwrap_or("live").to_owned(),
                        is_utf8: def["is_utf8"].as_bool().unwrap_or(false),
                        text: "x".repeat(size.min(1024)),
                        size,
                        revision: def["revision"]
                            .as_str()
                            .and_then(|r| r.parse().ok())
                            .unwrap_or(1),
                        content_id: def["content_id"].as_str().unwrap_or("").to_owned(),
                    },
                );
            }
        }
        if let Some(live_map) = st["live"].as_object() {
            for (eid, def) in live_map {
                let text = "a".repeat(def["text_bytes"].as_u64().unwrap_or(0).min(1024) as usize);
                server.live.insert(
                    eid.clone(),
                    ServerLiveRow {
                        id: eid.clone(),
                        domain: domain.to_owned(),
                        live_key: def["live_key"].as_str().unwrap_or("").to_owned(),
                        drive_key: def["drive_key"].as_str().unwrap_or("").to_owned(),
                        base_revision: def["base_revision"].as_str().unwrap_or("1").to_owned(),
                        base_content_id: def["base_content_id"].as_str().unwrap_or("").to_owned(),
                        base_text: text.clone(),
                        crdt: server_seed_yjs(&text),
                        opened_by_actor: def["opened_by_actor"].as_str().unwrap_or("").to_owned(),
                        opened_at_ms: def["opened_at_ms"].as_i64().unwrap_or(0),
                        checkpoint_at_ms: def["checkpoint_at_ms"].as_i64(),
                        updated_at_ms: def["updated_at_ms"].as_i64().unwrap_or(0),
                        last_editor_actor: None,
                        server_version: def["row_version"].as_i64().unwrap_or(1),
                    },
                );
            }
        }
        // Pad open_count if vector specifies extra open rows.
        while server.live.len() < open_count {
            let pad_id = format!("01J000000000000000000PAD{:02}", server.live.len());
            server.live.insert(
                pad_id.clone(),
                ServerLiveRow {
                    id: pad_id.clone(),
                    domain: domain.to_owned(),
                    live_key: format!("{domain}/{pad_id}"),
                    drive_key: format!("{domain}/notes"),
                    base_revision: "1".to_owned(),
                    base_content_id: sha256_content_id(""),
                    base_text: String::new(),
                    crdt: server_seed_yjs(""),
                    opened_by_actor: "person-a".to_owned(),
                    opened_at_ms: 1_792_454_400_000,
                    checkpoint_at_ms: None,
                    updated_at_ms: 1_792_454_400_000,
                    last_editor_actor: None,
                    server_version: 1,
                },
            );
        }

        let kind = action["kind"].as_str().expect("action.kind");
        let entry_id = action["entry_id"].as_str().expect("entry_id");
        let actual: Result<(), &'static str> = match kind {
            "row_write" => (|| {
                server.is_editor_actor(actor_id)?;
                match action["op"].as_str().unwrap_or("") {
                    "insert" => return Err("files_live.open_via_command"),
                    "delete" => return Err("files_live.close_via_command"),
                    _ => {}
                }
                if action["changed_columns"]
                    .as_array()
                    .is_some_and(|cols| cols.iter().any(|c| c.as_str() != Some("crdt")))
                {
                    return Err("files_live.metadata_immutable");
                }
                if action["crdt_valid"].as_bool() == Some(false) {
                    return Err("files_live.invalid_crdt");
                }
                if action["incoming_crdt_bytes"]
                    .as_u64()
                    .is_some_and(|b| b as usize > FILES_LIVE_LIMITS.crdt_max_bytes)
                    || action["merged_crdt_bytes"]
                        .as_u64()
                        .is_some_and(|b| b as usize > FILES_LIVE_LIMITS.crdt_max_bytes)
                    || action["merged_text_bytes"]
                        .as_u64()
                        .is_some_and(|b| b as usize > FILES_LIVE_LIMITS.max_bytes)
                {
                    return Err("files_live.too_large");
                }
                Ok(())
            })(),
            "files.live_open" | "files.live_checkpoint" | "files.live_close" => (|| {
                server.is_editor_actor(actor_id)?;
                if action["version"].as_i64() != Some(1) {
                    return Err("files_live.unsupported_version");
                }
                let req_id = action["request_id"].as_str().unwrap_or("");
                if ulid::Ulid::from_string(req_id).is_err() {
                    return Err("files_live.invalid_request");
                }
                if action["reused_digest_mismatch"].as_bool() == Some(true) {
                    return Err("files_live.idempotency_mismatch");
                }
                let _ = client_id;
                match kind {
                    "files.live_open" => server.open_live(actor_id, entry_id).map(|_| ()),
                    "files.live_checkpoint" => {
                        server.checkpoint_live(actor_id, entry_id).map(|_| ())
                    }
                    "files.live_close" => server
                        .close_live(actor_id, entry_id, action["expected_row_version"].as_i64())
                        .map(|_| ()),
                    _ => unreachable!(),
                }
            })(),
            other => panic!("unexpected vector action kind {other}"),
        };

        let expected_outcome = expect["outcome"].as_str().expect("expect.outcome");
        if expected_outcome == "accepted" {
            assert!(
                actual.is_ok(),
                "vector {name:?}: expected accepted, got {actual:?}"
            );
        } else {
            let expected_code = expect["code"].as_str().expect("expect.code");
            assert_eq!(
                actual.err(),
                Some(expected_code),
                "vector {name:?}: wrong refusal code"
            );
        }
    }
}

// ---------------------------------------------------------------------------
// 2. Two real SQLite clients: concurrent edits at same place + presence + Polish
// ---------------------------------------------------------------------------

#[test]
fn two_sqlite_clients_merge_concurrent_edits_at_same_place_and_exchange_presence() {
    let server = LiveTestServer::start("alpha");
    let tok_a = server.add_actor("person-a", "dev-a", "person", "owner", "Anna Nowak");
    let tok_b = server.add_actor("person-b", "dev-b", "person", "editor", "Piotr Kowalski");
    let entry_id = "01J0000000000000000000F001";
    server.add_file(entry_id, "Start End");

    let dir_a = TempDir::new().expect("dir a");
    let dir_b = TempDir::new().expect("dir b");
    let src_a = server.open_sqlite_client(&dir_a, "person-a", "dev-a", &tok_a);
    let src_b = server.open_sqlite_client(&dir_b, "person-b", "dev-b", &tok_b);

    let (join_a, sess_a) = LiveSession::join(src_a, entry_id, None, Duration::ZERO, &[]);
    let (join_b, sess_b) = LiveSession::join(src_b, entry_id, None, Duration::ZERO, &[]);
    assert_eq!(join_a.status, LiveJoinStatus::Live);
    assert_eq!(join_b.status, LiveJoinStatus::Live);
    let mut a = sess_a.expect("session a");
    let mut b = sess_b.expect("session b");

    // Both edit at the exact same UTF-16 offset (index 5, between "Start" and " End")
    // including Polish letters before syncing!
    server.set_offline(&tok_a, true);
    server.set_offline(&tok_b, true);
    a.edit(
        &[LiveTextSplice {
            from: 5,
            to: 5,
            insert: " Łódź".to_owned(),
        }],
        true,
    );
    b.edit(
        &[LiveTextSplice {
            from: 5,
            to: 5,
            insert: " Kraków".to_owned(),
        }],
        true,
    );
    server.set_offline(&tok_a, false);
    server.set_offline(&tok_b, false);

    sync_both_until(&mut a, &mut b, |sa, sb| {
        sa.text() == sb.text() && sa.text().contains("Łódź") && sa.text().contains("Kraków")
    });
    assert_eq!(a.text(), b.text());
    assert!(a.text().contains("Łódź"));
    assert!(a.text().contains("Kraków"));

    // Ephemeral presence cursor with display name resolved from domain `actors` directory.
    assert!(b.set_presence(Some(5), Some(12)));
    sync_one_until(&mut a, |sa| {
        sa.peers()
            .iter()
            .any(|p| p.actor_id == "person-b" && p.anchor == Some(5) && p.head == Some(12))
    });
    let peer_b = a
        .peers()
        .into_iter()
        .find(|p| p.actor_id == "person-b")
        .expect("peer b cursor");
    assert_eq!(peer_b.display_name, "Piotr Kowalski");

    // Checkpoint saves merged text through files.put!
    let ckpt = a.checkpoint().expect("checkpoint");
    assert!(ckpt.checkpointed);
    assert_eq!(server.file_text(entry_id), a.text());
    assert_eq!(server.file_revision(entry_id), 2);

    a.source().replica.close();
    b.source().replica.close();
    a.source().replica.join();
    b.source().replica.join();
}

// ---------------------------------------------------------------------------
// 3. Offline and back (including idle-reaper row close while offline -> no letter lost)
// ---------------------------------------------------------------------------

#[test]
fn offline_and_back_recovers_even_when_server_closed_row_while_disconnected() {
    let server = LiveTestServer::start("alpha");
    let tok_a = server.add_actor("person-a", "dev-a", "person", "owner", "Anna");
    let tok_b = server.add_actor("person-b", "dev-b", "person", "editor", "Piotr");
    let entry_id = "01J0000000000000000000F002";
    server.add_file(entry_id, "Line 1\nLine 2\n");

    let dir_a = TempDir::new().expect("dir a");
    let dir_b = TempDir::new().expect("dir b");
    let src_a = server.open_sqlite_client(&dir_a, "person-a", "dev-a", &tok_a);
    let src_b = server.open_sqlite_client(&dir_b, "person-b", "dev-b", &tok_b);

    let (_, sess_a) = LiveSession::join(src_a, entry_id, None, Duration::ZERO, &[]);
    let (_, sess_b) = LiveSession::join(src_b, entry_id, None, Duration::ZERO, &[]);
    let mut a = sess_a.expect("session a");
    let mut b = sess_b.expect("session b");

    // Client A loses its network connection and types on Line 1.
    server.set_offline(&tok_a, true);
    a.edit(
        &[LiveTextSplice {
            from: 6,
            to: 6,
            insert: " [offline-A]".to_owned(),
        }],
        true,
    );

    // Client B edits Line 2, checkpoints, and closes the live row while A is still offline!
    b.edit(
        &[LiveTextSplice {
            from: 13,
            to: 13,
            insert: " [online-B]".to_owned(),
        }],
        true,
    );
    sync_one_until(&mut b, |sb| {
        sb.peers().is_empty()
            && server
                .live_text(entry_id)
                .is_some_and(|t| t.contains("[online-B]"))
    });
    let leave_b = b.leave(true, &[]);
    assert!(leave_b.closed, "B closed the live row while A was offline");
    assert!(server.live_text(entry_id).is_none());
    assert!(server.file_text(entry_id).contains("[online-B]"));

    // Client A comes back online: its sparse push meets sync.row_missing, so A reopens the file
    // and applies its local diff onto the reopened doc -> ZERO letters lost on either side!
    server.set_offline(&tok_a, false);
    sync_one_until(&mut a, |sa| {
        sa.text().contains("[offline-A]")
            && sa.text().contains("[online-B]")
            && server
                .live_text(entry_id)
                .is_some_and(|t| t.contains("[offline-A]") && t.contains("[online-B]"))
    });
    assert!(a.text().contains("[offline-A]"));
    assert!(a.text().contains("[online-B]"));

    a.source().replica.close();
    b.source().replica.close();
    a.source().replica.join();
    b.source().replica.join();
}

// ---------------------------------------------------------------------------
// 4. Per-client Undo over two real SQLite replicas
// ---------------------------------------------------------------------------

#[test]
fn undo_takes_back_only_own_changes_across_two_sqlite_replicas() {
    let server = LiveTestServer::start("alpha");
    let tok_a = server.add_actor("person-a", "dev-a", "person", "owner", "Anna");
    let tok_b = server.add_actor("person-b", "dev-b", "person", "editor", "Piotr");
    let entry_id = "01J0000000000000000000F003";
    server.add_file(entry_id, "Alpha Beta");

    let dir_a = TempDir::new().expect("dir a");
    let dir_b = TempDir::new().expect("dir b");
    let src_a = server.open_sqlite_client(&dir_a, "person-a", "dev-a", &tok_a);
    let src_b = server.open_sqlite_client(&dir_b, "person-b", "dev-b", &tok_b);

    let (_, sess_a) = LiveSession::join(src_a, entry_id, None, Duration::ZERO, &[]);
    let (_, sess_b) = LiveSession::join(src_b, entry_id, None, Duration::ZERO, &[]);
    let mut a = sess_a.expect("session a");
    let mut b = sess_b.expect("session b");

    a.edit(
        &[LiveTextSplice {
            from: 5,
            to: 5,
            insert: " [by-A]".to_owned(),
        }],
        true,
    );
    sync_both_until(&mut a, &mut b, |sa, sb| {
        sa.text() == sb.text() && sb.text().contains("[by-A]")
    });

    let b_pos = b.text().encode_utf16().count() as u32;
    b.edit(
        &[LiveTextSplice {
            from: b_pos,
            to: b_pos,
            insert: " [by-B]".to_owned(),
        }],
        true,
    );
    sync_both_until(&mut a, &mut b, |sa, sb| {
        sa.text() == sb.text() && sa.text().contains("[by-B]")
    });

    // A presses Undo: ONLY `[by-A]` reverts, `[by-B]` stays intact on BOTH clients!
    let (changed, after_undo) = a.undo();
    assert!(changed);
    assert_eq!(after_undo, "Alpha Beta [by-B]");
    sync_both_until(&mut a, &mut b, |sa, sb| {
        sa.text() == "Alpha Beta [by-B]" && sb.text() == "Alpha Beta [by-B]"
    });
    assert_eq!(b.text(), "Alpha Beta [by-B]");

    a.source().replica.close();
    b.source().replica.close();
    a.source().replica.join();
    b.source().replica.join();
}

// ---------------------------------------------------------------------------
// 5. Hand-over in BOTH directions with unsaved text + outside change merge
// ---------------------------------------------------------------------------

#[test]
fn handover_both_directions_with_unsaved_text_and_outside_change_without_conflict_copy() {
    let server = LiveTestServer::start("alpha");
    let tok_a = server.add_actor("person-a", "dev-a", "person", "owner", "Anna");
    let tok_b = server.add_actor("person-b", "dev-b", "person", "editor", "Piotr");
    let entry_id = "01J0000000000000000000F004";
    server.add_file(entry_id, "Heading\nBody\nFooter\n");

    let dir_a = TempDir::new().expect("dir a");
    let dir_b = TempDir::new().expect("dir b");
    let src_a = server.open_sqlite_client(&dir_a, "person-a", "dev-a", &tok_a);
    let src_b = server.open_sqlite_client(&dir_b, "person-b", "dev-b", &tok_b);

    // Client B opens live and edits Footer.
    let (_, sess_b) = LiveSession::join(src_b, entry_id, None, Duration::ZERO, &[]);
    let mut b = sess_b.expect("session b");
    let footer_end = b.text().encode_utf16().count() as u32;
    b.edit(
        &[LiveTextSplice {
            from: footer_end,
            to: footer_end,
            insert: "By B\n".to_owned(),
        }],
        true,
    );
    sync_one_until(&mut b, |_| {
        server
            .live_text(entry_id)
            .is_some_and(|t| t.contains("By B"))
    });

    // Direction 1 (Ordinary -> Live with unsaved text): Client A had an unsaved local edit to
    // Heading before going live. Joining merges A's unsaved draft onto B's live text with zero loss!
    let (join_a, sess_a) = LiveSession::join(
        src_a,
        entry_id,
        Some(LiveUnsavedDraft {
            base_text: "Heading\nBody\nFooter\n".to_owned(),
            draft_text: "Heading (unsaved A)\nBody\nFooter\n".to_owned(),
        }),
        Duration::ZERO,
        &[],
    );
    assert_eq!(join_a.status, LiveJoinStatus::Live);
    let mut a = sess_a.expect("session a");
    sync_both_until(&mut a, &mut b, |sa, sb| {
        sa.text() == sb.text()
            && sa.text().contains("Heading (unsaved A)")
            && sa.text().contains("By B")
    });

    // Outside change (e.g. an agent edits the file on disk via files.put): server merges it into
    // files_live.crdt with ZERO conflict copies, and both live clients receive it!
    server.outside_put(entry_id, "Heading\nBody (edited by agent)\nFooter\n");
    sync_both_until(&mut a, &mut b, |sa, sb| {
        sa.text() == sb.text() && sa.text().contains("Body (edited by agent)")
    });
    assert!(a.text().contains("Heading (unsaved A)"));
    assert!(a.text().contains("Body (edited by agent)"));
    assert!(a.text().contains("By B"));
    assert_eq!(
        server
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .conflict_copies,
        0
    );

    // Direction 2 (Live -> Ordinary with unsaved text): Client A disconnects and leaves live
    // with uncheckpointed text -> `leave` returns `dirty = true` and preserves every letter!
    server.set_offline(&tok_a, true);
    a.edit(
        &[LiveTextSplice {
            from: 0,
            to: 0,
            insert: "TOP: ".to_owned(),
        }],
        false,
    );
    let left = a.leave(true, &[]);
    assert!(!left.closed, "cannot close on server while offline");
    assert!(left.dirty, "uncheckpointed text remains marked dirty");
    assert!(left.text.starts_with("TOP: Heading (unsaved A)"));
    assert!(left.text.contains("Body (edited by agent)"));
    assert!(left.text.contains("By B"));

    a.source().replica.close();
    b.source().replica.close();
    a.source().replica.join();
    b.source().replica.join();
}

// ---------------------------------------------------------------------------
// 6. Reader watches live, role removal while typing, no_eligible_writer, unsupported server
// ---------------------------------------------------------------------------

#[test]
fn reader_watches_live_and_role_removal_while_typing_and_no_eligible_writer() {
    let server = LiveTestServer::start("alpha");
    let tok_owner = server.add_actor("person-a", "dev-a", "person", "owner", "Anna");
    let tok_reader = server.add_actor("person-r", "dev-r", "person", "reader", "Radek");
    let tok_editor = server.add_actor("person-e", "dev-e", "person", "editor", "Ewa");
    let tok_agent = server.add_actor("agent-x", "bridge-x", "agent", "editor", "Agent X");
    let entry_id = "01J0000000000000000000F005";
    server.add_file(entry_id, "Initial");

    let dir_a = TempDir::new().expect("dir a");
    let dir_r = TempDir::new().expect("dir r");
    let dir_e = TempDir::new().expect("dir e");
    let dir_ag = TempDir::new().expect("dir ag");

    let src_owner = server.open_sqlite_client(&dir_a, "person-a", "dev-a", &tok_owner);
    let src_reader = server.open_sqlite_client(&dir_r, "person-r", "dev-r", &tok_reader);
    let src_editor = server.open_sqlite_client(&dir_e, "person-e", "dev-e", &tok_editor);
    let src_agent = server.open_sqlite_client(&dir_ag, "agent-x", "bridge-x", &tok_agent);

    // Owner opens live file.
    let (j_owner, s_owner) = LiveSession::join(src_owner, entry_id, None, Duration::ZERO, &[]);
    assert_eq!(j_owner.status, LiveJoinStatus::Live);
    let mut owner = s_owner.expect("owner session");

    // Agent is refused.
    let (j_agent, s_agent) =
        LiveSession::join(src_agent.clone(), entry_id, None, Duration::ZERO, &[]);
    assert_eq!(j_agent.status, LiveJoinStatus::Unavailable);
    assert!(s_agent.is_none());

    // Reader joins read-only and sees live edits arrive!
    let (j_reader, s_reader) = LiveSession::join(src_reader, entry_id, None, Duration::ZERO, &[]);
    assert_eq!(j_reader.status, LiveJoinStatus::ReadOnly);
    assert_eq!(j_reader.role, LiveRole::Reader);
    assert!(j_reader.message.is_some());
    let mut reader = s_reader.expect("reader session");

    // Reader cannot write.
    let reader_edit = reader.edit(
        &[LiveTextSplice {
            from: 0,
            to: 0,
            insert: "nope".to_owned(),
        }],
        true,
    );
    assert_eq!(
        reader_edit.refused_code.as_deref(),
        Some("files_live.not_editor")
    );

    // Owner types -> reader watches live!
    owner.edit(
        &[LiveTextSplice {
            from: 7,
            to: 7,
            insert: " + live".to_owned(),
        }],
        true,
    );
    sync_both_until(&mut owner, &mut reader, |_, r| r.text() == "Initial + live");
    assert_eq!(reader.text(), "Initial + live");

    // Role removal while typing: owner is downgraded to reader while editing!
    server.set_role("person-a", "reader");
    owner.edit(
        &[LiveTextSplice {
            from: 14,
            to: 14,
            insert: " + after-loss".to_owned(),
        }],
        true,
    );
    sync_one_until(&mut owner, |o| o.role() == LiveRole::None);
    let snap = owner.sync_from_replica(now_ms());
    assert_eq!(snap.role, LiveRole::None);
    assert_eq!(snap.refused_code.as_deref(), Some("files_live.not_editor"));
    assert!(snap.message.is_some());

    // `files_live.no_eligible_writer`: opener (`person-a`, also last editor) lost role, so
    // server sweep leaves the file open and unsaved and logs `files_live.no_eligible_writer`!
    server.advance_clock_ms((FILES_LIVE_LIMITS.checkpoint_interval_ms + 5_000) as i64);
    let (ckpts, closed) = server.sweep();
    assert!(ckpts.is_empty());
    assert!(closed.is_empty());
    assert!(server
        .events()
        .contains(&"files_live.no_eligible_writer".to_owned()));

    // A third person who STILL holds `editor` opens the live file and is told in plain words
    // that it is open and unsaved (`no_eligible_writer`), then saves it via `checkpoint`!
    let (j_editor, s_editor) = LiveSession::join(src_editor, entry_id, None, Duration::ZERO, &[]);
    assert_eq!(j_editor.status, LiveJoinStatus::Live);
    let mut editor = s_editor.expect("editor session");
    let from = now_ms();
    let warned = (0..=90)
        .find(|second| {
            editor
                .sync_from_replica(from + second * 1_000)
                .no_eligible_writer
        })
        .expect(
            "editor must be warned when live file stayed open & unsaved past a save that was due",
        );
    assert!(warned > 60, "after {warned} s a save may still be due");
    let saved = editor.checkpoint().expect("editor saves unsaved live file");
    assert!(saved.checkpointed);
    assert!(!saved.no_eligible_writer);
    assert_eq!(server.file_text(entry_id), "Initial + live");

    owner.source().replica.close();
    reader.source().replica.close();
    editor.source().replica.close();
    src_agent.replica.close();
    owner.source().replica.join();
    reader.source().replica.join();
    editor.source().replica.join();
    src_agent.replica.join();
}

#[test]
fn unsupported_server_offers_nothing_and_512kib_file_says_too_large() {
    let server = LiveTestServer::start("alpha");
    let tok = server.add_actor("person-a", "dev-a", "person", "owner", "Anna");
    let small_id = "01J0000000000000000000F006";
    let huge_id = "01J0000000000000000000F007";
    server.add_file(small_id, "hello");
    server.add_file(huge_id, &"a".repeat(FILES_LIVE_LIMITS.max_bytes + 1));

    let dir = TempDir::new().expect("dir");
    let src = server.open_sqlite_client(&dir, "person-a", "dev-a", &tok);

    // 1. Server does not know live files yet -> Unsupported, no message!
    server.set_live_supported(false);
    let (unsup, s1) = LiveSession::join(src.clone(), small_id, None, Duration::ZERO, &[]);
    assert_eq!(unsup.status, LiveJoinStatus::Unsupported);
    assert!(unsup.message.is_none());
    assert!(s1.is_none());

    // 2. Server supports live files, but file is > 512 KiB -> TooLarge with plain words!
    server.set_live_supported(true);
    let (large, s2) = LiveSession::join(src.clone(), huge_id, None, Duration::ZERO, &[]);
    assert_eq!(large.status, LiveJoinStatus::TooLarge);
    assert!(large
        .message
        .as_deref()
        .is_some_and(|m| m.contains("512 KiB")));
    assert!(s2.is_none());

    src.replica.close();
    src.replica.join();
}

// ---------------------------------------------------------------------------
// 7. 400 KiB measurement: whole-state push vs coalesced incremental delta push
// ---------------------------------------------------------------------------

#[test]
fn measure_400kib_whole_state_vs_coalesced_delta_push() {
    let text_400k = "Lorem ipsum dolor sit amet, zażółć gęślą jaźń.\n".repeat(8_000);
    assert!(
        text_400k.len() >= 400 * 1024 && text_400k.len() <= FILES_LIVE_LIMITS.max_bytes,
        "fixture size is {} bytes (~400 KiB)",
        text_400k.len()
    );

    // Baseline (what vendored syncular-client crdt_insert_text does): 20 keystrokes each encoding
    // the WHOLE Yjs document state and pushing it.
    let mut whole_doc = LiveCrdtDoc::from_seed_text(&text_400k);
    let t_whole = Instant::now();
    let mut whole_bytes = 0usize;
    for i in 0..20u32 {
        whole_doc
            .apply_local_splices(&[LiveTextSplice {
                from: i,
                to: i,
                insert: "a".to_owned(),
            }])
            .expect("insert");
        whole_bytes += whole_doc.encode_full_state().len();
    }
    let whole_elapsed = t_whole.elapsed();

    // Our approach: 20 rapid keystrokes coalesced into 1 incremental delta over a real SQLite
    // SyncularReplica + LiveTestServer!
    let server = LiveTestServer::start("alpha");
    let tok = server.add_actor("person-a", "dev-a", "person", "owner", "Anna");
    let entry_id = "01J0000000000000000000F400";
    server.add_file(entry_id, &text_400k);

    let dir = TempDir::new().expect("dir");
    let src = server.open_sqlite_client(&dir, "person-a", "dev-a", &tok);
    // A window that cannot run out on a slow machine: what is counted here is pushes and bytes. The times are only printed.
    assert_eq!(DEFAULT_COALESCE_WINDOW, Duration::from_millis(250));
    let window = Duration::from_secs(3_600);
    let (_, sess) = LiveSession::join(src, entry_id, None, window, &[]);
    let mut session = sess.expect("400 KiB session");

    let t_delta = Instant::now();
    for i in 0..20u32 {
        let ans = session.edit(
            &[LiveTextSplice {
                from: i,
                to: i,
                insert: "a".to_owned(),
            }],
            false,
        );
        assert!(ans.accepted, "edit {i} was taken");
        assert!(
            !ans.flushed,
            "edits within the window are not pushed one by one"
        );
    }
    // Single flush (as when the window is over, or on blur/save):
    let pushed = session.flush_now().expect("flush single coalesced delta");
    let delta_elapsed = t_delta.elapsed();

    sync_one_until(&mut session, |_| {
        server
            .live_text(entry_id)
            .is_some_and(|t| t.starts_with("aaaaaaaaaaaaaaaaaaaa"))
    });
    let (push_count, delta_bytes) = session.push_stats();

    eprintln!(
        "[400 KiB measure] file={} B | whole-state 20 edits: {} B in {:?} | coalesced delta 20 edits: {} push, {} B (last={} B) in {:?}",
        text_400k.len(),
        whole_bytes,
        whole_elapsed,
        push_count,
        delta_bytes,
        pushed,
        delta_elapsed,
    );

    assert_eq!(push_count, 1, "20 rapid edits coalesced into 1 push");
    assert!(
        (delta_bytes as usize) < 512,
        "incremental delta should be tiny (<512 B), was {delta_bytes} B"
    );
    assert!(
        whole_bytes > 7_000_000,
        "20 whole-state pushes exceed 7 MB (was {whole_bytes} B)"
    );

    session.source().replica.close();
    session.source().replica.join();
}

// ---------------------------------------------------------------------------
// 9. Privacy & agent-fence guarantees: zero file letters in logs or settings,
//    and catalogue wire fence refuses agents on every files.live_* op.
// ---------------------------------------------------------------------------

#[test]
fn no_file_letters_in_logs_or_settings_and_catalogue_fences_agents() {
    use keeper_files_api::catalogue::OPERATIONS;
    use keeper_runtime_api::{Effect, ErrorCode};

    let live_ops: Vec<_> = OPERATIONS
        .iter()
        .filter(|op| op.id.starts_with("files.live_"))
        .collect();
    assert_eq!(live_ops.len(), 8, "all 8 files.live_* ops registered");
    for op in &live_ops {
        if let Some(refuse) = op.wire_refuse {
            let err = refuse(&json!({})).expect_err("wire_refuse must reject wire/agent callers");
            assert_eq!(err.code, ErrorCode::Refused);
            assert!(
                format!("{err:?}").contains("files_live.agent_refused"),
                "expected files_live.agent_refused in {err:?}"
            );
        } else {
            assert_eq!(
                op.effect,
                Effect::Decide,
                "live op {} without wire_refuse must be local-only Effect::Decide",
                op.id
            );
        }
    }

    #[derive(Default)]
    struct LogCapture(Arc<Mutex<Vec<String>>>);

    struct FieldVisitor(String);
    impl tracing::field::Visit for FieldVisitor {
        fn record_debug(&mut self, field: &tracing::field::Field, value: &dyn std::fmt::Debug) {
            self.0.push_str(&format!(" {}={value:?}", field.name()));
        }
        fn record_str(&mut self, field: &tracing::field::Field, value: &str) {
            self.0.push_str(&format!(" {}={value}", field.name()));
        }
    }

    impl tracing::Subscriber for LogCapture {
        fn enabled(&self, _metadata: &tracing::Metadata<'_>) -> bool {
            true
        }
        fn new_span(&self, _span: &tracing::span::Attributes<'_>) -> tracing::span::Id {
            tracing::span::Id::from_u64(1)
        }
        fn record(&self, _span: &tracing::span::Id, _values: &tracing::span::Record<'_>) {}
        fn record_follows_from(&self, _span: &tracing::span::Id, _follows: &tracing::span::Id) {}
        fn event(&self, event: &tracing::Event<'_>) {
            let mut v = FieldVisitor(String::new());
            event.record(&mut v);
            self.0
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(v.0);
        }
        fn enter(&self, _span: &tracing::span::Id) {}
        fn exit(&self, _span: &tracing::span::Id) {}
    }

    let captured = Arc::new(Mutex::new(Vec::<String>::new()));
    let _guard = tracing::subscriber::set_default(LogCapture(Arc::clone(&captured)));

    let canary_init = "CANARY_INITIAL_SECRET_7193";
    let canary_edit = "CANARY_TYPED_ZAŻÓŁĆ_4821";

    let server = LiveTestServer::start("alpha");
    let tok = server.add_actor("person-a", "dev-a", "person", "owner", "Anna");
    let entry_id = "01J0000000000000000000F999";
    server.add_file(entry_id, canary_init);

    let dir = TempDir::new().expect("dir");
    let src = server.open_sqlite_client(&dir, "person-a", "dev-a", &tok);
    let (_, sess) = LiveSession::join(src, entry_id, None, Duration::ZERO, &[]);
    let mut session = sess.expect("session");
    session.edit(
        &[LiveTextSplice {
            from: canary_init.encode_utf16().count() as u32,
            to: canary_init.encode_utf16().count() as u32,
            insert: format!(" {canary_edit}"),
        }],
        true,
    );
    sync_one_until(&mut session, |_| {
        server
            .live_text(entry_id)
            .is_some_and(|t| t.contains(canary_edit))
    });
    let _ = session.checkpoint().expect("checkpoint");
    let _ = session.undo();
    let _ = session.redo();
    let _ = session.leave(true, &[]);

    let settings_rows = session
        .source()
        .replica
        .query("SELECT value FROM settings_values", &[])
        .unwrap_or_default();
    for row in &settings_rows {
        let s = serde_json::to_string(row).unwrap_or_default();
        assert!(!s.contains(canary_init) && !s.contains(canary_edit));
    }

    let logs = captured.lock().unwrap_or_else(PoisonError::into_inner);
    for line in logs.iter() {
        assert!(
            !line.contains(canary_init) && !line.contains(canary_edit),
            "file content leaked into tracing log: {line}"
        );
    }

    session.source().replica.close();
    session.source().replica.join();
}

// ---------------------------------------------------------------------------
// 10. Base-version rebasing, `files_live.resync`, and atomic refusal (Findings 1 & 2)
// ---------------------------------------------------------------------------

#[test]
fn base_version_rebasing_resync_and_atomic_refusal_over_real_sqlite_replicas() {
    let server = LiveTestServer::start("alpha");
    let tok_a = server.add_actor("person-a", "dev-a", "person", "owner", "Anna");
    let tok_b = server.add_actor("person-b", "dev-b", "person", "editor", "Piotr");
    let entry_id = "01J0000000000000000000F910";
    server.add_file(entry_id, "Hello world");

    let dir_a = TempDir::new().expect("dir a");
    let dir_b = TempDir::new().expect("dir b");
    let src_a = server.open_sqlite_client(&dir_a, "person-a", "dev-a", &tok_a);
    let src_b = server.open_sqlite_client(&dir_b, "person-b", "dev-b", &tok_b);

    let (join_a, sess_a) = LiveSession::join(src_a, entry_id, None, Duration::ZERO, &[]);
    let (_, sess_b) = LiveSession::join(src_b, entry_id, None, Duration::ZERO, &[]);
    let mut a = sess_a.expect("session a");
    let mut b = sess_b.expect("session b");
    let initial_v = join_a.doc_version;

    // 1. Peer B prepends "Peer: " and syncs onto A's replica -> A advances past `initial_v`.
    b.edit(
        &[LiveTextSplice {
            from: 0,
            to: 0,
            insert: "Peer: ".to_owned(),
        }],
        true,
    );
    sync_both_until(&mut a, &mut b, |sa, _| sa.text() == "Peer: Hello world");
    assert!(a.doc_version() > initial_v);

    // 2. Editor A sends an edit anchored at `initial_v` ("!" at offset 11 of "Hello world").
    //    Core MUST rebase it onto "Peer: Hello world" -> "Peer: Hello world!" (NOT offset 11!).
    let rebased_ans = a.edit_at(
        Some(initial_v),
        1,
        &[LiveTextSplice {
            from: 11,
            to: 11,
            insert: "!".to_owned(),
        }],
        true,
    );
    assert!(rebased_ans.accepted);
    assert_eq!(rebased_ans.last_applied_edit_id, 1);
    assert_eq!(rebased_ans.text.as_deref(), Some("Peer: Hello world!"));
    assert_eq!(a.text(), "Peer: Hello world!");

    // 3. Evict older versions via bounded history cap -> stale `base_version` triggers
    //    `files_live.resync` carrying authoritative `(doc_version, text)` and ZERO mutations!
    a.set_version_history_cap(2);
    for i in 0..4u64 {
        let len = a.text().encode_utf16().count() as u32;
        let ans = a.edit_at(
            Some(a.doc_version()),
            2 + i,
            &[LiveTextSplice {
                from: len,
                to: len,
                insert: ".".to_owned(),
            }],
            true,
        );
        assert!(ans.accepted);
    }
    let before_resync = a.text();
    let resync_ans = a.edit_at(
        Some(initial_v),
        99,
        &[LiveTextSplice {
            from: 0,
            to: 0,
            insert: "X".to_owned(),
        }],
        true,
    );
    assert!(!resync_ans.accepted);
    assert_eq!(
        resync_ans.refused_code.as_deref(),
        Some("files_live.resync")
    );
    assert_eq!(resync_ans.text.as_deref(), Some(before_resync.as_str()));
    assert_eq!(a.text(), before_resync);

    // 4. Finding 2 — Atomic refusal:
    //    (a) Multi-splice where splice 1 is valid and splice 2 is out-of-bounds MUST NOT apply
    //        splice 1!
    let before_bad = a.text();
    let bad_ans = a.edit_at(
        Some(a.doc_version()),
        100,
        &[
            LiveTextSplice {
                from: 0,
                to: 0,
                insert: "PARTIAL_".to_owned(),
            },
            LiveTextSplice {
                from: 99_999,
                to: 99_999,
                insert: "BOOM".to_owned(),
            },
        ],
        true,
    );
    assert!(!bad_ans.accepted);
    assert_eq!(
        bad_ans.refused_code.as_deref(),
        Some("files_live.invalid_request")
    );
    assert_eq!(
        a.text(),
        before_bad,
        "splice 1 must not be partially applied"
    );

    //    (b) Accepted edit `" good"` followed in the SAME undo batch by an oversized paste
    //        (>512 KiB): MUST refuse with `files_live.too_large` WITHOUT rolling back `" good"`!
    let cur_len = a.text().encode_utf16().count() as u32;
    let good_ans = a.edit_at(
        Some(a.doc_version()),
        101,
        &[LiveTextSplice {
            from: cur_len,
            to: cur_len,
            insert: " good".to_owned(),
        }],
        true,
    );
    assert!(good_ans.accepted);
    let after_good = a.text();
    assert!(after_good.ends_with(" good"));

    let huge = "x".repeat(FILES_LIVE_LIMITS.max_bytes + 128);
    let big_ans = a.edit_at(
        Some(a.doc_version()),
        102,
        &[LiveTextSplice {
            from: 0,
            to: 0,
            insert: huge,
        }],
        true,
    );
    assert!(!big_ans.accepted);
    assert_eq!(
        big_ans.refused_code.as_deref(),
        Some("files_live.too_large")
    );
    assert_eq!(big_ans.text.as_deref(), Some(after_good.as_str()));
    assert_eq!(
        a.text(),
        after_good,
        "too_large refusal must NEVER undo older letters in the same undo batch"
    );

    a.source().replica.close();
    b.source().replica.close();
    a.source().replica.join();
    b.source().replica.join();
}
