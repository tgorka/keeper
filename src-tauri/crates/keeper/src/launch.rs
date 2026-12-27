//! The launcher path (KD/AD-1, KD/AD-7, KD/AD-17; story E02 S3; E02-REQ-13,
//! E02-REQ-19, E02-REQ-27), on macOS and Linux: what a `keeper` started with
//! no pair end does before the app is built.
//!
//! - `keeper.lock` free: read `daemon.mode` from `wire/state.db` (its
//!   one-time migration included) under the lock, and release it.
//!   - `embedded`: the app embeds keeper's core, as before.
//!   - `daemon`: ask the service manager to start `keeperd`, then for up to
//!     five seconds send `open_window` on `wire.sock`. Answered: exit 0
//!     (`keeperd` focuses or starts the window). Still nothing and the lock
//!     still free: embed (`embedded_fallback`; Settings says keeper runs
//!     without its background service). The lock now held: as below.
//! - `keeper.lock` held by `keeperd` (its holder line, read only to choose
//!   the sentence, never to grant anything): `open_window` within two
//!   seconds. Answered: exit 0. `UNAVAILABLE`: its sentence in a dialog
//!   (OK only), exit 1. No
//!   answer: "keeper's background service is not answering", with Restart
//!   (the service manager's restart, never a kill) or Quit. Never an embed
//!   while `keeperd` holds the lock (INV-1).
//! - Held by the app, or anything else: the app's own path, as before,
//!   taking no `shell.lock` (single-instance hands the launch to the app
//!   holding the lock).
//!
//! Its lines go to stderr: the app's log is not installed yet, and a
//! launcher that exits leaves nothing else.

use std::path::Path;
use std::time::{Duration, Instant};

use keeper_daemon::state::StateStore;
use keeper_daemon::HostState;
use keeper_daemon_api::DaemonMode;
use keeper_keyed::ProtectionStanding;
use keeper_wire_api::client::Client;
use keeper_wire_api::{Code, DataLock, LockError};
#[cfg(desktop)]
use tauri_plugin_dialog::{DialogExt as _, MessageDialogButtons};

/// How long the launcher waits for a `keeperd` the service manager starts.
const START_WAIT: Duration = Duration::from_secs(5);
/// How long `keeperd` holding the lock has to answer `open_window`.
const HELD_WAIT: Duration = Duration::from_secs(2);
/// How often the launcher asks again while it waits.
const RETRY: Duration = Duration::from_millis(200);

/// The sentence of a silent `keeperd` (E02-REQ-27).
pub(crate) const NOT_ANSWERING: &str = "keeper's background service is not answering.";
/// The sentence of an embed because `keeperd` did not come (E02-REQ-19).
pub(crate) const WITHOUT_SERVICE: &str = "keeper is running without its background service";

/// What the launcher decided.
#[derive(Debug)]
pub(crate) enum Launch {
    /// The app hosts keeper's core, with what the launcher learned of the
    /// data directory's lock ([`LaunchLock`]).
    Embed(HostState, LaunchLock),
    /// `keeperd` took the frame, or refused it: exit with this code.
    Exit(i32),
    /// `keeperd` refused the frame with `UNAVAILABLE` (its window failed
    /// to start recently, or cannot start in this build): show this fixed
    /// sentence in a dialog (OK only), then exit 1.
    Unavailable(&'static str),
    /// `keeperd` holds the lock and does not answer: offer to restart it.
    NotAnswering,
}

/// The data directory's lock as the launcher left it for the app.
#[derive(Debug)]
pub(crate) enum LaunchLock {
    /// The lock the launcher decided under, handed on to the app (never
    /// dropped and asked for again: keeperd cannot take it in between).
    Held(DataLock),
    /// The lock cannot be asked for here (`lock_unsupported`): the app
    /// takes `shell.lock` all the same.
    Unsupported,
    /// Another process holds it (another app, which single-instance hands
    /// this launch to; a launcher past [`LAUNCHER_WAIT`]), or the directory
    /// is unsafe: this process takes no `shell.lock` (security re-check of
    /// HIGH 2) and the app's own path answers.
    NotHeld,
}

impl From<LockError> for LaunchLock {
    fn from(error: LockError) -> Self {
        match error {
            LockError::Unsupported { .. } => Self::Unsupported,
            _ => Self::NotHeld,
        }
    }
}

/// How long a launcher waits while another launcher holds the lock (it is
/// deciding: its own wait for keeperd is five seconds).
const LAUNCHER_WAIT: Duration = Duration::from_secs(6);

/// Run `f` with a stderr subscriber as this thread's default: the launcher's
/// lines, before the app's log exists.
pub(crate) fn say<T>(f: impl FnOnce() -> T) -> T {
    let subscriber = tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_ansi(false)
        .with_max_level(tracing::Level::INFO)
        .finish();
    tracing::subscriber::with_default(subscriber, f)
}

/// Decide, for `data_dir` with pre-inspected `standing`, before anything opens it.
pub(crate) fn decide_for(data_dir: &Path, standing: ProtectionStanding) -> Launch {
    say(|| {
        let runtime = match tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
        {
            Ok(runtime) => runtime,
            Err(error) => {
                if standing != ProtectionStanding::Never {
                    let reason = match standing {
                        ProtectionStanding::Locked => keeper_wire_api::STATE_LOCKED,
                        ProtectionStanding::Recovery => keeper_wire_api::STATE_RECOVERY,
                        ProtectionStanding::Never => keeper_wire_api::STATE_LOCKED,
                    };
                    let sentence = keeper_wire_api::sentence(Code::Unavailable, reason);
                    tracing::error!(%error, reason, "the launcher's runtime did not start on protected data; keeper does not embed");
                    return Launch::Unavailable(sentence);
                }
                tracing::warn!(%error, "the launcher's runtime did not start; keeper embeds");
                return Launch::Embed(HostState::Embedded, LaunchLock::NotHeld);
            }
        };
        runtime.block_on(decide_in_for(data_dir, standing))
    })
}

async fn decide_in_for(data_dir: &Path, standing: ProtectionStanding) -> Launch {
    decide_in_with(data_dir, standing, START_WAIT, || {
        crate::shell_mode::service_manager(false);
    })
    .await
}

fn inspect_dir(data_dir: &Path) -> ProtectionStanding {
    keeper_keyed::inspect(
        &keeper_keyed::Device::new(data_dir, keeper_daemon::state::CORE).with_store_scan(),
    )
}

async fn decide_in_with(
    data_dir: &Path,
    standing: ProtectionStanding,
    start_wait: Duration,
    start_daemon: impl FnOnce(),
) -> Launch {
    match standing {
        ProtectionStanding::Never => decide_in_for_plain(data_dir, start_wait, start_daemon).await,
        ProtectionStanding::Recovery => {
            if data_dir.exists() {
                if let Some(answer) = open_window(data_dir, HELD_WAIT).await {
                    return answered(answer);
                }
                // On Linux, if `data_dir` exists and `keeper.lock` is free, ask
                // the service manager to start `keeperd` so it can present the
                // read-only Recovery diagnostic window (`screens.md` 53/58/59).
                #[cfg(target_os = "linux")]
                if let Ok(lock) = acquire_past_launchers(data_dir).await {
                    drop(lock);
                    start_daemon();
                    let until = Instant::now() + start_wait;
                    while Instant::now() < until {
                        if let Some(answer) =
                            open_window(data_dir, RETRY.max(Duration::from_millis(500))).await
                        {
                            return answered(answer);
                        }
                        tokio::time::sleep(RETRY).await;
                    }
                    if let Some(answer) = open_window(data_dir, RETRY).await {
                        return answered(answer);
                    }
                }
            }
            let sentence =
                keeper_wire_api::sentence(Code::Unavailable, keeper_wire_api::STATE_RECOVERY);
            tracing::error!(reason = keeper_wire_api::STATE_RECOVERY, "{sentence}");
            Launch::Unavailable(sentence)
        }
        ProtectionStanding::Locked => {
            decide_protected_locked(data_dir, start_wait, start_daemon).await
        }
    }
}

/// Protected and locked (`E02-REQ-14`, `E02-REQ-15`, AD-12, AD-13): never
/// reads `wire/state.db` and never falls back to embedding. On Linux asks the
/// service manager for `keeperd` when the lock is free and forwards
/// `open_window`; on macOS answers from a running `keeperd` or shows the
/// locked notice.
async fn decide_protected_locked(
    data_dir: &Path,
    start_wait: Duration,
    start_daemon: impl FnOnce(),
) -> Launch {
    match acquire_past_launchers(data_dir).await {
        Ok(lock) => {
            drop(lock);
            start_service_protected(data_dir, start_wait, start_daemon).await
        }
        Err(LockError::Held { holder, .. }) if held_by_daemon(&holder) => {
            held_by_keeperd(data_dir).await
        }
        Err(error) => {
            let sentence =
                keeper_wire_api::sentence(Code::Unavailable, keeper_wire_api::STATE_LOCKED);
            tracing::error!(
                %error,
                reason = keeper_wire_api::STATE_LOCKED,
                "protected data directory is unavailable; keeper does not embed"
            );
            Launch::Unavailable(sentence)
        }
    }
}

async fn start_service_protected(
    data_dir: &Path,
    start_wait: Duration,
    start_daemon: impl FnOnce(),
) -> Launch {
    #[cfg(target_os = "linux")]
    {
        start_daemon();
        let until = Instant::now() + start_wait;
        while Instant::now() < until {
            if let Some(answer) = open_window(data_dir, RETRY.max(Duration::from_millis(500))).await
            {
                return answered(answer);
            }
            tokio::time::sleep(RETRY).await;
        }
        if let Some(answer) = open_window(data_dir, RETRY).await {
            return answered(answer);
        }
        tracing::warn!(
            "{NOT_ANSWERING} keeper's data is protected and does not open without its background service"
        );
        Launch::NotAnswering
    }
    #[cfg(not(target_os = "linux"))]
    {
        let _ = (start_wait, start_daemon);
        if let Some(answer) = open_window(data_dir, HELD_WAIT).await {
            return answered(answer);
        }
        let sentence = keeper_wire_api::sentence(Code::Unavailable, keeper_wire_api::STATE_LOCKED);
        tracing::error!(reason = keeper_wire_api::STATE_LOCKED, "{sentence}");
        Launch::Unavailable(sentence)
    }
}

#[cfg(test)]
async fn decide_in(data_dir: &Path) -> Launch {
    decide_in_for_plain(data_dir, START_WAIT, || {
        crate::shell_mode::service_manager(false);
    })
    .await
}

async fn decide_in_for_plain(
    data_dir: &Path,
    start_wait: Duration,
    start_daemon: impl FnOnce(),
) -> Launch {
    let lock = match acquire_past_launchers(data_dir).await {
        Ok(lock) => lock,
        Err(LockError::Held { holder, .. }) if held_by_daemon(&holder) => {
            return held_by_keeperd(data_dir).await;
        }
        Err(error) => {
            // I3: re-check protection before embedding on a non-daemon lock error.
            let now = inspect_dir(data_dir);
            if now != ProtectionStanding::Never {
                return refuse_protected_fallback(now);
            }
            return Launch::Embed(HostState::Embedded, error.into());
        }
    };
    // I3: re-verify protection under the acquired lock before opening
    // `wire/state.db` or embedding, closing the TOCTOU window.
    let now = inspect_dir(data_dir);
    if now != ProtectionStanding::Never {
        drop(lock);
        return match now {
            ProtectionStanding::Recovery => refuse_protected_fallback(now),
            ProtectionStanding::Locked => {
                start_service_protected(data_dir, start_wait, start_daemon).await
            }
            ProtectionStanding::Never => unreachable!(),
        };
    }
    if mode_under(&lock) == DaemonMode::Embedded {
        return Launch::Embed(HostState::Embedded, LaunchLock::Held(lock));
    }
    // Daemon mode: keeperd takes this lock itself; the launcher waits for it
    // without holding it.
    drop(lock);
    start_service_with(data_dir, start_wait, start_daemon).await
}

fn refuse_protected_fallback(standing: ProtectionStanding) -> Launch {
    match standing {
        ProtectionStanding::Recovery => {
            let sentence =
                keeper_wire_api::sentence(Code::Unavailable, keeper_wire_api::STATE_RECOVERY);
            tracing::error!(reason = keeper_wire_api::STATE_RECOVERY, "{sentence}");
            Launch::Unavailable(sentence)
        }
        ProtectionStanding::Locked => {
            #[cfg(target_os = "linux")]
            {
                tracing::warn!(
                    "{NOT_ANSWERING} keeper's data is protected and does not open without its background service"
                );
                Launch::NotAnswering
            }
            #[cfg(not(target_os = "linux"))]
            {
                let sentence =
                    keeper_wire_api::sentence(Code::Unavailable, keeper_wire_api::STATE_LOCKED);
                tracing::error!(reason = keeper_wire_api::STATE_LOCKED, "{sentence}");
                Launch::Unavailable(sentence)
            }
        }
        ProtectionStanding::Never => unreachable!(),
    }
}

/// The launcher's holder line.
fn launcher_holder() -> String {
    format!("keeper (the launcher), pid {}", std::process::id())
}

/// Ask for the data directory's lock as the launcher; while another
/// launcher holds it (it is deciding), or its holder line is still empty
/// (a holder that has the lock and has not written its line yet), ask again
/// for up to [`LAUNCHER_WAIT`] before answering who holds it.
async fn acquire_past_launchers(data_dir: &Path) -> Result<DataLock, LockError> {
    let until = Instant::now() + LAUNCHER_WAIT;
    loop {
        match DataLock::acquire(data_dir, &launcher_holder()) {
            Err(LockError::Held { holder, .. })
                if (held_by_launcher(&holder) || holder.is_empty()) && Instant::now() < until =>
            {
                tokio::time::sleep(RETRY).await;
            }
            answer => return answer,
        }
    }
}

/// `keeper (the launcher), pid N`: another launcher deciding.
fn held_by_launcher(holder: &str) -> bool {
    holder.starts_with("keeper (the launcher)")
}

/// `keeperd, pid N` is `keeperd`'s holder line; anything else is the app's
/// (or another keeper's). Chooses a sentence, never grants anything.
fn held_by_daemon(holder: &str) -> bool {
    holder.split(',').next().map(str::trim) == Some("keeperd")
}

/// `daemon.mode`, under the lock: `wire/state.db` (migrated once from
/// `keeper.db`); `embedded` when it cannot be read.
fn mode_under(lock: &DataLock) -> DaemonMode {
    match StateStore::open(lock) {
        Ok(store) => store.daemon_mode(),
        Err(error) => {
            tracing::warn!(%error, "daemon.mode could not be read; keeper embeds");
            DaemonMode::Embedded
        }
    }
}

/// One `open_window` on `wire.sock`, within `within`: `Some(answer)` when
/// `keeperd` answered, `None` when nothing did. Told that the window came
/// forward just now, for another program, it asks again while there is time:
/// the listener keeps a place for a launch, free again within a second.
async fn open_window(data_dir: &Path, within: Duration) -> Option<Result<(), Refusal>> {
    let until = Instant::now() + within;
    let answer = tokio::time::timeout(within, async {
        let client = Client::connect(data_dir, "keeper-launcher").await.ok()?;
        let answer = loop {
            let answer = client.open_window(launch_link()).await;
            let busy = matches!(&answer, Err(error) if error.code == Code::ResourceExhausted);
            if !busy || Instant::now() + 2 * RETRY > until {
                break answer;
            }
            tokio::time::sleep(RETRY).await;
        };
        client.close().await;
        Some(answer)
    })
    .await
    .ok()??;
    Some(answer.map(|_| ()).map_err(|error| Refusal {
        code: error.code,
        reason: error.reason,
        message: error.message,
    }))
}

/// What `keeperd` refused `open_window` with.
struct Refusal {
    code: Code,
    reason: Option<String>,
    message: String,
}

/// The `keeper://` link this launch was started with, if any.
fn launch_link() -> Option<String> {
    std::env::args()
        .skip(1)
        .find(|arg| arg.starts_with("keeper://") || arg.starts_with("dev.tgorka.keeper:"))
}

/// `keeperd`'s answer: exit 0; an `UNAVAILABLE` refusal is shown in a
/// dialog with keeper's own fixed sentence for its reason (never the text
/// that came over the socket); any other refusal says its sentence on
/// stderr and exits 1.
fn answered(answer: Result<(), Refusal>) -> Launch {
    match answer {
        Ok(()) => {
            tracing::info!("keeper's background service opens keeper's window");
            Launch::Exit(0)
        }
        Err(refusal) if refusal.code == Code::Unavailable => {
            let sentence = keeper_wire_api::error::sentence(
                Code::Unavailable,
                refusal.reason.as_deref().unwrap_or(""),
            );
            tracing::error!(code = refusal.code.as_str(), reason = ?refusal.reason, "{sentence}");
            Launch::Unavailable(sentence)
        }
        Err(refusal) => {
            tracing::error!(code = refusal.code.as_str(), "{}", refusal.message);
            Launch::Exit(1)
        }
    }
}

/// Daemon mode with no `keeperd` holding the lock: ask the service manager,
/// then wait for it. Before any fallback embed, re-verify protection under the
/// lock so a protected directory can never fall back to embedding (I3).
async fn start_service_with(
    data_dir: &Path,
    start_wait: Duration,
    start_daemon: impl FnOnce(),
) -> Launch {
    start_daemon();
    let until = Instant::now() + start_wait;
    while Instant::now() < until {
        if let Some(answer) = open_window(data_dir, RETRY.max(Duration::from_millis(500))).await {
            return answered(answer);
        }
        tokio::time::sleep(RETRY).await;
    }
    match acquire_past_launchers(data_dir).await {
        Ok(lock) => {
            let now = inspect_dir(data_dir);
            if now != ProtectionStanding::Never {
                drop(lock);
                return refuse_protected_fallback(now);
            }
            tracing::warn!(
                host = "embedded_fallback",
                "{WITHOUT_SERVICE}: it did not answer within {} s",
                start_wait.as_secs()
            );
            Launch::Embed(HostState::EmbeddedFallback, LaunchLock::Held(lock))
        }
        Err(LockError::Held { holder, .. }) if held_by_daemon(&holder) => {
            held_by_keeperd(data_dir).await
        }
        Err(error) => {
            let now = inspect_dir(data_dir);
            if now != ProtectionStanding::Never {
                return refuse_protected_fallback(now);
            }
            Launch::Embed(HostState::Embedded, error.into())
        }
    }
}

/// On Linux, `tao` calls `gtk::init().expect(...)` inside `Builder::build`,
/// which panics when no display server is reachable. Check display availability
/// and `gtk::init()` beforehand so headless invocations exit cleanly with
/// keeper's fixed sentence and zero panic (I5).
#[cfg(target_os = "linux")]
fn can_open_linux_dialog() -> bool {
    let has_display = std::env::var_os("WAYLAND_DISPLAY").is_some_and(|v| !v.is_empty())
        || std::env::var_os("DISPLAY").is_some_and(|v| !v.is_empty());
    has_display && gtk::init().is_ok()
}

/// `keeperd` holds the lock: it answers, or the person is offered a
/// restart; never an embed.
async fn held_by_keeperd(data_dir: &Path) -> Launch {
    match open_window(data_dir, HELD_WAIT).await {
        Some(answer) => answered(answer),
        None => {
            tracing::warn!("{NOT_ANSWERING} keeper does not open beside it");
            Launch::NotAnswering
        }
    }
}

/// A keeper with no window, no webview and no app state that says
/// `message` and offers Restart (the service manager's restart of keeper's
/// background service, never a kill) or Quit.
#[cfg(desktop)]
pub(crate) fn run_dialog(mut context: tauri::Context<tauri::Wry>, message: &'static str) {
    #[cfg(target_os = "linux")]
    if !can_open_linux_dialog() {
        say(|| tracing::error!("{message}"));
        std::process::exit(1);
    }
    context.config_mut().app.windows.clear();
    let app = tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .setup(move |app| {
            // An app of nothing but this question: it holds nothing that may stay.
            offer_restart(app.handle(), message, |_| {
                crate::shell_mode::service_manager(true);
            });
            Ok(())
        })
        .build(context);
    match app {
        Ok(app) => app.run(|_, _| {}),
        Err(error) => {
            tracing::error!(%error, "keeper could not say why it did not open");
            std::process::exit(1);
        }
    }
}

/// A keeper with no window, no webview and no app state that says
/// `message` (a refusal of `keeperd`'s, e.g. `window_cooling_down`) with
/// OK only, then exits 1.
#[cfg(desktop)]
pub(crate) fn run_notice(mut context: tauri::Context<tauri::Wry>, message: &'static str) {
    #[cfg(target_os = "linux")]
    if !can_open_linux_dialog() {
        say(|| tracing::error!("{message}"));
        std::process::exit(1);
    }
    context.config_mut().app.windows.clear();
    let app = tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .setup(move |app| {
            let handle = app.handle().clone();
            std::thread::spawn(move || {
                handle
                    .dialog()
                    .message(message)
                    .title("keeper")
                    .buttons(MessageDialogButtons::Ok)
                    .blocking_show();
                handle.exit(1);
            });
            Ok(())
        })
        .build(context);
    match app {
        Ok(app) => app.run(|_, _| {}),
        Err(error) => {
            tracing::error!(%error, "keeper could not say why it did not open");
            std::process::exit(1);
        }
    }
}

/// Offer Restart or Quit for keeper's background service, off the main
/// thread; either way the app then exits. `restarts` sees to the restart.
#[cfg(desktop)]
pub(crate) fn offer_restart(
    app: &tauri::AppHandle,
    message: &'static str,
    restarts: fn(&tauri::AppHandle),
) {
    let handle = app.clone();
    std::thread::spawn(move || {
        let restart = handle
            .dialog()
            .message(message)
            .title("keeper")
            .buttons(MessageDialogButtons::OkCancelCustom(
                "Restart".to_owned(),
                "Quit".to_owned(),
            ))
            .blocking_show();
        if restart {
            restarts(&handle);
        }
        handle.exit(0);
    });
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

    use std::os::unix::fs::PermissionsExt as _;

    use super::*;

    #[test]
    fn only_keeperds_holder_line_is_the_daemons() {
        assert!(held_by_daemon("keeperd, pid 42"));
        assert!(!held_by_daemon("keeper (the app), pid 42"));
        assert!(!held_by_daemon("keeperd-impostor, pid 42"));
        assert!(!held_by_daemon(""));
    }

    /// E02-REQ-19 (no daemon mode), security review HIGH 2: a free lock
    /// with `daemon.mode` absent embeds at once, and the launcher keeps the
    /// lock it decided under for the app: no other process gets it in
    /// between.
    #[tokio::test]
    async fn embedded_mode_embeds_holding_the_lock() {
        let dir = tempfile::tempdir().unwrap();
        let Launch::Embed(HostState::Embedded, LaunchLock::Held(lock)) =
            decide_in(dir.path()).await
        else {
            panic!("an embed holding the lock");
        };
        let refused = DataLock::acquire(dir.path(), "keeperd, pid 9").unwrap_err();
        assert!(matches!(refused, LockError::Held { .. }), "{refused}");
        drop(lock);
        DataLock::acquire(dir.path(), "after").expect("released with the app");
    }

    /// E02-REQ-27: `keeperd` holds the lock and nothing answers on the
    /// socket: no embed, the not-answering offer.
    #[tokio::test]
    async fn a_silent_daemon_is_never_embedded_beside() {
        let dir = tempfile::tempdir().unwrap();
        let _held = DataLock::acquire(dir.path(), "keeperd, pid 7").unwrap();
        assert!(matches!(decide_in(dir.path()).await, Launch::NotAnswering));
    }

    /// Companion E04 S4: a launch that meets the window's limit (another
    /// program brought it forward just now) asks again, over the same
    /// connection, until it is let through.
    #[tokio::test]
    async fn a_launch_waits_its_turn_for_the_window() {
        use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _};

        let dir = tempfile::tempdir().unwrap();
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let _held = DataLock::acquire(dir.path(), "keeperd, pid 7").unwrap();
        let socket = keeper_wire_api::socket_path(dir.path());
        std::fs::create_dir(socket.parent().unwrap()).unwrap();
        std::fs::set_permissions(
            socket.parent().unwrap(),
            std::fs::Permissions::from_mode(0o700),
        )
        .unwrap();
        let listener = tokio::net::UnixListener::bind(&socket).unwrap();
        let keeperd = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let (read, mut write) = stream.into_split();
            let mut lines = tokio::io::BufReader::new(read).lines();
            let mut asked = 0;
            while let Ok(Some(line)) = lines.next_line().await {
                let frame: serde_json::Value = serde_json::from_str(&line).unwrap();
                let answer = if frame["type"] == "hello" {
                    serde_json::json!({"type": "hello", "wire": "keeper.wire.v1",
                        "app_version": "0", "catalogue_digest": "", "max_line_bytes": 4_194_304,
                        "max_in_flight": 64, "state": "launcher"})
                } else {
                    asked += 1;
                    let mut reply =
                        serde_json::json!({"type": "reply", "call_id": frame["call_id"]});
                    if asked < 3 {
                        let busy = keeper_wire_api::WireError::fixed(
                            Code::ResourceExhausted,
                            "window_opens",
                        );
                        reply["error"] = serde_json::to_value(busy).unwrap();
                    } else {
                        reply["output"] = serde_json::json!({"window": "focused"});
                    }
                    reply
                };
                write
                    .write_all(format!("{answer}\n").as_bytes())
                    .await
                    .unwrap();
            }
            asked
        });
        let decided = decide_in(dir.path()).await;
        assert!(matches!(decided, Launch::Exit(0)), "{decided:?}");
        assert_eq!(keeperd.await.unwrap(), 3);
    }

    /// The app holding the lock: the app's own path, at once.
    #[tokio::test]
    async fn the_apps_lock_is_the_apps_path() {
        let dir = tempfile::tempdir().unwrap();
        let _held = DataLock::acquire(dir.path(), "keeper (the app), pid 7").unwrap();
        let asked = Instant::now();
        assert!(matches!(
            decide_in(dir.path()).await,
            Launch::Embed(HostState::Embedded, LaunchLock::NotHeld)
        ));
        assert!(asked.elapsed() < Duration::from_secs(2));
    }

    /// Security re-check of HIGH 2: a second app's launch, meeting the
    /// first app's `keeper.lock`, never takes `shell.lock`: the first app
    /// (which holds `keeper.lock`) is the one that holds it, whatever order
    /// they ran in.
    #[tokio::test]
    async fn a_second_app_never_takes_shell_lock_beside_the_first() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let _first = DataLock::acquire(dir.path(), "keeper (the app), pid 7").unwrap();
        let Launch::Embed(host, lock) = decide_in(dir.path()).await else {
            panic!("the app's own path");
        };
        assert!(matches!(lock, LaunchLock::NotHeld), "{lock:?}");
        crate::embed_launch(dir.path(), host, lock).expect("handed to the first app");
        let shell = DataLock::acquire_shell(dir.path(), "keeper (the app), pid 7");
        assert!(shell.is_ok(), "the second app took shell.lock: {shell:?}");
    }

    /// Security re-check of HIGH 2: a lock whose holder line is still empty
    /// (taken, its line not written yet) is waited for like a deciding
    /// launcher, never taken for nobody's.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn an_empty_holder_is_waited_for() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let path = dir.path().join(keeper_wire_api::lock::LOCK_FILE);
        let file = std::fs::File::create(&path).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600)).unwrap();
        file.try_lock().unwrap();
        let released = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(800));
            drop(file);
        });
        let asked = Instant::now();
        let decided = decide_in(dir.path()).await;
        released.join().unwrap();
        assert!(asked.elapsed() >= Duration::from_millis(700));
        assert!(
            matches!(decided, Launch::Embed(_, LaunchLock::Held(_))),
            "{decided:?}"
        );
    }

    /// Security re-check (LOW): keeperd's `UNAVAILABLE` refusal is shown
    /// with keeper's own fixed sentence for its reason, never the text that
    /// came over the socket; another refusal exits 1.
    #[test]
    fn an_unavailable_refusal_is_shown_with_keepers_sentence() {
        let cooling = answered(Err(Refusal {
            code: Code::Unavailable,
            reason: Some("window_cooling_down".into()),
            message: "anything a socket said".into(),
        }));
        let Launch::Unavailable(sentence) = cooling else {
            panic!("a dialog: {cooling:?}");
        };
        assert_eq!(
            sentence,
            "keeper's window failed to start recently; keeper tries again within a minute"
        );
        let unknown = answered(Err(Refusal {
            code: Code::Unavailable,
            reason: Some("made_up".into()),
            message: "anything".into(),
        }));
        assert!(matches!(unknown, Launch::Unavailable("not available now")));
        let other = answered(Err(Refusal {
            code: Code::Internal,
            reason: None,
            message: "keeper failed".into(),
        }));
        assert!(matches!(other, Launch::Exit(1)));
        assert!(matches!(answered(Ok(())), Launch::Exit(0)));
    }

    /// Security review HIGH 2, the double launch: a second launcher meeting
    /// a first one still deciding waits for it instead of embedding beside
    /// it, then decides with the lock itself.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_second_launch_waits_for_the_first() {
        let dir = tempfile::tempdir().unwrap();
        let first = DataLock::acquire(dir.path(), "keeper (the launcher), pid 7").unwrap();
        let released = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(800));
            drop(first);
        });
        let asked = Instant::now();
        let decided = decide_in(dir.path()).await;
        released.join().unwrap();
        assert!(asked.elapsed() >= Duration::from_millis(700));
        assert!(
            matches!(
                decided,
                Launch::Embed(HostState::Embedded, LaunchLock::Held(_))
            ),
            "{decided:?}"
        );
    }

    /// E02-REQ-14, E02-REQ-15: a protected directory with no `keeperd`
    /// answering never embeds (`Embedded` or `EmbeddedFallback`) and opens no
    /// `wire/state.db`.
    #[tokio::test]
    async fn protected_locked_never_embeds_without_keeperd() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let started = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
        let flag = std::sync::Arc::clone(&started);
        let decided = decide_in_with(
            dir.path(),
            ProtectionStanding::Locked,
            Duration::from_millis(250),
            move || flag.store(true, std::sync::atomic::Ordering::SeqCst),
        )
        .await;
        assert!(
            !matches!(decided, Launch::Embed(..)),
            "protected launch must never embed: {decided:?}"
        );
        #[cfg(target_os = "linux")]
        {
            assert!(started.load(std::sync::atomic::Ordering::SeqCst));
            assert!(matches!(decided, Launch::NotAnswering), "{decided:?}");
        }
        #[cfg(not(target_os = "linux"))]
        {
            assert!(!started.load(std::sync::atomic::Ordering::SeqCst));
            assert!(matches!(decided, Launch::Unavailable(_)), "{decided:?}");
        }
        assert!(
            !dir.path().join("wire/state.db").exists(),
            "protected launcher must not create wire/state.db"
        );
    }

    /// E02-REQ-14, E02-REQ-16: a protected directory with a locked `keeperd`
    /// answering `UNAVAILABLE` (`locked`) shows keeper's fixed locked notice
    /// and never embeds.
    #[tokio::test]
    async fn protected_locked_shows_fixed_notice_from_locked_keeperd() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let lock = std::sync::Arc::new(DataLock::acquire(dir.path(), "keeperd, pid 7").unwrap());
        let locked = keeper_daemon::LockedHeadless::start(lock, keeper_daemon::LockedState::Locked)
            .expect("locked headless");
        let decided = decide_in_with(
            dir.path(),
            ProtectionStanding::Locked,
            Duration::from_millis(250),
            || {},
        )
        .await;
        let expected = keeper_wire_api::sentence(Code::Unavailable, keeper_wire_api::STATE_LOCKED);
        assert!(
            matches!(decided, Launch::Unavailable(s) if s == expected),
            "{decided:?}"
        );
        drop(locked.stop().await);
    }

    /// INV-6: recovery standing never embeds and never creates a missing data
    /// directory.
    #[tokio::test]
    async fn recovery_standing_never_embeds_or_creates_missing_dir() {
        let parent = tempfile::tempdir().unwrap();
        let missing = parent.path().join("dev.tgorka.keeper");
        let decided = decide_in_with(
            &missing,
            ProtectionStanding::Recovery,
            Duration::from_millis(250),
            || {},
        )
        .await;
        let expected =
            keeper_wire_api::sentence(Code::Unavailable, keeper_wire_api::STATE_RECOVERY);
        assert!(
            matches!(decided, Launch::Unavailable(s) if s == expected),
            "{decided:?}"
        );
        assert!(!missing.exists(), "missing data dir must not be created");
    }

    /// I3 + B2: if protection (or a non-core encrypted store such as
    /// `archive.db`) appears after initial classification and before the
    /// launcher acquires `keeper.lock`, `decide_in_for_plain` re-checks under
    /// the lock, never creates `wire/state.db`, and never embeds.
    #[tokio::test]
    async fn toctou_protection_appearing_before_mode_read_never_opens_state_db_or_embeds() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        // Hold the lock as another launcher briefly, plant an encrypted non-core
        // store while waiting, then release so `decide_in_for_plain` acquires it.
        let held = DataLock::acquire(dir.path(), "keeper (the launcher), pid 99").unwrap();
        let data = dir.path().to_path_buf();
        let planter = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(60));
            std::fs::write(data.join("archive.db"), [0x5a_u8; 4096]).unwrap();
            drop(held);
        });
        let decided = decide_in_for_plain(dir.path(), Duration::from_millis(150), || {}).await;
        planter.join().unwrap();
        let expected =
            keeper_wire_api::sentence(Code::Unavailable, keeper_wire_api::STATE_RECOVERY);
        assert!(
            matches!(decided, Launch::Unavailable(s) if s == expected),
            "must refuse recovery instead of embedding: {decided:?}"
        );
        assert!(
            !dir.path().join("wire/state.db").exists(),
            "must never create wire/state.db once protection appears"
        );
    }

    /// I3: if protection appears during the daemon start wait (before fallback
    /// embedding), `start_service_with` re-checks under the lock and refuses
    /// `EmbeddedFallback`.
    #[tokio::test]
    async fn toctou_protection_appearing_during_service_wait_blocks_embedded_fallback() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let data = dir.path().to_path_buf();
        let decided = start_service_with(dir.path(), Duration::from_millis(120), move || {
            let env_dir = keeper_paths::protection::envelope_folder(&data);
            std::fs::create_dir_all(&env_dir).unwrap();
            std::fs::write(env_dir.join("envelope"), b"KENV").unwrap();
        })
        .await;
        assert!(
            !matches!(decided, Launch::Embed(..)),
            "must never fall back to embedding when protection appears during wait: {decided:?}"
        );
        #[cfg(target_os = "linux")]
        assert!(matches!(decided, Launch::NotAnswering), "{decided:?}");
        #[cfg(not(target_os = "linux"))]
        assert!(matches!(decided, Launch::Unavailable(_)), "{decided:?}");
    }

    /// I5: headless Linux (`DISPLAY` and `WAYLAND_DISPLAY` unset) reports
    /// `can_open_linux_dialog() == false` without panicking.
    #[cfg(target_os = "linux")]
    #[test]
    fn headless_linux_check_does_not_panic_without_display() {
        // Run inside a clean child process so mutating DISPLAY never races
        // sibling tests.
        if std::env::var_os("KEEPER_TEST_HEADLESS_CHECK").is_some() {
            assert!(!can_open_linux_dialog());
            return;
        }
        let exe = std::env::current_exe().expect("test binary");
        let out = std::process::Command::new(exe)
            .args([
                "launch::tests::headless_linux_check_does_not_panic_without_display",
                "--exact",
                "--nocapture",
            ])
            .env_clear()
            .env("KEEPER_TEST_HEADLESS_CHECK", "1")
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .output()
            .expect("child test runs");
        assert!(
            out.status.success(),
            "stdout={}\nstderr={}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
    }

    /// I5: calling `run_notice` with a real `tauri::Context` on Linux when
    /// neither `DISPLAY` nor `WAYLAND_DISPLAY` is set exits `1` cleanly with
    /// keeper's fixed locked sentence on stderr and never panics in `tao`/GTK.
    #[cfg(target_os = "linux")]
    #[test]
    fn headless_linux_run_notice_exits_1_without_panicking() {
        let locked_sentence =
            keeper_wire_api::sentence(Code::Unavailable, keeper_wire_api::STATE_LOCKED);
        if std::env::var_os("KEEPER_TEST_HEADLESS_NOTICE").is_some() {
            let context: tauri::Context<tauri::Wry> = tauri::generate_context!();
            run_notice(context, locked_sentence);
            return;
        }
        let exe = std::env::current_exe().expect("test binary");
        let out = std::process::Command::new(exe)
            .args([
                "launch::tests::headless_linux_run_notice_exits_1_without_panicking",
                "--exact",
                "--nocapture",
            ])
            .env_clear()
            .env("KEEPER_TEST_HEADLESS_NOTICE", "1")
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .output()
            .expect("child test runs");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(1), "stderr={stderr}");
        assert!(stderr.contains(locked_sentence), "stderr={stderr}");
        assert!(
            !stderr.contains("panicked at"),
            "headless refusal must never panic: {stderr}"
        );
    }
}
