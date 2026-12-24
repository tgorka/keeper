//! `generated_marks` in `syncular/knowledge-graph.vectors.json` holds for
//! [`keeper_graph_protocol::generated::Marks`], and `describes` in
//! `syncular/okf-profile.vectors.json` for
//! [`keeper_graph_protocol::generated::admit_describe`], its `memberDigests`
//! for [`keeper_graph_protocol::generated::members_digest`] and its `sources`
//! for [`keeper_graph_protocol::generated::read_node`].

use std::collections::BTreeMap;

use keeper_graph_protocol::generated::{
    admit_describe, is_from_members, members_digest, read_node, source_doc, Described, Marks,
    Source,
};
use keeper_graph_protocol::worker::EventFrame;
use serde_json::{json, Map, Value};

const CORPUS: &str = include_str!("../../../../../syncular/knowledge-graph.vectors.json");
const PROFILE: &str = include_str!("../../../../../syncular/okf-profile.vectors.json");

#[test]
fn generated_marks_vectors_hold() {
    let corpus: Value = serde_json::from_str(CORPUS).expect("vector JSON");
    let rows = corpus["generated_marks"]
        .as_array()
        .expect("generated_marks");
    assert!(!rows.is_empty());
    for row in rows {
        let id = row["id"].as_str().expect("id");
        let frames: Vec<EventFrame> = serde_json::from_value(row["frames"].clone())
            .unwrap_or_else(|e| panic!("{id}: frames: {e}"));
        let expected: Vec<String> = serde_json::from_value(row["marked"].clone())
            .unwrap_or_else(|e| panic!("{id}: marked: {e}"));
        let mut marks = Marks::new();
        for (i, frame) in frames.iter().enumerate() {
            let seq = u64::try_from(i + 1).expect("seq");
            assert_eq!(frame.check(seq), Ok(()), "{id}: frame {seq}");
            marks.observe(frame);
        }
        assert_eq!(marks.marked(), expected, "{id}");
        for cid in &expected {
            assert!(marks.is_marked(cid), "{id}: is_marked({cid})");
        }
    }
}

fn object(value: &Value) -> &Map<String, Value> {
    value
        .as_object()
        .unwrap_or_else(|| panic!("object in {value}"))
}

/// E02-REQ-21, INV-3: what a describe proposal may be made from; a refusal
/// is the bare code.
#[test]
fn describes_vectors_hold() {
    let vectors: Value = serde_json::from_str(PROFILE).expect("vector JSON");
    let rows = vectors["describes"].as_array().expect("describes");
    let (mut admitted, mut refused) = (0, 0);
    for row in rows {
        let why = row["why"].as_str().expect("why");
        let text = |value: &'static str, of: &str| {
            row[of][value]
                .as_str()
                .unwrap_or_else(|| panic!("{why}: {of}.{value}"))
        };
        let fact = |value: &str, of: &str| {
            row[of][value]
                .as_bool()
                .unwrap_or_else(|| panic!("{why}: {of}.{value}"))
        };
        let described = Described {
            path: text("path", "described"),
            recording: fact("recording", "described"),
        };
        let source = Source {
            path: text("path", "source"),
            outside: fact("outside", "source"),
            labelled: fact("labelled", "source"),
        };
        let (before, after) = (object(&row["before"]), object(&row["after"]));
        let got = admit_describe(&described, &source, before, after)
            .err()
            .map(|refusal| refusal.to_string());
        let expected = row
            .get("refusal")
            .map(|refusal| refusal.as_str().expect("refusal"));
        assert_eq!(got.as_deref(), expected, "{why}");
        if got.is_some() {
            refused += 1;
            continue;
        }
        admitted += 1;
        // Outside content is admitted as a recording's marked text alone.
        if source.outside {
            assert!(described.recording, "{why}");
            assert_eq!(
                after["properties"]["keeper:source_kind"], "conversation",
                "{why}"
            );
            assert_eq!(before["title"], after["title"], "{why}");
        }
    }
    assert!(admitted > 0 && refused > 0, "describes of one verdict only");
}

/// E02-REQ-05: what a folder's members say is one digest, whatever the order
/// they are given in.
#[test]
fn member_digests_vectors_hold() {
    let vectors: Value = serde_json::from_str(PROFILE).expect("vector JSON");
    let rows = vectors["memberDigests"].as_array().expect("memberDigests");
    assert!(!rows.is_empty());
    for row in rows {
        let why = row["why"].as_str().expect("why");
        let members = row["members"].as_array().expect("members");
        let described: BTreeMap<&str, &str> = members
            .iter()
            .filter(|member| member["lifecycle"] == "active" && member["edge"] == "active")
            .filter_map(|member| Some((member["id"].as_str()?, member["description"].as_str()?)))
            .collect();
        let pairs = || described.iter().map(|(id, text)| (*id, *text));
        let digest = row["digest"].as_str().expect("digest");
        assert_eq!(members_digest(pairs()), digest, "{why}");
        assert_eq!(members_digest(pairs().rev()), digest, "{why}, backwards");
    }
}

/// E02-REQ-05: a text is stale, current or not known by its source's shape and
/// what it was made from now; what is not known is never called current.
#[test]
fn sources_vectors_hold() {
    const NODE: &str = "01JN0000000000000000000001";
    const CONTENT: &str = "01JN0000000000000000000011";
    let vectors: Value = serde_json::from_str(PROFILE).expect("vector JSON");
    let rows = vectors["sources"].as_array().expect("sources");
    let mut told = [0; 3];
    for row in rows {
        let why = row["why"].as_str().expect("why");
        let mut node = json!({
            "id": NODE,
            "title": "Plans",
            "description": "What is planned.",
            "description_source_id": CONTENT,
            "properties": {
                "okf:generator": "okf.describe",
                "okf:summary": {
                    "$ref": {"entity_type": "content", "id": CONTENT, "revision": "1"}
                }
            }
        });
        if !row["source"].is_null() {
            node["properties"]["okf:source_content_id"] = row["source"].clone();
        }
        // An overview nobody wrote: its content is there and empty.
        let summary = json!({"id": CONTENT, "owner_node_id": NODE, "revision": "1",
                             "body": {"inline_text": ""}});
        let now = |key: &str| row["now"][key].as_str();
        let reading = read_node(
            object(&node),
            Some(object(&summary)),
            now("revision"),
            now("members"),
        );
        assert_eq!(reading.stale, row["stale"].as_bool(), "{why}");
        told[reading.stale.map_or(2, usize::from)] += 1;
        let walked = reading.walk_member().expect("generated");
        assert_eq!(walked.stale, row["stale"] == true, "{why}");
        // What a reader hands on is the source as the node has it, or none.
        let source = serde_json::to_value(&reading.source).expect("source");
        if reading.source.is_some() {
            assert_eq!(source["entry_id"], row["source"]["entry_id"], "{why}");
            assert_eq!(source["members"], row["source"]["members"], "{why}");
        } else {
            assert_eq!(reading.stale, None, "{why}");
        }
        let shapes = (
            source_doc(object(&node)).is_some(),
            is_from_members(object(&node)),
        );
        assert_ne!(shapes, (true, true), "{why}");
        assert_eq!(reading.source.is_some(), shapes.0 || shapes.1, "{why}");
    }
    assert!(told.iter().all(|&n| n > 0), "sources of one verdict only");
}

/// E02-REQ-21: a reader is told that a text comes from a conversation while
/// a text is generated and the mark stands, and only then.
#[test]
fn a_reading_says_when_a_text_comes_from_a_conversation() {
    const NODE: &str = "01JN0000000000000000000001";
    const CONTENT: &str = "01JN0000000000000000000011";
    let node = |mark: Option<&str>, description_source: Option<&str>| {
        let mut node = json!({
            "id": NODE,
            "title": "2026-08-06 1536 standup",
            "description": "The team agreed on the next release.",
            "description_source_id": description_source,
            "properties": {
                "okf:generator": "okf.describe",
                "okf:summary": {
                    "$ref": {"entity_type": "content", "id": CONTENT, "revision": "1"}
                }
            }
        });
        if let Some(mark) = mark {
            node["properties"]["keeper:source_kind"] = json!(mark);
        }
        node
    };
    let read = |node: &Value, revision: &str| {
        let summary = json!({"id": CONTENT, "owner_node_id": NODE, "revision": revision});
        read_node(object(node), Some(object(&summary)), None, None)
    };
    let marked = read(&node(Some("conversation"), Some(CONTENT)), "1");
    assert!(marked.any() && marked.conversation);
    assert!(marked.walk_member().expect("generated").conversation);
    // A person rewrote the description; the summary is generated still.
    let summary_only = read(&node(Some("conversation"), None), "1");
    assert!(summary_only.any() && summary_only.conversation);
    // A person rewrote both: the mark that stands covers nothing.
    let rewritten = read(&node(Some("conversation"), None), "2");
    assert!(!rewritten.any() && !rewritten.conversation);
    assert_eq!(rewritten.walk_member(), None);
    for mark in [None, Some("document")] {
        let unmarked = read(&node(mark, Some(CONTENT)), "1");
        assert!(unmarked.any() && !unmarked.conversation, "{mark:?}");
        let member = unmarked.walk_member().expect("generated");
        let member = serde_json::to_value(member).expect("member");
        assert!(member.get("conversation").is_none(), "{mark:?}");
    }
}
