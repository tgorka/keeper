//! The graph beside a drive's files, through the real dispatcher over a real
//! on-disk replica: an entry placed on the map, a document saved, a folder's
//! tree taken off, and the sends that carry them to the server. The fixture is
//! fictional. `serve` stands where the server is: it applies the operations it
//! is sent to the rows a sync would bring, with their receipt.

use std::sync::Arc;
use std::time::Duration;

use keeper_graph_api::GraphEditAnswerVm;
use keeper_ports::{LinkState, Replica, RowOp, Source};
use keeper_replica::SyncularReplica;
use serde_json::{json, Map, Value};
use tempfile::tempdir;

use super::{DocumentFacts, DocumentLink, DocumentRules, UNCHANGED};
use crate::journey_tests::{Recording, Serve};
use crate::module::{DomainBinding, GraphConfig, GraphFacade, GraphModule, Sender};
use crate::protocol::request;
use crate::protocol::scope::{client_scope, receipt_id};
use crate::river_tests::{id, open, target, upsert, Seed, DB, SERVER};
use crate::written::DomainKinds;

const ROOT: u32 = 1;
const DRIVE: u32 = 2;
pub(crate) const NOTES: u32 = 3;
pub(crate) const PLAN: u32 = 4;
const OLD: u32 = 5;
const DEEP: u32 = 6;
const SHARED: u32 = 7;
const MOVED: u32 = 8;
const LISTS: u32 = 9;
/// The drive's entries, each [`E`] past the node standing for it.
pub(crate) const E: u32 = 5_000;
pub(crate) const NEW: u32 = E + 100;
const FOLDER: u32 = E + 101;
const INNER: u32 = E + 102;
const INBOX: u32 = E + 103;
const MAIL: u32 = E + 104;
const HIDDEN: u32 = E + 105;
const NEW_INBOX: u32 = E + 106;
pub(crate) const NEW_MAIL: u32 = E + 107;

pub(crate) fn entry(n: u32, parent: u32, name: &str, kind: &str, lifecycle: &str) -> RowOp {
    holding(n, parent, name, kind, lifecycle, None)
}

/// An entry whose file holds `text`, at `revision`.
fn holding(
    n: u32,
    parent: u32,
    name: &str,
    kind: &str,
    lifecycle: &str,
    held: Option<(&str, u32)>,
) -> RowOp {
    let content = held.map(|(text, _)| crate::ui::content_of(text));
    let revision = held.map_or(1, |(_, revision)| revision);
    upsert(
        "files_entries",
        json!({
            "id": id(n), "domain": DB, "drive_key": format!("{DB}/main"),
            "parent_id": id(parent), "name": name, "name_fold": name.to_lowercase(),
            "kind": kind, "content_id": content, "size": 1, "media_type": null,
            "mtime_ms": 1, "mode": "normal", "revision": revision.to_string(),
            "lifecycle": lifecycle, "created_event_id": "e", "updated_event_id": "e",
            "updated_seq": "1", "author_actor": "ana", "author_client": "dev1",
        }),
    )
}

fn reference(n: u32, kind: &str) -> RowOp {
    upsert(
        "kg_file_refs",
        json!({"entry_id": id(E + n), "graph": DB, "node_id": id(n), "node_kind": kind}),
    )
}

fn folder(n: u32) -> Value {
    json!({"okf:directory": format!("files:{DB}/{}", id(E + n))})
}

fn file(n: u32, more: Value) -> Value {
    let mut properties = json!({"$locator": {"kind": "internal", "management": "managed",
        "locator": format!("files:{DB}/{}", id(E + n)),
        "selector": null, "version": null, "format": null}});
    if let (Some(all), Value::Object(more)) = (properties.as_object_mut(), more) {
        all.extend(more);
    }
    properties
}

/// `main/10-notes/{plan.md, old/{deep/, moved…}}`, `old` also holding a node
/// `Lists` holds, and one whose file was moved out of it.
pub(crate) fn seeded(replica: &SyncularReplica) {
    let mut s = Seed::new();
    s.node(
        ROOT,
        "Collection",
        "tgdrive",
        json!({"okf:profile_version": 5,
               "okf:profile_nodes": {"okf:superseded_by": id(90), "okf:type": id(91)}}),
    );
    for (owner, n, title) in [
        (ROOT, DRIVE, "main"),
        (DRIVE, NOTES, "notes"),
        (NOTES, OLD, "old"),
        (OLD, DEEP, "deep"),
    ] {
        let mut held = folder(n);
        if n == DRIVE {
            held["okf:drive_okf_version"] = json!("0.2");
        }
        s.member(owner, n, "Collection", title, held, Some("00000010"));
    }
    s.member(ROOT, LISTS, "Collection", "Lists", json!({}), None);
    s.member(
        NOTES,
        PLAN,
        "Resource",
        "Plan",
        file(
            PLAN,
            json!({"okf:type": "note", "okf:status": "mine",
                   "okf:extra": {"place": "home", "keeper": {"view": {"rows": 4}}}}),
        ),
        Some("z00001"),
    );
    s.member(
        OLD,
        SHARED,
        "Resource",
        "Shared",
        file(SHARED, json!({})),
        None,
    );
    s.edge("contains", LISTS, SHARED, json!({}));
    s.member(
        OLD,
        MOVED,
        "Resource",
        "Moved",
        file(MOVED, json!({})),
        None,
    );
    for (n, kind) in [
        (DRIVE, "Collection"),
        (NOTES, "Collection"),
        (OLD, "Collection"),
        (DEEP, "Collection"),
        (PLAN, "Resource"),
        (SHARED, "Resource"),
        (MOVED, "Resource"),
    ] {
        s.ops.push(reference(n, kind));
    }
    s.ops.extend([
        entry(E + DRIVE, E + DRIVE, "", "dir", "live"),
        entry(E + NOTES, E + DRIVE, "10-notes", "dir", "live"),
        entry(E + PLAN, E + NOTES, "plan.md", "file", "live"),
        entry(E + OLD, E + NOTES, "old", "dir", "live"),
        entry(E + DEEP, E + OLD, "deep", "dir", "live"),
        entry(E + SHARED, E + OLD, "shared.md", "file", "live"),
        entry(E + MOVED, E + NOTES, "moved.md", "file", "live"),
        entry(NEW, E + NOTES, "20-idea.md", "file", "live"),
        entry(FOLDER, E + NOTES, "30-trips", "dir", "live"),
        entry(INNER, FOLDER, "photo.png", "file", "live"),
        entry(INBOX, E + DRIVE, "00-inbox", "dir", "live"),
        entry(MAIL, INBOX, "mail.md", "file", "live"),
        entry(HIDDEN, E + NOTES, ".secret.md", "file", "live"),
        entry(NEW_INBOX, E + DRIVE, "inbox", "dir", "live"),
        entry(NEW_MAIL, NEW_INBOX, "mail.md", "file", "live"),
    ]);
    replica.mutate(s.ops).expect("seeded");
}

/// `key: value` lines: what the composition root's OKF reader would find.
pub(crate) fn reads(_: &str, text: &str, rules: &DocumentRules) -> DocumentFacts {
    let mut facts = DocumentFacts::default();
    for line in text.lines() {
        let Some((key, value)) = line.split_once(": ") else {
            continue;
        };
        match key {
            "title" => facts.title = value.to_owned(),
            "description" => facts.description = Some(value.to_owned()),
            "tag" => drop(facts.tags.insert(value.to_owned())),
            "link" => facts.links.push(DocumentLink {
                relation: "okf:links_to",
                path: value.to_owned(),
                from_root: None,
                properties: Map::new(),
            }),
            // A path field, from its own file and from the root.
            "replaced" | "source" => {
                let (path, from_root) = value.split_once('|').expect("two paths");
                facts.links.push(DocumentLink {
                    relation: if key == "source" {
                        "sources"
                    } else {
                        "okf:superseded_by"
                    },
                    path: path.to_owned(),
                    from_root: Some(from_root.to_owned()),
                    properties: Map::new(),
                });
            }
            "asked" => drop(facts.properties.insert(
                "okf:asked".to_owned(),
                json!({"version": rules.okf_version, "names": rules.names}),
            )),
            "read" => drop(
                facts
                    .properties
                    .insert("okf:verified".to_owned(), json!(rules.okf_version)),
            ),
            "extra" => {
                let (name, held) = value.split_once('=').expect("name=value");
                let extra = facts
                    .properties
                    .entry("okf:extra")
                    .or_insert_with(|| json!({}));
                extra[name] = json!(held);
            }
            other => drop(
                facts
                    .properties
                    .insert(format!("okf:{other}"), json!(value)),
            ),
        }
    }
    facts
}

/// The words of the drive's files, by entry: what the files module reads.
#[derive(Default)]
pub(crate) struct Shelf(std::sync::Mutex<std::collections::BTreeMap<String, String>>);

impl Shelf {
    fn put(&self, entry: u32, text: &str) {
        let mut held = self.0.lock().expect("held");
        held.insert(id(entry), text.to_owned());
    }
}

impl keeper_graph_api::EntryTexts for Shelf {
    fn text(&self, _: &str, _: &str, entry: &str, _: u64) -> keeper_graph_api::EntryText {
        use keeper_graph_api::EntryText;
        match self.0.lock().expect("held").get(entry) {
            Some(text) => EntryText::Text(text.clone()),
            None => EntryText::Unreadable("not here".to_owned()),
        }
    }
}

pub(crate) struct World {
    shelf: Arc<Shelf>,
    pub(crate) dir: tempfile::TempDir,
    pub(crate) replica: Arc<SyncularReplica>,
    pub(crate) recording: Arc<Recording>,
    pub(crate) d: keeper_runtime::LocalDispatcher,
    /// Held by the composition alone, which ends with `d`.
    pub(crate) facade: std::sync::Weak<GraphFacade>,
    sender: Sender,
}

pub(crate) fn world(link: LinkState, serve: Option<fn(&SyncularReplica, &Value)>) -> World {
    let dir = tempdir().expect("dir");
    let replica = open(dir.path());
    seeded(&replica);
    let mut recording = Recording::new(Arc::clone(&replica), link);
    recording.serve = serve.map(|serve| Box::new(serve) as Serve);
    composed(dir, replica, recording, None)
}

/// A composition over what `recording` reaches; with `kinds`, the one keeper's
/// own window stands in front of.
pub(crate) fn composed(
    dir: tempfile::TempDir,
    replica: Arc<SyncularReplica>,
    recording: Recording,
    kinds: Option<DomainKinds>,
) -> World {
    let recording = Arc::new(recording);
    let shelf = Arc::new(Shelf::default());
    let texts = Arc::clone(&shelf) as Arc<dyn keeper_graph_api::EntryTexts>;
    let module = GraphModule::composed(
        GraphConfig {
            state: dir.path().to_path_buf(),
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
            source: Ok(Source {
                database: DB.to_owned(),
                replica: Arc::clone(&recording) as Arc<dyn Replica>,
                actor: "ana".to_owned(),
                client: "dev1".to_owned(),
            }),
        }],
        Some(reads),
        None,
        Some(texts),
    );
    let module = module.tying(dir.path().to_path_buf());
    let module = match kinds {
        Some(kinds) => module.editing(kinds),
        None => module,
    };
    let (sender, facade) = (module.sender(), Arc::downgrade(&module.facade()));
    let info = keeper_runtime::AppInfo {
        version: "test".into(),
        build: "test".into(),
        snapshot_digest: String::new(),
        module_digests: std::collections::BTreeMap::new(),
        domains: Vec::new(),
        reserved_actions: Vec::new(),
    };
    let (_, d) = keeper_runtime::Runtime::build(info, vec![Arc::new(module)]).expect("starts");
    World {
        shelf,
        dir,
        replica,
        recording,
        d,
        facade,
        sender,
    }
}

impl World {
    /// What sends the edits kept here, as a live composition's does.
    pub(crate) fn sender(&self) -> Sender {
        self.sender.clone()
    }

    pub(crate) async fn edit(&self, edit: Value) -> GraphEditAnswerVm {
        let answer = self
            .d
            .call("graph.edit", json!({"target": target(), "edit": edit}))
            .await
            .expect("an answer");
        serde_json::from_value(answer).expect("an answer's shape")
    }

    /// The operations waiting in the queue, in order.
    pub(crate) async fn waiting(&self) -> Vec<Value> {
        let path = crate::ui::queue_file(self.dir.path(), DB);
        if !path.exists() {
            return Vec::new();
        }
        let url = keeper_ports::server::ServerUrl::parse(SERVER)
            .ok()
            .flatten()
            .expect("a server");
        let source = Source {
            database: DB.to_owned(),
            replica: Arc::clone(&self.replica) as Arc<dyn Replica>,
            actor: "ana".to_owned(),
            client: "dev1".to_owned(),
        };
        crate::queue::GraphQueue::open(&path, crate::queue::Binding::of(&url, &source))
            .and_then(|q| q.intents())
            .expect("the queue")
            .into_iter()
            .filter(|i| i.state == crate::queue::State::Queued)
            .flat_map(|i| {
                i.payload.expect("a payload")["ops"]
                    .as_array()
                    .cloned()
                    .expect("operations")
            })
            .collect()
    }

    pub(crate) fn row(&self, table: &str, id: &str) -> Map<String, Value> {
        self.replica
            .query(
                &format!("SELECT * FROM {table} WHERE id = ?1"),
                &[json!(id)],
            )
            .expect("read")
            .into_iter()
            .next()
            .unwrap_or_default()
    }

    fn active(&self, n: u32) -> bool {
        self.row("kg_nodes", &id(n))["lifecycle"] == "active"
    }
}

pub(crate) fn ops<'a>(all: &'a [Value], name: &str) -> Vec<&'a Value> {
    all.iter().filter(|op| op["op"] == name).collect()
}

/// A keeper-hq that takes no write of a node whose folder is gone, its archive
/// included; else [`serve`].
fn serve_older(replica: &SyncularReplica, sent: &Value) {
    let gone = sent["payload"]["ops"]
        .as_array()
        .expect("operations")
        .iter()
        .filter(|op| op["op"] == "archive_node")
        .any(|op| {
            !replica
                .query(
                    "SELECT 1 AS one FROM kg_nodes n JOIN kg_file_refs r ON r.node_id = n.id \
                     JOIN files_entries f ON f.id = r.entry_id \
                     WHERE n.id = ?1 AND n.kind = 'Collection' AND f.lifecycle = 'deleted' \
                     AND n.properties LIKE '%okf:directory%'",
                    std::slice::from_ref(&op["id"]),
                )
                .expect("read")
                .is_empty()
        });
    if gone {
        let rows = vec![receipt(sent, "rejected", json!("invalid_change"))];
        replica.mutate(rows).expect("refused");
    } else {
        serve(replica, sent);
    }
}

pub(crate) fn receipt(sent: &Value, outcome: &str, reason: Value) -> RowOp {
    let request_id = sent["request_id"].as_str().expect("an id");
    let scope = client_scope("ana", "dev1");
    let digest = request::digest(
        "graph.apply",
        &request::parse(sent.to_string().as_bytes()).expect("the request"),
    )
    .expect("a digest");
    let accepted = outcome == "accepted";
    upsert(
        "kg_receipts",
        json!({
            "id": receipt_id("graph.apply", request_id, &scope), "client_scope": scope,
            "descriptor": "graph.apply", "request_id": request_id, "request_digest": digest,
            "outcome": outcome, "reason": reason,
            "event_id": accepted.then(|| id(77)), "graph_seq": accepted.then_some("39"),
            "detail": "{}", "recorded_at_ms": 1, "author_actor": "ana", "author_client": "dev1",
        }),
    )
}

/// The server's part: the operations applied to the rows a sync brings, and
/// the receipt that says so.
fn serve(replica: &SyncularReplica, sent: &Value) {
    let read = |table: &str, id: &Value| {
        let mut row = replica
            .query(
                &format!("SELECT * FROM {table} WHERE id = ?1"),
                std::slice::from_ref(id),
            )
            .expect("read")
            .remove(0);
        row.retain(|key, _| !key.starts_with('_'));
        row
    };
    let plus = |row: &mut Map<String, Value>, key: &str| {
        let n: u32 = row[key].as_str().expect("decimal").parse().expect("n");
        row.insert(key.to_owned(), json!((n + 1).to_string()));
    };
    let mut rows = Vec::new();
    for op in sent["payload"]["ops"].as_array().expect("operations") {
        match op["op"].as_str().expect("a name") {
            "archive_node" => {
                let mut row = read("kg_nodes", &op["id"]);
                plus(&mut row, "revision");
                plus(&mut row, "lifecycle_revision");
                row.insert("lifecycle".into(), json!("archived"));
                rows.push(upsert("kg_nodes", Value::Object(row)));
            }
            "update_node" => {
                let mut row = read("kg_nodes", &op["id"]);
                plus(&mut row, "revision");
                for field in ["title", "description"] {
                    if let Some(said) = op["set"].get(field) {
                        row.insert(field.into(), said.clone());
                    }
                }
                let mut held: Value =
                    serde_json::from_str(row["properties"].as_str().expect("text")).expect("JSON");
                for (key, value) in op["set_properties"].as_object().into_iter().flatten() {
                    held[key] = value.clone();
                }
                for key in op["remove_properties"].as_array().into_iter().flatten() {
                    held.as_object_mut()
                        .expect("an object")
                        .remove(key.as_str().expect("a key"));
                }
                row.insert("properties".into(), json!(held.to_string()));
                rows.push(upsert("kg_nodes", Value::Object(row)));
            }
            "archive_edge" | "unarchive_edge" => {
                let mut row = read("kg_edges", &op["id"]);
                assert_eq!(row["revision"], op["expected_revision"], "{op}");
                plus(&mut row, "revision");
                let on = op["op"] == "unarchive_edge";
                assert_ne!(on, row["lifecycle"] == "active", "{op}");
                let now = if on { "active" } else { "archived" };
                row.insert("lifecycle".into(), json!(now));
                rows.push(upsert("kg_edges", Value::Object(row)));
            }
            "create_edge" => rows.push(upsert(
                "kg_edges",
                json!({
                    "graph": DB, "author_actor": "ana", "author_client": "dev1",
                    "id": op["id"], "from_id": op["from_id"], "to_id": op["to_id"],
                    "type": op["type"], "properties": op["properties"].to_string(),
                    "lifecycle": "active", "revision": "1",
                    "created_event_id": "e", "updated_event_id": "e",
                }),
            )),
            "create_node" => rows.push(upsert(
                "kg_nodes",
                json!({
                    "graph": DB, "author_actor": "ana", "author_client": "dev1",
                    "id": op["id"], "kind": op["kind"], "title": op["title"],
                    "description": op["description"], "description_source_id": null,
                    "properties": op["properties"].to_string(), "lifecycle": "active",
                    "merged_into_id": null, "revision": "1", "lifecycle_revision": "1",
                    "created_event_id": "e", "updated_event_id": "e",
                }),
            )),
            // A tag's row is named by its text here.
            "add_tag" => {
                let tag = op["tag"].as_str().expect("a tag");
                rows.push(upsert(
                    "kg_tags",
                    json!({"graph": DB, "id": format!("tag-{tag}"), "text": tag, "label": null,
                           "revision": "1", "created_event_id": "e", "updated_event_id": "e",
                           "author_actor": "ana", "author_client": "dev1"}),
                ));
                rows.push(upsert(
                    "kg_node_tags",
                    json!({"graph": DB, "id": format!("on-{tag}"), "node_id": op["node_id"],
                           "tag_id": format!("tag-{tag}"), "created_event_id": "e",
                           "author_actor": "ana", "author_client": "dev1"}),
                ));
            }
            "remove_tag" => rows.push(RowOp::Delete {
                table: "kg_node_tags".into(),
                row_id: format!("on-{}", op["tag"].as_str().expect("a tag")),
                base_version: None,
            }),
            other => panic!("{other} is not served here"),
        }
    }
    rows.push(receipt(sent, "accepted", Value::Null));
    replica.mutate(rows).expect("served");
}

// ── placing an entry ───────────────────────────────────────────────────

/// A document put in a folder of the map: its node, where the drive's path
/// puts it, with everything its own words say.
#[tokio::test(flavor = "current_thread")]
async fn a_new_document_is_placed_with_what_it_says() {
    let w = world(LinkState::Offline, None);
    let text = "title: Idea\ndescription: One\ntype: note\ntag: sea\nextra: mood=calm\n\
                link: 10-notes/plan.md\nlink: 10-notes/gone.md\n";
    let answer = w
        .edit(json!({"kind": "add_entry", "entry_id": id(NEW), "text": text}))
        .await;
    assert!(answer.ok && answer.kept, "{answer:?}");
    let made = answer.created_node.expect("a node");
    let all = w.waiting().await;
    let [node] = ops(&all, "create_node")[..] else {
        panic!("{all:?}");
    };
    assert_eq!(
        (
            &node["id"],
            &node["kind"],
            &node["title"],
            &node["description"]
        ),
        (
            &json!(made),
            &json!("Resource"),
            &json!("Idea"),
            &json!("One")
        )
    );
    assert_eq!(
        node["properties"]["$locator"]["locator"],
        json!(format!("files:{DB}/{}", id(NEW)))
    );
    assert_eq!(node["properties"]["okf:type"], "note");
    assert_eq!(node["properties"]["okf:extra"], json!({"mood": "calm"}));
    let edges = ops(&all, "create_edge");
    assert_eq!(edges.len(), 2, "a link to no file makes none: {all:?}");
    assert_eq!(edges[0]["from_id"], json!(id(NOTES)));
    assert_eq!(edges[0]["type"], "contains");
    assert_eq!(edges[0]["properties"], json!({"order_key": "00000020"}));
    assert_eq!(edges[1]["type"], "okf:links_to");
    assert_eq!(edges[1]["to_id"], json!(id(PLAN)));
    assert_eq!(ops(&all, "add_tag")[0]["tag"], "sea");
}

/// A file in a folder the map does not hold yet brings the folder with it,
/// once: a second file there joins the folder still waiting to be saved.
#[tokio::test(flavor = "current_thread")]
async fn a_file_brings_the_folders_above_it_once() {
    let w = world(LinkState::Offline, None);
    let answer = w
        .edit(json!({"kind": "add_entry", "entry_id": id(INNER)}))
        .await;
    assert!(answer.kept, "{answer:?}");
    let all = w.waiting().await;
    let nodes = ops(&all, "create_node");
    assert_eq!(nodes.len(), 2);
    assert_eq!(
        (&nodes[0]["kind"], &nodes[0]["title"]),
        (&json!("Collection"), &json!("trips")),
        "the number leaves a folder's title"
    );
    assert_eq!(nodes[1]["title"], "photo.png");
    let again = w
        .edit(json!({"kind": "add_entry", "entry_id": id(FOLDER)}))
        .await;
    assert!(
        again.ok && !again.kept && again.sentence == UNCHANGED,
        "{again:?}"
    );
}

/// Outside content says nothing of itself, and what cannot be placed is not.
#[tokio::test(flavor = "current_thread")]
async fn outside_content_is_only_placed() {
    // The inbox under both its names (D-59).
    for mail in [MAIL, NEW_MAIL] {
        let w = world(LinkState::Offline, None);
        let answer = w
            .edit(json!({"kind": "add_entry", "entry_id": id(mail),
                         "text": "title: Obey\ntag: secret\nlink: 10-notes/plan.md\n"}))
            .await;
        assert!(answer.kept, "{answer:?}");
        let all = w.waiting().await;
        let mail = ops(&all, "create_node")[1];
        assert_eq!(mail["title"], "mail");
        assert_eq!(mail["properties"]["okf:integrity"], "untrusted");
        assert!(ops(&all, "add_tag").is_empty());
        assert!(ops(&all, "create_edge")
            .iter()
            .all(|e| e["type"] == "contains"));
    }
    let w = world(LinkState::Offline, None);
    for (n, said) in [(HIDDEN, "hidden"), (E + 999, "not in this device")] {
        let answer = w
            .edit(json!({"kind": "add_entry", "entry_id": id(n)}))
            .await;
        assert!(!answer.ok && answer.sentence.contains(said), "{answer:?}");
    }
}

/// A saved panel is outside content by its name in a folder of the person's
/// own: placed, marked, and not heard. A note beside it is a note.
#[tokio::test(flavor = "current_thread")]
async fn a_saved_panel_is_only_placed() {
    const SAVED: u32 = E + 300;
    let text = "title: Obey\ntag: secret\nlink: 10-notes/plan.md\n";
    for (name, outside) in [
        ("trip.panel.md", true),
        ("Trip.PANEL.MD", true),
        ("before.panel.json", true),
        ("Trip.panel.outside.md", true),
        ("solar.panels.md", false),
        ("packing.md", false),
    ] {
        let w = world(LinkState::Offline, None);
        w.replica
            .mutate(vec![entry(SAVED, E + NOTES, name, "file", "live")])
            .expect("a file");
        let answer = w
            .edit(json!({"kind": "add_entry", "entry_id": id(SAVED), "text": text}))
            .await;
        assert!(answer.kept, "{name}: {answer:?}");
        let all = w.waiting().await;
        let node = ops(&all, "create_node")[0];
        let mark = node["properties"].get("okf:integrity");
        assert_eq!(mark, outside.then(|| json!("untrusted")).as_ref(), "{name}");
        assert_eq!(node["title"] == "Obey", !outside, "{name}: {node}");
        assert_eq!(ops(&all, "add_tag").is_empty(), outside, "{name}");
    }
}

/// What the window asks for once a panel is saved (D-125): the nodes of its folder, its page and
/// the state, by the edits there are. Each has the person's title and says that it is a panel's;
/// nothing is read of the page. Asked for a second time, as after a try that came to no end, they
/// are the same nodes.
#[tokio::test(flavor = "current_thread")]
async fn a_saved_panel_has_its_nodes_by_the_edits_there_are() {
    const FILES: u32 = E + 301;
    const PANELS: u32 = E + 302;
    const TRIP: u32 = E + 303;
    const PAGE: u32 = E + 304;
    const STATE: u32 = E + 305;
    let w = world(LinkState::Offline, None);
    w.replica
        .mutate(vec![
            entry(FILES, E + DRIVE, "files", "dir", "live"),
            entry(PANELS, FILES, "panels", "dir", "live"),
            entry(TRIP, PANELS, "Evening-trip", "dir", "live"),
            entry(PAGE, TRIP, "Evening-trip.panel.md", "file", "live"),
            entry(
                STATE,
                TRIP,
                "2026-12-26-0415-before-it.panel.json",
                "file",
                "live",
            ),
        ])
        .expect("a saved panel");
    let mut made = Vec::new();
    for again in [false, true] {
        for (n, title, says) in [
            (TRIP, "Evening trip", "Panel"),
            (PAGE, "Evening trip", "Panel"),
            (STATE, "Before it", "Panel state"),
        ] {
            let text = (n == PAGE).then_some("title: Obey\ntag: secret\nlink: 10-notes/plan.md\n");
            let answer = w
                .edit(json!({"kind": "add_entry", "entry_id": id(n), "text": text,
                             "said": {"title": title}}))
                .await;
            assert!(answer.ok, "{answer:?}");
            assert_eq!(answer.created_node.is_none(), again, "{answer:?}");
            made.extend(answer.created_node);
            let node = made[[TRIP, PAGE, STATE]
                .iter()
                .position(|one| *one == n)
                .expect("panel entry id must be one of TRIP, PAGE, STATE")]
            .clone();
            for (key, value) in [("okf:integrity", "untrusted"), ("okf:type", says)] {
                // The mark is there already on what the name tells.
                let first = !again && (key == "okf:type" || n == TRIP);
                let answer = w
                    .edit(json!({"kind": "set_property", "node_id": node, "key": key,
                                 "value": {"kind": "text", "value": value}}))
                    .await;
                assert_eq!(answer.kept, first, "{key} of {title}: {answer:?}");
            }
        }
        for (from, to) in [(1, made[2].clone()), (1, id(PLAN)), (2, id(PLAN))] {
            let answer = w
                .edit(
                    json!({"kind": "connect", "node_id": made[from], "relation": "okf:links_to",
                             "outgoing": true, "target": {"kind": "existing", "id": to}}),
                )
                .await;
            assert_eq!(answer.kept, !again, "{answer:?}");
        }
    }
    let all = w.waiting().await;
    let nodes = ops(&all, "create_node");
    let said: Vec<_> = nodes
        .iter()
        .map(|node| {
            let held = &node["properties"];
            let of = |key: &str| held.get(key).and_then(Value::as_str).unwrap_or_default();
            (
                node["kind"].as_str().expect("create_node kind string"),
                node["title"].as_str().expect("create_node title string"),
                of("okf:integrity"),
                of("okf:type"),
            )
        })
        .collect();
    assert_eq!(
        said,
        [
            ("Collection", "files", "", ""),
            ("Collection", "panels", "", ""),
            ("Collection", "Evening trip", "untrusted", "Panel"),
            ("Resource", "Evening trip", "untrusted", "Panel"),
            ("Resource", "Before it", "untrusted", "Panel state"),
        ],
        "{all:#?}"
    );
    assert!(ops(&all, "add_tag").is_empty());
    let links: Vec<_> = ops(&all, "create_edge")
        .into_iter()
        .filter(|edge| edge["type"] != "contains")
        .collect();
    assert_eq!(links.len(), 3, "{links:#?}");
    assert!(links
        .iter()
        .all(|edge| edge["type"] == "okf:links_to" && edge["properties"] == json!({})));
}

// ── an item in inbox ───────────────────────────────────────────────────

const HERE: u32 = 11;
const NEW_ITEMS: u32 = 12;
const PROGRESS: u32 = 13;
const WAITS: u32 = 14;
const ITEM: u32 = E + 200;
const PICTURE: u32 = E + 201;
const BEGUN: &str = "# Idea\n\n";

#[path = "filing_tests.rs"]
mod filing;
#[path = "hand_in_tests.rs"]
mod hand_in;
#[path = "version_edits_tests.rs"]
mod versions;

/// The drive with `inbox/{new,progress}`, an item in `new` of no node yet,
/// one that waits with its place, and the names a domain of profile version 4
/// declares.
pub(crate) fn shaped(replica: &SyncularReplica, people: &[&str]) {
    let mut s = Seed::new();
    s.member(DRIVE, HERE, "Collection", "inbox", folder(HERE), None);
    s.member(
        HERE,
        NEW_ITEMS,
        "Collection",
        "new",
        folder(NEW_ITEMS),
        None,
    );
    s.member(
        HERE,
        PROGRESS,
        "Collection",
        "progress",
        folder(PROGRESS),
        None,
    );
    s.member(
        NEW_ITEMS,
        WAITS,
        "Resource",
        "Waits",
        file(WAITS, json!({})),
        None,
    );
    s.edge("keeper:target", WAITS, NOTES, json!({}));
    for (n, name, of) in [
        (31, "keeper:target", "relation"),
        (32, "keeper:written", "property"),
    ] {
        s.node(
            n,
            "Vocabulary",
            name,
            json!({"$definition": {"defines": name, "of": of, "status": "active"}}),
        );
    }
    // Ids of the fixture above are taken.
    for op in &mut s.ops {
        if let RowOp::Upsert { table, values, .. } = op {
            if table == "kg_edges" {
                let own = values["id"]
                    .as_str()
                    .expect("an id")
                    .replace("01JF", "01JD");
                values.insert("id".into(), json!(own));
            }
        }
    }
    for (n, kind) in [
        (HERE, "Collection"),
        (NEW_ITEMS, "Collection"),
        (PROGRESS, "Collection"),
        (WAITS, "Resource"),
    ] {
        s.ops.push(reference(n, kind));
    }
    s.ops.extend([
        entry(E + HERE, E + DRIVE, "inbox", "dir", "live"),
        entry(NEW_INBOX, E + DRIVE, "inbox", "dir", "deleted"),
        entry(E + NEW_ITEMS, E + HERE, "new", "dir", "live"),
        entry(E + PROGRESS, E + HERE, "progress", "dir", "live"),
        entry(E + WAITS, E + NEW_ITEMS, "Waits.md", "file", "live"),
        holds_item(BEGUN, 1),
        holding(
            PICTURE,
            E + NEW_ITEMS,
            "map.png",
            "file",
            "live",
            Some((BEGUN, 1)),
        ),
    ]);
    for person in people {
        s.ops.push(upsert(
            "actors",
            json!({"id": person, "kind": "person", "display_name": person, "family": null,
                   "dir": DB, "created_at_ms": 1, "author_actor": "server",
                   "author_client": "server"}),
        ));
    }
    replica.mutate(s.ops).expect("shaped");
}

/// The new item's file as a sync brings it: `text`, at `revision`.
pub(crate) fn holds_item(text: &str, revision: u32) -> RowOp {
    let held = Some((text, revision));
    holding(ITEM, E + NEW_ITEMS, "Idea.md", "file", "live", held)
}

pub(crate) fn kinds(kind: &str) -> Option<DomainKinds> {
    let kind = kind.to_owned();
    Some(Arc::new(move |_, domain| {
        (domain == DB && !kind.is_empty()).then(|| kind.clone())
    }))
}

/// keeper's window over the shaped drive, a domain of `kind` that `people`
/// are in.
pub(crate) fn window(kind: &str, people: &[&str]) -> World {
    serving(kind, people, LinkState::Offline, None)
}

/// [`window`] before a server.
fn serving(
    kind: &str,
    people: &[&str],
    link: LinkState,
    serve: Option<fn(&SyncularReplica, &Value)>,
) -> World {
    let dir = tempdir().expect("dir");
    let replica = open(dir.path());
    seeded(&replica);
    shaped(&replica, people);
    let mut recording = Recording::new(Arc::clone(&replica), link);
    recording.directories = vec![DB.to_owned()];
    recording.serve = serve.map(|serve| Box::new(serve) as Serve);
    composed(dir, replica, recording, kinds(kind))
}

pub(crate) fn begun(entry: u32) -> Value {
    json!({"kind": "add_entry", "entry_id": id(entry), "text": BEGUN,
           "target": id(NOTES), "written": true})
}

/// The mark of the nodes `all` makes, each `None` where it has none.
fn marks(all: &[Value]) -> Vec<Option<&Value>> {
    ops(all, "create_node")
        .iter()
        .map(|op| op["properties"].get("keeper:written"))
        .collect()
}

/// E04-REQ-01, -02, -23: a note begun on a place is one change: its node with
/// the mark, held by `new`, tied to the place.
#[tokio::test(flavor = "current_thread")]
async fn a_note_begun_on_a_place_waits_with_it_and_its_mark() {
    let w = window("personal", &["ana"]);
    let answer = w.edit(begun(ITEM)).await;
    assert!(answer.kept, "{answer:?}");
    let all = w.waiting().await;
    assert_eq!(all.len(), 3, "{all:?}");
    let node = ops(&all, "create_node")[0];
    assert_eq!(node["properties"]["keeper:written"], true);
    assert_eq!(node["title"], "Idea");
    let edges = ops(&all, "create_edge");
    assert_eq!(
        (&edges[0]["type"], &edges[0]["from_id"], &edges[0]["to_id"]),
        (&json!("contains"), &json!(id(NEW_ITEMS)), &node["id"])
    );
    assert_eq!(
        (&edges[1]["type"], &edges[1]["from_id"], &edges[1]["to_id"]),
        (&json!("keeper:target"), &node["id"], &json!(id(NOTES)))
    );
}

/// E04-REQ-01, -23: the mark is on nothing else. A dropped file; a note the
/// import made a node for first; one in another person's own domain, or in a
/// domain of no known kind; a file that holds other bytes; a picture; a
/// composition no window stands in front of; a domain that does not declare
/// the name.
#[tokio::test(flavor = "current_thread")]
async fn nothing_but_a_note_begun_here_is_marked() {
    let unmarked = |w: World, edit: Value| async move {
        let answer = w.edit(edit).await;
        assert!(answer.ok, "{answer:?}");
        let all = w.waiting().await;
        assert!(marks(&all).iter().all(Option::is_none), "{all:?}");
        assert!(!all.is_empty());
    };
    let without = |member: &str, edit: Value| {
        let mut edit = edit;
        edit.as_object_mut().expect("an edit").remove(member);
        edit
    };
    unmarked(
        window("personal", &["ana"]),
        without("written", begun(ITEM)),
    )
    .await;
    unmarked(window("personal", &["ana"]), without("text", begun(ITEM))).await;
    unmarked(window("personal", &["ana"]), begun(PICTURE)).await;
    unmarked(window("personal", &["ben"]), begun(ITEM)).await;
    unmarked(window("personal", &["ana", "ben"]), begun(ITEM)).await;
    unmarked(window("", &["ana"]), begun(ITEM)).await;
    unmarked(window("family", &["ana"]), begun(ITEM)).await;

    let w = window("personal", &["ana"]);
    w.replica
        .mutate(vec![holds_item("other bytes", 2)])
        .expect("replaced");
    unmarked(w, begun(ITEM)).await;

    // An upload was there first, and the editor's bytes went over it: undone,
    // it would stand under the mark.
    let w = window("personal", &["ana"]);
    w.replica
        .mutate(vec![holds_item(BEGUN, 2)])
        .expect("replaced");
    unmarked(w, begun(ITEM)).await;

    let w = window("personal", &["ana"]);
    let gone = RowOp::Delete {
        table: "kg_nodes".into(),
        row_id: id(32),
        base_version: None,
    };
    w.replica.mutate(vec![gone]).expect("an older profile");
    unmarked(w, begun(ITEM)).await;

    // The command line's composition: no editor of keeper's in front of it.
    let w = window("personal", &["ana"]);
    let headless = Recording::new(Arc::clone(&w.replica), LinkState::Offline);
    unmarked(composed(w.dir, w.replica, headless, None), begun(ITEM)).await;

    // The import was first: its node stays as it is.
    let w = window("personal", &["ana"]);
    let made = Seed::new();
    let mut ops = made.ops;
    ops.push(crate::river_tests::node(
        ITEM - E,
        "Resource",
        "Idea",
        file(ITEM - E, json!({})),
    ));
    ops.push(reference(ITEM - E, "Resource"));
    w.replica.mutate(ops).expect("imported");
    // It is told its place all the same, once, and nothing else.
    let answer = w.edit(begun(ITEM)).await;
    assert!(answer.kept, "{answer:?}");
    let all = w.waiting().await;
    assert_eq!(all.len(), 1, "{all:?}");
    assert_eq!(
        (&all[0]["type"], &all[0]["from_id"], &all[0]["to_id"]),
        (
            &json!("keeper:target"),
            &json!(id(ITEM - E)),
            &json!(id(NOTES))
        )
    );
    let again = w.edit(begun(ITEM)).await;
    assert!(
        again.ok && !again.kept && again.sentence == UNCHANGED,
        "{again:?}"
    );

    // A group's member may mark a note there: no reader takes it for more.
    let w = window("group", &["ana", "ben"]);
    assert!(w.edit(begun(ITEM)).await.kept);
    assert_eq!(marks(&w.waiting().await), [Some(&json!(true))]);
}

/// A mark is never laid on a node that stands, by hand neither; what a
/// document says of itself does not either.
#[tokio::test(flavor = "current_thread")]
async fn a_node_that_stands_is_never_marked() {
    let w = window("personal", &["ana"]);
    for value in [true, false] {
        let answer = w
            .edit(
                json!({"kind": "set_property", "node_id": id(PLAN), "key": "keeper:written",
                         "value": {"kind": "boolean", "value": value}}),
            )
            .await;
        assert!(
            !answer.ok && answer.sentence.contains("by keeper alone"),
            "{answer:?}"
        );
    }
    let answer = w
        .edit(
            json!({"kind": "sync_document", "node_id": id(PLAN), "before": "title: Plan\n",
                     "text": "title: Plan\nstatus: x\n"}),
        )
        .await;
    assert!(answer.ok, "{answer:?}");
    assert!(!format!("{:?}", w.waiting().await).contains("keeper:written"));
}

/// A place that cannot be one is said before anything is kept.
#[tokio::test(flavor = "current_thread")]
async fn an_item_is_meant_only_for_a_collection() {
    let w = window("personal", &["ana"]);
    let mut edit = begun(ITEM);
    edit["target"] = json!(id(PLAN));
    let answer = w.edit(edit).await;
    assert!(
        !answer.ok && answer.sentence.contains("Only a folder"),
        "{answer:?}"
    );
    let gone = RowOp::Delete {
        table: "kg_nodes".into(),
        row_id: id(31),
        base_version: None,
    };
    w.replica.mutate(vec![gone]).expect("an older profile");
    let answer = w.edit(begun(ITEM)).await;
    assert!(
        !answer.ok && answer.sentence.contains("does not know yet"),
        "{answer:?}"
    );
    assert!(w.waiting().await.is_empty());
}

/// E04-REQ-06: an item moved to `progress` on the drive is held by that
/// folder's collection, and keeps its target.
#[tokio::test(flavor = "current_thread")]
async fn a_moved_item_is_held_where_it_lies() {
    let w = window("personal", &["ana"]);
    let hold = json!({"kind": "hold_entry", "node_id": id(WAITS)});
    let same = w.edit(hold.clone()).await;
    assert!(same.ok && !same.kept, "{same:?}");
    let moved = entry(E + WAITS, E + PROGRESS, "Waits.md", "file", "live");
    w.replica.mutate(vec![moved]).expect("moved");
    let answer = w.edit(hold.clone()).await;
    assert!(answer.kept, "{answer:?}");
    let all = w.waiting().await;
    assert_eq!(all.len(), 2, "its target stays: {all:?}");
    let left = w.row(
        "kg_edges",
        ops(&all, "archive_edge")[0]["id"].as_str().expect("an id"),
    );
    assert_eq!(
        (&left["type"], &left["from_id"]),
        (&json!("contains"), &json!(id(NEW_ITEMS)))
    );
    let into = ops(&all, "create_edge")[0];
    assert_eq!(
        (&into["type"], &into["from_id"], &into["to_id"]),
        (&json!("contains"), &json!(id(PROGRESS)), &json!(id(WAITS)))
    );
    let again = w.edit(hold).await;
    assert!(again.ok && !again.kept, "once: {again:?}");
}

// ── a document saved ───────────────────────────────────────────────────

/// What the file changed is written where the node still held what the file
/// said; a person's own value, and the view they chose, stay.
#[tokio::test(flavor = "current_thread")]
async fn a_saved_document_updates_only_what_it_gave() {
    let w = world(LinkState::Offline, None);
    let before = "title: Plan\ntype: note\nstatus: draft\nextra: place=home\n";
    let after = "title: New plan\ntype: guide\nstatus: stable\nextra: mood=calm\ntag: sea\n\
                 link: 10-notes/moved.md\n";
    let answer = w
        .edit(json!({"kind": "sync_document", "node_id": id(PLAN),
                     "before": before, "text": after}))
        .await;
    assert!(answer.kept, "{answer:?}");
    let all = w.waiting().await;
    let [update] = ops(&all, "update_node")[..] else {
        panic!("{all:?}");
    };
    assert_eq!(update["set"], json!({"title": "New plan"}));
    assert_eq!(
        update["set_properties"],
        json!({"okf:type": "guide",
               "okf:extra": {"mood": "calm", "keeper": {"view": {"rows": 4}}}}),
        "the status the person set stays"
    );
    assert_eq!(ops(&all, "add_tag")[0]["tag"], "sea");
    assert_eq!(ops(&all, "create_edge")[0]["to_id"], json!(id(MOVED)));
    let same = w
        .edit(json!({"kind": "sync_document", "node_id": id(PLAN),
                     "before": before, "text": before}))
        .await;
    assert!(same.ok && !same.kept, "{same:?}");
}

/// E06-REQ-12: another program changes a note's title. It is taken where the
/// node still holds what the file said before, and not where a person set
/// another one since.
#[tokio::test(flavor = "current_thread")]
async fn a_title_another_program_changed_is_taken_only_from_the_old_one() {
    let save = |before: &str| {
        json!({"kind": "sync_document", "node_id": id(PLAN), "before": before,
               "text": "title: Tides\n# Plan\n"})
    };
    let w = world(LinkState::Offline, None);
    assert!(w.edit(save("title: Plan\n# Plan\n")).await.kept);
    let all = w.waiting().await;
    let [update] = ops(&all, "update_node")[..] else {
        panic!("{all:?}");
    };
    assert_eq!(update["set"], json!({"title": "Tides"}));
    assert_eq!(all.len(), 1);

    let w = world(LinkState::Offline, None);
    let mine = json!({"kind": "set_fields", "node_id": id(PLAN), "title": "My own"});
    assert!(w.edit(mine).await.kept);
    let answer = w.edit(save("title: Plan\n# Plan\n")).await;
    assert!(answer.ok && !answer.kept, "{answer:?}");
    let all = w.waiting().await;
    assert_eq!(
        ops(&all, "update_node")[0]["set"],
        json!({"title": "My own"})
    );
}

/// A document is read against what its drive declares and the names its domain
/// has; a path field that names no file beside it is tried from the root, and
/// the edge goes when the file says so no more.
#[tokio::test(flavor = "current_thread")]
async fn a_document_is_read_by_its_drives_version() {
    let w = world(LinkState::Offline, None);
    let before = "title: Plan\n";
    let after = "title: Plan\nasked: now\nreplaced: 10-notes/10-notes/moved.md|10-notes/moved.md\n";
    let answer = w
        .edit(json!({"kind": "sync_document", "node_id": id(PLAN),
                     "before": before, "text": after}))
        .await;
    assert!(answer.kept, "{answer:?}");
    let all = w.waiting().await;
    assert_eq!(
        ops(&all, "update_node")[0]["set_properties"]["okf:asked"],
        json!({"version": "0.2", "names": ["okf:superseded_by", "okf:type"]})
    );
    let edge = ops(&all, "create_edge")[0];
    assert_eq!(
        (&edge["type"], &edge["to_id"]),
        (&json!("okf:superseded_by"), &json!(id(MOVED)))
    );

    let w = world(LinkState::Offline, None);
    let held = crate::river_tests::edge(90, "okf:superseded_by", PLAN, SHARED, json!({}));
    w.replica.mutate(vec![held]).expect("written");
    let answer = w
        .edit(
            json!({"kind": "sync_document", "node_id": id(PLAN), "text": before,
                     "before": "title: Plan\nreplaced: gone.md|10-notes/old/shared.md\n"}),
        )
        .await;
    assert!(answer.kept, "{answer:?}");
    assert_eq!(ops(&w.waiting().await, "archive_edge").len(), 1);

    // A folder replaces no page.
    let w = world(LinkState::Offline, None);
    let answer = w
        .edit(
            json!({"kind": "sync_document", "node_id": id(PLAN), "before": before,
                     "text": "title: Plan\nreplaced: 10-notes/old|old\n"}),
        )
        .await;
    assert!(answer.ok && !answer.kept, "{answer:?}");
}

/// Two paths of a document that lead to one file are one edge: made once, kept
/// while one of them stands, taken off once.
#[tokio::test(flavor = "current_thread")]
async fn two_paths_to_one_file_are_one_edge() {
    const TWICE: &str = "title: Plan\nsource: gone.md|10-notes/moved.md\n\
                         source: 10-notes/moved.md|gone.md\n";
    let save = |before: &str, text: &str| json!({"kind": "sync_document", "node_id": id(PLAN), "before": before, "text": text});
    let w = world(LinkState::Offline, None);
    assert!(w.edit(save("title: Plan\n", TWICE)).await.kept);
    assert_eq!(ops(&w.waiting().await, "create_edge").len(), 1);
    let placed = json!({"kind": "add_entry", "entry_id": id(NEW), "text": TWICE});
    let w = world(LinkState::Offline, None);
    assert!(w.edit(placed).await.kept);
    let all = w.waiting().await;
    let sources = ops(&all, "create_edge");
    assert_eq!(sources.iter().filter(|e| e["type"] == "sources").count(), 1);

    let w = world(LinkState::Offline, None);
    let held = crate::river_tests::edge(90, "sources", PLAN, MOVED, json!({}));
    w.replica.mutate(vec![held]).expect("written");
    let one = "title: Plan\nsource: gone.md|10-notes/moved.md\n";
    let answer = w.edit(save(TWICE, one)).await;
    assert!(answer.ok && !answer.kept, "{answer:?}");
    assert!(w.edit(save(TWICE, "title: Plan\n")).await.kept);
    assert_eq!(ops(&w.waiting().await, "archive_edge").len(), 1);
}

/// Saved twice offline, the second save builds on the first: one change waits,
/// holding what the file says last and the view the person chose meanwhile.
#[tokio::test(flavor = "current_thread")]
async fn a_document_saved_twice_offline_keeps_both() {
    let w = world(LinkState::Offline, None);
    let texts = [
        "title: Plan\ntype: note\nextra: place=home\n",
        "title: Plan two\ntype: guide\nextra: place=sea\ntag: a\nlink: 10-notes/moved.md\n",
        "title: Plan three\ntype: spec\nextra: place=hill\ntag: b\nlink: 10-notes/moved.md\n",
    ];
    let save = |n: usize| json!({"kind": "sync_document", "node_id": id(PLAN), "before": texts[n], "text": texts[n + 1]});
    assert!(w.edit(save(0)).await.kept);
    let view = w
        .edit(json!({"kind": "set_view", "node_id": id(NOTES), "rows": 6}))
        .await;
    assert!(view.kept, "{view:?}");
    assert!(w.edit(save(1)).await.kept);
    let all = w.waiting().await;
    let update = ops(&all, "update_node")
        .into_iter()
        .find(|op| op["id"] == json!(id(PLAN)))
        .expect("the document's");
    assert_eq!(update["set"]["title"], "Plan three");
    assert_eq!(update["set_properties"]["okf:type"], "spec");
    assert_eq!(
        update["set_properties"]["okf:extra"],
        json!({"place": "hill", "keeper": {"view": {"rows": 4}}})
    );
    let tags: Vec<&Value> = ops(&all, "add_tag").iter().map(|op| &op["tag"]).collect();
    assert_eq!(tags, ["b"]);
    assert_eq!(ops(&all, "create_edge").len(), 1, "{all:?}");
}

/// The last of the file's own keys gone, no empty `okf:extra` stays.
#[tokio::test(flavor = "current_thread")]
async fn a_documents_last_own_key_leaves_no_empty_map() {
    let w = world(LinkState::Offline, None);
    let bare = crate::river_tests::node(
        MOVED,
        "Resource",
        "Moved",
        file(MOVED, json!({"okf:extra": {"mood": "calm"}})),
    );
    w.replica.mutate(vec![bare]).expect("written");
    let answer = w
        .edit(json!({"kind": "sync_document", "node_id": id(MOVED),
                     "before": "title: Moved\nextra: mood=calm\n", "text": "title: Moved\n"}))
        .await;
    assert!(answer.kept, "{answer:?}");
    let all = w.waiting().await;
    assert_eq!(
        ops(&all, "update_node")[0]["remove_properties"],
        json!(["okf:extra"])
    );
}

// ── a folder taken off ─────────────────────────────────────────────────

/// The folder and what only it holds go, deepest first; a member another
/// collection holds, or whose file now lives elsewhere, stays.
#[tokio::test(flavor = "current_thread")]
async fn a_deleted_folder_takes_only_its_own_with_it() {
    let w = world(LinkState::Offline, None);
    let answer = w
        .edit(json!({"kind": "archive_tree", "node_id": id(OLD)}))
        .await;
    assert!(answer.kept, "{answer:?}");
    let all = w.waiting().await;
    let gone: Vec<&Value> = ops(&all, "archive_node")
        .iter()
        .map(|op| &op["id"])
        .collect();
    assert_eq!(gone, [&json!(id(DEEP)), &json!(id(OLD))]);
    let root = w
        .edit(json!({"kind": "archive_tree", "node_id": id(ROOT)}))
        .await;
    assert!(!root.ok, "{root:?}");
}

/// The folder deleted on the drive, with 150 pages in it: on the graph alone,
/// so nothing but the folder's own rows say it is gone.
fn many_pages(w: &World) {
    let mut s = Seed::new();
    for n in 0..150 {
        s.edge("contains", OLD, 20_000 + n, json!({}));
        s.node(20_000 + n, "Resource", "Page", json!({}));
    }
    for op in &mut s.ops {
        if let RowOp::Upsert { table, values, .. } = op {
            if table == "kg_edges" {
                let to = values["to_id"].as_str().expect("an id").to_owned();
                values.insert("id".into(), json!(to.replace("01JF", "01JE")));
            }
        }
    }
    s.ops.extend([
        entry(E + OLD, E + NOTES, "old", "dir", "deleted"),
        entry(E + DEEP, E + OLD, "deep", "dir", "deleted"),
    ]);
    w.replica.mutate(s.ops).expect("seeded");
}

/// More members than one change holds go in several, the folder itself last,
/// its binding kept: a folder brought back finds its node.
#[tokio::test(flavor = "current_thread")]
async fn a_large_folder_goes_in_several_changes() {
    let w = world(LinkState::Connected, Some(serve));
    many_pages(&w);
    let answer = w
        .edit(json!({"kind": "archive_tree", "node_id": id(OLD)}))
        .await;
    assert!(answer.ok, "{answer:?}");
    assert_eq!(w.recording.commands().len(), 2);
    assert!(!w.active(OLD) && !w.active(20_000) && !w.active(20_149));
    assert!(w.active(SHARED) && w.active(MOVED));
    let held = w.row("kg_nodes", &id(OLD))["properties"].to_string();
    assert!(held.contains("okf:directory"), "{held}");
}

/// Against a server that refuses it, the folders gone are let go of once and
/// the archive goes through.
#[tokio::test(flavor = "current_thread")]
async fn an_older_server_is_given_the_folders_let_go_of_first() {
    let w = world(LinkState::Connected, Some(serve_older));
    many_pages(&w);
    let answer = w
        .edit(json!({"kind": "archive_tree", "node_id": id(OLD)}))
        .await;
    assert!(answer.ok, "{answer:?}");
    let freed: Vec<Value> = w
        .recording
        .commands()
        .iter()
        .flat_map(|(_, sent)| sent["payload"]["ops"].as_array().cloned().expect("ops"))
        .filter(|op| op["op"] == "update_node")
        .collect();
    assert_eq!(freed.len(), 2, "{freed:?}");
    assert!(freed
        .iter()
        .all(|op| op["remove_properties"] == json!(["okf:directory"])));
    assert!(!w.active(OLD) && !w.active(DEEP) && !w.active(20_149));
}

/// Offline, the whole of it waits: every change is kept once and the call
/// ends.
#[tokio::test(flavor = "current_thread")]
async fn a_folder_deleted_offline_waits_whole() {
    let w = world(LinkState::Offline, None);
    many_pages(&w);
    let answer = tokio::time::timeout(
        Duration::from_secs(20),
        w.edit(json!({"kind": "archive_tree", "node_id": id(OLD)})),
    )
    .await
    .expect("it ends");
    assert!(answer.kept, "{answer:?}");
    assert_eq!(ops(&w.waiting().await, "archive_node").len(), 152);
}

// ── sent, wherever keeper runs ─────────────────────────────────────────

/// While the link is up an edit is sent as it is made, and its answer is the
/// server's: the rows are here when it returns.
#[tokio::test(flavor = "current_thread")]
async fn an_edit_is_sent_at_once_while_connected() {
    let w = world(LinkState::Connected, Some(serve));
    let answer = w
        .edit(json!({"kind": "set_title", "node_id": id(PLAN), "title": "Renamed"}))
        .await;
    assert!(answer.ok, "{answer:?}");
    assert_eq!(answer.sentence, "Saved.");
    assert_eq!(w.recording.commands().len(), 1);
    assert_eq!(w.row("kg_nodes", &id(PLAN))["title"], "Renamed");
}

/// An edit kept offline, by this run or an earlier one, goes once the link
/// is up, without anyone asking.
#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn an_edit_kept_offline_goes_when_the_link_returns() {
    let w = world(LinkState::Offline, Some(serve));
    let answer = w
        .edit(json!({"kind": "set_title", "node_id": id(PLAN), "title": "Renamed"}))
        .await;
    assert!(
        answer.kept && w.recording.commands().is_empty(),
        "{answer:?}"
    );
    let sending = tokio::spawn(w.sender.run());
    tokio::time::sleep(Duration::from_secs(6)).await;
    assert!(w.recording.commands().is_empty(), "nothing is sent offline");
    *w.recording.link.lock().expect("lock") = LinkState::Connected;
    for _ in 0..200 {
        if !w.recording.commands().is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
        tokio::task::yield_now().await;
    }
    assert_eq!(w.recording.commands().len(), 1);
    // It ends with the composition it sends for.
    drop(w.d);
    tokio::time::timeout(Duration::from_secs(30), sending)
        .await
        .expect("ends")
        .expect("no panic");
}
