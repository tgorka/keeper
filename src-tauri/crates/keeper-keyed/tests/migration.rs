//! Integration tests for `keeper-keyed` migration permits (`Q2 = A`, Story 3.2):
//! - `open_for_migration` in `Locked`, `Open(K_old)`, and `Never`
//! - `with_migration_attach_target` scoped strictly to calling thread & target path
//! - `permit_migration_dir` for pooled worker threads, refusing `/` and live roots
//! - `temp_store = FILE` remains blocked (`may_spill() == false`) under every permit.
#![cfg(unix)]

use std::fs::OpenOptions;
use std::os::unix::fs::OpenOptionsExt as _;
use std::path::{Path, PathBuf};

use keeper_keyed::{
    begin, open_for_migration, permit_migration_dir, with_migration_attach_target, Core, Device,
    Key, MigrationKey, PROTECTION,
};
use keeper_vault::{Dir, EntryKey, Folders, Platform, Protection, RecoveryKey, Vault};
use rusqlite::{params, Connection, OpenFlags};

const CORE: &[&str] = &["keeper.db"];

fn fresh_vault(base: &Path) -> Vault {
    let envelopes = base.join("env");
    let latches = base.join("latch");
    std::fs::create_dir_all(&envelopes).expect("env dir");
    std::fs::create_dir_all(&latches).expect("latch dir");
    let entry = EntryKey::generate().expect("entry");
    let recovery = RecoveryKey::generate().expect("recovery");
    let mut prot = Protection::new(
        Platform::Linux,
        Folders {
            envelopes: Dir::open(&envelopes).expect("env"),
            latches: Dir::open(&latches).expect("latch"),
        },
    );
    prot.create(&entry, &recovery, false)
        .map_err(|e| e.to_string())
        .expect("vault")
        .vault
}

fn key_of(vault: &Vault) -> Key {
    Key::raw(vault.database_key().expect("db key").raw()).expect("raw key")
}

fn create_empty_private(path: &Path) {
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
        .expect("pre-create empty target");
}

fn canonical_tempdir() -> (tempfile::TempDir, PathBuf) {
    let dir = tempfile::tempdir().expect("tempdir");
    // Canonicalize so macOS `/var/folders` -> `/private/var/folders` symlinks
    // never trip `SQLITE_OPEN_NOFOLLOW` (`SQLITE_CANTOPEN_SYMLINK`).
    let root = std::fs::canonicalize(dir.path()).expect("canonicalize tempdir");
    (dir, root)
}

#[test]
fn open_for_migration_and_attach_work_while_locked_and_reject_other_threads() {
    let (_dir, root) = canonical_tempdir();
    let data = root.join("data");
    std::fs::create_dir_all(&data).expect("data dir");
    let device = Device::new(&data, CORE);

    let v_new = fresh_vault(&root.join("v_new"));
    let k_new = key_of(&v_new);
    let k_new_raw = v_new.database_key().expect("raw").raw();

    // Seed a plain database inside `data` before locking.
    let plain_src = data.join("keeper.db");
    {
        let conn = Connection::open(&plain_src).expect("plain open");
        conn.execute_batch(
            "CREATE TABLE items(id TEXT PRIMARY KEY); INSERT INTO items VALUES('a');",
        )
        .expect("seed");
    }

    let _keyed = begin().expect("begin").locked(&device).expect("locked");

    // Normal open is refused while Locked.
    assert!(Connection::open(&plain_src).is_err());

    // `open_for_migration` opens `plain_src` as Plain and exports via `ATTACH` to `dst` under `k_new`.
    // Pre-create empty 0600 file before ATTACH because SQLCipher 4.21 inherits openFlags without CREATE.
    let dst = data.join("keeper.db.enc");
    create_empty_private(&dst);
    let rw = OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NOFOLLOW;
    let src_conn = open_for_migration(&plain_src, rw, MigrationKey::Plain).expect("open plain");
    with_migration_attach_target(&dst, MigrationKey::Cipher(&k_new), || {
        // Another thread MUST NOT inherit this thread-local permit.
        let dst_clone = dst.clone();
        let other_thread_res = std::thread::spawn(move || Connection::open(&dst_clone))
            .join()
            .expect("join");
        assert!(
            other_thread_res.is_err(),
            "thread-local migration permit must never leak to another thread"
        );

        src_conn
            .execute(
                "ATTACH DATABASE ?1 AS mig_dst KEY ?2",
                params![dst.to_str().expect("utf8"), k_new_raw.as_str()],
            )
            .expect("attach");
        src_conn
            .execute_batch(
                "PRAGMA mig_dst.cipher_compatibility = 4; PRAGMA mig_dst.temp_store = MEMORY;",
            )
            .expect("pragmas");
        src_conn
            .query_row("SELECT sqlcipher_export('mig_dst')", [], |_| Ok(()))
            .expect("export");
        src_conn
            .execute_batch("DETACH DATABASE mig_dst;")
            .expect("detach");
    });
    drop(src_conn);

    // Reopen encrypted copy via `open_for_migration` with `k_new`.
    let ro = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NOFOLLOW;
    let dst_conn =
        open_for_migration(&dst, ro, MigrationKey::Cipher(&k_new)).expect("open encrypted");
    let val: String = dst_conn
        .query_row("SELECT id FROM items", [], |r| r.get(0))
        .expect("query");
    assert_eq!(val, "a");

    // Refuses opening a plain file when `Cipher` is requested.
    assert!(open_for_migration(&plain_src, ro, MigrationKey::Cipher(&k_new)).is_err());
}

#[test]
fn open_for_migration_rotates_key_while_open_with_old_key() {
    let (_dir, root) = canonical_tempdir();
    let data = root.join("data");
    std::fs::create_dir_all(data.join(PROTECTION)).expect("protection");
    let device = Device::new(&data, CORE);

    let v_old = fresh_vault(&root.join("v_old"));
    let v_new = fresh_vault(&root.join("v_new"));
    let k_old = key_of(&v_old);
    let k_new = key_of(&v_new);
    let k_new_raw = v_new.database_key().expect("raw").raw();

    let keyed = begin().expect("begin").locked(&device).expect("locked");
    keyed
        .unlock(key_of(&v_old), Core::FirstStart)
        .expect("unlock old");

    let live_db = data.join("keeper.db");
    {
        let conn = Connection::open(&live_db).expect("live open");
        conn.execute_batch("CREATE TABLE t(k TEXT PRIMARY KEY); INSERT INTO t VALUES('old');")
            .expect("write");
    }

    // Rotate to `k_new` inside a staging file while `HELD` holds `k_old`.
    // Pre-create empty 0600 file before ATTACH because SQLCipher 4.21 inherits openFlags without CREATE.
    let dst = data.join("keeper.db.next");
    create_empty_private(&dst);
    let rw = OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NOFOLLOW;
    let src_conn =
        open_for_migration(&live_db, rw, MigrationKey::Cipher(&k_old)).expect("open old");
    with_migration_attach_target(&dst, MigrationKey::Cipher(&k_new), || {
        src_conn
            .execute(
                "ATTACH DATABASE ?1 AS rot_dst KEY ?2",
                params![dst.to_str().expect("utf8"), k_new_raw.as_str()],
            )
            .expect("attach");
        src_conn
            .execute_batch("PRAGMA rot_dst.cipher_compatibility = 4;")
            .expect("compat");
        src_conn
            .query_row("SELECT sqlcipher_export('rot_dst')", [], |_| Ok(()))
            .expect("export");
        src_conn
            .execute_batch("DETACH DATABASE rot_dst;")
            .expect("detach");
    });
    drop(src_conn);

    // Normal open (using `k_old` from `HELD`) MUST fail on `dst` (which is keyed with `k_new`).
    let wrong = Connection::open(&dst)
        .and_then(|c| c.query_row("SELECT k FROM t", [], |r| r.get::<_, String>(0)));
    assert!(wrong.is_err(), "old key must not decrypt rotated copy");

    // `open_for_migration` with `k_new` reads `dst` cleanly.
    let ro = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NOFOLLOW;
    let ok_conn = open_for_migration(&dst, ro, MigrationKey::Cipher(&k_new)).expect("open new");
    let got: String = ok_conn
        .query_row("SELECT k FROM t", [], |r| r.get(0))
        .expect("read");
    assert_eq!(got, "old");
}

#[test]
fn permit_migration_dir_refuses_live_root_and_allows_pooled_worker_threads() {
    let (_dir, root) = canonical_tempdir();
    let data = root.join("data");
    let staging = root.join("staging_sdk");
    std::fs::create_dir_all(&data).expect("data");
    std::fs::create_dir_all(&staging).expect("staging");

    let device = Device::new(&data, CORE);
    let vault = fresh_vault(&root.join("v"));
    let key = key_of(&vault);

    let _keyed = begin().expect("begin").locked(&device).expect("locked");

    // Refuses filesystem root, live `data` root, any ancestor of `data`, AND
    // any subdirectory inside `data` (two-way overlap rejection).
    let wire_subdir = data.join("wire");
    std::fs::create_dir_all(&wire_subdir).expect("wire");
    assert!(permit_migration_dir(Path::new("/"), MigrationKey::Cipher(&key)).is_err());
    assert!(permit_migration_dir(&data, MigrationKey::Cipher(&key)).is_err());
    assert!(permit_migration_dir(&root, MigrationKey::Cipher(&key)).is_err());
    assert!(permit_migration_dir(&wire_subdir, MigrationKey::Cipher(&key)).is_err());

    // Accepts isolated staging directory outside live root, even across spawned threads.
    let guard = permit_migration_dir(&staging, MigrationKey::Cipher(&key)).expect("permit");

    // While an external staging dir permit is active, live protected subdirectories
    // remain strictly locked from other threads.
    let live_wire_db = wire_subdir.join("state.db");
    let live_wire_clone = live_wire_db.clone();
    let blocked_live = std::thread::spawn(move || Connection::open(&live_wire_clone))
        .join()
        .expect("join");
    assert!(
        blocked_live.is_err(),
        "staging dir permit must never weaken Locked enforcement on live root subdirs"
    );
    let db_path = staging.join("pooled.sqlite3");
    let db_clone = db_path.clone();
    std::thread::spawn(move || {
        let conn = Connection::open(&db_clone).expect("worker thread open");
        conn.execute_batch("CREATE TABLE kv(k TEXT PRIMARY KEY); INSERT INTO kv VALUES('ok');")
            .expect("worker write");
    })
    .join()
    .expect("join");

    // Verify ciphertext header on disk.
    let raw = std::fs::read(&db_path).expect("read");
    assert!(raw.len() >= 4096);
    assert_ne!(&raw[..16], b"SQLite format 3\0");

    // Drop revokes the directory permit.
    drop(guard);
    let after_drop = Connection::open(&db_path)
        .and_then(|c| c.query_row("SELECT k FROM kv", [], |r| r.get::<_, String>(0)));
    assert!(
        after_drop.is_err(),
        "after guard drop, staging DB is not auto-keyed"
    );
}

#[test]
fn never_protected_still_enforces_no_spill_under_migration_permit() {
    let (_dir, root) = canonical_tempdir();
    // Include URI-reserved characters (`%`, `?`, `#`, space) to also prove
    // `SQLITE_OPEN_URI` + `?immutable=1` decoding in `open_for_migration`.
    let staging = root.join("stage %? #1");
    std::fs::create_dir_all(&staging).expect("staging");
    let vault = fresh_vault(&root.join("v"));
    let key = key_of(&vault);

    begin().expect("begin").never_protected().expect("never");

    // `open_for_migration` works in `State::Never` via the `"keeper-keyed"` VFS,
    // produces real SQLCipher ciphertext, and enforces `may_spill() == false`
    // for the ENTIRE lifetime of the returned connection (without any wrapper
    // permit held at statement execution time!).
    let db = staging.join("fresh.db");
    let flags = OpenFlags::SQLITE_OPEN_READ_WRITE
        | OpenFlags::SQLITE_OPEN_CREATE
        | OpenFlags::SQLITE_OPEN_NOFOLLOW;
    {
        let conn = open_for_migration(&db, flags, MigrationKey::Cipher(&key)).expect("create");
        let temp_store: i64 = conn
            .pragma_query_value(None, "temp_store", |r| r.get(0))
            .expect("read temp_store");
        assert_eq!(temp_store, 2, "temp_store must be MEMORY (2)");
        conn.execute_batch(
            "CREATE TABLE t(n INTEGER PRIMARY KEY, body TEXT); \
             WITH RECURSIVE c(n) AS (SELECT 1 UNION ALL SELECT n + 1 FROM c WHERE n < 3000) \
             INSERT INTO t SELECT n, 'secret_payload_' || n || '_' || hex(zeroblob(80)) FROM c;",
        )
        .expect("seed 3000 rows");

        let sort = "CREATE TEMP TABLE x AS SELECT body FROM t ORDER BY body || n DESC";
        conn.execute_batch(sort).expect("sort stays in memory");

        // On Android `tools/libsqlite3-sys/build.rs` compiles SQLite with
        // `-DSQLITE_TEMP_STORE=3`, removing the disk temp-file spill path.
        #[cfg(not(target_os = "android"))]
        {
            // Under real cache pressure (`PRAGMA cache_size = -1; PRAGMA temp.cache_size = 1;
            // PRAGMA temp_store = FILE;`), SQLite attempts to spill a temp file via
            // VFS `"keeper-keyed"` -> MUST be refused with `SQLITE_AUTH` even after
            // `open_for_migration` returned in `State::Never`!
            conn.execute_batch(
                "DROP TABLE x; PRAGMA temp_store = FILE; PRAGMA temp.cache_size = 1; PRAGMA cache_size = -1;",
            )
            .expect("set FILE pressure");
            let spill_err = conn.execute_batch(sort).expect_err(
                "migration connection in State::Never must refuse temp-file disk spill",
            );
            assert_eq!(
                spill_err.sqlite_error_code(),
                Some(rusqlite::ErrorCode::AuthorizationForStatementDenied),
                "expected SQLITE_AUTH on temp spill, got {spill_err:?}"
            );
            conn.execute_batch("PRAGMA temp_store = MEMORY;")
                .expect("restore MEMORY");
            conn.execute_batch(sort)
                .expect("sort works again in MEMORY");
        }
    }
    let bytes = std::fs::read(&db).expect("read");
    assert_ne!(&bytes[..16], b"SQLite format 3\0");
    assert!(
        !bytes.windows(14).any(|w| w == b"secret_payload"),
        "plaintext must not appear in ciphertext"
    );

    // Reopen through percent-encoded `?immutable=1` URI under `open_for_migration`.
    let canon = std::fs::canonicalize(&staging)
        .expect("canon staging")
        .join("fresh.db");
    let encoded = canon
        .to_str()
        .expect("utf8")
        .replace('%', "%25")
        .replace('?', "%3F")
        .replace('#', "%23")
        .replace(' ', "%20");
    let uri = Path::new(&format!("file://{encoded}?immutable=1")).to_path_buf();
    let ro_uri = OpenFlags::SQLITE_OPEN_READ_ONLY
        | OpenFlags::SQLITE_OPEN_URI
        | OpenFlags::SQLITE_OPEN_NOFOLLOW;
    let imm_conn = open_for_migration(&uri, ro_uri, MigrationKey::Cipher(&key))
        .expect("open encrypted copy via immutable URI");
    let count: i64 = imm_conn
        .query_row("SELECT COUNT(*) FROM t", [], |r| r.get(0))
        .expect("count");
    assert_eq!(count, 3000);
    drop(imm_conn);

    // Refuses opening a plain database under `Cipher` even in `State::Never`.
    let plain = staging.join("plain.db");
    {
        let c = Connection::open(&plain).expect("plain");
        c.execute_batch("CREATE TABLE p(x INT); INSERT INTO p VALUES(1);")
            .expect("seed");
    }
    let ro = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NOFOLLOW;
    assert!(
        open_for_migration(&plain, ro, MigrationKey::Cipher(&key)).is_err(),
        "must refuse plain header when Cipher key is requested"
    );
}

#[test]
fn never_mode_overlapping_dir_guards_keep_hook_until_last_drop() {
    let (_dir, root) = canonical_tempdir();
    let stage_a = root.join("stage_a");
    let stage_b = root.join("stage_b");
    std::fs::create_dir_all(&stage_a).expect("stage_a");
    std::fs::create_dir_all(&stage_b).expect("stage_b");
    let vault = fresh_vault(&root.join("v"));
    let key = key_of(&vault);

    begin().expect("begin").never_protected().expect("never");

    let guard_a = permit_migration_dir(&stage_a, MigrationKey::Cipher(&key)).expect("guard_a");
    let guard_b = permit_migration_dir(&stage_b, MigrationKey::Cipher(&key)).expect("guard_b");

    // Drop the first guard while the second is still alive: the auto-extension
    // hook must STAY registered until `guard_b` also drops!
    drop(guard_a);

    let db_b = stage_b.join("still_keyed.sqlite3");
    let db_b_clone = db_b.clone();
    std::thread::spawn(move || {
        let conn = Connection::open(&db_b_clone).expect("worker open under guard_b");
        conn.execute_batch("CREATE TABLE kv(k TEXT PRIMARY KEY); INSERT INTO kv VALUES('secret');")
            .expect("worker write");
    })
    .join()
    .expect("join");

    let raw = std::fs::read(&db_b).expect("read");
    assert!(raw.len() >= 4096);
    assert_ne!(
        &raw[..16],
        b"SQLite format 3\0",
        "second dir guard must still encrypt after first guard drops"
    );

    drop(guard_b);

    // After the last guard drops, a plain DB outside any guard opens unencrypted again.
    let plain_after = root.join("after.db");
    {
        let conn = Connection::open(&plain_after).expect("plain after");
        conn.execute_batch("CREATE TABLE p(n INT); INSERT INTO p VALUES(1);")
            .expect("write");
    }
    let plain_raw = std::fs::read(&plain_after).expect("read plain");
    assert_eq!(&plain_raw[..16], b"SQLite format 3\0");
}

#[cfg(target_os = "linux")]
#[test]
fn linux_permit_matching_is_case_sensitive() {
    let (_dir, root) = canonical_tempdir();
    let data = root.join("data");
    std::fs::create_dir_all(&data).expect("data");
    let lower = data.join("keeper.db");
    let upper = data.join("KEEPER.DB");
    {
        let c1 = Connection::open(&lower).expect("seed lower");
        c1.execute_batch("CREATE TABLE a(x INT); INSERT INTO a VALUES(1);")
            .expect("w1");
        let c2 = Connection::open(&upper).expect("seed upper");
        c2.execute_batch("CREATE TABLE b(x INT); INSERT INTO b VALUES(2);")
            .expect("w2");
    }
    let device = Device::new(&data, CORE);
    let _keyed = begin().expect("begin").locked(&device).expect("locked");

    // Permitting `keeper.db` must NOT open `KEEPER.DB` on case-sensitive Linux.
    with_migration_attach_target(&lower, MigrationKey::Plain, || {
        assert!(
            Connection::open(&upper).is_err(),
            "case-folded path must never receive a positive permit on Linux"
        );
    });
}
