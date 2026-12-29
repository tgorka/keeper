//! Only the launcher can select a producer execution. Review is local-only.
use super::{evidence, object, ContextDoor, ContextError, DomainTarget};
use keeper_files_api::memory::{decode, Acknowledgement, Proposal, ProposeInput};
use rmcp::model::{CallToolRequestParams, CallToolResult, Tool, ToolAnnotations};
use serde_json::{json, Value};

pub(super) const PROPOSE: &str = "memory_propose";

pub(super) fn tools() -> Vec<Tool> {
    let mut tools = evidence::tools();
    let mut schema = schemars::schema_for!(Proposal).to_value();
    let fields = &mut schema["properties"];
    fields["id"]["pattern"] =
        json!("^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$");
    fields["kind"]["enum"] = json!(["preference", "decision"]);
    fields["topic"]["pattern"] = json!("^[a-z][a-z0-9._-]{0,63}$");
    fields["statement"]["minLength"] = json!(1);
    fields["statement"]["maxLength"] = json!(512);
    tools.push(Tool::new(
        PROPOSE,
        "Propose a private preference or decision for human review. Use a fresh UUID v4, the packet revision and the exact source citation and handle. Keep the statement trimmed, without control characters, within 512 UTF-8 bytes. Retry unchanged with the same id.",
        object(schema),
    )
    .with_raw_output_schema(object(schemars::schema_for!(Acknowledgement).to_value()))
    .with_annotations(ToolAnnotations::new().read_only(false).destructive(false).idempotent(true)));
    tools
}

impl ContextDoor {
    pub(super) async fn propose(
        &self,
        request: CallToolRequestParams,
    ) -> Result<CallToolResult, ContextError> {
        let args = request.arguments.ok_or(ContextError::Unavailable)?;
        let proposal: Proposal = decode(&Value::Object(args)).ok_or(ContextError::Unavailable)?;
        if !proposal.valid() {
            return Err(ContextError::Unavailable);
        }
        let input = ProposeInput {
            target: DomainTarget {
                server: self.server.as_str().to_owned(),
                domain: self.binding.domain.clone(),
            },
            execution_id: self.binding.execution_id.clone(),
            proposal,
        };
        let answer = self
            .bound_call("files.memory_propose", json!(input))
            .await?;
        if answer == json!({"id":input.proposal.memory.id}) {
            Ok(CallToolResult::structured(answer))
        } else {
            Err(ContextError::Unavailable)
        }
    }
}

#[cfg(test)]
mod tests;
