use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};

use keeper_keyed::{begin, refusal, Core, Failed, Why};
use rusqlite::Connection;

use crate::support::{files, fill, key, rows, table, Home};

#[test]
fn a_wrong_key_is_refused_and_no_byte_changes() {
    let home = Home::new();
    let keyed = home.opened();
    let db = Connection::open(home.data.join("keeper.db")).expect("opens");
    db.pragma_update(None, "journal_mode", "WAL").expect("WAL");
    table(&db, 20);
    let left = files(&home.data);
    drop(db);
    for (path, bytes) in &left {
        std::fs::write(path, bytes).expect("as after a crash");
    }
    keyed.lock();
    for core in [Core::MustBeThere, Core::FirstStart] {
        let error = keyed.unlock(key(2), core).expect_err("refused");
        assert!(matches!(error, Failed::KeyRefused), "{error}");
        let shut = Connection::open(home.data.join("a.db")).expect_err("still locked");
        assert_eq!(refusal(&shut), Some(Why::Locked));
    }
    assert!(left == files(&home.data), "something changed");
    keyed.unlock(key(1), Core::MustBeThere).expect("open");
    let db = Connection::open(home.data.join("keeper.db")).expect("opens");
    assert_eq!(rows(&db).expect("reads"), 23);
}

#[test]
fn a_core_database_of_another_key_is_named() {
    let home = Home::new();
    let keyed = home.opened();
    let state = home.data.join("wire/state.db");
    std::fs::write(&state, [0x5a; 8192]).expect("damaged");
    keyed.lock();
    let error = keyed
        .unlock(key(1), Core::MustBeThere)
        .expect_err("refused");
    assert!(
        matches!(error, Failed::CoreRefused("wire/state.db")),
        "{error}"
    );
}

#[test]
fn a_core_database_that_is_missing_empty_or_plain_is_named() {
    let home = Home::new();
    let keyed = home.opened();
    keyed.lock();
    let state = home.data.join("wire/state.db");
    let refused = |expected: Why| {
        let error = keyed
            .unlock(key(1), Core::MustBeThere)
            .expect_err("refused");
        match error {
            Failed::Core { why, store } => assert_eq!((why, store), (expected, "wire/state.db")),
            other => panic!("{other}"),
        }
    };
    std::fs::remove_file(&state).expect("gone");
    refused(Why::CoreMissing);
    assert!(!state.exists());
    std::fs::write(&state, b"").expect("empty");
    refused(Why::EmptyFile);
    std::fs::write(&state, b"SQLite format 3\0 and more").expect("plain");
    refused(Why::PlainFile);
}

/// SQLite opens an empty file with any key.
#[test]
fn an_empty_core_database_proves_no_key() {
    let home = Home::new();
    let keyed = begin()
        .expect("begun")
        .locked(&home.device())
        .expect("told");
    keyed.unlock(key(1), Core::FirstStart).expect("open");
    drop(Connection::open(home.data.join("keeper.db")).expect("made, never written"));
    keyed.lock();
    let error = keyed.unlock(key(2), Core::FirstStart).expect_err("refused");
    let empty = Why::EmptyFile;
    assert!(
        matches!(error, Failed::Core { why, .. } if why == empty),
        "{error}"
    );
}

#[test]
fn what_is_open_at_the_lock_is_the_callers_to_close() {
    let home = Home::new();
    let keyed = home.opened();
    let db = Connection::open(home.data.join("keeper.db")).expect("opens");
    keyed.lock();
    table(&db, 1);
    assert_eq!(rows(&db).expect("reads"), 4);
    let error = Connection::open(home.data.join("keeper.db")).expect_err("refused");
    assert_eq!(refusal(&error), Some(Why::Locked));
}

/// Threads that open new databases all the while: every opening is whole or
/// refused, no empty file is left, and none succeeds once `lock` returned.
#[test]
fn an_opening_under_way_at_the_lock_ends_whole() {
    let home = Home::new();
    let keyed = home.opened();
    // Odd: `lock` has returned, and nobody unlocks yet.
    let turn = AtomicU32::new(0);
    let stop = AtomicBool::new(false);
    std::thread::scope(|scope| {
        for thread in 0..4 {
            let (data, turn, stop) = (&home.data, &turn, &stop);
            scope.spawn(move || {
                let mut n = 0;
                while !stop.load(Ordering::SeqCst) {
                    n += 1;
                    let before = turn.load(Ordering::SeqCst);
                    let opened = Connection::open(data.join(format!("{thread}-{n}.db")));
                    let after = turn.load(Ordering::SeqCst);
                    match opened {
                        Ok(db) => {
                            let locked = before == after && before % 2 == 1;
                            assert!(!locked, "opened after the lock");
                            table(&db, 1);
                        }
                        Err(error) => assert_eq!(refusal(&error), Some(Why::Locked), "{error}"),
                    }
                }
            });
        }
        for _ in 0..40 {
            std::thread::sleep(std::time::Duration::from_millis(5));
            keyed.lock();
            turn.fetch_add(1, Ordering::SeqCst);
            std::thread::sleep(std::time::Duration::from_millis(2));
            turn.fetch_add(1, Ordering::SeqCst);
            keyed.unlock(key(1), Core::MustBeThere).expect("open");
        }
        stop.store(true, Ordering::SeqCst);
    });
    let files = files(&home.data);
    assert!(files.len() > 40, "{}", files.len());
    for (path, bytes) in files {
        assert!(!bytes.is_empty(), "{path:?} is empty");
    }
}

#[test]
fn an_installation_may_begin_protected() {
    let home = Home::new();
    let keyed = begin()
        .expect("begun")
        .locked(&home.device())
        .expect("told");
    let error = keyed
        .unlock(key(1), Core::MustBeThere)
        .expect_err("nothing there");
    assert!(matches!(
        error,
        Failed::Core {
            why: Why::CoreMissing,
            ..
        }
    ));
    keyed.unlock(key(1), Core::FirstStart).expect("open");
    fill(&home.data.join("keeper.db"), 1);
    fill(&home.data.join("wire/state.db"), 1);
    let error = keyed.unlock(key(1), Core::MustBeThere).expect_err("open");
    assert!(matches!(error, Failed::OpenAlready), "{error}");
}

/// Nothing to prove a key on: any would do.
#[test]
fn without_a_core_database_no_key_is_proven() {
    let home = Home::new();
    let device = keeper_keyed::Device::new(&home.data, &[]);
    let keyed = begin().expect("begun").locked(&device).expect("told");
    for core in [Core::MustBeThere, Core::FirstStart] {
        let error = keyed.unlock(key(1), core).expect_err("refused");
        assert!(matches!(error, Failed::NoCore), "{error}");
    }
}

/// A core database that is a link to a plain one elsewhere opens with any key.
#[cfg(unix)]
#[test]
fn a_core_database_that_leads_elsewhere_proves_no_key() {
    let home = Home::new();
    let elsewhere = home.outside.join("plain.db");
    fill(&elsewhere, 1);
    let keyed = home.opened();
    keyed.lock();
    for path in home.core() {
        std::fs::remove_file(&path).expect("gone");
        std::os::unix::fs::symlink(&elsewhere, &path).expect("a link");
    }
    for core in [Core::MustBeThere, Core::FirstStart] {
        let error = keyed.unlock(key(2), core).expect_err("refused");
        let plain = Why::PlainFile;
        assert!(
            matches!(error, Failed::Core { why, .. } if why == plain),
            "{error}"
        );
    }
}
