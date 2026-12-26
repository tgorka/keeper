use keeper_keyed::{begin, refusal, Standing, Why};
use rusqlite::Connection;

use crate::support::{files, fill, holds, rows, table, Home, MARK};

/// The same steps before this crate is asked for anything and after it was told
/// "never": the same bytes.
#[test]
fn never_protected_leaves_every_byte_as_it_was() {
    let home = Home::new();
    let write = |name: &str| {
        let path = home.data.join(name);
        let db = Connection::open(&path).expect("opens");
        db.pragma_update(None, "journal_mode", "WAL").expect("WAL");
        table(&db, 200);
        let log = std::fs::read(home.data.join(format!("{name}-wal"))).expect("a log");
        drop(db);
        (std::fs::read(&path).expect("reads"), log)
    };
    let (before, log_before) = write("before.db");
    begin().expect("begun").never_protected().expect("told");
    let (after, log_after) = write("after.db");
    assert!(before == after, "the file differs");
    assert!(before.starts_with(b"SQLite format 3\0") && holds(&before, MARK));
    // A log's header has a random salt, and its sums follow from it.
    assert_eq!(log_before.len(), log_after.len());
    assert!(holds(&log_after, MARK));
}

/// SQLite's own files for what it sorts are allowed again.
#[test]
fn never_protected_lets_sqlite_sort_on_the_disk() {
    let home = Home::new();
    begin().expect("begun").never_protected().expect("told");
    let db = Connection::open(home.data.join("a.db")).expect("opens");
    db.pragma_update(None, "temp_store", "FILE").expect("FILE");
    table(&db, 3_000);
    db.execute_batch("PRAGMA temp.cache_size = 1; CREATE TEMP TABLE x AS SELECT * FROM t")
        .expect("a temporary table");
}

#[test]
fn nothing_opens_before_the_program_has_told() {
    let home = Home::new();
    let untold = begin().expect("begun");
    for path in [home.data.join("keeper.db"), home.outside.join("a.db")] {
        let error = Connection::open(&path).expect_err("refused");
        assert_eq!(refusal(&error), Some(Why::Untold));
    }
    assert!(files(&home.data).is_empty() && files(&home.outside).is_empty());
    // In memory too: it would keep a file layer that is taken away again.
    let error = Connection::open_in_memory().expect_err("refused");
    assert_eq!(refusal(&error), Some(Why::Untold));
    untold.never_protected().expect("told");
    fill(&home.data.join("keeper.db"), 1);
}

#[test]
fn a_program_tells_once() {
    let first = begin().expect("begun");
    assert!(begin().is_err());
    first.never_protected().expect("told");
    assert!(begin().is_err());
}

#[test]
fn a_clear_no_alone_is_never_protected() {
    let home = Home::new();
    fill(&home.data.join("keeper.db"), 3);
    // SQLite makes a file and fills it later: no sign of anything.
    std::fs::write(home.data.join("wire/state.db"), b"").expect("empty");
    let told = begin().expect("begun").without_a_key(&[
        home.device(),
        keeper_keyed::Device::new(home.outside.join("not there"), &["keeper.db"]),
    ]);
    assert_eq!(told.expect("told"), Standing::Nothing);
    assert!(!keeper_keyed::is_protected());
    let db = Connection::open(home.data.join("keeper.db")).expect("opens");
    assert_eq!(rows(&db).expect("reads"), 3);
}

fn without_a_key_is_locked(home: &Home, expected: Standing) {
    let before = files(&home.data);
    let told = begin().expect("begun").without_a_key(&[home.device()]);
    assert_eq!(told.expect("told"), expected);
    assert!(keeper_keyed::is_protected());
    for name in ["keeper.db", "archive.db"] {
        let error = Connection::open(home.data.join(name)).expect_err("refused");
        assert_eq!(refusal(&error), Some(Why::Locked));
    }
    assert!(before == files(&home.data), "something changed");
    fill(&home.outside.join("a.db"), 1);
}

/// A core database too short to be one says nothing of protection. SQLite has
/// its own words for it, as it has today.
#[test]
fn a_core_database_of_a_few_bytes_locks_nobody() {
    let home = Home::new();
    std::fs::write(home.data.join("keeper.db"), b"not much").expect("written");
    let told = begin().expect("begun").without_a_key(&[home.device()]);
    assert_eq!(told.expect("told"), Standing::Nothing);
}

#[test]
fn the_latch_alone_locks_a_program_without_a_vault() {
    let home = Home::new();
    fill(&home.data.join("keeper.db"), 3);
    std::fs::create_dir(home.data.join("protection")).expect("a folder");
    std::fs::write(home.data.join("protection/latch"), b"").expect("a latch");
    without_a_key_is_locked(&home, Standing::Something);
}

#[test]
fn a_closed_core_database_locks_a_program_without_a_vault() {
    let home = Home::new();
    fill(&home.data.join("keeper.db"), 3);
    std::fs::write(home.data.join("wire/state.db"), [0x5a; 4096]).expect("closed");
    without_a_key_is_locked(&home, Standing::Something);
}

#[cfg(unix)]
#[test]
fn a_folder_that_does_not_say_locks_a_program_without_a_vault() {
    use std::os::unix::fs::PermissionsExt as _;
    let home = Home::new();
    let folder = home.data.join("protection");
    std::fs::create_dir(&folder).expect("a folder");
    let mode = |mode| std::fs::set_permissions(&folder, std::fs::Permissions::from_mode(mode));
    mode(0).expect("shut");
    assert!(
        std::fs::read_dir(&folder).is_err(),
        "run this as another user than root"
    );
    let told = begin().expect("begun").without_a_key(&[home.device()]);
    mode(0o700).expect("open again");
    assert_eq!(told.expect("told"), Standing::Unknown);
    let error = Connection::open(home.data.join("archive.db")).expect_err("refused");
    assert_eq!(refusal(&error), Some(Why::Locked));
}
