//! A copy a power cut left damaged does not open, and trying it changes nothing of it: neither
//! the database nor the `-wal` beside it, where the last writes may be and nowhere else.

use std::path::{Path, PathBuf};

use keeper_ports::{Replica, ReplicaSpec, RowOp};
use keeper_replica::SyncularReplica;
use serde_json::json;

const PAGE: usize = 4096;

fn open(path: &Path) -> Result<SyncularReplica, String> {
    let spec = ReplicaSpec {
        database: "alpha".to_owned(),
        path: path.to_owned(),
        client_id: Some("ana.1".to_owned()),
        link: None,
        units: Vec::new(),
        watch_presence: None,
    };
    SyncularReplica::open(spec).map_err(|error| error.to_string())
}

fn person(id: &str) -> RowOp {
    let values = json!({
        "id": id, "kind": "person", "display_name": id, "family": null, "dir": "alpha",
        "created_at_ms": 1, "author_actor": "server", "author_client": "server"});
    let serde_json::Value::Object(values) = values else {
        unreachable!("an object literal")
    };
    RowOp::Upsert {
        table: "actors".to_owned(),
        values,
        base_version: None,
    }
}

fn side(path: &Path, end: &str) -> PathBuf {
    PathBuf::from(format!("{}{end}", path.display()))
}

/// The database and its `-wal`; what holds nothing is as good as not there.
fn bytes(path: &Path) -> [Option<Vec<u8>>; 2] {
    ["", "-wal"].map(|end| {
        let bytes = std::fs::read(side(path, end)).ok();
        bytes.filter(|bytes| !bytes.is_empty())
    })
}

/// A copy with a write in its outbox, the files as they lie while it is open.
fn cut_off(dir: &Path) -> PathBuf {
    let live = dir.join("live.sqlite");
    let replica = open(&live).expect("opens");
    replica.mutate(vec![person("ann")]).expect("a write");
    let path = dir.join("copy.sqlite");
    for end in ["", "-wal"] {
        std::fs::copy(side(&live, end), side(&path, end)).expect("copied");
    }
    replica.close();
    replica.join();
    path
}

#[test]
fn trying_a_damaged_copy_changes_nothing_of_it() {
    type Damage = fn(&mut Vec<u8>);
    let damages: [(&str, Damage); 3] = [
        ("nothing of ours", |bytes| bytes.fill(0x5a)),
        ("cut to nothing", Vec::clear),
        ("cut and overwritten", |bytes| {
            bytes.truncate(PAGE);
            bytes.fill(0);
        }),
    ];
    for (what, damage) in damages {
        let dir = tempfile::tempdir().expect("dir");
        let path = cut_off(dir.path());
        let whole = std::fs::read(&path).expect("the database");
        assert!(bytes(&path)[1].is_some(), "the write is in the -wal");
        let mut broken = whole.clone();
        damage(&mut broken);
        std::fs::write(&path, &broken).expect("damaged");
        let before = bytes(&path);
        for _ in 0..3 {
            assert!(open(&path).is_err(), "{what}");
            assert!(bytes(&path) == before, "{what}: changed by the try");
        }

        std::fs::write(&path, &whole).expect("mended");
        let replica = open(&path).unwrap_or_else(|error| panic!("{what}: {error}"));
        assert_eq!(replica.state().outbox, 1, "{what}: the write is there");
        replica.close();
        replica.join();
        assert!(bytes(&path)[1].is_none(), "one that opened is checkpointed");
    }
}

/// The database is gone and its `-wal` is not: no new, empty copy takes its place.
#[test]
fn a_wal_without_its_database_is_no_new_copy() {
    let dir = tempfile::tempdir().expect("dir");
    let path = cut_off(dir.path());
    std::fs::remove_file(&path).expect("gone");
    let before = bytes(&path);
    let error = open(&path).err().expect("does not open");
    assert!(error.contains("client.storage_corrupt"), "{error}");
    assert!(bytes(&path) == before && !path.exists());
    std::fs::remove_file(side(&path, "-wal")).expect("somebody took it away");
    let replica = open(&path).expect("a new one");
    assert_eq!(replica.state().outbox, 0);
    replica.close();
    replica.join();
}
