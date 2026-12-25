//! Pure bot runtime surface — provider discovery, drive tools, context files,
//! deliverables, grant algebra, and `keeper-llm` re-exports (zero `keeper-core`,
//! zero `rusqlite`).

pub mod context_files;
pub mod deliverable;
pub mod discover;
pub mod grant;
pub mod tools;

pub use keeper_llm::{chat, error, http, quirks, sse, url};
pub use keeper_llm::{
    parse_base_url, parse_bot_target, BaseUrl, BaseUrlError, BotTargetError, Endpoint, ProviderKind,
};

use serde::{Deserialize, Serialize};
use ts_rs::TS;

/// What keeper last learned about a provider by talking to it (Story 61.1).
///
/// Serializes camelCase; stored as the `bot_providers.health_state` scalar.
/// Kept as a scalar column rather than a JSON snapshot because AD-139 bars a
/// blob in a row, and because a state the SQL can filter on is a state the
/// surface can list without reading every row into memory.
///
/// [`ProviderHealthState::Unknown`] is the default and the honest answer
/// before a probe: a capability keeper could not read is `unknown` and never
/// `false`, and a provider keeper has not called yet is the same shape of fact.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum ProviderHealthState {
    /// Never probed, or probed and the answer could not be classified.
    Unknown,
    /// The endpoint answered as itself.
    Reachable,
    /// The endpoint could not be reached at all (connection refused, DNS, TLS).
    Unreachable,
    /// The endpoint answered `401`/`403`: it is there, and the credential is
    /// not the one it wants.
    Unauthorized,
    /// keeper holds a row for this provider but the secret port has no token
    /// for it — a keychain entry deleted, or a database restored without one.
    ///
    /// A distinct state because the alternative is failing at call time, and a
    /// person who finds out their provider has no credential *while* waiting
    /// for an answer has been told too late (FR-370).
    SecretMissing,
}

impl ProviderHealthState {
    /// The string stored in `bot_providers.health_state` and sent over IPC.
    pub fn as_registry_str(&self) -> &'static str {
        match self {
            ProviderHealthState::Unknown => "unknown",
            ProviderHealthState::Reachable => "reachable",
            ProviderHealthState::Unreachable => "unreachable",
            ProviderHealthState::Unauthorized => "unauthorized",
            ProviderHealthState::SecretMissing => "secretMissing",
        }
    }

    /// Parse a stored `health_state`, defaulting to
    /// [`ProviderHealthState::Unknown`] for an absent or unrecognized value.
    ///
    /// Total on purpose, unlike [`ProviderKind::from_registry_str`]: a health
    /// state keeper cannot read is precisely "keeper does not know", so the
    /// default is the truth rather than a fallback. A `kind` has no such
    /// harmless default, which is why the two differ.
    pub fn from_registry_str(value: &str) -> Self {
        match value {
            "reachable" => ProviderHealthState::Reachable,
            "unreachable" => ProviderHealthState::Unreachable,
            "unauthorized" => ProviderHealthState::Unauthorized,
            "secretMissing" => ProviderHealthState::SecretMissing,
            _ => ProviderHealthState::Unknown,
        }
    }
}
