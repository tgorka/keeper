//! The search index of the drives this device holds (JS/AD-2, JS/AD-3):
//! words in FTS5 and meaning in vectors, over every node of a domain's
//! graph and every live file of its drive, one SQLite file per domain
//! beside its replica (`<actor>.search`).
//!
//! It reads the replica through [`keeper_ports::Source`]; what reads a
//! file's text and what embeds a passage are handed in by the composition.
//! It ranks for `graph.search` through [`keeper_graph_api::SearchIndex`].
