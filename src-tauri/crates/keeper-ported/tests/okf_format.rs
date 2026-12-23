//! The import's reader reproduces `syncular/okf-format.vectors.json`: pages of
//! OKF 0.1, 0.2 and 0.3, each read as the version its drive declares says.
//! `keeper-core/tests/okf_format.rs` holds the notes' reader to the same pages.

use keeper_ported::okf::config::is_older;
use keeper_ported::okf::facts::{instant, StaleAfter};
use keeper_ported::okf::links::{lead, Lead};
use keeper_ported::okf::{declared_version, Doc, Link};
use serde_json::{json, Map, Value};

const VECTORS: &str = include_str!("../../../../syncular/okf-format.vectors.json");

fn rows(section: &str) -> Vec<Value> {
    let vectors: Value = serde_json::from_str(VECTORS).expect("vector JSON");
    let rows = vectors[section].as_array().expect(section).clone();
    assert!(!rows.is_empty(), "{section} is empty");
    rows
}

fn text<'r>(row: &'r Value, key: &str) -> &'r str {
    row[key].as_str().unwrap_or_else(|| panic!("{key}: {row}"))
}

/// Where `lead` goes among the row's `files`, as `leads` says it.
fn leads(lead: &Lead, row: &Value) -> Value {
    let files = row["files"].as_array().cloned().unwrap_or_default();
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
    let path = text(row, "path");
    let doc = Doc::read_in(path, text(row, "text"), row["version"].as_str());
    assert_eq!(doc.error, None, "{row}");
    let facts = &doc.facts;
    let sources: Vec<Value> = facts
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
                ("leads", leads(&facts.lead(path, &source.resource), row)),
            ])
        })
        .collect();
    let verified: Vec<Value> = facts
        .verified
        .iter()
        .map(|check| {
            object([
                ("by", json!(check.by)),
                ("at", json!(check.at)),
                ("person", json!(check.by_person())),
                ("current", json!(facts.is_current(check))),
            ])
        })
        .collect();
    let generated = facts.generated.as_ref().map(|made| {
        let by = Some(&made.by).filter(|by| !by.is_empty());
        object([("by", json!(by)), ("at", json!(made.at))])
    });
    let superseded_by = facts
        .superseded_by
        .as_ref()
        .map(|to| json!({ "path": to, "leads": leads(&facts.lead(path, to), row) }));
    let stale_after = facts.stale_from().map(|stale| match stale {
        StaleAfter::At(from) => {
            json!({ "text": facts.stale_after, "from": from.format("%FT%TZ").to_string() })
        }
        StaleAfter::Malformed(text) => json!({ "text": text, "malformed": true }),
    });
    object([
        ("page", json!(doc.is_page())),
        ("type", json!(facts.kind)),
        ("title", json!(facts.title)),
        ("description", json!(facts.description)),
        ("resource", json!(facts.resource)),
        ("tags", json!(facts.tags)),
        ("sources", json!(sources)),
        ("generated", json!(generated)),
        ("verified", json!(verified)),
        ("status", json!(facts.status)),
        ("stable", json!(facts.is_stable())),
        ("superseded_by", json!(superseded_by)),
        ("stale_after", json!(stale_after)),
    ])
}

/// E06-REQ-01 to E06-REQ-05.
#[test]
fn a_page_says_what_the_vectors_say() {
    let rows = rows("pages");
    for version in [json!("0.1"), json!("0.2"), json!("0.3"), Value::Null] {
        assert!(rows.iter().any(|row| row["version"] == version));
    }
    for row in rows {
        assert_eq!(
            says(&row),
            row["says"],
            "{} ({})",
            row["why"],
            row["version"]
        );
    }
}

/// E06-REQ-01, E06-REQ-02: from its own file, from the root, and none outside.
#[test]
fn a_path_leads_where_the_vectors_say() {
    for row in rows("paths") {
        let lead = lead(
            text(&row, "file"),
            text(&row, "value"),
            is_older(row["version"].as_str()),
        );
        assert_eq!(leads(&lead, &row), row["leads"], "{row}");
    }
}

/// E06-REQ-02: the drive's config first, then the index at its root.
#[test]
fn a_drive_declares_the_version_the_vectors_say() {
    for row in rows("versions") {
        let version = declared_version(row["config"].as_str(), row["index"].as_str());
        assert_eq!(json!(version), row["version"], "{row}");
        assert_eq!(json!(is_older(version.as_deref())), row["older"], "{row}");
    }
}

/// E06-REQ-05: the two forms of RFC 3339, and no third.
#[test]
fn a_time_is_the_instant_the_vectors_say() {
    for row in rows("instants") {
        let read = instant(text(&row, "text")).map(|at| at.format("%FT%TZ").to_string());
        assert_eq!(json!(read), row["instant"], "{row}");
    }
}
