//! Retirement vector tests against `syncular/settings.vectors.json`.

use std::collections::BTreeSet;

use keeper_settings_api::retirement::{
    ack_id, notice, on_acknowledge, on_release, retired_id, DriveOffer, OwnDrive, RetirementRecord,
};
use serde::Deserialize;
use serde_json::{json, Value};

const CORPUS: &str = include_str!("../../../../../syncular/settings.vectors.json");

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct OnReleaseInput {
    existing: Option<RetirementRecord>,
    decision: String,
    device: String,
    device_records: BTreeSet<String>,
    offers: Vec<DriveOffer>,
    own: Vec<OwnDrive>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct NoticeInput {
    record: RetirementRecord,
    device: String,
    own: Vec<OwnDrive>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct OnAcknowledgeInput {
    record: RetirementRecord,
    device: String,
    acknowledged: BTreeSet<String>,
}

fn corpus() -> Value {
    serde_json::from_str(CORPUS).expect("vector JSON")
}

fn retirement_cases(corpus: &Value) -> &[Value] {
    corpus["retirements"].as_array().expect("retirements")
}

#[test]
fn retirement_ids() {
    assert_eq!(retired_id(), "*/drives.retired");
    assert_eq!(ack_id("X"), "X/drives.retired.ack");
}

#[test]
fn retirement_corpus_shape() {
    let c = corpus();
    let cases = retirement_cases(&c);
    assert!(
        cases.len() >= 11,
        "expected at least 11 retirements cases, got {}",
        cases.len()
    );
    for case in cases {
        let name = case["name"].as_str().expect("case name");
        let func = case["fn"].as_str().expect("case fn");
        assert!(
            matches!(func, "on_release" | "notice" | "on_acknowledge"),
            "case {name}: unexpected fn {func}"
        );
    }
}

#[test]
fn retirement_vectors() {
    let c = corpus();
    for case in retirement_cases(&c) {
        let name = case["name"].as_str().expect("case name");
        let func = case["fn"].as_str().expect("case fn");
        let expect = &case["expect"];
        match func {
            "on_release" => {
                let input: OnReleaseInput =
                    serde_json::from_value(case["input"].clone()).expect("on_release input");
                let actual = on_release(
                    input.existing.as_ref(),
                    &input.decision,
                    &input.device,
                    &input.device_records,
                    &input.offers,
                    &input.own,
                );
                let actual = serde_json::to_value(actual).expect("serialize ReleasePlan");
                assert_eq!(&actual, expect, "case {name}");
            }
            "notice" => {
                let input: NoticeInput =
                    serde_json::from_value(case["input"].clone()).expect("notice input");
                let actual = notice(&input.record, &input.device, &input.own);
                let actual = json!({ "entries": actual });
                assert_eq!(&actual, expect, "case {name}");
            }
            "on_acknowledge" => {
                let input: OnAcknowledgeInput =
                    serde_json::from_value(case["input"].clone()).expect("on_acknowledge input");
                let actual = on_acknowledge(&input.record, &input.device, &input.acknowledged);
                let actual = serde_json::to_value(actual).expect("serialize AckPlan");
                assert_eq!(&actual, expect, "case {name}");
            }
            other => panic!("case {name}: unexpected fn {other}"),
        }
    }
}
