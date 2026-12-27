//! Which conversation is before the person now: on the screen, in the window
//! that has the focus. The page inside keeper's window, or the same page in a
//! window of its own, or the window of a process of its own. keeper's notices
//! say nothing of that one (`crate::companion_notices`).
//!
//! It is **seen** once it stood there for [`LOOKS`] without a break, or once
//! the person pressed something in it: a window that comes up at one
//! conversation on its way to another shows the first to nobody.

use std::time::Duration;

use keeper_companion_api::{CompanionInsideState, CompanionInsideVm};
use tokio::sync::watch;
use tokio::time::Instant;
use url::Url;

use super::inside::conversation;

/// How long a conversation stands before the person until they saw it.
const LOOKS: Duration = Duration::from_secs(2);

/// One conversation, in the environment that holds it.
#[derive(Clone, PartialEq, Eq)]
pub struct Conversation {
    pub environment_id: String,
    pub thread_id: String,
}

impl Conversation {
    fn of((thread, environment): (Option<String>, Option<String>)) -> Option<Self> {
        Some(Self {
            environment_id: environment?,
            thread_id: thread?,
        })
    }
}

/// The conversation before the person.
#[derive(Clone, PartialEq, Eq)]
pub struct Front {
    pub at: Conversation,
    /// Whether they saw it, and not only passed it.
    pub seen: bool,
}

/// The window that has a process of its own, as far as it said.
#[derive(Clone, Default, PartialEq, Eq)]
pub(super) struct Own {
    pub(super) path: String,
    pub(super) focused: bool,
    /// Its page loaded, and did not end or hang since.
    pub(super) drawn: bool,
}

/// What it takes to know.
pub(super) struct Eyes {
    /// The page laid in keeper's own process.
    pub(super) laid: watch::Receiver<CompanionInsideVm>,
    /// Whether that page is on the screen in a window with the focus.
    pub(super) faced: watch::Receiver<bool>,
    /// Wakes when the person presses something in that page. Of a window with
    /// a process of its own nobody says it.
    pub(super) touched: watch::Receiver<()>,
    pub(super) own: watch::Receiver<Own>,
}

impl Eyes {
    fn see(&mut self) -> Option<Conversation> {
        let laid = self.laid.borrow_and_update().clone();
        let faced = *self.faced.borrow_and_update();
        let own = self.own.borrow_and_update().clone();
        if faced && laid.state == CompanionInsideState::Ready {
            return Conversation::of((laid.thread_id, laid.environment_id));
        }
        if !own.focused || !own.drawn {
            return None;
        }
        // Only the path was told: any origin does to read it.
        let mut at = Url::parse("http://localhost/").ok()?;
        at.set_path(&own.path);
        Conversation::of(conversation(&at))
    }

    /// Say it now and at each change, for as long as this process runs.
    pub(super) async fn follow(mut self, said: watch::Sender<Option<Front>>) {
        let mut front: Option<Front> = None;
        let looks = tokio::time::sleep(LOOKS);
        tokio::pin!(looks);
        loop {
            let now = self.see();
            if front.as_ref().map(|front| &front.at) != now.as_ref() {
                front = now.map(|at| Front { at, seen: false });
                looks.as_mut().reset(Instant::now() + LOOKS);
                // What was pressed until now was pressed elsewhere.
                self.touched.mark_unchanged();
            }
            said.send_if_modified(|was| {
                let news = *was != front;
                was.clone_from(&front);
                news
            });
            let passing = front.as_ref().is_some_and(|front| !front.seen);
            let (gone, seen) = tokio::select! {
                changed = self.laid.changed() => (changed.is_err(), false),
                changed = self.faced.changed() => (changed.is_err(), false),
                changed = self.own.changed() => (changed.is_err(), false),
                () = said.closed() => (true, false),
                () = &mut looks, if passing => (false, true),
                changed = self.touched.changed(), if passing => (changed.is_err(), true),
            };
            if gone {
                return;
            }
            if let Some(front) = front.as_mut().filter(|_| seen) {
                front.seen = true;
            }
        }
    }
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use super::*;

    struct Window {
        laid: watch::Sender<CompanionInsideVm>,
        faced: watch::Sender<bool>,
        touched: watch::Sender<()>,
        own: watch::Sender<Own>,
        seen: watch::Receiver<Option<Front>>,
        follows: tokio::task::JoinHandle<()>,
    }

    impl Window {
        fn new() -> Self {
            let (laid, for_laid) = watch::channel(CompanionInsideVm::default());
            let (faced, for_faced) = watch::channel(false);
            let (touched, for_touched) = watch::channel(());
            let (own, for_own) = watch::channel(Own::default());
            let (said, seen) = watch::channel(None);
            let eyes = Eyes {
                laid: for_laid,
                faced: for_faced,
                touched: for_touched,
                own: for_own,
            };
            let follows = tokio::spawn(eyes.follow(said));
            Self {
                laid,
                faced,
                touched,
                own,
                seen,
                follows,
            }
        }

        fn at(&self, thread: &str, state: CompanionInsideState) {
            self.laid.send_replace(CompanionInsideVm {
                state,
                thread_id: Some(thread.to_owned()),
                environment_id: Some("env-1".to_owned()),
                ..CompanionInsideVm::default()
            });
        }

        /// What is before the person `ms` later, and whether they saw it.
        async fn after(&self, ms: u64) -> Option<(String, bool)> {
            tokio::time::sleep(Duration::from_millis(ms)).await;
            let front = self.seen.borrow().clone();
            front.map(|front| (front.at.thread_id, front.seen))
        }
    }

    fn some(thread: &str, seen: bool) -> Option<(String, bool)> {
        Some((thread.to_owned(), seen))
    }

    /// Only what is on the screen in the window with the focus is before the
    /// person, wherever the page is.
    #[tokio::test(start_paused = true)]
    async fn one_conversation_is_before_the_person_at_most() {
        let window = Window::new();
        window.faced.send_replace(true);
        window.at("t1", CompanionInsideState::Starting);
        assert_eq!(window.after(5_000).await, None, "nothing is drawn yet");
        window.at("t1", CompanionInsideState::Ready);
        assert_eq!(window.after(2_100).await, some("t1", true));
        window.faced.send_replace(false);
        assert_eq!(window.after(10).await, None);

        let own = |focused, drawn| Own {
            path: "/env-1/t%32".to_owned(),
            focused,
            drawn,
        };
        window.own.send_replace(own(true, true));
        assert_eq!(window.after(2_100).await, some("t2", true));
        window.own.send_replace(own(true, false));
        assert_eq!(window.after(10).await, None, "its page ended");
        window.own.send_replace(own(false, true));
        assert_eq!(window.after(10).await, None);
        drop(window.seen);
        window
            .follows
            .await
            .expect("ends with the last who listens");
    }

    /// One that is passed on the way to another was seen by nobody; a break
    /// begins the time anew.
    #[tokio::test(start_paused = true)]
    async fn what_is_passed_is_not_seen() {
        let window = Window::new();
        window.at("t1", CompanionInsideState::Ready);
        window.faced.send_replace(true);
        assert_eq!(window.after(1_500).await, some("t1", false));
        window.at("t2", CompanionInsideState::Ready);
        assert_eq!(window.after(1_500).await, some("t2", false));
        window.faced.send_replace(false);
        assert_eq!(window.after(10).await, None);
        window.faced.send_replace(true);
        assert_eq!(window.after(1_900).await, some("t2", false));
        assert_eq!(window.after(200).await, some("t2", true));
    }

    /// A press in it says that they see it; one before it came says nothing.
    #[tokio::test(start_paused = true)]
    async fn a_press_in_it_is_a_look() {
        let window = Window::new();
        window.touched.send_replace(());
        window.at("t1", CompanionInsideState::Ready);
        window.faced.send_replace(true);
        assert_eq!(window.after(100).await, some("t1", false));
        window.touched.send_replace(());
        assert_eq!(window.after(1).await, some("t1", true));
    }
}
