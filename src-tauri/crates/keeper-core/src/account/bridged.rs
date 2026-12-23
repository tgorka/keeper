//! Whether a bridge made a room, and who in it is a bridge's stand-in (D-52): the
//! one place that says either, from what this device holds. No server is asked:
//! that would tell it which room, and so whom, the person looks at.
//!
//! A bridge leaves its own state in a room it made (`m.bridge`, MSC2346, and
//! `uk.half-shot.bridge` before it), and the room list asks for that of every room
//! as it syncs (`tools/matrix-sdk-ui`). Accounts were synced before it did. So a
//! room without such state is one of two things, and the two are never one answer:
//! no bridge made it, or this device was not told yet ([`Bridged::NotKnown`]).
//!
//! **How a room becomes known.** The room list syncs over a connection of a new
//! name (`ROOM_LIST_CONNECTION`), so the server begins anew and sends every joined
//! room once more, each with all the state asked for: its `m.room.create`, which
//! every room has, and its bridge's in the same answer. When the creation of a room
//! arrives, the room is marked in the account's own store ([`mark_told`]). The SDK
//! waits for that before it keeps its place in the sync, so a keeper that ends in
//! between is sent the room again. A room joined later is told the same way, when
//! its first sync comes.

use matrix_sdk::deserialized_responses::RawAnySyncOrStrippedState;
use matrix_sdk::event_handler::EventHandlerHandle;
use matrix_sdk::ruma::events::room::create::RoomCreateEventContent;
use matrix_sdk::ruma::events::{StateEventType, SyncStateEvent};
use matrix_sdk::ruma::{RoomId, UserId};
use matrix_sdk::{Client, Room};
use serde_json::Value;

use crate::bridge;
use crate::bridges::data::{self, SELF_HOSTED_BOT_PREFIX};

/// The state events a bridge leaves in a room it made. The room list asks for
/// these; one more here has to be asked for there.
const BRIDGE_EVENTS: [&str; 2] = ["m.bridge", "uk.half-shot.bridge"];

/// Whether a bridge made a room.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Bridged {
    /// None did.
    No,
    By(Bridge),
    /// This device was not told yet, or could not read it. It is no "no": do
    /// nothing that only a room of Matrix's own allows.
    NotKnown,
}

/// The bridge a room's state names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Bridge {
    /// The network's id in keeper's catalogue, or the bridge's own word for one the
    /// catalogue does not hold.
    pub(crate) network: String,
    /// Whether the bridge said so itself, and is one `bbctl` runs. `None` where the
    /// state was written by somebody who is not that bridge, or cannot be shown to
    /// be: whoever may write state in a room can name a bridge there. Then nobody
    /// in the room is known to be a stand-in.
    pub(crate) own: Option<SelfHosted>,
}

/// Whether a bridge is one that `bbctl` runs, whose names all begin with `sh-`.
pub(crate) type SelfHosted = bool;

/// Somebody a bridge made: its bot, or who stands for a person of its network.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct StandIn<'a> {
    /// The network's id in keeper's catalogue. Never `matrix`: whoever is on Matrix
    /// is there themselves.
    pub(crate) network: &'static str,
    pub(crate) self_hosted: SelfHosted,
    /// What the network calls the person; `None` for the bridge's bot.
    pub(crate) id: Option<&'a str>,
}

/// Whose stand-in `user` is, for the account `me`, by the one rule of their names:
/// `@slackbot:…` and the other bots of `known-bots.json`; `@slack_<id>:…`, by the
/// id of a network, another name it goes by (`slackgo`) or the name of its bot
/// (`googlechat`); and each with `sh-` before it. A bridge is of the account's own
/// server, which keeps these names to it, and the account itself is no stand-in.
pub(crate) fn stand_in<'a>(user: &'a UserId, me: &UserId) -> Option<StandIn<'a>> {
    const MATRIX: &str = "matrix";
    if user == me || user.server_name() != me.server_name() {
        return None;
    }
    let name = user.localpart();
    if let Some((network, self_hosted)) = data::bot_network(name) {
        return Some(StandIn {
            network,
            self_hosted,
            id: None,
        });
    }
    let (front, id) = name.split_once('_').filter(|(_, id)| !id.is_empty())?;
    let bare = front.strip_prefix(SELF_HOSTED_BOT_PREFIX);
    let by_bot = data::bot_network(&format!("{front}bot")).map(|(network, _)| network);
    let network = by_bot
        .or_else(|| data::canonical_network_id(bare.unwrap_or(front)))
        .filter(|network| *network != MATRIX)?;
    Some(StandIn {
        network,
        self_hosted: bare.is_some(),
        id: Some(id),
    })
}

/// What a bridge's state event says; `None` when it names no network, as one does
/// that a bridge emptied when it left.
fn read(event: &Value, me: &UserId) -> Option<Bridge> {
    let content = event.get("content")?;
    let protocol = bridge::parse_bridge_protocol_id(content)?;
    let known = data::canonical_network_id(&protocol);
    let own = || {
        let bot = bridge::parse_bridge_bot(content)?;
        let sender = UserId::parse(event.get("sender")?.as_str()?).ok()?;
        let bridge = stand_in(&bot, me).filter(|bot| bot.id.is_none())?;
        let said = stand_in(&sender, me)?;
        let itself = (said.network, said.self_hosted) == (bridge.network, bridge.self_hosted);
        (known == Some(bridge.network) && itself).then_some(bridge.self_hosted)
    };
    Some(Bridge {
        own: own(),
        network: known.map_or(protocol, str::to_owned),
    })
}

/// Whether a bridge made `room`, for the account `me`, as this device knows it.
pub(crate) async fn bridged(room: &Room, me: &UserId) -> Bridged {
    let mut named = None;
    for kind in BRIDGE_EVENTS {
        let Ok(events) = room.get_state_events(StateEventType::from(kind)).await else {
            return Bridged::NotKnown;
        };
        for event in events {
            let event = match &event {
                RawAnySyncOrStrippedState::Sync(raw) => raw.deserialize_as_unchecked(),
                RawAnySyncOrStrippedState::Stripped(raw) => raw.deserialize_as_unchecked(),
            };
            let Some(bridge) = event.ok().and_then(|event| read(&event, me)) else {
                continue;
            };
            if bridge.own.is_some() {
                return Bridged::By(bridge);
            }
            named = named.or(Some(bridge));
        }
    }
    match named {
        Some(bridge) => Bridged::By(bridge),
        None if was_told(room).await => Bridged::No,
        None => Bridged::NotKnown,
    }
}

/// The key of a room's mark in the account's own store.
fn mark(room: &RoomId) -> Vec<u8> {
    format!("keeper.bridge-state-told::{room}").into_bytes()
}

async fn was_told(room: &Room) -> bool {
    let client = room.client();
    let mark = mark(room.room_id());
    let told = client.state_store().get_custom_value(&mark).await;
    matches!(told, Ok(Some(_)))
}

/// Mark each room whose creation a sync brings: with it came every kind of state
/// that is asked for. Register it before the account syncs. One that could not be
/// marked stays not known, which holds a person back and misleads nobody.
pub(crate) fn mark_told(client: &Client) -> EventHandlerHandle {
    client.add_event_handler(
        |_: SyncStateEvent<RoomCreateEventContent>, room: Room| async move {
            if was_told(&room).await {
                return;
            }
            let client = room.client();
            let mark = mark(room.room_id());
            let marked = client.state_store().set_custom_value(&mark, vec![1]);
            if marked.await.is_err() {
                tracing::warn!("a room could not be marked as told of its bridge");
            }
        },
    )
}

/// Mark `room`, which the person has just made here, before a sync tells of it: no
/// bridge made it.
pub(crate) async fn mark_made(room: &Room) {
    let client = room.client();
    let mark = mark(room.room_id());
    let marked = client.state_store().set_custom_value(&mark, vec![1]);
    if marked.await.is_err() {
        tracing::warn!("a room made here could not be marked as no bridge's");
    }
}

#[cfg(test)]
#[path = "tests/bridged.rs"]
mod tests;
