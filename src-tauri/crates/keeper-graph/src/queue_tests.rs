//! The intent queue on disk, through restarts and every crash window it
//! owns, with a fake replica port: nothing here is sent anywhere.

use std::path::Path;

use serde_json::Map;

use super::*;
use crate::protocol::change::ChangeOp;
use keeper_ports::Source;
use keeper_ports::{Opener, ReplicaSpec};
use keeper_testkit::FakeOpener;

const SERVER: &str = "https://hq.example";
const DB: &str = "work";

fn source(dir: &Path, actor: &str, client: &str) -> Source {
    let replica = FakeOpener::default()
        .open(ReplicaSpec {
            database: DB.to_owned(),
            path: dir.join(format!("{actor}.sqlite")),
            client_id: Some(client.to_owned()),
            link: None,
            units: Vec::new(),
            watch_presence: None,
        })
        .expect("opens");
    Source {
        database: DB.to_owned(),
        replica,
        actor: actor.to_owned(),
        client: client.to_owned(),
    }
}

fn binding(server: &str, actor: &str, client: &str) -> Binding {
    Binding {
        server: server.to_owned(),
        domain: DB.to_owned(),
        actor: actor.to_owned(),
        client: client.to_owned(),
    }
}

fn path(dir: &Path) -> std::path::PathBuf {
    dir.join("ana.graph-queue")
}

fn minted(client: &GraphClient) -> Prepared {
    let change = client
        .change(
            vec![ChangeOp::CreateNode {
                id: "01JF0000000000000000000001".to_owned(),
                kind: "Concept".into(),
                title: "N".into(),
                description: None,
                properties: Map::new(),
            }],
            None,
        )
        .expect("change");
    client.mint(&change).expect("minted")
}

/// One queued change, in a fresh queue under `dir`.
fn queued(dir: &Path) -> (GraphClient, Prepared) {
    let client = GraphClient::new(source(dir, "ana", "dev1"));
    let prepared = minted(&client);
    let mut queue = GraphQueue::open(&path(dir), binding(SERVER, "ana", "dev1")).expect("opens");
    queue.enqueue(&prepared, 10).expect("queued");
    (client, prepared)
}

fn reopen(dir: &Path) -> GraphQueue {
    GraphQueue::open(&path(dir), binding(SERVER, "ana", "dev1")).expect("reopens")
}

fn payload(dir: &Path, request_id: &str) -> Option<String> {
    rusqlite::Connection::open(path(dir))
        .expect("raw")
        .query_row(
            "SELECT request_jcs FROM graph_intents WHERE request_id = ?1",
            [request_id],
            |row| row.get(0),
        )
        .expect("row")
}

fn raw(dir: &Path, sql: &str) {
    rusqlite::Connection::open(path(dir))
        .expect("raw")
        .execute_batch(sql)
        .expect("raw sql");
}

/// S08-AC1: a queued change survives a restart with the same identity,
/// payload and digest, still queued, and is rebuilt from its stored bytes.
#[test]
fn a_queued_change_survives_a_restart_unchanged() {
    let dir = tempfile::tempdir().expect("dir");
    let (_, prepared) = queued(dir.path());
    // Restart: a new client over the same identity, the queue reopened.
    let client = GraphClient::new(source(dir.path(), "ana", "dev1"));
    let mut queue = reopen(dir.path());
    let restored = queue.restore(&client, 20).expect("restores");
    assert_eq!(
        restored,
        vec![Restored::Ready {
            prepared: prepared.clone(),
            state: State::Queued
        }]
    );
    let entries = queue.entries().expect("listing");
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].request_id, prepared.request().request_id);
    assert_eq!(entries[0].state, State::Queued);
    assert_eq!(entries[0].enqueued_at_ms, 10);
}

/// A stored payload whose bytes no longer carry the stored digest is
/// corruption: refused, the row kept as it was.
#[test]
fn a_payload_that_does_not_match_its_digest_is_refused_and_kept() {
    let dir = tempfile::tempdir().expect("dir");
    let (client, prepared) = queued(dir.path());
    let id = prepared.request().request_id.clone();
    let tampered = payload(dir.path(), &id)
        .expect("payload")
        .replace("\"N\"", "\"M\"");
    rusqlite::Connection::open(path(dir.path()))
        .expect("raw")
        .execute(
            "UPDATE graph_intents SET request_jcs = ?1 WHERE request_id = ?2",
            [&tampered, &id],
        )
        .expect("tamper");
    let mut queue = reopen(dir.path());
    assert_eq!(
        queue.restore(&client, 20).expect("restores"),
        vec![Restored::Corrupt {
            request_id: id.clone()
        }]
    );
    assert_eq!(queue.entries().expect("listing")[0].state, State::Queued);
    assert_eq!(payload(dir.path(), &id), Some(tampered));
}

/// S08-AC3: an entry restored under another client is suspended — never
/// sent and never rebound, even back under its own client — and a file of
/// another server or actor refuses to open at all.
#[test]
fn another_identity_suspends_and_never_rebinds() {
    let dir = tempfile::tempdir().expect("dir");
    let (_, prepared) = queued(dir.path());
    let id = prepared.request().request_id.clone();
    let other = GraphClient::new(source(dir.path(), "ana", "dev2"));
    let mut queue =
        GraphQueue::open(&path(dir.path()), binding(SERVER, "ana", "dev2")).expect("reopens");
    assert_eq!(
        queue.restore(&other, 20).expect("restores"),
        vec![Restored::Suspended {
            request_id: id.clone()
        }]
    );
    assert_eq!(queue.entries().expect("listing")[0].state, State::Suspended);
    let original = GraphClient::new(source(dir.path(), "ana", "dev1"));
    let mut queue = reopen(dir.path());
    assert_eq!(queue.restore(&original, 30).expect("restores"), Vec::new());
    assert_eq!(
        queue.mark(&id, State::Suspended, State::Submitting, None, 31),
        Err(QueueError::Transition {
            from: State::Suspended,
            to: State::Submitting
        })
    );
    // The same domain on another server, or another actor: another file.
    assert!(matches!(
        GraphQueue::open(
            &path(dir.path()),
            binding("https://other.example", "ana", "dev1")
        ),
        Err(QueueError::ForeignFile)
    ));
    assert!(matches!(
        GraphQueue::open(&path(dir.path()), binding(SERVER, "bo", "dev1")),
        Err(QueueError::ForeignFile)
    ));
}

/// A change minted for another client is not enqueued here.
#[test]
fn a_foreign_request_is_not_enqueued() {
    let dir = tempfile::tempdir().expect("dir");
    let foreign = minted(&GraphClient::new(source(dir.path(), "ana", "dev2")));
    let mut queue =
        GraphQueue::open(&path(dir.path()), binding(SERVER, "ana", "dev1")).expect("opens");
    assert_eq!(queue.enqueue(&foreign, 1), Err(QueueError::ForeignRequest));
    assert_eq!(queue.entries().expect("listing"), Vec::new());
}

/// A failed enqueue commit is never `queued`: nothing is persisted.
#[test]
fn a_failed_enqueue_is_storage_unavailable_and_leaves_nothing() {
    let dir = tempfile::tempdir().expect("dir");
    let client = GraphClient::new(source(dir.path(), "ana", "dev1"));
    let mut queue =
        GraphQueue::open(&path(dir.path()), binding(SERVER, "ana", "dev1")).expect("opens");
    raw(
        dir.path(),
        "CREATE TRIGGER refuse BEFORE INSERT ON graph_intents \
         BEGIN SELECT RAISE(ABORT, 'disk full'); END;",
    );
    let error = queue.enqueue(&minted(&client), 1).expect_err("refused");
    assert_eq!(error.code(), "storage_unavailable");
    assert_eq!(queue.entries().expect("listing"), Vec::new());
}

/// Terminal outcome first, payload cleanup second: a crash between the two
/// leaves a terminal row with its payload, and the next open deletes it
/// before anything else; the receipt summary and binding stay.
#[test]
fn a_crash_after_the_terminal_persist_cleans_the_payload_on_the_next_open() {
    let dir = tempfile::tempdir().expect("dir");
    let (_, prepared) = queued(dir.path());
    let id = prepared.request().request_id.clone();
    {
        let mut queue = reopen(dir.path());
        queue
            .mark(&id, State::Queued, State::Submitting, None, 11)
            .expect("submitting");
        queue
            .persist_terminal(
                &id,
                State::Submitting,
                State::Accepted,
                &Resolution {
                    event_id: Some("01JF0000000000000000000009".to_owned()),
                    graph_seq: Some("7".to_owned()),
                    code: None,
                },
                12,
            )
            .expect("persisted");
        // The crash: the cleanup step never ran.
    }
    assert!(payload(dir.path(), &id).is_some());
    let queue = reopen(dir.path());
    assert_eq!(payload(dir.path(), &id), None);
    let entry = &queue.entries().expect("listing")[0];
    assert_eq!((entry.state, entry.attempts), (State::Accepted, 1));
    let (event, digest): (String, String) = rusqlite::Connection::open(path(dir.path()))
        .expect("raw")
        .query_row(
            "SELECT event_id, request_digest FROM graph_intents WHERE request_id = ?1",
            [&id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .expect("row");
    assert_eq!(event, "01JF0000000000000000000009");
    assert_eq!(digest, prepared.key().request_digest());
}

/// A failed terminal persist leaves the entry where it was, payload and
/// all, so it is resolved again after the restart under the same id.
#[test]
fn a_failed_terminal_persist_leaves_replayable_work() {
    let dir = tempfile::tempdir().expect("dir");
    let (client, prepared) = queued(dir.path());
    let id = prepared.request().request_id.clone();
    let mut queue = reopen(dir.path());
    queue
        .mark(&id, State::Queued, State::Submitting, None, 11)
        .expect("submitting");
    raw(
        dir.path(),
        "CREATE TRIGGER refuse BEFORE UPDATE ON graph_intents WHEN NEW.state = 'accepted' \
         BEGIN SELECT RAISE(ABORT, 'disk full'); END;",
    );
    let error = queue
        .resolve(
            &id,
            State::Submitting,
            State::Accepted,
            &Resolution::default(),
            12,
        )
        .expect_err("refused");
    assert_eq!(error.code(), "storage_unavailable");
    drop(queue);
    let mut queue = reopen(dir.path());
    assert_eq!(
        queue.restore(&client, 20).expect("restores"),
        vec![Restored::Ready {
            prepared,
            state: State::Submitting
        }]
    );
}

/// Only the table's transitions happen, and only from the state the entry
/// is in: no outcome without a send, no withdrawal of a request that may
/// have been sent, no acknowledgement before an outcome.
#[test]
fn only_allowed_transitions_from_the_current_state_happen() {
    let dir = tempfile::tempdir().expect("dir");
    let (_, prepared) = queued(dir.path());
    let id = prepared.request().request_id.clone();
    let mut queue = reopen(dir.path());
    let summary = Resolution::default();
    assert!(matches!(
        queue.resolve(&id, State::Queued, State::Accepted, &summary, 1),
        Err(QueueError::Transition { .. })
    ));
    assert_eq!(queue.acknowledge(&id), Err(QueueError::Open(id.clone())));
    assert!(matches!(
        queue.mark(&id, State::Unresolved, State::Submitting, None, 1),
        Err(QueueError::Moved {
            actual: State::Queued,
            ..
        })
    ));
    queue
        .mark(&id, State::Queued, State::Submitting, None, 2)
        .expect("submitting");
    queue.retry(&id, "transport", 3).expect("retried");
    assert!(matches!(
        queue.discard(&id, 4),
        Err(QueueError::Transition { .. })
    ));
    queue
        .mark(
            &id,
            State::Submitting,
            State::Unresolved,
            Some("outcome_unresolved"),
            5,
        )
        .expect("unresolved");
    queue
        .resolve(&id, State::Unresolved, State::Conflict, &summary, 6)
        .expect("conflict");
    let entry = &queue.entries().expect("listing")[0];
    assert_eq!((entry.state, entry.attempts), (State::Conflict, 2));
    queue.acknowledge(&id).expect("acknowledged");
    assert_eq!(queue.entries().expect("listing"), Vec::new());
}

/// The fence locks every open entry (identity and payload kept), and while
/// it stands nothing is enqueued, restored or listed. A locked entry is
/// never sent again, even after the fence clears; it may be discarded.
#[test]
fn a_fence_locks_open_entries_and_disclosure() {
    let dir = tempfile::tempdir().expect("dir");
    let (client, prepared) = queued(dir.path());
    let id = prepared.request().request_id.clone();
    let mut queue = reopen(dir.path());
    queue
        .persist_fence(5, FenceCause::Revocation)
        .expect("fenced");
    assert_eq!(queue.disable_open(5).expect("disabled"), 1);
    assert_eq!(queue.fence().expect("fence"), Some(FenceState::Revoked));
    assert_eq!(queue.entries(), Err(QueueError::Fenced));
    assert_eq!(queue.restore(&client, 6), Err(QueueError::Fenced));
    assert_eq!(queue.enqueue(&minted(&client), 6), Err(QueueError::Fenced));
    assert_eq!(
        queue.counts().expect("counts"),
        BTreeMap::from([(State::Disabled, 1)])
    );
    assert!(payload(dir.path(), &id).is_some());
    queue.mark_purged(7).expect("purged");
    assert_eq!(queue.fence().expect("fence"), Some(FenceState::Purged));
    let fence = queue.fence_row().expect("fence").expect("one stands");
    assert!(queue.clear_fence(&fence).expect("cleared"));
    assert_eq!(queue.fence().expect("fence"), None);
    assert!(matches!(
        queue.mark(&id, State::Disabled, State::Submitting, None, 8),
        Err(QueueError::Transition { .. })
    ));
    queue.discard(&id, 9).expect("withdrawn");
    assert_eq!(payload(dir.path(), &id), None);
}

/// The last read authority is one row, replaced by each successful answer.
#[test]
fn the_read_authority_row_is_replaced_whole() {
    let dir = tempfile::tempdir().expect("dir");
    let queue = reopen(dir.path());
    assert_eq!(queue.authority().expect("row"), None);
    let authority = |epoch: &str| Authority {
        epoch: epoch.to_owned(),
        digest: "a".repeat(64),
    };
    queue
        .record_authority(&authority("1"), 100)
        .expect("recorded");
    queue
        .record_authority(&authority("2"), 200)
        .expect("recorded");
    assert_eq!(
        queue.authority().expect("row"),
        Some(AuthorityRow {
            authority: authority("2"),
            observed_at_ms: 200
        })
    );
}

/// Dropping a future row drops only that row: an answer kept meanwhile
/// stays; the dropped one stays dropped across a reopen.
#[test]
fn invalidating_drops_only_the_row_found_in_the_future() {
    let dir = tempfile::tempdir().expect("dir");
    let queue = reopen(dir.path());
    let authority = Authority {
        epoch: "1".to_owned(),
        digest: "a".repeat(64),
    };
    queue.record_authority(&authority, 500).expect("recorded");
    queue.record_authority(&authority, 600).expect("recorded");
    queue.invalidate_authority(500).expect("no-op");
    assert_eq!(
        queue
            .authority()
            .expect("row")
            .map(|row| row.observed_at_ms),
        Some(600)
    );
    queue.invalidate_authority(600).expect("dropped");
    drop(queue);
    assert_eq!(reopen(dir.path()).authority().expect("row"), None);
}

/// Counts by state across a server's queue files, read before the server's
/// directory is deleted.
#[test]
fn counts_cover_every_queue_file_of_a_server() {
    let dir = tempfile::tempdir().expect("dir");
    let server = keeper_ports::server::ServerUrl::parse(SERVER)
        .expect("url")
        .expect("server");
    let server_dir = dir
        .path()
        .join("hq")
        .join("servers")
        .join(server.dir_name());
    for actor in ["ana", "bo"] {
        let replica = server_dir.join(DB).join(format!("{actor}.sqlite"));
        let file = crate::queue::beside(&replica, actor);
        let graph = GraphClient::new(source(dir.path(), actor, "dev1"));
        let mut queue = GraphQueue::open(&file, binding(SERVER, actor, "dev1")).expect("opens");
        queue.enqueue(&minted(&graph), 1).expect("queued");
    }
    let (counts, unreadable) = counts_under(&server_dir);
    assert_eq!(counts, BTreeMap::from([(State::Queued, 2)]));
    assert_eq!(unreadable, 0);
}

const APPROVAL: &str = "01JF00000000000000000000A1";
const CONTEXT: &str = "01JF00000000000000000000C1";

/// An agent instance's client over `source`'s port, under its context.
fn agent_client(dir: &Path) -> GraphClient {
    let source = source(dir, "agent-1", "inst-1");
    let writer = crate::write::Writer::of(&source);
    GraphClient::over(
        std::sync::Arc::new(source),
        &writer,
        crate::write::Caller::Agent {
            context_id: CONTEXT.to_owned(),
        },
    )
}

fn agent_minted(client: &GraphClient, approval: &str) -> Prepared {
    let change = crate::protocol::change::Change::new(
        vec![ChangeOp::CreateNode {
            id: "01JF0000000000000000000002".to_owned(),
            kind: "Concept".into(),
            title: "A".into(),
            description: None,
            properties: Map::new(),
        }],
        Some(approval.to_owned()),
        None,
        keeper_graph_protocol::tag::normalise,
    )
    .expect("change");
    client.mint(&change).expect("minted")
}

fn agent_queue(dir: &Path) -> GraphQueue {
    GraphQueue::open(&path(dir), binding(SERVER, "agent-1", "inst-1")).expect("opens")
}

fn state_of(dir: &Path, request_id: &str) -> String {
    rusqlite::Connection::open(path(dir))
        .expect("raw")
        .query_row(
            "SELECT state FROM graph_intents WHERE request_id = ?1",
            [request_id],
            |row| row.get(0),
        )
        .expect("row")
}

/// CC-14: an agent request is only ever persisted bound to the approval it
/// names, with its context; anything else refuses and persists nothing.
#[test]
fn an_agent_request_is_persisted_only_bound_to_its_approval() {
    let dir = tempfile::tempdir().expect("dir");
    let client = agent_client(dir.path());
    let mut queue = agent_queue(dir.path());
    let prepared = agent_minted(&client, APPROVAL);
    assert_eq!(
        queue.enqueue(&prepared, 1),
        Err(QueueError::Unbound),
        "a plain enqueue never takes an agent's request"
    );
    assert_eq!(
        queue.enqueue_for_approval(&prepared, "01JF00000000000000000000A9", "row-1", 1),
        Err(QueueError::Unbound),
        "another approval than the payload names"
    );
    assert_eq!(
        queue.enqueue_for_approval(&prepared, APPROVAL, "", 1),
        Err(QueueError::Unbound),
        "no tool-call row"
    );
    let person = GraphClient::new(source(dir.path(), "agent-1", "inst-1"));
    assert_eq!(
        queue.enqueue_for_approval(&minted(&person), APPROVAL, "row-1", 1),
        Err(QueueError::Unbound),
        "a person's request has no approval to bind"
    );
    assert!(queue.entries().expect("listing").is_empty());
    let args = queue
        .enqueue_for_approval(&prepared, APPROVAL, "row-1", 1)
        .expect("bound");
    assert_eq!(args, bound_args(DB, &prepared).expect("args"));
    let parsed: serde_json::Value = serde_json::from_str(&args).expect("json");
    assert_eq!(parsed["domain"], DB);
    assert_eq!(parsed["request"]["context_id"], CONTEXT);
    assert_eq!(parsed["request"]["payload"]["approval_id"], APPROVAL);
    assert_eq!(
        queue.bound(&prepared.request().request_id).expect("bound"),
        Some(Bound {
            approval_id: APPROVAL.to_owned(),
            tool_call_id: "row-1".to_owned(),
            bound_args: Some(args),
        })
    );
    assert_eq!(
        state_of(dir.path(), &prepared.request().request_id),
        "awaiting_approval"
    );
}

/// CC-14 step 5: an approved entry is sent exactly as stored only when the
/// call's frozen arguments are the bound ones; modified arguments suspend
/// it, never sent.
#[test]
fn an_approval_sends_only_the_frozen_request() {
    let dir = tempfile::tempdir().expect("dir");
    let client = agent_client(dir.path());
    let mut queue = agent_queue(dir.path());
    let prepared = agent_minted(&client, APPROVAL);
    let id = prepared.request().request_id.clone();
    let args = queue
        .enqueue_for_approval(&prepared, APPROVAL, "row-1", 1)
        .expect("bound");
    // The same bytes, reformatted, are the same arguments.
    let spaced = serde_json::to_string_pretty(
        &serde_json::from_str::<serde_json::Value>(&args).expect("json"),
    )
    .expect("pretty");
    assert_eq!(
        queue.approve(&client, &id, &spaced, 2),
        Ok(Approved::Send(prepared))
    );
    assert_eq!(state_of(dir.path(), &id), "submitting");
    // Approved once: a second approval of it is refused.
    assert!(matches!(
        queue.approve(&client, &id, &args, 3),
        Err(QueueError::Moved { .. })
    ));
}

/// Modified frozen arguments (another title, unreadable, another context
/// or another approval in the row): suspended, never sent, and a suspended
/// entry is never approved again.
#[test]
fn modified_arguments_suspend_the_entry() {
    let dir = tempfile::tempdir().expect("dir");
    let client = agent_client(dir.path());
    let mut queue = agent_queue(dir.path());
    let mutations: [fn(&str) -> String; 4] = [
        |args| args.replace("\"title\":\"A\"", "\"title\":\"B\""),
        |_| "not json".to_owned(),
        |args| args.replace(CONTEXT, "01JF00000000000000000000C2"),
        |args| args.replace(APPROVAL, "01JF00000000000000000000A9"),
    ];
    for (n, mutate) in mutations.into_iter().enumerate() {
        let prepared = agent_minted(&client, APPROVAL);
        let id = prepared.request().request_id.clone();
        let args = queue
            .enqueue_for_approval(&prepared, APPROVAL, &format!("row-{n}"), 1)
            .expect("bound");
        let frozen = mutate(&args);
        assert_ne!(frozen, args, "mutation {n}");
        assert_eq!(
            queue.approve(&client, &id, &frozen, 2),
            Ok(Approved::Suspended),
            "mutation {n}"
        );
        assert_eq!(state_of(dir.path(), &id), "suspended");
        assert!(queue.approve(&client, &id, &args, 3).is_err());
    }
}

/// T0-HQ restart: an agent entry never sent ends `refused_locally` (payload
/// deleted); one that may have been sent becomes `unresolved`, never
/// refused; a person's entries are untouched.
#[test]
fn an_agent_restart_refuses_only_what_was_never_sent() {
    let dir = tempfile::tempdir().expect("dir");
    let client = agent_client(dir.path());
    let mut queue = agent_queue(dir.path());
    let waiting = agent_minted(&client, APPROVAL);
    let sent = agent_minted(&client, "01JF00000000000000000000A2");
    let visible = agent_minted(&client, "01JF00000000000000000000A3");
    for (prepared, row) in [(&waiting, "r1"), (&sent, "r2"), (&visible, "r3")] {
        queue
            .enqueue_for_approval(
                prepared,
                prepared.request().payload["approval_id"]
                    .as_str()
                    .unwrap_or_default(),
                row,
                1,
            )
            .expect("bound");
    }
    for prepared in [&sent, &visible] {
        let id = &prepared.request().request_id;
        let args = queue
            .bound(id)
            .expect("bound")
            .and_then(|b| b.bound_args)
            .unwrap_or_default();
        queue.approve(&client, id, &args, 2).expect("approved");
    }
    queue
        .mark(
            &visible.request().request_id,
            State::Submitting,
            State::PendingVisibility,
            None,
            3,
        )
        .expect("applied");
    assert_eq!(queue.incarnation_ended(4), Ok((1, 2)));
    assert_eq!(
        state_of(dir.path(), &waiting.request().request_id),
        "refused_locally"
    );
    assert_eq!(payload(dir.path(), &waiting.request().request_id), None);
    for prepared in [&sent, &visible] {
        assert_eq!(
            state_of(dir.path(), &prepared.request().request_id),
            "unresolved"
        );
        assert!(payload(dir.path(), &prepared.request().request_id).is_some());
    }
    // An entry that may have been sent is never refused on this device.
    assert!(matches!(
        queue.refuse_locally(&sent.request().request_id, "context_ended", 5),
        Err(QueueError::Transition { .. })
    ));
}

/// A person's queue is never touched by an agent restart, and a person's
/// queued entry may be refused locally only while never sent.
#[test]
fn a_persons_entries_survive_an_agent_restart() {
    let dir = tempfile::tempdir().expect("dir");
    let (_, prepared) = queued(dir.path());
    let mut queue = reopen(dir.path());
    assert_eq!(queue.incarnation_ended(5), Ok((0, 0)));
    assert_eq!(
        state_of(dir.path(), &prepared.request().request_id),
        "queued"
    );
    queue
        .refuse_locally(&prepared.request().request_id, "context_ended", 6)
        .expect("never sent");
    assert_eq!(payload(dir.path(), &prepared.request().request_id), None);
}

/// An entry that may have been sent (`submitting`, `pending_visibility`,
/// `unresolved`) is never refused on this device, whatever ended its
/// context; it stays where it is.
#[test]
fn an_entry_that_may_have_been_sent_is_never_refused_locally() {
    let dir = tempfile::tempdir().expect("dir");
    let (_, prepared) = queued(dir.path());
    let id = prepared.request().request_id.clone();
    let mut queue = reopen(dir.path());
    for (from, to) in [
        (State::Queued, State::Submitting),
        (State::Submitting, State::PendingVisibility),
        (State::PendingVisibility, State::Unresolved),
    ] {
        queue.mark(&id, from, to, None, 2).expect("moved");
        assert!(
            matches!(
                queue.refuse_locally(&id, "context_ended", 3),
                Err(QueueError::Transition { .. })
            ),
            "{to:?}"
        );
        assert_eq!(state_of(dir.path(), &id), to.as_str());
    }
}

/// A version-1 file (before the approval binding) opens as version 2 with
/// its entries kept.
#[test]
fn a_version_one_file_is_migrated_in_place() {
    let dir = tempfile::tempdir().expect("dir");
    let (_, prepared) = queued(dir.path());
    raw(
        dir.path(),
        "CREATE TABLE v1 AS SELECT request_id, server, domain, actor, client, descriptor, \
         version, context_id, request_jcs, request_digest, state, attempts, last_cause, \
         event_id, graph_seq, outcome_code, enqueued_at, updated_at FROM graph_intents; \
         DROP TABLE graph_intents; ALTER TABLE v1 RENAME TO graph_intents; \
         PRAGMA user_version = 1;",
    );
    let client = GraphClient::new(source(dir.path(), "ana", "dev1"));
    let mut queue = reopen(dir.path());
    assert_eq!(
        queue.restore(&client, 7).expect("restores"),
        vec![Restored::Ready {
            prepared: prepared.clone(),
            state: State::Queued
        }]
    );
    assert_eq!(queue.bound(&prepared.request().request_id), Ok(None));
}

/// A fenced queue discloses no frozen request: `bound` refuses, also on a
/// file reopened after the fence was persisted (112.1 r1 BLOCKING-4).
#[test]
fn a_fenced_queue_never_discloses_bound_arguments() {
    let dir = tempfile::tempdir().expect("dir");
    let client = agent_client(dir.path());
    let prepared = agent_minted(&client, APPROVAL);
    let id = prepared.request().request_id.clone();
    let mut queue = agent_queue(dir.path());
    queue
        .enqueue_for_approval(&prepared, APPROVAL, "row-1", 1)
        .expect("bound");
    queue
        .persist_fence(2, FenceCause::Revocation)
        .expect("fenced");
    assert_eq!(queue.bound(&id), Err(QueueError::Fenced));
    drop(queue);
    let reopened = agent_queue(dir.path());
    assert_eq!(reopened.bound(&id), Err(QueueError::Fenced));
}

/// A version-1 file whose migration was cut after its first `ALTER` (an
/// earlier build committed them one by one) opens as version 2, its
/// entries kept; a migration is one transaction with its version bump
/// (112.1 r1 LOW-1).
#[test]
fn an_interrupted_migration_reopens() {
    let dir = tempfile::tempdir().expect("dir");
    let (_, prepared) = queued(dir.path());
    raw(
        dir.path(),
        "CREATE TABLE v1 AS SELECT request_id, server, domain, actor, client, descriptor, \
         version, context_id, request_jcs, request_digest, state, attempts, last_cause, \
         event_id, graph_seq, outcome_code, enqueued_at, updated_at FROM graph_intents; \
         DROP TABLE graph_intents; ALTER TABLE v1 RENAME TO graph_intents; \
         PRAGMA user_version = 1; \
         ALTER TABLE graph_intents ADD COLUMN approval_id TEXT;",
    );
    let client = GraphClient::new(source(dir.path(), "ana", "dev1"));
    let mut queue = reopen(dir.path());
    assert_eq!(
        queue.restore(&client, 7).expect("restores"),
        vec![Restored::Ready {
            prepared: prepared.clone(),
            state: State::Queued
        }]
    );
    assert_eq!(queue.bound(&prepared.request().request_id), Ok(None));
    drop(queue);
    reopen(dir.path());
}

/// A version-2 file's fence (before its cause was kept) reopens as a
/// `revocation` fence, the stricter cause, with its state and time kept;
/// a file cut after its `ALTER` but before the version bump reopens too
/// (owner decision 2026-11-12, H3).
#[test]
fn a_version_two_fence_reopens_as_a_revocation() {
    for half_migrated in [false, true] {
        let dir = tempfile::tempdir().expect("dir");
        drop(queued(dir.path()));
        let cause = if half_migrated {
            ", cause TEXT NOT NULL DEFAULT 'revocation'"
        } else {
            ""
        };
        raw(
            dir.path(),
            &format!(
                "DROP TABLE graph_fence; \
                 CREATE TABLE graph_fence(only INTEGER PRIMARY KEY CHECK (only = 1), \
                 state TEXT NOT NULL CHECK (state IN ('revoked', 'purged')), \
                 fenced_at INTEGER NOT NULL, updated_at INTEGER NOT NULL{cause}); \
                 INSERT INTO graph_fence(only, state, fenced_at, updated_at) \
                 VALUES (1, 'purged', 5, 6); \
                 PRAGMA user_version = 2;"
            ),
        );
        let queue = reopen(dir.path());
        assert_eq!(
            queue.fence_row().expect("fence"),
            Some(Fence {
                state: FenceState::Purged,
                cause: FenceCause::Revocation,
                fenced_at: 5,
            }),
            "half-migrated {half_migrated}"
        );
        drop(queue);
        assert_eq!(
            reopen(dir.path()).fence_cause().expect("cause"),
            Some(FenceCause::Revocation)
        );
    }
}

/// The fence's cause is kept across a restart and only escalates: a
/// credential signal never downgrades a revocation fence, and a revocation
/// over a credential fence makes it a revocation fence, `revoked` again
/// and set anew (owner decision 2026-11-12, H3).
#[test]
fn the_fence_cause_survives_a_restart_and_only_escalates() {
    let dir = tempfile::tempdir().expect("dir");
    drop(queued(dir.path()));
    let queue = reopen(dir.path());
    queue
        .persist_fence(5, FenceCause::Credential)
        .expect("fenced");
    queue
        .persist_fence(6, FenceCause::Credential)
        .expect("again");
    queue.mark_purged(7).expect("purged");
    drop(queue);
    let queue = reopen(dir.path());
    assert_eq!(
        queue.fence_row().expect("fence"),
        Some(Fence {
            state: FenceState::Purged,
            cause: FenceCause::Credential,
            fenced_at: 5,
        })
    );
    queue
        .persist_fence(8, FenceCause::Revocation)
        .expect("escalated");
    let escalated = Fence {
        state: FenceState::Revoked,
        cause: FenceCause::Revocation,
        fenced_at: 8,
    };
    assert_eq!(queue.fence_row().expect("fence"), Some(escalated));
    queue
        .persist_fence(9, FenceCause::Credential)
        .expect("no downgrade");
    queue
        .persist_fence(10, FenceCause::Revocation)
        .expect("idempotent");
    drop(queue);
    let queue = reopen(dir.path());
    assert_eq!(queue.fence_row().expect("fence"), Some(escalated));
    // A clear for the fence as it was read before the escalation removes
    // nothing.
    let stale = Fence {
        state: FenceState::Purged,
        cause: FenceCause::Credential,
        fenced_at: 5,
    };
    assert!(!queue.clear_fence(&stale).expect("cleared nothing"));
    assert_eq!(queue.fence_row().expect("fence"), Some(escalated));
}

/// A resume sends only what nothing is known of: never after
/// `outcome_unresolved` or from `unresolved` (lookup only), never on
/// `graph_unavailable` (its back-off), never an agent's request that may
/// have been sent (112.1 r1 BLOCKING-3).
#[test]
fn a_resume_sends_only_what_nothing_is_known_of() {
    let pending = |cause| GraphOutcome::Pending { cause };
    let no_attempt = pending(PendingCause::NoAttempt);
    let transport = pending(PendingCause::Transport);
    for (from, looked, settled, agent, sends) in [
        (State::Queued, &no_attempt, State::Queued, false, true),
        (State::Queued, &transport, State::Queued, false, true),
        (
            State::Submitting,
            &transport,
            State::Submitting,
            false,
            true,
        ),
        (
            State::Submitting,
            &no_attempt,
            State::Submitting,
            true,
            false,
        ),
        (
            State::Unresolved,
            &transport,
            State::Unresolved,
            false,
            false,
        ),
        (
            State::Unresolved,
            &no_attempt,
            State::Unresolved,
            false,
            false,
        ),
        (
            State::Submitting,
            &pending(PendingCause::Unresolved),
            State::Unresolved,
            false,
            false,
        ),
        (
            State::Queued,
            &pending(PendingCause::Unavailable),
            State::Queued,
            false,
            false,
        ),
        (State::Disabled, &no_attempt, State::Disabled, false, false),
    ] {
        assert_eq!(
            resume_sends(from, looked, settled, agent),
            sends,
            "{from:?} {looked:?} agent {agent}"
        );
    }
}

/// keeper's own window reads a person's waiting edit with its change, across
/// a restart; once resolved it keeps only the outcome (its graph position),
/// never the payload.
#[test]
fn a_person_s_intents_carry_their_change_until_resolved() {
    let dir = tempfile::tempdir().expect("dir");
    let (_, prepared) = queued(dir.path());
    let id = prepared.request().request_id.clone();
    let mut queue = reopen(dir.path());
    let intents = queue.intents().expect("intents");
    assert_eq!(intents.len(), 1);
    assert_eq!(intents[0].state, State::Queued);
    assert_eq!(
        intents[0].payload.as_ref(),
        Some(&prepared.request().payload)
    );
    queue
        .mark(&id, State::Queued, State::Submitting, Some("sent"), 11)
        .expect("sent");
    queue
        .resolve(
            &id,
            State::Submitting,
            State::Accepted,
            &Resolution {
                event_id: Some("E1".to_owned()),
                graph_seq: Some("42".to_owned()),
                code: None,
            },
            12,
        )
        .expect("resolved");
    let intents = reopen(dir.path()).intents().expect("intents");
    assert_eq!(intents[0].state, State::Accepted);
    assert_eq!(intents[0].graph_seq.as_deref(), Some("42"));
    assert!(intents[0].payload.is_none());
}

/// Journey story 1.2: a change that joins waiting edits is kept and they
/// are withdrawn in one step.
#[test]
fn enqueue_replacing_withdraws_the_joined_and_inserts_in_one_step() {
    let dir = tempfile::tempdir().expect("dir");
    let (client, first) = queued(dir.path());
    let second = minted(&client);
    let mut queue = reopen(dir.path());
    queue.enqueue(&second, 11).expect("queued");
    let joining = minted(&client);
    let (a, b) = (
        first.request().request_id.clone(),
        second.request().request_id.clone(),
    );
    queue
        .enqueue_replacing(&joining, &[a.as_str(), b.as_str()], 12)
        .expect("kept");
    let joining_id = joining.request().request_id.clone();
    assert_eq!(queue.state_of(&a).expect("a"), State::Withdrawn);
    assert_eq!(queue.state_of(&b).expect("b"), State::Withdrawn);
    assert_eq!(queue.state_of(&joining_id).expect("new"), State::Queued);
    assert_eq!(
        payload(dir.path(), &a),
        None,
        "a withdrawn payload is deleted"
    );
    assert!(payload(dir.path(), &joining_id).is_some());
}

/// A joined edit the send driver took meanwhile refuses it all: nothing is
/// inserted and nothing withdrawn.
#[test]
fn enqueue_replacing_refuses_whole_when_a_joined_edit_was_taken() {
    let dir = tempfile::tempdir().expect("dir");
    let (client, first) = queued(dir.path());
    let second = minted(&client);
    let mut queue = reopen(dir.path());
    queue.enqueue(&second, 11).expect("queued");
    let (a, b) = (
        first.request().request_id.clone(),
        second.request().request_id.clone(),
    );
    queue
        .mark(&b, State::Queued, State::Submitting, Some("sent"), 12)
        .expect("taken");
    let joining = minted(&client);
    let error = queue
        .enqueue_replacing(&joining, &[a.as_str(), b.as_str()], 13)
        .expect_err("refused");
    assert!(
        matches!(&error, QueueError::Moved { request_id, actual: State::Submitting, .. } if *request_id == b),
        "{error:?}"
    );
    assert_eq!(
        queue.state_of(&a).expect("a"),
        State::Queued,
        "not withdrawn"
    );
    assert_eq!(queue.state_of(&b).expect("b"), State::Submitting);
    assert!(matches!(
        queue.state_of(&joining.request().request_id),
        Err(QueueError::Unknown(_))
    ));
}

/// A replaced entry awaiting its approval (an agent's) is never withdrawn
/// here: it refuses it all, nothing inserted, nothing withdrawn.
#[test]
fn enqueue_replacing_never_withdraws_an_entry_awaiting_approval() {
    let dir = tempfile::tempdir().expect("dir");
    let client = agent_client(dir.path());
    let mut queue = agent_queue(dir.path());
    let waiting = agent_minted(&client, APPROVAL);
    queue
        .enqueue_for_approval(&waiting, APPROVAL, "row-1", 1)
        .expect("bound");
    let waiting_id = waiting.request().request_id.clone();
    let person = GraphClient::new(source(dir.path(), "agent-1", "inst-1"));
    let joining = minted(&person);
    let error = queue
        .enqueue_replacing(&joining, &[waiting_id.as_str()], 2)
        .expect_err("refused");
    assert!(
        matches!(
            &error,
            QueueError::Moved {
                actual: State::AwaitingApproval,
                ..
            }
        ),
        "{error:?}"
    );
    assert_eq!(state_of(dir.path(), &waiting_id), "awaiting_approval");
    assert!(matches!(
        queue.state_of(&joining.request().request_id),
        Err(QueueError::Unknown(_))
    ));
}

/// What an edit undid is withdrawn with nothing in its place, by the same rule:
/// all of it, or none when the send driver took one.
#[test]
fn withdraw_takes_back_all_or_nothing() {
    let dir = tempfile::tempdir().expect("dir");
    let (client, first) = queued(dir.path());
    let second = minted(&client);
    let mut queue = reopen(dir.path());
    queue.enqueue(&second, 11).expect("queued");
    let (a, b) = (
        first.request().request_id.clone(),
        second.request().request_id.clone(),
    );
    queue
        .mark(&b, State::Queued, State::Submitting, Some("sent"), 12)
        .expect("taken");
    let error = queue
        .withdraw(&[a.as_str(), b.as_str()], 13)
        .expect_err("refused");
    assert!(
        matches!(&error, QueueError::Moved { request_id, .. } if *request_id == b),
        "{error:?}"
    );
    assert_eq!(queue.state_of(&a).expect("a"), State::Queued);
    queue.withdraw(&[a.as_str()], 14).expect("withdrawn");
    assert_eq!(queue.state_of(&a).expect("a"), State::Withdrawn);
    assert_eq!(payload(dir.path(), &a), None);
    let counts = queue.counts().expect("counts");
    assert_eq!(counts.get(&State::Queued), None, "nothing in its place");
}

/// E09-REQ-18 (graph-modules): two devices name two versions of one file at once.
/// Each names the revision of the node it saw, so the one that arrives second is
/// refused by it, says so, and holds the place of nothing; asked for again it is
/// planned over what the first one left, and both names stand.
#[cfg(feature = "module")]
#[test]
fn two_devices_that_name_versions_at_once_lose_no_name() {
    use crate::ui::{intent_sentence, plan_version, Graph, Overlay};
    use keeper_graph_api::GraphVersionEditVm;
    use keeper_ports::{Replica as _, RowOp};
    use keeper_replica::SyncularReplica;
    use serde_json::{json, Value};

    const NODE: &str = "01JF0000000000000000000001";
    const ENTRY: &str = "01JENTRY000000000000000001";
    let dir = tempfile::tempdir().expect("dir");
    let stamp = |mut values: Value| {
        for key in ["created_event_id", "updated_event_id"] {
            values[key] = json!("e");
        }
        values["author_actor"] = json!("server");
        values["author_client"] = json!("server");
        values.as_object().cloned().expect("a row")
    };
    let upsert = |table: &str, values: Value| RowOp::Upsert {
        table: table.to_owned(),
        values: stamp(values),
        base_version: None,
    };
    let node = |id: &str, kind: &str, properties: &Value, revision: u32| {
        upsert(
            "kg_nodes",
            json!({"graph": DB, "id": id, "kind": kind, "title": "Offer", "description": null,
                   "description_source_id": null, "properties": properties.to_string(),
                   "lifecycle": "active", "merged_into_id": null,
                   "revision": revision.to_string(), "lifecycle_revision": "1"}),
        )
    };
    let file = json!({"$locator": {"kind": "internal", "management": "managed",
        "locator": format!("files:{DB}/{ENTRY}"), "selector": null, "version": null,
        "format": null}});
    let known = json!({"$definition": {"defines": "keeper:versions", "of": "property",
        "status": "active"}});
    let device = |name: &str| {
        let replica = SyncularReplica::open(ReplicaSpec {
            database: DB.to_owned(),
            path: dir.path().join(name),
            client_id: Some(name.to_owned()),
            link: None,
            units: Vec::new(),
            watch_presence: None,
        });
        let replica = replica.expect("opens");
        let entry = json!({"id": ENTRY, "domain": DB, "drive_key": "work/main",
            "parent_id": ENTRY, "name": "offer.md", "name_fold": "offer.md", "kind": "file",
            "content_id": null, "size": 1, "media_type": null, "mtime_ms": 1, "mode": "normal",
            "revision": "9", "lifecycle": "live", "updated_seq": "1"});
        let bound = json!({"entry_id": ENTRY, "graph": DB, "node_id": NODE,
            "node_kind": "Resource"});
        let mut bound = upsert("kg_file_refs", bound);
        if let RowOp::Upsert { values, .. } = &mut bound {
            values.retain(|key, _| !key.ends_with("_event_id") && !key.starts_with("author_"));
        }
        replica
            .mutate(vec![
                node(NODE, "Resource", &file, 4),
                node("01JF0000000000000000000002", "Vocabulary", &known, 1),
                upsert("files_entries", entry),
                bound,
            ])
            .expect("seeded");
        replica
    };
    let (one, two) = (device("one"), device("two"));
    let named = |replica: &SyncularReplica, revision: &str, name: &str| {
        let edit = GraphVersionEditVm::Name {
            entry_id: ENTRY.to_owned(),
            revision: revision.to_owned(),
            name: Some(name.to_owned()),
        };
        let graph = Graph::new(replica, DB);
        let mut mint = || panic!("the file has its node");
        plan_version(&graph, &Overlay::empty(), &edit, &mut mint).expect("planned")
    };
    // The server: a change over another revision than the node has now is refused.
    let mut held = (4_u32, file.clone());
    let mut send = |change: &crate::protocol::change::Change| -> bool {
        let [ChangeOp::UpdateNode {
            expected_revision,
            set_properties,
            ..
        }] = change.ops()
        else {
            panic!("one change of the node: {change:?}");
        };
        if *expected_revision != held.0.to_string() {
            return false;
        }
        held.0 += 1;
        for (key, value) in set_properties {
            held.1[key] = value.clone();
        }
        true
    };

    let first = named(&one, "3", "sent");
    let second = named(&two, "5", "signed");
    assert!(send(&first.change));
    assert!(!send(&second.change), "refused by the node's revision");
    let (tone, sentence) = intent_sentence(State::Conflict, Some("revision_conflict"));
    assert_eq!(tone, "conflict");
    assert!(sentence.contains("make it again"), "{sentence}");

    // The first one's rows arrive, and the person asks again.
    let mut after = file.clone();
    after["keeper:versions"] = json!([{"revision": "3", "name": "sent"}]);
    two.mutate(vec![node(NODE, "Resource", &after, 5)])
        .expect("arrived");
    assert!(send(&named(&two, "5", "signed").change));
    assert_eq!(
        held.1["keeper:versions"],
        json!([{"revision": "3", "name": "sent"}, {"revision": "5", "name": "signed"}])
    );
}

#[cfg(feature = "module")]
#[test]
fn readonly_overlay_reads_existing_queue_without_wal_or_file_writes() {
    use crate::ui::Graph;

    let dir = tempfile::tempdir().expect("dir");
    let src = source(dir.path(), "ana", "dev1");
    let client = GraphClient::new(src.clone());
    let prepared = minted(&client);
    let queue_path = crate::ui::queue_file(dir.path(), DB);
    {
        let mut queue =
            GraphQueue::open(&queue_path, binding(SERVER, "ana", "dev1")).expect("opens");
        queue.enqueue(&prepared, 42).expect("queued");
    }
    // Checkpoint and switch to DELETE journal mode so there are no `-wal`/`-shm`
    // sidecars on disk; a read-only overlay read must neither recreate WAL sidecars
    // nor modify the file's bytes.
    {
        let conn = rusqlite::Connection::open(&queue_path).expect("raw");
        conn.query_row("PRAGMA journal_mode = DELETE", [], |_| Ok(()))
            .expect("delete mode");
    }
    let wal_path = queue_path.with_extension("graph-queue-wal");
    let shm_path = queue_path.with_extension("graph-queue-shm");
    assert!(!wal_path.exists() && !shm_path.exists());
    let before_bytes = std::fs::read(&queue_path).expect("queue bytes before");

    let intents = GraphQueue::read_intents_readonly(&queue_path, binding(SERVER, "ana", "dev1"))
        .expect("readonly intents");
    assert_eq!(intents.len(), 1);
    assert_eq!(intents[0].request_id, prepared.request().request_id);
    assert_eq!(intents[0].state, State::Queued);

    let graph = Graph::new(src.replica.as_ref(), DB);
    let overlay = crate::river::overlay(&graph, &src, dir.path(), SERVER);
    assert!(overlay.unreadable.is_none());
    let shown = crate::ui::node_vm(&graph, &overlay, "01JF0000000000000000000001", &|_| None)
        .expect("node_vm");
    assert!(
        shown.is_some(),
        "overlay surfaces the queued node via read-only queue read"
    );
    assert!(
        !wal_path.exists() && !shm_path.exists(),
        "read-only overlay must not create WAL/SHM sidecars"
    );
    assert_eq!(
        std::fs::read(&queue_path).expect("queue bytes after"),
        before_bytes,
        "read-only overlay must not modify the queue file"
    );

    // Foreign binding still refuses with ForeignFile (`foreign_request`).
    assert_eq!(
        GraphQueue::read_intents_readonly(&queue_path, binding(SERVER, "bob", "dev1")),
        Err(QueueError::ForeignFile)
    );
}
