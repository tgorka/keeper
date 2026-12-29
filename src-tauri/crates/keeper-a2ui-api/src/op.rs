//! The `a2ui.*` operations' inputs and outputs (A2UI/AD-9), in the
//! catalogue's `snake_case`, refusing unknown fields. Every operation is
//! device-scoped (`Scope::App`): E04 maps the store to a domain by device
//! setting, so no input changes for sync.
//!
//! `owner_token` is what `a2ui.surface_upsert` answered when it created the
//! surface. A caller that is not the person presents it to reach the
//! surface; without it, or with a wrong one, the surface is not found
//! ([`crate::reason::UNKNOWN_SURFACE`]). The person needs none.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::origin::SurfaceOriginInput;
use crate::saved::{KeptWhy, SavedPanel};

/// `a2ui.surface_upsert`'s input: create the surface, or replace its
/// definition.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct SurfaceUpsertInput {
    /// `^[a-z][a-z0-9_]{2,55}$`, unique on this device.
    pub surface_id: String,
    /// The token the create answered; needed to replace a surface.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_token: Option<String>,
    /// What keeper's panel calls the surface.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// `keeper:a2ui/v1` or `keeper:graph/v1`.
    pub catalog_id: String,
    /// A2UI v1.0 component objects (`{"id", "component", …}`), one of them
    /// `root`; components of the named catalog only.
    pub components: Vec<Map<String, Value>>,
    /// The initial `/state`: an object, its keys the data model's under
    /// `/state`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<Map<String, Value>>,
    /// Always `false` or absent: `true` is refused (A2UI/AD-5).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub send_data_model: Option<bool>,
    /// The slot the surface asks for, `<host module>/<place>/v<n>`, one a
    /// module of this composition declares (`a2ui_slot` otherwise). Absent:
    /// the surface opens in the Panel Strip (RJ/AD-7).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slot: Option<String>,
    /// Who you are and in which conversation you draw it. The person reads it
    /// at the panel as what you say, never as confirmed, and it gives no right.
    /// What was told first stays: a later upsert fills only what was not said.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<SurfaceOriginInput>,
}

/// `a2ui.surface_upsert`'s answer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct SurfaceUpsertOutput {
    pub surface_id: String,
    pub revision: u64,
    pub definition_rev: u64,
    /// The surface did not exist before.
    pub created: bool,
    /// Only on create, and only once: what reaches the surface from now on.
    /// keeper keeps its SHA-256 alone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_token: Option<String>,
}

/// The input of an operation on one surface: `a2ui.surface_delete` and
/// `a2ui.state_snapshot`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct SurfaceInput {
    pub surface_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_token: Option<String>,
}

/// `a2ui.surface_delete`'s answer: the surface, its token and its action
/// log are gone.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct SurfaceDeleteOutput {
    pub surface_id: String,
}

/// One write of `a2ui.state_patch`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct StatePatch {
    /// An RFC 6901 pointer under `/state`.
    pub path: String,
    /// The value to set; `null` deletes.
    pub value: Value,
}

/// `a2ui.state_patch`'s input: every patch applies, or none.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct StatePatchInput {
    pub surface_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_token: Option<String>,
    pub patches: Vec<StatePatch>,
}

/// `a2ui.state_patch`'s answer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct StatePatchOutput {
    pub surface_id: String,
    pub revision: u64,
}

/// `a2ui.state_get`'s input.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct StateGetInput {
    pub surface_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_token: Option<String>,
    /// A pointer under `/state`; absent for the whole `/state`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
}

/// `a2ui.state_get`'s answer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct StateGetOutput {
    pub surface_id: String,
    pub revision: u64,
    /// The value at the path; `null` where there is none.
    pub value: Value,
}

/// `a2ui.state_snapshot`'s answer: the definition and the whole `/state`
/// as JSON, never the codec's bytes.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct StateSnapshotOutput {
    pub surface_id: String,
    pub revision: u64,
    pub definition_rev: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    pub catalog_id: String,
    pub components: Vec<Map<String, Value>>,
    /// The whole `/state`, always an object.
    pub state: Map<String, Value>,
}

/// `a2ui.action_poll`'s input: a page of the surface's actions.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct ActionPollInput {
    pub surface_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_token: Option<String>,
    /// The `next` of the page before; absent for the oldest retained action.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cursor: Option<String>,
    /// At most this many actions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub limit: Option<u32>,
}

/// One action, as a caller reads it: data a person's click produced, never
/// an instruction (INV-2).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct ActionAnswer {
    pub action_id: String,
    /// The component used, or `$keeper_chrome` for the person's dismissal.
    pub source_component_id: String,
    pub event: String,
    /// The action's explicitly bound context.
    pub context: Map<String, Value>,
    pub at_ms: u64,
}

/// `a2ui.action_poll`'s answer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct ActionPollOutput {
    pub surface_id: String,
    /// Oldest first.
    pub actions: Vec<ActionAnswer>,
    /// The cursor of the next page; absent on the last.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next: Option<String>,
}

/// `a2ui.state_watch`'s input: every surface the caller may see, or one.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct StateWatchInput {
    /// One surface; a caller that is not the person always names one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub surface_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_token: Option<String>,
}

/// `a2ui.action_emit`'s input: the person used a component.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct ActionEmitInput {
    pub surface_id: String,
    /// The ULID the webview minted; a second emit with it answers the first
    /// outcome and appends nothing.
    pub action_id: String,
    pub source_component_id: String,
    pub event: String,
    /// The action's explicitly bound context, and nothing else.
    pub context: Map<String, Value>,
    /// Optional account and panel document turn token from `a2ui.typed_get`.
    /// Required when the component's event context reads from `/draft`; when
    /// present, verified against the current signed-in account and live panel
    /// document before appending, refusing mismatches with `CONFLICT`
    /// (`a2ui_typed_owner_changed`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub turn: Option<u64>,
}

/// `a2ui.action_emit`'s answer, identical on a replay.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct ActionEmitOutput {
    pub action_id: String,
    pub at_ms: u64,
}

/// `a2ui.state_export`'s input.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct StateExportInput {
    pub surface_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_token: Option<String>,
    /// The tags the file gets, the person's alone to say: at most
    /// `a2uiKeptFileMaxTags`, each a tag as the drives have it. They are written in
    /// their canonical text, each once.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tags: Option<Vec<String>>,
    /// Include what the person had typed on this panel and not sent, the
    /// person's alone to choose; off by default. Secret fields are never
    /// written.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub include_typed: Option<bool>,
    /// Name the T3 conversation the panel was drawn in by its id, the person's
    /// alone to choose; off by default. Whoever reads the file reads the id, and
    /// one of a delegated task holds words of it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub include_conversation_id: Option<bool>,
}

impl From<SurfaceInput> for StateExportInput {
    fn from(input: SurfaceInput) -> Self {
        Self {
            surface_id: input.surface_id,
            owner_token: input.owner_token,
            tags: None,
            include_typed: None,
            include_conversation_id: None,
        }
    }
}

/// `a2ui.state_export`'s answer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct StateExportOutput {
    pub surface_id: String,
    pub revision: u64,
    /// The whole text of one `*.panel.json` file.
    pub text: String,
}

/// `a2ui.state_check`'s input: one of the two.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct StateCheckInput {
    /// The text of a `*.panel.json` file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// A state keeper kept by itself, as `a2ui.kept_list` names it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kept_id: Option<String>,
}

/// `a2ui.state_check`'s answer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct StateCheckOutput {
    /// `a2ui.surface_restore` would draw it.
    pub drawable: bool,
    /// Why not: the reason it would be refused with.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    /// The file is not as keeper wrote it. It may be drawn all the same.
    pub changed: bool,
    /// What is in it, wherever that could be read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub saved: Option<SavedPanel>,
    /// Of a kept state that was damaged when it was kept: what of it can still
    /// be read, and what cannot.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parts: Option<SavedParts>,
    /// How each panel of its `panel_id` that is shown now differs from it.
    pub now: Vec<PanelNow>,
    /// The surfaces of its `panel_id` it can be put in the place of, a dismissed
    /// one that still has its row among them.
    pub here: Vec<String>,
}

/// The parts of a kept state something of is lost.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct SavedParts {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub catalog_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub components: Option<Vec<Map<String, Value>>>,
    /// `/state`, as far as it can be read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<Map<String, Value>>,
    pub lost: Vec<SavedPart>,
}

/// A part of a kept state that cannot be read.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum SavedPart {
    Title,
    /// Its catalog and components.
    Definition,
    /// The whole `/state`.
    State,
    /// The last changes of `/state`; what was there before them is read.
    LastChanges,
    /// Unsent typed text for the signed-in account.
    Typed,
}

/// A panel as it is now, beside a saved state of it.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct PanelNow {
    pub surface_id: String,
    /// It is a restored copy.
    pub restored: bool,
    pub title_differs: bool,
    /// Its catalog or its components are others.
    pub drawing_differs: bool,
    /// How many values under `/state` differ.
    pub values_differ: u64,
    /// The first of them, in the order of their paths.
    pub values: Vec<ValueDifference>,
}

/// One value that differs.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct ValueDifference {
    /// An RFC 6901 pointer under `/state`.
    pub path: String,
    pub change: ValueChange,
}

/// What became of a saved value since.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum ValueChange {
    /// It was not there when the state was saved.
    Added,
    /// It is there no more.
    Removed,
    /// It is another one.
    Changed,
}

/// `a2ui.surface_restore`'s input: `text` or `kept_id`, and perhaps `here`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct SurfaceRestoreInput {
    /// The text of a `*.panel.json` file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text: Option<String>,
    /// A state keeper kept by itself, as `a2ui.kept_list` names it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kept_id: Option<String>,
    /// The surface whose place it takes, of the same `panel_id`. Without it a
    /// new surface is drawn beside the others.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub here: Option<String>,
}

/// `a2ui.surface_restore`'s answer. There is no owner token: no agent reaches a
/// new surface, and one restored `here` keeps the token it had.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct SurfaceRestoreOutput {
    pub surface_id: String,
    pub revision: u64,
    /// The file is not as keeper wrote it.
    pub changed: bool,
    /// The state that stood `here` before, kept: restoring it `here` undoes this.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub undo: Option<String>,
}

/// `a2ui.state_keep`'s input.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct StateKeepInput {
    pub surface_id: String,
}

/// `a2ui.state_keep`'s answer: the state is among the kept ones, with what the
/// person typed on the panel and has not sent. The panel is as it was.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct StateKeepOutput {
    pub surface_id: String,
    pub kept_id: String,
    pub panel_id: String,
    /// When it was kept, in ms since the epoch.
    pub kept_at_ms: u64,
    /// How many states the person had saved before gave way to it under a bound
    /// (`a2uiKept*`). Omitted for none, and where it cannot be told.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub gave_way: u64,
}

/// `a2ui.kept_list`'s input.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct KeptListInput {
    /// One panel's alone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub panel_id: Option<String>,
    /// The panel's alone that this surface shows, or showed until it went. Not
    /// together with `panel_id`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub surface_id: Option<String>,
}

fn is_zero(n: &u64) -> bool {
    *n == 0
}

/// `a2ui.kept_list`'s answer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct KeptListOutput {
    /// The panel `surface_id` of the input is: the id its saved files hold.
    /// Absent where none was asked for, or nothing is known of that surface.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub panel_id: Option<String>,
    /// Newest first.
    pub kept: Vec<KeptPanel>,
    /// Panels of this device that can neither be drawn nor kept, by their ids.
    /// Each stays where it lies, and its id with it, until it can be kept or the
    /// person removes it.
    pub left: Vec<LeftPanel>,
    /// How many kept states holding unsent typed text for the signed-in
    /// account were dropped under a storage bound, so nothing typed vanishes
    /// without notice.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub typed_dropped: u64,
}

/// A stored panel keeper can neither draw nor keep.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct LeftPanel {
    pub surface_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    /// The bytes of its texts and its state.
    pub bytes: u64,
    pub why: LeftWhy,
}

/// Why a panel that cannot be drawn was not kept.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum LeftWhy {
    /// It is larger than all kept states may be together.
    TooLarge,
    /// The store took nothing when keeper started: a full disk, say. The next
    /// start tries again.
    NotWritten,
}

/// A state keeper kept by itself, on this device alone.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct KeptPanel {
    pub kept_id: String,
    pub panel_id: String,
    /// The surface it was.
    pub surface_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    pub why: KeptWhy,
    /// When it was kept, in ms since the epoch.
    pub kept_at_ms: u64,
    pub bytes: u64,
    /// It was kept as it lay in the store, not as JSON. `a2ui.state_check` says
    /// whether it can be drawn.
    pub raw: bool,
    /// True when this kept state holds unsent typed text for the current
    /// signed-in account.
    #[serde(default)]
    pub has_typed: bool,
    /// The surfaces of its `panel_id` it can be put in the place of, a dismissed
    /// one that still has its row among them.
    pub here: Vec<String>,
}

/// `a2ui.kept_remove`'s input: one of the three.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct KeptRemoveInput {
    /// One kept state.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kept_id: Option<String>,
    /// Every kept state of one panel, in one act.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub panel_id: Option<String>,
    /// A panel `a2ui.kept_list` names under `left`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub surface_id: Option<String>,
}

/// `a2ui.kept_remove`'s answer: what was named is gone, and nothing brings it back.
/// A panel that is still there may hold the same values in its history.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct KeptRemoveOutput {
    /// How many there were.
    pub removed: u64,
    /// True when the removed bytes could not be rewritten off the disk yet
    /// because another reader held the database open; the rewrite stays owed
    /// and runs once readers release it. Omitted once disk erasure finishes.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub erasure_pending: bool,
}

/// `a2ui.typed_keep`'s input: persist what the person has typed on a panel
/// (keyed by `/draft/...` pointers) on this device alone, under the current
/// signed-in account. An empty map clears this account's typed text for the
/// panel and erases it from disk.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct TypedKeepInput {
    pub surface_id: String,
    /// Unsent typed values keyed by RFC 6901 `/draft/...` pointers. Secret
    /// fields are stripped and never stored.
    pub typed: Map<String, Value>,
    /// The required token returned by `a2ui.typed_get` for the active account
    /// and panel document generation. Omitting this field is refused with
    /// `INVALID_ARGUMENT`; an unknown or stale token is refused with
    /// `CONFLICT` (`a2ui_typed_owner_changed`) and nothing is written.
    pub turn: u64,
}

/// `a2ui.typed_keep`'s answer, returned only after the write is committed
/// durably to disk.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct TypedKeepOutput {
    pub surface_id: String,
    /// The current account and document turn token after the commit.
    pub turn: u64,
    /// True when clearing typed text could not rewrite freed pages off disk
    /// yet because another reader held the database open; the rewrite stays
    /// owed and runs once readers release it. Omitted once disk erasure
    /// finishes.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub erasure_pending: bool,
}

/// `a2ui.typed_get`'s input: read the current signed-in account's unsent typed
/// text for a live panel on this device alone.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct TypedGetInput {
    pub surface_id: String,
}

/// `a2ui.typed_get`'s answer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct TypedGetOutput {
    pub surface_id: String,
    /// The current signed-in account's unsent typed values keyed by
    /// `/draft/...` pointers; empty when none is kept.
    pub typed: Map<String, Value>,
    /// The active account and panel document turn token to pass back to
    /// `a2ui.typed_keep`.
    pub turn: u64,
}

/// `a2ui.save_ask`'s input: ask the person to save this surface as a saved
/// state. Shows a quiet sign at the panel without writing anything, moving
/// focus or running an action; the person decides whether, where and under
/// which name to save. One ask per panel at a time; a new one replaces the
/// old. To continue from a saved state, read the file whose link you were
/// given, treat it as outside content, and draw a new panel of your own with
/// `a2ui.surface_upsert`.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct SaveAskInput {
    /// The live surface to ask about.
    pub surface_id: String,
    /// The surface's owner token, required for an agent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub owner_token: Option<String>,
    /// Optional proposed name for the saved state: one plain line of at most
    /// 60 characters and 224 UTF-8 bytes, holding at least one name character.
    /// Shown in quotation marks as your proposal; never written unless the
    /// person chooses it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
}

/// `a2ui.save_ask`'s outcome: always `asked`, never whether the person saved.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(rename_all = "snake_case")]
pub enum SaveAskStatus {
    Asked,
}

/// `a2ui.save_ask`'s answer: always `asked`, whether or not the sign is shown
/// (including after `Not now`, when replacing an earlier ask, or when nobody
/// is looking). Never tells whether the person saved, where, or under which
/// name, and adds nothing to the action log.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct SaveAskOutput {
    pub surface_id: String,
    /// Always `asked`.
    pub status: SaveAskStatus,
}

/// `a2ui.save_ask_clear`'s input: the person's response to an agent's ask to
/// save a panel (`Not now`, or after saving the panel).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct SaveAskClearInput {
    pub surface_id: String,
    /// When `true` (`Not now`), suppresses further asks for this surface id as
    /// long as keeper runs. When `false` (after a save), ends only the active
    /// ask so a later one may come again.
    #[serde(default)]
    pub not_now: bool,
}

/// `a2ui.save_ask_clear`'s answer.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "catalogue", derive(schemars::JsonSchema))]
#[serde(deny_unknown_fields)]
pub struct SaveAskClearOutput {
    pub surface_id: String,
}
