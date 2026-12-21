//! Private, cited memory proposals and the separate reviewer contract.
use crate::catalogue::DomainTarget;
use crate::evidence::{is_digest, is_memory_id, Memory};
use schemars::{JsonSchema, Schema, SchemaGenerator};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use serde_json::Value;

/// Require the named wire objects, including nested fields. Serde alone
/// also accepts positional arrays in place of many structs.
pub fn decode<T: DeserializeOwned + Serialize>(value: &Value) -> Option<T> {
    let decoded = T::deserialize(value).ok()?;
    (serde_json::to_value(&decoded).ok()? == *value).then_some(decoded)
}

/// Explicit null is a value. The field itself is always required.
fn nullable<T: JsonSchema>(generator: &mut SchemaGenerator) -> Schema {
    generator.subschema_for::<Option<T>>()
}

#[derive(Clone, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Proposal {
    #[serde(flatten)]
    pub memory: Memory,
    /// The evidence packet revision.
    #[schemars(regex(pattern = "^[0-9a-f]{64}$"))]
    pub revision: String,
    #[schemars(regex(pattern = "^[0-9a-f]{64}$"))]
    pub handle: String,
}

impl Proposal {
    pub fn valid(&self) -> bool {
        self.memory.valid()
            && is_digest(&self.revision)
            && self.memory.citation.handle(&self.revision).as_ref() == Some(&self.handle)
    }
}

#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProposeInput {
    pub target: DomainTarget,
    pub execution_id: String,
    pub proposal: Proposal,
}

#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Acknowledgement {
    pub id: String,
}

#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct InspectInput {
    pub target: DomainTarget,
    pub execution_id: String,
    pub id: String,
}

#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ReviewInput {
    pub target: DomainTarget,
    pub execution_id: String,
    pub decision: Decision,
}

#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum Action {
    Approve,
    Reject,
    Withdraw,
    Correct,
}

#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Decision {
    pub request_id: String,
    pub action: Action,
    pub id: String,
    /// The journal revision returned by inspection.
    pub expected: String,
    #[serde(deserialize_with = "Option::deserialize")]
    #[schemars(schema_with = "nullable::<String>")]
    pub statement: Option<String>,
}

impl Decision {
    pub fn valid(&self) -> bool {
        is_memory_id(&self.request_id)
            && is_memory_id(&self.id)
            && is_digest(&self.expected)
            && match self.action {
                Action::Correct => {
                    self.request_id != self.id
                        && self.statement.as_ref().is_some_and(|s| {
                            !s.is_empty()
                                && s.len() <= 512
                                && s.trim() == s
                                && !s.contains(char::is_control)
                        })
                }
                _ => self.statement.is_none(),
            }
    }
}

#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum State {
    Pending,
    Approved,
    Rejected,
    Withdrawn,
    Corrected,
    Superseded,
    Stale,
}

#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Origin {
    pub actor: String,
    pub client: String,
    pub execution: String,
    pub model: String,
    pub prompt: String,
    pub audience: String,
    pub snapshot: String,
    pub handle: String,
    pub profile: String,
}

#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "lowercase")]
pub enum HistoryAction {
    Propose,
    Approve,
    Reject,
    Correct,
    Withdraw,
    Supersede,
}

#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Event {
    pub action: HistoryAction,
    pub actor: String,
    pub client: String,
    pub at_ms: u64,
    pub request_id: String,
}

#[derive(Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Review {
    pub revision: String,
    pub state: State,
    pub candidate: Memory,
    #[serde(deserialize_with = "Option::deserialize")]
    #[schemars(schema_with = "nullable::<Memory>")]
    pub current: Option<Memory>,
    pub origin: Origin,
    #[serde(deserialize_with = "Option::deserialize")]
    #[schemars(schema_with = "nullable::<String>")]
    pub previous: Option<String>,
    pub history: Vec<Event>,
}

impl Review {
    pub fn matches(&self, id: &str) -> bool {
        let valid_text = |s: &str| !s.trim().is_empty() && !s.contains(char::is_control);
        let candidate = &self.candidate;
        is_digest(&self.revision)
            && candidate.id == id
            && candidate.valid()
            && self
                .current
                .as_ref()
                .is_none_or(|m| m.valid() && m.kind == candidate.kind && m.topic == candidate.topic)
            && self.origin.actor == self.origin.audience
            && valid_text(&self.origin.actor)
            && valid_text(&self.origin.client)
            && valid_text(&self.origin.model)
            && valid_text(&self.origin.prompt)
            && valid_text(&self.origin.profile)
            && is_digest(&self.origin.execution)
            && is_digest(&self.origin.snapshot)
            && candidate.citation.handle(&self.origin.snapshot).as_ref()
                == Some(&self.origin.handle)
            && self.previous.as_deref().is_none_or(is_memory_id)
            && self.history.iter().all(|event| {
                is_memory_id(&event.request_id)
                    && valid_text(&event.actor)
                    && valid_text(&event.client)
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    const ID: &str = "00000000-0000-4000-8000-000000000001";
    const REQUEST: &str = "00000000-0000-4000-8000-000000000002";

    fn valid(value: &Value) -> bool {
        decode::<Decision>(value).is_some_and(|d| d.valid())
    }

    #[test]
    fn decisions_require_an_explicit_statement_and_journal_revision() {
        let mut value = json!({"request_id":REQUEST,"id":ID,"action":"approve",
            "expected":"a".repeat(64),"statement":null});
        for action in ["approve", "withdraw", "reject"] {
            value["action"] = json!(action);
            assert!(valid(&value));
            value["statement"] = json!("replacement");
            assert!(!valid(&value));
            value["statement"] = Value::Null;
        }
        for (key, bad) in [
            ("action", json!("supersede")),
            ("action", json!("correct")),
            ("expected", json!("B".repeat(64))),
            ("request_id", json!("wrong")),
            ("id", json!("wrong")),
            ("reviewer", json!("caller")),
        ] {
            let mut changed = value.clone();
            changed[key] = bad;
            assert!(!valid(&changed));
        }
        value.as_object_mut().expect("decision").remove("statement");
        assert!(serde_json::from_value::<Decision>(value).is_err());
    }

    #[test]
    fn correction_requires_a_new_id_and_a_trimmed_byte_bounded_statement() {
        let mut value = json!({"request_id":REQUEST,"id":ID,"action":"correct",
            "expected":"a".repeat(64),"statement":"é".repeat(256)});
        assert!(valid(&value));
        value["request_id"] = json!(ID);
        assert!(!valid(&value));
        value["request_id"] = json!(REQUEST);
        for bad in ["", " a", "a ", "a\nb", "a\u{0085}b", &"é".repeat(257)] {
            value["statement"] = json!(bad);
            assert!(!valid(&value));
        }
    }

    #[test]
    fn journal_schemas_require_the_nullable_fields() {
        for (schema, name) in [
            (schemars::schema_for!(Decision), "statement"),
            (schemars::schema_for!(Review), "previous"),
            (schemars::schema_for!(Review), "current"),
        ] {
            assert!(schema.as_value()["required"]
                .as_array()
                .expect("required")
                .contains(&json!(name)));
            assert!(schema.as_value()["properties"][name]
                .to_string()
                .contains("\"null\""));
        }
    }
}
