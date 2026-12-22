//! Bringing keeper's window to a stone (E04 S4): the link is read through
//! the agent's own door, then [`Door::open_window`] is asked. Until that is
//! built, nothing opens.
//!
//! `link.resolve` answers a domain's reach and looks up no node, so it alone
//! lets a node nobody has through; `graph.river` ([`super::NEEDS`]) knows.

use keeper_wire_api::Code;

use crate::mcp::door::{Door, ToolError};

/// Open `link`, the card's string as it came, in keeper's Atlas. `Ok` says
/// that a window came forward or was started, and nothing about it.
pub async fn open(_door: &Door, _link: &str) -> Result<(), ToolError> {
    // Named so that the launcher frame S4 sends is built and linted today.
    let _ = Door::open_window;
    Err(ToolError::new(
        Code::Unavailable,
        "keeper cannot open a stone from a card yet",
    ))
}
