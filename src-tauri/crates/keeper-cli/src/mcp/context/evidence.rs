//! Restricted, launcher-selected discovery. The caller can neither choose a
//! domain nor introduce a source, an encoder or a grant into the result.
use super::{object, ContextDoor};
use keeper_files_api::{
    catalogue::{ContextCheckAnswer, DomainTarget, EvidenceInput, ReleaseInput},
    evidence::{is_digest, Omission, Packet, Request, MAX_BUDGET, MAX_HITS},
};
use keeper_graph::protocol::is_ulid;
use rmcp::model::{CallToolRequestParams, CallToolResult, Tool, ToolAnnotations};
use serde_json::{json, Value};
use std::collections::BTreeSet;

const SEARCH: &str = "context_search";
const ASSEMBLE: &str = "context_assemble";
const EXPAND: &str = "context_expand";

pub(super) fn tools() -> Vec<Tool> {
    let budget = json!({"type":"integer","minimum":1,"maximum":u32::MAX});
    let query = json!({"type":"string","minLength":1,"maxLength":512});
    let limit = json!({"type":"integer","minimum":1,"maximum":MAX_HITS,"default":5});
    let predicate = json!({"type":"object","additionalProperties":false,
        "properties":{"root":{"type":"string","pattern":"^[0-7][0-9A-HJKMNP-TV-Z]{25}$"},
          "relation":{"type":"string","minLength":1,"maxLength":128},"direction":{"type":"string","enum":["in","out"]}},
        "required":["root","relation","direction"]});
    let tool = |name: &'static str, description: &'static str, schema: Value| {
        Tool::new(name, description, object(schema))
            .with_raw_output_schema(object(schemars::schema_for!(Packet).to_value()))
            .with_annotations(ToolAnnotations::new().read_only(true))
    };
    vec![
        tool(SEARCH,"Rank approved sources. Returns citations and expansion handles. Budget is a token cap.",
            json!({"type":"object","additionalProperties":false,"properties":{"query":query,"budget":budget,"limit":limit},"required":["query","budget"]})),
        tool(ASSEMBLE,"Get cited excerpts for a query or exact counts for a directed predicate within the approved graph. Supply a token budget.",
            json!({"type":"object","additionalProperties":false,"properties":{"query":query,"budget":budget,"limit":limit,"predicate":predicate},
                "required":["budget"],"oneOf":[
                {"required":["query"],"not":{"required":["predicate"]}},
                {"required":["predicate"],"not":{"anyOf":[{"required":["query"]},{"required":["limit"]}]}}
            ]})),
        tool(EXPAND,"Expand an unchanged citation under a token budget. A changed snapshot requires a fresh search.",
            json!({"type":"object","additionalProperties":false,"properties":{"handle":{"type":"string","pattern":"^[0-9a-f]{64}$"},"budget":budget},"required":["handle","budget"]})),
    ]
}

fn parse(call: CallToolRequestParams) -> Option<Request> {
    let mut args = call.arguments?;
    if args.contains_key("action") {
        return None;
    }
    let action = match call.name.as_ref() {
        SEARCH => "search",
        ASSEMBLE if args.contains_key("predicate") => "related",
        ASSEMBLE => "assemble",
        EXPAND => "expand",
        _ => return None,
    };
    if matches!(action, "search" | "assemble") {
        args.entry("limit").or_insert(json!(5));
    }
    args.insert("action".into(), json!(action));
    let input = Value::Object(args);
    let request: Request = serde_json::from_value(input.clone()).ok()?;
    if let Request::Related { predicate, .. } = &request {
        if !is_ulid(&predicate.root) {
            return None;
        }
    }
    (request.valid() && serde_json::to_value(&request).ok()? == input).then_some(request)
}

fn distinct(ids: &[String]) -> bool {
    ids.iter().all(|id| is_ulid(id)) && ids.iter().collect::<BTreeSet<_>>().len() == ids.len()
}

fn accepts(input: &EvidenceInput, p: &Packet) -> bool {
    if p.domain != input.target.domain
        || !is_digest(&p.revision)
        || p.graph_revision.len() != 36
        || !p.graph_revision.bytes().enumerate().all(|(i, b)| {
            if matches!(i, 8 | 13 | 18 | 23) {
                b == b'-'
            } else {
                b.is_ascii_hexdigit()
            }
        })
        || !matches!(p.profile.as_str(), "kce-test-16-v1" | "kce-test-16-v2")
        || p.complete != p.omissions.is_empty()
        || p.budget > input.request.budget().min(MAX_BUDGET)
        || !p.fits()
    {
        return false;
    }
    if let Request::Related { predicate, .. } = &input.request {
        let Some(exact) = &p.exact else {
            return false;
        };
        return &exact.predicate == predicate
            && p.items.is_empty()
            && exact.edge_count <= 128
            && exact.neighbour_count <= 64
            && exact.neighbour_count <= exact.edge_count
            && (exact.neighbour_count == 0) == (exact.edge_count == 0)
            && distinct(&exact.edge_ids)
            && distinct(&exact.neighbour_ids)
            && if p.complete {
                exact.edge_count as usize == exact.edge_ids.len()
                    && exact.neighbour_count as usize == exact.neighbour_ids.len()
            } else {
                p.omissions == [Omission::GraphIdBudget]
                    && exact.edge_ids.is_empty()
                    && exact.neighbour_ids.is_empty()
            };
    }
    if p.exact.is_some() {
        return false;
    }
    let mut ids = BTreeSet::new();
    for item in &p.items {
        let c = &item.citation;
        if !ids.insert(&c.entry_id)
            || !is_ulid(&c.entry_id)
            || c.revision.is_empty()
            || !c.revision.bytes().all(|b| b.is_ascii_digit())
            || !c.content_id.strip_prefix("sha256:").is_some_and(is_digest)
            || c.byte_start > c.byte_end
            || c.byte_end > 4096
            || item.title.is_empty()
            || c.handle(&p.revision).as_ref() != Some(&item.handle)
            || item.reasons.is_empty()
            || item.reasons.iter().collect::<BTreeSet<_>>().len() != item.reasons.len()
            || (item.reasons.iter().any(|r| r == "expanded")
                != matches!(input.request, Request::Expand { .. }))
            || !item
                .reasons
                .iter()
                .all(|r| matches!(r.as_str(), "lexical" | "semantic" | "graph" | "expanded"))
            || item
                .excerpt
                .as_ref()
                .is_some_and(|text| text.len() != (c.byte_end - c.byte_start) as usize)
        {
            return false;
        }
        if !matches!(input.request, Request::Search { .. })
            && item.excerpt.is_none()
            && !p.omissions.contains(&Omission::ExcerptBudget)
        {
            return false;
        }
    }
    match &input.request {
        Request::Search { limit, .. } => {
            p.items.len() <= *limit as usize && p.items.iter().all(|item| item.excerpt.is_none())
        }
        Request::Assemble { limit, .. } => p.items.len() <= *limit as usize,
        Request::Expand { handle, .. } => match p.items.as_slice() {
            [item] => &item.handle == handle && item.reasons == ["expanded"],
            [] => p.omissions.contains(&Omission::SourceBudget),
            _ => false,
        },
        Request::Related { .. } => false,
    }
}

impl ContextDoor {
    pub(super) async fn evidence(&self, call: CallToolRequestParams) -> Option<CallToolResult> {
        let input = EvidenceInput {
            target: DomainTarget {
                server: self.server.as_str().to_owned(),
                domain: self.binding.domain.clone(),
            },
            execution_id: self.binding.execution_id.clone(),
            request: parse(call)?,
        };
        let row = self
            .bound_call("files.context_evidence", json!(input))
            .await?;
        let packet: Packet = serde_json::from_value(row.clone()).ok()?;
        if serde_json::to_value(&packet).ok()? != row || !accepts(&input, &packet) {
            return None;
        }
        let result = CallToolResult::structured(row);
        if serde_json::to_vec(&result).ok()?.len() > packet.budget as usize {
            return None;
        }
        let release = ReleaseInput {
            target: input.target,
            execution_id: input.execution_id,
            revision: packet.revision,
        };
        let answer = self
            .bound_call("files.context_release", json!(release))
            .await?;
        ContextCheckAnswer::positive(&answer).then_some(result)
    }
}
