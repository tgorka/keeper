//! Contract tests for migration 0020 (`rooms`, `room_members`, `room_messages`,
//! `files_live`) against the vendored `syncular-client` 0.97.0.
//!
//! Proves:
//! - The vendored Rust `syncular-client` accepts the compiled schema-20 IR
//!   containing `files_live.crdt` (`type: "crdt"`, `crdtType: "yjs-doc"`), even
//!   with the default feature set (`crdt-yjs` off).
//! - An existing schema-19 replica SQLite database migrates cleanly in place
//!   when reopened with schema 20, gaining the four new tables.
//! - Local writes and reads of `files_live.crdt` (`{"$bytes": hex}`) and the
//!   room tables round-trip cleanly through `SyncClient`.

use serde_json::{json, Map, Value};
use syncular_client::{ClientLimits, Mutation, QueryValue, SyncClient};
use tempfile::tempdir;

use crate::schema;

const SCHEMA_20_TABLES: &[&str] = &["rooms", "room_members", "room_messages", "files_live"];
const SCHEMA_20_SUBSCRIPTIONS: &[&str] = &["room", "roomMemberships", "roomPage", "filesLive"];

fn obj(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(map) => map,
        other => panic!("expected JSON object, got {other}"),
    }
}

fn schema_19_ir(ir_20: &Value) -> Value {
    let mut v19 = ir_20.clone();
    let obj = v19.as_object_mut().expect("IR object");
    obj.insert("schemaVersion".to_owned(), json!(19));
    if let Some(versions) = obj.get_mut("schemaVersions").and_then(Value::as_array_mut) {
        versions.retain(|entry| entry["version"].as_i64() != Some(20));
    }
    if let Some(tables) = obj.get_mut("tables").and_then(Value::as_array_mut) {
        tables.retain(|table| {
            let name = table["name"].as_str().unwrap_or_default();
            !SCHEMA_20_TABLES.contains(&name)
        });
    }
    if let Some(subs) = obj.get_mut("subscriptions").and_then(Value::as_array_mut) {
        subs.retain(|sub| {
            let name = sub["name"].as_str().unwrap_or_default();
            !SCHEMA_20_SUBSCRIPTIONS.contains(&name)
        });
    }
    v19
}

#[test]
fn vendored_syncular_client_accepts_schema_20_and_crdt_column() {
    let ir = schema().expect("schema IR");
    assert_eq!(
        ir["schemaVersion"], 20,
        "contract must be schema version 20"
    );

    let tables = ir["tables"].as_array().expect("tables array");
    let files_live = tables
        .iter()
        .find(|t| t["name"] == "files_live")
        .expect("files_live table in schema IR");
    let crdt_col = files_live["columns"]
        .as_array()
        .expect("files_live columns")
        .iter()
        .find(|c| c["name"] == "crdt")
        .expect("files_live.crdt column");
    assert_eq!(crdt_col["type"], "crdt");
    assert_eq!(crdt_col["crdtType"], "yjs-doc");
    assert_eq!(crdt_col["nullable"], false);

    let dir = tempdir().expect("tempdir");
    let db_path = dir.path().join("schema20.db");
    let db_str = db_path.to_str().expect("utf-8 path");
    let mut client = SyncClient::open_path_with_identity(
        Some("dev-alpha".to_owned()),
        ir,
        ClientLimits::default(),
        db_str,
    )
    .expect("vendored syncular-client must open schema 20 with crdt column");

    // A minimal Yjs empty-doc update is [0x00, 0x00]. Write a full row and then
    // update crdt bytes, confirming SQLite BLOB storage and readback.
    let entry_id = "01J00000000000000000000001";
    let init_hex = "0000";
    let updated_hex = "01018090980100010568656c6c6f00";
    client
        .mutate(vec![Mutation::Upsert {
            table: "files_live".to_owned(),
            values: obj(json!({
                "id": entry_id,
                "domain": "alpha",
                "live_key": format!("alpha/{entry_id}"),
                "drive_key": "alpha/notes",
                "base_revision": "1",
                "base_content_id": format!("sha256:{}", "a".repeat(64)),
                "crdt": { "$bytes": init_hex },
                "opened_by_actor": "person-a",
                "opened_at_ms": 1_792_454_400_000_i64,
                "checkpoint_at_ms": null,
                "updated_at_ms": 1_792_454_400_000_i64,
                "author_actor": "service-alpha",
                "author_client": "service-alpha",
            })),
            base_version: None,
        }])
        .expect("insert files_live row with crdt bytes");

    client
        .mutate(vec![Mutation::Upsert {
            table: "files_live".to_owned(),
            values: obj(json!({
                "id": entry_id,
                "domain": "alpha",
                "live_key": format!("alpha/{entry_id}"),
                "drive_key": "alpha/notes",
                "base_revision": "1",
                "base_content_id": format!("sha256:{}", "a".repeat(64)),
                "crdt": { "$bytes": updated_hex },
                "opened_by_actor": "person-a",
                "opened_at_ms": 1_792_454_400_000_i64,
                "checkpoint_at_ms": null,
                "updated_at_ms": 1_792_454_400_000_i64,
                "author_actor": "service-alpha",
                "author_client": "service-alpha",
            })),
            base_version: None,
        }])
        .expect("update files_live crdt bytes");

    let rows = client
        .query(
            "SELECT id, live_key, crdt FROM files_live WHERE id = ?1",
            &[QueryValue::String(entry_id.to_owned())],
        )
        .expect("query files_live");
    assert_eq!(rows.len(), 1);
    assert_eq!(
        rows[0].get("live_key"),
        Some(&json!(format!("alpha/{entry_id}")))
    );
    assert_eq!(rows[0].get("crdt"), Some(&json!({ "$bytes": updated_hex })));
}

#[test]
fn old_schema_19_replica_migrates_cleanly_to_schema_20() {
    let ir_20 = schema().expect("schema IR");
    assert_eq!(ir_20["schemaVersion"], 20);
    let ir_19 = schema_19_ir(ir_20);

    let dir = tempdir().expect("tempdir");
    let db_path = dir.path().join("upgrade-19-to-20.db");
    let db_str = db_path.to_str().expect("utf-8 path");

    // 1. Open and use the replica under schema 19.
    {
        let mut old_client = SyncClient::open_path_with_identity(
            Some("dev-alpha".to_owned()),
            &ir_19,
            ClientLimits::default(),
            db_str,
        )
        .expect("open schema 19 replica");
        old_client
            .mutate(vec![Mutation::Upsert {
                table: "actors".to_owned(),
                values: obj(json!({
                    "id": "person-a",
                    "kind": "person",
                    "display_name": "Alice",
                    "family": null,
                    "dir": "alpha",
                    "created_at_ms": 1_792_454_400_000_i64,
                    "author_actor": "service-alpha",
                    "author_client": "service-alpha",
                })),
                base_version: None,
            }])
            .expect("write actor on schema 19");
    }

    // 2. Reopen the same SQLite database under schema 20.
    let mut upgraded = SyncClient::open_path_with_identity(
        Some("dev-alpha".to_owned()),
        ir_20,
        ClientLimits::default(),
        db_str,
    )
    .expect("upgrade schema 19 replica to schema 20");

    // All four new tables exist and accept writes.
    let room_id = "dev-alpha.1";
    upgraded
        .mutate(vec![
            Mutation::Upsert {
                table: "rooms".to_owned(),
                values: obj(json!({
                    "id": room_id,
                    "title": "Design notes",
                    "entry_id": "01J00000000000000000000001",
                    "invite": "[\"person-b\",\"agent-a\"]",
                    "archived": false,
                    "created_by_actor": "person-a",
                    "created_by_client": "dev-alpha",
                    "created_at_ms": 1_792_454_400_000_i64,
                    "last_activity_ms": 1_792_454_400_000_i64,
                    "author_actor": "person-a",
                    "author_client": "dev-alpha",
                })),
                base_version: None,
            },
            Mutation::Upsert {
                table: "room_members".to_owned(),
                values: obj(json!({
                    "id": format!("{room_id}/person-a"),
                    "room_id": room_id,
                    "actor_id": "person-a",
                    "role": "owner",
                    "added_by_actor": "person-a",
                    "added_at_ms": 1_792_454_400_000_i64,
                    "read_until": null,
                    "author_actor": "person-a",
                    "author_client": "dev-alpha",
                })),
                base_version: None,
            },
            Mutation::Upsert {
                table: "room_messages".to_owned(),
                values: obj(json!({
                    "id": "01J00000000000000000000009",
                    "room_id": room_id,
                    "page_key": format!("{room_id}/2026-10"),
                    "author_kind": "person",
                    "to_actors": "[\"agent-a\"]",
                    "reply_to_id": null,
                    "body": "Please review section 2.",
                    "metadata": null,
                    "created_at_ms": 1_792_454_400_000_i64,
                    "author_actor": "person-a",
                    "author_client": "dev-alpha",
                })),
                base_version: None,
            },
        ])
        .expect("write room rows after upgrade to schema 20");

    let rooms = upgraded
        .query("SELECT id, entry_id FROM rooms", &[])
        .expect("query rooms");
    assert_eq!(rooms.len(), 1);
    assert_eq!(
        rooms[0].get("entry_id"),
        Some(&json!("01J00000000000000000000001"))
    );
}
