//! `syncular/files-facts.vectors.json` reproduced through
//! `keeper_files_api::facts` (story 122.6), and the data file's own checks.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::LazyLock;

use keeper_files_api::drive_file;
use keeper_files_api::facts::{
    self, Attempt, Catalogue, Code, FactsRow, FactsState, FactsUpsert, Status,
};
use keeper_files_api::ids;
use keeper_files_api::names::FileMode;
use keeper_files_api::rows::{Entry, Kind, Lifecycle};
use keeper_files_api::rules::Manifest;
use serde::Deserialize;
use serde_json::{json, Value};

const VECTORS: &str = include_str!("../../../../../syncular/files-facts.vectors.json");
const OVERLAY: &str = include_str!("../../../../../syncular/files-facts.test-overlay.json");

static CORPUS: LazyLock<Value> =
    LazyLock::new(|| expand(&serde_json::from_str(VECTORS).expect("valid vectors")));

/// The vectors' expansions: `$repeat`, `$concat`, `$list`.
fn expand(value: &Value) -> Value {
    match value {
        Value::Object(map) if map.contains_key("$repeat") => {
            let unit = map["$repeat"].as_str().expect("$repeat text");
            let count = map["count"].as_u64().expect("count");
            Value::String(unit.repeat(usize::try_from(count).expect("count fits")))
        }
        Value::Object(map) if map.contains_key("$concat") => Value::String(
            map["$concat"]
                .as_array()
                .expect("$concat parts")
                .iter()
                .map(|part| expand(part).as_str().expect("text part").to_owned())
                .collect(),
        ),
        Value::Object(map) if map.contains_key("$list") => {
            let prefix = map["$list"].as_str().expect("$list prefix");
            let count = map["count"].as_u64().expect("count");
            Value::Array((0..count).map(|n| json!(format!("{prefix}{n}"))).collect())
        }
        Value::Object(map) => {
            Value::Object(map.iter().map(|(k, v)| (k.clone(), expand(v))).collect())
        }
        Value::Array(items) => Value::Array(items.iter().map(expand).collect()),
        other => other.clone(),
    }
}

fn section(name: &str) -> &'static [Value] {
    CORPUS[name]
        .as_array()
        .unwrap_or_else(|| panic!("missing section {name}"))
}

fn contract() -> &'static Catalogue {
    Catalogue::contract().expect("the shipped data file reads")
}

fn catalogue_for(item: &Value) -> Catalogue {
    match item.get("overlay") {
        None | Some(Value::Null) => contract().clone(),
        Some(Value::String(name)) if name == "test" => {
            contract().with_overlay(OVERLAY).expect("test overlay")
        }
        Some(inline) => contract()
            .with_overlay(&inline.to_string())
            .expect("inline overlay"),
    }
}

fn id_of(item: &Value) -> &str {
    item["id"].as_str().expect("vector id")
}

#[test]
fn the_shipped_data_file_reads_and_holds_the_first_key_set() {
    let catalogue = contract();
    assert_eq!(catalogue.descriptor, facts::DESCRIPTOR);
    let keys = |name: &str| -> Vec<&str> {
        catalogue
            .current(name)
            .expect("extractor")
            .keys
            .keys()
            .map(String::as_str)
            .collect()
    };
    assert_eq!(
        keys("image"),
        [
            "camera_make",
            "camera_model",
            "captured_at",
            "height",
            "orientation",
            "width"
        ]
    );
    assert_eq!(
        keys("audio"),
        [
            "channels",
            "codec",
            "container",
            "duration_ms",
            "sample_rate_hz"
        ]
    );
    assert_eq!(
        keys("video"),
        [
            "audio_codec",
            "captured_at",
            "container",
            "duration_ms",
            "height",
            "video_codec",
            "width"
        ]
    );
    assert_eq!(
        keys("pdf"),
        [
            "author",
            "created_at",
            "encrypted",
            "page_count",
            "pdf_version",
            "title"
        ]
    );
    assert_eq!(catalogue.bounds.text_max_bytes, 256);
    assert_eq!(catalogue.bounds.facts_max_bytes, 4096);
    assert_eq!(catalogue.bounds.rows_per_call, 100);
    assert_eq!(catalogue.budgets["video"], 16 * 1024 * 1024);
    // No key anywhere holds a place (DW-E122-9, 122.6-AC10).
    for extractor in &catalogue.extractors {
        for key in extractor.keys.keys() {
            for word in ["gps", "lat", "lon", "location", "place", "altitude"] {
                assert!(!key.contains(word), "{}: key {key}", extractor.name);
            }
        }
    }
}

#[test]
fn selecting() {
    for item in section("selecting") {
        let catalogue = catalogue_for(item);
        let got: Vec<Value> = catalogue
            .selecting(item["media_type"].as_str().expect("media_type"))
            .into_iter()
            .map(|extractor| json!([extractor.name, extractor.version]))
            .collect();
        assert_eq!(Value::Array(got), item["extractors"], "{}", id_of(item));
    }
}

#[test]
fn overlays() {
    for item in section("overlays") {
        let result = contract().with_overlay(&match &item["overlay"] {
            Value::String(name) if name == "test" => OVERLAY.to_owned(),
            inline => inline.to_string(),
        });
        let word = result.as_ref().err().map(|error| match error {
            facts::CatalogueError::Duplicate { .. } => "duplicate",
            facts::CatalogueError::Marker(_) => "marker",
            facts::CatalogueError::Budget(_) => "budget",
            other => panic!("{}: unexpected {other}", id_of(item)),
        });
        assert_eq!(
            word.map(Value::from).unwrap_or(Value::Null),
            item["refused"],
            "{}",
            id_of(item)
        );
        // An overlay never edits the shipped entries (J-4).
        if let Ok(with) = result {
            for extractor in &contract().extractors {
                assert_eq!(
                    with.extractor(&extractor.name, extractor.version),
                    Some(extractor)
                );
            }
        }
    }
}

#[test]
fn facts_values() {
    for item in section("facts") {
        let catalogue = catalogue_for(item);
        let got = catalogue.read_facts(
            item["extractor"].as_str().expect("extractor"),
            u32::try_from(item["version"].as_u64().expect("version")).expect("version fits"),
            &item["facts"],
        );
        match (&got, &item["refused"]) {
            (Ok(_), Value::Null) => {}
            (Err(fault), Value::String(word)) => {
                assert_eq!(fault.word(), word, "{}", id_of(item));
                if let Some(key) = item.get("key") {
                    assert!(fault.to_string().contains(key.as_str().expect("key")));
                }
            }
            _ => panic!("{}: got {got:?}, wanted {}", id_of(item), item["refused"]),
        }
    }
}

#[test]
fn text_values() {
    for item in section("text_values") {
        let max = usize::try_from(item["max"].as_u64().expect("max")).expect("max fits");
        let value = facts::text_value(item["text"].as_str().expect("text"), max);
        assert_eq!(
            serde_json::to_value(&value).expect("value"),
            item["value"],
            "{}",
            id_of(item)
        );
        // A cut value is read back as a valid `text` fact.
        let read = contract().read_facts("pdf", 1, &json!({ "title": value }));
        assert!(read.is_ok(), "{}: {read:?}", id_of(item));
    }
}

#[test]
fn untrusted_paths() {
    for item in section("untrusted") {
        let configured: Vec<String> = Vec::<String>::deserialize(&item["configured"]).expect("c");
        let globs = drive_file::untrusted_globs(&configured);
        assert_eq!(
            Value::Bool(drive_file::is_untrusted(
                &globs,
                item["path"].as_str().expect("path")
            )),
            item["untrusted"],
            "{}",
            id_of(item)
        );
    }
}

/// keeper-ported's probe table, every `(pattern, path)` the drive's tools'
/// `_match` answered, read as a file (no crate edge to `keeper-ported`): the
/// copied matcher behind `is_untrusted` gives the drive's answer on each row,
/// so neither copy drifts from the table unnoticed.
#[test]
fn untrusted_matches_the_drives_probe_table() {
    const MATCH: &str = include_str!("../../../keeper-ported/tests/fixtures/okf/match.jsonl");
    let mut checked = 0;
    for line in MATCH.lines().filter(|line| !line.trim().is_empty()) {
        let row: Value = serde_json::from_str(line).expect("match.jsonl row");
        let pattern = row["pattern"].as_str().expect("pattern");
        let path = row["path"].as_str().expect("path");
        assert_eq!(
            drive_file::is_untrusted(&[pattern.to_owned()], path),
            row["match"].as_bool().expect("match"),
            "{pattern:?} on {path:?}"
        );
        checked += 1;
    }
    assert!(checked > 4000, "{checked}");
}

#[test]
fn listing() {
    for item in section("listing") {
        let catalogue = catalogue_for(item);
        let rows = item["rows"].as_array().expect("rows").iter().map(|row| {
            (
                row[0].as_str().expect("extractor").to_owned(),
                u32::try_from(row[1].as_u64().expect("version")).expect("fits"),
                Status::deserialize(&row[2]).expect("status"),
                Some(row[3].clone()).filter(|facts| !facts.is_null()),
            )
        });
        let sets: Vec<Value> = facts::readable(&catalogue, rows)
            .into_iter()
            .map(|set| json!([set.extractor, set.version]))
            .collect();
        assert_eq!(Value::Array(sets), item["sets"], "{}", id_of(item));
    }
}

fn entry(domain: &str, spec: &Value) -> Entry {
    let id = spec["id"].as_str().expect("entry id").to_owned();
    Entry {
        domain: domain.to_owned(),
        drive_key: format!("{domain}/notes"),
        parent_id: "01J000000000000000000000R0".to_owned(),
        name: format!("{id}.bin"),
        name_fold: format!("{}.bin", id.to_lowercase()),
        kind: Kind::File,
        content_id: spec["content_id"].as_str().map(str::to_owned),
        size: Some(1),
        media_type: Some("application/octet-stream".to_owned()),
        mtime_ms: None,
        mode: FileMode::Normal,
        revision: "1".to_owned(),
        lifecycle: Lifecycle::deserialize(&spec["lifecycle"]).expect("lifecycle"),
        created_event_id: "01J000000000000000000000V1".to_owned(),
        updated_event_id: "01J000000000000000000000V1".to_owned(),
        updated_seq: "1".to_owned(),
        id,
    }
}

fn stored(domain: &str, spec: &Value) -> FactsRow {
    let upsert = FactsUpsert::deserialize(spec).expect("stored row");
    let marker = upsert.extractor == facts::MARKER;
    FactsRow {
        id: ids::facts_id(
            &upsert.content_id,
            &upsert.extractor,
            &upsert.extractor_version.to_string(),
        ),
        domain: domain.to_owned(),
        facts_key: if marker {
            facts::marker_key(domain)
        } else {
            facts::facts_key(domain)
        },
        content_id: upsert.content_id,
        extractor: upsert.extractor,
        extractor_version: upsert.extractor_version,
        media_type: upsert.media_type,
        status: upsert.status,
        reason: upsert.reason,
        facts: upsert.facts,
        bytes_read: upsert.bytes_read,
        extracted_at_ms: 1,
        job_id: "01J000000000000000000000J0".to_owned(),
    }
}

fn subset(expected: &Value, actual: &Value) -> bool {
    match (expected, actual) {
        (Value::Object(exp), Value::Object(act)) => exp
            .iter()
            .all(|(key, val)| act.get(key).is_some_and(|got| subset(val, got))),
        _ => expected == actual,
    }
}

#[test]
fn commands() {
    let base = &CORPUS["command_state"];
    let domain = base["domain"].as_str().expect("domain");
    let manifest = Manifest {
        domain: domain.to_owned(),
        entries: base["entries"]
            .as_array()
            .expect("entries")
            .iter()
            .map(|spec| {
                let entry = entry(domain, spec);
                (entry.id.clone(), entry)
            })
            .collect(),
        ..Manifest::default()
    };
    let labelled: BTreeSet<String> =
        BTreeSet::deserialize(&base["labelled"]).expect("labelled entries");
    let now_ms = base["now_ms"].as_i64().expect("now");
    let mut seen: BTreeSet<String> = BTreeSet::new();

    for item in section("commands") {
        let catalogue = catalogue_for(item);
        let rows: BTreeMap<String, FactsRow> = item
            .get("rows")
            .and_then(Value::as_array)
            .map(|rows| {
                rows.iter()
                    .map(|spec| {
                        let row = stored(domain, spec);
                        (row.id.clone(), row)
                    })
                    .collect()
            })
            .unwrap_or_default();
        let current_spec = item.get("current").unwrap_or(&base["current"]);
        let current = (!current_spec.is_null()).then(|| Attempt {
            job_id: current_spec["job_id"].as_str().expect("job").to_owned(),
            attempt_id: current_spec["attempt_id"]
                .as_str()
                .expect("attempt")
                .to_owned(),
        });
        let params = json!({
            "version": item.get("version").cloned().unwrap_or(json!(1)),
            "request_id": "01J000000000000000000000R1",
            "context_id": item.get("context_id").cloned().unwrap_or(Value::Null),
            "payload": {
                "job_id": base["current"]["job_id"],
                "attempt_id": item.get("attempt_id").unwrap_or(&base["current"]["attempt_id"]),
                "upserts": item["upserts"],
                "deletes": item["deletes"],
            },
        });
        let state = FactsState {
            manifest: &manifest,
            labelled: &labelled,
            rows: &rows,
        };
        let got = facts::record(&catalogue, &state, current.as_ref(), &params, now_ms);
        let id = id_of(item);
        match (&got, item.get("refused")) {
            (Ok(recorded), None) => {
                let writes = serde_json::to_value(&recorded.writes).expect("writes");
                let expected = item["writes"].as_array().expect("writes");
                assert_eq!(
                    writes.as_array().map(Vec::len),
                    Some(expected.len()),
                    "{id}: {writes}"
                );
                for (want, got) in expected.iter().zip(writes.as_array().expect("array")) {
                    assert!(subset(want, got), "{id}: wanted {want}, got {got}");
                }
                assert_eq!(json!(recorded.deletes), item["deleted"], "{id}");
            }
            (Err(refusal), Some(code)) => {
                assert_eq!(json!(refusal.code), *code, "{id}: {refusal:?}");
                if let Some(detail) = item.get("detail") {
                    assert!(
                        refusal
                            .detail
                            .as_ref()
                            .is_some_and(|got| subset(detail, got)),
                        "{id}: {refusal:?}"
                    );
                }
                seen.insert(json!(refusal.code).to_string());
            }
            _ => panic!("{id}: got {got:?}"),
        }
    }
    let all: BTreeSet<String> = Code::ALL.iter().map(|c| json!(c).to_string()).collect();
    assert_eq!(seen, all, "every refusal code has a vector");
}

#[test]
fn every_vector_id_is_unique() {
    let mut seen = BTreeSet::new();
    for (_, items) in CORPUS.as_object().expect("object") {
        for item in items.as_array().into_iter().flatten() {
            if let Some(id) = item.get("id").and_then(Value::as_str) {
                assert!(seen.insert(id.to_owned()), "duplicate vector id {id}");
            }
        }
    }
}
