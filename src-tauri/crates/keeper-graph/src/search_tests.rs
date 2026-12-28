//! `graph.search` (JS/AD-1) through the real dispatcher, over a real on-disk
//! replica seeded as a sync leaves it. What ranks is the test's own: an index
//! that answers what it is told to, so that what is shown is this module's
//! doing. The fixture is fictional.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use keeper_graph_api::{GraphSearchState, SearchNear, SearchRanking};
use keeper_ports::{Replica, RowOp};
use keeper_replica::SyncularReplica;
use keeper_runtime::LocalDispatcher;
use keeper_runtime_api::{ErrorCode, OpError};
use serde_json::{json, Value};
use tempfile::{tempdir, TempDir};

use super::asked::PLACES;
use super::*;
use crate::cypher::asked::TURN;
use crate::journey_tests::Recording;
use crate::module::{DomainBinding, GraphConfig, GraphModule};
use crate::river_tests::{edge, id, node, open, target, unknown, upsert, DB, SERVER};

const ROOT: u32 = 1;
const NOTES: u32 = 2;
const WORK: u32 = 3;
const TIDES: u32 = 10;
const PILOT: u32 = 11;
const OLD: u32 = 12;
/// The drive's root folder, then folders and files under it.
const DRIVE: u32 = 5_000;
const DEEP: u32 = 5_001;
const DEEPER: u32 = 5_002;
const TIDES_FILE: u32 = 5_010;
const LOOSE: u32 = 5_011;
const AT_ROOT: u32 = 5_012;
const GONE: u32 = 5_013;
const OLDS_FILE: u32 = 5_014;

fn entry(n: u32, parent: u32, name: &str, kind: &str, lifecycle: &str) -> RowOp {
    upsert(
        "files_entries",
        json!({
            "id": id(n), "domain": DB, "drive_key": format!("{DB}/harbour"),
            "parent_id": id(parent), "name": name, "name_fold": name.to_lowercase(),
            "kind": kind, "content_id": (kind == "file").then_some("c1"),
            "size": (kind == "file").then_some(3), "media_type": null, "mtime_ms": 1,
            "mode": "normal", "revision": "1", "lifecycle": lifecycle, "created_event_id": "e",
            "updated_event_id": "e", "updated_seq": "1", "author_actor": "ana",
            "author_client": "dev1",
        }),
    )
}

fn bound(entry: u32, node: u32) -> RowOp {
    upsert(
        "kg_file_refs",
        json!({"entry_id": id(entry), "graph": DB, "node_id": id(node), "node_kind": "Resource"}),
    )
}

fn with_life(op: RowOp, lifecycle: &str) -> RowOp {
    let RowOp::Upsert {
        table, mut values, ..
    } = op
    else {
        panic!("an upsert");
    };
    values.insert("lifecycle".to_owned(), json!(lifecycle));
    RowOp::Upsert {
        table,
        values,
        base_version: None,
    }
}

fn harbour() -> Vec<RowOp> {
    vec![
        node(
            ROOT,
            "Collection",
            "Harbour",
            json!({"okf:profile_version": 2}),
        ),
        node(NOTES, "Collection", "Notes", json!({})),
        node(WORK, "Collection", "Work", json!({})),
        node(
            TIDES,
            "Resource",
            "Tide table",
            json!({"keeper:priority": 10, "okf:status": "draft"}),
        ),
        node(PILOT, "Resource", "Pilot station", json!({})),
        with_life(node(OLD, "Resource", "Old chart", json!({})), "archived"),
        edge(101, "contains", ROOT, NOTES, json!({})),
        edge(102, "contains", ROOT, WORK, json!({})),
        edge(103, "contains", NOTES, TIDES, json!({})),
        edge(104, "contains", WORK, PILOT, json!({})),
        edge(105, "okf:links_to", PILOT, TIDES, json!({})),
        upsert(
            "kg_tags",
            json!({"graph": DB, "id": id(900), "text": "sea", "label": null, "revision": "1",
                   "created_event_id": "e", "updated_event_id": "e", "author_actor": "server",
                   "author_client": "server"}),
        ),
        upsert(
            "kg_node_tags",
            json!({"graph": DB, "id": id(901), "node_id": id(TIDES), "tag_id": id(900),
                   "created_event_id": "e", "author_actor": "server", "author_client": "server"}),
        ),
        entry(DRIVE, DRIVE, "harbour", "dir", "live"),
        entry(DEEP, DRIVE, "Łódź & spółka #2", "dir", "live"),
        entry(DEEPER, DEEP, "100% pewne?", "dir", "live"),
        entry(TIDES_FILE, DRIVE, "tides.MD", "file", "live"),
        entry(
            LOOSE,
            DEEPER,
            "umowa najmu [kopia] + ąęś.txt",
            "file",
            "live",
        ),
        entry(AT_ROOT, DRIVE, "read me.md", "file", "live"),
        entry(GONE, DRIVE, "gone.md", "file", "deleted"),
        entry(OLDS_FILE, DRIVE, "old chart.md", "file", "live"),
        bound(TIDES_FILE, TIDES),
        bound(OLDS_FILE, OLD),
    ]
}

/// An index that ranks what it is told to.
#[derive(Default)]
struct Told {
    ranked: Mutex<Option<Vec<SearchRanked>>>,
    asked: Mutex<Vec<(String, String, SearchQuestion)>>,
}

impl Told {
    fn asked(&self) -> Vec<(String, String, SearchQuestion)> {
        self.asked.lock().expect("asked").clone()
    }
}

impl SearchIndex for Told {
    fn rank(&self, server: &str, domain: &str, question: &SearchQuestion) -> Option<SearchRanking> {
        let mut asked = self.asked.lock().expect("asked");
        asked.push((server.to_owned(), domain.to_owned(), question.clone()));
        let mut ranked = self.ranked.lock().expect("ranked").clone()?;
        ranked.truncate(question.most);
        Some(SearchRanking {
            ranked,
            index: GraphSearchIndexVm {
                words: GraphSearchState::Ready,
                meaning: GraphSearchState::Building,
                indexed: 3,
                total: 4,
                problem: None,
            },
            late: false,
        })
    }
}

/// `node` and `entry` ranked at `score`, called `title`.
fn hit(node: Option<u32>, entry: Option<u32>, score: u32, title: &str) -> SearchRanked {
    let (first, rest) = title.split_at(title.find(' ').unwrap_or(title.len()));
    SearchRanked {
        node: node.map(id),
        entry: entry.map(id),
        score,
        reasons: vec![GraphSearchReason::Words, GraphSearchReason::Name],
        title: [(first, true), (rest, false)]
            .into_iter()
            .filter(|(text, _)| !text.is_empty())
            .map(|(text, hit)| part(text, hit))
            .collect(),
        passage: vec![part("when the ", false), part("water", true)],
        near: None,
    }
}

struct World {
    _dir: TempDir,
    replica: Arc<SyncularReplica>,
    told: Arc<Told>,
    d: LocalDispatcher,
}

impl World {
    fn new() -> Self {
        let dir = tempdir().expect("dir");
        let replica = open(dir.path());
        replica.mutate(harbour()).expect("seeded");
        let told = Arc::new(Told::default());
        let d = dispatcher(
            Arc::clone(&replica) as Arc<dyn Replica>,
            Some(Arc::clone(&told) as Arc<dyn SearchIndex>),
        );
        Self {
            _dir: dir,
            replica,
            told,
            d,
        }
    }

    fn rank(&self, ranked: Vec<SearchRanked>) {
        *self.told.ranked.lock().expect("ranked") = Some(ranked);
    }

    async fn search(&self, input: Value) -> GraphSearchVm {
        ask(&self.d, input).await.expect("an answer")
    }
}

fn dispatcher(replica: Arc<dyn Replica>, index: Option<Arc<dyn SearchIndex>>) -> LocalDispatcher {
    let module = GraphModule::searching(
        GraphConfig {
            state: std::env::temp_dir(),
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
        None,
        index,
    );
    let info = keeper_runtime::AppInfo {
        version: "test".into(),
        build: "test".into(),
        snapshot_digest: String::new(),
        module_digests: std::collections::BTreeMap::new(),
        domains: vec![keeper_app_api::DomainVm {
            server: SERVER.to_owned(),
            domain: DB.to_owned(),
        }],
        reserved_actions: Vec::new(),
    };
    let modules: Vec<Arc<dyn keeper_runtime_api::Module>> =
        vec![keeper_runtime::link_module(), Arc::new(module)];
    let (_, dispatcher) = keeper_runtime::Runtime::build(info, modules).expect("starts");
    dispatcher
}

async fn ask(d: &LocalDispatcher, mut input: Value) -> Result<GraphSearchVm, OpError> {
    input["target"] = target();
    let answer = d.call("graph.search", input).await?;
    Ok(serde_json::from_value(answer).expect("the answer's shape"))
}

/// What each hit is: a node's title, or a file's folder and name.
fn shown(answer: &GraphSearchVm) -> Vec<String> {
    let hit = |hit: &GraphSearchHitVm| match (&hit.placed, &hit.file) {
        (Some(placed), None) => placed.node.title.clone(),
        (None, Some(file)) => format!("{}|{}", file.folder, file.name),
        _ => panic!("a node or a file: {hit:?}"),
    };
    answer.hits.iter().map(hit).collect()
}

/// Story 3.4: a page of Keeperbook is told from a web page in a result too, by
/// the index and without one.
#[tokio::test]
async fn a_page_of_keeperbook_is_told_by_its_extension() {
    let w = World::new();
    w.replica
        .mutate(vec![entry(
            TIDES_FILE,
            DRIVE,
            "Tide table.page.html",
            "file",
            "live",
        )])
        .expect("a page");
    let asked = json!({"text": "Tide table", "mode": "words"});
    let extension = |answer: &GraphSearchVm| {
        let placed = answer.hits[0].placed.as_ref().expect("a node");
        placed.file_extension.clone()
    };
    assert_eq!(
        extension(&w.search(asked.clone()).await),
        Some("page".into())
    );
    w.rank(vec![hit(Some(TIDES), Some(TIDES_FILE), 640, "Tide table")]);
    assert_eq!(extension(&w.search(asked).await), Some("page".into()));
}

/// E05-REQ-04: a hit is the index's score, reasons and passage around the
/// row, and the row says where it sits.
#[tokio::test]
async fn a_ranked_node_is_drawn_from_its_row() {
    let w = World::new();
    w.rank(vec![hit(Some(TIDES), Some(TIDES_FILE), 640, "Tide table")]);
    let answer = w.search(json!({"text": "  water ", "mode": "words"})).await;
    assert_eq!((answer.count, answer.next), (1, None));
    assert_eq!(answer.index.words, GraphSearchState::Ready);
    assert_eq!((answer.index.indexed, answer.index.total), (3, 4));
    let [found] = answer.hits.as_slice() else {
        panic!("one hit: {:?}", answer.hits);
    };
    assert_eq!(found.score, 640);
    assert_eq!(
        found.reasons,
        [GraphSearchReason::Words, GraphSearchReason::Name]
    );
    assert_eq!(found.title, [part("Tide", true), part(" table", false)]);
    assert_eq!(
        found.passage,
        [part("when the ", false), part("water", true)]
    );
    let placed = found.placed.as_ref().expect("a node");
    assert_eq!(placed.incoming, 1);
    assert_eq!(placed.file_extension.as_deref(), Some("md"));
    assert_eq!(
        placed.collection.as_ref().map(|c| c.title.as_str()),
        Some("Notes")
    );
    let path: Vec<&str> = placed.path.iter().map(|n| n.title.as_str()).collect();
    assert_eq!(path, ["Harbour", "Notes"]);
    let [(server, domain, question)] = &w.told.asked()[..] else {
        panic!("asked once: {:?}", w.told.asked());
    };
    assert_eq!((server.as_str(), domain.as_str()), (SERVER, DB));
    assert_eq!(question.text, "water");
    assert_eq!(question.mode, GraphSearchMode::Words);
}

/// E05-REQ-07: a file with no node comes with its folder and a link the one
/// grammar reads back to where it is, whatever its name holds.
#[tokio::test]
async fn a_file_off_the_map_has_its_folder_and_a_link_that_opens_it() {
    let w = World::new();
    w.rank(vec![
        hit(None, Some(LOOSE), 700, "umowa najmu [kopia] + ąęś.txt"),
        hit(None, Some(AT_ROOT), 600, "read me.md"),
    ]);
    let answer = w.search(json!({"text": "umowa"})).await;
    let folder = "Łódź & spółka #2/100% pewne?";
    assert_eq!(
        shown(&answer),
        [
            format!("{folder}|umowa najmu [kopia] + ąęś.txt"),
            "|read me.md".to_owned()
        ]
    );
    for (hit, path) in answer.hits.iter().zip([
        format!("{folder}/umowa najmu [kopia] + ąęś.txt"),
        "read me.md".to_owned(),
    ]) {
        let file = hit.file.as_ref().expect("a file");
        assert!(file.link.is_ascii(), "{}", file.link);
        let target =
            w.d.call("link.resolve", json!({"link": file.link}))
                .await
                .unwrap_or_else(|error| panic!("{} resolves: {error:?}", file.link));
        assert_eq!(target["kind"], "path");
        assert_eq!(target["domain"], DB);
        assert_eq!(target["path"], path);
    }
    assert_eq!(
        answer.hits[1].title,
        [part("read", true), part(" me.md", false)]
    );
}

/// E05-REQ-07: every filter only a node can satisfy leaves such files out,
/// and lets through the nodes that satisfy it.
#[tokio::test]
async fn a_filter_of_nodes_leaves_the_files_out() {
    let w = World::new();
    w.rank(vec![
        hit(None, Some(LOOSE), 900, "umowa najmu [kopia] + ąęś.txt"),
        hit(Some(PILOT), None, 800, "Pilot station"),
        hit(Some(TIDES), Some(TIDES_FILE), 700, "Tide table"),
        hit(Some(NOTES), None, 600, "Notes"),
    ]);
    let all = w.search(json!({"text": "x"})).await;
    assert_eq!(all.count, 4);
    for (filter, expected) in [
        (json!({"tags": ["#Sea"]}), vec!["Tide table"]),
        (json!({"kind": "Collection"}), vec!["Notes"]),
        (json!({"priorities": ["high"]}), vec!["Tide table"]),
        (
            json!({"properties": ["okf:status=draft"]}),
            vec!["Tide table"],
        ),
        (json!({"collection": id(WORK)}), vec!["Pilot station"]),
        (
            json!({"collection": id(ROOT), "kind": "Resource"}),
            vec!["Pilot station", "Tide table"],
        ),
    ] {
        let mut input = filter.clone();
        input["text"] = json!("x");
        let answer = w.search(input).await;
        assert_eq!(shown(&answer), expected, "{filter}");
        assert_eq!(answer.count as usize, expected.len(), "{filter}");
    }
    let under = json!({"text": "x", "collection": id(PILOT)});
    assert_eq!(ask(&w.d, under).await.expect_err("refused"), unknown());
    let wrong = json!({"text": "x", "properties": ["status"]});
    let refused = ask(&w.d, wrong).await.expect_err("refused");
    assert_eq!(refused.code, ErrorCode::InvalidArgument);
}

/// graph-modules 8.1: a tag lets through what lies below it, and a topic what
/// carries its tag, of what an index ranked too.
#[tokio::test]
async fn a_tag_and_a_topic_let_through_what_lies_below_them() {
    const TOPIC: u32 = 950;
    let w = World::new();
    w.replica
        .mutate(vec![
            node(TOPIC, "Collection", "Sea", json!({"keeper:tag": "sea"})),
            edge(951, "contains", ROOT, TOPIC, json!({})),
            upsert(
                "kg_tags",
                json!({"graph": DB, "id": id(902), "text": "sea/pilots", "label": null,
                       "revision": "1", "created_event_id": "e", "updated_event_id": "e",
                       "author_actor": "server", "author_client": "server"}),
            ),
            upsert(
                "kg_node_tags",
                json!({"graph": DB, "id": id(903), "node_id": id(PILOT), "tag_id": id(902),
                       "created_event_id": "e", "author_actor": "server",
                       "author_client": "server"}),
            ),
        ])
        .expect("a topic");
    w.rank(vec![
        hit(Some(TIDES), Some(TIDES_FILE), 640, "Tide table"),
        hit(Some(PILOT), None, 500, "Pilot station"),
        hit(Some(NOTES), None, 400, "Notes"),
    ]);
    let both = vec!["Tide table", "Pilot station"];
    for (filter, found) in [
        (json!({"tags": ["sea"]}), both.clone()),
        (json!({"tags": ["sea/pilots"]}), vec!["Pilot station"]),
        (json!({"collection": id(TOPIC)}), both),
        (json!({"excluded_tags": ["sea"]}), vec!["Notes"]),
        (
            json!({"excluded_tags": ["sea/pilots"]}),
            vec!["Tide table", "Notes"],
        ),
        (
            json!({"tags": ["sea"], "excluded_tags": ["sea/pilots"]}),
            vec!["Tide table"],
        ),
    ] {
        let mut input = filter.clone();
        input["text"] = json!("water");
        assert_eq!(shown(&w.search(input).await), found, "{filter}");
    }
}

#[tokio::test]
async fn excluded_tags_keeps_un_noded_files_lifts_nearest_cap_and_works_without_index() {
    let w = World::new();
    w.rank(vec![
        hit(Some(TIDES), Some(TIDES_FILE), 700, "Tide table"),
        hit(None, Some(LOOSE), 600, "umowa najmu [kopia] + ąęś.txt"),
        hit(Some(PILOT), None, 500, "Pilot station"),
    ]);

    // Unfiltered search sets `nearest = Some(NEAREST_ASKED)` and `nodes = false`.
    const LOOSE_SHOWN: &str = "Łódź & spółka #2/100% pewne?|umowa najmu [kopia] + ąęś.txt";
    let plain = w.search(json!({"text": "water", "mode": "meaning"})).await;
    assert_eq!(shown(&plain), ["Tide table", LOOSE_SHOWN, "Pilot station"]);
    let last_plain = w.told.asked().pop().expect("asked plain").2;
    assert!(!last_plain.nodes);
    assert_eq!(last_plain.nearest, Some(NEAREST_ASKED));

    // `excluded_tags` alone keeps un-noded files (`nodes = false`), drops noded files carrying
    // `#sea`, and lifts the `nearest` pre-filter cap (`nearest = None`) so semantic hits are not
    // truncated before post-ranking tag exclusion.
    let excluded = w
        .search(json!({"text": "water", "mode": "meaning", "excluded_tags": ["sea"]}))
        .await;
    assert_eq!(shown(&excluded), [LOOSE_SHOWN, "Pilot station"]);
    let last_excl = w.told.asked().pop().expect("asked excluded").2;
    assert!(!last_excl.nodes);
    assert_eq!(last_excl.nearest, None);

    // Invalid `excluded_tags` is refused at `/excluded_tags`.
    let err = ask(&w.d, json!({"text": "water", "excluded_tags": ["!!"]}))
        .await
        .expect_err("invalid excluded tag");
    assert_eq!(err.code, ErrorCode::InvalidArgument);
    assert_eq!(err.reason, "/excluded_tags");

    // Without a search index (`by_name` fallback), `excluded_tags` still filters nodes.
    let no_index = dispatcher(Arc::clone(&w.replica) as Arc<dyn Replica>, None);
    let all = ask(&no_index, json!({"text": "t"}))
        .await
        .expect("by_name all");
    assert!(shown(&all).contains(&"Tide table".to_owned()));
    let without_sea = ask(&no_index, json!({"text": "t", "excluded_tags": ["sea"]}))
        .await
        .expect("by_name without sea");
    assert!(!shown(&without_sea).contains(&"Tide table".to_owned()));
    assert!(shown(&without_sea).contains(&"Pilot station".to_owned()));
}

/// E05-REQ-07, JS/AD-1: whatever the index still holds, the rows decide.
#[tokio::test]
async fn the_rows_decide_what_an_index_that_lags_may_show() {
    let w = World::new();
    w.rank(vec![
        // An archived node, and nothing of it: never.
        hit(Some(OLD), None, 950, "Old chart"),
        // A deleted file, a node and a file never heard of.
        hit(None, Some(GONE), 940, "gone.md"),
        hit(Some(9_999), None, 930, "nobody"),
        hit(None, Some(9_998), 920, "nothing.md"),
        // The index does not know yet that the file has a node.
        hit(None, Some(TIDES_FILE), 910, "tides.MD"),
        hit(Some(TIDES), None, 900, "Tide table"),
        // Its title was another one when the index read it.
        hit(Some(PILOT), None, 890, "Pilot house"),
    ]);
    let answer = w.search(json!({"text": "x"})).await;
    assert_eq!(shown(&answer), ["Tide table", "Pilot station"]);
    assert_eq!(answer.count, 2);
    assert_eq!(answer.hits[0].score, 910, "the best of the two");
    assert_eq!(answer.hits[0].title, [part("Tide table", false)]);
    assert_eq!(answer.hits[1].title, [part("Pilot station", false)]);

    // An archived node's file is still in the drive: a file off the map.
    w.rank(vec![hit(Some(OLD), Some(OLDS_FILE), 500, "Old chart")]);
    let answer = w.search(json!({"text": "x"})).await;
    assert_eq!(shown(&answer), ["|old chart.md"]);
    assert_eq!(answer.hits[0].title, [part("old chart.md", false)]);
    assert_eq!(answer.hits[0].passage, [], "it may be the archived node's");
    // Deleted between two questions, it is gone at the next one.
    let deleted = entry(OLDS_FILE, DRIVE, "old chart.md", "file", "deleted");
    w.replica.mutate(vec![deleted]).expect("deleted");
    assert_eq!(w.search(json!({"text": "x"})).await.count, 0);

    // A node found by the words of a file this device lost: they are not
    // shown, and it is not, until the index has read it again.
    for gone in [GONE, OLDS_FILE, 9_998] {
        w.rank(vec![hit(Some(PILOT), Some(gone), 500, "Pilot station")]);
        assert_eq!(w.search(json!({"text": "x"})).await.hits, [], "{gone}");
    }
    w.rank(vec![hit(Some(PILOT), None, 500, "Pilot station")]);
    let answer = w.search(json!({"text": "x"})).await;
    assert_eq!(shown(&answer), ["Pilot station"]);
}

/// The definitions that name the graph's words are nothing in it, with an
/// index or without, as in `graph.cypher` and `graph.vocabulary`.
#[tokio::test]
async fn a_definition_of_the_graphs_words_is_no_hit() {
    let w = World::new();
    const TIDE: u32 = 13;
    let definition = node(TIDE, "Vocabulary", "tide level", json!({}));
    w.replica.mutate(vec![definition]).expect("defined");
    let named = json!({"text": "tide"});
    assert_eq!(shown(&w.search(named.clone()).await), ["Tide table"]);
    w.rank(vec![
        hit(Some(TIDE), None, 900, "tide level"),
        hit(Some(TIDES), Some(TIDES_FILE), 800, "Tide table"),
    ]);
    let answer = w.search(named).await;
    assert_eq!(
        (shown(&answer), answer.count),
        (vec!["Tide table".to_owned()], 1)
    );
}

/// E05-REQ-07: a file is found as deep as a drive goes; and the devices' own
/// logs, in the reserved drive beside the person's, are no files of theirs.
#[tokio::test]
async fn a_deep_file_is_found_and_a_devices_log_is_not() {
    let w = World::new();
    const LEVELS: u32 = 200;
    let mut rows: Vec<RowOp> = (0..LEVELS)
        .map(|n| {
            let parent = if n == 0 { DRIVE } else { 7_000 + n - 1 };
            entry(7_000 + n, parent, &format!("{n}"), "dir", "live")
        })
        .collect();
    rows.push(entry(7_900, 7_000 + LEVELS - 1, "deep.md", "file", "live"));
    let logs = |n, parent, name, kind| {
        let RowOp::Upsert {
            table, mut values, ..
        } = entry(n, parent, name, kind, "live")
        else {
            panic!("an upsert");
        };
        let drive = format!("{DB}/{}", keeper_files_api::RESERVED_DRIVE);
        values.insert("drive_key".to_owned(), json!(drive));
        RowOp::Upsert {
            table,
            values,
            base_version: None,
        }
    };
    rows.push(logs(8_000, 8_000, keeper_files_api::RESERVED_DRIVE, "dir"));
    rows.push(logs(8_001, 8_000, "dev1.log", "file"));
    w.replica.mutate(rows).expect("seeded");
    w.rank(vec![
        hit(None, Some(8_001), 900, "dev1.log"),
        hit(None, Some(7_900), 800, "deep.md"),
    ]);
    let answer = w.search(json!({"text": "x"})).await;
    assert_eq!(answer.count, 1);
    let file = answer.hits[0].file.as_ref().expect("a file");
    assert_eq!(file.name, "deep.md");
    assert_eq!(file.folder.split('/').count(), LEVELS as usize);
    assert!(file.folder.starts_with("0/1/2/") && file.folder.ends_with("/199"));
}

/// Pages are cut from what is there, not from what was ranked, and count the
/// same on every one.
#[tokio::test]
async fn pages_are_cut_from_what_is_there() {
    let w = World::new();
    let many: Vec<RowOp> = (0..700)
        .map(|n| node(20_000 + n, "Resource", &format!("Buoy {n}"), json!({})))
        .collect();
    w.replica.mutate(many).expect("seeded");
    let ranked = (0..1_400).map(|n| {
        // Every other one is not here any more.
        let node = if n % 2 == 0 {
            20_000 + n / 2
        } else {
            40_000 + n
        };
        hit(Some(node), None, 1_000 - n / 2, "Buoy")
    });
    w.rank(ranked.collect());
    let mut after: Option<String> = None;
    let mut seen = Vec::new();
    loop {
        let mut input = json!({"text": "buoy", "limit": 100});
        if let Some(after) = &after {
            input["after"] = json!(after);
        }
        let page = w.search(input).await;
        assert_eq!(page.count, 700, "after {after:?}");
        seen.extend(shown(&page));
        after = page.next;
        if after.is_none() {
            break;
        }
    }
    let expected: Vec<String> = (0..700).map(|n| format!("Buoy {n}")).collect();
    assert_eq!(seen, expected);
}

/// With no index, or one that cannot answer now, the names do, and their
/// titles say where.
#[tokio::test]
async fn without_an_index_the_names_answer() {
    let w = World::new();
    let without = dispatcher(Arc::clone(&w.replica) as Arc<dyn Replica>, None);
    for d in [&w.d, &without] {
        let answer = ask(d, json!({"text": "TABLE"})).await.expect("an answer");
        assert_eq!(shown(&answer), ["Tide table"]);
        assert_eq!(answer.index, GraphSearchIndexVm::default());
        assert_eq!(answer.index.words, GraphSearchState::Absent);
        let found = &answer.hits[0];
        assert_eq!(found.title, [part("Tide ", false), part("table", true)]);
        assert_eq!(found.reasons, [GraphSearchReason::Name]);
        assert!(found.placed.as_ref().is_some_and(|p| p.incoming == 1));
        // In a property alone.
        let answer = ask(d, json!({"text": "draft"})).await.expect("an answer");
        assert_eq!(shown(&answer), ["Tide table"]);
        assert_eq!(answer.hits[0].title, [part("Tide table", false)]);
        assert_eq!(answer.hits[0].reasons, [GraphSearchReason::Words]);
    }
}

/// A filter only a node can pass is told to the index, so files off the map
/// take no place of the most it ranks.
#[tokio::test]
async fn a_filter_of_nodes_asks_the_index_for_nodes_alone() {
    let w = World::new();
    w.rank(Vec::new());
    w.search(json!({"text": "water"})).await;
    w.search(json!({"text": "water", "kind": "Resource"})).await;
    w.search(json!({"text": "water", "tags": ["boat"]})).await;
    let nodes: Vec<bool> = w.told.asked().iter().map(|(.., q)| q.nodes).collect();
    assert_eq!(nodes, [false, true, true]);
}

/// What a filter leaves out, or is gone, never hides what would come after it:
/// an index is asked further. And more than are shown are told as that.
#[tokio::test]
async fn a_full_ranking_with_too_few_left_is_asked_further() {
    let w = World::new();
    // Nodes of another kind, or that are no more, before the one asked for.
    let others = |many: u32| (0..many).map(|n| hit(Some(5_000 + n), None, 900, "Nobody"));
    let told = |many: u32| {
        let mut ranked: Vec<SearchRanked> = others(many).collect();
        ranked.push(hit(Some(TIDES), None, 800, "Tide tables"));
        w.rank(ranked);
    };
    told(3_000);
    for input in [
        json!({"text": "water"}),
        json!({"text": "water", "tags": ["sea"]}),
    ] {
        let found = w.search(input).await;
        assert_eq!((found.count, found.hits.len(), found.next), (1, 1, None));
    }
    let most: Vec<usize> = w.told.asked().iter().map(|(.., q)| q.most).collect();
    assert_eq!(most, [1_001, 10_010, 1_001, 10_010]);
    // One that is not full is all there is.
    told(999);
    assert_eq!(w.search(json!({"text": "water"})).await.count, 1);
    assert_eq!(w.told.asked().len(), 5);
}

/// A question more than a thousand hits answer: a count that says so on every
/// page, the pages of the first thousand, and no more of them.
#[tokio::test]
async fn a_count_past_the_most_shown_says_that_there_are_more() {
    let w = World::new();
    let files = |many: u32| {
        let rows =
            (0..many).map(|n| entry(6_000 + n, DRIVE, &format!("water {n}.md"), "file", "live"));
        w.replica.mutate(rows.collect()).expect("seeded");
        let ranked = (0..many).map(|n| hit(None, Some(6_000 + n), 900, "water"));
        w.rank(ranked.collect());
    };
    files(1_000);
    let last = json!({"text": "water", "limit": 100, "after": "900"});
    let found = w.search(last.clone()).await;
    assert_eq!(
        (found.count, found.hits.len(), found.next),
        (1_000, 100, None)
    );
    files(1_300);
    let first = w.search(json!({"text": "water", "limit": 100})).await;
    assert_eq!((first.count, first.next.as_deref()), (1_001, Some("100")));
    let found = w.search(last).await;
    assert_eq!(
        (found.count, found.hits.len(), found.next),
        (1_001, 100, None)
    );
    let past = json!({"text": "water", "after": "1000"});
    let found = w.search(past).await;
    assert_eq!(
        (found.count, found.hits.len(), found.next),
        (1_001, 0, None)
    );
}

/// `thing` ranked for how near its meaning is, and nothing else if `alone`.
fn near(mut thing: SearchRanked, millionths: u32, alone: bool) -> SearchRanked {
    thing.score = millionths / 1_000;
    thing.near = Some(SearchNear { millionths, alone });
    thing
}

/// The nearest are the nearest of what may be shown: what is gone or outside
/// the filters takes none of their places, and copies take one together.
#[tokio::test]
async fn the_nearest_are_counted_after_the_filters() {
    let w = World::new();
    let ops = (0..70).flat_map(|n| {
        let holder = if n < 45 { WORK } else { NOTES };
        [
            node(300 + n, "Resource", &format!("Note {n}"), json!({})),
            edge(400 + n, "contains", holder, 300 + n, json!({})),
        ]
    });
    w.replica.mutate(ops.collect()).expect("notes");
    // Two are gone, 45 outside the collection, and the farthest five say one
    // thing, which is the thirtieth of them.
    let note = |n: u32, near_by: u32| {
        near(
            hit(Some(300 + n), None, 0, &format!("Note {n}")),
            near_by,
            true,
        )
    };
    let mut ranked = vec![
        near(hit(Some(OLD), None, 0, "Old chart"), 990_000, true),
        near(hit(None, Some(GONE), 0, "gone.md"), 980_000, true),
    ];
    ranked.extend((0..65).map(|n| note(n, 900_000 - n * 10_000)));
    ranked.extend((65..70).map(|n| note(n, 200_000)));
    w.rank(ranked);
    let titles =
        |from: u32, to: u32| -> Vec<String> { (from..to).map(|n| format!("Note {n}")).collect() };
    let ask = json!({"text": "water", "mode": "meaning", "limit": 100});
    let all = w.search(ask.clone()).await;
    assert_eq!((shown(&all), all.count), (titles(0, 30), 30));
    let mut within = ask;
    within["collection"] = json!(id(NOTES));
    let some = w.search(within.clone()).await;
    assert_eq!((shown(&some), some.count), (titles(45, 70), 25));
    // In `best` the nearest of them says how near is near.
    within["mode"] = json!("best");
    let best = w.search(within.clone()).await;
    assert_eq!(shown(&best), titles(45, 70), "450 and a quarter of it");
    let asked = w.told.asked();
    let nearest: Vec<Option<usize>> = asked.iter().map(|(.., q)| q.nearest).collect();
    assert_eq!(nearest, [Some(60), None, None]);

    // What has the words is there however far its meaning is, and takes its
    // place among the nearest too.
    let mut ranked: Vec<SearchRanked> = (45..70).map(|n| note(n, 900_000 - n * 1_000)).collect();
    ranked.push(near(hit(Some(TIDES), None, 0, "Tide table"), 1, false));
    ranked.push(hit(Some(NOTES), None, 5, "Notes"));
    ranked.push(note(0, 950_000));
    w.rank(ranked);
    within["mode"] = json!("best");
    let best = w.search(within).await;
    let mut expected = titles(45, 70);
    expected.push("Tide table".to_owned());
    assert_eq!(shown(&best), expected);
}

/// The same with a real index: five notes of one collection, forty nearer
/// ones in another, and before none of the five was a hit.
#[tokio::test]
async fn a_collection_s_notes_are_found_by_meaning_whatever_is_nearer_elsewhere() {
    struct NoTexts;
    impl keeper_search::Texts for NoTexts {
        fn read(&self, _: &keeper_search::Entry) -> keeper_search::Read {
            keeper_search::Read::NotHere
        }
    }
    /// A text is as near every question as it says in its last word.
    struct Told;
    impl keeper_search::Embedder for Told {
        fn profile(&self) -> &str {
            "told"
        }
        fn dimensions(&self) -> usize {
            2
        }
        fn query(&self, _: &str) -> Option<Vec<f32>> {
            Some(vec![1.0, 0.0])
        }
        fn passage(&self, text: &str) -> Option<Vec<f32>> {
            let last = text.split_whitespace().last();
            let near: f32 = last.and_then(|last| last.parse().ok()).unwrap_or(0.0);
            Some(vec![near, (1.0 - near * near).sqrt()])
        }
    }
    let dir = tempdir().expect("dir");
    let replica = open(dir.path());
    replica.mutate(harbour()).expect("seeded");
    let ops = (0..45_u32).flat_map(|n| {
        let (holder, near) = match n {
            0..40 => (WORK, 0.8 - f64::from(n) * 0.004),
            _ => (NOTES, 0.55),
        };
        let mut note = node(300 + n, "Resource", &format!("Note {n}"), json!({}));
        if let RowOp::Upsert { values, .. } = &mut note {
            values.insert("description".to_owned(), json!(format!("It is {near:.3}")));
        }
        [note, edge(400 + n, "contains", holder, 300 + n, json!({}))]
    });
    replica.mutate(ops.collect()).expect("notes");
    let index = Arc::new(keeper_search::Indexes::open(vec![keeper_search::Domain {
        server: SERVER.to_owned(),
        source: Source {
            database: DB.to_owned(),
            replica: Arc::clone(&replica) as Arc<dyn Replica>,
            actor: "ana".to_owned(),
            client: "dev1".to_owned(),
        },
        default: None,
        is_default_away: false,
        file: dir.path().join("graph.search"),
        texts: Arc::new(NoTexts),
        embedder: Some(Arc::new(Told)),
    }]));
    Arc::clone(&index).follow();
    let d = dispatcher(
        Arc::clone(&replica) as Arc<dyn Replica>,
        Some(Arc::clone(&index) as Arc<dyn SearchIndex>),
    );
    let ask_in = |mode: &str| json!({"text": "water", "mode": mode, "collection": id(NOTES)});
    let began = std::time::Instant::now();
    loop {
        let answer = ask(&d, ask_in("meaning")).await.expect("an answer");
        let state = (answer.index.words, answer.index.meaning);
        if state == (GraphSearchState::Ready, GraphSearchState::Ready) {
            break;
        }
        assert!(
            began.elapsed() < std::time::Duration::from_secs(60),
            "{answer:?}"
        );
        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
    }
    for mode in ["meaning", "best"] {
        let mut found = shown(&ask(&d, ask_in(mode)).await.expect("an answer"));
        found.sort();
        let five: Vec<String> = (40..45).map(|n| format!("Note {n}")).collect();
        assert_eq!(found, five, "{mode}");
        let everywhere = json!({"text": "water", "mode": mode, "limit": 100});
        let all = shown(&ask(&d, everywhere).await.expect("an answer"));
        assert!(
            all.len() <= 31 && all.iter().all(|t| !five.contains(t)),
            "{all:?}"
        );
    }
    index.stop();
}

#[test]
fn a_title_is_cut_at_every_place_it_has_the_text() {
    let cut = |title: &str, text: &str| -> String {
        marked(title, text)
            .iter()
            .map(|part| match part.hit {
                true => format!("[{}]", part.text),
                false => part.text.clone(),
            })
            .collect()
    };
    assert_eq!(cut("Łan łan LAN lan", "lan"), "Łan łan [LAN] [lan]");
    assert_eq!(cut("żółć i Żółć", "ółć"), "ż[ółć] i Ż[ółć]");
    assert_eq!(cut("aaa", "aa"), "[aa]a");
    assert_eq!(cut("", "a"), "");
    assert_eq!(marked("", "a").len(), 1);
}

/// INV-18, JS/AD-2: a domain whose server refused this device, or that is
/// closed, answers nothing, with an index or without.
#[tokio::test]
async fn a_refused_or_closed_domain_answers_nothing() {
    let w = World::new();
    w.rank(vec![hit(Some(TIDES), None, 900, "Tide table")]);
    let told = || Some(Arc::clone(&w.told) as Arc<dyn SearchIndex>);
    for (link, index) in [
        (LinkState::Refused, told()),
        (LinkState::Refused, None),
        (LinkState::Closed, told()),
    ] {
        let refused = Recording::new(Arc::clone(&w.replica), link);
        let d = dispatcher(Arc::new(refused), index);
        let answer = ask(&d, json!({"text": "tide"})).await.expect("an answer");
        assert_eq!((answer.hits.len(), answer.count), (0, 0));
    }
    assert!(w.told.asked().is_empty(), "nobody is asked");
}

#[tokio::test]
async fn a_text_or_a_page_out_of_bounds_is_refused() {
    let w = World::new();
    w.rank(Vec::new());
    for (input, pointer) in [
        (json!({"text": "  "}), "/text"),
        (json!({"text": "x".repeat(MAX_TEXT + 1)}), "/text"),
        (json!({"text": "x", "limit": 0}), "/limit"),
        (json!({"text": "x", "after": "-1"}), "/after"),
    ] {
        let refused = ask(&w.d, input.clone()).await.expect_err("refused");
        assert_eq!(refused.code, ErrorCode::InvalidArgument, "{input}");
        assert_eq!(refused.reason, pointer, "{input}");
    }
    // Longer than a name is looked for, and still a question.
    let long = json!({"text": "x".repeat(MAX_TEXT)});
    assert_eq!(w.search(long).await.count, 0);
}

// ── who searches, and how many at once ─────────────────────────────────

/// An index that works on every question until nobody waits for the answer,
/// where it looks (`looks`), else until the test is done with it.
struct Busy {
    looks: bool,
    done: AtomicBool,
    now: AtomicUsize,
    most: AtomicUsize,
}

impl Busy {
    fn new(looks: bool) -> Arc<Self> {
        Arc::new(Self {
            looks,
            done: AtomicBool::new(false),
            now: AtomicUsize::new(0),
            most: AtomicUsize::new(0),
        })
    }

    /// Wait until `n` questions are worked on.
    async fn until(&self, n: usize) {
        let begun = Instant::now();
        while self.now.load(Ordering::SeqCst) != n {
            let now = self.now.load(Ordering::SeqCst);
            assert!(begun.elapsed() < Duration::from_secs(20), "{now}, not {n}");
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    }
}

impl SearchIndex for Busy {
    fn rank(&self, _: &str, _: &str, question: &SearchQuestion) -> Option<SearchRanking> {
        let now = self.now.fetch_add(1, Ordering::SeqCst) + 1;
        self.most.fetch_max(now, Ordering::SeqCst);
        // The time alone would end it too, and hide that it was let go of.
        let until = question.until.as_ref().expect("a time");
        let off = || self.looks && until.off.load(Ordering::SeqCst);
        // A test that failed is not kept for ever by what still runs.
        let begun = Instant::now();
        let kept = || begun.elapsed() < Duration::from_secs(25);
        while !self.done.load(Ordering::SeqCst) && !off() && kept() {
            std::thread::sleep(Duration::from_millis(1));
        }
        self.now.fetch_sub(1, Ordering::SeqCst);
        None
    }
}

impl World {
    fn source(&self) -> Source {
        Source {
            database: DB.to_owned(),
            replica: Arc::clone(&self.replica) as Arc<dyn Replica>,
            actor: "ana".to_owned(),
            client: "dev1".to_owned(),
        }
    }

    /// A search for a caller at this device (`local`) or on the socket.
    fn asked(
        &self,
        index: &Arc<impl SearchIndex + 'static>,
        local: bool,
    ) -> tokio::task::JoinHandle<Result<Value, OpError>> {
        let input = json!({"target": target(), "text": "tide"});
        let input = serde_json::from_value(input).expect("an input");
        let index = Arc::clone(index) as Arc<dyn SearchIndex>;
        tokio::spawn(super::asked(self.source(), input, Some(index), local))
    }
}

/// Agents fill every place there is for them: they are told so in good time,
/// wait without a thread, and never keep the person out.
#[tokio::test(start_paused = true)]
async fn agents_never_take_the_person_s_search() {
    let w = World::new();
    let mut agents = Vec::new();
    while let Some(place) = PLACES.enter(false, Duration::ZERO).await {
        agents.push(place);
    }
    assert_eq!(agents.len(), 3);

    let begun = tokio::time::Instant::now();
    let refused = w.asked(&w.told, false).await.expect("no panic");
    let refused = refused.expect_err("no place");
    assert!(begun.elapsed() >= TURN && begun.elapsed() < 2 * TURN);
    assert_eq!(refused.code, ErrorCode::ResourceExhausted);
    assert_eq!(refused.reason, "searches_running");
    assert!(refused.retryable);
    assert_eq!(
        refused.detail,
        "Other searches are still running. Try again in a moment."
    );
    assert!(w.told.asked().is_empty());

    // Many more wait in line, and the person passes them every time.
    let waiting: Vec<_> = (0..100).map(|_| w.asked(&w.told, false)).collect();
    tokio::task::yield_now().await;
    let begun = tokio::time::Instant::now();
    for asked in 1..=20 {
        w.search(json!({"text": "tide"})).await;
        assert_eq!(w.told.asked().len(), asked, "nobody else's");
    }
    assert!(begun.elapsed() < TURN, "{:?}", begun.elapsed());
    waiting.iter().for_each(tokio::task::JoinHandle::abort);

    // One that ends lets the next in.
    let next = w.asked(&w.told, false);
    tokio::task::yield_now().await;
    agents.pop();
    assert!(next.await.expect("no panic").is_ok());
}

/// Who types asks with every letter, and the window waits for each answer,
/// also one it no longer needs. The newest is searched at once, even where
/// all those before it are still at work and agents have every place.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_person_s_newest_question_waits_for_none_before_it() {
    let w = World::new();
    let mut agents = Vec::new();
    while let Some(place) = PLACES.enter(false, Duration::ZERO).await {
        agents.push(place);
    }
    let busy = Busy::new(false);
    let mut typed = Vec::new();
    for letters in 1..=12 {
        typed.push(w.asked(&busy, true));
        busy.until(letters).await;
    }
    let answer = tokio::time::timeout(TURN / 2, w.asked(&w.told, true)).await;
    let answer = answer.expect("it waited for those before it");
    assert!(answer.expect("no panic").is_ok(), "none is refused");
    busy.done.store(true, Ordering::SeqCst);
    for one in typed {
        assert!(one.await.expect("no panic").is_ok());
    }
}

/// A search nobody waits for ends, and the places of those on the socket are
/// free only then: however many they let go of, no more run than there are
/// places for.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_search_let_go_of_ends_and_then_frees_its_place() {
    let w = World::new();
    let looks = Busy::new(true);
    for _ in 0..12 {
        let one = w.asked(&looks, false);
        looks.until(1).await;
        one.abort();
        looks.until(0).await;
    }
    // Before it begins, too.
    let one = w.asked(&looks, true);
    looks.until(1).await;
    one.abort();
    looks.until(0).await;

    let busy = Busy::new(false);
    let mut calls = Vec::new();
    for _ in 0..3 {
        calls.push(w.asked(&busy, false));
    }
    busy.until(3).await;
    calls.iter().for_each(tokio::task::JoinHandle::abort);
    let more: Vec<_> = (0..20).map(|_| w.asked(&busy, false)).collect();
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(busy.most.load(Ordering::SeqCst), 3);
    busy.done.store(true, Ordering::SeqCst);
    for one in more {
        assert!(one.await.expect("no panic").is_ok());
    }
    assert!(busy.most.load(Ordering::SeqCst) <= 3);
}

/// The index is told until when its answer is wanted, and one that gave up
/// then is no index that is not there: half an answer is no answer.
#[tokio::test]
async fn a_search_has_so_long_and_no_longer() {
    let w = World::new();
    let begun = Instant::now();
    w.search(json!({"text": "tide"})).await;
    let after = begun.elapsed();
    let (_, _, question) = w.told.asked().remove(0);
    let until = question.until.expect("a time");
    let given = until.at.duration_since(begun);
    assert!(given >= Duration::from_secs(5) && given <= Duration::from_secs(5) + after);

    let input = json!({"target": target(), "text": "tide"});
    let input = serde_json::from_value(input).expect("an input");
    let search = |until: &Until| search(&w.source(), &input, Some(&*w.told), Some(until));
    let past = search(&Instant::now().into()).expect_err("no time");
    assert_eq!(past.code, ErrorCode::DeadlineExceeded);
    assert_eq!(past.reason, "search_too_long");
    assert_eq!(
        past.detail,
        "This search takes too long: it was stopped after 5 seconds. Say more of what you look for."
    );
    let hour = Until::from(Instant::now() + Duration::from_secs(3_600));
    assert!(search(&hour).is_ok());
}

/// When `until` expires while validating ranked candidates in chunks (e.g. over
/// a slow or cold filtered replica), `graph.search` aborts with
/// `search_too_long` before scanning the remaining candidate chunks.
#[test]
fn chunked_candidate_validation_stops_promptly_when_until_expires() {
    use keeper_ports::{ReplicaError, ReplicaState};

    /// Wraps a replica and flips `until.off` after the first `files_entries`
    /// chunk query so chunk 2 must never execute.
    struct CancellingReplica {
        inner: Arc<dyn Replica>,
        off: Arc<AtomicBool>,
        file_queries: Arc<AtomicUsize>,
    }

    impl Replica for CancellingReplica {
        fn mutate(&self, ops: Vec<keeper_ports::RowOp>) -> Result<String, ReplicaError> {
            self.inner.mutate(ops)
        }
        fn query(
            &self,
            sql: &str,
            params: &[Value],
        ) -> Result<Vec<Map<String, Value>>, ReplicaError> {
            if sql.contains("files_entries") {
                self.file_queries.fetch_add(1, Ordering::SeqCst);
                self.off.store(true, Ordering::SeqCst);
            }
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
        fn set_presence(&self, scope_key: &str, doc: Option<Value>) -> Result<(), ReplicaError> {
            self.inner.set_presence(scope_key, doc)
        }
        fn presence(&self, scope_key: &str) -> Result<Vec<keeper_ports::Peer>, ReplicaError> {
            self.inner.presence(scope_key)
        }
        fn commit_with_blobs(
            &self,
            blobs: Vec<keeper_ports::BlobBody>,
            ops: Vec<keeper_ports::RowOp>,
        ) -> Result<String, ReplicaError> {
            self.inner.commit_with_blobs(blobs, ops)
        }
        fn commit_with_blobs_superseding(
            &self,
            blobs: Vec<keeper_ports::BlobBody>,
            ops: Vec<keeper_ports::RowOp>,
            earlier: Vec<String>,
        ) -> Result<String, ReplicaError> {
            self.inner
                .commit_with_blobs_superseding(blobs, ops, earlier)
        }
        fn fetch_blob(&self, blob: &str) -> Result<Vec<u8>, ReplicaError> {
            self.inner.fetch_blob(blob)
        }
        fn cached_blob(&self, blob: &str) -> Result<Vec<u8>, ReplicaError> {
            self.inner.cached_blob(blob)
        }
        fn delivery(&self, commit_id: &str) -> Result<keeper_ports::Delivery, ReplicaError> {
            self.inner.delivery(commit_id)
        }
        fn row_writes(
            &self,
            table: &str,
            row_id: &str,
            field: Option<&str>,
        ) -> Result<keeper_ports::RowWrites, ReplicaError> {
            self.inner.row_writes(table, row_id, field)
        }
        fn row_unheard(&self, table: &str, row_id: &str) -> Result<Vec<String>, ReplicaError> {
            self.inner.row_unheard(table, row_id)
        }
        fn refused_commits(
            &self,
            table: &str,
        ) -> Result<Vec<keeper_ports::RefusedCommit>, ReplicaError> {
            self.inner.refused_commits(table)
        }
        fn granted(&self, table: &str, variable: &str) -> Result<Vec<String>, ReplicaError> {
            self.inner.granted(table, variable)
        }
        fn revoked_units(
            &self,
            base: &keeper_ports::WindowBase,
        ) -> Result<Vec<String>, ReplicaError> {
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
            ops: Vec<keeper_ports::RowOp>,
            earlier: Vec<String>,
        ) -> Result<String, ReplicaError> {
            self.inner.mutate_superseding(ops, earlier)
        }
        fn remote_query(
            &self,
            operation_id: &str,
            params: Value,
        ) -> Result<Vec<Map<String, Value>>, ReplicaError> {
            self.inner.remote_query(operation_id, params)
        }
        fn remote_command(
            &self,
            operation_id: &str,
            request_id: &str,
            params: Value,
        ) -> Result<keeper_ports::CommandResult, ReplicaError> {
            self.inner.remote_command(operation_id, request_id, params)
        }
        fn sync_now(&self) {
            self.inner.sync_now()
        }
        fn state(&self) -> ReplicaState {
            self.inner.state()
        }
        fn watch(&self) -> tokio::sync::watch::Receiver<ReplicaState> {
            self.inner.watch()
        }
        fn close(&self) {
            self.inner.close()
        }
        fn join(&self) -> bool {
            self.inner.join()
        }
    }

    let w = World::new();
    // Return 1,001 ranked file entries (requiring 3 chunks of 500 in `files()`).
    let ranked: Vec<SearchRanked> = (0..1_001usize)
        .map(|i| SearchRanked {
            node: None,
            entry: Some(format!("01F0000000000000000000{i:04}")),
            title: vec![],
            score: 1_000_000,
            reasons: vec![GraphSearchReason::Words],
            passage: Vec::new(),
            near: None,
        })
        .collect();
    let index = Told {
        ranked: Mutex::new(Some(ranked)),
        asked: Mutex::default(),
    };
    let off = Arc::new(AtomicBool::new(false));
    let file_queries = Arc::new(AtomicUsize::new(0));
    let source = Source {
        database: DB.to_owned(),
        replica: Arc::new(CancellingReplica {
            inner: Arc::clone(&w.replica) as Arc<dyn Replica>,
            off: Arc::clone(&off),
            file_queries: Arc::clone(&file_queries),
        }),
        actor: "ana".to_owned(),
        client: "dev1".to_owned(),
    };
    let until = Until {
        at: Instant::now() + Duration::from_secs(60),
        off,
    };
    let input: Search =
        serde_json::from_value(json!({"target": target(), "text": "tide"})).expect("input");
    let err = search(&source, &input, Some(&index), Some(&until)).expect_err("must time out");
    assert_eq!(err.code, ErrorCode::DeadlineExceeded);
    assert_eq!(err.reason, "search_too_long");
    assert_eq!(
        file_queries.load(Ordering::SeqCst),
        1,
        "must abort before chunk 2 once until expires"
    );

    // Cancellation during page assembly (folder lookup) must also fail with
    // `search_too_long` instead of returning `Ok`.
    struct PageCancellingReplica {
        inner: Arc<dyn Replica>,
        off: Arc<AtomicBool>,
        matched: Arc<AtomicBool>,
        match_sql: &'static str,
    }
    impl Replica for PageCancellingReplica {
        fn mutate(&self, ops: Vec<keeper_ports::RowOp>) -> Result<String, ReplicaError> {
            self.inner.mutate(ops)
        }
        fn query(
            &self,
            sql: &str,
            params: &[Value],
        ) -> Result<Vec<Map<String, Value>>, ReplicaError> {
            if sql.contains(self.match_sql) {
                self.matched.store(true, Ordering::SeqCst);
                self.off.store(true, Ordering::SeqCst);
            }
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
        fn set_presence(&self, scope_key: &str, doc: Option<Value>) -> Result<(), ReplicaError> {
            self.inner.set_presence(scope_key, doc)
        }
        fn presence(&self, scope_key: &str) -> Result<Vec<keeper_ports::Peer>, ReplicaError> {
            self.inner.presence(scope_key)
        }
        fn commit_with_blobs(
            &self,
            blobs: Vec<keeper_ports::BlobBody>,
            ops: Vec<keeper_ports::RowOp>,
        ) -> Result<String, ReplicaError> {
            self.inner.commit_with_blobs(blobs, ops)
        }
        fn commit_with_blobs_superseding(
            &self,
            blobs: Vec<keeper_ports::BlobBody>,
            ops: Vec<keeper_ports::RowOp>,
            earlier: Vec<String>,
        ) -> Result<String, ReplicaError> {
            self.inner
                .commit_with_blobs_superseding(blobs, ops, earlier)
        }
        fn fetch_blob(&self, blob: &str) -> Result<Vec<u8>, ReplicaError> {
            self.inner.fetch_blob(blob)
        }
        fn cached_blob(&self, blob: &str) -> Result<Vec<u8>, ReplicaError> {
            self.inner.cached_blob(blob)
        }
        fn delivery(&self, commit_id: &str) -> Result<keeper_ports::Delivery, ReplicaError> {
            self.inner.delivery(commit_id)
        }
        fn row_writes(
            &self,
            table: &str,
            row_id: &str,
            field: Option<&str>,
        ) -> Result<keeper_ports::RowWrites, ReplicaError> {
            self.inner.row_writes(table, row_id, field)
        }
        fn row_unheard(&self, table: &str, row_id: &str) -> Result<Vec<String>, ReplicaError> {
            self.inner.row_unheard(table, row_id)
        }
        fn refused_commits(
            &self,
            table: &str,
        ) -> Result<Vec<keeper_ports::RefusedCommit>, ReplicaError> {
            self.inner.refused_commits(table)
        }
        fn granted(&self, table: &str, variable: &str) -> Result<Vec<String>, ReplicaError> {
            self.inner.granted(table, variable)
        }
        fn revoked_units(
            &self,
            base: &keeper_ports::WindowBase,
        ) -> Result<Vec<String>, ReplicaError> {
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
            ops: Vec<keeper_ports::RowOp>,
            earlier: Vec<String>,
        ) -> Result<String, ReplicaError> {
            self.inner.mutate_superseding(ops, earlier)
        }
        fn remote_query(
            &self,
            operation_id: &str,
            params: Value,
        ) -> Result<Vec<Map<String, Value>>, ReplicaError> {
            self.inner.remote_query(operation_id, params)
        }
        fn remote_command(
            &self,
            operation_id: &str,
            request_id: &str,
            params: Value,
        ) -> Result<keeper_ports::CommandResult, ReplicaError> {
            self.inner.remote_command(operation_id, request_id, params)
        }
        fn sync_now(&self) {
            self.inner.sync_now()
        }
        fn state(&self) -> ReplicaState {
            self.inner.state()
        }
        fn watch(&self) -> tokio::sync::watch::Receiver<ReplicaState> {
            self.inner.watch()
        }
        fn close(&self) {
            self.inner.close()
        }
        fn join(&self) -> bool {
            self.inner.join()
        }
    }

    // 1. Cancellation during folder resolution in `Page::of`.
    w.rank(vec![hit(None, Some(LOOSE), 1_000_000, "umowa")]);
    let page_off = Arc::new(AtomicBool::new(false));
    let page_matched = Arc::new(AtomicBool::new(false));
    let page_source = Source {
        database: DB.to_owned(),
        replica: Arc::new(PageCancellingReplica {
            inner: Arc::clone(&w.replica) as Arc<dyn Replica>,
            off: Arc::clone(&page_off),
            matched: Arc::clone(&page_matched),
            match_sql: "WITH RECURSIVE above",
        }),
        actor: "ana".to_owned(),
        client: "dev1".to_owned(),
    };
    let page_until = Until {
        at: Instant::now() + Duration::from_secs(60),
        off: page_off,
    };
    let err = search(&page_source, &input, Some(&*w.told), Some(&page_until))
        .expect_err("cancellation during page folder lookup must fail");
    assert!(page_matched.load(Ordering::SeqCst), "folder query ran");
    assert_eq!(err.code, ErrorCode::DeadlineExceeded);
    assert_eq!(err.reason, "search_too_long");

    // 2. Cancellation during name-only fallback (`index: None`).
    let name_off = Arc::new(AtomicBool::new(false));
    let name_matched = Arc::new(AtomicBool::new(false));
    let name_source = Source {
        database: DB.to_owned(),
        replica: Arc::new(PageCancellingReplica {
            inner: Arc::clone(&w.replica) as Arc<dyn Replica>,
            off: Arc::clone(&name_off),
            matched: Arc::clone(&name_matched),
            match_sql: "FROM kg_nodes",
        }),
        actor: "ana".to_owned(),
        client: "dev1".to_owned(),
    };
    let name_until = Until {
        at: Instant::now() + Duration::from_secs(60),
        off: name_off,
    };
    let err = search(&name_source, &input, None, Some(&name_until))
        .expect_err("cancellation during name-only fallback must fail");
    assert!(name_matched.load(Ordering::SeqCst), "name query ran");
    assert_eq!(err.code, ErrorCode::DeadlineExceeded);
    assert_eq!(err.reason, "search_too_long");

    // 3. Deep collection hierarchy: cancelling on the 2nd parent query during
    // `Reader::path` must execute ZERO additional SQL queries in both ranked
    // pagination and name-only fallback.
    let deep_dir = tempdir().expect("dir");
    let deep_replica = open(deep_dir.path());
    let mut ops = vec![node(
        ROOT,
        "Collection",
        "Harbour",
        json!({"okf:profile_version": 2}),
    )];
    let mut prev = ROOT;
    for depth in 1..=50u32 {
        let col = 10_000 + depth;
        ops.push(node(
            col,
            "Collection",
            &format!("Depth {depth}"),
            json!({}),
        ));
        ops.push(edge(20_000 + depth, "contains", prev, col, json!({})));
        prev = col;
    }
    let leaf = 30_001u32;
    ops.push(node(leaf, "Resource", "Deep Tide Chart", json!({})));
    ops.push(edge(40_001, "contains", prev, leaf, json!({})));
    deep_replica.mutate(ops).expect("seeded deep tree");

    struct DeepPathReplica {
        inner: Arc<dyn Replica>,
        off: Arc<AtomicBool>,
        parent_queries: Arc<AtomicUsize>,
        after_cancel: Arc<AtomicUsize>,
    }
    impl Replica for DeepPathReplica {
        fn mutate(&self, ops: Vec<keeper_ports::RowOp>) -> Result<String, ReplicaError> {
            self.inner.mutate(ops)
        }
        fn query(
            &self,
            sql: &str,
            params: &[Value],
        ) -> Result<Vec<Map<String, Value>>, ReplicaError> {
            if self.off.load(Ordering::SeqCst) {
                self.after_cancel.fetch_add(1, Ordering::SeqCst);
            }
            if sql.contains("AS child") && sql.contains("n.kind = 'Collection'") {
                let seen = self.parent_queries.fetch_add(1, Ordering::SeqCst) + 1;
                if seen == 2 {
                    self.off.store(true, Ordering::SeqCst);
                }
            }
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
        fn set_presence(&self, scope_key: &str, doc: Option<Value>) -> Result<(), ReplicaError> {
            self.inner.set_presence(scope_key, doc)
        }
        fn presence(&self, scope_key: &str) -> Result<Vec<keeper_ports::Peer>, ReplicaError> {
            self.inner.presence(scope_key)
        }
        fn commit_with_blobs(
            &self,
            blobs: Vec<keeper_ports::BlobBody>,
            ops: Vec<keeper_ports::RowOp>,
        ) -> Result<String, ReplicaError> {
            self.inner.commit_with_blobs(blobs, ops)
        }
        fn commit_with_blobs_superseding(
            &self,
            blobs: Vec<keeper_ports::BlobBody>,
            ops: Vec<keeper_ports::RowOp>,
            earlier: Vec<String>,
        ) -> Result<String, ReplicaError> {
            self.inner
                .commit_with_blobs_superseding(blobs, ops, earlier)
        }
        fn fetch_blob(&self, blob: &str) -> Result<Vec<u8>, ReplicaError> {
            self.inner.fetch_blob(blob)
        }
        fn cached_blob(&self, blob: &str) -> Result<Vec<u8>, ReplicaError> {
            self.inner.cached_blob(blob)
        }
        fn delivery(&self, commit_id: &str) -> Result<keeper_ports::Delivery, ReplicaError> {
            self.inner.delivery(commit_id)
        }
        fn row_writes(
            &self,
            table: &str,
            row_id: &str,
            field: Option<&str>,
        ) -> Result<keeper_ports::RowWrites, ReplicaError> {
            self.inner.row_writes(table, row_id, field)
        }
        fn row_unheard(&self, table: &str, row_id: &str) -> Result<Vec<String>, ReplicaError> {
            self.inner.row_unheard(table, row_id)
        }
        fn refused_commits(
            &self,
            table: &str,
        ) -> Result<Vec<keeper_ports::RefusedCommit>, ReplicaError> {
            self.inner.refused_commits(table)
        }
        fn granted(&self, table: &str, variable: &str) -> Result<Vec<String>, ReplicaError> {
            self.inner.granted(table, variable)
        }
        fn revoked_units(
            &self,
            base: &keeper_ports::WindowBase,
        ) -> Result<Vec<String>, ReplicaError> {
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
            ops: Vec<keeper_ports::RowOp>,
            earlier: Vec<String>,
        ) -> Result<String, ReplicaError> {
            self.inner.mutate_superseding(ops, earlier)
        }
        fn remote_query(
            &self,
            operation_id: &str,
            params: Value,
        ) -> Result<Vec<Map<String, Value>>, ReplicaError> {
            self.inner.remote_query(operation_id, params)
        }
        fn remote_command(
            &self,
            operation_id: &str,
            request_id: &str,
            params: Value,
        ) -> Result<keeper_ports::CommandResult, ReplicaError> {
            self.inner.remote_command(operation_id, request_id, params)
        }
        fn sync_now(&self) {
            self.inner.sync_now()
        }
        fn state(&self) -> ReplicaState {
            self.inner.state()
        }
        fn watch(&self) -> tokio::sync::watch::Receiver<ReplicaState> {
            self.inner.watch()
        }
        fn close(&self) {
            self.inner.close()
        }
        fn join(&self) -> bool {
            self.inner.join()
        }
    }

    let deep_index = Told {
        ranked: Mutex::new(Some(vec![hit(
            Some(leaf),
            None,
            1_000_000,
            "Deep Tide Chart",
        )])),
        asked: Mutex::default(),
    };
    for (label, idx) in [
        ("ranked", Some(&deep_index as &dyn SearchIndex)),
        ("name-only", None),
    ] {
        let off = Arc::new(AtomicBool::new(false));
        let parent_queries = Arc::new(AtomicUsize::new(0));
        let after_cancel = Arc::new(AtomicUsize::new(0));
        let deep_source = Source {
            database: DB.to_owned(),
            replica: Arc::new(DeepPathReplica {
                inner: Arc::clone(&deep_replica) as Arc<dyn Replica>,
                off: Arc::clone(&off),
                parent_queries: Arc::clone(&parent_queries),
                after_cancel: Arc::clone(&after_cancel),
            }),
            actor: "ana".to_owned(),
            client: "dev1".to_owned(),
        };
        let deep_until = Until {
            at: Instant::now() + Duration::from_secs(60),
            off,
        };
        let err = search(&deep_source, &input, idx, Some(&deep_until))
            .expect_err("deep path cancellation must fail");
        assert_eq!(err.code, ErrorCode::DeadlineExceeded, "{label}");
        assert_eq!(err.reason, "search_too_long", "{label}");
        assert_eq!(
            parent_queries.load(Ordering::SeqCst),
            2,
            "{label}: expected cancellation on 2nd parent query"
        );
        assert_eq!(
            after_cancel.load(Ordering::SeqCst),
            0,
            "{label}: must execute zero SQL queries after cancellation"
        );
    }
}

/// An index that is there and cannot be read.
struct Unread;

impl SearchIndex for Unread {
    fn rank(&self, _: &str, _: &str, _: &SearchQuestion) -> Option<SearchRanking> {
        None
    }

    fn problem(&self, _: &str, domain: &str) -> Option<String> {
        Some(format!("The search index of {domain} is damaged."))
    }
}

/// The names answer then, and the answer says why nothing else does; a query
/// that searches says it in place of a table. Without a problem the answer is
/// as it was before there was a word for one.
#[tokio::test]
async fn an_index_that_cannot_be_read_is_told_with_the_answer() {
    let w = World::new();
    let replica = || Arc::clone(&w.replica) as Arc<dyn Replica>;
    let d = dispatcher(replica(), Some(Arc::new(Unread)));
    let answer = ask(&d, json!({"text": "tide"})).await.expect("an answer");
    assert_eq!(shown(&answer), ["Tide table"]);
    let why = format!("The search index of {DB} is damaged.");
    assert_eq!(answer.index.problem.as_deref(), Some(why.as_str()));

    let none = ask(&dispatcher(replica(), None), json!({"text": "tide"})).await;
    let index = serde_json::to_value(none.expect("an answer").index).expect("json");
    assert_eq!(index.get("problem"), None);
    // As a keeper from before writes it.
    let before: GraphSearchIndexVm = serde_json::from_value(index).expect("read");
    assert_eq!(before.problem, None);
}

/// Cancelling a search through `Door::source()` during cold-cache schema
/// discovery or inside `Lesser`'s snapshot retry loop must execute ZERO
/// additional SQL statements in both ranked and name-only modes, return
/// `DeadlineExceeded / search_too_long`, and leave the door usable for a
/// subsequent non-cancelled search.
#[test]
fn search_cancels_inside_door_source_with_zero_extra_sql() {
    use keeper_private::{At, Door, Texts};

    struct OpenTexts;
    impl Texts for OpenTexts {
        fn here(&self, _: At<'_>, _: &str, _: u64) -> Option<Vec<u8>> {
            None
        }
        fn fetch(&self, _: At<'_>, _: &str, _: u64, _: u64) -> Option<Vec<u8>> {
            None
        }
    }

    #[derive(Clone, Copy, PartialEq, Eq)]
    enum Trigger {
        ColdSchema,
        RetryLoop,
    }

    struct InnerDoorReplica {
        inner: Arc<dyn Replica>,
        off: Arc<AtomicBool>,
        trigger: Trigger,
        cancel_on_trigger: bool,
        triggered: Arc<AtomicUsize>,
        schema_queries: Arc<AtomicUsize>,
        after_cancel: Arc<AtomicUsize>,
    }

    impl InnerDoorReplica {
        fn observe(&self, sql: &str, is_query_at: bool) -> bool {
            if self.off.load(Ordering::SeqCst) {
                self.after_cancel.fetch_add(1, Ordering::SeqCst);
            }
            if sql.contains("pragma_table_info") {
                self.schema_queries.fetch_add(1, Ordering::SeqCst);
            }
            let hit = match self.trigger {
                Trigger::ColdSchema => sql.contains("pragma_table_info"),
                Trigger::RetryLoop => {
                    is_query_at && !sql.contains("json_group_array") && sql.contains("kg_nodes")
                }
            };
            if hit && self.triggered.fetch_add(1, Ordering::SeqCst) == 0 {
                if self.cancel_on_trigger {
                    self.off.store(true, Ordering::SeqCst);
                }
                return true;
            }
            false
        }
    }

    impl Replica for InnerDoorReplica {
        fn mutate(&self, ops: Vec<RowOp>) -> Result<String, ReplicaError> {
            self.inner.mutate(ops)
        }
        fn query(
            &self,
            sql: &str,
            params: &[Value],
        ) -> Result<Vec<Map<String, Value>>, ReplicaError> {
            self.observe(sql, false);
            self.inner.query(sql, params)
        }
        fn query_at(
            &self,
            sql: &str,
            params: &[Value],
        ) -> Result<keeper_ports::RowsAt, ReplicaError> {
            let hit = self.observe(sql, true);
            let (rows, rev) = self.inner.query_at(sql, params)?;
            if hit && self.trigger == Trigger::RetryLoop {
                // Force revision mismatch so `Lesser::steady` would retry if not cancelled.
                return Ok((rows, Some("999999999".to_owned())));
            }
            Ok((rows, rev))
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
        fn set_presence(&self, scope_key: &str, doc: Option<Value>) -> Result<(), ReplicaError> {
            self.inner.set_presence(scope_key, doc)
        }
        fn presence(&self, scope_key: &str) -> Result<Vec<keeper_ports::Peer>, ReplicaError> {
            self.inner.presence(scope_key)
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
        fn delivery(&self, commit_id: &str) -> Result<keeper_ports::Delivery, ReplicaError> {
            self.inner.delivery(commit_id)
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
            self.inner.granted(table, variable)
        }
        fn revoked_units(
            &self,
            base: &keeper_ports::WindowBase,
        ) -> Result<Vec<String>, ReplicaError> {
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
            operation_id: &str,
            params: Value,
        ) -> Result<Vec<Map<String, Value>>, ReplicaError> {
            self.inner.remote_query(operation_id, params)
        }
        fn remote_command(
            &self,
            operation_id: &str,
            request_id: &str,
            params: Value,
        ) -> Result<keeper_ports::CommandResult, ReplicaError> {
            self.inner.remote_command(operation_id, request_id, params)
        }
        fn sync_now(&self) {
            self.inner.sync_now()
        }
        fn state(&self) -> ReplicaState {
            self.inner.state()
        }
        fn watch(&self) -> tokio::sync::watch::Receiver<ReplicaState> {
            self.inner.watch()
        }
        fn close(&self) {
            self.inner.close()
        }
        fn join(&self) -> bool {
            self.inner.join()
        }
    }

    let w = World::new();
    w.rank(vec![hit(Some(PILOT), None, 1_000_000, "Pilot station")]);
    let input: Search = serde_json::from_value(json!({
        "target": target(),
        "text": "pilot",
        "mode": "words"
    }))
    .expect("search input");

    // Control: without cancellation, the retry trigger hits the rewritten outer
    // query (not the initial snapshot) and drives a genuine second schema read.
    for (mode_label, idx) in [
        ("ranked", Some(&*w.told as &dyn SearchIndex)),
        ("name-only", None),
    ] {
        let off = Arc::new(AtomicBool::new(false));
        let triggered = Arc::new(AtomicUsize::new(0));
        let schema_queries = Arc::new(AtomicUsize::new(0));
        let after_cancel = Arc::new(AtomicUsize::new(0));
        let raw_source = Source {
            database: DB.to_owned(),
            replica: Arc::new(InnerDoorReplica {
                inner: Arc::clone(&w.replica) as Arc<dyn Replica>,
                off: Arc::clone(&off),
                trigger: Trigger::RetryLoop,
                cancel_on_trigger: false,
                triggered: Arc::clone(&triggered),
                schema_queries: Arc::clone(&schema_queries),
                after_cancel: Arc::clone(&after_cancel),
            }),
            actor: "ana".to_owned(),
            client: "dev1".to_owned(),
        };
        let door = Door::new(None, Arc::new(OpenTexts));
        let lesser = door.source(SERVER, &raw_source);
        let ok = search(&lesser, &input, idx, None).expect("retry control must succeed");
        assert_eq!(shown(&ok), ["Pilot station"], "{mode_label}");
        assert!(
            schema_queries.load(Ordering::SeqCst) >= 2,
            "{mode_label}: moving revision on outer query must trigger a second schema read"
        );
    }

    for trigger in [Trigger::ColdSchema, Trigger::RetryLoop] {
        for (mode_label, idx) in [
            ("ranked", Some(&*w.told as &dyn SearchIndex)),
            ("name-only", None),
        ] {
            let off = Arc::new(AtomicBool::new(false));
            let triggered = Arc::new(AtomicUsize::new(0));
            let schema_queries = Arc::new(AtomicUsize::new(0));
            let after_cancel = Arc::new(AtomicUsize::new(0));
            let raw_source = Source {
                database: DB.to_owned(),
                replica: Arc::new(InnerDoorReplica {
                    inner: Arc::clone(&w.replica) as Arc<dyn Replica>,
                    off: Arc::clone(&off),
                    trigger,
                    cancel_on_trigger: true,
                    triggered: Arc::clone(&triggered),
                    schema_queries: Arc::clone(&schema_queries),
                    after_cancel: Arc::clone(&after_cancel),
                }),
                actor: "ana".to_owned(),
                client: "dev1".to_owned(),
            };
            let door = Door::new(None, Arc::new(OpenTexts));
            let lesser = door.source(SERVER, &raw_source);
            let until = Until {
                at: Instant::now() + Duration::from_secs(60),
                off: Arc::clone(&off),
            };
            let err = search(&lesser, &input, idx, Some(&until))
                .expect_err("cancelled Door::source search must fail");
            assert_eq!(err.code, ErrorCode::DeadlineExceeded, "{mode_label}");
            assert_eq!(err.reason, "search_too_long", "{mode_label}");
            assert_eq!(
                triggered.load(Ordering::SeqCst),
                1,
                "{mode_label}: expected trigger to fire once"
            );
            assert_eq!(
                schema_queries.load(Ordering::SeqCst),
                1,
                "{mode_label}: must not start a second schema discovery after cancel"
            );
            assert_eq!(
                after_cancel.load(Ordering::SeqCst),
                0,
                "{mode_label}: must execute ZERO SQL statements after cancellation inside Door::source()"
            );

            // Reset `off` and confirm the same `Door::source()` still serves a
            // subsequent non-cancelled search cleanly (no poisoned cache).
            off.store(false, Ordering::SeqCst);
            let ok = search(&lesser, &input, idx, None)
                .expect("follow-up non-cancelled search on same Door::source must succeed");
            assert_eq!(shown(&ok), ["Pilot station"], "{mode_label}");
        }
    }

    // Expired outer deadline with a live inner deadline must still map to
    // `DeadlineExceeded / search_too_long` (never `Unavailable / storage_unavailable`),
    // both when pre-expired and when the outer deadline trips mid-search.
    for (mode_label, idx) in [
        ("ranked", Some(&*w.told as &dyn SearchIndex)),
        ("name-only", None),
    ] {
        let door = Door::new(None, Arc::new(OpenTexts));
        let raw_source = Source {
            database: DB.to_owned(),
            replica: Arc::clone(&w.replica) as Arc<dyn Replica>,
            actor: "ana".to_owned(),
            client: "dev1".to_owned(),
        };
        let lesser = door.source(SERVER, &raw_source);
        let live_inner = Until {
            at: Instant::now() + Duration::from_secs(60),
            off: Arc::new(AtomicBool::new(false)),
        };
        let err =
            keeper_private::with_deadline(Instant::now(), Arc::new(AtomicBool::new(true)), || {
                search(&lesser, &input, idx, Some(&live_inner))
            })
            .expect_err("pre-expired outer deadline must fail search");
        assert_eq!(err.code, ErrorCode::DeadlineExceeded, "{mode_label} pre");
        assert_eq!(err.reason, "search_too_long", "{mode_label} pre");

        // Mid-flight outer cancellation during schema discovery while inner is live.
        let outer_off = Arc::new(AtomicBool::new(false));
        let triggered = Arc::new(AtomicUsize::new(0));
        let schema_queries = Arc::new(AtomicUsize::new(0));
        let after_cancel = Arc::new(AtomicUsize::new(0));
        let mid_raw = Source {
            database: DB.to_owned(),
            replica: Arc::new(InnerDoorReplica {
                inner: Arc::clone(&w.replica) as Arc<dyn Replica>,
                off: Arc::clone(&outer_off),
                trigger: Trigger::ColdSchema,
                cancel_on_trigger: true,
                triggered: Arc::clone(&triggered),
                schema_queries: Arc::clone(&schema_queries),
                after_cancel: Arc::clone(&after_cancel),
            }),
            actor: "ana".to_owned(),
            client: "dev1".to_owned(),
        };
        let mid_door = Door::new(None, Arc::new(OpenTexts));
        let mid_lesser = mid_door.source(SERVER, &mid_raw);
        let err = keeper_private::with_deadline(
            Instant::now() + Duration::from_secs(60),
            Arc::clone(&outer_off),
            || search(&mid_lesser, &input, idx, Some(&live_inner)),
        )
        .expect_err("mid-flight outer deadline must fail search");
        assert_eq!(err.code, ErrorCode::DeadlineExceeded, "{mode_label} mid");
        assert_eq!(err.reason, "search_too_long", "{mode_label} mid");
        assert_eq!(
            after_cancel.load(Ordering::SeqCst),
            0,
            "{mode_label} mid: zero extra SQL after outer cancellation"
        );
    }
}
