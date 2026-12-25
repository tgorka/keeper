//! Pure agent seed helpers shared between `keeper-agents` and
//! `keeper-core::agents::seed`.

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use ts_rs::TS;
use ulid::Ulid;

use crate::bots::chat::Effort;

/// The id of a proxy's `main` session in `drive`: derived from (drive,
/// agent, `main`), so every run of `agents init` and every host names the
/// same session (AD-368's caller-supplied id).
pub fn main_session_id(drive: &str, agent: &str) -> Ulid {
    derived_session_id(drive, agent, "main")
}

/// The id of a steward's own `duty` session (`triage`, `harvest`) in
/// `drive`, derived as [`main_session_id`] is, so every start of every host
/// serving her names the same one (R66).
pub fn steward_session_id(drive: &str, agent: &str, duty: &str) -> Ulid {
    derived_session_id(drive, agent, duty)
}

/// Deterministically derive a session ULID from `(drive, agent, name)`.
pub fn derived_session_id(drive: &str, agent: &str, name: &str) -> Ulid {
    let digest =
        Sha256::digest(format!("keeper.agents.session\n{drive}\n{agent}\n{name}").as_bytes());
    let mut bytes = [0u8; 16];
    bytes.copy_from_slice(&digest[..16]);
    Ulid::from_bytes(bytes)
}

/// A bot the person may run the seeded agents on: one of their own.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct AgentSeedBotVm {
    /// `bot:{kind}:{base}#{target}`: what the request carries back.
    pub reference: String,
    /// The bot's name.
    pub name: String,
    /// Its provider's name.
    pub provider: String,
    /// The levels its kind is sent, lowest first (R382); empty: none.
    pub efforts: Vec<Effort>,
}
