//! D-59, D-64: ways in which a marked node could come to stand over bytes its
//! person did not write in keeper, each tried, against a server ([`Hq`]) that
//! holds a graph and a manifest of its own: a device may be behind it, cut off
//! from it in the middle, or started again.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use keeper_ports::written::{MarkStays, WrittenMarks};
use keeper_ports::{LinkState, Replica, ReplicaError, RowOp, Source};
use keeper_replica::SyncularReplica;
use serde_json::{json, Map, Value};

use super::NodeMarks;
use crate::journey_tests::Recording;
use crate::protocol::okf::{admits_mark, Sender};
use crate::river_tests::{id, obj, target, upsert, DB, SERVER};
use crate::ui::content_of;
use crate::ui::entry_edits::tests::{
    begun, composed, holds_item, kinds, ops, receipt, window, World, E,
};
use crate::ui::ties::{Stand, Tie, To};

const ITEM: u32 = E + 200;
const BEGUN: &str = "# Idea\n\n";
const OTHER: &str = "from elsewhere";

/// What the server does with the next command it hears.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Line {
    Holds,
    /// The command is done, and nobody hears of it.
    CutAfter,
    /// Every command is refused.
    Refuses,
    /// The server answers every question with an error of its own.
    Stumbles,
    /// The graph is not shown to this person.
    Hidden,
}

type Image = Map<String, Value>;

struct Held {
    nodes: BTreeMap<String, Image>,
    /// By entry: what it holds, and its revision.
    files: BTreeMap<String, (String, u32)>,
    receipts: Vec<Image>,
    line: Line,
    /// Another device's save, done just before the server hears a command.
    meanwhile: Option<&'static str>,
}

/// keeper-hq as far as a mark goes: its graph, its files, and its rule.
pub(crate) struct Hq(Mutex<Held>);

fn revision(image: &Image) -> u32 {
    image["revision"]
        .as_str()
        .expect("decimal")
        .parse()
        .expect("a number")
}

impl Hq {
    fn new() -> Arc<Self> {
        Arc::new(Self(Mutex::new(Held {
            nodes: BTreeMap::new(),
            files: BTreeMap::from([(id(ITEM), (BEGUN.to_owned(), 1))]),
            receipts: Vec::new(),
            line: Line::Holds,
            meanwhile: None,
        })))
    }

    fn line(&self, line: Line) {
        self.0.lock().expect("held").line = line;
    }

    /// Another device puts `text` into the item, without a word to anybody.
    fn saved_elsewhere(&self, text: &str) {
        let mut held = self.0.lock().expect("held");
        let file = held.files.get_mut(&id(ITEM)).expect("the item");
        *file = (text.to_owned(), file.1 + 1);
    }

    /// The row of the item a sync brings.
    fn item(&self) -> RowOp {
        let held = self.0.lock().expect("held");
        let (text, revision) = &held.files[&id(ITEM)];
        holds_item(text, *revision)
    }

    /// The marked nodes the server holds.
    fn marked(&self) -> Vec<String> {
        let held = self.0.lock().expect("held");
        let marked = held.nodes.values().filter(|node| super::marked_image(node));
        marked
            .map(|node| node["id"].as_str().expect("an id").to_owned())
            .collect()
    }

    fn nodes(&self) -> usize {
        self.0.lock().expect("held").nodes.len()
    }

    /// A marked node of the item made by another device.
    fn made_elsewhere(&self, n: u32, lifecycle: &str) -> Image {
        let image = obj(json!({
            "id": id(n), "kind": "Resource", "title": "Idea", "description": null,
            "description_source_id": null, "lifecycle": lifecycle, "merged_into_id": null,
            "revision": "4", "lifecycle_revision": "2",
            "properties": {"keeper:written": true, "$locator": {"kind": "internal",
                "management": "managed", "locator": format!("files:{DB}/{}", id(ITEM)),
                "selector": null, "version": null, "format": null}},
        }));
        self.0
            .lock()
            .expect("held")
            .nodes
            .insert(id(n), image.clone());
        image
    }

    pub(crate) fn query(
        &self,
        operation: &str,
        params: &Value,
    ) -> Result<Vec<Image>, ReplicaError> {
        let held = self.0.lock().expect("held");
        let error = |code: &str| {
            Err(ReplicaError::Remote {
                code: code.into(),
                message: operation.to_owned(),
                retryable: false,
            })
        };
        match held.line {
            Line::Stumbles => return error("http_502"),
            Line::Hidden => return error("forbidden"),
            _ => {}
        }
        Ok(match operation {
            "graph.get_node" => {
                let node = held.nodes.get(params["id"].as_str().expect("an id"));
                node.cloned()
                    .map(|mut node| {
                        node.insert("tags".into(), json!([]));
                        node
                    })
                    .into_iter()
                    .collect()
            }
            "graph.outcome" => held.receipts.clone(),
            // This server keeps no relation.
            "graph.get_edge" => Vec::new(),
            "files.resolve" => {
                let entry = id(ITEM);
                let (_, revision) = &held.files[&entry];
                vec![obj(json!({"status": "resolved", "entry_id": entry,
                    "revision": revision.to_string(), "drive_key": format!("{DB}/main"),
                    "path": "inbox/new/Idea.md"}))]
            }
            "files.resource_of" => {
                let named = |node: &&Image| {
                    crate::protocol::file_ref::named(node)
                        .is_some_and(|t| Some(t.entry_id.as_str()) == params["entry_id"].as_str())
                };
                let mut nodes: Vec<&Image> = held.nodes.values().filter(named).collect();
                nodes.sort_by_key(|node| node["lifecycle"] != "active");
                vec![obj(match nodes.first() {
                    Some(node) => json!({"status": "found", "node_id": node["id"]}),
                    None => json!({"status": "none", "node_id": null}),
                })]
            }
            _ => {
                return Err(ReplicaError::Unheard {
                    code: "offline".into(),
                    message: operation.to_owned(),
                    retryable: true,
                })
            }
        })
    }

    /// `sent` done, by the rule for the mark, and its receipt and rows brought
    /// to `replica` as a sync does.
    pub(crate) fn command(
        &self,
        replica: &SyncularReplica,
        _: &str,
        sent: &Value,
    ) -> Result<(), ReplicaError> {
        let mut held = self.0.lock().expect("held");
        if let Some(text) = held.meanwhile.take() {
            let file = held.files.get_mut(&id(ITEM)).expect("the item");
            *file = (text.to_owned(), file.1 + 1);
        }
        let all = sent["payload"]["ops"]
            .as_array()
            .expect("operations")
            .clone();
        let sender = Sender {
            origin_class: "human".into(),
            basis: "direct".into(),
            actor_id: "ana".into(),
            domain_kind: "personal".into(),
            domain_person: Some("ana".into()),
        };
        let mut nodes = held.nodes.clone();
        let mut outcome = ("accepted", Value::Null);
        for op in &all {
            let at = op["id"].as_str().unwrap_or_default().to_owned();
            let before = nodes.get(&at).cloned();
            let after = match op["op"].as_str().expect("a name") {
                "create_node" if before.is_some() => {
                    outcome = ("conflict", Value::Null);
                    continue;
                }
                "create_node" => obj(json!({
                    "id": at, "kind": op["kind"], "title": op["title"],
                    "description": null, "description_source_id": null,
                    "properties": op["properties"], "lifecycle": "active",
                    "merged_into_id": null, "revision": "1", "lifecycle_revision": "1",
                })),
                "update_node" => {
                    let mut node = before.clone().expect("a node");
                    if op["expected_revision"] != node["revision"] {
                        outcome = ("conflict", Value::Null);
                    }
                    let next = revision(&node) + 1;
                    node.insert("revision".into(), json!(next.to_string()));
                    let held = node["properties"].as_object_mut().expect("properties");
                    if let Value::Object(set) = &op["set_properties"] {
                        held.extend(set.clone());
                    }
                    for key in op["remove_properties"].as_array().into_iter().flatten() {
                        held.remove(key.as_str().expect("a key"));
                    }
                    node
                }
                _ => continue,
            };
            if !admits_mark(before.as_ref(), &after, &sender) {
                outcome = ("rejected", json!("forbidden"));
            }
            nodes.insert(at, after);
        }
        if held.line == Line::Refuses {
            outcome = ("rejected", json!("forbidden"));
        }
        let answer = receipt(sent, outcome.0, outcome.1);
        let RowOp::Upsert { values, .. } = &answer else {
            panic!("a receipt is a row");
        };
        let values = values.clone();
        held.receipts.push(values);
        if outcome.0 == "accepted" {
            held.nodes = nodes;
        }
        if held.line == Line::CutAfter {
            held.line = Line::Holds;
            return Err(ReplicaError::Unheard {
                code: "closed".into(),
                message: "the line broke".into(),
                retryable: true,
            });
        }
        replica.mutate(vec![answer]).expect("a receipt");
        Ok(())
    }
}

/// What a sync brings of node `image`.
fn row(image: &Image) -> RowOp {
    let mut values = image.clone();
    values.insert("properties".into(), json!(image["properties"].to_string()));
    values.extend(obj(json!({
        "graph": DB, "author_actor": "server", "author_client": "server",
        "created_event_id": "e", "updated_event_id": "e",
    })));
    upsert("kg_nodes", Value::Object(values))
}

/// `w` started again over the same disk, on a line of `link` to `hq`.
fn again(w: World, hq: &Arc<Hq>, link: LinkState) -> World {
    let World { dir, replica, .. } = w;
    let mut recording = Recording::new(Arc::clone(&replica), link);
    recording.hq = Some(Arc::clone(hq));
    recording.graphs = vec![DB.to_owned()];
    recording.directories = vec![DB.to_owned()];
    composed(dir, replica, recording, kinds("personal"))
}

/// keeper's window with a server it reaches when `link` says so.
fn linked(hq: &Arc<Hq>, link: LinkState) -> World {
    again(window("personal", &["ana"]), hq, link)
}

fn marks(w: &World) -> NodeMarks {
    let source = Source {
        database: DB.to_owned(),
        replica: Arc::clone(&w.recording) as Arc<dyn Replica>,
        actor: "ana".to_owned(),
        client: "dev1".to_owned(),
    };
    NodeMarks::new(w.dir.path().to_path_buf(), SERVER, source)
}

async fn take_away(w: &World) -> Result<(), MarkStays> {
    let marks = marks(w);
    tokio::task::spawn_blocking(move || marks.take_away(&id(ITEM)))
        .await
        .expect("it ends")
}

async fn send(w: &World) {
    let sent = w.d.call("graph.resume", json!({"target": target()})).await;
    sent.expect("a pass");
}

fn go(w: &World, link: LinkState) {
    *w.recording.link.lock().expect("link") = link;
}

/// How many commands went out with a mark set in them.
fn sent_marked(w: &World) -> usize {
    let commands = w.recording.commands();
    let with = commands.iter().filter(|(_, sent)| {
        let all = sent["payload"]["ops"].as_array().expect("operations");
        ops(all, "create_node")
            .iter()
            .any(|op| op["properties"]["keeper:written"] == true)
    });
    with.count()
}

/// The plain way: begun, sent, seen over its own bytes, marked.
#[tokio::test(flavor = "multi_thread")]
async fn a_note_begun_here_arrives_marked() {
    let hq = Hq::new();
    let w = linked(&hq, LinkState::Connected);
    let answer = w.edit(begun(ITEM)).await;
    assert!(answer.ok, "{answer:?}");
    assert_eq!(hq.marked(), [answer.created_node.expect("a node")]);
    assert_eq!(w.recording.commands().len(), 1);
}

/// E04-REQ-22: from a live node, an archived one, one of another device this
/// one never heard of, and all of them at once.
#[tokio::test(flavor = "multi_thread")]
async fn the_mark_goes_from_every_node_of_the_file() {
    for (lifecycle, known) in [("active", true), ("archived", true), ("active", false)] {
        let hq = Hq::new();
        let w = linked(&hq, LinkState::Connected);
        let node = hq.made_elsewhere(900, lifecycle);
        if known {
            w.replica.mutate(vec![row(&node)]).expect("synced");
        }
        assert_eq!(take_away(&w).await, Ok(()), "{lifecycle} {known}");
        assert!(hq.marked().is_empty(), "{lifecycle} {known}");
        // Nothing left to take, though this device's rows are behind.
        let sent = w.recording.commands().len();
        assert_eq!(take_away(&w).await, Ok(()));
        assert_eq!(w.recording.commands().len(), sent);
    }
    let hq = Hq::new();
    let w = linked(&hq, LinkState::Connected);
    for (n, lifecycle) in [(900, "active"), (901, "archived"), (902, "archived")] {
        let node = hq.made_elsewhere(n, lifecycle);
        w.replica.mutate(vec![row(&node)]).expect("synced");
    }
    assert_eq!(take_away(&w).await, Ok(()));
    assert!(hq.marked().is_empty());
}

/// Where a mark may still stand, the answer is never that it is gone.
#[tokio::test(flavor = "multi_thread")]
async fn a_mark_that_may_stand_is_never_said_to_be_gone() {
    let hq = Hq::new();
    let w = linked(&hq, LinkState::Offline);
    assert_eq!(
        take_away(&w).await,
        Err(MarkStays::Waiting),
        "nobody to ask"
    );
    let node = hq.made_elsewhere(900, "active");
    w.replica.mutate(vec![row(&node)]).expect("synced");
    go(&w, LinkState::Connected);
    hq.line(Line::Refuses);
    assert!(matches!(take_away(&w).await, Err(MarkStays::Refused(_))));
    // Taken away, and nobody heard: asked again, it is seen to be gone.
    hq.line(Line::CutAfter);
    let first = take_away(&w).await;
    assert!(
        matches!(first, Ok(()) | Err(MarkStays::Waiting)),
        "{first:?}"
    );
    assert_eq!(take_away(&w).await, Ok(()));
    assert!(hq.marked().is_empty());
}

/// A server that stumbles has not refused: the bytes wait, and are not lost.
#[tokio::test(flavor = "multi_thread")]
async fn a_servers_own_error_is_asked_again() {
    let hq = Hq::new();
    let w = linked(&hq, LinkState::Connected);
    hq.made_elsewhere(900, "active");
    hq.line(Line::Stumbles);
    assert_eq!(take_away(&w).await, Err(MarkStays::Waiting));
    hq.line(Line::Holds);
    assert_eq!(take_away(&w).await, Ok(()));
    assert!(hq.marked().is_empty());
}

/// Rows of the graph that are here in part prove nothing: without the grant
/// of the whole, a missing definition is asked about. Only somebody the graph
/// is not shown to goes on without an answer.
#[tokio::test(flavor = "multi_thread")]
async fn a_graph_that_is_not_here_whole_is_asked_about() {
    let hq = Hq::new();
    let mut w = window("personal", &["ana"]);
    let gone = |n: u32| RowOp::Delete {
        table: "kg_nodes".into(),
        row_id: id(n),
        base_version: None,
    };
    w.replica.mutate(vec![gone(32)]).expect("not pulled yet");
    let mut recording = Recording::new(Arc::clone(&w.replica), LinkState::Connected);
    recording.hq = Some(Arc::clone(&hq));
    w.recording = Arc::new(recording);
    hq.made_elsewhere(900, "active");
    hq.line(Line::Stumbles);
    assert_eq!(take_away(&w).await, Err(MarkStays::Waiting));
    hq.line(Line::Hidden);
    assert_eq!(take_away(&w).await, Ok(()));
    hq.line(Line::Holds);
    assert_eq!(take_away(&w).await, Ok(()));
    assert!(hq.marked().is_empty());
}

/// A domain that does not declare the name can hold no mark: nothing is asked.
#[tokio::test(flavor = "multi_thread")]
async fn a_domain_without_the_name_costs_no_question() {
    let hq = Hq::new();
    let w = linked(&hq, LinkState::Offline);
    let gone = RowOp::Delete {
        table: "kg_nodes".into(),
        row_id: id(32),
        base_version: None,
    };
    w.replica.mutate(vec![gone]).expect("an older profile");
    assert_eq!(take_away(&w).await, Ok(()));
}

/// E04-REQ-22: one still waiting to be sent loses its mark in the queue,
/// offline and after a restart too; what else it says goes on.
#[tokio::test(flavor = "multi_thread")]
async fn a_waiting_edit_loses_its_mark() {
    let hq = Hq::new();
    let w = linked(&hq, LinkState::Offline);
    assert!(w.edit(begun(ITEM)).await.kept);
    let w = again(w, &hq, LinkState::Offline);
    // Its bytes wait too: the server was not asked yet.
    assert_eq!(take_away(&w).await, Err(MarkStays::Waiting));
    let all = w.waiting().await;
    assert_eq!(
        ops(&all, "create_node")[0]["properties"].get("keeper:written"),
        None
    );
    assert_eq!(ops(&all, "create_edge").len(), 2, "{all:?}");
    go(&w, LinkState::Connected);
    send(&w).await;
    assert_eq!((hq.nodes(), hq.marked().len(), sent_marked(&w)), (1, 0, 0));
}

/// One being sent arrives first, and then loses its mark.
#[tokio::test(flavor = "multi_thread")]
async fn an_edit_on_its_way_arrives_and_loses_its_mark() {
    let hq = Hq::new();
    let w = linked(&hq, LinkState::Offline);
    assert!(w.edit(begun(ITEM)).await.kept);
    go(&w, LinkState::Connected);
    hq.line(Line::CutAfter);
    // The server has it; this device does not know, and keeper ends.
    send(&w).await;
    let w = again(w, &hq, LinkState::Connected);
    assert_eq!(take_away(&w).await, Ok(()));
    assert_eq!((hq.nodes(), hq.marked().len()), (1, 0));
}

/// Another device replaced the file before the edit was sent: the mark never
/// leaves this one. While this device's rows are behind, the edit waits.
#[tokio::test(flavor = "multi_thread")]
async fn a_mark_is_not_sent_over_other_bytes() {
    let hq = Hq::new();
    let w = linked(&hq, LinkState::Offline);
    assert!(w.edit(begun(ITEM)).await.kept);
    hq.saved_elsewhere(OTHER);
    go(&w, LinkState::Connected);
    send(&w).await;
    assert_eq!(hq.nodes(), 0, "nobody can say yet what the file holds");
    w.replica.mutate(vec![hq.item()]).expect("synced");
    send(&w).await;
    assert_eq!((hq.nodes(), hq.marked().len(), sent_marked(&w)), (1, 0, 0));
}

/// The other device was faster than the edit on its way: the node arrives
/// marked over its bytes, and loses the mark at once; also when keeper ends in
/// between, by the next run, with nothing else to send.
#[tokio::test(flavor = "multi_thread")]
async fn a_mark_that_arrived_over_other_bytes_is_taken_back() {
    for ends in [false, true] {
        let hq = Hq::new();
        let w = linked(&hq, LinkState::Offline);
        assert!(w.edit(begun(ITEM)).await.kept);
        go(&w, LinkState::Connected);
        hq.0.lock().expect("held").meanwhile = Some(OTHER);
        send(&w).await;
        assert_eq!(hq.marked().len(), 1, "it is seen when the rows are here");
        w.replica.mutate(vec![hq.item()]).expect("synced");
        let w = if ends {
            again(w, &hq, LinkState::Connected)
        } else {
            w
        };
        let sender = tokio::spawn(w.sender().run());
        for _ in 0..100 {
            if hq.marked().is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        sender.abort();
        assert!(hq.marked().is_empty(), "keeper ended: {ends}");
        assert_eq!(hq.nodes(), 1);
    }
}

/// What the person writes on in the editor before the edit is sent is theirs
/// too; what somebody else wrote and they went on from is not.
#[tokio::test(flavor = "multi_thread")]
async fn the_editors_later_saves_keep_the_mark_on_its_way() {
    for (from, stays) in [(BEGUN, 1), (OTHER, 0)] {
        let hq = Hq::new();
        let w = linked(&hq, LinkState::Offline);
        let made = w.edit(begun(ITEM)).await.created_node.expect("a node");
        let later = "# Idea\n\nand more\n";
        let saved = w
            .edit(json!({"kind": "sync_document", "node_id": made, "before": from, "text": later}))
            .await;
        assert!(saved.ok || saved.sentence.contains("not"), "{saved:?}");
        hq.saved_elsewhere(later);
        w.replica.mutate(vec![hq.item()]).expect("synced");
        go(&w, LinkState::Connected);
        send(&w).await;
        assert_eq!(hq.marked().len(), stays, "from {from:?}");
    }
}

/// A queued mark nobody noted the bytes of, an entry some other program put
/// into the queue's file say, is never sent.
#[tokio::test(flavor = "multi_thread")]
async fn a_queued_mark_without_its_bytes_is_struck() {
    let hq = Hq::new();
    let w = linked(&hq, LinkState::Offline);
    let made = w.edit(begun(ITEM)).await.created_node.expect("a node");
    let queue = marks(&w).queue().expect("a queue").expect("a file");
    queue
        .with_queue(|q| q.forget_written(&made))
        .expect("forgotten");
    go(&w, LinkState::Connected);
    send(&w).await;
    assert_eq!((hq.nodes(), hq.marked().len(), sent_marked(&w)), (1, 0, 0));
}

/// A later edit of the waiting node joins it and keeps its mark, and an
/// earlier queue of version 3 is taken over as it is.
#[tokio::test(flavor = "multi_thread")]
async fn an_edit_that_joins_keeps_the_mark() {
    let hq = Hq::new();
    let w = linked(&hq, LinkState::Offline);
    let made = w.edit(begun(ITEM)).await.created_node.expect("a node");
    let renamed = w
        .edit(json!({"kind": "set_title", "node_id": made, "title": "A plan"}))
        .await;
    assert!(renamed.kept, "{renamed:?}");
    go(&w, LinkState::Connected);
    send(&w).await;
    assert_eq!(hq.marked(), [made]);
    assert_eq!(content_of("abc").len(), "sha256:".len() + 64);
}

/// A marked note taken back before it was sent (D-71) leaves nothing: no node,
/// no mark, and nothing looked at any more.
#[tokio::test(flavor = "multi_thread")]
async fn a_note_taken_back_unsent_is_forgotten() {
    let hq = Hq::new();
    let w = linked(&hq, LinkState::Offline);
    let made = w.edit(begun(ITEM)).await.created_node.expect("a node");
    let gone = w
        .edit(json!({"kind": "archive_node", "node_id": made}))
        .await;
    assert!(gone.ok, "{gone:?}");
    go(&w, LinkState::Connected);
    send(&w).await;
    assert_eq!((hq.nodes(), hq.marked().len(), sent_marked(&w)), (0, 0, 0));
    let queue = marks(&w).queue().expect("a queue").expect("a file");
    let kept = queue.with_queue(|q| q.written()).expect("read");
    assert!(kept.is_empty(), "{kept:?}");
}

// ── ties (D-69) in the same queue ──────────────────────────────────────

const CALENDAR: u32 = 95;

/// The node of a meeting, as whoever ties something to it first makes it.
fn planning() -> Stand {
    Stand {
        id: id(900),
        title: "Planning".to_owned(),
        url: "https://calendar.example/event?eid=planning".to_owned(),
        date: "2026-12-23T10:00:00+01:00".to_owned(),
        module: "calendar".to_owned(),
    }
}

/// Offline, a note begun here and tied to a meeting: the note's node.
async fn begun_for_a_meeting(w: &World) -> String {
    let calendar = obj(json!({
        "id": id(CALENDAR), "kind": "Collection", "title": "calendar", "description": null,
        "description_source_id": null, "lifecycle": "active", "merged_into_id": null,
        "revision": "1", "lifecycle_revision": "1", "properties": {"keeper:module": "calendar"},
    }));
    w.replica.mutate(vec![row(&calendar)]).expect("synced");
    let note = w.edit(begun(ITEM)).await.created_node.expect("a node");
    let tie = Tie {
        stand: planning(),
        to: To::Node(note.clone()),
        rule: None,
    };
    let at = keeper_graph_api::Target {
        server: SERVER.to_owned(),
        domain: DB.to_owned(),
    };
    let facade = w.facade.upgrade().expect("composed");
    let answer = facade.tied(&at, tie).await.expect("an answer").0;
    assert!(answer.kept, "{answer:?}");
    let all = w.waiting().await;
    assert_eq!(ops(&all, "create_node").len(), 2, "one change: {all:?}");
    note
}

/// A tie joins the edit that makes the note, and what the editor wrote stays beside it: the
/// note arrives marked, and not where its file holds something else by then.
#[tokio::test(flavor = "multi_thread")]
async fn a_tie_joined_to_a_marked_note_keeps_the_marks_rules() {
    for saved_elsewhere in [false, true] {
        let hq = Hq::new();
        let w = linked(&hq, LinkState::Offline);
        let note = begun_for_a_meeting(&w).await;
        if saved_elsewhere {
            hq.saved_elsewhere(OTHER);
            w.replica.mutate(vec![hq.item()]).expect("synced");
        }
        go(&w, LinkState::Connected);
        send(&w).await;
        assert_eq!(hq.nodes(), 2, "the note and the meeting");
        let marked = if saved_elsewhere { vec![] } else { vec![note] };
        assert_eq!(hq.marked(), marked);
        assert_eq!(sent_marked(&w), marked.len());
    }
}

/// Another device made the meeting's node first, so what is left of the change is kept
/// anew and goes with the same pass: looked at as any edit is before it is sent. A save
/// that came in between, of which this device's rows know nothing yet, holds it back.
#[tokio::test(flavor = "multi_thread")]
async fn what_is_left_of_a_tie_is_looked_at_before_it_is_sent() {
    for meanwhile in [None, Some(OTHER)] {
        let hq = Hq::new();
        let w = linked(&hq, LinkState::Offline);
        let note = begun_for_a_meeting(&w).await;
        // The server has the meeting, and what else the change ties the two to.
        let made = [note.clone()];
        let ends: BTreeSet<String> = ops(&w.waiting().await, "create_edge")
            .iter()
            .flat_map(|op| [&op["from_id"], &op["to_id"]])
            .map(|id| id.as_str().expect("an id").to_owned())
            .filter(|id| !made.contains(id))
            .collect();
        assert!(ends.contains(&planning().id));
        let known = ends.len();
        {
            let mut held = hq.0.lock().expect("held");
            held.nodes.extend(ends.into_iter().map(|id| {
                let node = json!({
                    "id": id, "kind": "Collection", "title": "there", "description": null,
                    "description_source_id": null, "properties": {}, "lifecycle": "active",
                    "merged_into_id": null, "revision": "1", "lifecycle_revision": "1",
                });
                (id, obj(node))
            }));
            held.meanwhile = meanwhile;
        }
        go(&w, LinkState::Connected);
        send(&w).await;
        // The first was the change as it was made, which the server refused whole.
        let after = usize::from(meanwhile.is_none());
        assert_eq!(sent_marked(&w), 1 + after, "{meanwhile:?}");
        assert_eq!(hq.marked().len(), after);
        w.replica.mutate(vec![hq.item()]).expect("synced");
        send(&w).await;
        assert_eq!(hq.nodes(), known + 1, "the note arrived all the same");
        let marked = if meanwhile.is_none() {
            vec![note]
        } else {
            vec![]
        };
        assert_eq!(hq.marked(), marked);
        assert_eq!(sent_marked(&w), 1 + after);
        assert!(w.waiting().await.is_empty());
    }
}
