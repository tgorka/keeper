//! The messages module (D-52): the drafts programs on this computer leave for
//! the person, kept on this device until the person sends, uses or discards
//! them. The contract, `keeper-messages-api`, says who reaches what.
//!
//! The module sends nothing and knows no room. [`Messages`] is its state: the
//! composition root makes one per data directory and hands it to every
//! composition, so whoever waits for a change outlives a new binding to this
//! device's domains.
//!
//! **Not built yet.** Every operation answers
//! [`MessagesReason::DraftsUnavailable`]; the draft's own story (Companion E05
//! S5) builds it in this crate and in `keeper-daemon/src/messages.rs`.

use std::sync::Arc;

use keeper_messages_api::MessagesReason;

pub mod module;

/// Why a call was not answered.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fault {
    /// One of the contract's reasons, with its sentence.
    Said(MessagesReason),
}

/// The module's state, one per data directory.
#[derive(Debug, Default)]
pub struct Messages {}

impl Messages {
    #[must_use]
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    /// What every operation answers until drafts are built.
    pub(crate) fn unbuilt<T>(&self) -> Result<T, Fault> {
        Err(Fault::Said(MessagesReason::DraftsUnavailable))
    }
}
