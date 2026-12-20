//! `keeperd`, keeper's background service (KD/AD-1, story E02 S2): keeper's
//! core with no window, on macOS and Linux.
//!
//! `keeperd [--data-dir <dir>]` (default: the app's data directory,
//! `<data dir>/dev.tgorka.keeper`) takes `<data dir>/keeper.lock` before it
//! opens any store, opens `wire/state.db`, and — while `daemon.mode` is
//! `daemon` — serves `<data dir>/wire/wire.sock` under `Listener::Daemon`:
//! the launcher alone while the wire is off, the catalogue while it is on.
//! It owns `a2ui/a2ui.db` too, and keeper-core's agents server (story E05
//! S1): this device's replicas, their sync and the device credential, read
//! from the Secret Service (Linux) or the login keychain (macOS); the
//! agents server's address and this device's name are read from the app's
//! `keeper.db`, read-only, once at the start. It starts keeper's window — the `keeper`
//! beside this executable (on macOS the bundle's `Contents/MacOS/keeper`),
//! with one end of a socket pair — when a launcher's `open_window` finds none
//! attached (story E02 S3).
//! It stops on SIGINT or SIGTERM: streams end, calls in flight finish within
//! their deadline, the shell's pair ends, the socket is unlinked and the lock
//! released.
//!
//! Exit codes: `0` stopped by a signal; `2` a usage error; `3` the data
//! directory's lock is held elsewhere, the directory is unsafe or cannot be
//! locked, or daemon mode is off for it; `1` any other failure to start.
//! Everything it says goes to stderr through `tracing` (`RUST_LOG`, default
//! `info`).

use std::process::ExitCode;

/// Stopped by a signal.
#[cfg_attr(not(any(target_os = "macos", target_os = "linux")), allow(dead_code))]
const EXIT_OK: u8 = 0;
/// Any other failure to start.
const EXIT_FAILURE: u8 = 1;
/// A usage error.
#[cfg_attr(not(any(target_os = "macos", target_os = "linux")), allow(dead_code))]
const EXIT_USAGE: u8 = 2;
/// The lock is held elsewhere, the directory refused, or daemon mode off.
#[cfg_attr(not(any(target_os = "macos", target_os = "linux")), allow(dead_code))]
const EXIT_PREREQUISITE: u8 = 3;

fn log() {
    use tracing_subscriber::EnvFilter;
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .with_ansi(std::io::IsTerminal::is_terminal(&std::io::stderr()))
        .init();
}

fn main() -> ExitCode {
    log();
    ExitCode::from(run())
}

#[cfg(not(any(target_os = "macos", target_os = "linux")))]
fn run() -> u8 {
    tracing::error!("keeperd runs on macOS and Linux only; this build embeds keeper's core");
    EXIT_FAILURE
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
fn run() -> u8 {
    desktop::run()
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
mod desktop {
    use std::path::PathBuf;
    use std::sync::Arc;

    use keeper_daemon::daemon_hq::{install_layers, DaemonHq};
    use keeper_daemon::{Headless, HeadlessError};
    use keeper_wire_api::{DataLock, LockError};

    use super::{EXIT_FAILURE, EXIT_OK, EXIT_PREREQUISITE, EXIT_USAGE};

    /// The app's data directory's name under the platform's data directory
    /// (keeper-core's `container::DATA_DIR_NAME`, as keeper-cli names it).
    const APP_DATA_DIR: &str = "dev.tgorka.keeper";

    const USAGE: &str = "usage: keeperd [--data-dir <dir>]";

    /// `--data-dir`, or the app's data directory.
    fn data_dir() -> Result<PathBuf, u8> {
        let mut args = std::env::args_os().skip(1);
        let mut chosen = None;
        while let Some(arg) = args.next() {
            let text = arg.to_string_lossy();
            if text == "--data-dir" {
                let Some(dir) = args.next() else {
                    tracing::error!("{USAGE}");
                    return Err(EXIT_USAGE);
                };
                chosen = Some(PathBuf::from(dir));
            } else if let Some(dir) = text.strip_prefix("--data-dir=") {
                chosen = Some(PathBuf::from(dir));
            } else {
                tracing::error!(argument = %text, "{USAGE}");
                return Err(EXIT_USAGE);
            }
        }
        match chosen.or_else(|| dirs::data_dir().map(|base| base.join(APP_DATA_DIR))) {
            Some(dir) => Ok(dir),
            None => {
                tracing::error!("this platform names no data directory; pass --data-dir");
                Err(EXIT_FAILURE)
            }
        }
    }

    /// A data directory that does not exist yet is made private (0700), as
    /// the app makes it; one that exists is left to the lock's check.
    fn ensure(dir: &std::path::Path) -> Result<(), u8> {
        use std::os::unix::fs::DirBuilderExt as _;
        if dir.exists() {
            return Ok(());
        }
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)
            .map_err(|error| {
                tracing::error!(dir = %dir.display(), %error, "the data directory could not be made");
                EXIT_FAILURE
            })
    }

    /// The lock first (E02-REQ-03), before any store is opened.
    fn lock(dir: &std::path::Path) -> Result<DataLock, u8> {
        let holder = format!("keeperd, pid {}", std::process::id());
        DataLock::acquire(dir, &holder).map_err(|error| {
            tracing::error!("{error}");
            match error {
                LockError::Held { .. } | LockError::Unsafe(_) | LockError::Unsupported { .. } => {
                    EXIT_PREREQUISITE
                }
                LockError::Io { .. } => EXIT_FAILURE,
            }
        })
    }

    pub(super) fn run() -> u8 {
        let dir = match data_dir() {
            Ok(dir) => dir,
            Err(code) => return code,
        };
        if let Err(code) = ensure(&dir) {
            return code;
        }
        let lock = match lock(&dir) {
            Ok(lock) => Arc::new(lock),
            Err(code) => return code,
        };
        let runtime = match tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
        {
            Ok(runtime) => runtime,
            Err(error) => {
                tracing::error!(%error, "keeperd's runtime did not start");
                return EXIT_FAILURE;
            }
        };
        let (code, held) = runtime.block_on(serve(lock));
        // A command answered `DEADLINE_EXCEEDED` runs on in its task and may
        // still write the ledger: the lock is released only once the
        // runtime, and every task on it, is gone (INV-1).
        drop(runtime);
        if let Some(lock) = held {
            drop(lock);
            tracing::info!(target: "keeper::daemon", "keeperd stopped");
        }
        code
    }

    /// Serve until a signal: the exit code, and the lock once the socket
    /// has drained (`None` when keeperd did not start).
    async fn serve(lock: Arc<DataLock>) -> (u8, Option<Arc<DataLock>>) {
        use tokio::signal::unix::{signal, SignalKind};
        // The handlers exist before the socket does: a signal never finds
        // keeperd serving without them.
        let (Ok(mut interrupt), Ok(mut terminate)) = (
            signal(SignalKind::interrupt()),
            signal(SignalKind::terminate()),
        ) else {
            tracing::error!("keeperd could not install its signal handlers");
            return (EXIT_FAILURE, None);
        };
        let build = option_env!("KEEPER_BUILD_SHA").unwrap_or("dev").to_owned();
        // Story E05 S1: keeper-core's settings layers (the files) before
        // anything reads a setting; the agents server's own keys come from
        // `wire/state.db` once it is open (story E05 S2, D-3:
        // `Headless::start_installed` feeds them before the `Hq` starts);
        // then the agents server, built here and started once the mode
        // allows the start.
        let data_dir = lock.data_dir().to_path_buf();
        install_layers();
        let hq = DaemonHq::open(&data_dir);
        // Story E02 S3: `open_window` with no window starts the installed
        // `keeper` beside this executable (Linux and macOS).
        let headless = match Headless::start_installed(lock, build, Some(hq)) {
            Ok(headless) => headless,
            Err(error @ HeadlessError::Embedded) => {
                tracing::error!("{error}");
                return (EXIT_PREREQUISITE, None);
            }
            Err(error) => {
                tracing::error!("{error}");
                return (EXIT_FAILURE, None);
            }
        };
        tokio::select! {
            _ = interrupt.recv() => {}
            _ = terminate.recv() => {}
        }
        tracing::info!(target: "keeper::daemon", "keeperd is stopping");
        let lock = headless.stop().await;
        (EXIT_OK, Some(lock))
    }
}
