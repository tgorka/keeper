//! A group room and its people (D-52): made private and encrypted on one
//! account, its people seen, invited, removed, and the room renamed, as far as
//! the room lets this account. No operation of the catalogue does any of it.
//!
//! The room is made without its invitations and they follow one by one: a server
//! may refuse the whole room for one bad address, and then nobody knows which.
//! What the server refuses is said in its own words, for the person it is about.

use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::sync::{LazyLock, Mutex, PoisonError};
use std::time::{Duration, Instant};

use matrix_sdk::config::RequestConfig;
use matrix_sdk::room::RoomMemberRole;
use matrix_sdk::ruma::api::client::membership::invite_user::v3 as invite_user;
use matrix_sdk::ruma::api::client::room::create_room::v3::{Request, RoomPreset};
use matrix_sdk::ruma::api::client::state::get_state_events;
use matrix_sdk::ruma::api::error::ErrorBody;
use matrix_sdk::ruma::events::room::encryption::RoomEncryptionEventContent;
use matrix_sdk::ruma::events::room::power_levels::RoomPowerLevels;
use matrix_sdk::ruma::events::{InitialStateEvent, StateEventType};
use matrix_sdk::ruma::matrix_uri::MatrixId;
use matrix_sdk::ruma::{MatrixUri, OwnedRoomId, OwnedUserId, RoomId, UserId};
use matrix_sdk::{Client, HttpError, Room, RoomMemberships, RoomState};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use ts_rs::TS;

use super::AccountManager;
use crate::bridge;
use crate::bridges::{self, data};
use crate::error::{CoreError, TimelineError};

/// How many people one answer carries.
const SHOWN: usize = 200;

/// The longest of a server's words keeper repeats, in characters.
const MAX_SAID: usize = 200;

/// How long one act waits for the server. The SDK by itself asks again for a
/// quarter of an hour while a server answers 5xx, with the person waiting.
const ACT: Duration = Duration::from_secs(20);

/// How long the making of a room waits.
const MAKING: Duration = Duration::from_secs(45);

/// How long all the invitations to a new room wait together.
const INVITING: Duration = Duration::from_secs(90);

/// Why an act on a room or its people did not happen.
#[derive(Debug, Error)]
pub enum RoomActError {
    /// It cannot be asked for as given, or the room does not let this account:
    /// the sentence that says why. Nothing was sent.
    #[error("{0}")]
    NotAsked(String),
    /// The server refused it or could not be reached: the sentence that says so.
    #[error("{0}")]
    Refused(String),
    #[error(transparent)]
    Core(#[from] CoreError),
}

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
    /// How many the search found, of whom `people` are the first; without a
    /// search, how many this device knows.
    #[ts(type = "number")]
    pub found: u32,
    /// Whether this device knows everybody in the room.
    pub complete: bool,
    /// The network whose bridge made the room: its people are seen here and
    /// changed there. `null` for a room of Matrix's own.
    pub network: Option<String>,
    /// Whether it is known whose room it is. While it is not, `network` says
    /// nothing and nothing may be changed.
    pub settled: bool,
    /// The name and the topic the room was given, for whoever changes them.
    pub name: Option<String>,
    pub topic: Option<String>,
    pub can_invite: bool,
    /// Whether this account may change the name (`m.room.name`).
    pub can_rename: bool,
    /// Whether it may change the topic (`m.room.topic`): a room may allow the one
    /// and not the other.
    pub can_set_topic: bool,
}

/// The person `address` names: a Matrix id, or `matrix:u/…` as keeper copies it.
pub(crate) fn person_at(address: &str) -> Option<OwnedUserId> {
    let address = address.trim();
    if let Ok(user) = UserId::parse(address) {
        return Some(user);
    }
    match MatrixUri::parse(address).ok()?.id() {
        MatrixId::User(user) => Some(user.clone()),
        _ => None,
    }
}

/// `user`'s address as a note's `handles` writes it.
fn handle_of(user: &UserId) -> String {
    user.matrix_uri(false).to_string()
}

/// The network's name a bridge's accounts begin with, and the network: `slack`
/// of the bot `slackbot` and of the stand-in `slack_t1-u2`, `sh-slack` of a
/// self-hosted bridge's. `None` for a name no known bridge gives.
fn bridge_name(localpart: &str) -> Option<(&str, &'static str)> {
    let name = match localpart.strip_suffix("bot") {
        Some(name) => name,
        None => localpart.split_once('_')?.0,
    };
    let hosted = name
        .strip_prefix(data::SELF_HOSTED_BOT_PREFIX)
        .unwrap_or(name);
    let network = data::bot_network(&format!("{name}bot"))
        .map(|(network, _)| network)
        .or_else(|| data::canonical_network_id(hosted))?;
    Some((name, network))
}

/// The network whose bridge made `user` up, as `client`'s rooms tell it: a name
/// a bridge gives **and** that bridge on the same server, seen in a room it made,
/// or by its bot in one of the person's rooms. A name alone is somebody's name.
async fn stand_in_of(client: &Client, user: &UserId) -> Option<&'static str> {
    let (name, network) = bridge_name(user.localpart())?;
    let bot = UserId::parse(format!("@{name}bot:{}", user.server_name())).ok()?;
    for room in client.joined_rooms() {
        let here = match bridge::room_bridge_info(&room).await {
            Some((_, Some(of_room))) => of_room == bot,
            // A bridge that names no bot is the account's own server's.
            Some((protocol, None)) => {
                data::canonical_network_id(&protocol) == Some(network)
                    && client.user_id().map(UserId::server_name) == Some(user.server_name())
            }
            None => false,
        };
        let targets = room.direct_targets();
        if here
            || targets.iter().any(|with| with.as_user_id() == Some(&*bot))
            || matches!(room.get_member_no_sync(&bot).await, Ok(Some(_)))
        {
            return Some(network);
        }
    }
    None
}

/// Whose room it is: the three answers, and not knowing is never "nobody's".
#[derive(Debug, Clone, PartialEq, Eq)]
enum Bridged {
    /// The network whose bridge made it.
    By(String),
    /// Known to be a room of Matrix's own.
    No,
    /// Neither this device nor the server has said yet.
    Unknown,
}

type Bridges = HashMap<(OwnedUserId, OwnedRoomId), Bridged>;
/// What the server said, by account and room, so it is asked once a run. A
/// failure is not kept: whoever asks next asks again.
static BRIDGES: LazyLock<Mutex<Bridges>> = LazyLock::new(Mutex::default);

/// Whose room `room` is. With `ask`, the server is asked where this device does
/// not know: the sync brings it no bridge's state.
async fn bridged(room: &Room, ask: bool) -> Bridged {
    if let Some(network) = bridge::room_bridge_network(room).await {
        return Bridged::By(network);
    }
    let key = (room.own_user_id().to_owned(), room.room_id().to_owned());
    let said = {
        let said = BRIDGES.lock().unwrap_or_else(PoisonError::into_inner);
        said.get(&key).cloned()
    };
    match said {
        Some(said) => return said,
        None if !ask => return Bridged::Unknown,
        None => {}
    }
    let request = get_state_events::v3::Request::new(room.room_id().to_owned());
    let client = room.client();
    let asked = async {
        let config = RequestConfig::short_retry();
        Ok(client.send(request).with_request_config(config).await?)
    };
    let Ok(state) = within(ACT, asked).await else {
        return Bridged::Unknown;
    };
    let network = state.room_state.iter().find_map(|event| {
        let kind = event.get_field::<String>("type").ok()??;
        if !["m.bridge", "uk.half-shot.bridge"].contains(&kind.as_str()) {
            return None;
        }
        let content = event.get_field::<serde_json::Value>("content").ok()??;
        bridge::parse_bridge_network_name(&content)
    });
    let answer = network.map_or(Bridged::No, Bridged::By);
    let mut said = BRIDGES.lock().unwrap_or_else(PoisonError::into_inner);
    said.insert(key, answer.clone());
    answer
}

/// The name of the network `id` in the catalogue.
fn network_name(id: &str) -> String {
    let catalogue = bridges::catalog().unwrap_or_default();
    let known = catalogue.into_iter().find(|known| known.network_id == id);
    known.map_or_else(|| id.to_owned(), |known| known.name)
}

/// Why `user` cannot be invited to a room of Matrix's own, when a bridge made
/// them up.
async fn stand_in_sentence(client: &Client, user: &UserId) -> Option<String> {
    let network = network_name(stand_in_of(client, user).await?);
    Some(format!(
        "{user} is not a Matrix account: the {network} bridge made it to stand in for somebody. A group with people of {network} begins in {network}."
    ))
}

/// A server's words, fit to stand in a sentence: one line, bounded, no end stop.
fn words(message: &str) -> String {
    let line = message.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut said: String = line.chars().take(MAX_SAID).collect();
    if line.chars().count() > MAX_SAID {
        said.push('…');
    }
    said.trim_end_matches('.').to_owned()
}

const LATE: &str = "The server did not do it in time.";

/// Why the server did not do what was asked.
fn why(error: &matrix_sdk::Error) -> String {
    let matrix_sdk::Error::Http(http) = error else {
        return "keeper could not ask the server.".to_owned();
    };
    let Some(refusal) = error.as_client_api_error() else {
        return match &**http {
            HttpError::Reqwest(_) => "The server did not answer.".to_owned(),
            _ => "The server gave no answer keeper can read.".to_owned(),
        };
    };
    let said = match &refusal.body {
        ErrorBody::Standard(body) => words(&body.message),
        _ => String::new(),
    };
    if said.is_empty() {
        format!("The server refused it ({}).", refusal.status_code)
    } else {
        format!("The server refused it: {said}.")
    }
}

/// What `asked` answers, or why the server did not do it within `limit`.
async fn within<T>(
    limit: Duration,
    asked: impl Future<Output = Result<T, matrix_sdk::Error>>,
) -> Result<T, String> {
    match tokio::time::timeout(limit, asked).await {
        Ok(answer) => answer.map_err(|error| {
            tracing::warn!(error = %error, "an act on a room was not done");
            why(&error)
        }),
        Err(_) => {
            tracing::warn!("an act on a room was not done in time");
            Err(LATE.to_owned())
        }
    }
}

/// Invite `user` to `room` within `limit`, or why the server did not: what
/// `Room::invite_user_by_id` does, with a bound on asking again.
async fn invite(room: &Room, user: &UserId, limit: Duration) -> Result<(), String> {
    let whom = invite_user::InviteUserId::new(user.to_owned());
    let whom = invite_user::InvitationRecipient::UserId(whom);
    let request = invite_user::Request::new(room.room_id().to_owned(), whom);
    let client = room.client();
    let config = RequestConfig::short_retry();
    let asked = async { Ok(client.send(request).with_request_config(config).await?) };
    within(limit, asked).await?;
    // Who may read what is sent next is asked of the server first.
    room.mark_members_missing();
    Ok(())
}

/// Invite each of `people` to `room`, one by one: whom the server would not
/// invite, and why. One that is slow or refused stops nobody after them.
async fn invite_each(room: &Room, people: &[OwnedUserId]) -> Vec<InvitationRefusedVm> {
    let until = Instant::now() + INVITING;
    let mut refused = Vec::new();
    for user in people {
        let left = until.saturating_duration_since(Instant::now());
        let answer = if left.is_zero() {
            Err("keeper did not ask: the invitations before it took too long.".to_owned())
        } else {
            invite(room, user, left.min(ACT)).await
        };
        if let Err(reason) = answer {
            let user_id = user.to_string();
            refused.push(InvitationRefusedVm { user_id, reason });
        }
    }
    refused
}

fn role(levels: &RoomPowerLevels, user: &UserId) -> RoomRoleVm {
    match RoomMemberRole::suggested_role_for_power_level(levels.for_user(user)) {
        RoomMemberRole::Creator | RoomMemberRole::Administrator => RoomRoleVm::Admin,
        RoomMemberRole::Moderator => RoomRoleVm::Moderator,
        RoomMemberRole::User => RoomRoleVm::Member,
    }
}

fn rank(role: RoomRoleVm) -> u8 {
    match role {
        RoomRoleVm::Admin => 0,
        RoomRoleVm::Moderator => 1,
        RoomRoleVm::Member => 2,
    }
}

impl AccountManager {
    /// Make a private, encrypted room named `name` on `account_id` and invite
    /// `people` (Matrix ids) to it. Every address is read before anything is
    /// sent: one that names nobody, or a bridge's stand-in, makes no room.
    pub async fn create_room(
        &self,
        account_id: &str,
        name: &str,
        people: &[String],
    ) -> Result<RoomCreatedVm, RoomActError> {
        let not_asked = |sentence: String| Err(RoomActError::NotAsked(sentence));
        let name = name.trim();
        if name.is_empty() {
            return not_asked("Give the group a name.".to_owned());
        }
        let live = {
            let accounts = self.accounts.lock().await;
            accounts.get(account_id).map(|held| held.client.clone())
        };
        let Some(client) = live else {
            return not_asked("That account is not connected yet. Try again in a moment.".into());
        };
        let mut named = HashSet::new();
        let mut invited = Vec::new();
        for address in people.iter().filter(|address| !address.trim().is_empty()) {
            let Some(user) = person_at(address) else {
                return not_asked(format!(
                    "\u{201c}{}\u{201d} is not a Matrix id like @name:server. No group was made.",
                    address.trim()
                ));
            };
            if client.user_id() == Some(&*user) {
                return not_asked(format!(
                    "{user} is the account the group is made on, and is in it already. No group was made."
                ));
            }
            if named.insert(user.clone()) {
                invited.push(user);
            }
        }
        if invited.is_empty() {
            return not_asked("Name at least one person to invite.".to_owned());
        }
        for user in &invited {
            if let Some(sentence) = stand_in_sentence(&client, user).await {
                return not_asked(format!("{sentence} No group was made."));
            }
        }

        let mut request = Request::new();
        request.name = Some(name.to_owned());
        request.preset = Some(RoomPreset::PrivateChat);
        request.initial_state = vec![InitialStateEvent::with_empty_state_key(
            RoomEncryptionEventContent::with_recommended_defaults(),
        )
        .to_raw_any()];
        let making = within(MAKING, client.create_room(request)).await;
        let room = making.map_err(|reason| {
            RoomActError::Refused(if reason == LATE {
                "The server did not say in time whether it made the group. Look for it in Chats before you try again.".to_owned()
            } else {
                format!("The group was not made. {reason}")
            })
        })?;
        tracing::info!(account_id = %account_id, room_id = %room.room_id(), "group room made");
        Ok(RoomCreatedVm {
            account_id: account_id.to_owned(),
            room_id: room.room_id().to_string(),
            refused: invite_each(&room, &invited).await,
        })
    }

    /// Who is in the room; those whose name holds `named`, when one is given.
    ///
    /// Without `ask` it reads what this device holds. With it, the server is
    /// asked for whoever this device does not know yet; one that does not answer
    /// leaves what the device holds.
    pub async fn room_people(
        &self,
        account_id: &str,
        room_id: &str,
        named: Option<&str>,
        ask: bool,
    ) -> Result<RoomPeopleVm, RoomActError> {
        let room = self.people_room(account_id, room_id).await?;
        if ask {
            // It says itself why it failed, and `complete` below that it did.
            let _ = within(ACT, room.sync_members()).await;
        }
        let held = room
            .members_no_sync(RoomMemberships::ACTIVE)
            .await
            .map_err(|error| CoreError::Internal(error.to_string()))?;
        let levels = room.power_levels_or_default().await;
        let bridged = bridged(&room, ask).await;
        let me = room.own_user_id();
        let changes = bridged == Bridged::No && room.state() == RoomState::Joined;

        let count = |many: usize| u32::try_from(many).unwrap_or(u32::MAX);
        let complete = room.are_members_synced();
        let total = if complete {
            count(held.len())
        } else {
            let said = u32::try_from(room.active_members_count()).unwrap_or(u32::MAX);
            said.max(count(held.len()))
        };
        let named = named.map(|named| named.trim().to_lowercase());
        let mut people: Vec<RoomPersonVm> = held
            .iter()
            .filter(|member| {
                let name = member.name().to_lowercase();
                named.as_ref().is_none_or(|named| name.contains(named))
            })
            .map(|member| {
                let user = member.user_id();
                RoomPersonVm {
                    user_id: user.to_string(),
                    name: member.name().to_owned(),
                    handle: handle_of(user),
                    role: role(&levels, user),
                    invited: RoomMemberships::INVITE.matches(member.membership()),
                    own: user == me,
                    removable: changes && user != me && levels.user_can_kick_user(me, user),
                }
            })
            .collect();
        people.sort_by_cached_key(|person| {
            (
                person.invited,
                rank(person.role),
                person.name.to_lowercase(),
                person.user_id.clone(),
            )
        });
        let found = count(people.len());
        people.truncate(SHOWN);
        Ok(RoomPeopleVm {
            people,
            total,
            found,
            complete,
            settled: bridged != Bridged::Unknown,
            network: match bridged {
                Bridged::By(network) => Some(network),
                _ => None,
            },
            name: room.name(),
            topic: room.topic(),
            can_invite: changes && levels.user_can_invite(me),
            can_rename: changes && levels.user_can_send_state(me, StateEventType::RoomName),
            can_set_topic: changes && levels.user_can_send_state(me, StateEventType::RoomTopic),
        })
    }

    /// Remove `user_id` from the room, or take their invitation back.
    pub async fn remove_person(
        &self,
        account_id: &str,
        room_id: &str,
        user_id: &str,
    ) -> Result<(), RoomActError> {
        let room = self.people_room(account_id, room_id).await?;
        let user = UserId::parse(user_id).map_err(|_| {
            RoomActError::NotAsked(format!(
                "\u{201c}{user_id}\u{201d} is not a Matrix id like @name:server."
            ))
        })?;
        changeable(&room).await?;
        let levels = room.power_levels_or_default().await;
        if !levels.user_can_kick_user(room.own_user_id(), &user) {
            return Err(RoomActError::NotAsked(format!(
                "This room does not let you remove {user}."
            )));
        }
        within(ACT, room.kick_user(&user, None))
            .await
            .map_err(|reason| RoomActError::Refused(format!("{user} was not removed. {reason}")))?;
        // The next read asks the server, as it does after an invitation: the
        // sync that says they left may be a while.
        room.mark_members_missing();
        tracing::info!(account_id = %account_id, room_id = %room.room_id(), "somebody was removed from the room");
        Ok(())
    }

    /// Change the room's name, for everyone in it.
    pub async fn rename_room(
        &self,
        account_id: &str,
        room_id: &str,
        name: &str,
    ) -> Result<(), RoomActError> {
        let name = name.trim();
        if name.is_empty() {
            return Err(RoomActError::NotAsked("Give the room a name.".to_owned()));
        }
        let room = self.people_room(account_id, room_id).await?;
        changeable(&room).await?;
        let levels = room.power_levels_or_default().await;
        if !levels.user_can_send_state(room.own_user_id(), StateEventType::RoomName) {
            return Err(RoomActError::NotAsked(
                "This room does not let you change its name.".to_owned(),
            ));
        }
        within(ACT, room.set_name(name.to_owned()))
            .await
            .map_err(|reason| {
                RoomActError::Refused(format!("The name was not changed. {reason}"))
            })?;
        tracing::info!(account_id = %account_id, room_id = %room.room_id(), "room renamed");
        Ok(())
    }

    /// Change the room's topic, for everyone in it; an empty one takes it away.
    /// `/topic` and the room's details both ask here.
    pub async fn room_set_topic(
        &self,
        account_id: &str,
        room_id: &str,
        topic: &str,
    ) -> Result<(), RoomActError> {
        let room = self.people_room(account_id, room_id).await?;
        changeable(&room).await?;
        let levels = room.power_levels_or_default().await;
        if !levels.user_can_send_state(room.own_user_id(), StateEventType::RoomTopic) {
            return Err(RoomActError::NotAsked(
                "This room does not let you change its topic.".to_owned(),
            ));
        }
        within(ACT, room.set_room_topic(topic))
            .await
            .map_err(|reason| {
                RoomActError::Refused(format!("The topic was not changed. {reason}"))
            })?;
        tracing::info!(account_id = %account_id, room_id = %room.room_id(), "room topic changed");
        Ok(())
    }

    /// Invite the person `address` names to the room. `/invite`, the room's
    /// details and another try after a group was made all ask here.
    pub async fn room_invite(
        &self,
        account_id: &str,
        room_id: &str,
        address: &str,
    ) -> Result<(), RoomActError> {
        let not_asked = |sentence: String| Err(RoomActError::NotAsked(sentence));
        let Some(user) = person_at(address) else {
            return not_asked(format!(
                "\u{201c}{}\u{201d} is not a Matrix id like @name:server.",
                address.trim()
            ));
        };
        let room = self.people_room(account_id, room_id).await?;
        changeable(&room).await?;
        if let Some(sentence) = stand_in_sentence(&room.client(), &user).await {
            return not_asked(sentence);
        }
        let levels = room.power_levels_or_default().await;
        if !levels.user_can_invite(room.own_user_id()) {
            return not_asked("This room does not let you invite people.".to_owned());
        }
        invite(&room, &user, ACT)
            .await
            .map_err(|reason| RoomActError::Refused(format!("{user} was not invited. {reason}")))?;
        tracing::info!(account_id = %account_id, room_id = %room.room_id(), "invite sent");
        Ok(())
    }

    /// `room_id` as `account_id` holds it.
    async fn people_room(&self, account_id: &str, room_id: &str) -> Result<Room, CoreError> {
        let room_id = RoomId::parse(room_id).map_err(|_| TimelineError::RoomNotFound)?;
        self.room_for(account_id, &room_id).await
    }
}

/// Whether anything about `room` is changed here: a bridge's room is changed in
/// its network, and the bridge brings the change. What is not known is not
/// changed.
async fn changeable(room: &Room) -> Result<(), RoomActError> {
    match bridged(room, true).await {
        Bridged::No => Ok(()),
        Bridged::By(network) => Err(RoomActError::NotAsked(format!(
            "This room is {network}'s: its people, its name and its topic are changed there."
        ))),
        Bridged::Unknown => Err(RoomActError::Refused(
            "Nothing was changed: keeper could not find out whether a bridge made this room. Try again."
                .to_owned(),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::account::tests::homeserver::{
        bridge_state, member, room_state, state, sync, Homeserver, Person, BEN, ME,
    };
    use crate::forges::testing::{self, Reply};
    use serde_json::{json, Value};

    const ACCOUNT: &str = "acct";
    const ROOM: &str = "!team:h";
    const CY: &str = "@cy:other.example";

    /// The person live at a server that holds `ROOM` with `more` of its state.
    async fn with_room(more: Vec<Value>) -> (Homeserver, Person, Client) {
        let server = Homeserver::new();
        let mut held = room_state(BEN);
        held.extend(more);
        let first = sync(1, ROOM, held, Vec::new(), false);
        let (person, client) = Person::with_rooms(&server, ACCOUNT, first).await;
        (server, person, client)
    }

    /// Power levels in which `users` stand above the rest.
    fn levels(users: Value) -> Value {
        state("m.room.power_levels", "", BEN, json!({ "users": users }), 5)
    }

    fn called(user: &str, name: &str, membership: &str, n: u64) -> Value {
        let mut event = member(
            user,
            if membership == "invite" { BEN } else { user },
            membership,
            n,
        );
        event["content"]["displayname"] = json!(name);
        // `/members` names the room of each event, and the SDK skips one that does not.
        event["room_id"] = json!(ROOM);
        event
    }

    async fn make(person: &Person, name: &str, people: &[&str]) -> Result<RoomCreatedVm, String> {
        let people: Vec<String> = people.iter().map(|&who| who.to_owned()).collect();
        let made = person.manager.create_room(ACCOUNT, name, &people).await;
        made.map_err(|error| error.to_string())
    }

    async fn people(person: &Person, named: Option<&str>) -> RoomPeopleVm {
        let read = person.manager.room_people(ACCOUNT, ROOM, named, true).await;
        read.expect("the room's people")
    }

    #[test]
    fn an_address_is_a_person_by_a_matrix_id_or_its_uri() {
        let cy = UserId::parse(CY).expect("a user id");
        for address in [CY, " @cy:other.example ", "matrix:u/cy:other.example"] {
            assert_eq!(person_at(address).as_ref(), Some(&cy), "{address}");
        }
        assert_eq!(handle_of(&cy), "matrix:u/cy:other.example");
        for address in [
            "",
            "cy",
            "cy@other.example",
            "matrix:roomid/a:h",
            "!a:h",
            "@cy",
        ] {
            assert_eq!(person_at(address), None, "{address}");
        }
    }

    #[test]
    fn a_bridge_names_its_bot_and_its_stand_ins_alike() {
        for (localpart, name, network) in [
            ("slackbot", "slack", "slack"),
            ("slack_t1-u2", "slack", "slack"),
            ("slackgo_t1-u2", "slackgo", "slack"),
            ("sh-discord_42", "sh-discord", "discord"),
            ("googlechat_7", "googlechat", "google"),
        ] {
            assert_eq!(bridge_name(localpart), Some((name, network)), "{localpart}");
        }
        for localpart in ["ana", "robot", "ana_b", "slack", "slacker_joe"] {
            assert_eq!(bridge_name(localpart), None, "{localpart}");
        }
    }

    #[test]
    fn a_servers_words_stay_in_their_sentence() {
        assert_eq!(words(" no\n such  user. "), "no such user");
        assert_eq!(words(&"a".repeat(500)).chars().count(), MAX_SAID + 1);
    }

    /// E05-REQ-09: private and encrypted in the request, made without its
    /// invitations, which follow one by one.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_group_is_private_and_encrypted_and_its_people_are_invited() {
        let (server, person, client) = with_room(Vec::new()).await;
        let made = make(&person, " Trip ", &[BEN, "matrix:u/cy:other.example", BEN]).await;
        let made = made.expect("made");
        assert_eq!((made.account_id.as_str(), made.refused.len()), (ACCOUNT, 0));
        assert!(Person::holds(&client, &made.room_id), "it can be opened");

        let asked = server.asked("/createRoom");
        assert_eq!(asked.len(), 1);
        assert_eq!(
            asked[0].json(),
            json!({
                "name": "Trip",
                "preset": "private_chat",
                "initial_state": [{
                    "type": "m.room.encryption",
                    "state_key": "",
                    "content": {
                        "algorithm": "m.megolm.v1.aes-sha2",
                        "rotation_period_ms": 604_800_000,
                        "rotation_period_msgs": 100,
                    },
                }],
            })
        );
        let invited: Vec<Value> = server
            .asked("/invite")
            .iter()
            .map(|seen| seen.json())
            .collect();
        assert_eq!(
            invited,
            [json!({ "user_id": BEN }), json!({ "user_id": CY })]
        );
    }

    /// E05-REQ-09: what cannot be asked for is said, and nothing is sent.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_group_that_cannot_be_is_refused_before_any_request() {
        let bridged = vec![bridge_state("slack", "Slack", 6)];
        let (server, person, _client) = with_room(bridged).await;
        for (name, invited, says) in [
            ("  ", vec![CY], "Give the group a name."),
            ("Trip", vec![" "], "Name at least one person to invite."),
            (
                "Trip",
                vec![CY, "dan@other.example"],
                "“dan@other.example” is not a Matrix id",
            ),
            (
                "Trip",
                vec![CY, ME],
                "@ana:h is the account the group is made on",
            ),
            (
                "Trip",
                vec![CY, "@slack_t1-u2:h"],
                "@slack_t1-u2:h is not a Matrix account: the Slack bridge",
            ),
            ("Trip", vec!["@slackbot:h"], "begins in Slack"),
        ] {
            let refused = make(&person, name, &invited).await.expect_err(says);
            assert!(refused.contains(says), "{refused}");
        }
        assert!(server.asked("/createRoom").is_empty());
        assert!(server.asked("/invite").is_empty());

        // The bridge's bot in a room says it too, where no bridge's state came.
        let member_only = vec![called("@discordbot:h", "Bridge", "join", 6)];
        let (_other, elsewhere, _client) = with_room(member_only).await;
        let refused = make(&elsewhere, "Trip", &["@discord_42:h"]).await;
        assert!(refused.expect_err("refused").contains("the Discord bridge"));

        // A name alone is somebody's: that bridge is not on their server, and
        // no Discord bridge is on this one.
        let people = ["@slack_fan:other.example", "@discord_fan:h"];
        let made = make(&person, "Fans", &people).await.expect("made");
        assert_eq!(made.refused, []);
    }

    /// E05-REQ-09: one refusal is one person's. The other is invited, and
    /// trying again asks for the refused one alone, in the same room.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn one_refused_invitation_does_not_undo_the_other() {
        let (server, person, _client) = with_room(Vec::new()).await;
        server.refuse_invite(CY, 403, "M_FORBIDDEN", "@cy takes no invitations.");
        let made = make(&person, "Trip", &[CY, BEN]).await.expect("made");
        let refused = InvitationRefusedVm {
            user_id: CY.to_owned(),
            reason: "The server refused it: @cy takes no invitations.".to_owned(),
        };
        assert_eq!(made.refused, [refused]);
        let is = |who: &str| server.membership(&made.room_id, who);
        assert_eq!((is(BEN).as_deref(), is(CY)), (Some("invite"), None));

        server.allow_invite(CY);
        let again = person.manager.room_invite(ACCOUNT, &made.room_id, CY);
        again.await.expect("invited");
        assert_eq!(is(CY).as_deref(), Some("invite"));
        assert_eq!(server.asked("/createRoom").len(), 1);
        assert_eq!(server.asked("/invite").len(), 3);
    }

    /// E05-REQ-10: the name and the topic are two rights.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_room_may_let_a_member_change_the_topic_alone() {
        let rights = json!({ "users": { BEN: 100 }, "events": { "m.room.topic": 0 } });
        let held = vec![state("m.room.power_levels", "", BEN, rights, 5)];
        let (_server, person, _client) = with_room(held).await;
        let read = people(&person, None).await;
        assert!(read.can_set_topic && !read.can_rename);
    }

    /// E05-REQ-09: refused invitations leave the room, and each is named.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_refused_invitation_is_named_and_the_room_stands() {
        let (server, person, client) = with_room(Vec::new()).await;
        server.refuse("/invite", 403, "M_FORBIDDEN", "No invitations today.");
        let made = make(&person, "Trip", &[BEN, CY]).await.expect("made");
        assert!(Person::holds(&client, &made.room_id));
        let reason = "The server refused it: No invitations today.".to_owned();
        let named = [BEN, CY].map(|who| InvitationRefusedVm {
            user_id: who.to_owned(),
            reason: reason.clone(),
        });
        assert_eq!(made.refused, named);
        assert_eq!(server.asked("/createRoom").len(), 1);
        assert_eq!(server.asked("/invite").len(), 2, "each was asked for");
    }

    /// E05-REQ-09: the server makes no room, and it says why.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_group_the_server_refuses_is_said_in_its_words() {
        let (server, person, _client) = with_room(Vec::new()).await;
        server.refuse("/createRoom", 403, "M_FORBIDDEN", "Room creation is off.");
        let refused = make(&person, "Trip", &[BEN]).await.expect_err("refused");
        assert_eq!(
            refused,
            "The group was not made. The server refused it: Room creation is off."
        );
        assert!(server.asked("/invite").is_empty());
    }

    /// E05-REQ-10, E05-REQ-08: who is there, in what role, and what an admin may do.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_admin_sees_everybody_and_may_change_the_room() {
        let (_server, person, _client) = with_room(vec![
            levels(json!({ ME: 100, BEN: 100, "@dee:h": 50 })),
            state("m.room.name", "", BEN, json!({ "name": "Team" }), 6),
            state("m.room.topic", "", BEN, json!({ "topic": "Plans" }), 7),
            called("@dee:h", "Dee", "join", 8),
            called(CY, "Cy", "invite", 9),
            member("@gone:h", "@gone:h", "leave", 10),
        ])
        .await;
        let read = people(&person, None).await;
        let rows: Vec<_> = read
            .people
            .iter()
            .map(|who| (&*who.name, who.role, who.invited, who.own, who.removable))
            .collect();
        use RoomRoleVm::{Admin, Member, Moderator};
        assert_eq!(
            rows,
            [
                ("ana", Admin, false, true, false),
                // Nobody removes an equal.
                ("ben", Admin, false, false, false),
                ("Dee", Moderator, false, false, true),
                ("Cy", Member, true, false, true),
            ]
        );
        assert_eq!(read.people[3].handle, "matrix:u/cy:other.example");
        assert_eq!((read.total, read.network), (4, None));
        assert_eq!(
            (read.name.as_deref(), read.topic.as_deref()),
            (Some("Team"), Some("Plans"))
        );
        assert!(read.can_invite && read.can_rename && read.can_set_topic);
    }

    /// E05-REQ-10: a member is offered what the room lets them, and an act past
    /// that is refused before it is sent.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_member_changes_nothing_the_room_does_not_let_them() {
        let (server, person, _client) = with_room(vec![
            state(
                "m.room.power_levels",
                "",
                BEN,
                json!({ "users": { BEN: 100 }, "invite": 50 }),
                5,
            ),
            called(CY, "Cy", "join", 6),
        ])
        .await;
        let read = people(&person, None).await;
        assert!(!read.can_invite && !read.can_rename && !read.can_set_topic);
        assert!(read.people.iter().all(|who| !who.removable));
        let removed = person.manager.remove_person(ACCOUNT, ROOM, CY).await;
        assert_eq!(
            removed.expect_err("refused").to_string(),
            "This room does not let you remove @cy:other.example."
        );
        let renamed = person.manager.rename_room(ACCOUNT, ROOM, "Mine").await;
        assert_eq!(
            renamed.expect_err("refused").to_string(),
            "This room does not let you change its name."
        );
        assert!(server.said().is_empty() && server.asked("/kick").is_empty());
    }

    /// E05-REQ-10: a bridge's room shows its people and offers no change, even
    /// to an admin.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_bridged_room_shows_its_people_and_offers_no_change() {
        let (server, person, _client) = with_room(vec![
            levels(json!({ ME: 100 })),
            bridge_state("slack", "Slack", 6),
            called("@slack_t1-u2:h", "Dee", "join", 7),
        ])
        .await;
        let read = people(&person, None).await;
        assert_eq!(read.network.as_deref(), Some("Slack"));
        assert_eq!(read.people.len(), 3);
        assert!(!read.can_invite && !read.can_rename && !read.can_set_topic);
        assert!(read.people.iter().all(|who| !who.removable));
        let removed = person
            .manager
            .remove_person(ACCOUNT, ROOM, "@slack_t1-u2:h")
            .await;
        assert_eq!(
            removed.expect_err("refused").to_string(),
            "This room is Slack's: its people, its name and its topic are changed there."
        );
        assert!(person
            .manager
            .rename_room(ACCOUNT, ROOM, "x")
            .await
            .is_err());
        assert!(server.said().is_empty() && server.asked("/kick").is_empty());
    }

    /// E05-REQ-10: of a room of 500, the first 200 and the number; a search
    /// finds whoever is past them.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_large_room_answers_the_first_two_hundred_and_the_number() {
        let more = (0..498).map(|n| {
            called(
                &format!("@p{n}:h"),
                &format!("Person {n:03}"),
                "join",
                10 + n,
            )
        });
        let (_server, person, _client) = with_room(more.collect()).await;
        let read = people(&person, None).await;
        assert_eq!((read.people.len(), read.found, read.total), (200, 500, 500));
        assert!(read.complete);
        let read = people(&person, Some(" PERSON 49 ")).await;
        assert_eq!((read.people.len(), read.total), (8, 500));
    }

    /// Not knowing whose room it is changes nothing and says so: an admin is
    /// offered nothing, each act is refused, and once it is known all is offered.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_room_nobody_can_say_the_bridge_of_is_not_changed() {
        let (server, person, _client) = with_room(vec![levels(json!({ ME: 100 }))]).await;
        let manager = &person.manager;
        server.refuse("/rooms/!team:h/state", 500, "M_UNKNOWN", "down");
        server.refuse("/rooms/%21team%3Ah/state", 500, "M_UNKNOWN", "down");
        server.refuse("/rooms/!team%3Ah/state", 500, "M_UNKNOWN", "down");
        let read = people(&person, None).await;
        assert!(!read.settled && read.network.is_none());
        assert!(!read.can_invite && !read.can_rename && !read.can_set_topic);
        assert!(read.people.iter().all(|who| !who.removable));
        for act in [
            manager.room_invite(ACCOUNT, ROOM, CY).await,
            manager.room_set_topic(ACCOUNT, ROOM, "Plans").await,
            manager.rename_room(ACCOUNT, ROOM, "Crew").await,
            manager.remove_person(ACCOUNT, ROOM, BEN).await,
        ] {
            let said = act.expect_err("refused").to_string();
            assert!(said.starts_with("Nothing was changed: "), "{said}");
        }
        assert!(server.said().is_empty());
        assert!(server.asked("/invite").is_empty() && server.asked("/kick").is_empty());

        for part in [
            "/rooms/!team:h/state",
            "/rooms/%21team%3Ah/state",
            "/rooms/!team%3Ah/state",
        ] {
            server.allow(part);
        }
        let read = people(&person, None).await;
        assert!(read.settled && read.can_rename);
        let asked = server.asked("/state").len();
        manager
            .rename_room(ACCOUNT, ROOM, "Crew")
            .await
            .expect("renamed");
        people(&person, Some("b")).await;
        let whole = server.asked("/state");
        let whole = whole.iter().filter(|seen| seen.path.ends_with("/state"));
        assert!(whole.count() <= asked, "it is not asked again for each act");
    }

    /// Every act on a bridge's room is refused before it is sent, though the
    /// room's power levels would let this account do it.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn no_act_on_a_bridged_room_is_sent() {
        let (server, person, _client) = with_room(vec![
            levels(json!({ ME: 100 })),
            bridge_state("slack", "Slack", 6),
        ])
        .await;
        let manager = &person.manager;
        for act in [
            manager.room_invite(ACCOUNT, ROOM, CY).await,
            manager.room_set_topic(ACCOUNT, ROOM, "Plans").await,
            manager.rename_room(ACCOUNT, ROOM, "Crew").await,
            manager.remove_person(ACCOUNT, ROOM, BEN).await,
        ] {
            let said = act.expect_err("refused").to_string();
            assert!(said.starts_with("This room is Slack's: "), "{said}");
        }
        assert!(server.said().is_empty());
        assert!(server.asked("/invite").is_empty() && server.asked("/kick").is_empty());
    }

    /// An invitation takes an address as it is copied, names a stand-in and a
    /// wrong address before it asks, and says the server's reason.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_invitation_is_checked_and_its_refusal_said() {
        let bot = called("@slackbot:h", "Bridge", "join", 6);
        let (server, person, _client) = with_room(vec![bot]).await;
        let invite = |address: &'static str| person.manager.room_invite(ACCOUNT, ROOM, address);
        for (address, says) in [
            ("cy", "“cy” is not a Matrix id like @name:server."),
            (
                "@slack_t1-u2:h",
                "@slack_t1-u2:h is not a Matrix account: the Slack bridge",
            ),
        ] {
            let said = invite(address).await.expect_err(says).to_string();
            assert!(said.contains(says) && !said.contains("No group"), "{said}");
        }
        assert!(server.asked("/invite").is_empty());

        server.refuse_invite(CY, 403, "M_FORBIDDEN", "No invitations today.");
        assert_eq!(
            invite(CY).await.expect_err("refused").to_string(),
            "@cy:other.example was not invited. The server refused it: No invitations today."
        );
        server.allow_invite(CY);
        invite(" matrix:u/cy:other.example ")
            .await
            .expect("invited");
        assert_eq!(server.membership(ROOM, CY).as_deref(), Some("invite"));
    }

    /// A server that fails is asked a few times and then said to have failed.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_failing_server_is_not_asked_for_a_quarter_of_an_hour() {
        let (server, person, _client) = with_room(vec![levels(json!({ ME: 100 }))]).await;
        server.refuse("/invite", 502, "M_UNKNOWN", "Cannot connect");
        let invited = person.manager.room_invite(ACCOUNT, ROOM, CY);
        let invited = tokio::time::timeout(ACT, invited).await.expect("in time");
        assert_eq!(
            invited.expect_err("refused").to_string(),
            "@cy:other.example was not invited. The server refused it: Cannot connect."
        );
        assert!(server.asked("/invite").len() <= 3);
    }

    /// The topic is changed for everyone, and a refusal is said.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_topic_is_changed_as_the_room_and_the_server_allow() {
        let (server, person, _client) = with_room(vec![levels(json!({ ME: 100 }))]).await;
        let set = |topic: &'static str| person.manager.room_set_topic(ACCOUNT, ROOM, topic);
        server.refuse("/state/m.room.topic", 403, "M_FORBIDDEN", "Not today");
        assert_eq!(
            set("Plans").await.expect_err("refused").to_string(),
            "The topic was not changed. The server refused it: Not today."
        );
        server.allow("/state/m.room.topic");
        set("Plans").await.expect("changed");
        let said = server.asked("/state/m.room.topic");
        assert_eq!(
            said.last().map(|seen| seen.json()["topic"].clone()),
            Some(json!("Plans"))
        );

        let (server, member, _client) = with_room(vec![levels(json!({ BEN: 100 }))]).await;
        let said = member.manager.room_set_topic(ACCOUNT, ROOM, "Plans").await;
        assert_eq!(
            said.expect_err("refused").to_string(),
            "This room does not let you change its topic."
        );
        assert!(server.said().is_empty());
    }

    /// E05-REQ-10: what the device holds is read without a request, and the
    /// server is asked once for the rest.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_device_is_read_first_and_the_server_once_after() {
        let (server, person, _client) = with_room(Vec::new()).await;
        // Somebody the sync did not carry, as a server that loads members lazily.
        server.queue_sync(sync(
            2,
            ROOM,
            vec![called(CY, "Cy", "join", 9)],
            Vec::new(),
            false,
        ));
        let device = person.manager.room_people(ACCOUNT, ROOM, None, false).await;
        assert_eq!(device.expect("read").people.len(), 2);
        assert!(server.asked("/members").is_empty());
        assert_eq!(people(&person, None).await.people.len(), 3);
        assert_eq!(people(&person, None).await.people.len(), 3);
        assert_eq!(server.asked("/members").len(), 1);
    }

    /// E05-REQ-10: a removal and a new name reach the server; a refusal of
    /// either is said, and the list stays as the server has it.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_removal_and_a_new_name_are_the_servers_to_refuse() {
        let (server, person, _client) = with_room(vec![
            levels(json!({ ME: 100 })),
            called(CY, "Cy", "join", 6),
        ])
        .await;
        let manager = &person.manager;
        server.refuse("/kick", 403, "M_FORBIDDEN", "Not today");
        server.refuse("/state/m.room.name", 403, "M_FORBIDDEN", "Not today");
        let removed = manager.remove_person(ACCOUNT, ROOM, CY).await;
        assert_eq!(
            removed.expect_err("refused").to_string(),
            "@cy:other.example was not removed. The server refused it: Not today."
        );
        let renamed = manager.rename_room(ACCOUNT, ROOM, "Crew").await;
        assert_eq!(
            renamed.expect_err("refused").to_string(),
            "The name was not changed. The server refused it: Not today."
        );
        assert_eq!(people(&person, None).await.people.len(), 3);

        server.allow("/kick");
        server.allow("/state/m.room.name");
        manager
            .remove_person(ACCOUNT, ROOM, CY)
            .await
            .expect("removed");
        let kicked = server.asked("/kick");
        assert_eq!(
            kicked.last().map(|seen| seen.json()),
            Some(json!({ "user_id": CY }))
        );
        // The server says they left; no sync brought it to the device yet.
        let left = vec![called(CY, "Cy", "leave", 7)];
        server.queue_sync(sync(2, ROOM, left, Vec::new(), false));
        let left = people(&person, None).await;
        assert!(left.people.iter().all(|who| who.user_id != CY), "{left:?}");
        manager
            .rename_room(ACCOUNT, ROOM, " Crew ")
            .await
            .expect("renamed");
        let named = server.asked("/state/m.room.name");
        assert_eq!(
            named.last().map(|seen| seen.json()),
            Some(json!({ "name": "Crew" }))
        );
    }

    /// E05-REQ-10: the sync brings no bridge's state to this device, so the
    /// server is asked, once.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_bridge_only_the_server_knows_of_is_asked_for() {
        const PORTAL: &str = "!portal:h";
        let mut held = room_state(BEN);
        held.push(levels(json!({ ME: 100 })));
        let first = sync(1, PORTAL, held, Vec::new(), false).to_string();
        let whole = json!([bridge_state("slack", "Slack", 6)]).to_string();
        let server = testing::serve(move |seen| match seen.path.as_str() {
            path if path.ends_with("/sync") => Reply::json(200, &first),
            path if path.ends_with("/versions") => Reply::json(200, r#"{"versions":["v1.11"]}"#),
            path if path.ends_with("/state") => Reply::json(200, &whole),
            path if path.ends_with("/members") => Reply::json(200, r#"{"chunk":[]}"#),
            _ => Reply::json(404, r#"{"errcode":"M_UNRECOGNIZED","error":"no"}"#),
        });
        let person = Person::new();
        person.sign_in_at(ACCOUNT, &server.base, 1);
        person.warm(ACCOUNT, &server.base).await;
        let sink = Box::new(|_| true);
        let platform = person.platform();
        let outbox = person
            .manager
            .subscribe_outbox(&platform, ACCOUNT, PORTAL, sink);
        outbox.await.expect("live");
        person.live(ACCOUNT).await;

        let manager = &person.manager;
        let asked = |part: &str| {
            let seen = server.requests();
            seen.iter().filter(|seen| seen.path.ends_with(part)).count()
        };
        let device = manager
            .room_people(ACCOUNT, PORTAL, None, false)
            .await
            .expect("read");
        assert_eq!(
            (device.network, device.can_rename, asked("/state")),
            (None, false, 0)
        );
        for ask in [true, true, false] {
            let read = manager
                .room_people(ACCOUNT, PORTAL, None, ask)
                .await
                .expect("read");
            assert_eq!(read.network.as_deref(), Some("Slack"));
            assert!(!read.can_invite && !read.can_rename && !read.can_set_topic);
        }
        assert_eq!(asked("/state"), 1);
        let renamed = manager.rename_room(ACCOUNT, PORTAL, "Mine").await;
        assert!(renamed
            .expect_err("refused")
            .to_string()
            .starts_with("This room is Slack's"));
        assert_eq!((asked("/state"), asked("/m.room.name/")), (1, 0));
    }

    /// An act does not wait for a server that never gets to it.
    #[tokio::test(start_paused = true)]
    async fn an_act_ends_in_time() {
        let never = std::future::pending::<Result<(), matrix_sdk::Error>>();
        assert_eq!(within(ACT, never).await, Err(LATE.to_owned()));
    }
}
