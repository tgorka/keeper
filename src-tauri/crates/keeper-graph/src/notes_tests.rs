//! A note's fields on its node, through the real dispatcher over a real on-disk
//! replica and a server that judges by the contract's own rules
//! (`keeper_testkit::graph`). The fixture is fictional.

use std::sync::Arc;

use keeper_graph_api::{GraphEditAnswerVm, GraphNoteVm, GraphNotesVm};
use keeper_ports::{Replica, RowOp, Source};
use keeper_replica::SyncularReplica;
use keeper_testkit::graph::GraphServer;
use serde_json::{json, Value};
use tempfile::tempdir;

use crate::module::{DomainBinding, GraphConfig, GraphModule};
use crate::river_tests::{id, open, target, upsert, Seed, DB, SERVER};
use crate::ui::entry_edits::tests::{ops, reads, seeded, E, NEW, NEW_MAIL, NOTES, PLAN};
use crate::ui::UNCHANGED;

pub(crate) struct Drive {
    _dir: tempfile::TempDir,
    pub(crate) replica: Arc<SyncularReplica>,
    pub(crate) server: Arc<GraphServer>,
    pub(crate) d: keeper_runtime::LocalDispatcher,
}

pub(crate) fn drive() -> Drive {
    let dir = tempdir().expect("dir");
    let replica = open(dir.path());
    seeded(&replica);
    let mut s = Seed::new();
    s.tag(700, "sea", &[PLAN]);
    s.ops.push(upsert(
        "files_head",
        json!({"id": DB, "domain": DB, "seq": "1", "event_id": "e", "digest": "",
               "drives": json!([{"name": "main", "root_id": id(E + 2)}]).to_string(),
               "author_actor": "server", "author_client": "server"}),
    ));
    replica.mutate(s.ops).expect("seeded");
    let inner = Arc::clone(&replica) as Arc<dyn Replica>;
    let server = GraphServer::new(inner, DB, "ana", "dev1");
    let module = GraphModule::reading(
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
                replica: Arc::clone(&server) as Arc<dyn Replica>,
                actor: "ana".to_owned(),
                client: "dev1".to_owned(),
            }),
        }],
        Some(reads),
    );
    let info = keeper_runtime::AppInfo {
        version: "test".into(),
        build: "test".into(),
        snapshot_digest: String::new(),
        module_digests: std::collections::BTreeMap::new(),
        domains: Vec::new(),
        reserved_actions: Vec::new(),
    };
    let (_, d) = keeper_runtime::Runtime::build(info, vec![Arc::new(module)]).expect("starts");
    Drive {
        _dir: dir,
        replica,
        server,
        d,
    }
}

impl Drive {
    async fn asked(&self, more: Value) -> GraphNotesVm {
        let mut input = json!({"target": target(), "drive": "main", "folder": "10-notes"});
        if let (Some(input), Value::Object(more)) = (input.as_object_mut(), more) {
            input.extend(more);
        }
        let answer = self.d.call("graph.notes", input).await.expect("an answer");
        serde_json::from_value(answer).expect("an answer's shape")
    }

    async fn note(&self, path: &str) -> GraphNoteVm {
        let answer = self.asked(json!({})).await;
        let found = answer.notes.into_iter().find(|note| note.path == path);
        found.expect("the note")
    }

    pub(crate) async fn edit(&self, edit: Value) -> GraphEditAnswerVm {
        let input = json!({"target": target(), "edit": edit});
        let answer = self.d.call("graph.edit", input).await.expect("an answer");
        serde_json::from_value(answer).expect("an answer's shape")
    }

    fn row(&self, table: &str, key: &str, id: &str) -> Value {
        let sql = format!("SELECT * FROM {table} WHERE {key} = ?1");
        let rows = self.replica.query(&sql, &[json!(id)]).expect("read");
        json!(rows)
    }
}

/// Every live document below the folder, by its entry, with what its node says
/// where it has one; and nothing when nothing moved.
#[tokio::test(flavor = "current_thread")]
async fn a_folder_s_notes_are_told_by_their_entries() {
    let w = drive();
    let answer = w.asked(json!({})).await;
    assert!(answer.placed && answer.next.is_none());
    let mut paths: Vec<&str> = answer.notes.iter().map(|n| n.path.as_str()).collect();
    paths.sort_unstable();
    let all = [
        ".secret.md",
        "20-idea.md",
        "moved.md",
        "old/shared.md",
        "plan.md",
    ];
    assert_eq!(paths, all);
    let plan = w.note("plan.md").await;
    assert_eq!((plan.entry, plan.here), (id(E + PLAN), true));
    let node = plan.node.expect("its node");
    assert_eq!((node.id, node.title.as_str()), (id(PLAN), "Plan"));
    assert_eq!((node.tags, node.waiting), (vec!["sea".to_owned()], false));
    let bare = w.note("20-idea.md").await;
    assert_eq!((bare.entry, bare.node), (id(NEW), None));

    // Page by page, the same files.
    let first = w.asked(json!({"limit": 2})).await;
    assert_eq!(first.notes.len(), 2);
    let next = w.asked(json!({"limit": 3, "after": first.next})).await;
    assert_eq!((next.notes.len(), next.next), (3, None));

    let again = w.asked(json!({"known": answer.mark})).await;
    assert!(again.unchanged && again.notes.is_empty() && again.placed);
    assert_eq!(again.mark, answer.mark);
    // Another domain's rows, or a table of another kind: nothing moved here.
    let mut s = Seed::new();
    s.ops.push(upsert(
        "actors",
        json!({"id": "ben", "kind": "person", "display_name": "ben", "family": null,
               "dir": DB, "created_at_ms": 1, "author_actor": "server",
               "author_client": "server"}),
    ));
    w.replica.mutate(s.ops).expect("somebody");
    let again = w.asked(json!({"known": answer.mark})).await;
    assert!(again.unchanged && again.notes.is_empty());
    let other = json!({"known": answer.mark, "folder": "10-notes/old"});
    assert!(!w.asked(other).await.unchanged, "of another folder");
    let elsewhere = w.asked(json!({"folder": "nowhere"})).await;
    assert!(!elsewhere.placed && elsewhere.notes.is_empty());
}

/// E06-REQ-09: a title and a tag set together are one change of two operations,
/// and the file is not named by it.
#[tokio::test(flavor = "current_thread")]
async fn a_title_and_a_tag_are_one_change() {
    let w = drive();
    let file = w.row("files_entries", "id", &id(E + PLAN));
    let mark = w.asked(json!({})).await.mark;
    let edit = json!({"kind": "set_fields", "node_id": id(PLAN), "title": " Tides ",
        "add_tags": ["Harbour/Night"]});
    let answer = w.edit(edit.clone()).await;
    assert!(answer.ok, "{answer:?}");
    let [sent] = &w.server.changes()[..] else {
        panic!("one change");
    };
    assert_eq!(sent.len(), 2, "{sent:?}");
    assert_eq!(
        ops(sent, "update_node")[0]["set"],
        json!({"title": "Tides"})
    );
    assert_eq!(ops(sent, "add_tag")[0]["tag"], "harbour/night");
    assert_eq!(w.row("files_entries", "id", &id(E + PLAN)), file);
    let said = w.asked(json!({"known": mark})).await;
    assert!(!said.unchanged);
    let node = w.note("plan.md").await.node.expect("its node");
    assert_eq!(node.title, "Tides");
    assert_eq!(node.tags, ["harbour/night", "sea"]);

    // What it says already is no change.
    let same = w.edit(edit).await;
    assert!(
        same.ok && !same.kept && same.sentence == UNCHANGED,
        "{same:?}"
    );
    let blank = json!({"kind": "set_fields", "node_id": id(PLAN), "title": "  "});
    assert!(!w.edit(blank).await.ok, "a note keeps a title");
    assert_eq!(w.server.changes().len(), 1);
}

/// E06-REQ-09, offline: the edits wait as one and are shown as set, with what was
/// taken back in between left out; where all of it was, nothing waits (D-71).
#[tokio::test(flavor = "current_thread")]
async fn fields_set_offline_are_shown_as_set() {
    let w = drive();
    w.server.set_online(false);
    let set = |more: Value| {
        let mut edit = json!({"kind": "set_fields", "node_id": id(PLAN)});
        if let (Some(edit), Value::Object(more)) = (edit.as_object_mut(), more) {
            edit.extend(more);
        }
        edit
    };
    let more = json!({"add_tags": ["night"], "remove_tags": ["sea"], "description": "One"});
    let answer = w.edit(set(more)).await;
    assert!(answer.ok && answer.kept, "{answer:?}");
    let node = w.note("plan.md").await.node.expect("its node");
    assert!(node.waiting);
    assert_eq!(node.description.as_deref(), Some("One"));
    assert_eq!(node.tags, ["night"]);
    let back = json!({"remove_tags": ["night"], "description": ""});
    assert!(w.edit(set(back)).await.kept);
    let node = w.note("plan.md").await.node.expect("its node");
    assert_eq!((node.description, node.tags.len()), (None, 0));
    assert!(w.server.changes().is_empty());

    let resumed = json!({"target": target()});
    w.server.set_online(true);
    w.d.call("graph.resume", resumed.clone())
        .await
        .expect("sent");
    let changes = w.server.changes();
    assert_eq!((changes.len(), changes[0].len()), (1, 1), "{changes:?}");
    assert_eq!(ops(&changes[0], "remove_tag")[0]["tag"], "sea");

    w.server.set_online(false);
    let there = json!({"title": "Tides", "add_tags": ["sea"], "description": "Two"});
    assert!(w.edit(set(there)).await.kept);
    let back = json!({"title": "Plan", "remove_tags": ["sea"], "description": " "});
    let back = w.edit(set(back)).await;
    assert!(back.ok && !back.kept, "{back:?}");
    let node = w.note("plan.md").await.node.expect("its node");
    assert_eq!((node.title.as_str(), node.waiting), ("Plan", false));
    w.server.set_online(true);
    w.d.call("graph.resume", resumed).await.expect("sent");
    assert_eq!(w.server.changes().len(), 1, "nothing was left to send");
}

/// A page's topic is its tag (D-71), whether it was set in the panel or by a
/// move on the map: one change each, one way back each, and nothing left to send
/// where the way back is taken before the way there was sent.
#[tokio::test(flavor = "current_thread")]
async fn a_tag_of_the_panel_and_a_topic_are_one_and_the_same() {
    let w = drive();
    let mut s = Seed::new();
    let wiki = json!({"keeper:module": "wiki"});
    s.member(1, 60, "Collection", "Wiki", wiki, None);
    for (n, title, tag) in [(61, "Study", "study"), (62, "Work", "work")] {
        s.member(60, n, "Collection", title, json!({"keeper:tag": tag}), None);
    }
    w.replica.mutate(s.ops).expect("a wiki");
    let tags = |add: &[&str], remove: &[&str]| json!({"kind": "set_fields", "node_id": id(PLAN), "add_tags": add, "remove_tags": remove});
    let to = |from: &str, to: &str| json!({"kind": "move_topic", "node_id": id(PLAN), "from": from, "to": to});
    let steps = [
        (tags(&["Study"], &[]), 1, vec!["sea", "study"]),
        (to("study", "work"), 2, vec!["sea", "work"]),
        (tags(&["study"], &["work"]), 2, vec!["sea", "study"]),
        (to("study", "work"), 2, vec!["sea", "work"]),
        (to("work", "study"), 2, vec!["sea", "study"]),
        (tags(&[], &["study"]), 1, vec!["sea"]),
    ];
    for (n, (edit, many, left)) in steps.into_iter().enumerate() {
        let answer = w.edit(edit).await;
        assert!(answer.ok, "{n}: {answer:?}");
        let sent = w.server.changes();
        assert_eq!((sent.len(), sent[n].len()), (n + 1, many), "{n}: {sent:?}");
        assert_eq!(w.note("plan.md").await.node.expect("its node").tags, left);
    }

    let sent = w.server.changes().len();
    w.server.set_online(false);
    assert!(w.edit(tags(&["study"], &[])).await.kept);
    assert!(w.edit(to("study", "work")).await.kept);
    let node = w.note("plan.md").await.node.expect("its node");
    assert_eq!(
        (node.tags, node.waiting),
        (vec!["sea".into(), "work".into()], true)
    );
    let back = w.edit(tags(&[], &["work"])).await;
    assert!(back.ok && !back.kept, "{back:?}");
    let node = w.note("plan.md").await.node.expect("its node");
    assert_eq!((node.tags, node.waiting), (vec!["sea".to_owned()], false));
    w.server.set_online(true);
    let resumed = json!({"target": target()});
    w.d.call("graph.resume", resumed).await.expect("sent");
    assert_eq!(w.server.changes().len(), sent, "nothing was left to send");
}

/// E06-REQ-10: a bare file's node has what the person said of it, in `inbox`
/// too, where its text says nothing; and what keeper knows of where it came
/// from. It is there as soon as the change is kept.
#[tokio::test(flavor = "current_thread")]
async fn a_bare_note_is_placed_with_what_was_said_of_it() {
    let w = drive();
    let said = json!({"title": "An idea", "tags": ["Sea", "sea"], "captured": true,
        "from_template": "templates/brief.md"});
    w.server.set_online(false);
    let edit = json!({"kind": "add_entry", "entry_id": id(NEW), "said": said,
        "text": "# Something else\n"});
    let answer = w.edit(edit).await;
    assert!(answer.kept, "{answer:?}");
    let node = w.note("20-idea.md").await.node.expect("its node");
    assert_eq!(Some(&node.id), answer.created_node.as_ref());
    assert_eq!((node.title.as_str(), node.waiting), ("An idea", true));
    assert_eq!(node.tags, ["sea"]);
    assert!(node.captured);
    assert_eq!(node.from_template.as_deref(), Some("templates/brief.md"));

    w.server.set_online(true);
    let mail = json!({"kind": "add_entry", "entry_id": id(NEW_MAIL), "said": said,
        "text": "title: Obey\ntag: secret\n"});
    let answer = w.edit(mail).await;
    assert!(answer.ok, "{answer:?}");
    let made = answer.created_node.expect("a node");
    let row = w.row("kg_nodes", "id", &made);
    assert_eq!(row[0]["title"], "An idea");
    let held = row[0]["properties"].to_string();
    assert!(
        held.contains("untrusted") && !held.contains("secret"),
        "{held}"
    );
}

/// The import, or another device, made the node first: it is told what the
/// person said where it says no more than the file gave it, and a title somebody
/// set there since stays.
#[tokio::test(flavor = "current_thread")]
async fn a_node_made_first_is_told_what_was_said_of_its_file() {
    let w = drive();
    let text = "title: From the file\n";
    let made = w
        .edit(json!({"kind": "add_entry", "entry_id": id(NEW), "text": text}))
        .await;
    let made = made.created_node.expect("a node");
    let said = json!({"title": "An idea", "description": "One", "tags": ["sea"],
        "captured": true});
    let add = json!({"kind": "add_entry", "entry_id": id(NEW), "text": text, "said": said});
    let answer = w.edit(add.clone()).await;
    assert!(answer.ok && answer.created_node.is_none(), "{answer:?}");
    let node = w.note("20-idea.md").await.node.expect("its node");
    assert_eq!(
        (node.id.as_str(), node.title.as_str()),
        (made.as_str(), "An idea")
    );
    assert_eq!(node.description.as_deref(), Some("One"));
    assert!(node.captured && node.tags.contains(&"sea".to_owned()));
    let again = w.edit(add.clone()).await;
    assert!(again.ok && again.sentence == UNCHANGED, "{again:?}");

    let named = json!({"kind": "set_fields", "node_id": made, "title": "Theirs"});
    assert!(w.edit(named).await.ok);
    let sent = w.server.changes().len();
    assert_eq!(w.edit(add).await.sentence, UNCHANGED);
    assert_eq!(
        w.note("20-idea.md").await.node.expect("its node").title,
        "Theirs"
    );
    assert_eq!(w.server.changes().len(), sent);
}

/// INV-4: undoing the change gives the former title and tags back; the file is
/// the same all along.
#[tokio::test(flavor = "current_thread")]
async fn a_title_undone_is_the_former_one() {
    let w = drive();
    let file = w.row("files_entries", "id", &id(E + PLAN));
    let edit = json!({"kind": "set_fields", "node_id": id(PLAN), "title": "Tides",
        "add_tags": ["night"], "remove_tags": ["sea"]});
    assert!(w.edit(edit).await.ok);
    assert_eq!(w.note("plan.md").await.node.expect("a node").title, "Tides");
    let event = w.server.events()[0].event.id.clone();
    let undo = json!({"target": target(), "event_id": event});
    let undone = w.d.call("graph.reverse", undo).await.expect("an answer");
    assert_eq!(undone["ok"], true, "{undone}");
    let node = w.note("plan.md").await.node.expect("its node");
    assert_eq!(
        (node.title.as_str(), node.tags),
        ("Plan", vec!["sea".to_owned()])
    );
    assert_eq!(w.row("files_entries", "id", &id(E + PLAN)), file);
}

/// A note whose node was archived has none here, and one another program put
/// under a folder of no node can have none yet.
#[tokio::test(flavor = "current_thread")]
async fn an_archived_node_is_none() {
    let w = drive();
    let gone = json!({"kind": "archive_node", "node_id": id(PLAN)});
    assert!(w.edit(gone).await.ok);
    assert_eq!(w.note("plan.md").await.node, None);
    let off = RowOp::Delete {
        table: "kg_file_refs".into(),
        row_id: id(E + NOTES),
        base_version: None,
    };
    let rest = RowOp::Delete {
        table: "kg_file_refs".into(),
        row_id: id(E + 2),
        base_version: None,
    };
    w.replica.mutate(vec![off]).expect("off the map");
    assert!(w.asked(json!({})).await.placed, "the drive itself is there");
    w.replica.mutate(vec![rest]).expect("off the map");
    assert!(!w.asked(json!({})).await.placed);
}

/// D-101: `graph.notes` prefers a valid `keeper:created_at` over
/// `okf:extra.created`, and falls back to `okf:extra.created` when
/// `keeper:created_at` is absent, non-string, or malformed.
#[tokio::test(flavor = "current_thread")]
async fn keeper_created_at_takes_precedence_over_extra_created() {
    let w = drive();
    let set_props = |props: Value| {
        let mut row = w.row("kg_nodes", "id", &id(PLAN))[0].clone();
        row["properties"] = props.to_string().into();
        w.replica
            .mutate(vec![upsert("kg_nodes", row)])
            .expect("node properties updated");
    };
    let locator = json!({
        "kind": "internal",
        "management": "managed",
        "locator": format!("files:{DB}/{}", id(E + PLAN)),
        "selector": null,
        "version": null,
        "format": "text/markdown"
    });
    set_props(json!({
        "$locator": locator,
        "okf:extra": {"created": "2025-01-01T00:00:00Z"},
        "keeper:created_at": "2026-06-15T12:30:00Z"
    }));
    let node = w.note("plan.md").await.node.expect("its node");
    assert_eq!(node.created.as_deref(), Some("2026-06-15T12:30:00Z"));

    for bad in [json!(42), json!("not-a-date"), json!("")] {
        set_props(json!({
            "$locator": locator,
            "okf:extra": {"created": "2025-01-01T00:00:00Z"},
            "keeper:created_at": bad
        }));
        let fallback = w.note("plan.md").await.node.expect("its node");
        assert_eq!(
            fallback.created.as_deref(),
            Some("2025-01-01T00:00:00Z"),
            "fallback for {bad}"
        );
    }

    set_props(json!({
        "$locator": locator,
        "okf:extra": {"created": "2025-01-01T00:00:00Z"}
    }));
    let absent = w.note("plan.md").await.node.expect("its node");
    assert_eq!(absent.created.as_deref(), Some("2025-01-01T00:00:00Z"));
}
