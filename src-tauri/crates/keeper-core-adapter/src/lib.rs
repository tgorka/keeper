//! What you already have, by name (story 123.8, MA/AD-10): the first
//! existing features keeper serves to its socket, its command line and the
//! agents' door, through one adapter beside a frozen `keeper-core` (DF/AD-3).
//! Nothing under `keeper-core/src` changes for it (MA-G4).
//!
//! - [`sessions::SessionsModule`]: a listed domain's agent conversations,
//!   over the `Hq` the app holds. A read goes through
//!   `keeper_hq_client::timeline::view`, never `Hq::session_view`, so it moves
//!   no read point and writes nothing (CR-1); `sessions.send` writes as the
//!   person through `Hq::send` (MA/OQ-8).
//! - [`tokens::part`]: what the agents of the person's own domain used, as
//!   `graph.level` tells it (D-87), from the reading `sessions.usage` answers.
//! - [`notes::NotesModule`]: the notes of the vaults the person ticks, over
//!   the [`notes::NotesVaults`] port the shell implements (AD-56), with the
//!   one search scan the notes view shares ([`notes::scan`]).
//! - [`agents::AgentsModule`] and [`agents::HqModule`] (socket rung B): a
//!   listed domain's agents and the person's grants, and where this device
//!   stands with the agents server.

pub mod agents;
pub mod logs;
pub mod notes;
mod notes_open;
mod notes_read;
mod notes_write;
pub mod sessions;
mod stream;
pub mod tokens;
pub mod vault_fs;

use keeper_runtime_api::{ErrorCode, OpError};

/// The answer for anything a caller cannot reach or that does not exist: the
/// dispatcher's own bytes for a domain outside the reach, so an unknown
/// session, a session of an unlisted domain and an unticked vault are one
/// answer.
pub(crate) fn not_found() -> OpError {
    OpError::new(ErrorCode::NotFound, "unknown_domain", "unknown_domain")
}

/// keeper could not read what is held now.
pub(crate) fn unavailable(what: &str, detail: impl std::fmt::Display) -> OpError {
    OpError::new(ErrorCode::Unavailable, what, detail.to_string())
}
