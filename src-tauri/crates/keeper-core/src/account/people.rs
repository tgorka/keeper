//! The rooms a person's addresses lead to (D-52). A person is a note of
//! `type: person` in a drive; its `handles` are read here and nowhere in the
//! page: `matrix:u/ana:example.org`, `mailto:ana@example.org`,
//! `slack:<team>/<user>`, `discord:<user>`, or a bare Matrix id or mail address.
//!
//! Not built yet: the people's story (Companion E05 S6) builds it here.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use super::AccountManager;
use crate::error::CoreError;

/// What kind of address a handle is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum HandleKindVm {
    Matrix,
    Mail,
    Slack,
    Discord,
    /// keeper does not read this form: it is shown as written.
    Unknown,
}

/// One room a handle leads to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct HandleRoomVm {
    /// The person's account that is in the room.
    pub account_id: String,
    pub room_id: String,
    pub name: String,
    /// The bridge's network, or `null` for a room of Matrix's own.
    pub network: Option<String>,
    /// A chat with them alone.
    pub direct: bool,
}

/// One handle of a note, and the rooms it leads to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct HandleRoomsVm {
    /// The handle as the note writes it.
    pub handle: String,
    pub kind: HandleKindVm,
    /// The address it leads to, to show beside the name; the handle itself when
    /// its form is not read.
    pub address: String,
    /// The direct chats with it, and the rooms of at most 20 people it is in.
    pub rooms: Vec<HandleRoomVm>,
}

impl AccountManager {
    /// What each of `handles` is and the rooms it leads to, in their order, over
    /// every account of the person's.
    pub async fn people_rooms(&self, _handles: &[String]) -> Result<Vec<HandleRoomsVm>, CoreError> {
        Err(CoreError::NotBuilt(
            "The rooms of a person are not available in this version of keeper.",
        ))
    }
}
