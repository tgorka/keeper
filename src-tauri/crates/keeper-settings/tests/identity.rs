use std::fs;

use keeper_settings::identity::{device_id, IDENTITY_FILE};
use rusqlite::Connection;

const LEGACY_ID: &str = "01JD3Q8Z5X0000000000000009";

fn create_sync_db(dir: &std::path::Path, id: Option<&str>) {
    let conn = Connection::open(dir.join("sync.db")).expect("open sync.db");
    conn.execute(
        "CREATE TABLE device (singleton INTEGER PRIMARY KEY CHECK (singleton = 0), id TEXT NOT NULL, label TEXT NOT NULL)",
        [],
    )
    .expect("create device table");
    if let Some(id) = id {
        conn.execute(
            "INSERT INTO device (singleton, id, label) VALUES (0, ?1, 'macbook')",
            [id],
        )
        .expect("insert device row");
    }
}

#[test]
fn adopts_legacy_sync_db_id_once_and_keeps_it_after_db_changes_or_removal() {
    let dir = tempfile::tempdir().expect("tempdir");
    create_sync_db(dir.path(), Some(LEGACY_ID));

    let first = device_id(dir.path()).expect("adopt from sync.db");
    assert_eq!(first, LEGACY_ID);
    assert_eq!(
        fs::read_to_string(dir.path().join(IDENTITY_FILE))
            .expect("identity file")
            .trim(),
        LEGACY_ID
    );

    // Mutating the sync.db row must not change the identity.
    let conn = Connection::open(dir.path().join("sync.db")).expect("reopen");
    conn.execute(
        "UPDATE device SET id = '01JD3Q8Z5X0000000000000099' WHERE singleton = 0",
        [],
    )
    .expect("update device row");
    drop(conn);
    assert_eq!(device_id(dir.path()).expect("read after update"), LEGACY_ID);

    // Removing sync.db altogether must still return the saved id.
    fs::remove_file(dir.path().join("sync.db")).expect("remove sync.db");
    assert_eq!(device_id(dir.path()).expect("read after delete"), LEGACY_ID);
}

#[test]
fn mints_ulid_once_when_sync_db_absent_or_missing_table_or_row() {
    // Absent sync.db
    let absent = tempfile::tempdir().expect("tempdir");
    let id_a = device_id(absent.path()).expect("mint absent");
    assert_eq!(id_a.len(), 26);
    assert_eq!(device_id(absent.path()).expect("repeat absent"), id_a);

    // sync.db with no device table
    let no_table = tempfile::tempdir().expect("tempdir");
    let conn = Connection::open(no_table.path().join("sync.db")).expect("open");
    conn.execute("CREATE TABLE other (x INTEGER)", [])
        .expect("create other");
    drop(conn);
    let id_b = device_id(no_table.path()).expect("mint no table");
    assert_eq!(id_b.len(), 26);
    assert_eq!(device_id(no_table.path()).expect("repeat no table"), id_b);

    // sync.db with empty device table
    let no_row = tempfile::tempdir().expect("tempdir");
    create_sync_db(no_row.path(), None);
    let id_c = device_id(no_row.path()).expect("mint no row");
    assert_eq!(id_c.len(), 26);
    assert_eq!(device_id(no_row.path()).expect("repeat no row"), id_c);
}

#[test]
fn reading_sync_db_is_strictly_read_only() {
    let dir = tempfile::tempdir().expect("tempdir");
    create_sync_db(dir.path(), Some(LEGACY_ID));

    let db_path = dir.path().join("sync.db");
    let before = fs::read(&db_path).expect("read bytes before");

    let adopted = device_id(dir.path()).expect("adopt");
    assert_eq!(adopted, LEGACY_ID);

    let after = fs::read(&db_path).expect("read bytes after");
    assert_eq!(before, after, "sync.db bytes must not change");
}
