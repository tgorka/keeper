//! What keeper's core lends the messages module (D-52): its one state per
//! [`crate::Core`], and beside the wire's switch in `wire/state.db` the tables
//! it keeps drafts in. Composed where the socket is: `keeperd`, headless or
//! with its window, and the desktop app; never on a phone and never in
//! `keeper-cli serve`.
//!
//! [`MessagesHost`] is made once, when the core starts; every composition of the
//! module is over its one [`Messages`], so a new binding loses no draft and
//! nobody who waits for one.

use std::sync::Arc;

use keeper_messages::module::MessagesModule;
use keeper_messages::Messages;
use keeper_runtime_api::Module;

use crate::StateSlot;

/// The module's tables, made when the store opens: none until drafts are built.
pub(crate) const TABLES: &str = "";

/// The messages module's one state.
pub(crate) struct MessagesHost {
    messages: Arc<Messages>,
}

impl MessagesHost {
    /// The module over `state`'s store. A process with no store of its own
    /// (keeper's window attached to `keeperd`) keeps no draft: `keeperd` does.
    pub(crate) fn new(_state: Option<StateSlot>) -> Self {
        Self {
            messages: Messages::new(),
        }
    }

    /// The module for one composition.
    pub(crate) fn module(&self) -> Arc<dyn Module> {
        Arc::new(MessagesModule::new(Arc::clone(&self.messages)))
    }
}
