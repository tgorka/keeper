//! What a card says of each link, read from this device's replica as the
//! agent's own door (E04 S2). Until that is built, no link can be shown.

use std::time::{SystemTime, UNIX_EPOCH};

use super::{Card, Stone, CARD_VERSION};
use crate::mcp::door::{Door, ToolError};

/// The card for `links`: 1 to [`super::LINKS`] strings, as the agent gave
/// them, a repeated one too. A `NOT_FOUND` or an `INVALID_ARGUMENT` is about
/// the link, and makes [`Stone::unavailable`]; any other error is keeper not
/// answering, and is the whole call's `Err`. The card must pass
/// [`Card::check`], which allows only [`super::is_plain`] characters.
pub async fn show(_door: &Door, links: &[String]) -> Result<Card, ToolError> {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    Ok(Card {
        v: CARD_VERSION,
        as_of_ms: u64::try_from(now.as_millis()).unwrap_or(u64::MAX),
        stones: links.iter().map(|link| Stone::unavailable(link)).collect(),
    })
}
