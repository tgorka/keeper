//! Text a model wrote, as the graph carries it (story 117.3; contract
//! *Generated text*).
//!
//! A describe approval lands one event holding a node `update` whose
//! after-image carries [`GENERATOR`] under `okf:generator` and an
//! [`SUMMARY`] typed reference to a content the node owns. This module
//! holds the names that event writes, the two readings of a node image the
//! reversal rules of [`crate::inverse`] need ([`summary_ref`],
//! [`is_describe`]), and the content's marker as a consumer of the events
//! derives it ([`Marks`]): a content is marked from the first event in which
//! its owner's after-image holds `okf:generator` [`GENERATOR`] and an
//! `okf:summary` naming it. Nothing clears a mark. The server's
//! `kg_contents.generated_by` holds the same value (schema 18).

use std::collections::{BTreeMap, BTreeSet};

use serde_json::{Map, Value};

use crate::value::{typed_ref, RefType};
use crate::vocabulary::{EntityType, Operation};
use crate::worker::EventFrame;

pub use crate::file_ref::SUMMARY;

/// `okf:generator`'s value on a node a describe approval wrote, and
/// `kg_contents.generated_by`'s one value.
pub const GENERATOR: &str = "okf.describe";
/// The provenance name naming who generated a node's text.
pub const GENERATOR_NAME: &str = "okf:generator";
/// The node property holding a proposed title's text (profile version 2).
pub const GENERATED_TITLE: &str = "okf:generated_title";

/// The node image's `properties`, when it has an object there.
fn properties(node: &Map<String, Value>) -> Option<&Map<String, Value>> {
    node.get("properties").and_then(Value::as_object)
}

/// Whether the node image's `okf:generator` is [`GENERATOR`].
#[must_use]
pub fn is_describe(node: &Map<String, Value>) -> bool {
    properties(node)
        .and_then(|p| p.get(GENERATOR_NAME))
        .and_then(Value::as_str)
        == Some(GENERATOR)
}

/// The content id and recorded revision of the node image's
/// `okf:summary`, when it is a well-formed typed reference to a content.
/// The revision is `None` only for a reference recorded without one.
#[must_use]
pub fn summary_ref(node: &Map<String, Value>) -> Option<(String, Option<String>)> {
    let value = properties(node)?.get(SUMMARY)?;
    match typed_ref(value) {
        Ok(Some(r)) if r.entity_type == RefType::Content => Some((r.id, r.revision)),
        _ => None,
    }
}

/// The marked contents of a graph, derived from its events in order.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Marks {
    /// Each content seen created, with its owner node.
    owners: BTreeMap<String, String>,
    /// The contents marked so far.
    marked: BTreeSet<String>,
}

impl Marks {
    /// No event seen.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Fold one accepted event in: record the contents it creates, then
    /// mark each content an owner's after-image in it names under the rule
    /// above.
    pub fn observe(&mut self, frame: &EventFrame) {
        for op in &frame.ops {
            if op.entity_type != EntityType::Content || op.operation != Operation::Create {
                continue;
            }
            if let Some(owner) = op
                .after_value
                .as_ref()
                .and_then(Value::as_object)
                .and_then(|after| after.get("owner_node_id"))
                .and_then(Value::as_str)
            {
                self.owners.insert(op.entity_id.clone(), owner.to_owned());
            }
        }
        for op in &frame.ops {
            if op.entity_type != EntityType::Node
                || !matches!(
                    op.operation,
                    Operation::Create
                        | Operation::Update
                        | Operation::Archive
                        | Operation::Unarchive
                )
            {
                continue;
            }
            let Some(after) = op.after_value.as_ref().and_then(Value::as_object) else {
                continue;
            };
            if !is_describe(after) {
                continue;
            }
            let Some((content_id, _)) = summary_ref(after) else {
                continue;
            };
            if self.owners.get(&content_id).map(String::as_str) == Some(op.entity_id.as_str()) {
                self.marked.insert(content_id);
            }
        }
    }

    /// Whether the content `id` is marked (`generated_by` = [`GENERATOR`]).
    #[must_use]
    pub fn is_marked(&self, id: &str) -> bool {
        self.marked.contains(id)
    }

    /// The marked contents, ascending.
    #[must_use]
    pub fn marked(&self) -> Vec<String> {
        self.marked.iter().cloned().collect()
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{json, Value};

    use super::*;
    use crate::change;
    use crate::worker::FrameOp;
    use crate::Refusal;

    const DIGEST: &str = "0000000000000000000000000000000000000000000000000000000000000001";
    const N1: &str = "01JN0000000000000000000001";
    const N2: &str = "01JN0000000000000000000002";
    const C1: &str = "01JN0000000000000000000011";
    const C2: &str = "01JN0000000000000000000012";
    const E1: &str = "01JN0000000000000000000101";
    const E2: &str = "01JN0000000000000000000102";
    const E3: &str = "01JN0000000000000000000103";

    fn node_img(id: &str, rev: &str, desc_src: Option<&str>, props: Value) -> Value {
        json!({
            "id": id,
            "kind": "Resource",
            "title": "Doc",
            "description": desc_src.map(|_| "Summary"),
            "description_source_id": desc_src,
            "properties": props,
            "lifecycle": "active",
            "merged_into_id": null,
            "revision": rev,
            "lifecycle_revision": "1"
        })
    }

    fn content_img(id: &str, owner: &str, rev: &str, text: &str) -> Value {
        json!({
            "id": id,
            "owner_node_id": owner,
            "revision": rev,
            "body": { "inline_text": text }
        })
    }

    fn summary_value(content_id: &str, rev: &str) -> Value {
        json!({ "$ref": { "entity_type": "content", "id": content_id, "revision": rev } })
    }

    fn frame(seq: u64, event_id: &str, ops: Vec<FrameOp>) -> EventFrame {
        let frame = EventFrame {
            graph_seq: seq,
            event_id: event_id.to_owned(),
            op_count: u32::try_from(ops.len()).expect("op count"),
            delta_digest: DIGEST.to_owned(),
            ops,
        };
        assert_eq!(frame.check(seq), Ok(()));
        frame
    }

    fn node_op(ordinal: u32, id: &str, op: Operation, rev: &str, img: Value) -> FrameOp {
        FrameOp {
            ordinal,
            entity_type: EntityType::Node,
            entity_id: id.to_owned(),
            operation: op,
            after_revision: Some(rev.to_owned()),
            after_value: Some(img),
        }
    }

    fn content_op(ordinal: u32, id: &str, op: Operation, rev: &str, img: Value) -> FrameOp {
        FrameOp {
            ordinal,
            entity_type: EntityType::Content,
            entity_id: id.to_owned(),
            operation: op,
            after_revision: Some(rev.to_owned()),
            after_value: Some(img),
        }
    }

    fn describe_props(content_id: &str, rev: &str) -> Value {
        json!({
            GENERATOR_NAME: GENERATOR,
            SUMMARY: summary_value(content_id, rev)
        })
    }

    fn first_approval_frames() -> Vec<EventFrame> {
        vec![
            frame(
                1,
                E1,
                vec![node_op(
                    0,
                    N1,
                    Operation::Create,
                    "1",
                    node_img(N1, "1", None, json!({})),
                )],
            ),
            frame(
                2,
                E2,
                vec![
                    content_op(
                        0,
                        C1,
                        Operation::Create,
                        "1",
                        content_img(C1, N1, "1", "gen"),
                    ),
                    node_op(
                        1,
                        N1,
                        Operation::Update,
                        "2",
                        node_img(N1, "2", Some(C1), describe_props(C1, "1")),
                    ),
                ],
            ),
        ]
    }

    #[test]
    fn first_and_later_approval_mark_and_retain() {
        let mut marks = Marks::new();
        for f in first_approval_frames() {
            marks.observe(&f);
        }
        assert!(marks.is_marked(C1));
        assert_eq!(marks.marked(), vec![C1.to_owned()]);

        marks.observe(&frame(
            3,
            E3,
            vec![
                content_op(
                    0,
                    C1,
                    Operation::Update,
                    "2",
                    content_img(C1, N1, "2", "gen 2"),
                ),
                node_op(
                    1,
                    N1,
                    Operation::Update,
                    "3",
                    node_img(N1, "3", Some(C1), describe_props(C1, "2")),
                ),
            ],
        ));
        assert_eq!(marks.marked(), vec![C1.to_owned()]);
    }

    #[test]
    fn reversal_and_person_edit_do_not_clear_mark() {
        let mut reversed = Marks::new();
        for f in first_approval_frames() {
            reversed.observe(&f);
        }
        reversed.observe(&frame(
            3,
            E3,
            vec![node_op(
                0,
                N1,
                Operation::Update,
                "3",
                node_img(N1, "3", None, json!({})),
            )],
        ));
        assert_eq!(reversed.marked(), vec![C1.to_owned()]);

        let mut edited = Marks::new();
        for f in first_approval_frames() {
            edited.observe(&f);
        }
        edited.observe(&frame(
            3,
            E3,
            vec![content_op(
                0,
                C1,
                Operation::Update,
                "2",
                content_img(C1, N1, "2", "person edit"),
            )],
        ));
        assert_eq!(edited.marked(), vec![C1.to_owned()]);
    }

    #[test]
    fn unmarked_cases_stay_unmarked() {
        // Person note: content created without describe node update.
        let mut person_note = Marks::new();
        person_note.observe(&frame(
            1,
            E1,
            vec![node_op(
                0,
                N1,
                Operation::Create,
                "1",
                node_img(N1, "1", None, json!({})),
            )],
        ));
        person_note.observe(&frame(
            2,
            E2,
            vec![content_op(
                0,
                C1,
                Operation::Create,
                "1",
                content_img(C1, N1, "1", "note"),
            )],
        ));
        assert!(person_note.marked().is_empty());
        assert!(!person_note.is_marked(C1));

        // Agent content: okf:summary set without okf:generator or with another generator.
        let mut agent = Marks::new();
        agent.observe(&frame(
            1,
            E1,
            vec![node_op(
                0,
                N1,
                Operation::Create,
                "1",
                node_img(N1, "1", None, json!({})),
            )],
        ));
        agent.observe(&frame(
            2,
            E2,
            vec![
                content_op(0, C1, Operation::Create, "1", content_img(C1, N1, "1", "a")),
                node_op(
                    1,
                    N1,
                    Operation::Update,
                    "2",
                    node_img(N1, "2", None, json!({ SUMMARY: summary_value(C1, "1") })),
                ),
            ],
        ));
        agent.observe(&frame(
            3,
            E3,
            vec![
                content_op(0, C2, Operation::Create, "1", content_img(C2, N1, "1", "b")),
                node_op(
                    1,
                    N1,
                    Operation::Update,
                    "3",
                    node_img(
                        N1,
                        "3",
                        None,
                        json!({ GENERATOR_NAME: "other.agent", SUMMARY: summary_value(C2, "1") }),
                    ),
                ),
            ],
        ));
        assert!(agent.marked().is_empty());

        // Import content: node and content created together, no generator.
        let mut import = Marks::new();
        import.observe(&frame(
            1,
            E1,
            vec![
                node_op(
                    0,
                    N1,
                    Operation::Create,
                    "1",
                    node_img(N1, "1", None, json!({})),
                ),
                content_op(
                    1,
                    C1,
                    Operation::Create,
                    "1",
                    content_img(C1, N1, "1", "imported"),
                ),
            ],
        ));
        assert!(import.marked().is_empty());

        // Foreign content: describe node update names a content owned by another node.
        let mut foreign = Marks::new();
        foreign.observe(&frame(
            1,
            E1,
            vec![
                node_op(
                    0,
                    N1,
                    Operation::Create,
                    "1",
                    node_img(N1, "1", None, json!({})),
                ),
                node_op(
                    1,
                    N2,
                    Operation::Create,
                    "1",
                    node_img(N2, "1", None, json!({})),
                ),
                content_op(
                    2,
                    C2,
                    Operation::Create,
                    "1",
                    content_img(C2, N2, "1", "other"),
                ),
            ],
        ));
        foreign.observe(&frame(
            2,
            E2,
            vec![node_op(
                0,
                N1,
                Operation::Update,
                "2",
                node_img(N1, "2", None, describe_props(C2, "1")),
            )],
        ));
        assert!(foreign.marked().is_empty());

        // Unknown content: never seen created.
        let mut unknown = Marks::new();
        unknown.observe(&frame(
            1,
            E1,
            vec![node_op(
                0,
                N1,
                Operation::Create,
                "1",
                node_img(N1, "1", None, describe_props(C1, "1")),
            )],
        ));
        assert!(unknown.marked().is_empty());
    }

    #[test]
    fn node_before_content_in_same_event_still_marks() {
        let mut marks = Marks::new();
        marks.observe(&frame(
            1,
            E1,
            vec![
                node_op(
                    0,
                    N1,
                    Operation::Create,
                    "1",
                    node_img(N1, "1", Some(C1), describe_props(C1, "1")),
                ),
                content_op(
                    1,
                    C1,
                    Operation::Create,
                    "1",
                    content_img(C1, N1, "1", "gen"),
                ),
            ],
        ));
        assert_eq!(marks.marked(), vec![C1.to_owned()]);
    }

    #[test]
    fn generated_by_member_on_content_ops_is_refused() {
        let create: Value = serde_json::from_str(
            r#"{"ops":[{"op":"create_content","id":"01JM0000000000000000000003","owner_node_id":"01JM0000000000000000000001","body":{"inline_text":"x"},"generated_by":"okf.describe"}]}"#,
        )
        .expect("create json");
        let update: Value = serde_json::from_str(
            r#"{"ops":[{"op":"update_content","id":"01JM0000000000000000000003","owner_node_id":"01JM0000000000000000000001","expected_revision":"1","body":{"inline_text":"y"},"generated_by":"okf.describe"}]}"#,
        )
        .expect("update json");
        assert_eq!(
            change::parse(&create, |_| None),
            Err(Refusal::InvalidChange)
        );
        assert_eq!(
            change::parse(&update, |_| None),
            Err(Refusal::InvalidChange)
        );
    }
}
