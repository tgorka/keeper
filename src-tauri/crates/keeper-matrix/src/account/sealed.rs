//! What the server must not get to read, whatever it says of a room (companion E05).
//!
//! Whether a room is encrypted, the SDK learns from the server, and one that leaves
//! `m.room.encryption` out of its answers got messages unencrypted that way
//! (RUSTSEC-2026-0704). The SDK now keeps what it asked for itself. keeper does not
//! rest on that alone:
//!
//! - **A group made here is encrypted from its first event, and stays so here.** The
//!   account's own store remembers which were made ([`mark_made`]), and which were
//!   asked for and never confirmed ([`asked_for`]). Nothing is handed to the send
//!   queue for one that the SDK, or the server, does not call encrypted ([`check`]):
//!   the person is told instead. What was in the queue before keeper started goes out
//!   encrypted all the same, or the account sends nothing ([`start_sending`]); once a room
//!   is encrypted for the SDK, no answer of a server takes that back.
//! - **What the person has not sent stays on this computer**, but for a room that is
//!   known to be unencrypted ([`is_open`]): anything kept for a room at its server is
//!   readable there.
//!
//! The memory is one sign-in's: a sign-out leaves nothing of the account here, and the
//! next one believes the server until the group's encryption event has come.

use std::time::Duration;

use matrix_sdk::config::RequestConfig;
use matrix_sdk::ruma::api::client::state::get_state_event_for_key;
use matrix_sdk::ruma::api::error::ErrorKind;
use matrix_sdk::ruma::events::room::encryption::RoomEncryptionEventContent;
use matrix_sdk::ruma::events::StateEventType;
use matrix_sdk::ruma::RoomId;
use matrix_sdk::{Client, EncryptionState, HttpError, Room, RoomInfo, RoomState};
use serde_json::Value;
use tokio::sync::Mutex;

use super::bridged::Told;
use keeper_core::error::SendError;

/// Where an account's own store keeps that `room` was made here. A key a room, and
/// never a place in [`Told`]: that list has one writer, which holds it in memory.
fn made(room: &RoomId) -> Vec<u8> {
    format!("keeper.room-made-here::{room}").into_bytes()
}

/// Where it keeps the names of the groups that were asked for and not confirmed.
const ASKED: &[u8] = b"keeper.groups-asked-for";
/// How many of them: the newest.
const ASKED_KEPT: usize = 50;
/// Held while [`ASKED`] is read and written anew.
static ASKING: Mutex<()> = Mutex::const_new(());

/// Remember that the person has just made `room` here, encrypted, before a sync tells
/// of it; no bridge did. Whether that could be written.
pub(crate) async fn mark_made(room: &Room) -> bool {
    let client = room.client();
    let key = made(room.room_id());
    let marked = client.state_store().set_custom_value(&key, vec![1]);
    let marked = marked.await.is_ok();
    if !marked {
        tracing::warn!("a room made here could not be remembered as one");
    }
    marked
}

/// Whether [`mark_made`] was said of `room`; `None` where the store does not tell.
pub(crate) async fn was_made(room: &Room) -> Option<bool> {
    let client = room.client();
    let key = made(room.room_id());
    let marked = client.state_store().get_custom_value(&key).await.ok()?;
    Some(marked.is_some())
}

async fn asked(client: &Client) -> Option<Vec<String>> {
    let kept = client.state_store().get_custom_value(ASKED).await.ok()?;
    match kept {
        Some(kept) => serde_json::from_slice(&kept).ok(),
        None => Some(Vec::new()),
    }
}

async fn keep_asked(client: &Client, names: &[String]) -> Option<()> {
    let kept = serde_json::to_vec(names).ok()?;
    let store = client.state_store();
    store.set_custom_value(ASKED, kept).await.ok()?;
    Some(())
}

/// Remember, before the server is asked for it, that a group called `name` is to be
/// encrypted: it may make the room and not say so. `None` where that cannot be written.
pub(crate) async fn asked_for(client: &Client, name: &str) -> Option<()> {
    let _one = ASKING.lock().await;
    let mut names = asked(client).await?;
    names.push(name.to_owned());
    let old = names.len().saturating_sub(ASKED_KEPT);
    keep_asked(client, &names[old..]).await
}

/// The group called `name` is made, and remembered as itself.
pub(crate) async fn confirmed(client: &Client, name: &str) {
    let _one = ASKING.lock().await;
    let Some(mut names) = asked(client).await else {
        return;
    };
    if let Some(at) = names.iter().rposition(|asked| asked == name) {
        names.remove(at);
        // Left there it only holds back an unencrypted room of that name.
        let _ = keep_asked(client, &names).await;
    }
}

/// Whether `room` was made here as an encrypted one: as itself, or, by its name, as one
/// the server never confirmed. `None` where the store does not tell.
async fn made_here(room: &Room) -> Option<bool> {
    if was_made(room).await? {
        return Some(true);
    }
    let names = asked(&room.client()).await?;
    let own = room.creators();
    let own = own.is_none_or(|by| by.iter().any(|by| by == room.own_user_id()));
    Some(own && room.name().is_some_and(|name| names.contains(&name)))
}

/// Whether what this device was told of `room`, by a sync or by an invitation to it, says
/// that it is encrypted, in the one way anybody can read. `None` where the store does not
/// tell.
pub(crate) async fn was_told(room: &Room) -> Option<bool> {
    use matrix_sdk::deserialized_responses::RawAnySyncOrStrippedState::{Stripped, Sync};
    let said = room.get_state_event(StateEventType::RoomEncryption, "");
    let said = said.await.ok()?.and_then(|event| match event {
        Sync(raw) => raw.deserialize_as_unchecked::<Value>().ok(),
        Stripped(raw) => raw.deserialize_as_unchecked::<Value>().ok(),
    });
    Some(said.is_some_and(|event| event["content"]["algorithm"] == "m.megolm.v1.aes-sha2"))
}

/// Whether the server says, of a room it has told everything of, that it is not
/// encrypted, or in no way anybody can read. `None` where the store does not tell.
async fn denied(room: &Room) -> Option<bool> {
    if was_told(room).await? {
        return Some(false);
    }
    // Before the first sync of the room there is nothing the server left out.
    Told::has(room).await
}

/// Whether a message may be handed to the queue for `room`: not while the account sends
/// nothing ([`start_sending`]), nor where the room was made here as an encrypted one and is
/// none by now.
pub(crate) async fn check(room: &Room) -> Result<(), SendError> {
    let client = room.client();
    if !client.send_queue().is_enabled() {
        // The person asks for it: so it is tried once more.
        start_sending(&client).await?;
    }
    if !made_here(room).await.ok_or(SendError::NotSure)? {
        return Ok(());
    }
    let sealed = room.encryption_state().is_encrypted();
    if sealed && !denied(room).await.ok_or(SendError::NotSure)? {
        return Ok(());
    }
    tracing::warn!("a room made here as encrypted is not, by its server: nothing is sent into it");
    Err(SendError::NotEncrypted)
}

/// What this device knows of whether a server may keep what the person has not sent into
/// a room: only one that is unencrypted may.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Known {
    /// It is unencrypted, by the last this device was told.
    Open,
    /// It is encrypted, or was made here as such, or the person is not in it.
    Sealed,
    NotYet,
}

/// By what is on this device; no server is asked.
pub(crate) async fn known(room: &Room) -> Known {
    if room.state() != RoomState::Joined || room.encryption_state().is_encrypted() {
        return Known::Sealed;
    }
    match made_here(room).await {
        Some(true) => Known::Sealed,
        Some(false) if room.encryption_state() == EncryptionState::NotEncrypted => Known::Open,
        _ => Known::NotYet,
    }
}

/// Whether `room` is unencrypted by the server's word now, and nothing here says other:
/// what this device was told may be from before somebody encrypted it.
pub(crate) async fn is_open(room: &Room) -> bool {
    known(room).await != Known::Sealed
        && made_here(room).await == Some(false)
        && is_encrypted_now(room).await == Some(false)
}

/// How long a server may take to say it.
const SAYS: Duration = Duration::from_secs(10);

/// Whether the server says now that `room` is encrypted. `None` where it does not say:
/// nobody answered, or it refused to.
pub(crate) async fn is_encrypted_now(room: &Room) -> Option<bool> {
    let request = get_state_event_for_key::v3::Request::new(
        room.room_id().to_owned(),
        StateEventType::RoomEncryption,
        String::new(),
    );
    let client = room.client();
    let once = RequestConfig::new().disable_retry().timeout(SAYS);
    match client.send(request).with_request_config(once).await {
        Ok(_) => Some(true),
        Err(error) if is_none_there(&error) => Some(false),
        Err(_) => None,
    }
}

/// Whether `error` is the server's word that there is no such thing.
pub(crate) fn is_none_there(error: &HttpError) -> bool {
    error.client_api_error_kind() == Some(&ErrorKind::NotFound)
}

/// The person is in `room` again, or for the first time, by an act of theirs here, and no
/// sync has told of it yet. Somebody may have encrypted it since they were in it last, so
/// the server is asked. Its word only ever adds encryption: that it has none is no news,
/// and takes back nothing that this device was told, by the invitation (`told`, read
/// before the join: [`was_told`]) or by a sync.
///
/// Where it does not say, that the room was not encrypted is forgotten: the SDK then asks
/// before it sends. Where what is known now cannot be written down, it holds as long as
/// keeper runs, and this message is not sent ([`SendError::NotSure`]).
pub(crate) async fn joined_anew(room: &Room, told: bool) -> Result<(), SendError> {
    if room.encryption_state().is_encrypted() {
        return Ok(());
    }
    let told = told || room.encryption_settings().is_some();
    let now = if told {
        Some(true)
    } else {
        is_encrypted_now(room).await
    };
    let encrypted = match now {
        Some(true) => true,
        None if room.encryption_state() == EncryptionState::NotEncrypted => false,
        _ => return Ok(()),
    };
    let known = |info| (known_as(info, encrypted), Default::default());
    if room.update_and_save_room_info(known).await.is_err() {
        room.update_room_info(known).await;
        tracing::warn!("what is known of a joined room's encryption could not be written down");
        return Err(SendError::NotSure);
    }
    Ok(())
}

/// What the SDK knows of a room: that it is encrypted, so that whatever is sent into it
/// goes out so, or not whether it is, so that it asks the server before it sends.
fn known_as(mut info: RoomInfo, encrypted: bool) -> RoomInfo {
    if encrypted {
        let how = RoomEncryptionEventContent::with_recommended_defaults();
        info.set_encryption_event(Some(how.into()));
        info.mark_encryption_state_synced();
    } else {
        info.mark_encryption_state_missing();
    }
    info
}

/// Let the account send: the one place that switches its queue on, at its start, after a
/// reconnect, and when the person sends while it is off.
///
/// Off, it is so for the whole account. What waits in it from an earlier run is sent by
/// the SDK as soon as it is on, room by room, and a room whose encryption the SDK does not
/// know gets it unencrypted. So first each room of keeper's own that has something waiting
/// is made to go out encrypted ([`seal_queued`]); where that cannot be done, or not even be
/// read, nothing is sent at all.
pub(crate) async fn start_sending(client: &Client) -> Result<(), SendError> {
    let queue = client.send_queue();
    if !queue.is_enabled() {
        if let Err(what) = seal_queued(client).await {
            tracing::error!(
                what,
                "nothing is sent on this account: what waits may go unencrypted"
            );
            return Err(SendError::NotSure);
        }
    }
    queue.set_enabled(true).await;
    Ok(())
}

/// How long an account that sends nothing waits before it is tried again.
const TRIED_AGAIN: Duration = Duration::from_secs(if cfg!(test) { 1 } else { 15 });

/// While the account sends nothing, try again by time, until it goes: what waits would
/// else wait without a word for a reconnect or for the next one the person sends.
/// `changed` is called each time it falls silent, or speaks again.
pub(crate) async fn keep_trying(client: Client, changed: impl Fn()) {
    let mut silent = !client.send_queue().is_enabled();
    loop {
        let off = !client.send_queue().is_enabled();
        let now = off && start_sending(&client).await.is_err();
        if now != silent {
            silent = now;
            changed();
        }
        tokio::time::sleep(TRIED_AGAIN).await;
    }
}

/// A message that waits in the queue, for a room made here that the SDK does not take for
/// encrypted, is to go out encrypted. An older keeper may have left it there. Whoever
/// writes the next one is told ([`check`]).
async fn seal_queued(client: &Client) -> Result<(), &'static str> {
    let waiting = client.state_store().load_rooms_with_unsent_requests();
    let waiting = waiting.await.map_err(|_| "what waits could not be read")?;
    for id in waiting {
        let Some(room) = client.get_room(&id) else {
            continue;
        };
        if room.encryption_state().is_encrypted() {
            continue;
        }
        match made_here(&room).await {
            Some(false) => continue,
            Some(true) => {}
            None => return Err("which rooms were made here could not be read"),
        }
        let encrypted = |info| (known_as(info, true), Default::default());
        let sealed = room.update_and_save_room_info(encrypted).await;
        sealed.map_err(|_| "a room could not be sealed")?;
        tracing::warn!("what waited for a room made here goes out encrypted");
    }
    Ok(())
}

#[cfg(test)]
#[path = "tests/sealed.rs"]
pub(crate) mod tests;
