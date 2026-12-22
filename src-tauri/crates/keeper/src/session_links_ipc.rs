//! A session's `rooms` and `people` in its README (D-52): one entry of one key
//! added or taken out of the text, every other byte as it was. The page reads
//! and saves the file; nothing here touches a drive.
//!
//! Not built yet: the session links' story (Companion E05 S7) builds it here.

use keeper_core::error::CoreError;
use keeper_core::vm::IpcError;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::ipc::to_ipc_error;

/// A list in a session's README.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum SessionLinkKey {
    /// Matrix URIs of rooms.
    Rooms,
    /// Paths of people's notes from the drive's root.
    People,
}

/// Add `value` to list `key` of the README `text`, or take it out when `remove`:
/// answers the whole new text, the same as `text` when nothing had to change.
#[tauri::command]
pub fn session_links_edit(
    text: String,
    key: SessionLinkKey,
    value: String,
    remove: bool,
) -> Result<String, IpcError> {
    let _ = (text, key, value, remove);
    Err(to_ipc_error(CoreError::NotBuilt(
        "Linking a session to rooms and people is not available in this version of keeper.",
    )))
}
