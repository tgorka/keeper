//! The rooms a person's addresses lead to (D-53). A person is a note of
//! `type: person` in a drive; its `handles` are read here and nowhere in the
//! page: `matrix:u/ana:example.org`, `mailto:ana@example.org`,
//! `slack:<team>/<user>`, `discord:<user>`, or a bare Matrix id or mail address.
//!
//! A note is text anybody with write access to its drive may have changed. So a
//! handle is matched whole and never guessed at, one that leads nowhere finds
//! nothing, and what a room or a person is called stays out of every error and
//! every log line.
//!
//! A person's rooms are the direct chats with them and the others they are in, of
//! at most [`MOST_PEOPLE`] people: a larger one is not theirs in particular, and is
//! left out by its count before anybody in it is read.
//!
//! No server is asked anything here: what is asked when a note is opened says
//! whose note it is. All of it is what this device holds already: what a sync brought,
//! and the people of small rooms, which are read in the background whoever is looked
//! at (`members.rs`). A room that it does not hold enough of is counted for the
//! handles it may be about, and is never told as "none".

use std::sync::Arc;

use futures_util::{stream, StreamExt};
use matrix_sdk::ruma::matrix_uri::MatrixId;
use matrix_sdk::ruma::{MatrixUri, OwnedUserId, UserId};
use matrix_sdk::{Client, Room, RoomMemberships};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use super::bridged::{bridged_among, stand_in, Bridged, Told};
use super::{resolved_room_name, AccountManager};
use crate::bridge;
use keeper_core::error::{AccountError, CoreError};
use keeper_core::platform::Platform;
use keeper_core::registry;

/// The most people a room of theirs holds, the person among them.
pub(super) const MOST_PEOPLE: u64 = 20;
/// How many rooms are looked into at a time.
const AT_ONCE: usize = 8;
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
    /// The direct chats with it and the rooms it is in, of at most 20 people.
    pub rooms: Vec<HandleRoomVm>,
    /// How many more rooms may be one of these: this device does not know, or could
    /// not read, who is in them or which network they are of.
    pub unread: u32,
    /// How many rooms hold somebody called as this handle's stand-in would be,
    /// where the room does not show that they are one.
    pub unproven: u32,
}

/// Whom a handle leads to.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Whom {
    /// Nobody keeper can find a room with: a mail address, or what it does not read.
    Nobody,
    User(OwnedUserId),
    /// Whom `network`'s bridge calls `id`, by the stand-in it gives them.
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

/// Whether `user` is called as a stand-in for `id` would be, whatever its bridge
/// calls them. That proves nothing: anybody may be called `eve_123`.
fn may_stand_for(user: &UserId, id: &str, me: &UserId) -> bool {
    let front = user.localpart().strip_suffix(id);
    user != me
        && user.server_name() == me.server_name()
        && front.is_some_and(|front| !front.ends_with(|c: char| c.is_ascii_alphanumeric()))
}

/// What is to be known of a room could not be read. It names nothing.
struct Unread;

/// Who is in a room now, as far as this device knows for sure.
struct People {
    here: Vec<OwnedUserId>,
    /// Whether that is all of them.
    all: bool,
}

/// The people a sync names of `room`, the person first of all: the first few of the
/// others, for a room without a name to be called after them. Of a room with a name a
/// server names nobody, and those it named before that are not kept up.
fn named_in(room: &Room) -> Vec<OwnedUserId> {
    let mut named = vec![room.own_user_id().to_owned()];
    if room.name().is_none() {
        let heroes = room.clone_info().heroes().to_vec();
        named.extend(heroes.into_iter().map(|hero| hero.user_id));
    }
    named.sort_unstable();
    named.dedup();
    named
}

/// Whether the sync names everybody in `room`, so that nobody has to be read.
pub(super) fn all_named(room: &Room) -> bool {
    room.invited_members_count() == 0 && named_in(room).len() as u64 == room.joined_members_count()
}

/// Who is in `room`, or `None` when it holds more than [`MOST_PEOPLE`]. A sync
/// brings this device some of a room's people; it may hold some who left while it
/// was away. So it goes by the people it knows it holds all of, as it does of a small
/// room once that was read in the background (`members.rs`), else by those the server
/// names beside its own count of the room ([`named_in`]).
async fn people_in(room: &Room, me: &UserId) -> Result<Option<People>, Unread> {
    let info = room.clone_info();
    let joined = info.joined_members_count();
    if joined > MOST_PEOPLE {
        return Ok(None);
    }
    if room.are_members_synced() {
        let held = room.joined_user_ids().await.map_err(|_| Unread)?;
        let few = held.len() as u64 <= MOST_PEOPLE;
        return Ok(few.then_some(People {
            here: held,
            all: true,
        }));
    }
    if joined == 0 {
        // Nobody counted it: it may be of any size.
        return Err(Unread);
    }
    let mut here = named_in(room);
    if info.invited_members_count() > 0 {
        // The server names those who were only asked too, and they are not in it yet.
        // A sync brings the membership of few, so most who are in are not known to be.
        let asked = room.members_no_sync(RoomMemberships::INVITE).await;
        let asked = asked.map_err(|_| Unread)?;
        here.retain(|user| !asked.iter().any(|asked| asked.user_id() == user));
        if here.len() as u64 > joined {
            // One of them was asked, and it is not known who: sure are those alone who
            // are known to be in it.
            let held = room.joined_user_ids().await.map_err(|_| Unread)?;
            here.retain(|user| user == me || held.contains(user));
        }
    }
    let all = here.len() as u64 == joined;
    Ok(Some(People { here, all }))
}

/// What one room is to one handle.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Found {
    /// Theirs, and whether it is a chat with them alone.
    Room { direct: bool },
    /// It may be: who is in it, or its network, is not known here.
    Unread,
    /// Somebody in it is called so, and the room does not show that it is they.
    Unproven,
}

/// What a room of `people`, listed as a direct chat with `listed`, is to whoever
/// `is` says they are. In a chat with them alone nobody else counts but the own bot of
/// the bridge that made the room.
fn meets(
    people: &People,
    bridge: &Bridged,
    listed: Option<&UserId>,
    me: &UserId,
    is: impl Fn(&UserId) -> bool,
) -> Option<Found> {
    // The person is in every room of theirs.
    let is = |user: &UserId| user != me && is(user);
    let listed = listed.is_some_and(is);
    let alone = (people.here.iter()).all(|user| user == me || is(user) || bridge.is_own_bot(user));
    if people.here.iter().any(|user| is(user)) {
        let direct = listed && people.all && alone;
        return Some(Found::Room { direct });
    }
    if !people.all {
        return Some(Found::Unread);
    }
    // Their chat, which they have not joined yet or left: nobody else reads it. One
    // others are in is no longer theirs, whatever the person's own list says.
    (listed && alone).then_some(Found::Room { direct: true })
}

/// What `room` is to whom `network` calls `id`, by the bridge that made it.
fn stands_in(
    (network, id): (&str, &str),
    bridge: &Bridged,
    people: &People,
    listed: Option<&UserId>,
    me: &UserId,
) -> Option<Found> {
    let own = match bridge {
        // Whether it is a room of that network at all is not known yet.
        Bridged::NotKnown => return Some(Found::Unread),
        Bridged::By(bridge) if bridge.network != network => return None,
        Bridged::By(bridge) => bridge.own.as_ref(),
        Bridged::No => None,
    };
    let met = own.and_then(|own| {
        meets(people, bridge, listed, me, |user| {
            stand_in(user, me).is_some_and(|one| {
                (one.network, one.self_hosted, one.id) == (network, own.self_hosted, Some(id))
            })
        })
    });
    if matches!(met, Some(Found::Room { .. })) {
        return met;
    }
    let mut here = people.here.iter().map(AsRef::as_ref).chain(listed);
    if here.any(|user| may_stand_for(user, id, me)) {
        return Some(Found::Unproven);
    }
    // A room somebody only calls that network's may still hold more than is known.
    let unread = matches!(bridge, Bridged::By(_)) && !people.all;
    met.or(unread.then_some(Found::Unread))
}

/// What `room` is to each of `sought`, by its place among them.
async fn found_in(
    room: &Room,
    sought: &[Handle],
    me: &UserId,
    told: &Told,
) -> Result<Vec<(usize, Found)>, Unread> {
    let Some(people) = people_in(room, me).await? else {
        return Ok(Vec::new());
    };
    let targets = room.direct_targets();
    let mut targets = targets.iter().filter_map(|of| of.as_user_id());
    let listed = targets.next().filter(|_| targets.next().is_none());
    let any = |one: &Handle| matches!(one.whom, Whom::StandIn { .. });
    // Where nobody is called as a bridge's bot is, whether one made the room is of no
    // matter to a Matrix id.
    let bot = |user: &OwnedUserId| stand_in(user, me).is_some_and(|one| one.id.is_none());
    let bridge = if sought.iter().any(any) || people.here.iter().any(bot) {
        bridged_among(room, me, told).await
    } else {
        Bridged::NotKnown
    };
    let found = sought.iter().enumerate().filter_map(|(at, one)| {
        let found = match &one.whom {
            Whom::Nobody => None,
            Whom::User(id) => meets(&people, &bridge, listed, me, |user| user == id),
            Whom::StandIn { network, id } => stands_in((network, id), &bridge, &people, listed, me),
        };
        Some((at, found?))
    });
    Ok(found.collect())
}

/// What one account's rooms are to each of `sought`.
#[derive(Default, Clone)]
struct Rooms {
    rooms: Vec<HandleRoomVm>,
    unread: u32,
    unproven: u32,
}

/// Add to `all`, one for each of `sought`, what the rooms of one account are to it.
async fn look_through(account_id: &str, client: &Client, sought: &[Handle], all: &mut [Rooms]) {
    let Some(me) = client.user_id() else {
        for (one, _) in (all.iter_mut().zip(sought)).filter(|(_, of)| of.whom != Whom::Nobody) {
            one.unread += 1;
        }
        return;
    };
    let told = &Told::load(client).await;
    let rooms = client.joined_rooms().into_iter().filter(|room| {
        // As every list of chats: a Space is no chat, nor is an agent's old room.
        !room.is_space() && !crate::old_agent_rooms::is_old_agent_room(room.room_type().as_ref())
    });
    let mut read = stream::iter(rooms)
        .map(|room| async move {
            let found = found_in(&room, sought, me, told).await;
            let theirs = |(_, found): &(usize, Found)| matches!(found, Found::Room { .. });
            if !matches!(&found, Ok(found) if found.iter().any(theirs)) {
                return (found, None);
            }
            let name = resolved_room_name(&room, room.room_id().as_str()).await;
            let vm = HandleRoomVm {
                account_id: account_id.to_owned(),
                room_id: room.room_id().to_string(),
                name,
                network: bridge::room_bridge_network(&room).await,
                direct: false,
            };
            (found, Some(vm))
        })
        .buffer_unordered(AT_ONCE);
    while let Some((found, vm)) = read.next().await {
        // A room that could not be read may be any of theirs, and takes no other with it.
        let found = found.unwrap_or_else(|Unread| {
            let anybody = sought.iter().enumerate();
            let anybody = anybody.filter(|(_, one)| one.whom != Whom::Nobody);
            anybody.map(|(at, _)| (at, Found::Unread)).collect()
        });
        for (at, found) in found {
            match (found, &vm) {
                (Found::Room { direct }, Some(vm)) => all[at].rooms.push(HandleRoomVm {
                    direct,
                    ..vm.clone()
                }),
                (Found::Unproven, _) => all[at].unproven += 1,
                (Found::Unread | Found::Room { .. }, _) => all[at].unread += 1,
            }
        }
    }
}

impl AccountManager {
    /// What each of `handles` is and the rooms it leads to, in their order, over
    /// every account of the person's that is up: the chats with them first, then
    /// by name. It asks no server. It is refused when none of the person's accounts
    /// is up yet, which is not "no room".
    pub async fn people_rooms(
        &self,
        platform: &Arc<dyn Platform>,
        handles: &[String],
    ) -> Result<Vec<HandleRoomsVm>, CoreError> {
        let clients: Vec<_> = {
            let accounts = self.accounts.lock().await;
            let live = accounts.iter();
            live.map(|(id, handle)| (id.clone(), handle.client.clone()))
                .collect()
        };
        if clients.is_empty() && !registry::list_accounts(&platform.data_dir()?)?.is_empty() {
            let why = "none of the accounts is up yet".to_owned();
            return Err(AccountError::SyncStart(why).into());
        }
        let sought: Vec<Handle> = handles.iter().map(|handle| Handle::read(handle)).collect();
        let mut all = vec![Rooms::default(); sought.len()];
        if sought.iter().any(|one| one.whom != Whom::Nobody) {
            for (account_id, client) in &clients {
                look_through(account_id, client, &sought, &mut all).await;
            }
        }
        let read = handles.iter().zip(sought).zip(all);
        Ok(read
            .map(|((handle, read), all)| {
                let mut rooms = all.rooms;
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
                    unread: all.unread,
                    unproven: all.unproven,
                }
            })
            .collect())
    }
}

#[cfg(test)]
#[path = "tests/people.rs"]
mod tests;
