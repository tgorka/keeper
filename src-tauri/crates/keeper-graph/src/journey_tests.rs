//! `graph.find`, `graph.watch` and `graph.edit` (journey story 1.2,
//! RJ/AD-3) over a real on-disk replica seeded as a sync leaves it, through
//! the real dispatchers: the in-process one for a person (Local) and the
//! wire's for a door (`Runtime::wire_dispatcher`). The fixture is fictional:
//! a harbour walk three documents link to, a year of 97 dated entries, and
//! a file and a folder the drive's path places.

use std::future::poll_fn;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use keeper_graph_api::{
    GraphEditAnswerVm, GraphFindVm, GraphViewNodeVm, GraphWatchEventVm, RIVER_LIMITS,
};
use keeper_ports::server::ServerUrl;
use keeper_ports::{CommandResult, LinkState, Replica, ReplicaError, ReplicaState, RowOp, Source};
use keeper_replica::SyncularReplica;
use keeper_runtime::{AppInfo, LocalDispatcher, Runtime, WireDispatcher};
use keeper_runtime_api::{
    BoxStream, DomainRef, Door, EdgeFacts, ErrorCode, Facts, Listener, OpError, OpenProposals,
    ProposalMade, Reply, WireHost, WirePolicy, WriteMode,
};
use serde_json::{json, Map, Value};
use tempfile::tempdir;

use crate::module::{DomainBinding, GraphConfig, GraphModule};
use crate::queue::{Binding, GraphQueue};
use crate::river_tests::{edge, id, node, open, target, unknown, upsert, Seed, DB, SERVER};

// ── fixture ────────────────────────────────────────────────────────────

const ROOT: u32 = 1;
const NOTES: u32 = 2;
const JOURNAL: u32 = 3;
const Y2026: u32 = 4;
const Y2023: u32 = 5;
const WORK: u32 = 6;
const SESSIONS: u32 = 7;
/// A folder's collection: `okf:directory` names it.
const FOLDER: u32 = 8;
/// A collection whose `okf:extra` holds other keys.
const STONE: u32 = 9;
/// A collection whose view is already records / 4 / date.
const VIEWED: u32 = 10;
/// Collections whose `okf:extra`, or its `keeper`, is no object.
const ODD_EXTRA: u32 = 11;
const ODD_KEEPER: u32 = 12;
const HARBOR: u32 = 100;
const LIGHTS: u32 = 101;
const PILOT: u32 = 102;
const JETTY: u32 = 103;
const WINTER: u32 = 104;
/// A `Concept` no collection holds.
const CONCEPT: u32 = 105;
/// A drive's file: `$locator` names it.
const FILE: u32 = 106;
const CALL: u32 = 107;
const LOG: u32 = 108;
const ARCHIVED: u32 = 109;
const GUIDE: u32 = 110;
const VOCAB: u32 = 111;
/// A loop: `Loop a` contains `Loop b`, which contains `Loop a` (and `Loop
/// a` itself).
const LOOP_A: u32 = 12_000;
const LOOP_B: u32 = 12_001;
/// Held by `Loop b` (inside `Loop a`'s scope) and by `Aside`, a root
/// collection whose title sorts first.
const SHARED: u32 = 12_002;
const ASIDE: u32 = 12_003;
/// A `guidance_scope` edge from the guidance to the concept.
const GUIDE_EDGE: u32 = 90_003;
/// The `contains` edge from 2026 to the file.
const FILE_EDGE: u32 = 90_001;
/// An archived `contains` edge from Work to the folder.
const FOLDER_EDGE: u32 = 90_002;
const TAG: u32 = 95_000;

/// 2023's `n`th entry's date: 97 distinct days.
fn day(n: u32) -> String {
    format!("2023-{:02}-{:02}", 1 + n / 28, 1 + n % 28)
}

fn tag_rows(s: &mut Seed, text: &str, nodes: &[u32]) {
    s.ops.push(upsert(
        "kg_tags",
        json!({"graph": DB, "id": id(TAG), "text": text, "label": null, "revision": "1",
               "created_event_id": "e", "updated_event_id": "e",
               "author_actor": "server", "author_client": "server"}),
    ));
    for (i, n) in nodes.iter().enumerate() {
        s.ops.push(upsert(
            "kg_node_tags",
            json!({"graph": DB, "id": id(TAG + 1 + u32::try_from(i).expect("few")),
                   "node_id": id(*n), "tag_id": id(TAG), "created_event_id": "e",
                   "author_actor": "server", "author_client": "server"}),
        ));
    }
}

/// A node row at `revision`, else as [`node`] writes it.
fn node_at(n: u32, kind: &str, title: &str, properties: Value, revision: &str) -> RowOp {
    let RowOp::Upsert { table, values, .. } = node(n, kind, title, properties) else {
        panic!("an upsert");
    };
    let mut values = values;
    values.insert("revision".into(), json!(revision));
    RowOp::Upsert {
        table,
        values,
        base_version: None,
    }
}

fn seeded(replica: &SyncularReplica) {
    let mut s = Seed::new();
    s.node(
        ROOT,
        "Collection",
        "tgdrive",
        json!({"okf:profile_version": 2}),
    );
    let member = |s: &mut Seed, owner: u32, n: u32, kind: &str, title: &str, props: Value| {
        s.member(owner, n, kind, title, props, Some("m"));
    };
    member(
        &mut s,
        ROOT,
        NOTES,
        "Collection",
        "Notes",
        json!({"keeper:priority": 10}),
    );
    member(&mut s, NOTES, JOURNAL, "Collection", "Journal", json!({}));
    member(&mut s, JOURNAL, Y2026, "Collection", "2026", json!({}));
    member(&mut s, JOURNAL, Y2023, "Collection", "2023", json!({}));
    member(&mut s, NOTES, WORK, "Collection", "Work", json!({}));
    member(&mut s, NOTES, SESSIONS, "Collection", "Sessions", json!({}));
    member(
        &mut s,
        NOTES,
        FOLDER,
        "Collection",
        "Photos",
        json!({"okf:directory": format!("files:{DB}/{}", id(5001))}),
    );
    member(
        &mut s,
        NOTES,
        STONE,
        "Collection",
        "Stone",
        json!({"okf:extra": {"other": 1, "keeper": {"x": 2}}}),
    );
    member(
        &mut s,
        NOTES,
        VIEWED,
        "Collection",
        "Viewed",
        json!({"okf:extra": {"keeper": {"view": {"mode": "records", "rows": 4, "sort": "date"}}}}),
    );
    member(
        &mut s,
        NOTES,
        ODD_EXTRA,
        "Collection",
        "Odd extra",
        json!({"okf:extra": "plain"}),
    );
    member(
        &mut s,
        NOTES,
        ODD_KEEPER,
        "Collection",
        "Odd keeper",
        json!({"okf:extra": {"keeper": 5}}),
    );
    member(
        &mut s,
        Y2026,
        HARBOR,
        "Resource",
        "Harbor walk",
        json!({"keeper:priority": 20, "okf:status": "draft", "flag": true,
               "okf:extra": {"date": "2026-12-18"}}),
    );
    member(
        &mut s,
        Y2026,
        LIGHTS,
        "Resource",
        "Harbor lights",
        json!({"okf:status": "done", "flag": 1, "okf:extra": {"date": "2026-12-10"}}),
    );
    member(
        &mut s,
        Y2026,
        PILOT,
        "Resource",
        "Pilot station",
        json!({"keeper:priority": 80}),
    );
    // Found by its description.
    if let Some(RowOp::Upsert { values, .. }) = s.ops.iter_mut().rev().nth(1) {
        values.insert("description".into(), json!("Near the HARBOR mouth"));
    }
    member(
        &mut s,
        Y2026,
        JETTY,
        "Resource",
        "Jetty repairs",
        json!({"okf:status": "draft", "flag": "true",
               "okf:extra": {"place": "the harbor front"}}),
    );
    member(&mut s, Y2026, WINTER, "Resource", "Winter light", json!({}));
    s.node(CONCEPT, "Concept", "Harbor", json!({}));
    s.node(
        FILE,
        "Resource",
        "Tide table",
        json!({"$locator": {"kind": "internal", "management": "managed",
                            "locator": format!("files:{DB}/{}", id(5000)),
                            "selector": null, "version": null, "format": "markdown"}}),
    );
    s.ops.push(edge(
        FILE_EDGE,
        "contains",
        Y2026,
        FILE,
        json!({"order_key": "m"}),
    ));
    s.ops.push(upsert(
        "kg_edges",
        json!({
            "graph": DB, "author_actor": "server", "author_client": "server",
            "id": id(FOLDER_EDGE), "from_id": id(WORK), "to_id": id(FOLDER), "type": "contains",
            "properties": "{}", "lifecycle": "archived", "revision": "2",
            "created_event_id": "e", "updated_event_id": "e",
        }),
    ));
    member(&mut s, WORK, CALL, "Resource", "Client call", json!({}));
    member(&mut s, SESSIONS, LOG, "Resource", "Session log", json!({}));
    for from in [CALL, LOG] {
        s.edge("okf:links_to", from, HARBOR, json!({}));
    }
    // An archived harbour note: never found.
    let RowOp::Upsert { mut values, .. } = node(ARCHIVED, "Resource", "Harbor archive", json!({}))
    else {
        panic!("an upsert");
    };
    values.insert("lifecycle".into(), json!("archived"));
    s.ops.push(RowOp::Upsert {
        table: "kg_nodes".into(),
        values,
        base_version: None,
    });
    s.edge("contains", Y2026, ARCHIVED, json!({}));
    tag_rows(&mut s, "harbor", &[HARBOR, LIGHTS]);
    s.node(GUIDE, "Guidance", "Guide", json!({}));
    s.node(VOCAB, "Vocabulary", "Vocab", json!({}));
    s.ops.push(edge(
        GUIDE_EDGE,
        "guidance_scope",
        GUIDE,
        CONCEPT,
        json!({}),
    ));
    member(&mut s, NOTES, LOOP_A, "Collection", "Loop a", json!({}));
    member(&mut s, LOOP_A, LOOP_B, "Collection", "Loop b", json!({}));
    s.edge("contains", LOOP_B, LOOP_A, json!({}));
    s.edge("contains", LOOP_A, LOOP_A, json!({}));
    member(&mut s, LOOP_B, SHARED, "Resource", "Loop shared", json!({}));
    member(&mut s, ROOT, ASIDE, "Collection", "Aside", json!({}));
    s.edge("contains", ASIDE, SHARED, json!({}));
    for i in 0..97u32 {
        member(
            &mut s,
            Y2023,
            2000 + i,
            "Resource",
            &format!("Entry {i:02}"),
            json!({"okf:extra": {"date": day(i)}}),
        );
    }
    replica.mutate(s.ops).expect("seeded");
}

fn info() -> AppInfo {
    AppInfo {
        version: "test".into(),
        build: "test".into(),
        snapshot_digest: String::new(),
        domains: Vec::new(),
        reserved_actions: Vec::new(),
    }
}

fn module(state: &Path, replica: Arc<dyn Replica>) -> GraphModule {
    GraphModule::new(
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
                replica,
                actor: "ana".to_owned(),
                client: "dev1".to_owned(),
            }),
        }],
    )
}

struct World {
    dir: tempfile::TempDir,
    replica: Arc<SyncularReplica>,
    d: LocalDispatcher,
}

fn world() -> World {
    let dir = tempdir().expect("dir");
    let replica = open(dir.path());
    seeded(&replica);
    let d = crate::river_tests::dispatcher(dir.path(), &replica);
    World { dir, replica, d }
}

impl World {
    async fn find(&self, mut input: Value) -> Reply {
        input["target"] = target();
        self.d.call("graph.find", input).await
    }

    async fn found(&self, input: Value) -> GraphFindVm {
        let answer = self.find(input).await.expect("a page");
        serde_json::from_value(answer).expect("a page's shape")
    }

    async fn edit(&self, edit: Value) -> GraphEditAnswerVm {
        let answer = self
            .d
            .call("graph.edit", json!({"target": target(), "edit": edit}))
            .await
            .expect("an answer");
        serde_json::from_value(answer).expect("an answer's shape")
    }

    /// The queue's entries: request id and payload.
    fn queued(&self) -> Vec<(String, Option<Value>)> {
        let source = Source {
            database: DB.to_owned(),
            replica: Arc::clone(&self.replica) as Arc<dyn Replica>,
            actor: "ana".to_owned(),
            client: "dev1".to_owned(),
        };
        let url = ServerUrl::parse(SERVER).ok().flatten().expect("a server");
        let path = crate::ui::queue_file(self.dir.path(), DB);
        if !path.exists() {
            return Vec::new();
        }
        GraphQueue::open(&path, Binding::of(&url, &source))
            .and_then(|q| q.intents())
            .expect("the queue")
            .into_iter()
            .map(|i| (i.request_id, i.payload))
            .collect()
    }

    /// Node `n`'s properties as the replica holds them.
    fn properties(&self, n: u32) -> Value {
        let rows = self
            .replica
            .query(
                "SELECT properties FROM kg_nodes WHERE graph = ?1 AND id = ?2",
                &[json!(DB), json!(id(n))],
            )
            .expect("read");
        let raw = rows[0]["properties"].as_str().expect("text").to_owned();
        serde_json::from_str(&raw).expect("JSON")
    }
}

/// The ids of a page's hits, in order.
fn hits(page: &GraphFindVm) -> Vec<String> {
    page.groups
        .iter()
        .flat_map(|g| g.hits.iter().map(|h| h.node.id.clone()))
        .collect()
}

fn ids(ns: &[u32]) -> Vec<String> {
    ns.iter().map(|n| id(*n)).collect()
}

fn invalid(answer: Reply, pointer: &str) {
    let error = answer.expect_err("refused");
    assert_eq!(error.code, ErrorCode::InvalidArgument, "{error:?}");
    assert_eq!(error.reason, pointer, "{error:?}");
}

// ── E01-REQ-08 ─────────────────────────────────────────────────────────

#[tokio::test(flavor = "current_thread")]
async fn file_icons_use_only_live_file_references_in_the_hits_domain() {
    let w = world();
    let input = json!({"collection": id(Y2026), "direct": true, "text": "Tide table"});
    let hit = |page: GraphFindVm| {
        assert_eq!(hits(&page), ids(&[FILE]));
        page.groups[0].hits[0].file_extension.clone()
    };
    assert_eq!(hit(w.found(input.clone()).await), None);
    let file = |number, name: &str, domain: &str, lifecycle: &str| {
        upsert(
            "files_entries",
            json!({
                "id": id(number), "domain": domain, "drive_key": format!("{domain}/notes"),
                "parent_id": id(5001), "name": name, "name_fold": name.to_lowercase(),
                "kind": "file", "content_id": "c1", "size": 42, "media_type": null,
                "mtime_ms": 1, "mode": "normal", "revision": "1", "lifecycle": lifecycle,
                "created_event_id": "e", "updated_event_id": "e", "updated_seq": "1",
                "author_actor": "ana", "author_client": "dev1",
            }),
        )
    };
    let entry = |name: &str, domain: &str, lifecycle: &str| file(5000, name, domain, lifecycle);
    let reference = |number| {
        upsert(
            "kg_file_refs",
            json!({
                "entry_id": id(number), "graph": DB, "node_id": id(FILE), "node_kind": "Resource"
            }),
        )
    };
    w.replica
        .mutate(vec![reference(5000), entry("report.final.PDF", DB, "live")])
        .expect("file metadata");
    let result = w.find(input.clone()).await.expect("typed hit");
    assert!(!result.to_string().contains("report.final"));
    assert_eq!(
        hit(serde_json::from_value(result).expect("page")),
        Some("pdf".into())
    );
    for row in [
        entry(".hidden", DB, "live"),
        entry("report.bad suffix", DB, "live"),
        entry("report.md", DB, "deleted"),
        entry("report.png", "elsewhere", "live"),
    ] {
        w.replica.mutate(vec![row]).expect("update file");
        assert_eq!(hit(w.found(input.clone()).await), None);
    }
    w.replica
        .mutate(vec![
            reference(5002),
            file(5002, "other.md", DB, "live"),
            entry("first.png", DB, "live"),
        ])
        .expect("multiple live references");
    assert_eq!(hit(w.found(input.clone()).await), Some("png".into()));
    w.replica
        .mutate(vec![entry("README", DB, "live")])
        .expect("no suffix");
    assert_eq!(hit(w.found(input).await), None);
}

/// E01-REQ-08: text, an incoming relation, a band and a tag together: the
/// fixture's one matching entry, grouped under its collection with the
/// collection's path from the root.
#[tokio::test(flavor = "current_thread")]
async fn a_search_with_every_filter_finds_exactly_its_entries() {
    let w = world();
    let page = w
        .found(json!({"text": "harbor", "incoming": ["okf:links_to"],
                      "priorities": ["high"], "tags": ["harbor"]}))
        .await;
    assert!(page.ok);
    assert_eq!(page.domain, DB);
    assert_eq!(hits(&page), ids(&[HARBOR]));
    assert_eq!(page.count, 1);
    assert_eq!(page.next, None);
    let group = &page.groups[0];
    assert_eq!(
        group.collection.as_ref().map(|c| c.title.as_str()),
        Some("2026")
    );
    let path: Vec<&str> = group.path.iter().map(|n| n.title.as_str()).collect();
    assert_eq!(path, ["tgdrive", "Notes", "Journal", "2026"]);
    let hit = &group.hits[0];
    assert_eq!(hit.incoming, 2);
    assert_eq!(
        hit.node.link,
        format!("keeper://d/{DB}/node/{}", id(HARBOR))
    );
    assert_eq!(
        page.revision,
        w.replica.state().rows.to_string(),
        "read at the replica's revision"
    );
}

/// E01-REQ-08: the text alone matches titles, descriptions and text
/// properties, case-insensitively, active nodes only; hits are grouped by
/// collection in the order of their first hit, priority first, then title.
#[tokio::test(flavor = "current_thread")]
async fn text_matches_titles_descriptions_and_text_properties() {
    let w = world();
    let page = w.found(json!({"text": "  HARBOR "})).await;
    assert_eq!(
        hits(&page),
        ids(&[HARBOR, PILOT, LIGHTS, JETTY, CONCEPT]),
        "{page:?}"
    );
    assert_eq!(page.count, 5);
    let collections: Vec<Option<&str>> = page
        .groups
        .iter()
        .map(|g| g.collection.as_ref().map(|c| c.title.as_str()))
        .collect();
    assert_eq!(collections, [Some("2026"), None]);
    assert!(page.groups[1].path.is_empty());
    // Under a collection: its descendants only.
    let under = w
        .found(json!({"text": "harbor", "collection": id(NOTES)}))
        .await;
    assert_eq!(hits(&under), ids(&[HARBOR, PILOT, LIGHTS, JETTY]));
    // `direct: true` restricts a text search to depth-1 children of the collection (0.14.2).
    let direct_notes = w
        .found(json!({"text": "harbor", "collection": id(NOTES), "direct": true}))
        .await;
    assert_eq!(direct_notes.count, 0);
    assert!(direct_notes.groups.is_empty());
    let direct_y2026 = w
        .found(json!({"text": "harbor", "collection": id(Y2026), "direct": true}))
        .await;
    assert_eq!(hits(&direct_y2026), ids(&[HARBOR, PILOT, LIGHTS, JETTY]));
    assert_eq!(direct_y2026.count, 4);
    // `direct: false` searches descendants even for chip-only filters without `text` (0.14.2).
    let subtree_tag = w
        .found(json!({"collection": id(NOTES), "direct": false, "tags": ["harbor"]}))
        .await;
    assert_eq!(hits(&subtree_tag), ids(&[HARBOR, LIGHTS]));
    assert_eq!(subtree_tag.count, 2);
    let none = w
        .found(json!({"text": "harbor", "collection": id(WORK)}))
        .await;
    assert!(none.groups.is_empty() && none.count == 0);
    // `%` and `_` are taken literally.
    let literal = w.found(json!({"text": "%"})).await;
    assert_eq!(literal.count, 0);
}

/// E01-REQ-08: each filter alone narrows to its own set.
#[tokio::test(flavor = "current_thread")]
async fn each_filter_narrows_alone() {
    let w = world();
    let cases: Vec<(Value, Vec<String>)> = vec![
        (
            json!({"text": "harbor", "kind": "Concept"}),
            ids(&[CONCEPT]),
        ),
        (
            json!({"text": "harbor", "tags": ["#Harbor"]}),
            ids(&[HARBOR, LIGHTS]),
        ),
        (json!({"tags": ["harbor"]}), ids(&[HARBOR, LIGHTS])),
        (
            json!({"text": "harbor", "properties": ["okf:status=draft"]}),
            ids(&[HARBOR, JETTY]),
        ),
        (json!({"outgoing": ["okf:links_to"]}), ids(&[CALL, LOG])),
        (json!({"incoming": ["okf:links_to"]}), ids(&[HARBOR])),
        (
            json!({"text": "harbor", "priorities": ["low"]}),
            ids(&[PILOT]),
        ),
        (json!({"priorities": ["high"]}), ids(&[NOTES, HARBOR])),
    ];
    for (input, expected) in cases {
        let page = w.found(input.clone()).await;
        let mut found = hits(&page);
        found.sort();
        let mut expected = expected;
        expected.sort();
        assert_eq!(found, expected, "{input}");
    }
}

/// E01-REQ-08: a text past 200 characters or empty once trimmed, and a
/// property not written `key=value`, are refused at their member.
#[tokio::test(flavor = "current_thread")]
async fn a_text_or_property_out_of_bounds_is_refused() {
    let w = world();
    invalid(w.find(json!({"text": "   "})).await, "/text");
    invalid(w.find(json!({"text": "x".repeat(201)})).await, "/text");
    let at_bound = w.find(json!({"text": "é".repeat(200)})).await;
    assert!(at_bound.is_ok(), "200 characters are searched");
    for bad in ["status", "=draft", "$x=1", "a\"b=1"] {
        invalid(w.find(json!({"properties": [bad]})).await, "/properties");
    }
    invalid(w.find(json!({"tags": ["!!"]})).await, "/tags");
}

// ── E01-REQ-09 ─────────────────────────────────────────────────────────

/// E01-REQ-09: a collection's list without text: its 97 dated entries in
/// one page, newest first, one group, no next page.
#[tokio::test(flavor = "current_thread")]
async fn a_collection_lists_its_entries_newest_first() {
    let w = world();
    let page = w
        .found(json!({"collection": id(Y2023), "limit": 100, "sort": "date"}))
        .await;
    assert_eq!(page.count, 97);
    assert_eq!(page.next, None);
    assert_eq!(page.groups.len(), 1);
    let group = &page.groups[0];
    assert_eq!(
        group.collection.as_ref().map(|c| c.id.clone()),
        Some(id(Y2023))
    );
    let path: Vec<&str> = group.path.iter().map(|n| n.title.as_str()).collect();
    assert_eq!(path, ["tgdrive", "Notes", "Journal", "2023"]);
    let dates: Vec<String> = group
        .hits
        .iter()
        .map(|h| h.node.date.clone().expect("dated"))
        .collect();
    let mut newest_first = dates.clone();
    newest_first.sort_unstable_by(|a, b| b.cmp(a));
    assert_eq!(dates.len(), 97);
    assert_eq!(dates, newest_first);
    assert_eq!(dates[0], day(96));
    // The default is priority, lower first and none last, then title.
    let listed = w.found(json!({"collection": id(Y2026)})).await;
    assert_eq!(listed.groups.len(), 1);
    let titles: Vec<&str> = listed.groups[0]
        .hits
        .iter()
        .map(|h| h.node.title.as_str())
        .collect();
    assert_eq!(
        titles,
        [
            "Harbor walk",
            "Pilot station",
            "Harbor lights",
            "Jetty repairs",
            "Tide table",
            "Winter light"
        ]
    );
}

/// E01-REQ-09: pages of 40, 40 and 17 through `after`, none repeated; the
/// bounds of `limit`, `sort` and `after` are refused at their member.
#[tokio::test(flavor = "current_thread")]
async fn a_collection_pages_through_after() {
    let w = world();
    let mut seen = Vec::new();
    let mut after: Option<String> = None;
    let mut sizes = Vec::new();
    loop {
        let mut input = json!({"collection": id(Y2023), "limit": 40, "sort": "date"});
        if let Some(after) = &after {
            input["after"] = json!(after);
        }
        let page = w.found(input).await;
        assert_eq!(page.count, 97);
        sizes.push(page.groups.iter().map(|g| g.hits.len()).sum::<usize>());
        seen.extend(hits(&page));
        match page.next {
            Some(next) => after = Some(next),
            None => break,
        }
    }
    assert_eq!(sizes, [40, 40, 17]);
    let mut unique = seen.clone();
    unique.sort();
    unique.dedup();
    assert_eq!(unique.len(), 97, "no hit repeated");
    let page = RIVER_LIMITS.find_page;
    for limit in [0, page + 1] {
        invalid(
            w.find(json!({"collection": id(Y2023), "limit": limit}))
                .await,
            "/limit",
        );
    }
    invalid(
        w.find(json!({"collection": id(Y2023), "sort": "$x"})).await,
        "/sort",
    );
    for after in ["x", "-1", "+4", "1.5", ""] {
        invalid(
            w.find(json!({"collection": id(Y2023), "after": after}))
                .await,
            "/after",
        );
    }
}

// ── E01-REQ-10 ─────────────────────────────────────────────────────────

async fn next(stream: &mut BoxStream<'static, Reply>) -> Option<Reply> {
    tokio::time::timeout(
        Duration::from_secs(10),
        poll_fn(|cx| stream.as_mut().poll_next(cx)),
    )
    .await
    .expect("the stream answers in time")
}

/// E01-REQ-10: no opening event; one commit updating two nodes is one tick
/// naming both at the next revision; a commit touching no graph row is
/// none; the stream ends when the replica closes.
#[tokio::test(flavor = "current_thread")]
async fn a_commit_is_one_tick_naming_the_nodes_it_changed() {
    let w = world();
    let mut stream = w.d.watch("graph.watch", json!({"target": target()}));
    let before = w.replica.state().rows;
    w.replica
        .mutate(vec![
            node_at(
                HARBOR,
                "Resource",
                "Harbor walk",
                json!({"okf:status": "reviewed"}),
                "2",
            ),
            node_at(WINTER, "Resource", "Winter light", json!({}), "2"),
        ])
        .expect("a commit");
    let event: GraphWatchEventVm =
        serde_json::from_value(next(&mut stream).await.expect("a tick").expect("ok"))
            .expect("shape");
    let mut changed = ids(&[HARBOR, WINTER]);
    changed.sort();
    assert_eq!(
        event,
        GraphWatchEventVm {
            domain: DB.to_owned(),
            revision: (before + 1).to_string(),
            changed,
            more: false,
        }
    );
    // A commit of no graph row, then one of a tag: only the tag's node.
    w.replica
        .mutate(vec![upsert(
            "settings_values",
            json!({"id": "s1", "owner_actor": "ana", "device": "dev1", "key": "k",
                   "value": "v", "value_blob": null, "revision": 1,
                   "updated_by_client": "dev1", "updated_at_ms": 1,
                   "author_actor": "ana", "author_client": "dev1"}),
        )])
        .expect("a commit of no graph row");
    w.replica
        .mutate(vec![upsert(
            "kg_node_tags",
            json!({"graph": DB, "id": id(TAG + 50), "node_id": id(JETTY), "tag_id": id(TAG),
                   "created_event_id": "e", "author_actor": "server", "author_client": "server"}),
        )])
        .expect("a tag");
    let event: GraphWatchEventVm =
        serde_json::from_value(next(&mut stream).await.expect("a tick").expect("ok"))
            .expect("shape");
    assert_eq!(
        event.changed,
        ids(&[JETTY]),
        "the settings commit is no tick"
    );
    assert_eq!(event.revision, w.replica.state().rows.to_string());
    // An edge names both its ends.
    w.replica
        .mutate(vec![edge(90_100, "okf:links_to", PILOT, LIGHTS, json!({}))])
        .expect("an edge");
    let event: GraphWatchEventVm =
        serde_json::from_value(next(&mut stream).await.expect("a tick").expect("ok"))
            .expect("shape");
    let mut ends = ids(&[PILOT, LIGHTS]);
    ends.sort();
    assert_eq!(event.changed, ends);
    w.replica.close();
    assert!(w.replica.join());
    assert!(next(&mut stream).await.is_none(), "the stream ends");
}

// ── E01-REQ-11 ─────────────────────────────────────────────────────────

/// E01-REQ-11, INV-18: with no link at all, find and watch answer from the
/// replica, and neither asks the server anything.
#[tokio::test(flavor = "current_thread")]
async fn find_and_watch_never_ask_the_server() {
    let dir = tempdir().expect("dir");
    let inner = open(dir.path());
    seeded(&inner);
    let recording = Arc::new(Recording::new(Arc::clone(&inner), LinkState::Offline));
    let (_, d) = Runtime::build(
        info(),
        vec![Arc::new(module(
            dir.path(),
            Arc::clone(&recording) as Arc<dyn Replica>,
        ))],
    )
    .expect("starts");
    let page: GraphFindVm = serde_json::from_value(
        d.call(
            "graph.find",
            json!({"target": target(), "text": "harbor", "tags": ["harbor"]}),
        )
        .await
        .expect("a page"),
    )
    .expect("shape");
    assert_eq!(hits(&page), ids(&[HARBOR, LIGHTS]));
    let mut stream = d.watch("graph.watch", json!({"target": target()}));
    inner
        .mutate(vec![node_at(
            LIGHTS,
            "Resource",
            "Harbor lights",
            json!({}),
            "2",
        )])
        .expect("a commit");
    let tick = next(&mut stream).await.expect("a tick").expect("ok");
    assert_eq!(tick["changed"], json!([id(LIGHTS)]));
    assert_eq!(recording.remote(), 0, "no remote call");
}

// ── E01-REQ-13 ─────────────────────────────────────────────────────────

/// E01-REQ-13: an unknown collection, and find or watch on a domain not
/// bound here, are the wire's unknown-domain bytes; for watch, the stream's
/// one item.
#[tokio::test(flavor = "current_thread")]
async fn unknown_is_unknown_for_find_and_watch() {
    let w = world();
    for collection in [id(999), id(HARBOR)] {
        let answer = w.find(json!({"collection": collection})).await;
        assert_eq!(answer.expect_err("unknown"), unknown(), "{collection}");
    }
    let elsewhere = json!({"server": SERVER, "domain": "other"});
    let answer =
        w.d.call("graph.find", json!({"target": elsewhere, "text": "x"}))
            .await;
    assert_eq!(answer.expect_err("unbound"), unknown());
    let mut stream = w.d.watch("graph.watch", json!({"target": elsewhere}));
    assert_eq!(
        next(&mut stream)
            .await
            .expect("one item")
            .expect_err("unbound"),
        unknown()
    );
    assert!(next(&mut stream).await.is_none(), "and nothing else");
}

// ── E01-REQ-14 ─────────────────────────────────────────────────────────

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
            "A view sorts by order, title, date or a property name.",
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

// ── E01-REQ-15, E01-REQ-20 ─────────────────────────────────────────────

/// What a server does with a command, and what it answers a question with.
pub(crate) type Serve = Box<dyn Fn(&SyncularReplica, &Value) + Send + Sync>;
pub(crate) type Answers = Box<dyn Fn(&str, &Value) -> Vec<Map<String, Value>> + Send + Sync>;

/// The replica a wire test runs over: the real one, with a link said to be
/// `link`, and every server call recorded instead of made.
pub(crate) struct Recording {
    inner: Arc<SyncularReplica>,
    pub(crate) link: Mutex<LinkState>,
    /// For a test whose edits and questions are answered.
    pub(crate) serve: Option<Serve>,
    pub(crate) answers: Option<Answers>,
    /// A server with a graph of its own, for a test of who is behind whom.
    pub(crate) hq: Option<Arc<crate::written::tests::Hq>>,
    /// The directories granted beside the replica's own.
    pub(crate) directories: Vec<String>,
    /// The graphs granted and pulled beside the replica's own.
    pub(crate) graphs: Vec<String>,
    /// The drives whose files are, each `<domain>/<drive>`.
    pub(crate) drives: Vec<String>,
    commands: Mutex<Vec<(String, Value)>>,
    queries: AtomicUsize,
}

impl Recording {
    pub(crate) fn new(inner: Arc<SyncularReplica>, link: LinkState) -> Self {
        Self {
            inner,
            link: Mutex::new(link),
            serve: None,
            answers: None,
            hq: None,
            directories: Vec::new(),
            graphs: Vec::new(),
            drives: Vec::new(),
            commands: Mutex::new(Vec::new()),
            queries: AtomicUsize::new(0),
        }
    }

    pub(crate) fn commands(&self) -> Vec<(String, Value)> {
        self.commands.lock().expect("lock").clone()
    }

    fn remote(&self) -> usize {
        self.commands().len() + self.queries.load(Ordering::SeqCst)
    }
}

impl Replica for Recording {
    fn mutate(&self, ops: Vec<RowOp>) -> Result<String, ReplicaError> {
        self.inner.mutate(ops)
    }
    fn query(&self, sql: &str, params: &[Value]) -> Result<Vec<Map<String, Value>>, ReplicaError> {
        self.inner.query(sql, params)
    }
    fn query_covered(
        &self,
        sql: &str,
        params: &[Value],
        base: &keeper_ports::WindowBase,
        units: &[String],
    ) -> Result<keeper_ports::Covered, ReplicaError> {
        self.inner.query_covered(sql, params, base, units)
    }
    fn subscribe(&self, unit: keeper_ports::Unit) -> Result<(), ReplicaError> {
        self.inner.subscribe(unit)
    }
    fn set_window(
        &self,
        base: &keeper_ports::WindowBase,
        units: &[String],
    ) -> Result<(), ReplicaError> {
        self.inner.set_window(base, units)
    }
    fn window_state(
        &self,
        base: &keeper_ports::WindowBase,
    ) -> Result<keeper_ports::WindowState, ReplicaError> {
        self.inner.window_state(base)
    }
    fn set_presence(&self, key: &str, doc: Option<Value>) -> Result<(), ReplicaError> {
        self.inner.set_presence(key, doc)
    }
    fn presence(&self, key: &str) -> Result<Vec<keeper_ports::Peer>, ReplicaError> {
        self.inner.presence(key)
    }
    fn commit_with_blobs(
        &self,
        blobs: Vec<keeper_ports::BlobBody>,
        ops: Vec<RowOp>,
    ) -> Result<String, ReplicaError> {
        self.inner.commit_with_blobs(blobs, ops)
    }
    fn fetch_blob(&self, blob: &str) -> Result<Vec<u8>, ReplicaError> {
        self.inner.fetch_blob(blob)
    }
    fn cached_blob(&self, blob: &str) -> Result<Vec<u8>, ReplicaError> {
        self.inner.cached_blob(blob)
    }
    fn delivery(&self, commit: &str) -> Result<keeper_ports::Delivery, ReplicaError> {
        self.inner.delivery(commit)
    }
    fn row_writes(
        &self,
        table: &str,
        row_id: &str,
        field: Option<&str>,
    ) -> Result<keeper_ports::RowWrites, ReplicaError> {
        self.inner.row_writes(table, row_id, field)
    }
    fn refused_commits(
        &self,
        table: &str,
    ) -> Result<Vec<keeper_ports::RefusedCommit>, ReplicaError> {
        self.inner.refused_commits(table)
    }
    fn granted(&self, table: &str, variable: &str) -> Result<Vec<String>, ReplicaError> {
        let mut granted = self.inner.granted(table, variable)?;
        if table == "actors" {
            granted.extend(self.directories.clone());
        }
        if table == "kg_nodes" {
            granted.extend(self.graphs.clone());
        }
        if table == "files_entries" {
            granted.extend(self.drives.clone());
        }
        Ok(granted)
    }
    fn revoked_units(&self, base: &keeper_ports::WindowBase) -> Result<Vec<String>, ReplicaError> {
        self.inner.revoked_units(base)
    }
    fn upload_refusals(&self) -> Vec<keeper_ports::UploadRefusal> {
        self.inner.upload_refusals()
    }
    fn blob_cache_bytes(&self) -> Result<u64, ReplicaError> {
        self.inner.blob_cache_bytes()
    }
    fn mutate_superseding(
        &self,
        ops: Vec<RowOp>,
        earlier: Vec<String>,
    ) -> Result<String, ReplicaError> {
        self.inner.mutate_superseding(ops, earlier)
    }
    fn remote_query(
        &self,
        operation: &str,
        params: Value,
    ) -> Result<Vec<Map<String, Value>>, ReplicaError> {
        self.queries.fetch_add(1, Ordering::SeqCst);
        match (&self.hq, &self.answers) {
            (Some(hq), _) => hq.query(operation, &params),
            (None, Some(answers)) => Ok(answers(operation, &params)),
            (None, None) => Ok(Vec::new()),
        }
    }
    fn remote_command(
        &self,
        operation_id: &str,
        request_id: &str,
        params: Value,
    ) -> Result<CommandResult, ReplicaError> {
        if let Some(serve) = &self.serve {
            serve(&self.inner, &params);
        }
        self.commands
            .lock()
            .expect("lock")
            .push((operation_id.to_owned(), params.clone()));
        if let Some(hq) = &self.hq {
            hq.command(&self.inner, operation_id, &params)?;
        }
        Ok(CommandResult {
            request_id: request_id.to_owned(),
            commit_seq: None,
            cached: false,
        })
    }
    fn sync_now(&self) {}
    fn state(&self) -> ReplicaState {
        ReplicaState {
            link: *self.link.lock().expect("lock"),
            ..self.inner.state()
        }
    }
    fn watch(&self) -> tokio::sync::watch::Receiver<ReplicaState> {
        self.inner.watch()
    }
    fn close(&self) {
        self.inner.close();
    }
    fn join(&self) -> bool {
        self.inner.join()
    }
}

/// keeper's own listener with `tgdrive` listed and writes applied, so the
/// MCP door writes proposals; it records each proposal made.
struct Host {
    replica: Arc<SyncularReplica>,
    proposed: Mutex<Vec<(String, String)>>,
}

struct ReplicaFacts<'a>(&'a SyncularReplica);

impl Facts for ReplicaFacts<'_> {
    fn node_kind(&self, id: &str) -> Option<String> {
        self.0
            .query(
                "SELECT kind FROM kg_nodes WHERE graph = ?1 AND id = ?2",
                &[json!(DB), json!(id)],
            )
            .ok()?
            .first()?
            .get("kind")?
            .as_str()
            .map(str::to_owned)
    }
    fn edge(&self, id: &str) -> Option<EdgeFacts> {
        let row = self
            .0
            .query(
                "SELECT e.type AS type, f.kind AS from_kind, t.kind AS to_kind FROM kg_edges e \
                 LEFT JOIN kg_nodes f ON f.graph = e.graph AND f.id = e.from_id \
                 LEFT JOIN kg_nodes t ON t.graph = e.graph AND t.id = e.to_id \
                 WHERE e.graph = ?1 AND e.id = ?2",
                &[json!(DB), json!(id)],
            )
            .ok()?
            .into_iter()
            .next()?;
        let text = |key: &str| row.get(key).and_then(Value::as_str).map(str::to_owned);
        Some(EdgeFacts {
            edge_type: text("type")?,
            from_kind: text("from_kind"),
            to_kind: text("to_kind"),
        })
    }
}

impl WireHost for Host {
    fn policy(&self) -> WirePolicy {
        WirePolicy {
            listener: Listener::App,
            domains: vec![DomainRef::new(SERVER, DB)],
            group_domains: Vec::new(),
            writes: WriteMode::Apply,
            surfaces: false,
            web: true,
        }
    }
    fn held(&self) -> Vec<DomainRef> {
        vec![DomainRef::new(SERVER, DB)]
    }
    fn eligible(&self, _: &DomainRef) -> Result<(), String> {
        Ok(())
    }
    fn facts(&self, _: &DomainRef) -> Box<dyn Facts + Send + '_> {
        Box::new(ReplicaFacts(&self.replica))
    }
    fn actor(&self, _: &DomainRef) -> Option<String> {
        Some("ana".to_owned())
    }
    fn now_ms(&self) -> u64 {
        keeper_runtime::system_now_ms()
    }
    fn open_proposals(&self, _: u64) -> OpenProposals {
        OpenProposals::default()
    }
    fn proposed(&self, made: &ProposalMade<'_>) -> Result<(), OpError> {
        self.proposed
            .lock()
            .expect("lock")
            .push((made.requested.to_owned(), made.operation.to_owned()));
        Ok(())
    }
}

pub(crate) struct Wire {
    pub(crate) dir: tempfile::TempDir,
    pub(crate) replica: Arc<SyncularReplica>,
    pub(crate) recording: Arc<Recording>,
    host: Arc<Host>,
    pub(crate) local: LocalDispatcher,
    pub(crate) wire: WireDispatcher,
}

pub(crate) fn wire() -> Wire {
    let dir = tempdir().expect("dir");
    let replica = open(dir.path());
    seeded(&replica);
    let recording = Arc::new(Recording::new(Arc::clone(&replica), LinkState::Connected));
    let (runtime, local) = Runtime::build(
        info(),
        vec![Arc::new(module(
            dir.path(),
            Arc::clone(&recording) as Arc<dyn Replica>,
        ))],
    )
    .expect("starts");
    let host = Arc::new(Host {
        replica: Arc::clone(&replica),
        proposed: Mutex::new(Vec::new()),
    });
    let wire = runtime.wire_dispatcher(Arc::clone(&host) as Arc<dyn WireHost>);
    Wire {
        dir,
        replica,
        recording,
        host,
        local,
        wire,
    }
}

/// The first `ops` array anywhere in `value`.
fn ops_in(value: &Value) -> Option<&Vec<Value>> {
    match value {
        Value::Object(map) => map
            .get("ops")
            .and_then(Value::as_array)
            .or_else(|| map.values().find_map(ops_in)),
        Value::Array(items) => items.iter().find_map(ops_in),
        _ => None,
    }
}

/// E01-REQ-15, E01-REQ-20: the same edit over the MCP door (keeper's own
/// listener, proposals only) reaches `graph.propose` with the change it
/// plans: nothing queued, the replica unchanged, the host's `proposed`
/// called once.
#[tokio::test(flavor = "current_thread")]
async fn a_proposing_doors_edit_is_proposed_as_its_planned_change() {
    a_doors_edit_is_proposed(Door::Mcp).await;
}

/// E04-REQ-08 (story E04 S1): the browser door's edit is the MCP door's —
/// capped at `propose` on keeper's own listener, proposed as its planned
/// change, nothing kept.
#[tokio::test(flavor = "current_thread")]
async fn the_web_doors_edit_is_proposed_as_its_planned_change() {
    a_doors_edit_is_proposed(Door::Web).await;
}

/// J1.2's proposal through `door`, a door capped at `propose`.
async fn a_doors_edit_is_proposed(door: Door) {
    let w = wire();
    let edit = json!({"kind": "set_property", "node_id": id(HARBOR), "key": "okf:status",
                      "value": {"kind": "text", "value": "Reviewed"}});
    let answer = w
        .wire
        .call(
            door,
            "c1",
            "graph.edit",
            json!({"target": target(), "edit": edit}),
        )
        .await
        .expect("proposed");
    assert_eq!(answer["ok"], true, "{answer}");
    let commands = w.recording.commands();
    assert_eq!(commands.len(), 1, "{commands:?}");
    let (operation, params) = &commands[0];
    assert!(operation.contains("propose"), "{operation}");
    let ops = ops_in(params).expect("the proposed change");
    assert_eq!(ops.len(), 1, "{params}");
    assert_eq!(ops[0]["op"], "update_node");
    assert_eq!(ops[0]["id"], id(HARBOR));
    assert_eq!(ops[0]["expected_revision"], "1", "the replica's revision");
    assert_eq!(ops[0]["set_properties"]["okf:status"], "Reviewed");
    assert_eq!(
        *w.host.proposed.lock().expect("lock"),
        [("graph.edit".to_owned(), "graph.propose".to_owned())]
    );
    let pending = w
        .local
        .call("graph.pending", json!({"target": target()}))
        .await
        .expect("pending");
    assert_eq!(pending["entries"], json!([]), "nothing queued");
    let rows = w
        .replica
        .query(
            "SELECT properties FROM kg_nodes WHERE graph = ?1 AND id = ?2",
            &[json!(DB), json!(id(HARBOR))],
        )
        .expect("read");
    assert!(
        rows[0]["properties"]
            .as_str()
            .expect("text")
            .contains("\"draft\""),
        "replica unchanged"
    );
    // A plan the replica refuses is the proposal's refusal.
    let refused = w
        .wire
        .call(
            door,
            "c2",
            "graph.edit",
            json!({"target": target(), "edit": {"kind": "set_property", "node_id": id(HARBOR),
                   "key": "okf:status", "value": {"kind": "text", "value": "draft"}}}),
        )
        .await
        .expect_err("refused");
    assert_eq!(refused.code, ErrorCode::InvalidArgument);
    assert_eq!(refused.detail, "okf:status already holds that value.");
    assert_eq!(w.recording.commands().len(), 1, "nothing more proposed");
    let _ = &w.dir;
}

/// E01-REQ-15: an edit that does not decode, or a member beside it, is
/// refused by `to_proposal`, before anything is proposed.
#[tokio::test(flavor = "current_thread")]
async fn an_undecodable_edit_is_refused_by_to_proposal() {
    let w = wire();
    for (n, input, pointer) in [
        (
            1,
            json!({"target": target(), "edit": {"kind": "set_title", "node_id": id(HARBOR),
                   "title": "x", "bogus": 1}}),
            "/edit",
        ),
        (
            2,
            json!({"target": target(), "edit": {"kind": "no_such_edit"}}),
            "/edit",
        ),
        (
            3,
            json!({"target": target(), "edit": {"kind": "archive_node", "node_id": id(HARBOR)},
                   "extra": 1}),
            "/extra",
        ),
    ] {
        let error = w
            .wire
            .call(Door::Mcp, &format!("u{n}"), "graph.edit", input)
            .await
            .expect_err("refused");
        assert_eq!(error.code, ErrorCode::InvalidArgument, "{error:?}");
        assert_eq!(error.reason, pointer, "{error:?}");
    }
    assert!(w.recording.commands().is_empty());
    assert!(w.host.proposed.lock().expect("lock").is_empty());
}

/// E01-REQ-14 over the CLI door (writes applied): the edit is kept in the
/// queue as a person's, nothing proposed.
#[tokio::test(flavor = "current_thread")]
async fn the_cli_doors_edit_is_kept() {
    let w = wire();
    // Offline, so it waits here: with the link up it is sent at once.
    *w.recording.link.lock().expect("lock") = LinkState::Offline;
    let answer = w
        .wire
        .call(
            Door::Cli,
            "k1",
            "graph.edit",
            json!({"target": target(), "edit": {"kind": "set_priority",
                   "node_id": id(LIGHTS), "priority": "high"}}),
        )
        .await
        .expect("kept");
    assert_eq!(answer["kept"], true, "{answer}");
    assert!(w.recording.commands().is_empty());
    assert!(w.host.proposed.lock().expect("lock").is_empty());
    let pending = w
        .local
        .call("graph.pending", json!({"target": target()}))
        .await
        .expect("pending");
    assert_eq!(pending["entries"].as_array().map(Vec::len), Some(1));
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

/// The proposal form refuses it too, before anything is proposed.
#[tokio::test(flavor = "current_thread")]
async fn an_entry_node_is_not_proposed_by_graph_edit() {
    let w = wire();
    let error = w
        .wire
        .call(
            Door::Mcp,
            "e1",
            "graph.edit",
            json!({"target": target(), "edit": {"kind": "create_entry_node",
                   "entry_id": id(5002), "title": "Photos"}}),
        )
        .await
        .expect_err("refused");
    assert_eq!(error.code, ErrorCode::InvalidArgument);
    assert_eq!(error.reason, "invalid_change");
    assert_eq!(
        error.detail,
        "A file's or folder's node is made from the file itself, not here."
    );
    assert!(w.recording.commands().is_empty());
    assert!(w.host.proposed.lock().expect("lock").is_empty());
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

/// On a multi-thread runtime the opening read runs under `block_in_place`:
/// a commit after open is still a tick.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_watch_opened_on_a_multi_thread_runtime_ticks() {
    let w = world();
    let mut stream = w.d.watch("graph.watch", json!({"target": target()}));
    w.replica
        .mutate(vec![node_at(
            WINTER,
            "Resource",
            "Winter light",
            json!({}),
            "2",
        )])
        .expect("a commit");
    let tick = next(&mut stream).await.expect("a tick").expect("ok");
    assert_eq!(tick["changed"], json!([id(WINTER)]));
}

// ── review: a wire caller never decides on the person's edits ──────────

impl Wire {
    async fn pending(&self) -> Vec<(String, String)> {
        let pending = self
            .local
            .call("graph.pending", json!({"target": target()}))
            .await
            .expect("pending");
        pending["entries"]
            .as_array()
            .expect("entries")
            .iter()
            .map(|e| {
                (
                    e["request_id"].as_str().unwrap_or_default().to_owned(),
                    e["state"].as_str().unwrap_or_default().to_owned(),
                )
            })
            .collect()
    }

    async fn cli_edit(&self, call_id: &str, edit: Value) -> Reply {
        self.wire
            .call(
                Door::Cli,
                call_id,
                "graph.edit",
                json!({"target": target(), "edit": edit}),
            )
            .await
    }
}

/// `graph.cypher` knows who asks: a caller on the socket is an agent, and the
/// place it leaves free is the person's at this device.
#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn a_query_from_the_socket_leaves_the_person_a_place() {
    use crate::cypher::asked::RUNS;
    let w = wire();
    let input = json!({"target": target(), "query": "RETURN 1 AS x"});
    let mut agents = Vec::new();
    while let Some(place) = RUNS.enter(false, Duration::ZERO).await {
        agents.push(place);
    }
    let by_wire = w.wire.call(Door::Cli, "w1", "graph.cypher", input.clone());
    let by_wire = by_wire.await.expect("an answer");
    assert!(by_wire["problem"].is_object(), "{by_wire}");
    let by_person = w.local.call("graph.cypher", input.clone()).await;
    assert_eq!(by_person.expect("an answer")["rows"][0][0]["value"], 1);
    drop(agents);
    let by_wire = w.wire.call(Door::Cli, "w2", "graph.cypher", input);
    assert_eq!(by_wire.await.expect("an answer")["rows"][0][0]["value"], 1);
}

/// A CLI-door edit of a node with the person's edit waiting is refused:
/// the person's entry stays queued, nothing is withdrawn; another node's
/// edit is kept.
#[tokio::test(flavor = "current_thread")]
async fn a_wire_edit_never_joins_the_persons_waiting_edit() {
    let w = wire();
    // Offline, so it waits here: with the link up it is sent at once.
    *w.recording.link.lock().expect("lock") = LinkState::Offline;
    let persons: GraphEditAnswerVm = serde_json::from_value(
        w.local
            .call(
                "graph.edit",
                json!({"target": target(), "edit": {"kind": "set_priority",
                       "node_id": id(HARBOR), "priority": "low"}}),
            )
            .await
            .expect("an answer"),
    )
    .expect("shape");
    assert!(persons.kept, "{persons:?}");
    let person_id = persons.request_id.expect("id");
    let refused: GraphEditAnswerVm = serde_json::from_value(
        w.cli_edit(
            "w1",
            json!({"kind": "add_tag", "node_id": id(HARBOR), "tag": "field"}),
        )
        .await
        .expect("an answer"),
    )
    .expect("shape");
    assert!(!refused.ok && !refused.kept, "{refused:?}");
    assert_eq!(refused.sentence, crate::module::WAITING_HERE);
    assert_eq!(
        w.pending().await,
        [(person_id.clone(), "queued".to_owned())]
    );
    let other: GraphEditAnswerVm = serde_json::from_value(
        w.cli_edit(
            "w2",
            json!({"kind": "set_priority", "node_id": id(LIGHTS), "priority": "high"}),
        )
        .await
        .expect("an answer"),
    )
    .expect("shape");
    assert!(other.kept, "{other:?}");
    let pending = w.pending().await;
    assert_eq!(pending.len(), 2);
    assert!(
        pending.iter().all(|(_, state)| state == "queued"),
        "{pending:?}"
    );
    assert!(w.recording.commands().is_empty());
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

// ── review: find's bounds, booleans and loops ─────────────────────────

/// At most 16 entries in each list filter.
#[tokio::test(flavor = "current_thread")]
async fn each_list_filter_takes_at_most_16() {
    let w = world();
    let many = |item: &str| json!(vec![item; 17]);
    for (member, item) in [
        ("tags", "harbor"),
        ("priorities", "high"),
        ("incoming", "okf:links_to"),
        ("outgoing", "okf:links_to"),
        ("properties", "k=v"),
    ] {
        let mut input = json!({});
        input[member] = many(item);
        invalid(w.find(input).await, &format!("/{member}"));
        let mut input = json!({});
        input[member] = json!(vec![item; 16]);
        assert!(w.find(input).await.is_ok(), "{member}: 16 is taken");
    }
}

/// `true` and `false` match JSON booleans only; any other value never a
/// boolean.
#[tokio::test(flavor = "current_thread")]
async fn a_boolean_property_matches_only_a_boolean() {
    let w = world();
    for (pair, expected) in [
        ("flag=true", ids(&[HARBOR])),
        ("flag=1", ids(&[LIGHTS])),
        ("flag=false", Vec::new()),
    ] {
        let page = w.found(json!({"properties": [pair]})).await;
        assert_eq!(hits(&page), expected, "{pair}");
    }
}

/// Under a collection, never the collection itself, even where
/// `contains` loops back to it; a hit is grouped under a holder inside
/// the scope.
#[tokio::test(flavor = "current_thread")]
async fn a_search_under_a_collection_stays_inside_it() {
    let w = world();
    let page = w
        .found(json!({"text": "loop", "collection": id(LOOP_A)}))
        .await;
    assert_eq!(hits(&page), ids(&[LOOP_B, SHARED]), "{page:?}");
    let listed = w.found(json!({"collection": id(LOOP_A)})).await;
    assert_eq!(hits(&listed), ids(&[LOOP_B]), "{listed:?}");
    let shared = w
        .found(json!({"text": "shared", "collection": id(LOOP_A)}))
        .await;
    assert_eq!(
        shared.groups[0].collection.as_ref().map(|c| c.id.clone()),
        Some(id(LOOP_B)),
        "the holder inside the scope, not Aside"
    );
    // Outside a scope, the first holder by title.
    let anywhere = w.found(json!({"text": "shared"})).await;
    assert_eq!(
        anywhere.groups[0].collection.as_ref().map(|c| c.id.clone()),
        Some(id(ASIDE))
    );
}

// ── review: the gate over the real replica, the propose form ──────────

/// Over the CLI door (writes applied), an edit naming a Guidance or a
/// Vocabulary node, or a `guidance_scope` edge, is proposed, never
/// queued; one naming an unknown node reaches `graph.propose` too, whose
/// plan over the replica refuses it.
#[tokio::test(flavor = "current_thread")]
async fn a_gated_edit_over_the_cli_door_is_proposed() {
    let w = wire();
    let cases = [
        json!({"kind": "set_title", "node_id": id(GUIDE), "title": "Guide 2"}),
        json!({"kind": "set_title", "node_id": id(VOCAB), "title": "Vocab 2"}),
        json!({"kind": "archive_connection", "edge_id": id(GUIDE_EDGE)}),
    ];
    for (n, edit) in cases.iter().enumerate() {
        let answer = w
            .cli_edit(&format!("g{n}"), edit.clone())
            .await
            .unwrap_or_else(|e| panic!("{edit}: {e:?}"));
        assert!(answer.get("descriptor").is_some(), "a proposal: {answer}");
        assert_eq!(w.recording.commands().len(), n + 1, "{edit}");
        assert_eq!(w.host.proposed.lock().expect("lock").len(), n + 1);
    }
    let unknown = w
        .cli_edit(
            "g9",
            json!({"kind": "set_title", "node_id": id(9_999), "title": "x"}),
        )
        .await
        .expect_err("refused by the plan");
    assert_eq!(unknown.code, ErrorCode::InvalidArgument);
    assert_eq!(unknown.reason, "invalid_change");
    assert_eq!(unknown.detail, crate::ui::NO_NODE);
    assert_eq!(w.recording.commands().len(), cases.len());
    assert!(w.pending().await.is_empty(), "nothing queued");
}

/// E06-REQ-15: a program's rules are a proposal in every door, also where writes
/// are applied, by either name: new ones, others in their place, and none any
/// more. What is proposed is the change it plans, whole, and nothing is kept.
#[tokio::test(flavor = "current_thread")]
async fn rules_a_program_writes_are_proposed() {
    const RULED: u32 = 30_100;
    let w = wire();
    let mut s = Seed::new();
    s.node(RULED, "Guidance", "Rules of Notes", json!({}));
    s.edge("guidance_scope", RULED, NOTES, json!({}));
    s.ops.push(upsert(
        "kg_contents",
        json!({"graph": DB, "id": id(RULED + 1), "owner_node_id": id(RULED), "revision": "4",
            "body": json!({"inline_text": "Mine."}).to_string(), "generated_by": null,
            "created_event_id": "e", "updated_event_id": "e",
            "author_actor": "server", "author_client": "server"}),
    ));
    w.replica.mutate(s.ops).expect("a place with rules");
    let before = w.replica.query("SELECT * FROM kg_contents", &[]);
    const TEXT: &str = "Cite your sources.";
    let say = |place: u32, rules: &str| json!({"node": id(place), "rules": rules});
    let edit = |place: u32, rules: &str| json!({"edit": {"kind": "set_rules", "node_id": id(place), "rules": rules}});
    let new = ["create_node", "create_content", "create_edge"].as_slice();
    let cases = [
        (Door::Cli, "graph.set_rules", say(WORK, TEXT), new),
        (Door::Mcp, "graph.set_rules", say(WORK, TEXT), new),
        (Door::Web, "graph.set_rules", say(WORK, TEXT), new),
        (Door::Cli, "graph.edit", edit(WORK, TEXT), new),
        (Door::Mcp, "graph.propose", edit(WORK, TEXT), new),
        (
            Door::Cli,
            "graph.set_rules",
            say(NOTES, TEXT),
            &["update_content"],
        ),
        (
            Door::Cli,
            "graph.edit",
            edit(NOTES, TEXT),
            &["update_content"],
        ),
        (
            Door::Cli,
            "graph.set_rules",
            say(NOTES, ""),
            &["archive_node"],
        ),
    ];
    for (n, (door, operation, mut input, planned)) in cases.into_iter().enumerate() {
        input["target"] = target();
        let answer = w.wire.call(door, &format!("r{n}"), operation, input).await;
        let answer = answer.unwrap_or_else(|e| panic!("{door:?} {operation}: {e:?}"));
        assert!(answer.get("descriptor").is_some(), "a proposal: {answer}");
        let commands = w.recording.commands();
        assert_eq!(commands.len(), n + 1, "{door:?} {operation}");
        let (name, sent) = &commands[n];
        assert_eq!(name, "graph.propose");
        let ops = ops_in(sent).expect("the change");
        let names: Vec<_> = ops
            .iter()
            .map(|op| op["op"].as_str().expect("op"))
            .collect();
        assert_eq!(names, planned);
        let texts = ops
            .iter()
            .filter_map(|op| op["body"]["inline_text"].as_str());
        assert!(texts.into_iter().all(|text| text == TEXT));
        assert_eq!(w.host.proposed.lock().expect("lock").len(), n + 1);
    }
    assert!(w.pending().await.is_empty(), "nothing queued");
    let after = w.replica.query("SELECT * FROM kg_contents", &[]);
    assert_eq!(after.expect("read"), before.expect("read"), "as it was");
}

/// `graph.propose`'s edit form: a change and an edit together, neither, and
/// an edit the plan refuses (the drive's path lock).
#[tokio::test(flavor = "current_thread")]
async fn the_propose_edit_form_refuses_what_it_cannot_propose() {
    let w = wire();
    let fixed = |extra: Value| {
        let mut input = json!({"target": target(), "proposal_id": id(77_000),
            "base_revision": null, "reviewers": ["ana"], "expires_at_ms": 4_000_000_000_000_u64});
        if let (Some(input), Value::Object(extra)) = (input.as_object_mut(), extra) {
            input.extend(extra);
        }
        input
    };
    let edit = json!({"kind": "set_title", "node_id": id(HARBOR), "title": "x"});
    let change =
        json!({"ops": [{"op": "archive_node", "id": id(LIGHTS), "expected_revision": "1"}]});
    let both = w
        .local
        .call(
            "graph.propose",
            fixed(json!({"edit": edit, "change": change})),
        )
        .await
        .expect_err("both");
    assert_eq!(both.code, ErrorCode::InvalidArgument);
    assert_eq!(both.reason, "/change");
    let neither = w
        .local
        .call("graph.propose", fixed(json!({})))
        .await
        .expect_err("neither");
    assert_eq!(neither.code, ErrorCode::InvalidArgument, "{neither:?}");
    let locked = w
        .local
        .call(
            "graph.propose",
            fixed(json!({"edit": {"kind": "connect", "node_id": id(WORK),
                "relation": "contains", "outgoing": true,
                "target": {"kind": "existing", "id": id(FILE)}}})),
        )
        .await
        .expect_err("locked");
    assert_eq!(locked.reason, "invalid_change");
    assert!(locked.detail.contains(crate::ui::PARENT_LOCK), "{locked:?}");
    assert!(w.recording.commands().is_empty());
}

/// A tick naming more than a thousand nodes names the first thousand and
/// says `more`.
#[tokio::test(flavor = "current_thread")]
async fn a_tick_past_a_thousand_nodes_says_more() {
    let w = world();
    let mut stream = w.d.watch("graph.watch", json!({"target": target()}));
    let ops: Vec<RowOp> = (0..1001u32)
        .map(|i| node(30_000 + i, "Concept", &format!("Many {i}"), json!({})))
        .collect();
    w.replica.mutate(ops).expect("a commit");
    let event: GraphWatchEventVm =
        serde_json::from_value(next(&mut stream).await.expect("a tick").expect("ok"))
            .expect("shape");
    assert!(event.more);
    assert_eq!(event.changed.len(), 1000);
}

/// One-off measurement (journey story 1.2 review): a tick's read for a
/// commit to a table outside the graph, on a domain of 50 000 nodes and 50
/// 000 edges, before (every fingerprint) and after (the signature alone).
/// Run with `--run-ignored only`; it asserts no timing.
#[tokio::test(flavor = "current_thread")]
#[ignore = "a measurement, printed"]
async fn measure_a_tick_on_a_large_domain() {
    let dir = tempdir().expect("dir");
    let replica = open(dir.path());
    for chunk in 0..10u32 {
        let mut ops = Vec::new();
        for i in 0..5_000u32 {
            let n = 100_000 + chunk * 5_000 + i;
            ops.push(node(n, "Concept", &format!("N {n}"), json!({})));
            ops.push(edge(n + 100_000, "okf:links_to", n, 100_000, json!({})));
        }
        replica.mutate(ops).expect("seeded");
    }
    let source = Source {
        database: DB.to_owned(),
        replica: Arc::clone(&replica) as Arc<dyn Replica>,
        actor: "ana".to_owned(),
        client: "dev1".to_owned(),
    };
    let time = |f: &dyn Fn()| {
        let runs = 5u32;
        let started = std::time::Instant::now();
        for _ in 0..runs {
            f();
        }
        started.elapsed() / runs
    };
    let before = time(&|| {
        crate::watch::fingerprints(&source).expect("prints");
    });
    let after = time(&|| {
        crate::watch::signature(&source).expect("signature");
    });
    let (_, rows) = crate::watch::signature(&source).expect("signature");
    println!("graph rows {rows}: full fingerprint read {before:?}, signature {after:?}");
}

/// The signature is integers: one commit that removes a tag membership and
/// adds another on the same node (the count unchanged) moves it.
#[tokio::test(flavor = "current_thread")]
async fn a_swapped_tag_membership_moves_the_signature() {
    let w = world();
    let source = Source {
        database: DB.to_owned(),
        replica: Arc::clone(&w.replica) as Arc<dyn Replica>,
        actor: "ana".to_owned(),
        client: "dev1".to_owned(),
    };
    let (before, rows) = crate::watch::signature(&source).expect("signature");
    assert!(!before.contains('.'), "integer sums: {before}");
    w.replica
        .mutate(vec![
            RowOp::Delete {
                table: "kg_node_tags".into(),
                row_id: id(TAG + 1),
                base_version: None,
            },
            upsert(
                "kg_node_tags",
                json!({"graph": DB, "id": id(TAG + 60), "node_id": id(HARBOR),
                       "tag_id": id(TAG), "created_event_id": "e",
                       "author_actor": "server", "author_client": "server"}),
            ),
        ])
        .expect("a swap");
    let (after, rows_after) = crate::watch::signature(&source).expect("signature");
    assert_eq!(rows, rows_after, "the same count");
    assert_ne!(before, after);
}

/// Past the bound of rows fingerprinted, a graph commit ticks with no node
/// named and `more`; a commit of no graph row emits nothing.
#[tokio::test(flavor = "current_thread")]
async fn past_the_bound_a_tick_names_nothing_and_says_more() {
    let w = world();
    let source = Source {
        database: DB.to_owned(),
        replica: Arc::clone(&w.replica) as Arc<dyn Replica>,
        actor: "ana".to_owned(),
        client: "dev1".to_owned(),
    };
    let mut stream = crate::watch::watch_with(source, 5);
    w.replica
        .mutate(vec![upsert(
            "settings_values",
            json!({"id": "s2", "owner_actor": "ana", "device": "dev1", "key": "k",
                   "value": "v", "value_blob": null, "revision": 1,
                   "updated_by_client": "dev1", "updated_at_ms": 1,
                   "author_actor": "ana", "author_client": "dev1"}),
        )])
        .expect("a commit of no graph row");
    let quiet = tokio::time::timeout(
        Duration::from_millis(500),
        poll_fn(|cx| stream.as_mut().poll_next(cx)),
    )
    .await;
    assert!(quiet.is_err(), "no tick: {quiet:?}");
    w.replica
        .mutate(vec![node_at(
            WINTER,
            "Resource",
            "Winter light",
            json!({}),
            "2",
        )])
        .expect("a graph commit");
    let event: GraphWatchEventVm =
        serde_json::from_value(next(&mut stream).await.expect("a tick").expect("ok"))
            .expect("shape");
    assert_eq!(
        (event.changed, event.more),
        (Vec::<String>::new(), true),
        "past the bound"
    );
}
