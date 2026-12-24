//! A child a test spawns (a `keeper-cli serve`, a follower, the app's
//! runtime, a lock holder), killed and reaped when dropped, so a panicking
//! test leaves no listener behind, nor the build lock a child may have
//! inherited (story 123.5, 123.7). Wrap the child before anything can panic.

#![allow(dead_code)]

use std::ops::{Deref, DerefMut};
use std::process::Child;

pub struct Reaped(pub Child);

impl Drop for Reaped {
    fn drop(&mut self) {
        // A child already waited for is neither signalled nor waited again.
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

impl Deref for Reaped {
    type Target = Child;
    fn deref(&self) -> &Child {
        &self.0
    }
}

impl DerefMut for Reaped {
    fn deref_mut(&mut self) -> &mut Child {
        &mut self.0
    }
}
