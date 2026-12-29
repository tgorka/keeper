//! The graph module's catalogue (story 123.2; A-4): one operation per verb
//! of `keeper-cli graph` — thirty-eight (113.5's seventeen, 116.5's
//! `annotate`, 117.5's `outline` and `neighbours`, and the river journey's
//! `river`, `view-node`, `find`, `watch` and `edit`, RJ/AD-3, its search's
//! `search`, `cypher` and `vocabulary`, JS/AD-1, `level`, `notes`, `rules`,
//! `set-rules`, `edit-version`, D-90, and `export`, D-96, plus three
//! execution-scoped context reads) — each naming
//! the `(server, domain)` pair it addresses at `/target`.
//!
//! A crate of its own, not a feature of `keeper-graph-protocol`: cargo
//! unifies features across one build, so a feature there would change the
//! graph worker's digest. keeper-hq does not take this crate.
//!
//! The change, proposal and decide payloads are read by the protocol's
//! hand-written rules, so their schemas are written by hand ([`schemas`])
//! and tested against `syncular/knowledge-graph.vectors.json`. The wire
//! rules — what a wire caller may not set, what the dispatcher sets for it,
//! `to_proposal` and the gate — are data here (DR-6); no handler enforces
//! authority. They run over the committed vectors files under
//! `catalogue/vectors/` (CR-5).

mod context;
mod export_vm;
mod gate;
mod inputs;
mod journey_vm;
mod level_vm;
pub mod live;
mod notes_vm;
mod river_vm;
mod rules_vm;
pub mod schemas;
mod search_vm;
mod texts_vm;
mod ui_vm;
mod wire_vm;

pub use context::*;
pub use export_vm::{Export, GraphExportLeftVm, GraphExportVm, DRIVE_MARK};
pub use gate::{
    edit_gate, edit_to_proposal, propose_gate, rules_gate, rules_to_proposal, to_proposal,
    version_gate, wire_gate,
};
pub use inputs::{
    Acknowledge, Annotate, Cypher, Direction, Discard, Edit, EditVersion, Entity, EventId, Find,
    GraphSearchMode, Inspect, Level, Neighbours, Notes, Outline, Page, ProposalRead, Proposals,
    Query, Reverse, River, Search, Sync, Target, TargetOnly, Targeted, ViewNode, Vocabulary, Watch,
};
pub use journey_vm::{
    GraphEditAnswerVm, GraphFindGroupVm, GraphFindHitVm, GraphFindVm, GraphWatchEventVm,
};
pub use level_vm::*;
pub use notes_vm::{GraphNoteNodeVm, GraphNoteVm, GraphNotesVm};
pub use river_vm::{
    node_link, GraphInspectorPropertyVm, GraphLocatorVm, GraphLock, GraphNodeTimesVm,
    GraphRiverBankVm, GraphRiverEdgeVm, GraphRiverFrameVm, GraphRiverLayout, GraphRiverLinkVm,
    GraphRiverNodeVm, GraphRiverPriority, GraphRiverRole, GraphRiverRowVm, GraphRiverStoneVm,
    GraphStandsFor, GraphStoneMode, GraphStoneViewVm, GraphViewNodeVm, GraphWriter, RiverLimits,
    RIVER_LIMITS,
};
pub use rules_vm::*;
pub use search_vm::*;
pub use texts_vm::{
    ProposedFolderVm, ProposedFoldersVm, ProposedLevel, ProposedMemberVm, ProposedTextVm,
    ProposedTextsVm, ProposedWordsVm, TextDecidedVm, TextFate, TextPickVm,
};
pub use ui_vm::{
    GraphCollectionItemVm, GraphCollectionsVm, GraphConnectionVm, GraphDomainVm, GraphDomainsVm,
    GraphEditResultVm, GraphEditVm, GraphFileVm, GraphFiledVm, GraphIntentVm, GraphNeighbourhoodVm,
    GraphNodeAnswerVm, GraphNodeRefVm, GraphNodeVm, GraphNoteSaidVm, GraphPendingVm,
    GraphPropertyVm, GraphSaidVm, GraphStructureEdgeVm, GraphStructureNodeVm, GraphSuggestField,
    GraphSuggestionsVm, GraphSyncLineVm, GraphTagSuggestionVm, GraphTagVm, GraphTargetVm,
    GraphValueInput, GraphValueKind, GraphVersionEditVm,
};
pub use wire_vm::{
    WireDecisionVm, WireEdgeVm, WireGatedBy, WireHandInVm, WireKindCountVm, WireNameVm,
    WireOperationVm, WireProposalStatus, WireProposalVm, WireProposalsVm, WireReachVm,
    WireRulesHere, WireSettingsVm, WireValueVm, WireVaultVm,
};

use keeper_runtime_api::{
    CliHint, Effect, Fixed, Kind, OperationSpec, PageSpec, Private, ProposalForm, Schema, Scope,
};

/// The module's id.
pub const MODULE: &str = "graph";

/// The River view's id (E02-REQ-48, RJ/AD-2): the journey is a view of its
/// own beside the app's Graph view, contributed by this module, `web: true`.
pub const JOURNEY_VIEW: &str = "journey";

/// The journey's agent slot below the search results (RJ/AD-7): an
/// agent's `keeper:graph/v1` surface that asks for it is drawn there, in
/// the native window only, at most one at a time.
pub const JOURNEY_FINDER_AGENT_SLOT: &str = "graph/journey-finder-agent/v1";

/// The journey's agent slot at the foot of the inspector (RJ/AD-7).
pub const JOURNEY_INSPECTOR_AGENT_SLOT: &str = "graph/journey-inspector-agent/v1";

/// The slots the graph module hosts for agent surfaces (RJ/AD-7): its own
/// contributions declare them, and so does `keeperd`'s proxy of the module,
/// so the a2ui store takes them wherever graph is composed.
pub const AGENT_SLOTS: &[keeper_runtime_api::SlotDecl] = &[
    keeper_runtime_api::SlotDecl {
        id: JOURNEY_FINDER_AGENT_SLOT,
        agents: true,
        order: &[],
    },
    keeper_runtime_api::SlotDecl {
        id: JOURNEY_INSPECTOR_AGENT_SLOT,
        agents: true,
        order: &[],
    },
];

/// Seven days, the proposal expiry the dispatcher sets for a wire caller.
pub const WIRE_PROPOSAL_TTL_MS: u64 = 7 * 24 * 60 * 60 * 1000;

fn schema_of(value: serde_json::Value) -> Schema {
    // The hand-written schemas are objects by construction.
    Schema::try_from(value).unwrap_or_default()
}

fn change_input() -> Schema {
    schema_of(schemas::change_input())
}
fn propose_input() -> Schema {
    schema_of(schemas::propose_input())
}
fn decide_input() -> Schema {
    schema_of(schemas::decide_input())
}
fn queued() -> Schema {
    schema_of(schemas::queued_answer())
}
fn entries() -> Schema {
    schema_of(schemas::entries_answer())
}
fn sent() -> Schema {
    schema_of(schemas::sent_answer())
}
fn annotated() -> Schema {
    schema_of(schemas::annotate_answer())
}
fn reversed() -> Schema {
    schema_of(schemas::reverse_answer())
}
fn synced() -> Schema {
    schema_of(schemas::sync_answer())
}
fn queried() -> Schema {
    schema_of(schemas::query_answer())
}
fn inspected() -> Schema {
    schema_of(schemas::inspect_answer())
}
fn paged() -> Schema {
    schema_of(schemas::page_answer())
}
fn revisions() -> Schema {
    schema_of(schemas::revisions_answer())
}
fn listed() -> Schema {
    schema_of(schemas::proposals_answer())
}
fn walked() -> Schema {
    schema_of(schemas::walk_answer())
}
fn previewed() -> Schema {
    schema_of(schemas::preview_answer())
}
fn status() -> Schema {
    schema_of(schemas::status_answer())
}
fn derived<T: schemars::JsonSchema>() -> Schema {
    schemars::schema_for!(T)
}

/// `T`'s schema without its words: every `description` and `title`
/// removed at any depth, no `$schema`, no `default` (an answer says what it says,
/// and nobody fills one in), and none of [`plain`]'s noise (B3:
/// `describe_operation` stays well within its budget). For the journey's
/// outputs, whose words are the view models' own documentation, not a
/// caller's guide.
fn lean<T: schemars::JsonSchema>() -> Schema {
    let mut value = schemars::schema_for!(T).to_value();
    strip(&mut value);
    plain(&mut value);
    keywords(&mut value, &mut |object| {
        object.remove("default");
    });
    if let Some(object) = value.as_object_mut() {
        object.remove("$schema");
    }
    schema_of(value)
}

/// Remove every `description` and `title` keyword under `value`; the keys
/// of a map of names (`properties`, `$defs`) are names, never keywords.
fn strip(value: &mut serde_json::Value) {
    keywords(value, &mut |object| {
        object.remove("description");
        object.remove("title");
    });
}

/// Remove what says nothing a caller acts on, at any depth: an integer's
/// Rust `format` (`uint32`, `uint8`, …) with the `minimum: 0` and `u8`
/// `maximum: 255` it brings, `default: null`, and the `type` beside a constant
/// text, which is of that type; and write a `oneOf` of
/// string constants as the `enum` it is, and the `type` of one whose every
/// branch is an object once, beside it. Every value admitted before is
/// admitted after, and no other.
fn plain(value: &mut serde_json::Value) {
    keywords(value, &mut |object| {
        let format = object
            .get("format")
            .and_then(serde_json::Value::as_str)
            .map(str::to_owned);
        if let Some(format) = format.filter(|f| f.starts_with("uint") || f.starts_with("int")) {
            object.remove("format");
            if format.starts_with("uint") && object.get("minimum") == Some(&serde_json::json!(0)) {
                object.remove("minimum");
            }
            if format == "uint8" && object.get("maximum") == Some(&serde_json::json!(255)) {
                object.remove("maximum");
            }
        }
        if object.get("default") == Some(&serde_json::Value::Null) {
            object.remove("default");
        }
        if object
            .get("const")
            .is_some_and(serde_json::Value::is_string)
        {
            object.remove("type");
        }
        let constants: Option<Vec<serde_json::Value>> = object
            .get("oneOf")
            .and_then(serde_json::Value::as_array)
            .and_then(|branches| {
                branches
                    .iter()
                    .map(|branch| {
                        let branch = branch.as_object()?;
                        (branch.len() == 2 && branch.get("type")? == "string")
                            .then(|| branch.get("const").cloned())
                            .flatten()
                    })
                    .collect()
            });
        if let Some(constants) = constants {
            object.remove("oneOf");
            object.insert("type".to_owned(), serde_json::json!("string"));
            object.insert("enum".to_owned(), serde_json::Value::Array(constants));
        }
        let object_too = |branch: &serde_json::Value| branch.get("type") == Some(&"object".into());
        let untyped = !object.contains_key("type");
        if let Some(serde_json::Value::Array(branches)) = object.get_mut("oneOf") {
            if untyped && branches.len() > 1 && branches.iter().all(object_too) {
                for branch in branches.iter_mut().filter_map(|b| b.as_object_mut()) {
                    branch.remove("type");
                }
                object.insert("type".to_owned(), serde_json::json!("object"));
            }
        }
    });
}

/// Run `edit` on every schema object under `value`; the keys of a map of
/// names (`properties`, `$defs`) are names, never keywords.
fn keywords(
    value: &mut serde_json::Value,
    edit: &mut dyn FnMut(&mut serde_json::Map<String, serde_json::Value>),
) {
    match value {
        serde_json::Value::Object(object) => {
            edit(object);
            for (key, child) in object.iter_mut() {
                match (key.as_str(), child) {
                    (
                        "properties" | "$defs" | "definitions" | "patternProperties",
                        serde_json::Value::Object(names),
                    ) => names.values_mut().for_each(|child| keywords(child, edit)),
                    (_, child) => keywords(child, edit),
                }
            }
        }
        serde_json::Value::Array(items) => {
            items.iter_mut().for_each(|child| keywords(child, edit));
        }
        _ => {}
    }
}

/// An input's schema with its own members' words kept (keeper-cli's help
/// reads them), its definitions lean, none of [`plain`]'s noise, and no
/// `$schema` or type-name `title` (`graph.edit`'s edit, the river's and the
/// search's inputs): B3's budget. `additionalProperties: false` stays, as
/// the decode refuses an unknown member.
fn lean_defs<T: schemars::JsonSchema>() -> Schema {
    let mut value = schemars::schema_for!(T).to_value();
    if let Some(defs) = value
        .get_mut("$defs")
        .and_then(serde_json::Value::as_object_mut)
    {
        defs.values_mut().for_each(strip);
    }
    plain(&mut value);
    if let Some(object) = value.as_object_mut() {
        object.remove("$schema");
        object.remove("title");
    }
    schema_of(value)
}

const APPLY_FORBID: &[&str] = &["/approval_id", "/event_time_ms"];

/// A payload verb's one positional: the input itself, read from a JSON file
/// (the empty pointer; `keeper-cli graph apply <payload.json>`, 113.5).
const PAYLOAD: &[&str] = &[""];

/// An operation's input and output schemas.
type Schemas = (fn() -> Schema, fn() -> Schema);

/// An operation with no wire rules; the table below fills in the rest.
const fn base(
    id: &'static str,
    kind: Kind,
    effect: Effect,
    summary: &'static str,
    (input, output): Schemas,
    words: &'static [&'static str],
    positional: &'static [&'static str],
) -> OperationSpec {
    OperationSpec {
        id,
        kind,
        effect,
        summary,
        scope: Scope::Domain("/target"),
        private: Private::of(effect),
        proposal: ProposalForm::None,
        input,
        output,
        concise: &["/ok"],
        page: None,
        cli: CliHint { words, positional },
        wire_forbid: &[],
        wire_fix: &[],
        to_proposal: None,
        wire_refuse: None,
        wire_gate: None,
        vectors: &[],
    }
}

const fn read(
    id: &'static str,
    summary: &'static str,
    schemas: Schemas,
    words: &'static [&'static str],
    positional: &'static [&'static str],
) -> OperationSpec {
    base(
        id,
        Kind::Query,
        Effect::Read,
        summary,
        schemas,
        words,
        positional,
    )
}

const fn command(
    id: &'static str,
    effect: Effect,
    summary: &'static str,
    schemas: Schemas,
    words: &'static [&'static str],
    positional: &'static [&'static str],
) -> OperationSpec {
    base(
        id,
        Kind::Command,
        effect,
        summary,
        schemas,
        words,
        positional,
    )
}

/// `graph.history`, `graph.unreviewed`: the next page starts after the last
/// position the server examined.
const SCANNED: Option<PageSpec> = Some(PageSpec {
    cursor: "/after",
    limit: "/limit",
    next: "/page/scanned_through",
});

/// `graph.outline`, `graph.neighbours`: the page's own resume cursor.
const WALKED: Option<PageSpec> = Some(PageSpec {
    cursor: "/after",
    limit: "/limit",
    next: "/page/after",
});

/// Subsequent context pages also require the first page's revision.
const CONTEXT_PAGE: Option<PageSpec> = Some(PageSpec {
    cursor: "/continuation",
    limit: "/limit",
    next: "/continuation",
});

/// `graph.find`, `graph.search`, `graph.level`: the page's own `next`.
const FOUND: Option<PageSpec> = Some(PageSpec {
    cursor: "/after",
    limit: "/limit",
    next: "/next",
});

/// `graph.proposals`: the page's `next` revision id.
const LISTED: Option<PageSpec> = Some(PageSpec {
    cursor: "/after",
    limit: "/limit",
    next: "/page/next",
});

/// The graph's catalogue: the epic's table, carried whole.
pub static OPERATIONS: &[OperationSpec] = &[
    OperationSpec {
        proposal: ProposalForm::Via("graph.propose"),
        wire_forbid: APPLY_FORBID,
        to_proposal: Some(to_proposal),
        wire_gate: Some(wire_gate),
        vectors: &[
            "catalogue/vectors/graph.apply.to_proposal.json",
            "catalogue/vectors/graph.apply.wire_gate.json",
        ],
        ..command(
            "graph.apply",
            Effect::Write,
            "send a change to the graph and print its outcome (online only)",
            (change_input, sent),
            &["graph", "apply"],
            PAYLOAD,
        )
    },
    OperationSpec {
        wire_forbid: APPLY_FORBID,
        wire_gate: Some(wire_gate),
        vectors: &["catalogue/vectors/graph.enqueue.wire_gate.json"],
        ..command(
            "graph.enqueue",
            Effect::Write,
            "persist a change in the intent queue, offline too; nothing is sent",
            (change_input, queued),
            &["graph", "enqueue"],
            PAYLOAD,
        )
    },
    command(
        "graph.annotate",
        Effect::Write,
        "put a note or tags on a file's graph node, creating it once",
        (derived::<Annotate>, annotated),
        &["graph", "annotate"],
        &["/entry_id"],
    ),
    read(
        "graph.pending",
        "the queue's entries: ids, state, cause and age only",
        (derived::<TargetOnly>, entries),
        &["graph", "pending"],
        &[],
    ).treats(Private::LeavesOut),
    command(
        "graph.resume",
        Effect::Write,
        "resolve every open queue entry from its receipt; send it only when none exists",
        (derived::<TargetOnly>, entries),
        &["graph", "resume"],
        &[],
    ),
    command(
        "graph.discard",
        Effect::Decide,
        "withdraw a queue entry never sent, suspended or locked",
        (derived::<Discard>, queued),
        &["graph", "discard"],
        &["/request_id"],
    ),
    command(
        "graph.sync",
        Effect::Write,
        "wait for the domain's graph, then build or extend the query projection",
        (derived::<Sync>, synced),
        &["graph", "sync"],
        &[],
    ),
    read(
        "graph.query",
        "one KG-Cypher/1 query over the projection",
        (derived::<Query>, queried),
        &["graph", "query"],
        &["/source"],
    ).treats(Private::Refuses),
    read(
        "graph.inspect",
        "look up one node, edge or content",
        (derived::<Inspect>, inspected),
        &["graph", "inspect"],
        &["/entity", "/id"],
    ).treats(Private::LeavesOut),
    OperationSpec {
        page: SCANNED,
        ..read(
            "graph.history",
            "one page of retained history",
            (derived::<Page>, paged),
            &["graph", "history"],
            &[],
        ).treats(Private::LeavesOut)
    },
    OperationSpec {
        page: SCANNED,
        ..read(
            "graph.unreviewed",
            "one page of the unreviewed feed (a reviewer's)",
            (derived::<Page>, paged),
            &["graph", "unreviewed"],
            &[],
        ).treats(Private::LeavesOut)
    },
    OperationSpec {
        proposal: ProposalForm::Itself,
        wire_forbid: &[
            "/reviewers",
            "/base_revision",
            "/expires_at_ms",
            "/proposal_id",
            "/change/approval_id",
            "/change/event_time_ms",
        ],
        wire_fix: &[
            ("/reviewers", Fixed::DeviceActor),
            ("/base_revision", Fixed::Null),
            ("/expires_at_ms", Fixed::ExpiresIn(WIRE_PROPOSAL_TTL_MS)),
            ("/proposal_id", Fixed::FreshUlid),
        ],
        wire_gate: Some(propose_gate),
        vectors: &["catalogue/vectors/graph.propose.wire_gate.json"],
        ..command(
            "graph.propose",
            Effect::Write,
            "send a proposal and print its outcome",
            (propose_input, sent),
            &["graph", "propose"],
            PAYLOAD,
        )
    },
    command(
        "graph.decide",
        Effect::Decide,
        "approve or reject one proposal revision and print the outcome",
        (decide_input, sent),
        &["graph", "decide"],
        PAYLOAD,
    ),
    read(
        "graph.proposal",
        "a proposal's revisions, as its enumerated reviewer reads them",
        (derived::<ProposalRead>, revisions),
        &["graph", "proposal"],
        &["/proposal_id"],
    ).treats(Private::LeavesOut),
    OperationSpec {
        page: LISTED,
        ..read(
            "graph.proposals",
            "the open proposal revisions waiting for the caller, one page",
            (derived::<Proposals>, listed),
            &["graph", "proposals"],
            &[],
        ).treats(Private::LeavesOut)
    },
    command(
        "graph.acknowledge",
        Effect::Decide,
        "a human review of one event",
        (derived::<Acknowledge>, sent),
        &["graph", "acknowledge"],
        &["/event_id", "/delta_digest"],
    ),
    read(
        "graph.preview_reversal",
        "the inverse of an event and what it requires now",
        (derived::<EventId>, previewed),
        &["graph", "preview-reversal"],
        &["/event_id"],
    ).treats(Private::LeavesOut),
    command(
        "graph.reverse",
        Effect::Decide,
        "preview, then reverse under exactly the previewed revisions",
        (derived::<Reverse>, reversed),
        &["graph", "reverse"],
        &["/event_id"],
    ),
    read(
        "graph.status",
        "the replica's head and checkpoint, the runtime admission, the fence and the queue's counts",
        (derived::<TargetOnly>, status),
        &["graph", "status"],
        &[],
    ).treats(Private::CarriesNone),
    OperationSpec {
        page: WALKED,
        ..read(
            "graph.outline",
            "a collection's members in order to a depth, from the domain's root when none is named (online only)",
            (derived::<Outline>, walked),
            &["graph", "outline"],
            &["/collection"],
        ).treats(Private::LeavesOut)
    },
    OperationSpec {
        page: WALKED,
        ..read(
            "graph.neighbours",
            "a node's neighbours, or the nodes carrying a tag (online only)",
            (derived::<Neighbours>, walked),
            &["graph", "neighbours"],
            &["/node"],
        ).treats(Private::LeavesOut)
    },
    OperationSpec {
        concise: &["/domain", "/revision", "/scope", "/coverage", "/matched_nodes", "/continuation"],
        page: CONTEXT_PAGE,
        ..read(
            "graph.context_map",
            "map authorized collections or a bounded neighbourhood for one execution online",
            (derived::<ContextMapInput>, derived::<ContextMapAnswer>),
            &["graph", "context-map"],
            &[],
        ).treats(Private::LeavesOut)
    },
    OperationSpec {
        concise: &["/domain", "/revision", "/scope", "/coverage", "/continuation"],
        page: CONTEXT_PAGE,
        ..read(
            "graph.context_query",
            "follow one authorized relation at a pinned graph revision online",
            (derived::<ContextQueryInput>, derived::<ContextQueryAnswer>),
            &["graph", "context-query"],
            &[],
        ).treats(Private::LeavesOut)
    },
    OperationSpec {
        concise: &["/allowed"],
        ..read(
            "graph.context_check",
            "confirm current access to an execution's exact graph revision online",
            (derived::<ContextCheckInput>, derived::<ContextCheckAnswer>),
            &["graph", "context-check"],
            &[],
        ).treats(Private::CarriesNone)
    },
    read(
        "graph.river",
        "one frame of the river map: path, parent, stones with their rows, banks, edges and hidden counts, from this device's replica",
        (lean_defs::<River>, lean::<GraphRiverFrameVm>),
        &["graph", "river"],
        &[],
    ).treats(Private::LeavesOut),
    read(
        "graph.view_node",
        "the inspector's model of one node: properties with their locks, source locator and incoming links, from this device's replica",
        (derived::<ViewNode>, lean::<GraphViewNodeVm>),
        &["graph", "view-node"],
        &["/node"],
    ).treats(Private::LeavesOut),
    OperationSpec {
        page: FOUND,
        ..read(
            "graph.find",
            "a search over titles and properties with filters, or a collection's members in order, one page grouped by collection, from this device's replica",
            (lean_defs::<Find>, lean::<GraphFindVm>),
            &["graph", "find"],
            &[],
        ).treats(Private::LeavesOut)
    },
    OperationSpec {
        page: FOUND,
        ..read(
            "graph.search",
            "the nodes and files that say or mean some words, best first with the passage that matched, from this device's search index",
            (lean_defs::<Search>, lean::<GraphSearchVm>),
            &["graph", "search"],
            &["/text"],
        ).treats(Private::LeavesOut)
    },
    read(
        "graph.cypher",
        "one openCypher query that only reads, over this device's replica: a table, or where the query is wrong",
        (derived::<Cypher>, lean::<GraphCypherVm>),
        &["graph", "cypher"],
        &["/query"],
    ).treats(Private::LeavesOut),
    read(
        "graph.vocabulary",
        "the kinds, relations, properties, tags and functions a Cypher query can name here, with counts",
        (derived::<Vocabulary>, lean::<GraphVocabularyVm>),
        &["graph", "vocabulary"],
        &[],
    ).treats(Private::LeavesOut),
    OperationSpec {
        page: FOUND,
        ..read(
            "graph.level",
            "what a node is at level 0 (a sentence), 1 (an overview) or 2 (its text), whether that is current, and its members with their sentences, from this device's replica",
            (lean_defs::<Level>, lean::<GraphLevelVm>),
            &["graph", "level"],
            &["/node"],
        ).treats(Private::LeavesOut)
    },
    OperationSpec {
        page: FOUND,
        ..read(
            "graph.notes",
            "what the map says of the Markdown files in one folder of a drive: each file's entry, its newest version and its node's title, description, tags and dates, from this device's replica",
            (lean_defs::<Notes>, lean::<GraphNotesVm>),
            &["graph", "notes"],
            &["/drive"],
        ).treats(Private::LeavesOut)
    },
    read(
        "graph.rules",
        "what a person wrote on one place for whoever works there, and the AGENTS.md of its folder, from this device's replica",
        (lean_defs::<Rules>, lean::<GraphRulesVm>),
        &["graph", "rules"],
        &["/node"],
    ).treats(Private::LeavesOut),
    base(
        "graph.watch",
        Kind::Stream,
        Effect::Read,
        "a tick with the changed node ids after each replica commit that changes the domain's graph rows, from this device's replica",
        (derived::<Watch>, lean::<GraphWatchEventVm>),
        &["graph", "watch"],
        &[],
    ).treats(Private::LeavesOut),
    OperationSpec {
        proposal: ProposalForm::Via("graph.propose"),
        to_proposal: Some(edit_to_proposal),
        wire_gate: Some(edit_gate),
        vectors: &[
            "catalogue/vectors/graph.edit.to_proposal.json",
            "catalogue/vectors/graph.edit.wire_gate.json",
        ],
        ..command(
            "graph.edit",
            Effect::Write,
            "one edit a person asks for, planned over this device's replica and kept in its queue (offline too), or proposed",
            (lean_defs::<Edit>, lean::<GraphEditAnswerVm>),
            &["graph", "edit"],
            &[],
        )
    },
    OperationSpec {
        wire_gate: Some(version_gate),
        vectors: &["catalogue/vectors/graph.edit_version.wire_gate.json"],
        ..command(
            "graph.edit_version",
            Effect::Write,
            "a name for one version of a file, or a new file tied to the one it is a variant of, kept in this device's queue (offline too)",
            (lean_defs::<EditVersion>, lean::<GraphEditAnswerVm>),
            &["graph", "edit-version"],
            &[],
        )
    },
    OperationSpec {
        proposal: ProposalForm::Via("graph.propose"),
        to_proposal: Some(rules_to_proposal),
        wire_gate: Some(rules_gate),
        vectors: &[
            "catalogue/vectors/graph.set_rules.to_proposal.json",
            "catalogue/vectors/graph.set_rules.wire_gate.json",
        ],
        ..command(
            "graph.set_rules",
            Effect::Write,
            "write the rules of one place, whole, or take them away: a person's are kept in this device's queue (offline too), a program's are proposed",
            (lean_defs::<SetRules>, lean::<GraphEditAnswerVm>),
            &["graph", "set-rules"],
            &["/node"],
        )
    },
    // `decide`: no door knows it, and the module refuses whoever is not at
    // keeper's own window. It writes where a person chose, outside every drive.
    command(
        "graph.export",
        Effect::Decide,
        "write a collection with everything below it as an OKF 0.3 bundle into an empty folder of this computer; the person's alone, at keeper's own window",
        (lean_defs::<Export>, lean::<GraphExportVm>),
        &["graph", "export"],
        &["/collection", "/folder"],
    ),
];
