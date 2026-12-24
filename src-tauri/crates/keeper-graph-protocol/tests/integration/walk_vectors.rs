//! `walks` in `syncular/knowledge-graph.vectors.json` holds for
//! [`walk::encode_page`] (story 117.5), the encoder keeper-hq's server runs:
//! the exact page bound accepted and one byte over cut, multibyte text and
//! escaping, a non-null cursor's overhead, row and byte bounds at once,
//! unpageable rows, the terminal and no-root pages, and a drain whose pages
//! concatenate to the unpaged rows. `limits.json` names the same bound.
//! `walks.rows` holds one row per kind and withheld variant, each
//! [`walk::parse_row`] admits and re-serialises to itself; `walks.invalid_rows`
//! each break one rule and are refused, alone and inside a page.

use keeper_graph_protocol::walk::{self, canonical_len, decode_page, Page, MAX_PAGE_BYTES};
use serde_json::{Map, Value};

const CORPUS: &str = include_str!("../../../../../syncular/knowledge-graph.vectors.json");
const LIMITS: &str = include_str!("../../../../../syncular/limits.json");

fn section() -> Value {
    let corpus: Value = serde_json::from_str(CORPUS).expect("vector JSON");
    corpus["walks"].clone()
}

/// A vector value with every `{"$repeat": [[unit, times]…]}` expanded.
fn expand(value: &Value) -> Value {
    match value {
        Value::Array(items) => Value::Array(items.iter().map(expand).collect()),
        Value::Object(map) => match map.get("$repeat") {
            Some(Value::Array(parts)) => Value::String(
                parts
                    .iter()
                    .map(|part| {
                        let unit = part[0].as_str().expect("unit");
                        let times = usize::try_from(part[1].as_u64().expect("times")).expect("n");
                        unit.repeat(times)
                    })
                    .collect(),
            ),
            _ => Value::Object(map.iter().map(|(k, v)| (k.clone(), expand(v))).collect()),
        },
        other => other.clone(),
    }
}

fn encode(items: &[Value], limit: usize, no_root: bool) -> Result<Page, walk::Unpageable> {
    let rows: Vec<Value> = items.iter().map(|item| expand(&item["row"])).collect();
    let cursor = |i: usize, key: &str| items[i][key].as_str().expect(key).to_owned();
    walk::encode_page(
        &rows,
        limit,
        no_root,
        |i| cursor(i, "exclusive"),
        |i| cursor(i, "inclusive"),
    )
}

fn usize_of(value: &Value) -> usize {
    usize::try_from(value.as_u64().expect("number")).expect("usize")
}

#[test]
fn every_page_vector_is_what_the_encoder_answers() {
    let v = section();
    let pages = v["pages"].as_array().expect("pages");
    assert!(pages.len() >= 10);
    for vector in pages {
        let name = &vector["name"];
        let items = vector["items"].as_array().expect("items");
        let limit = usize_of(&vector["limit"]);
        let answer = encode(items, limit, vector["no_root"].as_bool().expect("flag"));
        let expect = &vector["expect"];
        if let Some(error) = expect.get("error") {
            assert_eq!(error, "unpageable_row", "{name}");
            assert_eq!(answer, Err(walk::Unpageable), "{name}");
            continue;
        }
        let page = answer.unwrap_or_else(|_| panic!("{name}: unpageable"));
        assert_eq!(page.rows.len(), usize_of(&expect["count"]), "{name}");
        assert_eq!(serde_json::json!(page.after), expect["after"], "{name}");
        let bytes = canonical_len(&page);
        assert_eq!(bytes, usize_of(&expect["bytes"]), "{name}");
        assert!(bytes <= MAX_PAGE_BYTES, "{name}");
        let row: Map<String, Value> = match serde_json::to_value(&page).expect("page") {
            Value::Object(row) => row,
            _ => panic!("{name}: not an object"),
        };
        let limit = u32::try_from(limit).expect("limit");
        assert_eq!(decode_page(limit, vec![row]).as_ref(), Ok(&page), "{name}");
    }
}

#[test]
fn the_exact_bound_is_accepted_and_one_byte_over_is_cut_inclusively() {
    let v = section();
    let pages = v["pages"].as_array().expect("pages");
    let named = |n: &str| {
        pages
            .iter()
            .find(|p| p["name"] == n)
            .unwrap_or_else(|| panic!("{n}"))
    };
    let exact = &named("exact_limit_with_exclusive_cursor")["expect"];
    assert_eq!(usize_of(&exact["bytes"]), MAX_PAGE_BYTES);
    assert!(exact["after"]
        .as_str()
        .is_some_and(|a| a.starts_with("w1.x.")));
    let over = &named("one_byte_over_cuts_to_inclusive")["expect"];
    assert_eq!(usize_of(&over["count"]), 1);
    assert!(over["after"]
        .as_str()
        .is_some_and(|a| a.starts_with("w1.i.")));
    assert_eq!(
        usize_of(&named("terminal_exact_fit")["expect"]["bytes"]),
        MAX_PAGE_BYTES
    );
}

#[test]
fn a_drain_concatenates_to_the_unpaged_rows() {
    let v = section();
    let drain = &v["drain"];
    let items = drain["items"].as_array().expect("items");
    let limit = usize_of(&drain["limit"]);
    let mut at = 0;
    let mut seen = Vec::new();
    let mut pages = Vec::new();
    while at < items.len() {
        let page = encode(&items[at..], limit, false).expect("pageable");
        assert!(!page.rows.is_empty());
        pages.push(serde_json::json!({
            "count": page.rows.len(), "after": page.after, "bytes": canonical_len(&page),
        }));
        seen.extend(page.rows.iter().map(|row| row["node"]["id"].clone()));
        at += page.rows.len();
        assert_eq!(page.after.is_none(), at == items.len());
    }
    assert_eq!(Value::Array(pages), drain["pages"]);
    let unpaged: Vec<Value> = items
        .iter()
        .map(|i| i["row"]["node"]["id"].clone())
        .collect();
    assert_eq!(seen, unpaged);
}

#[test]
fn limits_json_names_the_page_bound() {
    let limits: Value = serde_json::from_str(LIMITS).expect("limits JSON");
    assert_eq!(
        limits["graphWalkPageMaxBytes"].as_u64(),
        Some(u64::try_from(MAX_PAGE_BYTES).expect("bound"))
    );
    assert_eq!(
        section()["default_untrusted"],
        serde_json::json!([
            "00-inbox/**",
            "70-comms/**",
            "recordings/**",
            "inbox/**",
            "messages/chats/**",
            "messages/contacts/**",
            "messages/archive/**"
        ])
    );
}

fn named_rows(key: &str) -> Vec<(String, Map<String, Value>)> {
    let rows = section()[key].as_array().expect(key).clone();
    assert!(!rows.is_empty(), "{key} is empty");
    rows.into_iter()
        .map(|entry| {
            let name = entry["name"].as_str().expect("name").to_owned();
            let Value::Object(row) = expand(&entry["row"]) else {
                panic!("{name}: row is not an object");
            };
            (name, row)
        })
        .collect()
}

#[test]
fn every_row_vector_parses_and_reserialises_to_itself() {
    let rows = named_rows("rows");
    for (name, row) in &rows {
        let parsed = walk::parse_row(row).unwrap_or_else(|e| panic!("{name}: refused {e:?}"));
        assert_eq!(
            serde_json::to_value(&parsed).expect("serialise"),
            Value::Object(row.clone()),
            "{name}"
        );
    }
    // Every row kind and withheld variant the server answers has a vector.
    let names: Vec<&str> = rows.iter().map(|(name, _)| name.as_str()).collect();
    for required in [
        "outline_resource_live",
        "outline_resource_deleted",
        "outline_resource_not_readable",
        "outline_resource_entry_missing",
        "outline_resource_outside_content_title_withheld",
        "outline_resource_outside_content_trusted_title",
        "outline_resource_external_locator",
        "outline_resource_program_locator",
        "outline_resource_unplaced",
        "outline_collection_with_entry",
        "outline_collection_in_inbox_title_withheld",
        "outline_collection_no_entry",
        "outline_concept_repeat",
        "neighbours_tag_out",
        "neighbours_resource_by_tag",
        "neighbours_concept_related",
    ] {
        assert!(names.contains(&required), "missing row vector {required}");
    }
}

#[test]
fn every_invalid_row_vector_is_refused_and_so_is_its_page() {
    for (name, row) in named_rows("invalid_rows") {
        assert!(walk::parse_row(&row).is_err(), "{name} was admitted");
        let mut envelope = Map::new();
        envelope.insert("rows".to_owned(), Value::Array(vec![Value::Object(row)]));
        envelope.insert("after".to_owned(), Value::Null);
        envelope.insert("no_root".to_owned(), Value::Bool(false));
        assert!(
            decode_page(10, vec![envelope]).is_err(),
            "{name}: page decoded"
        );
    }
}

#[test]
fn every_page_vector_row_is_a_walk_row() {
    for page in section()["pages"].as_array().expect("pages") {
        for item in page["items"].as_array().expect("items") {
            let Value::Object(row) = expand(&item["row"]) else {
                panic!("row is not an object");
            };
            assert!(walk::parse_row(&row).is_ok(), "{}", page["name"]);
        }
    }
}
