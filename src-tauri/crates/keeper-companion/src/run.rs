//! The run between the switch going on and going off: the index, the linked
//! machines beside it, and history, each a task that ends when it is told to stop.

use std::future::Future;
use std::pin::pin;
use std::sync::Arc;
use std::time::Duration;

use keeper_companion_api::CompanionReason;
use tokio::sync::watch;
use tokio::task::JoinHandle;

use crate::{history, index, lock, neighbours, transcript, workflows, Companion};

/// How long a stop waits for the index and history to end by themselves
/// before it ends them: with the switch off every connection is closed within
/// a second.
pub const STOP_WITHIN: Duration = Duration::from_millis(800);

/// Told once, when the run stops.
#[derive(Clone)]
pub struct Stop(watch::Receiver<bool>);

impl Stop {
    /// Whether the run was told to stop.
    #[must_use]
    pub fn told(&self) -> bool {
        *self.0.borrow()
    }

    /// Resolves once the run is told to stop.
    pub async fn wait(&mut self) {
        // An error is the run itself gone.
        let _ = self.0.wait_for(|told| *told).await;
    }
}

/// The index and history, running.
#[must_use = "a run goes on until Companion::stop"]
pub struct Running {
    stop: watch::Sender<bool>,
    tasks: Vec<JoinHandle<()>>,
}

#[cfg(test)]
impl Running {
    /// One more task of the run.
    pub(crate) fn push(&mut self, task: JoinHandle<()>) {
        self.tasks.push(task);
    }
}

impl Companion {
    /// The start hook: run the index and history. Each hears every notice
    /// from the first one the other says.
    pub fn start(self: &Arc<Self>) -> Running {
        self.neighbours.unfence();
        let stop = watch::Sender::new(false);
        let (for_index, for_history) = (self.notices.subscribe(), self.notices.subscribe());
        let told = || Stop(stop.subscribe());
        let tasks = vec![
            tokio::spawn(index::run(Arc::clone(self), for_index, told())),
            tokio::spawn(history::run(Arc::clone(self), for_history, told())),
            tokio::spawn(index::linked::run(Arc::clone(self), told())),
        ];
        tracing::info!("companion: following the server on this device");
        Running { stop, tasks }
    }

    /// The stop hook: tell both to stop, end what has not after
    /// [`STOP_WITHIN`], and forget what was read of the server. What history
    /// remembers across restarts stays.
    pub async fn stop(&self, running: Running) {
        let Running { stop, tasks } = running;
        stop.send_replace(true);
        self.bump_switch_generation();
        let _hold = self.neighbours.hold_fence_and_clear(CompanionReason::Off);
        self.about_node.cancel_off();
        neighbours::stopped(self);
        let until = tokio::time::Instant::now() + STOP_WITHIN;
        for mut task in tasks {
            if tokio::time::timeout_at(until, &mut task).await.is_err() {
                tracing::warn!("companion: a task did not stop by itself and was ended");
                task.abort();
                let _ = task.await;
            }
        }
        index::stopped(self);
        history::stopped(self);
        transcript::stopped(self);
        workflows::stopped(self);
        neighbours::stopped(self);
        self.about_node.cancel_off();
        *lock(self.facts.as_ref()) = None;
        *lock(self.listing.as_ref()) = crate::Listing::default();
        self.health.forget();
        // A page waiting for a change is told that there is nothing here now.
        self.notices.moved();
        tracing::info!("companion: no longer following the server");
    }

    /// Start with the switch and stop with it, until `quit` resolves: the
    /// composition root runs it once for each [`Companion`]. With no server
    /// composed there is nothing to follow and it returns at once.
    pub async fn follow(self: Arc<Self>, quit: impl Future<Output = ()>) {
        if self.lent.server.is_none() {
            return;
        }
        let mut quit = pin!(quit);
        let mut running = None;
        loop {
            // Asked for before the switch is read: no write falls between.
            let changed = self.lent.switch.changed();
            running = match (self.switched_on(), running) {
                (true, None) => Some(self.start()),
                (false, Some(running)) => {
                    self.stop(running).await;
                    None
                }
                (_, same) => same,
            };
            tokio::select! {
                () = &mut quit => break,
                () = changed => {}
            }
        }
        if let Some(running) = running {
            self.stop(running).await;
        }
    }
}
