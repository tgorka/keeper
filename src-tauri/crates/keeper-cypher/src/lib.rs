//! openCypher's reading language over a graph held in memory (JS/AD-4):
//! the parser, the checks and the evaluator behind `graph.cypher`.
//!
//! A leaf: it links no first-party crate and does no I/O. The caller hands
//! it the graph, the limits and the procedures, and gets a table or the
//! mistake, placed in the query's own text.
//!
//! - **A text becomes a plan** in two steps: [`parser`] reads it, [`check`]
//!   finds every name in the graph and every variable in the query. Both
//!   stop at the first mistake with its exact range, and know a text that is
//!   only not finished from one that is wrong ([`Cause`]).
//! - **A plan runs in one row of slots.** A clause changes the row and hands
//!   it on; nothing is kept but what is sorted, grouped or compared, and
//!   that is counted ([`Budget`]).
//! - **A pattern is searched** from where the fewest nodes can stand
//!   ([`order`]), a relation at a time ([`search`]).

// A key's hash and order are its words and values. What changes in one is
// only whose budget its bytes are given back to.
#![allow(clippy::mutable_key_type)]

mod ast;
mod budget;
mod calls;
mod check;
mod eval;
mod functions;
mod graph;
mod lexer;
mod names;
mod order;
mod parser;
mod pattern;
mod plan;
mod problem;
mod procedures;
mod run;
mod search;
mod time;
mod value;
#[cfg(test)]
mod weighed;

use std::collections::BTreeMap;
use std::time::Duration;

use budget::Meter;
use check::{Against, Last};
use graph::Lookups;

pub use budget::{Budget, LONGEST};
pub use functions::{functions, Word};
pub use graph::{Graph, GraphBuilder};
pub use lexer::{name_literal, text_literal};
pub use names::NameOf;
pub use problem::{utf16, Cause, Problem, Span};
pub use procedures::{
    Column, NoProcedures, NoRoom, Procedure, Procedures, Refusal, Room, Share, Unanswered,
};
pub use run::Table;
pub use value::{List, Map, NodeId, Path, RelId, Value};

/// The values of a query's `$parameters`, by name.
pub type Params = BTreeMap<String, Value>;

/// The steps a query is checked in where nobody holds a clock to it.
const CHECKED: u64 = 1_000_000;

/// `text` read and checked, with what `meter` has left.
fn ready<'a>(
    text: &'a str,
    against: Against<'a>,
    meter: &mut Meter<'a>,
    lookups: &mut Lookups,
) -> problem::Fallible<check::Checked> {
    if text.len() > LONGEST {
        return Err(Problem::limit(
            Span::new(LONGEST, text.len()),
            format!("A query has at most {} KiB of text.", LONGEST / 1024),
        ));
    }
    // Reading takes time in proportion to the text and no more.
    meter.walk(text.len() * 16, Span::default())?;
    match parser::parse(text) {
        Ok((query, half)) => {
            let last = if half { Last::Half } else { Last::Whole };
            check::check(text, &query, against, (meter, lookups), last)
        }
        // A mistake made before the end is told although the end is missing.
        Err(unread) => {
            if let Some(query) = &unread.so_far {
                let earlier = check::check(text, query, against, (meter, lookups), Last::Missing);
                if let Err(earlier) = earlier {
                    if earlier.cause != Cause::Unfinished {
                        return Err(earlier);
                    }
                }
            }
            Err(unread.problem)
        }
    }
    // A limit met by no words in particular is that of all of them.
    .map_err(|problem| problem.met_at(Span::new(0, text.len())))
}

/// Whether `text` is a query `graph` can answer, for a caller without a
/// clock: only its steps are counted.
///
/// # Errors
///
/// The first mistake in it, or that it is not finished.
pub fn check(
    text: &str,
    graph: &Graph,
    params: &Params,
    procedures: &dyn Procedures,
) -> Result<(), Box<Problem>> {
    let budget = Budget {
        steps: CHECKED,
        rows: 0,
        bytes: usize::MAX,
        answers: 0,
        printed: 0,
        hops: 0,
        deadline: Duration::MAX,
        clock: &|| Duration::ZERO,
        cancelled: None,
        now_ms: 0,
        seed: 0,
    };
    check_within(text, graph, params, procedures, &budget)
}

/// Whether `text` is a query `graph` can answer, found out within `budget`:
/// a check is stopped like a run, by the same limits and in the same words.
///
/// # Errors
///
/// The first mistake in it, that it is not finished, or the limit it met.
pub fn check_within(
    text: &str,
    graph: &Graph,
    params: &Params,
    procedures: &dyn Procedures,
    budget: &Budget<'_>,
) -> Result<(), Box<Problem>> {
    let against = Against {
        graph,
        params,
        procedures,
    };
    let mut meter = Meter::new(budget);
    ready(text, against, &mut meter, &mut Lookups::default()).map(|_| ())
}

/// The answer of `graph` to `text`, within `budget`.
///
/// # Errors
///
/// The first mistake in it, a value it cannot work with, or the limit it
/// met.
pub fn run(
    text: &str,
    graph: &Graph,
    params: &Params,
    procedures: &dyn Procedures,
    budget: &Budget<'_>,
) -> Result<Table, Box<Problem>> {
    let against = Against {
        graph,
        params,
        procedures,
    };
    let (mut meter, mut lookups) = (Meter::new(budget), Lookups::default());
    // The values it is given are part of what it holds.
    let given = params.values().map(Value::weight);
    let given = given.fold(0, usize::saturating_add);
    let _given = meter.take(given, Span::new(0, text.len()))?;
    let checked = ready(text, against, &mut meter, &mut lookups)?;
    let mut run = eval::Run::new(graph, procedures, (meter, lookups));
    run::answer(&mut run, &checked)
}

/// Whether `text` can touch graph nodes, relations, procedures, or graph-defined
/// vocabulary. Returns `false` only for syntactically complete queries composed
/// solely of graphless clauses (`RETURN`, `WITH`, `UNWIND`) and pure expressions
/// (such as `"RETURN 1"`), allowing callers to evaluate them without loading a
/// full graph snapshot into memory.
#[must_use]
pub fn needs_graph(text: &str) -> bool {
    if text.len() > LONGEST {
        return true;
    }
    let Ok((query, half)) = parser::parse(text) else {
        return true;
    };
    if half {
        return true;
    }
    query_needs_graph(&query)
}

fn query_needs_graph(query: &ast::Query) -> bool {
    query.parts.iter().any(|part| {
        part.iter().any(|clause| match clause {
            ast::Clause::Match { .. } | ast::Clause::Call(_) | ast::Clause::Sub { .. } => true,
            ast::Clause::Unwind { list, .. } => expr_needs_graph(list),
            ast::Clause::Project(proj) => {
                proj.items.iter().any(|item| expr_needs_graph(&item.expr))
                    || proj.order.iter().any(|(e, _)| expr_needs_graph(e))
                    || proj.skip.as_ref().is_some_and(expr_needs_graph)
                    || proj.limit.as_ref().is_some_and(expr_needs_graph)
                    || proj.filter.as_ref().is_some_and(expr_needs_graph)
            }
        })
    })
}

fn expr_needs_graph(expr: &ast::Expr) -> bool {
    use ast::Kind;
    match &expr.kind {
        Kind::Null
        | Kind::Bool(_)
        | Kind::Int(_)
        | Kind::Float(_)
        | Kind::Text(_)
        | Kind::Param(_)
        | Kind::Var(_)
        | Kind::CountStar => false,
        Kind::Missing
        | Kind::Prop(_, _)
        | Kind::Is(_, _)
        | Kind::Pattern(_)
        | Kind::Sub(_, _)
        | Kind::Projected { .. } => true,
        Kind::List(items) | Kind::And(items) | Kind::Or(items) | Kind::Xor(items) => {
            items.iter().any(expr_needs_graph)
        }
        Kind::Map(pairs) => pairs.iter().any(|(_, e)| expr_needs_graph(e)),
        Kind::Not(e) | Kind::Neg(e) | Kind::IsNull(e, _) => expr_needs_graph(e),
        Kind::Index(a, b) | Kind::TextOp(_, a, b) | Kind::In(a, b) => {
            expr_needs_graph(a) || expr_needs_graph(b)
        }
        Kind::Slice(of, from, to) => {
            expr_needs_graph(of)
                || from.as_deref().is_some_and(expr_needs_graph)
                || to.as_deref().is_some_and(expr_needs_graph)
        }
        Kind::Compare(first, rest) => {
            expr_needs_graph(first) || rest.iter().any(|(_, e)| expr_needs_graph(e))
        }
        Kind::Arith(first, rest) => {
            expr_needs_graph(first) || rest.iter().any(|(_, e)| expr_needs_graph(e))
        }
        Kind::Case { of, arms, other } => {
            of.as_deref().is_some_and(expr_needs_graph)
                || arms
                    .iter()
                    .any(|(w, t)| expr_needs_graph(w) || expr_needs_graph(t))
                || other.as_deref().is_some_and(expr_needs_graph)
        }
        Kind::Call { args, .. } => args.iter().any(expr_needs_graph),
        Kind::ListOf {
            list, filter, map, ..
        } => {
            expr_needs_graph(list)
                || filter.as_deref().is_some_and(expr_needs_graph)
                || map.as_deref().is_some_and(expr_needs_graph)
        }
        Kind::Quant { list, filter, .. } => expr_needs_graph(list) || expr_needs_graph(filter),
        Kind::Reduce {
            init, list, step, ..
        } => expr_needs_graph(init) || expr_needs_graph(list) || expr_needs_graph(step),
    }
}

#[cfg(test)]
mod perf_tests {
    use super::*;

    #[test]
    fn needs_graph_distinguishes_constant_and_graph_queries() {
        assert!(!needs_graph("RETURN 1"));
        assert!(!needs_graph("RETURN 1 + 2 AS n"));
        assert!(!needs_graph("UNWIND $ids AS x RETURN x"));
        assert!(needs_graph("MATCH (n) RETURN n"));
        assert!(needs_graph("RETURN EXISTS { MATCH (n) }"));
        assert!(needs_graph(
            "CALL search.words('hi') YIELD node RETURN node"
        ));
        assert!(needs_graph("MATCH (n"));
    }

    #[test]
    fn in_index_lookup_matches_deduped_nodes_within_tight_step_budget() {
        let mut builder = Graph::builder()
            .knows_kind("File")
            .knows_relation("links_to")
            .knows_node_key("id");
        let ids: Vec<NodeId> = (0..2_000u32)
            .map(|i| builder.node("File", [("id", Value::from(format!("n{i:04}")))]))
            .collect();
        for (i, &from) in ids.iter().enumerate() {
            for hop in 1..=5 {
                let to = ids[(i + hop) % ids.len()];
                builder.relation("links_to", from, to, []);
            }
        }
        let graph = builder.build();
        let params = Params::from([(
            "ids".to_owned(),
            Value::from(vec![
                Value::from("n0010"),
                Value::from("n1500"),
                Value::from("n0010"),
                Value::Null,
                Value::from("missing"),
            ]),
        )]);
        // A full scan of 2,000 nodes x 10 incident relations would exceed 20,000 steps;
        // `By::In` pays only the 2,000-step index charge plus the 2 matched nodes.
        let budget = Budget {
            steps: 3_500,
            rows: 100,
            bytes: 4 << 20,
            answers: 100,
            printed: 1 << 20,
            hops: 4,
            deadline: Duration::from_secs(5),
            clock: &|| Duration::ZERO,
            cancelled: None,
            now_ms: 0,
            seed: 0,
        };
        let table = run(
            "MATCH (n:File)-[r]-() WHERE n.id IN $ids RETURN n.id AS id, count(DISTINCT r) AS links ORDER BY id",
            &graph,
            &params,
            &NoProcedures,
            &budget,
        )
        .expect("index-backed IN query fits tight step budget");
        let got: Vec<(&str, i64)> = table
            .rows
            .iter()
            .filter_map(|row| match (&row[0], &row[1]) {
                (Value::Text(t), Value::Int(c)) => Some((&**t, *c)),
                _ => None,
            })
            .collect();
        assert_eq!(got, vec![("n0010", 10), ("n1500", 10)]);
    }

    #[test]
    fn in_index_lookup_deduplicates_repeated_values_and_meters_memory() {
        let mut builder = Graph::builder()
            .knows_kind("File")
            .knows_node_key("priority");
        // Skewed distribution: 2,000 "normal" nodes plus 400 unique priorities
        // so `alike` is low (~6) and the planner selects `By::In`.
        for _ in 0..2_000u32 {
            builder.node("File", [("priority", Value::from("normal"))]);
        }
        for i in 0..400u32 {
            builder.node("File", [("priority", Value::from(format!("p{i:03}")))]);
        }
        let graph = builder.build();
        let repeated = vec![Value::from("normal"); 2_000];
        let params = Params::from([("ids".to_owned(), Value::from(repeated))]);

        // Without deduplication, 2,000 repeats x 2,000 matching nodes x 4 bytes
        // would allocate 16 MB and sort 4,000,000 entries; with deduplication
        // `By::In` looks up "normal" once and holds only 8 KB of NodeIds.
        let tight_ok = Budget {
            steps: 20_000,
            rows: 100,
            bytes: 512 * 1024,
            answers: 10,
            printed: 64 * 1024,
            hops: 4,
            deadline: Duration::from_secs(5),
            clock: &|| Duration::ZERO,
            cancelled: None,
            now_ms: 0,
            seed: 0,
        };
        let table = run(
            "MATCH (n:File) WHERE n.priority IN $ids RETURN n.priority LIMIT 1",
            &graph,
            &params,
            &NoProcedures,
            &tight_ok,
        )
        .expect("deduplicated repeated IN values fit tight step and memory budgets");
        assert_eq!(table.rows, vec![vec![Value::from("normal")]]);

        // A budget too small for the matched NodeId buffer must fail cleanly
        // via metering rather than allocating unmetered memory.
        let tiny_bytes = Budget {
            bytes: 4 * 1024,
            ..tight_ok
        };
        let err = run(
            "MATCH (n:File) WHERE n.priority IN $ids RETURN n LIMIT 1",
            &graph,
            &params,
            &NoProcedures,
            &tiny_bytes,
        )
        .expect_err("tiny memory budget must stop By::In");
        assert_eq!(err.cause, Cause::Limit);
    }
}
