//! A room's threads (D-52). A thread's view is a view like the room's own, made
//! by [`AccountManager::open_view`] with [`crate::timeline::Shows::Thread`]: its
//! acts name it, and an act made in no view never borrows it.
//!
//! What is written in a thread's view goes to that thread, at once or after Undo
//! Send: the held row keeps the event at the thread's root, and the scheduler
//! sends it through a timeline of that thread. The SDK writes the thread into it.

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex, PoisonError};

use matrix_sdk::ruma::{OwnedEventId, OwnedRoomId, RoomId};

use super::{AccountManager, TimelineSink};
use crate::error::{CoreError, SendError};
use crate::platform::Platform;
use crate::timeline::Shows;
use crate::vm::ThreadViewVm;

/// A thread, by its account, its room and the event at its root.
type Thread = (String, String, String);

/// The threads the page was told of since keeper started, each called by its
/// place in `all`. The page must know that a message, a held answer and an open
/// thread are one thread, and event ids do not cross to it (NFR-9).
#[derive(Default)]
struct Named {
    all: Vec<Thread>,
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
        named.all.push(thread);
    }
    format!("{NAME}{at}")
}

/// The root of the thread of this room that [`name_of`] called `name`.
fn root_named(account_id: &str, room_id: &RoomId, name: &str) -> Option<OwnedEventId> {
    let at: usize = name.strip_prefix(NAME)?.parse().ok()?;
    let named = NAMED.lock().unwrap_or_else(PoisonError::into_inner);
    let (account, room, root) = named.all.get(at)?;
    if account != account_id || room != room_id.as_str() {
        return None;
    }
    OwnedEventId::try_from(root.as_str()).ok()
}

impl AccountManager {
    /// Open a view of a thread for view `view` of the room, and answer it with
    /// what keeper calls the thread. `root_key` is the key of any message of the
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
    ) -> Result<ThreadViewVm, CoreError> {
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
        let thread = name_of(account_id, room.as_str(), root.as_str());
        let view = self
            .open_view(platform, account_id, room, Shows::Thread(root), sink)
            .await?;
        Ok(ThreadViewVm { view, thread })
    }
}
