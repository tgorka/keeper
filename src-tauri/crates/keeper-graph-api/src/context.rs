//! Execution-scoped graph reads. The execution binding travels only in requests.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::Target;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ContextMapInput {
    pub target: Target,
    pub execution_id: String,
    /// Omit for collections. A root opens its neighbourhood at the given revision.
    pub root: Option<String>,
    /// Zero without a root, one (default) or two with a root.
    #[schemars(range(max = 2))]
    pub depth: Option<u32>,
    #[schemars(range(min = 1, max = 32))]
    pub limit: Option<u32>,
    pub revision: Option<String>,
    pub continuation: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ContextQueryInput {
    pub target: Target,
    pub execution_id: String,
    #[schemars(extend("const" = "related"))]
    pub template: String,
    pub root: String,
    pub revision: String,
    pub relation: String,
    #[schemars(extend("enum" = ["out", "in"]))]
    pub direction: String,
    pub kind: Option<String>,
    pub tag: Option<String>,
    #[schemars(range(min = 1, max = 32))]
    pub limit: Option<u32>,
    pub continuation: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ContextCheckInput {
    pub target: Target,
    pub execution_id: String,
    pub revision: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "lowercase")]
pub enum ContextScope {
    Authorized,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "lowercase")]
pub enum ContextCoverage {
    Complete,
    Partial,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ContextNode {
    pub id: String,
    pub kind: String,
    pub title: String,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    #[schemars(schema_with = "Option::<String>::json_schema")]
    pub description: Option<String>,
    pub revision: String,
    pub tags: Vec<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ContextEdge {
    pub id: String,
    pub from_id: String,
    pub to_id: String,
    pub r#type: String,
    pub revision: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename_all = "lowercase")]
pub enum ContextVocabularyOf {
    Kind,
    Relation,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ContextVocabulary {
    pub id: String,
    pub of: ContextVocabularyOf,
    pub defines: String,
    pub alias: String,
    pub revision: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ContextMapAnswer {
    pub domain: String,
    pub revision: String,
    pub scope: ContextScope,
    pub coverage: ContextCoverage,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    #[schemars(schema_with = "Option::<String>::json_schema")]
    pub continuation: Option<String>,
    /// Unique permitted nodes within this traversal, including a supplied root.
    #[schemars(range(max = 64))]
    pub matched_nodes: u32,
    pub nodes: Vec<ContextNode>,
    pub edges: Vec<ContextEdge>,
    pub vocabulary: Vec<ContextVocabulary>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ContextQueryRow {
    pub edge_id: String,
    pub from_id: String,
    pub to_id: String,
    pub relation: String,
    #[schemars(extend("enum" = ["out", "in"]))]
    pub direction: String,
    pub edge_revision: String,
    pub node_id: String,
    pub node_revision: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ContextQueryAnswer {
    pub domain: String,
    pub revision: String,
    pub scope: ContextScope,
    pub coverage: ContextCoverage,
    #[serde(deserialize_with = "Deserialize::deserialize")]
    #[schemars(schema_with = "Option::<String>::json_schema")]
    pub continuation: Option<String>,
    pub rows: Vec<ContextQueryRow>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ContextCheckAnswer {
    pub allowed: bool,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    fn accepts<T: JsonSchema + serde::de::DeserializeOwned>(value: Value, expected: bool) {
        let schema = schemars::schema_for!(T).to_value();
        assert_eq!(jsonschema::is_valid(&schema, &value), expected);
        assert_eq!(serde_json::from_value::<T>(value).is_ok(), expected);
    }

    #[test]
    fn requests_are_closed_and_require_execution_and_target() {
        let mut input = json!({
            "target":{"server":"https://test.invalid","domain":"test"},
            "execution_id":"test-exec"
        });
        accepts::<ContextMapInput>(input.clone(), true);
        accepts::<ContextCheckInput>(input.clone(), false);
        input["revision"] = json!("00000000-0000-4000-8000-000000000001");
        accepts::<ContextCheckInput>(input.clone(), true);
        input["root"] = json!("00000000000000000000000001");
        accepts::<ContextCheckInput>(input.clone(), false);
        input["template"] = json!("related");
        input["direction"] = json!("out");
        input["relation"] = json!("contains");
        accepts::<ContextQueryInput>(input.clone(), true);
        input["source"] = json!("extra");
        accepts::<ContextQueryInput>(input, false);
        accepts::<ContextMapInput>(json!({"execution_id":"test-exec"}), false);
        accepts::<ContextMapInput>(json!({"target":{"server":"s","domain":"d"}}), false);
        accepts::<ContextMapInput>(
            json!({
                "target":{"server":"s","domain":"d"}, "execution_id":"test-exec", "extra":42
            }),
            false,
        );
    }

    #[test]
    fn responses_require_explicit_nulls_and_exclude_execution() {
        let mut answer = json!({
            "domain":"test","revision":"00000000-0000-4000-8000-000000000001",
            "scope":"authorized","coverage":"complete","rows":[]
        });
        accepts::<ContextQueryAnswer>(answer.clone(), false);
        answer["continuation"] = Value::Null;
        accepts::<ContextQueryAnswer>(answer.clone(), true);
        answer.as_object_mut().expect("answer").remove("rows");
        answer["matched_nodes"] = json!(1);
        answer["nodes"] = json!([{
            "id":"00000000000000000000000001","kind":"Collection","title":"Root",
            "revision":"1","tags":[]
        }]);
        answer["edges"] = json!([]);
        answer["vocabulary"] = json!([]);
        accepts::<ContextMapAnswer>(answer.clone(), false);
        answer["nodes"][0]["description"] = Value::Null;
        accepts::<ContextMapAnswer>(answer.clone(), true);
        answer
            .as_object_mut()
            .expect("answer")
            .remove("continuation");
        accepts::<ContextMapAnswer>(answer.clone(), false);
        answer["continuation"] = json!("next");
        answer["nodes"][0]["description"] = json!("Example");
        accepts::<ContextMapAnswer>(answer.clone(), true);
        answer["execution_id"] = json!("test-exec");
        accepts::<ContextMapAnswer>(answer, false);
        accepts::<ContextCheckAnswer>(json!({"allowed":true}), true);
        accepts::<ContextCheckAnswer>(json!({"allowed":true,"extra":42}), false);
    }
}
