//! Which conversation is before the person now: on the screen, in the window
//! that has the focus. The page inside keeper's window, or the same page in a
//! window of its own, or the window of a process of its own. keeper's notices
//! say nothing of that one (`crate::companion_notices`).

use keeper_companion_api::{CompanionInsideState, CompanionInsideVm};
use tokio::sync::watch;
use url::Url;

use super::inside::conversation;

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

/// The window that has a process of its own, as far as it said.
#[derive(Clone, Default, PartialEq, Eq)]
pub(super) struct Own {
    pub(super) path: String,
    pub(super) focused: bool,
}

/// What it takes to know.
pub(super) struct Eyes {
    /// The page laid in keeper's own process.
    pub(super) laid: watch::Receiver<CompanionInsideVm>,
    /// Whether that page is on the screen in a window with the focus.
    pub(super) faced: watch::Receiver<bool>,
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
        if !own.focused {
            return None;
        }
        // Only the path was told: any origin does to read it.
        let mut at = Url::parse("http://localhost/").ok()?;
        at.set_path(&own.path);
        Conversation::of(conversation(&at))
    }

    /// Say it now and at each change, for as long as this process runs.
    pub(super) async fn follow(mut self, said: watch::Sender<Option<Conversation>>) {
        loop {
            let now = self.see();
            said.send_if_modified(|was| {
                let news = *was != now;
                *was = now;
                news
            });
            let gone = tokio::select! {
                changed = self.laid.changed() => changed.is_err(),
                changed = self.faced.changed() => changed.is_err(),
                changed = self.own.changed() => changed.is_err(),
                () = said.closed() => true,
            };
            if gone {
                return;
            }
        }
    }
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use super::*;

    /// Only what is on the screen in the window with the focus is before the
    /// person, wherever the page is.
    #[tokio::test]
    async fn one_conversation_is_before_the_person_at_most() {
        let (laid, for_laid) = watch::channel(CompanionInsideVm::default());
        let (faced, for_faced) = watch::channel(false);
        let (own, for_own) = watch::channel(Own::default());
        let (said, mut seen) = watch::channel(None);
        let eyes = Eyes {
            laid: for_laid,
            faced: for_faced,
            own: for_own,
        };
        let follows = tokio::spawn(eyes.follow(said));
        let at = |thread: &str| {
            Some(Conversation {
                environment_id: "env-1".to_owned(),
                thread_id: thread.to_owned(),
            })
        };
        let vm = |state| CompanionInsideVm {
            state,
            thread_id: Some("t1".to_owned()),
            environment_id: Some("env-1".to_owned()),
            ..CompanionInsideVm::default()
        };
        faced.send_replace(true);
        laid.send_replace(vm(CompanionInsideState::Starting));
        for _ in 0..20 {
            tokio::task::yield_now().await;
        }
        assert!(seen.borrow().is_none(), "nothing is drawn yet");
        laid.send_replace(vm(CompanionInsideState::Ready));
        seen.wait_for(|now| *now == at("t1")).await.expect("seen");
        faced.send_replace(false);
        seen.wait_for(Option::is_none).await.expect("away");

        let window = |focused| Own {
            path: "/env-1/t%32".to_owned(),
            focused,
        };
        own.send_replace(window(true));
        seen.wait_for(|now| *now == at("t2")).await.expect("seen");
        own.send_replace(window(false));
        seen.wait_for(Option::is_none).await.expect("away");
        drop(seen);
        follows.await.expect("ends with the last who listens");
    }
}
