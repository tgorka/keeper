//! Sign-in enrolment, keeper's half (109.6; Q109-01 … Q109-06 a, S-ID-1 …
//! S-ID-9): a device whose person is signed in to the account keeper
//! trusts gets its agents-server credential by signing in, not by a code.
//!
//! - **When.** With `agents.server_url` set and the account signed in,
//!   keeper enrols on its own: a device with no credential gets a new one;
//!   a paired device sends its token so the server adopts it (same client
//!   id, a new token, Q109-04 a); a device the server stopped taking — its
//!   sign-in lapsed or was suspended (S-ID-9) — signs in again the same way,
//!   silently. A device whose credential came from a sign-in attests with a
//!   fresh one before the server's window runs out (Q109-03 a).
//! - **To whom.** The account's token leaves the device only for a server
//!   whose unauthenticated `GET /auth/config` names the account's own issuer
//!   and client, and no scope the account's sign-in does not ask for
//!   (S-ID-2); only to the enrol and attest routes, as a bearer, never in a
//!   URL (S-ID-1). It is never logged and never stored here: the account's
//!   session keeps it in the keychain, and what the server answers — the
//!   device token — goes to the keychain item a pairing's lives in.
//! - **Host.** The device's host is read from the shell's provider at each
//!   enrolment, never at construction (S-ID-7, 109.1), and kept with the
//!   credential. A credential bound to a host other than this device's name
//!   now (Settings › This device's name, R-HQ-94) is signed in again under
//!   it the way a paired one is adopted: attestation cannot carry a host.
//! - **Pairing** stays for a person keeper cannot sign in for (no account,
//!   a server without sign-in, a refusal); 109.7 retires it.

use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, SystemTime};

use serde::{Deserialize, Serialize};
use tokio::task::{AbortHandle, JoinHandle};

use crate::databases::Authorization;
use crate::routes::{AuthConfig, Enrolled, EnrolmentKind, RouteError};
use crate::sessions::now_ms;
use crate::vm::{HqEnrolmentVm, HqSignInState, HqSignInVm};
use crate::{keychain_key, known_host, lock, renamed, route_sentence, Hq, HqError, Inner, Pairing};
use keeper_core::org_account::descriptor::AccountDescriptor;
use keeper_core::org_account::{session, AccountError};
use keeper_core::platform::Platform;
use keeper_oidc::oidc;
use keeper_ports::server::ServerUrl;

/// The server's attestation window unless it says otherwise (Q109-03 a).
pub const ATTEST_WINDOW_MS: i64 = 7 * 24 * 60 * 60 * 1000;

/// The longest an attestation timer sleeps before it reads the clock again:
/// a computer asleep does not advance a monotonic sleep.
const ATTEST_TICK: Duration = Duration::from_secs(60 * 60);

/// The first wait before an attestation that could not be made is tried
/// again; it doubles at each refusal in a row, up to [`ATTEST_RETRY_MAX`].
const ATTEST_RETRY: Duration = Duration::from_secs(10 * 60);

/// The longest wait between attestations that keep being refused.
const ATTEST_RETRY_MAX: Duration = Duration::from_secs(6 * 60 * 60);

/// The first wait before a sign-in that decided nothing is tried again; it
/// doubles at each one in a row, up to [`ATTEST_RETRY_MAX`]. Shorter than an
/// attestation's, whose device still syncs meanwhile: this one does not.
const SIGN_IN_RETRY: Duration = Duration::from_secs(30);

/// Attempts in a row superseded before anything was sent, before keeper
/// stops re-trying on its own (R1096-05).
const SUPERSEDED_LIMIT: u32 = 3;

/// The account a sign-in token would come from, as its descriptor names it,
/// and which sign-in of it. One attempt holds one of these from the first
/// check to the request it sends: the token is minted from exactly this
/// account, and an attempt whose account moved on sends nothing (R1096-01).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountSignIn {
    /// The descriptor's `id`: another account with the same issuer is
    /// another account.
    pub account: String,
    pub issuer: String,
    pub client_id: String,
    /// Every scope the account's sign-in asks for.
    pub scopes: Vec<String>,
    /// Which interactive sign-in of it: keeper's own mark, minted by every
    /// sign-in and kept by every refresh (`StoredSession::sign_in`). A new
    /// sign-in is a new attempt even when the account is the same
    /// (R1096-03), and a refresh is not (R1096-05); the provider's
    /// `auth_time` decides neither (R1096-06). `None` signed out, or a
    /// session stored before the mark existed.
    pub sign_in: Option<String>,
    /// Non-secret SHA-256 `(iss, sub)` hash of the signed-in OIDC principal
    /// (`None` when signed out). Recorded on [`Pairing`] during enrolment and
    /// attestation so Story S2 preview and arrivals can positively verify
    /// personal-domain replica ownership.
    pub subject_hash: Option<String>,
}

impl AccountSignIn {
    /// The same account, whichever sign-in of it.
    fn same_account(&self, other: &AccountSignIn) -> bool {
        AccountSignIn {
            sign_in: None,
            subject_hash: None,
            ..self.clone()
        } == AccountSignIn {
            sign_in: None,
            subject_hash: None,
            ..other.clone()
        }
    }
}

/// Whether this device has an account, and whether someone is signed in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AccountState {
    NoAccount,
    SignedOut(AccountSignIn),
    SignedIn(AccountSignIn),
    /// The secret store did not answer (a locked keyring), so whether
    /// somebody is signed in is not known.
    Unread(AccountSignIn),
}

/// Why no sign-in token could be had.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum TokenError {
    /// Nobody is signed in any more, or the sign-in is no longer good.
    #[error("{0}")]
    NeedsSignIn(String),
    /// The sign-in server could not be asked now.
    #[error("{0}")]
    Unavailable(String),
    /// The account configured now is not the one asked for: nothing was
    /// minted.
    #[error("the account changed")]
    Changed,
}

/// A sign-in token, as a future the caller can drop.
pub type TokenAnswer<'a> = Pin<Box<dyn Future<Output = Result<String, TokenError>> + Send + 'a>>;

/// The account's sign-in, as the agents server's enrolment uses it.
/// [`OrgAccount`] is the one keeper runs; tests answer with their own.
pub trait SignIn: Send + Sync {
    /// The account and whether it is signed in; reads the keychain, never
    /// the network.
    fn account(&self) -> AccountState;
    /// Drop any in-memory cache of [`Self::account`] so the next call re-reads
    /// the keychain (called on account-changed notifications, reconciles, and
    /// restarts). Implementations without a cache inherit this no-op.
    fn invalidate(&self) {}
    /// An access token of `account` — the one whose issuer, client and
    /// scopes the server was checked against, or [`TokenError::Changed`] —
    /// minted for this call alone: the server spends its `jti` and refuses
    /// one issued more than five minutes before it arrives (S-ID-3), so a
    /// token is never presented twice.
    fn fresh_token<'a>(&'a self, account: &'a AccountSignIn) -> TokenAnswer<'a>;
}

/// No account: every device pairs.
pub struct NoAccount;

impl SignIn for NoAccount {
    fn account(&self) -> AccountState {
        AccountState::NoAccount
    }
    fn fresh_token<'a>(&'a self, _: &'a AccountSignIn) -> TokenAnswer<'a> {
        Box::pin(async { Err(TokenError::Changed) })
    }
}

type DescriptorFn = dyn Fn() -> Option<AccountDescriptor> + Send + Sync;
type HttpFn = dyn Fn() -> Result<reqwest::Client, String> + Send + Sync;

/// The subset of [`AccountDescriptor`] that determines session binding,
/// required-role validity, and the resulting [`AccountSignIn`].
#[derive(Debug, Clone, PartialEq, Eq)]
struct DescriptorKey {
    id: String,
    name: String,
    issuer: String,
    client_id: String,
    token_endpoint: Option<String>,
    scopes: Vec<String>,
    extra_scopes: Vec<String>,
    required_role: Option<String>,
}

impl DescriptorKey {
    fn of(d: &AccountDescriptor) -> Self {
        Self {
            id: d.id.clone(),
            name: d.name.clone(),
            issuer: d.auth.issuer.clone(),
            client_id: d.auth.client_id.clone(),
            token_endpoint: d.auth.endpoints.token.clone(),
            scopes: d.auth.scopes.clone(),
            extra_scopes: d.auth.extra_scopes.clone(),
            required_role: d.auth.required_role.clone(),
        }
    }
}

/// Cached [`OrgAccount::account`] state so periodic callers (such as
/// `drive_settings::follow`) do not poll the OS keyring when nothing changed,
/// plus the last confirmed signed-in account so a mid-run keyring lock or
/// crash never logs the person out.
#[derive(Default)]
struct AccountCache {
    descriptor_key: Option<DescriptorKey>,
    session_gen: u64,
    invalidations: u64,
    lock_mtime: Option<SystemTime>,
    cached: Option<AccountState>,
    /// Last confirmed [`AccountState::SignedIn`] for its [`DescriptorKey`].
    /// Preserved across mid-run keychain errors (`AccountError::Internal`) and
    /// cleared immediately on real sign-out (`Ok(None)`), descriptor change,
    /// role refusal, or binding mismatch.
    last_signed_in: Option<(DescriptorKey, AccountSignIn)>,
    /// Log a closed-keyring fallback once per episode instead of spamming.
    warned_closed: bool,
}

/// The configured organisation account (Epic 82): its descriptor and its
/// session in the keychain, through `org_account`'s own OIDC client. The one
/// of whichever process holds the agents server, keeper's window or its
/// background service.
pub struct OrgAccount {
    platform: Arc<dyn Platform>,
    descriptor: Box<DescriptorFn>,
    http: Box<HttpFn>,
    invalidations: AtomicU64,
    cache: Mutex<AccountCache>,
}

impl OrgAccount {
    /// `descriptor` names the account configured now (none without one);
    /// `http` is the account's client.
    pub fn new(
        platform: Arc<dyn Platform>,
        descriptor: impl Fn() -> Option<AccountDescriptor> + Send + Sync + 'static,
        http: impl Fn() -> Result<reqwest::Client, String> + Send + Sync + 'static,
    ) -> OrgAccount {
        OrgAccount {
            platform,
            descriptor: Box::new(descriptor),
            http: Box::new(http),
            invalidations: AtomicU64::new(0),
            cache: Mutex::new(AccountCache::default()),
        }
    }

    /// Drop the cached steady-state answer so the next [`Self::account`] call
    /// re-reads the keychain. Retains `last_signed_in` so a mid-run keyring
    /// lock or crash still preserves the in-memory signed-in account.
    pub fn invalidate(&self) {
        self.invalidations.fetch_add(1, Ordering::AcqRel);
        lock(&self.cache).cached = None;
    }
}

fn account_of(
    d: &AccountDescriptor,
    sign_in: Option<String>,
    subject_hash: Option<String>,
) -> AccountSignIn {
    AccountSignIn {
        account: d.id.clone(),
        issuer: d.auth.issuer.clone(),
        client_id: d.auth.client_id.clone(),
        scopes: d
            .auth
            .scopes
            .iter()
            .chain(&d.auth.extra_scopes)
            .cloned()
            .collect(),
        sign_in,
        subject_hash,
    }
}

impl SignIn for OrgAccount {
    fn invalidate(&self) {
        OrgAccount::invalidate(self);
    }

    fn account(&self) -> AccountState {
        let Some(d) = (self.descriptor)() else {
            let mut cache = lock(&self.cache);
            cache.descriptor_key = None;
            cache.cached = None;
            cache.last_signed_in = None;
            cache.warned_closed = false;
            return AccountState::NoAccount;
        };
        let key = DescriptorKey::of(&d);
        let session_gen = session::change_generation();
        let inv = self.invalidations.load(Ordering::Acquire);
        let lock_mtime = self
            .platform
            .data_dir()
            .ok()
            .and_then(|dir| session::lock_mtime(&dir, &session::session_key(&d.id)));
        {
            let cache = lock(&self.cache);
            if cache.descriptor_key.as_ref() == Some(&key)
                && cache.session_gen == session_gen
                && cache.invalidations == inv
                && cache.lock_mtime == lock_mtime
            {
                if let Some(state) = &cache.cached {
                    return state.clone();
                }
            }
        }
        let session =
            session::load_bound_session(self.platform.as_ref(), &d).and_then(
                |session| match session {
                    Some(session) => session.check_roles(&d).map(|()| Some(session)),
                    None => Ok(None),
                },
            );
        let unchanged = session::change_generation() == session_gen
            && self.invalidations.load(Ordering::Acquire) == inv;
        let mut cache = lock(&self.cache);
        match session {
            Ok(Some(session)) => {
                let hash = session::preview_subject_hash(&session.iss, &session.sub);
                let signed_in = account_of(&d, session.sign_in, Some(hash));
                let state = AccountState::SignedIn(signed_in.clone());
                cache.last_signed_in = Some((key.clone(), signed_in));
                cache.warned_closed = false;
                if unchanged {
                    cache.descriptor_key = Some(key);
                    cache.session_gen = session_gen;
                    cache.invalidations = inv;
                    cache.lock_mtime = lock_mtime;
                    cache.cached = Some(state.clone());
                } else {
                    cache.cached = None;
                }
                state
            }
            Ok(None) => {
                let state = AccountState::SignedOut(account_of(&d, None, None));
                cache.last_signed_in = None;
                cache.warned_closed = false;
                if unchanged {
                    cache.descriptor_key = Some(key);
                    cache.session_gen = session_gen;
                    cache.invalidations = inv;
                    cache.lock_mtime = lock_mtime;
                    cache.cached = Some(state.clone());
                } else {
                    cache.cached = None;
                }
                state
            }
            Err(error @ AccountError::Internal(_)) => {
                if let Some((held_key, held_account)) = &cache.last_signed_in {
                    if held_key == &key {
                        let state = AccountState::SignedIn(held_account.clone());
                        if !cache.warned_closed {
                            cache.warned_closed = true;
                            tracing::info!(
                                %error,
                                "the secret store did not answer; keeping the signed-in account in memory"
                            );
                        }
                        if unchanged {
                            cache.descriptor_key = Some(key);
                            cache.session_gen = session_gen;
                            cache.invalidations = inv;
                            cache.lock_mtime = lock_mtime;
                            cache.cached = Some(state.clone());
                        }
                        return state;
                    }
                }
                if !cache.warned_closed {
                    cache.warned_closed = true;
                    tracing::info!(%error, "whether somebody is signed in to the account could not be read");
                }
                cache.cached = None;
                AccountState::Unread(account_of(&d, None, None))
            }
            Err(error) => {
                tracing::debug!(%error, "the account's session cannot sign this device in to the agents server");
                let state = AccountState::SignedOut(account_of(&d, None, None));
                cache.last_signed_in = None;
                cache.warned_closed = false;
                if unchanged {
                    cache.descriptor_key = Some(key);
                    cache.session_gen = session_gen;
                    cache.invalidations = inv;
                    cache.lock_mtime = lock_mtime;
                    cache.cached = Some(state.clone());
                } else {
                    cache.cached = None;
                }
                state
            }
        }
    }

    fn fresh_token<'a>(&'a self, account: &'a AccountSignIn) -> TokenAnswer<'a> {
        Box::pin(async move {
            // Minted from the very descriptor the server was checked
            // against, or not at all: its issuer is the one the session is
            // bound to and the token endpoint is asked of (R1096-01).
            let d = (self.descriptor)().ok_or(TokenError::Changed)?;
            if !account_of(&d, None, None).same_account(account) {
                return Err(TokenError::Changed);
            }
            let http = (self.http)().map_err(TokenError::Unavailable)?;
            // On its own: the sign-in server retires the old refresh token
            // the moment it is asked, so what it answers is stored even when
            // whoever asked is cancelled meanwhile (another account, a
            // restart, a stop).
            let platform = Arc::clone(&self.platform);
            let under_way = session::UnderWay::begin();
            tokio::spawn(async move {
                let _under_way = under_way;
                oidc::minted_access_token(platform.as_ref(), &http, &d).await
            })
            .await
            .map_err(|ended| TokenError::Unavailable(ended.to_string()))?
            .map_err(|error| match error {
                // The keychain not answering is no word on the sign-in.
                AccountError::Unreachable(_)
                | AccountError::NoAnswer(_)
                | AccountError::Internal(_) => TokenError::Unavailable(error.to_string()),
                other => TokenError::NeedsSignIn(other.to_string()),
            })
        })
    }
}

/// Why keeper will not send this account's token to a server (S-ID-2).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Mistrust {
    /// The server trusts another issuer.
    Issuer,
    /// The server trusts another application of the issuer.
    Client,
    /// The account's sign-in does not ask for a scope the server needs.
    Scope(String),
}

/// Whether `config` names this account's issuer and client exactly, and
/// asks for no scope its sign-in does not (S-ID-2).
pub fn trusts(config: &AuthConfig, account: &AccountSignIn) -> Result<(), Mistrust> {
    if config.issuer != account.issuer {
        return Err(Mistrust::Issuer);
    }
    if config.client_id != account.client_id {
        return Err(Mistrust::Client);
    }
    match config
        .scopes
        .iter()
        .find(|scope| !account.scopes.contains(scope))
    {
        Some(missing) => Err(Mistrust::Scope(missing.clone())),
        None => Ok(()),
    }
}

fn mistrust_sentence(host: &str, mistrust: &Mistrust) -> String {
    match mistrust {
        Mistrust::Issuer | Mistrust::Client => format!(
            "{host} trusts a different sign-in than your account's, so keeper sent it nothing. \
             Pair this device with a code."
        ),
        Mistrust::Scope(scope) => format!(
            "Your account's sign-in does not ask for {scope}, which {host} needs, so keeper sent \
             it nothing. Pair this device with a code."
        ),
    }
}

/// A credential that came from a sign-in, and when it was last attested, on
/// this device's clock.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(crate) struct Bound {
    pub attested_at_ms: i64,
    /// The server's window: a credential not attested within it lapses.
    pub window_ms: i64,
}

impl Bound {
    /// When keeper attests again: six sevenths into the window — six days
    /// of seven — so a day's slack outlasts a skewed clock or an offline
    /// evening, and no sooner, so a launch is not an attestation.
    pub(crate) fn due_at_ms(&self) -> i64 {
        let window = self.window_ms.max(0);
        self.attested_at_ms
            .saturating_add(window.saturating_sub(window / 7))
    }
}

/// What the last sign-in attempt of this configuration ended in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Outcome {
    /// The server offers no sign-in, or this device has no account.
    NotOffered,
    /// The server trusts the account; nobody is signed in.
    SignedOut,
    /// A refusal that trying again would not change; the sentence.
    Refused(String),
    /// The server trusts another sign-in than the account's; the sentence. It
    /// says nothing of this device, and may be another server's than its own.
    Mistrusted(String),
    /// The server answered no, for now; tried again at the next reconcile,
    /// and by itself after a growing wait ([`SIGN_IN_RETRY`]).
    Failed(String),
    /// Nobody answered: the server or the account's sign-in out of reach, a
    /// keyring that is locked. Tried again as one that failed, and no reason
    /// to ask the person for a code.
    Unanswered(String),
    /// A new device was asked for, and what became of it is not known here:
    /// its answer never came, or could not be kept. Shown as one nobody
    /// answered, and tried again at the next reconcile alone, for the server
    /// may have issued one each time.
    Unsure(String),
}

/// [`Outcome::Unsure`] of a new device at `host`, because of `why`, saying when
/// keeper asks again.
fn unsure(host: &str, why: &str) -> Outcome {
    Outcome::Unsure(format!(
        "{}. Whether {host} took this device is not known, so keeper asks again only when you \
         sign in again or restart keeper.",
        why.trim_end_matches('.')
    ))
}

/// Say in the log how an attempt ended that got no answer about this device:
/// once, for it is not made again for the same account. A refusal is logged
/// where it is answered, with its code.
fn say_ended(outcome: &Outcome) {
    match outcome {
        Outcome::SignedOut => tracing::info!(
            "nobody is signed in to the account, so this device does not sign in to its agents server until somebody is"
        ),
        Outcome::NotOffered => tracing::info!(
            "the agents server offers no sign-in; this device connects with a pairing code"
        ),
        Outcome::Failed(why) | Outcome::Unanswered(why) => {
            tracing::info!(%why, "this device could not sign in to its agents server now; trying again later");
        }
        Outcome::Unsure(why) => {
            tracing::info!(%why, "this device asked its agents server to sign it in and does not know the answer; asking again when the account or a setting changes");
        }
        Outcome::Refused(_) | Outcome::Mistrusted(_) => {}
    }
}

/// The sign-in attempt running for a configuration.
#[derive(Debug)]
pub(crate) struct Running {
    handle: JoinHandle<()>,
    /// The account it was started for.
    account: AccountState,
    /// Set, under the service's lock, the moment its enrolment request is
    /// sent: from then on the attempt is never cancelled, and it keeps what
    /// the server answers, because the server may already have issued a
    /// device or rotated the old token (R1096-02).
    committed: Arc<AtomicBool>,
}

/// Sign-in enrolment's state for one configuration: reset by every restart,
/// which cancels the attempt running for the configuration it replaces.
#[derive(Debug, Default)]
pub(crate) struct SignInMemo {
    pub running: Option<Running>,
    pub outcome: Option<Outcome>,
    /// The account, and which sign-in of it, the outcome was reached for:
    /// another one tries again.
    pub tried: Option<AccountState>,
    /// Attempts in a row the account moved under before they could send:
    /// past [`SUPERSEDED_LIMIT`] the next waits for a reconcile, so a state
    /// that keeps moving is never a hot loop against two servers (R1096-05).
    pub superseded: u32,
    /// Why the last attestation was refused, for Settings (R1096-08).
    pub attest_problem: Option<String>,
    /// The attempt that waits after one that decided nothing.
    retry: Option<AbortHandle>,
    /// Monotonic sequence identifying the active `retry` task so a firing
    /// timer clears its own handle without racing a newly scheduled timer
    /// (Round 11, Finding #5).
    retry_seq: u64,
    /// How long it waits; doubled when a wait has passed, and by nothing that
    /// asks in between.
    retry_wait: Option<Duration>,
}

/// An enrollment response issued by the server while this device's protected
/// store locked mid-flight or hit a recoverable persistence error, held in a
/// FIFO queue until reconciled against `started_from` and `forget_epoch`
/// (Round 12-15).
#[derive(Debug)]
pub(crate) struct PendingEnrolled {
    server: ServerUrl,
    enrolled: Enrolled,
    started_from: Option<String>,
    /// Snapshot of [`Hq::server_forget_epoch`] captured when the enrollment
    /// committed; if [`Hq::forget`] ran afterwards, `keep_enrolled` revokes
    /// this device as an orphan instead of resurrecting it (Round 15, P1 #2).
    forget_epoch: u64,
    sent_host: String,
    enrolled_host: Option<String>,
    subject_hash: Option<String>,
    ask: Ask,
}

/// Queue entry in [`Hq::pending_enrolled`]: `awaiting_retry` marks an item
/// that hit a transient persistence error so `consider_sign_in` for unrelated
/// servers does not spin-loop re-attempting it before the next backoff tick
/// (Round 13, P1 #4).
#[derive(Debug)]
pub(crate) struct QueuedEnrolled {
    pub(crate) pending: PendingEnrolled,
    pub(crate) awaiting_retry: bool,
}

/// Drop guard restoring retained queue entries to the front of
/// `Hq::pending_enrolled` both on normal loop exit and when a future (such as
/// `Hq::settle`) is cancelled by a timeout (Round 15, P1 #4).
struct RestoreBatchOnDrop<'a> {
    hq: &'a Hq,
    keep: Vec<QueuedEnrolled>,
}

impl Drop for RestoreBatchOnDrop<'_> {
    fn drop(&mut self) {
        if !self.keep.is_empty() {
            let items = std::mem::take(&mut self.keep);
            self.hq.push_pending_enrolled_front_all(items.into_iter());
        }
    }
}

/// Drop guard restoring a single popped [`PendingEnrolled`] to the front of
/// `Hq::pending_enrolled` if an async wait in `keep_enrolled` is cancelled
/// before hand-off to `spawn_blocking` or while revoking an orphan (Round 15,
/// P1 #4).
struct RequeueOnDrop<'a> {
    hq: &'a Hq,
    pending: Option<(PendingEnrolled, bool)>,
}

impl Drop for RequeueOnDrop<'_> {
    fn drop(&mut self) {
        if let Some((pending, awaiting_retry)) = self.pending.take() {
            self.hq.push_pending_enrolled_front(pending, awaiting_retry);
        }
    }
}

pub(crate) struct CommittedKeep {
    server: ServerUrl,
    adopted: bool,
    databases: usize,
    record: Pairing,
    authorization: Authorization,
}

pub(crate) enum SyncKeep {
    Committed(Box<CommittedKeep>),
    Orphan(Box<PendingEnrolled>),
    DeferredLocked(Box<PendingEnrolled>),
    RetryableError {
        pending: Box<PendingEnrolled>,
        error: HqError,
    },
    PermanentError {
        server: ServerUrl,
        ask: Ask,
        error: HqError,
    },
}

/// Guard held inside `keep_enrolled`'s `spawn_blocking` closure before
/// `SyncKeepDelivery` is constructed so even a panic decrements
/// `Hq::in_flight_keep` before releasing `lifecycle` (Round 16, P1-1).
struct InFlightKeepGuard {
    hq: Arc<Hq>,
    lifecycle: Option<tokio::sync::OwnedMutexGuard<()>>,
    armed: bool,
}

impl InFlightKeepGuard {
    fn new(hq: Arc<Hq>, lifecycle: tokio::sync::OwnedMutexGuard<()>) -> Self {
        hq.in_flight_keep.fetch_add(1, Ordering::SeqCst);
        Self {
            hq,
            lifecycle: Some(lifecycle),
            armed: true,
        }
    }

    fn into_delivery(mut self, outcome: SyncKeep) -> SyncKeepDelivery {
        self.armed = false;
        SyncKeepDelivery {
            hq: Arc::clone(&self.hq),
            lifecycle: self.lifecycle.take(),
            outcome: Some(outcome),
            in_flight_armed: true,
        }
    }
}

impl Drop for InFlightKeepGuard {
    fn drop(&mut self) {
        if self.armed {
            self.armed = false;
            self.hq.in_flight_keep.fetch_sub(1, Ordering::SeqCst);
        }
        drop(self.lifecycle.take());
    }
}

/// Owned payload transferred over `keep_enrolled`'s `tokio::sync::oneshot`
/// channel: handles BOTH `tx.send` returning `Err` AND `rx` dropping after
/// `tx.send` returned `Ok(())` (Round 16, P1-1 & P1-2), re-queueing any
/// unpersisted credential and decrementing `Hq::in_flight_keep` BEFORE
/// releasing `lifecycle`.
pub(crate) struct SyncKeepDelivery {
    hq: Arc<Hq>,
    lifecycle: Option<tokio::sync::OwnedMutexGuard<()>>,
    outcome: Option<SyncKeep>,
    in_flight_armed: bool,
}

impl SyncKeepDelivery {
    #[cfg(test)]
    pub(crate) fn for_test(
        hq: Arc<Hq>,
        lifecycle: tokio::sync::OwnedMutexGuard<()>,
        outcome: SyncKeep,
    ) -> Self {
        hq.in_flight_keep.fetch_add(1, Ordering::SeqCst);
        Self {
            hq,
            lifecycle: Some(lifecycle),
            outcome: Some(outcome),
            in_flight_armed: true,
        }
    }

    fn into_parts(mut self) -> (Option<tokio::sync::OwnedMutexGuard<()>>, Option<SyncKeep>) {
        if self.in_flight_armed {
            self.in_flight_armed = false;
            self.hq.in_flight_keep.fetch_sub(1, Ordering::SeqCst);
        }
        (self.lifecycle.take(), self.outcome.take())
    }
}

impl Drop for SyncKeepDelivery {
    fn drop(&mut self) {
        if let Some(outcome) = self.outcome.take() {
            match outcome {
                SyncKeep::DeferredLocked(pending) | SyncKeep::Orphan(pending) => {
                    self.hq.push_pending_enrolled_back(*pending, false);
                }
                SyncKeep::RetryableError { pending, .. } => {
                    self.hq.push_pending_enrolled_back(*pending, true);
                }
                SyncKeep::Committed(_) | SyncKeep::PermanentError { .. } => {}
            }
        }
        if self.in_flight_armed {
            self.in_flight_armed = false;
            self.hq.in_flight_keep.fetch_sub(1, Ordering::SeqCst);
        }
        // Release `lifecycle` strictly LAST so any subsequent `Hq::settle()`
        // waiting on `lifecycle` observes both the re-queued entry and
        // `in_flight_keep == 0`.
        drop(self.lifecycle.take());
    }
}

/// Independent wall-clock retry timer owned by [`Hq`] (outside
/// `Inner::sign_in`) for [`Hq::pending_enrolled`] and deferred
/// `restart_needed` recovery so switching servers or another server's
/// successful enrollment never cancels or strands a waiting credential
/// (Round 14, P1 #3 & #6).
#[derive(Default)]
pub(crate) struct PendingRetry {
    handle: Option<tokio::task::AbortHandle>,
    seq: u64,
    wait: Option<Duration>,
}

pub(crate) enum KeepOutcome {
    /// Persisted and restarted (if still the active server and not stopped).
    Kept,
    /// Persisted into keychain/disk AND mirrored into `inner.pairing`, but the
    /// subsequent `restart()` failed (e.g. transient keychain read error);
    /// callers must NOT re-queue or re-enter `consider_sign_in` (Round 13, #5).
    RestartFailed(ServerUrl),
    /// Pairing moved on before persistence; discarded device was revoked.
    RevokedOrphan,
    /// Protected store is locked; caller retains `PendingEnrolled` in queue.
    DeferredLocked(PendingEnrolled),
    /// Recoverable keychain/persistence/contention failure; caller retains
    /// `PendingEnrolled` in queue (per-server) and retries reconciliation
    /// without blocking unrelated servers (Round 13, #1, #4).
    RetryableError {
        pending: PendingEnrolled,
        error: HqError,
    },
    /// Non-recoverable state/ownership refusal (corrupt `domains.json` or
    /// `waiting-stale.json`, ambiguous kept-drive ownership): retire from the
    /// retry queue so unrelated servers are never blocked (Round 13, #4).
    PermanentError {
        server: ServerUrl,
        ask: Ask,
        error: HqError,
    },
}

enum ForgetBound {
    /// Cleared `bound` (or configuration/pairing already moved on).
    Done,
    /// Protected store locked while waiting for `lifecycle`; retry later
    /// (Round 12, #6).
    DeferredLocked,
}

impl SignInMemo {
    /// Cancel the running attempt unless its request is already sent; a
    /// sent one finishes on its own and finds itself replaced. The one that
    /// waits goes too.
    pub(crate) fn cancel(&mut self) {
        if let Some(waiting) = self.retry.take() {
            waiting.abort();
        }
        if let Some(running) = self.running.take() {
            if !running.committed.load(Ordering::SeqCst) {
                running.handle.abort();
            }
        }
    }

    /// Forget an answer that another server at this address may have given, so
    /// that the next attempt is made; whether there was one.
    pub(crate) fn forget_another(&mut self) -> bool {
        let another = matches!(
            self.outcome,
            Some(Outcome::NotOffered | Outcome::Mistrusted(_))
        );
        if another {
            self.settle_anew();
        }
        another
    }

    /// Say no more how the last attempt ended, and let the next be made. The
    /// one that runs goes on.
    pub(crate) fn settle_anew(&mut self) {
        self.outcome = None;
        self.tried = None;
    }
}

/// What an attempt asks of the server.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Ask {
    /// No credential: a new device.
    New,
    /// A paired device's credential, or one the server stopped taking:
    /// adopted under the same client id.
    Adopt,
}

/// What an attempt ended in.
enum Attempted {
    /// An outcome to remember for this account.
    Done(Outcome),
    /// A credential was kept (the restart that follows reads it).
    Kept,
    /// The server issued a credential while the protected store locked
    /// mid-flight; queued in `inner.pending_enrolled` until unlocked
    /// (Round 12, #1, #3).
    DeferredLocked,
    /// The server issued a credential, but keychain/disk persistence failed
    /// transiently; queued in `inner.pending_enrolled` so reconciliation
    /// retries without discarding the token or re-enrolling (Round 12, #4).
    DeferredRetry(String),
    /// The account moved on before anything was sent: nothing to remember,
    /// and the account as it is now is considered again.
    Superseded,
}

/// What an attestation ended in.
pub(super) enum Attest {
    /// Attested; the next is due by this.
    Kept(Bound),
    /// Not now; try again after [`ATTEST_RETRY`].
    Later,
    /// The configuration or the credential moved on.
    Stop,
}

/// Wait until an attestation can say whose a credential is: somebody is signed in whose
/// name is known, and the protected store is open. At `due_ms` it is made in any case.
/// Looked at when the account changes, and every [`ATTEST_RETRY`] for a store that was
/// opened meanwhile. `false` when the `Hq` is gone.
async fn until_owner_can_be_said(me: &Weak<Hq>, due_ms: i64) -> bool {
    loop {
        let (mut moved, look_ms) = {
            let Some(hq) = me.upgrade() else {
                return false;
            };
            let moved = hq.account_moved.subscribe();
            let known = hq.may_work_now()
                && matches!(hq.sign_in.account(), AccountState::SignedIn(account) if account.subject_hash.is_some());
            let now = hq.wall_ms();
            if known || now >= due_ms {
                return true;
            }
            let retry = i64::try_from(ATTEST_RETRY.as_millis()).unwrap_or(i64::MAX);
            (moved, due_ms.min(now.saturating_add(retry)))
        };
        tokio::select! {
            still = sleep_until_wall(me, look_ms) => {
                if !still {
                    return false;
                }
            }
            changed = moved.changed() => {
                if changed.is_err() {
                    return false;
                }
            }
        }
    }
}

/// Sleep until `hq`'s wall clock reads `at_ms`, never more than
/// [`ATTEST_TICK`] at a time: a monotonic sleep stops while the computer
/// sleeps, so each wake reads the wall clock again. `false` once the service
/// is gone.
async fn sleep_until_wall(hq: &Weak<Hq>, at_ms: i64) -> bool {
    loop {
        let Some(service) = hq.upgrade() else {
            return false;
        };
        let wait = at_ms.saturating_sub(service.wall_ms());
        drop(service);
        if wait <= 0 {
            return true;
        }
        let wait = Duration::from_millis(u64::try_from(wait).unwrap_or(u64::MAX));
        tokio::time::sleep(wait.min(ATTEST_TICK)).await;
    }
}

fn notice_sentence(name: &str, host: Option<&str>, kind: EnrolmentKind) -> String {
    let who = match host {
        Some(host) => format!("{name} on {host}"),
        None => name.to_owned(),
    };
    match kind {
        EnrolmentKind::Enrolled => format!("New device signed in: {who}."),
        EnrolmentKind::Adopted => format!("{who} signed in and kept its place."),
        EnrolmentKind::Paired => format!("New device paired with a code: {who}."),
    }
}

fn json_sentence(error: serde_json::Error) -> HqError {
    HqError::Sentence(error.to_string())
}

impl Hq {
    fn push_pending_enrolled_back(&self, pending: PendingEnrolled, awaiting_retry: bool) {
        let mut queue = lock(&self.pending_enrolled);
        queue.push_back(QueuedEnrolled {
            pending,
            awaiting_retry,
        });
        self.pending_enrolled_count
            .store(queue.len(), Ordering::SeqCst);
    }

    fn push_pending_enrolled_front(&self, pending: PendingEnrolled, awaiting_retry: bool) {
        let mut queue = lock(&self.pending_enrolled);
        queue.push_front(QueuedEnrolled {
            pending,
            awaiting_retry,
        });
        self.pending_enrolled_count
            .store(queue.len(), Ordering::SeqCst);
    }

    fn push_pending_enrolled_front_all(
        &self,
        items: impl DoubleEndedIterator<Item = QueuedEnrolled>,
    ) {
        let mut queue = lock(&self.pending_enrolled);
        for item in items.rev() {
            queue.push_front(item);
        }
        self.pending_enrolled_count
            .store(queue.len(), Ordering::SeqCst);
    }

    pub(crate) fn pop_front_pending_enrolled(&self) -> Option<QueuedEnrolled> {
        let mut queue = lock(&self.pending_enrolled);
        let item = queue.pop_front();
        self.pending_enrolled_count
            .store(queue.len(), Ordering::SeqCst);
        item
    }

    fn mark_all_pending_enrolled_ready(&self) {
        let mut queue = lock(&self.pending_enrolled);
        for item in queue.iter_mut() {
            item.awaiting_retry = false;
        }
    }

    fn has_ready_pending_enrolled(&self) -> bool {
        if self.pending_enrolled_count.load(Ordering::SeqCst) == 0 {
            return false;
        }
        lock(&self.pending_enrolled)
            .iter()
            .any(|item| !item.awaiting_retry)
    }

    pub(super) fn has_pending_enrolled_for(&self, server: &ServerUrl) -> bool {
        if self.pending_enrolled_count.load(Ordering::SeqCst) == 0 {
            return false;
        }
        lock(&self.pending_enrolled)
            .iter()
            .any(|item| &item.pending.server == server)
    }

    pub(super) fn has_pending_enrolled(&self) -> bool {
        self.pending_enrolled_count.load(Ordering::SeqCst) > 0
    }

    pub(super) fn is_flushing_pending_enrolled(&self) -> bool {
        self.flushing_pending_enrolled.load(Ordering::SeqCst)
    }

    /// Remove and return any queued credentials belonging to `server` when the
    /// person explicitly forgets that server (`Hq::forget`), so a forgotten
    /// server's deferred `Ask::New` credential cannot resurrect on retry.
    pub(super) fn take_pending_enrolled_for(&self, server: &ServerUrl) -> Vec<PendingEnrolled> {
        let mut queue = lock(&self.pending_enrolled);
        let mut kept = std::collections::VecDeque::with_capacity(queue.len());
        let mut discarded = Vec::new();
        while let Some(item) = queue.pop_front() {
            if &item.pending.server == server {
                discarded.push(item.pending);
            } else {
                kept.push_back(item);
            }
        }
        *queue = kept;
        self.pending_enrolled_count
            .store(queue.len(), Ordering::SeqCst);
        discarded
    }

    /// Best-effort revocation of deferred credentials discarded by `Hq::forget`.
    pub(super) async fn revoke_discarded_pending(&self, discarded: Vec<PendingEnrolled>) {
        for pending in discarded {
            let revoked = {
                let _contact = self.contacts.hold(&pending.server);
                self.routes
                    .revoke(
                        &pending.server,
                        &pending.enrolled.token,
                        &pending.enrolled.discovery.client_id,
                    )
                    .await
            };
            if let Err(error) = revoked {
                tracing::warn!(%error, "a discarded deferred device could not be revoked");
            }
        }
    }

    /// Cancel the independent deferred-credential / restart retry timer
    /// (called on `Hq::shutdown` and `Hq::settle`).
    pub(super) fn cancel_pending_enrolled_retry(&self) {
        let mut retry = lock(&self.pending_retry);
        if let Some(waiting) = retry.handle.take() {
            waiting.abort();
        }
        retry.seq = retry.seq.wrapping_add(1);
        retry.wait = None;
    }

    /// Reset deferred retry backoff once the queue is empty and no restart is
    /// pending.
    fn reset_pending_enrolled_retry(&self) {
        let mut retry = lock(&self.pending_retry);
        if let Some(waiting) = retry.handle.take() {
            waiting.abort();
        }
        retry.seq = retry.seq.wrapping_add(1);
        retry.wait = None;
    }

    /// Arm the independent wall-clock retry timer for `pending_enrolled` and
    /// `inner.restart_needed` if no timer is currently active (Round 14, P1 #3
    /// & #6). Never cancelled by `Inner::sign_in` resets or server switches.
    pub(super) fn schedule_pending_enrolled_retry(&self) {
        if self.stopped.load(Ordering::SeqCst) {
            return;
        }
        let mut retry = lock(&self.pending_retry);
        if retry
            .handle
            .as_ref()
            .is_some_and(|handle| !handle.is_finished())
        {
            return;
        }
        let wait = *retry.wait.get_or_insert(SIGN_IN_RETRY);
        let wait_ms = i64::try_from(wait.as_millis()).unwrap_or(i64::MAX);
        let at = self.wall_ms().saturating_add(wait_ms);
        retry.seq = retry.seq.wrapping_add(1);
        let (me, seq) = (self.me.clone(), retry.seq);
        let waiting = tokio::spawn(async move {
            if !sleep_until_wall(&me, at).await {
                return;
            }
            let Some(hq) = me.upgrade() else { return };
            {
                let mut retry = lock(&hq.pending_retry);
                if hq.stopped.load(Ordering::SeqCst) || retry.seq != seq {
                    return;
                }
                retry.handle = None;
                retry.wait = Some((wait * 2).min(ATTEST_RETRY_MAX));
            }
            if !hq.may_work_now() {
                let needs_restart = lock(&hq.inner).restart_needed;
                if hq.has_pending_enrolled() || needs_restart {
                    hq.schedule_pending_enrolled_retry();
                } else {
                    hq.reset_pending_enrolled_retry();
                }
                return;
            }
            hq.mark_all_pending_enrolled_ready();
            let triggered =
                hq.has_ready_pending_enrolled() && hq.trigger_pending_enrolled_reconcile();
            if !triggered {
                if lock(&hq.inner).restart_needed {
                    let hq = Arc::clone(&hq);
                    tokio::spawn(async move {
                        hq.retry_pending_restart().await;
                    });
                } else if !hq.has_pending_enrolled() {
                    hq.reset_pending_enrolled_retry();
                } else if !hq.is_flushing_pending_enrolled() {
                    hq.schedule_pending_enrolled_retry();
                }
            }
        });
        retry.handle = Some(waiting.abort_handle());
    }

    /// Spawn [`Hq::reconcile_pending_enrolled`] if unlocked, ready items exist,
    /// and no flush task is already running. Returns `true` when spawned.
    fn trigger_pending_enrolled_reconcile(&self) -> bool {
        if self.stopped.load(Ordering::SeqCst) || !self.may_work_now() {
            return false;
        }
        if self.is_flushing_pending_enrolled() || !self.has_ready_pending_enrolled() {
            return false;
        }
        if self
            .flushing_pending_enrolled
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return false;
        }
        if !self.has_ready_pending_enrolled() {
            self.flushing_pending_enrolled
                .store(false, Ordering::SeqCst);
            return false;
        }
        {
            let mut retry = lock(&self.pending_retry);
            if let Some(waiting) = retry.handle.take() {
                waiting.abort();
            }
            retry.seq = retry.seq.wrapping_add(1);
        }
        let me = self.me.clone();
        self.publish();
        tokio::spawn(async move {
            let Some(hq) = me.upgrade() else { return };
            hq.reconcile_pending_enrolled().await;
        });
        true
    }

    /// Retry `Hq::restart()` after a post-persistence restart failure left
    /// `inner.restart_needed = true` and live replication retired (Round 14,
    /// P1 #6).
    async fn retry_pending_restart(&self) {
        let lifecycle = self.lifecycle.lock().await;
        if self.stopped.load(Ordering::SeqCst) || !lock(&self.inner).restart_needed {
            return;
        }
        if !self.may_work_now() {
            drop(lifecycle);
            self.schedule_pending_enrolled_retry();
            return;
        }
        if let Err(error) = self.restart().await {
            tracing::warn!(%error, "deferred agents server restart failed; retrying later");
            drop(lifecycle);
            self.schedule_pending_enrolled_retry();
        } else {
            drop(lifecycle);
            if !self.has_pending_enrolled() {
                self.reset_pending_enrolled_retry();
            }
        }
    }

    /// Sign-in enrolment's view of this configuration (Settings).
    #[cfg(test)]
    pub(super) fn sign_in_vm(inner: &Inner) -> HqSignInVm {
        Self::sign_in_vm_with(inner, false)
    }

    /// Sign-in enrolment's view of this configuration (Settings), accounting
    /// for any enrollment credentials waiting in [`Hq::pending_enrolled`].
    pub(super) fn sign_in_vm_with(inner: &Inner, has_pending: bool) -> HqSignInVm {
        if inner.keyring_closed.is_some() {
            return HqSignInVm::unavailable();
        }
        let stale = inner
            .pairing
            .as_ref()
            .is_some_and(|pairing| renamed(pairing, inner.host.as_deref()));
        let Some(server) = &inner.server else {
            return HqSignInVm {
                name_pending: stale,
                ..HqSignInVm::unavailable()
            };
        };
        let host = server.host();
        let pairing = inner.pairing.as_ref();
        let bound = pairing.is_some_and(|pairing| pairing.bound.is_some());
        let vm = |state, sentence: String| HqSignInVm {
            state,
            name_pending: stale,
            sentence: Some(sentence),
        };
        // Renamed since the server last heard: it learns the name only from
        // an adoption under this client id, so nothing here ever points the
        // person at a new pairing or a fresh sign-in — a new client id with
        // whatever host it names (keeper-hq R69-02).
        if stale {
            if has_pending {
                return vm(
                    HqSignInState::Enrolling,
                    format!("Updating the name on {host}…"),
                );
            }
            return match (&inner.sign_in.running, &inner.sign_in.outcome) {
                (Some(_), _) => vm(
                    HqSignInState::Enrolling,
                    format!("Updating the name on {host}…"),
                ),
                (None, Some(Outcome::Refused(_) | Outcome::Mistrusted(_))) => vm(
                    HqSignInState::Refused,
                    format!(
                        "{host} would not move this device to its new name, so it still knows \
                         it by its old one. Reset the name here to match it; keeper never makes \
                         this a new device for a name."
                    ),
                ),
                (
                    None,
                    Some(Outcome::Failed(why) | Outcome::Unanswered(why) | Outcome::Unsure(why)),
                ) => vm(
                    HqSignInState::Refused,
                    format!(
                        "{why} {host} still knows this device by its old name; keeper tries again."
                    ),
                ),
                (None, Some(Outcome::NotOffered)) => vm(
                    HqSignInState::Refused,
                    format!(
                        "{host} does not sign devices in, so it still knows this device by its \
                         old name. Reset the name here to match it."
                    ),
                ),
                // A pairing code's credential with no account to sign in
                // with: nothing can tell the server, and nothing pretends to.
                (None, None) if !bound => vm(
                    HqSignInState::Unavailable,
                    format!(
                        "{host} knows this device by the name it was paired with; only your \
                         account's sign-in can give it this one."
                    ),
                ),
                (None, Some(Outcome::SignedOut) | None) => vm(
                    HqSignInState::Renamed,
                    format!("Sign in again to use the new name on {host}."),
                ),
            };
        }
        if bound && !inner.authorization.removed {
            return vm(
                HqSignInState::Enrolled,
                match &inner.sign_in.attest_problem {
                    Some(problem) => {
                        format!("Signed in: {host} knows this device by your account. {problem}")
                    }
                    None => format!("Signed in: {host} knows this device by your account."),
                },
            );
        }
        if inner.sign_in.running.is_some() || has_pending {
            return vm(
                HqSignInState::Enrolling,
                format!("Signing this device in to {host}…"),
            );
        }
        match &inner.sign_in.outcome {
            None | Some(Outcome::NotOffered) => HqSignInVm::unavailable(),
            Some(Outcome::SignedOut) => vm(
                HqSignInState::SignedOut,
                format!(
                    "Sign in to your account under Account, and keeper connects this device to \
                     {host}. There is no code to type."
                ),
            ),
            Some(
                Outcome::Refused(sentence)
                | Outcome::Mistrusted(sentence)
                | Outcome::Failed(sentence),
            ) => vm(HqSignInState::Refused, sentence.clone()),
            Some(Outcome::Unanswered(sentence) | Outcome::Unsure(sentence)) => {
                vm(HqSignInState::Enrolling, sentence.clone())
            }
        }
    }

    /// Enrol, adopt or sign in again if this configuration wants it and the
    /// account allows it; a no-op otherwise. Never waits: the attempt runs
    /// on its own, and a credential it keeps restarts the service. An
    /// attempt running for another account — another one, or another
    /// sign-in of it — is cancelled first, unless its request is sent.
    pub(super) fn consider_sign_in(&self) {
        if self.stopped.load(Ordering::SeqCst) {
            return;
        }
        if lock(&self.inner).keyring_closed.is_some() {
            return;
        }
        if !self.may_work_now() {
            let (needs_pending_retry, needs_restart) = {
                let mut inner = lock(&self.inner);
                if let Some(running) = &inner.sign_in.running {
                    if !running.committed.load(Ordering::SeqCst) {
                        inner.sign_in.cancel();
                    }
                }
                let retry_inactive = inner
                    .sign_in
                    .retry
                    .as_ref()
                    .is_none_or(tokio::task::AbortHandle::is_finished);
                let explicit_reconcile_only = matches!(
                    inner.sign_in.outcome,
                    Some(
                        Outcome::NotOffered
                            | Outcome::SignedOut
                            | Outcome::Refused(_)
                            | Outcome::Mistrusted(_)
                            | Outcome::Unsure(_)
                    )
                );
                let needs_sign_in = !explicit_reconcile_only
                    && inner.server.is_some()
                    && match &inner.pairing {
                        None => true,
                        Some(pairing) => {
                            pairing.bound.is_none()
                                || inner.authorization.removed
                                || renamed(pairing, inner.host.as_deref())
                        }
                    };
                if inner.sign_in.running.is_none()
                    && !self.is_flushing_pending_enrolled()
                    && retry_inactive
                    && needs_sign_in
                {
                    self.retry_sign_in(&mut inner);
                }
                (self.has_pending_enrolled(), inner.restart_needed)
            };
            if needs_pending_retry || needs_restart {
                self.schedule_pending_enrolled_retry();
            }
            return;
        }
        // Reconcile any READY queued enrollment credentials BEFORE starting a
        // new sign-in attempt; backoff-waiting items for OTHER servers never
        // block the active server from enrolling (Round 13, P1 #4).
        if self.is_flushing_pending_enrolled() {
            return;
        }
        if self.trigger_pending_enrolled_reconcile() {
            return;
        }
        let account = self.sign_in.account();
        let mut inner = lock(&self.inner);
        let Some(server) = inner.server.clone() else {
            return;
        };
        // If THIS server still has an issued credential awaiting backoff
        // reconciliation retry, do not start a duplicate `/devices/enroll` for
        // it; unrelated servers are unaffected (Round 13, P1 #4).
        if self.has_pending_enrolled_for(&server) {
            drop(inner);
            self.schedule_pending_enrolled_retry();
            return;
        }
        let mut cancelled = false;
        if let Some(running) = &inner.sign_in.running {
            if running.account == account || running.committed.load(Ordering::SeqCst) {
                return;
            }
            inner.sign_in.cancel();
            cancelled = true;
        }
        let ask = match &inner.pairing {
            None => Ask::New,
            Some(pairing) if pairing.bound.is_none() || inner.authorization.removed => Ask::Adopt,
            // Bound to the old name: adopted again under the new one (R-HQ-94).
            Some(pairing) if renamed(pairing, inner.host.as_deref()) => Ask::Adopt,
            // Signed in already: attestation keeps it, and one that waits
            // because nobody was signed in looks again.
            Some(_) => {
                drop(inner);
                self.account_moved.send_modify(|n| *n = n.wrapping_add(1));
                return;
            }
        };
        if account == AccountState::NoAccount {
            // One was shown, or the attempt just cancelled was.
            let changed = inner.sign_in.outcome.take().is_some() || cancelled;
            if let Some(waiting) = inner.sign_in.retry.take() {
                waiting.abort();
            }
            let said = inner.sign_in.tried.replace(account.clone()) == Some(account);
            drop(inner);
            if !said {
                tracing::info!("no account is set up here, so this device does not sign in to its agents server; it connects with a pairing code");
            }
            if changed {
                self.publish();
            }
            return;
        }
        // `Outcome::Unsure` is settled for incidental `consider_sign_in` calls
        // (such as another server's deferred credential draining) so it never
        // auto-enrolls a duplicate device; explicit `Hq::reconcile()` clears
        // `Outcome::Unsure` before calling `consider_sign_in` (Round 13, #3).
        let settled = matches!(
            inner.sign_in.outcome,
            Some(
                Outcome::NotOffered
                    | Outcome::SignedOut
                    | Outcome::Refused(_)
                    | Outcome::Mistrusted(_)
                    | Outcome::Unsure(_)
            )
        );
        if settled && inner.sign_in.tried.as_ref() == Some(&account) {
            drop(inner);
            // What the attempt just cancelled showed goes.
            if cancelled {
                self.publish();
            }
            return;
        }
        // This is the attempt that waited, or comes before it; another
        // account's begins the waits anew.
        if let Some(waiting) = inner.sign_in.retry.take() {
            waiting.abort();
        }
        if inner.sign_in.tried.as_ref() != Some(&account) {
            inner.sign_in.retry_wait = None;
        }
        let generation = inner.generation;
        let pairing = inner.pairing.clone();
        let committed = Arc::new(AtomicBool::new(false));
        let me = self.me.clone();
        let (mine, started) = (Arc::clone(&committed), account.clone());
        // Spawned and recorded under the lock, so the attempt finds itself
        // running when it first takes it.
        let handle = tokio::spawn(async move {
            let Some(hq) = me.upgrade() else { return };
            let attempted = hq
                .sign_in_attempt(generation, &server, pairing, ask, &started, &mine)
                .await;
            if hq.stopped.load(Ordering::SeqCst) {
                return;
            }
            // Somebody else may have signed in while its request was on the
            // way: nothing was begun for them then. Never read the account
            // keyring while the protected store is locked (Round 11, #2) and
            // run the keyring read off the Tokio worker (Round 15, P1 #3).
            let unlocked = hq.may_work_now();
            let moved = if unlocked && matches!(attempted, Attempted::Done(_)) {
                let sign_in = Arc::clone(&hq.sign_in);
                tokio::task::spawn_blocking(move || sign_in.account())
                    .await
                    .is_ok_and(|now| now != started)
            } else {
                false
            };
            if hq.stopped.load(Ordering::SeqCst) {
                return;
            }
            let mut inner = lock(&hq.inner);
            let current = inner.generation == generation
                && inner
                    .sign_in
                    .running
                    .as_ref()
                    .is_some_and(|running| Arc::ptr_eq(&running.committed, &mine));
            if !current {
                drop(inner);
                // Even if the configuration moved on while this committed
                // attempt was in flight (R1096-02), a queued credential MUST
                // still be reconciled via the independent `pending_retry` timer
                // (never `Inner::sign_in.retry`) so server switches or another
                // server's enrollment cannot strand it (Round 14, P1 #3).
                let deferred = matches!(
                    attempted,
                    Attempted::DeferredLocked | Attempted::DeferredRetry(_)
                );
                if deferred && !hq.stopped.load(Ordering::SeqCst) {
                    if matches!(attempted, Attempted::DeferredLocked)
                        && unlocked
                        && hq.trigger_pending_enrolled_reconcile()
                    {
                        return;
                    }
                    if hq.has_pending_enrolled() {
                        hq.schedule_pending_enrolled_retry();
                    }
                }
                return;
            }
            inner.sign_in.running = None;
            let mut schedule_pending_retry = false;
            let mut flush_pending_now = false;
            let again = match attempted {
                Attempted::Done(outcome) => {
                    say_ended(&outcome);
                    // Preserve explicit-reconcile-only behavior for
                    // `Outcome::Unsure` (and settled outcomes) even if the
                    // store locked concurrently (Round 12, #3).
                    let retryable = matches!(outcome, Outcome::Failed(_) | Outcome::Unanswered(_));
                    let again = moved && inner.sign_in.superseded + 1 < SUPERSEDED_LIMIT;
                    if again {
                        inner.sign_in.superseded += 1;
                    } else {
                        inner.sign_in.superseded = 0;
                        if retryable {
                            hq.retry_sign_in(&mut inner);
                        }
                    }
                    inner.sign_in.outcome = Some(outcome);
                    inner.sign_in.tried = if !unlocked && retryable {
                        None
                    } else {
                        Some(started)
                    };
                    again
                }
                Attempted::Kept => {
                    inner.sign_in.superseded = 0;
                    false
                }
                Attempted::DeferredLocked => {
                    inner.sign_in.superseded = 0;
                    inner.sign_in.tried = None;
                    if unlocked && hq.has_ready_pending_enrolled() {
                        flush_pending_now = true;
                    } else {
                        schedule_pending_retry = true;
                    }
                    false
                }
                Attempted::DeferredRetry(why) => {
                    inner.sign_in.superseded = 0;
                    inner.sign_in.tried = None;
                    let outcome = Outcome::Failed(why);
                    say_ended(&outcome);
                    inner.sign_in.outcome = Some(outcome);
                    schedule_pending_retry = true;
                    false
                }
                Attempted::Superseded => {
                    inner.sign_in.superseded += 1;
                    inner.sign_in.tried = None;
                    if !unlocked {
                        inner.sign_in.outcome = None;
                        hq.retry_sign_in(&mut inner);
                        false
                    } else if inner.sign_in.superseded >= SUPERSEDED_LIMIT {
                        tracing::warn!(
                            attempts = inner.sign_in.superseded,
                            "the account kept changing under the agents server's sign-in; waiting for the next change"
                        );
                        inner.sign_in.outcome = Some(Outcome::Failed(
                            "Your account kept changing while keeper signed this device in; it \
                             tries again when your account or this setting next changes."
                                .to_owned(),
                        ));
                        false
                    } else {
                        inner.sign_in.outcome = None;
                        true
                    }
                }
            };
            drop(inner);
            hq.publish();
            if flush_pending_now {
                if !hq.trigger_pending_enrolled_reconcile() && hq.has_pending_enrolled() {
                    hq.schedule_pending_enrolled_retry();
                }
            } else if schedule_pending_retry && hq.has_pending_enrolled() {
                hq.schedule_pending_enrolled_retry();
            } else if again {
                hq.consider_sign_in();
            }
        });
        inner.sign_in.running = Some(Running {
            handle,
            account,
            committed,
        });
        drop(inner);
        self.publish();
    }

    /// Try a sign-in that decided nothing again by itself: a service that
    /// started before the network did has nobody to ask it. The wait is on
    /// the wall clock, as an attestation's ([`sleep_until_wall`]).
    fn retry_sign_in(&self, inner: &mut Inner) {
        if let Some(waiting) = inner.sign_in.retry.take() {
            waiting.abort();
        }
        let wait = *inner.sign_in.retry_wait.get_or_insert(SIGN_IN_RETRY);
        let wait_ms = i64::try_from(wait.as_millis()).unwrap_or(i64::MAX);
        let at = self.wall_ms().saturating_add(wait_ms);
        inner.sign_in.retry_seq = inner.sign_in.retry_seq.wrapping_add(1);
        let (me, generation, seq) = (self.me.clone(), inner.generation, inner.sign_in.retry_seq);
        let waiting = tokio::spawn(async move {
            if !sleep_until_wall(&me, at).await {
                return;
            }
            let Some(hq) = me.upgrade() else { return };
            {
                let mut inner = lock(&hq.inner);
                if hq.stopped.load(Ordering::SeqCst)
                    || inner.generation != generation
                    || inner.sign_in.retry_seq != seq
                {
                    return;
                }
                // Clear this completed handle before `consider_sign_in` so a
                // still-locked store schedules the next backoff tick instead
                // of stalling permanently (Round 11, Finding #5).
                inner.sign_in.retry = None;
                inner.sign_in.retry_wait = Some((wait * 2).min(ATTEST_RETRY_MAX));
            }
            hq.consider_sign_in();
        });
        inner.sign_in.retry = Some(waiting.abort_handle());
    }

    /// Reconciles every READY queued [`PendingEnrolled`] in FIFO order once
    /// `may_work_now()` returns `true`. Pops one item at a time with
    /// drop-restoration so cancellation never drops queued entries, drops
    /// `sending` before any post-pass `sign_in.account()` lookup (which runs
    /// in `spawn_blocking` and is skipped after `stopped`), and always spawns
    /// `retry_pending_restart` when `inner.restart_needed` is set even while
    /// another server remains queued (Round 13-15).
    async fn reconcile_pending_enrolled(&self) {
        let sending = Arc::clone(&self.sending).read_owned().await;
        if self.stopped.load(Ordering::SeqCst) {
            self.flushing_pending_enrolled
                .store(false, Ordering::SeqCst);
            return;
        }
        let mut keep = RestoreBatchOnDrop {
            hq: self,
            keep: Vec::new(),
        };
        let mut failed_servers: std::collections::HashSet<String> =
            std::collections::HashSet::new();
        let mut reconciled_any = false;
        let mut restart_failed_server: Option<ServerUrl> = None;
        let mut retry_errors: Vec<(ServerUrl, String)> = Vec::new();
        let mut permanent_errors: Vec<(ServerUrl, Ask, String)> = Vec::new();

        while let Some(item) = self.pop_front_pending_enrolled() {
            if item.awaiting_retry || failed_servers.contains(item.pending.server.as_str()) {
                keep.keep.push(QueuedEnrolled {
                    pending: item.pending,
                    awaiting_retry: true,
                });
                continue;
            }
            match self.keep_enrolled(item.pending, false).await {
                KeepOutcome::Kept | KeepOutcome::RevokedOrphan => {
                    reconciled_any = true;
                }
                KeepOutcome::RestartFailed(server) => {
                    reconciled_any = true;
                    restart_failed_server = Some(server);
                }
                KeepOutcome::DeferredLocked(pending) => {
                    keep.keep.push(QueuedEnrolled {
                        pending,
                        awaiting_retry: false,
                    });
                    break;
                }
                KeepOutcome::RetryableError { pending, error } => {
                    tracing::warn!(
                        server = %pending.server.as_str(),
                        %error,
                        "the agents server's deferred credential could not be kept; retaining for retry"
                    );
                    let server = pending.server.clone();
                    failed_servers.insert(server.as_str().to_owned());
                    retry_errors.push((server, error.to_string()));
                    keep.keep.push(QueuedEnrolled {
                        pending,
                        awaiting_retry: true,
                    });
                }
                KeepOutcome::PermanentError { server, ask, error } => {
                    tracing::error!(
                        server = %server.as_str(),
                        %error,
                        "deferred server credential could not be persisted due to non-recoverable \
                         domain or ownership state; retiring from retry queue"
                    );
                    permanent_errors.push((server, ask, error.to_string()));
                }
            }
        }
        // Push retained items back BEFORE releasing `sending` so a waiting
        // `Hq::settle()` sees every remaining entry (Round 15, P1 #3 & #4).
        drop(keep);
        if self.stopped.load(Ordering::SeqCst) {
            self.flushing_pending_enrolled
                .store(false, Ordering::SeqCst);
            drop(sending);
            return;
        }
        drop(sending);

        let unlocked = self.may_work_now();
        let account_now =
            if !permanent_errors.is_empty() && unlocked && !self.stopped.load(Ordering::SeqCst) {
                let sign_in = Arc::clone(&self.sign_in);
                tokio::task::spawn_blocking(move || sign_in.account())
                    .await
                    .ok()
            } else {
                None
            };
        if self.stopped.load(Ordering::SeqCst) {
            self.flushing_pending_enrolled
                .store(false, Ordering::SeqCst);
            return;
        }
        let unlocked = self.may_work_now();
        let (consider_again, still_restart_needed, current_restart_failed) = {
            let mut inner = lock(&self.inner);
            self.flushing_pending_enrolled
                .store(false, Ordering::SeqCst);
            let current_server = inner.server.clone();
            let current_restart_failed = restart_failed_server
                .as_ref()
                .is_some_and(|s| current_server.as_ref() == Some(s));
            if let Some((_, why)) = retry_errors
                .iter()
                .rev()
                .find(|(s, _)| current_server.as_ref() == Some(s))
            {
                let outcome = Outcome::Failed(why.clone());
                say_ended(&outcome);
                inner.sign_in.outcome = Some(outcome);
            } else if let Some((server, ask, why)) = permanent_errors
                .iter()
                .rev()
                .find(|(s, _, _)| current_server.as_ref() == Some(s))
            {
                let outcome = match ask {
                    Ask::New => unsure(server.host(), why),
                    Ask::Adopt => Outcome::Refused(why.clone()),
                };
                say_ended(&outcome);
                inner.sign_in.outcome = Some(outcome);
                inner.sign_in.tried = account_now;
            }
            let current_has_pending = current_server
                .as_ref()
                .is_some_and(|s| self.has_pending_enrolled_for(s));
            let still_restart_needed = inner.restart_needed;
            if reconciled_any && !self.has_pending_enrolled() && !still_restart_needed {
                inner.sign_in.retry_wait = None;
            }
            (
                unlocked && !current_has_pending && !current_restart_failed,
                still_restart_needed,
                current_restart_failed,
            )
        };
        let still_has_ready = self.has_ready_pending_enrolled();
        let still_has_any = self.has_pending_enrolled();
        self.publish();
        if !self.stopped.load(Ordering::SeqCst) {
            // Never starve `restart_needed` recovery behind another server's
            // continually failing queue entry (Round 15, P1 #1).
            let spawned_restart = still_restart_needed && !current_restart_failed && unlocked;
            if spawned_restart {
                let me = self.me.clone();
                tokio::spawn(async move {
                    if let Some(hq) = me.upgrade() {
                        hq.retry_pending_restart().await;
                    }
                });
            }
            if still_has_ready && unlocked {
                if !self.trigger_pending_enrolled_reconcile() && self.has_pending_enrolled() {
                    self.schedule_pending_enrolled_retry();
                }
                return;
            }
            if still_has_any || (still_restart_needed && !spawned_restart) {
                self.schedule_pending_enrolled_retry();
            } else if !still_restart_needed {
                self.reset_pending_enrolled_retry();
            }
            if consider_again {
                self.consider_sign_in();
            }
        }
    }

    /// Called by [`Hq::settle`] while holding the exclusive `sending` write
    /// guard after `stopped` is set: reconciles every queued [`PendingEnrolled`]
    /// one item at a time so timeout cancellation never drops untried or
    /// retained entries, offloading blocking keychain/disk I/O off the Tokio
    /// async workers (Round 13 #2/#4, Round 14 #1/#2, Round 15 #4).
    pub(super) async fn flush_pending_enrolled_for_settle(&self) {
        // Wait for any orphaned `spawn_blocking` persistence left over from a
        // previously cancelled `settle()` before checking whether the queue is
        // empty (Round 16, P1-1). Cancel-safe and deadlock-free because
        // `settle()` holds exclusive `sending.write()`.
        while self.in_flight_keep.load(Ordering::SeqCst) > 0 {
            drop(self.lifecycle.lock().await);
        }
        let pending = self.pending_enrolled_count.load(Ordering::SeqCst);
        if pending == 0 {
            return;
        }
        if !self.may_work_now() {
            tracing::warn!(
                pending,
                "shutdown settled while this device's protected store remained locked; \
                 deferred server credentials could not be persisted to the keychain"
            );
            return;
        }
        let mut keep = RestoreBatchOnDrop {
            hq: self,
            keep: Vec::new(),
        };
        let mut failed_servers: std::collections::HashSet<String> =
            std::collections::HashSet::new();

        while let Some(item) = self.pop_front_pending_enrolled() {
            if failed_servers.contains(item.pending.server.as_str()) {
                keep.keep.push(item);
                continue;
            }
            match self.keep_enrolled(item.pending, item.awaiting_retry).await {
                KeepOutcome::Kept | KeepOutcome::RestartFailed(_) | KeepOutcome::RevokedOrphan => {}
                KeepOutcome::DeferredLocked(pending) => {
                    keep.keep.push(QueuedEnrolled {
                        pending,
                        awaiting_retry: false,
                    });
                    tracing::warn!(
                        pending =
                            keep.keep.len() + self.pending_enrolled_count.load(Ordering::SeqCst),
                        "protected store locked during shutdown settlement; deferred server \
                         credentials could not be persisted to the keychain"
                    );
                    break;
                }
                KeepOutcome::RetryableError { pending, error } => {
                    tracing::warn!(
                        server = %pending.server.as_str(),
                        %error,
                        "deferred server credential could not be persisted during shutdown settlement"
                    );
                    failed_servers.insert(pending.server.as_str().to_owned());
                    keep.keep.push(QueuedEnrolled {
                        pending,
                        awaiting_retry: true,
                    });
                }
                KeepOutcome::PermanentError { server, error, .. } => {
                    tracing::error!(
                        server = %server.as_str(),
                        %error,
                        "deferred server credential could not be persisted during shutdown \
                         settlement due to non-recoverable domain or ownership state"
                    );
                }
            }
        }
        // `keep` drops here, restoring retained entries to the front of
        // `self.pending_enrolled` both on normal completion and on timeout
        // cancellation.
    }

    /// Whether the attempt holding `committed` may send its request now: this
    /// process goes on, so somebody will keep the answer ([`Hq::settle`]), its
    /// configuration is the current one, it is still the running attempt, and
    /// the account is still the one it was started for. Returns `Some(epoch)`
    /// carrying `server`'s current [`Hq::server_forget_epoch`] and marks the
    /// attempt sent under the same lock a restart/forget cancels under. Runs
    /// `sign_in.account()` in `spawn_blocking` so holding `sending` never
    /// blocks a Tokio worker (Round 15, P1 #2 & #3).
    async fn commit(
        &self,
        generation: u64,
        server: &ServerUrl,
        account: &AccountState,
        committed: &Arc<AtomicBool>,
    ) -> Option<u64> {
        if self.stopped.load(Ordering::SeqCst) || !self.may_work_now() {
            return None;
        }
        let sign_in = Arc::clone(&self.sign_in);
        let Ok(now) = tokio::task::spawn_blocking(move || sign_in.account()).await else {
            return None;
        };
        if self.stopped.load(Ordering::SeqCst) || !self.may_work_now() {
            return None;
        }
        let inner = lock(&self.inner);
        let current = inner.generation == generation
            && inner
                .sign_in
                .running
                .as_ref()
                .is_some_and(|running| Arc::ptr_eq(&running.committed, committed));
        if !current || now != *account || self.stopped.load(Ordering::SeqCst) {
            return None;
        }
        let forget_epoch = self.server_forget_epoch(server);
        committed.store(true, Ordering::SeqCst);
        Some(forget_epoch)
    }

    /// One attempt: the server's sign-in checked against the account, a
    /// token minted from that same account, the enrolment, the credential
    /// kept.
    async fn sign_in_attempt(
        &self,
        generation: u64,
        server: &ServerUrl,
        pairing: Option<Pairing>,
        ask: Ask,
        state: &AccountState,
        committed: &Arc<AtomicBool>,
    ) -> Attempted {
        let host = server.host().to_owned();
        if !self.may_work_now() {
            return Attempted::Done(Outcome::Unanswered(
                "this device's protected store is locked".to_owned(),
            ));
        }
        let (answer, sent_host, forget_epoch, _sending) = {
            let _contact = self.contacts.hold(server);
            let config = match self.routes.auth_config(server).await {
                Ok(config) => config,
                Err(RouteError::Refused { status: 404, .. }) => {
                    return Attempted::Done(Outcome::NotOffered)
                }
                Err(error) => {
                    return Attempted::Done(Outcome::Unanswered(route_sentence(server, &error)))
                }
            };
            let account = match state {
                AccountState::NoAccount => return Attempted::Done(Outcome::NotOffered),
                AccountState::Unread(_) => {
                    return Attempted::Done(Outcome::Unanswered(
                        "keeper could not read your account's sign-in from this computer's \
                         keyring; unlock it, and keeper tries again."
                            .to_owned(),
                    ))
                }
                AccountState::SignedOut(account) | AccountState::SignedIn(account) => account,
            };
            if let Err(mistrust) = trusts(&config, account) {
                tracing::warn!(
                    ?mistrust,
                    "the agents server trusts another sign-in; nothing was sent to it"
                );
                return Attempted::Done(Outcome::Mistrusted(mistrust_sentence(&host, &mistrust)));
            }
            if matches!(state, AccountState::SignedOut(_)) {
                return Attempted::Done(Outcome::SignedOut);
            }
            // Recheck protected-store admission after `/auth/config` so a lock
            // during config retrieval never triggers OIDC refresh / keychain
            // I/O (Round 11, Finding #2).
            if !self.may_work_now() {
                return Attempted::Done(Outcome::Unanswered(
                    "this device's protected store is locked".to_owned(),
                ));
            }
            let token = match self.sign_in.fresh_token(account).await {
                Ok(token) => token,
                Err(TokenError::NeedsSignIn(why)) => {
                    tracing::info!(%why, "the account's sign-in is no longer good");
                    return Attempted::Done(Outcome::SignedOut);
                }
                Err(TokenError::Unavailable(why)) => {
                    return Attempted::Done(Outcome::Unanswered(format!(
                        "keeper could not reach your account's sign-in: {why}"
                    )))
                }
                Err(TokenError::Changed) => return Attempted::Superseded,
            };
            // From here to the answer kept: a stop waits for it
            // ([`Hq::settle`]).
            let sending = Arc::clone(&self.sending).read_owned().await;
            let Some(forget_epoch) = self.commit(generation, server, state, committed).await else {
                tracing::info!(
                    "the account or the server changed while signing in; nothing was sent"
                );
                return Attempted::Superseded;
            };
            let device_token = match ask {
                Ask::New => None,
                Ask::Adopt => pairing.as_ref().map(|pairing| pairing.token.as_str()),
            };
            // The names as they are now, not when keeper started. A new
            // credential — and the first sign-in of one a pairing code made,
            // which the server may hold with no host — is created under the
            // system's name, never the one set in Settings: the server keeps
            // that as `t4_host` (R-HQ-94 amendment 2 (4)). The name set here
            // follows by the adoption that comes after, under the same id.
            let hosts = (self.device_host)();
            let first = match ask {
                Ask::New => true,
                Ask::Adopt => pairing
                    .as_ref()
                    .is_none_or(|pairing| pairing.bound.is_none()),
            };
            let device_host = if first { hosts.system } else { hosts.name };
            let answer = self
                .routes
                .enroll(
                    server,
                    &token,
                    &self.device_name,
                    &device_host,
                    device_token,
                )
                .await;
            (answer, device_host, forget_epoch, sending)
        };
        let enrolled = match answer {
            Ok(enrolled) => enrolled,
            Err(RouteError::Refused { code, status }) => {
                tracing::info!(%code, status, "the agents server refused to sign this device in");
                return Attempted::Done(match code.as_str() {
                    "hq.signin_disabled" => Outcome::NotOffered,
                    "hq.device_unknown" => Outcome::Refused(format!(
                        "{host} does not know this device, so signing in cannot keep it. Remove \
                         this server's copies, and keeper signs it in as a new device. {}",
                        crate::vm::GOES_WITH_THE_COPIES
                    )),
                    "hq.adopt.other_person" => Outcome::Refused(format!(
                        "This device was paired for someone other than the account signed in \
                         here, so {host} would not move it onto your sign-in."
                    )),
                    "hq.not_a_person" => Outcome::Refused(format!(
                        "{host} does not list your account as one of its people. Pair this \
                         device with a code."
                    )),
                    _ => Outcome::Failed(format!("{host} refused the sign-in: {code}.")),
                });
            }
            Err(error) => {
                let why = route_sentence(server, &error);
                return match ask {
                    Ask::New => Attempted::Done(unsure(&host, &why)),
                    // Asked again it is the same device, or one the server
                    // says it no longer knows.
                    Ask::Adopt => Attempted::Done(Outcome::Unanswered(why)),
                };
            }
        };
        // What the attempt started from: no credential, or the one it adopted.
        let started_from = match ask {
            Ask::New => None,
            Ask::Adopt => pairing.as_ref().map(|pairing| pairing.token.clone()),
        };
        // The host the credential was created with: this one's, or the one
        // an adopted credential carries (amendment 2 (6)).
        let enrolled_host = match ask {
            Ask::New => known_host(&sent_host),
            Ask::Adopt => pairing.as_ref().and_then(|pairing| {
                pairing
                    .enrolled_host
                    .clone()
                    .or_else(|| pairing.host.clone())
            }),
        };
        let subject_hash = match state {
            AccountState::SignedIn(account) => account.subject_hash.clone(),
            _ => None,
        };
        match self
            .keep_enrolled(
                PendingEnrolled {
                    server: server.clone(),
                    enrolled,
                    started_from,
                    forget_epoch,
                    sent_host,
                    enrolled_host,
                    subject_hash,
                    ask,
                },
                false,
            )
            .await
        {
            KeepOutcome::Kept | KeepOutcome::RestartFailed(_) | KeepOutcome::RevokedOrphan => {
                Attempted::Kept
            }
            KeepOutcome::DeferredLocked(pending) => {
                self.push_pending_enrolled_back(pending, false);
                Attempted::DeferredLocked
            }
            KeepOutcome::RetryableError { pending, error } => {
                tracing::warn!(
                    %error,
                    "the agents server's credential could not be kept; retaining for reconciliation retry"
                );
                self.push_pending_enrolled_back(pending, true);
                Attempted::DeferredRetry(error.to_string())
            }
            KeepOutcome::PermanentError { ask, error, .. } => {
                tracing::error!(
                    %error,
                    "the agents server's credential could not be persisted due to non-recoverable \
                     domain or ownership state"
                );
                match ask {
                    Ask::New => Attempted::Done(unsure(&host, &error.to_string())),
                    Ask::Adopt => Attempted::Done(Outcome::Refused(error.to_string())),
                }
            }
        }
    }

    /// Keep what an enrolment answered — in the keychain item of the server
    /// it was sent to, where a pairing's token lives, replacing it — and
    /// restart on it if that server is still the one set. A sent request is
    /// not thrown away for a configuration that changed (R1096-02): the
    /// server may already have issued the device or rotated the old token.
    ///
    /// If the protected store locked mid-flight or persistence hits a
    /// recoverable error, the caller retains [`PendingEnrolled`] in the FIFO
    /// queue without discarding the issued credential. Non-recoverable state
    /// or ownership refusals return [`KeepOutcome::PermanentError`] so
    /// unrelated servers are never blocked (Round 13, #1, #4, #5).
    ///
    /// It replaces only what the attempt started from — no credential, or
    /// the token it adopted (`started_from`). If the item moved on meanwhile
    /// (a Forget, or a newer attempt that kept its own), the answer is
    /// discarded and its device is revoked with its own token, so the person
    /// is left with no credential nothing holds (R1096-07).
    pub(crate) async fn keep_enrolled(
        &self,
        pending: PendingEnrolled,
        awaiting_retry: bool,
    ) -> KeepOutcome {
        // Re-queue `pending` at the front if this future is cancelled (e.g.
        // `tokio::time::timeout` on `Hq::settle`) while waiting on `lifecycle`
        // (Round 15, P1 #4).
        let mut requeue = RequeueOnDrop {
            hq: self,
            pending: Some((pending, awaiting_retry)),
        };
        let lifecycle = Arc::clone(&self.lifecycle).lock_owned().await;
        let Some((pending, _)) = requeue.pending.take() else {
            return KeepOutcome::RevokedOrphan;
        };
        if !self.may_work_now() {
            return KeepOutcome::DeferredLocked(pending);
        }
        let Some(hq) = self.me.upgrade() else {
            return KeepOutcome::DeferredLocked(pending);
        };
        let server_for_panic = pending.server.clone();
        let ask_for_panic = pending.ask;
        // Offload all synchronous keychain and filesystem persistence off the
        // Tokio async workers via `oneshot` carrying an owned
        // `SyncKeepDelivery` guard so shutdown settlement (`Hq::settle`) honors
        // caller timeouts even if the OS secret service blocks, re-queues any
        // unpersisted credential AND decrements `in_flight_keep` BEFORE
        // releasing `lifecycle` whether `tx.send` fails OR `rx` drops after
        // `tx.send` succeeded (Round 14-16).
        let (tx, rx) = tokio::sync::oneshot::channel::<SyncKeepDelivery>();
        let in_flight = InFlightKeepGuard::new(Arc::clone(&hq), lifecycle);
        tokio::task::spawn_blocking(move || {
            let outcome = (|| -> SyncKeep {
                if !hq.may_work_now() {
                    return SyncKeep::DeferredLocked(Box::new(pending));
                }
                // Check server forget epoch under `lifecycle` BEFORE touching
                // keychain or files so an already-popped or in-flight `Ask::New`
                // can never resurrect a server deleted by `Hq::forget`
                // (Round 15, P1 #2).
                if hq.server_forget_epoch(&pending.server) != pending.forget_epoch {
                    return SyncKeep::Orphan(Box::new(pending));
                }
                let key = keychain_key(&pending.server);
                let prev_raw: Option<String> = match hq.platform.keychain_get(&key) {
                    Ok(raw) => raw,
                    Err(error) => {
                        return SyncKeep::RetryableError {
                            pending: Box::new(pending),
                            error: error.into(),
                        };
                    }
                };
                // Re-check protected-store admission immediately after the
                // potentially blocking `keychain_get` so an expired admission
                // never enters filesystem or keychain mutations (Round 15, P1 #5).
                if !hq.may_work_now() {
                    return SyncKeep::DeferredLocked(Box::new(pending));
                }
                let now: Option<String> = prev_raw
                    .as_deref()
                    .and_then(|stored| serde_json::from_str::<Pairing>(stored).ok())
                    .map(|pairing| pairing.token);
                // If an earlier attempt persisted our newly issued token before
                // a later step (`authorization.save`) and keychain rollback both
                // failed, recognize our own token so retry completes persistence
                // instead of revoking it as an orphan (Round 14, P1 #5).
                let already_ours = now.as_deref() == Some(pending.enrolled.token.as_str());
                if now != pending.started_from && !already_ours {
                    return SyncKeep::Orphan(Box::new(pending));
                }
                let data_dir = match hq.data_dir() {
                    Ok(dir) => dir,
                    Err(error) => {
                        return SyncKeep::RetryableError {
                            pending: Box::new(pending),
                            error,
                        };
                    }
                };
                let record = Pairing {
                    token: pending.enrolled.token.clone(),
                    actor_id: pending.enrolled.discovery.actor_id.clone(),
                    client_id: pending.enrolled.discovery.client_id.clone(),
                    name: hq.device_name.clone(),
                    bound: Some(Bound {
                        attested_at_ms: hq.wall_ms(),
                        window_ms: ATTEST_WINDOW_MS,
                    }),
                    host: known_host(&pending.sent_host),
                    enrolled_host: pending.enrolled_host.clone(),
                    subject_hash: pending.subject_hash.clone(),
                };
                let mut authorization = Authorization::listed(
                    pending.enrolled.discovery.databases.clone(),
                    &pending.enrolled.discovery.entries,
                );
                match hq.commit_pairing_and_auth_classified(
                    &data_dir,
                    &pending.server,
                    &record,
                    &mut authorization,
                    false,
                    Some(prev_raw),
                ) {
                    Ok(()) => SyncKeep::Committed(Box::new(CommittedKeep {
                        server: pending.server,
                        adopted: pending.enrolled.adopted,
                        databases: pending.enrolled.discovery.databases.len(),
                        record,
                        authorization,
                    })),
                    Err(crate::CommitError::Locked) => SyncKeep::DeferredLocked(Box::new(pending)),
                    Err(crate::CommitError::Retryable(error)) => SyncKeep::RetryableError {
                        pending: Box::new(pending),
                        error,
                    },
                    Err(crate::CommitError::Permanent(error)) => SyncKeep::PermanentError {
                        server: pending.server,
                        ask: pending.ask,
                        error,
                    },
                }
            })();
            // Transfer ownership of `(lifecycle, outcome)` into
            // `SyncKeepDelivery`: if `rx` already dropped (`Err`), or if `rx`
            // drops after `Ok(())` before polling, `SyncKeepDelivery::drop`
            // re-queues any unpersisted entry and decrements `in_flight_keep`
            // before dropping `lifecycle`.
            let delivery = in_flight.into_delivery(outcome);
            let _ = tx.send(delivery);
        });
        let (lifecycle, outcome) = match rx.await {
            Ok(delivery) => match delivery.into_parts() {
                (Some(lifecycle), Some(outcome)) => (lifecycle, outcome),
                _ => {
                    return KeepOutcome::PermanentError {
                        server: server_for_panic,
                        ask: ask_for_panic,
                        error: HqError::Sentence("empty persistence delivery".to_owned()),
                    };
                }
            },
            Err(error) => {
                return KeepOutcome::PermanentError {
                    server: server_for_panic,
                    ask: ask_for_panic,
                    error: HqError::Sentence(error.to_string()),
                };
            }
        };
        let committed = match outcome {
            SyncKeep::Committed(committed) => *committed,
            SyncKeep::DeferredLocked(pending) => return KeepOutcome::DeferredLocked(*pending),
            SyncKeep::Orphan(pending) => {
                drop(lifecycle);
                let server = pending.server.clone();
                let token = pending.enrolled.token.clone();
                let client_id = pending.enrolled.discovery.client_id.clone();
                let adopted = pending.enrolled.adopted;
                let mut requeue_orphan = RequeueOnDrop {
                    hq: self,
                    pending: Some((*pending, false)),
                };
                tracing::warn!(
                    adopted,
                    "the agents server answered a sign-in this device has moved on from; revoking its device"
                );
                let revoked = {
                    let _contact = self.contacts.hold(&server);
                    self.routes.revoke(&server, &token, &client_id).await
                };
                requeue_orphan.pending = None;
                if let Err(error) = revoked {
                    tracing::warn!(%error, "the discarded device could not be revoked");
                }
                return KeepOutcome::RevokedOrphan;
            }
            SyncKeep::RetryableError { pending, error } => {
                return KeepOutcome::RetryableError {
                    pending: *pending,
                    error,
                };
            }
            SyncKeep::PermanentError { server, ask, error } => {
                return KeepOutcome::PermanentError { server, ask, error };
            }
        };
        let CommittedKeep {
            server,
            adopted,
            databases,
            record,
            authorization,
        } = committed;
        tracing::info!(
            adopted,
            databases,
            "this device signed in to its agents server"
        );
        let (set, retired) = if self.stopped.load(Ordering::SeqCst) {
            // Kept for the next start when this service has stopped
            // meanwhile: nothing opens after a stop.
            (false, None)
        } else {
            let mut inner = lock(&self.inner);
            let set = inner.server.as_ref() == Some(&server);
            if set {
                inner.refusals.clear();
                // Immediately retire old-token tasks, mirror the persisted
                // bound credential into `inner`, and set `restart_needed`
                // BEFORE `restart()` so if `restart()` fails transiently, no
                // stale task using the spent token can mark the device removed,
                // `inner.pairing` never triggers duplicate enrollment, and
                // either `reconcile()` or `pending_retry` restores live
                // replication (Round 13 P1 #5, Round 14 P1 #6).
                inner.generation += 1;
                let retired = Self::retire_all(&mut inner);
                let ownership = crate::pairing_ownership_of(Some(&server), Some(&record), false);
                inner.pairing = Some(record);
                inner.authorization = authorization;
                // The restart below finds this person here already and sees no change.
                inner.owner_epoch = inner.owner_epoch.saturating_add(1);
                inner.restart_needed = true;
                inner.sign_in.outcome = None;
                inner.sign_in.tried = None;
                self.set_pairing_ownership_state(ownership);
                (true, Some(retired))
            } else {
                (false, None)
            }
        };
        if let Some(retired) = retired {
            crate::retire(retired).await;
        }
        if set && !self.stopped.load(Ordering::SeqCst) {
            if !self.may_work_now() {
                drop(lifecycle);
                self.schedule_pending_enrolled_retry();
                return KeepOutcome::RestartFailed(server);
            }
            if let Err(error) = self.restart().await {
                tracing::warn!(%error, "the agents server kept the credential but restart failed");
                drop(lifecycle);
                self.schedule_pending_enrolled_retry();
                return KeepOutcome::RestartFailed(server);
            }
        }
        KeepOutcome::Kept
    }

    /// The wall clock read by attestation timers and withdrawal-doubt checks,
    /// ms since the epoch. Tests move or pin it as a computer asleep or with a
    /// clock jump would ([`Hq::advance_wall`], [`Hq::set_wall_ms`]).
    pub(super) fn wall_ms(&self) -> i64 {
        #[cfg(test)]
        if let Some(pinned) = *lock(&self.wall_pin) {
            return pinned;
        }
        #[cfg(test)]
        let offset = self.wall_offset.load(Ordering::SeqCst);
        #[cfg(not(test))]
        let offset = 0;
        now_ms().saturating_add(offset)
    }

    /// As if the computer slept through `by`: the wall clock moves on, the
    /// monotonic one does not.
    #[cfg(test)]
    pub(super) fn advance_wall(&self, by: Duration) {
        let by = i64::try_from(by.as_millis()).unwrap_or(i64::MAX);
        self.wall_offset.fetch_add(by, Ordering::SeqCst);
    }

    /// Keep a credential that came from a sign-in attested: wake when it is
    /// due ([`Bound::due_at_ms`]), attest, wait for the next. One refused or
    /// failed is tried again after [`ATTEST_RETRY`], doubling at each one in
    /// a row up to [`ATTEST_RETRY_MAX`], so a refusal that stands mints a
    /// token a few times a day, not every ten minutes (R1096-08); a success
    /// starts the schedule over. Every wait is measured on the wall clock
    /// ([`sleep_until_wall`]), so a computer that slept does not sleep through
    /// it (R1096-09), and an account that changed meanwhile ends one that
    /// follows a refusal. Held with the configuration's tasks, so a restart
    /// plans it again.
    ///
    /// `unverified`: an older keeper kept the credential and not whose sign-in it came
    /// from ([`crate::PairingOwnership::UnverifiedOidc`]). The server says it with an
    /// attestation, so the first is not waited six days for: it is made as soon as a
    /// person is signed in whose name can be kept with it.
    pub(super) fn schedule_attest(&self, inner: &mut Inner, bound: Bound, unverified: bool) {
        let generation = inner.generation;
        let me = self.me.clone();
        let task = tokio::spawn(async move {
            let mut bound = bound;
            let mut unverified = unverified;
            let mut retry = ATTEST_RETRY;
            // The account an attestation last could not be made for, said once.
            let mut said: Option<AccountState> = None;
            'due: loop {
                if unverified {
                    if !until_owner_can_be_said(&me, bound.due_at_ms()).await {
                        return;
                    }
                } else if !sleep_until_wall(&me, bound.due_at_ms()).await {
                    return;
                }
                let Some(hq) = me.upgrade() else { return };
                let mut moved = hq.account_moved.subscribe();
                let (tried, outcome) = if !hq.may_work_now() {
                    // Protected store is locked: skip session reads, network
                    // requests, and keyring writes, and retry on the normal
                    // non-zero exponential backoff schedule (Round 10, P1 #3).
                    (None, Attest::Later)
                } else {
                    let tried = hq.sign_in.account();
                    let nobody =
                        matches!(tried, AccountState::SignedOut(_) | AccountState::NoAccount);
                    if nobody && said.as_ref() != Some(&tried) {
                        tracing::info!("nobody is signed in to the account, so this device's sign-in to its agents server is not renewed until somebody is");
                        said = Some(tried.clone());
                    }
                    let verdict = hq.attest(generation).await;
                    (Some(tried), verdict)
                };
                match outcome {
                    Attest::Kept(next) => {
                        bound = next;
                        retry = ATTEST_RETRY;
                        unverified = false;
                    }
                    Attest::Later => {
                        let retry_ms = i64::try_from(retry.as_millis()).unwrap_or(i64::MAX);
                        let retry_at = hq.wall_ms().saturating_add(retry_ms);
                        drop(hq);
                        let waited = sleep_until_wall(&me, retry_at);
                        tokio::pin!(waited);
                        loop {
                            tokio::select! {
                                still = &mut waited => {
                                    if !still {
                                        return;
                                    }
                                    break;
                                }
                                // Somebody signed in, or another account: now
                                // (only when unlocked so locked stores never
                                // spin or touch the keyring).
                                Ok(()) = moved.changed() => {
                                    let Some(hq) = me.upgrade() else { return };
                                    if hq.may_work_now()
                                        && tried
                                            .as_ref()
                                            .is_none_or(|prev| hq.sign_in.account() != *prev)
                                    {
                                        retry = ATTEST_RETRY;
                                        continue 'due;
                                    }
                                }
                            }
                        }
                        // What waits for the owner's name waits an hour at most.
                        let most = if unverified {
                            ATTEST_TICK
                        } else {
                            ATTEST_RETRY_MAX
                        };
                        retry = (retry * 2).min(most);
                    }
                    Attest::Stop => return,
                }
            }
        });
        inner.attesting = Some(task.abort_handle());
        inner.tasks.push(task);
    }

    /// Say in Settings why this configuration's attestation is refused, or
    /// that it is not any more.
    fn note_attest(&self, generation: u64, problem: Option<String>) {
        let changed = {
            let mut inner = lock(&self.inner);
            if inner.generation != generation || inner.sign_in.attest_problem == problem {
                false
            } else {
                inner.sign_in.attest_problem = problem;
                true
            }
        };
        if changed {
            self.publish();
        }
    }

    pub(super) async fn attest(&self, generation: u64) -> Attest {
        if !self.may_work_now() {
            return Attest::Later;
        }
        let state = self.sign_in.account();
        let account = match &state {
            AccountState::SignedIn(account) => account,
            // Signing in again is the person's to do; until then the
            // credential may lapse, and the next sign-in adopts it back.
            _ => return Attest::Later,
        };
        let (server, pairing) = {
            let inner = lock(&self.inner);
            if inner.generation != generation {
                return Attest::Stop;
            }
            // Asked nothing while the server does not know this device: once it
            // does, attesting begins anew.
            if inner.authorization.removed {
                return Attest::Later;
            }
            match (&inner.server, &inner.pairing) {
                (Some(server), Some(pairing)) => (server.clone(), pairing.clone()),
                _ => return Attest::Stop,
            }
        };
        let answer = {
            let _contact = self.contacts.hold(&server);
            let config = match self.routes.auth_config(&server).await {
                Ok(config) => config,
                Err(error) => {
                    tracing::info!(%error, "the agents server's sign-in could not be read; attesting later");
                    return Attest::Later;
                }
            };
            if let Err(mistrust) = trusts(&config, account) {
                tracing::warn!(
                    ?mistrust,
                    "the agents server trusts another sign-in; nothing was sent to it"
                );
                return Attest::Later;
            }
            // Recheck protected-store admission after `/auth/config` so a lock
            // during config retrieval never triggers OIDC refresh / keychain
            // I/O (Round 11, Finding #2).
            if !self.may_work_now() {
                return Attest::Later;
            }
            let token = match self.sign_in.fresh_token(account).await {
                Ok(token) => token,
                Err(error) => {
                    tracing::info!(%error, "no sign-in token to attest with; attesting later");
                    return Attest::Later;
                }
            };
            // Check admission BEFORE reading `self.sign_in.account()` so a
            // lock during token minting never touches the keyring either
            // (Round 11, Finding #2).
            if !self.may_work_now() {
                return Attest::Later;
            }
            // The account the server was checked against is still the one
            // signed in, and the configuration is still this one (R1096-01).
            if self.sign_in.account() != state {
                tracing::info!("the account changed while attesting; nothing was sent");
                return Attest::Later;
            }
            if lock(&self.inner).generation != generation {
                return Attest::Stop;
            }
            self.routes.attest(&server, &token, &pairing.token).await
        };
        match answer {
            Ok(attested) => {
                let window = attested.lapses_at_ms - attested.attested_at_ms;
                let bound = Bound {
                    attested_at_ms: self.wall_ms(),
                    window_ms: if window > 0 { window } else { ATTEST_WINDOW_MS },
                };
                match self
                    .keep_attested(
                        generation,
                        &server,
                        &pairing,
                        bound,
                        account.subject_hash.as_deref(),
                    )
                    .await
                {
                    Ok(true) => {
                        tracing::info!("this device's sign-in was attested to its agents server");
                        self.note_attest(generation, None);
                        Attest::Kept(bound)
                    }
                    // Another attestation of this very credential was kept meanwhile: the
                    // schedule goes on from that one.
                    Ok(false) => {
                        let inner = lock(&self.inner);
                        let kept = inner.pairing.as_ref().filter(|now| {
                            inner.generation == generation && now.token == pairing.token
                        });
                        kept.and_then(|now| now.bound)
                            .map_or(Attest::Stop, Attest::Kept)
                    }
                    Err(error) => {
                        tracing::warn!(%error, "the attestation could not be kept");
                        Attest::Later
                    }
                }
            }
            // Paired, never signed in: an enrolment adopts it instead.
            Err(RouteError::Refused { status: 409, code }) if code == "hq.attest.not_enrolled" => {
                if !self.may_work_now() {
                    return Attest::Later;
                }
                match self.forget_bound(generation, &server, &pairing).await {
                    ForgetBound::Done => Attest::Stop,
                    ForgetBound::DeferredLocked => Attest::Later,
                }
            }
            // The device token itself is unknown: revoked, rotated by another
            // adoption, or asked of another server at this address. Discovery
            // stops the device where it hears the same, and a sign-in adopts it
            // back where the server still can (R1096-04). Where discovery is
            // answered well, this was no word of the device's own server.
            Err(RouteError::Refused { status: 401, code }) if code == "hq.device_unknown" => {
                tracing::warn!(%code, "the agents server does not know this device's credential; attesting later");
                let mut inner = lock(&self.inner);
                if inner.generation == generation {
                    self.schedule_discovery(&mut inner, Duration::ZERO);
                }
                Attest::Later
            }
            // The credential is another person's sign-in: the one refusal
            // that names this device, so asking again cannot change it. The
            // credential lapses, and the sign-in after it says why.
            Err(RouteError::Refused { status: 403, code }) if code == "hq.attest.other_person" => {
                tracing::warn!(%code, "the agents server says this device is another person's; attesting stops");
                self.note_attest(
                    generation,
                    Some(format!(
                        "{} says this device was signed in by someone else, so keeper cannot \
                         renew it with your sign-in. It stops working when that sign-in lapses.",
                        server.host()
                    )),
                );
                Attest::Stop
            }
            // Every other refusal — of the sign-in token (`hq.signin.stale`,
            // `.replayed`, …), of the person, app or role an administrator can
            // restore (`hq.not_a_person`, `hq.signin.role`, …), or a 403 that
            // is not keeper-hq's at all (a proxy page) — or nothing decided:
            // after a growing wait, ask again. A 401 also asks the server
            // again whether the device is known.
            Err(error) => {
                tracing::info!(%error, "the attestation did not go through; attesting later");
                if let RouteError::Refused { status, code } = &error {
                    if *status == 401 {
                        let mut inner = lock(&self.inner);
                        if inner.generation == generation {
                            self.schedule_discovery(&mut inner, Duration::ZERO);
                        }
                    }
                    self.note_attest(
                        generation,
                        Some(format!(
                            "{} refused to renew this device's sign-in ({code}); keeper asks \
                             again later.",
                            server.host()
                        )),
                    );
                }
                Attest::Later
            }
        }
    }

    /// Record a new attestation on the kept credential; `false` when the
    /// configuration or the credential moved on meanwhile.
    async fn keep_attested(
        &self,
        generation: u64,
        server: &ServerUrl,
        pairing: &Pairing,
        bound: Bound,
        subject_hash: Option<&str>,
    ) -> Result<bool, HqError> {
        let _lifecycle = self.lifecycle.lock().await;
        if !self.may_work_now() {
            return Err(HqError::Sentence(
                "this device's protected store is locked".to_owned(),
            ));
        }
        let mut inner = lock(&self.inner);
        if inner.generation != generation || inner.pairing.as_ref() != Some(pairing) {
            return Ok(false);
        }
        let record = Pairing {
            bound: Some(bound),
            subject_hash: subject_hash
                .map(str::to_owned)
                .or_else(|| pairing.subject_hash.clone()),
            ..pairing.clone()
        };
        let stored = serde_json::to_string(&record).map_err(json_sentence)?;
        self.platform.keychain_set(&keychain_key(server), &stored)?;
        let ownership =
            crate::pairing_ownership_of(Some(server), Some(&record), inner.authorization.removed);
        inner.pairing = Some(record);
        let said = self.pairing_ownership() != ownership;
        self.set_pairing_ownership_state(ownership);
        drop(inner);
        // Whose the credential is was not known before, and what waited for it has no
        // other word of it.
        if said {
            self.touch();
        }
        Ok(true)
    }

    /// The server says this credential never came from a sign-in: keep it
    /// as a pairing, and let an enrolment adopt it. Returns
    /// [`ForgetBound::DeferredLocked`] if the protected store locked while
    /// waiting for `lifecycle` so attestation retries rather than stopping
    /// permanently (Round 12, #6).
    async fn forget_bound(
        &self,
        generation: u64,
        server: &ServerUrl,
        pairing: &Pairing,
    ) -> ForgetBound {
        {
            let _lifecycle = self.lifecycle.lock().await;
            if !self.may_work_now() {
                return ForgetBound::DeferredLocked;
            }
            let mut inner = lock(&self.inner);
            if inner.generation != generation || inner.pairing.as_ref() != Some(pairing) {
                return ForgetBound::Done;
            }
            let record = Pairing {
                bound: None,
                subject_hash: None,
                ..pairing.clone()
            };
            match serde_json::to_string(&record) {
                Ok(stored) => {
                    if let Err(error) = self.platform.keychain_set(&keychain_key(server), &stored) {
                        tracing::warn!(%error, "the agents server pairing could not be kept");
                    }
                }
                Err(error) => {
                    tracing::warn!(%error, "the agents server pairing could not be kept")
                }
            }
            let ownership = crate::pairing_ownership_of(
                Some(server),
                Some(&record),
                inner.authorization.removed,
            );
            inner.pairing = Some(record);
            self.set_pairing_ownership_state(ownership);
        }
        self.consider_sign_in();
        ForgetBound::Done
    }

    /// The person's newest "new device" notices from their other devices
    /// (S-ID-8): signed in, adopted, or paired with a code. A server
    /// without the route has none.
    pub async fn enrolments(&self) -> Result<Vec<HqEnrolmentVm>, HqError> {
        let (server, pairing) = self.paired()?;
        let answer = {
            let _contact = self.contacts.hold(&server);
            self.routes.enrolments(&server, &pairing.token).await
        };
        let notices = match answer {
            Ok(notices) => notices,
            Err(RouteError::Refused { status: 404, .. }) => Vec::new(),
            Err(error) => return Err(HqError::Sentence(route_sentence(&server, &error))),
        };
        Ok(notices
            .into_iter()
            .filter(|notice| !notice.this_device)
            .map(|notice| HqEnrolmentVm {
                sentence: notice_sentence(&notice.name, notice.host.as_deref(), notice.kind),
                client_id: notice.client_id,
                at_ms: notice.at_ms,
            })
            .collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn account() -> AccountSignIn {
        AccountSignIn {
            account: "acme".to_owned(),
            issuer: "https://id.example.org".to_owned(),
            client_id: "keeper".to_owned(),
            scopes: vec!["openid".to_owned(), "urn:x:aud".to_owned()],
            sign_in: Some("first".to_owned()),
            subject_hash: None,
        }
    }

    /// The account the descriptor provider names now, swappable.
    fn org(
        p: &Arc<crate::testing::FakePlatform>,
        now: &Arc<std::sync::Mutex<AccountDescriptor>>,
    ) -> OrgAccount {
        let now = Arc::clone(now);
        OrgAccount::new(
            Arc::clone(p) as Arc<dyn Platform>,
            move || Some(now.lock().expect("descriptor").clone()),
            || Ok(crate::testing::http()),
        )
    }

    #[tokio::test]
    async fn org_account_mints_only_for_the_account_the_server_was_checked_against() {
        let p = Arc::new(crate::testing::FakePlatform::default());
        let d = crate::testing::signed_in_account(&p, "");
        let now = Arc::new(std::sync::Mutex::new(d.clone()));
        let org = org(&p, &now);
        let AccountState::SignedIn(checked) = org.account() else {
            panic!("signed in");
        };
        // Same account: it goes on to mint (here: no refresh token, so the
        // sign-in is no longer good — but it was the right account to ask).
        assert!(matches!(
            org.fresh_token(&checked).await,
            Err(TokenError::NeedsSignIn(_))
        ));
        // Another issuer is configured meanwhile: nothing is minted at all.
        let mut other = d.clone();
        other.auth.issuer = "https://id.elsewhere.dev".to_owned();
        *now.lock().expect("descriptor") = other;
        assert_eq!(org.fresh_token(&checked).await, Err(TokenError::Changed));
        // So is another account with the same issuer.
        let mut renamed = d;
        renamed.id = "other".to_owned();
        *now.lock().expect("descriptor") = renamed;
        assert_eq!(org.fresh_token(&checked).await, Err(TokenError::Changed));
    }

    fn config(issuer: &str, client: &str, scopes: &[&str]) -> AuthConfig {
        AuthConfig {
            issuer: issuer.to_owned(),
            client_id: client.to_owned(),
            scopes: scopes.iter().map(|s| (*s).to_owned()).collect(),
        }
    }

    #[test]
    fn a_token_goes_only_to_a_server_naming_the_accounts_own_issuer_client_and_scopes() {
        let a = account();
        assert_eq!(
            trusts(&config("https://id.example.org", "keeper", &["openid"]), &a),
            Ok(())
        );
        // Exact strings: a trailing slash is another issuer.
        assert_eq!(
            trusts(&config("https://id.example.org/", "keeper", &[]), &a),
            Err(Mistrust::Issuer)
        );
        assert_eq!(
            trusts(&config("https://id.example.org", "other", &[]), &a),
            Err(Mistrust::Client)
        );
        assert_eq!(
            trusts(
                &config("https://id.example.org", "keeper", &["openid", "roles"]),
                &a
            ),
            Err(Mistrust::Scope("roles".to_owned()))
        );
    }

    #[test]
    fn an_attestation_is_due_six_days_into_seven_and_not_before() {
        let day = 24 * 60 * 60 * 1000;
        let bound = Bound {
            attested_at_ms: 1_000,
            window_ms: 7 * day,
        };
        assert_eq!(bound.due_at_ms(), 1_000 + 6 * day);
        // The server's own window rules.
        let short = Bound {
            attested_at_ms: 0,
            window_ms: 70,
        };
        assert_eq!(short.due_at_ms(), 60);
    }

    #[test]
    fn a_notice_names_the_device_its_host_and_how_it_came() {
        assert_eq!(
            notice_sentence("keeper", Some("kalypso"), EnrolmentKind::Enrolled),
            "New device signed in: keeper on kalypso."
        );
        assert_eq!(
            notice_sentence("keeper", Some("hesperia"), EnrolmentKind::Adopted),
            "keeper on hesperia signed in and kept its place."
        );
        assert_eq!(
            notice_sentence("keeper", None, EnrolmentKind::Paired),
            "New device paired with a code: keeper."
        );
    }

    #[test]
    fn org_account_caches_signed_in_state_without_repeating_keychain_reads() {
        use std::sync::atomic::AtomicUsize;

        struct CountingPlatform {
            inner: Arc<crate::testing::FakePlatform>,
            reads: Arc<AtomicUsize>,
        }

        impl Platform for CountingPlatform {
            fn data_dir(&self) -> Result<std::path::PathBuf, keeper_core::error::CoreError> {
                self.inner.data_dir()
            }
            fn keychain_set(
                &self,
                key: &str,
                value: &str,
            ) -> Result<(), keeper_core::error::CoreError> {
                self.inner.keychain_set(key, value)
            }
            fn keychain_get(
                &self,
                key: &str,
            ) -> Result<Option<String>, keeper_core::error::CoreError> {
                self.reads.fetch_add(1, Ordering::SeqCst);
                self.inner.keychain_get(key)
            }
            fn keychain_delete(&self, key: &str) -> Result<(), keeper_core::error::CoreError> {
                self.inner.keychain_delete(key)
            }
            fn open_url(&self, url: &str) -> Result<(), keeper_core::error::CoreError> {
                self.inner.open_url(url)
            }
            fn notify(
                &self,
                title: &str,
                body: &str,
                target: &keeper_core::vm::NotifyTarget,
            ) -> Result<(), keeper_core::error::CoreError> {
                self.inner.notify(title, body, target)
            }
            fn sidecar_path(
                &self,
                name: &str,
            ) -> Result<std::path::PathBuf, keeper_core::error::CoreError> {
                self.inner.sidecar_path(name)
            }
            fn exclude_from_backup(
                &self,
                path: &std::path::Path,
            ) -> Result<(), keeper_core::error::CoreError> {
                self.inner.exclude_from_backup(path)
            }
            fn set_badge_count(
                &self,
                count: Option<u32>,
            ) -> Result<(), keeper_core::error::CoreError> {
                self.inner.set_badge_count(count)
            }
        }

        let inner = Arc::new(crate::testing::FakePlatform::default());
        let d = crate::testing::signed_in_account(&inner, "");
        let reads = Arc::new(AtomicUsize::new(0));
        let platform = Arc::new(CountingPlatform {
            inner: Arc::clone(&inner),
            reads: Arc::clone(&reads),
        });
        let now = Arc::new(Mutex::new(d.clone()));
        let descriptor = Arc::clone(&now);
        let org = OrgAccount::new(
            platform as Arc<dyn Platform>,
            move || Some(descriptor.lock().expect("descriptor").clone()),
            || Ok(crate::testing::http()),
        );

        // 100 consecutive steady-state calls read the keychain exactly once.
        for _ in 0..100 {
            assert!(matches!(org.account(), AccountState::SignedIn(_)));
        }
        assert_eq!(reads.load(Ordering::SeqCst), 1);

        // Explicit invalidation refreshes once.
        org.invalidate();
        assert!(matches!(org.account(), AccountState::SignedIn(_)));
        assert_eq!(reads.load(Ordering::SeqCst), 2);
        assert!(matches!(org.account(), AccountState::SignedIn(_)));
        assert_eq!(reads.load(Ordering::SeqCst), 2);

        // In-process session change generation refreshes once.
        session::note_changed();
        assert!(matches!(org.account(), AccountState::SignedIn(_)));
        assert_eq!(reads.load(Ordering::SeqCst), 3);

        // Descriptor change refreshes once.
        let mut updated = d;
        updated.auth.required_role = Some("missing-role".to_owned());
        *now.lock().expect("descriptor") = updated;
        assert!(matches!(org.account(), AccountState::SignedOut(_)));
        assert_eq!(reads.load(Ordering::SeqCst), 4);
    }

    #[test]
    fn org_account_keeps_in_memory_session_when_keyring_locks_mid_run() {
        let p = Arc::new(crate::testing::FakePlatform::default());
        let d = crate::testing::signed_in_account(&p, "");
        let now = Arc::new(Mutex::new(d.clone()));
        let org = org(&p, &now);

        let AccountState::SignedIn(before) = org.account() else {
            panic!("expected signed in before lock");
        };

        // Simulate mid-run keyring lock/crash: even after invalidation,
        // OrgAccount keeps using the in-memory signed-in account and NEVER
        // logs the person out.
        p.fail_keychain_get.store(true, Ordering::SeqCst);
        org.invalidate();
        assert_eq!(org.account(), AccountState::SignedIn(before));

        // Once the keyring unlocks and the session is genuinely removed,
        // real sign-out is honoured immediately.
        p.fail_keychain_get.store(false, Ordering::SeqCst);
        p.keychain_delete(&session::session_key(&d.id))
            .expect("delete session");
        org.invalidate();
        assert!(matches!(org.account(), AccountState::SignedOut(_)));
    }
}
