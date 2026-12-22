//! One room as the inbox draws it, for a window that holds no inbox (D-52):
//! Rust keeps one inbox subscription, and a second window's would stop the main
//! window's, so the messages window asks for its one row here and again when
//! the room's timeline moves.
//!
//! Not built yet: the messages window's story (Companion E05 S2) builds it here.

use super::AccountManager;
use crate::error::CoreError;
use crate::vm::InboxRoomVm;

impl AccountManager {
    /// `room_id`'s row as `account_id`'s inbox would show it, or `None` when the
    /// account is not in it.
    pub async fn conversation_room(
        &self,
        _account_id: &str,
        _room_id: &str,
    ) -> Result<Option<InboxRoomVm>, CoreError> {
        Err(CoreError::NotBuilt(
            "A room's own window is not available in this version of keeper.",
        ))
    }
}
