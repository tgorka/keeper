//! keeper's composition root as a library (KD/AD-1, story E01 S1): the one
//! module list, and the one live runtime per data directory ([`Core`]) that
//! the shell's commands and, on macOS and Linux, `wire.sock` both dispatch
//! to.
//!
//! Before this crate the shell composed two runtimes over two lists: the
//! registry's (`app`, `files`, `a2ui`), built in `run()`, and the socket's
//! (the domains' modules too), built at each switch-on. Now there is one
//! list ([`modules`]) and one live runtime, held by [`Core`]:
//!
//! - [`Core::start`] composes the list with no domain bound — `app`, `files`
//!   with no binding, and `a2ui` over the store's slot when this process
//!   opens the store — before any window exists (the agents server, `Hq`,
//!   exists only after the shell's `setup`). Its registry is
//!   `catalogue/shell-registry.json`.
//! - On macOS and Linux, each switch-on recomposes the same list with the
//!   domain bindings (`Core::recompose`, `src/desktop.rs`): `app`, `graph`,
//!   `accounts`, `jobs`, `files`, `notes`, with an `Hq` also `sessions`,
//!   `agents` and `hq`, then `a2ui`. The result replaces the live runtime for
//!   the shell and the socket alike; never two live runtimes. Modules other
//!   than `app`, `files` and `a2ui` contribute nothing to the interface, so
//!   the registry is unchanged by a recomposition. A switch-off stops the
//!   socket and keeps the bound runtime live until the next switch-on: the
//!   webview's `core_*` commands reach it, and the start's modules answer
//!   alike over either list.
//!
//! iOS and Android embed it with no wire and no A2UI crate (KD/AD-14). It
//! links no `tauri*`, no webview and no `rmcp` (`bun run check:daemon-lean`).

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, PoisonError, RwLock};

use keeper_app_api::DomainVm;
use keeper_runtime::{AppInfo, LocalDispatcher, Runtime, StartError};
use keeper_runtime_api::Module;
use sha2::{Digest as _, Sha256};

#[cfg(any(target_os = "macos", target_os = "linux"))]
pub mod attach;
#[cfg(any(target_os = "macos", target_os = "linux"))]
mod desktop;
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub mod headless;
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub mod manifest;
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub mod pair;
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub mod proxy;
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub mod settings;
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub mod shell;
#[cfg(target_os = "linux")]
pub mod start;
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub mod state;
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub mod store;

#[cfg(any(target_os = "macos", target_os = "linux"))]
pub use desktop::{graph_parts, server_and_state, A2uiSlot, Composed, Shell, StateSlot};
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub use headless::{Headless, HeadlessError, ShellStarter};
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub use keeper_daemon_api::HostState;

/// The one committed catalogue snapshot (SR-20), as keeper-cli embeds it.
const SNAPSHOT: &[u8] = include_bytes!("../../../../catalogue/snapshot.json");

/// What the shell hands [`Core::start`].
pub struct Start {
    /// This build's id as the shell's `build.rs` stamped it
    /// (`KEEPER_BUILD_SHA`: the stamp file, the environment or git), which
    /// `app.version` answers. The stamp reaches only the `keeper` crate, so
    /// the shell hands it here.
    pub build: String,
    /// The action ids keeper's own palette holds (`palette_actions()`'s): a
    /// contributed action may not take one (FR-E124-2).
    pub reserved_actions: Vec<String>,
    /// The slot of the data directory's one A2UI store, when this process
    /// opens it (A2UI/AD-12): the `a2ui` module is listed over it and
    /// answers `UNAVAILABLE` until the store is open. macOS and Linux only:
    /// a phone links no A2UI crate.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    pub a2ui: Option<A2uiSlot>,
    /// The slot of `wire/state.db`, when this process hosts the core
    /// embedded (KD/AD-18, story E02 S3): the `wire` module is listed over
    /// it, and the switch, the policy and the vaults are read from it. Filled
    /// once the app holds `keeper.lock`; until then the module answers
    /// `UNAVAILABLE` and the switch reads off. `None` in keeper's window
    /// attached to `keeperd`, which owns the store.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    pub state: Option<StateSlot>,
}

/// The binary's information as the runtime answers it (`app.version`,
/// `app.domains`): this build's version, the `build` id the shell stamped
/// ([`Start::build`]) and the catalogue digest, the `domains` it holds, and
/// the `reserved_actions` its palette holds.
#[must_use]
pub fn info(build: String, domains: Vec<DomainVm>, reserved_actions: Vec<String>) -> AppInfo {
    AppInfo {
        version: env!("CARGO_PKG_VERSION").to_owned(),
        build,
        snapshot_digest: format!("{:x}", Sha256::digest(SNAPSHOT)),
        domains,
        reserved_actions,
    }
}

// The modules bound to this device's domains: on macOS and Linux what a
// switch-on binds (`desktop::Domains`); any other target (iOS, Android)
// binds none, so its `Domains` has no value.
#[cfg(any(target_os = "macos", target_os = "linux"))]
use desktop::Domains;
#[cfg(not(any(target_os = "macos", target_os = "linux")))]
type Domains = std::convert::Infallible;

/// The one module list (KD/AD-1), in order: `app`; with no domain bound
/// (the start, and every phone) `files` with no binding, else the bound
/// modules (`graph`, `accounts`, `jobs`, `files`, `notes`, and with an `Hq`
/// `sessions`, `agents`, `hq`); then `a2ui` and `wire` when this process
/// lists them (`extra`).
fn modules(domains: Option<Domains>, extra: Vec<Arc<dyn Module>>) -> Vec<Arc<dyn Module>> {
    let mut modules: Vec<Arc<dyn Module>> = vec![keeper_runtime::app_module()];
    // `map(bound)`, not a call on the bound value: off macOS and Linux
    // `Domains` is uninhabited, and a call on it is unreachable code.
    match domains.map(bound) {
        None => modules.push(Arc::new(keeper_files::module::FilesModule::new(Vec::new()))),
        Some(bound) => modules.extend(bound),
    }
    modules.extend(extra);
    modules
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn bound(domains: Domains) -> Vec<Arc<dyn Module>> {
    domains.modules()
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn bound(domains: Domains) -> Vec<Arc<dyn Module>> {
    match domains {}
}

/// The live runtime and its local dispatcher.
struct Live {
    runtime: Runtime,
    local: LocalDispatcher,
}

/// The one live runtime of a data directory: what the shell's commands
/// ([`Core::local`]) and the socket's dispatcher reach.
pub struct Core {
    build: String,
    reserved_actions: Vec<String>,
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    a2ui: Option<A2uiSlot>,
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    state: Option<StateSlot>,
    live: RwLock<Live>,
    compositions: AtomicU64,
}

impl Core {
    /// Compose the list with no domain bound: the start check over every
    /// listed module's operations and contributions, with the palette's ids
    /// reserved. `Err`: a module's declaration is malformed, and keeper must
    /// not open.
    pub fn start(start: Start) -> Result<Self, StartError> {
        let (extra, wired) = extra_modules(&start);
        let (runtime, local) = Runtime::build(
            info(
                start.build.clone(),
                Vec::new(),
                start.reserved_actions.clone(),
            ),
            modules(None, extra),
        )?;
        wired(&local);
        Ok(Self {
            build: start.build,
            reserved_actions: start.reserved_actions,
            #[cfg(any(target_os = "macos", target_os = "linux"))]
            a2ui: start.a2ui,
            #[cfg(any(target_os = "macos", target_os = "linux"))]
            state: start.state,
            live: RwLock::new(Live { runtime, local }),
            compositions: AtomicU64::new(1),
        })
    }

    /// The live runtime.
    #[must_use]
    pub fn runtime(&self) -> Runtime {
        self.read(|live| live.runtime.clone())
    }

    /// The live runtime's local dispatcher: the person's door to its
    /// modules.
    #[must_use]
    pub fn local(&self) -> LocalDispatcher {
        self.read(|live| live.local.clone())
    }

    /// How many runtimes this core has made live: one at the start, one more
    /// at each recomposition.
    #[must_use]
    pub fn compositions(&self) -> u64 {
        self.compositions.load(Ordering::Relaxed)
    }

    /// The build id the shell stamped, as [`Start`] handed it.
    #[must_use]
    pub fn build(&self) -> &str {
        &self.build
    }

    /// The action ids the palette holds, as [`Start`] handed them.
    #[must_use]
    pub fn reserved_actions(&self) -> &[String] {
        &self.reserved_actions
    }

    fn read<T>(&self, f: impl FnOnce(&Live) -> T) -> T {
        f(&self.live.read().unwrap_or_else(PoisonError::into_inner))
    }

    /// Make `runtime` the live one, for the shell and the socket alike.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    fn replace(&self, runtime: Runtime, local: LocalDispatcher) {
        *self.live.write().unwrap_or_else(PoisonError::into_inner) = Live { runtime, local };
        self.compositions.fetch_add(1, Ordering::Relaxed);
    }
}

/// What a composition's local dispatcher is handed once it is built (the
/// `wire` module's decisions run through it).
type Wired = Box<dyn FnOnce(&LocalDispatcher)>;

/// The `a2ui` module over the store's slot and the `wire` module over the
/// state's, when `start` names them.
#[cfg(any(target_os = "macos", target_os = "linux"))]
fn extra_modules(start: &Start) -> (Vec<Arc<dyn Module>>, Wired) {
    desktop::extra_modules(start.a2ui, start.state)
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn extra_modules(_: &Start) -> (Vec<Arc<dyn Module>>, Wired) {
    (Vec::new(), Box::new(|_| {}))
}

#[cfg(test)]
mod tests;
#[cfg(all(test, any(target_os = "macos", target_os = "linux")))]
mod tests_headless;
#[cfg(all(test, any(target_os = "macos", target_os = "linux")))]
mod tests_pair;
