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

#[test]
fn node_context_keeps_sync_pull_only_and_restricts_commands() {
    let store = StandIn::start("alpha");
    let waiting = tempfile::tempdir().expect("state");
    written(waiting.path(), &store, vec![message("waiting")]);
    assert!(
        SyncularReplica::open_node_context(spec(waiting.path(), &store, true))
            .is_err_and(|e| e.to_string().starts_with(PULL_ONLY))
    );
    assert!(store.bodies().is_empty());

    let dir = tempfile::tempdir().expect("clean state");
    let plain = SyncularReplica::open_pull_only(spec(dir.path(), &store, false)).expect("reader");
    assert!(plain
        .remote_command("context.memory_propose", "id", json!({}))
        .is_err_and(|e| e.to_string().starts_with(PULL_ONLY)));
    close(&plain);
    drop(plain);
    let node = SyncularReplica::open_node_context(spec(dir.path(), &store, false)).expect("node");
    assert!(node
        .mutate(vec![message("through-node")])
        .is_err_and(|e| e.to_string().starts_with(PULL_ONLY)));
    for id in [
        "context.memory_review",
        "context.view_present",
        "graph.apply",
        "files.put",
        "context.memory_propose.extra",
    ] {
        assert!(
            node.remote_command(id, "id", json!({}))
                .is_err_and(|e| e.to_string().starts_with(PULL_ONLY)),
            "{id}"
        );
    }
    close(&node);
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

/// An attachment of message `message` whose body is `bytes`, and the body.
fn attachment(id: &str, message: &str, bytes: &[u8]) -> (keeper_ports::BlobBody, RowOp) {
    use sha2::Digest;
    let blob_id = format!("sha256:{:x}", sha2::Sha256::digest(bytes));
    let Value::Object(values) = json!({
        "id": id,
        "session_id": "local.1",
        "message_id": message,
        "blob_ref": format!("{{\"blobId\":\"{blob_id}\",\"byteLength\":{}}}", bytes.len()),
        "name": format!("{id}.bin"),
        "mime": "application/octet-stream",
        "size": bytes.len(),
        "created_at_ms": 1_792_000_000_000_i64,
        "author_actor": "",
        "author_client": "",
    }) else {
        unreachable!("a literal object");
    };
    (
        keeper_ports::BlobBody {
            id: blob_id,
            bytes: bytes.to_vec(),
            media_type: Some("application/octet-stream".to_owned()),
        },
        RowOp::Upsert {
            table: "attachments".to_owned(),
            values,
            base_version: None,
        },
    )
}

/// Whether `store` was asked anything about a blob: an upload grant, a
/// direct upload or a presigned `PUT` through the server.
fn blob_requests(store: &StandIn) -> Vec<String> {
    store
        .bodies()
        .into_iter()
        .map(|(request, _)| request)
        .filter(|request| request.contains("/blobs/"))
        .collect()
}

/// 119.6 re-review G2: the client re-reads the durable blob-upload queue
/// every round, so a blob another ordinary writer of the same file queues
/// after a pull-only replica opened never leaves through it — no upload
/// grant, no upload, no commit, across retried rounds — and stays queued
/// for its writer. A replica whose blob queue holds a row is refused to
/// pull only before any request. The control shows such a blob does leave
/// an ordinary replica.
#[test]
fn s1196_g2_a_pull_only_replica_never_uploads_another_writers_blob() {
    let deadline = Duration::from_secs(30);
    let body = b"another writer's attachment body".to_vec();

    // The control: an ordinary replica uploads a queued blob.
    let store = StandIn::start("alpha");
    let dir = tempfile::tempdir().expect("tempdir");
    written(dir.path(), &store, Vec::new());
    let writer = SyncularReplica::open(spec(dir.path(), &store, false)).expect("opens");
    let (blob, op) = attachment("control-attachment", "control-blob-marker", &body);
    writer
        .commit_with_blobs(vec![blob], vec![message("control-blob-marker"), op])
        .expect("commits");
    close(&writer);
    let control = SyncularReplica::open(spec(dir.path(), &store, true)).expect("opens");
    let started = Instant::now();
    while blob_requests(&store).is_empty() {
        assert!(started.elapsed() < deadline, "the control blob never left");
        control.sync_now();
        std::thread::sleep(Duration::from_millis(20));
    }
    close(&control);

    // A queued blob alone (its commit already gone) refuses the opening.
    let store = StandIn::start("alpha");
    let dir = tempfile::tempdir().expect("tempdir");
    written(dir.path(), &store, Vec::new());
    rusqlite::Connection::open(dir.path().join("alpha.sqlite"))
        .expect("opens")
        .execute(
            "INSERT INTO _syncular_blob_uploads(blob_id, media_type, created_at_ms) \
             VALUES ('sha256:00', NULL, 0)",
            [],
        )
        .expect("queues");
    match SyncularReplica::open_pull_only(spec(dir.path(), &store, true)) {
        Err(error) => assert!(error.to_string().starts_with(PULL_ONLY), "{error}"),
        Ok(replica) => {
            close(&replica);
            panic!("a replica with a queued blob was opened to pull only");
        }
    }
    std::thread::sleep(Duration::from_millis(300));
    assert!(store.bodies().is_empty(), "{:?}", store.bodies());

    // Opened clean; another writer then queues a blob and its commit.
    let store = StandIn::start("alpha");
    let dir = tempfile::tempdir().expect("tempdir");
    written(dir.path(), &store, Vec::new());
    let keep = SyncularReplica::open_pull_only(spec(dir.path(), &store, true)).expect("opens");
    let other = SyncularReplica::open(spec(dir.path(), &store, false)).expect("opens");
    let (blob, op) = attachment("late-attachment", "late-blob-marker", &body);
    let blob_id = blob.id.clone();
    other
        .commit_with_blobs(vec![blob], vec![message("late-blob-marker"), op])
        .expect("commits");
    close(&other);
    let started = Instant::now();
    while started.elapsed() < Duration::from_secs(2) {
        keep.sync_now();
        std::thread::sleep(Duration::from_millis(50));
    }
    close(&keep);
    assert_eq!(blob_requests(&store), Vec::<String>::new(), "a blob left");
    assert!(
        !sent(&store, "late-blob-marker"),
        "another writer's commit was sent"
    );
    let queued: i64 = rusqlite::Connection::open(dir.path().join("alpha.sqlite"))
        .expect("opens")
        .query_row(
            "SELECT COUNT(*) FROM _syncular_blob_uploads WHERE blob_id = ?1",
            [&blob_id],
            |row| row.get(0),
        )
        .expect("reads");
    assert_eq!(queued, 1, "the other writer's queued blob was dropped");
}
