//! One launcher-bound selection, its evidence and an ephemeral highlight proposal.
//! Presentation never approves a proposal or changes the underlying knowledge.
use super::{evidence, object, ContextDoor, ContextError, DomainTarget};
use keeper_files_api::{
    evidence::{is_memory_id, Packet, Request, MAX_HITS},
    live_view::{Failure, Intent, PresentInput, Presentation, Reply, Selection, SelectionInput},
    memory::decode,
};
use rmcp::model::{CallToolRequestParams, CallToolResult, Tool, ToolAnnotations};
use serde_json::{json, Value};
use std::time::{SystemTime, UNIX_EPOCH};

const SELECT: &str = "view_selection";
const ASSEMBLE: &str = "context_assemble";
const PRESENT: &str = "view_present";

pub(super) fn tools() -> Vec<Tool> {
    let id = json!({"type":"string","pattern":"^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$"});
    let mut intent = schemars::schema_for!(Intent).to_value();
    intent["properties"]["request_id"] = id.clone();
    intent["properties"]["revision"] = id.clone();
    intent["properties"]["expires_at_ms"] =
        json!({"type":"integer","minimum":1,"maximum":9007199254740991_i64});
    let mut selection = schemars::schema_for!(Reply<Selection>).to_value();
    let mut evidence = schemars::schema_for!(Reply<Packet>).to_value();
    evidence["type"] = json!("object");
    let mut receipt = schemars::schema_for!(Reply<Presentation>).to_value();
    selection["type"] = json!("object");
    receipt["type"] = json!("object");
    vec![
        Tool::new(SELECT,"Read shared entry references. Supply the prior revision to require an unchanged selection.",
            object(json!({"type":"object","additionalProperties":false,"properties":{"revision":id}})))
            .with_raw_output_schema(object(selection))
            .with_annotations(ToolAnnotations::new().read_only(true)),
        Tool::new(ASSEMBLE,"Assemble cited evidence for the exact shared selection under a token budget.",
            object(json!({"type":"object","additionalProperties":false,
                "properties":{"view_revision":id,"query":{"type":"string","minLength":1,"maxLength":512},
                    "budget":{"type":"integer","minimum":1,"maximum":u32::MAX},
                    "limit":{"type":"integer","minimum":1,"maximum":MAX_HITS,"default":5}},
                "required":["view_revision","query","budget"]})))
            .with_raw_output_schema(object(evidence))
            .with_annotations(ToolAnnotations::new().read_only(true)),
        Tool::new(PRESENT, "Propose a highlight of one selected entry. The paired window must already have consent. Set the request deadline at most 15 seconds ahead. The request expires at that deadline or when the pairing expires, whichever comes first. Retry unchanged. A highlight never approves a change.",
            object(intent))
            .with_raw_output_schema(object(receipt))
            .with_annotations(ToolAnnotations::new().read_only(false).destructive(false).idempotent(true)),
    ]
}

fn now_ms() -> Option<i64> {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()?
        .as_millis()
        .try_into()
        .ok()
}

enum Action {
    Select(Option<String>),
    Assemble(String, Request),
    Present(Intent),
}

fn parse(mut call: CallToolRequestParams) -> Option<Action> {
    match call.name.as_ref() {
        SELECT => {
            let mut args = call.arguments.unwrap_or_default();
            let revision = match args.remove("revision") {
                None => None,
                Some(Value::String(id)) if is_memory_id(&id) => Some(id),
                _ => return None,
            };
            args.is_empty().then_some(Action::Select(revision))
        }
        ASSEMBLE => {
            let Value::String(id) = call.arguments.as_mut()?.remove("view_revision")? else {
                return None;
            };
            let request = evidence::parse(call)?;
            (is_memory_id(&id) && matches!(request, Request::Assemble { .. }))
                .then_some(Action::Assemble(id, request))
        }
        PRESENT => {
            let intent: Intent = decode(&Value::Object(call.arguments?))?;
            intent.valid(now_ms()?).then_some(Action::Present(intent))
        }
        _ => None,
    }
}

pub(super) fn covers(selection: &Selection, packet: &Packet) -> bool {
    packet
        .items
        .iter()
        .map(|item| &item.citation)
        .chain(packet.memories.iter().map(|memory| &memory.citation))
        .all(|citation| {
            selection.items.iter().any(|reference| {
                reference.entry_id == citation.entry_id && reference.revision == citation.revision
            })
        })
}

fn refused(status: Failure) -> CallToolResult {
    CallToolResult::structured(json!({"status":status}))
}

impl ContextDoor {
    fn view_domain(&self) -> DomainTarget {
        DomainTarget {
            server: self.server.as_str().to_owned(),
            domain: self.binding.domain.clone(),
        }
    }

    async fn selection(&self, expected: Option<&str>) -> Result<Reply<Selection>, ContextError> {
        let input = SelectionInput {
            target: self.view_domain(),
            execution_id: self.binding.execution_id.clone(),
            revision: expected.map(str::to_owned),
        };
        let row = self
            .bound_call("files.view_selection", json!(input))
            .await?;
        let now = now_ms().ok_or(ContextError::Unavailable)?;
        let reply = Selection::checked(&row, expected, now).ok_or(ContextError::Unavailable)?;
        if let Reply::Accepted(s) = &reply {
            if self.view_target.get_or_init(|| s.target.clone()) != &s.target {
                self.closed
                    .store(true, std::sync::atomic::Ordering::Release);
                return Err(ContextError::Unavailable);
            }
        }
        Ok(reply)
    }

    pub(super) async fn view(
        &self,
        call: CallToolRequestParams,
    ) -> Result<CallToolResult, ContextError> {
        let action = parse(call).ok_or(ContextError::Unavailable)?;
        let expected = match &action {
            Action::Select(id) => id.as_deref(),
            Action::Assemble(id, _) => Some(id.as_str()),
            Action::Present(intent) => {
                if intent.expires_at_ms <= now_ms().ok_or(ContextError::Unavailable)? {
                    return Ok(refused(Failure::Expired));
                }
                Some(intent.revision.as_str())
            }
        };
        let selected = match self.selection(expected).await? {
            Reply::Accepted(s) => s,
            Reply::Refused { status } => return Ok(refused(status)),
        };
        let result = match action {
            Action::Select(_) => Ok(CallToolResult::structured(json!(selected))),
            Action::Assemble(_, request) => self.evidence_request(request, Some(&selected)).await,
            Action::Present(intent) => {
                let now = now_ms().ok_or(ContextError::Unavailable)?;
                if let Some(status) = intent.refusal(&selected, now) {
                    return Ok(refused(status));
                }
                let input = PresentInput {
                    target: self.view_domain(),
                    execution_id: self.binding.execution_id.clone(),
                    intent,
                };
                let row = self.bound_call("files.view_present", json!(input)).await?;
                let now = now_ms().ok_or(ContextError::Unavailable)?;
                let receipt = input
                    .intent
                    .receipt(&row, &selected, now)
                    .ok_or(ContextError::Unavailable)?;
                return Ok(CallToolResult::structured(json!(receipt)));
            }
        };
        // A changed selection can itself cause evidence release to fail.
        // Recheck even on refusal, preserving it only for the same selection.
        match self.selection(Some(&selected.revision)).await? {
            Reply::Accepted(current) if current == selected => result,
            Reply::Accepted(_) => Ok(refused(Failure::Stale)),
            Reply::Refused { status } => Ok(refused(status)),
        }
    }
}

#[cfg(test)]
mod tests;
