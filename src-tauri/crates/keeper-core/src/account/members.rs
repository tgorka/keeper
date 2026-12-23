//! Who is in the person's small rooms, read in the background (Companion E05 S6).
//!
//! A person's note shows the rooms they are in, and opening a note asks no server:
//! that would say whose note it is (`people.rs`). A sync does not bring who is in a
//! room either. It names a few of an unnamed room's people, for the room to be called
//! after, and nobody of a named one, as every channel of Slack or Discord is.
//!
//! So keeper reads the people of small rooms by itself, once an account's sync has
//! settled, and those of a room that came, or whose people changed, after that. What
//! it asks for is the rooms' alone: which ones, in what order and when follows from
//! how lately something happened in each and from nothing the person looks at.
//!
//! It is gentle: one room at a time with a pause after it, a number a day, and never
//! while the server cannot be reached. What was read is in the SDK's own store, which
//! knows of each room whether it holds all of its people, so a keeper that starts
//! again goes on where the last one stopped.

use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use matrix_sdk::ruma::api::error::ErrorKind;
use matrix_sdk::ruma::OwnedRoomId;
use matrix_sdk::{Client, Room};
use matrix_sdk_ui::sync_service::{State, SyncService};
use serde::{Deserialize, Serialize};
use tokio::sync::broadcast::error::RecvError;
use tokio::task::JoinHandle;

use super::people::{all_named, MOST_PEOPLE};

/// How gently rooms are read.
#[derive(Debug, Clone, Copy)]
pub(super) struct Pace {
    /// How long a sync has run before the first room is read, and again after the
    /// server could not be reached: what it still brings comes first.
    pub(super) settle: Duration,
    /// Between one room and the next.
    pub(super) between: Duration,
    /// The least between two readings of one room. The SDK forgets that it holds a
    /// room's people whenever it may have missed something, and when the room is
    /// opened.
    pub(super) rest: Duration,
    /// How long one room is waited for.
    pub(super) wait: Duration,
    /// After a failure, doubled with each one after it, up to the second.
    pub(super) back_off: (Duration, Duration),
    /// The most rooms read for an account in a day.
    pub(super) a_day: u32,
}

impl Pace {
    const GENTLE: Self = Self {
        settle: Duration::from_secs(10),
        between: Duration::from_secs(1),
        rest: Duration::from_secs(60),
        wait: Duration::from_secs(30),
        back_off: (Duration::from_secs(5), Duration::from_secs(15 * 60)),
        a_day: 300,
    };
}

/// How many rooms were read in a day, as the account's own store keeps it: a keeper
/// that is started often asks no more for that.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize)]
struct Today {
    day: u64,
    read: u32,
}

/// Where an account's own store keeps [`Today`]. It names no room.
const TODAY: &[u8] = b"keeper.members-read-today";

fn day() -> u64 {
    let since = SystemTime::now().duration_since(UNIX_EPOCH);
    since.map_or(0, |since| since.as_secs() / (24 * 60 * 60))
}

pub(super) struct Reader {
    client: Client,
    /// The account's sync; without one it always runs.
    sync: Option<Arc<SyncService>>,
    pace: Pace,
    /// When each room was read in this run.
    read_at: HashMap<OwnedRoomId, Instant>,
    /// Rooms whose people the server does not tell this account.
    refused: HashSet<OwnedRoomId>,
    failures: u32,
}

impl Reader {
    pub(super) fn new(client: Client, sync: Option<Arc<SyncService>>, pace: Pace) -> Self {
        Self {
            client,
            sync,
            pace,
            read_at: HashMap::new(),
            refused: HashSet::new(),
            failures: 0,
        }
    }

    /// Whether the account syncs now.
    fn online(&self) -> bool {
        let state = self.sync.as_ref().map(|sync| sync.state().get());
        matches!(state, None | Some(State::Running))
    }

    /// Whether `room` is one of few people, and who they are is not known here.
    fn wants(&self, room: &Room) -> bool {
        let few = (1..=MOST_PEOPLE).contains(&room.joined_members_count());
        few && !room.are_members_synced()
            && !room.is_space()
            && !crate::old_agent_rooms::is_old_agent_room(room.room_type().as_ref())
            && !self.refused.contains(room.room_id())
            && !all_named(room)
    }

    /// The next room to read: of those that rested, the one something happened in last.
    pub(super) fn next(&self) -> Option<Room> {
        let rested = |room: &Room| {
            let read = self.read_at.get(room.room_id());
            read.is_none_or(|at| at.elapsed() >= self.pace.rest)
        };
        let rooms = self.client.joined_rooms().into_iter();
        rooms
            .filter(|room| rested(room) && self.wants(room))
            .max_by_key(|room| {
                let latest = room.recency_stamp().map(u64::from);
                (latest, Reverse(room.room_id().to_owned()))
            })
    }

    /// Take one of today's readings; `false` when none is left.
    async fn take(&self) -> bool {
        let store = self.client.state_store();
        let kept = store.get_custom_value(TODAY).await.ok().flatten();
        let kept: Option<Today> = kept.and_then(|kept| serde_json::from_slice(&kept).ok());
        let day = day();
        let read = kept
            .filter(|kept| kept.day == day)
            .map_or(0, |kept| kept.read);
        if read >= self.pace.a_day {
            return false;
        }
        let now = Today {
            day,
            read: read + 1,
        };
        // One that cannot be counted is not asked for.
        let Ok(now) = serde_json::to_vec(&now) else {
            return false;
        };
        store.set_custom_value(TODAY, now).await.is_ok()
    }

    /// Read `room`'s people, and answer how long to wait then.
    async fn read(&mut self, room: &Room) -> Duration {
        let id = room.room_id().to_owned();
        self.read_at.insert(id.clone(), Instant::now());
        match tokio::time::timeout(self.pace.wait, room.sync_members()).await {
            Ok(Ok(())) => {}
            // The server will say the same again.
            Ok(Err(error))
                if matches!(
                    error.client_api_error_kind(),
                    Some(ErrorKind::Forbidden | ErrorKind::NotFound)
                ) =>
            {
                self.refused.insert(id);
            }
            Ok(Err(_)) | Err(_) => {
                // It is the server's or the network's fault and not the room's.
                self.read_at.remove(&id);
                let (first, most) = self.pace.back_off;
                let wait = first.saturating_mul(1 << self.failures.min(16)).min(most);
                self.failures += 1;
                tracing::debug!(failures = self.failures, "a room's people were not read");
                return wait;
            }
        }
        self.failures = 0;
        self.pace.between
    }

    /// Read room after room until none is left that may be read now.
    pub(super) async fn read_on(&mut self) {
        while self.online() {
            let Some(room) = self.next() else {
                return;
            };
            if !self.take().await {
                return;
            }
            let wait = self.read(&room).await;
            tokio::time::sleep(wait).await;
        }
    }

    /// Read what there is, and what comes, for as long as the account is up.
    async fn run(mut self) {
        let mut changes = self.client.room_info_notable_update_receiver();
        loop {
            while !self.online() {
                tokio::time::sleep(self.pace.settle).await;
            }
            tokio::time::sleep(self.pace.settle).await;
            self.read_on().await;
            // Something of a room changed, or one that was read a moment ago rested.
            tokio::select! {
                change = changes.recv() => {
                    if matches!(change, Err(RecvError::Closed)) {
                        return;
                    }
                }
                () = tokio::time::sleep(self.pace.rest) => {}
            }
        }
    }
}

/// What reads an account's small rooms, for as long as the account is up.
pub(crate) struct MemberReader(JoinHandle<()>);

/// Begin to read the small rooms of the account `client` is, which syncs by `sync`.
pub(crate) fn read_small_rooms(client: &Client, sync: &Arc<SyncService>) -> MemberReader {
    let reader = Reader::new(client.clone(), Some(Arc::clone(sync)), Pace::GENTLE);
    MemberReader(tokio::spawn(reader.run()))
}

impl MemberReader {
    /// Read no more. Nothing of the account's store is held after it.
    pub(crate) async fn stop(mut self) {
        self.0.abort();
        let _ = (&mut self.0).await;
    }
}

impl Drop for MemberReader {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// Read every small room of `client`'s at once, as a keeper that has been up for a
/// while did.
#[cfg(test)]
pub(crate) async fn read_all(client: &Client) {
    let now = Pace {
        settle: Duration::ZERO,
        between: Duration::ZERO,
        a_day: u32::MAX,
        ..Pace::GENTLE
    };
    Reader::new(client.clone(), None, now).read_on().await;
}

#[cfg(test)]
#[path = "tests/members.rs"]
mod tests;
