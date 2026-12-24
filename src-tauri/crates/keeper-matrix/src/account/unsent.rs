//! How the text of an unsent message comes back from a server that must not have it
//! (companion E05).
//!
//! Until companion E05 keeper left what is typed in the account data of every room, for
//! the person's other devices, and an older keeper on another device still does. Whoever
//! runs the server reads it there. Only a room known to be unencrypted may have it
//! ([`sealed::known`]).
//!
//! **No word is lost, and that comes first.** One task of the account takes such a text
//! back ([`watch`]), and nothing else does:
//!
//! 1. It reads what the server holds *now*: what a sync said may be yesterday's.
//! 2. It keeps that here, whole ([`keep`]).
//! 3. Then it empties the server's.
//!
//! Where one of the first two fails nothing is emptied, and it is tried again later.
//! What another device writes between the first and the last is still on that device.
//!
//! **When it looks.** At each room whose draft or whose encryption a sync tells of,
//! keeper's own writing heard back among them, and once after the start at all of them.
//! An empty draft is no reason to ask the server anything, so two devices do not answer
//! each other. After whatever it asked the server it pauses.

use std::collections::HashMap;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use matrix_sdk::config::RequestConfig;
use matrix_sdk::ruma::api::client::config::get_room_account_data;
use matrix_sdk::ruma::events::room::encryption::RoomEncryptionEventContent;
use matrix_sdk::ruma::events::{RoomAccountDataEventType, SyncStateEvent};
use matrix_sdk::ruma::{OwnedRoomId, RoomId};
use matrix_sdk::{Client, Room};
use serde::{Deserialize, Serialize};
use tokio::sync::Notify;
use tokio::time::Instant;

use super::sealed::{self, Known};
use crate::drafts::{self, KeeperDraftEvent, KeeperDraftEventContent};
use keeper_core::error::CoreError;
use keeper_core::registry;
use keeper_core::vm::RemoteDraftVm;

/// How long an account is left alone after its start before all its rooms are looked at.
const BEFORE: Duration = Duration::from_secs(10);
/// After whatever was asked of the server, done or not.
const BETWEEN: Duration = Duration::from_secs(1);
/// Before a room is looked at again that could not be done, and the longest that grows to.
const AGAIN: Duration = Duration::from_secs(60);
const AT_LAST: Duration = Duration::from_secs(60 * 60);
/// How long the server may take over one question.
const ANSWERS: Duration = Duration::from_secs(20);

// ---- What was taken back ------------------------------------------------

/// What was taken back from the server for a room.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct Taken {
    body: String,
    updated_ts: i64,
    /// The device that wrote it, or the last one of `merged`.
    origin: String,
    /// Whether it is texts of more than one put together: then it is only added to, and
    /// no device is done with all of it.
    #[serde(default)]
    merged: bool,
    /// Whether the person has it before them as the room's own draft: not to be offered
    /// again. Kept all the same, for when that device is done with it ([`ended`]).
    used: bool,
}

/// Held from the reading of a [`Taken`] to the writing of what becomes of it: an older one
/// is never written over a newer.
static ONE: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Where the account's own store keeps it: whole, however long it is, and gone with the
/// account at a sign-out.
fn place(room: &Room) -> Vec<u8> {
    format!("keeper.draft-taken-back::{}", room.room_id()).into_bytes()
}

fn unwritten(what: &str) -> CoreError {
    CoreError::Internal(format!("{what} a draft taken back"))
}

async fn read(room: &Room) -> Result<Option<Taken>, CoreError> {
    let client = room.client();
    let kept = client.state_store().get_custom_value(&place(room)).await;
    let kept = kept.map_err(|_| unwritten("could not read"))?;
    // Never written over unread.
    let taken = kept.map(|kept| serde_json::from_slice(&kept)).transpose();
    taken.map_err(|_| unwritten("could not read"))
}

async fn write(room: &Room, taken: &Taken) -> Result<(), CoreError> {
    let kept = serde_json::to_vec(taken).map_err(|_| unwritten("could not write"))?;
    let client = room.client();
    let store = client.state_store();
    let written = store.set_custom_value_no_read(&place(room), kept).await;
    written.map_err(|_| unwritten("could not write"))
}

/// Keep `text`, which the server holds, on this device: beside whatever is here, to be
/// offered when the room is opened ([`offered`]), and as the room's draft where there is
/// none, so that it is listed as one. The first is whole and nothing writes over it but
/// this; the second is cut like any draft, and a composer that is open may save over it.
pub(crate) async fn keep(
    room: &Room,
    account_id: &str,
    data_dir: &Path,
    text: KeeperDraftEventContent,
) -> Result<(), CoreError> {
    let _one = ONE.lock().await;
    let room_id = room.room_id().as_str();
    let own = registry::get_draft(data_dir, account_id, room_id)?;
    // Not by whose it is: what this device kept of its own may have been cut.
    if own.is_some_and(|own| own.contains(&text.body)) {
        return Ok(());
    }
    let before = read(room).await?.filter(|before| !before.used);
    let (body, merged) = match before {
        Some(before) if before.body.contains(&text.body) => (before.body, before.merged),
        // The same device's words from before, and nobody else's: it wrote on.
        Some(before)
            if text.body.contains(&before.body)
                || (before.origin == text.origin && !before.merged) =>
        {
            (text.body.clone(), false)
        }
        Some(before) => (format!("{}\n\n{}", text.body, before.body), true),
        None => (text.body.clone(), false),
    };
    let taken = Taken {
        body,
        updated_ts: text.updated_ts,
        origin: text.origin,
        merged,
        used: false,
    };
    write(room, &taken).await?;
    registry::keep_draft(data_dir, account_id, room_id, &text.body, text.updated_ts)
}

/// What was taken back for `room`, to be offered to its composer. Once the room's own
/// draft holds it, it is the person's to write on or throw away.
pub(crate) async fn offered(
    room: &Room,
    account_id: &str,
    data_dir: &Path,
) -> Result<Option<RemoteDraftVm>, CoreError> {
    let _one = ONE.lock().await;
    let Some(taken) = read(room).await?.filter(|taken| !taken.used) else {
        return Ok(None);
    };
    let own = registry::get_draft(data_dir, account_id, room.room_id().as_str())?;
    if own.is_some_and(|own| own.contains(&taken.body)) {
        return use_up(room, taken).await.map(|()| None);
    }
    Ok(Some(RemoteDraftVm {
        body: taken.body,
        updated_ts: taken.updated_ts,
    }))
}

async fn use_up(room: &Room, taken: Taken) -> Result<(), CoreError> {
    let used = true;
    write(room, &Taken { used, ..taken }).await
}

/// The person writes `body` in `room` now: what was taken back and is in it, is theirs.
pub(crate) async fn written(room: &Room, body: &str) {
    let _one = ONE.lock().await;
    if let Ok(Some(taken)) = read(room).await {
        if !taken.used && body.contains(&taken.body) {
            // Unwritten, it is offered once more, which loses nothing.
            let _ = use_up(room, taken).await;
        }
    }
}

/// The device `origin` sent its draft of `room`, or threw it away: what was taken from it
/// is no draft here either, unless the person wrote on in it.
async fn ended(room: &Room, account_id: &str, data_dir: &Path, origin: &str) {
    let _one = ONE.lock().await;
    let Ok(Some(taken)) = read(room).await else {
        return;
    };
    if taken.merged || taken.origin != origin || origin == drafts::own_device_id(room) {
        return;
    }
    let room_id = room.room_id().as_str();
    if registry::delete_own_draft(data_dir, account_id, room_id, &[taken.body]).is_ok() {
        let client = room.client();
        let _ = client.state_store().remove_custom_value(&place(room)).await;
    }
}

// ---- Looking ------------------------------------------------------------

/// The rooms to look at, each with when, and how often it could not be done.
#[derive(Default)]
struct Looks {
    due: Mutex<HashMap<OwnedRoomId, (Instant, u32)>>,
    woken: Notify,
}

impl Looks {
    fn due(&self) -> MutexGuard<'_, HashMap<OwnedRoomId, (Instant, u32)>> {
        self.due.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn at(&self, room: &RoomId) {
        self.due().insert(room.to_owned(), (Instant::now(), 0));
        self.woken.notify_one();
    }

    /// `room` could not be done for the `tries`-th time. Told of anew meanwhile, it is
    /// looked at for that.
    fn again(&self, room: OwnedRoomId, tries: u32) {
        let wait = AGAIN.saturating_mul(1 << tries.min(6)).min(AT_LAST);
        let mut due = self.due();
        due.entry(room)
            .or_insert((Instant::now() + wait, tries + 1));
    }

    /// The next room, once it is time for it.
    async fn next(&self) -> (OwnedRoomId, u32) {
        loop {
            let first = {
                let mut due = self.due();
                let first = due.iter().min_by_key(|(_, (when, _))| *when);
                let first = first.map(|(room, (when, tries))| (room.clone(), *when, *tries));
                if let Some((room, when, tries)) = &first {
                    if *when <= Instant::now() {
                        due.remove(room);
                        return (room.clone(), *tries);
                    }
                }
                first.map(|(_, when, _)| when)
            };
            let woken = self.woken.notified();
            match first {
                Some(when) => tokio::select! {
                    () = woken => {}
                    () = tokio::time::sleep_until(when) => {}
                },
                None => woken.await,
            }
        }
    }
}

/// Take back, for as long as the account lives, each text its server must not have.
/// Begin before the account syncs: what a sync tells of is heard from here on. The answer
/// is the task to run.
pub(crate) fn watch(
    client: &Client,
    account_id: String,
    data_dir: PathBuf,
) -> impl Future<Output = ()> + Send + 'static {
    let looks = Arc::new(Looks::default());
    let (told, sealing) = (Arc::clone(&looks), Arc::clone(&looks));
    let heard = [
        client.add_event_handler(move |_: KeeperDraftEvent, room: Room| {
            told.at(room.room_id());
            std::future::ready(())
        }),
        client.add_event_handler(
            move |_: SyncStateEvent<RoomEncryptionEventContent>, room: Room| {
                sealing.at(room.room_id());
                std::future::ready(())
            },
        ),
    ]
    .map(|handler| client.event_handler_drop_guard(handler));
    let client = client.clone();
    async move {
        let _heard = heard;
        let all = async {
            tokio::time::sleep(BEFORE).await;
            for room in client.rooms() {
                looks.at(room.room_id());
            }
        };
        let each = async {
            loop {
                let (id, tries) = looks.next().await;
                let Some(room) = client.get_room(&id) else {
                    continue;
                };
                match take_back(&room, &account_id, &data_dir).await {
                    Ok(false) => continue,
                    Ok(true) => {}
                    Err(why) => {
                        tracing::debug!(account_id = %account_id, %why, "a draft at the server could not be taken back yet");
                        looks.again(id, tries);
                    }
                }
                tokio::time::sleep(BETWEEN).await;
            }
        };
        tokio::join!(all, each);
    }
}

/// Take the draft of `room` back, if its server must not have it. Whether the server was
/// asked anything.
async fn take_back(room: &Room, account_id: &str, data_dir: &Path) -> Result<bool, CoreError> {
    let told = drafts::held(room).await.map_err(|e| drafts::said(&e))?;
    let Some(told) = told else {
        return Ok(false);
    };
    if told.body.is_empty() {
        ended(room, account_id, data_dir, &told.origin).await;
        return Ok(false);
    }
    match sealed::known(room).await {
        Known::Open => return Ok(false),
        Known::Sealed => {}
        Known::NotYet => match sealed::is_encrypted_now(room).await {
            Some(true) => {}
            Some(false) => return Ok(true),
            None => return Err(CoreError::Internal("the server did not say".to_owned())),
        },
    }
    // As late as can be, for a server has no "empty it if it still says this": what another
    // device writes between this and the emptying is gone from here, and still on that one.
    let Some(now) = at_server(room).await? else {
        return Ok(true);
    };
    if !now.body.is_empty() {
        keep(room, account_id, data_dir, now).await?;
        drafts::put(room, "").await?;
        tracing::info!(account_id = %account_id, "a draft was taken back from the server");
    }
    Ok(true)
}

/// The draft of `room` as its server holds it now; `None` where it holds none.
async fn at_server(room: &Room) -> Result<Option<KeeperDraftEventContent>, CoreError> {
    let request = get_room_account_data::v3::Request::new(
        room.own_user_id().to_owned(),
        room.room_id().to_owned(),
        RoomAccountDataEventType::from(drafts::KIND),
    );
    let client = room.client();
    let once = RequestConfig::new().disable_retry().timeout(ANSWERS);
    match client.send(request).with_request_config(once).await {
        Ok(answer) => {
            let content = answer.account_data.deserialize_as_unchecked();
            // What cannot be read is not emptied either.
            content
                .map(Some)
                .map_err(|_| CoreError::Internal("an unreadable draft".to_owned()))
        }
        Err(error) if sealed::is_none_there(&error) => Ok(None),
        Err(error) => Err(drafts::said(&error.into())),
    }
}
