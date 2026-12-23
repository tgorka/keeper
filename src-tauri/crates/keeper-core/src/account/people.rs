//! The rooms a person's addresses lead to (D-52). A person is a note of
//! `type: person` in a drive; its `handles` are read here and nowhere in the
//! page: `matrix:u/ana:example.org`, `mailto:ana@example.org`,
//! `slack:<team>/<user>`, `discord:<user>`, or a bare Matrix id or mail address.
//!
//! A note is text anybody with write access to its drive may have changed. So a
//! handle is matched whole and never guessed at, one that leads nowhere finds
//! nothing, and what a room or a person is called stays out of every error and
//! every log line.
//!
//! A person's rooms are the direct chats with them, by the person's own list of
//! those, and the rooms of at most [`MOST_PEOPLE`] they are in: a larger one is
//! not theirs in particular. It is left out by its count, before anybody in it
//! is read.

use std::sync::Arc;
use std::time::Duration;

use futures_util::{stream, StreamExt, TryStreamExt};
use matrix_sdk::config::RequestConfig;
use matrix_sdk::deserialized_responses::RawAnySyncOrStrippedState;
use matrix_sdk::ruma::api::client::state::get_state_events;
use matrix_sdk::ruma::api::error::ErrorKind;
use matrix_sdk::ruma::events::StateEventType;
use matrix_sdk::ruma::matrix_uri::MatrixId;
use matrix_sdk::ruma::{MatrixUri, OwnedUserId, UserId};
use matrix_sdk::{Client, Room};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use ts_rs::TS;

use super::{resolved_room_name, AccountManager};
use crate::bridge;
use crate::bridges::data;
use crate::error::{AccountError, CoreError};
use crate::platform::Platform;
use crate::registry;

/// The most people a room of theirs holds, the person among them.
const MOST_PEOPLE: u64 = 20;
/// How many rooms are looked into at a time.
const AT_ONCE: usize = 8;
/// The longest the people of one room are waited for.
const ROOM_WAIT: Duration = Duration::from_secs(10);
/// The longest handle that is read, in bytes: a Matrix id has at most 255.
const LONGEST: usize = 512;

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

/// Whom a handle leads to.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Whom {
    /// Nobody keeper can find a room with: a mail address, or what it does not read.
    Nobody,
    User(OwnedUserId),
    /// A bridge's stand-in, whose name ends with `id`, in a room of `network`.
    StandIn {
        network: &'static str,
        id: String,
    },
}

/// A handle, read.
struct Handle {
    kind: HandleKindVm,
    address: String,
    whom: Whom,
}

/// `text` without `scheme`, which is matched whatever its case.
fn after<'a>(text: &'a str, scheme: &str) -> Option<&'a str> {
    let (front, rest) = text.split_at_checked(scheme.len())?;
    front.eq_ignore_ascii_case(scheme).then_some(rest)
}

/// Whether `text` is an id as Slack and Discord write them.
fn is_id(text: &str, holds: fn(&u8) -> bool) -> bool {
    !text.is_empty() && text.bytes().all(|byte| holds(&byte))
}

/// Whether `text` is one mail address and nothing beside it.
fn is_mail(text: &str) -> bool {
    let Some((name, server)) = text.rsplit_once('@') else {
        return false;
    };
    let plain =
        |c: char| !c.is_whitespace() && !c.is_control() && !"@:/?#<>()[],;\"\\%".contains(c);
    !name.is_empty()
        && name.chars().all(plain)
        && server.contains('.')
        && server.split('.').all(|label| !label.is_empty())
        && server
            .chars()
            .all(|c| c.is_alphanumeric() || c == '-' || c == '.')
}

impl Handle {
    fn read(written: &str) -> Self {
        let text = written.trim();
        let of = |kind, address: &str, whom| Self {
            kind,
            address: address.to_owned(),
            whom,
        };
        if text.len() > LONGEST {
            return of(HandleKindVm::Unknown, written, Whom::Nobody);
        }
        let user = UserId::parse(text)
            .ok()
            .or_else(|| match MatrixUri::parse(text).ok()?.id() {
                MatrixId::User(user) => Some(user.clone()),
                _ => None,
            });
        if let Some(user) = user {
            return Self {
                kind: HandleKindVm::Matrix,
                address: user.to_string(),
                whom: Whom::User(user),
            };
        }
        let mail = after(text, "mailto:").unwrap_or(text);
        if is_mail(mail) {
            return of(HandleKindVm::Mail, mail, Whom::Nobody);
        }
        let slack = after(text, "slack:").and_then(|rest| rest.split_once('/'));
        if let Some((team, user)) = slack {
            if is_id(team, u8::is_ascii_alphanumeric) && is_id(user, u8::is_ascii_alphanumeric) {
                // mautrix-slack's `slackid.MakeUserID`, in lower case.
                let id = format!("{team}-{user}").to_ascii_lowercase();
                let whom = Whom::StandIn {
                    network: "slack",
                    id,
                };
                return of(HandleKindVm::Slack, text, whom);
            }
        }
        if let Some(user) = after(text, "discord:").filter(|id| is_id(id, u8::is_ascii_digit)) {
            let whom = Whom::StandIn {
                network: "discord",
                id: user.to_owned(),
            };
            return of(HandleKindVm::Discord, text, whom);
        }
        of(HandleKindVm::Unknown, written, Whom::Nobody)
    }
}

/// Whether a stand-in called `name` stands for `id`: the name ends with it, and
/// not in the middle of a longer id.
fn stands_for(name: &str, id: &str) -> bool {
    name.strip_suffix(id)
        .is_some_and(|front| !front.ends_with(|c: char| c.is_ascii_alphanumeric()))
}

impl Whom {
    /// Whether `user` is them on the account `me`, as far as a name says: a
    /// stand-in is one only in a room its own bridge made ([`bridge_of`]).
    fn may_be(&self, user: &UserId, me: &UserId) -> bool {
        match self {
            Self::Nobody => false,
            // The person is in every room of theirs.
            Self::User(id) => id == user && user != me,
            Self::StandIn { id, .. } => {
                user.server_name() == me.server_name() && stands_for(user.localpart(), id)
            }
        }
    }
}

/// The network whose bridge made a room, and what the bridge calls it.
struct Bridged {
    network: &'static str,
    label: Option<String>,
}

/// The state events a bridge leaves in a room it made (MSC2346, and before it).
const BRIDGE_EVENTS: [&str; 2] = ["m.bridge", "uk.half-shot.bridge"];

/// What a bridge's state event says, when a bridge of the account's own server
/// said it. Anybody who may write state in a room can write one that names a
/// bridge. So the bot it names is one keeper knows as that network's, and the
/// event is that bot's own or, in a chat a stand-in opened, a stand-in's under
/// the name the bridge gives them: a server keeps both kinds of name to its bridge.
fn bridged(event: &Value, me: &UserId) -> Option<Bridged> {
    let content = event.get("content")?;
    let protocol = bridge::parse_bridge_protocol_id(content)?;
    let network = data::canonical_network_id(&protocol)?;
    let bot = bridge::parse_bridge_bot(content)?;
    let known = data::bot_network(bot.localpart()).is_some_and(|(of, _)| of == network);
    let sender = UserId::parse(event.get("sender")?.as_str()?).ok()?;
    let own = [&bot, &sender]
        .iter()
        .all(|id| id.server_name() == me.server_name());
    let said = sender == bot
        || (sender.localpart().strip_prefix(network)).is_some_and(|rest| rest.starts_with('_'));
    (known && own && said).then(|| Bridged {
        network,
        label: bridge::parse_bridge_network_name(content),
    })
}

/// The bridge that made `room`: as this device holds its state, else as the server
/// does, for a sliding sync does not bring a bridge's events.
async fn bridge_of(room: &Room, me: &UserId) -> Result<Option<Bridged>, Unread> {
    let mut held = false;
    for kind in BRIDGE_EVENTS {
        let events = room.get_state_events(StateEventType::from(kind)).await;
        for event in events.map_err(|_| Unread)? {
            held = true;
            let event = match &event {
                RawAnySyncOrStrippedState::Sync(raw) => raw.deserialize_as_unchecked(),
                RawAnySyncOrStrippedState::Stripped(raw) => raw.deserialize_as_unchecked(),
            };
            if let Some(found) = event.ok().and_then(|event| bridged(&event, me)) {
                return Ok(Some(found));
            }
        }
    }
    if held {
        return Ok(None);
    }
    let request = get_state_events::v3::Request::new(room.room_id().to_owned());
    let client = room.client();
    let asked = client
        .send(request)
        .with_request_config(RequestConfig::short_retry());
    let state = match tokio::time::timeout(ROOM_WAIT, asked).await {
        Ok(Ok(answer)) => answer.room_state,
        Ok(Err(refused)) if is_final(refused.client_api_error_kind()) => return Ok(None),
        _ => return Err(Unread),
    };
    let events = state.iter().filter_map(|raw| {
        let kind = raw.get_field::<String>("type").ok()??;
        let of_a_bridge = BRIDGE_EVENTS.contains(&kind.as_str());
        of_a_bridge.then(|| raw.deserialize_as_unchecked::<Value>().ok())?
    });
    Ok(events.into_iter().find_map(|event| bridged(&event, me)))
}

/// What is to be known of a room could not be read. It names nothing.
struct Unread;

/// Whether the server will say the same again: the room is not this account's to
/// ask about, whatever this device still holds of it.
fn is_final(kind: Option<&ErrorKind>) -> bool {
    matches!(kind, Some(ErrorKind::Forbidden | ErrorKind::NotFound))
}

/// Who is in `room` now. This device may hold only some of them, or some who left
/// while it was away: unless it knows that it holds them all, or the server named
/// each of them beside their count, the server is asked.
async fn people_in(room: &Room, me: &UserId) -> Result<Vec<OwnedUserId>, Unread> {
    if !room.are_members_synced() {
        // A server names the first few of a room beside how many are in it.
        let info = room.clone_info();
        let mut named: Vec<OwnedUserId> = vec![me.to_owned()];
        for hero in info.heroes() {
            if !named.contains(&hero.user_id) {
                named.push(hero.user_id.clone());
            }
        }
        if info.invited_members_count() == 0 && named.len() as u64 == info.joined_members_count() {
            return Ok(named);
        }
        match tokio::time::timeout(ROOM_WAIT, room.sync_members()).await {
            Ok(Ok(())) => {}
            Ok(Err(refused)) if is_final(refused.client_api_error_kind()) => {}
            _ => return Err(Unread),
        }
    }
    room.joined_user_ids().await.map_err(|_| Unread)
}

/// Whether nobody but the person, `whom` and a bridge's bot is among `here`, who
/// are all of a room's people.
fn alone(here: &[&UserId], whom: &Whom, me: &UserId) -> bool {
    let bot = |user: &UserId| {
        user.server_name() == me.server_name() && data::bot_network(user.localpart()).is_some()
    };
    here.iter()
        .all(|&user| user == me || whom.may_be(user, me) || bot(user))
}

/// One room `sought` lead to: which of them, each with whether it is a chat with
/// them alone, and what the bridge that made it is called.
struct Met {
    whose: Vec<(usize, bool)>,
    label: Option<String>,
}

/// Which of `sought` meet the person in `room`.
async fn met_in(room: &Room, sought: &[Handle], me: &UserId) -> Result<Met, Unread> {
    let mut met = Met {
        whose: Vec::new(),
        label: None,
    };
    let targets = room.direct_targets();
    let targets: Vec<&UserId> = targets.iter().filter_map(|of| of.as_user_id()).collect();
    let small = room.joined_members_count() <= MOST_PEOPLE;
    if !small && targets.is_empty() {
        return Ok(met);
    }
    // The people of a room without a count are read to count them.
    let people = if small {
        people_in(room, me).await?
    } else {
        Vec::new()
    };
    let few = people.len() as u64 <= MOST_PEOPLE;
    let here: Vec<&UserId> = if few {
        people.iter().map(AsRef::as_ref).collect()
    } else {
        Vec::new()
    };

    let among = |of: &[&UserId], whom: &Whom| of.iter().any(|user| whom.may_be(user, me));
    let mut whose: Vec<(usize, bool)> = Vec::new();
    for (at, Handle { whom, .. }) in sought.iter().enumerate() {
        // In the person's own list of direct chats, even one they left.
        let listed = targets.len() == 1 && among(&targets, whom);
        if listed || among(&here, whom) {
            whose.push((at, listed && small && few && alone(&here, whom, me)));
        }
    }
    let stand_in = |at: &usize| matches!(sought[*at].whom, Whom::StandIn { .. });
    if whose.iter().any(|(at, _)| stand_in(at)) {
        // Somebody here is called as a stand-in would be: whether one is, the room's
        // own bridge says.
        let bridge = bridge_of(room, me).await?;
        whose.retain(|(at, _)| match &sought[*at].whom {
            Whom::StandIn { network, .. } => bridge
                .as_ref()
                .is_some_and(|bridge| bridge.network == *network),
            _ => true,
        });
        met.label = bridge.and_then(|bridge| bridge.label);
    }
    met.whose = whose;
    Ok(met)
}

/// The rooms of one account that `sought` lead to, each with whose it is.
async fn rooms_on(
    account_id: &str,
    client: &Client,
    sought: &[Handle],
) -> Result<Vec<(usize, HandleRoomVm)>, Unread> {
    let Some(me) = client.user_id() else {
        return Err(Unread);
    };
    let rooms = client.joined_rooms().into_iter().filter(|room| {
        // As every list of chats: a Space is no chat, nor is an agent's old room.
        !room.is_space() && !crate::old_agent_rooms::is_old_agent_room(room.room_type().as_ref())
    });
    let met: Vec<Vec<(usize, HandleRoomVm)>> = stream::iter(rooms)
        .map(|room| async move {
            let Met { whose, label } = met_in(&room, sought, me).await?;
            if whose.is_empty() {
                return Ok(Vec::new());
            }
            let name = resolved_room_name(&room, room.room_id().as_str()).await;
            let network = match label {
                Some(label) => Some(label),
                None => bridge::room_bridge_network(&room).await,
            };
            let vm = |direct| HandleRoomVm {
                account_id: account_id.to_owned(),
                room_id: room.room_id().to_string(),
                name: name.clone(),
                network: network.clone(),
                direct,
            };
            Ok(whose
                .into_iter()
                .map(|(at, direct)| (at, vm(direct)))
                .collect())
        })
        .buffer_unordered(AT_ONCE)
        .try_collect()
        .await?;
    Ok(met.into_iter().flatten().collect())
}

impl AccountManager {
    /// What each of `handles` is and the rooms it leads to, in their order, over
    /// every account of the person's that is up: the chats with them first, then
    /// by name. It is refused when a room that may be one of them could not be
    /// read, or none of the person's accounts is up yet: neither is "no room".
    pub async fn people_rooms(
        &self,
        platform: &Arc<dyn Platform>,
        handles: &[String],
    ) -> Result<Vec<HandleRoomsVm>, CoreError> {
        let unread = || {
            CoreError::Account(AccountError::SyncStart(
                "the rooms of an account could not be read".to_owned(),
            ))
        };
        let clients: Vec<_> = {
            let accounts = self.accounts.lock().await;
            let live = accounts.iter();
            live.map(|(id, handle)| (id.clone(), handle.client.clone()))
                .collect()
        };
        if clients.is_empty() && !registry::list_accounts(&platform.data_dir()?)?.is_empty() {
            return Err(unread());
        }
        let sought: Vec<Handle> = handles.iter().map(|handle| Handle::read(handle)).collect();
        let mut rooms: Vec<Vec<HandleRoomVm>> = vec![Vec::new(); sought.len()];
        if sought.iter().any(|one| one.whom != Whom::Nobody) {
            for (account_id, client) in &clients {
                let found = rooms_on(account_id, client, &sought).await;
                for (at, room) in found.map_err(|Unread| unread())? {
                    rooms[at].push(room);
                }
            }
        }
        let read = handles.iter().zip(sought).zip(rooms);
        Ok(read
            .map(|((handle, read), mut rooms)| {
                rooms.sort_by_cached_key(|room| {
                    let name = room.name.to_lowercase();
                    (
                        !room.direct,
                        name,
                        room.room_id.clone(),
                        room.account_id.clone(),
                    )
                });
                HandleRoomsVm {
                    handle: handle.clone(),
                    kind: read.kind,
                    address: read.address,
                    rooms,
                }
            })
            .collect())
    }
}

#[cfg(test)]
#[path = "tests/people.rs"]
mod tests;
