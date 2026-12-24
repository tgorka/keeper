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
//!
//! [`admit_describe`] judges what a describe proposal may be made from: the
//! domain's own documents, and by one exception a recording's transcript.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::okf::{admits_source_kind, SOURCE_KIND};
use crate::value::{typed_ref, RefType};
use crate::vocabulary::{EntityType, Operation};
use crate::walk::{Generated as WalkGenerated, GeneratedField};
use crate::worker::{is_hex_digest, EventFrame};
use crate::{sha256_hex, Refusal};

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
/// `okf:source_content_id`, what a generated text was made from ([`MadeFrom`]).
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

/// The folder a generated text was written for, from what its members say. A
/// folder's own entry does not move when its members do, so it names no
/// revision.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SourceFolder {
    pub entry_id: String,
    /// [`members_digest`] of the folder when the text was made.
    pub members: String,
}

/// `okf:source_content_id`: one of its two shapes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum MadeFrom {
    Document(SourceDoc),
    Folder(SourceFolder),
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
    /// `Some(true)` when what the texts were made from is known now and is
    /// not what `okf:source_content_id` records; `None` when it is not known
    /// here or the node records no source of either shape.
    pub stale: Option<bool>,
    /// `okf:model` while any text is generated.
    pub model: Option<String>,
    /// `okf:source_content_id` while any text is generated.
    pub source: Option<MadeFrom>,
    /// The content the node's summary reference names (owned by the node,
    /// under `okf:generator` [`GENERATOR`]), generated or not.
    pub summary_id: Option<String>,
    /// Whether the generated texts come from a conversation: true only
    /// while any text is generated and the node carries the mark
    /// `keeper:source_kind`.
    pub conversation: bool,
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
            conversation: self.conversation,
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

/// `okf:source_content_id` of the node image, when it has one of the two
/// shapes: a `revision` or `members`, never neither or both.
#[must_use]
pub fn made_from(node: &Map<String, Value>) -> Option<MadeFrom> {
    let value = properties(node)?.get(SOURCE_NAME)?.as_object()?;
    let entry_id = value.get("entry_id")?.as_str()?.to_owned();
    match (value.get("revision"), value.get("members")) {
        (Some(revision), None) => Some(MadeFrom::Document(SourceDoc {
            entry_id,
            revision: revision_text(revision)?,
        })),
        (None, Some(members)) => Some(MadeFrom::Folder(SourceFolder {
            entry_id,
            members: members.as_str().filter(|m| is_hex_digest(m))?.to_owned(),
        })),
        _ => None,
    }
}

/// The document the node image's texts were made from, when it was one.
#[must_use]
pub fn source_doc(node: &Map<String, Value>) -> Option<SourceDoc> {
    match made_from(node)? {
        MadeFrom::Document(doc) => Some(doc),
        MadeFrom::Folder(_) => None,
    }
}

/// Whether the node image's texts were made from its members, so that
/// [`read_node`] needs their digest.
#[must_use]
pub fn is_from_members(node: &Map<String, Value>) -> bool {
    matches!(made_from(node), Some(MadeFrom::Folder(_)))
}

/// What a folder's members say, as `okf:source_content_id` records it: the
/// SHA-256, in hex, of one line `<node id> <SHA-256 of its description in
/// hex>\n` for each described member, by node id. `described` gives the id and
/// the description of each active node an active `contains` edge of the folder
/// leads to, once, in any order; one without a description is left out.
#[must_use]
pub fn members_digest<'a>(described: impl IntoIterator<Item = (&'a str, &'a str)>) -> String {
    let mut lines: Vec<String> = described
        .into_iter()
        .map(|(id, text)| format!("{id} {}\n", sha256_hex(text.as_bytes())))
        .collect();
    lines.sort_unstable();
    sha256_hex(lines.concat().as_bytes())
}

/// The one rule of *How a reader tells*, over a node image.
///
/// - `summary`: the image of the content the node's `okf:summary` names
///   (looked up by the caller from [`summary_ref`]), or `None` when it is
///   not at hand; it counts only when its `owner_node_id` is the node.
/// - `document_revision`: the current revision of the document
///   `okf:source_content_id` names, or `None` when not known here.
/// - `members`: [`members_digest`] of the folder now, for a node
///   [`is_from_members`], or `None` when not every member is known here.
#[must_use]
pub fn read_node(
    node: &Map<String, Value>,
    summary: Option<&Map<String, Value>>,
    document_revision: Option<&str>,
    members: Option<&str>,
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
    if title_is_generated(node) {
        fields.push(GeneratedField::Title);
    }
    let summary_id = owned.map(|(id, _)| id);
    if fields.is_empty() {
        return Reading {
            summary_id,
            ..Reading::default()
        };
    }
    let source = made_from(node);
    let stale = match &source {
        Some(MadeFrom::Document(doc)) => document_revision.map(|now| doc.revision != now),
        Some(MadeFrom::Folder(folder)) => members.map(|now| folder.members != now),
        None => None,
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
        conversation: from_conversation(node),
    }
}

/// Whether the node image's title is the generated one.
fn title_is_generated(node: &Map<String, Value>) -> bool {
    let generated = properties(node)
        .and_then(|p| p.get(GENERATED_TITLE))
        .and_then(Value::as_str);
    is_describe(node)
        && generated.is_some()
        && node.get("title").and_then(Value::as_str) == generated
}

/// Whether the node image carries the mark of a text from a conversation.
fn from_conversation(node: &Map<String, Value>) -> bool {
    properties(node)
        .and_then(|p| p.get(SOURCE_KIND))
        .is_some_and(admits_source_kind)
}

/// The folders whose content nothing is ever made from, by a drive path's
/// first segment.
const INBOXES: [&str; 2] = ["inbox", "00-inbox"];
/// A recording session's transcript file names, as keeper's transcription
/// writes them.
const TRANSCRIPTS: [&str; 2] = ["transcript.json", "transcript.md"];
/// What a single media file's transcript adds to the media's full name.
const TRANSCRIPT_SUFFIXES: [&str; 2] = [".transcript.json", ".transcript.md"];

/// The node a describe proposal is for, as [`admit_describe`]'s caller
/// knows it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Described<'a> {
    /// The path of the node's file or folder, relative to its drive.
    pub path: &'a str,
    /// Whether it is a recording: a folder that directly holds
    /// `manifest.json`, or a `recording.json` whose `schema` is
    /// `keeper.recording.v1`.
    pub recording: bool,
}

/// The entry the proposal's `okf:source_content_id` names, as
/// [`admit_describe`]'s caller knows it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Source<'a> {
    /// The entry's path, relative to the drive.
    pub path: &'a str,
    /// Whether it lies under the drive's untrusted globs.
    pub outside: bool,
    /// Whether it carries a source label.
    pub labelled: bool,
}

/// Judge what a describe proposal was made from. `before` and `after` are
/// the node's images around the change: judging the image, not the
/// operations, catches a mark or a generated title left from an earlier
/// text.
///
/// Every fact is the caller's to establish, and none is checked here: the
/// paths, [`Described::recording`], [`Source::outside`],
/// [`Source::labelled`], and that `source` is the entry
/// `okf:source_content_id` names. Whether a text may replace the one that
/// stands is not judged either: a person's text wins (INV-3).
///
/// In order:
/// 1. nothing is made from a labelled source, nor from or for anything in
///    the inbox;
/// 2. a recording may be described from its own transcript, inside the
///    untrusted globs or not: `after` carries the mark, the title is as in
///    `before` and was not generated there (it would lose its marker and read
///    as a person's), no `okf:generated_title` stands, and no text generated
///    from another source, which the mark would cover too, still stands;
/// 3. any other source is neither outside content nor a transcript, the node
///    is no transcript's own, `after` holds no `keeper:source_kind`, whatever
///    its value, and no text the mark covered in `before` still stands.
///
/// The images cannot say whether the operation itself sets the mark. It
/// must, also when the mark stands already, so that a reviewer reads it in
/// the proposal; that check is the caller's. Nor can they say whether a person
/// rewrote the summary: its reference stays as it was, so such a summary counts
/// as standing and the proposal is refused.
///
/// # Errors
///
/// [`Refusal::InvalidChange`], the bare code.
pub fn admit_describe(
    described: &Described<'_>,
    source: &Source<'_>,
    before: &Map<String, Value>,
    after: &Map<String, Value>,
) -> Result<(), Refusal> {
    let holds = |name| properties(after).is_some_and(|p| p.contains_key(name));
    let admitted = if source.labelled || in_inbox(source.path) || in_inbox(described.path) {
        false
    } else if described.recording && is_transcript_of(described.path, source.path) {
        from_conversation(after)
            && after.get("title") == before.get("title")
            && !holds(GENERATED_TITLE)
            && !title_is_generated(before)
            && (from_conversation(before) || !keeps_generated_text(before, after))
    } else {
        !source.outside
            && !is_transcript(file_name(source.path))
            && !is_transcript(file_name(described.path))
            && !holds(SOURCE_KIND)
            && !(from_conversation(before) && keeps_generated_text(before, after))
    };
    if admitted {
        Ok(())
    } else {
        Err(Refusal::InvalidChange)
    }
}

/// Whether a generated text of `before` stands unchanged in `after`: a
/// description whose source is the summary's content, or the summary at the
/// same recorded revision.
fn keeps_generated_text(before: &Map<String, Value>, after: &Map<String, Value>) -> bool {
    let Some((id, _)) = summary_ref(before).filter(|_| is_describe(before)) else {
        return false;
    };
    let summary = |node| properties(node).and_then(|p| p.get(SUMMARY));
    let described = before.get("description").is_some_and(Value::is_string)
        && before.get("description_source_id").and_then(Value::as_str) == Some(id.as_str());
    (described && before.get("description") == after.get("description"))
        || summary(before) == summary(after)
}

fn in_inbox(path: &str) -> bool {
    path.split('/')
        .next()
        .is_some_and(|first| INBOXES.contains(&first))
}

fn file_name(path: &str) -> &str {
    path.rsplit_once('/').map_or(path, |(_, name)| name)
}

/// Whether a file of this name is a transcript.
fn is_transcript(name: &str) -> bool {
    TRANSCRIPTS.contains(&name)
        || TRANSCRIPT_SUFFIXES.iter().any(|suffix| {
            name.strip_suffix(suffix)
                .is_some_and(|media| !media.is_empty())
        })
}

/// Whether `path` is a transcript directly in `folder`.
fn is_transcript_of(folder: &str, path: &str) -> bool {
    path.rsplit_once('/')
        .is_some_and(|(parent, name)| parent == folder && is_transcript(name))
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
