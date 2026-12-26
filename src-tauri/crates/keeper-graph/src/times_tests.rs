//! When a node was made and last changed, and by whom (`graph.view_node`'s
//! `times`, D-110), over a real on-disk replica through the real dispatcher.

use std::sync::Arc;

use keeper_graph_api::GraphWriter::{self, Agent, Me, Person, Tool};
use keeper_ports::{Replica, RowOp};
use keeper_replica::SyncularReplica;
use serde_json::{json, Value};
use tempfile::tempdir;

use crate::river_tests::{dispatcher, id, open, target, upsert, Seed, DB};

const ROOT: u32 = 1;
const FOLDER: u32 = 2;
const WALK: u32 = 3;
/// The entry of node `n` is `n` more than this.
const ENTRY: u32 = 5_000;
const DAY: i64 = 86_400_000;
/// 2026-12-01T00:00:00Z.
const T0: i64 = 1_796_083_200_000;

/// The id of an event of the moment `at`, as the server mints it.
fn at(at: i64) -> String {
    let ms = u64::try_from(at).expect("after 1970");
    ulid::Ulid::from_parts(ms, 7).to_string()
}

/// Who an event is of: its actor, origin and basis.
type By = (&'static str, &'static str, Value);

fn direct(actor: &'static str) -> By {
    (actor, "human", json!({"basis": "direct"}))
}

/// The event taken at `taken`, of the graph or of the drives.
fn event(table: &str, taken: i64, (actor, origin, basis): By) -> RowOp {
    let mut row = json!({
        "id": at(taken), "descriptor": "d", "request_id": at(taken), "request_digest": "d",
        "actor_id": actor, "client_id": "c", "origin_class": origin, "origin_actor": null,
        "origin_chain": null, "context_id": null, "approval_basis": basis.to_string(),
        "reverses_event_id": null, "event_time_ms": T0 - 900 * DAY, "recorded_at_ms": taken,
        "op_count": 1, "delta_digest": "d", "author_actor": "server", "author_client": "server",
    });
    let more = if table == "kg_events" {
        json!({"graph": DB, "graph_seq": taken.to_string()})
    } else {
        json!({"domain": DB, "seq": taken.to_string(), "page_key": "p", "approval_id": null,
            "proposal_id": null, "change_set_id": null, "job_id": null, "job_ordinal": null,
            "job_attempt_id": null})
    };
    let row_map = row.as_object_mut().expect("an object");
    row_map.extend(more.as_object().expect("an object").clone());
    upsert(table, row)
}

/// The entry of node `n`, made and changed at these moments.
fn entry(n: u32, kind: &str, first: i64, last: i64) -> RowOp {
    upsert(
        "files_entries",
        json!({
            "id": id(ENTRY + n), "domain": DB, "drive_key": format!("{DB}/main"),
            "parent_id": id(ENTRY), "name": format!("e{n}"), "name_fold": format!("e{n}"),
            "kind": kind, "content_id": null, "size": null, "media_type": null,
            // Never read for a date.
            "mtime_ms": T0 - 700 * DAY, "mode": "normal", "revision": "1", "lifecycle": "live",
            "created_event_id": at(first), "updated_event_id": at(last), "updated_seq": "1",
            "author_actor": "ana", "author_client": "c",
        }),
    )
}

/// The node `n`, a file, a folder or neither, made and changed at these moments.
fn node(n: u32, stands: &str, more: Value, first: i64, last: i64) -> RowOp {
    let locator = format!("files:{DB}/{}", id(ENTRY + n));
    let (kind, mut properties) = match stands {
        "file" => (
            "Resource",
            json!({"$locator": {"kind": "internal", "management": "managed", "locator": locator,
                "selector": null, "version": null, "format": "markdown"}}),
        ),
        "dir" => ("Collection", json!({"okf:directory": locator})),
        _ => ("Resource", json!({})),
    };
    let held = properties.as_object_mut().expect("an object");
    held.extend(more.as_object().expect("an object").clone());
    upsert(
        "kg_nodes",
        json!({
            "graph": DB, "author_actor": "server", "author_client": "server", "id": id(n),
            "kind": kind, "title": "Harbor walk", "description": null,
            "description_source_id": null, "properties": properties.to_string(),
            "lifecycle": "active", "merged_into_id": null, "revision": "1",
            "lifecycle_revision": "1", "created_event_id": at(first), "updated_event_id": at(last),
        }),
    )
}

struct World {
    dir: tempfile::TempDir,
    replica: Arc<SyncularReplica>,
    d: keeper_runtime::LocalDispatcher,
}

impl World {
    /// A drive's root and a folder in it, the people and programs of the
    /// domain, and `rows`.
    fn with(rows: Vec<RowOp>) -> Self {
        let dir = tempdir().expect("dir");
        let replica = open(dir.path());
        let mut seed = Seed::new();
        let profile = json!({"okf:profile_version": 3});
        seed.node(ROOT, "Collection", "Drive", profile);
        seed.member(ROOT, FOLDER, "Collection", "Notes", json!({}), Some("a"));
        for (actor, kind) in [
            ("ana", "person"),
            ("them", "person"),
            ("robin", "agent"),
            ("crane", "tool"),
        ] {
            seed.ops.push(upsert(
                "actors",
                json!({"id": actor, "kind": kind, "display_name": actor, "family": null,
                    "dir": DB, "created_at_ms": 1, "author_actor": "server",
                    "author_client": "server"}),
            ));
        }
        seed.ops.extend(rows);
        seed.edge("contains", FOLDER, WALK, json!({}));
        replica.mutate(seed.ops).expect("rows");
        let d = dispatcher(dir.path(), &replica);
        Self { dir, replica, d }
    }

    async fn view(&self, node: &str) -> Value {
        let input = json!({"target": target(), "node": node});
        self.d.call("graph.view_node", input).await.expect("a node")
    }

    async fn times(&self) -> Value {
        self.view(&id(WALK)).await["times"].clone()
    }
}

/// E01-REQ-10: a file made in event 1 and changed in event 3; a folder the same.
#[tokio::test(flavor = "current_thread")]
async fn a_file_and_a_folder_say_when_they_were_made_and_changed() {
    for stands in ["file", "dir"] {
        let w = World::with(vec![
            entry(WALK, stands, T0, T0 + 3 * DAY),
            node(WALK, stands, json!({}), T0 + 5, T0 + 5),
            event("files_events", T0, direct("ana")),
            event("files_events", T0 + 2 * DAY, direct("them")),
            event("files_events", T0 + 3 * DAY, direct("them")),
            event("kg_events", T0 + 5, direct("ana")),
        ]);
        assert_eq!(
            w.times().await,
            json!({"created_ms": T0, "changed_ms": T0 + 3 * DAY, "created_by": "me",
                "changed_by": "person"}),
            "{stands}"
        );
    }
}

/// E01-REQ-10: the date the document says wins, and nobody is said to have made
/// it then; one that is no moment says nothing. `keeper:modified_at` is not read.
#[tokio::test(flavor = "current_thread")]
async fn the_date_a_document_says_is_when_it_was_made() {
    let cases = [
        (json!("2019-05-04T10:00:00+02:00"), Some(1_556_956_800_000)),
        (json!("2019-05-04T08:00:00.250Z"), Some(1_556_956_800_250)),
        (json!("1954-05-04T08:00:00Z"), Some(-494_265_600_000)),
        (json!("2019-05-04"), None),
        (json!("2019-02-30T08:00:00Z"), None),
        (json!(1_556_956_800_000_i64), None),
    ];
    for (said, moment) in cases {
        let dates =
            json!({"keeper:created_at": said, "keeper:modified_at": "2031-01-01T00:00:00Z"});
        let w = World::with(vec![
            entry(WALK, "file", T0, T0),
            node(WALK, "file", dates, T0 + 5, T0 + 5),
            event("files_events", T0, direct("ana")),
            event("kg_events", T0 + 5, direct("ana")),
        ]);
        let mut expected = json!({"created_ms": moment.unwrap_or(T0), "changed_ms": T0 + 5,
            "changed_by": "me"});
        if moment.is_none() {
            expected["created_by"] = json!("me");
        }
        assert_eq!(w.times().await, expected, "{said}");
    }
    // It is known where the file's entry is not.
    let said = json!({"keeper:created_at": "2019-05-04T08:00:00Z"});
    let w = World::with(vec![node(WALK, "file", said, T0, T0)]);
    assert_eq!(
        w.times().await,
        json!({"created_ms": 1_556_956_800_000_i64})
    );
}

/// E01-REQ-11: the later of the file's last change and the node's, with its writer.
#[tokio::test(flavor = "current_thread")]
async fn the_last_change_is_the_later_of_the_files_and_the_nodes() {
    let (first, later, last) = (T0, T0 + DAY, T0 + 2 * DAY);
    for (case, file, graph, changed, by) in [
        ("the file alone", last, first + 1, last, "person"),
        ("the node alone", first, last, last, "me"),
        ("both, the file last", last, later, last, "person"),
        ("both, the node last", later, last, last, "me"),
        ("both in one moment", last, last, last, "person"),
    ] {
        let mut rows = vec![
            entry(WALK, "file", first, file),
            node(WALK, "file", json!({}), first + 1, graph),
            event("files_events", first, direct("them")),
            event("kg_events", first + 1, direct("ana")),
        ];
        if file != first {
            rows.push(event("files_events", file, direct("them")));
        }
        if graph != first + 1 {
            rows.push(event("kg_events", graph, direct("ana")));
        }
        let times = World::with(rows).times().await;
        assert_eq!(times["created_ms"], first, "{case}");
        assert_eq!(times["changed_ms"], changed, "{case}");
        assert_eq!(times["changed_by"], by, "{case}");
    }
}

/// A node of the graph alone has its own events and no other.
#[tokio::test(flavor = "current_thread")]
async fn a_node_of_the_graph_alone_goes_by_its_own_events() {
    let w = World::with(vec![
        node(WALK, "graph", json!({}), T0, T0 + DAY),
        event("kg_events", T0, direct("them")),
        event("kg_events", T0 + DAY, direct("ana")),
        // Another node's, later.
        event("kg_events", T0 + 9 * DAY, direct("ana")),
    ]);
    assert_eq!(
        w.times().await,
        json!({"created_ms": T0, "changed_ms": T0 + DAY, "created_by": "person",
            "changed_by": "me"})
    );
}

/// E01-REQ-12: whose an event is, of the drives and of the graph; nothing where
/// the history does not say.
#[tokio::test(flavor = "current_thread")]
async fn each_date_says_whose_it_was() {
    let grant = || json!({"basis": "grant"});
    let cases: [(By, Option<GraphWriter>); 9] = [
        (direct("ana"), Some(Me)),
        (direct("them"), Some(Person)),
        (("robin", "agent", grant()), Some(Agent)),
        (("crane", "agent", grant()), Some(Tool)),
        (("crane", "tool", grant()), Some(Tool)),
        (("crane", "job", grant()), Some(Tool)),
        (
            (
                "ana",
                "human",
                json!({"basis": "proposal", "proposer_actor": "robin"}),
            ),
            Some(Agent),
        ),
        (("ana", "import", json!({"basis": "import"})), None),
        (("ana", "human", Value::Null), None),
    ];
    for (by, whose) in cases {
        for table in ["files_events", "kg_events"] {
            // The other event of the two is in the middle.
            let (first, middle, last) = (T0, T0 + DAY, T0 + 2 * DAY);
            let of_the_drive = table == "files_events";
            let (file, graph) = if of_the_drive {
                ((first, last), (middle, middle))
            } else {
                ((middle, middle), (first, last))
            };
            let other = if of_the_drive {
                "kg_events"
            } else {
                "files_events"
            };
            let w = World::with(vec![
                entry(WALK, "file", file.0, file.1),
                node(WALK, "file", json!({}), graph.0, graph.1),
                event(table, first, by.clone()),
                event(table, last, by.clone()),
                event(other, middle, direct("ana")),
            ]);
            let times = w.times().await;
            let whose = json!(whose);
            assert_eq!(times["created_by"], whose, "{table} {by:?}");
            assert_eq!(times["changed_by"], whose, "{table} {by:?}");
            assert_eq!(times["created_ms"], first, "{table} {by:?}");
            assert_eq!(times["changed_ms"], last, "{table} {by:?}");
        }
    }
}

/// E01-REQ-13: an event whose row is not on this device is told by the time in
/// its id, which is the server's, and names nobody. No `mtime_ms` stands in.
#[tokio::test(flavor = "current_thread")]
async fn an_event_that_is_not_here_says_when_and_not_whose() {
    let (first, made, last) = (T0, T0 + 5, T0 + 2 * DAY);
    let file = || {
        vec![
            entry(WALK, "file", first, last),
            node(WALK, "file", json!({}), made, made),
            event("kg_events", made, direct("ana")),
        ]
    };
    // As every device has it today: none of the file's events is here.
    let expected = json!({"created_ms": first, "changed_ms": last});
    assert_eq!(World::with(file()).times().await, expected);
    // The last one alone is here, then the first one alone.
    let mut rows = file();
    rows.push(event("files_events", last, direct("ana")));
    let expected = json!({"created_ms": first, "changed_ms": last, "changed_by": "me"});
    assert_eq!(World::with(rows).times().await, expected);
    let mut rows = file();
    rows.push(event("files_events", first, direct("ana")));
    let expected = json!({"created_ms": first, "changed_ms": last, "created_by": "me"});
    assert_eq!(World::with(rows).times().await, expected);
    // The node changed after its file, and that event is here.
    let w = World::with(vec![
        entry(WALK, "file", first, last),
        node(WALK, "file", json!({}), made, last + 1),
        event("kg_events", made, direct("ana")),
        event("kg_events", last + 1, direct("ana")),
    ]);
    let expected = json!({"created_ms": first, "changed_ms": last + 1, "changed_by": "me"});
    assert_eq!(w.times().await, expected);
    // Of two in one moment the file's counts, so the node's names nobody.
    let w = World::with(vec![
        entry(WALK, "file", first, first),
        node(WALK, "file", json!({}), first, first),
        event("kg_events", first, direct("ana")),
    ]);
    let expected = json!({"created_ms": first, "changed_ms": first});
    assert_eq!(w.times().await, expected);
    // A node of the graph alone, on a device without the graph's history.
    let w = World::with(vec![node(WALK, "graph", json!({}), first, last)]);
    let expected = json!({"created_ms": first, "changed_ms": last});
    assert_eq!(w.times().await, expected);
}

/// E01-REQ-13: the entry the node names is not here, though the node's events
/// are: nobody can say how old the file is.
#[tokio::test(flavor = "current_thread")]
async fn a_file_whose_entry_is_not_here_has_no_dates() {
    let w = World::with(vec![
        node(WALK, "file", json!({}), T0, T0 + DAY),
        event("kg_events", T0, direct("ana")),
        event("kg_events", T0 + DAY, direct("ana")),
    ]);
    assert_eq!(w.times().await, json!({}));
}

/// E01-REQ-13: an event that is not here and whose id is no ULID has no time.
#[tokio::test(flavor = "current_thread")]
async fn an_event_without_a_time_leaves_the_date_unsaid() {
    let w = World::with(Vec::new());
    // The fixture's own nodes name the event `e`, which is nowhere.
    assert_eq!(w.view(&id(FOLDER)).await["times"], json!({}));
}

/// A waiting edit moves no date, not even where it says one, and a node that
/// only such an edit makes has none.
#[tokio::test(flavor = "current_thread")]
async fn an_edit_that_waits_moves_no_date() {
    use crate::protocol::file_ref::EntryKind;
    use crate::ui::{keep, plan, Graph, Overlay};
    use keeper_graph_api::GraphEditVm;

    let w = World::with(vec![
        node(WALK, "graph", json!({}), T0, T0 + DAY),
        event("kg_events", T0, direct("ana")),
        event("kg_events", T0 + DAY, direct("ana")),
    ]);
    let before = w.times().await;
    let edits = [
        json!({"kind": "set_property", "node_id": id(WALK), "key": "okf:status",
            "value": {"kind": "text", "value": "reviewed"}}),
        json!({"kind": "connect", "node_id": id(FOLDER), "relation": "contains",
            "outgoing": true, "target": {"kind": "new", "title": "Tide tables", "node_kind": "Resource",
            "address": "https://example.org/tides"}}),
    ];
    let mut made = None;
    let mut next = 800;
    for edit in edits {
        let edit: GraphEditVm = serde_json::from_value(edit).expect("an edit");
        let planned = {
            let graph = Graph::new(w.replica.as_ref(), DB);
            let mut mint = || {
                next += 1;
                id(next)
            };
            let entry = |_: &str| Some(EntryKind::File);
            plan(&graph, &Overlay::empty(), &edit, &entry, &mut mint).expect("planned")
        };
        let offline = keeper_ports::LinkState::Offline;
        let kept = keep(&planned, offline, &target(), |op, input| {
            w.d.call(op, input)
        })
        .await;
        assert!(kept.kept, "{}", kept.sentence);
        made = kept.created_node;
    }
    assert!(crate::ui::queue_file(w.dir.path(), DB).exists());
    let view = w.view(&id(WALK)).await;
    let waits = |p: &Value| p["key"] == "okf:status" && p["pending"] == "setting";
    let properties = view["properties"].as_array().expect("properties");
    assert!(properties.iter().any(waits), "{properties:?}");
    assert_eq!(view["times"], before);
    let new = w.view(&made.expect("a new node")).await;
    assert_eq!(new["node_revision"], Value::Null);
    assert_eq!(new.get("times"), None);
}

/// Every row is read by its key, whatever the history holds.
#[test]
fn the_dates_are_read_by_key() {
    let dir = tempdir().expect("dir");
    let replica = open(dir.path());
    for sql in [
        crate::times::NODE,
        crate::times::ENTRY,
        crate::times::NODE_EVENT,
        crate::times::ENTRY_EVENT,
    ] {
        let plan = replica
            .query(
                &format!("EXPLAIN QUERY PLAN {sql}"),
                &[json!(id(1)), json!(DB)],
            )
            .expect("a plan");
        let steps: Vec<&str> = plan
            .iter()
            .filter_map(|row| row.get("detail").and_then(Value::as_str))
            .collect();
        assert!(
            steps.iter().all(|step| step.contains("(id=?)")) && steps.len() == 1,
            "{sql}: {steps:?}"
        );
    }
}

/// A frame of the map says nothing of it.
#[tokio::test(flavor = "current_thread")]
async fn a_frame_has_no_times() {
    let w = World::with(vec![
        node(WALK, "graph", json!({}), T0, T0),
        event("kg_events", T0, direct("ana")),
    ]);
    let input = json!({"target": target(), "layout": "journey", "focus": id(FOLDER),
        "selected": id(WALK)});
    let frame = w.d.call("graph.river", input).await.expect("a frame");
    let text = frame.to_string();
    assert!(text.contains("Harbor walk"), "{text}");
    for word in ["times", "created_ms", "changed_ms"] {
        assert!(!text.contains(&format!("\"{word}\"")), "{word}");
    }
}
