//! The Graph view's reads and edits over a real on-disk replica seeded as a
//! sync leaves it on a device (no server): only the `kg_graph` unit's
//! tables hold rows (never `kg_head`, which is the ledger's and is not
//! subscribed here), with this device's edits as the graph queue keeps
//! them, kept through the real graph module where the queue matters.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use keeper_graph_api::{GraphEditVm, GraphSuggestField, GraphTargetVm, GraphValueInput};
use keeper_ports::server::ServerUrl;
use keeper_ports::{LinkState, Replica, ReplicaSpec, RowOp, Source};
use keeper_replica::SyncularReplica;
use serde_json::{json, Map, Value};
use tempfile::tempdir;

use crate::module::{DomainBinding, GraphConfig, GraphModule};
use crate::protocol::change::{Change, ChangeOp};
use crate::protocol::file_ref::{self, EntryKind};
use crate::queue::{Binding, GraphQueue, Intent, Resolution, State};
use crate::ui::{
    collections, entry_answer, intent_sentence, keep, neighbourhood, node_answer,
    plan as plan_over, queue_file, suggest, waiting, Graph, Overlay, Planned, Remembered,
    ACCOUNT_CHANGED, BESIDE, MAX_CONNECTIONS, REFUSED_DEVICE, SENDING, TAKEN_BACK,
};

/// `edit` planned where the manifest says every entry is a file.
fn plan(
    graph: &Graph<'_>,
    overlay: &Overlay,
    edit: &GraphEditVm,
    mint: &mut dyn FnMut() -> String,
) -> Result<Planned, String> {
    plan_over(graph, overlay, edit, &|_| Some(EntryKind::File), mint)
}

const DB: &str = "tgdrive";
const SERVER: &str = "https://hq.example";

fn open(dir: &Path) -> Arc<SyncularReplica> {
    Arc::new(
        SyncularReplica::open(ReplicaSpec {
            database: DB.to_owned(),
            path: dir.join("graph.sqlite"),
            client_id: Some("dev1".to_owned()),
            link: None,
            units: Vec::new(),
            watch_presence: None,
        })
        .expect("opens"),
    )
}

fn id(n: u32) -> String {
    format!("01JF{n:022}")
}

fn obj(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(map) => map,
        other => panic!("expected JSON object, got {other}"),
    }
}

fn upsert(table: &str, values: Value) -> RowOp {
    RowOp::Upsert {
        table: table.to_owned(),
        values: obj(values),
        base_version: None,
    }
}

fn stamp() -> Value {
    json!({"graph": DB, "author_actor": "server", "author_client": "server"})
}

fn with(mut base: Value, more: Value) -> Value {
    if let (Value::Object(base), Value::Object(more)) = (&mut base, more) {
        base.extend(more);
    }
    base
}

struct Node<'a> {
    n: u32,
    kind: &'a str,
    title: &'a str,
    properties: Value,
    lifecycle: &'a str,
    revision: &'a str,
}

fn node<'a>(n: u32, kind: &'a str, title: &'a str) -> Node<'a> {
    Node {
        n,
        kind,
        title,
        properties: json!({}),
        lifecycle: "active",
        revision: "1",
    }
}

fn node_row(node: &Node<'_>) -> RowOp {
    upsert(
        "kg_nodes",
        with(
            stamp(),
            json!({
                "id": id(node.n), "kind": node.kind, "title": node.title, "description": null,
                "description_source_id": null, "properties": node.properties.to_string(),
                "lifecycle": node.lifecycle, "merged_into_id": null, "revision": node.revision,
                "lifecycle_revision": "1", "created_event_id": "e", "updated_event_id": "e",
            }),
        ),
    )
}

fn edge_row(n: u32, relation: &str, from: u32, to: u32, lifecycle: &str) -> RowOp {
    upsert(
        "kg_edges",
        with(
            stamp(),
            json!({
                "id": id(n), "from_id": id(from), "to_id": id(to), "type": relation,
                "properties": "{}", "lifecycle": lifecycle, "revision": "1",
                "created_event_id": "e", "updated_event_id": "e",
            }),
        ),
    )
}

fn tag_rows(n: u32, node: u32, text: &str) -> Vec<RowOp> {
    vec![
        upsert(
            "kg_tags",
            with(
                stamp(),
                json!({"id": id(n), "text": text, "label": null, "revision": "1",
                       "created_event_id": "e", "updated_event_id": "e"}),
            ),
        ),
        upsert(
            "kg_node_tags",
            with(
                stamp(),
                json!({"id": id(n + 1), "node_id": id(node), "tag_id": id(n),
                       "created_event_id": "e"}),
            ),
        ),
    ]
}

fn intent(n: u32, state: State, change: Option<&Change>) -> Intent {
    Intent {
        request_id: id(900 + n),
        state,
        last_cause: None,
        outcome_code: None,
        graph_seq: (state == State::Accepted).then(|| "10".to_owned()),
        payload: change.map(Change::payload),
        enqueued_at_ms: i64::from(n),
        updated_at_ms: i64::from(n),
    }
}

fn no_files(_: &str) -> Option<(String, String)> {
    None
}

fn minter() -> impl FnMut() -> String {
    let mut next = 500;
    move || {
        next += 1;
        id(next)
    }
}

/// A small graph: a collection holding two notes, a person, tags, a
/// file-bound resource, an archived edge and an archived node. No
/// `kg_head` row: a device holds the `kg_graph` unit only.
fn seeded(replica: &SyncularReplica) {
    let mut ops = vec![
        node_row(&Node {
            properties: json!({"ex:status": "draft", "ex:pages": 12, "okf:model": "m1",
                               "$locator": {"kind": "internal", "management": "managed",
                                            "locator": format!("files:{DB}/{}", id(70)),
                                            "selector": null, "version": null, "format": null}}),
            revision: "3",
            ..node(1, "Resource", "Quarterly report")
        }),
        node_row(&node(2, "Concept", "Revenue")),
        node_row(&node(3, "Concept", "Report 100% done")),
        node_row(&node(4, "Collection", "Finance")),
        node_row(&Node {
            lifecycle: "archived",
            ..node(5, "Concept", "Old report")
        }),
        node_row(&node(6, "ex:Person", "Ana")),
        edge_row(10, "ex:cites", 1, 2, "active"),
        edge_row(11, "ex:about", 6, 1, "active"),
        edge_row(12, "ex:cites", 1, 3, "archived"),
        edge_row(13, "contains", 4, 1, "active"),
        edge_row(14, "contains", 4, 2, "active"),
        edge_row(15, "ex:cites", 2, 5, "active"),
        upsert(
            "kg_file_refs",
            json!({"entry_id": id(70), "graph": DB, "node_id": id(1), "node_kind": "Resource"}),
        ),
    ];
    ops.extend(tag_rows(20, 1, "finance/q4"));
    ops.extend(tag_rows(22, 2, "finance"));
    replica.mutate(ops).expect("seeded");
}

/// Node 1's accepted revision, as a sync from the server sets it.
fn node_one_at(replica: &SyncularReplica, revision: &str) {
    replica
        .mutate(vec![node_row(&Node {
            revision,
            ..node(1, "Resource", "Quarterly report")
        })])
        .expect("pulled");
}

fn expected_of(op: &ChangeOp) -> Option<&str> {
    match op {
        ChangeOp::UpdateNode {
            expected_revision, ..
        }
        | ChangeOp::ArchiveNode {
            expected_revision, ..
        } => Some(expected_revision),
        ChangeOp::AddTag {
            expected_revision, ..
        }
        | ChangeOp::RemoveTag {
            expected_revision, ..
        } => expected_revision.as_deref(),
        _ => None,
    }
}

fn set_status(value: &str) -> GraphEditVm {
    GraphEditVm::SetProperty {
        node_id: id(1),
        key: "ex:status".to_owned(),
        value: GraphValueInput::Text(value.to_owned()),
    }
}

fn add_tag(node: String, tag: &str) -> GraphEditVm {
    GraphEditVm::AddTag {
        node_id: node,
        tag: tag.to_owned(),
    }
}

// ── the real graph module and queue ────────────────────────────────────

fn source(replica: &Arc<SyncularReplica>) -> Source {
    Source {
        database: DB.to_owned(),
        replica: Arc::clone(replica) as Arc<dyn Replica>,
        actor: "ana".to_owned(),
        client: "dev1".to_owned(),
    }
}

/// The graph module over `replica`, behind the runtime's in-process
/// dispatcher, its queues under `state`: what the shell's edits call.
fn dispatcher(state: &Path, replica: &Arc<SyncularReplica>) -> keeper_runtime::LocalDispatcher {
    served(module(state, replica))
}

/// The same module, before anything more is said of its composition.
fn module(state: &Path, replica: &Arc<SyncularReplica>) -> GraphModule {
    GraphModule::new(
        GraphConfig {
            state: state.to_path_buf(),
            worker: None,
            macos_evidence: false,
            worker_sha256: None,
            ledger: None,
        },
        vec![DomainBinding {
            server: SERVER.to_owned(),
            database: DB.to_owned(),
            actor: "ana".to_owned(),
            client: "dev1".to_owned(),
            source: Ok(source(replica)),
        }],
    )
}

fn served(module: GraphModule) -> keeper_runtime::LocalDispatcher {
    let info = keeper_runtime::AppInfo {
        version: "test".into(),
        build: "test".into(),
        snapshot_digest: String::new(),
        module_digests: std::collections::BTreeMap::new(),
        domains: Vec::new(),
        reserved_actions: Vec::new(),
    };
    let (_, dispatcher) =
        keeper_runtime::Runtime::build(info, vec![Arc::new(module)]).expect("starts");
    dispatcher
}

fn target() -> Value {
    json!({"server": SERVER, "domain": DB})
}

/// The domain's queue file, as the module opens it.
fn queue(state: &Path) -> GraphQueue {
    let server = ServerUrl::parse(SERVER).expect("url").expect("url");
    GraphQueue::open(
        &queue_file(state, DB),
        Binding {
            server: server.as_str().to_owned(),
            domain: DB.to_owned(),
            actor: "ana".to_owned(),
            client: "dev1".to_owned(),
        },
    )
    .expect("queue")
}

async fn kept(
    planned: &Planned,
    link: LinkState,
    d: &keeper_runtime::LocalDispatcher,
) -> keeper_graph_api::GraphEditResultVm {
    keep(planned, link, &target(), |op, input| d.call(op, input)).await
}

fn joined_ids(planned: &Planned) -> Vec<String> {
    planned
        .replaces
        .iter()
        .map(|joined| joined.request_id.clone())
        .collect()
}

/// The queue's open entries, oldest first: `(request id, state, payload)`.
fn open_entries(state: &Path) -> Vec<(String, State, String)> {
    queue(state)
        .intents()
        .expect("intents")
        .into_iter()
        .filter(|i| waiting(i.state))
        .map(|i| {
            let payload = i.payload.map(|p| p.to_string()).unwrap_or_default();
            (i.request_id, i.state, payload)
        })
        .collect()
}

// ── reads ──────────────────────────────────────────────────────────────

#[test]
fn a_node_reads_its_properties_tags_connections_and_files_from_the_replica() {
    let dir = tempdir().expect("dir");
    let replica = open(dir.path());
    seeded(&replica);
    let graph = Graph::new(replica.as_ref(), DB);
    let files =
        |entry: &str| (entry == id(70)).then(|| ("work".to_owned(), "q4/report.pdf".to_owned()));
    let answer = node_answer(&graph, &Overlay::empty(), &id(1), &files);
    assert!(answer.queue_sentence.is_none());
    let vm = answer.node.expect("the node");
    assert_eq!(vm.revision.as_deref(), Some("3"));
    assert!(vm.editable);

    let prop = |key: &str| vm.properties.iter().find(|p| p.key == key).expect(key);
    assert!(prop("ex:status").editable && prop("ex:status").removable);
    assert_eq!(prop("ex:pages").display, "12");
    // The file it stands for and a model's field are not a person's.
    assert!(!prop("$locator").editable && !prop("$locator").removable);
    assert!(!prop("okf:model").removable);

    assert_eq!(
        vm.tags.iter().map(|t| t.text.as_str()).collect::<Vec<_>>(),
        ["finance/q4"]
    );
    let by_edge = |n: u32| {
        vm.connections
            .iter()
            .find(|c| c.edge_id == id(n))
            .expect("connection")
    };
    assert_eq!(by_edge(10).direction, "out");
    assert_eq!(by_edge(10).other.title, "Revenue");
    assert_eq!(by_edge(11).direction, "in");
    assert_eq!(by_edge(12).lifecycle, "archived");
    assert_eq!(by_edge(13).direction, "in");
    assert!(vm.connections_sentence.is_none());
    assert_eq!(vm.files.len(), 1);
    assert_eq!(vm.files[0].place, "work/q4/report.pdf");
    // Files opens the folder holding it (Rust's, never composed in the view).
    assert_eq!(vm.files[0].folder.as_deref(), Some("q4"));
}

// ── H-1: an accepted edit, then the next one, with no `kg_head` ─────────

/// The owner's flow: add a tag, it is accepted, then set a property of the
/// same node. The next edit names the revision the server accepted: the
/// one the tag edit left while its rows have not arrived, the replica's
/// once they have; and the accepted edit settles (its record goes) once
/// the replica holds it. The replica holds no `kg_head`.
#[test]
fn an_accepted_edit_names_the_revision_it_left_until_its_rows_arrive() {
    let dir = tempdir().expect("dir");
    let replica = open(dir.path());
    seeded(&replica);
    let graph = Graph::new(replica.as_ref(), DB);
    let heads = replica
        .query("SELECT COUNT(*) AS n FROM kg_head", &[])
        .ok()
        .and_then(|rows| {
            rows.first()
                .and_then(|row| row.get("n"))
                .and_then(Value::as_u64)
        })
        .unwrap_or(0);
    assert_eq!(heads, 0, "a device holds no ledger head");

    let tag = plan(
        &graph,
        &Overlay::empty(),
        &add_tag(id(1), "board pack"),
        &mut minter(),
    )
    .expect("planned");
    assert_eq!(tag.moves.nodes.get(&id(1)).map(String::as_str), Some("4"));
    let remembered = BTreeMap::from([(
        id(901),
        Remembered {
            summary: tag.summary.clone(),
            moves: tag.moves.clone(),
        },
    )]);
    let accepted = || Overlay::new(&graph, vec![intent(1, State::Accepted, None)], &remembered);
    let next = |overlay: &Overlay| {
        let planned = plan(&graph, overlay, &set_status("final"), &mut minter()).expect("planned");
        assert!(planned.replaces.is_empty());
        expected_of(&planned.change.ops()[0]).map(str::to_owned)
    };

    // Accepted, its rows not here yet: the server is at 4.
    assert_eq!(next(&accepted()).as_deref(), Some("4"));
    assert!(accepted().settled(&graph).is_empty());
    // Its rows arrive: the replica says 4, and the record may go.
    node_one_at(&replica, "4");
    assert_eq!(next(&accepted()).as_deref(), Some("4"));
    assert_eq!(accepted().settled(&graph), vec![id(901)]);
    // Another writer moved it on since: the replica's revision wins.
    node_one_at(&replica, "6");
    assert_eq!(next(&accepted()).as_deref(), Some("6"));
}

// ── H-2: never planned on a revision the server has not accepted ────────

/// Offline, A then B of the same node: B joins A in one change planned on
/// the accepted revision, kept through the real module; A is withdrawn and
/// never shown again. One change waits.
#[tokio::test(flavor = "current_thread")]
async fn an_offline_second_edit_joins_the_waiting_one_on_the_accepted_revision() {
    let dir = tempdir().expect("dir");
    let replica = open(dir.path());
    seeded(&replica);
    let d = dispatcher(dir.path(), &replica);
    let graph = Graph::new(replica.as_ref(), DB);

    let a = plan(
        &graph,
        &Overlay::empty(),
        &add_tag(id(1), "  #Board Pack "),
        &mut minter(),
    )
    .expect("planned");
    let a_kept = kept(&a, LinkState::Offline, &d).await;
    assert!(a_kept.kept, "{}", a_kept.sentence);
    let a_id = a_kept.request_id.expect("a request");

    let overlay = Overlay::new(
        &graph,
        queue(dir.path()).intents().expect("intents"),
        &BTreeMap::new(),
    );
    let b = plan(&graph, &overlay, &set_status("final"), &mut minter()).expect("planned");
    assert_eq!(joined_ids(&b), vec![a_id.clone()]);
    assert_eq!(b.change.ops().len(), 2);
    for op in b.change.ops() {
        assert_eq!(expected_of(op), Some("3"), "{op:?}");
    }
    let b_kept = kept(&b, LinkState::Offline, &d).await;
    assert!(b_kept.kept, "{}", b_kept.sentence);

    let intents = queue(dir.path()).intents().expect("intents");
    let state = |rid: &str| {
        intents
            .iter()
            .find(|i| i.request_id == rid)
            .map(|i| i.state)
    };
    assert_eq!(state(&a_id), Some(State::Withdrawn));
    assert_eq!(
        state(b_kept.request_id.as_deref().expect("b")),
        Some(State::Queued)
    );
    let overlay = Overlay::new(&graph, intents, &BTreeMap::new());
    assert_eq!(overlay.waiting(), 1);
    // The person sees one edit, both changes in it, never "discarded".
    assert_eq!(overlay.intents().len(), 1);
    assert_eq!(overlay.settled(&graph), vec![a_id]);
    let vm = node_answer(&graph, &overlay, &id(1), &no_files)
        .node
        .expect("node");
    assert!(vm
        .tags
        .iter()
        .any(|t| t.text == "board-pack" && t.pending.as_deref() == Some("adding")));
    assert!(vm
        .properties
        .iter()
        .any(|p| p.key == "ex:status" && p.pending.as_deref() == Some("setting")));
}

/// A node made offline and archived before it was sent was never made: both are
/// gone from the queue, with every connection made to it.
#[tokio::test(flavor = "current_thread")]
async fn a_node_archived_before_it_was_sent_was_never_made() {
    let dir = tempdir().expect("dir");
    let replica = open(dir.path());
    seeded(&replica);
    let d = dispatcher(dir.path(), &replica);
    let graph = Graph::new(replica.as_ref(), DB);
    let waits = || {
        let intents = queue(dir.path()).intents().expect("intents");
        Overlay::new(&graph, intents, &BTreeMap::new())
    };
    let make = GraphEditVm::Connect {
        node_id: id(4),
        relation: "contains".to_owned(),
        outgoing: true,
        target: GraphTargetVm::New {
            title: "New".to_owned(),
            node_kind: "Collection".to_owned(),
            address: None,
        },
    };
    let mut mint = minter();
    let made = plan(&graph, &Overlay::empty(), &make, &mut mint).expect("planned");
    assert!(kept(&made, LinkState::Offline, &d).await.kept);
    let gone = GraphEditVm::ArchiveNode {
        node_id: made.created_node.clone().expect("a node"),
    };
    let back = plan(&graph, &waits(), &gone, &mut mint).expect("planned");
    assert!(back.takes_back);
    let answer = kept(&back, LinkState::Offline, &d).await;
    assert_eq!(
        (answer.kept, answer.request_id, answer.sentence.as_str()),
        (true, None, TAKEN_BACK)
    );
    assert!(open_entries(dir.path()).is_empty());

    // A connection made to it meanwhile goes with it.
    let made = plan(&graph, &Overlay::empty(), &make, &mut mint).expect("planned");
    assert!(kept(&made, LinkState::Offline, &d).await.kept);
    let node = made.created_node.clone().expect("a node");
    let linked = GraphEditVm::Connect {
        node_id: id(2),
        relation: "ex:about".to_owned(),
        outgoing: true,
        target: GraphTargetVm::Existing { id: node.clone() },
    };
    let linked = plan(&graph, &waits(), &linked, &mut mint).expect("joins");
    assert!(kept(&linked, LinkState::Offline, &d).await.kept);
    let gone = GraphEditVm::ArchiveNode { node_id: node };
    let back = plan(&graph, &waits(), &gone, &mut mint).expect("planned");
    assert!(back.takes_back, "{:?}", back.change.ops());
}

/// The page at `address` added to the place `n`.
fn add_page(n: u32, address: &str, title: &str) -> GraphEditVm {
    GraphEditVm::Connect {
        node_id: id(n),
        relation: "contains".to_owned(),
        outgoing: true,
        target: GraphTargetVm::New {
            title: title.to_owned(),
            node_kind: "Resource".to_owned(),
            address: Some(address.to_owned()),
        },
    }
}

/// `edit` asked of the graph module, as keeper's own window asks it.
async fn edited(d: &keeper_runtime::LocalDispatcher, edit: &GraphEditVm) -> Value {
    d.call("graph.edit", json!({"target": target(), "edit": edit}))
        .await
        .expect("an answer")
}

const PAGE: &str = "https://example.org/a?b=c#d";

/// E07-REQ-01: a web page is one node its place holds, its address whole in the
/// locator; the same address there again is that node, in another place a node of
/// its own, and archiving it takes it back (graph-modules 7.1).
#[tokio::test(flavor = "current_thread")]
async fn a_web_page_is_added_once_to_a_place_and_taken_back() {
    let dir = tempdir().expect("dir");
    let replica = open(dir.path());
    seeded(&replica);
    replica
        .mutate(vec![node_row(&node(7, "Collection", "Reading"))])
        .expect("another place");
    let d = dispatcher(dir.path(), &replica);
    let made = edited(&d, &add_page(4, PAGE, " Harbor guide ")).await;
    assert_eq!((&made["ok"], &made["kept"]), (&json!(true), &json!(true)));
    let page = made["created_node"].as_str().expect("a node").to_owned();
    let [(_, _, payload)] = &open_entries(dir.path())[..] else {
        panic!("one edit waits");
    };
    let ops = serde_json::from_str::<Value>(payload).expect("json")["ops"].clone();
    assert_eq!(ops.as_array().expect("ops").len(), 2);
    assert_eq!(
        (
            &ops[0]["op"],
            &ops[0]["kind"],
            &ops[0]["title"],
            &ops[0]["properties"]
        ),
        (
            &json!("create_node"),
            &json!("Resource"),
            &json!("Harbor guide"),
            &json!({"$locator": {"kind": "https", "management": "external", "locator": PAGE,
                "selector": null, "version": null, "format": null}})
        )
    );
    assert_eq!(
        (&ops[1]["type"], &ops[1]["from_id"], &ops[1]["to_id"]),
        (&json!("contains"), &json!(id(4)), &json!(page))
    );

    // Nobody but this person wrote what still waits here (graph-modules 7.2).
    let asked = json!({"target": target(), "node": page});
    let waits = d
        .call("graph.view_node", asked)
        .await
        .expect("its inspector");
    assert_eq!(waits["locator"]["written_by"], "me");

    // The same address there again, while the first still waits: that node, and nothing kept.
    let again = edited(&d, &add_page(4, PAGE, "Another title")).await;
    assert_eq!(
        again,
        json!({"ok": true, "kept": false, "request_id": null, "created_node": page,
            "sentence": crate::ui::source_edits::STANDS})
    );
    assert_eq!(open_entries(dir.path()).len(), 1);
    // A place of its own has a page of its own, and so has another address.
    let there = edited(&d, &add_page(7, PAGE, "Harbor guide")).await;
    assert_eq!(there["kept"], json!(true));
    assert_ne!(there["created_node"], json!(page));
    let slash = edited(&d, &add_page(4, "https://example.org/a/?b=c#d", "Slash")).await;
    assert_eq!(slash["kept"], json!(true));

    // Taken back, its address is free there again.
    let back = GraphEditVm::ArchiveNode {
        node_id: page.clone(),
    };
    assert_eq!(edited(&d, &back).await["ok"], json!(true));
    let later = edited(&d, &add_page(4, PAGE, "Harbor guide")).await;
    assert_eq!(later["kept"], json!(true));
    assert_ne!(later["created_node"], json!(page));
}

/// A page the server has counts like one that waits, one archived or on its way
/// there does not; a proposal of an address that stands names that node too.
#[tokio::test(flavor = "current_thread")]
async fn an_address_that_stands_in_a_place_is_found_among_the_accepted_nodes() {
    let dir = tempdir().expect("dir");
    let replica = open(dir.path());
    seeded(&replica);
    let page = |n: u32, lifecycle: &'static str| {
        node_row(&Node {
            properties: json!({"$locator": {"kind": "https", "management": "external",
                "locator": PAGE, "selector": null, "version": null, "format": null}}),
            lifecycle,
            ..node(n, "Resource", "Harbor guide")
        })
    };
    replica
        .mutate(vec![
            page(30, "archived"),
            edge_row(31, "contains", 4, 30, "active"),
            page(32, "active"),
            edge_row(33, "contains", 4, 32, "active"),
        ])
        .expect("pages");
    let graph = Graph::new(replica.as_ref(), DB);
    let shown = node_answer(&graph, &Overlay::empty(), &id(32), &no_files);
    let shown = shown.node.expect("a node");
    let locator = shown.properties.iter().find(|p| p.key == "$locator");
    let reason = locator.and_then(|p| p.reason.as_deref()).expect("locked");
    assert!(reason.contains("outside keeper"), "{reason}");
    let d = dispatcher(dir.path(), &replica);
    let again = edited(&d, &add_page(4, PAGE, "Again")).await;
    assert_eq!(
        (&again["kept"], &again["created_node"]),
        (&json!(false), &json!(id(32)))
    );
    let proposed = d
        .call(
            "graph.propose",
            json!({"target": target(), "proposal_id": id(900), "base_revision": "1",
                "reviewers": ["ana"], "edit": add_page(4, PAGE, "Again")}),
        )
        .await
        .expect("an answer");
    assert_eq!(
        proposed,
        json!({"ok": true, "kept": false, "created_node": id(32),
            "sentence": crate::ui::source_edits::STANDS})
    );
    // A person puts it elsewhere: no path of a drive holds it.
    let out = GraphEditVm::ArchiveConnection { edge_id: id(33) };
    plan(&graph, &Overlay::empty(), &out, &mut minter()).expect("a person's to move");
    let gone = GraphEditVm::ArchiveNode { node_id: id(32) };
    assert_eq!(edited(&d, &gone).await["kept"], json!(true));
    let new = edited(&d, &add_page(4, PAGE, "Again")).await;
    assert_eq!(new["kept"], json!(true));
}

/// Offline, a page brought to another place stands there, and one let go of there
/// or taken up again is as the edit that waits leaves it.
#[tokio::test(flavor = "current_thread")]
async fn a_page_an_edit_brings_to_a_place_stands_there_before_it_is_sent() {
    let dir = tempdir().expect("dir");
    let replica = open(dir.path());
    seeded(&replica);
    let page = |n: u32, lifecycle: &'static str| {
        node_row(&Node {
            properties: json!({"$locator": {"kind": "https", "management": "external",
                "locator": format!("https://example.org/{n}"), "selector": null,
                "version": null, "format": null}}),
            lifecycle,
            ..node(n, "Resource", "Harbor guide")
        })
    };
    replica
        .mutate(vec![
            node_row(&node(7, "Collection", "Reading")),
            page(40, "active"),
            edge_row(41, "contains", 4, 40, "active"),
            page(42, "archived"),
            edge_row(43, "contains", 7, 42, "active"),
            page(44, "active"),
            edge_row(45, "contains", 7, 44, "archived"),
        ])
        .expect("pages");
    let d = dispatcher(dir.path(), &replica);
    let stands = |place: u32, n: u32| {
        let graph = Graph::new(replica.as_ref(), DB);
        let intents = queue(dir.path()).intents().expect("intents");
        let overlay = Overlay::new(&graph, intents, &BTreeMap::new());
        let address = format!("https://example.org/{n}");
        crate::ui::source_edits::standing(&graph, &overlay, &id(place), &address).expect("read")
            == Some(id(n))
    };
    assert!(stands(4, 40));
    for (place, n) in [(7, 40), (7, 42), (7, 44)] {
        assert!(!stands(place, n), "{n}");
    }
    let bring = GraphEditVm::Connect {
        node_id: id(7),
        relation: "contains".to_owned(),
        outgoing: true,
        target: GraphTargetVm::Existing { id: id(40) },
    };
    let again = GraphEditVm::RestoreNode { node_id: id(42) };
    let back = GraphEditVm::RestoreConnection { edge_id: id(45) };
    for (edit, n) in [(bring, 40), (again, 42), (back, 44)] {
        assert_eq!(edited(&d, &edit).await["kept"], json!(true), "{n}");
        assert!(stands(7, n), "{n}");
    }
    let leave = GraphEditVm::ArchiveConnection { edge_id: id(41) };
    assert_eq!(edited(&d, &leave).await["kept"], json!(true));
    assert!(!stands(4, 40));
}

/// E07-REQ-02: an address no node may have keeps nothing, in words; and only a
/// page of a place has one.
#[tokio::test(flavor = "current_thread")]
async fn an_address_keeper_refuses_makes_no_node() {
    let dir = tempdir().expect("dir");
    let replica = open(dir.path());
    seeded(&replica);
    let d = dispatcher(dir.path(), &replica);
    let mut sentences = std::collections::BTreeSet::new();
    for address in [
        "http://example.org/a",
        "https://me:pw@host/",
        "https://host/?access_token=x",
        "https://host/a b",
    ] {
        let answer = edited(&d, &add_page(4, address, "Page")).await;
        assert_eq!(
            (&answer["ok"], &answer["kept"]),
            (&json!(false), &json!(false))
        );
        assert_eq!(answer["created_node"], Value::Null);
        sentences.insert(answer["sentence"].as_str().expect("why").to_owned());
    }
    assert_eq!(sentences.len(), 4, "{sentences:?}");
    let graph = Graph::new(replica.as_ref(), DB);
    let refuse = |change: &dyn Fn(&mut GraphEditVm)| {
        let mut edit = add_page(4, PAGE, "Page");
        change(&mut edit);
        plan(&graph, &Overlay::empty(), &edit, &mut minter()).expect_err("refused")
    };
    let nowhere = [
        refuse(&|edit| {
            if let GraphEditVm::Connect { relation, .. } = edit {
                "ex:about".clone_into(relation);
            }
        }),
        refuse(&|edit| {
            if let GraphEditVm::Connect { outgoing, .. } = edit {
                *outgoing = false;
            }
        }),
        refuse(&|edit| {
            if let GraphEditVm::Connect { node_id, .. } = edit {
                *node_id = id(2);
            }
        }),
    ];
    for said in nowhere {
        assert_eq!(said, crate::ui::source_edits::NO_PLACE);
    }
    assert!(open_entries(dir.path()).is_empty());
}

/// E07-REQ-16: where the domain takes the kind, a program's address is one node
/// its place holds, whole and once; where it does not, one sentence and nothing
/// kept, whoever asks and however. What says so is asked at each edit.
#[tokio::test(flavor = "current_thread")]
async fn a_program_s_address_is_added_only_where_the_domain_takes_one() {
    use std::sync::atomic::{AtomicBool, Ordering};

    const PLACE: &str = "obsidian://open?vault=a%20b&file=%27c%27;d";
    let dir = tempdir().expect("dir");
    let replica = open(dir.path());
    seeded(&replica);
    let takes = Arc::new(AtomicBool::new(false));
    let said = Arc::clone(&takes);
    let asked = move |server: &str, domain: &str| {
        assert_eq!((server, domain), (SERVER, DB));
        said.load(Ordering::SeqCst)
    };
    let d = served(module(dir.path(), &replica).taking_programs(Arc::new(asked)));
    let propose = json!({"target": target(), "proposal_id": id(900), "base_revision": "1",
        "reviewers": ["ana"], "edit": add_page(4, PLACE, "Pilot's notes")});

    // Said by nobody, or said to be so no longer: the reason, and nothing is made.
    let silent = dispatcher(dir.path(), &replica);
    for d in [&silent, &d] {
        let refused = edited(d, &add_page(4, PLACE, "Pilot's notes")).await;
        assert_eq!(
            refused,
            json!({"ok": false, "kept": false, "request_id": null, "created_node": null,
                "sentence": crate::ui::source_edits::WEB_ALONE})
        );
        let proposed = d.call("graph.propose", propose.clone()).await;
        let refused = proposed.expect_err("nothing to propose");
        assert_eq!(
            (refused.reason.as_str(), refused.detail.as_str()),
            ("invalid_change", crate::ui::source_edits::WEB_ALONE)
        );
        assert!(open_entries(dir.path()).is_empty());
    }
    let page = edited(&d, &add_page(4, PAGE, "Harbor guide")).await;
    assert_eq!(
        page["kept"],
        json!(true),
        "a web page is added all the same"
    );

    takes.store(true, Ordering::SeqCst);
    let made = edited(&d, &add_page(4, PLACE, "Pilot's notes")).await;
    assert_eq!((&made["ok"], &made["kept"]), (&json!(true), &json!(true)));
    let node = made["created_node"].as_str().expect("a node").to_owned();
    let entries = open_entries(dir.path());
    let (_, _, payload) = entries.last().expect("it waits");
    let ops = serde_json::from_str::<Value>(payload).expect("json")["ops"].clone();
    assert_eq!(
        ops.as_array().expect("ops").len(),
        2,
        "one node and its edge"
    );
    assert_eq!(
        ops[0]["properties"],
        json!({"$locator": {"kind": "program", "management": "external", "locator": PLACE,
            "selector": null, "version": null, "format": null}})
    );
    assert_eq!(
        (&ops[1]["type"], &ops[1]["from_id"], &ops[1]["to_id"]),
        (&json!("contains"), &json!(id(4)), &json!(node))
    );
    let shown = d
        .call("graph.view_node", json!({"target": target(), "node": node}))
        .await
        .expect("its inspector");
    assert_eq!(
        (
            &shown["locator"]["kind"],
            &shown["locator"]["locator"],
            &shown["locator"]["written_by"]
        ),
        (&json!("program"), &json!(PLACE), &json!("me"))
    );
    let again = edited(&d, &add_page(4, PLACE, "Again")).await;
    assert_eq!(
        (&again["kept"], &again["created_node"]),
        (&json!(false), &json!(node))
    );

    // What the contract refuses is refused there too.
    let refused = edited(&d, &add_page(4, "javascript:alert(1)", "No")).await;
    assert_eq!(
        (&refused["ok"], &refused["kept"]),
        (&json!(false), &json!(false))
    );
}

/// A in flight: B of the same node is refused with Rust's sentence and
/// nothing of it is kept. A conflicts: B, made after, is planned on the
/// replica's revision alone, never on what A would have left.
#[tokio::test(flavor = "current_thread")]
async fn an_edit_waits_for_one_in_flight_and_never_goes_out_on_a_failed_one() {
    let dir = tempdir().expect("dir");
    let replica = open(dir.path());
    seeded(&replica);
    let d = dispatcher(dir.path(), &replica);
    let graph = Graph::new(replica.as_ref(), DB);
    let a = plan(
        &graph,
        &Overlay::empty(),
        &set_status("final"),
        &mut minter(),
    )
    .expect("a");
    let a_id = kept(&a, LinkState::Offline, &d)
        .await
        .request_id
        .expect("a kept");

    let mut q = queue(dir.path());
    q.mark(&a_id, State::Queued, State::Submitting, Some("sent"), 11)
        .expect("sent");
    for in_flight in [
        State::Submitting,
        State::PendingVisibility,
        State::Unresolved,
    ] {
        let overlay = Overlay::new(
            &graph,
            vec![intent(1, in_flight, Some(&a.change))],
            &BTreeMap::new(),
        );
        let refused = plan(&graph, &overlay, &add_tag(id(1), "kpi"), &mut minter())
            .expect_err("waits for the one in flight");
        assert_eq!(refused, SENDING, "{in_flight:?}");
    }
    // Another node is not held up.
    let overlay = Overlay::new(&graph, q.intents().expect("intents"), &BTreeMap::new());
    assert!(plan(&graph, &overlay, &add_tag(id(2), "kpi"), &mut minter()).is_ok());

    q.resolve(
        &a_id,
        State::Submitting,
        State::Conflict,
        &Resolution {
            code: Some("revision_conflict".to_owned()),
            ..Resolution::default()
        },
        12,
    )
    .expect("conflict");
    let intents = q.intents().expect("intents");
    assert_eq!(
        intents.len(),
        1,
        "nothing of B was kept while A was in flight"
    );
    let overlay = Overlay::new(&graph, intents, &BTreeMap::new());
    let b = plan(&graph, &overlay, &add_tag(id(1), "kpi"), &mut minter()).expect("b");
    assert!(b.replaces.is_empty());
    assert_eq!(expected_of(&b.change.ops()[0]), Some("3"));
}

/// A node only a waiting edit creates: an edit of it joins its creation
/// (a tag naming it `null`, created earlier in the change), never names
/// the revision its creation would leave.
#[test]
fn a_node_only_a_waiting_edit_creates_is_shown_pending_and_edits_join_it() {
    let dir = tempdir().expect("dir");
    let replica = open(dir.path());
    seeded(&replica);
    let graph = Graph::new(replica.as_ref(), DB);
    let mut mint = minter();
    let made = plan(
        &graph,
        &Overlay::empty(),
        &GraphEditVm::Connect {
            node_id: id(2),
            relation: "ex:cites".to_owned(),
            outgoing: true,
            target: GraphTargetVm::New {
                title: "Margins".to_owned(),
                node_kind: "Concept".to_owned(),
                address: None,
            },
        },
        &mut mint,
    )
    .expect("planned");
    let new_id = made.created_node.clone().expect("a new node");
    assert!(matches!(
        &made.change.ops()[1],
        ChangeOp::CreateEdge { from_lifecycle_revision: Some(f), to_lifecycle_revision: None, .. }
            if f == "1"
    ));

    let overlay = Overlay::new(
        &graph,
        vec![intent(1, State::Queued, Some(&made.change))],
        &BTreeMap::new(),
    );
    let vm = node_answer(&graph, &overlay, &new_id, &no_files)
        .node
        .expect("pending node");
    assert!(vm.pending && vm.revision.is_none());
    assert_eq!(vm.connections.len(), 1);
    assert_eq!(vm.connections[0].pending.as_deref(), Some("adding"));

    let tagged =
        plan(&graph, &overlay, &add_tag(new_id.clone(), "kpi"), &mut mint).expect("joined");
    assert_eq!(joined_ids(&tagged), vec![id(901)]);
    assert!(tagged.change.ops().iter().any(|op| matches!(op,
        ChangeOp::AddTag { node_id, expected_revision: None, .. } if *node_id == new_id)));
    let renamed = plan(
        &graph,
        &overlay,
        &GraphEditVm::SetTitle {
            node_id: new_id.clone(),
            title: "Margin".to_owned(),
        },
        &mut mint,
    )
    .expect("joined");
    assert!(renamed
        .change
        .ops()
        .iter()
        .any(|op| matches!(op, ChangeOp::CreateNode { title, .. } if title == "Margin")));
    assert!(!renamed
        .change
        .ops()
        .iter()
        .any(|op| matches!(op, ChangeOp::UpdateNode { .. })));
    // Adding again what already waits is refused (one intent, not two).
    let twice = Overlay::new(
        &graph,
        vec![intent(1, State::Queued, Some(&tagged.change))],
        &BTreeMap::new(),
    );
    assert!(
        plan(&graph, &twice, &add_tag(new_id.clone(), "KPI"), &mut mint)
            .expect_err("already waits")
            .contains("already waiting")
    );

    // The structure view draws it beside the accepted graph.
    let around = neighbourhood(&graph, &overlay, &id(2), 1, 50);
    assert!(around
        .nodes
        .iter()
        .any(|n| n.node.id == new_id && n.node.pending));
    assert!(around.edges.iter().any(|e| e.pending && e.to == new_id));
}

// ── M-1: no fence from an edit ──────────────────────────────────────────

/// While the server refuses this device, an edit is refused before the
/// module is asked: keeping it would fence the domain, locking every edit
/// waiting here with nothing in the app to lift it.
#[tokio::test(flavor = "current_thread")]
async fn an_edit_while_the_server_refuses_this_device_is_not_kept_and_fences_nothing() {
    let dir = tempdir().expect("dir");
    let replica = open(dir.path());
    seeded(&replica);
    let d = dispatcher(dir.path(), &replica);
    let graph = Graph::new(replica.as_ref(), DB);
    let planned = plan(
        &graph,
        &Overlay::empty(),
        &set_status("final"),
        &mut minter(),
    )
    .expect("p");
    let calls = AtomicUsize::new(0);
    let vm = keep(&planned, LinkState::Refused, &target(), |op, input| {
        calls.fetch_add(1, Ordering::SeqCst);
        d.call(op, input)
    })
    .await;
    assert!(!vm.kept);
    assert_eq!(vm.sentence, REFUSED_DEVICE);
    assert_eq!(
        calls.load(Ordering::SeqCst),
        0,
        "the module was never asked"
    );
    assert!(queue(dir.path()).intents().expect("not fenced").is_empty());
}

// ── N-M-1: the driver takes a joined edit while the joining one is kept ─

/// A is queued, B joins it, and the send driver takes A before B's keep
/// withdraws it (no lock is held across the driver's sends). B is
/// withdrawn as well and the person is told A is still being sent: B
/// never waits behind its own A, and A goes on alone.
#[tokio::test(flavor = "current_thread")]
async fn an_edit_joining_one_the_driver_took_meanwhile_is_withdrawn() {
    let dir = tempdir().expect("dir");
    let replica = open(dir.path());
    seeded(&replica);
    let d = dispatcher(dir.path(), &replica);
    let graph = Graph::new(replica.as_ref(), DB);
    let a = plan(
        &graph,
        &Overlay::empty(),
        &add_tag(id(1), "kpi"),
        &mut minter(),
    )
    .expect("a");
    let a_id = kept(&a, LinkState::Offline, &d)
        .await
        .request_id
        .expect("a kept");
    let overlay = Overlay::new(
        &graph,
        queue(dir.path()).intents().expect("intents"),
        &BTreeMap::new(),
    );
    let b = plan(&graph, &overlay, &set_status("final"), &mut minter()).expect("b");
    assert_eq!(joined_ids(&b), vec![a_id.clone()]);

    queue(dir.path())
        .mark(&a_id, State::Queued, State::Submitting, Some("sent"), 11)
        .expect("the driver sends a");
    let vm = kept(&b, LinkState::Offline, &d).await;
    assert!(!vm.kept);
    assert_eq!(vm.sentence, SENDING);
    let open: Vec<(String, State)> = open_entries(dir.path())
        .into_iter()
        .map(|(rid, state, _)| (rid, state))
        .collect();
    assert_eq!(open, vec![(a_id, State::Submitting)]);
}

/// Two offline creations P and Q, kept as A1 and A2, and B connecting P to
/// Q, which joins both: `(b, a1, a2, p, q)`.
async fn joining_two(
    graph: &Graph<'_>,
    state: &Path,
    d: &keeper_runtime::LocalDispatcher,
) -> (Planned, String, String, String, String) {
    let mut mint = minter();
    let mut create = |title: &str| {
        plan(
            graph,
            &Overlay::empty(),
            &GraphEditVm::CreateNode {
                title: title.to_owned(),
                node_kind: "Concept".to_owned(),
            },
            &mut mint,
        )
        .expect("planned")
    };
    let p = create("Plan");
    let q = create("Quote");
    let p_id = p.created_node.clone().expect("p");
    let q_id = q.created_node.clone().expect("q");
    let a1 = kept(&p, LinkState::Offline, d)
        .await
        .request_id
        .expect("a1");
    let a2 = kept(&q, LinkState::Offline, d)
        .await
        .request_id
        .expect("a2");
    let overlay = Overlay::new(
        graph,
        queue(state).intents().expect("intents"),
        &BTreeMap::new(),
    );
    let b = plan(
        graph,
        &overlay,
        &GraphEditVm::Connect {
            node_id: p_id.clone(),
            relation: "ex:cites".to_owned(),
            outgoing: true,
            target: GraphTargetVm::Existing { id: q_id.clone() },
        },
        &mut mint,
    )
    .expect("b");
    assert_eq!(joined_ids(&b), vec![a1.clone(), a2.clone()]);
    (b, a1, a2, p_id, q_id)
}

/// B joins two waiting edits (it connects two nodes each only a waiting
/// edit creates); the driver takes the second before B withdraws it. The
/// first, already withdrawn, is kept again as it was: nothing is lost.
#[tokio::test(flavor = "current_thread")]
async fn a_joined_edit_already_withdrawn_is_kept_again_when_another_was_taken() {
    let dir = tempdir().expect("dir");
    let replica = open(dir.path());
    seeded(&replica);
    let d = dispatcher(dir.path(), &replica);
    let graph = Graph::new(replica.as_ref(), DB);
    let (b, a1, a2, p_id, q_id) = joining_two(&graph, dir.path(), &d).await;

    queue(dir.path())
        .mark(&a2, State::Queued, State::Submitting, Some("sent"), 11)
        .expect("the driver sends a2");
    let vm = kept(&b, LinkState::Offline, &d).await;
    assert_eq!(vm.sentence, SENDING);
    let open = open_entries(dir.path());
    assert_eq!(open.len(), 2, "{open:?}");
    assert!(open
        .iter()
        .any(|(rid, state, _)| *rid == a2 && *state == State::Submitting));
    // A1's creation of P waits again, alone (no connection of B with it).
    let again = open
        .iter()
        .find(|(_, state, _)| *state == State::Queued)
        .expect("a1 kept again");
    assert_ne!(again.0, a1);
    assert!(again.2.contains(&p_id) && !again.2.contains(&q_id));
}

/// As above, but keeping A1 again fails (the queue's storage is busy, say).
/// B, which still holds P's creation, is then not withdrawn: P's creation
/// is never held by no open entry, and the person is told B stays beside
/// the edit being sent.
#[tokio::test(flavor = "current_thread")]
async fn a_joined_edit_that_cannot_be_kept_again_leaves_the_joining_edit_kept() {
    let dir = tempdir().expect("dir");
    let replica = open(dir.path());
    seeded(&replica);
    let d = dispatcher(dir.path(), &replica);
    let graph = Graph::new(replica.as_ref(), DB);
    let (b, a1, a2, p_id, _) = joining_two(&graph, dir.path(), &d).await;

    queue(dir.path())
        .mark(&a2, State::Queued, State::Submitting, Some("sent"), 11)
        .expect("the driver sends a2");
    let enqueues = AtomicUsize::new(0);
    let vm = keep(&b, LinkState::Offline, &target(), |op, input| {
        let refuse = op == "graph.enqueue" && enqueues.fetch_add(1, Ordering::SeqCst) == 1;
        let d = &d;
        async move {
            if refuse {
                Err(keeper_runtime_api::OpError::new(
                    keeper_runtime_api::ErrorCode::Unavailable,
                    "storage_unavailable",
                    "database is locked",
                ))
            } else {
                d.call(op, input).await
            }
        }
    })
    .await;
    assert_eq!(enqueues.load(Ordering::SeqCst), 2, "B, then A1 again");
    assert!(vm.kept, "{vm:?}");
    assert_eq!(vm.sentence, format!("{}: {BESIDE}", b.summary));
    let b_id = vm.request_id.expect("b's request");
    let open = open_entries(dir.path());
    assert!(!open.iter().any(|(rid, _, _)| *rid == a1), "{open:?}");
    assert!(
        open.iter().any(|(rid, state, payload)| *rid == b_id
            && *state == State::Queued
            && payload.contains(&p_id)),
        "B still holds P's creation: {open:?}"
    );
    assert!(open
        .iter()
        .any(|(rid, state, _)| *rid == a2 && *state == State::Submitting));
}

/// A1 is suspended (this device's identity in the domain changed) and the
/// driver takes A2 before B is kept. A1's creation is never kept again
/// under a new request id (that would send it under another identity), B
/// is withdrawn, and the person is told why.
#[tokio::test(flavor = "current_thread")]
async fn a_joined_edit_suspended_meanwhile_is_never_kept_again() {
    let dir = tempdir().expect("dir");
    let replica = open(dir.path());
    seeded(&replica);
    let d = dispatcher(dir.path(), &replica);
    let graph = Graph::new(replica.as_ref(), DB);
    let (b, a1, a2, p_id, _) = joining_two(&graph, dir.path(), &d).await;

    let mut q = queue(dir.path());
    q.mark(
        &a1,
        State::Queued,
        State::Suspended,
        Some("identity_changed"),
        11,
    )
    .expect("a1 suspended");
    q.mark(&a2, State::Queued, State::Submitting, Some("sent"), 12)
        .expect("the driver sends a2");
    let vm = kept(&b, LinkState::Offline, &d).await;
    assert!(!vm.kept);
    assert_eq!(vm.sentence, ACCOUNT_CHANGED);
    let open = open_entries(dir.path());
    assert!(
        !open.iter().any(|(_, _, payload)| payload.contains(&p_id)),
        "P's creation is not re-minted: {open:?}"
    );
    let open: Vec<(String, State)> = open.into_iter().map(|(rid, s, _)| (rid, s)).collect();
    assert_eq!(open, vec![(a2, State::Submitting)]);
}

// ── N-M-2: no connection to a node waiting to be archived ───────────────

/// The person archives a node offline, then connects another node to it,
/// or restores an archived connection to it. Joined, the change would
/// leave an active edge at an archived node and the server would refuse
/// it, archive and all: it is refused here instead, and the archive waits.
#[tokio::test(flavor = "current_thread")]
async fn a_connection_to_a_node_waiting_to_be_archived_is_refused_and_the_archive_waits() {
    let dir = tempdir().expect("dir");
    let replica = open(dir.path());
    seeded(&replica);
    let d = dispatcher(dir.path(), &replica);
    let graph = Graph::new(replica.as_ref(), DB);
    let mut archived = Vec::new();
    for n in [2, 3] {
        let overlay = Overlay::new(
            &graph,
            queue(dir.path()).intents().unwrap_or_default(),
            &BTreeMap::new(),
        );
        let archive = plan(
            &graph,
            &overlay,
            &GraphEditVm::ArchiveNode { node_id: id(n) },
            &mut minter(),
        )
        .expect("archive");
        let rid = kept(&archive, LinkState::Offline, &d)
            .await
            .request_id
            .expect("kept");
        archived.push((rid, State::Queued));
    }
    let overlay = Overlay::new(
        &graph,
        queue(dir.path()).intents().expect("intents"),
        &BTreeMap::new(),
    );
    let connect = plan(
        &graph,
        &overlay,
        &GraphEditVm::Connect {
            node_id: id(6),
            relation: "ex:about".to_owned(),
            outgoing: true,
            target: GraphTargetVm::Existing { id: id(2) },
        },
        &mut minter(),
    )
    .expect_err("refused");
    assert!(
        connect.contains("“Revenue” is waiting to be archived"),
        "{connect}"
    );
    // Edge 12 (node 1 → node 3) is archived; node 3 waits to be archived.
    let restore = plan(
        &graph,
        &overlay,
        &GraphEditVm::RestoreConnection { edge_id: id(12) },
        &mut minter(),
    )
    .expect_err("refused");
    assert!(restore.contains("waiting to be archived"), "{restore}");
    // Another connection is not held up.
    assert!(plan(
        &graph,
        &overlay,
        &GraphEditVm::Connect {
            node_id: id(6),
            relation: "ex:about".to_owned(),
            outgoing: true,
            target: GraphTargetVm::Existing { id: id(4) },
        },
        &mut minter(),
    )
    .is_ok());
    let open: Vec<(String, State)> = open_entries(dir.path())
        .into_iter()
        .map(|(rid, state, _)| (rid, state))
        .collect();
    assert_eq!(open, archived);
}

// ── M-2: a hub is never read whole ──────────────────────────────────────

/// Counts the rows every read of the replica returns: what a view costs,
/// independent of the host's speed.
struct Counting {
    inner: Arc<SyncularReplica>,
    rows: AtomicUsize,
}

impl Replica for Counting {
    fn mutate(&self, ops: Vec<RowOp>) -> Result<String, keeper_ports::ReplicaError> {
        self.inner.mutate(ops)
    }
    fn query(
        &self,
        sql: &str,
        params: &[Value],
    ) -> Result<Vec<Map<String, Value>>, keeper_ports::ReplicaError> {
        let rows = self.inner.query(sql, params)?;
        self.rows.fetch_add(rows.len(), Ordering::SeqCst);
        Ok(rows)
    }
    fn query_covered(
        &self,
        sql: &str,
        params: &[Value],
        base: &keeper_ports::WindowBase,
        units: &[String],
    ) -> Result<keeper_ports::Covered, keeper_ports::ReplicaError> {
        self.inner.query_covered(sql, params, base, units)
    }
    fn subscribe(&self, s: keeper_ports::Unit) -> Result<(), keeper_ports::ReplicaError> {
        self.inner.subscribe(s)
    }
    fn set_window(
        &self,
        base: &keeper_ports::WindowBase,
        units: &[String],
    ) -> Result<(), keeper_ports::ReplicaError> {
        self.inner.set_window(base, units)
    }
    fn window_state(
        &self,
        base: &keeper_ports::WindowBase,
    ) -> Result<keeper_ports::WindowState, keeper_ports::ReplicaError> {
        self.inner.window_state(base)
    }
    fn set_presence(
        &self,
        key: &str,
        doc: Option<Value>,
    ) -> Result<(), keeper_ports::ReplicaError> {
        self.inner.set_presence(key, doc)
    }
    fn presence(&self, key: &str) -> Result<Vec<keeper_ports::Peer>, keeper_ports::ReplicaError> {
        self.inner.presence(key)
    }
    fn commit_with_blobs(
        &self,
        b: Vec<keeper_ports::BlobBody>,
        ops: Vec<RowOp>,
    ) -> Result<String, keeper_ports::ReplicaError> {
        self.inner.commit_with_blobs(b, ops)
    }
    fn fetch_blob(&self, b: &str) -> Result<Vec<u8>, keeper_ports::ReplicaError> {
        self.inner.fetch_blob(b)
    }
    fn cached_blob(&self, b: &str) -> Result<Vec<u8>, keeper_ports::ReplicaError> {
        self.inner.cached_blob(b)
    }
    fn delivery(&self, commit: &str) -> Result<keeper_ports::Delivery, keeper_ports::ReplicaError> {
        self.inner.delivery(commit)
    }
    fn row_writes(
        &self,
        table: &str,
        row_id: &str,
        field: Option<&str>,
    ) -> Result<keeper_ports::RowWrites, keeper_ports::ReplicaError> {
        self.inner.row_writes(table, row_id, field)
    }
    fn refused_commits(
        &self,
        table: &str,
    ) -> Result<Vec<keeper_ports::RefusedCommit>, keeper_ports::ReplicaError> {
        self.inner.refused_commits(table)
    }
    fn granted(
        &self,
        table: &str,
        variable: &str,
    ) -> Result<Vec<String>, keeper_ports::ReplicaError> {
        self.inner.granted(table, variable)
    }
    fn revoked_units(
        &self,
        base: &keeper_ports::WindowBase,
    ) -> Result<Vec<String>, keeper_ports::ReplicaError> {
        self.inner.revoked_units(base)
    }
    fn upload_refusals(&self) -> Vec<keeper_ports::UploadRefusal> {
        self.inner.upload_refusals()
    }
    fn blob_cache_bytes(&self) -> Result<u64, keeper_ports::ReplicaError> {
        self.inner.blob_cache_bytes()
    }
    fn mutate_superseding(
        &self,
        ops: Vec<RowOp>,
        earlier: Vec<String>,
    ) -> Result<String, keeper_ports::ReplicaError> {
        self.inner.mutate_superseding(ops, earlier)
    }
    fn remote_query(
        &self,
        id: &str,
        params: Value,
    ) -> Result<Vec<Map<String, Value>>, keeper_ports::ReplicaError> {
        self.inner.remote_query(id, params)
    }
    fn remote_command(
        &self,
        id: &str,
        request: &str,
        params: Value,
    ) -> Result<keeper_ports::CommandResult, keeper_ports::ReplicaError> {
        self.inner.remote_command(id, request, params)
    }
    fn sync_now(&self) {
        self.inner.sync_now();
    }
    fn state(&self) -> keeper_ports::ReplicaState {
        self.inner.state()
    }
    fn watch(&self) -> tokio::sync::watch::Receiver<keeper_ports::ReplicaState> {
        self.inner.watch()
    }
    fn close(&self) {
        self.inner.close();
    }
    fn join(&self) -> bool {
        self.inner.join()
    }
}

const MEMBERS: u32 = 3000;

/// A collection standing for a folder of a few thousand files: its node
/// panel lists a page of connections and says how many there are; its
/// neighbourhood stops at the view's limit. Neither reads the hub whole.
#[test]
fn a_hub_of_thousands_is_read_a_page_at_a_time() {
    let dir = tempdir().expect("dir");
    let inner = open(dir.path());
    let mut ops = vec![node_row(&node(1, "Collection", "Scans"))];
    for n in 0..MEMBERS {
        ops.push(node_row(&node(10_000 + n, "Resource", "scan.pdf")));
        ops.push(edge_row(20_000 + n, "contains", 1, 10_000 + n, "active"));
    }
    inner.mutate(ops).expect("seeded");
    let counting = Counting {
        inner,
        rows: AtomicUsize::new(0),
    };
    let graph = Graph::new(&counting, DB);
    let read = || counting.rows.swap(0, Ordering::SeqCst);
    read();

    let vm = node_answer(&graph, &Overlay::empty(), &id(1), &no_files)
        .node
        .expect("node");
    assert_eq!(vm.connections.len(), MAX_CONNECTIONS);
    assert!(vm
        .connections_sentence
        .as_deref()
        .expect("says how many")
        .contains(&format!("{MEMBERS} outgoing")));
    let panel = read();
    assert!(
        panel < 3 * MAX_CONNECTIONS,
        "the node panel read {panel} rows"
    );

    let around = neighbourhood(&graph, &Overlay::empty(), &id(1), 2, 200);
    assert!(around.truncated && around.sentence.is_some());
    assert_eq!(around.nodes.len(), 200);
    let structure = read();
    assert!(
        structure < usize::try_from(MEMBERS).expect("fits"),
        "the structure view read {structure} rows"
    );
}

// ── M-3: an unreadable queue is said, and no edit is planned over it ───

#[test]
fn an_unreadable_queue_is_said_and_nothing_is_planned_over_it() {
    let dir = tempdir().expect("dir");
    let replica = open(dir.path());
    seeded(&replica);
    let graph = Graph::new(replica.as_ref(), DB);
    let locked = Overlay::unreadable(crate::ui::queue_sentence("forbidden"));
    let answer = node_answer(&graph, &locked, &id(1), &no_files);
    let said = answer.queue_sentence.expect("the reason is shown");
    assert!(said.contains("locked"));
    assert!(answer.node.is_some(), "the accepted node is still shown");
    assert_eq!(
        plan(&graph, &locked, &set_status("final"), &mut minter()).expect_err("refused"),
        said
    );
    assert_eq!(
        crate::ui::pending_vm(DB, &locked).sentence.as_deref(),
        Some(said.as_str())
    );
}

// ── rules, structure, collections, autocomplete ────────────────────────

#[test]
fn edits_outside_the_rules_are_refused_with_a_sentence_before_anything_is_kept() {
    let dir = tempdir().expect("dir");
    let replica = open(dir.path());
    seeded(&replica);
    let graph = Graph::new(replica.as_ref(), DB);
    let refuse = |edit: GraphEditVm| {
        plan(&graph, &Overlay::empty(), &edit, &mut minter()).expect_err("refused")
    };
    let connect = |relation: &str, to: u32| GraphEditVm::Connect {
        node_id: id(1),
        relation: relation.to_owned(),
        outgoing: true,
        target: GraphTargetVm::Existing { id: id(to) },
    };
    assert!(refuse(connect("cites", 6)).contains("namespace:name"));
    assert!(refuse(connect("ex:cites", 2)).contains("already connected"));
    assert!(refuse(connect("sources", 6)).contains("model's description"));
    assert!(refuse(add_tag(id(1), "Finance/Q4")).contains("already has"));
    assert!(refuse(add_tag(id(1), "#---")).contains("Not a tag"));
    assert!(refuse(GraphEditVm::SetProperty {
        node_id: id(1),
        key: "okf:model".to_owned(),
        value: GraphValueInput::Text("x".to_owned()),
    })
    .contains("not a person's"));
    assert!(refuse(GraphEditVm::SetProperty {
        node_id: id(1),
        key: "title".to_owned(),
        value: GraphValueInput::Text("x".to_owned()),
    })
    .contains("Not a property name"));
    assert!(refuse(GraphEditVm::SetProperty {
        node_id: id(1),
        key: "ex:pages".to_owned(),
        value: GraphValueInput::Number("twelve".to_owned()),
    })
    .contains("not a number"));
    assert!(refuse(GraphEditVm::SetTitle {
        node_id: id(5),
        title: "New".to_owned(),
    })
    .contains("archived"));
    assert!(refuse(GraphEditVm::CreateEntryNode {
        entry_id: id(70),
        title: "report.pdf".to_owned(),
    })
    .contains("already has a node"));
    for kind in ["Tag", "Vocabulary"] {
        assert!(refuse(GraphEditVm::CreateNode {
            title: "X".to_owned(),
            node_kind: kind.to_owned(),
        })
        .contains("namespace:Name"));
    }
}

#[test]
fn archiving_a_connection_names_the_edge_and_both_endpoints_revisions() {
    let dir = tempdir().expect("dir");
    let replica = open(dir.path());
    seeded(&replica);
    let graph = Graph::new(replica.as_ref(), DB);
    let planned = plan(
        &graph,
        &Overlay::empty(),
        &GraphEditVm::ArchiveConnection { edge_id: id(10) },
        &mut minter(),
    )
    .expect("planned");
    assert!(matches!(
        &planned.change.ops()[0],
        ChangeOp::ArchiveEdge { expected_revision, from_lifecycle_revision, to_lifecycle_revision, .. }
            if expected_revision == "1" && from_lifecycle_revision == "1" && to_lifecycle_revision == "1"
    ));
    assert!(planned.moves.named.contains(&id(1)) && planned.moves.named.contains(&id(2)));
    assert!(plan(
        &graph,
        &Overlay::empty(),
        &GraphEditVm::RestoreConnection { edge_id: id(10) },
        &mut minter(),
    )
    .is_err());
}

#[test]
fn an_entry_without_a_node_offers_one_titled_by_its_name() {
    let dir = tempdir().expect("dir");
    let replica = open(dir.path());
    seeded(&replica);
    let graph = Graph::new(replica.as_ref(), DB);
    let bound = entry_answer(
        &graph,
        &Overlay::empty(),
        &id(70),
        Some("report.pdf"),
        &no_files,
    );
    assert_eq!(bound.node.expect("node").id, id(1));

    let bare = entry_answer(
        &graph,
        &Overlay::empty(),
        &id(71),
        Some("plan.md"),
        &no_files,
    );
    assert!(bare.node.is_none());
    assert_eq!(bare.create_for_entry, Some(id(71)));
    assert_eq!(bare.create_title.as_deref(), Some("plan.md"));

    // Once a node for it waits to sync, the entry shows that node.
    let made = plan(
        &graph,
        &Overlay::empty(),
        &GraphEditVm::CreateEntryNode {
            entry_id: id(71),
            title: "plan.md".to_owned(),
        },
        &mut minter(),
    )
    .expect("planned");
    let overlay = Overlay::new(
        &graph,
        vec![intent(1, State::Queued, Some(&made.change))],
        &BTreeMap::new(),
    );
    let waiting = entry_answer(&graph, &overlay, &id(71), Some("plan.md"), &no_files);
    let node = waiting.node.expect("waiting node");
    assert!(node.pending);
    assert_eq!(node.kind, "Resource");
}

/// "Create node" on a folder makes a `Collection` naming the folder by
/// `okf:directory` (the server binds a `Collection` to a `dir` only, and a
/// `Resource` on a folder never joins the collections outline); the graph
/// module keeps it, and the folder's entry shows it waiting.
#[tokio::test(flavor = "current_thread")]
async fn a_folder_s_node_is_a_collection_naming_it() {
    let dir = tempdir().expect("dir");
    let replica = open(dir.path());
    seeded(&replica);
    let d = dispatcher(dir.path(), &replica);
    let graph = Graph::new(replica.as_ref(), DB);
    let folder = id(72);
    let made = plan_over(
        &graph,
        &Overlay::empty(),
        &GraphEditVm::CreateEntryNode {
            entry_id: folder.clone(),
            title: "reports".to_owned(),
        },
        &|entry| (entry == folder).then_some(EntryKind::Dir),
        &mut minter(),
    )
    .expect("planned");
    let ChangeOp::CreateNode {
        kind, properties, ..
    } = &made.change.ops()[0]
    else {
        panic!("{:?}", made.change.ops());
    };
    assert_eq!(kind, "Collection");
    assert_eq!(
        properties.get(file_ref::DIRECTORY),
        Some(&json!(file_ref::text(DB, &folder)))
    );
    assert!(kept(&made, LinkState::Offline, &d).await.kept);
    let overlay = Overlay::new(
        &graph,
        queue(dir.path()).intents().expect("intents"),
        &BTreeMap::new(),
    );
    let waiting = entry_answer(&graph, &overlay, &folder, Some("reports"), &no_files);
    assert_eq!(waiting.node.expect("waiting node").kind, "Collection");
}

#[test]
fn a_domain_without_graph_rows_says_so() {
    let dir = tempdir().expect("dir");
    let replica = open(dir.path());
    let graph = Graph::new(replica.as_ref(), DB);
    let answer = entry_answer(&graph, &Overlay::empty(), &id(70), None, &no_files);
    assert_eq!(answer.sentence.as_deref(), Some(crate::ui::NOT_HERE));
    assert!(answer.create_for_entry.is_none());
}

#[test]
fn the_structure_view_walks_active_edges_and_stops_at_its_limit() {
    let dir = tempdir().expect("dir");
    let replica = open(dir.path());
    seeded(&replica);
    let graph = Graph::new(replica.as_ref(), DB);
    let one = neighbourhood(&graph, &Overlay::empty(), &id(1), 1, 50);
    let ids: Vec<&str> = one.nodes.iter().map(|n| n.node.id.as_str()).collect();
    // Revenue, Ana, Finance; never the archived edge's node.
    assert_eq!(ids.len(), 4);
    assert!(!ids.contains(&id(3).as_str()));
    assert!(!one.truncated);
    let two = neighbourhood(&graph, &Overlay::empty(), &id(1), 2, 50);
    // The archived node behind Revenue is not drawn.
    assert!(!two.nodes.iter().any(|n| n.node.id == id(5)));
    assert!(two.edges.iter().all(|e| e.id != id(15)));
    let cut = neighbourhood(&graph, &Overlay::empty(), &id(1), 2, 2);
    assert!(cut.truncated && cut.nodes.len() == 2);
    assert!(cut.sentence.is_some());
}

#[test]
fn collections_list_the_top_level_and_their_members() {
    let dir = tempdir().expect("dir");
    let replica = open(dir.path());
    seeded(&replica);
    let graph = Graph::new(replica.as_ref(), DB);
    let top = collections(&graph, None, 50);
    assert_eq!(top.items.len(), 1);
    assert_eq!(top.items[0].node.title, "Finance");
    assert_eq!(top.items[0].members, 2);
    let inside = collections(&graph, Some(&id(4)), 50);
    assert_eq!(inside.items.len(), 2);
    assert_eq!(inside.parent.expect("parent").title, "Finance");
}

#[test]
fn autocomplete_ranks_prefix_first_and_reads_typed_text_literally() {
    let dir = tempdir().expect("dir");
    let replica = open(dir.path());
    seeded(&replica);
    let graph = Graph::new(replica.as_ref(), DB);
    let titles = |typed: &str, kinds: &[String]| -> Vec<String> {
        suggest(
            &graph,
            &Overlay::empty(),
            GraphSuggestField::Nodes,
            typed,
            kinds,
            10,
        )
        .nodes
        .into_iter()
        .map(|n| n.title)
        .collect()
    };
    assert_eq!(titles("rep", &[]), ["Report 100% done", "Quarterly report"]);
    // `%` is a character, not a wildcard; archived nodes are never offered.
    assert_eq!(titles("100%", &[]), ["Report 100% done"]);
    assert!(!titles("old", &[]).iter().any(|t| t == "Old report"));
    assert_eq!(titles("", &["ex:Person".to_owned()]), ["Ana"]);

    let tags = suggest(
        &graph,
        &Overlay::empty(),
        GraphSuggestField::Tags,
        "Fin",
        &[],
        10,
    );
    assert_eq!(tags.tags[0].text, "finance");
    assert_eq!(tags.preview.as_deref(), Some("fin"));
    assert!(tags.can_create);

    let relations = suggest(
        &graph,
        &Overlay::empty(),
        GraphSuggestField::Relations,
        "ci",
        &[],
        10,
    );
    assert_eq!(relations.relations, ["ex:cites"]);
    assert!(!relations.can_create);
    assert!(relations.preview.expect("why").contains("namespace:name"));
    let reserved = suggest(
        &graph,
        &Overlay::empty(),
        GraphSuggestField::Relations,
        "",
        &[],
        10,
    );
    assert!(reserved.relations.iter().any(|r| r == "contains"));
    assert!(!reserved
        .relations
        .iter()
        .any(|r| r == "HAS_TAG" || r == "sources"));

    let keys = suggest(
        &graph,
        &Overlay::empty(),
        GraphSuggestField::PropertyKeys,
        "ex",
        &["Resource".to_owned()],
        10,
    );
    assert_eq!(keys.property_keys, ["ex:pages", "ex:status"]);
}

#[test]
fn every_outcome_reads_as_a_sentence() {
    assert_eq!(intent_sentence(State::Accepted, None).0, "saved");
    assert_eq!(intent_sentence(State::Proposed, None).0, "proposed");
    let (tone, sentence) = intent_sentence(State::Conflict, Some("revision_conflict"));
    assert_eq!(tone, "conflict");
    assert!(sentence.contains("reload"));
    let (tone, sentence) = intent_sentence(State::Rejected, Some("forbidden"));
    assert_eq!(tone, "refused");
    assert!(sentence.contains("you may not change"));
    assert_eq!(intent_sentence(State::Queued, None).0, "waiting");
}
