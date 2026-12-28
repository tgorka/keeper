//! The organisation account (Epic 82, AD-308–AD-316).
//!
//! `keeper-core` decides — the descriptor, the sign-in, the repository layout,
//! the sentence the UI shows — and this module is where it meets the OS. The
//! config-repository network leg ended in 121.4 (R1): keeper only reads any
//! clone already on disk.
//!
//! # No account, no change
//!
//! Every entry point starts from the descriptor (`~/.keeper/account.toml` on a
//! desktop with `HOME`, `<data dir>/account.toml` otherwise and on iOS). While
//! there is none, nothing here opens a connection, reads the keychain or
//! touches a layer; the Account section renders its signed-out state from the
//! same [`AccountVm`] every other state uses.
//!
//! # The order a sync runs in
//!
//! sign-in (only when the person asked) → resolve the person's directory in
//! any clone already on disk against the sign-in's `sub` → if it belongs to
//! someone else, stop with no layers → run the domain move/records step →
//! install the account layers from the clone on disk. The config-repository
//! fetch and push leg ended in 121.4 (R1).
//!
//! # No timers
//!
//! A sync runs at launch, on "Sync now", and when the window gains focus — the
//! frontend asks, and [`account_sync`] refuses to go to the network again
//! within [`SYNC_INTERVAL_MS`] unless forced. The one background pull,
//! [`daily_tick`], is a due-check on the tray's existing 1 Hz tick; there is
//! no interval here (AD-62).

use std::collections::HashMap;
use std::future::Future;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use keeper_core::config::{self as layers, AccountLayerSource};
use keeper_core::device_name::{self, DeviceNameSource, DeviceNameVm};
use keeper_core::error::CoreError;
use keeper_core::forges::{self, ForgeSource};
use keeper_core::org_account::descriptor::{self, AccountDescriptor, LinkedServer, SetupInput};
use keeper_core::org_account::device_state::{self, DeviceStateFile, MatrixState, RestorePending};
use keeper_core::org_account::layout::{self, DeviceClass, DeviceEntry, RepoFiles, Resolution};
use keeper_core::org_account::manifest::{self, ProviderRecord};
use keeper_core::org_account::session::{self, Identity};
use keeper_core::org_account::settings_sync::{self, ProviderRef};
use keeper_core::org_account::state::{
    self, problem_of, step_problem, AccountAttemptVm, AccountFacts, AccountIdentityVm,
    AccountOffersVm, AccountPhase, AccountProblem, AccountSetupVm, AccountShareVm, AccountStateVm,
    AccountStep, AccountVm, RestoreFacts,
};
use keeper_core::org_account::{log_upload, AccountError};
use keeper_core::platform::Platform;
use keeper_core::providers::{self, Provider, ProviderKind};
use keeper_core::registry;
use keeper_core::vm::{IpcError, IpcErrorCode};
use keeper_oidc::attempt::{Attempts, Run};
use keeper_oidc::oauth::OAuthFlowRegistry;
use keeper_oidc::oidc;
use keeper_settings::preview_screen::AccountPreviewVm;
use tauri::ipc::Channel;
use tauri::{AppHandle, Emitter, State};

use crate::ipc::{to_ipc_error, AppState};
use crate::{account_restore, account_settings};

/// The event the webview opens the setup sheet on; the payload is the link.
pub const ACCOUNT_SETUP_EVENT: &str = "keeper://account-setup";

/// How long a sync that was not forced waits after the last attempt.
pub const SYNC_INTERVAL_MS: i64 = 15 * 60 * 1000;

/// While keeper runs, the repository is pulled at least this often even
/// when nobody opens the window (AD-332).
#[cfg(desktop)]
const DAILY_PULL_MS: i64 = 24 * 60 * 60 * 1000;

/// Everything the Account section is drawn from, plus what a sync needs to
/// remember between runs. Never holds a token.
#[derive(Default)]
struct Inner {
    descriptor: Option<AccountDescriptor>,
    /// Sentences for a descriptor that did not load.
    faults: Vec<String>,
    /// Sentences for this person's files in the clone that keeper skips (a
    /// symlink or directory where a settings file belongs).
    repo_faults: Vec<String>,
    /// Where this run's setup link was fetched from, for "Add a device or a
    /// person". Memory only: after a relaunch the link carries the
    /// descriptor inline instead.
    source: Option<url::Url>,
    identity: Option<Identity>,
    /// The sign-in's grant is dead (a refresh was refused): the next sign-in
    /// the person asks for goes to the identity provider again.
    grant_dead: bool,
    phase: AccountPhase,
    problem: Option<AccountProblem>,
    /// How the person's last sign-in attempt ended (R387), or that it runs.
    attempt: Option<AccountAttemptVm>,
    devices: Vec<DeviceEntry>,
    /// The name this install registered in the repository for this account
    /// (`account.<id>.device_slug`); `None` until a publish lands.
    this_device: Option<String>,
    /// The name chosen on the setup sheet (or carried over from another
    /// person's sign-in), used for the first registration only.
    wanted_device: Option<String>,
    last_synced_ms: Option<i64>,
    last_attempt_ms: Option<i64>,
    /// Setups resolved but not yet confirmed, by `setup_id`. Nothing is
    /// written before the person presses Continue.
    setups: HashMap<String, Setup>,
    /// Model providers and Matrix accounts the person uses on other devices
    /// and not on this one, from the last sync that read them.
    offers: AccountOffersVm,
    /// The providers in the person's providers file (`bots.toml`) as the last
    /// sync left it — what adding an offered provider reads.
    offered_providers: Vec<ProviderRecord>,
    /// What restoring this device did and what waits (AD-329). Its
    /// `listening_off` is computed once per sync and cleared the moment the
    /// person writes the wake switch, never read from the database here.
    restore: RestoreFacts,
    /// The authorization page of the account's sign-in in progress (102.9,
    /// R470): set when that sign-in shows it, emptied when it ends however it
    /// ends (R480/03).
    sign_in_link: keeper_core::sign_in_link::SignInLinkSlot,
    /// This device moved its settings into the person's domain (121.2):
    /// the domain, and the devices still on the repository.
    moved: Option<keeper_core::org_account::state::MovedFacts>,
    /// This device knows no agents server ([`has_server`]), so nothing of the
    /// person's can come to it.
    needs_server: bool,
    /// It has not been in the person's domain yet
    /// ([`crate::account_move::has_moved`]): none of their settings is here.
    waits_for_settings: bool,
}

/// A setup resolved and not yet confirmed.
struct Setup {
    d: AccountDescriptor,
    /// Where the descriptor was read, if it did not lie in the link.
    source: Option<url::Url>,
    /// The agents server of the link, for a device that has none.
    agents: LinkedServer,
    /// The device's name as the sheet showed it first.
    offered_name: String,
}

#[derive(Default)]
struct Runtime {
    inner: Mutex<Inner>,
    subscribers: Mutex<HashMap<String, Channel<AccountVm>>>,
    /// One sign-in or sync at a time: two fetches into one clone, or two
    /// sign-ins racing for one keychain item, would each undo the other.
    gate: tokio::sync::Mutex<()>,
    /// Where the run in flight is cancelled (the person pressed Cancel, a
    /// sign-out, forget or setup stopped it), the step it is on, and the
    /// stop count that keeps queued work from starting — core's
    /// (`keeper_oidc::attempt`, R410).
    attempts: Attempts,
    /// Stops the blocking git transfer of the run in flight. Fresh for every
    /// run, so a new run can never un-cancel an old one's.
    interrupt: Mutex<Arc<AtomicBool>>,
    /// Held (shared) by every blocking git task; taken exclusively before the
    /// gate is let go, so nothing is still writing into the clone when the
    /// next run, a sign-out or a forget starts.
    blocking: Arc<tokio::sync::RwLock<()>>,
    /// A setup link that arrived before the webview subscribed (a link that
    /// launched keeper), delivered from [`account_subscribe`].
    pending_link: Mutex<Option<String>>,
    webview_listening: AtomicBool,
    /// A synced setting, drive, provider or Matrix account changed here
    /// since the last sync began: the next sync skips the throttle, and a
    /// sync that finds one set when it ends runs once more (AD-325).
    dirty: AtomicBool,
    /// The app, once it is up: what a sync kicked by a local change runs
    /// with, and what a pulled setting with live state is applied through.
    app: std::sync::OnceLock<AppHandle>,
    /// When this process loaded the account at launch: the daily pull's
    /// clock before any sync has been attempted.
    #[cfg(desktop)]
    booted_ms: std::sync::OnceLock<i64>,
    /// When the daily pull last started a sync, and whether that one is
    /// still running.
    #[cfg(desktop)]
    daily_kicked_ms: Mutex<Option<i64>>,
    #[cfg(desktop)]
    daily_running: AtomicBool,
    /// How many sign-ins have started: the newest owns the attempt line, so
    /// one a newer sign-in superseded (`account_sign_in`) does not write its
    /// closed attempt over the newer one's.
    sign_ins: AtomicU64,
    /// Serialize cancellation, the new latch and attempt ownership across
    /// concurrent commands. Never held while waiting for the async gate.
    sign_in_requests: Mutex<()>,
    /// Monotonic generation bumped on every account lifecycle transition
    /// (sign-out, forget, account setup/replacement, sign-in identity change,
    /// or session refusal) under `RUNTIME.gate`. Checked by Story S2 preview
    /// opt-in so a request that entered before or during an account transition
    /// is rejected instead of restoring the previous person's consent (P0 #3).
    account_gen: AtomicU64,
    /// When this process last found this device's log in the repository up
    /// to date — pushed, or already holding the same bytes — for which
    /// account and path, in seconds. The daily upload's own clock: a quiet
    /// log commits nothing, so the repository's history alone would make
    /// every sync after the first day check again.
    log_checked: Mutex<Option<(String, String, i64)>>,
}

static RUNTIME: LazyLock<Runtime> = LazyLock::new(Runtime::default);

/// The account's HTTP client: discovery, token, UserInfo, the descriptor
/// fetch and the config repository's push. It follows no redirects — a
/// descriptor or token endpoint that redirects is refused, not followed.
static HTTP: LazyLock<Result<reqwest::Client, String>> =
    LazyLock::new(keeper_core::org_account::http_client);

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| i64::try_from(d.as_millis()).unwrap_or(i64::MAX))
        .unwrap_or(0)
}

/// The account's HTTP client, for the provider and drive credential paths too.
pub fn http() -> Result<&'static reqwest::Client, String> {
    HTTP.as_ref().map_err(Clone::clone)
}

/// The configured account, if any — for the credential paths that may use it.
pub fn descriptor() -> Option<AccountDescriptor> {
    lock(&RUNTIME.inner).descriptor.clone()
}

/// What About's destination list needs (AD-316, NFR-11).
pub fn egress_inputs() -> (Option<AccountDescriptor>, Option<url::Url>) {
    let inner = lock(&RUNTIME.inner);
    (inner.descriptor.clone(), inner.source.clone())
}

/// A model provider's bearer token: the account's access token when the
/// provider is set to "Use my account", else its keychain item as before.
///
/// The in-memory descriptor is the "an account is configured" flag: without
/// one, the keychain is read exactly as before — no registry row, no HTTP
/// client (NFR-92).
///
/// With one, the credential is asked for on a task of its own, over the app's
/// own platform (`platform`'s, before the app is up): a refresh that was sent
/// is stored even when whoever wanted the token is gone (D-102).
pub async fn provider_credential(
    platform: &dyn Platform,
    provider_id: &str,
) -> Result<Option<String>, AccountError> {
    use tauri::Manager;

    let Some(account) = descriptor() else {
        return providers::resolve_token(platform, provider_id)
            .map_err(|error| AccountError::Internal(error.to_string()));
    };
    let http = http().map_err(AccountError::Internal)?;
    let Some(app) = RUNTIME.app.get() else {
        return keeper_oidc::providers::resolve_credential(
            platform,
            http,
            Some(&account),
            provider_id,
        )
        .await;
    };
    let platform = Arc::clone(&app.state::<AppState>().platform);
    let provider_id = provider_id.to_owned();
    let under_way = session::UnderWay::begin();
    tauri::async_runtime::spawn(async move {
        let _under_way = under_way;
        let platform = platform.as_ref();
        keeper_oidc::providers::resolve_credential(platform, http, Some(&account), &provider_id)
            .await
    })
    .await
    .map_err(|ended| AccountError::Internal(ended.to_string()))?
}

/// Whether a provider has a credential to send: one set to the configured
/// account always has (the account says so itself when it cannot give one);
/// any other reads its keychain item. No account, no registry read.
pub fn provider_has_credential(platform: &dyn Platform, provider_id: &str) -> bool {
    if let Some(account_id) = account_id().as_deref() {
        let uses_account = platform.data_dir().ok().and_then(|dir| {
            registry::get_bots_provider_credential_source(&dir, provider_id, Some(account_id))
                .unwrap_or_else(|error| {
                    tracing::warn!(
                        %error,
                        provider_id,
                        "account: whether a provider uses the account does not read; its own key is checked instead"
                    );
                    None
                })
        });
        if uses_account.as_deref() == Some("account") {
            return true;
        }
    }
    keeper_core::providers::resolve_token(platform, provider_id)
        .unwrap_or_else(|error| {
            tracing::warn!(
                %error,
                provider_id,
                "account: a provider's key does not read; it is shown as having none"
            );
            None
        })
        .is_some()
}

// ---------------------------------------------------------------------------
// Where things live
// ---------------------------------------------------------------------------

/// The descriptor's file ([`descriptor::path_in`]); a phone has no home.
pub(crate) fn descriptor_path(data_dir: &Path) -> PathBuf {
    let home = if cfg!(desktop) {
        std::env::var_os("HOME").map(PathBuf::from)
    } else {
        None
    };
    descriptor::path_in(home.as_deref(), data_dir)
}

/// The account's own directory in the data dir; the clone is `repo` inside.
fn account_dir(data_dir: &Path, id: &str) -> PathBuf {
    data_dir.join("account").join(id)
}

fn clone_dir(data_dir: &Path, id: &str) -> PathBuf {
    account_dir(data_dir, id).join("repo")
}

/// The config repository's working tree, read-only, as `layout` sees it.
struct WorktreeFiles<'a>(&'a Path);

impl WorktreeFiles<'_> {
    /// `rel` under the tree, or `None` for anything that could leave it: an
    /// absolute path, `..`, or a symlink out of the clone.
    fn contained(&self, rel: &str) -> Option<PathBuf> {
        let rel = Path::new(rel);
        if !rel.components().all(|c| matches!(c, Component::Normal(_))) {
            return None;
        }
        let path = self.0.join(rel);
        match (path.canonicalize(), self.0.canonicalize()) {
            (Ok(real), Ok(root)) if real.starts_with(&root) => Some(path),
            _ => None,
        }
    }
}

impl RepoFiles for WorktreeFiles<'_> {
    fn read(&self, rel: &str) -> Option<Vec<u8>> {
        std::fs::read(self.contained(rel)?).ok()
    }

    fn list_dir(&self, rel: &str) -> Vec<String> {
        let Some(dir) = self.contained(rel) else {
            return Vec::new();
        };
        let Ok(entries) = std::fs::read_dir(dir) else {
            return Vec::new();
        };
        let mut names: Vec<String> = entries
            .filter_map(Result::ok)
            .filter_map(|entry| entry.file_name().into_string().ok())
            .filter(|name| name != ".git")
            .collect();
        names.sort();
        names
    }

    /// Whether `rel` exists as anything but a regular file — a symlink
    /// (wherever it points) or a directory. Read from the entry itself, never
    /// through the link, so layout can skip it instead of planning a file the
    /// repository would refuse on every sync.
    fn is_non_regular(&self, rel: &str) -> bool {
        if !Path::new(rel)
            .components()
            .all(|c| matches!(c, Component::Normal(_)))
        {
            return false;
        }
        // `symlink_metadata` describes the link itself, which is never a file.
        std::fs::symlink_metadata(self.0.join(rel)).is_ok_and(|meta| !meta.is_file())
    }
}

// ---------------------------------------------------------------------------
// This device (AD-314): name and class come from keeper, never a token
// ---------------------------------------------------------------------------

#[cfg(target_os = "ios")]
struct IosDevice {
    class: DeviceClass,
    model: String,
    name: String,
}

/// Read once on the main thread at setup: `UIDevice` is main-thread-only and
/// neither answer changes while the app runs.
#[cfg(target_os = "ios")]
static IOS_DEVICE: std::sync::OnceLock<IosDevice> = std::sync::OnceLock::new();

/// Record this phone's idiom and model. Called from `lib.rs`'s setup, which
/// runs on the UIKit main thread.
#[cfg(target_os = "ios")]
pub fn init_device() {
    use objc2::MainThreadMarker;
    use objc2_ui_kit::{UIDevice, UIUserInterfaceIdiom};

    let Some(main) = MainThreadMarker::new() else {
        tracing::warn!("account: device class read off the main thread; keeping the default");
        return;
    };
    let device = UIDevice::currentDevice(main);
    let class = if device.userInterfaceIdiom() == UIUserInterfaceIdiom::Pad {
        DeviceClass::Tablet
    } else {
        DeviceClass::Mobile
    };
    let _ = IOS_DEVICE.set(IosDevice {
        class,
        model: device.model().to_string(),
        name: device.name().to_string(),
    });
}

/// What the system calls this device: `UIDevice.name` on iOS, which iOS 16+
/// answers with the bare model ("iPhone") without Apple's name entitlement;
/// empty before setup has read it.
#[cfg(target_os = "ios")]
fn system_host() -> String {
    IOS_DEVICE
        .get()
        .map_or_else(String::new, |device| device.name.clone())
}

/// What Android calls this device.
#[cfg(target_os = "android")]
fn system_host() -> String {
    crate::android::device_name()
}

/// What the system calls this device: the short host name; empty when the
/// OS does not say.
#[cfg(not(any(target_os = "ios", target_os = "android")))]
fn system_host() -> String {
    let host = keeper_core::config::read_host_label();
    if host == "unknown-host" {
        String::new()
    } else {
        host
    }
}

/// This device's name (R-HQ-94) as `keeper_core::device_name` decides it:
/// the one set in Settings, else the system's. A store that does not read
/// leaves the system's name, logged.
fn device_name_vm(data_dir: &Path) -> DeviceNameVm {
    device_name_vm_with(data_dir, &system_host())
}

/// [`device_name_vm`] for a system name already read.
fn device_name_vm_with(data_dir: &Path, system: &str) -> DeviceNameVm {
    device_name::read(data_dir, system).unwrap_or_else(|error| {
        tracing::warn!(%error, "this device's name does not read; the system's is used");
        device_name::resolve(None, system)
    })
}

/// The one provider of this device's host (R-HQ-94): `name` is the name set
/// in Settings › This device's name, else what the system calls the device;
/// `system` is what the system calls it. The agents server's pairing and
/// sign-in read both (109.1, 109.5/109.6): every new credential is created
/// under `system`, a name no Settings field sets, and an adoption under the
/// same client id moves the server to `name` (R-HQ-94 amendment 2 (4)). The
/// default of this device's name in the account's repository reads `name`
/// too ([`default_device_name`]).
pub fn device_hosts(platform: &dyn Platform) -> keeper_hq_client::DeviceHosts {
    let system = system_host();
    let name = device_name_at(platform, &system);
    keeper_hq_client::DeviceHosts { system, name }
}

/// The name this device goes by, given what the system calls it.
fn device_name_at(platform: &dyn Platform, system: &str) -> String {
    match platform.data_dir() {
        Ok(data_dir) => device_name_vm_with(&data_dir, system).name,
        Err(error) => {
            tracing::warn!(%error, "no data directory; this device's system name is used");
            system.to_owned()
        }
    }
}

/// `desktop` on macOS, Linux and Windows; on iOS `tablet` for an iPad idiom,
/// else `mobile`.
#[cfg(target_os = "ios")]
pub fn device_class() -> DeviceClass {
    IOS_DEVICE
        .get()
        .map_or(DeviceClass::Mobile, |device| device.class)
}

/// This phone's model as `UIDevice` names it ("iPhone", "iPad"), read at
/// setup; "iPhone" before it has run. The pusher's device name (98.1).
#[cfg(target_os = "ios")]
pub fn device_model() -> String {
    IOS_DEVICE
        .get()
        .map_or_else(|| "iPhone".to_owned(), |device| device.model.clone())
}

/// On Android, `tablet` at Android's own 600 dp smallest width, else
/// `mobile` (story 98.3; `MainActivity` reports it before the app starts).
#[cfg(target_os = "android")]
pub fn device_class() -> DeviceClass {
    crate::android::device_class()
}

/// `desktop` on macOS, Linux and Windows.
#[cfg(not(any(target_os = "ios", target_os = "android")))]
pub fn device_class() -> DeviceClass {
    DeviceClass::Desktop
}

/// The name this device goes by in `account_id`'s repository: the one it
/// registered there when it has, else [`default_device_name`].
fn device_name(data_dir: &Path, account_id: &str) -> String {
    read_or_warn(
        registry::get_account_device_slug(data_dir, account_id),
        "this device's registered name; the default name is offered",
    )
    .unwrap_or_else(|| default_device_name(data_dir))
}

/// A registry read whose failure leaves the default in place — logged at
/// WARN with what was lost (R381, 100.1 #5), never silently `None`.
fn read_or_warn<T>(read: Result<Option<T>, CoreError>, lost: &str) -> Option<T> {
    read.unwrap_or_else(|error| {
        tracing::warn!(%error, lost, "account: a stored value does not read");
        None
    })
}

/// The name a device not yet registered in the account's repository starts
/// from: this device's name ([`device_hosts`]'s), slugged, when a person set
/// one; else the platform's default ([`system_device_name`]).
fn default_device_name(data_dir: &Path) -> String {
    let named = device_name_vm(data_dir);
    match named.source {
        DeviceNameSource::You => layout::device_slug(&named.name),
        DeviceNameSource::System => system_device_name(&named.system),
    }
}

/// On a phone, whose system name is the bare model: the model plus a
/// four-character suffix (`iphone-3f2a`).
#[cfg(target_os = "ios")]
fn system_device_name(_system: &str) -> String {
    let model = IOS_DEVICE
        .get()
        .map_or("iphone", |device| device.model.as_str());
    let suffix = (ulid::Ulid::new().random() & 0xffff) as u16;
    layout::device_slug(&format!("{model}-{suffix:04x}"))
}

/// On Android, likewise: the model `MainActivity` reports plus a suffix.
#[cfg(target_os = "android")]
fn system_device_name(_system: &str) -> String {
    let suffix = (ulid::Ulid::new().random() & 0xffff) as u16;
    layout::device_slug(&format!("{}-{suffix:04x}", crate::android::device_model()))
}

/// The short host name, folded to a slug.
#[cfg(not(any(target_os = "ios", target_os = "android")))]
fn system_device_name(system: &str) -> String {
    layout::device_slug(if system.is_empty() {
        "unknown-host"
    } else {
        system
    })
}

/// This machine to this person (A5): the sha256 of the OS's stable machine
/// id and the sign-in's `sub`, hex. It tells a reinstall on this machine
/// from another machine of the same name, and names no hardware to anyone
/// else. `None` where the OS has no such id (iOS) or it does not read.
fn machine_fingerprint(sub: &str) -> Option<String> {
    OS_MACHINE_ID.as_deref().map(|id| fingerprint(id, sub))
}

/// This install as its `settings_devices` record names it (story 121.1,
/// D-27): `device_id` is `sync.db`'s device ULID, minted only where no row
/// exists (`crate::ipc`'s `device_ulid`); the fingerprint is the one computed
/// here for the config repository, never the host name.
pub(crate) fn record_device(
    device_id: String,
    sub: &str,
    name: &str,
    class: &str,
    version: &str,
) -> keeper_settings::device::ThisDevice {
    keeper_settings::device::ThisDevice {
        device_id,
        name: name.to_owned(),
        class: class.to_owned(),
        platform: std::env::consts::OS.to_owned(),
        version: version.to_owned(),
        machine: machine_fingerprint(sub),
    }
}

/// The OS's machine id, read once per process: it cannot change while
/// keeper runs, and reading it spawns a process on macOS and Windows.
static OS_MACHINE_ID: LazyLock<Option<String>> = LazyLock::new(os_machine_id);

fn fingerprint(machine_id: &str, sub: &str) -> String {
    use sha2::{Digest, Sha256};
    use std::fmt::Write as _;

    let digest = Sha256::new()
        .chain_update(machine_id.trim().as_bytes())
        .chain_update([0])
        .chain_update(sub.as_bytes())
        .finalize();
    digest
        .iter()
        .fold(String::with_capacity(64), |mut hex, byte| {
            let _ = write!(hex, "{byte:02x}");
            hex
        })
}

/// `IOPlatformUUID`, as `ioreg` reports it.
#[cfg(target_os = "macos")]
fn os_machine_id() -> Option<String> {
    let out = std::process::Command::new("/usr/sbin/ioreg")
        .args(["-rd1", "-c", "IOPlatformExpertDevice"])
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    let line = text
        .lines()
        .find(|line| line.contains("\"IOPlatformUUID\""))?;
    let id = line.rsplit('=').next()?.trim().trim_matches('"');
    (!id.is_empty()).then(|| id.to_owned())
}

#[cfg(target_os = "linux")]
fn os_machine_id() -> Option<String> {
    let id = std::fs::read_to_string("/etc/machine-id").ok()?;
    let id = id.trim();
    (!id.is_empty()).then(|| id.to_owned())
}

#[cfg(target_os = "windows")]
fn os_machine_id() -> Option<String> {
    use std::os::windows::process::CommandExt;

    // No console window flashes up for a GUI app's child.
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let out = std::process::Command::new("reg")
        .creation_flags(CREATE_NO_WINDOW)
        .args([
            "query",
            r"HKLM\SOFTWARE\Microsoft\Cryptography",
            "/v",
            "MachineGuid",
        ])
        .output()
        .ok()?;
    let text = String::from_utf8_lossy(&out.stdout);
    let line = text.lines().find(|line| line.contains("MachineGuid"))?;
    line.split_whitespace().last().map(str::to_owned)
}

#[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
fn os_machine_id() -> Option<String> {
    None
}

// ---------------------------------------------------------------------------
// The view model and its subscribers
// ---------------------------------------------------------------------------

fn facts(inner: &Inner) -> AccountFacts {
    AccountFacts {
        descriptor: inner.descriptor.clone(),
        faults: inner
            .faults
            .iter()
            .chain(&inner.repo_faults)
            .cloned()
            .collect(),
        identity: inner.identity.as_ref().map(|identity| AccountIdentityVm {
            login: identity.login.clone(),
            display_name: identity.display_name.clone(),
            email: identity.email.clone(),
            roles: identity.roles.clone(),
        }),
        phase: inner.phase,
        problem: inner.problem.clone(),
        attempt: inner.attempt,
        devices: inner.devices.clone(),
        this_device: inner.this_device.clone(),
        last_synced_ms: inner.last_synced_ms,
        now_ms: now_ms(),
        offers: inner.offers.clone(),
        restore: inner.restore.clone(),
        sign_in_link: inner.sign_in_link.link().cloned(),
        moved: inner.moved.clone(),
        needs_server: inner.needs_server,
        waits_for_settings: inner.waits_for_settings,
    }
}

/// The person wrote the wake switch — on or off, it is their choice now —
/// so the "Turn listening on" offer goes at once, not at the next sync.
fn wake_chosen() {
    let changed = lock(&RUNTIME.inner).restore.listening_off;
    if changed {
        update(|inner| inner.restore.listening_off = false);
    }
}

fn current_vm() -> AccountVm {
    state::vm(&facts(&lock(&RUNTIME.inner)))
}

/// Whether the person is signed in to an organisation account on this device,
/// as its own session says, reached or not. Beside keeperd, which has the account, the window
/// does not know: there the device's pairing answers.
pub(crate) fn signed_in() -> bool {
    if crate::hq_ipc::in_daemon_mode() {
        return false;
    }
    let inner = lock(&RUNTIME.inner);
    inner.descriptor.is_some() && inner.identity.is_some()
}

fn publish(vm: &AccountVm) {
    lock(&RUNTIME.subscribers).retain(|_, channel| channel.send(vm.clone()).is_ok());
}

/// Change the state, then tell every subscriber what it now reads as.
fn update(change: impl FnOnce(&mut Inner)) -> AccountVm {
    let (vm, signed_in) = {
        let mut inner = lock(&RUNTIME.inner);
        change(&mut inner);
        // One whose sign-in is over is about to see the sign-in page: the question comes after it.
        let signed_in = inner.descriptor.is_some() && inner.identity.is_some() && !inner.grant_dead;
        (state::vm(&facts(&inner)), signed_in)
    };
    publish(&vm);
    if signed_in {
        crate::notify_permission::needed();
    }
    vm
}

/// The IPC envelope for an account refusal; the sentence is the core's own.
pub(crate) fn account_ipc_error(error: AccountError) -> IpcError {
    let (code, retriable) = match &error {
        AccountError::NeedsSignIn(_) => (IpcErrorCode::OauthFailed, true),
        AccountError::Unreachable(_) => (IpcErrorCode::ServerUnreachable, true),
        AccountError::NoAnswer(_) => (IpcErrorCode::NoAnswer, true),
        AccountError::Refused(_) | AccountError::Denied { .. } => (IpcErrorCode::Internal, false),
        AccountError::Cancelled => (IpcErrorCode::OauthCancelled, true),
        AccountError::TimedOut => (IpcErrorCode::OauthTimedOut, true),
        AccountError::Interrupted(_) => (IpcErrorCode::OauthFailed, true),
        AccountError::Internal(_) => (IpcErrorCode::Internal, false),
    };
    IpcError {
        code,
        message: error.to_string(),
        account_id: None,
        retriable,
    }
}

fn refusal(sentence: impl Into<String>) -> IpcError {
    account_ipc_error(AccountError::Refused(sentence.into()))
}

// ---------------------------------------------------------------------------
// The clone on disk → the two account layers (no network)
// ---------------------------------------------------------------------------

/// What the person's directory in the clone turned out to be.
enum Found {
    NoClone,
    Missing,
    Mine,
    NotMine,
}

/// Install the one account-layer transition (R488 × R496): every install or
/// clear of the account's layers — a pull that changed the account's
/// `keeper.toml`, sign-out, forget, a refused sign-in — re-reads consent and
/// then tells the webview when the default agent moved, since no settings row
/// moves when the account's files set `agents.default`. Whether it moved is
/// core's answer (`default_agent::layers_observer`). Before anything installs a
/// layer, so no transition is missed; before the app is up (launch's `boot`)
/// nothing listens, so no default is compared.
pub fn watch_layers(app: &tauri::App) {
    use tauri::Manager;

    let (consent, moved) = (app.handle().clone(), app.handle().clone());
    keeper_core::config::set_account_layers_observer(
        keeper_hq_client::default_agent::layers_observer(
            move || {
                crate::telemetry_ipc::consent_changed(&consent, "an account settings file changed");
                // An account layer may name, change or clear the agents server.
                crate::hq_ipc::reconcile();
            },
            || {
                let app = RUNTIME.app.get()?;
                match app.state::<AppState>().platform.data_dir() {
                    Ok(data_dir) => Some(data_dir),
                    Err(error) => {
                        tracing::warn!(%error, "account: no data directory, so a default agent the account's files set is not followed");
                        None
                    }
                }
            },
            move || crate::hq_ipc::default_agent_applied(&moved),
        ),
    );
}

/// Resolve the person's directory in the clone and install or clear the
/// account layers to match. Reads files only.
fn apply_clone(
    inner: &mut Inner,
    clone: &Path,
    d: &AccountDescriptor,
    identity: &Identity,
    device: &str,
) -> Found {
    if !clone.join(".git").exists() {
        return Found::NoClone;
    }
    let files = WorktreeFiles(clone);
    match layout::resolve(
        &files,
        &identity.login,
        &identity.sub,
        &identity.iss,
        &d.config.identity_field,
    ) {
        Resolution::NotMine { recorded } => {
            // AD-313: another person's directory is never loaded.
            layers::install_account_layers(None);
            inner.devices.clear();
            inner.repo_faults.clear();
            clear_offers(inner);
            inner.problem = Some(AccountProblem::Blocked {
                login: identity.login.clone(),
                recorded,
            });
            Found::NotMine
        }
        Resolution::Missing => {
            layers::install_account_layers(None);
            inner.devices.clear();
            inner.repo_faults.clear();
            clear_offers(inner);
            Found::Missing
        }
        Resolution::Mine { .. } => {
            layers::install_account_layers(Some(layers::load_account_layers(
                &AccountLayerSource {
                    dir: clone.join(&identity.login),
                    device: device.to_owned(),
                    account_name: d.name.clone(),
                    repo_host: d.repo_host(),
                },
            )));
            inner.devices = layout::devices(&files, &identity.login);
            // A symlink or directory where one of this person's files belongs
            // is skipped rather than followed; say so, as it needs fixing in
            // the repository.
            inner.repo_faults = layout::unusable_files(&files, &identity.login, device);
            if matches!(inner.problem, Some(AccountProblem::Blocked { .. })) {
                inner.problem = None;
            }
            Found::Mine
        }
    }
}

/// Read `account.toml` into the runtime, and — when someone is signed in and
/// a clone exists — install the account layers from it. No network. Returns
/// whether the descriptor changed.
fn load_local(platform: &dyn Platform, inner: &mut Inner) -> bool {
    let Ok(data_dir) = platform.data_dir() else {
        return false;
    };
    let loaded = match descriptor::load(&descriptor_path(&data_dir)) {
        Ok(loaded) => {
            inner.faults.clear();
            layers::set_account_faults(Vec::new());
            loaded
        }
        Err(fault) => {
            tracing::error!(%fault, "account.toml: skipped");
            inner.faults = vec![fault.summary()];
            layers::set_account_faults(vec![fault]);
            None
        }
    };
    let same = match (&loaded, &inner.descriptor) {
        (Some(new), Some(old)) => new == old,
        (None, None) => true,
        _ => false,
    };
    if same {
        return false;
    }
    let had_previous = inner.descriptor.is_some();
    let faults = std::mem::take(&mut inner.faults);
    let setups = std::mem::take(&mut inner.setups);
    *inner = Inner {
        faults,
        setups,
        ..Inner::default()
    };
    layers::install_account_layers(None);
    if had_previous {
        keeper_hq_client::drive_settings::clear(&data_dir);
    }
    let Some(d) = loaded else {
        return true;
    };
    // A session bound to other hosts or client than this descriptor, or
    // whose stored roles no longer meet `required_role`, is refused here
    // before any layer is installed from it.
    inner.identity = match session::identity(platform, &d) {
        Ok(Some(identity)) => Some(identity),
        Ok(None) => {
            keeper_hq_client::drive_settings::clear(&data_dir);
            None
        }
        Err(error) => {
            tracing::warn!(%error, "account: the stored session was not restored");
            if matches!(
                error,
                AccountError::NeedsSignIn(_) | AccountError::Refused(_)
            ) {
                keeper_hq_client::drive_settings::clear(&data_dir);
                inner.problem = problem_of(error);
            }
            None
        }
    };
    RUNTIME.account_gen.fetch_add(1, Ordering::SeqCst);
    bump_preview_consent_generation();
    inner.this_device = read_or_warn(
        registry::get_account_device_slug(&data_dir, &d.id),
        "this device's registered name; it is registered again",
    );
    inner.last_synced_ms = read_or_warn(
        registry::get_account_last_synced_ms(&data_dir, &d.id),
        "when the settings last synced",
    );
    if let Some(identity) = inner.identity.clone() {
        // P2-REQ-04: a device already in use before this release counts as
        // seeded so an upgrade changes nobody's settings. A new device whose
        // sign-in was cut halfway is already marked `pending` and left alone.
        let already_in_use = crate::account_move::has_moved(&data_dir, &d.id)
            || inner.last_synced_ms.is_some()
            || registry::get_account_restored(&data_dir, &d.id).unwrap_or(false);
        crate::account_move::adopt_existing(&data_dir, &d.id, already_in_use);
        let device = inner
            .this_device
            .clone()
            .unwrap_or_else(|| default_device_name(&data_dir));
        apply_clone(inner, &clone_dir(&data_dir, &d.id), &d, &identity, &device);
    }
    inner.needs_server = !has_server(&data_dir);
    inner.waits_for_settings = !crate::account_move::has_moved(&data_dir, &d.id);
    inner.descriptor = Some(d);
    true
}

/// Launch: the account layers from the clone already on disk, before the
/// first setting they could affect is read. Called straight after
/// `config::install`; no network, and nothing at all without a descriptor.
pub fn boot(platform: &dyn Platform) {
    #[cfg(desktop)]
    let _ = RUNTIME.booted_ms.set(now_ms());
    let mut inner = lock(&RUNTIME.inner);
    load_local(platform, &mut inner);
}

/// Launch, second half: the background sync and the `Hq::changes` watcher
/// for delayed organisation templates, once the app is up.
pub fn kick(app: &AppHandle) {
    // A second call is ignored, and every call hands in the one app.
    let _ = RUNTIME.app.set(app.clone());
    watch_hq(app);
    if descriptor().is_none() {
        return;
    }
    spawn_sync(app, true);
}

/// The currently signed-in account's `(data_dir, account_id)`, when both a
/// descriptor and a verified identity are present.
fn signed_in_account(app: &AppHandle) -> Option<(PathBuf, String)> {
    use tauri::Manager;

    let account_id = {
        let inner = lock(&RUNTIME.inner);
        inner.identity.as_ref()?;
        inner.descriptor.as_ref()?.id.clone()
    };
    let data_dir = app.state::<AppState>().platform.data_dir().ok()?;
    Some((data_dir, account_id))
}

/// Drive the `Hq::changes()` seeding loop until the watch channel closes,
/// invoking `step` on start and after each debounced change tick.
async fn drive_hq_seed_watch<F, Fut>(
    mut changes: tokio::sync::watch::Receiver<u64>,
    settle: std::time::Duration,
    mut step: F,
) where
    F: FnMut() -> Fut,
    Fut: Future<Output = ()>,
{
    loop {
        changes.borrow_and_update();
        step().await;
        if changes.changed().await.is_err() {
            return;
        }
        if !settle.is_zero() {
            tokio::time::sleep(settle).await;
        }
    }
}

/// The preview's part of a change of the replicas: `settings_owner` is held or let go as
/// whoever is signed in said of it and as this device's list of drives needs, whether or
/// not there is an account. `done`: for which replica that was decided last. `false` while
/// this device is locked. Beside no opt-in, opt-out or sign-out; and never under
/// `RUNTIME.gate`, for a sync that finds that one taken returns, and only another sync runs
/// it again.
async fn preview_follows_change(
    platform: &Arc<dyn Platform>,
    data_dir: &Path,
    hq: &Arc<keeper_hq_client::Hq>,
    done: &Mutex<Option<(String, String, String)>>,
) -> bool {
    let _guard = EMBEDDED_OPT_IN_GATE.lock().await;
    let dir_check = data_dir.to_path_buf();
    let hq_check = Arc::clone(hq);
    let platform_check = Arc::clone(platform);
    let state = tokio::task::spawn_blocking(move || {
        if !crate::ipc::state::may_work_now(&dir_check) {
            return None;
        }
        Some(embedded_opted_in(
            platform_check.as_ref(),
            &dir_check,
            &hq_check,
        ))
    })
    .await
    .ok()
    .flatten();
    let Some(opted_in) = state else {
        // Protected store is locked: touch nothing.
        return false;
    };
    if !opted_in {
        // Unopted or opted-out devices in Story S2 hold
        // `settings_owner` (completed OR pending!) for the
        // account's own sync alone.
        let key = hq
            .domains()
            .borrow()
            .domains
            .iter()
            .find(|entry| entry.kind == keeper_accounts_api::DomainKind::Personal)
            .and_then(|entry| {
                hq.domain_link(&entry.name)
                    .or_else(|| hq.domain_here(&entry.name))
                    .map(|link| (entry.name.clone(), link.source.actor, link.source.client))
            });
        if let Some(cur_key) = key {
            let already_done = lock(done).as_ref() == Some(&cur_key);
            let hq_unsub = Arc::clone(hq);
            let platform_unsub = Arc::clone(platform);
            let dir_unsub = data_dir.to_path_buf();
            let ok = tokio::task::spawn_blocking(move || {
                with_embedded_subscribe_lock(|| {
                    // A phone transcribes nothing by itself.
                    #[cfg(any(target_os = "macos", target_os = "linux"))]
                    let nothing_arrives = matches!(
                        embedded_arrivals(platform_unsub.as_ref(), &dir_unsub, &hq_unsub,),
                        Ok(keeper_daemon::arrivals_here::Settled::Nothing)
                    );
                    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
                    let nothing_arrives = true;
                    if already_done && nothing_arrives {
                        if settings_sync_here(&hq_unsub) {
                            return true;
                        }
                        let still_granted = hq_unsub
                            .domains()
                            .borrow()
                            .domains
                            .iter()
                            .find(|entry| entry.kind == keeper_accounts_api::DomainKind::Personal)
                            .and_then(|entry| {
                                hq_unsub
                                    .domain_link(&entry.name)
                                    .or_else(|| hq_unsub.domain_here(&entry.name))
                            })
                            .is_some_and(|link| {
                                link.source
                                    .replica
                                    .granted(keeper_settings::records::VALUES, "settings_owner")
                                    .is_ok_and(|owners| {
                                        owners.iter().any(|owner| owner == &link.source.actor)
                                    })
                            });
                        if !still_granted {
                            return true;
                        }
                    }
                    embedded_hold_or_release(
                        platform_unsub.as_ref(),
                        &dir_unsub,
                        &hq_unsub,
                        !already_done,
                    )
                    .unwrap_or(false)
                })
            })
            .await
            .unwrap_or(false);
            *lock(done) = if ok { Some(cur_key) } else { None };
        }
    } else {
        *lock(done) = None;
        // Reliability fix (Round 9): `HQ` is published before `hq.start()`
        // finishes loading `pairing.json`, so boot may skip starting the
        // follower while `pairing_ownership()` is still `Unpaired`. Once
        // pairing loads and `hq.changes()` fires with `opted_in == true`,
        // ensure the idempotent embedded opt-in follower is running.
        let toml = descriptor_path(data_dir);
        ensure_embedded_opt_in_follower(Arc::clone(platform), data_dir.to_path_buf(), toml);
    }
    true
}

/// React to `Hq::changes()` so a new device seeds as soon as both its personal
/// records and the organisation's general domain `config_values` arrive — even
/// hours after sign-in, without waiting for the daily tick or a restart.
fn watch_hq(app: &AppHandle) {
    static WATCHING: AtomicBool = AtomicBool::new(false);
    if WATCHING.swap(true, Ordering::SeqCst) {
        return;
    }
    let app = app.clone();
    tauri::async_runtime::spawn(async move {
        use std::time::{Duration, Instant};
        use tauri::Manager;

        let Some(hq) = crate::hq_ipc::wait_service().await else {
            return;
        };
        let platform = Arc::clone(&app.state::<AppState>().platform);
        if let Ok(data_dir) = platform.data_dir() {
            // Never beside an opt-in, an opt-out or a sign-out, which hold this gate
            // too. Not under `RUNTIME.gate`: a sync that finds that one taken returns,
            // and only another sync runs it again.
            let _guard = EMBEDDED_OPT_IN_GATE.lock().await;
            let dir_boot = data_dir.clone();
            let hq_boot = Arc::clone(&hq);
            let platform_boot = Arc::clone(&platform);
            let opted_in = tokio::task::spawn_blocking(move || {
                if !crate::ipc::state::may_work_now(&dir_boot) {
                    return false;
                }
                let is_opted_in = embedded_opted_in(platform_boot.as_ref(), &dir_boot, &hq_boot);
                if !is_opted_in {
                    with_embedded_subscribe_lock(|| {
                        let _ = embedded_hold_or_release(
                            platform_boot.as_ref(),
                            &dir_boot,
                            &hq_boot,
                            true,
                        );
                    });
                }
                is_opted_in
            })
            .await
            .unwrap_or(false);
            if opted_in {
                let toml = descriptor_path(&data_dir);
                ensure_embedded_opt_in_follower(Arc::clone(&platform), data_dir, toml);
            }
        }
        let changes = hq.changes();
        let unsubscribed_when_off: Arc<Mutex<Option<(String, String, String)>>> =
            Arc::new(Mutex::new(None));
        let last_attempt = Arc::new(Mutex::new(None::<Instant>));
        drive_hq_seed_watch(changes, Duration::from_millis(150), || {
            let app = app.clone();
            let hq = Arc::clone(&hq);
            let last_attempt = Arc::clone(&last_attempt);
            let unsubscribed_when_off = Arc::clone(&unsubscribed_when_off);
            async move {
                let platform = Arc::clone(&app.state::<AppState>().platform);
                let Ok(data_dir) = platform.data_dir() else {
                    return;
                };
                if !preview_follows_change(&platform, &data_dir, &hq, &unsubscribed_when_off).await
                {
                    return;
                }
                let Some((data_dir, account_id)) = signed_in_account(&app) else {
                    return;
                };
                let ready = tokio::task::spawn_blocking(move || {
                    crate::account_move::seed_work_ready(&hq, &data_dir, &account_id)
                })
                .await
                .unwrap_or(false);
                if !ready {
                    return;
                }
                // At most one in two seconds, and none lost: the change that brings the
                // records may be the last one for long.
                let last = *lock(&last_attempt);
                if let Some(at) = last {
                    tokio::time::sleep(Duration::from_secs(2).saturating_sub(at.elapsed())).await;
                }
                *lock(&last_attempt) = Some(Instant::now());
                // Mark dirty so a sync already holding the gate loops once
                // more when it finishes instead of dropping this wakeup.
                RUNTIME.dirty.store(true, Ordering::SeqCst);
                let state = app.state::<AppState>();
                let platform = Arc::clone(&state.platform);
                let flows = Arc::clone(&state.account_flows);
                Box::pin(sync(platform, flows, true)).await;
            }
        })
        .await;
    });
}

fn spawn_sync(app: &AppHandle, force: bool) {
    use tauri::Manager;

    let state = app.state::<AppState>();
    let platform = Arc::clone(&state.platform);
    let flows = Arc::clone(&state.account_flows);
    tauri::async_runtime::spawn(async move {
        Box::pin(sync(platform, flows, force)).await;
    });
}

/// Whether the daily pull is due: a day since the last attempt — or since
/// launch, before there was one — and since the last time it went itself,
/// so a sync that could not start (someone else holds the gate, nobody is
/// signed in) is not asked for again every second.
#[cfg(desktop)]
fn daily_due(
    last_attempt_ms: Option<i64>,
    booted_ms: i64,
    kicked_ms: Option<i64>,
    now: i64,
) -> bool {
    let since = last_attempt_ms
        .unwrap_or(booted_ms)
        .max(kicked_ms.unwrap_or(i64::MIN));
    now.saturating_sub(since) >= DAILY_PULL_MS
}

/// Called from the 1 Hz tray tick (AD-62: no clock of its own): once a day
/// without a sync, one forced sync is started in the background. Nothing
/// without an account, and nothing while the last one it started runs.
/// Desktop only: the tray tick is, and a phone syncs when it is opened.
#[cfg(desktop)]
pub fn daily_tick() {
    use tauri::Manager;

    let (Some(app), Some(&booted)) = (RUNTIME.app.get(), RUNTIME.booted_ms.get()) else {
        return;
    };
    let now = now_ms();
    {
        let inner = lock(&RUNTIME.inner);
        let kicked = *lock(&RUNTIME.daily_kicked_ms);
        if inner.descriptor.is_none() || !daily_due(inner.last_attempt_ms, booted, kicked, now) {
            return;
        }
    }
    if RUNTIME.daily_running.swap(true, Ordering::SeqCst) {
        return;
    }
    *lock(&RUNTIME.daily_kicked_ms) = Some(now);
    let state = app.state::<AppState>();
    let platform = Arc::clone(&state.platform);
    let flows = Arc::clone(&state.account_flows);
    tauri::async_runtime::spawn(async move {
        Box::pin(sync(platform, flows, true)).await;
        RUNTIME.daily_running.store(false, Ordering::SeqCst);
    });
}

/// Write-back (AD-325): every write of a setting that travels in the
/// person's files marks the account dirty. Installed once at launch, before
/// anything writes a setting; the pulled values a sync applies are written
/// with the observer suppressed, so they never count as a local change.
/// A moved device notes the key in its own table too (`data_dir`'s), so
/// the change outlives a quit until its record is written (story 121.2).
pub fn watch_settings(data_dir: Option<PathBuf>) {
    registry::set_setting_observer(Box::new(move |key: &str| {
        if key == "voice.wake_enabled" {
            wake_chosen();
        }
        if matches!(key, "agents.server_url" | "agents.view_mode") {
            crate::hq_ipc::reconcile();
        }
        if let ("agents.server_url", Some(data_dir)) = (key, data_dir.as_deref()) {
            let needs_server = !has_server(data_dir);
            update(|inner| inner.needs_server = needs_server);
        }
        // Story E05 S2 (D-3): the embedded app's `wire/state.db` follows the
        // agents server's settings, for `keeperd`'s next start.
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        crate::wire::agent_setting_changed(key);
        if settings_sync::synced_file(key).is_some() {
            if let (Some(data_dir), Some(d)) = (data_dir.as_deref(), descriptor()) {
                crate::account_move::note_changed(data_dir, &d.id, key);
            }
            note_local_change();
        }
    }));
}

/// Something the person's files carry changed on this device: a synced
/// setting, or a drive, model provider, credential choice or Matrix
/// account added or removed. The next sync runs now rather than after the
/// throttle; one already running runs once more when it ends. Nothing at
/// all without an account.
pub fn note_local_change() {
    if descriptor().is_none() {
        return;
    }
    RUNTIME.dirty.store(true, Ordering::SeqCst);
    // Before the app is up the launch sync is still to come, and it will
    // find the flag.
    if let Some(app) = RUNTIME.app.get() {
        spawn_sync(app, false);
    }
}

// ---------------------------------------------------------------------------
// The orchestration
// ---------------------------------------------------------------------------

/// The stop count to capture before waiting for the gate; see
/// [`cancellable`].
fn epoch() -> u64 {
    RUNTIME.attempts.epoch()
}

/// The interrupt of the run holding the gate, for its blocking git calls.
fn interrupt() -> Arc<AtomicBool> {
    Arc::clone(&lock(&RUNTIME.interrupt))
}

/// A new interrupt for a run that now holds the gate.
fn fresh_interrupt() {
    *lock(&RUNTIME.interrupt) = Arc::new(AtomicBool::new(false));
}

/// Stop everything: work still queued for the gate never starts, the run in
/// flight is dropped, its blocking git transfer is told to stop and any
/// sign-in sheet is closed.
fn interrupt_all() {
    RUNTIME.attempts.interrupt();
    lock(&RUNTIME.interrupt).store(true, Ordering::SeqCst);
    // Only the account's sheets: a Matrix sign-in beside it is not ours.
    if let Some(app) = RUNTIME.app.get() {
        use tauri::Manager;
        crate::web_auth::cancel_all(&app.state::<AppState>().account_flows);
    }
}

/// Wait until no blocking git task is still running.
async fn blocking_idle() {
    drop(RUNTIME.blocking.write().await);
}

/// Run `work` (the caller holds the gate) through core's attempt boundary
/// until it finishes or the person cancels, unless a stop came while it was
/// queued (`queued_at` is the [`epoch`] from before the gate was awaited); a
/// cancel logs the step it interrupted once (R387, R410). Returns only once
/// the blocking git work the run started has stopped, so the gate is never
/// let go while something still writes into the clone.
async fn cancellable<T>(queued_at: u64, work: impl Future<Output = T>) -> Run<T> {
    cancellable_until(queued_at, std::future::pending(), work).await
}

/// An interactive retry stops only its predecessor, including discovery.
/// The caller captured `superseded` before waiting for the account gate.
async fn cancellable_until<T>(
    queued_at: u64,
    superseded: impl Future<Output = ()>,
    work: impl Future<Output = T>,
) -> Run<T> {
    // Fresh before the boundary checks the stop count: a stop after the
    // check sets this very token.
    fresh_interrupt();
    let account = descriptor().map(|d| d.id);
    let ran = RUNTIME
        .attempts
        .run_until(queued_at, account.as_deref(), superseded, work)
        .await;
    if matches!(ran, Run::Cancelled) {
        // Stop only this gate-holder's blocking git work. Model downloads
        // and background attempts do not share this interactive stop.
        interrupt().store(true, Ordering::SeqCst);
        update(|inner| inner.phase = AccountPhase::Idle);
    }
    blocking_idle().await;
    ran
}

/// Run blocking git work on the blocking pool, counted in
/// [`Runtime::blocking`] until it returns — even when the run that started
/// it was cancelled and no longer waits for it.
async fn on_blocking_pool<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
) -> Result<T, String> {
    let held = Arc::clone(&RUNTIME.blocking).read_owned().await;
    tokio::task::spawn_blocking(move || {
        let _held = held;
        work()
    })
    .await
    .map_err(|error| format!("the repository task ended unexpectedly: {error}"))
}

/// A refused sign-in (a role taken away, a username keeper cannot use): the
/// account's layers stop applying until a sign-in is accepted again, and the
/// session is no longer trusted for the next background sync.
fn refuse(inner: &mut Inner) {
    layers::install_account_layers(None);
    inner.identity = None;
    inner.devices.clear();
    inner.repo_faults.clear();
    clear_offers(inner);
    RUNTIME.account_gen.fetch_add(1, Ordering::SeqCst);
    bump_preview_consent_generation();
}

/// Offers, what a restore said, and where a move put the settings belong to
/// the directory they were read from; without it, none.
fn clear_offers(inner: &mut Inner) {
    inner.offers = AccountOffersVm::default();
    inner.offered_providers.clear();
    inner.restore = RestoreFacts::default();
    inner.moved = None;
}

/// Sign in (when `interactive`), resolve any clone on disk, run the domain
/// move/records step, and install the layers. The config-repository fetch and
/// push leg ended in 121.4 (R1).
async fn converge(
    platform: Arc<dyn Platform>,
    flows: Arc<OAuthFlowRegistry>,
    interactive: bool,
) -> AccountAttemptVm {
    let Ok(data_dir) = platform.data_dir() else {
        return AccountAttemptVm::Failed;
    };
    let Some(d) = descriptor() else {
        return AccountAttemptVm::Failed;
    };
    let http = match http() {
        Ok(http) => http,
        Err(sentence) => {
            let problem = step_problem(
                AccountStep::Client,
                &d.id,
                Some(AccountProblem::Failed(sentence)),
            );
            update(|inner| inner.problem = problem);
            return AccountAttemptVm::Failed;
        }
    };
    update(|inner| inner.last_attempt_ms = Some(now_ms()));
    // Each sign-in's authorization page reaches the account's view model, so
    // the setup sheet and Settings › Account can offer it to copy (R470); it
    // leaves the view model when that sign-in ends, a dropped one included.
    let shows = keeper_core::sign_in_link::ShowsSignInLink::new(
        platform.as_ref(),
        |flow: u64, link: Option<&keeper_core::sign_in_link::SignInLinkVm>| {
            update(|inner| inner.sign_in_link.apply(flow, link));
        },
    );

    // 1. Who is signing in. A background sync never opens a browser.
    let (known, grant_dead) = {
        let inner = lock(&RUNTIME.inner);
        (inner.identity.clone(), inner.grant_dead)
    };
    let identity = match &known {
        Some(identity) if !(interactive && grant_dead) => identity.clone(),
        _ if !interactive => return AccountAttemptVm::Done,
        _ => {
            update(|inner| {
                inner.phase = AccountPhase::SigningIn;
                inner.problem = None;
            });
            // A closed sheet ends here, through core's boundary: one WARN
            // line, and the attempt closed (R410).
            match RUNTIME
                .attempts
                .step(
                    AccountStep::SignIn,
                    &d.id,
                    oidc::sign_in(&shows, &flows, http, &d),
                )
                .await
            {
                Ok(identity) => {
                    // Someone else signed in on this device: nothing of the
                    // previous person's — layers, forge connection, device
                    // registration, sync time, Story S2 preview consent —
                    // carries over. Also check any persisted Story S2
                    // consenting subject hash on disk in case `known` was
                    // `None` after an earlier crash or keychain wipe.
                    let someone_else = known
                        .as_ref()
                        .is_some_and(|k| k.iss != identity.iss || k.sub != identity.sub);
                    let new_subject = preview_subject_hash(&identity.iss, &identity.sub);
                    #[cfg(any(target_os = "macos", target_os = "linux"))]
                    let keeperd_holds_it = crate::hq_ipc::in_daemon_mode();
                    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
                    let keeperd_holds_it = false;
                    let stale_preview_subject = !keeperd_holds_it
                        && match crate::account_move::preview_subject_decision(&data_dir) {
                            Ok(Some(saved)) => saved != new_subject,
                            Ok(None) => {
                                match crate::account_move::preview_opt_in_decision(&data_dir) {
                                    Ok(Some(flag)) => flag == "1",
                                    Ok(None) => false,
                                    Err(_) => true,
                                }
                            }
                            Err(_) => true,
                        };
                    #[cfg(any(target_os = "macos", target_os = "linux"))]
                    if keeperd_holds_it && !someone_else {
                        forget_daemon_consent_of_another(&new_subject);
                    }
                    if someone_else || stale_preview_subject {
                        let cleared =
                            clear_preview_state_for_account_change(&data_dir, Leaving::SignedOut)
                                .await;
                        if let Err(error) = cleared {
                            tracing::warn!(
                                ?error,
                                "account: could not clear previous person's preview state; rolling back new session and refusing account switch"
                            );
                            rollback_new_session_on_failed_switch(platform.as_ref(), &d.id).await;
                            RUNTIME.account_gen.fetch_add(1, Ordering::SeqCst);
                            bump_preview_consent_generation();
                            update(|inner| {
                                inner.identity = None;
                                inner.grant_dead = true;
                                inner.phase = AccountPhase::Idle;
                                inner.problem = Some(AccountProblem::Failed(error.message));
                            });
                            return AccountAttemptVm::Failed;
                        }
                        if someone_else {
                            layers::install_account_layers(None);
                            if let Err(error) = registry::forget_account_state(&data_dir, &d.id) {
                                tracing::warn!(%error, "account: the previous person's state stayed");
                            }
                            crate::account_move::forget(&data_dir, &d.id);
                        }
                    }
                    // Mark a new sign-in pending before step 7 writes
                    // `last_synced_ms` or `move_once` writes `moved`, so a
                    // sign-in cut halfway is never mistaken for an upgrade.
                    crate::account_move::mark_pending(&data_dir, &d.id);
                    // Core drops a forge item that belonged to another
                    // person when it reads it; whether one is left does not
                    // matter here.
                    session::forge_connected(platform.as_ref(), &d);
                    update(|inner| {
                        if someone_else {
                            inner.devices.clear();
                            inner.repo_faults.clear();
                            clear_offers(inner);
                            inner.last_synced_ms = None;
                            // The device keeps its name, but registers it anew
                            // in the new person's directory.
                            inner.wanted_device =
                                inner.this_device.take().or(inner.wanted_device.take());
                        }
                        inner.identity = Some(identity.clone());
                        inner.grant_dead = false;
                    });
                    RUNTIME.account_gen.fetch_add(1, Ordering::SeqCst);
                    bump_preview_consent_generation();
                    identity
                }
                Err(ended) => {
                    update(|inner| {
                        if ended.refused {
                            refuse(inner);
                        }
                        inner.phase = AccountPhase::Idle;
                        inner.problem = ended.problem;
                    });
                    return ended.attempt;
                }
            }
        }
    };

    // 1b. Story 121.2: a moved device's records need no forge. Its noted
    //     changes, the records applied, its offers and drive roles are
    //     written before the repository is reached, so an unreachable forge
    //     stops none of them.
    if crate::account_move::has_moved(&data_dir, &d.id) {
        let device = lock(&RUNTIME.inner).this_device.clone();
        match device {
            Some(slug) => {
                let (app, platform, data_dir, id, sub) = (
                    RUNTIME.app.get().cloned(),
                    Arc::clone(&platform),
                    data_dir.clone(),
                    d.id.clone(),
                    identity.sub.clone(),
                );
                on_blocking_pool(move || {
                    crate::account_move::records(
                        app.as_ref(),
                        &platform,
                        &data_dir,
                        &id,
                        &sub,
                        &slug,
                    );
                })
                .await
                .ok();
            }
            None => tracing::warn!("account: a moved device without its name; its records wait"),
        }
    }

    update(|inner| inner.phase = AccountPhase::Syncing);
    let clone = clone_dir(&data_dir, &d.id);

    // 5. Whose directory it is. Someone else's: stop, with no layers.
    //    A device not yet registered for this account takes a name no other
    //    device in the person's directory holds (two machines with one host
    //    name must not share a device record) — unless the record of that
    //    name is this class and platform: then it is this device from before a
    //    reinstall, and it is adopted and restored from (AD-329).
    let (registered, wanted) = {
        let inner = lock(&RUNTIME.inner);
        (inner.this_device.clone(), inner.wanted_device.clone())
    };
    // Only an install not yet registered needs this machine's fingerprint,
    // which may block (a spawned `ioreg`): off the runtime's workers.
    let machine = match &registered {
        Some(_) => None,
        None => {
            let sub = identity.sub.clone();
            on_blocking_pool(move || machine_fingerprint(&sub))
                .await
                .unwrap_or(None)
        }
    };
    let device = match &registered {
        Some(device) => device.clone(),
        None => {
            let device = layout::free_device_slug(
                &WorktreeFiles(&clone),
                &identity.login,
                &wanted.unwrap_or_else(|| default_device_name(&data_dir)),
                false,
                device_class(),
                std::env::consts::OS,
                machine.as_deref(),
                None,
            );
            update(|inner| inner.wanted_device = Some(device.clone()));
            device
        }
    };
    let found = {
        let mut inner = lock(&RUNTIME.inner);
        apply_clone(&mut inner, &clone, &d, &identity, &device)
    };
    if matches!(found, Found::NotMine) {
        let blocked = lock(&RUNTIME.inner).problem.clone();
        step_problem(AccountStep::Fetch, &d.id, blocked);
        update(|inner| inner.phase = AccountPhase::Idle);
        return AccountAttemptVm::Failed;
    }

    // 5b. Story 121.2: once the person's domain is found, this device moves
    //     its part of the clone on disk into that domain's records, once.
    let moved_facts = {
        let (app, platform, data_dir, clone, login, slug, id) = (
            RUNTIME.app.get().cloned(),
            Arc::clone(&platform),
            data_dir.clone(),
            clone.clone(),
            identity.login.clone(),
            device.clone(),
            d.id.clone(),
        );
        let sub = identity.sub.clone();
        on_blocking_pool(move || {
            crate::account_move::step(
                app.as_ref(),
                &platform,
                &data_dir,
                &clone,
                &login,
                &slug,
                &id,
                &sub,
            )
        })
        .await
        .ok()
        .flatten()
    };
    let moved = crate::account_move::has_moved(&data_dir, &d.id);
    if moved {
        let records = {
            let (data_dir, id) = (data_dir.clone(), d.id.clone());
            on_blocking_pool(move || crate::account_move::offer_records(&data_dir, &id))
                .await
                .unwrap_or_default()
        };
        let mine = {
            let (platform, data_dir, id) = (Arc::clone(&platform), data_dir.clone(), d.id.clone());
            on_blocking_pool(move || account_settings::gather(&platform, &data_dir, &id))
                .await
                .ok()
                .and_then(Result::ok)
        };
        let (providers, matrix) = records;
        let offers = mine
            .as_ref()
            .map(|mine| manifest::offers(&providers, &matrix, &mine.providers, &mine.matrix));
        update(|inner| {
            if let Some(offers) = offers {
                inner.offers = offers;
                inner.offered_providers = providers;
            }
            if moved_facts.is_some() {
                inner.moved = moved_facts;
            }
        });
        // This install restores itself from what waits — its first
        // restore was kept there at its move (H2) — and retries what is
        // still missing, on every sync, as step 6b does before the move.
        if let Some(mine) = &mine {
            match registry::get_account_restored(&data_dir, &d.id) {
                Ok(restored) => {
                    let pending = registry::get_account_restore_pending(&data_dir, &d.id)
                        .inspect_err(|error| {
                            tracing::warn!(%error, "account: what waits to be restored does not read");
                        })
                        .ok();
                    restore(&platform, &data_dir, &d.id, mine, restored, pending, None).await;
                }
                Err(error) => {
                    tracing::warn!(%error, "account: whether this install restored does not read");
                }
            }
        }
    }

    // 6c. This device's log, once a day while `diagnostics.log_upload` is
    //     on — only for a moved, registered device. A log that did not go is
    //     a WARN line, and the next sync tries again.
    if moved && registered.is_some() {
        let (data_dir, id, device) = (data_dir.clone(), d.id.clone(), device.clone());
        let due = log_checked_secs(&id, MOVED_LOG);
        on_blocking_pool(move || {
            let enabled = registry::get_log_upload(&data_dir).unwrap_or(false);
            if !enabled || !log_upload::is_due(true, None, due, now_ms() / 1000) {
                return;
            }
            match log_bundle(&device) {
                Ok(bundle) if bundle.is_empty() => {}
                Ok(bundle) => {
                    let sent = crate::account_move::send_log(&data_dir, &id, &bundle);
                    match sent.outcome {
                        log_upload::LogUploadOutcomeVm::Sent
                        | log_upload::LogUploadOutcomeVm::Unchanged => {
                            record_log_checked(&id, MOVED_LOG);
                        }
                        _ => {
                            tracing::warn!(sentence = %sent.sentence, "account: the log did not go")
                        }
                    }
                }
                Err(error) => tracing::warn!(%error, "account: this device's log does not read"),
            }
        })
        .await
        .ok();
    }

    // 7. The layers, from the clone as it now stands.
    let synced = now_ms();
    if let Err(error) = registry::set_account_last_synced_ms(&data_dir, &d.id, synced) {
        tracing::warn!(%error, "account: could not record the sync time");
    }
    if registered.is_none() {
        if let Err(error) = registry::set_account_device_slug(&data_dir, &d.id, &device) {
            tracing::warn!(%error, "account: could not remember this device's name");
        }
    }
    // AD-341: the clone as it now stands may carry newer models; bring the
    // hydrated copy up to date beside it, in the background.
    crate::transcribe_ipc::spawn_models_fetch(Arc::clone(&platform));
    let needs_server = !has_server(&data_dir);
    let another = crate::hq_ipc::service().is_some_and(|hq| paired_for_another(&hq));
    update(|inner| {
        apply_clone(inner, &clone, &d, &identity, &device);
        inner.last_synced_ms = Some(synced);
        inner.needs_server = needs_server;
        // Nothing of theirs comes by a pairing that is another person's.
        inner.waits_for_settings = !moved || another;
        if registered.is_none() {
            inner.this_device = Some(device.clone());
            inner.wanted_device = None;
        }
        if !matches!(inner.problem, Some(AccountProblem::Blocked { .. })) {
            inner.problem = None;
        }
        inner.phase = AccountPhase::Idle;
    });
    if lock(&RUNTIME.inner).problem.is_some() {
        AccountAttemptVm::Failed
    } else {
        AccountAttemptVm::Done
    }
}

/// The keeper release this build is, and the source it was built from, as
/// `build_identity`'s banner names them.
pub(crate) const KEEPER_VERSION: &str = env!("CARGO_PKG_VERSION");
const KEEPER_COMMIT: &str = env!("KEEPER_BUILD_SHA");

/// The daily-upload clock's name for a moved device's log (story 121.2),
/// which lives in the person's log drive, not at a repository path.
const MOVED_LOG: &str = "moved:.keeper-logs";

/// When this process last found this device's log in the repository up to
/// date (`rel`, of account `account`), in seconds.
fn log_checked_secs(account: &str, rel: &str) -> Option<i64> {
    lock(&RUNTIME.log_checked)
        .as_ref()
        .filter(|(checked_account, checked_rel, _)| {
            checked_account == account && checked_rel == rel
        })
        .map(|&(_, _, at)| at)
}

/// The repository now holds this device's newest log, pushed or already
/// there: the daily upload's clock starts again.
fn record_log_checked(account: &str, rel: &str) {
    *lock(&RUNTIME.log_checked) = Some((account.to_owned(), rel.to_owned(), now_ms() / 1000));
}

/// The last lines of the log at `path`: what the upload keeps of one, and a little more. Blocking.
pub(crate) fn log_tail(path: &Path) -> std::io::Result<Vec<u8>> {
    use std::io::{Read, Seek, SeekFrom};

    let want = (log_upload::MAX_BYTES + 64 * 1024) as u64;
    let mut file = std::fs::File::open(path)?;
    let len = file.metadata()?.len();
    let start = len.saturating_sub(want);
    file.seek(SeekFrom::Start(start))?;
    let mut bytes = Vec::with_capacity(len.min(want) as usize);
    file.take(want).read_to_end(&mut bytes)?;
    if start > 0 {
        log_upload::drop_partial_first_line(&mut bytes);
    }
    Ok(bytes)
}

/// This device's log as the upload carries it: the newest rotated generation,
/// then the live file, either read as empty when it is not there. Empty when
/// neither holds a line. Blocking.
///
/// Only each file's tail is read — the live file may be 64 MiB and the
/// upload keeps 512 KiB — with a little more than the cap, so `bundle` still
/// finds a line break to start the kept tail on. A file that is there and
/// cannot be read fails the whole upload rather than replacing the
/// repository's copy with less than the log holds.
fn log_bundle(device: &str) -> Result<Vec<u8>, String> {
    let home = std::env::var("HOME").ok();
    log_bundle_of(&crate::debug_log::app_log_path(), home.as_deref(), device)
}

/// [`log_bundle`] of the log at `path`, with `home` written as `~`.
pub(crate) fn log_bundle_of(
    path: &Path,
    home: Option<&str>,
    device: &str,
) -> Result<Vec<u8>, String> {
    let read = |path: &Path| match log_tail(path) {
        Ok(bytes) => Ok(String::from_utf8_lossy(&bytes).into_owned()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(String::new()),
        Err(error) => Err(format!(
            "keeper could not read its log file {}: {error}.",
            path.display()
        )),
    };
    let older = read(&keeper_logfile::RotatingFile::generation(path, 1))?;
    let current = read(path)?;
    Ok(log_upload::bundle(
        &older,
        &current,
        home,
        log_upload::Header {
            device,
            version: KEEPER_VERSION,
            commit: KEEPER_COMMIT,
        },
    ))
}

pub(crate) const DRIVES_MANIFEST: &str = "drives";
/// The providers' offer base, under the name older builds wrote (DW-E108-6).
pub(crate) const PROVIDERS_MANIFEST: &str = "bots";
pub(crate) const MATRIX_MANIFEST: &str = "matrix";

/// A manifest base as stored, or `None` when there is none or it does not
/// read — then every entry this device has counts as changed here, which
/// is what a first sync is.
pub(crate) fn manifest_base<T: serde::de::DeserializeOwned>(
    data_dir: &Path,
    account_id: &str,
    which: &str,
) -> Result<Option<Vec<T>>, CoreError> {
    let Some(json) = registry::get_account_manifest_base(data_dir, account_id, which)? else {
        return Ok(None);
    };
    match serde_json::from_str(&json) {
        Ok(base) => Ok(Some(base)),
        Err(error) => {
            tracing::warn!(%error, which, "account: a manifest base is malformed; starting over");
            Ok(None)
        }
    }
}

/// Restore this device from its file at the tip, the first time a sync of
/// this install lands, and retry what waits on every later one. The marker
/// is set once what waits has been recorded, whether or not the file
/// existed: from then on this device's own state is the truth and
/// overwrites the file, so a drive the person later deletes stays deleted.
///
/// Nothing runs while this device's drives or what waits cannot be read:
/// the plan would take every drive for missing. A moved device runs it with
/// no tip: its first restore waits in `pending` since its move (story 121.2).
async fn restore(
    platform: &Arc<dyn Platform>,
    data_dir: &Path,
    account_id: &str,
    mine: &account_settings::Mine,
    restored: bool,
    pending: Option<RestorePending>,
    tip: Option<DeviceStateFile>,
) {
    let (Some(mut pending), true) = (pending, mine.catalog.drives_known) else {
        return;
    };
    let account_id = account_id.to_owned();
    let first = !restored;
    let catalog = &mine.catalog;
    let plan = tip.as_ref().filter(|_| first).map(|file| {
        let drives: Vec<_> = catalog
            .drives
            .iter()
            .map(|drive| {
                settings_sync::DriveRef::named(&drive.remote_url, &drive.branch, &drive.name)
            })
            .collect();
        let providers: Vec<_> = catalog.providers.iter().map(|(_, p)| p.clone()).collect();
        let matrix: Vec<String> = mine.matrix.iter().map(|m| m.user_id.clone()).collect();
        device_state::restore_plan(file, &drives, &providers, &matrix)
    });
    // A Matrix account signed in here since is no longer waiting.
    pending.matrix.retain(|waiting| {
        !mine
            .matrix
            .iter()
            .any(|m| m.user_id.trim() == waiting.user_id.trim())
    });
    if plan.is_none() && pending.is_empty() {
        if first {
            mark_restored(data_dir, &account_id);
        }
        return;
    }
    let ran = {
        let (platform, data_dir, account_id) = (
            Arc::clone(platform),
            data_dir.to_owned(),
            account_id.clone(),
        );
        let app = RUNTIME.app.get().cloned();
        on_blocking_pool(move || {
            // What a restore writes is this device's own state now, which
            // the next sync publishes — not a change another device made.
            let outcome = account_restore::run(
                app.as_ref(),
                &platform,
                &data_dir,
                &account_id,
                plan,
                &mut pending,
            );
            (outcome, pending)
        })
        .await
    };
    let (outcome, pending) = match ran {
        Ok((Ok(outcome), pending)) => (outcome, pending),
        Ok((Err(error), _)) => {
            tracing::warn!(%error, "account: this device was not restored; the next sync tries again");
            return;
        }
        Err(sentence) => {
            tracing::warn!(%sentence, "account: this device was not restored; the next sync tries again");
            return;
        }
    };
    // Only once what waits is safely recorded may the marker say the
    // restore ran: otherwise the next sync starts it over.
    if let Err(error) = registry::set_account_restore_pending(data_dir, &account_id, &pending) {
        tracing::warn!(%error, "account: what waits to be restored was not recorded; the next sync tries again");
        return;
    }
    if first {
        mark_restored(data_dir, &account_id);
    }
    let waiting: Vec<(String, String)> = pending
        .drives
        .iter()
        .map(|table| {
            let field = |name: &str| {
                table
                    .get(name)
                    .and_then(toml::Value::as_str)
                    .unwrap_or_default()
                    .to_owned()
            };
            (field("local_path"), field("name"))
        })
        .collect();
    update(|inner| {
        if first {
            inner.restore.restored = Some((outcome.drives, outcome.providers));
        }
        inner.restore.waiting = waiting;
    });
    // What was made here goes into the person's files on the next pass.
    if outcome != account_restore::Outcome::default() || first {
        RUNTIME.dirty.store(true, Ordering::SeqCst);
    }
    start_matrix_sign_in(data_dir, &account_id, &pending.matrix);
}

fn mark_restored(data_dir: &Path, account_id: &str) {
    if let Err(error) = registry::set_account_restored(data_dir, account_id) {
        tracing::warn!(%error, "account: could not remember that this device was restored");
    }
}

/// Whether keeper's main window has the person's attention: the only time a
/// sign-in sheet may open by itself (F11).
fn window_focused(app: &AppHandle) -> bool {
    use tauri::Manager;

    app.get_webview_window("main")
        .and_then(|window| window.is_focused().ok())
        .unwrap_or(false)
}

/// Start one single sign-on for the first waiting `oidc` Matrix account,
/// once per install and only while keeper's window is in front — otherwise
/// it waits for the next focused sync. The sheet carries the account's
/// identity-provider session, so it is one tap (AD-331). Password and Beeper
/// accounts stay offers; nothing is signed in without a sign-in.
///
/// The sign-in has its own line under Settings › Account (102.9, R480/02):
/// "finish signing in" with its authorization page to copy and Cancel
/// (`cancel_oidc`, the Matrix registry's) while it waits, then how it ended.
/// It is not the account's own sign-in, so `phase` never says it. Which
/// attempt owns that line, and Cancel's reach before the flow is registered,
/// are `RestoreSignInAttempt`'s (R500).
fn start_matrix_sign_in(data_dir: &Path, account_id: &str, waiting: &[MatrixState]) {
    use tauri::Manager;

    let Some(homeserver) = waiting
        .iter()
        .find(|m| m.kind == "oidc" && !m.homeserver_url.trim().is_empty())
        .map(|m| m.homeserver_url.clone())
    else {
        return;
    };
    let Some(app) = RUNTIME.app.get().cloned() else {
        return;
    };
    if !window_focused(&app) {
        return;
    }
    match registry::get_account_restore_matrix_started(data_dir, account_id) {
        Ok(false) => {}
        Ok(true) => return,
        Err(error) => {
            tracing::warn!(%error, "account: whether the Matrix sign-in started does not read");
            return;
        }
    }
    if let Err(error) = registry::set_account_restore_matrix_started(data_dir, account_id) {
        tracing::warn!(%error, "account: the Matrix sign-in was not started");
        return;
    }
    // The attempt — and its hold on Cancel — exists before the row offers
    // Cancel and before anything is spawned; only it may write that row
    // (R500). The decisions are `keeper_core::org_account::state`'s.
    let mut attempt = None;
    update(|inner| {
        attempt = Some(keeper_oidc::restore::begin_matrix_sign_in(
            &mut inner.restore,
            &homeserver,
            &app.state::<AppState>().oauth_flows,
        ));
    });
    let Some(attempt) = attempt else {
        return;
    };
    let restore: keeper_core::org_account::state::RestoreFactsAccess =
        std::sync::Arc::new(|change: &mut dyn FnMut(&mut RestoreFacts)| {
            update(|inner| change(&mut inner.restore));
        });
    tauri::async_runtime::spawn(async move {
        let state = app.state::<AppState>();
        let state: &AppState = state.inner();
        let cancel = attempt.cancel();
        attempt
            .run(restore, |links| async move {
                crate::ipc::sign_in_oidc(
                    state,
                    &homeserver,
                    move |flow: u64, link: Option<&keeper_core::sign_in_link::SignInLinkVm>| {
                        links.show(flow, link);
                    },
                    cancel,
                )
                .await
                .map(drop)
            })
            .await;
    });
}

/// A Matrix account was added on this device: the preferences this device's
/// file kept for it while it waited to be restored — its hue and the muted
/// networks — are applied before `added` is answered, it stops waiting, and
/// the account travels in the person's files.
pub fn matrix_account_added(state: &AppState, added: &mut keeper_core::vm::AccountVm) {
    crate::notify_permission::needed();
    let Some(account_id) = account_id() else {
        return;
    };
    let Ok(dir) = state.platform.data_dir() else {
        return;
    };
    if let Ok(mut pending) = registry::get_account_restore_pending(&dir, &account_id) {
        let at = pending
            .matrix
            .iter()
            .position(|m| m.user_id.trim() == added.user_id.trim());
        if let Some(at) = at {
            let restored = pending.matrix.remove(at);
            let applied = (|| -> Result<(), CoreError> {
                if let Some(hue) = restored.hue_index.and_then(|hue| u8::try_from(hue).ok()) {
                    registry::set_account_hue_index(&dir, &added.account_id, hue)?;
                    added.hue_index = hue;
                }
                // Through the manager, so the notifier stops raising them
                // now and not only after a relaunch.
                for network in &restored.muted_networks {
                    state
                        .accounts
                        .network_mute_set(&state.platform, network, true)?;
                }
                registry::set_account_restore_pending(&dir, &account_id, &pending)
            })();
            if let Err(error) = applied {
                tracing::warn!(%error, "account: a restored Matrix account's preferences were not applied");
            }
        }
    }
    note_local_change();
}

/// One sync: at most every [`SYNC_INTERVAL_MS`] unless `force` or a local
/// change is waiting, never while another runs, never without someone
/// signed in.
///
/// A local change that finds a sync running leaves the dirty flag set (the
/// gate is taken, so its own sync returns at once); the running sync sees
/// the flag when it ends and goes once more. That is the whole coalescing:
/// any number of changes during one sync cost one more, and no timer.
async fn sync(
    platform: Arc<dyn Platform>,
    flows: Arc<OAuthFlowRegistry>,
    force: bool,
) -> AccountVm {
    let queued_at = epoch();
    {
        let inner = lock(&RUNTIME.inner);
        let due = inner
            .last_attempt_ms
            .is_none_or(|at| now_ms().saturating_sub(at) >= SYNC_INTERVAL_MS);
        let dirty = RUNTIME.dirty.load(Ordering::SeqCst);
        if inner.descriptor.is_none() || inner.identity.is_none() || !(force || due || dirty) {
            return state::vm(&facts(&inner));
        }
    }
    let Ok(_gate) = RUNTIME.gate.try_lock() else {
        // Whoever holds it runs the sync once more when they let go. One that is only due
        // comes again by itself.
        if force {
            RUNTIME.dirty.store(true, Ordering::SeqCst);
        }
        return current_vm();
    };
    loop {
        RUNTIME.dirty.store(false, Ordering::SeqCst);
        // A background sync is no attempt of the person's: its outcome is
        // the account's state, not `attempt`.
        let _ = cancellable(
            queued_at,
            converge(Arc::clone(&platform), Arc::clone(&flows), false),
        )
        .await;
        if !RUNTIME.dirty.load(Ordering::SeqCst) || epoch() != queued_at {
            break;
        }
    }
    current_vm()
}

/// Sign in and sync, waiting for anything already running — unless a
/// cancel, sign-out or forget comes while it waits.
async fn sign_in_and_sync(platform: Arc<dyn Platform>, flows: Arc<OAuthFlowRegistry>) -> AccountVm {
    let queued_at = epoch();
    let (superseded, this_sign_in) = {
        let _request = lock(&RUNTIME.sign_in_requests);
        // Cancel only earlier interactive work, even before its OAuth
        // registration. Capture this attempt's latch in the same step, so
        // another command cannot cancel between the two and go unnoticed.
        flows.cancel_all();
        let superseded = flows.cancel_latch();
        let this_sign_in = RUNTIME.sign_ins.fetch_add(1, Ordering::SeqCst) + 1;
        update(|inner| inner.attempt = Some(AccountAttemptVm::Running));
        (superseded, this_sign_in)
    };
    let gate = RUNTIME.gate.lock().await;
    // An obsolete queued request must not even clear the dirty marker.
    // The latched stop is checked before polling discovery or later legs.
    let work = async {
        RUNTIME.dirty.store(false, Ordering::SeqCst);
        converge(platform, flows, true).await
    };
    let attempt = cancellable_until(queued_at, superseded.cancelled(), work)
        .await
        .attempt();
    update(|inner| {
        if RUNTIME.sign_ins.load(Ordering::SeqCst) == this_sign_in {
            inner.attempt = Some(attempt);
        }
    });
    drop(gate);
    // Signed in now, the agents server may take this device by its sign-in
    // (109.6) — whether or not the settings sync went through.
    crate::hq_ipc::account_changed();
    resync_if_dirty();
    current_vm()
}

/// A change noted while the gate was held by something other than `sync`
/// (a sign-in, a rename) found its own sync refused and nothing to re-run
/// it: run it now that the gate is free.
fn resync_if_dirty() {
    if RUNTIME.dirty.load(Ordering::SeqCst) {
        if let Some(app) = RUNTIME.app.get() {
            spawn_sync(app, false);
        }
    }
}

/// [`resync_if_dirty`] when it goes. Made before the gate is taken by something other than
/// a sync, it goes after it.
struct ThenResync;

impl Drop for ThenResync {
    fn drop(&mut self) {
        resync_if_dirty();
    }
}

/// End anything in flight or queued, and wait until it has let go —
/// including the blocking git work a cancelled run leaves behind.
async fn stop_running() -> tokio::sync::MutexGuard<'static, ()> {
    interrupt_all();
    let gate = RUNTIME.gate.lock().await;
    blocking_idle().await;
    gate
}

// ---------------------------------------------------------------------------
// Deep links
// ---------------------------------------------------------------------------

/// `keeper://setup?…` — the one-input bootstrap (a link, or the Camera app
/// reading a QR code).
pub fn is_setup_link(url: &url::Url) -> bool {
    url.scheme() == "keeper" && url.host_str() == Some("setup")
}

/// Whether a deep link answers an organisation-account sign-in
/// (`keeper://oauth/<id>/…`, the descriptor's redirects) rather than a Matrix
/// sign-in (`dev.tgorka.keeper:/oauth/callback`, or the older
/// `keeper://oauth/callback`). The two wait in separate registries, so
/// neither's cancel can end the other's.
pub fn is_account_callback(url: &str) -> bool {
    url::Url::parse(url).is_ok_and(|url| {
        url.scheme() == "keeper" && url.host_str() == Some("oauth") && url.path() != "/callback"
    })
}

/// Hand a setup link to the webview, which opens the confirmation sheet. A
/// link that launched keeper arrives before anything listens, so it waits
/// for [`account_subscribe`].
pub fn setup_link_arrived(app: &AppHandle, link: &str) {
    if RUNTIME.webview_listening.load(Ordering::SeqCst) {
        if let Err(error) = app.emit(ACCOUNT_SETUP_EVENT, link) {
            tracing::warn!(%error, "account: could not hand the setup link to the window");
        }
    } else {
        *lock(&RUNTIME.pending_link) = Some(link.to_owned());
    }
}

// ---------------------------------------------------------------------------
// Drives and model providers (AD-315)
// ---------------------------------------------------------------------------

/// What the IPC answers for a stored source: core answers `account` only
/// for a row bound to the configured account, and a drive's `forge:<id>`
/// verbatim.
fn credential_source_value(stored: Option<String>) -> String {
    match stored {
        Some(value) if value == "account" || forges::forge_credential_id(&value).is_some() => value,
        _ => "keychain".to_owned(),
    }
}

/// A source the frontend sent, and the account it binds to: `account`
/// needs a configured account, whose id the row then records.
/// `drive_sources` is the repository sources a drive may sign in with
/// (`forge:<id>`, stored verbatim); `None` for a model provider, which takes
/// none of them.
fn parse_source(
    source: &str,
    account_id: Option<String>,
    drive_sources: Option<&[ForgeSource]>,
) -> Result<(Option<String>, Option<String>), IpcError> {
    match source {
        "keychain" => Ok((None, None)),
        "account" => match account_id {
            Some(id) => Ok((Some("account".to_owned()), Some(id))),
            None => Err(refusal("No account is set up on this device.")),
        },
        other => match (drive_sources, forges::forge_credential_id(other)) {
            (Some(sources), Some(id)) if forges::find(sources, id).is_some() => {
                Ok((Some(other.to_owned()), account_id))
            }
            (Some(_), Some(id)) => Err(refusal(format!(
                "keeper has no repository source \"{id}\" on this device."
            ))),
            (Some(_), None) => Err(refusal(format!(
                "\"{other}\" is not a credential source; use \"keychain\", \"account\" or \"forge:<source>\"."
            ))),
            (None, _) => Err(refusal(format!(
                "\"{other}\" is not a credential source; use \"keychain\" or \"account\"."
            ))),
        },
    }
}

// ---------------------------------------------------------------------------
// Commands
// ---------------------------------------------------------------------------

/// The account as the Account section draws it. Re-reads `account.toml`,
/// so a hand edit shows the next time Settings opens (spec §2.3).
#[tauri::command]
pub async fn account_state(state: State<'_, AppState>) -> Result<AccountVm, IpcError> {
    if let Ok(_gate) = RUNTIME.gate.try_lock() {
        let changed = {
            let mut inner = lock(&RUNTIME.inner);
            load_local(state.platform.as_ref(), &mut inner)
        };
        if changed {
            crate::hq_ipc::account_changed();
            let vm = current_vm();
            publish(&vm);
            return Ok(vm);
        }
    }
    Ok(current_vm())
}

/// Stream every change of [`AccountVm`]; the current one is sent at once.
/// Also delivers a setup link that launched keeper (see [`setup_link_arrived`]).
#[tauri::command]
pub fn account_subscribe(app: AppHandle, channel: Channel<AccountVm>) -> Result<String, IpcError> {
    let id = ulid::Ulid::new().to_string();
    channel
        .send(current_vm())
        .map_err(|error| refusal(format!("the account subscription could not start: {error}")))?;
    lock(&RUNTIME.subscribers).insert(id.clone(), channel);
    RUNTIME.webview_listening.store(true, Ordering::SeqCst);
    if let Some(link) = lock(&RUNTIME.pending_link).take() {
        setup_link_arrived(&app, &link);
    }
    Ok(id)
}

#[tauri::command]
pub fn account_unsubscribe(subscription_id: String) -> Result<(), IpcError> {
    lock(&RUNTIME.subscribers).remove(&subscription_id);
    Ok(())
}

/// The name typed over the one the setup's sheet `offered`: it is this
/// device's from now on. `None` for the offered one, which is a file name of
/// the account's repository and nobody's choice.
fn chosen_name(typed: &str, offered: &str) -> Result<Option<String>, IpcError> {
    let typed = device_name::server_trim(typed);
    if typed.is_empty() || typed == offered {
        return Ok(None);
    }
    if typed.chars().any(char::is_control) {
        return Err(refusal("A device's name is one line of plain text."));
    }
    device_name::host_rule(typed)
        .map(|name| Some(name.to_owned()))
        .map_err(|why| refusal(why.to_string()))
}

/// Whether the sign-in a setup began ended with the person signed in. Continue
/// takes the session for dead, also one of the same account from before, and only
/// a sign-in that ends well revives it: whoever closed it is not signed in anew.
fn sign_in_held(inner: &Inner) -> bool {
    inner.identity.is_some() && !inner.grant_dead
}

/// What the setup's sheet chose beside the account, written once the person is
/// signed in and not before: a sign-in they closed leaves nothing. The name goes
/// first, as the agents server takes this device under it. What could not be
/// written, in sentences.
async fn keep_choices(
    state: &State<'_, AppState>,
    name: Option<String>,
    agents: LinkedServer,
) -> Vec<String> {
    let mut missed = Vec::new();
    if let Some(name) = name {
        if let Err(error) = device_name_set(state.clone(), name).await {
            tracing::warn!(message = %error.message, "account: the name typed at the setup was not taken");
            missed.push(format!(
                "This device's name was not changed: {}",
                error.message
            ));
        }
    }
    if let LinkedServer::Named(server) = agents {
        match crate::hq_ipc::server_offered(&server).await {
            Ok(true) => {}
            Ok(false) => {
                tracing::info!(
                    "account: this device has an agents server by now; the link's is not set"
                );
            }
            Err(error) => {
                tracing::warn!(message = %error.message, "account: the agents server of the setup link was not set");
                missed.push(format!(
                    "This device does not use the link's agents server yet: {}",
                    error.message
                ));
            }
        }
    }
    missed
}

/// The agents server a setup link names, where this device has none: a link
/// never takes it to another one.
fn server_to_set(data_dir: &Path, input: &str) -> LinkedServer {
    if has_server(data_dir) {
        return LinkedServer::Unnamed;
    }
    descriptor::setup_agents_server(input)
}

/// Whether this device knows an agents server. An address that does not read
/// counts as one: nothing is set over it.
fn has_server(data_dir: &Path) -> bool {
    registry::get_agents_server_url(data_dir).map_or(true, |stored| {
        stored.is_some_and(|url| !url.trim().is_empty())
    })
}

/// Read a pasted link, a `keeper://setup` link or a bare `https://` URL,
/// fetch the descriptor when it is a URL, and describe it for the
/// confirmation sheet. Nothing is written.
#[tauri::command]
pub async fn account_setup_resolve(
    state: State<'_, AppState>,
    input: String,
) -> Result<AccountSetupVm, IpcError> {
    let data_dir = state.platform.data_dir().map_err(to_ipc_error)?;
    let parsed = descriptor::parse_setup_input(input.trim())
        .map_err(|error| account_ipc_error(AccountError::from(error)))?;
    let (d, source) = match parsed {
        SetupInput::Url(url) => {
            let http =
                http().map_err(|sentence| account_ipc_error(AccountError::Internal(sentence)))?;
            (
                descriptor::fetch(http, &url)
                    .await
                    .map_err(account_ipc_error)?,
                Some(url),
            )
        }
        SetupInput::Inline(d) => (d, None),
    };
    // Registered means this install published a device for *this* account;
    // a forgotten account, or another one, leaves the name free to edit.
    let registered = read_or_warn(
        registry::get_account_device_slug(&data_dir, &d.id),
        "this device's registered name; the setup offers a new one",
    )
    .is_some();
    let agents = server_to_set(&data_dir, &input);
    let setup_id = ulid::Ulid::new().to_string();
    let vm = state::setup_vm(
        setup_id.clone(),
        &d,
        descriptor().as_ref(),
        device_name(&data_dir, &d.id),
        device_class(),
        registered,
        &agents,
    );
    let mut inner = lock(&RUNTIME.inner);
    // One sheet at a time: a second paste replaces the first.
    inner.setups.clear();
    inner.setups.insert(
        setup_id,
        Setup {
            d,
            source,
            agents,
            offered_name: vm.device_name.clone(),
        },
    );
    Ok(vm)
}

/// The person pressed Continue: write `account.toml`, then sign in, connect
/// the forge, sync and install the layers. Progress arrives through the
/// subscription; the answer is where it ended.
#[tauri::command]
pub async fn account_setup_confirm(
    state: State<'_, AppState>,
    setup_id: String,
    device_name: String,
) -> Result<AccountVm, IpcError> {
    let data_dir = state.platform.data_dir().map_err(to_ipc_error)?;
    let name = {
        let inner = lock(&RUNTIME.inner);
        let offered = inner.setups.get(&setup_id).map(|setup| &setup.offered_name);
        chosen_name(&device_name, offered.map_or("", String::as_str))?
    };
    let Some(setup) = lock(&RUNTIME.inner).setups.remove(&setup_id) else {
        return Err(refusal("This setup has expired. Paste the link again."));
    };
    let Setup {
        d, source, agents, ..
    } = setup;
    let slug = layout::device_slug(&device_name);

    let gate = stop_running().await;
    // One account per install. The session, the drives and model providers set
    // to use it, its per-account state and its clone belong to the
    // descriptor they were made under: a different account, or the same id
    // pointing at another identity provider, client or repository, starts
    // from none of them — its tokens must never reach the new hosts.
    let replaced = descriptor().filter(|previous| d.replaces(previous));
    if let Some(previous) = replaced {
        // Clear Story S2 preview consent, binding, and fingerprint BEFORE
        // signing out the previous OIDC session so a failed cleanup never
        // leaves the previous session deleted while consent survives (P1 #4).
        clear_preview_state_for_account_change(&data_dir, Leaving::SignedOut).await?;
        RUNTIME.account_gen.fetch_add(1, Ordering::SeqCst);
        bump_preview_consent_generation();
        if let Ok(http) = http() {
            // The new sign-in's sheet opens next; a provider sign-out page
            // for the old account would only stand in its way.
            if let Err(error) = oidc::sign_out(state.platform.as_ref(), http, &previous).await {
                tracing::warn!(%error, "account: the previous account could not be signed out");
            }
        }
        forget_local_state(&data_dir, &previous.id)?;
    } else if descriptor().is_none() {
        // First account setup on this install: unconditionally clear any
        // prior accountless or orphan Story S2 preview consent, binding, or
        // fingerprint BEFORE writing `account.toml` (P0 #2).
        clear_preview_state_for_account_change(&data_dir, Leaving::SignedOut).await?;
        RUNTIME.account_gen.fetch_add(1, Ordering::SeqCst);
        bump_preview_consent_generation();
    }
    let path = descriptor_path(&data_dir);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|error| {
            refusal(format!(
                "keeper could not create {}: {error}",
                parent.display()
            ))
        })?;
    }
    descriptor::store(&path, &d).map_err(to_ipc_error)?;
    layers::install_account_layers(None);
    layers::set_account_faults(Vec::new());
    keeper_hq_client::drive_settings::clear(&data_dir);
    // A stored session that does not restore is not a stop here — Continue
    // signs in afresh below — but it is logged, never dropped.
    let identity = session::identity(state.platform.as_ref(), &d).unwrap_or_else(|error| {
        tracing::warn!(
            step = AccountStep::Restore.as_str(),
            account = %d.id,
            kind = error.kind(),
            "account: the stored session was not restored; signing in afresh"
        );
        None
    });
    let last_synced_ms = read_or_warn(
        registry::get_account_last_synced_ms(&data_dir, &d.id),
        "when the settings last synced",
    );
    // The name on the sheet is registered by the first publish that lands,
    // not here: a Continue whose sync never reached the repository must not
    // make the device look registered.
    let this_device = read_or_warn(
        registry::get_account_device_slug(&data_dir, &d.id),
        "this device's registered name; it is registered again",
    );
    let wanted_device = this_device.is_none().then_some(slug);
    update(|inner| {
        let setups = std::mem::take(&mut inner.setups);
        *inner = Inner {
            descriptor: Some(d),
            source,
            identity,
            this_device,
            wanted_device,
            last_synced_ms,
            setups,
            ..Inner::default()
        };
        // A fresh setup always asks the identity provider, even when a
        // session for this account is still in the keychain.
        inner.grant_dead = true;
    });
    RUNTIME.account_gen.fetch_add(1, Ordering::SeqCst);
    bump_preview_consent_generation();
    drop(gate);
    let vm = Box::pin(sign_in_and_sync(
        Arc::clone(&state.platform),
        Arc::clone(&state.account_flows),
    ))
    .await;
    if !sign_in_held(&lock(&RUNTIME.inner)) {
        return Ok(vm);
    }
    let missed = Box::pin(keep_choices(&state, name, agents)).await;
    let mut vm = current_vm();
    if !missed.is_empty() {
        let said = vm.sentence.into_iter().chain(missed);
        vm.sentence = Some(said.collect::<Vec<_>>().join(" "));
    }
    Ok(vm)
}

/// Sign in again (after "Sign in again", or from the signed-out state).
#[tauri::command]
pub async fn account_sign_in(state: State<'_, AppState>) -> Result<AccountVm, IpcError> {
    if descriptor().is_none() {
        return Err(refusal("No account is set up on this device."));
    }
    // sign_in_and_sync supersedes earlier interactive work atomically,
    // before waiting for the account gate. Matrix flows, background sync
    // and model downloads are not stopped by that interactive boundary.
    update(|inner| inner.grant_dead = true);
    Ok(Box::pin(sign_in_and_sync(
        Arc::clone(&state.platform),
        Arc::clone(&state.account_flows),
    ))
    .await)
}

/// Close the sign-in sheet and end the flow waiting on it — or the sign-in
/// still queued behind a sync, which then never starts.
#[tauri::command]
pub fn account_cancel_sign_in() -> Result<(), IpcError> {
    interrupt_all();
    Ok(())
}

/// Fetch and publish, at most every 15 minutes unless `force` ("Sync now").
///
/// `Box::pin`, here and at every other await of `sync`, `sign_in_and_sync`
/// and `send_log_now`: their state machines are ~235 KB, and Tauri builds a
/// command's future on the calling thread's stack before it moves to the
/// heap. On iOS that thread is the main thread, whose stack it overflowed —
/// keeper on kalypso died with SIGSEGV in the stack guard on the first tap
/// after every launch, because a tap focuses the window and the focus calls
/// this (2026-10-18). Boxed, the command's own future is a pointer.
#[tauri::command]
pub async fn account_sync(state: State<'_, AppState>, force: bool) -> Result<AccountVm, IpcError> {
    Ok(Box::pin(sync(
        Arc::clone(&state.platform),
        Arc::clone(&state.account_flows),
        force,
    ))
    .await)
}

/// Settings › This device's name (R-HQ-94): the effective name, where it
/// comes from, and what the system calls this device.
#[tauri::command]
pub fn device_name_get(state: State<'_, AppState>) -> Result<DeviceNameVm, IpcError> {
    let data_dir = state.platform.data_dir().map_err(to_ipc_error)?;
    Ok(device_name_vm(&data_dir))
}

/// Name this device. Refused with Rust's sentence — and nothing changed —
/// when the agents server's host rule refuses it, another of the person's
/// devices has it there, this device runs one of their agents (R607-01), the
/// agents server's directory is not read yet, or the account's repository
/// will not take the device's record under it. Then the record in the
/// account follows the name ([`rename_account_device`], R607-02), the name
/// is stored, and the agents server is told
/// ([`keeper_hq_client::Hq::device_renamed`]); its sign-in line says what
/// that took.
#[tauri::command]
pub async fn device_name_set(
    state: State<'_, AppState>,
    name: String,
) -> Result<DeviceNameVm, IpcError> {
    let data_dir = state.platform.data_dir().map_err(to_ipc_error)?;
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    if crate::hq_ipc::in_daemon_mode() {
        return rename_in_daemon_mode(state, &data_dir, Some(name)).await;
    }
    let hq = crate::hq_ipc::service();
    let directory = rename_directory(hq.as_ref());
    let after = device_name::plan_set(&data_dir, &name, &system_host(), &directory)
        .map_err(device_name_error)?;
    rename_to(state, &data_dir, hq, after).await
}

/// Go back to the system's name for this device, held and followed as a
/// new name is.
#[tauri::command]
pub async fn device_name_reset(state: State<'_, AppState>) -> Result<DeviceNameVm, IpcError> {
    let data_dir = state.platform.data_dir().map_err(to_ipc_error)?;
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    if crate::hq_ipc::in_daemon_mode() {
        return rename_in_daemon_mode(state, &data_dir, None).await;
    }
    let hq = crate::hq_ipc::service();
    let directory = rename_directory(hq.as_ref());
    let after = device_name::plan_reset(&data_dir, &system_host(), &directory)
        .map_err(device_name_error)?;
    rename_to(state, &data_dir, hq, after).await
}

/// A rename in keeper's window attached to `keeperd` (story E05 S2): the
/// agents server's directory as keeperd's replicas hold it plans the name
/// (Rust's sentence refuses it, nothing changed); the account's record
/// follows as embedded; then keeperd keeps the name in `wire/state.db` and
/// tells its agents server (`device_renamed`), and a relay that fails fails
/// the rename; only then is the window's own `keeper.db` written.
#[cfg(any(target_os = "macos", target_os = "linux"))]
async fn rename_in_daemon_mode(
    state: State<'_, AppState>,
    data_dir: &Path,
    name: Option<String>,
) -> Result<DeviceNameVm, IpcError> {
    let directory: keeper_daemon::window::DeviceDirectory =
        crate::relay::call_as("device_directory", serde_json::json!({})).await?;
    let directory: device_name::DirectoryRead = directory.into();
    let after = match name {
        Some(name) => device_name::plan_set(data_dir, &name, &system_host(), &directory),
        None => device_name::plan_reset(data_dir, &system_host(), &directory),
    }
    .map_err(device_name_error)?;
    rename_account_device(state, &after).await?;
    // keeperd first (the re-check of story E05 S2), as for the other agents
    // keys: its `wire/state.db` is the copy that counts in daemon mode, so a
    // relay that fails fails the rename and the window's copy is not
    // written; then the window's own `keeper.db`.
    let name = match after.source {
        device_name::DeviceNameSource::You => Some(after.name.clone()),
        device_name::DeviceNameSource::System => None,
    };
    crate::relay::call("device_renamed", serde_json::json!({"name": name})).await?;
    device_name::store(data_dir, &after).map_err(to_ipc_error)?;
    Ok(after)
}

/// The agents server's directory as this device holds it; unread — a
/// rename refused, saying so — while the service has not started.
fn rename_directory(hq: Option<&Arc<keeper_hq_client::Hq>>) -> device_name::DirectoryRead {
    hq.map_or_else(
        || Err(device_name::Unread::default()),
        |hq| hq.device_directory(),
    )
}

fn device_name_error(error: device_name::DeviceNameError) -> IpcError {
    match error {
        device_name::DeviceNameError::Refused(why) => refusal(why.to_string()),
        device_name::DeviceNameError::Core(error) => to_ipc_error(error),
    }
}

/// A planned name: the account's record first, since its repository may
/// refuse; then the name, which the name in this device's commits follows;
/// then the agents server, which reads the stored name — so a quit before
/// it hears is picked up at the next start (amendment 2 (7)).
async fn rename_to(
    state: State<'_, AppState>,
    data_dir: &Path,
    hq: Option<Arc<keeper_hq_client::Hq>>,
    after: DeviceNameVm,
) -> Result<DeviceNameVm, IpcError> {
    rename_account_device(state, &after).await?;
    device_name::store(data_dir, &after).map_err(to_ipc_error)?;
    if let Some(hq) = hq {
        if let Err(error) = hq.device_renamed().await {
            tracing::warn!(%error, "the agents server could not be told this device's new name");
        }
    }
    Ok(after)
}

/// R607-02: this device's record in the account's repository follows its
/// name, through the account's own rename ([`rename_device`]): its record
/// and every file of its own move in one commit, or — not registered yet —
/// its first registration takes the name. Nothing without an account.
async fn rename_account_device(
    state: State<'_, AppState>,
    after: &DeviceNameVm,
) -> Result<(), IpcError> {
    if descriptor().is_none() {
        return Ok(());
    }
    let registered = lock(&RUNTIME.inner).this_device.clone();
    let Some(to) = device_name::account_device_after(after, registered.as_deref(), || {
        system_device_name(&after.system)
    }) else {
        return Ok(());
    };
    let renamed = rename_device(state, to).await;
    // The gate is free again: a change noted during the rename goes now.
    resync_if_dirty();
    renamed.map(|_| ())
}

/// Rename this device locally for the account. A device not yet registered
/// only changes the name its first registration will use. A registered one
/// renames its own files in the settings clone on disk (no commit, no push:
/// the repository leg ended with 121.4), so its device settings and its
/// one-time move keep finding them under the new name. Reached only through
/// This device's name ([`rename_account_device`], R-HQ-94 amendment 2 (9): one
/// editable name).
async fn rename_device(state: State<'_, AppState>, name: String) -> Result<AccountVm, IpcError> {
    let data_dir = state.platform.data_dir().map_err(to_ipc_error)?;
    let to = layout::device_slug(&name);
    let _gate = RUNTIME.gate.lock().await;
    let (d, identity, from) = {
        let inner = lock(&RUNTIME.inner);
        (
            inner.descriptor.clone(),
            inner.identity.clone(),
            inner.this_device.clone(),
        )
    };
    let Some(d) = d else {
        return Err(refusal("No account is set up on this device."));
    };
    let clone = clone_dir(&data_dir, &d.id);
    let Some(from) = from else {
        return Ok(update(|inner| {
            inner.wanted_device = Some(to.clone());
            if let Some(identity) = identity.as_ref() {
                apply_clone(inner, &clone, &d, identity, &to);
            }
        }));
    };
    if from == to {
        return Ok(current_vm());
    }
    if let (Some(identity), true) = (&identity, clone.join(".git").exists()) {
        rename_in_clone(&clone, &d, identity, &from, &to)?;
    }
    registry::set_account_device_slug(&data_dir, &d.id, &to).map_err(to_ipc_error)?;
    Ok(update(|inner| {
        inner.this_device = Some(to.clone());
        if let Some(identity) = identity.as_ref() {
            apply_clone(inner, &clone, &d, identity, &to);
        }
    }))
}

/// Move this device's own files in the settings clone from `from` to `to`,
/// as the rename's commit used to: only inside the person's own directory,
/// and only when that directory is theirs.
fn rename_in_clone(
    clone: &Path,
    d: &AccountDescriptor,
    identity: &Identity,
    from: &str,
    to: &str,
) -> Result<(), IpcError> {
    let files = WorktreeFiles(clone);
    let mine = matches!(
        layout::resolve(
            &files,
            &identity.login,
            &identity.sub,
            &identity.iss,
            &d.config.identity_field,
        ),
        Resolution::Mine { .. }
    );
    if !mine {
        return Err(refusal(format!(
            "This device was not renamed: {}/ in the settings repository is not yours.",
            identity.login
        )));
    }
    let ops = layout::plan_rename(&files, &identity.login, from, to).map_err(account_ipc_error)?;
    for op in ops {
        if !(layout::is_own_path(&identity.login, &op.from)
            && layout::is_own_path(&identity.login, &op.to))
        {
            continue;
        }
        let (source, target) = (clone.join(&op.from), clone.join(&op.to));
        if let Some(parent) = target.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|error| refusal(format!("This device could not be renamed: {error}")))?;
        }
        std::fs::rename(&source, &target)
            .map_err(|error| refusal(format!("This device could not be renamed: {error}")))?;
    }
    Ok(())
}

/// Send this device's log to the person's log drive now — Settings › About ›
/// *Send log now* — whether or not the daily upload is on: pressing the button
/// is the person asking for it.
///
/// Every ending is a sentence in the answer; none of them changes the
/// account's status.
#[tauri::command]
pub async fn account_send_log(
    state: State<'_, AppState>,
) -> Result<log_upload::LogUploadVm, IpcError> {
    let sent = send_log(state).await;
    // The gate is free again: a change noted during the upload goes now.
    resync_if_dirty();
    sent
}

async fn send_log(state: State<'_, AppState>) -> Result<log_upload::LogUploadVm, IpcError> {
    let data_dir = state.platform.data_dir().map_err(to_ipc_error)?;
    // Captured before the wait: a sign-out or forget that comes while this
    // queues behind a sync, or while it runs, stops it (R410).
    let queued_at = epoch();
    let _gate = RUNTIME.gate.lock().await;
    let ran = cancellable(queued_at, Box::pin(send_log_now(&data_dir))).await;
    Ok(match ran {
        Run::Finished(answer) => answer,
        Run::Cancelled | Run::NotStarted => log_upload::LogUploadVm::failed(None),
    })
}

/// [`send_log`]'s work, inside the attempt boundary and holding the gate.
async fn send_log_now(data_dir: &Path) -> log_upload::LogUploadVm {
    use log_upload::{LogUploadOutcomeVm, LogUploadVm};
    // Read after the wait: a sign-out may have run while a sync held the gate.
    let (d, identity, device) = {
        let inner = lock(&RUNTIME.inner);
        (
            inner.descriptor.clone(),
            inner.identity.clone(),
            inner.this_device.clone(),
        )
    };
    let (Some(d), Some(_identity), Some(device)) = (d, identity, device) else {
        return LogUploadVm::signed_out();
    };
    // A moved device's log goes to the person's log drive, or says why it
    // waits (story 121.2). The repository leg ended in 121.4 (R1).
    if crate::account_move::has_moved(data_dir, &d.id) {
        let (data_dir, id, device) = (data_dir.to_path_buf(), d.id.clone(), device.clone());
        let sent = on_blocking_pool(move || match log_bundle(&device) {
            Ok(bundle) if bundle.is_empty() => LogUploadVm::no_log(),
            Ok(bundle) => crate::account_move::send_log(&data_dir, &id, &bundle),
            Err(sentence) => LogUploadVm::failed(Some(&AccountProblem::Failed(sentence))),
        })
        .await;
        return match sent {
            Ok(answer) => {
                if matches!(
                    answer.outcome,
                    LogUploadOutcomeVm::Sent | LogUploadOutcomeVm::Unchanged
                ) {
                    record_log_checked(&d.id, MOVED_LOG);
                }
                answer
            }
            Err(sentence) => LogUploadVm::failed(Some(&AccountProblem::Failed(sentence))),
        };
    }
    LogUploadVm {
        outcome: LogUploadOutcomeVm::Failed,
        sentence: "This device sends its log once its settings have moved to your domain."
            .to_owned(),
    }
}

/// The setup link as this device gives it away: with the agents server it
/// uses, where the new device's settings lie, that address among them.
fn shared_link(
    data_dir: &Path,
    d: &AccountDescriptor,
    source: Option<&url::Url>,
) -> Result<String, CoreError> {
    let agents = registry::get_agents_server_url(data_dir)?
        .and_then(|url| keeper_ports::server::ServerUrl::parse(&url).ok().flatten());
    Ok(descriptor::setup_link(d, source, agents.as_ref()))
}

/// The setup link for another device or another person, and its QR code with
/// the keeper mark in the middle.
#[tauri::command]
pub fn account_share(state: State<'_, AppState>) -> Result<AccountShareVm, IpcError> {
    let (d, source) = egress_inputs();
    let Some(d) = d else {
        return Err(refusal("No account is set up on this device."));
    };
    let data_dir = state.platform.data_dir().map_err(to_ipc_error)?;
    let link = shared_link(&data_dir, &d, source.as_ref()).map_err(to_ipc_error)?;
    let qr_svg = keeper_oidc::setup_qr::setup_qr_svg(&link);
    Ok(AccountShareVm { link, qr_svg })
}

/// Show the provider's end-session page in the auth session the sign-in
/// used (`start_web_auth`: the sheet on Apple platforms, never a URL in an
/// opener's argv there). It ends on the provider's own page and sends nothing
/// back; what is awaited, under the request's `state`, is the sheet closing.
fn present_end_session(
    platform: &dyn Platform,
    flows: Arc<OAuthFlowRegistry>,
    end: oidc::EndSession,
) {
    let returned = flows.register(end.state.clone());
    if let Err(error) = platform.start_web_auth(&end.url, &end.callback_scheme) {
        flows.remove(&end.state);
        tracing::warn!(%error, "account: could not open the provider's sign-out page");
        return;
    }
    tauri::async_runtime::spawn(async move {
        let _ = tokio::time::timeout(Duration::from_secs(300), returned).await;
        flows.remove(&end.state);
        tracing::debug!("account: the provider's sign-out page closed");
    });
}

/// Remove what this device keeps for account `account_id`: the drives' and
/// model providers' "use my account" rows bound to it, its per-account
/// registry state and its clone. The server's repository is untouched.
fn forget_local_state(data_dir: &Path, account_id: &str) -> Result<(), IpcError> {
    registry::clear_credential_sources(data_dir, account_id).map_err(to_ipc_error)?;
    registry::forget_account_state(data_dir, account_id).map_err(to_ipc_error)?;
    crate::account_move::forget(data_dir, account_id);
    let local = account_dir(data_dir, account_id);
    match std::fs::remove_dir_all(&local) {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(refusal(format!(
            "keeper could not remove {}: {error}",
            local.display()
        ))),
    }
}

/// Sign out: revoke and delete the session, stop applying the account's
/// layers, and show the provider's end-session page. The clone stays on
/// disk as the last synced settings; the repository is not touched.
#[tauri::command]
pub async fn account_sign_out(state: State<'_, AppState>) -> Result<AccountVm, IpcError> {
    let _gate = stop_running().await;
    let Some(d) = descriptor() else {
        return Ok(current_vm());
    };
    let data_dir = state.platform.data_dir().map_err(to_ipc_error)?;
    // Clear Story S2 preview consent, binding, and subject-derived fingerprint
    // on sign-out so a different person signing in afterward never inherits
    // the previous person's consent or binding.
    clear_preview_state_for_account_change(&data_dir, Leaving::SignedOut).await?;
    RUNTIME.account_gen.fetch_add(1, Ordering::SeqCst);
    bump_preview_consent_generation();
    let http = http().map_err(|sentence| account_ipc_error(AccountError::Internal(sentence)))?;
    let end_session = oidc::sign_out(state.platform.as_ref(), http, &d).await;
    crate::account_move::clear_seeded(&data_dir, &d.id);
    layers::install_account_layers(None);
    keeper_hq_client::drive_settings::clear(&data_dir);
    let vm = update(|inner| {
        inner.identity = None;
        inner.grant_dead = false;
        inner.devices.clear();
        inner.repo_faults.clear();
        clear_offers(inner);
        inner.problem = None;
        inner.phase = AccountPhase::Idle;
    });
    RUNTIME.account_gen.fetch_add(1, Ordering::SeqCst);
    bump_preview_consent_generation();
    crate::hq_ipc::account_changed();
    match end_session {
        Ok(Some(end)) => present_end_session(
            state.platform.as_ref(),
            Arc::clone(&state.account_flows),
            end,
        ),
        Ok(None) => {}
        Err(error) => tracing::warn!(%error, "account: sign-out finished with an error"),
    }
    Ok(vm)
}

/// Forget the account on this device: sign out, delete `account.toml`, the
/// local clone, the credential choices bound to it and its per-account
/// state, and clear the layers. The server's repository is untouched.
#[tauri::command]
pub async fn account_forget(state: State<'_, AppState>) -> Result<AccountVm, IpcError> {
    let data_dir = state.platform.data_dir().map_err(to_ipc_error)?;
    let _gate = stop_running().await;
    // Clear Story S2 preview consent, binding, and subject-derived fingerprint
    // BEFORE signing out the OIDC session so a failed cleanup never deletes
    // the session while consent survives (P1 #4).
    clear_preview_state_for_account_change(&data_dir, Leaving::Forgotten).await?;
    RUNTIME.account_gen.fetch_add(1, Ordering::SeqCst);
    bump_preview_consent_generation();
    if let Some(d) = descriptor() {
        if let Ok(http) = http() {
            if let Err(error) = oidc::sign_out(state.platform.as_ref(), http, &d).await {
                tracing::warn!(%error, "account: sign-out while forgetting finished with an error");
            }
        }
        forget_local_state(&data_dir, &d.id)?;
        // The repository connections this account's descriptor named go
        // with it; the built-in GitHub one stays until Disconnect.
        forges::tokens::forget_descriptor_sessions(state.platform.as_ref(), &d);
    }
    let path = descriptor_path(&data_dir);
    match std::fs::remove_file(&path) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => {
            return Err(refusal(format!(
                "keeper could not remove {}: {error}",
                path.display()
            )))
        }
    }
    layers::install_account_layers(None);
    layers::set_account_faults(Vec::new());
    keeper_hq_client::drive_settings::clear(&data_dir);
    let vm = update(|inner| *inner = Inner::default());
    RUNTIME.account_gen.fetch_add(1, Ordering::SeqCst);
    bump_preview_consent_generation();
    crate::hq_ipc::account_changed();
    // No turn models without an account (D-36): the loaded ones go now, and
    // a load still under way is dropped instead of published.
    crate::voice_turn_models::unload();
    if let Err(error) = tauri::async_runtime::spawn_blocking(crate::voice_ipc::announce_wake).await
    {
        tracing::warn!(%error, "account: the turn models' line was not announced");
    }
    Ok(vm)
}

/// The configured account's id, the only one a credential choice can bind
/// to or be answered for.
pub(crate) fn account_id() -> Option<String> {
    lock(&RUNTIME.inner)
        .descriptor
        .as_ref()
        .map(|d| d.id.clone())
}

#[tauri::command]
pub fn provider_credential_source_get(
    state: State<'_, AppState>,
    provider_id: String,
) -> Result<String, IpcError> {
    let data_dir = state.platform.data_dir().map_err(to_ipc_error)?;
    registry::get_bots_provider_credential_source(&data_dir, &provider_id, account_id().as_deref())
        .map(credential_source_value)
        .map_err(to_ipc_error)
}

#[tauri::command]
pub fn provider_credential_source_set(
    state: State<'_, AppState>,
    provider_id: String,
    source: String,
) -> Result<(), IpcError> {
    let data_dir = state.platform.data_dir().map_err(to_ipc_error)?;
    let (source, bound_to) = parse_source(&source, account_id(), None)?;
    registry::set_bots_provider_credential_source(
        &data_dir,
        &provider_id,
        source.as_deref(),
        bound_to.as_deref(),
    )
    .map_err(to_ipc_error)?;
    note_local_change();
    Ok(())
}

/// Add a model provider the person uses on another device, set to use the
/// account (AD-323). Only for an offer whose credential is the
/// account, while the account is usable: any other needs a key, which only
/// the person can give, so the frontend opens the filled-in form instead.
#[tauri::command]
pub fn account_offer_add_provider(state: State<'_, AppState>, key: String) -> Result<(), IpcError> {
    let data_dir = state.platform.data_dir().map_err(to_ipc_error)?;
    let (record, account_id) = {
        let inner = lock(&RUNTIME.inner);
        let offered = inner.offers.providers.iter().any(|offer| offer.key == key);
        let record = inner
            .offered_providers
            .iter()
            .find(|record| ProviderRef::new(&record.kind, &record.base_url).reference() == key)
            .filter(|_| offered)
            .cloned();
        let vm = state::vm(&facts(&inner));
        let usable = vm.identity.is_some()
            && matches!(vm.state, AccountStateVm::Ready | AccountStateVm::Syncing);
        let account_id = inner
            .descriptor
            .as_ref()
            .filter(|_| usable)
            .map(|d| d.id.clone());
        (record, account_id)
    };
    let Some(record) = record else {
        return Err(refusal(
            "This provider is no longer offered by your account. Sync, then try again.",
        ));
    };
    if record.credential != "account" {
        return Err(refusal(
            "This provider uses its own key. Add it with the form and paste the key.",
        ));
    }
    let Some(account_id) = account_id else {
        return Err(refusal(
            "Your account is not ready on this device. Sign in to it, then add the provider.",
        ));
    };
    let Some(kind) = ProviderKind::from_registry_str(&record.kind) else {
        return Err(refusal(format!(
            "This version of keeper cannot talk to a {} provider.",
            record.kind
        )));
    };
    let base_url = providers::parse_base_url(&record.base_url)
        .map_err(|error| refusal(format!("{}: {error}", record.base_url)))?
        .normalized;
    let provider = Provider {
        id: keeper_agent::sessions::new_id(),
        kind,
        name: record.name.clone(),
        base_url,
        created_ms: now_ms(),
    };
    // All or nothing: a provider without its account credential is not what
    // the person asked for.
    account_restore::add_provider(
        &data_dir,
        &provider,
        Some(&account_id),
        record.read_timeout_ms,
    )
    .map_err(to_ipc_error)?;
    update(|inner| {
        inner.offers.providers.retain(|offer| offer.key != key);
    });
    note_local_change();
    Ok(())
}

const PREVIEW_OPT_IN_KEY: &str = "account.settings_preview_opt_in";
const PREVIEW_MACHINE_KEY: &str = "account.settings_preview_machine";
const PREVIEW_BOUND_DEVICE_KEY: &str = "account.settings_bound_device_id";
const PREVIEW_SUBJECT_KEY: &str = "account.settings_preview_subject";

/// Process-local monotonic consent generation combined with `keeper-daemon`'s
/// `wire/state.db` generation on desktop so every opt-in, opt-out, forget, or
/// account transition invalidates any racing replica open/pull round (P0 #2).
static LOCAL_PREVIEW_CONSENT_GEN: AtomicU64 = AtomicU64::new(1);

pub(crate) fn preview_consent_generation() -> u64 {
    let local = LOCAL_PREVIEW_CONSENT_GEN.load(Ordering::SeqCst);
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    {
        local.wrapping_add(keeper_daemon::state::preview_consent_generation())
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        local
    }
}

pub(crate) fn bump_preview_consent_generation() -> u64 {
    LOCAL_PREVIEW_CONSENT_GEN
        .fetch_add(1, Ordering::SeqCst)
        .wrapping_add(1)
}

/// Non-secret 64-hex SHA-256 hash identifying an OIDC principal `(iss, sub)`.
/// Byte-for-byte identical to `keeper_daemon::state::preview_subject_hash`.
#[must_use]
pub(crate) fn preview_subject_hash(iss: &str, sub: &str) -> String {
    keeper_core::org_account::session::preview_subject_hash(iss, sub)
}

/// Current monotonic account-lifecycle generation counter (bumped on every
/// sign-in, sign-out, forget, and account replacement).
pub(crate) fn account_generation() -> u64 {
    RUNTIME.account_gen.load(Ordering::SeqCst)
}

/// Resolves the required `account.settings_preview_subject` value for
/// `(principal, ownership)`, or `None` when the combination is disqualified
/// (Round 9, P0 #1):
/// - `SignedIn(cur)` requires `VerifiedOidc { subject_hash == cur }` (or `None`
///   when no `Hq` service exists in unit tests).
/// - `NoAccountConfigured` requires `Manual { server, actor_id }` (bound to
///   `preview_manual_subject_hash(server, actor_id)`) or `Unpaired` (`None`).
///   Legacy `UnverifiedOidc` and `VerifiedOidc` pairings are NEVER accepted
///   under `NoAccountConfigured`.
/// - `SignedOut` never matches.
pub(crate) fn expected_subject_for_pairing(
    principal: &crate::account_move::PreviewPrincipal,
    ownership: Option<&keeper_hq_client::PairingOwnership>,
) -> Option<Option<String>> {
    match (principal, ownership) {
        (
            crate::account_move::PreviewPrincipal::SignedIn(cur),
            Some(keeper_hq_client::PairingOwnership::VerifiedOidc { subject_hash }),
        ) if subject_hash == cur => Some(Some(cur.clone())),
        (crate::account_move::PreviewPrincipal::SignedIn(cur), None) => Some(Some(cur.clone())),
        (
            crate::account_move::PreviewPrincipal::NoAccountConfigured,
            Some(keeper_hq_client::PairingOwnership::Manual { server, actor_id }),
        ) => Some(Some(
            keeper_core::org_account::session::preview_manual_subject_hash(server, actor_id),
        )),
        (
            crate::account_move::PreviewPrincipal::NoAccountConfigured,
            None | Some(keeper_hq_client::PairingOwnership::Unpaired),
        ) => Some(None),
        _ => None,
    }
}

/// Returns `Ok(true)` ONLY when explicit opt-in (`"1"`) is stored AND its
/// consenting subject hash matches [`expected_subject_for_pairing`] for
/// `(principal, hq.map(Hq::pairing_ownership))` (Round 9, P0 #1).
pub(crate) fn embedded_effective_opt_in(
    data_dir: &Path,
    principal: &crate::account_move::PreviewPrincipal,
    hq: Option<&keeper_hq_client::Hq>,
) -> Result<bool, String> {
    let ownership = hq.map(keeper_hq_client::Hq::pairing_ownership);
    let Some(expected) = expected_subject_for_pairing(principal, ownership.as_ref()) else {
        return Ok(false);
    };
    Ok(
        crate::account_move::preview_opt_in_decision_for_expected(data_dir, expected.as_deref())?
            .as_deref()
            == Some("1"),
    )
}

/// [`embedded_effective_opt_in`] of whoever is signed in here now. Who that is, is asked of
/// the secret store: not where nobody agreed to the preview.
fn embedded_opted_in(platform: &dyn Platform, data_dir: &Path, hq: &keeper_hq_client::Hq) -> bool {
    matches!(crate::account_move::preview_opt_in_decision(data_dir), Ok(Some(said)) if said == "1")
        && current_preview_principal_readonly(platform, data_dir)
            .ok()
            .is_some_and(|principal| {
                embedded_effective_opt_in(data_dir, &principal, Some(hq)).unwrap_or(false)
            })
}

/// Whether the server says this device's pairing is another person's than the one signed in
/// here: nothing of theirs is read for whoever is.
pub(crate) fn paired_for_another(hq: &keeper_hq_client::Hq) -> bool {
    let keeper_hq_client::PairingOwnership::VerifiedOidc { subject_hash } = hq.pairing_ownership()
    else {
        return false;
    };
    lock(&RUNTIME.inner)
        .identity
        .as_ref()
        .is_some_and(|who| preview_subject_hash(&who.iss, &who.sub) != subject_hash)
}

/// Whether the account's settings are kept in step here by [`sync`], as they were before
/// there was a preview: this process holds the replicas itself, and an account is set up (or
/// its file does not read just now). `settings_owner` is the sync's then. Neither what the
/// person said of the preview nor the list of drives releases it, and it stays over a
/// sign-out until they are back. It goes with the account, and when the server says that
/// whoever signs in next is not who this device is paired for.
pub(crate) fn settings_sync_here(hq: &keeper_hq_client::Hq) -> bool {
    let account = {
        let inner = lock(&RUNTIME.inner);
        inner.descriptor.is_some() || !inner.faults.is_empty()
    };
    account && !crate::hq_ipc::in_daemon_mode() && !paired_for_another(hq)
}

/// Strictly read-only, fail-closed OIDC principal lookup from an explicit
/// `account.toml` path (bounded, symlink-refusing via
/// `descriptor::load_readonly_nofollow`) and the strictly non-mutating
/// Keychain reader (`session::load_session_readonly` ->
/// `Platform::keychain_get_readonly`, never triggering Linux Secret Service
/// migration and never trusting `RUNTIME.inner`, Round 8 P1 #5 & Round 9 P1 #4).
pub(crate) fn current_preview_principal_at(
    platform: &dyn Platform,
    account_toml: &Path,
) -> Result<crate::account_move::PreviewPrincipal, ()> {
    let d = match descriptor::load_readonly_nofollow(account_toml) {
        Ok(Some(d)) => d,
        Ok(None) => return Ok(crate::account_move::PreviewPrincipal::NoAccountConfigured),
        Err(_) => return Err(()),
    };
    let Some(stored) = session::load_session_readonly(platform, &d.id).map_err(|_| ())? else {
        return Ok(crate::account_move::PreviewPrincipal::SignedOut);
    };
    if !stored.matches_binding(&session::Binding::session(&d)) || stored.check_roles(&d).is_err() {
        return Ok(crate::account_move::PreviewPrincipal::SignedOut);
    }
    Ok(crate::account_move::PreviewPrincipal::SignedIn(
        preview_subject_hash(&stored.iss, &stored.sub),
    ))
}

/// Strictly read-only, fail-closed OIDC principal lookup for this installation's
/// `account.toml` (`descriptor_path(data_dir)`).
pub(crate) fn current_preview_principal_readonly(
    platform: &dyn Platform,
    data_dir: &Path,
) -> Result<crate::account_move::PreviewPrincipal, ()> {
    current_preview_principal_at(platform, &descriptor_path(data_dir))
}

/// Deletes a newly persisted OIDC session when switching accounts fails to
/// clear the previous person's Story S2 preview state, so restarting never
/// restores the new person alongside the previous person's consent (P1 #4).
pub(crate) async fn rollback_new_session_on_failed_switch(
    platform: &dyn Platform,
    account_id: &str,
) {
    let held = session::hold(platform, &session::session_key(account_id)).await;
    if let Err(del_err) = held.delete(platform) {
        tracing::warn!(
            %del_err,
            account = %account_id,
            "account: could not roll back newly stored session after preview cleanup failed"
        );
    }
}

/// Serializes embedded/mobile Story S2 opt-in, opt-out, and background
/// follower binding so they never interleave or race each other.
static EMBEDDED_OPT_IN_GATE: LazyLock<tokio::sync::Mutex<()>> =
    LazyLock::new(|| tokio::sync::Mutex::new(()));

/// Synchronous mutex serializing the preview's and the drives' decisions to hold or let go
/// of `settings_owner` against embedded opt-out (`persist "0"` + `unsubscribe`),
/// eliminating B3 races. The account's own sync does without: where it works
/// ([`settings_sync_here`]) only forgetting the account lets the unit go.
static EMBEDDED_SUBSCRIBE_LOCK: Mutex<()> = Mutex::new(());

pub(crate) fn with_embedded_subscribe_lock<T>(f: impl FnOnce() -> T) -> T {
    let _guard = lock(&EMBEDDED_SUBSCRIBE_LOCK);
    f()
}

/// Persists the embedded/mobile Story S2 preview opt-in/opt-out decision.
///
/// On desktop (`macos`/`linux`), writes `wire/state.db` FIRST (authoritative
/// cross-mode store shared with `keeperd`) and mirrors to `keeper.db` so
/// switching between embedded and daemon modes preserves both opt-in (`"1"`)
/// and explicit opt-out (`"0"`), along with the consenting principal hash.
fn persist_embedded_preview_opt_in(
    data_dir: &Path,
    enabled: bool,
    machine: Option<&str>,
    subject: Option<&str>,
) -> Result<(), IpcError> {
    let flag = if enabled { "1" } else { "0" };
    let next_subject = subject.map(str::trim).filter(|s| !s.is_empty());
    let prev_subject = crate::account_move::preview_subject_decision(data_dir)
        .ok()
        .flatten();
    let principal_changed = prev_subject.as_deref() != next_subject;
    let mut changes: Vec<(&str, Option<&str>)> = Vec::with_capacity(4);
    changes.push((PREVIEW_OPT_IN_KEY, Some(flag)));
    if enabled {
        if principal_changed {
            // Never inherit a previous principal's cached binding or machine
            // fingerprint across principal transitions (Round 8, P0 #2).
            changes.push((PREVIEW_BOUND_DEVICE_KEY, None));
            if machine.is_none() {
                changes.push((PREVIEW_MACHINE_KEY, None));
            }
        }
        if let Some(fp) = machine {
            changes.push((PREVIEW_MACHINE_KEY, Some(fp)));
        }
        changes.push((PREVIEW_SUBJECT_KEY, next_subject));
    } else {
        // Delete machine fingerprint, consenting subject, AND cached bound
        // device ID on opt-out so a disqualified binding can never survive or
        // be returned in `OptInAnswer` (Round 8, P0 #2).
        changes.push((PREVIEW_MACHINE_KEY, None));
        changes.push((PREVIEW_SUBJECT_KEY, None));
        changes.push((PREVIEW_BOUND_DEVICE_KEY, None));
    }
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    {
        // `wire/state.db` is the authoritative cross-mode decision store on
        // desktop (committed atomically in one transaction). Mirror to
        // `keeper.db` atomically in a single transaction best-effort so a
        // secondary mirror error never leaves `wire/state.db` committed while
        // telling the caller opt-in failed.
        crate::wire::persist_preview_opt_in(data_dir, enabled, machine, subject)
            .map_err(refusal)?;
        if let Err(error) = registry::apply_settings_atomic(data_dir, &changes) {
            tracing::warn!(
                %error,
                "settings preview: could not mirror opt-in decision into keeper.db"
            );
        }
        bump_preview_consent_generation();
        Ok(())
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        // Mobile: commit opt-in flag, machine fingerprint, and consenting
        // principal hash in ONE atomic SQLite transaction so a crash or error
        // can never commit `"1"` without its subject (P0 #3).
        registry::apply_settings_atomic(data_dir, &changes).map_err(to_ipc_error)?;
        bump_preview_consent_generation();
        Ok(())
    }
}

#[cfg(test)]
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(crate) fn persist_embedded_preview_opt_in_for_test(
    data_dir: &Path,
    enabled: bool,
    machine: Option<&str>,
    subject: Option<&str>,
) -> Result<(), IpcError> {
    persist_embedded_preview_opt_in(data_dir, enabled, machine, subject)
}

#[cfg(test)]
pub(crate) async fn lock_runtime_gate_for_test() -> tokio::sync::MutexGuard<'static, ()> {
    RUNTIME.gate.lock().await
}

#[cfg(test)]
pub(crate) fn bump_account_generation_for_test() -> u64 {
    RUNTIME.account_gen.fetch_add(1, Ordering::SeqCst) + 1
}

/// Clears `keeperd`'s authoritative Story S2 preview state (`"unset"`
/// tombstone + delete `machine` and `bound_device_id`) and releases
/// `settings_owner` in daemon mode, propagating any RPC/store failure.
async fn forget_daemon_preview_state(leaving: Leaving) -> Result<(), IpcError> {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    if crate::hq_ipc::in_daemon_mode() {
        let _ = crate::relay::call_as::<serde_json::Value>(
            "account_settings_preview_forget",
            serde_json::json!({ "signed_out": leaving == Leaving::SignedOut }),
        )
        .await?;
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    let _ = leaving;
    Ok(())
}

/// How a person leaves this device.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Leaving {
    /// They sign out, set up their account anew, or somebody else signs in: the drives this
    /// device transcribes for them are theirs alone, and wait for them on its list.
    SignedOut,
    /// Their account goes from this device: nothing of theirs stays.
    Forgotten,
    /// The pairing may go, or another take its place, or that may fail and leave all as it
    /// was. What the replicas may keep is for their own rule to say; the drives wait on the
    /// list, as above.
    Pairing,
}

/// In daemon mode, has `keeperd` drop the consent kept here unless it is `subject`'s, who
/// has just signed in. The window asks: the store is `keeperd`'s, and a read of it that
/// failed would pass the person's own consent off as somebody else's. No sign-in waits for
/// the answer: `keeperd` goes by a consent only for the person whose it is, so one that
/// stays is nobody's meanwhile.
#[cfg(any(target_os = "macos", target_os = "linux"))]
fn forget_daemon_consent_of_another(subject: &str) {
    let unless = serde_json::json!({ "unless": subject });
    tauri::async_runtime::spawn(async move {
        let forgotten = crate::relay::call("account_settings_preview_forget", unless).await;
        if let Err(error) = forgotten {
            tracing::warn!(message = %error.message, "keeper's background service did not say whose settings consent it keeps");
        }
    });
}

/// Clears Story S2 preview state in embedded/mobile mode while the caller
/// already holds `RUNTIME.gate` and `EMBEDDED_OPT_IN_GATE`.
async fn clear_embedded_preview_state_holding_gates(
    data_dir: &Path,
    leaving: Leaving,
) -> Result<(), IpcError> {
    let dir = data_dir.to_path_buf();
    tokio::task::spawn_blocking(move || {
        if !crate::ipc::state::may_work_now(&dir) {
            return Err(refusal(crate::ipc::state::locked_sentence()));
        }
        stop_embedded_opt_in_follower();
        with_embedded_subscribe_lock(|| {
            #[allow(unused_mut)]
            let mut release = true;
            #[cfg(any(target_os = "macos", target_os = "linux"))]
            {
                // An older keeper's records are looked at before they go, and stay while
                // they are on their way; nobody stays signed in because they could not be.
                if let Some(hq) =
                    crate::hq_ipc::service().filter(|_| leaving != Leaving::Forgotten)
                {
                    release = embedded_look(&dir, &hq).unwrap_or_else(|error| {
                        tracing::warn!(%error, "which drives were transcribed here is not known at the sign-out");
                        true
                    });
                }
                if leaving == Leaving::Forgotten {
                    crate::wire::keep_arrivals_here(
                        &dir,
                        &keeper_daemon::arrivals_here::ArrivalsHere::default(),
                    )
                    .map_err(refusal)?;
                }
                crate::wire::clear_preview_state(&dir).map_err(refusal)?;
            }
            registry::apply_settings_atomic(
                &dir,
                &[
                    (PREVIEW_OPT_IN_KEY, None),
                    (PREVIEW_BOUND_DEVICE_KEY, None),
                    (PREVIEW_MACHINE_KEY, None),
                    (PREVIEW_SUBJECT_KEY, None),
                ],
            )
            .map_err(to_ipc_error)?;
            bump_preview_consent_generation();
            if let Some(hq) = crate::hq_ipc::service() {
                let goes = match leaving {
                    Leaving::Forgotten => true,
                    Leaving::SignedOut => release && !settings_sync_here(&hq),
                    Leaving::Pairing => false,
                };
                if goes {
                    embedded_unsubscribe_settings_owner(&hq)?;
                }
            }
            Ok::<(), IpcError>(())
        })
    })
    .await
    .map_err(|error| refusal(format!("account settings preview forget failed: {error}")))?
}

/// Clears Story S2 preview state in embedded/mobile mode while the caller
/// already holds `RUNTIME.gate`: acquires `EMBEDDED_OPT_IN_GATE` (waiting for
/// any in-flight follower bind to complete!), stops the follower, tombstones
/// `wire/state.db` (`"unset"`) on desktop, deletes the `keeper.db` mirror
/// keys, and unsubscribes `settings_owner`, propagating any failure.
async fn clear_embedded_preview_state_holding_runtime_gate(
    data_dir: &Path,
    leaving: Leaving,
) -> Result<(), IpcError> {
    if !crate::ipc::state::may_work_now(data_dir) {
        return Err(refusal(crate::ipc::state::locked_sentence()));
    }
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    let _ = crate::wire::state_opened(Duration::from_secs(2)).await;
    let _guard = EMBEDDED_OPT_IN_GATE.lock().await;
    clear_embedded_preview_state_holding_gates(data_dir, leaving).await
}

/// Clears Story S2 preview state in embedded/mobile mode from callers that do
/// NOT already hold `RUNTIME.gate` (e.g. unit tests).
#[cfg(test)]
pub(crate) async fn clear_embedded_preview_state(data_dir: &Path) -> Result<(), IpcError> {
    let _sync_gate = RUNTIME.gate.lock().await;
    clear_embedded_preview_state_holding_runtime_gate(data_dir, Leaving::Forgotten).await
}

/// Clears Story S2 preview state in embedded/mobile mode AND executes `action`, which
/// pairs this device anew, while keeping `RUNTIME.gate` and `EMBEDDED_OPT_IN_GATE`
/// held, bumping `RUNTIME.account_gen` so any concurrent opt-in queued behind
/// `RUNTIME.gate` is invalidated instead of restoring consent after it
/// (P0 #4). The drives this device transcribes stay on its list: the code may not be
/// taken, and one that is may be the same person's.
pub(crate) async fn with_embedded_pairing<T, F>(data_dir: &Path, action: F) -> Result<T, IpcError>
where
    F: std::future::Future<Output = Result<T, IpcError>>,
{
    let _then = ThenResync;
    let _sync_gate = RUNTIME.gate.lock().await;
    if !crate::ipc::state::may_work_now(data_dir) {
        return Err(refusal(crate::ipc::state::locked_sentence()));
    }
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    let _ = crate::wire::state_opened(Duration::from_secs(2)).await;
    let _guard = EMBEDDED_OPT_IN_GATE.lock().await;
    clear_embedded_preview_state_holding_gates(data_dir, Leaving::Pairing).await?;
    RUNTIME.account_gen.fetch_add(1, Ordering::SeqCst);
    bump_preview_consent_generation();
    let result = action.await;
    RUNTIME.account_gen.fetch_add(1, Ordering::SeqCst);
    bump_preview_consent_generation();
    result
}

/// [`with_embedded_pairing`] of `action`, which forgets the agents server. Once it is
/// forgotten the list of drives is empty too.
pub(crate) async fn with_embedded_server_forget<T, F>(
    data_dir: &Path,
    action: F,
) -> Result<T, IpcError>
where
    F: std::future::Future<Output = Result<T, IpcError>>,
{
    with_embedded_pairing(data_dir, async {
        let forgotten = action.await?;
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        {
            let dir = data_dir.to_path_buf();
            let emptied = tokio::task::spawn_blocking(move || {
                let nothing = keeper_daemon::arrivals_here::ArrivalsHere::default();
                crate::wire::keep_arrivals_here(&dir, &nothing)
            })
            .await;
            if let Err(error) = emptied.unwrap_or_else(|error| Err(error.to_string())) {
                tracing::warn!(%error, "the drives this device transcribed stay on its list, for their own person alone");
            }
        }
        Ok(forgotten)
    })
    .await
}

/// Serializes daemon-mode `hq_server_forget` under `RUNTIME.gate` and bumps
/// `RUNTIME.account_gen` so any concurrent `account_settings_preview_opt_in`
/// queued in the window is invalidated after server forget (P0 #4).
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(crate) async fn with_daemon_server_forget<T, F>(action: F) -> Result<T, IpcError>
where
    F: std::future::Future<Output = Result<T, IpcError>>,
{
    let _then = ThenResync;
    let _sync_gate = RUNTIME.gate.lock().await;
    RUNTIME.account_gen.fetch_add(1, Ordering::SeqCst);
    bump_preview_consent_generation();
    let result = action.await;
    RUNTIME.account_gen.fetch_add(1, Ordering::SeqCst);
    bump_preview_consent_generation();
    result
}

/// Clears Story S2 preview state across whichever execution mode (`daemon` or
/// `embedded`/mobile) is active when an account signs out, is forgotten, or is
/// replaced by another person (caller holds `RUNTIME.gate`).
async fn clear_preview_state_for_account_change(
    data_dir: &Path,
    leaving: Leaving,
) -> Result<(), IpcError> {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    if crate::hq_ipc::in_daemon_mode() {
        return forget_daemon_preview_state(leaving).await;
    }
    clear_embedded_preview_state_holding_runtime_gate(data_dir, leaving).await
}

pub(crate) fn stop_embedded_opt_in_follower_for_forget() {
    stop_embedded_opt_in_follower();
}

/// Cancellation handle `(generation, quit_tx)` for the single deduplicated
/// embedded/mobile S2 opt-in follower (binds `settings_devices` only; writes
/// ZERO `settings_values`).
type EmbeddedOptInFollowerSlot = Option<(u64, tokio::sync::watch::Sender<bool>)>;

static EMBEDDED_OPT_IN_FOLLOWER: LazyLock<Mutex<EmbeddedOptInFollowerSlot>> =
    LazyLock::new(|| Mutex::new(None));
static EMBEDDED_OPT_IN_GEN: AtomicU64 = AtomicU64::new(0);

/// Reads replica-listed `keeper-files` drive references directly from open
/// `files_head` rows on `hq` without opening `Files::new` or any local DB.
fn open_replica_files_references(
    hq: &keeper_hq_client::Hq,
) -> Option<Vec<keeper_files_api::roles::FilesRef>> {
    let names: Vec<String> = hq
        .domains()
        .borrow()
        .domains
        .iter()
        .map(|entry| entry.name.clone())
        .collect();
    let mut links = Vec::with_capacity(names.len());
    for domain in &names {
        let link = hq.domain_link(domain).or_else(|| hq.domain_here(domain))?;
        links.push(link);
    }
    let pairs: Vec<(&str, &keeper_ports::Source)> = links
        .iter()
        .map(|link| (link.server.as_str(), &link.source))
        .collect();
    keeper_settings::live_preview::replica_files_references(&pairs)
}

fn embedded_unsubscribe_settings_owner(hq: &keeper_hq_client::Hq) -> Result<(), IpcError> {
    let personal = hq
        .domains()
        .borrow()
        .domains
        .iter()
        .find(|entry| entry.kind == keeper_accounts_api::DomainKind::Personal)
        .map(|entry| entry.name.clone());
    let Some(link) = personal.and_then(|d| hq.domain_link(&d).or_else(|| hq.domain_here(&d)))
    else {
        return Ok(());
    };
    link.source
        .replica
        .unsubscribe(keeper_ports::Unit::of("settings_owner", &link.source.actor))
        .map_err(|error| refusal(error.to_string()))
}

/// Who is signed in here and has this pairing, as the list of drives names them.
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(crate) fn arrivals_subject(
    principal: &crate::account_move::PreviewPrincipal,
    hq: Option<&keeper_hq_client::Hq>,
) -> Option<String> {
    use crate::account_move::PreviewPrincipal::SignedIn;
    let ownership = hq.map(keeper_hq_client::Hq::pairing_ownership);
    match (principal, &ownership) {
        // Paired by a code: the actor's, also while somebody is signed in to an account
        // the server does not take. What arrives goes by the pairing alone, as it did.
        (SignedIn(_), Some(keeper_hq_client::PairingOwnership::Manual { server, actor_id })) => {
            Some(keeper_daemon::arrivals_here::by_code(server, actor_id))
        }
        _ => expected_subject_for_pairing(principal, ownership.as_ref())?,
    }
}

/// This device's list of drives as whoever is signed in here has it; empty for anybody
/// else. Changes nothing.
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(crate) fn arrivals_list(
    data_dir: &Path,
    principal: &crate::account_move::PreviewPrincipal,
    hq: Option<&keeper_hq_client::Hq>,
) -> Result<keeper_daemon::arrivals_here::ArrivalsHere, String> {
    let subject = arrivals_subject(principal, hq);
    Ok(match crate::wire::arrivals_here(data_dir)? {
        keeper_daemon::arrivals_here::Kept::List(list) if list.is_of(subject.as_deref()) => list,
        _ => keeper_daemon::arrivals_here::ArrivalsHere::default(),
    })
}

/// The list to show in Settings and in the preview, and why none of it runs, where that is
/// so: whoever is signed in sees their own. While nobody is, and while the server has not
/// said yet whose an older keeper's pairing is, what waits is shown as waiting. `None`
/// while it is not known yet what this device did until now.
#[cfg(any(target_os = "macos", target_os = "linux"))]
#[allow(clippy::type_complexity)]
pub(crate) fn arrivals_list_to_show(
    data_dir: &Path,
    principal: &crate::account_move::PreviewPrincipal,
    hq: Option<&keeper_hq_client::Hq>,
) -> Result<
    Option<(
        keeper_daemon::arrivals_here::ArrivalsHere,
        Option<&'static str>,
    )>,
    String,
> {
    use keeper_daemon::arrivals_here::{Kept, WAITS_FOR_ACCOUNT, WAITS_FOR_SIGN_IN};
    let Kept::List(list) = crate::wire::arrivals_here(data_dir)? else {
        // Without a server there is no account that could still say anything.
        let nothing = hq.is_none_or(|hq| {
            hq.pairing_ownership() == keeper_hq_client::PairingOwnership::Unpaired
        });
        return Ok(nothing.then(|| (keeper_daemon::arrivals_here::ArrivalsHere::default(), None)));
    };
    if *principal == crate::account_move::PreviewPrincipal::SignedOut {
        return Ok(Some((list, Some(WAITS_FOR_SIGN_IN))));
    }
    let unverified = hq.is_some_and(|hq| {
        hq.pairing_ownership() == keeper_hq_client::PairingOwnership::UnverifiedOidc
    });
    if unverified && list.subject.is_none() && list.any_on() {
        return Ok(Some((list, Some(WAITS_FOR_ACCOUNT))));
    }
    Ok(Some((arrivals_list(data_dir, principal, hq)?, None)))
}

/// The person turns a drive on or off on this device. `device`: this one's id in their
/// records, which `say` writes; without it their account is asked for the records, and
/// the drive waits for them. It takes the account and nothing more, whatever they said
/// of the preview. Turned on, the list comes first: a record without it would take the
/// drive from another device while this one leaves it alone; one that is refused turns
/// nothing on. Turned off, the record does: without the list the records may go before it
/// is written, and the account would name this Mac for good.
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(crate) fn keep_arrivals_word(
    platform: &dyn Platform,
    data_dir: &Path,
    hq: &keeper_hq_client::Hq,
    device: Option<&str>,
    reference: &str,
    on: bool,
    say: impl FnOnce() -> Result<(), String>,
) -> Result<(), String> {
    use keeper_daemon::arrivals_here::{ArrivalsHere, Kept, Place};
    // The list is read, changed and written: one at a time, and never beside a sign-out or
    // an account being forgotten. Runs off the async workers.
    let _gate = EMBEDDED_OPT_IN_GATE.blocking_lock();
    // What an older keeper did here is written down before the switch adds to it.
    embedded_arrivals(platform, data_dir, hq).map_err(|error| error.message)?;
    let subject = current_preview_principal_readonly(platform, data_dir)
        .ok()
        .and_then(|principal| arrivals_subject(&principal, Some(hq)))
        .ok_or(
            "Your account does not know this Mac yet. Try again once keeper has synced with it.",
        )?;
    let actor = personal_link(hq)
        .map(|link| link.source.actor)
        .ok_or("Your account's drives are not open here yet. Try again.")?;
    let Kept::List(list) = crate::wire::arrivals_here(data_dir)? else {
        // The records of before are on their way, and a list now would pass them over.
        return Err("Your account's records have not come yet. Try again.".to_owned());
    };
    if let (Some(_), false) = (device, on) {
        say()?;
        let list = list.after(&subject, &actor, reference, None);
        return crate::wire::keep_arrivals_here(data_dir, &list);
    }
    let before = list.clone();
    let list = match device {
        Some(device) => ArrivalsHere {
            device: device.to_owned(),
            ..list.after(&subject, &actor, reference, Some(Place::On))
        },
        None => {
            let list = list.asking(&subject, &actor, reference, on);
            // On a Mac paired by a code the record is the pairing's: the fingerprint is
            // made with the account's sign-in, which may be another person's.
            let machine = match hq.pairing_ownership() {
                keeper_hq_client::PairingOwnership::Manual { .. } => None,
                _ => arrivals_machine(platform, data_dir),
            };
            ArrivalsHere {
                machine: machine.or(list.machine.clone()),
                ..list
            }
        }
    };
    crate::wire::keep_arrivals_here(data_dir, &list)?;
    if device.is_some() {
        say().inspect_err(|_| {
            if let Err(error) = crate::wire::keep_arrivals_here(data_dir, &before) {
                tracing::warn!(%error, "a drive whose record was refused stays on this Mac's list");
            }
        })?;
    } else {
        with_embedded_subscribe_lock(|| embedded_hold_or_release(platform, data_dir, hq, true))
            .map(drop)
            .map_err(|error| error.message)?;
    }
    Ok(())
}

/// Tells this machine from another in the person's records ([`machine_fingerprint`]),
/// for whoever is signed in.
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(crate) fn arrivals_machine(platform: &dyn Platform, data_dir: &Path) -> Option<String> {
    let d = descriptor::load_readonly_nofollow(&descriptor_path(data_dir)).ok()??;
    let stored = session::load_session_readonly(platform, &d.id).ok()??;
    machine_fingerprint(&stored.sub)
}

fn personal_link(hq: &keeper_hq_client::Hq) -> Option<keeper_hq_client::DomainLink> {
    let personal = hq
        .domains()
        .borrow()
        .domains
        .iter()
        .find(|entry| entry.kind == keeper_accounts_api::DomainKind::Personal)
        .map(|entry| entry.name.clone())?;
    hq.domain_link(&personal)
        .or_else(|| hq.domain_here(&personal))
}

/// Brings this device's list of drives up to date
/// ([`keeper_daemon::arrivals_here::settle`]). Runs before anything binds this device or
/// releases `settings_owner`. A phone transcribes nothing by itself and has none.
#[cfg(any(target_os = "macos", target_os = "linux"))]
fn embedded_arrivals(
    platform: &dyn Platform,
    data_dir: &Path,
    hq: &keeper_hq_client::Hq,
) -> Result<keeper_daemon::arrivals_here::Settled, IpcError> {
    let subject = current_preview_principal_readonly(platform, data_dir)
        .ok()
        .and_then(|principal| arrivals_subject(&principal, Some(hq)));
    let link = personal_link(hq);
    let kept = crate::wire::arrivals_here(data_dir).map_err(refusal)?;
    keeper_daemon::arrivals_here::settle(
        kept,
        link.as_ref()
            .map(|link| (&link.source, link.server.as_str())),
        subject.as_deref(),
        |list| crate::wire::keep_arrivals_here(data_dir, list),
    )
    .map_err(refusal)
}

/// Looks at what an older keeper did here, whoever is signed in; whether what it goes by
/// may be released now ([`keeper_daemon::arrivals_here::Settled::NotYet`]).
#[cfg(any(target_os = "macos", target_os = "linux"))]
fn embedded_look(data_dir: &Path, hq: &keeper_hq_client::Hq) -> Result<bool, String> {
    let link = personal_link(hq);
    let settled = keeper_daemon::arrivals_here::settle(
        crate::wire::arrivals_here(data_dir)?,
        link.as_ref()
            .map(|link| (&link.source, link.server.as_str())),
        None,
        |list| crate::wire::keep_arrivals_here(data_dir, list),
    )?;
    Ok(settled != keeper_daemon::arrivals_here::Settled::NotYet)
}

/// [`embedded_look`] before the account's sync binds this device; `false` while it could not
/// be taken. Runs off the async workers, and never beside the switch or a sign-out.
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(crate) fn looked_before_binding(data_dir: &Path, hq: &keeper_hq_client::Hq) -> bool {
    let _gate = EMBEDDED_OPT_IN_GATE.blocking_lock();
    embedded_look(data_dir, hq).unwrap_or_else(|error| {
        tracing::warn!(%error, "this device waits to be bound: which drives it transcribed before is not known");
        false
    })
}

/// This device as its record among the person's names it.
fn embedded_this_device(
    data_dir: &Path,
    machine: Option<String>,
) -> Result<keeper_settings::device::ThisDevice, IpcError> {
    let install_id = keeper_settings::identity::device_id(data_dir)
        .map_err(|error| refusal(error.to_string()))?;
    let label = keeper_core::config::read_host_label();
    let system = if label == "unknown-host" {
        String::new()
    } else {
        label
    };
    let name = device_name::read(data_dir, &system)
        .map(|vm| vm.name)
        .unwrap_or_else(|_| system.clone());
    Ok(keeper_settings::device::ThisDevice {
        device_id: install_id,
        name: if name.trim().is_empty() {
            "keeper".to_owned()
        } else {
            name
        },
        class: device_class().as_str().to_owned(),
        platform: std::env::consts::OS.to_owned(),
        version: KEEPER_VERSION.to_owned(),
        machine,
    })
}

/// Writes this device's record for the drives that waited for the person's records
/// ([`keeper_daemon::arrivals_here::fulfil`]).
#[cfg(any(target_os = "macos", target_os = "linux"))]
fn embedded_fulfil_arrivals(
    data_dir: &Path,
    list: &keeper_daemon::arrivals_here::ArrivalsHere,
    source: &keeper_ports::Source,
) -> Result<(), IpcError> {
    if !list.any_asked() {
        return Ok(());
    }
    let this = embedded_this_device(data_dir, list.machine.clone())?;
    match keeper_daemon::arrivals_here::fulfil(list, source, &this, now_ms()).map_err(refusal)? {
        Some(after) => crate::wire::keep_arrivals_here(data_dir, &after).map_err(refusal),
        None => Ok(()),
    }
}

/// Without the preview, `settings_owner` is here for the account's own sync
/// ([`settings_sync_here`]) and for what arrives: held where some drive on this device's
/// list needs the person's records, released where neither needs it. A
/// drive that waited for them gets its record. `nudge` has the rows pulled at once when
/// they had to be asked for. `false` where nothing could be decided yet: what an older
/// keeper left is neither used nor released.
fn embedded_hold_or_release(
    platform: &dyn Platform,
    data_dir: &Path,
    hq: &keeper_hq_client::Hq,
    nudge: bool,
) -> Result<bool, IpcError> {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    {
        use keeper_daemon::arrivals_here::{hold_records, Settled};
        match embedded_arrivals(platform, data_dir, hq)? {
            Settled::Drives(list) => {
                let Some(link) =
                    personal_link(hq).and_then(|link| hq.domain_link(&link.source.database))
                else {
                    return Ok(false);
                };
                if hold_records(&link.source).map_err(refusal)? {
                    if nudge {
                        link.source.replica.sync_now();
                    }
                    return Ok(true);
                }
                embedded_fulfil_arrivals(data_dir, &list, &link.source)?;
                return Ok(true);
            }
            Settled::NotYet => return Ok(false),
            Settled::Nothing => {}
        }
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    let _ = (platform, data_dir, nudge);
    if settings_sync_here(hq) {
        return Ok(true);
    }
    embedded_unsubscribe_settings_owner(hq).map(|()| true)
}

fn embedded_live_binding_matches(
    hq: &keeper_hq_client::Hq,
    domain: &str,
    expected_actor: &str,
    expected_client: &str,
    expected_device_id: &str,
) -> bool {
    let Some(link) = hq.domain_link(domain) else {
        return false;
    };
    if link.source.actor != expected_actor || link.source.client != expected_client {
        return false;
    }
    let Ok(granted) = link
        .source
        .replica
        .granted(keeper_settings::records::VALUES, "settings_owner")
    else {
        return false;
    };
    if !granted.iter().any(|owner| owner == expected_actor) {
        return false;
    }
    keeper_settings::device::devices(link.source.replica.as_ref(), expected_actor)
        .ok()
        .is_some_and(|rows| {
            rows.iter()
                .any(|row| row.client_id == expected_client && row.device_id == expected_device_id)
        })
}

/// Runs one embedded/mobile Story S2 opt-in subscribe + `settings_devices` bind
/// step (writes ZERO `settings_values`). Caller must hold `EMBEDDED_OPT_IN_GATE`.
fn try_embedded_opt_in_bind(
    platform: &dyn Platform,
    data_dir: &Path,
    account_toml: &Path,
    explicit_machine: Option<&str>,
    nudge_sync: bool,
) -> Result<keeper_settings::live_preview::OptInBindStatus, IpcError> {
    if !crate::ipc::state::may_work_now(data_dir) {
        return Err(refusal(crate::ipc::state::locked_sentence()));
    }
    let Ok(principal) = current_preview_principal_at(platform, account_toml) else {
        return Ok(keeper_settings::live_preview::OptInBindStatus::NotOptedIn);
    };
    let Some(hq) = crate::hq_ipc::service() else {
        return Ok(keeper_settings::live_preview::OptInBindStatus::WaitingForPersonalDomain);
    };
    let ownership = hq.pairing_ownership();
    let Some(expected_subject) = expected_subject_for_pairing(&principal, Some(&ownership)) else {
        return Ok(keeper_settings::live_preview::OptInBindStatus::NotOptedIn);
    };
    let opted_in = crate::account_move::preview_opt_in_decision_for_expected(
        data_dir,
        expected_subject.as_deref(),
    )
    .map_err(refusal)?
    .as_deref()
        == Some("1");
    if !opted_in {
        return Ok(keeper_settings::live_preview::OptInBindStatus::NotOptedIn);
    }
    let domain = hq
        .domains()
        .borrow()
        .domains
        .iter()
        .find(|entry| entry.kind == keeper_accounts_api::DomainKind::Personal)
        .map(|entry| entry.name.clone());
    let Some(domain) = domain else {
        return Ok(keeper_settings::live_preview::OptInBindStatus::WaitingForPersonalDomain);
    };
    let Some(link) = hq.domain_link(&domain) else {
        return Ok(keeper_settings::live_preview::OptInBindStatus::WaitingForPersonalDomain);
    };
    // Before this device is bound: a record it takes over is not what it did until now.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    let settled = embedded_arrivals(platform, data_dir, &hq)?;
    let _ = keeper_settings::identity::read_device_id_nofollow(data_dir)
        .map_err(|error| refusal(error.to_string()))?;
    with_embedded_subscribe_lock(|| {
        link.source
            .replica
            .subscribe(keeper_ports::Unit::of("settings_owner", &link.source.actor))
    })
    .map_err(|error| refusal(error.to_string()))?;
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    if settled == keeper_daemon::arrivals_here::Settled::NotYet {
        // The records an older keeper asked for are on their way: what it did here is read
        // from them before this device is bound anew.
        if nudge_sync {
            link.source.replica.sync_now();
        }
        return Ok(keeper_settings::live_preview::OptInBindStatus::WaitingForGrant { domain });
    }
    let granted = link
        .source
        .replica
        .granted(keeper_settings::records::VALUES, "settings_owner")
        .map_err(|error| refusal(error.to_string()))?;
    if !granted.iter().any(|owner| owner == &link.source.actor) {
        if nudge_sync {
            link.source.replica.sync_now();
        }
        return Ok(keeper_settings::live_preview::OptInBindStatus::WaitingForGrant { domain });
    }
    let cached_machine = crate::account_move::preview_machine_decision_for_expected(
        data_dir,
        expected_subject.as_deref(),
    )
    .map_err(refusal)?;
    let live_machine = explicit_machine.map(str::to_owned).or(cached_machine);
    let this = embedded_this_device(data_dir, live_machine)?;
    // Fingerprint preservation is decided inside `link_preserving_machine` from
    // the exact same `devices()` row snapshot used for the binding write (B6).
    match keeper_settings::moved::link_preserving_machine(link.source.clone(), &this, now_ms())
        .map_err(|error| refusal(error.to_string()))?
    {
        None => {
            if nudge_sync {
                link.source.replica.sync_now();
            }
            Ok(keeper_settings::live_preview::OptInBindStatus::WaitingForGrant { domain })
        }
        Some((_, bound)) => {
            #[cfg(any(target_os = "macos", target_os = "linux"))]
            if let Err(error) =
                crate::wire::persist_preview_bound_device(data_dir, &bound.device_id)
            {
                tracing::warn!(
                    %error,
                    "settings preview: bound device id could not be cached in the wire state store"
                );
            }
            if let Err(error) =
                registry::set_setting(data_dir, PREVIEW_BOUND_DEVICE_KEY, &bound.device_id)
            {
                tracing::warn!(
                    %error,
                    "settings preview: bound device id could not be cached in keeper.db"
                );
            }
            #[cfg(any(target_os = "macos", target_os = "linux"))]
            if let keeper_daemon::arrivals_here::Settled::Drives(list) =
                embedded_arrivals(platform, data_dir, &hq)?
            {
                embedded_fulfil_arrivals(data_dir, &list, &link.source)?;
            }
            Ok(keeper_settings::live_preview::OptInBindStatus::Bound {
                domain,
                device_id: bound.device_id,
                client_id: link.source.client,
                adopted_from: bound.adopted_from,
                created: bound.created,
            })
        }
    }
}

fn stop_embedded_opt_in_follower() {
    if let Some((_, quit_tx)) = lock(&EMBEDDED_OPT_IN_FOLLOWER).take() {
        let _ = quit_tx.send(true);
    }
}

fn clear_embedded_opt_in_follower_if_gen(my_gen: u64) {
    let mut slot = lock(&EMBEDDED_OPT_IN_FOLLOWER);
    if slot.as_ref().is_some_and(|(g, _)| *g == my_gen) {
        slot.take();
    }
}

fn ensure_embedded_opt_in_follower(
    platform: Arc<dyn Platform>,
    data_dir: PathBuf,
    account_toml: PathBuf,
) {
    let mut slot = lock(&EMBEDDED_OPT_IN_FOLLOWER);
    if slot.is_some() {
        return;
    }
    let my_gen = EMBEDDED_OPT_IN_GEN.fetch_add(1, Ordering::SeqCst) + 1;
    let (quit_tx, mut quit_rx) = tokio::sync::watch::channel(false);
    *slot = Some((my_gen, quit_tx));
    drop(slot);

    tauri::async_runtime::spawn(async move {
        let hq = tokio::select! {
            _ = quit_rx.wait_for(|done| *done) => return,
            svc = crate::hq_ipc::wait_service() => match svc {
                Some(hq) => hq,
                None => {
                    clear_embedded_opt_in_follower_if_gen(my_gen);
                    return;
                }
            }
        };
        let mut domains = hq.domains();
        let mut hq_changes = hq.changes();
        let mut nudged: Option<(String, String, String)> = None;
        let mut bound_ok: Option<(String, String, String, String)> = None;

        loop {
            domains.borrow_and_update();
            hq_changes.borrow_and_update();
            if *quit_rx.borrow() {
                return;
            }
            let guard = EMBEDDED_OPT_IN_GATE.lock().await;
            let personal = hq
                .domains()
                .borrow()
                .domains
                .iter()
                .find(|entry| entry.kind == keeper_accounts_api::DomainKind::Personal)
                .map(|entry| entry.name.clone());
            let link_key = personal.and_then(|d| {
                hq.domain_link(&d)
                    .map(|link| (d, link.source.actor, link.source.client))
            });
            if let Some(key) = link_key {
                let prev_bound = bound_ok.clone();
                let should_nudge_if_unbound = nudged.as_ref() != Some(&key);
                let hq_step = Arc::clone(&hq);
                let platform_step = Arc::clone(&platform);
                let dir_step = data_dir.clone();
                let toml_step = account_toml.clone();
                let key_step = key.clone();
                let res = tokio::task::spawn_blocking(move || {
                    if !crate::ipc::state::may_work_now(&dir_step) {
                        return Ok(None);
                    }
                    let Ok(principal) =
                        current_preview_principal_at(platform_step.as_ref(), &toml_step)
                    else {
                        return Ok(Some(
                            keeper_settings::live_preview::OptInBindStatus::NotOptedIn,
                        ));
                    };
                    let opted_in = embedded_effective_opt_in(&dir_step, &principal, Some(&hq_step))
                        .map_err(refusal)?;
                    if !opted_in {
                        return Ok(Some(
                            keeper_settings::live_preview::OptInBindStatus::NotOptedIn,
                        ));
                    }
                    let still_bound = prev_bound.as_ref().is_some_and(|(d, a, c, dev_id)| {
                        *d == key_step.0
                            && *a == key_step.1
                            && *c == key_step.2
                            && embedded_live_binding_matches(&hq_step, d, a, c, dev_id)
                    });
                    if still_bound {
                        return Ok(None);
                    }
                    let should_nudge = should_nudge_if_unbound || prev_bound.is_some();
                    try_embedded_opt_in_bind(
                        platform_step.as_ref(),
                        &dir_step,
                        &toml_step,
                        None,
                        should_nudge,
                    )
                    .map(Some)
                })
                .await;
                drop(guard);
                match res {
                    Ok(Ok(None)) => {}
                    Ok(Ok(Some(
                        keeper_settings::live_preview::OptInBindStatus::WaitingForGrant { .. },
                    ))) => {
                        nudged = Some(key);
                        bound_ok = None;
                    }
                    Ok(Ok(Some(keeper_settings::live_preview::OptInBindStatus::Bound {
                        device_id,
                        ..
                    }))) => {
                        nudged = Some(key.clone());
                        bound_ok = Some((key.0, key.1, key.2, device_id));
                    }
                    Ok(Ok(Some(keeper_settings::live_preview::OptInBindStatus::NotOptedIn))) => {
                        clear_embedded_opt_in_follower_if_gen(my_gen);
                        return;
                    }
                    Ok(Ok(Some(
                        keeper_settings::live_preview::OptInBindStatus::WaitingForPersonalDomain,
                    ))) => {
                        nudged = None;
                        bound_ok = None;
                    }
                    Ok(Err(error)) => {
                        bound_ok = None;
                        tracing::warn!(
                            error = %error.message,
                            "settings preview: embedded opt-in bind step did not finish"
                        );
                    }
                    Err(join) => {
                        bound_ok = None;
                        tracing::warn!(
                            %join,
                            "settings preview: embedded opt-in bind task aborted"
                        );
                    }
                }
            } else {
                nudged = None;
                bound_ok = None;
                drop(guard);
            }

            tokio::select! {
                _ = quit_rx.wait_for(|done| *done) => return,
                changed = domains.changed() => {
                    if changed.is_err() {
                        clear_embedded_opt_in_follower_if_gen(my_gen);
                        return;
                    }
                    bound_ok = None;
                }
                changed = hq_changes.changed() => {
                    if changed.is_err() {
                        clear_embedded_opt_in_follower_if_gen(my_gen);
                        return;
                    }
                }
            }
        }
    });
}

/// Captures the current account generation and identity key `(iss, sub)` at
/// command entry so `acquire_checked_opt_in_context` can detect any concurrent
/// sign-out, forget, account replacement, or sign-in while waiting for
/// `RUNTIME.gate` (P0 #3).
pub(crate) fn capture_account_opt_in_epoch() -> (u64, Option<(String, String)>) {
    let gen = RUNTIME.account_gen.load(Ordering::SeqCst);
    let identity = lock(&RUNTIME.inner)
        .identity
        .as_ref()
        .map(|id| (id.iss.clone(), id.sub.clone()));
    (gen, identity)
}

/// Validated `RUNTIME.gate` lease and identity-derived Story S2 inputs held
/// across BOTH daemon RPC and embedded persistence paths.
struct CheckedOptInContext {
    _sync_gate: tokio::sync::MutexGuard<'static, ()>,
    machine: Option<String>,
    subject: Option<String>,
}

/// Acquires `RUNTIME.gate`, verifies that no account transition occurred since
/// `(gen_at_entry, identity_at_entry)` were captured, verifies `account_toml`
/// and Keychain strictly read-only without following symlinks (Round 8, P1 #5),
/// and derives `machine` and `subject` strictly after verification.
async fn acquire_checked_opt_in_context_at(
    platform: Arc<dyn Platform>,
    account_toml: PathBuf,
    enabled: bool,
    gen_at_entry: u64,
    identity_at_entry: Option<(String, String)>,
) -> Result<CheckedOptInContext, IpcError> {
    let sync_gate = RUNTIME.gate.lock().await;
    if RUNTIME.account_gen.load(Ordering::SeqCst) != gen_at_entry {
        return Err(refusal(
            "The signed-in account changed while updating settings preview. Try again.",
        ));
    }
    let current_identity = lock(&RUNTIME.inner).identity.clone();
    let current_key = current_identity
        .as_ref()
        .map(|id| (id.iss.clone(), id.sub.clone()));
    if current_key != identity_at_entry {
        return Err(refusal(
            "The signed-in account changed while updating settings preview. Try again.",
        ));
    }
    if !enabled {
        return Ok(CheckedOptInContext {
            _sync_gate: sync_gate,
            machine: None,
            subject: None,
        });
    }
    let verified = tokio::task::spawn_blocking(move || {
        current_preview_principal_at(platform.as_ref(), &account_toml)
    })
    .await
    .map_err(|error| refusal(format!("account verification task failed: {error}")))?;
    let (machine, subject) = match verified {
        Err(()) => {
            return Err(refusal(
                "Could not verify the account descriptor or session before enabling settings preview.",
            ));
        }
        Ok(crate::account_move::PreviewPrincipal::SignedOut) => {
            return Err(refusal(
                "Sign in to your account before enabling account settings preview.",
            ));
        }
        Ok(crate::account_move::PreviewPrincipal::NoAccountConfigured) => {
            if current_identity.is_some() {
                return Err(refusal(
                    "The signed-in account changed while updating settings preview. Try again.",
                ));
            }
            (None, None)
        }
        Ok(crate::account_move::PreviewPrincipal::SignedIn(hash)) => {
            let Some(id) = current_identity.as_ref() else {
                return Err(refusal(
                    "The signed-in account changed while updating settings preview. Try again.",
                ));
            };
            if preview_subject_hash(&id.iss, &id.sub) != hash {
                return Err(refusal(
                    "The signed-in account changed while updating settings preview. Try again.",
                ));
            }
            (machine_fingerprint(&id.sub), Some(hash))
        }
    };
    Ok(CheckedOptInContext {
        _sync_gate: sync_gate,
        machine,
        subject,
    })
}

#[cfg(test)]
struct TestNoKeychainPlatform(PathBuf);

#[cfg(test)]
impl Platform for TestNoKeychainPlatform {
    fn data_dir(&self) -> Result<PathBuf, keeper_core::error::CoreError> {
        Ok(self.0.clone())
    }
    fn keychain_set(&self, _: &str, _: &str) -> Result<(), keeper_core::error::CoreError> {
        Ok(())
    }
    fn keychain_get(&self, _: &str) -> Result<Option<String>, keeper_core::error::CoreError> {
        Ok(None)
    }
    fn keychain_delete(&self, _: &str) -> Result<(), keeper_core::error::CoreError> {
        Ok(())
    }
    fn open_url(&self, _: &str) -> Result<(), keeper_core::error::CoreError> {
        Ok(())
    }
    fn notify(
        &self,
        _: &str,
        _: &str,
        _: &keeper_core::vm::NotifyTarget,
    ) -> Result<(), keeper_core::error::CoreError> {
        Ok(())
    }
    fn sidecar_path(&self, _: &str) -> Result<PathBuf, keeper_core::error::CoreError> {
        Ok(self.0.clone())
    }
    fn exclude_from_backup(&self, _: &Path) -> Result<(), keeper_core::error::CoreError> {
        Ok(())
    }
    fn set_badge_count(&self, _: Option<u32>) -> Result<(), keeper_core::error::CoreError> {
        Ok(())
    }
}

#[cfg(test)]
pub(crate) async fn check_opt_in_context_for_test(
    data_dir: &Path,
    enabled: bool,
    gen_at_entry: u64,
    identity_at_entry: Option<(String, String)>,
) -> Result<(Option<String>, Option<String>), IpcError> {
    let platform: Arc<dyn Platform> = Arc::new(TestNoKeychainPlatform(data_dir.to_path_buf()));
    let toml = data_dir.join("account.toml");
    let ctx =
        acquire_checked_opt_in_context_at(platform, toml, enabled, gen_at_entry, identity_at_entry)
            .await?;
    Ok((ctx.machine, ctx.subject))
}

/// Explicit per-device opt-in for Story S2 (`settings_owner` pull and
/// `settings_devices` binding without applying `settings_values`).
///
/// Both daemon mode (`window.call("account_settings_preview_opt_in")`) and
/// embedded/mobile mode are serialized under `RUNTIME.gate`, reject requests
/// whose `account_gen` or identity changed while waiting for the gate, and
/// derive `machine` and `subject` strictly after validating current identity
/// under `RUNTIME.gate` (P0 #3) using no-follow descriptor verification (P1 #5).
async fn account_settings_preview_opt_in(
    state: State<'_, AppState>,
    enabled: bool,
) -> Result<keeper_settings::live_preview::OptInAnswer, IpcError> {
    let platform = Arc::clone(&state.platform);
    let data_dir = platform.data_dir().map_err(to_ipc_error)?;
    if !crate::ipc::state::may_work_now(&data_dir) {
        return Err(refusal(crate::ipc::state::locked_sentence()));
    }
    let account_toml = descriptor_path(&data_dir);
    let (gen_at_entry, identity_at_entry) = capture_account_opt_in_epoch();
    let _then = ThenResync;
    let ctx = acquire_checked_opt_in_context_at(
        Arc::clone(&platform),
        account_toml.clone(),
        enabled,
        gen_at_entry,
        identity_at_entry,
    )
    .await?;

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    if crate::hq_ipc::in_daemon_mode() {
        return crate::relay::call_as(
            "account_settings_preview_opt_in",
            serde_json::json!({
                "enabled": enabled,
                "machine": ctx.machine,
                "subject": ctx.subject,
            }),
        )
        .await;
    }

    // Ensure embedded `wire/state.db` has settled before persisting cross-mode
    // preview state so early calls right after launch never contend with our
    // own startup `open_state` lock.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    let _ = crate::wire::state_opened(Duration::from_secs(2)).await;

    run_embedded_preview_opt_in_holding_runtime_gate_at(
        platform,
        data_dir,
        account_toml,
        enabled,
        ctx.machine,
        ctx.subject,
    )
    .await
}

/// Production embedded/mobile Story S2 preview opt-in/opt-out transition
/// serialized under `RUNTIME.gate` with `account_gen` + explicit `account_toml`
/// verification (so unit tests stay hermetically isolated from `$HOME`).
#[cfg(test)]
pub(crate) async fn run_embedded_preview_opt_in_checked_at(
    platform: Arc<dyn Platform>,
    data_dir: PathBuf,
    account_toml: PathBuf,
    enabled: bool,
    gen_at_entry: u64,
    identity_at_entry: Option<(String, String)>,
) -> Result<keeper_settings::live_preview::OptInAnswer, IpcError> {
    let ctx = acquire_checked_opt_in_context_at(
        Arc::clone(&platform),
        account_toml.clone(),
        enabled,
        gen_at_entry,
        identity_at_entry,
    )
    .await?;
    run_embedded_preview_opt_in_holding_runtime_gate_at(
        platform,
        data_dir,
        account_toml,
        enabled,
        ctx.machine,
        ctx.subject,
    )
    .await
}

/// Production embedded/mobile Story S2 preview opt-in/opt-out transition
/// serialized under `RUNTIME.gate` with `account_gen` + identity validation.
#[cfg(test)]
pub(crate) async fn run_embedded_preview_opt_in_checked(
    data_dir: PathBuf,
    enabled: bool,
    gen_at_entry: u64,
    identity_at_entry: Option<(String, String)>,
) -> Result<keeper_settings::live_preview::OptInAnswer, IpcError> {
    let platform: Arc<dyn Platform> = Arc::new(TestNoKeychainPlatform(data_dir.clone()));
    let account_toml = data_dir.join("account.toml");
    run_embedded_preview_opt_in_checked_at(
        platform,
        data_dir,
        account_toml,
        enabled,
        gen_at_entry,
        identity_at_entry,
    )
    .await
}

/// Production embedded/mobile Story S2 preview opt-in/opt-out transition
/// serialized under `RUNTIME.gate` -> `EMBEDDED_OPT_IN_GATE` (fixed lock
/// order) and `EMBEDDED_SUBSCRIBE_LOCK`. Factored so concurrency regressions
/// exercise the real production lock path directly.
#[cfg(test)]
pub(crate) async fn run_embedded_preview_opt_in(
    data_dir: PathBuf,
    enabled: bool,
    machine: Option<String>,
) -> Result<keeper_settings::live_preview::OptInAnswer, IpcError> {
    let _sync_gate = RUNTIME.gate.lock().await;
    let platform: Arc<dyn Platform> = Arc::new(TestNoKeychainPlatform(data_dir.clone()));
    let account_toml = data_dir.join("account.toml");
    let subject = if enabled {
        match current_preview_principal_at(platform.as_ref(), &account_toml) {
            Ok(crate::account_move::PreviewPrincipal::SignedIn(hash)) => Some(hash),
            Ok(crate::account_move::PreviewPrincipal::NoAccountConfigured) => None,
            Ok(crate::account_move::PreviewPrincipal::SignedOut) | Err(()) => {
                return Err(refusal(
                    "Could not verify the signed-in account before enabling settings preview.",
                ));
            }
        }
    } else {
        None
    };
    run_embedded_preview_opt_in_holding_runtime_gate_at(
        platform,
        data_dir,
        account_toml,
        enabled,
        machine,
        subject,
    )
    .await
}

async fn run_embedded_preview_opt_in_holding_runtime_gate_at(
    platform: Arc<dyn Platform>,
    data_dir: PathBuf,
    account_toml: PathBuf,
    enabled: bool,
    machine: Option<String>,
    subject: Option<String>,
) -> Result<keeper_settings::live_preview::OptInAnswer, IpcError> {
    let _guard = EMBEDDED_OPT_IN_GATE.lock().await;
    if !enabled {
        let dir_off = data_dir.clone();
        return tokio::task::spawn_blocking(move || {
            if !crate::ipc::state::may_work_now(&dir_off) {
                return Err(refusal(crate::ipc::state::locked_sentence()));
            }
            with_embedded_subscribe_lock(|| {
                // Persist explicit opt-out FIRST; only stop the follower and
                // unsubscribe after durable persistence succeeds.
                persist_embedded_preview_opt_in(&dir_off, false, None, None)?;
                stop_embedded_opt_in_follower();
                if let Some(hq) = crate::hq_ipc::service() {
                    embedded_hold_or_release(platform.as_ref(), &dir_off, &hq, true)?;
                }
                Ok::<(), IpcError>(())
            })?;
            // Never return a cached or disqualified binding on opt-out (P0 #2).
            Ok(keeper_settings::live_preview::OptInAnswer {
                opted_in: false,
                bound_device_id: None,
                status: keeper_settings::live_preview::OptInBindStatus::NotOptedIn,
            })
        })
        .await
        .map_err(|error| refusal(format!("account settings preview opt-out failed: {error}")))?;
    }

    // Check protected-store admission AFTER acquiring `_guard` and BEFORE any
    // silent `verify_pairing_subject()` HTTP attestation or keyring write
    // (Round 9, P1 #5).
    if !crate::ipc::state::may_work_now(&data_dir) {
        return Err(refusal(crate::ipc::state::locked_sentence()));
    }

    // If an active OIDC pairing was minted before `subject_hash` was recorded,
    // verify it once via silent `attest` before checking replica ownership.
    if subject.is_some() {
        if let Some(hq) = crate::hq_ipc::service() {
            let _ = hq.verify_pairing_subject().await;
        }
    }

    let dir_persist = data_dir.clone();
    let toml_persist = account_toml.clone();
    let platform_persist = Arc::clone(&platform);
    let machine_persist = machine.clone();
    let subject_persist = subject.clone();
    tokio::task::spawn_blocking(move || {
        if !crate::ipc::state::may_work_now(&dir_persist) {
            return Err(refusal(crate::ipc::state::locked_sentence()));
        }
        // Re-verify principal read-only without following symlinks and verify
        // active pairing ownership BEFORE persisting opt-in
        // (Round 8 & Round 9, P0 #1 & P1 #5).
        let principal = current_preview_principal_at(platform_persist.as_ref(), &toml_persist)
            .map_err(|()| {
                refusal(
                    "Could not verify the account descriptor or session before enabling settings preview.",
                )
            })?;
        let subject_ok = match &principal {
            crate::account_move::PreviewPrincipal::NoAccountConfigured => subject_persist.is_none(),
            crate::account_move::PreviewPrincipal::SignedOut => false,
            crate::account_move::PreviewPrincipal::SignedIn(cur) => {
                subject_persist.as_deref() == Some(cur.as_str())
            }
        };
        if !subject_ok {
            return Err(refusal(
                "The signed-in account changed while updating settings preview. Try again.",
            ));
        }
        let effective_subject = if let Some(hq) = crate::hq_ipc::service() {
            let ownership = hq.pairing_ownership();
            let has_personal = hq
                .domains()
                .borrow()
                .domains
                .iter()
                .any(|entry| entry.kind == keeper_accounts_api::DomainKind::Personal);
            match &principal {
                crate::account_move::PreviewPrincipal::NoAccountConfigured => {
                    match expected_subject_for_pairing(&principal, Some(&ownership)) {
                        Some(bound_subject) => bound_subject,
                        None => {
                            return Err(refusal(
                                "This device's agents server is paired to an account. Forget this server or sign in before enabling settings preview.",
                            ));
                        }
                    }
                }
                crate::account_move::PreviewPrincipal::SignedIn(cur) => match &ownership {
                    keeper_hq_client::PairingOwnership::VerifiedOidc { subject_hash }
                        if subject_hash == cur =>
                    {
                        Some(cur.clone())
                    }
                    keeper_hq_client::PairingOwnership::Unpaired if !has_personal => {
                        Some(cur.clone())
                    }
                    _ => {
                        return Err(refusal(
                            "This device's agents server is not signed in as the current account yet. Wait for sign-in to finish and try again.",
                        ));
                    }
                },
                crate::account_move::PreviewPrincipal::SignedOut => {
                    return Err(refusal(
                        "Sign in to your account before enabling account settings preview.",
                    ));
                }
            }
        } else {
            subject_persist.clone()
        };
        // Validate identity path (atomic O_NOFOLLOW) before persisting opt-in.
        let _ = keeper_settings::identity::read_device_id_nofollow(&dir_persist)
            .map_err(|error| refusal(error.to_string()))?;
        with_embedded_subscribe_lock(|| {
            persist_embedded_preview_opt_in(
                &dir_persist,
                true,
                machine_persist.as_deref(),
                effective_subject.as_deref(),
            )
        })
    })
    .await
    .map_err(|error| refusal(format!("account settings preview opt-in failed: {error}")))??;

    // Start the follower IMMEDIATELY after durable opt-in persistence succeeds
    // (before any transient bind error can return), while `_guard` keeps it
    // serialized behind the immediate bind attempt below.
    ensure_embedded_opt_in_follower(
        Arc::clone(&platform),
        data_dir.clone(),
        account_toml.clone(),
    );

    let dir_bind = data_dir.clone();
    let toml_bind = account_toml.clone();
    let platform_bind = Arc::clone(&platform);
    let machine_bind = machine.clone();
    tokio::task::spawn_blocking(move || {
        let status = try_embedded_opt_in_bind(
            platform_bind.as_ref(),
            &dir_bind,
            &toml_bind,
            machine_bind.as_deref(),
            true,
        )?;
        let bound_device_id = match &status {
            keeper_settings::live_preview::OptInBindStatus::Bound { device_id, .. } => {
                Some(device_id.clone())
            }
            _ => current_preview_principal_at(platform_bind.as_ref(), &toml_bind)
                .ok()
                .and_then(|principal| {
                    let hq = crate::hq_ipc::service();
                    let ownership = hq.as_ref().map(|s| s.pairing_ownership());
                    let expected = expected_subject_for_pairing(&principal, ownership.as_ref())?;
                    crate::account_move::preview_bound_device_decision_for_expected(
                        &dir_bind,
                        expected.as_deref(),
                    )
                    .ok()
                    .flatten()
                }),
        };
        Ok(keeper_settings::live_preview::OptInAnswer {
            opted_in: true,
            bound_device_id,
            status,
        })
    })
    .await
    .map_err(|error| refusal(format!("account settings preview opt-in failed: {error}")))?
}

/// Live in-process account settings preview (Story S2).
///
/// Reads strictly read-only from `keeper.db` (`SQLITE_OPEN_READ_ONLY |
/// SQLITE_OPEN_NOFOLLOW`, zero directory creation, zero WAL/DDL mutations),
/// live `keeper_core::config::overrides()`, read-only forge token origins,
/// already-open replica `files_head` drive lists, and (in daemon mode)
/// `keeperd`'s already-open `StateStore` and personal domain `Replica` over
/// window-only `window.call("account_settings_preview")`, or (in
/// embedded/mobile mode) the shell's own already-open `Replica`. Performs
/// **zero** file copies, **zero** local mutations, and applies **zero**
/// `settings_values`.
async fn account_settings_preview(
    state: State<'_, AppState>,
    policy: Option<keeper_settings::policy::FirstSyncPolicy>,
    redaction: Option<keeper_settings::policy::RedactionMode>,
) -> Result<keeper_settings::live_preview::AccountSettingsPreviewAnswer, IpcError> {
    use std::collections::{BTreeMap, BTreeSet};

    let data_dir = state.platform.data_dir().map_err(to_ipc_error)?;
    if !crate::ipc::state::may_work_now(&data_dir) {
        return Err(refusal(crate::ipc::state::locked_sentence()));
    }
    // Serialize live preview against account, opt-in, forget, and pairing
    // transitions (fixed lock order: `RUNTIME.gate` -> `EMBEDDED_OPT_IN_GATE`)
    // and capture consistent epoch counters so stale snapshots are discarded
    // (Round 9, P0 #2).
    let _then = ThenResync;
    let _sync_gate = RUNTIME.gate.lock().await;
    if !crate::ipc::state::may_work_now(&data_dir) {
        return Err(refusal(crate::ipc::state::locked_sentence()));
    }
    let account_gen_before = account_generation();
    let lock_gen_before = keeper_keyed::generation();
    let platform = Arc::clone(&state.platform);
    let policy = policy.unwrap_or_default();
    let redaction = redaction.unwrap_or_default();

    #[cfg(any(target_os = "macos", target_os = "linux"))]
    if crate::hq_ipc::in_daemon_mode() {
        let dir_local = data_dir.clone();
        let platform_local = Arc::clone(&platform);
        let (local_snapshot, catalog) = tokio::task::spawn_blocking(move || {
            if !crate::ipc::state::may_work_now(&dir_local) {
                return Err(refusal(crate::ipc::state::locked_sentence()));
            }
            let account_toml = descriptor_path(&dir_local);
            let account_descriptor =
                descriptor::load_readonly_nofollow(&account_toml).unwrap_or_default();
            let principal_res =
                current_preview_principal_at(platform_local.as_ref(), &account_toml);
            let account_signed_in = matches!(
                principal_res,
                Ok(crate::account_move::PreviewPrincipal::SignedIn(_))
            );
            let account_id = account_descriptor.as_ref().map(|d| d.id.clone());
            let moved_key = account_id.as_deref().map(|id| format!("account.{id}.moved"));
            let restored_key = account_id
                .as_deref()
                .map(|id| format!("account.{id}.restored"));
            let changed_key = account_id
                .as_deref()
                .map(keeper_settings::moved::changed_key);
            let device_id_key = account_id
                .as_deref()
                .map(|id| format!("account.{id}.device_id"));

            let mut extra_keys: Vec<&str> =
                Vec::with_capacity(keeper_settings::policy::DAEMON_AGENT_KEYS.len() + 6);
            extra_keys.extend_from_slice(keeper_settings::policy::DAEMON_AGENT_KEYS);
            extra_keys.push(PREVIEW_OPT_IN_KEY);
            extra_keys.push(PREVIEW_BOUND_DEVICE_KEY);
            if let Some(k) = moved_key.as_deref() {
                extra_keys.push(k);
            }
            if let Some(k) = restored_key.as_deref() {
                extra_keys.push(k);
            }
            if let Some(k) = changed_key.as_deref() {
                extra_keys.push(k);
            }
            if let Some(k) = device_id_key.as_deref() {
                extra_keys.push(k);
            }

            let db_snap = settings_sync::read_keeper_db_readonly(&dir_local, &extra_keys)
                .map_err(to_ipc_error)?;

            let mut keeper_settings = db_snap.settings;
            let _ = keeper_settings.remove(PREVIEW_OPT_IN_KEY);
            let _ = keeper_settings.remove(PREVIEW_BOUND_DEVICE_KEY);
            let moved = moved_key
                .as_deref()
                .and_then(|k| keeper_settings.remove(k))
                .is_some_and(|v| v.trim() == "1");
            let restored = restored_key
                .as_deref()
                .and_then(|k| keeper_settings.remove(k))
                .is_some_and(|v| v.trim() == "1");
            // Strip legacy `account.<id>.device_id` from preference rows, and
            // NEVER forward it as `local.device_id` because it is not bound to
            // a principal subject (Round 11, Finding #1).
            let _ = device_id_key
                .as_deref()
                .and_then(|k| keeper_settings.remove(k));
            let mut pending_changed = BTreeSet::new();
            if let Some(raw_changed) = changed_key
                .as_deref()
                .and_then(|k| keeper_settings.remove(k))
            {
                if !raw_changed.trim().is_empty() {
                    let key_label = changed_key.as_deref().unwrap_or("account.changed");
                    pending_changed =
                        serde_json::from_str::<BTreeSet<String>>(&raw_changed).map_err(
                            |error| {
                                refusal(format!(
                                    "Local pending-changes list `{key_label}` is malformed JSON: {error}"
                                ))
                            },
                        )?;
                }
            }
            let file_layer_pins: BTreeMap<String, String> = layers::overrides()
                .into_iter()
                .map(|(k, source)| (k, source.tier.label().to_owned()))
                .collect();
            let trusted_origins = account_descriptor
                .as_ref()
                .map(AccountDescriptor::trusted_origins)
                .unwrap_or_default();
            let forge_origins = keeper_core::forges::token_origins_readonly(
                platform_local.as_ref(),
                account_descriptor.as_ref(),
                account_signed_in,
                keeper_core::forges::BUILTIN_GITHUB_CLIENT_ID,
            );
            let catalog = settings_sync::Catalog {
                drives: Vec::new(),
                drives_known: true,
                providers: db_snap.providers,
                account_id,
                trusted_origins,
                forge_origins,
                files_drives: None,
            };
            let local = keeper_settings::policy::LocalSnapshot {
                keeper_settings,
                daemon_settings: BTreeMap::new(),
                daemon_agents_migrated: false,
                pending_changed,
                synced_base: BTreeMap::new(),
                file_layer_pins,
                file_layers_inspected: true,
                catalog_translated: false,
                untranslated_local_keys: BTreeSet::new(),
                untranslated_remote_keys: BTreeSet::new(),
                device_id: None,
                client_id: None,
                moved,
                restored,
                store_divergences: BTreeMap::new(),
            };
            Ok((local, catalog))
        })
        .await
        .map_err(|error| refusal(format!("account settings preview task failed: {error}")))??;

        let catalog_inputs = keeper_daemon::window::settings_preview::LiveCatalogInputs {
            providers: catalog
                .providers
                .iter()
                .filter_map(|(id, pref)| {
                    let raw = pref.reference();
                    let (kind, base_url) = raw.strip_prefix("provider:")?.split_once(':')?;
                    Some(
                        keeper_daemon::window::settings_preview::LiveCatalogProvider {
                            id: id.clone(),
                            kind: kind.to_owned(),
                            base_url: base_url.to_owned(),
                        },
                    )
                })
                .collect(),
            files_drives: catalog
                .files_drives
                .as_ref()
                .map(|drives| drives.iter().map(ToString::to_string).collect()),
            account_id: catalog.account_id.clone(),
            trusted_origins: catalog.trusted_origins.clone(),
            forge_origins: catalog.forge_origins.clone(),
        };
        let ask = keeper_daemon::window::settings_preview::AccountSettingsPreviewAsk {
            local: keeper_daemon::window::settings_preview::LiveLocalInputs {
                keeper_settings: local_snapshot.keeper_settings,
                pending_changed: local_snapshot.pending_changed,
                synced_base: local_snapshot.synced_base,
                file_layer_pins: local_snapshot.file_layer_pins,
                file_layers_inspected: local_snapshot.file_layers_inspected,
                catalog_translated: local_snapshot.catalog_translated,
                untranslated_local_keys: local_snapshot.untranslated_local_keys,
                catalog: Some(catalog_inputs),
                device_id: local_snapshot.device_id,
                moved: local_snapshot.moved,
                restored: local_snapshot.restored,
            },
            policy,
            redaction,
        };
        let args = serde_json::to_value(ask).map_err(|error| refusal(error.to_string()))?;
        let answer: keeper_settings::live_preview::AccountSettingsPreviewAnswer =
            crate::relay::call_as("account_settings_preview", args).await?;
        if !crate::ipc::state::may_work_now(&data_dir) {
            return Err(refusal(crate::ipc::state::locked_sentence()));
        }
        if account_generation() != account_gen_before
            || keeper_keyed::generation() != lock_gen_before
        {
            return Err(refusal(
                "Account or consent state changed while building settings preview. Try again.",
            ));
        }
        return Ok(answer);
    }

    // Embedded/mobile mode: hold `EMBEDDED_OPT_IN_GATE` and execute local
    // reads, replica inspection, diffing, and post-inspect epoch/principal
    // revalidation inside ONE blocking task with zero async gap (Round 9, P0 #2).
    let _opt_in_gate = EMBEDDED_OPT_IN_GATE.lock().await;
    tokio::task::spawn_blocking(move || {
        if !crate::ipc::state::may_work_now(&data_dir) {
            return Err(refusal(crate::ipc::state::locked_sentence()));
        }
        let hq = crate::hq_ipc::service();
        let epoch_before = (
            account_generation(),
            preview_consent_generation(),
            keeper_keyed::generation(),
            hq.as_ref().map(|s| s.pairing_generation()),
        );
        let account_toml = descriptor_path(&data_dir);
        let account_descriptor =
            descriptor::load_readonly_nofollow(&account_toml).unwrap_or_default();
        let principal_before = current_preview_principal_at(platform.as_ref(), &account_toml);
        let account_signed_in = matches!(
            principal_before,
            Ok(crate::account_move::PreviewPrincipal::SignedIn(_))
        );
        let account_id = account_descriptor.as_ref().map(|d| d.id.clone());
        let moved_key = account_id
            .as_deref()
            .map(|id| format!("account.{id}.moved"));
        let restored_key = account_id
            .as_deref()
            .map(|id| format!("account.{id}.restored"));
        let changed_key = account_id
            .as_deref()
            .map(keeper_settings::moved::changed_key);
        let device_id_key = account_id
            .as_deref()
            .map(|id| format!("account.{id}.device_id"));

        let mut extra_keys: Vec<&str> =
            Vec::with_capacity(keeper_settings::policy::DAEMON_AGENT_KEYS.len() + 6);
        extra_keys.extend_from_slice(keeper_settings::policy::DAEMON_AGENT_KEYS);
        extra_keys.push(PREVIEW_OPT_IN_KEY);
        extra_keys.push(PREVIEW_BOUND_DEVICE_KEY);
        if let Some(k) = moved_key.as_deref() {
            extra_keys.push(k);
        }
        if let Some(k) = restored_key.as_deref() {
            extra_keys.push(k);
        }
        if let Some(k) = changed_key.as_deref() {
            extra_keys.push(k);
        }
        if let Some(k) = device_id_key.as_deref() {
            extra_keys.push(k);
        }

        let db_snap =
            settings_sync::read_keeper_db_readonly(&data_dir, &extra_keys).map_err(to_ipc_error)?;

        let mut keeper_settings = db_snap.settings;
        let _ = keeper_settings.remove(PREVIEW_OPT_IN_KEY);
        let _ = keeper_settings.remove(PREVIEW_BOUND_DEVICE_KEY);

        let effective_opted_in = match &principal_before {
            Ok(principal) => {
                embedded_effective_opt_in(&data_dir, principal, hq.as_deref()).map_err(refusal)?
            }
            Err(()) => false,
        };
        let embedded_cached_bound_id = match (&principal_before, effective_opted_in) {
            (Ok(principal), true) => {
                let ownership = hq.as_ref().map(|s| s.pairing_ownership());
                match expected_subject_for_pairing(principal, ownership.as_ref()) {
                    Some(expected) => {
                        crate::account_move::preview_bound_device_decision_for_expected(
                            &data_dir,
                            expected.as_deref(),
                        )
                        .map_err(refusal)?
                    }
                    None => None,
                }
            }
            _ => None,
        };

        let moved = moved_key
            .as_deref()
            .and_then(|k| keeper_settings.remove(k))
            .is_some_and(|v| v.trim() == "1");
        let restored = restored_key
            .as_deref()
            .and_then(|k| keeper_settings.remove(k))
            .is_some_and(|v| v.trim() == "1");
        // Strip legacy `account.<id>.device_id` from preference rows, and
        // NEVER use it as `local.device_id` because it is not bound to a
        // principal subject (Round 11, Finding #1).
        let _ = device_id_key
            .as_deref()
            .and_then(|k| keeper_settings.remove(k));
        let mut pending_changed = BTreeSet::new();
        if let Some(raw_changed) = changed_key
            .as_deref()
            .and_then(|k| keeper_settings.remove(k))
        {
            if !raw_changed.trim().is_empty() {
                let key_label = changed_key.as_deref().unwrap_or("account.changed");
                pending_changed =
                    serde_json::from_str::<BTreeSet<String>>(&raw_changed).map_err(|error| {
                        refusal(format!(
                            "Local pending-changes list `{key_label}` is malformed JSON: {error}"
                        ))
                    })?;
            }
        }

        let file_layer_pins: BTreeMap<String, String> = layers::overrides()
            .into_iter()
            .map(|(k, source)| (k, source.tier.label().to_owned()))
            .collect();
        // When effective consent is false, leave replica-backed drive
        // references unknown so local vault IDs never resolve through another
        // pairing's open `files_head` rows (Round 10, P0 #2).
        let files_drives = if effective_opted_in {
            hq.as_ref()
                .and_then(|service| open_replica_files_references(service))
        } else {
            None
        };
        let trusted_origins = account_descriptor
            .as_ref()
            .map(AccountDescriptor::trusted_origins)
            .unwrap_or_default();
        let forge_origins = keeper_core::forges::token_origins_readonly(
            platform.as_ref(),
            account_descriptor.as_ref(),
            account_signed_in,
            keeper_core::forges::BUILTIN_GITHUB_CLIENT_ID,
        );
        let catalog = settings_sync::Catalog {
            drives: Vec::new(),
            drives_known: true,
            providers: db_snap.providers,
            account_id,
            trusted_origins,
            forge_origins,
            files_drives,
        };

        let mut local = keeper_settings::policy::LocalSnapshot {
            keeper_settings,
            daemon_settings: BTreeMap::new(),
            daemon_agents_migrated: false,
            pending_changed,
            synced_base: BTreeMap::new(),
            file_layer_pins,
            file_layers_inspected: true,
            catalog_translated: false,
            untranslated_local_keys: BTreeSet::new(),
            untranslated_remote_keys: BTreeSet::new(),
            device_id: None,
            client_id: None,
            moved,
            restored,
            store_divergences: BTreeMap::new(),
        };
        let tr = account_settings::RecordCatalog(&catalog);
        keeper_settings::live_preview::translate_local_with_catalog(&mut local, &tr);

        // Always validate and read `settings-device-id` atomically without
        // following symlinks — even when a cached device ID already exists.
        let read_only_file_id = keeper_settings::identity::read_device_id_nofollow(&data_dir)
            .map_err(|error| refusal(error.to_string()))?;

        // When effective consent is false (unopted, opted-out, descriptor
        // fault, subject mismatch, or active replica owned by another
        // principal/legacy OIDC), produce a strictly local-only report.
        let link = hq
            .as_ref()
            .filter(|_| effective_opted_in)
            .and_then(|hq| personal_link(hq));
        let mut replica_snapshot = if effective_opted_in {
            match &link {
                Some(link) => {
                    local.client_id = Some(link.source.client.clone());
                    keeper_settings::live_preview::inspect_open_replica(&link.source)
                        .map_err(|error| refusal(error.to_string()))?
                }
                None => keeper_settings::policy::ReplicaSnapshot {
                    account_state: keeper_settings::policy::AccountState::UnknownNotSynced(
                        "no personal domain is open on this device yet".to_owned(),
                    ),
                    records: Vec::new(),
                    bound_devices: BTreeMap::new(),
                },
            }
        } else {
            local.client_id = None;
            keeper_settings::policy::ReplicaSnapshot {
                account_state: keeper_settings::policy::AccountState::UnknownNotSynced(
                    "account settings preview is not enabled for the current account on this device"
                        .to_owned(),
                ),
                records: Vec::new(),
                bound_devices: BTreeMap::new(),
            }
        };

        keeper_settings::live_preview::without_arrivals(&mut replica_snapshot);

        let bound_for_client = local.client_id.as_deref().and_then(|cid| {
            replica_snapshot
                .bound_devices
                .iter()
                .find_map(|(did, row_cid)| (row_cid == cid).then(|| did.clone()))
        });
        // Resolve the preview device ID strictly from the active pairing's
        // replica binding, subject-verified `embedded_cached_bound_id`, or
        // this install's neutral `settings-device-id` file (Round 11, #1).
        local.device_id = if !effective_opted_in {
            read_only_file_id
        } else if matches!(
            replica_snapshot.account_state,
            keeper_settings::policy::AccountState::Synced
        ) {
            bound_for_client
                .clone()
                .or_else(|| embedded_cached_bound_id.clone())
                .or(read_only_file_id)
        } else {
            embedded_cached_bound_id.clone().or(read_only_file_id)
        };

        keeper_settings::live_preview::mark_unresolved_remote_with_catalog(
            &mut local,
            &replica_snapshot,
            &tr,
        );

        let report =
            keeper_settings::policy::diff_snapshot(&local, &replica_snapshot, policy, redaction);
        let arrivals = {
            #[cfg(any(target_os = "macos", target_os = "linux"))]
            let shown = match &principal_before {
                Ok(principal) => arrivals_list_to_show(&data_dir, principal, hq.as_deref())
                    .map_err(refusal)?
                    .map(|(list, waits)| (list.turned_on(waits), waits)),
                Err(()) => Some((BTreeMap::new(), None)),
            };
            #[cfg(any(target_os = "macos", target_os = "linux"))]
            let (decided, (here, waits)) = (shown.is_some(), shown.unwrap_or_default());
            // A phone transcribes nothing by itself.
            #[cfg(not(any(target_os = "macos", target_os = "linux")))]
            let (decided, (here, waits)) = (true, (BTreeMap::new(), None::<&str>));
            // Nobody agreed to a preview: of the person's records, here for these drives or
            // for the account's own sync, only what they say of these drives is told.
            let personal = hq
                .as_deref()
                .filter(|_| effective_opted_in || (waits.is_none() && !here.is_empty()))
                .and_then(personal_link);
            let device = match &personal {
                Some(link) if !effective_opted_in => keeper_settings::device::devices(
                    link.source.replica.as_ref(),
                    &link.source.actor,
                )
                .map_err(|error| refusal(error.to_string()))?
                .into_iter()
                .find(|row| row.client_id == link.source.client)
                .map(|row| row.device_id),
                _ => bound_for_client.clone(),
            };
            let drives = personal
                .as_ref()
                .filter(|_| effective_opted_in)
                .and_then(|link| {
                    keeper_settings::live_preview::replica_files_references(&[(
                        link.server.as_str(),
                        &link.source,
                    )])
                })
                .unwrap_or_default();
            let account = personal
                .as_ref()
                .zip(device.as_deref())
                .map(|(link, device)| (&link.source, device));
            if decided {
                keeper_settings::live_preview::arrivals_rows(
                    &here,
                    &drives,
                    account,
                    effective_opted_in,
                )
                .map_err(|error| refusal(error.to_string()))?
            } else {
                keeper_settings::live_preview::arrivals_undecided()
            }
        };
        let table = format!(
            "{}{}",
            report.render_table(false),
            keeper_settings::live_preview::render_arrivals(&arrivals)
        );
        let opted_in = effective_opted_in;
        let bound_device_id = if !opted_in {
            None
        } else if matches!(
            replica_snapshot.account_state,
            keeper_settings::policy::AccountState::Synced
        ) {
            bound_for_client
        } else {
            embedded_cached_bound_id
        };

        // Re-verify consistent lock, account, consent, pairing, and principal
        // state BEFORE publishing the embedded preview snapshot (Round 9, P0 #2).
        if !crate::ipc::state::may_work_now(&data_dir) {
            return Err(refusal(crate::ipc::state::locked_sentence()));
        }
        let hq_after = crate::hq_ipc::service();
        let epoch_after = (
            account_generation(),
            preview_consent_generation(),
            keeper_keyed::generation(),
            hq_after.as_ref().map(|s| s.pairing_generation()),
        );
        let principal_after = current_preview_principal_at(platform.as_ref(), &account_toml);
        let opted_in_after = match &principal_after {
            Ok(principal) => embedded_effective_opt_in(&data_dir, principal, hq_after.as_deref())
                .map_err(refusal)?,
            Err(()) => false,
        };
        if epoch_after != epoch_before
            || principal_after != principal_before
            || opted_in_after != effective_opted_in
        {
            return Err(refusal(
                "Account or consent state changed while building settings preview. Try again.",
            ));
        }

        Ok(
            keeper_settings::live_preview::AccountSettingsPreviewAnswer {
                opted_in,
                bound_device_id,
                report,
                arrivals,
                table,
            },
        )
    })
    .await
    .map_err(|error| refusal(format!("account settings preview failed: {error}")))?
}

/// The settings preview as Settings › Account shows it
/// ([`keeper_settings::preview_screen`]): what this device has beside what the account has.
/// On the owner's own screen, so addresses are readable; keys and passwords never are.
#[tauri::command]
pub async fn account_preview(state: State<'_, AppState>) -> Result<AccountPreviewVm, IpcError> {
    use keeper_settings::preview_screen::{screen, Here};
    let data_dir = state.platform.data_dir().map_err(to_ipc_error)?;
    let redaction = Some(keeper_settings::policy::RedactionMode::OwnerScreen);
    let answer = account_settings_preview(state, None, redaction).await?;
    let synced = crate::hq_ipc::service().is_some_and(|hq| settings_sync_here(&hq));
    let here = match descriptor() {
        Some(d)
            if synced
                && signed_in()
                && has_server(&data_dir)
                && crate::account_move::has_moved(&data_dir, &d.id) =>
        {
            Here::InStep
        }
        _ if synced => Here::SoonInStep,
        _ => Here::Previewed,
    };
    let transcribes = crate::transcribe_ipc::transcription_supported();
    Ok(screen(&answer, here, transcribes))
}

/// The person's own yes to the preview, or their taking it back: only their press on the
/// switch comes here. What it answers is what is kept: where the press was refused, or did
/// not do all of it, `problem` says so beside the switch as it stands.
#[tauri::command]
pub async fn account_preview_set(
    state: State<'_, AppState>,
    on: bool,
) -> Result<AccountPreviewVm, IpcError> {
    let said = account_settings_preview_opt_in(state.clone(), on).await;
    match (said, account_preview(state).await) {
        (Ok(_), shown) => shown,
        (Err(refused), Ok(shown)) => Ok(AccountPreviewVm {
            problem: Some(refused.message),
            ..shown
        }),
        (Err(refused), Err(_)) => Err(refused),
    }
}

#[cfg(test)]
#[path = "account_sync_tests.rs"]
pub(crate) mod sync_tests;

#[cfg(test)]
mod tests {
    use super::*;

    fn tree(name: &str) -> PathBuf {
        let root =
            std::env::temp_dir().join(format!("keeper-account-ipc-{name}-{}", ulid::Ulid::new()));
        std::fs::create_dir_all(root.join("tgorka/devices")).expect("tree");
        std::fs::write(root.join("tgorka/user.toml"), b"login = \"tgorka\"\n").expect("file");
        std::fs::create_dir_all(root.join(".git")).expect("git dir");
        root
    }

    #[test]
    fn the_worktree_reads_inside_the_clone_and_nothing_outside_it() {
        let root = tree("read");
        let files = WorktreeFiles(&root);
        assert_eq!(
            files.read("tgorka/user.toml").as_deref(),
            Some(&b"login = \"tgorka\"\n"[..])
        );
        assert_eq!(files.read("../etc/passwd"), None);
        assert_eq!(files.read("/etc/passwd"), None);
        assert_eq!(files.read("tgorka/../../x"), None);
        std::fs::remove_dir_all(&root).ok();
    }

    /// What a new device could not know before: everything of the person's lies on
    /// that server, its own address with it.
    #[test]
    fn a_new_device_learns_the_agents_server_from_the_link_and_keeps_the_one_it_has() {
        let (laptop, tablet) = (tempdir("laptop"), tempdir("tablet"));
        let d = descriptor::parse_json(
            r#"{ "version": 1, "id": "acme", "name": "Acme",
                 "auth": { "issuer": "https://id.acme.dev", "client_id": "keeper" },
                 "config": { "url": "https://git.acme.dev/people/keeper-config.git" } }"#,
        )
        .expect("descriptor");
        let at = |url: &str| {
            let parsed = keeper_ports::server::ServerUrl::parse(url).expect("parses");
            parsed.expect("an address")
        };
        let without = shared_link(&laptop, &d, None).expect("a link");
        assert_eq!(server_to_set(&tablet, &without), LinkedServer::Unnamed);

        let first = at("https://agents.acme.dev");
        registry::set_agents_server_url(&laptop, Some(&first)).expect("set");
        let link = shared_link(&laptop, &d, None).expect("a link");
        assert!(!has_server(&tablet));
        let named = LinkedServer::Named(first.clone());
        assert_eq!(server_to_set(&tablet, &link), named);

        // Cleared by hand it is a blank row, which is none; then one set while the
        // sheet was open is not written over.
        registry::set_agents_server_url(&tablet, None).expect("cleared");
        assert_eq!(server_to_set(&tablet, &link), named);
        assert!(registry::offer_agents_server_url(&tablet, &first).expect("offered"));
        let late = at("https://late.acme.dev");
        assert!(!registry::offer_agents_server_url(&tablet, &late).expect("offered"));
        let kept = registry::get_agents_server_url(&tablet).expect("read");
        assert_eq!(kept.as_deref(), Some("https://agents.acme.dev"));
        assert!(has_server(&tablet));
        registry::set_agents_server_url(&laptop, Some(&at("https://other.acme.dev"))).expect("set");
        let other = shared_link(&laptop, &d, None).expect("a link");
        let to_set = server_to_set(&tablet, &other);
        assert_eq!(to_set, LinkedServer::Unnamed, "it has one");
        for dir in [laptop, tablet] {
            std::fs::remove_dir_all(dir).ok();
        }
    }

    /// What the sheet chose is written after this, so a closed sign-in leaves neither
    /// a server nor a name, though somebody was signed in here before.
    #[test]
    fn a_closed_sign_in_of_a_setup_is_none_whoever_was_signed_in_before() {
        let somebody = Identity {
            iss: "https://id.acme.dev".to_owned(),
            sub: "1".to_owned(),
            login: "ada".to_owned(),
            display_name: String::new(),
            email: None,
            roles: Vec::new(),
        };
        let mut inner = Inner {
            grant_dead: true,
            ..Inner::default()
        };
        assert!(!sign_in_held(&inner), "closed the first time");
        inner.identity = Some(somebody);
        assert!(!sign_in_held(&inner), "closed over an older session");
        inner.grant_dead = false;
        assert!(sign_in_held(&inner));
    }

    #[test]
    fn a_name_typed_at_the_setup_is_the_devices_and_the_offered_one_is_nobodys_choice() {
        let chosen =
            |typed: &str| chosen_name(typed, "sm-x730-3f2a").map_err(|error| error.message);
        assert_eq!(chosen(" Tab S11 "), Ok(Some("Tab S11".to_owned())));
        assert_eq!(chosen(&"ż".repeat(200)), Ok(Some("ż".repeat(200))));
        for untouched in ["sm-x730-3f2a", " sm-x730-3f2a ", "", "  "] {
            assert_eq!(chosen(untouched), Ok(None), "{untouched:?}");
        }
        let long = chosen(&"x".repeat(201)).expect_err("too long");
        assert!(long.contains("at most 200"), "{long}");
        for control in ["Tab\nS11", "Tab\u{7}", "a\u{0}b"] {
            let said = chosen(control).expect_err("a control character");
            assert!(said.contains("one line of plain text"), "{said}");
        }
    }

    fn tempdir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("keeper-{name}-{}", ulid::Ulid::new()));
        std::fs::create_dir_all(&dir).expect("a directory");
        dir
    }

    #[cfg(unix)]
    #[test]
    fn a_symlink_out_of_the_clone_is_not_followed() {
        let root = tree("link");
        let outside =
            std::env::temp_dir().join(format!("keeper-account-ipc-outside-{}", ulid::Ulid::new()));
        std::fs::write(&outside, b"secret").expect("outside");
        std::os::unix::fs::symlink(&outside, root.join("tgorka/keeper.toml")).expect("symlink");
        assert_eq!(WorktreeFiles(&root).read("tgorka/keeper.toml"), None);
        std::fs::remove_dir_all(&root).ok();
        std::fs::remove_file(&outside).ok();
    }

    /// The git directory is the transport's business, never a person or a
    /// device the layout could mistake it for.
    #[test]
    fn listing_the_root_hides_the_git_directory_and_is_sorted() {
        let root = tree("list");
        std::fs::create_dir_all(root.join("_template")).expect("dir");
        assert_eq!(
            WorktreeFiles(&root).list_dir(""),
            vec!["_template", "tgorka"]
        );
        assert!(WorktreeFiles(&root).list_dir("nobody").is_empty());
        std::fs::remove_dir_all(&root).ok();
    }

    /// A5: one machine and one person give one stable fingerprint; another
    /// person on the same machine, or another machine, gives another; the
    /// raw machine id never appears in it.
    #[test]
    fn the_machine_fingerprint_is_per_machine_and_per_person() {
        let mine = fingerprint("5A1B-UUID", "sub-1");
        assert_eq!(mine, fingerprint(" 5A1B-UUID\n", "sub-1"));
        assert_eq!(mine.len(), 64);
        assert!(mine.bytes().all(|b| b.is_ascii_hexdigit()));
        assert_ne!(mine, fingerprint("5A1B-UUID", "sub-2"));
        assert_ne!(mine, fingerprint("OTHER-UUID", "sub-1"));
        assert!(!mine.contains("5a1b"));
    }

    /// AD-332: a day since the last attempt, or since launch before there
    /// was one, and since the daily pull last went itself.
    #[cfg(desktop)]
    #[test]
    fn the_daily_pull_is_due_a_day_after_the_last_attempt_or_launch() {
        let day = DAILY_PULL_MS;
        assert!(!daily_due(None, 0, None, day - 1));
        assert!(daily_due(None, 0, None, day));
        assert!(!daily_due(Some(10), 0, None, day));
        assert!(daily_due(Some(10), 0, None, day + 10));
        // A pull that went and could not attempt does not go again at once.
        assert!(!daily_due(Some(0), 0, Some(day), day + 1));
        assert!(daily_due(Some(0), 0, Some(day), 2 * day));
    }

    #[test]
    fn a_credential_source_is_keychain_unless_it_says_account_or_a_forge() {
        assert_eq!(credential_source_value(None), "keychain");
        assert_eq!(
            credential_source_value(Some("account".to_owned())),
            "account"
        );
        assert_eq!(
            credential_source_value(Some("forge:github".to_owned())),
            "forge:github"
        );
        assert_eq!(credential_source_value(Some("junk".to_owned())), "keychain");
    }

    /// "Use my account" binds the row to the account configured now; with
    /// none there is nothing to bind to, and the choice is refused rather
    /// than stored unbound.
    #[test]
    fn choosing_the_account_binds_it_and_needs_one() {
        assert!(matches!(
            parse_source("keychain", Some("acme".to_owned()), None),
            Ok((None, None))
        ));
        assert!(matches!(
            parse_source("account", Some("acme".to_owned()), None),
            Ok((Some(source), Some(id))) if source == "account" && id == "acme"
        ));
        assert!(parse_source("account", None, None).is_err());
        assert!(parse_source("Account", Some("acme".to_owned()), None).is_err());
    }

    /// A drive may sign in with a repository source this device has, and
    /// needs no account for it; a model provider never takes one.
    #[test]
    fn a_forge_source_is_for_drives_and_must_exist() {
        let github = ForgeSource {
            id: "github".to_owned(),
            kind: forges::ForgeKind::Github,
            name: "GitHub".to_owned(),
            web_base: "https://github.com".to_owned(),
            api_base: "https://api.github.com".to_owned(),
            client_id: Some("Iv1.test".to_owned()),
            via: forges::TokenVia::DeviceFlow,
        };
        let sources = [github];
        assert!(matches!(
            parse_source("forge:github", None, Some(&sources)),
            Ok((Some(source), None)) if source == "forge:github"
        ));
        assert!(parse_source("forge:gitlab", None, Some(&sources)).is_err());
        assert!(parse_source("forge:github", None, None).is_err());
    }

    #[test]
    fn only_keeper_setup_is_a_setup_link() {
        let setup = url::Url::parse("keeper://setup?d=abc").expect("url");
        let oauth = url::Url::parse("keeper://oauth/acme/callback?state=s").expect("url");
        let other = url::Url::parse("https://setup/?d=abc").expect("url");
        assert!(is_setup_link(&setup));
        assert!(!is_setup_link(&oauth));
        assert!(!is_setup_link(&other));
    }

    /// The account's callbacks and Matrix's go to separate registries, so a
    /// Matrix cancel never ends an account sign-in (and the reverse).
    #[test]
    fn account_callbacks_are_told_apart_from_matrix_ones() {
        for account in [
            "keeper://oauth/acme/callback?code=c&state=s",
            "keeper://oauth/acme/forge/callback?code=c&state=s",
            "keeper://oauth/callback/callback?state=s",
        ] {
            assert!(is_account_callback(account), "{account}");
        }
        for other in [
            "keeper://oauth/callback?code=c&state=s",
            "dev.tgorka.keeper:/oauth/callback?code=c&state=s",
            "keeper://oauth/callback",
            "keeper://setup?d=abc",
            "https://oauth/acme/callback?state=s",
            "not a url",
        ] {
            assert!(!is_account_callback(other), "{other}");
        }
    }

    /// A symlink is reported as not a regular file whether its target is
    /// inside the clone or not, so layout skips it instead of planning a file
    /// the repository would refuse forever.
    #[cfg(unix)]
    #[test]
    fn a_symlink_or_directory_is_not_a_regular_file() {
        let root = tree("nonregular");
        std::os::unix::fs::symlink(
            root.join("tgorka/user.toml"),
            root.join("tgorka/keeper.toml"),
        )
        .expect("symlink");
        let files = WorktreeFiles(&root);
        assert!(files.is_non_regular("tgorka/keeper.toml"));
        assert!(files.is_non_regular("tgorka/devices"));
        assert!(!files.is_non_regular("tgorka/user.toml"));
        assert!(!files.is_non_regular("tgorka/keeper.mac.toml"));
        assert!(!files.is_non_regular("../tgorka/keeper.toml"));
        std::fs::remove_dir_all(&root).ok();
    }

    fn signed_in(sub: &str) -> Identity {
        Identity {
            iss: "https://id.acme.dev".to_owned(),
            sub: sub.to_owned(),
            login: "tgorka".to_owned(),
            display_name: "Tomasz".to_owned(),
            email: None,
            roles: Vec::new(),
        }
    }

    /// An `oauth`-mode descriptor: core's own fixture (descriptor.rs,
    /// spec §2.5 A).
    const FORGE: &str = r#"{
        "version": 1,
        "id": "acme",
        "name": "Acme",
        "auth": {
            "issuer": "https://id.acme.dev",
            "client_id": "283746519283746519@keeper",
            "extra_scopes": ["urn:zitadel:iam:org:projects:roles"],
            "trusted_audiences": ["283746519283746001"],
            "roles_claim": "urn:zitadel:iam:org:project:283746519283746001:roles",
            "required_role": "keeper"
        },
        "config": {
            "url": "https://git.acme.dev/git/people/keeper-config.git",
            "api_base": "https://git.acme.dev/git/api/v1",
            "identity_field": "zitadel_id",
            "auth": {
                "mode": "oauth",
                "issuer": "https://git.acme.dev/git",
                "client_id": "6f1c2a8e",
                "scope": "openid profile read:user write:repository",
                "signin_url": "https://git.acme.dev/git/user/oauth2/acme-id?redirect_to={authorize_path_and_query}"
            }
        }
    }"#;

    /// A test platform backed by a temporary data directory.
    struct Keychain {
        data_dir: PathBuf,
    }

    impl Platform for Keychain {
        fn data_dir(&self) -> Result<PathBuf, CoreError> {
            Ok(self.data_dir.clone())
        }
        fn keychain_set(&self, _key: &str, _value: &str) -> Result<(), CoreError> {
            Ok(())
        }
        fn keychain_get(&self, _key: &str) -> Result<Option<String>, CoreError> {
            Ok(None)
        }
        fn keychain_delete(&self, _key: &str) -> Result<(), CoreError> {
            Ok(())
        }
        fn open_url(&self, _url: &str) -> Result<(), CoreError> {
            Ok(())
        }
        fn notify(
            &self,
            _title: &str,
            _body: &str,
            _target: &keeper_core::vm::NotifyTarget,
        ) -> Result<(), CoreError> {
            Ok(())
        }
        fn sidecar_path(&self, _name: &str) -> Result<PathBuf, CoreError> {
            Err(CoreError::Unsupported("no sidecar in tests".to_owned()))
        }
        fn exclude_from_backup(&self, _path: &Path) -> Result<(), CoreError> {
            Ok(())
        }
        fn set_badge_count(&self, _count: Option<u32>) -> Result<(), CoreError> {
            Ok(())
        }
    }

    #[tokio::test]
    async fn account_sync_never_reaches_the_config_repository() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
        listener.set_nonblocking(true).expect("nonblocking");
        let addr = listener.local_addr().expect("local_addr");

        let data_dir =
            std::env::temp_dir().join(format!("keeper-account-ipc-no-repo-{}", ulid::Ulid::new()));
        std::fs::create_dir_all(&data_dir).expect("data_dir");

        let mut d = descriptor::parse_json(FORGE).expect("descriptor");
        d.config.url = format!("http://127.0.0.1:{}/settings.git", addr.port());
        let id = d.id.clone();

        {
            let mut inner = lock(&RUNTIME.inner);
            *inner = Inner {
                descriptor: Some(d),
                identity: Some(signed_in("s-1")),
                ..Inner::default()
            };
        }

        let platform: Arc<dyn Platform> = Arc::new(Keychain {
            data_dir: data_dir.clone(),
        });
        let flows = Arc::new(OAuthFlowRegistry::new());
        let _ = converge(platform, flows, false).await;

        assert!(
            matches!(listener.accept(), Err(err) if err.kind() == std::io::ErrorKind::WouldBlock),
            "converge must not connect to the config repository"
        );
        assert!(
            !clone_dir(&data_dir, &id).exists(),
            "converge must not create the clone directory"
        );

        *lock(&RUNTIME.inner) = Inner::default();
        std::fs::remove_dir_all(&data_dir).ok();
    }

    /// An `oauth` account once needed its repository connected; that leg
    /// ended with git sync (121.4), and nothing connects a forge any more. A
    /// signed-in account with no forge token is in sync, never stuck at
    /// "Reconnect the repository".
    #[test]
    fn an_oauth_account_without_a_forge_token_is_up_to_date() {
        let inner = Inner {
            descriptor: Some(descriptor::parse_json(FORGE).expect("descriptor")),
            identity: Some(signed_in("s-1")),
            last_synced_ms: Some(now_ms()),
            ..Inner::default()
        };
        let vm = state::vm(&facts(&inner));
        assert_eq!(
            (vm.state, vm.problem),
            (state::AccountStateVm::Ready, false),
            "{:?}",
            vm.sentence
        );
    }

    /// Git drives cannot be added any more, so the account offers none: the
    /// offers on the wire are model providers and Matrix accounts only.
    #[test]
    fn the_account_offers_no_drives() {
        let inner = Inner {
            descriptor: Some(descriptor::parse_json(FORGE).expect("descriptor")),
            identity: Some(signed_in("s-1")),
            ..Inner::default()
        };
        let offers = serde_json::to_value(state::vm(&facts(&inner)).offers).expect("json");
        let mut keys: Vec<&str> = offers
            .as_object()
            .expect("an object")
            .keys()
            .map(String::as_str)
            .collect();
        keys.sort_unstable();
        assert_eq!(keys, ["matrix", "providers"]);
    }

    /// `restore` runs only on a catalog whose drive list is known. With git
    /// drives gone there is no engine to ask, so the catalog must say "known,
    /// and empty" — else no device restores its roles, providers or Matrix
    /// accounts again.
    #[test]
    fn the_settings_catalog_knows_there_are_no_git_drives_so_restore_runs() {
        let data_dir =
            std::env::temp_dir().join(format!("keeper-account-ipc-catalog-{}", ulid::Ulid::new()));
        std::fs::create_dir_all(&data_dir).expect("data_dir");
        let platform = Keychain {
            data_dir: data_dir.clone(),
        };
        let catalog =
            account_settings::catalog(&platform, &data_dir, "acct").expect("the catalog reads");
        assert!(catalog.drives_known, "restore would return early");
        assert!(catalog.drives.is_empty());
        std::fs::remove_dir_all(&data_dir).ok();
    }

    fn clone_of(user_sub: &str) -> PathBuf {
        let clone =
            std::env::temp_dir().join(format!("keeper-account-ipc-rename-{}", ulid::Ulid::new()));
        std::fs::create_dir_all(clone.join(".git")).expect(".git");
        std::fs::create_dir_all(clone.join("tgorka/devices")).expect("devices");
        std::fs::write(
            clone.join("tgorka/user.toml"),
            format!("login = \"tgorka\"\nzitadel_id = \"{user_sub}\"\n"),
        )
        .expect("user.toml");
        for rel in [
            "tgorka/devices/work-mac.toml",
            "tgorka/settings.work-mac.toml",
            "tgorka/device.work-mac.toml",
        ] {
            std::fs::write(clone.join(rel), rel).expect("device file");
        }
        clone
    }

    /// A rename reaches no repository any more, but this device's own files
    /// in the clone follow it: its settings and its one-time move read them
    /// by the new name.
    #[test]
    fn a_rename_moves_this_devices_files_in_the_clone() {
        let d = descriptor::parse_json(FORGE).expect("descriptor");
        let clone = clone_of("sub-1");
        rename_in_clone(&clone, &d, &signed_in("sub-1"), "work-mac", "studio").expect("renamed");
        for (from, to) in [
            ("tgorka/devices/work-mac.toml", "tgorka/devices/studio.toml"),
            (
                "tgorka/settings.work-mac.toml",
                "tgorka/settings.studio.toml",
            ),
            ("tgorka/device.work-mac.toml", "tgorka/device.studio.toml"),
        ] {
            assert!(!clone.join(from).exists(), "{from} stayed");
            assert_eq!(
                std::fs::read_to_string(clone.join(to)).expect("moved"),
                from,
                "{to} carries {from}'s bytes"
            );
        }
        std::fs::remove_dir_all(&clone).ok();
    }

    /// Someone else's directory is never rearranged.
    #[test]
    fn a_rename_refuses_a_directory_that_is_not_this_persons() {
        let d = descriptor::parse_json(FORGE).expect("descriptor");
        let clone = clone_of("someone-else");
        assert!(rename_in_clone(&clone, &d, &signed_in("sub-1"), "work-mac", "studio").is_err());
        assert!(clone.join("tgorka/settings.work-mac.toml").exists());
        std::fs::remove_dir_all(&clone).ok();
    }

    /// Templates arriving long after sign-in wake the `Hq::changes()` watcher
    /// and seed without a restart or waiting for the daily tick.
    #[tokio::test]
    async fn delayed_templates_trigger_seeding_on_hq_changes_without_restart() {
        use keeper_ports::{Replica, Unit};
        use keeper_settings::seed::{self, SeedOutcome, SETTINGS};
        use keeper_settings::{Settings, Table};
        use keeper_testkit::hub::Hub;
        use serde_json::{Map, Value};
        use std::sync::atomic::AtomicUsize;

        let dir = tempfile::tempdir().expect("tempdir");
        let data_dir = dir.path().to_path_buf();
        crate::account_move::mark_pending(&data_dir, "acct");

        let org = Hub::new();
        let mut row = Map::new();
        row.insert("key".to_owned(), Value::String(SETTINGS.to_owned()));
        row.insert("dir".to_owned(), Value::String("alpha".to_owned()));
        row.insert(
            "value".to_owned(),
            Value::String(
                serde_json::to_string("[settings]\n\"notify.dnd_global\" = true\n")
                    .expect("encode json"),
            ),
        );
        row.insert("value_blob".to_owned(), Value::Null);
        row.insert("revision".to_owned(), Value::from(1));
        row.insert("issuer".to_owned(), Value::String("admin".to_owned()));
        row.insert("updated_at_ms".to_owned(), Value::from(1_000));
        org.put("config_values", row);

        let (_org_src, org_rep) = org.source("alpha", "ana", "desk.1");
        org_rep.subscribe(Unit::of("dir", "alpha")).expect("sub");
        // Not pulled yet at sign-in time.

        let personal = Hub::new();
        let (personal_src, personal_rep) = personal.owner_source("beta", "ana", "desk.1");
        Replica::sync_now(personal_rep.as_ref());
        let settings = Arc::new(Settings::linked(personal_src, "01DEV".to_owned()));

        let (tx, rx) = tokio::sync::watch::channel(0u64);
        let ticks = Arc::new(AtomicUsize::new(0));
        let (done_tx, done_rx) = tokio::sync::oneshot::channel();
        let done_tx = Arc::new(Mutex::new(Some(done_tx)));

        let watcher = tokio::spawn({
            let data_dir = data_dir.clone();
            let settings = Arc::clone(&settings);
            let org_rep = Arc::clone(&org_rep);
            let ticks = Arc::clone(&ticks);
            let done_tx = Arc::clone(&done_tx);
            async move {
                drive_hq_seed_watch(rx, std::time::Duration::ZERO, || {
                    let data_dir = data_dir.clone();
                    let settings = Arc::clone(&settings);
                    let org_rep = Arc::clone(&org_rep);
                    let ticks = Arc::clone(&ticks);
                    let done_tx = Arc::clone(&done_tx);
                    async move {
                        ticks.fetch_add(1, Ordering::SeqCst);
                        let table = crate::account_settings::RecordTable {
                            data_dir: &data_dir,
                        };
                        let catalog = settings_sync::Catalog::default();
                        let tr = crate::account_settings::RecordCatalog(&catalog);
                        if let Ok(SeedOutcome::Seeded(_)) = seed::seed_once(
                            &settings,
                            Some((org_rep.as_ref(), "alpha")),
                            &table,
                            &tr,
                            "acct",
                            "desktop",
                            3_600_000,
                        ) {
                            if let Some(tx) = lock(&done_tx).take() {
                                let _ = tx.send(());
                            }
                        }
                    }
                })
                .await;
            }
        });

        // Wait for the initial pass while templates are still not pulled.
        tokio::task::yield_now().await;
        assert!(!crate::account_move::has_seeded(&data_dir, "acct"));

        // Templates arrive later and Hq::changes ticks.
        Replica::sync_now(org_rep.as_ref());
        tx.send_replace(1);

        tokio::time::timeout(std::time::Duration::from_secs(2), done_rx)
            .await
            .expect("seeded on Hq::changes tick without restart")
            .expect("signal delivered");

        drop(tx);
        let _ = watcher.await;

        let table = crate::account_settings::RecordTable {
            data_dir: &data_dir,
        };
        assert!(crate::account_move::has_seeded(&data_dir, "acct"));
        assert_eq!(table.get("notify.dnd_global").as_deref(), Some("1"));
        assert!(ticks.load(Ordering::SeqCst) >= 2);
    }
}
