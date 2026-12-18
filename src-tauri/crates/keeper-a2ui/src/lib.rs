//! The A2UI surfaces store (A2UI/AD-2 … AD-6, AD-9, AD-12): the one owner of
//! every surface's definition, `/state` and action log on a device (INV-4).
//!
//! - [`LoroCodec`] is the contract's `StateCodec`: one Loro document per
//!   surface, `/state` its root map, every blob headed by the codec line.
//! - [`LocalSqliteBackend`] is its `StateBackend`: `<data dir>/a2ui/a2ui.db`,
//!   opaque bytes, one peer id per database.
//! - The validator reads only the compiled `keeper:a2ui/v1` catalog and the
//!   `a2ui*` bounds (INV-1, A2UI/AD-6).
//! - [`Store`] validates a whole call, applies it to a fork of the surface's
//!   document, persists it, swaps the fork in and only then emits
//!   `A2uiBatchVm`s to `state_watch` subscribers (I1).
//!
//! The store is wired into no composition here: E02's `module.rs` binds the
//! operations (its mutators take the `Present` witness there), E03 streams
//! the batches to the webview, E04 adds the Syncular backend.

#![cfg_attr(
    not(test),
    allow(
        dead_code,
        reason = "the store's mutators are crate-private until E02's module.rs binds them"
    )
)]

mod clock;
mod codec;
mod error;
mod sqlite;
mod store;
mod validate;

#[cfg(test)]
mod tests;

pub use clock::{Clock, SystemClock};
pub use codec::LoroCodec;
pub use error::{A2uiError, Code};
pub use sqlite::LocalSqliteBackend;
pub use store::{Caller, Store};
