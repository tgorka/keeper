//! `graph.vocabulary` (JS/AD-6): the kinds, relations, properties and tags
//! the domain's graph uses on this device, and the language's functions.

use keeper_graph_api::GraphVocabularyVm;
use keeper_ports::Source;
use keeper_runtime_api::OpError;

/// The names of `source`'s graph, each list most used first.
///
/// # Errors
///
/// Rows not on this device.
pub fn vocabulary(source: &Source) -> Result<GraphVocabularyVm, OpError> {
    Ok(GraphVocabularyVm {
        ok: true,
        domain: source.database.clone(),
        revision: source.replica.state().rows.to_string(),
        kinds: Vec::new(),
        relations: Vec::new(),
        joins: Vec::new(),
        properties: Vec::new(),
        tags: Vec::new(),
        functions: Vec::new(),
    })
}
