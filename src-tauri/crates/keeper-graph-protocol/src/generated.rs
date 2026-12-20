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

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::value::{typed_ref, RefType};
use crate::vocabulary::{EntityType, Operation};
use crate::walk::{Generated as WalkGenerated, GeneratedField};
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

/// `okf:model`, the model id a generated text was written by.
pub const MODEL_NAME: &str = "okf:model";
/// `okf:source_content_id`, `{entry_id, revision}` of the document read.
pub const SOURCE_NAME: &str = "okf:source_content_id";
/// A content's `generated_by` member (schema 18).
pub const GENERATED_BY: &str = "generated_by";

/// The document a generated text was written from (`okf:source_content_id`).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SourceDoc {
    pub entry_id: String,
    /// The entry's revision the text was made from, as decimal text.
    pub revision: String,
}

/// What a reader tells of one node's texts by the contract's one rule
/// (*How a reader tells*). Every surface that shows a node asks
/// [`read_node`]; none decides for itself.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Reading {
    /// The generated texts, strictly ascending (`description`, `summary`,
    /// `title`); empty when none is.
    pub fields: Vec<GeneratedField>,
    /// `Some(true)` when the document's revision is known and is not the
    /// one `okf:source_content_id` records; `None` when the document's
    /// revision is not known here or the node records no source.
    pub stale: Option<bool>,
    /// `okf:model` while any text is generated.
    pub model: Option<String>,
    /// `okf:source_content_id` while any text is generated.
    pub source: Option<SourceDoc>,
    /// The content the node's summary reference names (owned by the node,
    /// under `okf:generator` [`GENERATOR`]), generated or not.
    pub summary_id: Option<String>,
}

impl Reading {
    /// Whether any of the three texts is generated.
    #[must_use]
    pub fn any(&self) -> bool {
        !self.fields.is_empty()
    }

    /// Whether `field` is generated.
    #[must_use]
    pub fn has(&self, field: GeneratedField) -> bool {
        self.fields.contains(&field)
    }

    /// The walk row's `generated` member this reading gives (`None` when
    /// no text is generated; an unknown staleness reads as not stale).
    #[must_use]
    pub fn walk_member(&self) -> Option<WalkGenerated> {
        self.any().then(|| WalkGenerated {
            fields: self.fields.clone(),
            stale: self.stale == Some(true),
        })
    }
}

/// A decimal revision as text, whether a row holds it as a number or text.
#[must_use]
pub fn revision_text(value: &Value) -> Option<String> {
    match value {
        Value::String(s) if crate::is_decimal(s) => Some(s.clone()),
        Value::Number(n) => n.as_u64().map(|n| n.to_string()),
        _ => None,
    }
}

/// `okf:source_content_id` of the node image, when well formed.
#[must_use]
pub fn source_doc(node: &Map<String, Value>) -> Option<SourceDoc> {
    let value = properties(node)?.get(SOURCE_NAME)?.as_object()?;
    Some(SourceDoc {
        entry_id: value.get("entry_id")?.as_str()?.to_owned(),
        revision: revision_text(value.get("revision")?)?,
    })
}

/// The one rule of *How a reader tells*, over a node image.
///
/// - `summary`: the image of the content the node's `okf:summary` names
///   (looked up by the caller from [`summary_ref`]), or `None` when it is
///   not at hand; it counts only when its `owner_node_id` is the node.
/// - `document_revision`: the current revision of the entry
///   `okf:source_content_id` names, or `None` when not known here.
#[must_use]
pub fn read_node(
    node: &Map<String, Value>,
    summary: Option<&Map<String, Value>>,
    document_revision: Option<&str>,
) -> Reading {
    let describe = is_describe(node);
    let node_id = node.get("id").and_then(Value::as_str);
    let reference = summary_ref(node).filter(|_| describe);
    // The node has a summary reference: generator and a content it owns.
    let owned = reference.as_ref().and_then(|(id, recorded)| {
        let content = summary?;
        let ok = content.get("id").and_then(Value::as_str) == Some(id.as_str())
            && node_id.is_some()
            && content.get("owner_node_id").and_then(Value::as_str) == node_id;
        ok.then(|| {
            let current = content.get("revision").and_then(revision_text);
            (id.clone(), recorded.is_some() && current == *recorded)
        })
    });
    let mut fields = Vec::new();
    if let Some((id, _)) = &owned {
        if node.get("description").is_some_and(Value::is_string)
            && node.get("description_source_id").and_then(Value::as_str) == Some(id.as_str())
        {
            fields.push(GeneratedField::Description);
        }
    }
    if owned.as_ref().is_some_and(|(_, current)| *current) {
        fields.push(GeneratedField::Summary);
    }
    let generated_title = properties(node)
        .and_then(|p| p.get(GENERATED_TITLE))
        .and_then(Value::as_str);
    if describe
        && generated_title.is_some()
        && node.get("title").and_then(Value::as_str) == generated_title
    {
        fields.push(GeneratedField::Title);
    }
    let summary_id = owned.map(|(id, _)| id);
    if fields.is_empty() {
        return Reading {
            summary_id,
            ..Reading::default()
        };
    }
    let source = source_doc(node);
    let stale = match (&source, document_revision) {
        (Some(source), Some(now)) => Some(source.revision != now),
        _ => None,
    };
    Reading {
        fields,
        stale,
        model: properties(node)
            .and_then(|p| p.get(MODEL_NAME))
            .and_then(Value::as_str)
            .map(str::to_owned),
        source,
        summary_id,
    }
}

/// Whether a content image is a person's note: its `generated_by` is null
/// or absent. A marked content is never listed as a note.
#[must_use]
pub fn is_note(content: &Map<String, Value>) -> bool {
    content.get(GENERATED_BY).is_none_or(Value::is_null)
}

/// Whether the node image names content `content_id` from a property's
/// typed reference or from `description_source_id`. A marked content no
/// reference names is generated text out of use.
#[must_use]
pub fn names_content(node: &Map<String, Value>, content_id: &str) -> bool {
    if node.get("description_source_id").and_then(Value::as_str) == Some(content_id) {
        return true;
    }
    properties(node).is_some_and(|p| {
        p.values().any(|v| {
            matches!(typed_ref(v), Ok(Some(r)) if r.entity_type == RefType::Content && r.id == content_id)
        })
    })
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
