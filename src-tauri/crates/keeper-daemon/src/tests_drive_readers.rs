//! Who reads a drive, and the yes that holds for exactly them.

use std::path::Path;
use std::sync::Arc;

use keeper_wire_api::DataLock;

use super::*;
use crate::test_support::{holding_linked, TEST_SERVER};

fn actor(path: &Path, id: &str, kind: &str, name: &str) {
    let conn = rusqlite::Connection::open(path).expect("the replica");
    conn.execute(
        "INSERT INTO actors(id, kind, display_name, dir, created_at_ms, author_actor, \
         author_client, _syncular_version) VALUES (?1, ?2, ?3, 'work', 1, 'ana', 'dev1', 1)",
        [id, kind, name],
    )
    .expect("an actor");
}

fn work(drive: &str) -> DriveAt {
    DriveAt {
        server: TEST_SERVER.to_owned(),
        domain: "work".to_owned(),
        drive: drive.to_owned(),
    }
}

/// `wire/state.db` of `dir`, under its lock.
fn store(dir: &Path) -> (StateStore, DataLock) {
    let lock = DataLock::acquire(dir, "readers test").expect("the lock");
    (StateStore::open(&lock).expect("opens"), lock)
}

fn ids(said: &DriveReadersVm) -> Vec<String> {
    let readers = said.readers.iter().flatten();
    readers.map(|reader| reader.id.clone()).collect()
}

/// A yes holds for one drive and exactly the readers the person saw, across a
/// restart; someone new, or someone gone, is asked about again.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_yes_holds_for_a_drive_and_exactly_its_readers() {
    let dir = tempfile::tempdir().expect("a directory");
    let hq = holding_linked(dir.path(), "work", |path| {
        actor(path, "scribe", "agent", "Scribe");
        actor(path, "ana", "person", "Ana");
    })
    .await;
    let kept = tempfile::tempdir().expect("a directory");
    let files = work("files");
    {
        let (store, _lock) = store(kept.path());
        let said = drive_readers(&hq, Some(&store), &files).expect("read");
        assert_eq!(ids(&said), ["ana", "scribe"], "people first");
        let agents: Vec<bool> = said.readers.iter().flatten().map(|r| r.agent).collect();
        assert_eq!(agents, [false, true]);
        assert!(!said.agreed, "nobody said yes");
        // Not to those who read it.
        assert_eq!(agree(&hq, Some(&store), &files, &["ana".into()]), Ok(false));
        assert!(
            !drive_readers(&hq, Some(&store), &files)
                .expect("read")
                .agreed
        );
        let seen = ["scribe".to_owned(), "ana".to_owned()];
        assert_eq!(agree(&hq, Some(&store), &files, &seen), Ok(true));
    }
    let (store, _lock) = store(kept.path());
    let said = |at: &DriveAt| drive_readers(&hq, Some(&store), at).expect("read");
    assert!(said(&files).agreed, "it is remembered");
    assert!(!said(&work("archive")).agreed, "for that drive alone");

    let link = hq.domain_link("work").expect("linked");
    let server = keeper_ports::server::ServerUrl::parse(TEST_SERVER)
        .expect("url")
        .expect("an address");
    let replica = keeper_core::hq::databases::replica(dir.path(), &server, "work", "ana");
    actor(&replica, "bo", "person", "Bo");
    assert_eq!(ids(&said(&files)), ["ana", "bo", "scribe"]);
    assert!(!said(&files).agreed, "Bo was not named");
    assert_eq!(
        agree(&hq, Some(&store), &files, &["ana".into(), "scribe".into()]),
        Ok(false),
        "a yes to the ones before says nothing"
    );
    assert_eq!(link.source.actor, "ana");
    // What is kept names nobody.
    let rows: Vec<String> = store
        .sql(|conn| {
            conn.prepare("SELECT drive || readers FROM drive_yes")?
                .query_map([], |row| row.get(0))?
                .collect()
        })
        .expect("read");
    assert_eq!(rows.len(), 1);
    assert!(rows[0].bytes().all(|byte| byte.is_ascii_hexdigit()));
}

/// Another server's domain of that name, or one this person does not hold, has no
/// readers to tell of, and another person's yes is not this one's.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn nothing_is_told_of_another_accounts_drive() {
    let dir = tempfile::tempdir().expect("a directory");
    let hq = holding_linked(dir.path(), "work", |path| {
        actor(path, "ana", "person", "Ana");
    })
    .await;
    let elsewhere = DriveAt {
        server: "https://other.example".to_owned(),
        ..work("files")
    };
    let family = DriveAt {
        domain: "family".to_owned(),
        ..work("files")
    };
    for at in [&elsewhere, &family] {
        assert_eq!(drive_readers(&hq, None, at), Err(NOT_HELD.to_owned()));
        assert_eq!(
            agree(&hq, None, at, &["ana".into()]),
            Err(NOT_HELD.to_owned())
        );
    }
    let at = work("files");
    assert_ne!(drive_of(&at, "ana"), drive_of(&at, "bo"));
    // Without a store a yes is one, and is not remembered.
    assert_eq!(agree(&hq, None, &at, &["ana".into()]), Ok(true));
    assert!(!drive_readers(&hq, None, &at).expect("read").agreed);
}

/// While the directory has not arrived nobody is named, and no yes is to nobody.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn readers_not_known_are_not_nobody() {
    let dir = tempfile::tempdir().expect("a directory");
    let hq: Arc<Hq> = holding_linked(dir.path(), "work", |_| {}).await;
    let (store, _lock) = store(dir.path());
    let at = work("files");
    let said = drive_readers(&hq, Some(&store), &at).expect("read");
    assert_eq!((said.readers, said.agreed), (None, false));
    assert_eq!(agree(&hq, Some(&store), &at, &[]), Ok(false));
}
