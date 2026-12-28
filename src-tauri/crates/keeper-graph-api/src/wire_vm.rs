//! The list in Settings where a proposal made over keeper's local socket is
//! decided (story 123.4; A-18, DR-12, UX-DR-E123-1): one entry per proposal
//! this device's wire made, every operation of its change shown, nothing
//! summarised away. Everything the caller wrote is data: the view model
//! carries it verbatim, and the section renders it quoted.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// Where an entry stands: the revision's status, or `expired` from the
/// clock while keeper-hq still says `open` (m2).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum WireProposalStatus {
    Open,
    Approved,
    Rejected,
    Expired,
    Superseded,
    /// keeper-hq's read of the revision is not available now.
    Unknown,
}

/// A node, edge or content an operation names, and its title as this device
/// resolves it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct WireNameVm {
    pub id: String,
    /// `None`: the id does not resolve here, and approve is disabled.
    pub title: Option<String>,
    /// What it is, as this device holds it or as the same change makes it: a
    /// node's kind (`Collection`, `Guidance`, …), of a file's entry `file` or
    /// `dir`. `None`: not known here (an edge, a content, a `keeperd` that
    /// does not say yet), which never means an ordinary one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub kind: Option<String>,
    /// Whether it is a claim a person verified: any other change of it ends
    /// that. `None`: not known here.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub verified: Option<bool>,
    /// The collection it lies in, by its title, where that is one: what tells
    /// it from another of the same title.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub folder: Option<String>,
    /// Whether rules that agents follow are written for it. `None`: not known
    /// here.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub rules: Option<WireRulesHere>,
}

/// Whether rules that agents follow are written for a place.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum WireRulesHere {
    /// For this place itself.
    Own,
    /// For a collection it lies in, and so for it too.
    Above,
    None,
}

/// Why a change sent under `Apply as mine` waits all the same, by the gate's
/// own rules as they answer now.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum WireGatedBy {
    /// It changes a rule, the vocabulary, or where a rule counts.
    Rules,
    /// It touches something marked private.
    Private,
    /// It replaces a file that waits in the inbox.
    Inbox,
    /// It names something this device does not hold.
    Unknown,
}

/// An edge an operation names, with the two things it joins.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct WireEdgeVm {
    pub id: String,
    /// Its type (`contains`, `guidance_scope`, …).
    #[serde(rename = "type")]
    pub edge_type: String,
    pub from: WireNameVm,
    pub to: WireNameVm,
}

/// One value an operation sets: its field, the value now (when known) and
/// the value the change sets, each as the JSON text the caller wrote. Of
/// `set_properties` and `remove_properties` the value now is an object of
/// those of its keys that the node or edge has: a key that is not in it has
/// no value now.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct WireValueVm {
    pub field: String,
    pub old: Option<String>,
    pub new: String,
    /// The value is text a model wrote (an `okf.describe` proposal), so the
    /// app labels it `generated` instead of showing it as a person's text or a
    /// bare id.
    pub generated: bool,
}

/// One operation of the change.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct WireOperationVm {
    /// The operation's kind (`create_node`, `archive_node`, …).
    pub kind: String,
    pub names: Vec<WireNameVm>,
    pub values: Vec<WireValueVm>,
    /// What the operation names changed after it was proposed: its revision
    /// here is not the one the proposal recorded, so keeper-hq's revision
    /// check would refuse it. Also where what is shown could not be read
    /// together, as of one moment.
    pub changed_since_proposed: bool,
    /// The edges it makes, changes or, in a merge, rewrites, each with the two
    /// things it joins; one this device cannot read is left to `names`, where
    /// it has no title.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(as = "Option<Vec<WireEdgeVm>>", optional)]
    pub edges: Vec<WireEdgeVm>,
    /// The id of what it makes: other operations of the change name it by that.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub creates: Option<String>,
    /// What its values name by an id: the file a text is taken from, the source
    /// of a description. Whether one resolves is not in `approvable`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(as = "Option<Vec<WireNameVm>>", optional)]
    pub mentions: Vec<WireNameVm>,
    /// It takes the mark `private` away, or takes something out of a place that
    /// has it. A mark in a file's own text is not known here.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub ends_private: Option<bool>,
}

/// How many operations of one kind the change holds.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct WireKindCountVm {
    pub kind: String,
    pub count: u32,
}

/// One proposal made over the wire, as the list shows it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct WireProposalVm {
    /// The module whose proposal it is: `graph`, or `files` for a file
    /// put over the socket (story 123.7); decided through its own
    /// `decide`.
    pub module: String,
    pub proposal_id: String,
    pub revision: String,
    pub server: String,
    pub domain: String,
    /// When the wire made it, in ms since the epoch.
    #[ts(type = "number")]
    pub made_at_ms: u64,
    #[ts(type = "number | null")]
    pub expires_at_ms: Option<u64>,
    /// The door the caller declared (`cli` or `mcp`); verified by nothing.
    pub door: String,
    pub status: WireProposalStatus,
    /// A `Guidance` or `Vocabulary` change, or one naming an id this device
    /// did not know, sent under `apply` and made a proposal (DR-8); a file's
    /// that would replace one in `inbox` (D-80).
    pub gated: bool,
    /// The change's stated time, when it states one.
    #[ts(type = "number | null")]
    pub event_time_ms: Option<u64>,
    pub operations: Vec<WireOperationVm>,
    pub counts: Vec<WireKindCountVm>,
    /// The digest keeper computed over the change as rendered here; approve
    /// sends exactly this (DR-12).
    pub digest: String,
    /// A result an agent handed in (D-80): what its file is tied to once it is
    /// approved here.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub hand_in: Option<WireHandInVm>,
    /// Open, every name resolved, and the change readable.
    pub approvable: bool,
    /// Why it was gated, where that can still be told.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub gated_by: Option<WireGatedBy>,
    /// The list has no room for its operations, which are left out: it cannot
    /// be read here, and so it is not `approvable`. It can be rejected.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub left_out: Option<bool>,
}

/// What approving a result handed in ties its file to.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct WireHandInVm {
    /// The folder or collection it is meant for.
    pub place: Option<WireNameVm>,
    /// What it was made from.
    pub sources: Vec<WireNameVm>,
}

/// The list (`wire_proposals_subscribe`'s channel).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct WireProposalsVm {
    pub entries: Vec<WireProposalVm>,
    /// Why the list could not be read just now; `entries` are the last that
    /// were.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub failed: Option<String>,
}

/// One domain this device holds, as the wire's reach list offers it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct WireReachVm {
    pub server: String,
    pub domain: String,
    /// In its list now: the group domains' for a `group` one, else the
    /// person's own.
    pub listed: bool,
    /// A group's domain: listed apart, and only ever read (D-52).
    pub group: bool,
    /// Why it may not be listed, or stopped passing while listed (MA/OQ-3);
    /// `None` when it may.
    pub reason: Option<String>,
}

/// One notes vault this device holds, as the socket's vault ticks offer it
/// (`wire.vaults`, story 123.8, DR-13).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct WireVaultVm {
    /// The vault's id, as `notes.search` and `notes.read` name it.
    pub id: String,
    /// Its name, as the notes view shows it.
    pub name: String,
    /// Ticked for the socket now.
    pub ticked: bool,
}

/// The wire's section of Settings (UX-DR-E123-1).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct WireSettingsVm {
    /// `wire.enabled`.
    pub enabled: bool,
    /// `wire.writes`: `refuse`, `propose` or `apply`.
    pub writes: String,
    /// Every domain this device holds, listed or not.
    pub domains: Vec<WireReachVm>,
    /// The process holding the data directory's lock when it is not this
    /// one: the socket cannot be switched on here.
    pub lock_holder: Option<String>,
    /// Every notes vault this device holds, ticked or not (story 123.8).
    pub vaults: Vec<WireVaultVm>,
    /// `wire.surfaces`: agents may draw surfaces in keeper on this device
    /// (A2UI/AD-8).
    pub surfaces: bool,
    /// `wire.web`: keeper's browser extension may use keeper on this device
    /// (KD/AD-6).
    pub web: bool,
    /// `companion.enabled`: keeper may speak to the person's own companion
    /// server on this device (CO/AD-2). Read here, the companion itself is
    /// asked nothing.
    pub companion: bool,
    /// `device.share_figures`: this device tells the person's others what it
    /// uses (D-91).
    pub share_figures: bool,
    /// Which process hosts keeper's core now (KD/AD-1, story E02 S3):
    /// `daemon` (keeper's background service), `embedded` (this app), or
    /// `embedded_fallback` (this app, because the background service did not
    /// answer).
    pub host: String,
    /// Agent panels stay on this device for now: daemon mode with a sync
    /// target set, until keeper's background service opens the domains
    /// (KD/AD-11).
    pub panels_local: bool,
}

/// What a decision in the list came to.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct WireDecisionVm {
    /// `false`: keeper-hq refused the decision, or it never reached
    /// keeper-hq; nothing was applied.
    pub ok: bool,
    /// keeper's sentence: why it was refused, or, with `ok`, that keeper-hq
    /// has not answered yet and the decision may still land.
    pub sentence: Option<String>,
}
