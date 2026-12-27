//! The hook and the shim on real files. A program tells its state once, so
//! every test here needs a process of its own: cargo-nextest gives it one,
//! plain `cargo test` does not.

mod astray;
mod closed;
mod never;
mod refused;
mod support;
mod unlocking;
