//! Ways into the hook and the shim that keeper does not take, and a mistake or
//! another library may.

use keeper_keyed::{begin, refusal, Core, Standing, Why};
use rusqlite::Connection;

use crate::support::{files, fill, key, table, Home};

/// `ATTACH` reaches the shim and never the hook. With `nolock` or `immutable`
/// SQLite asks a file for no lock; one that answers as an empty file would have
/// it delete the log beside the real one, and the last commits with it.
#[test]
fn attaching_a_refused_database_takes_nothing() {
    let home = Home::new();
    let keyed = home.opened();
    let path = home.data.join("a.db");
    let db = Connection::open(&path).expect("opens");
    db.pragma_update(None, "journal_mode", "WAL").expect("WAL");
    table(&db, 50);
    let left = files(&home.data);
    drop(db);
    for (path, bytes) in &left {
        std::fs::write(path, bytes).expect("as after a crash");
    }
    assert!(left.contains_key(&home.data.join("a.db-wal")));
    keyed.lock();
    for flag in ["nolock", "immutable", "psow"] {
        let elsewhere = Connection::open_in_memory().expect("in memory");
        let address = format!("file:{}?{flag}=1", path.display());
        let error = elsewhere
            .execute("ATTACH ?1 AS other", [address])
            .expect_err("refused");
        assert_eq!(refusal(&error), Some(Why::Locked), "{flag}: {error}");
        let read = elsewhere.query_row("SELECT count(*) FROM other.sqlite_master", [], |_| Ok(()));
        assert!(read.is_err(), "{flag}");
        drop(elsewhere);
        assert!(left == files(&home.data), "{flag} changed something");
    }
}

/// A thread that ends may still open a database: another thread-local's `drop`
/// does, when this crate's own are gone.
#[test]
fn a_thread_that_ends_may_open_a_database() {
    struct Last(std::path::PathBuf);
    impl Drop for Last {
        fn drop(&mut self) {
            let opened = Connection::open(&self.0).is_ok();
            std::fs::write(self.0.with_extension("said"), opened.to_string()).expect("said");
        }
    }
    thread_local! {
        static LAST: std::cell::RefCell<Option<Last>> = const { std::cell::RefCell::new(None) };
    }
    let home = Home::new();
    let _keyed = home.opened();
    let (last, first) = (home.data.join("last.db"), home.data.join("first.db"));
    let said = last.with_extension("said");
    std::thread::spawn(move || {
        // What is made first goes last.
        LAST.with_borrow_mut(|place| *place = Some(Last(last)));
        table(&Connection::open(first).expect("opens"), 1);
    })
    .join()
    .expect("the thread ended well");
    assert_eq!(std::fs::read_to_string(said).expect("said"), "true");
}

/// An `ATTACH` leaves the shim's answer without a hook to take it. It must not
/// serve a later opening, and no key may wait with it.
#[cfg(unix)]
#[test]
fn an_answer_nobody_took_opens_nothing_later() {
    let home = Home::new();
    let keyed = home.opened();
    let path = home.data.join("keeper.db");
    let elsewhere = Connection::open_in_memory().expect("in memory");
    let _ = elsewhere.execute("ATTACH ?1 AS other", [path.display().to_string()]);
    drop(elsewhere);
    let began = std::time::Instant::now();
    keyed.lock();
    let took = began.elapsed();
    assert!(took.as_millis() < 1_000, "nobody was opening: {took:?}");
    // Another file layer: the shim is not asked again.
    let address = format!("file:{}?vfs=unix", path.display());
    let error = Connection::open(address).expect_err("refused");
    assert_eq!(refusal(&error), Some(Why::Locked), "{error}");
}

/// An `ATTACH` of a new file meets no hook; its `sqlite3Init` (`xLock`)
/// releases the open reservation immediately, so a lock returns right away
/// without any wall-clock wait.
#[test]
fn a_lock_does_not_wait_for_what_was_attached() {
    let home = Home::new();
    let keyed = home.opened();
    let path = home.data.join("attached.db");
    let elsewhere = Connection::open_in_memory().expect("in memory");
    elsewhere
        .execute("ATTACH ?1 AS other", [path.display().to_string()])
        .expect("nothing sees it");
    let began = std::time::Instant::now();
    keyed.lock();
    let took = began.elapsed();
    assert!(took.as_millis() < 500, "{took:?}");
}

/// B3: an `ATTACH` with `nolock=1` or `immutable=1` skips `sqlite3OsLock`, so
/// creating a new file with either parameter must be refused before reserving a
/// live ticket, and keeping live `nolock=1` / `immutable=1` attachments to an
/// existing encrypted database must succeed and never block `keyed.lock()`.
#[test]
fn a_nolock_attachment_never_hangs_lock() {
    let home = Home::new();
    let keyed = home.opened();
    let keeper_db = home.data.join("keeper.db");

    // Seed `keeper.db` so we can verify real reads through the live attachments.
    {
        let db = Connection::open(&keeper_db).expect("open keeper.db");
        db.execute_batch("CREATE TABLE probe (v INTEGER); INSERT INTO probe VALUES (99);")
            .expect("seed keeper.db");
    }

    let keyed_conn = Connection::open(home.data.join("main_attach.db")).expect("keyed main conn");

    // Creating a new file via `nolock=1` must be refused by the shim with
    // `SQLITE_AUTH` before file creation and before reserving a live ticket.
    let nolock_new = home.data.join("attached_nolock.db");
    let nolock_uri = format!("file:{}?nolock=1", nolock_new.display());
    let err = keyed_conn
        .execute("ATTACH ?1 AS other", [&nolock_uri])
        .expect_err("nolock=1 creation must be refused");
    assert_eq!(
        err.sqlite_error_code(),
        Some(rusqlite::ErrorCode::AuthorizationForStatementDenied),
        "nolock=1: {err}"
    );
    assert!(
        !nolock_new.exists(),
        "refused nolock=1 attach created a file"
    );

    // `immutable=1` on an absent file fails without creating anything, and on a
    // `just_made` empty file is refused by the shim with `SQLITE_AUTH` before
    // reserving a live ticket.
    let imm_absent = home.data.join("attached_immutable_absent.db");
    let imm_absent_uri = format!("file:{}?immutable=1", imm_absent.display());
    let err = keyed_conn
        .execute("ATTACH ?1 AS other", [&imm_absent_uri])
        .expect_err("immutable=1 absent file must fail");
    assert_eq!(
        err.sqlite_error_code(),
        Some(rusqlite::ErrorCode::CannotOpen),
        "immutable=1 absent: {err}"
    );
    assert!(!imm_absent.exists(), "immutable=1 created an absent file");

    let imm_made = home.data.join("attached_immutable_made.db");
    std::fs::File::create(&imm_made).expect("create empty file");
    let imm_made_uri = format!(
        "{}&immutable=1",
        keeper_keyed::just_made(&imm_made).display()
    );
    let err = keyed_conn
        .execute("ATTACH ?1 AS other", [&imm_made_uri])
        .expect_err("immutable=1 just_made creation must be refused");
    assert_eq!(
        err.sqlite_error_code(),
        Some(rusqlite::ErrorCode::AuthorizationForStatementDenied),
        "immutable=1 just_made: {err}"
    );

    // Attaching an existing encrypted database with `nolock=1` and `immutable=1`
    // succeeds on a keyed connection, reads cleanly, and keeping both live must
    // not leave any live ticket behind for `keyed.lock()`.
    for (param, alias) in [
        ("nolock=1", "existing_nolock"),
        ("immutable=1", "existing_immutable"),
    ] {
        let uri = format!("file:{}?{param}", keeper_db.display());
        keyed_conn
            .execute(&format!("ATTACH ?1 AS {alias}"), [&uri])
            .unwrap_or_else(|e| panic!("attach existing encrypted db with {param} failed: {e}"));
        let val: i64 = keyed_conn
            .query_row(&format!("SELECT v FROM {alias}.probe"), [], |row| {
                row.get(0)
            })
            .unwrap_or_else(|e| panic!("query attached {alias} ({param}) failed: {e}"));
        assert_eq!(val, 99);
    }

    let began = std::time::Instant::now();
    keyed.lock();
    let took = began.elapsed();
    assert!(
        took.as_millis() < 500,
        "lock hung on nolock/immutable attach: {took:?}"
    );
    drop(keyed_conn);
}

/// Connections that open while the program tells that nothing is protected.
/// Whichever file layer each has, it goes on working.
#[test]
fn what_opens_while_off_is_told_goes_on_working() {
    let home = Home::new();
    let untold = begin().expect("begun");
    let told = std::sync::atomic::AtomicBool::new(false);
    std::thread::scope(|scope| {
        for thread in 0..4 {
            let (outside, told) = (&home.outside, &told);
            scope.spawn(move || {
                let mut open = Vec::new();
                for n in 0.. {
                    let path = outside.join(format!("{thread}-{n}.db"));
                    if let Ok(db) = Connection::open(path) {
                        open.push(db);
                    }
                    if told.load(std::sync::atomic::Ordering::SeqCst) || open.len() > 200 {
                        break;
                    }
                }
                for db in &open {
                    table(db, 1);
                    db.execute_batch("VACUUM").expect("vacuums");
                }
            });
        }
        std::thread::sleep(std::time::Duration::from_millis(5));
        untold.never_protected().expect("told");
        std::thread::sleep(std::time::Duration::from_millis(5));
        told.store(true, std::sync::atomic::Ordering::SeqCst);
    });
}

/// A connection keeps the file layer it was opened with. One from before the
/// program told must not be left with a layer that is gone.
#[test]
fn off_leaves_no_connection_with_half_a_file_layer() {
    let untold = begin().expect("begun");
    let early = Connection::open_in_memory();
    untold.never_protected().expect("told");
    if let Ok(early) = early {
        early.execute_batch("VACUUM").expect("vacuums");
    }
    let db = Connection::open_in_memory().expect("in memory");
    db.execute_batch("VACUUM").expect("vacuums");
}

fn why(path: impl AsRef<std::path::Path>) -> Option<Why> {
    refusal(&Connection::open(path).expect_err("refused"))
}

/// A file this process made is a new one until something is in it, and no
/// longer.
#[test]
fn a_file_that_was_written_is_not_new_any_more() {
    let home = Home::new();
    let keyed = home.opened();
    let path = home.data.join("a.db");
    fill(&path, 3);
    // Any opening looks at what was made before.
    fill(&home.data.join("b.db"), 1);
    std::fs::write(&path, b"").expect("cut");
    assert_eq!(why(&path), Some(Why::EmptyFile));
    // Or a lock came in between.
    let path = home.data.join("c.db");
    fill(&path, 3);
    keyed.lock();
    keyed.unlock(key(1), Core::MustBeThere).expect("open");
    std::fs::write(&path, b"").expect("cut");
    assert_eq!(why(&path), Some(Why::EmptyFile));
}

/// Written, closed, and cut to nothing in the exact same timestamp tick (with
/// no sleep and no intervening open), even under `journal_mode = MEMORY`:
/// creation provenance was invalidated on the first non-empty write, so the
/// truncated 0-byte file is refused as damage.
#[test]
fn a_file_that_was_cut_is_not_the_one_that_was_made() {
    let home = Home::new();
    let _keyed = home.opened();
    for (name, memory_journal) in [("a.db", false), ("mem.db", true)] {
        let path = home.data.join(name);
        let db = Connection::open(&path).expect("made");
        let created_mtime = std::fs::metadata(&path)
            .expect("metadata")
            .modified()
            .expect("mtime");
        if memory_journal {
            db.pragma_update(None, "journal_mode", "MEMORY")
                .expect("MEMORY");
        }
        table(&db, 3);
        drop(db);
        // Truncate in-place (preserving inode) and restore the exact creation
        // mtime so mtime comparison alone would think the file is untouched.
        let file = std::fs::OpenOptions::new()
            .write(true)
            .truncate(true)
            .open(&path)
            .expect("truncate");
        file.set_modified(created_mtime).expect("set_modified");
        drop(file);
        assert_eq!(why(&path), Some(Why::EmptyFile), "{name}");
    }
    // Another empty file in the place of one that was never written.
    let path = home.data.join("b.db");
    drop(Connection::open(&path).expect("made"));
    assert!(Connection::open(&path).is_ok(), "it is still the new one");
    let other = home.outside.join("other");
    std::fs::write(&other, b"").expect("made");
    std::fs::rename(&other, &path).expect("put there");
    assert_eq!(why(&path), Some(Why::EmptyFile));
}

/// A file that could not be made is none of this process's.
#[test]
fn an_opening_that_failed_has_made_nothing() {
    let home = Home::new();
    let _keyed = home.opened();
    let path = home.data.join("later/a.db");
    Connection::open(&path).expect_err("no such folder");
    std::fs::create_dir(home.data.join("later")).expect("made");
    std::fs::write(&path, b"").expect("somebody else's");
    assert_eq!(why(&path), Some(Why::EmptyFile));
}

/// On a Mac's disk `Keeper.db` is `keeper.db`: a missing core database is not
/// made anew under another case.
#[test]
fn a_core_database_is_missed_under_any_case() {
    let home = Home::new();
    let keyed = home.opened();
    keyed.lock();
    keyed.unlock(key(1), Core::MustBeThere).expect("open");
    std::fs::remove_file(home.data.join("keeper.db")).expect("gone");
    for name in ["Keeper.db", "KEEPER.DB"] {
        assert_eq!(why(home.data.join(name)), Some(Why::CoreMissing), "{name}");
    }
}

/// The key is proven while a lock comes. The first look finds a page that is
/// not whole yet, so the proof lasts until after the lock.
#[test]
fn a_lock_that_comes_during_an_unlock_wins() {
    let home = Home::new();
    let keyed = home.opened();
    keyed.lock();
    let path = home.data.join("keeper.db");
    let whole = std::fs::read(&path).expect("reads");
    for _ in 0..10 {
        std::fs::write(&path, vec![0x5a; whole.len()]).expect("half written");
        std::thread::scope(|scope| {
            let unlocking = scope.spawn(|| keyed.unlock(key(1), Core::MustBeThere));
            std::thread::sleep(std::time::Duration::from_millis(3));
            keyed.lock();
            std::fs::write(&path, &whole).expect("whole");
            assert!(unlocking.join().expect("ends").is_err(), "it opened");
        });
        assert_eq!(why(&path), Some(Why::Locked));
    }
}

/// The latch lies beside the data directory. It alone is enough, also where the
/// data directory was put back to a day before, or is gone.
#[test]
fn the_latch_beside_the_directory_is_asked() {
    let home = Home::new();
    fill(&home.data.join("keeper.db"), 1);
    let beside = home.data.with_file_name("data.latch");
    std::fs::create_dir(&beside).expect("made");
    std::fs::write(beside.join("latch"), b"").expect("a latch");
    let told = begin().expect("begun").without_a_key(&[home.device()]);
    assert_eq!(told.expect("told"), Standing::Something);
    assert_eq!(why(home.data.join("keeper.db")), Some(Why::Locked));
}

#[cfg(unix)]
#[test]
fn a_latch_that_cannot_be_asked_for_locks() {
    use std::os::unix::fs::PermissionsExt as _;
    let home = Home::new();
    let beside = home.data.with_file_name("data.latch");
    std::fs::create_dir(&beside).expect("made");
    let mode = |mode| {
        std::fs::set_permissions(&beside, std::fs::Permissions::from_mode(mode)).expect("set");
    };
    mode(0);
    assert!(
        std::fs::read_dir(&beside).is_err(),
        "run this as another user than root"
    );
    let told = begin().expect("begun").without_a_key(&[home.device()]);
    mode(0o700);
    assert_eq!(told.expect("told"), Standing::Unknown);
    assert_eq!(why(home.data.join("keeper.db")), Some(Why::Locked));
}
