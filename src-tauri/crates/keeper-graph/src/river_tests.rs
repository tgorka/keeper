//! The river journey's reads (story 1.1 of the journey graph view
//! operations, RJ/AD-3) over a real on-disk replica seeded as a sync leaves
//! it on a device, through the real dispatcher. The fixture is fictional
//! and shaped like the brief: `tgdrive` with 15 collections, Notes with 11
//! collections and 47 entries, Journal with 5 years and 12 entries, 2026
//! with 32 entries, and a Harbor walk three documents link to.

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock};

use keeper_graph_api::{
    GraphLock, GraphRiverFrameVm, GraphRiverLayout, GraphRiverPriority, GraphRiverRole,
    GraphStandsFor, GraphStoneMode, GraphViewNodeVm,
};
use keeper_ports::{Replica, ReplicaSpec, RowOp, Source};
use keeper_replica::SyncularReplica;
use keeper_runtime_api::{ErrorCode, OpError, Reply};
use serde_json::{json, Map, Value};
use tempfile::tempdir;

use crate::module::{DomainBinding, GraphConfig, GraphModule};
use crate::protocol::assertion;
use crate::protocol::generated::MODEL_NAME;

pub(crate) const DB: &str = "tgdrive";
pub(crate) const SERVER: &str = "https://hq.example";

// ── fixture ────────────────────────────────────────────────────────────

pub(crate) fn id(n: u32) -> String {
    format!("01JF{n:022}")
}

pub(crate) fn obj(value: Value) -> Map<String, Value> {
    match value {
        Value::Object(map) => map,
        other => panic!("expected JSON object, got {other}"),
    }
}

pub(crate) fn upsert(table: &str, values: Value) -> RowOp {
    RowOp::Upsert {
        table: table.to_owned(),
        values: obj(values),
        base_version: None,
    }
}

pub(crate) fn node(n: u32, kind: &str, title: &str, properties: Value) -> RowOp {
    upsert(
        "kg_nodes",
        json!({
            "graph": DB, "author_actor": "server", "author_client": "server",
            "id": id(n), "kind": kind, "title": title, "description": null,
            "description_source_id": null, "properties": properties.to_string(),
            "lifecycle": "active", "merged_into_id": null, "revision": "1",
            "lifecycle_revision": "1", "created_event_id": "e", "updated_event_id": "e",
        }),
    )
}

pub(crate) fn edge(n: u32, relation: &str, from: u32, to: u32, properties: Value) -> RowOp {
    upsert(
        "kg_edges",
        json!({
            "graph": DB, "author_actor": "server", "author_client": "server",
            "id": id(n), "from_id": id(from), "to_id": id(to), "type": relation,
            "properties": properties.to_string(), "lifecycle": "active", "revision": "1",
            "created_event_id": "e", "updated_event_id": "e",
        }),
    )
}

/// Builds the fixture's rows: nodes, and edges numbered from 100 000.
pub(crate) struct Seed {
    pub(crate) ops: Vec<RowOp>,
    next_edge: u32,
}

impl Seed {
    pub(crate) fn new() -> Self {
        Self {
            ops: Vec::new(),
            next_edge: 100_000,
        }
    }

    pub(crate) fn node(&mut self, n: u32, kind: &str, title: &str, properties: Value) {
        self.ops.push(node(n, kind, title, properties));
    }

    pub(crate) fn edge(&mut self, relation: &str, from: u32, to: u32, properties: Value) {
        self.next_edge += 1;
        self.ops
            .push(edge(self.next_edge, relation, from, to, properties));
    }

    /// A member `n` of `owner` at order key `key` (none when `None`).
    pub(crate) fn member(
        &mut self,
        owner: u32,
        n: u32,
        kind: &str,
        title: &str,
        props: Value,
        key: Option<&str>,
    ) {
        self.node(n, kind, title, props);
        let properties = key.map_or_else(|| json!({}), |key| json!({"order_key": key}));
        self.edge("contains", owner, n, properties);
    }

    /// Tag `tag`, whose text is `text`, on each of `nodes`.
    pub(crate) fn tag(&mut self, tag: u32, text: &str, nodes: &[u32]) {
        self.ops.push(upsert(
            "kg_tags",
            json!({"graph": DB, "id": id(tag), "text": text, "label": null, "revision": "1",
                   "created_event_id": "e", "updated_event_id": "e",
                   "author_actor": "server", "author_client": "server"}),
        ));
        for n in nodes {
            self.next_edge += 1;
            self.ops.push(upsert(
                "kg_node_tags",
                json!({"graph": DB, "id": id(self.next_edge), "node_id": id(*n),
                       "tag_id": id(tag), "created_event_id": "e",
                       "author_actor": "server", "author_client": "server"}),
            ));
        }
    }
}

const ROOT: u32 = 1;
const NOTES: u32 = 2;
const AGENTS: u32 = 3;
const JOURNAL: u32 = 4;
const WORK: u32 = 5;
const STUDY: u32 = 6;
const EVENTS: u32 = 7;
const Y2026: u32 = 8;
const SESSIONS: u32 = 9;
const RECIPES: u32 = 30;
const TRAVEL: u32 = 31;
const INBOX: u32 = 32;
const HARBOR: u32 = 300;
const WINTER: u32 = 301;
const PILOT: u32 = 302;
const JETTY: u32 = 303;
const SESSION_LOG: u32 = 600;
const CLIENT_CALL: u32 = 601;
const FESTIVAL: u32 = 602;
const BIG: u32 = 700;

fn numbered(n: u8) -> Value {
    json!({"keeper:priority": n})
}

/// The brief-shaped graph.
fn seeded(replica: &SyncularReplica) {
    let mut s = Seed::new();
    s.node(
        ROOT,
        "Collection",
        "tgdrive",
        json!({"okf:profile_version": 2}),
    );
    // 15 root collections: Notes and Agents high, four low, nine normal.
    s.member(ROOT, NOTES, "Collection", "Notes", numbered(10), Some("a0"));
    s.member(
        ROOT,
        AGENTS,
        "Collection",
        "Agents",
        numbered(20),
        Some("a1"),
    );
    for i in 0..13u32 {
        let props = if i < 4 { numbered(90) } else { json!({}) };
        let key = format!("b{i:02}");
        s.member(
            ROOT,
            10 + i,
            "Collection",
            &format!("Root {i:02}"),
            props,
            Some(&key),
        );
    }
    // Notes: 11 collections (2 high, 5 normal, 4 low) and 47 entries.
    // Journal's stored view is not valid: it reads as the defaults.
    s.member(
        NOTES,
        JOURNAL,
        "Collection",
        "Journal",
        json!({"keeper:priority": 10,
               "okf:extra": {"keeper": {"view": {"mode": "fancy", "rows": "x", "sort": 7}}}}),
        Some("a1"),
    );
    s.member(NOTES, WORK, "Collection", "Work", numbered(25), Some("a0"));
    s.member(NOTES, STUDY, "Collection", "Study", json!({}), Some("b0"));
    s.member(
        NOTES,
        EVENTS,
        "Collection",
        "Events",
        numbered(50),
        Some("b1"),
    );
    s.member(
        NOTES,
        RECIPES,
        "Collection",
        "Recipes",
        json!({}),
        Some("c0"),
    );
    s.member(NOTES, TRAVEL, "Collection", "Travel", json!({}), Some("c1"));
    // No order key: last in the drive's order.
    s.member(NOTES, INBOX, "Collection", "Inbox", json!({}), None);
    for i in 0..4u32 {
        // Low, though first in the drive's order.
        s.member(
            NOTES,
            33 + i,
            "Collection",
            &format!("Old {i}"),
            numbered(95),
            Some("0"),
        );
    }
    for i in 0..47u32 {
        s.member(
            NOTES,
            1000 + i,
            "Resource",
            &format!("Note {i:02}"),
            json!({}),
            Some("z"),
        );
    }
    // Journal: 5 years (2026 first in the order) and 12 entries.
    s.member(
        JOURNAL,
        Y2026,
        "Collection",
        "2026",
        json!({"okf:extra": {"keeper": {"view": {"mode": "records", "rows": 4, "sort": "date"}}}}),
        Some("a0"),
    );
    for (i, year) in ["2025", "2024", "2023", "2022"].iter().enumerate() {
        let key = format!("a{}", i + 1);
        s.member(
            JOURNAL,
            40 + i as u32,
            "Collection",
            year,
            json!({}),
            Some(&key),
        );
    }
    for i in 0..12u32 {
        s.member(
            JOURNAL,
            1100 + i,
            "Resource",
            &format!("Day {i:02}"),
            json!({}),
            Some("z"),
        );
    }
    // 2026: 32 entries, the four newest named as in the brief.
    let named = [
        (HARBOR, "Harbor walk", "2026-12-18"),
        (WINTER, "Winter light", "2026-12-16"),
        (PILOT, "Pilot station", "2026-12-13"),
        (JETTY, "Jetty repairs", "2026-12-11"),
    ];
    for (n, title, date) in named {
        let mut props = obj(json!({"okf:extra": {"date": date}, "okf:status": "draft"}));
        if n == HARBOR {
            props.insert("keeper:priority".into(), json!(50));
            // Replaced by the priority: a value like any other.
            props.insert("okf:importance".into(), json!(90));
            props.insert(MODEL_NAME.into(), json!("m1"));
            props.insert(assertion::MEMBER.into(), json!({"status": "unverified"}));
            props.insert(
                "$locator".into(),
                json!({"kind": "internal", "management": "managed",
                       "locator": format!("files:{DB}/{}", id(5000)),
                       "selector": null, "version": null, "format": "markdown"}),
            );
        }
        s.member(Y2026, n, "Resource", title, Value::Object(props), Some("m"));
    }
    for i in 0..28u32 {
        let date = format!("2026-{:02}-{:02}", 1 + i % 11, 1 + i % 27);
        s.member(
            Y2026,
            400 + i,
            "Resource",
            &format!("Entry {i:02}"),
            json!({"okf:extra": {"date": date}}),
            Some("m"),
        );
    }
    // Sources of the Harbor walk's links, in three collections.
    s.member(
        AGENTS,
        SESSIONS,
        "Collection",
        "Session records",
        json!({}),
        Some("a0"),
    );
    for i in 0..5u32 {
        let key = format!("b{i}");
        s.member(
            AGENTS,
            50 + i,
            "Collection",
            &format!("Agent {i}"),
            json!({}),
            Some(&key),
        );
    }
    s.member(
        SESSIONS,
        SESSION_LOG,
        "Resource",
        "Session log 3",
        json!({}),
        Some("a"),
    );
    s.member(
        WORK,
        CLIENT_CALL,
        "Resource",
        "Client call",
        json!({}),
        Some("a"),
    );
    s.member(
        EVENTS,
        FESTIVAL,
        "Resource",
        "Festival notes",
        json!({}),
        Some("a"),
    );
    for from in [SESSION_LOG, CLIENT_CALL, FESTIVAL] {
        s.edge("okf:links_to", from, HARBOR, json!({}));
    }
    // A 97-entry collection under Study (E01-REQ-17).
    s.member(
        STUDY,
        BIG,
        "Collection",
        "Reading list",
        json!({"okf:extra": {"keeper": {"view": {"mode": "records", "rows": 8, "sort": "title"}}}}),
        Some("a"),
    );
    for i in 0..97u32 {
        s.member(
            BIG,
            2000 + i,
            "Resource",
            &format!("Book {i:02}"),
            json!({}),
            Some("m"),
        );
    }
    replica.mutate(s.ops).expect("seeded");
}

pub(crate) fn open(dir: &Path) -> Arc<SyncularReplica> {
    Arc::new(
        SyncularReplica::open(ReplicaSpec {
            database: DB.to_owned(),
            path: dir.join("graph.sqlite"),
            client_id: Some("dev1".to_owned()),
            link: None,
            units: Vec::new(),
            watch_presence: None,
        })
        .expect("opens"),
    )
}

pub(crate) fn dispatcher(
    state: &Path,
    replica: &Arc<SyncularReplica>,
) -> keeper_runtime::LocalDispatcher {
    let module = GraphModule::new(
        GraphConfig {
            state: state.to_path_buf(),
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
                replica: Arc::clone(replica) as Arc<dyn Replica>,
                actor: "ana".to_owned(),
                client: "dev1".to_owned(),
            }),
        }],
    );
    let info = keeper_runtime::AppInfo {
        version: "test".into(),
        build: "test".into(),
        snapshot_digest: String::new(),
        module_digests: std::collections::BTreeMap::new(),
        domains: Vec::new(),
        reserved_actions: Vec::new(),
    };
    let (_, dispatcher) =
        keeper_runtime::Runtime::build(info, vec![Arc::new(module)]).expect("starts");
    dispatcher
}

struct World {
    dir: tempfile::TempDir,
    _replica: Arc<SyncularReplica>,
    d: keeper_runtime::LocalDispatcher,
}

fn world() -> World {
    let dir = tempdir().expect("dir");
    let replica = open(dir.path());
    seeded(&replica);
    let d = dispatcher(dir.path(), &replica);
    World {
        dir,
        _replica: replica,
        d,
    }
}

pub(crate) fn target() -> Value {
    json!({"server": SERVER, "domain": DB})
}

impl World {
    async fn river(&self, mut input: Value) -> Reply {
        input["target"] = target();
        self.d.call("graph.river", input).await
    }

    async fn frame(&self, input: Value) -> GraphRiverFrameVm {
        let answer = self.river(input).await.expect("a frame");
        serde_json::from_value(answer).expect("a frame's shape")
    }

    async fn view(&self, node: &str) -> Reply {
        self.d
            .call("graph.view_node", json!({"target": target(), "node": node}))
            .await
    }
}

fn titles(nodes: impl IntoIterator<Item = String>, frame: &GraphRiverFrameVm) -> Vec<String> {
    nodes
        .into_iter()
        .map(|id| {
            frame
                .stones
                .iter()
                .find(|s| s.node.id == id)
                .map(|s| s.node.title.clone())
                .unwrap_or(id)
        })
        .collect()
}

fn stone(frame: &GraphRiverFrameVm, n: u32) -> &keeper_graph_api::GraphRiverStoneVm {
    frame
        .stones
        .iter()
        .find(|s| s.node.id == id(n))
        .unwrap_or_else(|| panic!("stone {n} drawn"))
}

pub(crate) fn unknown() -> OpError {
    OpError::new(ErrorCode::NotFound, "unknown_domain", "unknown_domain")
}

// ── E01-REQ-01 ─────────────────────────────────────────────────────────

/// E01-REQ-01: a focus's path from the root, and its parent.
#[tokio::test(flavor = "current_thread")]
async fn a_focus_frames_its_path_from_the_root() {
    let w = world();
    let frame = w.frame(json!({"focus": id(Y2026)})).await;
    let path: Vec<&str> = frame.path.iter().map(|n| n.title.as_str()).collect();
    assert_eq!(path, ["tgdrive", "Notes", "Journal", "2026"]);
    assert_eq!(frame.focus, id(Y2026));
    assert_eq!(frame.parent, Some(id(JOURNAL)));
    assert_eq!(stone(&frame, JOURNAL).role, GraphRiverRole::Parent);
    assert_eq!(stone(&frame, Y2026).role, GraphRiverRole::Current);
    assert_eq!(frame.domain, DB);
    assert_eq!(
        frame.path[3].link,
        format!("keeper://d/{DB}/node/{}", id(Y2026))
    );
    // The parent's `contains` edge to the current stone is drawn.
    assert!(frame
        .edges
        .iter()
        .any(|e| e.relation == "contains" && e.from == id(JOURNAL) && e.to == id(Y2026)));
}

/// E01-REQ-01: no focus is the root's frame, with no parent stone.
#[tokio::test(flavor = "current_thread")]
async fn no_focus_is_the_roots_frame_without_a_parent() {
    let w = world();
    let frame = w.frame(json!({})).await;
    assert_eq!(frame.focus, id(ROOT));
    assert_eq!(frame.parent, None);
    assert_eq!(frame.path.len(), 1);
    assert!(frame
        .stones
        .iter()
        .all(|s| s.role != GraphRiverRole::Parent));
    // "1–4 of 15 collections · 11 hidden by priority": Notes first.
    let bank = &frame.banks[0];
    assert_eq!(
        (bank.total, bank.stones.len(), bank.hidden_nodes),
        (15, 4, 11)
    );
    assert_eq!(bank.stones[0], id(NOTES));
    assert_eq!(bank.below_priority, 4);
}

// ── E01-REQ-02, E01-REQ-03 ─────────────────────────────────────────────

/// E01-REQ-02, E01-REQ-03 as amended by D-54: four child stones by priority,
/// lower first, those without one after them by title; the other seven
/// counted, the low four by priority.
#[tokio::test(flavor = "current_thread")]
async fn a_bank_orders_by_priority_then_sort_and_counts_the_hidden() {
    let w = world();
    let frame = w
        .frame(json!({"focus": id(NOTES), "budget": 9, "layout": "journey"}))
        .await;
    let bank = &frame.banks[0];
    assert_eq!(bank.owner, id(NOTES));
    assert_eq!(
        titles(bank.stones.clone(), &frame),
        ["Journal", "Work", "Events", "Inbox"]
    );
    assert_eq!(bank.hidden_nodes, 7);
    assert_eq!(bank.below_priority, 4);
    assert_eq!((bank.total, bank.first), (11, 0));
    assert_eq!(stone(&frame, WORK).node.priority, GraphRiverPriority::High);
    assert_eq!(stone(&frame, WORK).node.priority_number, Some(25));
    let inbox = &stone(&frame, INBOX).node;
    assert_eq!(inbox.priority, GraphRiverPriority::Normal);
    assert_eq!(inbox.priority_number, None);
    assert_eq!(stone(&frame, INBOX).bank, Some(id(NOTES)));
    assert!(frame.stones.len() <= 9);
    // The next page: the rest of those without a priority, by title.
    let next = w.frame(json!({"focus": id(NOTES), "page": 1})).await;
    assert_eq!(
        titles(next.banks[0].stones.clone(), &next),
        ["Recipes", "Study", "Travel"]
    );
    assert_eq!(next.banks[0].first, 4);
    // Low shown too: a high number is still before none.
    let all = w
        .frame(json!({"focus": id(NOTES), "page": 1, "min_priority": "low"}))
        .await;
    assert_eq!(
        titles(all.banks[0].stones.clone(), &all),
        ["Old 1", "Old 2", "Old 3", "Inbox"]
    );
    assert_eq!(all.banks[0].below_priority, 0);
    assert_eq!(
        all.stones
            .iter()
            .find(|s| s.node.title == "Old 1")
            .map(|s| s.node.priority),
        Some(GraphRiverPriority::Low)
    );
}

// ── E01-REQ-04 ─────────────────────────────────────────────────────────

/// E01-REQ-04: a `records` stone of 4 rows sorted by date lists the four
/// newest entries of 32; a stored view that is not valid reads as the
/// defaults.
#[tokio::test(flavor = "current_thread")]
async fn a_records_stone_lists_its_newest_rows() {
    let w = world();
    let frame = w.frame(json!({"focus": id(Y2026)})).await;
    let current = stone(&frame, Y2026);
    assert_eq!(current.view.mode, GraphStoneMode::Records);
    assert_eq!((current.view.rows, current.view.sort.as_str()), (4, "date"));
    assert!(current.view.stored);
    let rows: Vec<&str> = current.rows.iter().map(|r| r.node.title.as_str()).collect();
    assert_eq!(
        rows,
        [
            "Harbor walk",
            "Winter light",
            "Pilot station",
            "Jetty repairs"
        ]
    );
    assert_eq!(current.rows[0].node.date.as_deref(), Some("2026-12-18"));
    assert_eq!(current.rows[0].incoming, 3);
    assert_eq!((current.entries, current.collections), (32, 0));
    assert_eq!(current.hidden_nodes, 28);
    // Journal's stored view is not valid: Journey's defaults, and no sort
    // chosen, so it defaults to `updated` (missing timestamps tie-break by title).
    let journal = stone(&frame, JOURNAL);
    assert_eq!(journal.view.mode, GraphStoneMode::Names);
    assert_eq!(
        (journal.view.rows, journal.view.sort.as_str()),
        (2, "updated")
    );
    assert!(journal.view.stored && !journal.view.sort_chosen);
    assert_eq!(row_titles(&frame, JOURNAL), ["2022", "2023"]);
    assert_eq!(journal.rows.len(), 2);
    assert_eq!((journal.collections, journal.entries), (5, 12));
    // An override for every stone, clamped by the contract's bound.
    let wide = w
        .frame(json!({"focus": id(Y2026), "rows_per_stone": 6}))
        .await;
    assert_eq!(stone(&wide, Y2026).rows.len(), 6);
    let refused = w
        .river(json!({"focus": id(Y2026), "rows_per_stone": 99}))
        .await
        .expect_err("past graphRiverMaxRows");
    assert_eq!(refused.code, ErrorCode::InvalidArgument);
    let refused = w
        .river(json!({"budget": 17}))
        .await
        .expect_err("past graphRiverMaxStones");
    assert_eq!(refused.code, ErrorCode::InvalidArgument);
}

// ── E02-REQ-47 ─────────────────────────────────────────────────────────

/// E02-REQ-47: a Journey page holds the landscape's right-bank slots: five
/// at the bridge (Journal's five years), four without a `page_size`, and a
/// size past `JOURNEY_MAX_PAGE` (or zero) is refused.
#[tokio::test(flavor = "current_thread")]
async fn a_journey_page_holds_the_page_size_it_asks_for() {
    let w = world();
    let bridge = w.frame(json!({"focus": id(JOURNAL), "page_size": 5})).await;
    let bank = &bridge.banks[0];
    assert_eq!(bank.owner, id(JOURNAL));
    assert_eq!((bank.total, bank.stones.len()), (5, 5));
    assert_eq!(bank.hidden_nodes, 0);
    let default = w.frame(json!({"focus": id(JOURNAL)})).await;
    assert_eq!(default.banks[0].stones.len(), 4);
    assert_eq!(default.banks[0].hidden_nodes, 1);
    // The budget still bounds the page.
    let tight = w
        .frame(json!({"focus": id(JOURNAL), "page_size": 5, "budget": 4}))
        .await;
    assert_eq!(tight.banks[0].stones.len(), 2);
    for size in [0, 6] {
        let refused = w
            .river(json!({"focus": id(JOURNAL), "page_size": size}))
            .await
            .expect_err("outside 1 to 5");
        assert_eq!(refused.code, ErrorCode::InvalidArgument, "{size}");
        assert_eq!(refused.reason, "/page_size", "{refused:?}");
    }
}

/// LOW 8 (review): `compute` clamps `page_size` like the budget, so a frame
/// computed without the module's refusal (any other caller of
/// `river::frame`) never pages past the bridge's five slots.
#[tokio::test(flavor = "current_thread")]
async fn a_frame_clamps_a_page_size_past_five() {
    let w = world();
    let source = Source {
        database: DB.to_owned(),
        replica: Arc::clone(&w._replica) as Arc<dyn Replica>,
        actor: "ana".to_owned(),
        client: "dev1".to_owned(),
    };
    let input: keeper_graph_api::River =
        serde_json::from_value(json!({"target": target(), "focus": id(NOTES), "page_size": 9}))
            .expect("an input");
    let frame = crate::river::frame(&source, &input).expect("a frame");
    // Notes has eleven child collections and room for seven: five, never nine or seven.
    assert_eq!(frame.banks[0].stones.len(), 5);
}

/// E02-REQ-19: Chart's zoom stops set every stone's mode through the
/// frame's `mode`: at the root, `names` reads rows on stones whose default
/// is `title`, and `records` reads entry rows only.
#[tokio::test(flavor = "current_thread")]
async fn a_frame_mode_overrides_every_stones_view() {
    let w = world();
    let drive = w.frame(json!({"layout": "chart", "budget": 16})).await;
    assert!(drive
        .stones
        .iter()
        .all(|s| s.view.mode == GraphStoneMode::Title && s.rows.is_empty()));
    let names = w
        .frame(json!({"layout": "chart", "budget": 16, "mode": "names", "rows_per_stone": 2}))
        .await;
    assert!(names
        .stones
        .iter()
        .all(|s| s.view.mode == GraphStoneMode::Names));
    assert_eq!(row_titles(&names, NOTES), ["Journal", "Work"]);
    assert!(!stone(&names, ROOT).rows.is_empty());
    let records = w
        .frame(json!({"layout": "chart", "budget": 16, "mode": "records", "rows_per_stone": 4}))
        .await;
    assert!(records
        .stones
        .iter()
        .all(|s| s.view.mode == GraphStoneMode::Records));
    let notes = row_titles(&records, NOTES);
    assert_eq!(notes.len(), 4, "{notes:?}");
    assert!(records
        .stones
        .iter()
        .flat_map(|s| &s.rows)
        .all(|r| r.node.kind != "Collection"));
    // The root holds collections only: no entry rows.
    assert!(stone(&records, ROOT).rows.is_empty());
    // A Journey frame takes the override too.
    let journey = w.frame(json!({"focus": id(NOTES), "mode": "title"})).await;
    assert!(journey
        .stones
        .iter()
        .all(|s| s.view.mode == GraphStoneMode::Title));
}

// ── E01-REQ-05 ─────────────────────────────────────────────────────────

/// E01-REQ-05: Chart at 16 from the root, Notes and Agents unfolded: their
/// member collections are banks they own, within 16 stones.
#[tokio::test(flavor = "current_thread")]
async fn unfolding_in_chart_adds_banks_owned_by_the_unfolded() {
    let w = world();
    let frame = w
        .frame(json!({"layout": "chart", "budget": 16, "unfold": [id(NOTES), id(AGENTS)]}))
        .await;
    assert_eq!(frame.layout, GraphRiverLayout::Chart);
    assert!(frame.stones.len() <= 16, "{}", frame.stones.len());
    assert_eq!(frame.stones.len(), 16);
    let owners: Vec<&str> = frame.banks.iter().map(|b| b.owner.as_str()).collect();
    assert_eq!(owners, [id(ROOT), id(NOTES), id(AGENTS)]);
    assert!(stone(&frame, NOTES).unfolded && stone(&frame, AGENTS).unfolded);
    for bank in &frame.banks[1..] {
        assert!(!bank.stones.is_empty(), "{}", bank.owner);
        for member in &bank.stones {
            let s = frame
                .stones
                .iter()
                .find(|s| &s.node.id == member)
                .expect("drawn");
            assert_eq!(s.bank.as_deref(), Some(bank.owner.as_str()));
        }
    }
    // Round-robin: 13 stones after the current one and the two unfolded.
    let sizes: Vec<usize> = frame.banks.iter().map(|b| b.stones.len()).collect();
    assert_eq!(sizes, [2 + 5, 4, 4]);
    // Chart's default view is the title.
    assert!(frame
        .stones
        .iter()
        .all(|s| s.view.mode == GraphStoneMode::Title));
    // The unfolded stones stay shown at any budget.
    let tight = w
        .frame(json!({"layout": "chart", "budget": 3, "unfold": [id(NOTES), id(AGENTS)]}))
        .await;
    let drawn: Vec<&str> = tight.stones.iter().map(|s| s.node.title.as_str()).collect();
    assert_eq!(drawn, ["tgdrive", "Notes", "Agents"]);
    // Unfolding a stone that is not a member collection is ignored; Journey
    // never unfolds.
    let other = w
        .frame(json!({"layout": "chart", "budget": 16, "unfold": [id(JOURNAL)]}))
        .await;
    assert_eq!(other.banks.len(), 1);
    let journey = w.frame(json!({"unfold": [id(NOTES)]})).await;
    assert_eq!(journey.banks.len(), 1);
    assert!(journey.stones.iter().all(|s| !s.unfolded));
}

// ── E01-REQ-06 ─────────────────────────────────────────────────────────

/// E01-REQ-06: the selected Harbor walk (a leaf: framed in 2026, a row)
/// with three `okf:links_to`: three edges, three source stones with one row
/// each.
#[tokio::test(flavor = "current_thread")]
async fn a_selected_rows_incoming_links_bring_their_sources() {
    let w = world();
    let frame = w.frame(json!({"focus": id(HARBOR)})).await;
    assert_eq!(frame.focus, id(Y2026));
    assert_eq!(
        frame.selected.as_ref().map(|s| s.id.clone()),
        Some(id(HARBOR))
    );
    assert!(
        frame.stones.iter().all(|s| s.node.id != id(HARBOR)),
        "a leaf is never a stone"
    );
    assert!(stone(&frame, Y2026)
        .rows
        .iter()
        .any(|r| r.selected && r.node.id == id(HARBOR)));
    let links: Vec<_> = frame
        .edges
        .iter()
        .filter(|e| e.relation == "okf:links_to")
        .collect();
    assert_eq!(links.len(), 3);
    assert!(links
        .iter()
        .all(|e| e.to == id(HARBOR) && e.to_stone == id(Y2026)));
    let sources: Vec<_> = frame
        .stones
        .iter()
        .filter(|s| s.role == GraphRiverRole::Source)
        .collect();
    assert_eq!(sources.len(), 3);
    for source in &sources {
        assert_eq!(source.rows.len(), 1, "{}", source.node.title);
        assert!(links
            .iter()
            .any(|e| e.from == source.rows[0].node.id && e.from_stone == source.node.id));
    }
    let mut collections: Vec<&str> = sources.iter().map(|s| s.node.title.as_str()).collect();
    collections.sort_unstable();
    assert_eq!(collections, ["Events", "Session records", "Work"]);
    assert!(frame.stones.len() <= 9);
    assert_eq!(frame.hidden_nodes, 0);
    // Every link on a drawn node is drawn: none hidden.
    assert_eq!(stone(&frame, Y2026).hidden_edges, 0);
    assert_eq!(frame.hidden_edges, 0);
}

/// More than three source collections: the others are counted, with their
/// links.
#[tokio::test(flavor = "current_thread")]
async fn sources_past_three_are_counted_hidden() {
    let dir = tempdir().expect("dir");
    let replica = open(dir.path());
    seeded(&replica);
    let mut s = Seed::new();
    s.next_edge = 200_000;
    s.member(RECIPES, 610, "Resource", "Soup", json!({}), Some("a"));
    s.edge("okf:links_to", 610, HARBOR, json!({}));
    replica.mutate(s.ops).expect("more");
    let w = World {
        d: dispatcher(dir.path(), &replica),
        dir,
        _replica: replica,
    };
    let frame = w
        .frame(json!({"focus": id(Y2026), "selected": id(HARBOR)}))
        .await;
    let sources = frame
        .stones
        .iter()
        .filter(|s| s.role == GraphRiverRole::Source)
        .count();
    assert_eq!(sources, 3);
    assert_eq!(frame.hidden_nodes, 1);
    // The Soup's link to the Harbor walk is the one not drawn.
    assert_eq!(stone(&frame, Y2026).hidden_edges, 1);
    assert_eq!(frame.hidden_edges, 1);
    assert_eq!(
        frame
            .edges
            .iter()
            .filter(|e| e.relation == "okf:links_to")
            .count(),
        3
    );
}

// ── E01-REQ-07 ─────────────────────────────────────────────────────────

/// E01-REQ-07: the inspector's model of a leaf: values, kinds and locks
/// with their reasons, the `$locator`, and its incoming links with their
/// sources' collections.
#[tokio::test(flavor = "current_thread")]
async fn the_inspector_reads_locks_locator_and_incoming_links() {
    let w = world();
    let answer = w.view(&id(HARBOR)).await.expect("a node");
    let vm: GraphViewNodeVm = serde_json::from_value(answer).expect("shape");
    assert_eq!(vm.node.title, "Harbor walk");
    assert_eq!(vm.node.priority_number, Some(50));
    assert_eq!(vm.node.priority, GraphRiverPriority::Normal);
    assert_eq!(vm.node.importance, None);
    assert_eq!(vm.node.date.as_deref(), Some("2026-12-18"));
    assert_eq!(vm.parent.as_ref().map(|p| p.title.as_str()), Some("2026"));
    let property = |key: &str| {
        vm.properties
            .iter()
            .find(|p| p.key == key)
            .unwrap_or_else(|| panic!("{key} listed"))
    };
    let status = property("okf:status");
    assert_eq!((status.lock, status.editable), (GraphLock::None, true));
    assert_eq!(status.value, json!("draft"));
    let locator = property("$locator");
    assert_eq!(locator.lock, GraphLock::Source);
    assert!(locator.reason.is_some() && !locator.editable);
    assert_eq!(property(MODEL_NAME).lock, GraphLock::Derived);
    assert_eq!(property(assertion::MEMBER).lock, GraphLock::Server);
    assert_eq!(property("keeper:priority").value, json!(50));
    assert_eq!(property("okf:importance").value, json!(90));
    let located = vm.locator.as_ref().expect("a locator");
    assert_eq!(located.entry_id, Some(id(5000)));
    assert_eq!(located.kind.as_deref(), Some("internal"));
    assert_eq!(located.format.as_deref(), Some("markdown"));
    assert_eq!(vm.incoming.len(), 3);
    assert_eq!(vm.incoming_total, 3);
    let mut seen: Vec<(String, String, String)> = vm
        .incoming
        .iter()
        .map(|l| {
            (
                l.relation.clone(),
                l.source.title.clone(),
                l.collection
                    .as_ref()
                    .map(|c| c.title.clone())
                    .unwrap_or_default(),
            )
        })
        .collect();
    seen.sort();
    assert_eq!(
        seen,
        [
            ("okf:links_to".into(), "Client call".into(), "Work".into()),
            (
                "okf:links_to".into(),
                "Festival notes".into(),
                "Events".into()
            ),
            (
                "okf:links_to".into(),
                "Session log 3".into(),
                "Session records".into()
            ),
        ]
    );
    // A collection carries its view as its stone reads it.
    let year: GraphViewNodeVm =
        serde_json::from_value(w.view(&id(Y2026)).await.expect("a node")).expect("shape");
    let view = year.view.expect("a collection's view");
    assert_eq!(view.mode, GraphStoneMode::Records);
    assert!(vm.view.is_none());
    // A read never makes the domain's queue.
    assert!(!crate::ui::queue_file(w.dir.path(), DB).exists());
}

// ── E01-REQ-13 ─────────────────────────────────────────────────────────

/// E01-REQ-13: an unknown focus, selected or inspected node, and a domain
/// not bound here, answer the same `NOT_FOUND` the wire gives a domain out
/// of reach.
#[tokio::test(flavor = "current_thread")]
async fn unknown_nodes_and_domains_are_one_not_found() {
    let w = world();
    let nobody = id(99_999);
    let answers = [
        w.river(json!({"focus": nobody})).await,
        w.river(json!({"selected": nobody})).await,
        w.view(&nobody).await,
        w.d.call(
            "graph.river",
            json!({"target": {"server": SERVER, "domain": "elsewhere"}}),
        )
        .await,
        w.d.call(
            "graph.view_node",
            json!({"target": {"server": "https://other.example", "domain": DB}, "node": id(HARBOR)}),
        )
        .await,
    ];
    for answer in answers {
        assert_eq!(answer.expect_err("not found"), unknown());
    }
}

/// A domain whose graph is not on this device yet: its frame says so; a
/// named node there is unknown.
#[tokio::test(flavor = "current_thread")]
async fn a_graph_not_here_is_unavailable_and_its_nodes_unknown() {
    let dir = tempdir().expect("dir");
    let replica = open(dir.path());
    let w = World {
        d: dispatcher(dir.path(), &replica),
        dir,
        _replica: replica,
    };
    let err = w.river(json!({})).await.expect_err("no graph here");
    assert_eq!(
        (err.code, err.reason.as_str()),
        (ErrorCode::Unavailable, "graph_unavailable")
    );
    assert_eq!(
        w.river(json!({"focus": id(1)})).await.expect_err("unknown"),
        unknown()
    );
    assert_eq!(w.view(&id(1)).await.expect_err("unknown"), unknown());
}

// ── E01-REQ-17 ─────────────────────────────────────────────────────────

/// The `graph.river` spans closed in this process, each as its recorded
/// fields.
/// The fields of each closed span.
type Closed = Arc<Mutex<Vec<BTreeMap<String, u64>>>>;

fn spans() -> &'static Closed {
    static SPANS: OnceLock<Closed> = OnceLock::new();
    SPANS.get_or_init(|| {
        use tracing_subscriber::layer::SubscriberExt;
        let spans = Arc::new(Mutex::new(Vec::new()));
        let subscriber = tracing_subscriber::registry().with(RiverSpans(Arc::clone(&spans)));
        // nextest runs each test in its own process: this one sets it.
        let _ = tracing::subscriber::set_global_default(subscriber);
        spans
    })
}

#[derive(Default)]
struct Fields(BTreeMap<String, u64>);

impl tracing::field::Visit for Fields {
    fn record_u64(&mut self, field: &tracing::field::Field, value: u64) {
        self.0.insert(field.name().to_owned(), value);
    }
    fn record_i64(&mut self, field: &tracing::field::Field, value: i64) {
        if let Ok(value) = u64::try_from(value) {
            self.0.insert(field.name().to_owned(), value);
        }
    }
    fn record_debug(&mut self, _: &tracing::field::Field, _: &dyn std::fmt::Debug) {}
}

struct RiverSpans(Closed);

impl<S> tracing_subscriber::Layer<S> for RiverSpans
where
    S: tracing::Subscriber + for<'a> tracing_subscriber::registry::LookupSpan<'a>,
{
    fn on_new_span(
        &self,
        attrs: &tracing::span::Attributes<'_>,
        id: &tracing::span::Id,
        ctx: tracing_subscriber::layer::Context<'_, S>,
    ) {
        if attrs.metadata().name() != "graph.river" {
            return;
        }
        let mut fields = Fields::default();
        attrs.record(&mut fields);
        if let Some(span) = ctx.span(id) {
            span.extensions_mut().insert(fields);
        }
    }

    fn on_record(
        &self,
        id: &tracing::span::Id,
        values: &tracing::span::Record<'_>,
        ctx: tracing_subscriber::layer::Context<'_, S>,
    ) {
        if let Some(span) = ctx.span(id) {
            if let Some(fields) = span.extensions_mut().get_mut::<Fields>() {
                values.record(fields);
            }
        }
    }

    fn on_close(&self, id: tracing::span::Id, ctx: tracing_subscriber::layer::Context<'_, S>) {
        if let Some(span) = ctx.span(&id) {
            if let Some(fields) = span.extensions_mut().remove::<Fields>() {
                self.0.lock().expect("spans").push(fields.0);
            }
        }
    }
}

/// E01-REQ-17 (OKR-5): a 97-entry collection framed 1 000 times; each call
/// closes a `graph.river` span with its stones, rows, hidden counts and
/// elapsed microseconds, and a frame stays within 40 ms.
///
/// The p95 of all calls tells what else the machine does: 32 ms on a quiet one
/// and 97 ms at a load of 43, for the same code. Every call here does the same
/// work, and whatever runs beside it only adds to its time, so of each five
/// calls in a row the fastest counts, and of those the middle one. That was 13
/// to 22 ms at any load from 11 to 43 (2026-12-28): the limit stops a frame
/// that has become about three times as slow, not a smaller loss.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_frame_span_records_its_counts_within_the_budget() {
    let spans = spans();
    let w = world();
    let calls = 1000;
    for _ in 0..calls {
        let frame = w.frame(json!({"focus": id(BIG)})).await;
        assert_eq!(stone(&frame, BIG).rows.len(), 8);
        assert_eq!(stone(&frame, BIG).entries, 97);
    }
    let recorded = spans.lock().expect("spans").clone();
    assert_eq!(recorded.len(), calls);
    let last = recorded.last().expect("a span");
    for field in [
        "stones",
        "rows",
        "hidden_nodes",
        "hidden_edges",
        "elapsed_us",
    ] {
        assert!(last.contains_key(field), "{field}: {last:?}");
    }
    // Current (Reading list) and parent (Study, names: 1 row).
    assert_eq!(last["stones"], 2);
    assert_eq!(last["rows"], 8 + 1);
    let mut elapsed: Vec<u64> = recorded.iter().map(|f| f["elapsed_us"]).collect();
    let mut fastest: Vec<u64> = elapsed
        .chunks(5)
        .filter_map(|five| five.iter().min().copied())
        .collect();
    fastest.sort_unstable();
    let frame = fastest[fastest.len() / 2];
    elapsed.sort_unstable();
    let p95 = elapsed[elapsed.len() * 95 / 100];
    let p50 = elapsed[elapsed.len() / 2];
    let told = format!(
        "graph.river over a 97-entry collection, {calls} calls: a frame {frame} µs; \
         with what else ran p50 {p50} µs, p95 {p95} µs"
    );
    println!("{told}");
    assert!(frame <= 40_000, "{told}");
}

/// D-54: the bands in their Rust form, absent read as normal (the SQL form:
/// `the_bands_order_and_filter_at_their_edges`).
#[test]
fn priority_bands_are_33_and_67() {
    use crate::river::{number_of, priority, HIGH_AT, LOW_AT};
    use keeper_graph_api::GraphRiverPriority::{High, Low, Normal};
    assert_eq!((HIGH_AT, LOW_AT), (33, 67));
    for (number, band) in [
        (None, Normal),
        (Some(0), High),
        (Some(20), High),
        (Some(33), High),
        (Some(34), Normal),
        (Some(50), Normal),
        (Some(66), Normal),
        (Some(67), Low),
        (Some(80), Low),
        (Some(99), Low),
        // No priority: normal, as the SQL form reads it.
        (Some(100), Normal),
        (Some(255), Normal),
    ] {
        assert_eq!(priority(number), band, "{number:?}");
    }
    // What a band writes is read as that band.
    for band in [High, Normal, Low] {
        assert_eq!(priority(Some(number_of(band))), band);
    }
}

// ── review: more of E01-REQ-02 … E01-REQ-07 ───────────────────────────

/// The brief's world with `extra` rows beside it (edges from 300 000).
fn world_with(extra: impl FnOnce(&mut Seed)) -> World {
    let dir = tempdir().expect("dir");
    let replica = open(dir.path());
    seeded(&replica);
    let mut s = Seed::new();
    s.next_edge = 300_000;
    extra(&mut s);
    replica.mutate(s.ops).expect("more");
    World {
        d: dispatcher(dir.path(), &replica),
        dir,
        _replica: replica,
    }
}

fn stone_titles(frame: &GraphRiverFrameVm, bank: usize) -> Vec<String> {
    titles(frame.banks[bank].stones.clone(), frame)
}

fn row_titles(frame: &GraphRiverFrameVm, n: u32) -> Vec<String> {
    stone(frame, n)
        .rows
        .iter()
        .map(|r| r.node.title.clone())
        .collect()
}

/// The bands at their edges, in SQL: 33 high, 34 and 66 normal, 67 low —
/// ordered by the number and filtered as the node's own `priority` names it.
#[tokio::test(flavor = "current_thread")]
async fn the_bands_order_and_filter_at_their_edges() {
    let w = world_with(|s| {
        for (n, i) in [(650, 33u8), (651, 34), (652, 66), (653, 67)] {
            s.member(
                RECIPES,
                n,
                "Collection",
                &format!("I{i}"),
                numbered(i),
                Some("k"),
            );
        }
    });
    let all = w
        .frame(json!({"focus": id(RECIPES), "min_priority": "low"}))
        .await;
    assert_eq!(stone_titles(&all, 0), ["I33", "I34", "I66", "I67"]);
    for (n, band) in [
        (650, GraphRiverPriority::High),
        (651, GraphRiverPriority::Normal),
        (652, GraphRiverPriority::Normal),
        (653, GraphRiverPriority::Low),
    ] {
        assert_eq!(stone(&all, n).node.priority, band, "{n}");
    }
    let normal = w.frame(json!({"focus": id(RECIPES)})).await;
    assert_eq!(stone_titles(&normal, 0), ["I33", "I34", "I66"]);
    assert_eq!(normal.banks[0].below_priority, 1);
}

/// A domain whose root holds profile version 2 reads as one on version 3
/// does: the root is found by the property's presence, never its number.
#[tokio::test(flavor = "current_thread")]
async fn a_root_of_profile_version_2_or_3_gives_the_same_frame() {
    let mut frames = Vec::new();
    for version in [2, 3] {
        let w = world_with(|s| {
            s.node(
                ROOT,
                "Collection",
                "tgdrive",
                json!({"okf:profile_version": version}),
            );
            // Nothing contains it and it sorts first: the root only where
            // the profile's mark is not read.
            s.node(690, "Collection", "Aardvark", json!({}));
        });
        let root = w.frame(json!({})).await;
        assert_eq!(root.focus, id(ROOT));
        assert!(!root.banks[0].stones.is_empty());
        let mut both = [root, w.frame(json!({"focus": id(NOTES)})).await];
        // How often the replica has counted its commits by now is no part of
        // the frame.
        both.iter_mut().for_each(|frame| frame.revision.clear());
        frames.push(both);
    }
    assert_eq!(frames[0], frames[1]);
}

/// E01-REQ-02: within a priority and a sort key, title before id.
#[tokio::test(flavor = "current_thread")]
async fn equal_keys_order_by_title_then_id() {
    let w = world_with(|s| {
        s.member(TRAVEL, 620, "Collection", "Zeta", json!({}), Some("k"));
        s.member(TRAVEL, 621, "Collection", "Alpha", json!({}), Some("k"));
        s.member(TRAVEL, 622, "Collection", "Alpha", json!({}), Some("k"));
    });
    let frame = w.frame(json!({"focus": id(TRAVEL)})).await;
    assert_eq!(frame.banks[0].stones, [id(621), id(622), id(620)]);
}

/// E01-REQ-04: a stored `title` or property sort orders the rows; the
/// frame's `sort` overrides it, and a sort it cannot read is refused.
#[tokio::test(flavor = "current_thread")]
async fn a_stones_title_and_property_sorts_order_its_rows() {
    let w = world_with(|s| {
        s.member(
            INBOX,
            630,
            "Collection",
            "Tasks",
            json!({"okf:extra": {"keeper": {"view": {"mode": "records", "rows": 3, "sort": "okf:status"}}}}),
            Some("a"),
        );
        for (n, title, status, key) in [
            (631, "T1", "c", "a"),
            (632, "T2", "a", "b"),
            (633, "T3", "d", "c"),
            (634, "T4", "b", "d"),
        ] {
            s.member(
                630,
                n,
                "Resource",
                title,
                json!({"okf:status": status}),
                Some(key),
            );
        }
        s.member(
            INBOX,
            640,
            "Collection",
            "Shelf",
            json!({"okf:extra": {"keeper": {"view": {"mode": "records", "rows": 3, "sort": "title"}}}}),
            Some("b"),
        );
        for (n, title, key) in [(641, "Gamma", "a"), (642, "Alpha", "b"), (643, "Beta", "c")] {
            s.member(640, n, "Resource", title, json!({}), Some(key));
        }
    });
    let tasks = w.frame(json!({"focus": id(630)})).await;
    assert_eq!(stone(&tasks, 630).view.sort, "okf:status");
    assert_eq!(row_titles(&tasks, 630), ["T2", "T4", "T1"]);
    let shelf = w.frame(json!({"focus": id(640)})).await;
    assert_eq!(row_titles(&shelf, 640), ["Alpha", "Beta", "Gamma"]);
    let ordered = w.frame(json!({"focus": id(630), "sort": "order"})).await;
    assert_eq!(row_titles(&ordered, 630), ["T1", "T2", "T3"]);
    let refused = w
        .river(json!({"focus": id(630), "sort": "$nope"}))
        .await
        .expect_err("a sort it cannot read");
    assert_eq!(
        (refused.code, refused.reason.as_str()),
        (ErrorCode::InvalidArgument, "/sort")
    );
}

/// E01-REQ-03: a link on a member collection the bank does not draw is a
/// hidden edge of the bank, and not once the collection is drawn.
#[tokio::test(flavor = "current_thread")]
async fn a_bank_counts_the_links_of_its_hidden_members() {
    let w = world_with(|s| s.edge("okf:links_to", 1000, 33, json!({})));
    let first = w.frame(json!({"focus": id(NOTES)})).await;
    assert_eq!(first.banks[0].hidden_edges, 1);
    let drawn = w
        .frame(json!({"focus": id(NOTES), "min_priority": "low"}))
        .await;
    assert!(drawn.banks[0].stones.contains(&id(33)));
    assert_eq!(drawn.banks[0].hidden_edges, 0);
}

/// E01-REQ-06: a selected entry past the stone's rows stays a row with its
/// links; a selected node outside the current stone brings no sources; a
/// selected collection is never a row.
#[tokio::test(flavor = "current_thread")]
async fn a_selected_row_anywhere_in_the_stone_keeps_its_links() {
    let w = world_with(|s| s.edge("okf:links_to", SESSION_LOG, 400, json!({})));
    let frame = w
        .frame(json!({"focus": id(Y2026), "selected": id(400)}))
        .await;
    let current = stone(&frame, Y2026);
    assert_eq!(current.rows.len(), 4);
    assert!(current
        .rows
        .iter()
        .any(|r| r.selected && r.node.id == id(400)));
    assert!(frame
        .edges
        .iter()
        .any(|e| e.relation == "okf:links_to" && e.from == id(SESSION_LOG) && e.to == id(400)));
    assert_eq!(stone(&frame, SESSIONS).role, GraphRiverRole::Source);

    let outside = w
        .frame(json!({"focus": id(Y2026), "selected": id(CLIENT_CALL)}))
        .await;
    assert!(outside
        .stones
        .iter()
        .all(|s| s.role != GraphRiverRole::Source));
    assert!(outside.edges.iter().all(|e| e.relation != "okf:links_to"));

    let collection = w
        .frame(json!({"focus": id(NOTES), "selected": id(INBOX)}))
        .await;
    assert!(stone(&collection, NOTES)
        .rows
        .iter()
        .all(|r| r.node.id != id(INBOX)));
}

/// The budget holds whatever it is: the current stone first, then the
/// parent, then sources.
#[tokio::test(flavor = "current_thread")]
async fn a_small_budget_is_never_exceeded() {
    let w = world();
    let one = w.frame(json!({"focus": id(Y2026), "budget": 1})).await;
    assert_eq!(one.stones.len(), 1);
    assert_eq!(one.parent, Some(id(JOURNAL)));
    let two = w
        .frame(json!({"focus": id(Y2026), "selected": id(HARBOR), "budget": 2}))
        .await;
    assert_eq!(two.stones.len(), 2);
    let three = w
        .frame(json!({"focus": id(Y2026), "selected": id(HARBOR), "budget": 3}))
        .await;
    assert_eq!(three.stones.len(), 3);
    assert_eq!(three.hidden_nodes, 2);
}

/// Sources sharing one collection list at most `graphRiverMaxRows` rows;
/// links from archived nodes count nowhere.
#[tokio::test(flavor = "current_thread")]
async fn source_rows_are_bounded_and_archived_links_uncounted() {
    let w = world_with(|s| {
        for i in 0..10u32 {
            s.member(
                RECIPES,
                660 + i,
                "Resource",
                &format!("Dish {i}"),
                json!({}),
                Some("a"),
            );
            s.edge("okf:links_to", 660 + i, HARBOR, json!({}));
        }
        s.member(TRAVEL, 680, "Resource", "Old trip", json!({}), Some("a"));
        s.edge("okf:links_to", 680, HARBOR, json!({}));
    });
    w._replica
        .mutate(vec![upsert(
            "kg_nodes",
            json!({
                "graph": DB, "author_actor": "server", "author_client": "server",
                "id": id(680), "kind": "Resource", "title": "Old trip", "description": null,
                "description_source_id": null, "properties": "{}",
                "lifecycle": "archived", "merged_into_id": null, "revision": "2",
                "lifecycle_revision": "2", "created_event_id": "e", "updated_event_id": "e",
            }),
        )])
        .expect("archived");
    let frame = w
        .frame(json!({"focus": id(Y2026), "selected": id(HARBOR)}))
        .await;
    assert!(frame
        .stones
        .iter()
        .all(|s| s.rows.len() <= keeper_graph_api::RIVER_LIMITS.max_rows as usize));
    let harbor = stone(&frame, Y2026)
        .rows
        .iter()
        .find(|r| r.node.id == id(HARBOR))
        .expect("a row");
    // 3 + 10 active sources; the archived one is not counted.
    assert_eq!(harbor.incoming, 13);
    let vm: GraphViewNodeVm =
        serde_json::from_value(w.view(&id(HARBOR)).await.expect("a node")).expect("shape");
    assert_eq!(vm.incoming_total, harbor.incoming);
}

/// E01-REQ-07: an edit of this device waiting in the domain's queue shows
/// as pending in the inspector.
#[tokio::test(flavor = "current_thread")]
async fn the_inspector_shows_an_edit_waiting_to_sync() {
    use crate::protocol::file_ref::EntryKind;
    use crate::ui::{keep, plan, Graph, Overlay};
    use keeper_graph_api::{GraphEditVm, GraphValueInput};
    let w = world();
    let planned = {
        let graph = Graph::new(w._replica.as_ref(), DB);
        let mut next = 800;
        let mut mint = move || {
            next += 1;
            id(next)
        };
        plan(
            &graph,
            &Overlay::empty(),
            &GraphEditVm::SetProperty {
                node_id: id(HARBOR),
                key: "okf:status".to_owned(),
                value: GraphValueInput::Text("reviewed".to_owned()),
            },
            &|_| Some(EntryKind::File),
            &mut mint,
        )
        .expect("planned")
    };
    let kept = keep(
        &planned,
        keeper_ports::LinkState::Offline,
        &target(),
        |op, input| w.d.call(op, input),
    )
    .await;
    assert!(kept.kept, "{}", kept.sentence);
    let vm: GraphViewNodeVm =
        serde_json::from_value(w.view(&id(HARBOR)).await.expect("a node")).expect("shape");
    let status = vm
        .properties
        .iter()
        .find(|p| p.key == "okf:status")
        .expect("listed");
    assert_eq!(status.pending.as_deref(), Some("setting"));
    assert_eq!(vm.queue_sentence, None);
}

// ── second review: links, locks, parallel edges, bands, lifecycles ─────

/// A node row of any graph, lifecycle and survivor, as a sync leaves it.
fn raw_node(n: u32, graph: &str, kind: &str, title: &str, properties: Value) -> Map<String, Value> {
    obj(json!({
        "graph": graph, "author_actor": "server", "author_client": "server",
        "id": id(n), "kind": kind, "title": title, "description": null,
        "description_source_id": null, "properties": properties.to_string(),
        "lifecycle": "active", "merged_into_id": null, "revision": "1",
        "lifecycle_revision": "1", "created_event_id": "e", "updated_event_id": "e",
    }))
}

fn row(table: &str, values: Map<String, Value>) -> RowOp {
    RowOp::Upsert {
        table: table.to_owned(),
        values,
        base_version: None,
    }
}

/// MED 2: model text (the profile's `modelText`: summary, generated title
/// and all six provenance keys) is derived; the profile tool's markers are
/// the server's; both lists are the protocol's, checked against the profile.
#[tokio::test(flavor = "current_thread")]
async fn model_text_and_profile_markers_are_locked_from_the_profile() {
    use crate::protocol::okf::Profile;
    use crate::ui::{generated_key, PROFILE_MARKERS};
    let profile = Profile::pinned().expect("profile");
    let mut model_text = vec![
        profile.model_text.summary.clone(),
        profile.model_text.title.clone(),
    ];
    model_text.extend(profile.model_text.provenance.iter().cloned());
    for entry in &profile.names {
        assert_eq!(
            generated_key(&entry.name),
            model_text.contains(&entry.name),
            "{}",
            entry.name
        );
        assert_eq!(
            PROFILE_MARKERS.contains(&entry.name.as_str()),
            entry.meaning.contains("written only by the profile tool"),
            "{}",
            entry.name
        );
    }
    let w = world_with(|s| {
        s.member(
            RECIPES,
            690,
            "Concept",
            "Described",
            json!({"okf:plan": "job/1", "okf:prompt": "v1", "okf:profile_nodes": {"okf:about": id(1)}}),
            Some("a"),
        );
    });
    let vm: GraphViewNodeVm =
        serde_json::from_value(w.view(&id(690)).await.expect("a node")).expect("shape");
    let property = |key: &str| {
        vm.properties
            .iter()
            .find(|p| p.key == key)
            .unwrap_or_else(|| panic!("{key} listed"))
            .clone()
    };
    for key in ["okf:plan", "okf:prompt"] {
        let p = property(key);
        assert_eq!((p.lock, p.editable), (GraphLock::Derived, false), "{key}");
        assert!(p.reason.is_some(), "{key}");
    }
    let nodes = property("okf:profile_nodes");
    assert_eq!((nodes.lock, nodes.editable), (GraphLock::Server, false));
    let root: GraphViewNodeVm =
        serde_json::from_value(w.view(&id(ROOT)).await.expect("the root")).expect("shape");
    let version = root
        .properties
        .iter()
        .find(|p| p.key == "okf:profile_version")
        .expect("listed");
    assert_eq!((version.lock, version.editable), (GraphLock::Server, false));
    assert_eq!(
        version.reason.as_deref(),
        Some("Set by the domain's profile tool.")
    );
}

/// MED 3: parallel active `contains` edges never draw a node twice or
/// count it twice.
#[tokio::test(flavor = "current_thread")]
async fn parallel_contains_edges_draw_and_count_each_node_once() {
    let w = world_with(|s| {
        s.edge("contains", NOTES, WORK, json!({"order_key": "a0"}));
        s.edge("contains", NOTES, JOURNAL, json!({"order_key": "zz"}));
        s.edge("contains", Y2026, HARBOR, json!({"order_key": "m"}));
        s.edge("contains", ROOT, NOTES, json!({"order_key": "a0"}));
    });
    let journey = w.frame(json!({"focus": id(NOTES)})).await;
    assert_eq!(
        titles(journey.banks[0].stones.clone(), &journey),
        ["Journal", "Work", "Events", "Inbox"]
    );
    assert_eq!(
        (journey.banks[0].total, journey.banks[0].hidden_nodes),
        (11, 7)
    );
    assert_eq!(stone(&journey, NOTES).collections, 11);
    let chart = w
        .frame(json!({"layout": "chart", "budget": 16, "unfold": [id(NOTES)]}))
        .await;
    let mut ids: Vec<&str> = chart.stones.iter().map(|s| s.node.id.as_str()).collect();
    let drawn = ids.len();
    ids.sort_unstable();
    ids.dedup();
    assert_eq!(ids.len(), drawn, "a stone drawn twice");
    assert!(drawn <= 16);
    let year = w.frame(json!({"focus": id(Y2026)})).await;
    let current = stone(&year, Y2026);
    assert_eq!(current.entries, 32);
    let rows: Vec<&str> = current.rows.iter().map(|r| r.node.id.as_str()).collect();
    assert_eq!(rows.iter().filter(|r| **r == id(HARBOR)).count(), 1);
}

/// LOW 7: the SQL reads only a whole number 0..=99: absent, -1, 100, 1.5,
/// "20", true, null and any importance are none, beside a high 33.0 and a
/// low 67.
#[tokio::test(flavor = "current_thread")]
async fn only_a_priority_from_0_to_99_moves_a_member() {
    let w = world_with(|s| {
        for (n, title, props) in [
            (7001u32, "abs", json!({})),
            (7002, "neg", json!({"keeper:priority": -1})),
            (7003, "big", json!({"keeper:priority": 100})),
            (7004, "frac", json!({"keeper:priority": 1.5})),
            (7005, "text", json!({"keeper:priority": "20"})),
            (7006, "yes", json!({"keeper:priority": true})),
            (7007, "nil", json!({"keeper:priority": null})),
            (7008, "hi", json!({"keeper:priority": 33.0})),
            (7009, "lo", json!({"keeper:priority": 67})),
            (7010, "old", json!({"okf:importance": 100})),
        ] {
            s.member(RECIPES, n, "Collection", title, props, Some("k"));
        }
    });
    let frame = w
        .frame(json!({"focus": id(RECIPES), "layout": "chart", "budget": 16}))
        .await;
    assert_eq!(
        titles(frame.banks[0].stones.clone(), &frame),
        ["hi", "abs", "big", "frac", "neg", "nil", "old", "text", "yes"]
    );
    for s in &frame.stones {
        if s.bank.as_deref() == Some(id(RECIPES).as_str()) && s.node.title != "hi" {
            assert_eq!(
                s.node.priority,
                GraphRiverPriority::Normal,
                "{}",
                s.node.title
            );
            assert_eq!(s.node.priority_number, None, "{}", s.node.title);
        }
    }
    assert_eq!(frame.banks[0].below_priority, 1);
    let whole = frame.stones.iter().find(|s| s.node.title == "hi");
    assert_eq!(whole.and_then(|s| s.node.priority_number), Some(33));
}

/// D-54: a stone with no sort of its own lists every member, collection or
/// not, by priority, those without one last and by title; under a sort of
/// its own the priority still comes first.
#[tokio::test(flavor = "current_thread")]
async fn a_stone_lists_its_members_by_priority_then_title() {
    let w = world_with(|s| {
        for (n, kind, title, props, key) in [
            (640, "Resource", "beta", json!({}), "a"),
            (641, "Collection", "alpha", json!({}), "b"),
            (642, "Resource", "last", numbered(99), "c"),
            (643, "Collection", "first", numbered(0), "d"),
            (644, "Resource", "next", numbered(5), "e"),
        ] {
            s.member(RECIPES, n, kind, title, props, Some(key));
        }
    });
    let rows = |sort: Option<&str>| {
        let mut input = json!({"focus": id(RECIPES), "rows_per_stone": 8, "min_priority": "low"});
        if let Some(sort) = sort {
            input["sort"] = json!(sort);
        }
        input
    };
    let frame = w.frame(rows(None)).await;
    assert_eq!(
        row_titles(&frame, RECIPES),
        ["first", "next", "last", "alpha", "beta"]
    );
    let frame = w.frame(rows(Some("order"))).await;
    assert_eq!(
        row_titles(&frame, RECIPES),
        ["first", "next", "last", "beta", "alpha"]
    );
}

/// A collection of 130 members, every fifth a folder, whose titles run
/// against the drive's own order; `number` is the last but one's priority,
/// a file far past every first page and not the first by title.
const HEAP: u32 = 7_100;
fn heap(view: Value, number: Option<u8>) -> World {
    world_with(|s| {
        s.member(RECIPES, HEAP, "Collection", "Heap", view, Some("a"));
        for i in 0..130u32 {
            let kind = if i % 5 == 0 { "Collection" } else { "Resource" };
            let props = match number {
                Some(n) if i == 128 => numbered(n),
                _ => json!({}),
            };
            s.member(
                HEAP,
                HEAP + 1 + i,
                kind,
                &format!("T{:03}", 129 - i),
                props,
                Some(&format!("k{i:03}")),
            );
        }
    })
}

/// Every way the heap's members are read: a frame's names, its bank's first
/// and third page, a find's second page alone and both, the folders among
/// them, and a level's second page.
async fn read_heap(w: &World) -> BTreeMap<&'static str, Vec<String>> {
    let mut out = BTreeMap::new();
    let ask = json!({"focus": id(HEAP), "rows_per_stone": 4, "min_priority": "low"});
    let frame = w.frame(ask).await;
    out.insert("names", row_titles(&frame, HEAP));
    for (name, page) in [("bank", 0), ("bank, page 3", 2)] {
        let frame = w
            .frame(json!({"focus": id(HEAP), "page": page, "min_priority": "low"}))
            .await;
        out.insert(name, stone_titles(&frame, 0));
    }
    let find = |more: Value| {
        let mut input = json!({"target": target(), "collection": id(HEAP)});
        for (key, value) in obj(more) {
            input[key] = value;
        }
        async {
            let answer = w.d.call("graph.find", input).await.expect("a page");
            let page: keeper_graph_api::GraphFindVm =
                serde_json::from_value(answer).expect("a page's shape");
            page.groups
                .iter()
                .flat_map(|g| &g.hits)
                .map(|h| h.node.title.clone())
                .collect::<Vec<_>>()
        }
    };
    let second = find(json!({"after": "100"})).await;
    let mut all = find(json!({})).await;
    out.insert("list, page 2", second.clone());
    all.extend(second);
    out.insert("list", all);
    out.insert("folders", find(json!({"kind": "Collection"})).await);
    let level = json!({"target": target(), "node": id(HEAP), "level": 0, "limit": 50,
                       "after": "members:50"});
    let level = w.d.call("graph.level", level).await.expect("a level");
    let level: keeper_graph_api::GraphLevelVm = serde_json::from_value(level).expect("shape");
    assert_eq!(level.count, 130);
    out.insert(
        "level, page 2",
        level.members.into_iter().map(|m| m.title).collect(),
    );
    out
}

/// D-126: where nobody chose a sort, every read defaults to `updated`
/// (`sort_chosen: false`), with `keeper:priority` always first, then last
/// updated DESC, then title ASC — whether or not any member has a priority.
#[tokio::test(flavor = "current_thread")]
async fn a_collection_defaults_to_updated_with_priority_first() {
    let title = |i: usize| format!("T{i:03}");
    let of = |order: &[String]| {
        let folder = |t: &&String| {
            let i: usize = t[1..].parse().expect("a number");
            (129 - i).is_multiple_of(5)
        };
        let folders: Vec<String> = order.iter().filter(folder).cloned().collect();
        BTreeMap::from([
            ("names", order[..4].to_vec()),
            ("bank", folders[..4].to_vec()),
            ("bank, page 3", folders[8..12].to_vec()),
            ("list", order.to_vec()),
            ("list, page 2", order[100..].to_vec()),
            ("folders", folders),
            ("level, page 2", order[50..100].to_vec()),
        ])
    };
    let by_title: Vec<String> = (0..130).map(title).collect();
    let w = heap(json!({}), None);
    assert_eq!(read_heap(&w).await, of(&by_title));
    let frame = w.frame(json!({"focus": id(HEAP)})).await;
    let view = &stone(&frame, HEAP).view;
    assert_eq!((view.sort.as_str(), view.sort_chosen), ("updated", false));

    // An archived member's priority is none of the collection's.
    let mut gone = raw_node(HEAP + 200, DB, "Resource", "Gone", numbered(1));
    gone.insert("lifecycle".into(), json!("archived"));
    w._replica
        .mutate(vec![
            row("kg_nodes", gone),
            edge(399_998, "contains", HEAP, HEAP + 200, json!({})),
        ])
        .expect("an archived member");
    assert_eq!(read_heap(&w).await, of(&by_title));

    // A numbered member ("T001") stands first even when low (99), and default
    // sort remains `updated` (`sort_chosen: false`).
    for number in [99, 5] {
        let rest = (0..130).filter(|i| *i != 1);
        let numbered_first: Vec<String> = std::iter::once(1).chain(rest).map(title).collect();
        let w = heap(json!({}), Some(number));
        assert_eq!(read_heap(&w).await, of(&numbered_first), "{number}");
        let frame = w.frame(json!({"focus": id(HEAP)})).await;
        let view = &stone(&frame, HEAP).view;
        assert_eq!((view.sort.as_str(), view.sort_chosen), ("updated", false));
        let vm: GraphViewNodeVm =
            serde_json::from_value(w.view(&id(HEAP)).await.expect("a node")).expect("shape");
        let view = vm.view.expect("a view");
        assert_eq!((view.sort.as_str(), view.sort_chosen), ("updated", false));
    }
}

/// A sort a person saved, or a caller asks for, stays what it is, numbers or
/// none; a saved view that names no sort chose none and defaults to `updated`.
#[tokio::test(flavor = "current_thread")]
async fn a_chosen_sort_is_not_the_guards() {
    let saved = |view: Value| json!({"okf:extra": {"keeper": {"view": view}}});
    let first = |w: World, sort: Option<&'static str>| async move {
        let mut input = json!({"focus": id(HEAP), "rows_per_stone": 2, "min_priority": "low"});
        if let Some(sort) = sort {
            input["sort"] = json!(sort);
        }
        let frame = w.frame(input).await;
        if sort.is_none() {
            // Listed without a sort, and as a level: as the stone has them.
            let rows = row_titles(&frame, HEAP);
            let read = read_heap(&w).await;
            assert_eq!(read["list"][..2], rows);
            let level = json!({"target": target(), "node": id(HEAP), "level": 0, "limit": 2});
            let level = w.d.call("graph.level", level).await.expect("a level");
            assert_eq!(level["members"][0]["title"], json!(rows[0]));
            assert_eq!(level["members"][1]["title"], json!(rows[1]));
        }
        let view = &stone(&frame, HEAP).view;
        (
            view.sort.clone(),
            view.sort_chosen,
            row_titles(&frame, HEAP),
        )
    };
    let own = vec!["T129".to_owned(), "T128".to_owned()];
    let by_title = vec!["T000".to_owned(), "T001".to_owned()];
    let numbered_first = vec!["T001".to_owned(), "T129".to_owned()];
    let numbered_then_title = vec!["T001".to_owned(), "T000".to_owned()];
    for (view, number, asked, expected) in [
        (
            json!({"sort": "title"}),
            None,
            None,
            ("title", true, &by_title),
        ),
        (
            json!({"sort": "updated"}),
            None,
            None,
            ("updated", true, &by_title),
        ),
        (json!({"sort": "order"}), None, None, ("order", true, &own)),
        (
            json!({"sort": "order"}),
            Some(5),
            None,
            ("order", true, &numbered_first),
        ),
        (
            json!({"rows": 2}),
            None,
            None,
            ("updated", false, &by_title),
        ),
        (
            json!({"rows": 2}),
            Some(5),
            None,
            ("updated", false, &numbered_then_title),
        ),
        (json!({}), None, Some("title"), ("title", true, &by_title)),
        (
            json!({"sort": "title"}),
            None,
            Some("order"),
            ("order", true, &own),
        ),
    ] {
        let got = first(heap(saved(view.clone()), number), asked).await;
        let (sort, chosen, rows) = expected;
        assert_eq!(
            got,
            (sort.to_owned(), chosen, rows.clone()),
            "{view} {number:?}"
        );
    }
}

/// D-54: a collection names its module, in the frame and in the inspector;
/// a value that is no module id, and a module on another kind, are none.
#[tokio::test(flavor = "current_thread")]
async fn a_collection_names_its_module() {
    let w = world_with(|s| {
        for (n, kind, title, module) in [
            (645, "Collection", "A", json!("wiki")),
            (646, "Collection", "B", json!("Not a module")),
            (647, "Collection", "C", json!(7)),
            (648, "Resource", "D", json!("wiki")),
        ] {
            let props = json!({"keeper:module": module});
            s.member(RECIPES, n, kind, title, props, None);
        }
    });
    let frame = w
        .frame(json!({"focus": id(RECIPES), "rows_per_stone": 8}))
        .await;
    let rows = &stone(&frame, RECIPES).rows;
    let modules: Vec<_> = rows.iter().map(|r| r.node.module.as_deref()).collect();
    assert_eq!(modules, [Some("wiki"), None, None, None]);
    for (n, module) in [(645, Some("wiki")), (646, None), (647, None), (648, None)] {
        let vm: GraphViewNodeVm =
            serde_json::from_value(w.view(&id(n)).await.expect("a node")).expect("shape");
        assert_eq!(vm.node.module.as_deref(), module, "{n}");
    }
}

/// A node that stands for something outside keeper says of what kind it is, in
/// a frame, a list and the inspector, so that a press needs no question first; a
/// drive's file says nothing (graph-modules 7.1).
#[tokio::test(flavor = "current_thread")]
async fn a_node_says_what_kind_of_thing_outside_keeper_it_stands_for() {
    let named = |kind: &str, text: &str| {
        json!({"$locator": {"kind": kind, "management": "external", "locator": text,
            "selector": null, "version": null, "format": null}})
    };
    let w = world_with(|s| {
        let page = named("https", "https://example.org/a");
        s.member(TRAVEL, 720, "Resource", "Harbor guide", page, None);
        let git = named("git", "https://example.org/r.git");
        s.member(TRAVEL, 721, "Resource", "Harbor code", git, None);
        let file = named("internal", "files:tgdrive/01JF0000000000000000005000");
        s.member(TRAVEL, 722, "Resource", "Harbor note", file, None);
    });
    let frame = w
        .frame(json!({"focus": id(TRAVEL), "rows_per_stone": 8, "mode": "records"}))
        .await;
    let sources: BTreeMap<String, Option<String>> = stone(&frame, TRAVEL)
        .rows
        .iter()
        .map(|row| (row.node.title.clone(), row.node.source.clone()))
        .collect();
    assert_eq!(sources["Harbor guide"].as_deref(), Some("https"));
    assert_eq!(sources["Harbor code"].as_deref(), Some("git"));
    assert_eq!(sources["Harbor note"], None);
    let listed =
        w.d.call(
            "graph.find",
            json!({"target": target(), "text": "Harbor guide"}),
        )
        .await
        .expect("found");
    assert_eq!(listed["groups"][0]["hits"][0]["node"]["source"], "https");
    let vm: GraphViewNodeVm =
        serde_json::from_value(w.view(&id(720)).await.expect("a node")).expect("shape");
    assert_eq!(vm.node.source.as_deref(), Some("https"));
    assert_eq!(vm.parent_lock, None);
    let locator = vm.locator.expect("a locator");
    assert_eq!(locator.locator.as_deref(), Some("https://example.org/a"));
    assert_eq!(locator.entry_id, None);
    let vm: GraphViewNodeVm =
        serde_json::from_value(w.view(&id(722)).await.expect("a node")).expect("shape");
    assert_eq!(vm.node.source, None);
    assert!(vm.parent_lock.is_some());
}

/// Who wrote an address outside keeper (graph-modules 7.2, D-89): the person
/// only where every event that gave the node this address was theirs, by their
/// own hand; else whoever else gave it, before or after; and nobody where the
/// history does not say. Nothing is said of a drive's own file.
#[tokio::test(flavor = "current_thread")]
async fn a_node_says_who_wrote_the_address_it_stands_for() {
    use keeper_graph_api::GraphWriter::{Agent, Me, Person, Tool};

    let direct = json!({"basis": "direct"});
    let proposed = |by: &str| json!({"basis": "proposal", "proposer_actor": by});
    let held = |address: &str, kind: &str| {
        json!({"$locator": {"kind": kind, "management": "external", "locator": address,
            "selector": null, "version": null, "format": null}})
    };
    let tides = "s3://tides/2026/";
    let old = "s3://tides/2025/";
    let me = |after| ("ana", "human", direct.clone(), after);
    // Each event as its actor, its origin, its basis and the address after it.
    let cases = [
        ("mine", vec![me(tides)], Some(Me)),
        (
            "another's",
            vec![("them", "human", direct.clone(), tides)],
            Some(Person),
        ),
        (
            "an agent's",
            vec![("robin", "agent", json!({"basis": "grant"}), tides)],
            Some(Agent),
        ),
        (
            "a tool's, whose event says agent",
            vec![("crane", "agent", json!({"basis": "grant"}), tides)],
            Some(Tool),
        ),
        (
            "an agent's, approved by me",
            vec![("ana", "human", proposed("robin"), tides)],
            Some(Agent),
        ),
        (
            "a program's of mine, approved by me",
            vec![("ana", "human", proposed("ana"), tides)],
            Some(Tool),
        ),
        (
            "an agent's, put back by me",
            vec![
                ("robin", "agent", json!({"basis": "grant"}), tides),
                me(old),
                me(tides),
            ],
            Some(Agent),
        ),
        (
            "mine, put back by an agent",
            vec![
                me(tides),
                me(old),
                ("robin", "agent", json!({"basis": "grant"}), tides),
            ],
            Some(Agent),
        ),
        (
            "mine, over an agent's other address",
            vec![
                ("robin", "agent", json!({"basis": "grant"}), old),
                me(tides),
            ],
            Some(Me),
        ),
        ("no event of it here", vec![], None),
        (
            "mine, and one whose event is not here yet",
            vec![me(tides), me(old), ("", "", Value::Null, tides)],
            None,
        ),
        (
            "an event that does not say on what basis",
            vec![("ana", "human", Value::Null, tides)],
            None,
        ),
        (
            "a proposal of somebody the directory does not know",
            vec![("ana", "human", proposed("gone"), tides)],
            None,
        ),
    ];
    let w = world_with(|s| {
        for (actor, kind) in [
            ("ana", "person"),
            ("them", "person"),
            ("robin", "agent"),
            ("crane", "tool"),
        ] {
            s.ops.push(upsert(
                "actors",
                json!({"id": actor, "kind": kind, "display_name": actor, "family": null,
                    "dir": DB, "created_at_ms": 1, "author_actor": "server",
                    "author_client": "server"}),
            ));
        }
        for (at, (title, events, _)) in cases.iter().enumerate() {
            let node = 730 + u32::try_from(at).expect("few");
            s.member(TRAVEL, node, "Resource", title, held(tides, "s3"), None);
            let mut before = Value::Null;
            for (nth, (actor, origin, basis, address)) in events.iter().enumerate() {
                let event = node * 100 + u32::try_from(nth).expect("few");
                let after = json!({"id": id(node), "properties": held(address, "s3")});
                if !actor.is_empty() {
                    s.ops.push(upsert(
                        "kg_events",
                        // Ten comes after nine, though not as a text.
                        json!({"id": id(event), "graph": DB, "graph_seq": (event + 9).to_string(),
                            "descriptor": "graph.apply", "request_id": id(event),
                            "request_digest": "d", "actor_id": actor, "client_id": "c",
                            "origin_class": origin, "origin_actor": null, "origin_chain": null,
                            "context_id": null,
                            "approval_basis": (!basis.is_null()).then(|| basis.to_string()),
                            "reverses_event_id": null, "event_time_ms": null, "recorded_at_ms": 1,
                            "op_count": 1, "delta_digest": "d", "author_actor": "server",
                            "author_client": "server"}),
                    ));
                }
                s.ops.push(upsert(
                    "kg_event_ops",
                    json!({"id": format!("{}/0", id(event)), "graph": DB, "event_id": id(event),
                        "ordinal": 0, "entity_type": "node", "entity_id": id(node),
                        "operation": if nth == 0 { "create" } else { "update" },
                        "before_revision": null, "after_revision": "1",
                        "before_value": (!before.is_null()).then(|| before.to_string()),
                        "after_value": after.to_string(), "author_actor": "server",
                        "author_client": "server"}),
                ));
                before = after;
            }
        }
        let file = held("files:tgdrive/01JF0000000000000000005000", "internal");
        s.member(TRAVEL, 760, "Resource", "Harbor note", file, None);
    });
    let read = async |n: u32| -> GraphViewNodeVm {
        serde_json::from_value(w.view(&id(n)).await.expect("a node")).expect("shape")
    };
    for (at, (title, _, by)) in cases.iter().enumerate() {
        let vm = read(730 + u32::try_from(at).expect("few")).await;
        assert_eq!(vm.locator.expect("a locator").written_by, *by, "{title}");
    }
    let file = w.view(&id(760)).await.expect("a node");
    assert_eq!(file["locator"].get("written_by"), None);
}

/// A source with a sign-in of its own says so, and what that is kept under is
/// in no part of the answer (graph-modules 7.2, E07-REQ-12).
#[tokio::test(flavor = "current_thread")]
async fn a_node_says_that_its_source_needs_a_sign_in_and_never_which() {
    let w = world_with(|s| {
        for (n, credential) in [(770, Some("harbor-bucket-key")), (771, None)] {
            let mut named = json!({"kind": "s3", "management": "external",
                "locator": "s3://tides/2026/", "selector": null, "version": null, "format": null});
            if let Some(credential) = credential {
                named["credential_ref"] = json!(credential);
            }
            let title = format!("Tides {n}");
            s.member(
                TRAVEL,
                n,
                "Resource",
                &title,
                json!({"$locator": named}),
                None,
            );
        }
    });
    let told = w.view(&id(770)).await.expect("a node");
    assert_eq!(told["locator"]["needs_sign_in"], true);
    assert!(!told.to_string().contains("harbor-bucket-key"), "{told}");
    let property = &told["properties"][0];
    assert_eq!(property["key"], "$locator");
    assert_eq!(property["value"]["credential_ref"], true);
    let plain = w.view(&id(771)).await.expect("a node");
    assert_eq!(plain["locator"].get("needs_sign_in"), None);
    assert_eq!(plain["properties"][0]["value"].get("credential_ref"), None);
}

/// LOW 6, LOW 7: an archived or merged node is never a focus, a selected
/// row or a bank member, and is counted nowhere; its inspector edits
/// nothing; another domain's rows never appear.
#[tokio::test(flavor = "current_thread")]
async fn archived_merged_and_foreign_nodes_stay_out_of_the_frame() {
    let w = world_with(|s| {
        s.member(TRAVEL, 710, "Collection", "Gone", json!({}), Some("a"));
        s.member(TRAVEL, 711, "Collection", "Folded", json!({}), Some("b"));
        s.member(
            TRAVEL,
            712,
            "Concept",
            "Retired",
            json!({"okf:status": "old"}),
            Some("c"),
        );
    });
    let mut archived = raw_node(710, DB, "Collection", "Gone", json!({}));
    archived.insert("lifecycle".into(), json!("archived"));
    let mut merged = raw_node(711, DB, "Collection", "Folded", json!({}));
    merged.insert("merged_into_id".into(), json!(id(WORK)));
    let mut retired = raw_node(712, DB, "Concept", "Retired", json!({"okf:status": "old"}));
    retired.insert("lifecycle".into(), json!("archived"));
    let foreign = raw_node(713, "neuradrive", "Collection", "Elsewhere", json!({}));
    let mut foreign_edge = obj(json!({
        "graph": "neuradrive", "author_actor": "server", "author_client": "server",
        "id": id(399_999), "from_id": id(TRAVEL), "to_id": id(713), "type": "contains",
        "properties": "{}", "lifecycle": "active", "revision": "1",
        "created_event_id": "e", "updated_event_id": "e",
    }));
    foreign_edge.insert("graph".into(), json!("neuradrive"));
    w._replica
        .mutate(vec![
            row("kg_nodes", archived),
            row("kg_nodes", merged),
            row("kg_nodes", retired),
            row("kg_nodes", foreign),
            row("kg_edges", foreign_edge),
        ])
        .expect("lifecycles");
    let travel = w
        .frame(json!({"focus": id(TRAVEL), "min_priority": "low"}))
        .await;
    assert!(travel.banks[0].stones.is_empty());
    assert_eq!(
        (travel.banks[0].total, travel.banks[0].hidden_nodes),
        (0, 0)
    );
    let current = stone(&travel, TRAVEL);
    assert_eq!((current.collections, current.entries), (0, 0));
    assert!(current.rows.is_empty());
    for gone in [710, 711, 713] {
        assert_eq!(
            w.river(json!({"focus": id(gone)}))
                .await
                .expect_err("not here"),
            unknown(),
            "{gone}"
        );
        assert_eq!(
            w.river(json!({"selected": id(gone)}))
                .await
                .expect_err("not here"),
            unknown(),
            "{gone}"
        );
    }
    let vm: GraphViewNodeVm =
        serde_json::from_value(w.view(&id(712)).await.expect("an archived node")).expect("shape");
    assert!(!vm.editable);
    let reason = vm.read_only_reason.clone().expect("why");
    for p in &vm.properties {
        assert!(!p.editable, "{}", p.key);
        assert_eq!(p.reason.as_deref(), Some(reason.as_str()), "{}", p.key);
    }
}

// ── variants stand under their main file (graph-modules E09 S3, D-90) ──

const OFFERS: u32 = 900;
const OFFER: u32 = 901;
const FOR_ACME: u32 = 902;
const FOR_BOLT: u32 = 903;
const TERMS: u32 = 904;
const PRICES: u32 = 905;
const VARIANT: &str = "keeper:variant_of";

/// A folder of the root with three files, one of them with two variants, and
/// `extra` beside it.
fn offers(extra: impl FnOnce(&mut Seed)) -> World {
    world_with(|s| {
        s.member(ROOT, OFFERS, "Collection", "Offers", json!({}), None);
        for (n, title) in [
            (OFFER, "Offer"),
            (FOR_ACME, "Offer Acme"),
            (FOR_BOLT, "Offer Bolt"),
            (TERMS, "Terms"),
            (PRICES, "Prices"),
        ] {
            s.member(OFFERS, n, "Resource", title, json!({}), None);
        }
        s.edge(VARIANT, FOR_ACME, OFFER, json!({}));
        s.edge(VARIANT, FOR_BOLT, OFFER, json!({}));
        extra(s);
    })
}

/// The rows of the offers' stone and of its whole list, each with the number of its
/// variants; and what the stone counts, what it hides and what the list counts.
async fn listed(w: &World) -> (Vec<(String, Option<u32>)>, (u32, u32, u32)) {
    let frame = w
        .frame(json!({"focus": id(OFFERS), "rows_per_stone": 8}))
        .await;
    let stone = stone(&frame, OFFERS);
    let of = |node: &keeper_graph_api::GraphRiverNodeVm, variants| (node.title.clone(), variants);
    let rows: Vec<_> = stone
        .rows
        .iter()
        .map(|row| of(&row.node, row.variants))
        .collect();
    let input = json!({"target": target(), "collection": id(OFFERS)});
    let found = w.d.call("graph.find", input).await.expect("a list");
    let found: keeper_graph_api::GraphFindVm = serde_json::from_value(found).expect("its shape");
    let hits = found.groups.iter().flat_map(|group| &group.hits);
    let list: Vec<_> = hits.map(|hit| of(&hit.node, hit.variants)).collect();
    assert_eq!(rows, list, "the stone and its list say the same");
    (rows, (stone.entries, stone.hidden_nodes, found.count))
}

fn said(rows: &[(&str, Option<u32>)]) -> Vec<(String, Option<u32>)> {
    rows.iter().map(|(t, n)| ((*t).to_owned(), *n)).collect()
}

fn archived(kind: &str, n: u32, title: &str) -> RowOp {
    let mut row = node(n, kind, title, json!({}));
    if let RowOp::Upsert { values, .. } = &mut row {
        values.insert("lifecycle".into(), json!("archived"));
    }
    row
}

/// E09-REQ-21: a folder of three files, one of them with two variants, has three
/// rows of which one says so, and the stone counts rows. With the main file deleted
/// its two variants are rows of their own.
#[tokio::test(flavor = "current_thread")]
async fn a_file_and_its_variants_are_one_row() {
    let w = offers(|_| {});
    let (rows, counts) = listed(&w).await;
    assert_eq!(
        rows,
        said(&[("Offer", Some(2)), ("Prices", None), ("Terms", None)])
    );
    assert_eq!(counts, (3, 0, 3));

    w._replica
        .mutate(vec![archived("Resource", OFFER, "Offer")])
        .expect("deleted");
    let (rows, counts) = listed(&w).await;
    assert_eq!(
        rows,
        said(&[
            ("Offer Acme", None),
            ("Offer Bolt", None),
            ("Prices", None),
            ("Terms", None),
        ])
    );
    assert_eq!(counts, (4, 0, 4));
}

/// A folder without a variant is listed, counted and answered as it always was: no
/// member of an answer is new there.
#[tokio::test(flavor = "current_thread")]
async fn a_row_without_variants_says_nothing_new() {
    let w = world();
    let frame = w.river(json!({"focus": id(NOTES)})).await.expect("a frame");
    assert!(!frame.to_string().contains("variant"));
    let input = json!({"target": target(), "collection": id(NOTES)});
    let list = w.d.call("graph.find", input).await.expect("a list");
    assert!(!list.to_string().contains("variant"));
}

/// Nothing leaves a list without a row that says so: a variant lies apart from its
/// main file, its tie was taken away, two call each other their main file, or it is
/// one of a file that is a variant itself.
#[tokio::test(flavor = "current_thread")]
async fn a_variant_apart_from_its_main_file_has_a_row() {
    // The main file lies in another folder.
    let w = offers(|s| {
        s.member(ROOT, 910, "Collection", "Elsewhere", json!({}), None);
        s.member(910, 911, "Resource", "Main", json!({}), None);
        s.edge(VARIANT, TERMS, 911, json!({}));
    });
    let (rows, _) = listed(&w).await;
    assert!(rows.contains(&("Terms".to_owned(), None)), "{rows:?}");
    let frame = w
        .frame(json!({"focus": id(910), "rows_per_stone": 8}))
        .await;
    assert_eq!(stone(&frame, 910).rows[0].variants, Some(1));

    // A variant of a variant, tied by hand: the tie of the first one holds.
    let w = offers(|s| s.edge(VARIANT, TERMS, FOR_ACME, json!({})));
    let (rows, counts) = listed(&w).await;
    assert_eq!(
        rows,
        said(&[("Offer", Some(2)), ("Prices", None), ("Terms", None)])
    );
    assert_eq!(counts, (3, 0, 3));

    let w = offers(|s| {
        s.edge(VARIANT, TERMS, PRICES, json!({}));
        s.edge(VARIANT, PRICES, TERMS, json!({}));
        s.edge(VARIANT, PRICES, PRICES, json!({}));
    });
    let (rows, _) = listed(&w).await;
    assert_eq!(
        rows,
        said(&[("Offer", Some(2)), ("Prices", Some(1)), ("Terms", Some(1))])
    );

    let w = offers(|s| {
        let mut gone = edge(950_000, VARIANT, TERMS, PRICES, json!({}));
        if let RowOp::Upsert { values, .. } = &mut gone {
            values.insert("lifecycle".into(), json!("archived"));
        }
        s.ops.push(gone);
    });
    assert_eq!(listed(&w).await.0.len(), 3);
}

/// What is searched, filtered or linked from is found as itself: the words of a
/// variant's name find it, and one that is the source of a link is drawn beside its
/// main file without a hidden row being counted short.
#[tokio::test(flavor = "current_thread")]
async fn a_variant_is_found_by_its_own_name() {
    let w = offers(|s| s.edge("okf:links_to", FOR_ACME, TERMS, json!({})));
    let find = |more: Value| {
        let mut input = json!({"target": target(), "collection": id(OFFERS)});
        for (key, value) in more.as_object().expect("members") {
            input[key] = value.clone();
        }
        let asked = w.d.call("graph.find", input);
        async move {
            let page = asked.await.expect("a page");
            let page: keeper_graph_api::GraphFindVm = serde_json::from_value(page).expect("shape");
            let hits = page.groups.iter().flat_map(|group| &group.hits);
            hits.map(|hit| hit.node.title.clone()).collect::<Vec<_>>()
        }
    };
    assert_eq!(find(json!({"text": "acme"})).await, ["Offer Acme"]);
    let tied = json!({"outgoing": [VARIANT]});
    assert_eq!(find(tied).await, ["Offer Acme", "Offer Bolt"]);

    let selected = json!({"focus": id(OFFERS), "selected": id(TERMS), "rows_per_stone": 2});
    let frame = w.frame(selected).await;
    let shown = stone(&frame, OFFERS);
    let titles: Vec<&str> = shown.rows.iter().map(|r| r.node.title.as_str()).collect();
    assert_eq!(titles, ["Offer", "Terms"], "no more than it was asked for");
    assert_eq!((shown.entries, shown.hidden_nodes), (3, 1));
    let selected = json!({"focus": id(OFFERS), "selected": id(TERMS), "rows_per_stone": 8,
                          "mode": "title"});
    let frame = w.frame(selected).await;
    let shown = stone(&frame, OFFERS);
    let titles: Vec<&str> = shown.rows.iter().map(|r| r.node.title.as_str()).collect();
    assert_eq!(titles, ["Terms", "Offer Acme"]);
    assert_eq!(shown.hidden_nodes, 2, "of three rows one is drawn");

    // One that is looked at itself is no row of the stone.
    let frame = w
        .frame(json!({"focus": id(OFFERS), "selected": id(FOR_ACME), "rows_per_stone": 8}))
        .await;
    assert_eq!(row_titles(&frame, OFFERS), ["Offer", "Prices", "Terms"]);
}

/// The inspector names the variants of a main file and the main file of a variant,
/// and says where one can be made: of a file, in a drive that knows variants.
#[tokio::test(flavor = "current_thread")]
async fn the_inspector_leads_to_the_variants_and_back() {
    let locator = json!({"$locator": {"kind": "internal", "management": "managed",
        "locator": format!("files:{DB}/{}", id(960)), "selector": null, "version": null,
        "format": null}});
    for known in [true, false] {
        let w = offers(|s| {
            s.member(OFFERS, 906, "Resource", "Deck", locator.clone(), None);
            if known {
                let means = json!({"$definition": {"defines": VARIANT, "of": "relation",
                    "status": "active"}});
                s.node(970, "Vocabulary", VARIANT, means);
            }
        });
        let titles = |view: &Value, key: &str| -> Vec<String> {
            let nodes = view[key].as_array().cloned().unwrap_or_default();
            let title = |n: &Value| n["title"].as_str().expect("a title").to_owned();
            nodes.iter().map(title).collect()
        };
        let main = w.view(&id(OFFER)).await.expect("the main file");
        assert_eq!(titles(&main, "variants"), ["Offer Acme", "Offer Bolt"]);
        assert!(main.get("variant_of").is_none());
        let variant = w.view(&id(FOR_ACME)).await.expect("a variant");
        assert_eq!(variant["variant_of"]["title"], "Offer");
        assert!(variant.get("variants").is_none());
        // No file is behind these two.
        assert_eq!(main["can_vary"], false);
        let deck = w.view(&id(906)).await.expect("a file");
        assert_eq!(deck["can_vary"], known);
        assert_eq!(w.view(&id(OFFERS)).await.expect("it")["can_vary"], false);
    }
}

// ── D-109: what a node stands for ──────────────────────────────────────

const HELD: u32 = 800;
const DRIVE: u32 = 801;
const DOCS: u32 = 802;
const YEAR: u32 = 803;
const PLAN: u32 = 804;
const RULES: u32 = 805;
const RULE: u32 = 806;
const OLD_RULES: u32 = 807;
const OLD_RULE: u32 = 808;
const SWITCH: u32 = 809;
const IDEA: u32 = 810;
const PAGE: u32 = 811;
const FOREIGN: u32 = 812;
const NAMELESS: u32 = 813;
const OUTSIDE_SWITCH: u32 = 814;
const LIST: u32 = 815;
const FOREIGN_LIST: u32 = 816;
const PAST_SWITCH: u32 = 817;
/// A node's entry is numbered so much higher.
const ENTRY: u32 = 8_000;

/// What the tests below read, and what each stands for.
const STANDS: [(u32, Option<GraphStandsFor>); 17] = [
    (DRIVE, Some(GraphStandsFor::Folder)),
    (DOCS, Some(GraphStandsFor::Folder)),
    (YEAR, Some(GraphStandsFor::Folder)),
    (PLAN, Some(GraphStandsFor::File)),
    (RULES, Some(GraphStandsFor::Setting)),
    (RULE, Some(GraphStandsFor::Setting)),
    (OLD_RULES, Some(GraphStandsFor::Setting)),
    // Two folders down: no longer directly in the settings.
    (OLD_RULE, Some(GraphStandsFor::File)),
    (SWITCH, Some(GraphStandsFor::Setting)),
    (IDEA, Some(GraphStandsFor::Graph)),
    (LIST, Some(GraphStandsFor::Graph)),
    // Its `source` says it, whatever else it is.
    (PAGE, None),
    (OUTSIDE_SWITCH, None),
    // It names something, and nothing of this drive.
    (FOREIGN, None),
    (NAMELESS, None),
    (FOREIGN_LIST, None),
    // What it configured, it configures no more.
    (PAST_SWITCH, Some(GraphStandsFor::Graph)),
];

fn located(kind: &str, locator: &str) -> Value {
    json!({"$locator": {"kind": kind, "management": "managed", "locator": locator,
        "selector": null, "version": null, "format": null}})
}

/// The brief's world and a folder `Held` with a node of each of [`STANDS`]; the
/// drive's files but for the entries `without`, or none at all.
fn world_of_references(files: bool, without: &[u32]) -> World {
    use crate::ui::entry_edits::tests::entry;
    let names = |n: u32| format!("files:{DB}/{}", id(ENTRY + n));
    let folder = |n: u32| json!({"okf:directory": names(n)});
    let file = |n: u32| located("internal", &names(n));
    world_with(|s| {
        let mut rules = folder(RULES);
        rules["keeper:module"] = json!("settings");
        let abroad = format!("files:elsewhere/{}", id(ENTRY));
        s.member(ROOT, HELD, "Collection", "Held", json!({}), Some("c"));
        for (owner, n, kind, title, properties) in [
            (HELD, DRIVE, "Collection", "main", folder(DRIVE)),
            (DRIVE, DOCS, "Collection", "docs", folder(DOCS)),
            (DOCS, YEAR, "Collection", "2026", folder(YEAR)),
            (YEAR, PLAN, "Resource", "The plan", file(PLAN)),
            (DRIVE, RULES, "Collection", "settings", rules),
            (RULES, RULE, "Resource", "A rule", file(RULE)),
            (RULES, OLD_RULES, "Collection", "old", folder(OLD_RULES)),
            (OLD_RULES, OLD_RULE, "Resource", "Old", file(OLD_RULE)),
            (HELD, SWITCH, "Resource", "A switch", json!({})),
            (HELD, IDEA, "Concept", "An idea", json!({})),
            (HELD, LIST, "Collection", "A list", json!({})),
            (
                HELD,
                PAGE,
                "Resource",
                "A page",
                located("https", "https://example.org/a"),
            ),
            (
                HELD,
                OUTSIDE_SWITCH,
                "Resource",
                "A page that configures",
                located("https", "https://example.org/b"),
            ),
            (
                HELD,
                FOREIGN,
                "Resource",
                "Another drive's",
                located("internal", &abroad),
            ),
            (
                HELD,
                NAMELESS,
                "Resource",
                "No entry",
                located("internal", "keeper:drive/notes"),
            ),
            (
                HELD,
                FOREIGN_LIST,
                "Collection",
                "Another drive's folder",
                json!({"okf:directory": abroad.clone()}),
            ),
            (HELD, PAST_SWITCH, "Resource", "A past switch", json!({})),
        ] {
            s.member(owner, n, kind, title, properties, None);
        }
        for (from, to) in [(SWITCH, YEAR), (SWITCH, DOCS), (OUTSIDE_SWITCH, DOCS)] {
            s.edge("keeper:configures", from, to, json!({}));
        }
        let RowOp::Upsert { mut values, .. } =
            edge(399_998, "keeper:configures", PAST_SWITCH, DOCS, json!({}))
        else {
            panic!("an edge is written");
        };
        values.insert("lifecycle".into(), json!("archived"));
        s.ops.push(row("kg_edges", values));
        let at = |n: u32, parent: u32, name: &str, kind: &str| {
            let row = entry(ENTRY + n, ENTRY + parent, name, kind, "live");
            (files && !without.contains(&n)).then_some(row)
        };
        s.ops.extend(
            [
                at(DRIVE, DRIVE, "", "dir"),
                at(DOCS, DRIVE, "docs", "dir"),
                at(YEAR, DOCS, "2026", "dir"),
                at(PLAN, YEAR, "plan.md", "file"),
                at(RULES, DRIVE, "settings", "dir"),
                at(RULE, RULES, "rule.toml", "file"),
                at(OLD_RULES, RULES, "old", "dir"),
                at(OLD_RULE, OLD_RULES, "old.toml", "file"),
            ]
            .into_iter()
            .flatten(),
        );
    })
}

async fn seen(w: &World, n: u32) -> GraphViewNodeVm {
    serde_json::from_value(w.view(&id(n)).await.expect("a node")).expect("shape")
}

/// E01-REQ-01: what a node stands for, the same in the frame, in `graph.find`, as
/// a node beside another and in the inspector; absent where it cannot be told.
#[tokio::test(flavor = "current_thread")]
async fn a_node_says_what_it_stands_for_wherever_it_is_named() {
    // The drive's files are not asked: the node alone says it.
    for files in [true, false] {
        let w = world_of_references(files, &[]);
        for (n, stands) in STANDS {
            let vm = seen(&w, n).await;
            assert_eq!(vm.node.stands_for, stands, "the inspector on {n}");
            let frame = w
                .frame(json!({"focus": id(n), "mode": "records", "rows_per_stone": 1}))
                .await;
            let drawn = frame.stones.iter().find_map(|stone| {
                let row = stone.rows.iter().find(|row| row.node.id == id(n));
                (row.map(|row| &row.node)).or((stone.node.id == id(n)).then_some(&stone.node))
            });
            assert_eq!(drawn.expect("drawn").stands_for, stands, "the frame on {n}");
            let title = &vm.node.title;
            let found =
                w.d.call("graph.find", json!({"target": target(), "text": title}))
                    .await
                    .expect("found");
            let found: keeper_graph_api::GraphFindVm =
                serde_json::from_value(found).expect("shape");
            let hit = found
                .groups
                .iter()
                .flat_map(|group| &group.hits)
                .find(|hit| hit.node.id == id(n));
            assert_eq!(
                hit.expect("a hit").node.stands_for,
                stands,
                "`graph.find` on {n}"
            );
        }
    }
    // So does a query's answer.
    let w = world_of_references(true, &[]);
    let query = "MATCH (n:File) WHERE n.title = 'The plan' RETURN n";
    let answer =
        w.d.call("graph.cypher", json!({"target": target(), "query": query}))
            .await
            .expect("an answer");
    let cell = &answer["rows"][0][0]["nodes"][0];
    assert_eq!(cell["node"]["stands_for"], "file", "{answer}");
    assert_eq!(cell["collection"]["stands_for"], "folder");
    // Absent, not null: an answer has it only where it says something.
    let page = world_of_references(true, &[]);
    let page = page.view(&id(PAGE)).await.expect("a node");
    assert_eq!(page["node"].get("stands_for"), None);
    assert_eq!(page["node"]["source"], "https");
    assert_eq!(page.get("configures"), None);
}

/// A setting says what it configures, by title, and what is gone is not named.
#[tokio::test(flavor = "current_thread")]
async fn a_setting_names_what_it_configures() {
    let w = world_of_references(true, &[]);
    let vm = seen(&w, SWITCH).await;
    let titles: Vec<&str> = vm.configures.iter().map(|n| n.title.as_str()).collect();
    assert_eq!(titles, ["2026", "docs"]);
    assert!(vm.locator.is_none(), "it names no entry");
    assert!(seen(&w, PAST_SWITCH).await.configures.is_empty());
}

/// E01-REQ-06: a file's, a folder's and a setting's whole path in the drive,
/// without the drive's root, whose own is empty; a folder says nothing else that
/// a file's locator says.
#[tokio::test(flavor = "current_thread")]
async fn the_inspector_says_the_whole_path_in_the_drive() {
    let w = world_of_references(true, &[]);
    for (n, path) in [
        (DRIVE, Some("")),
        (DOCS, Some("docs")),
        (YEAR, Some("docs/2026")),
        (PLAN, Some("docs/2026/plan.md")),
        (RULES, Some("settings")),
        (RULE, Some("settings/rule.toml")),
        (OLD_RULE, Some("settings/old/old.toml")),
        (PAGE, None),
        (FOREIGN, None),
        (NAMELESS, None),
    ] {
        let named = seen(&w, n).await.locator.expect("a locator");
        assert_eq!(named.path.as_deref(), path, "{n}");
    }
    for n in [IDEA, LIST, FOREIGN_LIST] {
        assert!(seen(&w, n).await.locator.is_none(), "{n}");
    }
    let folder = w.view(&id(YEAR)).await.expect("a node");
    assert_eq!(
        folder["locator"],
        json!({"kind": "internal", "management": null, "locator": null, "entry_id": null,
               "path": "docs/2026", "format": null})
    );
}

/// E01-REQ-07: with a row of the way missing, the entry itself gone, or none of
/// the drive's files here, no path is said, and the node still says what it is.
#[tokio::test(flavor = "current_thread")]
async fn a_path_that_is_not_all_here_is_not_said() {
    for (files, without, unknown, known) in [
        (true, vec![DOCS], vec![DOCS, YEAR, PLAN], vec![DRIVE, RULE]),
        (true, vec![PLAN], vec![PLAN], vec![YEAR]),
        (true, vec![DRIVE], vec![DOCS, PLAN, RULE], vec![]),
        (false, vec![], vec![DRIVE, DOCS, PLAN, RULE], vec![]),
    ] {
        let w = world_of_references(files, &without);
        for n in unknown {
            let vm = seen(&w, n).await;
            let named = vm.locator.expect("a locator");
            assert_eq!(named.path, None, "{n} without {without:?}");
            assert_eq!(named.kind.as_deref(), Some("internal"));
            assert!(vm.node.stands_for.is_some());
        }
        for n in known {
            let named = seen(&w, n).await.locator.expect("a locator");
            assert!(named.path.is_some(), "{n} without {without:?}");
        }
    }
    // A file in the bin has no place in the drive.
    let w = world_of_references(true, &[PLAN]);
    let binned = crate::ui::entry_edits::tests::entry(
        ENTRY + PLAN,
        ENTRY + YEAR,
        "plan.md",
        "file",
        "deleted",
    );
    w._replica.mutate(vec![binned]).expect("binned");
    let named = seen(&w, PLAN).await.locator.expect("a locator");
    assert_eq!(named.path, None);
}

// ── D-126: priority -> last updated DESC -> title -> id ────────────────

fn ulid_at(ms: u64, rand: u128) -> String {
    ulid::Ulid::from_parts(ms, rand).to_string()
}

fn node_at(n: u32, kind: &str, title: &str, properties: Value, updated_event_id: &str) -> RowOp {
    let mut values = raw_node(n, DB, kind, title, properties);
    values.insert("updated_event_id".into(), json!(updated_event_id));
    row("kg_nodes", values)
}

fn entry_at(entry_n: u32, domain: &str, name: &str, kind: &str, updated_event_id: &str) -> RowOp {
    upsert(
        "files_entries",
        json!({
            "id": id(entry_n),
            "domain": domain,
            "drive_key": format!("{domain}/main"),
            "parent_id": id(90_000),
            "name": name,
            "name_fold": name.to_lowercase(),
            "kind": kind,
            "content_id": null,
            "size": null,
            "media_type": null,
            "mtime_ms": 1,
            "mode": "normal",
            "revision": "1",
            "lifecycle": "live",
            "created_event_id": "e",
            "updated_event_id": updated_event_id,
            "updated_seq": "1",
            "author_actor": "ana",
            "author_client": "dev1",
        }),
    )
}

/// D-126: default sort is `updated` (`priority -> updated_ms DESC -> title -> id`),
/// combining `kg_nodes.updated_event_id` and same-domain `files_entries.updated_event_id`,
/// tying exact millisecond collisions by `title` ASC and placing missing/non-ULID times last.
#[tokio::test(flavor = "current_thread")]
async fn updated_sort_orders_by_priority_then_later_of_node_and_file_updated_desc() {
    const BOX: u32 = 81_000;
    const T_OLD: u64 = 1_796_000_000_000;
    const T_MID: u64 = 1_796_100_000_000;
    const T_TIE: u64 = 1_796_200_000_000;
    const T_NEW: u64 = 1_796_300_000_000;
    const T_NEWEST: u64 = 1_796_400_000_000;
    const T_FOREIGN: u64 = 1_796_900_000_000;

    let locator = |domain: &str, entry_n: u32| {
        json!({
            "$locator": {
                "kind": "internal",
                "management": "managed",
                "locator": format!("files:{domain}/{}", id(entry_n)),
                "selector": null,
                "version": null,
                "format": "markdown"
            }
        })
    };

    let w = world_with(|s| {
        s.member(ROOT, BOX, "Collection", "Updated box", json!({}), None);
        // Priority 10, oldest timestamp — still first because priority always leads.
        s.ops.push(node_at(
            BOX + 1,
            "Resource",
            "Zeta pinned",
            json!({"keeper:priority": 10}),
            &ulid_at(T_OLD, 1),
        ));
        s.edge("contains", BOX, BOX + 1, json!({"order_key": "z"}));

        // Priority 50, no timestamp — still before every unnumbered item.
        s.ops.push(node_at(
            BOX + 2,
            "Resource",
            "Mid pinned",
            json!({"keeper:priority": 50}),
            "e",
        ));
        s.edge("contains", BOX, BOX + 2, json!({"order_key": "y"}));

        // Unnumbered file: node is old, file entry in same domain is newest -> file wins!
        s.ops.push(node_at(
            BOX + 3,
            "Resource",
            "File newer",
            locator(DB, 91_003),
            &ulid_at(T_OLD, 2),
        ));
        s.ops.push(entry_at(
            91_003,
            DB,
            "file-newer.md",
            "file",
            &ulid_at(T_NEWEST, 3),
        ));
        s.edge("contains", BOX, BOX + 3, json!({"order_key": "x"}));

        // Unnumbered folder (`okf:directory`): node is newer than its dir entry -> node wins!
        s.ops.push(node_at(
            BOX + 4,
            "Collection",
            "Folder node newer",
            json!({"okf:directory": format!("files:{DB}/{}", id(91_004))}),
            &ulid_at(T_NEW, 4),
        ));
        s.ops
            .push(entry_at(91_004, DB, "folder", "dir", &ulid_at(T_OLD, 5)));
        s.edge("contains", BOX, BOX + 4, json!({"order_key": "w"}));

        // Exact millisecond tie: "Tie B" has higher random ULID bits than "Tie A",
        // yet "Tie A" must come before "Tie B" by title ASC!
        s.ops.push(node_at(
            BOX + 5,
            "Resource",
            "Tie B",
            json!({}),
            &ulid_at(T_TIE, 999_999),
        ));
        s.edge("contains", BOX, BOX + 5, json!({"order_key": "a"}));
        s.ops.push(node_at(
            BOX + 6,
            "Resource",
            "Tie A",
            json!({}),
            &ulid_at(T_TIE, 1),
        ));
        s.edge("contains", BOX, BOX + 6, json!({"order_key": "b"}));

        // Foreign-domain file entry has a far-newer timestamp, which must be ignored;
        // node's own T_MID stands.
        s.ops.push(node_at(
            BOX + 7,
            "Resource",
            "Foreign ref",
            locator("other", 91_007),
            &ulid_at(T_MID, 6),
        ));
        s.ops.push(entry_at(
            91_007,
            "other",
            "foreign.md",
            "file",
            &ulid_at(T_FOREIGN, 7),
        ));
        s.edge("contains", BOX, BOX + 7, json!({"order_key": "c"}));

        // Non-ULID placeholder `"e"` -> updated_ms is None -> sorted last by title ASC.
        s.ops
            .push(node_at(BOX + 8, "Resource", "No time B", json!({}), "e"));
        s.edge("contains", BOX, BOX + 8, json!({"order_key": "0"}));
        s.ops
            .push(node_at(BOX + 9, "Resource", "No time A", json!({}), "e"));
        s.edge("contains", BOX, BOX + 9, json!({"order_key": "1"}));
    });

    let expected_titles = [
        "Zeta pinned",
        "Mid pinned",
        "File newer",
        "Folder node newer",
        "Tie A",
        "Tie B",
        "Foreign ref",
        "No time A",
        "No time B",
    ];
    let expected_ms = [
        Some(T_OLD as i64),
        None,
        Some(T_NEWEST as i64),
        Some(T_NEW as i64),
        Some(T_TIE as i64),
        Some(T_TIE as i64),
        Some(T_MID as i64),
        None,
        None,
    ];

    // 1. graph.river (default unchosen sort = updated, rows_per_stone = 8).
    let frame = w
        .frame(json!({"focus": id(BOX), "rows_per_stone": 8}))
        .await;
    let st = stone(&frame, BOX);
    assert_eq!(
        (st.view.sort.as_str(), st.view.sort_chosen),
        ("updated", false)
    );
    assert_eq!(row_titles(&frame, BOX), expected_titles[..8]);
    let row_ms: Vec<Option<i64>> = st.rows.iter().map(|r| r.node.updated_ms).collect();
    assert_eq!(row_ms, expected_ms[..8]);

    // 2. graph.find direct listing without explicit sort.
    let listed: keeper_graph_api::GraphFindVm = serde_json::from_value(
        w.d.call(
            "graph.find",
            json!({"target": target(), "collection": id(BOX)}),
        )
        .await
        .expect("listed"),
    )
    .expect("shape");
    let found_hits: Vec<&keeper_graph_api::GraphFindHitVm> =
        listed.groups.iter().flat_map(|g| &g.hits).collect();
    assert_eq!(
        found_hits
            .iter()
            .map(|h| h.node.title.as_str())
            .collect::<Vec<_>>(),
        expected_titles
    );
    assert_eq!(
        found_hits
            .iter()
            .map(|h| h.node.updated_ms)
            .collect::<Vec<_>>(),
        expected_ms
    );

    // 3. graph.find text search without explicit sort defaults to `updated`.
    let searched: keeper_graph_api::GraphFindVm = serde_json::from_value(
        w.d.call(
            "graph.find",
            json!({"target": target(), "collection": id(BOX), "text": "Tie"}),
        )
        .await
        .expect("searched"),
    )
    .expect("shape");
    let tie_titles: Vec<&str> = searched
        .groups
        .iter()
        .flat_map(|g| &g.hits)
        .map(|h| h.node.title.as_str())
        .collect();
    assert_eq!(tie_titles, ["Tie A", "Tie B"]);

    // 4. graph.view_node exposes consistent `node.updated_ms`.
    assert_eq!(
        seen(&w, BOX + 3).await.node.updated_ms,
        Some(T_NEWEST as i64)
    );
    assert_eq!(seen(&w, BOX + 8).await.node.updated_ms, None);

    // 5. Explicit `sort: "order"` still respects order_key after priority.
    let ordered: keeper_graph_api::GraphFindVm = serde_json::from_value(
        w.d.call(
            "graph.find",
            json!({"target": target(), "collection": id(BOX), "sort": "order"}),
        )
        .await
        .expect("ordered"),
    )
    .expect("shape");
    let ordered_titles: Vec<&str> = ordered
        .groups
        .iter()
        .flat_map(|g| &g.hits)
        .map(|h| h.node.title.as_str())
        .collect();
    assert_eq!(
        ordered_titles[..4],
        ["Zeta pinned", "Mid pinned", "No time B", "No time A"]
    );
}

/// D-126 fallback: simplified replicas without `files_entries` or without
/// `updated_event_id` columns still answer `graph.river` and `graph.find`
/// cleanly without SQL errors.
#[tokio::test(flavor = "current_thread")]
async fn updated_sort_falls_back_when_files_entries_or_updated_event_id_is_missing() {
    const BOX: u32 = 82_000;
    const T1: u64 = 1_796_100_000_000;
    const T2: u64 = 1_796_200_000_000;

    let make_replica = |drop_sql: &[&str]| {
        let dir = tempdir().expect("tempdir");
        let db_path = dir.path().join("graph.sqlite");
        let replica = open(dir.path());
        let mut s = Seed::new();
        s.node(
            ROOT,
            "Collection",
            "tgdrive",
            json!({"okf:profile_version": 3}),
        );
        s.member(ROOT, BOX, "Collection", "Box", json!({}), None);
        s.ops.push(node_at(
            BOX + 1,
            "Resource",
            "Alpha older",
            json!({"$locator": {"kind": "internal", "management": "managed",
                "locator": format!("files:{DB}/{}", id(92_001)),
                "selector": null, "version": null, "format": "markdown"}}),
            &ulid_at(T1, 1),
        ));
        s.edge("contains", BOX, BOX + 1, json!({}));
        s.ops.push(node_at(
            BOX + 2,
            "Resource",
            "Zebra newer",
            json!({}),
            &ulid_at(T2, 2),
        ));
        s.edge("contains", BOX, BOX + 2, json!({}));
        replica.mutate(s.ops).expect("seed");

        // Alter the schema on the live SQLite file AFTER `open()` so reopening
        // cannot re-create dropped tables or columns.
        let conn = rusqlite::Connection::open(&db_path).expect("sqlite");
        for stmt in drop_sql {
            conn.execute_batch(stmt).expect("alter schema");
        }
        drop(conn);

        (dir, replica)
    };

    // Case A: `files_entries` table absent -> falls back to `kg_nodes.updated_event_id`.
    {
        let (_dir, replica) = make_replica(&["DROP TABLE files_entries;"]);
        assert!(replica
            .query("SELECT 1 FROM files_entries LIMIT 0", &[])
            .is_err());
        let source = Source {
            database: DB.to_owned(),
            replica: Arc::clone(&replica) as Arc<dyn Replica>,
            actor: "ana".to_owned(),
            client: "dev1".to_owned(),
        };
        let input: keeper_graph_api::River = serde_json::from_value(
            json!({"target": target(), "focus": id(BOX), "rows_per_stone": 4}),
        )
        .expect("input");
        let frame = crate::river::frame(&source, &input).expect("frame without files_entries");
        let rows: Vec<(&str, Option<i64>)> = stone(&frame, BOX)
            .rows
            .iter()
            .map(|r| (r.node.title.as_str(), r.node.updated_ms))
            .collect();
        assert_eq!(
            rows,
            [
                ("Zebra newer", Some(T2 as i64)),
                ("Alpha older", Some(T1 as i64)),
            ]
        );
    }

    // Case B: `files_entries` exists without `updated_event_id` -> falls back to `kg_nodes`.
    {
        let (_dir, replica) = make_replica(&[
            "DROP TABLE files_entries; CREATE TABLE files_entries (id TEXT PRIMARY KEY, domain TEXT NOT NULL);",
        ]);
        assert!(replica
            .query("SELECT updated_event_id FROM files_entries LIMIT 0", &[])
            .is_err());
        let source = Source {
            database: DB.to_owned(),
            replica: Arc::clone(&replica) as Arc<dyn Replica>,
            actor: "ana".to_owned(),
            client: "dev1".to_owned(),
        };
        let input: keeper_graph_api::River = serde_json::from_value(
            json!({"target": target(), "focus": id(BOX), "rows_per_stone": 4}),
        )
        .expect("input");
        let frame =
            crate::river::frame(&source, &input).expect("frame without files updated_event_id");
        let titles: Vec<&str> = stone(&frame, BOX)
            .rows
            .iter()
            .map(|r| r.node.title.as_str())
            .collect();
        assert_eq!(titles, ["Zebra newer", "Alpha older"]);
    }

    // Case C: neither `files_entries` nor `kg_nodes.updated_event_id` exists -> `NULL`, falls back to title ASC.
    {
        let (_dir, replica) = make_replica(&[
            "DROP TABLE files_entries;
             CREATE TABLE kg_nodes_min (
               id TEXT PRIMARY KEY, graph TEXT NOT NULL, kind TEXT NOT NULL, title TEXT NOT NULL,
               description TEXT, description_source_id TEXT, properties TEXT NOT NULL,
               lifecycle TEXT NOT NULL, merged_into_id TEXT, revision TEXT NOT NULL,
               lifecycle_revision TEXT NOT NULL
             );
             INSERT INTO kg_nodes_min SELECT id, graph, kind, title, description, description_source_id,
               properties, lifecycle, merged_into_id, revision, lifecycle_revision FROM kg_nodes;
             DROP TABLE kg_nodes;
             ALTER TABLE kg_nodes_min RENAME TO kg_nodes;",
        ]);
        assert!(replica
            .query("SELECT updated_event_id FROM kg_nodes LIMIT 0", &[])
            .is_err());
        let source = Source {
            database: DB.to_owned(),
            replica: Arc::clone(&replica) as Arc<dyn Replica>,
            actor: "ana".to_owned(),
            client: "dev1".to_owned(),
        };
        let input: keeper_graph_api::River = serde_json::from_value(
            json!({"target": target(), "focus": id(BOX), "rows_per_stone": 4}),
        )
        .expect("input");
        let frame =
            crate::river::frame(&source, &input).expect("frame without any updated_event_id");
        let rows: Vec<(&str, Option<i64>)> = stone(&frame, BOX)
            .rows
            .iter()
            .map(|r| (r.node.title.as_str(), r.node.updated_ms))
            .collect();
        assert_eq!(rows, [("Alpha older", None), ("Zebra newer", None)]);
    }
}

/// D-126 performance: a large folder (3 000 entries, like `media/recordings`)
/// sorts by `updated` in one query using a primary-key lookup on `files_entries`
/// (no full table scan on `files_entries`, no N+1).
#[tokio::test(flavor = "current_thread")]
async fn updated_sort_uses_primary_key_lookup_on_files_entries_for_large_folder() {
    const REC: u32 = 83_000;
    const COUNT: u32 = 3_000;
    const BASE_MS: u64 = 1_796_000_000_000;

    let w = world_with(|s| {
        s.member(ROOT, REC, "Collection", "recordings", json!({}), None);
        for i in 0..COUNT {
            let n = REC + 1 + i;
            let entry_n = 200_000 + i;
            let file_ms = BASE_MS + u64::from(i) * 1_000;
            s.ops.push(node_at(
                n,
                "Resource",
                &format!("Rec {i:04}"),
                json!({"$locator": {"kind": "internal", "management": "managed",
                    "locator": format!("files:{DB}/{}", id(entry_n)),
                    "selector": null, "version": null, "format": "markdown"}}),
                &ulid_at(BASE_MS, u128::from(i)),
            ));
            s.ops.push(entry_at(
                entry_n,
                DB,
                &format!("rec-{i:04}.md"),
                "file",
                &ulid_at(file_ms, u128::from(i)),
            ));
            s.edge("contains", REC, n, json!({}));
        }
    });

    // Verify SQLite EXPLAIN QUERY PLAN uses primary-key index lookup on `files_entries`
    // and evaluates the correlated subquery at most once per candidate row (`NULLS LAST`).
    let graph = crate::ui::Graph::new(w._replica.as_ref(), DB);
    let node_sql = crate::river::node_sql(graph.updated_schema().expect("schema"));
    let plan_sql = format!(
        "EXPLAIN QUERY PLAN SELECT {node_sql} \
         FROM kg_edges e CROSS JOIN kg_nodes n ON n.graph = e.graph AND n.id = e.to_id \
         WHERE e.graph = ?1 AND e.from_id = ?2 AND e.type = 'contains' AND e.lifecycle = 'active' \
         AND n.lifecycle = 'active' AND n.merged_into_id IS NULL \
         GROUP BY n.id \
         ORDER BY number IS NULL, number, updated_ts DESC NULLS LAST, n.title, n.id \
         LIMIT 100 OFFSET 0"
    );
    let plan_rows = w
        ._replica
        .query(&plan_sql, &[json!(DB), json!(id(REC))])
        .expect("explain query plan");
    let details: Vec<String> = plan_rows
        .iter()
        .filter_map(|r| r.get("detail").and_then(Value::as_str).map(str::to_owned))
        .collect();
    let file_index_probes = details
        .iter()
        .filter(|d| d.contains("SEARCH f USING") && d.contains("INDEX"))
        .count();
    assert_eq!(
        file_index_probes, 1,
        "expected exactly one PK index lookup on files_entries, got: {details:?}"
    );
    assert!(
        !details.iter().any(|d| d.contains("SCAN f")),
        "unexpected full table scan on files_entries: {details:?}"
    );

    // Verify top hits of the 3 000-entry folder come back newest-first by file update time.
    let listed: keeper_graph_api::GraphFindVm = serde_json::from_value(
        w.d.call(
            "graph.find",
            json!({"target": target(), "collection": id(REC), "limit": 5}),
        )
        .await
        .expect("listed"),
    )
    .expect("shape");
    assert_eq!(listed.count, COUNT);
    let top: Vec<(&str, Option<i64>)> = listed
        .groups
        .iter()
        .flat_map(|g| &g.hits)
        .map(|h| (h.node.title.as_str(), h.node.updated_ms))
        .collect();
    assert_eq!(
        top,
        [
            ("Rec 2999", Some((BASE_MS + 2_999_000) as i64)),
            ("Rec 2998", Some((BASE_MS + 2_998_000) as i64)),
            ("Rec 2997", Some((BASE_MS + 2_997_000) as i64)),
            ("Rec 2996", Some((BASE_MS + 2_996_000) as i64)),
            ("Rec 2995", Some((BASE_MS + 2_995_000) as i64)),
        ]
    );
}

/// D-126 edge cases: folder `okf:directory` entry newer than node, lowercase vs
/// invalid ULIDs, trailing locator segments & external locators, `graph.level`
/// order, `graph.find` under missing schema, and `graph.view_node` on an
/// archived file node whose `files_entries` row is absent.
#[tokio::test(flavor = "current_thread")]
async fn updated_sort_handles_folder_entries_ulid_edges_level_and_archived_view_node() {
    const BOX: u32 = 88_000;
    const T_OLD: u64 = 1_796_050_000_000;
    const T_LOWER: u64 = 1_796_150_000_000;
    const T_DIR_NEWER: u64 = 1_796_350_000_000;
    const T_HUGE: u64 = 1_796_950_000_000;

    let w = world_with(|s| {
        s.member(ROOT, BOX, "Collection", "Edges box", json!({}), None);
        // Collection whose `files_entries` dir row is newer than `kg_nodes` -> dir wins.
        s.ops.push(node_at(
            BOX + 1,
            "Collection",
            "Dir entry newer",
            json!({"okf:directory": format!("files:{DB}/{}", id(98_001))}),
            &ulid_at(T_OLD, 1),
        ));
        s.ops.push(entry_at(
            98_001,
            DB,
            "dir-entry-newer",
            "dir",
            &ulid_at(T_DIR_NEWER, 2),
        ));
        s.edge("contains", BOX, BOX + 1, json!({}));

        // Lowercase canonical ULID is accepted and decoded accurately.
        s.ops.push(node_at(
            BOX + 2,
            "Resource",
            "Lowercase ulid",
            json!({}),
            &ulid_at(T_LOWER, 3).to_ascii_lowercase(),
        ));
        s.edge("contains", BOX, BOX + 2, json!({}));

        // Invalid ULIDs (leading '8' and forbidden Crockford letters 'I'/'O') -> None.
        s.ops.push(node_at(
            BOX + 3,
            "Resource",
            "Bad leading 8",
            json!({}),
            "81JF0000000000000000000001",
        ));
        s.edge("contains", BOX, BOX + 3, json!({}));
        s.ops.push(node_at(
            BOX + 4,
            "Resource",
            "Bad letter I",
            json!({}),
            "01IF0000000000000000000001",
        ));
        s.edge("contains", BOX, BOX + 4, json!({}));

        // Trailing segment on internal locator + external locator ignore `files_entries`.
        s.ops.push(node_at(
            BOX + 5,
            "Resource",
            "Trailing locator",
            json!({"$locator": {"kind": "internal", "management": "managed",
                "locator": format!("files:{DB}/{}/extra", id(98_005)),
                "selector": null, "version": null, "format": "markdown"}}),
            &ulid_at(T_OLD, 4),
        ));
        s.ops
            .push(entry_at(98_005, DB, "t.md", "file", &ulid_at(T_HUGE, 5)));
        s.edge("contains", BOX, BOX + 5, json!({}));
        s.ops.push(node_at(
            BOX + 6,
            "Resource",
            "External url",
            json!({"$locator": {"kind": "https", "management": "external",
                "locator": format!("files:{DB}/{}", id(98_006)),
                "selector": null, "version": null, "format": null}}),
            &ulid_at(T_OLD, 6),
        ));
        s.ops
            .push(entry_at(98_006, DB, "x.md", "file", &ulid_at(T_HUGE, 7)));
        s.edge("contains", BOX, BOX + 6, json!({}));

        // Archived file node whose `files_entries` row is missing -> `view_node` still
        // reports `kg_nodes.updated_event_id` consistently (`T_LOWER`).
        let mut archived = raw_node(
            BOX + 7,
            DB,
            "Resource",
            "Archived file",
            json!({"$locator": {"kind": "internal", "management": "managed",
                "locator": format!("files:{DB}/{}", id(98_007)),
                "selector": null, "version": null, "format": "markdown"}}),
        );
        archived.insert("lifecycle".into(), json!("archived"));
        archived.insert("updated_event_id".into(), json!(ulid_at(T_LOWER, 8)));
        s.ops.push(row("kg_nodes", archived));
    });

    let frame = w
        .frame(json!({"focus": id(BOX), "rows_per_stone": 8}))
        .await;
    let rows: Vec<(&str, Option<i64>)> = stone(&frame, BOX)
        .rows
        .iter()
        .map(|r| (r.node.title.as_str(), r.node.updated_ms))
        .collect();
    assert_eq!(
        rows,
        [
            ("Dir entry newer", Some(T_DIR_NEWER as i64)),
            ("Lowercase ulid", Some(T_LOWER as i64)),
            ("External url", Some(T_OLD as i64)),
            ("Trailing locator", Some(T_OLD as i64)),
            ("Bad leading 8", None),
            ("Bad letter I", None),
        ]
    );

    // `graph.level` members follow the same default `updated` order.
    let level: keeper_graph_api::GraphLevelVm = serde_json::from_value(
        w.d.call(
            "graph.level",
            json!({"target": target(), "node": id(BOX), "level": 0}),
        )
        .await
        .expect("level"),
    )
    .expect("shape");
    let level_titles: Vec<&str> = level.members.iter().map(|m| m.title.as_str()).collect();
    assert_eq!(
        level_titles,
        [
            "Dir entry newer",
            "Lowercase ulid",
            "External url",
            "Trailing locator",
            "Bad leading 8",
            "Bad letter I",
        ]
    );

    // `graph.view_node` on archived file node (without `files_entries` row) matches `updated_ts_sql`.
    let archived_vm = seen(&w, BOX + 7).await;
    assert_eq!(archived_vm.lifecycle, "archived");
    assert_eq!(archived_vm.node.updated_ms, Some(T_LOWER as i64));

    // `graph.find` also falls back safely when `files_entries` is dropped.
    let dir = tempdir().expect("tempdir");
    let db_path = dir.path().join("graph.sqlite");
    let replica = open(dir.path());
    let mut s = Seed::new();
    s.node(
        ROOT,
        "Collection",
        "tgdrive",
        json!({"okf:profile_version": 3}),
    );
    s.ops.push(node_at(
        BOX + 10,
        "Resource",
        "Older",
        json!({}),
        &ulid_at(T_OLD, 1),
    ));
    s.edge("contains", ROOT, BOX + 10, json!({}));
    s.ops.push(node_at(
        BOX + 11,
        "Resource",
        "Newer",
        json!({}),
        &ulid_at(T_LOWER, 2),
    ));
    s.edge("contains", ROOT, BOX + 11, json!({}));
    replica.mutate(s.ops).expect("seed");
    let conn = rusqlite::Connection::open(&db_path).expect("sqlite");
    conn.execute_batch("DROP TABLE files_entries;")
        .expect("drop");
    drop(conn);
    let source = Source {
        database: DB.to_owned(),
        replica: Arc::clone(&replica) as Arc<dyn Replica>,
        actor: "ana".to_owned(),
        client: "dev1".to_owned(),
    };
    let find_input: keeper_graph_api::Find =
        serde_json::from_value(json!({"target": target(), "collection": id(ROOT)}))
            .expect("find input");
    let parsed = crate::find::parse(&find_input).expect("parsed");
    let found = crate::find::find(&source, &parsed).expect("find without files_entries");
    let found_titles: Vec<&str> = found
        .groups
        .iter()
        .flat_map(|g| &g.hits)
        .map(|h| h.node.title.as_str())
        .collect();
    assert_eq!(found_titles, ["Newer", "Older"]);
}

#[test]
fn find_excluded_tags_obeys_hierarchy_and_combines_with_included_tags() {
    const BOX: u32 = 200;
    let dir = tempdir().expect("tempdir");
    let replica = open(dir.path());
    let mut s = Seed::new();
    s.node(ROOT, "Collection", "tgdrive", json!({}));
    s.node(BOX, "Collection", "Recordings", json!({}));
    s.edge("contains", ROOT, BOX, json!({}));
    let rec_plain = BOX + 1;
    let rec_silence = BOX + 2;
    let rec_meeting = BOX + 3;
    let prefix_trap = BOX + 4;
    let untagged = BOX + 5;
    for (n, title) in [
        (rec_plain, "Plain"),
        (rec_silence, "Silence"),
        (rec_meeting, "Meeting"),
        (prefix_trap, "PrefixTrap"),
        (untagged, "Untagged"),
    ] {
        s.node(n, "Resource", title, json!({}));
        s.edge("contains", BOX, n, json!({}));
    }
    s.tag(901, "recording", &[rec_plain]);
    s.tag(902, "recording/silence", &[rec_silence]);
    s.tag(903, "recording/meeting", &[rec_meeting]);
    s.tag(904, "recordings", &[prefix_trap]);
    replica.mutate(s.ops).expect("seed");
    let source = Source {
        database: DB.to_owned(),
        replica: Arc::clone(&replica) as Arc<dyn Replica>,
        actor: "ana".to_owned(),
        client: "dev1".to_owned(),
    };

    let find_titles = |extra: Value| -> Vec<String> {
        let mut body = json!({"target": target(), "collection": id(BOX), "direct": true});
        for (k, v) in extra.as_object().expect("obj") {
            body[k] = v.clone();
        }
        let input: keeper_graph_api::Find = serde_json::from_value(body).expect("find");
        let parsed = crate::find::parse(&input).expect("parsed");
        let vm = crate::find::find(&source, &parsed).expect("vm");
        let mut titles: Vec<String> = vm
            .groups
            .into_iter()
            .flat_map(|g| g.hits)
            .map(|h| h.node.title)
            .collect();
        titles.sort();
        titles
    };

    // Excluding parent tag excludes the tag itself and descendants, never sibling prefixes (`recordings`).
    assert_eq!(
        find_titles(json!({"excluded_tags": ["recording"]})),
        ["PrefixTrap", "Untagged"]
    );
    // Excluding child tag excludes only that branch; normalisation folds case, `#`, and spaces around `/`.
    assert_eq!(
        find_titles(json!({"excluded_tags": ["#Recording / Silence"]})),
        ["Meeting", "Plain", "PrefixTrap", "Untagged"]
    );
    // Including parent tag while excluding a child tag keeps the remaining sub-hierarchy.
    assert_eq!(
        find_titles(json!({"tags": ["recording"], "excluded_tags": ["recording/silence"]})),
        ["Meeting", "Plain"]
    );
    // Contradictory include/exclude returns empty cleanly.
    assert!(
        find_titles(json!({"tags": ["recording/silence"], "excluded_tags": ["recording"]}))
            .is_empty()
    );
    // Subtree (`direct: false`) and domain-wide (`collection` absent) both enforce `excluded_tags`.
    let subtree_input: keeper_graph_api::Find = serde_json::from_value(json!({
        "target": target(),
        "collection": id(ROOT),
        "direct": false,
        "kind": "Resource",
        "excluded_tags": ["recording"],
    }))
    .expect("subtree");
    let mut subtree_titles: Vec<String> =
        crate::find::find(&source, &crate::find::parse(&subtree_input).expect("p"))
            .expect("vm")
            .groups
            .into_iter()
            .flat_map(|g| g.hits)
            .map(|h| h.node.title)
            .collect();
    subtree_titles.sort();
    assert_eq!(subtree_titles, ["PrefixTrap", "Untagged"]);

    let wide_input: keeper_graph_api::Find = serde_json::from_value(json!({
        "target": target(),
        "kind": "Resource",
        "excluded_tags": ["recording"],
    }))
    .expect("wide");
    let mut wide_titles: Vec<String> =
        crate::find::find(&source, &crate::find::parse(&wide_input).expect("p"))
            .expect("vm")
            .groups
            .into_iter()
            .flat_map(|g| g.hits)
            .map(|h| h.node.title)
            .collect();
    wide_titles.sort();
    assert_eq!(wide_titles, ["PrefixTrap", "Untagged"]);

    // On a topic (`keeper:tag`), `excluded_tags` drops matching sub-tags from the topic's members.
    let topic = BOX + 10;
    let mut t_ops = Seed::new();
    t_ops.node(
        topic,
        "Collection",
        "All Recordings",
        json!({"keeper:tag": "recording"}),
    );
    t_ops.edge("contains", ROOT, topic, json!({}));
    replica.mutate(t_ops.ops).expect("topic");
    let topic_input: keeper_graph_api::Find = serde_json::from_value(json!({
        "target": target(),
        "collection": id(topic),
        "direct": true,
        "excluded_tags": ["recording/silence"],
    }))
    .expect("topic find");
    let mut topic_titles: Vec<String> =
        crate::find::find(&source, &crate::find::parse(&topic_input).expect("p"))
            .expect("vm")
            .groups
            .into_iter()
            .flat_map(|g| g.hits)
            .map(|h| h.node.title)
            .collect();
    topic_titles.sort();
    assert_eq!(topic_titles, ["Meeting", "Plain"]);

    // Validation rejects invalid tags and lists over MAX_FILTERS.
    let bad: keeper_graph_api::Find =
        serde_json::from_value(json!({"target": target(), "excluded_tags": ["!!"]})).expect("bad");
    let err = crate::find::parse(&bad).expect_err("invalid excluded tag");
    assert_eq!(err.code, ErrorCode::InvalidArgument);
    assert_eq!(err.reason, "/excluded_tags");

    let too_many: Vec<String> = (0..=crate::find::MAX_FILTERS)
        .map(|i| format!("t{i}"))
        .collect();
    let over: keeper_graph_api::Find =
        serde_json::from_value(json!({"target": target(), "excluded_tags": too_many}))
            .expect("over");
    let err = crate::find::parse(&over).expect_err("too many excluded tags");
    assert_eq!(err.code, ErrorCode::InvalidArgument);
    assert_eq!(err.reason, "/excluded_tags");
}
