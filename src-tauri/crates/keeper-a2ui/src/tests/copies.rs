//! The copy left beside `a2ui.db` before its schema is stepped (D-125), against real
//! files: the way back with it, what lies in the log yet, no step without one, and how
//! long it stays.

use std::path::{Path, PathBuf};

use keeper_a2ui_api::op::{
    KeptListInput, KeptRemoveInput, StateGetInput, SurfaceInput, SurfaceUpsertInput,
};
use rusqlite::Connection;
use serde_json::{json, Value};

use super::{object, open, upsert, ManualClock, T0};
use crate::{Caller, Store};

const DAY: u64 = 24 * 60 * 60 * 1000;

fn file(dir: &Path, name: &str) -> PathBuf {
    dir.join("a2ui").join(name)
}

fn draw(store: &Store, id: &str, title: &str) {
    let input = SurfaceUpsertInput {
        state: Some(object(json!({"title": title}))),
        ..upsert(id)
    };
    store.surface_upsert(Caller::Agent, input).expect("drawn");
}

fn title(store: &Store, id: &str) -> Value {
    let input = StateGetInput {
        surface_id: id.to_owned(),
        owner_token: None,
        path: Some("/state/title".to_owned()),
    };
    store.state_get(Caller::Person, input).expect("live").value
}

fn kept(store: &Store) -> Vec<String> {
    let list = store.kept_list(&KeptListInput::default()).expect("a list");
    list.kept.into_iter().map(|kept| kept.kept_id).collect()
}

/// A data directory a keeper of schema 7 left: `orders` stands there, and `birds` was
/// dismissed and kept.
fn of_schema_7(clock: &std::sync::Arc<ManualClock>) -> tempfile::TempDir {
    of_schema(7, clock)
}

fn of_schema(version: usize, clock: &std::sync::Arc<ManualClock>) -> tempfile::TempDir {
    let dir = tempfile::tempdir().expect("dir");
    let store = open(dir.path(), clock);
    draw(&store, "orders", "Three orders");
    draw(&store, "birds", "Two egrets");
    let birds = SurfaceInput {
        surface_id: "birds".to_owned(),
        owner_token: None,
    };
    store
        .surface_delete(Caller::Person, birds)
        .expect("dismissed");
    drop(store);
    crate::sqlite::back_to(version, dir.path());
    dir
}

fn schema(path: &Path) -> i64 {
    Connection::open(path)
        .and_then(|conn| conn.query_row("PRAGMA user_version", [], |r| r.get(0)))
        .expect("a schema version")
}

#[test]
fn a_step_leaves_a_copy_that_is_the_way_back() {
    // A copy is made by the device's own clock, and `birds` is no old state by it.
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("a clock");
    let clock = ManualClock::at(u64::try_from(now.as_millis()).expect("ms"));
    let dir = of_schema_7(&clock);
    let (db, copy) = (file(dir.path(), "a2ui.db"), file(dir.path(), "a2ui.db.v7"));
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let own = std::fs::Permissions::from_mode(0o600);
        std::fs::set_permissions(&db, own).expect("the person's alone");
    }
    let store = open(dir.path(), &clock);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = std::fs::metadata(&copy)
            .expect("a copy")
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }
    assert_eq!(schema(&copy), 7);
    assert!(schema(&db) > 7);
    assert!(!file(dir.path(), "a2ui.db.v7.part").exists());
    draw(&store, "orders_2", "Drawn after the step");
    drop(store);

    // The way back: no keeper runs, and the copy takes the file's place.
    for name in ["a2ui.db", "a2ui.db-wal", "a2ui.db-shm"] {
        let _ = std::fs::remove_file(file(dir.path(), name));
    }
    std::fs::rename(&copy, &db).expect("put back");
    assert_eq!(schema(&db), 7);
    // A later keeper takes it from there again, with another copy.
    let store = open(dir.path(), &clock);
    assert_eq!(title(&store, "orders"), json!("Three orders"));
    assert_eq!(kept(&store).len(), 1);
    assert_eq!(schema(&copy), 7);
}

#[test]
fn a_new_store_and_one_that_needs_no_step_leave_none() {
    let clock = ManualClock::at(T0);
    let dir = tempfile::tempdir().expect("dir");
    for _ in 0..2 {
        drop(open(dir.path(), &clock));
    }
    let names: Vec<String> = std::fs::read_dir(dir.path().join("a2ui"))
        .expect("the folder")
        .map(|entry| {
            let name = entry.expect("an entry").file_name();
            name.to_string_lossy().into_owned()
        })
        .collect();
    assert!(
        names.iter().all(|name| !name.contains(".db.v")),
        "{names:?}"
    );
}

/// Each step has its own copy, and one that is there of an earlier step is let be. The
/// text typed and not sent is in the store and in no copy.
#[test]
fn the_step_from_schema_8_leaves_its_own_copy_without_typed_text() {
    let clock = ManualClock::at(T0);
    let dir = of_schema(8, &clock);
    let earlier = file(dir.path(), "a2ui.db.v7");
    std::fs::write(&earlier, b"of the step before").expect("a file");
    let db = Connection::open(file(dir.path(), "a2ui.db")).expect("conn");
    db.execute(
        "INSERT INTO typed (surface_id, owner_server, owner_person, typed, bytes, updated_at_ms) \
         SELECT surface_id, 's', 'p', '{\"/draft/a\":\"typed by hand\"}', 28, 1 FROM surface \
         WHERE surface_id = 'orders'",
        [],
    )
    .expect("typed");
    drop(db);
    let typed = |name: &str| -> i64 {
        Connection::open(file(dir.path(), name))
            .and_then(|conn| conn.query_row("SELECT COUNT(*) FROM typed", [], |r| r.get(0)))
            .expect("rows")
    };

    let store = open(dir.path(), &clock);
    assert_eq!(schema(&file(dir.path(), "a2ui.db.v8")), 8);
    assert_eq!(typed("a2ui.db.v8"), 0);
    assert_eq!(typed("a2ui.db"), 1);
    assert_eq!(title(&store, "orders"), json!("Three orders"));
    assert_eq!(
        std::fs::read(&earlier).expect("there yet"),
        b"of the step before"
    );
}

/// Story 3.3 walk (step 7): stepping schema 8 -> 9 leaves `a2ui.db.v8` without typed
/// text or v9 columns, and putting `a2ui.db.v8` back while no keeper runs restores
/// schema 8 cleanly without post-upgrade panels, ready to step cleanly again.
#[test]
fn the_step_from_schema_8_to_9_can_be_rolled_back_with_its_copy() {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .expect("a clock");
    let clock = ManualClock::at(u64::try_from(now.as_millis()).expect("ms"));
    let dir = of_schema(8, &clock);
    let (db, copy) = (file(dir.path(), "a2ui.db"), file(dir.path(), "a2ui.db.v8"));
    let conn = Connection::open(&db).expect("conn");
    conn.execute(
        "INSERT INTO typed (surface_id, owner_server, owner_person, typed, bytes, updated_at_ms) \
         SELECT surface_id, 'https://hq.example', 'reader_a', '{\"/draft/a\":\"typed by hand\"}', 28, 1 \
         FROM surface WHERE surface_id = 'orders'",
        [],
    )
    .expect("typed");
    drop(conn);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&db, std::fs::Permissions::from_mode(0o600)).expect("0o600");
    }

    let has_column = |path: &Path, table: &str, col: &str| -> bool {
        let conn = Connection::open(path).expect("conn");
        let mut stmt = conn
            .prepare(&format!("PRAGMA table_info({table})"))
            .expect("pragma");
        let names: Vec<String> = stmt
            .query_map([], |row| row.get(1))
            .expect("rows")
            .map(|r| r.expect("name"))
            .collect();
        names.iter().any(|name| name == col)
    };
    let typed_count = |path: &Path| -> i64 {
        Connection::open(path)
            .and_then(|conn| conn.query_row("SELECT COUNT(*) FROM typed", [], |r| r.get(0)))
            .expect("typed count")
    };

    // Upgrade 8 -> 9.
    let store = open(dir.path(), &clock);
    assert_eq!(schema(&copy), 8);
    assert!(schema(&db) >= 9);
    assert!(!file(dir.path(), "a2ui.db.v8.part").exists());
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = std::fs::metadata(&copy).expect("copy").permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }
    assert!(!has_column(&copy, "surface", "origin"));
    assert!(!has_column(&copy, "surface", "saved_origin"));
    assert!(has_column(&db, "surface", "origin"));
    assert!(has_column(&db, "surface", "saved_origin"));
    assert_eq!(typed_count(&copy), 0);
    assert_eq!(typed_count(&db), 1);

    // Draw something after the upgrade, then stop.
    draw(&store, "after_step", "Drawn at schema 9");
    assert_eq!(title(&store, "after_step"), json!("Drawn at schema 9"));
    drop(store);

    // Way back while no keeper runs: remove v9 db + WAL/SHM and put `a2ui.db.v8` back.
    for name in ["a2ui.db", "a2ui.db-wal", "a2ui.db-shm"] {
        let _ = std::fs::remove_file(file(dir.path(), name));
    }
    std::fs::rename(&copy, &db).expect("put v8 back");
    assert_eq!(schema(&db), 8);
    assert!(!has_column(&db, "surface", "origin"));
    assert!(!has_column(&db, "surface", "saved_origin"));
    assert_eq!(typed_count(&db), 0);

    // Reopen on the newer keeper: steps cleanly again, keeps pre-step panels, drops post-step.
    let store = open(dir.path(), &clock);
    assert_eq!(schema(&copy), 8);
    assert!(schema(&db) >= 9);
    assert_eq!(title(&store, "orders"), json!("Three orders"));
    assert_eq!(kept(&store).len(), 1);
    let gone = store.state_get(
        Caller::Person,
        StateGetInput {
            surface_id: "after_step".to_owned(),
            owner_token: None,
            path: None,
        },
    );
    assert!(gone.is_err(), "panel drawn after v8->v9 must be absent");
}

/// A keeper that was killed leaves its last changes in the log alone.
#[test]
fn what_lies_in_the_log_yet_is_in_the_copy() {
    let clock = ManualClock::at(T0);
    let dir = of_schema_7(&clock);
    let killed = tempfile::tempdir().expect("dir");
    std::fs::create_dir(killed.path().join("a2ui")).expect("the folder");
    let conn = Connection::open(file(dir.path(), "a2ui.db")).expect("conn");
    conn.execute_batch(
        "PRAGMA journal_mode = WAL; PRAGMA wal_autocheckpoint = 0; \
         UPDATE surface SET title = 'Renamed last';",
    )
    .expect("a change");
    for name in ["a2ui.db", "a2ui.db-wal"] {
        std::fs::copy(file(dir.path(), name), file(killed.path(), name)).expect("as it lay");
    }
    let bare = std::fs::read(file(killed.path(), "a2ui.db")).expect("the file");
    let last = b"Renamed last";
    assert!(
        !bare.windows(last.len()).any(|at| at == last),
        "it is in the log alone"
    );

    drop(open(killed.path(), &clock));
    let copy = Connection::open(file(killed.path(), "a2ui.db.v7")).expect("the copy");
    let title: String = copy
        .query_row("SELECT title FROM surface", [], |r| r.get(0))
        .expect("a title");
    assert_eq!(title, "Renamed last");
}

/// A damaged store opened until now, whatever of the kept states was gone.
#[test]
fn a_store_that_lacks_the_kept_states_is_stepped_all_the_same() {
    let clock = ManualClock::at(T0);
    let dir = of_schema_7(&clock);
    Connection::open(file(dir.path(), "a2ui.db"))
        .and_then(|conn| conn.execute_batch("PRAGMA foreign_keys = OFF; DROP TABLE kept;"))
        .expect("gone");
    let store = open(dir.path(), &clock);
    assert_eq!(title(&store, "orders"), json!("Three orders"));
    assert_eq!(schema(&file(dir.path(), "a2ui.db.v7")), 7);
}

#[test]
fn without_a_copy_nothing_is_stepped() {
    let clock = ManualClock::at(T0);
    let dir = of_schema_7(&clock);
    // Nothing can be written under the name of the part.
    let part = file(dir.path(), "a2ui.db.v7.part");
    std::fs::create_dir(&part).expect("in the way");
    let refused = Store::open_local(dir.path(), clock.clone()).expect_err("no step");
    assert!(
        refused.to_string().contains("stays at schema version 7"),
        "{refused}"
    );
    assert_eq!(schema(&file(dir.path(), "a2ui.db")), 7);
    assert!(!file(dir.path(), "a2ui.db.v7").exists());

    std::fs::remove_dir(&part).expect("out of the way");
    let store = open(dir.path(), &clock);
    assert_eq!(title(&store, "orders"), json!("Three orders"));
}

#[test]
fn a_copy_stays_fourteen_days_from_the_first_opening_and_while_none_opens() {
    let clock = ManualClock::at(T0);
    let dir = of_schema_7(&clock);
    let (db, copy) = (file(dir.path(), "a2ui.db"), file(dir.path(), "a2ui.db.v7"));
    drop(open(dir.path(), &clock));

    // The store is of a still newer keeper for a while: the copy is all there is to read.
    let as_schema = |version: i64| {
        let conn = Connection::open(&db).expect("conn");
        conn.pragma_update(None, "user_version", version)
            .expect("a version");
    };
    let known = schema(&db);
    as_schema(99);
    for _ in 0..40 {
        clock.advance(DAY);
        assert!(Store::open_local(dir.path(), clock.clone()).is_err());
    }
    assert!(copy.exists(), "nothing opened, so nothing went");
    as_schema(known);

    clock.set(T0);
    let store = open(dir.path(), &clock);
    // One wrong clock is no fourteen days.
    clock.set(T0 + 400 * DAY);
    kept(&store);
    assert!(copy.exists());
    clock.set(T0);
    for day in 1..14 {
        clock.set(T0 + day * DAY);
        kept(&store);
        assert!(copy.exists(), "day {day}");
    }
    clock.set(T0 + 14 * DAY);
    kept(&store);
    assert!(!copy.exists());
}

/// What passed before the step is none of the copy's days.
#[test]
fn a_copy_stays_fourteen_days_where_the_store_was_long_not_opened() {
    let clock = ManualClock::at(T0);
    let dir = of_schema_7(&clock);
    let copy = file(dir.path(), "a2ui.db.v7");
    let step = T0 + 20 * DAY;
    clock.set(step);
    let store = open(dir.path(), &clock);
    for day in 1..14 {
        clock.set(step + day * DAY);
        kept(&store);
        assert!(copy.exists(), "day {day}");
    }
    clock.set(step + 14 * DAY);
    kept(&store);
    assert!(!copy.exists());
}

/// What the person removes may lie in the copy too, and is not said to be gone while it does.
/// A newer store they set aside themselves on the way back is theirs.
#[test]
fn a_copy_goes_with_what_the_person_removes() {
    for whole_panel in [false, true] {
        let clock = ManualClock::at(T0);
        let dir = of_schema_7(&clock);
        let copy = file(dir.path(), "a2ui.db.v7");
        let theirs = file(dir.path(), "a2ui.db.v99");
        std::fs::write(&theirs, b"set aside").expect("a file");
        let store = open(dir.path(), &clock);
        draw(&store, "orders_2", "What an agent draws removes nothing");
        assert!(copy.exists());

        // It cannot be removed at first.
        std::fs::remove_file(&copy).expect("a file");
        std::fs::create_dir(&copy).expect("in its place");
        let list = store.kept_list(&KeptListInput::default()).expect("a list");
        let first = list.kept[0].clone();
        let input = KeptRemoveInput {
            kept_id: (!whole_panel).then(|| first.kept_id.clone()),
            panel_id: whole_panel.then(|| first.panel_id.clone()),
            ..KeptRemoveInput::default()
        };
        let removed = store.kept_remove(&input).expect("removed");
        assert!(removed.erasure_pending);
        std::fs::remove_dir(&copy).expect("out of the way");
        std::fs::write(&copy, b"the copy").expect("the copy again");
        assert!(kept(&store).is_empty());
        assert!(!copy.exists(), "the next look finishes it");
        assert!(theirs.exists());
    }
}
