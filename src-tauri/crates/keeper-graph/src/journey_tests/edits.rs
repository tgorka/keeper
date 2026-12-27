//! Local `graph.edit` planning, view merging, priority, path locks and queue tests.

use std::sync::Arc;

use keeper_graph_api::{GraphEditAnswerVm, GraphViewNodeVm};
use keeper_ports::server::ServerUrl;
use keeper_ports::{Replica, Source};
use keeper_runtime_api::ErrorCode;
use serde_json::json;

use super::*;

/// D-72: while an edit of a description waits the inspector shows the accepted
/// text, and that text's mark with it.
#[tokio::test(flavor = "current_thread")]
async fn a_description_keeps_its_mark_while_an_edit_of_it_waits() {
    let w = world();
    let viewed = || async {
        let input = json!({"target": target(), "node": id(PILOT)});
        let node = w.d.call("graph.view_node", input).await.expect("a node");
        (node["description"].clone(), node["sentence"].clone())
    };
    let (description, sentence) = viewed().await;
    assert_eq!(description, "Near the HARBOR mouth");
    let mark = json!({"text": "Near the HARBOR mouth", "stale": false,
                      "generated": false, "conversation": false});
    assert_eq!(sentence, mark);
    let edit = json!({"kind": "set_description", "node_id": id(PILOT),
                      "description": "My own words."});
    assert!(w.edit(edit).await.kept);
    assert_eq!(viewed().await, (description, mark));
}

/// E01-REQ-14: a person's edit is planned and kept in the queue (the
/// replica unchanged, `graph.pending` listing it); a plan refused answers
/// `ok: false` with its sentence.
#[tokio::test(flavor = "current_thread")]
async fn a_persons_edit_is_kept_in_the_queue() {
    let w = world();
    let answer = w
        .edit(
            json!({"kind": "set_property", "node_id": id(HARBOR), "key": "okf:status",
                     "value": {"kind": "text", "value": "Reviewed"}}),
        )
        .await;
    assert!(answer.ok && answer.kept, "{answer:?}");
    let request_id = answer.request_id.clone().expect("a request id");
    let pending =
        w.d.call("graph.pending", json!({"target": target()}))
            .await
            .expect("pending");
    let listed: Vec<&str> = pending["entries"]
        .as_array()
        .expect("entries")
        .iter()
        .filter_map(|e| e["request_id"].as_str())
        .collect();
    assert_eq!(listed, [request_id.as_str()]);
    assert_eq!(
        w.properties(HARBOR)["okf:status"],
        "draft",
        "replica unchanged"
    );
    let queued = w.queued();
    let payload = queued[0].1.clone().expect("a payload");
    let op = &payload["ops"][0];
    assert_eq!(op["op"], "update_node");
    assert_eq!(op["id"], id(HARBOR));
    assert_eq!(op["expected_revision"], "1");
    assert_eq!(op["set_properties"]["okf:status"], "Reviewed");
    // Refused by the plan: nothing more is kept.
    let refused = w
        .edit(
            json!({"kind": "set_property", "node_id": id(LIGHTS), "key": "okf:status",
                     "value": {"kind": "text", "value": "done"}}),
        )
        .await;
    assert_eq!(
        refused,
        GraphEditAnswerVm {
            ok: false,
            kept: false,
            request_id: None,
            sentence: "okf:status already holds that value.".to_owned(),
            created_node: None,
            note: None,
            unread: None,
            filed: None,
        }
    );
    assert_eq!(w.queued().len(), 1);
    // A second edit of the same node joins the first, which is withdrawn:
    // one entry waits, holding both.
    let joined = w
        .edit(json!({"kind": "add_tag", "node_id": id(HARBOR), "tag": "field"}))
        .await;
    assert!(joined.kept, "{joined:?}");
    let joined_id = joined.request_id.clone().expect("id");
    let pending =
        w.d.call("graph.pending", json!({"target": target()}))
            .await
            .expect("pending");
    let states: Vec<(String, String)> = pending["entries"]
        .as_array()
        .expect("entries")
        .iter()
        .map(|e| {
            (
                e["request_id"].as_str().unwrap_or_default().to_owned(),
                e["state"].as_str().unwrap_or_default().to_owned(),
            )
        })
        .collect();
    assert!(
        states.contains(&(joined_id.clone(), "queued".to_owned()))
            && states.contains(&(request_id.clone(), "withdrawn".to_owned())),
        "{states:?}"
    );
    let payload = w
        .queued()
        .into_iter()
        .find(|q| q.0 == joined_id)
        .and_then(|q| q.1)
        .expect("payload");
    assert_eq!(
        payload["ops"].as_array().map(Vec::len),
        Some(2),
        "{payload}"
    );
    // An edit's input is strict.
    let strict = w
        .d
        .call(
            "graph.edit",
            json!({"target": target(), "edit": {"kind": "archive_node", "node_id": id(LIGHTS), "x": 1}}),
        )
        .await;
    assert_eq!(strict.expect_err("strict").code, ErrorCode::InvalidArgument);
}

// ── E01-REQ-16, E01-REQ-19 ─────────────────────────────────────────────

/// E01-REQ-16, E01-REQ-19: a stone's view merged into `okf:extra`, every
/// other key kept.
#[tokio::test(flavor = "current_thread")]
async fn a_view_merges_into_okf_extra() {
    let w = world();
    let answer = w
        .edit(
            json!({"kind": "set_view", "node_id": id(STONE), "mode": "records",
                     "rows": 4, "sort": "date"}),
        )
        .await;
    assert!(answer.kept, "{answer:?}");
    let payload = w.queued()[0].1.clone().expect("payload");
    assert_eq!(
        payload["ops"][0]["set_properties"]["okf:extra"],
        json!({"other": 1, "keeper": {"x": 2, "view": {"mode": "records", "rows": 4, "sort": "date"}}})
    );
    // A collection with no `okf:extra` gets one; one field alone is enough.
    let answer = w
        .edit(json!({"kind": "set_view", "node_id": id(Y2023), "rows": 8}))
        .await;
    assert!(answer.kept, "{answer:?}");
}

/// E01-REQ-16: what a view refuses, each with its sentence.
#[tokio::test(flavor = "current_thread")]
async fn a_view_refuses_what_it_cannot_write() {
    let w = world();
    let cases = [
        (
            json!({"kind": "set_view", "node_id": id(HARBOR), "mode": "title"}),
            "Only a collection has a view.",
        ),
        (
            json!({"kind": "set_view", "node_id": id(STONE), "rows": 0}),
            "A stone shows 1 to 8 rows.",
        ),
        (
            json!({"kind": "set_view", "node_id": id(STONE), "rows": 9}),
            "A stone shows 1 to 8 rows.",
        ),
        (
            json!({"kind": "set_view", "node_id": id(STONE), "sort": "a\"b"}),
            "A view sorts by updated, order, title, date or a property name.",
        ),
        (
            json!({"kind": "set_view", "node_id": id(ODD_EXTRA), "mode": "names"}),
            "okf:extra is not an object on this node: it is left as it is.",
        ),
        (
            json!({"kind": "set_view", "node_id": id(ODD_KEEPER), "mode": "names"}),
            "okf:extra.keeper is not an object on this node: it is left as it is.",
        ),
        (
            json!({"kind": "set_view", "node_id": id(STONE)}),
            "Choose what the view shows: its display, rows or sort.",
        ),
        (
            json!({"kind": "set_view", "node_id": id(VIEWED), "mode": "records", "rows": 4}),
            "That is already its view.",
        ),
    ];
    for (edit, sentence) in cases {
        let answer = w.edit(edit.clone()).await;
        assert!(!answer.ok && !answer.kept, "{edit}");
        assert_eq!(answer.sentence, sentence, "{edit}");
    }
    assert!(w.queued().is_empty());
}

// ── E01-REQ-21 ─────────────────────────────────────────────────────────

/// E01-REQ-21 as amended by D-54: a band writes `keeper:priority` 20, 50 or
/// 80 and no importance; a node whose number is in the band already keeps it.
#[tokio::test(flavor = "current_thread")]
async fn a_priority_writes_its_number() {
    let w = world();
    for (n, priority, value) in [
        (LIGHTS, "high", 20),
        (HARBOR, "normal", 50),
        (WINTER, "low", 80),
    ] {
        let answer = w
            .edit(json!({"kind": "set_priority", "node_id": id(n), "priority": priority}))
            .await;
        assert!(answer.kept, "{answer:?}");
        let request_id = answer.request_id.expect("id");
        let queued = w.queued();
        let payload = queued
            .iter()
            .find(|q| q.0 == request_id)
            .and_then(|q| q.1.clone())
            .expect("payload");
        assert_eq!(
            payload["ops"][0]["set_properties"],
            json!({"keeper:priority": value}),
            "{priority}"
        );
    }
    // Pilot station is low already, and Notes, at 10, high.
    for (n, priority) in [(PILOT, "low"), (NOTES, "high")] {
        let refused = w
            .edit(json!({"kind": "set_priority", "node_id": id(n), "priority": priority}))
            .await;
        assert!(!refused.ok && !refused.kept, "{refused:?}");
        assert_eq!(refused.sentence, "It already has that priority.");
    }
    assert_eq!(w.queued().len(), 3);
    // Notes moved and moved back before anything was sent: its own number,
    // in the one edit that joins both.
    for (priority, value) in [("low", 80), ("high", 10)] {
        let answer = w
            .edit(json!({"kind": "set_priority", "node_id": id(NOTES), "priority": priority}))
            .await;
        assert!(answer.kept, "{answer:?}");
        let request_id = answer.request_id.expect("id");
        let payload = w
            .queued()
            .into_iter()
            .find(|q| q.0 == request_id)
            .and_then(|q| q.1)
            .expect("payload");
        assert_eq!(payload["ops"].as_array().map(Vec::len), Some(1));
        assert_eq!(
            payload["ops"][0]["set_properties"],
            json!({"keeper:priority": value}),
            "{priority}"
        );
    }
    let refused = w
        .edit(json!({"kind": "set_priority", "node_id": id(NOTES), "priority": "high"}))
        .await;
    assert_eq!(refused.sentence, "It already has that priority.");
}

// ── E01-REQ-18 ─────────────────────────────────────────────────────────

/// E01-REQ-18: a node standing for a drive's file or folder keeps the
/// collection the drive's path gives it, and its locator is not a person's.
#[tokio::test(flavor = "current_thread")]
async fn the_drives_path_locks_a_files_collection() {
    let w = world();
    let parent = crate::ui::PARENT_LOCK;
    let cases = [
        // Into the file, from a collection.
        json!({"kind": "connect", "node_id": id(WORK), "relation": "contains", "outgoing": true,
               "target": {"kind": "existing", "id": id(FILE)}}),
        // The file into a collection, from the file's side.
        json!({"kind": "connect", "node_id": id(FILE), "relation": "contains", "outgoing": false,
               "target": {"kind": "existing", "id": id(WORK)}}),
        // The folder's collection likewise.
        json!({"kind": "connect", "node_id": id(WORK), "relation": "contains", "outgoing": true,
               "target": {"kind": "existing", "id": id(FOLDER)}}),
        json!({"kind": "archive_connection", "edge_id": id(FILE_EDGE)}),
        json!({"kind": "restore_connection", "edge_id": id(FOLDER_EDGE)}),
    ];
    for edit in cases {
        let answer = w.edit(edit.clone()).await;
        assert!(!answer.kept, "{edit}");
        assert!(
            answer.sentence.contains(parent),
            "{edit}: {}",
            answer.sentence
        );
    }
    let locator = w
        .edit(
            json!({"kind": "set_property", "node_id": id(FILE), "key": "$locator",
                     "value": {"kind": "text", "value": "x"}}),
        )
        .await;
    assert!(!locator.kept);
    assert!(
        locator
            .sentence
            .contains(crate::ui::kept_key("$locator").expect("kept")),
        "{}",
        locator.sentence
    );
    assert!(w.queued().is_empty());
    // Any other connection of the file is a person's; so is `contains`
    // into a note no path places.
    let linked = w
        .edit(
            json!({"kind": "connect", "node_id": id(FILE), "relation": "okf:links_to",
                     "outgoing": true, "target": {"kind": "existing", "id": id(HARBOR)}}),
        )
        .await;
    assert!(linked.kept, "{linked:?}");
    let held = w
        .edit(
            json!({"kind": "connect", "node_id": id(WORK), "relation": "contains",
                     "outgoing": true, "target": {"kind": "existing", "id": id(WINTER)}}),
        )
        .await;
    assert!(held.kept, "{held:?}");
    // The inspector says so.
    for (n, lock) in [(FILE, Some(parent)), (FOLDER, Some(parent)), (HARBOR, None)] {
        let vm: GraphViewNodeVm = serde_json::from_value(
            w.d.call(
                "graph.view_node",
                json!({"target": target(), "node": id(n)}),
            )
            .await
            .expect("a node"),
        )
        .expect("shape");
        assert_eq!(vm.parent_lock.as_deref(), lock, "{n}");
    }
}

/// A node for a file or folder entry is made from the file's own side,
/// which knows what the entry is: `graph.edit` refuses it.
#[tokio::test(flavor = "current_thread")]
async fn an_entry_node_is_not_made_by_graph_edit() {
    let w = world();
    let answer = w
        .edit(json!({"kind": "create_entry_node", "entry_id": id(5002), "title": "Photos"}))
        .await;
    assert_eq!(
        answer,
        GraphEditAnswerVm {
            ok: false,
            kept: false,
            request_id: None,
            sentence: "A file's or folder's node is made from the file itself, not here."
                .to_owned(),
            created_node: None,
            note: None,
            unread: None,
            filed: None,
        }
    );
    assert!(w.queued().is_empty());
}

/// E01-REQ-19: two view edits made offline join into one waiting change
/// that keeps both fields (the second merges onto the first's `okf:extra`).
#[tokio::test(flavor = "current_thread")]
async fn two_view_edits_waiting_keep_both_fields() {
    let w = world();
    let first = w
        .edit(json!({"kind": "set_view", "node_id": id(STONE), "mode": "records"}))
        .await;
    assert!(first.kept, "{first:?}");
    let second = w
        .edit(json!({"kind": "set_view", "node_id": id(STONE), "rows": 4}))
        .await;
    assert!(second.kept, "{second:?}");
    let payload = w
        .queued()
        .into_iter()
        .find(|q| Some(&q.0) == second.request_id.as_ref())
        .and_then(|q| q.1)
        .expect("the joined change");
    assert_eq!(
        payload["ops"].as_array().map(Vec::len),
        Some(1),
        "{payload}"
    );
    assert_eq!(
        payload["ops"][0]["set_properties"]["okf:extra"],
        json!({"other": 1, "keeper": {"x": 2, "view": {"mode": "records", "rows": 4}}})
    );
    // The same fields again are already its view, waiting as it is.
    let again = w
        .edit(json!({"kind": "set_view", "node_id": id(STONE), "mode": "records", "rows": 4}))
        .await;
    assert!(!again.kept);
    assert_eq!(again.sentence, "That is already its view.");
}

/// An edit joining the person's waiting edit that the send driver took
/// meanwhile is not kept, and the queue stays as it was.
#[tokio::test(flavor = "current_thread")]
async fn an_edit_joining_an_edit_being_sent_is_not_kept() {
    let w = world();
    let first = w
        .edit(json!({"kind": "set_priority", "node_id": id(HARBOR), "priority": "low"}))
        .await;
    let first_id = first.request_id.expect("id");
    {
        let source = Source {
            database: DB.to_owned(),
            replica: Arc::clone(&w.replica) as Arc<dyn Replica>,
            actor: "ana".to_owned(),
            client: "dev1".to_owned(),
        };
        let url = ServerUrl::parse(SERVER).ok().flatten().expect("a server");
        let mut queue = GraphQueue::open(
            &crate::ui::queue_file(w.dir.path(), DB),
            Binding::of(&url, &source),
        )
        .expect("the queue");
        queue
            .mark(
                &first_id,
                crate::queue::State::Queued,
                crate::queue::State::Submitting,
                Some("sent"),
                1,
            )
            .expect("taken");
    }
    let before = w.queued();
    let answer = w
        .edit(json!({"kind": "add_tag", "node_id": id(HARBOR), "tag": "field"}))
        .await;
    assert!(!answer.ok && !answer.kept, "{answer:?}");
    assert_eq!(answer.sentence, crate::ui::SENDING);
    assert_eq!(w.queued(), before, "the queue as it was");
}
