//! A held send is in one hand at a time (D-53): the scheduler's, which sends it, or
//! Undo's, which gives it back. Both read the row first and act later, with waits in
//! between; each takes the row here before it acts and looks again whether it is
//! still there, so nothing the person took back goes out, and nothing that went out
//! is given back.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, PoisonError, Weak};

use tokio::sync::{Mutex as Row, OwnedMutexGuard};

#[derive(Default)]
struct Hands {
    rows: HashMap<String, Weak<Row<()>>>,
    /// Rows handed to the SDK's queue whose deletion failed: sent, though still there.
    sent: HashSet<String>,
}

/// Every account's, in this process: a row's id is unique.
static HANDS: LazyLock<Mutex<Hands>> = LazyLock::new(Mutex::default);

fn hands() -> MutexGuard<'static, Hands> {
    HANDS.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Take the held row `id`, once nobody else has it, until what this answers is dropped.
pub(super) async fn take(id: &str) -> OwnedMutexGuard<()> {
    let row = {
        let mut hands = hands();
        hands.rows.retain(|_, row| row.strong_count() > 0);
        let known = hands.rows.get(id).and_then(Weak::upgrade);
        known.unwrap_or_else(|| {
            let row = Arc::new(Row::new(()));
            hands.rows.insert(id.to_owned(), Arc::downgrade(&row));
            row
        })
    };
    row.lock_owned().await
}

/// The row `id` was sent and could not be deleted: it is not to be sent again, nor
/// given back.
pub(super) fn sent(id: &str) {
    hands().sent.insert(id.to_owned());
}

pub(super) fn was_sent(id: &str) -> bool {
    hands().sent.contains(id)
}

/// The row `id` is deleted, and its id used up.
pub(super) fn gone(id: &str) {
    hands().sent.remove(id);
}
