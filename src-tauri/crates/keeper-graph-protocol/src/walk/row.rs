//! The rows of a walking-read page (story 117.5): the edge walked, the node reached, and what the
//! node's row withholds. [`parse_row`] admits exactly the shapes keeper-hq's server answers.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use super::{HAS_TAG, MAX_DESCRIPTION_BYTES, MAX_TAGS, OUTLINE_DEPTH};
use crate::vocabulary::stored_edge_type;
use crate::Refusal;

fn present<'de, D, T>(d: D) -> Result<Option<T>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    T::deserialize(d).map(Some)
}

fn required<'de, D, T>(d: D) -> Result<T, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    T::deserialize(d)
}

/// Direction of a walked edge relative to the traversal origin.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EdgeDirection {
    /// Edge pointing into the origin node.
    In,
    /// Edge pointing out from the origin node.
    Out,
}

/// Edge metadata carried on a walking-read row.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WalkEdge {
    /// Non-empty identifier of the edge.
    pub id: String,
    /// Stored edge type or `HAS_TAG`.
    #[serde(rename = "type")]
    pub edge_type: String,
    /// Traversal direction across the edge.
    pub direction: EdgeDirection,
    /// Optional ordering key for `contains` edges.
    #[serde(deserialize_with = "required")]
    pub order_key: Option<String>,
    /// Optional predicate for edges other than `contains` and `HAS_TAG`.
    #[serde(
        rename = "okf:predicate",
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub predicate: Option<String>,
}

/// Lifecycle state of an entry-backed node.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum EntryLifecycle {
    /// Entry is live.
    Live,
    /// Entry has been deleted.
    Deleted,
}

/// Reason a resource entry's location fields are withheld.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Withheld {
    /// Entry lies outside the content root.
    #[serde(rename = "outside content")]
    OutsideContent,
    /// Caller lacks permission to read the entry's location.
    #[serde(rename = "not readable by you")]
    NotReadable,
}

/// External locator carried by a non-internal resource node.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Locator {
    /// Locator scheme kind.
    pub kind: String,
    /// Locator text value.
    pub locator: String,
}

/// Node projection carried on a walking-read row.
#[allow(clippy::option_option)]
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WalkNode {
    /// Non-empty identifier of the node.
    pub id: String,
    /// Stored node kind or `Tag`.
    pub kind: String,
    /// Optional node title.
    #[serde(deserialize_with = "required")]
    pub title: Option<String>,
    /// Optional node description, bounded by `MAX_DESCRIPTION_BYTES`.
    #[serde(deserialize_with = "required")]
    pub description: Option<String>,
    /// Whether the description was truncated.
    pub cut: bool,
    /// Projected tag names, bounded by `MAX_TAGS`.
    pub tags: Vec<String>,
    /// Whether additional tags exist beyond `MAX_TAGS`.
    pub more: bool,
    /// Optional `okf:importance` numeric value.
    #[serde(rename = "okf:importance", deserialize_with = "required")]
    pub importance: Option<serde_json::Number>,
    /// Concept-only `okf:type` value.
    #[serde(
        rename = "okf:type",
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub okf_type: Option<Option<String>>,
    /// Collection-only indicator of whether the collection has members.
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub has_members: Option<bool>,
    /// External-resource locator payload.
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub locator: Option<Locator>,
    /// Entry identifier for collections and entry-backed resources.
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub entry: Option<Option<String>>,
    /// Entry lifecycle for collections and entry-backed resources.
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub lifecycle: Option<Option<EntryLifecycle>>,
    /// Drive name for entry-backed resources.
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub drive: Option<Option<String>>,
    /// Path within the drive for entry-backed resources.
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub path: Option<Option<String>>,
    /// Withholding reason for entry-backed resources.
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub withheld: Option<Option<Withheld>>,
}

/// Single row returned by an outline or neighbours walking read.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WalkRow {
    /// Traversal depth for outline rows; absent for neighbours rows.
    #[serde(
        default,
        deserialize_with = "present",
        skip_serializing_if = "Option::is_none"
    )]
    pub depth: Option<u32>,
    /// Traversed edge for this row.
    pub edge: WalkEdge,
    /// Reached node for this row.
    pub node: WalkNode,
    /// Whether this node was already visited earlier in an outline walk.
    pub repeat: bool,
}

impl WalkRow {
    /// Validates this row against the 117.5 walk row contract.
    ///
    /// # Errors
    ///
    /// Returns [`Refusal::InvalidChange`] if any row invariant is violated.
    pub fn validate(&self) -> Result<(), Refusal> {
        validate_ids_and_kind(self)?;
        validate_common_node(&self.node)?;
        validate_edge(&self.edge)?;
        validate_row_shape(self)?;
        match self.node.kind.as_str() {
            "Tag" => validate_tag(&self.node),
            "Concept" => validate_concept(&self.node),
            "Collection" => validate_collection(&self.node),
            "Resource" => validate_resource(&self.node),
            _ => validate_other_node(&self.node),
        }
    }
}

/// Parses and validates a JSON object as a walking-read row.
///
/// # Errors
///
/// Returns [`Refusal::InvalidChange`] if deserialization or validation fails.
pub fn parse_row(row: &Map<String, Value>) -> Result<WalkRow, Refusal> {
    let parsed: WalkRow =
        serde_json::from_value(Value::Object(row.clone())).map_err(|_| Refusal::InvalidChange)?;
    parsed.validate()?;
    Ok(parsed)
}

fn validate_ids_and_kind(row: &WalkRow) -> Result<(), Refusal> {
    if row.edge.id.is_empty() || row.node.id.is_empty() {
        return Err(Refusal::InvalidChange);
    }
    if row.node.kind != "Tag" {
        crate::vocabulary::stored_node_kind(&row.node.kind)?;
    }
    Ok(())
}

fn validate_common_node(node: &WalkNode) -> Result<(), Refusal> {
    if node.tags.len() > MAX_TAGS || (node.more && node.tags.len() != MAX_TAGS) {
        return Err(Refusal::InvalidChange);
    }
    if let Some(desc) = &node.description {
        if desc.len() > MAX_DESCRIPTION_BYTES {
            return Err(Refusal::InvalidChange);
        }
    } else if node.cut {
        return Err(Refusal::InvalidChange);
    }
    Ok(())
}

fn validate_edge(edge: &WalkEdge) -> Result<(), Refusal> {
    if edge.edge_type != HAS_TAG {
        stored_edge_type(&edge.edge_type)?;
    }
    if edge.order_key.is_some() && edge.edge_type != "contains" {
        return Err(Refusal::InvalidChange);
    }
    if edge.predicate.is_some() && (edge.edge_type == "contains" || edge.edge_type == HAS_TAG) {
        return Err(Refusal::InvalidChange);
    }
    Ok(())
}

fn validate_row_shape(row: &WalkRow) -> Result<(), Refusal> {
    if let Some(depth) = row.depth {
        if !OUTLINE_DEPTH.contains(&depth)
            || row.edge.edge_type != "contains"
            || row.edge.direction != EdgeDirection::Out
        {
            return Err(Refusal::InvalidChange);
        }
    } else if row.repeat {
        return Err(Refusal::InvalidChange);
    }
    let is_has_tag_out = row.edge.edge_type == HAS_TAG && row.edge.direction == EdgeDirection::Out;
    if is_has_tag_out != (row.node.kind == "Tag") {
        return Err(Refusal::InvalidChange);
    }
    Ok(())
}

fn has_any_extra_key(node: &WalkNode) -> bool {
    node.okf_type.is_some()
        || node.has_members.is_some()
        || node.locator.is_some()
        || node.entry.is_some()
        || node.lifecycle.is_some()
        || node.drive.is_some()
        || node.path.is_some()
        || node.withheld.is_some()
}

fn validate_tag(node: &WalkNode) -> Result<(), Refusal> {
    if has_any_extra_key(node)
        || node.description.is_some()
        || !node.tags.is_empty()
        || node.more
        || node.importance.is_some()
    {
        return Err(Refusal::InvalidChange);
    }
    Ok(())
}

fn validate_concept(node: &WalkNode) -> Result<(), Refusal> {
    if node.okf_type.is_none()
        || node.has_members.is_some()
        || node.locator.is_some()
        || node.entry.is_some()
        || node.lifecycle.is_some()
        || node.drive.is_some()
        || node.path.is_some()
        || node.withheld.is_some()
    {
        return Err(Refusal::InvalidChange);
    }
    Ok(())
}

fn validate_collection(node: &WalkNode) -> Result<(), Refusal> {
    if node.okf_type.is_some()
        || node.locator.is_some()
        || node.drive.is_some()
        || node.path.is_some()
        || node.withheld.is_some()
    {
        return Err(Refusal::InvalidChange);
    }
    let (Some(_), Some(entry), Some(lifecycle)) = (node.has_members, &node.entry, &node.lifecycle)
    else {
        return Err(Refusal::InvalidChange);
    };
    if entry.is_none() && lifecycle.is_some() {
        return Err(Refusal::InvalidChange);
    }
    Ok(())
}

fn validate_resource(node: &WalkNode) -> Result<(), Refusal> {
    if node.okf_type.is_some() || node.has_members.is_some() {
        return Err(Refusal::InvalidChange);
    }
    let has_entry_key = node.entry.is_some()
        || node.lifecycle.is_some()
        || node.drive.is_some()
        || node.path.is_some()
        || node.withheld.is_some();
    if let Some(locator) = &node.locator {
        if has_entry_key {
            return Err(Refusal::InvalidChange);
        }
        return validate_external_locator(locator);
    }
    if !has_entry_key {
        return Ok(());
    }
    validate_resource_entry(node)
}

fn validate_external_locator(locator: &Locator) -> Result<(), Refusal> {
    if locator.kind == "internal" || !crate::locator::KINDS.contains(&locator.kind.as_str()) {
        return Err(Refusal::InvalidChange);
    }
    crate::locator::check_text(&locator.locator)
}

fn validate_resource_entry(node: &WalkNode) -> Result<(), Refusal> {
    let (Some(entry), Some(lifecycle), Some(drive), Some(path), Some(withheld)) = (
        &node.entry,
        &node.lifecycle,
        &node.drive,
        &node.path,
        &node.withheld,
    ) else {
        return Err(Refusal::InvalidChange);
    };
    if !entry.as_deref().is_some_and(|id| !id.is_empty()) {
        return Err(Refusal::InvalidChange);
    }
    match *withheld {
        Some(Withheld::NotReadable) => {
            if drive.is_some() || path.is_some() {
                return Err(Refusal::InvalidChange);
            }
        }
        Some(Withheld::OutsideContent) => {
            if drive.is_some() || path.is_some() || lifecycle.is_none() {
                return Err(Refusal::InvalidChange);
            }
        }
        None => match *lifecycle {
            Some(EntryLifecycle::Live) => {
                if drive.is_none() || path.is_none() {
                    return Err(Refusal::InvalidChange);
                }
            }
            Some(EntryLifecycle::Deleted) => {
                if drive.is_some() || path.is_some() {
                    return Err(Refusal::InvalidChange);
                }
            }
            None => return Err(Refusal::InvalidChange),
        },
    }
    Ok(())
}

fn validate_other_node(node: &WalkNode) -> Result<(), Refusal> {
    if has_any_extra_key(node) {
        return Err(Refusal::InvalidChange);
    }
    Ok(())
}
