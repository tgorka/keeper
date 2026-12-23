//! A group room and its people (D-52): made private and encrypted on one
//! account, its people seen, invited, removed, and the room renamed, as far as
//! the room lets this account. No operation of the catalogue does any of it.
//!
//! Not built yet: the group rooms' story (Companion E05 S4) builds it here.

use serde::{Deserialize, Serialize};
use ts_rs::TS;

use super::AccountManager;
use crate::error::CoreError;

/// A room just made, and who could not be invited to it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct RoomCreatedVm {
    pub account_id: String,
    pub room_id: String,
    /// The people the server would not invite; the room stands without them.
    pub refused: Vec<InvitationRefusedVm>,
}

/// One invitation the server refused.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct InvitationRefusedVm {
    pub user_id: String,
    /// Why, in a sentence.
    pub reason: String,
}

/// What somebody may do in a room, by its power levels.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum RoomRoleVm {
    Admin,
    Moderator,
    Member,
}

/// Somebody in a room, or invited to it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct RoomPersonVm {
    pub user_id: String,
    pub name: String,
    /// The address as a person's note writes it in `handles`: `matrix:u/ana:example.org`.
    pub handle: String,
    pub role: RoomRoleVm,
    /// Invited and not in the room yet.
    pub invited: bool,
    /// The person's own account.
    pub own: bool,
    /// Whether this account may remove them.
    pub removable: bool,
}

/// A room's people, and what this account may change there.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct RoomPeopleVm {
    /// At most the first 200, or the first 200 a search by name found.
    pub people: Vec<RoomPersonVm>,
    /// How many are in the room or invited to it, all told.
    #[ts(type = "number")]
    pub total: u32,
    /// The network whose bridge made the room: its people are seen here and
    /// changed there. `null` for a room of Matrix's own.
    pub network: Option<String>,
    pub can_invite: bool,
    /// Whether this account may change the name (`m.room.name`).
    pub can_rename: bool,
    /// Whether it may change the topic (`m.room.topic`): a room may allow the one
    /// and not the other.
    pub can_set_topic: bool,
}

const UNBUILT: CoreError = CoreError::NotBuilt(
    "Group rooms and their people are not available in this version of keeper.",
);

impl AccountManager {
    /// Make a private, encrypted room named `name` on `account_id` and invite
    /// `people` (Matrix ids) to it.
    pub async fn create_room(
        &self,
        _account_id: &str,
        _name: &str,
        _people: &[String],
    ) -> Result<RoomCreatedVm, CoreError> {
        Err(UNBUILT)
    }

    /// Who is in the room; those whose name holds `named`, when one is given.
    pub async fn room_people(
        &self,
        _account_id: &str,
        _room_id: &str,
        _named: Option<&str>,
    ) -> Result<RoomPeopleVm, CoreError> {
        Err(UNBUILT)
    }

    /// Remove `user_id` from the room.
    pub async fn remove_person(
        &self,
        _account_id: &str,
        _room_id: &str,
        _user_id: &str,
    ) -> Result<(), CoreError> {
        Err(UNBUILT)
    }

    /// Change the room's name, for everyone in it.
    pub async fn rename_room(
        &self,
        _account_id: &str,
        _room_id: &str,
        _name: &str,
    ) -> Result<(), CoreError> {
        Err(UNBUILT)
    }
}
