//! The built-in `app` module: answers from the runtime's own state; and the
//! slots every runtime-state module (`app`, `link`) reads that state through.

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex, OnceLock, Weak};

use keeper_app_api::{
    AppCapabilitiesVm, AppHomeVm, DomainsVm, HealthState, HealthVm, ModuleStatusVm, ModulesVm,
    NoInput, OperationAvailabilityVm, VersionVm, CONTRIBUTIONS, MODULE, OPERATIONS, REQUIRES,
};
use keeper_runtime_api::{Bindings, ErrorCode, Manifest, Module, OpError};

use crate::RuntimeInner;

/// A runtime-state module's slot: the runtime that composes it fills it.
pub(crate) type StateSlot = Arc<OnceLock<Weak<RuntimeInner>>>;

/// The state slot of every live runtime-state module (`app`, `link`), by
/// its address: the runtime that composes one fills its slot
/// ([`attach_runtime_state`]).
type Slots = Mutex<HashMap<usize, Weak<OnceLock<Weak<RuntimeInner>>>>>;

static RUNTIME_SLOTS: LazyLock<Slots> = LazyLock::new(|| Mutex::new(HashMap::new()));

/// Make a runtime-state module over a fresh slot, registered by its address.
pub(crate) fn runtime_state_module<M: Module + 'static>(
    make: impl FnOnce(StateSlot) -> M,
) -> Arc<dyn Module> {
    let state: StateSlot = Arc::new(OnceLock::new());
    let module = Arc::new(make(Arc::clone(&state)));
    let key = Arc::as_ptr(&module) as usize;
    if let Ok(mut map) = RUNTIME_SLOTS.lock() {
        map.insert(key, Arc::downgrade(&state));
    }
    module
}

/// Forget `module`'s slot: its `Drop`.
pub(crate) fn forget_runtime_state<M>(module: &M) {
    let key = std::ptr::from_ref(module) as usize;
    if let Ok(mut map) = RUNTIME_SLOTS.lock() {
        map.remove(&key);
    }
}

struct AppModule {
    state: StateSlot,
    /// What `app.domains` answers a local caller, when this runtime's own
    /// info does not hold the domains (`keeperd`'s fixed outer runtime, whose
    /// domains are its inner core's live binding, story E05 S2).
    domains: Option<DomainsProvider>,
    /// What `app.home` answers; `None` where nothing resolves a home.
    home: Option<HomeProvider>,
    close: Option<CloseProvider>,
}

/// The domains a runtime's host holds now, read at each local
/// `app.domains`.
pub type DomainsProvider = Arc<dyn Fn() -> Vec<keeper_app_api::DomainVm> + Send + Sync>;

/// This device's home as its host resolves it, read at each `app.home` on a
/// blocking thread; `None` while its domains are being opened. Every caller,
/// the wire's too, gets the same answer: [`AppHomeVm`] can name no domain.
pub type HomeProvider = Arc<dyn Fn() -> Option<AppHomeVm> + Send + Sync>;

/// Current window, device and replica facts, requested only for a close check.
pub type CloseProvider = Arc<
    dyn Fn() -> keeper_runtime_api::BoxFuture<'static, keeper_app_api::SafeToCloseVm> + Send + Sync,
>;

/// What `app.capabilities` says of `app.home` with no [`HomeProvider`].
const NO_HOME: &str = "this keeper resolves no home";

impl Drop for AppModule {
    fn drop(&mut self) {
        forget_runtime_state(self);
    }
}

/// Create the `app` module; its handlers read the built runtime's state.
#[must_use]
pub fn app_module() -> Arc<dyn Module> {
    runtime_state_module(|state| AppModule {
        state,
        domains: None,
        home: None,
        close: None,
    })
}

/// [`app_module`] whose `app.home` answers `home()`.
#[must_use]
pub fn app_module_with_home(home: HomeProvider) -> Arc<dyn Module> {
    desktop_app_module(None, home, None)
}

/// [`app_module_with_home`] whose `app.domains` answers a local caller `domains()`,
/// read at each call, instead of the runtime's info: the host whose domains
/// change under a fixed runtime (`keeperd`, story E05 S2). A wire caller's
/// answer is the dispatcher's own (its visible set), as before.
#[must_use]
pub fn app_module_with_domains(domains: DomainsProvider, home: HomeProvider) -> Arc<dyn Module> {
    desktop_app_module(Some(domains), home, None)
}

/// The desktop's `app` module. An embedded host uses the runtime's own domains.
#[must_use]
pub fn desktop_app_module(
    domains: Option<DomainsProvider>,
    home: HomeProvider,
    close: Option<CloseProvider>,
) -> Arc<dyn Module> {
    runtime_state_module(|state| AppModule {
        state,
        domains,
        home: Some(home),
        close,
    })
}

/// Attach `inner` to `module` when it is a runtime-state module made by
/// [`runtime_state_module`] (`app`, `link`).
pub(crate) fn attach_runtime_state(module: &Arc<dyn Module>, inner: &Arc<RuntimeInner>) {
    let key = Arc::as_ptr(module).cast::<()>() as usize;
    let slot = RUNTIME_SLOTS
        .lock()
        .ok()
        .and_then(|map| map.get(&key).and_then(Weak::upgrade));
    if let Some(slot) = slot {
        let _ = slot.set(Arc::downgrade(inner));
    }
}

pub(crate) fn runtime_state(slot: &StateSlot) -> Result<Arc<RuntimeInner>, OpError> {
    slot.get().and_then(Weak::upgrade).ok_or_else(|| {
        OpError::new(
            ErrorCode::Internal,
            "runtime_unavailable",
            "runtime is not initialized",
        )
    })
}

impl Module for AppModule {
    fn manifest(&self) -> Manifest {
        Manifest {
            id: MODULE,
            // The hosts of the slots its contributions fill (`files`).
            requires: REQUIRES,
            operations: OPERATIONS,
            // Today's interface, declared under `keeper-app-api`'s
            // `catalogue` feature (DR-14); nothing without it.
            contributions: &CONTRIBUTIONS,
        }
    }

    fn unavailable(&self, id: &str) -> Option<String> {
        (id == "app.home" && self.home.is_none()).then(|| NO_HOME.to_owned())
    }

    fn bind(&self, bindings: &mut Bindings) {
        let state = Arc::clone(&self.state);
        bindings.read("app.version", move |_ctx, _: NoInput| {
            let state = Arc::clone(&state);
            async move {
                let inner = runtime_state(&state)?;
                Ok(VersionVm {
                    version: inner.info.version.clone(),
                    build: inner.info.build.clone(),
                    snapshot_digest: inner.info.snapshot_digest.clone(),
                    module_digests: inner.info.module_digests.clone(),
                })
            }
        });

        let state = Arc::clone(&self.state);
        bindings.read("app.modules", move |_ctx, _: NoInput| {
            let state = Arc::clone(&state);
            async move {
                let inner = runtime_state(&state)?;
                let modules = inner
                    .modules()
                    .into_iter()
                    .map(|(id, state)| ModuleStatusVm { id, state })
                    .collect();
                Ok(ModulesVm { modules })
            }
        });

        let state = Arc::clone(&self.state);
        bindings.read("app.health", move |ctx, _: NoInput| {
            let state = Arc::clone(&state);
            let is_local = ctx.caller().is_local();
            async move {
                let _inner = runtime_state(&state)?;
                Ok(HealthVm {
                    state: HealthState::Serving,
                    sentence: is_local.then(|| "keeper is serving".to_string()),
                })
            }
        });

        let state = Arc::clone(&self.state);
        bindings.read("app.capabilities", move |_ctx, _: NoInput| {
            let state = Arc::clone(&state);
            async move {
                let inner = runtime_state(&state)?;
                let operations = inner
                    .operations
                    .values()
                    .map(|entry| {
                        let reason = entry.module.unavailable(entry.spec.id);
                        OperationAvailabilityVm {
                            id: entry.spec.id.to_string(),
                            available: reason.is_none(),
                            reason,
                        }
                    })
                    .collect();
                Ok(AppCapabilitiesVm {
                    platform: std::env::consts::OS.to_string(),
                    operations,
                })
            }
        });

        let state = Arc::clone(&self.state);
        let provider = self.domains.clone();
        bindings.read("app.domains", move |ctx, _: NoInput| {
            let state = Arc::clone(&state);
            let is_local = ctx.caller().is_local();
            let provided = provider
                .as_ref()
                .filter(|_| is_local)
                .map(|domains| domains());
            async move {
                let inner = runtime_state(&state)?;
                let domains = if let Some(provided) = provided {
                    provided
                } else if is_local {
                    inner.info.domains.clone()
                } else {
                    Vec::new()
                };
                Ok(DomainsVm { domains })
            }
        });

        let close = self.close.clone();
        bindings.read(keeper_app_api::SAFE_TO_CLOSE, move |_ctx, _: NoInput| {
            let close = close.clone();
            async move {
                Ok(match close {
                    Some(snapshot) => snapshot().await,
                    None => keeper_app_api::SafeToCloseVm::default(),
                })
            }
        });

        let home = self.home.clone();
        bindings.read("app.home", move |_ctx, _: NoInput| {
            let home = home.clone();
            async move {
                let home = home.ok_or_else(|| {
                    OpError::new(ErrorCode::Unavailable, "no_home", NO_HOME).retryable(false)
                })?;
                tokio::task::spawn_blocking(move || home())
                    .await
                    .map_err(|_| {
                        OpError::new(
                            ErrorCode::Internal,
                            "home_unread",
                            "the home could not be read",
                        )
                    })?
                    .ok_or_else(|| {
                        OpError::new(
                            ErrorCode::Unavailable,
                            "domains_opening",
                            "this device's domains are being opened",
                        )
                    })
            }
        });
    }
}
