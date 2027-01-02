#![cfg(all(feature = "module", unix))]
//! Synthetic scale benchmark for `keeper-graph` hot paths (zero private data).
//!
//! Seeds a real on-disk `SyncularReplica` matching realistic production scale:
//! ~7,500 `kg_nodes`, ~9,100 `kg_edges`, ~331 `kg_tags`, ~12,535 `kg_node_tags`,
//! ~7,400 `kg_file_refs`, ~220,930 `files_entries`.
//!
//! Run with:
//! `cargo nextest run --manifest-path src-tauri/Cargo.toml -p keeper-graph --features module --test perf_bench --run-ignored all --nocapture`

use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use keeper_graph::module::{DomainBinding, GraphConfig, GraphModule};
use keeper_graph::proposed_texts::ProposedTexts;
use keeper_graph::protocol::generated::{
    GENERATOR, GENERATOR_NAME, MODEL_NAME, SOURCE_NAME, SUMMARY,
};
use keeper_graph::wire_host::{GraphWireHost, HeldDomain};
use keeper_ports::{
    BlobBody, CommandResult, Covered, Delivery, Peer, RefusedCommit, Replica, ReplicaError,
    ReplicaSpec, ReplicaState, RowOp, RowWrites, RowsAt, Source, Unit, UploadRefusal, WindowBase,
    WindowState,
};
use keeper_replica::SyncularReplica;
use keeper_runtime_api::{DomainRef, Listener, WirePolicy, WriteMode};
use keeper_testkit::graph::GraphServer;
use serde_json::{json, Map, Value};
use tempfile::tempdir;
use tokio::sync::watch;

struct QueryEntry {
    ms: f64,
    rows: usize,
    sql: String,
    params: Vec<Value>,
}

struct QueryLog {
    enabled: bool,
    entries: Vec<QueryEntry>,
}

struct ProfilingReplica {
    inner: Arc<SyncularReplica>,
    log: Mutex<QueryLog>,
}

impl ProfilingReplica {
    fn new(inner: Arc<SyncularReplica>) -> Self {
        Self {
            inner,
            log: Mutex::new(QueryLog {
                enabled: false,
                entries: Vec::new(),
            }),
        }
    }

    fn start_log(&self) {
        let mut g = self.log.lock().expect("lock");
        g.entries.clear();
        g.enabled = true;
    }

    fn finish_log(&self, label: &str) -> Vec<(String, Vec<Value>)> {
        let mut g = self.log.lock().expect("lock");
        g.enabled = false;
        let total_ms: f64 = g.entries.iter().map(|e| e.ms).sum();
        eprintln!(
            "  SQL PROFILE [{label}]: {} queries, sql_sum={total_ms:.2} ms",
            g.entries.len()
        );
        let mut sorted: Vec<(f64, usize, String)> = g
            .entries
            .iter()
            .map(|e| (e.ms, e.rows, e.sql.clone()))
            .collect();
        sorted.sort_by(|a, b| b.0.total_cmp(&a.0));
        for (ms, rows, sql) in sorted.into_iter().take(10) {
            let short: String = sql.split_whitespace().collect::<Vec<_>>().join(" ");
            let trunc = if short.len() > 140 {
                &short[..140]
            } else {
                &short
            };
            eprintln!("    {ms:7.2} ms ({rows:5} rows) {trunc}");
        }
        g.entries
            .drain(..)
            .map(|e| (e.sql, e.params))
            .collect::<Vec<_>>()
    }

    fn explain_plan(&self, sql: &str, params: &[Value]) -> Vec<String> {
        let explain = format!("EXPLAIN QUERY PLAN {sql}");
        self.inner
            .query(&explain, params)
            .expect("explain query plan")
            .into_iter()
            .filter_map(|row| row.get("detail").and_then(Value::as_str).map(str::to_owned))
            .collect()
    }
}

impl Replica for ProfilingReplica {
    fn state(&self) -> ReplicaState {
        self.inner.state()
    }
    fn watch(&self) -> watch::Receiver<ReplicaState> {
        self.inner.watch()
    }
    fn query(&self, sql: &str, params: &[Value]) -> Result<Vec<Map<String, Value>>, ReplicaError> {
        let t0 = Instant::now();
        let res = self.inner.query(sql, params);
        let ms = t0.elapsed().as_secs_f64() * 1000.0;
        let mut g = self.log.lock().expect("lock");
        if g.enabled {
            let rows = res.as_ref().map_or(0, Vec::len);
            g.entries.push(QueryEntry {
                ms,
                rows,
                sql: sql.to_owned(),
                params: params.to_vec(),
            });
        }
        res
    }
    fn query_at(&self, sql: &str, params: &[Value]) -> Result<RowsAt, ReplicaError> {
        self.inner.query_at(sql, params)
    }
    fn graph_table_generations(&self) -> Option<(u64, u64)> {
        self.inner.graph_table_generations()
    }
    fn query_covered(
        &self,
        sql: &str,
        params: &[Value],
        base: &WindowBase,
        units: &[String],
    ) -> Result<Covered, ReplicaError> {
        self.inner.query_covered(sql, params, base, units)
    }
    fn subscribe(&self, unit: Unit) -> Result<(), ReplicaError> {
        self.inner.subscribe(unit)
    }
    fn unsubscribe(&self, unit: Unit) -> Result<(), ReplicaError> {
        self.inner.unsubscribe(unit)
    }
    fn set_window(&self, base: &WindowBase, units: &[String]) -> Result<(), ReplicaError> {
        self.inner.set_window(base, units)
    }
    fn window_state(&self, base: &WindowBase) -> Result<WindowState, ReplicaError> {
        self.inner.window_state(base)
    }
    fn set_presence(&self, scope_key: &str, doc: Option<Value>) -> Result<(), ReplicaError> {
        self.inner.set_presence(scope_key, doc)
    }
    fn presence(&self, scope_key: &str) -> Result<Vec<Peer>, ReplicaError> {
        self.inner.presence(scope_key)
    }
    fn granted(&self, table: &str, variable: &str) -> Result<Vec<String>, ReplicaError> {
        self.inner.granted(table, variable)
    }
    fn mutate(&self, ops: Vec<RowOp>) -> Result<String, ReplicaError> {
        self.inner.mutate(ops)
    }
    fn commit_with_blobs(
        &self,
        blobs: Vec<BlobBody>,
        ops: Vec<RowOp>,
    ) -> Result<String, ReplicaError> {
        self.inner.commit_with_blobs(blobs, ops)
    }
    fn remote_command(
        &self,
        descriptor: &str,
        request_id: &str,
        payload: Value,
    ) -> Result<CommandResult, ReplicaError> {
        self.inner.remote_command(descriptor, request_id, payload)
    }
    fn remote_query(
        &self,
        operation: &str,
        params: Value,
    ) -> Result<Vec<Map<String, Value>>, ReplicaError> {
        self.inner.remote_query(operation, params)
    }
    fn sync_now(&self) {
        self.inner.sync_now()
    }
    fn cached_blob(&self, blob_id: &str) -> Result<Vec<u8>, ReplicaError> {
        self.inner.cached_blob(blob_id)
    }
    fn fetch_blob(&self, blob_id: &str) -> Result<Vec<u8>, ReplicaError> {
        self.inner.fetch_blob(blob_id)
    }
    fn delivery(&self, commit_id: &str) -> Result<Delivery, ReplicaError> {
        self.inner.delivery(commit_id)
    }
    fn row_writes(
        &self,
        table: &str,
        row_id: &str,
        field: Option<&str>,
    ) -> Result<RowWrites, ReplicaError> {
        self.inner.row_writes(table, row_id, field)
    }
    fn refused_commits(&self, table: &str) -> Result<Vec<RefusedCommit>, ReplicaError> {
        self.inner.refused_commits(table)
    }
    fn revoked_units(&self, base: &WindowBase) -> Result<Vec<String>, ReplicaError> {
        self.inner.revoked_units(base)
    }
    fn upload_refusals(&self) -> Vec<UploadRefusal> {
        self.inner.upload_refusals()
    }
    fn blob_cache_bytes(&self) -> Result<u64, ReplicaError> {
        self.inner.blob_cache_bytes()
    }
    fn mutate_superseding(
        &self,
        ops: Vec<RowOp>,
        earlier: Vec<String>,
    ) -> Result<String, ReplicaError> {
        self.inner.mutate_superseding(ops, earlier)
    }
    fn close(&self) {
        self.inner.close()
    }
    fn join(&self) -> bool {
        self.inner.join()
    }
}

const DB: &str = "synth";
const SERVER: &str = "https://hq.example";

fn ulid(seq: u64, ts_idx: u64) -> String {
    const ALPHA: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
    let mut out = [0u8; 26];
    let mut ts = 1_700_000_000_000u64 + ts_idx * 1000;
    for i in (0..10).rev() {
        out[i] = ALPHA[(ts & 31) as usize];
        ts >>= 5;
    }
    let mut s = seq;
    for i in (10..26).rev() {
        out[i] = ALPHA[(s & 31) as usize];
        s >>= 5;
    }
    String::from_utf8(out.to_vec()).expect("ascii")
}

struct BenchIds {
    big_folder: String,
    medium_folder: String,
    topic_folder: String,
    sample_resources: Vec<String>,
}

fn seed_sqlite(path: &Path) -> BenchIds {
    // First open via SyncularReplica so the exact contract schema + local indexes are created.
    {
        let r = SyncularReplica::open(ReplicaSpec {
            database: DB.to_owned(),
            path: path.to_path_buf(),
            client_id: Some("bench1".to_owned()),
            link: None,
            units: Vec::new(),
            watch_presence: None,
        })
        .expect("initial open");
        drop(r);
    }

    let mut conn = rusqlite::Connection::open(path).expect("rusqlite open");
    conn.execute_batch("PRAGMA synchronous = OFF; PRAGMA temp_store = MEMORY;")
        .expect("pragmas");
    let tx = conn.transaction().expect("tx");

    let root_id = ulid(1, 1);
    let root_entry = ulid(500_001, 1);
    let summary_id = ulid(800_001, 1);

    let ids = {
        let mut ins_node = tx
            .prepare(
                "INSERT INTO kg_nodes (id, graph, kind, title, description, description_source_id, \
                 properties, lifecycle, merged_into_id, revision, lifecycle_revision, \
                 created_event_id, updated_event_id, author_actor, author_client, _syncular_version) \
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,1)",
            )
            .expect("prep node");
        let mut ins_edge = tx
            .prepare(
                "INSERT INTO kg_edges (id, graph, from_id, to_id, type, properties, lifecycle, \
                 revision, created_event_id, updated_event_id, author_actor, author_client, _syncular_version) \
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,1)",
            )
            .expect("prep edge");
        let mut ins_tag = tx
            .prepare(
                "INSERT INTO kg_tags (id, graph, text, label, revision, created_event_id, \
                 updated_event_id, author_actor, author_client, _syncular_version) \
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,1)",
            )
            .expect("prep tag");
        let mut ins_nt = tx
            .prepare(
                "INSERT INTO kg_node_tags (id, graph, node_id, tag_id, created_event_id, \
                 author_actor, author_client, _syncular_version) VALUES (?1,?2,?3,?4,?5,?6,?7,1)",
            )
            .expect("prep nt");
        let mut ins_ref = tx
            .prepare(
                "INSERT INTO kg_file_refs (entry_id, graph, node_id, node_kind, _syncular_version) VALUES (?1,?2,?3,?4,1)",
            )
            .expect("prep ref");
        let mut ins_file = tx
            .prepare(
                "INSERT INTO files_entries (id, domain, drive_key, parent_id, name, name_fold, \
                 kind, content_id, size, media_type, mtime_ms, mode, revision, lifecycle, \
                 created_event_id, updated_event_id, updated_seq, author_actor, author_client, _syncular_version) \
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,?11,?12,?13,?14,?15,?16,?17,?18,?19,1)",
            )
            .expect("prep file");
        let mut ins_content = tx
            .prepare(
                "INSERT INTO kg_contents (id, graph, owner_node_id, revision, body, \
                 created_event_id, updated_event_id, author_actor, author_client, generated_by, _syncular_version) \
                 VALUES (?1,?2,?3,?4,?5,?6,?7,?8,?9,?10,1)",
            )
            .expect("prep content");

        // files_head for graph.notes
        tx.execute(
            "INSERT INTO files_head (id, domain, seq, event_id, digest, drives, author_actor, author_client, _syncular_version) \
             VALUES (?1, ?2, '1', ?3, 'd', ?4, 'srv', 'srv', 1)",
            rusqlite::params![
                DB,
                DB,
                ulid(1, 1),
                json!([{"name": "main", "root_id": root_entry}]).to_string()
            ],
        )
        .expect("files_head");

        let mut edge_seq = 100_000u64;
        let mut add_edge = |rel: &str, frm: &str, to: &str, props: &str| {
            edge_seq += 1;
            let eid = ulid(edge_seq, edge_seq % 5000);
            let ev = ulid(edge_seq, 1);
            ins_edge
                .execute(rusqlite::params![
                    eid, DB, frm, to, rel, props, "active", "1", ev, ev, "srv", "srv"
                ])
                .expect("edge");
        };

        // Root collection
        let root_props = json!({
            "okf:profile_version": 2,
            "okf:directory": format!("files:{DB}/{root_entry}"),
            "okf:summary": {"entity_type": "content", "id": summary_id, "revision": "1"},
            "okf:source": {"members": "deadbeef"},
            "okf:generator": "okf.describe"
        })
        .to_string();
        ins_node
            .execute(rusqlite::params![
                root_id,
                DB,
                "Collection",
                "SynthDrive",
                "Root workspace overview sentence",
                summary_id,
                root_props,
                "active",
                Option::<String>::None,
                "2",
                "1",
                ulid(1, 1),
                ulid(1, 100),
                "srv",
                "srv"
            ])
            .expect("root");
        ins_content
            .execute(rusqlite::params![
                summary_id,
                DB,
                root_id,
                "1",
                json!({"inline_text": "Overview of SynthDrive"}).to_string(),
                ulid(800_001, 1),
                ulid(800_001, 1),
                "srv",
                "srv",
                "okf.describe"
            ])
            .expect("root summary");
        ins_file
            .execute(rusqlite::params![
                root_entry,
                DB,
                format!("{DB}/main"),
                root_entry,
                "SynthDrive",
                "synthdrive",
                "dir",
                Option::<String>::None,
                0i64,
                Option::<String>::None,
                1_700_000_000_000i64,
                Option::<String>::None,
                "1",
                "live",
                ulid(1, 1),
                ulid(1, 100),
                "1",
                "srv",
                "srv"
            ])
            .expect("root file");
        ins_ref
            .execute(rusqlite::params![root_entry, DB, root_id, "Collection"])
            .expect("root ref");

        // 331 tags
        let top_tags: Vec<String> = (0..30).map(|i| format!("area{i}")).collect();
        let mut tag_ids: Vec<(String, String)> = Vec::with_capacity(331);
        for i in 0..331u64 {
            let tid = ulid(900_000 + i, i);
            let ttext = if i < 30 {
                top_tags[i as usize].clone()
            } else {
                format!("{}/sub{i}", top_tags[(i % 30) as usize])
            };
            let ev = ulid(900_000 + i, 1);
            ins_tag
                .execute(rusqlite::params![
                    tid,
                    DB,
                    ttext,
                    Option::<String>::None,
                    "1",
                    ev,
                    ev,
                    "srv",
                    "srv"
                ])
                .expect("tag");
            tag_ids.push((tid, ttext));
        }

        // 15 top-level collections (including settings, modules, topics, and large folders)
        let mut top_folders: Vec<(String, String)> = Vec::with_capacity(15);
        for i in 0..15u64 {
            let nid = ulid(10 + i, 10 + i);
            let eid = ulid(500_010 + i, 10 + i);
            let mut props = json!({
                "okf:directory": format!("files:{DB}/{eid}"),
                "okf:extra": {"date": format!("2026-01-{:02}", (i % 28) + 1), "notes": "synthetic metadata padding for realistic json size"},
                "okf:source": {"members": format!("hash{i:04}")},
                "okf:generator": "okf.describe"
            });
            let map = props.as_object_mut().expect("obj");
            if i == 0 {
                map.insert("keeper:module".into(), json!("settings"));
                map.insert("keeper:priority".into(), json!(20));
            } else if i < 4 {
                map.insert("keeper:module".into(), json!(format!("mod{i}")));
                map.insert("keeper:priority".into(), json!(15 + i * 5));
            } else if i < 9 {
                map.insert("keeper:tag".into(), json!(top_tags[(i - 4) as usize]));
                if i == 4 {
                    map.insert("keeper:priority".into(), json!(25));
                }
            }
            let ev_u = ulid(10 + i, 5000 + i * 10);
            ins_node
                .execute(rusqlite::params![
                    nid,
                    DB,
                    "Collection",
                    format!("TopFolder {i:02}"),
                    format!("Generated sentence describing top folder {i}"),
                    Option::<String>::None,
                    props.to_string(),
                    "active",
                    Option::<String>::None,
                    "2",
                    "1",
                    ulid(10 + i, 1),
                    ev_u,
                    "srv",
                    "srv"
                ])
                .expect("top node");
            add_edge(
                "contains",
                &root_id,
                &nid,
                &json!({"order_key": format!("a{i:03}")}).to_string(),
            );
            ins_file
                .execute(rusqlite::params![
                    eid,
                    DB,
                    format!("{DB}/main"),
                    root_entry,
                    format!("TopFolder {i:02}"),
                    format!("topfolder {i:02}"),
                    "dir",
                    Option::<String>::None,
                    0i64,
                    Option::<String>::None,
                    1_700_000_000_000i64,
                    Option::<String>::None,
                    "1",
                    "live",
                    ulid(10 + i, 1),
                    ev_u,
                    "1",
                    "srv",
                    "srv"
                ])
                .expect("top file");
            ins_ref
                .execute(rusqlite::params![eid, DB, nid, "Collection"])
                .expect("top ref");
            top_folders.push((nid, eid));
        }

        // 400 nested collections
        let mut sub_folders: Vec<(String, String)> = Vec::with_capacity(400);
        for i in 0..400u64 {
            let nid = ulid(100 + i, 100 + i);
            let eid = ulid(500_100 + i, 100 + i);
            let (parent_nid, parent_eid) = if i < 120 {
                &top_folders[1]
            } else {
                &top_folders[(i as usize) % top_folders.len()]
            };
            let mut props = json!({
                "okf:directory": format!("files:{DB}/{eid}"),
                "okf:extra": {"date": format!("2026-{:02}-{:02}", (i % 12) + 1, (i % 28) + 1)},
                "okf:status": "active",
                "okf:source": {"members": format!("subhash{i:04}")},
                "okf:generator": "okf.describe"
            });
            if i % 5 == 0 {
                props
                    .as_object_mut()
                    .expect("obj")
                    .insert("keeper:priority".into(), json!((i * 13) % 100));
            }
            let ev_u = ulid(100 + i, 1000 + i);
            ins_node
                .execute(rusqlite::params![
                    nid,
                    DB,
                    "Collection",
                    format!("SubFolder {i:03}"),
                    format!("Description of subfolder {i}"),
                    Option::<String>::None,
                    props.to_string(),
                    "active",
                    Option::<String>::None,
                    "1",
                    "1",
                    ulid(100 + i, 1),
                    ev_u,
                    "srv",
                    "srv"
                ])
                .expect("sub node");
            add_edge(
                "contains",
                parent_nid,
                &nid,
                &json!({"order_key": format!("b{i:04}")}).to_string(),
            );
            ins_file
                .execute(rusqlite::params![
                    eid,
                    DB,
                    format!("{DB}/main"),
                    parent_eid,
                    format!("SubFolder {i:03}"),
                    format!("subfolder {i:03}"),
                    "dir",
                    Option::<String>::None,
                    0i64,
                    Option::<String>::None,
                    1_700_000_000_000i64,
                    Option::<String>::None,
                    "1",
                    "live",
                    ulid(100 + i, 1),
                    ev_u,
                    "1",
                    "srv",
                    "srv"
                ])
                .expect("sub file");
            ins_ref
                .execute(rusqlite::params![eid, DB, nid, "Collection"])
                .expect("sub ref");
            sub_folders.push((nid, eid));
        }

        // 7,000 Resource nodes (realistic properties ~500 bytes; heavy concentration in top_folders[1], [2], [3] & root)
        let mut res_ids: Vec<String> = Vec::with_capacity(7000);
        for i in 0..7000u64 {
            let nid = ulid(1000 + i, 1000 + i);
            let eid = ulid(501_000 + i, 1000 + i);
            let (ref parent_nid, ref parent_eid) = if i < 600 {
                (root_id.clone(), root_entry.clone())
            } else if i < 2400 {
                top_folders[1].clone()
            } else if i < 3600 {
                top_folders[2].clone()
            } else if i < 4200 {
                sub_folders[0].clone()
            } else {
                sub_folders[(i as usize) % sub_folders.len()].clone()
            };
            let ext = if i % 2 == 0 {
                "md"
            } else if i % 5 == 0 {
                "pdf"
            } else {
                "txt"
            };
            let status = ["draft", "active", "done"][(i % 3) as usize];
            let rtype = ["note", "doc", "record"][(i % 3) as usize];
            let mut props = json!({
                "$locator": {"kind": "internal", "management": "managed", "locator": format!("files:{DB}/{eid}")},
                "okf:extra": {
                    "date": format!("2026-{:02}-{:02}", (i % 12) + 1, (i % 28) + 1),
                    "summary_hint": format!("Synthetic note content snippet number {i} for realistic json parsing cost"),
                    "keeper": {"capture": i % 11 == 0}
                },
                "okf:status": status,
                "okf:type": rtype,
                "okf:source": {"document": format!("files:{DB}/{eid}"), "revision": "1"},
                "okf:generator": "okf.describe"
            });
            if i % 6 == 0 {
                props
                    .as_object_mut()
                    .expect("obj")
                    .insert("keeper:priority".into(), json!((i * 17) % 100));
            }
            let ev_n = ulid(1000 + i, 2000 + i);
            let ev_f = ulid(1000 + i, 3000 + i);
            ins_node
                .execute(rusqlite::params![
                    nid,
                    DB,
                    "Resource",
                    format!("Document {i:04}"),
                    format!("Summary sentence for synthetic document {i} in collection"),
                    Option::<String>::None,
                    props.to_string(),
                    "active",
                    Option::<String>::None,
                    "1",
                    "1",
                    ulid(1000 + i, 1),
                    ev_n,
                    "srv",
                    "srv"
                ])
                .expect("res node");
            add_edge(
                "contains",
                parent_nid,
                &nid,
                &json!({"order_key": format!("c{i:05}")}).to_string(),
            );
            let fname = format!("Document {i:04}.{ext}");
            ins_file
                .execute(rusqlite::params![
                    eid,
                    DB,
                    format!("{DB}/main"),
                    parent_eid,
                    fname,
                    fname.to_ascii_lowercase(),
                    "file",
                    format!("sha256:{i:064x}"),
                    (1024 + i) as i64,
                    "text/markdown",
                    1_700_000_000_000i64 + (i as i64) * 1000,
                    Option::<String>::None,
                    "1",
                    "live",
                    ulid(1000 + i, 1),
                    ev_f,
                    i.to_string(),
                    "srv",
                    "srv"
                ])
                .expect("res file");
            ins_ref
                .execute(rusqlite::params![eid, DB, nid, "Resource"])
                .expect("res ref");
            res_ids.push(nid);
        }

        // 1,500 links_to edges + 50 variant_of edges + 20 configures edges
        for i in 0..1500usize {
            let a = (i * 37) % res_ids.len();
            let b = (i * 53 + 7) % res_ids.len();
            if a != b {
                add_edge("okf:links_to", &res_ids[a], &res_ids[b], "{}");
            }
        }
        for i in 0..50usize {
            add_edge(
                "keeper:variant_of",
                &res_ids[650 + i * 10],
                &res_ids[650 + i * 10 + 1],
                "{}",
            );
        }
        for res_id in res_ids.iter().take(20) {
            add_edge("keeper:configures", res_id, &top_folders[0].0, "{}");
        }

        // 12,535 kg_node_tags
        for i in 0..12_535u64 {
            let nid = if i < 12_000 {
                &res_ids[(i as usize) % res_ids.len()]
            } else {
                &sub_folders[(i as usize) % sub_folders.len()].0
            };
            let tid = &tag_ids[(i as usize) % tag_ids.len()].0;
            let ntid = ulid(700_000 + i, 1);
            ins_nt
                .execute(rusqlite::params![ntid, DB, nid, tid, ntid, "srv", "srv"])
                .expect("nt");
        }

        // Extra 213,500 files_entries to reach 220,930 total (matching real replica!)
        let extra_parent = &sub_folders[10].1;
        for i in 0..213_500u64 {
            let eid = ulid(2_000_000 + i, i % 10_000);
            let fname = format!("asset_{i:06}.bin");
            let dk = if i % 2 == 0 {
                format!("{DB}/main")
            } else {
                format!("{DB}/archive")
            };
            ins_file
                .execute(rusqlite::params![
                    eid,
                    DB,
                    dk,
                    extra_parent,
                    fname,
                    fname,
                    "file",
                    format!("sha256:f{i:063x}"),
                    4096i64,
                    "application/octet-stream",
                    1_700_000_000_000i64,
                    Option::<String>::None,
                    "1",
                    "live",
                    ulid(2_000_000 + i, 1),
                    ulid(2_000_000 + i, i % 10_000),
                    i.to_string(),
                    "srv",
                    "srv"
                ])
                .expect("extra file");
        }

        let sample_resources: Vec<String> = (0..50usize)
            .map(|i| res_ids[4200 + i * 20].clone())
            .collect();

        BenchIds {
            big_folder: top_folders[1].0.clone(),
            medium_folder: sub_folders[0].0.clone(),
            topic_folder: top_folders[4].0.clone(),
            sample_resources,
        }
    };
    tx.commit().expect("commit");
    drop(conn);

    ids
}

async fn wait_for_rows_advance(replica: &SyncularReplica, rows_before: u64) {
    let mut watch = replica.watch();
    let _ = tokio::time::timeout(std::time::Duration::from_secs(2), async {
        while replica.state().rows == rows_before {
            if watch.changed().await.is_err() {
                break;
            }
        }
    })
    .await;
    assert!(
        replica.state().rows > rows_before,
        "write must advance replica rows"
    );
}

fn describe_proposal(node_id: &str, idx: usize) -> Value {
    let content_id = ulid(8_500_000 + idx as u64, idx as u64);
    json!({
        "ops": [
            {
                "op": "create_content",
                "id": content_id,
                "owner_node_id": node_id,
                "body": {"inline_text": format!("Synthetic overview {idx}")}
            },
            {
                "op": "update_node",
                "id": node_id,
                "expected_revision": "1",
                "set": {
                    "description": format!("Synthetic sentence {idx}."),
                    "description_source": content_id
                },
                "set_properties": {
                    SUMMARY: {"$ref": {"entity_type": "content", "id": content_id, "revision": "1"}},
                    GENERATOR_NAME: GENERATOR,
                    MODEL_NAME: "synth-model",
                    "okf:prompt": "okf.describe/2",
                    SOURCE_NAME: {"entry_id": ulid(500_001, 1), "revision": "1"},
                    "okf:plan": "job/synth"
                }
            }
        ]
    })
}

fn median_ms(mut samples: Vec<f64>) -> f64 {
    samples.sort_by(|a, b| a.total_cmp(b));
    samples[samples.len() / 2]
}

async fn bench_call(
    d: &keeper_runtime::LocalDispatcher,
    label: &str,
    op: &str,
    input: Value,
    iters: usize,
) {
    // 1 warmup
    let _ = d.call(op, input.clone()).await.expect(label);
    let mut times = Vec::with_capacity(iters);
    for _ in 0..iters {
        let t0 = Instant::now();
        let _ = d.call(op, input.clone()).await.expect(label);
        times.push(t0.elapsed().as_secs_f64() * 1000.0);
    }
    let min = times.iter().copied().fold(f64::INFINITY, f64::min);
    let med = median_ms(times);
    eprintln!("BENCH {label:<48} median={med:7.2} ms  min={min:7.2} ms");
}

#[tokio::test]
#[ignore = "synthetic scale benchmark"]
async fn synthetic_scale_benchmark() {
    let dir = tempdir().expect("dir");
    let db_path = dir.path().join("bench.sqlite");
    let t_seed = Instant::now();
    let ids = seed_sqlite(&db_path);
    let size_mb = std::fs::metadata(&db_path).expect("meta").len() as f64 / 1e6;
    eprintln!(
        "Seeded synthetic replica in {:.2}s ({size_mb:.1} MB)",
        t_seed.elapsed().as_secs_f64()
    );

    let raw_replica = Arc::new(
        SyncularReplica::open(ReplicaSpec {
            database: DB.to_owned(),
            path: db_path,
            client_id: Some("bench1".to_owned()),
            link: None,
            units: Vec::new(),
            watch_presence: None,
        })
        .expect("reopen"),
    );
    let replica = Arc::new(ProfilingReplica::new(Arc::clone(&raw_replica)));

    let module = GraphModule::new(
        GraphConfig {
            state: dir.path().to_path_buf(),
            worker: None,
            macos_evidence: false,
            worker_sha256: None,
            ledger: None,
        },
        vec![DomainBinding {
            server: SERVER.to_owned(),
            database: DB.to_owned(),
            actor: "ana".to_owned(),
            client: "bench1".to_owned(),
            source: Ok(Source {
                database: DB.to_owned(),
                replica: Arc::clone(&replica) as Arc<dyn Replica>,
                actor: "ana".to_owned(),
                client: "bench1".to_owned(),
            }),
        }],
    );
    let info = keeper_runtime::AppInfo {
        version: "bench".into(),
        build: "bench".into(),
        snapshot_digest: String::new(),
        module_digests: std::collections::BTreeMap::new(),
        domains: Vec::new(),
        reserved_actions: Vec::new(),
    };
    let (_, d) = keeper_runtime::Runtime::build(info, vec![Arc::new(module)]).expect("runtime");
    let target = json!({"server": SERVER, "domain": DB});

    bench_call(
        &d,
        "graph.river (root)",
        "graph.river",
        json!({"target": target, "layout": "journey", "budget": 9, "page_size": 4}),
        5,
    )
    .await;
    replica.start_log();
    let _ = d
        .call(
            "graph.river",
            json!({"target": target, "layout": "journey", "budget": 9, "page_size": 4}),
        )
        .await
        .expect("profile river root");
    let river_root_queries = replica.finish_log("graph.river (root)");
    let mut saw_active_id_idx = false;
    for (sql, params) in &river_root_queries {
        if sql.contains("LIMIT 0") {
            continue;
        }
        let plan = replica.explain_plan(sql, params);
        for line in &plan {
            assert!(
                !line.starts_with("SCAN kg_nodes") && !line.starts_with("SCAN files_entries"),
                "unexpected full table scan in graph.river (root): {line} | sql={sql}"
            );
            if line.contains("_keeper_kg_nodes_active_id") {
                saw_active_id_idx = true;
            }
        }
    }
    assert!(
        saw_active_id_idx,
        "graph.river (root) should use _keeper_kg_nodes_active_id"
    );

    bench_call(
        &d,
        "graph.river (big folder ~1920 members)",
        "graph.river",
        json!({"target": target, "focus": ids.big_folder, "layout": "journey", "budget": 9, "page_size": 4}),
        5,
    )
    .await;
    replica.start_log();
    let _ = d
        .call(
            "graph.river",
            json!({"target": target, "focus": ids.big_folder, "layout": "journey", "budget": 9, "page_size": 4}),
        )
        .await
        .expect("profile river big");
    replica.finish_log("graph.river (big folder)");

    bench_call(
        &d,
        "graph.river (medium folder ~600 members)",
        "graph.river",
        json!({"target": target, "focus": ids.medium_folder, "layout": "journey", "budget": 9, "page_size": 4}),
        5,
    )
    .await;
    bench_call(
        &d,
        "graph.river (topic folder ~400 tagged)",
        "graph.river",
        json!({"target": target, "focus": ids.topic_folder, "layout": "journey", "budget": 9, "page_size": 4}),
        5,
    )
    .await;
    bench_call(
        &d,
        "graph.find (big folder direct limit 50)",
        "graph.find",
        json!({"target": target, "collection": ids.big_folder, "direct": true, "limit": 50}),
        5,
    )
    .await;
    replica.start_log();
    let _ = d
        .call(
            "graph.find",
            json!({"target": target, "collection": ids.big_folder, "direct": true, "limit": 50}),
        )
        .await
        .expect("profile find big");
    replica.finish_log("graph.find (big folder direct)");

    bench_call(
        &d,
        "graph.find (medium folder direct limit 50)",
        "graph.find",
        json!({"target": target, "collection": ids.medium_folder, "direct": true, "limit": 50}),
        5,
    )
    .await;
    bench_call(
        &d,
        "graph.find (whole domain limit 50)",
        "graph.find",
        json!({"target": target, "limit": 50}),
        5,
    )
    .await;
    replica.start_log();
    let _ = d
        .call("graph.find", json!({"target": target, "limit": 50}))
        .await
        .expect("profile find whole");
    let find_whole_queries = replica.finish_log("graph.find (whole domain)");
    let mut saw_active_order_idx = false;
    for (sql, params) in &find_whole_queries {
        let plan = replica.explain_plan(sql, params);
        for line in &plan {
            if line.contains("_keeper_kg_nodes_active_order") {
                saw_active_order_idx = true;
                eprintln!("  PLAN [graph.find whole domain]: {line}");
            }
        }
    }
    assert!(
        saw_active_order_idx,
        "graph.find (whole domain) should use _keeper_kg_nodes_active_order"
    );

    bench_call(
        &d,
        "graph.find (text='Document 01' limit 50)",
        "graph.find",
        json!({"target": target, "text": "Document 01", "limit": 50}),
        5,
    )
    .await;
    bench_call(
        &d,
        "graph.find (subtree big folder limit 50)",
        "graph.find",
        json!({"target": target, "collection": ids.big_folder, "direct": false, "limit": 50}),
        5,
    )
    .await;
    replica.start_log();
    let _ = d
        .call(
            "graph.find",
            json!({"target": target, "collection": ids.big_folder, "direct": false, "limit": 50}),
        )
        .await
        .expect("profile find subtree");
    replica.finish_log("graph.find (subtree big folder)");

    // Cold vocabulary
    replica.start_log();
    let t0 = Instant::now();
    let _ = d
        .call("graph.vocabulary", json!({"target": target}))
        .await
        .expect("vocab cold");
    eprintln!(
        "BENCH {:<48} cold  ={:7.2} ms",
        "graph.vocabulary (cold)",
        t0.elapsed().as_secs_f64() * 1000.0
    );
    replica.finish_log("graph.vocabulary (cold)");
    bench_call(
        &d,
        "graph.vocabulary (warm cache hit)",
        "graph.vocabulary",
        json!({"target": target}),
        5,
    )
    .await;

    // Cold cypher
    replica.start_log();
    let t0 = Instant::now();
    let _ = d
        .call(
            "graph.cypher",
            json!({"target": target, "query": "MATCH (n:Collection) RETURN count(n) AS c"}),
        )
        .await
        .expect("cypher cold");
    eprintln!(
        "BENCH {:<48} cold  ={:7.2} ms",
        "graph.cypher (cold graph build + run)",
        t0.elapsed().as_secs_f64() * 1000.0
    );
    replica.finish_log("graph.cypher (cold)");
    bench_call(
        &d,
        "graph.cypher (warm cache hit)",
        "graph.cypher",
        json!({"target": target, "query": "MATCH (n:Collection) RETURN count(n) AS c"}),
        5,
    )
    .await;

    // graph.notes baseline (cold + warm with known)
    let first_notes = d
        .call(
            "graph.notes",
            json!({"target": target, "drive": "main", "limit": 2000}),
        )
        .await
        .expect("notes cold");
    let mark = first_notes["mark"].as_str().expect("mark").to_owned();
    bench_call(
        &d,
        "graph.notes (limit 2000, no known)",
        "graph.notes",
        json!({"target": target, "drive": "main", "limit": 2000}),
        3,
    )
    .await;
    bench_call(
        &d,
        "graph.notes (limit 2000, with known)",
        "graph.notes",
        json!({"target": target, "drive": "main", "known": mark, "limit": 2000}),
        5,
    )
    .await;

    // 1. Unrelated table write (`instance_prefs`): neither `kg_gen` nor `files_gen` moves (0 SQL!)
    let prefs_rows_before = raw_replica.state().rows;
    let Value::Object(prefs_vals) = json!({
        "id": "ana/synth-1",
        "person_actor": "ana",
        "agent_actor": "synth-agent",
        "default_client": "synth-agent.client1",
        "fallback": "[]",
        "updated_at_ms": 1,
        "author_actor": "ana",
        "author_client": "bench1",
    }) else {
        unreachable!("object literal");
    };
    raw_replica
        .mutate(vec![RowOp::Upsert {
            table: "instance_prefs".to_owned(),
            values: prefs_vals,
            base_version: None,
        }])
        .expect("unrelated prefs write");
    wait_for_rows_advance(&raw_replica, prefs_rows_before).await;

    replica.start_log();
    let t0 = Instant::now();
    let _ = d
        .call("graph.vocabulary", json!({"target": target}))
        .await
        .expect("vocab after unrelated write");
    eprintln!(
        "BENCH {:<48} after ={:7.2} ms",
        "graph.vocabulary (after unrelated table write)",
        t0.elapsed().as_secs_f64() * 1000.0
    );
    let q_vocab_unrel = replica.finish_log("graph.vocabulary (unrelated write)");
    assert!(
        q_vocab_unrel.is_empty(),
        "unrelated table write must cause 0 SQL for graph.vocabulary, ran {}",
        q_vocab_unrel.len()
    );

    replica.start_log();
    let t0 = Instant::now();
    let _ = d
        .call(
            "graph.cypher",
            json!({"target": target, "query": "MATCH (n:Collection) RETURN count(n) AS c"}),
        )
        .await
        .expect("cypher after unrelated write");
    eprintln!(
        "BENCH {:<48} after ={:7.2} ms",
        "graph.cypher (after unrelated table write)",
        t0.elapsed().as_secs_f64() * 1000.0
    );
    let q_cypher_unrel = replica.finish_log("graph.cypher (unrelated write)");
    assert!(
        q_cypher_unrel.is_empty(),
        "unrelated table write must cause 0 SQL for graph.cypher, ran {}",
        q_cypher_unrel.len()
    );

    replica.start_log();
    let t0 = Instant::now();
    let notes_unrel = d
        .call(
            "graph.notes",
            json!({"target": target, "drive": "main", "known": mark, "limit": 2000}),
        )
        .await
        .expect("notes after unrelated write");
    eprintln!(
        "BENCH {:<48} after ={:7.2} ms",
        "graph.notes (known, after unrelated table write)",
        t0.elapsed().as_secs_f64() * 1000.0
    );
    assert_eq!(notes_unrel["unchanged"], json!(true));
    let q_notes_unrel = replica.finish_log("graph.notes (unrelated write)");
    assert!(
        q_notes_unrel.len() <= 3
            && q_notes_unrel
                .iter()
                .all(|(sql, _)| !sql.contains("WITH RECURSIVE") && !sql.contains("SUM(")),
        "unrelated table write must skip mark signature & file walk for graph.notes, ran {}",
        q_notes_unrel.len()
    );

    // 2. Non-graph `files_entries` write (only `files_gen` moves, `kg_gen` does not)
    let non_graph_eid = ulid(9_999_999, 9999);
    let mut vals = Map::new();
    vals.insert("id".into(), json!(non_graph_eid));
    vals.insert("domain".into(), json!(DB));
    vals.insert("drive_key".into(), json!(format!("{DB}/archive")));
    vals.insert("parent_id".into(), json!(ulid(500_110, 110)));
    vals.insert("name".into(), json!("unrelated.bin"));
    vals.insert("name_fold".into(), json!("unrelated.bin"));
    vals.insert("kind".into(), json!("file"));
    vals.insert("content_id".into(), json!(null));
    vals.insert("size".into(), json!(128));
    vals.insert("media_type".into(), json!("application/octet-stream"));
    vals.insert("mtime_ms".into(), json!(1_700_000_000_000i64));
    vals.insert("mode".into(), json!("0644"));
    vals.insert("revision".into(), json!("1"));
    vals.insert("lifecycle".into(), json!("live"));
    vals.insert("created_event_id".into(), json!(non_graph_eid));
    vals.insert("updated_event_id".into(), json!(non_graph_eid));
    vals.insert("updated_seq".into(), json!("1"));
    vals.insert("author_actor".into(), json!("srv"));
    vals.insert("author_client".into(), json!("srv"));
    let rows_before = raw_replica.state().rows;
    raw_replica
        .mutate(vec![RowOp::Upsert {
            table: "files_entries".to_owned(),
            values: vals,
            base_version: None,
        }])
        .expect("files_entries write");
    wait_for_rows_advance(&raw_replica, rows_before).await;

    let t0 = Instant::now();
    let _ = d
        .call("graph.vocabulary", json!({"target": target}))
        .await
        .expect("vocab after files_entries write");
    eprintln!(
        "BENCH {:<48} after ={:7.2} ms",
        "graph.vocabulary (after files_entries write)",
        t0.elapsed().as_secs_f64() * 1000.0
    );

    let t0 = Instant::now();
    let _ = d
        .call(
            "graph.cypher",
            json!({"target": target, "query": "MATCH (n:Collection) RETURN count(n) AS c"}),
        )
        .await
        .expect("cypher after files_entries write");
    eprintln!(
        "BENCH {:<48} after ={:7.2} ms",
        "graph.cypher (after files_entries write)",
        t0.elapsed().as_secs_f64() * 1000.0
    );

    // 3. `proposed_text_folders` benchmark (empty, 50 open cold batched, 50 open warm cached)
    let server = GraphServer::new(
        Arc::clone(&replica) as Arc<dyn Replica>,
        DB,
        "ana",
        "bench1",
    );
    let host = GraphWireHost::new(
        || WirePolicy {
            listener: Listener::App,
            domains: Vec::new(),
            group_domains: Vec::new(),
            writes: WriteMode::Refuse,
            surfaces: false,
            web: false,
        },
        vec![HeldDomain {
            domain: DomainRef::new(SERVER, DB),
            source: Source {
                database: DB.to_owned(),
                replica: Arc::clone(&server) as Arc<dyn Replica>,
                actor: "ana".to_owned(),
                client: "bench1".to_owned(),
            },
        }],
        |_| Ok(()),
        dir.path().to_path_buf(),
        Arc::new(|| 1),
    );
    let proposed = ProposedTexts::default();

    replica.start_log();
    let t0 = Instant::now();
    let empty_res = proposed.folders(&host);
    eprintln!(
        "BENCH {:<48} empty ={:7.2} ms",
        "proposed_text_folders (0 waiting)",
        t0.elapsed().as_secs_f64() * 1000.0
    );
    assert!(empty_res.folders.is_empty());
    let q_empty = replica.finish_log("proposed_text_folders (0 waiting)");
    assert!(
        q_empty.is_empty(),
        "empty waiting proposals must run 0 SQL, ran {}",
        q_empty.len()
    );

    for (idx, nid) in ids.sample_resources.iter().enumerate() {
        server.propose(&describe_proposal(nid, idx));
    }

    replica.start_log();
    let t0 = Instant::now();
    let cold_folders = proposed.folders(&host);
    eprintln!(
        "BENCH {:<48} cold  ={:7.2} ms (folders={})",
        "proposed_text_folders (50 open, cold batched)",
        t0.elapsed().as_secs_f64() * 1000.0,
        cold_folders.folders.len()
    );
    assert!(!cold_folders.folders.is_empty());
    replica.finish_log("proposed_text_folders (50 open, cold)");

    let mut warm_times = Vec::with_capacity(5);
    replica.start_log();
    for _ in 0..5 {
        let t0 = Instant::now();
        let warm_folders = proposed.folders(&host);
        warm_times.push(t0.elapsed().as_secs_f64() * 1000.0);
        assert_eq!(warm_folders.folders.len(), cold_folders.folders.len());
    }
    let warm_q = replica.finish_log("proposed_text_folders (50 open, 5x warm poll)");
    assert!(
        warm_q.is_empty(),
        "warm cached proposed_text_folders polls must run 0 SQL, ran {}",
        warm_q.len()
    );
    let warm_min = warm_times.iter().copied().fold(f64::INFINITY, f64::min);
    let warm_med = median_ms(warm_times);
    eprintln!(
        "BENCH {:<48} median={warm_med:7.2} ms  min={warm_min:7.2} ms",
        "proposed_text_folders (50 open, warm poll)"
    );
}
