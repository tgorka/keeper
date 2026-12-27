//! The map alone (D-116): what a phone and a tablet bind of the graph.
//!
//! The same facade as [`GraphModule`], the same module id and the same River view, and of the
//! operations only those the map reads. A change to the graph is no operation here: it is not
//! declared, so no caller, keeper's own window included, can ask for one. Nothing is sent, no
//! queue is made and no worker is run. A queue an earlier life of this device left is only read, for
//! what its edits say.
//!
//! Every read is over the replica this device holds (INV-18), so the map answers without a
//! connection. No search index is composed: `graph.search` finds names, descriptions and
//! properties, and nothing that stands in a file's text. Nor is a reader of files' texts, which may
//! fetch them: `graph.level` is not among the reads, and `graph.rules` copies no file.

use std::path::PathBuf;
use std::sync::{Arc, OnceLock};

use keeper_graph_api as api;
use keeper_runtime_api::{Bindings, Contributions, Manifest, Module, OperationSpec};

use super::{DomainBinding, GraphConfig, GraphFacade, GraphModule, CONTRIBUTIONS};

/// What the map reads. `graph.cypher` and `graph.vocabulary` are not among them: each draws the
/// whole of a domain's graph in memory, gigabytes of it for a large drive (D-116, `map_tests.rs`).
pub const READS: &[&str] = &[
    "graph.find",
    "graph.river",
    "graph.rules",
    "graph.search",
    "graph.view_node",
    "graph.watch",
];

/// The River view, and `/cypher`, whose word stays keeper's: a thing saved on this device takes no
/// name that means something else on another. Nothing here answers a query, and the interface offers
/// none. The agents' slots are not here: nothing fills them.
static MAP: Contributions = Contributions {
    views: CONTRIBUTIONS.views,
    commands: CONTRIBUTIONS.commands,
    ..Contributions::NONE
};

fn operations() -> &'static [OperationSpec] {
    static SPECS: OnceLock<Vec<OperationSpec>> = OnceLock::new();
    SPECS.get_or_init(|| {
        api::OPERATIONS
            .iter()
            .filter(|spec| READS.contains(&spec.id))
            .copied()
            .collect()
    })
}

/// The graph module of a device that shows the map and changes nothing on it.
pub struct GraphMap {
    facade: Arc<GraphFacade>,
}

impl GraphMap {
    /// The map over `domains`, the graph's state on this device under `state`: read where edits
    /// of an earlier life of this device still wait, never written.
    #[must_use]
    pub fn new(state: PathBuf, domains: Vec<DomainBinding>) -> Self {
        let config = GraphConfig {
            state,
            worker: None,
            macos_evidence: false,
            worker_sha256: None,
            ledger: None,
        };
        Self {
            facade: GraphModule::new(config, domains).facade,
        }
    }
}

impl Module for GraphMap {
    fn manifest(&self) -> Manifest {
        Manifest {
            id: api::MODULE,
            requires: &[],
            operations: operations(),
            contributions: &MAP,
        }
    }

    fn bind(&self, b: &mut Bindings) {
        let f = &self.facade;
        bind!(b, f, read, "graph.river", river);
        bind!(b, f, read, "graph.view_node", view_node);
        bind!(b, f, read, "graph.find", find);
        bind!(b, f, read, "graph.rules", rules);
        let facade = Arc::clone(f);
        b.read("graph.search", move |context, input| {
            let facade = facade.reads_for(context.caller());
            let local = context.caller().is_local();
            async move { facade.search(context.witness(), local, input).await }
        });
        let facade = Arc::clone(f);
        b.stream("graph.watch", move |context, input| {
            let facade = facade.reads_for(context.caller());
            facade.watch(context.witness(), input)
        });
    }
}
