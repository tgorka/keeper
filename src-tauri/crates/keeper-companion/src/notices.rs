//! How the index, history and the pages waiting hear of each other, and
//! nothing else between them.
//!
//! What must never be missed is a state, not a notice: [`Connection`], said by
//! `connect` and heard by the index, whose newest value a listener reads
//! however late it looks. A notice may be missed by a listener far behind,
//! which is then told to look at everything again.
//!
//! | Notice | Said by | Heard by |
//! |---|---|---|
//! | `Listed`, `ProjectChanged`, `RunEnded`, `Settled`, `Archived` | the index | history |
//! | `Saved` | history | the index: that row's link changed |
//! | `HistoryChanged` | history | whoever shows its state |
//! | `DrivesChanged` | the composition root | history: what could not be written may be now |
//!
//! The revision is the index's: [`Notices::moved`] raises it, and
//! `companion.next` waits on it. [`Notices::found_well`] is the status's:
//! whoever asked how the companion stands found it well, and an index that
//! waits for that looks again at once.

use keeper_ports::companion::{FinishedRun, ThreadRecord};
use tokio::sync::{broadcast, watch};

/// How many notices a slow listener may be behind before it is told to look
/// at everything again.
const BEHIND: usize = 256;

/// What the person last did with keeper's credential in this process.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Connection {
    /// Nothing: whether keeper holds one is the server's to say (`check`).
    #[default]
    Unsaid,
    /// They connected: the server can be followed.
    Connected,
    /// They disconnected: keeper holds none, so stop following.
    Disconnected,
}

/// Something that happened.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Notice {
    /// The server's whole list was taken, at a start or after a gap: a run
    /// may have ended meanwhile that no other notice names.
    Listed,
    /// A project changed: it may be called something else now.
    ProjectChanged,
    /// A run of this conversation ended.
    RunEnded {
        thread: Box<ThreadRecord>,
        run: FinishedRun,
    },
    /// The conversation was settled.
    Settled(Box<ThreadRecord>),
    /// The conversation was archived.
    Archived(Box<ThreadRecord>),
    /// The conversation's file was written: [`crate::Companion::saved`].
    Saved { thread_id: String },
    /// What is kept, or what stops it, changed.
    HistoryChanged,
    /// The drives this device holds changed, or were read for the first time.
    DrivesChanged,
}

/// Where notices are said and heard. It lives as long as the module's state.
pub struct Notices {
    said: broadcast::Sender<Notice>,
    connection: watch::Sender<Connection>,
    well: watch::Sender<()>,
    revision: watch::Sender<u64>,
    drives_revision: watch::Sender<u64>,
    /// What a test looks at whenever the revision was raised, before anything
    /// else runs.
    #[cfg(test)]
    looks: std::sync::Mutex<Option<Box<dyn Fn() + Send>>>,
}

impl Default for Notices {
    fn default() -> Self {
        Self {
            said: broadcast::Sender::new(BEHIND),
            connection: watch::Sender::default(),
            well: watch::Sender::new(()),
            revision: watch::Sender::new(0),
            drives_revision: watch::Sender::new(0),
            #[cfg(test)]
            looks: std::sync::Mutex::default(),
        }
    }
}

impl Notices {
    /// Say `notice` to whoever listens now.
    pub fn say(&self, notice: Notice) {
        // An error is nobody listening.
        let _ = self.said.send(notice);
    }

    /// Hear every notice said from now on.
    #[must_use]
    pub fn subscribe(&self) -> Subscriber {
        Subscriber(self.said.subscribe())
    }

    /// The person connected or disconnected. Said again it is news again: a
    /// second connect follows a credential that was taken back in between.
    pub fn connection_is(&self, connection: Connection) {
        self.connection.send_replace(connection);
    }

    /// The connection from now on: its value now, and a wake for each change,
    /// of which only the newest is seen.
    #[must_use]
    pub fn connection(&self) -> watch::Receiver<Connection> {
        self.connection.subscribe()
    }

    /// The server was found and keeper's credential holds, now.
    pub(crate) fn found_well(&self) {
        self.well.send_replace(());
    }

    /// Wakes each time the companion is found well from now on.
    pub(crate) fn well(&self) -> watch::Receiver<()> {
        self.well.subscribe()
    }

    /// The index changed: raise its revision, which wakes every
    /// [`Notices::passes`], and answer it.
    pub fn moved(&self) -> u64 {
        let mut now = 0;
        self.revision.send_modify(|revision| {
            *revision += 1;
            now = *revision;
        });
        #[cfg(test)]
        if let Some(look) = crate::lock(&self.looks).as_ref() {
            look();
        }
        now
    }

    /// Have `look` called whenever the revision was raised.
    #[cfg(test)]
    pub(crate) fn look_when_moved(&self, look: impl Fn() + Send + 'static) {
        *crate::lock(&self.looks) = Some(Box::new(look));
    }

    /// The index's revision.
    #[must_use]
    pub fn revision(&self) -> u64 {
        *self.revision.borrow()
    }

    /// The drives/visibility revision last announced by [`Notices::drives_moved`].
    #[must_use]
    pub fn drives_revision(&self) -> u64 {
        *self.drives_revision.borrow()
    }

    /// Subscribe to changes of [`Notices::drives_revision`].
    #[must_use]
    pub(crate) fn subscribe_drives_revision(&self) -> watch::Receiver<u64> {
        self.drives_revision.subscribe()
    }

    /// Drive bindings, held domains, or file visibility changed: raise the
    /// distinct drives revision FIRST, then raise the page revision so every
    /// long-polling `companion.next` waiter wakes with the new drives revision.
    pub fn drives_moved(&self) -> u64 {
        let mut next = 0;
        self.drives_revision.send_modify(|revision| {
            *revision = revision.saturating_add(1);
            next = *revision;
        });
        let _ = self.moved();
        next
    }

    /// Wait until the revision passes `seen`, and answer it: at once when it
    /// already has, or when `seen` is from before this process.
    pub async fn passes(&self, seen: u64) -> u64 {
        let mut revision = self.revision.subscribe();
        // The sender lives as long as `self`.
        let passed = revision.wait_for(|now| *now != seen).await.map(|now| *now);
        passed.unwrap_or_else(|_| self.revision())
    }
}

/// One listener's place in what was said.
pub struct Subscriber(broadcast::Receiver<Notice>);

impl Subscriber {
    /// The next notice. A listener that fell too far behind is told
    /// [`Notice::Listed`]: look at everything again (the index, which says
    /// that notice itself, hears it only so, and reads each row's link anew).
    pub async fn next(&mut self) -> Notice {
        match self.0.recv().await {
            Ok(notice) => notice,
            Err(broadcast::error::RecvError::Lagged(_)) => Notice::Listed,
            // The module's state is gone, and the run with it.
            Err(broadcast::error::RecvError::Closed) => std::future::pending().await,
        }
    }
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use std::sync::Arc;

    use super::Notices;

    #[tokio::test]
    async fn drives_moved_advances_drives_revision_before_waking_page_waiters() {
        let notices = Arc::new(Notices::default());
        assert_eq!(notices.revision(), 0);
        assert_eq!(notices.drives_revision(), 0);

        assert_eq!(notices.moved(), 1);
        assert_eq!(notices.revision(), 1);
        assert_eq!(notices.drives_revision(), 0);

        let waiting = Arc::clone(&notices);
        let waiter = tokio::spawn(async move {
            let revision = waiting.passes(1).await;
            (revision, waiting.drives_revision())
        });
        tokio::task::yield_now().await;
        assert_eq!(
            notices.revision.receiver_count(),
            1,
            "page waiter must subscribe before drives_moved"
        );
        assert!(
            !waiter.is_finished(),
            "page waiter must remain parked before drives_moved"
        );

        assert_eq!(notices.drives_moved(), 1);
        let (woke_revision, observed_drives_revision) = waiter.await.expect("waiter join");
        assert_eq!(woke_revision, 2);
        assert_eq!(observed_drives_revision, 1);
        assert_eq!(notices.revision(), 2);
        assert_eq!(notices.drives_revision(), 1);
    }
}
