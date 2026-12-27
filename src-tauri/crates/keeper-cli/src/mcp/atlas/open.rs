//! Bringing keeper's window to a stone (E04 S4), over one [`Session`]:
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

use keeper_link_api::{node_link, view_link};
use keeper_wire_api::{Code, Detail};
use serde_json::{json, Value};

use super::{is_node_link, NEEDS, WAIT};
use crate::mcp::door::{Door, ToolError};

/// What a person reads where keeper took longer than [`WAIT`].
const LATE: &str = "keeper did not answer in time";

/// The one answer for a link that opens nothing, whatever the cause: no node
/// link, a domain out of the agent's reach, or a node that is not there.
fn not_found() -> ToolError {
    ToolError::fixed(Code::NotFound)
}

/// A read's refusal. One about the link is [`not_found`]; any other is keeper
/// not answering, and keeps its own sentence.
fn refused(error: ToolError) -> ToolError {
    if error.code == Code::NotFound.as_str()
        || error.code == Code::InvalidArgument.as_str()
        || (error.code == Code::Refused.as_str()
            && error.message == keeper_wire_api::sentence(Code::Refused, "private"))
    {
        not_found()
    } else {
        error
    }
}

/// Whether the River's `frame` holds `node` itself.
fn holds(frame: &Value, node: &str) -> bool {
    let steps = frame["path"].as_array().map_or(&[][..], Vec::as_slice);
    frame["selected"]["id"] == node || steps.iter().any(|step| step["id"] == node)
}

/// Open `link`, the card's string as it came, in keeper's Atlas. `Ok` says
/// that a window came forward or was started, and nothing about it.
pub async fn open(door: &Door, link: &str) -> Result<(), ToolError> {
    if !is_node_link(link) {
        return Err(not_found());
    }
    // Past it what is asked is dropped, which cancels it at keeper.
    tokio::time::timeout(WAIT, open_node(door, link))
        .await
        .map_err(|_| ToolError::new(Code::DeadlineExceeded, LATE))?
}

async fn open_node(door: &Door, link: &str) -> Result<(), ToolError> {
    let [resolve, river] = NEEDS;
    let session = door.session().await?;
    let target = session
        .call(resolve, json!({"link": link}), Detail::Full)
        .await
        .map_err(refused)?;
    let [Some(server), Some(domain), Some(node)] =
        ["server", "domain", "node"].map(|field| target[field].as_str())
    else {
        return Err(not_found());
    };
    let place = json!({
        "target": {"server": server, "domain": domain},
        "focus": node,
        "selected": node,
        "budget": 1
    });
    let frame = session
        .call(river, place, Detail::Full)
        .await
        .map_err(refused)?;
    if !holds(&frame, node) {
        return Err(not_found());
    }
    let address = view_link("journey", Some(&node_link(domain, node)));
    session.open_window(address).await
}
