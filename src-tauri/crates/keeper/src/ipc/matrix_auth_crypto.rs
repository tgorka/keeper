//! Matrix authentication (password, OIDC, Beeper), encryption/verification/backup,
//! bridge discovery/login/`bbctl`, session restore, and sign-out IPC commands.

use keeper_core::error::CoreError;
use keeper_core::vm::{
    AccountVm, BackupStatus, BbctlAvailabilityVm, BbctlProgressVm, BridgeDiscoveryVm,
    BridgeHealthSnapshot, BridgeLoginInput, BridgeLoginVm, BridgeNetworkVm, EncryptionStatusBatch,
    IpcError, NewChatResolutionVm, ResolveSupportVm, VerificationFlowVm,
};
use keeper_matrix::auth;
use tauri::ipc::Channel;
use tauri::State;

use super::state::{to_ipc_error, AppState, DesktopBbctlRunner};

/// Return the data-driven bridge catalog (Story 6.1, FR-42). A one-shot read of
/// the embedded, versioned `risk-tiers.json`, projected into the flat set of
/// surfaced [`BridgeNetworkVm`]s (out-of-scope tier excluded). Carries only static
/// non-secret data — no session, network, or discovery I/O. On a malformed embedded
/// data file the `BridgeError` funnels through [`to_ipc_error`] to `internal`
/// (non-retriable) so the Bridges view can show an error state.
#[tauri::command]
pub fn bridge_catalog() -> Result<Vec<BridgeNetworkVm>, IpcError> {
    keeper_matrix::bridges::catalog().map_err(|e| to_ipc_error(e.into()))
}

/// Run zero-config, per-Account bridge discovery (Story 6.2, FR-25, AD-16). A
/// one-shot pass that merges three sources — `thirdparty/protocols`, a known-bot
/// MXID probe, and a joined-room `m.bridge` portal / bot-DM scan — into a per-Network
/// [`BridgeStatus`](keeper_core::vm::BridgeStatus), catalog-gated to the surfaced 6.1
/// networks. Resolves with a [`BridgeDiscoveryVm`] (the account's `homeserver` server
/// name + discovered networks; an empty list is the honest "no bridges found" state,
/// not an error). A homeserver lacking `thirdparty/protocols` degrades to the other
/// two sources rather than erroring. A registered-but-not-live account is activated
/// on demand (the First-Run Wizard reaches discovery right after login, before any
/// room-list subscription). Failures funnel through [`to_ipc_error`]: an account id
/// absent from the registry → `internal` (non-retriable), a total transport failure →
/// `syncUnavailable` (retriable). No bot MXID, token, or session material crosses IPC.
#[tauri::command]
pub async fn bridge_discover(
    state: State<'_, AppState>,
    account_id: String,
) -> Result<BridgeDiscoveryVm, IpcError> {
    state
        .accounts
        .discover_bridges(&state.platform, &account_id)
        .await
        .map_err(to_ipc_error)
}

/// Start a native bridge login for `network_id` (Story 6.3, FR-26, AD-16).
///
/// Connects the [`Provisioning`](keeper_matrix::bridges::transport::provisioning) transport
/// (a data-driven base-URL probe authenticated with the account's Matrix access token as
/// Bearer — the token is read in Rust and never crosses IPC), then streams a
/// [`BridgeLoginVm`] state machine (choosing method → waiting → QR / code entry →
/// success / failure) over `channel` and returns the `session_id` used to submit input /
/// cancel. An unreachable provisioning API or an unknown account funnels through
/// [`to_ipc_error`] (`syncUnavailable` / `internal`). Only rendered VM state crosses IPC.
#[tauri::command]
pub async fn bridge_login_start(
    state: State<'_, AppState>,
    account_id: String,
    network_id: String,
    channel: Channel<BridgeLoginVm>,
) -> Result<u64, IpcError> {
    let sink = Box::new(move |vm: BridgeLoginVm| channel.send(vm).is_ok());
    state
        .accounts
        .start_bridge_login(&state.platform, &account_id, &network_id, sink)
        .await
        .map_err(to_ipc_error)
}

/// Submit input into a running bridge login (Story 6.3): a flow choice (from the
/// choosing-method phase) or the entered field values (from the code-entry phase). A
/// stale `session_id` funnels through [`to_ipc_error`] (`syncUnavailable`). Entered
/// values ride only inside the [`BridgeLoginInput`] and are never logged.
#[tauri::command]
pub async fn bridge_login_submit(
    state: State<'_, AppState>,
    account_id: String,
    session_id: u64,
    input: BridgeLoginInput,
) -> Result<(), IpcError> {
    state
        .accounts
        .submit_bridge_login(&state.platform, &account_id, session_id, input)
        .await
        .map_err(to_ipc_error)
}

/// Cancel a running bridge login (Story 6.3) — the user closed the Sheet / pressed Esc.
/// Drops the session, best-effort POSTs `/login/cancel/{login_id}` on the retained
/// transport (when the login id has resolved), then aborts the driver task. Idempotent —
/// cancelling an unknown session is a no-op.
#[tauri::command]
pub async fn bridge_login_cancel(
    state: State<'_, AppState>,
    account_id: String,
    session_id: u64,
) -> Result<(), IpcError> {
    state
        .accounts
        .cancel_bridge_login(&account_id, session_id)
        .await;
    Ok(())
}

/// Return the `bbctl` self-host capability for the "Run your own bridge" surface
/// (Story 6.7, FR-29). A one-shot read of the embedded `bbctl.json` (guided-install
/// steps + the supported self-hostable networks) plus the live sidecar availability
/// probe, projected into a [`BbctlAvailabilityVm`]. `available: false` renders the
/// guided-install branch and everything else in keeper keeps working. No token,
/// session, or process material crosses IPC. A malformed embedded data file funnels
/// through [`to_ipc_error`] (`internal`).
#[tauri::command]
pub fn bbctl_availability(state: State<'_, AppState>) -> Result<BbctlAvailabilityVm, IpcError> {
    let runner = DesktopBbctlRunner::new(state.platform.clone());
    state
        .accounts
        .bbctl_availability(&runner)
        .map_err(to_ipc_error)
}

/// Start a `bbctl` self-hosted-bridge run for `network_id` (Story 6.7, FR-29, AD-16).
///
/// Gates the request in the core FIRST (defense in depth): the account must be Beeper
/// (read from the durable, non-secret registry `provider` — never a token) and the
/// network must be self-hostable, else an honest [`BridgeError::Bbctl`] funnels
/// through [`to_ipc_error`] before anything spawns. Then registers the run session in
/// the runs registry **before** spawning the driver task (insert-then-spawn), dedupes
/// an already-in-flight run for the same `(account, network)` (replacing it rather
/// than spawning a second unsupervised daemon), and streams a [`BbctlProgressVm`]
/// stepper (checking → registering → starting → running → success/failure) over
/// `channel`, returning the `sessionId` used to cancel. Only rendered VM state
/// crosses IPC — no token, no raw `bbctl` log line.
#[tauri::command]
pub async fn bbctl_run_start(
    state: State<'_, AppState>,
    account_id: String,
    network_id: String,
    channel: Channel<BbctlProgressVm>,
) -> Result<u64, IpcError> {
    // Gate + resolve the network in the core before any spawn.
    let network = state
        .accounts
        .bbctl_run_start(&state.platform, &account_id, &network_id)
        .map_err(to_ipc_error)?;

    let runner = DesktopBbctlRunner::new(state.platform.clone());
    let sink: keeper_matrix::bridges::bbctl::BbctlSink =
        Box::new(move |vm: BbctlProgressVm| channel.send(vm).is_ok());

    let registry = state.bbctl_runs.clone();
    let session_id = registry.next_id();

    let bbctl_name = network.bbctl_name.clone();
    let network_owned = network_id.clone();
    let account_owned = account_id.clone();
    let reaper = registry.clone();
    // Reserve the target (aborting any prior in-flight run for it), spawn the driver,
    // and register its abort handle — atomically under one lock, so a racing second
    // start always dedupes and a fast-terminating task cannot leak a resident handle.
    registry.start(&account_id, &network_id, session_id, move || {
        tokio::spawn(async move {
            keeper_matrix::bridges::bbctl::run_self_hosted(
                &runner,
                &network_owned,
                &bbctl_name,
                sink,
            )
            .await;
            // A naturally-completed run reaps its own registry entry.
            reaper.finish(&account_owned, &network_owned, session_id);
        })
        .abort_handle()
    });

    Ok(session_id)
}

/// Cancel a running `bbctl` self-hosted-bridge run (Story 6.7) — the user closed the
/// run Sheet. Aborts the driver task and removes it from the runs registry.
/// Idempotent — cancelling an unknown session is a no-op. (The launched `bbctl run`
/// daemon is launch-and-leave, so this only tears down keeper's streaming task, not
/// the already-detached bridge process — supervision is out of scope, v1.x.)
#[tauri::command]
pub fn bbctl_run_cancel(state: State<'_, AppState>, session_id: u64) -> Result<(), IpcError> {
    state.bbctl_runs.cancel(session_id);
    Ok(())
}

/// Resolve-or-create the Bridge Bot DM room for `network_id` (Story 6.4, FR-27,
/// UX-DR19) and return its room id, so the frontend can navigate straight to the raw
/// Bridge Bot chat — the manual escape hatch offered from the card Manage menu and a
/// login failure. An unknown account funnels through [`to_ipc_error`] (`internal`); an
/// unresolvable / uncreatable bot DM funnels to `syncUnavailable` (retriable). No bot
/// MXID or session material crosses IPC — only the non-secret room id. `bot` names
/// the bridge instance's bot localpart; absent, the network's default bot.
#[tauri::command]
pub async fn bridge_bot_room(
    state: State<'_, AppState>,
    account_id: String,
    network_id: String,
    bot: Option<String>,
) -> Result<String, IpcError> {
    state
        .accounts
        .bridge_bot_room(&state.platform, &account_id, &network_id, bot.as_deref())
        .await
        .map_err(to_ipc_error)
}

/// Return the data-driven new-chat resolve capability for `network_id` (Story 6.6,
/// FR-32). A pure, I/O-free projection of the embedded `resolve-support.json`
/// (override-or-default) into a [`ResolveSupportVm`] — the frontend disables the
/// identifier field and shows "not supported on {Network}" upfront when `supported`
/// is `false`, before any resolve call. A malformed embedded data file funnels
/// through [`to_ipc_error`] to `internal`.
#[tauri::command]
pub fn bridge_resolve_support(
    state: State<'_, AppState>,
    network_id: String,
) -> Result<ResolveSupportVm, IpcError> {
    state
        .accounts
        .bridge_resolve_support(&network_id)
        .map_err(to_ipc_error)
}

/// Resolve a new-chat `identifier` on `network_id` through the bridge's provisioning
/// API (Story 6.6, FR-32) and return the portal room id to open. The Rust core
/// connects the provisioning transport (Matrix access token as Bearer, read in Rust
/// and never crossing IPC), calls `resolve_identifier` then `create_dm` only if no DM
/// exists yet, and returns a [`NewChatResolutionVm`] carrying only the non-secret
/// room id (opened verbatim via `roomsStore.selectRoom`). Failures funnel through
/// [`to_ipc_error`]: an unknown account → `internal`; a bot-only account or an
/// unresolvable identifier → `syncUnavailable` (retriable) with the bridge's own
/// verbatim message, so the dialog can render "Not found on {Network}" and retain the
/// input.
#[tauri::command]
pub async fn resolve_bridge_identifier(
    state: State<'_, AppState>,
    account_id: String,
    network_id: String,
    identifier: String,
) -> Result<NewChatResolutionVm, IpcError> {
    state
        .accounts
        .resolve_bridge_identifier(&state.platform, &account_id, &network_id, &identifier)
        .await
        .map_err(to_ipc_error)
}

/// Subscribe to live bridge-session health across every active account (Story 6.5,
/// FR-28, NFR-6, AD-16, UX-DR8/UX-DR11).
///
/// Bootstraps the monitored (logged-in) sessions from each account's discovery pass,
/// spawns a per-account health monitor (management-room notice classifier + a bounded
/// liveness tick), and streams a whole-set [`BridgeHealthSnapshot`] over `channel` —
/// the bootstrap snapshot on subscribe, then only on a per-session state change
/// (diffed). Returns the subscription id; [`bridge_unsubscribe_health`] tears it down.
/// Health is computed entirely in Rust — the frontend mirrors the stream and never
/// re-derives it. No bot MXID, token, or session material crosses IPC — only non-secret
/// render data. Best-effort: a per-account discovery/monitor failure is skipped, so
/// subscription never rejects.
#[tauri::command]
pub async fn bridge_subscribe_health(
    state: State<'_, AppState>,
    channel: Channel<BridgeHealthSnapshot>,
) -> Result<u64, IpcError> {
    let sink = Box::new(move |snapshot: BridgeHealthSnapshot| channel.send(snapshot).is_ok());
    // Thread the shared `Platform` port so the health machine's FR-28 leg can post the
    // native bridge-disconnected notification (Story 10.4). The notify config lives on the
    // AccountManager and is bound to the aggregator inside `subscribe_bridge_health`.
    Ok(state
        .accounts
        .subscribe_bridge_health(state.platform.clone(), sink)
        .await)
}

/// Unsubscribe the bridge-health subscription (Story 6.5), draining every per-account
/// monitor (aborting its tick + removing its management-room handlers). Idempotent — a
/// mismatched/unknown id is a no-op.
#[tauri::command]
pub async fn bridge_unsubscribe_health(
    state: State<'_, AppState>,
    subscription_id: u64,
) -> Result<(), IpcError> {
    state
        .accounts
        .unsubscribe_bridge_health(subscription_id)
        .await;
    Ok(())
}

/// Password login command (FR-1, FR-5).
///
/// Delegates the full ordered flow (store-less SSS probe → persistent login →
/// Keychain + registry, with rollback on failure) to `keeper-core`. The
/// `password` argument is transient: it drives the SDK login only and is never
/// returned, stored, or logged. On success resolves to a non-secret
/// [`AccountVm`]; on failure funnels the `CoreError` through [`to_ipc_error`].
#[tauri::command]
pub async fn login_password(
    state: State<'_, AppState>,
    homeserver: String,
    username: String,
    password: String,
) -> Result<AccountVm, IpcError> {
    let mut added =
        auth::login_password(state.platform.as_ref(), &homeserver, &username, &password)
            .await
            .map_err(to_ipc_error)?;
    // The account travels in the person's `matrix.toml` (Epic 84, AD-325),
    // and takes the preferences a restore kept for it (Epic 85).
    state.accounts.clear_boot_restorable();
    crate::account_ipc::matrix_account_added(&state, &mut added);
    Ok(added)
}

/// OIDC (OAuth 2.0 / MSC3861) login command (Story 2.2).
///
/// Runs the shared add-account flow with the OIDC mechanism: the whole browser
/// round-trip (open the authorization page, await the `dev.tgorka.keeper:/oauth/callback`
/// redirect, finish the token exchange) happens inside the core `authenticate`
/// step. On iOS the page opens in the sign-in sheet, so the identity
/// provider's session from the account sign-in carries over (AD-331);
/// elsewhere the default browser opens — where the account signed in too, so
/// the session carries over there — and the deep link returns.
/// The pending flow is keyed by its OAuth `state` in the shared registry so the
/// sheet or the deep-link `on_open_url` handler can route the callback back to
/// it; a concurrent `cancel_oidc` aborts it. While it waits, the authorization
/// page goes to `on_link` — before the browser is asked for it, again with a
/// sentence when the browser or the sign-in sheet could not be opened (the
/// sign-in keeps waiting), and `null` when the sign-in ends, however it ends —
/// so the login screen can offer it to copy by hand (story 102.9, R470,
/// R480). On success resolves to a non-secret [`AccountVm`]; on failure
/// (unsupported / timed-out / cancelled / failed / non-SSS) funnels the
/// `CoreError` through [`to_ipc_error`]. No token or authorization `code`
/// ever crosses back to JavaScript.
#[tauri::command]
pub async fn login_oidc(
    state: State<'_, AppState>,
    homeserver: String,
    on_link: Channel<Option<keeper_core::sign_in_link::SignInLinkVm>>,
) -> Result<AccountVm, IpcError> {
    let cancel = state.oauth_flows.cancel_latch();
    sign_in_oidc(
        &state,
        &homeserver,
        |_flow: u64, link: Option<&keeper_core::sign_in_link::SignInLinkVm>| {
            if let Err(error) = on_link.send(link.cloned()) {
                tracing::warn!(%error, "login: the sign-in link did not reach the screen");
            }
        },
        cancel,
    )
    .await
    .map_err(to_ipc_error)
}

/// The OIDC login's body, for the command and for the one single sign-on a
/// restore starts by itself (AD-329). `on_link` takes the sign-in's
/// authorization page to the surface that started it — the login screen's
/// channel, or the account's restore line — and `None` when it ends.
/// `cancel` was taken from `state.oauth_flows` when the sign-in started, so
/// `cancel_oidc` reaches it before its flow is registered too (R500).
pub(crate) async fn sign_in_oidc(
    state: &AppState,
    homeserver: &str,
    on_link: impl Fn(u64, Option<&keeper_core::sign_in_link::SignInLinkVm>) + Send + Sync,
    cancel: keeper_oidc::oauth::CancelLatch,
) -> Result<AccountVm, CoreError> {
    let browser =
        crate::web_auth::MatrixSignIn::new(state.platform.as_ref(), state.oauth_flows.clone());
    let shows = keeper_core::sign_in_link::ShowsSignInLink::new(&browser, on_link);
    // Its sheet closes when its flow ends, by the registry's end hook
    // (`web_auth::close_sheets_when_flows_end`).
    let mut added = auth::login_oidc(&shows, homeserver, state.oauth_flows.clone(), cancel).await?;
    state.accounts.clear_boot_restorable();
    crate::account_ipc::matrix_account_added(state, &mut added);
    Ok(added)
}

/// Cancel any in-progress Matrix OIDC flow(s) (Story 2.2).
///
/// Aborts every pending flow in the Matrix registry (there is at most one
/// add-account flow at a time in the UI); the awaiting `authenticate` resolves
/// as cancelled, `add_account` rolls back, and the UI returns quietly to the
/// form. The cancel is latched, so a sign-in still discovering its server —
/// the login screen's, or the one a restore started — ends as cancelled
/// without opening a browser (story 102.9, R500). An organisation-account
/// sign-in waits in its own registry and is not touched. Idempotent — with
/// no pending flow it is a no-op.
#[tauri::command]
pub fn cancel_oidc(state: State<'_, AppState>) -> Result<(), IpcError> {
    state.oauth_flows.cancel_all();
    Ok(())
}

/// Request a Beeper email login code (Story 2.3, step 1). Delegates to the core,
/// which runs `POST /user/login` → `POST /user/login/email` and stores the
/// intermediate request id (keyed by `email`) in the registry so it never
/// crosses IPC. Resolves on success (a code has been emailed); any Beeper failure
/// funnels through [`to_ipc_error`] to the retriable `beeperUnavailable` code. No
/// bearer token, request id, or JWT ever crosses back to JavaScript.
#[tauri::command]
pub async fn beeper_request_code(
    state: State<'_, AppState>,
    email: String,
) -> Result<(), IpcError> {
    state
        .beeper_flows
        .request_code(&email)
        .await
        .map_err(to_ipc_error)
}

/// Complete a Beeper email-code login (Story 2.3, step 2). Delegates to the core,
/// which takes the stored request id for `email`, runs `POST
/// /user/login/response` to obtain the JWT, then completes login via
/// `org.matrix.login.jwt` through the shared add-account pipeline (store-less SSS
/// gate → persistent store → Keychain → registry, with rollback on failure). On
/// success resolves to a non-secret [`AccountVm`]; any Beeper failure (including
/// an abandoned flow with no stored request id) funnels through [`to_ipc_error`]
/// to the retriable `beeperUnavailable` code. The emailed `code` is transient —
/// never returned, stored, or logged.
#[tauri::command]
pub async fn login_beeper(
    state: State<'_, AppState>,
    email: String,
    code: String,
) -> Result<AccountVm, IpcError> {
    let mut added = state
        .beeper_flows
        .login(state.platform.as_ref(), &email, &code)
        .await
        .map_err(to_ipc_error)?;
    state.accounts.clear_boot_restorable();
    crate::account_ipc::matrix_account_added(&state, &mut added);
    Ok(added)
}

/// Cancel the in-progress Beeper login flow for `email` (Story 2.3). Drops that
/// flow's pending request id so no residue lingers; other in-flight Beeper
/// logins are untouched and nothing is persisted. Idempotent — with no pending
/// flow for `email` it is a no-op.
#[tauri::command]
pub fn cancel_beeper(state: State<'_, AppState>, email: String) -> Result<(), IpcError> {
    state.beeper_flows.cancel(&email);
    Ok(())
}

/// Persist the app-wide at-rest encryption posture (Story 2.6, AD-22). Writes
/// `on`/`off` to the `settings` table in `keeper.db`. Sync — the value is a
/// non-secret app-wide flag; the per-account passphrase is generated and stored
/// (in the OS secret store only) later, inside `add_account`. Turning it on is
/// refused where that store forgets secrets at logout (Linux without a Secret
/// Service, `DesktopVm.passphraseRefusal`): the passphrase would be lost and the
/// encrypted stores with it. Failures funnel through [`to_ipc_error`].
#[tauri::command]
pub fn set_encryption_posture(state: State<'_, AppState>, enabled: bool) -> Result<(), IpcError> {
    if enabled {
        if let Some(refusal) = crate::desktop_facts::passphrase_refusal() {
            return Err(to_ipc_error(CoreError::Unsupported(refusal.to_owned())));
        }
    }
    auth::set_encryption_posture(state.platform.as_ref(), enabled).map_err(to_ipc_error)
}

/// Read the app-wide at-rest encryption posture (Story 2.6). Resolves to
/// `Some(true)` (on), `Some(false)` (off), or `None` (unchosen — the fresh-install
/// state that gates the first-run choice). `Option<bool>` serializes to
/// `boolean | null` across IPC. Failures funnel through [`to_ipc_error`].
#[tauri::command]
pub fn encryption_posture(state: State<'_, AppState>) -> Result<Option<bool>, IpcError> {
    auth::get_encryption_posture(state.platform.as_ref()).map_err(to_ipc_error)
}

/// Subscribe to an account's encryption (device-verification) status (Story 3.1,
/// AD-8).
///
/// Lazily activates the account (reusing the room-list/timeline/connection path),
/// then streams [`EncryptionStatusBatch`]es over `channel` — an initial snapshot
/// of the current status, then deduped changes — and returns the subscription id.
/// The sink forwards each batch to the channel; a closed channel simply drops the
/// batch (the frontend has unsubscribed). An activation failure funnels through
/// [`to_ipc_error`] to the existing `SyncUnavailable` code.
#[tauri::command]
pub async fn encryption_status_subscribe(
    state: State<'_, AppState>,
    account_id: String,
    channel: Channel<EncryptionStatusBatch>,
) -> Result<u64, IpcError> {
    let sink = Box::new(move |batch: EncryptionStatusBatch| channel.send(batch).is_ok());
    state
        .accounts
        .subscribe_encryption_status(&state.platform, &account_id, sink)
        .await
        .map_err(to_ipc_error)
}

/// Unsubscribe exactly one encryption-status subscription, aborting its producer
/// task (AD-19). Other account state is untouched. Idempotent.
#[tauri::command]
pub async fn encryption_status_unsubscribe(
    state: State<'_, AppState>,
    account_id: String,
    subscription_id: u64,
) -> Result<(), IpcError> {
    state
        .accounts
        .unsubscribe_encryption_status(&account_id, subscription_id)
        .await;
    Ok(())
}

/// Subscribe to an account's interactive device self-verification flow (Story
/// 3.2, FR-14, AD-1, AD-8).
///
/// Lazily activates the account, then streams [`VerificationFlowVm`] snapshots
/// over `channel` — the flow's state machine (waiting → compare emoji / show QR →
/// confirmed → done/cancelled/failed). An *incoming* request (the peer started it)
/// surfaces here as a `Requested` snapshot so the UI can auto-open the modal. The
/// sink forwards each snapshot to the channel; a closed channel drops the snapshot
/// (the frontend unsubscribed). NO `Verification`/SAS/QR object, key, or plaintext
/// crosses IPC — only the rendered VM. Activation failure funnels through
/// [`to_ipc_error`] to `SyncUnavailable`.
#[tauri::command]
pub async fn verification_subscribe(
    state: State<'_, AppState>,
    account_id: String,
    channel: Channel<VerificationFlowVm>,
) -> Result<u64, IpcError> {
    let sink = Box::new(move |vm: VerificationFlowVm| channel.send(vm).is_ok());
    state
        .accounts
        .subscribe_verification(&state.platform, &account_id, sink)
        .await
        .map_err(to_ipc_error)
}

/// Unsubscribe exactly one verification subscription, aborting its producer task
/// and clearing the account's flow sender (AD-19). Idempotent.
#[tauri::command]
pub async fn verification_unsubscribe(
    state: State<'_, AppState>,
    account_id: String,
    subscription_id: u64,
) -> Result<(), IpcError> {
    state
        .accounts
        .unsubscribe_verification(&account_id, subscription_id)
        .await;
    Ok(())
}

/// Start an interactive self-verification from keeper against the user's other
/// session (Story 3.2, FR-14). Requests the verification in Rust and feeds the new
/// flow id into the live verification producer so it streams over the existing
/// verification subscription. Requires an active verification subscription.
/// Failures funnel through [`to_ipc_error`] to `VerificationFailed`.
#[tauri::command]
pub async fn verification_start(
    state: State<'_, AppState>,
    account_id: String,
) -> Result<(), IpcError> {
    state
        .accounts
        .verification_start(&account_id)
        .await
        .map_err(to_ipc_error)
}

/// Accept an incoming verification request the peer started (Story 3.2). Moves the
/// flow from `Requested` to `Ready`. Failures funnel through [`to_ipc_error`].
#[tauri::command]
pub async fn verification_accept(
    state: State<'_, AppState>,
    account_id: String,
    flow_id: String,
) -> Result<(), IpcError> {
    state
        .accounts
        .verification_accept(&account_id, &flow_id)
        .await
        .map_err(to_ipc_error)
}

/// Start the emoji/SAS sub-flow on a ready request (Story 3.2). The SAS state
/// transition arrives over the verification stream. Failures funnel through
/// [`to_ipc_error`].
#[tauri::command]
pub async fn verification_start_sas(
    state: State<'_, AppState>,
    account_id: String,
    flow_id: String,
) -> Result<(), IpcError> {
    state
        .accounts
        .verification_start_sas(&account_id, &flow_id)
        .await
        .map_err(to_ipc_error)
}

/// Confirm the SAS emoji match on our side (Story 3.2). On both sides confirming,
/// the SDK completes verification and 3.1's `verification_state()` stream flips the
/// account to `Verified`. Failures funnel through [`to_ipc_error`].
#[tauri::command]
pub async fn verification_confirm(
    state: State<'_, AppState>,
    account_id: String,
    flow_id: String,
) -> Result<(), IpcError> {
    state
        .accounts
        .verification_confirm(&account_id, &flow_id)
        .await
        .map_err(to_ipc_error)
}

/// Signal that the SAS emoji do NOT match (Story 3.2). Cancels the flow with the
/// SDK mismatch code, which surfaces as `Failed`. Failures funnel through
/// [`to_ipc_error`].
#[tauri::command]
pub async fn verification_mismatch(
    state: State<'_, AppState>,
    account_id: String,
    flow_id: String,
) -> Result<(), IpcError> {
    state
        .accounts
        .verification_mismatch(&account_id, &flow_id)
        .await
        .map_err(to_ipc_error)
}

/// Cancel the verification flow (Story 3.2) — the user closed the modal / pressed
/// Esc. Cancels the active SAS or the request; a missing flow is a no-op. Failures
/// funnel through [`to_ipc_error`].
#[tauri::command]
pub async fn verification_cancel(
    state: State<'_, AppState>,
    account_id: String,
    flow_id: String,
) -> Result<(), IpcError> {
    state
        .accounts
        .verification_cancel(&account_id, &flow_id)
        .await
        .map_err(to_ipc_error)
}

/// Subscribe to an account's server-side key-backup status (Story 3.3, FR-14,
/// AD-8).
///
/// Lazily activates the account (reusing the shared session path), then streams
/// [`BackupStatus`] snapshots over `channel` — an initial snapshot of the current
/// status, then deduped changes — and returns the subscription id. The sink
/// forwards each status to the channel; a closed channel drops the status (the
/// frontend unsubscribed). NO recovery key or secret-storage material crosses IPC
/// — only the enum tag. An activation failure funnels through [`to_ipc_error`] to
/// the existing `SyncUnavailable` code.
#[tauri::command]
pub async fn backup_status_subscribe(
    state: State<'_, AppState>,
    account_id: String,
    channel: Channel<BackupStatus>,
) -> Result<u64, IpcError> {
    let sink = Box::new(move |status: BackupStatus| channel.send(status).is_ok());
    state
        .accounts
        .subscribe_backup_status(&state.platform, &account_id, sink)
        .await
        .map_err(to_ipc_error)
}

/// Unsubscribe exactly one backup-status subscription, aborting its backend
/// producer task (AD-19). Other account state is untouched. Idempotent.
#[tauri::command]
pub async fn backup_status_unsubscribe(
    state: State<'_, AppState>,
    account_id: String,
    subscription_id: u64,
) -> Result<(), IpcError> {
    state
        .accounts
        .unsubscribe_backup_status(&account_id, subscription_id)
        .await;
    Ok(())
}

/// Enable server-side key backup for the account (Story 3.3, FR-14). Delegates to
/// the core, which creates the backup + secret store and returns the base58
/// **recovery key** *once* — the deliberate boundary exception, meant for the
/// human to save (shown once in `mono`). A race with an existing server backup
/// funnels through [`to_ipc_error`] to the named `backupExists` code so the modal
/// can offer restore; any other failure maps to `backupFailed`. The recovery key
/// is never logged.
#[tauri::command]
pub async fn backup_enable(
    state: State<'_, AppState>,
    account_id: String,
) -> Result<String, IpcError> {
    state
        .accounts
        .backup_enable(&account_id)
        .await
        .map_err(to_ipc_error)
}

/// Restore from server-side key backup with a recovery key (Story 3.3, FR-14).
/// Delegates to the core, which opens the secret store and imports secrets; the
/// SDK then downloads room keys automatically, so 3.1's streams re-render
/// previously-undecryptable rows with no extra code. An invalid key funnels
/// through [`to_ipc_error`] to a *named* code (`backupMalformedKey` vs
/// `backupIncorrectKey`), never a generic failure. The recovery key is never
/// logged.
#[tauri::command]
pub async fn backup_restore(
    state: State<'_, AppState>,
    account_id: String,
    recovery_key: String,
) -> Result<(), IpcError> {
    state
        .accounts
        .backup_restore(&account_id, &recovery_key)
        .await
        .map_err(to_ipc_error)
}

/// Save a recovery key to the OS Keychain (Story 3.3, FR-14) — the user's opt-in
/// after seeing the key once. Delegates to the core, which writes it at
/// `recovery_key/<account_id>` via the [`Platform`] keychain port. A write
/// failure funnels through [`to_ipc_error`] so the modal can keep the key visible
/// for manual copy. The recovery key is never logged.
#[tauri::command]
pub async fn backup_save_recovery_key(
    state: State<'_, AppState>,
    account_id: String,
    recovery_key: String,
) -> Result<(), IpcError> {
    state
        .accounts
        .backup_save_recovery_key(&state.platform, &account_id, &recovery_key)
        .await
        .map_err(to_ipc_error)
}

/// Read a previously-saved recovery key from the OS Keychain (Story 3.3) to
/// prefill the restore textarea, or `None` if none was saved. `Option<String>`
/// serializes to `string | null` across IPC. Failures funnel through
/// [`to_ipc_error`]. The recovery key is never logged.
#[tauri::command]
pub async fn backup_saved_recovery_key(
    state: State<'_, AppState>,
    account_id: String,
) -> Result<Option<String>, IpcError> {
    state
        .accounts
        .backup_saved_recovery_key(&state.platform, &account_id)
        .await
        .map_err(to_ipc_error)
}

/// Report every persisted account that can be restored on launch (FR-8, AD-20).
/// Identity only — delegates to the core, which lists the registry rows and
/// returns each whose Keychain session is present as a non-secret [`AccountVm`]
/// (with hue). Resolves to an empty array on a cold install; a row whose session
/// is gone is skipped, not fatal. No eager activation: the lazy inbox subscribe
/// restores each session. Failures funnel through [`to_ipc_error`].
#[tauri::command]
pub async fn session_restore(state: State<'_, AppState>) -> Result<Vec<AccountVm>, IpcError> {
    state
        .accounts
        .restore_accounts(state.platform.as_ref())
        .map_err(to_ipc_error)
}

/// Sign out an account locally (AD-10, Story 1.8). Delegates to the core, which
/// tears down the account's live supervision tasks then deletes exactly its SDK
/// store dir, Keychain session entry, and registry row — no server-side logout,
/// works offline, and is idempotent whether or not the account was ever
/// activated. On iOS it first asks the homeserver, best effort, to drop this
/// phone's pusher (`push_ios::pusher_ids`, R340). Failures funnel through
/// [`to_ipc_error`].
#[tauri::command]
pub async fn sign_out(state: State<'_, AppState>, account_id: String) -> Result<(), IpcError> {
    #[cfg(target_os = "ios")]
    let pusher = crate::push_ios::pusher_ids();
    #[cfg(target_os = "android")]
    let pusher = state
        .platform
        .data_dir()
        .ok()
        .and_then(|dir| crate::push_android::pusher_ids(&dir));
    #[cfg(not(any(target_os = "ios", target_os = "android")))]
    let pusher = None;
    let signed_out = state
        .accounts
        .sign_out(&state.platform, &account_id, pusher)
        .await;
    // Its rooms are gone here whether or not all of its files could be removed.
    crate::messages_window::account_ended(&account_id);
    signed_out.map_err(to_ipc_error)?;
    // The account leaves the person's `matrix.toml` for this device.
    crate::account_ipc::note_local_change();
    Ok(())
}

/// Deliberately delete one account's local archive (Story 5.7, FR-6). Delegates
/// to the core, which routes the purge through the single serialized archive
/// writer so only the target account's `events` rows and `events_fts` entries are
/// removed — every other account's history stays intact. This is the destructive
/// counterpart to the default keep-archive [`sign_out`]; the caller signs out
/// first, then invokes this. Failures funnel through [`to_ipc_error`].
#[tauri::command]
pub async fn delete_account_archive(
    state: State<'_, AppState>,
    account_id: String,
) -> Result<(), IpcError> {
    tracing::info!(account_id = %account_id, "ipc: delete_account_archive");
    state
        .accounts
        .delete_account_archive(&account_id)
        .await
        .map_err(to_ipc_error)
}
