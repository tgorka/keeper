//! The graph's registered reads: their params and the rows they answer
//! with (contract §2, §9.1).
//!
//! Every read's params carry `version` ([`crate::CONTRACT_VERSION`]) and
//! `context_id` (`null` for a person's device, the admitted context for an
//! agent); a refusal is `operation.forbidden` with a stable code, and a
//! caller without read authority is refused alike whatever exists.
//!
//! | read | params | rows |
//! | --- | --- | --- |
//! | [`OUTCOME`] | `request_id` | `[]` or one `kg_receipts` row of the caller's own client scope |
//! | [`GET_NODE`] | `id`, `include_archived` | `[]` or `[{<node image>, "tags": [<text>…]}]` |
//! | [`GET_EDGE`] | `id`, `include_archived` | `[]` or `[<edge image>]` |
//! | [`GET_CONTENT`] | `id`, `include_archived` | `[]` or `[<content image>]`, from schema 18 with `generated_by` (`null` or `"okf.describe"`) |
//! | [`HISTORY`] | `after`, `limit`, `filter` | `[{"events": [{"event": <header>, "ops": [<op>…]}], "scanned_through": <decimal>}]` |
//! | [`UNREVIEWED`] | `after`, `limit` | a [`HISTORY`] page of the unreviewed agent-origin events |
//! | [`PREVIEW_REVERSAL`] | `event_id` | `[<preview>]` ([`crate::inverse::Preview`]) |
//! | [`PROPOSAL`] | `proposal_id` | the proposal's revisions the caller reviews, ascending ([`ProposalRow`]) |
//! | [`PROPOSALS`] | `after`, `limit` | `[{"proposals": [<summary>…], "next": <id> \| null}]` ([`ProposalsPage`], schema 16) |
//! | [`crate::walk::OUTLINE`] | `collection`, `depth`, `after`, `limit` | one [`crate::walk::Page`] |
//! | [`crate::walk::NEIGHBOURS`] | `node` \| `tag`, `direction`, `types`, `after`, `limit` | one [`crate::walk::Page`] |
//!
//! Without `include_archived` a node is answered only while active, an
//! edge only while it and both its endpoints are, and a content (which has
//! no lifecycle of its own) only while its owner node is. Images are the
//! shapes of [`crate::candidate`]; tags are canonical texts in ascending
//! order.
//!
//! **History** pages the retained events, not the transport log: every
//! event in `(after, scanned_through]` that matches `filter` is in
//! `events`, ascending, each with all of its operations; `scanned_through`
//! is the last graph position the server examined, matching or not, so a
//! filtered or empty page still moves the cursor and a later matching event
//! is never skipped. A page holds at most `limit` events, examines at most
//! [`MAX_HISTORY_SCAN`] positions and at most [`MAX_HISTORY_PAGE_BYTES`] of
//! canonical event bytes, always at least one whole event when one matches.
//! `filter` holds any of `entity_id` (an operation's entity), `actor_id`
//! and `origin_class`, each matching exactly.
//!
//! The native decoders hold the server to these shapes: an image outside
//! its entity's rules, or a page outside the bounds above, is refused as
//! an answer this build does not read, never presented as a typed result.

use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};

use crate::delta::{self, Op};
use crate::value::{canonical, check_node_properties, check_properties};
use crate::vocabulary::{stored_edge_type, stored_node_kind, EntityType, OriginClass};
use crate::{is_decimal, is_ulid, Refusal, CONTRACT_VERSION};

pub const OUTCOME: &str = "graph.outcome";
pub const GET_NODE: &str = "graph.get_node";
pub const GET_EDGE: &str = "graph.get_edge";
pub const GET_CONTENT: &str = "graph.get_content";
pub const HISTORY: &str = "graph.history";
/// The unreviewed feed (schema 8): every accepted event of `origin_class`
/// `agent` whose descriptor is `graph.apply` or `graph.reverse` and that no
/// `kg_reviews` row targets, paged exactly as [`HISTORY`] (same bounds,
/// same `scanned_through` rule, decoded by [`decode_history`]). Readable by
/// persons with the reviewer role only.
pub const UNREVIEWED: &str = "graph.unreviewed";
/// A reversal's inspection: the retained event's inverse and what it
/// requires now. Inspection only — neither an approval nor a reservation.
pub const PREVIEW_REVERSAL: &str = "graph.preview_reversal";
/// A proposal's revisions as an enumerated reviewer reads them,
/// re-authorised per call.
pub const PROPOSAL: &str = "graph.proposal";
/// The open revisions awaiting the caller (schema 16, RG C-03): those that
/// enumerate the caller as a reviewer, are unexpired now and whose source
/// labels the caller reads, ascending by revision id, one page
/// ([`ProposalsPage`]); [`crate::inbox::list`] is the rule.
pub const PROPOSALS: &str = "graph.proposals";
/// The most summaries one [`PROPOSALS`] page may ask for.
pub const MAX_PROPOSALS_LIMIT: u32 = 100;

/// The most events one history page may ask for.
pub const MAX_HISTORY_LIMIT: u32 = 100;
/// The most graph positions one history page examines.
pub const MAX_HISTORY_SCAN: u32 = 1_000;
/// The most canonical bytes of events one history page holds, beyond its
/// first event.
pub const MAX_HISTORY_PAGE_BYTES: usize = 4 * 1024 * 1024;

/// [`OUTCOME`]'s params.
#[must_use]
pub fn outcome_params(context_id: Option<&str>, request_id: &str) -> Value {
    json!({ "version": CONTRACT_VERSION, "context_id": context_id, "request_id": request_id })
}

/// [`GET_NODE`]'s, [`GET_EDGE`]'s or [`GET_CONTENT`]'s params.
#[must_use]
pub fn get_params(context_id: Option<&str>, id: &str, include_archived: bool) -> Value {
    json!({
        "version": CONTRACT_VERSION, "context_id": context_id,
        "id": id, "include_archived": include_archived,
    })
}

/// Which events a history page answers with.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HistoryFilter {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub entity_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub actor_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub origin_class: Option<OriginClass>,
}

/// [`HISTORY`]'s params: events after graph position `after` (`"0"` for the
/// first), at most `limit` of them.
pub fn history_params(
    context_id: Option<&str>,
    after: &str,
    limit: u32,
    filter: &HistoryFilter,
) -> Result<Value, Refusal> {
    if !is_decimal(after) || !(1..=MAX_HISTORY_LIMIT).contains(&limit) {
        return Err(Refusal::InvalidChange);
    }
    Ok(json!({
        "version": CONTRACT_VERSION, "context_id": context_id,
        "after": after, "limit": limit, "filter": filter,
    }))
}

/// [`UNREVIEWED`]'s params: the feed after graph position `after`, at most
/// `limit` events.
pub fn unreviewed_params(
    context_id: Option<&str>,
    after: &str,
    limit: u32,
) -> Result<Value, Refusal> {
    if !is_decimal(after) || !(1..=MAX_HISTORY_LIMIT).contains(&limit) {
        return Err(Refusal::InvalidChange);
    }
    Ok(json!({
        "version": CONTRACT_VERSION, "context_id": context_id, "after": after, "limit": limit,
    }))
}

/// [`PREVIEW_REVERSAL`]'s params.
pub fn preview_params(context_id: Option<&str>, event_id: &str) -> Result<Value, Refusal> {
    if !is_ulid(event_id) {
        return Err(Refusal::InvalidChange);
    }
    Ok(json!({ "version": CONTRACT_VERSION, "context_id": context_id, "event_id": event_id }))
}

/// [`PROPOSAL`]'s params.
pub fn proposal_params(context_id: Option<&str>, proposal_id: &str) -> Result<Value, Refusal> {
    if !is_ulid(proposal_id) {
        return Err(Refusal::InvalidChange);
    }
    Ok(json!({ "version": CONTRACT_VERSION, "context_id": context_id, "proposal_id": proposal_id }))
}

/// A proposal revision's row id, `<proposal_id>/<revision>`: a ULID, `/`,
/// and a canonical decimal revision of at least 1.
#[must_use]
pub fn is_revision_id(s: &str) -> bool {
    s.split_once('/').is_some_and(|(proposal_id, revision)| {
        is_ulid(proposal_id) && is_decimal(revision) && revision != "0"
    })
}

/// [`PROPOSALS`]'s params: the summaries after revision id `after` (`None`
/// for the first page), at most `limit` of them.
pub fn proposals_params(
    context_id: Option<&str>,
    after: Option<&str>,
    limit: u32,
) -> Result<Value, Refusal> {
    if after.is_some_and(|a| !is_revision_id(a)) || !(1..=MAX_PROPOSALS_LIMIT).contains(&limit) {
        return Err(Refusal::InvalidChange);
    }
    Ok(json!({
        "version": CONTRACT_VERSION, "context_id": context_id, "after": after, "limit": limit,
    }))
}

/// One open revision as [`PROPOSALS`] lists it: who proposed what to whom,
/// without the change itself (read through [`PROPOSAL`]) or its source
/// labels.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProposalSummary {
    /// `<proposal_id>/<revision>`.
    pub id: String,
    pub proposal_id: String,
    pub revision: String,
    pub digest: String,
    /// The revision's reviewers, ascending.
    pub reviewers: Vec<String>,
    pub expires_at_ms: Option<u64>,
    pub proposer_actor: String,
    pub created_at_ms: u64,
    /// The number of operations of the revision's change.
    pub op_count: u32,
}

/// One [`PROPOSALS`] page: summaries strictly ascending by `id` in byte
/// order; `next` is the last summary's id when the page is full (as many
/// as `limit`), else null.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProposalsPage {
    pub proposals: Vec<ProposalSummary>,
    pub next: Option<String>,
}

/// Decode [`PROPOSALS`]' answer to params `after` and `limit`: exactly one
/// page, its summaries well formed, strictly ascending, each after `after`,
/// at most `limit` of them and `next` by the full-page rule. Anything else
/// refuses `unsupported_version`.
pub fn decode_proposals_page(
    after: Option<&str>,
    limit: u32,
    rows: Vec<Map<String, Value>>,
) -> Result<ProposalsPage, Refusal> {
    let [row]: [Map<String, Value>; 1] =
        rows.try_into().map_err(|_| Refusal::UnsupportedVersion)?;
    let page: ProposalsPage =
        serde_json::from_value(Value::Object(row)).map_err(|_| Refusal::UnsupportedVersion)?;
    let limit = usize::try_from(limit).map_err(|_| Refusal::UnsupportedVersion)?;
    let mut previous = after;
    for item in &page.proposals {
        let ok = is_revision_id(&item.id)
            && item.id == format!("{}/{}", item.proposal_id, item.revision)
            && previous.is_none_or(|p| item.id.as_str() > p)
            && crate::worker::is_hex_digest(&item.digest)
            && !item.reviewers.is_empty()
            && item.reviewers.len() <= crate::proposal::MAX_REVIEWERS
            && item.reviewers.windows(2).all(|w| w[0] < w[1]);
        if !ok {
            return Err(Refusal::UnsupportedVersion);
        }
        previous = Some(&item.id);
    }
    let full = page.proposals.len() == limit;
    let next_ok = match (&page.next, page.proposals.last()) {
        (Some(next), Some(last)) => full && *next == last.id,
        (None, _) => !full,
        (Some(_), None) => false,
    };
    if page.proposals.len() > limit || !next_ok {
        return Err(Refusal::UnsupportedVersion);
    }
    Ok(page)
}

/// One proposal revision as [`PROPOSAL`] answers it: the `kg_proposals`
/// row without its scope, author and the proposer's private columns.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProposalRow {
    /// `<proposal_id>/<revision>`.
    pub id: String,
    pub proposal_id: String,
    pub revision: String,
    /// One of [`crate::proposal::STATUSES`].
    pub status: String,
    pub reason: Option<String>,
    pub digest: String,
    pub change: Value,
    pub reviewers: Vec<String>,
    pub expires_at_ms: Option<u64>,
    pub proposer_actor: String,
    pub created_at_ms: u64,
    pub decided_at_ms: Option<u64>,
    pub decided_by: Option<String>,
    pub decided_event_id: Option<String>,
}

/// Decode [`PROPOSAL`]'s answer for `proposal_id`: every row that
/// proposal's, ids `<proposal_id>/<revision>`, revisions strictly
/// ascending, statuses known, digests hex. Anything else refuses
/// `unsupported_version`.
pub fn decode_proposals(
    proposal_id: &str,
    rows: Vec<Map<String, Value>>,
) -> Result<Vec<ProposalRow>, Refusal> {
    let mut out: Vec<ProposalRow> = Vec::with_capacity(rows.len());
    for row in rows {
        let row: ProposalRow =
            serde_json::from_value(Value::Object(row)).map_err(|_| Refusal::UnsupportedVersion)?;
        let revision = row
            .revision
            .parse::<u128>()
            .ok()
            .filter(|_| is_decimal(&row.revision));
        let after = out
            .last()
            .and_then(|last| last.revision.parse::<u128>().ok());
        let ok = row.proposal_id == proposal_id
            && row.id == format!("{proposal_id}/{}", row.revision)
            && revision.is_some_and(|r| r > 0 && after.is_none_or(|a| r > a))
            && crate::proposal::STATUSES.contains(&row.status.as_str())
            && crate::worker::is_hex_digest(&row.digest)
            && row.change.is_object();
        if !ok {
            return Err(Refusal::UnsupportedVersion);
        }
        out.push(row);
    }
    Ok(out)
}

/// An inspected node: its image and its tags' canonical texts.
#[derive(Clone, Debug, PartialEq)]
pub struct NodeView {
    pub image: Map<String, Value>,
    pub tags: Vec<String>,
}

const NODE_IMAGE: [&str; 10] = [
    "id",
    "kind",
    "title",
    "description",
    "description_source_id",
    "properties",
    "lifecycle",
    "merged_into_id",
    "revision",
    "lifecycle_revision",
];
const EDGE_IMAGE: [&str; 7] = [
    "id",
    "from_id",
    "to_id",
    "type",
    "properties",
    "lifecycle",
    "revision",
];

/// One row at most; anything else is a server this build does not read.
fn single(rows: Vec<Map<String, Value>>) -> Result<Option<Map<String, Value>>, Refusal> {
    let mut rows = rows.into_iter();
    match (rows.next(), rows.next()) {
        (row, None) => Ok(row),
        _ => Err(Refusal::UnsupportedVersion),
    }
}

fn ulid_or_null(image: &Map<String, Value>, field: &str) -> bool {
    match image.get(field) {
        Some(Value::Null) => true,
        Some(Value::String(id)) => is_ulid(id),
        _ => false,
    }
}

fn positive(image: &Map<String, Value>, field: &str) -> bool {
    image
        .get(field)
        .and_then(Value::as_str)
        .is_some_and(|r| is_decimal(r) && r != "0")
}

fn lifecycle(image: &Map<String, Value>) -> bool {
    matches!(
        image.get("lifecycle").and_then(Value::as_str),
        Some("active" | "archived")
    )
}

fn properties(image: &Map<String, Value>) -> bool {
    image
        .get("properties")
        .is_some_and(|p| check_properties(p).is_ok())
}

/// A node's properties, its reserved members within its kind's rules.
fn node_properties(image: &Map<String, Value>) -> bool {
    let kind = image.get("kind").and_then(Value::as_str);
    image
        .get("properties")
        .is_some_and(|p| kind.is_some() && check_node_properties(kind, p).is_ok())
}

/// Whether `image` is node `id` as the contract holds one: exactly the
/// node fields, each of its type and within its rules.
fn node_ok(image: &Map<String, Value>, id: &str) -> bool {
    image.len() == NODE_IMAGE.len()
        && NODE_IMAGE.iter().all(|field| image.contains_key(*field))
        && image.get("id").and_then(Value::as_str) == Some(id)
        && image
            .get("kind")
            .and_then(Value::as_str)
            .is_some_and(|kind| stored_node_kind(kind).is_ok())
        && image
            .get("title")
            .and_then(Value::as_str)
            .is_some_and(|title| !title.is_empty())
        && matches!(
            image.get("description"),
            Some(Value::Null | Value::String(_))
        )
        && ulid_or_null(image, "description_source_id")
        && ulid_or_null(image, "merged_into_id")
        && node_properties(image)
        && lifecycle(image)
        && positive(image, "revision")
        && positive(image, "lifecycle_revision")
}

/// Whether `image` is edge `id` as the contract holds one.
fn edge_ok(image: &Map<String, Value>, id: &str) -> bool {
    image.len() == EDGE_IMAGE.len()
        && EDGE_IMAGE.iter().all(|field| image.contains_key(*field))
        && image.get("id").and_then(Value::as_str) == Some(id)
        && ["from_id", "to_id"]
            .iter()
            .all(|end| image.get(*end).and_then(Value::as_str).is_some_and(is_ulid))
        && image
            .get("type")
            .and_then(Value::as_str)
            .is_some_and(|kind| stored_edge_type(kind).is_ok())
        && properties(image)
        && lifecycle(image)
        && positive(image, "revision")
}

/// Whether `image` is content `id` as the contract holds one: `{id,
/// owner_node_id, revision, body}`, the body within
/// [`crate::content::check_body`].
fn content_ok(image: &Map<String, Value>, id: &str) -> bool {
    image.len() == 4
        && image.get("id").and_then(Value::as_str) == Some(id)
        && image
            .get("owner_node_id")
            .and_then(Value::as_str)
            .is_some_and(is_ulid)
        && positive(image, "revision")
        && image
            .get("body")
            .is_some_and(|b| crate::content::check_body(b).is_ok())
}

/// Whether `image` is content `id` as a read answers it (schema 18): the
/// contract's image, optionally with `generated_by` null or
/// [`crate::generated::GENERATOR`]. An event's after-image never carries
/// the member ([`content_ok`]).
fn content_read_ok(image: &Map<String, Value>, id: &str) -> bool {
    match image.get(crate::generated::GENERATED_BY) {
        None => content_ok(image, id),
        Some(marker)
            if marker.is_null() || marker.as_str() == Some(crate::generated::GENERATOR) =>
        {
            let mut rest = image.clone();
            rest.remove(crate::generated::GENERATED_BY);
            content_ok(&rest, id)
        }
        Some(_) => false,
    }
}

/// Whether `image` is the after-image of entity `id` of `entity_type` as
/// the contract writes one: a node `{id, kind, title, description,
/// description_source_id, properties, lifecycle, merged_into_id, revision,
/// lifecycle_revision}`, an edge `{id, from_id, to_id, type, properties,
/// lifecycle, revision}`, a tag `{id, text, label, revision}` or a
/// membership `{id, node_id, tag_id}` or a content `{id, owner_node_id,
/// revision, body}`, each field within its rules. A `review` image is
/// never an entity a read answers: it is checked as an event operation's
/// alone ([`crate::review::image_ok`]).
#[must_use]
pub fn image_ok(entity_type: EntityType, id: &str, image: &Map<String, Value>) -> bool {
    match entity_type {
        EntityType::Node => node_ok(image, id),
        EntityType::Edge => edge_ok(image, id),
        EntityType::Tag => {
            image.len() == 4
                && image.get("id").and_then(Value::as_str) == Some(id)
                && image
                    .get("text")
                    .and_then(Value::as_str)
                    .is_some_and(|text| !text.is_empty() && !text.chars().any(char::is_control))
                && matches!(image.get("label"), Some(Value::Null | Value::String(_)))
                && positive(image, "revision")
        }
        EntityType::NodeTag => {
            image.len() == 3
                && image.get("id").and_then(Value::as_str) == Some(id)
                && ["node_id", "tag_id"]
                    .iter()
                    .all(|end| image.get(*end).and_then(Value::as_str).is_some_and(is_ulid))
        }
        EntityType::Content => content_ok(image, id),
        EntityType::Review => false,
    }
}

/// Decode [`GET_NODE`]'s answer for node `id`. An image outside the node
/// shape, or tags that are not distinct non-empty texts in ascending order,
/// refuse `unsupported_version` rather than read as an inspected node.
pub fn decode_node(id: &str, rows: Vec<Map<String, Value>>) -> Result<Option<NodeView>, Refusal> {
    let Some(mut row) = single(rows)? else {
        return Ok(None);
    };
    let tags = match row.remove("tags") {
        Some(Value::Array(tags)) => tags
            .into_iter()
            .map(|tag| match tag {
                Value::String(tag) if !tag.is_empty() => Ok(tag),
                _ => Err(Refusal::UnsupportedVersion),
            })
            .collect::<Result<Vec<_>, _>>()?,
        _ => return Err(Refusal::UnsupportedVersion),
    };
    if !node_ok(&row, id) || tags.windows(2).any(|pair| pair[0] >= pair[1]) {
        return Err(Refusal::UnsupportedVersion);
    }
    Ok(Some(NodeView { image: row, tags }))
}

/// Decode [`GET_EDGE`]'s answer for edge `id`; an image outside the edge
/// shape refuses `unsupported_version`.
pub fn decode_edge(
    id: &str,
    rows: Vec<Map<String, Value>>,
) -> Result<Option<Map<String, Value>>, Refusal> {
    match single(rows)? {
        None => Ok(None),
        Some(row) if edge_ok(&row, id) => Ok(Some(row)),
        Some(_) => Err(Refusal::UnsupportedVersion),
    }
}

/// Decode [`GET_CONTENT`]'s answer for content `id`; an image outside the
/// content shape refuses `unsupported_version`.
pub fn decode_content(
    id: &str,
    rows: Vec<Map<String, Value>>,
) -> Result<Option<Map<String, Value>>, Refusal> {
    match single(rows)? {
        None => Ok(None),
        Some(row) if content_read_ok(&row, id) => Ok(Some(row)),
        Some(_) => Err(Refusal::UnsupportedVersion),
    }
}

/// An accepted event's header: its `kg_events` row without the scope and
/// author columns, JSON columns decoded.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EventHeader {
    pub id: String,
    pub graph_seq: String,
    pub descriptor: String,
    pub request_id: String,
    pub request_digest: String,
    pub actor_id: String,
    pub client_id: String,
    pub origin_class: OriginClass,
    pub origin_actor: Option<String>,
    /// `null` for a person's event; for an agent's, root first,
    /// `[{"session_id", "agent_actor"}…]` down to the acting session.
    pub origin_chain: Option<Value>,
    pub context_id: Option<String>,
    /// One of [`crate::basis::ApprovalBasis`]'s forms, kept as JSON so a
    /// client reads an event whose form it does not know.
    pub approval_basis: Option<Value>,
    pub reverses_event_id: Option<String>,
    pub event_time_ms: Option<u64>,
    pub recorded_at_ms: u64,
    pub op_count: u32,
    pub delta_digest: String,
}

/// One whole event.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Event {
    pub event: EventHeader,
    pub ops: Vec<Op>,
}

impl Event {
    /// Whether the event is one complete group: a ULID id, a positive
    /// graph sequence, `op_count` operations whose digest is
    /// `delta_digest`.
    pub fn check(&self) -> Result<(), Refusal> {
        let header = &self.event;
        let complete = is_ulid(&header.id)
            && is_decimal(&header.graph_seq)
            && header.graph_seq != "0"
            && usize::try_from(header.op_count).ok() == Some(self.ops.len());
        if complete && delta::digest(&self.ops)? == header.delta_digest {
            Ok(())
        } else {
            Err(Refusal::UnsupportedVersion)
        }
    }

    /// The event's graph position.
    #[must_use]
    pub fn position(&self) -> u128 {
        self.event.graph_seq.parse().unwrap_or(0)
    }
}

/// One history page.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HistoryPage {
    pub events: Vec<Event>,
    pub scanned_through: String,
}

/// The most canonical bytes one event header may have: an event row, like
/// every graph row, is at most [`delta::MAX_OPERATION_BYTES`].
pub const MAX_EVENT_HEADER_BYTES: usize = delta::MAX_OPERATION_BYTES;

/// One raw event of a page, checked before it is decoded: `{event, ops}`
/// and nothing else, a header within [`MAX_EVENT_HEADER_BYTES`], 1 to
/// [`delta::MAX_OPERATIONS`] operations each within
/// [`delta::MAX_OPERATION_BYTES`] and together within
/// [`delta::MAX_DELTA_BYTES`]. Its size for the page budget: the canonical
/// bytes of the whole entry, `{"event":…,"ops":…}` wrapper included, as the
/// server counts it.
fn raw_event(event: &Value) -> Result<usize, Refusal> {
    let refuse = || Refusal::UnsupportedVersion;
    let fields = event.as_object().ok_or_else(refuse)?;
    let (Some(header), Some(Value::Array(ops)), 2) =
        (fields.get("event"), fields.get("ops"), fields.len())
    else {
        return Err(refuse());
    };
    if !header.is_object() || ops.is_empty() || ops.len() > delta::MAX_OPERATIONS {
        return Err(refuse());
    }
    if canonical(header).map_err(|_| refuse())?.len() > MAX_EVENT_HEADER_BYTES {
        return Err(refuse());
    }
    let mut delta = 2 + ops.len() - 1;
    for op in ops {
        let op = canonical(op).map_err(|_| refuse())?.len();
        delta += op;
        if op > delta::MAX_OPERATION_BYTES || delta > delta::MAX_DELTA_BYTES {
            return Err(refuse());
        }
    }
    Ok(canonical(event).map_err(|_| refuse())?.len())
}

/// Decode [`HISTORY`]'s answer to a page of at most `limit` events after
/// `after`, refusing (`unsupported_version`) anything the page bounds rule
/// out before any event is decoded: more than `limit` events, more than
/// [`MAX_HISTORY_SCAN`] positions scanned, any event — the first included —
/// outside its row and group bounds (a header within
/// [`MAX_EVENT_HEADER_BYTES`], 1 to 128 operations within their row and
/// delta bounds), or more than
/// [`MAX_HISTORY_PAGE_BYTES`] of canonical event bytes beyond the first
/// event (the one bound the first whole event is exempt from). Then every
/// event must be whole and checked, positions ascending within
/// `(after, scanned_through]`.
pub fn decode_history(
    after: &str,
    limit: u32,
    rows: Vec<Map<String, Value>>,
) -> Result<HistoryPage, Refusal> {
    let row = single(rows)?.ok_or(Refusal::UnsupportedVersion)?;
    let parse = |s: &str| s.parse::<u128>().ok().filter(|_| is_decimal(s));
    let through = row
        .get("scanned_through")
        .and_then(Value::as_str)
        .and_then(parse);
    let (Some(start), Some(through)) = (parse(after), through) else {
        return Err(Refusal::UnsupportedVersion);
    };
    let events = match row.get("events") {
        Some(Value::Array(events)) => events,
        _ => return Err(Refusal::UnsupportedVersion),
    };
    let limit = usize::try_from(limit.min(MAX_HISTORY_LIMIT)).unwrap_or(0);
    if through < start || through - start > u128::from(MAX_HISTORY_SCAN) || events.len() > limit {
        return Err(Refusal::UnsupportedVersion);
    }
    let mut bytes = 0usize;
    for (index, event) in events.iter().enumerate() {
        let size = raw_event(event)?;
        if index > 0 {
            bytes += size;
            if bytes > MAX_HISTORY_PAGE_BYTES {
                return Err(Refusal::UnsupportedVersion);
            }
        }
    }
    let page: HistoryPage =
        serde_json::from_value(Value::Object(row)).map_err(|_| Refusal::UnsupportedVersion)?;
    let mut last = start;
    for event in &page.events {
        event.check()?;
        let at = event.position();
        if at <= last || at > through {
            return Err(Refusal::UnsupportedVersion);
        }
        last = at;
    }
    Ok(page)
}

/// The graph-read context operations a native reader runs (contract §9.3;
/// keeper-hq `server/src/graph/operations.ts`): the agent path admits a
/// domain into its context and refreshes it before every delivery; the
/// person's path reads the domain's read status. A refusal is
/// `operation.forbidden` with a stable code, collapsed for a caller who may
/// not read: none of them says whether something exists.
pub const ADMIT_READ: &str = "graph.admit_read";
pub const REFRESH_CONTEXT: &str = "graph.refresh_context";
pub const READ_STATUS: &str = "graph.read_status";

/// [`ADMIT_READ`]'s params: add `domain` to `context`'s sources.
#[must_use]
pub fn admit_read_params(context: &str, domain: &str) -> Value {
    json!({ "version": CONTRACT_VERSION, "context": context, "domain": domain })
}

/// [`REFRESH_CONTEXT`]'s params.
#[must_use]
pub fn refresh_context_params(context: &str) -> Value {
    json!({ "version": CONTRACT_VERSION, "context": context })
}

/// [`READ_STATUS`]'s params: the person's current read authority over
/// `domain`.
#[must_use]
pub fn read_status_params(domain: &str) -> Value {
    json!({ "version": CONTRACT_VERSION, "domain": domain })
}

/// The graph-read authority a reader holds over one domain: the server's
/// authority epoch and the `(domain, principal)` authority digest. A
/// generation is built under one and served only while the reader's fresh
/// authority is the same.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Authority {
    pub epoch: String,
    pub digest: String,
}

impl Authority {
    fn valid(&self) -> bool {
        is_decimal(&self.epoch) && crate::worker::is_hex_digest(&self.digest)
    }
}

/// A context row: what [`ADMIT_READ`] and [`REFRESH_CONTEXT`] answer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ContextRow {
    pub context: String,
    pub session: String,
    pub permitted: Vec<String>,
    pub sources: Vec<String>,
    pub expires_at_ms: u64,
    pub authority: Authority,
}

/// [`READ_STATUS`]'s row.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReadStatus {
    pub domain: String,
    pub authority: Authority,
}

fn domains_ok(domains: &[String]) -> bool {
    domains
        .iter()
        .all(|d| !d.is_empty() && d.len() <= 128 && !d.chars().any(char::is_control))
}

/// Decode a context operation's answer for `context`: exactly one closed
/// row naming that context, a ULID, with valid domains and authority.
pub fn decode_context(context: &str, rows: Vec<Map<String, Value>>) -> Result<ContextRow, Refusal> {
    let row = single(rows)?.ok_or(Refusal::UnsupportedVersion)?;
    let row: ContextRow =
        serde_json::from_value(Value::Object(row)).map_err(|_| Refusal::UnsupportedVersion)?;
    if row.context != context
        || !is_ulid(&row.context)
        || row.session.is_empty()
        || !domains_ok(&row.permitted)
        || !domains_ok(&row.sources)
        || !row.authority.valid()
    {
        return Err(Refusal::UnsupportedVersion);
    }
    Ok(row)
}

/// Decode [`READ_STATUS`]'s answer for `domain`.
pub fn decode_read_status(
    domain: &str,
    rows: Vec<Map<String, Value>>,
) -> Result<ReadStatus, Refusal> {
    let row = single(rows)?.ok_or(Refusal::UnsupportedVersion)?;
    let row: ReadStatus =
        serde_json::from_value(Value::Object(row)).map_err(|_| Refusal::UnsupportedVersion)?;
    if row.domain != domain || !row.authority.valid() {
        return Err(Refusal::UnsupportedVersion);
    }
    Ok(row)
}
