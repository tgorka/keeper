//! Builds the Settings view of graph proposals submitted through keeper's local
//! wire socket (story 123.4, DR-12: what the person approves is what is rendered),
//! constructs the input payload for deciding a rendered proposal, and reads
//! keeper-hq's answer to that decision.

use std::collections::{HashMap, HashSet};

use keeper_graph_api::{
    wire_gate, WireDecisionVm, WireEdgeVm, WireGatedBy, WireHandInVm, WireKindCountVm, WireNameVm,
    WireOperationVm, WireProposalStatus, WireProposalVm, WireProposalsVm, WireRulesHere,
    WireValueVm,
};
use keeper_ports::Source;
use keeper_runtime_api::{DomainRef, ErrorCode, FileAt, Gate, Reply, WireHost as _};
use serde_json::{json, Map, Value};

use crate::client::GraphClient;
use crate::protocol::assertion;
use crate::protocol::generated::{GENERATOR, GENERATOR_NAME, SUMMARY};
use crate::protocol::private::{is_private, judge, Judged};
use crate::protocol::tag::normalise;
use crate::protocol::wire::{NodeView, ProposalRow};
use crate::protocol::{change, proposal};
use crate::wire_host::{read_record, GraphWireHost, WireProposalRecord, FILES, GRAPH};

const NAME_FIELDS: &[&str] = &[
    "id",
    "node_id",
    "owner_node_id",
    "from_id",
    "to_id",
    "target_id",
];

/// How often a proposal is read again because the replica changed meanwhile.
const READS_AT_MOST: usize = 3;

/// The most bytes of present values (`old`) one list holds. A program that
/// proposes little over long texts would else fill the one line the whole list
/// travels in (`MAX_LINE_BYTES`, 4 MiB), and nothing could be decided.
const NOW_BUDGET: usize = 512 * 1024;
/// The most bytes of the list itself, well below that line.
const LIST_BUDGET: usize = 3 * 1024 * 1024;

/// What a node calls the revision an edge's ends are held to.
const LIFECYCLE: &str = "lifecycle_revision";

/// What the change itself makes, as its other operations name it.
struct Created {
    title: String,
    /// A node's kind; `None` of an edge or a content.
    kind: Option<String>,
}

#[derive(Clone, Copy)]
enum EntityKind {
    Node,
    Edge,
    Content,
}

/// keeper-hq refused the decision; nothing was applied.
pub const DECISION_REFUSED: &str =
    "keeper-hq refused it: the proposal moved or expired; nothing was applied";
/// keeper-hq has not answered the decision yet; it may still land.
pub const DECISION_PENDING: &str =
    "keeper-hq has not answered yet: the decision may still land, and this list shows it when it does";
/// The decision never reached keeper-hq.
pub const DECISION_UNREACHED: &str =
    "keeper could not reach the agents server; nothing was applied";

/// keeper-hq's answer to a decision (`graph.decide` through keeper's own
/// dispatcher), as the list shows it. `accepted` and `proposed` are done; an
/// outcome keeper does not know yet (`pending`, `pending_visibility`, or the
/// outcome read that failed) is sent and not refused, since it may still
/// land; every other answer is keeper-hq's refusal, `proposal_stale`
/// included.
#[must_use]
pub fn decision_vm(answer: &Reply) -> WireDecisionVm {
    let Ok(document) = answer else {
        return WireDecisionVm {
            ok: false,
            sentence: Some(DECISION_UNREACHED.to_owned()),
        };
    };
    let outcome = document.get("outcome");
    let kind = outcome
        .and_then(|o| o.get("outcome"))
        .and_then(Value::as_str);
    // A refusal keeper cannot classify is still rendered `pending` with its
    // code (`idempotency_mismatch`, `unsupported_version`, …): a code is a
    // refusal.
    let coded = outcome
        .and_then(|o| o.get("code"))
        .is_some_and(|code| !code.is_null());
    let unanswered =
        outcome.and_then(|o| o.get("error")).and_then(Value::as_str) == Some("pending");
    match kind {
        Some("accepted" | "proposed") => WireDecisionVm {
            ok: true,
            sentence: None,
        },
        Some("pending" | "pending_visibility") if !coded => WireDecisionVm {
            ok: true,
            sentence: Some(DECISION_PENDING.to_owned()),
        },
        None if unanswered => WireDecisionVm {
            ok: true,
            sentence: Some(DECISION_PENDING.to_owned()),
        },
        _ => WireDecisionVm {
            ok: false,
            sentence: Some(DECISION_REFUSED.to_owned()),
        },
    }
}

/// Derives the displayed proposal status from a stored [`ProposalRow`] and the
/// current wall-clock time in milliseconds.
#[must_use]
pub fn status_of(row: &ProposalRow, now_ms: u64) -> WireProposalStatus {
    match row.status.as_str() {
        "open" => match row.expires_at_ms {
            Some(at) if now_ms >= at => WireProposalStatus::Expired,
            _ => WireProposalStatus::Open,
        },
        "approved" => WireProposalStatus::Approved,
        "rejected" => WireProposalStatus::Rejected,
        "expired" => WireProposalStatus::Expired,
        "superseded" => WireProposalStatus::Superseded,
        _ => WireProposalStatus::Unknown,
    }
}

/// Renders a proposal's operations, per-kind operation counts, optional
/// `event_time_ms`, recomputed proposal digest, and whether every referenced
/// entity name resolved and the digest was computed. What is there now is read
/// for an `open` one alone: beside a decided one it would tell nothing true.
#[must_use]
pub fn render(
    domain: &str,
    row: &ProposalRow,
    client: &GraphClient,
    source: &Source,
    open: bool,
) -> (
    Vec<WireOperationVm>,
    Vec<WireKindCountVm>,
    Option<u64>,
    String,
    bool,
) {
    let ops = row
        .change
        .get("ops")
        .and_then(Value::as_array)
        .map_or(&[][..], Vec::as_slice);
    let created = collect_created(ops);
    let summary_ids = describe_summary_ids(ops);
    let mut node_cache: HashMap<String, Option<NodeView>> = HashMap::new();
    let mut operations = Vec::with_capacity(ops.len());
    let mut counts: Vec<WireKindCountVm> = Vec::new();
    let mut all_names_resolved = true;
    let mut places = Places::of(source);

    for op in ops {
        let (mut rendered_op, op_resolved) =
            render_operation(op, &created, &summary_ids, client, &mut node_cache, open);
        mentioned(&mut rendered_op, &created, client, &mut node_cache);
        if open {
            texts_there(op, &created, source, &mut rendered_op);
            places.say(&created, &mut rendered_op);
            rendered_op.ends_private = places.ends_private(op, &rendered_op).then_some(true);
        }
        if !op_resolved {
            all_names_resolved = false;
        }
        increment_count(&mut counts, &rendered_op.kind);
        operations.push(rendered_op);
    }

    let event_time_ms = row.change.get("event_time_ms").and_then(Value::as_u64);
    let (digest, digest_ok) = match compute_digest(domain, row) {
        Some(digest) => (digest, true),
        None => (String::new(), false),
    };

    (
        operations,
        counts,
        event_time_ms,
        digest,
        all_names_resolved && digest_ok,
    )
}

/// Loads recorded wire proposals from `host`, newest first, and renders each
/// entry whose domain is currently held by `host`: a graph proposal from
/// `kg_proposals`, a file proposal (story 123.7) from `files_proposals`.
#[must_use]
pub fn wire_proposals(host: &GraphWireHost, now_ms: u64) -> WireProposalsVm {
    wire_proposals_from(host, read_record(host.data_dir()), now_ms)
}

/// [`wire_proposals`] over `records` another process's ledger answered
/// (`keeperd`'s `wire.proposals`, story E02 S3): each is read from `host`'s
/// replicas, newest first, and one whose domain `host` does not hold is
/// left out.
#[must_use]
pub fn wire_proposals_from(
    host: &GraphWireHost,
    mut records: Vec<WireProposalRecord>,
    now_ms: u64,
) -> WireProposalsVm {
    records.reverse();
    records.sort_by_key(|a| std::cmp::Reverse(a.at_ms));

    let mut entries = Vec::with_capacity(records.len());
    for entry in records {
        let domain_ref = DomainRef::new(entry.server.clone(), entry.domain.clone());
        let Some(source) = host.source(&domain_ref) else {
            continue;
        };
        if entry.module.as_deref() == Some(FILES) {
            entries.push(file_vm(entry, source, now_ms));
            continue;
        }

        let client = GraphClient::new(source.clone());
        let row = client
            .proposal(&entry.proposal_id)
            .ok()
            .and_then(|rows| rows.into_iter().find(|r| r.revision == entry.revision));

        let vm = if let Some(row) = row {
            let status = status_of(&row, now_ms);
            let open = matches!(status, WireProposalStatus::Open);
            let (operations, counts, event_time_ms, digest, complete) =
                of_one_moment(source, || {
                    render(&entry.domain, &row, &client, source, open)
                });
            let gated_by = (entry.gated && open)
                .then(|| graph_gate(&row.change, &operations, &*host.facts(&domain_ref)))
                .flatten();
            let approvable = open && complete;
            WireProposalVm {
                module: GRAPH.to_owned(),
                proposal_id: entry.proposal_id,
                revision: entry.revision,
                server: entry.server,
                domain: entry.domain,
                made_at_ms: entry.at_ms,
                expires_at_ms: row.expires_at_ms,
                door: entry.door,
                status,
                gated: entry.gated,
                event_time_ms,
                operations,
                counts,
                digest,
                hand_in: None,
                approvable,
                gated_by,
                left_out: None,
            }
        } else {
            unread(GRAPH, entry)
        };

        entries.push(vm);
    }

    WireProposalsVm {
        entries: within_budget(entries, NOW_BUDGET, LIST_BUDGET),
        failed: None,
    }
}

/// `entries` in no more than `list` bytes, `now` of them for present values,
/// so that the list can always be read and every open change at least be
/// rejected. The newest come first in both. Bare open entries take `list`
/// first so a stripped `left_out` entry (whose operations and `hand_in` are
/// both cleared) never drains `now`. Then `now` is spent first on present
/// texts of `create_content` on `Guidance` nodes (if even those do not fit,
/// that entry becomes `left_out` and unapprovable so a silencing rule change
/// is never approved blind), then on remaining present values, and last
/// decided entries stay while room remains.
pub(crate) fn within_budget(
    mut entries: Vec<WireProposalVm>,
    now: usize,
    list: usize,
) -> Vec<WireProposalVm> {
    let bytes = |entry: &WireProposalVm| serde_json::to_string(entry).map_or(0, |text| text.len());
    let is_open = |entry: &WireProposalVm| matches!(entry.status, WireProposalStatus::Open);
    let strip = |entry: &mut WireProposalVm| {
        entry.operations.clear();
        entry.hand_in = None;
        entry.approvable = false;
        entry.left_out = Some(true);
    };

    // Temporarily move non-empty `old` values out of open entries so bare
    // open payloads claim `list` first without `left_out` entries spending `now`.
    let mut saved: Vec<Vec<(usize, usize, String, bool)>> = vec![Vec::new(); entries.len()];
    for (idx, entry) in entries.iter_mut().enumerate() {
        if !is_open(entry) {
            for op in &mut entry.operations {
                for val in &mut op.values {
                    if val.old.as_deref().is_some_and(|s| !s.is_empty()) {
                        val.old = None;
                    }
                }
            }
            continue;
        }
        for (op_idx, op) in entry.operations.iter_mut().enumerate() {
            let is_guidance_op = op.kind == "create_content"
                && op
                    .names
                    .first()
                    .is_some_and(|name| name.kind.as_deref() == Some("Guidance"));
            for (val_idx, val) in op.values.iter_mut().enumerate() {
                if val.old.as_deref().is_some_and(|s| !s.is_empty()) {
                    if let Some(old) = val.old.take() {
                        let priority = is_guidance_op && val.field == "body";
                        saved[idx].push((op_idx, val_idx, old, priority));
                    }
                }
            }
        }
    }

    let mut list_left = list;
    for (idx, entry) in entries.iter_mut().enumerate() {
        if !is_open(entry) {
            continue;
        }
        let mut weighs = bytes(entry);
        if weighs > list_left {
            strip(entry);
            saved[idx].clear();
            weighs = bytes(entry);
        }
        list_left = list_left.saturating_sub(weighs);
    }

    let mut now_left = now;
    // Priority pass: present texts of `create_content` on `Guidance` nodes.
    for idx in 0..entries.len() {
        if !is_open(&entries[idx]) || entries[idx].left_out == Some(true) {
            continue;
        }
        if !saved[idx].iter().any(|(_, _, _, priority)| *priority) {
            continue;
        }
        let before = bytes(&entries[idx]);
        let mut need_now = 0usize;
        for (op_idx, val_idx, old, priority) in &saved[idx] {
            if *priority {
                need_now = need_now.saturating_add(old.len());
                entries[idx].operations[*op_idx].values[*val_idx].old = Some(old.clone());
            }
        }
        let after = bytes(&entries[idx]);
        let delta = after.saturating_sub(before);
        if need_now <= now_left && delta <= list_left {
            now_left -= need_now;
            list_left -= delta;
            saved[idx].retain(|(_, _, _, priority)| !*priority);
        } else {
            strip(&mut entries[idx]);
            saved[idx].clear();
            list_left = list.saturating_sub(
                entries
                    .iter()
                    .filter(|entry| is_open(entry))
                    .map(bytes)
                    .sum::<usize>(),
            );
        }
    }

    // Remaining `old` values on open entries, newest first.
    for (idx, entry) in entries.iter_mut().enumerate() {
        if !is_open(entry) || entry.left_out == Some(true) || saved[idx].is_empty() {
            continue;
        }
        let mut cur = bytes(entry);
        for (op_idx, val_idx, old, _) in std::mem::take(&mut saved[idx]) {
            if old.len() > now_left {
                continue;
            }
            entry.operations[op_idx].values[val_idx].old = Some(old);
            let after = bytes(entry);
            let delta = after.saturating_sub(cur);
            if delta <= list_left {
                let len = entry.operations[op_idx].values[val_idx]
                    .old
                    .as_ref()
                    .map_or(0, String::len);
                now_left -= len;
                list_left -= delta;
                cur = after;
            } else {
                entry.operations[op_idx].values[val_idx].old = None;
            }
        }
    }

    entries.retain(|entry| {
        if is_open(entry) {
            return true;
        }
        let weighs = bytes(entry);
        let stays = weighs <= list_left;
        if stays {
            list_left -= weighs;
        }
        stays
    });
    entries
}

/// Why a graph change was gated, by the gate itself over what this device holds
/// now. What is private is asked first, as the wire does.
fn graph_gate(
    change: &Value,
    operations: &[WireOperationVm],
    facts: &dyn keeper_runtime_api::Facts,
) -> Option<WireGatedBy> {
    if operations.iter().any(|op| op.ends_private == Some(true)) {
        return Some(WireGatedBy::Private);
    }
    match wire_gate(change, facts) {
        Gate::ProposeOnly(reason) if reason.starts_with("unknown_") => Some(WireGatedBy::Unknown),
        Gate::ProposeOnly(_) => Some(WireGatedBy::Rules),
        _ => None,
    }
}

/// Why a file's change was gated: confirmed private (through any entry it
/// names), or replacing a file that waits in the inbox. A mark in a file's own
/// text is not read here, so where neither is confirmed `None` leaves the card
/// with its honest fallback.
fn file_gate(
    operations: &[WireOperationVm],
    places: &mut Places<'_>,
    source: &Source,
) -> Option<WireGatedBy> {
    if operations.iter().any(|op| {
        op.ends_private == Some(true)
            || op
                .names
                .iter()
                .any(|name| places.of_entry(&name.id).is_some_and(|place| place.private))
    }) {
        return Some(WireGatedBy::Private);
    }
    let graph = crate::ui::Graph::new(source.replica.as_ref(), &source.database);
    let in_inbox = operations.iter().any(|op| {
        op.kind == "replace"
            && op
                .names
                .first()
                .is_some_and(|name| graph.waits_in_inbox(FileAt::Entry(&name.id)) == Some(true))
    });
    in_inbox.then_some(WireGatedBy::Inbox)
}

/// What `read` answers, as of one moment: it is read again a few times where
/// something in `source`'s replica changed meanwhile. A drive that goes on
/// syncing is no reason to keep anybody from answering: whether the change still
/// fits is told by the revisions each operation relies on ([`moved_since`]), and
/// the list is read again in two seconds.
pub(crate) fn of_one_moment<T>(source: &Source, mut read: impl FnMut() -> T) -> T {
    let at = || {
        source
            .replica
            .query_at("SELECT 1 AS one", &[])
            .ok()
            .and_then(|(_, revision)| revision)
    };
    let mut before = at();
    let mut answer = read();
    for turn in 1..=READS_AT_MOST {
        let after = at();
        if after == before {
            break;
        }
        if turn < READS_AT_MOST {
            before = after;
            answer = read();
        }
    }
    answer
}

/// Where the things a change names lie: the collections above each, with what
/// is marked `private` there and the rules written for them.
struct Places<'a> {
    source: &'a Source,
    /// By a node's id; `None`: this device does not hold it.
    known: HashMap<String, Option<Place>>,
}

#[derive(Clone)]
struct Place {
    folder: Option<String>,
    private: bool,
    rules: WireRulesHere,
}

/// How far up is looked: as deep as the contract lets collections lie.
const LEVELS: u32 = 64;

/// A node and every collection above it, each with all four SQLite privacy
/// sources (`kg_node_tags`, `title`/`description`, `keeper:tag`, inline
/// `kg_contents`) and whether a rule is written for it.
const ABOVE: &str = "WITH RECURSIVE up(id, depth) AS ( \
      SELECT id, 0 FROM kg_nodes WHERE graph = ?1 AND id = ?2 \
      UNION SELECT e.from_id, up.depth + 1 FROM up JOIN kg_edges e ON e.to_id = up.id \
       WHERE e.graph = ?1 AND e.type = 'contains' AND e.lifecycle = 'active' AND up.depth < ?3) \
    SELECT up.depth AS depth, n.title AS title, n.description AS description, n.properties AS properties, \
      (SELECT json_group_array(t.text) FROM kg_node_tags m JOIN kg_tags t ON t.id = m.tag_id \
        WHERE m.graph = ?1 AND m.node_id = up.id) AS tags, \
      (SELECT json_group_array(CASE WHEN json_valid(c.body) THEN json_extract(c.body, '$.inline_text') END) \
        FROM kg_contents c WHERE c.graph = ?1 AND c.owner_node_id = up.id) AS texts, \
      EXISTS (SELECT 1 FROM kg_edges g JOIN kg_nodes r ON r.id = g.from_id \
        WHERE g.graph = ?1 AND g.to_id = up.id AND g.type = 'guidance_scope' \
          AND g.lifecycle = 'active' AND r.kind = 'Guidance' AND r.lifecycle = 'active') AS rules \
    FROM up JOIN kg_nodes n ON n.id = up.id";

fn rules_of(own: bool, above: bool) -> WireRulesHere {
    match (own, above) {
        (true, true) => WireRulesHere::Both,
        (true, false) => WireRulesHere::Own,
        (false, true) => WireRulesHere::Above,
        (false, false) => WireRulesHere::None,
    }
}

fn json_value(text: &str) -> Option<Value> {
    serde_json::from_str::<Value>(text).ok()
}

fn inline_text_of(body: &Value) -> Option<&str> {
    body.get("inline_text").and_then(Value::as_str)
}

fn topic_is_private(props: &Value) -> bool {
    props
        .get("keeper:tag")
        .and_then(Value::as_str)
        .is_some_and(is_private)
}

impl<'a> Places<'a> {
    fn of(source: &'a Source) -> Self {
        Self {
            source,
            known: HashMap::new(),
        }
    }

    fn place(&mut self, id: &str) -> Option<Place> {
        if let Some(known) = self.known.get(id) {
            return known.clone();
        }
        let place = self.look(id);
        self.known.insert(id.to_owned(), place.clone());
        place
    }

    fn look(&self, id: &str) -> Option<Place> {
        let params = [
            Value::from(self.source.database.clone()),
            Value::from(id),
            Value::from(LEVELS),
        ];
        let rows = self.source.replica.query(ABOVE, &params).ok()?;
        if rows.is_empty() {
            return None;
        }
        let depth = |row: &Map<String, Value>| whole(row.get("depth")).unwrap_or(0);
        let ruled = |row: &Map<String, Value>| whole(row.get("rules")) == Some(1);
        let marked = |row: &Map<String, Value>| {
            let tags = row.get("tags").and_then(Value::as_str).unwrap_or("[]");
            let tags: Vec<String> = serde_json::from_str(tags).unwrap_or_default();
            if tags.iter().any(|tag| is_private(tag)) {
                return true;
            }
            if row_text(row, "title").is_some_and(|text| judge(&text) == Judged::Private)
                || row_text(row, "description").is_some_and(|text| judge(&text) == Judged::Private)
            {
                return true;
            }
            let props = match row.get("properties") {
                Some(Value::String(text)) => json_value(text),
                Some(value @ Value::Object(_)) => Some(value.clone()),
                _ => None,
            };
            if props.as_ref().is_some_and(topic_is_private) {
                return true;
            }
            let texts = row.get("texts").and_then(Value::as_str).unwrap_or("[]");
            let texts: Vec<Option<String>> = serde_json::from_str(texts).unwrap_or_default();
            texts
                .into_iter()
                .flatten()
                .any(|text| judge(&text) != Judged::Open)
        };
        let mut above_row = rows.iter().filter(|row| depth(row) == 1);
        // Of several nobody could say which one is meant.
        let folder = match (above_row.next(), above_row.next()) {
            (Some(only), None) => row_text(only, "title"),
            _ => None,
        };
        let own = rows.iter().any(|row| depth(row) == 0 && ruled(row));
        let above = rows.iter().any(|row| depth(row) > 0 && ruled(row));
        Some(Place {
            folder,
            private: rows.iter().any(marked),
            rules: rules_of(own, above),
        })
    }

    /// Give everything `operation` names its place. What the change makes has
    /// none yet.
    fn say(&mut self, created: &HashMap<String, Created>, operation: &mut WireOperationVm) {
        let ends = operation
            .edges
            .iter_mut()
            .flat_map(|edge| [&mut edge.from, &mut edge.to]);
        let names = operation.names.iter_mut().chain(&mut operation.mentions);
        for name in names.chain(ends) {
            if created.contains_key(&name.id) {
                continue;
            }
            if let Some(place) = self.place(&name.id) {
                name.folder = place.folder;
                name.rules = Some(place.rules);
            }
        }
    }

    fn is_private(&mut self, id: &str) -> bool {
        self.place(id).is_some_and(|place| place.private)
    }

    /// Whether `op` takes the mark away (via tag, title, description,
    /// `keeper:tag` or inline text), or takes something out of a place with it.
    fn ends_private(&mut self, op: &Value, operation: &WireOperationVm) -> bool {
        match operation.kind.as_str() {
            "remove_tag" => op
                .get("tag")
                .and_then(Value::as_str)
                .is_some_and(is_private),
            "archive_edge" => operation
                .edges
                .iter()
                .any(|edge| edge.edge_type == "contains" && self.is_private(&edge.from.id)),
            "update_content" => operation.values.iter().any(|value| {
                if value.field != "body" {
                    return false;
                }
                let was_private = value
                    .old
                    .as_deref()
                    .and_then(json_value)
                    .as_ref()
                    .and_then(inline_text_of)
                    .is_some_and(|text| judge(text) != Judged::Open);
                if !was_private {
                    return false;
                }
                let new_body = json_value(&value.new);
                new_body
                    .as_ref()
                    .and_then(inline_text_of)
                    .is_none_or(|text| judge(text) == Judged::Open)
            }),
            "update_node" => operation
                .values
                .iter()
                .any(|value| match value.field.as_str() {
                    "title" | "description" => {
                        let was_private = value
                            .old
                            .as_deref()
                            .and_then(json_value)
                            .and_then(|v| v.as_str().map(str::to_owned))
                            .is_some_and(|text| judge(&text) == Judged::Private);
                        let stays_private = json_value(&value.new)
                            .and_then(|v| v.as_str().map(str::to_owned))
                            .is_some_and(|text| judge(&text) == Judged::Private);
                        was_private && !stays_private
                    }
                    "set_properties" => {
                        let was_private = value
                            .old
                            .as_deref()
                            .and_then(json_value)
                            .is_some_and(|v| topic_is_private(&v));
                        let stays_private =
                            json_value(&value.new).is_some_and(|v| topic_is_private(&v));
                        was_private && !stays_private
                    }
                    "remove_properties" => {
                        let removes_topic = json_value(&value.new)
                            .and_then(|v| v.as_array().cloned())
                            .is_some_and(|keys| {
                                keys.iter().any(|k| k.as_str() == Some("keeper:tag"))
                            });
                        removes_topic
                            && value
                                .old
                                .as_deref()
                                .and_then(json_value)
                                .is_some_and(|v| topic_is_private(&v))
                    }
                    _ => false,
                }),
            _ => false,
        }
    }

    /// The place of a file's entry: of its own node, and of those of the folders
    /// it lies in. A missing higher ancestor stops the walk without discarding
    /// privacy or rules already found below.
    fn of_entry(&mut self, entry: &str) -> Option<Place> {
        let mut found: Option<Place> = None;
        let mut own = false;
        let mut above = false;
        let mut current = entry.to_owned();
        for depth in 0..PATH_DEPTH_MAX {
            let Some(row) = entry_row(self.source, &current) else {
                break;
            };
            let nodes = self.source.replica.query(
                "SELECT node_id FROM kg_file_refs WHERE entry_id = ?1",
                &[Value::from(current.clone())],
            );
            let nodes = nodes.unwrap_or_default();
            for node in nodes.iter().filter_map(|row| row_text(row, "node_id")) {
                let Some(place) = self.place(&node) else {
                    continue;
                };
                if depth == 0 {
                    own |= matches!(place.rules, WireRulesHere::Own | WireRulesHere::Both);
                    above |= matches!(place.rules, WireRulesHere::Above | WireRulesHere::Both);
                } else if place.rules != WireRulesHere::None {
                    above = true;
                }
                let known = found.get_or_insert(Place {
                    folder: None,
                    private: false,
                    rules: WireRulesHere::None,
                });
                known.private |= place.private;
                known.rules = rules_of(own, above);
            }
            let Some(parent) = row_text(&row, "parent_id") else {
                break;
            };
            if parent == current {
                break;
            }
            current = parent;
        }
        found
    }
}

/// The texts that stand already on what a `create_content` adds one to, as
/// `old` of its `body`: a list, for agents are given no rule that has two.
/// `None` of a node this device does not hold; of one the same change makes there
/// is none to tell.
fn texts_there(
    op: &Value,
    created: &HashMap<String, Created>,
    source: &Source,
    operation: &mut WireOperationVm,
) {
    if operation.kind != "create_content" {
        return;
    }
    let owner = op.get("owner_node_id").and_then(Value::as_str);
    let Some(owner) = owner.filter(|owner| !created.contains_key(*owner)) else {
        return;
    };
    let params = [
        Value::from(source.database.clone()),
        Value::from(owner.to_owned()),
    ];
    let held = "SELECT 1 AS one FROM kg_nodes WHERE graph = ?1 AND id = ?2";
    if !matches!(source.replica.query(held, &params), Ok(rows) if !rows.is_empty()) {
        return;
    }
    let texts = "SELECT body FROM kg_contents WHERE graph = ?1 AND owner_node_id = ?2 ORDER BY id";
    let Ok(rows) = source.replica.query(texts, &params) else {
        return;
    };
    let bodies: Vec<Value> = rows
        .into_iter()
        .filter_map(|mut row| match row.remove("body")? {
            Value::String(text) => serde_json::from_str(&text).ok(),
            body => Some(body),
        })
        .collect();
    for value in &mut operation.values {
        if value.field == "body" {
            value.old = Some(Value::Array(bodies.clone()).to_string());
        }
    }
}

/// Name what the values of `operation` say by an id alone: the file that a text
/// is taken from, now or then, and what a description was made from.
fn mentioned(
    operation: &mut WireOperationVm,
    created: &HashMap<String, Created>,
    client: &GraphClient,
    node_cache: &mut HashMap<String, Option<NodeView>>,
) {
    let mut ids: Vec<String> = Vec::new();
    for value in &operation.values {
        for text in [Some(&value.new), value.old.as_ref()].into_iter().flatten() {
            let Ok(read) = serde_json::from_str::<Value>(text) else {
                continue;
            };
            let bodies = match (value.field.as_str(), &read) {
                ("body", Value::Array(bodies)) => bodies.as_slice(),
                ("body", _) => std::slice::from_ref(&read),
                ("description_source", Value::String(id)) => {
                    ids.push(id.clone());
                    continue;
                }
                _ => continue,
            };
            let from = |body: &Value| {
                let id = body.get("reference")?.get("resource_node_id")?;
                Some(id.as_str()?.to_owned())
            };
            ids.extend(bodies.iter().filter_map(from));
        }
    }
    for id in ids {
        if operation.mentions.iter().all(|name| name.id != id) {
            let mut name = resolve_name(&id, EntityKind::Node, created, client, node_cache);
            if name.title.is_none() {
                name.title = lookup_content_title(client, created, node_cache, &id);
            }
            operation.mentions.push(name);
        }
    }
}

/// An entry whose revision this device cannot read now: shown, never
/// approvable.
fn unread(module: &str, entry: WireProposalRecord) -> WireProposalVm {
    WireProposalVm {
        module: module.to_owned(),
        proposal_id: entry.proposal_id,
        revision: entry.revision,
        server: entry.server,
        domain: entry.domain,
        made_at_ms: entry.at_ms,
        expires_at_ms: entry.expires_at_ms,
        door: entry.door,
        status: WireProposalStatus::Unknown,
        gated: entry.gated,
        event_time_ms: None,
        operations: Vec::new(),
        counts: Vec::new(),
        digest: String::new(),
        hand_in: None,
        approvable: false,
        gated_by: None,
        left_out: None,
    }
}

/// A whole number a replica row holds as a number or as its text.
fn whole(value: Option<&Value>) -> Option<u64> {
    value.and_then(|v| v.as_u64().or_else(|| v.as_str()?.parse().ok()))
}

/// A text of a replica's row.
fn row_text(row: &Map<String, Value>, field: &str) -> Option<String> {
    row.get(field).and_then(Value::as_str).map(str::to_owned)
}

/// A revision as text, held as a number or as its text.
fn revision_text(value: Option<&Value>) -> Option<String> {
    let value = value?;
    value
        .as_str()
        .map(str::to_owned)
        .or_else(|| whole(Some(value)).map(|n| n.to_string()))
}

/// An active node as a hand-in names it, titled as the replica knows it.
fn node_name(source: &Source, id: &str) -> WireNameVm {
    let rows = source.replica.query(
        "SELECT title, kind FROM kg_nodes \
         WHERE graph = ?1 AND id = ?2 AND lifecycle = 'active'",
        &[
            Value::String(source.database.clone()),
            Value::String(id.to_owned()),
        ],
    );
    let row = rows.ok().and_then(|rows| rows.into_iter().next());
    let text = |field: &str| row.as_ref().and_then(|row| row_text(row, field));
    WireNameVm {
        id: id.to_owned(),
        title: text("title"),
        kind: text("kind"),
        ..WireNameVm::default()
    }
}

/// One entry's row as the replica knows it.
fn entry_row(source: &Source, id: &str) -> Option<serde_json::Map<String, Value>> {
    source
        .replica
        .query(
            "SELECT name, kind, parent_id, content_id, size, mtime_ms, mode, revision \
             FROM files_entries WHERE id = ?1",
            &[Value::String(id.to_owned())],
        )
        .ok()?
        .into_iter()
        .next()
}

/// The deepest folder chain a path is walked through.
const PATH_DEPTH_MAX: usize = 256;

/// An entry's place as the replica knows it: its drive's name, then each
/// folder's and its own, joined by `/` (a drive's root is the row that is
/// its own parent).
fn entry_path(source: &Source, id: &str) -> Option<String> {
    let mut names = Vec::new();
    let mut current = id.to_owned();
    for _ in 0..PATH_DEPTH_MAX {
        let row = entry_row(source, &current)?;
        names.push(row.get("name")?.as_str()?.to_owned());
        let parent = row.get("parent_id")?.as_str()?;
        if parent == current {
            names.reverse();
            return Some(names.join("/"));
        }
        parent.clone_into(&mut current);
    }
    None
}

/// A value of the change, as JSON text.
fn text_value(field: &str, old: Option<&str>, new: &str) -> WireValueVm {
    WireValueVm {
        field: field.to_owned(),
        old: old.map(|old| Value::from(old).to_string()),
        new: Value::from(new).to_string(),
        generated: false,
    }
}

/// The members of a file's operation that `names` holds.
const FILE_NAMES: [&str; 3] = ["op", "id", "parent_id"];
/// Those shown first, in this order; the others follow by their names.
const FILE_FIRST: [&str; 3] = ["name", "content_id", "size"];
/// What a `replace` puts in the place of what the entry has now.
const FILE_REPLACED: [&str; 4] = ["content_id", "size", "mtime_ms", "mode"];

/// Every member of a file's operation that `names` does not hold, as written.
/// One that is `null` says nothing: the contract reads it as left out. With
/// `now`, the entry's row, a member that takes the place of what is there has
/// that beside it.
fn file_members(op: &Value, now: Option<&Map<String, Value>>) -> Vec<WireValueVm> {
    let Some(op) = op.as_object() else {
        return Vec::new();
    };
    let mut fields: Vec<&str> = op
        .iter()
        .filter(|(key, value)| !FILE_NAMES.contains(&key.as_str()) && !value.is_null())
        .map(|(key, _)| key.as_str())
        .collect();
    fields.sort_by_key(|key| {
        let first = FILE_FIRST.iter().position(|one| one == key);
        (first.unwrap_or(FILE_FIRST.len()), *key)
    });
    fields
        .into_iter()
        .map(|field| WireValueVm {
            field: field.to_owned(),
            old: now
                .filter(|_| FILE_REPLACED.contains(&field))
                .and_then(|row| row.get(field))
                .map(Value::to_string),
            new: op[field].to_string(),
            generated: false,
        })
        .collect()
}

/// One operation of a file change: the entry it names (titled by the name
/// it gives, else by its name here; a moved entry by its name here) and the
/// folder it goes in, and every other member of it, each as JSON text. All
/// show the place (`path`), a move its whole place before and after, a
/// replacement what the file has now, a delete the revision the proposal
/// recorded (`revision`) and, while the file is still at it, that revision's
/// content (`content_id`). Whether every name resolved and, of a delete, the
/// file is still at the revision proposed.
pub(crate) fn file_operation(op: &Value, source: &Source) -> (WireOperationVm, bool) {
    let kind = op.get("op").and_then(Value::as_str).unwrap_or("unknown");
    let text = |field: &str| op.get(field).and_then(Value::as_str);
    let mut resolved = true;
    let mut names = Vec::new();
    let id = text("id");
    let row = id.and_then(|id| entry_row(source, id));
    let here = |field: &str| row.as_ref().and_then(|row| row_text(row, field));
    if let Some(id) = id {
        let title = if kind == "move" {
            here("name")
        } else {
            text("name").map(str::to_owned).or_else(|| here("name"))
        };
        resolved &= title.is_some();
        names.push(WireNameVm {
            id: id.to_owned(),
            title,
            kind: text("kind").map(str::to_owned).or_else(|| here("kind")),
            ..WireNameVm::default()
        });
    }
    let parent = text("parent_id");
    let folder = parent.and_then(|parent| entry_path(source, parent));
    if let Some(parent) = parent {
        let row = entry_row(source, parent);
        let of = |field: &str| row.as_ref().and_then(|row| row_text(row, field));
        let title = of("name");
        resolved &= title.is_some();
        names.push(WireNameVm {
            id: parent.to_owned(),
            title,
            kind: of("kind"),
            ..WireNameVm::default()
        });
    }
    // The revision it relies on, and the one the entry is at here. Another one
    // is a change made since, and keeper-hq's revision check would refuse it.
    let proposed = text("expected_revision");
    let now = row
        .as_ref()
        .and_then(|row| revision_text(row.get("revision")));
    let mut changed = proposed.is_some() && now.is_some() && now.as_deref() != proposed;
    let replaced = row.as_ref().filter(|_| kind == "replace" && !changed);
    let mut values = file_members(op, replaced);
    let place = id.and_then(|id| entry_path(source, id));
    let goes_to = folder
        .zip(text("name"))
        .map(|(folder, name)| format!("{folder}/{name}"));
    match kind {
        "move" => {
            resolved &= place.is_some() && goes_to.is_some();
            if let (Some(from), Some(to)) = (place, goes_to) {
                values.push(text_value("path", Some(&from), &to));
            }
        }
        "delete" => {
            resolved &= place.is_some();
            if let Some(path) = place {
                values.push(text_value("path", None, &path));
            }
            // What the proposal recorded is the revision it deletes. The
            // content shown is that revision's, read here only while the
            // entry is still at it.
            values.retain(|value| value.field != "expected_revision");
            if let Some(proposed) = proposed {
                values.push(text_value("revision", None, proposed));
            }
            changed = proposed.is_none() || now.as_deref() != proposed;
            resolved &= !changed;
            if let Some(content) = here("content_id").filter(|_| !changed) {
                values.push(text_value("content_id", None, &content));
            }
        }
        "create" => {
            if let Some(path) = goes_to {
                values.push(text_value("path", None, &path));
            }
        }
        _ => {
            if let Some(path) = place {
                values.push(text_value("path", None, &path));
            }
        }
    }
    (
        WireOperationVm {
            kind: kind.to_owned(),
            names,
            values,
            changed_since_proposed: changed,
            creates: id.filter(|_| kind == "create").map(str::to_owned),
            ..WireOperationVm::default()
        },
        resolved,
    )
}

/// Give what a file's operation names its place, and say whether a move takes it
/// out of one that is private.
fn file_places(places: &mut Places<'_>, operation: &mut WireOperationVm) {
    let mut found = Vec::new();
    for name in &mut operation.names {
        let place = places.of_entry(&name.id);
        name.rules = place.as_ref().map(|place| place.rules);
        found.push(place.is_some_and(|place| place.private));
    }
    let leaves = operation.kind == "move" && matches!(found[..], [true, false]);
    operation.ends_private = leaves.then_some(true);
}

/// A file proposal's entry (story 123.7): its revision's row in the
/// replica's `files_proposals`, every operation of its change shown.
/// Approve is offered while it is open, every name resolves and the change
/// reads; deciding names the revision, whose digest keeper-hq holds.
fn file_vm(entry: WireProposalRecord, source: &Source, now_ms: u64) -> WireProposalVm {
    let row = source
        .replica
        .query(
            "SELECT status, expires_at_ms, digest, change FROM files_proposals \
             WHERE proposal_id = ?1 AND revision = ?2",
            &[
                Value::String(entry.proposal_id.clone()),
                Value::String(entry.revision.clone()),
            ],
        )
        .ok()
        .and_then(|rows| rows.into_iter().next());
    let Some(row) = row else {
        return unread(FILES, entry);
    };
    let expires_at_ms = whole(row.get("expires_at_ms"));
    let status = match row.get("status").and_then(Value::as_str) {
        Some("open") if expires_at_ms.is_some_and(|at| now_ms >= at) => WireProposalStatus::Expired,
        Some("open") => WireProposalStatus::Open,
        Some("approved") => WireProposalStatus::Approved,
        Some("rejected") => WireProposalStatus::Rejected,
        Some("expired") => WireProposalStatus::Expired,
        Some("superseded") => WireProposalStatus::Superseded,
        _ => WireProposalStatus::Unknown,
    };
    let change = match row.get("change") {
        Some(Value::String(text)) => serde_json::from_str::<Value>(text).ok(),
        Some(other) => Some(other.clone()),
        None => None,
    };
    let ops = change
        .as_ref()
        .and_then(|c| c.get("operations"))
        .and_then(Value::as_array);
    let open = matches!(status, WireProposalStatus::Open);
    let (operations, counts, complete, gated_by) = of_one_moment(source, || {
        let mut places = Places::of(source);
        let mut operations = Vec::new();
        let mut counts = Vec::new();
        let mut complete = ops.is_some_and(|ops| !ops.is_empty());
        for op in ops.into_iter().flatten() {
            let (mut rendered, resolved) = file_operation(op, source);
            if open {
                file_places(&mut places, &mut rendered);
            } else {
                rendered
                    .values
                    .iter_mut()
                    .for_each(|value| value.old = None);
            }
            complete &= resolved;
            increment_count(&mut counts, &rendered.kind);
            operations.push(rendered);
        }
        let gated_by = (entry.gated && open)
            .then(|| file_gate(&operations, &mut places, source))
            .flatten();
        (operations, counts, complete, gated_by)
    });
    let mut complete = complete;
    let hand_in = entry.hand_in.as_ref().map(|hand_in| WireHandInVm {
        place: hand_in.place.as_deref().map(|id| node_name(source, id)),
        sources: hand_in
            .sources
            .iter()
            .map(|id| node_name(source, id))
            .collect(),
    });
    // What the person approves is what is rendered (DR-12): a tie to something
    // that has no name here any more is not theirs to approve.
    complete &= hand_in.as_ref().is_none_or(|hand_in| {
        hand_in
            .place
            .iter()
            .chain(&hand_in.sources)
            .all(|name| name.title.is_some())
    });
    let digest = row
        .get("digest")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    WireProposalVm {
        module: FILES.to_owned(),
        approvable: open && complete,
        gated_by,
        left_out: None,
        proposal_id: entry.proposal_id,
        revision: entry.revision,
        server: entry.server,
        domain: entry.domain,
        made_at_ms: entry.at_ms,
        expires_at_ms,
        door: entry.door,
        status,
        gated: entry.gated,
        event_time_ms: None,
        operations,
        counts,
        digest,
        hand_in,
    }
}

/// The operation that decides `entry`: its module's `decide`.
#[must_use]
pub fn decide_operation(entry: &WireProposalVm) -> &'static str {
    if entry.module == FILES {
        "files.decide"
    } else {
        "graph.decide"
    }
}

/// Builds the JSON payload to approve or reject a rendered wire proposal:
/// the graph's names the digest of the change as rendered (DR-12); a
/// file's names the revision rendered (`<proposal_id>/<revision>`), whose
/// digest `files.decide` reads from keeper-hq.
///
/// # Errors
///
/// Returns an error message when approving a proposal that is not `approvable`,
/// or when rejecting a proposal whose status is neither `Open` nor `Expired`.
pub fn decide_input(entry: &WireProposalVm, approve: bool) -> Result<Value, &'static str> {
    let decision = if approve {
        if !entry.approvable {
            return Err("this proposal cannot be approved as shown");
        }
        "approve"
    } else {
        if !matches!(
            entry.status,
            WireProposalStatus::Open | WireProposalStatus::Expired
        ) {
            return Err("this proposal is already decided");
        }
        "reject"
    };
    let target = json!({
        "server": entry.server,
        "domain": entry.domain,
    });
    if entry.module == FILES {
        return Ok(json!({
            "target": target,
            "ids": [format!("{}/{}", entry.proposal_id, entry.revision)],
            decision: true,
        }));
    }
    Ok(json!({
        "target": target,
        "proposal_id": entry.proposal_id,
        "proposal_revision": entry.revision,
        "proposal_digest": entry.digest,
        "decision": decision,
    }))
}

/// keeper-hq's answer to a file decision (`files.decide` through keeper's
/// own dispatcher), as the list shows it: `accepted` is done, and so is the
/// `proposed` a recorded rejection answers; a decision
/// keeper-hq rejected (`proposal_stale`, …) or a refusal is refused; one
/// sent with no receipt yet may still land; anything else never reached
/// keeper-hq.
#[must_use]
pub fn file_decision_vm(answer: &Reply) -> WireDecisionVm {
    let (ok, sentence) = match answer {
        Ok(document)
            if matches!(
                document.get("outcome").and_then(Value::as_str),
                Some("accepted" | "proposed")
            ) =>
        {
            (true, None)
        }
        Err(error) if error.reason == "unanswered" => (true, Some(DECISION_PENDING)),
        Ok(_) => (false, Some(DECISION_REFUSED)),
        Err(error) if error.code == ErrorCode::Refused => (false, Some(DECISION_REFUSED)),
        Err(_) => (false, Some(DECISION_UNREACHED)),
    };
    WireDecisionVm {
        ok,
        sentence: sentence.map(str::to_owned),
    }
}

fn collect_created(ops: &[Value]) -> HashMap<String, Created> {
    let mut created = HashMap::new();
    for op in ops {
        let Some(obj) = op.as_object() else {
            continue;
        };
        let Some(kind) = obj.get("op").and_then(Value::as_str) else {
            continue;
        };
        if !kind.starts_with("create_") {
            continue;
        }
        let Some(id) = obj.get("id").and_then(Value::as_str) else {
            continue;
        };
        let title = obj
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or(id)
            .to_owned();
        let node_kind = obj
            .get("kind")
            .and_then(Value::as_str)
            .filter(|_| kind == "create_node")
            .map(str::to_owned);
        created.insert(
            id.to_owned(),
            Created {
                title,
                kind: node_kind,
            },
        );
    }
    created
}

/// The `update_node`'s `set_properties`: where the contract carries
/// provenance (`set` is closed to title, description and its source).
fn update_node_properties(obj: &Map<String, Value>) -> Option<&Map<String, Value>> {
    obj.get("set_properties").and_then(Value::as_object)
}

fn is_describe_update_op(obj: &Map<String, Value>) -> bool {
    update_node_properties(obj)
        .and_then(|props| props.get(GENERATOR_NAME))
        .and_then(Value::as_str)
        == Some(GENERATOR)
}

fn describe_summary_ids(ops: &[Value]) -> HashSet<&str> {
    let mut ids = HashSet::new();
    for op in ops {
        let Some(obj) = op.as_object() else {
            continue;
        };
        if obj.get("op").and_then(Value::as_str) != Some("update_node") {
            continue;
        }
        if !is_describe_update_op(obj) {
            continue;
        }
        if let Some(id) = update_node_properties(obj)
            .and_then(|props| props.get(SUMMARY))
            .and_then(|summary| summary.get("$ref"))
            .and_then(|r| r.get("id"))
            .and_then(Value::as_str)
        {
            ids.insert(id);
        }
    }
    ids
}

fn render_operation(
    op: &Value,
    created: &HashMap<String, Created>,
    summary_ids: &HashSet<&str>,
    client: &GraphClient,
    node_cache: &mut HashMap<String, Option<NodeView>>,
    open: bool,
) -> (WireOperationVm, bool) {
    let Some(obj) = op.as_object() else {
        return (
            // What is no operation at all is shown as it was sent.
            WireOperationVm {
                kind: "unknown".to_owned(),
                values: vec![WireValueVm {
                    field: "operation".to_owned(),
                    old: None,
                    new: op.to_string(),
                    generated: false,
                }],
                ..WireOperationVm::default()
            },
            true,
        );
    };

    let kind = obj.get("op").and_then(Value::as_str).unwrap_or("unknown");
    let names = extract_names(kind, obj, created, client, node_cache);
    let all_resolved = names.iter().all(|name| name.title.is_some());
    let edges = edges_of(kind, obj, client);
    let mut values = extract_values(
        kind,
        obj,
        summary_ids,
        edges.first(),
        client,
        node_cache,
        open,
    );
    if !open {
        values.iter_mut().for_each(|value| value.old = None);
    }
    let changed_since_proposed = open && moved_since(kind, obj, &edges, client, node_cache);
    let edges = named_edges(kind, obj, &edges, created, client, node_cache);

    (
        WireOperationVm {
            kind: kind.to_owned(),
            names,
            values,
            changed_since_proposed,
            edges,
            creates: id_of(obj)
                .filter(|_| kind.starts_with("create_"))
                .map(str::to_owned),
            ..WireOperationVm::default()
        },
        all_resolved,
    )
}

fn id_of(obj: &Map<String, Value>) -> Option<&str> {
    obj.get("id").and_then(Value::as_str)
}

/// The members of `field`, a list of objects, of a `merge_nodes`.
fn listed<'a>(
    obj: &'a Map<String, Value>,
    field: &str,
) -> impl Iterator<Item = &'a Map<String, Value>> {
    obj.get(field)
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_object)
}

/// The edges an operation changes, as they are here now.
fn edges_of(kind: &str, obj: &Map<String, Value>, client: &GraphClient) -> Vec<Map<String, Value>> {
    let edge = |id: &str| client.get_edge(id, true).ok().flatten();
    if is_edge_id_op(kind) {
        id_of(obj).and_then(edge).into_iter().collect()
    } else if kind == "merge_nodes" {
        listed(obj, "edges")
            .filter_map(id_of)
            .filter_map(edge)
            .collect()
    } else {
        Vec::new()
    }
}

/// The edges an operation makes or changes, each with the two things it joins.
fn named_edges(
    kind: &str,
    obj: &Map<String, Value>,
    held: &[Map<String, Value>],
    created: &HashMap<String, Created>,
    client: &GraphClient,
    node_cache: &mut HashMap<String, Option<NodeView>>,
) -> Vec<WireEdgeVm> {
    let made = (kind == "create_edge").then_some(obj);
    let mut out = Vec::new();
    for edge in made.into_iter().chain(held) {
        let text = |field: &str| edge.get(field).and_then(Value::as_str);
        let (Some(id), Some(edge_type), Some(from), Some(to)) =
            (text("id"), text("type"), text("from_id"), text("to_id"))
        else {
            continue;
        };
        let mut end = |id: &str| resolve_name(id, EntityKind::Node, created, client, node_cache);
        out.push(WireEdgeVm {
            id: id.to_owned(),
            edge_type: edge_type.to_owned(),
            from: end(from),
            to: end(to),
        });
    }
    out
}

/// Whether something the operation relies on is at another revision here than
/// the one it names: what a card shows of it is then not what the change was
/// made over, and keeper-hq would refuse it. What this device cannot read says
/// nothing here: it has no title.
fn moved_since(
    kind: &str,
    obj: &Map<String, Value>,
    edges: &[Map<String, Value>],
    client: &GraphClient,
    node_cache: &mut HashMap<String, Option<NodeView>>,
) -> bool {
    let differs = |now: Option<&Value>, op: &Map<String, Value>, field: &str| {
        let expected = op.get(field).and_then(Value::as_str);
        let now = revision_text(now);
        expected.is_some() && now.is_some() && now.as_deref() != expected
    };
    let mut node = |op: &Map<String, Value>, id: Option<&str>, field: &str, at: &str| {
        id.and_then(|id| lookup_node(client, node_cache, id))
            .is_some_and(|view| differs(view.image.get(at), op, field))
    };
    let text = |field: &str| obj.get(field).and_then(Value::as_str);
    match kind {
        "update_node" | "archive_node" | "unarchive_node" | "verify_assertion" => {
            node(obj, id_of(obj), "expected_revision", "revision")
        }
        "add_tag" | "remove_tag" => node(obj, text("node_id"), "expected_revision", "revision"),
        "create_edge" => {
            node(obj, text("from_id"), "from_lifecycle_revision", LIFECYCLE)
                || node(obj, text("to_id"), "to_lifecycle_revision", LIFECYCLE)
        }
        "update_content" => id_of(obj)
            .and_then(|id| client.get_content(id, true).ok().flatten())
            .is_some_and(|content| differs(content.get("revision"), obj, "expected_revision")),
        _ => {
            let merged = kind == "merge_nodes"
                && (node(obj, text("target_id"), "target_revision", "revision")
                    || listed(obj, "absorbed")
                        .any(|one| node(one, id_of(one), "expected_revision", "revision")));
            merged
                || edges.iter().any(|edge| {
                    let end = |field: &str| edge.get(field).and_then(Value::as_str);
                    let op = if kind == "merge_nodes" {
                        listed(obj, "edges").find(|one| id_of(one) == id_of(edge))
                    } else {
                        Some(obj)
                    };
                    op.is_some_and(|op| {
                        differs(edge.get("revision"), op, "expected_revision")
                            || node(op, end("from_id"), "from_lifecycle_revision", LIFECYCLE)
                            || node(op, end("to_id"), "to_lifecycle_revision", LIFECYCLE)
                    })
                })
        }
    }
}

/// Those of the properties an operation sets or removes that are there now, as
/// an object by their names. `None`: what has them cannot be read here.
fn properties_now(held: Option<&Map<String, Value>>, field: &str, value: &Value) -> Option<String> {
    let named: Vec<&str> = match field {
        "set_properties" => value.as_object()?.keys().map(String::as_str).collect(),
        "remove_properties" => value.as_array()?.iter().filter_map(Value::as_str).collect(),
        _ => return None,
    };
    let none = Map::new();
    let properties = held?
        .get("properties")
        .and_then(Value::as_object)
        .unwrap_or(&none);
    let now: Map<String, Value> = named
        .into_iter()
        .filter_map(|key| Some((key.to_owned(), properties.get(key)?.clone())))
        .collect();
    Some(Value::Object(now).to_string())
}

fn extract_names(
    kind: &str,
    obj: &Map<String, Value>,
    created: &HashMap<String, Created>,
    client: &GraphClient,
    node_cache: &mut HashMap<String, Option<NodeView>>,
) -> Vec<WireNameVm> {
    let mut names = Vec::new();
    let is_create = kind.starts_with("create_");

    for &field in NAME_FIELDS {
        if field == "id" && is_create {
            continue;
        }
        let Some(id) = obj.get(field).and_then(Value::as_str) else {
            continue;
        };
        let entity = match kind {
            _ if field != "id" => EntityKind::Node,
            "update_content" => EntityKind::Content,
            _ if is_edge_id_op(kind) => EntityKind::Edge,
            _ => EntityKind::Node,
        };
        names.push(resolve_name(id, entity, created, client, node_cache));
    }

    if kind == "merge_nodes" {
        if let Some(absorbed) = obj.get("absorbed").and_then(Value::as_array) {
            for item in absorbed {
                if let Some(id) = item.get("id").and_then(Value::as_str) {
                    names.push(resolve_name(
                        id,
                        EntityKind::Node,
                        created,
                        client,
                        node_cache,
                    ));
                }
            }
        }
        if let Some(edges) = obj.get("edges").and_then(Value::as_array) {
            for item in edges {
                if let Some(id) = item.get("id").and_then(Value::as_str) {
                    names.push(resolve_name(
                        id,
                        EntityKind::Edge,
                        created,
                        client,
                        node_cache,
                    ));
                }
            }
        }
    }

    names
}

fn extract_values(
    kind: &str,
    obj: &Map<String, Value>,
    summary_ids: &HashSet<&str>,
    edge: Option<&Map<String, Value>>,
    client: &GraphClient,
    node_cache: &mut HashMap<String, Option<NodeView>>,
    open: bool,
) -> Vec<WireValueVm> {
    let mut fields: Vec<(&String, &Value)> = obj
        .iter()
        .filter(|(key, _)| {
            let key_str = key.as_str();
            key_str != "op" && !NAME_FIELDS.contains(&key_str)
        })
        .collect();
    fields.sort_by_key(|(a, _)| *a);

    let current_image = if kind == "update_node" {
        obj.get("id")
            .and_then(Value::as_str)
            .and_then(|id| lookup_node(client, node_cache, id))
            .map(|view| &view.image)
    } else {
        None
    };

    let held = if is_edge_id_op(kind) {
        edge
    } else {
        current_image
    };
    let body_now = |field: &str| {
        let id = id_of(obj).filter(|_| open && kind == "update_content" && field == "body")?;
        let content = client.get_content(id, true).ok()??;
        content.get(field).map(Value::to_string)
    };

    // An update's `set` is its new values field by field, each beside the
    // node's value now, and so are the properties it sets or removes and the
    // text it replaces; every other field is shown as written.
    let is_describe = kind == "update_node" && is_describe_update_op(obj);
    let is_summary_content = matches!(kind, "create_content" | "update_content")
        && obj
            .get("id")
            .and_then(Value::as_str)
            .is_some_and(|id| summary_ids.contains(id));
    let mut values = Vec::new();
    for (key, value) in fields {
        match (key.as_str(), value.as_object()) {
            ("set", Some(set)) if kind == "update_node" => {
                for (field, new) in set {
                    values.push(WireValueVm {
                        field: field.clone(),
                        old: current_image
                            .and_then(|image| image.get(now_as(field)))
                            .and_then(|old| serde_json::to_string(old).ok()),
                        new: serde_json::to_string(new).unwrap_or_default(),
                        generated: is_describe
                            && matches!(
                                field.as_str(),
                                "description" | "description_source" | "title"
                            ),
                    });
                }
            }
            _ => values.push(WireValueVm {
                field: key.clone(),
                old: properties_now(held, key, value).or_else(|| body_now(key)),
                new: serde_json::to_string(value).unwrap_or_default(),
                generated: is_summary_content && key.as_str() == "body",
            }),
        }
    }
    values
}

/// What a node calls the field an update sets as `field`.
fn now_as(field: &str) -> &str {
    if field == "description_source" {
        "description_source_id"
    } else {
        field
    }
}

fn resolve_name(
    id: &str,
    entity: EntityKind,
    created: &HashMap<String, Created>,
    client: &GraphClient,
    node_cache: &mut HashMap<String, Option<NodeView>>,
) -> WireNameVm {
    let mut name = WireNameVm {
        id: id.to_owned(),
        ..WireNameVm::default()
    };
    if let Some(made) = created.get(id) {
        name.title = Some(made.title.clone());
        name.kind.clone_from(&made.kind);
        // What is made in a change is verified by none of its operations.
        name.verified = made.kind.as_ref().map(|_| false);
        return name;
    }
    match entity {
        EntityKind::Node => {
            if let Some(NodeView { image, .. }) = lookup_node(client, node_cache, id) {
                name.title = row_text(image, "title");
                name.kind = row_text(image, "kind");
                name.verified = Some(assertion::is_verified(image));
            }
        }
        EntityKind::Edge => name.title = lookup_edge_title(client, id),
        EntityKind::Content => {
            name.title = lookup_content_title(client, created, node_cache, id);
        }
    }
    name
}

fn node_title(
    client: &GraphClient,
    node_cache: &mut HashMap<String, Option<NodeView>>,
    id: &str,
) -> Option<String> {
    lookup_node(client, node_cache, id)
        .and_then(|view| view.image.get("title"))
        .and_then(Value::as_str)
        .map(str::to_owned)
}

/// A content has no title of its own: it is named by its owner node's, read
/// from the content's row (an id that is not a content stays unresolved, and
/// approve stays disabled).
fn lookup_content_title(
    client: &GraphClient,
    created: &HashMap<String, Created>,
    node_cache: &mut HashMap<String, Option<NodeView>>,
    id: &str,
) -> Option<String> {
    let content = client.get_content(id, true).ok()??;
    let owner = content.get("owner_node_id").and_then(Value::as_str)?;
    let title = match created.get(owner) {
        Some(made) => made.title.clone(),
        None => node_title(client, node_cache, owner)?,
    };
    Some(format!("content of {title}"))
}

fn lookup_node<'a>(
    client: &GraphClient,
    node_cache: &'a mut HashMap<String, Option<NodeView>>,
    id: &str,
) -> Option<&'a NodeView> {
    node_cache
        .entry(id.to_owned())
        .or_insert_with(|| client.get_node(id, true).ok().flatten())
        .as_ref()
}

fn lookup_edge_title(client: &GraphClient, id: &str) -> Option<String> {
    let map = client.get_edge(id, true).ok()??;
    map.get("type")
        .and_then(Value::as_str)
        .map(|edge_type| format!("{edge_type} edge"))
}

fn is_edge_id_op(kind: &str) -> bool {
    matches!(kind, "update_edge" | "archive_edge" | "unarchive_edge")
}

fn increment_count(counts: &mut Vec<WireKindCountVm>, kind: &str) {
    if let Some(entry) = counts.iter_mut().find(|entry| entry.kind == kind) {
        entry.count = entry.count.saturating_add(1);
    } else {
        counts.push(WireKindCountVm {
            kind: kind.to_owned(),
            count: 1,
        });
    }
}

/// The digest of `row` as this build reads its change.
pub(crate) fn compute_digest(domain: &str, row: &ProposalRow) -> Option<String> {
    let parsed = change::parse(&row.change, normalise).ok()?;
    // The digest names the revision, which a proposal counts from its base.
    let base = row.revision.parse::<u128>().ok()?.checked_sub(1)?;
    let built = proposal::Proposal::new(
        row.proposal_id.clone(),
        (base > 0).then(|| base.to_string()),
        parsed,
        row.reviewers.clone(),
        row.expires_at_ms,
    )
    .ok()?;
    proposal::digest(domain, &built).ok()
}
