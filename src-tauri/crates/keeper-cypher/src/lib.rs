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
