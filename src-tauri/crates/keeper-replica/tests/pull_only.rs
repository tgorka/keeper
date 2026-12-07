//! 119.6 review F7: a replica opened to pull only never sends a commit,
//! observed on the wire (the stand-in records every request body).

use std::path::Path;
use std::time::{Duration, Instant};

use keeper_ports::{Link, Replica, ReplicaSpec, RowOp, StoreSlot};
use keeper_replica::{SyncularReplica, PULL_ONLY};
use keeper_testkit::store::StandIn;
use serde_json::{json, Value};

fn message(id: &str) -> RowOp {
    let Value::Object(values) = json!({
        "id": id,
        "session_id": "local.1",
        "page_key": "local.1/2026-10",
        "role": "person",
        "body": "hello",
        "created_at_ms": 1_792_000_000_000_i64,
        "author_actor": "",
        "author_client": "",
    }) else {
        unreachable!("a literal object");
    };
    RowOp::Upsert {
        table: "messages".to_owned(),
        values,
        base_version: None,
    }
}

/// The replica at `dir`, linked to `store` when `linked`.
fn spec(dir: &Path, store: &StandIn, linked: bool) -> ReplicaSpec {
    ReplicaSpec {
        database: "alpha".to_owned(),
        path: dir.join("alpha.sqlite"),
        client_id: Some("ana.1".to_owned()),
        link: linked.then(|| Link {
            base_url: format!("{}/alpha", store.server_url()),
            token: store.token().to_owned(),
            store: StoreSlot::default(),
        }),
        units: Vec::new(),
        watch_presence: None,
    }
}

/// Whether any request `store` received carried `marker`.
fn sent(store: &StandIn, marker: &str) -> bool {
    store.bodies().iter().any(|(_, body)| {
        body.windows(marker.len())
            .any(|window| window == marker.as_bytes())
    })
}

/// The sync requests `store` received.
fn rounds(store: &StandIn) -> usize {
    store
        .bodies()
        .iter()
        .filter(|(request, _)| request.ends_with("/sync"))
        .count()
}

fn close(replica: &SyncularReplica) {
    Replica::close(replica);
    Replica::join(replica);
}

/// The replica file at `dir`, written by a replica of this device alone
/// (`ops` wait in its outbox) and bound to the server's log, so that a
/// linked replica's rounds push what waits.
fn written(dir: &Path, store: &StandIn, ops: Vec<RowOp>) {
    let writer = SyncularReplica::open(spec(dir, store, false)).expect("opens");
    if !ops.is_empty() {
        writer.mutate(ops).expect("commits");
    }
    close(&writer);
    keeper_testkit::bootstrapped(&dir.join("alpha.sqlite"));
}

/// A commit appended to the file while a pull-only replica holds it (by a
/// writer of its own), and every write through the pull-only replica, are
/// never sent; a replica holding a commit to send is refused to pull only
/// before any request; the wire does show a sent commit (the control).
#[test]
fn s1196_f7_a_pull_only_replica_never_sends_a_commit() {
    let deadline = Duration::from_secs(30);

    // The control: an ordinary replica's commit is seen on the wire.
    let store = StandIn::start("alpha");
    let dir = tempfile::tempdir().expect("tempdir");
    written(dir.path(), &store, vec![message("control-sent-marker")]);
    let control = SyncularReplica::open(spec(dir.path(), &store, true)).expect("opens");
    let started = Instant::now();
    while !sent(&store, "control-sent-marker") {
        assert!(
            started.elapsed() < deadline,
            "the control commit never left"
        );
        control.sync_now();
        std::thread::sleep(Duration::from_millis(20));
    }
    close(&control);

    // A replica holding a commit to send is refused before any request.
    let store = StandIn::start("alpha");
    let dir = tempfile::tempdir().expect("tempdir");
    written(dir.path(), &store, vec![message("waiting-marker")]);
    match SyncularReplica::open_pull_only(spec(dir.path(), &store, true)) {
        Err(error) => assert!(error.to_string().starts_with(PULL_ONLY), "{error}"),
        Ok(replica) => {
            close(&replica);
            panic!("a replica holding a commit to send was opened to pull only");
        }
    }
    std::thread::sleep(Duration::from_millis(300));
    assert!(store.bodies().is_empty(), "{:?}", store.bodies());

    // Opened clean: writes through it are refused, a commit appended by
    // another writer meanwhile waits unsent, and its rounds carry neither.
    let store = StandIn::start("alpha");
    let dir = tempfile::tempdir().expect("tempdir");
    written(dir.path(), &store, Vec::new());
    let keep = SyncularReplica::open_pull_only(spec(dir.path(), &store, true)).expect("opens");
    assert!(
        SyncularReplica::open_pull_only(spec(dir.path(), &store, true)).is_err(),
        "a second pull-only opening shared the state"
    );
    let refused = keep.mutate(vec![message("through-keep-marker")]);
    assert!(
        refused
            .as_ref()
            .is_err_and(|error| error.to_string().starts_with(PULL_ONLY)),
        "{refused:?}"
    );
    let other = SyncularReplica::open(spec(dir.path(), &store, false)).expect("opens");
    other
        .mutate(vec![message("appended-marker")])
        .expect("commits");
    close(&other);
    let before = rounds(&store);
    let started = Instant::now();
    while rounds(&store) < before + 1 {
        assert!(
            started.elapsed() < deadline,
            "the pull-only replica ran no round"
        );
        keep.sync_now();
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(
        !sent(&store, "through-keep-marker"),
        "a refused write was sent"
    );
    assert!(
        !sent(&store, "appended-marker"),
        "an appended commit was sent"
    );
    close(&keep);
}
