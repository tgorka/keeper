//! `graph.cypher` (JS/AD-4): one openCypher query that only reads, over the
//! domain's rows on this device, evaluated by `keeper-cypher`.

use keeper_graph_api::{Cypher, GraphCypherProblemVm, GraphCypherVm, SearchIndex};
use keeper_ports::Source;
use keeper_runtime_api::OpError;

/// The answer to `input` over `source`.
///
/// # Errors
///
/// An input out of its bounds, or rows not on this device. A mistake in the
/// query is an answer (`problem`), not an error.
pub fn cypher(
    source: &Source,
    input: &Cypher,
    _index: Option<&dyn SearchIndex>,
) -> Result<GraphCypherVm, OpError> {
    let end = u32::try_from(input.query.encode_utf16().count()).unwrap_or(u32::MAX);
    Ok(GraphCypherVm {
        ok: true,
        domain: source.database.clone(),
        revision: source.replica.state().rows.to_string(),
        columns: Vec::new(),
        rows: Vec::new(),
        truncated: false,
        elapsed_ms: 0,
        problem: Some(GraphCypherProblemVm {
            message: "This keeper cannot run Cypher yet.".to_owned(),
            start: 0,
            end,
            unfinished: false,
            replacement: None,
        }),
    })
}
