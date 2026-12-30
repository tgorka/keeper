//! Shell call sites of `keeper_hq_client` (AD-418, AD-422, AD-424): the
//! process's one [`Hq`], started once the settings layers are installed and
//! reconciled whenever a setting or a settings layer changes, its commands,
//! the pairing link a scanned QR opens, and the Agents window's streams.
//! Every decision — the address grammar, the pairing, which databases sync,
//! the list, its order and attention, every sentence — is core's; this holds
//! it and streams what it answers.

use std::collections::HashMap;
use std::sync::{Arc, LazyLock, Mutex, OnceLock, PoisonError};

use crate::authors::{Person, Who};
use crate::ipc::binary_body::BinaryBody;
use keeper_accounts::DomainsVm;
use keeper_core::vm::{IpcError, IpcErrorCode, VoiceAgentTargetVm};
use keeper_hq_client::approvals::{AgentApprovalVm, AgentDecisionOutcomeVm, ShownApprovalVm};
use keeper_hq_client::default_agent::DefaultAgentVm;
use keeper_hq_client::grants::{AgentGrantsVm, AlwaysAllow};
use keeper_hq_client::home;
use keeper_hq_client::instances::AgentInstancesVm;
use keeper_hq_client::live::{AgentViewPrefsPatch, AgentViewPrefsVm};
use keeper_hq_client::members::AgentSessionMembersVm;
use keeper_hq_client::push::PushTarget;
use keeper_hq_client::routes::HttpRoutes;
use keeper_hq_client::send::{AgentFocus, AgentNoteCaret};
use keeper_hq_client::sessions::{
    diff, AgentChoiceVm, AgentDefaultSessionVm, AgentNoteSessionVm, AgentSessionRef,
    AgentSessionsBatch, AgentSessionsOp,
};
use keeper_hq_client::signin::OrgAccount;
use keeper_hq_client::spoken::{FollowSlot, SpokenStep};
use keeper_hq_client::timeline::AgentSessionViewVm;
use keeper_hq_client::vm::{HqEnrolmentVm, HqHolderVm, HqPairCodeVm, HqPhase, HqStatusVm};
use keeper_hq_client::{Hq, HqError};
use keeper_replica::SyncularOpener;
use keeper_settings::home::HomeVm;
use tauri::async_runtime::JoinHandle;
use tauri::ipc::Channel;
use tauri::{Emitter, Manager};
use tokio::sync::watch;

/// The event a pairing link raises, so the window opens Settings on it.
pub const PAIR_OFFER_EVENT: &str = "hq-pair-offer";

/// Raised whenever the personal drive's `settings/keeper.toml` layer changes,
/// so an open Settings surface refreshes live.
pub const CONFIG_LAYERS_CHANGED_EVENT: &str = "config-layers-changed";

/// The process's agents server service, set once by [`init`].
static HQ: OnceLock<Arc<Hq>> = OnceLock::new();

/// Raised once [`HQ`] is set: what a stream that outlives its absence
/// ([`home_subscribe`]) waits for.
static HQ_SET: LazyLock<watch::Sender<bool>> = LazyLock::new(|| watch::channel(false).0);

/// Make `built` the process's service, once; `false` when there was one.
fn set(built: &Arc<Hq>) -> bool {
    let set = HQ.set(Arc::clone(built)).is_ok();
    HQ_SET.send_replace(true);
    set
}

/// Makes `built` the service of a test's process, as [`ensure`] does the window's.
#[cfg(test)]
pub(crate) fn serve_for_test(built: &Arc<Hq>) {
    assert!(set(built), "one service a process");
}

/// A command's answer, byte-for-byte as the webview reads it: what this
/// process's own `Hq` answered (embedded), or what keeperd's answered over
/// the pair (daemon mode, story E05 S2), as the JSON it sent. Untagged, so
/// both serialize as the bare value.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
#[serde(untagged)]
#[cfg_attr(not(any(target_os = "macos", target_os = "linux")), allow(dead_code))]
pub enum Relayed<T> {
    Here(T),
    Pair(serde_json::Value),
}

/// What pairing a code answers in daemon mode (story E05 S2, D-4): the
/// pairing's record is keeper-core's own keychain item and its writer
/// writes `keeper.db`, so a device pairs while keeper's background service
/// is off.
pub(crate) const PAIR_IN_DAEMON_MODE: &str = "Pair this device while keeper's background \
     service is off (Settings › Agents › Local socket › Daemon mode), then turn it back on.";

/// [`PAIR_IN_DAEMON_MODE`] as the webview's error: not supported, not
/// retriable; nothing is written.
pub(crate) fn pair_refusal() -> IpcError {
    IpcError {
        code: IpcErrorCode::Unsupported,
        message: PAIR_IN_DAEMON_MODE.to_owned(),
        account_id: None,
        retriable: false,
    }
}

/// In daemon mode, after keeperd stored a setting the agents server reads
/// (D-3), the window keeps its own `keeper.db` copy the same, so embedded
/// mode agrees: `write` over the window's data directory. A failure is a
/// WARN line; keeperd's value stands (no attach changes keeperd's
/// `wire/state.db`), and embedded mode reads the older copy until the
/// setting is changed again.
#[cfg(any(target_os = "macos", target_os = "linux"))]
fn keep_here(what: &str, write: impl FnOnce(&std::path::Path) -> Result<(), String>) {
    let written = keeper_core::platform::Platform::data_dir(&crate::ipc::DesktopPlatform)
        .map_err(|error| error.to_string())
        .and_then(|dir| write(&dir));
    if let Err(error) = written {
        tracing::warn!(%error, what, "the window's own copy of an agents setting was not written");
    }
}

/// What an Hq-backed feature of keeper's window answers in daemon mode
/// (story E05 S1, D-1): `keeperd` owns the agents server — the replicas,
/// their sync and the device credential — and the window builds none, so
/// a feature not yet re-routed through the Core API refuses with this
/// sentence.
pub(crate) const DAEMON_REFUSAL: &str =
    "Not available while keeper runs as a background service (daemon mode).";

/// Whether this process builds keeper-core's `Hq`: the embedded app does
/// (under `keeper.lock`); keeper's window attached to `keeperd`
/// (`is_shell`) never does (INV-1: one owner of `hq/`).
pub(crate) fn builds_here(is_shell: bool) -> bool {
    !is_shell
}

/// Whether this process is keeper's window attached to `keeperd`.
pub(crate) fn in_daemon_mode() -> bool {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    {
        crate::shell_mode::is_shell()
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        false
    }
}

/// [`DAEMON_REFUSAL`] as the webview's error: not supported here, not
/// retriable.
pub(crate) fn daemon_refusal() -> IpcError {
    IpcError {
        code: IpcErrorCode::Unsupported,
        message: DAEMON_REFUSAL.to_owned(),
        account_id: None,
        retriable: false,
    }
}

/// The service, or why there is none: [`DAEMON_REFUSAL`] in daemon mode,
/// else "not started yet" (retriable).
pub(crate) fn require() -> Result<Arc<Hq>, IpcError> {
    hq().map(Arc::clone)
}

/// [`require`]'s refusal as a sentence, for a caller that answers in
/// words (a protocol handler, an approval card).
pub(crate) fn unavailable_sentence() -> &'static str {
    if in_daemon_mode() {
        DAEMON_REFUSAL
    } else {
        "the agents server is not started yet"
    }
}

/// [`unavailable_sentence`] as a view shows it, capitalised (the Graph
/// view, macOS only).
#[cfg(target_os = "macos")]
pub(crate) fn unavailable_sentence_shown() -> &'static str {
    if in_daemon_mode() {
        DAEMON_REFUSAL
    } else {
        "The agents server is not started yet."
    }
}

/// What a byte scheme over the agents server answers with none here: `404`
/// (the webview's retry affordance). Daemon mode never comes here: its
/// `keeper-hq-blob://` and `keeper-hq-file://` ask keeperd (0.14.1 S1).
pub(crate) fn protocol_refusal() -> tauri::http::Response<Vec<u8>> {
    crate::media_protocol::not_found()
}

/// Whether the service's start has finished (its replicas opened, or the
/// start failed): until then a Core API call waiting for keeper's first
/// binding to this device's domains keeps waiting (`keeper_daemon::Shell::hq_ready`).
static STARTED: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Whether the service's start has finished.
pub(crate) fn started() -> bool {
    STARTED.load(std::sync::atomic::Ordering::Acquire)
}

/// The start has finished, opened or not: say so, and wake the core's
/// binding so it binds what the start opened and settles its wait.
fn start_finished() {
    STARTED.store(true, std::sync::atomic::Ordering::Release);
    if let Some(core) = crate::shell_registry::started_core() {
        core.nudge();
    }
}

/// A live stream: its task, and the session it holds open, if any.
struct Stream {
    task: JoinHandle<()>,
    session: Option<AgentSessionRef>,
}

/// The live subscriptions, so an unmounting webview can end its own.
static SUBSCRIPTIONS: LazyLock<Mutex<HashMap<String, Stream>>> = LazyLock::new(Mutex::default);

/// Start a stream under a new id and keep it. The map is held while it
/// starts, so a stream that ends itself at once (`end(&id)`) finds itself.
pub(crate) fn keep(
    session: Option<AgentSessionRef>,
    start: impl FnOnce(String) -> JoinHandle<()>,
) -> String {
    let id = ulid::Ulid::new().to_string();
    let mut streams = SUBSCRIPTIONS.lock().unwrap_or_else(PoisonError::into_inner);
    let task = start(id.clone());
    streams.insert(id.clone(), Stream { task, session });
    id
}

/// End a stream by id; an unknown id is a no-op. A session it held open is
/// let go.
pub(crate) fn end(subscription_id: &str) {
    let stream = SUBSCRIPTIONS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .remove(subscription_id);
    if let Some(stream) = stream {
        stream.task.abort();
        if let (Some(session), Some(hq)) = (stream.session, HQ.get()) {
            hq.close_session(&session);
        }
    }
}

/// The push target the shell asked for before the service existed.
static PUSH_TARGET: Mutex<Option<Option<PushTarget>>> = Mutex::new(None);

/// Build the service and open what this device holds. Called from setup
/// after the settings layers are installed, so `agents.server_url` is read
/// through them. keeper's window in daemon mode builds nothing
/// ([`builds_here`]): `keeperd` holds the agents server; the start is marked
/// finished at once, so nothing waits for one.
pub fn init(app: &tauri::App) {
    if !builds_here(in_daemon_mode()) {
        init_shell();
        return;
    }
    ensure(app.handle());
}

/// keeper's window in daemon mode: no agents server is built here; its
/// start is marked finished, so nothing waits for one.
pub fn init_shell() {
    tracing::info!("keeper's background service holds the agents server; the window builds none");
    STARTED.store(true, std::sync::atomic::Ordering::Release);
}

/// Story S2: generation-checked live consent policy reconciling any
/// persisted `settings_owner` registration (explicit or window-held,
/// completed or pending) BEFORE the replica owner thread starts or sends
/// any pull round. The unit stays where the account's own sync works
/// ([`crate::account_ipc::settings_sync_here`]), as it did before the preview.
/// Elsewhere it goes whenever this device is locked, not explicitly opted in,
/// or signed in as a different OIDC principal than the consenting one or
/// the active agents-server pairing.
pub(crate) struct EmbeddedConsentPolicy {
    platform: Arc<dyn keeper_core::platform::Platform>,
    /// The service whose replicas ask; empty until it is built.
    hq: Arc<OnceLock<std::sync::Weak<Hq>>>,
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    arrivals: keeper_daemon::arrivals_here::Watch,
}

impl EmbeddedConsentPolicy {
    pub(crate) fn new(
        platform: Arc<dyn keeper_core::platform::Platform>,
        hq: Arc<OnceLock<std::sync::Weak<Hq>>>,
    ) -> Self {
        Self {
            platform,
            hq,
            #[cfg(any(target_os = "macos", target_os = "linux"))]
            arrivals: keeper_daemon::arrivals_here::Watch::default(),
        }
    }
}

impl keeper_replica::UnitExclusionPolicy for EmbeddedConsentPolicy {
    fn generation(&self) -> u64 {
        let hq_gen = self
            .hq
            .get()
            .and_then(std::sync::Weak::upgrade)
            .map_or(0, |hq| hq.pairing_generation());
        crate::account_ipc::preview_consent_generation()
            .wrapping_add(keeper_keyed::generation())
            .wrapping_add(crate::account_ipc::account_generation())
            .wrapping_add(hq_gen)
    }
    fn may_work_now(&self) -> bool {
        self.platform
            .data_dir()
            .ok()
            .is_some_and(|dir| crate::ipc::state::may_work_now(&dir))
    }
    fn excluded_scope_keys(&self) -> Vec<String> {
        let allowed = self.platform.data_dir().ok().is_some_and(|dir| {
            if !crate::ipc::state::may_work_now(&dir) {
                return false;
            }
            let service = self.hq.get().and_then(std::sync::Weak::upgrade);
            if service
                .as_ref()
                .is_some_and(|hq| crate::account_ipc::settings_sync_here(hq))
            {
                return true;
            }
            // What arrives is transcribed here by the same records, whatever the
            // person said of the preview. Before the one look at what an older keeper
            // did nothing is excluded, whoever is signed in: it would be gone.
            #[cfg(any(target_os = "macos", target_os = "linux"))]
            let kept = self.arrivals.kept(|| crate::wire::arrivals_here(&dir));
            #[cfg(any(target_os = "macos", target_os = "linux"))]
            if kept == Some(keeper_daemon::arrivals_here::Kept::NotYet) {
                return true;
            }
            // Who is signed in is asked of the secret store: not where nothing turns
            // on it.
            #[cfg(any(target_os = "macos", target_os = "linux"))]
            let listed = kept.filter(keeper_daemon::arrivals_here::Kept::needs_records);
            #[cfg(any(target_os = "macos", target_os = "linux"))]
            if listed.is_none()
                && !matches!(crate::account_move::preview_opt_in_decision(&dir), Ok(Some(said)) if said == "1")
            {
                return false;
            }
            let Some(hq) = service else {
                return false;
            };
            let Ok(principal) = crate::account_ipc::current_preview_principal_readonly(
                self.platform.as_ref(),
                &dir,
            ) else {
                return false;
            };
            #[cfg(any(target_os = "macos", target_os = "linux"))]
            if listed.is_some_and(|kept| {
                let subject = crate::account_ipc::arrivals_subject(&principal, Some(&hq));
                kept.may_hold_records(subject.as_deref())
            }) {
                return true;
            }
            crate::account_ipc::embedded_effective_opt_in(&dir, &principal, Some(&hq))
                .unwrap_or(false)
        });
        if allowed {
            Vec::new()
        } else {
            vec!["settings_owner".to_owned()]
        }
    }
}

/// The service, built and started now if it is not yet: setup's, or — on
/// the iPhone, when an action on a notification launched keeper in the
/// background and no setup runs — the only thing that launch opens. Either
/// way the settings layers are installed first
/// ([`crate::install_settings_layers`], a no-op after setup's), so
/// `agents.server_url` is the effective setting — a file's address, never a
/// stored one it shadows — and not the SQLite row alone (R1066K-03).
pub fn ensure(app: &tauri::AppHandle) -> Arc<Hq> {
    if let Some(hq) = HQ.get() {
        return Arc::clone(hq);
    }
    let platform = Arc::clone(&app.state::<crate::ipc::AppState>().platform);
    crate::install_settings_layers(platform.as_ref());
    // The account's sign-in enrols this device (109.6); core decides when
    // and to which server, the shell only names the account and its client.
    let sign_in = Arc::new(OrgAccount::new(
        Arc::clone(&platform),
        crate::account_ipc::descriptor,
        || crate::account_ipc::http().cloned(),
    ));
    // This device's names, read at each pairing, sign-in and restart
    // (R-HQ-94 and amendment 2 (4)).
    let host_platform = Arc::clone(&platform);
    let models_platform = Arc::clone(&platform);
    let opt_in_platform = Arc::clone(&platform);
    let policy_hq: Arc<OnceLock<std::sync::Weak<Hq>>> = Arc::new(OnceLock::new());
    let policy_hq_for_policy = Arc::clone(&policy_hq);
    let opener = SyncularOpener::with_exclusion_policy(Arc::new(EmbeddedConsentPolicy::new(
        opt_in_platform,
        policy_hq_for_policy,
    )))
    .before_link(Arc::new(keeper_daemon::before_link::LastWords));
    let gate_platform = Arc::clone(&platform);
    let hq = Hq::new(
        platform,
        Arc::new(opener),
        Arc::new(HttpRoutes::new()),
        sign_in,
        "keeper".to_owned(),
        move || crate::account_ipc::device_hosts(host_platform.as_ref()),
    );
    let _ = policy_hq.set(Arc::downgrade(&hq));
    // Guard scheduled/silent attestation and pairing persistence when this
    // device's protected store is locked (Round 10, P1 #3).
    hq.set_may_work_now(Arc::new(move || {
        gate_platform
            .data_dir()
            .ok()
            .is_some_and(|dir| crate::ipc::state::may_work_now(&dir))
    }));
    if !set(&hq) {
        return HQ.get().map_or(hq, Arc::clone);
    }
    // A drive-write approval's card reads the file from the drive's domain
    // under the download grant (120.2).
    hq.set_card_files(Arc::new(crate::files_readonly_ipc::CardFiles));
    // Home 4.4: follow `settings/keeper.toml` on the person's personal drive
    // in embedded mode, applying changes live and notifying Settings.
    let ds_hq = Arc::clone(&hq);
    let ds_app = app.clone();
    tauri::async_runtime::spawn(keeper_hq_client::drive_settings::follow(
        ds_hq,
        crate::account_ipc::device_class(),
        std::sync::Arc::new(|hq, domain| crate::files_readonly_ipc::open(hq, domain, true)),
        std::sync::Arc::new(crate::files_readonly_ipc::open_here),
        move |_| {
            let _ = ds_app.emit(CONFIG_LAYERS_CHANGED_EVENT, ());
            std::future::ready(())
        },
        // As long as keeper runs.
        std::future::pending(),
    ));
    let started = Arc::clone(&hq);
    let pending = PUSH_TARGET
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .take();
    tauri::async_runtime::spawn(async move {
        if let Some(target) = pending {
            started.set_push_target(target);
        }
        if let Err(error) = started.start().await {
            tracing::warn!(%error, "the agents server could not be started");
            start_finished();
            return;
        }
        start_finished();
        // The models come from this server's general domain (story 121.3):
        // bring them up to date once its replicas are open.
        crate::transcribe_ipc::spawn_models_fetch(models_platform);
    });
    hq
}

/// Where the agents server's push reaction posts for this device (106.6):
/// the phone's push shell calls this with its gateway, token and app, or
/// `None` when the gateway is cleared. Kept until the service starts.
#[cfg(any(target_os = "ios", target_os = "android"))]
pub fn set_push_target(target: Option<PushTarget>) {
    match HQ.get() {
        Some(hq) => {
            let hq = Arc::clone(hq);
            tauri::async_runtime::spawn(async move { hq.set_push_target(target) });
        }
        None => {
            *PUSH_TARGET.lock().unwrap_or_else(PoisonError::into_inner) = Some(target);
        }
    }
}

/// Read and classify the agents item a push names (Android, where the push
/// reaches keeper itself).
#[cfg(target_os = "android")]
pub async fn read_pushed(
    pushed: &keeper_hq_client::push::PushedItem,
) -> Result<keeper_hq_client::push::HqClassified, String> {
    let hq = HQ
        .get()
        .cloned()
        .ok_or_else(|| "the agents server is not started yet".to_owned())?;
    hq.read_pushed(pushed).await
}

/// Write the decision an action on an agents item's notification sends,
/// within `budget`; the service is started first when this launch has none.
/// Blocking: never on the async workers.
#[cfg(any(target_os = "ios", target_os = "android"))]
pub fn decide_pushed(
    app: &tauri::AppHandle,
    decision: &keeper_hq_client::push::HqActionDecision,
    budget: std::time::Duration,
) -> Result<AgentDecisionOutcomeVm, String> {
    ensure(app)
        .decide_pushed(decision, budget)
        .map_err(|error| error.to_string())
}

/// The effective settings may have changed (a setting written, a settings
/// layer installed or cleared, a settings file pulled): follow
/// `agents.server_url` if it moved, and the view preference
/// (`agents.view_mode`). Before [`init`] there is
/// nothing to follow.
pub fn reconcile() {
    let Some(hq) = HQ.get().cloned() else {
        return;
    };
    tauri::async_runtime::spawn(async move {
        if let Err(error) = hq.reconcile().await {
            tracing::warn!(%error, "the agents server did not follow its setting");
        }
    });
}

/// The person signed in to the account here, or out, or set up another one:
/// whoever holds the agents server considers this device's sign-in now — this
/// process's own service ([`reconcile`]), or in daemon mode keeperd's, which
/// signs the device in from the same session and hears of it no other way
/// (D-102). The window says so at its attach too, for a word that was lost.
pub fn account_changed() {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    if in_daemon_mode() {
        tauri::async_runtime::spawn(async {
            let told = crate::relay::call("hq_account_changed", serde_json::json!({})).await;
            if let Err(error) = told {
                tracing::warn!(message = %error.message, "keeper's background service was not told that the account changed");
            }
        });
        return;
    }
    let Some(hq) = HQ.get().cloned() else {
        return;
    };
    tauri::async_runtime::spawn(async move {
        if let Err(error) = hq.reconcile().await {
            tracing::warn!(%error, "the agents server did not follow its setting");
        }
        // What waited for this sign-in goes on by itself.
        hq.look_again();
    });
}

/// How long keeper's end waits for what it has sent ([`settle_for_quit`]).
const SETTLE_WITHIN: std::time::Duration = std::time::Duration::from_secs(5);

/// keeper ends: what it has sent to sign the person or this device in is
/// answered and kept first, bounded, and nothing more is sent (D-102). A lost
/// answer costs a sign-in, or this device its place at the agents server.
pub fn settle_for_quit() {
    tauri::async_runtime::block_on(settle());
}

/// [`settle_for_quit`], for whoever ends keeper off its event loop.
pub(crate) async fn settle() {
    use keeper_core::org_account::session;

    let within = SETTLE_WITHIN;
    #[cfg(desktop)]
    let within = crate::quitting::left(within);
    let settled = if in_daemon_mode() {
        // The device's sign-in is keeperd's, which waits for its own.
        tokio::time::timeout(within, session::settle()).await
    } else {
        tokio::time::timeout(within, async {
            match service() {
                Some(hq) => hq.settle().await,
                None => session::settle().await,
            }
        })
        .await
    };
    if settled.is_err() {
        tracing::warn!("what keeper sent to sign in was not answered within the quit's bound; the person may have to sign in again");
    }
}

/// Keep [`crate::close_work`] told of who works here: the person whose domains this
/// device holds, on their server. In daemon mode keeperd knows, and the window asks it
/// again whenever its answer ends. Whom the disk remembers is read before this answers,
/// and so before any page is there.
pub(crate) fn follow_who(data_dir: std::path::PathBuf) {
    crate::kept_texts::begin(&data_dir);
    const AGAIN: std::time::Duration = std::time::Duration::from_secs(1);
    #[cfg(debug_assertions)]
    if let Some(told) = std::env::var_os("KEEPER_TEST_WHO") {
        // A debug build's seam (`keeperd/tests/shell_e2e/stop.rs`): whoever this file
        // names works here, by the credential in its last line; nobody does where it is
        // empty, and as long as it is not there nobody knows. It is read again and again.
        tauri::async_runtime::spawn(async move {
            loop {
                if let Ok(who) = std::fs::read_to_string(&told) {
                    let who = match who.rsplit_once('\n') {
                        Some((author, credential)) => Who::Person(Person {
                            author: author.to_owned(),
                            credential: credential.to_owned(),
                        }),
                        None => Who::Nobody,
                    };
                    crate::close_work::works_here(&data_dir, who);
                }
                tokio::time::sleep(AGAIN / 5).await;
            }
        });
        return;
    }
    if in_daemon_mode() {
        #[cfg(any(target_os = "macos", target_os = "linux"))]
        tauri::async_runtime::spawn(async move {
            loop {
                let dir = data_dir.clone();
                let told = move |status: serde_json::Value| {
                    match serde_json::from_value::<HqStatusVm>(status) {
                        Ok(status) => crate::close_work::works_here(&dir, who(&status)),
                        Err(error) => {
                            tracing::warn!(%error, "keeper's background service did not say who works here");
                        }
                    }
                    true
                };
                let _ = crate::relay::run("hq_status", serde_json::json!({}), told).await;
                tokio::time::sleep(AGAIN).await;
            }
        });
    } else {
        tauri::async_runtime::spawn(async move {
            let mut status = loop {
                match service() {
                    Some(hq) => break hq.status(),
                    None => tokio::time::sleep(AGAIN).await,
                }
            };
            loop {
                let now = who(&status.borrow_and_update());
                crate::close_work::works_here(&data_dir, now);
                if status.changed().await.is_err() {
                    return;
                }
            }
        });
    }
}

fn who(status: &HqStatusVm) -> Who {
    match &status.holder {
        None | Some(HqHolderVm::Failed) => Who::NotYet,
        Some(HqHolderVm::Nobody) => Who::Nobody,
        Some(HqHolderVm::Person {
            server,
            actor_id,
            client_id,
        }) => Who::Person(Person {
            author: crate::authors::author(server, actor_id),
            credential: client_id.clone(),
        }),
    }
}

/// The agents servers a request may still reach, for the egress list.
pub fn contacting() -> Vec<String> {
    HQ.get().map(|hq| hq.contacting()).unwrap_or_default()
}

/// The object stores the agents server announced for the databases this device holds (story 115.3).
pub fn stores() -> Vec<String> {
    HQ.get().map(|hq| hq.stores()).unwrap_or_default()
}

/// A `keeper://agents/pair` link opened this app (a scanned QR): Rust checks
/// it and keeps it; the window opens Settings, where the person confirms.
pub fn link_arrived(app: &tauri::AppHandle, link: &str) {
    let Some(hq) = HQ.get() else {
        tracing::warn!("a pairing link was not taken: {}", unavailable_sentence());
        return;
    };
    if let Err(error) = hq.offer_link(link) {
        tracing::info!(%error, "a pairing link was refused");
        return;
    }
    if let Err(error) = app.emit(PAIR_OFFER_EVENT, ()) {
        tracing::warn!(%error, "the pairing link could not be shown");
    }
    #[cfg(desktop)]
    crate::tray::show_main_window(app);
}

fn hq() -> Result<&'static Arc<Hq>, IpcError> {
    if in_daemon_mode() {
        return Err(daemon_refusal());
    }
    HQ.get().ok_or_else(|| IpcError {
        code: IpcErrorCode::Internal,
        message: "the agents server is not started yet".to_owned(),
        account_id: None,
        retriable: true,
    })
}

/// The service, once started: what the `keeper-hq-blob://` handler serves
/// through.
pub(crate) fn service() -> Option<Arc<Hq>> {
    HQ.get().cloned()
}

/// An hq refusal as the webview sees it: one still [`HqError::Arriving`] is
/// retriable — the caller asks again when the list or the status moves.
fn error(error: HqError) -> IpcError {
    let retriable = matches!(error, HqError::Arriving(_));
    IpcError {
        code: IpcErrorCode::Internal,
        message: error.to_string(),
        account_id: None,
        retriable,
    }
}

/// Stream the agents server's status — the databases, the devices, a pending
/// pairing link — at once, then every change.
#[tauri::command]
pub async fn hq_status_subscribe(
    channel: Channel<Relayed<HqStatusVm>>,
) -> Result<String, IpcError> {
    relayed_stream!("hq_status", serde_json::json!({}), channel);
    let service = hq()?;
    let mut status = service.status();
    let current = status.borrow_and_update().clone();
    if matches!(current.holder, Some(HqHolderVm::Failed)) {
        service.retry_failed();
    }
    if let Err(error) = channel.send(Relayed::Here(current)) {
        tracing::warn!(%error, "the agents server status subscription could not start");
    }
    let start = move |_: String| {
        tauri::async_runtime::spawn(async move {
            while status.changed().await.is_ok() {
                let current = status.borrow_and_update().clone();
                if channel.send(Relayed::Here(current)).is_err() {
                    return;
                }
            }
        })
    };
    Ok(keep(None, start))
}

/// End an [`hq_status_subscribe`] stream. An unknown id is a no-op.
#[tauri::command]
pub fn hq_status_unsubscribe(subscription_id: String) {
    end(&subscription_id);
}

/// Stream the person's domains (114.5) — each one's kind, name and people,
/// the ones left, and how current the view is — at once, then every change.
/// Rust decides all of it; this is a call site.
#[tauri::command]
pub async fn hq_domains_subscribe(
    channel: Channel<Relayed<DomainsVm>>,
) -> Result<String, IpcError> {
    relayed_stream!("hq_domains", serde_json::json!({}), channel);
    let mut domains = hq()?.domains();
    let current = domains.borrow_and_update().clone();
    if let Err(error) = channel.send(Relayed::Here(current)) {
        tracing::warn!(%error, "the domains subscription could not start");
    }
    let start = move |_: String| {
        tauri::async_runtime::spawn(async move {
            while domains.changed().await.is_ok() {
                let current = domains.borrow_and_update().clone();
                if channel.send(Relayed::Here(current)).is_err() {
                    return;
                }
            }
        })
    };
    Ok(keep(None, start))
}

/// End an [`hq_domains_subscribe`] stream. An unknown id is a no-op.
#[tauri::command]
pub fn hq_domains_unsubscribe(subscription_id: String) {
    end(&subscription_id);
}

/// Stream keeper's home — the channel, the features and the drives this
/// device resolves from the domains it holds — as soon as it is known, then
/// every change. Rust decides all of it; this is a call site.
#[tauri::command]
pub async fn home_subscribe(channel: Channel<Relayed<HomeVm>>) -> Result<String, IpcError> {
    relayed_stream!("home", serde_json::json!({}), channel);
    let start = move |id: String| {
        tauri::async_runtime::spawn(async move {
            follow_home(|home| channel.send(Relayed::Here(home.clone())).is_ok()).await;
            end(&id);
        })
    };
    Ok(keep(None, start))
}

/// Wait until the process's [`Hq`] is set, returning it as soon as it is.
/// Returns `None` only if the watch channel closes; in daemon mode `HQ_SET`
/// never fires so callers sleep without polling.
pub(crate) async fn wait_service() -> Option<Arc<Hq>> {
    let mut set = HQ_SET.subscribe();
    loop {
        if let Some(hq) = service() {
            return Some(hq);
        }
        if set.changed().await.is_err() {
            return None;
        }
    }
}

/// [`home_subscribe`]'s stream, until `send` answers `false`: from the moment
/// the service is there, for before it nothing is known.
pub(crate) async fn follow_home(send: impl FnMut(&HomeVm) -> bool) {
    let Some(hq) = wait_service().await else {
        return;
    };
    home::follow(hq, crate::account_ipc::device_class(), send).await;
}

/// End a [`home_subscribe`] stream. An unknown id is a no-op.
#[tauri::command]
pub fn home_unsubscribe(subscription_id: String) {
    end(&subscription_id);
}

/// Set `agents.server_url`: blank clears it; a refused address is returned
/// as its sentence and nothing is stored.
#[tauri::command]
pub async fn hq_server_set(url: String) -> Result<Relayed<HqStatusVm>, IpcError> {
    // Daemon mode (D-3): keeperd stores and follows it; then the window's
    // own `keeper.db` copy, so embedded mode agrees.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    if in_daemon_mode() {
        let status = crate::relay::call("hq_server_set", serde_json::json!({"url": url})).await?;
        keep_here("agents.server_url", |dir| {
            let server =
                keeper_ports::server::ServerUrl::parse(&url).map_err(|error| error.to_string())?;
            keeper_core::registry::set_agents_server_url(dir, server.as_ref())
                .map_err(|error| error.to_string())
        });
        // No mirror: keeperd stored the value itself, and the window's copy
        // may not have been written.
        return Ok(Relayed::Pair(status));
    }
    let status = hq()?.set_server(&url).await.map_err(error)?;
    mirror_server_url();
    // This device may hold a pairing with that server from before.
    crate::notify_permission::look();
    Ok(Relayed::Here(status))
}

/// Set the agents server a setup link named, unless this device has one by now
/// (it may have got one while the setup's sheet was open). Whether it was set.
pub(crate) async fn server_offered(
    server: &keeper_ports::server::ServerUrl,
) -> Result<bool, IpcError> {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    if in_daemon_mode() {
        let args = serde_json::json!({"url": server.as_str()});
        let set: bool = crate::relay::call_as("hq_server_offer", args).await?;
        if set {
            keep_here("agents.server_url", |dir| {
                keeper_core::registry::set_agents_server_url(dir, Some(server))
                    .map_err(|error| error.to_string())
            });
        }
        return Ok(set);
    }
    let set = hq()?.offer_server(server).await.map_err(error)?;
    if set {
        mirror_server_url();
    }
    Ok(set)
}

/// `agents.server_url` may have changed: `keeperd`'s mirror follows when
/// this is its window (KD/AD-18, story E02 S3, E02-REQ-31).
fn mirror_server_url() {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    crate::shell_mode::mirror_server_url();
}

/// Daemon mode: keeperd's held drives read again after it forgot or
/// revoked (a save also asks keeperd first; this keeps the window's lists
/// current at once).
#[cfg(any(target_os = "macos", target_os = "linux"))]
async fn held_left() {
    if let Err(error) = crate::files_drives::daemon::refresh_held().await {
        tracing::warn!(message = %error.message, "files: keeperd's held drives not read again");
    }
}

fn keyring_closed_forget_refusal() -> IpcError {
    IpcError {
        code: IpcErrorCode::Internal,
        message: "Your desktop keyring is closed, so keeper will not remove this server's \
                  copies until your keyring is unlocked."
            .to_owned(),
        account_id: None,
        retriable: true,
    }
}

fn keyring_closed_pair_refusal() -> IpcError {
    IpcError {
        code: IpcErrorCode::Internal,
        message: "Your desktop keyring is closed, so keeper cannot pair this device right now. \
                  Unlock your keyring first so keeper can read any existing pairing."
            .to_owned(),
        account_id: None,
        retriable: true,
    }
}

async fn hq_server_forget_embedded(
    data_dir: &std::path::Path,
    service: &Arc<Hq>,
) -> Result<HqStatusVm, IpcError> {
    if service.status().borrow().phase == HqPhase::KeyringClosed {
        return Err(keyring_closed_forget_refusal());
    }
    // The models come through this server's general domain (story 121.3).
    crate::org_models::interrupt();
    // Embedded / mobile: stop the opt-in follower under `RUNTIME.gate` +
    // `EMBEDDED_OPT_IN_GATE` and clear authoritative preview state (`"unset"`
    // tombstone in `wire/state.db` + delete `keeper.db` mirror keys)
    // BEFORE forgetting the server. Propagate any failure so
    // `hq_server_forget` never reports success while consent or binding
    // survives. The replicas go with the server, and what they hold.
    let service = Arc::clone(service);
    let status = crate::account_ipc::with_embedded_server_forget(data_dir, async move {
        service.forget().await.map_err(error)
    })
    .await?;
    mirror_server_url();
    Ok(status)
}

/// Forget the server: clear Story S2 preview consent/binding state, then
/// remove this device's copies of it and its pairing.
#[tauri::command]
pub async fn hq_server_forget(
    state: tauri::State<'_, crate::ipc::AppState>,
) -> Result<Relayed<HqStatusVm>, IpcError> {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    if in_daemon_mode() {
        // The models come through this server's general domain (story 121.3).
        crate::org_models::interrupt();
        // Forgetting keeps the address; keeperd's own store already holds it
        // and clears Story S2 preview state atomically under `opt_in_gate`.
        // Also serialize under `RUNTIME.gate` and bump the window's lifecycle
        // generation so any queued `account_settings_preview_opt_in` is
        // invalidated instead of restoring consent after forget (P0 #4).
        let status = crate::account_ipc::with_daemon_server_forget(async move {
            crate::relay::call("hq_server_forget", serde_json::json!({})).await
        })
        .await?;
        held_left().await;
        return Ok(Relayed::Pair(status));
    }
    let data_dir = state
        .platform
        .data_dir()
        .map_err(crate::ipc::to_ipc_error)?;
    let service = hq()?;
    hq_server_forget_embedded(&data_dir, service)
        .await
        .map(Relayed::Here)
}

/// A code (and its QR) another device of this person can redeem.
#[tauri::command]
pub async fn hq_pair_start() -> Result<Relayed<HqPairCodeVm>, IpcError> {
    relayed!("hq_pair_start", serde_json::json!({}));
    hq()?.pair_start().await.map_err(error).map(Relayed::Here)
}

async fn hq_pair_redeem_embedded(
    data_dir: &std::path::Path,
    service: &Arc<Hq>,
    code: String,
) -> Result<HqStatusVm, IpcError> {
    if service.status().borrow().phase == HqPhase::KeyringClosed {
        return Err(keyring_closed_pair_refusal());
    }
    let service = Arc::clone(service);
    // Invalidate any prior accountless/per-account Story S2 preview consent
    // and bump `account_gen` across manual QR re-pairing so replacing the
    // server or actor never inherits prior consent (Round 9, P0 #1).
    let paired = crate::account_ipc::with_embedded_pairing(data_dir, async move {
        service.pair_redeem(&code).await.map_err(error)
    })
    .await;
    // Also after a failure: the pairing may be kept, and what came after it not.
    crate::notify_permission::look();
    let status = paired?;
    mirror_server_url();
    Ok(status)
}

async fn hq_pair_redeem_with(
    data_dir: Result<std::path::PathBuf, IpcError>,
    code: String,
) -> Result<HqStatusVm, IpcError> {
    if in_daemon_mode() {
        return Err(pair_refusal());
    }
    let data_dir = data_dir?;
    let service = hq()?;
    hq_pair_redeem_embedded(&data_dir, service, code).await
}

/// Redeem a code, or a pairing link, typed or pasted on this device.
#[tauri::command]
pub async fn hq_pair_redeem(
    state: tauri::State<'_, crate::ipc::AppState>,
    code: String,
) -> Result<HqStatusVm, IpcError> {
    let data_dir = state
        .platform
        .data_dir()
        .map_err(crate::ipc::state::to_ipc_error);
    hq_pair_redeem_with(data_dir, code).await
}

async fn hq_pair_offer_accept_embedded(
    data_dir: &std::path::Path,
    service: &Arc<Hq>,
) -> Result<HqStatusVm, IpcError> {
    if service.status().borrow().phase == HqPhase::KeyringClosed {
        return Err(keyring_closed_pair_refusal());
    }
    let service = Arc::clone(service);
    let paired = crate::account_ipc::with_embedded_pairing(data_dir, async move {
        service.accept_offer().await.map_err(error)
    })
    .await;
    // Also after a failure: the pairing may be kept, and what came after it not.
    crate::notify_permission::look();
    let status = paired?;
    mirror_server_url();
    Ok(status)
}

async fn hq_pair_offer_accept_with(
    data_dir: Result<std::path::PathBuf, IpcError>,
) -> Result<HqStatusVm, IpcError> {
    if in_daemon_mode() {
        return Err(pair_refusal());
    }
    let data_dir = data_dir?;
    let service = hq()?;
    hq_pair_offer_accept_embedded(&data_dir, service).await
}

/// Pair with the server of the link a scanned QR opened.
#[tauri::command]
pub async fn hq_pair_offer_accept(
    state: tauri::State<'_, crate::ipc::AppState>,
) -> Result<HqStatusVm, IpcError> {
    let data_dir = state
        .platform
        .data_dir()
        .map_err(crate::ipc::state::to_ipc_error);
    hq_pair_offer_accept_with(data_dir).await
}

/// Forget the link a scanned QR opened.
#[tauri::command]
pub async fn hq_pair_offer_dismiss() -> Result<Relayed<()>, IpcError> {
    relayed!("hq_pair_offer_dismiss", serde_json::json!({}));
    hq()?.dismiss_offer();
    Ok(Relayed::Here(()))
}

/// Remove one of the person's devices from the server; the status after.
#[tauri::command]
pub async fn hq_device_revoke(client_id: String) -> Result<Relayed<HqStatusVm>, IpcError> {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    if in_daemon_mode() {
        let status = crate::relay::call(
            "hq_device_revoke",
            serde_json::json!({"client_id": client_id}),
        )
        .await?;
        held_left().await;
        return Ok(Relayed::Pair(status));
    }
    hq()?
        .revoke(&client_id)
        .await
        .map_err(error)
        .map(Relayed::Here)
}

/// The person's newest "new device" notices from their other devices
/// (S-ID-8): signed in, adopted, or paired with a code.
#[tauri::command]
pub async fn hq_enrolments() -> Result<Relayed<Vec<HqEnrolmentVm>>, IpcError> {
    relayed!("hq_enrolments", serde_json::json!({}));
    hq()?.enrolments().await.map_err(error).map(Relayed::Here)
}

/// Run a blocking core call off the async workers.
async fn blocking<T: Send + 'static>(
    call: impl FnOnce(Arc<Hq>) -> Result<T, HqError> + Send + 'static,
) -> Result<T, IpcError> {
    let hq = Arc::clone(hq()?);
    tauri::async_runtime::spawn_blocking(move || call(hq))
        .await
        .map_err(|join| IpcError {
            code: IpcErrorCode::Internal,
            message: join.to_string(),
            account_id: None,
            retriable: true,
        })?
        .map_err(error)
}

fn session(database: String, session_id: String) -> AgentSessionRef {
    AgentSessionRef {
        database,
        session_id,
    }
}

/// The drive, and the path from its root, of the note `note_id` of the
/// vault `vault_id` (109.28): the vault's synced folder's `_drive.toml` and
/// the note's vault-relative path, joined by
/// [`keeper_agent::surface::drive_of`] (AD-65) — never by string arithmetic
/// here. `None` when the folder declares no drive, or the note is not a file
/// of it. Blocking: it reads the folder.
fn note_drive(vault_id: &str, note_id: &str) -> Option<keeper_agent::surface::DriveRef> {
    let vault = crate::notes_vault::vault(vault_id)?;
    let path = crate::notes_vault::snapshot(vault_id)?
        .by_id(note_id)?
        .path
        .clone();
    let held = crate::files_drives::by_id(&vault.id)?;
    let drive = crate::files_drives::drive_folder(&held, crate::files_drives::opener(&held.domain));
    keeper_agent::surface::drive_of(&drive, &vault.config.subfolder, &path)
}

/// What a message sent from the Notes Assistant carries as
/// `metadata.focus` (109.28): the note's drive and path ([`note_drive`]) and
/// the editor's caret; none when the note is on no drive.
fn focus_of(caret: Option<&AgentNoteCaret>) -> Option<AgentFocus> {
    let caret = caret?;
    let note = note_drive(&caret.vault_id, &caret.note_id)?;
    AgentFocus::new(&note.drive, &note.path, &caret.text, caret.line)
}

/// Stream the Agents window's rows — every held database merged, read from
/// the replicas — as a reset, then the changes.
#[tauri::command]
pub async fn agents_sessions_subscribe(
    channel: Channel<Relayed<AgentSessionsBatch>>,
) -> Result<String, IpcError> {
    relayed_stream!("agents_sessions", serde_json::json!({}), channel);
    let hq = Arc::clone(hq()?);
    let mut changes = hq.changes();
    let start = move |_: String| {
        tauri::async_runtime::spawn(async move {
            let mut shown = Vec::new();
            let mut first = true;
            loop {
                let read = Arc::clone(&hq);
                let Ok(rows) = tauri::async_runtime::spawn_blocking(move || read.sessions()).await
                else {
                    return;
                };
                let ops = if first {
                    vec![AgentSessionsOp::Reset { rows: rows.clone() }]
                } else {
                    diff(&shown, &rows)
                };
                first = false;
                if !ops.is_empty() {
                    let total = u32::try_from(rows.len()).unwrap_or(u32::MAX);
                    if channel
                        .send(Relayed::Here(AgentSessionsBatch { ops, total }))
                        .is_err()
                    {
                        return;
                    }
                }
                shown = rows;
                if changes.changed().await.is_err() {
                    return;
                }
            }
        })
    };
    Ok(keep(None, start))
}

/// End an [`agents_sessions_subscribe`] stream.
#[tauri::command]
pub fn agents_sessions_unsubscribe(subscription_id: String) {
    end(&subscription_id);
}

/// Open a session: stream its view — messages, approvals, what is still
/// arriving — at once, then whole on every change.
#[tauri::command]
pub async fn agent_session_open(
    database: String,
    session_id: String,
    channel: Channel<Relayed<AgentSessionViewVm>>,
) -> Result<String, IpcError> {
    relayed_stream!(
        "agent_session",
        serde_json::json!({"database": database, "session_id": session_id}),
        channel
    );
    let hq = Arc::clone(hq()?);
    let key = session(database, session_id);
    hq.open_session(&key).map_err(error)?;
    let mut changes = hq.changes();
    let mut tails = hq.live_changes();
    let held = key.clone();
    let start = move |id: String| {
        tauri::async_runtime::spawn(async move {
            let mut shown: Option<AgentSessionViewVm> = None;
            loop {
                let (read, at) = (Arc::clone(&hq), held.clone());
                let Ok(view) =
                    tauri::async_runtime::spawn_blocking(move || read.session_view(&at)).await
                else {
                    return;
                };
                match view {
                    Ok(view) if shown.as_ref() != Some(&view) => {
                        if channel.send(Relayed::Here(view.clone())).is_err() {
                            end(&id);
                            return;
                        }
                        shown = Some(view);
                    }
                    Ok(_) => {}
                    Err(error) => {
                        tracing::debug!(%error, "an open agents session could not be read");
                    }
                }
                // Read again on its own when keeper-core says so: an answer
                // still arriving (one whose instance stopped says so), or a
                // claim whose lease lapses with nothing else moving.
                let recheck = hq.session_recheck(&held, shown.as_ref());
                let woke = async {
                    tokio::select! {
                        changed = changes.changed() => changed.is_ok(),
                        changed = tails.changed() => changed.is_ok(),
                    }
                };
                match recheck {
                    Some(wait) => {
                        if let Ok(false) = tokio::time::timeout(wait, woke).await {
                            return;
                        }
                    }
                    None => {
                        if !woke.await {
                            return;
                        }
                    }
                }
            }
        })
    };
    Ok(keep(Some(key), start))
}

/// Close an [`agent_session_open`] stream.
#[tauri::command]
pub fn agent_session_close(subscription_id: String) {
    end(&subscription_id);
}

/// Change what this viewer sees: only the fields present are written; the
/// answer is what holds after (a settings file keeps a preference it sets),
/// and every open session is drawn again with it (`AgentSessionViewVm.prefs`).
#[tauri::command]
pub async fn agent_view_prefs_set(
    patch: AgentViewPrefsPatch,
) -> Result<Relayed<AgentViewPrefsVm>, IpcError> {
    // Daemon mode (D-3): keeperd stores and follows it; then the window's
    // own `keeper.db` copy.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    if in_daemon_mode() {
        let prefs =
            crate::relay::call("agent_view_prefs_set", serde_json::json!({"patch": patch})).await?;
        if let Some(mode) = patch.view_mode {
            keep_here("agents.view_mode", |dir| {
                keeper_core::registry::set_agents_view_mode(dir, mode).map_err(|e| e.to_string())
            });
        }
        return Ok(Relayed::Pair(prefs));
    }
    blocking(move |hq| hq.set_view_prefs(patch))
        .await
        .map(Relayed::Here)
}

/// Switch a tool the agent offers off or back on for one session.
#[tauri::command]
pub async fn agent_session_tool_set(
    database: String,
    session_id: String,
    name: String,
    on: bool,
) -> Result<Relayed<()>, IpcError> {
    relayed!(
        "agent_session_tool_set",
        serde_json::json!({"database": database, "session_id": session_id, "name": name, "on": on})
    );
    blocking(move |hq| hq.set_session_tool(&session(database, session_id), &name, on))
        .await
        .map(Relayed::Here)
}

/// Tick a drive for the session's agent to read, or untick it; keeper-core
/// decides whether this person may and writes `[]`, never a delete.
#[tauri::command]
pub async fn agent_session_drive_set(
    database: String,
    session_id: String,
    drive: String,
    tick: bool,
) -> Result<Relayed<()>, IpcError> {
    relayed!(
        "agent_session_drive_set",
        serde_json::json!({"database": database, "session_id": session_id, "drive": drive, "tick": tick})
    );
    blocking(move |hq| hq.set_session_drive(&session(database, session_id), &drive, tick))
        .await
        .map(Relayed::Here)
}

/// Change a session's model or effort, or reset both to the agent's
/// defaults (109.18). Answers what was written (the device's last pick for
/// the agent) and the sentence a change made while a turn runs owes the
/// person; a later server refusal arrives with the session's view
/// (`AgentSessionViewVm.settings.write`).
#[tauri::command]
pub async fn agent_session_settings_change(
    database: String,
    session_id: String,
    change: keeper_hq_client::settings::AgentSettingsChange,
) -> Result<Relayed<keeper_hq_client::settings::AgentSettingsChangedVm>, IpcError> {
    relayed!(
        "agent_session_settings_change",
        serde_json::json!({"database": database, "session_id": session_id, "change": change})
    );
    blocking(move |hq| hq.change_session_settings(&session(database, session_id), change))
        .await
        .map(Relayed::Here)
}

/// The person scrolled to the top of an open session: earlier messages.
#[tauri::command]
pub async fn agent_session_page_back(
    database: String,
    session_id: String,
) -> Result<Relayed<()>, IpcError> {
    relayed!(
        "agent_session_page_back",
        serde_json::json!({"database": database, "session_id": session_id})
    );
    hq()?
        .page_back(&session(database, session_id))
        .map_err(error)
        .map(Relayed::Here)
}

/// Write a message into a session; it shows as waiting at once. `focus` is
/// the note open in front of the person in the Notes Assistant (109.28).
#[tauri::command]
pub async fn agent_send(
    database: String,
    session_id: String,
    body: String,
    declines: Vec<ShownApprovalVm>,
    focus: Option<AgentNoteCaret>,
) -> Result<Relayed<()>, IpcError> {
    // Daemon mode: a note's drive is owed (D-5), so the message carries no
    // focus.
    relayed!(
        "agent_send",
        serde_json::json!({"database": database, "session_id": session_id, "body": body, "declines": declines})
    );
    blocking(move |hq| {
        let focus = focus_of(focus.as_ref());
        hq.send(
            &session(database, session_id),
            &body,
            &declines,
            focus.as_ref(),
        )
    })
    .await
    .map(Relayed::Here)
}

/// The composer's line (109.24): `@<handle> …` starts that agent's thread
/// from this session; any other line is a message, as [`agent_send`],
/// carrying `focus`. Either declines first what the banner showed
/// (`declines`, Q109-12 a).
#[tauri::command]
pub async fn agent_send_line(
    database: String,
    session_id: String,
    line: String,
    declines: Vec<ShownApprovalVm>,
    focus: Option<AgentNoteCaret>,
) -> Result<Relayed<()>, IpcError> {
    relayed!(
        "agent_send_line",
        serde_json::json!({"database": database, "session_id": session_id, "line": line, "declines": declines})
    );
    blocking(move |hq| {
        let focus = focus_of(focus.as_ref());
        hq.send_line(
            &session(database, session_id),
            &line,
            &declines,
            focus.as_ref(),
        )
    })
    .await
    .map(Relayed::Here)
}

/// What an `@` at the start of a session's draft offers (109.24): Rust's
/// rows, the same shape as the mid-text menu's.
#[tauri::command]
pub async fn agent_mention_preview(
    database: String,
    session_id: String,
    before: String,
    after: String,
) -> Result<Relayed<keeper_core::vm::ChatInlinePreviewVm>, IpcError> {
    relayed!(
        "agent_mention_preview",
        serde_json::json!({"database": database, "session_id": session_id, "before": before, "after": after})
    );
    hq()?
        .mention_preview(&session(database, session_id), &before, &after)
        .map_err(error)
        .map(Relayed::Here)
}

/// Rust decides both menu rows and how Enter interprets an agents draft.
#[tauri::command]
pub async fn agent_command_preview(
    database: String,
    session_id: String,
    draft: String,
) -> Result<Relayed<keeper_core::vm::ChatCommandPreviewVm>, IpcError> {
    relayed!(
        "agent_command_preview",
        serde_json::json!({"database": database, "session_id": session_id, "draft": draft})
    );
    hq()?
        .command_preview(&session(database, session_id), &draft)
        .map_err(error)
        .map(Relayed::Here)
}

/// Revalidate and execute an agents command against the current replica.
#[tauri::command]
pub async fn agent_command(
    database: String,
    session_id: String,
    draft: String,
    pick: Option<keeper_hq_client::settings::AgentSettingsPick>,
    declines: Vec<ShownApprovalVm>,
) -> Result<Relayed<keeper_hq_client::commands::AgentCommandResultVm>, IpcError> {
    relayed!(
        "agent_command",
        serde_json::json!({"database": database, "session_id": session_id, "draft": draft, "pick": pick, "declines": declines})
    );
    blocking(move |hq| {
        hq.command(
            &session(database, session_id),
            &draft,
            pick.as_ref(),
            &declines,
        )
    })
    .await
    .map(Relayed::Here)
}

/// Stage the files at `paths` (the paperclip, drag-and-drop) for a message
/// of a session: Rust reads each file, so no bytes cross IPC. A handle for
/// each, in order; a file over the contract's bound, or one keeper cannot
/// read, refuses them all with its sentence. Nothing is written until
/// [`agent_attach_commit`].
#[tauri::command]
pub async fn agent_attach_path(
    database: String,
    session_id: String,
    paths: Vec<String>,
) -> Result<Relayed<Vec<String>>, IpcError> {
    relayed!(
        "agent_attach_path",
        serde_json::json!({"database": database, "session_id": session_id, "paths": paths})
    );
    let paths: Vec<std::path::PathBuf> = paths.into_iter().map(Into::into).collect();
    blocking(move |hq| {
        let handles = hq.stage_paths(&session(database, session_id), &paths)?;
        crate::picked_ipc::handed(&handles, &paths);
        Ok(handles)
    })
    .await
    .map(Relayed::Here)
}

/// A pasted attachment as `agent_attach_bytes` receives it, read and
/// checked: its body copied out of the request only once its length is
/// within the contract's bound, so an oversized paste is refused with
/// core's sentence before a second copy of it is allocated.
#[derive(Debug)]
struct RawAttachment {
    database: String,
    session_id: String,
    mime: String,
    name: String,
    bytes: Vec<u8>,
}

fn raw_attachment(
    body: Option<BinaryBody<'_>>,
    headers: &tauri::http::HeaderMap,
) -> Result<RawAttachment, IpcError> {
    let no_bytes = || IpcError {
        code: IpcErrorCode::Internal,
        message: "the attachment's bytes did not arrive".to_owned(),
        account_id: None,
        retriable: false,
    };
    let body = body.ok_or_else(no_bytes)?;
    let name =
        crate::ipc::decode_header(headers, "x-filename").unwrap_or_else(|| "pasted".to_owned());
    keeper_hq_client::attachments::within_bound(&name, body.len() as u64)
        .map_err(|refused| error(HqError::Sentence(refused.to_string())))?;
    let database = crate::ipc::required_header(headers, "x-database")?;
    let session_id = crate::ipc::required_header(headers, "x-session-id")?;
    let mime = crate::ipc::required_header(headers, "x-mime").unwrap_or_default();
    Ok(RawAttachment {
        database,
        session_id,
        mime,
        name,
        bytes: body.read().ok_or_else(no_bytes)?,
    })
}

/// Stage a pasted file for a message of a session; its handle. Its bytes
/// ride as a raw IPC body, on Android as base64 ([`BinaryBody`]), as
/// `send_attachment_bytes`'s do; `x-database`, `x-session-id`, `x-mime` and
/// the percent-encoded `x-filename` ride in headers.
#[tauri::command]
pub async fn agent_attach_bytes(
    request: tauri::ipc::Request<'_>,
) -> Result<Relayed<String>, IpcError> {
    let RawAttachment {
        database,
        session_id,
        mime,
        name,
        bytes,
    } = raw_attachment(BinaryBody::of(request.body()), request.headers())?;
    // Daemon mode: the bytes go to keeperd as a file of the window's own
    // (`<data dir>/shell/attach/`, 0600 in a 0700 folder), which keeperd
    // stages and removes; no bytes cross the pair.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    if in_daemon_mode() {
        let (path, file) = attach_file(&bytes)?;
        let staged = crate::relay::call(
            "attach_bytes_file",
            serde_json::json!({"database": database, "session_id": session_id,
                               "name": name, "mime": mime, "file": file}),
        )
        .await;
        if staged.is_err() {
            let _ = std::fs::remove_file(&path);
        }
        return staged.map(Relayed::Pair);
    }
    blocking(move |hq| hq.stage_bytes(&session(database, session_id), &name, &mime, bytes))
        .await
        .map(Relayed::Here)
}

/// A pasted attachment written for keeperd to stage (daemon mode):
/// `<data dir>/shell/attach/<ULID>` (`0600`, its folder `0700`); its path,
/// and its name, which alone keeperd is told.
#[cfg(any(target_os = "macos", target_os = "linux"))]
fn attach_file(bytes: &[u8]) -> Result<(std::path::PathBuf, String), IpcError> {
    use std::io::Write as _;
    use std::os::unix::fs::{DirBuilderExt as _, OpenOptionsExt as _, PermissionsExt as _};
    let failed = |error: std::io::Error| IpcError {
        code: IpcErrorCode::Internal,
        message: format!(
            "keeper could not hand the pasted file to its background service: {error}"
        ),
        account_id: None,
        retriable: true,
    };
    let data_dir = keeper_core::platform::Platform::data_dir(&crate::ipc::DesktopPlatform)
        .map_err(|error| failed(std::io::Error::other(error.to_string())))?;
    let dir = data_dir.join(keeper_daemon::window::calls::ATTACH_DIR);
    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&dir)
        .map_err(failed)?;
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).map_err(failed)?;
    let name = ulid::Ulid::new().to_string();
    let path = dir.join(&name);
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&path)
        .map_err(failed)?;
    file.write_all(bytes).map_err(failed)?;
    Ok((path, name))
}

/// The composer's one Send: every staged file `handles` name, `caption` its
/// text, committed as one new message of the session — or nothing, with the
/// sentence. The handles are spent either way. `focus` is the note open in
/// front of the person, as [`agent_send`] carries it.
#[tauri::command]
pub async fn agent_attach_commit(
    database: String,
    session_id: String,
    handles: Vec<String>,
    caption: Option<String>,
    declines: Vec<ShownApprovalVm>,
    focus: Option<AgentNoteCaret>,
) -> Result<Relayed<()>, IpcError> {
    relayed!(
        "agent_attach_commit",
        serde_json::json!({"database": database, "session_id": session_id, "handles": handles,
                           "caption": caption, "declines": declines})
    );
    blocking(move |hq| {
        let focus = focus_of(focus.as_ref());
        let sent = hq.commit_attachments(
            &session(database, session_id),
            &handles,
            caption.as_deref().unwrap_or(""),
            &declines,
            focus.as_ref(),
        );
        crate::picked_ipc::spent(&handles, sent.is_ok());
        sent
    })
    .await
    .map(Relayed::Here)
}

/// The composer let go of staged files without sending them.
#[tauri::command]
pub async fn agent_attach_release(
    database: String,
    session_id: String,
    handles: Vec<String>,
) -> Result<Relayed<()>, IpcError> {
    relayed!(
        "agent_attach_release",
        serde_json::json!({"database": database, "session_id": session_id, "handles": handles})
    );
    hq()?.release_attachments(&session(database, session_id), &handles);
    crate::picked_ipc::spent(&handles, false);
    Ok(Relayed::Here(()))
}

/// Open a session with an agent in one database, with its first message;
/// `pick` is this device's last model and effort for the agent (109.18).
/// `focus` is the note in front of the person when the Notes Assistant
/// starts it (109.28), as [`agent_send`] carries it.
#[tauri::command]
pub async fn agent_session_new(
    database: String,
    agent_actor: String,
    body: String,
    pick: Option<keeper_hq_client::settings::AgentSettingsPick>,
    focus: Option<AgentNoteCaret>,
) -> Result<Relayed<AgentSessionRef>, IpcError> {
    relayed!(
        "agent_session_new",
        serde_json::json!({"database": database, "agent_actor": agent_actor, "body": body, "pick": pick})
    );
    blocking(move |hq| {
        let focus = focus_of(focus.as_ref());
        hq.new_session(
            &database,
            &agent_actor,
            &body,
            pick.as_ref(),
            focus.as_ref(),
        )
    })
    .await
    .map(Relayed::Here)
}

/// Rename the title without changing the session id.
#[tauri::command]
pub async fn agent_session_rename(
    database: String,
    session_id: String,
    title: String,
) -> Result<Relayed<()>, IpcError> {
    relayed!(
        "agent_session_rename",
        serde_json::json!({"database": database, "session_id": session_id, "title": title})
    );
    blocking(move |hq| hq.rename_session(&session(database, session_id), &title))
        .await
        .map(Relayed::Here)
}

/// Archive a session: its messages leave this device.
#[tauri::command]
pub async fn agent_session_archive(
    database: String,
    session_id: String,
) -> Result<Relayed<()>, IpcError> {
    relayed!(
        "agent_session_archive",
        serde_json::json!({"database": database, "session_id": session_id})
    );
    blocking(move |hq| hq.set_archived(&session(database, session_id), true))
        .await
        .map(Relayed::Here)
}

/// Unarchive a session: its newest messages come back.
#[tauri::command]
pub async fn agent_session_unarchive(
    database: String,
    session_id: String,
) -> Result<Relayed<()>, IpcError> {
    relayed!(
        "agent_session_unarchive",
        serde_json::json!({"database": database, "session_id": session_id})
    );
    blocking(move |hq| hq.set_archived(&session(database, session_id), false))
        .await
        .map(Relayed::Here)
}

/// The agents a new session can be opened with, and where it would go.
#[tauri::command]
pub async fn agents_choices() -> Result<Relayed<Vec<AgentChoiceVm>>, IpcError> {
    relayed!("agents_choices", serde_json::json!({}));
    blocking(|hq| hq.choices()).await.map(Relayed::Here)
}

/// The default agent's main conversation, for launch and the docks.
#[tauri::command]
pub async fn agent_session_default() -> Result<Relayed<Option<AgentDefaultSessionVm>>, IpcError> {
    relayed!("agent_session_default", serde_json::json!({}));
    blocking(|hq| hq.default_session()).await.map(Relayed::Here)
}

/// A person was shown the warning of the tick `tick` of `drive` in the
/// session and said OK (R-HQ-79): that tick is recorded as seen here.
#[tauri::command]
pub async fn agent_note_tick_seen(
    database: String,
    session_id: String,
    drive: String,
    tick: Option<String>,
) -> Result<Relayed<()>, IpcError> {
    relayed!(
        "agent_note_tick_seen",
        serde_json::json!({"database": database, "session_id": session_id, "drive": drive, "tick": tick})
    );
    blocking(move |hq| hq.note_tick_seen(&session(database, session_id), &drive, tick.as_deref()))
        .await
        .map(Relayed::Here)
}

/// The drive of the note `note_id` of the vault `vault_id` ([`note_drive`]),
/// or `None` when its folder declares none. Reads only: the Notes Assistant
/// asks it first, so a note on the drive it already follows changes nothing
/// (R605-02).
#[tauri::command]
pub async fn agent_note_drive(
    vault_id: String,
    note_id: String,
) -> Result<Option<String>, IpcError> {
    // Daemon mode: a drive-backed vault is owed (D-5): no drive.
    if in_daemon_mode() {
        return Ok(None);
    }
    tauri::async_runtime::spawn_blocking(move || {
        note_drive(&vault_id, &note_id).map(|note| note.drive)
    })
    .await
    .map_err(|join| IpcError {
        code: IpcErrorCode::Internal,
        message: join.to_string(),
        account_id: None,
        retriable: true,
    })
}

/// The Notes Assistant opened on a note (109.28, R-HQ-86): the note's drive
/// ([`note_drive`]), then core's answer — the default agent's chat in the
/// database named after that drive, started with `pick` when it has none,
/// and the drive ticked in it as the person, or why not.
#[tauri::command]
pub async fn agent_session_for_note(
    vault_id: String,
    note_id: String,
    pick: Option<keeper_hq_client::settings::AgentSettingsPick>,
) -> Result<Relayed<Option<AgentNoteSessionVm>>, IpcError> {
    // Daemon mode: the note's drive is owed (D-5): the default agent's chat,
    // no drive ticked.
    relayed!("agent_session_for_note", serde_json::json!({"pick": pick}));
    blocking(move |hq| {
        let drive = note_drive(&vault_id, &note_id).map(|note| note.drive);
        hq.session_for_note(drive.as_deref(), pick.as_ref())
    })
    .await
    .map(Relayed::Here)
}

/// Stream the approvals waiting for this person, in every held database.
#[tauri::command]
pub async fn agent_approvals_subscribe(
    channel: Channel<Relayed<Vec<AgentApprovalVm>>>,
) -> Result<String, IpcError> {
    relayed_stream!("agent_approvals", serde_json::json!({}), channel);
    let hq = Arc::clone(hq()?);
    let mut changes = hq.changes();
    let start = move |_: String| {
        tauri::async_runtime::spawn(async move {
            let mut shown: Option<Vec<AgentApprovalVm>> = None;
            loop {
                let read = Arc::clone(&hq);
                let Ok(waiting) =
                    tauri::async_runtime::spawn_blocking(move || read.approvals_waiting()).await
                else {
                    return;
                };
                if shown.as_ref() != Some(&waiting) {
                    if channel.send(Relayed::Here(waiting.clone())).is_err() {
                        return;
                    }
                    shown = Some(waiting);
                }
                if changes.changed().await.is_err() {
                    return;
                }
            }
        })
    };
    Ok(keep(None, start))
}

/// End an [`agent_approvals_subscribe`] stream.
#[tauri::command]
pub fn agent_approvals_unsubscribe(subscription_id: String) {
    end(&subscription_id);
}

/// Decide an approval on the action and digest the person was shown; a
/// refusal is the server's sentence.
#[tauri::command]
pub async fn agent_session_approval_decide(
    database: String,
    session_id: String,
    approval_id: String,
    binding_digest: String,
    approve: bool,
) -> Result<Relayed<AgentDecisionOutcomeVm>, IpcError> {
    relayed!(
        "agent_session_approval_decide",
        serde_json::json!({"database": database, "session_id": session_id, "approval_id": approval_id,
                           "binding_digest": binding_digest, "approve": approve})
    );
    blocking(move |hq| {
        hq.decide(
            &session(database, session_id),
            &approval_id,
            &binding_digest,
            approve,
        )
    })
    .await
    .map(Relayed::Here)
}

/// A card's *Always allow …* or *This session only* (109.11): the request
/// approved and the grant it offers written, the scope named by its id —
/// Rust derives it again from the request's own call and decides whether it
/// is offered at all.
#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub async fn agent_approval_always_allow(
    database: String,
    session_id: String,
    approval_id: String,
    binding_digest: String,
    scope: String,
    session_only: bool,
    expires_in_days: Option<u32>,
) -> Result<Relayed<AgentDecisionOutcomeVm>, IpcError> {
    relayed!(
        "agent_approval_always_allow",
        serde_json::json!({"database": database, "session_id": session_id, "approval_id": approval_id,
                           "binding_digest": binding_digest, "scope": scope,
                           "session_only": session_only, "expires_in_days": expires_in_days})
    );
    blocking(move |hq| {
        hq.always_allow(
            &database,
            &AlwaysAllow {
                session_id,
                approval_id,
                binding_digest,
                scope,
                session_only,
                expires_in_days,
            },
        )
    })
    .await
    .map(Relayed::Here)
}

/// Stream Settings › Agents › *Always allowed* at once, then on every
/// change.
#[tauri::command]
pub async fn agent_grants_subscribe(
    channel: Channel<Relayed<AgentGrantsVm>>,
) -> Result<String, IpcError> {
    relayed_stream!("agent_grants", serde_json::json!({}), channel);
    let hq = Arc::clone(hq()?);
    // A grant made on another device about an agent that only started
    // serving this person lists once the server is asked again.
    hq.recheck_grants();
    let mut changes = hq.changes();
    let start = move |id: String| {
        tauri::async_runtime::spawn(async move {
            let mut shown: Option<AgentGrantsVm> = None;
            loop {
                let read = Arc::clone(&hq);
                let Ok(grants) = tauri::async_runtime::spawn_blocking(move || read.grants()).await
                else {
                    return;
                };
                if shown.as_ref() != Some(&grants) {
                    if channel.send(Relayed::Here(grants.clone())).is_err() {
                        end(&id);
                        return;
                    }
                    shown = Some(grants);
                }
                if changes.changed().await.is_err() {
                    return;
                }
            }
        })
    };
    Ok(keep(None, start))
}

/// End an [`agent_grants_subscribe`] stream.
#[tauri::command]
pub fn agent_grants_unsubscribe(subscription_id: String) {
    end(&subscription_id);
}

/// Revoke one of this person's grants: new uses stop; approvals it already
/// issued still run.
#[tauri::command]
pub async fn agent_grant_revoke(
    database: String,
    grant_id: String,
) -> Result<Relayed<()>, IpcError> {
    relayed!(
        "agent_grant_revoke",
        serde_json::json!({"database": database, "grant_id": grant_id})
    );
    blocking(move |hq| hq.revoke_grant(&database, &grant_id))
        .await
        .map(Relayed::Here)
}

/// Stream a session's People sheet — its members and who the owner may
/// add — at once, then on every change. The change feed is registered
/// before the first sheet is read, so a change landing in between is never
/// missed. The stream does not hold the session open; the session view does.
#[tauri::command]
pub async fn agent_session_members_subscribe(
    database: String,
    session_id: String,
    channel: Channel<Relayed<AgentSessionMembersVm>>,
) -> Result<String, IpcError> {
    relayed_stream!(
        "agent_session_members",
        serde_json::json!({"database": database, "session_id": session_id}),
        channel
    );
    let hq = Arc::clone(hq()?);
    let key = session(database, session_id);
    let (first, mut changes) = hq.session_members_watched(&key).map_err(error)?;
    let start = move |id: String| {
        tauri::async_runtime::spawn(async move {
            let mut shown = first;
            if channel.send(Relayed::Here(shown.clone())).is_err() {
                end(&id);
                return;
            }
            while changes.changed().await.is_ok() {
                let (read, at) = (Arc::clone(&hq), key.clone());
                let Ok(sheet) =
                    tauri::async_runtime::spawn_blocking(move || read.session_members(&at)).await
                else {
                    return;
                };
                match sheet {
                    Ok(sheet) if sheet != shown => {
                        if channel.send(Relayed::Here(sheet.clone())).is_err() {
                            end(&id);
                            return;
                        }
                        shown = sheet;
                    }
                    Ok(_) => {}
                    Err(error) => {
                        tracing::debug!(%error, "an agents session's people could not be read");
                    }
                }
            }
        })
    };
    Ok(keep(None, start))
}

/// End an [`agent_session_members_subscribe`] stream.
#[tauri::command]
pub fn agent_session_members_unsubscribe(subscription_id: String) {
    end(&subscription_id);
}

/// Add a person of the session's database; they join once the server has
/// written their membership.
#[tauri::command]
pub async fn agent_session_member_add(
    database: String,
    session_id: String,
    actor_id: String,
) -> Result<Relayed<()>, IpcError> {
    relayed!(
        "agent_session_member_add",
        serde_json::json!({"database": database, "session_id": session_id, "actor_id": actor_id})
    );
    blocking(move |hq| hq.add_member(&session(database, session_id), &actor_id))
        .await
        .map(Relayed::Here)
}

/// Grant or withdraw a member's reading of thinking and tool results.
#[tauri::command]
pub async fn agent_session_member_reader_set(
    database: String,
    session_id: String,
    actor_id: String,
    reads: bool,
) -> Result<Relayed<()>, IpcError> {
    relayed!(
        "agent_session_member_reader_set",
        serde_json::json!({"database": database, "session_id": session_id, "actor_id": actor_id, "reads": reads})
    );
    blocking(move |hq| hq.set_member_reader(&session(database, session_id), &actor_id, reads))
        .await
        .map(Relayed::Here)
}

/// Remove a member from a session.
#[tauri::command]
pub async fn agent_session_member_remove(
    database: String,
    session_id: String,
    actor_id: String,
) -> Result<Relayed<()>, IpcError> {
    relayed!(
        "agent_session_member_remove",
        serde_json::json!({"database": database, "session_id": session_id, "actor_id": actor_id})
    );
    blocking(move |hq| hq.remove_member(&session(database, session_id), &actor_id))
        .await
        .map(Relayed::Here)
}

/// Leave a session this person does not own.
#[tauri::command]
pub async fn agent_session_leave(
    database: String,
    session_id: String,
) -> Result<Relayed<()>, IpcError> {
    relayed!(
        "agent_session_leave",
        serde_json::json!({"database": database, "session_id": session_id})
    );
    blocking(move |hq| hq.leave_session(&session(database, session_id)))
        .await
        .map(Relayed::Here)
}

/// Stream every agent's instances — who is online, the definition each
/// runs — and the person's choice of which answers, at once, then on every
/// change of a row or of who is present.
#[tauri::command]
pub async fn agent_instances_subscribe(
    channel: Channel<Relayed<Vec<AgentInstancesVm>>>,
) -> Result<String, IpcError> {
    relayed_stream!("agent_instances", serde_json::json!({}), channel);
    let hq = Arc::clone(hq()?);
    let mut changes = hq.changes();
    let mut present = hq.live_changes();
    let start = move |id: String| {
        tauri::async_runtime::spawn(async move {
            let mut shown: Option<Vec<AgentInstancesVm>> = None;
            loop {
                let read = Arc::clone(&hq);
                let Ok(agents) =
                    tauri::async_runtime::spawn_blocking(move || read.agent_instances()).await
                else {
                    return;
                };
                if shown.as_ref() != Some(&agents) {
                    if channel.send(Relayed::Here(agents.clone())).is_err() {
                        end(&id);
                        return;
                    }
                    shown = Some(agents);
                }
                let woke = tokio::select! {
                    changed = changes.changed() => changed.is_ok(),
                    changed = present.changed() => changed.is_ok(),
                };
                if !woke {
                    return;
                }
            }
        })
    };
    Ok(keep(None, start))
}

/// End an [`agent_instances_subscribe`] stream.
#[tauri::command]
pub fn agent_instances_unsubscribe(subscription_id: String) {
    end(&subscription_id);
}

/// Choose which instance of an agent answers: `order`'s first, then the
/// rest while it is offline — one row in each database shared with it.
#[tauri::command]
pub async fn agent_instances_set(
    agent_actor: String,
    order: Vec<String>,
) -> Result<Relayed<()>, IpcError> {
    relayed!(
        "agent_instances_set",
        serde_json::json!({"agent_actor": agent_actor, "order": order})
    );
    blocking(move |hq| hq.set_agent_instances(&agent_actor, &order))
        .await
        .map(Relayed::Here)
}

/// Said to the webview when the default agent as keeper reads it moved
/// (story 102.7, DW-1572, R488): a synced settings row, or the account's
/// layers installed or cleared — never a row written beneath a file that
/// keeps deciding it. The default agent's marker and menus read it again.
/// Payload-free. Mirrors `AGENTS_DEFAULT_CHANGED_EVENT` in `client.ts`.
pub const AGENTS_DEFAULT_CHANGED_EVENT: &str = "keeper://agents-default-changed";

/// Tell the webview the default agent moved. Whether it did is
/// `default_agent::DefaultAgentSeen::moved`'s answer, asked by the caller. A
/// failure is a WARN line: the marker then follows at the next read.
pub(crate) fn default_agent_applied(app: &tauri::AppHandle) {
    if let Err(error) = app.emit(AGENTS_DEFAULT_CHANGED_EVENT, ()) {
        tracing::warn!(%error, "agents: the webview was not told the default agent changed");
    }
}

/// The default agent as Settings › Agents and the launch's chooser show it,
/// from what the replicas hold now (never waits); a failure is reported by
/// the webview.
#[tauri::command]
pub async fn agents_default_get() -> Result<Relayed<DefaultAgentVm>, IpcError> {
    relayed!("agents_default_get", serde_json::json!({}));
    blocking(|hq| hq.default_agent()).await.map(Relayed::Here)
}

/// Make `agent` (an actor id) the default agent, or clear it with `None`,
/// and answer with the default agent as it now reads. Every failure is a
/// WARN line (R381), the core's.
#[tauri::command]
pub async fn agents_default_set(
    agent: Option<String>,
) -> Result<Relayed<DefaultAgentVm>, IpcError> {
    // Daemon mode (D-3): keeperd checks and stores it; then the window's own
    // `keeper.db` copy.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    if in_daemon_mode() {
        let read =
            crate::relay::call("agents_default_set", serde_json::json!({"agent": agent})).await?;
        keep_here("agents.default", |dir| {
            keeper_hq_client::default_agent::store(dir, agent.as_deref()).map_err(|e| e.to_string())
        });
        return Ok(Relayed::Pair(read));
    }
    let hq = Arc::clone(hq()?);
    tauri::async_runtime::spawn_blocking(move || hq.set_default_agent(agent.as_deref()))
        .await
        .map_err(|join| IpcError {
            code: IpcErrorCode::Internal,
            message: join.to_string(),
            account_id: None,
            retriable: true,
        })?
        .map_err(|refusal| IpcError {
            code: IpcErrorCode::Internal,
            message: refusal.to_string(),
            account_id: None,
            retriable: false,
        })
        .map(Relayed::Here)
}

/// The person put the launch's "Choose the agent keeper opens when it
/// starts" away (story 102.7, R463): not shown again until keeper is
/// updated. A failure is a WARN line (R381), the core's, and the webview
/// says it.
#[tauri::command]
pub async fn agents_default_chooser_dismiss() -> Result<Relayed<()>, IpcError> {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    if in_daemon_mode() {
        let done =
            crate::relay::call("agents_default_chooser_dismiss", serde_json::json!({})).await?;
        keep_here("ui.default_agent_chooser_dismissed", |dir| {
            keeper_hq_client::default_agent::dismiss_chooser(dir).map_err(|e| e.to_string())
        });
        return Ok(Relayed::Pair(done));
    }
    blocking(|hq| hq.dismiss_default_chooser())
        .await
        .map(Relayed::Here)
}

/// *Speak to*'s agents (AD-384, 108.2): every agent of every database this
/// device holds, each with the value `voice_target_set` stores to choose
/// it.
#[tauri::command]
pub async fn voice_agent_targets() -> Result<Relayed<Vec<VoiceAgentTargetVm>>, IpcError> {
    relayed!("voice_agent_targets", serde_json::json!({}));
    blocking(|hq| hq.voice_agent_targets())
        .await
        .map(Relayed::Here)
}

/// The agents a spoken turn may go to, by actor id — refused while the
/// replicas on disk are still opening (`Hq::spoken_agents`).
pub(crate) async fn spoken_agents() -> Result<Vec<String>, IpcError> {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    if in_daemon_mode() {
        return crate::relay::call_as("spoken_agents", serde_json::json!({})).await;
    }
    blocking(|hq| hq.spoken_agents()).await
}

/// The send and then the following of the answer to the voice turn's
/// current question, when it went to one of the person's agents: only that
/// question's is ever kept ([`FollowSlot`]).
static SPOKEN_ANSWER: Mutex<FollowSlot<JoinHandle<()>>> = Mutex::new(FollowSlot::new());

fn spoken_answer() -> std::sync::MutexGuard<'static, FollowSlot<JoinHandle<()>>> {
    SPOKEN_ANSWER.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A new question was heard: an earlier one's send or answer is not the
/// new turn's to speak (R44: the agent's turn is not cancelled; it finishes
/// its answer in its session — where the person stopped listening is
/// `voice_ipc`'s heard row, already on its way).
pub(crate) fn drop_spoken_answer() {
    let current = crate::voice_ipc::question_now();
    if let Some(earlier) = spoken_answer().keep_only(current) {
        earlier.abort();
    }
}

/// Send what the voice turn heard as `question` to `agent`'s main
/// conversation (AD-384, 108.2) and speak the answer as it grows. Called by
/// `voice_ipc::send_spoken` once *Speak to* resolves to an agent. Only the text leaves the
/// device, as the person's own message row; where it goes and what of the
/// answer is heard when are `keeper_hq_client::spoken`'s. The voice turn
/// hears the send leave (`note_sent`, with the agent's name), the first
/// words, the answer's start (for where the person stops listening,
/// AD-411), each sentence with its end and the end — or the refusal or
/// failure as its sentence — each for `question`. The work is in the slot
/// before it starts: a question that is no longer the voice turn's never
/// sends, and a newer one stops it.
pub(crate) fn send_spoken(question: u64, agent: String, text: String) {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    if in_daemon_mode() {
        send_spoken_relayed(question, agent, text);
        return;
    }
    let work = tauri::async_runtime::spawn(async move {
        let sent = blocking(move |hq| {
            let ask = hq.spoken_send(&agent, &text)?;
            let answer = hq.spoken_answer(&ask)?;
            Ok((ask, answer))
        })
        .await;
        let (ask, mut answer) = match sent {
            Ok(sent) => sent,
            Err(refusal) => {
                tracing::warn!(message = %refusal.message, "agents: a spoken question was not sent");
                crate::voice_ipc::answer_failed(question, refusal.message);
                return;
            }
        };
        tracing::info!(database = %ask.key.database, "agents: sent what the voice turn heard to the person's agent");
        crate::voice_ipc::note_sent(question, answer.agent_name());
        while let Some(step) = answer.next().await {
            match step {
                SpokenStep::FirstText { after_ms } => {
                    crate::voice_ipc::note_answer_chunk(question, after_ms);
                }
                SpokenStep::Anchored => {
                    crate::voice_ipc::answer_anchored(
                        question,
                        ask.key.clone(),
                        ask.question.clone(),
                    );
                }
                SpokenStep::Sentence(sentence) => {
                    crate::voice_ipc::answer_sentence(question, sentence);
                }
                SpokenStep::Complete(rest) => crate::voice_ipc::answer_complete(question, rest),
                SpokenStep::Failed(why) => crate::voice_ipc::answer_failed(question, why),
            }
        }
    });
    let current = crate::voice_ipc::question_now();
    if let Some(stopped) = spoken_answer().install(question, current, work) {
        stopped.abort();
    }
}

/// [`send_spoken`] in daemon mode: keeperd sends the question and follows
/// its answer (the `spoken_answer` stream); the voice turn hears each step
/// as it does embedded. In the same slot, so a newer question stops it.
#[cfg(any(target_os = "macos", target_os = "linux"))]
fn send_spoken_relayed(question: u64, agent: String, text: String) {
    use keeper_daemon::window::SpokenItem;
    let work = tauri::async_runtime::spawn(async move {
        let mut asked: Option<(AgentSessionRef, String)> = None;
        let followed = crate::relay::run(
            "spoken_answer",
            serde_json::json!({"agent": agent, "text": text}),
            move |item| {
                let Ok(item) = serde_json::from_value::<SpokenItem>(item) else {
                    return true;
                };
                match item {
                    SpokenItem::Sent {
                        database,
                        session_id,
                        question: asked_text,
                        agent_name,
                    } => {
                        tracing::info!(%database, "agents: sent what the voice turn heard to the person's agent");
                        crate::voice_ipc::note_sent(question, &agent_name);
                        asked = Some((session(database, session_id), asked_text));
                    }
                    SpokenItem::FirstText { after_ms } => {
                        crate::voice_ipc::note_answer_chunk(question, after_ms);
                    }
                    SpokenItem::Anchored => {
                        if let Some((key, asked_text)) = asked.clone() {
                            crate::voice_ipc::answer_anchored(question, key, asked_text);
                        }
                    }
                    SpokenItem::Sentence { text, end } => {
                        crate::voice_ipc::answer_sentence(
                            question,
                            keeper_recordings::voice::speech::Sentence { text, end },
                        );
                    }
                    SpokenItem::Complete { rest } => crate::voice_ipc::answer_complete(
                        question,
                        rest.map(|rest| keeper_recordings::voice::speech::Sentence {
                            text: rest.text,
                            end: rest.end,
                        }),
                    ),
                    SpokenItem::Failed { why } => {
                        tracing::warn!(message = %why, "agents: a spoken question was not answered");
                        crate::voice_ipc::answer_failed(question, why);
                    }
                }
                true
            },
        )
        .await;
        if let Err(refusal) = followed {
            tracing::warn!(message = %refusal.message, "agents: a spoken question was not sent");
            crate::voice_ipc::answer_failed(question, refusal.message);
        }
    });
    let current = crate::voice_ipc::question_now();
    if let Some(stopped) = spoken_answer().install(question, current, work) {
        stopped.abort();
    }
}

/// Write where the person stopped hearing a spoken answer in `key` — the
/// heard row whose `metadata` is [`keeper_hq_client::spoken::HeardMark`]'s
/// (R-HQ-68). Called by `voice_ipc` by name, so no `voice*.rs` reaches the
/// network.
pub(crate) async fn spoken_heard(
    key: AgentSessionRef,
    metadata: serde_json::Value,
) -> Result<(), IpcError> {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    if in_daemon_mode() {
        return crate::relay::call(
            "spoken_heard",
            serde_json::json!({"key": key, "metadata": metadata}),
        )
        .await
        .map(|_| ());
    }
    blocking(move |hq| hq.spoken_heard(&key, metadata)).await
}

/// A replica of its own in a temporary folder, for another module's tests: no
/// other file of the shell names what opens one.
#[cfg(test)]
pub(crate) fn replica_for_test(spec: keeper_ports::ReplicaSpec) -> Arc<dyn keeper_ports::Replica> {
    use keeper_ports::Opener as _;
    SyncularOpener.open(spec).expect("a replica")
}

#[cfg(test)]
mod tests {
    use super::*;
    use keeper_hq_client::attachments::{too_large, ATTACHMENT_MAX_BYTES};

    /// Story E05 S1 (D-1): the embedded app builds the `Hq`; keeper's
    /// window attached to keeperd never does.
    #[test]
    fn only_the_embedded_app_builds_the_agents_server() {
        assert!(builds_here(false));
        assert!(!builds_here(true));
    }

    /// Story E05 S1 (D-1, E05-REQ-04): in daemon mode every Hq-backed
    /// command answers one sentence, not supported and not retriable, and
    /// no `Hq` exists in the window.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[test]
    fn in_daemon_mode_an_hq_backed_command_answers_the_refusal() {
        crate::shell_mode::act_as_shell_for_test();
        let Err(refused) = require() else {
            panic!("no agents server in the window");
        };
        assert_eq!(refused.message, DAEMON_REFUSAL);
        assert_eq!(refused.code, IpcErrorCode::Unsupported);
        assert!(!refused.retriable);
        assert_eq!(unavailable_sentence(), DAEMON_REFUSAL);
        assert!(service().is_none());
    }

    /// Story E05 S2 (D-4): pairing a code in daemon mode is refused with its
    /// own sentence, not supported and not retriable, and nothing is
    /// written.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[tokio::test]
    async fn pairing_a_code_in_daemon_mode_is_refused() {
        crate::shell_mode::act_as_shell_for_test();
        for refused in [
            hq_pair_redeem_with(Ok(std::path::PathBuf::new()), "0000-0000".to_owned())
                .await
                .expect_err("refused"),
            hq_pair_offer_accept_with(Ok(std::path::PathBuf::new()))
                .await
                .expect_err("refused"),
        ] {
            assert_eq!(refused.message, PAIR_IN_DAEMON_MODE);
            assert_eq!(refused.code, IpcErrorCode::Unsupported);
            assert!(!refused.retriable);
        }
    }

    /// D-102: in daemon mode the window tells keeperd that the account
    /// changed, and keeperd's agents server looks at the account at once.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn keeperd_hears_of_an_account_changed_in_the_window() {
        use keeper_daemon::test_support::{holding_tgdrive_signed_in, keeperd_over, Discovers};
        use keeper_hq_client::signin::{AccountSignIn, AccountState, SignIn, TokenAnswer};
        use std::os::unix::fs::PermissionsExt as _;
        use std::sync::atomic::{AtomicUsize, Ordering};

        /// Nobody's account, counting how often it was looked at.
        #[derive(Default)]
        struct Looked(AtomicUsize);
        impl SignIn for Looked {
            fn account(&self) -> AccountState {
                self.0.fetch_add(1, Ordering::SeqCst);
                AccountState::NoAccount
            }
            fn fresh_token<'a>(&'a self, _: &'a AccountSignIn) -> TokenAnswer<'a> {
                Box::pin(async { Err(keeper_hq_client::signin::TokenError::Changed) })
            }
        }

        let dir = tempfile::tempdir().expect("dir");
        std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700)).expect("0700");
        let looked = Arc::new(Looked::default());
        let hq = holding_tgdrive_signed_in(
            dir.path(),
            |_| {},
            Discovers::open(),
            Arc::new(SyncularOpener),
            Arc::clone(&looked) as Arc<dyn SignIn>,
        )
        .await;
        let headless = keeperd_over(dir.path(), hq, &[]).await;
        crate::files_drives::daemon_tests::attach(&headless).await;
        let before = looked.0.load(Ordering::SeqCst);
        account_changed();
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while looked.0.load(Ordering::SeqCst) == before {
            assert!(std::time::Instant::now() < deadline, "keeperd was not told");
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        drop(headless.stop().await);
    }

    /// Story E05 S2: what the webview reads is the same JSON whether this
    /// process's `Hq` answered or keeperd's did over the pair.
    #[test]
    fn a_relayed_answer_serializes_as_the_embedded_one() {
        let vm = keeper_hq_client::live::AgentViewPrefsVm::default();
        let here = serde_json::to_string(&Relayed::Here(vm)).expect("json");
        let pair =
            serde_json::to_string(&Relayed::<keeper_hq_client::live::AgentViewPrefsVm>::Pair(
                serde_json::to_value(vm).expect("value"),
            ))
            .expect("json");
        assert_eq!(here, pair);
        assert_eq!(here, serde_json::to_string(&vm).expect("json"));
        let unit = serde_json::to_string(&Relayed::Here(())).expect("json");
        assert_eq!(
            unit,
            serde_json::to_string(&Relayed::<()>::Pair(serde_json::Value::Null)).expect("json")
        );
    }

    /// E01-REQ-05: before the service is there nothing is sent, since what the
    /// organisation hides is not known; the same subscription follows the
    /// service once it is; ended, it sends nothing more.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_home_waits_for_the_service() {
        use keeper_daemon::test_support::{holding_tgdrive_routed, Discovers};
        use std::time::Duration;

        let (tx, mut sent) = tokio::sync::mpsc::unbounded_channel();
        let id = home_subscribe(Channel::new(move |body| {
            let tauri::ipc::InvokeResponseBody::Json(json) = body else {
                panic!("a home is JSON");
            };
            let home: serde_json::Value = serde_json::from_str(&json)?;
            tx.send(home).expect("the test listens");
            Ok(())
        }))
        .await
        .expect("subscribed with no service");
        let within = Duration::from_secs(10);
        let dir = tempfile::tempdir().expect("dir");
        let hq = holding_tgdrive_routed(dir.path(), |_| {}, Discovers::open()).await;
        assert!(sent.try_recv().is_err(), "nothing is known yet");
        assert!(set(&hq));
        let next = tokio::time::timeout(within, sent.recv())
            .await
            .expect("follows the service")
            .expect("open");
        assert_eq!(next["drives"][0]["domain"], "tgdrive", "{next}");

        home_unsubscribe(id);
        let ended = tokio::time::timeout(within, sent.recv())
            .await
            .expect("the stream lets go of its channel");
        assert_eq!(ended, None);
        hq.shutdown().await;
    }

    fn headers(pairs: &[(&'static str, &str)]) -> tauri::http::HeaderMap {
        let mut headers = tauri::http::HeaderMap::new();
        for (name, value) in pairs {
            headers.insert(*name, value.parse().expect("a header value"));
        }
        headers
    }

    #[test]
    fn a_paste_over_the_bound_is_refused_with_cores_sentence_and_a_valid_one_is_read_whole() {
        let over = usize::try_from(ATTACHMENT_MAX_BYTES).expect("fits") + 1;
        let body = tauri::ipc::InvokeBody::Raw(vec![0u8; over]);
        // Non-ASCII, percent-encoded: "café.zip". No database header: the
        // bound is checked before anything else is read.
        let refused = raw_attachment(
            BinaryBody::of(&body),
            &headers(&[("x-filename", "caf%C3%A9.zip")]),
        )
        .expect_err("over the bound");
        assert_eq!(
            refused.message,
            too_large("café.zip", ATTACHMENT_MAX_BYTES + 1)
        );

        let body = tauri::ipc::InvokeBody::Raw(b"tea,3\n".to_vec());
        let read = raw_attachment(
            BinaryBody::of(&body),
            &headers(&[
                ("x-database", "alpha"),
                ("x-session-id", "dev1.1"),
                ("x-mime", "text/csv"),
                ("x-filename", "pr%C3%ADces.csv"),
            ]),
        )
        .expect("within the bound");
        assert_eq!(read.database, "alpha");
        assert_eq!(read.session_id, "dev1.1");
        assert_eq!(read.mime, "text/csv");
        assert_eq!(read.name, "príces.csv");
        assert_eq!(read.bytes, b"tea,3\n");

        let json = tauri::ipc::InvokeBody::Json(serde_json::json!({}));
        assert!(
            raw_attachment(BinaryBody::of(&json), &headers(&[])).is_err(),
            "no bytes"
        );
    }

    #[test]
    fn a_paste_on_android_is_read_whole_and_one_over_the_bound_is_refused_unread() {
        let of = |text: String| tauri::ipc::InvokeBody::Json(serde_json::json!({ "base64": text }));
        let tea = of("dGVhLDMK".to_owned());
        let read = raw_attachment(
            BinaryBody::on(true, &tea),
            &headers(&[
                ("x-database", "alpha"),
                ("x-session-id", "dev1.1"),
                ("x-mime", "text/csv"),
                ("x-filename", "tea.csv"),
            ]),
        )
        .expect("within the bound");
        assert_eq!(read.bytes, b"tea,3\n");

        // No base64 at all: the sentence says that nobody tried to read it.
        let over = usize::try_from(ATTACHMENT_MAX_BYTES).expect("fits") / 3 * 4 + 8;
        let much = of("?".repeat(over));
        let refused = raw_attachment(
            BinaryBody::on(true, &much),
            &headers(&[("x-filename", "a.zip")]),
        )
        .expect_err("over the bound");
        assert_eq!(refused.message, too_large("a.zip", over as u64 / 4 * 3));
    }

    /// Story 0.6: embedded `hq_server_forget`, `hq_pair_redeem`, and
    /// `hq_pair_offer_accept` refuse before entering `with_embedded_*` while
    /// `HqPhase::KeyringClosed`, leaving Story S2 preview state untouched on
    /// disk.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn embedded_forget_and_pairing_refuse_while_keyring_closed_without_clearing_preview_state(
    ) {
        use keeper_daemon::test_support::{holding_tgdrive_routed, Discovers};

        let dir = tempfile::tempdir().expect("dir");
        let hq = holding_tgdrive_routed(dir.path(), |_| {}, Discovers::open()).await;
        hq.mark_keyring_closed(
            None,
            "could not read secret: the keyring is locked".to_owned(),
        );
        keeper_core::registry::set_setting(dir.path(), "account.settings_preview_opt_in", "1")
            .expect("seed preview opt-in");
        keeper_core::registry::set_setting(dir.path(), "account.settings_bound_device_id", "dev-1")
            .expect("seed bound device");

        let forget_err = hq_server_forget_embedded(dir.path(), &hq)
            .await
            .expect_err("forget must refuse while KeyringClosed");
        assert!(
            forget_err.message.contains("desktop keyring is closed"),
            "{}",
            forget_err.message
        );
        let redeem_err =
            hq_pair_redeem_embedded(dir.path(), &hq, "0123456789ABCDEFGHJKMNPQ".to_owned())
                .await
                .expect_err("pair_redeem must refuse while KeyringClosed");
        assert!(
            redeem_err.message.contains("desktop keyring is closed"),
            "{}",
            redeem_err.message
        );
        let offer_err = hq_pair_offer_accept_embedded(dir.path(), &hq)
            .await
            .expect_err("pair_offer_accept must refuse while KeyringClosed");
        assert!(
            offer_err.message.contains("desktop keyring is closed"),
            "{}",
            offer_err.message
        );

        assert_eq!(
            keeper_core::registry::get_setting(dir.path(), "account.settings_preview_opt_in")
                .expect("read opt-in")
                .as_deref(),
            Some("1"),
            "Story S2 preview opt-in must stay intact on KeyringClosed refusal"
        );
        assert_eq!(
            keeper_core::registry::get_setting(dir.path(), "account.settings_bound_device_id")
                .expect("read bound device")
                .as_deref(),
            Some("dev-1"),
            "Story S2 bound device must stay intact on KeyringClosed refusal"
        );
        hq.shutdown().await;
    }
}
