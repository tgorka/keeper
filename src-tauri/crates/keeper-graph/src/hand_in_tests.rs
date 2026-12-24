//! What an agent handed in and its person approved here (D-80), over the drive of
//! [`super::shaped`] with a `review` folder: when the tie is made, what is in it, and
//! that it is made once, by one change.

use keeper_runtime_api::{DomainRef, Door, FileAt, ProposalMade};

use super::*;
use crate::hand_in::{approved, note_approval};
use crate::river_tests::{edge, node};
use crate::wire_host::{read_record, record_proposal};

const REVIEW: u32 = 15;
/// The file the hand-in makes, and the node the import gives it.
const RESULT: u32 = E + 210;
const IMPORTED: u32 = 16;
const PROPOSAL: &str = "01JP0000000000000000000001";

fn connected() -> World {
    answering(Box::new(serve))
}

/// The drive before a server that does `answer`.
fn answering(answer: Serve) -> World {
    let dir = tempdir().expect("dir");
    let replica = open(dir.path());
    seeded(&replica);
    shaped(&replica, &["ana"]);
    let mut recording = Recording::new(Arc::clone(&replica), LinkState::Connected);
    recording.directories = vec![DB.to_owned()];
    recording.serve = Some(answer);
    // A receipt that comes later counts only while the person may still read here.
    recording.answers = Some(Box::new(|question, _| {
        let may = json!({"domain": DB, "authority": {"epoch": "1", "digest": "ab".repeat(32)}});
        match question {
            "graph.read_status" => vec![may.as_object().cloned().expect("a row")],
            _ => Vec::new(),
        }
    }));
    let w = composed(dir, replica, recording, kinds("personal"));
    let rows = vec![
        node(REVIEW, "Collection", "review", folder(REVIEW)),
        reference(REVIEW, "Collection"),
        entry(E + REVIEW, E + HERE, "review", "dir", "live"),
    ];
    w.replica.mutate(rows).expect("a review folder");
    w
}

/// The proposal's row as a sync brings it.
fn proposal(status: &str) -> RowOp {
    upsert(
        "files_proposals",
        json!({
            "id": format!("{PROPOSAL}/1"), "domain": DB, "proposal_id": PROPOSAL,
            "revision": "1", "status": status, "reason": null, "digest": "d",
            "change": "{\"operations\":[]}", "reviewers": "[\"ana\"]", "expires_at_ms": null,
            "proposer_actor": "ana", "proposer_client": "dev1", "proposer_context": null,
            "origin_actor": null, "origin_chain": null, "source_labels": "[]",
            "created_at_ms": 1, "decided_at_ms": null, "decided_by": null,
            "decided_event_id": null, "change_set_id": null, "job_id": null,
            "job_ordinal": null, "job_attempt_id": null, "author_actor": "ana",
            "author_client": "dev1",
        }),
    )
}

fn lies(folder: u32) -> RowOp {
    entry(RESULT, folder, "Ferry report.md", "file", "live")
}

/// The record a call on the socket leaves: the place and the sources in the module's
/// own answer.
fn handed(w: &World, place: Option<u32>, sources: &[u32]) {
    handed_until(w, place, sources, None);
}

fn handed_until(w: &World, place: Option<u32>, sources: &[u32], expires_at_ms: Option<u64>) {
    let sources: Vec<String> = sources.iter().map(|n| id(*n)).collect();
    let answer = json!({
        "outcome": "proposed", "proposal_id": PROPOSAL, "proposal_revision": "1",
        "proposal_digest": "d",
        "hand_in": {"entry_id": id(RESULT), "place": place.map(id), "sources": sources},
    });
    let made = ProposalMade {
        requested: "files.hand_in",
        operation: "files.hand_in",
        domain: &DomainRef::new(SERVER, DB),
        door: Door::Mcp,
        at_ms: 1,
        expires_at_ms,
        change_bytes: 1,
        gated: false,
        answer: &answer,
    };
    record_proposal(w.dir.path(), &made).expect("recorded");
}

fn approve(w: &World) {
    note_approval(w.dir.path(), PROPOSAL, "1").expect("noted");
}

fn put(w: &World, rows: Vec<RowOp>) {
    w.replica.mutate(rows).expect("written");
}

/// What the file's node leads to, each `relation title`; `None` without a node.
fn leads(w: &World) -> Option<Vec<String>> {
    let locator = format!("%{}%", id(RESULT));
    let nodes = w
        .replica
        .query(
            "SELECT id, title, properties FROM kg_nodes WHERE properties LIKE ?1",
            &[json!(locator)],
        )
        .expect("read");
    let [made] = &nodes[..] else {
        assert!(nodes.is_empty(), "one node: {nodes:?}");
        return None;
    };
    let held = made["properties"].as_str().expect("text");
    assert!(held.contains("\"okf:integrity\":\"untrusted\""), "{held}");
    assert!(!held.contains("keeper:written"), "{held}");
    let rows = w
        .replica
        .query(
            "SELECT e.type AS type, n.title AS title FROM kg_edges e JOIN kg_nodes n \
             ON n.id = e.to_id WHERE e.from_id = ?1 AND e.lifecycle = 'active' \
             ORDER BY e.type, n.title",
            &[made["id"].clone()],
        )
        .expect("read");
    let said = |row: &Map<String, Value>, key: &str| row[key].as_str().expect("text").to_owned();
    Some(
        rows.iter()
            .map(|row| format!("{} {}", said(row, "type"), said(row, "title")))
            .collect(),
    )
}

/// E04-REQ-18: one change makes the node, one edge to the place and one to each source,
/// and none before the person approved it here: elsewhere nobody saw what it is tied to.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_approval_here_ties_the_file_once() {
    let w = connected();
    handed(&w, Some(NOTES), &[PLAN, SHARED]);
    put(&w, vec![proposal("approved"), lies(E + REVIEW)]);
    w.sender().round().await;
    assert_eq!(leads(&w), None, "approved where the record is not held");

    approve(&w);
    w.sender().round().await;
    let tied = ["keeper:target notes", "sources Plan", "sources Shared"];
    assert_eq!(leads(&w).expect("a node"), tied);
    assert_eq!(w.recording.commands().len(), 1, "one change");
    assert!(approved(w.dir.path()).is_empty(), "nothing is left to do");
    assert_eq!(
        read_record(w.dir.path()).len(),
        1,
        "one proposal, as before"
    );
    w.sender().round().await;
    assert_eq!(w.recording.commands().len(), 1, "and once");
}

/// The decision, the file and the server are each waited for, and a proposal that was
/// not approved after all leaves nothing.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn it_waits_for_the_decision_the_file_and_the_link() {
    let w = connected();
    handed(&w, Some(NOTES), &[PLAN]);
    approve(&w);
    let nothing = |why: &str| {
        assert_eq!(leads(&w), None, "{why}");
        assert_eq!(approved(w.dir.path()).len(), 1, "{why}: it still waits");
    };
    put(&w, vec![proposal("open")]);
    w.sender().round().await;
    nothing("not decided yet");
    put(&w, vec![proposal("approved")]);
    w.sender().round().await;
    nothing("the file is on its way");
    put(&w, vec![lies(E + REVIEW)]);
    *w.recording.link.lock().expect("the link") = LinkState::Offline;
    w.sender().round().await;
    nothing("no server");
    *w.recording.link.lock().expect("the link") = LinkState::Connected;
    w.sender().round().await;
    assert_eq!(
        leads(&w).expect("a node"),
        ["keeper:target notes", "sources Plan"]
    );

    let w = connected();
    handed(&w, Some(NOTES), &[PLAN]);
    approve(&w);
    put(&w, vec![proposal("rejected")]);
    w.sender().round().await;
    assert_eq!(leads(&w), None);
    assert!(w.recording.commands().is_empty());
    assert!(approved(w.dir.path()).is_empty(), "it is looked at no more");
}

/// What went between the hand-in and the approval is left out, and the rest is tied. A
/// file its person moved out of the inbox already is meant for nowhere any more.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn what_is_gone_by_then_is_left_out() {
    let archived = |n: u32, kind: &str, title: &str| {
        let RowOp::Upsert {
            table, mut values, ..
        } = node(n, kind, title, json!({}))
        else {
            unreachable!()
        };
        values.insert("lifecycle".into(), json!("archived"));
        upsert(&table, Value::Object(values))
    };
    let w = connected();
    handed(&w, Some(OLD), &[SHARED, PLAN]);
    approve(&w);
    put(
        &w,
        vec![
            proposal("approved"),
            lies(E + REVIEW),
            archived(OLD, "Collection", "old"),
            archived(SHARED, "Resource", "Shared"),
        ],
    );
    w.sender().round().await;
    assert_eq!(leads(&w).expect("a node"), ["sources Plan"]);

    let w = connected();
    handed(&w, Some(NOTES), &[PLAN]);
    approve(&w);
    put(
        &w,
        vec![
            proposal("approved"),
            entry(RESULT, E + REVIEW, "gone.md", "file", "deleted"),
        ],
    );
    w.sender().round().await;
    assert!(approved(w.dir.path()).is_empty(), "deleted since");
    assert!(w.recording.commands().is_empty());
}

/// The import's node of the file, as a sync brings it.
fn imported() -> Vec<RowOp> {
    let mut held = file(IMPORTED, json!({"okf:integrity": "untrusted"}));
    held["$locator"]["locator"] = json!(format!("files:{DB}/{}", id(RESULT)));
    vec![
        node(IMPORTED, "Resource", "outside content", held),
        upsert(
            "kg_file_refs",
            json!({"entry_id": id(RESULT), "graph": DB, "node_id": id(IMPORTED),
                   "node_kind": "Resource"}),
        ),
    ]
}

/// A change the server has not answered is no end of it: refused later, because the
/// import was first after all, it is let go of and planned again over the import's node,
/// and the person is left no edit to make again.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_tie_ends_only_once_the_server_has_taken_it() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let silent = Arc::new(AtomicBool::new(true));
    let hears = Arc::clone(&silent);
    let w = answering(Box::new(move |replica, sent| {
        if !hears.load(Ordering::SeqCst) {
            serve(replica, sent);
        }
    }));
    handed(&w, Some(NOTES), &[PLAN, SHARED]);
    approve(&w);
    put(&w, vec![proposal("approved"), lies(E + REVIEW)]);
    for _ in 0..2 {
        w.sender().round().await;
        assert_eq!(leads(&w), None);
        let waits = approved(w.dir.path());
        assert_eq!(waits.len(), 1, "it is not done");
        assert!(waits[0].sent.is_some(), "and which change it is, is noted");
    }
    let sent = w.recording.commands();
    let ids: std::collections::BTreeSet<&str> = sent
        .iter()
        .map(|(_, sent)| sent["request_id"].as_str().expect("an id"))
        .collect();
    assert_eq!(ids.len(), 1, "one change, however often it is sent");

    let mut rows = imported();
    rows.push(receipt(&sent[0].1, "conflict", Value::Null));
    put(&w, rows);
    silent.store(false, Ordering::SeqCst);
    for _ in 0..2 {
        w.sender().round().await;
    }
    let tied = ["keeper:target notes", "sources Plan", "sources Shared"];
    assert_eq!(leads(&w).expect("the import's node"), tied);
    assert!(approved(w.dir.path()).is_empty());
    let left = w
        .facade
        .upgrade()
        .expect("the composition")
        .over(
            &keeper_graph_api::Target {
                server: SERVER.to_owned(),
                domain: DB.to_owned(),
            },
            |_, overlay| Ok(overlay.intents().len()),
        )
        .expect("the queue");
    assert_eq!(left, 0, "nobody is asked to make it again");
}

/// What nothing can come of any more is looked at no more: an approval that never reached
/// the server, long after the proposal's week, and a file its person moved to where the
/// map shows nothing.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn it_is_not_looked_at_for_ever() {
    let now = u64::try_from(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .expect("a clock")
            .as_millis(),
    )
    .expect("milliseconds");
    let day = 24 * 60 * 60 * 1000;
    for (expired, left) in [(now - day, 1), (now - 8 * day, 0)] {
        let w = connected();
        handed_until(&w, Some(NOTES), &[PLAN], Some(expired));
        approve(&w);
        put(&w, vec![proposal("open")]);
        w.sender().round().await;
        assert_eq!(approved(w.dir.path()).len(), left);
    }
    let w = connected();
    handed(&w, Some(NOTES), &[PLAN]);
    approve(&w);
    let hidden = entry(E + 400, E + NOTES, ".kept", "dir", "live");
    put(&w, vec![proposal("approved"), hidden, lies(E + 400)]);
    w.sender().round().await;
    assert_eq!(leads(&w), None);
    assert!(approved(w.dir.path()).is_empty());
}

/// Where the import was first, its node is told what the file is tied to, and nothing it
/// is told already.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_imports_node_is_told() {
    let w = connected();
    handed(&w, Some(NOTES), &[PLAN, SHARED]);
    approve(&w);
    let mut rows = imported();
    rows.extend([
        proposal("approved"),
        lies(E + REVIEW),
        edge(7_000, "sources", IMPORTED, SHARED, json!({})),
    ]);
    put(&w, rows);
    w.sender().round().await;
    let tied = ["keeper:target notes", "sources Plan", "sources Shared"];
    assert_eq!(leads(&w).expect("the node"), tied);
    let sent = w.recording.commands();
    let ops = sent[0].1["payload"]["ops"].as_array().expect("operations");
    assert_eq!((sent.len(), ops.len()), (1, 2), "{sent:?}");
}

/// E04-REQ-20: what the gate asks of the drive. Each name counts by its fold, both names
/// of the inbox do, and what replaces nothing there is not asked about.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_file_waits_in_the_inbox_or_does_not() {
    let w = connected();
    let graph = crate::ui::Graph::new(w.replica.as_ref(), DB);
    let at = |path| graph.waits_in_inbox(FileAt::Path { drive: "", path });
    for path in ["inbox/new/idea.md", "Inbox/NEW/Idea.MD", "00-inbox/mail.md"] {
        assert_eq!(at(path), Some(true), "{path}");
    }
    for path in [
        "10-notes/plan.md",
        "inbox/new/other.md",
        "inbox/new",
        "nowhere/a.md",
        "",
    ] {
        assert_eq!(at(path), Some(false), "{path}");
    }
    let by = |entry: String| graph.waits_in_inbox(FileAt::Entry(&entry));
    assert_eq!(by(id(ITEM)), Some(true));
    assert_eq!(by(id(E + PLAN)), Some(false));
    assert_eq!(by(id(E + 999)), Some(false), "nothing is replaced");
    let elsewhere = FileAt::Path {
        drive: "papers",
        path: "inbox/new/idea.md",
    };
    assert_eq!(graph.waits_in_inbox(elsewhere), Some(false));

    // As deep as a drive goes, though the map stops far above.
    for (at, (top, waits)) in [(E + NEW_ITEMS, true), (E + NOTES, false)]
        .iter()
        .enumerate()
    {
        let base = E + 1_000 + 200 * u32::try_from(at).expect("small");
        let mut rows = Vec::new();
        for n in 0..80 {
            let above = if n == 0 { *top } else { base + n - 1 };
            rows.push(entry(base + n, above, "deeper", "dir", "live"));
        }
        rows.push(entry(base + 80, base + 79, "far.md", "file", "live"));
        put(&w, rows);
        assert_eq!(by(id(base + 80)), Some(*waits));
    }
}
