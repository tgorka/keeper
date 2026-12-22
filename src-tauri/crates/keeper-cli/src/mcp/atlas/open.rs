//! Bringing keeper's window to a stone (E04 S4). Until that is built, nothing
//! opens. The rule, over one [`Session`]:
//!
//! 1. `link.resolve` with the card's link: the agent's reach. It looks up no
//!    node, so a node nobody has passes it.
//! 2. `graph.river` on the target it answered, with `focus` and `selected` the
//!    node: the node counts as read only when the frame's `selected`, or a
//!    step of its `path`, has exactly that id.
//! 3. Then, and not before, the address is built from that domain and id, and
//!    [`Session::open_window`] is asked on the same connection.
//!
//! Anything else opens nothing, and no other operation is called. The tests'
//! `mcp_common::check_opening` holds a run to this.

use keeper_wire_api::Code;

use crate::mcp::door::{Door, Session, ToolError};

/// Open `link`, the card's string as it came, in keeper's Atlas. `Ok` says
/// that a window came forward or was started, and nothing about it.
pub async fn open(_door: &Door, _link: &str) -> Result<(), ToolError> {
    // Named so that the launcher frame S4 sends is built and linted today.
    let _ = (Door::session, Session::call, Session::open_window);
    Err(ToolError::new(
        Code::Unavailable,
        "keeper cannot open a stone from a card yet",
    ))
}
