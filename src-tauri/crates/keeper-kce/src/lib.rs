//! Device-local replication, retrieval and evidence sessions.
#![cfg(any(target_os = "linux", target_os = "macos"))]
pub mod e5;
pub mod engine;
pub mod sync;
