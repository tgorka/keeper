//! The drive the tests ask: a few folders, five files that link to each
//! other in a round, a concept and two tags. Fictional.
#![allow(dead_code)] // Each test file takes what it needs.

use std::time::Duration;

use keeper_cypher::{
    Budget, Cause, Graph, NoProcedures, NodeId, Params, Problem, Procedures, Table, Value,
};
use serde_json::{json, Value as Json};

/// 2026-12-22T10:00:00Z.
pub const NOW: i64 = 1_797_933_600_000;

pub fn properties(json: Json) -> Vec<(String, Value)> {
    let Json::Object(members) = json else {
        panic!("an object");
    };
    members
        .into_iter()
        .map(|(key, value)| (key, Value::from_json(&value)))
        .collect()
}

pub struct Drawing(pub keeper_cypher::GraphBuilder, Vec<(String, NodeId)>, u32);

impl Drawing {
    pub fn new() -> Self {
        let builder = Graph::builder()
            .also_kind("Folder", "Collection")
            .also_kind("File", "Resource")
            .knows_kind("Vocabulary")
            .knows_relation("sources")
            .knows_node_key("description");
        Self(builder, Vec::new(), 0)
    }

    pub fn node(&mut self, id: &str, kind: &str, title: &str, more: Json) {
        let mut all = properties(json!({"id": id, "kind": kind, "title": title, "name": title}));
        all.extend(properties(more));
        // A node without tags has an empty list of them; a tag has none.
        if kind != "Tag" && !all.iter().any(|(key, _)| key == "tags") {
            all.extend(properties(json!({"tags": []})));
        }
        let node = self.0.node(
            kind,
            all.iter().map(|(key, value)| (key.as_str(), value.clone())),
        );
        self.1.push((id.to_owned(), node));
    }

    pub fn relation(&mut self, name: &str, from: &str, to: &str, more: Json) {
        let at = |id: &str| self.1.iter().find(|(i, _)| i == id).expect("a node").1;
        self.2 += 1;
        let mut all = properties(json!({"id": format!("r{}", self.2)}));
        all.extend(properties(more));
        let ends = (at(from), at(to));
        self.0.relation(
            name,
            ends.0,
            ends.1,
            all.iter().map(|(key, value)| (key.as_str(), value.clone())),
        );
    }
}

pub fn drive() -> Graph {
    let mut d = Drawing::new();
    for (id, title) in [
        ("drive", "Drive"),
        ("notes", "Notes"),
        ("work", "Work"),
        ("archive", "Archive"),
        ("empty", "Empty"),
    ] {
        d.node(id, "Collection", title, json!({}));
    }
    d.node(
        "plan",
        "Resource",
        "Plan",
        json!({"okf:status": "draft", "okf:importance": 80, "extension": "md", "date": "2026-12-18",
               "tags": ["plan", "work"], "okf:extra": {"author": "Ana", "pages": 3}}),
    );
    d.node(
        "report",
        "Resource",
        "Report",
        json!({"okf:status": "done", "okf:importance": 20, "extension": "pdf",
               "date": "2026-11-02", "tags": ["work"]}),
    );
    d.node(
        "lodz",
        "Resource",
        "Łódź",
        json!({"extension": "md", "date": "2026-12-01"}),
    );
    d.node(
        "diary",
        "Resource",
        "Diary",
        json!({"okf:status": "draft", "extension": "md"}),
    );
    d.node(
        "old",
        "Resource",
        "Old",
        json!({"extension": "txt", "date": "2019-01-31"}),
    );
    d.node("harbor", "Concept", "Harbor", json!({"okf:importance": 50}));
    d.node("t-work", "Tag", "work", json!({"text": "work"}));
    d.node("t-plan", "Tag", "plan", json!({"text": "plan"}));
    for (from, to, key) in [
        ("drive", "notes", "a"),
        ("drive", "work", "b"),
        ("drive", "empty", "c"),
        ("notes", "plan", "a"),
        ("notes", "lodz", "b"),
        ("notes", "diary", "c"),
        ("work", "report", "a"),
        ("work", "archive", "b"),
        ("archive", "old", "a"),
    ] {
        d.relation("contains", from, to, json!({"order_key": key}));
    }
    for (from, to) in [
        ("plan", "report"),
        ("plan", "lodz"),
        ("diary", "plan"),
        ("report", "diary"),
    ] {
        d.relation("okf:links_to", from, to, json!({}));
    }
    d.relation(
        "okf:about",
        "plan",
        "harbor",
        json!({"okf:predicate": "on"}),
    );
    d.relation("HAS_TAG", "plan", "t-work", json!({}));
    d.relation("HAS_TAG", "plan", "t-plan", json!({}));
    d.relation("HAS_TAG", "report", "t-work", json!({}));
    d.0.build()
}

pub struct Limits {
    pub steps: u64,
    pub rows: usize,
    pub bytes: usize,
    pub answers: usize,
}

pub const LIMITS: Limits = Limits {
    steps: 5_000_000,
    rows: 50_000,
    bytes: 160 * 1024 * 1024,
    answers: 1000,
};

/// What `query` answers. No time passes: a query stops where its other limits
/// say, on a busy machine and on a quiet one.
pub fn ask_with(
    graph: &Graph,
    query: &str,
    params: &Params,
    procedures: &dyn Procedures,
    limits: &Limits,
) -> Result<Table, Box<Problem>> {
    ask_by(&|| Duration::ZERO, graph, query, params, procedures, limits)
}

/// The same by a clock of the caller's.
pub fn ask_by(
    clock: &dyn Fn() -> Duration,
    graph: &Graph,
    query: &str,
    params: &Params,
    procedures: &dyn Procedures,
    limits: &Limits,
) -> Result<Table, Box<Problem>> {
    let budget = Budget {
        steps: limits.steps,
        rows: limits.rows,
        bytes: limits.bytes,
        answers: limits.answers,
        printed: 16 << 20,
        hops: 15,
        deadline: Duration::from_secs(5),
        clock,
        cancelled: None,
        now_ms: NOW,
        seed: 7,
    };
    keeper_cypher::run(query, graph, params, procedures, &budget)
}

pub fn ask(graph: &Graph, query: &str) -> Result<Table, Box<Problem>> {
    ask_with(graph, query, &Params::new(), &NoProcedures, &LIMITS)
}

pub fn check(graph: &Graph, query: &str) -> Result<(), Box<Problem>> {
    keeper_cypher::check(query, graph, &Params::new(), &NoProcedures)
}

pub fn rows(graph: &Graph, table: &Table) -> Vec<Json> {
    table
        .rows
        .iter()
        .map(|row| row.iter().map(|value| value.to_json(graph)).collect())
        .collect()
}

/// The beginnings of the right query `query` that are called wrong while it
/// is written, each with why. A single letter may be: the story wants
/// `RETURN m` marked although `max(…)` begins so.
pub fn called_wrong(graph: &Graph, query: &str) -> Vec<String> {
    called_wrong_with(graph, query, &NoProcedures)
}

pub fn called_wrong_with(graph: &Graph, query: &str, procedures: &dyn Procedures) -> Vec<String> {
    let mut wrong = Vec::new();
    for (end, _) in query.char_indices() {
        let begun = &query[..end];
        let answer = keeper_cypher::check(begun, graph, &Params::new(), procedures);
        let Err(problem) = answer else {
            continue;
        };
        let words = &begun[problem.span.start..problem.span.end];
        if problem.cause != Cause::Unfinished && words.chars().count() > 1 {
            wrong.push(format!("{begun}\n  {problem:?}"));
        }
    }
    wrong
}
