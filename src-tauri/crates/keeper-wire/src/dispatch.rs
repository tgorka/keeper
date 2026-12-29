//! What the server dispatches through: the dispatcher's steps (MA/AD-5) as
//! the envelope sees them. keeper-runtime's [`WireDispatcher`] is the one a
//! binary hands over; tests hand fixture operations.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use keeper_runtime::WireDispatcher;
use keeper_runtime_api::{Door, Hosted, Kind, OpError, Private, Reply};
use keeper_wire_api::{Detail, OperationEntry, OperationPage};
use serde_json::Value;

/// A boxed future.
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;
/// A stream's items.
pub type Stream = Pin<Box<dyn futures_core::Stream<Item = Reply> + Send + 'static>>;

/// What answers the launcher frame (KD/AD-17), on `keeperd`'s listener and on
/// that of the app with a window of its own: it focuses keeper's window or
/// starts one, and reaches no operation.
pub trait Launcher: Send + Sync + 'static {
    /// `app_version` of the launcher's `hello`.
    fn app_version(&self) -> String;
    /// Whether there is a window to bring forward now: how often that happens
    /// is the listener's to bound. Without one the frame starts a window, which
    /// the launcher bounds itself.
    fn has_window(&self) -> bool {
        true
    }
    /// The wire's switch as its setting says it at this moment, which the
    /// listener's mode follows a little later: `None` while it is off, else a
    /// number that is another once it was off in between. A launcher that has
    /// no such setting has one that never moves.
    fn switch(&self) -> Option<u64> {
        Some(0)
    }
    /// `open_window`, with the `keeper://` link the launcher was given.
    fn open_window(&self, link: Option<String>) -> BoxFuture<'static, Reply>;
}

/// The dispatcher a wire caller reaches.
pub trait Dispatch: Send + Sync + 'static {
    /// Optional per-peer state, allocated only after the local peer check.
    fn connection(&self) -> Option<std::sync::Arc<dyn Dispatch>> {
        None
    }
    /// `app_version` of the server's `hello` and of `describe`.
    fn app_version(&self) -> String;
    /// The catalogue digest of the server's `hello` and of `describe`.
    fn catalogue_digest(&self) -> String;
    /// The kind of `operation` when this caller may reach it; `None` is
    /// `NOT_FOUND`, the same answer as an id that does not exist.
    fn kind(&self, door: Door, operation: &str) -> Option<Kind>;
    /// A query or a command. Called only for an operation [`Self::kind`]
    /// admitted, and for a command only once the start was decided;
    /// `call_id` is a command's idempotency key (MA/AD-3).
    fn call(
        &self,
        door: Door,
        call_id: &str,
        operation: &str,
        input: Value,
    ) -> BoxFuture<'static, Reply>;
    /// [`Self::call`] over a connection whose client was started in the T3
    /// conversation `t3_thread`, by its own word (A2UI/AD-19): told on to a
    /// `present` handler, and decided by nowhere. A dispatcher that has nothing
    /// to tell it runs the call without; one that wraps another hands it on.
    fn call_from(
        &self,
        door: Door,
        _t3_thread: Option<Arc<str>>,
        call_id: &str,
        operation: &str,
        input: Value,
    ) -> BoxFuture<'static, Reply> {
        self.call(door, call_id, operation, input)
    }
    /// A stream.
    fn watch(&self, door: Door, operation: &str, input: Value) -> Stream;
    /// What this caller can see through `door`, sorted by id.
    fn describe(&self, door: Door, detail: Detail) -> Vec<OperationEntry>;
    /// Whether `door` answers now (KD/AD-6): asked before `describe`,
    /// [`Self::kind`] and any call or stream, so a shut door answers its
    /// refusal before an id is looked up. Every door is open unless the
    /// dispatcher says otherwise.
    fn door_open(&self, _door: Door) -> Result<(), OpError> {
        Ok(())
    }
    /// Whether `door` reaches `operation`, an id [`Self::kind`] knows
    /// (KD/AD-6): asked before the frame's kind is checked against the
    /// operation's, so a refused operation answers its refusal whatever
    /// frame asked for it. Every door reaches everything unless the
    /// dispatcher says otherwise.
    fn door_reach(&self, _door: Door, _operation: &str) -> Result<(), OpError> {
        Ok(())
    }
}

impl Dispatch for WireDispatcher {
    fn app_version(&self) -> String {
        self.info().version.clone()
    }

    fn catalogue_digest(&self) -> String {
        self.info().snapshot_digest.clone()
    }

    fn kind(&self, _door: Door, operation: &str) -> Option<Kind> {
        self.reachable(operation).map(|spec| spec.kind)
    }

    fn call(
        &self,
        door: Door,
        call_id: &str,
        operation: &str,
        input: Value,
    ) -> BoxFuture<'static, Reply> {
        let dispatcher = self.clone();
        let operation = operation.to_owned();
        let call_id = call_id.to_owned();
        Box::pin(async move { dispatcher.call(door, &call_id, &operation, input).await })
    }

    fn call_from(
        &self,
        door: Door,
        t3_thread: Option<Arc<str>>,
        call_id: &str,
        operation: &str,
        input: Value,
    ) -> BoxFuture<'static, Reply> {
        Dispatch::call(&self.from_t3(t3_thread), door, call_id, operation, input)
    }

    fn watch(&self, door: Door, operation: &str, input: Value) -> Stream {
        WireDispatcher::watch(self, door, operation, input)
    }

    fn door_open(&self, door: Door) -> Result<(), OpError> {
        WireDispatcher::door_open(self, door)
    }

    fn door_reach(&self, door: Door, operation: &str) -> Result<(), OpError> {
        WireDispatcher::door_reach(door, operation)
    }

    fn describe(&self, door: Door, detail: Detail) -> Vec<OperationEntry> {
        let schema = |f: fn() -> keeper_runtime_api::Schema| {
            (detail == Detail::Full).then(|| f().to_value())
        };
        self.reachable_operations()
            .into_iter()
            .filter(|spec| WireDispatcher::door_reaches(door, spec.id))
            .map(|spec| OperationEntry {
                id: spec.id.to_owned(),
                kind: spec.kind.as_str().to_owned(),
                effect: spec.effect.as_str().to_owned(),
                summary: spec.summary.to_owned(),
                input_schema: schema(spec.input),
                output_schema: schema(spec.output),
                write_as: self.write_as(door, spec).map(str::to_owned),
                page: spec.page.map(|page| OperationPage {
                    cursor: page.cursor.to_owned(),
                    limit: page.limit.to_owned(),
                    next: page.next.to_owned(),
                }),
                hosted: match self.hosted(spec.id) {
                    Hosted::Here => None,
                    Hosted::Shell { .. } => Some("shell".to_owned()),
                },
            })
            .collect()
    }
}

/// The optional session has no access to the wire transport or device credentials.
/// Its owner supplies a fresh closure for every admitted connection.
pub type ContextCall = Box<dyn FnMut(&str, Value) -> Result<Value, NoContext> + Send>;

/// Why the context session gives no answer. It says nothing else of it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NoContext {
    /// This device does not hold yet all that the server has told it of the drive,
    /// or the snapshot is older than what is private by now.
    StillFetching,
    Unavailable,
}

impl From<NoContext> for OpError {
    fn from(why: NoContext) -> Self {
        let code = keeper_runtime_api::ErrorCode::Unavailable;
        match why {
            NoContext::StillFetching => {
                let reason = keeper_runtime::reason::STILL_FETCHING;
                OpError::new(code, reason, reason)
            }
            NoContext::Unavailable => {
                OpError::new(code, "context_unavailable", "Context unavailable")
            }
        }
    }
}
type Factory = std::sync::Arc<dyn Fn() -> ContextCall + Send + Sync>;
struct ContextDispatch {
    base: std::sync::Arc<dyn Dispatch>,
    factory: Factory,
    peer: Option<std::sync::Arc<std::sync::Mutex<ContextCall>>>,
}

pub fn with_context(
    base: std::sync::Arc<dyn Dispatch>,
    factory: impl Fn() -> ContextCall + Send + Sync + 'static,
) -> std::sync::Arc<dyn Dispatch> {
    std::sync::Arc::new(ContextDispatch {
        base,
        factory: std::sync::Arc::new(factory),
        peer: None,
    })
}

/// An operation of the context session, which passes no [`WireDispatcher`]: it is
/// answered from a snapshot of its own.
#[derive(Clone, Copy, Debug)]
pub struct ContextOperation {
    pub door: Door,
    pub id: &'static str,
    pub kind: Kind,
    /// What it does about what is marked private. The snapshot has none of it
    /// (`keeper-kce`), and a memory that cites a file it does not have is not told.
    pub private: Private,
}

/// Every operation of the context session.
pub const CONTEXT_OPERATIONS: [ContextOperation; 6] = [
    ContextOperation {
        door: Door::Mcp,
        id: "kce.read",
        kind: Kind::Query,
        private: Private::LeavesOut,
    },
    ContextOperation {
        door: Door::Mcp,
        id: "kce.tools",
        kind: Kind::Query,
        private: Private::CarriesNone,
    },
    // A memory cites the snapshot alone, and is the person's to approve.
    ContextOperation {
        door: Door::Mcp,
        id: "kce.propose",
        kind: Kind::Command,
        private: Private::Proposes,
    },
    ContextOperation {
        door: Door::Cli,
        id: "kce.pending",
        kind: Kind::Query,
        private: Private::LeavesOut,
    },
    ContextOperation {
        door: Door::Cli,
        id: "kce.inspect",
        kind: Kind::Query,
        private: Private::LeavesOut,
    },
    // By the reviewer's own grant alone.
    ContextOperation {
        door: Door::Cli,
        id: "kce.decide",
        kind: Kind::Command,
        private: Private::CarriesNone,
    },
];

fn context_op(door: Door, operation: &str) -> Option<&'static ContextOperation> {
    CONTEXT_OPERATIONS
        .iter()
        .find(|one| one.door == door && one.id == operation)
}

fn context_kind(door: Door, operation: &str) -> Option<Kind> {
    context_op(door, operation).map(|one| one.kind)
}

fn check_context_private(op: &ContextOperation) -> Result<(), OpError> {
    if op.private == Private::Undeclared {
        return Err(OpError::new(
            keeper_runtime_api::ErrorCode::Refused,
            "private",
            keeper_wire_api::sentence(keeper_wire_api::Code::Refused, "private"),
        ));
    }
    Ok(())
}

impl Dispatch for ContextDispatch {
    fn connection(&self) -> Option<std::sync::Arc<dyn Dispatch>> {
        Some(std::sync::Arc::new(Self {
            base: self.base.clone(),
            factory: self.factory.clone(),
            peer: Some(std::sync::Arc::new(std::sync::Mutex::new((self.factory)()))),
        }))
    }
    fn app_version(&self) -> String {
        self.base.app_version()
    }
    fn catalogue_digest(&self) -> String {
        self.base.catalogue_digest()
    }
    fn kind(&self, door: Door, operation: &str) -> Option<Kind> {
        context_kind(door, operation).or_else(|| self.base.kind(door, operation))
    }
    fn door_open(&self, door: Door) -> Result<(), OpError> {
        self.base.door_open(door)
    }
    fn door_reach(&self, door: Door, op: &str) -> Result<(), OpError> {
        if let Some(spec) = context_op(door, op) {
            check_context_private(spec)?;
            self.base.door_open(door)
        } else {
            self.base.door_reach(door, op)
        }
    }
    fn watch(&self, door: Door, operation: &str, input: Value) -> Stream {
        self.base.watch(door, operation, input)
    }
    fn describe(&self, door: Door, detail: Detail) -> Vec<OperationEntry> {
        self.base.describe(door, detail)
    }
    fn call_from(
        &self,
        door: Door,
        t3_thread: Option<Arc<str>>,
        id: &str,
        operation: &str,
        input: Value,
    ) -> BoxFuture<'static, Reply> {
        if context_op(door, operation).is_some() {
            return self.call(door, id, operation, input);
        }
        self.base.call_from(door, t3_thread, id, operation, input)
    }
    fn call(
        &self,
        door: Door,
        id: &str,
        operation: &str,
        input: Value,
    ) -> BoxFuture<'static, Reply> {
        let Some(spec) = context_op(door, operation) else {
            return self.base.call(door, id, operation, input);
        };
        if let Err(error) = check_context_private(spec) {
            return Box::pin(async move { Err(error) });
        }
        let peer = self.peer.clone();
        let op = operation.to_owned();
        Box::pin(async move {
            tokio::task::spawn_blocking(move || {
                let session = peer.ok_or(NoContext::Unavailable)?;
                let mut call = session.lock().map_err(|_| NoContext::Unavailable)?;
                call(&op, input)
            })
            .await
            .unwrap_or(Err(NoContext::Unavailable))
            .map_err(OpError::from)
        })
    }
}

#[cfg(test)]
mod context_tests {
    use super::*;

    #[test]
    fn context_doors_are_disjoint() {
        for name in ["kce.pending", "kce.inspect", "kce.decide"] {
            assert!(context_kind(Door::Cli, name).is_some());
            assert!(context_kind(Door::Mcp, name).is_none());
            assert!(context_kind(Door::Web, name).is_none());
        }
        for name in ["kce.read", "kce.tools", "kce.propose"] {
            assert!(context_kind(Door::Mcp, name).is_some());
            assert!(context_kind(Door::Cli, name).is_none());
            assert!(context_kind(Door::Web, name).is_none());
        }
    }

    /// A listener's dispatcher that records what each call was told.
    #[derive(Default)]
    struct Told(std::sync::Mutex<Vec<Option<String>>>);

    impl Dispatch for Told {
        fn app_version(&self) -> String {
            String::new()
        }
        fn catalogue_digest(&self) -> String {
            String::new()
        }
        fn kind(&self, _: Door, _: &str) -> Option<Kind> {
            None
        }
        fn call(&self, door: Door, id: &str, op: &str, input: Value) -> BoxFuture<'static, Reply> {
            self.call_from(door, None, id, op, input)
        }
        fn call_from(
            &self,
            _: Door,
            t3_thread: Option<Arc<str>>,
            _: &str,
            _: &str,
            _: Value,
        ) -> BoxFuture<'static, Reply> {
            let told = t3_thread.as_deref().map(str::to_owned);
            self.0.lock().expect("a lock").push(told);
            Box::pin(std::future::ready(Ok(Value::Null)))
        }
        fn watch(&self, _: Door, _: &str, _: Value) -> Stream {
            unreachable!("nothing is followed")
        }
        fn describe(&self, _: Door, _: Detail) -> Vec<OperationEntry> {
            Vec::new()
        }
    }

    /// `keeperd`'s listener wraps its dispatcher in the context session's: the
    /// conversation of a connection comes through it (A2UI/AD-19).
    #[tokio::test]
    async fn the_context_session_hands_a_conversation_on() {
        let base = Arc::new(Told::default());
        let wrapped = with_context(base.clone(), || {
            Box::new(|_, _| Err(NoContext::Unavailable))
        });
        let connection = wrapped.connection().expect("a session of its own");
        for one in [Some("thread-1"), None] {
            let told = one.map(Arc::from);
            let sent =
                connection.call_from(Door::Mcp, told, "", "a2ui.surface_upsert", Value::Null);
            sent.await.expect("answered");
        }
        let heard = base.0.lock().expect("a lock").clone();
        assert_eq!(heard, [Some("thread-1".to_owned()), None]);
    }

    #[test]
    fn undeclared_context_operation_is_refused_at_runtime() {
        let op = ContextOperation {
            door: Door::Mcp,
            id: "kce.undeclared",
            kind: Kind::Query,
            private: Private::Undeclared,
        };
        let err = check_context_private(&op).expect_err("undeclared must fail closed");
        assert_eq!(err.code, keeper_runtime_api::ErrorCode::Refused);
        assert_eq!(err.reason, "private");
    }
}
