//! Whether a bridge made a room, and who in it is a bridge's stand-in (D-53): the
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
//! arrives, the room is among the told ones in the account's own store ([`Told`],
//! [`mark_told`]). The SDK waits for that before it keeps its place in the sync, so
//! a keeper that ends in between is sent the room again. A room joined later is
//! told the same way, when its first sync comes.

use std::collections::HashSet;
use std::sync::Arc;
use std::time::Duration;

use matrix_sdk::deserialized_responses::RawAnySyncOrStrippedState;
use matrix_sdk::event_handler::EventHandlerHandle;
use matrix_sdk::ruma::events::room::create::RoomCreateEventContent;
use matrix_sdk::ruma::events::{StateEventType, SyncStateEvent};
use matrix_sdk::ruma::{OwnedRoomId, OwnedUserId, RoomId, UserId};
use matrix_sdk::sync::{RoomUpdates, State};
use matrix_sdk::{Client, Room};
use serde_json::Value;
use tokio::sync::broadcast::error::{RecvError, TryRecvError};
use tokio::sync::broadcast::Receiver;
use tokio::sync::Mutex;
use tokio::task::JoinHandle;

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
    /// The bridge itself, where it said so itself. `None` where the state was written
    /// by somebody who is not that bridge, or cannot be shown to be: whoever may
    /// write state in a room can name a bridge there. Then nobody in the room is
    /// known to be a stand-in, nor to be a bridge's bot.
    pub(crate) own: Option<Own>,
}

/// A bridge, as it says of itself.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Own {
    /// Whether `bbctl` runs it: its names all begin with `sh-` then.
    pub(crate) self_hosted: bool,
    /// The one bot it calls its own, on the server its state came from.
    pub(crate) bot: OwnedUserId,
}

impl Bridged {
    /// Whether `user` is the own bot of the bridge that is known to have made this
    /// room: nobody the person writes to. A name proves nothing without the room:
    /// where no bridge made it, or that is not known, `@slackbot` is somebody.
    pub(crate) fn is_own_bot(&self, user: &UserId) -> bool {
        let Self::By(bridge) = self else {
            return false;
        };
        bridge.own.as_ref().is_some_and(|own| own.bot == user)
    }
}

/// Somebody a bridge made: its bot, or who stands for a person of its network.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct StandIn<'a> {
    /// The network's id in keeper's catalogue. Never `matrix`: whoever is on Matrix
    /// is there themselves.
    pub(crate) network: &'static str,
    pub(crate) self_hosted: bool,
    /// What the network calls the person; `None` for the bridge's bot.
    pub(crate) id: Option<&'a str>,
}

/// Whose stand-in `user` is, for the account `me`, by the one rule of their names:
/// `@slackbot:…` and the other bots of `known-bots.json`; `@slack_<id>:…`, by the
/// id of a network, another name it goes by (`slackgo`) or the name of its bot
/// (`googlechat`); and each with `sh-` before it. A bridge is of the account's own
/// server, which keeps these names to it, and the account itself is no stand-in.
///
/// That is what they are called, and on a server without that bridge anybody may be
/// called so: leave nobody out, and refuse nobody, before a room says that the
/// bridge is there ([`bridged`], [`Bridge::own`]).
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
        let self_hosted = bridge.self_hosted;
        (known == Some(bridge.network) && itself).then(|| Own {
            self_hosted,
            bot: bot.clone(),
        })
    };
    Some(Bridge {
        own: own(),
        network: known.map_or(protocol, str::to_owned),
    })
}

/// Whether a bridge made `room`, for the account `me`, as this device knows it.
/// Whoever asks about many rooms loads [`Told`] once and asks [`bridged_among`].
pub(crate) async fn bridged(room: &Room, me: &UserId) -> Bridged {
    let told = Told::load(&room.client()).await;
    match bridged_among(room, me, &told).await {
        Bridged::NotKnown if was_made(room).await => Bridged::No,
        known => known,
    }
}

/// [`bridged`], where the rooms the account was told of are at hand.
pub(crate) async fn bridged_among(room: &Room, me: &UserId, told: &Told) -> Bridged {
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
        None if told.holds(room.room_id()) => Bridged::No,
        None => Bridged::NotKnown,
    }
}

/// The rooms whose bridge state a sync brought, if they have any.
#[derive(Debug, Default)]
pub(crate) struct Told(HashSet<OwnedRoomId>);

/// Where an account's own store keeps [`Told`].
const TOLD: &[u8] = b"keeper.bridge-state-told";

impl Told {
    /// As the account's store holds them; none where it cannot be read, which holds
    /// a person back and misleads nobody.
    pub(crate) async fn load(client: &Client) -> Self {
        Self::read(client).await.unwrap_or_default()
    }

    /// `None` where the store could not be read: nothing is to be written over it.
    async fn read(client: &Client) -> Option<Self> {
        let kept = client.state_store().get_custom_value(TOLD).await.ok()?;
        let rooms = kept.and_then(|kept| serde_json::from_slice(&kept).ok());
        Some(Self(rooms.unwrap_or_default()))
    }

    fn holds(&self, room: &RoomId) -> bool {
        self.0.contains(room)
    }

    /// Add `rooms` to them, in the store first.
    async fn add(&mut self, client: &Client, rooms: Vec<OwnedRoomId>) -> Option<()> {
        let all: Vec<&OwnedRoomId> = self.0.iter().chain(&rooms).collect();
        let all = serde_json::to_vec(&all).ok()?;
        client
            .state_store()
            .set_custom_value(TOLD, all)
            .await
            .ok()?;
        self.0.extend(rooms);
        Some(())
    }
}

/// The rooms of a sync's `updates` whose creation it brought.
fn created(updates: &RoomUpdates) -> impl Iterator<Item = &OwnedRoomId> {
    let joined = updates.joined.iter();
    joined.filter_map(|(room, update)| {
        let (State::Before(state) | State::After(state)) = &update.state;
        let is = |kind: Option<String>| kind.as_deref() == Some("m.room.create");
        let mut kinds = state.iter().map(|raw| raw.get_field("type").ok().flatten());
        kinds.any(is).then_some(room)
    })
}

/// What is still to be kept in [`Told`], and the syncs that say it.
struct Telling {
    /// Every answer of the server since it was last drained.
    updates: Receiver<RoomUpdates>,
    /// What was told so far, once it was read.
    told: Option<Told>,
    /// Told, and not in the store yet.
    waiting: HashSet<OwnedRoomId>,
    /// The store refused what the last answer told, and the sync was held up for it
    /// long enough.
    gave_up: bool,
}

impl Telling {
    /// Take in every answer there is, and keep none of them.
    fn drain(&mut self) {
        loop {
            match self.updates.try_recv() {
                Ok(answer) => {
                    self.waiting.extend(created(&answer).cloned());
                    self.gave_up = false;
                }
                Err(TryRecvError::Lagged(_)) => {}
                Err(TryRecvError::Empty | TryRecvError::Closed) => return,
            }
        }
    }

    /// Write what waits, all of it at once; `None` while the store refuses it.
    async fn keep(&mut self, client: &Client) -> Option<()> {
        if self.waiting.is_empty() {
            return Some(());
        }
        if self.told.is_none() {
            self.told = Told::read(client).await;
        }
        let told = self.told.as_mut()?;
        let new = self.waiting.iter().filter(|room| !told.holds(room));
        let new: Vec<OwnedRoomId> = new.cloned().collect();
        if !new.is_empty() {
            told.add(client, new).await?;
        }
        self.waiting.clear();
        Some(())
    }
}

/// How long a sync is held up for a store that refuses, between one try and the next.
const TRIES: [Duration; 3] = [
    Duration::from_millis(50),
    Duration::from_millis(200),
    Duration::from_millis(500),
];

/// What remembers which rooms a sync told of their bridge, for one account.
pub(crate) struct Teller {
    handler: EventHandlerHandle,
    task: JoinHandle<()>,
    #[cfg(test)]
    telling: Arc<Mutex<Telling>>,
}

/// Remember each room whose creation a sync brings: with it came every kind of
/// state that is asked for. Begin before the account syncs, and [`Teller::stop`]
/// after its last sync: what a sync brings with nobody here to remember it is not
/// sent again.
///
/// The SDK waits for a handler before it keeps its place in the sync, calls it for
/// one room of an answer after another, and says before the first which rooms the
/// answer is of. So the first call writes for all of them, and the sync goes on when
/// that is done. A store that refuses holds the sync up for a moment; then the rooms
/// wait in memory, and are written with the next answer the store takes them, over
/// the same connection. Beside that every answer is taken in as it comes, so none
/// is held until a room is made.
pub(crate) fn mark_told(client: &Client) -> Teller {
    let telling = Arc::new(Mutex::new(Telling {
        updates: client.subscribe_to_all_room_updates(),
        told: None,
        waiting: HashSet::new(),
        gave_up: false,
    }));
    let kept = Arc::clone(&telling);
    let handler = client.add_event_handler(
        move |_: SyncStateEvent<RoomCreateEventContent>, room: Room| {
            let telling = Arc::clone(&kept);
            async move {
                let mut telling = telling.lock().await;
                telling.drain();
                telling.waiting.insert(room.room_id().to_owned());
                if telling.gave_up {
                    return;
                }
                let client = room.client();
                for wait in TRIES {
                    if telling.keep(&client).await.is_some() {
                        return;
                    }
                    tokio::time::sleep(wait).await;
                }
                telling.gave_up = telling.keep(&client).await.is_none();
                if telling.gave_up {
                    tracing::warn!("the rooms told of their bridge are not kept yet");
                }
            }
        },
    );
    let mut answers = client.subscribe_to_all_room_updates();
    let (kept, client) = (Arc::clone(&telling), client.clone());
    let task = tokio::spawn(async move {
        while !matches!(answers.recv().await, Err(RecvError::Closed)) {
            let mut telling = kept.lock().await;
            telling.drain();
            // Refused again, it is tried with the next answer.
            let _ = telling.keep(&client).await;
        }
    });
    Teller {
        handler,
        task,
        #[cfg(test)]
        telling,
    }
}

impl Teller {
    /// Remember no more. Nothing of the account's store is held after it.
    pub(crate) async fn stop(mut self, client: &Client) {
        client.remove_event_handler(self.handler.clone());
        self.task.abort();
        let _ = (&mut self.task).await;
    }
}

impl Drop for Teller {
    fn drop(&mut self) {
        self.task.abort();
    }
}

/// Where an account's own store keeps that `room` was made here. A key a room, and
/// never a place in [`Told`]: that list has one writer, which holds it in memory.
fn made(room: &RoomId) -> Vec<u8> {
    format!("keeper.room-made-here::{room}").into_bytes()
}

/// Remember that the person has just made `room` here, before a sync tells of it:
/// no bridge did.
pub(crate) async fn mark_made(room: &Room) {
    let client = room.client();
    let key = made(room.room_id());
    let marked = client.state_store().set_custom_value(&key, vec![1]);
    if marked.await.is_err() {
        tracing::warn!("a room made here could not be remembered as no bridge's");
    }
}

async fn was_made(room: &Room) -> bool {
    let client = room.client();
    let key = made(room.room_id());
    let marked = client.state_store().get_custom_value(&key).await;
    matches!(marked, Ok(Some(_)))
}

#[cfg(test)]
#[path = "tests/bridged.rs"]
mod tests;
