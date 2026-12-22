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
    Bindings, BoxStream, CallContext, Caller, Contributions, Effect, ErrorCode, Handler, HandlerFn,
    Hosted, Kind, Manifest, Module, OpError, OperationSpec, Read, Reply, Witness,
};

use crate::Core;

/// How long a call waits for the inner core's first binding (the `Hq`'s
/// start: its replicas open, then its credential is read).
pub const BIND_WAIT: Duration = Duration::from_secs(30);

/// The reason a call answers while keeperd's first binding has not come.
pub const DOMAINS_OPENING: &str = "domains_opening";

/// `UNAVAILABLE` (`domains_opening`, retryable): keeperd's agents server is
/// still opening this device's domains (its replicas, or a keyring prompt),
/// so the call is not run on a list bound to none.
#[must_use]
pub fn domains_opening() -> OpError {
    OpError::new(
        ErrorCode::Unavailable,
        DOMAINS_OPENING,
        "keeper's background service is still opening this device's domains",
    )
    .retryable(true)
}

/// `keeperd`'s module `id`, run on `inner`'s live binding.
pub struct DaemonBound {
    id: &'static str,
    operations: &'static [OperationSpec],
    contributions: &'static Contributions,
    inner: Arc<Core>,
    /// How long a call waits for the first binding ([`BIND_WAIT`]).
    wait: Duration,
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
            wait: BIND_WAIT,
        }
    }

    /// The module waiting `wait` for the first binding (a test's).
    #[must_use]
    pub fn with_wait(mut self, wait: Duration) -> Self {
        self.wait = wait;
        self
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
fn forward<W: Witness>(inner: &Arc<Core>, id: &'static str, wait: Duration) -> HandlerFn<W> {
    let inner = Arc::clone(inner);
    Arc::new(move |context: CallContext<W>, input| {
        let inner = Arc::clone(&inner);
        let caller = relayed(context.caller());
        Box::pin(async move {
            if !inner.bound(wait).await {
                return Err(domains_opening());
            }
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
        let wait = self.wait;
        for spec in self.operations {
            let id = spec.id;
            let handler = if spec.kind == Kind::Stream {
                let inner = Arc::clone(&self.inner);
                Handler::Stream(Arc::new(move |context: CallContext<Read>, input| {
                    let caller = relayed(context.caller());
                    let inner = Arc::clone(&inner);
                    Box::pin(Deferred::Waiting(Box::pin(async move {
                        if !inner.bound(wait).await {
                            return keeper_runtime_api::stream_error(domains_opening());
                        }
                        inner.local().relayed_watch(caller, id, input)
                    }))) as BoxStream<'static, Reply>
                }))
            } else {
                match spec.effect {
                    Effect::Read => Handler::Read(forward(&self.inner, id, wait)),
                    Effect::Present => Handler::Present(forward(&self.inner, id, wait)),
                    Effect::Write => Handler::Write(forward(&self.inner, id, wait)),
                    Effect::Decide => Handler::Decide(forward(&self.inner, id, wait)),
                    Effect::Secret => Handler::Secret(forward(&self.inner, id, wait)),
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

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use std::future::poll_fn;
    use std::sync::Arc;
    use std::time::Duration;

    use keeper_runtime::Runtime;
    use keeper_runtime_api::{Contributions, ErrorCode, Module};
    use serde_json::json;

    use super::{DaemonBound, DOMAINS_OPENING};
    use crate::{Core, Start};

    /// A moved operation whose domains are still opening (no first binding
    /// within the wait) answers `UNAVAILABLE` `domains_opening`, retryable —
    /// a call and a stream alike — never an unknown operation.
    #[tokio::test]
    async fn an_unbound_operation_answers_domains_opening() {
        let inner = Arc::new(
            Core::start(Start {
                build: "test".into(),
                reserved_actions: Vec::new(),
                a2ui: None,
                state: None,
                companion: None,
            })
            .expect("starts"),
        );
        let graph = DaemonBound::new(
            "graph",
            keeper_graph_api::OPERATIONS,
            &Contributions::NONE,
            Arc::clone(&inner),
        )
        .with_wait(Duration::from_millis(20));
        let modules: Vec<Arc<dyn Module>> = vec![keeper_runtime::app_module(), Arc::new(graph)];
        let (_, local) =
            Runtime::build(crate::info("test".into(), Vec::new(), Vec::new()), modules)
                .expect("composes");
        let opening = local
            .call(
                "graph.status",
                json!({"target": {"server": "s", "domain": "d"}}),
            )
            .await
            .unwrap_err();
        assert_eq!(opening.code, ErrorCode::Unavailable);
        assert_eq!(opening.reason, DOMAINS_OPENING);
        assert!(opening.retryable);
        let watch = keeper_graph_api::OPERATIONS
            .iter()
            .find(|spec| spec.kind == keeper_runtime_api::Kind::Stream)
            .expect("the graph has a stream");
        let mut stream = local.watch(watch.id, json!({}));
        let ended = poll_fn(|cx| futures_core::Stream::poll_next(stream.as_mut(), cx))
            .await
            .expect("an item")
            .unwrap_err();
        assert_eq!(ended.reason, DOMAINS_OPENING);

        // Once bound, the same call runs on the inner core's list.
        inner.no_binding();
        let ran = local
            .call(
                "graph.status",
                json!({"target": {"server": "s", "domain": "d"}}),
            )
            .await
            .unwrap_err();
        assert_ne!(ran.reason, DOMAINS_OPENING);
    }
}
