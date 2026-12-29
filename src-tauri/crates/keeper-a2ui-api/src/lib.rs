//! The A2UI surfaces contract (A2UI/AD-1 … AD-9, AD-12).
//!
//! A surface is three records (A2UI/AD-2): its definition (plain JSON:
//! catalog id, components, root), its state (one CRDT document holding the
//! data model under `/state`) and its action log. `keeper-a2ui` owns all
//! three and is the one place a payload is validated (A2UI/AD-6); this crate
//! only declares what the other crates and keeper-hq agree on:
//!
//! - the two synchronous ports over opaque bytes, [`StateCodec`] and
//!   [`StateBackend`], and the records a backend keeps ([`ports`]);
//! - [`A2uiBatchVm`], the A2UI v1.0 messages the shell streams to the
//!   webview ([`batch`]);
//! - the `keeper:a2ui/v1` catalog, [`Catalog`], read from
//!   `syncular/a2ui-catalog-v1.json`, and the `keeper:graph/v1` one from
//!   `syncular/a2ui-catalog-graph-v1.json` ([`catalog`]);
//! - the `a2ui*` bounds of `syncular/limits.json`, [`LIMITS`];
//! - the `a2ui_` refusal reasons ([`reason`]) and the operations' input and
//!   output types ([`op`]);
//! - the file of a saved state of a panel ([`saved`], D-125);
//! - who drew a panel, as it was told ([`origin`], A2UI/AD-19);
//! - behind the `catalogue` feature, the eighteen `a2ui.*` operations
//!   (A2UI/AD-9, D-125).
//!
//! Every number lives in `limits.json` and every component name in the
//! catalog file: this crate restates neither.

pub mod batch;
pub mod catalog;
/// The module's catalogue (A2UI/AD-9), behind the `catalogue` feature.
#[cfg(feature = "catalogue")]
pub mod catalogue;
pub mod op;
pub mod origin;
pub mod ports;
pub mod reason;
pub mod saved;

use serde::{Deserialize, Serialize};
use ts_rs::TS;

pub use batch::{
    A2uiBatchVm, A2uiCreateSurface, A2uiDeleteSurface, A2uiMessage, A2uiSaveAsk,
    A2uiUpdateComponents, A2uiUpdateDataModel, A2uiVersion,
};
pub use catalog::{Catalog, CATALOG_JSON, GRAPH_CATALOG_JSON};
pub use origin::{A2uiPanelOrigin, A2uiToldBy, PanelOrigins, SavedWord};
pub use ports::{
    strip_header, ActionRecord, Arrival, Change, Floor, Floors, KeptContent, KeptRow, KeptState,
    KeptWhole, OwnerProvider, OwnerSnapshot, PeerId, PortError, Receipt, Remote, RemoteCallback,
    SnapshotRow, StateBackend, StateCodec, StoredSurface, SurfaceRow, TypedOwner, UndoTarget,
    CODEC, CODEC_HEADER, CODEC_VERSION,
};

/// The module's id.
pub const MODULE: &str = "a2ui";
/// The A2UI primitives' catalog.
pub const CATALOG_ID: &str = "keeper:a2ui/v1";
/// The graph catalog (RJ/AD-6): v1's primitives plus the reference
/// components keeper resolves itself. A definition names this or
/// [`CATALOG_ID`].
pub const GRAPH_CATALOG_ID: &str = "keeper:graph/v1";
/// The event of the system action a person's dismissal appends (A2UI/AD-9).
pub const DISMISSED_EVENT: &str = "surface_dismissed";
/// The event of the system action a restored panel's agent finds: the person put
/// an earlier state in the place of the one it knew (D-125).
pub const RESTORED_EVENT: &str = "surface_restored";
/// The source component of a system action: keeper's own chrome, never a
/// component of the surface (a component id cannot start with `$`).
pub const CHROME_SOURCE: &str = "$keeper_chrome";
/// The longest proposed saved-state name `a2ui.save_ask` takes, in Unicode
/// scalar values: matches 1.5's `State name` field (`maxLength={60}`), which
/// leaves room for the leading timestamp, a collision counter and `.panel.json`
/// inside the 80-character stem bound.
pub const SAVE_ASK_NAME_MAX_CHARS: usize = 60;
/// The longest proposed saved-state name `a2ui.save_ask` takes, in UTF-8
/// bytes: leaves room for the leading timestamp (17 bytes), collision counter
/// and `.panel.json` (11 bytes) inside the 255-byte drive filename limit.
pub const SAVE_ASK_NAME_MAX_BYTES: usize = 224;

/// The panel kind the `a2ui` module contributes to the shell (A2UI/AD-13):
/// one panel shows one surface. Its serde form is the kind's id, and the
/// frontend's `PanelKind | A2uiPanelKind` equals `PanelTargetVm["kind"]`
/// (`src/lib/contributions/kinds.ts`), so a target kind no module declares
/// fails `bun run typecheck`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, TS)]
#[serde(rename_all = "kebab-case")]
#[ts(export)]
pub enum A2uiPanelKind {
    /// One agent-drawn surface.
    A2ui,
}

impl A2uiPanelKind {
    /// Kebab-case identifier matching this variant's serialized form.
    #[must_use]
    pub const fn id(self) -> &'static str {
        match self {
            Self::A2ui => "a2ui",
        }
    }
}

/// The contract's bounds, `syncular/limits.json`, compiled in.
const LIMITS_JSON: &str = include_str!("../../../../syncular/limits.json");

/// The `a2ui*` bounds of `syncular/limits.json`. keeper-hq's server reads the
/// same file at its pinned revision; no crate writes these numbers again.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Limits {
    /// `a2uiMaxSurfaces`: the most surfaces one device's store holds.
    pub max_surfaces: u64,
    /// `a2uiBatchMaxBytes`: the most bytes of one batch's JSON.
    pub batch_max_bytes: u64,
    /// `a2uiBatchMaxMessages`: the most messages one batch carries.
    pub batch_max_messages: u64,
    /// `a2uiMaxComponents`: the most components of one surface's definition.
    pub max_components: u64,
    /// `a2uiStringMaxBytes`: the most bytes of one string.
    pub string_max_bytes: u64,
    /// `a2uiTemplateMaxItems`: the most items one `List` template renders.
    pub template_max_items: u64,
    /// `a2uiStateMaxBytes`: the most bytes of one surface's `/state` as JSON.
    pub state_max_bytes: u64,
    /// `a2uiMaxRetainedActions`: the most actions one surface's log keeps.
    pub max_retained_actions: u64,
    /// `a2uiCompactAfterDeltas`: the deltas after which a surface's state is
    /// compacted into a new snapshot.
    pub compact_after_deltas: u64,
    /// `a2uiSurfaceIdleTtlMs`: how long a surface with no upsert, patch,
    /// action or dismissal stays before a create may evict it.
    pub surface_idle_ttl_ms: u64,
    /// `a2uiPresentMaxPerMinute`: the most `present` calls one device takes
    /// in a minute.
    pub present_max_per_minute: u64,
    /// `a2uiCoalesceWindowMs`: the window within which a replica coalesces
    /// one surface's deltas.
    pub coalesce_window_ms: u64,
    /// `a2uiBlobMaxBytes`: the most bytes of one snapshot or delta blob,
    /// header included; a store refuses a larger one before decoding it.
    pub blob_max_bytes: u64,
    /// `a2uiJsonMaxDepth`: the most nested containers of one JSON cell a
    /// store writes (a definition with its envelope, an action's context):
    /// syncular refuses a deeper one, so a store does too.
    pub json_max_depth: u64,
    /// `a2uiKeptFileMaxBytes`: the most bytes of one saved state's file
    /// ([`saved`]); a larger one is neither written nor read.
    pub kept_file_max_bytes: u64,
    /// `a2uiKeptFileMaxTags`: the most tags such a file has.
    pub kept_file_max_tags: u64,
    /// `a2uiKeptMaxPanels`: the most panels a device keeps last states of; what the
    /// person saved is counted for itself, here and in the next.
    pub kept_max_panels: u64,
    /// `a2uiKeptMaxStates`: the most states it keeps of one panel.
    pub kept_max_states: u64,
    /// `a2uiKeptMaxBytes`: the most bytes of all kept states together.
    pub kept_max_bytes: u64,
    /// `a2uiKeptTtlMs`: how long a state is kept.
    pub kept_ttl_ms: u64,
    /// `a2uiKeptReplacedEveryMs`: how often, at most, one panel's state is
    /// kept when its agent or another device only changes the panel.
    pub kept_replaced_every_ms: u64,
    /// `a2uiTypedMaxBytes`: the most bytes of one panel's unsent typed text as
    /// JSON.
    pub typed_max_bytes: u64,
    /// `a2uiOriginNameMaxBytes`: the most bytes of the name an agent says it
    /// goes by ([`origin`]).
    pub origin_name_max_bytes: u64,
    /// `a2uiOriginIdMaxBytes`: the most bytes of the id of a T3 conversation or
    /// environment a panel's origin names.
    pub origin_id_max_bytes: u64,
}

impl Limits {
    /// Every bound with its `limits.json` key.
    #[must_use]
    pub fn entries(&self) -> [(&'static str, u64); 24] {
        [
            ("a2uiMaxSurfaces", self.max_surfaces),
            ("a2uiBatchMaxBytes", self.batch_max_bytes),
            ("a2uiBatchMaxMessages", self.batch_max_messages),
            ("a2uiMaxComponents", self.max_components),
            ("a2uiStringMaxBytes", self.string_max_bytes),
            ("a2uiTemplateMaxItems", self.template_max_items),
            ("a2uiStateMaxBytes", self.state_max_bytes),
            ("a2uiMaxRetainedActions", self.max_retained_actions),
            ("a2uiCompactAfterDeltas", self.compact_after_deltas),
            ("a2uiSurfaceIdleTtlMs", self.surface_idle_ttl_ms),
            ("a2uiPresentMaxPerMinute", self.present_max_per_minute),
            ("a2uiCoalesceWindowMs", self.coalesce_window_ms),
            ("a2uiBlobMaxBytes", self.blob_max_bytes),
            ("a2uiJsonMaxDepth", self.json_max_depth),
            ("a2uiKeptFileMaxBytes", self.kept_file_max_bytes),
            ("a2uiKeptFileMaxTags", self.kept_file_max_tags),
            ("a2uiKeptMaxPanels", self.kept_max_panels),
            ("a2uiKeptMaxStates", self.kept_max_states),
            ("a2uiKeptMaxBytes", self.kept_max_bytes),
            ("a2uiKeptTtlMs", self.kept_ttl_ms),
            ("a2uiKeptReplacedEveryMs", self.kept_replaced_every_ms),
            ("a2uiTypedMaxBytes", self.typed_max_bytes),
            ("a2uiOriginNameMaxBytes", self.origin_name_max_bytes),
            ("a2uiOriginIdMaxBytes", self.origin_id_max_bytes),
        ]
    }

    /// The bound `limits.json` names `key`, if it is one of these.
    #[must_use]
    pub fn get(&self, key: &str) -> Option<u64> {
        self.entries()
            .into_iter()
            .find_map(|(name, value)| (name == key).then_some(value))
    }
}

/// The bounds this build was compiled with. A `limits.json` without one of
/// the keys fails the build.
pub const LIMITS: Limits = Limits {
    max_surfaces: contract_number(LIMITS_JSON, b"\"a2uiMaxSurfaces\""),
    batch_max_bytes: contract_number(LIMITS_JSON, b"\"a2uiBatchMaxBytes\""),
    batch_max_messages: contract_number(LIMITS_JSON, b"\"a2uiBatchMaxMessages\""),
    max_components: contract_number(LIMITS_JSON, b"\"a2uiMaxComponents\""),
    string_max_bytes: contract_number(LIMITS_JSON, b"\"a2uiStringMaxBytes\""),
    template_max_items: contract_number(LIMITS_JSON, b"\"a2uiTemplateMaxItems\""),
    state_max_bytes: contract_number(LIMITS_JSON, b"\"a2uiStateMaxBytes\""),
    max_retained_actions: contract_number(LIMITS_JSON, b"\"a2uiMaxRetainedActions\""),
    compact_after_deltas: contract_number(LIMITS_JSON, b"\"a2uiCompactAfterDeltas\""),
    surface_idle_ttl_ms: contract_number(LIMITS_JSON, b"\"a2uiSurfaceIdleTtlMs\""),
    present_max_per_minute: contract_number(LIMITS_JSON, b"\"a2uiPresentMaxPerMinute\""),
    coalesce_window_ms: contract_number(LIMITS_JSON, b"\"a2uiCoalesceWindowMs\""),
    blob_max_bytes: contract_number(LIMITS_JSON, b"\"a2uiBlobMaxBytes\""),
    json_max_depth: contract_number(LIMITS_JSON, b"\"a2uiJsonMaxDepth\""),
    kept_file_max_bytes: contract_number(LIMITS_JSON, b"\"a2uiKeptFileMaxBytes\""),
    kept_file_max_tags: contract_number(LIMITS_JSON, b"\"a2uiKeptFileMaxTags\""),
    kept_max_panels: contract_number(LIMITS_JSON, b"\"a2uiKeptMaxPanels\""),
    kept_max_states: contract_number(LIMITS_JSON, b"\"a2uiKeptMaxStates\""),
    kept_max_bytes: contract_number(LIMITS_JSON, b"\"a2uiKeptMaxBytes\""),
    kept_ttl_ms: contract_number(LIMITS_JSON, b"\"a2uiKeptTtlMs\""),
    kept_replaced_every_ms: contract_number(LIMITS_JSON, b"\"a2uiKeptReplacedEveryMs\""),
    typed_max_bytes: contract_number(LIMITS_JSON, b"\"a2uiTypedMaxBytes\""),
    origin_name_max_bytes: contract_number(LIMITS_JSON, b"\"a2uiOriginNameMaxBytes\""),
    origin_id_max_bytes: contract_number(LIMITS_JSON, b"\"a2uiOriginIdMaxBytes\""),
};

/// The whole number `key` (with its quotes) names in the JSON `text`.
/// `keeper-jobs-api`'s reader, repeated: contracts share no helper crate.
const fn contract_number(text: &str, key: &[u8]) -> u64 {
    let text = text.as_bytes();
    let mut at = 0;
    while at + key.len() <= text.len() {
        let mut matched = 0;
        while matched < key.len() && text[at + matched] == key[matched] {
            matched += 1;
        }
        if matched == key.len() {
            let mut i = at + matched;
            while i < text.len() && matches!(text[i], b' ' | b'\t' | b'\r' | b'\n' | b':') {
                i += 1;
            }
            let mut value: u64 = 0;
            let mut digits = 0;
            while i < text.len() && text[i].is_ascii_digit() {
                value = value * 10 + (text[i] - b'0') as u64;
                i += 1;
                digits += 1;
            }
            assert!(digits > 0, "syncular/limits.json: the key holds no number");
            return value;
        }
        at += 1;
    }
    panic!("syncular/limits.json does not name the key")
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Map, Value};

    /// E01-REQ-12, E01-REQ-13: every `a2ui*` key of `limits.json` is a
    /// bound of [`LIMITS`], with the file's number, and no other.
    #[test]
    fn every_a2ui_bound_of_limits_json_is_compiled_in() {
        let limits: Value = serde_json::from_str(LIMITS_JSON).expect("limits JSON");
        let file: Map<String, Value> = limits
            .as_object()
            .expect("limits object")
            .iter()
            .filter(|(key, _)| key.starts_with("a2ui"))
            .map(|(key, value)| (key.clone(), value.clone()))
            .collect();
        let compiled: Map<String, Value> = LIMITS
            .entries()
            .into_iter()
            .map(|(key, value)| (key.to_owned(), Value::from(value)))
            .collect();
        assert_eq!(compiled, file);
        assert_eq!(LIMITS.get("a2uiMaxComponents"), Some(LIMITS.max_components));
        assert_eq!(LIMITS.get("jobRowMaxBytes"), None);
    }

    /// The panel kind's serde form is its id, and the id is the module's.
    #[test]
    fn the_panel_kind_serializes_as_its_id() {
        let kind = A2uiPanelKind::A2ui;
        assert_eq!(
            serde_json::to_value(kind).expect("serialize"),
            Value::from(kind.id())
        );
        assert_eq!(kind.id(), MODULE);
    }

    /// The system action's source can never be a component's id.
    #[test]
    fn the_chrome_source_is_no_component_id() {
        assert!(CHROME_SOURCE.starts_with('$'));
        for event in [DISMISSED_EVENT, RESTORED_EVENT] {
            assert!(event.chars().all(|c| c.is_ascii_lowercase() || c == '_'));
        }
    }
}
