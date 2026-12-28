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
//! - [`SyncularBackend`] (E04) keeps `a2ui.db` the truth and replicates its
//!   surfaces into one domain's replica as schema 19's `a2ui_*` rows; the
//!   store validates and merges what arrives ([`Store::arrive`]).
//! - A live surface leaves as the text of a `*.panel.json` file and is drawn
//!   again from one, beside the others or in its own place (`store/saved.rs`),
//!   and the last state of one that goes is kept on the device for a while
//!   (`store/kept.rs`, D-125).
//! - Who drew a panel is kept as it was told, by T3's environment or by the
//!   agent, on this device alone (`origin.rs`, A2UI/AD-19).
//! - [`compose`] picks the backend from the device's settings, read by the
//!   composition root ([`SyncSettings`], [`SyncLink`]).
//!
//! Behind the `module` feature, [`A2uiModule`] binds the `a2ui.*`
//! operations to one store, given when it is built or opened later into a
//! slot ([`A2uiModule::opening`]); its facade takes the `Present` witness
//! for the mutators (A2UI/AD-8). E03 streams the batches to the webview.

mod clock;
mod codec;
mod compose;
mod error;
#[cfg(feature = "module")]
mod module;
mod origin;
mod sqlite;
mod store;
mod syncular;
mod validate;

#[cfg(test)]
mod tests;

pub use clock::{Clock, SystemClock};
pub use codec::LoroCodec;
pub use compose::{
    compose, compose_with_owner, Composed, PolicyInputs, SyncLink, SyncSettings, SyncTarget,
};
pub use error::{A2uiError, Code};
pub use keeper_a2ui_api::{OwnerProvider, OwnerSnapshot, TypedOwner};
#[cfg(feature = "module")]
pub use module::{
    A2uiModule, T3Environment, FAILED_REASON, NOT_OPEN_REASON, SAVED_STATES_ACTION,
    SAVE_STATE_ACTION,
};
pub use sqlite::LocalSqliteBackend;
pub use store::{Caller, Store, Watch, WATCH_CAPACITY};
pub use syncular::{PolicyFn, SyncPolicy, SyncularBackend};
