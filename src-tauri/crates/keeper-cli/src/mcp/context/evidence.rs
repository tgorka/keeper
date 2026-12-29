//! Restricted, launcher-selected discovery. The caller can neither choose a
//! domain nor introduce a source, an encoder or a grant into the result.
use super::{object, ContextDoor, ContextError, Surface};
use keeper_files_api::{
    catalogue::{ContextCheckAnswer, DomainTarget, EvidenceInput, ReleaseInput},
    evidence::{
        is_digest, valid_memories, Omission, Packet, Request, MAX_BUDGET, MAX_HITS, MAX_MEMORIES,
    },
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

pub(super) fn parse(call: CallToolRequestParams) -> Option<Request> {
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

fn accepts_memories(surface: &Surface, request: &Request, p: &Packet) -> bool {
    let omitted = p.omissions.contains(&Omission::MemoryBudget);
    if p.memories.is_empty() && !omitted {
        return true;
    }
    let (Surface::Memory | Surface::View, Request::Assemble { query, .. }) = (surface, request)
    else {
        return false;
    };
    if !valid_memories(&p.memories)
        || (omitted
            && (p.memories.len() == MAX_MEMORIES
                || p.items.iter().any(|item| item.excerpt.is_some())
                || !query.contains(char::is_alphanumeric)))
        || (!p.memories.is_empty() && p.omissions.contains(&Omission::SourceBudget))
    {
        return false;
    }
    // The cited entry can be outside the ranked hits. Check any source
    // identities and UTF-8 boundaries that are visible in this packet.
    let mut sources = std::collections::BTreeMap::new();
    for memory in &p.memories {
        let c = &memory.citation;
        let identity = (&c.revision, &c.content_id);
        if !memory.matches(query)
            || sources
                .insert(&c.entry_id, identity)
                .is_some_and(|prior| prior != identity)
        {
            return false;
        }
        for item in &p.items {
            let hit = &item.citation;
            if hit.entry_id != c.entry_id {
                continue;
            }
            if (&hit.revision, &hit.content_id) != identity {
                return false;
            }
            if let Some(text) = &item.excerpt {
                for offset in [c.byte_start, c.byte_end] {
                    if (hit.byte_start..=hit.byte_end).contains(&offset)
                        && !text.is_char_boundary((offset - hit.byte_start) as usize)
                    {
                        return false;
                    }
                }
            }
        }
    }
    true
}

fn accepts(surface: &Surface, input: &EvidenceInput, p: &Packet) -> bool {
    if !input.request.valid()
        || p.domain != input.target.domain
        || !is_digest(&p.revision)
        || p.graph_revision.len() != 36
        || !p.graph_revision.bytes().enumerate().all(|(i, b)| {
            if matches!(i, 8 | 13 | 18 | 23) {
                b == b'-'
            } else {
                b.is_ascii_hexdigit()
            }
        })
        || keeper_notes::derivation::dimensions(&p.profile).is_err()
        || p.complete != p.omissions.is_empty()
        || p.omissions
            .iter()
            .enumerate()
            .any(|(i, why)| p.omissions[..i].contains(why))
        || p.budget > input.request.budget().min(MAX_BUDGET)
        || !p.fits()
        || !accepts_memories(surface, &input.request, p)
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
    pub(super) async fn evidence(
        &self,
        call: CallToolRequestParams,
    ) -> Result<CallToolResult, ContextError> {
        let request = parse(call).ok_or(ContextError::Unavailable)?;
        self.evidence_request(request, None).await
    }

    pub(super) async fn evidence_request(
        &self,
        request: Request,
        selection: Option<&keeper_files_api::live_view::Selection>,
    ) -> Result<CallToolResult, ContextError> {
        let input = EvidenceInput {
            target: DomainTarget {
                server: self.server.as_str().to_owned(),
                domain: self.binding.domain.clone(),
            },
            execution_id: self.binding.execution_id.clone(),
            request,
        };
        let row = self
            .bound_call("files.context_evidence", json!(input))
            .await?;
        // Bound untrusted data before cloning it or building both MCP copies.
        if serde_json::to_vec(&row)
            .map_err(|_| ContextError::Unavailable)?
            .len()
            > input.request.budget().min(MAX_BUDGET) as usize
        {
            return Err(ContextError::Unavailable);
        }
        let packet: Packet =
            serde_json::from_value(row.clone()).map_err(|_| ContextError::Unavailable)?;
        if serde_json::to_value(&packet).map_err(|_| ContextError::Unavailable)? != row
            || !accepts(&self.binding.surface, &input, &packet)
            || (self.binding.surface == Surface::View
                && !selection.is_some_and(|s| super::live_view::covers(s, &packet)))
        {
            return Err(ContextError::Unavailable);
        }
        let result = CallToolResult::structured(row);
        if serde_json::to_vec(&result)
            .map_err(|_| ContextError::Unavailable)?
            .len()
            > packet.budget as usize
        {
            return Err(ContextError::Unavailable);
        }
        let release = ReleaseInput {
            target: input.target,
            execution_id: input.execution_id,
            revision: packet.revision,
        };
        let answer = self
            .bound_call("files.context_release", json!(release))
            .await?;
        if ContextCheckAnswer::positive(&answer) {
            Ok(result)
        } else {
            Err(ContextError::Unavailable)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use keeper_files_api::evidence::Item;

    fn fixture() -> (EvidenceInput, Packet) {
        let input = EvidenceInput {
            target: DomainTarget {
                server: "https://example.invalid".into(),
                domain: "demo".into(),
            },
            execution_id: "run".into(),
            request: Request::Assemble {
                query: "RAIL?".into(),
                budget: 4096,
                limit: 1,
            },
        };
        let packet = serde_json::from_value(json!({
            "domain":"demo","revision":"d".repeat(64),"profile":"kce-test-16-v1",
            "graph_revision":"00000000-0000-4000-8000-000000000001",
            "budget":4096,"complete":true,"omissions":[],"items":[],"exact":null,
            "memories":[{"id":"00000000-0000-4000-8000-000000000002",
                "kind":"decision","topic":"travel.rail","statement":"Use \"λ\".",
                "citation":{"entry_id":"00000000000000000000000001","revision":"1",
                    "content_id":format!("sha256:{}", "c".repeat(64)),"byte_start":0,"byte_end":2}}]
        }))
        .expect("packet");
        (input, packet)
    }

    #[test]
    fn memory_and_its_omission_require_opt_in_and_a_matching_assembly() {
        let (mut input, mut p) = fixture();
        assert!(accepts(&Surface::Memory, &input, &p));
        assert!(!accepts(&Surface::Evidence, &input, &p));
        let wire = CallToolResult::structured(json!(p));
        assert_eq!(
            p.serialized_cost(),
            Some(serde_json::to_vec(&wire).expect("wire").len())
        );
        let mut bad = p.clone();
        bad.memories[0].topic = "travel.rails".into();
        assert!(!accepts(&Surface::Memory, &input, &bad));
        bad.memories[0].topic = "rail".into();
        bad.memories[0].statement = "invalid\ntext".into();
        assert!(!accepts(&Surface::Memory, &input, &bad));
        bad = p.clone();
        bad.memories.push(p.memories[0].clone());
        assert!(!accepts(&Surface::Memory, &input, &bad));
        bad = p.clone();
        bad.budget = 1024;
        assert!(!accepts(&Surface::Memory, &input, &bad));
        p.memories.clear();
        p.budget = 1024;
        p.omissions.push(Omission::MemoryBudget);
        assert!(!accepts(&Surface::Memory, &input, &p));
        p.complete = false;
        assert!(accepts(&Surface::Memory, &input, &p));
        assert!(!accepts(&Surface::Evidence, &input, &p));
        input.request = Request::Search {
            query: "rail".into(),
            limit: 1,
            budget: 4096,
        };
        assert!(!accepts(&Surface::Memory, &input, &p));
        assert!(!accepts(&Surface::Memory, &input, &fixture().1));
    }

    #[test]
    fn memory_cannot_contradict_a_visible_citation_or_split_an_excerpt_character() {
        let (input, mut p) = fixture();
        let citation = p.memories[0].citation.clone();
        p.items.push(Item {
            handle: citation.handle(&p.revision).expect("handle"),
            citation,
            title: "Rail".into(),
            reasons: vec!["lexical".into()],
            excerpt: Some("λ".into()),
        });
        assert!(accepts(&Surface::Memory, &input, &p));
        p.memories[0].citation.byte_start = 1;
        assert!(!accepts(&Surface::Memory, &input, &p));
        p.memories[0].citation.byte_start = 0;
        p.memories[0].citation.revision = "2".into();
        assert!(!accepts(&Surface::Memory, &input, &p));
        p.items.clear();
        let mut other = p.memories[0].clone();
        other.id = "00000000-0000-4000-8000-000000000003".into();
        other.kind = "preference".into();
        other.citation.revision = "1".into();
        p.memories.push(other);
        assert!(!accepts(&Surface::Memory, &input, &p));
    }
}
