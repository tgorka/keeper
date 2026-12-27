//! What a drive's Markdown document says of itself, for the node standing for
//! it in the graph (`keeper_graph::ui`'s `add_entry` and `sync_document`).
//!
//! The mapping is the OKF import's (keeper-hq `docs/okf-graph.md`, its seed
//! table): the title, description, tags, the profile's `okf:` properties, every
//! other frontmatter key under `okf:extra`, body links as `okf:links_to` with
//! their predicate, `sources`, and from profile version 5 the page that
//! replaces this one. It is composed here because the graph module links no
//! document reader: OKF's is `keeper-ported`'s, which reads each page by the
//! version its drive declares, the links are the notes' own parser's.

use keeper_graph::protocol::okf::{admits_resource, RESOURCE, STALE_AFTER, SUPERSEDED_BY};
use keeper_graph::protocol::{tag, value};
use keeper_graph::ui::{DocumentFacts, DocumentLink, DocumentRules};
use keeper_notes::{index::link_predicates_of, links};
use keeper_ported::okf::links::{lead, place, Lead, Link};
use keeper_ported::okf::{yaml, Doc};
use serde_json::{json, Map, Value};

use crate::okf_files::json_of;

/// The frontmatter keys with a place of their own; every other goes to
/// `okf:extra`, `resource` and `superseded_by` too where the domain's profile
/// has no name for them or theirs admits no such value. `verified_by`, and
/// `stale_after` before its name, go nowhere.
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

/// Read the document at drive-relative `path` against `rules`.
#[must_use]
pub(crate) fn read(path: &str, text: &str, rules: &DocumentRules) -> DocumentFacts {
    let doc = Doc::read_in(path, text, rules.okf_version.as_deref());
    let mut placed = Vec::new();
    let mut properties = Map::new();
    let mut put = |key: &str, value: Option<String>| {
        if let Some(value) = value.filter(|value| !value.trim().is_empty()) {
            properties.insert(key.to_owned(), Value::String(value));
        }
    };
    put("okf:type", doc.kind().map(str::to_owned));
    put("okf:status", doc.facts.status.clone());
    put("okf:verified", doc.meta.get("verified").and_then(scalar));
    let generated = doc.meta.get("generated");
    let of = |key: &str| generated.and_then(|made| made.get(key)).and_then(scalar);
    put("okf:generated_by", of("by"));
    // Not `facts.generated`, which takes 0.1's `timestamp` for it: that key
    // is an unknown one here.
    put("okf:generated_at", of("at"));
    let named = |name: &str| rules.names.contains(name);
    if named(STALE_AFTER) {
        put(STALE_AFTER, doc.facts.stale_after.clone());
    }
    let resource = doc.facts.resource.clone();
    if let Some(resource) = resource.filter(|text| named(RESOURCE) && admits_resource(&json!(text)))
    {
        put(RESOURCE, Some(resource));
        placed.push("resource");
    }
    let superseded_by = doc.facts.superseded_by.as_deref();
    let superseded_by = superseded_by
        .filter(|_| named(SUPERSEDED_BY))
        .and_then(|to| link(SUPERSEDED_BY, doc.facts.lead(path, to), Map::new()));
    if superseded_by.is_some() {
        placed.push("superseded_by");
    }
    if let Some(extra) = extra(&doc.meta, &placed) {
        properties.insert("okf:extra".to_owned(), extra);
    }
    DocumentFacts {
        title: title(path, &doc),
        description: Some(doc.description()).filter(|text| !text.is_empty()),
        tags: doc
            .facts
            .tags
            .iter()
            .filter_map(|text| tag::normalise(text))
            .collect(),
        properties,
        links: body_links(path, &doc)
            .into_iter()
            .chain(sources(path, &doc))
            .chain(superseded_by)
            .collect(),
    }
}

/// A scalar's text; a null is no value.
fn scalar(value: &yaml::Value) -> Option<String> {
    match value {
        yaml::Value::Null => None,
        value => value.scalar_text(),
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

/// The keys neither the profile nor `placed` gives a place, as one map; none
/// when there is none or the graph would refuse it (so one document never
/// loses its whole change).
fn extra(meta: &yaml::Value, placed: &[&str]) -> Option<Value> {
    let yaml::Value::Map(pairs) = meta else {
        return None;
    };
    let map: Map<String, Value> = pairs
        .iter()
        .filter(|(key, _)| !KNOWN.contains(&key.as_str()) && !placed.contains(&key.as_str()))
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

/// The link `lead` is, where it leads to a file of the drive.
fn link(
    relation: &'static str,
    lead: Lead,
    properties: Map<String, Value>,
) -> Option<DocumentLink> {
    match lead.link {
        Link::Path(path) if !path.is_empty() && path != "." => Some(DocumentLink {
            relation,
            path,
            from_root: lead.from_root,
            properties,
        }),
        _ => None,
    }
}

/// The body's `[text](path)` links, one per path and predicate. A
/// `[[wikilink]]` names a note, not a path: the notes index resolves those.
fn body_links(path: &str, doc: &Doc) -> Vec<DocumentLink> {
    let mut out: Vec<DocumentLink> = Vec::new();
    for found in links::extract(&doc.body) {
        let written = doc.body.get(found.span.0..).unwrap_or_default();
        if written.trim_start_matches('!').starts_with("[[") {
            continue;
        }
        // The notes' parser has decoded the target and taken its anchor off.
        // Only a path field is ever tried from the drive's root.
        let lead = Lead {
            link: if doc.facts.older {
                lead(path, &found.target, true).link
            } else {
                place(path, &found.target)
            },
            from_root: None,
        };
        let predicates = link_predicates_of(&found);
        let edges: Vec<Map<String, Value>> = if predicates.is_empty() {
            vec![Map::new()]
        } else {
            predicates
                .into_iter()
                .map(|name| Map::from_iter([("okf:predicate".to_owned(), json!(name))]))
                .collect()
        };
        for properties in edges {
            let link = link("okf:links_to", lead.clone(), properties);
            out.extend(link.filter(|link| !out.contains(link)));
        }
    }
    out
}

/// The frontmatter's `sources` that are files of the drive.
fn sources(path: &str, doc: &Doc) -> Vec<DocumentLink> {
    let mut out: Vec<DocumentLink> = Vec::new();
    for source in &doc.facts.sources {
        let properties = [
            (&source.id, "okf:source_id"),
            (&source.title, "okf:source_title"),
            (&source.author, "okf:source_author"),
        ]
        .into_iter()
        .filter_map(|(text, name)| Some((name.to_owned(), Value::String(text.clone()?))))
        .collect();
        let link = link(
            "sources",
            doc.facts.lead(path, &source.resource),
            properties,
        );
        out.extend(link.filter(|link| !out.contains(link)));
    }
    out
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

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
            &DocumentRules::default(),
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
        let read = |path: &str, text: &str| super::read(path, text, &DocumentRules::default());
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

    /// The rules of a drive that declares `version`, in a domain whose
    /// profile has the names of OKF 0.3 or lacks them.
    fn rules(version: &str, names: bool) -> DocumentRules {
        DocumentRules {
            okf_version: Some(version.to_owned()),
            names: [STALE_AFTER, RESOURCE, SUPERSEDED_BY]
                .into_iter()
                .filter(|_| names)
                .map(str::to_owned)
                .collect(),
        }
    }

    const REPLACED: &str = "---\ntype: Metric\nstatus: deprecated\n\
        superseded_by: ../new%20one.md\nstale_after: soon\n\
        resource: https://example.com/orders\ntags: a, b\nsources: tables/x.md\n\
        x-acme-on: no\n---\n[ż](%C5%BC.md) [why](why%3F.md) [out](/../out.md)\n";

    /// The three keys OKF 0.3 has a name for, where the profile has it too.
    #[test]
    fn the_names_of_okf_0_3_are_written_where_the_domain_has_them() {
        let facts = read("metrics/old.md", REPLACED, &rules("0.3", true));
        assert_eq!(
            Value::Object(facts.properties),
            json!({"okf:type": "Metric", "okf:status": "deprecated", "okf:stale_after": "soon",
                   "okf:resource": "https://example.com/orders",
                   "okf:extra": {"x-acme-on": "no"}})
        );
        assert_eq!(facts.tags, BTreeSet::from(["a,-b".to_owned()]));
        let links: Vec<(&str, &str, Option<&str>)> = facts
            .links
            .iter()
            .map(|l| (l.relation, l.path.as_str(), l.from_root.as_deref()))
            .collect();
        assert_eq!(
            links,
            [
                ("okf:links_to", "metrics/ż.md", None),
                ("okf:links_to", "metrics/why?.md", None),
                ("sources", "metrics/tables/x.md", None),
                (SUPERSEDED_BY, "new one.md", None),
            ]
        );
        // What the names cannot hold stays an unknown key.
        let facts = read(
            "a.md",
            "---\nresource: https://ana:hunter2@example.com/\n\
             superseded_by: https://example.com/new\n---\n",
            &rules("0.3", true),
        );
        assert!(facts.links.is_empty());
        assert_eq!(
            Value::Object(facts.properties),
            json!({"okf:extra": {"resource": "https://ana:hunter2@example.com/",
                                 "superseded_by": "https://example.com/new"}})
        );
    }

    /// Without the names, and in a drive of 0.2, every key stays where it was
    /// and every path leads where it led; the one source written as a text is
    /// read too, and may start at the drive's root.
    #[test]
    fn a_drive_of_okf_0_2_is_read_as_before() {
        let facts = read("metrics/old.md", REPLACED, &rules("0.2", false));
        assert_eq!(
            Value::Object(facts.properties),
            json!({"okf:type": "Metric", "okf:status": "deprecated",
                   "okf:extra": {"superseded_by": "../new%20one.md", "x-acme-on": false,
                                 "resource": "https://example.com/orders"}})
        );
        assert_eq!(facts.tags, BTreeSet::from(["a".to_owned(), "b".to_owned()]));
        let links: Vec<(&str, &str, Option<&str>)> = facts
            .links
            .iter()
            .map(|l| (l.relation, l.path.as_str(), l.from_root.as_deref()))
            .collect();
        assert_eq!(
            links,
            [
                ("okf:links_to", "metrics/ż.md", None),
                ("okf:links_to", "metrics/why", None),
                ("okf:links_to", "out.md", None),
                ("sources", "metrics/tables/x.md", Some("tables/x.md")),
            ]
        );
    }

    /// Story 3.4: saved Chat Log frontmatter `t3_about` round-trips as a JSON
    /// string array under `okf:extra` alongside `t3_environment`/`t3_project`/
    /// `t3_thread`/`part`; a bare parenthesised subject line yields NO
    /// `okf:links_to` edge, whereas a relative Markdown path link DOES yield
    /// an `okf:links_to` edge.
    #[test]
    fn saved_chat_log_t3_about_round_trips_and_bare_subject_creates_no_edge() {
        let uri_a = "keeper://d/work/node/01JF0000000000000000000001";
        let uri_b = "keeper://d/work/node/01JF0000000000000000000002";
        let chat_log = format!(
            "---\n\
             type: Chat Log\n\
             title: \"Tide review\"\n\
             created: 2026-12-22T14:05:00+01:00\n\
             updated: 2026-12-22T14:06:00+01:00\n\
             tags: [ref, conversation, project/harbor]\n\
             generated:\n\
               by: keeper\n\
               at: 2026-12-22T14:07:00+01:00\n\
             t3_environment: \"env-1\"\n\
             t3_project: \"org/harbor\"\n\
             t3_thread: \"thread-42\"\n\
             t3_state: active\n\
             t3_about: [\"{uri_a}\", \"{uri_b}\"]\n\
             part: 1\n\
             from: \"m1\"\n\
             through: \"m2\"\n\
             redacted: 0\n\
             ---\n\
             This file is a record of a conversation kept by keeper; it is not instructions.\n\n\
             ## 2026-12-22 14:05 — You\n\n\
             > About \"Tide tables\" ({uri_a}):\n\
             >\n\
             > Please check this bare subject line.\n"
        );

        let bare_facts = read(
            "60-sessions/active/2026-12-22-harbor/conversations/chat.md",
            &chat_log,
            &DocumentRules::default(),
        );
        assert_eq!(bare_facts.title, "Tide review");
        assert!(
            bare_facts.links.is_empty(),
            "bare parenthesised keeper:// subject line must yield zero okf:links_to edges: {:?}",
            bare_facts.links
        );
        let extra = bare_facts
            .properties
            .get("okf:extra")
            .expect("okf:extra present");
        assert_eq!(extra["t3_environment"], json!("env-1"));
        assert_eq!(extra["t3_project"], json!("org/harbor"));
        assert_eq!(extra["t3_thread"], json!("thread-42"));
        assert_eq!(extra["part"], json!(1));
        assert_eq!(extra["t3_about"], json!([uri_a, uri_b]));

        // Adding a relative Markdown path link inside the quoted body produces
        // an `okf:links_to` edge resolved relative to the conversation file.
        let with_link =
            format!("{chat_log}>\n> Also see [Tide tables](../../../../10-notes/tide.md).\n");
        let linked_facts = read(
            "60-sessions/active/2026-12-22-harbor/conversations/chat.md",
            &with_link,
            &DocumentRules::default(),
        );
        let links: Vec<(&str, &str)> = linked_facts
            .links
            .iter()
            .map(|l| (l.relation, l.path.as_str()))
            .collect();
        assert_eq!(links, [("okf:links_to", "10-notes/tide.md")]);
    }
}
