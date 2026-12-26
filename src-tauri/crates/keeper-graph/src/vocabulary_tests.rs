//! `graph.vocabulary`'s tests (story 5.2 of the river's search, E05-REQ-13)
//! over a real on-disk replica seeded as a sync leaves it on a device. The
//! fixture is fictional and shaped like the drives' graphs: folders holding
//! documents, a concept two of them are about, links with a predicate, a
//! source, namespaced keys, dates in `okf:extra`, tags and files.

use std::sync::Arc;
use std::time::{Duration, Instant};

use keeper_graph_api::{
    GraphSearchIndexVm, GraphSearchReason, GraphSearchState, SearchIndex, SearchQuestion,
    SearchRanked, SearchRanking,
};
use keeper_ports::{Replica, RowOp};
use keeper_replica::SyncularReplica;
use keeper_runtime::LocalDispatcher;
use keeper_runtime_api::ErrorCode;
use serde::Serialize;
use tempfile::{tempdir, TempDir};

use super::*;
use crate::module::{DomainBinding, GraphConfig, GraphModule};
use crate::river_tests::{dispatcher, edge, id, node, open, target, upsert, Seed, DB};

// ── fixture ────────────────────────────────────────────────────────────

const HARBOUR: u32 = 1;
const NOTES: u32 = 2;
const TIDES: u32 = 10;
const PILOT: u32 = 11;
const JETTY: u32 = 12;
const TIDE: u32 = 20;
/// The tag ids start here, the memberships at ten times it.
const TAGS: u32 = 7_000;

/// `op` with its row's `field` set to `value`.
fn with(op: RowOp, field: &str, value: Value) -> RowOp {
    let RowOp::Upsert {
        table, mut values, ..
    } = op
    else {
        panic!("an upsert");
    };
    values.insert(field.to_owned(), value);
    RowOp::Upsert {
        table,
        values,
        base_version: None,
    }
}

/// Tag `n`, held by `nodes`.
fn tag(n: u32, text: &str, nodes: &[u32]) -> Vec<RowOp> {
    let mut ops = vec![upsert(
        "kg_tags",
        json!({"graph": DB, "id": id(TAGS + n), "text": text, "label": null, "revision": "1",
               "created_event_id": "e", "updated_event_id": "e",
               "author_actor": "server", "author_client": "server"}),
    )];
    ops.extend(nodes.iter().map(|node| {
        upsert(
            "kg_node_tags",
            json!({"graph": DB, "id": format!("{}/{}", id(TAGS + n), id(*node)),
                   "node_id": id(*node), "tag_id": id(TAGS + n), "created_event_id": "e",
                   "author_actor": "server", "author_client": "server"}),
        )
    }));
    ops
}

/// File `entry`, a `lifecycle` file called `name`, bound to `node`.
fn file(entry: u32, node: u32, name: &str, lifecycle: &str) -> [RowOp; 2] {
    [
        upsert(
            "files_entries",
            json!({
                "id": id(entry), "domain": DB, "drive_key": format!("{DB}/notes"),
                "parent_id": id(5001), "name": name, "name_fold": name.to_lowercase(),
                "kind": "file", "content_id": "c1", "size": 42, "media_type": null,
                "mtime_ms": 1, "mode": "normal", "revision": "1", "lifecycle": lifecycle,
                "created_event_id": "e", "updated_event_id": "e", "updated_seq": "1",
                "author_actor": "ana", "author_client": "dev1",
            }),
        ),
        upsert(
            "kg_file_refs",
            json!({"entry_id": id(entry), "graph": DB, "node_id": id(node),
                   "node_kind": "Resource"}),
        ),
    ]
}

/// The whole graph most tests read.
fn harbour() -> Vec<RowOp> {
    let mut s = Seed::new();
    let folder = "Collection";
    let document = "Resource";
    s.node(
        HARBOUR,
        folder,
        "Harbour",
        json!({"okf:profile_version": 2}),
    );
    s.node(
        NOTES,
        folder,
        "Notes",
        json!({"okf:importance": 90, "keeper:priority": 10}),
    );
    s.node(
        TIDES,
        document,
        "Tide table",
        json!({"okf:type": "note", "okf:status": "draft", "okf:importance": 10,
               "keeper:priority": 90,
               "okf:generated_at": "2026-12-18T10:30:00Z",
               "okf:extra": {"date": "2026-12-18", "mood": "calm"},
               "my:empty": null,
               "$locator": {"kind": "internal", "locator": "files:tgdrive/x"}}),
    );
    s.node(
        PILOT,
        document,
        "Pilot station",
        json!({"okf:type": "note", "okf:status": "stable", "okf:generated_at": "2026-12-01",
               "okf:extra": {"date": "2026-12-01"}}),
    );
    s.node(
        JETTY,
        document,
        "Jetty repairs",
        json!({"okf:type": "journal", "okf:status": "draft", "my:reviewed": true}),
    );
    s.node(TIDE, "Concept", "Tides", json!({"okf:type": "topic"}));
    s.edge("contains", HARBOUR, NOTES, json!({"order_key": "a0"}));
    s.edge("contains", NOTES, TIDES, json!({"order_key": "a0"}));
    s.edge("contains", NOTES, PILOT, json!({"order_key": "a1"}));
    s.edge("contains", NOTES, JETTY, json!({}));
    s.edge(
        "okf:links_to",
        TIDES,
        PILOT,
        json!({"okf:predicate": "see"}),
    );
    s.edge("okf:links_to", JETTY, TIDES, json!({}));
    s.edge("okf:links_to", TIDES, TIDE, json!({}));
    s.edge(
        "sources",
        JETTY,
        PILOT,
        json!({"okf:source_title": "Old chart"}),
    );
    s.edge("okf:about", TIDES, TIDE, json!({}));
    s.edge("okf:about", PILOT, TIDE, json!({}));
    let mut ops: Vec<RowOp> = s
        .ops
        .into_iter()
        .map(|op| match &op {
            RowOp::Upsert { values, .. } if values["id"] == json!(id(TIDES)) => {
                with(op, "description", json!("When the water turns."))
            }
            _ => op,
        })
        .collect();
    ops.extend(tag(0, "sea", &[TIDES, PILOT, TIDE]));
    ops.extend(tag(1, "work/harbour", &[TIDES]));
    // A tag nobody holds.
    ops.extend(tag(2, "unused", &[]));
    ops.extend(file(5_000, TIDES, "tides.MD", "live"));
    ops.extend(file(5_002, PILOT, "pilot.pdf", "live"));
    ops
}

struct World {
    replica: Arc<SyncularReplica>,
    source: Source,
    dir: TempDir,
}

impl World {
    fn of(ops: Vec<RowOp>) -> Self {
        let dir = tempdir().expect("dir");
        let replica = open(dir.path());
        let world = Self {
            source: Source {
                database: DB.to_owned(),
                replica: Arc::clone(&replica) as Arc<dyn Replica>,
                actor: "ana".to_owned(),
                client: "dev1".to_owned(),
            },
            replica,
            dir,
        };
        world.commit(ops);
        world
    }

    /// Commits `ops`, and waits until the replica has said so: its state is
    /// published just after the commit returns.
    fn commit(&self, ops: Vec<RowOp>) {
        let before = self.replica.state().rows;
        self.replica.mutate(ops).expect("committed");
        let started = Instant::now();
        while self.replica.state().rows == before {
            assert!(started.elapsed() < Duration::from_secs(10), "published");
            std::thread::yield_now();
        }
    }

    fn names(&self) -> GraphVocabularyVm {
        vocabulary(&self.source).expect("an answer")
    }
}

/// `list`'s items as rows of their values in the contract's order.
fn table(list: &[impl Serialize], columns: &[&str]) -> Value {
    list.iter()
        .map(|item| {
            let item = serde_json::to_value(item).expect("plain data");
            assert_eq!(item.as_object().map(Map::len), Some(columns.len()));
            columns
                .iter()
                .map(|column| item[column].clone())
                .collect::<Value>()
        })
        .collect()
}

fn named(list: &[GraphVocabularyNameVm]) -> Value {
    table(list, &["name", "label", "count"])
}

fn joins(answer: &GraphVocabularyVm) -> Value {
    table(&answer.joins, &["relation", "from", "to", "count"])
}

fn properties(answer: &GraphVocabularyVm) -> Value {
    table(
        &answer.properties,
        &[
            "key",
            "label",
            "value",
            "count",
            "kinds",
            "relations",
            "samples",
        ],
    )
}

fn tags(answer: &GraphVocabularyVm) -> Value {
    table(&answer.tags, &["text", "count"])
}

/// The property printed as `key`.
fn property<'a>(answer: &'a GraphVocabularyVm, key: &str) -> &'a GraphVocabularyPropertyVm {
    answer
        .properties
        .iter()
        .find(|property| property.key == key)
        .unwrap_or_else(|| panic!("{key}: {:?}", printed_keys(answer)))
}

fn printed_keys(answer: &GraphVocabularyVm) -> Vec<&str> {
    answer.properties.iter().map(|p| p.key.as_str()).collect()
}

// ── E05-REQ-13: the lists ──────────────────────────────────────────────

/// Every list whole: kinds, relations, joins, properties with their values,
/// tags; each most used first. `$locator`, a null and a tag nobody holds are
/// in none of them.
#[test]
fn every_list_is_exact_and_most_used_first() {
    let answer = World::of(harbour()).names();
    assert_eq!((answer.ok, answer.domain.as_str()), (true, DB));
    assert_eq!(
        named(&answer.kinds),
        json!([
            ["Resource", "file", 3],
            ["Collection", "folder", 2],
            ["Tag", "tag", 2],
            ["Concept", "concept", 1],
        ])
    );
    assert_eq!(
        named(&answer.relations),
        json!([
            ["HAS_TAG", "has tag", 4],
            ["contains", "contains", 4],
            ["links_to", "links to", 3],
            ["about", "about", 2],
            ["sources", "sources", 1],
        ])
    );
    assert_eq!(
        joins(&answer),
        json!([
            ["HAS_TAG", "Resource", "Tag", 3],
            ["contains", "Collection", "Resource", 3],
            ["about", "Resource", "Concept", 2],
            ["links_to", "Resource", "Resource", 2],
            ["HAS_TAG", "Concept", "Tag", 1],
            ["contains", "Collection", "Collection", 1],
            ["links_to", "Resource", "Concept", 1],
            ["sources", "Resource", "Resource", 1],
        ])
    );
    let all = ["Resource", "Collection", "Concept"];
    let files = ["Resource"];
    assert_eq!(
        properties(&answer),
        json!([
            ["title", "title", "text", 6, all, [], []],
            ["name", "name", "text", 6, all, [], []],
            ["path", "path", "text", 6, all, [], []],
            [
                "priority",
                "priority",
                "text",
                6,
                all,
                [],
                ["'normal'", "'high'", "'low'"]
            ],
            ["id", "id", "text", 6, all, [], []],
            [
                "kind",
                "kind",
                "text",
                6,
                all,
                [],
                ["'Resource'", "'Collection'", "'Concept'"]
            ],
            [
                "type",
                "type",
                "text",
                4,
                ["Resource", "Concept"],
                [],
                ["'note'", "'journal'", "'topic'"]
            ],
            ["tags", "tags", "list", 3, ["Resource", "Concept"], [], []],
            [
                "status",
                "status",
                "text",
                3,
                files,
                [],
                ["'draft'", "'stable'"]
            ],
            [
                "order_key",
                "order key",
                "text",
                3,
                [],
                ["contains"],
                ["'a0'", "'a1'"]
            ],
            [
                "extension",
                "extension",
                "text",
                2,
                files,
                [],
                ["'md'", "'pdf'"]
            ],
            ["date", "date", "date", 2, files, [], []],
            [
                "text",
                "text",
                "text",
                2,
                ["Tag"],
                [],
                ["'sea'", "'work/harbour'"]
            ],
            // Beside the band, which keeps the short name.
            [
                "`keeper:priority`",
                "priority",
                "number",
                2,
                ["Collection", "Resource"],
                [],
                ["10", "90"]
            ],
            [
                "extra",
                "extra",
                "map",
                2,
                files,
                [],
                ["{date: '2026-12-01'}", "{date: '2026-12-18', mood: 'calm'}"]
            ],
            [
                "generated_at",
                "generated at",
                "date",
                2,
                files,
                [],
                ["'2026-12-01'", "'2026-12-18T10:30:00Z'"]
            ],
            [
                "importance",
                "importance",
                "number",
                2,
                ["Collection", "Resource"],
                [],
                ["10", "90"]
            ],
            ["description", "description", "text", 1, files, [], []],
            ["reviewed", "reviewed", "boolean", 1, files, [], ["true"]],
            [
                "profile_version",
                "profile version",
                "number",
                1,
                ["Collection"],
                [],
                ["2"]
            ],
            [
                "predicate",
                "predicate",
                "text",
                1,
                [],
                ["links_to"],
                ["'see'"]
            ],
            [
                "source_title",
                "source title",
                "text",
                1,
                [],
                ["sources"],
                ["'Old chart'"]
            ],
        ])
    );
    assert_eq!(tags(&answer), json!([["sea", 3], ["work/harbour", 1]]));
    assert_eq!(answer.functions, functions());
}

/// Neither `Tag` nor `HAS_TAG` where no node holds a tag, and no field
/// nobody has.
#[test]
fn a_graph_without_tags_files_or_dates_lists_none() {
    let answer = World::of(vec![node(1, "Concept", "Tides", json!({}))]).names();
    assert_eq!(named(&answer.kinds), json!([["Concept", "concept", 1]]));
    assert_eq!(named(&answer.relations), json!([]));
    assert_eq!(joins(&answer), json!([]));
    assert_eq!(tags(&answer), json!([]));
    assert_eq!(
        printed_keys(&answer),
        ["title", "name", "path", "priority", "id", "kind"]
    );
}

/// A `keeper:` name (profile version 3) takes a short name, from the
/// profile or from a custom one, only where a row holds it.
#[test]
fn a_keeper_name_leaves_the_short_one_until_it_is_used() {
    let mut ops = harbour();
    ops.push(node(31, "Resource", "Hull", json!({"my:module": "a"})));
    ops.push(edge(201, "my:target", 31, TIDES, json!({})));
    let answer = World::of(ops.clone()).names();
    let keys = printed_keys(&answer);
    assert!(keys.contains(&"status"), "{keys:?}");
    assert!(keys.contains(&"module"), "{keys:?}");
    assert!(answer.relations.iter().any(|r| r.name == "target"));
    ops.push(node(
        30,
        "Resource",
        "Mend",
        json!({"keeper:status": "open"}),
    ));
    let answer = World::of(ops).names();
    let keys = printed_keys(&answer);
    assert!(keys.contains(&"`okf:status`"), "{keys:?}");
    assert!(keys.contains(&"`keeper:status`"), "{keys:?}");
    assert!(!keys.contains(&"status"), "{keys:?}");
}

/// A name another one ends as is whole and in backticks, both of them, in
/// any case. `okf:type` stays short: `type` is a field of relations alone.
#[test]
fn a_short_name_two_share_is_written_whole() {
    let mut ops = harbour();
    ops.push(node(30, "my:folder", "Shelf", json!({"my:Status": "new"})));
    ops.push(edge(
        200,
        "my:links_to",
        30,
        TIDES,
        json!({"okf:type": "x", "okf:importance": 1}),
    ));
    let answer = World::of(ops).names();
    let keys = printed_keys(&answer);
    assert!(keys.contains(&"`okf:status`"), "{keys:?}");
    assert!(keys.contains(&"`my:Status`"), "{keys:?}");
    assert!(!keys.contains(&"status"), "{keys:?}");
    // A key of nodes and of relations is two entries, and one name but for
    // `type`: a relation's own is read by it.
    let owners = |key: &str| -> Value {
        let entries = answer.properties.iter().filter(|p| p.key == key);
        entries.map(|p| json!([p.kinds, p.relations])).collect()
    };
    assert_eq!(owners("type"), json!([[["Resource", "Concept"], []]]));
    assert_eq!(owners("`okf:type`"), json!([[[], ["`my:links_to`"]]]));
    assert_eq!(
        owners("importance"),
        json!([[["Collection", "Resource"], []], [[], ["`my:links_to`"]]])
    );
    // `Folder` always means `Collection`.
    let kinds: Vec<&str> = answer.kinds.iter().map(|k| k.name.as_str()).collect();
    assert_eq!(
        kinds,
        ["Resource", "Collection", "Tag", "Concept", "`my:folder`"]
    );
    let relations: Vec<&str> = answer.relations.iter().map(|r| r.name.as_str()).collect();
    assert_eq!(
        relations,
        [
            "HAS_TAG",
            "contains",
            "`okf:links_to`",
            "about",
            "`my:links_to`",
            "sources"
        ]
    );
    let shelf = ["`my:links_to`", "`my:folder`", "Resource"];
    assert!(answer
        .joins
        .iter()
        .any(|j| [&j.relation, &j.from, &j.to] == shelf));
}

/// `title` and `date` are the node's own: a stored key that ends so is
/// whole. One spelt exactly so is the field, listed once.
#[test]
fn a_key_that_ends_as_a_field_is_written_whole() {
    let mut ops = harbour();
    ops.push(node(
        30,
        "Concept",
        "Buoy",
        json!({"okf:title": "A buoy", "my:date": "2026-01-02", "name": "hidden"}),
    ));
    let answer = World::of(ops).names();
    assert_eq!(property(&answer, "`okf:title`").samples, ["'A buoy'"]);
    assert_eq!(property(&answer, "`my:date`").value, "date");
    assert_eq!(property(&answer, "title").count, 7);
    assert_eq!(property(&answer, "date").count, 2);
    let name: Vec<u32> = answer
        .properties
        .iter()
        .filter(|p| p.key == "name")
        .map(|p| p.count)
        .collect();
    assert_eq!(name, [7]);
}

/// The profile's own names are known where nothing uses them: a name that
/// ends as one of them does is whole.
#[test]
fn a_name_that_ends_as_the_profiles_does_is_written_whole() {
    let mut s = Seed::new();
    s.node(1, "Concept", "Tides", json!({"my:status": "new"}));
    s.node(2, "Concept", "Moon", json!({"my:colour": "white"}));
    s.edge("my:about", 1, 2, json!({}));
    s.edge("my:turns", 2, 1, json!({"my:predicate": "x"}));
    let answer = World::of(s.ops).names();
    let relations: Vec<&str> = answer.relations.iter().map(|r| r.name.as_str()).collect();
    assert_eq!(relations, ["`my:about`", "turns"]);
    assert_eq!(
        printed_keys(&answer)[6..],
        ["colour", "`my:status`", "`my:predicate`"]
    );
}

/// Asks `graph.cypher` for one number, over the same rows.
async fn counted(d: &LocalDispatcher, query: &str) -> Result<u64, String> {
    let input = json!({"target": target(), "query": query});
    let answer = d.call("graph.cypher", input).await.expect("an answer");
    match answer["problem"]["message"].as_str() {
        Some(problem) => Err(problem.to_owned()),
        None => Ok(answer["rows"][0][0]["value"].as_u64().expect("a number")),
    }
}

/// Every kind, relation, join, property, value and tag listed, written into
/// a query as it is printed, finds as many things as the list says: the
/// names are the engine's own (E05-REQ-13).
async fn every_name_finds_what_it_counts(ops: Vec<RowOp>) {
    let w = World::of(ops);
    let state = tempdir().expect("dir");
    let d = dispatcher(state.path(), &w.replica);
    let names = w.names();
    let mut queries: Vec<(String, Option<u32>)> = Vec::new();
    for kind in &names.kinds {
        let query = format!("MATCH (n:{}) RETURN count(n)", kind.name);
        queries.push((query, Some(kind.count)));
    }
    for relation in &names.relations {
        let query = format!("MATCH ()-[r:{}]->() RETURN count(r)", relation.name);
        queries.push((query, Some(relation.count)));
    }
    for join in &names.joins {
        let query = format!(
            "MATCH (:{})-[r:{}]->(:{}) RETURN count(r)",
            join.from, join.relation, join.to
        );
        queries.push((query, Some(join.count)));
    }
    for property in &names.properties {
        let key = &property.key;
        // The kinds, or the relations, that have it: a key is known by them.
        let pattern = if property.relations.is_empty() {
            format!("MATCH (x:{})", property.kinds.join("|"))
        } else {
            format!("MATCH ()-[x:{}]->()", property.relations.join("|"))
        };
        // A node without tags has an empty list of them.
        let has = match key.as_str() {
            "tags" => "size(x.tags) > 0".to_owned(),
            _ => format!("x.{key} IS NOT NULL"),
        };
        let query = format!("{pattern} WHERE {has} RETURN count(x)");
        queries.push((query, Some(property.count)));
        for sample in &property.samples {
            queries.push((
                format!("{pattern} WHERE x.{key} = {sample} RETURN count(x)"),
                None,
            ));
        }
        if let (false, Some(sample)) = (property.kinds.is_empty(), property.samples.first()) {
            // Written into the pattern too.
            let kinds = property.kinds.join("|");
            let query = format!("MATCH (x:{kinds} {{{key}: {sample}}}) RETURN count(x)");
            queries.push((query, None));
        }
    }
    for tag in &names.tags {
        let text = keeper_cypher::text_literal(&tag.text);
        let query = format!("MATCH (:Tag {{text: {text}}})<-[:HAS_TAG]-(n) RETURN count(n)");
        queries.push((query, Some(tag.count)));
    }
    let mut wrong = Vec::new();
    for (query, count) in &queries {
        let found = counted(&d, query).await;
        let right = match (&found, count) {
            (Ok(found), Some(count)) => *found == u64::from(*count),
            (Ok(found), None) => *found > 0,
            (Err(_), _) => false,
        };
        if !right {
            wrong.push(format!("{query} -> {found:?}, listed {count:?}"));
        }
    }
    assert!(wrong.is_empty(), "{:#?}", wrong);
}

#[tokio::test(flavor = "current_thread")]
async fn every_name_of_the_harbour_is_found_by_a_query() {
    every_name_finds_what_it_counts(harbour()).await;
}

/// Names no one would choose and values no one would type, each a drive may
/// hold: words of the language, letters in two Unicode forms, two names that
/// end alike, a name that ends as a field does.
#[tokio::test(flavor = "current_thread")]
async fn every_odd_name_and_value_is_found_by_a_query() {
    let mut ops = harbour();
    let values = [
        json!("O'Brien"),
        json!("a\\b"),
        json!("a\\"),
        json!("two\nlines"),
        json!("tab\tq\"`"),
        json!("\u{1}\u{85}\u{2028}\u{feff}\u{1f600}"),
        json!("$x"),
        json!(1.5),
        json!(-3),
        json!(1e-7),
        json!(-0.5),
        json!(9_007_199_254_740_991_i64),
        json!(true),
        json!([]),
        json!({}),
        json!(["a", "b"]),
        json!(["a", null]),
        json!({"author": null}),
        json!({"a b": 1, "order": 2, "x`y": 3}),
        json!({"": 1}),
        json!({"null": 1}),
        json!([[1, -2.5e-9]]),
        json!(""),
        json!(" "),
        json!("//x"),
        json!("/*x"),
        json!("2026-12-18"),
        json!("2026-12-18T10:30:00Z"),
    ];
    for (n, value) in (1_000u32..).zip(values) {
        let key = format!("v{n}:k{n}");
        ops.push(node(n, "Concept", "Value", json!({key: value})));
    }
    let keys = [
        "my:order",
        "my:where",
        "my:null",
        "my:true",
        "my:count",
        "my:in",
        "my:a b",
        "my:a`b",
        "my:2nd",
        "my:Zażółć",
        "my:x:y",
        "my:x-y",
        "my:x.y",
        "my:order_key",
        "my:predicate",
        "okf:text",
        "my:Id",
        "my:EXTENSION",
        "my:'q'",
        "my:name",
        "my:keys",
        "my:_",
        "my:end:",
        "a::b",
        "my:\u{1f600}",
        "my: s",
        "my:s",
        "my:label",
        "my:generated_at",
        "my:status",
        "yr:colour",
        "zr:Colour",
        "a:b:c",
        "q:d:e",
        "d:e",
        "my:Caf\u{e9}",
        "yr:Cafe\u{301}",
        "yr:e\u{301}te\u{301}",
        "my:type",
        "okf:type",
    ];
    for (n, key) in (2_000u32..).zip(keys) {
        ops.push(node(n, &format!("k{key}"), "Name", json!({key: "v"})));
        let relation = format!("r{key}");
        ops.push(edge(3_000 + n, &relation, n, TIDES, json!({key: "w"})));
    }
    for (n, kind) in (2_100u32..).zip(["my:file", "my:collection", "my:tag", "my:folder"]) {
        ops.push(node(n, kind, "Kind", json!({})));
    }
    let more = json!({"okf:status": "e", "my:weight": 1});
    ops.push(edge(9_000, "my:has_tag", 2_100, TIDES, more));
    every_name_finds_what_it_counts(ops).await;
}

/// An archived, a merged and a `Vocabulary` node, an archived edge, and the
/// edges and tags on those nodes change nothing, though each brings a name
/// of its own.
#[test]
fn what_is_not_active_is_neither_counted_nor_listed() {
    let w = World::of(harbour());
    let before = w.names();
    let ghost = |n: u32, kind: &str| node(n, kind, "Ghost", json!({"my:secret": "x"}));
    let mut ops = vec![
        with(ghost(40, "my:archived"), "lifecycle", json!("archived")),
        with(ghost(41, "my:merged"), "merged_into_id", json!(id(TIDES))),
        node(
            42,
            "Vocabulary",
            "my:colour",
            json!({"$definition": {"defines": "my:colour"}, "my:secret": "x"}),
        ),
        with(
            edge(300, "my:haunts", TIDES, PILOT, json!({"my:since": 1})),
            "lifecycle",
            json!("archived"),
        ),
    ];
    for (i, n) in [40, 41, 42].into_iter().enumerate() {
        let i = u32::try_from(i).expect("few");
        ops.push(edge(310 + i, "my:haunts", n, TIDES, json!({"my:since": 1})));
        ops.push(edge(320 + i, "contains", NOTES, n, json!({"my:since": 1})));
        ops.extend(tag(10 + i, "gone", &[n]));
        ops.extend(file(5_100 + i, n, "ghost.exe", "live"));
    }
    ops.push(upsert(
        "kg_node_tags",
        json!({"graph": DB, "id": "held-by-a-ghost", "node_id": id(40), "tag_id": id(TAGS),
               "created_event_id": "e", "author_actor": "server", "author_client": "server"}),
    ));
    w.commit(ops);
    let mut after = w.names();
    assert_ne!(after.revision, before.revision);
    after.revision.clone_from(&before.revision);
    assert_eq!(after, before);
}

/// `extension` is `graph.find`'s: the first live file by entry id decides,
/// even one with no suffix; a deleted file, a hidden one, an odd suffix or
/// another domain's file has none.
#[test]
fn an_extension_is_the_first_live_files_suffix() {
    let mut ops = Vec::new();
    for n in 1..=8 {
        ops.push(node(n, "Resource", "Document", json!({})));
    }
    ops.extend(file(100, 1, "report.final.PDF", "live"));
    ops.extend(file(101, 1, "report.md", "live"));
    ops.extend(file(102, 2, "README", "live"));
    ops.extend(file(103, 2, "readme.md", "live"));
    ops.extend(file(104, 3, "gone.png", "deleted"));
    ops.extend(file(105, 3, "here.png", "live"));
    ops.extend(file(106, 4, ".hidden", "live"));
    ops.extend(file(107, 5, "report.bad suffix", "live"));
    ops.extend(file(108, 6, "report.abcdefghijklm", "live"));
    // A page of Keeperbook has two dots, and is no web page.
    ops.extend(file(110, 8, "Ridge.PAGE.html", "live"));
    let [elsewhere, bound] = file(109, 7, "report.txt", "live");
    ops.extend([with(elsewhere, "domain", json!("elsewhere")), bound]);
    let answer = World::of(ops).names();
    let extension = property(&answer, "extension");
    assert_eq!(extension.count, 3);
    assert_eq!(extension.samples, ["'page'", "'pdf'", "'png'"]);
}

/// Values are listed as a query writes them, most frequent first: escaped;
/// none cut, a long one left out; none of a key that holds prose or ids; at
/// most 12.
#[test]
fn values_are_listed_as_literals_or_not_at_all() {
    let mut ops = Vec::new();
    let longest = "x".repeat(58);
    for (i, value) in [
        json!("O'Brien"),
        json!("O'Brien"),
        json!("a\\b"),
        json!("two\nlines"),
        json!(longest),
        json!(format!("{longest}x")),
    ]
    .into_iter()
    .enumerate()
    {
        let n = u32::try_from(i).expect("few");
        ops.push(node(
            n + 1,
            "Concept",
            "Note",
            json!({
                "my:said": value,
                "my:hash": format!("{n:025}"),
                "my:short": format!("{n:024}"),
            }),
        ));
    }
    // 20 different sizes, the even ones twice; one long value held twice.
    for i in 0..30u32 {
        ops.push(node(
            100 + i,
            "Resource",
            "Document",
            json!({"my:size": if i < 20 { i } else { (i - 20) * 2 },
                   "my:kept": format!("a-long-enough-folder/{:04}", i / 2)}),
        ));
    }
    let answer = World::of(ops).names();
    assert_eq!(
        property(&answer, "said").samples,
        [
            "'O\\'Brien'".to_owned(),
            "'a\\\\b'".to_owned(),
            "'two\\nlines'".to_owned(),
            format!("'{longest}'"),
        ]
    );
    let said = property(&answer, "said");
    assert_eq!((said.count, said.value.as_str()), (6, "text"));
    assert!(property(&answer, "hash").samples.is_empty());
    assert_eq!(property(&answer, "short").samples.len(), 6);
    assert_eq!(
        property(&answer, "size").samples,
        ["0", "10", "12", "14", "16", "18", "2", "4", "6", "8", "1", "11"]
    );
    // Longer than 24 characters, but not all different.
    assert_eq!(property(&answer, "kept").samples.len(), 12);
}

/// The type is the one of most values, the first in the order on a tie; a
/// date only when every value is one.
#[test]
fn a_property_is_of_the_type_of_most_of_its_values() {
    let word = |values: Value| {
        let mut property = Property::default();
        for value in values.as_array().expect("values") {
            property.sample("Concept", value, 1);
        }
        property.word()
    };
    for (values, expected) in [
        (json!(["a", "b"]), "text"),
        (json!([1, 2.5]), "number"),
        (json!([true]), "boolean"),
        (json!([["a"]]), "list"),
        (json!([{"a": 1}]), "map"),
        (json!(["2026-12-18", "2026-12-18T10:30"]), "date"),
        (json!(["2026-12-18", "soon"]), "text"),
        (json!(["2026-12-18", 1]), "text"),
        (json!(["2026-12-18", 1, 2]), "number"),
        (json!([{"a": 1}, true, [1]]), "boolean"),
    ] {
        assert_eq!(word(values.clone()), expected, "{values}");
    }
}

/// A date that is a number in `okf:extra` is read as text, as the river
/// reads it: `2026` is no day, so `date` is text there.
#[test]
fn a_date_written_as_a_number_is_text() {
    let answer = World::of(vec![
        node(1, "Resource", "A", json!({"okf:extra": {"date": 2026}})),
        node(
            2,
            "Resource",
            "B",
            json!({"okf:extra": {"date": "2026-12-18"}}),
        ),
        node(
            3,
            "Resource",
            "C",
            json!({"okf:extra": {"date": ["2026-12-18"]}}),
        ),
    ])
    .names();
    let date = property(&answer, "date");
    assert_eq!((date.count, date.value.as_str()), (2, "text"));
}

/// At most 500 tags are listed, the most held first; all are counted.
#[test]
fn at_most_500_tags_are_listed() {
    let mut ops = vec![
        node(1, "Concept", "A", json!({})),
        node(2, "Concept", "B", json!({})),
    ];
    for n in 0..501 {
        let held: &[u32] = if n == 500 { &[1, 2] } else { &[1] };
        ops.extend(tag(n, &format!("tag{n:03}"), held));
    }
    let answer = World::of(ops).names();
    assert_eq!(answer.tags.len(), 500);
    assert_eq!(
        (answer.tags[0].text.as_str(), answer.tags[0].count),
        ("tag500", 2)
    );
    assert_eq!(property(&answer, "text").count, 501);
    assert_eq!(property(&answer, "tags").count, 2);
    assert_eq!(
        property(&answer, "text").samples[..2],
        ["'tag500'", "'tag000'"]
    );
}

// ── the last answer ────────────────────────────────────────────────────

/// The same revision is answered from the last count; a commit counts anew;
/// the same domain in another replica has its own answer; a closed
/// replica's is let go.
#[test]
fn the_last_answer_serves_until_the_rows_change() {
    let w = World::of(harbour());
    let first = answer(&w.source).expect("an answer");
    let again = answer(&w.source).expect("an answer");
    assert!(Arc::ptr_eq(&first, &again), "not counted again");
    assert_eq!(first.revision, w.replica.state().rows.to_string());

    w.commit(vec![node(30, "Concept", "Buoy", json!({}))]);
    let next = answer(&w.source).expect("an answer");
    assert_ne!(first.revision, next.revision);
    let concepts = |answer: &GraphVocabularyVm| {
        answer
            .kinds
            .iter()
            .find(|kind| kind.name == "Concept")
            .map(|kind| kind.count)
    };
    assert_eq!((concepts(&first), concepts(&next)), (Some(1), Some(2)));

    let other = World::of(vec![node(1, "Concept", "Elsewhere", json!({}))]);
    let elsewhere = answer(&other.source).expect("an answer");
    assert_eq!(concepts(&elsewhere), Some(1));
    assert!(Arc::ptr_eq(&next, &answer(&w.source).expect("an answer")));

    let gone = Arc::downgrade(&w.source.replica);
    let held = |replica: &Weak<dyn Replica>| {
        KEPT.lock()
            .expect("no reader panicked")
            .iter()
            .filter(|kept| kept.replica.ptr_eq(replica))
            .count()
    };
    assert_eq!(held(&gone), 1, "one entry, the last");
    drop(w);
    other.commit(vec![node(2, "Concept", "More", json!({}))]);
    answer(&other.source).expect("an answer");
    assert_eq!(held(&gone), 0);
    assert_eq!(held(&Arc::downgrade(&other.source.replica)), 1);
}

/// INV-18: a replica with neither the graph's rows nor its grant has no
/// answer, and the refusal is not kept once the rows arrive.
#[tokio::test(flavor = "current_thread")]
async fn a_graph_not_on_this_device_has_no_answer() {
    let w = World::of(vec![upsert(
        "settings_values",
        json!({"id": "s1", "owner_actor": "ana", "device": "dev1", "key": "k",
               "value": "v", "value_blob": null, "revision": 1,
               "updated_by_client": "dev1", "updated_at_ms": 1,
               "author_actor": "ana", "author_client": "dev1"}),
    )]);
    let state = tempdir().expect("dir");
    let d = dispatcher(state.path(), &w.replica);
    let ask = || d.call("graph.vocabulary", json!({"target": target()}));
    let error = ask().await.expect_err("no answer");
    assert_eq!(
        (error.code, error.reason.as_str()),
        (ErrorCode::Unavailable, "graph_unavailable")
    );
    w.commit(harbour());
    let answer = ask().await.expect("an answer");
    assert_eq!(answer, serde_json::to_value(w.names()).expect("plain data"));
}

/// Rows that cannot be read are said to be so, not to be elsewhere.
#[test]
fn a_replica_that_cannot_be_read_says_so() {
    let w = World::of(harbour());
    w.replica.close();
    assert!(w.replica.join(), "its file is let go");
    rusqlite::Connection::open(w.dir.path().join("graph.sqlite"))
        .and_then(|file| file.execute_batch("ALTER TABLE kg_nodes RENAME COLUMN graph TO damaged"))
        .expect("damaged");
    let error = vocabulary(&w.source).expect_err("no answer");
    assert_eq!(
        (error.code, error.reason.as_str()),
        (ErrorCode::Unavailable, "storage_unavailable")
    );
}

// ── the rules, one table each ──────────────────────────────────────────

#[test]
fn a_label_is_the_end_in_words() {
    for (name, expected) in [
        ("Collection", "folder"),
        ("Resource", "file"),
        ("my:Collection", "collection"),
        ("Concept", "concept"),
        ("HAS_TAG", "has tag"),
        ("guidance_scope", "guidance scope"),
        ("okf:links_to", "links to"),
        ("okf:generated_at", "generated at"),
        ("my:dueDate", "due date"),
        ("my:read-only", "read only"),
        ("my:Źródło_Danych", "źródło danych"),
        ("my:__x", "x"),
        ("my:_", "my:_"),
    ] {
        assert_eq!(label(name), expected, "{name}");
    }
}

#[test]
fn a_value_is_written_as_a_query_reads_it() {
    for (value, expected) in [
        (json!("draft"), r"'draft'"),
        (json!("O'Brien"), r"'O\'Brien'"),
        (json!(r"a\b"), r"'a\\b'"),
        (json!("a\nb\rc\td"), r"'a\nb\rc\td'"),
        (json!("a\u{1}b\u{7f}"), r"'a\u0001b\u007f'"),
        (json!("Łódź \"x\""), "'Łódź \"x\"'"),
        (json!(12), "12"),
        (json!(-0.5), "-0.5"),
        (json!(true), "true"),
        (json!(["a", "b'", 1]), r"['a', 'b\'', 1]"),
        (json!({"key": "v"}), "{key: 'v'}"),
        (
            json!({"okf:key": [1], "x`y": {}}),
            "{`okf:key`: [1], `x``y`: {}}",
        ),
        (json!([]), "[]"),
    ] {
        assert_eq!(literal(&value), expected, "{value}");
    }
}

#[test]
fn a_value_no_query_would_find_is_no_sample() {
    for value in [
        json!(null),
        json!(["a", null]),
        json!({"author": null}),
        json!({"a": [{"b": null}]}),
        json!({"": 1}),
    ] {
        assert!(!findable(&value), "{value}");
    }
    for value in [json!([]), json!({}), json!({"a": [1, "b", {"c": false}]})] {
        assert!(findable(&value), "{value}");
    }
}

#[test]
fn only_a_real_day_is_a_date() {
    for date in [
        "2026-12-18",
        "2024-02-29",
        "2000-02-29",
        "2026-12-18T10:30",
        "2026-12-18T10:30:59",
        "2026-12-18T10:30:59.123456",
        "2026-12-18T10:30Z",
        "2026-12-18T23:59:59Z",
        "2026-12-18T10:30:00+02:00",
        "2026-12-18T10:30:00.5-0330",
        "2026-12-18T10:30+02",
    ] {
        assert!(iso_date(date), "{date}");
    }
    for text in [
        "",
        "2026",
        "2026-12",
        "2026-13-01",
        "2026-00-10",
        "2026-12-00",
        "2026-04-31",
        "2026-02-29",
        "1900-02-29",
        "26-12-18",
        "2026-1-8",
        "2026-12-188",
        "2026-12-18 ",
        "2026-12-18T",
        "2026-12-18T10",
        "2026-12-18T24:00",
        "2026-12-18T10:60",
        "2026-12-18T10:30:60",
        "2026-12-18T10:30.5",
        "2026-12-18T10:30:00.",
        "2026-12-18T10:30:00+",
        "2026-12-18T10:30:00+2",
        "2026-12-18T10:30:00+24:00",
        "2026-12-18T10:30:00+02:00:00",
        "2026-12-18T10:30:00Zulu",
        "2026-12-18Tł0:30",
        "2026-12-18T10:30+łó",
        "18.12.2026",
        "+026-12-18",
    ] {
        assert!(!iso_date(text), "{text}");
    }
}

/// The engine's own list and what the graph adds, each name once, each with
/// what completion shows.
#[test]
fn the_languages_functions_are_all_there_once() {
    let functions = functions();
    let names: Vec<&str> = functions.iter().map(|f| f.name.as_str()).collect();
    let own = keeper_cypher::functions().map(|word| word.name);
    let all: Vec<&str> = own.chain(SEARCHES.iter().map(|s| s.name)).collect();
    assert_eq!(names, all);
    let once: HashSet<&str> = names.iter().copied().collect();
    assert_eq!(once.len(), names.len());
    for name in ["toLower", "collect", "db.labels", "search.meaning"] {
        assert!(once.contains(name), "{name}");
    }
    for function in &functions {
        let GraphVocabularyFunctionVm {
            name,
            signature,
            summary,
            class,
        } = function;
        assert!(signature.starts_with(&format!("{name}(")), "{signature}");
        assert!(
            summary.ends_with(['.', '…'])
                && !summary.contains('\n')
                && summary.chars().count() <= 100,
            "{summary}"
        );
        assert!(
            ["scalar", "aggregate", "list", "procedure"].contains(&class.as_str()),
            "{name}: {class}"
        );
        assert_eq!(
            class == "procedure",
            signature.contains(" YIELD "),
            "{name}"
        );
    }
}

// ── OKR-5 ──────────────────────────────────────────────────────────────

/// OKR-5: 2 000 nodes, 5 000 edges and 300 tags, through the dispatcher:
/// each of 5 asks after the rows changed within 150 ms, the first of a
/// replica among them, and the p95 of 21 asks when they did not within 5 ms,
/// in a release build.
#[tokio::test(flavor = "current_thread")]
async fn a_large_domain_is_counted_in_time() {
    let mut s = Seed::new();
    for i in 0..2_000u32 {
        let kind = if i % 5 == 0 { "Collection" } else { "Resource" };
        let written = ["note", "journal", "report"][i as usize % 3];
        let status = ["draft", "stable"][i as usize % 2];
        let mut properties = json!({
            "okf:type": written,
            "okf:status": status,
            "okf:importance": i % 101,
            "okf:generated_at": format!("2026-{:02}-{:02}T08:00:00Z", 1 + i % 12, 1 + i % 28),
            "okf:integrity": "trusted",
            "okf:source_content_id": {"entry_id": id(50_000 + i), "revision": "1"},
            "okf:extra": {"date": format!("2026-{:02}-{:02}", 1 + i % 12, 1 + i % 28),
                          "author": format!("Author {}", i % 40), "words": i},
            "$locator": {"kind": "internal", "management": "managed",
                         "locator": format!("files:{DB}/{}", id(50_000 + i))},
        });
        properties[format!("my:key{}", i % 60)] = json!(i % 7);
        s.node(1 + i, kind, &format!("Entry {i}"), properties);
    }
    for i in 0..5_000u32 {
        let (from, to) = (1 + i % 2_000, 1 + (i * 7 + 3) % 2_000);
        if i < 2_000 {
            let key = json!({"order_key": format!("a{i:04}")});
            s.edge("contains", 1 + (i / 5) * 5, 1 + i, key);
        } else {
            let relation = ["okf:links_to", "okf:about", "sources"][i as usize % 3];
            s.edge(relation, from, to, json!({"okf:predicate": "see"}));
        }
    }
    for n in 0..300u32 {
        let held: Vec<u32> = (0..10).map(|i| 1 + (n * 13 + i * 97) % 2_000).collect();
        s.ops.extend(tag(n, &format!("area/{n}"), &held));
    }
    for i in 0..1_600u32 {
        let name = format!("entry-{i}.{}", ["md", "pdf", "txt"][i as usize % 3]);
        s.ops.extend(file(50_000 + i, 1 + i, &name, "live"));
    }
    let w = World::of(s.ops);
    let state = tempdir().expect("dir");
    let d = dispatcher(state.path(), &w.replica);
    let ask = || async {
        let started = Instant::now();
        let answer = d
            .call("graph.vocabulary", json!({"target": target()}))
            .await
            .expect("an answer");
        (answer, started.elapsed())
    };
    let (first, time) = ask().await;
    let mut warm = Vec::new();
    for _ in 0..21 {
        let (again, time) = ask().await;
        assert_eq!(again, first);
        warm.push(time);
    }
    let mut cold = vec![time];
    for i in 0..4 {
        w.commit(vec![node(9_000, "Concept", &format!("N {i}"), json!({}))]);
        let (after, time) = ask().await;
        assert_ne!(after["revision"], first["revision"]);
        cold.push(time);
    }
    cold.sort_unstable();
    warm.sort_unstable();
    println!(
        "graph.vocabulary, 2 000 nodes, 5 000 edges, 300 tags: cold {cold:?}, warm {:?} to {:?}",
        warm[0], warm[20]
    );
    let (cold, warm) = (cold[4], warm[19]);
    println!("graph.vocabulary: cold at most {cold:?}, warm p95 {warm:?}");
    let counts = |list: &str| -> u64 {
        first[list]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|item| item["count"].as_u64())
            .sum()
    };
    assert_eq!(counts("kinds"), 2_000 + 300);
    assert_eq!(counts("relations"), 5_000 + counts("tags"));
    assert_eq!(first["tags"].as_array().map(Vec::len), Some(300));
    if !cfg!(debug_assertions) {
        assert!(cold <= Duration::from_millis(150), "cold {cold:?}");
        assert!(warm <= Duration::from_millis(5), "warm {warm:?}");
    }
}

// ── the guide ──────────────────────────────────────────────────────────

/// An index that finds every node of the harbour, whatever is asked.
struct Everything;

impl SearchIndex for Everything {
    fn rank(&self, _: &str, _: &str, _: &SearchQuestion) -> Option<SearchRanking> {
        let thing = |n: u32| SearchRanked {
            node: Some(id(n)),
            entry: None,
            score: 1000 - n,
            reasons: vec![GraphSearchReason::Meaning],
            title: Vec::new(),
            passage: Vec::new(),
            near: None,
        };
        Some(SearchRanking {
            ranked: [HARBOUR, NOTES, TIDES, PILOT, JETTY].map(thing).into(),
            index: GraphSearchIndexVm {
                words: GraphSearchState::Ready,
                meaning: GraphSearchState::Ready,
                indexed: 5,
                total: 5,
                problem: None,
            },
            late: false,
        })
    }
}

/// Every query `docs/search.md` shows runs, and finds something.
#[tokio::test(flavor = "current_thread")]
async fn every_query_of_the_guide_runs() {
    let w = World::of(harbour());
    let state = tempdir().expect("dir");
    let config = GraphConfig {
        state: state.path().to_owned(),
        worker: None,
        macos_evidence: false,
        worker_sha256: None,
        ledger: None,
    };
    let domain = DomainBinding {
        server: target()["server"].as_str().expect("a server").to_owned(),
        database: DB.to_owned(),
        actor: "ana".to_owned(),
        client: "dev1".to_owned(),
        source: Ok(w.source.clone()),
    };
    let module = GraphModule::searching(config, vec![domain], None, Some(Arc::new(Everything)));
    let info = keeper_runtime::AppInfo {
        version: "test".into(),
        build: "test".into(),
        snapshot_digest: String::new(),
        module_digests: std::collections::BTreeMap::new(),
        domains: Vec::new(),
        reserved_actions: Vec::new(),
    };
    let (_, d) = keeper_runtime::Runtime::build(info, vec![Arc::new(module)]).expect("starts");
    let guide = include_str!("../../../../docs/search.md");
    let queries: Vec<&str> = (guide.split("```cypher\n").skip(1))
        .filter_map(|rest| rest.split("```").next())
        .collect();
    assert!(queries.len() >= 9, "{}", queries.len());
    for query in queries {
        let input = json!({"target": target(), "query": query});
        let answer = d.call("graph.cypher", input).await.expect("an answer");
        assert_eq!(answer["problem"], json!(null), "{query}");
        // Which files are of the last thirty days, the day of the test says.
        let any = answer["rows"]
            .as_array()
            .is_some_and(|rows| !rows.is_empty());
        assert!(any || query.contains("duration("), "{query} finds nothing");
    }
}
