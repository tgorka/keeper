//! keeper's module runtime: the registry, the start check, the dispatcher,
//! the `app` and `link` modules' handlers and the interface's contributions
//! (124.1).

mod app;
mod check;
mod command_check;
mod contributions;
mod error;
mod link;
mod wire;

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;

use keeper_app_api::{DomainVm, ModuleState};
use keeper_runtime_api::{
    runtime_only, ActionContribution, Caller, ErrorCode, Handler, Manifest, Module, OpError,
    OperationSpec, Reply, ShellRegistryVm, StartContext, WireHost,
};
use serde_json::Value;

pub use app::{
    app_module, app_module_with_domains, app_module_with_home, desktop_app_module, CloseProvider,
    DomainsProvider, HomeProvider,
};
pub use error::StartError;
pub use link::link_module;
pub use wire::{
    parse_policy, parse_vaults, reason, system_now_ms, ClosedHost, WireDispatcher, BURST_LIMIT,
    BURST_WINDOW_MS, IDEMPOTENCY_ENTRIES, IDEMPOTENCY_MS, MAX_OPEN_PROPOSALS,
    MAX_OPEN_PROPOSAL_BYTES, PRESENT_LIMIT, STREAM_RECHECK_MS,
};

/// The one module that may declare `present` surface operations (A2UI/AD-8):
/// the start check refuses one on any other, except [`WINDOW_SHOW_OP`]
/// (CV/AD-7). `keeper-a2ui-api`'s `MODULE`, written here because the runtime,
/// which every target links, depends on no A2UI crate (A2UI/AD-1);
/// `keeper-a2ui`'s module test holds them equal.
pub const PRESENT_MODULE: &str = "a2ui";

/// The one operation outside [`PRESENT_MODULE`] that may declare
/// `Effect::Present` (CV/AD-7, amending D-51): showing a node, path, search
/// or read-only query in keeper's window on this device under `wire.surfaces`.
pub const WINDOW_SHOW_OP: &str = "window.show";

/// The module whose operations no browser reaches, not even the one a program
/// on this computer does (D-53): through the Web door every `messages.*` is an
/// unknown id. Named here because the runtime depends on no module's contract;
/// `keeper-daemon`'s tests hold it to `keeper_messages_api::MODULE`.
pub const MESSAGES_MODULE: &str = "messages";

/// Static information about the running binary, answered by `app.version`
/// and `app.domains`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppInfo {
    pub version: String,
    pub build: String,
    pub snapshot_digest: String,
    /// Per-module SHA-256 (hex) digests of `catalogue/modules/<module>.json`.
    pub module_digests: BTreeMap<String, String>,
    /// The domains this binary holds, as a local caller sees them; a wire
    /// caller sees its visible set (MA/AD-5).
    pub domains: Vec<DomainVm>,
    /// Action ids the binary's own palette holds (the shell hands
    /// `palette_actions()`' ids): a contributed action may not take one
    /// (FR-E124-2). Empty where the binary has no palette.
    pub reserved_actions: Vec<String>,
}

pub(crate) struct RuntimeInner {
    pub info: AppInfo,
    pub module_states: BTreeMap<String, ModuleState>,
    pub operations: BTreeMap<&'static str, check::CheckedEntry>,
    /// Every present module's manifest, by id: the contributions' source.
    pub manifests: BTreeMap<&'static str, Manifest>,
    pub dispatches: AtomicU64,
    /// Handlers a wire caller reached (123.3-AC6's count).
    pub handler_calls: AtomicU64,
    _modules: Vec<Arc<dyn Module>>,
}

impl RuntimeInner {
    pub(crate) fn modules(&self) -> Vec<(String, ModuleState)> {
        self.module_states
            .iter()
            .map(|(id, &state)| (id.clone(), state))
            .collect()
    }
}

/// A built, started set of keeper modules.
#[derive(Clone)]
pub struct Runtime {
    inner: Arc<RuntimeInner>,
}

impl Runtime {
    /// Validate `modules`, start them in requirement order, and return the
    /// runtime handle alongside its local dispatcher.
    pub fn build(
        info: AppInfo,
        modules: Vec<Arc<dyn Module>>,
    ) -> Result<(Self, LocalDispatcher), StartError> {
        let checked = check::validate(modules, &info.reserved_actions)?;
        // The slots the present modules declare for agent surfaces
        // (`SlotDecl::agents`): the a2ui store (RJ/AD-7) accepts only
        // these; a fill-only slot is never an agent's.
        let slots = checked
            .manifests
            .values()
            .flat_map(|manifest| {
                manifest
                    .contributions
                    .slots
                    .iter()
                    .filter(|decl| decl.agents)
                    .map(|decl| decl.id)
            })
            .collect();
        let start_context = StartContext::with_slots(checked.present.clone(), slots);

        for (id, module) in &checked.start_order {
            if let Err(error) = module.start(&start_context) {
                return Err(StartError::StartFailed {
                    module: (*id).to_string(),
                    error,
                });
            }
        }

        let mut module_states: BTreeMap<String, ModuleState> = BTreeMap::new();
        for id in checked.present {
            module_states.insert(id.to_string(), ModuleState::Ready);
        }
        for id in checked.absent {
            module_states.insert(id, ModuleState::Absent);
        }

        let kept_modules: Vec<Arc<dyn Module>> =
            checked.start_order.into_iter().map(|(_, m)| m).collect();

        let inner = Arc::new(RuntimeInner {
            info,
            module_states,
            operations: checked.operations,
            manifests: checked.manifests,
            dispatches: AtomicU64::new(0),
            handler_calls: AtomicU64::new(0),
            _modules: kept_modules,
        });

        for module in &inner._modules {
            app::attach_runtime_state(module, &inner);
        }

        let runtime = Self { inner };
        let dispatcher = LocalDispatcher {
            runtime: runtime.clone(),
        };
        Ok((runtime, dispatcher))
    }

    /// Every present module's operations, sorted by operation id.
    #[must_use]
    pub fn catalogue(&self) -> Vec<&'static OperationSpec> {
        self.inner
            .operations
            .values()
            .map(|entry| entry.spec)
            .collect()
    }

    /// Present modules (`Ready`) and optional-required-but-absent modules
    /// (`Absent`), sorted by module id.
    #[must_use]
    pub fn modules(&self) -> Vec<(String, ModuleState)> {
        self.inner.modules()
    }

    /// The dispatcher a wire transport is handed: `Caller::Wire`, under the
    /// wire's rule, asking `host` (story 123.4).
    #[must_use]
    pub fn wire_dispatcher(&self, host: Arc<dyn WireHost>) -> WireDispatcher {
        WireDispatcher::new(self.clone(), host)
    }

    /// How many handlers a wire caller has reached so far.
    #[must_use]
    pub fn wire_handler_calls(&self) -> u64 {
        self.inner.handler_calls.load(Ordering::Relaxed)
    }

    /// What the present modules add to the interface, in host order, with
    /// each contribution's condition (FR-E124-1). Built only by the app's
    /// `shell_registry` command and the test that writes its snapshot.
    #[must_use]
    pub fn shell_registry(&self) -> ShellRegistryVm {
        contributions::registry(&self.inner.manifests)
    }

    /// The present modules' contributed actions with their conditions, by
    /// module id then declaration order; the shell evaluates each condition
    /// per call.
    #[must_use]
    pub fn actions(&self) -> Vec<&'static ActionContribution> {
        contributions::actions(&self.inner.manifests)
    }
}

/// The caller another host's dispatcher admitted a call as
/// ([`LocalDispatcher::relayed`]): the person, or a wire caller through its
/// door. Only a host executing what that dispatcher let through uses it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Relayed {
    /// The person (`Caller::Local`) on the other host.
    Local,
    /// A wire caller through `door`, verbatim.
    Wire(keeper_runtime_api::Door),
}

fn unknown(id: &str) -> OpError {
    OpError::new(ErrorCode::NotFound, "unknown_operation", id)
}

/// In-process dispatcher minting `Caller::Local` and class witnesses.
#[derive(Clone)]
pub struct LocalDispatcher {
    runtime: Runtime,
}

/// Non-owning handle to a [`LocalDispatcher`], for modules held inside the
/// same [`Runtime`]. Breaks the `Module -> LocalDispatcher -> RuntimeInner ->
/// Module` strong-reference cycle so dropping a `Runtime` releases every
/// module and its open stores cleanly.
#[derive(Clone)]
pub struct WeakLocalDispatcher {
    inner: std::sync::Weak<RuntimeInner>,
}

impl WeakLocalDispatcher {
    /// Upgrade back to a [`LocalDispatcher`] while its [`Runtime`] is alive.
    #[must_use]
    pub fn upgrade(&self) -> Option<LocalDispatcher> {
        self.inner.upgrade().map(|inner| LocalDispatcher {
            runtime: Runtime { inner },
        })
    }
}

impl LocalDispatcher {
    /// Downgrade to a non-owning [`WeakLocalDispatcher`] for modules owned by
    /// the same [`Runtime`].
    #[must_use]
    pub fn downgrade(&self) -> WeakLocalDispatcher {
        WeakLocalDispatcher {
            inner: Arc::downgrade(&self.runtime.inner),
        }
    }

    /// Dispatch an operation by id as a local caller.
    pub async fn call(&self, id: &str, input: Value) -> Reply {
        self.runtime
            .inner
            .dispatches
            .fetch_add(1, Ordering::Relaxed);

        let Some(entry) = self.runtime.inner.operations.get(id) else {
            return Err(OpError::new(ErrorCode::NotFound, "unknown_operation", id));
        };

        let local = runtime_only::local();
        let caller = Caller::Local(local.clone());
        match &entry.handler {
            Handler::Read(handler) => {
                handler(runtime_only::context(caller, runtime_only::read()), input).await
            }
            // The person draws with no switch: `wire.surfaces` governs the
            // doors, not the person (A2UI/AD-8, AD-10).
            Handler::Present(handler) => {
                handler(
                    runtime_only::context(caller, runtime_only::present()),
                    input,
                )
                .await
            }
            Handler::Write(handler) => {
                handler(runtime_only::context(caller, runtime_only::write()), input).await
            }
            Handler::Decide(handler) => {
                let witness = runtime_only::decide(&local);
                handler(runtime_only::context(caller, witness), input).await
            }
            Handler::Secret(handler) => {
                let witness = runtime_only::secret(&local);
                handler(runtime_only::context(caller, witness), input).await
            }
            // A stream is followed, never called: `watch`.
            Handler::Stream(_) => Err(OpError::invalid_argument(
                "",
                "this operation is a stream: follow it",
            )),
        }
    }

    /// Follow stream `id` as a local caller.
    pub fn watch(&self, id: &str, input: Value) -> keeper_runtime_api::BoxStream<'static, Reply> {
        self.runtime
            .inner
            .dispatches
            .fetch_add(1, Ordering::Relaxed);
        match self.runtime.inner.operations.get(id).map(|e| &e.handler) {
            Some(Handler::Stream(handler)) => handler(
                runtime_only::context(Caller::Local(runtime_only::local()), runtime_only::read()),
                input,
            ),
            _ => keeper_runtime_api::stream_error(OpError::new(
                ErrorCode::NotFound,
                "unknown_operation",
                id,
            )),
        }
    }

    /// Run a call another host's dispatcher already admitted, as the caller
    /// that host names (KD/AD-5, DR-6): only for a host executing what
    /// another host's `WireDispatcher` let through — keeper's window running
    /// what `keeperd` relays over the shell channel. It decides nothing: no
    /// policy, reach, rate or idempotency step runs here, because they ran
    /// there.
    ///
    /// [`Relayed::Local`] is [`Self::call`]. [`Relayed::Wire`] runs the
    /// handler as `Caller::Wire { door }` with the read, present or write
    /// witness; a `decide` or `secret` operation answers `NOT_FOUND`
    /// `unknown_operation`, byte-identical to an unknown id, because a wire
    /// caller can never hold those witnesses (INV-3).
    pub async fn relayed(&self, caller: Relayed, id: &str, input: Value) -> Reply {
        let door = match caller {
            Relayed::Local => return self.call(id, input).await,
            Relayed::Wire(door) => door,
        };
        self.runtime
            .inner
            .dispatches
            .fetch_add(1, Ordering::Relaxed);
        let Some(entry) = self.runtime.inner.operations.get(id) else {
            return Err(unknown(id));
        };
        let caller = Caller::Wire { door };
        match &entry.handler {
            Handler::Read(handler) => {
                handler(runtime_only::context(caller, runtime_only::read()), input).await
            }
            Handler::Present(handler) => {
                handler(
                    runtime_only::context(caller, runtime_only::present()),
                    input,
                )
                .await
            }
            Handler::Write(handler) => {
                handler(runtime_only::context(caller, runtime_only::write()), input).await
            }
            Handler::Decide(_) | Handler::Secret(_) => Err(unknown(id)),
            Handler::Stream(_) => Err(OpError::invalid_argument(
                "",
                "this operation is a stream: follow it",
            )),
        }
    }

    /// Follow stream `id` as the caller another host's dispatcher admitted
    /// ([`Self::relayed`]'s rule).
    pub fn relayed_watch(
        &self,
        caller: Relayed,
        id: &str,
        input: Value,
    ) -> keeper_runtime_api::BoxStream<'static, Reply> {
        let door = match caller {
            Relayed::Local => return self.watch(id, input),
            Relayed::Wire(door) => door,
        };
        self.runtime
            .inner
            .dispatches
            .fetch_add(1, Ordering::Relaxed);
        match self.runtime.inner.operations.get(id).map(|e| &e.handler) {
            Some(Handler::Stream(handler)) => handler(
                runtime_only::context(Caller::Wire { door }, runtime_only::read()),
                input,
            ),
            _ => keeper_runtime_api::stream_error(unknown(id)),
        }
    }

    /// Number of calls dispatched so far.
    #[must_use]
    pub fn dispatches(&self) -> u64 {
        self.runtime.inner.dispatches.load(Ordering::Relaxed)
    }

    /// The underlying runtime handle.
    #[must_use]
    pub fn runtime(&self) -> &Runtime {
        &self.runtime
    }
}
