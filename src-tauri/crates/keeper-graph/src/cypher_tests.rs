//! `graph.cypher` over a real on-disk replica seeded as a sync leaves it,
//! through the real dispatcher (story 5.1 of the river's search). The
//! fixture is fictional: a harbour's folders, the documents that link to
//! each other, a concept, tags and files.

use std::time::{Duration, Instant};

use keeper_graph_api::{
    GraphFindVm, GraphRiverPriority, GraphSearchIndexVm, GraphSearchPartVm, GraphSearchReason,
    SearchRanking,
};
use keeper_ports::RowOp;
use keeper_replica::SyncularReplica;
use keeper_runtime::LocalDispatcher;
use keeper_runtime_api::{ErrorCode, OpError};
use tempfile::{tempdir, TempDir};

use super::answer::{DRAWN, IN_A_ROW};
use super::asked::{CHECKS, RUNS, TURN};
use super::*;
use crate::journey_tests::Recording;
use crate::module::{DomainBinding, GraphConfig, GraphModule};
use crate::river_tests::{dispatcher, edge, id, node, open, target, upsert, Seed, DB, SERVER};

// ── fixture ────────────────────────────────────────────────────────────

const HARBOUR: u32 = 1;
const NOTES: u32 = 2;
const ASIDE: u32 = 3;
const TIDES: u32 = 10;
const PILOT: u32 = 11;
const JETTY: u32 = 12;
const GONE: u32 = 13;
const TIDE: u32 = 20;
const WORD: u32 = 30;
/// The tag ids start here.
const TAGS: u32 = 7_000;

/// `op` with its row's `field` set to `value`.
fn with(op: RowOp, field: &str, value: Json) -> RowOp {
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

/// File `entry`, called `name`, bound to `node`.
fn file(entry: u32, node: u32, name: &str) -> [RowOp; 2] {
    [
        upsert(
            "files_entries",
            json!({
                "id": id(entry), "domain": DB, "drive_key": format!("{DB}/notes"),
                "parent_id": id(5001), "name": name, "name_fold": name.to_lowercase(),
                "kind": "file", "content_id": "c1", "size": 42, "media_type": null,
                "mtime_ms": 1, "mode": "normal", "revision": "1", "lifecycle": "live",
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

fn harbour() -> Vec<RowOp> {
    let mut s = Seed::new();
    let (folder, document) = ("Collection", "Resource");
    s.node(
        HARBOUR,
        folder,
        "Harbour",
        json!({"okf:profile_version": 2}),
    );
    s.node(NOTES, folder, "Notes", json!({"keeper:priority": 10}));
    s.node(ASIDE, folder, "Aside", json!({}));
    s.node(
        TIDES,
        document,
        "Tide table",
        json!({"okf:type": "note", "okf:status": "draft", "okf:importance": 10,
               "keeper:priority": 90,
               "okf:extra": {"date": "2026-12-18", "mood": "calm"},
               "path": "stored", "$locator": {"kind": "internal", "locator": "files:tgdrive/x"}}),
    );
    s.node(
        PILOT,
        document,
        "Pilot station",
        json!({"okf:type": "note", "okf:status": "stable"}),
    );
    s.node(
        JETTY,
        document,
        "Jetty repairs",
        json!({"okf:type": "journal", "my:reviewed": true}),
    );
    s.node(GONE, document, "Old chart", json!({"only:here": 1}));
    s.node(TIDE, "Concept", "Tides", json!({"okf:type": "topic"}));
    s.node(
        WORD,
        "Vocabulary",
        "okf:links_to",
        json!({"$definition": {}, "okf:plan": "x"}),
    );
    s.edge("contains", HARBOUR, NOTES, json!({"order_key": "a0"}));
    s.edge("contains", HARBOUR, ASIDE, json!({"order_key": "a1"}));
    s.edge("contains", NOTES, TIDES, json!({"order_key": "a0"}));
    s.edge("contains", NOTES, PILOT, json!({"order_key": "a1"}));
    // Held twice: `Aside` sorts first.
    s.edge("contains", NOTES, JETTY, json!({}));
    s.edge("contains", ASIDE, JETTY, json!({}));
    s.edge(
        "okf:links_to",
        TIDES,
        PILOT,
        json!({"okf:predicate": "see"}),
    );
    s.edge("okf:links_to", JETTY, TIDES, json!({}));
    s.edge("okf:links_to", PILOT, TIDES, json!({}));
    s.edge("okf:links_to", GONE, TIDES, json!({}));
    s.edge("okf:about", TIDES, TIDE, json!({}));
    s.edge("okf:about", WORD, TIDE, json!({}));
    s.edge("okf:links_to", WORD, TIDES, json!({}));
    let mut ops: Vec<RowOp> = (s.ops.into_iter())
        .map(|op| match &op {
            RowOp::Upsert { values, .. } if values["id"] == json!(id(GONE)) => {
                with(op, "lifecycle", json!("archived"))
            }
            RowOp::Upsert { values, .. } if values["id"] == json!(id(TIDES)) => {
                with(op, "description", json!("When the water turns."))
            }
            _ => op,
        })
        .collect();
    ops.extend(tag(0, "sea", &[TIDES, PILOT, GONE]));
    ops.extend(tag(1, "work/harbour", &[TIDES]));
    ops.extend(tag(2, "unused", &[]));
    ops.extend(file(5_000, TIDES, "tides.MD"));
    ops.extend(file(5_002, PILOT, "pilot.pdf"));
    ops
}

struct World {
    replica: Arc<SyncularReplica>,
    d: LocalDispatcher,
    _dir: TempDir,
}

impl World {
    fn of(ops: Vec<RowOp>) -> Self {
        let dir = tempdir().expect("dir");
        let replica = open(dir.path());
        let world = Self {
            d: dispatcher(dir.path(), &replica),
            replica,
            _dir: dir,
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

    fn source(&self) -> Source {
        Source {
            database: DB.to_owned(),
            replica: Arc::clone(&self.replica) as Arc<dyn Replica>,
            actor: "ana".to_owned(),
            client: "dev1".to_owned(),
        }
    }

    async fn call(&self, more: Json) -> Result<GraphCypherVm, OpError> {
        let mut input = json!({"target": target()});
        for (key, value) in more.as_object().expect("an object") {
            input[key] = value.clone();
        }
        let answer = self.d.call("graph.cypher", input).await?;
        Ok(serde_json::from_value(answer).expect("the answer's shape"))
    }

    async fn ask(&self, query: &str) -> GraphCypherVm {
        self.call(json!({"query": query})).await.expect("an answer")
    }

    /// The answer's cells as their JSON values.
    async fn rows(&self, query: &str) -> Json {
        let answer = self.ask(query).await;
        assert_eq!(answer.problem, None, "{query}");
        assert!(answer.ok);
        let row = |row: &Vec<GraphCypherCellVm>| row.iter().map(|c| c.value.clone()).collect();
        answer.rows.iter().map(row).collect::<Vec<Json>>().into()
    }
}

// ── tests ──────────────────────────────────────────────────────────────

/// A table: its columns, a cell of every sort, and each node drawn as the
/// river draws it (E05-REQ-09).
#[tokio::test(flavor = "current_thread")]
async fn a_query_answers_a_table_of_placed_nodes() {
    let w = World::of(harbour());
    let answer = w
        .ask(
            "MATCH p = (n:File {title: 'Tide table'})-[r:links_to]->(m) \
             RETURN n, r, p, n.importance AS i, n.flag IS NULL AS b, n.tags, n {.name} AS m, null AS x",
        )
        .await;
    // `flag` is no property here: a mistake, not a table.
    assert!(
        answer.columns.is_empty() && answer.rows.is_empty(),
        "{answer:?}"
    );
    assert_eq!(
        answer.problem.expect("a mistake").message,
        "No property of a node is called `flag` here."
    );

    let answer = w
        .ask(
            "MATCH p = (n:File {title: 'Tide table'})-[r:links_to]->(m) \
             RETURN n, r, p, n.importance AS i, n.date IS NULL AS b, n.tags, n {.name} AS m, null AS x",
        )
        .await;
    assert_eq!(answer.problem, None);
    assert_eq!(answer.domain, DB);
    assert_eq!(answer.revision, w.replica.state().rows.to_string());
    assert_eq!(
        answer.columns,
        ["n", "r", "p", "i", "b", "n.tags", "m", "x"]
    );
    assert!(!answer.truncated);
    let [row] = answer.rows.as_slice() else {
        panic!("one row: {answer:?}");
    };
    let kinds: Vec<GraphCypherCellKind> = row.iter().map(|cell| cell.kind).collect();
    assert_eq!(
        kinds,
        [
            GraphCypherCellKind::Node,
            GraphCypherCellKind::Relation,
            GraphCypherCellKind::Path,
            GraphCypherCellKind::Number,
            GraphCypherCellKind::Boolean,
            GraphCypherCellKind::List,
            GraphCypherCellKind::Map,
            GraphCypherCellKind::Null,
        ]
    );
    let texts: Vec<&str> = row.iter().map(|cell| cell.text.as_str()).collect();
    assert_eq!(
        texts,
        [
            "Tide table",
            "links to",
            "Tide table → Pilot station",
            "10",
            "false",
            "sea, work/harbour",
            "name: Tide table",
            ""
        ]
    );
    let link = &row[1].relations[0];
    assert_eq!(
        (link.relation.as_str(), &link.from, &link.to),
        ("okf:links_to", &id(TIDES), &id(PILOT))
    );
    assert_eq!(row[0].value, json!(id(TIDES)));
    assert_eq!(row[2].value, json!([id(TIDES), link.id, id(PILOT)]));
    assert_eq!(row[2].nodes.len(), 2);
    assert_eq!(row[2].relations, row[1].relations);

    let placed = &row[0].nodes[0];
    assert_eq!(placed.node.title, "Tide table");
    assert_eq!(placed.node.priority, GraphRiverPriority::Low);
    assert_eq!(placed.node.date.as_deref(), Some("2026-12-18"));
    // `graph.find` counts the link a definition makes, and so does this.
    assert_eq!(placed.incoming, 3);
    assert_eq!(placed.file_extension.as_deref(), Some("md"));
    assert_eq!(
        placed.collection.as_ref().map(|c| c.title.as_str()),
        Some("Notes")
    );
    let path: Vec<&str> = placed.path.iter().map(|n| n.title.as_str()).collect();
    assert_eq!(path, ["Harbour", "Notes"]);
}

/// Every node is placed as `graph.find` places it, whatever holds it.
#[tokio::test(flavor = "current_thread")]
async fn every_node_stands_where_the_search_finds_it() {
    let mut ops = harbour();
    let mut s = Seed::new();
    // Folders in a ring, one held by two, and one nothing holds.
    for (n, title) in [(40, "Ring a"), (41, "Ring b"), (42, "Deep"), (43, "Lone")] {
        s.node(n, "Collection", title, json!({}));
    }
    s.node(44, "Resource", "In the ring", json!({}));
    s.node(45, "Resource", "Deep down", json!({}));
    s.node(46, "Resource", "Alone", json!({}));
    for (from, to) in [
        (40, 41),
        (41, 40),
        (41, 44),
        (ASIDE, 42),
        (43, 42),
        (42, 45),
        (43, 46),
    ] {
        s.edge("contains", from, to, json!({}));
    }
    // The seeds number their edges from the same place.
    ops.extend(s.ops.into_iter().enumerate().map(|(i, op)| match &op {
        RowOp::Upsert { table, .. } if table == "kg_edges" => with(
            op,
            "id",
            json!(id(200_000 + u32::try_from(i).expect("few"))),
        ),
        _ => op,
    }));
    let w = World::of(ops);
    let found =
        (w.d.call("graph.find", json!({"target": target(), "limit": 100})))
            .await
            .expect("a page");
    let found: GraphFindVm = serde_json::from_value(found).expect("a page's shape");
    let mut expected: BTreeMap<String, GraphPlacedNodeVm> = BTreeMap::new();
    for group in found.groups {
        for hit in group
            .hits
            .into_iter()
            .filter(|hit| hit.node.kind != "Vocabulary")
        {
            let placed = GraphPlacedNodeVm {
                node: hit.node,
                incoming: hit.incoming,
                file_extension: hit.file_extension,
                collection: group.collection.clone(),
                path: group.path.clone(),
            };
            expected.insert(placed.node.id.clone(), placed);
        }
    }
    let answer = w.ask("MATCH (n) WHERE NOT n:Tag RETURN n").await;
    let placed: BTreeMap<String, GraphPlacedNodeVm> = (answer.rows.into_iter())
        .map(|mut row| row.remove(0).nodes.remove(0))
        .map(|placed| (placed.node.id.clone(), placed))
        .collect();
    assert_eq!(placed.len(), 14);
    for (id, placed) in &placed {
        assert_eq!(Some(placed), expected.get(id));
    }
    assert_eq!(
        w.rows("MATCH (n) WHERE n.title IN ['Deep down', 'Harbour', 'Tides', 'In the ring'] RETURN n.title, n.path ORDER BY n.title").await,
        json!([
            ["Deep down", "Aside/Deep/Deep down"],
            ["Harbour", "Harbour"],
            ["In the ring", "Ring a/Ring b/In the ring"],
            ["Tides", "Tides"]
        ])
    );
}

/// What a node has, by the coordinator's decisions and `graph.vocabulary`'s
/// counts: definitions and archived nodes are not there, a node without
/// tags has an empty list of them, a tag has its id and text.
#[tokio::test(flavor = "current_thread")]
async fn a_node_has_its_fields_its_properties_and_what_the_river_shows() {
    let w = World::of(harbour());
    for (query, expected) in [
        ("MATCH (n) RETURN labels(n)[0] AS k, count(*) AS c ORDER BY c DESC, k",
         json!([["Collection", 3], ["Resource", 3], ["Tag", 2], ["Concept", 1]])),
        ("MATCH (n:Vocabulary) RETURN n", json!([])),
        ("CALL db.labels() YIELD label RETURN label ORDER BY label",
         json!([["Collection"], ["Concept"], ["Resource"], ["Tag"]])),
        ("MATCH ()-[r]->() RETURN type(r) AS t, count(*) AS c ORDER BY t",
         json!([["HAS_TAG", 3], ["contains", 6], ["okf:about", 1], ["okf:links_to", 3]])),
        ("MATCH (n) WHERE size(n.tags) > 0 RETURN n.title, n.tags ORDER BY n.title",
         json!([["Pilot station", ["sea"]], ["Tide table", ["sea", "work/harbour"]]])),
        ("MATCH (n:File) WHERE NOT 'sea' IN n.tags RETURN n.title, n.tags",
         json!([["Jetty repairs", []]])),
        ("MATCH (n:Folder) WHERE none(t IN n.tags WHERE t = 'sea') RETURN count(n) AS c", json!([[3]])),
        // A kind and a relation's type are read as a query writes them under
        // whatever name they go.
        ("MATCH (n)-[r]->() WITH n.kind AS k, type(r) AS t WHERE k = 'File' AND t = 'links_to' RETURN k, t, count(*) AS c",
         json!([["Resource", "okf:links_to", 3]])),
        ("MATCH (t:Tag)<-[:HAS_TAG]-(n) RETURN t.text, count(n) AS c ORDER BY c DESC",
         json!([["sea", 2], ["work/harbour", 1]])),
        ("MATCH (t:Tag {text: 'sea'}) RETURN properties(t) AS p",
         json!([[{"id": id(TAGS), "text": "sea"}]])),
        // A stored key spelt as a field, and one spelt as another sort's.
        ("MATCH (n {title: 'Tide table'}) RETURN n.path, n.type, n.kind, n.name",
         json!([["Notes/Tide table", "note", "Resource", "Tide table"]])),
        ("MATCH ()-[r:about]->() RETURN r.type AS t, id(r) = r.id AS i", json!([["okf:about", true]])),
        // The band is a word, the number the stored priority's; no importance
        // is either, and a name's own spelling finds it beside the field.
        ("MATCH (n:File|Folder) RETURN n.title, n.priority, n.`keeper:priority` ORDER BY n.`keeper:priority`, n.title LIMIT 3",
         json!([["Notes", "high", 10], ["Tide table", "low", 90], ["Aside", "normal", null]])),
        ("MATCH (n:File) WHERE n.priority = 'low' AND n.importance < 34 RETURN n.title", json!([["Tide table"]])),
        ("MATCH (n {priority: 'high'}) RETURN n.title", json!([["Notes"]])),
        ("MATCH (n {title: 'Tide table'}) RETURN n.priority, n.importance, n.date, n.extension, n.description, n.extra.mood",
         json!([["low", 10, "2026-12-18", "md", "When the water turns.", "calm"]])),
        ("MATCH (n {title: 'Jetty repairs'}) RETURN keys(n) AS k, n.lifecycle AS l, n.revision AS r",
         json!([[["id", "kind", "my:reviewed", "name", "okf:type", "path", "priority", "tags", "title"], "active", "1"]])),
        ("MATCH ()-[r {predicate: 'see'}]->() RETURN keys(r) AS k, r.predicate AS p", json!([[["okf:predicate"], "see"]])),
    ] {
        assert_eq!(w.rows(query).await, expected, "{query}");
    }
    // Reserved members are not readable, nor is a name only an archived node
    // has; a field of one sort is none of the other.
    for (query, word) in [
        ("MATCH (n) RETURN n.`$locator`", "`$locator`"),
        ("MATCH (n) RETURN n.here AS h", "here"),
        ("MATCH (n) RETURN n.from_id AS f", "from_id"),
        ("MATCH ()-[r]->() RETURN r.title AS t", "title"),
    ] {
        let problem = w.ask(query).await.problem.expect(query);
        let marked = &query[problem.start as usize..problem.end as usize];
        assert_eq!(marked, word, "{query}: {problem:?}");
    }
    // What the contract names is known although nothing here uses it.
    for query in [
        "MATCH (n:Guidance)-[:guidance_scope]->() RETURN n.generator",
        "MATCH ()-[r:sources]->(:Tag) RETURN r.source_title, r.order_key",
        "MATCH (n)-[:related_to]->() RETURN n.integrity",
    ] {
        assert_eq!(w.rows(query).await, json!([]), "{query}");
    }
}

/// The rule names are printed by (JS/AD-4; `graph.vocabulary`'s `written`):
/// short when no other known name of its sort is that word or ends so, a
/// relation's keys and a node's counted together; else whole; in backticks
/// when it is no plain ASCII word.
fn printed(name: &str, all: &[&str]) -> String {
    let end = |name: &str| match name.split_once(':') {
        Some((_, end)) if !end.is_empty() => end.to_owned(),
        _ => name.to_owned(),
    };
    let short = end(name);
    let taken = |other: &&&str| {
        **other != name
            && [end(other), (**other).to_owned()]
                .iter()
                .any(|o| o.to_lowercase() == short.to_lowercase())
    };
    let word = if all.iter().any(|other| taken(&other)) {
        name
    } else {
        &short
    };
    let plain = word.starts_with(|c: char| c.is_ascii_alphabetic() || c == '_')
        && word.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
    if plain {
        word.to_owned()
    } else {
        format!("`{}`", word.replace('`', "``"))
    }
}

#[tokio::test(flavor = "current_thread")]
async fn every_name_the_vocabulary_prints_is_read() {
    let keys = [
        "okf:type",
        "okf:status",
        "my:status",
        "my:title",
        "my:path",
        "my:order_key",
        "my:a b",
        "my:a`b",
        "my:Zażółć",
        "my:2nd",
        "my:x:y",
        "my:x-y",
        "my:x.y",
        "my:where",
        "my:null",
        "my:count",
        "my:end:",
        "a::b",
        "my:Predicate",
        "yr:Caf\u{e9}",
        "zr:Cafe\u{301}",
        "my:Case",
        "yr:case",
        "my:\u{1f600}",
        "my:generated_at",
        "okf:extra",
        "my:type",
    ];
    let mut ops = harbour();
    for (i, key) in (0u32..).zip(keys) {
        let kind = format!("kk:{}", key.split_once(':').expect("a namespace").1);
        ops.push(node(2000 + i, &kind, "K", json!({key: i})));
        ops.push(edge(
            3000 + i,
            &format!("rr:{key}"),
            2000 + i,
            TIDES,
            json!({key: i}),
        ));
    }
    let w = World::of(ops);
    let mut known: Vec<&str> = keys.to_vec();
    known.extend(
        NODE_FIELDS
            .iter()
            .chain(&EDGE_FIELDS)
            .chain(&TAG_FIELDS)
            .chain(&SHOWN),
    );
    let profile = Profile::pinned().expect("the profile").names;
    known.extend(
        profile
            .iter()
            .filter(|n| n.of == Of::Property)
            .map(|n| n.name.as_str()),
    );
    known.push("order_key");
    known.sort_unstable();
    known.dedup();
    let node_keys: Vec<&str> = known.iter().copied().filter(|key| *key != "type").collect();
    for (i, key) in keys.iter().enumerate() {
        let of_node = printed(key, &node_keys);
        let query = format!(
            "MATCH (n) WHERE n.{of_node} = {i} AND n.id = '{}' RETURN n.{of_node}",
            id(2000 + u32::try_from(i).expect("few"))
        );
        assert_eq!(w.rows(&query).await, json!([[i]]), "{query}");
        let of_edge = printed(key, &known);
        let query = format!(
            "MATCH ({{id: '{}'}})-[r]->() RETURN r.{of_edge}",
            id(2000 + u32::try_from(i).expect("few"))
        );
        assert_eq!(w.rows(&query).await, json!([[i]]), "{query}");
        // A relation's type and a kind, whole and in backticks.
        let whole = format!("rr:{key}").replace('`', "``");
        let query = format!("MATCH ()-[r:`{whole}`]->() RETURN count(r)");
        assert_eq!(w.rows(&query).await, json!([[1]]), "{query}");
    }
}

/// A mistake is an answer: the exact words in UTF-16 units, one sentence,
/// what was meant, and whether the query only goes on (E05-REQ-11). `check`
/// answers it, or nothing, and never a row.
#[tokio::test(flavor = "current_thread")]
async fn a_mistake_is_marked_and_a_check_returns_no_rows() {
    let w = World::of(harbour());
    let query = "MATCH (n {title: 'Żółć 😀'}) WHERE n.titel = 'x' RETURN n";
    for check in [false, true] {
        let answer = w
            .call(json!({"query": query, "check": check}))
            .await
            .expect("an answer");
        assert!(answer.ok && answer.columns.is_empty() && answer.rows.is_empty());
        let problem = answer.problem.expect("a mistake");
        let units: Vec<u16> = query.encode_utf16().collect();
        let marked = String::from_utf16_lossy(&units[problem.start as usize..problem.end as usize]);
        assert_eq!(marked, "titel");
        assert_eq!(
            problem.message,
            "No property of a node is called `titel` here; did you mean `title`?"
        );
        assert_eq!(problem.replacement.as_deref(), Some("title"));
        assert!(!problem.unfinished);
    }
    let right = w
        .call(json!({"query": "MATCH (n) RETURN n", "check": true}))
        .await
        .expect("an answer");
    assert_eq!(
        (right.problem, right.columns.len(), right.rows.len()),
        (None, 0, 0)
    );
    let begun = w
        .call(json!({"query": "MATCH (n", "check": true}))
        .await
        .expect("an answer");
    let begun = begun.problem.expect("unfinished");
    assert_eq!(
        (begun.start, begun.end, begun.unfinished, begun.replacement),
        (8, 8, true, None)
    );
}

/// Each clause that writes is refused by its word, and nothing is written.
#[tokio::test(flavor = "current_thread")]
async fn nothing_is_ever_written() {
    let w = World::of(harbour());
    let before = w.replica.state();
    for clause in [
        "CREATE (n:Folder)",
        "MERGE (n:Folder)",
        "SET n.title = 'x'",
        "DELETE n",
        "DETACH DELETE n",
        "REMOVE n.title",
        "DROP INDEX x",
        "LOAD CSV FROM 'x' AS x",
        "FOREACH (x IN [1] | SET n.x = 1)",
    ] {
        let problem = w
            .ask(&format!("MATCH (n) {clause}"))
            .await
            .problem
            .expect(clause);
        assert!(
            problem
                .message
                .starts_with("A query here only reads the graph:"),
            "{problem:?}"
        );
        assert_eq!(problem.start, 10, "{clause}");
    }
    assert_eq!(w.replica.state(), before);
}

#[tokio::test(flavor = "current_thread")]
async fn an_input_out_of_its_bounds_is_refused_at_its_member() {
    let w = World::of(harbour());
    for (more, pointer) in [
        (json!({"limit": 0}), "/limit"),
        (json!({"limit": 1001}), "/limit"),
        (json!({"params": "[1]"}), "/params"),
        (json!({"params": "{"}), "/params"),
        (
            json!({"params": json!({"x": "x".repeat(256 << 10)}).to_string()}),
            "/params",
        ),
    ] {
        let mut input = more;
        input["query"] = json!("RETURN 1 AS x");
        let error = w.call(input).await.expect_err(pointer);
        assert_eq!(error.code, ErrorCode::InvalidArgument);
        assert!(format!("{error:?}").contains(pointer), "{error:?}");
    }
    let answer = w
        .call(json!({"query": "MATCH (n:File) WHERE n.title IN $titles RETURN n.title ORDER BY n.title",
                     "params": json!({"titles": ["Tide table", "Jetty repairs", "x"]}).to_string(), "limit": 1}))
        .await
        .expect("an answer");
    assert_eq!(answer.rows[0][0].text, "Jetty repairs");
    assert!(answer.truncated);
}

/// The graph is drawn once and serves until the rows change (JS/AD-4).
#[tokio::test(flavor = "current_thread")]
async fn the_graph_is_drawn_again_only_when_the_rows_change() {
    let w = World::of(harbour());
    let source = w.source();
    let revision = |w: &World| w.replica.state().rows;
    let first = drawn(&source, revision(&w)).expect("a graph");
    let again = drawn(&source, revision(&w)).expect("a graph");
    assert!(Arc::ptr_eq(&first, &again));
    assert_eq!(
        w.rows("MATCH (n:Concept) RETURN count(n)").await,
        json!([[1]])
    );
    w.commit(vec![node(21, "Concept", "Currents", json!({"my:new": 1}))]);
    assert_eq!(
        w.rows("MATCH (n:Concept) WHERE n.new = 1 RETURN n.title")
            .await,
        json!([["Currents"]])
    );
    let next = drawn(&source, revision(&w)).expect("a graph");
    assert!(!Arc::ptr_eq(&first, &next));
    // Another replica of the same name is another graph.
    let other = World::of(vec![node(1, "Concept", "Only one", json!({}))]);
    assert_eq!(
        other.rows("MATCH (n) RETURN n.title").await,
        json!([["Only one"]])
    );
    assert_eq!(
        w.rows("MATCH (n:Concept) RETURN count(n)").await,
        json!([[2]])
    );
}

#[tokio::test(flavor = "current_thread")]
async fn a_graph_not_on_this_device_is_an_error() {
    let dir = tempdir().expect("dir");
    let replica = open(dir.path());
    let d = dispatcher(dir.path(), &replica);
    let input = json!({"target": target(), "query": "MATCH (n) RETURN n"});
    let error = d.call("graph.cypher", input).await.expect_err("not here");
    assert_eq!(error.detail, crate::ui::NOT_HERE);
}

/// A closed drive takes its graph with it, at the next question of any other.
#[tokio::test(flavor = "current_thread")]
async fn a_closed_drive_s_graph_is_let_go_of() {
    let (one, other) = (World::of(harbour()), World::of(harbour()));
    let of_one = {
        let source = one.source();
        Arc::downgrade(&drawn(&source, source.replica.state().rows).expect("a graph"))
    };
    assert_eq!(other.rows("RETURN 1 AS x").await, json!([[1]]));
    assert!(of_one.upgrade().is_some(), "its drive is open");
    drop(one);
    // Not a new graph, and not even a query that runs.
    let check = json!({"query": "RETURN 1 AS x", "check": true});
    other.call(check).await.expect("an answer");
    assert!(of_one.upgrade().is_none(), "its drive is closed");
}

/// `input` asked by a caller on the socket.
async fn by_an_agent(source: Source, input: Json) -> GraphCypherVm {
    let mut all = json!({"target": target()});
    for (key, value) in input.as_object().expect("an object") {
        all[key] = value.clone();
    }
    let input = serde_json::from_value(all).expect("an input");
    let answer = asked(source, input, None, false).await.expect("an answer");
    serde_json::from_value(answer).expect("the answer's shape")
}

/// So many queries run at once and no more, one of them the person's: agents
/// that fill the others are told so in good time, wait without a thread, and
/// never keep the person out. A check waits for none of them.
#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn agents_never_take_the_person_s_place() {
    let w = World::of(harbour());
    w.rows("RETURN 1 AS x").await;
    let mut agents = Vec::new();
    while let Some(place) = RUNS.enter(false, Duration::ZERO).await {
        agents.push(place);
    }
    assert_eq!(agents.len(), 2);

    let query = "MATCH (n {title: 'Żółć'}) RETURN n";
    let begun = tokio::time::Instant::now();
    let refused = by_an_agent(w.source(), json!({"query": query})).await;
    assert!(begun.elapsed() >= TURN && begun.elapsed() < 2 * TURN);
    let problem = refused.problem.expect("no turn");
    assert_eq!(
        problem.message,
        "Other queries are still running. Try again in a moment."
    );
    assert_eq!((problem.start, problem.end), (34, 34));
    assert!(!problem.unfinished && refused.rows.is_empty());
    assert_eq!(refused.revision, w.replica.state().rows.to_string());

    // A hundred more wait in line, and the person passes them every time.
    let waiting: Vec<_> = (0..100)
        .map(|_| tokio::spawn(by_an_agent(w.source(), json!({"query": query}))))
        .collect();
    tokio::task::yield_now().await;
    let begun = tokio::time::Instant::now();
    for _ in 0..20 {
        assert_eq!(w.rows("RETURN 1 AS x").await, json!([[1]]));
    }
    assert!(begun.elapsed() < TURN, "{:?}", begun.elapsed());
    waiting.iter().for_each(tokio::task::JoinHandle::abort);
    let checked = by_an_agent(w.source(), json!({"query": query, "check": true})).await;
    assert_eq!(checked.problem, None);

    // One that ends lets the next in.
    let next = tokio::spawn(by_an_agent(w.source(), json!({"query": "RETURN 1 AS x"})));
    tokio::task::yield_now().await;
    agents.pop();
    assert_eq!(next.await.expect("answered").problem, None);

    // Where nobody else is, the person has every place; and of those for
    // checks one is the person's too.
    drop(agents);
    for (places, most) in [(&RUNS, 3), (&CHECKS, 8)] {
        let mut persons = Vec::new();
        while let Some(place) = places.enter(true, Duration::ZERO).await {
            persons.push(place);
        }
        assert_eq!(persons.len(), most);
        persons.clear();
        while let Some(place) = places.enter(false, Duration::ZERO).await {
            persons.push(place);
        }
        assert_eq!(persons.len(), most - 1);
        assert!(places.enter(true, Duration::ZERO).await.is_some());
    }
}

/// What is logged on this thread while the guard lives.
#[derive(Clone, Default)]
struct Log(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for Log {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().expect("the log").extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Log {
    fn begin() -> (Self, tracing::subscriber::DefaultGuard) {
        let log = Self::default();
        let writes = log.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_ansi(false)
            .with_writer(move || writes.clone())
            .finish();
        (log, tracing::subscriber::set_default(subscriber))
    }

    /// The lines so far, taken.
    fn lines(&self) -> Vec<String> {
        let bytes = std::mem::take(&mut *self.0.lock().expect("the log"));
        let text = String::from_utf8(bytes).expect("text");
        text.lines().map(str::to_owned).collect()
    }
}

/// A query that took long says in the log where its time went, also when it got no answer, and one
/// that got no turn says so. None says what was asked for, and a quick one says nothing.
#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn a_slow_query_says_where_its_time_went() {
    let w = World::of(harbour());
    let (log, _guard) = Log::begin();
    let query = "MATCH (n {title: $title}) WHERE n.name <> 'Żółć' RETURN n";
    let input = json!({"target": target(), "query": query, "params": r#"{"title": "Tides"}"#});
    let input: Cypher = serde_json::from_value(input).expect("an input");
    let ask = |source: &Source, begun: Option<Instant>, input: &Cypher| {
        let begun = begun.expect("a time");
        let off = Arc::default();
        cypher(source, &Call { begun, off }, input, None)
    };
    let here = w.source();
    let long_ago = || Instant::now().checked_sub(Duration::from_millis(700));
    let quick = Instant::now().checked_add(Duration::from_secs(60));
    // The graph is read first, however long that takes here.
    ask(&here, quick, &input).expect("an answer");
    log.lines();

    ask(&here, quick, &input).expect("an answer");
    assert_eq!(log.lines(), [""; 0], "however busy this machine is");

    ask(&here, long_ago(), &input).expect("an answer");
    let slow = log.lines();
    let [line] = &slow[..] else {
        panic!("one line: {slow:?}");
    };
    let said = |name: &str| -> u64 {
        let (_, rest) = line.split_once(&format!("{name}=")).expect(name);
        let digits: String = rest.chars().take_while(char::is_ascii_digit).collect();
        digits.parse().expect(name)
    };
    assert!(said("waited_ms") >= 700, "{line}");
    assert!(
        said("graph_ms") < 60_000 && said("ran_ms") < 60_000,
        "{line}"
    );
    let named = format!("domain={DB} query=c8b3e2cb check=false");
    assert!(
        line.contains("a slow query") && line.contains(&named),
        "{line}"
    );

    // What a person has typed so far has not even that name.
    let mut typed = input.clone();
    typed.check = true;
    ask(&here, long_ago(), &typed).expect("an answer");
    let checked = log.lines();
    assert!(
        checked[0].contains("check=true") && !checked[0].contains("query="),
        "{checked:?}"
    );

    // Rows that are not there are no answer, and took their time all the same.
    let dir = tempdir().expect("dir");
    let nowhere = Source {
        replica: open(dir.path()),
        ..w.source()
    };
    ask(&nowhere, long_ago(), &input).expect_err("no rows");
    let unanswered = log.lines();
    let last = unanswered.last().expect("a line");
    assert!(
        last.contains("a slow query") && last.contains(&named),
        "{last}"
    );

    let mut agents = Vec::new();
    while let Some(place) = RUNS.enter(false, Duration::ZERO).await {
        agents.push(place);
    }
    let refused = asked(w.source(), input.clone(), None, false).await;
    refused.expect("an answer");
    let turned_away = log.lines();
    assert_eq!(turned_away.len(), 1, "{turned_away:?}");
    assert!(turned_away[0].contains("a query got no turn") && turned_away[0].contains(&named));

    for line in [slow, checked, unanswered, turned_away].concat() {
        for hidden in ["Tides", "Żółć", "MATCH", "title"] {
            assert!(!line.contains(hidden), "{line}");
        }
    }
}

/// A graph that is slow to read has a line of its own: a query of another domain that waited
/// behind it counts that time as well.
#[test]
fn a_graph_slowly_read_says_its_own_time() {
    let w = World::of(harbour());
    let slow = Recording::new(Arc::clone(&w.replica), LinkState::Connected);
    *slow.held_up.lock().expect("lock") = Some(Duration::from_millis(600));
    let source = Source {
        replica: Arc::new(slow),
        ..w.source()
    };
    let (log, _guard) = Log::begin();
    let input = json!({"target": target(), "query": "MATCH (n) RETURN count(n) AS x"});
    let input = serde_json::from_value(input).expect("an input");
    let (begun, off) = (Instant::now(), Arc::default());
    cypher(&source, &Call { begun, off }, &input, None).expect("an answer");
    let lines = log.lines();
    let said = format!("a graph slowly read into memory domain={DB} took_ms=");
    assert!(lines.len() == 2 && lines[0].contains(&said), "{lines:?}");
    assert!(
        lines[0].contains("read=true") && lines[1].contains("a slow query"),
        "{lines:?}"
    );
}

/// Graphless constant queries (such as `"RETURN 1"` used to read a domain's
/// revision) never load the domain's graph rows into memory.
#[test]
fn graphless_return_1_does_not_read_graph_into_memory() {
    let w = World::of(harbour());
    let rec = Recording::new(Arc::clone(&w.replica), LinkState::Connected);
    let source = Source {
        replica: Arc::new(rec),
        ..w.source()
    };
    let (log, _guard) = Log::begin();
    for check in [true, false] {
        let input = json!({"target": target(), "query": "RETURN 1 AS x", "check": check});
        let input = serde_json::from_value(input).expect("an input");
        let (begun, off) = (Instant::now(), Arc::default());
        let vm = cypher(&source, &Call { begun, off }, &input, None).expect("an answer");
        assert_eq!(vm.problem, None);
        if !check {
            assert_eq!(vm.rows.len(), 1);
        }
    }
    let lines = log.lines();
    assert!(
        !lines.iter().any(|l| l.contains("a graph slowly read")),
        "{lines:?}"
    );
}

/// `Drawn::read` computes `configures` from raw active edges before filtering
/// `to_id`, so a node configuring an archived or `Vocabulary` target still gets
/// `stands_for = Setting` (matching `place_sql!`).
#[tokio::test(flavor = "current_thread")]
async fn configures_edge_to_archived_or_vocabulary_target_still_marks_setting() {
    let mut ops = harbour();
    ops.push(edge(901, "keeper:configures", PILOT, GONE, json!({})));
    ops.push(edge(902, "keeper:configures", JETTY, WORD, json!({})));
    let w = World::of(ops);
    let answer = w
        .ask(&format!(
            "MATCH (n) WHERE n.id IN ['{}', '{}'] RETURN n ORDER BY n.title",
            id(JETTY),
            id(PILOT)
        ))
        .await;
    assert_eq!(answer.problem, None);
    assert_eq!(answer.rows.len(), 2);
    for row in &answer.rows {
        assert_eq!(
            row[0].nodes[0].node.stands_for,
            Some(keeper_graph_api::GraphStandsFor::Setting)
        );
    }
}

/// `graph_fingerprint` detects equal-count `kg_file_refs` repointing and
/// interior `kg_node_tags` replacement even when `count(*)`, `MIN(id)`,
/// `MAX(id)`, and `revision` stay unchanged.
#[tokio::test(flavor = "current_thread")]
async fn graph_fingerprint_catches_interior_tag_swap_and_file_ref_repoint() {
    let mut ops = harbour();
    // Anchor a high tag row so `MIN(id)` and `MAX(id)` stay fixed when swapping interior rows.
    ops.push(upsert(
        "kg_node_tags",
        json!({"graph": DB, "id": format!("{}/{}", id(TAGS + 2), id(TIDES)),
               "node_id": id(TIDES), "tag_id": id(TAGS + 2), "created_event_id": "e",
               "author_actor": "server", "author_client": "server"}),
    ));
    let w = World::of(ops);
    let source = w.source();

    // 1. Prime cache, then repoint an existing file ref to JETTY (count, entry_id,
    //    file revision, and file name all stay identical).
    let first = drawn(&source, w.replica.state().rows).expect("initial drawn");
    w.commit(vec![upsert(
        "kg_file_refs",
        json!({"entry_id": id(5_002), "graph": DB, "node_id": id(JETTY),
               "node_kind": "Resource"}),
    )]);
    let second = drawn(&source, w.replica.state().rows).expect("refreshed after file ref repoint");
    assert!(!Arc::ptr_eq(&first, &second));
    assert_eq!(second.places[second.files[&id(5_002)]].node.id, id(JETTY));

    // 2. Replace an interior `kg_node_tags` row with another interior row
    //    (same `count(*)`, same `MIN(id)`, same `MAX(id)`).
    w.commit(vec![
        RowOp::Delete {
            table: "kg_node_tags".to_owned(),
            row_id: format!("{}/{}", id(TAGS + 1), id(TIDES)),
            base_version: None,
        },
        upsert(
            "kg_node_tags",
            json!({"graph": DB, "id": format!("{}/{}", id(TAGS + 1), id(PILOT)),
                   "node_id": id(PILOT), "tag_id": id(TAGS + 1), "created_event_id": "e",
                   "author_actor": "server", "author_client": "server"}),
        ),
    ]);
    let third = drawn(&source, w.replica.state().rows).expect("refreshed after interior tag swap");
    assert!(!Arc::ptr_eq(&second, &third));
    let after_tags = w
        .rows(&format!("MATCH (n {{id: '{}'}}) RETURN n.tags", id(PILOT)))
        .await;
    assert_eq!(after_tags, json!([[["sea", "work/harbour"]]]));
}

/// `paths::folders_until` deduplicates repeated entry IDs so folder path
/// segments are never duplicated.
#[test]
fn paths_folders_until_deduplicates_repeated_entry_ids() {
    let mut ops = harbour();
    ops.push(upsert(
        "files_entries",
        json!({
            "id": id(50_000), "domain": DB, "drive_key": format!("{DB}/notes"),
            "parent_id": id(50_000), "name": "", "name_fold": "",
            "kind": "directory", "content_id": null, "size": 0, "media_type": null,
            "mtime_ms": 1, "mode": "normal", "revision": "1", "lifecycle": "live",
            "created_event_id": "e", "updated_event_id": "e", "updated_seq": "1",
            "author_actor": "ana", "author_client": "dev1",
        }),
    ));
    ops.push(upsert(
        "files_entries",
        json!({
            "id": id(5001), "domain": DB, "drive_key": format!("{DB}/notes"),
            "parent_id": id(50_000), "name": "docs", "name_fold": "docs",
            "kind": "directory", "content_id": null, "size": 0, "media_type": null,
            "mtime_ms": 1, "mode": "normal", "revision": "1", "lifecycle": "live",
            "created_event_id": "e", "updated_event_id": "e", "updated_seq": "1",
            "author_actor": "ana", "author_client": "dev1",
        }),
    ));
    let w = World::of(ops);
    let graph = crate::ui::Graph::new(w.replica.as_ref(), DB);
    let reader = crate::river::Reader {
        graph: &graph,
        domain: DB,
    };
    let repeated = vec![id(5_000), id(5_002), id(5_000), id(5_002)];
    let paths = crate::paths::folders(&reader, &repeated).expect("folders");
    assert_eq!(paths.get(&id(5_000)).map(String::as_str), Some("docs"));
    assert_eq!(paths.get(&id(5_002)).map(String::as_str), Some("docs"));
}

/// A call nobody waits for ends its query, so its place is free again: a
/// person who types and types is never kept out by the queries before.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_call_let_go_of_ends_its_query() {
    let w = World::of(nested(1_100));
    w.rows("RETURN 1 AS x").await;
    // Seconds of work that no other limit stops: it holds one text.
    let long = "WITH reduce(s = '0', i IN range(1, 20) | s + s) AS s UNWIND range(1, 100000) AS i RETURN sum(toInteger(s)) AS n";
    let begun = Instant::now();
    for _ in 0..12 {
        let one = tokio::spawn(by_an_agent(w.source(), json!({"query": long})));
        tokio::time::sleep(Duration::from_millis(20)).await;
        one.abort();
    }
    let answer = by_an_agent(w.source(), json!({"query": "RETURN 1 AS x"})).await;
    assert_eq!(answer.problem, None);
    // Two at a time, each to its end, they would take half a minute.
    assert!(
        begun.elapsed() < Duration::from_secs(10),
        "{:?}",
        begun.elapsed()
    );

    // One that is called off before it has begun does nothing.
    let off = Call {
        begun: Instant::now(),
        off: Arc::new(true.into()),
    };
    let input = json!({"target": target(), "query": "MATCH (n) RETURN n"});
    let input = serde_json::from_value(input).expect("an input");
    let answer = cypher(&w.source(), &off, &input, None).expect("an answer");
    assert_eq!(
        answer.problem.expect("off").message,
        "The query was called off."
    );
}

/// A drive of folders in folders, as large as the largest there is.
fn nested(files: u32) -> Vec<RowOp> {
    let mut s = Seed::new();
    s.node(1, "Collection", "Root", json!({"okf:profile_version": 2}));
    for i in 2..=files {
        let folder = i <= files / 10;
        let holder = if folder {
            i / 3 + 1
        } else {
            1 + i % (files / 10)
        };
        let kind = if folder { "Collection" } else { "Resource" };
        s.member(
            holder,
            i,
            kind,
            &format!("Entry number {i}"),
            json!({}),
            None,
        );
    }
    s.ops
}

/// What an answer comes to when it is sent: it must fit a line of the wire.
fn sent(answer: &GraphCypherVm) -> usize {
    serde_json::to_vec(answer).expect("JSON").len()
}

/// A cell draws its first nodes and says how many there are, so the lists a
/// person asks for fit an answer; every id is still there.
#[tokio::test(flavor = "current_thread")]
async fn a_long_list_draws_its_first_nodes_and_says_how_many() {
    let w = World::of(nested(1_100));
    let all = w
        .ask(
            "MATCH (f:Folder)-[:contains*]->(n) RETURN f.title, collect(n) AS all ORDER BY f.title",
        )
        .await;
    assert_eq!((all.problem.as_ref(), all.truncated), (None, false));
    assert_eq!(all.rows.len(), 110);
    assert!(sent(&all) < DRAWN, "{} bytes", sent(&all));
    let root = &(all.rows.iter())
        .find(|row| row[0].text == "Root")
        .expect("the root")[1];
    assert_eq!(root.nodes.len(), 20);
    assert_eq!(root.value.as_array().map(Vec::len), Some(1_099));
    assert!(root.text.ends_with(", … (1099 nodes)"), "{}", root.text);
    let drawn: Vec<&str> = root.nodes.iter().map(|n| n.node.title.as_str()).collect();
    assert_eq!(root.text, format!("{}, … (1099 nodes)", drawn.join(", ")));

    let cell = |query: &'static str| {
        let w = &w;
        async move { w.ask(query).await.rows.remove(0).remove(0) }
    };
    for (query, nodes, relations, ends) in [
        (
            "MATCH (n:File) RETURN collect(n) AS x",
            20,
            0,
            ", … (990 files)",
        ),
        (
            "MATCH (n:Folder) RETURN collect(n) AS x",
            20,
            0,
            ", … (110 folders)",
        ),
        (
            "MATCH (n:File) WITH n LIMIT 21 RETURN {all: collect(n)} AS x",
            20,
            0,
            ", … (21 files)",
        ),
        (
            "MATCH ()-[r]->() RETURN collect(r) AS x",
            0,
            20,
            "contains, … (1099 relations)",
        ),
        (
            "MATCH (n:File) WITH n LIMIT 20 RETURN collect(n) AS x",
            20,
            0,
            "",
        ),
    ] {
        let cell = cell(query).await;
        assert_eq!(
            (cell.nodes.len(), cell.relations.len()),
            (nodes, relations),
            "{query}"
        );
        assert!(cell.text.ends_with(ends), "{query}: {}", cell.text);
        assert_eq!(
            cell.text.contains('…'),
            !ends.is_empty(),
            "{query}: {}",
            cell.text
        );
    }
}

/// So does a path: it goes on as it began.
#[tokio::test(flavor = "current_thread")]
async fn a_long_path_draws_its_beginning() {
    let mut s = Seed::new();
    s.node(1, "Collection", "In 1", json!({"okf:profile_version": 2}));
    for i in 2..=30 {
        s.member(i - 1, i, "Collection", &format!("In {i}"), json!({}), None);
    }
    let w = World::of(s.ops);
    let answer = w
        .ask("MATCH p = (a {title: 'In 1'})-[*..29]->(b {title: 'In 30'}) RETURN p, size(nodes(p)) AS n")
        .await;
    assert_eq!(answer.problem, None);
    let cell = &answer.rows[0][0];
    assert_eq!((cell.nodes.len(), cell.relations.len()), (20, 20));
    assert!(cell.text.starts_with("In 1 → In 2 → "), "{}", cell.text);
    assert!(
        cell.text.ends_with("In 20 → … (30 folders)"),
        "{}",
        cell.text
    );
    assert_eq!(cell.value.as_array().map(Vec::len), Some(59));
}

/// Rows that would not fit are said to be there, and one row alone that
/// would not is a mistake with a way out.
#[tokio::test(flavor = "current_thread")]
async fn an_answer_fits_a_line_of_the_wire() {
    let w = World::of(nested(5_000));
    let query = "MATCH (n:File), (m:File) RETURN n, m, [n, m] AS both";
    let many = w
        .call(json!({"query": query, "limit": 1000}))
        .await
        .expect("an answer");
    assert_eq!((many.problem.as_ref(), many.truncated), (None, true));
    assert_eq!(many.columns, ["n", "m", "both"]);
    assert!(!many.rows.is_empty() && many.rows.len() < 1000);
    let size = sent(&many);
    assert!((2 << 20..(3 << 20) + 4096).contains(&size), "{size} bytes");

    let one = w
        .ask("RETURN reduce(s = 'x', i IN range(1, 21) | s + s) AS s")
        .await;
    let problem = one.problem.expect("too large");
    assert_eq!(
        problem.message,
        "One row of the answer is larger than 3 MB: return less in it, or count it."
    );
    assert!(one.rows.is_empty() && one.columns.is_empty() && !one.truncated);
}

/// The most memory this process has had since the last call, in MiB (Linux;
/// `proc(5)`, `clear_refs`).
fn peak() -> Option<u64> {
    let status = std::fs::read_to_string("/proc/self/status").ok()?;
    let line = status.lines().find(|line| line.starts_with("VmHWM:"))?;
    let kib: u64 = line.split_whitespace().nth(1)?.parse().ok()?;
    std::fs::write("/proc/self/clear_refs", "5").ok()?;
    Some(kib / 1024)
}

/// Drawing an answer takes no more than a query may: its cells are measured
/// one by one, as they are sent and as they stand in memory, where JSON is a
/// hundred times what it is written out.
#[tokio::test(flavor = "current_thread")]
async fn an_answer_is_drawn_within_the_memory_of_a_query() {
    // Sixty folders in each other, and twenty files in the last.
    let mut s = Seed::new();
    s.node(1, "Collection", "Root", json!({"okf:profile_version": 2}));
    for i in 2..=60 {
        let title = format!("Folder number {i} of the drive");
        s.member(i - 1, i, "Collection", &title, json!({}), None);
    }
    for i in 0..20 {
        let title = format!("Document number {i} in it");
        s.member(60, 1000 + i, "Resource", &title, json!({}), None);
    }
    let w = World::of(s.ops);
    w.rows("RETURN 1 AS x").await;
    let columns = |value: &str| {
        let all: Vec<String> = (0..64).map(|i| format!("{value} AS c{i}")).collect();
        all.join(", ")
    };
    let too_many = "One row of the answer holds too many values: return less in it, or count them.";
    let too_large = "One row of the answer is larger than 3 MB: return less in it, or count it.";
    for (query, says, rows) in [
        (
            "RETURN [x IN range(1, 200000) | {a: {b: x}}] AS l".to_owned(),
            Some(too_many),
            0,
        ),
        (
            "RETURN [x IN range(1, 200000) | {a: 1}] AS l, 1 AS x".to_owned(),
            Some(too_many),
            0,
        ),
        (
            "UNWIND range(1, 1000) AS i RETURN i, [x IN range(1, 500) | {a: x}] AS l".to_owned(),
            None,
            1,
        ),
        (
            "UNWIND range(1, 1000) AS i RETURN i, [x IN range(1, 500) | []] AS l".to_owned(),
            None,
            1,
        ),
        (
            format!("UNWIND range(1, 1000) AS i RETURN {}", columns("i")),
            None,
            1,
        ),
        (
            format!(
                "WITH reduce(s = 'x', i IN range(1, 17) | s + s) AS s RETURN {}",
                columns("s")
            ),
            Some(too_large),
            0,
        ),
        (
            format!(
                "MATCH (n:File) WITH collect(n) AS l RETURN {}",
                columns("l")
            ),
            None,
            1,
        ),
        (
            format!(
                "MATCH (n:File), (m:File) WITH n, collect(m) AS l RETURN {}",
                columns("l")
            ),
            None,
            1,
        ),
        (
            "MATCH (n:File), (m:File) RETURN n, m, collect(n) AS l, [n, m] AS b".to_owned(),
            None,
            1,
        ),
    ] {
        peak();
        let answer = w
            .call(json!({"query": query, "limit": 1000}))
            .await
            .expect("an answer");
        let peak = peak();
        let size = sent(&answer);
        println!(
            "{peak:?} MB, {} rows, {size} bytes, {:?} {query:.90}",
            answer.rows.len(),
            answer.problem
        );
        assert_eq!(
            answer.problem.map(|p| p.message).as_deref(),
            says,
            "{query:.90}"
        );
        assert!(answer.rows.len() >= rows, "{query:.90}");
        assert!(size <= DRAWN + (64 << 10), "{query:.90}: {size} bytes");
        assert!(
            // The whole test process with what its allocator keeps: about
            // 190 alone, 260 seen on a busy machine, 690 when cells were
            // drawn before they were measured.
            peak.is_none_or(|peak| peak < 384),
            "{query:.90}: {peak:?} MB"
        );
    }
    // The cells of a row share the nodes it draws, and each says how many it
    // has.
    let wide = w
        .ask(&format!(
            "MATCH (n:File) WITH collect(n) AS l RETURN {}",
            columns("l")
        ))
        .await;
    let row = &wide.rows[0];
    let drawn: Vec<usize> = row.iter().map(|cell| cell.nodes.len()).collect();
    assert_eq!(drawn.iter().sum::<usize>(), IN_A_ROW);
    assert_eq!((drawn[0], drawn[63]), (20, 0));
    assert!(
        row[0].text.ends_with("Document number 19 in it"),
        "{}",
        row[0].text
    );
    assert_eq!(row[63].text, "… (20 files)");
    let after = w
        .ask(&format!("MATCH (n:File) WITH collect(n) AS l MATCH (f {{title: 'Root'}})-[r]->(g) RETURN {}, f, r, [r, r] AS rr, {{a: f, b: g}} AS m", (0..10).map(|i| format!("l AS c{i}")).collect::<Vec<_>>().join(", ")))
        .await;
    let texts: Vec<&str> = after.rows[0][10..]
        .iter()
        .map(|cell| cell.text.as_str())
        .collect();
    assert_eq!(
        texts,
        [
            "… (1 folder)",
            "… (1 relation)",
            "… (2 relations)",
            "a: … (2 folders)"
        ]
    );
    assert_eq!(row[63].value.as_array().map(Vec::len), Some(20));
}

/// JS/AD-4 and OKR-5 at the size of the largest drive and beyond: how long
/// the graph takes to draw, and a question of one relation then. Run by hand:
/// `cargo nextest run --release -p keeper-graph --features module --run-ignored only a_large_drive`.
#[tokio::test(flavor = "current_thread")]
#[ignore = "seconds of a release build"]
async fn a_large_drive_answers_in_time() {
    for (nodes, links) in [(1_100u32, 150u32), (5_000, 15_000)] {
        let folders = nodes / 10;
        let mut s = Seed::new();
        s.node(1, "Collection", "Root", json!({"okf:profile_version": 2}));
        for i in 2..=nodes {
            let kind = if i <= folders {
                "Collection"
            } else {
                "Resource"
            };
            let holder = 1 + (i * 7) % (i - 1).min(folders);
            s.member(holder, i, kind, &format!("Entry {i}"), json!({
                "okf:type": (["note", "journal"][i as usize % 2]), "okf:status": "draft",
                "okf:importance": i % 101,
                "okf:extra": {"date": format!("2026-{:02}-{:02}", 1 + i % 12, 1 + i % 28), "author": format!("Author {}", i % 40)},
            }), Some("a"));
        }
        for i in 0..links {
            let file = |n: u32| folders + 1 + n % (nodes - folders);
            s.edge(
                "okf:links_to",
                file(i * 13 + 1),
                file(i * 31 + 7),
                json!({}),
            );
        }
        let w = World::of(s.ops);
        let query = "MATCH (f:Folder)-[:contains]->(n:File) WHERE n.type = 'note' AND n.date >= '2026-06' RETURN f, n ORDER BY n.date DESC";
        let begun = Instant::now();
        let first = w.ask(query).await;
        let drawn = begun.elapsed();
        assert_eq!((first.problem, first.rows.len()), (None, 200));
        let mut times: Vec<Duration> = Vec::new();
        for _ in 0..40 {
            let begun = Instant::now();
            w.ask(query).await;
            times.push(begun.elapsed());
        }
        times.sort_unstable();
        println!(
            "{nodes} nodes, {} relations: first {drawn:?}, then p50 {:?} p95 {:?}",
            nodes - 1 + links,
            times[20],
            times[38]
        );
        assert!(times[38] <= Duration::from_millis(50), "{:?}", times[38]);
    }
}

// ── what the search finds (story 5.7) ──────────────────────────────────

/// One thing the tests' index holds.
#[derive(Clone)]
struct Held {
    node: Option<String>,
    entry: Option<String>,
    name: &'static str,
    text: &'static str,
}

/// An index of the tests' own. By words it finds what has any of them; by
/// meaning it goes by [`embedded`]. As the real one, it answers by the words
/// where it has no model, or where the model does not answer in time.
struct Index {
    held: Vec<Held>,
    words: GraphSearchState,
    model: GraphSearchState,
    late: bool,
    /// How many of what it ranked it leaves out.
    lost: usize,
    /// Another domain's: it answers nothing about this one.
    elsewhere: bool,
    takes: Duration,
    asked: Mutex<Vec<SearchQuestion>>,
}

/// The test embedder: a text is which of these it speaks of.
fn embedded(text: &str) -> [f64; 3] {
    let text = text.to_lowercase();
    [
        ["mooring", "berth", "quay"],
        ["fee", "cost", "charge"],
        ["tide", "water", "ebb"],
    ]
    .map(|words| f64::from(u8::from(words.iter().any(|word| text.contains(word)))))
}

fn cosine(a: [f64; 3], b: [f64; 3]) -> f64 {
    let dot = |a: [f64; 3], b: [f64; 3]| a.iter().zip(b).map(|(a, b)| a * b).sum::<f64>();
    let length = (dot(a, a) * dot(b, b)).sqrt();
    if length == 0.0 {
        0.0
    } else {
        dot(a, b) / length
    }
}

impl Index {
    fn of(held: Vec<Held>) -> Self {
        Self {
            held,
            words: GraphSearchState::Ready,
            model: GraphSearchState::Ready,
            late: false,
            lost: 0,
            elsewhere: false,
            takes: Duration::ZERO,
            asked: Mutex::default(),
        }
    }

    fn asked(&self) -> Vec<SearchQuestion> {
        std::mem::take(&mut self.asked.lock().expect("asked"))
    }

    /// How well a thing fits, from 0 to 1, and whether by its text.
    fn fits(&self, held: &Held, question: &SearchQuestion) -> (f64, bool) {
        let share = |text: &str| {
            let (text, mut all, mut has) = (text.to_lowercase(), 0.0, 0.0);
            for word in question.text.to_lowercase().split_whitespace() {
                all += 1.0;
                has += f64::from(u8::from(text.contains(word)));
            }
            has / all
        };
        let words = share(held.text).max(share(held.name));
        let meaning = cosine(embedded(held.text), embedded(&question.text));
        let fits = match question.mode {
            GraphSearchMode::Words => words,
            _ if self.late || self.model == GraphSearchState::Absent => words,
            GraphSearchMode::Meaning => meaning,
            GraphSearchMode::Best => 1.0 - (1.0 - 0.9 * words) * (1.0 - 0.8 * meaning),
        };
        (fits, share(held.text) > 0.0 || meaning > 0.0)
    }
}

impl SearchIndex for Index {
    #[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // 0 to 1000.
    fn rank(&self, server: &str, domain: &str, question: &SearchQuestion) -> Option<SearchRanking> {
        assert_eq!((server, domain), (SERVER, DB));
        assert!(!question.text.is_empty() && question.text.trim() == question.text);
        self.asked.lock().expect("asked").push(question.clone());
        std::thread::sleep(self.takes);
        if self.elsewhere {
            return None;
        }
        let part = |text: &str| GraphSearchPartVm {
            text: text.to_owned(),
            hit: false,
        };
        let mut ranked: Vec<SearchRanked> = (self.held.iter())
            .filter(|held| held.node.is_some() || !question.nodes)
            .map(|held| (held, self.fits(held, question)))
            .filter(|(_, (fits, _))| *fits > 0.0)
            .map(|(held, (fits, by_text))| SearchRanked {
                node: held.node.clone(),
                entry: held.entry.clone(),
                score: (fits * 1000.0).round() as u32,
                reasons: vec![GraphSearchReason::Words],
                title: vec![part(held.name)],
                // In two parts, as the words that matched stand apart.
                passage: match held.text.split_once(' ') {
                    Some((first, rest)) if by_text => {
                        vec![part(first), part(" "), part(rest)]
                    }
                    _ => Vec::new(),
                },
                near: None,
            })
            .collect();
        ranked.sort_by_key(|thing| std::cmp::Reverse(thing.score));
        ranked.truncate(question.most);
        if ranked.len() == question.most {
            ranked.truncate(question.most - self.lost);
        }
        Some(SearchRanking {
            ranked,
            index: GraphSearchIndexVm {
                words: self.words,
                meaning: self.model,
                ..GraphSearchIndexVm::default()
            },
            late: self.late && question.mode != GraphSearchMode::Words,
        })
    }
}

fn held(node: u32, name: &'static str, text: &'static str) -> Held {
    Held {
        node: Some(id(node)),
        entry: None,
        name,
        text,
    }
}

/// A file the map has no node of.
fn loose(name: &'static str, text: &'static str) -> Held {
    Held {
        node: None,
        entry: Some(id(9_000)),
        name,
        text,
    }
}

/// What an index holds of [`harbour`], and what it has not let go of yet.
fn of_harbour() -> Vec<Held> {
    vec![
        loose("fees.txt", "The mooring fee of every pier."),
        held(GONE, "Old chart", "The mooring fee of 1998."),
        held(WORD, "okf:links_to", "The mooring fee links to the pier."),
        held(777, "Never here", "The mooring fee of another drive."),
        held(PILOT, "Pilot station", "What a berth costs for a night."),
        held(TIDES, "Tide table", "When the water turns."),
        held(JETTY, "Jetty repairs", "The quay is closed until May."),
    ]
}

fn module(replica: Arc<dyn Replica>, index: Option<Arc<Index>>) -> LocalDispatcher {
    module_over(replica, index.map(|index| index as Arc<dyn SearchIndex>))
}

fn module_over(replica: Arc<dyn Replica>, index: Option<Arc<dyn SearchIndex>>) -> LocalDispatcher {
    let config = GraphConfig {
        state: std::env::temp_dir(),
        worker: None,
        macos_evidence: false,
        worker_sha256: None,
        ledger: None,
    };
    let domain = DomainBinding {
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
    };
    let module = GraphModule::searching(config, vec![domain], None, index);
    let info = keeper_runtime::AppInfo {
        version: "test".into(),
        build: "test".into(),
        snapshot_digest: String::new(),
        module_digests: std::collections::BTreeMap::new(),
        domains: Vec::new(),
        reserved_actions: Vec::new(),
    };
    let modules: Vec<Arc<dyn keeper_runtime_api::Module>> = vec![Arc::new(module)];
    (keeper_runtime::Runtime::build(info, modules).expect("starts")).1
}

impl World {
    fn searching(ops: Vec<RowOp>, index: &Arc<Index>) -> Self {
        let mut world = Self::of(ops);
        let replica = Arc::clone(&world.replica) as Arc<dyn Replica>;
        world.d = module(replica, Some(Arc::clone(index)));
        world
    }
}

/// E05-REQ-12: what means the same, joined with the folders that hold it.
#[tokio::test(flavor = "current_thread")]
async fn a_query_starts_from_what_the_search_finds() {
    let index = Arc::new(Index::of(of_harbour()));
    let w = World::searching(harbour(), &index);
    let query = "CALL search.meaning('mooring fee') YIELD node, score \
                 MATCH (f:Folder)-[:contains]->(node) \
                 RETURN f, node, score ORDER BY score DESC";
    let answer = w.ask(query).await;
    assert_eq!(answer.problem, None);
    assert_eq!(answer.columns, ["f", "node", "score"]);
    let mut texts: Vec<Vec<&str>> = (answer.rows.iter())
        .map(|row| row.iter().map(|cell| cell.text.as_str()).collect())
        .collect();
    // Two folders hold one of them, at one score.
    texts[1..].sort_unstable();
    assert_eq!(
        texts,
        [
            ["Notes", "Pilot station", "1.0"],
            ["Aside", "Jetty repairs", "0.707"],
            ["Notes", "Jetty repairs", "0.707"],
        ]
    );
    assert_eq!(answer.rows[0][1].nodes[0].path[1].title, "Notes");
    assert_eq!(answer.rows[0][2].kind, GraphCypherCellKind::Number);

    // Each way of searching, and the passage: null where a name alone matched.
    for (call, expected) in [
        (
            "search.words('berth')",
            json!([["Pilot station", 1.0, "What a berth costs for a night."]]),
        ),
        (
            "search.words('pilot closed')",
            json!([
                ["Pilot station", 0.5, null],
                ["Jetty repairs", 0.5, "The quay is closed until May."]
            ]),
        ),
        (
            "search.best('  ebb \t')",
            json!([["Tide table", 0.8, "When the water turns."]]),
        ),
        ("search.words('ebb')", json!([])),
        ("search.words(null)", json!([])),
        (
            "SEARCH.Meaning('ebb', 1)",
            json!([["Tide table", 1.0, "When the water turns."]]),
        ),
    ] {
        let query =
            format!("CALL {call} YIELD node, score, passage RETURN node.title, score, passage");
        assert_eq!(w.rows(&query).await, expected, "{query}");
    }
    // The words come from a parameter, and without `YIELD` all columns do.
    let answer = w
        .call(json!({"query": "CALL search.words($words)", "params": json!({"words": "quay"}).to_string()}))
        .await
        .expect("an answer");
    assert_eq!(answer.columns, ["node", "score", "passage"]);
    assert_eq!(answer.rows.len(), 1);
}

/// A search yields as many nodes as are wanted, however many things the
/// index ranks before them that the graph does not show: files that are no
/// node are not even asked for, and one question is enough where the index
/// is as the graph is.
#[tokio::test(flavor = "current_thread")]
async fn what_the_graph_does_not_show_is_passed_over_and_not_counted() {
    let good = "The harbour is good.";
    let asks = |index: &Index| -> Vec<usize> { index.asked().iter().map(|q| q.most).collect() };
    let query = |most: &str| {
        format!(
            "CALL search.words('good harbour'{most}) YIELD node, score RETURN node.title, score"
        )
    };
    let three = json!([
        ["Tide table", 1.0],
        ["Pilot station", 1.0],
        ["Jetty repairs", 0.5]
    ]);
    let nodes = [
        held(TIDES, "Tide table", good),
        held(PILOT, "Pilot station", good),
        held(JETTY, "Jetty repairs", "Good."),
    ];
    for (loose_ones, gone, most, asked) in [
        (0, 0, "", vec![50]),
        (17_000, 0, "", vec![50]),
        (17_000, 0, ", 3", vec![3]),
        // They took the places of others: asked for again, and enough.
        (0, 1, ", 2", vec![2, 4]),
        (0, 300, ", 1", vec![1, 2, 4, 8, 16, 32, 64, 128, 256, 512]),
        (5_000, 48, "", vec![50, 100]),
        (0, 40, "", vec![50]),
    ] {
        let mut all: Vec<Held> = vec![loose("good.txt", good); loose_ones];
        all.extend(vec![held(GONE, "Old chart", good); gone]);
        all.extend(nodes.clone());
        let index = Arc::new(Index::of(all));
        let w = World::searching(harbour(), &index);
        let wanted = match most {
            ", 1" => 1,
            ", 2" => 2,
            _ => 3,
        };
        let expected: Vec<Json> = three.as_array().expect("three")[..wanted].to_vec();
        let what = format!("{loose_ones} loose, {gone} gone{most}");
        assert_eq!(w.rows(&query(most)).await, Json::from(expected), "{what}");
        assert_eq!(asks(&index), asked, "{what}");
    }

    // A few it left out are not the end of what the index has.
    let mut index = Index::of(vec![held(GONE, "Old chart", good); 97]);
    index.held.extend(nodes.clone());
    index.lost = 4;
    let index = Arc::new(index);
    let w = World::searching(harbour(), &index);
    assert_eq!(w.rows(&query("")).await, three);
    assert_eq!(asks(&index), [50, 100, 200]);

    // Fifty where the query does not say, and five hundred at most.
    let many = (1..=600).map(|n| held(n, "Entry", good)).collect();
    let index = Arc::new(Index::of(many));
    let w = World::searching(nested(700), &index);
    for (most, rows) in [("", 50), (", 1", 1), (", 500", 500)] {
        let query = format!("CALL search.words('good'{most}) YIELD node RETURN count(node)");
        assert_eq!(w.rows(&query).await, json!([[rows]]));
        let asked = index.asked();
        assert_eq!((asked.len(), asked[0].most), (1, rows));
    }
}

/// The index may be a moment behind the rows, or a week where nobody follows
/// it: what is gone is not told by the words that are left of it.
#[tokio::test(flavor = "current_thread")]
async fn what_changed_since_the_index_looked_is_as_the_graph_has_it() {
    let good = "The harbour is good.";
    let by_file = |node, entry| Held {
        entry: Some(id(entry)),
        ..held(node, "", good)
    };
    let index = Arc::new(Index::of(vec![
        held(14, "Tide table, twice", good),
        held(WORD, "okf:links_to", good),
        by_file(TIDES, 5_000),
        // Its words are of the node that is gone, not of the one its file has.
        by_file(GONE, 5_002),
        // One node twice, as when two files are its own.
        by_file(TIDES, 5_000),
        held(JETTY, "Jetty repairs", good),
    ]));
    let query = "CALL search.words('good') YIELD node, passage RETURN node.title, passage";
    let mut ops = harbour();
    ops.push(with(
        node(14, "Resource", "Tide table, twice", json!({})),
        "merged_into_id",
        json!(id(TIDES)),
    ));
    let w = World::searching(ops, &index);
    let others = [
        json!(["Pilot station", null]),
        json!(["Jetty repairs", good]),
    ];
    let mut all = vec![json!(["Tide table", good])];
    all.extend(others.clone());
    assert_eq!(w.rows(query).await, Json::from(all));

    // The file it was found by is gone, trashed or out of reach: the node
    // still stands, and no word of the file is told.
    let row = |lifecycle: &str| {
        let [entry, _] = file(5_000, TIDES, "tides.MD");
        with(entry, "lifecycle", json!(lifecycle))
    };
    let lost = RowOp::Delete {
        table: "files_entries".to_owned(),
        row_id: id(5_000),
        base_version: None,
    };
    for change in [row("trashed"), row("live"), lost] {
        let live = matches!(&change, RowOp::Upsert { values, .. } if values["lifecycle"] == "live");
        w.commit(vec![change]);
        let mut expected: Vec<Json> = Vec::new();
        if live {
            expected.push(json!(["Tide table", good]));
        }
        expected.extend(others.clone());
        assert_eq!(w.rows(query).await, Json::from(expected));
        assert_eq!(
            w.rows("MATCH (n {title: 'Tide table'}) RETURN count(n)")
                .await,
            json!([[1]])
        );
    }
}

/// A row without words, with blanks for them or with a page of them finds
/// nothing and stops no other; the same written in the query is a mistake.
#[tokio::test(flavor = "current_thread")]
async fn a_row_s_text_that_cannot_be_searched_for_finds_nothing() {
    let index = Arc::new(Index::of(of_harbour()));
    let w = World::searching(harbour(), &index);
    let page = "x".repeat(513);
    let query = "UNWIND $texts AS t CALL search.words(t) YIELD node RETURN t, node.title";
    let params = json!({"texts": ["quay", null, "", " \t", page, "berth"]}).to_string();
    let answer = w
        .call(json!({"query": query, "params": params}))
        .await
        .expect("an answer");
    assert_eq!(answer.problem, None);
    let found: Vec<&str> = answer.rows.iter().map(|row| row[0].text.as_str()).collect();
    assert_eq!(found, ["quay", "berth"]);
    assert_eq!(index.asked().len(), 2);
    for (text, wrong) in [("''", true), ("$text", true), ("trim(' ')", false)] {
        let query = format!("CALL search.words({text}) YIELD node RETURN node");
        for check in [false, true] {
            let input = json!({"query": query, "params": "{\"text\": \"\"}", "check": check});
            let answer = w.call(input).await.expect("an answer");
            assert_eq!(answer.problem.is_some(), wrong, "{query}");
        }
    }
    // What is no text at all is a mistake wherever it comes from.
    let problem = w
        .ask("UNWIND ['quay', 5] AS t CALL search.words(t) YIELD node RETURN node")
        .await
        .problem
        .expect("no text");
    assert_eq!(problem.message, "The words to search for are a text.");
}

/// A call after a `MATCH` stands in every row of it, and asks once for the
/// same words.
#[tokio::test(flavor = "current_thread")]
async fn a_call_in_many_rows_asks_once_for_the_same() {
    let index = Arc::new(Index::of(of_harbour()));
    let w = World::searching(harbour(), &index);
    for (query, rows, asked) in [
        (
            "MATCH (n:File) CALL search.meaning('mooring fee') YIELD node WHERE node = n RETURN n.title",
            2,
            vec!["mooring fee"],
        ),
        (
            "MATCH (n:File) CALL search.meaning('mooring fee') YIELD node AS a CALL search.words('water') YIELD node AS b RETURN a, b",
            6,
            vec!["mooring fee", "water"],
        ),
        (
            "MATCH (n) UNWIND ['quay', ' berth', 'quay '] AS w CALL search.words(w) YIELD node RETURN DISTINCT w",
            3,
            vec!["quay", "berth"],
        ),
        (
            "MATCH (n:File) CALL search.words(n.title) YIELD node RETURN n, node",
            3,
            vec!["Tide table", "Pilot station", "Jetty repairs"],
        ),
        // Another way, or another number, is another question.
        (
            "MATCH (n:File) CALL search.words('quay') YIELD node AS a CALL search.best('quay') YIELD node AS b WITH DISTINCT a, b CALL search.best('quay', 1) YIELD node RETURN a, b, node",
            2,
            vec!["quay", "quay", "quay"],
        ),
        // Nothing matched, nothing is asked.
        ("MATCH (n:Folder {title: 'x'}) CALL search.words('quay') YIELD node RETURN node", 0, vec![]),
    ] {
        let found = w.rows(query).await;
        assert_eq!(found.as_array().map(Vec::len), Some(rows), "{query}: {found}");
        let words: Vec<String> = index.asked().into_iter().map(|q| q.text).collect();
        assert_eq!(words, asked, "{query}");
    }
    // The next query asks again: the index may have changed.
    let query = "CALL search.words('quay') YIELD node RETURN node";
    w.rows(query).await;
    w.rows(query).await;
    assert_eq!(index.asked().len(), 2);
}

/// While meanings are still being read both ways answer with what is there,
/// be it nothing; only a model that did not answer this question makes them
/// say so, and only a search by meaning needs one.
#[tokio::test(flavor = "current_thread")]
async fn a_late_model_is_told_from_one_that_still_reads() {
    let late = "The meaning model did not answer in time: try again in a moment.";
    let absent = "This device has no meaning model.";
    let (ready, building, none) = (
        GraphSearchState::Ready,
        GraphSearchState::Building,
        GraphSearchState::Absent,
    );
    for (model, is_late, by_meaning, by_best) in [
        (ready, false, None, None),
        (building, false, None, None),
        (building, true, Some(late), Some(late)),
        (none, false, Some(absent), None),
    ] {
        let mut index = Index::of(of_harbour());
        (index.model, index.late) = (model, is_late);
        let w = World::searching(harbour(), &Arc::new(index));
        for (way, says) in [("words", None), ("meaning", by_meaning), ("best", by_best)] {
            for words in ["mooring fee", "quay", "nothing here"] {
                let query =
                    format!("CALL search.{way}('{words}') YIELD node RETURN count(node) AS c");
                let answer = w.ask(&query).await;
                let message = answer.problem.as_ref().map(|p| p.message.as_str());
                assert_eq!(message, says, "{model:?} {is_late} {query}");
                if let Some(problem) = &answer.problem {
                    assert_eq!(problem.replacement.as_deref(), Some("search.words"));
                }
            }
        }
    }
}

/// The answers a query keeps are let go of before they are many.
#[test]
fn the_answers_kept_for_a_query_have_a_limit() {
    let mut kept = Answered::default();
    let rows = vec![vec![
        Value::Null,
        Value::Null,
        Value::from("x".repeat(1 << 20)),
    ]];
    let mut most = 0;
    for i in 0..100 {
        let asked = (GraphSearchMode::Best, i.to_string(), 50);
        kept.keep(asked, &rows, |_| Ok(Share::default()));
        most = most.max(kept.rows.len());
        assert!(kept.bytes <= ANSWERS && kept.bytes >= kept.rows.len() << 20);
        assert!((kept.rows).contains_key(&(GraphSearchMode::Best, i.to_string(), 50)));
    }
    assert_eq!(most, 15);
    // And none is kept where the query has no room for it.
    let before = kept.rows.len();
    kept.keep((GraphSearchMode::Best, "x".to_owned(), 50), &[], |_| {
        Err(NoRoom)
    });
    assert_eq!(kept.rows.len(), before);
}

/// What a ranking takes is the query's to hold: it is asked for before the
/// index is.
#[tokio::test(flavor = "current_thread")]
async fn a_ranking_is_counted_in_what_the_query_holds() {
    let index = Arc::new(Index::of(of_harbour()));
    let w = World::searching(harbour(), &index);
    // 141 MB of the 160 are held as the index is asked: each text, and the half
    // it was made of last.
    let text = |doubled: u32| format!("reduce(s = 'xx', i IN range(1, {doubled}) | s + s)");
    let held = [vec![text(22); 11], vec![text(20); 3]].concat().join(", ");
    for (most, says) in [
        (50, None),
        (
            500,
            Some("This needs too much memory: the query was stopped at 160 MB. Ask for fewer rows, or for less in each."),
        ),
    ] {
        let query = format!(
            "WITH [{held}] AS held CALL search.words('quay', {most}) YIELD node \
             RETURN count(node) AS c, size(held) AS h"
        );
        let answer = w.ask(&query).await;
        let problem = answer.problem.as_ref().map(|p| p.message.as_str());
        assert_eq!(problem, says, "{most}");
        assert_eq!(index.asked().len(), usize::from(says.is_none()), "{most}");
    }
}

/// E05-REQ-10: the time in the index is the query's own, between two calls
/// and after one.
#[tokio::test(flavor = "current_thread")]
async fn a_search_is_part_of_the_query_s_time() {
    let slow = |takes| {
        let mut index = Index::of(of_harbour());
        index.takes = Duration::from_millis(takes);
        let index = Arc::new(index);
        (World::searching(harbour(), &index), index)
    };
    let ((many, of_many), (one, of_one)) = (slow(1_100), slow(5_200));
    let queries = [
        "UNWIND range(1, 20) AS i CALL search.words('fee ' + i) YIELD node RETURN node",
        "CALL search.best('fee') YIELD node RETURN node",
    ];
    let begun = Instant::now();
    let answers = tokio::join!(many.ask(queries[0]), one.ask(queries[1]));
    let took = begun.elapsed();
    for (query, answer) in queries.into_iter().zip([answers.0, answers.1]) {
        let problem = answer.problem.expect(query);
        assert_eq!(
            problem.message,
            "This takes too long: the query was stopped after 5 seconds. Say more about what you look for."
        );
        let marked = &query[problem.start as usize..problem.end as usize];
        assert!(marked.starts_with("CALL search."), "{marked}");
        assert!(answer.rows.is_empty());
    }
    assert!(took < Duration::from_secs(8), "{took:?}");
    // The index is told until when anybody waits for its answer.
    let (of_many, of_one) = (of_many.asked(), of_one.asked());
    assert_eq!((of_many.len(), of_one.len()), (5, 1));
    let until = of_many[0].until.clone();
    assert!(of_many.iter().all(|asked| asked.until == until));
    let given = until.expect("a time").at.duration_since(begun);
    assert!(given >= Duration::from_secs(5) && given < Duration::from_secs(6));

    // And when nobody waits for the query any more, nor does its search.
    let index = Index::of(of_harbour());
    let call = Call {
        begun: Instant::now(),
        off: Arc::default(),
    };
    let input =
        json!({"target": target(), "query": "CALL search.words('fee') YIELD node RETURN node"});
    let input = serde_json::from_value(input).expect("an input");
    cypher(&one.source(), &call, &input, Some(&index)).expect("an answer");
    let until = index.asked()[0].until.clone().expect("a time");
    assert!(Arc::ptr_eq(&until.off, &call.off));
}

/// While the index is being built a table may miss some, which none of its
/// rows can say.
#[tokio::test(flavor = "current_thread")]
async fn a_table_from_half_an_index_says_so() {
    let (ready, building, none) = (
        GraphSearchState::Ready,
        GraphSearchState::Building,
        GraphSearchState::Absent,
    );
    let note = "The index is still being built, so a search in this query may miss some.";
    // What is read so far, and which searches miss some for it.
    for (words, meaning, said_by) in [
        (ready, ready, [false; 3]),
        (ready, none, [false; 3]),
        (ready, building, [false, true, true]),
        (building, building, [true; 3]),
        (building, none, [true, false, true]),
    ] {
        let mut index = Index::of(of_harbour());
        (index.words, index.model) = (words, meaning);
        let w = World::searching(harbour(), &Arc::new(index));
        for (way, said) in ["words", "meaning", "best"].into_iter().zip(said_by) {
            for looked in ["quay", "nothing here"] {
                let query = format!("CALL search.{way}('{looked}') YIELD node RETURN node");
                let answer = w.ask(&query).await;
                let expected = said.then_some(note);
                assert_eq!(
                    answer.note.as_deref(),
                    expected,
                    "{words:?} {meaning:?} {query}"
                );
            }
        }
    }

    let mut index = Index::of(of_harbour());
    index.words = building;
    let w = World::searching(harbour(), &Arc::new(index));
    // One search among others is enough, and none is none.
    let one = "MATCH (n:Folder) RETURN n AS x \
               UNION CALL search.words('quay') YIELD node RETURN node AS x";
    assert_eq!(w.ask(one).await.note.as_deref(), Some(note));
    assert_eq!(w.ask("MATCH (n) RETURN n").await.note, None);
    // A query that failed has no table, and a check asks nothing.
    let failed = w
        .ask("CALL search.words('quay') YIELD node RETURN 1 / 0")
        .await;
    assert!(failed.problem.is_some() && failed.note.is_none());
    let checked = w
        .call(json!({"query": one, "check": true}))
        .await
        .expect("an answer");
    assert_eq!((checked.problem, checked.note), (None, None));
    // Nothing is said where there is nothing to say.
    let answer =
        w.d.call(
            "graph.cypher",
            json!({"target": target(), "query": "RETURN 1"}),
        )
        .await
        .expect("an answer");
    assert!(answer.get("note").is_none(), "{answer}");
}

/// An index that gave up at that time is no index that is not there.
#[tokio::test(flavor = "current_thread")]
async fn an_index_that_stops_in_time_is_out_of_time() {
    let mut index = Index::of(of_harbour());
    (index.takes, index.elsewhere) = (Duration::from_millis(5_050), true);
    let w = World::searching(harbour(), &Arc::new(index));
    let query = "CALL search.words('fee') YIELD node RETURN node";
    let problem = w.ask(query).await.problem.expect("too long");
    assert!(
        problem.message.starts_with("This takes too long"),
        "{problem:?}"
    );
}

/// A call that cannot be made says why on the exact words, with what to put
/// there; a check says it too where it can be known, and never searches.
#[tokio::test(flavor = "current_thread")]
async fn a_search_that_cannot_be_made_says_which_words() {
    let there = Arc::new(Index::of(of_harbour()));
    let mut index = Index::of(of_harbour());
    index.model = GraphSearchState::Absent;
    let no_model = Arc::new(index);
    let mut index = Index::of(of_harbour());
    index.late = true;
    let late = Arc::new(index);
    let mut index = Index::of(of_harbour());
    index.elsewhere = true;
    let elsewhere = Arc::new(index);
    let w = World::of(harbour());
    let replica = || Arc::clone(&w.replica) as Arc<dyn Replica>;
    let none = module(replica(), None);
    let no_index = "This device keeps no search index of tgdrive.";
    let most = "`most` is a whole number from 1 to 500.";
    let long = format!(
        "CALL search.best(«'{}'») YIELD node RETURN node",
        "ż".repeat(513)
    );
    let ask = |d: &LocalDispatcher, query: &str, check: bool| {
        let (d, input) = (
            d.clone(),
            json!({"target": target(), "query": query, "check": check}),
        );
        async move {
            let answer = d.call("graph.cypher", input).await.expect("an answer");
            serde_json::from_value::<GraphCypherVm>(answer).expect("the answer's shape")
        }
    };
    // The index, the query, what is said and offered, and whether a check
    // can tell.
    #[rustfmt::skip]
    let mistakes = [
        (None, "MATCH (n {title: '😀'}) CALL «search.words»('fee') YIELD node RETURN node", no_index, None, true),
        (None, "CALL «search.meaning»('fee', 501) YIELD node RETURN node", no_index, None, true),
        (Some(&elsewhere), "CALL «search.best»('fee') YIELD node RETURN node", no_index, None, false),
        (Some(&no_model), "RETURN '😀' AS x UNION CALL «search.meaning»('fee') YIELD node RETURN node AS x", "This device has no meaning model.", Some("search.words"), false),
        (Some(&late), "CALL «search.meaning»('fee') YIELD node RETURN node", "The meaning model did not answer in time: try again in a moment.", Some("search.words"), false),
        (Some(&late), "MATCH (n:File) CALL «search.best»('fee') YIELD node RETURN node", "The meaning model did not answer in time: try again in a moment.", Some("search.words"), false),
        (Some(&there), "CALL search.words('fee', «0») YIELD node RETURN node", most, Some("1"), true),
        (Some(&there), "CALL search.words('fee', «501») YIELD node RETURN node", most, Some("500"), true),
        (Some(&there), "CALL search.words('fee', «-3») YIELD node RETURN node", most, Some("1"), true),
        (Some(&there), "CALL search.words('fee', «'many'») YIELD node RETURN node", most, None, true),
        (Some(&there), "CALL search.words('fee', «2.0») YIELD node RETURN node", most, None, true),
        (Some(&there), "CALL search.words('fee', «null») YIELD node RETURN node", most, None, true),
        (Some(&there), "CALL search.words(«5») YIELD node RETURN node", "The words to search for are a text.", None, true),
        (Some(&there), "MATCH (n:Folder) CALL search.words(«n») YIELD node RETURN node", "The words to search for are a text.", None, false),
        (Some(&there), "CALL search.words(«' '») YIELD node RETURN node", "There are no words here to search for.", None, true),
        (Some(&there), long.as_str(), "A search takes at most 512 characters: `left(…, 512)` takes the first.", None, true),
        (Some(&there), "CALL search.words('fee') YIELD node, «scor» RETURN node", "`search.words` yields `node`, `score` and `passage`, not `scor`.", Some("score"), true),
        (Some(&there), "CALL «search.meanings»('fee') YIELD node RETURN node", "No procedure is called `search.meanings`; did you mean `search.meaning`?", Some("search.meaning"), true),
        (Some(&there), "«CALL search.words()» YIELD node RETURN node", "", None, true),
    ];
    for (index, marked, says, instead, known) in mistakes {
        let d = match index {
            Some(index) => module(replica(), Some(Arc::clone(index))),
            None => none.clone(),
        };
        let query = marked.replace(['«', '»'], "");
        let answer = ask(&d, &query, false).await;
        assert!(answer.rows.is_empty() && answer.columns.is_empty());
        let problem = answer.problem.expect(marked);
        if says.is_empty() {
            // The signature, which the clause's words are wrong by.
            let signature = SEARCHES[0].signature;
            assert_eq!(
                problem.message,
                format!("`search.words` is called as `{signature}`.")
            );
        } else {
            let units: Vec<u16> = query.encode_utf16().collect();
            let words =
                String::from_utf16_lossy(&units[problem.start as usize..problem.end as usize]);
            let expected = marked.split(['«', '»']).nth(1).expect("marked");
            assert_eq!(words, expected, "{marked}: {problem:?}");
            assert_eq!(problem.message, says);
        }
        assert_eq!(problem.replacement.as_deref(), instead, "{marked}");
        assert!(!problem.unfinished);
        if let Some(index) = index {
            index.asked();
        }
        let checked = ask(&d, &query, true).await.problem;
        assert_eq!(checked, known.then_some(problem), "{marked}");
        if let Some(index) = index {
            assert!(index.asked().is_empty(), "a check searches nothing");
        }
        // What is offered is right.
        if let Some(better) = instead {
            let parts: Vec<&str> = marked.split(['«', '»']).collect();
            let better = format!("{}{better}{}", parts[0], parts[2]);
            assert_eq!(ask(&d, &better, false).await.problem, None, "{better}");
        }
    }
    // A right call is right to a check, and so is all it begins with.
    let d = module(replica(), Some(Arc::clone(&there)));
    let query = "CALL search.words('mooring fee', 25) YIELD node, score AS s, passage RETURN node, s, passage";
    for (end, _) in query.char_indices().chain([(query.len(), ' ')]) {
        let begun = &query[..end];
        if let Some(problem) = ask(&d, begun, true).await.problem {
            assert!(
                problem.unfinished || problem.end - problem.start == 1,
                "{begun}: {problem:?}"
            );
        }
    }
    assert!(there.asked().is_empty());
}

/// The model of the tests' own, for the index a composition hands in.
struct Model;

impl keeper_search::Embedder for Model {
    fn profile(&self) -> &str {
        "the tests' own"
    }

    fn dimensions(&self) -> usize {
        4
    }

    fn query(&self, text: &str) -> Option<Vec<f32>> {
        self.passage(text)
    }

    #[allow(clippy::cast_possible_truncation)] // 0 or 1.
    fn passage(&self, text: &str) -> Option<Vec<f32>> {
        // Every text is a little like every other.
        let ideas = embedded(text).map(|idea| idea as f32);
        Some(ideas.into_iter().chain([0.1]).collect())
    }
}

/// No file's bytes are on this device: names and descriptions alone.
struct NoTexts;

impl keeper_search::Texts for NoTexts {
    fn read(&self, _: &keeper_search::Entry) -> keeper_search::Read {
        keeper_search::Read::NotHere
    }
}

/// E05-REQ-12 over the real index, in a drive where very many files off the
/// map have the words too.
#[tokio::test(flavor = "current_thread")]
async fn a_query_starts_from_what_the_real_index_finds() {
    let mut ops: Vec<RowOp> = harbour()
        .into_iter()
        .map(|op| {
            let RowOp::Upsert { table, values, .. } = &op else {
                return op;
            };
            let says = [
                (PILOT, "What a berth costs for a night, a mooring fee."),
                (JETTY, "The quay is closed until May."),
                (GONE, "The mooring fee of 1998."),
            ];
            let mut says = says.into_iter();
            match says.find(|(n, _)| table == "kg_nodes" && values["id"] == json!(id(*n))) {
                Some((_, says)) => with(op, "description", json!(says)),
                None => op,
            }
        })
        .collect();
    ops.extend((0..1_500).map(|n| {
        let [entry, _] = file(20_000 + n, PILOT, &format!("mooring fee {n}.jpg"));
        entry
    }));
    let w = World::of(ops);
    let index = Arc::new(keeper_search::Indexes::open(vec![keeper_search::Domain {
        server: SERVER.to_owned(),
        source: w.source(),
        default: None,
        is_default_away: false,
        file: w._dir.path().join("graph.search"),
        texts: Arc::new(NoTexts),
        embedder: Some(Arc::new(Model)),
    }]));
    Arc::clone(&index).follow();
    let ready = || {
        let question = SearchQuestion {
            text: "quay".to_owned(),
            mode: GraphSearchMode::Words,
            nodes: false,
            nearest: None,
            most: 1,
            until: None,
        };
        let state = index.rank(SERVER, DB, &question).expect("an index").index;
        (state.words, state.meaning) == (GraphSearchState::Ready, GraphSearchState::Ready)
    };
    let started = Instant::now();
    while !ready() {
        assert!(started.elapsed() < Duration::from_secs(60), "built");
        std::thread::sleep(Duration::from_millis(20));
    }
    let mut w = w;
    w.d = module_over(
        Arc::clone(&w.replica) as Arc<dyn Replica>,
        Some(Arc::clone(&index) as Arc<dyn SearchIndex>),
    );
    let titles = |call: &str| format!("CALL {call} YIELD node, score RETURN node.title AS t");
    assert_eq!(
        w.rows(
            "CALL search.meaning('mooring fee') YIELD node, score \
             MATCH (f:Folder)-[:contains]->(node) \
             RETURN DISTINCT f.title, node.title, score > 0.9 AS near ORDER BY near DESC, f.title"
        )
        .await,
        json!([
            ["Notes", "Pilot station", true],
            ["Aside", "Jetty repairs", false],
            ["Notes", "Jetty repairs", false]
        ])
    );
    for (call, expected) in [
        ("search.words('mooring fee')", json!([["Pilot station"]])),
        (
            "search.words('mooring fee', 500)",
            json!([["Pilot station"]]),
        ),
        ("search.words('mooring', 1)", json!([["Pilot station"]])),
        (
            "search.best('quay')",
            json!([["Jetty repairs"], ["Pilot station"]]),
        ),
        ("search.words('jpg')", json!([])),
    ] {
        assert_eq!(w.rows(&titles(call)).await, expected, "{call}");
    }
    index.stop();
}

/// INV-18, JS/AD-2: a domain whose server refused this device, or that is
/// closed, is not searched, and that is not for want of a model.
#[tokio::test(flavor = "current_thread")]
async fn a_refused_or_closed_domain_finds_nothing() {
    let index = Arc::new(Index::of(of_harbour()));
    let w = World::searching(harbour(), &index);
    let query = "CALL search.meaning('mooring fee') YIELD node RETURN count(node)";
    assert_eq!(w.rows(query).await, json!([[2]]));
    assert_eq!(index.asked().len(), 1);
    for link in [LinkState::Refused, LinkState::Closed] {
        let refused = Recording::new(Arc::clone(&w.replica), link);
        let d = module(Arc::new(refused), Some(Arc::clone(&index)));
        let answer = d
            .call("graph.cypher", json!({"target": target(), "query": query}))
            .await
            .expect("an answer");
        assert_eq!(answer["rows"][0][0]["value"], json!(0), "{answer}");
        assert!(index.asked().is_empty());
    }
}

/// What the river map asks about a relationship whose name is pressed
/// (`places/relation.tsx`, E06-REQ-32): each answers with nodes alone, named
/// by the drive's own ids, in the order of their names.
#[tokio::test(flavor = "current_thread")]
async fn the_river_asks_about_a_relationship() {
    let w = World::of(harbour());
    let listed = "RETURN DISTINCT thing\nORDER BY thing.name";
    for (matched, expected) in [
        (
            format!("(note {{id: '{}'}})-[:links_to]->(thing)", id(TIDES)),
            vec![PILOT],
        ),
        (
            format!("(thing)-[:links_to]->(note {{id: '{}'}})", id(TIDES)),
            vec![JETTY, PILOT],
        ),
        (
            format!("(folder {{id: '{}'}})-[:contains*]->(thing)", id(HARBOUR)),
            vec![ASIDE, JETTY, NOTES, PILOT, TIDES],
        ),
        // The item pressed is not beside itself, though both its folders hold it.
        (
            format!(
                "(item {{id: '{}'}})<-[:contains]-(folder)-[:contains]->(thing)",
                id(JETTY)
            ),
            vec![PILOT, TIDES],
        ),
    ] {
        let query = format!("MATCH {matched}\n{listed}");
        let answer = w.ask(&query).await;
        assert_eq!(answer.problem, None, "{query}");
        assert_eq!(answer.columns, ["thing"]);
        let found: Vec<&str> = (answer.rows.iter())
            .map(|row| row[0].nodes[0].node.id.as_str())
            .collect();
        let expected: Vec<String> = expected.into_iter().map(id).collect();
        assert_eq!(found, expected, "{query}");
    }
}
