//! What `CALL` can call: the graph's own names here, and whatever the
//! caller adds through [`Procedures`] (JS/AD-5's `search.*`).

use crate::graph::Graph;
use crate::plan::Ex;
use crate::problem::{Problem, Span};
use crate::value::Value;

/// A procedure: what it takes and what it yields.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Procedure {
    pub name: &'static str,
    /// The values it takes, in order.
    pub takes: &'static [&'static str],
    /// How many of them must be given.
    pub least: usize,
    pub yields: &'static [Column],
    /// `search.words(text[, most]) YIELD node, score`.
    pub signature: &'static str,
    pub summary: &'static str,
}

/// One column a procedure yields.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Column {
    pub name: &'static str,
    /// It holds nodes, so a query may name their properties.
    pub node: bool,
}

/// Why a procedure does not answer a call, and which of its words is at
/// fault.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Refusal {
    /// The value at fault, by its place in the call; without one it is the
    /// procedure's name.
    pub value: Option<usize>,
    /// One sentence for the person who asked.
    pub message: String,
    /// What to put in place of those words.
    pub replacement: Option<String>,
}

impl Refusal {
    /// The mistake it is in a query that writes the procedure's name at
    /// `name` and gives it `values`.
    pub(crate) fn placed(self, name: Span, values: &[Ex]) -> Box<Problem> {
        let value = self.value.and_then(|at| values.get(at));
        let mut problem = Problem::mistake(value.map_or(name, |value| value.span), self.message);
        problem.replacement = self.replacement;
        problem
    }
}

/// The procedures a caller adds to the language's own.
pub trait Procedures {
    fn list(&self) -> &[Procedure];

    /// Whether procedure `name` can be called with `values`, before the query
    /// runs: a value that only a row tells is `None`. Nothing is looked for.
    ///
    /// # Errors
    ///
    /// What [`Procedures::call`] would refuse whatever the rows are.
    fn check(&self, _name: &str, _values: &[Option<&Value>]) -> Result<(), Refusal> {
        Ok(())
    }

    /// The rows of procedure `name`, each with one value a column it yields:
    /// a text, a number, a yes or no, or a node of `graph`. The time it takes
    /// is the query's.
    ///
    /// # Errors
    ///
    /// Why it cannot answer.
    fn call(&self, name: &str, values: &[Value], graph: &Graph)
        -> Result<Vec<Vec<Value>>, Refusal>;
}

/// No procedures but the language's own.
#[derive(Clone, Copy, Debug, Default)]
pub struct NoProcedures;

impl Procedures for NoProcedures {
    fn list(&self) -> &[Procedure] {
        &[]
    }

    fn call(&self, _: &str, _: &[Value], _: &Graph) -> Result<Vec<Vec<Value>>, Refusal> {
        Err(Refusal {
            value: None,
            message: "There is no such procedure.".to_owned(),
            replacement: None,
        })
    }
}

const fn text(name: &'static str) -> Column {
    Column { name, node: false }
}

/// The language's own procedures: the names the graph uses.
pub(crate) const DATABASE: &[Procedure] = &[
    Procedure {
        name: "db.labels",
        takes: &[],
        least: 0,
        yields: &[text("label")],
        signature: "db.labels() YIELD label",
        summary: "The kinds of nodes there are, most of them first.",
    },
    Procedure {
        name: "db.relationshipTypes",
        takes: &[],
        least: 0,
        yields: &[text("relationshipType")],
        signature: "db.relationshipTypes() YIELD relationshipType",
        summary: "The types of relations there are, most of them first.",
    },
    Procedure {
        name: "db.propertyKeys",
        takes: &[],
        least: 0,
        yields: &[text("propertyKey")],
        signature: "db.propertyKeys() YIELD propertyKey",
        summary: "The names of all properties, in order.",
    },
];

/// The rows of one of [`DATABASE`]'s procedures; `None` for another name.
pub(crate) fn database(name: &str, graph: &Graph) -> Option<Vec<Vec<Value>>> {
    let names: Vec<_> = match name {
        "db.labels" => (graph.kinds_here().iter())
            .map(|(id, _)| graph.kinds.get(*id))
            .collect(),
        "db.relationshipTypes" => (graph.sorts_here().iter())
            .map(|(id, _)| graph.sorts.get(*id))
            .collect(),
        "db.propertyKeys" => graph.keys_here(),
        _ => return None,
    };
    Some(names.into_iter().map(|n| vec![Value::Text(n)]).collect())
}
