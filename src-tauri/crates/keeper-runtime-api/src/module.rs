//! A module: its manifest and its handlers (MA/AD-2).

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::Value;

use crate::{
    CallContext, Contributions, Decide, Effect, ErrorCode, OpError, OperationSpec, Present, Read,
    Secret, Witness, Write,
};

/// A boxed `std` future, as every handler returns.
pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;
/// A boxed stream, for `Stream` operations.
pub type BoxStream<'a, T> = Pin<Box<dyn futures_core::Stream<Item = T> + Send + 'a>>;
/// An operation's answer.
pub type Reply = Result<Value, OpError>;
/// A handler of class `W`, over the already-checked JSON input.
pub type HandlerFn<W> =
    Arc<dyn Fn(CallContext<W>, Value) -> BoxFuture<'static, Reply> + Send + Sync>;
/// A `read` stream's handler (story 123.8, SR-10): its events, in order.
/// The stream ends when the handler's stream does, or when the caller drops
/// it; an `Err` item ends it with that answer.
pub type StreamFn =
    Arc<dyn Fn(CallContext<Read>, Value) -> BoxStream<'static, Reply> + Send + Sync>;

/// One handler, tagged with the class whose witness it is given.
#[derive(Clone)]
pub enum Handler {
    Read(HandlerFn<Read>),
    /// A `present` command (A2UI/AD-8): only module `a2ui` may declare one.
    Present(HandlerFn<Present>),
    Write(HandlerFn<Write>),
    Decide(HandlerFn<Decide>),
    Secret(HandlerFn<Secret>),
    /// A `Kind::Stream` operation: always of class `read`.
    Stream(StreamFn),
}

impl Handler {
    /// The class of the witness this handler is given.
    #[must_use]
    pub fn effect(&self) -> Effect {
        match self {
            Self::Read(_) | Self::Stream(_) => Effect::Read,
            Self::Present(_) => Effect::Present,
            Self::Write(_) => Effect::Write,
            Self::Decide(_) => Effect::Decide,
            Self::Secret(_) => Effect::Secret,
        }
    }
}

/// A stream of one item: a stream handler's refused input.
struct Once(Option<Reply>);

impl futures_core::Stream for Once {
    type Item = Reply;

    fn poll_next(
        mut self: Pin<&mut Self>,
        _: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Reply>> {
        std::task::Poll::Ready(self.0.take())
    }
}

/// A stream that answers `error` once and ends.
pub fn stream_error(error: OpError) -> BoxStream<'static, Reply> {
    Box::pin(Once(Some(Err(error))))
}

/// A module another one needs.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Requirement {
    pub module: &'static str,
    /// An optional requirement that is absent is recorded, not refused.
    pub optional: bool,
}

/// What a module declares about itself.
#[derive(Clone, Copy, Debug)]
pub struct Manifest {
    /// The module's id: every operation id is `<id>.<verb>`.
    pub id: &'static str,
    pub requires: &'static [Requirement],
    pub operations: &'static [OperationSpec],
    /// What it adds to the interface, checked at start like its operations
    /// (FR-E124-2): [`Contributions::NONE`] for a module that adds nothing.
    pub contributions: &'static Contributions,
}

/// What a module learns when it starts.
#[derive(Clone, Debug, Default)]
pub struct StartContext {
    present: Vec<&'static str>,
    /// The slot ids the present modules' contributions declare for agent
    /// surfaces (`SlotDecl::agents`), in module order.
    slots: Vec<&'static str>,
}

impl StartContext {
    /// A context whose modules declare no slot.
    #[must_use]
    pub fn new(present: Vec<&'static str>) -> Self {
        Self::with_slots(present, Vec::new())
    }

    /// A context whose present modules declare `slots` (RJ/AD-7): what a
    /// module that places content by slot id, such as the a2ui store, may
    /// accept.
    #[must_use]
    pub fn with_slots(present: Vec<&'static str>, slots: Vec<&'static str>) -> Self {
        Self { present, slots }
    }

    /// Whether `module` is in this build.
    #[must_use]
    pub fn has(&self, module: &str) -> bool {
        self.present.contains(&module)
    }

    /// The slot ids the present modules declare.
    #[must_use]
    pub fn slots(&self) -> &[&'static str] {
        &self.slots
    }

    /// Whether a present module declares the slot `id`.
    #[must_use]
    pub fn declares_slot(&self, id: &str) -> bool {
        self.slots.contains(&id)
    }
}

/// Where a module's handlers run (KD/AD-5, story E02 S2).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Hosted {
    /// In the process that composes it.
    Here,
    /// In keeper's window, reached through the shell channel: `attached`
    /// while a shell that registered the module is attached. A wire call to
    /// a module whose shell is not attached answers `UNAVAILABLE`
    /// (`window_closed`) after the dispatcher's own steps and before reach.
    Shell { attached: bool },
}

/// A module of keeper, as a binary composes it.
pub trait Module: Send + Sync {
    fn manifest(&self) -> Manifest;
    /// Bind one handler to each of the manifest's operations.
    fn bind(&self, bindings: &mut Bindings);
    /// Called once, in requirement order, after the start check passed.
    fn start(&self, _: &StartContext) -> Result<(), OpError> {
        Ok(())
    }
    /// Why operation `id` is not available in this build or on this host,
    /// or `None` when it is (`app.capabilities`). An operation is present
    /// and unavailable, never silently absent.
    fn unavailable(&self, _id: &str) -> Option<String> {
        None
    }
    /// Where its handlers run now (KD/AD-5): [`Hosted::Here`] for every
    /// module but `keeperd`'s proxies of shell-hosted ones.
    fn hosted(&self) -> Hosted {
        Hosted::Here
    }
}

/// The handlers a module binds, by operation id.
#[derive(Default)]
pub struct Bindings {
    entries: Vec<(&'static str, Handler)>,
}

/// serde's error kinds, by the words its messages begin with, and what the
/// detail says of each.
const DECODE_KINDS: &[(&str, &str)] = &[
    ("invalid type", "a value of the wrong type"),
    ("invalid value", "a value the field does not take"),
    ("invalid length", "a list or map of the wrong length"),
    ("unknown variant", "a value outside the field's choices"),
    ("unknown field", "a field the operation does not take"),
    ("missing field", "a required field is missing"),
    ("duplicate field", "a field given twice"),
];

/// Decode `input` as `I` (a type that denies unknown fields refuses them
/// here), naming the field that fails and the kind of failure.
///
/// Never serde's own text: it quotes the value (`invalid type: string
/// "…"`, `unknown variant `…``), and the detail is logged (keeper-wire's
/// error line), so a token or a payload sent in the wrong place would reach
/// the log (audit C1). This holds for every module's typed handler.
fn decode<I: DeserializeOwned>(input: Value) -> Result<I, OpError> {
    serde_path_to_error::deserialize(input).map_err(|error| {
        let path = error.path().to_string();
        let message = error.into_inner().to_string();
        let kind = DECODE_KINDS
            .iter()
            .find(|(begins, _)| message.starts_with(begins))
            .map_or("a value that does not decode", |(_, kind)| kind);
        let detail = format!("{path}: {kind}");
        OpError::invalid_argument(path, detail)
    })
}

fn typed<W, I, O, F, Fut>(f: F) -> HandlerFn<W>
where
    W: Witness,
    I: DeserializeOwned + Send + 'static,
    O: Serialize + 'static,
    F: Fn(CallContext<W>, I) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = Result<O, OpError>> + Send + 'static,
{
    Arc::new(move |context, input| match decode::<I>(input) {
        Err(error) => Box::pin(async move { Err(error) }),
        Ok(input) => {
            let answer = f(context, input);
            Box::pin(async move {
                let output = answer.await?;
                serde_json::to_value(output)
                    .map_err(|e| OpError::new(ErrorCode::Internal, "output", e.to_string()))
            })
        }
    })
}

impl Bindings {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    /// Bind a ready-made handler.
    pub fn bind(&mut self, id: &'static str, handler: Handler) {
        self.entries.push((id, handler));
    }

    /// Bind a `read` handler; its input is decoded as `I` before it runs.
    pub fn read<I, O, F, Fut>(&mut self, id: &'static str, f: F)
    where
        I: DeserializeOwned + Send + 'static,
        O: Serialize + 'static,
        F: Fn(CallContext<Read>, I) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<O, OpError>> + Send + 'static,
    {
        self.bind(id, Handler::Read(typed(f)));
    }

    /// Bind a `present` handler (A2UI/AD-8): its input is decoded as `I`
    /// before it runs. The start check refuses it on any module but `a2ui`.
    pub fn present<I, O, F, Fut>(&mut self, id: &'static str, f: F)
    where
        I: DeserializeOwned + Send + 'static,
        O: Serialize + 'static,
        F: Fn(CallContext<Present>, I) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<O, OpError>> + Send + 'static,
    {
        self.bind(id, Handler::Present(typed(f)));
    }

    /// Bind a `write` handler.
    pub fn write<I, O, F, Fut>(&mut self, id: &'static str, f: F)
    where
        I: DeserializeOwned + Send + 'static,
        O: Serialize + 'static,
        F: Fn(CallContext<Write>, I) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<O, OpError>> + Send + 'static,
    {
        self.bind(id, Handler::Write(typed(f)));
    }

    /// Bind a `decide` handler.
    pub fn decide<I, O, F, Fut>(&mut self, id: &'static str, f: F)
    where
        I: DeserializeOwned + Send + 'static,
        O: Serialize + 'static,
        F: Fn(CallContext<Decide>, I) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<O, OpError>> + Send + 'static,
    {
        self.bind(id, Handler::Decide(typed(f)));
    }

    /// Bind a `secret` handler.
    pub fn secret<I, O, F, Fut>(&mut self, id: &'static str, f: F)
    where
        I: DeserializeOwned + Send + 'static,
        O: Serialize + 'static,
        F: Fn(CallContext<Secret>, I) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<O, OpError>> + Send + 'static,
    {
        self.bind(id, Handler::Secret(typed(f)));
    }

    /// Bind a `read` stream's handler; its input is decoded as `I` first,
    /// and an input that does not decode is the stream's one answer.
    pub fn stream<I, F>(&mut self, id: &'static str, f: F)
    where
        I: DeserializeOwned + Send + 'static,
        F: Fn(CallContext<Read>, I) -> BoxStream<'static, Reply> + Send + Sync + 'static,
    {
        let handler: StreamFn = Arc::new(move |context, input| match decode::<I>(input) {
            Err(error) => stream_error(error),
            Ok(input) => f(context, input),
        });
        self.bind(id, Handler::Stream(handler));
    }

    #[must_use]
    pub fn into_entries(self) -> Vec<(&'static str, Handler)> {
        self.entries
    }
}

#[cfg(test)]
#[allow(clippy::expect_used)]
mod tests {
    use serde::Deserialize;
    use serde_json::json;

    use super::decode;

    const MARK: &str = "LEAKMARK01J0000000000000000A";

    #[derive(Debug, Deserialize)]
    #[serde(deny_unknown_fields)]
    #[allow(dead_code)]
    struct Input {
        surface_id: String,
        revision: u64,
        #[serde(default)]
        small: Option<u8>,
        #[serde(default)]
        mode: Option<Mode>,
        #[serde(default)]
        pair: Option<(u8, u8)>,
        #[serde(default)]
        inner: Option<Inner>,
    }

    #[derive(Debug, Deserialize)]
    #[serde(rename_all = "snake_case")]
    enum Mode {
        On,
    }

    #[derive(Debug, Deserialize)]
    #[serde(deny_unknown_fields)]
    #[allow(dead_code)]
    struct Inner {
        token: String,
    }

    /// Audit C1: a decode failure names where and what kind, never the
    /// value. The runtime logs the detail (keeper-wire's error line), so a
    /// token or a payload sent in the wrong place never reaches a log.
    #[test]
    fn a_decode_error_names_the_field_and_kind_never_the_value() {
        for (input, field, kind) in [
            (
                json!({"surface_id": "s", "revision": MARK}),
                "revision",
                "a value of the wrong type",
            ),
            (
                json!({"surface_id": "s", "revision": 1, "small": 4_000_000_001_u64}),
                "small",
                "a value the field does not take",
            ),
            (
                json!({"surface_id": "s", "revision": 1, "mode": MARK}),
                "mode",
                "a value outside the field's choices",
            ),
            (
                json!({"surface_id": "s", "revision": 1, "pair": [1, 2, 3]}),
                "pair",
                "a list or map of the wrong length",
            ),
            (
                json!({"surface_id": "s", "revision": 1, "inner": {"token": 7, "x": MARK}}),
                "inner.token",
                "a value of the wrong type",
            ),
            (
                // The path names the unknown key (the caller's own name for
                // it), never its value.
                json!({"surface_id": "s", "revision": 1, "owner_token": MARK}),
                "owner_token",
                "a field the operation does not take",
            ),
            (
                json!({"surface_id": "s"}),
                ".",
                "a required field is missing",
            ),
        ] {
            let error = decode::<Input>(input.clone()).expect_err("refused");
            assert_eq!(error.reason, field, "{input}");
            assert!(
                error.detail.contains(kind),
                "{input}: {} lacks {kind}",
                error.detail
            );
            assert!(
                !error.detail.contains("LEAKMARK") && !error.detail.contains("4000000001"),
                "{input}: {}",
                error.detail
            );
        }
    }

    /// RJ/AD-7: a start context lists the slots its present modules
    /// declare; the old constructor declares none.
    #[test]
    fn a_start_context_carries_the_declared_slots() {
        let bare = super::StartContext::new(vec!["app", "a2ui"]);
        assert!(bare.has("a2ui"));
        assert!(bare.slots().is_empty());
        assert!(!bare.declares_slot("graph/journey-finder-agent/v1"));
        let slotted = super::StartContext::with_slots(
            vec!["app", "a2ui", "graph"],
            vec![
                "graph/journey-finder-agent/v1",
                "graph/journey-inspector-agent/v1",
            ],
        );
        assert!(slotted.declares_slot("graph/journey-finder-agent/v1"));
        assert!(!slotted.declares_slot("graph/nope/v1"));
        assert_eq!(slotted.slots().len(), 2);
    }
}
