//! The `app` module's contract (story 123.2): seven `read` operations of
//! scope `App`, answered by `keeper-runtime` itself.
//!
//! - `app.version`: version, build, and the digest of the one committed
//!   catalogue snapshot embedded at build (SR-20);
//! - `app.modules`: each module `ready`, `absent` or `failed`;
//! - `app.health`: `serving`, `degraded` or `stopped` — with a sentence for
//!   a local caller only;
//! - `app.capabilities`: the platform, and for each operation whether it is
//!   available here and, when not, why (an operation is never silently
//!   absent on one platform);
//! - `app.domains`: the caller's visible domains — nothing for a wire
//!   caller before 123.4;
//! - `app.home`: the channel and the features resolved for this device, in
//!   keeper's own words alone: [`AppHomeVm`] has no field that could name a
//!   domain or quote a document.
//! - `app.safe_to_close`: what closing keeper now would cut, lose or leave unsent, in counts. No
//!   list names it: whoever does not know its answers may not take one for "yes".
//!
//! **Contributions (epic 124).** Under the `catalogue` feature, the
//! `app` module declares today's interface — 13 views, 10 settings
//! categories, 30 sections and 4 panel kinds — on behalf of features that
//! are not modules (MA/AD-10; story 124.1), with their ids as enums the
//! frontend's unions are generated from. Without it, [`CONTRIBUTIONS`] is
//! empty.

use std::collections::BTreeMap;

use keeper_runtime_api::{CliHint, Effect, Kind, OperationSpec, Private, ProposalForm, Scope};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

#[cfg(feature = "catalogue")]
mod contributions;
#[cfg(feature = "catalogue")]
pub use contributions::{
    PanelKind, PrimaryView, SettingsCategoryId, SettingsSectionId, ATTACH_TO_NOTE_FILL,
    CALENDAR_VIEW_FILL, CONTRIBUTIONS, EXPORT_FILE_FILL, FILES_SELECTION_ACTIONS_SLOT,
    INBOX_VIEW_FILL, NODE_CREATE_SLOT, NODE_OPEN_SLOT, NODE_SETTINGS_SLOT, NODE_VIEW_SLOT,
    PANEL_FILE_ACTIONS_SLOT, RECORDINGS_VIEW_FILL, REQUIRES,
};

/// The `app` module adds nothing to the interface without `catalogue`.
#[cfg(not(feature = "catalogue"))]
pub static CONTRIBUTIONS: keeper_runtime_api::Contributions =
    keeper_runtime_api::Contributions::NONE;

/// The `app` module fills no other module's slot without `catalogue`.
#[cfg(not(feature = "catalogue"))]
pub static REQUIRES: &[keeper_runtime_api::Requirement] = &[];

/// The module's id.
pub const MODULE: &str = "app";

/// Every `app` operation takes no argument.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(deny_unknown_fields)]
pub struct NoInput {}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
pub struct VersionVm {
    pub version: String,
    pub build: String,
    /// Deterministic SHA-256 (hex) folded over `module_digests` (`"<module>:<hex>\n"` sorted by module).
    pub snapshot_digest: String,
    /// Per-module SHA-256 (hex) digests of `catalogue/modules/<module>.json` as embedded at build.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub module_digests: BTreeMap<String, String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "snake_case")]
pub enum ModuleState {
    Ready,
    Absent,
    Failed,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
pub struct ModuleStatusVm {
    pub id: String,
    pub state: ModuleState,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
pub struct ModulesVm {
    pub modules: Vec<ModuleStatusVm>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "snake_case")]
pub enum HealthState {
    Serving,
    Degraded,
    Stopped,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
pub struct HealthVm {
    pub state: HealthState,
    /// Why, for a local caller; always `None` to a wire caller.
    pub sentence: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
pub struct OperationAvailabilityVm {
    pub id: String,
    pub available: bool,
    /// Why not, when it is not.
    pub reason: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
pub struct AppCapabilitiesVm {
    /// `std::env::consts::OS`.
    pub platform: String,
    pub operations: Vec<OperationAvailabilityVm>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
pub struct DomainVm {
    pub server: String,
    pub domain: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
pub struct DomainsVm {
    pub domains: Vec<DomainVm>,
}

/// Which keeper a device runs.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "snake_case")]
pub enum AppHomeChannel {
    Latest,
    Nightly,
}

/// Where a feature is shown, the most visible first.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "snake_case")]
pub enum AppHomeStage {
    Latest,
    Nightly,
    Off,
}

/// The kind of layer a value comes from; never which domain.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "snake_case")]
pub enum AppHomeLayer {
    /// Built into keeper.
    Default,
    /// The organisation's document.
    Organisation,
    /// A group's document.
    Group,
    /// The person's own document.
    You,
    /// The person's own document, for this device.
    Device,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
pub struct AppHomeFeatureVm {
    /// keeper's own id of the feature.
    pub id: String,
    pub stage: AppHomeStage,
    /// Whether its stage shows it on this device's channel.
    pub shown: bool,
    /// The organisation set it for everyone.
    pub locked: bool,
    pub from: AppHomeLayer,
}

/// What keeper shows on this device, and why. Visibility only: it grants and
/// protects nothing. Every field is a flag, a number or a word of keeper's
/// own closed lists, so a caller learns no domain it may not read.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
pub struct AppHomeVm {
    /// Whether this device reads an organisation's domain; never its name.
    pub organisation: bool,
    pub channel: AppHomeChannel,
    pub channel_from: AppHomeLayer,
    pub features: Vec<AppHomeFeatureVm>,
    /// How many documents could not be used; a domain that could not be read
    /// at all counts as one.
    pub unused_documents: u32,
}

/// Work that closing keeper would cut or lose. A missing fact is unknown.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(deny_unknown_fields)]
pub struct CloseBlockers {
    pub recording: Option<bool>,
    pub device_fetch: Option<bool>,
    pub unsaved_files: Option<u32>,
    pub unsaved_drafts: Option<u32>,
    pub transcription: Option<bool>,
    /// Files pane uploads under way, across all domains.
    pub uploads: Option<u32>,
}

impl CloseBlockers {
    /// Whether there is anything that nobody can bring back: a recording, a transfer from a
    /// device or words. `None` while none is known to be and something is unknown.
    #[must_use]
    pub fn is_any_lost(&self) -> Option<bool> {
        either([
            self.recording,
            self.device_fetch,
            is_some(self.unsaved_files),
            is_some(self.unsaved_drafts),
        ])
    }

    /// As [`Self::is_any_lost`], of what is cut and can be begun again.
    #[must_use]
    pub fn is_any_cut(&self) -> Option<bool> {
        either([self.transcription, is_some(self.uploads)])
    }
}

fn is_some(count: Option<u32>) -> Option<bool> {
    count.map(|count| count > 0)
}

/// What one anonymous domain has not sent yet. It is on this device's disk and is sent after
/// the next start. One change can be in two of these counts.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(deny_unknown_fields)]
pub struct WaitingChanges {
    pub files: Option<u32>,
    /// Places in the drives' folders with a change that is not sent, a deletion or a move too.
    pub folders: Option<u32>,
    pub graph: Option<u32>,
    pub jobs: Option<u32>,
    pub outbox: Option<u32>,
    pub live_drafts: Option<u32>,
}

impl WaitingChanges {
    /// As [`CloseBlockers::is_any_lost`].
    #[must_use]
    pub fn any(&self) -> Option<bool> {
        let counts = [
            self.files,
            self.folders,
            self.graph,
            self.jobs,
            self.outbox,
            self.live_drafts,
        ];
        either(counts.map(is_some))
    }
}

/// One that is so decides, whatever is unknown beside it.
fn either(facts: impl IntoIterator<Item = Option<bool>>) -> Option<bool> {
    let mut all = Some(false);
    for fact in facts {
        match fact {
            Some(true) => return Some(true),
            Some(false) => {}
            None => all = None,
        }
    }
    all
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "snake_case")]
pub enum CloseStatus {
    Safe,
    Blocked,
    #[default]
    Unknown,
    /// keeper's data is locked: a locked keeper has nothing open and serves no operation, so
    /// `keeper-cli` says this of it.
    Locked,
    /// As `locked`, of data that needs recovery first.
    Recovery,
}

/// A snapshot, never a reservation. A missing fact is unknown, including
/// the entire domain list when the host cannot establish it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(deny_unknown_fields)]
pub struct SafeToCloseVm {
    pub status: CloseStatus,
    pub blocks: CloseBlockers,
    pub waits: Option<Vec<WaitingChanges>>,
}

impl SafeToCloseVm {
    /// Safe only where every fact is known and nothing is there. What is lost for good comes
    /// before what is cut, and that before what waits: whoever may pass over the lesser one is
    /// never left without the word that the greater is unknown.
    #[must_use]
    pub fn new(blocks: CloseBlockers, waits: Option<Vec<WaitingChanges>>) -> Self {
        let waiting = waits
            .as_ref()
            .and_then(|domains| either(domains.iter().map(WaitingChanges::any)));
        let by_weight = [blocks.is_any_lost(), blocks.is_any_cut(), waiting];
        let status = match by_weight.into_iter().find(|fact| *fact != Some(false)) {
            Some(Some(_)) => CloseStatus::Blocked,
            Some(None) => CloseStatus::Unknown,
            None => CloseStatus::Safe,
        };
        Self {
            status,
            blocks,
            waits,
        }
    }
}

pub const SAFE_TO_CLOSE: &str = "app.safe_to_close";

fn schema<T: JsonSchema>() -> schemars::Schema {
    schemars::schema_for!(T)
}

const fn op(
    id: &'static str,
    summary: &'static str,
    words: &'static [&'static str],
    output: fn() -> schemars::Schema,
) -> OperationSpec {
    OperationSpec {
        id,
        kind: Kind::Query,
        effect: Effect::Read,
        summary,
        scope: Scope::App,
        private: Private::Undeclared,
        proposal: ProposalForm::None,
        input: schema::<NoInput>,
        output,
        concise: &[],
        page: None,
        cli: CliHint {
            words,
            positional: &[],
        },
        wire_forbid: &[],
        wire_fix: &[],
        to_proposal: None,
        wire_refuse: None,
        wire_gate: None,
        vectors: &[],
    }
}

/// The `app` module's catalogue.
pub static OPERATIONS: &[OperationSpec] = &[
    op(
        "app.version",
        "keeper's version, build and catalogue snapshot digest",
        &["app", "version"],
        schema::<VersionVm>,
    )
    .treats(Private::CarriesNone),
    op(
        "app.modules",
        "each module of this build: ready, absent or failed",
        &["app", "modules"],
        schema::<ModulesVm>,
    )
    .treats(Private::CarriesNone),
    op(
        "app.health",
        "whether keeper is serving, degraded or stopped",
        &["app", "health"],
        schema::<HealthVm>,
    )
    .treats(Private::CarriesNone),
    op(
        SAFE_TO_CLOSE,
        "whether keeper may be closed now, and what stands in the way, in counts; it reads only",
        &["app", "safe-to-close"],
        schema::<SafeToCloseVm>,
    )
    .treats(Private::CarriesNone),
    op(
        "app.capabilities",
        "the platform, and which operations are available here and why not",
        &["app", "capabilities"],
        schema::<AppCapabilitiesVm>,
    )
    .treats(Private::CarriesNone),
    op(
        "app.domains",
        "the caller's visible domains",
        &["app", "domains"],
        schema::<DomainsVm>,
    )
    .treats(Private::CarriesNone),
    op(
        "app.home",
        "the channel and the features resolved for this device; no domain is named",
        &["app", "home"],
        schema::<AppHomeVm>,
    )
    .treats(Private::CarriesNone),
];
