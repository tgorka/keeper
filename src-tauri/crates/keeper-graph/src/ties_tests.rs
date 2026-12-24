//! Ties over real on-disk replicas, and a server that judges what it is sent by
//! the contract's own rules (`protocol::candidate`): what two devices tie offline
//! ends as one node with both relations, whichever is heard first. The drive is
//! fictional.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use keeper_graph_api::{GraphEditAnswerVm, GraphEditVm, GraphTargetVm};
use keeper_ports::{LinkState, Replica, RowOp, Source};
use keeper_replica::SyncularReplica;
use serde_json::{json, Map, Value};
use tempfile::tempdir;

use super::{
    again, of_entries, of_stands, relation, relation_id, stand_node, Leads, Now, Stand, Tie, Tied,
    To, ITSELF, TAKEN_AWAY,
};
use crate::client::GraphClientError;
use crate::journey_tests::Recording;
use crate::module::{Asked, DomainBinding, GraphConfig, GraphFacade, GraphModule, Sender};
use crate::protocol::candidate::{self, Stamp, Verdict};
use crate::protocol::change::ChangeOp;
use crate::protocol::scope::{client_scope, receipt_id};
use crate::protocol::tag::normalise;
use crate::protocol::vocabulary::EntityType;
use crate::protocol::{change, file_ref, request};
use crate::river_tests::{id, open, upsert, Seed, DB, SERVER};
use crate::ui::{DocumentFacts, DocumentLink, DocumentRules, UNCHANGED};

const ROOT: u32 = 1;
const DRIVE: u32 = 2;
const CALENDAR: u32 = 3;
const PAGE: u32 = 4;
const TASK: u32 = 5;
const E: u32 = 5_000;
/// A recording's folder, which no node stands for yet.
const TALK: u32 = E + 50;
/// Another one's, which has a node.
const WALK: u32 = 6;
/// The folder of the recording that has a node, as a document names it.
const WALKED: &str = "2026-12-20 0905 harbor-walk";
/// A note no node stands for yet.
const NOTE: u32 = E + 61;
const RULE: &str = "by time";

type Image = Map<String, Value>;

/// The graph as the server holds it.
#[derive(Clone, Default)]
struct Rows {
    nodes: BTreeMap<String, Image>,
    edges: BTreeMap<String, Image>,
    refs: BTreeMap<String, Image>,
}

impl candidate::State for Rows {
    fn node(&self, id: &str) -> Option<Image> {
        self.nodes.get(id).cloned()
    }
    fn edge(&self, id: &str) -> Option<Image> {
        self.edges.get(id).cloned()
    }
    fn tag(&self, _: &str) -> Option<Image> {
        None
    }
    fn membership(&self, _: &str, _: &str) -> Option<Image> {
        None
    }
    fn contains_into(&self, to: &[String], limit: usize) -> Vec<Image> {
        let into = |edge: &&Image| {
            edge["type"] == "contains"
                && edge["lifecycle"] == "active"
                && to.iter().any(|id| edge["to_id"] == json!(id))
        };
        self.edges
            .values()
            .filter(into)
            .take(limit)
            .cloned()
            .collect()
    }
    fn content(&self, _: &str) -> Option<Image> {
        None
    }
    fn contents_of(&self, _: &str, _: usize) -> Vec<Image> {
        Vec::new()
    }
    fn sources_from(&self, _: &str, _: usize) -> Vec<Image> {
        Vec::new()
    }
    fn incident_active(&self, _: &[String], _: usize) -> Vec<Image> {
        Vec::new()
    }
    fn merged_into(&self, _: &[String], _: usize) -> Vec<Image> {
        Vec::new()
    }
    fn file_ref(&self, entry: &str) -> Option<Image> {
        self.refs.get(entry).cloned()
    }
}

impl Rows {
    /// A page of the active edges from `node` of `types`, as the walk answers it.
    fn leads_to(&self, node: &str, types: &Value) -> Image {
        let of = |edge: &&Image| {
            edge["from_id"] == json!(node)
                && edge["lifecycle"] == "active"
                && types.as_array().is_some_and(|t| t.contains(&edge["type"]))
        };
        let row = |edge: &Image| {
            let to = &self.nodes[edge["to_id"].as_str().expect("an id")];
            json!({
                "edge": {"id": edge["id"], "type": edge["type"], "direction": "out",
                         "order_key": null},
                "node": {"id": to["id"], "kind": "Resource", "title": to["title"],
                         "description": null, "cut": false, "tags": [], "more": false,
                         "okf:importance": null},
                "repeat": false,
            })
        };
        let found: Vec<Value> = self.edges.values().filter(of).map(row).collect();
        let page = json!({"rows": found, "after": null, "no_root": false});
        page.as_object().cloned().expect("a page")
    }
}

struct Server {
    rows: Mutex<Rows>,
    /// The operations of each change it took, and what it answered the others.
    taken: Mutex<Vec<usize>>,
    conflicts: Mutex<usize>,
    /// It takes no change, as from one who may only read.
    closed: Mutex<bool>,
}

fn image(row: &Image, keys: &[&str]) -> Image {
    keys.iter()
        .map(|key| {
            let value = match (*key, &row[*key]) {
                ("properties", Value::String(text)) => serde_json::from_str(text).expect("JSON"),
                (_, value) => value.clone(),
            };
            ((*key).to_owned(), value)
        })
        .collect()
}

const NODE: &[&str] = &[
    "id",
    "kind",
    "title",
    "description",
    "description_source_id",
    "properties",
    "lifecycle",
    "merged_into_id",
    "revision",
    "lifecycle_revision",
];
const EDGE: &[&str] = &[
    "id",
    "from_id",
    "to_id",
    "type",
    "properties",
    "lifecycle",
    "revision",
];

impl Server {
    fn new() -> Arc<Self> {
        let mut rows = Rows::default();
        for op in seed() {
            let RowOp::Upsert { table, values, .. } = op else {
                continue;
            };
            let key = |name: &str| values[name].as_str().expect("an id").to_owned();
            match table.as_str() {
                "kg_nodes" => drop(rows.nodes.insert(key("id"), image(&values, NODE))),
                "kg_edges" => drop(rows.edges.insert(key("id"), image(&values, EDGE))),
                "kg_file_refs" => drop(rows.refs.insert(key("entry_id"), values)),
                _ => {}
            }
        }
        Arc::new(Self {
            rows: Mutex::new(rows),
            taken: Mutex::default(),
            conflicts: Mutex::default(),
            closed: Mutex::default(),
        })
    }

    /// Judge a `graph.apply` and leave its receipt in the sender's rows.
    fn apply(&self, replica: &SyncularReplica, sent: &Value, client: &str) {
        let mut rows = self.rows.lock().expect("the rows");
        let asked = change::parse(&sent["payload"], normalise).expect("a change");
        let stamp = Stamp {
            time_ms: 1,
            actor_id: "ana",
        };
        let mut mint = || ulid::Ulid::new().to_string();
        let judged = candidate::apply(&*rows, &asked, &stamp, &mut mint);
        let closed = *self.closed.lock().expect("closed");
        let (outcome, reason, detail) = match judged {
            _ if closed => ("rejected", json!("forbidden"), json!({})),
            Verdict::Accepted(effects) => {
                for op in &effects.ops {
                    let Some(Value::Object(after)) = op.after_value.clone() else {
                        continue;
                    };
                    match op.entity_type {
                        EntityType::Node => rows.nodes.insert(op.entity_id.clone(), after),
                        EntityType::Edge => rows.edges.insert(op.entity_id.clone(), after),
                        other => panic!("{other:?} is not served here"),
                    };
                }
                for write in &effects.file_refs {
                    if let file_ref::Write::Upsert(row) = write {
                        let node = rows.nodes[&row.node_id]["kind"].clone();
                        let row = json!({"entry_id": row.entry_id, "graph": DB,
                                         "node_id": row.node_id, "node_kind": node});
                        let Value::Object(row) = row else {
                            unreachable!()
                        };
                        let entry = row["entry_id"].as_str().expect("an entry").to_owned();
                        rows.refs.insert(entry, row);
                    }
                }
                self.taken.lock().expect("taken").push(asked.ops().len());
                // A connected device has its own rows a moment later.
                replica.mutate(brought(rows.clone())).expect("the rows");
                ("accepted", Value::Null, effects.detail())
            }
            Verdict::Conflict(detail) => {
                *self.conflicts.lock().expect("conflicts") += 1;
                ("conflict", Value::Null, detail)
            }
            Verdict::Refused(refusal) => ("rejected", json!(refusal.code()), json!({})),
        };
        let request_id = sent["request_id"].as_str().expect("an id");
        let scope = client_scope("ana", client);
        let read = request::parse(sent.to_string().as_bytes()).expect("the request");
        let digest = request::digest("graph.apply", &read).expect("a digest");
        let accepted = outcome == "accepted";
        let receipt = json!({
            "id": receipt_id("graph.apply", request_id, &scope), "client_scope": scope,
            "descriptor": "graph.apply", "request_id": request_id, "request_digest": digest,
            "outcome": outcome, "reason": reason, "event_id": accepted.then(|| id(77)),
            "graph_seq": accepted.then_some("39"), "detail": detail.to_string(),
            "recorded_at_ms": 1, "author_actor": "ana", "author_client": client,
        });
        replica
            .mutate(vec![upsert("kg_receipts", receipt)])
            .expect("the receipt");
    }

    fn answer(&self, question: &str, asked: &Value) -> Vec<Image> {
        let rows = self.rows.lock().expect("the rows");
        let of = |key: &str| asked[key].as_str().unwrap_or_default().to_owned();
        match question {
            "graph.get_node" => rows
                .nodes
                .get(&of("id"))
                .cloned()
                .map(|mut node| {
                    node.insert("tags".to_owned(), json!([]));
                    node
                })
                .into_iter()
                .collect(),
            "graph.get_edge" => rows.edges.get(&of("id")).cloned().into_iter().collect(),
            "graph.neighbours" => vec![rows.leads_to(&of("node"), &asked["types"])],
            "files.resource_of" => {
                let held = rows
                    .refs
                    .get(&of("entry_id"))
                    .map(|row| row["node_id"].clone());
                let status = if held.is_some() { "found" } else { "none" };
                let row = json!({"status": status, "node_id": held});
                vec![row.as_object().cloned().expect("a row")]
            }
            _ => Vec::new(),
        }
    }
}

/// `main` with its calendar, a page, a task, a walk's recording that the map holds
/// and a talk's that it does not.
fn seed() -> Vec<RowOp> {
    let entry = |n: u32, parent: u32, name: &str, kind: &str| {
        upsert(
            "files_entries",
            json!({
                "id": id(n), "domain": DB, "drive_key": format!("{DB}/main"),
                "parent_id": id(parent), "name": name, "name_fold": name.to_lowercase(),
                "kind": kind, "content_id": null, "size": 1, "media_type": null,
                "mtime_ms": 1, "mode": "normal", "revision": "1", "lifecycle": "live",
                "created_event_id": "e", "updated_event_id": "e", "updated_seq": "1",
                "author_actor": "ana", "author_client": "dev1",
            }),
        )
    };
    let named = |n: u32| json!({"okf:directory": format!("files:{DB}/{}", id(E + n))});
    let mut s = Seed::new();
    s.node(
        ROOT,
        "Collection",
        "alpha",
        json!({"okf:profile_version": 3}),
    );
    s.member(ROOT, DRIVE, "Collection", "main", named(DRIVE), None);
    let calendar = json!({"keeper:module": "calendar"});
    s.member(ROOT, CALENDAR, "Collection", "calendar", calendar, None);
    s.member(DRIVE, PAGE, "Resource", "Minutes", json!({}), None);
    s.member(
        DRIVE,
        TASK,
        "Resource",
        "Send it",
        json!({"keeper:status": "open"}),
        None,
    );
    s.member(DRIVE, WALK, "Collection", "harbor-walk", named(WALK), None);
    for n in [DRIVE, WALK] {
        s.ops.push(upsert(
            "kg_file_refs",
            json!({"entry_id": id(E + n), "graph": DB, "node_id": id(n),
                   "node_kind": "Collection"}),
        ));
    }
    s.ops.extend([
        entry(E + DRIVE, E + DRIVE, "", "dir"),
        entry(E + WALK, E + DRIVE, WALKED, "dir"),
        entry(TALK, E + DRIVE, "2026-12-23 1002 harbor-talk", "dir"),
        entry(NOTE, E + DRIVE, "After the walk.md", "file"),
    ]);
    s.ops
}

/// `rows` as a replica holds them.
fn brought(rows: Rows) -> Vec<RowOp> {
    let row = |table: &str, mut row: Image| {
        let properties = row["properties"].to_string();
        row.extend([
            ("graph".to_owned(), json!(DB)),
            ("properties".to_owned(), json!(properties)),
            ("created_event_id".to_owned(), json!("e")),
            ("updated_event_id".to_owned(), json!("e")),
            ("author_actor".to_owned(), json!("server")),
            ("author_client".to_owned(), json!("server")),
        ]);
        upsert(table, Value::Object(row))
    };
    let nodes = rows.nodes.into_values().map(|node| row("kg_nodes", node));
    let edges = rows.edges.into_values().map(|edge| row("kg_edges", edge));
    let refs = rows.refs.into_values();
    let refs = refs.map(|one| upsert("kg_file_refs", Value::Object(one)));
    nodes.chain(edges).chain(refs).collect()
}

/// `link: path` lines: what a document links to.
fn reads(_: &str, text: &str, _: &DocumentRules) -> DocumentFacts {
    let link = |path: &str| DocumentLink {
        relation: "okf:links_to",
        path: path.to_owned(),
        from_root: None,
        properties: Map::new(),
    };
    let links = text.lines().filter_map(|line| line.strip_prefix("link: "));
    DocumentFacts {
        links: links.map(link).collect(),
        ..DocumentFacts::default()
    }
}

struct Device {
    _dir: tempfile::TempDir,
    server: Arc<Server>,
    replica: Arc<SyncularReplica>,
    recording: Arc<Recording>,
    facade: Arc<GraphFacade>,
    sender: Sender,
}

impl Device {
    fn new(server: &Arc<Server>, client: &str, link: LinkState) -> Self {
        let dir = tempdir().expect("dir");
        let replica = open(dir.path());
        replica.mutate(seed()).expect("seeded");
        let mut recording = Recording::new(Arc::clone(&replica), link);
        let (judge, by) = (Arc::clone(server), client.to_owned());
        recording.serve = Some(Box::new(move |replica, sent| {
            judge.apply(replica, sent, &by)
        }));
        let asked = Arc::clone(server);
        recording.answers = Some(Box::new(move |id, params| asked.answer(id, params)));
        let recording = Arc::new(recording);
        let config = GraphConfig {
            state: dir.path().to_path_buf(),
            worker: None,
            macos_evidence: false,
            worker_sha256: None,
            ledger: None,
        };
        let domain = DomainBinding {
            server: SERVER.to_owned(),
            database: DB.to_owned(),
            actor: "ana".to_owned(),
            client: client.to_owned(),
            source: Ok(Source {
                database: DB.to_owned(),
                replica: Arc::clone(&recording) as Arc<dyn Replica>,
                actor: "ana".to_owned(),
                client: client.to_owned(),
            }),
        };
        let module = GraphModule::reading(config, vec![domain], Some(reads));
        Self {
            _dir: dir,
            server: Arc::clone(server),
            replica,
            recording,
            facade: module.facade(),
            sender: module.sender(),
        }
    }

    fn target() -> keeper_graph_api::Target {
        keeper_graph_api::Target {
            server: SERVER.to_owned(),
            domain: DB.to_owned(),
        }
    }

    async fn tie(&self, to: To, rule: Option<&str>) -> GraphEditAnswerVm {
        let tie = Tie {
            stand: planning(),
            to,
            rule: rule.map(str::to_owned),
        };
        let answer = self.facade.decided(&Self::target(), Asked::Tie(tie)).await;
        answer.expect("an answer")
    }

    async fn edit(&self, edit: GraphEditVm) -> GraphEditAnswerVm {
        let asked = Asked::Edit(edit);
        let answer = self.facade.decided(&Self::target(), asked).await;
        answer.expect("an answer")
    }

    async fn untie(&self, edge: String) -> GraphEditAnswerVm {
        self.edit(GraphEditVm::ArchiveConnection { edge_id: edge })
            .await
    }

    fn ties(&self) -> Vec<Tied> {
        let stands = [planning().id];
        self.facade
            .over(&Self::target(), |graph, overlay| {
                of_stands(graph, overlay, &stands)
            })
            .expect("the ties")
    }

    fn meetings_of(&self, entry: u32) -> Vec<Tied> {
        let entries = [id(entry)];
        self.facade
            .over(&Self::target(), |graph, overlay| {
                of_entries(graph, overlay, "calendar", &entries)
            })
            .expect("the ties")
            .remove(&entries[0])
            .unwrap_or_default()
    }

    /// The server's rows, as a sync brings them.
    fn pull(&self) {
        let rows = self.server.rows.lock().expect("the rows").clone();
        self.replica.mutate(brought(rows)).expect("pulled");
    }

    /// The link comes up: what waits is sent, and the rows come.
    async fn sync(&self) {
        *self.recording.link.lock().expect("the link") = LinkState::Connected;
        self.sender.round().await;
        self.pull();
        // What was accepted is let go of once its rows are here.
        self.sender.round().await;
    }

    /// What waits or was refused, and is not let go of.
    fn left(&self) -> usize {
        self.facade
            .over(&Self::target(), |_, overlay| Ok(overlay.intents().len()))
            .expect("the queue")
    }
}

/// The meeting everything here is tied to.
fn planning() -> Stand {
    Stand {
        id: id(900),
        title: "Planning".to_owned(),
        url: "https://calendar.example/event?eid=planning".to_owned(),
        date: "2026-12-23T10:00:00+01:00".to_owned(),
        module: "calendar".to_owned(),
    }
}

fn titles(ties: &[Tied]) -> Vec<&str> {
    let mut titles: Vec<&str> = ties
        .iter()
        .filter(|one| one.active)
        .map(|one| one.title.as_str())
        .collect();
    titles.sort_unstable();
    titles
}

/// E10-REQ-13: a page tied on one device and a task on another, both offline, are
/// one node of the meeting with two relations once both were heard, in either order.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn what_two_devices_tie_offline_is_one_node_with_both_relations() {
    let server = Server::new();
    let laptop = Device::new(&server, "dev1", LinkState::Offline);
    let desk = Device::new(&server, "dev2", LinkState::Offline);
    let page = laptop.tie(To::Node(id(PAGE)), None).await;
    let task = desk.tie(To::Node(id(TASK)), None).await;
    assert!(page.kept && task.kept, "{page:?} {task:?}");
    // It is shown at once, and said to wait.
    let shown = laptop.ties();
    assert_eq!(titles(&shown), ["Minutes"]);
    assert!(shown[0].waiting && shown[0].rule.is_none());

    laptop.sync().await;
    desk.sync().await;
    laptop.pull();
    assert_eq!(*server.conflicts.lock().expect("conflicts"), 1);
    // The second change made no node again: one relation is what was left of it.
    assert_eq!(*server.taken.lock().expect("taken"), [3, 1]);
    for device in [&laptop, &desk] {
        let ties = device.ties();
        assert_eq!(titles(&ties), ["Minutes", "Send it"]);
        assert!(ties
            .iter()
            .all(|one| one.stand == planning().id && !one.waiting));
        assert_eq!(
            ties[0].status.as_deref().or(ties[1].status.as_deref()),
            Some("open")
        );
        assert_eq!(device.left(), 0, "nobody is asked to make it again");
    }
    let rows = server.rows.lock().expect("the rows").clone();
    let meetings: Vec<&Image> = rows
        .nodes
        .values()
        .filter(|node| node["title"] == "Planning")
        .collect();
    let [meeting] = meetings[..] else {
        panic!("one node: {meetings:?}");
    };
    assert_eq!(meeting["kind"], "Resource");
    assert_eq!(meeting["properties"]["$locator"]["kind"], "https");
    assert_eq!(
        meeting["properties"]["$locator"]["locator"],
        json!(planning().url)
    );
    assert_eq!(
        meeting["properties"]["okf:extra"]["date"],
        json!(planning().date)
    );
    let into = |edge: &&Image| edge["to_id"] == meeting["id"];
    let holders: Vec<&Image> = rows.edges.values().filter(into).collect();
    assert_eq!(holders.len(), 1, "it stands below the calendar once");
    assert_eq!(holders[0]["from_id"], json!(id(CALENDAR)));
}

/// A recording tied while it waits in the inbox, then filed and taken back (D-74):
/// the contract takes the one change of both, and each one after it, and the
/// meeting leads to the recording all the while.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_tie_stays_when_its_item_is_filed_and_taken_back() {
    let inbox = E + 60;
    let row = |n: u32, parent: u32, name: &str| {
        upsert(
            "files_entries",
            json!({
                "id": id(n), "domain": DB, "drive_key": format!("{DB}/main"),
                "parent_id": id(parent), "name": name, "name_fold": name,
                "kind": "dir", "content_id": null, "size": 1, "media_type": null,
                "mtime_ms": 1, "mode": "normal", "revision": "1", "lifecycle": "live",
                "created_event_id": "e", "updated_event_id": "e", "updated_seq": "1",
                "author_actor": "ana", "author_client": "dev1",
            }),
        )
    };
    let server = Server::new();
    let laptop = Device::new(&server, "dev1", LinkState::Offline);
    let lies = |folder: u32| {
        let rows = vec![row(inbox, E + DRIVE, "inbox"), row(TALK, folder, "talk")];
        laptop.replica.mutate(rows).expect("moved");
    };
    let target = Device::target();
    let edit = |edit: GraphEditVm| laptop.facade.decided(&target, Asked::Edit(edit));
    let (entry_id, folder) = (id(TALK), id(E + WALK));
    let filing = || GraphEditVm::FileEntry {
        entry_id: entry_id.clone(),
        folder: Some(folder.clone()),
        named: None,
    };
    let undo = |filed| GraphEditVm::UnfileEntry {
        entry_id: entry_id.clone(),
        folder: id(inbox),
        filed,
    };
    let held_by = || -> Vec<Value> {
        let rows = server.rows.lock().expect("the rows");
        let node = rows.refs[&entry_id]["node_id"].clone();
        let into = |edge: &&Image| {
            edge["to_id"] == node && edge["type"] == "contains" && edge["lifecycle"] == "active"
        };
        let held = rows.edges.values().filter(into);
        held.map(|edge| rows.nodes[edge["from_id"].as_str().expect("an id")]["title"].clone())
            .collect()
    };

    lies(inbox);
    assert!(laptop.tie(To::Entry(id(TALK)), Some(RULE)).await.kept);
    lies(E + WALK);
    let filed = edit(filing()).await.expect("an answer");
    assert!(filed.kept, "{filed:?}");
    assert_eq!((laptop.meetings_of(TALK).len(), laptop.left()), (1, 1));
    laptop.sync().await;
    assert_eq!(server.taken.lock().expect("taken").len(), 1, "one change");
    assert_eq!(held_by(), ["harbor-walk"]);

    lies(inbox);
    let back = edit(undo(filed.filed.map(Box::new))).await;
    assert!(back.as_ref().is_ok_and(|back| back.ok), "{back:?}");
    assert_eq!(held_by(), ["inbox"]);
    lies(E + WALK);
    let again = edit(filing()).await.expect("an answer");
    assert!(again.ok, "{again:?}");
    assert_eq!(held_by(), ["harbor-walk"]);
    laptop.pull();
    let [tie] = &laptop.meetings_of(TALK)[..] else {
        panic!("one tie");
    };
    assert!(tie.active && tie.rule.as_deref() == Some(RULE));
    assert_eq!(*server.conflicts.lock().expect("conflicts"), 0);
}

/// The same thing tied on both devices is one relation, and a recording that no
/// node stood for gets one node, whichever device was slower.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn one_recording_tied_on_two_devices_has_one_node() {
    let server = Server::new();
    let laptop = Device::new(&server, "dev1", LinkState::Offline);
    let desk = Device::new(&server, "dev2", LinkState::Offline);
    for device in [&laptop, &desk] {
        let answer = device.tie(To::Entry(id(TALK)), Some(RULE)).await;
        assert!(answer.kept, "{answer:?}");
        assert_eq!(
            device.meetings_of(TALK).len(),
            1,
            "before it has a node there"
        );
    }
    desk.sync().await;
    laptop.sync().await;
    assert_eq!(
        *server.taken.lock().expect("taken"),
        [5],
        "nothing was left of the other"
    );
    for device in [&laptop, &desk] {
        let [tie] = &device.meetings_of(TALK)[..] else {
            panic!("one tie");
        };
        assert_eq!(tie.stand_title, "Planning");
        assert_eq!(tie.rule.as_deref(), Some(RULE));
        assert_eq!(tie.edge, relation_id(&tie.stand, &tie.node, Some(RULE)));
        assert_eq!(device.left(), 0);
    }
    let rows = server.rows.lock().expect("the rows");
    let named = |node: &&Image| {
        node["properties"]["okf:directory"] == json!(format!("files:{DB}/{}", id(TALK)))
    };
    assert_eq!(rows.nodes.values().filter(named).count(), 1);
}

/// While the other device made the recording's node, this one's tie goes to that.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_tie_goes_to_the_node_the_recording_has_by_then() {
    let server = Server::new();
    let laptop = Device::new(&server, "dev1", LinkState::Offline);
    let desk = Device::new(&server, "dev2", LinkState::Connected);
    let answer = laptop.tie(To::Entry(id(TALK)), None).await;
    assert!(answer.kept, "{answer:?}");
    let other = Stand {
        id: id(901),
        title: "Standup".to_owned(),
        ..planning()
    };
    let tie = Tie {
        stand: other,
        to: To::Entry(id(TALK)),
        rule: None,
    };
    let answer = desk
        .facade
        .decided(&Device::target(), Asked::Tie(tie))
        .await;
    assert!(answer.expect("an answer").ok);
    laptop.sync().await;
    let mut meetings: Vec<String> = laptop
        .meetings_of(TALK)
        .into_iter()
        .map(|one| one.stand_title)
        .collect();
    meetings.sort();
    assert_eq!(meetings, ["Planning", "Standup"]);
}

/// A note made offline, whose text links to the walk, connected by hand and tied. By
/// then the same file has a node on the server, made of the same text: its link is
/// there once, and every connection the person made is there too.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_link_of_the_text_is_there_once_when_its_tie_is_planned_again() {
    let server = Server::new();
    let laptop = Device::new(&server, "dev1", LinkState::Offline);
    let desk = Device::new(&server, "dev2", LinkState::Connected);
    let add = || GraphEditVm::AddEntry {
        entry_id: id(NOTE),
        text: Some(format!("link: {WALKED}\n")),
        target: None,
        written: None,
        said: None,
    };
    let made = laptop.edit(add()).await;
    let note = made.created_node.expect("a node");
    for (relation, to) in [("okf:links_to", PAGE), ("okf:related_to", WALK)] {
        let connected = laptop
            .edit(GraphEditVm::Connect {
                node_id: note.clone(),
                relation: relation.to_owned(),
                outgoing: true,
                target: GraphTargetVm::Existing { id: id(to) },
            })
            .await;
        assert!(connected.kept, "{connected:?}");
    }
    assert!(laptop.tie(To::Entry(id(NOTE)), None).await.kept);
    assert_eq!(laptop.left(), 1, "all of it is one change");

    assert!(desk.edit(add()).await.ok);
    laptop.sync().await;
    assert_eq!(*server.conflicts.lock().expect("conflicts"), 1);
    assert_eq!(laptop.left(), 0, "nobody is asked to make it again");
    assert_eq!(laptop.meetings_of(NOTE).len(), 1);
    let rows = server.rows.lock().expect("the rows");
    let node = &rows.refs[&id(NOTE)]["node_id"];
    let mut leads: Vec<(&str, &str)> = rows
        .edges
        .values()
        .filter(|edge| edge["from_id"] == *node && edge["lifecycle"] == "active")
        .map(|edge| {
            let to = &rows.nodes[edge["to_id"].as_str().expect("an id")];
            (
                edge["type"].as_str().expect("a type"),
                to["title"].as_str().expect("a title"),
            )
        })
        .collect();
    leads.sort_unstable();
    assert_eq!(
        leads,
        [
            ("okf:links_to", "Minutes"),
            ("okf:links_to", "harbor-walk"),
            ("okf:related_to", "harbor-walk"),
        ]
    );
}

/// E10-REQ-14: what a person took away the rule does not make again, on no device
/// and however often it is asked; the person may.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_rule_never_makes_what_was_taken_away() {
    let server = Server::new();
    let laptop = Device::new(&server, "dev1", LinkState::Connected);
    let desk = Device::new(&server, "dev2", LinkState::Offline);
    let recording = To::Entry(id(E + WALK));
    assert!(laptop.tie(recording.clone(), Some(RULE)).await.ok);
    laptop.pull();
    let same = laptop.tie(recording.clone(), Some(RULE)).await;
    assert!(
        same.ok && !same.kept && same.sentence == UNCHANGED,
        "{same:?}"
    );

    // It is one change, and there is a way back from it.
    let edge = laptop.meetings_of(E + WALK)[0].edge.clone();
    assert!(laptop.untie(edge.clone()).await.ok);
    assert_eq!(*server.taken.lock().expect("taken"), [3, 1]);
    laptop.pull();
    assert!(!laptop.meetings_of(E + WALK)[0].active);
    for _ in 0..2 {
        let refused = laptop.tie(recording.clone(), Some(RULE)).await;
        assert!(!refused.ok && refused.sentence == TAKEN_AWAY, "{refused:?}");
    }
    // The other device has not heard of it, and its rule says the two belong together.
    assert!(desk.tie(recording.clone(), Some(RULE)).await.kept);
    desk.sync().await;
    assert!(titles(&desk.ties()).is_empty());
    assert_eq!(desk.left(), 0);

    let answer = desk.tie(recording.clone(), None).await;
    assert!(answer.ok, "{answer:?}");
    desk.pull();
    let again = desk.meetings_of(E + WALK);
    let active: Vec<&Tied> = again.iter().filter(|one| one.active).collect();
    assert_eq!(active.len(), 1);
    assert_eq!(active[0].rule, None);
    // Taken away once more and tied once more: the same relation.
    let edge = active[0].edge.clone();
    assert!(desk.untie(edge.clone()).await.ok);
    desk.pull();
    assert!(desk.tie(recording, None).await.ok);
    desk.pull();
    let back = desk.meetings_of(E + WALK);
    assert!(back.iter().any(|one| one.edge == edge && one.active));
}

/// The rule offline on one device, and a person on another who ties the same two: theirs
/// is the tie, and the rule adds none beside it. Nor does it when they took it away.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_rule_adds_nothing_to_what_a_person_said() {
    for takes_away in [false, true] {
        let server = Server::new();
        let laptop = Device::new(&server, "dev1", LinkState::Connected);
        let desk = Device::new(&server, "dev2", LinkState::Offline);
        let recording = To::Entry(id(E + WALK));
        assert!(desk.tie(recording.clone(), Some(RULE)).await.kept);
        assert!(laptop.tie(recording.clone(), None).await.ok);
        laptop.pull();
        let own = laptop.meetings_of(E + WALK)[0].edge.clone();
        if takes_away {
            assert!(laptop.untie(own.clone()).await.ok);
        }
        desk.sync().await;
        let [tie] = &desk.meetings_of(E + WALK)[..] else {
            panic!("one relation");
        };
        assert_eq!(
            (&tie.edge, &tie.rule, tie.active),
            (&own, &None, !takes_away)
        );
        assert_eq!(desk.left(), 0);
        let asked = desk.tie(recording, Some(RULE)).await;
        assert_eq!(
            asked.sentence,
            if takes_away { TAKEN_AWAY } else { UNCHANGED }
        );
    }
}

/// A note that waits with its tie, taken back before it was sent (D-71): nothing is left
/// to send, the meeting's node neither, which was to be made only for it. One that
/// something else is tied to is made.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_meeting_nothing_is_tied_to_any_more_is_not_made() {
    for tied_twice in [false, true] {
        let server = Server::new();
        let laptop = Device::new(&server, "dev1", LinkState::Offline);
        assert!(laptop.tie(To::Entry(id(TALK)), None).await.kept);
        let talk = laptop.meetings_of(TALK)[0].node.clone();
        if tied_twice {
            assert!(laptop.tie(To::Node(id(PAGE)), None).await.kept);
        }
        let asked = Asked::Edit(GraphEditVm::ArchiveNode { node_id: talk });
        let answer = laptop.facade.decided(&Device::target(), asked).await;
        assert!(answer.expect("an answer").ok);
        assert_eq!(
            titles(&laptop.ties()),
            if tied_twice { vec!["Minutes"] } else { vec![] }
        );
        laptop.sync().await;
        let rows = server.rows.lock().expect("the rows");
        assert_eq!(rows.nodes.contains_key(&planning().id), tied_twice);
        assert!(!rows.refs.contains_key(&id(TALK)));
    }
}

/// What the server refuses is told from what this device cannot do now: only the second
/// is worth asking again.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_refusal_says_whose_it_is() {
    let server = Server::new();
    let laptop = Device::new(&server, "dev1", LinkState::Connected);
    let tie = |to: u32| Tie {
        stand: planning(),
        to: To::Node(id(to)),
        rule: Some(RULE.to_owned()),
    };
    let target = Device::target();
    let (answer, by_server) = laptop.facade.tied(&target, tie(899)).await.expect("said");
    assert_eq!((answer.ok, by_server), (false, false), "no such node");
    *server.closed.lock().expect("closed") = true;
    let (answer, by_server) = laptop.facade.tied(&target, tie(PAGE)).await.expect("said");
    assert_eq!((answer.ok, by_server), (false, true), "{answer:?}");
}

/// Nothing is tied to itself, as a meeting that has a node could be found by its title.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_node_is_not_tied_to_itself() {
    let laptop = Device::new(&Server::new(), "dev1", LinkState::Connected);
    assert!(laptop.tie(To::Node(id(PAGE)), None).await.ok);
    laptop.pull();
    let answer = laptop.tie(To::Node(planning().id), None).await;
    assert!(!answer.ok && answer.sentence == ITSELF, "{answer:?}");
}

/// A node that the change itself takes out of the archive is one a tie can go to, when
/// another device made the meeting's node first.
#[test]
fn a_tie_goes_to_a_node_its_own_change_brings_back() {
    struct There(BTreeMap<String, Map<String, Value>>);
    impl Now for There {
        fn node(&self, id: &str) -> Result<Option<Map<String, Value>>, GraphClientError> {
            Ok(self.0.get(id).cloned())
        }
        fn edge(&self, _: &str) -> Result<Option<Map<String, Value>>, GraphClientError> {
            Ok(None)
        }
        fn holder(&self, _: &str) -> Result<Option<String>, GraphClientError> {
            Ok(None)
        }
        fn links(&self, _: &str) -> Result<Vec<Leads>, GraphClientError> {
            Ok(Vec::new())
        }
    }
    let image = |node: &str, lifecycle: &str| {
        let Value::Object(image) = json!({
            "id": node, "kind": "Resource", "properties": {}, "lifecycle": lifecycle,
            "revision": "2", "lifecycle_revision": "2", "merged_into_id": null,
        }) else {
            unreachable!()
        };
        (node.to_owned(), image)
    };
    let (stand, page) = (planning().id, id(PAGE));
    let now = There(BTreeMap::from([
        image(&stand, "active"),
        image(&page, "archived"),
    ]));
    let wake = ChangeOp::UnarchiveNode {
        id: page.clone(),
        expected_revision: "2".to_owned(),
    };
    let ends = (None, Some("2".to_owned()));
    let tie = relation(relation_id(&stand, &page, None), &stand, &page, None, ends);
    let ops = [wake.clone(), stand_node(&planning()), tie];
    let left = again(&ops, &now)
        .expect("asked")
        .expect("something is left");
    assert_eq!(left.len(), 2, "{left:?}");
    assert_eq!(left[0], wake);
    assert!(matches!(&left[1], ChangeOp::CreateEdge { to_id, .. } if *to_id == page));
}

/// Where the node another device made was archived meanwhile, what it links to is asked of
/// nobody: a link of the text is not guessed at, neither doubled nor dropped, and the change
/// is left to its person.
#[test]
fn an_archived_node_is_not_guessed_about() {
    struct There(Image);
    impl Now for There {
        fn node(&self, id: &str) -> Result<Option<Image>, GraphClientError> {
            let lifecycle = [(PAGE, "active"), (902, "archived")]
                .into_iter()
                .find(|(n, _)| self::id(*n) == id);
            Ok(lifecycle.map(|(_, lifecycle)| {
                let mut image = self.0.clone();
                image.insert("id".to_owned(), json!(id));
                image.insert("lifecycle".to_owned(), json!(lifecycle));
                image
            }))
        }
        fn edge(&self, _: &str) -> Result<Option<Image>, GraphClientError> {
            Ok(None)
        }
        fn holder(&self, _: &str) -> Result<Option<String>, GraphClientError> {
            Ok(Some(id(902)))
        }
        fn links(&self, _: &str) -> Result<Vec<Leads>, GraphClientError> {
            panic!("an archived node was asked what it links to")
        }
    }
    let Value::Object(image) = json!({
        "kind": "Resource", "properties": {}, "revision": "2", "lifecycle_revision": "2",
        "merged_into_id": null,
    }) else {
        unreachable!()
    };
    let (stand, note, page) = (planning().id, id(903), id(PAGE));
    let made = crate::annotation::resource_node(&note, DB, &id(NOTE), "After the walk");
    let ends = || (None, Some("2".to_owned()));
    let text = ChangeOp::CreateEdge {
        id: id(904),
        from_id: note.clone(),
        to_id: page,
        edge_type: "okf:links_to".to_owned(),
        properties: Map::new(),
        from_lifecycle_revision: None,
        to_lifecycle_revision: Some("2".to_owned()),
    };
    let tie = relation(
        relation_id(&stand, &note, None),
        &stand,
        &note,
        None,
        ends(),
    );
    let now = There(image);
    let whole = [made.clone(), text, stand_node(&planning()), tie.clone()];
    assert_eq!(again(&whole, &now).expect("asked"), None);
    // Without such a link the node is brought back for the tie, as before.
    let bare = [made, stand_node(&planning()), tie];
    let left = again(&bare, &now)
        .expect("asked")
        .expect("something is left");
    assert!(matches!(&left[0], ChangeOp::UnarchiveNode { id: woken, .. } if *woken == id(902)));
}

/// A second tie of a meeting that waits joins the first: one change makes the node.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ties_made_offline_of_one_meeting_are_one_change() {
    let server = Server::new();
    let laptop = Device::new(&server, "dev1", LinkState::Offline);
    for to in [PAGE, TASK] {
        let answer = laptop.tie(To::Node(id(to)), None).await;
        assert!(answer.kept, "{answer:?}");
    }
    assert_eq!(titles(&laptop.ties()), ["Minutes", "Send it"]);
    let twice = laptop.tie(To::Node(id(PAGE)), None).await;
    assert!(twice.ok && !twice.kept, "{twice:?}");
    laptop.sync().await;
    assert_eq!(*server.taken.lock().expect("taken"), [4]);
    assert_eq!(titles(&laptop.ties()), ["Minutes", "Send it"]);
}

/// The relation of a rule and a person's between the same two are two, and no list
/// of parts reads as another.
#[test]
fn an_id_is_made_of_what_it_is_of() {
    let of = |rule| relation_id(&id(1), &id(2), rule);
    assert_eq!(of(None), of(None));
    assert_ne!(of(None), of(Some(RULE)));
    assert_ne!(of(None), relation_id(&id(2), &id(1), None));
    assert!(crate::protocol::is_ulid(&of(None)));
    assert_ne!(super::derived(&["ab", "c"]), super::derived(&["a", "bc"]));
}
