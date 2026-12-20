//! A module `keeperd` hosts over its own `Hq` (story E05 S1, KD/AD-5 as
//! amended by D-1): `graph`, `files`, `jobs`, `accounts`, `sessions`,
//! `agents`, `hq` and `link` are bound to this device's domains in an inner
//! core that rebinds whenever the `Hq`'s domains change
//! ([`crate::Core::follow_domains`]), and keeperd's fixed outer runtime lists
//! one [`DaemonBound`] per module: its `-api` crate's catalogue, one handler
//! per operation that runs the call on the inner core's live runtime with
//! the caller verbatim.
//!
//! It runs only after keeperd's `WireDispatcher` has run every step of the
//! wire rule (DR-6), so the inner runtime executes and never decides: a wire
//! caller reaches it as [`Relayed::Wire`] (no `decide` or `secret`
//! witness), the person as [`Relayed::Local`]. A call waits, bounded, for
//! the inner core's first binding, as the window's `core_*` commands do.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};
use std::time::Duration;

use keeper_runtime::Relayed;
use keeper_runtime_api::{
    Bindings, BoxStream, CallContext, Caller, Contributions, Effect, Handler, HandlerFn, Hosted,
    Kind, Manifest, Module, OperationSpec, Read, Reply, Witness,
};

use crate::Core;

/// How long a call waits for the inner core's first binding (the `Hq`'s
/// start: its replicas open, then its credential is read).
pub const BIND_WAIT: Duration = Duration::from_secs(30);

/// `keeperd`'s module `id`, run on `inner`'s live binding.
pub struct DaemonBound {
    id: &'static str,
    operations: &'static [OperationSpec],
    contributions: &'static Contributions,
    inner: Arc<Core>,
}

impl DaemonBound {
    /// The module `id`, with its catalogue and contributions, over `inner`.
    #[must_use]
    pub fn new(
        id: &'static str,
        operations: &'static [OperationSpec],
        contributions: &'static Contributions,
        inner: Arc<Core>,
    ) -> Self {
        Self {
            id,
            operations,
            contributions,
            inner,
        }
    }
}

/// The caller the outer dispatcher admitted, as the inner one runs it.
fn relayed(caller: &Caller) -> Relayed {
    match caller {
        Caller::Local(_) => Relayed::Local,
        Caller::Wire { door } => Relayed::Wire(*door),
    }
}

/// A handler of class `W` that runs the call on the inner core.
fn forward<W: Witness>(inner: &Arc<Core>, id: &'static str) -> HandlerFn<W> {
    let inner = Arc::clone(inner);
    Arc::new(move |context: CallContext<W>, input| {
        let inner = Arc::clone(&inner);
        let caller = relayed(context.caller());
        Box::pin(async move {
            let _ = inner.bound(BIND_WAIT).await;
            inner.local().relayed(caller, id, input).await
        })
    })
}

impl Module for DaemonBound {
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
            let id = spec.id;
            let handler = if spec.kind == Kind::Stream {
                let inner = Arc::clone(&self.inner);
                Handler::Stream(Arc::new(move |context: CallContext<Read>, input| {
                    let caller = relayed(context.caller());
                    let inner = Arc::clone(&inner);
                    Box::pin(Deferred::Waiting(Box::pin(async move {
                        let _ = inner.bound(BIND_WAIT).await;
                        inner.local().relayed_watch(caller, id, input)
                    }))) as BoxStream<'static, Reply>
                }))
            } else {
                match spec.effect {
                    Effect::Read => Handler::Read(forward(&self.inner, id)),
                    Effect::Present => Handler::Present(forward(&self.inner, id)),
                    Effect::Write => Handler::Write(forward(&self.inner, id)),
                    Effect::Decide => Handler::Decide(forward(&self.inner, id)),
                    Effect::Secret => Handler::Secret(forward(&self.inner, id)),
                }
            };
            bindings.bind(id, handler);
        }
    }

    fn unavailable(&self, _id: &str) -> Option<String> {
        None
    }

    fn hosted(&self) -> Hosted {
        Hosted::Here
    }
}

/// A stream opened once the inner core is bound: waiting, then followed.
enum Deferred {
    Waiting(Pin<Box<dyn Future<Output = BoxStream<'static, Reply>> + Send>>),
    Following(BoxStream<'static, Reply>),
}

impl futures_core::Stream for Deferred {
    type Item = Reply;

    fn poll_next(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Reply>> {
        let this = self.get_mut();
        loop {
            match this {
                Self::Waiting(opening) => match opening.as_mut().poll(cx) {
                    Poll::Ready(stream) => *this = Self::Following(stream),
                    Poll::Pending => return Poll::Pending,
                },
                Self::Following(stream) => return stream.as_mut().poll_next(cx),
            }
        }
    }
}
