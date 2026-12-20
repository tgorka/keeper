//! `generated_marks` in `syncular/knowledge-graph.vectors.json` holds for
//! [`keeper_graph_protocol::generated::Marks`].

use keeper_graph_protocol::generated::Marks;
use keeper_graph_protocol::worker::EventFrame;
use serde_json::Value;

const CORPUS: &str = include_str!("../../../../syncular/knowledge-graph.vectors.json");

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
