//! What the list says of each operation (all-in-river story 4.5): every kind both contracts know comes
//! out with every member it had, beside what is there now, and with what decides whether it is an
//! ordinary change at all: the kinds, a verified claim, the two things an edge joins.

#![allow(clippy::unwrap_used)]

use std::collections::BTreeSet;
use std::sync::Arc;

use keeper_files_api::wire::WireOp;
use keeper_graph_api::{WireNameVm, WireOperationVm, WireProposalsVm};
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
use crate::wire_list::{file_operation, of_one_moment, render};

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
        render("tgdrive", &row, &GraphClient::new(self.source.clone()), 1).0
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
        let (_, together) = of_one_moment(&rig.source, || reads += 1);
        (reads, together)
    };
    assert_eq!(count(0), (1, true));
    assert_eq!(count(1), (2, true));
    assert_eq!(count(9), (3, false));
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
