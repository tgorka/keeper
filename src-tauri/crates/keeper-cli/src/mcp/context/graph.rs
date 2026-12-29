//! The launcher selects this pair of tools instead of the file reader.
use keeper_graph::protocol::is_ulid;
use keeper_graph_api::{
    ContextCheckInput, ContextMapAnswer, ContextMapInput, ContextQueryAnswer, ContextQueryInput,
    Target,
};
use rmcp::model::{CallToolRequestParams, CallToolResult, Tool, ToolAnnotations};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use super::{object, valid_id, ContextDoor, ContextError};

const MAP: &str = "context_map";
const QUERY: &str = "context_query";
const DEFAULT_LIMIT: u32 = 16;

pub(super) fn tools() -> Vec<Tool> {
    let root = json!({"type":"string","pattern":"^[0-7][0-9A-HJKMNP-TV-Z]{25}$"});
    let cursor = json!({"type":"string","pattern":r"^[^\s\x00-\x1f\x7f-\x9f]+$"});
    let revision = json!({"type":"string","format":"uuid",
        "pattern":"^[a-fA-F0-9]{8}(-[a-fA-F0-9]{4}){3}-[a-fA-F0-9]{12}$"});
    let limit = json!({"type":"integer","minimum":1,"maximum":32,"default":DEFAULT_LIMIT});
    let name = json!({"type":"string","pattern":r"\S"});
    vec![
        Tool::new(
            MAP,
            "List authorized collections, or pass a root and revision to explore one or two hops. Repeat the same arguments with revision and continuation for another page.",
            object(json!({
                "type":"object", "additionalProperties":false,
                "properties":{
                    "root":root, "depth":{"type":"integer","minimum":0,"maximum":2},
                    "revision":revision, "limit":limit, "continuation":cursor
                },
                "dependentRequired":{"root":["revision"],"continuation":["revision"]},
                "if":{"required":["root"]},
                "then":{"properties":{"depth":{"minimum":1}}},
                "else":{"properties":{"depth":{"const":0}}}
            })),
        )
        .with_raw_output_schema(object(schemars::schema_for!(ContextMapAnswer).to_value()))
        .with_annotations(ToolAnnotations::new().read_only(true)),
        Tool::new(
            QUERY,
            "Follow one relation from a root in the mapped revision. Kind and tag filter the neighbour.",
            object(json!({
                "type":"object", "additionalProperties":false,
                "properties":{
                    "template":{"type":"string","const":"related"}, "root":root, "revision":revision,
                    "relation":name, "direction":{"type":"string","enum":["out","in"]},
                    "kind":name, "tag":name, "limit":limit, "continuation":cursor
                },
                "required":["template","root","revision","relation","direction"]
            })),
        )
        .with_raw_output_schema(object(schemars::schema_for!(ContextQueryAnswer).to_value()))
        .with_annotations(ToolAnnotations::new().read_only(true)),
    ]
}

fn valid_revision(value: &str) -> bool {
    value.len() == 36
        && value.bytes().enumerate().all(|(i, byte)| match i {
            8 | 13 | 18 | 23 => byte == b'-',
            _ => byte.is_ascii_hexdigit(),
        })
}

// Require the exact JSON object shape even where serde accepts positional arrays.
fn exact<T: for<'de> Deserialize<'de> + Serialize>(row: &Value) -> Option<T> {
    let answer = T::deserialize(row).ok()?;
    (serde_json::to_value(&answer).ok()? == *row).then_some(answer)
}

impl ContextDoor {
    pub(super) async fn graph(
        &self,
        request: CallToolRequestParams,
    ) -> Result<CallToolResult, ContextError> {
        let mut args = request.arguments.unwrap_or_default();
        if args.contains_key("target")
            || args.contains_key("execution_id")
            || args.values().any(|v| {
                v.is_null()
                    || v.as_str()
                        .is_some_and(|s| s.trim().is_empty() || s.contains(char::is_control))
            })
        {
            return Err(ContextError::Unavailable);
        }
        let target = Target {
            server: self.server.as_str().to_owned(),
            domain: self.binding.domain.clone(),
        };
        args.insert("target".into(), json!(target));
        args.insert("execution_id".into(), json!(self.binding.execution_id));
        let input = Value::Object(args);
        let asked = input["revision"].as_str();
        if asked.is_some_and(|revision| !valid_revision(revision))
            || input["limit"]
                .as_u64()
                .is_some_and(|n| !(1..=32).contains(&n))
            || input["root"].as_str().is_some_and(|id| !is_ulid(id))
            || input["continuation"]
                .as_str()
                .is_some_and(|c| asked.is_none() || !valid_id(c))
        {
            return Err(ContextError::Unavailable);
        }

        let (row, requested_revision) = match request.name.as_ref() {
            MAP => {
                let map =
                    ContextMapInput::deserialize(&input).map_err(|_| ContextError::Unavailable)?;
                match map.root {
                    None if map.depth.unwrap_or(0) == 0 => {}
                    Some(_) if asked.is_some() && matches!(map.depth, None | Some(1..=2)) => {}
                    _ => return Err(ContextError::Unavailable),
                }
                let row = self.bound_call("graph.context_map", input).await?;
                let answer = exact::<ContextMapAnswer>(&row).ok_or(ContextError::Unavailable)?;
                if answer.matched_nodes > 64
                    || answer.nodes.len() > answer.matched_nodes as usize
                    || answer.nodes.len() > map.limit.unwrap_or(DEFAULT_LIMIT) as usize
                {
                    return Err(ContextError::Unavailable);
                }
                (row, map.revision)
            }
            QUERY => {
                let query = ContextQueryInput::deserialize(&input)
                    .map_err(|_| ContextError::Unavailable)?;
                if query.template != "related" || !matches!(query.direction.as_str(), "out" | "in")
                {
                    return Err(ContextError::Unavailable);
                }
                let row = self.bound_call("graph.context_query", input).await?;
                let answer = exact::<ContextQueryAnswer>(&row).ok_or(ContextError::Unavailable)?;
                if answer.rows.len() > query.limit.unwrap_or(DEFAULT_LIMIT) as usize {
                    return Err(ContextError::Unavailable);
                }
                for edge in &answer.rows {
                    let (root, neighbour) = if query.direction == "out" {
                        (&edge.from_id, &edge.to_id)
                    } else {
                        (&edge.to_id, &edge.from_id)
                    };
                    if edge.direction != query.direction
                        || root != &query.root
                        || neighbour != &edge.node_id
                    {
                        return Err(ContextError::Unavailable);
                    }
                }
                (row, Some(query.revision))
            }
            _ => return Err(ContextError::Unavailable),
        };
        let revision = row["revision"].as_str().ok_or(ContextError::Unavailable)?;
        if row["domain"] != self.binding.domain
            || !valid_revision(revision)
            || requested_revision.is_some_and(|r| r != revision)
            || match row["coverage"].as_str().ok_or(ContextError::Unavailable)? {
                "complete" => !row["continuation"].is_null(),
                "partial" => !valid_id(
                    row["continuation"]
                        .as_str()
                        .ok_or(ContextError::Unavailable)?,
                ),
                _ => true,
            }
        {
            return Err(ContextError::Unavailable);
        }
        let check = ContextCheckInput {
            target,
            execution_id: self.binding.execution_id.clone(),
            revision: revision.to_owned(),
        };
        // Prepare the complete response before the final check. No content or
        // user-selected fields accompany the revision back to the daemon.
        let result = super::super::answer(row);
        let decision = self.bound_call("graph.context_check", json!(check)).await?;
        if decision == json!({"allowed":true}) {
            Ok(result)
        } else {
            Err(ContextError::Unavailable)
        }
    }
}
