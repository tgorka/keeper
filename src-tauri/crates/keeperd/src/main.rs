//! `keeperd`, keeper's background service (KD/AD-1, story E02 S2): keeper's
//! core with no window, on macOS and Linux.
//!
//! `keeperd [--data-dir <dir>] [--service]` (default: the app's data directory,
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
//! `--service` (story E03 S1, KD/AD-12) is how the person's service manager
//! starts it (`deploy/linux/keeperd.service`): the enabled unit is daemon
//! mode, so `daemon.mode` is not consulted and not written. Under systemd
//! (`$NOTIFY_SOCKET` set, Linux) it sends `READY=1` with a `STATUS=` line
//! once the lock is held and `wire.sock` is bound, and `STOPPING=1` when a
//! signal stops it; a held lock exits `3` before any `READY=1`.
//!
//! `--keep-key` as the first argument makes it another program altogether, the
//! keeper of the key on Linux ([`key_keeper`]).
//!
//! Exit codes: `0` stopped by a signal; `2` a usage error; `3` the data
//! directory's lock is held elsewhere, the directory is unsafe or cannot be
//! locked, or daemon mode is off for it (never with `--service`); `1` any
//! other failure to start. The unit restarts it on failure but not after
//! `2` or `3` (`RestartPreventExitStatus=2 3`).
//! Everything it says goes to stderr through `tracing` (`RUST_LOG`, default
//! `info`).

use std::process::ExitCode;

#[cfg(target_os = "linux")]
mod key_keeper;
mod notify;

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
    // Before anything of keeperd's: the keeper of the key is this program and
    // not this service. It opens no store and takes no `keeper.lock`.
    #[cfg(target_os = "linux")]
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new(key_keeper::MODE)) {
        return key_keeper::run();
    }
    #[cfg(feature = "native-kce")]
    if std::env::args_os().nth(1).as_deref()
        == Some(std::ffi::OsStr::new("--check-context-pairing"))
    {
        // Run as the installed, signed executable. Only the result leaves the
        // credential store. Never open or lock any data store in this mode,
        // and never prompt for credentials when local protection stands (I7).
        let Some(url) = std::env::args_os()
            .nth(2)
            .and_then(|v| v.into_string().ok())
        else {
            return EXIT_USAGE;
        };
        let app_dir = dirs::data_dir().map(|base| base.join(desktop::APP_DATA_DIR));
        if desktop::is_protected_for_pairing_check(app_dir.as_deref()) {
            tracing::warn!(
                "keeper's data on this device is closed; refusing context pairing credential check"
            );
            return EXIT_PREREQUISITE;
        }
        let secrets = keeper_daemon::secrets::this_install();
        return match secrets.get_prompting(&format!("agents-server/{url}")) {
            Ok(Some(value)) if !value.is_empty() => EXIT_OK,
            Ok(_) => EXIT_PREREQUISITE,
            Err(_) => EXIT_FAILURE,
        };
    }
    desktop::run()
}

#[cfg(any(target_os = "macos", target_os = "linux"))]
mod desktop {
    use std::ffi::OsString;
    use std::io;
    use std::path::{Path, PathBuf};
    use std::sync::Arc;

    use keeper_daemon::daemon_hq::{install_layers, DaemonHq};
    use keeper_daemon::{Headless, HeadlessError, LockedHeadless, LockedState};
    use keeper_wire_api::{DataLock, LockError};

    use super::{EXIT_FAILURE, EXIT_OK, EXIT_PREREQUISITE, EXIT_USAGE};

    /// The app's data directory's name under the platform's data directory
    /// (keeper-core's `container::DATA_DIR_NAME`, as keeper-cli names it).
    pub(super) const APP_DATA_DIR: &str = "dev.tgorka.keeper";

    const USAGE: &str = "usage: keeperd [--data-dir <dir>] [--service]";

    /// What the command line asked for.
    struct Args {
        /// `--data-dir`, or the app's data directory.
        dir: PathBuf,
        /// `--service`: started by the person's service manager.
        service: bool,
    }

    fn args() -> Result<Args, u8> {
        let mut args = std::env::args_os().skip(1);
        let mut chosen = None;
        let mut service = false;
        while let Some(arg) = args.next() {
            let text = arg.to_string_lossy();
            if text == "--service" {
                service = true;
            } else if text == "--data-dir" {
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
            Some(dir) => Ok(Args { dir, service }),
            None => {
                tracing::error!("this platform names no data directory; pass --data-dir");
                Err(EXIT_FAILURE)
            }
        }
    }

    /// A data directory that does not exist yet is made private (0700), as
    /// the app makes it; one that exists is left to the lock's check.
    ///
    /// E02-REQ-14, INV-6, B3, I3: before creating a missing directory (for
    /// both `keeperd` and `keeperd --keep-key`), check whether protection
    /// stands (for example a surviving sibling `<dir>.latch`) and refuse
    /// without creating anything.
    pub(super) fn ensure(dir: &std::path::Path) -> Result<(), u8> {
        use std::os::unix::fs::DirBuilderExt as _;
        match std::fs::symlink_metadata(dir) {
            Ok(_) => return Ok(()),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => {
                tracing::error!(
                    dir = %dir.display(),
                    %error,
                    "the data directory cannot be inspected"
                );
                return Err(EXIT_FAILURE);
            }
        }
        let precheck = keeper_keyed::Device::new(dir, keeper_daemon::state::CORE).with_store_scan();
        if keeper_keyed::inspect(&precheck) != keeper_keyed::ProtectionStanding::Never {
            tracing::error!(
                dir = %dir.display(),
                "keeper's data directory is missing while protection stands; recovery is needed and nothing was created"
            );
            return Err(EXIT_FAILURE);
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

    #[cfg(feature = "native-kce")]
    pub(super) fn is_protected_for_pairing_check(dir: Option<&Path>) -> bool {
        let Some(dir) = dir else {
            return false;
        };
        let device = keeper_keyed::Device::new(dir, keeper_daemon::state::CORE).with_store_scan();
        keeper_keyed::inspect(&device) != keeper_keyed::ProtectionStanding::Never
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

    /// Read-only view of a protection folder that may not exist on disk yet.
    /// Every write method refuses with `Unsupported` so pre-unlock inspection
    /// can never mutate a byte (`INV-6`).
    struct ReadOnlyFolder(Option<keeper_vault::Dir>);

    impl ReadOnlyFolder {
        fn open(path: &Path) -> io::Result<Self> {
            match keeper_vault::Dir::open(path) {
                Ok(dir) => Ok(Self(Some(dir))),
                Err(error) if error.kind() == io::ErrorKind::NotFound => {
                    match std::fs::symlink_metadata(path) {
                        Err(meta) if meta.kind() == io::ErrorKind::NotFound => Ok(Self(None)),
                        Ok(_) => Err(io::Error::new(
                            io::ErrorKind::InvalidData,
                            "protection folder is not a real directory",
                        )),
                        Err(meta) => Err(meta),
                    }
                }
                Err(error) => Err(error),
            }
        }
    }

    impl keeper_vault::Folder for ReadOnlyFolder {
        type New = ();

        fn names(&self) -> io::Result<Vec<OsString>> {
            match &self.0 {
                Some(dir) => dir.names(),
                None => Ok(Vec::new()),
            }
        }

        fn read(&self, name: &str, most: usize) -> io::Result<Option<Vec<u8>>> {
            match &self.0 {
                Some(dir) => dir.read(name, most),
                None => Ok(None),
            }
        }

        fn create(&self, _: &str) -> io::Result<Self::New> {
            Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "read-only protection inspection",
            ))
        }

        fn write(&self, _: &mut Self::New, _: &[u8]) -> io::Result<()> {
            Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "read-only protection inspection",
            ))
        }

        fn sync(&self, _: Self::New) -> io::Result<()> {
            Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "read-only protection inspection",
            ))
        }

        fn sync_file(&self, _: &str) -> io::Result<bool> {
            Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "read-only protection inspection",
            ))
        }

        fn rename(&self, _: &str, _: &str) -> io::Result<()> {
            Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "read-only protection inspection",
            ))
        }

        fn remove(&self, _: &str) -> io::Result<bool> {
            Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "read-only protection inspection",
            ))
        }

        fn sync_folder(&self) -> io::Result<()> {
            Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "read-only protection inspection",
            ))
        }
    }

    /// Validates both envelope and latch (if present) through `keeper-vault`
    /// without a key and without writing a byte (vault format §48, §73, §75).
    fn verify_vault_unopened(dir: &Path) -> LockedState {
        #[cfg(target_os = "linux")]
        let platform = keeper_vault::Platform::Linux;
        #[cfg(target_os = "macos")]
        let platform = keeper_vault::Platform::MacOs;

        let env_path = keeper_paths::protection::envelope_folder(dir);
        let envelopes = match ReadOnlyFolder::open(&env_path) {
            Ok(folder) => folder,
            Err(error) => {
                tracing::warn!(
                    file = "envelope",
                    %error,
                    "protection envelope folder cannot be read; recovery needed"
                );
                return LockedState::Recovery;
            }
        };
        let latch_path = match keeper_paths::protection::latch_folder(dir) {
            Ok(path) => path,
            Err(error) => {
                tracing::warn!(
                    file = "latch",
                    %error,
                    "protection latch location cannot be resolved; recovery needed"
                );
                return LockedState::Recovery;
            }
        };
        let latches = match ReadOnlyFolder::open(&latch_path) {
            Ok(folder) => folder,
            Err(error) => {
                tracing::warn!(
                    file = "latch",
                    %error,
                    "protection latch folder cannot be read; recovery needed"
                );
                return LockedState::Recovery;
            }
        };
        let protection =
            keeper_vault::Protection::new(platform, keeper_vault::Folders { envelopes, latches });
        // `encrypted_store_found: true`: `keeper-keyed` already confirmed
        // protection stands here, so any race that drops the envelope never
        // degrades to `Never`.
        match protection.check_unopened(true) {
            Ok(keeper_vault::Standing::Protected) => LockedState::Locked,
            Ok(keeper_vault::Standing::Recovery | keeper_vault::Standing::Never) => {
                tracing::warn!(
                    file = "envelope",
                    "protection envelope is absent while protection stands; recovery needed"
                );
                LockedState::Recovery
            }
            Err(error) => {
                let file = match &error {
                    keeper_vault::VaultError::OtherVersion { file }
                    | keeper_vault::VaultError::Unreadable { file, .. }
                    | keeper_vault::VaultError::NotKept { file, .. } => *file,
                    keeper_vault::VaultError::Recovery(
                        keeper_vault::Recovery::EnvelopeMissing
                        | keeper_vault::Recovery::EnvelopeDamaged
                        | keeper_vault::Recovery::EnvelopeOlder,
                    ) => "envelope",
                    keeper_vault::VaultError::Recovery(keeper_vault::Recovery::LatchDiffers) => {
                        "latch"
                    }
                    _ => "unknown",
                };
                tracing::warn!(file, %error, "protection check requires recovery");
                LockedState::Recovery
            }
        }
    }

    /// Whether anything of protection stands in `dir` (D-118), asked before a
    /// database opens. Returns `None` when unprotected (`INV-2`), else the
    /// closed state (`Locked` or `Recovery`) for the small locked service.
    fn tell(untold: keeper_keyed::Untold, dir: &Path) -> Result<Option<LockedState>, u8> {
        let device = keeper_keyed::Device::new(dir, keeper_daemon::state::CORE).with_store_scan();
        let standing = match untold.without_a_key(std::slice::from_ref(&device)) {
            Ok(standing) => standing,
            Err(error) => {
                tracing::error!("{error}");
                return Err(EXIT_FAILURE);
            }
        };
        if standing == keeper_keyed::Standing::Nothing {
            return Ok(None);
        }
        let state = match keeper_keyed::inspect(&device) {
            // `without_a_key` already saw something/unknown; fail closed.
            keeper_keyed::ProtectionStanding::Never
            | keeper_keyed::ProtectionStanding::Recovery => LockedState::Recovery,
            keeper_keyed::ProtectionStanding::Locked => verify_vault_unopened(dir),
        };
        tracing::warn!(
            state = state.as_str(),
            "keeper's data on this device is closed"
        );
        Ok(Some(state))
    }

    pub(super) fn run() -> u8 {
        // No database file opens until `tell`.
        let untold = match keeper_keyed::begin() {
            Ok(untold) => untold,
            Err(error) => {
                tracing::error!("{error}");
                return EXIT_FAILURE;
            }
        };
        // Before any thread exists: `$NOTIFY_SOCKET` is taken out of the
        // environment, so nothing keeperd starts inherits it.
        let notifier = crate::notify::take();
        let Args { dir, service } = match args() {
            Ok(args) => args,
            Err(code) => return code,
        };
        if let Err(code) = ensure(&dir) {
            return code;
        }
        let lock = match lock(&dir) {
            Ok(lock) => Arc::new(lock),
            Err(code) => return code,
        };
        let locked = match tell(untold, &dir) {
            Ok(locked) => locked,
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
        let (code, held) = match locked {
            Some(state) => runtime.block_on(serve_closed(lock, state, notifier.as_ref())),
            None => runtime.block_on(serve(lock, service, notifier.as_ref())),
        };
        let lock_kept = held.as_ref().is_some_and(|stopped| stopped.lock_kept);
        let ended = finish(runtime);
        if let Some(stopped) = held {
            if lock_kept || !ended {
                // Something may still write: the kernel takes the lock back with the
                // process, and nobody has it before that.
                std::mem::forget(stopped.lock);
            } else {
                drop(stopped.lock);
            }
            tracing::info!(target: "keeper::daemon", lock_kept, "keeperd stopped");
        }
        code
    }

    /// Serve the small locked service until a signal: holds `keeper.lock`,
    /// binds `wire.sock` answering only `open_window` and `"locked"` /
    /// `"recovery"`, and opens zero databases or network connections
    /// (D-118, AD-13, E02-REQ-16, INV-6).
    async fn serve_closed(
        lock: Arc<DataLock>,
        state: LockedState,
        notifier: Option<&crate::notify::Notifier>,
    ) -> (u8, Option<keeper_daemon::Stopped>) {
        use tokio::signal::unix::{signal, SignalKind};
        let (Ok(mut interrupt), Ok(mut terminate)) = (
            signal(SignalKind::interrupt()),
            signal(SignalKind::terminate()),
        ) else {
            tracing::error!("keeperd could not install its signal handlers");
            return (EXIT_FAILURE, None);
        };
        let headless = match LockedHeadless::start(lock, state) {
            Ok(headless) => headless,
            Err(error) => {
                tracing::error!("{error}");
                return (EXIT_FAILURE, None);
            }
        };
        if let Some(notifier) = notifier {
            notifier.notify(&format!("READY=1\nSTATUS={}", state.as_str()));
        }
        tokio::select! {
            _ = interrupt.recv() => {}
            _ = terminate.recv() => {}
        }
        if let Some(notifier) = notifier {
            notifier.notify("STOPPING=1");
        }
        tracing::info!(
            target: "keeper::daemon",
            state = state.as_str(),
            "locked keeperd is stopping"
        );
        let stopped = headless.stop_reporting().await;
        (EXIT_OK, Some(stopped))
    }

    /// How long keeperd waits for its runtime's threads after its stop (the
    /// re-check of story E05 S2): they cannot be stopped, and the process
    /// exits past it.
    pub(super) const RUNTIME_LET_GO: std::time::Duration = std::time::Duration::from_secs(2);

    /// Let the runtime go, and say whether every task and thread of it ended. A
    /// command answered `DEADLINE_EXCEEDED` runs on in its task and may still
    /// write the ledger, and a thread may still join a replica: the lock is
    /// handed back only where nothing is left of either (INV-1). Nothing is
    /// waited for past [`RUNTIME_LET_GO`], whatever the stop said of the lock:
    /// what the stop does not know of could hold keeperd for ever.
    pub(super) fn finish(runtime: tokio::runtime::Runtime) -> bool {
        let began = std::time::Instant::now();
        runtime.shutdown_timeout(RUNTIME_LET_GO);
        began.elapsed() < RUNTIME_LET_GO
    }

    /// Serve until a signal: the exit code, and the lock once the socket
    /// has drained (`None` when keeperd did not start).
    async fn serve(
        lock: Arc<DataLock>,
        service: bool,
        notifier: Option<&crate::notify::Notifier>,
    ) -> (u8, Option<keeper_daemon::Stopped>) {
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
        // `keeper` beside this executable (Linux and macOS), under the service
        // manager too (story E03 S1, E03-REQ-15).
        let started = if service {
            Headless::start_service(lock, build, Some(hq))
        } else {
            Headless::start_installed(lock, build, Some(hq))
        };
        let headless = match started {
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
        // The lock is held and `wire.sock` bound: the service manager may
        // count keeperd started (E03-REQ-03).
        let state = if headless.store().switched_on() {
            "catalogue"
        } else {
            "launcher"
        };
        if let Some(notifier) = notifier {
            notifier.notify(&format!("READY=1\nSTATUS={state}"));
        }
        tokio::select! {
            _ = interrupt.recv() => {}
            _ = terminate.recv() => {}
        }
        if let Some(notifier) = notifier {
            notifier.notify("STOPPING=1");
        }
        tracing::info!(target: "keeper::daemon", "keeperd is stopping");
        #[cfg(debug_assertions)]
        if std::env::var("KEEPER_TEST_STALL").is_ok_and(|stalls| stalls == "job") {
            // Nobody waits for this one, and nobody knows of it.
            drop(tokio::task::spawn_blocking(|| {
                std::thread::sleep(std::time::Duration::from_secs(300));
            }));
        }
        let stopped = headless.stop_reporting().await;
        (EXIT_OK, Some(stopped))
    }

    #[cfg(test)]
    mod tests {
        use std::time::{Duration, Instant};

        use super::{finish, RUNTIME_LET_GO};

        fn runtime_with_a_stuck_job() -> tokio::runtime::Runtime {
            let runtime = tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
                .expect("a runtime");
            // A pass that does not end with the stop (a stuck upload).
            drop(runtime.spawn_blocking(|| std::thread::sleep(Duration::from_secs(30))));
            runtime
        }

        /// The re-check of story E05 S2: a blocking job still running does not
        /// hold keeperd past the let-go bound, and keeperd knows of it.
        #[test]
        fn a_stuck_blocking_job_does_not_hold_keeperd() {
            let runtime = runtime_with_a_stuck_job();
            let began = Instant::now();
            assert!(!finish(runtime), "it says that something runs on");
            assert!(began.elapsed() < RUNTIME_LET_GO + Duration::from_secs(2));
            let runtime = tokio::runtime::Runtime::new().expect("a runtime");
            assert!(finish(runtime));
        }

        /// The stop's one deadline fits the shipped unit's `TimeoutStopSec`,
        /// with room for the runtime to be let go and keeperd to exit.
        #[test]
        fn the_stop_fits_the_units_stop_timeout() {
            let unit = include_str!("../../../../deploy/linux/keeperd.service");
            let timeout: u64 = unit
                .lines()
                .find_map(|line| line.strip_prefix("TimeoutStopSec="))
                .and_then(|value| value.trim().parse().ok())
                .expect("the unit sets TimeoutStopSec");
            assert!(
                keeper_daemon::STOP_WITHIN + RUNTIME_LET_GO < Duration::from_secs(timeout),
                "{:?} + {:?} within {timeout} s",
                keeper_daemon::STOP_WITHIN,
                RUNTIME_LET_GO
            );
        }
    }
}
