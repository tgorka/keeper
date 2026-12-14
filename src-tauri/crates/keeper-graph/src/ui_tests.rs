//! The Graph view's reads and edits over a real on-disk replica seeded as a
//! sync would leave it (no server), with this device's waiting edits as
//! the graph queue keeps them.

use std::collections::BTreeMap;
use std::path::Path;

use keeper_graph_api::{GraphEditVm, GraphSuggestField, GraphTargetVm, GraphValueInput};
use keeper_ports::{Replica, ReplicaSpec, RowOp};
use keeper_replica::SyncularReplica;
use serde_json::{json, Map, Value};
use tempfile::tempdir;

use crate::protocol::change::ChangeOp;
use crate::queue::{Intent, State};
use crate::ui::{
    collections, entry_answer, intent_sentence, neighbourhood, node_answer, plan, suggest, Graph,
    Overlay, Remembered, Touch,
};

const DB: &str = "tgdrive";

fn open(dir: &Path) -> SyncularReplica {
    SyncularReplica::open(ReplicaSpec {
        database: DB.to_owned(),
        path: dir.join("graph.sqlite"),
        client_id: Some("dev1".to_owned()),
        link: None,
        units: Vec::new(),
        watch_presence: None,
    })
    .expect("opens")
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

fn head(seq: &str) -> RowOp {
    upsert(
        "kg_head",
        with(
            stamp(),
            json!({"id": DB, "graph_seq": seq, "event_id": "e"}),
        ),
    )
}

fn queued(n: u32, change: &crate::protocol::change::Change) -> Intent {
    Intent {
        request_id: id(900 + n),
        state: State::Queued,
        last_cause: None,
        outcome_code: None,
        graph_seq: None,
        payload: Some(change.payload()),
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
/// file-bound resource, an archived edge and an archived node.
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
        head("7"),
    ];
    ops.extend(tag_rows(20, 1, "finance/q4"));
    ops.extend(tag_rows(22, 2, "finance"));
    replica.mutate(ops).expect("seeded");
}

#[test]
fn a_node_reads_its_properties_tags_connections_and_files_from_the_replica() {
    let dir = tempdir().expect("dir");
    let replica = open(dir.path());
    seeded(&replica);
    let graph = Graph::new(&replica, DB);
    let files =
        |entry: &str| (entry == id(70)).then(|| ("work".to_owned(), "q4/report.pdf".to_owned()));
    let answer = node_answer(&graph, &Overlay::empty(), &id(1), &files);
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
    assert_eq!(vm.files.len(), 1);
    assert_eq!(vm.files[0].place, "work/q4/report.pdf");
}

#[test]
fn an_offline_edit_names_the_revision_the_edits_waiting_ahead_of_it_leave() {
    let dir = tempdir().expect("dir");
    let replica = open(dir.path());
    seeded(&replica);
    let graph = Graph::new(&replica, DB);
    let mut mint = minter();

    // First edit, nothing waiting: the replica's revision.
    let first = plan(
        &graph,
        &Overlay::empty(),
        &GraphEditVm::AddTag {
            node_id: id(1),
            tag: "  #Board Pack ".to_owned(),
        },
        &mut mint,
    )
    .expect("planned");
    assert!(matches!(
        &first.change.ops()[0],
        ChangeOp::AddTag { tag, expected_revision: Some(r), .. } if tag == "board-pack" && r == "3"
    ));

    // A second edit while the first waits: one revision on.
    let overlay = Overlay::new(&graph, vec![queued(1, &first.change)], &BTreeMap::new());
    let second = plan(
        &graph,
        &overlay,
        &GraphEditVm::SetTitle {
            node_id: id(1),
            title: "Q4 report".to_owned(),
        },
        &mut mint,
    )
    .expect("planned");
    assert!(matches!(
        &second.change.ops()[0],
        ChangeOp::UpdateNode { expected_revision, .. } if expected_revision == "4"
    ));

    // The waiting tag shows as adding, never as the node's own.
    let vm = node_answer(&graph, &overlay, &id(1), &no_files)
        .node
        .expect("node");
    let pending = vm
        .tags
        .iter()
        .find(|t| t.text == "board-pack")
        .expect("tag");
    assert_eq!(pending.pending.as_deref(), Some("adding"));
    assert_eq!(vm.intents.len(), 1);
    assert_eq!(vm.intents[0].tone, "waiting");
    assert_eq!(overlay.waiting(), 1);
}

#[test]
fn an_accepted_edit_counts_until_the_replica_holds_its_event() {
    let dir = tempdir().expect("dir");
    let replica = open(dir.path());
    seeded(&replica);
    let graph = Graph::new(&replica, DB);
    let accepted = |seq: &str| Intent {
        request_id: id(990),
        state: State::Accepted,
        last_cause: None,
        outcome_code: Some("accepted".to_owned()),
        graph_seq: Some(seq.to_owned()),
        payload: None,
        enqueued_at_ms: 1,
        updated_at_ms: 2,
    };
    let mut remembered = BTreeMap::new();
    let mut touch = Touch::default();
    touch.nodes.insert(id(1));
    touch.named.insert(id(1));
    remembered.insert(
        id(990),
        Remembered {
            summary: "Rename".to_owned(),
            touch,
        },
    );
    let edit = GraphEditVm::SetProperty {
        node_id: id(1),
        key: "ex:status".to_owned(),
        value: GraphValueInput::Text("final".to_owned()),
    };
    let expected = |overlay: &Overlay| match &plan(&graph, overlay, &edit, &mut minter())
        .expect("planned")
        .change
        .ops()[0]
    {
        ChangeOp::UpdateNode {
            expected_revision, ..
        } => expected_revision.clone(),
        other => panic!("{other:?}"),
    };
    // The head (7) has not reached the event (seq 10): its revision is ahead.
    let ahead = Overlay::new(&graph, vec![accepted("10")], &remembered);
    assert_eq!(expected(&ahead), "4");
    assert!(ahead.arrived().is_empty());
    // It arrived (seq 7, numerically, not as text): the replica speaks.
    let arrived = Overlay::new(&graph, vec![accepted("07")], &remembered);
    assert_eq!(expected(&arrived), "3");
    assert_eq!(arrived.arrived(), vec![id(990)]);
}

#[test]
fn a_node_only_a_waiting_edit_creates_is_shown_pending_and_editable() {
    let dir = tempdir().expect("dir");
    let replica = open(dir.path());
    seeded(&replica);
    let graph = Graph::new(&replica, DB);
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
            },
        },
        &mut mint,
    )
    .expect("planned");
    let new_id = made.created_node.clone().expect("a new node");
    // The new endpoint is created in the same change: no lifecycle
    // precondition for it, the existing one's for the other end.
    assert!(matches!(
        &made.change.ops()[1],
        ChangeOp::CreateEdge { from_lifecycle_revision: Some(f), to_lifecycle_revision: None, .. }
            if f == "1"
    ));

    let overlay = Overlay::new(&graph, vec![queued(1, &made.change)], &BTreeMap::new());
    let vm = node_answer(&graph, &overlay, &new_id, &no_files)
        .node
        .expect("pending node");
    assert!(vm.pending && vm.revision.is_none());
    assert_eq!(vm.connections.len(), 1);
    assert_eq!(vm.connections[0].pending.as_deref(), Some("adding"));
    // An edit of it names the revision its creation leaves.
    let tagged = plan(
        &graph,
        &overlay,
        &GraphEditVm::AddTag {
            node_id: new_id.clone(),
            tag: "kpi".to_owned(),
        },
        &mut mint,
    )
    .expect("planned");
    assert!(matches!(
        &tagged.change.ops()[0],
        ChangeOp::AddTag { expected_revision: Some(r), .. } if r == "1"
    ));
    // The structure view draws it beside the accepted graph.
    let around = neighbourhood(&graph, &overlay, &id(2), 1, 50);
    assert!(around
        .nodes
        .iter()
        .any(|n| n.node.id == new_id && n.node.pending));
    assert!(around.edges.iter().any(|e| e.pending && e.to == new_id));
}

#[test]
fn edits_outside_the_rules_are_refused_with_a_sentence_before_anything_is_kept() {
    let dir = tempdir().expect("dir");
    let replica = open(dir.path());
    seeded(&replica);
    let graph = Graph::new(&replica, DB);
    let refuse = |edit: GraphEditVm| {
        plan(&graph, &Overlay::empty(), &edit, &mut minter()).expect_err("refused")
    };
    assert!(refuse(GraphEditVm::Connect {
        node_id: id(1),
        relation: "cites".to_owned(),
        outgoing: true,
        target: GraphTargetVm::Existing { id: id(6) },
    })
    .contains("namespace:name"));
    assert!(refuse(GraphEditVm::Connect {
        node_id: id(1),
        relation: "ex:cites".to_owned(),
        outgoing: true,
        target: GraphTargetVm::Existing { id: id(2) },
    })
    .contains("already connected"));
    assert!(refuse(GraphEditVm::AddTag {
        node_id: id(1),
        tag: "Finance/Q4".to_owned(),
    })
    .contains("already has"));
    assert!(refuse(GraphEditVm::AddTag {
        node_id: id(1),
        tag: "#---".to_owned(),
    })
    .contains("Not a tag"));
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
    assert!(refuse(GraphEditVm::CreateNode {
        title: "X".to_owned(),
        node_kind: "Tag".to_owned(),
    })
    .contains("namespace:Name"));
}

#[test]
fn archiving_a_connection_names_the_edge_and_both_endpoints_revisions() {
    let dir = tempdir().expect("dir");
    let replica = open(dir.path());
    seeded(&replica);
    let graph = Graph::new(&replica, DB);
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
    assert!(planned.touch.named.contains(&id(1)) && planned.touch.named.contains(&id(2)));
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
    let graph = Graph::new(&replica, DB);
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
    let overlay = Overlay::new(&graph, vec![queued(1, &made.change)], &BTreeMap::new());
    let waiting = entry_answer(&graph, &overlay, &id(71), Some("plan.md"), &no_files);
    let node = waiting.node.expect("waiting node");
    assert!(node.pending);
    assert_eq!(node.kind, "Resource");
}

#[test]
fn a_domain_without_graph_rows_says_so() {
    let dir = tempdir().expect("dir");
    let replica = open(dir.path());
    let graph = Graph::new(&replica, DB);
    let answer = entry_answer(&graph, &Overlay::empty(), &id(70), None, &no_files);
    assert_eq!(answer.sentence.as_deref(), Some(crate::ui::NOT_HERE));
    assert!(answer.create_for_entry.is_none());
}

#[test]
fn the_structure_view_walks_active_edges_and_stops_at_its_limit() {
    let dir = tempdir().expect("dir");
    let replica = open(dir.path());
    seeded(&replica);
    let graph = Graph::new(&replica, DB);
    let one = neighbourhood(&graph, &Overlay::empty(), &id(1), 1, 50);
    let ids: Vec<&str> = one.nodes.iter().map(|n| n.node.id.as_str()).collect();
    // Revenue, Ana, Finance; never the archived edge's node.
    assert_eq!(ids.len(), 4);
    assert!(!ids.contains(&id(3).as_str()));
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
    let graph = Graph::new(&replica, DB);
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
    let graph = Graph::new(&replica, DB);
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
    assert!(!reserved.relations.iter().any(|r| r == "HAS_TAG"));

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
