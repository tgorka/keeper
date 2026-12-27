//! A topic lists what carries its tag (graph-modules 8.1, D-58), and says of
//! each the module it lies in (8.2, D-63): `graph.find` and `graph.river` over a
//! real on-disk replica, through the real dispatcher.
//! The fixture is fictional: the domains `alpha` and `beta`, whose rows lie in
//! one replica, so nothing but the reads themselves keeps the two apart.

use std::sync::Arc;

use keeper_graph_api::{
    GraphFindVm, GraphLevelVm, GraphRiverFrameVm, GraphRiverNodeVm, GraphRiverStoneVm,
    GraphSearchVm, GraphViewNodeVm,
};
use keeper_ports::{Replica, ReplicaSpec, RowOp, Source};
use keeper_replica::SyncularReplica;
use keeper_runtime::LocalDispatcher;
use serde_json::{json, Value};
use tempfile::{tempdir, TempDir};

use crate::module::{DomainBinding, GraphConfig, GraphModule};
use crate::river_tests::{id, Seed, SERVER};

const ALPHA: &str = "alpha";
const BETA: &str = "beta";

const ROOT: u32 = 1;
const WIKI: u32 = 2;
const PRODUCT: u32 = 3;
const DATA: u32 = 4;
const BENCHMARKS: u32 = 5;
const FILES: u32 = 6;
/// The pages, all in `Files`.
const VISION: u32 = 10;
const PLAN: u32 = 11;
const NUMBERS: u32 = 12;
const CATALOGUE: u32 = 13;
const PLAIN: u32 = 14;

/// The view of a stone that lists its entries alone, newest first.
fn by_date() -> Value {
    json!({"keeper": {"view": {"mode": "records", "rows": 8, "sort": "date"}}})
}

/// A page of `Files`, dated the `day`th.
fn page(s: &mut Seed, n: u32, title: &str, day: u32) {
    let props = json!({"okf:extra": {"date": format!("2026-12-{day:02}")}});
    s.member(FILES, n, "Resource", title, props, Some("m"));
}

/// The topic `product` in the wiki with two subtopics it contains, and in
/// another folder three pages that carry its tag or one below it, one that
/// carries `products`, and one that carries none.
fn drive() -> Seed {
    let mut s = Seed::new();
    let collection = |s: &mut Seed, owner, n, title: &str, props| {
        s.member(owner, n, "Collection", title, props, Some("m"));
    };
    s.node(
        ROOT,
        "Collection",
        "Drive",
        json!({"okf:profile_version": 3}),
    );
    collection(&mut s, ROOT, WIKI, "Wiki", json!({}));
    collection(&mut s, ROOT, FILES, "Files", json!({}));
    let topic = json!({"keeper:tag": "product", "okf:extra": by_date()});
    collection(&mut s, WIKI, PRODUCT, "Product", topic);
    let sub = |tag: &str| json!({"keeper:tag": tag, "okf:extra": by_date()});
    collection(&mut s, PRODUCT, DATA, "Data", sub("product/data"));
    let benchmarks = sub("product/benchmarks");
    collection(&mut s, PRODUCT, BENCHMARKS, "Benchmarks", benchmarks);
    page(&mut s, VISION, "Vision", 3);
    page(&mut s, PLAN, "Plan", 1);
    page(&mut s, NUMBERS, "Numbers", 2);
    page(&mut s, CATALOGUE, "Catalogue", 4);
    page(&mut s, PLAIN, "Plain", 5);
    s.tag(50, "product", &[PLAN]);
    s.tag(51, "product/benchmarks/vision", &[VISION]);
    s.tag(52, "product/data", &[NUMBERS]);
    s.tag(53, "products", &[CATALOGUE]);
    s
}

/// `seed`'s rows as `domain`'s.
fn of(domain: &str, seed: Seed) -> Vec<RowOp> {
    let mut ops = seed.ops;
    for op in &mut ops {
        if let RowOp::Upsert { values, .. } = op {
            values.insert("graph".into(), json!(domain));
        }
    }
    ops
}

struct World {
    _dir: TempDir,
    replica: Arc<SyncularReplica>,
    d: LocalDispatcher,
}

/// Both domains over one replica that holds `ops`.
fn world(ops: Vec<RowOp>) -> World {
    let dir = tempdir().expect("dir");
    let replica = SyncularReplica::open(ReplicaSpec {
        database: ALPHA.to_owned(),
        path: dir.path().join("graph.sqlite"),
        client_id: Some("dev1".to_owned()),
        link: None,
        units: Vec::new(),
        watch_presence: None,
    });
    let replica = Arc::new(replica.expect("opens"));
    replica.mutate(ops).expect("seeded");
    let binding = |database: &str| DomainBinding {
        server: SERVER.to_owned(),
        database: database.to_owned(),
        actor: "ana".to_owned(),
        client: "dev1".to_owned(),
        source: Ok(Source {
            database: database.to_owned(),
            replica: Arc::clone(&replica) as Arc<dyn Replica>,
            actor: "ana".to_owned(),
            client: "dev1".to_owned(),
        }),
    };
    let config = GraphConfig {
        state: dir.path().to_path_buf(),
        worker: None,
        macos_evidence: false,
        worker_sha256: None,
        ledger: None,
    };
    let module = GraphModule::new(config, vec![binding(ALPHA), binding(BETA)]);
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
        _dir: dir,
        replica,
        d,
    }
}

/// `alpha` alone: [`drive`] with `extra` rows beside it.
fn alpha(extra: impl FnOnce(&mut Seed)) -> World {
    let mut s = drive();
    extra(&mut s);
    world(of(ALPHA, s))
}

impl World {
    async fn ask<T: serde::de::DeserializeOwned>(
        &self,
        operation: &str,
        domain: &str,
        mut input: Value,
    ) -> T {
        input["target"] = json!({"server": SERVER, "domain": domain});
        let answer = self.d.call(operation, input).await.expect("an answer");
        serde_json::from_value(answer).expect("its shape")
    }

    async fn frame(&self, input: Value) -> GraphRiverFrameVm {
        self.ask("graph.river", ALPHA, input).await
    }

    async fn found(&self, input: Value) -> GraphFindVm {
        self.ask("graph.find", ALPHA, input).await
    }

    /// The titles found for one tag.
    async fn tagged(&self, tag: &str) -> Vec<String> {
        hits(&self.found(json!({"tags": [tag]})).await)
    }
}

/// The titles of a page's hits, in order.
fn hits(page: &GraphFindVm) -> Vec<String> {
    let hits = page.groups.iter().flat_map(|group| &group.hits);
    hits.map(|hit| hit.node.title.clone()).collect()
}

fn stone(frame: &GraphRiverFrameVm, n: u32) -> &GraphRiverStoneVm {
    let drawn = frame.stones.iter().find(|stone| stone.node.id == id(n));
    drawn.unwrap_or_else(|| panic!("stone {n} drawn"))
}

/// The titles of stone `n`'s rows, in order.
fn rows(frame: &GraphRiverFrameVm, n: u32) -> Vec<&str> {
    let rows = stone(frame, n).rows.iter();
    rows.map(|row| row.node.title.as_str()).collect()
}

/// The titles of the current stone's children on this page, in order.
fn children(frame: &GraphRiverFrameVm) -> Vec<&str> {
    let of = |child: &String| frame.stones.iter().find(|stone| &stone.node.id == child);
    let stones = frame.banks[0].stones.iter().filter_map(of);
    stones.map(|stone| stone.node.title.as_str()).collect()
}

/// What stone `n` counts: its collections, its entries, those not shown and
/// those below the frame's priority.
fn counted(frame: &GraphRiverFrameVm, n: u32) -> (u32, u32, u32, u32) {
    let s = stone(frame, n);
    (s.collections, s.entries, s.hidden_nodes, s.below_priority)
}

// ── E08-REQ-01 ─────────────────────────────────────────────────────────

/// A tag finds what carries it and what carries one below it; a tag that only
/// begins like it is another. Every tag asked for must be there.
#[tokio::test(flavor = "current_thread")]
async fn a_tag_finds_what_lies_below_it() {
    let w = alpha(|_| {});
    assert_eq!(w.tagged("product").await, ["Numbers", "Plan", "Vision"]);
    assert_eq!(w.tagged("#Product / Benchmarks").await, ["Vision"]);
    assert_eq!(w.tagged("product/benchmarks/vision").await, ["Vision"]);
    assert_eq!(w.tagged("products").await, ["Catalogue"]);
    assert!(w.tagged("prod").await.is_empty());
    assert!(w.tagged("benchmarks").await.is_empty());
    let both = w.found(json!({"tags": ["product", "product/data"]})).await;
    assert_eq!((hits(&both), both.count), (vec!["Numbers".to_owned()], 1));
    // The search filters by the same rule, here without an index.
    let input = json!({"text": "i", "tags": ["product/benchmarks"]});
    let search: GraphSearchVm = w.ask("graph.search", ALPHA, input).await;
    let nodes = search.hits.iter().filter_map(|hit| hit.placed.as_ref());
    let titles: Vec<&str> = nodes.map(|placed| placed.node.title.as_str()).collect();
    assert_eq!(titles, ["Vision"]);
}

/// `%`, `_` and `\` in a tag are those signs and stand for no others, in a
/// filter and in the tag a topic defines.
#[tokio::test(flavor = "current_thread")]
async fn a_sign_of_like_in_a_tag_is_itself() {
    let tags = ["a_b/x", "acb/x", "a%/x", "abc/x", "a\\b/x", "a\\\\b/x"];
    let w = alpha(|s| {
        for (i, tag) in (0u32..).zip(tags) {
            page(s, 20 + i, tag, 9);
            s.tag(60 + i, tag, &[20 + i]);
        }
        for (n, tag) in [(30, "a_b"), (31, "a%"), (32, "a\\b")] {
            let props = json!({"keeper:tag": tag});
            s.member(WIKI, n, "Collection", tag, props, Some("m"));
        }
    });
    for (topic, tag, one) in [
        (30, "a_b", "a_b/x"),
        (31, "a%", "a%/x"),
        (32, "a\\b", "a\\b/x"),
    ] {
        assert_eq!(w.tagged(tag).await, [one], "{tag}");
        let frame = w.frame(json!({"focus": id(topic)})).await;
        assert_eq!(rows(&frame, topic), [one], "{tag}");
        assert_eq!(counted(&frame, topic), (0, 1, 0, 0), "{tag}");
    }
}

// ── E08-REQ-02 ─────────────────────────────────────────────────────────

/// A topic with two subtopics and three tagged pages: two child stones, and
/// three rows in the stone's own sort. A subtopic lists its own.
#[tokio::test(flavor = "current_thread")]
async fn a_topic_lists_its_subtopics_and_what_carries_its_tag() {
    let w = alpha(|_| {});
    let frame = w.frame(json!({"focus": id(PRODUCT)})).await;
    assert_eq!(children(&frame), ["Benchmarks", "Data"]);
    assert_eq!(rows(&frame, PRODUCT), ["Vision", "Numbers", "Plan"]);
    assert_eq!(counted(&frame, PRODUCT), (2, 3, 0, 0));
    assert_eq!((frame.banks[0].total, frame.hidden_nodes), (2, 0));
    assert_eq!(rows(&frame, BENCHMARKS), ["Vision"]);
    assert_eq!(rows(&frame, DATA), ["Numbers"]);
    // The way there is the topic's own, and `Files` still holds the pages.
    let path: Vec<&str> = frame.path.iter().map(|node| node.title.as_str()).collect();
    assert_eq!(path, ["Drive", "Wiki", "Product"]);
    let files = w.frame(json!({"focus": id(FILES)})).await;
    assert_eq!(counted(&files, FILES), (0, 5, 3, 0));
    // Its whole list, page by page, is the same.
    let list = |after: &str| {
        json!({"collection": id(PRODUCT), "sort": "date", "limit": 2, "after": after,
               "kind": "Resource"})
    };
    let first = w.found(list("0")).await;
    assert_eq!(hits(&first), ["Vision", "Numbers"]);
    assert_eq!((first.count, first.next.as_deref()), (3, Some("2")));
    let last = w.found(list("2")).await;
    assert_eq!((hits(&last), last.next), (vec!["Plan".to_owned()], None));
    let all = w.found(json!({"collection": id(PRODUCT)})).await;
    assert_eq!(
        hits(&all),
        ["Vision", "Numbers", "Plan", "Benchmarks", "Data"]
    );
    // And so are the members beside its level: both by date, as saved on the
    // topic (D-54), and what has none last.
    let input = json!({"node": id(PRODUCT), "level": 0});
    let level: GraphLevelVm = w.ask("graph.level", ALPHA, input).await;
    let members: Vec<&str> = level.members.iter().map(|m| m.title.as_str()).collect();
    assert_eq!(members, ["Vision", "Numbers", "Plan", "Benchmarks", "Data"]);
    assert_eq!(level.count, 5);
}

/// What is not shown, what is below the frame's priority and the pages of a
/// bank count tagged members, collections too, as contained ones.
#[tokio::test(flavor = "current_thread")]
async fn tagged_members_are_counted_and_paged_as_contained_ones() {
    let w = alpha(|s| {
        let low = json!({"keeper:priority": 90});
        s.member(FILES, 20, "Resource", "Old plan", low.clone(), Some("m"));
        s.member(FILES, 21, "Collection", "Dataset", json!({}), Some("m"));
        s.member(FILES, 22, "Collection", "Old dataset", low, Some("m"));
        s.tag(60, "product/archive", &[20, 21, 22]);
        // A link that ends on a tagged stone.
        s.edge("okf:links_to", PLAIN, 21, json!({}));
    });
    let ask = |page: u32| json!({"focus": id(PRODUCT), "page": page, "page_size": 2, "rows_per_stone": 2});
    let first = w.frame(ask(0)).await;
    assert_eq!(children(&first), ["Benchmarks", "Data"]);
    // Four entries of which two are rows and one is low.
    assert_eq!(counted(&first, PRODUCT), (4, 4, 2, 1));
    let bank = &first.banks[0];
    assert_eq!(
        (bank.total, bank.hidden_nodes, bank.below_priority),
        (4, 2, 1)
    );
    assert_eq!(bank.hidden_edges, 1);
    let second = w.frame(ask(1)).await;
    assert_eq!(children(&second), ["Dataset"]);
    assert_eq!(second.banks[0].first, 2);
    let mut low = ask(0);
    low["min_priority"] = json!("low");
    low["rows_per_stone"] = json!(8);
    let low = w.frame(low).await;
    assert_eq!(children(&low), ["Old dataset", "Benchmarks"]);
    assert_eq!(
        rows(&low, PRODUCT),
        ["Old plan", "Vision", "Numbers", "Plan"]
    );
    assert_eq!(counted(&low, PRODUCT), (4, 4, 0, 0));
    let chart = json!({"focus": id(PRODUCT), "layout": "chart", "budget": 16});
    let chart = w.frame(chart).await;
    assert_eq!(children(&chart), ["Benchmarks", "Data", "Dataset"]);
}

/// A selected page of the topic stays its row and brings where it is linked
/// from, though another folder holds it.
#[tokio::test(flavor = "current_thread")]
async fn a_selected_tagged_page_is_a_row_of_its_topic() {
    let w = alpha(|s| {
        s.member(ROOT, 20, "Collection", "Talks", json!({}), Some("m"));
        s.member(20, 21, "Resource", "Talk", json!({}), Some("m"));
        s.edge("okf:links_to", 21, PLAN, json!({}));
    });
    let mut input = json!({"focus": id(PRODUCT), "selected": id(PLAN), "rows_per_stone": 1});
    let frame = w.frame(input.clone()).await;
    assert_eq!(rows(&frame, PRODUCT), ["Plan"]);
    assert!(stone(&frame, PRODUCT).rows[0].selected);
    assert_eq!(rows(&frame, 20), ["Talk"]);
    input["selected"] = json!(id(CATALOGUE));
    let other = w.frame(input).await;
    assert_eq!(rows(&other, PRODUCT), ["Vision"]);
}

/// Where a page of the topic is linked from another of it, that one is a row
/// of the topic too: no stone is drawn for the folder that holds them both.
#[tokio::test(flavor = "current_thread")]
async fn a_link_between_two_pages_of_a_topic_stays_on_its_stone() {
    let w = alpha(|s| s.edge("okf:links_to", VISION, PLAN, json!({})));
    let input = json!({"focus": id(PRODUCT), "selected": id(PLAN), "rows_per_stone": 2});
    let frame = w.frame(input).await;
    assert_eq!(rows(&frame, PRODUCT), ["Vision", "Plan"]);
    assert!(frame.stones.iter().all(|stone| stone.node.id != id(FILES)));
    let link = frame.edges.iter().find(|edge| edge.to == id(PLAN));
    assert_eq!(link.map(|edge| edge.from_stone.clone()), Some(id(PRODUCT)));
}

/// A chart that unfolds a subtopic draws what both topics hold once, and
/// neither counts it as hidden.
#[tokio::test(flavor = "current_thread")]
async fn what_two_topics_hold_is_drawn_once_and_hidden_in_neither() {
    let w = alpha(|s| {
        s.member(FILES, 20, "Collection", "Dataset", json!({}), Some("m"));
        s.tag(60, "product/data/raw", &[20]);
        s.edge("okf:links_to", PLAIN, 20, json!({}));
    });
    let input =
        json!({"focus": id(PRODUCT), "layout": "chart", "budget": 16, "unfold": [id(DATA)]});
    let frame = w.frame(input).await;
    let banks: Vec<_> = frame
        .banks
        .iter()
        .map(|b| (b.total, b.stones.len(), b.hidden_nodes, b.hidden_edges))
        .collect();
    assert_eq!(banks, [(3, 2, 0, 0), (1, 1, 0, 0)]);
    assert_eq!(frame.hidden_nodes, 0);
}

/// Under a topic, and under what it lies in, lies what carries its tag; each
/// hit is still shown where it is held. Topics that hold each other end.
#[tokio::test(flavor = "current_thread")]
async fn a_search_under_a_topic_finds_what_carries_its_tag() {
    let w = alpha(|s| {
        // `Wiki` carries a tag of a topic it holds.
        s.tag(60, "product/data", &[NUMBERS, WIKI]);
        s.member(FILES, 20, "Collection", "Dataset", json!({}), Some("m"));
        s.member(20, 21, "Resource", "Images", json!({}), Some("m"));
        s.tag(61, "product/data/raw", &[20]);
    });
    for under in [PRODUCT, WIKI, DATA] {
        let input = json!({"collection": id(under), "text": "i"});
        let page = w.found(input).await;
        let holders: Vec<(&str, Vec<&str>)> = page
            .groups
            .iter()
            .map(|group| {
                let path = group.path.iter().map(|node| node.title.as_str()).collect();
                (group.hits[0].node.title.as_str(), path)
            })
            .collect();
        let files = ["Drive", "Files"];
        let dataset = ["Drive", "Files", "Dataset"];
        assert!(
            holders.contains(&("Images", dataset.to_vec())),
            "{under} {holders:?}"
        );
        assert!(
            holders.contains(&("Vision", files.to_vec())),
            "{under} {holders:?}"
        );
        assert!(!hits(&page).contains(&"Plain".to_owned()));
    }
    let filtered = json!({"collection": id(PRODUCT), "text": "i", "tags": ["product/benchmarks"]});
    assert_eq!(hits(&w.found(filtered.clone()).await), ["Vision"]);
    let search: GraphSearchVm = w.ask("graph.search", ALPHA, filtered).await;
    assert_eq!(search.count, 1);
}

// ── E08-REQ-03 ─────────────────────────────────────────────────────────

/// A page a topic contains and that carries its tag, and one below it too, is
/// one row and counted once, at the place its edge gives it.
#[tokio::test(flavor = "current_thread")]
async fn a_page_contained_and_tagged_is_there_once() {
    let w = alpha(|s| {
        s.edge("contains", PRODUCT, PLAN, json!({"order_key": "a"}));
        s.tag(60, "product/plans", &[PLAN]);
        s.tag(61, "product/benchmarks", &[DATA]);
    });
    let input = json!({"focus": id(PRODUCT), "sort": "order"});
    let frame = w.frame(input).await;
    assert_eq!(rows(&frame, PRODUCT), ["Plan", "Numbers", "Vision"]);
    assert_eq!(counted(&frame, PRODUCT), (2, 3, 0, 0));
    assert_eq!(children(&frame), ["Benchmarks", "Data"]);
    assert_eq!(frame.banks[0].total, 2);
    let page = w
        .found(json!({"collection": id(PRODUCT), "kind": "Resource"}))
        .await;
    // By date, as saved on the topic.
    assert_eq!(hits(&page), ["Vision", "Numbers", "Plan"]);
    assert_eq!(page.count, 3);
}

/// D-126 for a topic: where nobody chose a sort it defaults to `updated`
/// (priority first, then last updated DESC, then title ASC) over both contained
/// and tagged members; explicit `order` keeps contained members in the drive's
/// order with tagged members after by title.
#[tokio::test(flavor = "current_thread")]
async fn a_topic_defaults_to_updated_and_keeps_priority_first() {
    const TOPIC: u32 = 70;
    let drive = |contains: bool, number: Option<u8>| {
        alpha(move |s| {
            let topic = json!({"keeper:tag": "sea"});
            s.member(WIKI, TOPIC, "Collection", "Sea", topic, Some("z"));
            if contains {
                for (n, title, key) in [(71, "Wind", "a"), (72, "Tide", "b")] {
                    s.member(TOPIC, n, "Resource", title, json!({}), Some(key));
                }
            }
            for (n, title) in [(73, "Swell"), (74, "Beach")] {
                let props = match number {
                    Some(number) if n == 73 => json!({"keeper:priority": number}),
                    _ => json!({}),
                };
                s.member(FILES, n, "Resource", title, props, Some("m"));
            }
            s.tag(75, "sea/coast", &[73, 74]);
        })
    };
    for (contains, number, expected) in [
        (true, None, &["Beach", "Swell", "Tide", "Wind"][..]),
        (true, Some(99), &["Swell", "Beach", "Tide", "Wind"][..]),
        (false, None, &["Beach", "Swell"][..]),
    ] {
        let w = drive(contains, number);
        let ask = json!({"focus": id(TOPIC), "rows_per_stone": 8, "min_priority": "low"});
        let frame = w.frame(ask).await;
        assert_eq!(rows(&frame, TOPIC), expected);
        let view = frame.stones.iter().find(|s| s.node.id == id(TOPIC));
        let view = view.map(|s| (s.view.sort.as_str(), s.view.sort_chosen));
        assert_eq!(view, Some(("updated", false)));
        let list = w.found(json!({"collection": id(TOPIC)})).await;
        assert_eq!(hits(&list), expected);
        let input = json!({"node": id(TOPIC), "level": 0});
        let level: GraphLevelVm = w.ask("graph.level", ALPHA, input).await;
        let members: Vec<&str> = level.members.iter().map(|m| m.title.as_str()).collect();
        assert_eq!(members, expected);
    }
    // Explicit `order` still keeps contained members in drive order, then tagged by title.
    let w = drive(true, None);
    let ordered = w
        .frame(json!({"focus": id(TOPIC), "rows_per_stone": 8, "sort": "order"}))
        .await;
    assert_eq!(rows(&ordered, TOPIC), ["Wind", "Tide", "Beach", "Swell"]);
}

/// A topic is no member of its own, whether it carries its tag or contains
/// itself. Neither is what contains it, which is drawn as its parent.
#[tokio::test(flavor = "current_thread")]
async fn a_topic_and_its_parent_are_never_its_members() {
    let w = alpha(|s| {
        s.tag(60, "product/data", &[PRODUCT, WIKI]);
        s.edge("contains", PRODUCT, PRODUCT, json!({}));
    });
    let frame = w
        .frame(json!({"focus": id(PRODUCT), "mode": "names"}))
        .await;
    assert_eq!(counted(&frame, PRODUCT), (2, 3, 0, 0));
    assert_eq!(children(&frame), ["Benchmarks", "Data"]);
    assert_eq!((frame.banks[0].total, frame.hidden_nodes), (2, 0));
    let page = w.found(json!({"collection": id(PRODUCT)})).await;
    assert_eq!(page.count, 5);
    // `Data` lies in `Product`, and `Wiki` further up: that one it has.
    let data = w.frame(json!({"focus": id(DATA)})).await;
    assert_eq!(children(&data), ["Wiki"]);
    assert_eq!(counted(&data, DATA), (1, 1, 0, 0));
    assert_eq!((data.banks[0].total, data.hidden_nodes), (1, 0));
}

/// What is archived or merged away is no member, tagged or not.
#[tokio::test(flavor = "current_thread")]
async fn a_tagged_page_that_is_gone_is_no_member() {
    let w = alpha(|_| {});
    let mut gone = of(ALPHA, drive());
    gone.retain_mut(|op| {
        let RowOp::Upsert { table, values, .. } = op else {
            return false;
        };
        let of = |n| values["id"] == json!(id(n));
        let (archived, merged) = (of(VISION), of(PLAN));
        if archived {
            values.insert("lifecycle".into(), json!("archived"));
        } else if merged {
            values.insert("merged_into_id".into(), json!(id(NUMBERS)));
        }
        table == "kg_nodes" && (archived || merged)
    });
    w.replica.mutate(gone).expect("gone");
    let frame = w.frame(json!({"focus": id(PRODUCT)})).await;
    assert_eq!(rows(&frame, PRODUCT), ["Numbers"]);
    assert_eq!(counted(&frame, PRODUCT), (2, 1, 0, 0));
}

// ── E08-REQ-04 ─────────────────────────────────────────────────────────

/// A `keeper:tag` that is no tag, or has more than two levels, makes no topic:
/// the collection lists what it contains. So does one of another kind.
#[tokio::test(flavor = "current_thread")]
async fn a_bad_tag_leaves_an_ordinary_collection() {
    let bad = [
        json!(""),
        json!("a/b/c"),
        json!(7),
        json!("/"),
        json!("--"),
        json!(null),
        json!(["product"]),
    ];
    let w = alpha(|s| {
        page(s, 20, "Third level", 9);
        s.tag(60, "a/b/c", &[20]);
        for (i, tag) in (0u32..).zip(&bad) {
            let (n, props) = (30 + 2 * i, json!({"keeper:tag": tag}));
            s.member(WIKI, n, "Collection", "Bad", props, Some("m"));
            s.member(n, n + 1, "Resource", "Inside", json!({}), Some("m"));
        }
    });
    for (i, tag) in (0u32..).zip(&bad) {
        let n = 30 + 2 * i;
        let frame = w.frame(json!({"focus": id(n)})).await;
        assert_eq!(rows(&frame, n), ["Inside"], "{tag}");
        assert_eq!(counted(&frame, n), (0, 1, 0, 0), "{tag}");
        let page = w.found(json!({"collection": id(n)})).await;
        assert_eq!((hits(&page), page.count), (vec!["Inside".to_owned()], 1));
    }
}

/// A `keeper:tag` is read as every tag is.
#[tokio::test(flavor = "current_thread")]
async fn a_topics_tag_is_read_as_every_tag() {
    let w = alpha(|s| {
        let props = json!({"keeper:tag": " #Product/ Data/"});
        s.member(WIKI, 30, "Collection", "Data too", props, Some("m"));
    });
    let frame = w.frame(json!({"focus": id(30)})).await;
    assert_eq!(rows(&frame, 30), ["Numbers"]);
}

// ── E08-REQ-05, E08-REQ-06 ─────────────────────────────────────────────

/// `Files` and four more modules, one of them in another, and a folder of none;
/// in each of them one thing tagged `events/talks`, which `Talks` defines.
fn modules(s: &mut Seed) {
    let module = |s: &mut Seed, owner, n, title: &str, id: &str, number: u32| {
        let props = json!({"keeper:module": id, "keeper:priority": number});
        s.member(owner, n, "Collection", title, props, Some("m"));
    };
    module(s, ROOT, 30, "Archive", "files", 60);
    module(s, ROOT, 31, "Media", "media", 40);
    module(s, 31, 32, "Recordings", "recordings", 45);
    module(s, ROOT, 33, "Handbook", "wiki", 30);
    module(s, ROOT, 34, "To do", "tasks", 20);
    let folder = |s: &mut Seed, owner, n, title: &str, props| {
        s.member(owner, n, "Collection", title, props, Some("m"));
    };
    folder(s, 33, 35, "Guides", json!({}));
    folder(s, ROOT, 36, "Loose", json!({}));
    folder(s, 33, 37, "Talks", json!({"keeper:tag": "events/talks"}));
    let things = [(30, 40, "Plan"), (32, 41, "Talk"), (35, 42, "Guide")];
    let more = [(34, 43, "Book the hall"), (36, 44, "Names")];
    for (owner, n, title) in things.into_iter().chain(more) {
        s.member(owner, n, "Resource", title, json!({}), Some("m"));
    }
    s.tag(70, "events/talks", &[40, 41, 42, 43, 44]);
}

/// A row's module as its id, its title and its number.
fn lies_in(module: Option<&GraphRiverNodeVm>) -> Option<(&str, &str, Option<u8>)> {
    let node = module?;
    Some((node.module.as_deref()?, &node.title, node.priority_number))
}

/// A page, a file, a recording, a task and a thing of no module: each row of
/// the topic, and each hit of its list, says the nearest module above it.
#[tokio::test(flavor = "current_thread")]
async fn a_row_says_the_module_it_lies_in() {
    let w = alpha(modules);
    let frame = w.frame(json!({"focus": id(37), "rows_per_stone": 8})).await;
    let rows = stone(&frame, 37).rows.iter();
    let of_rows: Vec<_> = rows
        .map(|row| (row.node.title.as_str(), lies_in(row.module.as_ref())))
        .collect();
    let expected = [
        ("Book the hall", Some(("tasks", "To do", Some(20)))),
        ("Guide", Some(("wiki", "Handbook", Some(30)))),
        ("Names", None),
        ("Plan", Some(("files", "Archive", Some(60)))),
        ("Talk", Some(("recordings", "Recordings", Some(45)))),
    ];
    assert_eq!(of_rows, expected);
    let page = w.found(json!({"collection": id(37)})).await;
    let listed = page.groups.iter().flat_map(|group| &group.hits);
    let of_hits: Vec<_> = listed
        .map(|hit| (hit.node.title.as_str(), lies_in(hit.module.as_ref())))
        .collect();
    assert_eq!(of_hits, expected);
    // Every row of the map says it, and a module lies in the one above it.
    let media = w.frame(json!({"focus": id(31)})).await;
    let row = &stone(&media, 31).rows[0];
    let above = Some(("media", "Media", Some(40)));
    assert_eq!(row.node.title, "Recordings");
    assert_eq!(lies_in(row.module.as_ref()), above);
    // Only a topic's list needs it: any other answer of `graph.find` is as it was.
    let found = w.found(json!({"text": "Talk", "kind": "Resource"})).await;
    assert_eq!(hits(&found), ["Talk"]);
    assert_eq!(found.groups[0].hits[0].module, None);
}

/// What two folders hold lies in the nearer module, and in the first by title of
/// two as near. A `keeper:module` that is no module id is none. A loop ends.
#[tokio::test(flavor = "current_thread")]
async fn of_two_modules_above_the_nearer_is_the_one() {
    let w = alpha(|s| {
        modules(s);
        // `Guide` lies in `Guides`, in the wiki, and now in the archive itself.
        s.edge("contains", 30, 42, json!({}));
        // `Names` lies in two modules, as near.
        s.edge("contains", 34, 44, json!({}));
        s.edge("contains", 32, 44, json!({}));
        let bad = json!({"keeper:module": "No Module"});
        s.member(33, 50, "Collection", "Odd", bad, Some("m"));
        s.member(50, 51, "Resource", "Inside", json!({}), Some("m"));
        s.node(52, "Collection", "Ring", json!({}));
        s.member(52, 53, "Collection", "Round", json!({}), Some("m"));
        s.edge("contains", 53, 52, json!({}));
        s.member(53, 54, "Resource", "Lost", json!({}), Some("m"));
        s.tag(71, "events/talks/more", &[51, 54]);
    });
    let page = w.found(json!({"collection": id(37)})).await;
    let hits = page.groups.iter().flat_map(|group| &group.hits);
    let modules: Vec<_> = hits
        .map(|hit| {
            let module = hit.module.as_ref().and_then(|node| node.module.as_deref());
            (hit.node.title.as_str(), module)
        })
        .collect();
    assert_eq!(
        modules,
        [
            ("Book the hall", Some("tasks")),
            ("Guide", Some("files")),
            ("Inside", Some("wiki")),
            ("Lost", None),
            ("Names", Some("recordings")),
            ("Plan", Some("files")),
            ("Talk", Some("recordings")),
        ]
    );
}

/// A topic says its tag, wherever it is named: as a stone, on a path, as a row's
/// node and to the inspector. A bad tag is none.
#[tokio::test(flavor = "current_thread")]
async fn a_topic_says_the_tag_it_defines() {
    let w = alpha(|s| {
        for (n, tag) in [(30, " #Product/ Plans/"), (31, "a/b/c")] {
            let props = json!({"keeper:tag": tag});
            s.member(WIKI, n, "Collection", "Other", props, Some("m"));
        }
        let page = json!({"keeper:tag": "product"});
        s.member(WIKI, 32, "Resource", "Page", page, Some("m"));
    });
    let frame = w.frame(json!({"focus": id(DATA)})).await;
    let tags: Vec<_> = frame.path.iter().map(|node| node.tag.as_deref()).collect();
    assert_eq!(tags, [None, None, Some("product"), Some("product/data")]);
    let wiki = w.frame(json!({"focus": id(WIKI), "page_size": 5})).await;
    for (n, tag) in [
        (PRODUCT, Some("product")),
        (30, Some("product/plans")),
        (31, None),
    ] {
        assert_eq!(stone(&wiki, n).node.tag.as_deref(), tag, "{n}");
        let view: GraphViewNodeVm = w
            .ask("graph.view_node", ALPHA, json!({"node": id(n)}))
            .await;
        assert_eq!(view.node.tag.as_deref(), tag, "{n}");
    }
    let view: GraphViewNodeVm = w
        .ask("graph.view_node", ALPHA, json!({"node": id(32)}))
        .await;
    assert_eq!(view.node.tag, None);
}

/// A folder a topic only tags says so, as a stone and in the list: no edge joins
/// it to the topic, and the window draws none. One that is contained as well,
/// and a member of any other collection, is not.
#[tokio::test(flavor = "current_thread")]
async fn a_folder_that_is_only_tagged_says_so() {
    let w = alpha(|s| {
        s.member(FILES, 20, "Collection", "Dataset", json!({}), Some("m"));
        s.tag(60, "product/data", &[20, BENCHMARKS]);
    });
    let frame = w.frame(json!({"focus": id(PRODUCT)})).await;
    let children: Vec<_> = frame
        .stones
        .iter()
        .filter(|stone| stone.bank.is_some())
        .map(|stone| (stone.node.title.as_str(), stone.tagged))
        .collect();
    let expected = [("Benchmarks", false), ("Data", false), ("Dataset", true)];
    assert_eq!(children, expected);
    let joined: Vec<&str> = frame.edges.iter().map(|edge| edge.to.as_str()).collect();
    assert_eq!(joined.len(), 3, "{joined:?}");
    assert!(!joined.contains(&id(20).as_str()));
    let list = |page: GraphFindVm| -> Vec<(String, bool)> {
        let hits = page.groups.into_iter().flat_map(|group| group.hits);
        hits.map(|hit| (hit.node.title, hit.tagged)).collect()
    };
    let folders = json!({"collection": id(PRODUCT), "kind": "Collection"});
    let named = |(title, tagged): (&str, bool)| (title.to_owned(), tagged);
    assert_eq!(list(w.found(folders).await), expected.map(named));
    for input in [
        json!({"collection": id(FILES)}),
        json!({"collection": id(PRODUCT), "text": "Dataset"}),
        json!({"tags": ["product"]}),
    ] {
        assert!(list(w.found(input).await).iter().all(|(_, tagged)| !tagged));
    }
}

// ── INV-1 ──────────────────────────────────────────────────────────────

/// Two domains with one tag: each frame and each list has its own domain's
/// nodes alone.
#[tokio::test(flavor = "current_thread")]
async fn a_topic_holds_its_own_domains_nodes_alone() {
    let mut other = Seed::new();
    other.node(
        500,
        "Collection",
        "Other",
        json!({"okf:profile_version": 3}),
    );
    let topic = json!({"keeper:tag": "product", "okf:extra": by_date()});
    other.member(500, 501, "Collection", "Product", topic, Some("m"));
    other.member(500, 502, "Resource", "Theirs", json!({}), Some("m"));
    other.tag(550, "product/theirs", &[502]);
    let mut ops = of(ALPHA, drive());
    // The edges and the memberships of the two are numbered apart.
    let theirs = of(BETA, other).into_iter().map(|mut op| {
        if let RowOp::Upsert { table, values, .. } = &mut op {
            if matches!(table.as_str(), "kg_edges" | "kg_node_tags") {
                let id = values["id"]
                    .as_str()
                    .expect("an id")
                    .replace("01JF", "01JG");
                values.insert("id".into(), json!(id));
            }
        }
        op
    });
    ops.extend(theirs);
    let w = world(ops);
    let ours = w.frame(json!({"focus": id(PRODUCT)})).await;
    assert_eq!(rows(&ours, PRODUCT), ["Vision", "Numbers", "Plan"]);
    assert_eq!(counted(&ours, PRODUCT), (2, 3, 0, 0));
    let theirs: GraphRiverFrameVm = w.ask("graph.river", BETA, json!({"focus": id(501)})).await;
    assert_eq!(rows(&theirs, 501), ["Theirs"]);
    assert_eq!(counted(&theirs, 501), (0, 1, 0, 0));
    assert!(theirs
        .stones
        .iter()
        .all(|stone| stone.node.link.contains("/beta/")));
    assert_eq!(w.tagged("product").await, ["Numbers", "Plan", "Vision"]);
    for input in [
        json!({"tags": ["product"]}),
        json!({"collection": id(501)}),
        json!({"collection": id(501), "text": "i"}),
    ] {
        let found: GraphFindVm = w.ask("graph.find", BETA, input.clone()).await;
        assert_eq!(hits(&found), ["Theirs"], "{input}");
    }
}

/// A topic's list is of rows too (graph-modules E09 S3, D-90): a variant that carries
/// the tag stands under its main file where that carries it as well, by whichever way
/// either is in the topic, and has a row where it does not.
#[tokio::test(flavor = "current_thread")]
async fn a_topic_lists_a_main_file_for_its_variants() {
    let tied = |also: u32| {
        alpha(|s| {
            page(s, 20, "Plan Acme", 6);
            s.tag(60, "product/x", &[20, also]);
            s.edge("keeper:variant_of", 20, PLAN, json!({}));
            s.edge("keeper:variant_of", 20, PLAIN, json!({}));
        })
    };
    let w = tied(VISION);
    let input = json!({"focus": id(PRODUCT), "rows_per_stone": 8});
    let frame = w.frame(input.clone()).await;
    assert_eq!(rows(&frame, PRODUCT), ["Vision", "Numbers", "Plan"]);
    assert_eq!(counted(&frame, PRODUCT), (2, 3, 0, 0));
    let list = w.found(json!({"collection": id(PRODUCT)})).await;
    assert_eq!(list.count, 5);
    assert!(!hits(&list).contains(&"Plan Acme".to_owned()));
    let plan = |page: &GraphFindVm| {
        let hits = page.groups.iter().flat_map(|group| &group.hits);
        let found = hits.clone().find(|hit| hit.node.id == id(PLAN)).cloned();
        found.and_then(|hit| hit.variants)
    };
    assert_eq!(plan(&list), Some(1));
    // By a tag it is found as itself.
    assert_eq!(w.tagged("product/x").await, ["Plan Acme", "Vision"]);

    let apart = alpha(|s| {
        page(s, 20, "Plain Acme", 6);
        s.tag(60, "product/x", &[20]);
        s.edge("keeper:variant_of", 20, PLAIN, json!({}));
    });
    let frame = apart.frame(input).await;
    assert_eq!(rows(&frame, PRODUCT)[0], "Plain Acme");
    let files = apart.found(json!({"collection": id(FILES)})).await;
    assert_eq!(files.count, 5, "beside its main file it is no row");
}
