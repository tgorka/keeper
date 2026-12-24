//! `files.vectors.json`'s `agent_writes` section (story 120.2): the
//! qualified approval, the three reads' params and answers, the outcome the
//! server marks, an approval row's release columns and the label's drive
//! part, each accepted or refused as the README says.

use std::sync::LazyLock;

use keeper_files_api::agent_write::{
    self, ApprovalOutcome, ApprovalWriter, Authority, Consumption, QualifiedApproval, ReleasesPage,
    SessionSources,
};
use keeper_files_api::refusal::{Code, Refusal};
use serde::de::DeserializeOwned;
use serde_json::Value;

const CORPUS: &str = include_str!("../../../../../syncular/files.vectors.json");

static PARSED: LazyLock<Value> =
    LazyLock::new(|| serde_json::from_str(CORPUS).expect("valid files.vectors.json"));

fn section(name: &str) -> &'static [Value] {
    PARSED
        .get("agent_writes")
        .and_then(|s| s.get(name))
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_else(|| panic!("missing agent_writes.{name}"))
}

fn id(v: &Value) -> &str {
    v["id"].as_str().expect("vector id")
}

fn valid(v: &Value) -> bool {
    v["valid"].as_bool().unwrap_or(false)
}

/// A params vector: `valid` parses, otherwise refused with `code`.
fn params_section<T>(name: &str, parse: impl Fn(&Value) -> Result<T, Refusal>) {
    let vectors = section(name);
    assert!(!vectors.is_empty(), "{name} is empty");
    for v in vectors {
        let result = parse(&v["params"]);
        if valid(v) {
            assert!(result.is_ok(), "{}: refused {:?}", id(v), result.err());
        } else {
            let code: Code = serde_json::from_value(v["code"].clone()).expect("code");
            match result {
                Ok(_) => panic!("{}: accepted, expected {code:?}", id(v)),
                Err(refusal) => assert_eq!(refusal.code, code, "{}", id(v)),
            }
        }
    }
}

/// A shape vector: `valid` reads as `T` and writes back the same JSON.
fn shape_section<T: DeserializeOwned + serde::Serialize>(name: &str, field: &str) {
    for v in section(name) {
        let parsed = serde_json::from_value::<T>(v[field].clone());
        if valid(v) {
            let parsed = parsed.unwrap_or_else(|e| panic!("{}: {e}", id(v)));
            assert_eq!(
                serde_json::to_value(&parsed).expect("serialize"),
                v[field],
                "{} round trip",
                id(v)
            );
        } else {
            assert!(parsed.is_err(), "{}: read an invalid shape", id(v));
        }
    }
}

#[test]
fn qualified_approvals() {
    for v in section("qualified_approvals") {
        let text = v["text"].as_str().expect("text");
        let parsed = QualifiedApproval::parse(text);
        if valid(v) {
            let parsed = parsed.unwrap_or_else(|| panic!("{}: refused", id(v)));
            assert_eq!(
                parsed.origin,
                v["origin"].as_str().expect("origin"),
                "{}",
                id(v)
            );
            assert_eq!(
                parsed.approval,
                v["approval"].as_str().expect("approval"),
                "{}",
                id(v)
            );
            assert_eq!(parsed.to_string(), text, "{}", id(v));
        } else {
            assert!(parsed.is_none(), "{}: accepted", id(v));
        }
    }
}

#[test]
fn consumption() {
    params_section("consumption_params", agent_write::parse_consumption);
    shape_section::<Consumption>("consumption_answers", "answer");
}

#[test]
fn authority() {
    params_section("authority_params", agent_write::parse_authority);
    shape_section::<Authority>("authority_answers", "answer");
}

#[test]
fn releases() {
    params_section("releases_params", agent_write::parse_releases);
    shape_section::<ReleasesPage>("releases_pages", "page");
}

#[test]
fn approval_outcomes() {
    shape_section::<ApprovalOutcome>("approval_outcomes", "outcome");
    for v in section("approval_outcomes").iter().filter(|v| valid(v)) {
        let outcome: ApprovalOutcome =
            serde_json::from_value(v["outcome"].clone()).expect("outcome");
        assert_eq!(
            outcome.state(),
            v["state"].as_str().expect("state"),
            "{}",
            id(v)
        );
    }
}

#[test]
fn release_columns() {
    for v in section("release_columns") {
        let kind = v["kind"].as_str();
        let sources: Option<Vec<String>> =
            serde_json::from_value(v["release_sources"].clone()).expect("sources");
        assert_eq!(
            agent_write::release_columns_valid(kind, sources.as_deref()),
            valid(v),
            "{}",
            id(v)
        );
    }
}

#[test]
fn session_sources() {
    shape_section::<SessionSources>("session_sources", "answer");
}

#[test]
fn approval_transitions() {
    let vectors = section("approval_transitions");
    assert!(!vectors.is_empty(), "approval_transitions is empty");
    for v in vectors {
        let writer: ApprovalWriter = serde_json::from_value(v["writer"].clone()).expect("writer");
        let record: Consumption = serde_json::from_value(v["record"].clone()).expect("record");
        assert_eq!(
            agent_write::drive_write_transition(
                writer,
                v["from"].as_str().expect("from"),
                v["to"].as_str().expect("to"),
                &record,
            ),
            v["allowed"].as_bool().expect("allowed"),
            "{}",
            id(v)
        );
    }
}
