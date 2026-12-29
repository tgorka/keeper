//! The a2ui module of keeper's runtime (A2UI/AD-8, AD-9; feature `module`):
//! `keeper-a2ui-api`'s operations bound to one shell-created
//! [`Store`] (A2UI/AD-12), given to the module or opened after the
//! composition that lists it ([`A2uiModule::opening`]).
//!
//! - `surface_upsert`, `surface_delete` and `state_patch` are `present`
//!   handlers. Their facade functions below take the [`Present`] witness, so
//!   only a `present` handler reaches the store's crate-private mutators;
//!   whether a door may call one at all is the dispatcher's rule
//!   (`wire.surfaces`), never this module's.
//! - `action_emit`, `state_check`, `surface_restore`, `state_keep`, `kept_list`
//!   and `kept_remove` are `decide`: their facade takes [`Decide`], which only a
//!   local caller is ever given.
//! - `state_get`, `state_snapshot`, `state_export` and `action_poll` are
//!   reads, and `state_watch` a read stream. A poll changes nothing the store
//!   keeps: how far an agent has read is remembered in memory, and its next
//!   change of the panel, a `present` call, is what takes the mark of a
//!   restored panel away (D-125).
//!
//! A surface may ask for a slot (RJ/AD-7) only when a module of the
//! composition declares it: [`Module::start`] keeps the slots its
//! [`StartContext`] lists, and `surface_upsert` hands them to the store,
//! which refuses any other `a2ui_slot` (E03-REQ-16). Before start, none is
//! declared.
//!
//! The person (`Caller::Local`) is the store's [`Caller::Person`]; a door
//! (`Caller::Wire`) is an [`Caller::Agent`], which reaches an existing
//! surface only with its owner token. Every store call that may write runs
//! on `spawn_blocking` (A2UI/AD-3). The module checks no payload: the store
//! is the one validator (A2UI/AD-6).

use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock, RwLock};
use std::task::{Context, Poll};

use keeper_a2ui_api::catalogue::{MODULE, OPERATIONS};
use keeper_a2ui_api::op::{
    ActionEmitInput, ActionPollInput, KeptListInput, KeptRemoveInput, SaveAskClearInput,
    SaveAskInput, StateCheckInput, StateExportInput, StateGetInput, StateKeepInput,
    StatePatchInput, StateWatchInput, SurfaceInput, SurfaceRestoreInput, SurfaceUpsertInput,
    TypedGetInput, TypedKeepInput,
};
use keeper_a2ui_api::{A2uiBatchVm, A2uiPanelKind, A2uiPanelOrigin, OwnerProvider};
use keeper_runtime_api::{
    stream_error, ActionContribution, Bindings, BoxStream, CallContext, Caller as RuntimeCaller,
    Condition, Contributions, Decide, ErrorCode, Manifest, Module, OpError, PanelKindDecl, Present,
    Read, Reply, StartContext,
};

use crate::error::{A2uiError, Code};
use crate::origin;
use crate::store::{Caller, Store, Watch};

/// The command that saves the state of the agent's panel the person looks at, in
/// the palette, the cheat sheet and the menu (D-125): what `Save state` in keeper's
/// bar at that panel does.
pub const SAVE_STATE_ACTION: &str = "a2ui-save-state";

/// The command that shows every saved state this device knows of (D-125): the way
/// back to a panel that is gone, when no bar of it stands anywhere.
pub const SAVED_STATES_ACTION: &str = "a2ui-saved-states";

/// What the module adds to the interface (A2UI/AD-13, MA/AD-9): one panel
/// kind, `a2ui`, whose panel shows one surface, and two actions. The shell binds
/// the kind to a keeper-owned frame around the lazy renderer; no capability flag
/// and no `app`-module kind stand in for it.
static CONTRIBUTIONS: Contributions = Contributions {
    panel_kinds: &[PanelKindDecl {
        id: A2uiPanelKind::A2ui.id(),
        fallback_name: Some("Agent surface"),
        component: Some(A2uiPanelKind::A2ui.id()),
    }],
    actions: &[
        ActionContribution {
            id: SAVE_STATE_ACTION,
            title: "Save State of Agent Surface",
            category: "Agents",
            keywords: &["agent", "surface", "panel", "state", "save", "keep"],
            shortcut: None,
            requires_open_chat: false,
            toggle_group: None,
            condition: Condition::ALWAYS,
        },
        ActionContribution {
            id: SAVED_STATES_ACTION,
            title: "Show Saved States of Agent Surfaces",
            category: "Agents",
            keywords: &["agent", "surface", "panel", "state", "restore", "dismissed"],
            shortcut: None,
            requires_open_chat: false,
            toggle_group: None,
            condition: Condition::ALWAYS,
        },
    ],
    ..Contributions::NONE
};

/// The reason of a store failure that carries none (storage or codec).
const INTERNAL_REASON: &str = "a2ui_internal";

/// The reason every operation answers while the store a module was
/// composed to wait for is not open yet ([`A2uiModule::opening`]):
/// `UNAVAILABLE`, so retryable. Not a store refusal, so not in
/// `keeper_a2ui_api::reason::ALL`.
pub const NOT_OPEN_REASON: &str = "a2ui_unavailable";

/// The reason every operation answers once the composition root's opening
/// of the store a module waits for has ended without one
/// ([`A2uiModule::with_failure`]): `UNAVAILABLE`, not retryable, since this
/// process will not open it. Not a store refusal either.
pub const FAILED_REASON: &str = "a2ui_store_failed";

/// The id of the T3 environment this keeper is connected to, while it knows one:
/// what goes with a conversation T3's environment named (A2UI/AD-19).
pub type T3Environment = Arc<dyn Fn() -> Option<String> + Send + Sync>;

/// The a2ui module, over the one store the composition root opened.
pub struct A2uiModule {
    source: Source,
    /// Optional authoritative owner provider installed on the store when
    /// resolved through this module.
    owner: Option<OwnerProvider>,
    /// The slots the composition's modules declare, set at start.
    slots: Slots,
    /// Where the composition root knows the T3 environment from, if it does.
    t3_environment: Option<T3Environment>,
}

/// The slot ids a started module's composition declares: empty until
/// [`Module::start`].
type Slots = Arc<RwLock<Vec<&'static str>>>;

/// The declared slots, read for one call; none when the lock is poisoned,
/// which refuses every slotted upsert rather than admit one.
fn declared(slots: &Slots) -> Vec<&'static str> {
    slots.read().map(|slots| slots.clone()).unwrap_or_default()
}

/// Where a later-opened A2UI store lives (either a process-global static slot
/// or a ref-counted slot owned by a restartable `Headless` instance).
#[derive(Clone)]
enum StoreSlot {
    Static(&'static OnceLock<Arc<Store>>),
    Shared(Arc<OnceLock<Arc<Store>>>),
}

impl StoreSlot {
    fn get(&self) -> Option<Arc<Store>> {
        match self {
            Self::Static(slot) => slot.get().cloned(),
            Self::Shared(slot) => slot.get().cloned(),
        }
    }
}

/// Failure flag paired with [`StoreSlot`].
#[derive(Clone)]
enum FailFlag {
    Static(&'static AtomicBool),
    Shared(Arc<AtomicBool>),
}

impl FailFlag {
    fn is_set(&self) -> bool {
        match self {
            Self::Static(flag) => flag.load(Ordering::Acquire),
            Self::Shared(flag) => flag.load(Ordering::Acquire),
        }
    }
}

/// Where the module finds its store.
#[derive(Clone)]
enum Source {
    /// Opened before the composition.
    Open(Arc<Store>),
    /// Put in this slot by the composition root once it opens; the flag,
    /// when given, is set once its opening has ended without a store.
    Later(StoreSlot, Option<FailFlag>),
}

impl Source {
    fn get(&self, owner: Option<&OwnerProvider>) -> Result<Arc<Store>, OpError> {
        let store = match self {
            Self::Open(store) => Ok(Arc::clone(store)),
            Self::Later(slot, failed) => slot.get().ok_or_else(|| {
                if failed.as_ref().is_some_and(FailFlag::is_set) {
                    OpError::new(
                        ErrorCode::Unavailable,
                        FAILED_REASON,
                        "the surfaces store could not be opened",
                    )
                    .retryable(false)
                } else {
                    OpError::new(
                        ErrorCode::Unavailable,
                        NOT_OPEN_REASON,
                        "the surfaces store is not open yet",
                    )
                }
            }),
        }?;
        if let Some(provider) = owner {
            store.set_owner_provider(Arc::clone(provider));
        }
        Ok(store)
    }
}

impl A2uiModule {
    /// The module over `store`: the same `Arc` for every composition that
    /// lists it, so a wire toggle never opens a second store (A2UI/AD-12).
    #[must_use]
    pub fn new(store: Arc<Store>) -> Self {
        Self {
            source: Source::Open(store),
            owner: None,
            slots: Slots::default(),
            t3_environment: None,
        }
    }

    /// The module over the store the composition root opens later into
    /// `slot`, for a composition built before the store can open (the
    /// desktop's registry composition is built before any window, and a
    /// store with a sync target waits for the agents server, E04 story 1).
    /// Its manifest is [`A2uiModule::new`]'s. Until `slot` holds the store,
    /// every operation answers `UNAVAILABLE` [`NOT_OPEN_REASON`] and
    /// `state_watch` ends with that error; once it does, each call reaches
    /// that store, the same `Arc` every other composition is handed.
    #[must_use]
    pub fn opening(slot: &'static OnceLock<Arc<Store>>) -> Self {
        Self {
            source: Source::Later(StoreSlot::Static(slot), None),
            owner: None,
            slots: Slots::default(),
            t3_environment: None,
        }
    }

    /// Like [`Self::opening`], backed by a ref-counted slot owned by a
    /// stoppable `Headless` instance so stopping drops the store and closes
    /// `a2ui.db` cleanly without leaking memory or file descriptors.
    #[must_use]
    pub fn opening_shared(slot: Arc<OnceLock<Arc<Store>>>) -> Self {
        Self {
            source: Source::Later(StoreSlot::Shared(slot), None),
            owner: None,
            slots: Slots::default(),
            t3_environment: None,
        }
    }

    /// The [`A2uiModule::opening`] module told, through `failed`, when the
    /// composition root's opening has ended without a store: from then on
    /// every operation answers `UNAVAILABLE` [`FAILED_REASON`], not
    /// retryable, instead of [`NOT_OPEN_REASON`]. A module over an open
    /// store ([`A2uiModule::new`]) is unchanged.
    #[must_use]
    pub fn with_failure(self, failed: &'static AtomicBool) -> Self {
        match self.source {
            Source::Later(slot, _) => Self {
                source: Source::Later(slot, Some(FailFlag::Static(failed))),
                ..self
            },
            Source::Open(_) => self,
        }
    }

    /// Like [`Self::with_failure`], backed by a ref-counted flag.
    #[must_use]
    pub fn with_shared_failure(self, failed: Arc<AtomicBool>) -> Self {
        match self.source {
            Source::Later(slot, _) => Self {
                source: Source::Later(slot, Some(FailFlag::Shared(failed))),
                ..self
            },
            Source::Open(_) => self,
        }
    }

    /// Wire an authoritative [`OwnerProvider`] onto the store resolved by this
    /// module so unsent typed text is isolated by the active signed-in account.
    #[must_use]
    pub fn with_owner(mut self, owner: OwnerProvider) -> Self {
        if let Source::Open(store) = &self.source {
            store.set_owner_provider(Arc::clone(&owner));
        }
        self.owner = Some(owner);
        self
    }

    /// Name the T3 environment `known` answers beside the conversation a panel
    /// was drawn in, where T3 named that. Asked at each such upsert, and only
    /// then.
    #[must_use]
    pub fn with_t3_environment(mut self, known: T3Environment) -> Self {
        self.t3_environment = Some(known);
        self
    }

    /// The store the module serves, once it is open.
    #[must_use]
    pub fn store(&self) -> Option<Arc<Store>> {
        self.source.get(self.owner.as_ref()).ok()
    }
}

/// The store's caller for the runtime's: the person needs no token.
fn caller(of: &RuntimeCaller) -> Caller {
    match of {
        RuntimeCaller::Local(_) => Caller::Person,
        RuntimeCaller::Wire { .. } => Caller::Agent,
    }
}

/// A store refusal or failure, as the runtime answers it.
fn op_error(error: &A2uiError) -> OpError {
    let code = match error.code() {
        Code::NotFound => ErrorCode::NotFound,
        Code::InvalidArgument => ErrorCode::InvalidArgument,
        Code::ResourceExhausted => ErrorCode::ResourceExhausted,
        Code::Conflict => ErrorCode::Conflict,
        Code::Unavailable => ErrorCode::Unavailable,
        Code::Internal => ErrorCode::Internal,
    };
    OpError::new(
        code,
        error.reason().unwrap_or(INTERNAL_REASON),
        error.message(),
    )
}

/// Run a store call off the async runtime (A2UI/AD-3).
async fn blocking<T, F>(call: F) -> Result<T, OpError>
where
    T: Send + 'static,
    F: FnOnce() -> Result<T, A2uiError> + Send + 'static,
{
    match tokio::task::spawn_blocking(call).await {
        Ok(answer) => answer.map_err(|error| op_error(&error)),
        // A panic's text can quote what the store held; the detail is
        // logged, so it says only that the call did not finish (audit C1).
        Err(_) => Err(OpError::new(
            ErrorCode::Internal,
            INTERNAL_REASON,
            "the store call did not finish",
        )),
    }
}

// The facade: each mutating function asks for its class witness, so a
// handler of another class holds nothing to call it with (A2UI/AD-8).

fn surface_upsert(
    store: &Store,
    _: &Present,
    caller: Caller,
    input: SurfaceUpsertInput,
    declared: &[&str],
    by_t3: Option<A2uiPanelOrigin>,
) -> Result<keeper_a2ui_api::op::SurfaceUpsertOutput, A2uiError> {
    store.surface_upsert_told(caller, input, declared, by_t3)
}

fn surface_delete(
    store: &Store,
    _: &Present,
    caller: Caller,
    input: SurfaceInput,
) -> Result<keeper_a2ui_api::op::SurfaceDeleteOutput, A2uiError> {
    store.surface_delete(caller, input)
}

fn state_patch(
    store: &Store,
    _: &Present,
    caller: Caller,
    input: StatePatchInput,
) -> Result<keeper_a2ui_api::op::StatePatchOutput, A2uiError> {
    store.state_patch(caller, input)
}

fn save_ask(
    store: &Store,
    _: &Present,
    caller: Caller,
    input: SaveAskInput,
) -> Result<keeper_a2ui_api::op::SaveAskOutput, A2uiError> {
    store.save_ask(caller, input)
}

fn save_ask_clear(
    store: &Store,
    _: &Decide,
    input: SaveAskClearInput,
) -> Result<keeper_a2ui_api::op::SaveAskClearOutput, A2uiError> {
    store.save_ask_clear(input)
}

fn action_emit(
    store: &Store,
    _: &Decide,
    input: ActionEmitInput,
) -> Result<keeper_a2ui_api::op::ActionEmitOutput, A2uiError> {
    store.action_emit(input)
}

fn state_check(
    store: &Store,
    _: &Decide,
    input: &StateCheckInput,
    declared: &[&str],
) -> Result<keeper_a2ui_api::op::StateCheckOutput, A2uiError> {
    store.state_check_declared(input, declared)
}

fn surface_restore(
    store: &Store,
    _: &Decide,
    input: &SurfaceRestoreInput,
    declared: &[&str],
) -> Result<keeper_a2ui_api::op::SurfaceRestoreOutput, A2uiError> {
    store.surface_restore_declared(input, declared)
}

fn state_keep(
    store: &Store,
    _: &Decide,
    input: &StateKeepInput,
) -> Result<keeper_a2ui_api::op::StateKeepOutput, A2uiError> {
    store.state_keep(input)
}

fn kept_list(
    store: &Store,
    _: &Decide,
    input: &KeptListInput,
    declared: &[&str],
) -> Result<keeper_a2ui_api::op::KeptListOutput, A2uiError> {
    store.kept_list_declared(input, declared)
}

fn kept_remove(
    store: &Store,
    _: &Decide,
    input: &KeptRemoveInput,
) -> Result<keeper_a2ui_api::op::KeptRemoveOutput, A2uiError> {
    store.kept_remove(input)
}

fn typed_keep(
    store: &Store,
    _: &Decide,
    input: TypedKeepInput,
) -> Result<keeper_a2ui_api::op::TypedKeepOutput, A2uiError> {
    store.typed_keep(input)
}

fn typed_get(
    store: &Store,
    _: &Decide,
    input: TypedGetInput,
) -> Result<keeper_a2ui_api::op::TypedGetOutput, A2uiError> {
    store.typed_get(input)
}

/// The reason a follower the store cut off for falling behind ends with:
/// keeper-wire-api's fixed sentence asks it to open the stream again, whose
/// opening batches carry every surface whole (A2UI/AD-12).
const FELL_BEHIND: &str = "fell_behind";

/// The next batch of a [`Watch`], with the watch handed back.
type Next = Pin<Box<dyn Future<Output = (Watch, Option<A2uiBatchVm>)> + Send>>;

fn next(mut watch: Watch) -> Next {
    Box::pin(async move {
        let batch = watch.recv().await;
        (watch, batch)
    })
}

/// `state_watch`'s batches, each as JSON, for as long as the store keeps
/// the subscription. The opening's full batches ([`Watch::opening`], counted
/// under the read lock that registered the watch) are followed by the
/// stream's opening boundary (`keeper_runtime_api::opening_complete`, KD/AD-9),
/// first when there are none, so every follower on every channel tells the
/// opening from what is drawn after it. A subscriber the store cut off for
/// lagging ends with `RESOURCE_EXHAUSTED` `fell_behind` instead of a silent
/// end, so the follower knows it missed revisions and resyncs.
struct Batches {
    pending: Option<Next>,
    /// Opening batches still to come before the boundary; `None` once the
    /// boundary was sent.
    opening_left: Option<usize>,
    /// How many opening batches the boundary counts.
    opening: usize,
    /// Optional off-runtime deferred-erasure retry started when the watch
    /// opened while `erasure_pending` was set; awaited non-blockingly before
    /// the opening boundary.
    erasure: Option<tokio::task::JoinHandle<()>>,
}

impl Batches {
    fn new(watch: Watch, erasure: Option<tokio::task::JoinHandle<()>>) -> Self {
        let opening = watch.opening();
        Self {
            pending: Some(next(watch)),
            opening_left: Some(opening),
            opening,
            erasure,
        }
    }
}

impl futures_core::Stream for Batches {
    type Item = Reply;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Reply>> {
        if self.opening_left == Some(0) {
            if let Some(erasure) = self.erasure.as_mut() {
                if Pin::new(erasure).poll(cx).is_pending() {
                    return Poll::Pending;
                }
                self.erasure = None;
            }
            self.opening_left = None;
            let count = u64::try_from(self.opening).unwrap_or(u64::MAX);
            return Poll::Ready(Some(Ok(keeper_runtime_api::opening_complete(count))));
        }
        let Some(pending) = self.pending.as_mut() else {
            return Poll::Ready(None);
        };
        let (watch, batch) = match pending.as_mut().poll(cx) {
            Poll::Pending => return Poll::Pending,
            Poll::Ready(done) => done,
        };
        match batch {
            Some(batch) => {
                self.pending = Some(next(watch));
                if let Some(left) = self.opening_left.as_mut() {
                    *left = left.saturating_sub(1);
                }
                Poll::Ready(Some(serde_json::to_value(batch).map_err(|e| {
                    OpError::new(ErrorCode::Internal, INTERNAL_REASON, e.to_string())
                })))
            }
            None => {
                self.pending = None;
                if watch.lagged() {
                    Poll::Ready(Some(Err(OpError::new(
                        ErrorCode::ResourceExhausted,
                        FELL_BEHIND,
                        "the subscriber fell behind; open the stream again",
                    ))))
                } else {
                    Poll::Ready(None)
                }
            }
        }
    }
}

impl Module for A2uiModule {
    fn manifest(&self) -> Manifest {
        Manifest {
            id: MODULE,
            requires: &[],
            operations: OPERATIONS,
            contributions: &CONTRIBUTIONS,
        }
    }

    fn start(&self, context: &StartContext) -> Result<(), OpError> {
        let mut slots = self.slots.write().map_err(|_| {
            OpError::new(
                ErrorCode::Internal,
                INTERNAL_REASON,
                "the a2ui module's slots are poisoned",
            )
        })?;
        *slots = context.slots().to_vec();
        Ok(())
    }

    fn bind(&self, bindings: &mut Bindings) {
        let source = self.source.clone();
        let owner = self.owner.clone();
        let slots = Arc::clone(&self.slots);
        let t3_environment = self.t3_environment.clone();
        bindings.present(
            "a2ui.surface_upsert",
            move |context: CallContext<Present>, input: SurfaceUpsertInput| {
                let store = source.get(owner.as_ref());
                let declared = declared(&slots);
                let by_t3 = origin::by_t3(context.t3_thread(), || {
                    t3_environment.as_ref().and_then(|known| known())
                });
                async move {
                    let store = store?;
                    blocking(move || {
                        let who = caller(context.caller());
                        surface_upsert(&store, context.witness(), who, input, &declared, by_t3)
                    })
                    .await
                }
            },
        );
        let source = self.source.clone();
        let owner = self.owner.clone();
        bindings.present(
            "a2ui.surface_delete",
            move |context: CallContext<Present>, input: SurfaceInput| {
                let store = source.get(owner.as_ref());
                async move {
                    let store = store?;
                    blocking(move || {
                        let who = caller(context.caller());
                        surface_delete(&store, context.witness(), who, input)
                    })
                    .await
                }
            },
        );
        let source = self.source.clone();
        let owner = self.owner.clone();
        bindings.present(
            "a2ui.state_patch",
            move |context: CallContext<Present>, input: StatePatchInput| {
                let store = source.get(owner.as_ref());
                async move {
                    let store = store?;
                    blocking(move || {
                        let who = caller(context.caller());
                        state_patch(&store, context.witness(), who, input)
                    })
                    .await
                }
            },
        );
        let source = self.source.clone();
        let owner = self.owner.clone();
        bindings.read(
            "a2ui.state_get",
            move |context: CallContext<Read>, input: StateGetInput| {
                let store = source.get(owner.as_ref());
                let who = caller(context.caller());
                async move {
                    let store = store?;
                    blocking(move || store.state_get(who, input)).await
                }
            },
        );
        let source = self.source.clone();
        let owner = self.owner.clone();
        bindings.read(
            "a2ui.state_snapshot",
            move |context: CallContext<Read>, input: SurfaceInput| {
                let store = source.get(owner.as_ref());
                let who = caller(context.caller());
                async move {
                    let store = store?;
                    blocking(move || store.state_snapshot(who, input)).await
                }
            },
        );
        let source = self.source.clone();
        let owner = self.owner.clone();
        bindings.read(
            "a2ui.action_poll",
            move |context: CallContext<Read>, input: ActionPollInput| {
                let store = source.get(owner.as_ref());
                let who = caller(context.caller());
                async move {
                    let store = store?;
                    blocking(move || store.action_poll(who, input)).await
                }
            },
        );
        let source = self.source.clone();
        let owner = self.owner.clone();
        bindings.stream(
            "a2ui.state_watch",
            move |context: CallContext<Read>,
                  input: StateWatchInput|
                  -> BoxStream<'static, Reply> {
                // Memory only, under the store's read lock: the full batches
                // are queued before any later change commits (A2UI/AD-12).
                let store = match source.get(owner.as_ref()) {
                    Ok(store) => store,
                    Err(error) => return stream_error(error),
                };
                match store.watch_memory(caller(context.caller()), input) {
                    Ok(watch) => {
                        let erasure = store.has_erasure_pending().then(|| {
                            let store = Arc::clone(&store);
                            tokio::task::spawn_blocking(move || store.retry_erasure())
                        });
                        Box::pin(Batches::new(watch, erasure))
                    }
                    Err(error) => stream_error(op_error(&error)),
                }
            },
        );
        let source = self.source.clone();
        let owner = self.owner.clone();
        bindings.decide(
            "a2ui.action_emit",
            move |context: CallContext<Decide>, input: ActionEmitInput| {
                let store = source.get(owner.as_ref());
                async move {
                    let store = store?;
                    blocking(move || action_emit(&store, context.witness(), input)).await
                }
            },
        );
        let source = self.source.clone();
        let owner = self.owner.clone();
        bindings.read(
            "a2ui.state_export",
            move |context: CallContext<Read>, input: StateExportInput| {
                let store = source.get(owner.as_ref());
                let who = caller(context.caller());
                async move {
                    let store = store?;
                    blocking(move || store.state_export(who, input)).await
                }
            },
        );
        let source = self.source.clone();
        let owner = self.owner.clone();
        let slots = Arc::clone(&self.slots);
        bindings.decide(
            "a2ui.state_check",
            move |context: CallContext<Decide>, input: StateCheckInput| {
                let store = source.get(owner.as_ref());
                let declared = declared(&slots);
                async move {
                    let store = store?;
                    blocking(move || state_check(&store, context.witness(), &input, &declared))
                        .await
                }
            },
        );
        let source = self.source.clone();
        let owner = self.owner.clone();
        let slots = Arc::clone(&self.slots);
        bindings.decide(
            "a2ui.surface_restore",
            move |context: CallContext<Decide>, input: SurfaceRestoreInput| {
                let store = source.get(owner.as_ref());
                let declared = declared(&slots);
                async move {
                    let store = store?;
                    blocking(move || surface_restore(&store, context.witness(), &input, &declared))
                        .await
                }
            },
        );
        let source = self.source.clone();
        let owner = self.owner.clone();
        bindings.decide(
            "a2ui.state_keep",
            move |context: CallContext<Decide>, input: StateKeepInput| {
                let store = source.get(owner.as_ref());
                async move {
                    let store = store?;
                    blocking(move || state_keep(&store, context.witness(), &input)).await
                }
            },
        );
        let source = self.source.clone();
        let owner = self.owner.clone();
        let slots = Arc::clone(&self.slots);
        bindings.decide(
            "a2ui.kept_list",
            move |context: CallContext<Decide>, input: KeptListInput| {
                let store = source.get(owner.as_ref());
                let declared = declared(&slots);
                async move {
                    let store = store?;
                    blocking(move || kept_list(&store, context.witness(), &input, &declared)).await
                }
            },
        );
        let source = self.source.clone();
        let owner = self.owner.clone();
        bindings.decide(
            "a2ui.kept_remove",
            move |context: CallContext<Decide>, input: KeptRemoveInput| {
                let store = source.get(owner.as_ref());
                async move {
                    let store = store?;
                    blocking(move || kept_remove(&store, context.witness(), &input)).await
                }
            },
        );
        let source = self.source.clone();
        let owner = self.owner.clone();
        bindings.decide(
            "a2ui.typed_keep",
            move |context: CallContext<Decide>, input: TypedKeepInput| {
                let store = source.get(owner.as_ref());
                async move {
                    let store = store?;
                    blocking(move || typed_keep(&store, context.witness(), input)).await
                }
            },
        );
        let source = self.source.clone();
        let owner = self.owner.clone();
        bindings.decide(
            "a2ui.typed_get",
            move |context: CallContext<Decide>, input: TypedGetInput| {
                let store = source.get(owner.as_ref());
                async move {
                    let store = store?;
                    blocking(move || typed_get(&store, context.witness(), input)).await
                }
            },
        );
        let source = self.source.clone();
        let owner = self.owner.clone();
        bindings.present(
            "a2ui.save_ask",
            move |context: CallContext<Present>, input: SaveAskInput| {
                let store = source.get(owner.as_ref());
                async move {
                    let store = store?;
                    blocking(move || {
                        let who = caller(context.caller());
                        save_ask(&store, context.witness(), who, input)
                    })
                    .await
                }
            },
        );
        let source = self.source.clone();
        let owner = self.owner.clone();
        bindings.decide(
            "a2ui.save_ask_clear",
            move |context: CallContext<Decide>, input: SaveAskClearInput| {
                let store = source.get(owner.as_ref());
                async move {
                    let store = store?;
                    blocking(move || save_ask_clear(&store, context.witness(), input)).await
                }
            },
        );
    }
}
