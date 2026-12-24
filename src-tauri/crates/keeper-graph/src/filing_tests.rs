//! An item of `inbox` filed, and the filing taken back (graph-modules E04 S4,
//! D-74), over the drive of [`super::shaped`]: what the one change holds, what
//! the node says afterwards, and above all what no order of the two steps, no
//! text and no caller can bring about: the mark `keeper:written` on a node that
//! did not have it.

use super::super::OUTSIDE_TITLE;
use super::*;
use crate::protocol::okf::{admits_mark, Sender as Person, STALE_AFTER};
use crate::river_tests::{edge, node};
use crate::ui::ties::{relation_id, Stand, Tie, To};
use crate::ui::TAKEN_BACK;

const SAYS: &str = "title: Ferry times\ndescription: When they go\ntype: note\nstatus: draft\n\
                    integrity: trusted\ntag: sea\nextra: mood=calm\nlink: 10-notes/plan.md\n";
const AGENTS: u32 = E + 299;
const RULES: u32 = E + 300;
const CALENDAR: u32 = 800;
const MEETING: u32 = 801;

/// The item that waits, as an upload's node stands: outside content, and nothing
/// of itself said.
fn upload(title: &str, more: Value) -> RowOp {
    let mut held = json!({"okf:integrity": "untrusted"});
    let all = held.as_object_mut().expect("an object");
    all.extend(more.as_object().cloned().expect("an object"));
    node(WAITS, "Resource", title, file(WAITS, held))
}

/// Its file in `folder`, as `name`.
fn lies(folder: u32, name: &str) -> RowOp {
    entry(E + WAITS, folder, name, "file", "live")
}

fn put(w: &World, rows: Vec<RowOp>) {
    w.replica.mutate(rows).expect("written");
}

fn filing(folder: u32) -> Value {
    json!({"kind": "file_entry", "entry_id": id(E + WAITS), "folder": id(folder)})
}

fn undoing(filed: &keeper_graph_api::GraphFiledVm) -> Value {
    json!({"kind": "unfile_entry", "entry_id": id(E + WAITS), "folder": id(E + NEW_ITEMS),
           "filed": filed})
}

/// The upload of `text` moved from `new` to the notes, not filed on the map yet.
fn moved(w: &World, title: &str, more: Value, text: &str) {
    put(w, vec![upload(title, more), lies(E + NOTES, "Waits.md")]);
    w.shelf.put(E + WAITS, text);
}

fn connected() -> World {
    serving("personal", &["ana"], LinkState::Connected, Some(serve))
}

/// The active edges of the item's node, each `type from to`.
fn edges(w: &World) -> Vec<String> {
    let rows = w
        .replica
        .query(
            "SELECT type, from_id, to_id FROM kg_edges WHERE lifecycle = 'active' \
             AND (from_id = ?1 OR to_id = ?1) ORDER BY type",
            &[json!(id(WAITS))],
        )
        .expect("read");
    let name = |value: &Value| match value.as_str().expect("an id") {
        at if at == id(WAITS) => "item".to_owned(),
        at if at == id(NOTES) => "notes".to_owned(),
        at if at == id(NEW_ITEMS) => "new".to_owned(),
        at if at == id(PLAN) => "plan".to_owned(),
        at if at == id(MOVED) => "moved".to_owned(),
        at if at == id(MEETING) => "meeting".to_owned(),
        at => at.to_owned(),
    };
    rows.iter()
        .map(|row| {
            let relation = row["type"].as_str().expect("a type");
            format!(
                "{relation} {} {}",
                name(&row["from_id"]),
                name(&row["to_id"])
            )
        })
        .collect()
}

fn tags(w: &World) -> Vec<String> {
    w.replica
        .query(
            "SELECT t.text AS text FROM kg_node_tags n JOIN kg_tags t ON t.id = n.tag_id \
             WHERE n.node_id = ?1 ORDER BY t.text",
            &[json!(id(WAITS))],
        )
        .expect("read")
        .iter()
        .map(|row| row["text"].as_str().expect("a tag").to_owned())
        .collect()
}

fn held(w: &World) -> Value {
    let row = w.row("kg_nodes", &id(WAITS));
    serde_json::from_str(row["properties"].as_str().expect("text")).expect("JSON")
}

/// The item's node as the mark's rule reads one.
fn image(w: &World) -> Map<String, Value> {
    let row = w.row("kg_nodes", &id(WAITS));
    json!({"kind": row["kind"], "lifecycle": row["lifecycle"], "properties": held(w)})
        .as_object()
        .cloned()
        .expect("an object")
}

fn ana() -> Person {
    Person {
        origin_class: "human".into(),
        basis: "direct".into(),
        actor_id: "ana".into(),
        domain_kind: "personal".into(),
        domain_person: Some("ana".into()),
    }
}

// ── one press, one change ──────────────────────────────────────────────

/// E04-REQ-07, E04-REQ-10: one change of the same node touches three edges, and
/// the text of a node that said nothing speaks for it.
#[tokio::test(flavor = "current_thread")]
async fn filing_is_one_change_of_three_edges_and_the_text_speaks() {
    let w = window("personal", &["ana"]);
    moved(&w, OUTSIDE_TITLE, json!({}), SAYS);
    let answer = w.edit(filing(E + NOTES)).await;
    assert!(answer.ok && answer.kept, "{answer:?}");
    assert_eq!(answer.created_node, None, "the node it had");
    let all = w.waiting().await;
    let gone: Vec<(Value, Value, Value)> = ops(&all, "archive_edge")
        .iter()
        .map(|op| w.row("kg_edges", op["id"].as_str().expect("an id")))
        .map(|row| {
            (
                row["type"].clone(),
                row["from_id"].clone(),
                row["to_id"].clone(),
            )
        })
        .collect();
    assert_eq!(
        gone,
        [
            (json!("contains"), json!(id(NEW_ITEMS)), json!(id(WAITS))),
            (json!("keeper:target"), json!(id(WAITS)), json!(id(NOTES))),
        ]
    );
    let made = ops(&all, "create_edge");
    assert_eq!(
        (&made[0]["type"], &made[0]["from_id"], &made[0]["to_id"]),
        (&json!("contains"), &json!(id(NOTES)), &json!(id(WAITS)))
    );
    assert_eq!(
        (&made[1]["type"], &made[1]["to_id"], made.len()),
        (&json!("okf:links_to"), &json!(id(PLAN)), 2)
    );
    let [update] = ops(&all, "update_node")[..] else {
        panic!("{all:?}");
    };
    assert_eq!(update["remove_properties"], json!(["okf:integrity"]));
    assert_eq!(
        update["set"],
        json!({"title": "Ferry times", "description": "When they go"})
    );
    assert_eq!(
        update["set_properties"],
        json!({"okf:type": "note", "okf:status": "draft", "okf:extra": {"mood": "calm"}}),
        "a text has no word in whether it is trusted"
    );
    assert_eq!(ops(&all, "add_tag")[0]["tag"], "sea");
}

/// The edge is the one a move gives, and the import would: key and all, so its
/// next run leaves the node where it is.
#[tokio::test(flavor = "current_thread")]
async fn a_filed_item_is_held_as_the_import_would_hold_it() {
    let into = |all: &[Value]| {
        let edge = ops(all, "create_edge")[0].clone();
        (edge["from_id"].clone(), edge["properties"].clone())
    };
    let name = "20-ferries.md";
    let rows = || vec![upload("ferries", json!({})), lies(E + NOTES, name)];
    let by_hand = window("personal", &["ana"]);
    put(&by_hand, rows());
    let hold = json!({"kind": "hold_entry", "node_id": id(WAITS)});
    assert!(by_hand.edit(hold).await.kept);
    let filed = window("personal", &["ana"]);
    put(&filed, rows());
    assert!(filed.edit(filing(E + NOTES)).await.kept);
    let held = into(&filed.waiting().await);
    assert_eq!(held, into(&by_hand.waiting().await));
    assert_eq!(held.1, json!({"order_key": "00000020"}));
}

/// E04-REQ-10: what a person gave the node stays, title, words and tags; the
/// text's own come beside them.
#[tokio::test(flavor = "current_thread")]
async fn what_a_person_gave_the_node_stays() {
    let w = connected();
    moved(&w, "My ferries", json!({"okf:status": "mine"}), SAYS);
    let mut s = Seed::new();
    s.tag(700, "mine", &[WAITS]);
    put(&w, s.ops);
    let answer = w.edit(filing(E + NOTES)).await;
    assert!(answer.ok && answer.note.is_none(), "{answer:?}");
    let row = w.row("kg_nodes", &id(WAITS));
    assert_eq!(row["title"], "My ferries");
    assert_eq!(held(&w)["okf:status"], "mine");
    assert_eq!(held(&w).get("okf:integrity"), None);
    assert_eq!(tags(&w), ["mine", "sea"]);
    assert_eq!(edges(&w), ["contains notes item", "okf:links_to item plan"]);

    // And taken back, they are the person's still.
    put(&w, vec![lies(E + NEW_ITEMS, "Waits.md")]);
    let back = w.edit(undoing(&answer.filed.expect("filed"))).await;
    assert!(back.ok, "{back:?}");
    assert_eq!(w.row("kg_nodes", &id(WAITS))["title"], "My ferries");
    assert_eq!(held(&w)["okf:status"], "mine");
    assert_eq!(tags(&w), ["mine"]);
}

/// E06-REQ-09, D-75: the title, description and tags a person set on the node
/// alone, as the panel does, outlast filing, its undo and another filing, where
/// the text says other ones and where it says the same. What is the text's comes
/// and goes beside them, and nothing of it all is in the file.
#[tokio::test(flavor = "current_thread")]
async fn what_the_panel_set_outlasts_filing_and_its_undo() {
    let w = connected();
    put(&w, vec![upload(OUTSIDE_TITLE, json!({}))]);
    w.shelf.put(E + WAITS, SAYS);
    let fields = json!({"kind": "set_fields", "node_id": id(WAITS), "title": "Tides",
        "description": "Mine", "add_tags": ["Sea", "wind"]});
    assert!(w.edit(fields).await.ok);
    let bytes = |w: &World| w.row("files_entries", &id(E + WAITS))["content_id"].clone();
    let said = |w: &World| {
        let row = w.row("kg_nodes", &id(WAITS));
        (row["title"].clone(), row["description"].clone(), tags(w))
    };
    let both = vec!["sea".to_owned(), "wind".to_owned()];
    let theirs = (json!("Tides"), json!("Mine"), both.clone());
    assert_eq!(said(&w), theirs);
    let file = bytes(&w);
    for _ in 0..2 {
        put(&w, vec![lies(E + NOTES, "Waits.md")]);
        let answer = w.edit(filing(E + NOTES)).await;
        assert!(answer.ok && answer.note.is_none(), "{answer:?}");
        assert_eq!(said(&w), theirs, "filed");
        assert_eq!(held(&w)["okf:type"], "note", "the text's own");
        // Set there too, and one of the text's taken off.
        let fields = json!({"kind": "set_fields", "node_id": id(WAITS), "title": "High tides",
            "add_tags": ["moon"], "remove_tags": ["wind"]});
        assert!(w.edit(fields).await.ok);
        put(&w, vec![lies(E + NEW_ITEMS, "Waits.md")]);
        let back = w.edit(undoing(&answer.filed.expect("filed"))).await;
        assert!(back.ok && back.note.is_none(), "{back:?}");
        let now = vec!["moon".to_owned(), "sea".to_owned()];
        assert_eq!(said(&w), (json!("High tides"), json!("Mine"), now), "back");
        assert_eq!(held(&w).get("okf:type"), None);
        assert_eq!(held(&w)["okf:integrity"], "untrusted");
        let fields = json!({"kind": "set_fields", "node_id": id(WAITS), "title": "Tides",
            "add_tags": ["wind"], "remove_tags": ["moon"]});
        assert!(w.edit(fields).await.ok);
    }
    assert_eq!((said(&w), bytes(&w)), (theirs, file));
}

/// The same with no server in reach: what the panel set waits by itself again
/// once the filing is taken back, and goes with it when filed again.
#[tokio::test(flavor = "current_thread")]
async fn what_the_panel_set_waits_through_a_filing_and_its_undo() {
    let w = window("personal", &["ana"]);
    moved(&w, OUTSIDE_TITLE, json!({}), SAYS);
    let fields = json!({"kind": "set_fields", "node_id": id(WAITS), "title": "Tides",
        "add_tags": ["wind"]});
    assert!(w.edit(fields).await.kept);
    let alone = w.waiting().await;
    let first = w.edit(filing(E + NOTES)).await;
    assert!(first.kept, "{first:?}");
    let all = w.waiting().await;
    assert_eq!(ops(&all, "update_node")[0]["set"]["title"], "Tides");
    put(&w, vec![lies(E + NEW_ITEMS, "Waits.md")]);
    let back = w.edit(undoing(&first.filed.expect("filed"))).await;
    assert!(back.kept, "{back:?}");
    assert_eq!(w.waiting().await, alone, "as if it had never been filed");
    put(&w, vec![lies(E + NOTES, "Waits.md")]);
    assert!(w.edit(filing(E + NOTES)).await.kept);
    assert_eq!(w.waiting().await.len(), all.len());
    assert_eq!(
        ops(&w.waiting().await, "update_node")[0]["set"]["title"],
        "Tides"
    );
}

/// A title that is only the file's name is nobody's, also under the name the
/// file had before it was given another.
#[tokio::test(flavor = "current_thread")]
async fn a_name_is_no_title_a_person_gave() {
    let titled = |title: &str, named: Option<&str>| {
        let (title, named) = (title.to_owned(), named.map(str::to_owned));
        async move {
            let w = connected();
            let more = upload(&title, json!({}));
            put(&w, vec![more, lies(E + NOTES, "Ferries 2.md")]);
            w.shelf.put(E + WAITS, "title: Ferry times\n");
            let mut edit = filing(E + NOTES);
            if let Some(named) = named {
                edit["named"] = json!(named);
            }
            assert!(w.edit(edit).await.ok);
            w.row("kg_nodes", &id(WAITS))["title"].clone()
        }
    };
    assert_eq!(titled("Ferries 2", None).await, "Ferry times");
    assert_eq!(titled("Ferries", Some("Ferries.md")).await, "Ferry times");
    assert_eq!(titled("Ferries", None).await, "Ferries", "nobody said so");
}

/// An item no node stands for gets one in its place, unmarked, and goes back
/// into the inbox saying nothing.
#[tokio::test(flavor = "current_thread")]
async fn an_item_without_a_node_gets_one_in_its_place() {
    let w = window("personal", &["ana"]);
    let there = holding(ITEM, E + NOTES, "Idea.md", "file", "live", Some((BEGUN, 1)));
    put(&w, vec![there]);
    w.shelf.put(ITEM, "title: Idea two\ntag: sea\n");
    let mut edit = filing(E + NOTES);
    edit["entry_id"] = json!(id(ITEM));
    let answer = w.edit(edit).await;
    assert!(answer.created_node.is_some(), "{answer:?}");
    let all = w.waiting().await;
    let made = ops(&all, "create_node")[0];
    assert_eq!(made["title"], "Idea two");
    assert_eq!(made["properties"].get("okf:integrity"), None);
    assert_eq!(marks(&all), [None]);
    // Its first bytes are the editor's own, and still nobody said it is theirs.
    put(&w, vec![holds_item(BEGUN, 1)]);
    let mut undo = undoing(&answer.filed.expect("filed"));
    undo["entry_id"] = json!(id(ITEM));
    assert!(w.edit(undo).await.kept);
    let all = w.waiting().await;
    let made = ops(&all, "create_node")[0];
    assert_eq!(made["title"], "Idea");
    assert_eq!(made["properties"]["okf:integrity"], "untrusted");
    assert_eq!(marks(&all), [None]);
    assert!(ops(&all, "add_tag").is_empty(), "{all:?}");
    let [place] = ops(&all, "create_edge")[..] else {
        panic!("{all:?}");
    };
    assert_eq!(place["from_id"], json!(id(NEW_ITEMS)));
}

// ── a folder that is no better ─────────────────────────────────────────

/// Filed into a folder the drive itself calls outside content, or where that
/// cannot be read, an item stays marked and its text is not heard. A drive says
/// it at its top or in a folder directly below, where keeper keeps it.
#[tokio::test(flavor = "current_thread")]
async fn a_folder_of_outside_content_clears_nothing() {
    let rules = |at: Vec<(u32, u32)>, text: Option<&'static str>| async move {
        let w = connected();
        moved(&w, OUTSIDE_TITLE, json!({}), SAYS);
        put(
            &w,
            vec![entry(AGENTS, E + DRIVE, "80-agents", "dir", "live")],
        );
        for (n, folder) in at {
            put(&w, vec![entry(n, folder, "_drive.toml", "file", "live")]);
            if let Some(text) = text {
                w.shelf.put(n, text);
            }
        }
        let answer = w.edit(filing(E + NOTES)).await;
        assert!(answer.ok, "{answer:?}");
        assert_eq!(edges(&w)[0], "contains notes item");
        assert!(!edges(&w).iter().any(|edge| edge.starts_with("keeper:")));
        let title = w.row("kg_nodes", &id(WAITS))["title"].clone();
        assert_eq!(answer.unread.is_some(), answer.note.is_some());
        (
            title,
            held(&w).get("okf:integrity").cloned(),
            answer
                .note
                .is_some_and(|note| note.contains("stays marked")),
        )
    };
    let stays = |said: bool| (json!(OUTSIDE_TITLE), Some(json!("untrusted")), said);
    let own = "version = 1\n[integrity]\nuntrusted = [\"10-notes/**\"]\n";
    let (top, below) = ((RULES, E + DRIVE), (RULES + 1, AGENTS));
    assert_eq!(rules(vec![top], Some(own)).await, stays(false));
    assert_eq!(rules(vec![below], Some(own)).await, stays(false));
    assert_eq!(rules(vec![below], None).await, stays(true), "not read");
    assert_eq!(rules(vec![below], Some("untrusted")).await, stays(true));
    let other = "version = 1\n[integrity]\nuntrusted = [\"mail/**\"]\n";
    assert_eq!(rules(vec![top, below], Some(other)).await, stays(true));
    let clears = (json!("Ferry times"), None, false);
    assert_eq!(rules(vec![below], Some(other)).await, clears);
    // One deeper down is a document like any other.
    let deep = (RULES + 2, E + OLD);
    assert_eq!(rules(vec![below, deep], Some(other)).await, clears);
}

/// What could not be read at first is read when it is asked again, and the item
/// is then as filed as any.
#[tokio::test(flavor = "current_thread")]
async fn a_filing_that_could_not_read_is_asked_again() {
    let w = connected();
    moved(&w, OUTSIDE_TITLE, json!({}), SAYS);
    put(
        &w,
        vec![entry(RULES, E + DRIVE, "_drive.toml", "file", "live")],
    );
    let first = w.edit(filing(E + NOTES)).await;
    assert_eq!((first.ok, first.unread), (true, Some(true)), "{first:?}");
    assert_eq!(held(&w)["okf:integrity"], "untrusted");
    w.shelf.put(RULES, "version = 1\n");
    let again = w
        .edit(json!({"kind": "file_entry", "entry_id": id(E + WAITS)}))
        .await;
    assert_eq!((again.ok, again.unread), (true, None), "{again:?}");
    assert_eq!(held(&w).get("okf:integrity"), None);
    assert_eq!(w.row("kg_nodes", &id(WAITS))["title"], "Ferry times");
}

/// Planned by somebody who read nothing of the drive, a filing clears nothing:
/// the app's graph panel plans by itself.
#[tokio::test(flavor = "current_thread")]
async fn a_filing_planned_without_the_drive_clears_nothing() {
    let w = window("personal", &["ana"]);
    moved(&w, OUTSIDE_TITLE, json!({}), SAYS);
    let edit = keeper_graph_api::GraphEditVm::strict(&filing(E + NOTES)).expect("an edit");
    let graph = crate::ui::Graph::new(w.replica.as_ref(), DB).reading(Some(reads));
    let mut n = 90_000;
    let mut mint = || {
        n += 1;
        id(n)
    };
    let overlay = crate::ui::Overlay::empty();
    let planned = crate::ui::plan(&graph, &overlay, &edit, &|_| None, &mut mint).expect("planned");
    let all = planned.change.payload()["ops"]
        .as_array()
        .cloned()
        .expect("operations");
    assert_eq!(ops(&all, "archive_edge").len(), 2);
    assert!(ops(&all, "update_node").is_empty(), "{all:?}");
    assert!(planned.unread);
}

/// The zones every drive has clear nothing either, whatever case their folders
/// are written in; nor does a folder the map marks, as an untrusted
/// connection's is.
#[tokio::test(flavor = "current_thread")]
async fn a_zone_of_every_drive_clears_nothing() {
    let (messages, chats) = (E + 310, E + 311);
    let w = connected();
    put(
        &w,
        vec![
            upload(OUTSIDE_TITLE, json!({})),
            entry(messages, E + DRIVE, "Messages", "dir", "live"),
            entry(chats, messages, "Chats", "dir", "live"),
            lies(chats, "Waits.md"),
        ],
    );
    w.shelf.put(E + WAITS, SAYS);
    // The rows its folders get are made by the filing itself, marked too.
    let answer = window_plan(&w, chats).await;
    assert!(
        answer.iter().all(|op| op["op"] != "update_node"),
        "{answer:?}"
    );
    assert!(ops(&answer, "add_tag").is_empty());

    let w = connected();
    let mut marked = folder(NOTES);
    marked["okf:integrity"] = json!("untrusted");
    moved(&w, OUTSIDE_TITLE, json!({}), SAYS);
    put(&w, vec![node(NOTES, "Collection", "notes", marked)]);
    assert!(w.edit(filing(E + NOTES)).await.ok);
    assert_eq!(held(&w)["okf:integrity"], "untrusted");
    assert!(tags(&w).is_empty());
}

/// What filing into `folder` sends, kept offline.
async fn window_plan(w: &World, folder: u32) -> Vec<Value> {
    *w.recording.link.lock().expect("lock") = LinkState::Offline;
    let answer = w.edit(filing(folder)).await;
    assert!(answer.kept, "{answer:?}");
    w.waiting().await
}

/// Filed among outside content and taken back before that was sent, the change
/// comes to nothing: it is withdrawn and none is sent, which is no refusal.
#[tokio::test(flavor = "current_thread")]
async fn a_change_that_comes_to_nothing_is_taken_all_the_same() {
    let w = window("personal", &["ana"]);
    moved(&w, OUTSIDE_TITLE, json!({}), SAYS);
    put(
        &w,
        vec![entry(RULES, E + DRIVE, "_drive.toml", "file", "live")],
    );
    let answer = w.edit(filing(E + NOTES)).await;
    put(&w, vec![lies(E + NEW_ITEMS, "Waits.md")]);
    assert_eq!(answer.unread, Some(true), "its mark stayed");
    let back = w.edit(undoing(&answer.filed.expect("filed"))).await;
    assert_eq!(
        (back.ok, back.kept, back.sentence.as_str()),
        (true, false, TAKEN_BACK)
    );
    assert!(w.waiting().await.is_empty());
}

// ── half done ──────────────────────────────────────────────────────────

/// E04-REQ-08: the server out of reach after the move, one edit waits and is
/// accepted later without a second press; a second press keeps no second one.
#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn the_map_follows_when_the_server_is_back() {
    let w = serving("personal", &["ana"], LinkState::Offline, Some(serve));
    moved(&w, OUTSIDE_TITLE, json!({}), SAYS);
    let answer = w.edit(filing(E + NOTES)).await;
    assert!(answer.kept, "{answer:?}");
    assert!(answer.note.expect("said").contains("The map follows"));
    let again = w.edit(filing(E + NOTES)).await;
    assert!(again.ok && !again.kept, "{again:?}");
    let sending = tokio::spawn(w.sender().run());
    *w.recording.link.lock().expect("lock") = LinkState::Connected;
    for _ in 0..200 {
        if !w.recording.commands().is_empty() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
        tokio::task::yield_now().await;
    }
    sending.abort();
    assert_eq!(w.recording.commands().len(), 1);
    assert_eq!(w.row("kg_nodes", &id(WAITS))["title"], "Ferry times");
    assert_eq!(edges(&w), ["contains notes item", "okf:links_to item plan"]);
}

/// The move is not known here yet: nothing is planned on where the item lay.
#[tokio::test(flavor = "current_thread")]
async fn nothing_is_planned_before_the_move_is_here() {
    let w = window("personal", &["ana"]);
    let answer = w.edit(filing(E + NOTES)).await;
    assert!(
        !answer.ok && answer.sentence.contains("try again"),
        "{answer:?}"
    );
    let still = w.edit(filing(E + NEW_ITEMS)).await;
    assert!(
        !still.ok && still.sentence.contains("still lies"),
        "{still:?}"
    );
    assert!(w.waiting().await.is_empty());
}

/// Keeper stopped between the move and the change of the graph: another run of
/// it, asked for the item alone, finishes over where the file lies now.
#[tokio::test(flavor = "current_thread")]
async fn a_filing_cut_in_two_is_finished_by_the_item_alone() {
    let w = connected();
    moved(&w, OUTSIDE_TITLE, json!({}), SAYS);
    assert_eq!(
        held(&w)["okf:integrity"],
        "untrusted",
        "no better until then"
    );
    let finish = json!({"kind": "file_entry", "entry_id": id(E + WAITS)});
    let answer = w.edit(finish.clone()).await;
    assert!(answer.ok && answer.kept, "{answer:?}");
    assert_eq!(edges(&w), ["contains notes item", "okf:links_to item plan"]);
    assert_eq!(held(&w).get("okf:integrity"), None);
    let again = w.edit(finish).await;
    assert!(
        again.ok && !again.kept && again.filed.is_none(),
        "{again:?}"
    );
}

/// The node changes elsewhere just before the filing arrives: it is planned
/// again over that, and the person is asked nothing.
#[tokio::test(flavor = "current_thread")]
async fn a_filing_overtaken_is_planned_again() {
    fn overtaken(replica: &SyncularReplica, sent: &Value) {
        let named = json!(id(WAITS));
        let row = |replica: &SyncularReplica| {
            let sql = "SELECT * FROM kg_nodes WHERE id = ?1";
            let mut row = replica
                .query(sql, std::slice::from_ref(&named))
                .expect("read")
                .remove(0);
            row.retain(|key, _| !key.starts_with('_'));
            row
        };
        let mut held = row(replica);
        if held["revision"] == "1" {
            held.insert("revision".into(), json!("2"));
            held.insert("title".into(), json!("Said meanwhile"));
            let refused = receipt(sent, "conflict", Value::Null);
            let rows = vec![upsert("kg_nodes", Value::Object(held)), refused];
            replica.mutate(rows).expect("overtaken");
        } else {
            serve(replica, sent);
        }
    }
    let w = serving("personal", &["ana"], LinkState::Connected, Some(overtaken));
    moved(&w, OUTSIDE_TITLE, json!({}), SAYS);
    let answer = w.edit(filing(E + NOTES)).await;
    assert!(answer.ok, "{answer:?}");
    assert_eq!(w.recording.commands().len(), 2);
    assert_eq!(w.row("kg_nodes", &id(WAITS))["title"], "Said meanwhile");
    assert_eq!(edges(&w)[0], "contains notes item");
}

// ── taken back ─────────────────────────────────────────────────────────

/// E04-REQ-09: undone at once, the node is as it was, by the edges it had.
#[tokio::test(flavor = "current_thread")]
async fn undone_at_once_everything_is_as_it_was() {
    let w = connected();
    let before = {
        moved(&w, OUTSIDE_TITLE, json!({}), SAYS);
        (held(&w), edges(&w))
    };
    assert_eq!(before.1, ["contains new item", "keeper:target item notes"]);
    let answer = w.edit(filing(E + NOTES)).await;
    assert_eq!(tags(&w), ["sea"]);
    put(&w, vec![lies(E + NEW_ITEMS, "Waits.md")]);
    let back = w.edit(undoing(&answer.filed.expect("filed"))).await;
    assert!(back.ok && back.note.is_none(), "{back:?}");
    assert_eq!((held(&w), edges(&w)), before);
    let row = w.row("kg_nodes", &id(WAITS));
    assert_eq!(
        (&row["title"], &row["description"]),
        (&json!(OUTSIDE_TITLE), &Value::Null)
    );
    assert!(tags(&w).is_empty());
    let sent = w.recording.commands();
    let last = sent[1].1["payload"]["ops"].as_array().expect("operations");
    assert_eq!(
        ops(last, "unarchive_edge").len(),
        2,
        "no new edge: {last:?}"
    );
    assert!(ops(last, "create_edge").is_empty());
}

/// E04-REQ-09: undone after another save, what that save wrote on the node goes
/// too, and the file is not touched: no edit of the graph can be one of a file.
#[tokio::test(flavor = "current_thread")]
async fn undone_after_a_save_it_is_back_with_its_target() {
    let w = connected();
    moved(&w, OUTSIDE_TITLE, json!({}), SAYS);
    let answer = w.edit(filing(E + NOTES)).await;
    let after = "title: Ferries\ntype: guide\ntag: river\nextra: mood=wild\n\
                 link: 10-notes/moved.md\n";
    let saved = w
        .edit(json!({"kind": "sync_document", "node_id": id(WAITS), "before": SAYS, "text": after}))
        .await;
    assert!(saved.ok, "{saved:?}");
    // The person writes a word of their own on it as well.
    let theirs = json!({"kind": "add_tag", "node_id": id(WAITS), "tag": "mine"});
    assert!(w.edit(theirs).await.ok);
    w.shelf.put(E + WAITS, after);
    let holds = holding(
        E + WAITS,
        E + NEW_ITEMS,
        "Waits.md",
        "file",
        "live",
        Some((after, 3)),
    );
    put(&w, vec![holds]);
    let file = w.row("files_entries", &id(E + WAITS));
    let back = w.edit(undoing(&answer.filed.expect("filed"))).await;
    assert!(back.ok, "{back:?}");
    assert_eq!(edges(&w), ["contains new item", "keeper:target item notes"]);
    let row = w.row("kg_nodes", &id(WAITS));
    assert_eq!(
        (&row["title"], &row["description"]),
        (&json!(OUTSIDE_TITLE), &Value::Null)
    );
    assert_eq!(tags(&w), ["mine"]);
    let left = held(&w);
    let keys: Vec<&String> = left.as_object().expect("an object").keys().collect();
    assert_eq!(keys, ["$locator", "okf:integrity"]);
    assert_eq!(
        w.row("files_entries", &id(E + WAITS)),
        file,
        "the save is kept"
    );
}

/// Undone before the filing was sent: nothing of the way there and back is left,
/// so nothing is sent (D-71). What else waited for the item stays, and goes.
#[tokio::test(flavor = "current_thread")]
async fn a_filing_not_sent_yet_is_undone_in_its_own_change() {
    let w = window("personal", &["ana"]);
    moved(&w, OUTSIDE_TITLE, json!({"okf:status": "mine"}), SAYS);
    let answer = w.edit(filing(E + NOTES)).await;
    put(&w, vec![lies(E + NEW_ITEMS, "Waits.md")]);
    let filed = answer.filed.expect("filed");
    let back = w.edit(undoing(&filed)).await;
    assert_eq!(
        (back.ok, back.kept, back.sentence.as_str()),
        (true, false, TAKEN_BACK)
    );
    assert_eq!((back.note, back.request_id), (None, None), "no map follows");
    assert!(w.waiting().await.is_empty());
    let again = w.edit(undoing(&filed)).await;
    assert_eq!(again.sentence, UNCHANGED, "there is nothing to take back");

    // A word the person gave it before it was filed is no part of the filing.
    let w = window("personal", &["ana"]);
    moved(&w, OUTSIDE_TITLE, json!({}), SAYS);
    let theirs = json!({"kind": "add_tag", "node_id": id(WAITS), "tag": "mine"});
    assert!(w.edit(theirs).await.kept);
    let answer = w.edit(filing(E + NOTES)).await;
    assert!(answer.kept, "{answer:?}");
    put(&w, vec![lies(E + NEW_ITEMS, "Waits.md")]);
    let back = w.edit(undoing(&answer.filed.expect("filed"))).await;
    assert!(back.ok && back.kept, "{back:?}");
    let all = w.waiting().await;
    let [tag] = &all[..] else {
        panic!("{all:?}");
    };
    assert_eq!(
        (&tag["op"], &tag["tag"]),
        (&json!("add_tag"), &json!("mine"))
    );
}

/// Filed, taken back offline and filed again: the undo never went, so the map is
/// right as it is. The item is held in one folder and meant for none, also where
/// something else is left to send.
#[tokio::test(flavor = "current_thread")]
async fn a_filing_joins_an_undo_never_sent() {
    let offline = |text: &'static str| async move {
        let w = connected();
        moved(&w, OUTSIDE_TITLE, json!({}), text);
        let first = w.edit(filing(E + NOTES)).await;
        assert!(first.ok, "{first:?}");
        *w.recording.link.lock().expect("lock") = LinkState::Offline;
        put(&w, vec![lies(E + NEW_ITEMS, "Waits.md")]);
        let undo = undoing(&first.filed.expect("filed"));
        assert!(w.edit(undo.clone()).await.kept);
        assert_eq!(w.edit(undo).await.sentence, UNCHANGED, "a second press");
        put(&w, vec![lies(E + NOTES, "Waits.md")]);
        let again = w.edit(filing(E + NOTES)).await;
        (w, again)
    };
    let (w, again) = offline("title: Ferry times\ntype: note\ntag: sea\n").await;
    assert_eq!(
        (again.ok, again.kept, again.sentence.as_str()),
        (true, false, TAKEN_BACK),
        "{again:?}"
    );
    assert!(w.waiting().await.is_empty());
    assert_eq!(edges(&w), ["contains notes item"]);
    // And it can be taken back once more, with all it says of itself.
    put(&w, vec![lies(E + NEW_ITEMS, "Waits.md")]);
    let filed = again.filed.expect("what taking it back needs");
    assert_eq!(filed.targets, [id(NOTES)]);
    assert!(w.edit(undoing(&filed)).await.kept);
    assert!(!ops(&w.waiting().await, "unarchive_edge").is_empty());

    let (w, again) = offline(SAYS).await;
    assert!(again.kept, "its link is made anew: {again:?}");
    *w.recording.link.lock().expect("lock") = LinkState::Connected;
    w.sender().round().await;
    assert_eq!(edges(&w), ["contains notes item", "okf:links_to item plan"]);
    assert_eq!(held(&w).get("okf:integrity"), None);
}

// ── what else is said of the item ──────────────────────────────────────

/// A calendar, and the meeting of `rule` or a person tied to the item (D-69).
async fn tied(w: &World, rule: Option<&str>) -> String {
    let calendar = json!({"keeper:module": "calendar"});
    put(w, vec![node(CALENDAR, "Collection", "calendar", calendar)]);
    let tie = Tie {
        stand: Stand {
            id: id(MEETING),
            title: "Planning".to_owned(),
            url: "https://calendar.example/event?eid=planning".to_owned(),
            date: "2026-12-23T10:00:00+01:00".to_owned(),
            module: "calendar".to_owned(),
        },
        to: To::Entry(id(E + WAITS)),
        rule: rule.map(str::to_owned),
    };
    let at = keeper_graph_api::Target {
        server: SERVER.to_owned(),
        domain: DB.to_owned(),
    };
    let facade = w.facade.upgrade().expect("composed");
    let (answer, _) = facade.tied(&at, tie).await.expect("an answer");
    assert!(answer.kept, "{answer:?}");
    relation_id(&id(MEETING), &id(WAITS), rule)
}

/// A note tied to a meeting stays tied to it, filed and taken back: the tie is
/// the meeting's word, and no part of where the item lies or what its text says.
#[tokio::test(flavor = "current_thread")]
async fn a_filed_note_stays_tied_to_its_meeting() {
    for rule in [None, Some("by time")] {
        let w = connected();
        moved(&w, OUTSIDE_TITLE, json!({}), SAYS);
        let tie = tied(&w, rule).await;
        let answer = w.edit(filing(E + NOTES)).await;
        assert!(answer.ok && answer.note.is_none(), "{answer:?}");
        let there = [
            "contains notes item",
            "okf:links_to item plan",
            "okf:links_to meeting item",
        ];
        assert_eq!(edges(&w), there);
        let filed = answer.filed.expect("filed");
        assert!(![&filed.made, &filed.had]
            .iter()
            .any(|own| own.contains(&tie)));
        put(&w, vec![lies(E + NEW_ITEMS, "Waits.md")]);
        // Also where nobody knows any more what filing changed.
        let mut undo = undoing(&filed);
        if rule.is_some() {
            undo.as_object_mut().expect("an edit").remove("filed");
        }
        assert!(w.edit(undo).await.ok);
        let back = [
            "contains new item",
            "keeper:target item notes",
            "okf:links_to meeting item",
        ];
        assert_eq!(edges(&w), back);
        assert_eq!(w.row("kg_edges", &tie)["revision"], "1", "never touched");
    }

    // Offline each waits by itself, and the tie goes though the filing comes to nothing.
    let w = window("personal", &["ana"]);
    moved(&w, OUTSIDE_TITLE, json!({}), SAYS);
    let tie = tied(&w, None).await;
    let answer = w.edit(filing(E + NOTES)).await;
    assert!(answer.kept, "{answer:?}");
    put(&w, vec![lies(E + NEW_ITEMS, "Waits.md")]);
    let back = w.edit(undoing(&answer.filed.expect("filed"))).await;
    assert_eq!(back.sentence, TAKEN_BACK);
    let all = w.waiting().await;
    let made: Vec<&Value> = ops(&all, "create_edge")
        .iter()
        .map(|op| &op["id"])
        .collect();
    assert_eq!((made.len(), made[1]), (2, &json!(tie)), "{all:?}");
}

/// The text of a filed note is read by the version its drive declares and with
/// the names its domain has (D-67). A link that is there is not made twice, nor
/// is one that two paths of the text lead to; undone, what the text gave goes.
#[tokio::test(flavor = "current_thread")]
async fn a_note_filed_in_a_drive_of_okf_0_3_is_read_by_its_rules() {
    let text = "title: Ferry times\nread: by\nstale_after: 2027-01-01\n\
                link: 10-notes/plan.md\nlink: 10-notes/moved.md\n\
                replaced: 10-notes/plan.md|plan.md\nreplaced: gone.md|10-notes/plan.md\n";
    let w = connected();
    let mut drive = folder(DRIVE);
    drive["okf:drive_okf_version"] = json!("0.3");
    let there = 100_900;
    put(
        &w,
        vec![
            node(DRIVE, "Collection", "main", drive),
            edge(there, "okf:links_to", WAITS, PLAN, json!({})),
        ],
    );
    moved(&w, OUTSIDE_TITLE, json!({}), text);
    let answer = w.edit(filing(E + NOTES)).await;
    assert!(answer.ok && answer.note.is_none(), "{answer:?}");
    assert_eq!(
        (&held(&w)["okf:verified"], &held(&w)[STALE_AFTER]),
        (&json!("0.3"), &json!("2027-01-01"))
    );
    assert_eq!(
        edges(&w),
        [
            "contains notes item",
            "okf:links_to item plan",
            "okf:links_to item moved",
            "okf:superseded_by item plan",
        ]
    );
    let filed = answer.filed.expect("filed");
    assert_eq!(filed.gave.properties[STALE_AFTER], "2027-01-01");
    assert_eq!(filed.had, [id(there)]);
    for known in [true, false] {
        put(&w, vec![lies(E + NEW_ITEMS, "Waits.md")]);
        let mut undo = undoing(&filed);
        if !known {
            undo.as_object_mut().expect("an edit").remove("filed");
        }
        let back = w.edit(undo).await;
        assert!(back.ok, "{back:?}");
        let left = held(&w);
        let keys: Vec<&String> = left.as_object().expect("an object").keys().collect();
        assert_eq!(keys, ["$locator", "okf:integrity"]);
        let mut stays = vec!["contains new item", "keeper:target item notes"];
        // Without the record a link the text names as well is taken for the text's.
        stays.extend(known.then_some("okf:links_to item plan"));
        assert_eq!(edges(&w), stays);
        put(&w, vec![lies(E + NOTES, "Waits.md")]);
        assert!(w.edit(filing(E + NOTES)).await.ok);
    }
}

/// A filing cut in its undo: the file is back and the map does not know it. What
/// filing changed is known to nobody: the item is held where it lies, marked,
/// and no word of its text is left; the place it had is the one it last had.
#[tokio::test(flavor = "current_thread")]
async fn an_undo_cut_in_two_is_finished_without_its_record() {
    let w = connected();
    moved(&w, OUTSIDE_TITLE, json!({}), SAYS);
    assert!(w.edit(filing(E + NOTES)).await.ok);
    let theirs = json!({"kind": "add_tag", "node_id": id(WAITS), "tag": "mine"});
    assert!(w.edit(theirs).await.ok);
    put(&w, vec![lies(E + NEW_ITEMS, "Waits.md")]);
    let mut undo = undoing(&keeper_graph_api::GraphFiledVm::default());
    undo.as_object_mut().expect("an edit").remove("filed");
    let back = w.edit(undo.clone()).await;
    assert!(back.ok && back.kept, "{back:?}");
    assert_eq!(edges(&w), ["contains new item", "keeper:target item notes"]);
    assert_eq!(held(&w)["okf:integrity"], "untrusted");
    assert_eq!(held(&w).get("okf:type"), None);
    assert_eq!(w.row("kg_nodes", &id(WAITS))["title"], "Waits");
    assert_eq!(tags(&w), ["mine"]);
    let again = w.edit(undo).await;
    assert!(again.ok && !again.kept, "{again:?}");
}

/// The map never took the filing: the node still says that it is outside
/// content, so no word of the text is on it, and what a person gave it stays,
/// also where the text says the same.
#[tokio::test(flavor = "current_thread")]
async fn a_filing_the_map_never_took_costs_no_word_when_undone() {
    let w = connected();
    put(
        &w,
        vec![upload("Ferry times", json!({"okf:status": "draft"}))],
    );
    let mut s = Seed::new();
    s.tag(700, "sea", &[WAITS]);
    put(&w, s.ops);
    w.shelf.put(E + WAITS, SAYS);
    let mut undo = undoing(&keeper_graph_api::GraphFiledVm::default());
    undo.as_object_mut().expect("an edit").remove("filed");
    let back = w.edit(undo).await;
    assert!(back.ok && !back.kept, "{back:?}");
    assert_eq!(w.row("kg_nodes", &id(WAITS))["title"], "Ferry times");
    assert_eq!(
        (tags(&w), &held(&w)["okf:status"]),
        (vec!["sea".to_owned()], &json!("draft"))
    );
}

/// The text cannot be read as it is taken back: what filing wrote goes, and the
/// person is told that words of a later save may be left.
#[tokio::test(flavor = "current_thread")]
async fn an_undo_says_when_it_could_not_read_the_text() {
    let w = connected();
    moved(&w, OUTSIDE_TITLE, json!({}), SAYS);
    let answer = w.edit(filing(E + NOTES)).await;
    w.shelf.0.lock().expect("held").clear();
    put(&w, vec![lies(E + NEW_ITEMS, "Waits.md")]);
    let back = w.edit(undoing(&answer.filed.expect("filed"))).await;
    assert!(back.note.expect("said").contains("may still stand"));
    assert_eq!(w.row("kg_nodes", &id(WAITS))["title"], OUTSIDE_TITLE);
    assert!(tags(&w).is_empty());
}

/// An edit of the item that still waits is sent before the filing, on its own:
/// where another device was first, it is refused by itself and the filing stands.
#[tokio::test(flavor = "current_thread")]
async fn an_edit_that_waits_goes_before_the_filing() {
    let w = serving("personal", &["ana"], LinkState::Offline, Some(serve));
    moved(&w, "Waits", json!({}), SAYS);
    let named = json!({"kind": "set_title", "node_id": id(WAITS), "title": "Mine"});
    assert!(w.edit(named).await.kept);
    *w.recording.link.lock().expect("lock") = LinkState::Connected;
    let answer = w.edit(filing(E + NOTES)).await;
    assert!(answer.ok, "{answer:?}");
    let sent = w.recording.commands();
    assert_eq!(sent.len(), 2, "{sent:?}");
    let first = sent[0].1["payload"]["ops"].as_array().expect("operations");
    assert_eq!(
        (first.len(), &first[0]["set"]["title"]),
        (1, &json!("Mine"))
    );
    assert_eq!(
        w.row("kg_nodes", &id(WAITS))["title"],
        "Mine",
        "a person's title"
    );
    assert_eq!(edges(&w)[0], "contains notes item");
}

/// Refused every time, it is given up, and the node stays as it was: marked.
#[tokio::test(flavor = "current_thread")]
async fn a_filing_refused_every_time_is_given_up() {
    fn never(replica: &SyncularReplica, sent: &Value) {
        let refused = receipt(sent, "conflict", Value::Null);
        replica.mutate(vec![refused]).expect("refused");
    }
    let w = serving("personal", &["ana"], LinkState::Connected, Some(never));
    moved(&w, OUTSIDE_TITLE, json!({}), SAYS);
    let answer = w.edit(filing(E + NOTES)).await;
    assert!(!answer.ok && answer.filed.is_none(), "{answer:?}");
    assert_eq!(w.recording.commands().len(), 4, "four tries, and no more");
    assert!(w.waiting().await.is_empty());
    assert_eq!(held(&w)["okf:integrity"], "untrusted");
}

/// The place is gone by now: the item is back all the same, without one.
#[tokio::test(flavor = "current_thread")]
async fn an_undo_does_without_a_place_that_is_gone() {
    let w = connected();
    let mut s = Seed::new();
    s.ops = vec![upload(OUTSIDE_TITLE, json!({})), lies(E + OLD, "Waits.md")];
    put(&w, s.ops);
    let answer = w.edit(filing(E + OLD)).await;
    assert!(answer.ok, "{answer:?}");
    let mut gone = node(NOTES, "Collection", "notes", folder(NOTES));
    if let RowOp::Upsert { values, .. } = &mut gone {
        values.insert("lifecycle".into(), json!("archived"));
    }
    put(&w, vec![gone, lies(E + NEW_ITEMS, "Waits.md")]);
    let back = w.edit(undoing(&answer.filed.expect("filed"))).await;
    assert!(back.ok, "{back:?}");
    assert!(back.note.expect("said").contains("not there any more"));
    assert_eq!(edges(&w), ["contains new item"]);
}

// ── the mark of a person's own text ────────────────────────────────────

/// D-59: a marked note keeps its mark through both, since not a byte of it
/// changed; neither change has a word in it.
#[tokio::test(flavor = "current_thread")]
async fn a_persons_own_note_stays_theirs_there_and_back() {
    let w = connected();
    moved(&w, "Waits", json!({"keeper:written": true}), SAYS);
    let before = image(&w);
    let answer = w.edit(filing(E + NOTES)).await;
    assert_eq!(held(&w)["keeper:written"], true);
    put(&w, vec![lies(E + NEW_ITEMS, "Waits.md")]);
    let back = w.edit(undoing(&answer.filed.expect("filed"))).await;
    assert!(back.ok, "{back:?}");
    assert_eq!(held(&w)["keeper:written"], true);
    assert!(admits_mark(Some(&before), &image(&w), &ana()));
    let sent = format!("{:?}", w.recording.commands());
    assert!(!sent.contains("keeper:written"), "{sent}");
}

/// D-64, D-75: a field set on a note is no writing of its bytes: it neither takes
/// the mark away nor gives it, on the server's node and on one that still waits.
#[tokio::test(flavor = "current_thread")]
async fn setting_a_field_has_no_word_in_the_mark() {
    let fields = |node: &str| {
        json!({"kind": "set_fields", "node_id": node, "title": "Tides", "description": "Mine",
            "add_tags": ["wind"]})
    };
    for mark in [json!({"keeper:written": true}), json!({})] {
        let w = connected();
        put(&w, vec![upload("Waits", mark.clone())]);
        let before = image(&w);
        assert!(w.edit(fields(&id(WAITS))).await.ok);
        assert_eq!(held(&w).get("keeper:written"), mark.get("keeper:written"));
        assert!(admits_mark(Some(&before), &image(&w), &ana()));
        let sent = format!("{:?}", w.recording.commands());
        assert!(!sent.contains("keeper:written"), "{sent}");
    }

    let w = window("personal", &["ana"]);
    let made = w.edit(begun(ITEM)).await.created_node.expect("a node");
    assert!(w.edit(fields(&made)).await.kept);
    let all = w.waiting().await;
    assert_eq!(marks(&all), [Some(&json!(true))]);
    assert_eq!(ops(&all, "create_node")[0]["title"], "Tides");
    let w = window("personal", &["ana"]);
    let mut plain = begun(ITEM);
    plain["written"] = json!(false);
    let made = w.edit(plain).await.created_node.expect("a node");
    assert!(w.edit(fields(&made)).await.kept);
    assert_eq!(marks(&w.waiting().await), [None]);
}

/// D-59, D-64: no filing gives the mark, whatever its text or its caller says,
/// and none brings back one that was taken away because other bytes came.
#[tokio::test(flavor = "current_thread")]
async fn no_filing_and_no_undo_gives_the_mark() {
    // An upload that says of itself that its person wrote it.
    let w = connected();
    let claims = "title: Mine\nwritten: true\nextra: keeper:written=true\n";
    moved(&w, OUTSIDE_TITLE, json!({}), claims);
    let answer = w.edit(filing(E + NOTES)).await;
    assert!(answer.ok, "{answer:?}");
    assert_eq!(held(&w).get("keeper:written"), None);
    assert_eq!(held(&w).get("okf:written"), None);
    // A caller that says so where it says what was there before.
    let mut filed = answer.filed.expect("filed");
    for said in [&mut filed.was, &mut filed.gave] {
        for (key, value) in [
            ("keeper:written", json!(true)),
            ("okf:integrity", json!("trusted")),
        ] {
            said.properties.insert(key.to_owned(), value);
        }
    }
    put(&w, vec![lies(E + NEW_ITEMS, "Waits.md")]);
    let back = w.edit(undoing(&filed)).await;
    assert!(back.ok, "{back:?}");
    assert_eq!(held(&w).get("keeper:written"), None);
    assert_eq!(held(&w)["okf:integrity"], "untrusted");

    // A person's own note, filed; then other bytes came, and its mark went.
    let w = connected();
    moved(&w, "Waits", json!({"keeper:written": true}), SAYS);
    let marked = image(&w);
    let answer = w.edit(filing(E + NOTES)).await;
    let mut struck = w.row("kg_nodes", &id(WAITS));
    struck.retain(|key, _| !key.starts_with('_'));
    let mut left = held(&w);
    left.as_object_mut()
        .expect("an object")
        .remove("keeper:written");
    struck.insert("properties".into(), json!(left.to_string()));
    struck.insert("revision".into(), json!("9"));
    put(
        &w,
        vec![
            upsert("kg_nodes", Value::Object(struck)),
            lies(E + NEW_ITEMS, "Waits.md"),
        ],
    );
    let unmarked = image(&w);
    let back = w.edit(undoing(&answer.filed.expect("filed"))).await;
    assert!(back.ok, "{back:?}");
    assert_eq!(held(&w).get("keeper:written"), None);
    assert!(
        !admits_mark(Some(&unmarked), &marked, &ana()),
        "by the rule"
    );
}

/// A marked node somebody archived counts for nothing, and filing its file does
/// not make it count again.
#[tokio::test(flavor = "current_thread")]
async fn an_archived_note_is_not_brought_back() {
    let w = window("personal", &["ana"]);
    let mut gone = upload("Waits", json!({"keeper:written": true}));
    if let RowOp::Upsert { values, .. } = &mut gone {
        values.insert("lifecycle".into(), json!("archived"));
    }
    put(&w, vec![gone, lies(E + NOTES, "Waits.md")]);
    let answer = w.edit(filing(E + NOTES)).await;
    assert!(
        !answer.ok && answer.sentence.contains("archived"),
        "{answer:?}"
    );
    assert!(w.waiting().await.is_empty());
}

/// A note begun here whose node still waits to be sent: filed, it is one change
/// with its mark, held to its bytes as before ([`crate::written`]), and with no
/// edge of the inbox.
#[tokio::test(flavor = "current_thread")]
async fn a_note_filed_before_its_node_was_sent_is_one_change() {
    let w = window("personal", &["ana"]);
    assert!(w.edit(begun(ITEM)).await.kept);
    let there = holding(ITEM, E + NOTES, "Idea.md", "file", "live", Some((BEGUN, 2)));
    put(&w, vec![there]);
    w.shelf.put(ITEM, BEGUN);
    let mut edit = filing(E + NOTES);
    edit["entry_id"] = json!(id(ITEM));
    let answer = w.edit(edit).await;
    assert!(answer.kept, "{answer:?}");
    let all = w.waiting().await;
    assert_eq!(marks(&all), [Some(&json!(true))]);
    let made = ops(&all, "create_node")[0];
    assert_eq!(made["properties"].get("okf:integrity"), None);
    let [place] = ops(&all, "create_edge")[..] else {
        panic!("{all:?}");
    };
    assert_eq!(place["from_id"], json!(id(NOTES)));
    assert_eq!(all.len(), 2, "{all:?}");

    // Taken back before anything was sent, it is meant for its place again.
    put(&w, vec![holds_item(BEGUN, 3)]);
    let mut undo = undoing(&answer.filed.expect("filed"));
    undo["entry_id"] = json!(id(ITEM));
    assert!(w.edit(undo).await.kept);
    let all = w.waiting().await;
    let to: Vec<&Value> = ops(&all, "create_edge")
        .iter()
        .map(|op| &op["type"])
        .collect();
    assert_eq!(to, ["contains", "keeper:target"]);
    assert_eq!(marks(&all), [Some(&json!(true))]);

    // What it is held to until it is sent ([`crate::written::before`]) stands.
    let url = keeper_ports::server::ServerUrl::parse(SERVER)
        .ok()
        .flatten()
        .expect("a server");
    let source = Source {
        database: DB.to_owned(),
        replica: Arc::clone(&w.replica) as Arc<dyn Replica>,
        actor: "ana".to_owned(),
        client: "dev1".to_owned(),
    };
    let path = crate::ui::queue_file(w.dir.path(), DB);
    let queue = crate::queue::GraphQueue::open(&path, crate::queue::Binding::of(&url, &source))
        .expect("the queue");
    let kept = queue.written().expect("read");
    assert_eq!(kept.len(), 1, "what the editor wrote is still known");
    assert_eq!(kept[0].content_id, crate::ui::content_of(BEGUN));
}
