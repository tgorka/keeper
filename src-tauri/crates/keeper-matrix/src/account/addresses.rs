//! A room's address and the rooms it leads to (D-53). A room is written
//! `matrix:roomid/abc:example.org`, as the Matrix URI scheme writes it: in a
//! session's README, and in the draft another program leaves. The commands of an
//! open room take an account and a room id. This is the one place that goes from
//! the one to the other and back; the page never reads an address itself.

use std::sync::Arc;

use matrix_sdk::ruma::matrix_uri::MatrixId;
use matrix_sdk::ruma::{MatrixUri, OwnedRoomId, RoomId};
use matrix_sdk::RoomState;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use super::{resolved_room_name, AccountManager};
use crate::bridge;
use keeper_core::error::{CoreError, SendError};
use keeper_core::platform::Platform;

/// One of the person's accounts that is in a room, and the room as it sees it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct AddressedRoomVm {
    pub account_id: String,
    pub room_id: String,
    pub name: String,
    /// The bridge's network, or `null` for a room of Matrix's own.
    pub network: Option<String>,
    /// How many are in the room, the person among them, as this device knows it.
    #[ts(type = "number")]
    pub members: u64,
}

/// One address, read.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct AddressVm {
    /// The address as it was given.
    pub address: String,
    /// The room's address as keeper writes it, or `null` when the one given names
    /// no room by its id.
    pub uri: Option<String>,
    /// Each account of the person's that is in the room: none when `uri` is
    /// `null`, or when no account live now is in it.
    pub rooms: Vec<AddressedRoomVm>,
}

/// The room `address` names by its id: a Matrix URI, `matrix:roomid/…`, or the
/// bare id. An alias names no room for good, so it is not read.
fn room_at(address: &str) -> Option<OwnedRoomId> {
    let address = address.trim();
    if let Ok(room) = RoomId::parse(address) {
        return Some(room);
    }
    match MatrixUri::parse(address).ok()?.id() {
        MatrixId::Room(room) => Some(room.clone()),
        _ => None,
    }
}

/// `room`'s address, with no server to ask and no action in it.
fn uri_of(room: &RoomId) -> String {
    room.matrix_uri(false).to_string()
}

/// `address` as keeper writes a room's, or `None` when it names no room by its id. Two
/// addresses are of one room when these are the same; no room is looked up for it.
#[must_use]
pub fn uri_at(address: &str) -> Option<String> {
    room_at(address).as_deref().map(uri_of)
}

/// Whether `address` is a room's address as keeper writes it: the one spelling that
/// goes into a file, and leads back to its room.
pub fn is_as_written(address: &str) -> bool {
    uri_at(address).as_deref() == Some(address)
}

impl AccountManager {
    /// What each of `addresses` is, in their order, and the person's accounts
    /// that are in its room. It reads what this device holds and asks no server.
    pub async fn rooms_at(&self, addresses: &[String]) -> Vec<AddressVm> {
        let clients: Vec<_> = {
            let accounts = self.accounts.lock().await;
            let live = accounts.iter();
            live.map(|(id, handle)| (id.clone(), handle.client.clone()))
                .collect()
        };
        let mut read = Vec::with_capacity(addresses.len());
        for address in addresses {
            let room_id = room_at(address);
            let mut rooms = Vec::new();
            for (account_id, client) in &clients {
                let held = room_id.as_deref().and_then(|id| client.get_room(id));
                let Some(room) = held.filter(|room| room.state() == RoomState::Joined) else {
                    continue;
                };
                rooms.push(AddressedRoomVm {
                    account_id: account_id.clone(),
                    room_id: room.room_id().to_string(),
                    name: resolved_room_name(&room, room.room_id().as_str()).await,
                    network: bridge::room_bridge_network(&room).await,
                    members: room.joined_members_count(),
                });
            }
            rooms.sort_by(|a, b| a.account_id.cmp(&b.account_id));
            read.push(AddressVm {
                address: address.clone(),
                uri: room_id.as_deref().map(uri_of),
                rooms,
            });
        }
        read
    }

    /// Approve the draft a program left for `address`, as [`Self::send_approval`]
    /// approves the person's own, to the account and the room the person was shown.
    /// Whether that account is in that room still, and the address leads there, is
    /// looked at here, now: a page may show what was. Where it does not, or the
    /// account signed out, nothing is sent and nothing is held for Undo.
    pub async fn send_drafted(
        &self,
        platform: &Arc<dyn Platform>,
        address: &str,
        account_id: &str,
        room_id: &str,
        body: &str,
    ) -> Result<(), CoreError> {
        let read = self.rooms_at(&[address.to_owned()]).await;
        let mut rooms = read.iter().flat_map(|address| &address.rooms);
        if !rooms.any(|room| room.account_id == account_id && room.room_id == room_id) {
            return Err(SendError::RoomNotFound.into());
        }
        self.send_approval(platform, account_id, room_id, body)
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::account::tests::homeserver::{
        bridge_state, member, room_state, state, sync, Homeserver, Person, BEN,
    };
    use serde_json::json;

    #[test]
    fn an_address_is_a_room_by_its_id_and_nothing_else() {
        let room: OwnedRoomId = RoomId::parse("!abc:example.org").expect("a room id");
        for address in [
            "!abc:example.org",
            "matrix:roomid/abc:example.org",
            " matrix:roomid/abc:example.org ",
            "matrix:roomid/abc:example.org?via=one.example",
        ] {
            assert_eq!(room_at(address).as_ref(), Some(&room), "{address}");
            let uri = uri_at(address);
            assert_eq!(uri.as_deref(), Some("matrix:roomid/abc:example.org"));
        }
        assert_eq!(uri_of(&room), "matrix:roomid/abc:example.org");
        for address in [
            "",
            "abc",
            "#general:example.org",
            "matrix:r/general:example.org",
            "matrix:u/ana:example.org",
            "matrix:roomid/abc:example.org/e/event",
            "https://matrix.to/#/!abc:example.org",
            "keeper://d/work/node/n",
        ] {
            assert_eq!(room_at(address), None, "{address}");
            assert_eq!(uri_at(address), None, "{address}");
        }
    }

    /// Characters an id may hold survive the way there and back.
    #[test]
    fn an_address_leads_back_to_its_room() {
        for id in ["!a/b?c#d%e:example.org", "!żółć:example.org"] {
            let room: OwnedRoomId = RoomId::parse(id).expect("a room id");
            assert!(is_as_written(&uri_of(&room)), "{id}");
            assert_eq!(room_at(&uri_of(&room)), Some(room), "{id}");
        }
    }

    #[test]
    fn one_spelling_of_an_address_is_the_written_one() {
        assert!(is_as_written("matrix:roomid/abc:example.org"));
        for address in [
            "",
            "!abc:example.org",
            "matrix:roomid/",
            "matrix:roomid//",
            "matrix:roomid/abc:example.org/",
            "matrix:roomid/abc:example.org ",
            "matrix:roomid/a bc:example.org",
            "matrix:roomid/a\\bc:example.org",
            "matrix:roomid/a\u{1}bc:example.org",
            "matrix:roomid/abc:example.org?via=one.example",
            "matrix:roomid/abc:example.org/e/event",
            "matrix:r/general:example.org",
        ] {
            assert!(!is_as_written(address), "{address:?}");
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_address_names_each_account_that_is_in_its_room() {
        let server = Homeserver::new();
        let mut held = room_state(BEN);
        held.push(state("m.room.name", "", BEN, json!({ "name": "Team" }), 5));
        held.push(bridge_state("slack", "Slack", 6));
        held.push(member("@cy:h", BEN, "join", 7));
        let first = sync(1, "!team:h", held, Vec::new(), false);
        let (person, _client) = Person::with_rooms(&server, "acct", first).await;
        let asked = ["matrix:roomid/team:h", "!elsewhere:h", "nonsense"].map(str::to_owned);
        let before = server.requests().len();
        let read = person.manager.rooms_at(&asked).await;
        assert_eq!(server.requests().len(), before, "no server was asked");
        assert_eq!(read.len(), 3);
        assert_eq!(read[0].uri.as_deref(), Some("matrix:roomid/team:h"));
        let [room] = read[0].rooms.as_slice() else {
            panic!("one account: {:?}", read[0]);
        };
        assert_eq!(
            (room.account_id.as_str(), room.room_id.as_str()),
            ("acct", "!team:h")
        );
        assert_eq!(
            (room.name.as_str(), room.network.as_deref()),
            ("Team", Some("Slack"))
        );
        assert_eq!(read[1].uri.as_deref(), Some("matrix:roomid/elsewhere:h"));
        assert!(read[1].rooms.is_empty(), "in none of the accounts");
        assert_eq!((&read[2].uri, read[2].rooms.len()), (&None, 0));
    }
}
