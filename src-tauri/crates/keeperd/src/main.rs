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
#[cfg(target_os = "linux")]
mod unlock_host;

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
    #[cfg(target_os = "linux")]
    fn inspect_unopened(dir: &Path) -> (LockedState, keeper_key::UnlockDiag) {
        use keeper_key::UnlockDiag;
        let device = keeper_keyed::Device::new(dir, keeper_daemon::state::CORE).with_store_scan();
        match keeper_keyed::inspect(&device) {
            keeper_keyed::ProtectionStanding::Never
            | keeper_keyed::ProtectionStanding::Recovery => {
                // Distinguish missing envelope from unreadable/symlinked folder.
                let env_path = keeper_paths::protection::envelope_folder(dir).join("envelope");
                let diag = match std::fs::symlink_metadata(&env_path) {
                    Err(error) if error.kind() == io::ErrorKind::NotFound => {
                        UnlockDiag::EnvelopeMissing
                    }
                    _ => UnlockDiag::EnvelopeDamaged,
                };
                return (LockedState::Recovery, diag);
            }
            keeper_keyed::ProtectionStanding::Locked => {}
        }

        let env_path = keeper_paths::protection::envelope_folder(dir);
        let envelopes = match ReadOnlyFolder::open(&env_path) {
            Ok(folder) => folder,
            Err(error) => {
                tracing::warn!(
                    file = "envelope",
                    %error,
                    "protection envelope folder cannot be read; recovery needed"
                );
                return (LockedState::Recovery, UnlockDiag::EnvelopeDamaged);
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
                return (LockedState::Recovery, UnlockDiag::LatchDiffers);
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
                return (LockedState::Recovery, UnlockDiag::LatchDiffers);
            }
        };
        let protection = keeper_vault::Protection::new(
            keeper_vault::Platform::Linux,
            keeper_vault::Folders { envelopes, latches },
        );
        match protection.check_unopened(true) {
            Ok(keeper_vault::Standing::Protected) => (LockedState::Locked, UnlockDiag::Ready),
            Ok(keeper_vault::Standing::Recovery | keeper_vault::Standing::Never) => {
                tracing::warn!(
                    file = "envelope",
                    "protection envelope is absent while protection stands; recovery needed"
                );
                (LockedState::Recovery, UnlockDiag::EnvelopeMissing)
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
                (LockedState::Recovery, UnlockDiag::from_vault_error(&error))
            }
        }
    }

    #[cfg(not(target_os = "linux"))]
    fn verify_vault_unopened(dir: &Path) -> LockedState {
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
                tracing::warn!(%error, "protection check requires recovery");
                LockedState::Recovery
            }
        }
    }

    /// Leave no dumps (`AD-17`): always sets `RLIMIT_CORE = 0`, and sets
    /// `PR_SET_DUMPABLE = 0` unless debug-only `KEEPER_TEST_DUMPABLE=1` is set
    /// for `/proc/<pid>/fd` inspection tests.
    #[cfg(target_os = "linux")]
    fn harden_protected_process() -> Result<(), u8> {
        #[cfg(debug_assertions)]
        let keep_dumpable =
            std::env::var_os("KEEPER_TEST_DUMPABLE").is_some_and(|value| value == "1");
        #[cfg(not(debug_assertions))]
        let keep_dumpable = false;

        if keep_dumpable {
            let none = rustix::process::Rlimit {
                current: Some(0),
                maximum: Some(0),
            };
            if let Err(error) = rustix::process::setrlimit(rustix::process::Resource::Core, none) {
                tracing::error!(%error, "keeperd could not set RLIMIT_CORE=0");
                return Err(EXIT_FAILURE);
            }
            return Ok(());
        }
        if let Err(error) = keeper_key::leave_no_dumps() {
            tracing::error!(%error, "keeperd could not disable core dumps and ptrace");
            return Err(EXIT_FAILURE);
        }
        Ok(())
    }

    enum ProtectionBoot {
        Never,
        Closed {
            state: LockedState,
            #[cfg(target_os = "linux")]
            keyed: keeper_keyed::Keyed,
            #[cfg(target_os = "linux")]
            sealed: Arc<keeper_sealed::SealedPort>,
        },
    }

    /// Whether anything of protection stands in `dir` (D-118), asked before a
    /// database opens. Installs `keeper-ports::sealed`'s side once per process:
    /// plain on `Never` (`INV-2`), locked [`keeper_sealed::SealedPort`] on
    /// `Closed`.
    fn tell(untold: keeper_keyed::Untold, dir: &Path) -> Result<ProtectionBoot, u8> {
        let device = keeper_keyed::Device::new(dir, keeper_daemon::state::CORE).with_store_scan();
        if keeper_keyed::inspect(&device) == keeper_keyed::ProtectionStanding::Never {
            if let Err(error) = untold.never_protected() {
                tracing::error!("{error}");
                return Err(EXIT_FAILURE);
            }
            keeper_ports::sealed::install_plain();
            return Ok(ProtectionBoot::Never);
        }

        #[cfg(target_os = "linux")]
        harden_protected_process()?;

        let keyed = match untold.locked(&device) {
            Ok(keyed) => keyed,
            Err(error) => {
                tracing::error!("{error}");
                return Err(EXIT_FAILURE);
            }
        };
        let sealed = Arc::new(keeper_sealed::SealedPort::locked());
        keeper_ports::sealed::install_side(
            Arc::clone(&sealed) as Arc<dyn keeper_ports::sealed::SmallFiles>
        );

        #[cfg(target_os = "linux")]
        let state = inspect_unopened(dir).0;
        #[cfg(not(target_os = "linux"))]
        let state = {
            let _ = (&keyed, &sealed);
            match keeper_keyed::inspect(&device) {
                keeper_keyed::ProtectionStanding::Locked => verify_vault_unopened(dir),
                _ => LockedState::Recovery,
            }
        };
        tracing::warn!(
            state = state.as_str(),
            "keeper's data on this device is closed"
        );
        Ok(ProtectionBoot::Closed {
            state,
            #[cfg(target_os = "linux")]
            keyed,
            #[cfg(target_os = "linux")]
            sealed,
        })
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
        let boot = match tell(untold, &dir) {
            Ok(boot) => boot,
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
        let (code, held) = match boot {
            ProtectionBoot::Never => runtime.block_on(serve(lock, service, notifier.as_ref())),
            #[cfg(target_os = "linux")]
            ProtectionBoot::Closed {
                state,
                keyed,
                sealed,
            } => runtime.block_on(serve_protected(
                lock,
                state,
                keyed,
                sealed,
                notifier.as_ref(),
            )),
            #[cfg(not(target_os = "linux"))]
            ProtectionBoot::Closed { state } => {
                runtime.block_on(serve_closed(lock, state, notifier.as_ref()))
            }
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

    /// Fetch the database key and all five sealing keys over `line` and pack
    /// them into a validated [`keeper_key::WindowKeysBundle`].
    #[cfg(target_os = "linux")]
    async fn fetch_window_keys_bundle(
        line: &keeper_key::Line,
        starts_locked: bool,
    ) -> Result<zeroize::Zeroizing<Vec<u8>>, keeper_runtime_api::OpError> {
        use keeper_vault::KeyName;
        let unavailable = || keeper_daemon::shell::device_locked();
        let db = line
            .key(KeyName::Database)
            .await
            .map_err(|_| unavailable())?;
        let mut sealing = Vec::with_capacity(keeper_key::SEALED_PURPOSES.len());
        for purpose in keeper_key::SEALED_PURPOSES {
            let key = line
                .key(KeyName::Sealing(purpose))
                .await
                .map_err(|_| unavailable())?;
            sealing.push(key);
        }
        let sealing: [keeper_vault::SingleKey; 5] =
            sealing.try_into().map_err(|_| unavailable())?;
        let bundle = keeper_key::WindowKeysBundle::new(starts_locked, db, sealing)
            .map_err(|_| unavailable())?;
        Ok(bundle.encode())
    }

    /// Fetch SQLCipher key and 5 sealing keys for `keeperd` itself.
    #[cfg(target_os = "linux")]
    async fn fetch_daemon_keys(
        line: &keeper_key::Line,
    ) -> Result<(keeper_keyed::Key, [keeper_vault::SealingKey; 5]), String> {
        use keeper_vault::KeyName;
        let db_single = line
            .key(KeyName::Database)
            .await
            .map_err(|e| format!("database key: {e}"))?;
        let db_key = db_single
            .database()
            .ok_or_else(|| "unexpected key kind for Database".to_owned())?;
        let sql_key = keeper_keyed::Key::raw(db_key.raw())
            .map_err(|e| format!("database key format: {e}"))?;
        let mut sealing = Vec::with_capacity(keeper_key::SEALED_PURPOSES.len());
        for purpose in keeper_key::SEALED_PURPOSES {
            let single = line
                .key(KeyName::Sealing(purpose))
                .await
                .map_err(|e| format!("sealing key {purpose:?}: {e}"))?;
            let key = single
                .sealing()
                .ok_or_else(|| format!("unexpected key kind for {purpose:?}"))?;
            sealing.push(key);
        }
        let sealing: [keeper_vault::SealingKey; 5] = sealing
            .try_into()
            .map_err(|_| "missing sealing keys".to_owned())?;
        Ok((sql_key, sealing))
    }

    /// Atomic rollback when `keeperd` fails to open stores after `keeper-key`
    /// entered `State::Open`: asks `keeper-key` to lock, settles and closes
    /// immediately (no stores were opened), and waits for confirmed
    /// `State::Locked` (or `Lost::Locked`). Returns `Ok(())` ONLY on confirmed
    /// lock; returns `Err(())` if rollback could not be confirmed (fatal).
    #[cfg(target_os = "linux")]
    async fn rollback_keeper_key(line: &keeper_key::Line) -> Result<(), ()> {
        use keeper_key::{Lost, Seen, State};
        let mut seen = line.seen();
        let _ = line.lock_by_hand().await;
        let _ = line.settled().await;
        let _ = line.closed().await;
        let waited = tokio::time::timeout(
            std::time::Duration::from_secs(50),
            seen.wait_for(|state| matches!(state, Seen::State(State::Locked) | Seen::Ended(_))),
        )
        .await;
        match waited {
            Ok(Ok(state)) => match *state {
                Seen::State(State::Locked) | Seen::Ended(Lost::Locked) => Ok(()),
                Seen::Ended(Lost::Line) => {
                    tracing::error!(
                        target: "keeper::daemon",
                        "keeper-key line ended before confirming State::Locked during rollback"
                    );
                    Err(())
                }
                _ => Err(()),
            },
            _ => {
                tracing::error!(
                    target: "keeper::daemon",
                    "timed out waiting for keeper-key to confirm State::Locked during rollback"
                );
                Err(())
            }
        }
    }

    #[cfg(target_os = "linux")]
    struct TrackedLine {
        line: Arc<keeper_key::Line>,
        /// `true` ONLY when this specific connection observed `State::Locked`
        /// (closed) at connect time; `false` when it connected to an
        /// already-open `keeper-key` (e.g. `keeperd` restart or reconnect).
        started_closed: bool,
        locked_epoch: u64,
    }

    #[cfg(target_os = "linux")]
    fn track_line(
        connected: keeper_key::Line,
        unlock_host: &crate::unlock_host::UnlockHost,
    ) -> TrackedLine {
        use keeper_key::{Seen, State};
        let started_closed = !matches!(
            *connected.seen().borrow(),
            Seen::State(State::Open { .. } | State::Closing { .. })
        );
        let locked_epoch = if started_closed {
            unlock_host.begin_locked_epoch()
        } else {
            unlock_host.current_epoch()
        };
        TrackedLine {
            line: Arc::new(connected),
            started_closed,
            locked_epoch,
        }
    }

    #[cfg(target_os = "linux")]
    async fn wait_line_opens(line: Option<&TrackedLine>) -> Result<(), keeper_key::Lost> {
        match line {
            Some(tracked) => tracked.line.opens().await,
            None => std::future::pending().await,
        }
    }

    /// Full Linux protected lifecycle (`E02-REQ-14..17`, `E02-REQ-23..26`,
    /// `AD-12`, `AD-13`): serves [`LockedHeadless`] while closed, launches the
    /// standalone unlock window on `open_window`, transitions atomically into
    /// open [`Headless`] once `keeper-key` opens and `keeper-keyed` proves the
    /// key on core stores (rolling back to confirmed `State::Locked` on any
    /// store failure), and returns to [`LockedHeadless`] on lock or `keeper-key`
    /// disconnect.
    #[cfg(target_os = "linux")]
    async fn serve_protected(
        lock: Arc<DataLock>,
        initial_state: LockedState,
        keyed: keeper_keyed::Keyed,
        sealed: Arc<keeper_sealed::SealedPort>,
        notifier: Option<&crate::notify::Notifier>,
    ) -> (u8, Option<keeper_daemon::Stopped>) {
        use keeper_key::{Line, Lost, Reason, Seen, State, UnlockDiag};
        use tokio::signal::unix::{signal, SignalKind};

        let (Ok(mut interrupt), Ok(mut terminate)) = (
            signal(SignalKind::interrupt()),
            signal(SignalKind::terminate()),
        ) else {
            tracing::error!("keeperd could not install its signal handlers");
            return (EXIT_FAILURE, None);
        };

        let data_dir = lock.data_dir().to_path_buf();
        let key_socket = keeper_wire_api::place::key_socket_path(&data_dir);
        let build = option_env!("KEEPER_BUILD_SHA").unwrap_or("dev").to_owned();
        let (retry_tx, mut retry_rx) =
            tokio::sync::mpsc::channel::<crate::unlock_host::RetryLineMsg>(8);
        let inspect: crate::unlock_host::DiagInspector =
            Arc::new(|dir: &Path| inspect_unopened(dir));
        let unlock_host = crate::unlock_host::UnlockHost::new(
            data_dir.clone(),
            Arc::clone(&inspect),
            retry_tx.clone(),
        );

        let mut held_lock = Some(lock);
        let mut locked_state = initial_state;
        let mut notified_ready = false;
        let mut line: Option<TrackedLine> = if locked_state == LockedState::Locked {
            Line::connect(&key_socket, &build)
                .await
                .ok()
                .map(|connected| track_line(connected, &unlock_host))
        } else {
            None
        };
        let mut reconnect_once = false;

        let notify_status = |notified_ready: &mut bool, status: &str| {
            if let Some(notifier) = notifier {
                if !*notified_ready {
                    *notified_ready = true;
                    notifier.notify(&format!("READY=1\nSTATUS={status}"));
                } else {
                    notifier.notify(&format!("STATUS={status}"));
                }
            }
        };

        loop {
            // Fast path: if the already-connected `Line` started Open/Closing
            // (e.g. `keeperd` restarted while `keeper-key` kept `K`), skip
            // starting `LockedHeadless` and attempt to open directly.
            let initial_already_open = line.as_ref().is_some_and(|t| !t.started_closed);

            let mut locked_headless = if initial_already_open {
                None
            } else {
                let Some(lock) = held_lock.take() else {
                    unlock_host.shutdown().await;
                    return (EXIT_FAILURE, None);
                };
                match LockedHeadless::start_with_open_window(
                    lock,
                    locked_state,
                    Some(unlock_host.open_window_handler()),
                ) {
                    Ok(headless) => {
                        notify_status(&mut notified_ready, locked_state.as_str());
                        Some(headless)
                    }
                    Err(error) => {
                        tracing::error!("{error}");
                        unlock_host.shutdown().await;
                        return (EXIT_FAILURE, None);
                    }
                }
            };

            // Wait while locked until `keeper-key` opens or a signal stops us.
            // `started_closed` is read from the ACTUAL connected `Line` (never
            // snapshotted before a retry/delayed `Line::connect`), so a
            // reconnect to an already-open `keeper-key` can never grant
            // `fresh_unlock = true`.
            let opened: TrackedLine = if initial_already_open {
                match line.take() {
                    Some(active) => active,
                    None => continue,
                }
            } else {
                loop {
                    let reconnect_delay = async {
                        if reconnect_once && line.is_none() && locked_state == LockedState::Locked {
                            tokio::time::sleep(std::time::Duration::from_millis(500)).await;
                        } else {
                            std::future::pending::<()>().await;
                        }
                    };
                    tokio::select! {
                        _ = interrupt.recv() => {
                            if let Some(notifier) = notifier {
                                notifier.notify("STOPPING=1");
                            }
                            unlock_host.begin_shutdown().await;
                            retry_rx.close();
                            while let Ok(ack) = retry_rx.try_recv() {
                                let _ = ack.send(false);
                            }
                            let stopped = match locked_headless.take() {
                                Some(headless) => Some(headless.stop_reporting().await),
                                None => None,
                            };
                            unlock_host.close_all().await;
                            return (EXIT_OK, stopped);
                        }
                        _ = terminate.recv() => {
                            if let Some(notifier) = notifier {
                                notifier.notify("STOPPING=1");
                            }
                            unlock_host.begin_shutdown().await;
                            retry_rx.close();
                            while let Ok(ack) = retry_rx.try_recv() {
                                let _ = ack.send(false);
                            }
                            let stopped = match locked_headless.take() {
                                Some(headless) => Some(headless.stop_reporting().await),
                                None => None,
                            };
                            unlock_host.close_all().await;
                            return (EXIT_OK, stopped);
                        }
                        Some(ack) = retry_rx.recv() => {
                            if line.is_none() {
                                let (state_now, _) = inspect(&data_dir);
                                locked_state = state_now;
                                if locked_state == LockedState::Locked {
                                    if let Ok(connected) = Line::connect(&key_socket, &build).await {
                                        line = Some(track_line(connected, &unlock_host));
                                        reconnect_once = false;
                                    }
                                }
                            }
                            let ready_closed = line.as_ref().is_some_and(|tracked| {
                                tracked.started_closed
                                    && matches!(
                                        *tracked.line.seen().borrow(),
                                        Seen::State(State::Locked)
                                    )
                            });
                            let _ = ack.send(ready_closed);
                        }
                        () = reconnect_delay => {
                            reconnect_once = false;
                            if line.is_none() {
                                if let Ok(connected) = Line::connect(&key_socket, &build).await {
                                    line = Some(track_line(connected, &unlock_host));
                                }
                            }
                        }
                        outcome = wait_line_opens(line.as_ref()) => {
                            match outcome {
                                Ok(()) => {
                                    if let Some(active) = line.take() {
                                        break active;
                                    }
                                }
                                Err(Lost::Locked | Lost::Line) => {
                                    line = None;
                                    reconnect_once = true;
                                }
                            }
                        }
                    }
                }
            };
            let TrackedLine {
                line: opened_line,
                started_closed: from_locked_transition,
                locked_epoch,
            } = opened;

            // Transition Locked -> Open: fetch derived keys, prove on core DBs,
            // unlock SealedPort. On ANY failure, roll back atomically to
            // confirmed `State::Locked` BEFORE reporting `StoreDamaged` (and
            // never report `StoreDamaged` if rollback itself failed).
            let unlocked_stores = match fetch_daemon_keys(&opened_line).await {
                Ok((sql_key, sealing_keys)) => {
                    match keyed.unlock(sql_key, keeper_keyed::Core::MustBeThere) {
                        Ok(()) => match sealed.unlock_keys(sealing_keys) {
                            Ok(()) => Ok(()),
                            Err(error) => {
                                keyed.lock();
                                Err(format!("sealed port unlock: {error}"))
                            }
                        },
                        Err(error) => Err(format!("database key proof failed: {error}")),
                    }
                }
                Err(error) => Err(error),
            };

            if let Err(reason) = unlocked_stores {
                tracing::error!(
                    target: "keeper::daemon",
                    reason,
                    "stores failed to open after keeper-key opened; rolling back to State::Locked"
                );
                match rollback_keeper_key(&opened_line).await {
                    Ok(()) => {
                        unlock_host.send_failed(UnlockDiag::StoreDamaged).await;
                    }
                    Err(()) => {
                        if let Some(notifier) = notifier {
                            notifier.notify("STOPPING=1");
                        }
                        unlock_host.begin_shutdown().await;
                        retry_rx.close();
                        while let Ok(ack) = retry_rx.try_recv() {
                            let _ = ack.send(false);
                        }
                        let stopped = match locked_headless.take() {
                            Some(headless) => Some(headless.stop_reporting().await),
                            None => None,
                        };
                        unlock_host
                            .send_failed(UnlockDiag::ServiceUnavailable)
                            .await;
                        unlock_host.close_all().await;
                        return (EXIT_FAILURE, stopped);
                    }
                }
                drop(opened_line);
                // `keeper-key` exits with Renew (75) after locking so systemd
                // restarts it fresh; schedule one delayed reconnect and resume
                // serving LockedHeadless.
                line = None;
                reconnect_once = true;
                if let Some(headless) = locked_headless.take() {
                    let stopped = headless.stop_reporting().await;
                    if stopped.lock_kept {
                        unlock_host.shutdown().await;
                        return (EXIT_FAILURE, Some(stopped));
                    }
                    held_lock = Some(stopped.lock);
                }
                continue;
            }

            // Consume any verified fresh-unlock continuation token BEFORE
            // binding the open `wire.sock` (still under `LockedHeadless`), so
            // `KeyAccepted` is bound to this exact transition epoch.
            let fresh_link = if from_locked_transition {
                unlock_host.take_triggered_if_accepted(locked_epoch).await
            } else {
                unlock_host.close_all().await;
                None
            };

            // Drain LockedHeadless to reclaim `Arc<DataLock>` before opening
            // the full `Headless` service on the same socket and lock.
            let data_lock = if let Some(headless) = locked_headless.take() {
                let stopped = headless.stop_reporting().await;
                if stopped.lock_kept {
                    let _ = sealed.lock(std::time::Duration::from_secs(5));
                    keyed.lock();
                    if rollback_keeper_key(&opened_line).await.is_ok() {
                        unlock_host.send_failed(UnlockDiag::StoreDamaged).await;
                    } else {
                        unlock_host
                            .send_failed(UnlockDiag::ServiceUnavailable)
                            .await;
                    }
                    unlock_host.shutdown().await;
                    return (EXIT_FAILURE, Some(stopped));
                }
                stopped.lock
            } else {
                match held_lock.take() {
                    Some(lock) => lock,
                    None => {
                        let _ = sealed.lock(std::time::Duration::from_secs(5));
                        keyed.lock();
                        if rollback_keeper_key(&opened_line).await.is_ok() {
                            unlock_host.send_failed(UnlockDiag::StoreDamaged).await;
                        } else {
                            unlock_host
                                .send_failed(UnlockDiag::ServiceUnavailable)
                                .await;
                        }
                        unlock_host.shutdown().await;
                        return (EXIT_FAILURE, None);
                    }
                }
            };

            let key_line = Arc::clone(&opened_line);
            let window_keys: keeper_daemon::WindowKeySource =
                Arc::new(move |fresh_unlock: bool| {
                    let key_line = Arc::clone(&key_line);
                    // `fresh_unlock == false` => `starts_locked = true` (E02-REQ-26).
                    Box::pin(
                        async move { fetch_window_keys_bundle(&key_line, !fresh_unlock).await },
                    )
                });

            install_layers();
            let hq = DaemonHq::open(&data_dir);
            let headless =
                match Headless::start_protected(data_lock, build.clone(), Some(hq), window_keys) {
                    Ok(headless) => headless,
                    Err(error) => {
                        tracing::error!(
                            target: "keeper::daemon",
                            %error,
                            "open keeperd failed to start; rolling back to State::Locked"
                        );
                        let _ = sealed.lock(std::time::Duration::from_secs(5));
                        keyed.lock();
                        if rollback_keeper_key(&opened_line).await.is_ok() {
                            unlock_host.send_failed(UnlockDiag::StoreDamaged).await;
                        } else {
                            unlock_host
                                .send_failed(UnlockDiag::ServiceUnavailable)
                                .await;
                        }
                        unlock_host.shutdown().await;
                        return (EXIT_FAILURE, None);
                    }
                };

            let status_word = if headless.store().switched_on() {
                "catalogue"
            } else {
                "launcher"
            };
            notify_status(&mut notified_ready, status_word);

            // Spawn the fresh-unlocked continuation window ONLY when `fresh_link`
            // was explicitly confirmed by the active unlock child for this locked
            // transition, and send `Opened` ONLY when `open_window_fresh`
            // actually spawned it (never on error or coalesced concurrent start).
            if let Some(link) = fresh_link {
                match headless.open_window_fresh(link).await {
                    Ok(()) => {
                        unlock_host.send_opened().await;
                    }
                    Err(error) => {
                        tracing::warn!(
                            target: "keeper::daemon",
                            reason = %error.reason,
                            "keeperd could not spawn the fresh-unlocked window"
                        );
                        unlock_host
                            .send_failed(UnlockDiag::ServiceUnavailable)
                            .await;
                        // Close the unlock child cleanly so no orphaned `unlock_mode`
                        // remains alive after `keeperd` enters `Open` (where `retry_rx`
                        // is no longer polled).
                        unlock_host.close_all().await;
                    }
                }
            } else {
                // Opened externally / no fresh continuation — close any standing
                // unlock window cleanly without emitting a misleading error.
                unlock_host.close_all().await;
            }

            // Serve Open until a signal stops `keeperd` (preserving `K` in
            // `keeper-key`) OR `keeper-key` transitions to `Shutting`/`Locked`/disconnect.
            let mut seen = opened_line.seen();
            let mut settled_sent = false;
            enum OpenEnd {
                Signal,
                Shutting,
                Gone,
            }
            let end = loop {
                {
                    let current = *seen.borrow();
                    match current {
                        Seen::State(State::Shutting { .. }) => break OpenEnd::Shutting,
                        Seen::State(State::Locked) | Seen::Ended(_) => break OpenEnd::Gone,
                        Seen::State(State::Closing { reason, .. })
                            if reason != Reason::Deadline && !settled_sent =>
                        {
                            settled_sent = true;
                            let _ = opened_line.settled().await;
                            continue;
                        }
                        _ => {}
                    }
                }
                tokio::select! {
                    _ = interrupt.recv() => break OpenEnd::Signal,
                    _ = terminate.recv() => break OpenEnd::Signal,
                    changed = seen.changed() => {
                        if changed.is_err() {
                            break OpenEnd::Gone;
                        }
                    }
                }
            };

            match end {
                OpenEnd::Signal => {
                    if let Some(notifier) = notifier {
                        notifier.notify("STOPPING=1");
                    }
                    tracing::info!(target: "keeper::daemon", "protected keeperd is stopping");
                    let stopped = headless.stop_reporting().await;
                    let _ = sealed.lock(std::time::Duration::from_secs(5));
                    keyed.lock();
                    unlock_host.shutdown().await;
                    return (EXIT_OK, Some(stopped));
                }
                OpenEnd::Shutting | OpenEnd::Gone => {
                    tracing::info!(
                        target: "keeper::daemon",
                        "keeper-key is locking or disconnected; closing stores and returning to Locked"
                    );
                    let stopped = headless.stop_reporting().await;
                    let _ = sealed.lock(std::time::Duration::from_secs(5));
                    keyed.lock();
                    let unlock_host_ref = &unlock_host;
                    let line_ref = &opened_line;
                    let transition = finish_open_lock_transition(
                        matches!(end, OpenEnd::Shutting),
                        stopped.lock_kept,
                        move || async move {
                            unlock_host_ref.close_all().await;
                            let _ = line_ref.closed().await;
                            let _ = tokio::time::timeout(
                                std::time::Duration::from_secs(10),
                                seen.wait_for(|state| {
                                    matches!(state, Seen::State(State::Locked) | Seen::Ended(_))
                                }),
                            )
                            .await;
                        },
                    )
                    .await;
                    drop(opened_line);
                    match transition {
                        LockTransition::ExitFailure => {
                            unlock_host.shutdown().await;
                            return (EXIT_FAILURE, Some(stopped));
                        }
                        LockTransition::ReturnToLocked => {
                            unlock_host.close_all().await;
                            held_lock = Some(stopped.lock);
                            locked_state = inspect(&data_dir).0;
                            line = None;
                            reconnect_once = true;
                        }
                    }
                }
            }
        }
    }

    /// Outcome of finishing an open protected session on `OpenEnd::Shutting`
    /// or `OpenEnd::Gone`.
    #[cfg(target_os = "linux")]
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum LockTransition {
        /// All stores, drivers, search/private warmer, and replicas confirmed
        /// shutdown (`!stopped.lock_kept`), `closed()` was sent when shutting,
        /// and `keeperd` may return to `LockedHeadless`.
        ReturnToLocked,
        /// Stop was unconfirmed (`stopped.lock_kept`): `closed()` was NOT sent,
        /// and `keeperd` must shut down its unlock host and exit `EXIT_FAILURE`
        /// while keeping `keeper.lock` until process exit.
        ExitFailure,
    }

    /// Check `stopped.lock_kept` (confirmed drain + driver/search/warmer join +
    /// replica closure) BEFORE sending `closed()` to `keeper-key`. When the
    /// stop is unconfirmed (`lock_kept == true`), exit without sending
    /// `closed()` so `keeper-key` never tears down the mount while a worker or
    /// replica handle may still be alive in this process.
    #[cfg(target_os = "linux")]
    async fn finish_open_lock_transition<F, Fut>(
        shutting: bool,
        lock_kept: bool,
        acknowledge_closed: F,
    ) -> LockTransition
    where
        F: FnOnce() -> Fut,
        Fut: std::future::Future<Output = ()>,
    {
        if lock_kept {
            tracing::error!(
                target: "keeper::daemon",
                "open keeperd could not confirm clean store/replica shutdown during lock transition; exiting without sending closed()"
            );
            return LockTransition::ExitFailure;
        }
        if shutting {
            acknowledge_closed().await;
        }
        LockTransition::ReturnToLocked
    }

    /// Serve the small locked service until a signal: holds `keeper.lock`,
    /// binds `wire.sock` answering only `open_window` and `"locked"` /
    /// `"recovery"`, and opens zero databases or network connections
    /// (D-118, AD-13, E02-REQ-16, INV-6).
    #[cfg(not(target_os = "linux"))]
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

        /// Regression test: during `OpenEnd::Shutting`, `keeperd` must check
        /// `stopped.lock_kept` BEFORE sending `closed()` to `keeper-key`. When
        /// `stopped.lock_kept == true` (unconfirmed stop — e.g. `stop_search` /
        /// private warmer timed out and `close_replicas` was skipped), `closed()`
        /// is NOT sent and `keeperd` exits `EXIT_FAILURE`. When `lock_kept == false`
        /// (confirmed clean stop), `closed()` IS sent and `keeperd` returns to
        /// `LockedHeadless`.
        #[cfg(target_os = "linux")]
        #[tokio::test]
        async fn open_lock_transition_skips_closed_when_stop_is_unconfirmed() {
            use std::sync::atomic::{AtomicBool, Ordering};
            use std::sync::Arc;

            use super::{finish_open_lock_transition, LockTransition};

            // Unconfirmed stop during Shutting -> MUST NOT send closed(), MUST ExitFailure.
            let sent_unconfirmed = Arc::new(AtomicBool::new(false));
            let flag = Arc::clone(&sent_unconfirmed);
            let outcome = finish_open_lock_transition(true, true, move || async move {
                flag.store(true, Ordering::SeqCst);
            })
            .await;
            assert_eq!(outcome, LockTransition::ExitFailure);
            assert!(
                !sent_unconfirmed.load(Ordering::SeqCst),
                "keeperd must not send closed() when stop was unconfirmed (lock_kept = true)"
            );

            // Confirmed clean stop during Shutting -> MUST send closed(), MUST ReturnToLocked.
            let sent_confirmed = Arc::new(AtomicBool::new(false));
            let flag = Arc::clone(&sent_confirmed);
            let outcome = finish_open_lock_transition(true, false, move || async move {
                flag.store(true, Ordering::SeqCst);
            })
            .await;
            assert_eq!(outcome, LockTransition::ReturnToLocked);
            assert!(
                sent_confirmed.load(Ordering::SeqCst),
                "keeperd must send closed() when stop confirmed clean (lock_kept = false)"
            );

            // Gone (line already disconnected): never calls closed(), still honors lock_kept.
            let sent_gone = Arc::new(AtomicBool::new(false));
            let flag = Arc::clone(&sent_gone);
            let outcome = finish_open_lock_transition(false, true, move || async move {
                flag.store(true, Ordering::SeqCst);
            })
            .await;
            assert_eq!(outcome, LockTransition::ExitFailure);
            assert!(!sent_gone.load(Ordering::SeqCst));

            let sent_gone_clean = Arc::new(AtomicBool::new(false));
            let flag = Arc::clone(&sent_gone_clean);
            let outcome = finish_open_lock_transition(false, false, move || async move {
                flag.store(true, Ordering::SeqCst);
            })
            .await;
            assert_eq!(outcome, LockTransition::ReturnToLocked);
            assert!(!sent_gone_clean.load(Ordering::SeqCst));
        }
    }
}
