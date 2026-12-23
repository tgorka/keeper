//! `generated_marks` in `syncular/knowledge-graph.vectors.json` holds for
//! [`keeper_graph_protocol::generated::Marks`], and `describes` in
//! `syncular/okf-profile.vectors.json` for
//! [`keeper_graph_protocol::generated::admit_describe`].

use keeper_graph_protocol::generated::{admit_describe, read_node, Described, Marks, Source};
use keeper_graph_protocol::worker::EventFrame;
use serde_json::{json, Map, Value};

const CORPUS: &str = include_str!("../../../../syncular/knowledge-graph.vectors.json");
const PROFILE: &str = include_str!("../../../../syncular/okf-profile.vectors.json");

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
        read_node(object(node), Some(object(&summary)), None)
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
