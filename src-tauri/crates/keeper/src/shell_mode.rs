//! keeper's window as `keeperd`'s client (KD/AD-1, KD/AD-5, KD/AD-7,
//! KD/AD-18; story E02 S3), on macOS and Linux.
//!
//! A process started with `KEEPER_SHELL_FD` ([`crate::shell_fd::adopt`]) is
//! the shell: it holds `<data dir>/shell.lock` (never `keeper.lock`), opens
//! only the stores the ownership manifest names `shell`, composes its core
//! with no A2UI store, no `wire/state.db` and no agents server (story E05
//! S1, D-1: `keeperd` holds the replicas and binds the domains' modules;
//! the window binds `notes` alone, over its vaults), and attaches over the pair
//! ([`keeper_daemon::attach::ShellChannel`]): the webview's `core_*`
//! commands and Settings travel over it as `Caller::Local`, and `keeperd`
//! relays its hosted modules' calls back here, run with the caller it names
//! ([`keeper_runtime::LocalDispatcher::relayed`]). A catalogue that differs
//! from `keeperd`'s refuses the attach and offers to restart keeper's
//! background service (E02-REQ-18). When the pair closes, the app exits;
//! `keeperd` starts a fresh window at the next launch (decision (d)).
//!
//! Any other process hosts the core itself (embedded), as before this
//! story, but answers Settings with which process hosts it: `embedded`, or
//! `embedded_fallback` when the launcher embedded because keeper's
//! background service did not answer (E02-REQ-19).

use std::os::fd::OwnedFd;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::Duration;

use keeper_daemon::attach::{AttachRefusal, AttachReport, RelayHost, ShellChannel};
use keeper_daemon::manifest::{Hosting as ModuleHosting, MODULES};
use keeper_daemon::HostState;
use keeper_runtime::Relayed;
use keeper_runtime_api::{BoxFuture, BoxStream, Reply};
use keeper_wire_api::DataLock;
use tauri::AppHandle;

/// Which process hosts keeper's core, as `run` decided before the app was
/// built.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Hosting {
    /// This app, under `keeper.lock` (`embedded`, or `embedded_fallback`).
    Embedded(HostState),
    /// `keeperd`: this app is its window.
    Shell,
}

static HOSTING: OnceLock<Hosting> = OnceLock::new();

/// The shell's lock, held for the whole run (KD/AD-4).
static SHELL_LOCK: OnceLock<DataLock> = OnceLock::new();

/// The pair end `main` adopted, until the attach takes it.
static PAIR: Mutex<Option<OwnedFd>> = Mutex::new(None);

/// The channel to `keeperd`, once attached.
static CHANNEL: OnceLock<Arc<ShellChannel>> = OnceLock::new();

/// Derived-key handles held by a protected `Mode::Shell` window so they are
/// wiped immediately when `keeperd`'s pair closes or the window exits.
static PROTECTION_HANDLES: OnceLock<(keeper_keyed::Keyed, Arc<keeper_sealed::SealedPort>)> =
    OnceLock::new();

/// Record the unlocked `keeper-keyed` and `keeper-sealed` handles for this
/// protected shell process so [`wipe_protection_keys`] locks both on exit.
#[cfg(target_os = "linux")]
pub(crate) fn store_protection_handles(
    keyed: keeper_keyed::Keyed,
    sealed: Arc<keeper_sealed::SealedPort>,
) {
    let _ = PROTECTION_HANDLES.set((keyed, sealed));
}

/// Wipe derived database and sealing keys held by this shell process
/// (idempotent; no-op in `Never` mode).
pub(crate) fn wipe_protection_keys() {
    if let Some((keyed, sealed)) = PROTECTION_HANDLES.get() {
        let _ = sealed.lock(Duration::from_secs(5));
        keyed.lock();
    }
}

/// Set once the attach has settled (attached or refused).
static SETTLED: std::sync::LazyLock<tokio::sync::watch::Sender<bool>> =
    std::sync::LazyLock::new(|| tokio::sync::watch::Sender::new(false));

/// The last `agents.server_url` sent to `keeperd`.
static SENT_SERVER: Mutex<Option<Option<String>>> = Mutex::new(None);

/// Safety fallback interval when no explicit change notification arrives.
const REPORT_FALLBACK: Duration = Duration::from_secs(60);

/// Wakes [`follow_report`] whenever the window's vaults, drives or settings
/// mirror change.
static REPORT_NOTIFY: std::sync::LazyLock<tokio::sync::Notify> =
    std::sync::LazyLock::new(tokio::sync::Notify::new);

/// Notify the attached shell report loop that hosted vaults or mirrored
/// settings changed.
pub(crate) fn notify_report() {
    REPORT_NOTIFY.notify_one();
}

/// How long the attach waits for the first binding to this device's domains
/// (the agents server's start), so the first report names them.
const BIND_WAIT: Duration = Duration::from_secs(30);

/// How often a window that waits for its domains looks whether keeperd is still there.
const CLOSED_LOOK: Duration = Duration::from_millis(200);

/// This process's hosting: `Embedded(Embedded)` unless `run` said
/// otherwise.
pub(crate) fn hosting() -> Hosting {
    HOSTING
        .get()
        .copied()
        .unwrap_or(Hosting::Embedded(HostState::Embedded))
}

/// Whether this process is `keeperd`'s window.
pub(crate) fn is_shell() -> bool {
    hosting() == Hosting::Shell
}

/// Make this test process keeperd's window, with no pair: nextest runs each
/// test in a process of its own, so no other test sees it.
#[cfg(test)]
pub(crate) fn act_as_shell_for_test() {
    let _ = HOSTING.set(Hosting::Shell);
}

/// Make this test process keeperd's window attached over `channel` (a
/// real pair to a real keeperd), as [`act_as_shell_for_test`] does.
#[cfg(test)]
pub(crate) fn attached_for_test(channel: Arc<ShellChannel>) {
    let _ = HOSTING.set(Hosting::Shell);
    let _ = CHANNEL.set(channel);
    SETTLED.send_replace(true);
}

/// How long the embedded app waits for a window of keeperd's that is still
/// closing to release `shell.lock`.
const SHELL_LOCK_WAIT: Duration = Duration::from_secs(5);

/// The embedded app's hosting (`embedded` or `embedded_fallback`), set once
/// before the core starts.
pub(crate) fn embed(host: HostState) {
    let _ = HOSTING.set(Hosting::Embedded(host));
}

/// The embedded app holds `shell.lock` for the process's life (INV-1), and
/// only once it holds `keeper.lock` or that lock proved unsupported here
/// (security review HIGH 2 and its re-check): a window keeperd started,
/// still closing after keeperd died, keeps `keeper.db` open until it
/// releases it. Waits up to five seconds for such a window; `Err` (exit 3)
/// when it still holds it. A process that found another app holding
/// `keeper.lock` never calls this. See [`shell_lock_for_app`].
pub(crate) fn hold_shell_lock(data_dir: &Path) -> Result<(), String> {
    if SHELL_LOCK.get().is_some() {
        return Ok(());
    }
    let holder = format!("keeper (the app), pid {}", std::process::id());
    let data_lock = crate::wire::holds_lock();
    if let Some(lock) = shell_lock_for_app(data_dir, &holder, SHELL_LOCK_WAIT, data_lock)? {
        let _ = SHELL_LOCK.set(lock);
    }
    Ok(())
}

/// `shell.lock` for the embedded app: `Ok(Some)` held; `Ok(None)` another
/// app holds it while this one holds no `keeper.lock` (`data_lock` false:
/// it proved unsupported, so a second app goes on the app's own path, which
/// the single-instance plugin answers), or the lock cannot be asked for on
/// this file system (logged, as the data lock's own policy). The holder of
/// `keeper.lock` never yields `shell.lock` to another app: it waits for it
/// as for a closing window;
/// `Ok(None)` too, logged, when the lock file cannot be opened
/// (`LockError::Io`: `admit`'s policy, so a broken lock file never exits
/// the app after its window is built); `Err` a window still holding it after
/// `wait`, or an unsafe directory (security review MED 3: never skipped in
/// silence). A data directory that
/// does not exist yet (a fresh install) is made, private, once, and asked
/// again.
pub(crate) fn shell_lock_for_app(
    data_dir: &Path,
    holder: &str,
    wait: Duration,
    data_lock: bool,
) -> Result<Option<DataLock>, String> {
    use keeper_wire_api::LockError;
    let until = std::time::Instant::now() + wait;
    let mut made = false;
    loop {
        match DataLock::acquire_shell(data_dir, holder) {
            Ok(lock) => return Ok(Some(lock)),
            Err(LockError::Held { holder, .. })
                if !data_lock && holder.starts_with("keeper (the app)") =>
            {
                return Ok(None);
            }
            Err(error @ LockError::Held { .. }) => {
                if std::time::Instant::now() >= until {
                    return Err(format!(
                        "keeper's window is still closing and holds this data directory: {error}"
                    ));
                }
                std::thread::sleep(keeper_wire_api::lock::RETRY_EVERY);
            }
            Err(error @ LockError::Unsupported { .. }) => {
                tracing::warn!(%error, "shell.lock cannot be asked for here; the data lock's policy holds");
                return Ok(None);
            }
            Err(error) if !made && !data_dir.exists() => {
                made = true;
                tracing::info!(%error, "the data directory does not exist yet; it is made private");
                if let Some(done) = crate::wire::prepare_data_dir_at(data_dir) {
                    return Err(format!("keeper's data directory: {done}"));
                }
            }
            // A broken lock file (a directory or a link in its place, no
            // permission to open it): `keeper_wire_api::admit`'s policy for
            // `keeper.lock` — it never locks the person out of keeper. Said,
            // never silent (security review MED 3), and the app goes on
            // without `shell.lock` instead of exiting after its window exists.
            Err(error @ LockError::Io { .. }) => {
                tracing::warn!(
                    %error,
                    "shell.lock cannot be opened; keeper goes on without it, as with its data lock"
                );
                return Ok(None);
            }
            Err(error) => {
                return Err(format!("keeper cannot hold its window's lock: {error}"));
            }
        }
    }
}

/// Why the shell did not start.
#[derive(Debug)]
pub(crate) enum EnterError {
    /// `shell.lock` is held: another window is attached (exit 3).
    Held(String),
    /// Anything else about the data directory (exit 1).
    Other(String),
}

/// Become `keeperd`'s window: take `shell.lock` before anything opens the
/// data directory, and keep the pair end for the attach.
pub(crate) fn enter(data_dir: &Path, pair: OwnedFd) -> Result<(), EnterError> {
    let lock = shell_lock_for_window(data_dir)?;
    let _ = SHELL_LOCK.set(lock);
    *PAIR.lock().unwrap_or_else(PoisonError::into_inner) = Some(pair);
    let _ = HOSTING.set(Hosting::Shell);
    Ok(())
}

/// `shell.lock` for keeperd's window: held, or why not (another window
/// holds it: exit 3).
pub(crate) fn shell_lock_for_window(data_dir: &Path) -> Result<DataLock, EnterError> {
    let holder = format!("keeper (the shell), pid {}", std::process::id());
    DataLock::acquire_shell(data_dir, &holder).map_err(|error| match error {
        keeper_wire_api::LockError::Held { .. } => EnterError::Held(error.to_string()),
        other => EnterError::Other(other.to_string()),
    })
}

/// The channel to `keeperd`, once attached.
pub(crate) fn channel() -> Option<Arc<ShellChannel>> {
    CHANNEL.get().cloned()
}

/// The channel, waiting up to `wait` for the attach to settle.
pub(crate) async fn ready(wait: Duration) -> Option<Arc<ShellChannel>> {
    if let Some(channel) = channel() {
        return Some(channel);
    }
    let mut settled = SETTLED.subscribe();
    let _ = tokio::time::timeout(wait, settled.wait_for(|done| *done)).await;
    channel()
}

/// The service manager's command for keeper's background service
/// (`start` or `restart`): `systemctl --user` on Linux, `launchctl
/// kickstart` on macOS. Its failure is logged; the callers handle a
/// `keeperd` that did not come.
pub(crate) fn service_manager(restart: bool) {
    #[cfg(target_os = "linux")]
    let (program, args): (&str, Vec<String>) = (
        "systemctl",
        // `--no-block`: queue the job and return, so the launcher's own
        // five-second wait bounds the start (E02-REQ-19).
        vec![
            "--user".to_owned(),
            "--no-block".to_owned(),
            if restart { "restart" } else { "start" }.to_owned(),
            "keeperd.service".to_owned(),
        ],
    );
    #[cfg(target_os = "macos")]
    let (program, args): (&str, Vec<String>) = {
        let uid = keeper_wire_api::place::effective_uid();
        let mut args = vec!["kickstart".to_owned()];
        if restart {
            args.push("-k".to_owned());
        }
        args.push(format!("gui/{uid}/dev.tgorka.keeperd"));
        ("launchctl", args)
    };
    match std::process::Command::new(program)
        .args(&args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
    {
        Ok(status) if status.success() => {
            tracing::info!(
                program,
                ?args,
                "keeper's background service was asked to start"
            );
        }
        Ok(status) => {
            tracing::warn!(program, ?args, %status, "the service manager did not start keeper's background service");
        }
        Err(error) => {
            tracing::warn!(program, ?args, %error, "the service manager could not be run");
        }
    }
}

/// The shell-hosted modules of the manifest this runtime lists.
fn hosted_modules(runtime: &keeper_runtime::Runtime) -> Vec<String> {
    let listed: Vec<String> = runtime.modules().into_iter().map(|(id, _)| id).collect();
    MODULES
        .iter()
        .filter(|(id, hosting)| *hosting == ModuleHosting::Shell && listed.iter().any(|m| m == id))
        .map(|(id, _)| (*id).to_owned())
        .collect()
}

/// What the shell reports: its hosted modules (`notes`), its vaults,
/// `agents.server_url`, and the agents server's settings (story E05 S2). No domain: `keeperd` holds them since story E05 S1
/// (D-1), and the window opens no replica.
fn report(data_dir: &Path, runtime: &keeper_runtime::Runtime) -> AttachReport {
    let all_vaults = crate::notes_vault::vaults();
    let vault_default_templates = all_vaults
        .iter()
        .filter_map(|vault| {
            let tpl = vault
                .config
                .default_template
                .as_deref()
                .map(str::trim)
                .filter(|tpl| !tpl.is_empty())?;
            Some((vault.id.clone(), tpl.to_owned()))
        })
        .collect();
    AttachReport {
        modules: hosted_modules(runtime),
        domains: Vec::new(),
        vaults: all_vaults.into_iter().map(|vault| vault.id).collect(),
        vault_default_templates,
        server_url: server_url(data_dir),
    }
}

fn server_url(data_dir: &Path) -> Option<String> {
    keeper_core::registry::get_agents_server_url(data_dir)
        .ok()
        .flatten()
        .filter(|url| !url.trim().is_empty())
}

/// `agents.server_url` changed (Settings set, forgot or paired): `keeperd`'s
/// mirror follows (E02-REQ-31). Nothing when not attached, or unchanged.
pub(crate) fn mirror_server_url() {
    let Some(channel) = channel() else {
        return;
    };
    let Ok(data_dir) = keeper_core::platform::Platform::data_dir(&crate::ipc::DesktopPlatform)
    else {
        return;
    };
    let value = server_url(&data_dir);
    let mut sent = SENT_SERVER.lock().unwrap_or_else(PoisonError::into_inner);
    if sent.as_ref() == Some(&value) {
        return;
    }
    channel.server_url(value.clone());
    *sent = Some(value);
    notify_report();
}

/// What runs `keeperd`'s relays in this window.
struct Window {
    app: AppHandle,
}

impl RelayHost for Window {
    fn close_facts(&self) -> keeper_daemon::shell::WindowFacts {
        crate::daemon_shell::window_facts(&self.app)
    }

    fn relayed_call(
        &self,
        caller: Relayed,
        operation: String,
        input: serde_json::Value,
    ) -> BoxFuture<'static, Reply> {
        Box::pin(async move {
            let Some(local) = crate::shell_registry::local() else {
                return Err(keeper_daemon::shell::window_closed());
            };
            if matches!(caller, Relayed::Wire(_)) {
                if let (Ok(core), Some(channel)) = (crate::shell_registry::core(), channel()) {
                    core.set_ticked_vaults(keeperds_vaults(&channel).await);
                }
            }
            local.relayed(caller, &operation, input).await
        })
    }

    fn relayed_watch(
        &self,
        caller: Relayed,
        operation: String,
        input: serde_json::Value,
    ) -> BoxStream<'static, Reply> {
        match crate::shell_registry::local() {
            Some(local) => local.relayed_watch(caller, &operation, input),
            None => keeper_runtime_api::stream_error(keeper_daemon::shell::window_closed()),
        }
    }

    fn open_window(&self, link: Option<String>) -> BoxFuture<'static, Result<(), ()>> {
        Box::pin(crate::wire_open::show(self.app.clone(), link))
    }

    fn window_show(
        &self,
        event: keeper_daemon_api::WindowShowEvent,
    ) -> BoxFuture<'static, Result<(), ()>> {
        Box::pin(crate::wire_open::show_event(self.app.clone(), event))
    }
}

/// The catalogue digest of this build, as `keeperd`'s `hello` names its
/// own.
fn own_digest() -> String {
    keeper_daemon::info(String::new(), Vec::new(), Vec::new()).snapshot_digest
}

/// Attach to `keeperd` once the agents server has started (`setup`, after
/// `hq_ipc::init`): bind the domains' modules live, report, attach, and
/// follow the pair until it closes (then the app exits).
pub(crate) fn attach(app: AppHandle, data_dir: PathBuf) {
    tauri::async_runtime::spawn(async move {
        let attached = attach_now(&app, &data_dir).await;
        SETTLED.send_replace(true);
        match attached {
            Ok(channel) => {
                channel.closed().await;
                wipe_protection_keys();
                // Said in the log by the stop itself, once its deadline stands.
                crate::quitting::by_system(&app, "the background service stopped");
            }
            Err(AttachRefusal::Digest { ours, theirs }) => {
                wipe_protection_keys();
                tracing::warn!(target: "keeper::shell", %ours, %theirs, "keeper's background service runs a different version of keeper; the window does not attach");
                crate::launch::offer_restart(
                    &app,
                    "keeper's background service runs a different version of keeper.",
                    // Only once keeper really goes: the person may be asked, and stay.
                    crate::quitting::then_restart_service,
                );
            }
            Err(error) => {
                wipe_protection_keys();
                crate::quitting::by_system(
                    &app,
                    "the background service does not take this window",
                );
                tracing::error!(target: "keeper::shell", %error, "keeper's window could not attach to keeper's background service");
            }
        }
    });
}

/// Whether the window's domains are bound in time.
async fn binds(core: &Arc<keeper_daemon::Core>) -> bool {
    #[cfg(debug_assertions)]
    if crate::quitting::stalls("bind") {
        tokio::time::sleep(BIND_WAIT).await;
    }
    core.bound(BIND_WAIT).await
}

/// The other end of `stream` is closed. keeperd may stop while its window still starts,
/// and waits for it then.
async fn closed(stream: &tokio::net::UnixStream) {
    while !is_closed(stream) {
        tokio::time::sleep(CLOSED_LOOK).await;
    }
}

/// Asked of the channel and not read from it: what keeperd wrote last may still lie there
/// before its end, and nobody reads it any more.
#[cfg(not(target_os = "macos"))]
fn is_closed(stream: impl std::os::fd::AsFd) -> bool {
    use rustix::event::{poll, PollFd, PollFlags, Timespec};
    let now = Timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    // A hang-up is told whether it is asked for or not.
    let mut end = [PollFd::new(&stream, PollFlags::empty())];
    match poll(&mut end, Some(&now)) {
        Ok(_) => end[0]
            .revents()
            .intersects(PollFlags::HUP | PollFlags::ERR | PollFlags::NVAL),
        Err(error) => error != rustix::io::Errno::INTR,
    }
}

/// Asked of the channel and not read from it: what keeperd wrote last may still lie there
/// before its end, and nobody reads it any more.
///
/// On macOS, `poll` with an empty event mask misses `POLLHUP` when unread bytes remain
/// in the receive buffer; `kqueue`'s `EVFILT_READ` reports `EV_EOF` as soon as the peer
/// has closed (`SS_CANTRCVMORE`), even behind unread bytes, without consuming them.
/// Audited function-level `#[allow(unsafe_code)]`
/// (`docs/constraints-and-limitations.md`, *Audited unsafe FFI*).
#[cfg(target_os = "macos")]
#[allow(unsafe_code)]
fn is_closed(stream: impl std::os::fd::AsFd) -> bool {
    use std::mem::MaybeUninit;
    use std::os::fd::AsRawFd as _;

    use rustix::event::kqueue::{kevent, kqueue, Event, EventFilter, EventFlags};
    use rustix::io::Errno;

    fn is_transient(error: Errno) -> bool {
        matches!(error, Errno::INTR | Errno::NOMEM | Errno::AGAIN)
    }

    // Do not report the peer closed when allocating the probe kqueue fails under
    // transient fd/memory pressure (e.g. EMFILE/ENFILE/ENOMEM/EINTR).
    let Ok(kq) = kqueue() else {
        return false;
    };
    let change = [Event::new(
        EventFilter::Read(stream.as_fd().as_raw_fd()),
        EventFlags::ADD | EventFlags::ONESHOT,
        std::ptr::null_mut(),
    )];
    let mut out = [MaybeUninit::<Event>::uninit(); 1];
    // SAFETY: `kevent` requires every file descriptor named in `change` to remain valid
    // for the lifetime of `kq`. `stream` is borrowed via `AsFd` for this whole call, and
    // `kq` is a local `OwnedFd` dropped before `is_closed` returns.
    match unsafe { kevent(&kq, &change, &mut out, Some(Duration::ZERO)) } {
        Ok((ready, _)) => ready.iter().any(|event| {
            let flags = event.flags();
            if flags.contains(EventFlags::EOF) {
                return true;
            }
            if flags.contains(EventFlags::ERROR) {
                return match i32::try_from(event.data()) {
                    Ok(0) => false,
                    Ok(raw) => !is_transient(Errno::from_raw_os_error(raw)),
                    Err(_) => true,
                };
            }
            false
        }),
        Err(error) => !is_transient(error),
    }
}

async fn attach_now(app: &AppHandle, data_dir: &Path) -> Result<Arc<ShellChannel>, AttachRefusal> {
    let pair = PAIR
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .take()
        .ok_or_else(|| AttachRefusal::Protocol("no pair end to attach with".into()))?;
    let stream = std::os::unix::net::UnixStream::from(pair);
    stream.set_nonblocking(true).map_err(AttachRefusal::Io)?;
    let stream = tokio::net::UnixStream::from_std(stream).map_err(AttachRefusal::Io)?;
    let core = crate::shell_registry::core()
        .map_err(|error| AttachRefusal::Protocol(error.to_string()))?;
    // The window's list, bound as the embedded app binds it
    // (`keeper_daemon::Core::follow_domains`) with no agents server here:
    // `notes`, over this window's vaults, is what keeperd relays. The
    // process's end stops it.
    let (quit, watching) = tokio::sync::watch::channel(false);
    std::mem::forget(quit);
    tauri::async_runtime::spawn(Arc::clone(&core).follow_domains(
        data_dir.to_path_buf(),
        crate::daemon_shell::ports(),
        watching,
    ));
    let bound = tokio::select! {
        bound = binds(&core) => bound,
        () = closed(&stream) => {
            return Err(AttachRefusal::Protocol("the pair closed before the window attached".into()));
        }
    };
    if !bound {
        tracing::warn!(target: "keeper::shell", "keeper's window attaches before its domains were bound");
    }
    let first = report(data_dir, &core.runtime());
    *SENT_SERVER.lock().unwrap_or_else(PoisonError::into_inner) = Some(first.server_url.clone());
    let window = Arc::new(Window { app: app.clone() });
    let channel =
        Arc::new(ShellChannel::connect(stream, &own_digest(), first.clone(), window).await?);
    let _ = CHANNEL.set(Arc::clone(&channel));
    tracing::info!(target: "keeper::shell", modules = ?first.modules, "keeper's window attached to keeper's background service");
    crate::hq_ipc::account_changed();
    // The ticked vaults are keeperd's: the notes keeperd relays reach its
    // ticked vaults this window holds. The domains, and their graph, are
    // keeperd's own (story E05 S1).
    core.set_ticked_vaults(keeperds_vaults(&channel).await);
    // keeperd's held drives (0.14.1 S1): every path reader of the window
    // (`files_drives::held`) reads them, kept current while attached. Any
    // change to the list kept, whoever reads it (this first read, the
    // stream, a save's confirmation, a forget), rescans the notes vaults,
    // the session zones and the recordings: `notes_vault::start`,
    // `sessions_root::start` and `ipc::recover_orphaned_recordings` ran
    // before the first list arrived.
    let rescan = app.clone();
    crate::files_drives::daemon::keeperds::on_change(move || {
        crate::notes_vault::refresh(&rescan);
        crate::sessions_root::refresh(&rescan);
        crate::ipc::recordings_drives_changed(&rescan);
        notify_report();
    });
    if let Err(error) = crate::files_drives::daemon::refresh_held().await {
        tracing::warn!(target: "keeper::shell", message = %error.message, "keeper's background service did not list its drives");
    }
    crate::files_drives::daemon::follow_held();
    follow_drive_settings(app.clone());
    follow_report(Arc::clone(&channel), data_dir.to_path_buf(), first);
    if agents_probe() {
        tauri::async_runtime::spawn(probe_agents());
    }
    Ok(channel)
}

/// Mirror `keeperd`'s resolved `settings/keeper.toml` layer into the window's
/// own `keeper_core::config` slot (Home 4.4): every setting the window reads
/// and Settings' source list stay in sync with `keeperd` live.
fn follow_drive_settings(app: AppHandle) {
    use tauri::Emitter as _;
    tauri::async_runtime::spawn(async move {
        let result = crate::relay::subscribe(
            "drive_settings",
            serde_json::json!({}),
            move |value| {
                match serde_json::from_value::<Option<keeper_core::config::DriveLayers>>(value) {
                    Ok(layers) => {
                        keeper_core::config::install_drive_layers(layers);
                        let _ = app.emit(crate::hq_ipc::CONFIG_LAYERS_CHANGED_EVENT, ());
                    }
                    Err(error) => {
                        tracing::warn!(
                            target: "keeper::shell",
                            %error,
                            "could not read drive_settings snapshot from keeper's background service"
                        );
                    }
                }
                true
            },
        )
        .await;
        if let Err(error) = result {
            tracing::warn!(
                target: "keeper::shell",
                message = %error.message,
                "could not subscribe to drive_settings from keeper's background service"
            );
        }
    });
}

/// A debug build's seam (`KEEPER_TEST_AGENTS_PROBE=1`, story E05 S2): once
/// attached, the window runs the daemon-mode relay of the Agents window's
/// first reads — `agents_choices`, then the first batch of
/// `agents_sessions` — and logs `agents probe: rows=<n>` (target
/// `keeper::shell`), so an end-to-end test proves the Agents window answers
/// from keeperd's agents server. A release build has no such seam.
#[cfg(debug_assertions)]
fn agents_probe() -> bool {
    std::env::var_os("KEEPER_TEST_AGENTS_PROBE").is_some_and(|value| value == "1")
}

#[cfg(not(debug_assertions))]
fn agents_probe() -> bool {
    false
}

/// [`agents_probe`]'s run: the relay's answers, counted.
async fn probe_agents() {
    let choices = crate::relay::call("agents_choices", serde_json::json!({})).await;
    let agents = choices
        .as_ref()
        .ok()
        .and_then(serde_json::Value::as_array)
        .map_or(0, Vec::len);
    if let Err(error) = &choices {
        tracing::warn!(target: "keeper::shell", message = %error.message, "agents probe: agents_choices was refused");
    }
    let (sent, mut first) = tokio::sync::mpsc::unbounded_channel();
    let subscribed =
        crate::relay::subscribe("agents_sessions", serde_json::json!({}), move |item| {
            let _ = sent.send(item);
            false
        })
        .await;
    if let Err(error) = &subscribed {
        tracing::warn!(target: "keeper::shell", message = %error.message, "agents probe: agents_sessions was refused");
        return;
    }
    let Ok(Some(batch)) = tokio::time::timeout(Duration::from_secs(30), first.recv()).await else {
        tracing::warn!(target: "keeper::shell", "agents probe: no first batch of agents_sessions");
        return;
    };
    let rows = batch["ops"]
        .as_array()
        .and_then(|ops| ops.first())
        .and_then(|op| op["rows"].as_array())
        .map_or(0, Vec::len);
    tracing::info!(target: "keeper::shell", agents, "agents probe: rows={rows}");
}

/// `keeperd`'s ticked vaults, as `wire.settings` answers them over the pair
/// (none when it does not answer).
async fn keeperds_vaults(channel: &ShellChannel) -> Vec<String> {
    channel
        .call("wire.settings", serde_json::json!({}))
        .await
        .ok()
        .and_then(|value| serde_json::from_value::<keeper_daemon_api::SettingsAnswer>(value).ok())
        .map(|answer| answer.vaults)
        .unwrap_or_default()
}

/// While attached, react immediately when vaults, drives, runtime bindings or
/// mirrored settings notify ([`notify_report`], [`keeper_daemon::Core::registry_changes`]),
/// with a slow [`REPORT_FALLBACK`] safety check instead of a 2 s poll loop.
fn follow_report(channel: Arc<ShellChannel>, data_dir: PathBuf, first: AttachReport) {
    tauri::async_runtime::spawn(async move {
        let Ok(core) = crate::shell_registry::core() else {
            return;
        };
        let mut runtime_changes = core.registry_changes();
        let mut last = first;
        loop {
            tokio::select! {
                () = channel.closed() => return,
                () = REPORT_NOTIFY.notified() => {}
                changed = runtime_changes.changed() => {
                    if changed.is_err() {
                        return;
                    }
                }
                () = tokio::time::sleep(REPORT_FALLBACK) => {}
            }
            if channel.is_closed() {
                return;
            }
            mirror_server_url();
            core.set_ticked_vaults(keeperds_vaults(&channel).await);
            let current = report(&data_dir, &core.runtime());
            if current.vaults != last.vaults
                || current.vault_default_templates != last.vault_default_templates
                || current.modules != last.modules
            {
                channel.domains(&current);
                last = current;
            }
        }
    });
}

#[cfg(test)]
mod tests {
    //! The locks the two hosts of keeper's window take (security review
    //! HIGH 2, MED 3, MED 6), so the `EMBEDDED_ONLY` allowances do not rest
    //! on the opt-in end-to-end run alone.
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use std::os::unix::fs::PermissionsExt as _;
    use std::time::{Duration, Instant};

    use keeper_wire_api::DataLock;

    use super::{shell_lock_for_app, shell_lock_for_window, EnterError};

    fn private() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        dir
    }

    /// A fresh install: the data directory does not exist; it is made
    /// private, and `shell.lock` is held, never skipped.
    #[test]
    fn a_fresh_install_makes_the_directory_and_holds_the_lock() {
        let parent = private();
        let data = parent.path().join("dev.tgorka.keeper");
        let lock = shell_lock_for_app(&data, "keeper (the app), pid 1", Duration::ZERO, true)
            .expect("held")
            .expect("a lock");
        let mode = std::fs::metadata(&data).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o700);
        let refused = DataLock::acquire_shell(&data, "another").unwrap_err();
        assert!(refused.to_string().contains("keeper (the app), pid 1"));
        drop(lock);
    }

    /// A window of keeperd's still holding `shell.lock`: the app waits, then
    /// refuses (exit 3); released within the wait, the app holds it.
    #[test]
    fn a_closing_window_is_waited_for_then_refused() {
        let dir = private();
        let window = DataLock::acquire_shell(dir.path(), "keeper (the shell), pid 2").unwrap();
        let asked = Instant::now();
        let refused = shell_lock_for_app(
            dir.path(),
            "keeper (the app), pid 1",
            Duration::from_millis(400),
            true,
        )
        .unwrap_err();
        assert!(asked.elapsed() >= Duration::from_millis(400));
        assert!(refused.contains("still closing"), "{refused}");
        let released = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(300));
            drop(window);
        });
        let held = shell_lock_for_app(
            dir.path(),
            "keeper (the app), pid 1",
            Duration::from_secs(3),
            true,
        )
        .expect("held once released");
        released.join().unwrap();
        assert!(held.is_some());
    }

    /// Where `keeper.lock` is unsupported, a second app meets the first's
    /// `shell.lock` and goes on the app's own path at once.
    #[test]
    fn a_second_app_goes_on_the_apps_path() {
        let dir = private();
        let _first = DataLock::acquire_shell(dir.path(), "keeper (the app), pid 2").unwrap();
        let asked = Instant::now();
        assert!(shell_lock_for_app(
            dir.path(),
            "keeper (the app), pid 3",
            Duration::from_secs(5),
            false,
        )
        .expect("the app's path")
        .is_none());
        assert!(asked.elapsed() < Duration::from_secs(1));
    }

    /// Security re-check of HIGH 2: the holder of `keeper.lock` never yields
    /// `shell.lock` to another app's holder line; it waits as for a closing
    /// window, then refuses, and holds it once it is released.
    #[test]
    fn the_data_lock_holder_never_yields_shell_lock_to_another_app() {
        let dir = private();
        let other = DataLock::acquire_shell(dir.path(), "keeper (the app), pid 3").unwrap();
        let refused = shell_lock_for_app(
            dir.path(),
            "keeper (the app), pid 2",
            Duration::from_millis(300),
            true,
        )
        .unwrap_err();
        assert!(refused.contains("pid 3"), "{refused}");
        drop(other);
        let held = shell_lock_for_app(dir.path(), "keeper (the app), pid 2", Duration::ZERO, true)
            .expect("held");
        assert!(held.is_some());
    }

    /// D2.3 follow-up: a broken `shell.lock` (a directory, or a link, in
    /// its place: `LockError::Io`) never exits the app; it goes on without
    /// the lock, as `admit` does for `keeper.lock`. Both the holder of
    /// `keeper.lock` and an app without it.
    #[test]
    fn a_broken_shell_lock_file_never_locks_the_person_out() {
        for data_lock in [true, false] {
            let dir = private();
            std::fs::create_dir(dir.path().join("shell.lock")).unwrap();
            let answer = shell_lock_for_app(
                dir.path(),
                "keeper (the app), pid 1",
                Duration::from_millis(200),
                data_lock,
            );
            assert!(matches!(answer, Ok(None)), "{data_lock}: {answer:?}");

            let dir = private();
            std::os::unix::fs::symlink(dir.path().join("elsewhere"), dir.path().join("shell.lock"))
                .unwrap();
            let answer = shell_lock_for_app(
                dir.path(),
                "keeper (the app), pid 1",
                Duration::ZERO,
                data_lock,
            );
            assert!(matches!(answer, Ok(None)), "{data_lock}: {answer:?}");
            assert!(!dir.path().join("elsewhere").exists(), "never followed");
        }
    }

    /// The end of the channel is seen also behind words nobody read, without reading them.
    #[test]
    fn a_closed_channel_is_seen_behind_what_was_written_last() {
        use std::io::{Read as _, Write as _};
        let (mut ours, mut keeperds) = std::os::unix::net::UnixStream::pair().unwrap();
        assert!(!super::is_closed(&ours));
        keeperds.write_all(b"{}\n").unwrap();
        assert!(!super::is_closed(&ours));
        drop(keeperds);
        assert!(super::is_closed(&ours));
        let mut unread = Vec::new();
        ours.read_to_end(&mut unread).unwrap();
        assert_eq!(unread, b"{}\n");
    }

    /// An empty closed channel is seen at once.
    #[test]
    fn an_empty_closed_channel_is_seen() {
        let (ours, keeperds) = std::os::unix::net::UnixStream::pair().unwrap();
        assert!(!super::is_closed(&ours));
        drop(keeperds);
        assert!(super::is_closed(&ours));
    }

    /// An unsafe data directory fails closed with a sentence.
    #[test]
    fn an_unsafe_directory_fails_closed() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o777)).unwrap();
        assert!(
            shell_lock_for_app(dir.path(), "keeper (the app), pid 1", Duration::ZERO, true)
                .is_err()
        );
    }

    /// keeperd's window holds `shell.lock`, never `keeper.lock`; a second
    /// window is refused (exit 3) and so is an app embedding beside it.
    #[test]
    fn the_window_holds_shell_lock_only() {
        let dir = private();
        let window = shell_lock_for_window(dir.path()).expect("the window's lock");
        let data = DataLock::acquire(dir.path(), "keeperd, pid 9").expect("keeper.lock is free");
        assert!(matches!(
            shell_lock_for_window(dir.path()),
            Err(EnterError::Held(_))
        ));
        assert!(
            shell_lock_for_app(dir.path(), "keeper (the app), pid 1", Duration::ZERO, true)
                .is_err()
        );
        drop((window, data));
    }

    /// Event-driven report notifications wake waiters immediately without a 2 s
    /// poll.
    #[tokio::test]
    async fn report_notify_wakes_immediately() {
        let waited = tokio::spawn(async {
            super::REPORT_NOTIFY.notified().await;
        });
        tokio::task::yield_now().await;
        super::notify_report();
        tokio::time::timeout(Duration::from_millis(200), waited)
            .await
            .expect("notified immediately without 2s poll")
            .unwrap();
    }
}
