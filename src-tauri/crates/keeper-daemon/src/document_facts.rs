//! What a drive's Markdown document says of itself, for the node standing for
//! it in the graph (`keeper_graph::ui`'s `add_entry` and `sync_document`).
//!
//! The mapping is the OKF import's (keeper-hq `docs/okf-graph.md`, its seed
//! table): the title, description, tags, the profile's `okf:` properties, every
//! other frontmatter key under `okf:extra`, body links as `okf:links_to` with
//! their predicate, and `sources`. It is composed here because the graph
//! module links no document reader: OKF's is `keeper-ported`'s, the links are
//! the notes' own parser's.

use std::collections::BTreeSet;

use keeper_core::notes::{index::link_predicates_of, links};
use keeper_graph::protocol::{tag, value};
use keeper_graph::ui::{DocumentFacts, DocumentLink};
use keeper_ported::okf::{
    doc::Doc,
    links::{resolve, Link},
    yaml,
};
use serde_json::{json, Map, Number, Value};

/// The frontmatter keys with a place of their own; every other goes to
/// `okf:extra`. `verified_by` and `stale_after` are only a person's to say in
/// the graph itself, so they go nowhere.
const KNOWN: &[&str] = &[
    "title",
    "description",
    "type",
    "tags",
    "status",
    "generated",
    "verified",
    "verified_by",
    "stale_after",
    "sources",
];
/// The deepest `okf:extra` the graph takes.
const MAX_NESTING: usize = 8;
/// The most bytes of `okf:extra` written from a file.
const MAX_EXTRA_BYTES: usize = 64 * 1024;

/// Read the document at drive-relative `path`.
#[must_use]
pub(crate) fn read(path: &str, text: &str) -> DocumentFacts {
    let doc = Doc::read(path, text);
    let base = path.rsplit_once('/').map_or("", |(folder, _)| folder);
    let scalar = |key: &str| doc.meta.get(key).and_then(yaml::Value::scalar_text);
    let mut properties = Map::new();
    let mut put = |key: &str, value: Option<String>| {
        if let Some(value) = value.filter(|value| !value.trim().is_empty()) {
            properties.insert(key.to_owned(), Value::String(value));
        }
    };
    put("okf:type", doc.kind().map(str::to_owned));
    put("okf:status", scalar("status"));
    put("okf:verified", scalar("verified"));
    let generated = doc.meta.get("generated");
    let of = |key: &str| {
        generated
            .and_then(|generated| generated.get(key))
            .and_then(yaml::Value::scalar_text)
    };
    put("okf:generated_by", of("by"));
    put("okf:generated_at", of("at"));
    if let Some(extra) = extra(&doc.meta) {
        properties.insert("okf:extra".to_owned(), extra);
    }
    DocumentFacts {
        title: title(path, &doc),
        description: Some(doc.description()).filter(|text| !text.is_empty()),
        tags: tags(&doc.meta),
        properties,
        links: body_links(base, &doc.body)
            .into_iter()
            .chain(sources(base, &doc.meta))
            .collect(),
    }
}

/// [`Doc::title`], or the file's name where the document's heading is blank: a
/// node has a title.
fn title(path: &str, doc: &Doc) -> String {
    let said = doc.title();
    if !said.trim().is_empty() {
        return said;
    }
    let stem = Doc::read(path, "").title();
    let stem = stem.trim();
    if stem.is_empty() { path } else { stem }.to_owned()
}

fn tags(meta: &yaml::Value) -> BTreeSet<String> {
    let written: Vec<String> = match meta.get("tags") {
        Some(yaml::Value::List(items)) => {
            items.iter().filter_map(yaml::Value::scalar_text).collect()
        }
        Some(other) => other
            .scalar_text()
            .map(|text| text.split(',').map(str::to_owned).collect())
            .unwrap_or_default(),
        None => Vec::new(),
    };
    written.iter().filter_map(|t| tag::normalise(t)).collect()
}

/// The keys the profile gives no place, as one map; none when there is none or
/// the graph would refuse it (so one document never loses its whole change).
fn extra(meta: &yaml::Value) -> Option<Value> {
    let yaml::Value::Map(pairs) = meta else {
        return None;
    };
    let map: Map<String, Value> = pairs
        .iter()
        .filter(|(key, _)| !KNOWN.contains(&key.as_str()))
        .map(|(key, value)| (key.clone(), json_of(value)))
        .collect();
    if map.is_empty() || !map.iter().all(|(key, value)| admitted(key, value, 1)) {
        return None;
    }
    let extra = Value::Object(map);
    (extra.to_string().len() <= MAX_EXTRA_BYTES).then_some(extra)
}

fn admitted(key: &str, value: &Value, depth: usize) -> bool {
    !key.starts_with('$')
        && depth <= MAX_NESTING
        && match value {
            Value::Number(n) => n.as_f64().is_some_and(|n| n.abs() <= value::MAX_NUMBER),
            Value::Array(items) => items.iter().all(|item| admitted("", item, depth + 1)),
            Value::Object(map) => map.iter().all(|(k, v)| admitted(k, v, depth + 1)),
            _ => true,
        }
}

fn json_of(value: &yaml::Value) -> Value {
    match value {
        yaml::Value::Null => Value::Null,
        yaml::Value::Bool(b) => Value::Bool(*b),
        yaml::Value::Int(n) => json!(n),
        yaml::Value::Float(n) => Number::from_f64(*n).map_or(Value::Null, Value::Number),
        yaml::Value::Str(text) => Value::String(text.clone()),
        yaml::Value::List(items) => Value::Array(items.iter().map(json_of).collect()),
        yaml::Value::Map(pairs) => {
            Value::Object(pairs.iter().map(|(k, v)| (k.clone(), json_of(v))).collect())
        }
    }
}

/// A drive path `target` names from the folder `base`, never one above the
/// drive.
fn drive_path(base: &str, target: &str) -> Option<String> {
    match resolve(base, target) {
        Link::Path(path) if !path.is_empty() && path != "." && !path.starts_with("..") => {
            Some(path)
        }
        _ => None,
    }
}

/// The body's `[text](path)` links, one per path and predicate. A
/// `[[wikilink]]` names a note, not a path: the notes index resolves those.
fn body_links(base: &str, body: &str) -> Vec<DocumentLink> {
    let mut out: Vec<DocumentLink> = Vec::new();
    for link in links::extract(body) {
        let written = body.get(link.span.0..).unwrap_or_default();
        if written.trim_start_matches('!').starts_with("[[") {
            continue;
        }
        let Some(path) = drive_path(base, &link.target) else {
            continue;
        };
        let predicates = link_predicates_of(&link);
        let edges: Vec<Map<String, Value>> = if predicates.is_empty() {
            vec![Map::new()]
        } else {
            predicates
                .into_iter()
                .map(|name| Map::from_iter([("okf:predicate".to_owned(), json!(name))]))
                .collect()
        };
        for properties in edges {
            let link = DocumentLink {
                relation: "okf:links_to",
                path: path.clone(),
                properties,
            };
            if !out.contains(&link) {
                out.push(link);
            }
        }
    }
    out
}

/// The frontmatter's `sources` that are files of the drive.
fn sources(base: &str, meta: &yaml::Value) -> Vec<DocumentLink> {
    let items = meta
        .get("sources")
        .and_then(yaml::Value::as_list)
        .unwrap_or_default();
    let mut out: Vec<DocumentLink> = Vec::new();
    for item in items {
        let resource = match item {
            yaml::Value::Str(text) => Some(text.clone()),
            other => other.get("resource").and_then(yaml::Value::scalar_text),
        };
        let Some(path) = resource.and_then(|r| drive_path(base, r.trim())) else {
            continue;
        };
        let properties = [
            ("id", "okf:source_id"),
            ("title", "okf:source_title"),
            ("author", "okf:source_author"),
        ]
        .into_iter()
        .filter_map(|(key, name)| {
            let text = item.get(key).and_then(yaml::Value::scalar_text)?;
            Some((name.to_owned(), Value::String(text)))
        })
        .collect();
        let link = DocumentLink {
            relation: "sources",
            path,
            properties,
        };
        if !out.contains(&link) {
            out.push(link);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_document_gives_what_the_import_maps() {
        let facts = read(
            "10-notes/a.md",
            "---\ntitle: Plan\ndescription: The  plan\ntype: note\nstatus: draft\n\
             tags: [Alpha, beta]\nźródło: książka\nverified_by: ana\n\
             sources:\n  - resource: ../ref.md\n    title: Ref\n  - https://example.org\n---\n\
             # Heading\nSee [b](b.md), [c](c%20d.md){ :cites }, [x](https://example.org), \
             [[Wiki]] and [b again](./b.md#top).\n```\n[no](no.md)\n```\n",
        );
        assert_eq!(facts.title, "Plan");
        assert_eq!(facts.description.as_deref(), Some("The plan"));
        assert_eq!(
            facts.tags,
            BTreeSet::from(["alpha".to_owned(), "beta".to_owned()])
        );
        assert_eq!(
            Value::Object(facts.properties),
            json!({"okf:type": "note", "okf:status": "draft",
                   "okf:extra": {"źródło": "książka"}})
        );
        let links: Vec<(&str, &str, Value)> = facts
            .links
            .iter()
            .map(|l| {
                (
                    l.relation,
                    l.path.as_str(),
                    Value::Object(l.properties.clone()),
                )
            })
            .collect();
        assert_eq!(
            links,
            [
                ("okf:links_to", "10-notes/b.md", json!({})),
                (
                    "okf:links_to",
                    "10-notes/c d.md",
                    json!({"okf:predicate": "cites"})
                ),
                ("sources", "ref.md", json!({"okf:source_title": "Ref"})),
            ]
        );
    }

    #[test]
    fn a_plain_document_is_its_heading_or_its_name() {
        assert_eq!(read("a/my-file.md", "text\n").title, "my file");
        assert_eq!(read("a/my-file.md", "\n# Said\n").title, "Said");
        assert_eq!(read("a/my-file.md", "#   \nbody\n").title, "my file");
        // A text never vouches for itself (D-59): the mark is an unknown key.
        let own = read("a.md", "---\nkeeper:written: true\n---\ntext\n");
        assert_eq!(
            Value::Object(own.properties),
            json!({"okf:extra": {"keeper:written": true}})
        );
        // Nothing the graph would refuse, and nothing outside the drive.
        let odd = read("a.md", "---\n$x: 1\n---\n[up](../../b.md) [here](#top)\n");
        assert!(odd.properties.is_empty() && odd.links.is_empty(), "{odd:?}");
    }
}
