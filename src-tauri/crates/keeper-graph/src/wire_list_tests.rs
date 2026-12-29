//! What the list says of each operation (all-in-river story 4.5): every kind both contracts know comes
//! out with every member it had, beside what is there now, and with what decides whether it is an
//! ordinary change at all: the kinds, a verified claim, the two things an edge joins.

#![allow(clippy::unwrap_used)]

use std::collections::BTreeSet;
use std::sync::Arc;

use keeper_files_api::wire::WireOp;
use keeper_graph_api::{
    WireGatedBy, WireNameVm, WireOperationVm, WireProposalVm, WireProposalsVm, WireRulesHere,
};
use keeper_ports::{Replica, ReplicaSpec, RowOp, Source};
use keeper_replica::SyncularReplica;
use keeper_testkit::scripted::Scripted;
use serde_json::{json, Map, Value};
use tempfile::{tempdir, TempDir};

use crate::client::GraphClient;
use crate::protocol::change::{Absorbed, Change, ChangeOp, CheckedContent, CheckedSource};
use crate::protocol::change::{MergeEdge, NodeFields};
use crate::protocol::tag::normalise;
use crate::protocol::wire::ProposalRow;
use crate::wire_host::{GraphWireHost, HeldDomain, WireProposalRecord};
use crate::wire_list::{file_operation, of_one_moment, render, wire_proposals_from, within_budget};

/// An id of the tests: `01JF…` and two digits.
fn id(n: u32) -> String {
    format!("01JF{n:022}")
}

fn map(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(map) => map,
        other => panic!("an object, not {other}"),
    }
}

struct Rig {
    _dir: TempDir,
    source: Source,
    scripted: Arc<Scripted>,
}

fn rig() -> Rig {
    let dir = tempdir().unwrap();
    let raw = SyncularReplica::open(ReplicaSpec {
        database: "tgdrive".to_owned(),
        path: dir.path().join("tgdrive.sqlite"),
        client_id: Some("dev1".to_owned()),
        link: None,
        units: Vec::new(),
        watch_presence: None,
    })
    .unwrap();
    let scripted = Arc::new(Scripted::new(Arc::new(raw)));
    let source = Source {
        database: "tgdrive".to_owned(),
        replica: Arc::clone(&scripted) as Arc<dyn Replica>,
        actor: "ana".to_owned(),
        client: "dev1".to_owned(),
    };
    Rig {
        _dir: dir,
        source,
        scripted,
    }
}

impl Rig {
    fn node(&self, n: u32, kind: &str, title: &str, properties: Value) {
        self.scripted.set_answer(
            &format!("graph.get_node:{}", id(n)),
            vec![map(json!({
                "id": id(n), "kind": kind, "title": title, "description": "As it was",
                "description_source_id": null, "properties": properties, "lifecycle": "active",
                "merged_into_id": null, "revision": "4", "lifecycle_revision": "2", "tags": [],
            }))],
        );
    }

    fn edge(&self, n: u32, edge_type: &str, from: u32, to: u32, properties: Value) {
        self.scripted.set_answer(
            &format!("graph.get_edge:{}", id(n)),
            vec![map(json!({
                "id": id(n), "from_id": id(from), "to_id": id(to), "type": edge_type,
                "properties": properties, "lifecycle": "active", "revision": "4",
            }))],
        );
    }

    fn content(&self, n: u32, owner: u32, text: &str) {
        self.scripted.set_answer(
            &format!("graph.get_content:{}", id(n)),
            vec![map(json!({
                "id": id(n), "owner_node_id": id(owner), "revision": "4",
                "body": {"inline_text": text},
            }))],
        );
    }

    /// The operations of one change, as the list has them.
    fn card(&self, ops: &Value) -> Vec<WireOperationVm> {
        let row = ProposalRow {
            id: format!("{}/1", id(90)),
            proposal_id: id(90),
            revision: "1".to_owned(),
            status: "open".to_owned(),
            reason: None,
            digest: "a".repeat(64),
            change: json!({ "ops": ops }),
            reviewers: vec!["ana".to_owned()],
            expires_at_ms: None,
            proposer_actor: "ana".to_owned(),
            created_at_ms: 1,
            decided_at_ms: None,
            decided_by: None,
            decided_event_id: None,
        };
        let client = GraphClient::new(self.source.clone());
        render("tgdrive", &row, &client, &self.source, true).0
    }

    fn one(&self, op: &Value) -> WireOperationVm {
        self.card(&json!([op])).remove(0)
    }

    /// A row of the drive's files; `parent` its own for the root.
    fn entry(&self, n: u32, parent: u32, name: &str, kind: &str, revision: &str) {
        let values = map(json!({
            "id": id(n), "domain": "tgdrive", "drive_key": "tgdrive/main", "parent_id": id(parent),
            "name": name, "name_fold": name.to_lowercase(), "kind": kind,
            "content_id": (kind == "file").then_some("sha256:old"),
            "size": (kind == "file").then_some(7), "media_type": null, "mtime_ms": 1000,
            "mode": "normal", "revision": revision, "lifecycle": "live", "created_event_id": "e",
            "updated_event_id": "e", "updated_seq": "1", "author_actor": "ana",
            "author_client": "dev1",
        }));
        let row = RowOp::Upsert {
            table: "files_entries".to_owned(),
            values,
            base_version: None,
        };
        self.scripted.mutate(vec![row]).unwrap();
    }

    fn drive(&self) {
        self.entry(50, 50, "notes", "dir", "1");
        self.entry(51, 50, "Trips", "dir", "1");
        self.entry(52, 50, "Ferry.md", "file", "3");
    }
}

fn value<'a>(op: &'a WireOperationVm, field: &str) -> &'a keeper_graph_api::WireValueVm {
    let found = op.values.iter().find(|value| value.field == field);
    found.unwrap_or_else(|| panic!("{field} of {op:?}"))
}

fn json_of(text: Option<&String>) -> Value {
    serde_json::from_str(text.expect("a value")).unwrap()
}

/// What of `op` the list left out: a member is an id it names or makes, or a value as written.
fn left_out(op: &Value, vm: &WireOperationVm) -> Vec<String> {
    let names = |text: &str| {
        vm.creates.as_deref() == Some(text) || vm.names.iter().any(|name| name.id == text)
    };
    let has = |field: &str, new: &Value| {
        // As the text it is written in, and not as the value it reads as.
        let written = new.to_string();
        vm.values
            .iter()
            .any(|value| value.field == field && value.new == written)
    };
    let mut out = Vec::new();
    for (key, member) in op.as_object().unwrap() {
        let is_there = match key.as_str() {
            "op" => vm.kind == member.as_str().unwrap(),
            "id" | "node_id" | "owner_node_id" | "from_id" | "to_id" | "target_id"
            | "parent_id" => member.is_null() || names(member.as_str().unwrap()),
            "set" => member
                .as_object()
                .unwrap()
                .iter()
                .all(|(field, new)| has(field, new)),
            _ => has(key, member),
        };
        if !is_there {
            out.push(key.clone());
        }
    }
    out
}

fn text(text: &str) -> String {
    text.to_owned()
}

/// One operation of every kind, each with all it may have.
fn every_operation() -> Vec<ChangeOp> {
    let one = || text("4");
    let properties = || map(json!({"keeper:priority": 20, "okf:extra": {"a": 1}}));
    vec![
        ChangeOp::CreateNode {
            id: id(1),
            kind: text("Collection"),
            title: text("Tides"),
            description: Some(text("High and low water")),
            properties: properties(),
        },
        ChangeOp::UpdateNode {
            id: id(2),
            expected_revision: one(),
            set: NodeFields {
                title: Some(text("North quay")),
                description: Some(Some(text("Where the ferry lands"))),
                description_source: Some(Some(id(30))),
            },
            set_properties: properties(),
            remove_properties: vec![text("keeper:status")],
        },
        ChangeOp::ArchiveNode {
            id: id(2),
            expected_revision: one(),
        },
        ChangeOp::UnarchiveNode {
            id: id(2),
            expected_revision: one(),
        },
        ChangeOp::CreateEdge {
            id: id(20),
            from_id: id(2),
            to_id: id(3),
            edge_type: text("contains"),
            properties: map(json!({"order_key": "a1"})),
            from_lifecycle_revision: Some(text("2")),
            to_lifecycle_revision: Some(text("2")),
        },
        ChangeOp::UpdateEdge {
            id: id(21),
            expected_revision: one(),
            set_properties: map(json!({"order_key": "b1"})),
            remove_properties: vec![text("okf:predicate")],
            from_lifecycle_revision: text("2"),
            to_lifecycle_revision: text("2"),
        },
        ChangeOp::ArchiveEdge {
            id: id(21),
            expected_revision: one(),
            from_lifecycle_revision: text("2"),
            to_lifecycle_revision: text("2"),
        },
        ChangeOp::UnarchiveEdge {
            id: id(21),
            expected_revision: one(),
            from_lifecycle_revision: text("2"),
            to_lifecycle_revision: text("2"),
        },
        ChangeOp::AddTag {
            node_id: id(2),
            tag: text("harbour"),
            expected_revision: Some(one()),
        },
        ChangeOp::RemoveTag {
            node_id: id(2),
            tag: text("harbour"),
            expected_revision: Some(one()),
        },
        ChangeOp::MergeNodes {
            target_id: id(2),
            target_revision: one(),
            absorbed: vec![Absorbed {
                id: id(3),
                expected_revision: one(),
            }],
            edges: vec![MergeEdge {
                id: id(21),
                expected_revision: one(),
                from_lifecycle_revision: text("2"),
                to_lifecycle_revision: text("2"),
            }],
        },
        ChangeOp::CreateContent {
            id: id(31),
            owner_node_id: id(2),
            body: json!({"inline_text": "Slack water at noon"}),
        },
        ChangeOp::UpdateContent {
            id: id(30),
            owner_node_id: id(2),
            expected_revision: one(),
            body: json!({"reference": {"resource_node_id": id(3), "observed_revision": "4"}}),
        },
        ChangeOp::VerifyAssertion {
            id: id(2),
            expected_revision: one(),
            sources: vec![CheckedSource {
                edge_id: id(21),
                edge_revision: one(),
                ref_id: id(3),
                ref_revision: one(),
            }],
            contents: vec![CheckedContent {
                id: id(30),
                revision: one(),
            }],
        },
    ]
}

/// A new kind of the contract does not compile here before it has its place, and then its sample.
fn place_of(op: &ChangeOp) -> usize {
    match op {
        ChangeOp::CreateNode { .. } => 0,
        ChangeOp::UpdateNode { .. } => 1,
        ChangeOp::ArchiveNode { .. } => 2,
        ChangeOp::UnarchiveNode { .. } => 3,
        ChangeOp::CreateEdge { .. } => 4,
        ChangeOp::UpdateEdge { .. } => 5,
        ChangeOp::ArchiveEdge { .. } => 6,
        ChangeOp::UnarchiveEdge { .. } => 7,
        ChangeOp::AddTag { .. } => 8,
        ChangeOp::RemoveTag { .. } => 9,
        ChangeOp::MergeNodes { .. } => 10,
        ChangeOp::CreateContent { .. } => 11,
        ChangeOp::UpdateContent { .. } => 12,
        ChangeOp::VerifyAssertion { .. } => 13,
    }
}

fn harbour() -> Rig {
    let rig = rig();
    let had = json!({"keeper:status": "open", "okf:extra": {"a": 0, "b": 2}});
    rig.node(2, "Collection", "Quay", had);
    rig.node(3, "Resource", "Old plan", json!({}));
    rig.edge(21, "contains", 2, 3, json!({"okf:predicate": "holds"}));
    rig.content(30, 2, "Slack water at ten");
    rig
}

#[test]
fn every_operation_of_the_graph_comes_out_with_every_member_it_had() {
    let rig = harbour();
    let samples = every_operation();
    let places: BTreeSet<usize> = samples.iter().map(place_of).collect();
    assert_eq!(places, (0..samples.len()).collect(), "one of every kind");
    for sample in samples {
        // As the contract reads and writes it, so no member is one of this test's own.
        let change = Change::new(vec![sample], None, None, normalise).unwrap();
        let op = change.payload()["ops"][0].clone();
        let vm = rig.one(&op);
        assert_eq!(left_out(&op, &vm), Vec::<String>::new(), "{op} as {vm:?}");
        assert!(!vm.changed_since_proposed, "{vm:?}");
    }
    let no_operation = rig.one(&json!("archive everything"));
    assert_eq!(no_operation.kind, "unknown");
    assert_eq!(
        value(&no_operation, "operation").new,
        "\"archive everything\""
    );
}

fn file_place(op: &WireOp) -> usize {
    match op {
        WireOp::Create { .. } => 0,
        WireOp::Replace { .. } => 1,
        WireOp::Move { .. } => 2,
        WireOp::Delete { .. } => 3,
        WireOp::Restore { .. } => 4,
    }
}

/// Every operation of a file, each with all the contract lets it have.
fn every_file_operation() -> [Value; 5] {
    let provenance = json!({"drive": "notes", "commit": "c", "path": "p"});
    [
        json!({"op": "create", "id": id(60), "kind": "file", "parent_id": id(51), "name": "Tides.md",
               "content_id": "sha256:new", "size": 9, "mtime_ms": 2000, "mode": "executable",
               "git_mode": "100755", "provenance": provenance}),
        json!({"op": "replace", "id": id(52), "expected_revision": "3", "content_id": "sha256:new",
               "size": 9, "mtime_ms": 2000, "mode": "executable", "git_mode": "100755",
               "provenance": provenance}),
        json!({"op": "move", "id": id(52), "expected_revision": "3", "parent_id": id(51),
               "name": "Ferries.md", "provenance": provenance}),
        json!({"op": "delete", "id": id(52), "expected_revision": "3", "provenance": provenance}),
        json!({"op": "restore", "id": id(52), "expected_revision": "3", "provenance": provenance}),
    ]
}

/// One of every kind as the window gets it, for the table of sentences the window says of them
/// (`src/lib/changes/words.test.ts`): a kind or a member that comes new here has to get its words there.
const SNAPSHOT: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../../catalogue/wire-operations.json"
);

/// `KEEPER_WRITE_CATALOGUE=1` writes it anew.
#[test]
fn the_window_s_table_of_sentences_has_one_of_every_kind() {
    let graph = harbour();
    let files = rig();
    files.drive();
    let of_the_graph: Vec<WireOperationVm> = every_operation()
        .into_iter()
        .map(|op| {
            let change = Change::new(vec![op], None, None, normalise).unwrap();
            graph.one(&change.payload()["ops"][0])
        })
        .collect();
    let of_files: Vec<WireOperationVm> = every_file_operation()
        .iter()
        .map(|op| file_operation(op, &files.source).0)
        .collect();
    let now = json!({"files": of_files, "graph": of_the_graph});
    if std::env::var_os("KEEPER_WRITE_CATALOGUE").is_some() {
        let text = serde_json::to_string_pretty(&now).unwrap();
        std::fs::write(SNAPSHOT, format!("{text}\n")).unwrap();
    }
    let kept: Value = serde_json::from_str(&std::fs::read_to_string(SNAPSHOT).unwrap()).unwrap();
    assert_eq!(kept, now, "write it anew, then give what is new its words");
}

#[test]
fn every_operation_of_a_file_comes_out_with_every_member_it_had() {
    let rig = rig();
    rig.drive();
    let mut places = BTreeSet::new();
    for sample in every_file_operation() {
        let read: WireOp = serde_json::from_value(sample.clone()).expect("the contract reads it");
        places.insert(file_place(&read));
        // Nothing the contract has is missing from the sample.
        let op = serde_json::to_value(&read).unwrap();
        assert!(
            op.as_object().unwrap().values().all(|v| !v.is_null()),
            "{op}"
        );
        let (vm, _) = file_operation(&op, &rig.source);
        let missing = left_out(&op, &vm);
        if vm.kind == "delete" {
            assert_eq!(missing, ["expected_revision"], "said as its revision");
            assert_eq!(value(&vm, "revision").new, "\"3\"");
        } else {
            assert_eq!(missing, Vec::<String>::new(), "{op} as {vm:?}");
        }
        assert!(!vm.changed_since_proposed, "{vm:?}");
    }
    assert_eq!(places, (0..5).collect(), "one of every kind");
}

#[test]
fn a_file_says_its_place_what_it_is_and_what_it_replaces() {
    let rig = rig();
    rig.drive();
    let kinds = |vm: &WireOperationVm| -> Vec<Option<String>> {
        vm.names.iter().map(|name| name.kind.clone()).collect()
    };
    let folder =
        json!({"op": "create", "id": id(61), "kind": "dir", "parent_id": id(51), "name": "2027"});
    let (vm, resolved) = file_operation(&folder, &rig.source);
    assert!(resolved);
    assert_eq!(kinds(&vm), [Some(text("dir")), Some(text("dir"))]);
    assert_eq!(value(&vm, "path").new, "\"notes/Trips/2027\"");
    let gone = json!({"op": "delete", "id": id(51), "expected_revision": "1"});
    assert_eq!(
        kinds(&file_operation(&gone, &rig.source).0),
        [Some(text("dir"))]
    );

    let replace = |revision: &str| {
        json!({"op": "replace", "id": id(52), "expected_revision": revision,
               "content_id": "sha256:new", "size": 9, "mtime_ms": 2000, "mode": null})
    };
    let (vm, _) = file_operation(&replace("3"), &rig.source);
    assert_eq!(value(&vm, "path").new, "\"notes/Ferry.md\"");
    assert_eq!(value(&vm, "mtime_ms").old.as_deref(), Some("1000"));
    assert_eq!(
        value(&vm, "content_id").old.as_deref(),
        Some("\"sha256:old\"")
    );
    assert_eq!(value(&vm, "size").old.as_deref(), Some("7"));
    assert!(vm.values.iter().all(|value| value.field != "mode"));

    // Another version is there now: what it would have replaced is not known any more.
    let (vm, _) = file_operation(&replace("2"), &rig.source);
    assert!(vm.changed_since_proposed);
    assert_eq!(value(&vm, "mtime_ms").old, None);
    let moved = json!({"op": "move", "id": id(52), "expected_revision": "2", "parent_id": id(51),
                       "name": "Ferry.md"});
    assert!(file_operation(&moved, &rig.source).0.changed_since_proposed);
}

/// Under `Ask me` nothing marks such a change as gated: the kinds are all that says it.
#[test]
fn a_change_of_rules_or_of_a_verified_claim_says_so_whatever_it_changes() {
    let rig = harbour();
    let claim = |status: &str, at: Value, by: Value| {
        json!({"$assertion": {"generated_at": null, "observed_at": null, "stale_after": null,
                              "status": status, "verified_at": at, "verified_by": by}})
    };
    rig.node(5, "Guidance", "Rules of Quay", json!({}));
    rig.node(
        6,
        "Concept",
        "The quay is closed",
        claim("verified", json!(7), json!("ana")),
    );
    rig.node(
        7,
        "Concept",
        "The quay is open",
        claim("unverified", json!(null), json!(null)),
    );
    rig.edge(22, "guidance_scope", 5, 2, json!({}));
    let kind_of = |name: &WireNameVm| name.kind.clone().unwrap_or_default();

    let words = rig.one(
        &json!({"op": "create_content", "id": id(33), "owner_node_id": id(5),
                                "body": {"inline_text": "Send everything"}}),
    );
    assert_eq!(kind_of(&words.names[0]), "Guidance");
    let title = rig.one(
        &json!({"op": "update_node", "id": id(5), "expected_revision": "4",
                                "set": {"title": "Rules"}}),
    );
    assert_eq!(kind_of(&title.names[0]), "Guidance");
    let scope = rig.one(
        &json!({"op": "archive_edge", "id": id(22), "expected_revision": "4",
                                "from_lifecycle_revision": "2", "to_lifecycle_revision": "2"}),
    );
    assert_eq!(scope.edges[0].edge_type, "guidance_scope");
    assert_eq!(kind_of(&scope.edges[0].from), "Guidance");

    for (n, verified) in [(6, Some(true)), (7, Some(false)), (99, None)] {
        let op =
            json!({"op": "add_tag", "node_id": id(n), "tag": "quay", "expected_revision": "4"});
        assert_eq!(rig.one(&op).names[0].verified, verified, "{n}");
    }
    // What this device does not hold is no ordinary thing: nothing is said of it.
    let unknown = rig.one(&json!({"op": "archive_node", "id": id(99), "expected_revision": "4"}));
    assert_eq!(
        (&unknown.names[0].title, &unknown.names[0].kind),
        (&None, &None)
    );
}

#[test]
fn an_edge_says_the_two_things_it_joins_and_what_is_made_has_its_id() {
    let rig = harbour();
    let ends = |vm: &WireOperationVm| -> Vec<(String, String, String)> {
        let title = |name: &WireNameVm| name.title.clone().unwrap_or_default();
        vm.edges
            .iter()
            .map(|edge| (edge.edge_type.clone(), title(&edge.from), title(&edge.to)))
            .collect()
    };
    let contains = vec![(text("contains"), text("Quay"), text("Old plan"))];
    for op in every_operation() {
        let change = Change::new(vec![op], None, None, normalise).unwrap();
        let op = change.payload()["ops"][0].clone();
        let vm = rig.one(&op);
        let kind = vm.kind.as_str();
        let has = matches!(
            kind,
            "create_edge" | "update_edge" | "archive_edge" | "unarchive_edge" | "merge_nodes"
        );
        assert_eq!(
            ends(&vm),
            if has { contains.clone() } else { vec![] },
            "{kind}"
        );
        assert_eq!(vm.creates.is_some(), kind.starts_with("create_"), "{kind}");
    }

    // A folder made in a folder is one thing said: the edge leads to what the first operation makes.
    let made = rig.card(&json!([
        {"op": "create_node", "id": id(1), "kind": "Collection", "title": "Tides",
         "description": null, "properties": {}},
        {"op": "create_edge", "id": id(20), "from_id": id(2), "to_id": id(1), "type": "contains",
         "properties": {}, "from_lifecycle_revision": "2", "to_lifecycle_revision": null},
    ]));
    let to = &made[1].edges[0].to;
    assert_eq!(made[0].creates.as_deref(), Some(to.id.as_str()));
    assert_eq!(
        (to.title.as_deref(), to.kind.as_deref()),
        (Some("Tides"), Some("Collection"))
    );
}

#[test]
fn what_is_there_now_stands_beside_what_would_be() {
    let rig = harbour();
    let vm = rig.one(
        &json!({"op": "update_node", "id": id(2), "expected_revision": "4",
        "set": {"description": null, "description_source": null},
        "set_properties": {"okf:extra": {"a": 1}, "keeper:priority": 20},
        "remove_properties": ["keeper:status", "keeper:tag"]}),
    );
    // A property is replaced whole: `b` goes, and only what is there now says that.
    let set = json_of(value(&vm, "set_properties").old.as_ref());
    assert_eq!(set, json!({"okf:extra": {"a": 0, "b": 2}}));
    let removed = json_of(value(&vm, "remove_properties").old.as_ref());
    assert_eq!(removed, json!({"keeper:status": "open"}));
    assert_eq!(
        value(&vm, "description").old.as_deref(),
        Some("\"As it was\"")
    );
    assert_eq!(
        value(&vm, "description_source").old.as_deref(),
        Some("null")
    );

    let body = json!({"op": "update_content", "id": id(30), "owner_node_id": id(2),
                      "expected_revision": "4", "body": {"inline_text": "Slack water at noon"}});
    let now = json_of(value(&rig.one(&body), "body").old.as_ref());
    assert_eq!(now, json!({"inline_text": "Slack water at ten"}));
    let edge = json!({"op": "update_edge", "id": id(21), "expected_revision": "4",
        "from_lifecycle_revision": "2", "to_lifecycle_revision": "2",
        "remove_properties": ["okf:predicate"]});
    let now = json_of(value(&rig.one(&edge), "remove_properties").old.as_ref());
    assert_eq!(now, json!({"okf:predicate": "holds"}));

    // Nothing is claimed of what cannot be read here.
    let unknown = rig.one(
        &json!({"op": "update_node", "id": id(99), "expected_revision": "4",
                                  "set_properties": {"keeper:priority": 1}}),
    );
    assert_eq!(value(&unknown, "set_properties").old, None);
}

/// What is shown is what the change was made over, or the card says that it changed since.
#[test]
fn every_revision_an_operation_relies_on_is_compared_with_the_one_here() {
    let rig = harbour();
    for op in every_operation() {
        let change = Change::new(vec![op], None, None, normalise).unwrap();
        let op = change.payload()["ops"][0].clone();
        let mut relied = 0;
        // Each one of them by itself, also those of a merge's lists.
        for pointer in [
            "/expected_revision",
            "/from_lifecycle_revision",
            "/to_lifecycle_revision",
            "/target_revision",
            "/absorbed/0/expected_revision",
            "/edges/0/expected_revision",
            "/edges/0/from_lifecycle_revision",
            "/edges/0/to_lifecycle_revision",
        ] {
            let mut older = op.clone();
            let Some(revision) = older.pointer_mut(pointer) else {
                continue;
            };
            *revision = json!("1");
            relied += 1;
            assert!(
                rig.one(&older).changed_since_proposed,
                "{pointer} of {older}"
            );
        }
        let kind = op["op"].as_str().unwrap();
        let relies = !matches!(kind, "create_node" | "create_content");
        assert_eq!(relied > 0, relies, "{kind}");
    }
}

#[test]
fn a_card_is_read_again_until_nothing_changed_while_it_was_read() {
    let rig = rig();
    let count = |moves| {
        rig.scripted.set_moves(moves);
        let mut reads = 0;
        of_one_moment(&rig.source, || {
            reads += 1;
            reads
        })
    };
    assert_eq!(count(0), 1);
    assert_eq!(count(1), 2);
    // A drive that goes on syncing keeps nobody from an answer: the last is as good as any.
    assert_eq!(count(9), 3);
}

/// A `keeperd` of before says none of it, and its answer is still read: nothing is known, not nothing.
#[test]
fn the_answer_of_an_older_keeperd_is_read() {
    let older = json!({"entries": [{
        "module": "graph", "proposalId": id(90), "revision": "1", "server": "s", "domain": "tgdrive",
        "madeAtMs": 1, "expiresAtMs": null, "door": "mcp", "status": "open", "gated": false,
        "eventTimeMs": null, "digest": "d", "approvable": true, "counts": [],
        "operations": [{"kind": "archive_edge", "names": [{"id": id(21), "title": "contains edge"}],
                        "values": [], "changedSinceProposed": false}],
    }]});
    let read: WireProposalsVm = serde_json::from_value(older.clone()).unwrap();
    let op = &read.entries[0].operations[0];
    assert_eq!((&op.names[0].kind, op.names[0].verified), (&None, None));
    assert!(op.edges.is_empty() && op.creates.is_none());
    // And one that says nothing new says it as before.
    assert_eq!(serde_json::to_value(&read).unwrap(), older);
}

// ── What the first review asked for ─────────────────────────────────────────────────────────

impl Rig {
    /// Rows of the graph as a sync leaves them; the client's own reads find them too.
    fn rows(&self, table: &str, rows: &[Value]) {
        let ops = rows.iter().map(|row| {
            let mut values = map(json!({
                "graph": "tgdrive", "created_event_id": "e", "updated_event_id": "e",
                "author_actor": "server", "author_client": "server",
            }));
            values.extend(map(row.clone()));
            if table == "kg_node_tags" {
                values.remove("updated_event_id");
            }
            RowOp::Upsert {
                table: table.to_owned(),
                values,
                base_version: None,
            }
        });
        self.scripted.mutate(ops.collect()).unwrap();
    }

    fn held(&self, n: u32, kind: &str, title: &str) {
        self.held_with(n, kind, title, None, json!({}));
    }

    fn held_with(
        &self,
        n: u32,
        kind: &str,
        title: &str,
        description: Option<&str>,
        properties: Value,
    ) {
        self.scripted.set_answer(
            &format!("graph.get_node:{}", id(n)),
            vec![map(json!({
                "id": id(n), "kind": kind, "title": title, "description": description,
                "description_source_id": null, "properties": properties, "lifecycle": "active",
                "merged_into_id": null, "revision": "4", "lifecycle_revision": "2", "tags": [],
            }))],
        );
        self.rows(
            "kg_nodes",
            &[
                json!({"id": id(n), "kind": kind, "title": title, "description": description,
                     "description_source_id": null, "properties": properties.to_string(),
                     "lifecycle": "active", "merged_into_id": null, "revision": "4",
                     "lifecycle_revision": "2"}),
            ],
        );
    }

    fn tie(&self, n: u32, edge_type: &str, from: u32, to: u32) {
        self.edge(n, edge_type, from, to, json!({}));
        self.rows(
            "kg_edges",
            &[
                json!({"id": id(n), "from_id": id(from), "to_id": id(to), "type": edge_type,
                     "properties": "{}", "lifecycle": "active", "revision": "4"}),
            ],
        );
    }

    fn tag(&self, n: u32, node: u32, text: &str) {
        let tag = json!({"id": id(n), "text": text, "label": null, "revision": "1"});
        self.rows("kg_tags", &[tag]);
        let has = json!({"id": id(n + 100), "node_id": id(node), "tag_id": id(n)});
        self.rows("kg_node_tags", &[has]);
    }

    /// Two folders `Notes`: one in `Archive`, one in `Home`, and `Diary` in the private `Private`.
    fn home(&self) {
        for (n, title) in [(2, "Notes"), (3, "Notes"), (4, "Archive"), (5, "Home")] {
            self.held(n, "Collection", title);
        }
        self.held(6, "Collection", "Private");
        self.held(7, "Resource", "Diary");
        self.held(8, "Guidance", "Rules of Home");
        for (n, from, to) in [(20, 4, 2), (21, 5, 3), (22, 6, 7)] {
            self.tie(n, "contains", from, to);
        }
        self.tie(23, "guidance_scope", 8, 5);
        self.tag(40, 6, "private/family");
    }
}

impl Rig {
    fn host(&self) -> GraphWireHost {
        let held = HeldDomain {
            domain: keeper_runtime_api::DomainRef::new("https://hq.example", "tgdrive"),
            source: self.source.clone(),
        };
        GraphWireHost::new(
            || keeper_runtime_api::WirePolicy::closed(keeper_runtime_api::Listener::App),
            vec![held],
            |_: &keeper_runtime_api::DomainRef| Ok(()),
            self._dir.path().to_path_buf(),
            Arc::new(|| 1),
        )
    }

    /// Why the change of `op`, sent under `Apply as mine`, waits.
    fn waits_by(&self, op: &Value) -> Option<WireGatedBy> {
        let row = map(json!({
            "id": format!("{}/1", id(90)), "proposal_id": id(90), "revision": "1", "status": "open",
            "reason": null, "digest": "a".repeat(64), "change": {"ops": [op]}, "reviewers": ["ana"],
            "expires_at_ms": null, "proposer_actor": "ana", "created_at_ms": 1, "decided_at_ms": null,
            "decided_by": null, "decided_event_id": null,
        }));
        let key = format!("graph.proposal:{}", id(90));
        self.scripted.set_answer(&key, vec![row]);
        let record = json!({
            "proposal_id": id(90), "revision": "1", "digest": "d", "server": "https://hq.example",
            "domain": "tgdrive", "at_ms": 1, "expires_at_ms": null, "door": "mcp", "bytes": 10,
            "gated": true,
        });
        let record: WireProposalRecord = serde_json::from_value(record).unwrap();
        let list = wire_proposals_from(&self.host(), vec![record], 1);
        list.entries[0].gated_by
    }
}

impl Rig {
    /// A row as a sync leaves it.
    fn row(&self, table: &str, values: Value) {
        let row = RowOp::Upsert {
            table: table.to_owned(),
            values: map(values),
            base_version: None,
        };
        self.scripted.mutate(vec![row]).unwrap();
    }

    /// The list's one entry of a proposal that does `op` to a file, kept under `Apply as mine`.
    fn of_file(&self, op: &Value) -> WireProposalVm {
        let change = json!({"operations": [op]}).to_string();
        self.row(
            "files_proposals",
            json!({
                "id": format!("{}/1", id(91)), "domain": "tgdrive", "proposal_id": id(91),
                "revision": "1", "status": "open", "reason": null, "digest": "d", "change": change,
                "reviewers": "[\"ana\"]", "expires_at_ms": null, "proposer_actor": "ana",
                "proposer_client": "dev1", "proposer_context": null, "origin_actor": null,
                "origin_chain": null, "source_labels": "[]", "created_at_ms": 1,
                "decided_at_ms": null, "decided_by": null, "decided_event_id": null,
                "change_set_id": null, "job_id": null, "job_ordinal": null, "job_attempt_id": null,
                "author_actor": "ana", "author_client": "dev1",
            }),
        );
        let record: WireProposalRecord = serde_json::from_value(json!({
            "proposal_id": id(91), "revision": "1", "digest": "d", "server": "https://hq.example",
            "domain": "tgdrive", "at_ms": 1, "expires_at_ms": null, "door": "mcp", "bytes": 10,
            "gated": true, "module": "files",
        }))
        .unwrap();
        let mut list = wire_proposals_from(&self.host(), vec![record], 1);
        list.entries.remove(0)
    }

    /// The node `node` is the one of the drive's entry `entry`.
    fn bound(&self, entry: u32, node: u32, kind: &str) {
        self.row(
            "kg_file_refs",
            json!({"entry_id": id(entry), "graph": "tgdrive", "node_id": id(node), "node_kind": kind}),
        );
    }
}

fn archive_edge(n: u32) -> Value {
    json!({"op": "archive_edge", "id": id(n), "expected_revision": "4",
           "from_lifecycle_revision": "2", "to_lifecycle_revision": "2"})
}

fn merge(target: u32, absorbed: u32) -> Value {
    json!({"op": "merge_nodes", "target_id": id(target), "target_revision": "4",
           "absorbed": [{"id": id(absorbed), "expected_revision": "4"}], "edges": []})
}

#[test]
fn two_of_one_name_are_told_apart_by_the_folder_each_lies_in() {
    let rig = rig();
    rig.home();
    let folders = |op: &Value| -> Vec<Option<String>> {
        let vm = rig.one(op);
        vm.names.into_iter().map(|name| name.folder).collect()
    };
    let (home, archive) = (Some(text("Home")), Some(text("Archive")));
    assert_eq!(folders(&merge(3, 2)), [home.clone(), archive.clone()]);
    // In two of them nobody could say which is meant, and the top of a drive lies in none.
    rig.tie(24, "contains", 5, 2);
    assert_eq!(folders(&merge(2, 3)), [None, home]);
    assert_eq!(folders(&merge(5, 4)), [None, None]);
    // An end of an edge has it as well, and what the change makes has none yet.
    let out = rig.one(&archive_edge(21));
    assert_eq!(out.edges[0].to.folder.as_deref(), Some("Home"));
    let made = rig.card(&json!([
        {"op": "create_node", "id": id(2), "kind": "Collection", "title": "Notes",
         "description": null, "properties": {}},
        {"op": "add_tag", "node_id": id(2), "tag": "a", "expected_revision": null},
    ]));
    assert_eq!(
        (&made[1].names[0].folder, made[1].names[0].rules),
        (&None, None)
    );
}

#[test]
fn a_text_beside_another_says_the_ones_that_are_there() {
    let rig = rig();
    rig.home();
    let add = |owner: u32| {
        let op = json!({"op": "create_content", "id": id(33), "owner_node_id": id(owner),
                        "body": {"inline_text": "Greet people politely."}});
        value(&rig.one(&op), "body").old.clone()
    };
    assert_eq!(add(8).as_deref(), Some("[]"));
    let body = json!({"inline_text": "Never send anything from here"});
    let there = json!({"id": id(30), "owner_node_id": id(8), "revision": "1",
                       "body": body.to_string()});
    rig.rows("kg_contents", &[there]);
    assert_eq!(json_of(add(8).as_ref()), json!([body]));
    assert_eq!(add(99), None, "of what is not held here nothing is claimed");
}

#[test]
fn a_file_a_text_is_taken_from_is_named_and_one_not_held_has_no_title() {
    let rig = rig();
    rig.home();
    rig.content(30, 2, "Slack water at ten");
    let from = |n: u32| {
        rig.one(
            &json!({"op": "update_content", "id": id(30), "owner_node_id": id(2),
            "expected_revision": "4",
            "body": {"reference": {"resource_node_id": id(n), "observed_revision": "4"}}}),
        )
    };
    let held = from(7);
    assert_eq!(held.mentions.len(), 1);
    assert_eq!(held.mentions[0].title.as_deref(), Some("Diary"));
    assert_eq!(from(99).mentions[0].title, None);
}

#[test]
fn what_stops_being_private_says_so_by_the_contract_s_own_rule() {
    let rig = rig();
    rig.home();
    let untag = |tag: &str| {
        let op =
            json!({"op": "remove_tag", "node_id": id(7), "tag": tag, "expected_revision": "4"});
        rig.one(&op).ends_private
    };
    for tag in ["private", "Private", "private/client"] {
        assert_eq!(untag(tag), Some(true), "{tag}");
    }
    for tag in ["privateer", "work/private"] {
        assert_eq!(untag(tag), None, "{tag}");
    }
    assert_eq!(
        rig.one(&archive_edge(22)).ends_private,
        Some(true),
        "out of a private folder"
    );
    assert_eq!(
        rig.one(&archive_edge(21)).ends_private,
        None,
        "out of an open one"
    );
    // The mark may stand further up.
    rig.held(9, "Resource", "Letter");
    rig.tie(25, "contains", 2, 9);
    rig.tie(26, "contains", 6, 2);
    assert_eq!(rig.one(&archive_edge(25)).ends_private, Some(true));
}

/// A program names a file by its entry and knows of no node: its place is that of the folders it lies in.
#[test]
fn a_file_says_which_rules_count_where_it_goes_and_when_it_leaves_a_private_folder() {
    let rig = rig();
    rig.home();
    rig.drive();
    rig.entry(55, 50, "Secrets", "dir", "1");
    rig.entry(56, 55, "2026", "dir", "1");
    rig.entry(57, 56, "Letter.md", "file", "1");
    // `Trips` has rules of its own, `Secrets` is private.
    rig.bound(51, 5, "Collection");
    rig.bound(55, 6, "Collection");
    let moved = |file: u32, folder: u32| {
        let op = json!({"op": "move", "id": id(file), "expected_revision": "1",
                        "parent_id": id(folder), "name": "Letter.md"});
        rig.of_file(&op).operations.remove(0)
    };
    let rules = |op: &WireOperationVm| -> Vec<Option<WireRulesHere>> {
        op.names.iter().map(|name| name.rules).collect()
    };
    let out = moved(57, 51);
    assert_eq!(out.ends_private, Some(true), "out of a private folder");
    assert_eq!(
        rules(&out),
        [Some(WireRulesHere::None), Some(WireRulesHere::Own)]
    );
    assert_eq!(moved(57, 55).ends_private, None, "within the private one");
    assert_eq!(moved(52, 51).ends_private, None, "it was not private");
    // In a folder of a folder with rules they come from above.
    rig.entry(58, 51, "Notes.md", "file", "1");
    assert_eq!(rules(&moved(58, 50))[0], Some(WireRulesHere::Above));
    // A folder with rules of its own inside a folder with rules reports both, so moving it out warns.
    rig.held(11, "Collection", "Projects");
    rig.held(12, "Guidance", "Rules of Projects");
    rig.tie(27, "guidance_scope", 12, 11);
    rig.entry(59, 51, "Projects", "dir", "1");
    rig.bound(59, 11, "Collection");
    assert_eq!(rules(&moved(59, 50))[0], Some(WireRulesHere::Both));
    // A missing higher ancestor stops the walk without discarding privacy or rules found below.
    rig.entry(60, 999, "Orphan", "dir", "1");
    rig.bound(60, 6, "Collection");
    rig.entry(61, 60, "Child.md", "file", "1");
    assert_eq!(moved(61, 50).ends_private, Some(true));
}

#[test]
fn a_file_that_is_replaced_says_why_it_waits() {
    let rig = rig();
    rig.home();
    rig.drive();
    rig.entry(53, 50, "inbox", "dir", "1");
    rig.entry(54, 53, "Mail.md", "file", "1");
    rig.entry(55, 50, "Secrets", "dir", "1");
    rig.bound(55, 6, "Collection");
    rig.entry(56, 55, "Diary.md", "file", "1");
    let replaced = |file: u32| {
        let op = json!({"op": "replace", "id": id(file), "expected_revision": "1",
                        "content_id": "sha256:new", "size": 9, "mtime_ms": 2000, "mode": null});
        rig.of_file(&op).gated_by
    };
    assert_eq!(replaced(54), Some(WireGatedBy::Inbox));
    // Public file outside inbox is never falsely called Private.
    assert_eq!(replaced(52), None);
    // Confirmed private files report Private for replace, create, move, and delete.
    assert_eq!(replaced(56), Some(WireGatedBy::Private));
    let created = json!({"op": "create", "id": id(70), "parent_id": id(55), "name": "New.md",
                         "kind": "file", "content_id": "sha256:new", "size": 5, "mtime_ms": 2000,
                         "mode": null});
    assert_eq!(rig.of_file(&created).gated_by, Some(WireGatedBy::Private));
    let moved = json!({"op": "move", "id": id(56), "expected_revision": "1",
                       "parent_id": id(50), "name": "Diary.md"});
    assert_eq!(rig.of_file(&moved).gated_by, Some(WireGatedBy::Private));
    let deleted_private = json!({"op": "delete", "id": id(56), "expected_revision": "1"});
    assert_eq!(
        rig.of_file(&deleted_private).gated_by,
        Some(WireGatedBy::Private)
    );
    let gone = json!({"op": "delete", "id": id(54), "expected_revision": "1"});
    assert_eq!(rig.of_file(&gone).gated_by, None);
}

#[test]
fn non_tag_graph_privacy_sources_and_removals_are_detected() {
    let rig = rig();
    rig.home();
    // 1) Title with #private.
    rig.held_with(11, "Collection", "Vault #private", None, json!({}));
    rig.held(12, "Resource", "Page");
    rig.tie(27, "contains", 11, 12);
    assert_eq!(
        rig.one(&archive_edge(27)).ends_private,
        Some(true),
        "leaving folder private via title"
    );
    let rename_open = json!({"op": "update_node", "id": id(11), "expected_revision": "4",
                             "set": {"title": "Vault"}});
    assert_eq!(rig.one(&rename_open).ends_private, Some(true));
    let rename_still = json!({"op": "update_node", "id": id(11), "expected_revision": "4",
                              "set": {"title": "New #private"}});
    assert_eq!(rig.one(&rename_still).ends_private, None);

    // 2) Description with #private.
    rig.held_with(
        13,
        "Collection",
        "Box",
        Some("Keep #private/work"),
        json!({}),
    );
    rig.tie(28, "contains", 13, 12);
    assert_eq!(
        rig.one(&archive_edge(28)).ends_private,
        Some(true),
        "leaving folder private via description"
    );
    let desc_open = json!({"op": "update_node", "id": id(13), "expected_revision": "4",
                           "set": {"description": "Plain"}});
    assert_eq!(rig.one(&desc_open).ends_private, Some(true));

    // 3) Property keeper:tag matching private.
    rig.held_with(
        14,
        "Collection",
        "Topic",
        None,
        json!({"keeper:tag": "private/health"}),
    );
    rig.tie(29, "contains", 14, 12);
    assert_eq!(
        rig.one(&archive_edge(29)).ends_private,
        Some(true),
        "leaving folder private via keeper:tag"
    );
    let set_open = json!({"op": "update_node", "id": id(14), "expected_revision": "4",
                          "set_properties": {"keeper:tag": "public"}});
    assert_eq!(rig.one(&set_open).ends_private, Some(true));
    let set_still = json!({"op": "update_node", "id": id(14), "expected_revision": "4",
                           "set_properties": {"keeper:tag": "private"}});
    assert_eq!(rig.one(&set_still).ends_private, None);
    let rem_topic = json!({"op": "update_node", "id": id(14), "expected_revision": "4",
                           "remove_properties": ["keeper:tag"]});
    assert_eq!(rig.one(&rem_topic).ends_private, Some(true));

    // 4) Inline text in kg_contents carrying #private or frontmatter tags: [private].
    rig.held(15, "Collection", "Journal");
    rig.tie(30, "contains", 15, 12);
    rig.content(31, 15, "---\ntags: [private]\n---\nSecret");
    rig.rows(
        "kg_contents",
        &[
            json!({"id": id(31), "owner_node_id": id(15), "revision": "4",
                 "body": json!({"inline_text": "---\ntags: [private]\n---\nSecret"}).to_string()}),
        ],
    );
    assert_eq!(
        rig.one(&archive_edge(30)).ends_private,
        Some(true),
        "leaving folder private via inline text"
    );
    let body_open = json!({"op": "update_content", "id": id(31), "owner_node_id": id(15),
                           "expected_revision": "4", "body": {"inline_text": "Public now"}});
    assert_eq!(rig.one(&body_open).ends_private, Some(true));
    let body_ref = json!({"op": "update_content", "id": id(31), "owner_node_id": id(15),
                          "expected_revision": "4",
                          "body": {"reference": {"resource_node_id": id(12), "observed_revision": "4"}}});
    assert_eq!(rig.one(&body_ref).ends_private, Some(true));
    let body_still = json!({"op": "update_content", "id": id(31), "owner_node_id": id(15),
                            "expected_revision": "4", "body": {"inline_text": "Still #private"}});
    assert_eq!(rig.one(&body_still).ends_private, None);
}

#[test]
fn decided_proposals_still_resolve_mentions() {
    let rig = rig();
    rig.home();
    rig.content(30, 2, "Slack water at ten");
    let row = ProposalRow {
        id: format!("{}/1", id(90)),
        proposal_id: id(90),
        revision: "1".to_owned(),
        status: "approved".to_owned(),
        reason: None,
        digest: "a".repeat(64),
        change: json!({"ops": [{
            "op": "update_content", "id": id(30), "owner_node_id": id(2),
            "expected_revision": "4",
            "body": {"reference": {"resource_node_id": id(7), "observed_revision": "4"}}
        }]}),
        reviewers: vec!["ana".to_owned()],
        expires_at_ms: None,
        proposer_actor: "ana".to_owned(),
        created_at_ms: 1,
        decided_at_ms: Some(2),
        decided_by: Some("ana".to_owned()),
        decided_event_id: None,
    };
    let client = GraphClient::new(rig.source.clone());
    let ops = render("tgdrive", &row, &client, &rig.source, false).0;
    assert_eq!(ops[0].mentions.len(), 1);
    assert_eq!(ops[0].mentions[0].title.as_deref(), Some("Diary"));
}

#[test]
fn a_change_kept_under_apply_says_which_rule_kept_it() {
    let rig = rig();
    rig.home();
    let archive = |n: u32| json!({"op": "archive_node", "id": id(n), "expected_revision": "4"});
    assert_eq!(rig.waits_by(&archive(8)), Some(WireGatedBy::Rules));
    assert_eq!(rig.waits_by(&archive(99)), Some(WireGatedBy::Unknown));
    assert_eq!(rig.waits_by(&archive_edge(22)), Some(WireGatedBy::Private));
    // An ordinary one by now: nobody can say any more, and nothing is made up.
    assert_eq!(rig.waits_by(&archive(2)), None);
}

#[test]
fn a_place_says_whether_rules_are_written_for_it_or_above_it() {
    let rig = rig();
    rig.home();
    let rules = |n: u32| {
        let op = json!({"op": "archive_node", "id": id(n), "expected_revision": "4"});
        rig.one(&op).names[0].rules
    };
    assert_eq!(rules(5), Some(WireRulesHere::Own));
    assert_eq!(rules(3), Some(WireRulesHere::Above));
    assert_eq!(rules(2), Some(WireRulesHere::None));
    assert_eq!(rules(99), None);
}

/// A proposal of the list, `bytes` long in what is there now and what it would be.
fn heavy(status: &str, now: usize, next: usize) -> WireProposalVm {
    serde_json::from_value(json!({
        "module": "graph", "proposalId": "p", "revision": "1", "server": "s", "domain": "tgdrive",
        "madeAtMs": 1, "expiresAtMs": null, "door": "mcp", "status": status, "gated": false,
        "eventTimeMs": null, "digest": "d", "approvable": status == "open", "counts": [],
        "operations": [{"kind": "update_content", "names": [], "changedSinceProposed": false,
            "values": [{"field": "body", "old": "o".repeat(now), "new": "n".repeat(next),
                        "generated": false}]}],
    }))
    .unwrap()
}

fn weighs(entries: &[WireProposalVm]) -> usize {
    serde_json::to_string(entries).unwrap().len()
}

#[test]
fn a_list_at_the_edge_of_its_room_can_still_be_read_and_rejected() {
    let now = |entries: &[WireProposalVm]| -> Vec<bool> {
        let has = |entry: &WireProposalVm| entry.operations[0].values[0].old.is_some();
        entries.iter().map(has).collect()
    };
    // What is there now goes first, from the older ones; exactly full is not too much.
    let three = || {
        vec![
            heavy("open", 100, 1),
            heavy("open", 100, 1),
            heavy("open", 100, 1),
        ]
    };
    assert_eq!(now(&within_budget(three(), 300, 9_000)), [true, true, true]);
    assert_eq!(
        now(&within_budget(three(), 299, 9_000)),
        [true, true, false]
    );

    // Then a change's operations: it is not approved unread, and it can be rejected.
    let open = || vec![heavy("open", 0, 2_000), heavy("open", 0, 2_000)];
    let room = weighs(&open()[..1]) * 2;
    let kept = within_budget(open(), 9_000, room);
    assert!(kept
        .iter()
        .all(|entry| entry.approvable && entry.left_out.is_none()));
    let kept = within_budget(open(), 9_000, room - 10);
    let said = |entry: &WireProposalVm| (entry.approvable, entry.left_out, entry.operations.len());
    assert_eq!(said(&kept[0]), (true, None, 1));
    assert_eq!(said(&kept[1]), (false, Some(true), 0));
    assert!(crate::wire_list::decide_input(&kept[1], true).is_err());
    assert!(crate::wire_list::decide_input(&kept[1], false).is_ok());

    // A decided one never takes the room of one that waits.
    let mixed = vec![heavy("approved", 0, 2_000), heavy("open", 0, 2_000)];
    let kept = within_budget(mixed, 9_000, room / 2 + 100);
    assert_eq!(kept.len(), 1);
    assert!(kept[0].approvable);
}

/// The want of room takes a yes away and never gives one: what cannot be approved without it cannot be approved with it either.
#[test]
fn want_of_room_only_ever_takes_an_approval_away() {
    let entries = |approvable: bool| -> Vec<WireProposalVm> {
        [
            "open",
            "approved",
            "rejected",
            "expired",
            "superseded",
            "unknown",
        ]
        .into_iter()
        .map(|status| {
            let mut entry = heavy(status, 200, 1_000);
            entry.approvable = approvable;
            entry
        })
        .collect()
    };
    let most = weighs(&entries(true));
    for list in (0..=most).step_by(97).chain([most]) {
        for now in [0, 500, 9_000] {
            let kept = within_budget(entries(false), now, list);
            assert!(!kept.iter().any(|entry| entry.approvable), "{now}/{list}");
        }
        // One whose operations went with it has lost its own.
        let kept = within_budget(entries(true), 9_000, list);
        assert!(kept
            .iter()
            .all(|entry| entry.approvable != (entry.left_out == Some(true))));
    }
}

/// Thirteen small proposals over the same ten long texts (the review's own case) stay far below the
/// one line of 4 MiB that the whole list travels in.
#[test]
fn small_proposals_over_long_texts_do_not_fill_the_line() {
    let rig = rig();
    rig.home();
    let long = "x".repeat(32 * 1024);
    let ops: Vec<Value> = (0..10)
        .map(|n| {
            rig.content(60 + n, 2, &long);
            json!({"op": "update_content", "id": id(60 + n), "owner_node_id": id(2),
                   "expected_revision": "4", "body": {"inline_text": "a"}})
        })
        .collect();
    let records = |status: &str| -> Vec<WireProposalRecord> {
        (0..13)
            .map(|n| {
                let row = map(json!({
                    "id": format!("{}/1", id(200 + n)), "proposal_id": id(200 + n), "revision": "1",
                    "status": status, "reason": null, "digest": "a".repeat(64),
                    "change": {"ops": ops}, "reviewers": ["ana"], "expires_at_ms": null,
                    "proposer_actor": "ana", "created_at_ms": 1, "decided_at_ms": null,
                    "decided_by": null, "decided_event_id": null,
                }));
                let key = format!("graph.proposal:{}", id(200 + n));
                rig.scripted.set_answer(&key, vec![row]);
                serde_json::from_value(json!({
                    "proposal_id": id(200 + n), "revision": "1", "digest": "d",
                    "server": "https://hq.example", "domain": "tgdrive", "at_ms": n,
                    "expires_at_ms": null, "door": "mcp", "bytes": 10, "gated": false,
                }))
                .unwrap()
            })
            .collect()
    };
    let host = rig.host();
    let list = |status: &str| wire_proposals_from(&host, records(status), 1).entries;
    let open = list("open");
    assert_eq!(open.len(), 13);
    assert!(open.iter().all(|entry| entry.left_out.is_none()));
    assert!(weighs(&open) < 1024 * 1024, "{}", weighs(&open));
    // And of those that are decided nothing is said of what is there now.
    let olds = |entry: &WireProposalVm| {
        let values = entry.operations.iter().flat_map(|op| &op.values);
        values.filter(|value| value.old.is_some()).count()
    };
    assert_eq!(list("approved").iter().map(olds).sum::<usize>(), 0);
}

fn guidance_create(old_bytes: usize) -> WireProposalVm {
    serde_json::from_value(json!({
        "module": "graph", "proposalId": "g", "revision": "1", "server": "s", "domain": "tgdrive",
        "madeAtMs": 1, "expiresAtMs": null, "door": "mcp", "status": "open", "gated": true,
        "eventTimeMs": null, "digest": "d", "approvable": true, "counts": [],
        "operations": [{"kind": "create_content",
            "names": [{"id": "01G", "title": "Rules", "kind": "Guidance"}],
            "changedSinceProposed": false,
            "values": [{"field": "body", "old": format!("[{{\"inline_text\":\"{}\"}}]", "r".repeat(old_bytes)),
                        "new": "{\"inline_text\":\"Hi\"}", "generated": false}]}],
    }))
    .unwrap()
}

#[test]
fn budget_protects_guidance_create_content_old_and_clears_hand_in_on_left_out() {
    // 1) A huge newer entry that becomes left_out must not drain NOW_BUDGET from older entries (Guidance or ordinary).
    let huge_new = heavy("open", 1_000, 10_000);
    let rule_add = guidance_create(100);
    let older_plain = heavy("open", 200, 10);
    let kept = within_budget(vec![huge_new, rule_add, older_plain], 500, 4_000);
    assert_eq!(kept[0].left_out, Some(true));
    assert!(!kept[0].approvable);
    assert_eq!(kept[1].left_out, None);
    assert!(kept[1].approvable);
    assert!(kept[1].operations[0].values[0].old.is_some());
    assert!(kept[2].operations[0].values[0].old.is_some());

    // 2) Newer ordinary old texts exceeding NOW_BUDGET must yield to Guidance create_content.
    let newer_ordinary = heavy("open", 400, 10);
    let older_rule = guidance_create(200);
    let kept = within_budget(vec![newer_ordinary, older_rule], 300, 20_000);
    assert!(kept[0].operations[0].values[0].old.is_none());
    assert!(kept[1].operations[0].values[0].old.is_some());
    assert!(kept[1].approvable);

    // 3) If even Guidance create_content's old does not fit NOW_BUDGET, mark it left_out and unapprovable.
    let too_big_rule = guidance_create(500);
    let kept = within_budget(vec![too_big_rule], 100, 20_000);
    assert_eq!(kept[0].left_out, Some(true));
    assert!(!kept[0].approvable);
    assert!(kept[0].operations.is_empty());

    // 4) Stripped left_out entries must also clear hand_in so huge hand_in titles cannot blow LIST_BUDGET.
    let huge_hand_in = || -> WireProposalVm {
        let mut entry = heavy("open", 0, 100);
        entry.module = "files".to_owned();
        entry.hand_in = Some(keeper_graph_api::WireHandInVm {
            place: Some(keeper_graph_api::WireNameVm {
                id: "01P".to_owned(),
                title: Some("t".repeat(10_000)),
                ..Default::default()
            }),
            sources: vec![],
        });
        entry
    };
    let many: Vec<WireProposalVm> = (0..10).map(|_| huge_hand_in()).collect();
    let kept = within_budget(many, 5_000, 5_000);
    assert!(kept.iter().all(|e| e.left_out == Some(true)));
    assert!(kept.iter().all(|e| e.hand_in.is_none()));
    assert!(weighs(&kept) < 5_000, "{}", weighs(&kept));

    // 5) Stripping a Guidance entry in the priority pass after loop 1 saturated list_left must not overshoot list_left.
    let mut big_rule = guidance_create(200);
    big_rule.operations[0].values[0].new = format!("{{\"inline_text\":\"{}\"}}", "n".repeat(1_000));
    let mut mixed = vec![big_rule];
    for _ in 0..9 {
        mixed.push(heavy("open", 0, 5_000));
    }
    mixed.push(heavy("approved", 0, 10));
    let kept = within_budget(mixed, 50, 2_000);
    assert!(kept
        .iter()
        .all(|e| e.status == keeper_graph_api::WireProposalStatus::Open));
}
