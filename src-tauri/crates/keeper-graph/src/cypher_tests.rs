//! `graph.cypher` over a real on-disk replica seeded as a sync leaves it,
//! through the real dispatcher (story 5.1 of the river's search). The
//! fixture is fictional: a harbour's folders, the documents that link to
//! each other, a concept, tags and files.

use std::time::{Duration, Instant};

use keeper_graph_api::{GraphFindVm, GraphRiverPriority};
use keeper_ports::RowOp;
use keeper_replica::SyncularReplica;
use keeper_runtime::LocalDispatcher;
use keeper_runtime_api::{ErrorCode, OpError};
use tempfile::{tempdir, TempDir};

use super::*;
use crate::river_tests::{dispatcher, edge, id, node, open, target, upsert, Seed, DB};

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
    s.node(NOTES, folder, "Notes", json!({"okf:importance": 90}));
    s.node(ASIDE, folder, "Aside", json!({}));
    s.node(
        TIDES,
        document,
        "Tide table",
        json!({"okf:type": "note", "okf:status": "draft", "okf:importance": 10,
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
/// tags has no `tags`, a tag has its id and text.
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
        ("MATCH (n) WHERE n.tags IS NOT NULL RETURN n.title, n.tags ORDER BY n.title",
         json!([["Pilot station", ["sea"]], ["Tide table", ["sea", "work/harbour"]]])),
        ("MATCH (t:Tag)<-[:HAS_TAG]-(n) RETURN t.text, count(n) AS c ORDER BY c DESC",
         json!([["sea", 2], ["work/harbour", 1]])),
        ("MATCH (t:Tag {text: 'sea'}) RETURN properties(t) AS p",
         json!([[{"id": id(TAGS), "text": "sea"}]])),
        // A stored key spelt as a field, and one spelt as another sort's.
        ("MATCH (n {title: 'Tide table'}) RETURN n.path, n.type, n.kind, n.name",
         json!([["Notes/Tide table", "note", "Resource", "Tide table"]])),
        ("MATCH ()-[r:about]->() RETURN r.type AS t, id(r) = r.id AS i", json!([["okf:about", true]])),
        ("MATCH (n {title: 'Tide table'}) RETURN n.priority, n.importance, n.date, n.extension, n.description, n.extra.mood",
         json!([["low", 10, "2026-12-18", "md", "When the water turns.", "calm"]])),
        ("MATCH (n {title: 'Jetty repairs'}) RETURN keys(n) AS k, n.lifecycle AS l, n.revision AS r",
         json!([[["id", "kind", "my:reviewed", "name", "okf:type", "path", "priority", "title"], "active", "1"]])),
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

/// An answer draws at most so many nodes: what is past them is said to be
/// there, and one row alone past them is a mistake with a way out.
#[tokio::test(flavor = "current_thread")]
async fn an_answer_draws_no_more_nodes_than_it_can_carry() {
    let mut s = Seed::new();
    s.node(1, "Collection", "Root", json!({"okf:profile_version": 2}));
    for i in 0..3_000u32 {
        s.member(
            1,
            10 + i,
            "Resource",
            &format!("Entry {i}"),
            json!({}),
            None,
        );
    }
    let w = World::of(s.ops);
    let many = w
        .ask("MATCH (n:File) WITH collect(n) AS all UNWIND [1, 2, 3] AS x RETURN x, all")
        .await;
    assert_eq!(
        (many.rows.len(), many.truncated, many.problem),
        (3, false, None)
    );
    let more = w
        .ask("MATCH (n:File) WITH collect(n) AS all UNWIND [1, 2, 3, 4] AS x RETURN x, all")
        .await;
    assert_eq!(
        (more.rows.len(), more.truncated, more.problem),
        (3, true, None)
    );
    let one = w
        .ask("MATCH (n:File) WITH collect(n) AS all RETURN [all, all, all, all] AS all")
        .await;
    let problem = one.problem.expect("too many");
    assert_eq!(
        problem.message,
        "One row holds more than 10 000 nodes and relations: return fewer, or count them."
    );
    assert!(one.rows.is_empty() && !one.truncated);
}

/// JS/AD-4 and OKR-5 at the size of the largest drive and beyond: how long
/// the graph takes to draw, and a question of one relation then. The limit
/// is a release build's; a debug build only prints.
#[tokio::test(flavor = "current_thread")]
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
        if !cfg!(debug_assertions) {
            assert!(times[38] <= Duration::from_millis(50), "{:?}", times[38]);
        }
    }
}
