//! What the module's tests stand on, the index's and history's among them: the
//! module over a scripted server, on a device a test turns.
#![allow(clippy::expect_used)]

use std::future::Future;
use std::sync::Arc;
use std::time::Duration;

use keeper_ports::companion::{CompanionServer, Redacted, Redactor};
use keeper_testkit::companion::{
    FakeClock, FakeCompanionServer, FakeSwitch, FixedDrives, MemoryHistory, Script,
};

use crate::{Companion, Lent};

/// A redactor that marks what it was given, so a test sees a text pass it.
pub(crate) struct Marking;

impl Redactor for Marking {
    fn redact(&self, text: &str) -> Redacted {
        Redacted {
            text: format!("[{text}]"),
            count: 1,
        }
    }
}

/// A redactor that knows the secrets a test planted: each is replaced by a
/// marker and counted, and every other text passes unchanged.
pub(crate) struct Planted(pub Vec<String>);

impl Redactor for Planted {
    fn redact(&self, text: &str) -> Redacted {
        let mut out = text.to_owned();
        let mut count = 0;
        for secret in &self.0 {
            let n = out.matches(secret.as_str()).count();
            if n > 0 {
                out = out.replace(secret.as_str(), "[REDACTED secret-like]");
                count += u32::try_from(n).unwrap_or(u32::MAX);
            }
        }
        Redacted { text: out, count }
    }
}

/// The module over a scripted server and a device a test turns.
pub(crate) struct Bench {
    pub fake: FakeCompanionServer,
    pub switch: FakeSwitch,
    pub clock: FakeClock,
    pub history: Arc<MemoryHistory>,
    pub drives: Arc<FixedDrives>,
    pub redactor: Arc<dyn Redactor>,
    pub companion: Arc<Companion>,
}

impl Bench {
    /// Over `script`, the module lent what `server` makes of it.
    pub fn over(
        script: Script,
        server: impl FnOnce(&FakeCompanionServer) -> Option<Arc<dyn CompanionServer>>,
    ) -> Self {
        Self::lent(script, server, Arc::new(Marking))
    }

    /// Over `script`, with `redactor`.
    pub fn redacting(script: Script, redactor: Arc<dyn Redactor>) -> Self {
        Self::lent(script, |fake| Some(Arc::new(fake.clone())), redactor)
    }

    fn lent(
        script: Script,
        server: impl FnOnce(&FakeCompanionServer) -> Option<Arc<dyn CompanionServer>>,
        redactor: Arc<dyn Redactor>,
    ) -> Self {
        let fake = FakeCompanionServer::new(script);
        let switch = FakeSwitch::new(true);
        let clock = FakeClock::at(1_000);
        let history = Arc::new(MemoryHistory::default());
        let drives = Arc::new(FixedDrives::default());
        Self {
            companion: Companion::new(Lent {
                server: server(&fake),
                switch: Arc::new(switch.clone()),
                redactor: Arc::clone(&redactor),
                clock: Arc::new(clock.clone()),
                history: Arc::clone(&history) as Arc<_>,
                drives: Arc::clone(&drives) as Arc<_>,
            }),
            fake,
            switch,
            clock,
            history,
            drives,
            redactor,
        }
    }

    /// A second module over the same server, device, memory and drives: a
    /// restart of keeper.
    pub fn restarted(&self) -> Arc<Companion> {
        Companion::new(Lent {
            server: Some(Arc::new(self.fake.clone())),
            switch: Arc::new(self.switch.clone()),
            redactor: Arc::clone(&self.redactor),
            clock: Arc::new(self.clock.clone()),
            history: Arc::clone(&self.history) as Arc<_>,
            drives: Arc::clone(&self.drives) as Arc<_>,
        })
    }

    /// Switched on, over `script`.
    pub fn new(script: Script) -> Self {
        Self::over(script, |fake| Some(Arc::new(fake.clone())))
    }
}

/// Let every spawned task run until it waits.
pub(crate) async fn settle() {
    for _ in 0..50 {
        tokio::task::yield_now().await;
    }
}

/// [`settle`] under a paused clock, and what the tasks have read beside the
/// runtime's workers with it: [`Companion::until_off`] reads the switch there
/// before and after every question, so turns alone may pass before a list or a
/// catch-up is over. A paused clock moves on by itself only once no task can
/// run and nothing runs beside them, so the shortest sleep ends then; it never
/// does while a test holds such a read.
pub(crate) async fn at_rest() {
    settle().await;
    tokio::time::sleep(Duration::from_millis(1)).await;
}

/// `what`, which a test says comes at once.
pub(crate) async fn soon<T>(what: impl Future<Output = T>) -> T {
    tokio::time::timeout(Duration::from_secs(5), what)
        .await
        .expect("in time")
}
