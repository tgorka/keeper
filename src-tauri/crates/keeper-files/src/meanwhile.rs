//! What a test does in the middle of what its thread does next: of an opening, once it found the
//! domain held and before it makes a directory, or of a sweep, before it takes the lock.

use std::cell::RefCell;

thread_local! {
    pub(crate) static NEXT: RefCell<Option<Box<dyn FnOnce()>>> = const { RefCell::new(None) };
}

pub(crate) fn happens() {
    if let Some(next) = NEXT.take() {
        next();
    }
}
