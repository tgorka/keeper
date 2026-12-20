//! `keeperd`'s agents server (story E05 S1, decision D-1): keeper-core's one
//! `Hq` — this device's replicas, their Syncular links and the device
//! credential — built and run by `keeperd`, so the domains stay open and in
//! sync while no window is (E05-REQ-01, E05-REQ-02). keeper's window in
//! daemon mode builds none (INV-1: one owner of `hq/`).
//!
//! - [`DaemonPlatform`] is keeper-core's platform port with no window: the
//!   locked data directory, the keychain through [`crate::secrets`] (the
//!   window's own rule on Linux, quiet but for the start check), and honest
//!   no-ops for the rest.
//! - [`install_layers`] installs keeper-core's settings layers once per
//!   process, with the keys the `Hq` reads from `keeper.db`
//!   (`agents.server_url`, `agents.default`, `agents.view_mode`,
//!   `device.name`, `ui.default_agent_chooser_dismissed`: [`KEEPER_DB_KEYS`])
//!   read there once, read-only, and held as overrides, so no `get_setting`
//!   of theirs opens `keeper.db` (decision D-3; `keeperd` never writes,
//!   creates or migrates it).
//! - [`DaemonHq`] builds the `Hq`, checks the credential once
//!   ([`preflight`]), and starts it in the background.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, PoisonError, Weak};
use std::time::Duration;

use keeper_core::config::{AppLayers, LayerSource, LayerTier, SettingOverride};
use keeper_core::error::{CoreError, PlatformError};
use keeper_core::hq::{DeviceHosts, Hq};
use keeper_core::platform::Platform;
use keeper_ports::server::ServerUrl;
use tokio::sync::watch;

use crate::secrets::{SecretError, Secrets};
use crate::state::StateError;

/// The keys `keeperd`'s `Hq` reads from `keeper.db`, fed as overrides
/// (decision D-3). Beyond the plan's three, the narrower reading: with
/// `device.name` the `Hq` names this device as the window recorded it and
/// never re-registers it, and `ui.default_agent_chooser_dismissed` is read
/// by `Hq::default_agent`, which the `agents` module answers from — without
/// it keeper-core would open `keeper.db` itself (and create it where the
/// app never ran).
pub const KEEPER_DB_KEYS: [&str; 5] = [
    "agents.server_url",
    "agents.default",
    "agents.view_mode",
    "device.name",
    "ui.default_agent_chooser_dismissed",
];

/// keeper-core's platform port in `keeperd`: no window, no browser, no
/// notification centre.
pub struct DaemonPlatform {
    data_dir: PathBuf,
    secrets: Arc<dyn Secrets>,
}

impl DaemonPlatform {
    #[must_use]
    pub fn new(data_dir: PathBuf, secrets: Arc<dyn Secrets>) -> Self {
        Self { data_dir, secrets }
    }
}

fn keychain(error: SecretError) -> CoreError {
    CoreError::Platform(PlatformError::Keychain(error.to_string()))
}

fn unsupported(what: &str) -> CoreError {
    CoreError::Platform(PlatformError::Unsupported(format!(
        "{what} is not available in keeper's background service"
    )))
}

impl Platform for DaemonPlatform {
    fn data_dir(&self) -> Result<PathBuf, CoreError> {
        Ok(self.data_dir.clone())
    }
    fn keychain_set(&self, key: &str, value: &str) -> Result<(), CoreError> {
        self.secrets.set(key, value).map_err(keychain)
    }
    fn keychain_get(&self, key: &str) -> Result<Option<String>, CoreError> {
        self.secrets.get(key).map_err(keychain)
    }
    fn keychain_delete(&self, key: &str) -> Result<(), CoreError> {
        self.secrets.delete(key).map_err(keychain)
    }
    fn open_url(&self, _: &str) -> Result<(), CoreError> {
        Err(unsupported("opening a browser"))
    }
    fn notify(&self, _: &str, _: &str, _: &keeper_core::vm::NotifyTarget) -> Result<(), CoreError> {
        // No notification centre: keeper's window shows what it shows.
        tracing::debug!(target: "keeper::daemon", "a notification is not shown by keeper's background service");
        Ok(())
    }
    fn sidecar_path(&self, _: &str) -> Result<PathBuf, CoreError> {
        Err(unsupported("a sidecar"))
    }
    fn exclude_from_backup(&self, _: &Path) -> Result<(), CoreError> {
        Ok(())
    }
    fn set_badge_count(&self, _: Option<u32>) -> Result<(), CoreError> {
        Ok(())
    }
}

/// The settings layers for `data_dir` under `home` (none: no file layer)
/// on host `host`: the files' stack ([`keeper_core::config::load_app_layers`]),
/// then each of [`KEEPER_DB_KEYS`] no file sets, as `keeper.db` holds it
/// (`""` when it holds none, which every getter reads as unset). `keeper.db`
/// is opened read-only and never created ([`crate::state::read_keeper_db`]).
pub fn layers(data_dir: &Path, home: Option<&Path>, host: &str) -> Result<AppLayers, StateError> {
    let files = home.map_or_else(AppLayers::default, |home| {
        keeper_core::config::load_app_layers(home, host)
    });
    let wanted = unset(&files);
    let stored = if wanted.is_empty() {
        Vec::new()
    } else {
        crate::state::read_keeper_db(data_dir, &wanted)?
    };
    Ok(held(files, data_dir, &stored))
}

/// The keys of [`KEEPER_DB_KEYS`] no file of `layers` sets.
fn unset(layers: &AppLayers) -> Vec<&'static str> {
    KEEPER_DB_KEYS
        .iter()
        .copied()
        .filter(|key| !layers.overrides.contains_key(*key))
        .collect()
}

/// `layers` with each key of [`KEEPER_DB_KEYS`] no file sets held as
/// `stored` names it, `""` when it does not.
fn held(mut layers: AppLayers, data_dir: &Path, stored: &[(&'static str, String)]) -> AppLayers {
    let source = LayerSource {
        // Not a file layer: what the window last stored, held for this
        // process. Nothing shows its tier ("set by a file" is the window's).
        tier: LayerTier::UserGlobalMachine,
        path: data_dir.join(crate::state::KEEPER_DB),
        folder: None,
        account: None,
        repo_host: None,
    };
    for key in unset(&layers) {
        let value = stored
            .iter()
            .find(|(k, _)| *k == key)
            .map(|(_, value)| value.clone())
            .unwrap_or_default();
        layers.overrides.insert(
            key.to_owned(),
            SettingOverride {
                value,
                source: source.clone(),
            },
        );
    }
    layers
}

/// [`layers`] for `data_dir` under `$HOME` and this machine's host label,
/// installed once for the process (keeper-core's `config::install`; a
/// second call is ignored). A `keeper.db` that does not read installs the
/// files' stack with those keys unset, logged: `keeperd` then holds no
/// agents server and opens no domain.
pub fn install_layers(data_dir: &Path) {
    static INSTALLED: std::sync::OnceLock<()> = std::sync::OnceLock::new();
    INSTALLED.get_or_init(|| {
        let home = dirs::home_dir();
        let host = keeper_core::config::read_host_label();
        let installed = layers(data_dir, home.as_deref(), &host).unwrap_or_else(|error| {
            tracing::warn!(target: "keeper::daemon", %error, "keeper.db did not read; keeper's background service holds no agents server");
            let files = home.as_deref().map_or_else(AppLayers::default, |home| {
                keeper_core::config::load_app_layers(home, &host)
            });
            held(files, data_dir, &[])
        });
        keeper_core::config::install(installed);
    });
}

/// What the system calls this device (empty when it does not say), and
/// the name it goes by: the one set in Settings, else the system's (the
/// window's `account_ipc::device_hosts`).
#[must_use]
pub fn device_hosts(data_dir: &Path) -> DeviceHosts {
    let label = keeper_core::config::read_host_label();
    let system = if label == "unknown-host" {
        String::new()
    } else {
        label
    };
    let name = keeper_core::device_name::read(data_dir, &system)
        .map(|vm| vm.name)
        .unwrap_or_else(|error| {
            tracing::warn!(target: "keeper::daemon", %error, "this device's name does not read; the system's is used");
            system.clone()
        });
    DeviceHosts { system, name }
}

/// What the credential check found ([`preflight`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Preflight {
    /// No agents server set, or its credential read: start the `Hq`.
    Ready,
    /// The secret store answered, with no credential for the server set:
    /// the `Hq` starts and opens unpaired.
    NoCredential,
    /// The secret store did not answer (why): the check is asked again
    /// ([`DaemonHq::start`]'s backoff) and the `Hq` starts once it answers.
    Silent(String),
}

/// The check alone, saying nothing: with an agents server set (`server`,
/// as `agents.server_url` reads), whether its keychain item
/// (`agents-server/<server>`) reads, and the server it names. Only the
/// start's first check may `prompt` (the desktop's unlock dialog); a retry
/// reads quietly, so a locked keyring is asked again with no dialog
/// (security review, finding 2).
fn check(
    server: Option<&str>,
    secrets: &dyn Secrets,
    prompt: bool,
) -> (Preflight, Option<ServerUrl>) {
    let Some(raw) = server else {
        return (Preflight::Ready, None);
    };
    let Ok(Some(server)) = ServerUrl::parse(raw) else {
        return (Preflight::Ready, None);
    };
    let key = format!("agents-server/{}", server.as_str());
    let read = if prompt {
        secrets.get_prompting(&key)
    } else {
        secrets.get(&key)
    };
    let found = match read {
        Ok(Some(_)) => Preflight::Ready,
        Ok(None) => Preflight::NoCredential,
        Err(error) => Preflight::Silent(error.to_string()),
    };
    (found, Some(server))
}

/// The credential check before the `Hq` starts ([`check`]). A store that
/// errs, or answers no item, logs exactly one warning naming the server and
/// the domains kept for it (`hq/servers/<server>/domains.json`), which stay
/// closed until a credential reads. The start's one check that may raise
/// the desktop's unlock prompt ([`Secrets::get_prompting`]).
pub fn preflight(data_dir: &Path, server: Option<&str>, secrets: &dyn Secrets) -> Preflight {
    let (found, server) = check(server, secrets, true);
    let why = match &found {
        Preflight::Ready => return found,
        Preflight::NoCredential => "it holds no credential for this server".to_owned(),
        Preflight::Silent(why) => why.clone(),
    };
    let Some(server) = server else {
        return found;
    };
    let kept: Vec<String> = keeper_core::hq::databases::load_domains(data_dir, &server)
        .domains
        .into_iter()
        .map(|domain| domain.name)
        .collect();
    tracing::warn!(
        target: "keeper::daemon",
        server = %server.as_str(),
        domains = %kept.join(","),
        %why,
        "the secret store did not answer; these domains stay closed: {}",
        if kept.is_empty() { "none kept".to_owned() } else { kept.join(", ") }
    );
    found
}

/// The first wait before the credential check is asked again.
pub const RETRY_FIRST: Duration = Duration::from_secs(5);
/// The longest wait between two checks.
pub const RETRY_MAX: Duration = Duration::from_secs(60);

/// keeper-core's approval cards open a drive's domain through keeperd's own
/// files opener (`crate::ports::open_files`), with its transfer, so a
/// drive-write card offers Allow. It holds the `Hq` weakly: the `Hq` holds
/// it.
struct CardFiles(Weak<Hq>);

impl keeper_core::hq::approvals::card::DriveFiles for CardFiles {
    fn open(&self, domain: &str) -> Result<keeper_files::Files, String> {
        let hq = self
            .0
            .upgrade()
            .ok_or_else(|| "keeper's agents server has stopped".to_owned())?;
        crate::ports::open_files(&hq, domain)
    }
}

/// `keeperd`'s `Hq`, and whether its start has ended (opened, failed, or
/// held back by [`preflight`]).
#[derive(Clone)]
pub struct DaemonHq {
    hq: Arc<Hq>,
    ready: Arc<AtomicBool>,
    /// `true` once [`Self::shutdown`] has run: held across `Hq::start`, so a
    /// start and the shutdown never interleave, and no start runs after it
    /// (security review, finding 1).
    gate: Arc<tokio::sync::Mutex<bool>>,
    /// The start's task, aborted and awaited by [`Self::shutdown`].
    task: Arc<std::sync::Mutex<Option<tokio::task::JoinHandle<()>>>>,
    data_dir: PathBuf,
    secrets: Arc<dyn Secrets>,
    /// Set by [`Self::shutdown`]: the credential check's retries end.
    stopping: Arc<watch::Sender<bool>>,
    /// The credential check's backoff ([`RETRY_FIRST`], [`RETRY_MAX`]).
    retry: (Duration, Duration),
}

impl DaemonHq {
    /// The `Hq` over `data_dir` with this install's secret store, built but
    /// not started ([`Self::start`]). Building touches no file.
    #[must_use]
    pub fn open(data_dir: &Path) -> Self {
        Self::open_with(data_dir, crate::secrets::this_install())
    }

    /// [`Self::open`] over `secrets`.
    #[must_use]
    pub fn open_with(data_dir: &Path, secrets: Arc<dyn Secrets>) -> Self {
        let platform = Arc::new(DaemonPlatform::new(
            data_dir.to_path_buf(),
            Arc::clone(&secrets),
        ));
        let hosts_dir = data_dir.to_path_buf();
        let hq = Hq::new(
            platform,
            Arc::new(keeper_replica::SyncularOpener),
            Arc::new(keeper_core::hq::routes::HttpRoutes::new()),
            Arc::new(keeper_core::hq::signin::NoAccount),
            "keeper".to_owned(),
            move || device_hosts(&hosts_dir),
        );
        // A drive-write approval card reads the file from the drive's domain
        // under the download grant (120.2), as the app's window does.
        hq.set_card_files(Arc::new(CardFiles(Arc::downgrade(&hq))));
        Self::over(hq, data_dir, secrets, false)
    }

    /// An `Hq` a test already started: ready at once.
    #[must_use]
    pub fn started(hq: Arc<Hq>, data_dir: &Path) -> Self {
        Self::over(hq, data_dir, Arc::new(NoSecrets), true)
    }

    fn over(hq: Arc<Hq>, data_dir: &Path, secrets: Arc<dyn Secrets>, ready: bool) -> Self {
        Self {
            hq,
            ready: Arc::new(AtomicBool::new(ready)),
            gate: Arc::new(tokio::sync::Mutex::new(false)),
            task: Arc::new(std::sync::Mutex::new(None)),
            data_dir: data_dir.to_path_buf(),
            secrets,
            stopping: Arc::new(watch::channel(false).0),
            retry: (RETRY_FIRST, RETRY_MAX),
        }
    }

    /// The credential check retried from `first`, doubling to `max` (a
    /// test's).
    #[must_use]
    pub fn with_retry(mut self, first: Duration, max: Duration) -> Self {
        self.retry = (first, max);
        self
    }

    /// The `Hq`.
    #[must_use]
    pub fn hq(&self) -> Arc<Hq> {
        Arc::clone(&self.hq)
    }

    /// Whether its start has ended.
    #[must_use]
    pub fn is_ready(&self) -> bool {
        self.ready.load(Ordering::Acquire)
    }

    /// Check the credential, then start the `Hq` in the background, unless
    /// it is ready already. `ended` runs once the start has ended, however
    /// it ended, and again when a held-back start runs later.
    ///
    /// - No server, or its credential read: the `Hq` starts.
    /// - The store answered with no credential: one warning, and the `Hq`
    ///   starts anyway (unpaired).
    /// - The store did not answer: one warning; the start counts as ended
    ///   (nothing waits for it), and the check is asked again, quietly, from
    ///   [`RETRY_FIRST`] doubling to [`RETRY_MAX`], until it answers (then
    ///   the `Hq` starts) or [`Self::shutdown`] ends it.
    ///
    /// Must run inside a tokio runtime.
    pub fn start(&self, ended: impl Fn() + Send + Sync + 'static) {
        if self.is_ready() {
            ended();
            return;
        }
        let this = self.clone();
        let task = tokio::spawn(async move {
            let first = this.checked(true).await;
            if let Some(Preflight::Silent(_)) = first {
                this.ready.store(true, Ordering::Release);
                ended();
                if !this.retried().await {
                    return;
                }
                tracing::info!(target: "keeper::daemon", "the secret store answered; keeper's background service opens this device's domains");
            } else if first.is_none() {
                // Stopped, or the check did not finish.
                this.ready.store(true, Ordering::Release);
                ended();
                return;
            }
            // Under the gate: a shutdown that came first is honoured, and one
            // that comes now waits for this start, then closes what it opened.
            let gate = this.gate.lock().await;
            if *gate {
                return;
            }
            match this.hq.start().await {
                Ok(()) => {
                    tracing::info!(target: "keeper::daemon", "keeper's background service opened this device's domains");
                }
                Err(error) => {
                    tracing::warn!(target: "keeper::daemon", %error, "keeper's background service could not start its agents server");
                }
            }
            drop(gate);
            this.ready.store(true, Ordering::Release);
            ended();
        });
        *self.task.lock().unwrap_or_else(PoisonError::into_inner) = Some(task);
    }

    /// The credential check (warning, and the start's one prompt, when
    /// `first`) on a thread of its own, raced against the stop: `None` when
    /// stopped or when it did not finish. A secret store's unlock prompt (up
    /// to its bound) blocks only that thread, never the runtime: a stop
    /// returns at once, and the runtime's drop never waits on the prompt
    /// (security review, finding 1). The thread touches no store.
    async fn checked(&self, first: bool) -> Option<Preflight> {
        let mut stopping = self.stopping.subscribe();
        if *stopping.borrow() {
            return None;
        }
        let dir = self.data_dir.clone();
        let secrets = Arc::clone(&self.secrets);
        let (sent, answer) = tokio::sync::oneshot::channel();
        let spawned = std::thread::Builder::new()
            .name("keeperd-credential".to_owned())
            .spawn(move || {
                // Through the overrides `install_layers` holds: never a read
                // of `keeper.db` here.
                let server = keeper_core::registry::get_agents_server_url(&dir)
                    .ok()
                    .flatten();
                let found = if first {
                    preflight(&dir, server.as_deref(), secrets.as_ref())
                } else {
                    check(server.as_deref(), secrets.as_ref(), false).0
                };
                let _ = sent.send(found);
            });
        if let Err(error) = spawned {
            tracing::error!(target: "keeper::daemon", %error, "the credential check did not start");
            return None;
        }
        tokio::select! {
            found = answer => match found {
                Ok(found) if !*self.stopping.borrow() => Some(found),
                Ok(_) => None,
                Err(_) => {
                    tracing::error!(target: "keeper::daemon", "the credential check did not finish");
                    None
                }
            },
            _ = stopping.wait_for(|stopped| *stopped) => None,
        }
    }

    /// Ask the check again, quietly (never a prompt), with the backoff,
    /// until the store answers (`true`) or the stop (`false`).
    async fn retried(&self) -> bool {
        let (mut wait, max) = self.retry;
        let mut stopping = self.stopping.subscribe();
        loop {
            if *stopping.borrow() {
                return false;
            }
            tokio::select! {
                () = tokio::time::sleep(wait) => {}
                _ = stopping.changed() => return false,
            }
            match self.checked(false).await {
                Some(Preflight::Silent(_)) => wait = (wait * 2).min(max),
                Some(_) => return true,
                None => return false,
            }
        }
    }

    /// Stop the `Hq`: the credential check and its retries end at once, a
    /// start in progress finishes and no start runs after this, the start's
    /// task is ended, and every replica the `Hq` opened is closed before
    /// this returns (INV-1, security review finding 1).
    pub async fn shutdown(&self) {
        self.stopping.send_replace(true);
        *self.gate.lock().await = true;
        let task = self
            .task
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .take();
        if let Some(task) = task {
            task.abort();
            let _ = task.await;
        }
        self.hq.shutdown().await;
    }
}

/// A store with nothing in it, for a test's started `Hq`.
struct NoSecrets;

impl Secrets for NoSecrets {
    fn get(&self, _: &str) -> Result<Option<String>, SecretError> {
        Ok(None)
    }
    fn set(&self, _: &str, _: &str) -> Result<(), SecretError> {
        Ok(())
    }
    fn delete(&self, _: &str) -> Result<(), SecretError> {
        Ok(())
    }
}
