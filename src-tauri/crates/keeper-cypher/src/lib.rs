//! openCypher's reading language over a graph held in memory (JS/AD-4):
//! the parser, the checks and the evaluator behind `graph.cypher`.
//!
//! A leaf: it links no first-party crate and does no I/O. The caller hands
//! it the graph, the limits and the procedures, and gets a table or the
//! mistake, placed in the query's own text.
