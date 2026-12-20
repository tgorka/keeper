//! `keeperd`'s agents server (story E05 S1, decision D-1): keeper-core's one
//! `Hq` — this device's replicas, their Syncular links and the device
//! credential — built and run by `keeperd`, so the domains stay open and in
//! sync while no window is (E05-REQ-01, E05-REQ-02). keeper's window in
//! daemon mode builds none (INV-1: one owner of `hq/`).
//!
//! - [`DaemonPlatform`] is keeper-core's platform port with no window: the
//!   locked data directory, the keychain through [`crate::secrets`] (the
//!   Secret Service only on Linux, D-2), and honest no-ops for the rest.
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
use std::sync::Arc;

use keeper_core::config::{AppLayers, LayerSource, LayerTier, SettingOverride};
use keeper_core::error::{CoreError, PlatformError};
use keeper_core::hq::{DeviceHosts, Hq};
use keeper_core::platform::Platform;
use keeper_ports::server::ServerUrl;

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

/// The credential check before the `Hq` starts: with an agents server set
/// (`server`, as `agents.server_url` reads), its keychain item (`agents-server/<server>`) must read. A store that
/// errs, or answers no item, logs exactly one warning naming the server and
/// the domains kept for it (`hq/servers/<server>/domains.json`), which then
/// stay closed; `Ok` with no server set, or the item there. A credential
/// kept only in the session's keyutils keyring is not read (D-2).
pub fn preflight(
    data_dir: &Path,
    server: Option<&str>,
    secrets: &dyn Secrets,
) -> Result<(), String> {
    let Some(raw) = server else {
        return Ok(());
    };
    let Ok(Some(server)) = ServerUrl::parse(raw) else {
        return Ok(());
    };
    let key = format!("agents-server/{}", server.as_str());
    let why = match secrets.get(&key) {
        Ok(Some(_)) => return Ok(()),
        Ok(None) => "it holds no credential for this server".to_owned(),
        Err(error) => error.to_string(),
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
    Err(why)
}

/// `keeperd`'s `Hq`, and whether its start has ended (opened, failed, or
/// skipped by [`preflight`]).
#[derive(Clone)]
pub struct DaemonHq {
    hq: Arc<Hq>,
    ready: Arc<AtomicBool>,
    data_dir: PathBuf,
    secrets: Arc<dyn Secrets>,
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
        Self {
            hq,
            ready: Arc::new(AtomicBool::new(false)),
            data_dir: data_dir.to_path_buf(),
            secrets,
        }
    }

    /// An `Hq` a test already started: ready at once.
    #[must_use]
    pub fn started(hq: Arc<Hq>, data_dir: &Path) -> Self {
        Self {
            hq,
            ready: Arc::new(AtomicBool::new(true)),
            data_dir: data_dir.to_path_buf(),
            secrets: Arc::new(NoSecrets),
        }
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
    /// it is ready already; `ended` runs once the start has ended, however
    /// it ended. Must run inside a tokio runtime.
    pub fn start(&self, ended: impl FnOnce() + Send + 'static) {
        if self.is_ready() {
            ended();
            return;
        }
        let this = self.clone();
        tokio::spawn(async move {
            let dir = this.data_dir.clone();
            let secrets = Arc::clone(&this.secrets);
            let checked = tokio::task::spawn_blocking(move || {
                // Through the overrides `install_layers` holds: never a read
                // of `keeper.db` here.
                let server = keeper_core::registry::get_agents_server_url(&dir)
                    .ok()
                    .flatten();
                preflight(&dir, server.as_deref(), secrets.as_ref())
            })
            .await;
            match checked {
                Ok(Ok(())) => match this.hq.start().await {
                    Ok(()) => {
                        tracing::info!(target: "keeper::daemon", "keeper's background service opened this device's domains");
                    }
                    Err(error) => {
                        tracing::warn!(target: "keeper::daemon", %error, "keeper's background service could not start its agents server");
                    }
                },
                // Said once by the preflight.
                Ok(Err(_)) => {}
                Err(error) => {
                    tracing::error!(target: "keeper::daemon", %error, "the credential check did not finish");
                }
            }
            this.ready.store(true, Ordering::Release);
            ended();
        });
    }

    /// Stop the `Hq`: no request after this returns, every replica closed.
    pub async fn shutdown(&self) {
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
