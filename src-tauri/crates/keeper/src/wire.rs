//! keeper's local socket in the app (story 123.3; MA/AD-4, A-2, DR-3, SR-4,
//! A-5, DR-17; SR-20, XR-7), on macOS and Linux (E02.2).
//!
//! CI's macOS `Rust (fmt, clippy, test)` job gates the macOS lines; the
//! Linux half builds and runs its tests in `Rust (Linux: the app shell)`.
//! `keeper-cli debug app-start` is its test composition (SR-14): the same
//! order with the same calls.
//!
//! The order at start:
//! 1. The data directory's lock, held for the whole run whether the socket
//!    is on or off ([`take_lock_at`], one `keeper_wire_api::admit` for both
//!    platforms).
//!    - macOS: `take_lock` in `run()`, before the app state, the plugins
//!      and the config windows exist. While another process holds it, ask
//!      again for up to ten seconds; then `run_refused` runs a keeper with
//!      no window, no webview and no app state (Tauri starts the config
//!      windows' webviews before `setup`, so a refusal inside `setup` would
//!      already have served their IPC), which names the holder and offers to
//!      try again.
//!    - Linux: at the head of [`start`]'s task, spawned from `setup`, after
//!      the single-instance plugin has ended a second launch (in `run()` a
//!      second launch would wait ten seconds on the lock before the plugin
//!      could forward it). The bounded wait covers a restart racing the old
//!      process. A keeper that still finds the lock held (no usable session
//!      bus, so the plugin did not end it) already has its windows: it runs
//!      on with the socket off and the A2UI store closed, logs one WARN, and
//!      Settings names the holder ([`lock_holder`]); it never shows
//!      `run_refused`.
//!
//!    When the lock cannot be asked for here, the data opens, the socket
//!    stays off and one WARN is logged ([`announce`]).
//! 2. The app is built and its `setup` opens the data.
//! 3. [`start`]: the lock's holder opens the data directory's one A2UI store
//!    ([`crate::a2ui_store::open`], A2UI/AD-12), then serves
//!    `<data dir>/wire/wire.sock` while `wire.enabled` is on (a debug build
//!    also with `KEEPER_WIRE_DEBUG_ON=1`), and stops within a second of it
//!    going off. At each switch-on the runtime is composed with the `graph`
//!    module, worker-free, over `Hq::sources()` with the person as caller,
//!    and each listed domain's replica is subscribed to the graph's units.
//!    The reach list (`wire.domains`) starts empty (A-9); the dispatcher
//!    reads `wire.domains`, `wire.writes` and `wire.surfaces` at every call
//!    (123.4, MA/AD-5, A2UI/AD-8), and [`crate::wire_ipc`] is the Settings
//!    section's. A process that does not hold the lock opens no store
//!    ([`crate::a2ui_store::none_opens`]) and serves nothing.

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
#[cfg(target_os = "macos")]
use tauri_plugin_dialog::{DialogExt as _, MessageDialogButtons};

/// How long the app asks again while another process holds the lock.
const LOCK_WAIT: Duration = Duration::from_secs(10);

/// The one committed catalogue snapshot (SR-20), as keeper-cli embeds it.
const SNAPSHOT: &[u8] = include_bytes!("../../../../catalogue/snapshot.json");

/// The lock, kept for the whole run.
static LOCK: OnceLock<Arc<DataLock>> = OnceLock::new();

/// Why the lock could not be asked for, logged once logging is up.
static UNSUPPORTED: OnceLock<String> = OnceLock::new();

/// Linux: who holds the lock this keeper was refused (a keeper the
/// single-instance plugin did not end), for Settings.
#[cfg(target_os = "linux")]
static HELD: OnceLock<String> = OnceLock::new();

/// Linux: what Settings names while the start's task is still asking for
/// the lock (up to [`LOCK_WAIT`]): this keeper is not the holder yet, so it
/// changes nothing either.
#[cfg(target_os = "linux")]
pub(crate) const LOCK_PENDING: &str =
    "lock_pending: keeper is still asking for this data directory's lock";

/// Linux: what [`prepare_data_dir`] did, logged once logging is up.
#[cfg(target_os = "linux")]
static PREPARED: OnceLock<String> = OnceLock::new();

/// Linux, first thing in `run()`, before anything creates or opens the data
/// directory: create it `0700` when it is missing, and take the group and
/// other write bits off one of this user's that has them (an earlier build
/// created it under the process's umask, `0775` under `0002`). The lock and
/// the socket refuse a data directory others may write (`data_dir_unsafe`),
/// which would keep the socket and the A2UI store off for good. macOS's
/// `take_lock` creates it the same way through `admit`, in `run()`.
#[cfg(target_os = "linux")]
pub(crate) fn prepare_data_dir() {
    let Ok(data_dir) = crate::ipc::DesktopPlatform.data_dir() else {
        return;
    };
    if let Some(done) = prepare_data_dir_at(&data_dir) {
        let _ = PREPARED.set(done);
    }
}

/// [`prepare_data_dir`] on `data_dir`: what it changed, if anything.
#[cfg(target_os = "linux")]
fn prepare_data_dir_at(data_dir: &Path) -> Option<String> {
    use std::os::unix::fs::{DirBuilderExt as _, MetadataExt as _, PermissionsExt as _};

    if !data_dir.exists() {
        if let Some(parent) = data_dir.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        return match std::fs::DirBuilder::new().mode(0o700).create(data_dir) {
            Ok(()) => None,
            Err(error) => Some(format!(
                "data_dir: {} could not be created 0700: {error}",
                data_dir.display()
            )),
        };
    }
    let meta = std::fs::metadata(data_dir).ok()?;
    if !meta.is_dir()
        || meta.uid() != keeper_wire_api::place::effective_uid()
        || meta.mode() & 0o022 == 0
    {
        return None;
    }
    let mode = meta.mode() & 0o7777 & !0o022;
    Some(
        match std::fs::set_permissions(data_dir, std::fs::Permissions::from_mode(mode)) {
            Ok(()) => format!(
                "data_dir: {} was writable by others; now {mode:o}",
                data_dir.display()
            ),
            Err(error) => format!(
                "data_dir: {} is writable by others and could not be tightened: {error}",
                data_dir.display()
            ),
        },
    )
}

/// Ask for `data_dir`'s lock, waiting up to `wait` while another process
/// holds it. `Some(sentence)`: another process holds it (or the directory is
/// unsafe), and the sentence names it. `None`: the lock is this process's
/// ([`LOCK`]), or it cannot be asked for here ([`UNSUPPORTED`]), so a broken
/// lock file never keeps a person out of keeper.
fn take_lock_at(data_dir: &Path, wait: Duration) -> Option<String> {
    let holder = format!("keeper (the app), pid {}", std::process::id());
    match keeper_wire_api::admit(data_dir, &holder, wait) {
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

/// Take the data directory's lock before anything opens the data or builds a
/// window (macOS, in `run()`). `Some(sentence)`: another process holds it (or
/// the directory is unsafe), so open nothing and show the sentence. A data
/// directory the platform cannot name, or a lock that cannot be asked for,
/// opens the data with the socket off.
#[cfg(target_os = "macos")]
pub(crate) fn take_lock() -> Option<String> {
    let Ok(data_dir) = crate::ipc::DesktopPlatform.data_dir() else {
        return None;
    };
    take_lock_at(&data_dir, LOCK_WAIT)
}

/// Log what the lock answered, after `debug_log::init`.
pub(crate) fn announce() {
    #[cfg(target_os = "linux")]
    if let Some(done) = PREPARED.get() {
        tracing::warn!("{done}");
    }
    if let Some(sentence) = UNSUPPORTED.get() {
        tracing::warn!(code = "lock_unsupported", "{sentence}");
    }
}

/// The lock is held elsewhere (or the directory is unsafe): run a keeper
/// that opens nothing — no config window, so no webview and no IPC, no app
/// state, none of the data's plugins — says so, and offers to try again (a
/// restart asks for the lock afresh) or to quit.
#[cfg(target_os = "macos")]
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
    // E02 (A2UI/AD-12): the `a2ui` module over the one store `start` opened
    // under the data directory's lock; none when it did not open. The
    // registry composition reaches the same `Arc` through the store's slot.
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
/// it subscribes no other module's units and opens nothing else. macOS
/// only: the Graph view answers `unsupported` elsewhere (`graph_ipc`).
#[cfg(target_os = "macos")]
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
/// process's: why it could not be asked for, or (Linux) who holds it, or
/// [`LOCK_PENDING`] while the start's task is still asking.
pub(crate) fn lock_holder() -> Option<String> {
    if LOCK.get().is_some() {
        return None;
    }
    let named = UNSUPPORTED.get().cloned();
    // Linux: who holds it, or that the start's task is still asking.
    #[cfg(target_os = "linux")]
    let named = named
        .or_else(|| HELD.get().cloned())
        .or(Some(LOCK_PENDING.to_owned()));
    Some(named.unwrap_or_else(|| "another keeper".to_owned()))
}

/// The holder's task: open the data directory's one A2UI store (A2UI/AD-12;
/// with a sync target set it waits, bounded, for the target's domain, E04
/// S1), before the wire composes its first runtime, then follow the switch
/// for the rest of the run. Every later composition reuses the store.
async fn serve(data_dir: PathBuf, lock: Arc<DataLock>) {
    // The app never quits the switch: the process's end stops it, and the
    // kernel releases the lock with it.
    let (quit, watching) = tokio::sync::watch::channel(false);
    let _quit = quit;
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
}

/// Why this keeper may change none of the socket's settings or decisions:
/// on Linux, while the lock is not this process's and could be asked for —
/// refused (who holds it, or why the directory is unsafe) or still being
/// asked for ([`LOCK_PENDING`]). A keeper the single-instance plugin did not
/// end runs with its windows there, and the settings are the holder's, read
/// by its live socket. `None` once the lock is this process's, when it
/// cannot be asked for at all (nobody serves), and always on macOS, where a
/// refused keeper opens nothing.
pub(crate) fn held_elsewhere() -> Option<String> {
    #[cfg(target_os = "linux")]
    if LOCK.get().is_none() && UNSUPPORTED.get().is_none() {
        return Some(
            HELD.get()
                .cloned()
                .unwrap_or_else(|| LOCK_PENDING.to_owned()),
        );
    }
    None
}

/// Linux: take the lock (asking again for up to `wait` while another process
/// holds it), then serve as the holder; refused, keep the socket off and the
/// store closed, record the holder for Settings, and say so once.
#[cfg(target_os = "linux")]
async fn hold_then_serve(data_dir: PathBuf, wait: Duration) {
    let dir = data_dir.clone();
    let asked = tauri::async_runtime::spawn_blocking(move || take_lock_at(&dir, wait)).await;
    announce();
    match asked {
        Ok(None) => {}
        Ok(Some(sentence)) => {
            tracing::warn!(
                %sentence,
                "this keeper did not get the data directory's lock; its socket stays off and agent surfaces closed"
            );
            let _ = HELD.set(holder_named(&data_dir, &sentence));
        }
        Err(_) => {
            const NOT_ASKED: &str = "the data directory's lock was not asked for";
            tracing::error!("{NOT_ASKED}; the socket stays off and agent surfaces closed");
            let _ = HELD.set(NOT_ASKED.to_owned());
        }
    }
    match LOCK.get().cloned() {
        Some(lock) => serve(data_dir, lock).await,
        None => crate::a2ui_store::none_opens(),
    }
}

/// Linux: who holds the lock, as Settings names it — what the holder wrote
/// into the lock file (`keeper (the app), pid 4242`) when the refusal is a
/// held lock and the file says, else the refusal's own sentence.
#[cfg(target_os = "linux")]
fn holder_named(data_dir: &Path, sentence: &str) -> String {
    if sentence.starts_with("data_dir_locked") {
        if let Ok(written) =
            std::fs::read_to_string(data_dir.join(keeper_wire_api::lock::LOCK_FILE))
        {
            let written = written.trim();
            if !written.is_empty() {
                return written.to_owned();
            }
        }
    }
    sentence.to_owned()
}

/// Follow the switch for the rest of the run, on the app's async runtime.
/// macOS: when the lock `run()` asked for is not this process's, the socket
/// stays off and no store opens. Linux: the task asks for the lock first
/// (`hold_then_serve`), for up to ten seconds.
pub(crate) fn start(data_dir: PathBuf) {
    #[cfg(target_os = "macos")]
    {
        let Some(lock) = LOCK.get().cloned() else {
            crate::a2ui_store::none_opens();
            return;
        };
        tauri::async_runtime::spawn(serve(data_dir, lock));
    }
    #[cfg(target_os = "linux")]
    tauri::async_runtime::spawn(hold_then_serve(data_dir, LOCK_WAIT));
}

#[cfg(test)]
mod tests {
    mod surfaces_tests {
        use super::super::policy;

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

    /// E02.2: the shell's own wire task on Linux, end to end. Each test leans on
    /// the process's statics (the lock, the store), so each runs in its own
    /// process, as nextest runs them.
    #[cfg(target_os = "linux")]
    mod linux_tests {
        use std::io::{BufRead as _, BufReader, Write as _};
        use std::os::unix::fs::PermissionsExt as _;
        use std::path::{Path, PathBuf};
        use std::process::{Child, ChildStdin, Command, Stdio};
        use std::sync::mpsc;
        use std::time::{Duration, Instant};

        use serde_json::{json, Value};

        use super::super::{hold_then_serve, lock_holder, start};
        use crate::wire_ipc::{linked::set_in, WireSettingsChange};

        const SURFACES_REFUSED: &str =
            "REFUSED: this device does not let programs draw surfaces in keeper";

        /// Poll `done` every 50 ms for up to `within`.
        fn until(within: Duration, mut done: impl FnMut() -> bool) -> bool {
            let deadline = Instant::now() + within;
            while Instant::now() < deadline {
                if done() {
                    return true;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            done()
        }

        fn mode(path: &Path) -> u32 {
            std::fs::metadata(path)
                .expect("metadata")
                .permissions()
                .mode()
                & 0o777
        }

        /// E02-REQ-29: a second keeper (one the single-instance plugin did not
        /// end) is refused the lock at once, names its holder, keeps its socket
        /// off and its store closed, and its commands do not wait out their
        /// bound; Settings names the holder and changes none of its switches.
        #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
        async fn a_second_keeper_keeps_its_socket_off_and_its_store_closed() {
            const FIRST: &str = "keeper (the app), pid 4242";
            let t = tempfile::tempdir().expect("dir");
            let data = t.path().join("dev.tgorka.keeper");
            let keeper_wire_api::Admission::Held(_first) =
                keeper_wire_api::admit(&data, FIRST, Duration::ZERO)
            else {
                panic!("the first keeper takes the lock");
            };
            hold_then_serve(data.clone(), Duration::ZERO).await;
            assert_eq!(lock_holder().as_deref(), Some(FIRST));
            let asked = Instant::now();
            assert!(crate::a2ui_store::opened(Duration::from_secs(5))
                .await
                .is_none());
            assert!(
                asked.elapsed() < Duration::from_secs(1),
                "answered at once: {:?}",
                asked.elapsed()
            );
            assert!(crate::a2ui_store::get().is_none());
            assert!(
                !data.join("a2ui").exists(),
                "no store, no lock file of its own"
            );
            assert!(!data.join("wire").join("wire.sock").exists());

            let settings = crate::wire_ipc::linked::settings_in(&data).expect("the section reads");
            assert_eq!(settings.lock_holder.as_deref(), Some(FIRST));
            for change in [
                WireSettingsChange {
                    enabled: Some(true),
                    ..WireSettingsChange::default()
                },
                WireSettingsChange {
                    surfaces: Some(true),
                    ..WireSettingsChange::default()
                },
            ] {
                let refused = set_in(&data, change).expect_err("the holder's switches");
                assert!(refused.message.contains(FIRST), "{}", refused.message);
            }
            for key in ["wire.enabled", "wire.surfaces"] {
                assert_eq!(
                    keeper_core::registry::get_setting(&data, key).expect("read"),
                    None,
                    "{key}"
                );
            }
        }

        /// Neon review 1: while the start's task is still asking for the lock
        /// (up to ten seconds), this keeper is not the holder either: Settings
        /// says so, and no switch, reach list, write mode, vault or proposal
        /// decision is written through it.
        #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
        async fn a_keeper_still_asking_for_the_lock_changes_and_decides_nothing() {
            let t = tempfile::tempdir().expect("dir");
            let data = t.path().join("dev.tgorka.keeper");
            std::fs::create_dir(&data).expect("data dir");
            assert_eq!(
                super::super::held_elsewhere().as_deref(),
                Some(super::super::LOCK_PENDING)
            );
            assert_eq!(lock_holder().as_deref(), Some(super::super::LOCK_PENDING));
            for change in [
                WireSettingsChange {
                    enabled: Some(false),
                    ..WireSettingsChange::default()
                },
                WireSettingsChange {
                    surfaces: Some(true),
                    ..WireSettingsChange::default()
                },
                WireSettingsChange {
                    writes: Some("apply".to_owned()),
                    ..WireSettingsChange::default()
                },
                WireSettingsChange {
                    vaults: Some(Vec::new()),
                    ..WireSettingsChange::default()
                },
            ] {
                let refused = set_in(&data, change).expect_err("not the holder yet");
                assert!(
                    refused.message.contains(super::super::LOCK_PENDING),
                    "{}",
                    refused.message
                );
            }
            for key in [
                "wire.enabled",
                "wire.surfaces",
                "wire.writes",
                "wire.vaults",
            ] {
                assert_eq!(
                    keeper_core::registry::get_setting(&data, key).expect("read"),
                    None,
                    "{key}"
                );
            }
            let decided = crate::wire_ipc::linked::decide(
                "01J00000000000000000000000".to_owned(),
                "1".to_owned(),
                "approve".to_owned(),
            )
            .await
            .expect_err("not the holder yet");
            assert!(
                decided.message.contains(super::super::LOCK_PENDING),
                "{}",
                decided.message
            );
        }

        /// Neon review 2: a data directory an earlier build created under a
        /// `0002` umask (`0775`) is refused by the lock as unsafe for good;
        /// `prepare_data_dir` (first in `run()`) takes the group and other write
        /// bits off, and creates a missing one `0700`, so the lock is admitted.
        #[test]
        fn the_data_dir_is_made_private_before_the_lock_is_asked_for() {
            let t = tempfile::tempdir().expect("dir");
            let loose = t.path().join("loose");
            std::fs::create_dir(&loose).expect("dir");
            std::fs::set_permissions(&loose, std::fs::Permissions::from_mode(0o775)).expect("0775");
            assert!(matches!(
                keeper_wire_api::admit(&loose, "probe", Duration::ZERO),
                keeper_wire_api::Admission::Refused(ref s) if s.starts_with("data_dir_unsafe")
            ));
            let said = super::super::prepare_data_dir_at(&loose).expect("it says what it changed");
            assert!(said.contains("now 755"), "{said}");
            assert_eq!(mode(&loose), 0o755);
            assert!(matches!(
                keeper_wire_api::admit(&loose, "probe", Duration::ZERO),
                keeper_wire_api::Admission::Held(_)
            ));

            let missing = t.path().join("share").join("dev.tgorka.keeper");
            assert!(super::super::prepare_data_dir_at(&missing).is_none());
            assert_eq!(mode(&missing), 0o700);
            assert!(
                super::super::prepare_data_dir_at(&missing).is_none(),
                "already private"
            );
        }

        /// The keeper-cli binary the test drives: `KEEPER_CLI_BIN`, else the one
        /// built in the profile directory this test binary lies under
        /// (`target/<profile>/keeper-cli`, whether the test binary is in
        /// `deps/` or in a build directory below the profile).
        fn keeper_cli() -> PathBuf {
            if let Some(bin) = std::env::var_os("KEEPER_CLI_BIN") {
                return PathBuf::from(bin);
            }
            let exe = std::env::current_exe().expect("the test binary");
            exe.ancestors()
                .skip(1)
                .map(|dir| dir.join("keeper-cli"))
                .find(|bin| bin.is_file())
                .unwrap_or_else(|| {
                    panic!(
                        "no keeper-cli above {}; build keeper-cli first: cargo build -p keeper-cli",
                        exe.display()
                    )
                })
        }

        /// `keeper-cli mcp` on stdio, newline-delimited JSON-RPC.
        struct Mcp {
            child: Child,
            stdin: ChildStdin,
            lines: mpsc::Receiver<String>,
            next: u64,
        }

        impl Mcp {
            fn spawn(home: &Path) -> Self {
                let mut child = Command::new(keeper_cli())
                    .arg("mcp")
                    .env_clear()
                    .env("HOME", home)
                    .env("XDG_DATA_HOME", home)
                    .env("PATH", std::env::var_os("PATH").unwrap_or_default())
                    // Not on the door's list: the door clears its environment by
                    // running itself again, and `HOME`/`XDG_DATA_HOME` must survive
                    // that re-exec for it to find the socket (Neon review 3).
                    .env("KEEPER_E2E_NOT_KEPT", "a value the door must drop")
                    .stdin(Stdio::piped())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::null())
                    .spawn()
                    .expect("keeper-cli mcp starts");
                let stdin = child.stdin.take().expect("stdin");
                let stdout = child.stdout.take().expect("stdout");
                let (tx, lines) = mpsc::channel();
                std::thread::spawn(move || {
                    for line in BufReader::new(stdout).lines() {
                        let Ok(line) = line else { return };
                        if tx.send(line).is_err() {
                            return;
                        }
                    }
                });
                Self {
                    child,
                    stdin,
                    lines,
                    next: 1,
                }
            }

            fn send(&mut self, message: &Value) {
                writeln!(self.stdin, "{message}").expect("write");
                self.stdin.flush().expect("flush");
            }

            /// A request and its answer, read by id within ten seconds.
            fn request(&mut self, method: &str, params: Value) -> Value {
                let id = self.next;
                self.next += 1;
                self.send(&json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}));
                let deadline = Instant::now() + Duration::from_secs(10);
                loop {
                    let left = deadline.saturating_duration_since(Instant::now());
                    let line = self
                        .lines
                        .recv_timeout(left)
                        .unwrap_or_else(|_| panic!("no answer to {method} in 10 s"));
                    let Ok(message) = serde_json::from_str::<Value>(&line) else {
                        continue;
                    };
                    if message["id"] == json!(id) {
                        assert!(message.get("error").is_none(), "{method}: {message}");
                        return message["result"].clone();
                    }
                }
            }

            fn call(&mut self, operation: &str, arguments: Value) -> Value {
                self.request(
                    "tools/call",
                    json!({"name": "call_operation",
                       "arguments": {"operation": operation, "arguments": arguments,
                                     "detail": "full"}}),
                )
            }
        }

        impl Drop for Mcp {
            fn drop(&mut self) {
                let _ = self.child.kill();
                let _ = self.child.wait();
            }
        }

        fn text(result: &Value) -> String {
            result["content"][0]["text"]
                .as_str()
                .unwrap_or_default()
                .to_owned()
        }

        fn failed(result: &Value) -> bool {
            result["isError"] == json!(true)
        }

        /// The first accepted C3 vector's upsert (`syncular/a2ui.vectors.json`),
        /// under `surface_id`.
        fn upsert(surface_id: &str) -> Value {
            let vectors: Value =
                serde_json::from_str(include_str!("../../../../syncular/a2ui.vectors.json"))
                    .expect("the vectors file");
            let mut input = vectors["groups"]["C3"]["accept"][0]["steps"][0]["input"].clone();
            input["surface_id"] = Value::from(surface_id);
            input
        }

        /// E02-REQ-28, E02-REQ-30, E02-REQ-31, E02-REQ-32, E02-REQ-36,
        /// E02-REQ-37: the shell's own task takes the lock and opens the one
        /// store under it (no store lock file of its own); the Settings setter
        /// switches the socket and surfaces on; a spawned `keeper-cli mcp`, with
        /// the app's data directory from `HOME`/`XDG_DATA_HOME`, draws, patches
        /// and reads a surface through `<data dir>/wire/wire.sock`; and once the
        /// switch goes off the next patch is refused.
        #[test]
        fn keeper_cli_mcp_draws_through_the_shells_own_socket() {
            let t = tempfile::tempdir().expect("dir");
            std::fs::set_permissions(t.path(), std::fs::Permissions::from_mode(0o700))
                .expect("private");
            let data = t.path().join("dev.tgorka.keeper");
            start(data.clone());
            assert!(
                until(Duration::from_secs(15), || lock_holder().is_none()),
                "the task takes the lock: {:?}",
                lock_holder()
            );
            assert!(data.join(keeper_wire_api::lock::LOCK_FILE).exists());
            assert!(
                until(Duration::from_secs(15), || crate::a2ui_store::get()
                    .is_some()),
                "the store opens under the lock"
            );
            assert!(!data.join("a2ui").join("a2ui.db.lock").exists());
            // Off until switched on (MA/AD-4): a second of switch polls serves
            // nothing (Neon review 3).
            let socket = data.join("wire").join("wire.sock");
            std::thread::sleep(Duration::from_secs(1));
            assert!(!socket.exists(), "the socket is off by default");

            let settings = set_in(
                &data,
                WireSettingsChange {
                    enabled: Some(true),
                    surfaces: Some(true),
                    ..WireSettingsChange::default()
                },
            )
            .expect("the Settings setter");
            assert!(settings.enabled && settings.surfaces);
            assert_eq!(settings.lock_holder, None);
            assert!(
                until(Duration::from_secs(15), || socket.exists()),
                "the socket serves"
            );
            assert_eq!(mode(&data.join("wire")), 0o700);
            assert_eq!(mode(&socket), 0o600);

            let mut mcp = Mcp::spawn(t.path());
            mcp.request(
                "initialize",
                json!({"protocolVersion": "2025-11-25", "capabilities": {},
                   "clientInfo": {"name": "keeper-linux-test", "version": "0"}}),
            );
            mcp.send(&json!({"jsonrpc": "2.0", "method": "notifications/initialized"}));

            let created = mcp.call("a2ui.surface_upsert", upsert("linux_1"));
            assert!(!failed(&created), "{}", text(&created));
            let token = created["structuredContent"]["result"]["owner_token"]
                .as_str()
                .unwrap_or_else(|| panic!("an owner token: {created}"))
                .to_owned();
            let patch = json!({"surface_id": "linux_1", "owner_token": token,
                           "patches": [{"path": "/state/title", "value": "nixarchy"}]});
            // A token that is not the owner's reaches nothing (A2UI/AD-9), through
            // the shell's own composition (Neon review 3).
            let stranger = mcp.call(
                "a2ui.state_patch",
                json!({"surface_id": "linux_1", "owner_token": "0".repeat(64),
                   "patches": [{"path": "/state/title", "value": "taken"}]}),
            );
            assert!(failed(&stranger), "{stranger}");
            assert!(
                text(&stranger).starts_with("NOT_FOUND"),
                "{}",
                text(&stranger)
            );
            let patched = mcp.call("a2ui.state_patch", patch.clone());
            assert!(!failed(&patched), "{}", text(&patched));
            let read = mcp.call(
                "a2ui.state_get",
                json!({"surface_id": "linux_1", "owner_token": token, "path": "/state/title"}),
            );
            assert!(!failed(&read), "{}", text(&read));
            assert_eq!(
                read["structuredContent"]["result"]["value"], "nixarchy",
                "{read}"
            );

            set_in(
                &data,
                WireSettingsChange {
                    surfaces: Some(false),
                    ..WireSettingsChange::default()
                },
            )
            .expect("the Settings setter");
            let refused = mcp.call("a2ui.state_patch", patch);
            assert!(failed(&refused), "{refused}");
            assert_eq!(text(&refused), SURFACES_REFUSED);
        }
    }
}
