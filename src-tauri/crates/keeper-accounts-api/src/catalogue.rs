//! The accounts module's catalogue (story 123.7, rung `accounts`; DR-14): one
//! operation, `accounts.domains`, the verb 114.5 wrote by hand.
//!
//! Behind the `catalogue` feature, off by default: keeper-hq pins this crate
//! and builds none of it (`scripts/check-catalogue-coverage.py`).
//!
//! The answer is the view model `keeper-accounts` keeps (`DomainsVm`); its
//! shape is described here by [`DomainsAnswer`], which `keeper-accounts`'
//! tests hold to the view model it builds, field for field.

use keeper_runtime_api::{
    CliHint, Effect, Kind, OperationSpec, Private, ProposalForm, Schema, Scope,
};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::{DomainKind, FilesWrites};

/// The module's id.
pub const MODULE: &str = "accounts";

/// `(server, domain)`: the one domain a caller asks about (SR-7).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DomainTarget {
    /// The agents server's base URL, as the device was paired with it.
    pub server: String,
    /// The domain's name.
    pub domain: String,
}

/// `accounts.domains`' input.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DomainsInput {
    /// One domain only. A caller on keeper's socket always names it (the
    /// domains it may read are the ones the person listed); from inside
    /// keeper, none answers every domain of the device's server.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<DomainTarget>,
}

/// How current the view is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase")]
pub enum DomainsStateAnswer {
    NotConnected,
    Reading,
    Current,
    Offline,
    Removed,
}

/// One person in a domain, from that domain's own directory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DomainMemberAnswer {
    pub actor_id: String,
    pub name: String,
    /// The person using this device.
    pub me: bool,
}

/// One domain the device opens.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DomainAnswer {
    pub name: String,
    pub display_name: String,
    pub kind: DomainKind,
    /// The git repository the domain replaces; never a drive already cut over.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replaced_repository: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub files_writes: Option<FilesWrites>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub graph_root: Option<String>,
    /// Whether its graph takes the address of a place in a program; absent for no.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub program_locators: bool,
    /// Whether its server knows a saved panel for outside content; absent for no,
    /// and then no panel is saved to its drive.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub saved_panels_outside: bool,
    /// `null` until the domain's directory is on this device.
    pub members: Option<Vec<DomainMemberAnswer>>,
}

/// A domain the person left.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LeftDomainAnswer {
    pub name: String,
    pub display_name: String,
    pub kind: DomainKind,
    pub unsent: u32,
    pub graph_intents: u32,
    /// Changes to files, notes and pages laid by on this device; absent for none.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub unsent_files: u32,
    pub kept: bool,
    /// Its copy did not open when it was left; absent for no.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub unopened: bool,
    pub left_at_ms: i64,
}

#[allow(clippy::trivially_copy_pass_by_ref)]
fn is_zero(count: &u32) -> bool {
    *count == 0
}

/// `accounts.domains`' answer: the person's domains as the device last showed
/// them (114.5's view model).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DomainsAnswer {
    pub state: DomainsStateAnswer,
    /// When discovery last answered, in ms since the epoch.
    pub read_at_ms: Option<i64>,
    pub domains: Vec<DomainAnswer>,
    /// The domains the person left; none when one domain is asked for.
    pub left: Vec<LeftDomainAnswer>,
}

fn domains_input() -> Schema {
    schemars::schema_for!(DomainsInput)
}

fn domains_answer() -> Schema {
    schemars::schema_for!(DomainsAnswer)
}

/// The accounts module's operations.
pub static OPERATIONS: &[OperationSpec] = &[OperationSpec {
    id: "accounts.domains",
    kind: Kind::Query,
    effect: Effect::Read,
    summary: "the person's domains as this device last showed them: kind, name, people, \
              the repository each replaces, and the domains left",
    scope: Scope::Domain("/target"),
    private: Private::CarriesNone,
    proposal: ProposalForm::None,
    input: domains_input,
    output: domains_answer,
    concise: &[],
    page: None,
    cli: CliHint {
        words: &["accounts", "domains"],
        positional: &[],
    },
    wire_forbid: &[],
    wire_fix: &[],
    to_proposal: None,
    wire_refuse: None,
    wire_gate: None,
    vectors: &[],
}];
