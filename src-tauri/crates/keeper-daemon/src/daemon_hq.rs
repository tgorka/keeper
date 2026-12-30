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
//! - [`install_layers`] installs keeper-core's frozen settings layer once
//!   per process: the settings files only. The keys the `Hq` reads that
//!   keeper-core would read from `keeper.db` (`agents.server_url`,
//!   `agents.default`, `agents.view_mode`, `device.name`,
//!   `ui.default_agent_chooser_dismissed`: [`AGENT_KEYS`]) live in
//!   `wire/state.db` since story E05 S2 (D-3) and reach keeper-core live
//!   through its account-layer slot ([`apply_agent_layers`]), so no
//!   `get_setting` of theirs opens `keeper.db` (`keeperd` never writes,
//!   creates or migrates it).
//! - [`DaemonHq`] builds the `Hq`, checks the credential once
//!   ([`preflight`]), and starts it in the background.
//! - The organisation account is the window's own (D-102): the descriptor it
//!   writes ([`Descriptor`]) and the session it keeps in the secret store, so
//!   the `Hq` here signs this device in, renews that and adopts a lapsed
//!   device by core's one set of rules (`keeper_hq_client::signin`). Signing
//!   a person in or out stays the window's, which says so
//!   (`hq_account_changed`).

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, PoisonError, Weak};
use std::time::{Duration, Instant, SystemTime};

use keeper_core::config::{AccountLayers, AppLayers, LayerSource, LayerTier, SettingOverride};
use keeper_core::error::{CoreError, PlatformError};
use keeper_core::org_account::descriptor::{self, AccountDescriptor};
use keeper_core::platform::Platform;
use keeper_hq_client::signin::OrgAccount;
use keeper_hq_client::{DeviceHosts, Hq};
use keeper_ports::server::ServerUrl;
use tokio::sync::watch;

use crate::secrets::{SecretError, Secrets};
use crate::state::StateStore;

/// The keys `keeperd`'s `Hq` reads that keeper-core would otherwise read from
/// `keeper.db` (decision D-3 of story E05 S1): since story E05 S2 they live
/// in `wire/state.db` ([`crate::state::AGENT_KEYS`]), copied there once from
/// `keeper.db`, read-only, and fed to keeper-core live through its
/// account-layer override slot ([`apply_agent_layers`]). `device.name` names
/// this device as the window recorded it, so the `Hq` never re-registers
/// it; `ui.default_agent_chooser_dismissed` is read by `Hq::default_agent`.
pub use crate::state::AGENT_KEYS;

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
        let written = self.secrets.set(key, value).map_err(keychain);
        if keeper_core::org_account::session::is_item(key) {
            keeper_core::org_account::session::note_changed();
        }
        written
    }
    fn keychain_get(&self, key: &str) -> Result<Option<String>, CoreError> {
        self.secrets.get(key).map_err(keychain)
    }
    fn keychain_delete(&self, key: &str) -> Result<(), CoreError> {
        let deleted = self.secrets.delete(key).map_err(keychain);
        if keeper_core::org_account::session::is_item(key) {
            keeper_core::org_account::session::note_changed();
        }
        deleted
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

/// The settings files' layers under `home` (none: no file layer) on host
/// `host` ([`keeper_core::config::load_app_layers`]): what keeper-core's
/// frozen layer holds in `keeperd`. No stored value is held there (story
/// E05 S2, D-3): those are [`agent_layers`]', live.
#[must_use]
pub fn file_layers(home: Option<&Path>, host: &str) -> AppLayers {
    home.map_or_else(AppLayers::default, |home| {
        keeper_core::config::load_app_layers(home, host)
    })
}

/// The keys of [`AGENT_KEYS`] a settings file of `layers` sets: the file
/// keeps deciding them, so the account layer leaves them out.
#[must_use]
pub fn file_set(layers: &AppLayers) -> Vec<&'static str> {
    AGENT_KEYS
        .iter()
        .copied()
        .filter(|key| layers.overrides.contains_key(*key))
        .collect()
}

/// The keys a settings file set when [`install_layers`] ran (none before,
/// and in a process that never ran it).
static FILE_SET: std::sync::OnceLock<Vec<&'static str>> = std::sync::OnceLock::new();

/// The settings files' layers under `$HOME` and this machine's host label,
/// installed once for the process as keeper-core's frozen layer
/// (`config::install`; a second call is ignored); the keys of
/// [`AGENT_KEYS`] a file sets, which [`apply_agent_layers`] then leaves to
/// the file. Reads no `keeper.db`.
pub fn install_layers() -> &'static [&'static str] {
    FILE_SET.get_or_init(|| {
        let home = dirs::home_dir();
        let host = keeper_core::config::read_host_label();
        let files = file_layers(home.as_deref(), &host);
        let set = file_set(&files);
        keeper_core::config::install(files);
        set
    })
}

/// The keys [`install_layers`] found a file setting.
#[must_use]
pub fn files_set() -> &'static [&'static str] {
    FILE_SET.get().map_or(&[], Vec::as_slice)
}

/// keeper-core's account-layer overrides for `values` (each of
/// [`AGENT_KEYS`] as `wire/state.db` holds it, `None` unset): every key no
/// file sets (`file_set`), held as stored, `""` when unset — which every
/// getter reads as unset, so no `get_setting` of theirs opens `keeper.db`.
#[must_use]
pub fn agent_layers(
    data_dir: &Path,
    values: &[(&'static str, Option<String>)],
    file_set: &[&str],
) -> AccountLayers {
    let source = LayerSource {
        // Not a file: what `keeperd` keeps in `wire/state.db`. Below every
        // file tier that may set these keys, and never shown as a file.
        tier: LayerTier::UserGlobalMachine,
        path: data_dir.join(crate::state::STATE_DB),
        folder: None,
        account: None,
        repo_host: None,
    };
    let mut layers = AccountLayers::default();
    for key in AGENT_KEYS {
        if file_set.contains(&key) {
            continue;
        }
        let value = values
            .iter()
            .find(|(k, _)| *k == key)
            .and_then(|(_, value)| value.clone())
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

/// Feed keeper-core `store`'s [`AGENT_KEYS`] through its stored-settings
/// fallback slot (`config::install_stored_settings`), leaving `file_set`'s
/// keys to their file (and below the personal drive's `settings/keeper.toml`
/// layer): at `keeperd`'s start before its `Hq` reads them, and after every
/// write of them. keeper-core reads them at once, and never opens `keeper.db`
/// for them.
pub fn apply_agent_layers(store: &StateStore, file_set: &[&str]) {
    let layers = agent_layers(store.data_dir(), &store.agent_settings(), file_set);
    let values = layers
        .overrides
        .into_iter()
        .map(|(key, over)| (key, over.value))
        .collect();
    keeper_core::config::install_stored_settings(values);
}

/// Load and install the last good copy of `settings/keeper.toml` at `keeperd`
/// startup, before `Hq` or the network answers. Call only after
/// [`apply_agent_layers`] so `device_hosts` never touches `keeper.db`.
pub fn install_cached_drive_settings(data_dir: &Path) {
    keeper_hq_client::drive_settings::install_cached_at_boot_lazy(data_dir, || {
        let hosts = device_hosts(data_dir);
        keeper_hq_client::drive_settings::boot_device_facts(
            data_dir,
            &hosts.name,
            keeper_core::org_account::layout::DeviceClass::Desktop,
        )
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

/// The account's descriptor as `keeperd` reads it: the file keeper's window
/// writes ([`descriptor::path_in`]), read at every question and never kept.
/// A session belongs to the descriptor it was made under and is deleted under
/// another (`session::load_bound_session`), so one remembered from before the
/// person set up another account would cost them their new sign-in.
struct Descriptor {
    path: PathBuf,
    /// Why it did not read, said once until that changes.
    fault: std::sync::Mutex<Option<String>>,
}

impl Descriptor {
    fn new(path: PathBuf) -> Self {
        Self {
            path,
            fault: std::sync::Mutex::default(),
        }
    }

    fn read(&self) -> Option<AccountDescriptor> {
        let (found, fault) = match descriptor::load(&self.path) {
            Ok(found) => (found, None),
            Err(fault) => (None, Some(fault.to_string())),
        };
        let mut said = self.fault.lock().unwrap_or_else(PoisonError::into_inner);
        if *said != fault {
            if let Some(fault) = &fault {
                tracing::warn!(target: "keeper::daemon", %fault, "the account's descriptor does not read; this device signs in to its agents server once it does");
            }
            *said = fault;
        }
        found
    }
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
    preflight_with_server(data_dir, server, secrets).0
}

fn preflight_with_server(
    data_dir: &Path,
    server: Option<&str>,
    secrets: &dyn Secrets,
) -> (Preflight, Option<ServerUrl>) {
    let (found, server) = check(server, secrets, true);
    let why = match &found {
        Preflight::Ready => return (found, server),
        Preflight::NoCredential => "it holds no credential for this server".to_owned(),
        Preflight::Silent(why) => why.clone(),
    };
    let Some(server) = server else {
        return (found, None);
    };
    let kept: Vec<String> = keeper_hq_client::databases::load_domains(data_dir, &server)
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
    (found, Some(server))
}

/// The first wait before the credential check is asked again.
pub const RETRY_FIRST: Duration = Duration::from_secs(5);
/// The longest wait between two checks.
pub const RETRY_MAX: Duration = Duration::from_secs(60);
/// Minimum interval between manual retry wakes (such as reopening Settings
/// while the keyring is closed).
const WAKE_COOLDOWN: Duration = Duration::from_secs(1);

/// keeper-core's approval cards open a drive's domain through keeperd's own
/// files opener (`crate::ports::open_files`), with its transfer, so a
/// drive-write card offers Allow. It holds the `Hq` weakly: the `Hq` holds
/// it.
struct CardFiles(Weak<Hq>);

impl keeper_hq_client::approvals::card::DriveFiles for CardFiles {
    fn open(&self, domain: &str) -> Result<keeper_files::Files, String> {
        let hq = self
            .0
            .upgrade()
            .ok_or_else(|| "keeper's agents server has stopped".to_owned())?;
        crate::ports::open_files(&hq, domain)
    }
}

/// Read-only view of whether an OIDC account descriptor is configured on this
/// installation and, if so, which principal `(iss, sub)` is currently signed
/// in. Accountless consent (`stored_subject == None`) is ONLY eligible under
/// [`AccountPrincipalState::NoAccountConfigured`]; once an account descriptor
/// exists, consent MUST match the exact signed-in principal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AccountPrincipalState {
    /// No `account.toml` descriptor exists on this device.
    NoAccountConfigured,
    /// An `account.toml` descriptor exists, but no bound session is signed in.
    SignedOut,
    /// An `account.toml` descriptor exists and this exact SHA-256 `(iss, sub)`
    /// principal hash is currently signed in.
    SignedIn(String),
}

/// Read-only lookup of this daemon's current [`AccountPrincipalState`], or
/// `Err(())` when the descriptor or secret store could not be read.
pub type SubjectReader = Arc<dyn Fn() -> Result<AccountPrincipalState, ()> + Send + Sync>;

/// Subset of [`AccountDescriptor`] governing [`AccountPrincipalState`].
#[derive(Clone, PartialEq, Eq)]
struct PrincipalDescriptorKey {
    id: String,
    name: String,
    issuer: String,
    client_id: String,
    token_endpoint: Option<String>,
    required_role: Option<String>,
}

impl PrincipalDescriptorKey {
    fn of(d: &AccountDescriptor) -> Self {
        Self {
            id: d.id.clone(),
            name: d.name.clone(),
            issuer: d.auth.issuer.clone(),
            client_id: d.auth.client_id.clone(),
            token_endpoint: d.auth.endpoints.token.clone(),
            required_role: d.auth.required_role.clone(),
        }
    }
}

#[derive(Default)]
struct PrincipalCacheState {
    descriptor_key: Option<PrincipalDescriptorKey>,
    session_gen: u64,
    consent_gen: u64,
    lock_mtime: Option<SystemTime>,
    cached: Option<AccountPrincipalState>,
    /// Last confirmed signed-in subject hash for its descriptor binding:
    /// preserved if a subsequent secret-store read fails because the keyring
    /// locked or crashed mid-run.
    last_signed_in: Option<(PrincipalDescriptorKey, String)>,
}

/// In-memory cache around read-only OIDC principal lookups so steady-state
/// replica/settings-preview ticks never poll the OS keyring, while invalidating
/// immediately on descriptor changes, in-process session writes, cross-process
/// `account/session.lock` updates, or `hq_account_changed` consent bumps, and
/// keeping the last signed-in principal across mid-run keyring lock/crash.
struct PrincipalCache {
    data_dir: PathBuf,
    account_toml: PathBuf,
    secrets: Arc<dyn Secrets>,
    state: std::sync::Mutex<PrincipalCacheState>,
}

impl PrincipalCache {
    fn new(data_dir: PathBuf, account_toml: PathBuf, secrets: Arc<dyn Secrets>) -> Self {
        Self {
            data_dir,
            account_toml,
            secrets,
            state: std::sync::Mutex::default(),
        }
    }

    fn read(&self) -> Result<AccountPrincipalState, ()> {
        let d = match descriptor::load_readonly_nofollow(&self.account_toml) {
            Ok(Some(d)) => d,
            Ok(None) => {
                let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
                state.descriptor_key = None;
                state.cached = None;
                state.last_signed_in = None;
                return Ok(AccountPrincipalState::NoAccountConfigured);
            }
            Err(_) => return Err(()),
        };
        let key = PrincipalDescriptorKey::of(&d);
        let item_key = keeper_core::org_account::session::session_key(&d.id);
        let session_gen = keeper_core::org_account::session::change_generation();
        let consent_gen = crate::state::preview_consent_generation();
        let lock_mtime = keeper_core::org_account::session::lock_mtime(&self.data_dir, &item_key);
        {
            let state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            if state.descriptor_key.as_ref() == Some(&key)
                && state.session_gen == session_gen
                && state.consent_gen == consent_gen
                && state.lock_mtime == lock_mtime
            {
                if let Some(cached) = &state.cached {
                    return Ok(cached.clone());
                }
            }
        }
        let raw = self.secrets.get(&item_key);
        let unchanged = keeper_core::org_account::session::change_generation() == session_gen
            && crate::state::preview_consent_generation() == consent_gen;
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        let raw = match raw {
            Ok(raw) => raw,
            Err(_) => {
                if let Some((held_key, hash)) = &state.last_signed_in {
                    if held_key == &key {
                        let preserved = AccountPrincipalState::SignedIn(hash.clone());
                        if unchanged {
                            state.descriptor_key = Some(key);
                            state.session_gen = session_gen;
                            state.consent_gen = consent_gen;
                            state.lock_mtime = lock_mtime;
                            state.cached = Some(preserved.clone());
                        }
                        return Ok(preserved);
                    }
                }
                state.cached = None;
                return Err(());
            }
        };
        let Some(raw) = raw else {
            state.last_signed_in = None;
            let out = AccountPrincipalState::SignedOut;
            if unchanged {
                state.descriptor_key = Some(key);
                state.session_gen = session_gen;
                state.consent_gen = consent_gen;
                state.lock_mtime = lock_mtime;
                state.cached = Some(out.clone());
            } else {
                state.cached = None;
            }
            return Ok(out);
        };
        let Ok(session) =
            serde_json::from_str::<keeper_core::org_account::session::StoredSession>(&raw)
        else {
            state.cached = None;
            return Err(());
        };
        if !session.matches_binding(&keeper_core::org_account::session::Binding::session(&d))
            || session.check_roles(&d).is_err()
        {
            state.last_signed_in = None;
            let out = AccountPrincipalState::SignedOut;
            if unchanged {
                state.descriptor_key = Some(key);
                state.session_gen = session_gen;
                state.consent_gen = consent_gen;
                state.lock_mtime = lock_mtime;
                state.cached = Some(out.clone());
            } else {
                state.cached = None;
            }
            return Ok(out);
        }
        let hash = crate::state::preview_subject_hash(&session.iss, &session.sub);
        let out = AccountPrincipalState::SignedIn(hash.clone());
        state.last_signed_in = Some((key.clone(), hash));
        if unchanged {
            state.descriptor_key = Some(key);
            state.session_gen = session_gen;
            state.consent_gen = consent_gen;
            state.lock_mtime = lock_mtime;
            state.cached = Some(out.clone());
        } else {
            state.cached = None;
        }
        Ok(out)
    }
}

/// Resolves the required `ACCOUNT_SETTINGS_PREVIEW_SUBJECT` value for
/// `(principal, ownership)`, or `None` when the combination is disqualified
/// (Round 9, P0 #1):
/// - `SignedIn(cur)` requires `VerifiedOidc { subject_hash == cur }`.
/// - `NoAccountConfigured` requires `Manual { server, actor_id }` (bound to
///   `preview_manual_subject_hash(server, actor_id)`) or `Unpaired` (`None`).
///   An `UnverifiedOidc` or `VerifiedOidc` pairing is NEVER accepted under
///   `NoAccountConfigured`.
/// - `SignedOut` never matches.
pub(crate) fn expected_subject_for_pairing(
    principal: &AccountPrincipalState,
    ownership: &keeper_hq_client::PairingOwnership,
) -> Option<Option<String>> {
    match (principal, ownership) {
        (
            AccountPrincipalState::SignedIn(cur),
            keeper_hq_client::PairingOwnership::VerifiedOidc { subject_hash },
        ) if subject_hash == cur => Some(Some(cur.clone())),
        (
            AccountPrincipalState::NoAccountConfigured,
            keeper_hq_client::PairingOwnership::Manual { server, actor_id },
        ) => Some(Some(
            keeper_core::org_account::session::preview_manual_subject_hash(server, actor_id),
        )),
        (
            AccountPrincipalState::NoAccountConfigured,
            keeper_hq_client::PairingOwnership::Unpaired,
        ) => Some(None),
        _ => None,
    }
}

/// Checks whether a stored `ACCOUNT_SETTINGS_PREVIEW_SUBJECT` value is
/// authorized for BOTH `principal` AND `ownership` (Round 9, P0 #1).
pub(crate) fn consent_matches_pairing(
    stored_subject: Option<&str>,
    principal: &AccountPrincipalState,
    ownership: &keeper_hq_client::PairingOwnership,
) -> bool {
    let Some(expected) = expected_subject_for_pairing(principal, ownership) else {
        return false;
    };
    stored_subject == expected.as_deref()
}

/// Whose the list of what arrives here is ([`crate::arrivals_here`]): the person's who is
/// signed in and has this pairing, as for the preview. A device paired by a code is its
/// actor's, also while somebody is signed in to an account its server does not take: what
/// arrives goes by the pairing alone, as it always did, and nothing of the account is told.
pub(crate) fn arrivals_subject_for(
    principal: &AccountPrincipalState,
    ownership: &keeper_hq_client::PairingOwnership,
) -> Option<String> {
    match (principal, ownership) {
        (
            AccountPrincipalState::SignedIn(_),
            keeper_hq_client::PairingOwnership::Manual { server, actor_id },
        ) => Some(crate::arrivals_here::by_code(server, actor_id)),
        _ => expected_subject_for_pairing(principal, ownership)?,
    }
}

/// What `keeperd`'s replicas may hold of the person's own settings.
pub(crate) struct DaemonConsentPolicy {
    pub(crate) data_dir: PathBuf,
    pub(crate) subject_reader: SubjectReader,
    pub(crate) hq: Arc<std::sync::OnceLock<std::sync::Weak<Hq>>>,
    pub(crate) arrivals: crate::arrivals_here::Watch,
}

impl DaemonConsentPolicy {
    fn may_hold_settings(&self) -> bool {
        if !crate::state::may_work_now(&self.data_dir) {
            return false;
        }
        let read = |key: &str| crate::state::read_setting_readonly(&self.data_dir, key);
        // What arrives is transcribed here by the same records, whatever the person said
        // of the preview.
        let kept = self
            .arrivals
            .kept(|| crate::arrivals_here::Kept::read(read));
        if kept == Some(crate::arrivals_here::Kept::NotYet) {
            return true;
        }
        let listed = kept.filter(crate::arrivals_here::Kept::needs_records);
        let opted_in = read(crate::state::ACCOUNT_SETTINGS_PREVIEW_OPT_IN)
            .ok()
            .flatten()
            .is_some_and(|raw| raw.trim() == "1");
        // Who is signed in is asked of the secret store: not where nothing turns on it.
        if !opted_in && listed.is_none() {
            return false;
        }
        let Some(hq) = self.hq.get().and_then(std::sync::Weak::upgrade) else {
            return false;
        };
        let Ok(principal) = (self.subject_reader)() else {
            return false;
        };
        let ownership = hq.pairing_ownership();
        let subject = arrivals_subject_for(&principal, &ownership);
        if listed.is_some_and(|kept| kept.may_hold_records(subject.as_deref())) {
            return true;
        }
        opted_in
            && read(crate::state::ACCOUNT_SETTINGS_PREVIEW_SUBJECT).is_ok_and(|stored| {
                let stored = stored
                    .map(|v| v.trim().to_owned())
                    .filter(|v| !v.is_empty());
                consent_matches_pairing(stored.as_deref(), &principal, &ownership)
            })
    }
}

impl keeper_replica::UnitExclusionPolicy for DaemonConsentPolicy {
    fn generation(&self) -> u64 {
        let hq_gen = self
            .hq
            .get()
            .and_then(std::sync::Weak::upgrade)
            .map_or(0, |hq| hq.pairing_generation());
        crate::state::preview_consent_generation()
            .wrapping_add(keeper_keyed::generation())
            .wrapping_add(hq_gen)
    }
    fn may_work_now(&self) -> bool {
        crate::state::may_work_now(&self.data_dir)
    }
    fn excluded_scope_keys(&self) -> Vec<String> {
        if self.may_hold_settings() {
            Vec::new()
        } else {
            vec!["settings_owner".to_owned()]
        }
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
    subject_reader: SubjectReader,
    /// Set by [`Self::shutdown`]: the credential check's retries end.
    stopping: Arc<watch::Sender<bool>>,
    /// Immediate quiet re-check wake for [`Self::retried`] (e.g. when a window
    /// opens Settings right after the person unlocks the keyring).
    retry_wake: Arc<tokio::sync::Notify>,
    /// Last time [`Self::wake_retry`] triggered a manual wake, bounded by
    /// [`WAKE_COOLDOWN`].
    last_wake: Arc<std::sync::Mutex<Option<Instant>>>,
    /// Stop flag for the Linux D-Bus Secret Service change watcher thread.
    #[cfg(target_os = "linux")]
    watcher_stop: Arc<AtomicBool>,
    /// Handle for the Linux D-Bus Secret Service change watcher thread (only
    /// spawned when `secrets.is_linux_secret_service()` is true).
    #[cfg(target_os = "linux")]
    watcher: Arc<std::sync::Mutex<Option<std::thread::JoinHandle<()>>>>,
    /// The credential check's backoff ([`RETRY_FIRST`], [`RETRY_MAX`]).
    retry: (Duration, Duration),
}

impl DaemonHq {
    /// The `Hq` over `data_dir` with this install's secret store and account,
    /// built but not started ([`Self::start`]). Building touches no file.
    #[must_use]
    pub fn open(data_dir: &Path) -> Self {
        Self::open_with(
            data_dir,
            crate::secrets::this_install(),
            descriptor::path_in(dirs::home_dir().as_deref(), data_dir),
        )
    }

    /// [`Self::open`] over `secrets` and the account whose descriptor is at
    /// `account_toml` (no such file: no account).
    #[must_use]
    pub fn open_with(data_dir: &Path, secrets: Arc<dyn Secrets>, account_toml: PathBuf) -> Self {
        let platform = Arc::new(DaemonPlatform::new(
            data_dir.to_path_buf(),
            Arc::clone(&secrets),
        ));
        let principal_cache = Arc::new(PrincipalCache::new(
            data_dir.to_path_buf(),
            account_toml.clone(),
            Arc::clone(&secrets),
        ));
        let subject_reader: SubjectReader = Arc::new(move || principal_cache.read());
        let descriptor = Descriptor::new(account_toml);
        let http = std::sync::OnceLock::new();
        let account = Arc::new(OrgAccount::new(
            Arc::clone(&platform) as Arc<dyn Platform>,
            move || descriptor.read(),
            move || {
                http.get_or_init(keeper_core::org_account::http_client)
                    .clone()
            },
        ));
        let hosts_dir = data_dir.to_path_buf();
        let opt_in_dir = data_dir.to_path_buf();
        let policy_subject_reader = Arc::clone(&subject_reader);
        let policy_hq: Arc<std::sync::OnceLock<std::sync::Weak<Hq>>> =
            Arc::new(std::sync::OnceLock::new());
        let policy_hq_for_policy = Arc::clone(&policy_hq);
        // Story S2: generation-checked live consent policy reconciling any
        // persisted `settings_owner` registration (explicit or window-held,
        // completed or pending) BEFORE the replica owner starts or sends any
        // pull round whenever this device is locked, not explicitly opted in,
        // or signed in as a different OIDC principal than the consenting one
        // or the active agents-server pairing.
        let opener =
            keeper_replica::SyncularOpener::with_exclusion_policy(Arc::new(DaemonConsentPolicy {
                data_dir: opt_in_dir,
                subject_reader: policy_subject_reader,
                hq: policy_hq_for_policy,
                arrivals: crate::arrivals_here::Watch::default(),
            }))
            .before_link(Arc::new(crate::before_link::LastWords));
        let hq = Hq::new(
            platform,
            Arc::new(opener),
            Arc::new(keeper_hq_client::routes::HttpRoutes::new()),
            account,
            "keeper".to_owned(),
            move || device_hosts(&hosts_dir),
        );
        let _ = policy_hq.set(Arc::downgrade(&hq));
        // Guard scheduled/silent attestation and pairing persistence when this
        // device's protected store is locked (Round 10, P1 #3).
        let gate_dir = data_dir.to_path_buf();
        hq.set_may_work_now(Arc::new(move || crate::state::may_work_now(&gate_dir)));
        // A drive-write approval card reads the file from the drive's domain
        // under the download grant (120.2), as the app's window does.
        hq.set_card_files(Arc::new(CardFiles(Arc::downgrade(&hq))));
        Self::over(hq, data_dir, secrets, subject_reader, false)
    }

    /// An `Hq` a test already started: ready at once.
    #[must_use]
    pub fn started(hq: Arc<Hq>, data_dir: &Path) -> Self {
        let gate_dir = data_dir.to_path_buf();
        hq.set_may_work_now(Arc::new(move || crate::state::may_work_now(&gate_dir)));
        Self::over(
            hq,
            data_dir,
            Arc::new(NoSecrets),
            Arc::new(|| Ok(AccountPrincipalState::NoAccountConfigured)),
            true,
        )
    }

    fn over(
        hq: Arc<Hq>,
        data_dir: &Path,
        secrets: Arc<dyn Secrets>,
        subject_reader: SubjectReader,
        ready: bool,
    ) -> Self {
        Self {
            hq,
            ready: Arc::new(AtomicBool::new(ready)),
            gate: Arc::new(tokio::sync::Mutex::new(false)),
            task: Arc::new(std::sync::Mutex::new(None)),
            data_dir: data_dir.to_path_buf(),
            secrets,
            subject_reader,
            stopping: Arc::new(watch::channel(false).0),
            retry_wake: Arc::new(tokio::sync::Notify::new()),
            last_wake: Arc::new(std::sync::Mutex::new(None)),
            #[cfg(target_os = "linux")]
            watcher_stop: Arc::new(AtomicBool::new(false)),
            #[cfg(target_os = "linux")]
            watcher: Arc::new(std::sync::Mutex::new(None)),
            retry: (RETRY_FIRST, RETRY_MAX),
        }
    }

    /// Wake a background closed-keyring retry immediately (bounded by
    /// [`WAKE_COOLDOWN`]) so reopening Settings after unlocking the desktop
    /// keyring connects without waiting for the full backoff interval.
    pub fn wake_retry(&self) {
        let should_wake = {
            let mut last = self
                .last_wake
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            let now = Instant::now();
            if last.is_none_or(|prev| now.duration_since(prev) >= WAKE_COOLDOWN) {
                *last = Some(now);
                true
            } else {
                false
            }
        };
        if should_wake {
            self.retry_wake.notify_one();
        }
    }

    /// Closure handle for [`Self::wake_retry`], handed to `WindowHost`.
    #[must_use]
    pub fn retry_waker(&self) -> Arc<dyn Fn() + Send + Sync> {
        let this = self.clone();
        Arc::new(move || this.wake_retry())
    }

    /// Wake [`Self::retried`] immediately on a genuine D-Bus keyring unlock or
    /// daemon-restart signal without being throttled by the manual Settings
    /// cooldown (`tokio::sync::Notify::notify_one` coalesces bursts).
    #[cfg(any(target_os = "linux", test))]
    pub(crate) fn wake_retry_on_signal(&self) {
        self.retry_wake.notify_one();
    }

    /// Read-only OIDC subject hash reader bound to this daemon's descriptor
    /// and secret store (for Story S2 subject verification).
    #[must_use]
    pub fn subject_reader(&self) -> SubjectReader {
        Arc::clone(&self.subject_reader)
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
        // Defense in depth (D-118, E02-REQ-14, E02-REQ-16): never touch the
        // keyring, open replicas, or dial the network while this data directory
        // is shut by protection.
        if keeper_keyed::is_dir_shut(&self.data_dir) {
            tracing::warn!(
                target: "keeper::daemon",
                "keeper's data is locked; agents server does not start"
            );
            self.ready.store(true, Ordering::Release);
            ended();
            return;
        }
        #[cfg(target_os = "linux")]
        if self.secrets.is_linux_secret_service() {
            let mut slot = self.watcher.lock().unwrap_or_else(PoisonError::into_inner);
            if slot.is_none()
                && !*self.stopping.borrow()
                && !self.watcher_stop.load(Ordering::Acquire)
            {
                let wake = self.clone();
                *slot = crate::linux_secrets::spawn_change_watcher(
                    Arc::clone(&self.watcher_stop),
                    Arc::new(move || wake.wake_retry_on_signal()),
                );
            }
        }
        let this = self.clone();
        let task = tokio::spawn(async move {
            let first = this.checked(true).await;
            let mut announced_ready = false;
            let mut need_retry = match first {
                Some((Preflight::Silent(why), server)) => {
                    this.hq.mark_keyring_closed(server, why);
                    this.ready.store(true, Ordering::Release);
                    ended();
                    announced_ready = true;
                    true
                }
                Some(_) => false,
                None => {
                    // Stopped, or the check did not finish.
                    if !*this.stopping.borrow() {
                        this.hq.mark_holder_failed();
                    }
                    this.ready.store(true, Ordering::Release);
                    ended();
                    return;
                }
            };
            loop {
                if need_retry {
                    if !this.retried().await {
                        return;
                    }
                    tracing::info!(target: "keeper::daemon", "the secret store answered; keeper's background service opens this device's domains");
                }
                // Under the gate: a shutdown that came first is honoured, and one
                // that comes now waits for this start, then closes what it opened.
                let gate = this.gate.lock().await;
                if *gate {
                    return;
                }
                let started = this.hq.start().await;
                drop(gate);
                match started {
                    Ok(()) => {
                        tracing::info!(target: "keeper::daemon", "keeper's background service opened this device's domains");
                        this.ready.store(true, Ordering::Release);
                        ended();
                        return;
                    }
                    Err(keeper_hq_client::HqError::Core(CoreError::Platform(
                        PlatformError::Keychain(why),
                    ))) => {
                        // The keyring re-locked or restarted between preflight
                        // and `Hq::start()`: keep `KeyringClosed`, make sure
                        // startup does not block, and loop back into quiet
                        // retries until the keyring answers again.
                        let server = keeper_core::registry::get_agents_server_url(&this.data_dir)
                            .ok()
                            .flatten()
                            .and_then(|raw| ServerUrl::parse(&raw).ok().flatten());
                        this.hq.mark_keyring_closed(server, why);
                        if !announced_ready {
                            this.ready.store(true, Ordering::Release);
                            ended();
                            announced_ready = true;
                        }
                        need_retry = true;
                    }
                    Err(error) => {
                        tracing::warn!(target: "keeper::daemon", %error, "keeper's background service could not start its agents server");
                        this.ready.store(true, Ordering::Release);
                        ended();
                        return;
                    }
                }
            }
        });
        *self.task.lock().unwrap_or_else(PoisonError::into_inner) = Some(task);
    }

    /// The credential check (warning, and the start's one prompt, when
    /// `first`) on a thread of its own, raced against the stop: `None` when
    /// stopped or when it did not finish. A secret store's unlock prompt (up
    /// to its bound) blocks only that thread, never the runtime: a stop
    /// returns at once, and the runtime's drop never waits on the prompt
    /// (security review, finding 1). The thread touches no store.
    async fn checked(&self, first: bool) -> Option<(Preflight, Option<ServerUrl>)> {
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
                    preflight_with_server(&dir, server.as_deref(), secrets.as_ref())
                } else {
                    check(server.as_deref(), secrets.as_ref(), false)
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

    /// Ask the check again, quietly (never a prompt), with the backoff (or
    /// immediately on [`Self::wake_retry`]), until the store answers (`true`)
    /// or the stop (`false`).
    async fn retried(&self) -> bool {
        let (mut wait, max) = self.retry;
        let mut stopping = self.stopping.subscribe();
        loop {
            if *stopping.borrow() {
                return false;
            }
            tokio::select! {
                () = tokio::time::sleep(wait) => {}
                () = self.retry_wake.notified() => {}
                _ = stopping.changed() => return false,
            }
            match self.checked(false).await {
                Some((Preflight::Silent(why), server)) => {
                    self.hq.mark_keyring_closed(server, why);
                    wait = (wait * 2).min(max);
                }
                Some(_) => return true,
                None => return false,
            }
        }
    }

    /// Stop the `Hq`: the credential check and its retries end at once, a
    /// start in progress finishes and no start runs after this, the start's
    /// task is ended, and every replica the `Hq` opened is closed before
    /// this returns (INV-1, security review finding 1). [`Self::settle`] comes
    /// after.
    pub async fn shutdown(&self) {
        self.stopping.send_replace(true);
        #[cfg(target_os = "linux")]
        {
            let handle = {
                let mut slot = self.watcher.lock().unwrap_or_else(PoisonError::into_inner);
                self.watcher_stop.store(true, Ordering::Release);
                slot.take()
            };
            if let Some(handle) = handle {
                let _ = tokio::task::spawn_blocking(move || handle.join()).await;
            }
        }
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

    /// Wait until what was sent to sign this device in is answered and kept
    /// ([`Hq::settle`]); the caller bounds it.
    pub async fn settle(&self) {
        self.hq.settle().await;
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
