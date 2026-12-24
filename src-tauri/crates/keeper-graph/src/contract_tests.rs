//! The graph contract as keeper compiles it: the shared tag vectors under
//! keeper's one tag policy, the `graph.apply` payload rules and acceptance
//! algebra (whose tags are canonical under that policy), and the schema
//! IR's graph scopes.

use serde_json::{Map, Value};

use super::protocol::candidate::{self, State, Verdict};
use super::protocol::change;
use super::protocol::delta::Op;
use super::protocol::scope::{
    CLIENT_VARIABLE, GRAPH_TABLES, GRAPH_VARIABLE, HISTORY_TABLES, HISTORY_VARIABLE,
    PROPOSAL_TABLE, PROPOSAL_VARIABLE, RECEIPT_TABLE, REVIEWER_TABLE, REVIEWER_VARIABLE,
    STATE_TABLES,
};
use super::protocol::SCHEMA_VERSION;
use keeper_graph_protocol::tag::normalise;

const CORPUS: &str = include_str!("../../../../syncular/knowledge-graph.vectors.json");

/// `value` with every `{NAME}` of the entry's `fills` expanded.
fn expand(value: &Value, fills: &Map<String, Value>) -> Value {
    match value {
        Value::String(text) => {
            let mut text = text.clone();
            for (name, fill) in fills {
                let piece = fill["text"].as_str().expect("fill text").repeat(
                    usize::try_from(fill["count"].as_u64().expect("count")).expect("count"),
                );
                text = text.replace(&format!("{{{name}}}"), &piece);
            }
            Value::String(text)
        }
        Value::Array(items) => Value::Array(items.iter().map(|i| expand(i, fills)).collect()),
        Value::Object(members) => Value::Object(
            members
                .iter()
                .map(|(k, v)| (k.clone(), expand(v, fills)))
                .collect(),
        ),
        other => other.clone(),
    }
}

fn entries(key: &str) -> Vec<Value> {
    let corpus: Value = serde_json::from_str(CORPUS).expect("vectors");
    let entries = corpus[key].as_array().expect(key).clone();
    assert!(!entries.is_empty(), "{key}");
    entries
        .iter()
        .map(|entry| match entry.get("fills") {
            Some(Value::Object(fills)) => expand(entry, fills),
            _ => entry.clone(),
        })
        .collect()
}

/// An accepted graph held as the vector's images (`contents` optional).
struct Images(Value);

impl Images {
    fn rows(&self, table: &str) -> impl Iterator<Item = &Map<String, Value>> {
        self.0
            .get(table)
            .and_then(Value::as_array)
            .map_or(&[][..], Vec::as_slice)
            .iter()
            .map(|row| row.as_object().expect("image"))
    }
    fn find(&self, table: &str, key: &str, value: &str) -> Option<Map<String, Value>> {
        self.rows(table).find(|row| row[key] == value).cloned()
    }
    /// Rows of `table` matching `keep`, ascending by id, at most `limit`.
    fn select(
        &self,
        table: &str,
        limit: usize,
        keep: impl Fn(&Map<String, Value>) -> bool,
    ) -> Vec<Map<String, Value>> {
        let mut rows: Vec<_> = self.rows(table).filter(|r| keep(r)).cloned().collect();
        rows.sort_by(|a, b| a["id"].as_str().cmp(&b["id"].as_str()));
        rows.truncate(limit);
        rows
    }
}

impl State for Images {
    fn node(&self, id: &str) -> Option<Map<String, Value>> {
        self.find("nodes", "id", id)
    }
    fn edge(&self, id: &str) -> Option<Map<String, Value>> {
        self.find("edges", "id", id)
    }
    fn tag(&self, text: &str) -> Option<Map<String, Value>> {
        self.find("tags", "text", text)
    }
    fn membership(&self, node_id: &str, tag_id: &str) -> Option<Map<String, Value>> {
        self.rows("node_tags")
            .find(|row| row["node_id"] == node_id && row["tag_id"] == tag_id)
            .cloned()
    }
    fn contains_into(&self, to_ids: &[String], limit: usize) -> Vec<Map<String, Value>> {
        self.select("edges", limit, |row| {
            row["type"] == "contains"
                && row["lifecycle"] == "active"
                && to_ids.iter().any(|id| row["to_id"] == id.as_str())
        })
    }
    fn content(&self, id: &str) -> Option<Map<String, Value>> {
        self.find("contents", "id", id)
    }
    fn contents_of(&self, owner_id: &str, limit: usize) -> Vec<Map<String, Value>> {
        self.select("contents", limit, |row| row["owner_node_id"] == owner_id)
    }
    fn sources_from(&self, from_id: &str, limit: usize) -> Vec<Map<String, Value>> {
        self.select("edges", limit, |row| {
            row["type"] == "sources" && row["lifecycle"] == "active" && row["from_id"] == from_id
        })
    }
    fn incident_active(&self, node_ids: &[String], limit: usize) -> Vec<Map<String, Value>> {
        self.select("edges", limit, |row| {
            row["lifecycle"] == "active"
                && node_ids
                    .iter()
                    .any(|id| row["from_id"] == id.as_str() || row["to_id"] == id.as_str())
        })
    }
    fn merged_into(&self, node_ids: &[String], limit: usize) -> Vec<Map<String, Value>> {
        self.select("nodes", limit, |row| {
            node_ids
                .iter()
                .any(|id| row["merged_into_id"] == id.as_str())
        })
    }
    fn file_ref(&self, entry_id: &str) -> Option<Map<String, Value>> {
        self.find("file_refs", "entry_id", entry_id)
    }
}

#[test]
fn change_vectors_parse_or_refuse() {
    for entry in entries("changes") {
        let id = entry["id"].as_str().expect("id");
        let payload =
            super::protocol::value::parse(entry["json"].as_str().expect("json").as_bytes())
                .expect("payload JSON");
        let parsed = change::parse(&payload, normalise);
        match entry.get("refusal").and_then(Value::as_str) {
            Some(code) => assert_eq!(parsed.map(|_| ()).map_err(|r| r.code()), Err(code), "{id}"),
            None => {
                let change = parsed.unwrap_or_else(|r| panic!("{id}: {r}"));
                // What a client builds is what the server reads back.
                assert_eq!(
                    change::parse(&change.payload(), normalise),
                    Ok(change),
                    "{id}"
                );
            }
        }
    }
}

#[test]
fn content_vectors_reproduce() {
    use super::protocol::content::{revise, Revision};
    for entry in entries("contents") {
        let id = entry["id"].as_str().expect("id");
        let before = entry["before"].as_object().expect("before");
        let revision = revise(before, entry["update"].as_object().expect("update"));
        if let Some(code) = entry.get("refusal").and_then(Value::as_str) {
            assert_eq!(
                revision,
                Revision::Refused(match code {
                    "change_limit" => super::protocol::Refusal::ChangeLimit,
                    _ => super::protocol::Refusal::InvalidChange,
                }),
                "{id}"
            );
        } else if let Some(detail) = entry.get("conflict") {
            assert_eq!(revision, Revision::Conflict(detail.clone()), "{id}");
        } else {
            let op: Op = serde_json::from_value(entry["op"].clone()).expect("op");
            assert_eq!(revision, Revision::Accepted(op.clone()), "{id}");
            assert_eq!(
                super::protocol::delta::digest(std::slice::from_ref(&op)).expect("digest"),
                entry["delta_digest"],
                "{id}"
            );
        }
    }
}

#[test]
fn algebra_vectors_reproduce() {
    for entry in entries("algebra") {
        let id = entry["id"].as_str().expect("id");
        let change = change::parse(&entry["payload"], normalise)
            .unwrap_or_else(|r| panic!("{id}: payload {r}"));
        let mut minted = entry["mint"]
            .as_array()
            .expect("mint")
            .iter()
            .map(|m| m.as_str().expect("minted id").to_owned());
        let mut mint = || minted.next().expect("enough minted ids");
        // A vector's `stamp` is the acceptance a verification is stamped
        // with; without one, a fixed stamp no other vector names.
        let stamp = entry.get("stamp");
        let actor = stamp
            .and_then(|s| s["actor_id"].as_str())
            .unwrap_or("vector-actor");
        let stamp = candidate::Stamp {
            time_ms: stamp.and_then(|s| s["time_ms"].as_u64()).unwrap_or(1),
            actor_id: actor,
        };
        let verdict = candidate::apply(&Images(entry["state"].clone()), &change, &stamp, &mut mint);
        if let Some(code) = entry.get("refusal").and_then(Value::as_str) {
            assert_eq!(
                match verdict {
                    Verdict::Refused(r) => Some(r.code()),
                    _ => None,
                },
                Some(code),
                "{id}"
            );
        } else if let Some(detail) = entry.get("conflict") {
            assert_eq!(verdict, Verdict::Conflict(detail.clone()), "{id}");
        } else {
            let Verdict::Accepted(effects) = verdict else {
                panic!("{id}: {verdict:?}");
            };
            let ops: Vec<Op> = serde_json::from_value(entry["ops"].clone()).expect("ops");
            assert_eq!(effects.ops, ops, "{id}");
            assert_eq!(effects.delta_digest, entry["delta_digest"], "{id}");
            assert_eq!(Value::Array(effects.affected), entry["affected"], "{id}");
        }
    }
}

#[test]
fn shared_tag_vectors_hold_under_the_notes_policy() {
    let corpus: Value = serde_json::from_str(CORPUS).expect("vectors");
    let tags = corpus["tags"].as_array().expect("tags");
    assert!(!tags.is_empty());
    for tag in tags {
        let input = tag["input"].as_str().expect("input");
        assert_eq!(
            keeper_graph_protocol::tag::normalise(input).as_deref(),
            tag["canonical"].as_str(),
            "{input:?}"
        );
    }
}

/// Every graph table carries exactly one scope variable: `kg_graph` on the
/// state, `kg_history` on the ledger (schema 9, story 115.6), `kg_client`
/// on receipts, `kg_proposal` on proposals and `kg_reviewer` on the
/// reviewer's inbox (schema 16); no other table carries any of them, and
/// every unit template naming one names nothing else.
#[test]
fn compiled_schema_scopes_graph_tables_by_one_variable() {
    let ir = keeper_replica::schema().expect("schema");
    // The contract's head is 20 (116.5's `kg_file_refs` at 13, 116.6's files review tables at 14,
    // 122.6's `files_facts` at 15, the reviewer inbox `kg_proposal_reviewers` at 16, 120.2's agent
    // writes at 17, 117.3's `kg_contents.generated_by` at 18, the A2UI tables at 19, rooms and
    // live files at 20); the worker protocol's tables are still 8's (the frames carry no
    // `generated_by`; a consumer derives it from the events, `generated::Marks`).
    assert_eq!(ir["schemaVersion"], 20);
    assert_eq!(SCHEMA_VERSION, 8);
    let tables = ir["tables"].as_array().expect("tables");
    let scopes = |name: &str| -> Vec<(String, String)> {
        let table = tables
            .iter()
            .find(|t| t["name"] == name)
            .unwrap_or_else(|| panic!("{name} missing"));
        table["scopes"]
            .as_array()
            .expect("scopes")
            .iter()
            .map(|s| {
                (
                    s["variable"].as_str().expect("variable").to_owned(),
                    s["column"].as_str().expect("column").to_owned(),
                )
            })
            .collect()
    };
    assert_eq!(
        GRAPH_TABLES.len(),
        STATE_TABLES.len() + HISTORY_TABLES.len()
    );
    for table in STATE_TABLES {
        assert_eq!(
            scopes(table),
            [(GRAPH_VARIABLE.to_owned(), "graph".to_owned())],
            "{table}"
        );
    }
    for table in HISTORY_TABLES {
        assert_eq!(
            scopes(table),
            [(HISTORY_VARIABLE.to_owned(), "graph".to_owned())],
            "{table}"
        );
    }
    assert_eq!(
        scopes(RECEIPT_TABLE),
        [(CLIENT_VARIABLE.to_owned(), "client_scope".to_owned())]
    );
    assert_eq!(
        scopes(PROPOSAL_TABLE),
        [(PROPOSAL_VARIABLE.to_owned(), "proposer_actor".to_owned())]
    );
    assert_eq!(
        scopes(REVIEWER_TABLE),
        [(REVIEWER_VARIABLE.to_owned(), "reviewer_actor".to_owned())]
    );
    for table in tables {
        let name = table["name"].as_str().expect("name");
        if name.starts_with("kg_") {
            assert!(
                GRAPH_TABLES.contains(&name)
                    || [RECEIPT_TABLE, PROPOSAL_TABLE, REVIEWER_TABLE].contains(&name),
                "{name}"
            );
            continue;
        }
        for (variable, _) in scopes(name) {
            assert!(!variable.starts_with("kg_"), "{name} carries {variable}");
        }
    }
    for template in ir["subscriptions"].as_array().expect("subscriptions") {
        let variables: Vec<&str> = template["scopes"]
            .as_array()
            .expect("scopes")
            .iter()
            .map(|scope| scope["variable"].as_str().expect("variable"))
            .collect();
        if variables.iter().any(|variable| variable.starts_with("kg_")) {
            assert_eq!(variables.len(), 1, "{template}");
        }
    }
}

/// Schema 16: the compiled `kg_proposal_reviewers` holds exactly the
/// protocol's inbox row and the author stamp (never the change or the
/// source labels), with the index a transition updates by and the one
/// `graph.proposals` reads one reviewer's open rows in revision-id order by.
#[test]
fn compiled_reviewer_inbox_is_the_protocol_row() {
    let ir = keeper_replica::schema().expect("schema");
    let table = ir["tables"]
        .as_array()
        .expect("tables")
        .iter()
        .find(|t| t["name"] == REVIEWER_TABLE)
        .expect("kg_proposal_reviewers");
    let columns: Vec<&str> = table["columns"]
        .as_array()
        .expect("columns")
        .iter()
        .map(|c| c["name"].as_str().expect("column name"))
        .collect();
    let row = super::protocol::inbox::ReviewerRow {
        id: String::new(),
        graph: String::new(),
        reviewer_actor: String::new(),
        proposal_id: String::new(),
        revision: String::new(),
        status: String::new(),
        proposer_actor: String::new(),
        expires_at_ms: None,
        created_at_ms: 0,
        op_count: 0,
    };
    let fields = serde_json::to_value(row).expect("row");
    let mut expected: Vec<&str> = fields
        .as_object()
        .expect("object")
        .keys()
        .map(String::as_str)
        .collect();
    expected.extend(["author_actor", "author_client"]);
    let mut sorted = columns.clone();
    sorted.sort_unstable();
    expected.sort_unstable();
    assert_eq!(sorted, expected);
    let indexes: Vec<(String, Vec<String>)> = table["indexes"]
        .as_array()
        .expect("indexes")
        .iter()
        .map(|i| {
            (
                i["name"].as_str().expect("index name").to_owned(),
                serde_json::from_value(i["columns"].clone()).expect("index columns"),
            )
        })
        .collect();
    assert!(indexes.contains(&(
        "kg_proposal_reviewers_revision".to_owned(),
        vec!["proposal_id".to_owned(), "revision".to_owned()]
    )));
    assert!(indexes.contains(&(
        "kg_proposal_reviewers_open".to_owned(),
        ["reviewer_actor", "status", "proposal_id", "revision"]
            .map(str::to_owned)
            .to_vec()
    )));
}

/// README *The knowledge graph* reserves `kg_vectors` by name only (story 116.5, G-6).
#[test]
fn no_vectors_table_or_scope_is_granted() {
    const MANIFEST: &str = include_str!("../../../../syncular/syncular.json");
    let manifest: Value = serde_json::from_str(MANIFEST).expect("manifest");
    for table in manifest["tables"].as_array().expect("tables") {
        assert_ne!(table["name"], "kg_vectors", "{table}");
        for scope in table["scopes"].as_array().expect("table scopes") {
            let pattern = scope
                .as_str()
                .or_else(|| scope.get("pattern").and_then(Value::as_str))
                .expect("scope pattern");
            assert!(!pattern.contains("kg_vectors"), "{table}");
        }
    }
    for subscription in manifest["subscriptions"].as_array().expect("subscriptions") {
        for (key, value) in subscription["scopes"]
            .as_object()
            .expect("subscription scopes")
        {
            assert!(!key.contains("kg_vectors"), "{subscription}");
            assert!(
                !value.as_str().expect("scope value").contains("kg_vectors"),
                "{subscription}"
            );
        }
    }
    let ir = keeper_replica::schema().expect("schema");
    for table in ir["tables"].as_array().expect("ir tables") {
        assert_ne!(table["name"], "kg_vectors", "{table}");
        for scope in table["scopes"].as_array().expect("ir table scopes") {
            assert_ne!(scope["variable"], "kg_vectors", "{table}");
        }
    }
}
