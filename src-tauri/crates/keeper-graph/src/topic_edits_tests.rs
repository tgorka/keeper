//! The two acts on topics (graph-modules 8.3), through the real dispatcher over
//! a real on-disk replica: what each is in this device's queue, what a server
//! makes of it, and the way back. The fixture is fictional. [`serve`] stands
//! where the server is, as in the tests of the entry edits.

use std::collections::BTreeMap;
use std::sync::Arc;

use keeper_graph_api::GraphEditAnswerVm;
use keeper_ports::{LinkState, Replica, RowOp, Source};
use keeper_replica::SyncularReplica;
use serde_json::{json, Value};
use tempfile::{tempdir, TempDir};

use super::super::{SENDING, TAKEN_BACK};
use super::PLAIN_TAG;
use crate::journey_tests::Recording;
use crate::module::{DomainBinding, GraphConfig, GraphModule};
use crate::protocol::request;
use crate::protocol::scope::{client_scope, receipt_id};
use crate::queue::{Binding, GraphQueue, State};
use crate::river_tests::{id, open, target, upsert, Seed, DB, SERVER};

const ROOT: u32 = 1;
const WIKI: u32 = 2;
const STUDY: u32 = 3;
const LANGUAGES: u32 = 4;
const WORK: u32 = 5;
const GUIDES: u32 = 6;
const PAGE: u32 = 10;
const BOTH: u32 = 11;
const DEEP: u32 = 12;
const PLAIN: u32 = 13;

/// A wiki with the topics `study`, `study/languages` and `work`, and four pages
/// in a folder of it that is no topic, over a root of profile `version`.
fn drive(version: Value) -> Seed {
    let mut s = Seed::new();
    s.node(ROOT, "Collection", "alpha", version);
    let mut collection = |owner, n, title: &str, props| {
        s.member(owner, n, "Collection", title, props, Some("m"));
    };
    let wiki = json!({"keeper:module": "wiki"});
    collection(ROOT, WIKI, "Wiki", wiki);
    collection(WIKI, STUDY, "Study", json!({"keeper:tag": "study"}));
    let languages = json!({"keeper:tag": "study/languages"});
    collection(STUDY, LANGUAGES, "Languages", languages);
    collection(WIKI, WORK, "Work", json!({"keeper:tag": "work"}));
    collection(WIKI, GUIDES, "Guides", json!({}));
    for (n, title) in [
        (PAGE, "Page"),
        (BOTH, "Both"),
        (DEEP, "Deep"),
        (PLAIN, "Plain"),
    ] {
        let props = json!({"okf:status": "stable", "okf:extra": {"date": "2026-12-01"},
            "$locator": {"kind": "internal", "management": "managed",
                "locator": format!("files:{DB}/{}", id(5_000 + n)),
                "selector": null, "version": null, "format": null}});
        s.member(GUIDES, n, "Resource", title, props, Some("m"));
    }
    s.tag(50, "study", &[PAGE]);
    s.tag(51, "ideas", &[PAGE]);
    s.tag(52, "study/courses", &[BOTH]);
    s.tag(53, "study/languages", &[BOTH]);
    s.tag(54, "study/languages/polish", &[DEEP]);
    s
}

struct World {
    dir: TempDir,
    replica: Arc<SyncularReplica>,
    recording: Arc<Recording>,
    d: keeper_runtime::LocalDispatcher,
}

/// The drive of profile version 3, reached by `link` or not.
fn world(link: LinkState) -> World {
    over(link, drive(json!({"okf:profile_version": 3})))
}

fn over(link: LinkState, seed: Seed) -> World {
    let dir = tempdir().expect("dir");
    let replica = open(dir.path());
    replica.mutate(seed.ops).expect("seeded");
    let mut recording = Recording::new(Arc::clone(&replica), link);
    recording.serve = Some(Box::new(serve));
    let recording = Arc::new(recording);
    let config = GraphConfig {
        state: dir.path().to_path_buf(),
        worker: None,
        macos_evidence: false,
        worker_sha256: None,
        ledger: None,
    };
    let binding = DomainBinding {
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
    };
    let module = GraphModule::new(config, vec![binding]);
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
        dir,
        replica,
        recording,
        d,
    }
}

/// What the server says of `sent`, which it took.
fn receipt(sent: &Value) -> RowOp {
    let request_id = sent["request_id"].as_str().expect("an id");
    let scope = client_scope("ana", "dev1");
    let read = request::parse(sent.to_string().as_bytes()).expect("the request");
    let digest = request::digest("graph.apply", &read).expect("a digest");
    upsert(
        "kg_receipts",
        json!({"id": receipt_id("graph.apply", request_id, &scope), "client_scope": scope,
            "descriptor": "graph.apply", "request_id": request_id, "request_digest": digest,
            "outcome": "accepted", "reason": null, "event_id": id(77), "graph_seq": "39",
            "detail": "{}", "recorded_at_ms": 1, "author_actor": "ana", "author_client": "dev1"}),
    )
}

/// The server's part: the operations applied to the rows a sync brings, each
/// node moved one revision by the change, and the receipt that says so.
fn serve(replica: &SyncularReplica, sent: &Value) {
    let stamp = |mut row: Value| {
        for (key, value) in [
            ("graph", DB),
            ("author_actor", "server"),
            ("author_client", "server"),
            ("created_event_id", "e"),
        ] {
            row[key] = json!(value);
        }
        row
    };
    let one = |sql: &str, params: &[Value]| {
        let mut row = replica.query(sql, params).expect("read").pop()?;
        row.retain(|key, _| !key.starts_with('_'));
        Some(row)
    };
    let mut nodes: BTreeMap<String, Value> = BTreeMap::new();
    let mut rows = Vec::new();
    for op in sent["payload"]["ops"].as_array().expect("operations") {
        let name = op["op"].as_str().expect("a name");
        if name == "create_node" {
            let row = json!({"id": op["id"], "kind": op["kind"], "title": op["title"],
                "description": op["description"], "description_source_id": null,
                "properties": op["properties"].to_string(), "lifecycle": "active",
                "merged_into_id": null, "revision": "1", "lifecycle_revision": "1",
                "updated_event_id": "e"});
            rows.push(upsert("kg_nodes", stamp(row)));
            continue;
        }
        if name == "create_edge" {
            let row = json!({"id": op["id"], "from_id": op["from_id"], "to_id": op["to_id"],
                "type": op["type"], "properties": op["properties"].to_string(),
                "lifecycle": "active", "revision": "1", "updated_event_id": "e"});
            rows.push(upsert("kg_edges", stamp(row)));
            continue;
        }
        let node = op.get("node_id").unwrap_or(&op["id"]);
        let key = node.as_str().expect("an id").to_owned();
        let row = nodes.entry(key).or_insert_with(|| {
            let read = one(
                "SELECT * FROM kg_nodes WHERE id = ?1",
                std::slice::from_ref(node),
            );
            let mut row = Value::Object(read.expect("the node"));
            assert_eq!(row["revision"], op["expected_revision"], "{op}");
            let revision: u32 = row["revision"].as_str().expect("n").parse().expect("n");
            row["revision"] = json!((revision + 1).to_string());
            row
        });
        match name {
            "archive_node" => row["lifecycle"] = json!("archived"),
            "add_tag" => {
                let tag = &op["tag"];
                let held = one(
                    "SELECT id FROM kg_tags WHERE text = ?1",
                    std::slice::from_ref(tag),
                );
                let tag_id = held.map_or_else(
                    || {
                        let made = json!({"id": id(700), "text": tag, "label": null,
                            "revision": "1", "updated_event_id": "e"});
                        rows.push(upsert("kg_tags", stamp(made)));
                        json!(id(700))
                    },
                    |held| held["id"].clone(),
                );
                let made = json!({"id": id(701), "node_id": node, "tag_id": tag_id});
                rows.push(upsert("kg_node_tags", stamp(made)));
            }
            "remove_tag" => {
                let sql = "SELECT nt.id FROM kg_node_tags nt JOIN kg_tags t ON t.id = nt.tag_id \
                           WHERE nt.node_id = ?1 AND t.text = ?2";
                let held = one(sql, &[node.clone(), op["tag"].clone()]).expect("the tag");
                rows.push(RowOp::Delete {
                    table: "kg_node_tags".to_owned(),
                    row_id: held["id"].as_str().expect("an id").to_owned(),
                    base_version: None,
                });
            }
            other => panic!("{other} is not served here"),
        }
    }
    rows.extend(nodes.into_values().map(|row| upsert("kg_nodes", row)));
    rows.push(receipt(sent));
    replica.mutate(rows).expect("served");
}

fn new_topic(parent: u32, title: &str) -> Value {
    json!({"kind": "add_topic", "parent": id(parent), "title": title})
}

fn moved(page: u32, from: &str, to: &str) -> Value {
    json!({"kind": "move_topic", "node_id": id(page), "from": from, "to": to})
}

impl World {
    async fn edit(&self, edit: Value) -> GraphEditAnswerVm {
        let input = json!({"target": target(), "edit": edit});
        let answer = self.d.call("graph.edit", input).await.expect("an answer");
        serde_json::from_value(answer).expect("an answer's shape")
    }

    async fn refused(&self, edit: Value) -> String {
        let answer = self.edit(edit).await;
        assert!(!answer.ok && !answer.kept, "{answer:?}");
        answer.sentence
    }

    /// The domain's queue, as the module opens it.
    fn queue(&self) -> GraphQueue {
        let path = crate::ui::queue_file(self.dir.path(), DB);
        let url = keeper_ports::server::ServerUrl::parse(SERVER);
        let url = url.ok().flatten().expect("a server");
        let source = Source {
            database: DB.to_owned(),
            replica: Arc::clone(&self.replica) as Arc<dyn Replica>,
            actor: "ana".to_owned(),
            client: "dev1".to_owned(),
        };
        GraphQueue::open(&path, Binding::of(&url, &source)).expect("the queue")
    }

    /// The operations of every change waiting in the queue, a list a change.
    fn waiting(&self) -> Vec<Vec<Value>> {
        let intents = self.queue().intents().expect("the queue");
        intents
            .into_iter()
            .filter(|intent| intent.state == State::Queued)
            .map(|intent| intent.payload.expect("a payload")["ops"].clone())
            .map(|ops| serde_json::from_value(ops).expect("operations"))
            .collect()
    }

    /// What the inspector says of node `n`'s tags: all, and those on their way
    /// out.
    async fn seen(&self, n: u32) -> (Vec<String>, Vec<String>) {
        let input = json!({"target": target(), "node": id(n)});
        let answer = self.d.call("graph.view_node", input).await.expect("a node");
        let node: keeper_graph_api::GraphViewNodeVm = serde_json::from_value(answer).expect("one");
        (node.tags, node.tags_removing)
    }

    /// Node `n` as its row has it, but for what every change of it moves.
    fn node(&self, n: u32) -> Value {
        let sql = "SELECT kind, title, description, properties, lifecycle FROM kg_nodes \
                   WHERE id = ?1";
        let rows = self.replica.query(sql, &[json!(id(n))]).expect("read");
        json!(rows)
    }

    fn tags(&self, n: u32) -> Vec<String> {
        let sql = "SELECT t.text FROM kg_node_tags nt JOIN kg_tags t ON t.id = nt.tag_id \
                   WHERE nt.node_id = ?1 ORDER BY t.text";
        let rows = self.replica.query(sql, &[json!(id(n))]).expect("read");
        let text = |row: &serde_json::Map<String, Value>| row["text"].as_str().map(str::to_owned);
        rows.iter().filter_map(text).collect()
    }

    /// Every edge of the graph.
    fn edges(&self) -> Value {
        let sql = "SELECT id, from_id, to_id, type, properties, lifecycle, revision \
                   FROM kg_edges ORDER BY id";
        json!(self.replica.query(sql, &[]).expect("read"))
    }

    /// The titles `graph.find` lists in collection `n`, and the path of the
    /// first of them that is `title`.
    async fn lists(&self, n: u32) -> Vec<String> {
        let input = json!({"target": target(), "collection": id(n)});
        let answer = self.d.call("graph.find", input).await.expect("an answer");
        let page: keeper_graph_api::GraphFindVm = serde_json::from_value(answer).expect("a page");
        let hits = page.groups.into_iter().flat_map(|group| group.hits);
        hits.map(|hit| hit.node.title).collect()
    }

    /// Which commands were sent: never one of a file.
    fn sent(&self) -> Vec<String> {
        let sent = self.recording.commands().into_iter();
        sent.map(|(name, _)| name).collect()
    }
}

// ── E08-REQ-07: a new topic ────────────────────────────────────────────

/// One change set: a node with its tag, sentence and number, and the one edge
/// that holds it.
#[tokio::test(flavor = "current_thread")]
async fn a_new_topic_is_one_change() {
    let w = world(LinkState::Offline);
    let mut edit = new_topic(STUDY, " Dead Languages ");
    edit["description"] = json!(" What nobody speaks. ");
    edit["priority"] = json!(20);
    let answer = w.edit(edit).await;
    assert!(answer.ok && answer.kept, "{answer:?}");
    let made = answer.created_node.expect("a node");
    let all = w.waiting();
    let [ops] = all.as_slice() else {
        panic!("one change: {all:?}");
    };
    let [node, edge] = ops.as_slice() else {
        panic!("a node and an edge: {ops:?}");
    };
    assert_eq!(
        *node,
        json!({"op": "create_node", "id": made, "kind": "Collection",
               "title": "Dead Languages", "description": "What nobody speaks.",
               "properties": {"keeper:tag": "study/dead-languages", "keeper:priority": 20}})
    );
    assert_eq!(edge["op"], "create_edge");
    assert_eq!(
        (&edge["from_id"], &edge["to_id"], &edge["type"]),
        (&json!(id(STUDY)), &json!(made), &json!("contains"))
    );
}

/// In the wiki it is of one level, without a sentence or a number when none is
/// given, and with the tag that was typed rather than its name's.
#[tokio::test(flavor = "current_thread")]
async fn a_topic_of_the_wiki_has_the_tag_typed_for_it() {
    let w = world(LinkState::Offline);
    let mut edit = new_topic(WIKI, "AI/ML");
    edit["tag"] = json!("#Machines");
    assert!(w.edit(edit.clone()).await.kept);
    let node = w.waiting()[0][0].clone();
    assert_eq!(node["title"], "AI/ML");
    assert_eq!(node["description"], Value::Null);
    assert_eq!(node["properties"], json!({"keeper:tag": "machines"}));
    // One that waits here is a topic already.
    assert_eq!(
        w.refused(edit).await,
        "“AI/ML” has the tag “machines” already."
    );
}

/// Once the server has it, a page can go to it, and is in it.
#[tokio::test(flavor = "current_thread")]
async fn a_topic_made_takes_a_page() {
    let w = world(LinkState::Connected);
    let answer = w.edit(new_topic(WIKI, "Life")).await;
    assert_eq!((answer.ok, answer.sentence.as_str()), (true, "Saved."));
    assert!(w.lists(WIKI).await.contains(&"Life".to_owned()));
    assert!(w.edit(moved(PAGE, "study", "life")).await.ok);
    assert_eq!(w.tags(PAGE), ["ideas", "life"]);
    assert_eq!(w.sent(), ["graph.apply", "graph.apply"]);
}

/// A tag that a topic of the drive has is refused, by that topic's name.
#[tokio::test(flavor = "current_thread")]
async fn a_tag_of_another_topic_is_refused_by_its_name() {
    let w = world(LinkState::Offline);
    assert_eq!(
        w.refused(new_topic(STUDY, "languages ")).await,
        "“Languages” has the tag “study/languages” already."
    );
    assert_eq!(
        w.refused(new_topic(WIKI, "STUDY")).await,
        "“Study” has the tag “study” already."
    );
}

/// What makes no topic: a place that is none, a tag of another place, no name,
/// a name with no letter, a number past 99.
#[tokio::test(flavor = "current_thread")]
async fn what_makes_no_topic_is_refused() {
    let w = world(LinkState::Offline);
    let with = |parent, title, key: &str, value| {
        let mut edit = new_topic(parent, title);
        edit[key] = value;
        edit
    };
    for (edit, said) in [
        (
            new_topic(GUIDES, "Life"),
            "A topic is made in the wiki or in another topic.",
        ),
        (
            new_topic(PAGE, "Life"),
            "A topic is made in the wiki or in another topic.",
        ),
        (new_topic(WIKI, "  "), "A topic needs a name."),
        (
            new_topic(WIKI, "—"),
            "Not a tag: it needs a letter or a digit.",
        ),
        (
            new_topic(WIKI, "life/health"),
            "The tag of a topic in “Wiki” is one level.",
        ),
        (
            with(STUDY, "Life", "tag", json!("work/life")),
            "The tag of a topic in “Study” is one level below “study”.",
        ),
        (
            with(STUDY, "Life", "tag", json!("life")),
            "The tag of a topic in “Study” is one level below “study”.",
        ),
        (
            with(WIKI, "Life", "priority", json!(100)),
            "A priority is a number from 0 to 99.",
        ),
    ] {
        assert_eq!(w.refused(edit.clone()).await, said, "{edit}");
    }
    assert!(!crate::ui::queue_file(w.dir.path(), DB).exists() || w.waiting().is_empty());
}

// ── E08-REQ-08: depth ──────────────────────────────────────────────────

/// A third level is a plain tag: under a topic of two, and by a name or a tag
/// that would make one.
#[tokio::test(flavor = "current_thread")]
async fn a_third_level_is_a_plain_tag() {
    let w = world(LinkState::Offline);
    assert_eq!(w.refused(new_topic(LANGUAGES, "Polish")).await, PLAIN_TAG);
    let named = new_topic(STUDY, "Languages/Polish");
    assert_eq!(w.refused(named).await, PLAIN_TAG);
    let mut typed = new_topic(STUDY, "Polish");
    typed["tag"] = json!("study/languages/polish");
    assert_eq!(w.refused(typed).await, PLAIN_TAG);
    assert!(PLAIN_TAG.contains("plain tag"));
}

// ── E08-REQ-09, E08-REQ-10: a page moved ───────────────────────────────

/// One change replaces the tag, the same edit the other way round takes it
/// back, and neither touches another property, an edge, the file the page
/// stands for or the folder it lies in.
#[tokio::test(flavor = "current_thread")]
async fn a_page_moves_by_its_tag_alone_and_back() {
    let w = world(LinkState::Connected);
    let (node, edges) = (w.node(PAGE), w.edges());
    let answer = w.edit(moved(PAGE, "study", "work")).await;
    assert_eq!((answer.ok, answer.sentence.as_str()), (true, "Saved."));
    assert_eq!(w.tags(PAGE), ["ideas", "work"]);
    assert!(!w.lists(STUDY).await.contains(&"Page".to_owned()));
    assert!(w.lists(WORK).await.contains(&"Page".to_owned()));
    assert!(w.lists(GUIDES).await.contains(&"Page".to_owned()));
    assert_eq!((w.node(PAGE), w.edges()), (node.clone(), edges.clone()));

    assert!(w.edit(moved(PAGE, "work", "study")).await.ok);
    assert_eq!(w.tags(PAGE), ["ideas", "study"]);
    assert!(w.lists(STUDY).await.contains(&"Page".to_owned()));
    assert_eq!((w.node(PAGE), w.edges()), (node, edges));
    // Two changes of the graph, and nothing asked of the drive.
    let sent = w.recording.commands();
    assert_eq!(w.sent(), ["graph.apply", "graph.apply"]);
    let ops = |n: usize| {
        let ops = sent[n].1["payload"]["ops"].as_array().expect("operations");
        let of = |op: &Value| format!("{} {}", op["op"], op["tag"]).replace('"', "");
        ops.iter().map(of).collect::<Vec<_>>()
    };
    assert_eq!(ops(0), ["remove_tag study", "add_tag work"]);
    assert_eq!(ops(1), ["remove_tag work", "add_tag study"]);
}

/// Offline the way back leaves nothing to send, and an edit of the page that
/// waits beside the move stays.
#[tokio::test(flavor = "current_thread")]
async fn a_move_undone_offline_leaves_nothing_to_send() {
    let w = world(LinkState::Offline);
    assert!(w.edit(moved(PAGE, "study", "work")).await.kept);
    assert_eq!(w.waiting()[0].len(), 2);
    let back = w.edit(moved(PAGE, "work", "study")).await;
    assert_eq!(
        (back.ok, back.kept, back.sentence.as_str()),
        (true, false, TAKEN_BACK)
    );
    assert!(w.waiting().is_empty(), "{:?}", w.waiting());

    let rename = json!({"kind": "set_title", "node_id": id(PAGE), "title": "Renamed"});
    assert!(w.edit(rename).await.kept);
    assert!(w.edit(moved(PAGE, "study", "work")).await.kept);
    assert!(w.edit(moved(PAGE, "work", "study")).await.kept);
    let all = w.waiting();
    assert_eq!((all.len(), all[0].len()), (1, 1), "{all:?}");
    assert_eq!(all[0][0]["set"], json!({"title": "Renamed"}));
    // On, instead of back: one change still, from the first topic to the last.
    assert!(w.edit(moved(PAGE, "study", "work")).await.kept);
    let on = w.edit(moved(PAGE, "work", "study/languages")).await;
    assert!(on.kept, "{on:?}");
    let all = w.waiting();
    let tags = all[0].iter().filter_map(|op| op["tag"].as_str());
    assert_eq!(tags.collect::<Vec<_>>(), ["study", "study/languages"]);
}

/// While the move waits here the page says which tag is on its way out; while it
/// is being sent, no other move is planned from what is not known yet.
#[tokio::test(flavor = "current_thread")]
async fn a_move_on_its_way_is_told_and_waited_for() {
    let w = world(LinkState::Offline);
    let answer = w.edit(moved(PAGE, "study", "work")).await;
    let (tags, removing) = w.seen(PAGE).await;
    assert_eq!(tags, ["ideas", "study", "work"]);
    assert_eq!(removing, ["study"]);
    let request = answer.request_id.expect("a request");
    let mut queue = w.queue();
    queue
        .mark(&request, State::Queued, State::Submitting, Some("sent"), 11)
        .expect("sent");
    assert_eq!(w.refused(moved(PAGE, "work", "study")).await, SENDING);
}

/// A page is in a topic by a tag below its own as well: that one goes, and the
/// way back gives it again, though no topic defines it. Where two do, the
/// person says which; the other keeps its topic.
#[tokio::test(flavor = "current_thread")]
async fn the_tag_that_placed_the_page_goes_and_no_other() {
    let w = world(LinkState::Connected);
    assert!(w.edit(moved(DEEP, "study/languages", "work")).await.ok);
    assert_eq!(w.tags(DEEP), ["work"]);
    let back = moved(DEEP, "work", "study/languages/polish");
    assert!(w.edit(back).await.ok);
    assert_eq!(w.tags(DEEP), ["study/languages/polish"]);
    assert_eq!(
        w.refused(moved(BOTH, "study", "work")).await,
        "It is in that topic by “study/courses” and by “study/languages”: say which one goes."
    );
    assert!(w.edit(moved(BOTH, "study/courses", "work")).await.ok);
    assert_eq!(w.tags(BOTH), ["study/languages", "work"]);
    assert!(w.lists(LANGUAGES).await.contains(&"Both".to_owned()));
}

/// What is no move: from a topic the page is not in, to one it is in already,
/// and to a tag that is no topic's.
#[tokio::test(flavor = "current_thread")]
async fn what_is_no_move_is_refused() {
    let w = world(LinkState::Offline);
    for (edit, said) in [
        (moved(PLAIN, "study", "work"), "It has no tag “study”."),
        // `study` holds no `studying`, nor the other way round.
        (moved(PAGE, "stud", "work"), "It has no tag “stud”."),
        (
            moved(PAGE, "study", "ideas"),
            "It has the tag “ideas” already.",
        ),
        (
            moved(PAGE, "study", "Study"),
            "It has the tag “study” already.",
        ),
        (
            moved(PAGE, "study", "workshop"),
            "No topic of this drive has the tag “workshop”.",
        ),
        (
            moved(PAGE, "study", "—"),
            "Not a tag: it needs a letter or a digit.",
        ),
    ] {
        assert_eq!(w.refused(edit.clone()).await, said, "{edit}");
    }
}

// ── the way back from a new topic ──────────────────────────────────────

/// A topic just made is taken back by one edit: archived where the server has
/// it, and never sent where it still waits, with the edge that held it.
#[tokio::test(flavor = "current_thread")]
async fn a_new_topic_is_taken_back() {
    let w = world(LinkState::Connected);
    let answer = w.edit(new_topic(WIKI, "Life")).await;
    let made = answer.created_node.expect("a node");
    let gone = json!({"kind": "archive_node", "node_id": made});
    assert!(w.edit(gone).await.ok);
    assert!(!w.lists(WIKI).await.contains(&"Life".to_owned()));
    // Its tag is free again.
    assert!(w.edit(new_topic(WIKI, "Life")).await.ok);

    let w = world(LinkState::Offline);
    let answer = w.edit(new_topic(WIKI, "Life")).await;
    let made = answer.created_node.expect("a node");
    let gone = json!({"kind": "archive_node", "node_id": made});
    // Not while a topic made inside it waits too: that one would be left nowhere.
    let inside = json!({"kind": "add_topic", "parent": made, "title": "Health"});
    let inside = w.edit(inside).await.created_node.expect("a node");
    assert!(w.refused(gone.clone()).await.contains("still waiting"));
    let inside = json!({"kind": "archive_node", "node_id": inside});
    assert!(w.edit(inside).await.kept);
    let back = w.edit(gone).await;
    assert_eq!((back.ok, back.sentence.as_str()), (true, TAKEN_BACK));
    assert!(w.waiting().is_empty(), "{:?}", w.waiting());
}

// ── E08-REQ-11: an older profile ───────────────────────────────────────

/// Both acts are refused with the version there is, and with none.
#[tokio::test(flavor = "current_thread")]
async fn an_older_profile_has_no_topic_acts() {
    for (version, has) in [
        (json!({"okf:profile_version": 2}), "version 2"),
        (json!({}), "none"),
    ] {
        let w = over(LinkState::Offline, drive(version));
        let said =
            format!("Topics need version 3 of the graph's profile, and this drive has {has}.");
        assert_eq!(w.refused(new_topic(WIKI, "Life")).await, said);
        assert_eq!(w.refused(moved(PAGE, "study", "work")).await, said);
    }
}
