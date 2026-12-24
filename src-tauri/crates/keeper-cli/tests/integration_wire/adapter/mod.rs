//! Story 123.8's test composition behind keeper-wire's own listener: the
//! app's adapter (sessions over a real `Hq`, notes over a stand-in vault)
//! on keeper's runtime, served on a state directory's socket. keeper-cli
//! links none of it; its tests reach it as a thin client would (SR-3).

#![allow(dead_code)]

#[path = "../../../../keeper-core-adapter/tests/integration/support/mod.rs"]
pub mod support;

use std::path::Path;
use std::sync::Arc;

use keeper_wire::{Hooks, Limits, Server};
use keeper_wire_api::DataLock;

use support::{compose, DirVaults, TestHost, World};

/// Serve the composition over `world` and `vaults` on `state`'s socket.
pub fn listen(state: &Path, world: &World, vaults: Arc<DirVaults>, host: Arc<TestHost>) -> Server {
    let lock = Arc::new(DataLock::acquire(state, "test composition").expect("lock"));
    let (_, dispatcher) = compose(world, vaults, host);
    Server::start(
        lock,
        Arc::new(dispatcher),
        Limits::default(),
        Hooks::default(),
    )
    .expect("serve")
}
