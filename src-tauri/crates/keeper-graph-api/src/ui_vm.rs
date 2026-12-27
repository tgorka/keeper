//! keeper's own Graph view, node panel and structure view (the graph of a
//! domain this device holds, read from its local replica): the view models
//! the webview renders and the edits it asks for. Every decision and every
//! sentence is `keeper-graph`'s (`ui`); these are data only.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::{GraphRiverPriority, GraphStoneMode};

/// A node as another view names it: in a connection, a search result, the
/// structure view or a collection.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct GraphNodeRefVm {
    pub id: String,
    pub kind: String,
    pub title: String,
    /// `active` or `archived`.
    pub lifecycle: String,
    /// Created by an edit of this device that has not reached the server
    /// yet: shown as waiting, never as accepted graph data.
    pub pending: bool,
}

/// How a property's value is shown and edited.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum GraphValueKind {
    Text,
    Number,
    Boolean,
    /// A list, an object, a typed reference or null: shown, removable, not
    /// edited here.
    Structured,
}

/// One property of a node.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct GraphPropertyVm {
    pub key: String,
    /// The value as the panel shows it (text as is, anything else as JSON).
    pub display: String,
    pub value_kind: GraphValueKind,
    /// Whether a person may change its value here.
    pub editable: bool,
    /// Whether a person may remove it here.
    pub removable: bool,
    /// Why not, when it is neither.
    pub reason: Option<String>,
    /// `setting` or `removing` while an edit of this device waits to sync.
    pub pending: Option<String>,
}

/// One tag of a node.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct GraphTagVm {
    /// The canonical text.
    pub text: String,
    pub label: Option<String>,
    /// `adding` or `removing` while an edit of this device waits to sync.
    pub pending: Option<String>,
}

/// One connection of a node: an edge, seen from the node.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct GraphConnectionVm {
    pub edge_id: String,
    pub relation: String,
    /// `out` (this node → other) or `in` (other → this node).
    pub direction: String,
    pub other: GraphNodeRefVm,
    /// `active` or `archived`.
    pub lifecycle: String,
    /// `adding`, `archiving` or `restoring` while an edit of this device
    /// waits to sync.
    pub pending: Option<String>,
}

/// A file or folder of a drive that this node stands for.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct GraphFileVm {
    pub entry_id: String,
    /// Where it is (`<drive>/<path>`), or why that is not known here.
    pub place: String,
    /// The drive's name, when the entry is known here.
    pub drive: Option<String>,
    /// Its drive-relative path, when the entry is known here.
    pub path: Option<String>,
    /// The drive-relative folder holding it (`""` at the drive's top), the
    /// folder Files opens to show it, when the entry is known here.
    pub folder: Option<String>,
}

/// One edit of this device, kept in the domain's graph queue until the
/// server resolves it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct GraphIntentVm {
    pub request_id: String,
    /// What the edit does, when this device still knows (an edit resolved
    /// before keeper restarted keeps only its outcome).
    pub summary: Option<String>,
    /// The queue's state name (`queued`, `submitting`, `accepted`, …).
    pub state: String,
    /// Whether the server resolved it (or it ended on this device).
    pub resolved: bool,
    /// `waiting`, `saved`, `proposed`, `conflict` or `refused`.
    pub tone: String,
    /// What became of it, in a sentence.
    pub sentence: String,
    /// The nodes it names.
    pub nodes: Vec<String>,
}

/// A node as the node panel shows it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct GraphNodeVm {
    pub domain: String,
    pub id: String,
    pub kind: String,
    pub title: String,
    pub description: Option<String>,
    /// The title is a model's (`okf.describe`), by the contract's one rule.
    pub title_generated: bool,
    pub description_generated: bool,
    /// `active` or `archived`.
    pub lifecycle: String,
    /// The node this one was merged into: read-only, the survivor is named.
    pub merged_into: Option<GraphNodeRefVm>,
    /// The accepted revision (`null` for a node only an edit waiting to
    /// sync creates).
    pub revision: Option<String>,
    /// Created by an edit of this device that waits to sync.
    pub pending: bool,
    pub properties: Vec<GraphPropertyVm>,
    pub tags: Vec<GraphTagVm>,
    pub connections: Vec<GraphConnectionVm>,
    /// When the node has more connections than are listed: how many, worded.
    pub connections_sentence: Option<String>,
    pub files: Vec<GraphFileVm>,
    /// This device's edits of it that wait to sync, or resolved and not
    /// yet dismissed.
    pub intents: Vec<GraphIntentVm>,
    /// Whether a person may edit it here.
    pub editable: bool,
    /// Why not, when not.
    pub read_only_reason: Option<String>,
}

/// What the panel shows for an id or an entry: the node, or the sentence
/// of why there is none.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct GraphNodeAnswerVm {
    pub domain: String,
    pub node: Option<GraphNodeVm>,
    /// When there is no node: why (not in the graph, the graph not here
    /// yet, the domain not held, …).
    pub sentence: Option<String>,
    /// For an entry without a node: the entry, which a node can be made for.
    pub create_for_entry: Option<String>,
    /// The title a node made for the entry takes (the file's name).
    pub create_title: Option<String>,
    /// For an entry whose node is archived: that node, to restore.
    pub archived_node: Option<GraphNodeRefVm>,
    /// Why this device's edits of the domain cannot be read now (the
    /// domain's graph locked, the queue unreadable): none is shown as
    /// waiting and none can be made until then.
    pub queue_sentence: Option<String>,
}

/// One edge of the structure view.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct GraphStructureEdgeVm {
    pub id: String,
    pub from: String,
    pub to: String,
    pub relation: String,
    pub pending: bool,
}

/// A node of the structure view, with its distance from the focus.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct GraphStructureNodeVm {
    pub node: GraphNodeRefVm,
    pub depth: u32,
}

/// The neighbourhood around a focused node.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct GraphNeighbourhoodVm {
    pub domain: String,
    pub focus: String,
    pub depth: u32,
    pub nodes: Vec<GraphStructureNodeVm>,
    pub edges: Vec<GraphStructureEdgeVm>,
    /// More nodes are near than the limit shows.
    pub truncated: bool,
    /// Why it is empty or cut, when it is.
    pub sentence: Option<String>,
    /// The kinds shown, for the legend, in first-seen order.
    pub kinds: Vec<String>,
}

/// A member of a collection, or a top-level collection.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct GraphCollectionItemVm {
    pub node: GraphNodeRefVm,
    /// How many members it contains (0 for a leaf).
    pub members: u32,
}

/// One level of the `contains` hierarchy.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct GraphCollectionsVm {
    pub domain: String,
    pub parent: Option<GraphNodeRefVm>,
    pub items: Vec<GraphCollectionItemVm>,
    pub truncated: bool,
    pub sentence: Option<String>,
}

/// A tag offered while typing.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct GraphTagSuggestionVm {
    pub text: String,
    pub label: Option<String>,
    pub uses: u32,
}

/// What a field asks suggestions for.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum GraphSuggestField {
    Nodes,
    Tags,
    Relations,
    PropertyKeys,
}

/// What a field offers while a person types.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct GraphSuggestionsVm {
    pub nodes: Vec<GraphNodeRefVm>,
    pub tags: Vec<GraphTagSuggestionVm>,
    pub relations: Vec<String>,
    pub property_keys: Vec<String>,
    /// What the typed text becomes (a tag's canonical text), or why it
    /// cannot be used (`None` while nothing is typed).
    pub preview: Option<String>,
    /// Whether the typed text may be used as it is: a new tag, relation,
    /// key or node title ("Create …").
    pub can_create: bool,
}

/// Where a connection's other end is: an existing node or one the same
/// edit creates.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(tag = "kind", rename_all = "snake_case")]
#[ts(export)]
pub enum GraphTargetVm {
    Existing {
        id: String,
    },
    New {
        title: String,
        node_kind: String,
        /// The web page, or where the domain takes one the place in a
        /// program, it stands for (D-83, D-93): a `Resource` held by a
        /// collection has one, and nothing else.
        #[serde(default)]
        #[schemars(with = "String")]
        #[ts(optional)]
        address: Option<String>,
    },
}

/// A value typed into the properties editor.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(tag = "kind", content = "value", rename_all = "snake_case")]
#[ts(export)]
pub enum GraphValueInput {
    Text(String),
    /// As typed; Rust reads the number.
    Number(String),
    Boolean(bool),
}

/// What a node says of the file it stands for, as far as filing writes it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[ts(export)]
pub struct GraphSaidVm {
    #[serde(default)]
    #[ts(optional)]
    pub title: Option<String>,
    #[serde(default)]
    #[ts(optional)]
    pub description: Option<String>,
    pub tags: Vec<String>,
    /// The profile's `okf:` properties a text gives.
    #[ts(type = "Record<string, unknown>")]
    pub properties: serde_json::Map<String, serde_json::Value>,
}

/// What a person said of a note they made, whose file is its text alone.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[ts(export)]
pub struct GraphNoteSaidVm {
    #[serde(default)]
    #[ts(optional)]
    pub title: Option<String>,
    #[serde(default)]
    #[ts(optional)]
    pub description: Option<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    /// It came from quick capture.
    #[serde(default)]
    pub captured: bool,
    /// The template it was made from: its path in the vault, and its id.
    #[serde(default)]
    #[ts(optional)]
    pub from_template: Option<String>,
    #[serde(default)]
    #[ts(optional)]
    pub from_template_id: Option<String>,
}

/// What filing an item changed of its node: kept by whoever may take it back,
/// until then, and nowhere else. The catalogue says no more of it than that it
/// is there (B3): it is handed back as it came, and by keeper's window alone.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[ts(export)]
pub struct GraphFiledVm {
    /// What the node said before. No title: filing made the node.
    pub was: GraphSaidVm,
    /// What its text gave it.
    pub gave: GraphSaidVm,
    /// The collections it was meant for, by node.
    pub targets: Vec<String>,
    /// The edges made with it, by edge: its place, and the links its text gave.
    pub made: Vec<String>,
    /// The links it had already, by edge.
    pub had: Vec<String>,
}

/// One edit a person asks for. Every precondition (revisions) is read by
/// Rust from the replica; the webview never sends one. `graph.edit` takes
/// it as its input's `edit` (RJ/AD-3).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(tag = "kind", rename_all = "snake_case")]
#[ts(export)]
pub enum GraphEditVm {
    SetTitle {
        node_id: String,
        title: String,
    },
    SetDescription {
        node_id: String,
        description: Option<String>,
    },
    SetProperty {
        node_id: String,
        key: String,
        value: GraphValueInput,
    },
    RemoveProperty {
        node_id: String,
        key: String,
    },
    AddTag {
        node_id: String,
        tag: String,
    },
    RemoveTag {
        node_id: String,
        tag: String,
    },
    Connect {
        node_id: String,
        relation: String,
        outgoing: bool,
        target: GraphTargetVm,
    },
    ArchiveConnection {
        edge_id: String,
    },
    RestoreConnection {
        edge_id: String,
    },
    CreateNode {
        title: String,
        node_kind: String,
    },
    ArchiveNode {
        node_id: String,
    },
    RestoreNode {
        node_id: String,
    },
    /// A node for a file or folder entry that has none: a file's
    /// `Resource`, a folder's `Collection` (by the manifest's kind).
    CreateEntryNode {
        entry_id: String,
        title: String,
    },
    /// A node's priority (D-54): its `keeper:priority` written as 20 (high),
    /// 50 (normal) or 80 (low). A number already in that band stays.
    SetPriority {
        node_id: String,
        priority: GraphRiverPriority,
    },
    /// A collection's view (RJ/AD-5): the fields given merged into its
    /// `okf:extra.keeper.view`, every other key of `okf:extra` left as it is.
    SetView {
        node_id: String,
        #[serde(default)]
        #[ts(optional)]
        mode: Option<GraphStoneMode>,
        /// 1 to `graphRiverMaxRows`.
        #[serde(default)]
        #[ts(optional)]
        rows: Option<u32>,
        /// `updated`, `date`, `title`, `order` or a property key.
        #[serde(default)]
        #[ts(optional)]
        sort: Option<String>,
    },
    /// A file or folder put on a drive, placed on the map in one change: its
    /// node (and one for each folder above it that has none), held by the
    /// `contains` edge its path gives, in the order its name gives. `text` is
    /// a document's own words, read for its title, description, tags,
    /// properties and links. A node archived with the entry is restored.
    /// `target` is the collection an item in `inbox` is meant for: tied to it
    /// by `keeper:target` in the same change. `written` says that `text` was
    /// begun in keeper's own editor and that the file holds nothing else: its
    /// new node gets `keeper:written`, by the rules of D-59, and none where
    /// one of them fails.
    AddEntry {
        entry_id: String,
        #[serde(default)]
        #[ts(optional)]
        text: Option<String>,
        #[serde(default)]
        #[ts(optional)]
        target: Option<String>,
        #[serde(default)]
        #[ts(optional)]
        written: Option<bool>,
        /// What the person said of the file where its text does not: a note
        /// made in keeper's notes is its text alone. It goes before what the
        /// text says, in `inbox` too; on a node that is there already it goes
        /// over no more than the file gave it. The schema says no more than an
        /// object: only keeper's own window may send it, and what every caller
        /// reads of this operation has a budget.
        #[serde(default)]
        #[schemars(with = "Option<serde_json::Map<String, serde_json::Value>>")]
        #[ts(optional)]
        said: Option<GraphNoteSaidVm>,
    },
    /// A file or folder moved on its drive: its node held by the collection
    /// its path gives now, and by no other folder of the drive. Every other
    /// edge of it stays, its `keeper:target` among them.
    HoldEntry {
        node_id: String,
    },
    /// An item of `inbox` filed: its file was moved on its drive into the
    /// folder `folder`, by entry; without it, to wherever it lies now. In one change its node is held there and by
    /// no other folder, its `keeper:target` edges are archived, and it loses
    /// the mark of outside content, unless the folder is a zone of that too.
    /// Then its text says what it is (title, description, tags, properties,
    /// links), but never over what a person gave the node. `named` is the name
    /// the file had in `inbox`, where filing gave it another. The answer's
    /// `filed` is what [`GraphEditVm::UnfileEntry`] takes back.
    FileEntry {
        entry_id: String,
        #[serde(default)]
        #[ts(optional)]
        folder: Option<String>,
        #[serde(default)]
        #[ts(optional)]
        named: Option<String>,
    },
    /// A filing taken back: the file was moved into the folder `folder` of
    /// `inbox` again. Its node is held there, meant for the place it was meant
    /// for, and outside content; what filing or a later save wrote on it from
    /// the text goes, and what a person wrote since stays. Without `filed`
    /// nobody knows what filing changed: all that the text says goes, and the
    /// place it was meant for is the one it last had. It never sets
    /// `keeper:written`.
    UnfileEntry {
        entry_id: String,
        folder: String,
        #[serde(default)]
        #[schemars(with = "serde_json::Value")]
        #[ts(optional)]
        filed: Option<Box<GraphFiledVm>>,
    },
    /// A document saved over `before`: what its text says of itself now
    /// (title, description, tags, properties, links), written where its node
    /// still holds what the file said before.
    SyncDocument {
        node_id: String,
        before: String,
        text: String,
    },
    /// What a person says of a document, in one change: the members given, and
    /// of its tags those that come and those that go. What the node says
    /// already is no change.
    SetFields {
        node_id: String,
        #[serde(default)]
        #[ts(optional)]
        title: Option<String>,
        /// Empty takes it away.
        #[serde(default)]
        #[ts(optional)]
        description: Option<String>,
        #[serde(default)]
        add_tags: Vec<String>,
        #[serde(default)]
        remove_tags: Vec<String>,
    },
    /// A node taken off the map with everything only it holds: what a
    /// deleted folder leaves. A member another collection holds, or whose
    /// file now lives elsewhere, stays.
    ArchiveTree {
        node_id: String,
    },
    /// A topic made (graph-modules 8.3, D-71): its collection, held by
    /// `parent`, the wiki or a topic of one level.
    AddTopic {
        parent: String,
        title: String,
        /// One sentence on what it is about.
        #[serde(default)]
        #[ts(optional)]
        description: Option<String>,
        /// The tag it defines, all of it, one level below its parent's;
        /// without one, the parent's tag and the title.
        #[serde(default)]
        #[ts(optional)]
        tag: Option<String>,
        /// 0 to 99, lower first.
        #[serde(default)]
        #[ts(optional)]
        priority: Option<u8>,
    },
    /// A page moved from one topic to another by its tags alone: `from`, or
    /// the one tag below it that the page has, goes and `to` comes. No file,
    /// folder or edge of it changes.
    MoveTopic {
        node_id: String,
        from: String,
        to: String,
    },
    /// The rules of a place (graph-modules E06 S5, D-92): what the person tells
    /// whoever works there, whole, as one `Guidance` node scoped to it alone.
    /// Blank takes them away: the node is archived, and the same edit with its
    /// text brings it back. `before` is what they said when they were read:
    /// another text there now is not written over. `graph.set_rules` asks for
    /// it and describes it; what every caller reads of `graph.edit` has no room
    /// left for it.
    #[schemars(skip)]
    SetRules {
        node_id: String,
        rules: String,
        #[serde(default)]
        #[ts(optional)]
        before: Option<String>,
    },
}

/// What a person says of the versions of a file and of its variants (D-90):
/// `graph.edit_version` takes it as its input's `edit`. An operation of its own,
/// for what an agent reads of `graph.edit` has no room for more.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(tag = "kind", rename_all = "snake_case")]
#[ts(export)]
pub enum GraphVersionEditVm {
    /// A name for a version of the file `entry_id`, at the revision that
    /// `files.versions` names it by: given, or put in the place of the name that
    /// stands there; without `name` that one is taken away. No other name of the
    /// file changes, and a file without a node gets one where it lies.
    Name {
        entry_id: String,
        revision: String,
        /// 1 to 60 characters, and no other version of the file has it.
        #[serde(default)]
        #[ts(optional)]
        name: Option<String>,
    },
    /// The new file `entry_id` was made from the file of the node `of`: placed on
    /// the map, its node tied by `keeper:variant_of` to that one, or, where that
    /// one is a variant itself, to its main file.
    Variant { entry_id: String, of: String },
}

impl GraphVersionEditVm {
    /// `edit` decoded strictly, as [`GraphEditVm::strict`].
    ///
    /// # Errors
    ///
    /// Why `edit` is not one.
    pub fn strict(edit: &serde_json::Value) -> Result<Self, String> {
        strictly(edit)
    }
}

/// `edit` decoded, and refused where a member of it is not one of its kind's.
fn strictly<T: Serialize + serde::de::DeserializeOwned>(
    edit: &serde_json::Value,
) -> Result<T, String> {
    let decoded: T = serde_json::from_value(edit.clone()).map_err(|e| e.to_string())?;
    let again = serde_json::to_value(&decoded).map_err(|e| e.to_string())?;
    match unknown_member(edit, &again, "") {
        Some(at) => Err(format!("unknown field `{at}`")),
        None => Ok(decoded),
    }
}

impl GraphEditVm {
    /// `edit` decoded strictly: an edit whose members, or its target's or
    /// value's, are not exactly some of its kind's is refused (serde's
    /// `deny_unknown_fields`, which ts-rs cannot read on an enum). The
    /// error names what is wrong.
    ///
    /// # Errors
    ///
    /// Why `edit` is not an edit.
    pub fn strict(edit: &serde_json::Value) -> Result<Self, String> {
        strictly(edit)
    }
}

/// The first member of `given` (an object, at any depth) that `known`, the
/// same value decoded and written again, does not have.
fn unknown_member(
    given: &serde_json::Value,
    known: &serde_json::Value,
    at: &str,
) -> Option<String> {
    let (serde_json::Value::Object(given), serde_json::Value::Object(known)) = (given, known)
    else {
        return None;
    };
    given.iter().find_map(|(key, value)| {
        let path = if at.is_empty() {
            key.clone()
        } else {
            format!("{at}.{key}")
        };
        match known.get(key) {
            None => Some(path),
            Some(again) => unknown_member(value, again, &path),
        }
    })
}

/// What an edit came to at once: kept to sync (with its request id), or
/// refused before anything was kept.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct GraphEditResultVm {
    pub kept: bool,
    pub request_id: Option<String>,
    pub sentence: String,
    /// The node the edit created, when it made one.
    pub created_node: Option<String>,
}

/// A domain's edits waiting to sync, and the ones resolved and not yet
/// dismissed.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct GraphPendingVm {
    pub domain: String,
    /// How many edits wait to reach the server.
    pub waiting: u32,
    /// The count worded ("2 edits waiting to sync"), `None` at zero.
    pub caption: Option<String>,
    pub intents: Vec<GraphIntentVm>,
    /// Why the queue cannot be read now (the domain's graph is locked).
    pub sentence: Option<String>,
}

/// A domain's graph edits as the Sync pane's domain row says them.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct GraphSyncLineVm {
    /// How many graph edits wait to reach the server.
    pub waiting: u32,
    /// The count worded for Sync ("2 graph edits waiting to sync"), `None`
    /// at zero.
    pub caption: Option<String>,
    /// Why the domain's graph queue cannot be read (it is locked).
    pub locked: Option<String>,
}

/// A domain the Graph view can show.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct GraphDomainVm {
    pub domain: String,
    /// Whether its graph rows are on this device.
    pub ready: bool,
    pub nodes: u32,
    /// The replica's link, worded.
    pub link: String,
    pub sentence: Option<String>,
}

/// The domains this device holds, for the Graph view's picker.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct GraphDomainsVm {
    pub domains: Vec<GraphDomainVm>,
    /// Why there is none, when there is none.
    pub sentence: Option<String>,
}
