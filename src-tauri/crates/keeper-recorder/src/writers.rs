//! Whether anything can still write into the files of one recording.
//!
//! The recorder's pipelines and renames run on threads of their own, and neither ends
//! with the task that began it. A session's files are looked into, renamed, removed and
//! declared finished only where each of its writers is known to have ended: by its own
//! session ([`Writers::any`]), by what cut that session off, and by the next start of
//! keeper, whose process has none of them. A writer that could not be stopped is one that
//! never ends.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

/// Those of one session.
#[derive(Clone, Debug, Default)]
pub struct Writers(Arc<State>);

#[derive(Debug, Default)]
struct State {
    count: AtomicUsize,
    left: AtomicBool,
}

/// One of them, from before it can write until it no longer can. Dropped it has ended.
#[must_use]
#[derive(Debug)]
pub struct Writer(Arc<State>);

impl Writers {
    pub fn begins(&self) -> Writer {
        self.0.count.fetch_add(1, Ordering::SeqCst);
        Writer(Arc::clone(&self.0))
    }

    pub fn any(&self) -> bool {
        self.0.count.load(Ordering::SeqCst) > 0
    }

    /// The session is over and left files as they were. That stays so, also when their
    /// writer ends later: nobody has looked into them.
    pub fn leave(&self) {
        self.0.left.store(true, Ordering::SeqCst);
    }

    /// Whether the session's files are as its ledger has them: nothing writes, and
    /// nothing was left.
    pub fn are_through(&self) -> bool {
        !self.any() && !self.0.left.load(Ordering::SeqCst)
    }

    /// Settles once none is left. One that hangs is waited for as long as the caller does.
    pub async fn ended(&self) {
        while self.any() {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
}

impl Writer {
    /// It could not be stopped, or nobody knows: it counts for as long as this process
    /// lives.
    pub fn never_ended(self) {
        std::mem::forget(self);
    }
}

impl Drop for Writer {
    fn drop(&mut self) {
        self.0.count.fetch_sub(1, Ordering::SeqCst);
    }
}
