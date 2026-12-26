use std::path::Path;

use keeper_keyed::{refusal, Why};
use rusqlite::{Connection, ErrorCode, OpenFlags};

use crate::support::{files, fill, holds, nothing_plain, rows, table, text, Home, MARK};

#[test]
fn every_connection_below_the_directory_is_keyed_and_none_elsewhere() {
    let home = Home::new();
    let _keyed = home.opened();
    let elsewhere = home.outside.join("a.db");
    fill(&elsewhere, 3);
    assert!(holds(&std::fs::read(&elsewhere).expect("reads"), MARK));
    nothing_plain(&home.data);
    assert_eq!(files(&home.data).len(), 2);
}

/// The log, its index and a rollback journal, while they are full.
#[test]
fn logs_and_journals_are_closed_too() {
    let home = Home::new();
    let _keyed = home.opened();
    let wal = Connection::open(home.data.join("wal.db")).expect("opens");
    wal.pragma_update(None, "journal_mode", "WAL").expect("WAL");
    table(&wal, 100);
    let journal = Connection::open(home.data.join("journal.db")).expect("opens");
    table(&journal, 2_000);
    journal
        .execute_batch("PRAGMA cache_size = 5; BEGIN; UPDATE t SET body = 'AFTER' || body;")
        .expect("half a write");
    let there: Vec<_> = files(&home.data)
        .into_iter()
        .filter(|(_, bytes)| bytes.len() > 4096)
        .filter_map(|(path, _)| path.file_name()?.to_str().map(str::to_owned))
        .collect();
    for name in ["wal.db-wal", "wal.db-shm", "journal.db-journal"] {
        assert!(there.iter().any(|there| there == name), "{name}: {there:?}");
    }
    nothing_plain(&home.data);
}

/// A copy outside is opened without a key, as any other SQLite would.
#[test]
fn a_plain_sqlite_does_not_open_one() {
    let home = Home::new();
    let _keyed = home.opened();
    let copy = home.outside.join("copy.db");
    std::fs::copy(home.data.join("keeper.db"), &copy).expect("copies");
    let error = rows(&Connection::open(&copy).expect("opens")).expect_err("not readable");
    assert_eq!(error.sqlite_error_code(), Some(ErrorCode::NotADatabase));
}

/// Links, `..`, a relative path and a `file:` address lead to the same folder.
#[cfg(unix)]
#[test]
fn the_folder_counts_and_not_its_spelling() {
    let home = Home::new();
    let keyed = home.opened();
    let link = home.outside.join("link");
    std::os::unix::fs::symlink(&home.data, &link).expect("a link");
    let file = home.outside.join("file.db");
    std::os::unix::fs::symlink(home.data.join("new.db"), &file).expect("a link");
    std::env::set_current_dir(&home.outside).expect("goes there");
    let address = |path: &Path, more: &str| format!("file:{}{more}", path.display());
    let ways = [
        link.join("a.db").display().to_string(),
        file.display().to_string(),
        home.data.join("wire/../b.db").display().to_string(),
        "../data/c.db".to_owned(),
        address(&link.join("d.db"), "?mode=rwc&cache=private"),
    ];
    for way in &ways {
        fill(Path::new(way), 3);
    }
    let immutable = address(&home.data.join("keeper.db"), "?immutable=1");
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI;
    let looked = Connection::open_with_flags(&immutable, flags).expect("opens");
    assert_eq!(rows(&looked).expect("reads"), 3);
    drop(looked);
    nothing_plain(&home.data);
    assert_eq!(files(&home.data).len(), 2 + ways.len());

    keyed.lock();
    let before = files(&home.data);
    for way in ways.iter().chain([&immutable]) {
        let error = Connection::open(way).expect_err("refused");
        assert_eq!(refusal(&error), Some(Why::Locked), "{way}");
    }
    assert!(before == files(&home.data));
}

/// Another file layer goes by the shim, and the hook judges by itself.
#[cfg(unix)]
#[test]
fn another_file_layer_is_judged_too() {
    let home = Home::new();
    let keyed = home.opened();
    let address = format!("file:{}?vfs=unix", home.data.join("keeper.db").display());
    let db = Connection::open(&address).expect("opens");
    assert_eq!(rows(&db).expect("reads"), 3);
    keyed.lock();
    let error = Connection::open(&address).expect_err("refused");
    assert_eq!(refusal(&error), Some(Why::Locked));
}

/// What SQLite sorts and its temporary tables pass by the key. It keeps them in
/// memory, and where somebody asks for a file it is refused.
#[test]
fn nothing_temporary_reaches_the_disk() {
    let home = Home::new();
    let _keyed = home.opened();
    let db = Connection::open(home.data.join("a.db")).expect("opens");
    table(&db, 3_000);
    let sort = "CREATE TEMP TABLE x AS SELECT body FROM t ORDER BY body || n DESC";
    db.execute_batch(sort).expect("in memory");
    db.execute_batch("DROP TABLE x; PRAGMA temp_store = FILE; PRAGMA temp.cache_size = 1;")
        .expect("said");
    let error = db.execute_batch(sort).expect_err("refused");
    assert_eq!(
        error.sqlite_error_code(),
        Some(ErrorCode::AuthorizationForStatementDenied)
    );
    db.execute_batch("PRAGMA temp_store = MEMORY; VACUUM;")
        .expect("in memory again");
}

/// The journal of one statement stays in memory with the rest, however long.
#[test]
fn a_long_statement_is_taken_back_without_the_disk() {
    let home = Home::new();
    let _keyed = home.opened();
    let db = Connection::open(home.data.join("a.db")).expect("opens");
    db.execute_batch(
        "CREATE TABLE u (n INTEGER PRIMARY KEY, body TEXT UNIQUE);
         WITH RECURSIVE c(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM c WHERE n < 5000)
         INSERT INTO u SELECT n, 'PLAINMARKER ' || n || ' written by hand' FROM c;
         BEGIN; UPDATE u SET body = body || '.';",
    )
    .expect("written");
    // The last row meets the first, after thousands were changed.
    db.execute_batch(
        "UPDATE u SET body = CASE n WHEN 5000 THEN 'same' WHEN 1 THEN 'same' ELSE body || ',' END",
    )
    .expect_err("two are the same");
    let whole: i64 = db
        .query_row(
            "SELECT count(*) FROM u WHERE body LIKE '%hand.'",
            [],
            |row| row.get(0),
        )
        .expect("reads");
    assert_eq!(whole, 5_000, "half of it stayed");
    db.execute_batch("COMMIT").expect("kept");
    nothing_plain(&home.data);
}

/// SQLite itself drops a log whose database is a new one, closed or not.
#[test]
fn an_old_log_beside_a_new_file_is_dropped() {
    let home = Home::new();
    let _keyed = home.opened();
    let path = home.data.join("a.db");
    let log = home.data.join("a.db-wal");
    let old = Connection::open(&path).expect("opens");
    old.pragma_update(None, "journal_mode", "WAL").expect("WAL");
    table(&old, 50);
    let bytes = std::fs::read(&log).expect("a log");
    drop(old);
    std::fs::remove_file(&path).expect("gone");
    std::fs::write(&log, bytes).expect("the old log");
    let db = Connection::open(&path).expect("opens");
    table(&db, 2);
    assert_eq!(rows(&db).expect("reads"), 2);
    drop(db);
    let db = Connection::open(&path).expect("opens");
    assert_eq!(rows(&db).expect("reads"), 2);
    let whole: String = db
        .query_row("PRAGMA integrity_check", [], |row| row.get(0))
        .expect("checked");
    assert_eq!(whole, "ok");
}

/// The format is said with every opening and is SQLCipher 4's.
#[test]
fn the_format_is_the_fourth() {
    let home = Home::new();
    // A later SQLCipher begins with another default; here somebody sets one.
    Connection::open_in_memory()
        .and_then(|db| db.execute_batch("PRAGMA cipher_default_compatibility = 3"))
        .expect("set");
    let _keyed = home.opened();
    let db = Connection::open(home.data.join("keeper.db")).expect("opens");
    let asked = |pragma: &str| {
        db.query_row(&format!("PRAGMA {pragma}"), [], |row| {
            row.get::<_, String>(0)
        })
        .expect("answered")
    };
    assert_eq!(asked("cipher_status"), "1");
    assert_eq!(asked("cipher_page_size"), "4096");
    assert_eq!(asked("cipher_hmac_algorithm"), "HMAC_SHA512");
    assert_eq!(asked("cipher_kdf_algorithm"), "PBKDF2_HMAC_SHA512");
    let body: String = db
        .query_row("SELECT body FROM t LIMIT 1", [], |row| row.get(0))
        .expect("reads");
    assert_eq!(body, text(0));
}
