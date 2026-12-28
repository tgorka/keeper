//! End-to-end integration tests for Story 3.2 (`db_copy.rs`, `verify.rs`):
//! - Every convertible `Close::Database` store in `STORES` (created with real
//!   crates/schemas), plus refusal of derived `*.search` and `private.db`
//! - `archive.db` with deleted-row `rowid` gaps in BOTH `events`/`events_fts`
//!   and `recordings`/`recordings_fts_docs`/`recordings_fts`, checked via real
//!   `keeper_core::archive::fts::search` & `keeper_recordings::archive_recordings::search_recordings`
//! - Real `matrix-sdk` SQLite stores WITH passphrase and WITHOUT passphrase,
//!   reopened via `matrix_sdk::Client::builder().sqlite_store(...)` under
//!   `keeper_keyed::permit_migration_dir`
//! - Crash-left uncheckpointed hot WAL (via aborted subprocess) without mutating
//!   a single byte of the original `.db` or `-wal`
//! - `Forward`, `RotateRoot`, `Back`, `RecoveryKey` (`R`) verification, zero
//!   plaintext markers, zero `TMPDIR` temp-file spills, corrupt-source refusal,
//!   and single-row/type/version/FTS5/unsent-id tamper detection.
#![cfg(unix)]

use std::path::{Path, PathBuf};
use std::process::Command;

use keeper_a2ui::LocalSqliteBackend;
use keeper_a2ui_api::ports::{Change, StateBackend as _, SurfaceRow};
use keeper_core::archive::fts::SearchFilter;
use keeper_core::archive::ArchiveEvent;
#[cfg(any(target_os = "macos", target_os = "linux"))]
use keeper_daemon::state::StateStore;
use keeper_files::local::LocalStore;
use keeper_graph::client::GraphClient;
use keeper_graph::protocol::change::ChangeOp;
use keeper_graph::queue::{Binding, GraphQueue};
use keeper_keyed::{
    begin, open_for_migration, permit_migration_dir, with_migration_attach_target, Device, Key,
    MigrationKey,
};
use keeper_migrate::db_copy::{classify_database, copy_database, DbCopyError, DbStoreKind};
use keeper_migrate::verify::{verify_copied, verify_database, verify_opens_with_key, VerifyError};
use keeper_migrate::{DbKey, DirectSqliteOpener, SqliteOpener};
use keeper_ports::{Replica, ReplicaSpec, RowOp, Source};
use keeper_recordings::archive_recordings::{
    ensure_recordings_tables, recordings, search_recordings, RecordingFilter, RecordingRow,
};
use keeper_replica::SyncularReplica;
use keeper_vault::{Dir, EntryKey, Folders, PersonKey, Platform, Protection, RecoveryKey, Vault};
#[cfg(any(target_os = "macos", target_os = "linux"))]
use keeper_wire_api::DataLock;
use matrix_sdk::Client;
use rusqlite::{Connection, OpenFlags};
use serde_json::{json, Map};
use sha2::{Digest as _, Sha256};

const SENTINEL_TEXT: &str = "MIGRATION_SENTINEL_UNENCRYPTED_MARKER_9917";

struct KeyedSqliteOpener;

impl SqliteOpener for KeyedSqliteOpener {
    fn open(&self, path: &Path, flags: OpenFlags, key: DbKey<'_>) -> rusqlite::Result<Connection> {
        match key {
            DbKey::Plain => open_for_migration(path, flags, MigrationKey::Plain),
            DbKey::Cipher(db_key) => {
                let k = Key::raw(db_key.raw()).expect("valid raw key");
                open_for_migration(path, flags, MigrationKey::Cipher(&k))
            }
        }
    }

    fn with_attach_target<T>(
        &self,
        target: &Path,
        dst_key: DbKey<'_>,
        work: impl FnOnce() -> T,
    ) -> T {
        match dst_key {
            DbKey::Plain => with_migration_attach_target(target, MigrationKey::Plain, work),
            DbKey::Cipher(db_key) => {
                let k = Key::raw(db_key.raw()).expect("valid raw key");
                with_migration_attach_target(target, MigrationKey::Cipher(&k), work)
            }
        }
    }
}

fn canonical_tempdir() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().expect("tempdir");
    // Canonicalize so macOS `/var/folders` -> `/private/var/folders` symlinks
    // never trigger `SQLITE_CANTOPEN_SYMLINK` under `SQLITE_OPEN_NOFOLLOW`.
    let root = std::fs::canonicalize(dir.path()).expect("canonicalize tempdir");
    (dir, root)
}

fn make_vault(base: &Path) -> (Vault, EntryKey, RecoveryKey, PathBuf, PathBuf) {
    let env_dir = base.join("env");
    let latch_dir = base.join("latch");
    std::fs::create_dir_all(&env_dir).expect("env");
    std::fs::create_dir_all(&latch_dir).expect("latch");
    let entry = EntryKey::generate().expect("entry");
    let recovery = RecoveryKey::generate().expect("recovery");
    let mut prot = Protection::new(
        Platform::Linux,
        Folders {
            envelopes: Dir::open(&env_dir).expect("env"),
            latches: Dir::open(&latch_dir).expect("latch"),
        },
    );
    let vault = prot
        .create(&entry, &recovery, false)
        .map_err(|e| e.to_string())
        .expect("vault")
        .vault;
    (vault, entry, recovery, env_dir, latch_dir)
}

fn sha256_file(path: &Path) -> String {
    let bytes = std::fs::read(path).expect("read");
    hex::encode(Sha256::digest(&bytes))
}

fn assert_no_marker_in_file(path: &Path, marker: &str) {
    let bytes = std::fs::read(path).expect("read");
    assert!(
        !bytes.windows(marker.len()).any(|w| w == marker.as_bytes()),
        "plaintext marker found in encrypted file {}",
        path.display()
    );
}

fn seed_keeper_db(data_dir: &Path) -> PathBuf {
    let path = data_dir.join("keeper.db");
    // Open via keeper_core registry API (writes WAL, user_version=1, accounts, drafts, outbox, etc.).
    let _ = keeper_core::registry::list_accounts(data_dir).expect("init keeper.db");
    let conn = Connection::open(&path).expect("open keeper.db");
    conn.execute(
        "INSERT INTO accounts(account_id, user_id, homeserver_url, device_id, created_ts) \
         VALUES ('acc1', '@alice:example.invalid', 'https://example.invalid', 'DEV1', 1000)",
        [],
    )
    .expect("account");
    conn.execute(
        "INSERT INTO drafts(account_id, room_id, body, updated_ts) \
         VALUES ('acc1', '!room:example.invalid', ?1, 1001)",
        [SENTINEL_TEXT],
    )
    .expect("draft");
    conn.execute(
        "INSERT INTO outbox(id, account_id, room_id, body, held_at_ts, dispatch_at_ts) \
         VALUES ('out-1', 'acc1', '!room:example.invalid', ?1, 1002, 2002)",
        [SENTINEL_TEXT],
    )
    .expect("outbox");
    conn.execute(
        "INSERT INTO thread_outbox(id, account_id, room_id, body, held_at_ts, dispatch_at_ts) \
         VALUES ('tout-1', 'acc1', '!room:example.invalid', ?1, 1003, 2003)",
        [SENTINEL_TEXT],
    )
    .expect("thread_outbox");
    conn.execute(
        "INSERT INTO sealed_outbox(id, account_id, room_id, body, held_at_ts, dispatch_at_ts) \
         VALUES ('sout-1', 'acc1', '!room:example.invalid', ?1, 1004, 2004)",
        [SENTINEL_TEXT],
    )
    .expect("sealed_outbox");
    path
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn seed_wire_state_db(data_dir: &Path) -> PathBuf {
    let lock = DataLock::acquire(data_dir, "migrate-test").expect("DataLock");
    let store = StateStore::open(&lock).expect("StateStore");
    drop(store);
    drop(lock);
    let path = data_dir.join("wire/state.db");
    let conn = Connection::open(&path).expect("open wire/state.db");
    conn.execute(
        "INSERT INTO messages_drafts(id, room, body, session, name, door, at_ms, state) \
         VALUES ('draft-1', '!r:x', ?1, 's1', 'n1', 'cli', 42, 'waiting')",
        [SENTINEL_TEXT],
    )
    .expect("draft");
    conn.execute(
        "INSERT OR REPLACE INTO settings(key, value) VALUES ('theme', 'dark')",
        [],
    )
    .expect("setting");
    path
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn seed_wire_state_db(data_dir: &Path) -> PathBuf {
    let path = data_dir.join("wire/state.db");
    std::fs::create_dir_all(path.parent().expect("wire parent")).expect("wire dir");
    let conn = Connection::open(&path).expect("open wire/state.db");
    conn.execute_batch(
        "CREATE TABLE messages_drafts(id TEXT PRIMARY KEY, room TEXT, body TEXT, session TEXT, name TEXT, door TEXT, at_ms INTEGER, state TEXT); \
         CREATE TABLE settings(key TEXT PRIMARY KEY, value TEXT);",
    )
    .expect("wire ddl");
    conn.execute(
        "INSERT INTO messages_drafts(id, room, body, session, name, door, at_ms, state) \
         VALUES ('draft-1', '!r:x', ?1, 's1', 'n1', 'cli', 42, 'waiting')",
        [SENTINEL_TEXT],
    )
    .expect("draft");
    conn.execute(
        "INSERT OR REPLACE INTO settings(key, value) VALUES ('theme', 'dark')",
        [],
    )
    .expect("setting");
    path
}

fn seed_a2ui_db(data_dir: &Path) -> (PathBuf, i64) {
    let backend = LocalSqliteBackend::open(data_dir).expect("a2ui open");
    backend
        .commit(&[Change::PutSurface(SurfaceRow {
            surface_id: "surf-1".to_owned(),
            title: Some(SENTINEL_TEXT.to_owned()),
            definition_rev: 1,
            definition: Some(json!({"body": SENTINEL_TEXT}).to_string()),
            revision: 1,
            owner_token_sha256: None,
            last_active_ms: 1234,
            action_seq: 0,
            epoch: 0,
            wire_authored: false,
            panel_id: "0123456789abcdef0123456789abcdef".to_owned(),
            restored: false,
            unread_restore: 0,
            origins: Default::default(),
        })])
        .expect("put surface");
    drop(backend);
    let path = data_dir.join("a2ui/a2ui.db");
    let conn = Connection::open(&path).expect("open a2ui");
    let peer_id: i64 = conn
        .query_row("SELECT value FROM meta WHERE key = 'peer_id'", [], |r| {
            r.get(0)
        })
        .expect("peer_id");
    (path, peer_id)
}

fn seed_archive_db_with_rowid_gaps(data_dir: &Path) -> PathBuf {
    let conn = keeper_core::archive::db::open_archive_db(data_dir).expect("open archive");
    ensure_recordings_tables(&conn).expect("recordings tables");

    // Insert 4 chat events, then delete rowid=2 to create an explicit rowid gap!
    let bodies = [
        ("e1", format!("lantern quartz alpha {SENTINEL_TEXT}")),
        ("e2", "obsolete deleted message".to_owned()),
        ("e3", "crystalline nebula searchterm".to_owned()),
        ("e4", "amber lighthouse harbour".to_owned()),
    ];
    for (i, (ev_id, body)) in bodies.iter().enumerate() {
        let ev = ArchiveEvent {
            account_id: "acc1".to_owned(),
            event_id: format!("${ev_id}"),
            room_id: "!room:example.invalid".to_owned(),
            sender: "@alice:example.invalid".to_owned(),
            origin_ts: 1000 + i as i64,
            event_type: "m.room.message".to_owned(),
            content_json: json!({"body": body}).to_string(),
            body: body.clone(),
            media: None,
            relates_to_event_id: None,
            rel_type: None,
        };
        let rowid = keeper_core::archive::db::insert_event(&conn, &ev, None, 2000 + i as i64)
            .expect("insert event")
            .expect("new rowid");
        keeper_core::archive::fts::index_body(&conn, rowid, &ev.body).expect("index body");
    }
    // Delete rowid=2 so `events` has rowids [1, 3, 4] (gap at 2!) and rebuild events_fts.
    conn.execute("DELETE FROM events WHERE event_id = '$e2'", [])
        .expect("delete e2");
    conn.execute("INSERT INTO events_fts(events_fts) VALUES('rebuild')", [])
        .expect("rebuild events_fts");

    // Ingest a real text-less media event (`body == ""`) incrementally AFTER the
    // rebuild: `index_body` intentionally skips empty bodies (leaving no row for
    // rowid=5 in `src`'s `events_fts_docsize`), whereas FTS5 `'rebuild'` during
    // copy records a 0-token row on `dst`. `verify_copied` must accept this.
    let media_ev = ArchiveEvent {
        account_id: "acc1".to_owned(),
        event_id: "$e5".to_owned(),
        room_id: "!room:example.invalid".to_owned(),
        sender: "@alice:example.invalid".to_owned(),
        origin_ts: 1005,
        event_type: "m.room.message".to_owned(),
        content_json: json!({"msgtype": "m.image", "body": ""}).to_string(),
        body: String::new(),
        media: None,
        relates_to_event_id: None,
        rel_type: None,
    };
    let media_rowid = keeper_core::archive::db::insert_event(&conn, &media_ev, None, 2005)
        .expect("insert empty-body event")
        .expect("new media rowid");
    keeper_core::archive::fts::index_body(&conn, media_rowid, &media_ev.body)
        .expect("index empty body");

    // Insert 3 recordings, then delete recording #2 to create a `doc_id`/`rowid` gap in recordings_fts!
    for (sid, title, note) in [
        ("rec-1", "Quarterly roadmap", "whispering pine summit"),
        ("rec-2", "Deleted scratch recording", "ephemeral throwaway"),
        ("rec-3", "Architecture review", "obsidian compass ledger"),
    ] {
        let row = RecordingRow {
            session_id: sid.to_owned(),
            device_id: Some("dev-1".to_owned()),
            relative_path: format!("2026/{sid}"),
            root_kind: "folder".to_owned(),
            profile_id: None,
            started_ts: Some(1_790_000_000_000),
            ended_ts: Some(1_790_000_900_000),
            title: Some(title.to_owned()),
            participants_json: Some("\"Alice\"".to_owned()),
            note: Some(note.to_owned()),
            tags_json: Some("[\"design\"]".to_owned()),
            custom_json: None,
            codec: Some("h264".to_owned()),
            width: None,
            height: None,
            fps: Some(30),
            durability: "local".to_owned(),
            manifest_version: 2,
            outside_json: None,
        };
        recordings::upsert_recording(&conn, &row).expect("upsert recording");
    }
    recordings::forget_session(&conn, "rec-2").expect("forget rec-2");
    drop(conn);
    data_dir.join("archive.db")
}

fn seed_replica_files_and_graph(
    data_dir: &Path,
) -> (PathBuf, PathBuf, PathBuf, PathBuf, PathBuf, PathBuf) {
    let replica_path = data_dir.join("hq/servers/s1/tgdrive/ana.sqlite");
    std::fs::create_dir_all(replica_path.parent().expect("replica parent")).expect("replica dir");
    let replica = std::sync::Arc::new(
        SyncularReplica::open(ReplicaSpec {
            database: "tgdrive".to_owned(),
            path: replica_path.clone(),
            client_id: Some("dev1".to_owned()),
            link: None,
            units: Vec::new(),
            watch_presence: None,
        })
        .expect("replica"),
    );
    replica
        .mutate(vec![RowOp::Upsert {
            table: "messages".to_owned(),
            values: json!({
                "id": "m1",
                "session_id": "local.1",
                "page_key": "local.1/2026-10",
                "role": "person",
                "body": SENTINEL_TEXT,
                "created_at_ms": 1_792_000_000_000_i64,
                "author_actor": "ana",
                "author_client": "dev1",
            })
            .as_object()
            .expect("json object")
            .clone(),
            base_version: None,
        }])
        .expect("mutate message");

    // GraphQueue
    let graph_path = data_dir.join("hq/servers/s1/tgdrive/ana.graph-queue");
    let client = GraphClient::new(Source {
        database: "tgdrive".to_owned(),
        replica: std::sync::Arc::clone(&replica) as std::sync::Arc<dyn Replica>,
        actor: "ana".to_owned(),
        client: "dev1".to_owned(),
    });
    let change = client
        .change(
            vec![ChangeOp::CreateNode {
                id: "01JF0000000000000000001001".to_owned(),
                kind: "Concept".to_owned(),
                title: SENTINEL_TEXT.to_owned(),
                description: None,
                properties: Map::new(),
            }],
            None,
        )
        .expect("change");
    let prepared = client.mint(&change).expect("mint");
    let binding = Binding {
        server: "http://127.0.0.1:9".to_owned(),
        domain: "tgdrive".to_owned(),
        actor: "ana".to_owned(),
        client: "dev1".to_owned(),
    };
    GraphQueue::open(&graph_path, binding)
        .expect("graph queue")
        .enqueue(&prepared, 1)
        .expect("enqueue");
    drop(replica);

    // Local replica
    let local_path = data_dir.join("hq/local/local.sqlite");
    std::fs::create_dir_all(local_path.parent().expect("local parent")).expect("local dir");
    let local_rep = SyncularReplica::open(ReplicaSpec {
        database: "local".to_owned(),
        path: local_path.clone(),
        client_id: Some("dev1".to_owned()),
        link: None,
        units: Vec::new(),
        watch_presence: None,
    })
    .expect("local replica");
    drop(local_rep);

    // Blob access DB (already created by `SyncularReplica::open` above with its
    // real production schema; insert an unfinished-commit marker directly).
    let blob_access_path = data_dir.join("hq/servers/s1/tgdrive/ana.blob-access.sqlite");
    {
        let c = Connection::open(&blob_access_path).expect("blob access");
        c.execute(
            "INSERT OR REPLACE INTO unfinished_commit (blob_id, body, queued) \
             VALUES ('sha256:deadbeef', 1, 1)",
            [],
        )
        .expect("seed blob access");
    }

    // Prev-context DB
    let prev_ctx_path = data_dir.join("hq/servers/s1/tgdrive/ana.sqlite.prev-context");
    {
        let c = Connection::open(&prev_ctx_path).expect("prev ctx");
        c.execute_batch(
            "CREATE TABLE _syncular_prev_context_meta (id INTEGER PRIMARY KEY CHECK (id = 1), record TEXT NOT NULL); \
             INSERT INTO _syncular_prev_context_meta VALUES (1, '{\"v\":1}');",
        )
        .expect("seed prev ctx");
    }

    // FilesLocal DB
    let files_path = data_dir.join("hq/servers/s1/tgdrive/ana.files/files.sqlite");
    std::fs::create_dir_all(files_path.parent().expect("files parent")).expect("files dir");
    let _local_store = LocalStore::open(&files_path, "s1", "tgdrive").expect("LocalStore");
    drop(_local_store);
    {
        let c = Connection::open(&files_path).expect("files sql");
        c.execute(
            "INSERT INTO drives(server, domain, drive, folder) VALUES ('s1', 'tgdrive', 'd1', '/tmp/d1')",
            [],
        )
        .expect("drive");
        c.execute(
            "INSERT INTO pending(server, domain, request_id, content_id) VALUES ('s1', 'tgdrive', 'req-1', 'sha256:abc')",
            [],
        )
        .expect("pending");
    }

    (
        replica_path,
        local_path,
        blob_access_path,
        prev_ctx_path,
        files_path,
        graph_path,
    )
}

#[test]
fn copies_and_verifies_every_manifest_database_across_forward_rotate_and_back() {
    let (_dir, root) = canonical_tempdir();
    let data = root.join("data");
    let out_v1 = root.join("out_v1");
    let out_v2 = root.join("out_v2");
    let out_plain = root.join("out_plain");
    let staging = root.join("staging");
    std::fs::create_dir_all(&data).expect("data");

    let (v1, _e1, _r1, _env1, _lat1) = make_vault(&root.join("vault1"));
    let (v2, _e2, r2, env2, lat2) = make_vault(&root.join("vault2"));
    let k1 = v1.database_key().expect("k1");
    let k2 = v2.database_key().expect("k2");

    // Seed every non-Matrix database class in STORES.
    let keeper_db = seed_keeper_db(&data);
    let wire_db = seed_wire_state_db(&data);
    let (a2ui_db, expected_peer_id) = seed_a2ui_db(&data);
    let archive_db = seed_archive_db_with_rowid_gaps(&data);
    let sync_db = data.join("sync.db");
    {
        let c = Connection::open(&sync_db).expect("sync.db");
        c.execute_batch("CREATE TABLE legacy(id TEXT PRIMARY KEY, payload TEXT); INSERT INTO legacy VALUES('l1', 'ok');")
            .expect("seed sync.db");
    }
    let (replica_db, local_db, blob_access_db, prev_ctx_db, files_db, graph_db) =
        seed_replica_files_and_graph(&data);

    // Derived Close::Database stores MUST be refused (AD-23, Q4 = A).
    for derived in ["hq/servers/s1/tgdrive/ana.search", "private.db"] {
        assert_eq!(classify_database(derived), DbStoreKind::DerivedSkipped);
        let p = data.join(derived);
        std::fs::create_dir_all(p.parent().expect("derived parent")).expect("parent");
        Connection::open(&p)
            .expect("open derived")
            .execute_batch("CREATE TABLE x(a INT);")
            .expect("seed derived");
        let err = copy_database(
            derived,
            &p,
            DbKey::Plain,
            &out_v1.join(derived),
            DbKey::Cipher(&k1),
            &staging,
            &DirectSqliteOpener,
        )
        .expect_err("derived store must be skipped");
        assert!(matches!(err, DbCopyError::DerivedStoreSkipped(_)));
    }

    // Verify blob-access is NOT shadowed by `hq/servers/*/*/*.sqlite`.
    assert_eq!(
        classify_database("hq/servers/s1/tgdrive/ana.blob-access.sqlite"),
        DbStoreKind::SyncularBlobAccess
    );

    let all_stores: Vec<(&str, PathBuf)> = vec![
        ("keeper.db", keeper_db),
        ("wire/state.db", wire_db),
        ("a2ui/a2ui.db", a2ui_db),
        ("archive.db", archive_db),
        ("sync.db", sync_db),
        ("hq/servers/s1/tgdrive/ana.sqlite", replica_db),
        ("hq/local/local.sqlite", local_db),
        (
            "hq/servers/s1/tgdrive/ana.blob-access.sqlite",
            blob_access_db,
        ),
        ("hq/servers/s1/tgdrive/ana.sqlite.prev-context", prev_ctx_db),
        ("hq/servers/s1/tgdrive/ana.files/files.sqlite", files_db),
        ("hq/servers/s1/tgdrive/ana.graph-queue", graph_db),
    ];

    // Derive `k2_from_recovery` via real RecoveryKey `R2` to verify recovery path.
    let k2_from_recovery = {
        let mut prot2 = Protection::new(
            Platform::Linux,
            Folders {
                envelopes: Dir::open(&env2).expect("env2"),
                latches: Dir::open(&lat2).expect("lat2"),
            },
        );
        prot2
            .unlock(&PersonKey::Recovery(&r2))
            .map_err(|e| e.to_string())
            .expect("unlock with recovery key")
            .vault
            .database_key()
            .expect("k2 from R2")
    };

    for (rel, src) in &all_stores {
        // 1. Forward: Plain -> K1
        let enc1 = out_v1.join(rel);
        let copied1 = copy_database(
            rel,
            src,
            DbKey::Plain,
            &enc1,
            DbKey::Cipher(&k1),
            &staging,
            &DirectSqliteOpener,
        )
        .unwrap_or_else(|e| panic!("forward copy {rel}: {e}"));
        let ver1 = verify_copied(
            &copied1,
            DbKey::Plain,
            DbKey::Cipher(&k1),
            &DirectSqliteOpener,
        )
        .unwrap_or_else(|e| panic!("forward verify {rel}: {e}"));
        assert_no_marker_in_file(&enc1, SENTINEL_TEXT);

        // Verify `a2ui.db` preserved exact `peer_id`.
        if *rel == "a2ui/a2ui.db" {
            let meta_ids = ver1.unsent_ids.get("meta_peer_id").expect("meta_peer_id");
            assert!(
                meta_ids.contains(&format!("peer_id={expected_peer_id}")),
                "a2ui peer_id missing: {meta_ids:?}"
            );
        }

        // Verify `archive.db` real search APIs (`keeper_core::archive::fts::search`
        // AND `keeper_recordings::archive_recordings::search_recordings`) on the encrypted copy!
        if *rel == "archive.db" {
            assert!(
                ver1.fts5_queries_checked >= 2,
                "expected FTS5 trigram queries checked, got {}",
                ver1.fts5_queries_checked
            );
            let ro = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NOFOLLOW;
            let enc_conn = DirectSqliteOpener
                .open(&enc1, ro, DbKey::Cipher(&k1))
                .expect("open enc archive");
            // Confirm `DirectSqliteOpener` enforces `PRAGMA temp_store = MEMORY` (2).
            let temp_store: i64 = enc_conn
                .pragma_query_value(None, "temp_store", |r| r.get(0))
                .expect("query temp_store");
            assert_eq!(temp_store, 2, "migration connections must enforce MEMORY");

            // Exact preserved rowids `[1, 3, 4, 5]` (gap at 2 + empty-body media event 5!).
            let rowids: Vec<i64> = enc_conn
                .prepare("SELECT rowid FROM events ORDER BY rowid ASC")
                .expect("prepare rowids")
                .query_map([], |r| r.get(0))
                .expect("query rowids")
                .map(|r| r.expect("rowid"))
                .collect();
            assert_eq!(
                rowids,
                vec![1, 3, 4, 5],
                "events rowid gap and empty-body row must be preserved"
            );

            let hits = keeper_core::archive::fts::search(
                &enc_conn,
                &SearchFilter {
                    query: "nebula".to_owned(),
                    ..SearchFilter::default()
                },
                false,
            )
            .expect("fts search on enc archive");
            assert_eq!(hits.len(), 1);
            assert_eq!(hits[0].event_id, "$e3");

            let rec_hits = search_recordings(
                &enc_conn,
                &RecordingFilter {
                    query: "obsidian".to_owned(),
                    ..RecordingFilter::default()
                },
            )
            .expect("recordings fts search on enc archive");
            assert_eq!(rec_hits.len(), 1);
            assert_eq!(rec_hits[0].session_id, "rec-3");
        }

        // 2. RotateRoot: K1 -> K2
        let enc2 = out_v2.join(rel);
        let copied2 = copy_database(
            rel,
            &enc1,
            DbKey::Cipher(&k1),
            &enc2,
            DbKey::Cipher(&k2),
            &staging,
            &DirectSqliteOpener,
        )
        .unwrap_or_else(|e| panic!("rotate copy {rel}: {e}"));
        let _ver2 = verify_copied(
            &copied2,
            DbKey::Cipher(&k1),
            DbKey::Cipher(&k2),
            &DirectSqliteOpener,
        )
        .unwrap_or_else(|e| panic!("rotate verify {rel}: {e}"));
        assert_no_marker_in_file(&enc2, SENTINEL_TEXT);

        // K1 cannot open K2; RecoveryKey R2 CAN open K2!
        assert!(verify_opens_with_key(&enc2, &k1, &DirectSqliteOpener).is_err());
        verify_opens_with_key(&enc2, &k2_from_recovery, &DirectSqliteOpener)
            .expect("RecoveryKey must open encrypted copy");

        // 3. Back: K2 -> Plain
        let back_plain = out_plain.join(rel);
        let copied_back = copy_database(
            rel,
            &enc2,
            DbKey::Cipher(&k2),
            &back_plain,
            DbKey::Plain,
            &staging,
            &DirectSqliteOpener,
        )
        .unwrap_or_else(|e| panic!("back copy {rel}: {e}"));
        let _ver_back = verify_copied(
            &copied_back,
            DbKey::Cipher(&k2),
            DbKey::Plain,
            &DirectSqliteOpener,
        )
        .unwrap_or_else(|e| panic!("back verify {rel}: {e}"));
    }
}

#[test]
fn no_temp_file_spills_under_sqlite_tmpdir_during_large_copy_and_verify() {
    if std::env::var_os("KEEPER_MIGRATE_SQLITE_TMP_CHILD").is_some() {
        let (_work, work_root) = canonical_tempdir();
        let data = work_root.join("data");
        let out = work_root.join("out");
        let staging = work_root.join("staging");
        std::fs::create_dir_all(&data).expect("data");

        let src = data.join("archive.db");
        {
            let c = Connection::open(&src).expect("open src");
            c.execute_batch(
                "CREATE TABLE big_rows(id INTEGER PRIMARY KEY, sort_key TEXT NOT NULL, payload TEXT NOT NULL); \
                 CREATE VIRTUAL TABLE big_fts USING fts5(payload, content='big_rows', content_rowid='id', tokenize='trigram');",
            )
            .expect("ddl");
            c.execute_batch("BEGIN").expect("begin");
            let mut stmt = c
                .prepare("INSERT INTO big_rows(id, sort_key, payload) VALUES (?1, ?2, ?3)")
                .expect("prep");
            for i in 0..2500_i64 {
                let key = format!("{:08x}", (i * 2_654_435_761_i64) & 0xFFFF_FFFF);
                let payload = format!("record {i} alpha{i:04} beta{key} {}", "z".repeat(120));
                stmt.execute(rusqlite::params![i + 1, key, payload])
                    .expect("insert");
            }
            drop(stmt);
            c.execute_batch(
                "INSERT INTO big_fts(big_fts) VALUES('rebuild'); \
                 COMMIT;",
            )
            .expect("commit");
        }

        let (vault, _, _, _, _) = make_vault(&work_root.join("vault"));
        let db_key = vault.database_key().expect("db_key");
        let dst = out.join("archive.db");

        // Exercise real `keeper-keyed` VFS (`KeyedSqliteOpener`) in `State::Never`
        // (matching initial Forward migration) under `SQLITE_TMPDIR`.
        begin().expect("begin").never_protected().expect("never");

        let copied = copy_database(
            "archive.db",
            &src,
            DbKey::Plain,
            &dst,
            DbKey::Cipher(&db_key),
            &staging,
            &KeyedSqliteOpener,
        )
        .expect("copy big db");
        let _verified = verify_copied(
            &copied,
            DbKey::Plain,
            DbKey::Cipher(&db_key),
            &KeyedSqliteOpener,
        )
        .expect("verify big db");

        // Confirm explicit `PRAGMA temp_store == 2` (`MEMORY`) AND prove that
        // forced cache pressure (`PRAGMA temp_store = FILE; cache_size = -1`)
        // is refused by `"keeper-keyed"` VFS with `SQLITE_AUTH`!
        let ro = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NOFOLLOW;
        let conn = KeyedSqliteOpener
            .open(&dst, ro, DbKey::Cipher(&db_key))
            .expect("reopen dst");
        let mode: i64 = conn
            .pragma_query_value(None, "temp_store", |r| r.get(0))
            .expect("temp_store");
        assert_eq!(mode, 2, "expected PRAGMA temp_store = MEMORY (2)");
        // On Android `-DSQLITE_TEMP_STORE=3` compiles out the disk spill path.
        #[cfg(not(target_os = "android"))]
        {
            conn.execute_batch(
                "PRAGMA temp_store = FILE; PRAGMA temp.cache_size = 1; PRAGMA cache_size = -1;",
            )
            .expect("set FILE pressure");
            let spill_err = conn
                .execute_batch(
                    "CREATE TEMP TABLE spill_probe AS SELECT payload FROM big_rows ORDER BY payload || id DESC",
                )
                .expect_err("VFS must block temp spill even under forced cache pressure");
            assert_eq!(
                spill_err.sqlite_error_code(),
                Some(rusqlite::ErrorCode::AuthorizationForStatementDenied)
            );
        }
        return;
    }

    let (_dir, root) = canonical_tempdir();
    let sqlite_tmp_spy = root.join("sqlite_tmpdir_spy");
    let rust_tmp = root.join("rust_tmp");
    std::fs::create_dir_all(&sqlite_tmp_spy).expect("sqlite_tmp_spy");
    std::fs::create_dir_all(&rust_tmp).expect("rust_tmp");

    let exe = std::env::current_exe().expect("current_exe");
    let status = Command::new(exe)
        .arg("--exact")
        .arg("no_temp_file_spills_under_sqlite_tmpdir_during_large_copy_and_verify")
        .env("KEEPER_MIGRATE_SQLITE_TMP_CHILD", "1")
        .env("SQLITE_TMPDIR", &sqlite_tmp_spy)
        .env("TMPDIR", &rust_tmp)
        .status()
        .expect("spawn child test");
    assert!(status.success(), "child test exited with {status}");

    let spilled: Vec<_> = std::fs::read_dir(&sqlite_tmp_spy)
        .expect("read sqlite_tmp_spy")
        .collect();
    assert!(
        spilled.is_empty(),
        "SQLite must not spill temp files into SQLITE_TMPDIR, found {spilled:?}"
    );
}

#[tokio::test]
async fn matrix_sdk_stores_preserve_passphrase_and_absence_and_reopen_under_keeper_keyed() {
    let (_dir, root) = canonical_tempdir();
    let data = root.join("data");
    let sdk_with_pass = data.join("accounts/acc_pass/sdk");
    let sdk_no_pass = data.join("accounts/acc_plain/sdk");
    let out_with_pass = root.join("out_pass");
    let out_no_pass = root.join("out_plain");
    let staging = root.join("staging");
    std::fs::create_dir_all(&sdk_with_pass).expect("sdk pass dir");
    std::fs::create_dir_all(&sdk_no_pass).expect("sdk plain dir");

    // Create two real Matrix SDK stores: one WITH passphrase, one WITHOUT.
    let passphrase = "matrix-passphrase-stay-intact";
    {
        let c1 = Client::builder()
            .homeserver_url("https://example.invalid")
            .sqlite_store(&sdk_with_pass, Some(passphrase))
            .build()
            .await
            .expect("sdk with pass");
        let s1: matrix_sdk::authentication::matrix::MatrixSession = serde_json::from_value(json!({
            "user_id": "@alice:example.invalid",
            "device_id": "PASSDEV",
            "access_token": "tok1",
        }))
        .expect("session1");
        c1.restore_session(s1).await.expect("restore1");
        drop(c1);

        let c2 = Client::builder()
            .homeserver_url("https://example.invalid")
            .sqlite_store(&sdk_no_pass, None)
            .build()
            .await
            .expect("sdk no pass");
        let s2: matrix_sdk::authentication::matrix::MatrixSession = serde_json::from_value(json!({
            "user_id": "@bob:example.invalid",
            "device_id": "PLAINDEV",
            "access_token": "tok2",
        }))
        .expect("session2");
        c2.restore_session(s2).await.expect("restore2");
        drop(c2);
    }

    let (vault, _, _, _, _) = make_vault(&root.join("vault"));
    let db_key = vault.database_key().expect("db_key");
    let keyed_key = Key::raw(db_key.raw()).expect("keyed key");

    // Lock keeper-keyed on `data` so BOTH `KeyedSqliteOpener` AND `permit_migration_dir`
    // are exercised under live `keeper-keyed` enforcement!
    let device = Device::new(&data, &["keeper.db"]);
    let _keyed = begin().expect("begin").locked(&device).expect("locked");

    for (acct, src_dir, dst_dir, expected_cipher) in [
        ("acc_pass", &sdk_with_pass, &out_with_pass, true),
        ("acc_plain", &sdk_no_pass, &out_no_pass, false),
    ] {
        std::fs::create_dir_all(dst_dir).expect("dst_dir");
        let mut sqlite_files: Vec<PathBuf> = std::fs::read_dir(src_dir)
            .expect("list sdk")
            .map(|e| e.expect("sdk dir entry").path())
            .filter(|p| p.extension().and_then(|s| s.to_str()) == Some("sqlite3"))
            .collect();
        sqlite_files.sort();
        assert!(!sqlite_files.is_empty(), "expected matrix sqlite3 files");

        for src in &sqlite_files {
            let file_name = src
                .file_name()
                .expect("sdk file name")
                .to_str()
                .expect("utf8 sdk file name");
            let rel = format!("accounts/{acct}/sdk/{file_name}");
            assert_eq!(classify_database(&rel), DbStoreKind::MatrixSdk);
            let dst = dst_dir.join(file_name);
            let copied = copy_database(
                &rel,
                src,
                DbKey::Plain,
                &dst,
                DbKey::Cipher(&db_key),
                &staging,
                &KeyedSqliteOpener,
            )
            .unwrap_or_else(|e| panic!("copy {rel}: {e}"));
            assert_eq!(
                copied.matrix_passphrase_present,
                Some(expected_cipher),
                "{rel} passphrase presence mismatch"
            );
            let ver = verify_copied(
                &copied,
                DbKey::Plain,
                DbKey::Cipher(&db_key),
                &KeyedSqliteOpener,
            )
            .unwrap_or_else(|e| panic!("verify {rel}: {e}"));
            let cipher_entries = ver
                .unsent_ids
                .get("matrix_kv_cipher")
                .expect("matrix_kv_cipher bucket");
            assert_eq!(!cipher_entries.is_empty(), expected_cipher);
        }
    }

    // Reopen BOTH encrypted Matrix SDK directories with real `matrix_sdk::Client`
    // using `permit_migration_dir` (multi-threaded deadpool-sync!) and verify:
    // - `out_with_pass` opens with `Some(passphrase)` and FAILS immediately with
    //   `Some("wrong-passphrase")` (`StoreCipher::import` on preserved `kv('cipher')`)!
    // - `out_no_pass` opens with `None`!
    {
        let _guard =
            permit_migration_dir(&out_with_pass, MigrationKey::Cipher(&keyed_key)).expect("permit");
        let reopened = Client::builder()
            .homeserver_url("https://example.invalid")
            .sqlite_store(&out_with_pass, Some(passphrase))
            .build()
            .await
            .expect("reopen with passphrase");
        drop(reopened);

        let wrong_pass = Client::builder()
            .homeserver_url("https://example.invalid")
            .sqlite_store(&out_with_pass, Some("wrong-matrix-passphrase"))
            .build()
            .await;
        assert!(
            wrong_pass.is_err(),
            "encrypted Matrix SDK store with passphrase must refuse opening with wrong passphrase"
        );
    }
    {
        let _guard =
            permit_migration_dir(&out_no_pass, MigrationKey::Cipher(&keyed_key)).expect("permit");
        let reopened = Client::builder()
            .homeserver_url("https://example.invalid")
            .sqlite_store(&out_no_pass, None)
            .build()
            .await
            .expect("reopen without passphrase");
        drop(reopened);
    }
}

#[test]
fn crash_left_hot_wal_is_captured_without_mutating_original_bytes() {
    let (_dir, root) = canonical_tempdir();
    let data = root.join("data");
    let out = root.join("out");
    let staging = root.join("staging");
    std::fs::create_dir_all(&data).expect("data");

    let db_path = data.join("keeper.db");
    // Spawn a real subprocess that writes committed rows into WAL with
    // `wal_autocheckpoint = 0` and then exits via `os._exit(9)` (crash!) so
    // the rows live ONLY in `keeper.db-wal`, NOT in `keeper.db`!
    let status = Command::new("python3")
        .arg("-c")
        .arg(
            "import os, sqlite3, sys; \
             c = sqlite3.connect(sys.argv[1]); \
             c.execute('PRAGMA journal_mode = WAL'); \
             c.execute('PRAGMA wal_autocheckpoint = 0'); \
             c.execute('CREATE TABLE drafts(account_id TEXT, room_id TEXT, body TEXT, updated_ts INT, PRIMARY KEY(account_id, room_id))'); \
             c.execute(\"INSERT INTO drafts VALUES ('a1', '!r1', 'wal_only_row_1', 10)\"); \
             c.execute(\"INSERT INTO drafts VALUES ('a1', '!r2', 'wal_only_row_2', 20)\"); \
             c.commit(); \
             os._exit(0)",
        )
        .arg(&db_path)
        .status()
        .expect("run crash wal generator");
    assert!(status.success());

    let wal_path = PathBuf::from(format!("{}-wal", db_path.display()));
    assert!(wal_path.exists(), "expected crash-left -wal file");
    assert!(
        std::fs::metadata(&wal_path).expect("wal meta").len() > 0,
        "expected non-empty crash-left -wal"
    );

    let db_hash_before = sha256_file(&db_path);
    let wal_hash_before = sha256_file(&wal_path);

    let (vault, _, _, _, _) = make_vault(&root.join("vault"));
    let db_key = vault.database_key().expect("key");

    let dst = out.join("keeper.db");
    let copied = copy_database(
        "keeper.db",
        &db_path,
        DbKey::Plain,
        &dst,
        DbKey::Cipher(&db_key),
        &staging,
        &DirectSqliteOpener,
    )
    .expect("copy crash-WAL db");
    let verified = verify_copied(
        &copied,
        DbKey::Plain,
        DbKey::Cipher(&db_key),
        &DirectSqliteOpener,
    )
    .expect("verify crash-WAL db");

    // 1. Original `.db` AND `-wal` are byte-for-byte untouched!
    assert_eq!(
        sha256_file(&db_path),
        db_hash_before,
        "original .db must not be mutated"
    );
    assert_eq!(
        sha256_file(&wal_path),
        wal_hash_before,
        "original -wal must not be mutated"
    );

    // 2. Both WAL-only rows made it into the encrypted copy!
    assert_eq!(
        verified.unsent_ids.get("drafts").expect("drafts"),
        &vec!["a1:!r1".to_owned(), "a1:!r2".to_owned()]
    );
}

#[test]
fn corrupt_source_stops_and_verifier_catches_every_tamper_class() {
    let (_dir, root) = canonical_tempdir();
    let data = root.join("data");
    let out = root.join("out");
    let staging = root.join("staging");
    std::fs::create_dir_all(&data).expect("data");

    let (vault, _, _, _, _) = make_vault(&root.join("vault"));
    let db_key = vault.database_key().expect("key");

    // 1. Corrupt source refuses copy cleanly and leaves original untouched + no destination.
    let corrupt_src = data.join("sync.db");
    {
        let c = Connection::open(&corrupt_src).expect("seed");
        c.execute_batch("CREATE TABLE t(id INT PRIMARY KEY, body TEXT);")
            .expect("ddl");
        for i in 0..200 {
            c.execute(
                "INSERT INTO t VALUES (?1, ?2)",
                rusqlite::params![i, "x".repeat(200)],
            )
            .expect("ins");
        }
    }
    let mut raw = std::fs::read(&corrupt_src).expect("read");
    // Corrupt page 2's B-tree page header + cell pointer array (offset 4096..4160)
    // so SQLite's `PRAGMA integrity_check` deterministically detects structural corruption.
    for b in &mut raw[4096..4160] {
        *b ^= 0xFF;
    }
    std::fs::write(&corrupt_src, &raw).expect("corrupt");
    let before_corrupt_hash = sha256_file(&corrupt_src);
    let corrupt_dst = out.join("sync.db");
    let err = copy_database(
        "sync.db",
        &corrupt_src,
        DbKey::Plain,
        &corrupt_dst,
        DbKey::Cipher(&db_key),
        &staging,
        &DirectSqliteOpener,
    )
    .expect_err("corrupt source must fail");
    assert!(matches!(
        err,
        DbCopyError::CorruptSource { .. } | DbCopyError::Sqlite { .. }
    ));
    assert!(!corrupt_dst.exists(), "no destination file on failed copy");
    assert_eq!(sha256_file(&corrupt_src), before_corrupt_hash);

    // 2. Seed healthy keeper.db and copy it cleanly.
    let src = seed_keeper_db(&data);
    let dst = out.join("keeper.db");
    let copied = copy_database(
        "keeper.db",
        &src,
        DbKey::Plain,
        &dst,
        DbKey::Cipher(&db_key),
        &staging,
        &DirectSqliteOpener,
    )
    .expect("copy keeper.db");
    verify_copied(
        &copied,
        DbKey::Plain,
        DbKey::Cipher(&db_key),
        &DirectSqliteOpener,
    )
    .expect("baseline verify");

    // Tamper A1: leftover `-wal` sidecar beside copy -> UnexpectedSidecar!
    let fake_wal = PathBuf::from(format!("{}-wal", dst.display()));
    std::fs::write(&fake_wal, b"stale").expect("fake wal");
    assert!(matches!(
        verify_copied(
            &copied,
            DbKey::Plain,
            DbKey::Cipher(&db_key),
            &DirectSqliteOpener
        ),
        Err(VerifyError::UnexpectedSidecar { .. })
    ));
    std::fs::remove_file(&fake_wal).expect("rm wal");

    // Tamper A2: leftover `-wal` sidecar beside `staged_src` -> UnexpectedSidecar!
    let fake_src_wal = PathBuf::from(format!("{}-wal", copied.staged_src_path.display()));
    std::fs::write(&fake_src_wal, b"stale").expect("fake src wal");
    assert!(matches!(
        verify_copied(
            &copied,
            DbKey::Plain,
            DbKey::Cipher(&db_key),
            &DirectSqliteOpener
        ),
        Err(VerifyError::UnexpectedSidecar { .. })
    ));
    std::fs::remove_file(&fake_src_wal).expect("rm src wal");

    // Tamper B: bump `user_version` on copy -> PragmaMismatch!
    let rw = OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NOFOLLOW;
    {
        let c = DirectSqliteOpener
            .open(&dst, rw, DbKey::Cipher(&db_key))
            .expect("open rw");
        c.pragma_update(None, "user_version", 99).expect("bump");
    }
    assert!(matches!(
        verify_copied(
            &copied,
            DbKey::Plain,
            DbKey::Cipher(&db_key),
            &DirectSqliteOpener
        ),
        Err(VerifyError::PragmaMismatch {
            pragma: "user_version",
            ..
        })
    ));
    {
        let c = DirectSqliteOpener
            .open(&dst, rw, DbKey::Cipher(&db_key))
            .expect("open rw");
        c.pragma_update(None, "user_version", copied.user_version)
            .expect("restore");
    }

    // Tamper B2: switch encrypted non-FTS5 WAL `keeper.db` copy to DELETE mode
    // -> `verify_copied` MUST detect decrypted `journal_mode` mismatch via the
    // sequential single-file scratch clone even though `?immutable=1` cannot!
    {
        let c = DirectSqliteOpener
            .open(&dst, rw, DbKey::Cipher(&db_key))
            .expect("open rw for journal_mode tamper");
        let changed: String = c
            .pragma_update_and_check(None, "journal_mode", "DELETE", |r| r.get(0))
            .expect("switch to DELETE");
        assert!(changed.eq_ignore_ascii_case("delete"));
    }
    assert!(
        matches!(
            verify_copied(
                &copied,
                DbKey::Plain,
                DbKey::Cipher(&db_key),
                &DirectSqliteOpener
            ),
            Err(VerifyError::PragmaMismatch {
                pragma: "journal_mode",
                ..
            })
        ),
        "encrypted non-FTS5 WAL -> DELETE tamper must be detected"
    );
    {
        let c = DirectSqliteOpener
            .open(&dst, rw, DbKey::Cipher(&db_key))
            .expect("open rw to restore WAL");
        let restored: String = c
            .pragma_update_and_check(None, "journal_mode", "WAL", |r| r.get(0))
            .expect("restore WAL");
        assert!(restored.eq_ignore_ascii_case("wal"));
    }

    // Tamper C: change INTEGER 1001 to TEXT '1001' -> TableMismatch (type-tagged digest)!
    {
        let c = DirectSqliteOpener
            .open(&dst, rw, DbKey::Cipher(&db_key))
            .expect("open rw");
        c.execute(
            "UPDATE drafts SET updated_ts = '1001' WHERE account_id = 'acc1'",
            [],
        )
        .expect("type tamper");
    }
    // Note: `drafts.updated_ts` has INTEGER affinity in SQLite, which coerces '1001' -> 1001;
    // test type tagging on an untyped column in a dedicated fixture DB below, and test row value
    // deletion/tamper here on `drafts`!
    {
        let c = DirectSqliteOpener
            .open(&dst, rw, DbKey::Cipher(&db_key))
            .expect("open rw");
        c.execute(
            "UPDATE drafts SET body = 'tampered_body' WHERE account_id = 'acc1'",
            [],
        )
        .expect("body tamper");
    }
    assert!(matches!(
        verify_copied(
            &copied,
            DbKey::Plain,
            DbKey::Cipher(&db_key),
            &DirectSqliteOpener
        ),
        Err(VerifyError::TableMismatch { .. })
    ));

    // Tamper D: explicit INTEGER vs TEXT type collision test on dynamic-affinity column.
    let typed_src = data.join("typed_src.db");
    let typed_dst = out.join("typed_dst.db");
    {
        let c = Connection::open(&typed_src).expect("typed_src");
        c.execute_batch(
            "CREATE TABLE vals(id INT PRIMARY KEY, v); INSERT INTO vals VALUES (1, 1);",
        )
        .expect("seed int");
    }
    {
        let c = DirectSqliteOpener
            .open(
                &typed_dst,
                rw | OpenFlags::SQLITE_OPEN_CREATE,
                DbKey::Cipher(&db_key),
            )
            .expect("typed_dst");
        c.execute_batch(
            "CREATE TABLE vals(id INT PRIMARY KEY, v); INSERT INTO vals VALUES (1, '1');",
        )
        .expect("seed text");
    }
    assert!(
        matches!(
            verify_database(
                &typed_src,
                DbKey::Plain,
                &typed_dst,
                DbKey::Cipher(&db_key),
                DbStoreKind::LegacySync,
                &DirectSqliteOpener,
            ),
            Err(VerifyError::TableMismatch { .. })
        ),
        "type-tagged digest MUST distinguish INTEGER 1 from TEXT '1'"
    );
}

#[test]
fn refuses_destination_aliasing_source_and_existing_destination() {
    let (_dir, root) = canonical_tempdir();
    let data = root.join("data");
    let out = root.join("out");
    let staging = root.join("staging");
    std::fs::create_dir_all(&data).expect("data");
    std::fs::create_dir_all(&out).expect("out");

    let (vault, _, _, _, _) = make_vault(&root.join("vault"));
    let db_key = vault.database_key().expect("key");

    let src = seed_keeper_db(&data);
    let src_hash_before = sha256_file(&src);

    // 1. Exact path alias `dst == src` refused.
    let err_same = copy_database(
        "keeper.db",
        &src,
        DbKey::Plain,
        &src,
        DbKey::Cipher(&db_key),
        &staging,
        &DirectSqliteOpener,
    )
    .expect_err("same path must fail");
    assert!(matches!(
        err_same,
        DbCopyError::DestinationAliasesSource { .. }
    ));
    assert_eq!(sha256_file(&src), src_hash_before);

    // 2. Symlink alias to `src` refused.
    let alias = out.join("alias.db");
    std::os::unix::fs::symlink(&src, &alias).expect("symlink");
    let err_sym = copy_database(
        "keeper.db",
        &src,
        DbKey::Plain,
        &alias,
        DbKey::Cipher(&db_key),
        &staging,
        &DirectSqliteOpener,
    )
    .expect_err("symlink alias must fail");
    assert!(matches!(
        err_sym,
        DbCopyError::DestinationAliasesSource { .. }
    ));
    assert_eq!(sha256_file(&src), src_hash_before);

    // 3. Pre-existing destination file refused without clobbering or deleting it.
    let existing_dst = out.join("existing.db");
    let existing_bytes = b"PRE_EXISTING_DESTINATION_SENTINEL";
    std::fs::write(&existing_dst, existing_bytes).expect("existing dst");
    let err_exists = copy_database(
        "keeper.db",
        &src,
        DbKey::Plain,
        &existing_dst,
        DbKey::Cipher(&db_key),
        &staging,
        &DirectSqliteOpener,
    )
    .expect_err("existing dst must fail");
    assert!(matches!(
        err_exists,
        DbCopyError::DestinationAlreadyExists { .. }
    ));
    assert_eq!(
        std::fs::read(&existing_dst).expect("read existing"),
        existing_bytes
    );
    assert_eq!(sha256_file(&src), src_hash_before);

    // 4. Non-existent `dst == src-wal` (source sidecar family) is refused!
    let src_wal_alias = PathBuf::from(format!("{}-wal", src.display()));
    assert!(
        !src_wal_alias.exists(),
        "closed keeper.db should not have a -wal file"
    );
    let err_wal_alias = copy_database(
        "keeper.db",
        &src,
        DbKey::Plain,
        &src_wal_alias,
        DbKey::Cipher(&db_key),
        &staging,
        &DirectSqliteOpener,
    )
    .expect_err("dst == src-wal must fail");
    assert!(matches!(
        err_wal_alias,
        DbCopyError::DestinationAliasesSource { .. }
    ));
    assert!(!src_wal_alias.exists(), "must never create dst at src-wal");
    assert_eq!(sha256_file(&src), src_hash_before);

    // 5. `verify_database` refuses self-comparison (`staged_src == dst_path`).
    let err_self_verify = verify_database(
        &src,
        DbKey::Plain,
        &src,
        DbKey::Plain,
        DbStoreKind::KeeperRegistry,
        &DirectSqliteOpener,
    )
    .expect_err("self-comparison verify must fail");
    assert!(matches!(
        err_self_verify,
        VerifyError::SourceAliasesDestination { .. }
    ));
}

#[test]
fn verifies_user_table_named_sqlitex_sqlite_sequence_and_readonly_wal_dir() {
    use std::os::unix::fs::PermissionsExt as _;

    let (_dir, root) = canonical_tempdir();
    let data = root.join("data");
    // Include URI-reserved characters (`%`, `?`, `#`, space) in `out` to prove
    // `?immutable=1` percent-encoding works on real paths even in a `0o500` dir!
    let out = root.join("out %? #dir");
    let staging = root.join("staging");
    std::fs::create_dir_all(&data).expect("data");
    std::fs::create_dir_all(&out).expect("out");

    let (vault, _, _, _, _) = make_vault(&root.join("vault"));
    let db_key = vault.database_key().expect("key");

    // Seed a WAL database containing:
    // - a legal user table named `sqliteX` + `AUTOINCREMENT` (`sqlite_sequence`),
    // - a content-owning FTS5 table (`docs_fts`),
    // - an external-content FTS5 table (`ext_fts` with `content='ext_base'`)
    //   including an unindexed empty-body row, AND
    // - a REAL user table literally named `ext_fts_content` that shares an FTS5
    //   shadow suffix (must be copied and verified without data loss!).
    let src = data.join("archive.db");
    {
        let c = Connection::open(&src).expect("open");
        c.pragma_update(None, "journal_mode", "WAL").expect("wal");
        c.execute_batch(
            "CREATE TABLE sqliteX (id INTEGER PRIMARY KEY AUTOINCREMENT, note TEXT DEFAULT 'two  spaces'); \
             INSERT INTO sqliteX(note) VALUES ('keep-me'), ('second'); \
             DELETE FROM sqliteX WHERE id = 2; \
             CREATE VIRTUAL TABLE docs_fts USING fts5(body, tokenize='trigram'); \
             INSERT INTO docs_fts(rowid, body) VALUES (1, 'hello trigram world'); \
             CREATE TABLE ext_base (id INTEGER PRIMARY KEY, title TEXT NOT NULL, body TEXT NOT NULL); \
             INSERT INTO ext_base(id, title, body) VALUES (1, 'alpha', 'searchable content'), (2, '', ''); \
             CREATE VIRTUAL TABLE ext_fts USING fts5(title, body, content='ext_base', content_rowid='id', tokenize='trigram'); \
             INSERT INTO ext_fts(rowid, title, body) VALUES (1, 'alpha', 'searchable content'); \
             CREATE TABLE ext_fts_content (id INTEGER PRIMARY KEY, payload TEXT NOT NULL); \
             INSERT INTO ext_fts_content(id, payload) VALUES (1, 'real-user-table-not-shadow');",
        )
        .expect("seed");
    }

    let dst = out.join("archive.db");
    let copied = copy_database(
        "archive.db",
        &src,
        DbKey::Plain,
        &dst,
        DbKey::Cipher(&db_key),
        &staging,
        &DirectSqliteOpener,
    )
    .expect("copy sqliteX db");

    // Make the destination directory read-only (`0o500`) BEFORE verifying to
    // prove `verify_copied` and `verify_opens_with_key` NEVER touch or create
    // WAL/SHM sidecars in `dst`'s directory!
    std::fs::set_permissions(&out, std::fs::Permissions::from_mode(0o500)).expect("chmod 500");
    let verified = verify_copied(
        &copied,
        DbKey::Plain,
        DbKey::Cipher(&db_key),
        &DirectSqliteOpener,
    )
    .expect("verify on readonly dir");
    verify_opens_with_key(&dst, &db_key, &DirectSqliteOpener)
        .expect("verify_opens_with_key on readonly dir");
    std::fs::set_permissions(&out, std::fs::Permissions::from_mode(0o700)).expect("restore 700");

    assert!(
        verified.table_digests.contains_key("sqliteX"),
        "user table `sqliteX` must be verified, got {:?}",
        verified.table_digests.keys().collect::<Vec<_>>()
    );
    assert_eq!(verified.table_digests["sqliteX"].row_count, 1);
    assert!(
        verified.table_digests.contains_key("ext_fts_content"),
        "real user table `ext_fts_content` beside external-content `ext_fts` must be copied and verified, got {:?}",
        verified.table_digests.keys().collect::<Vec<_>>()
    );
    assert_eq!(verified.table_digests["ext_fts_content"].row_count, 1);

    // Tamper `sqlite_sequence` on the copy -> MUST be caught by verify!
    let rw = OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NOFOLLOW;
    {
        let c = DirectSqliteOpener
            .open(&dst, rw, DbKey::Cipher(&db_key))
            .expect("open rw");
        c.execute(
            "UPDATE sqlite_sequence SET seq = 999 WHERE name = 'sqliteX'",
            [],
        )
        .expect("tamper seq");
    }
    assert!(matches!(
        verify_copied(&copied, DbKey::Plain, DbKey::Cipher(&db_key), &DirectSqliteOpener),
        Err(VerifyError::TableMismatch { ref table, .. }) if table == "sqlite_sequence"
    ));

    // `verify_opens_with_key` MUST refuse a 0-byte file!
    let zero_file = out.join("empty.db");
    std::fs::write(&zero_file, b"").expect("0 byte");
    assert!(matches!(
        verify_opens_with_key(&zero_file, &db_key, &DirectSqliteOpener),
        Err(VerifyError::EncryptionCheckFailed { .. })
    ));

    // Schema comparison preserves whitespace inside SQL string literals!
    let lit_src = data.join("lit_src.db");
    let lit_dst = out.join("lit_dst.db");
    {
        let c = Connection::open(&lit_src).expect("lit_src");
        c.execute_batch("CREATE TABLE t(a TEXT DEFAULT 'a  b');")
            .expect("ddl1");
    }
    {
        let c = DirectSqliteOpener
            .open(
                &lit_dst,
                rw | OpenFlags::SQLITE_OPEN_CREATE,
                DbKey::Cipher(&db_key),
            )
            .expect("lit_dst");
        c.execute_batch("CREATE TABLE t(a TEXT DEFAULT 'a b');")
            .expect("ddl2");
    }
    assert!(
        matches!(
            verify_database(
                &lit_src,
                DbKey::Plain,
                &lit_dst,
                DbKey::Cipher(&db_key),
                DbStoreKind::LegacySync,
                &DirectSqliteOpener,
            ),
            Err(VerifyError::SchemaMismatch { .. })
        ),
        "whitespace difference inside SQL string literal must be detected"
    );
}

#[test]
fn copies_and_verifies_pkless_and_text_pk_tables_with_rowid_gaps_after_sqlcipher_export() {
    let (_dir, root) = canonical_tempdir();
    let data = root.join("data");
    let out = root.join("out");
    let staging = root.join("staging");
    std::fs::create_dir_all(&data).expect("data");

    let (vault, _, _, _, _) = make_vault(&root.join("vault"));
    let db_key = vault.database_key().expect("key");

    // Seed a non-FTS5 database (`sync.db`, exported via `sqlcipher_export`, which
    // renumbers implicit `_rowid_` via `OP_NewRowid`) containing:
    // 1. A PK-less, index-less table with duplicate rows and a deleted middle row
    //    leaving implicit `_rowid_` values `[1, 3, 4]`.
    // 2. A `TEXT PRIMARY KEY` table with a deleted middle row leaving implicit
    //    `_rowid_` values `[1, 3]`.
    let src = data.join("sync.db");
    {
        let c = Connection::open(&src).expect("open sync.db");
        c.execute_batch(
            "CREATE TABLE notes(tag TEXT, body TEXT); \
             INSERT INTO notes VALUES ('a', 'first'), ('b', 'deleted'), ('c', 'third'), ('a', 'first'); \
             DELETE FROM notes WHERE tag = 'b'; \
             CREATE TABLE kv(k TEXT PRIMARY KEY, v TEXT); \
             INSERT INTO kv VALUES ('k1', 'v1'), ('k2', 'deleted'), ('k3', 'v3'); \
             DELETE FROM kv WHERE k = 'k2';",
        )
        .expect("seed rowid-gap tables");
        let src_rowids: Vec<i64> = c
            .prepare("SELECT _rowid_ FROM notes ORDER BY _rowid_ ASC")
            .expect("prep")
            .query_map([], |r| r.get(0))
            .expect("query")
            .map(|r| r.expect("rowid"))
            .collect();
        assert_eq!(src_rowids, vec![1, 3, 4], "expected source _rowid_ gap");
    }

    let dst = out.join("sync.db");
    let copied = copy_database(
        "sync.db",
        &src,
        DbKey::Plain,
        &dst,
        DbKey::Cipher(&db_key),
        &staging,
        &DirectSqliteOpener,
    )
    .expect("copy sync.db with rowid gaps");

    let verified = verify_copied(
        &copied,
        DbKey::Plain,
        DbKey::Cipher(&db_key),
        &DirectSqliteOpener,
    )
    .expect("verify sync.db must succeed despite OP_NewRowid renumbering");
    assert_eq!(verified.table_digests["notes"].row_count, 3);
    assert_eq!(verified.table_digests["kv"].row_count, 2);

    // Tampering a single cell in the PK-less table MUST still be detected!
    let rw = OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NOFOLLOW;
    {
        let c = DirectSqliteOpener
            .open(&dst, rw, DbKey::Cipher(&db_key))
            .expect("open rw");
        c.execute("UPDATE notes SET body = 'TAMPERED' WHERE tag = 'c'", [])
            .expect("tamper cell");
    }
    assert!(
        matches!(
            verify_copied(
                &copied,
                DbKey::Plain,
                DbKey::Cipher(&db_key),
                &DirectSqliteOpener
            ),
            Err(VerifyError::TableMismatch { ref table, .. }) if table == "notes"
        ),
        "single-cell tamper in PK-less table must be caught"
    );
}
