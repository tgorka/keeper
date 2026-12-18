//! E01-REQ-14: `syncular/a2ui.vectors.json` is well formed. Every group the
//! review named holds an accepted and a refused case; every refusal names a
//! code and an `a2ui_` reason this crate declares, with that reason's code;
//! every step names one of the eight operations; every generated value
//! expands over [`LIMITS`]; and the C4 cases sit at their bound and one past
//! it. The cases themselves run against the store in `keeper-a2ui`.

use std::collections::BTreeSet;

use keeper_a2ui_api::{reason, CATALOG_ID, LIMITS};
use serde_json::{Map, Value};

const VECTORS: &str = include_str!("../../../../syncular/a2ui.vectors.json");

/// The operations of A2UI/AD-9.
const OPERATIONS: &[&str] = &[
    "a2ui.surface_upsert",
    "a2ui.surface_delete",
    "a2ui.state_patch",
    "a2ui.state_get",
    "a2ui.state_snapshot",
    "a2ui.action_poll",
    "a2ui.state_watch",
    "a2ui.action_emit",
];

/// The groups every implementation reproduces.
const GROUPS: &[&str] = &["C3", "C4", "I1", "I4", "A11Y", "INV1", "I2"];

fn vectors() -> Value {
    serde_json::from_str(VECTORS).expect("a2ui.vectors.json is JSON")
}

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
    assert!(key.starts_with("a2ui"), "{key} is no a2ui bound");
    let limit = LIMITS
        .get(key)
        .unwrap_or_else(|| panic!("{key} is not in LIMITS"));
    let plus = bound["plus"].as_i64().expect("a plus");
    let total = i64::try_from(limit).expect("a bound") + plus;
    u64::try_from(total).expect("a non-negative amount")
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
                assert_eq!(map.len(), 1, "$string stands alone");
                let length = usize::try_from(amount(&object(spec)["length"])).expect("a length");
                return Value::String("x".repeat(length));
            }
            if let Some(spec) = map.get("$repeat") {
                assert_eq!(map.len(), 1, "$repeat stands alone");
                let spec = object(spec);
                return Value::Array(
                    (0..amount(&spec["count"]))
                        .map(|i| expand(&spec["item"], Some(i)))
                        .collect(),
                );
            }
            if let Some(parts) = map.get("$concat") {
                assert_eq!(map.len(), 1, "$concat stands alone");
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

/// A step's expected answer: `None` for a success, else its reason.
fn refusal(step: &Map<String, Value>) -> Option<String> {
    let expect = object(&step["expect"]);
    if expect.get("ok") == Some(&Value::Bool(true)) {
        for key in expect.keys() {
            assert!(key == "ok" || key == "output", "expect field {key}");
        }
        return None;
    }
    assert_eq!(expect.len(), 2, "a refusal is {{code, reason}}: {expect:?}");
    let code = expect["code"].as_str().expect("a code");
    let reason = expect["reason"].as_str().expect("a reason");
    assert_eq!(
        reason::code_of(reason),
        Some(code),
        "{reason} is no declared reason refused with {code}"
    );
    Some(reason.to_owned())
}

/// Every step of every case, with its group, case and kind.
fn cases() -> Vec<(String, bool, Map<String, Value>)> {
    let v = vectors();
    let mut out = Vec::new();
    for (group, body) in object(&v["groups"]) {
        for (kind, accept) in [("accept", true), ("refuse", false)] {
            for case in body[kind].as_array().expect("a case list") {
                out.push((group.clone(), accept, object(case).clone()));
            }
        }
    }
    out
}

#[test]
fn every_group_accepts_and_refuses() {
    let v = vectors();
    assert_eq!(v["catalogId"], CATALOG_ID);
    let groups = object(&v["groups"]);
    let names: BTreeSet<&str> = groups.keys().map(String::as_str).collect();
    assert_eq!(names, GROUPS.iter().copied().collect());
    for (group, body) in groups {
        assert!(
            body["about"].as_str().is_some_and(|a| !a.is_empty()),
            "{group}"
        );
        for kind in ["accept", "refuse"] {
            let list = body[kind].as_array().expect("a case list");
            assert!(!list.is_empty(), "{group} has no {kind} case");
        }
    }
}

#[test]
fn every_step_is_well_formed() {
    let mut seen = BTreeSet::new();
    for (group, accept, case) in cases() {
        let name = case["name"].as_str().expect("a name");
        assert!(
            seen.insert((group.clone(), name.to_owned())),
            "{group}: {name} twice"
        );
        let steps = case["steps"].as_array().expect("steps");
        assert!(!steps.is_empty(), "{group}: {name}");
        let mut created = false;
        let mut refused = Vec::new();
        for step in steps {
            let step = object(step);
            for key in step.keys() {
                assert!(
                    ["operation", "caller", "input", "expect", "times"].contains(&key.as_str()),
                    "{group}: {name}: step field {key}"
                );
            }
            let operation = step["operation"].as_str().expect("an operation");
            assert!(
                OPERATIONS.contains(&operation),
                "{group}: {name}: {operation}"
            );
            let caller = step["caller"].as_str().expect("a caller");
            assert!(
                ["local", "wire"].contains(&caller),
                "{group}: {name}: {caller}"
            );
            let times = step.get("times").map_or(1, amount);
            assert!(times >= 1, "{group}: {name}");
            for i in 0..times {
                let input = expand(&step["input"], step.get("times").map(|_| i));
                assert!(input.is_object(), "{group}: {name}: the input is an object");
                let text = input.to_string();
                assert!(!text.contains("\"$string\"") && !text.contains("\"$repeat\""));
                if text.contains("\"$token\"") {
                    assert!(created, "{group}: {name}: $token before a create");
                }
            }
            let refused_here = refusal(step);
            if operation == "a2ui.surface_upsert" && refused_here.is_none() {
                created = true;
            }
            refused.extend(refused_here);
        }
        if accept {
            assert!(
                refused.is_empty(),
                "{group}: {name} accepts, yet refuses {refused:?}"
            );
        } else {
            assert!(!refused.is_empty(), "{group}: {name} refuses nothing");
        }
    }
}

/// Every execution of a case's steps: the operation, the expanded input and
/// whether the step expects a refusal.
fn executions(case: &Value) -> Vec<(String, Value, bool)> {
    let mut out = Vec::new();
    for step in case["steps"].as_array().expect("steps") {
        let step = object(step);
        let refused = refusal(step).is_some();
        let times = step.get("times").map_or(1, amount);
        for i in 0..times {
            let input = expand(&step["input"], step.get("times").map(|_| i));
            let operation = step["operation"].as_str().expect("an operation").to_owned();
            out.push((operation, input, refused));
        }
    }
    out
}

fn longest_string(value: &Value) -> usize {
    match value {
        Value::String(text) => text.len(),
        Value::Array(items) => items.iter().map(longest_string).max().unwrap_or(0),
        Value::Object(map) => map.values().map(longest_string).max().unwrap_or(0),
        _ => 0,
    }
}

fn last<'a>(runs: &'a [(String, Value, bool)], operation: &str) -> &'a Value {
    runs.iter()
        .rev()
        .find(|(op, _, _)| op == operation)
        .map(|(_, input, _)| input)
        .unwrap_or_else(|| panic!("no {operation}"))
}

fn length(value: &Value) -> u64 {
    u64::try_from(value.as_array().expect("a list").len()).expect("a length")
}

/// What a C4 case puts against the bound `key`.
fn measure(key: &str, case: &Value) -> u64 {
    let runs = executions(case);
    let as_u64 = |n: usize| u64::try_from(n).expect("a size");
    match key {
        "a2uiMaxComponents" => length(&last(&runs, "a2ui.surface_upsert")["components"]),
        "a2uiStringMaxBytes" => as_u64(
            runs.iter()
                .map(|(_, input, _)| longest_string(input))
                .max()
                .unwrap_or(0),
        ),
        "a2uiBatchMaxMessages" => length(&last(&runs, "a2ui.state_patch")["patches"]),
        "a2uiBatchMaxBytes" => {
            let input = last(&runs, "a2ui.state_patch");
            assert!(as_u64(longest_string(input)) <= LIMITS.string_max_bytes);
            as_u64(serde_json::to_string(input).expect("json").len())
        }
        "a2uiTemplateMaxItems" => length(&last(&runs, "a2ui.surface_upsert")["state"]["rows"]),
        "a2uiMaxSurfaces" => as_u64(
            runs.iter()
                .filter(|(op, _, _)| op == "a2ui.surface_upsert")
                .count(),
        ),
        other => panic!("no measure for {other}"),
    }
}

/// The `/state` bytes after each patch of a case, every patch within the
/// batch and string bounds, with whether that patch expects a refusal.
fn state_growth(case: &Value) -> Vec<(u64, bool)> {
    let mut state = Map::new();
    let mut out = Vec::new();
    for (op, input, refused) in executions(case) {
        if op != "a2ui.state_patch" {
            continue;
        }
        let bytes = serde_json::to_string(&input).expect("json").len();
        assert!(u64::try_from(bytes).expect("bytes") <= LIMITS.batch_max_bytes);
        assert!(u64::try_from(longest_string(&input)).expect("len") <= LIMITS.string_max_bytes);
        for patch in input["patches"].as_array().expect("patches") {
            let path = patch["path"].as_str().expect("a path");
            let key = path.strip_prefix("/state/").expect("a path under /state");
            assert!(!key.contains('/'), "one level under /state: {path}");
            state.insert(key.to_owned(), patch["value"].clone());
        }
        let size = serde_json::to_string(&state).expect("json").len();
        out.push((u64::try_from(size).expect("size"), refused));
    }
    out
}

/// The C4 cases sit at their bound and one past it, measured on the
/// expanded values; the state cases end under `a2uiStateMaxBytes` and pass
/// it with their one refused patch.
#[test]
fn the_bounds_cases_sit_at_their_bounds() {
    let v = vectors();
    let c4 = &v["groups"]["C4"];
    let find = |kind: &str, key: &str| -> Value {
        c4[kind]
            .as_array()
            .expect("cases")
            .iter()
            .find(|case| case["name"].as_str().is_some_and(|n| n.contains(key)))
            .cloned()
            .unwrap_or_else(|| panic!("no {kind} case for {key}"))
    };
    for key in [
        "a2uiMaxComponents",
        "a2uiStringMaxBytes",
        "a2uiBatchMaxMessages",
        "a2uiBatchMaxBytes",
        "a2uiTemplateMaxItems",
        "a2uiMaxSurfaces",
    ] {
        let limit = LIMITS.get(key).expect("a bound");
        assert_eq!(measure(key, &find("accept", key)), limit, "{key} accept");
        assert_eq!(
            measure(key, &find("refuse", key)),
            limit + 1,
            "{key} refuse"
        );
    }

    let bound = LIMITS.state_max_bytes;
    let accept = state_growth(&find("accept", "a2uiStateMaxBytes"));
    assert!(accept.len() > 1, "the state grows through several patches");
    assert!(accept
        .iter()
        .all(|(size, refused)| *size <= bound && !refused));
    let refuse = state_growth(&find("refuse", "a2uiStateMaxBytes"));
    let ((past, refused), before) = refuse.split_last().expect("patches");
    assert!(*refused && *past > bound, "the last patch passes the bound");
    assert!(before
        .iter()
        .all(|(size, refused)| *size <= bound && !refused));

    let mut reasons = BTreeSet::new();
    for case in c4["refuse"].as_array().expect("cases") {
        for step in case["steps"].as_array().expect("steps") {
            reasons.extend(refusal(object(step)));
        }
    }
    for expected in [
        reason::COMPONENTS,
        reason::STRING_LENGTH,
        reason::BATCH_MESSAGES,
        reason::BATCH_BYTES,
        reason::TEMPLATE_ITEMS,
        reason::SURFACE_LIMIT,
        reason::STATE_BYTES,
    ] {
        assert!(
            reasons.contains(expected),
            "C4 refuses nothing with {expected}"
        );
    }
}

/// The cases name only reasons the crate declares, and the review's checks
/// each have a refusal.
#[test]
fn the_reviews_refusals_are_covered() {
    let mut reasons = BTreeSet::new();
    for (_, _, case) in cases() {
        for step in case["steps"].as_array().expect("steps") {
            reasons.extend(refusal(object(step)));
        }
    }
    for expected in [
        reason::UNKNOWN_SURFACE,
        reason::SURFACE_ID,
        reason::COMPONENT_ID,
        reason::FORBIDDEN_SEGMENT,
        reason::OUTSIDE_STATE,
        reason::NOT_IN_CATALOG,
        reason::INPUT_UNDER_STATE,
        reason::SEND_DATA_MODEL,
        reason::ACCESSIBILITY_LABEL,
    ] {
        assert!(
            reasons.contains(expected),
            "no case refuses with {expected}"
        );
    }
}

/// Under the catalogue, the steps' operations are the catalogue's own.
#[cfg(feature = "catalogue")]
#[test]
fn the_operations_are_the_catalogues() {
    let ids: Vec<&str> = keeper_a2ui_api::catalogue::OPERATIONS
        .iter()
        .map(|spec| spec.id)
        .collect();
    assert_eq!(ids, OPERATIONS);
}
