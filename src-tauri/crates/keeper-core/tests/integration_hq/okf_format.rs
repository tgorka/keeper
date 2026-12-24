//! The notes' OKF reader reproduces the pages of
//! `syncular/okf-format.vectors.json`, as the import's does
//! (`keeper-ported/tests/okf_format.rs`): one set of vectors holds both.

use keeper_core::notes::frontmatter::Frontmatter;
use keeper_core::notes::okf;
use keeper_ported::okf::config::is_older;
use keeper_ported::okf::doc::is_page;
use keeper_ported::okf::facts::StaleAfter;
use keeper_ported::okf::links::{lead, Link};
use serde_json::{json, Map, Value};

const VECTORS: &str = include_str!("../../../../../syncular/okf-format.vectors.json");

fn text<'r>(row: &'r Value, key: &str) -> &'r str {
    row[key].as_str().unwrap_or_else(|| panic!("{key}: {row}"))
}

/// Where `value` leads among the row's `files`, as `leads` says it.
fn leads(value: &str, row: &Value) -> Value {
    let files = row["files"].as_array().cloned().unwrap_or_default();
    let lead = lead(text(row, "path"), value, is_older(row["version"].as_str()));
    match (lead.file(|path| files.contains(&json!(path))), &lead.link) {
        (Some(file), _) => json!({ "file": file }),
        (None, Link::Path(path)) => json!({ "missing": path }),
        (None, Link::External(value)) => json!({ "outside": value }),
        (None, Link::Fragment) => json!({ "here": true }),
    }
}

/// `entries` without those that say nothing.
fn object<const N: usize>(entries: [(&str, Value); N]) -> Value {
    let said = |value: &Value| *value != Value::Null && *value != json!([]);
    Value::Object(Map::from_iter(
        entries
            .into_iter()
            .filter(|(_, value)| said(value))
            .map(|(key, value)| (key.to_owned(), value)),
    ))
}

fn says(row: &Value) -> Value {
    let (fm, _) = Frontmatter::parse(text(row, "text"));
    let doc = okf::read_in(&fm, row["version"].as_str());
    let sources: Vec<Value> = doc
        .sources
        .iter()
        .map(|source| {
            object([
                ("id", json!(source.id)),
                ("resource", json!(source.resource)),
                ("title", json!(source.title)),
                ("author", json!(source.author)),
                ("usage_count", json!(source.usage_count)),
                ("last_modified", json!(source.last_modified)),
                ("leads", leads(&source.resource, row)),
            ])
        })
        .collect();
    let verified: Vec<Value> = doc
        .verified
        .iter()
        .map(|check| {
            object([
                ("by", json!(check.by)),
                ("at", json!(check.at)),
                ("person", json!(doc.by_person(check))),
                ("current", json!(doc.is_current(check))),
            ])
        })
        .collect();
    let generated = doc.generated.as_ref().map(|made| {
        let by = Some(&made.by).filter(|by| !by.is_empty());
        object([("by", json!(by)), ("at", json!(made.at))])
    });
    let superseded_by = doc
        .superseded_by
        .as_ref()
        .map(|to| json!({ "path": to, "leads": leads(to, row) }));
    let stale_after = doc.stale_from().map(|stale| match stale {
        StaleAfter::At(from) => {
            json!({ "text": doc.stale_after, "from": from.format("%FT%TZ").to_string() })
        }
        StaleAfter::Malformed(text) => json!({ "text": text, "malformed": true }),
    });
    object([
        (
            "page",
            json!(is_page(text(row, "path"), doc.doc_type.as_deref())),
        ),
        ("type", json!(doc.doc_type)),
        ("title", json!(doc.title)),
        ("description", json!(doc.description)),
        ("resource", json!(doc.resource)),
        ("tags", json!(doc.tags)),
        ("sources", json!(sources)),
        ("generated", json!(generated)),
        ("verified", json!(verified)),
        ("status", json!(doc.status)),
        ("stable", json!(doc.is_stable())),
        ("superseded_by", json!(superseded_by)),
        ("stale_after", json!(stale_after)),
    ])
}

/// E06-REQ-01 to E06-REQ-05.
#[test]
fn a_note_says_what_the_vectors_say() {
    let vectors: Value = serde_json::from_str(VECTORS).expect("vector JSON");
    let rows = vectors["pages"].as_array().expect("pages");
    assert!(!rows.is_empty());
    for row in rows {
        assert_eq!(
            says(row),
            row["says"],
            "{} ({})",
            row["why"],
            row["version"]
        );
    }
}
