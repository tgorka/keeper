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
//!   seconds. Answered: exit 0. `UNAVAILABLE`: its sentence, exit 1. No
//!   answer: "keeper's background service is not answering", with Restart
//!   (the service manager's restart, never a kill) or Quit. Never an embed
//!   while `keeperd` holds the lock (INV-1).
//! - Held by the app, or anything else: the app's own path, as before.
//!
//! Its lines go to stderr: the app's log is not installed yet, and a
//! launcher that exits leaves nothing else.

use std::path::Path;
use std::time::{Duration, Instant};

use keeper_daemon::state::StateStore;
use keeper_daemon::HostState;
use keeper_daemon_api::DaemonMode;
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
    /// The app hosts keeper's core, holding the data directory's lock the
    /// launcher decided under when it held one (handed on, never dropped
    /// and asked for again: keeperd cannot take it in between).
    Embed(HostState, Option<DataLock>),
    /// `keeperd` took the frame, or refused it: exit with this code.
    Exit(i32),
    /// `keeperd` holds the lock and does not answer: offer to restart it.
    NotAnswering,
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

/// Decide, for `data_dir`, before anything opens it.
pub(crate) fn decide(data_dir: &Path) -> Launch {
    say(|| {
        let runtime = match tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
        {
            Ok(runtime) => runtime,
            Err(error) => {
                tracing::warn!(%error, "the launcher's runtime did not start; keeper embeds");
                return Launch::Embed(HostState::Embedded, None);
            }
        };
        runtime.block_on(decide_in(data_dir))
    })
}

async fn decide_in(data_dir: &Path) -> Launch {
    let lock = match acquire_past_launchers(data_dir).await {
        Ok(lock) => lock,
        Err(LockError::Held { holder, .. }) if held_by_daemon(&holder) => {
            return held_by_keeperd(data_dir).await;
        }
        Err(_) => return Launch::Embed(HostState::Embedded, None),
    };
    if mode_under(&lock) == DaemonMode::Embedded {
        return Launch::Embed(HostState::Embedded, Some(lock));
    }
    // Daemon mode: keeperd takes this lock itself; the launcher waits for it
    // without holding it.
    drop(lock);
    start_service(data_dir).await
}

/// The launcher's holder line.
fn launcher_holder() -> String {
    format!("keeper (the launcher), pid {}", std::process::id())
}

/// Ask for the data directory's lock as the launcher; while another
/// launcher holds it (it is deciding), ask again for up to
/// [`LAUNCHER_WAIT`] before answering who holds it.
async fn acquire_past_launchers(data_dir: &Path) -> Result<DataLock, LockError> {
    let until = Instant::now() + LAUNCHER_WAIT;
    loop {
        match DataLock::acquire(data_dir, &launcher_holder()) {
            Err(LockError::Held { holder, .. })
                if held_by_launcher(&holder) && Instant::now() < until =>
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
/// `keeperd` answered, `None` when nothing did.
async fn open_window(data_dir: &Path, within: Duration) -> Option<Result<(), (Code, String)>> {
    let answer = tokio::time::timeout(within, async {
        let client = Client::connect(data_dir, "keeper-launcher").await.ok()?;
        let answer = client.open_window(launch_link()).await;
        client.close().await;
        Some(answer)
    })
    .await
    .ok()??;
    Some(
        answer
            .map(|_| ())
            .map_err(|error| (error.code, error.message)),
    )
}

/// The `keeper://` link this launch was started with, if any.
fn launch_link() -> Option<String> {
    std::env::args()
        .skip(1)
        .find(|arg| arg.starts_with("keeper://") || arg.starts_with("dev.tgorka.keeper:"))
}

fn answered(answer: Result<(), (Code, String)>) -> Launch {
    match answer {
        Ok(()) => {
            tracing::info!("keeper's background service opens keeper's window");
            Launch::Exit(0)
        }
        Err((code, message)) => {
            tracing::error!(code = code.as_str(), "{message}");
            Launch::Exit(1)
        }
    }
}

/// Daemon mode with no `keeperd` holding the lock: ask the service manager,
/// then wait for it.
async fn start_service(data_dir: &Path) -> Launch {
    crate::shell_mode::service_manager(false);
    let until = Instant::now() + START_WAIT;
    while Instant::now() < until {
        if let Some(answer) = open_window(data_dir, RETRY.max(Duration::from_millis(500))).await {
            return answered(answer);
        }
        tokio::time::sleep(RETRY).await;
    }
    match acquire_past_launchers(data_dir).await {
        Ok(lock) => {
            tracing::warn!(
                host = "embedded_fallback",
                "{WITHOUT_SERVICE}: it did not answer within {} s",
                START_WAIT.as_secs()
            );
            Launch::Embed(HostState::EmbeddedFallback, Some(lock))
        }
        Err(LockError::Held { holder, .. }) if held_by_daemon(&holder) => {
            held_by_keeperd(data_dir).await
        }
        Err(_) => Launch::Embed(HostState::Embedded, None),
    }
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
    context.config_mut().app.windows.clear();
    let app = tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .setup(move |app| {
            offer_restart(app.handle(), message);
            Ok(())
        })
        .build(context);
    match app {
        Ok(app) => app.run(|_, _| {}),
        Err(error) => tracing::error!(%error, "keeper could not say why it did not open"),
    }
}

/// Offer Restart or Quit for keeper's background service, off the main
/// thread; either way the app then exits.
#[cfg(desktop)]
pub(crate) fn offer_restart(app: &tauri::AppHandle, message: &'static str) {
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
            crate::shell_mode::service_manager(true);
        }
        handle.exit(0);
    });
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used)]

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
        let Launch::Embed(HostState::Embedded, Some(lock)) = decide_in(dir.path()).await else {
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

    /// The app holding the lock: the app's own path, at once.
    #[tokio::test]
    async fn the_apps_lock_is_the_apps_path() {
        let dir = tempfile::tempdir().unwrap();
        let _held = DataLock::acquire(dir.path(), "keeper (the app), pid 7").unwrap();
        let asked = Instant::now();
        assert!(matches!(
            decide_in(dir.path()).await,
            Launch::Embed(HostState::Embedded, None)
        ));
        assert!(asked.elapsed() < Duration::from_secs(2));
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
            matches!(decided, Launch::Embed(HostState::Embedded, Some(_))),
            "{decided:?}"
        );
    }
}
