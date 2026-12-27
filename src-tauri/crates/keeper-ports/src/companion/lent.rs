//! What the composition root lends the companion module and its provider:
//! the device switch, the redactor, a clock and keeper's secret store.

use super::BoxFuture;

/// The person's device switch `companion.enabled` (CO/AD-2).
pub trait Switch: Send + Sync {
    /// Whether it is on now, read at every call.
    fn on(&self) -> bool;
    /// Resolves after the next write that may have changed it. It counts
    /// writes from the moment it is **called**, not from its first poll: ask
    /// for it, then read [`Switch::on`], and no change falls between the two.
    fn changed(&self) -> BoxFuture<'static, ()>;
    /// Cheap, non-blocking monotonic generation bumped synchronously whenever
    /// the switch or its backing store changes. Never locks a database or
    /// performs blocking I/O.
    fn generation(&self) -> u64 {
        0
    }
}

/// A text with every secret taken out, and how many there were.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Redacted {
    pub text: String,
    pub count: u32,
}

/// The redactor (CO/AD-13): every text the module returns or writes passes
/// it first. The composition root lends keeper's own.
pub trait Redactor: Send + Sync {
    fn redact(&self, text: &str) -> Redacted;
}

/// The time.
pub trait Clock: Send + Sync {
    /// Milliseconds since the epoch.
    fn now_ms(&self) -> u64;
}

/// keeper's secret store did not answer; never carries a secret's bytes.
#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
#[error("keeper's secret store is not answering: {0}")]
pub struct SecretError(pub String);

/// keeper's secret store, by key: the provider keeps what it holds under
/// `companion/<environment id>` and nowhere else (CO/AD-5). It may wait on
/// the desktop's keyring: an async caller runs it off the runtime's workers.
pub trait Secrets: Send + Sync {
    fn get(&self, key: &str) -> Result<Option<String>, SecretError>;
    fn set(&self, key: &str, value: &str) -> Result<(), SecretError>;
    fn delete(&self, key: &str) -> Result<(), SecretError>;
}
