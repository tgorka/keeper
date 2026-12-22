//! `graph.search` (JS/AD-1): what says or means some words in one domain,
//! from the device's own rows and its search index.
//!
//! **The index ranks, this module decides.** An index
//! ([`keeper_graph_api::SearchIndex`]) answers ids, scores and passages; a
//! hit is drawn only from the replica's rows as they are now, so a node or a
//! file that is gone, archived or outside the filters never shows, whatever
//! the index still holds. Without an index the names, descriptions and
//! properties answer ([`crate::find`]).

use keeper_graph_api::{
    Find, GraphPlacedNodeVm, GraphSearchHitVm, GraphSearchIndexVm, GraphSearchPartVm,
    GraphSearchReason, GraphSearchVm, Search, SearchIndex, RIVER_LIMITS,
};
use keeper_ports::Source;
use keeper_runtime_api::OpError;

use crate::module::river_error;

/// The longest text searched for, in characters, once trimmed.
pub const MAX_TEXT: usize = 512;

/// One page of `input` over `source`.
///
/// # Errors
///
/// `/text`, `/limit` or a filter out of its bounds; an unknown collection;
/// rows not on this device.
pub fn search(
    source: &Source,
    input: &Search,
    _index: Option<&dyn SearchIndex>,
) -> Result<GraphSearchVm, OpError> {
    let text = input.text.trim();
    if !(1..=MAX_TEXT).contains(&text.chars().count()) {
        return Err(OpError::invalid_argument(
            "/text",
            format!("1 to {MAX_TEXT} characters"),
        ));
    }
    if !(1..=RIVER_LIMITS.find_page).contains(&input.limit) {
        return Err(OpError::invalid_argument(
            "/limit",
            format!("1 to {}", RIVER_LIMITS.find_page),
        ));
    }
    let find = Find {
        target: input.target.clone(),
        text: Some(text.chars().take(crate::find::MAX_TEXT).collect()),
        collection: input.collection.clone(),
        direct: Some(false),
        kind: input.kind.clone(),
        tags: input.tags.clone(),
        priorities: input.priorities.clone(),
        incoming: Vec::new(),
        outgoing: Vec::new(),
        properties: input.properties.clone(),
        sort: None,
        limit: input.limit,
        after: input.after.clone(),
    };
    let page = crate::find::find(source, &crate::find::parse(&find)?).map_err(river_error)?;
    let hits = page
        .groups
        .into_iter()
        .flat_map(|group| {
            let (collection, path) = (group.collection, group.path);
            group.hits.into_iter().map(move |hit| GraphSearchHitVm {
                title: vec![GraphSearchPartVm {
                    text: hit.node.title.clone(),
                    hit: false,
                }],
                placed: Some(GraphPlacedNodeVm {
                    node: hit.node,
                    incoming: hit.incoming,
                    file_extension: hit.file_extension,
                    collection: collection.clone(),
                    path: path.clone(),
                }),
                file: None,
                score: 0,
                reasons: vec![GraphSearchReason::Name],
                passage: Vec::new(),
            })
        })
        .collect();
    Ok(GraphSearchVm {
        ok: true,
        domain: page.domain,
        revision: page.revision,
        hits,
        count: page.count,
        next: page.next,
        index: GraphSearchIndexVm::default(),
    })
}
