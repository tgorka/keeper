//! Thread-scoped deadline propagation for reads passing through [`crate::Door::source`].
//!
//! Bounded searches run synchronously over a [`keeper_ports::Replica`] that may
//! be wrapped in `Lesser`. Installing the caller's deadline on the current
//! thread lets `Lesser` stop before every internal snapshot query, local text
//! probe, and retry iteration rather than only at the outer `Replica` boundary.

use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Instant;

use keeper_ports::ReplicaError;

#[derive(Clone)]
struct Deadline {
    at: Instant,
    off: Arc<AtomicBool>,
}

impl Deadline {
    fn over(&self) -> bool {
        self.off.load(Ordering::Relaxed) || Instant::now() >= self.at
    }
}

thread_local! {
    static ACTIVE: RefCell<Vec<Deadline>> = const { RefCell::new(Vec::new()) };
}

struct Guard;

impl Drop for Guard {
    fn drop(&mut self) {
        ACTIVE.with(|stack| {
            stack.borrow_mut().pop();
        });
    }
}

/// Run `f` on the current thread while reads through [`crate::Door::source`]
/// check `(at, off)` before every internal replica query, local text probe,
/// and retry iteration.
///
/// Nested scopes accumulate on a thread-local stack and are always popped on
/// return or panic.
pub fn with_deadline<T>(at: Instant, off: Arc<AtomicBool>, f: impl FnOnce() -> T) -> T {
    ACTIVE.with(|stack| stack.borrow_mut().push(Deadline { at, off }));
    let _guard = Guard;
    f()
}

/// Whether any active deadline on this thread has expired or been cancelled.
#[must_use]
pub fn deadline_over() -> bool {
    is_over()
}

/// Whether any active deadline on this thread has expired or been cancelled.
pub(crate) fn is_over() -> bool {
    ACTIVE.with(|stack| {
        let stack = stack.borrow();
        !stack.is_empty() && stack.iter().any(Deadline::over)
    })
}

/// When the first of the active deadlines on this thread is over, where there is any.
pub(crate) fn ends() -> Option<Instant> {
    ACTIVE.with(|stack| stack.borrow().iter().map(|deadline| deadline.at).min())
}

/// Whether anything on this thread runs under a deadline, over or not: who
/// waits for somebody else under one looks at it again and again.
#[must_use]
pub fn under_deadline() -> bool {
    ACTIVE.with(|stack| !stack.borrow().is_empty())
}

/// The error returned when an active deadline expires inside `Lesser`.
pub(crate) fn too_long() -> ReplicaError {
    ReplicaError::Client("search_too_long".to_owned())
}

/// Fail with [`too_long`] if any active deadline on this thread is over.
pub(crate) fn check() -> Result<(), ReplicaError> {
    if is_over() {
        return Err(too_long());
    }
    Ok(())
}
