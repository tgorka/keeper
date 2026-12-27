//! The `wire` module's catalogue (KD/AD-18): `wire.settings`,
//! `wire.settings_set`, `wire.proposals` and `wire.proposal_decide`, each
//! scoped to keeper itself, with no wire rule: their class keeps every door
//! out (a read `secret`, a change `decide`; Decision (c) of the story plan).

use keeper_runtime_api::{
    CliHint, Effect, Kind, OperationSpec, Private, ProposalForm, Schema, Scope,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

/// An input that names nothing.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct NoInput {}

/// A `(server, domain)` pair (SR-7): never a bare domain name.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct WirePair {
    pub server: String,
    pub domain: String,
}

/// How a write through the wire is treated (`wire.writes`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum WriteModeName {
    Refuse,
    Propose,
    Apply,
}

impl WriteModeName {
    /// The stored spelling.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Refuse => "refuse",
            Self::Propose => "propose",
            Self::Apply => "apply",
        }
    }
}

/// Which process hosts keeper's core on this device (`daemon.mode`,
/// KD/AD-1): the app itself, or keeper's background service.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum DaemonMode {
    Embedded,
    Daemon,
}

impl DaemonMode {
    /// The stored spelling.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Embedded => "embedded",
            Self::Daemon => "daemon",
        }
    }

    /// The stored spelling read back; anything else is `None`.
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "embedded" => Some(Self::Embedded),
            "daemon" => Some(Self::Daemon),
            _ => None,
        }
    }
}

/// Which process hosts keeper's core now (KD/AD-1): keeper's background
/// service, the app itself, or the app because the background service did
/// not answer and nothing held the data directory (E02-REQ-19).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum HostState {
    Daemon,
    Embedded,
    EmbeddedFallback,
}

/// `wire.settings`' answer: the switches as `wire/state.db` holds them. A
/// value that does not parse reads as its closed default.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SettingsAnswer {
    /// The local socket serves the catalogue.
    pub enabled: bool,
    /// The reach list: the domains the socket reaches.
    pub domains: Vec<WirePair>,
    /// The group domains the socket reaches, for reading only.
    #[serde(default)]
    pub group_domains: Vec<WirePair>,
    /// How a change through the socket lands.
    pub writes: WriteModeName,
    /// The notes vaults the socket reads, by id.
    pub vaults: Vec<String>,
    /// Agents on this computer may draw their own panels in keeper.
    pub surfaces: bool,
    /// The browser extension's door (KD/AD-6), on top of `enabled`.
    pub web: bool,
    /// The companion's switch (`companion.enabled`, CO/AD-2).
    #[serde(default)]
    pub companion: bool,
    /// This device shares what it uses with the person's others
    /// (`device.share_figures`, D-91).
    #[serde(default)]
    pub share_figures: bool,
    /// Which process hosts keeper's core on this device.
    pub daemon_mode: DaemonMode,
    /// Which process hosts it now.
    pub host: HostState,
    /// Agent panels stay on this device for now: daemon mode with a sync
    /// target set, until keeper's background service opens the domains
    /// (KD/AD-11, E02-REQ-32).
    pub panels_local: bool,
    /// The domains the core's host holds now, each with why it may not be
    /// listed (`None`: it may), as keeperd's own replicas answer (E05 S1).
    /// Empty from the embedded host, whose window reads its own.
    #[serde(default)]
    pub held: Vec<HeldDomain>,
}

/// One domain the core's host holds (`SettingsAnswer::held`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct HeldDomain {
    pub server: String,
    pub domain: String,
    /// Why it may not join its list now; `None` when it may.
    #[serde(default)]
    pub eligible: Option<String>,
    /// Its list is the group domains' (`group_domains`), not the person's own
    /// (`domains`).
    #[serde(default)]
    pub group: bool,
}

/// `wire.settings_set`'s input: a field left out stays as it is.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SettingsChange {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub enabled: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub domains: Option<Vec<WirePair>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group_domains: Option<Vec<WirePair>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub writes: Option<WriteModeName>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub vaults: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub surfaces: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub web: Option<bool>,
    /// The companion's switch (`companion.enabled`, CO/AD-2): the person's
    /// alone, as the socket's is.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub companion: Option<bool>,
    /// Whether this device shares what it uses (`device.share_figures`, D-91):
    /// the person's alone too.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub share_figures: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub daemon_mode: Option<DaemonMode>,
}

/// One proposal the wire made, as the ledger records it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LedgerEntry {
    /// The module whose proposal it is (`graph`, `files`).
    pub module: String,
    pub proposal_id: String,
    pub revision: String,
    pub digest: String,
    pub server: String,
    pub domain: String,
    /// When the wire made it, in ms since the epoch.
    pub made_at_ms: u64,
    pub expires_at_ms: Option<u64>,
    /// The door the caller declared (`cli`, `mcp` or `web`); verified by nothing.
    pub door: String,
    /// The size of the change, in bytes of its JSON.
    pub bytes: u64,
    /// A gate made it a proposal under `apply`.
    pub gated: bool,
    /// What a result handed in is tied to after the approval (D-80), as the
    /// files module said it: the entry its file gets, its place, its sources.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hand_in: Option<serde_json::Value>,
}

/// `wire.proposals`' answer: the ledger, oldest first.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LedgerAnswer {
    pub entries: Vec<LedgerEntry>,
}

/// `wire.proposal_decide`'s input: a proposal the ledger holds, the digest
/// of the change as the person saw it rendered (DR-12), and the decision.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProposalDecideInput {
    pub proposal_id: String,
    pub revision: String,
    pub digest: String,
    pub approve: bool,
}

/// `wire.proposal_decide`'s answer: the module's `decide` that ran and its
/// answer, as that module gave it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ProposalDecided {
    pub operation: String,
    pub answer: serde_json::Value,
}

fn no_input() -> Schema {
    schemars::schema_for!(NoInput)
}
fn settings_answer() -> Schema {
    schemars::schema_for!(SettingsAnswer)
}
fn settings_change() -> Schema {
    schemars::schema_for!(SettingsChange)
}
fn ledger_answer() -> Schema {
    schemars::schema_for!(LedgerAnswer)
}
fn decide_input() -> Schema {
    schemars::schema_for!(ProposalDecideInput)
}
fn decided() -> Schema {
    schemars::schema_for!(ProposalDecided)
}

pub(crate) const fn local_only(
    id: &'static str,
    kind: Kind,
    effect: Effect,
    summary: &'static str,
    input: fn() -> Schema,
    output: fn() -> Schema,
    words: &'static [&'static str],
) -> OperationSpec {
    OperationSpec {
        id,
        kind,
        effect,
        summary,
        scope: Scope::App,
        private: Private::of(effect),
        proposal: ProposalForm::None,
        input,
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

/// The `wire` module's operations: `keeper`'s own, never a door's.
pub static OPERATIONS: &[OperationSpec] = &[
    local_only(
        "wire.settings",
        Kind::Query,
        Effect::Secret,
        "the local socket's switches on this device: on or off, the reach list, the write \
         mode, the ticked vaults, surfaces, the Web door and daemon mode; and the companion's",
        no_input,
        settings_answer,
        &["wire", "settings"],
    ),
    local_only(
        "wire.settings_set",
        Kind::Command,
        Effect::Decide,
        "change the local socket's switches, or the companion's, on this device; a field left \
         out stays",
        settings_change,
        settings_answer,
        &["wire", "settings-set"],
    ),
    local_only(
        "wire.proposals",
        Kind::Query,
        Effect::Secret,
        "the proposals programs made through the local socket, as this device recorded them",
        no_input,
        ledger_answer,
        &["wire", "proposals"],
    ),
    local_only(
        "wire.proposal_decide",
        Kind::Command,
        Effect::Decide,
        "approve or reject a proposal a program made through the local socket, as rendered",
        decide_input,
        decided,
        &["wire", "proposal-decide"],
    ),
];
