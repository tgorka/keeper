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
//! Behind the `module` feature, [`A2uiModule`] binds the eight `a2ui.*`
//! operations to one store; its facade takes the `Present` witness for the
//! mutators (A2UI/AD-8). E03 streams the batches to the webview, E04 adds
//! the Syncular backend; the entry points only E04 calls carry their own
//! `allow(dead_code)`.

mod clock;
mod codec;
mod error;
#[cfg(feature = "module")]
mod module;
mod sqlite;
mod store;
mod validate;

#[cfg(test)]
mod tests;

pub use clock::{Clock, SystemClock};
pub use codec::LoroCodec;
pub use error::{A2uiError, Code};
#[cfg(feature = "module")]
pub use module::A2uiModule;
pub use sqlite::LocalSqliteBackend;
pub use store::{Caller, Store, Watch, WATCH_CAPACITY};
