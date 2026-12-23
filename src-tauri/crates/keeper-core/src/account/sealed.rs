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
//!   encrypted all the same ([`seal_queued`]); once a room is encrypted for the SDK,
//!   no answer of a server takes that back.
//! - **What the person has not sent stays on this computer**, but for a room that is
//!   known to be unencrypted ([`is_open`]): anything kept for a room at its server is
//!   readable there.
//!
//! The memory is one sign-in's: a sign-out leaves nothing of the account here, and the
//! next one believes the server until the group's encryption event has come.

use matrix_sdk::ruma::events::room::encryption::RoomEncryptionEventContent;
use matrix_sdk::ruma::events::StateEventType;
use matrix_sdk::ruma::RoomId;
use matrix_sdk::{Client, EncryptionState, Room, RoomState};
use serde_json::Value;
use tokio::sync::Mutex;

use super::bridged::Told;
use crate::error::SendError;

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

/// Whether the server says, of a room it has told everything of, that it is not
/// encrypted, or in no way anybody can read. `None` where the store does not tell.
async fn denied(room: &Room) -> Option<bool> {
    use matrix_sdk::deserialized_responses::RawAnySyncOrStrippedState::{Stripped, Sync};
    let said = room.get_state_event(StateEventType::RoomEncryption, "");
    let said = said.await.ok()?.and_then(|event| match event {
        Sync(raw) => raw.deserialize_as_unchecked::<Value>().ok(),
        Stripped(raw) => raw.deserialize_as_unchecked::<Value>().ok(),
    });
    let algorithm = said.as_ref().map(|event| &event["content"]["algorithm"]);
    if algorithm.is_some_and(|algorithm| algorithm == "m.megolm.v1.aes-sha2") {
        return Some(false);
    }
    // Before the first sync of the room there is nothing the server left out.
    Some(Told::load(&room.client()).await.holds(room.room_id()))
}

/// Whether a message may be handed to the queue for `room`: not where the room was
/// made here as an encrypted one and is none by now.
pub(crate) async fn check(room: &Room) -> Result<(), SendError> {
    let unread = || {
        let why = "keeper could not read whether the room is an encrypted one of its own";
        SendError::Dispatch(why.to_owned())
    };
    if !made_here(room).await.ok_or_else(unread)? {
        return Ok(());
    }
    let sealed = room.encryption_state().is_encrypted();
    if sealed && !denied(room).await.ok_or_else(unread)? {
        return Ok(());
    }
    tracing::warn!("a room made here as encrypted is not, by its server: nothing is sent into it");
    Err(SendError::NotEncrypted)
}

/// Whether `room` is known to be unencrypted, so that its server may keep what the
/// person has not sent. What this device does not know yet is no yes.
pub(crate) async fn is_open(room: &Room) -> bool {
    room.state() == RoomState::Joined
        && room.encryption_state() == EncryptionState::NotEncrypted
        && made_here(room).await == Some(false)
}

/// Before the queues start: a message that waits in one, for a room made here that the
/// SDK does not take for encrypted, is to go out encrypted. An older keeper may have
/// left it there. Whoever writes the next one is told ([`check`]).
pub(crate) async fn seal_queued(client: &Client) {
    let waiting = client.state_store().load_rooms_with_unsent_requests();
    for id in waiting.await.unwrap_or_default() {
        let Some(room) = client.get_room(&id) else {
            continue;
        };
        if room.encryption_state().is_encrypted() || made_here(&room).await == Some(false) {
            continue;
        }
        let sealed = room.update_and_save_room_info(|mut info| {
            let how = RoomEncryptionEventContent::with_recommended_defaults();
            info.set_encryption_event(Some(how.into()));
            info.mark_encryption_state_synced();
            (info, Default::default())
        });
        match sealed.await {
            Ok(()) => tracing::warn!("what waited for a room made here goes out encrypted"),
            Err(error) => {
                tracing::error!(%error, "what waits for a room made here is held back");
                room.send_queue().set_enabled(false);
            }
        }
    }
}

#[cfg(test)]
#[path = "tests/sealed.rs"]
pub(crate) mod tests;
