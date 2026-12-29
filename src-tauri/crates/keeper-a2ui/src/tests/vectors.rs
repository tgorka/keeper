//! E01-REQ-41: every case of `syncular/a2ui.vectors.json` against a fresh
//! store over a real `a2ui.db`, with zero mismatches: codes, reasons, the
//! `output` fields an accepted step names, and `$token`. The format and its
//! expansion are `keeper-a2ui-api`'s `tests/vectors.rs`, reproduced here
//! (an integration test cannot reach the store's crate-private mutators).

use keeper_a2ui_api::op::{
    ActionEmitInput, ActionPollInput, KeptListInput, KeptRemoveInput, SaveAskClearInput,
    SaveAskInput, StateCheckInput, StateGetInput, StateKeepInput, StatePatchInput, StateWatchInput,
    SurfaceInput, SurfaceRestoreInput, SurfaceUpsertInput, TypedGetInput, TypedKeepInput,
};
use keeper_a2ui_api::LIMITS;
use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::{Map, Value};

use super::{open, ManualClock, T0};
use crate::{A2uiError, Caller, Store};

const VECTORS: &str = include_str!("../../../../../syncular/a2ui.vectors.json");

/// The placeholder of the owner token the case's create answered.
const TOKEN: &str = "$token";

fn object(value: &Value) -> &Map<String, Value> {
    value.as_object().expect("an object")
}

/// A count or a length: a number, or `{"limit", "plus"}` over [`LIMITS`].
fn amount(value: &Value) -> u64 {
    if let Some(n) = value.as_u64() {
        return n;
    }
    let bound = object(value);
    let key = bound["limit"].as_str().expect("a limit key");
    let limit = LIMITS.get(key).expect("an a2ui bound");
    let plus = bound["plus"].as_i64().expect("a plus");
    u64::try_from(i64::try_from(limit).expect("a bound") + plus).expect("non-negative")
}

/// `value` with its generators expanded and `{i}` replaced by `index`.
fn expand(value: &Value, index: Option<u64>) -> Value {
    match value {
        Value::String(text) => Value::String(match index {
            Some(i) => text.replace("{i}", &i.to_string()),
            None => text.clone(),
        }),
        Value::Array(items) => Value::Array(items.iter().map(|v| expand(v, index)).collect()),
        Value::Object(map) => {
            if let Some(spec) = map.get("$string") {
                let length = usize::try_from(amount(&object(spec)["length"])).expect("a length");
                return Value::String("x".repeat(length));
            }
            if let Some(spec) = map.get("$repeat") {
                let spec = object(spec);
                return Value::Array(
                    (0..amount(&spec["count"]))
                        .map(|i| expand(&spec["item"], Some(i)))
                        .collect(),
                );
            }
            if let Some(parts) = map.get("$concat") {
                let mut joined = Vec::new();
                for part in parts.as_array().expect("$concat takes a list") {
                    match expand(part, index) {
                        Value::Array(items) => joined.extend(items),
                        other => panic!("$concat joins lists, not {other}"),
                    }
                }
                return Value::Array(joined);
            }
            Value::Object(
                map.iter()
                    .map(|(key, v)| (key.clone(), expand(v, index)))
                    .collect(),
            )
        }
        other => other.clone(),
    }
}

/// `value` with every `"$token"` string replaced by `token`.
fn with_token(value: Value, token: Option<&str>) -> Value {
    match value {
        Value::String(text) if text == TOKEN => {
            Value::String(token.expect("$token after a create").to_owned())
        }
        Value::Array(items) => Value::Array(
            items
                .into_iter()
                .map(|item| with_token(item, token))
                .collect(),
        ),
        Value::Object(map) => Value::Object(
            map.into_iter()
                .map(|(key, v)| (key, with_token(v, token)))
                .collect(),
        ),
        other => other,
    }
}

fn typed<T: DeserializeOwned>(input: Value) -> T {
    serde_json::from_value(input).expect("a vector's input is the operation's input")
}

fn answer<T: Serialize>(outcome: Result<T, A2uiError>) -> Result<Value, A2uiError> {
    outcome.map(|out| serde_json::to_value(out).expect("an answer serializes"))
}

/// One step through the store, as the runtime would dispatch it.
fn call(store: &Store, operation: &str, caller: Caller, input: Value) -> Result<Value, A2uiError> {
    match operation {
        "a2ui.surface_upsert" => {
            answer(store.surface_upsert(caller, typed::<SurfaceUpsertInput>(input)))
        }
        "a2ui.surface_delete" => answer(store.surface_delete(caller, typed::<SurfaceInput>(input))),
        "a2ui.state_patch" => answer(store.state_patch(caller, typed::<StatePatchInput>(input))),
        "a2ui.state_get" => answer(store.state_get(caller, typed::<StateGetInput>(input))),
        "a2ui.state_snapshot" => answer(store.state_snapshot(caller, typed::<SurfaceInput>(input))),
        "a2ui.action_poll" => answer(store.action_poll(caller, typed::<ActionPollInput>(input))),
        "a2ui.action_emit" => answer(store.action_emit(typed::<ActionEmitInput>(input))),
        "a2ui.state_export" => {
            answer(store.state_export(caller, typed::<SurfaceInput>(input).into()))
        }
        "a2ui.state_check" => answer(store.state_check(&typed::<StateCheckInput>(input))),
        "a2ui.surface_restore" => {
            answer(store.surface_restore(&typed::<SurfaceRestoreInput>(input)))
        }
        "a2ui.state_keep" => answer(store.state_keep(&typed::<StateKeepInput>(input))),
        "a2ui.kept_list" => answer(store.kept_list(&typed::<KeptListInput>(input))),
        "a2ui.kept_remove" => answer(store.kept_remove(&typed::<KeptRemoveInput>(input))),
        "a2ui.typed_keep" => answer(store.typed_keep(typed::<TypedKeepInput>(input))),
        "a2ui.typed_get" => answer(store.typed_get(typed::<TypedGetInput>(input))),
        "a2ui.save_ask" => answer(store.save_ask(caller, typed::<SaveAskInput>(input))),
        "a2ui.save_ask_clear" => answer(store.save_ask_clear(typed::<SaveAskClearInput>(input))),
        "a2ui.state_watch" => store
            .watch(caller, typed::<StateWatchInput>(input))
            .map(|_| Value::Null),
        other => panic!("no operation {other}"),
    }
}

/// Run one case on a fresh store; every mismatch, described.
fn run_case(group: &str, case: &Map<String, Value>) -> Vec<String> {
    let name = case["name"].as_str().expect("a name");
    let dir = tempfile::tempdir().expect("a temp dir");
    let store = open(dir.path(), &ManualClock::at(T0));
    let mut token: Option<String> = None;
    let mut mismatches = Vec::new();
    for (index, step) in case["steps"].as_array().expect("steps").iter().enumerate() {
        let step = object(step);
        let operation = step["operation"].as_str().expect("an operation");
        let caller = match step["caller"].as_str().expect("a caller") {
            "local" => Caller::Person,
            "wire" => Caller::Agent,
            other => panic!("no caller {other}"),
        };
        let expect = object(&step["expect"]);
        let times = step.get("times").map_or(1, amount);
        for i in 0..times {
            let input = expand(&step["input"], step.get("times").map(|_| i));
            let input = with_token(input, token.as_deref());
            let at = format!("{group}: {name}: step {index} ({operation}) #{i}");
            match (call(&store, operation, caller, input), expect.get("ok")) {
                (Ok(out), Some(Value::Bool(true))) => {
                    if let Some(Value::Object(fields)) = expect.get("output") {
                        for (key, want) in fields {
                            if out.get(key) != Some(want) {
                                mismatches.push(format!(
                                    "{at}: output {key} is {:?}, not {want}",
                                    out.get(key)
                                ));
                            }
                        }
                    }
                    if let Some(Value::String(answered)) = out.get("owner_token") {
                        token = Some(answered.clone());
                    }
                }
                (Ok(out), _) => mismatches.push(format!(
                    "{at}: answered {out}, expected {:?}",
                    step["expect"]
                )),
                (Err(error), Some(Value::Bool(true))) => mismatches.push(format!(
                    "{at}: refused {} {:?} ({}), expected ok",
                    error.code().as_str(),
                    error.reason(),
                    error.message()
                )),
                (Err(error), _) => {
                    let code = expect["code"].as_str().expect("a code");
                    let reason = expect["reason"].as_str().expect("a reason");
                    if error.code().as_str() != code || error.reason() != Some(reason) {
                        mismatches.push(format!(
                            "{at}: refused {} {:?} ({}), expected {code} {reason}",
                            error.code().as_str(),
                            error.reason(),
                            error.message()
                        ));
                    }
                }
            }
        }
    }
    mismatches
}

#[test]
fn every_vector_case_holds_against_the_store() {
    let vectors: Value = serde_json::from_str(VECTORS).expect("vectors JSON");
    let mut cases = 0;
    let mut mismatches = Vec::new();
    for (group, body) in object(&vectors["groups"]) {
        for kind in ["accept", "refuse"] {
            for case in body[kind].as_array().expect("a case list") {
                cases += 1;
                mismatches.extend(run_case(group, object(case)));
            }
        }
    }
    assert!(cases > 40, "only {cases} cases");
    assert!(
        mismatches.is_empty(),
        "{} mismatches:\n{}",
        mismatches.len(),
        mismatches.join("\n")
    );
}
