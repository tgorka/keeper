//! The proxy of a shell-hosted module (KD/AD-5, story E02 S2;
//! E02-REQ-06, E02-REQ-07, E02-REQ-08): the module's id and its `-api`
//! crate's catalogue — so the proxy, the snapshot and the shell's own module
//! cannot drift — and the module's own contributions (the start check holds
//! the slots `app` fills to them), with one handler per operation that
//! forwards the call, with its caller verbatim, over the [`ShellLink`].
//!
//! It runs only after `keeperd`'s dispatcher has run every step of the wire
//! rule (`WireDispatcher`), so the shell executes and never decides (DR-6).
//! While no shell hosting it is attached it is [`Hosted::Shell`] with
//! `attached: false`, so a wire call answers `window_closed` before reach,
//! `app.capabilities` says why, and a local call answers the same.

use std::sync::Arc;

use keeper_runtime_api::{
    Bindings, CallContext, Contributions, Effect, Handler, HandlerFn, Hosted, Kind, Manifest,
    Module, OperationSpec, Read, Witness,
};

use crate::shell::ShellLink;

/// `keeperd`'s proxy of the module `id`, which keeper's window runs.
pub struct ShellHosted {
    id: &'static str,
    operations: &'static [OperationSpec],
    contributions: &'static Contributions,
    link: ShellLink,
}

impl ShellHosted {
    /// The proxy of `id`, with that module's catalogue and contributions.
    #[must_use]
    pub fn new(
        id: &'static str,
        operations: &'static [OperationSpec],
        contributions: &'static Contributions,
        link: ShellLink,
    ) -> Self {
        Self {
            id,
            operations,
            contributions,
            link,
        }
    }
}

/// A handler of class `W` that forwards the call as its caller made it.
fn forward<W: Witness>(link: &ShellLink, module: &'static str, id: &'static str) -> HandlerFn<W> {
    let link = link.clone();
    Arc::new(move |context: CallContext<W>, input| {
        let link = link.clone();
        let caller = context.caller().clone();
        Box::pin(async move { link.call(module, id, input, &caller).await })
    })
}

impl Module for ShellHosted {
    fn manifest(&self) -> Manifest {
        Manifest {
            id: self.id,
            requires: &[],
            operations: self.operations,
            contributions: self.contributions,
        }
    }

    fn bind(&self, bindings: &mut Bindings) {
        for spec in self.operations {
            let (module, id) = (self.id, spec.id);
            let handler = if spec.kind == Kind::Stream {
                let link = self.link.clone();
                Handler::Stream(Arc::new(move |context: CallContext<Read>, input| {
                    link.watch(module, id, input, context.caller())
                }))
            } else {
                match spec.effect {
                    Effect::Read => Handler::Read(forward(&self.link, module, id)),
                    Effect::Present => Handler::Present(forward(&self.link, module, id)),
                    Effect::Write => Handler::Write(forward(&self.link, module, id)),
                    Effect::Decide => Handler::Decide(forward(&self.link, module, id)),
                    Effect::Secret => Handler::Secret(forward(&self.link, module, id)),
                }
            };
            bindings.bind(id, handler);
        }
    }

    fn unavailable(&self, _id: &str) -> Option<String> {
        (!self.link.hosts(self.id)).then(|| "keeper's window is not open".to_owned())
    }

    fn hosted(&self) -> Hosted {
        Hosted::Shell {
            attached: self.link.hosts(self.id),
        }
    }
}
