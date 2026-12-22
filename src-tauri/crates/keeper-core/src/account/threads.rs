//! A room's threads (D-52). A thread's view is a view like the room's own, made
//! by [`AccountManager::open_view`] with [`crate::timeline::Shows::Thread`]: its
//! acts name it, and an act made in no view never borrows it.
//!
//! Not built yet: the threads' story (Companion E05 S3) builds it here.

use std::sync::Arc;

use super::{AccountManager, TimelineSink};
use crate::error::CoreError;
use crate::platform::Platform;

impl AccountManager {
    /// Open a view of the thread that begins at the message view `view` draws
    /// under `root_key`, and answer the new view's id. The root is named by its
    /// key in a view: no event id reaches the page for it. Closed as the room's
    /// own is ([`Self::unsubscribe_timeline`]).
    pub async fn subscribe_thread(
        &self,
        _platform: &Arc<dyn Platform>,
        _account_id: &str,
        _room_id: &str,
        _view: u64,
        _root_key: &str,
        _sink: TimelineSink,
    ) -> Result<u64, CoreError> {
        Err(CoreError::NotBuilt(
            "Threads are not available in this version of keeper.",
        ))
    }
}
