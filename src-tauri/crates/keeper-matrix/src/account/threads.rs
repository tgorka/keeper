//! A room's threads (D-53). A thread's view is a view like the room's own, made
//! by [`AccountManager::open_view`] with [`crate::timeline::Shows::Thread`]: its
//! acts name it, and an act made in no view never borrows it.
//!
//! What is written in a thread's view goes to that thread, at once or after Undo
//! Send: the held row keeps the event at the thread's root, and the scheduler
//! sends it through a timeline of that thread. The SDK writes the thread into it.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, PoisonError};

use matrix_sdk::ruma::{OwnedEventId, OwnedRoomId, RoomId};

use super::{AccountManager, TimelineSink};
use crate::timeline::Shows;
use keeper_core::error::{CoreError, SendError};
use keeper_core::platform::Platform;
use keeper_core::registry;
use keeper_core::vm::TimelineBatch;

/// A thread, by its account, its room and the event at its root.
type Thread = (String, String, String);

/// The threads the page was told of since keeper started, each called by its
/// place in `all`. The page must know that a message, a held answer and an open
/// thread are one thread, and event ids do not cross to it (NFR-9). The place of one
/// that was forgotten stays empty: no name is ever another thread's.
#[derive(Default)]
struct Named {
    all: Vec<Option<Thread>>,
    places: HashMap<Thread, usize>,
}

static NAMED: LazyLock<Mutex<Named>> = LazyLock::new(Mutex::default);

/// How a thread's name begins; a render key begins with its view's (`v12-`).
const NAME: &str = "thread-";

/// What the page calls the thread that begins at `root`: the same name for as
/// long as keeper runs.
pub(crate) fn name_of(account_id: &str, room_id: &str, root: &str) -> String {
    let thread = (account_id.to_owned(), room_id.to_owned(), root.to_owned());
    let mut named = NAMED.lock().unwrap_or_else(PoisonError::into_inner);
    let next = named.all.len();
    let at = *named.places.entry(thread.clone()).or_insert(next);
    if at == next {
        named.all.push(Some(thread));
    }
    format!("{NAME}{at}")
}

/// The root of the thread of this room that [`name_of`] called `name`.
fn root_named(account_id: &str, room_id: &RoomId, name: &str) -> Option<OwnedEventId> {
    let at: usize = name.strip_prefix(NAME)?.parse().ok()?;
    let named = NAMED.lock().unwrap_or_else(PoisonError::into_inner);
    let (account, room, root) = named.all.get(at)?.as_ref()?;
    if account != account_id || room != room_id.as_str() {
        return None;
    }
    OwnedEventId::try_from(root.as_str()).ok()
}

/// Forget the threads of an account that was taken down.
pub(super) fn forget(account_id: &str) {
    let mut named = NAMED.lock().unwrap_or_else(PoisonError::into_inner);
    let Named { all, places } = &mut *named;
    places.retain(|(account, ..), at| {
        let keeps = account != account_id;
        if !keeps {
            all[*at] = None;
        }
        keeps
    });
}

/// The rows taken back in threads ([`keeper_core::registry::take_back`]) that the page has:
/// Undo handed them over, or the first view of their thread since keeper started did.
/// Each goes to the page once, which keeps it from then on, and here it is known what a
/// send from the thread uses up.
#[derive(Default)]
pub(super) struct TakenBack(Mutex<HashSet<String>>);

impl TakenBack {
    fn all(&self) -> MutexGuard<'_, HashSet<String>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// The page has `row` now; answers whether it had not before.
    pub(super) fn has(&self, row: &str) -> bool {
        self.all().insert(row.to_owned())
    }
}

impl AccountManager {
    /// Something was sent, or held, from the thread at `thread`: what was taken back
    /// there and handed to its composer went with it, or was dropped by the person. With
    /// `words` that is all of it; a file alone takes the files along and leaves the rest.
    pub(super) fn sent_in_thread(
        &self,
        platform: &Arc<dyn Platform>,
        account_id: &str,
        room_id: &RoomId,
        thread: Option<&OwnedEventId>,
        words: bool,
    ) {
        let Some(root) = thread else {
            return;
        };
        let used = || -> Result<(), CoreError> {
            let data_dir = platform.data_dir()?;
            let rows =
                registry::list_taken_back(&data_dir, account_id, room_id.as_str(), root.as_str())?;
            for row in rows {
                let had = self.taken_back.all().contains(&row.id);
                if had && (words || row.attachment.is_some()) {
                    registry::delete_outbox(&data_dir, &row.id)?;
                    self.taken_back.all().remove(&row.id);
                }
            }
            Ok(())
        };
        if let Err(error) = used() {
            // It would come back once more after a restart: said, and no more than that.
            tracing::warn!(account_id = %account_id, %error, "what was taken back in a thread could not be cleared");
        }
    }

    /// Open a view of a thread for view `view` of the room, and answer the new view's
    /// id; its first batch says what keeper calls the thread. `root_key` is the key of any message of the
    /// thread as `view` draws it — the one it begins with, an answer, whose first
    /// message may not be loaded, or one nobody answered yet — or the thread's own
    /// name, as a held answer carries it. No event id reaches the page for it.
    /// Opening it says nothing to the server: the room's own view marks the room
    /// read. Closed as the room's own is ([`Self::unsubscribe_timeline`]).
    ///
    /// Errors: an unparsable room id → [`SendError::RoomNotFound`]; a closed view →
    /// [`SendError::NoOpenTimeline`]; a key it does not show, or of a message not
    /// sent yet → [`SendError::TargetNotFound`].
    pub async fn subscribe_thread(
        &self,
        platform: &Arc<dyn Platform>,
        account_id: &str,
        room_id: &str,
        view: u64,
        root_key: &str,
        sink: TimelineSink,
    ) -> Result<u64, CoreError> {
        let room: OwnedRoomId = RoomId::parse(room_id).map_err(|_| SendError::RoomNotFound)?;
        let timeline = self.view_of(account_id, &room, view).await?;
        let root = match root_named(account_id, &room, root_key) {
            Some(root) => root,
            None => {
                let items = timeline.items().await;
                let item = items.iter().find(|item| item.unique_id().0 == root_key);
                let event = item.and_then(|item| item.as_event());
                let event = event.ok_or(SendError::TargetNotFound)?;
                let root = event.content().thread_root();
                root.or_else(|| event.event_id().map(ToOwned::to_owned))
                    .ok_or(SendError::TargetNotFound)?
            }
        };
        // What was taken back here before keeper last quit goes along with the first batch.
        let data_dir = platform.data_dir()?;
        let kept = registry::list_taken_back(&data_dir, account_id, room.as_str(), root.as_str())?;
        let mut given_back = Vec::new();
        for row in kept {
            if self.taken_back.has(&row.id) {
                given_back.push(self.given_back(row, None).await);
            }
        }
        let given_back = Mutex::new(given_back);
        let sink = Box::new(move |mut batch: TimelineBatch| {
            let mut kept = given_back.lock().unwrap_or_else(PoisonError::into_inner);
            batch.given_back = std::mem::take(&mut *kept);
            sink(batch)
        });
        self.open_view(platform, account_id, room, Shows::Thread(root), sink)
            .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What a page called a thread of an account that was taken down is nobody's
    /// name, and never another thread's; the other account keeps its own.
    #[test]
    fn a_taken_down_account_leaves_no_thread_behind() {
        let room = RoomId::parse("!r:h").expect("a room id");
        let gone = name_of("gone", "!r:h", "$one:h");
        let kept = name_of("kept", "!r:h", "$one:h");
        forget("gone");
        assert_eq!(root_named("gone", &room, &gone), None);
        let root = root_named("kept", &room, &kept).expect("still named");
        assert_eq!(root, "$one:h");
        {
            let named = NAMED.lock().expect("named");
            let of = |thread: &Thread| thread.0 == "gone";
            assert!(!named.all.iter().flatten().any(of) && !named.places.keys().any(of));
        }
        let later = name_of("kept", "!r:h", "$two:h");
        assert!(later != gone && later != kept);
    }
}
