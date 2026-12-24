//! Password login with Simplified Sliding Sync verification (FR-1, FR-5, AD-3).
//!
//! The full ordered flow: a **store-less** SSS capability probe runs *first*
//! (nothing is persisted); only if the homeserver supports Simplified Sliding
//! Sync (MSC4186) does keeper generate a ULID account id, open a persistent
//! SQLite store at `accounts/<ulid>/sdk/`, log in, store the session in the
//! macOS Keychain, and write one non-secret row into `keeper.db`.
//!
//! Any failure *after* the persistent store directory is created rolls back:
//! the store dir is removed, any Keychain entry is deleted, and no `keeper.db`
//! row is written — so a non-SSS/unreachable/rejected server leaves **zero**
//! persistent state and there is never a half-configured account.

use std::sync::Arc;
use std::time::Duration;

/// Beeper unofficial email-code login (Story 2.3, AD-17). All `api.beeper.com`
/// HTTP is confined to this submodule; the rest of `auth` (the shared
/// [`add_account`] orchestration, [`StoredSession`], rollback) is reused
/// unchanged. Re-exported below so the shell references
/// `keeper_matrix::auth::{BeeperFlowRegistry, …}` alongside the other providers.
pub mod beeper;

pub use beeper::{BeeperAuthProvider, BeeperFlowRegistry, BEEPER_API_BASE, BEEPER_HOMESERVER};

use matrix_sdk::authentication::matrix::MatrixSession;
use matrix_sdk::authentication::oauth::registration::{
    ApplicationType, ClientMetadata, Localized, OAuthGrantType,
};
use matrix_sdk::authentication::oauth::{
    ClientId, ClientRegistrationData, OAuthSession, UserSession,
};
use matrix_sdk::authentication::AuthSession;
use matrix_sdk::ruma::api::client::session::get_login_types::v3::LoginType;
use matrix_sdk::ruma::api::FeatureFlag;
use matrix_sdk::store::RoomLoadSettings;
use matrix_sdk::Client;
use ulid::Ulid;

use keeper_core::error::{AuthError, CoreError};
use keeper_core::platform::Platform;
use keeper_core::registry;
use keeper_core::vm::{AccountVm, Provider};
use keeper_oidc::oauth::{
    address_of, redirect_uri, within_reach, CancelLatch, OAuthCallback, OAuthFlowRegistry,
};

/// The client's home-page URL, advertised during dynamic client registration.
const CLIENT_URI: &str = "https://keeper.tgorka.dev/";

/// Human-readable client name presented to the user on the consent screen.
const CLIENT_NAME: &str = "keeper";

/// Build the dynamic client-registration metadata for keeper as a public native
/// client (RFC 7591 automatic registration).
///
/// `ApplicationType::Native`, a single `AuthorizationCode` grant with the
/// `dev.tgorka.keeper:/oauth/callback` redirect, the required `client_uri`, and a
/// `client_name`. The SDK's serializer forces `token_endpoint_auth_method:
/// "none"` and adds `refresh_token` + `response_types: ["code"]`, so no
/// confidential secret is ever embedded.
pub fn registration_data() -> Result<ClientRegistrationData, CoreError> {
    let redirect = redirect_uri()?;
    let client_uri = url::Url::parse(CLIENT_URI)
        .map_err(|e| CoreError::Internal(format!("invalid OAuth client URI: {e}")))?;

    let mut metadata = ClientMetadata::new(
        ApplicationType::Native,
        vec![OAuthGrantType::AuthorizationCode {
            redirect_uris: vec![redirect],
        }],
        Localized::new(client_uri, []),
    );
    metadata.client_name = Some(Localized::new(CLIENT_NAME.to_owned(), []));

    let raw = matrix_sdk::ruma::serde::Raw::new(&metadata)
        .map_err(|e| CoreError::Internal(format!("could not serialize client metadata: {e}")))?;
    Ok(ClientRegistrationData::from(raw))
}

/// How long an OIDC browser round-trip may take before it is abandoned as timed
/// out. Long enough for a real consent (including a fresh login on the IdP),
/// short enough that an abandoned flow never hangs the add-account UI forever.
const OAUTH_TIMEOUT: Duration = Duration::from_secs(300);

/// The mechanism-specific credential→session step of an account add (AD-17).
///
/// Every login mechanism (password here; OIDC and Beeper in Stories 2.2/2.3)
/// implements exactly this narrow seam: given a freshly-built persistent
/// `Client`, authenticate it so that `client.matrix_auth().session()` is
/// populated afterwards. Everything else — the SSS capability gate, store-dir
/// creation, Keychain persistence, the registry row, hue assignment, and
/// rollback on failure — lives once in [`add_account`] and is shared across all
/// impls, so a new mechanism never re-implements the orchestration.
///
/// Kept intentionally free of `#[async_trait]` (no new dependency): native
/// `async fn` in traits suffices because [`add_account`] dispatches statically
/// over a concrete provider.
///
/// The error type is [`CoreError`] (not the narrower [`AuthError`]) so a
/// mechanism can surface a platform / internal failure faithfully; the password
/// impl only ever returns [`AuthError`] cases, which [`CoreError`] absorbs via
/// its `From` impl.
pub trait AuthProvider {
    /// Authenticate `client`. On success the client must carry a live session
    /// (`client.session().is_some()`).
    ///
    /// `platform` is provided so a mechanism can drive an OS side effect during
    /// authentication — the OIDC impl uses it to open the OAuth authorization
    /// URL in the system browser. The password impl ignores it.
    fn authenticate(
        &self,
        client: &Client,
        platform: &dyn Platform,
    ) -> impl std::future::Future<Output = Result<(), CoreError>> + Send;

    /// The durable login-mechanism tag for this provider (Story 2.5). Stamped by
    /// [`add_account`] into the `keeper.db` registry row and the [`AccountVm`] so
    /// provider-specific UI keys off a stable discriminant, not the homeserver.
    fn provider(&self) -> Provider;

    /// The person's Cancel for this add, when the mechanism has one. The
    /// store-less probe races it, so a Cancel pressed while the homeserver
    /// is still being reached ends the add at once (R541-02).
    fn cancel(&self) -> Option<&CancelLatch> {
        None
    }
}

/// The password `AuthProvider` — the first and, in Story 2.1, only impl.
///
/// Holds the transient username/password for exactly one login. The password is
/// never persisted, never returned, and never logged (only borrowed to drive the
/// SDK login), so a `PasswordAuthProvider` value is dropped as soon as the add
/// completes.
pub struct PasswordAuthProvider<'a> {
    /// The Matrix username (localpart or full user id).
    pub username: &'a str,
    /// The transient password — borrowed for the single login only.
    pub password: &'a str,
}

impl AuthProvider for PasswordAuthProvider<'_> {
    async fn authenticate(
        &self,
        client: &Client,
        _platform: &dyn Platform,
    ) -> Result<(), CoreError> {
        let auth = client.matrix_auth();

        // Pre-login supported-flows probe (DW-2): a homeserver with password
        // login disabled returns M_FORBIDDEN on login_username — the same errcode
        // as a wrong password — so `map_login_error` alone cannot tell the two
        // apart. Query GET /login up front and, only when the probe *definitively*
        // shows the homeserver does not advertise `m.login.password`, classify it
        // as UnsupportedLoginType before wasting a login attempt. A probe
        // transport/HTTP failure is non-fatal: log and fall through to the real
        // login, whose own error (via `map_login_error`) stays authoritative — so
        // the probe never turns a would-succeed login into a spurious failure.
        match auth.get_login_types().await {
            Ok(types) if !flows_include_password(&types.flows) => {
                return Err(AuthError::UnsupportedLoginType(
                    "homeserver does not offer m.login.password".to_owned(),
                )
                .into());
            }
            Ok(_) => {}
            Err(e) => {
                tracing::info!(error = %e, "login-types probe failed; proceeding to login attempt")
            }
        }

        auth.login_username(self.username, self.password)
            .initial_device_display_name("keeper")
            .send()
            .await
            .map_err(|e| map_login_error(&e))?;
        Ok(())
    }

    fn provider(&self) -> Provider {
        Provider::Password
    }
}

/// The OIDC (OAuth 2.0 / MSC3861) `AuthProvider` (Story 2.2, AD-17).
///
/// Drives matrix-sdk's `client.oauth()` flow: dynamic client registration →
/// authorization URL → open the system browser (via the [`Platform`] port) →
/// await the `dev.tgorka.keeper:/oauth/callback?code&state` deep link (matched by the
/// registry) → `finish_login`. The entire browser round-trip runs inside a
/// single [`AuthProvider::authenticate`] call because matrix-sdk stashes the
/// PKCE verifier / state in the in-memory `OAuth` handle, so `build()` and
/// `finish_login()` must use the same live `Client`.
///
/// Holds an `Arc<OAuthFlowRegistry>` so the shell's deep-link handler can route
/// the incoming callback to this flow by its OAuth `state`, and the
/// [`CancelLatch`] the sign-in took when it started, so a Cancel pressed while
/// the server is still discovered — before the flow is in the registry — ends
/// it before any browser opens (story 102.9, R500).
pub struct OidcAuthProvider {
    /// The shared in-flight callback registry (register/resolve/cancel).
    pub flows: Arc<OAuthFlowRegistry>,
    /// Taken from `flows` when the sign-in started.
    pub cancel: CancelLatch,
}

impl AuthProvider for OidcAuthProvider {
    async fn authenticate(
        &self,
        client: &Client,
        platform: &dyn Platform,
    ) -> Result<(), CoreError> {
        let oauth = client.oauth();
        let cancelled = || CoreError::Auth(AuthError::OAuthCancelled);
        if self.cancel.is_cancelled() {
            return Err(cancelled());
        }

        // Discovery and dynamic registration are network work before the flow
        // has a registry entry; a Cancel meanwhile ends them here (R500).
        // matrix-sdk retries a request that got no answer indefinitely, so
        // each request is bounded by `REACH_TIMEOUT` and its sentence names
        // the server that request went to (R541-03). All end before the flow
        // is registered, so a server that does not answer never leaves a
        // link behind.
        let prepared = async {
            let no_answer = |sentence| CoreError::Auth(AuthError::NoAnswer(sentence));
            // Discover the authorization server; a not-supported response means
            // this homeserver does not offer OIDC (before any browser work).
            let homeserver = address_of(client.homeserver().as_str());
            let metadata = within_reach(&homeserver, oauth.server_metadata())
                .await
                .map_err(no_answer)?
                .map_err(|e| {
                    if e.is_not_supported() {
                        CoreError::Auth(AuthError::OAuthUnsupported)
                    } else {
                        CoreError::Auth(AuthError::ServerUnreachable(e.to_string()))
                    }
                })?;

            // Register the client dynamically. Asked here rather than inside
            // the SDK's builder, whose own budget would cover a second
            // metadata read too: registration goes to the authorization
            // server, often another host and port than the homeserver's
            // (MAS), and its sentence names that server.
            let endpoint = metadata.registration_endpoint.as_ref().ok_or_else(|| {
                CoreError::Auth(AuthError::OAuthFailed(
                    "the sign-in server does not register clients".to_owned(),
                ))
            })?;
            let client_id = within_reach(
                &address_of(endpoint.as_str()),
                register_client(client, endpoint),
            )
            .await
            .map_err(no_answer)??;
            if oauth.client_id().is_none() {
                oauth.restore_registered_client(client_id);
            }

            // Build the authorization URL (stashes PKCE/state in the
            // in-memory oauth handle). The builder reads the metadata from
            // the homeserver again, and registers nothing more: its budget
            // names the homeserver.
            within_reach(
                &homeserver,
                oauth
                    .login(keeper_oidc::oauth::redirect_uri()?, None, None, None)
                    .build(),
            )
            .await
            .map_err(no_answer)?
            .map_err(|e| CoreError::Auth(AuthError::OAuthFailed(e.to_string())))
        };
        let data = tokio::select! {
            biased;
            () = self.cancel.cancelled() => return Err(cancelled()),
            data = prepared => data?,
        };

        // Register the pending flow BEFORE opening the browser so a fast
        // callback can never race ahead of the receiver.
        let state = data.state.secret().clone();
        let (rx, mut unshown) = self.flows.register_with_link(state.clone());
        // Guarantee the registry entry (and its `state` secret) is removed on
        // EVERY exit path below — timeout, cancel, browser-open failure,
        // finish_login error, or success. `resolve` only removes the entry on a
        // matched callback, so without this an abandoned flow would leak it.
        let _flow_guard = FlowGuard {
            flows: self.flows.as_ref(),
            state: &state,
        };
        // A cancel that came before the entry existed drained nothing: it is
        // seen here, and no browser opens for a cancelled sign-in. One after
        // registration is drained into `rx` as `Cancelled`.
        if self.cancel.is_cancelled() {
            return Err(cancelled());
        }
        // The link goes to the person first, then to the browser; a browser
        // or sign-in sheet that did not open — at once or later — leaves it
        // on screen and the flow keeps waiting for the callback the pasted
        // link brings (R470, R480).
        let url = data.url.as_str();
        let shown = keeper_core::sign_in_link::offer(platform, url, || platform.open_url(url));

        // Await the callback, but never hang: a ~5-minute timeout abandons the
        // flow (add_account then rolls back, leaving zero residue).
        let waited = tokio::time::timeout(OAUTH_TIMEOUT, shown.wait(&mut unshown, rx)).await;
        // Whatever came back, the link is spent: its `state` left the registry.
        drop(shown);
        let outcome = match waited {
            Err(_) => return Err(CoreError::Auth(AuthError::OAuthTimedOut)),
            // The sender was dropped (registry cleared without a callback) —
            // treat as cancelled.
            Ok(Err(_)) => return Err(CoreError::Auth(AuthError::OAuthCancelled)),
            Ok(Ok(outcome)) => outcome,
        };

        match outcome {
            OAuthCallback::Cancelled => Err(CoreError::Auth(AuthError::OAuthCancelled)),
            OAuthCallback::Error { error, .. } => {
                Err(CoreError::Auth(AuthError::OAuthFailed(error)))
            }
            OAuthCallback::Failed(reason) => Err(CoreError::Auth(AuthError::OAuthFailed(reason))),
            OAuthCallback::Redirect(url) => {
                let parsed = url::Url::parse(&url).map_err(|e| {
                    CoreError::Auth(AuthError::OAuthFailed(format!("invalid callback URL: {e}")))
                })?;
                oauth
                    .finish_login(parsed.into())
                    .await
                    .map_err(|e| CoreError::Auth(AuthError::OAuthFailed(e.to_string())))?;
                Ok(())
            }
        }
    }

    fn provider(&self) -> Provider {
        Provider::Oidc
    }

    fn cancel(&self) -> Option<&CancelLatch> {
        Some(&self.cancel)
    }
}

/// Dynamic client registration (RFC 7591) of keeper's public client at
/// `endpoint`, over `client`'s own HTTP client — the request the SDK's
/// builder would make, made here so it is bounded and named on its own.
async fn register_client(
    client: &Client,
    endpoint: &url::Url,
) -> Result<matrix_sdk::authentication::oauth::ClientId, CoreError> {
    use matrix_sdk::authentication::oauth::registration::ClientRegistrationResponse;

    let failed = |why: String| {
        CoreError::Auth(AuthError::OAuthFailed(format!(
            "registration failed: {why}"
        )))
    };
    let metadata = registration_data()?.metadata;
    let response = client
        .http_client()
        .raw()
        .post(endpoint.clone())
        .header(reqwest::header::CONTENT_TYPE, "application/json")
        .body(metadata.json().get().to_owned())
        .send()
        .await
        .map_err(|e| failed(e.to_string()))?;
    let status = response.status();
    if status.is_client_error() || status.is_server_error() {
        return Err(failed(format!("the server answered {status}")));
    }
    let body = response.bytes().await.map_err(|e| failed(e.to_string()))?;
    let registered: ClientRegistrationResponse =
        serde_json::from_slice(&body).map_err(|e| failed(e.to_string()))?;
    Ok(registered.client_id)
}

/// RAII guard that removes an in-flight OIDC flow's registry entry on drop,
/// guaranteeing no residual pending entry (nor leaked `state` secret) survives
/// any exit path from [`OidcAuthProvider::authenticate`] — timeout, cancel,
/// browser-open failure, or error. A matched callback already removes the entry
/// via `resolve`; this covers every other path, and `remove` is idempotent so a
/// double-removal on the success path is harmless.
struct FlowGuard<'a> {
    flows: &'a OAuthFlowRegistry,
    state: &'a str,
}

impl Drop for FlowGuard<'_> {
    fn drop(&mut self) {
        self.flows.remove(self.state);
    }
}

/// The keeper-owned, tagged Keychain session shape (Design Notes, Story 2.2).
///
/// matrix-sdk's `AuthSession` / `OAuthSession` are **not** `Serialize`, but
/// [`MatrixSession`] and [`UserSession`] are. So keeper persists this tagged
/// enum and reconstructs the SDK session on restore. Tokens live only inside
/// this blob in the macOS Keychain — never on disk unencrypted, never across IPC.
#[derive(serde::Serialize, serde::Deserialize)]
#[serde(tag = "kind")]
pub enum StoredSession {
    /// A native Matrix (password) session.
    Password(MatrixSession),
    /// An OAuth 2.0 / MSC3861 session: the dynamically-registered client id plus
    /// the user session (meta + tokens).
    Oauth {
        /// The OAuth client id obtained during dynamic registration.
        client_id: String,
        /// The OAuth user session (SessionMeta + SessionTokens).
        user: UserSession,
    },
}

/// A persisted `session/<id>` Keychain blob, in flight between the restore scan
/// and [`crate::account`]'s `activate`.
///
/// A newtype rather than a bare `String` because the value now travels inside a
/// struct and across a function boundary instead of staying a local: a derived
/// `Debug` on session material is how access tokens reach log files (NFR-26,
/// AD-53), so this owns a hand-written one. Deliberately not `Serialize` — the
/// blob must never cross IPC (AD-1, NFR-9); only the sibling [`AccountVm`] may.
#[derive(Clone)]
pub struct SessionBlob(String);

impl std::fmt::Debug for SessionBlob {
    /// Hand-written for the same reason `keeper_sync::credential::AccessToken`'s
    /// is: a derived `Debug` on a secret is how tokens reach log files (NFR-26).
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_tuple("SessionBlob").field(&"<redacted>").finish()
    }
}

impl SessionBlob {
    pub fn new(raw: impl Into<String>) -> Self {
        Self(raw.into())
    }

    /// The raw JSON, for the two parsers that must see it
    /// ([`StoredSession::from_json`] and the legacy-provider inference).
    pub fn as_str(&self) -> &str {
        &self.0
    }
}

/// One restorable account: its non-secret [`AccountVm`] plus the
/// `session/<id>` blob the scan had to read to establish that it *is*
/// restorable.
///
/// The pair exists so the blob can be handed to `activate` rather than read a
/// second time. Every macOS keychain read that returns data re-evaluates the
/// item's ACL, so a second read of one item is a second "keeper wants to use
/// your confidential information" dialog — the scan and the activation were
/// costing two dialogs per account for one secret.
pub struct RestorableAccount {
    /// Non-secret identity, and the only half of this pair that may cross IPC.
    pub vm: AccountVm,
    /// The already-read session blob. Public because `activate` lives in a
    /// sibling module, and safe to expose only because [`SessionBlob`] cannot be
    /// printed or serialized — it must still never be logged or put in an error.
    pub session: SessionBlob,
}

impl StoredSession {
    /// Extract the persistable session from a freshly-authenticated `client`.
    ///
    /// Prefers the OAuth session (an OIDC login populates `oauth().full_session()`
    /// but *not* `matrix_auth().session()`); falls back to a native Matrix
    /// session. Returns `None` if the client carries no session (a bug — the
    /// caller surfaces it as an internal error).
    pub fn from_client(client: &Client) -> Option<Self> {
        if let Some(oauth) = client.oauth().full_session() {
            return Some(StoredSession::Oauth {
                client_id: oauth.client_id.as_str().to_owned(),
                user: oauth.user,
            });
        }
        match client.session() {
            Some(AuthSession::Matrix(m)) => Some(StoredSession::Password(m)),
            // An OAuth session is handled above; any future auth kind is not
            // persistable here.
            _ => None,
        }
    }

    /// Serialize this session to the JSON blob stored in the Keychain.
    pub fn to_json(&self) -> Result<String, CoreError> {
        serde_json::to_string(self)
            .map_err(|e| CoreError::Internal(format!("could not serialize session: {e}")))
    }

    /// Deserialize a Keychain blob **legacy-tolerantly**. A blob carrying a
    /// `"kind"` discriminant is a tagged [`StoredSession`] and MUST parse as one
    /// — a parse failure there is a real error, surfaced rather than masked. Only
    /// a genuinely untagged pre-2.2 blob falls back to a bare [`MatrixSession`]
    /// read as [`StoredSession::Password`]. This guarantees an existing password
    /// account is never dropped by the tag change, without silently mis-reading a
    /// future tagged variant (e.g. a different auth kind) as a password session.
    pub fn from_json(json: &str) -> Result<Self, CoreError> {
        let is_tagged = serde_json::from_str::<serde_json::Value>(json)
            .ok()
            .is_some_and(|v| v.get("kind").is_some());
        if is_tagged {
            return serde_json::from_str::<StoredSession>(json)
                .map_err(|e| CoreError::Internal(format!("could not read stored session: {e}")));
        }
        let legacy: MatrixSession = serde_json::from_str(json)
            .map_err(|e| CoreError::Internal(format!("could not read stored session: {e}")))?;
        Ok(StoredSession::Password(legacy))
    }

    /// Restore this session into `client` (rebuilding the SDK auth state),
    /// loading rooms with `RoomLoadSettings::default()`. OAuth sessions restore
    /// via `client.oauth().restore_session`; password sessions via
    /// `client.matrix_auth().restore_session`.
    pub async fn restore_into(self, client: &Client) -> Result<(), CoreError> {
        self.restore_into_loading(client, RoomLoadSettings::default())
            .await
    }

    /// [`Self::restore_into`], loading only the rooms `rooms` names from the
    /// store: the notification extension (`keeper-nse`) loads the one room a
    /// push names, inside its 24 MB.
    pub async fn restore_into_loading(
        self,
        client: &Client,
        rooms: RoomLoadSettings,
    ) -> Result<(), CoreError> {
        match self {
            StoredSession::Password(m) => client
                .matrix_auth()
                .restore_session(m, rooms)
                .await
                .map_err(|e| CoreError::Internal(format!("could not restore session: {e}"))),
            StoredSession::Oauth { client_id, user } => {
                let session = OAuthSession {
                    client_id: ClientId::new(client_id),
                    user,
                };
                client
                    .oauth()
                    .restore_session(session, rooms)
                    .await
                    .map_err(|e| {
                        CoreError::Internal(format!("could not restore OAuth session: {e}"))
                    })
            }
        }
    }
}

pub use keeper_core::platform::{
    session_keychain_key, store_passphrase_keychain_key, STORE_PASSPHRASE_KEY_PREFIX,
};

/// Settings key holding the app-wide at-rest-encryption posture (`"on"`/`"off"`).
const SDK_ENCRYPTION_SETTING: &str = "sdk_encryption";

/// Read the app-wide SDK-store encryption posture (Story 2.6, AD-22).
///
/// `Some(true)` when opted in (`"on"`), `Some(false)` when opted out (`"off"`),
/// and `None` when unchosen (unset or an unrecognized value) — the fresh-install
/// state that gates the first-run choice.
pub fn get_encryption_posture(platform: &dyn Platform) -> Result<Option<bool>, CoreError> {
    let data_dir = platform.data_dir()?;
    Ok(
        match registry::get_setting(&data_dir, SDK_ENCRYPTION_SETTING)?.as_deref() {
            Some("on") => Some(true),
            Some("off") => Some(false),
            _ => None,
        },
    )
}

/// Persist the app-wide SDK-store encryption posture (Story 2.6). Writes `"on"`
/// when opted in, `"off"` otherwise.
pub fn set_encryption_posture(platform: &dyn Platform, enabled: bool) -> Result<(), CoreError> {
    let data_dir = platform.data_dir()?;
    let value = if enabled { "on" } else { "off" };
    registry::set_setting(&data_dir, SDK_ENCRYPTION_SETTING, value)
}

/// Generate a fresh random per-account SDK-store passphrase (Story 2.6, NFR-9).
///
/// 32 alphanumeric characters from a cryptographically-seeded thread RNG. The
/// value is written **only** to the macOS Keychain — never returned over IPC,
/// logged, or written to `keeper.db`/disk.
pub(crate) fn generate_store_passphrase() -> String {
    use rand::distributions::Alphanumeric;
    use rand::Rng;
    rand::thread_rng()
        .sample_iter(Alphanumeric)
        .take(32)
        .map(char::from)
        .collect()
}

/// Whether the homeserver's advertised login flows include `m.login.password`.
///
/// Keyed off the SDK's [`LoginType::login_type()`] discriminant string rather than
/// the `Password(_)` variant, so it stays correct across ruma's `#[non_exhaustive]`
/// enum without depending on the variant shape. Pure and network-free so the
/// pre-login classification is unit-testable.
fn flows_include_password(flows: &[LoginType]) -> bool {
    flows.iter().any(|f| f.login_type() == "m.login.password")
}

/// Map a matrix-sdk login error to the secret-free [`AuthError`] taxonomy.
///
/// An authentication rejection (`M_FORBIDDEN` / `M_UNAUTHORIZED`) means bad
/// credentials; an unknown/unsupported login type (`M_UNRECOGNIZED` or an
/// invalid-param rejection of the password flow) means password login is not
/// offered; anything without a client-API error kind (transport/DNS/connection)
/// is treated as unreachable.
fn map_login_error(err: &matrix_sdk::Error) -> CoreError {
    use matrix_sdk::ruma::api::error::ErrorKind;

    match err.client_api_error_kind() {
        Some(ErrorKind::Forbidden) | Some(ErrorKind::Unauthorized) => {
            AuthError::InvalidCredentials.into()
        }
        Some(ErrorKind::Unrecognized)
        | Some(ErrorKind::InvalidParam)
        | Some(ErrorKind::MissingParam) => AuthError::UnsupportedLoginType(
            "homeserver rejected the password login flow".to_owned(),
        )
        .into(),
        // A different server-reported errcode (rate limit, deactivated account,
        // …) is neither bad credentials nor a transport failure. Surface it as a
        // non-retriable internal error rather than the misleading, retriable
        // "couldn't reach that homeserver" copy.
        Some(_) => CoreError::Internal("homeserver returned an unexpected error".to_owned()),
        // No client-API error kind → transport/DNS/connection failure (retriable).
        None => AuthError::ServerUnreachable("could not complete login request".to_owned()).into(),
    }
}

/// Best-effort rollback of persistent state created during Phase B.
///
/// Removes the SDK store directory and deletes any Keychain entry that may have
/// been written — both the session (`keychain_key`) and, when encryption is on,
/// the SDK-store passphrase (`passphrase_key`). Every step is best-effort: a
/// missing Keychain entry is not an error (a posture-off add never wrote the
/// passphrase entry), and cleanup failures are logged but do not mask the
/// original error.
fn rollback(
    platform: &dyn Platform,
    sdk_dir: &std::path::Path,
    keychain_key: &str,
    passphrase_key: &str,
) {
    if let Err(e) = std::fs::remove_dir_all(sdk_dir) {
        // ENOENT is fine (dir may not have been created yet); log others.
        if e.kind() != std::io::ErrorKind::NotFound {
            tracing::warn!(error = %e, "rollback: could not remove SDK store dir");
        }
    }
    if let Err(e) = platform.keychain_delete(keychain_key) {
        tracing::warn!(error = %e, "rollback: could not delete keychain entry");
    }
    if let Err(e) = platform.keychain_delete(passphrase_key) {
        tracing::warn!(error = %e, "rollback: could not delete store passphrase entry");
    }
}

/// Perform a password login against `homeserver` for `username`/`password`.
///
/// On success returns a non-secret [`AccountVm`]; the session (access/refresh
/// tokens) is written only to the OS Keychain and never crosses back to the
/// caller. Adding the 2nd or the Nth account runs this identical path — nothing
/// here assumes a single account. A thin wrapper over the shared
/// [`add_account`] orchestration with the [`PasswordAuthProvider`] mechanism.
pub async fn login_password(
    platform: &dyn Platform,
    homeserver: &str,
    username: &str,
    password: &str,
) -> Result<AccountVm, CoreError> {
    let provider = PasswordAuthProvider { username, password };
    add_account(platform, homeserver, &provider).await
}

/// Perform an OIDC (OAuth 2.0 / MSC3861) login against `homeserver` (Story 2.2).
///
/// A thin wrapper over the shared [`add_account`] orchestration with the
/// [`OidcAuthProvider`] mechanism, so an OIDC account runs the identical
/// store-less SSS gate → persistent store → authenticate → Keychain → registry
/// path (with rollback on any failure) as a password account. The whole browser
/// round-trip runs inside `authenticate`; `flows` routes the deep-link callback
/// back to it, and `cancel_all` on the same registry aborts a pending flow —
/// any time after `cancel` was taken from it, server discovery included: a
/// cancelled sign-in opens no browser and rolls back (story 102.9, R500).
pub async fn login_oidc(
    platform: &dyn Platform,
    homeserver: &str,
    flows: Arc<OAuthFlowRegistry>,
    cancel: CancelLatch,
) -> Result<AccountVm, CoreError> {
    let provider = OidcAuthProvider { flows, cancel };
    add_account(platform, homeserver, &provider).await
}

/// The store-less probe of [`add_account`]'s Phase A: resolve `homeserver`
/// (`.well-known`) and read its `/versions`, persisting nothing. Returns the
/// resolved homeserver URL, reused so discovery runs exactly once, and what
/// it supports.
///
/// matrix-sdk retries a request that got no answer indefinitely, so a
/// homeserver behind a network that drops the packets would hang the add
/// with no word: each step gets `REACH_TIMEOUT` and names its own server —
/// the address typed for discovery, the homeserver discovery found for
/// `/versions` (R541-03).
async fn probe_homeserver(
    homeserver: &str,
) -> Result<(url::Url, matrix_sdk::ruma::api::SupportedVersions), AuthError> {
    // Default in-memory store (no `.sqlite_store`), so a non-SSS or unreachable
    // server leaves zero state on disk.
    let probe = within_reach(
        &address_of(homeserver),
        Client::builder()
            .server_name_or_homeserver_url(homeserver)
            .build(),
    )
    .await
    .map_err(AuthError::NoAnswer)?
    .map_err(|e| AuthError::ServerUnreachable(e.to_string()))?;
    let resolved = probe.homeserver();

    // Query `/versions` directly. Do NOT use `available_sliding_sync_versions()`:
    // it swallows a transport error into an empty result (see its docs: "If
    // `.well-known` or `/versions` is unreachable, it will simply move potential
    // sliding sync versions aside. No error will be reported."), which would
    // mislabel an unreachable/flaky server as permanently non-SSS. Instead: a
    // transport failure here → ServerUnreachable (retriable); a reachable server
    // that genuinely lacks MSC4186 → SlidingSyncUnsupported.
    let supported = within_reach(&address_of(resolved.as_str()), probe.supported_versions())
        .await
        .map_err(AuthError::NoAnswer)?
        .map_err(|e| AuthError::ServerUnreachable(e.to_string()))?;
    Ok((resolved, supported))
}

/// Shared add-account orchestration used by every [`AuthProvider`] mechanism
/// (AD-17). The strict ordering: store-less SSS capability gate (Phase A) →
/// persistent store dir → `provider.authenticate` → Keychain session → registry
/// row with a freshly assigned hue index (Phase B), rolling back the store dir
/// and Keychain entry on any Phase-B failure so a rejected/unreachable server
/// leaves zero residue. Never enforces an account-count limit, so the Nth add
/// is identical to the 2nd.
pub async fn add_account<P: AuthProvider>(
    platform: &dyn Platform,
    homeserver: &str,
    provider: &P,
) -> Result<AccountVm, CoreError> {
    // --- Phase A: store-less SSS probe (NOTHING persisted) --------------------
    // A Cancel pressed while the homeserver is still being reached ends the
    // add at once: nothing exists yet, so the probe is simply dropped
    // (R541-02). Cancel wins when both are ready.
    let probe = probe_homeserver(homeserver);
    let (resolved, supported) = match provider.cancel() {
        Some(cancel) => tokio::select! {
            biased;
            () = cancel.cancelled() => return Err(AuthError::OAuthCancelled.into()),
            probed = probe => probed?,
        },
        None => probe.await?,
    };
    if !supported.features.contains(&FeatureFlag::Msc4186) {
        tracing::info!(sss_supported = false, "SSS probe: homeserver lacks MSC4186");
        return Err(AuthError::SlidingSyncUnsupported.into());
    }
    tracing::info!(
        sss_supported = true,
        "SSS probe: homeserver supports MSC4186"
    );

    // --- Phase B: persistent account (rollback on any failure below) ---------
    let account_id = Ulid::new().to_string();
    let data_dir = platform.data_dir()?;
    let sdk_dir = data_dir.join("accounts").join(&account_id).join("sdk");
    let keychain_key = session_keychain_key(&account_id);

    // From this point on, persistent state may exist; wrap failures in rollback.
    let result = async {
        // At-rest encryption posture (Story 2.6, AD-22): when opted in, generate a
        // fresh per-account passphrase, store it ONLY in the Keychain, and build
        // the SDK store with it. matrix-sdk-sqlite derives the store cipher at
        // creation time, so this must happen before `Client::builder()`. Posture
        // off/absent leaves the store on the FileVault posture (`None`). The
        // passphrase never crosses IPC, is never logged, and is never written to
        // keeper.db/disk (NFR-9).
        let passphrase = if get_encryption_posture(platform)?.unwrap_or(false) {
            let pw = generate_store_passphrase();
            platform.keychain_set(&store_passphrase_keychain_key(&account_id), &pw)?;
            Some(pw)
        } else {
            None
        };

        // OAuth token refresh is one-time-use (MAS); build the persistent client
        // with `handle_refresh_tokens()` so a rotated token doesn't wedge the
        // session between add and the first restore.
        let client = Client::builder()
            .homeserver_url(resolved.clone())
            .sqlite_store(&sdk_dir, passphrase.as_deref())
            .handle_refresh_tokens()
            .build()
            .await
            .map_err(|e| CoreError::Auth(AuthError::ServerUnreachable(e.to_string())))?;

        // FR-65 (Story 14.7): the fresh SDK store directory now exists — flag it as
        // excluded from device backup so the store and its SQLite `-wal`/`-shm`
        // sidecars never reach iCloud/iTunes backups (directory-level exclusion
        // covers the subtree). Best-effort: a failure is logged and swallowed — it
        // must never abort the login.
        keeper_core::platform::exclude_from_backup_best_effort(platform, &sdk_dir);

        // Mechanism-specific credential→session step (AD-17).
        provider.authenticate(&client, platform).await?;

        // Extract the persistable session — password *or* OAuth — as the
        // keeper-owned tagged `StoredSession`.
        let stored = StoredSession::from_client(&client)
            .ok_or_else(|| CoreError::Internal("no session after successful login".to_owned()))?;

        let meta = client
            .session()
            .ok_or_else(|| CoreError::Internal("no session after successful login".to_owned()))?
            .into_meta();
        let user_id = meta.user_id.to_string();
        let device_id = meta.device_id.to_string();

        // Persist the session only to the Keychain (never to keeper.db / IPC).
        let session_json = stored.to_json()?;
        platform.keychain_set(&keychain_key, &session_json)?;

        // Assign the lowest unused hue on the 8-hue wheel (else count % 8) and
        // persist it with the registry row so it is stable across restarts.
        let hue_index = registry::next_hue_index(&data_dir)?;
        // Stamp the durable login-mechanism tag (Story 2.5): the authenticating
        // provider knows its own kind, so persist it with the registry row and
        // surface it on the VM (never inferred from the host at add time).
        let provider = provider.provider();
        registry::insert_account(
            &data_dir,
            &account_id,
            &user_id,
            resolved.as_str(),
            &device_id,
            now_ms(),
            hue_index,
            provider.as_registry_str(),
        )?;

        Ok::<AccountVm, CoreError>(AccountVm {
            account_id: account_id.clone(),
            user_id,
            homeserver_url: resolved.to_string(),
            hue_index,
            provider,
        })
    }
    .await;

    match result {
        Ok(vm) => {
            tracing::info!(account_id = %account_id, "login succeeded; account persisted");
            Ok(vm)
        }
        Err(err) => {
            tracing::warn!(account_id = %account_id, "login failed; rolling back persistent state");
            rollback(
                platform,
                &sdk_dir,
                &keychain_key,
                &store_passphrase_keychain_key(&account_id),
            );
            Err(err)
        }
    }
}

/// Find every persisted account that can be restored on launch (FR-8, AD-20).
///
/// The non-secret projection of [`scan_restorable_accounts`], and what the
/// `session_restore` IPC command returns: identity only, never the session blob
/// the scan read to get it (AD-1, NFR-9). Callers that go on to *activate* an
/// account want [`scan_restorable_accounts`] instead, so the blob is passed on
/// rather than read a second time.
pub fn find_restorable_accounts(platform: &dyn Platform) -> Result<Vec<AccountVm>, CoreError> {
    Ok(scan_restorable_accounts(platform)?
        .into_iter()
        .map(|account| account.vm)
        .collect())
}

/// Scan for every persisted account that can be restored on launch (FR-8, AD-20),
/// keeping each one's already-read session blob.
///
/// Lists the non-secret registry rows and returns each whose Keychain session
/// (`session/<id>`) is still present, built as a non-secret [`AccountVm`]
/// (opaque account id, Matrix user id, homeserver URL, hue index) from its row,
/// paired with the blob itself. A registry row **without** a Keychain session is
/// *not* restorable — it is skipped, not fatal, so a half-torn-down account never
/// blocks the others. Identity only: this does not activate any account or touch
/// the SDK store (the lazy inbox/room-list subscribe restores each session). A
/// legacy row whose `hue_index` is still `NULL` is backfilled here so every
/// returned VM carries a stable hue. Returns accounts in registry (creation)
/// order; the merged inbox re-orders their rooms by recency.
///
/// The blob is carried out rather than dropped because reading it is the
/// expensive part: on macOS every keychain read that returns data re-evaluates
/// the item's ACL, so letting `activate` re-read the same `session/<id>` costs a
/// second authorization dialog for a secret this function already holds.
pub fn scan_restorable_accounts(
    platform: &dyn Platform,
) -> Result<Vec<RestorableAccount>, CoreError> {
    let data_dir = platform.data_dir()?;
    let mut restorable = Vec::new();
    for row in registry::list_accounts(&data_dir)? {
        let session_json = platform.keychain_get(&session_keychain_key(&row.account_id))?;
        let Some(session_json) = session_json else {
            tracing::info!(
                account_id = %row.account_id,
                "registry row has no keychain session; skipping as not restorable"
            );
            continue;
        };
        // Backfill a legacy NULL hue in place so the VM always carries one.
        let hue_index = match row.hue_index {
            Some(hue) => hue,
            None => registry::backfill_hue_index(&data_dir, &row.account_id)?,
        };
        // Resolve the durable provider tag. A row created after Story 2.5 already
        // carries it; a legacy NULL row is inferred ONCE from the stored session
        // shape and homeserver host, then persisted so the inference never runs
        // again (this is the only place a legacy blob is parsed).
        let provider = match row
            .provider
            .as_deref()
            .and_then(Provider::from_registry_str)
        {
            Some(provider) => provider,
            None => {
                let inferred = infer_legacy_provider(&session_json, &row.homeserver_url);
                registry::backfill_provider(
                    &data_dir,
                    &row.account_id,
                    inferred.as_registry_str(),
                )?;
                inferred
            }
        };
        restorable.push(RestorableAccount {
            vm: AccountVm {
                account_id: row.account_id,
                user_id: row.user_id,
                homeserver_url: row.homeserver_url,
                hue_index,
                provider,
            },
            session: SessionBlob::new(session_json),
        });
    }
    Ok(restorable)
}

/// Infer the [`Provider`] for a legacy registry row (created before the
/// `provider` column) from its stored Keychain session and homeserver (Story
/// 2.5 migration). An `Oauth`-shaped [`StoredSession`] → `Oidc`; otherwise a
/// homeserver whose host is Beeper's (`matrix.beeper.com`) → `Beeper`; else
/// `Password`. A session blob that fails to parse falls back to the host signal,
/// so a legacy Beeper row is still recognized even if its blob is unreadable.
fn infer_legacy_provider(session_json: &str, homeserver_url: &str) -> Provider {
    if let Ok(StoredSession::Oauth { .. }) = StoredSession::from_json(session_json) {
        return Provider::Oidc;
    }
    if is_beeper_homeserver(homeserver_url) {
        return Provider::Beeper;
    }
    Provider::Password
}

pub use keeper_core::egress::is_beeper_homeserver;

/// Delete exactly one account's persisted state — its SDK store dir, its Keychain
/// session entry, and its `keeper.db` registry row — for local sign-out (AD-10).
///
/// Mirrors the private [`rollback`] cleanup, adding the registry-row delete
/// (sign-out runs *after* the row was written, so removing it is what makes "no
/// residual session on relaunch" true). Each step is idempotent / best-effort and
/// tolerates already-absent state: a missing dir (`NotFound`), a missing Keychain
/// entry, and a missing row are all non-errors, so a partial prior sign-out or an
/// account that was never activated both converge cleanly. Touches *only* this
/// account's state — nothing belonging to another account.
pub fn sign_out_cleanup(platform: &dyn Platform, account_id: &str) -> Result<(), CoreError> {
    let data_dir = platform.data_dir()?;

    // Delete the two keys `find_restorable_account` relies on FIRST — the registry
    // row, then the Keychain session — propagating their (rare) errors. Removing
    // either one already makes the account non-restorable, so even if the store-dir
    // removal below fails, the user is never left with a "restorable" ghost (row +
    // session present, store gone) that lands them on a broken shell on relaunch.
    registry::delete_account(&data_dir, account_id)?;
    platform.keychain_delete(&session_keychain_key(account_id))?;

    // Also delete the SDK-store passphrase (Story 2.6), best-effort: a posture-off
    // account never wrote it, and `keychain_delete` already tolerates a missing
    // entry, so this must never fail sign-out over a stray/absent secret. A genuine
    // (non-`NoEntry`) failure is logged — like `rollback` and the store-dir removal —
    // so a stranded secret leaves a forensic trail rather than passing silently.
    if let Err(e) = platform.keychain_delete(&store_passphrase_keychain_key(account_id)) {
        tracing::warn!(
            account_id = %account_id,
            error = %e,
            "sign-out: could not delete store passphrase entry (best-effort; account already non-restorable)"
        );
    }

    // Store-dir removal is best-effort and LAST: a transient failure here (e.g. a
    // file lock) must not resurrect a restorable account, so — like `rollback` — we
    // log and swallow it rather than propagate. A missing dir is expected (never
    // activated, or a partial prior sign-out).
    let sdk_dir = data_dir.join("accounts").join(account_id).join("sdk");
    if let Err(e) = std::fs::remove_dir_all(&sdk_dir) {
        if e.kind() != std::io::ErrorKind::NotFound {
            tracing::warn!(
                account_id = %account_id,
                error = %e,
                "sign-out: could not remove SDK store dir (orphaned; account already non-restorable)"
            );
        }
    }

    tracing::info!(account_id = %account_id, "signed out: persisted account state deleted");
    Ok(())
}

/// Current wall-clock time in milliseconds since the Unix epoch (UTC).
fn now_ms() -> i64 {
    use std::time::{SystemTime, UNIX_EPOCH};
    match SystemTime::now().duration_since(UNIX_EPOCH) {
        Ok(d) => i64::try_from(d.as_millis()).unwrap_or(i64::MAX),
        Err(_) => 0,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use keeper_oidc::oauth::{no_answer, REACH_TIMEOUT};
    use std::future::Future;
    use std::path::PathBuf;
    use std::sync::Mutex;

    #[test]
    fn keychain_key_is_namespaced_by_account() {
        assert_eq!(
            session_keychain_key("01ARZ3NDEKTSV4RRFFQ69G5FAV"),
            "session/01ARZ3NDEKTSV4RRFFQ69G5FAV"
        );
    }

    #[test]
    fn store_passphrase_key_is_namespaced_by_account() {
        assert_eq!(
            store_passphrase_keychain_key("01ARZ3NDEKTSV4RRFFQ69G5FAV"),
            "store_passphrase/01ARZ3NDEKTSV4RRFFQ69G5FAV"
        );
    }

    #[test]
    fn generate_store_passphrase_is_long_alphanumeric_and_distinct() {
        let a = generate_store_passphrase();
        let b = generate_store_passphrase();
        assert!(a.len() >= 32, "passphrase must be at least 32 chars");
        assert!(
            a.chars().all(|c| c.is_ascii_alphanumeric()),
            "passphrase must be alphanumeric"
        );
        assert_ne!(a, b, "two generated passphrases must differ");
    }

    /// Construct a `LoginType` for a given discriminant string, with empty flow
    /// data, so `flows_include_password` can be exercised without a network.
    fn login_type(type_str: &str) -> LoginType {
        use matrix_sdk::ruma::serde::JsonObject;
        LoginType::new(type_str, JsonObject::default()).expect("valid login type")
    }

    #[test]
    fn flows_include_password_true_when_present_among_mixed_flows() {
        let flows = [login_type("m.login.sso"), login_type("m.login.password")];
        assert!(
            flows_include_password(&flows),
            "password among mixed flows must be detected"
        );
    }

    #[test]
    fn flows_include_password_false_for_sso_only() {
        let flows = [login_type("m.login.sso")];
        assert!(
            !flows_include_password(&flows),
            "sso-only flows omit password"
        );
    }

    #[test]
    fn flows_include_password_false_for_empty_flows() {
        assert!(
            !flows_include_password(&[]),
            "no advertised flows means no password support"
        );
    }

    #[test]
    fn flows_include_password_false_for_custom_or_unknown_only() {
        let flows = [
            login_type("m.login.token"),
            login_type("com.example.custom"),
        ];
        assert!(
            !flows_include_password(&flows),
            "token/custom-only flows omit password"
        );
    }

    /// Build a `MatrixSession` from its flattened JSON shape (user_id, device_id,
    /// access_token, refresh_token?) without depending on the concrete field
    /// types staying constructor-stable.
    fn sample_matrix_session() -> MatrixSession {
        serde_json::from_value(serde_json::json!({
            "user_id": "@alice:example.org",
            "device_id": "DEVID",
            "access_token": "secret-access-token",
            "refresh_token": "secret-refresh-token",
        }))
        .expect("matrix session json")
    }

    fn sample_user_session() -> UserSession {
        serde_json::from_value(serde_json::json!({
            "user_id": "@bob:example.org",
            "device_id": "OIDCDEV",
            "access_token": "oauth-access-token",
            "refresh_token": "oauth-refresh-token",
        }))
        .expect("user session json")
    }

    #[test]
    fn stored_session_password_round_trips() {
        let stored = StoredSession::Password(sample_matrix_session());
        let json = stored.to_json().expect("serialize");
        // The tag is present so restore can dispatch.
        assert!(json.contains("\"kind\":\"Password\""));
        let back = StoredSession::from_json(&json).expect("deserialize");
        match back {
            StoredSession::Password(m) => {
                assert_eq!(m.meta.user_id.as_str(), "@alice:example.org");
                assert_eq!(m.tokens.access_token, "secret-access-token");
            }
            StoredSession::Oauth { .. } => panic!("expected Password"),
        }
    }

    #[test]
    fn stored_session_oauth_round_trips() {
        let stored = StoredSession::Oauth {
            client_id: "client-abc".to_owned(),
            user: sample_user_session(),
        };
        let json = stored.to_json().expect("serialize");
        assert!(json.contains("\"kind\":\"Oauth\""));
        let back = StoredSession::from_json(&json).expect("deserialize");
        match back {
            StoredSession::Oauth { client_id, user } => {
                assert_eq!(client_id, "client-abc");
                assert_eq!(user.meta.user_id.as_str(), "@bob:example.org");
                assert_eq!(user.tokens.access_token, "oauth-access-token");
            }
            StoredSession::Password(_) => panic!("expected Oauth"),
        }
    }

    #[test]
    fn stored_session_reads_legacy_bare_matrix_session() {
        // A pre-2.2 blob is a bare, untagged MatrixSession JSON.
        let legacy = serde_json::to_string(&sample_matrix_session()).expect("serialize legacy");
        assert!(!legacy.contains("\"kind\""), "legacy blob must have no tag");
        let back =
            StoredSession::from_json(&legacy).expect("legacy read must not drop the account");
        match back {
            StoredSession::Password(m) => {
                assert_eq!(m.meta.user_id.as_str(), "@alice:example.org");
                assert_eq!(m.tokens.access_token, "secret-access-token");
            }
            StoredSession::Oauth { .. } => panic!("legacy bare session must read as Password"),
        }
    }

    #[test]
    fn stored_session_tagged_but_corrupt_blob_errors_not_masked() {
        // A blob that IS tagged (has "kind") but is otherwise malformed must
        // surface a real error — not silently fall back to a bare MatrixSession
        // read, which could mis-tag a future variant as a password session.
        let corrupt = r#"{"kind":"Oauth","client_id":"c1"}"#; // missing `user`
        assert!(corrupt.contains("\"kind\""), "blob must be tagged");
        let err = StoredSession::from_json(corrupt);
        assert!(
            err.is_err(),
            "a tagged-but-corrupt blob must error, not fall back to Password"
        );
    }

    /// Fake platform that records the keys passed to `keychain_delete`, so the
    /// rollback tests can assert the session secret is cleaned up.
    #[derive(Default)]
    struct RecordingPlatform {
        deleted: Mutex<Vec<String>>,
    }

    impl Platform for RecordingPlatform {
        fn data_dir(&self) -> Result<PathBuf, CoreError> {
            Ok(std::env::temp_dir())
        }
        fn keychain_set(&self, _key: &str, _value: &str) -> Result<(), CoreError> {
            Ok(())
        }
        fn keychain_get(&self, _key: &str) -> Result<Option<String>, CoreError> {
            Ok(None)
        }
        fn keychain_delete(&self, key: &str) -> Result<(), CoreError> {
            self.deleted
                .lock()
                .expect("lock poisoned")
                .push(key.to_owned());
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
            Err(CoreError::Unsupported("sidecar unused in tests".to_owned()))
        }
        fn exclude_from_backup(&self, _path: &std::path::Path) -> Result<(), CoreError> {
            Ok(())
        }
        fn set_badge_count(&self, _count: Option<u32>) -> Result<(), CoreError> {
            Ok(())
        }
    }

    fn temp_dir(tag: &str) -> PathBuf {
        let mut dir = std::env::temp_dir();
        dir.push(format!(
            "keeper-auth-test-{}-{}-{}",
            tag,
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        dir
    }

    #[test]
    fn rollback_removes_store_dir_and_deletes_keychain_entry() {
        let platform = RecordingPlatform::default();
        let sdk_dir = temp_dir("rollback");
        std::fs::create_dir_all(sdk_dir.join("sub")).expect("create store dir");
        std::fs::write(sdk_dir.join("sub").join("f"), b"x").expect("write file");
        assert!(sdk_dir.exists());

        rollback(
            &platform,
            &sdk_dir,
            "session/01ARZ3NDEKTSV4RRFFQ69G5FAV",
            "store_passphrase/01ARZ3NDEKTSV4RRFFQ69G5FAV",
        );

        assert!(!sdk_dir.exists(), "store dir should be removed by rollback");
        assert_eq!(
            platform.deleted.lock().expect("lock poisoned").as_slice(),
            [
                "session/01ARZ3NDEKTSV4RRFFQ69G5FAV".to_owned(),
                "store_passphrase/01ARZ3NDEKTSV4RRFFQ69G5FAV".to_owned(),
            ],
            "rollback must delete the account's session and store-passphrase entries"
        );
    }

    #[test]
    fn rollback_of_missing_store_dir_is_silent_and_still_clears_keychain() {
        let platform = RecordingPlatform::default();
        let sdk_dir = temp_dir("rollback-missing");
        // Directory never created: rollback must not panic and must still attempt
        // the keychain cleanup (a missing dir is not an error).
        rollback(&platform, &sdk_dir, "session/x", "store_passphrase/x");
        // Both the session and store-passphrase entries are attempted (both
        // best-effort / tolerant of absence).
        assert_eq!(platform.deleted.lock().expect("lock poisoned").len(), 2);
    }

    /// Fake platform with a fixed data dir and an in-memory keychain map, so the
    /// restore/cleanup tests can drive registry rows + keychain entries together.
    struct FakePlatform {
        data_dir: PathBuf,
        keychain: Mutex<std::collections::HashMap<String, String>>,
        /// Every page a browser was asked to open.
        opened: Mutex<Vec<String>>,
    }

    impl FakePlatform {
        fn new(data_dir: PathBuf) -> Self {
            Self {
                data_dir,
                keychain: Mutex::new(std::collections::HashMap::new()),
                opened: Mutex::new(Vec::new()),
            }
        }
    }

    impl Platform for FakePlatform {
        fn data_dir(&self) -> Result<PathBuf, CoreError> {
            Ok(self.data_dir.clone())
        }
        fn keychain_set(&self, key: &str, value: &str) -> Result<(), CoreError> {
            self.keychain
                .lock()
                .expect("lock poisoned")
                .insert(key.to_owned(), value.to_owned());
            Ok(())
        }
        fn keychain_get(&self, key: &str) -> Result<Option<String>, CoreError> {
            Ok(self
                .keychain
                .lock()
                .expect("lock poisoned")
                .get(key)
                .cloned())
        }
        fn keychain_delete(&self, key: &str) -> Result<(), CoreError> {
            self.keychain.lock().expect("lock poisoned").remove(key);
            Ok(())
        }
        fn open_url(&self, url: &str) -> Result<(), CoreError> {
            self.opened
                .lock()
                .expect("lock poisoned")
                .push(url.to_owned());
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
            Err(CoreError::Unsupported("sidecar unused in tests".to_owned()))
        }
        fn exclude_from_backup(&self, _path: &std::path::Path) -> Result<(), CoreError> {
            Ok(())
        }
        fn set_badge_count(&self, _count: Option<u32>) -> Result<(), CoreError> {
            Ok(())
        }
    }

    #[test]
    fn find_restorable_accounts_empty_on_empty_registry() {
        let platform = FakePlatform::new(temp_dir("find-empty"));
        let found = find_restorable_accounts(&platform).expect("find should succeed");
        assert!(found.is_empty(), "empty registry has nothing to restore");
        let _ = std::fs::remove_dir_all(&platform.data_dir);
    }

    #[test]
    fn find_restorable_accounts_returns_row_with_present_session() {
        let platform = FakePlatform::new(temp_dir("find-present"));
        let id = "01ARZ3NDEKTSV4RRFFQ69G5FAV";
        registry::insert_account(
            &platform.data_dir,
            id,
            "@alice:example.org",
            "https://matrix.example.org/",
            "DEVID",
            1,
            3,
            "password",
        )
        .expect("insert row");
        platform
            .keychain_set(&session_keychain_key(id), "opaque-session-json")
            .expect("set session");

        let vms = find_restorable_accounts(&platform).expect("find should succeed");
        assert_eq!(vms.len(), 1);
        assert_eq!(vms[0].account_id, id);
        assert_eq!(vms[0].user_id, "@alice:example.org");
        assert_eq!(vms[0].homeserver_url, "https://matrix.example.org/");
        assert_eq!(vms[0].hue_index, 3);
        let _ = std::fs::remove_dir_all(&platform.data_dir);
    }

    #[test]
    fn find_restorable_accounts_returns_all_and_skips_row_without_session() {
        let platform = FakePlatform::new(temp_dir("find-multi"));
        // Two accounts with sessions, one without — the sessionless one is
        // skipped (not fatal), the other two are both returned.
        for (id, hue) in [
            ("01ARZ3NDEKTSV4RRFFQ69G5FAV", 0u8),
            ("01BX5ZZKBKACTAV9WEVGEMMVRZ", 1u8),
        ] {
            registry::insert_account(
                &platform.data_dir,
                id,
                "@u:example.org",
                "https://matrix.example.org/",
                "DEV",
                1,
                hue,
                "password",
            )
            .expect("insert row");
            platform
                .keychain_set(&session_keychain_key(id), "session-json")
                .expect("set session");
        }
        // A third row with no keychain session.
        registry::insert_account(
            &platform.data_dir,
            "01CX5ZZKBKACTAV9WEVGEMMVRZ",
            "@c:example.org",
            "https://matrix.example.org/",
            "DEV",
            2,
            2,
            "password",
        )
        .expect("insert sessionless row");

        let vms = find_restorable_accounts(&platform).expect("find should succeed");
        assert_eq!(vms.len(), 2, "both accounts with sessions are restorable");
        let ids: Vec<&str> = vms.iter().map(|v| v.account_id.as_str()).collect();
        assert!(ids.contains(&"01ARZ3NDEKTSV4RRFFQ69G5FAV"));
        assert!(ids.contains(&"01BX5ZZKBKACTAV9WEVGEMMVRZ"));
        assert!(!ids.contains(&"01CX5ZZKBKACTAV9WEVGEMMVRZ"));
        let _ = std::fs::remove_dir_all(&platform.data_dir);
    }

    #[test]
    fn find_restorable_accounts_backfills_legacy_null_hue() {
        let platform = FakePlatform::new(temp_dir("find-legacy-hue"));
        let dir = &platform.data_dir;
        std::fs::create_dir_all(dir).expect("create dir");
        // Simulate a legacy row (NULL hue) by inserting via a pre-hue schema path:
        // insert normally then null the column out.
        registry::insert_account(
            dir,
            "legacy",
            "@l:e.org",
            "https://e.org/",
            "DEV",
            1,
            0,
            "password",
        )
        .expect("insert row");
        {
            let conn = rusqlite::Connection::open(dir.join("keeper.db")).expect("open db");
            conn.execute(
                "UPDATE accounts SET hue_index = NULL WHERE account_id = 'legacy'",
                [],
            )
            .expect("null hue");
        }
        platform
            .keychain_set(&session_keychain_key("legacy"), "session-json")
            .expect("set session");

        let vms = find_restorable_accounts(&platform).expect("find should succeed");
        assert_eq!(vms.len(), 1);
        assert_eq!(vms[0].hue_index, 0, "legacy NULL hue is backfilled");
        // Persisted afterwards.
        let row = registry::get_account(dir, "legacy")
            .expect("get")
            .expect("row");
        assert_eq!(row.hue_index, Some(0));
        let _ = std::fs::remove_dir_all(dir);
    }

    /// Insert a row that predates the `provider` column by nulling it out after a
    /// normal insert, mirroring the legacy-hue simulation. Returns the dir used.
    fn insert_legacy_provider_row(
        platform: &FakePlatform,
        account_id: &str,
        homeserver_url: &str,
        session_json: &str,
    ) {
        let dir = &platform.data_dir;
        std::fs::create_dir_all(dir).expect("create dir");
        registry::insert_account(
            dir,
            account_id,
            "@l:e.org",
            homeserver_url,
            "DEV",
            1,
            0,
            "password",
        )
        .expect("insert row");
        {
            let conn = rusqlite::Connection::open(dir.join("keeper.db")).expect("open db");
            conn.execute(
                "UPDATE accounts SET provider = NULL WHERE account_id = ?1",
                rusqlite::params![account_id],
            )
            .expect("null provider");
        }
        platform
            .keychain_set(&session_keychain_key(account_id), session_json)
            .expect("set session");
    }

    #[test]
    fn stamps_provider_from_the_registry_row_on_restore() {
        // A row that already carries a provider tag surfaces it verbatim (no
        // inference): the `"password"` stamped by insert_account round-trips.
        let platform = FakePlatform::new(temp_dir("provider-stamped"));
        let id = "01ARZ3NDEKTSV4RRFFQ69G5FAV";
        registry::insert_account(
            &platform.data_dir,
            id,
            "@alice:example.org",
            "https://matrix.example.org/",
            "DEVID",
            1,
            0,
            "oidc",
        )
        .expect("insert row");
        platform
            .keychain_set(&session_keychain_key(id), "session-json")
            .expect("set session");

        let vms = find_restorable_accounts(&platform).expect("find should succeed");
        assert_eq!(vms.len(), 1);
        assert_eq!(vms[0].provider, Provider::Oidc);
        let _ = std::fs::remove_dir_all(&platform.data_dir);
    }

    #[test]
    fn migrates_legacy_null_provider_beeper_by_host() {
        let platform = FakePlatform::new(temp_dir("provider-migrate-beeper"));
        // Legacy Beeper row: a Password-shaped session on matrix.beeper.com.
        let session = StoredSession::Password(sample_matrix_session())
            .to_json()
            .expect("session json");
        insert_legacy_provider_row(&platform, "legacy", "https://matrix.beeper.com/", &session);

        let vms = find_restorable_accounts(&platform).expect("find should succeed");
        assert_eq!(vms.len(), 1);
        assert_eq!(vms[0].provider, Provider::Beeper);
        // Persisted once so the inference never runs again.
        let row = registry::get_account(&platform.data_dir, "legacy")
            .expect("get")
            .expect("row");
        assert_eq!(row.provider.as_deref(), Some("beeper"));
        let _ = std::fs::remove_dir_all(&platform.data_dir);
    }

    #[test]
    fn migrates_legacy_null_provider_oidc_by_session_shape() {
        let platform = FakePlatform::new(temp_dir("provider-migrate-oidc"));
        // Legacy OIDC row: an Oauth-shaped session (host is irrelevant).
        let session = StoredSession::Oauth {
            client_id: "client-abc".to_owned(),
            user: sample_user_session(),
        }
        .to_json()
        .expect("session json");
        insert_legacy_provider_row(&platform, "legacy", "https://matrix.beeper.com/", &session);

        let vms = find_restorable_accounts(&platform).expect("find should succeed");
        assert_eq!(vms.len(), 1);
        // Oauth shape wins over the Beeper host.
        assert_eq!(vms[0].provider, Provider::Oidc);
        let row = registry::get_account(&platform.data_dir, "legacy")
            .expect("get")
            .expect("row");
        assert_eq!(row.provider.as_deref(), Some("oidc"));
        let _ = std::fs::remove_dir_all(&platform.data_dir);
    }

    #[test]
    fn migrates_legacy_null_provider_password_by_default() {
        let platform = FakePlatform::new(temp_dir("provider-migrate-password"));
        // Legacy non-Beeper password row: Password session, non-Beeper host.
        let session = StoredSession::Password(sample_matrix_session())
            .to_json()
            .expect("session json");
        insert_legacy_provider_row(&platform, "legacy", "https://matrix.example.org/", &session);

        let vms = find_restorable_accounts(&platform).expect("find should succeed");
        assert_eq!(vms.len(), 1);
        assert_eq!(vms[0].provider, Provider::Password);
        let row = registry::get_account(&platform.data_dir, "legacy")
            .expect("get")
            .expect("row");
        assert_eq!(row.provider.as_deref(), Some("password"));
        let _ = std::fs::remove_dir_all(&platform.data_dir);
    }

    #[test]
    fn provider_stamping_maps_each_provider_impl() {
        // The AuthProvider::provider() tag for each impl (unit-level, no network).
        let password = PasswordAuthProvider {
            username: "u",
            password: "p",
        };
        assert_eq!(password.provider(), Provider::Password);
        let flows = Arc::new(OAuthFlowRegistry::default());
        let oidc = OidcAuthProvider {
            cancel: flows.cancel_latch(),
            flows,
        };
        assert_eq!(oidc.provider(), Provider::Oidc);
        let beeper = beeper::BeeperAuthProvider {
            jwt: "jwt".to_owned(),
        };
        assert_eq!(beeper.provider(), Provider::Beeper);
    }

    #[test]
    fn sign_out_cleanup_deletes_exactly_the_three_targets() {
        let platform = FakePlatform::new(temp_dir("cleanup-exact"));
        let id = "01ARZ3NDEKTSV4RRFFQ69G5FAV";
        let key = session_keychain_key(id);

        // Seed all three persisted targets plus an unrelated sibling account that
        // must remain untouched (AD-10: nothing else).
        registry::insert_account(
            &platform.data_dir,
            id,
            "@alice:example.org",
            "https://matrix.example.org/",
            "DEVID",
            1,
            0,
            "password",
        )
        .expect("insert row");
        registry::insert_account(
            &platform.data_dir,
            "01BX5ZZKBKACTAV9WEVGEMMVRZ",
            "@bob:example.org",
            "https://matrix.example.org/",
            "DEVID2",
            2,
            1,
            "password",
        )
        .expect("insert sibling row");
        platform
            .keychain_set(&key, "session-json")
            .expect("set session");
        platform
            .keychain_set("session/01BX5ZZKBKACTAV9WEVGEMMVRZ", "sibling-session")
            .expect("set sibling session");
        let sdk_dir = platform.data_dir.join("accounts").join(id).join("sdk");
        std::fs::create_dir_all(sdk_dir.join("sub")).expect("create sdk dir");
        std::fs::write(sdk_dir.join("sub").join("f"), b"x").expect("write file");
        let sibling_sdk = platform
            .data_dir
            .join("accounts")
            .join("01BX5ZZKBKACTAV9WEVGEMMVRZ")
            .join("sdk");
        std::fs::create_dir_all(&sibling_sdk).expect("create sibling sdk dir");

        sign_out_cleanup(&platform, id).expect("cleanup should succeed");

        // This account's three targets are gone.
        assert!(!sdk_dir.exists(), "sdk dir should be removed");
        assert!(
            platform.keychain_get(&key).expect("get").is_none(),
            "keychain session should be deleted"
        );
        assert!(
            registry::get_account(&platform.data_dir, id)
                .expect("get row")
                .is_none(),
            "registry row should be deleted"
        );

        // The sibling account's state is untouched.
        assert!(sibling_sdk.exists(), "sibling sdk dir must remain");
        assert!(
            platform
                .keychain_get("session/01BX5ZZKBKACTAV9WEVGEMMVRZ")
                .expect("get sibling")
                .is_some(),
            "sibling keychain session must remain"
        );
        assert!(
            registry::get_account(&platform.data_dir, "01BX5ZZKBKACTAV9WEVGEMMVRZ")
                .expect("get sibling row")
                .is_some(),
            "sibling registry row must remain"
        );

        let _ = std::fs::remove_dir_all(&platform.data_dir);
    }

    #[test]
    fn sign_out_cleanup_is_idempotent_when_absent() {
        let platform = FakePlatform::new(temp_dir("cleanup-absent"));
        let id = "01ARZ3NDEKTSV4RRFFQ69G5FAV";
        // Nothing was ever persisted for this account: cleanup must still succeed.
        sign_out_cleanup(&platform, id).expect("cleanup of absent state should be ok");
        // And a second call is likewise a no-op.
        sign_out_cleanup(&platform, id).expect("second cleanup should be ok");
        let _ = std::fs::remove_dir_all(&platform.data_dir);
    }

    #[test]
    fn encryption_posture_roundtrips_and_defaults_to_none_when_unset() {
        let platform = FakePlatform::new(temp_dir("posture"));
        // Unchosen (fresh install) reads as None — the state that gates the choice.
        assert_eq!(
            get_encryption_posture(&platform).expect("get unset"),
            None,
            "posture is unchosen on a fresh install"
        );
        // Opt in.
        set_encryption_posture(&platform, true).expect("set on");
        assert_eq!(
            get_encryption_posture(&platform).expect("get on"),
            Some(true)
        );
        // Opt out overwrites.
        set_encryption_posture(&platform, false).expect("set off");
        assert_eq!(
            get_encryption_posture(&platform).expect("get off"),
            Some(false)
        );
        let _ = std::fs::remove_dir_all(&platform.data_dir);
    }

    #[test]
    fn sign_out_cleanup_deletes_the_store_passphrase_entry() {
        let platform = FakePlatform::new(temp_dir("cleanup-passphrase"));
        let id = "01ARZ3NDEKTSV4RRFFQ69G5FAV";
        registry::insert_account(
            &platform.data_dir,
            id,
            "@alice:example.org",
            "https://matrix.example.org/",
            "DEVID",
            1,
            0,
            "password",
        )
        .expect("insert row");
        platform
            .keychain_set(&session_keychain_key(id), "session-json")
            .expect("set session");
        // Seed a store passphrase as an encrypted (posture-on) account would have.
        platform
            .keychain_set(&store_passphrase_keychain_key(id), "opaque-passphrase")
            .expect("set passphrase");

        sign_out_cleanup(&platform, id).expect("cleanup should succeed");

        assert!(
            platform
                .keychain_get(&store_passphrase_keychain_key(id))
                .expect("get")
                .is_none(),
            "store passphrase entry should be deleted on sign-out"
        );
        let _ = std::fs::remove_dir_all(&platform.data_dir);
    }

    #[test]
    fn sign_out_cleanup_succeeds_without_a_store_passphrase_entry() {
        let platform = FakePlatform::new(temp_dir("cleanup-no-passphrase"));
        let id = "01ARZ3NDEKTSV4RRFFQ69G5FAV";
        registry::insert_account(
            &platform.data_dir,
            id,
            "@alice:example.org",
            "https://matrix.example.org/",
            "DEVID",
            1,
            0,
            "password",
        )
        .expect("insert row");
        platform
            .keychain_set(&session_keychain_key(id), "session-json")
            .expect("set session");
        // Posture-off account: no passphrase entry was ever written. Cleanup must
        // still succeed (the delete tolerates a missing entry).
        sign_out_cleanup(&platform, id).expect("cleanup without passphrase should succeed");
        let _ = std::fs::remove_dir_all(&platform.data_dir);
    }

    /// A homeserver on loopback that offers OIDC, whose authorization-server
    /// discovery is held until the test drops `release`.
    struct HeldDiscovery {
        url: String,
        /// Fires when the held request arrived (and is being held).
        asked: tokio::sync::oneshot::Receiver<()>,
        release: std::sync::mpsc::Sender<()>,
    }

    fn held_discovery() -> HeldDiscovery {
        held_homeserver(Serves {
            hold: "auth_metadata",
            ..Serves::default()
        })
    }

    /// What a loopback test homeserver answers, and which request it holds.
    #[derive(Clone, Default)]
    struct Serves {
        /// The request whose path contains this is held until the test drops
        /// `release` (every later one answers at once): `""` holds the first
        /// request of any kind, [`HOLDS_NOTHING`] none.
        hold: &'static str,
        /// Hold the `nth` such request (counting from 1); 0 means the first.
        nth: usize,
        /// `.well-known/matrix/client` names this homeserver (else 404).
        well_known: Option<String>,
        /// The registration endpoint its metadata names (else its own).
        registration: Option<String>,
    }

    /// A path no request has: a server that holds nothing.
    const HOLDS_NOTHING: &str = "#";

    fn held_homeserver(serves: Serves) -> HeldDiscovery {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind the homeserver");
        let url = format!("http://{}", listener.local_addr().expect("addr"));
        let (asked_tx, asked) = tokio::sync::oneshot::channel();
        let asked_tx = Arc::new(Mutex::new(Some(asked_tx)));
        let (release, released) = std::sync::mpsc::channel::<()>();
        let released = Arc::new(Mutex::new(released));
        let seen = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let base = url.clone();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(stream) = stream else { continue };
                let (base, serves, asked_tx, released, seen) = (
                    base.clone(),
                    serves.clone(),
                    Arc::clone(&asked_tx),
                    Arc::clone(&released),
                    Arc::clone(&seen),
                );
                std::thread::spawn(move || {
                    serve_homeserver(stream, &base, &serves, &seen, &asked_tx, &released);
                });
            }
        });
        HeldDiscovery {
            url,
            asked,
            release,
        }
    }

    fn serve_homeserver(
        mut stream: std::net::TcpStream,
        base: &str,
        serves: &Serves,
        seen: &std::sync::atomic::AtomicUsize,
        asked: &Mutex<Option<tokio::sync::oneshot::Sender<()>>>,
        released: &Mutex<std::sync::mpsc::Receiver<()>>,
    ) {
        use std::io::{Read, Write};

        let mut buf = Vec::new();
        let mut chunk = [0u8; 4096];
        let head_end = loop {
            let Ok(n) = stream.read(&mut chunk) else {
                return;
            };
            if n == 0 {
                return;
            }
            buf.extend_from_slice(&chunk[..n]);
            if let Some(at) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                break at + 4;
            }
        };
        let head = String::from_utf8_lossy(&buf[..head_end]).into_owned();
        let length = head
            .lines()
            .find_map(|l| {
                let (name, value) = l.split_once(':')?;
                name.eq_ignore_ascii_case("content-length")
                    .then(|| value.trim().parse::<usize>().ok())?
            })
            .unwrap_or(0);
        while buf.len() < head_end + length {
            match stream.read(&mut chunk) {
                Ok(0) | Err(_) => break,
                Ok(n) => buf.extend_from_slice(&chunk[..n]),
            }
        }
        let mut first = head.lines().next().unwrap_or_default().split(' ');
        let method = first.next().unwrap_or_default();
        let path = first.next().unwrap_or_default();
        if path.contains(serves.hold) {
            let nth = seen.fetch_add(1, std::sync::atomic::Ordering::SeqCst) + 1;
            if nth == serves.nth.max(1) {
                if let Some(tx) = asked.lock().expect("asked").take() {
                    let _ = tx.send(());
                }
                // Held until the test drops its sender.
                let _ = released.lock().expect("released").recv();
            }
        }
        let (status, body) = if path.starts_with("/_matrix/client/versions") {
            (
                "200 OK",
                serde_json::json!({
                    "versions": ["v1.11", "v1.15"],
                    "unstable_features": { "org.matrix.simplified_msc3575": true },
                }),
            )
        } else if path.starts_with("/.well-known/matrix/client") && serves.well_known.is_some() {
            (
                "200 OK",
                serde_json::json!({ "m.homeserver": { "base_url": serves.well_known } }),
            )
        } else if path.contains("auth_metadata") {
            let registration = serves
                .registration
                .clone()
                .unwrap_or_else(|| format!("{base}/register"));
            (
                "200 OK",
                serde_json::json!({
                    "issuer": format!("{base}/"),
                    "authorization_endpoint": format!("{base}/authorize"),
                    "token_endpoint": format!("{base}/token"),
                    "registration_endpoint": registration,
                    "revocation_endpoint": format!("{base}/revoke"),
                    "response_types_supported": ["code"],
                    "response_modes_supported": ["query", "fragment"],
                    "grant_types_supported": ["authorization_code", "refresh_token"],
                    "code_challenge_methods_supported": ["S256"],
                }),
            )
        } else if method == "POST" && path == "/register" {
            (
                "200 OK",
                serde_json::json!({ "client_id": "keeper-restore-test" }),
            )
        } else {
            (
                "404 Not Found",
                serde_json::json!({ "errcode": "M_UNRECOGNIZED", "error": "Unrecognized request" }),
            )
        };
        let body = body.to_string();
        let _ = write!(
            stream,
            "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\
             Connection: close\r\n\r\n{body}",
            body.len()
        );
    }

    /// R500 (R102D2-02), through the restore's own start path: the attempt
    /// begins (taking its hold on Cancel), its sign-in runs `login_oidc`
    /// against a homeserver whose authorization-server discovery is held, and
    /// Cancel — `cancel_oidc`'s `cancel_all` — lands while it is held, before
    /// any flow is registered. Once discovery answers, no browser has opened,
    /// the restore line ends cancelled, and the account rolled back.
    #[tokio::test]
    async fn a_restore_cancelled_while_its_server_is_discovered_never_opens_a_browser() {
        use keeper_core::org_account::state::{RestoreFacts, RestoreFactsAccess, RestoreSignInEnd};
        use keeper_core::sign_in_link::{ShowsSignInLink, SignInLinkVm};

        let HeldDiscovery {
            url,
            asked,
            release,
        } = held_discovery();
        let platform = FakePlatform::new(temp_dir("restore-cancel"));
        let flows = Arc::new(OAuthFlowRegistry::new());
        let facts = Arc::new(Mutex::new(RestoreFacts::default()));
        let access: RestoreFactsAccess = {
            let facts = Arc::clone(&facts);
            Arc::new(move |change: &mut dyn FnMut(&mut RestoreFacts)| {
                change(&mut facts.lock().expect("facts"));
            })
        };

        let attempt = keeper_oidc::restore::begin_matrix_sign_in(
            &mut facts.lock().expect("facts"),
            &url,
            &flows,
        );
        let cancel = attempt.cancel();
        let run = attempt.run(Arc::clone(&access), |links| {
            let (platform, url, flows) = (&platform, url.clone(), Arc::clone(&flows));
            async move {
                let shows = ShowsSignInLink::new(
                    platform,
                    move |flow: u64, link: Option<&SignInLinkVm>| links.show(flow, link),
                );
                login_oidc(&shows, &url, flows, cancel).await.map(drop)
            }
        });
        let press_cancel = async {
            asked.await.expect("discovery was asked");
            flows.cancel_all();
            drop(release);
        };
        let (settled, ()) = tokio::join!(
            tokio::time::timeout(Duration::from_secs(20), run),
            press_cancel
        );

        assert_eq!(
            *platform.opened.lock().expect("opened"),
            Vec::<String>::new(),
            "no browser opens for a cancelled restore"
        );
        assert!(
            settled.is_ok(),
            "the restore settles once discovery answers"
        );
        let ended = facts
            .lock()
            .expect("facts")
            .matrix_sign_in
            .as_ref()
            .and_then(|sign_in| sign_in.ended.clone());
        assert_eq!(ended, Some(RestoreSignInEnd::Cancelled));
        let stores_left = std::fs::read_dir(platform.data_dir.join("accounts"))
            .into_iter()
            .flatten()
            .flatten()
            .filter(|account| account.path().join("sdk").exists())
            .count();
        assert_eq!(
            stores_left, 0,
            "the cancelled account's store is rolled back"
        );
        assert!(platform.keychain.lock().expect("keychain").is_empty());
        let _ = std::fs::remove_dir_all(&platform.data_dir);
    }

    /// A homeserver behind a network that drops the packets accepts nothing
    /// and refuses nothing; matrix-sdk would retry it forever. The add stops
    /// at `REACH_TIMEOUT` with the host and port named. Paused time: nothing
    /// answers, so the budget is all that ends it.
    #[tokio::test(start_paused = true)]
    async fn a_homeserver_that_never_answers_is_named_with_its_port() {
        let silent = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
        let address = silent.local_addr().expect("addr");
        let platform = FakePlatform::new(temp_dir("no-answer"));

        // Bounded well past the budget: without it the add would never end.
        let error = tokio::time::timeout(
            Duration::from_secs(60),
            login_password(&platform, &format!("http://{address}"), "alice", "pw"),
        )
        .await
        .expect("the add ended on its own budget")
        .expect_err("nobody answered");

        match error {
            CoreError::Auth(AuthError::NoAnswer(sentence)) => assert_eq!(
                sentence,
                format!(
                    "Can't reach {address}: it did not answer within 10 seconds. \
                     Check that this device is on a network (or VPN) that can reach it."
                )
            ),
            other => panic!("expected NoAnswer, got {other:?}"),
        }
        drop(silent);
        let _ = std::fs::remove_dir_all(&platform.data_dir);
    }

    /// The homeserver answers its probe, but its authorization-server
    /// discovery never does. The single sign-on stops at `REACH_TIMEOUT`
    /// naming the homeserver's port — before the flow is registered, so no
    /// browser opens and no link is ever shown (a sign-in that cannot start
    /// has no page to finish by hand), and the account rolls back. Time is
    /// paused once the discovery is held: the budget is all that ends it.
    #[tokio::test]
    async fn a_sign_in_whose_discovery_never_answers_is_named_and_shows_no_link() {
        use keeper_core::sign_in_link::{ShowsSignInLink, SignInLinkVm};

        let HeldDiscovery {
            url,
            asked,
            release,
        } = held_discovery();
        let platform = FakePlatform::new(temp_dir("discovery-no-answer"));
        let flows = Arc::new(OAuthFlowRegistry::new());
        let shown = Mutex::new(Vec::<(u64, Option<SignInLinkVm>)>::new());
        let shows = ShowsSignInLink::new(&platform, |flow: u64, link: Option<&SignInLinkVm>| {
            shown.lock().expect("shown").push((flow, link.cloned()));
        });

        let sign_in = tokio::time::timeout(
            Duration::from_secs(60),
            login_oidc(&shows, &url, Arc::clone(&flows), flows.cancel_latch()),
        );
        let hold = async {
            asked.await.expect("discovery was asked");
            tokio::time::pause();
        };
        let (result, ()) = tokio::join!(sign_in, hold);
        let result = result.expect("the sign-in ended on its own budget");

        let address = address_of(&url);
        match result {
            Err(CoreError::Auth(AuthError::NoAnswer(sentence))) => {
                assert_eq!(sentence, no_answer(&address));
                assert!(sentence.contains(&address), "{sentence}");
            }
            other => panic!("expected NoAnswer, got {other:?}"),
        }
        assert!(platform.opened.lock().expect("opened").is_empty());
        assert!(shown.lock().expect("shown").is_empty(), "no link exists");
        assert!(platform.keychain.lock().expect("keychain").is_empty());
        drop(release);
        let _ = std::fs::remove_dir_all(&platform.data_dir);
    }

    /// What a sign-in against a loopback homeserver left behind: the
    /// browser pages opened, the account stores and keychain items.
    fn nothing_persisted(platform: &FakePlatform) {
        assert!(
            platform.opened.lock().expect("opened").is_empty(),
            "no browser"
        );
        let stores_left = std::fs::read_dir(platform.data_dir.join("accounts"))
            .into_iter()
            .flatten()
            .flatten()
            .filter(|account| account.path().join("sdk").exists())
            .count();
        assert_eq!(stores_left, 0, "no account store");
        assert!(platform.keychain.lock().expect("keychain").is_empty());
    }

    /// R541-02: Cancel pressed while the homeserver's `.well-known` is held
    /// — the store-less probe, before any account or flow exists — ends the
    /// sign-in at once as cancelled: well before the reach budget, no link,
    /// no browser, nothing persisted.
    #[tokio::test]
    async fn a_cancel_while_the_homeserver_is_probed_ends_the_sign_in_at_once() {
        use keeper_core::sign_in_link::{ShowsSignInLink, SignInLinkVm};

        let HeldDiscovery {
            url,
            asked,
            release,
        } = held_homeserver(Serves {
            hold: "/.well-known/matrix/client",
            ..Serves::default()
        });
        let platform = FakePlatform::new(temp_dir("probe-cancel"));
        let flows = Arc::new(OAuthFlowRegistry::new());
        let shown = Mutex::new(Vec::<Option<SignInLinkVm>>::new());
        let shows = ShowsSignInLink::new(&platform, |_: u64, link: Option<&SignInLinkVm>| {
            shown.lock().expect("shown").push(link.cloned());
        });

        // Under the reach budget: only the Cancel can end it this soon.
        let sign_in = tokio::time::timeout(
            REACH_TIMEOUT / 2,
            login_oidc(&shows, &url, Arc::clone(&flows), flows.cancel_latch()),
        );
        let press_cancel = async {
            asked.await.expect("the probe was asked");
            flows.cancel_all();
        };
        let (result, ()) = tokio::join!(sign_in, press_cancel);

        match result.expect("the cancel ended the sign-in at once") {
            Err(CoreError::Auth(AuthError::OAuthCancelled)) => {}
            other => panic!("expected OAuthCancelled, got {other:?}"),
        }
        assert!(shown.lock().expect("shown").is_empty(), "no link exists");
        nothing_persisted(&platform);
        drop(release);
        let _ = std::fs::remove_dir_all(&platform.data_dir);
    }

    /// R541-02 through the restore's own start path: its Matrix row ends
    /// "cancelled", not a problem, when Cancel lands during the probe.
    #[tokio::test]
    async fn a_restore_cancelled_while_its_homeserver_is_probed_ends_cancelled() {
        use keeper_core::org_account::state::{RestoreFacts, RestoreFactsAccess, RestoreSignInEnd};
        use keeper_core::sign_in_link::{ShowsSignInLink, SignInLinkVm};

        let HeldDiscovery {
            url,
            asked,
            release,
        } = held_homeserver(Serves {
            hold: "/.well-known/matrix/client",
            ..Serves::default()
        });
        let platform = FakePlatform::new(temp_dir("restore-probe-cancel"));
        let flows = Arc::new(OAuthFlowRegistry::new());
        let facts = Arc::new(Mutex::new(RestoreFacts::default()));
        let access: RestoreFactsAccess = {
            let facts = Arc::clone(&facts);
            Arc::new(move |change: &mut dyn FnMut(&mut RestoreFacts)| {
                change(&mut facts.lock().expect("facts"));
            })
        };
        let attempt = keeper_oidc::restore::begin_matrix_sign_in(
            &mut facts.lock().expect("facts"),
            &url,
            &flows,
        );
        let cancel = attempt.cancel();
        let run = attempt.run(Arc::clone(&access), |links| {
            let (platform, url, flows) = (&platform, url.clone(), Arc::clone(&flows));
            async move {
                let shows = ShowsSignInLink::new(
                    platform,
                    move |flow: u64, link: Option<&SignInLinkVm>| links.show(flow, link),
                );
                login_oidc(&shows, &url, flows, cancel).await.map(drop)
            }
        });
        let press_cancel = async {
            asked.await.expect("the probe was asked");
            flows.cancel_all();
        };
        let (settled, ()) =
            tokio::join!(tokio::time::timeout(REACH_TIMEOUT / 2, run), press_cancel);

        assert!(settled.is_ok(), "the restore settled at once");
        let ended = facts
            .lock()
            .expect("facts")
            .matrix_sign_in
            .as_ref()
            .and_then(|sign_in| sign_in.ended.clone());
        assert_eq!(ended, Some(RestoreSignInEnd::Cancelled));
        nothing_persisted(&platform);
        drop(release);
        let _ = std::fs::remove_dir_all(&platform.data_dir);
    }

    /// Runs `add` until the held request was asked, then pauses time so
    /// the reach budget is all that ends it; returns its `NoAnswer` sentence.
    async fn no_answer_once_held(
        asked: tokio::sync::oneshot::Receiver<()>,
        add: impl Future<Output = Result<AccountVm, CoreError>>,
    ) -> String {
        let add = tokio::time::timeout(Duration::from_secs(60), add);
        let hold = async {
            asked.await.expect("the held request was asked");
            tokio::time::pause();
        };
        let (result, ()) = tokio::join!(add, hold);
        match result.expect("the add ended on its own budget") {
            Err(CoreError::Auth(AuthError::NoAnswer(sentence))) => sentence,
            other => panic!("expected NoAnswer, got {other:?}"),
        }
    }

    /// R541-03: `.well-known` answers on the address typed and names another
    /// homeserver, whose `/versions` takes the request and never answers.
    /// The sentence names the homeserver that stalled, not the one that
    /// answered.
    #[tokio::test]
    async fn a_resolved_homeserver_that_never_answers_is_named_not_the_address_typed() {
        let stalled = held_homeserver(Serves {
            hold: "/_matrix/client/versions",
            ..Serves::default()
        });
        let typed = held_homeserver(Serves {
            hold: HOLDS_NOTHING,
            well_known: Some(stalled.url.clone()),
            ..Serves::default()
        });
        let platform = FakePlatform::new(temp_dir("resolved-no-answer"));

        let sentence = no_answer_once_held(
            stalled.asked,
            login_password(&platform, &typed.url, "alice", "pw"),
        )
        .await;

        assert_eq!(sentence, no_answer(&address_of(&stalled.url)));
        nothing_persisted(&platform);
        drop((stalled.release, typed.release));
        let _ = std::fs::remove_dir_all(&platform.data_dir);
    }

    /// R541-03: the homeserver answers its probe and its metadata, and the
    /// registration endpoint it names — another host and port — takes the
    /// request and never answers. The sentence names the registrar.
    #[tokio::test]
    async fn a_registrar_that_never_answers_is_named_not_the_homeserver() {
        let registrar = held_homeserver(Serves {
            hold: "/register",
            ..Serves::default()
        });
        let homeserver = held_homeserver(Serves {
            hold: HOLDS_NOTHING,
            registration: Some(format!("{}/register", registrar.url)),
            ..Serves::default()
        });
        let platform = FakePlatform::new(temp_dir("registrar-no-answer"));
        let flows = Arc::new(OAuthFlowRegistry::new());

        let sentence = no_answer_once_held(
            registrar.asked,
            login_oidc(
                &platform,
                &homeserver.url,
                Arc::clone(&flows),
                flows.cancel_latch(),
            ),
        )
        .await;

        assert_eq!(sentence, no_answer(&address_of(&registrar.url)));
        nothing_persisted(&platform);
        drop((registrar.release, homeserver.release));
        let _ = std::fs::remove_dir_all(&platform.data_dir);
    }

    /// R541-03: the SDK's authorization-URL builder reads the homeserver's
    /// metadata a second time. When that second read never answers — the
    /// registrar on another host having answered — the sentence names the
    /// homeserver, never the registrar that was not the one asked.
    #[tokio::test]
    async fn a_second_metadata_read_that_never_answers_names_the_homeserver() {
        let registrar = held_homeserver(Serves {
            hold: HOLDS_NOTHING,
            ..Serves::default()
        });
        let homeserver = held_homeserver(Serves {
            hold: "auth_metadata",
            nth: 2,
            registration: Some(format!("{}/register", registrar.url)),
            ..Serves::default()
        });
        let platform = FakePlatform::new(temp_dir("second-metadata-no-answer"));
        let flows = Arc::new(OAuthFlowRegistry::new());

        let sentence = no_answer_once_held(
            homeserver.asked,
            login_oidc(
                &platform,
                &homeserver.url,
                Arc::clone(&flows),
                flows.cancel_latch(),
            ),
        )
        .await;

        assert_eq!(sentence, no_answer(&address_of(&homeserver.url)));
        nothing_persisted(&platform);
        drop((registrar.release, homeserver.release));
        let _ = std::fs::remove_dir_all(&platform.data_dir);
    }

    /// The registration metadata is a native app with exactly the keeper
    /// redirect URI, a public (`none`) client, and the keeper client name.
    #[test]
    fn registration_metadata_is_native_with_exact_redirect() {
        let data = registration_data().expect("build registration data");
        let json: serde_json::Value =
            serde_json::from_str(data.metadata.json().get()).expect("metadata is valid JSON");

        assert_eq!(
            json.get("application_type").and_then(|v| v.as_str()),
            Some("native"),
            "must register as a native app"
        );
        let redirects = json
            .get("redirect_uris")
            .and_then(|v| v.as_array())
            .expect("redirect_uris array present");
        assert_eq!(redirects.len(), 1);
        assert_eq!(
            redirects[0].as_str(),
            Some(keeper_oidc::oauth::REDIRECT_URI)
        );
        assert_eq!(
            json.get("token_endpoint_auth_method")
                .and_then(|v| v.as_str()),
            Some("none"),
            "public client: no confidential secret"
        );
        assert_eq!(
            json.get("client_name").and_then(|v| v.as_str()),
            Some(CLIENT_NAME)
        );
    }
}
