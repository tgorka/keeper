//! keeper's local socket in the app (story 123.3; MA/AD-4, A-2, DR-3, SR-4,
//! A-5, DR-17; macOS only, SR-20, XR-7).
//!
//! Edited by inspection: the shell crate does not build on the Linux dev
//! host, so CI's macOS `Rust (fmt, clippy, test)` job is this file's gate.
//! `keeper-cli debug app-start` is its test composition on Linux (SR-14):
//! the same order with the same calls.
//!
//! The order at start:
//! 1. [`take_lock`] in `run()`, before the app state, the plugins and the
//!    config windows exist: the lock is the data directory's, held for the
//!    whole run whether the socket is on or off. While another process holds
//!    it, ask again for up to ten seconds; then [`run_refused`] runs a keeper
//!    with no window, no webview and no app state (Tauri starts the config
//!    windows' webviews before `setup`, so a refusal inside `setup` would
//!    already have served their IPC), which names the holder and offers to
//!    try again. When the lock cannot be asked for here, open the data,
//!    leave the socket off and log one WARN ([`announce`]). Right after it,
//!    `run()` opens the one A2UI store ([`crate::a2ui_store`]) when this
//!    process holds the lock, before the registry composition lists it.
//! 2. The app is built and its `setup` opens the data.
//! 3. [`start`]: serve `<data dir>/wire/wire.sock` while `wire.enabled` is on
//!    (a debug build also with `KEEPER_WIRE_DEBUG_ON=1`), and stop within a
//!    second of it going off. At each switch-on the runtime is composed with
//!    the `graph` module, worker-free, over `Hq::sources()` with the person
//!    as caller, and each listed domain's replica is subscribed to the
//!    graph's units. The reach list (`wire.domains`) starts empty (A-9); the
//!    dispatcher reads `wire.domains` and `wire.writes` at every call
//!    (123.4, MA/AD-5), and [`crate::wire_ipc`] is the Settings section's.

use std::path::{Path, PathBuf};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use keeper_app_api::DomainVm;
use keeper_core::platform::Platform as _;
use keeper_graph::module::{DomainBinding, GraphConfig, GraphModule};
use keeper_graph::wire_host::{GraphWireHost, HeldDomain};
use keeper_runtime::{parse_policy, system_now_ms, AppInfo, LocalDispatcher, Runtime};
use keeper_runtime_api::{DomainRef, Listener, Module, WireHost, WirePolicy};
use keeper_wire::{Dispatch, Limits};
use keeper_wire_api::{Admission, DataLock};
use sha2::{Digest as _, Sha256};
use tauri_plugin_dialog::{DialogExt as _, MessageDialogButtons};

/// How long the app asks again while another process holds the lock.
const LOCK_WAIT: Duration = Duration::from_secs(10);

/// The one committed catalogue snapshot (SR-20), as keeper-cli embeds it.
const SNAPSHOT: &[u8] = include_bytes!("../../../../catalogue/snapshot.json");

/// The lock, kept for the whole run.
static LOCK: OnceLock<Arc<DataLock>> = OnceLock::new();

/// Why the lock could not be asked for, logged once logging is up.
static UNSUPPORTED: OnceLock<String> = OnceLock::new();

/// Take the data directory's lock before anything opens the data or builds a
/// window. `Some(sentence)`: another process holds it (or the directory is
/// unsafe), so open nothing and show the sentence. A data directory the
/// platform cannot name, or a lock that cannot be asked for, opens the data
/// with the socket off, so a broken lock file never keeps a person out of
/// keeper.
pub(crate) fn take_lock() -> Option<String> {
    let Ok(data_dir) = crate::ipc::DesktopPlatform.data_dir() else {
        return None;
    };
    let holder = format!("keeper (the app), pid {}", std::process::id());
    match keeper_wire_api::admit(&data_dir, &holder, LOCK_WAIT) {
        Admission::Held(lock) => {
            let _ = LOCK.set(Arc::new(lock));
            None
        }
        Admission::Unsupported(sentence) => {
            let _ = UNSUPPORTED.set(sentence);
            None
        }
        Admission::Refused(sentence) => Some(sentence),
    }
}

/// Log what the lock answered, after `debug_log::init`.
pub(crate) fn announce() {
    if let Some(sentence) = UNSUPPORTED.get() {
        tracing::warn!(code = "lock_unsupported", "{sentence}");
    }
}

/// The lock is held elsewhere (or the directory is unsafe): run a keeper
/// that opens nothing — no config window, so no webview and no IPC, no app
/// state, none of the data's plugins — says so, and offers to try again (a
/// restart asks for the lock afresh) or to quit.
pub(crate) fn run_refused(mut context: tauri::Context<tauri::Wry>, sentence: String) {
    context.config_mut().app.windows.clear();
    let app = tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .setup(move |app| {
            let handle = app.handle().clone();
            // Off the main thread: the dialog's answer arrives once the event
            // loop runs.
            std::thread::spawn(move || {
                let again = handle
                    .dialog()
                    .message(format!(
                        "{sentence}\n\nQuit the other keeper, then try again."
                    ))
                    .title("keeper is already open")
                    .buttons(MessageDialogButtons::OkCancelCustom(
                        "Try again".to_owned(),
                        "Quit".to_owned(),
                    ))
                    .blocking_show();
                if again {
                    handle.restart();
                } else {
                    handle.exit(0);
                }
            });
            Ok(())
        })
        .build(context);
    match app {
        Ok(app) => app.run(|_, _| {}),
        Err(error) => tracing::error!(%error, "keeper could not show why it did not open"),
    }
}

/// Whether the switch is on: `wire.enabled` from this device's settings
/// table (a `SessionState` key no file sets, DR-1), or a debug build's
/// override.
fn switched_on(data_dir: &Path) -> bool {
    let enabled = keeper_core::registry::get_setting(data_dir, "wire.enabled")
        .ok()
        .flatten()
        .is_some_and(|value| value.trim() == "1");
    enabled || keeper_wire::debug_override()
}

/// This device's wire policy, read from its settings table at every call
/// (MA/AD-5 step 1) through the one parser the test composition shares.
fn policy(data_dir: &Path) -> WirePolicy {
    let domains = keeper_core::registry::get_setting(data_dir, "wire.domains")
        .ok()
        .flatten();
    let writes = keeper_core::registry::get_setting(data_dir, "wire.writes")
        .ok()
        .flatten();
    // A2UI/AD-8: whether a door may draw surfaces; only exactly `on` is on.
    let surfaces = keeper_core::registry::get_setting(data_dir, "wire.surfaces")
        .ok()
        .flatten();
    parse_policy(
        Listener::App,
        domains.as_deref(),
        writes.as_deref(),
        surfaces.as_deref(),
    )
}

/// The agents server this device is paired with, and where its graph state
/// lives.
pub(crate) fn server_and_state(data_dir: &Path) -> (String, PathBuf) {
    let server = keeper_core::registry::get_agents_server_url(data_dir)
        .ok()
        .flatten()
        .unwrap_or_default();
    let state = keeper_ports::server::ServerUrl::parse(&server)
        .ok()
        .flatten()
        .map_or_else(
            || data_dir.join("hq"),
            |url| keeper_core::hq::databases::server_dir(data_dir, &url),
        );
    (server, state)
}

/// The domains this device holds, the module's bindings over them, and the
/// host the wire asks about them.
pub(crate) struct Composed {
    pub runtime: Runtime,
    pub local: LocalDispatcher,
    pub host: Arc<GraphWireHost>,
}

/// Compose the runtime over `Hq::sources()`: worker-free, with the person as
/// caller and no `human-reads` (A-5).
pub(crate) fn compose_runtime(data_dir: &Path) -> Result<Composed, String> {
    let hq = crate::hq_ipc::service();
    let sources = hq.as_ref().map(|hq| hq.sources()).unwrap_or_default();
    let (server, state) = server_and_state(data_dir);
    // Story 123.7: the jobs module over the same domains, each with the jobs
    // view's queue (`<replica>.jobs`, `jobs_ipc`) and subscribed to its units.
    let now = system_now_ms();
    let jobs: Vec<keeper_jobs::module::JobsBinding> = hq
        .iter()
        .flat_map(|hq| {
            sources
                .iter()
                .filter_map(move |source| hq.domain_link(&source.database))
        })
        .map(|link| {
            let jobs = keeper_jobs::Jobs::new(link.source, &link.state_dir.with_extension("jobs"));
            if let Err(error) = jobs.subscribe(now) {
                tracing::info!(domain = %jobs.domain(), %error, "wire: a domain's jobs are not subscribed");
            }
            keeper_jobs::module::JobsBinding {
                server: server.clone(),
                jobs,
            }
        })
        .collect();
    // Story 123.7: the files module over the same domains, each opened with
    // its transfer at every call as the Files view opens it.
    let files: Vec<keeper_files::module::FilesBinding> = hq
        .iter()
        .flat_map(|hq| {
            sources.iter().map(move |source| {
                let hq = Arc::clone(hq);
                let domain = source.database.clone();
                let open: keeper_files::module::Opener =
                    Arc::new(move || crate::files_readonly_ipc::open(&hq, &domain, true));
                (source.database.clone(), open)
            })
        })
        .map(|(domain, open)| keeper_files::module::FilesBinding {
            server: server.clone(),
            domain,
            open,
        })
        .collect();
    let held = sources
        .iter()
        .map(|source| HeldDomain {
            domain: DomainRef::new(&server, &source.database),
            source: source.clone(),
        })
        .collect();
    let policy_dir = data_dir.to_path_buf();
    // The domain's kind, from the view keeper-core keeps for the paired
    // server (123.7, A-9, A-22 d): Settings shows its sentence as the reason.
    let kept_dir = data_dir.to_path_buf();
    // Story 123.8: the notes vaults a wire caller reaches are the ticked ones
    // this device holds, read at every call (`Scope::Vault`, DR-13).
    let vaults_dir = data_dir.to_path_buf();
    let host = Arc::new(
        GraphWireHost::new(
            move || policy(&policy_dir),
            held,
            move |d: &DomainRef| keeper_accounts::listable_now(&kept_dir, &d.server, &d.domain),
            data_dir.to_path_buf(),
            Arc::new(system_now_ms),
        )
        .with_vaults(move || crate::module_ports::reached_vaults(&vaults_dir)),
    );
    let (info, graph) = graph_parts(&server, state, sources);
    // Story 123.7: the accounts module reads the view keeper-core keeps under
    // the data directory for this device's agents server.
    let accounts = keeper_accounts::module::AccountsConfig {
        data_dir: data_dir.to_path_buf(),
        server: Some(server.clone()),
    };
    let reach_dir = data_dir.to_path_buf();
    let reach: keeper_core_adapter::notes::Reach =
        Arc::new(move || crate::module_ports::reached_vaults(&reach_dir));
    let mut modules: Vec<Arc<dyn Module>> = vec![
        keeper_runtime::app_module(),
        Arc::new(graph),
        Arc::new(keeper_accounts::module::AccountsModule::new(accounts)),
        Arc::new(keeper_jobs::module::JobsModule::new(jobs)),
        Arc::new(keeper_files::module::FilesModule::new(files)),
        // Story 123.8: what keeper already holds, by name — the notes of the
        // ticked vaults, and the listed domains' agent sessions over the
        // `Hq` the Agents window reads.
        Arc::new(keeper_core_adapter::notes::NotesModule::new(
            Arc::new(crate::module_ports::ShellVaults),
            reach,
        )),
    ];
    if let Some(hq) = hq {
        modules.push(Arc::new(
            keeper_core_adapter::sessions::SessionsModule::new(Arc::clone(&hq), server.clone()),
        ));
        // Socket rung B: the domain's agents and grants, and the agents
        // server's status, over the same `Hq`.
        modules.push(Arc::new(keeper_core_adapter::agents::AgentsModule::new(
            Arc::clone(&hq),
            server.clone(),
        )));
        modules.push(Arc::new(keeper_core_adapter::agents::HqModule::new(
            hq,
            server.clone(),
        )));
    }
    // E02 (A2UI/AD-12): the `a2ui` module over the one store `run()` opened
    // right after the lock (only the lock's holder opens it); none when it
    // did not open. The registry composition lists the same `Arc`.
    if let Some(store) = crate::a2ui_store::get() {
        modules.push(Arc::new(keeper_a2ui::A2uiModule::new(store)));
    }
    let (runtime, local) = Runtime::build(info, modules).map_err(|error| error.to_string())?;
    Ok(Composed {
        runtime,
        local,
        host,
    })
}

/// The runtime's info and the graph module over `sources` (the paired
/// `server`'s domains, their graph state under `state`): worker-free, with
/// no `human-reads` (A-5). The socket's runtime and the app's own graph
/// edits ([`compose_graph`]) use the same module, queue files and fences.
fn graph_parts(
    server: &str,
    state: PathBuf,
    sources: Vec<keeper_ports::Source>,
) -> (AppInfo, GraphModule) {
    let domains: Vec<DomainBinding> = sources
        .into_iter()
        .map(|source| DomainBinding {
            server: server.to_owned(),
            database: source.database.clone(),
            actor: source.actor.clone(),
            client: source.client.clone(),
            source: Ok(source),
        })
        .collect();
    let info = AppInfo {
        version: env!("CARGO_PKG_VERSION").to_owned(),
        build: option_env!("KEEPER_BUILD_SHA").unwrap_or("dev").to_owned(),
        snapshot_digest: format!("{:x}", Sha256::digest(SNAPSHOT)),
        domains: domains
            .iter()
            .map(|d| DomainVm {
                server: d.server.clone(),
                domain: d.database.clone(),
            })
            .collect(),
        // The wire builds no palette: its runtime reserves no action id.
        reserved_actions: Vec::new(),
    };
    let config = GraphConfig {
        state,
        worker: None,
        macos_evidence: false,
        worker_sha256: None,
        ledger: None,
    };
    (info, GraphModule::new(config, domains))
}

/// The graph module alone over `Hq::sources()`, behind the in-process
/// dispatcher: what the Graph view's edits and send driver call. Composing
/// it subscribes no other module's units and opens nothing else.
pub(crate) fn compose_graph(data_dir: &Path) -> Result<LocalDispatcher, String> {
    let sources = crate::hq_ipc::service()
        .map(|hq| hq.sources())
        .unwrap_or_default();
    let (server, state) = server_and_state(data_dir);
    let (info, graph) = graph_parts(&server, state, sources);
    let modules: Vec<Arc<dyn Module>> = vec![Arc::new(graph)];
    Runtime::build(info, modules)
        .map(|(_, local)| local)
        .map_err(|error| error.to_string())
}

/// The runtime the socket dispatches to, composed at a switch-on; each
/// listed domain's replica is subscribed to the graph's units.
fn compose(data_dir: &Path) -> Result<Arc<dyn Dispatch>, String> {
    let composed = compose_runtime(data_dir)?;
    let (server, _) = server_and_state(data_dir);
    let listed: Vec<String> = policy(data_dir)
        .domains
        .into_iter()
        .filter(|d| d.server == server)
        .map(|d| d.domain)
        .collect();
    let sources = crate::hq_ipc::service()
        .map(|hq| hq.sources())
        .unwrap_or_default();
    for (database, followed) in keeper_graph::client::follow(&sources, &listed) {
        if let Err(error) = followed {
            tracing::warn!(%database, %error, "the graph of a listed domain was not subscribed");
        }
    }
    let host: Arc<dyn WireHost> = composed.host;
    Ok(Arc::new(composed.runtime.wire_dispatcher(host)))
}

/// Why the socket cannot be switched on here, when the lock is not this
/// process's.
pub(crate) fn lock_holder() -> Option<String> {
    if LOCK.get().is_some() {
        return None;
    }
    Some(
        UNSUPPORTED
            .get()
            .cloned()
            .unwrap_or_else(|| "another keeper".to_owned()),
    )
}

/// Follow the switch for the rest of the run. Does nothing when the lock is
/// not this process's (the socket stays off).
pub(crate) fn start(data_dir: PathBuf) {
    let Some(lock) = LOCK.get().cloned() else {
        return;
    };
    // The app never quits the switch: the process's end stops it, and the
    // kernel releases the lock with it.
    let (quit, watching) = tokio::sync::watch::channel(false);
    tauri::async_runtime::spawn(async move {
        let _quit = quit;
        // The data directory's one A2UI store (A2UI/AD-12): opened only by
        // the process holding the directory's lock, before the wire composes
        // its first runtime; every later composition reuses it. With a sync
        // target set it waits, bounded, for the target's domain (E04 S1).
        crate::a2ui_store::open(data_dir.clone()).await;
        let on_dir = data_dir.clone();
        keeper_wire::follow_switch(
            lock,
            move || switched_on(&on_dir),
            move || compose(&data_dir),
            Limits::default(),
            watching,
        )
        .await;
    });
}

#[cfg(test)]
mod surfaces_tests {
    use super::policy;

    /// E02-REQ-03, E02-REQ-13: the shell's policy reads `wire.surfaces` as
    /// the Settings switch writes it (`on` / `off`); absent, `off` and any
    /// other spelling are off.
    #[test]
    fn the_policy_reads_surfaces_as_the_switch_writes_it() {
        let dir = tempfile::tempdir().expect("dir");
        assert!(!policy(dir.path()).surfaces, "absent");
        for (value, on) in [("on", true), ("off", false), ("ON", false), (" on", false)] {
            keeper_core::registry::set_setting(dir.path(), "wire.surfaces", value)
                .expect("set the setting");
            assert_eq!(policy(dir.path()).surfaces, on, "{value:?}");
        }
    }
}
