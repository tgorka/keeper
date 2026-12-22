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

use check::Last;

pub use budget::{Budget, LONGEST};
pub use functions::{functions, Word};
pub use graph::{Graph, GraphBuilder};
pub use lexer::{name_literal, text_literal};
pub use problem::{utf16, Cause, Problem, Span};
pub use procedures::{Column, NoProcedures, Procedure, Procedures, Refusal};
pub use run::Table;
pub use value::{List, Map, NodeId, Path, RelId, Value};

/// The values of a query's `$parameters`, by name.
pub type Params = BTreeMap<String, Value>;

/// `text` read and checked against `graph`.
fn ready(
    text: &str,
    graph: &Graph,
    params: &Params,
    procedures: &dyn Procedures,
) -> problem::Fallible<check::Checked> {
    if text.len() > LONGEST {
        return Err(Problem::limit(
            Span::new(LONGEST, text.len()),
            format!("A query has at most {} KiB of text.", LONGEST / 1024),
        ));
    }
    match parser::parse(text) {
        Ok((query, half)) => {
            let last = if half { Last::Half } else { Last::Whole };
            check::check(text, &query, graph, params, procedures, last)
        }
        // A mistake made before the end is told although the end is missing.
        Err(unread) => {
            if let Some(query) = &unread.so_far {
                if let Err(earlier) =
                    check::check(text, query, graph, params, procedures, Last::Missing)
                {
                    if earlier.cause == Cause::Mistake {
                        return Err(earlier);
                    }
                }
            }
            Err(unread.problem)
        }
    }
}

/// Whether `text` is a query `graph` can answer.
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
    ready(text, graph, params, procedures).map(|_| ())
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
    let checked = ready(text, graph, params, procedures)?;
    let mut run = eval::Run::new(graph, procedures, budget);
    // The values it is given are part of what it holds.
    let given = params.values().map(Value::weight);
    let _given = run
        .meter
        .take(given.fold(0, usize::saturating_add), checked.last)?;
    run::answer(&mut run, &checked)
}
