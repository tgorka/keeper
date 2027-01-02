//! The one adapter of `keeper-ports`: a `syncular_client::SyncClient` on
//! a replica file, driven as a blocking host (SPEC §8.4) on its own owner
//! thread, with realtime over the `native-transport` WebSocket.
//!
//! Every request the client makes passes through a [`GatedTransport`]: a gate
//! any thread can close, after which no request starts, and an origin check
//! that allows a server-issued segment URL only on the server's origin, and a
//! blob URL also on the object store the server announced for the database.
//! Closing a replica closes its gate before anything else; a refused credential
//! closes it for good and turns the client's own transport switch off.
//!
//! The owner thread is the only thread that touches the client. Its timing is
//! [`Schedule`]'s: a round at least every [`HEARTBEAT`], because the client
//! cannot see an idle socket die; a round that cannot reach the server backs
//! off (1 s doubling to a minute); a socket that will not open backs off on
//! its own streak, which a successful HTTP round does not reset; a refused
//! round stops the link. Reads go to a second, read-only connection on the
//! same file (`FileQuerySnapshotReader`, WAL), so a read never queues behind a
//! round.
//!
//! The blob cache (`blob_cache`): the client's own cap is set from
//! [`BLOB_CACHE_MAX_BYTES`], and the owner keeps the cached bodies under it
//! by keeper's rule — least recently used first, never a body the outbox
//! pins — through a third connection on the same file, used only on the
//! owner thread, after an upload, an open and a round.

use std::collections::{BTreeSet, HashMap};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender, SyncSender};
use std::sync::{Arc, LazyLock, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use serde_json::{json, Map, Value};
use syncular_client::api::{
    CommitDelivery, CommitOperationOutcome, CommitOutcome, CommitOutcomeResolution,
    CommitOutcomeStatus, ResolveCommitOutcomeInput, UnitStatus, WindowCoverage,
};
use syncular_client::native_transport::{HostTransport, Inbound};
use syncular_client::ssp2::ControlMessage;
use syncular_client::{
    BlobDownload, BlobUploadGrant, ClientLimits, FileQuerySnapshotReader, Mutation, RealtimeState,
    RemoteClientError, SegmentRequest, SyncClient, SyncIntent, SyncOutcome, SyncRemoteClient,
    Transport, TransportError, UnitScopes,
};
use tokio::sync::watch;

use crate::behind::{Behind, Owes};
use crate::blob_cache::{evictions, AccessLog, CachedBlob, StagedBlob, BLOB_CACHE_MAX_BYTES};
use keeper_ports::{
    Arrears, BeforeLink, BlobBody, Covered, Delivery, LinkState, Opener, Peer, Refusal,
    RefusedCommit, Rejection, Replica, ReplicaError, ReplicaSpec, ReplicaState, RowOp, RowWrites,
    ServedRow, Unit, UploadRefusal, WindowBase, WindowState, CONFLICT, CREDENTIAL_REFUSED,
};

/// A round at least this often while linked without a live WebSocket.
pub const HEARTBEAT: Duration = Duration::from_secs(5);
/// A round at least this often while linked with a connected realtime WebSocket.
pub const CONNECTED_HEARTBEAT: Duration = Duration::from_secs(60);
/// One HTTP request's deadline; a firewalled server costs a round at most this.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(15);
/// One round's deadline across every request it makes.
const ROUND_DEADLINE: Duration = Duration::from_secs(30);
/// The longest wait between two attempts on a server that cannot be reached.
const MAX_BACKOFF: Duration = Duration::from_secs(60);
/// How soon a unit the server withdrew is asked about again, and how late at the latest.
const ASK_AGAIN_FIRST: Duration = Duration::from_secs(60);
const ASK_AGAIN_LATEST: Duration = Duration::from_secs(60 * 60);

/// The contract's schema IR, compiled into keeper (`syncular/`).
const SCHEMA_IR: &str = include_str!("../../../../syncular/syncular.ir.json");

/// The contract's schema, parsed once.
static SCHEMA: LazyLock<Result<Value, String>> =
    LazyLock::new(|| serde_json::from_str(SCHEMA_IR).map_err(|error| error.to_string()));

/// The contract's schema.
pub fn schema() -> Result<&'static Value, ReplicaError> {
    SCHEMA
        .as_ref()
        .map_err(|error| ReplicaError::Client(format!("the contract's schema: {error}")))
}

mod before_link;
mod behind;
pub mod blob_cache;
pub mod limits;
pub mod transfer;
#[cfg(test)]
mod withdrawn_tests;

#[cfg(any(test, feature = "outcome-journal"))]
pub mod journal;

#[cfg(test)]
mod parity_tests;

#[cfg(test)]
mod rooms_live_tests;

fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

/// The code a request refused by a closed gate fails with.
const CLOSED: &str = "transport.closed";

/// The code a request aborted because the consent policy generation changed
/// between unit reconciliation and network transmission/application fails with.
const CONSENT_CHANGED: &str = "transport.consent_changed";

/// Live, generation-checked policy controlling which unit scope keys a replica
/// must exclude before admitting or sending any pull round, and whether this
/// device's protected store is currently admitted to sync.
pub trait UnitExclusionPolicy: Send + Sync {
    /// Monotonic generation bumped whenever consent/exclusion policy or
    /// protected-store lock state changes (opt-out, forget, lock, unlock).
    fn generation(&self) -> u64;
    /// Scope keys that must not be registered or pulled under the current
    /// decision (e.g. `["settings_owner"]` when unopted/opted-out/locked).
    fn excluded_scope_keys(&self) -> Vec<String>;
    /// Whether this device's protected store is currently admitted to sync
    /// (`false` when locked/shut). Re-evaluated at the transport boundary
    /// before sending any network request AND before returning any response
    /// payload to `SyncClient`.
    fn may_work_now(&self) -> bool {
        true
    }
    /// Scope keys controlled by this policy whose presence in `_syncular_units`
    /// triggers live transport-boundary `excluded_scope_keys()` revalidation
    /// even when the process generation counter did not change (Round 9, P1 #3).
    fn managed_scope_keys(&self) -> &[&'static str] {
        &["settings_owner"]
    }
}

/// Live transport-boundary consent guard captured at unit reconciliation.
struct ConsentGuard {
    policy: Arc<dyn UnitExclusionPolicy>,
    admitted_gen: u64,
    admitted_excluded: Vec<String>,
    /// `true` whenever any scope key in `policy.managed_scope_keys()` is
    /// registered in `SyncClient` (or `units()` could not be inspected), so
    /// `GatedTransport::check()` revalidates `policy.excluded_scope_keys()`
    /// live even if the process generation counter did not increment.
    has_sensitive_units: bool,
}

/// The client's transport behind a gate and an origin check.
pub(crate) struct GatedTransport {
    inner: HostTransport,
    open: Arc<AtomicBool>,
    /// Optional live consent guard checked before sending network pull
    /// requests, before returning pull responses, AND before admitting inbound
    /// WebSocket frames to `SyncClient`.
    consent_guard: Option<ConsentGuard>,
    /// The replica's server; `None` for a replica that never links.
    origin: Option<url::Origin>,
    /// The object store the server last announced for this database.
    store: keeper_ports::StoreSlot,
    /// What became of the last remote operation ([`Reach`]): `None` while
    /// none left this device (the gate was closed, or the transport refused
    /// it before sending).
    reached: Option<Reach>,
    /// The uploads the server refused since the round began, each with its
    /// refusal, read from its failure at the transport ([`upload_refusal`]).
    /// A refusal the client takes as final lets the round go on, so more
    /// than one can arrive in a round.
    refused_uploads: Vec<(String, Rejection)>,
    /// Opened to pull only (119.6): every upload method refuses before a
    /// byte leaves, whatever the client's round asks for — another writer of
    /// the same file may queue a blob after the replica was admitted.
    pull_only: bool,
}

impl GatedTransport {
    fn check(&self) -> Result<(), TransportError> {
        if !self.open.load(Ordering::SeqCst) {
            return Err(TransportError::new(
                CLOSED,
                "this replica's network is closed",
            ));
        }
        if let Some(guard) = &self.consent_guard {
            if !guard.policy.may_work_now() {
                return Err(TransportError::new(
                    CLOSED,
                    "this device's protected store is locked",
                ));
            }
            if guard.policy.generation() != guard.admitted_gen {
                return Err(TransportError::new(
                    CONSENT_CHANGED,
                    "consent decision changed during sync round",
                ));
            }
            if guard.has_sensitive_units
                && guard.policy.excluded_scope_keys() != guard.admitted_excluded
            {
                return Err(TransportError::new(
                    CONSENT_CHANGED,
                    "authoritative consent eligibility changed during sync round",
                ));
            }
        }
        Ok(())
    }

    /// An upload leaves only a replica that is not pull-only (119.6). The
    /// refusal names no `retryable: false`, so the client keeps the queued
    /// blob (another writer's pending work) and ends the round failed.
    fn check_upload(&self) -> Result<(), TransportError> {
        if self.pull_only {
            return Err(TransportError::new(
                PULL_ONLY,
                "a pull-only replica uploads nothing",
            ));
        }
        self.check()
    }

    /// A server-issued segment URL is fetched only on the server's own origin.
    fn check_segment_url(&self, url: &str) -> Result<(), TransportError> {
        self.check()?;
        let same = url::Url::parse(url)
            .ok()
            .is_some_and(|url| Some(url.origin()) == self.origin);
        if same {
            Ok(())
        } else {
            Err(TransportError::new(
                crate::transfer::FOREIGN,
                crate::transfer::FOREIGN_SENTENCE,
            ))
        }
    }

    /// A server-issued blob URL is fetched on the server's own origin or on
    /// the object store the server last announced for this database.
    fn check_blob_url(&self, url: &str) -> Result<(), TransportError> {
        self.check()?;
        let allowed = self.origin.as_ref().is_some_and(|server_origin| {
            url::Url::parse(url).ok().is_some_and(|parsed| {
                crate::transfer::blob_url_allowed(&parsed, server_origin, self.store.get().as_ref())
            })
        });
        if allowed {
            Ok(())
        } else {
            Err(TransportError::new(
                crate::transfer::FOREIGN,
                crate::transfer::FOREIGN_SENTENCE,
            ))
        }
    }

    /// Keep the server's refusal of `blob_id`'s upload, if `error` is one.
    fn refused(&mut self, blob_id: &str, error: Option<&TransportError>, put: bool) {
        if let Some(refusal) = error.and_then(|error| upload_refusal(error, put)) {
            self.refused_uploads.push((blob_id.to_owned(), refusal));
        }
    }
}

/// How far a remote operation got, read at the transport while its details
/// are still there (the remote client keeps only the code and message). The
/// rule is whether the server answered, never the error's type: once any
/// status line came back the request was answered, whatever happened to its
/// body.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Reach {
    /// It went out and no status line ever came back: the connection
    /// failed, was reset or timed out before one. The only reach that means
    /// the server could not be reached.
    Lost,
    /// The server answered with an operation answer keeper reads: its
    /// result, or its own refusal in the body.
    Read,
    /// The server answered `401` or `403`: it refused this credential.
    Refused,
    /// The server answered, but not with an operation answer: another HTTP
    /// status, a redirect, a body over the limit, or a body that broke off
    /// or stalled after the status line.
    Unusable,
}

/// The message syncular-client (pinned `=0.97.0`, `native_transport.rs`
/// `read_body`) gives a timeout while reading a response body: the status
/// line had come back, but its `transport.timeout` carries no `httpStatus`.
/// It is the only sign of that phase the error keeps;
/// `a_status_line_then_a_stalled_body_is_answered` pins it over a socket.
const BODY_TIMEOUT: &str = "response body read times out";

/// How far the request that failed with `error` got; `None` when the
/// transport refused it before anything was sent (a request over the limit,
/// a malformed request, a spent round deadline) or the failure is not one
/// the transport names — never read as an outage.
fn reach(error: &TransportError) -> Option<Reach> {
    match http_status(error.details.as_ref()) {
        Some(401 | 403) => return Some(Reach::Refused),
        Some(_) => return Some(Reach::Unusable),
        None => {}
    }
    let cause = error
        .details
        .as_ref()
        .and_then(|details| details.get("causeKind"))
        .and_then(Value::as_str);
    match (error.code.as_str(), cause) {
        ("transport.redirect" | "transport.response_too_large", _)
        | ("transport.failed", Some("body" | "protocol")) => Some(Reach::Unusable),
        ("transport.timeout", Some("timeout")) if error.message == BODY_TIMEOUT => {
            Some(Reach::Unusable)
        }
        ("transport.timeout", Some("timeout"))
        | ("transport.failed", Some("connect" | "tls" | "io")) => Some(Reach::Lost),
        _ => None,
    }
}

impl Transport for GatedTransport {
    fn sync(&mut self, request: &[u8]) -> Result<Vec<u8>, TransportError> {
        self.check()?;
        let response = self.inner.sync(request)?;
        // Re-verify consent generation BEFORE handing the pull response to
        // `SyncClient`, so an opt-out committed while the request was in flight
        // cannot apply pulled rows into SQLite.
        self.check()?;
        Ok(response)
    }
    fn remote_operation(&mut self, request: &[u8]) -> Result<Vec<u8>, TransportError> {
        self.check()?;
        let answer = self.inner.remote_operation(request);
        self.reached = match &answer {
            Ok(_) => Some(Reach::Read),
            Err(error) => reach(error),
        };
        answer
    }
    fn realtime_sync(&mut self, request: &[u8]) -> Result<Vec<u8>, TransportError> {
        self.check()?;
        let response = self.inner.realtime_sync(request)?;
        self.check()?;
        Ok(response)
    }
    fn download_segment(
        &mut self,
        request: &SegmentRequest,
        on_progress: &mut dyn FnMut(u64),
    ) -> Result<Vec<u8>, TransportError> {
        self.check()?;
        let bytes = self.inner.download_segment(request, on_progress)?;
        self.check()?;
        Ok(bytes)
    }
    fn supports_url_fetch(&self) -> bool {
        self.inner.supports_url_fetch()
    }
    fn fetch_url(
        &mut self,
        url: &str,
        byte_length: u64,
        on_progress: &mut dyn FnMut(u64),
    ) -> Result<Vec<u8>, TransportError> {
        self.check_segment_url(url)?;
        let bytes = self.inner.fetch_url(url, byte_length, on_progress)?;
        self.check()?;
        Ok(bytes)
    }
    fn segment_fetch_started_at(&self, url: &str) -> Option<i64> {
        self.inner.segment_fetch_started_at(url)
    }
    fn blob_upload(
        &mut self,
        blob_id: &str,
        bytes: &[u8],
        media_type: Option<&str>,
    ) -> Result<(), TransportError> {
        self.check_upload()?;
        let sent = self.inner.blob_upload(blob_id, bytes, media_type);
        self.refused(blob_id, sent.as_ref().err(), true);
        sent
    }
    fn blob_download(
        &mut self,
        blob_id: &str,
        byte_length: Option<u64>,
    ) -> Result<BlobDownload, TransportError> {
        self.check()?;
        let downloaded = self.inner.blob_download(blob_id, byte_length)?;
        self.check()?;
        Ok(downloaded)
    }
    fn fetch_blob_url(
        &mut self,
        url: &str,
        byte_length: Option<u64>,
    ) -> Result<Vec<u8>, TransportError> {
        self.check_blob_url(url)?;
        let bytes = self.inner.fetch_blob_url(url, byte_length)?;
        self.check()?;
        Ok(bytes)
    }
    fn blob_upload_grant(
        &mut self,
        blob_id: &str,
        byte_length: u64,
        media_type: Option<&str>,
    ) -> Result<BlobUploadGrant, TransportError> {
        self.check_upload()?;
        let granted = self
            .inner
            .blob_upload_grant(blob_id, byte_length, media_type);
        self.refused(blob_id, granted.as_ref().err(), false);
        granted
    }
    fn blob_put_url(
        &mut self,
        blob_id: &str,
        url: &str,
        bytes: &[u8],
        media_type: Option<&str>,
    ) -> Result<(), TransportError> {
        self.check_upload()?;
        self.check_blob_url(url)?;
        let put = self.inner.blob_put_url(blob_id, url, bytes, media_type);
        self.refused(blob_id, put.as_ref().err(), true);
        put
    }
    fn realtime_connect(&mut self, client_id: &str) -> Result<(), TransportError> {
        self.check()?;
        self.inner.realtime_connect(client_id)?;
        if let Err(err) = self.check() {
            let _ = self.inner.realtime_close();
            return Err(err);
        }
        Ok(())
    }
    fn round_deadline(&self) -> Option<Duration> {
        self.inner.round_deadline()
    }
    fn set_round_deadline(&mut self, deadline: Option<Instant>) {
        self.inner.set_round_deadline(deadline);
    }
    fn set_idle_bound(&mut self, bound: Option<Duration>) {
        self.inner.set_idle_bound(bound);
    }
    fn realtime_send(&mut self, text: &str) -> Result<(), TransportError> {
        self.check()?;
        self.inner.realtime_send(text)
    }
    fn realtime_close(&mut self) -> Result<(), TransportError> {
        // Closing sends at most a close frame on a socket already open.
        self.inner.realtime_close()
    }
}

/// What one round's outcome means for the link.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum RoundVerdict {
    /// The server answered.
    Answered,
    /// The server refused this device's credential.
    Refused,
    /// The server could not be reached, or failed; try again later.
    Unreachable(String),
}

fn http_status(details: Option<&Value>) -> Option<u64> {
    details
        .and_then(|details| details.get("httpStatus"))
        .and_then(Value::as_u64)
}

/// Read a round's outcome. A 401 or 403 — or the client's own
/// `sync.auth_required` — is the server refusing this credential; anything
/// else that failed is the network or the server being unwell.
pub(crate) fn verdict(outcome: &SyncOutcome) -> RoundVerdict {
    match outcome {
        SyncOutcome::Ok(_) | SyncOutcome::BudgetExhausted(_) => RoundVerdict::Answered,
        SyncOutcome::Failed {
            error_code,
            message,
            details,
            ..
        } => {
            let status = http_status(details.as_ref());
            if error_code == "sync.auth_required"
                || error_code == "sync.forbidden"
                || matches!(status, Some(401 | 403))
            {
                RoundVerdict::Refused
            } else {
                RoundVerdict::Unreachable(format!("{error_code}: {message}"))
            }
        }
        SyncOutcome::RealtimeUnavailable { state, .. } => {
            RoundVerdict::Unreachable(format!("realtime {state:?}"))
        }
    }
}

/// From here on the log says how long a copy was behind.
const LONG_BEHIND: Duration = Duration::from_secs(1);

/// Whether `text` says that the server has more, or may: not what somebody's presence is, nor that
/// the socket lives, nor that its scopes changed, nor a greeting that says nothing is missing.
fn is_of_rows(text: &str) -> bool {
    let Ok(Value::Object(map)) = serde_json::from_str::<Value>(text) else {
        return true;
    };
    let event = map.get("event").or_else(|| map.get("type"));
    let control = || syncular_client::ssp2::parse_control(text);
    match event.and_then(Value::as_str) {
        Some("presence" | "heartbeat") => false,
        Some("scopes") => !matches!(control(), Ok(ControlMessage::Scopes { .. })),
        Some("hello") => !matches!(
            control(),
            Ok(ControlMessage::Hello {
                requires_sync: false,
                ..
            })
        ),
        _ => true,
    }
}

/// Whether `error` ended the socket because the inbound buffer filled and dropped frames.
fn is_inbound_overflow(error: &TransportError) -> bool {
    error
        .details
        .as_ref()
        .and_then(|details| details.get("causeKind"))
        .and_then(Value::as_str)
        == Some("inbound_overflow")
}

/// Whether `frame` brings rows or says that there are some.
fn tells_of_rows(frame: &Inbound) -> bool {
    match frame {
        Inbound::Text(text) => is_of_rows(text),
        Inbound::Binary(_) => true,
        Inbound::Disconnected(error) => is_inbound_overflow(error),
    }
}

/// Whether a round brought all the server had for this replica's units: it ended with nothing more
/// to come. A client too old for the server's rows, or shut off meanwhile (`is_open`), ends its
/// round early, and another consent (`is_consent_new`) asks for other rows.
fn is_whole(outcome: &SyncOutcome, is_open: bool, is_consent_new: bool) -> bool {
    let is_done = matches!(outcome, SyncOutcome::Ok(report) if report.schema_floor.is_none());
    is_done && is_open && !is_consent_new
}

/// The server's refusal of a blob upload, read where the upload failed: at
/// the transport, whose error carries the HTTP status whether or not the
/// server's body named its code. A `413` on the upload grant or the `PUT`
/// is the server's `blob.too_large`, a `400` on the `PUT` (`put`) its
/// `blob.hash_mismatch`. Any other failure is not a refusal.
pub(crate) fn upload_refusal(error: &TransportError, put: bool) -> Option<Rejection> {
    match http_status(error.details.as_ref()) {
        Some(413) => Some(Rejection::new(
            "blob.too_large",
            "the server refused a file larger than it takes",
        )),
        Some(400) if put => Some(Rejection::new(
            "blob.hash_mismatch",
            "the server found the uploaded bytes differ from their address",
        )),
        _ => None,
    }
}

/// The wait before the next attempt after `failures` failures in a row.
pub(crate) fn backoff(failures: u32) -> Duration {
    let exponent = failures.saturating_sub(1).min(6);
    Duration::from_secs(1u64 << exponent).min(MAX_BACKOFF)
}

/// One capability's failure streak and when it may be tried again.
#[derive(Debug, Clone, Copy, Default)]
pub(crate) struct Backoff {
    failures: u32,
    until: Option<Instant>,
}

impl Backoff {
    fn fail(&mut self, now: Instant) {
        self.failures = self.failures.saturating_add(1);
        self.until = Some(now + backoff(self.failures));
    }
    fn reset(&mut self) {
        *self = Backoff::default();
    }
    fn ready(&self, now: Instant) -> bool {
        self.until.is_none_or(|until| now >= until)
    }
    fn wait(&self, now: Instant) -> Duration {
        self.until
            .map_or(Duration::ZERO, |until| until.saturating_duration_since(now))
    }
}

/// When a linked owner runs a round and opens its socket. HTTP rounds and the
/// socket keep separate streaks: a server whose HTTP answers while its
/// upgrades fail backs the socket off toward a minute and keeps the rounds on
/// the heartbeat.
#[derive(Debug, Clone, Default)]
pub(crate) struct Schedule {
    http: Backoff,
    socket: Backoff,
    last_round: Option<Instant>,
    refused: bool,
}

impl Schedule {
    fn heartbeat(connected: bool) -> Duration {
        if connected {
            CONNECTED_HEARTBEAT
        } else {
            HEARTBEAT
        }
    }

    fn heartbeat_due(&self, now: Instant, connected: bool) -> bool {
        self.last_round
            .is_none_or(|last| now.saturating_duration_since(last) >= Self::heartbeat(connected))
    }

    pub(crate) fn round_due(&self, now: Instant, wanted: bool, connected: bool) -> bool {
        !self.refused && self.http.ready(now) && (wanted || self.heartbeat_due(now, connected))
    }

    pub(crate) fn round_done(&mut self, verdict: &RoundVerdict, now: Instant) {
        self.last_round = Some(now);
        match verdict {
            RoundVerdict::Answered => self.http.reset(),
            RoundVerdict::Refused => self.refused = true,
            RoundVerdict::Unreachable(_) => self.http.fail(now),
        }
    }

    /// A socket is tried only while HTTP answers, so an unreachable server
    /// costs one backoff, not two.
    pub(crate) fn socket_due(&self, now: Instant) -> bool {
        !self.refused && self.http.failures == 0 && self.socket.ready(now)
    }

    pub(crate) fn socket_done(&mut self, opened: bool, now: Instant) {
        if opened {
            self.socket.reset();
        } else {
            self.socket.fail(now);
        }
    }

    /// How long the owner may sleep; `None` until a command arrives.
    pub(crate) fn next_wake(
        &self,
        now: Instant,
        wanted: bool,
        connected: bool,
    ) -> Option<Duration> {
        if self.refused {
            return None;
        }
        let heartbeat = Self::heartbeat(connected);
        let round = if !self.http.ready(now) {
            self.http.wait(now)
        } else if wanted {
            Duration::ZERO
        } else {
            self.last_round.map_or(Duration::ZERO, |last| {
                (last + heartbeat).saturating_duration_since(now)
            })
        };
        let socket = (!connected && self.http.failures == 0).then(|| self.socket.wait(now));
        Some(socket.map_or(round, |socket| socket.min(round)))
    }

    pub(crate) fn link(&self, connected: bool) -> LinkState {
        if self.refused {
            LinkState::Refused
        } else if self.http.failures > 0 {
            LinkState::Offline
        } else if self.last_round.is_some() && connected {
            LinkState::Connected
        } else {
            LinkState::Connecting
        }
    }
}

/// A presence publish the server refused (`presence.forbidden`,
/// `presence.too_large`) comes back as a frame to the publisher alone: its
/// key.
fn refused_presence(text: &str) -> Option<String> {
    if !text.contains("\"error\"") {
        return None;
    }
    let frame = serde_json::from_str::<Value>(text).ok()?;
    if frame["event"] != "presence" || frame["data"]["error"].as_str().is_none() {
        return None;
    }
    Some(frame["data"]["scopeKey"].as_str()?.to_owned())
}

/// Whether the peers already present on one key have reached this replica
/// over the current socket — keeper-hq's `hq-runtime` `PresenceGate`, asked
/// with leaves rather than a document of its own, since a person's device
/// is not one of the directory's instances.
///
/// The server hands a socket the peers already on a key once the key is
/// among the socket's registrations — at connect, or when the registration
/// refresh after a round adds it — in the same step that registers it,
/// before it judges anything that socket sends later. A connected socket
/// proves none of that. So the replica asks: it sends a leave on the key,
/// which a registered key takes silently (nothing of this device is there
/// to leave) and an unregistered one refuses, then a leave on a key it
/// never holds, which the server always refuses — after any refusal of the
/// first, on the same socket. When the second refusal comes alone, the key
/// was registered when the first was judged, so every peer already on it
/// arrived before that answer.
#[derive(Debug, Default)]
pub(crate) struct PresenceGate {
    key: Option<String>,
    /// The ask in flight: its never-held key, and whether the server
    /// refused `key` before answering it.
    probe: Option<(String, bool)>,
    /// The rounds on this socket when an ask found `key` unregistered: the
    /// next ask waits for another round, where registrations change.
    retry_after: Option<u32>,
    asked: u64,
    ready: bool,
}

impl PresenceGate {
    pub(crate) fn watching(key: Option<String>) -> PresenceGate {
        PresenceGate {
            key,
            ..PresenceGate::default()
        }
    }

    /// A new socket: nothing of it is known yet.
    pub(crate) fn reset(&mut self) {
        self.probe = None;
        self.retry_after = None;
        self.ready = false;
    }

    pub(crate) fn ready(&self) -> bool {
        self.ready
    }

    /// The watched key and the never-held key to ask on now, if an ask is
    /// due.
    pub(crate) fn due(&mut self, rounds: u32, client: &str) -> Option<(String, String)> {
        if self.ready || self.probe.is_some() {
            return None;
        }
        let key = self.key.clone()?;
        if self.retry_after.is_some_and(|at| rounds <= at) {
            return None;
        }
        self.asked += 1;
        let probe = format!("probe:{client}:{}", self.asked);
        self.probe = Some((probe.clone(), false));
        Some((key, probe))
    }

    /// The ask could not be sent: the next one is due at once.
    pub(crate) fn unasked(&mut self) {
        self.probe = None;
    }

    /// The server refused a publish on `scope` (`rounds` run on the socket).
    pub(crate) fn refused(&mut self, scope: &str, rounds: u32) {
        let watched = self.key.as_deref() == Some(scope);
        let Some((probe, key_refused)) = &mut self.probe else {
            return;
        };
        if watched {
            *key_refused = true;
            return;
        }
        if probe != scope {
            return;
        }
        if *key_refused {
            self.retry_after = Some(rounds);
        } else {
            self.ready = true;
        }
        self.probe = None;
    }
}

/// Whether `outcome` is a refusal nothing has set aside yet.
fn stands(outcome: &CommitOutcome) -> bool {
    outcome.resolution == CommitOutcomeResolution::Active
        && matches!(
            outcome.status,
            CommitOutcomeStatus::Conflict | CommitOutcomeStatus::Rejected
        )
}

/// What the replica's outcome journal holds for the commit `commit_id`;
/// `None` while it waits in the outbox or after the journal pruned it.
fn outcome_of(client: &SyncClient, commit_id: &str) -> Result<Option<CommitOutcome>, String> {
    Ok(client
        .commit_outcomes(syncular_client::CommitOutcomeQuery {
            limit: None,
            active_only: false,
        })?
        .into_iter()
        .find(|outcome| outcome.client_commit_id == commit_id))
}

/// The standing refusals of commits written here that wrote one row, newest
/// first: the replica's outcome journal keeps a refused commit's operations
/// until it is resolved.
const ROW_REFUSED: &str =
    "SELECT o.client_commit_id AS commit_id FROM _syncular_commit_outcomes o, \
     json_each(o.operations_json) op \
     WHERE o.resolution = 'active' AND o.status IN ('conflict', 'rejected') \
     AND json_extract(op.value, '$.table') = ?1 AND json_extract(op.value, '$.rowId') = ?2 \
     AND (?3 IS NULL OR EXISTS (SELECT 1 FROM json_each(json_extract(op.value, '$.values')) field WHERE field.key = ?3)) \
     GROUP BY o.seq ORDER BY o.seq DESC";

/// The commits in the outbox that write one row, oldest first.
const ROW_PENDING: &str = "SELECT o.commit_id AS commit_id FROM _syncular_outbox o, json_each(o.ops_json) op \
     WHERE json_extract(op.value, '$.table') = ?1 AND json_extract(op.value, '$.rowId') = ?2 \
     AND (?3 IS NULL OR EXISTS (SELECT 1 FROM json_each(json_extract(op.value, '$.values')) field WHERE field.key = ?3)) \
     GROUP BY o.seq ORDER BY o.seq";

/// The commits the server took that write one row, whose row has not come back:
/// syncular-client keeps each in `_syncular_acked_rows` until a pull covers it.
const ROW_UNHEARD: &str = "SELECT commit_id FROM _syncular_acked_rows \
     WHERE tbl = ?1 AND id = ?2 GROUP BY commit_id ORDER BY min(commit_seq)";

/// What is written over one row and has not come back with it, oldest first: in
/// the outbox first and then what the server took. In the order a commit goes,
/// for one that moves on between the two is met twice and never missed.
const ROW_WAITING_OUTBOX: &str =
    "SELECT o.commit_id AS commit_id, op.value AS operation FROM _syncular_outbox o, json_each(o.ops_json) op \
     WHERE json_extract(op.value, '$.table') = ?1 AND json_extract(op.value, '$.rowId') = ?2 \
     ORDER BY o.seq, op.key";
const ROW_WAITING_TAKEN: &str = "SELECT commit_id, op_json AS operation FROM _syncular_acked_rows \
     WHERE tbl = ?1 AND id = ?2 ORDER BY commit_seq, idx";

/// The standing refusals of commits written here that wrote a row of one
/// table, newest first, with every operation each wrote.
const TABLE_REFUSED: &str =
    "SELECT o.client_commit_id AS commit_id, o.operations_json AS operations \
     FROM _syncular_commit_outcomes o \
     WHERE o.resolution = 'active' AND o.status IN ('conflict', 'rejected') \
     AND EXISTS (SELECT 1 FROM json_each(o.operations_json) op \
     WHERE json_extract(op.value, '$.table') = ?1) \
     ORDER BY o.seq DESC";

/// The units the server serves this replica and whose first pull is done:
/// syncular-client keeps each unit's scope map, status, cursor (absent while
/// live) and the echo of its last pull (the effective scopes it fenced per
/// table, or a table's revocation) in `_syncular_units`.
const PULLED_UNITS: &str = "SELECT scopes, echo FROM _syncular_units \
     WHERE status = 'active' AND (cursor IS NULL OR (cursor >= 0 AND bootstrap_state IS NULL))";

/// The scopes of every registered unit still to be pulled: the live ones that
/// [`PULLED_UNITS`] passes over.
const AWAITED_UNITS: &str = "SELECT scopes FROM _syncular_units \
     WHERE status = 'active' AND NOT (cursor IS NULL OR (cursor >= 0 AND bootstrap_state IS NULL))";

/// The window values whose unit the server revoked: syncular-client keeps
/// the value in the window registry (`_syncular_windows`, keyed to its
/// unit) and never pulls the unit again.
const REVOKED_WINDOW_UNITS: &str = "SELECT w.unit AS unit, u.scopes AS scopes \
     FROM _syncular_windows w JOIN _syncular_units u ON u.id = w.sub_id \
     WHERE u.status = 'revoked' ORDER BY w.unit";

/// Persisted window state read directly through the non-blocking WAL reader
/// pool, mirroring `syncular_client::SyncClient::window_state` so foreground
/// calls never block behind an in-flight sync round on the owner thread.
const WINDOW_STATE_UNITS: &str = "SELECT windows.unit AS unit, units.status AS status, \
     units.cursor AS cursor, units.bootstrap_state AS bootstrap_state \
     FROM _syncular_windows AS windows \
     LEFT JOIN _syncular_units AS units ON units.id = windows.sub_id \
     WHERE windows.base = ?1 \
     ORDER BY windows.unit ASC";

/// Explicitly held active units; used to fast-path idempotent `subscribe()`
/// calls on cold start without blocking behind an in-flight sync round.
const ACTIVE_EXPLICIT_UNITS: &str =
    "SELECT scopes FROM _syncular_units WHERE status = 'active' AND explicit != 0";

/// Local read-only SQLite covering indexes created on replica open for the
/// hottest knowledge-graph and files read paths (`graph.river`, `graph.find`,
/// `graph.vocabulary`, `graph.cypher`, `recordings_in_drives`, `graph.notes`).
/// Every index leads with a high-selectivity or opt-in expression key (never
/// bare `graph`/`domain`, which has selectivity 1.0 in a per-domain replica and
/// can mislead SQLite's planner without ANALYZE), is guarded by table
/// existence, and never changes syncular's synced schema.
const LOCAL_READ_INDEXES: &[(&str, &str)] = &[
    (
        "kg_edges",
        "CREATE INDEX IF NOT EXISTS _keeper_kg_edges_from_cover \
         ON kg_edges (from_id, type, lifecycle, graph, to_id)",
    ),
    (
        "kg_edges",
        "CREATE INDEX IF NOT EXISTS _keeper_kg_edges_to_cover \
         ON kg_edges (to_id, type, lifecycle, graph, from_id)",
    ),
    (
        "kg_edges",
        "CREATE INDEX IF NOT EXISTS _keeper_kg_edges_special \
         ON kg_edges (type, graph, from_id, to_id) \
         WHERE lifecycle = 'active' AND type IN ('keeper:variant_of', 'keeper:configures')",
    ),
    (
        "kg_nodes",
        "CREATE INDEX IF NOT EXISTS _keeper_kg_nodes_active_id \
         ON kg_nodes (\
           id, graph, kind, title, \
           (CASE WHEN (instr(properties, 'keeper:priority') > 0 OR instr(properties, '\\u') > 0) \
              AND json_type(properties, '$.\"keeper:priority\"') IN ('integer', 'real') \
              AND json_extract(properties, '$.\"keeper:priority\"') BETWEEN 0 AND 99 \
              AND json_extract(properties, '$.\"keeper:priority\"') \
                = CAST(json_extract(properties, '$.\"keeper:priority\"') AS INTEGER) \
            THEN CAST(json_extract(properties, '$.\"keeper:priority\"') AS INTEGER) END), \
           (CASE WHEN length(updated_event_id) = 26 \
              AND substr(upper(updated_event_id), 1, 1) BETWEEN '0' AND '7' \
              AND upper(updated_event_id) NOT GLOB '*[^0-9A-HJKMNP-TV-Z]*' \
            THEN substr(upper(updated_event_id), 1, 10) END), \
           (CASE WHEN kind = 'Resource' \
              AND json_extract(properties, '$.\"$locator\".kind') = 'internal' \
              AND json_type(properties, '$.\"$locator\".locator') = 'text' \
              AND substr(json_extract(properties, '$.\"$locator\".locator'), 1, length(graph) + 7) = 'files:' || graph || '/' \
              AND length(json_extract(properties, '$.\"$locator\".locator')) = length(graph) + 33 \
              THEN substr(json_extract(properties, '$.\"$locator\".locator'), length(graph) + 8) \
            WHEN kind = 'Collection' \
              AND json_type(properties, '$.\"okf:directory\"') = 'text' \
              AND substr(json_extract(properties, '$.\"okf:directory\"'), 1, length(graph) + 7) = 'files:' || graph || '/' \
              AND length(json_extract(properties, '$.\"okf:directory\"')) = length(graph) + 33 \
              THEN substr(json_extract(properties, '$.\"okf:directory\"'), length(graph) + 8) \
            END)\
         ) WHERE lifecycle = 'active' AND merged_into_id IS NULL",
    ),
    (
        "kg_nodes",
        "CREATE INDEX IF NOT EXISTS _keeper_kg_nodes_active_order \
         ON kg_nodes (\
           (length(id) >= 0), graph, \
           ((CASE WHEN (instr(properties, 'keeper:priority') > 0 OR instr(properties, '\\u') > 0) \
              AND json_type(properties, '$.\"keeper:priority\"') IN ('integer', 'real') \
              AND json_extract(properties, '$.\"keeper:priority\"') BETWEEN 0 AND 99 \
              AND json_extract(properties, '$.\"keeper:priority\"') \
                = CAST(json_extract(properties, '$.\"keeper:priority\"') AS INTEGER) \
            THEN CAST(json_extract(properties, '$.\"keeper:priority\"') AS INTEGER) END) IS NULL), \
           (CASE WHEN (instr(properties, 'keeper:priority') > 0 OR instr(properties, '\\u') > 0) \
              AND json_type(properties, '$.\"keeper:priority\"') IN ('integer', 'real') \
              AND json_extract(properties, '$.\"keeper:priority\"') BETWEEN 0 AND 99 \
              AND json_extract(properties, '$.\"keeper:priority\"') \
                = CAST(json_extract(properties, '$.\"keeper:priority\"') AS INTEGER) \
            THEN CAST(json_extract(properties, '$.\"keeper:priority\"') AS INTEGER) END), \
           (CASE WHEN length(updated_event_id) = 26 \
              AND substr(upper(updated_event_id), 1, 1) BETWEEN '0' AND '7' \
              AND upper(updated_event_id) NOT GLOB '*[^0-9A-HJKMNP-TV-Z]*' \
            THEN substr(upper(updated_event_id), 1, 10) END) DESC, \
           title, id, kind, \
           (CASE WHEN kind = 'Resource' \
              AND json_extract(properties, '$.\"$locator\".kind') = 'internal' \
              AND json_type(properties, '$.\"$locator\".locator') = 'text' \
              AND substr(json_extract(properties, '$.\"$locator\".locator'), 1, length(graph) + 7) = 'files:' || graph || '/' \
              AND length(json_extract(properties, '$.\"$locator\".locator')) = length(graph) + 33 \
              THEN substr(json_extract(properties, '$.\"$locator\".locator'), length(graph) + 8) \
            WHEN kind = 'Collection' \
              AND json_type(properties, '$.\"okf:directory\"') = 'text' \
              AND substr(json_extract(properties, '$.\"okf:directory\"'), 1, length(graph) + 7) = 'files:' || graph || '/' \
              AND length(json_extract(properties, '$.\"okf:directory\"')) = length(graph) + 33 \
              THEN substr(json_extract(properties, '$.\"okf:directory\"'), length(graph) + 8) \
            END)\
         ) WHERE lifecycle = 'active' AND merged_into_id IS NULL",
    ),
    (
        "kg_node_tags",
        "CREATE INDEX IF NOT EXISTS _keeper_kg_node_tags_node_cover \
         ON kg_node_tags (node_id, graph, tag_id)",
    ),
    (
        "kg_node_tags",
        "CREATE INDEX IF NOT EXISTS _keeper_kg_node_tags_tag_cover \
         ON kg_node_tags (tag_id, graph, node_id, id)",
    ),
    (
        "kg_file_refs",
        "CREATE INDEX IF NOT EXISTS _keeper_kg_file_refs_node_cover \
         ON kg_file_refs (node_id, graph, node_kind, entry_id)",
    ),
    (
        "files_entries",
        "CREATE INDEX IF NOT EXISTS _keeper_files_entries_drive_rev \
         ON files_entries (drive_key, domain, lifecycle, revision)",
    ),
    (
        "files_entries",
        "CREATE INDEX IF NOT EXISTS _keeper_files_entries_parent_live \
         ON files_entries (parent_id, lifecycle, name_fold, id)",
    ),
];

/// Ensure [`LOCAL_READ_INDEXES`] exist on the replica SQLite file. Any table
/// absent from a minimal test schema is skipped; failures are logged at debug
/// level and never block replica startup.
fn ensure_local_read_indexes(path: &Path) {
    let Ok(conn) = rusqlite::Connection::open(path) else {
        return;
    };
    let _ = conn.busy_timeout(Duration::from_secs(5));
    // `_keeper_files_entries_drive_rev` strictly covers the old prefix index.
    let _ = conn.execute_batch("DROP INDEX IF EXISTS _keeper_files_entries_drive_domain");
    for (table, ddl) in LOCAL_READ_INDEXES {
        let exists = conn
            .query_row(
                "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = ?1 LIMIT 1",
                [table],
                |_| Ok(()),
            )
            .is_ok();
        if !exists {
            continue;
        }
        if let Err(error) = conn.execute_batch(ddl) {
            tracing::debug!(%error, table, "replica: local read index was not created");
        }
    }
}

/// Canonical `_syncular_windows.base` key matching `syncular-client`'s
/// `window_base_key` (`<variable>\0<canonical_unit_json>`).
fn window_base_key_str(base: &WindowBase) -> String {
    let mut pairs: Vec<(&str, &str)> = base
        .fixed_scopes
        .iter()
        .map(|(k, v)| (k.as_str(), v.as_str()))
        .collect();
    pairs.sort_by(|a, b| a.0.encode_utf16().cmp(b.0.encode_utf16()));
    let mut json = String::from("{");
    for (idx, (k, v)) in pairs.into_iter().enumerate() {
        if idx > 0 {
            json.push(',');
        }
        if let Ok(key) = serde_json::to_string(k) {
            json.push_str(&key);
        }
        json.push(':');
        if let Ok(val) = serde_json::to_string(v) {
            json.push_str(&val);
        }
    }
    json.push('}');
    format!("{}\0{json}", base.variable)
}

/// The scope variables the contract declares on `table`.
fn declared_variables(table: &str) -> Result<Vec<String>, ReplicaError> {
    let tables = schema()?.get("tables").and_then(Value::as_array);
    let declared = tables
        .into_iter()
        .flatten()
        .find(|candidate| candidate.get("name").and_then(Value::as_str) == Some(table))
        .ok_or_else(|| ReplicaError::Client(format!("the contract has no table {table}")))?;
    Ok(declared
        .get("scopes")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|scope| {
            scope
                .get("variable")
                .and_then(Value::as_str)
                .map(str::to_owned)
        })
        .collect())
}

/// One column of a replica row holding JSON text, parsed; SQL `NULL` reads
/// as JSON `null`.
fn json_column<T: serde::de::DeserializeOwned>(
    row: &Map<String, Value>,
    column: &str,
) -> Result<T, ReplicaError> {
    let parsed = match row.get(column) {
        Some(Value::String(text)) => serde_json::from_str(text),
        _ => serde_json::from_value(Value::Null),
    };
    parsed.map_err(|error| ReplicaError::Client(format!("the replica's {column}: {error}")))
}

/// The bodies the client caches, with whether the outbox pins each: staged
/// for upload, or referenced by a commit the server has not taken.
const CACHED_BODIES: &str = "SELECT b.blob_id, b.byte_length, b.created_at_ms, \
     (EXISTS (SELECT 1 FROM _syncular_blob_uploads u WHERE u.blob_id = b.blob_id) \
     OR EXISTS (SELECT 1 FROM _syncular_blob_commit_refs r WHERE r.blob_id = b.blob_id)) \
     FROM _syncular_blobs b";

/// One body dropped, unless the outbox pinned it since it was weighed.
const DROP_BODY: &str = "DELETE FROM _syncular_blobs WHERE blob_id = ?1 \
     AND NOT EXISTS (SELECT 1 FROM _syncular_blob_uploads u WHERE u.blob_id = ?1) \
     AND NOT EXISTS (SELECT 1 FROM _syncular_blob_commit_refs r WHERE r.blob_id = ?1)";

/// The replica file's blob bodies, as the owner keeps them under the cap,
/// and when each was last used.
struct BlobCache {
    bodies: rusqlite::Connection,
    log: AccessLog,
}

impl BlobCache {
    fn open(replica: &Path) -> Result<BlobCache, ReplicaError> {
        let failed = |error: rusqlite::Error| {
            ReplicaError::Client(format!("the replica's blob cache: {error}"))
        };
        let bodies = rusqlite::Connection::open(replica).map_err(failed)?;
        bodies
            .busy_timeout(Duration::from_secs(5))
            .map_err(failed)?;
        let log = AccessLog::open(&AccessLog::beside(replica)).map_err(failed)?;
        Ok(BlobCache { bodies, log })
    }

    /// `blob_id` was opened or written now.
    fn touch(&self, database: &str, blob_id: &str) {
        if let Err(error) = self.log.touch(blob_id, now_ms()) {
            tracing::debug!(%database, %error, "a blob's last use was not recorded");
        }
    }

    /// Drop what [`evictions`] names once the bodies pass `max`; the ids
    /// dropped.
    fn enforce(&self, max: u64) -> Result<Vec<String>, rusqlite::Error> {
        let total: i64 = self.bodies.query_row(
            "SELECT COALESCE(SUM(byte_length), 0) FROM _syncular_blobs",
            [],
            |row| row.get(0),
        )?;
        if u64::try_from(total).unwrap_or(0) <= max {
            return Ok(Vec::new());
        }
        let used = self.log.used()?;
        let mut statement = self.bodies.prepare(CACHED_BODIES)?;
        let cached = statement
            .query_map([], |row| {
                let blob_id: String = row.get(0)?;
                let bytes: i64 = row.get(1)?;
                let cached_at: i64 = row.get(2)?;
                let pinned: bool = row.get(3)?;
                Ok(CachedBlob {
                    used_at_ms: used.get(&blob_id).copied().unwrap_or(cached_at),
                    blob_id,
                    bytes: u64::try_from(bytes).unwrap_or(0),
                    pinned,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        let doomed = evictions(&cached, max);
        if doomed.is_empty() {
            return Ok(doomed);
        }
        let mut dropped = Vec::with_capacity(doomed.len());
        for blob_id in doomed {
            if self.bodies.execute(DROP_BODY, [&blob_id])? > 0 {
                dropped.push(blob_id);
            }
        }
        self.log.forget(&dropped)?;
        Ok(dropped)
    }

    /// Whether `blob_id`'s body is cached, and whether it is staged for
    /// upload, before a commit stages it.
    fn held(&self, blob_id: &str) -> Result<StagedBlob, rusqlite::Error> {
        self.bodies.query_row(
            "SELECT EXISTS (SELECT 1 FROM _syncular_blobs WHERE blob_id = ?1), \
             EXISTS (SELECT 1 FROM _syncular_blob_uploads WHERE blob_id = ?1)",
            [blob_id],
            |row| {
                Ok(StagedBlob {
                    blob_id: blob_id.to_owned(),
                    body: row.get(0)?,
                    queued: row.get(1)?,
                })
            },
        )
    }

    /// The rows of the durable blob-upload queue the client reads before
    /// every round: blobs staged for upload and blobs a commit references
    /// until the server has them.
    fn queued_uploads(&self) -> Result<u64, rusqlite::Error> {
        self.bodies.query_row(
            "SELECT (SELECT COUNT(*) FROM _syncular_blob_uploads) \
             + (SELECT COUNT(*) FROM _syncular_blob_commit_refs)",
            [],
            |row| row.get(0),
        )
    }

    /// A commit failed, or never finished, after `staged` were staged for
    /// it: each goes back to how it was — unqueued if it was not queued, its
    /// body dropped if it was not cached — unless a commit in the outbox pins
    /// it, which is then the commit's own (it finished) or another's.
    fn unstage(&self, staged: &[StagedBlob]) -> Result<(), rusqlite::Error> {
        let mut dropped = Vec::new();
        for before in staged {
            let blob_id = &before.blob_id;
            if !before.queued {
                self.bodies.execute(
                    "DELETE FROM _syncular_blob_uploads WHERE blob_id = ?1 \
                     AND NOT EXISTS (SELECT 1 FROM _syncular_blob_commit_refs r WHERE r.blob_id = ?1)",
                    [blob_id],
                )?;
            }
            if !before.body && self.bodies.execute(DROP_BODY, [blob_id])? > 0 {
                dropped.push(blob_id.clone());
            }
        }
        self.log.forget(&dropped)
    }

    /// A commit this replica began and never finished — the process died
    /// between staging its first blob and putting its message in the outbox
    /// — is undone: what it staged goes back as it was ([`Self::unstage`]),
    /// so nothing is left queued for upload that no message names. Run when
    /// the replica opens, before any round, and before every commit.
    fn recover(&self) -> Result<(), rusqlite::Error> {
        let unfinished = self.log.unfinished_commit()?;
        if unfinished.is_empty() {
            return Ok(());
        }
        self.unstage(&unfinished)?;
        self.log.finish_commit()
    }

    /// The commits waiting in the outbox, with their operations.
    fn outbox(&self) -> Result<Vec<(String, Vec<Value>)>, rusqlite::Error> {
        self.commits("SELECT commit_id, ops_json FROM _syncular_outbox", [])
    }

    /// The last entry of the client's outcome journal: what a round
    /// journals comes after it.
    fn journal_mark(&self) -> Result<i64, rusqlite::Error> {
        self.bodies.query_row(
            "SELECT COALESCE(MAX(seq), 0) FROM _syncular_commit_outcomes",
            [],
            |row| row.get(0),
        )
    }

    /// The commits the client journaled rejected after `mark`, with their
    /// operations. An upload the server refuses with `retryable: false` in
    /// its body is final to syncular-client (pinned `=0.97.0`,
    /// `client.rs` `apply_sync_round`): inside the round it takes every
    /// commit pinning the blob out of the outbox and journals it rejected
    /// with its operations (`drop_outbox_commits`), so by the time the round
    /// returns those commits are here and no longer in [`Self::outbox`].
    fn rejected_since(&self, mark: i64) -> Result<Vec<(String, Vec<Value>)>, rusqlite::Error> {
        self.commits(
            "SELECT client_commit_id, operations_json FROM _syncular_commit_outcomes \
             WHERE seq > ?1 AND status = 'rejected' AND resolution = 'active' \
             AND operations_json IS NOT NULL",
            [mark],
        )
    }

    /// Commit ids with their operations, read by `sql` as (id, JSON array).
    fn commits(
        &self,
        sql: &str,
        params: impl rusqlite::Params,
    ) -> Result<Vec<(String, Vec<Value>)>, rusqlite::Error> {
        let mut statement = self.bodies.prepare(sql)?;
        let rows = statement.query_map(params, |row| {
            let commit: String = row.get(0)?;
            let ops: String = row.get(1)?;
            Ok((commit, ops))
        })?;
        rows.map(|row| {
            row.map(|(commit, ops)| {
                let ops = match serde_json::from_str::<Value>(&ops) {
                    Ok(Value::Array(ops)) => ops,
                    _ => Vec::new(),
                };
                (commit, ops)
            })
        })
        .collect()
    }

    /// Take `blob_id` out of the upload queue and out of every commit's
    /// pins: the server refused it, and every commit that pins it is one of
    /// its dependents.
    fn release(&self, blob_id: &str) -> Result<(), rusqlite::Error> {
        self.bodies.execute(
            "DELETE FROM _syncular_blob_uploads WHERE blob_id = ?1",
            [blob_id],
        )?;
        self.bodies.execute(
            "DELETE FROM _syncular_blob_commit_refs WHERE blob_id = ?1",
            [blob_id],
        )?;
        Ok(())
    }

    /// The upload refusals still standing — their commit waits in the
    /// outbox or stands refused in the outcome journal — after the others
    /// are dropped.
    fn standing_refusals(&self) -> Result<Vec<UploadRefusal>, rusqlite::Error> {
        let mut standing = Vec::new();
        let mut moot = Vec::new();
        for refusal in self.log.refusals()? {
            let live: bool = self.bodies.query_row(
                "SELECT EXISTS (SELECT 1 FROM _syncular_outbox WHERE commit_id = ?1) \
                 OR EXISTS (SELECT 1 FROM _syncular_commit_outcomes WHERE client_commit_id = ?1 \
                 AND resolution = 'active' AND status IN ('conflict', 'rejected'))",
                [&refusal.commit_id],
                |row| row.get(0),
            )?;
            if live {
                standing.push(refusal);
            } else {
                moot.push(refusal.commit_id);
            }
        }
        self.log.drop_refusals(&moot)?;
        Ok(standing)
    }
}

/// The stage-and-commit step cut off where a test says, as a process that
/// dies there would be: after `uploads` blobs are staged, before anything
/// else runs.
#[cfg(test)]
fn interrupt_after(uploads: usize) {
    if tests::INTERRUPT_AFTER.with(|at| at.get() == Some(uploads)) {
        tests::INTERRUPT_AFTER.with(|at| at.set(None));
        panic!("the process died after staging {uploads} blob(s)");
    }
}

#[cfg(not(test))]
#[inline(always)]
fn interrupt_after(_uploads: usize) {}

/// `bytes`' content address, `sha256:<hex>`, as syncular names a staged
/// body ([`BlobBody::id`]).
fn content_address(bytes: &[u8]) -> String {
    use sha2::Digest;
    format!("sha256:{}", hex::encode(sha2::Sha256::digest(bytes)))
}

/// The refusal of a body `id` names but its bytes are not at.
fn misaddressed(id: &str) -> ReplicaError {
    ReplicaError::Client(format!(
        "the replica staged {id} under another content address"
    ))
}

/// Whether `values` (one operation's columns) reference `blob_id`: a column
/// holding a blob reference whose `blobId` it is.
fn references(values: &Value, blob_id: &str) -> bool {
    values.as_object().is_some_and(|columns| {
        columns.values().any(|value| {
            value
                .as_str()
                .and_then(|raw| serde_json::from_str::<Value>(raw).ok())
                .is_some_and(|reference| {
                    reference.get("blobId").and_then(Value::as_str) == Some(blob_id)
                })
        })
    })
}

/// The refusal of `blob_id`'s upload, tied to the commit `commit_id` whose
/// operations are `ops`; `None` when the commit does not reference it.
fn refusal_of(
    commit_id: &str,
    ops: &[Value],
    blob_id: &str,
    rejection: &Rejection,
) -> Option<UploadRefusal> {
    let row_id = |op: &Value| op.get("rowId").and_then(Value::as_str).map(str::to_owned);
    let refused_rows: Vec<String> = ops
        .iter()
        .filter(|op| {
            op.get("values")
                .is_some_and(|values| references(values, blob_id))
        })
        .filter_map(row_id)
        .collect();
    if refused_rows.is_empty() {
        return None;
    }
    Some(UploadRefusal {
        commit_id: commit_id.to_owned(),
        blob_id: blob_id.to_owned(),
        rejection: rejection.clone(),
        refused_rows,
        commit_rows: ops.iter().filter_map(row_id).collect(),
    })
}

type Reply<T> = SyncSender<Result<T, ReplicaError>>;

/// How often whoever waits for a round is asked whether it still does.
const CATCH_UP_LOOK: Duration = Duration::from_millis(20);

enum Command {
    /// Commit, then set the refusals of the earlier commits aside by it.
    Mutate(Vec<Mutation>, Vec<String>, Reply<String>),
    Subscribe(Unit, Reply<()>),
    Unsubscribe(Unit, Reply<()>),
    SetWindow(WindowBase, Vec<String>, Reply<()>),
    SetPresence {
        scope_key: String,
        doc: Option<Value>,
        reply: Reply<()>,
    },
    Presence(String, Reply<Vec<Peer>>),
    Commit(Vec<BlobBody>, Vec<Mutation>, Reply<String>),
    /// [`Command::Commit`], then set the refusals of the earlier commits
    /// aside by it.
    CommitSuperseding(Vec<BlobBody>, Vec<Mutation>, Vec<String>, Reply<String>),
    Fetch(String, Reply<Vec<u8>>),
    CachedBlob(String, Reply<Vec<u8>>),
    CacheBytes(Reply<u64>),
    SyncNow,
    /// Run a round, and tell whether the server answered it whole.
    CatchUp(Reply<bool>),
    /// A socket frame arrived.
    Wake,
    Stop,
    /// Test seam: commit, answer, then end as a fault would.
    #[cfg(feature = "owner-fault")]
    WriteThenFault(Vec<Mutation>, Reply<String>),
}

fn mutation(op: RowOp) -> Mutation {
    match op {
        RowOp::Upsert {
            table,
            values,
            base_version,
        } => Mutation::Upsert {
            table,
            values,
            base_version,
        },
        RowOp::Patch {
            table,
            values,
            base_version,
        } => Mutation::Patch {
            table,
            values,
            base_version,
        },
        RowOp::Delete {
            table,
            row_id,
            base_version,
        } => Mutation::Delete {
            table,
            row_id,
            base_version,
        },
    }
}

fn window_base(base: &WindowBase) -> syncular_client::WindowBase {
    syncular_client::WindowBase {
        variable: base.variable.clone(),
        fixed_scopes: base.fixed_scopes.clone(),
    }
}

struct Owner {
    database: String,
    client: SyncClient,
    transport: GatedTransport,
    linked: bool,
    schedule: Schedule,
    /// A local write or an asked-for round waits to be pushed.
    dirty: bool,
    /// A live change was not taken in, and no round has brought all there is
    /// since: until one has, none is taken in, for it would carry the replica's
    /// place past the missing one.
    missed: bool,
    /// Who waits for the next round to begin and end.
    round_waiters: Vec<Reply<bool>>,
    directory: u64,
    rows: u64,
    claims: u64,
    presence: u64,
    /// Whether the peers already on the watched key have arrived over this
    /// socket.
    gate: PresenceGate,
    /// Rounds run over the current socket.
    rounds_on_socket: u32,
    state: watch::Sender<ReplicaState>,
    /// Whether more is known to come than is here.
    arrears: Arc<Behind>,
    /// How many of the frames that tell of rows the owner has taken.
    taken: u64,
    /// A unit with marks ([`keeper_ports::MARKED_BY`]) has rows still to come.
    is_filling: bool,
    /// The last round was whole, and the marker for a restart was set only since
    /// frames came while it ran ([`Self::forget_what_waited`]).
    only_waits: bool,
    /// When the server is asked again for what an answered round left behind.
    left_over: Backoff,
    /// The last answered round ended before the server had said all it has.
    is_cut_short: bool,
    /// Lock-free atomic source-change generation shared with readers
    /// (`even` = idle, `odd` = SQLite write/apply commit in progress).
    source_write_gen: Arc<AtomicU64>,
    /// Last even `source_write_gen` fully reflected in `kg_gen`/`files_gen`.
    absorbed_write_gen: Arc<AtomicU64>,
    /// Monotonic generation bumped when any `kg_*` table or broad state changes.
    kg_gen: Arc<AtomicU64>,
    /// Monotonic generation bumped when any `files_*` table or broad state changes.
    files_gen: Arc<AtomicU64>,
    /// The most bytes of blob bodies kept beyond what the outbox pins.
    cache_max: u64,
    cache: BlobCache,
    /// The server's standing refusals of uploads, as kept beside the
    /// replica, shared with the replica's readers.
    upload_refusals: Arc<Mutex<Vec<UploadRefusal>>>,
    /// Whether the last round left something to pull, or one is due for what came since; shared
    /// with the replica's readers.
    behind: Arc<AtomicBool>,
    /// Waiting commits set aside in advance, by their replacements, as kept
    /// beside the replica, shared with the replica's readers: a refusal of
    /// one does not stand even before [`Owner::settle_superseded`] resolves
    /// it in the outcome journal.
    superseded_waiting: Arc<Mutex<HashMap<String, String>>>,
    /// A commit failed and putting back what it staged failed too: its
    /// record waits beside the replica, and with it blobs queued for upload
    /// that no message names. While it is `Some`, no round runs; each wake
    /// tries again, on this backoff ([`Owner::settled`], R1071K-10).
    settle: Option<Backoff>,
    /// The units the server withdrew, by id: when each is asked about again, and how long it waited for that
    /// ([`Owner::ask_again`]).
    withdrawn: HashMap<String, (Instant, Duration)>,
    /// Opened to pull only ([`SyncularReplica::open_pull_only`]): every
    /// local write is refused, and no round runs with a commit waiting.
    pull_only: bool,
    /// Whether `close()` has been called; once true, neither `let_go` nor
    /// `publish` may treat the replica as open or connecting again.
    closing: Arc<AtomicBool>,
    /// Optional live consent/exclusion policy checked on open, before every
    /// sync round/socket open, and on subscribe/set_window commands.
    exclusion_policy: Option<Arc<dyn UnitExclusionPolicy>>,
    #[cfg(test)]
    inbound_binary_admitted: usize,
    #[cfg(test)]
    inbound_binary_dropped: usize,
}

impl Owner {
    #[cfg(test)]
    fn open(
        spec: &ReplicaSpec,
        gate: Arc<AtomicBool>,
        wake: Sender<Command>,
    ) -> Result<Owner, ReplicaError> {
        Self::open_with_policy(spec, gate, wake, None)
    }

    fn open_with_policy(
        spec: &ReplicaSpec,
        gate: Arc<AtomicBool>,
        wake: Sender<Command>,
        exclusion_policy: Option<Arc<dyn UnitExclusionPolicy>>,
    ) -> Result<Owner, ReplicaError> {
        let path = spec
            .path
            .to_str()
            .ok_or_else(|| ReplicaError::Client("the replica's path is not UTF-8".to_owned()))?;
        let limits = ClientLimits {
            blob_cache_max_bytes: Some(i64::try_from(BLOB_CACHE_MAX_BYTES).unwrap_or(i64::MAX)),
            ..ClientLimits::default()
        };
        let mut client =
            SyncClient::open_path_with_identity(spec.client_id.clone(), schema()?, limits, path)
                .map_err(ReplicaError::Client)?;
        let source_write_gen = Arc::new(AtomicU64::new(0));
        client.set_write_generation(Arc::clone(&source_write_gen));
        let cache = BlobCache::open(&spec.path)?;
        ensure_local_read_indexes(&spec.path);
        cache.recover().map_err(|error| {
            ReplicaError::Client(format!("the replica's unfinished commit: {error}"))
        })?;
        let refusals = cache.standing_refusals().map_err(|error| {
            ReplicaError::Client(format!("the replica's upload refusals: {error}"))
        })?;
        let superseded_waiting = cache.log.superseded_waiting().map_err(|error| {
            ReplicaError::Client(format!("the replica's superseded commits: {error}"))
        })?;
        let (config, origin, store) = match &spec.link {
            Some(link) => {
                let (config, origin) = link_config(link)?;
                (config, Some(origin), link.store.clone())
            }
            // No `baseUrl`: the transport that refuses every network call.
            None => (json!({}), None, keeper_ports::StoreSlot::default()),
        };
        let linked = spec.link.is_some();
        // Until the first round has ended, one way or the other, nobody knows.
        let arrears = Arc::new(Behind::new(Owes {
            more: client.has_arrears(),
            asking: linked,
        }));
        let begins = Arc::clone(&arrears);
        client.set_before_rows(Arc::new(move || begins.begins()));
        let notify: Arc<dyn Fn() + Send + Sync> = Arc::new(move || {
            let _ = wake.send(Command::Wake);
        });
        let mut inner = HostTransport::from_config_with_notify(&config, Some(notify))
            .map_err(ReplicaError::Client)?;
        let came = Arc::clone(&arrears);
        inner.set_on_frame(Arc::new(move |frame| {
            if tells_of_rows(frame) {
                came.came();
            }
        }));
        if !linked {
            gate.store(false, Ordering::SeqCst);
        }
        let mut transport = GatedTransport {
            inner,
            open: gate,
            consent_guard: None,
            origin,
            store,
            reached: None,
            refused_uploads: Vec::new(),
            pull_only: false,
        };
        if !linked {
            client.set_transport_enabled(&mut transport, false);
        }
        // Evaluate consent policy and reconcile persisted registrations (both
        // explicit AND window-held, completed AND pending) BEFORE `open`
        // returns and BEFORE any network pull runs.
        let mut admitted_guard: Option<ConsentGuard> = None;
        let excluded_at_open = if let Some(policy) = &exclusion_policy {
            let mut settled = None;
            for _ in 0..4 {
                let gen_before = policy.generation();
                let excluded = policy.excluded_scope_keys();
                let _ = client
                    .release_units_matching_scope_keys(&excluded)
                    .map_err(ReplicaError::Client)?;
                if policy.generation() == gen_before {
                    let has_sensitive_units =
                        Self::client_has_sensitive_units(&client, policy.as_ref());
                    admitted_guard = Some(ConsentGuard {
                        policy: Arc::clone(policy),
                        admitted_gen: gen_before,
                        admitted_excluded: excluded.clone(),
                        has_sensitive_units,
                    });
                    settled = Some(excluded);
                    break;
                }
            }
            settled.ok_or_else(|| {
                ReplicaError::Client(
                    "consent decision kept changing while opening replica".to_owned(),
                )
            })?
        } else {
            Vec::new()
        };
        transport.consent_guard = admitted_guard;
        let units_to_subscribe: Vec<_> = spec
            .units
            .iter()
            .filter(|unit| {
                !unit
                    .scopes
                    .keys()
                    .any(|key| excluded_at_open.iter().any(|excluded| excluded == key))
            })
            .map(|unit| unit.scopes.clone())
            .collect();
        client
            .subscribe_many(units_to_subscribe)
            .map_err(ReplicaError::Client)?;
        if let Some(guard) = transport.consent_guard.as_mut() {
            guard.has_sensitive_units =
                Self::client_has_sensitive_units(&client, guard.policy.as_ref());
        }
        let outbox = client.status_snapshot().outbox;
        let link = if linked {
            LinkState::Connecting
        } else {
            LinkState::Local
        };
        let (state, _) = watch::channel(ReplicaState {
            link,
            outbox,
            directory: 0,
            rows: 0,
            claims: 0,
            presence: 0,
            presence_known: false,
        });
        let mut owner = Owner {
            database: spec.database.clone(),
            client,
            transport,
            linked,
            schedule: Schedule::default(),
            dirty: true,
            missed: false,
            round_waiters: Vec::new(),
            directory: 0,
            rows: 0,
            claims: 0,
            presence: 0,
            gate: PresenceGate::watching(spec.watch_presence.clone()),
            rounds_on_socket: 0,
            state,
            arrears,
            taken: 0,
            is_filling: false,
            only_waits: false,
            left_over: Backoff::default(),
            is_cut_short: false,
            source_write_gen,
            absorbed_write_gen: Arc::new(AtomicU64::new(0)),
            kg_gen: Arc::new(AtomicU64::new(0)),
            files_gen: Arc::new(AtomicU64::new(0)),
            cache_max: BLOB_CACHE_MAX_BYTES,
            cache,
            upload_refusals: Arc::new(Mutex::new(refusals)),
            superseded_waiting: Arc::new(Mutex::new(superseded_waiting)),
            behind: Arc::new(AtomicBool::new(true)),
            settle: None,
            withdrawn: HashMap::new(),
            pull_only: false,
            closing: Arc::new(AtomicBool::new(false)),
            exclusion_policy,
            #[cfg(test)]
            inbound_binary_admitted: 0,
            #[cfg(test)]
            inbound_binary_dropped: 0,
        };
        // Re-verify consent generation and live exclusions after `subscribe_many`
        // so any opt-out racing initial unit subscription is reconciled before returning.
        if let Some(guard) = &owner.transport.consent_guard {
            if guard.policy.generation() != guard.admitted_gen
                || (guard.has_sensitive_units
                    && guard.policy.excluded_scope_keys() != guard.admitted_excluded)
            {
                owner.reconcile_excluded_units()?;
            }
        }
        // An outcome may have arrived before the last process ended.
        owner.settle_superseded();
        owner.see_what_fills();
        // Drain any change batches emitted during startup reconciliation so the
        // first `Owner::run` iteration does not bump `kg_gen`/`files_gen` while
        // `source_write_gen` is unchanged.
        let _ = owner.client.drain_change_batches();
        let initial_gen = owner.source_write_gen.load(Ordering::Acquire);
        if initial_gen.is_multiple_of(2) {
            owner
                .absorbed_write_gen
                .store(initial_gen, Ordering::Release);
        }
        Ok(owner)
    }

    fn client_has_sensitive_units(client: &SyncClient, policy: &dyn UnitExclusionPolicy) -> bool {
        let managed = policy.managed_scope_keys();
        if managed.is_empty() {
            return false;
        }
        client.units().map_or(true, |units| {
            units
                .iter()
                .any(|unit| managed.iter().any(|key| unit.scopes.contains_key(*key)))
        })
    }

    /// Reconcile persisted registrations (explicit and window-held) against
    /// `self.exclusion_policy` and bind `self.transport.consent_guard` to the
    /// verified generation and exclusion set BEFORE any network pull or
    /// WebSocket open runs. Returns `Err` (aborting network activity
    /// fail-closed) if reconciliation fails or consent keeps mutating.
    fn reconcile_excluded_units(&mut self) -> Result<(), ReplicaError> {
        let Some(policy) = self.exclusion_policy.as_ref().map(Arc::clone) else {
            return Ok(());
        };
        if !policy.may_work_now() {
            return Err(ReplicaError::Client(
                "this device's protected store is locked".to_owned(),
            ));
        }
        for _ in 0..4 {
            let gen_before = policy.generation();
            let excluded = policy.excluded_scope_keys();
            // A lock that came meanwhile answers for every unit, and releases none.
            if !policy.may_work_now() {
                return Err(ReplicaError::Client(
                    "this device's protected store is locked".to_owned(),
                ));
            }
            let removed = self
                .client
                .release_units_matching_scope_keys(&excluded)
                .map_err(ReplicaError::Client)?;
            if removed {
                self.prune_withdrawn();
            }
            if !policy.may_work_now() {
                return Err(ReplicaError::Client(
                    "this device's protected store is locked".to_owned(),
                ));
            }
            if policy.generation() == gen_before {
                let has_sensitive_units =
                    Self::client_has_sensitive_units(&self.client, policy.as_ref());
                self.transport.consent_guard = Some(ConsentGuard {
                    policy,
                    admitted_gen: gen_before,
                    admitted_excluded: excluded,
                    has_sensitive_units,
                });
                return Ok(());
            }
        }
        Err(ReplicaError::Client(
            "consent decision kept changing before sync round".to_owned(),
        ))
    }

    /// Make this owner pull only, refused when its outbox — what its next
    /// round would send — holds a commit, or its durable blob-upload queue
    /// (which the client re-reads every round) holds a blob. Its transport
    /// then refuses every upload, so a blob another writer queues later
    /// never leaves through it either.
    fn admit_pull_only(&mut self) -> Result<(), ReplicaError> {
        let unsent = self.client.status_snapshot().outbox;
        if unsent > 0 {
            return Err(pull_only_refusal(&format!(
                "the replica holds {unsent} unsent commits, and a pull-only replica sends nothing"
            )));
        }
        let queued = self.cache.queued_uploads().map_err(|error| {
            ReplicaError::Client(format!("the replica's blob-upload queue: {error}"))
        })?;
        if queued > 0 {
            return Err(pull_only_refusal(&format!(
                "the replica holds {queued} blobs queued for upload, and a pull-only replica sends nothing"
            )));
        }
        self.pull_only = true;
        self.transport.pull_only = true;
        Ok(())
    }

    /// Whether this owner may touch the network now.
    fn online(&self) -> bool {
        self.linked && !self.schedule.refused && self.transport.open.load(Ordering::SeqCst)
    }

    fn connected(&self) -> bool {
        self.client.realtime_state() == RealtimeState::Connected
    }

    fn run(mut self, commands: Receiver<Command>) {
        loop {
            let wake = if let Some(settle) = &self.settle {
                // Nothing goes out until the unsettled commit is put back;
                // that is retried on its own backoff, online or not.
                Some(settle.wait(Instant::now()))
            } else if self.online() {
                self.next_wake(Instant::now())
            } else {
                None
            };
            let command = match wake {
                Some(wait) => match commands.recv_timeout(wait) {
                    Ok(command) => Some(command),
                    Err(RecvTimeoutError::Timeout) => None,
                    Err(RecvTimeoutError::Disconnected) => break,
                },
                None => match commands.recv() {
                    Ok(command) => Some(command),
                    Err(_) => break,
                },
            };
            if let Some(command) = command {
                if !self.handle(command) {
                    break;
                }
                // Everything already queued before the network is touched.
                let mut stop = false;
                while let Ok(command) = commands.try_recv() {
                    if !self.handle(command) {
                        stop = true;
                        break;
                    }
                }
                if stop {
                    break;
                }
            }
            self.absorb_changes();
            self.drive();
            self.publish();
            let took = self.arrears.worked_off(self.taken, self.owes());
            if let Some(took) = took.filter(|took| *took >= LONG_BEHIND) {
                // Callers other than the person were told nothing of it meanwhile.
                tracing::info!(
                    database = %self.database,
                    took_ms = u64::try_from(took.as_millis()).unwrap_or(u64::MAX),
                    "a copy was behind the server"
                );
            }
        }
        self.stop();
    }

    /// Whether something is known to be missing that only another round brings. A
    /// unit that fills is asked for in its own time ([`Self::ask_again`]), where
    /// nothing else is missing. A client that is too old is brought nothing.
    fn is_left_over(&self) -> bool {
        self.client.has_arrears()
            && (self.is_cut_short || !self.is_filling)
            && !self.client.is_stopped()
            && self.client.schema_floor().is_none()
    }

    /// How long the owner may sleep. What a round left over is asked for soon, and
    /// not at the next heartbeat.
    fn next_wake(&self, now: Instant) -> Option<Duration> {
        let wanted = self.dirty || self.client.sync_needed();
        let wake = self.schedule.next_wake(now, wanted, self.connected());
        if !self.is_left_over() || self.schedule.refused {
            return wake;
        }
        let wait = self.left_over.wait(now).max(self.schedule.http.wait(now));
        Some(wake.map_or(wait, |wake| wake.min(wait)))
    }

    /// Say when what this answered round left over is asked for again, where
    /// nothing else asks sooner: a second after one that was cut short and brought
    /// something, and ever later after others.
    fn see_what_is_left_over(&mut self, outcome: &SyncOutcome, now: Instant) {
        self.is_cut_short = matches!(outcome, SyncOutcome::BudgetExhausted(_));
        let brought = matches!(outcome, SyncOutcome::BudgetExhausted(report)
            if report.commits_applied > 0 || report.segment_rows_applied > 0);
        if brought || !self.is_left_over() {
            self.left_over.reset();
        }
        if self.is_left_over() {
            self.left_over.fail(now);
        }
    }

    /// What the server has that is not here, as far as this owner knows. Where the
    /// server cannot be reached what was whole before still counts as whole; to a
    /// client that is too old for its rows it brings none any more.
    fn owes(&self) -> Owes {
        Owes {
            more: self.client.has_arrears()
                || self.is_filling
                || self.missed
                || self.client.schema_floor().is_some(),
            asking: self.linked && !self.schedule.refused && self.schedule.last_round.is_none(),
        }
    }

    /// Look whether the graph, which says what is private, has all its rows. One that was just asked
    /// for has none, while the files of the domain are here; and the marks of one the server withdrew
    /// are gone, but not the files they were on. A drive unit whose bootstrap has already started
    /// (`cursor >= 0`) or failed, a graph unit with a revoked fenced table, or live files without an
    /// active graph unit also lack rows. It is noted for a restart, too.
    fn see_what_fills(&mut self) {
        let units = self.client.units();
        self.is_filling = units.as_ref().map_or(true, |units| {
            // One that never heard from a server is never filled, and lacks nothing for it.
            let has_server = self.client.has_log_epoch()
                || units
                    .iter()
                    .any(|unit| unit.cursor.is_none() || unit.cursor.is_some_and(|at| at >= 0));
            let has_active_graph = units.iter().any(|unit| {
                unit.scopes.contains_key(keeper_ports::MARKED_BY)
                    && unit.status == UnitStatus::Active
            });
            let has_synced_files = units.iter().any(|unit| {
                (unit.scopes.contains_key("files_domain")
                    || unit.scopes.contains_key("files_drive"))
                    && unit.status == UnitStatus::Active
                    && (unit.cursor.is_none() || unit.cursor.is_some_and(|at| at >= 0))
            });
            if has_server && has_synced_files && !has_active_graph {
                return true;
            }
            units.iter().any(|unit| {
                let is_graph = unit.scopes.contains_key(keeper_ports::MARKED_BY);
                let is_files = unit.scopes.contains_key("files_domain")
                    || unit.scopes.contains_key("files_drive");
                if !is_graph && !is_files {
                    return false;
                }
                match unit.status {
                    UnitStatus::Active => {
                        let is_begun = unit.cursor.is_some_and(|at| at >= 0);
                        let has_revoked_table = unit.echo.as_deref().is_some_and(|echo| {
                            echo.iter().any(|record| record.status == "revoked")
                        });
                        if is_graph {
                            has_revoked_table || (unit.cursor.is_some() && (has_server || is_begun))
                        } else {
                            is_begun
                        }
                    }
                    UnitStatus::Revoked => is_graph,
                    UnitStatus::Failed => true,
                }
            })
        });
        if self.is_filling {
            self.note_arrears();
        }
    }

    /// Take the frames that wait: from here on they are worked off, or noted as lost.
    fn take_inbound(&mut self) -> Vec<Inbound> {
        let frames = self.transport.inner.take_inbound();
        let tell = frames.iter().filter(|frame| tells_of_rows(frame)).count();
        self.taken += u64::try_from(tell).unwrap_or(u64::MAX);
        frames
    }

    /// The server told of something that did not come with it.
    fn note_arrears(&mut self) {
        let _ = self.note_for_a_restart();
        self.only_waits = false;
    }

    /// Note that something is missing, and whether that is on the disk.
    fn note_for_a_restart(&mut self) -> bool {
        self.arrears.begins();
        let noted = self.client.note_arrears();
        if let Err(error) = &noted {
            tracing::warn!(database = %self.database, %error, "that more is to come could not be kept for a restart");
        }
        noted.is_ok()
    }

    /// One command; `false` to stop.
    fn handle(&mut self, command: Command) -> bool {
        let command = if self.pull_only {
            match command {
                Command::Mutate(_, _, reply) => {
                    let _ = reply.send(Err(pull_only_refusal("nothing is written to it")));
                    return true;
                }
                Command::CommitSuperseding(_, _, _, reply) => {
                    let _ = reply.send(Err(pull_only_refusal("nothing is written to it")));
                    return true;
                }
                other => other,
            }
        } else {
            command
        };
        match command {
            Command::Mutate(ops, earlier, reply) => {
                let outcome = self.client.mutate(ops).map_err(|error| {
                    ReplicaError::Client(format!("{}: {}", error.code, error.message))
                });
                if let Ok(commit) = &outcome {
                    self.dirty = true;
                    // Before the reply, so before any round can journal
                    // a refusal of theirs beside this commit.
                    self.set_aside(earlier, commit);
                }
                let _ = reply.send(outcome);
            }
            Command::Subscribe(unit, reply) => {
                let outcome = (|| -> Result<(), ReplicaError> {
                    if let Some(policy) = &self.exclusion_policy {
                        let excluded = policy.excluded_scope_keys();
                        if unit
                            .scopes
                            .keys()
                            .any(|key| excluded.iter().any(|ex| ex == key))
                        {
                            return Err(ReplicaError::Client(
                                "unit is excluded by the current consent policy".to_owned(),
                            ));
                        }
                    }
                    self.client
                        .subscribe(unit.scopes)
                        .map(|_| ())
                        .map_err(ReplicaError::Client)?;
                    if let Some(guard) = self.transport.consent_guard.as_mut() {
                        guard.has_sensitive_units =
                            Self::client_has_sensitive_units(&self.client, guard.policy.as_ref());
                    }
                    Ok(())
                })();
                self.see_what_fills();
                let _ = reply.send(outcome);
            }
            Command::Unsubscribe(unit, reply) => {
                let outcome = (|| -> Result<(), ReplicaError> {
                    let removed = self
                        .client
                        .release_units_matching_scopes(&unit.scopes)
                        .map_err(ReplicaError::Client)?;
                    if removed {
                        self.dirty = true;
                        self.prune_withdrawn();
                    }
                    Ok(())
                })();
                self.see_what_fills();
                let _ = reply.send(outcome);
            }
            Command::SetWindow(base, units, reply) => {
                let outcome = (|| -> Result<(), ReplicaError> {
                    if let Some(policy) = &self.exclusion_policy {
                        let excluded = policy.excluded_scope_keys();
                        if !units.is_empty()
                            && excluded.iter().any(|ex| {
                                ex == &base.variable || base.fixed_scopes.contains_key(ex)
                            })
                        {
                            return Err(ReplicaError::Client(
                                "window is excluded by the current consent policy".to_owned(),
                            ));
                        }
                    }
                    let effects = self
                        .client
                        .set_window(&window_base(&base), &units)
                        .map_err(ReplicaError::Client)?;
                    if let Some(guard) = self.transport.consent_guard.as_mut() {
                        guard.has_sensitive_units =
                            Self::client_has_sensitive_units(&self.client, guard.policy.as_ref());
                    }
                    self.dirty |= !matches!(effects.sync, SyncIntent::None);
                    Ok(())
                })();
                self.see_what_fills();
                let _ = reply.send(outcome);
            }
            Command::SetPresence {
                scope_key,
                doc,
                reply,
            } => {
                let outcome = if self.online() {
                    self.client
                        .set_presence(&mut self.transport, &scope_key, doc.as_ref())
                        .map_err(ReplicaError::Client)
                } else {
                    Err(ReplicaError::NotSyncing)
                };
                let _ = reply.send(outcome);
            }
            Command::Presence(scope_key, reply) => {
                let peers = self
                    .client
                    .presence(&scope_key)
                    .into_iter()
                    .map(|peer| Peer {
                        actor_id: peer.actor_id,
                        client_id: peer.client_id,
                        doc: peer.doc,
                    })
                    .collect();
                let _ = reply.send(Ok(peers));
            }
            Command::Commit(blobs, ops, reply) => {
                self.handle(Command::CommitSuperseding(blobs, ops, Vec::new(), reply));
            }
            Command::CommitSuperseding(blobs, ops, earlier, reply) => {
                let outcome = self.commit_with_blobs(&blobs, ops);
                if let Ok(commit) = &outcome {
                    self.dirty = true;
                    // As for `Mutate`: before the reply, so before any round.
                    self.set_aside(earlier, commit);
                }
                let _ = reply.send(outcome);
                self.enforce_cache();
            }
            Command::Fetch(blob, reply) => {
                // With the network closed the client serves its cache and
                // refuses a miss itself; the gate refuses it again.
                let fetched = self
                    .client
                    .fetch_blob_bytes(&mut self.transport, &blob)
                    .map(|fetched| {
                        self.cache.touch(&self.database, &fetched.blob_id);
                        fetched.bytes
                    })
                    .map_err(|(code, message)| ReplicaError::Client(format!("{code}: {message}")));
                let _ = reply.send(fetched);
                self.enforce_cache();
            }
            Command::CachedBlob(blob, reply) => {
                let bytes = self.cache.bodies.query_row(
                    "SELECT bytes FROM _syncular_blobs WHERE blob_id = ?1 AND byte_length <= ?2 AND length(bytes) <= ?2",
                    rusqlite::params![blob, crate::limits::ATTACHMENT_MAX_BYTES],
                    |row| row.get::<_, Vec<u8>>(0),
                ).map_err(|error| ReplicaError::Client(error.to_string()));
                let _ = reply.send(bytes);
            }
            Command::CacheBytes(reply) => {
                let bytes = self
                    .client
                    .diagnostics_snapshot()
                    .map_err(ReplicaError::Client)
                    .and_then(|snapshot| {
                        snapshot
                            .storage
                            .blob_cache_bytes_approx
                            .and_then(|bytes| u64::try_from(bytes).ok())
                            .ok_or_else(|| {
                                ReplicaError::Client(
                                    "the replica's blob cache could not be measured".to_owned(),
                                )
                            })
                    });
                let _ = reply.send(bytes);
            }
            Command::SyncNow => self.dirty = true,
            Command::CatchUp(reply) => {
                // To one too old for the server's rows no round brings them.
                let is_too_old = self.client.status_snapshot().schema_floor.is_some();
                if self.online() && !is_too_old {
                    self.dirty = true;
                    self.round_waiters.push(reply);
                } else {
                    let _ = reply.send(Err(ReplicaError::NotSyncing));
                }
            }
            Command::Wake => {}
            Command::Stop => return false,
            #[cfg(feature = "owner-fault")]
            Command::WriteThenFault(ops, reply) => {
                self.handle(Command::Mutate(ops, Vec::new(), reply));
                panic!("owner-fault: the owner ends after answering a write");
            }
        }
        true
    }

    /// Stage `blobs`, then commit `ops`, in this one command: no round and
    /// no eviction between, so every blob stays pinned — by its upload row,
    /// then by the commit's reference. A body whose bytes are not at the
    /// address it names is refused before anything is staged: staging files
    /// bytes under their real address, which the claimed id cannot put back.
    /// What the blobs were before is kept
    /// beside the replica first ([`AccessLog::begin_commit`]): on a failure
    /// they go back as they were ([`BlobCache::unstage`]), and if the process
    /// dies before the message is in the outbox the next open puts them back
    /// ([`BlobCache::recover`]) — a blob is never left queued for upload
    /// without the message that names it (R1071K-07). If putting them back
    /// fails, the record stays and no round runs until a wake puts them back
    /// ([`Self::settled`], R1071K-10): a round uploads whatever is queued.
    fn commit_with_blobs(
        &mut self,
        blobs: &[BlobBody],
        ops: Vec<Mutation>,
    ) -> Result<String, ReplicaError> {
        let storage = |error: rusqlite::Error| {
            ReplicaError::Client(format!("the replica's blob cache: {error}"))
        };
        self.cache.recover().map_err(storage)?;
        self.settle = None;
        if let Some(blob) = blobs
            .iter()
            .find(|blob| content_address(&blob.bytes) != blob.id)
        {
            return Err(misaddressed(&blob.id));
        }
        let before = blobs
            .iter()
            .map(|blob| self.cache.held(&blob.id))
            .collect::<Result<Vec<_>, _>>()
            .map_err(storage)?;
        self.cache.log.begin_commit(&before).map_err(storage)?;
        let outcome = self.stage_and_commit(blobs, ops);
        let settled = match &outcome {
            Ok(_) => {
                for blob in blobs {
                    self.cache.touch(&self.database, &blob.id);
                }
                Ok(())
            }
            Err(_) => self.cache.unstage(&before),
        };
        // Kept until what it records is settled, so a failure to put a blob
        // back is retried by the next commit or open.
        match settled.and_then(|()| self.cache.log.finish_commit()) {
            Ok(()) => {}
            Err(error) => {
                self.settle = Some(Backoff::default());
                tracing::warn!(database = %self.database, %error, "a commit's staged blobs could not be settled; nothing is synced until they are");
            }
        }
        outcome
    }

    fn stage_and_commit(
        &mut self,
        blobs: &[BlobBody],
        ops: Vec<Mutation>,
    ) -> Result<String, ReplicaError> {
        for (staged, blob) in (1..).zip(blobs) {
            let reference = self
                .client
                .upload_blob(&blob.bytes, blob.media_type.clone(), None)
                .map_err(ReplicaError::Client)?;
            interrupt_after(staged);
            if reference["blobId"].as_str() != Some(blob.id.as_str()) {
                return Err(misaddressed(&blob.id));
            }
        }
        self.client
            .mutate(ops)
            .map_err(|error| ReplicaError::Client(format!("{}: {}", error.code, error.message)))
    }

    /// The server refused `blob_id`'s upload. The refusal is tied to every
    /// commit that references the blob — in the outbox, or journaled
    /// rejected since the round began (`mark`, [`BlobCache::rejected_since`]):
    /// a refusal whose body says `retryable: false` makes the client drop
    /// those commits itself, a bare status leaves them waiting — and kept
    /// beside the replica first; then the blob leaves the upload queue and
    /// those commits' pins, so the next round uploads whatever else is
    /// staged and pushes every commit still waiting — those too, which the
    /// server refuses without the body, and whose rows the outcome journal
    /// then keeps. Nothing else is touched: a commit that does not reference
    /// the blob, and every other body it pins, stay as they are. Not kept,
    /// nothing is released: the next round meets the same refusal and tries
    /// again.
    fn resolve_refused_upload(&mut self, blob_id: &str, rejection: &Rejection, mark: Option<i64>) {
        let commits = self.cache.outbox().and_then(|mut commits| {
            if let Some(mark) = mark {
                commits.extend(self.cache.rejected_since(mark)?);
            }
            Ok(commits)
        });
        let commits = match commits {
            Ok(commits) => commits,
            Err(error) => {
                tracing::warn!(database = %self.database, %error, "the commits behind a refused upload could not be read");
                return;
            }
        };
        let refusals: Vec<UploadRefusal> = commits
            .iter()
            .filter_map(|(commit, ops)| refusal_of(commit, ops, blob_id, rejection))
            .collect();
        let kept = self
            .cache
            .log
            .refuse(&refusals, now_ms())
            .and_then(|()| self.cache.release(blob_id));
        if let Err(error) = kept {
            tracing::warn!(database = %self.database, %error, "a refused upload could not be resolved");
            return;
        }
        let mut held = self
            .upload_refusals
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        for refusal in refusals {
            held.retain(|standing| {
                standing.commit_id != refusal.commit_id || standing.blob_id != refusal.blob_id
            });
            held.push(refusal);
        }
        drop(held);
        self.dirty = true;
    }

    /// Frames, the rounds they and the schedule ask for, and the socket —
    /// none of them until no commit's staged blobs wait to be put back.
    fn drive(&mut self) {
        if !self.settled() || !self.online() {
            if self.arrears.waits(self.taken) {
                self.note_arrears();
            }
            return;
        }
        // Fail closed on protected-store lock BEFORE draining WebSocket binary
        // deltas or starting any round/socket, and apply backoff so locked
        // replicas never spin in a tight wake loop (P1 #4, P1 #7).
        if self
            .exclusion_policy
            .as_ref()
            .is_some_and(|policy| !policy.may_work_now())
        {
            if self.arrears.waits(self.taken) {
                self.note_arrears();
            }
            self.release_socket();
            let now = Instant::now();
            if self.schedule.http.ready(now) {
                self.schedule.round_done(
                    &RoundVerdict::Unreachable(
                        "this device's protected store is locked".to_owned(),
                    ),
                    now,
                );
            }
            self.dirty = true;
            return;
        }
        self.take_frames();
        // A live change that was not taken in, or the server's word that there is more: until the
        // round that brings it has ended, this replica lacks something. That one says anew whether
        // it still does, and it ends whole only where nothing needs another. No round brings the
        // rows this client is too old for, so it asks for none when it hears that live.
        if self.missed || self.client.sync_needed() || self.client.schema_floor().is_some() {
            self.behind.store(true, Ordering::SeqCst);
        }
        let asked = self
            .client
            .drain_sync_intents()
            .iter()
            .any(|intent| !matches!(intent, SyncIntent::None));
        self.absorb_changes();
        let now = Instant::now();
        let wanted = asked
            || self.dirty
            || self.client.sync_needed()
            || (self.is_left_over() && self.left_over.ready(now));
        if self.schedule.round_due(now, wanted, self.connected()) {
            self.round();
        }
        self.ask_presence();
        if !self.online() || self.connected() || !self.schedule.socket_due(Instant::now()) {
            return;
        }
        match self.new_socket() {
            Ok(()) => {
                self.schedule.socket_done(true, Instant::now());
                self.round();
                self.ask_presence();
            }
            Err(error) => {
                self.schedule.socket_done(false, Instant::now());
                tracing::debug!(database = %self.database, %error, "agents server socket refused");
            }
        }
    }

    /// Whether nothing a failed commit staged waits to be put back — after
    /// trying to put it back, when it does and its backoff allows (R1071K-10).
    /// A failed commit whose clean-up failed too leaves blobs queued that no
    /// message names, and a round uploads every queued blob: so no round runs
    /// until [`BlobCache::recover`] succeeds. It is tried on every wake, not
    /// only by the next commit or open; a failure keeps the record and backs
    /// off.
    fn settled(&mut self) -> bool {
        let Some(mut settle) = self.settle else {
            return true;
        };
        let now = Instant::now();
        if !settle.ready(now) {
            return false;
        }
        if let Err(error) = self.cache.recover() {
            settle.fail(now);
            self.settle = Some(settle);
            tracing::warn!(
                database = %self.database,
                retry_in_ms = settle.wait(now).as_millis() as u64,
                %error,
                "a failed commit's staged blobs are still not put back; nothing is synced"
            );
            return false;
        }
        self.settle = None;
        true
    }

    /// The frames the socket's reader queued since the last call.
    fn take_frames(&mut self) {
        let mut frames = self.take_inbound().into_iter();
        while let Some(frame) = frames.next() {
            // The marker goes only where each frame that may tell of rows was a change, and the
            // client says that it is here now.
            let is_to_be_here =
                self.only_waits && !matches!(&frame, Inbound::Text(text) if !is_of_rows(text));
            let taken = self.client.deltas_taken();
            let is_handled = self.handle_inbound_frame(frame);
            if is_to_be_here && self.client.deltas_taken() == taken {
                self.only_waits = false;
            }
            if !is_handled {
                if frames.any(|frame| tells_of_rows(&frame)) {
                    self.note_arrears();
                }
                break;
            }
        }
        if self.only_waits {
            self.forget_what_waited();
        }
    }

    /// The last round was whole, and the marker was set for the frames alone that
    /// came during it. They are taken now, and all they brought is here: nothing is
    /// missing ([`Self::take_frames`]).
    fn forget_what_waited(&mut self) {
        self.see_what_fills();
        if self.arrears.waits(self.taken) {
            // Another came meanwhile: it is taken next, and then this is seen again.
            return;
        }
        // Whatever else is owed is for the next round.
        let is_whole = std::mem::take(&mut self.only_waits)
            && !self.missed
            && !self.is_filling
            && !self.client.sync_needed()
            && !self.client.is_stopped()
            && !self.client.security_preflight()
            && self.client.transport_enabled()
            && self.client.schema_floor().is_none();
        if !is_whole {
            return;
        }
        if let Err(error) = self.client.clear_arrears() {
            // The next round tries again.
            tracing::warn!(database = %self.database, %error, "that nothing more is to come could not be kept");
            return;
        }
        if self.arrears.waits(self.taken) {
            // One came just now, and a round may run before it is taken.
            self.only_waits = self.note_for_a_restart();
            return;
        }
        self.left_over.reset();
    }

    /// Process one inbound WebSocket frame after checking protected-store lock
    /// and consent admission. Returns `false` when admission failed and all
    /// remaining queued frames must be discarded without reaching Syncular
    /// (`on_realtime_binary` commits deltas and advances the replica cursor
    /// BEFORE acknowledging, so admission MUST run before it — P1 #4).
    fn handle_inbound_frame(&mut self, frame: Inbound) -> bool {
        match frame {
            // Hello, presence and wake frames come as text; only a
            // presence fanout changes a peer, and telling them apart
            // here would parse each frame twice.
            Inbound::Text(text) => {
                let tells = is_of_rows(&text);
                if let Err(err) = self.transport.check() {
                    if tells {
                        self.note_arrears();
                    }
                    self.abort_inbound_admission(&err);
                    return false;
                }
                let ignores = self.client.is_stopped()
                    || !self.client.transport_enabled()
                    || self.client.security_preflight();
                self.client.on_realtime_text(&text);
                if tells
                    && (ignores
                        || self.client.sync_needed()
                        || self.client.schema_floor().is_some())
                {
                    self.note_arrears();
                }
                if let Some(scope) = refused_presence(&text) {
                    self.gate.refused(&scope, self.rounds_on_socket);
                }
                self.presence += 1;
                true
            }
            Inbound::Binary(bytes) => {
                if let Err(err) = self.transport.check() {
                    #[cfg(test)]
                    {
                        self.inbound_binary_dropped += 1;
                    }
                    self.note_arrears();
                    self.abort_inbound_admission(&err);
                    return false;
                }
                // A round is due, or one was that did not bring all: it brings
                // this one too ([`Owner::missed`]).
                if self.missed || self.client.sync_needed() {
                    self.missed = true;
                    self.note_arrears();
                    self.dirty = true;
                    return true;
                }
                #[cfg(test)]
                {
                    self.inbound_binary_admitted += 1;
                }
                let ignores = self.client.is_stopped()
                    || !self.client.transport_enabled()
                    || self.client.security_preflight();
                self.client.on_realtime_binary(&mut self.transport, &bytes);
                // Kept here: the client forgets it as the next round begins.
                self.missed = self.client.sync_needed();
                if ignores || self.client.sync_needed() || self.client.schema_floor().is_some() {
                    self.note_arrears();
                }
                true
            }
            // The socket ended under the reader (a peer close, an I/O
            // error, a failed send): the client releases it and asks for
            // a reconnect and a catch-up.
            Inbound::Disconnected(error) => {
                if is_inbound_overflow(&error) {
                    self.note_arrears();
                }
                self.client.realtime_lost(&mut self.transport, &error);
                true
            }
        }
    }

    fn abort_inbound_admission(&mut self, err: &TransportError) {
        self.release_socket();
        if err.code == CONSENT_CHANGED {
            let _ = self.reconcile_excluded_units();
        } else if self
            .exclusion_policy
            .as_ref()
            .is_some_and(|policy| !policy.may_work_now())
        {
            let now = Instant::now();
            if self.schedule.http.ready(now) {
                self.schedule
                    .round_done(&RoundVerdict::Unreachable(err.message.clone()), now);
            }
        }
        self.dirty = true;
    }

    /// A socket of its own: whatever the last one saw is gone first, and
    /// nothing of it is known of this one yet.
    fn new_socket(&mut self) -> Result<(), String> {
        self.release_socket();
        self.reconcile_excluded_units()
            .map_err(|error| error.to_string())?;
        self.gate.reset();
        self.rounds_on_socket = 0;
        self.client.connect_realtime(&mut self.transport)
    }

    /// Let the socket go: its peers and every frame it left behind.
    ///
    /// Its reader shares one queue with the next socket's, and a frame it
    /// queued while a round ran — after the last drain — would otherwise
    /// reach the next socket's peers: a join of an instance that has since
    /// stopped, which that socket's snapshot never mentions and so nothing
    /// would ever remove. So the reader is joined first, after which nothing
    /// joins the queue until a new socket starts, and the queue is then
    /// emptied. A dropped row delta costs nothing: the next round pulls from
    /// the cursor it never moved.
    fn release_socket(&mut self) {
        // A lost socket is released too; one already let go is left alone.
        self.only_waits = false;
        self.client.disconnect_realtime(&mut self.transport);
        self.transport.inner.shutdown();
        let stale = self.take_inbound();
        if !stale.is_empty() {
            tracing::debug!(database = %self.database, stale = stale.len(), "frames of a released socket dropped");
        }
        if stale.iter().any(tells_of_rows) {
            self.note_arrears();
        }
    }

    /// Change batches only say what changed: a batch that touches only
    /// `claims` (agent lease renewals, with no window, conflict, rejection or
    /// outcome change) bumps `claims` alone so file, graph, search and job
    /// readers do not rescan on every heartbeat; any other change bumps
    /// `rows`, and a change of `clients` bumps `directory` too.
    fn absorb_changes(&mut self) {
        let batches = self.client.drain_change_batches();
        if !batches.is_empty() {
            let mut non_claims = false;
            let mut claims = false;
            let mut directory = false;
            let mut kg_changed = false;
            let mut files_changed = false;
            for batch in &batches {
                let claims_only = !batch.tables.is_empty()
                    && batch.tables.iter().all(|change| change.table == "claims")
                    && batch.windows.is_empty()
                    && !batch.conflicts_changed
                    && !batch.rejections_changed
                    && !batch.outcomes_changed;
                if claims_only {
                    claims = true;
                } else {
                    non_claims = true;
                    let broad = batch.tables.is_empty()
                        || !batch.windows.is_empty()
                        || batch.conflicts_changed
                        || batch.rejections_changed
                        || batch.outcomes_changed;
                    if broad {
                        kg_changed = true;
                        files_changed = true;
                    }
                    for change in &batch.tables {
                        if change.table == "claims" {
                            claims = true;
                        } else if change.table == "clients" {
                            directory = true;
                        }
                        if matches!(
                            change.table.as_str(),
                            "kg_nodes"
                                | "kg_edges"
                                | "kg_tags"
                                | "kg_node_tags"
                                | "kg_file_refs"
                                | "kg_contents"
                        ) {
                            kg_changed = true;
                        } else if matches!(change.table.as_str(), "files_entries" | "files_head") {
                            files_changed = true;
                        }
                    }
                }
            }
            if kg_changed {
                self.kg_gen.fetch_add(1, Ordering::Release);
            }
            if files_changed {
                self.files_gen.fetch_add(1, Ordering::Release);
            }
            if non_claims {
                self.rows += 1;
            }
            if claims {
                self.claims += 1;
            }
            if directory {
                self.directory += 1;
            }
        }
        let write_gen = self.source_write_gen.load(Ordering::Acquire);
        if write_gen.is_multiple_of(2) {
            self.absorbed_write_gen.store(write_gen, Ordering::Release);
        }
    }

    /// Ask whether the watched key's peers have arrived, when an ask is due
    /// ([`PresenceGate`]).
    fn ask_presence(&mut self) {
        if !self.online() || !self.connected() {
            return;
        }
        let Some((key, probe)) = self
            .gate
            .due(self.rounds_on_socket, self.client.client_id())
        else {
            return;
        };
        let asked = self
            .client
            .set_presence(&mut self.transport, &key, None)
            .and_then(|()| self.client.set_presence(&mut self.transport, &probe, None));
        if let Err(error) = asked {
            tracing::debug!(database = %self.database, %error, "the directory's presence was not asked after");
            self.gate.unasked();
        }
    }

    /// One round, and what it came to for whoever waits for it.
    fn round(&mut self) {
        // Whoever asks while it runs waits for the next one.
        let waiters = std::mem::take(&mut self.round_waiters);
        let is_whole = self.run_round();
        for reply in waiters {
            let _ = reply.send(Ok(is_whole));
        }
    }

    /// Whether the server answered it and had nothing more to send.
    fn run_round(&mut self) -> bool {
        if self.pull_only && self.client.status_snapshot().outbox > 0 {
            // Never reached through this owner (its writes are refused):
            // its network closes for good rather than send a commit.
            tracing::error!(database = %self.database, "a pull-only replica holds a commit to send; its network closes");
            self.schedule.refused = true;
            return false;
        }
        // Reconcile persisted (explicit + window-held) units against the live
        // consent policy BEFORE any re-subscription or network pull runs; fail
        // closed on error and schedule backoff so locked replicas never spin in
        // a tight loop or re-arm excluded units.
        if let Err(error) = self.reconcile_excluded_units() {
            let now = Instant::now();
            if self
                .exclusion_policy
                .as_ref()
                .is_some_and(|policy| !policy.may_work_now())
            {
                self.release_socket();
                tracing::debug!(
                    database = %self.database,
                    %error,
                    "protected store locked before sync round; backing off"
                );
            } else {
                tracing::warn!(
                    database = %self.database,
                    %error,
                    "consent reconciliation failed before sync round; backing off"
                );
            }
            self.schedule
                .round_done(&RoundVerdict::Unreachable(error.to_string()), now);
            self.dirty = true;
            return false;
        }
        let unasked = self.ask_again(Instant::now());
        self.dirty = false;
        self.only_waits = false;
        self.transport.refused_uploads.clear();
        let mark = self
            .cache
            .journal_mark()
            .inspect_err(|error| {
                tracing::warn!(database = %self.database, %error, "the outcome journal could not be read before a round");
            })
            .ok();
        let outcome = self.client.sync_until_idle(&mut self.transport, None);
        // If consent changed mid-round, immediately reconcile excluded units
        // and mark dirty so the next round pulls only allowed units without
        // triggering network backoff.
        let consent_aborted = self.transport.consent_guard.as_ref().is_some_and(|guard| {
            guard.policy.generation() != guard.admitted_gen
                || (guard.has_sensitive_units
                    && guard.policy.excluded_scope_keys() != guard.admitted_excluded)
        });
        let is_whole = is_whole(&outcome, self.client.transport_enabled(), consent_aborted);
        // Before anybody hears that the server answered.
        self.behind.store(!is_whole, Ordering::SeqCst);
        if is_whole {
            self.missed = false;
        }
        if consent_aborted {
            if let Err(error) = self.reconcile_excluded_units() {
                self.schedule.round_done(
                    &RoundVerdict::Unreachable(error.to_string()),
                    Instant::now(),
                );
            }
            self.dirty = true;
            if matches!(
                &outcome,
                SyncOutcome::Failed { error_code, .. } if error_code == CONSENT_CHANGED
            ) {
                self.see_what_fills();
                if self.client.schema_floor().is_some() || self.arrears.waits(self.taken) {
                    self.note_arrears();
                }
                return false;
            }
        }
        if self.connected() {
            self.rounds_on_socket = self.rounds_on_socket.saturating_add(1);
        }
        self.see_what_fills();
        let is_all_here = is_whole && !self.is_filling && self.client.schema_floor().is_none();
        if is_all_here && !self.arrears.waits(self.taken) {
            if let Err(error) = self.client.clear_arrears() {
                tracing::warn!(database = %self.database, %error, "that nothing more is to come could not be kept");
            }
        }
        if self.client.schema_floor().is_some() || self.arrears.waits(self.taken) {
            // To a client that is too old the server brings nothing more; and what came during the
            // round is known to nobody after a restart. Where all else is here, nothing is missing
            // once those frames are taken.
            let is_noted = self.note_for_a_restart();
            self.only_waits = is_all_here && is_noted;
        }
        let now = Instant::now();
        self.note_withdrawn(&unasked, now);
        let verdict = verdict(&outcome);
        self.schedule.round_done(&verdict, now);
        if verdict == RoundVerdict::Answered {
            self.see_what_is_left_over(&outcome, now);
        }
        for (blob, refusal) in std::mem::take(&mut self.transport.refused_uploads) {
            tracing::warn!(database = %self.database, code = %refusal.code, %blob, "the agents server refused an upload; the commits that reference it go without it");
            self.resolve_refused_upload(&blob, &refusal, mark);
        }
        match verdict {
            RoundVerdict::Answered => {}
            RoundVerdict::Refused => {
                tracing::warn!(
                    database = %self.database,
                    "the agents server refused this device's credential; this replica stops syncing"
                );
                self.transport.open.store(false, Ordering::SeqCst);
                self.client
                    .set_transport_enabled(&mut self.transport, false);
                self.release_socket();
            }
            RoundVerdict::Unreachable(why) => {
                tracing::info!(
                    database = %self.database,
                    retry_in_ms = self.schedule.http.wait(Instant::now()).as_millis() as u64,
                    %why,
                    "agents server not reached"
                );
                if matches!(
                    self.client.realtime_state(),
                    RealtimeState::Connected | RealtimeState::Lost
                ) {
                    self.release_socket();
                }
            }
        }
        self.settle_superseded();
        self.absorb_changes();
        self.publish();
        // An outcome may have made an upload refusal moot.
        self.prune_refusals();
        // A commit the server took no longer pins its blobs.
        self.enforce_cache();
        is_whole
    }

    /// Drops entries in `self.withdrawn` for units that are no longer registered.
    fn prune_withdrawn(&mut self) {
        if self.withdrawn.is_empty() {
            return;
        }
        if let Ok(units) = self.client.units() {
            self.withdrawn
                .retain(|id, _| units.iter().any(|unit| unit.id == *id));
        }
    }

    /// Records newly withdrawn explicit units (so their first retry waits
    /// [`ASK_AGAIN_FIRST`] from this round rather than a second heartbeat
    /// later), refreshes any stale deadline after an outage so an immediate
    /// follow-up round does not ask twice, and clears units that are now
    /// served, failed, or no longer explicit. The deadline of an `unasked` unit
    /// stays also where it passed while the round ran: the next round asks.
    fn note_withdrawn(&mut self, unasked: &BTreeSet<String>, now: Instant) {
        let units = match self.client.units() {
            Ok(units) => units,
            Err(error) => {
                tracing::warn!(database = %self.database, %error, "the replica's units could not be read");
                return;
            }
        };
        self.withdrawn
            .retain(|id, _| units.iter().any(|unit| unit.id == *id));
        for unit in units {
            if !unit.explicit
                || unit.status == UnitStatus::Failed
                || (unit.status == UnitStatus::Active && unit.echo.is_some())
            {
                self.withdrawn.remove(&unit.id);
            } else if unit.status == UnitStatus::Revoked {
                match self.withdrawn.get_mut(&unit.id) {
                    None => {
                        self.withdrawn
                            .insert(unit.id, (now + ASK_AGAIN_FIRST, ASK_AGAIN_FIRST));
                    }
                    Some((at, waited)) if *at <= now && !unasked.contains(&unit.id) => {
                        *at = now + *waited;
                    }
                    Some(_) => {}
                }
            }
        }
    }

    /// Asks the server again about the units keeper registered itself and the server withdrew: the client never
    /// asks about one again, and a server that was wrong for a moment would be believed until a restart. A
    /// window's are not among them: they come back when its owner lets go of them and sets them anew, as the
    /// conversations' does once the memberships it is planned from are here again. (The workflow runner's sets
    /// the same value for as long as it runs, and waits for a restart with an empty window.) Each waits for
    /// itself, longer every time: most were withdrawn rightly, and those must not keep the others waiting.
    /// Answers with those that are withdrawn and not asked about yet, since it is too soon.
    fn ask_again(&mut self, now: Instant) -> BTreeSet<String> {
        let mut unasked = BTreeSet::new();
        let units = match self.client.units() {
            Ok(units) => units,
            Err(error) => {
                tracing::warn!(database = %self.database, %error, "the replica's units could not be read");
                return unasked;
            }
        };
        self.withdrawn
            .retain(|id, _| units.iter().any(|unit| unit.id == *id));
        let mut due: Vec<(String, UnitScopes)> = Vec::new();
        for unit in units {
            if !unit.explicit
                || unit.status == UnitStatus::Failed
                || (unit.status == UnitStatus::Active && unit.echo.is_some())
            {
                // Served, failed, or no longer keeper's own: the next withdrawal counts from the beginning.
                self.withdrawn.remove(&unit.id);
            } else if unit.status == UnitStatus::Revoked {
                let (at, _) = self
                    .withdrawn
                    .entry(unit.id.clone())
                    .or_insert((now + ASK_AGAIN_FIRST, ASK_AGAIN_FIRST));
                if now >= *at {
                    due.push((unit.id, unit.scopes));
                } else {
                    unasked.insert(unit.id);
                }
            }
        }
        if due.is_empty() {
            return unasked;
        }
        let scopes: Vec<UnitScopes> = due.iter().map(|(_, scopes)| scopes.clone()).collect();
        if let Err(error) = self.client.subscribe_many(scopes) {
            tracing::warn!(database = %self.database, %error, "withdrawn units could not be asked for again");
            return unasked;
        }
        tracing::info!(database = %self.database, units = due.len(), "the server is asked again for what it withdrew");
        for (id, _) in due {
            if let Some((at, waited)) = self.withdrawn.get_mut(&id) {
                *waited = (*waited * 4).min(ASK_AGAIN_LATEST);
                *at = now + *waited;
            }
        }
        unasked
    }

    /// Set the refusals of `commits` aside by `replacement`: those standing
    /// in the outcome journal now, those still waiting in advance, kept
    /// beside the replica until their outcome arrives
    /// ([`Self::settle_superseded`]). A commit the server took, or whose
    /// refusal is already resolved, needs nothing. A waiting commit is held
    /// in memory first, which is what the readers and the settle act on, so
    /// a failed write beside the replica loses the set-aside only across a
    /// restart.
    fn supersede(&mut self, commits: Vec<String>, replacement: &str) -> Result<(), ReplicaError> {
        let mut outcome = Ok(());
        let mut waiting = Vec::new();
        for commit in commits {
            match outcome_of(&self.client, &commit) {
                Ok(Some(known)) if stands(&known) => {
                    if let Err(error) = self.resolve_superseded(commit, replacement) {
                        outcome = Err(error);
                    }
                }
                Ok(Some(_)) => {}
                Ok(None) => waiting.push(commit),
                Err(error) => outcome = Err(ReplicaError::Client(error)),
            }
        }
        if waiting.is_empty() {
            return outcome;
        }
        self.superseded_waiting
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .extend(
                waiting
                    .iter()
                    .map(|commit| (commit.clone(), replacement.to_owned())),
            );
        self.cache
            .log
            .supersede_waiting(&waiting, replacement)
            .map_err(|error| {
                ReplicaError::Client(format!("the replica's superseded commits: {error}"))
            })?;
        outcome
    }

    /// Set the refusals of `earlier` aside by `commit`, just written; a
    /// failure is logged, since the write itself was made.
    fn set_aside(&mut self, earlier: Vec<String>, commit: &str) {
        if earlier.is_empty() {
            return;
        }
        if let Err(error) = self.supersede(earlier, commit) {
            tracing::warn!(database = %self.database, %error, "an earlier write's refusal was not set aside");
        }
        self.prune_refusals();
    }

    fn resolve_superseded(
        &mut self,
        commit: String,
        replacement: &str,
    ) -> Result<(), ReplicaError> {
        self.client
            .resolve_commit_outcome(ResolveCommitOutcomeInput {
                client_commit_id: commit,
                resolution: CommitOutcomeResolution::Superseded,
                replacement_client_commit_id: Some(replacement.to_owned()),
            })
            .map(|_| ())
            .map_err(ReplicaError::Client)
    }

    /// Resolve every commit set aside in advance whose outcome has arrived:
    /// a refusal is set aside in the outcome journal, an acceptance needs
    /// nothing; either way, and for a commit gone from the outbox with no
    /// outcome, its record goes. Nothing to do while none is held.
    fn settle_superseded(&mut self) {
        let held: Vec<(String, String)> = self
            .superseded_waiting
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .map(|(commit, replacement)| (commit.clone(), replacement.clone()))
            .collect();
        if held.is_empty() {
            return;
        }
        let waiting = self.client.pending_commit_ids();
        let mut settled = Vec::new();
        for (commit, replacement) in held {
            let refused = match outcome_of(&self.client, &commit) {
                Ok(Some(known)) => stands(&known),
                Ok(None) if waiting.contains(&commit) => continue,
                Ok(None) => false,
                Err(error) => {
                    tracing::debug!(database = %self.database, %error, "a superseded commit's outcome was not read");
                    continue;
                }
            };
            if refused {
                if let Err(error) = self.resolve_superseded(commit.clone(), &replacement) {
                    tracing::debug!(database = %self.database, %error, "a superseded refusal was not set aside");
                    continue;
                }
            }
            settled.push(commit);
        }
        if settled.is_empty() {
            return;
        }
        if let Err(error) = self.cache.log.drop_superseded_waiting(&settled) {
            // Kept beside the replica: the next settle finds them resolved.
            tracing::debug!(database = %self.database, %error, "settled superseded commits were not dropped");
            return;
        }
        let mut held = self
            .superseded_waiting
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        for commit in &settled {
            held.remove(commit);
        }
    }

    /// Drop the upload refusals that no longer stand — their commit neither
    /// waits in the outbox nor stands refused — from beside the replica and
    /// from what the readers see, as the outcomes move rather than only when
    /// the replica opens again (R1071K-09). Nothing to do while none is held.
    fn prune_refusals(&self) {
        let held = self
            .upload_refusals
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .len();
        if held == 0 {
            return;
        }
        match self.cache.standing_refusals() {
            Ok(standing) => {
                *self
                    .upload_refusals
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner) = standing;
            }
            Err(error) => {
                tracing::debug!(database = %self.database, %error, "the upload refusals were not pruned");
            }
        }
    }

    /// Keep the cached blob bodies under the cap ([`BlobCache::enforce`]).
    fn enforce_cache(&self) {
        match self.cache.enforce(self.cache_max) {
            Ok(dropped) if !dropped.is_empty() => {
                tracing::debug!(database = %self.database, dropped = dropped.len(), "least recently used blobs evicted from this device's cache");
            }
            Ok(_) => {}
            Err(error) => {
                tracing::warn!(database = %self.database, %error, "this device's blob cache could not be kept under its cap");
            }
        }
    }

    fn publish(&self) {
        let link = if !self.linked {
            LinkState::Local
        } else if self.closing.load(Ordering::SeqCst) {
            LinkState::Closed
        } else if !self.transport.open.load(Ordering::SeqCst) && !self.schedule.refused {
            LinkState::Connecting
        } else {
            self.schedule.link(self.connected())
        };
        let next = ReplicaState {
            link,
            outbox: self.client.status_snapshot().outbox,
            directory: self.directory,
            rows: self.rows,
            claims: self.claims,
            presence: self.presence,
            presence_known: link == LinkState::Connected && self.gate.ready(),
        };
        self.state.send_if_modified(|state| {
            let changed = *state != next;
            *state = next;
            changed
        });
    }

    fn stop(&mut self) {
        self.closing.store(true, Ordering::SeqCst);
        self.arrears.closes();
        self.transport.open.store(false, Ordering::SeqCst);
        self.client
            .set_transport_enabled(&mut self.transport, false);
        self.release_socket();
        let next = ReplicaState {
            link: LinkState::Closed,
            outbox: self.client.status_snapshot().outbox,
            directory: self.directory,
            rows: self.rows,
            claims: self.claims,
            presence: self.presence,
            presence_known: false,
        };
        self.state.send_replace(next);
    }
}

/// The transport configuration of a link, and its server's origin.
fn link_config(link: &keeper_ports::Link) -> Result<(Value, url::Origin), ReplicaError> {
    let origin = url::Url::parse(&link.base_url)
        .map_err(|error| ReplicaError::Client(format!("the server's address: {error}")))?
        .origin();
    Ok((
        json!({
            "baseUrl": link.base_url,
            "headers": { "authorization": format!("Bearer {}", link.token) },
            "requestTimeoutMs": REQUEST_TIMEOUT.as_millis() as u64,
            "roundDeadlineMs": ROUND_DEADLINE.as_millis() as u64,
        }),
        origin,
    ))
}

/// What a remote query needs: its own transport per call, behind the
/// replica's gate, so a read never waits behind the owner's round.
struct Remote {
    config: Value,
    origin: url::Origin,
    store: keeper_ports::StoreSlot,
    client_id: String,
}

const MAX_IDLE_READERS: usize = 4;

struct ReaderPool {
    path: String,
    #[cfg(unix)]
    expected_inode: Option<(u64, u64)>,
    idle: Mutex<Vec<FileQuerySnapshotReader>>,
}

#[cfg(unix)]
fn file_inode(path: &Path) -> Option<(u64, u64)> {
    use std::os::unix::fs::MetadataExt as _;

    let meta = std::fs::symlink_metadata(path).ok()?;
    if meta.file_type().is_symlink() || !meta.file_type().is_file() {
        return None;
    }
    Some((meta.dev(), meta.ino()))
}

impl ReaderPool {
    /// The file is there by now. Its folder is looked up once, here: a reader opens
    /// with `SQLITE_OPEN_NOFOLLOW`, which a link above the file would refuse too.
    fn new(path: impl Into<String>) -> Self {
        let path = path.into();
        let path = keeper_paths::sqlite::behind_its_links(Path::new(&path))
            .into_os_string()
            .into_string()
            .unwrap_or(path);
        #[cfg(unix)]
        let expected_inode = file_inode(Path::new(&path));
        Self {
            path,
            #[cfg(unix)]
            expected_inode,
            idle: Mutex::new(Vec::new()),
        }
    }

    fn verify_path(&self) -> Result<(), ReplicaError> {
        let path = Path::new(&self.path);
        let meta = std::fs::symlink_metadata(path).map_err(|error| {
            ReplicaError::Client(format!("replica path unavailable ({}): {error}", self.path))
        })?;
        if meta.file_type().is_symlink() || !meta.file_type().is_file() {
            return Err(ReplicaError::Client(format!(
                "refusing symbolic link or non-regular replica file: {}",
                self.path
            )));
        }
        #[cfg(unix)]
        if let Some(expected) = self.expected_inode {
            use std::os::unix::fs::MetadataExt as _;

            let current = (meta.dev(), meta.ino());
            if current != expected {
                return Err(ReplicaError::Client(format!(
                    "replica path was replaced after open: {}",
                    self.path
                )));
            }
        }
        Ok(())
    }

    fn with_reader<T, E>(
        &self,
        f: impl FnOnce(&mut FileQuerySnapshotReader) -> Result<T, E>,
    ) -> Result<Result<T, E>, ReplicaError> {
        let popped = {
            let mut idle = self.idle.lock().map_err(|_| ReplicaError::Closed)?;
            idle.pop()
        };
        let is_new = popped.is_none();
        let mut reader = match popped {
            Some(existing) => existing,
            None => {
                // Verify the pathname has not been replaced with a symbolic
                // link or another file before opening a fresh SQLite reader;
                // `FileQuerySnapshotReader` also passes `SQLITE_OPEN_NOFOLLOW`.
                self.verify_path()?;
                FileQuerySnapshotReader::new(self.path.clone())
            }
        };
        let out = f(&mut reader);
        if is_new && out.is_ok() {
            // Re-verify after lazy open so a parent directory swap racing the
            // open cannot hand back rows from a decoy database.
            self.verify_path()?;
        }
        // Never return a reader to the pool after an error: a failed SAVEPOINT
        // rollback/release would leave an open read transaction blocking WAL checkpoints.
        let overflow = if out.is_ok() {
            match self.idle.lock() {
                Ok(mut idle) if idle.len() < MAX_IDLE_READERS => {
                    idle.push(reader);
                    None
                }
                _ => Some(reader),
            }
        } else {
            Some(reader)
        };
        drop(overflow);
        Ok(out)
    }

    fn clear(&self) {
        if let Ok(mut idle) = self.idle.lock() {
            idle.clear();
        }
    }
}

/// A replica whose owner thread runs [`Owner`].
pub struct SyncularReplica {
    commands: Sender<Command>,
    gate: Arc<AtomicBool>,
    closing: Arc<AtomicBool>,
    thread: Mutex<Option<JoinHandle<()>>>,
    /// Set once the owner has returned from [`Owner::stop`].
    stopped: Arc<AtomicBool>,
    reader: ReaderPool,
    state: watch::Receiver<ReplicaState>,
    arrears: Arc<Behind>,
    source_write_gen: Arc<AtomicU64>,
    absorbed_write_gen: Arc<AtomicU64>,
    kg_gen: Arc<AtomicU64>,
    files_gen: Arc<AtomicU64>,
    remote: Option<Remote>,
    upload_refusals: Arc<Mutex<Vec<UploadRefusal>>>,
    behind: Arc<AtomicBool>,
    superseded_waiting: Arc<Mutex<HashMap<String, String>>>,
    /// The sync owner never pushes commits or blobs while this lock is held.
    pull_only: Option<PullOnly>,
    /// Live consent/exclusion policy (when opened with one) so non-blocking
    /// fast paths still enforce exclusion rules identically to the owner thread.
    exclusion_policy: Option<Arc<dyn UnitExclusionPolicy>>,
}

struct PullOnly {
    _lock: std::fs::File,
    /// Only an explicit standalone node may send the separate, online
    /// memory proposal command. Ordinary pull-only replicas send none.
    node_context: bool,
}

/// The code a pull-only replica's refusals begin with
/// ([`SyncularReplica::open_pull_only`]).
pub const PULL_ONLY: &str = "replica.pull_only";

fn pull_only_refusal(why: &str) -> ReplicaError {
    ReplicaError::Client(format!("{PULL_ONLY}: {why}"))
}

impl SyncularReplica {
    /// Open (creating when absent) the replica at `spec.path`, register its
    /// subscriptions and start its owner thread. Returns once the file is
    /// open, before any request.
    pub fn open(spec: ReplicaSpec) -> Result<SyncularReplica, ReplicaError> {
        Self::open_with(spec, None)
    }

    /// Open the replica at `spec.path` to pull only (119.6's server folder):
    /// it receives what the server sends and never sends a commit. It is
    /// refused when the replica holds a commit waiting to be sent (read by
    /// the owner as it opens: exactly what a round would send), and while
    /// another pull-only opening holds the state (an exclusive lock on
    /// `<replica>.pull-only.lock`). Through it every local write and every
    /// remote command is refused; nothing appended to the file afterwards
    /// reaches its outbox, and a round never runs with a commit waiting.
    pub fn open_pull_only(spec: ReplicaSpec) -> Result<SyncularReplica, ReplicaError> {
        Self::open_restricted(spec, false)
    }

    /// Keep sync pull-only, refusing any pending commits or blob uploads.
    /// The only remote command is a private memory proposal for review at HQ.
    pub fn open_node_context(spec: ReplicaSpec) -> Result<SyncularReplica, ReplicaError> {
        Self::open_restricted(spec, true)
    }

    fn open_restricted(
        spec: ReplicaSpec,
        node_context: bool,
    ) -> Result<SyncularReplica, ReplicaError> {
        let mut lock = spec.path.as_os_str().to_owned();
        lock.push(".pull-only.lock");
        let lock = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(std::path::PathBuf::from(lock))
            .map_err(|error| ReplicaError::Client(format!("the replica's lock: {error}")))?;
        match lock.try_lock() {
            Ok(()) => {}
            Err(std::fs::TryLockError::WouldBlock) => {
                return Err(pull_only_refusal(
                    "another pull-only process holds this replica",
                ))
            }
            Err(std::fs::TryLockError::Error(error)) => {
                return Err(ReplicaError::Client(format!("the replica's lock: {error}")))
            }
        }
        Self::open_with(
            spec,
            Some(PullOnly {
                _lock: lock,
                node_context,
            }),
        )
    }

    /// Open a replica guarded by a live, generation-checked
    /// [`UnitExclusionPolicy`] that reconciles persisted (explicit and
    /// window-held, completed and pending) unit registrations BEFORE any
    /// network pull runs and aborts any round whose consent generation changes.
    ///
    /// # Errors
    ///
    /// As [`SyncularReplica::open`].
    pub fn open_with_exclusion_policy(
        spec: ReplicaSpec,
        policy: Arc<dyn UnitExclusionPolicy>,
    ) -> Result<SyncularReplica, ReplicaError> {
        Self::open_with_policy(spec, None, Some(policy), true)
    }

    fn open_with(
        spec: ReplicaSpec,
        pull_only: Option<PullOnly>,
    ) -> Result<SyncularReplica, ReplicaError> {
        Self::open_with_policy(spec, pull_only, None, true)
    }

    /// `goes`: the network may be used at once. Else nothing leaves before
    /// [`SyncularReplica::let_go`].
    fn open_with_policy(
        spec: ReplicaSpec,
        pull_only: Option<PullOnly>,
        exclusion_policy: Option<Arc<dyn UnitExclusionPolicy>>,
        goes: bool,
    ) -> Result<SyncularReplica, ReplicaError> {
        let only_pull = pull_only.is_some();
        let path = spec
            .path
            .to_str()
            .ok_or_else(|| ReplicaError::Client("the replica's path is not UTF-8".to_owned()))?
            .to_owned();
        let (commands, inbox) = mpsc::channel::<Command>();
        let (ready, opened) = mpsc::sync_channel(1);
        let wake = commands.clone();
        let gate = Arc::new(AtomicBool::new(goes));
        let owner_gate = Arc::clone(&gate);
        let stopped = Arc::new(AtomicBool::new(false));
        let owner_stopped = Arc::clone(&stopped);
        let remote = match (&spec.link, &spec.client_id) {
            (Some(link), Some(client_id)) => {
                let (config, origin) = link_config(link)?;
                Some(Remote {
                    config,
                    origin,
                    store: link.store.clone(),
                    client_id: client_id.clone(),
                })
            }
            _ => None,
        };
        let owner_policy = exclusion_policy.clone();
        let thread = std::thread::Builder::new()
            .name(format!("hq-{}", spec.database))
            .spawn(move || {
                let opened = Owner::open_with_policy(&spec, owner_gate, wake, owner_policy)
                    .and_then(|mut owner| {
                        if only_pull {
                            owner.admit_pull_only()?;
                            let _ = owner.client.drain_change_batches();
                            let gen_now = owner.source_write_gen.load(Ordering::Acquire);
                            if gen_now.is_multiple_of(2) {
                                owner.absorbed_write_gen.store(gen_now, Ordering::Release);
                            }
                        }
                        Ok(owner)
                    });
                match opened {
                    Ok(owner) => {
                        struct CloseOnDrop(Arc<Behind>);
                        impl Drop for CloseOnDrop {
                            fn drop(&mut self) {
                                self.0.closes();
                            }
                        }
                        let _close = CloseOnDrop(Arc::clone(&owner.arrears));
                        let _ = ready.send(Ok((
                            owner.state.subscribe(),
                            Arc::clone(&owner.arrears),
                            Arc::clone(&owner.source_write_gen),
                            Arc::clone(&owner.absorbed_write_gen),
                            Arc::clone(&owner.kg_gen),
                            Arc::clone(&owner.files_gen),
                            Arc::clone(&owner.upload_refusals),
                            Arc::clone(&owner.superseded_waiting),
                            Arc::clone(&owner.behind),
                            Arc::clone(&owner.closing),
                        )));
                        owner.run(inbox);
                        // `run` ends in `stop`; a fault unwinds past this.
                        owner_stopped.store(true, Ordering::SeqCst);
                    }
                    Err(error) => {
                        let _ = ready.send(Err(error));
                    }
                }
            })
            .map_err(|error| ReplicaError::Client(format!("owner thread: {error}")))?;
        let (
            state,
            arrears,
            source_write_gen,
            absorbed_write_gen,
            kg_gen,
            files_gen,
            upload_refusals,
            superseded_waiting,
            behind,
            closing,
        ) = opened.recv().map_err(|_| ReplicaError::Closed)??;
        Ok(SyncularReplica {
            commands,
            gate,
            closing,
            thread: Mutex::new(Some(thread)),
            stopped,
            reader: ReaderPool::new(path),
            state,
            arrears,
            source_write_gen,
            absorbed_write_gen,
            kg_gen,
            files_gen,
            remote,
            upload_refusals,
            superseded_waiting,
            behind,
            pull_only,
            exclusion_policy,
        })
    }

    fn ask<T>(&self, command: impl FnOnce(Reply<T>) -> Command) -> Result<T, ReplicaError> {
        let (reply, answer) = mpsc::sync_channel(1);
        self.commands
            .send(command(reply))
            .map_err(|_| ReplicaError::Closed)?;
        answer.recv().map_err(|_| ReplicaError::Closed)?
    }

    /// Whether `commit_id` was set aside in advance: its refusal, should one
    /// arrive, never stands.
    fn superseded_in_advance(&self, commit_id: &str) -> bool {
        self.superseded_waiting
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .contains_key(commit_id)
    }

    /// Test seam (`owner-fault`): the owner commits `ops`, answers, then
    /// panics before it publishes again, as a fault after a write would.
    #[cfg(feature = "owner-fault")]
    pub fn write_then_fault(&self, ops: Vec<RowOp>) -> Result<String, ReplicaError> {
        let ops = ops.into_iter().map(mutation).collect();
        self.ask(|reply| Command::WriteThenFault(ops, reply))
    }
}

/// The code the client gives an answer it could not decode or validate.
const UNREADABLE: &str = "client.invalid_host_response";

/// What a failed command means, by how far it got ([`Reach`], from the
/// gate): never sent is the client's own refusal (or a closed network); a
/// refused credential (`401`/`403`) is the server's refusal, made before
/// the command ran; sent with no answer back, or with an answer that says
/// nothing about the command (unreadable, another status, a redirect), is
/// [`ReplicaError::Unheard`] — the server may have made it, whatever the
/// client's `retryable` says, and only the same request id or its outcome
/// settles it; an operation answer the server gave is its refusal.
fn command_error(error: RemoteClientError, reached: Option<Reach>) -> ReplicaError {
    match reached {
        None if error.code == CLOSED => ReplicaError::Closed,
        None => ReplicaError::Client(error.to_string()),
        Some(Reach::Refused) => ReplicaError::Remote {
            code: CREDENTIAL_REFUSED.to_owned(),
            message: error.message,
            retryable: false,
        },
        Some(Reach::Lost | Reach::Unusable) => ReplicaError::Unheard {
            code: error.code,
            message: error.message,
            retryable: error.retryable,
        },
        Some(Reach::Read) if error.code == UNREADABLE => ReplicaError::Unheard {
            code: error.code,
            message: error.message,
            retryable: error.retryable,
        },
        Some(Reach::Read) => ReplicaError::Remote {
            code: error.code,
            message: error.message,
            retryable: error.retryable,
        },
    }
}

/// What a failed query means, by how far it got ([`Reach`], from the gate):
/// never sent is the client's own refusal (or a closed network); sent with
/// no answer back ([`Reach::Lost`]) is [`ReplicaError::Unheard`], the only
/// outcome that means the server could not be reached; whatever the server
/// answered is never that. A refused credential (`401`/`403`) is the
/// server's refusal ([`ReplicaError::Remote`]), as is an operation answer
/// refusing the query; an answer keeper cannot use (unreadable, another
/// status, a redirect, too large) is the client's refusal, not an outage.
/// A query changes nothing, so unlike a command no answer leaves anything
/// to resolve.
fn query_error(error: RemoteClientError, reached: Option<Reach>) -> ReplicaError {
    match reached {
        None if error.code == CLOSED => ReplicaError::Closed,
        None | Some(Reach::Unusable) => ReplicaError::Client(error.to_string()),
        Some(Reach::Lost) => ReplicaError::Unheard {
            code: error.code,
            message: error.message,
            retryable: error.retryable,
        },
        Some(Reach::Refused) => ReplicaError::Remote {
            code: CREDENTIAL_REFUSED.to_owned(),
            message: error.message,
            retryable: false,
        },
        Some(Reach::Read) if error.code == UNREADABLE => ReplicaError::Client(error.to_string()),
        Some(Reach::Read) => ReplicaError::Remote {
            code: error.code,
            message: error.message,
            retryable: error.retryable,
        },
    }
}

/// A command answered `rejected`: definite, whatever its results say. The
/// first result naming a `code` gives the code and message; none gives
/// `operation.rejected` and the results as they came.
fn rejection(results: Vec<Value>) -> ReplicaError {
    let refusal = results.iter().find_map(|result| {
        let code = result.get("code").and_then(Value::as_str)?;
        let message = result
            .get("message")
            .and_then(Value::as_str)
            .unwrap_or(code);
        Some((code.to_owned(), message.to_owned()))
    });
    let (code, message) = refusal.unwrap_or_else(|| {
        (
            "operation.rejected".to_owned(),
            Value::from(results).to_string(),
        )
    });
    ReplicaError::Rejected { code, message }
}

impl Replica for SyncularReplica {
    fn mutate(&self, ops: Vec<RowOp>) -> Result<String, ReplicaError> {
        self.mutate_superseding(ops, Vec::new())
    }

    fn query_covered(
        &self,
        sql: &str,
        params: &[Value],
        base: &WindowBase,
        units: &[String],
    ) -> Result<Covered, ReplicaError> {
        let coverage = [WindowCoverage {
            base: window_base(base),
            units: units.to_vec(),
        }];
        let snapshot = self
            .reader
            .with_reader(|reader| reader.query_snapshot(sql, params, &coverage))?
            .map_err(|failure| ReplicaError::Client(failure.to_string()))?;
        let incomplete = snapshot
            .coverage
            .pending
            .into_iter()
            .chain(snapshot.coverage.missing)
            .map(|unit| unit.unit)
            .collect();
        Ok((snapshot.rows, incomplete))
    }

    fn query(&self, sql: &str, params: &[Value]) -> Result<Vec<Map<String, Value>>, ReplicaError> {
        self.query_at(sql, params).map(|(rows, _)| rows)
    }

    fn query_at(&self, sql: &str, params: &[Value]) -> Result<keeper_ports::RowsAt, ReplicaError> {
        self.reader
            .with_reader(|reader| reader.query_snapshot(sql, params, &[]))?
            .map(|snapshot| (snapshot.rows, Some(snapshot.revision)))
            .map_err(|failure| ReplicaError::Client(failure.to_string()))
    }

    fn graph_table_generations(&self) -> Option<(u64, u64)> {
        let w1 = self.source_write_gen.load(Ordering::Acquire);
        if !w1.is_multiple_of(2) {
            return None;
        }
        if self.absorbed_write_gen.load(Ordering::Acquire) != w1 {
            return None;
        }
        let kg = self.kg_gen.load(Ordering::Acquire);
        let files = self.files_gen.load(Ordering::Acquire);
        if self.source_write_gen.load(Ordering::Acquire) != w1 {
            return None;
        }
        Some((kg, files))
    }

    fn subscribe(&self, unit: Unit) -> Result<(), ReplicaError> {
        if self.stopped.load(Ordering::SeqCst) {
            return Err(ReplicaError::Closed);
        }
        let mut touches_managed = false;
        if let Some(policy) = &self.exclusion_policy {
            let excluded = policy.excluded_scope_keys();
            if unit
                .scopes
                .keys()
                .any(|key| excluded.iter().any(|ex| ex == key))
            {
                return Err(ReplicaError::Client(
                    "unit is excluded by the current consent policy".to_owned(),
                ));
            }
            let managed = policy.managed_scope_keys();
            touches_managed = unit
                .scopes
                .keys()
                .any(|key| managed.contains(&key.as_str()));
        }
        // Fast-path already-active explicit units via the non-blocking WAL reader
        // pool so cold-start foreground callers never block behind an in-flight
        // HTTP sync round on the owner thread.
        if !touches_managed
            && !unit.scopes.is_empty()
            && !unit.scopes.values().any(|value| value == "*")
        {
            if let Ok(rows) = self.query(ACTIVE_EXPLICIT_UNITS, &[]) {
                let already_active = rows.iter().any(|row| {
                    json_column::<std::collections::BTreeMap<String, String>>(row, "scopes")
                        .is_ok_and(|scopes| scopes == unit.scopes)
                });
                if already_active {
                    return Ok(());
                }
            }
        }
        self.ask(|reply| Command::Subscribe(unit, reply))
    }

    fn unsubscribe(&self, unit: Unit) -> Result<(), ReplicaError> {
        self.ask(|reply| Command::Unsubscribe(unit, reply))
    }

    fn set_window(&self, base: &WindowBase, units: &[String]) -> Result<(), ReplicaError> {
        if self.stopped.load(Ordering::SeqCst) {
            return Err(ReplicaError::Closed);
        }
        let mut touches_managed = false;
        if let Some(policy) = &self.exclusion_policy {
            let excluded = policy.excluded_scope_keys();
            if !units.is_empty()
                && (excluded.iter().any(|ex| ex == &base.variable)
                    || base
                        .fixed_scopes
                        .keys()
                        .any(|key| excluded.iter().any(|ex| ex == key)))
            {
                return Err(ReplicaError::Client(
                    "window is excluded by the current consent policy".to_owned(),
                ));
            }
            let managed = policy.managed_scope_keys();
            touches_managed = managed.contains(&base.variable.as_str())
                || base
                    .fixed_scopes
                    .keys()
                    .any(|key| managed.contains(&key.as_str()));
        }
        if !touches_managed {
            let mut desired: Vec<String> = units.to_vec();
            desired.sort();
            desired.dedup();
            if !desired.is_empty() {
                if let Ok(current) = self.window_state(base) {
                    if current.units == desired {
                        return Ok(());
                    }
                }
            }
        }
        let (base, units) = (base.clone(), units.to_vec());
        self.ask(|reply| Command::SetWindow(base, units, reply))
    }

    fn window_state(&self, base: &WindowBase) -> Result<WindowState, ReplicaError> {
        if self.stopped.load(Ordering::SeqCst) {
            return Err(ReplicaError::Closed);
        }
        let base_key = window_base_key_str(base);
        let rows = self.query(WINDOW_STATE_UNITS, &[Value::from(base_key)])?;
        let mut units = Vec::with_capacity(rows.len());
        let mut pending = Vec::new();
        for row in rows {
            let Some(unit) = row.get("unit").and_then(Value::as_str) else {
                continue;
            };
            let status = row.get("status").and_then(Value::as_str);
            let cursor = row.get("cursor").and_then(Value::as_i64);
            let bootstrap_state = row.get("bootstrap_state").and_then(Value::as_str);
            if status != Some("active")
                || cursor.is_some_and(|c| c < 0 || bootstrap_state.is_some())
            {
                pending.push(unit.to_owned());
            }
            units.push(unit.to_owned());
        }
        Ok(WindowState { units, pending })
    }

    fn set_presence(&self, scope_key: &str, doc: Option<Value>) -> Result<(), ReplicaError> {
        self.ask(|reply| Command::SetPresence {
            scope_key: scope_key.to_owned(),
            doc,
            reply,
        })
    }

    fn presence(&self, scope_key: &str) -> Result<Vec<Peer>, ReplicaError> {
        self.ask(|reply| Command::Presence(scope_key.to_owned(), reply))
    }

    fn commit_with_blobs(
        &self,
        blobs: Vec<BlobBody>,
        ops: Vec<RowOp>,
    ) -> Result<String, ReplicaError> {
        let ops = ops.into_iter().map(mutation).collect();
        self.ask(|reply| Command::Commit(blobs, ops, reply))
    }

    fn commit_with_blobs_superseding(
        &self,
        blobs: Vec<BlobBody>,
        ops: Vec<RowOp>,
        earlier: Vec<String>,
    ) -> Result<String, ReplicaError> {
        let ops = ops.into_iter().map(mutation).collect();
        self.ask(|reply| Command::CommitSuperseding(blobs, ops, earlier, reply))
    }

    fn fetch_blob(&self, blob: &str) -> Result<Vec<u8>, ReplicaError> {
        self.ask(|reply| Command::Fetch(blob.to_owned(), reply))
    }

    fn cached_blob(&self, blob: &str) -> Result<Vec<u8>, ReplicaError> {
        self.ask(|reply| Command::CachedBlob(blob.to_owned(), reply))
    }

    fn delivery(&self, commit_id: &str) -> Result<Delivery, ReplicaError> {
        let delivery = self
            .reader
            .with_reader(|reader| reader.commit_delivery(commit_id))?
            .map_err(|failure| ReplicaError::Client(failure.to_string()))?;
        Ok(match delivery {
            CommitDelivery::Pending { .. } => Delivery::Pending,
            CommitDelivery::Unknown { .. } => Delivery::Unknown,
            CommitDelivery::Known { outcome, .. } => match outcome.status {
                CommitOutcomeStatus::Applied | CommitOutcomeStatus::Cached => Delivery::Applied,
                CommitOutcomeStatus::Conflict => Delivery::Refused(Rejection::new(
                    CONFLICT,
                    "Someone changed this first; keeper shows what the server holds now.",
                )),
                CommitOutcomeStatus::Rejected => Delivery::Refused(
                    outcome
                        .results
                        .iter()
                        .find_map(|result| match result {
                            CommitOperationOutcome::Error { rejection } => Some(Rejection::new(
                                rejection.code.clone(),
                                rejection.message.clone(),
                            )),
                            _ => None,
                        })
                        .unwrap_or_else(|| {
                            Rejection::new("sync.rejected", "The server refused this.")
                        }),
                ),
            },
        })
    }

    fn row_writes(
        &self,
        table: &str,
        row_id: &str,
        field: Option<&str>,
    ) -> Result<RowWrites, ReplicaError> {
        let params = [
            Value::from(table),
            Value::from(row_id),
            field.map(Value::from).unwrap_or(Value::Null),
        ];
        let pending = self
            .query(ROW_PENDING, &params)?
            .iter()
            .filter_map(|row| row.get("commit_id").and_then(Value::as_str))
            .map(str::to_owned)
            .collect();
        let mut refused = Vec::new();
        for row in self.query(ROW_REFUSED, &params)? {
            let Some(commit_id) = row.get("commit_id").and_then(Value::as_str) else {
                continue;
            };
            if self.superseded_in_advance(commit_id) {
                continue;
            }
            if let Delivery::Refused(rejection) = self.delivery(commit_id)? {
                refused.push(Refusal {
                    commit_id: commit_id.to_owned(),
                    rejection,
                });
            }
        }
        Ok(RowWrites { pending, refused })
    }

    fn served_row(&self, table: &str, row_id: &str) -> Result<Option<ServedRow>, ReplicaError> {
        // A name of the contract, so it can stand in the query.
        declared_variables(table)?;
        let params = [Value::from(table), Value::from(row_id)];
        let sent = self.query(ROW_WAITING_OUTBOX, &params)?;
        let taken = self.query(ROW_WAITING_TAKEN, &params)?;
        // syncular-client keeps what the server sent beside what a query sees.
        let rows = self.query(
            &format!(
                "SELECT *, _syncular_version AS served_version \
                 FROM \"_syncular_base_{table}\" WHERE id = ?1"
            ),
            &[Value::from(row_id)],
        )?;
        let Some(mut values) = rows.into_iter().next() else {
            return Ok(None);
        };
        let version = values
            .remove("served_version")
            .and_then(|version| version.as_i64());
        let mut waiting = Vec::new();
        for row in taken.iter().chain(&sent) {
            let mut operation = json_column::<Map<String, Value>>(row, "operation")?;
            let commit = row.get("commit_id").and_then(Value::as_str);
            if let (Some(commit), Some(Value::Object(written))) =
                (commit, operation.remove("values"))
            {
                waiting.push((commit.to_owned(), written));
            }
        }
        Ok(Some(ServedRow {
            values,
            version,
            waiting,
        }))
    }

    fn served_version(&self, table: &str, row_id: &str) -> Result<Option<i64>, ReplicaError> {
        declared_variables(table)?;
        let rows = self.query(
            &format!(
                "SELECT _syncular_version AS served_version \
                 FROM \"_syncular_base_{table}\" WHERE id = ?1"
            ),
            &[Value::from(row_id)],
        )?;
        let version = rows.first().and_then(|row| row.get("served_version"));
        Ok(version.and_then(Value::as_i64))
    }

    fn row_unheard(&self, table: &str, row_id: &str) -> Result<Vec<String>, ReplicaError> {
        Ok(self
            .query(ROW_UNHEARD, &[Value::from(table), Value::from(row_id)])?
            .iter()
            .filter_map(|row| row.get("commit_id").and_then(Value::as_str))
            .map(str::to_owned)
            .collect())
    }

    fn awaited(&self, unit: &Unit) -> Result<bool, ReplicaError> {
        for row in self.query(AWAITED_UNITS, &[])? {
            let scopes = json_column::<std::collections::BTreeMap<String, String>>(&row, "scopes")?;
            if scopes == unit.scopes {
                return Ok(true);
            }
        }
        Ok(false)
    }

    fn granted(&self, table: &str, variable: &str) -> Result<Vec<String>, ReplicaError> {
        let declared = declared_variables(table)?;
        let mut granted = BTreeSet::new();
        for row in self.query(PULLED_UNITS, &[])? {
            let scopes = json_column::<std::collections::BTreeMap<String, String>>(&row, "scopes")?;
            if !scopes.keys().all(|held| declared.contains(held)) {
                continue;
            }
            let echo = json_column::<Option<Vec<Value>>>(&row, "echo")?.unwrap_or_default();
            let fenced = echo
                .iter()
                .find(|record| record.get("table").and_then(Value::as_str) == Some(table));
            if fenced
                .and_then(|record| record.get("status"))
                .and_then(Value::as_str)
                == Some("revoked")
            {
                continue;
            }
            match scopes.get(variable) {
                Some(value) => {
                    granted.insert(value.clone());
                }
                None => granted.extend(
                    fenced
                        .and_then(|record| record.pointer(&format!("/scopes/{variable}")))
                        .and_then(Value::as_array)
                        .into_iter()
                        .flatten()
                        .filter_map(|value| value.as_str().map(str::to_owned)),
                ),
            }
        }
        Ok(granted.into_iter().collect())
    }

    fn revoked_units(&self, base: &WindowBase) -> Result<Vec<String>, ReplicaError> {
        let mut revoked = Vec::new();
        for row in self.query(REVOKED_WINDOW_UNITS, &[])? {
            let Some(value) = row.get("unit").and_then(Value::as_str) else {
                continue;
            };
            let scopes = json_column::<std::collections::BTreeMap<String, String>>(&row, "scopes")?;
            if scopes == base.unit(value).scopes {
                revoked.push(value.to_owned());
            }
        }
        Ok(revoked)
    }

    fn refused_commits(&self, table: &str) -> Result<Vec<RefusedCommit>, ReplicaError> {
        let mut refused = Vec::new();
        for row in self.query(TABLE_REFUSED, &[Value::from(table)])? {
            let Some(commit_id) = row.get("commit_id").and_then(Value::as_str) else {
                continue;
            };
            if self.superseded_in_advance(commit_id) {
                continue;
            }
            let Delivery::Refused(rejection) = self.delivery(commit_id)? else {
                continue;
            };
            let operations = match row.get("operations") {
                Some(Value::String(raw)) => serde_json::from_str(raw).unwrap_or(Value::Null),
                Some(other) => other.clone(),
                None => Value::Null,
            };
            let rows = operations
                .as_array()
                .map(|operations| {
                    operations
                        .iter()
                        .filter_map(|operation| {
                            let table = operation.get("table")?.as_str()?.to_owned();
                            let values = operation.get("values")?.as_object()?.clone();
                            Some((table, values))
                        })
                        .collect()
                })
                .unwrap_or_default();
            refused.push(RefusedCommit {
                commit_id: commit_id.to_owned(),
                rejection,
                rows,
            });
        }
        Ok(refused)
    }

    fn upload_refusals(&self) -> Vec<UploadRefusal> {
        self.upload_refusals
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    fn is_behind(&self) -> bool {
        self.behind.load(Ordering::SeqCst)
    }

    fn blob_cache_bytes(&self) -> Result<u64, ReplicaError> {
        self.ask(Command::CacheBytes)
    }

    fn mutate_superseding(
        &self,
        ops: Vec<RowOp>,
        earlier: Vec<String>,
    ) -> Result<String, ReplicaError> {
        let ops = ops.into_iter().map(mutation).collect();
        self.ask(|reply| Command::Mutate(ops, earlier, reply))
    }

    fn remote_query(
        &self,
        operation_id: &str,
        params: Value,
    ) -> Result<Vec<Map<String, Value>>, ReplicaError> {
        let Some(remote) = &self.remote else {
            return Err(ReplicaError::NotSyncing);
        };
        if !self.gate.load(Ordering::SeqCst) {
            return Err(ReplicaError::NotSyncing);
        }
        let mut transport = GatedTransport {
            inner: HostTransport::from_config(&remote.config).map_err(ReplicaError::Client)?,
            open: Arc::clone(&self.gate),
            consent_guard: None,
            origin: Some(remote.origin.clone()),
            store: remote.store.clone(),
            reached: None,
            refused_uploads: Vec::new(),
            pull_only: self.pull_only.is_some(),
        };
        let client = SyncRemoteClient::for_operations(remote.client_id.clone())
            .map_err(|error| ReplicaError::Client(error.to_string()))?;
        let answer =
            client.query::<_, Value, Map<String, Value>>(&mut transport, operation_id, &params);
        transport.inner.shutdown();
        Ok(answer
            .map_err(|error| query_error(error, transport.reached))?
            .rows)
    }

    fn remote_command(
        &self,
        operation_id: &str,
        request_id: &str,
        params: Value,
    ) -> Result<keeper_ports::CommandResult, ReplicaError> {
        if let Some(restricted) = &self.pull_only {
            if !restricted.node_context
                || !matches!(
                    operation_id,
                    "context.memory_propose" | "context.replica_propose"
                )
            {
                return Err(pull_only_refusal("it sends no command"));
            }
        }
        let Some(remote) = &self.remote else {
            return Err(ReplicaError::NotSyncing);
        };
        if !self.gate.load(Ordering::SeqCst) {
            return Err(ReplicaError::NotSyncing);
        }
        let mut transport = GatedTransport {
            inner: HostTransport::from_config(&remote.config).map_err(ReplicaError::Client)?,
            open: Arc::clone(&self.gate),
            consent_guard: None,
            origin: Some(remote.origin.clone()),
            store: remote.store.clone(),
            reached: None,
            refused_uploads: Vec::new(),
            pull_only: self.pull_only.is_some(),
        };
        let client = SyncRemoteClient::for_operations(remote.client_id.clone())
            .map_err(|error| ReplicaError::Client(error.to_string()))?;
        let answer = client.command(&mut transport, operation_id, request_id, &params);
        transport.inner.shutdown();
        let answer = answer.map_err(|error| command_error(error, transport.reached))?;
        // `cached`: this request id was applied before and its first answer
        // is replayed (a retry whose earlier answer was lost) — a success,
        // carrying the first answer's commit.
        let cached = match answer.status.as_str() {
            "applied" => false,
            "cached" => true,
            "rejected" => return Err(rejection(answer.results)),
            // The client admits only the three statuses; an answer naming
            // another says nothing about whether the command ran.
            _ => {
                return Err(ReplicaError::Unheard {
                    code: UNREADABLE.to_owned(),
                    message: "unknown command acknowledgement".to_owned(),
                    retryable: false,
                })
            }
        };
        Ok(keeper_ports::CommandResult {
            request_id: answer.request_id,
            commit_seq: answer.commit_seq,
            cached,
        })
    }

    fn sync_now(&self) {
        let _ = self.commands.send(Command::SyncNow);
    }

    fn caught_up(&self, gives_up: &dyn Fn() -> bool) -> Result<bool, ReplicaError> {
        loop {
            let (reply, answer) = mpsc::sync_channel(1);
            self.commands
                .send(Command::CatchUp(reply))
                .map_err(|_| ReplicaError::Closed)?;
            let told = loop {
                if gives_up() {
                    return Ok(false);
                }
                match answer.recv_timeout(CATCH_UP_LOOK) {
                    Ok(told) => break told,
                    Err(RecvTimeoutError::Timeout) => {}
                    Err(RecvTimeoutError::Disconnected) => return Err(ReplicaError::Closed),
                }
            };
            match told {
                Ok(true) => return Ok(true),
                // It failed, or had more to bring than one round does: the next one goes on, after
                // a moment, as not every failure makes the replica wait by itself.
                Ok(false) => std::thread::sleep(CATCH_UP_LOOK),
                Err(ReplicaError::NotSyncing) => return Ok(false),
                Err(error) => return Err(error),
            }
        }
    }

    fn source_write_gen(&self) -> u64 {
        self.source_write_gen.load(Ordering::SeqCst)
    }

    fn arrears(&self) -> Arrears {
        self.arrears.now()
    }

    fn state(&self) -> ReplicaState {
        *self.state.borrow()
    }

    fn watch(&self) -> watch::Receiver<ReplicaState> {
        self.state.clone()
    }

    fn close(&self) {
        self.closing.store(true, Ordering::SeqCst);
        self.arrears.closes();
        self.gate.store(false, Ordering::SeqCst);
        self.reader.clear();
        let _ = self.commands.send(Command::Stop);
    }

    fn join(&self) -> bool {
        let thread = self.thread.lock().ok().and_then(|mut slot| slot.take());
        if let Some(thread) = thread {
            if thread.join().is_err() {
                tracing::warn!("an agents replica's owner thread panicked");
            }
        }
        self.reader.clear();
        self.stopped.load(Ordering::SeqCst)
    }
}

impl Drop for SyncularReplica {
    fn drop(&mut self) {
        self.close();
    }
}

/// Opens [`SyncularReplica`]s.
pub struct SyncularOpener;

impl SyncularOpener {
    /// Returns an [`Opener`] guarded by a live, generation-checked
    /// [`UnitExclusionPolicy`] that reconciles persisted (explicit and
    /// window-held, completed and pending) unit registrations out of
    /// `_syncular_units` BEFORE the owner thread starts any network pull and
    /// aborts any pull round if consent changes concurrently.
    pub fn with_exclusion_policy(policy: Arc<dyn UnitExclusionPolicy>) -> FilteringSyncularOpener {
        FilteringSyncularOpener {
            policy,
            before_link: None,
        }
    }
}

/// [`Opener`] backed by [`SyncularOpener`] that enforces a live
/// [`UnitExclusionPolicy`] across open and every network round.
pub struct FilteringSyncularOpener {
    policy: Arc<dyn UnitExclusionPolicy>,
    before_link: Option<Arc<dyn BeforeLink>>,
}

impl FilteringSyncularOpener {
    /// Let `host` look at what waits in each linked replica before any request
    /// of it leaves this device ([`BeforeLink`]).
    #[must_use]
    pub fn before_link(mut self, host: Arc<dyn BeforeLink>) -> Self {
        self.before_link = Some(host);
        self
    }
}

impl Opener for FilteringSyncularOpener {
    fn open(&self, spec: ReplicaSpec) -> Result<Arc<dyn Replica>, ReplicaError> {
        if let Some(host) = &self.before_link {
            return before_link::open(spec, Arc::clone(&self.policy), host);
        }
        Ok(Arc::new(SyncularReplica::open_with_exclusion_policy(
            spec,
            Arc::clone(&self.policy),
        )?))
    }

    fn remove(&self, replica: &Path) -> std::io::Result<()> {
        SyncularOpener.remove(replica)
    }
}

impl Opener for SyncularOpener {
    fn open(&self, spec: ReplicaSpec) -> Result<Arc<dyn Replica>, ReplicaError> {
        Ok(Arc::new(SyncularReplica::open(spec)?))
    }

    fn remove(&self, replica: &Path) -> std::io::Result<()> {
        replica_files(replica)
            .iter()
            .try_for_each(|file| match std::fs::remove_file(file) {
                Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error),
                _ => Ok(()),
            })
    }
}

/// Every file a replica at `replica` may have on disk: the client's file
/// (its rows and its cached bodies) with SQLite's side files, and keeper's
/// access log beside it with its own.
fn replica_files(replica: &Path) -> Vec<std::path::PathBuf> {
    let mut files = Vec::new();
    for base in [replica.to_path_buf(), AccessLog::beside(replica)] {
        for suffix in ["-wal", "-shm", "-journal"] {
            let mut side = base.clone().into_os_string();
            side.push(suffix);
            files.push(side.into());
        }
        files.push(base);
    }
    files
}

/// Test-only SSP2 wire framing helpers for driving real HTTP pull and realtime
/// WebSocket delta servers against [`SyncularReplica`].
#[cfg(any(test, feature = "test-support"))]
pub mod test_wire {
    use syncular_client::ssp2::decode::WIRE_VERSION;
    use syncular_client::ssp2::model::{
        Change, Frame, LiveStatus, Message, MsgKind, Op, SubStatus,
    };
    use syncular_client::ssp2::{decode_message, encode_message};

    pub const REALTIME_TAG_DELTA: u8 = syncular_client::realtime_round::REALTIME_TAG_DELTA;
    pub const REALTIME_TAG_ROUND: u8 = syncular_client::realtime_round::REALTIME_TAG_ROUND;

    /// Extract catching-up unit ids from an SSP2 sync request payload.
    pub fn decode_sync_request_progress_ids(request: &[u8]) -> Result<Vec<String>, String> {
        let message = decode_message(request).map_err(|error| format!("{error:?}"))?;
        Ok(message
            .frames
            .into_iter()
            .filter_map(|frame| match frame {
                Frame::Progress { id, .. } => Some(id),
                _ => None,
            })
            .collect())
    }

    /// Encode an SSP2 response completing bootstrap for `progress_ids` and
    /// establishing `log_epoch` and `through_seq` with an active live section.
    pub fn encode_bootstrap_live_response(
        log_epoch: &str,
        progress_ids: &[String],
        through_seq: i64,
    ) -> Result<Vec<u8>, String> {
        let mut frames = vec![Frame::RespHeader {
            required_schema_version: None,
            latest_schema_version: None,
            log_epoch: log_epoch.to_owned(),
            reset_required: false,
        }];
        for id in progress_ids {
            frames.push(Frame::SubStart {
                id: id.clone(),
                status: SubStatus::Active,
                reason_code: String::new(),
                bootstrap: true,
                fenced: Vec::new(),
            });
            frames.push(Frame::SubEnd {
                next_cursor: through_seq,
                bootstrap_state: None,
            });
        }
        frames.push(Frame::LiveStart {
            status: LiveStatus::Active,
            reason_code: String::new(),
        });
        frames.push(Frame::LiveEnd {
            through_seq,
            echo_digest: None,
        });
        Ok(encode_message(&Message {
            wire_version: WIRE_VERSION,
            msg_kind: MsgKind::Response,
            frames,
        }))
    }

    /// Encode an SSP2 live response (usable as either an HTTP pull response or
    /// a realtime binary delta) containing one `Op::Delete` commit.
    pub fn encode_delete_row_response(
        log_epoch: &str,
        commit_seq: i64,
        table: &str,
        row_id: &str,
        row_version: i64,
        scopes: Vec<(String, String)>,
    ) -> Result<Vec<u8>, String> {
        Ok(encode_message(&Message {
            wire_version: WIRE_VERSION,
            msg_kind: MsgKind::Response,
            frames: vec![
                Frame::RespHeader {
                    required_schema_version: None,
                    latest_schema_version: None,
                    log_epoch: log_epoch.to_owned(),
                    reset_required: false,
                },
                Frame::LiveStart {
                    status: LiveStatus::Active,
                    reason_code: String::new(),
                },
                Frame::Commit {
                    commit_seq,
                    created_at_ms: 1,
                    actor_id: "remote-writer".to_owned(),
                    tables: vec![table.to_owned()],
                    changes: vec![Change {
                        table_index: 0,
                        row_id: row_id.to_owned(),
                        op: Op::Delete,
                        row_version,
                        scopes,
                        row: None,
                    }],
                },
                Frame::LiveEnd {
                    through_seq: commit_seq,
                    echo_digest: None,
                },
            ],
        }))
    }

    /// Encode an SSP2 realtime binary delta that commits one `Op::Delete` and
    /// immediately closes with an in-band `Frame::Error`, so the client commits
    /// the applied delete in SQLite and raises `sync_needed` inside the same
    /// `on_realtime_binary` call (forcing `Owner::drive()` straight into a
    /// follow-up round before outer watch publication).
    pub fn encode_delete_row_delta_requiring_sync(
        log_epoch: &str,
        commit_seq: i64,
        table: &str,
        row_id: &str,
        row_version: i64,
        scopes: Vec<(String, String)>,
    ) -> Result<Vec<u8>, String> {
        Ok(encode_message(&Message {
            wire_version: WIRE_VERSION,
            msg_kind: MsgKind::Response,
            frames: vec![
                Frame::RespHeader {
                    required_schema_version: None,
                    latest_schema_version: None,
                    log_epoch: log_epoch.to_owned(),
                    reset_required: false,
                },
                Frame::LiveStart {
                    status: LiveStatus::Active,
                    reason_code: String::new(),
                },
                Frame::Commit {
                    commit_seq,
                    created_at_ms: 1,
                    actor_id: "remote-writer".to_owned(),
                    tables: vec![table.to_owned()],
                    changes: vec![Change {
                        table_index: 0,
                        row_id: row_id.to_owned(),
                        op: Op::Delete,
                        row_version,
                        scopes,
                        row: None,
                    }],
                },
                Frame::Error {
                    code: "sync.transient".to_owned(),
                    message: "follow-up round required".to_owned(),
                    category: "internal".to_owned(),
                    retryable: true,
                    recommended_action: "retryLater".to_owned(),
                    details: None,
                },
            ],
        }))
    }

    /// Encode an empty SSP2 live response at `through_seq`.
    pub fn encode_empty_live_response(
        log_epoch: &str,
        through_seq: i64,
    ) -> Result<Vec<u8>, String> {
        Ok(encode_message(&Message {
            wire_version: WIRE_VERSION,
            msg_kind: MsgKind::Response,
            frames: vec![
                Frame::RespHeader {
                    required_schema_version: None,
                    latest_schema_version: None,
                    log_epoch: log_epoch.to_owned(),
                    reset_required: false,
                },
                Frame::LiveStart {
                    status: LiveStatus::Active,
                    reason_code: String::new(),
                },
                Frame::LiveEnd {
                    through_seq,
                    echo_digest: None,
                },
            ],
        }))
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use keeper_testkit::{
        blob_server, blob_server_answering, bootstrapped, pins, pushed_after, puts, queued,
    };
    use std::io::{Read, Write};
    use std::sync::atomic::AtomicUsize;
    use syncular_client::SyncReport;

    thread_local! {
        /// Where [`interrupt_after`] cuts the next commit on this thread.
        pub(super) static INTERRUPT_AFTER: std::cell::Cell<Option<usize>> =
            const { std::cell::Cell::new(None) };
    }

    fn failed(code: &str, status: Option<u64>) -> SyncOutcome {
        SyncOutcome::Failed {
            error_code: code.to_owned(),
            message: "m".to_owned(),
            details: status.map(|status| json!({ "causeKind": "status", "httpStatus": status })),
            recommended_action: None,
        }
    }

    /// Only a query that left the gate and whose transport failed is an
    /// unreachable server; a closed gate, a local refusal and an unreadable
    /// answer are not, and an answer the server gave is its refusal.
    #[test]
    fn a_failed_query_is_classified_by_how_far_it_got() {
        let error = |code: &str| RemoteClientError {
            code: code.to_owned(),
            message: "m".to_owned(),
            retryable: true,
            details: None,
        };
        assert_eq!(query_error(error(CLOSED), None), ReplicaError::Closed);
        assert!(matches!(
            query_error(error("client.invalid_request"), None),
            ReplicaError::Client(_)
        ));
        assert!(matches!(
            query_error(error("transport.failed"), Some(Reach::Lost)),
            ReplicaError::Unheard { code, .. } if code == "transport.failed"
        ));
        assert!(matches!(
            query_error(error(UNREADABLE), Some(Reach::Read)),
            ReplicaError::Client(_)
        ));
        assert!(matches!(
            query_error(error("kg.forbidden"), Some(Reach::Read)),
            ReplicaError::Remote { code, .. } if code == "kg.forbidden"
        ));
    }

    /// One remote operation against a loopback server that does `serve` with
    /// each accepted connection, on its own thread (`None`: nothing
    /// listens), under `timeout_ms`; the error the real gate, transport and
    /// remote client give, as a query and as a command.
    fn over_socket(
        serve: Option<fn(std::net::TcpStream)>,
        timeout_ms: u64,
    ) -> (ReplicaError, ReplicaError) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("listen");
        let base = format!("http://{}", listener.local_addr().expect("address"));
        // The server answers every connection (a followed redirect opens
        // another) and ends with the test's process.
        match serve {
            Some(serve) => {
                std::thread::spawn(move || {
                    for socket in listener.incoming().flatten() {
                        std::thread::spawn(move || serve(socket));
                    }
                });
            }
            None => drop(listener),
        }
        let transport = || GatedTransport {
            inner: HostTransport::from_config(
                &json!({ "baseUrl": base, "requestTimeoutMs": timeout_ms }),
            )
            .expect("transport"),
            open: Arc::new(AtomicBool::new(true)),
            consent_guard: None,
            origin: Some(url::Url::parse(&base).expect("url").origin()),
            store: keeper_ports::StoreSlot::default(),
            reached: None,
            refused_uploads: Vec::new(),
            pull_only: false,
        };
        let client = SyncRemoteClient::for_operations("c".to_owned()).expect("client");
        let mut query = transport();
        let queried = client
            .query::<_, Value, Map<String, Value>>(&mut query, "graph.read_status", &json!({}))
            .expect_err("no query answer");
        query.inner.shutdown();
        let mut command = transport();
        let commanded = client
            .command(&mut command, "graph.apply", "r-1", &json!({}))
            .expect_err("no command answer");
        command.inner.shutdown();
        (
            query_error(queried, query.reached),
            command_error(commanded, command.reached),
        )
    }

    /// Read the whole request (its head and `Content-Length` bytes of body)
    /// before answering, so that closing never resets a request the client
    /// is still sending.
    fn drain(socket: &mut std::net::TcpStream) {
        let mut seen = Vec::new();
        let mut chunk = [0; 4096];
        let head = loop {
            if let Some(end) = seen.windows(4).position(|w| w == b"\r\n\r\n") {
                break end + 4;
            }
            match socket.read(&mut chunk) {
                Ok(0) | Err(_) => return,
                Ok(n) => seen.extend_from_slice(&chunk[..n]),
            }
        };
        let length = String::from_utf8_lossy(&seen[..head])
            .lines()
            .find_map(|line| {
                let (name, value) = line.split_once(':')?;
                name.eq_ignore_ascii_case("content-length")
                    .then(|| value.trim().parse::<usize>().ok())
                    .flatten()
            })
            .unwrap_or(0);
        let mut body = seen.len() - head;
        while body < length {
            match socket.read(&mut chunk) {
                Ok(0) | Err(_) => return,
                Ok(n) => body += n,
            }
        }
    }

    fn answer<const STATUS: u16>(mut socket: std::net::TcpStream) {
        drain(&mut socket);
        let _ = write!(
            socket,
            "HTTP/1.1 {STATUS} X\r\nLocation: /elsewhere\r\nContent-Length: 0\r\nConnection: close\r\n\r\n"
        );
        let _ = socket.flush();
    }

    /// A `200` status line and the start of a body, then (`STALL`) silence
    /// past the request timeout, or a close.
    fn status_then<const STALL: bool>(mut socket: std::net::TcpStream) {
        drain(&mut socket);
        let _ = write!(
            socket,
            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 100\r\n\r\n{{"
        );
        let _ = socket.flush();
        if STALL {
            std::thread::sleep(std::time::Duration::from_secs(3));
        }
    }

    /// The R2-L1 rule: once a status line came back the request was
    /// answered. A `200` whose body then stalls past the request timeout is
    /// never offline-eligible (a query's `Client`; a command's outcome
    /// lookup); so is one whose body broke off. Only a server that never
    /// sends a status line is unheard (112.1 r2 R2-L1).
    #[test]
    fn a_status_line_then_a_stalled_body_is_answered() {
        for (case, serve) in [
            ("stalled", status_then::<true> as fn(std::net::TcpStream)),
            ("broken off", status_then::<false>),
        ] {
            let (query, command) = over_socket(Some(serve), 500);
            assert!(
                matches!(&query, ReplicaError::Client(_)),
                "query, body {case}: {query:?}"
            );
            assert!(
                matches!(&command, ReplicaError::Unheard { .. }),
                "command, body {case}: {command:?}"
            );
        }
        let silent = |mut socket: std::net::TcpStream| {
            drain(&mut socket);
            std::thread::sleep(std::time::Duration::from_secs(3));
        };
        let (query, _) = over_socket(Some(silent as fn(std::net::TcpStream)), 500);
        assert!(
            matches!(&query, ReplicaError::Unheard { code, .. } if code == "transport.timeout"),
            "no status line: {query:?}"
        );
    }

    /// Whatever the server answered is never an unreachable server (the one
    /// failure that admits an offline read): a refused credential is its
    /// refusal, any other status or a redirect is unusable. Only a request
    /// that went out and got nothing back is unheard. Real sockets, the real
    /// transport and remote client (112.1 r1 BLOCKING-1).
    #[test]
    fn an_answered_operation_is_never_an_unreachable_server() {
        for (status, serve) in [
            (401, answer::<401> as fn(std::net::TcpStream)),
            (403, answer::<403>),
        ] {
            let (query, command) = over_socket(Some(serve), 10_000);
            assert!(
                matches!(
                    &query,
                    ReplicaError::Remote {
                        retryable: false,
                        ..
                    }
                ),
                "query answered {status}: {query:?}"
            );
            assert!(
                matches!(
                    &command,
                    ReplicaError::Remote {
                        retryable: false,
                        ..
                    }
                ),
                "command answered {status}: {command:?}"
            );
        }
        for (status, serve) in [
            (500, answer::<500> as fn(std::net::TcpStream)),
            (404, answer::<404>),
            (302, answer::<302>),
        ] {
            let (query, command) = over_socket(Some(serve), 10_000);
            assert!(
                matches!(&query, ReplicaError::Client(_)),
                "query answered {status}: {query:?}"
            );
            // A command the server answered without saying what became of
            // it may have run: only its own id settles it.
            assert!(
                matches!(&command, ReplicaError::Unheard { .. }),
                "command answered {status}: {command:?}"
            );
        }
        let lost = [
            None,
            Some((|socket| drop(socket)) as fn(std::net::TcpStream)),
            Some(|mut socket: std::net::TcpStream| drain(&mut socket)),
        ];
        for (case, serve) in lost.into_iter().enumerate() {
            let (query, command) = over_socket(serve, 10_000);
            assert!(
                matches!(&query, ReplicaError::Unheard { .. }),
                "lost case {case}: {query:?}"
            );
            assert!(
                matches!(&command, ReplicaError::Unheard { .. }),
                "lost case {case}: {command:?}"
            );
        }
    }

    /// A request the transport refused before sending is never unheard.
    #[test]
    fn a_request_never_sent_is_not_an_outage() {
        let with = |code: &str, details: Value| TransportError {
            code: code.to_owned(),
            message: "m".to_owned(),
            details: Some(details),
        };
        for error in [
            with(
                "transport.request_too_large",
                json!({ "limit": 1, "size": 2 }),
            ),
            with("transport.failed", json!({ "causeKind": "request" })),
            with(
                "transport.timeout",
                json!({ "causeKind": "round_deadline" }),
            ),
            with("transport.failed", json!({ "causeKind": "unknown" })),
            TransportError::new("transport.unavailable", "m"),
        ] {
            assert_eq!(reach(&error), None, "{error:?}");
        }
        assert_eq!(
            reach(&with("transport.response_too_large", json!({ "limit": 1 }))),
            Some(Reach::Unusable)
        );
        assert_eq!(
            reach(&with(
                "transport.failed",
                json!({ "causeKind": "body", "httpStatus": 200 })
            )),
            Some(Reach::Unusable)
        );
    }

    #[test]
    fn a_refused_credential_is_told_apart_from_an_unreachable_server() {
        assert_eq!(
            verdict(&SyncOutcome::Ok(SyncReport::default())),
            RoundVerdict::Answered
        );
        assert_eq!(
            verdict(&failed("transport.failed", Some(401))),
            RoundVerdict::Refused
        );
        assert_eq!(
            verdict(&failed("transport.failed", Some(403))),
            RoundVerdict::Refused
        );
        assert_eq!(
            verdict(&failed("sync.auth_required", None)),
            RoundVerdict::Refused
        );
        assert!(matches!(
            verdict(&failed("transport.failed", Some(502))),
            RoundVerdict::Unreachable(_)
        ));
        assert!(matches!(
            verdict(&failed(CLOSED, None)),
            RoundVerdict::Unreachable(_)
        ));
    }

    #[test]
    fn a_socket_that_will_not_open_backs_off_while_http_rounds_answer() {
        let mut schedule = Schedule::default();
        let mut now = Instant::now();
        let mut waits = Vec::new();
        for _ in 0..7 {
            assert!(schedule.round_due(now, true, false));
            schedule.round_done(&RoundVerdict::Answered, now);
            assert!(
                schedule.socket_due(now),
                "the socket is tried once its wait is over"
            );
            schedule.socket_done(false, now);
            waits.push(schedule.socket.wait(now).as_secs());
            assert!(!schedule.socket_due(now));
            assert_eq!(schedule.link(false), LinkState::Connecting);
            // The owner sleeps no longer than a heartbeat while rounds answer.
            assert_eq!(
                schedule.next_wake(now, false, false),
                Some(HEARTBEAT.min(schedule.socket.wait(now)))
            );
            now += schedule.socket.wait(now);
        }
        assert_eq!(waits, [1, 2, 4, 8, 16, 32, 60]);
        schedule.socket_done(true, now);
        schedule.round_done(&RoundVerdict::Answered, now);
        assert_eq!(schedule.link(true), LinkState::Connected);
        assert_eq!(schedule.socket.failures, 0);
        // Connected WebSocket domains heartbeat every 60s instead of 5s.
        assert_eq!(
            schedule.next_wake(now, false, true),
            Some(CONNECTED_HEARTBEAT)
        );
        assert!(!schedule.round_due(now + HEARTBEAT, false, true));
        assert!(schedule.round_due(now + HEARTBEAT, false, false));
        assert!(schedule.round_due(now + CONNECTED_HEARTBEAT, false, true));
        assert!(schedule.round_due(now + HEARTBEAT, true, true));
    }

    #[test]
    fn an_unreachable_server_backs_off_and_a_refusal_ends_the_schedule() {
        let mut schedule = Schedule::default();
        let now = Instant::now();
        schedule.round_done(&RoundVerdict::Unreachable("x".to_owned()), now);
        schedule.round_done(&RoundVerdict::Unreachable("x".to_owned()), now);
        assert_eq!(schedule.link(false), LinkState::Offline);
        assert!(
            !schedule.round_due(now, true, false),
            "a wanted round waits for the backoff"
        );
        assert!(!schedule.socket_due(now), "no socket while HTTP fails");
        assert_eq!(
            schedule.next_wake(now, true, false),
            Some(Duration::from_secs(2))
        );
        schedule.round_done(&RoundVerdict::Refused, now + Duration::from_secs(2));
        assert_eq!(schedule.link(false), LinkState::Refused);
        assert!(!schedule.round_due(now + MAX_BACKOFF, true, false));
        assert_eq!(schedule.next_wake(now, true, false), None);
    }

    fn gated(open: bool) -> GatedTransport {
        GatedTransport {
            inner: HostTransport::from_config(&json!({})).expect("null transport"),
            open: Arc::new(AtomicBool::new(open)),
            consent_guard: None,
            origin: Some(
                url::Url::parse("https://hq.example.org:8443/alpha")
                    .expect("url")
                    .origin(),
            ),
            store: keeper_ports::StoreSlot::default(),
            reached: None,
            refused_uploads: Vec::new(),
            pull_only: false,
        }
    }

    #[test]
    fn the_gate_refuses_every_request_and_a_url_off_the_servers_origin() {
        let code =
            |result: Result<Vec<u8>, TransportError>| result.map(|_| ()).err().map(|e| e.code);
        let mut open = gated(true);
        // Through the gate: the null transport answers for itself.
        assert_eq!(
            code(open.sync(b"x")).as_deref(),
            Some("transport.unavailable")
        );
        assert_eq!(
            code(open.fetch_blob_url("https://hq.example.org:8443/alpha/blobs/x", None)).as_deref(),
            Some("transport.unavailable")
        );
        for foreign in [
            "https://cdn.example.net/x",
            "https://hq.example.org/alpha/blobs/x",
            "http://hq.example.org:8443/x",
            "not a url",
        ] {
            assert_eq!(
                code(open.fetch_blob_url(foreign, None)).as_deref(),
                Some(crate::transfer::FOREIGN),
                "{foreign}"
            );
            assert_eq!(
                code(open.fetch_url(foreign, 1, &mut |_| {})).as_deref(),
                Some(crate::transfer::FOREIGN)
            );
            assert_eq!(
                open.blob_put_url("sha256:00", foreign, b"x", None)
                    .err()
                    .map(|e| e.code)
                    .as_deref(),
                Some(crate::transfer::FOREIGN)
            );
        }
        let store_url = "http://127.0.0.1:9/files/x";
        open.store
            .set(keeper_ports::StoreOrigin::parse("http://127.0.0.1:9"));
        assert_eq!(
            code(open.fetch_blob_url("https://cdn.example.net/x", None)).as_deref(),
            Some(crate::transfer::FOREIGN)
        );
        assert_eq!(
            open.blob_put_url("sha256:00", "https://cdn.example.net/x", b"x", None)
                .err()
                .map(|e| e.code)
                .as_deref(),
            Some(crate::transfer::FOREIGN)
        );
        let store_get = code(open.fetch_blob_url(store_url, None));
        assert!(store_get.is_some());
        assert_ne!(store_get.as_deref(), Some(crate::transfer::FOREIGN));
        let store_put = open
            .blob_put_url("sha256:00", store_url, b"x", None)
            .err()
            .map(|e| e.code);
        assert!(store_put.is_some());
        assert_ne!(store_put.as_deref(), Some(crate::transfer::FOREIGN));
        assert_eq!(
            code(open.fetch_url(store_url, 1, &mut |_| {})).as_deref(),
            Some(crate::transfer::FOREIGN)
        );
        open.store.set(None);
        assert_eq!(
            code(open.fetch_blob_url(store_url, None)).as_deref(),
            Some(crate::transfer::FOREIGN)
        );
        assert_eq!(
            open.blob_put_url("sha256:00", store_url, b"x", None)
                .err()
                .map(|e| e.code)
                .as_deref(),
            Some(crate::transfer::FOREIGN)
        );
        let mut closed = gated(false);
        assert_eq!(code(closed.sync(b"x")).as_deref(), Some(CLOSED));
        assert_eq!(code(closed.realtime_sync(b"x")).as_deref(), Some(CLOSED));
        assert_eq!(
            code(closed.fetch_blob_url("https://hq.example.org:8443/x", None)).as_deref(),
            Some(CLOSED)
        );
        assert_eq!(
            closed
                .blob_download("sha256:00", None)
                .err()
                .map(|e| e.code)
                .as_deref(),
            Some(CLOSED)
        );
        assert_eq!(
            closed
                .realtime_connect("c")
                .err()
                .map(|e| e.code)
                .as_deref(),
            Some(CLOSED)
        );
    }

    fn message(id: &str) -> RowOp {
        let Value::Object(values) = json!({
            "id": id,
            "session_id": "local.1",
            "page_key": "local.1/2026-10",
            "role": "person",
            "body": "hello",
            "created_at_ms": 1_792_000_000_000_i64,
            "author_actor": "",
            "author_client": "",
        }) else {
            unreachable!("a literal object");
        };
        RowOp::Upsert {
            table: "messages".to_owned(),
            values,
            base_version: None,
        }
    }

    fn wait_until(replica: &SyncularReplica, what: &str, ok: impl Fn(&ReplicaState) -> bool) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !ok(&replica.state()) && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(ok(&replica.state()), "{what}: {:?}", replica.state());
    }

    fn local(path: std::path::PathBuf) -> ReplicaSpec {
        ReplicaSpec {
            database: "local".to_owned(),
            path,
            client_id: None,
            link: None,
            units: Vec::new(),
            watch_presence: None,
        }
    }

    #[test]
    fn a_write_with_no_server_waits_in_the_replicas_outbox_across_a_restart() {
        let dir = tempfile::tempdir().expect("tempdir");
        let spec = local(dir.path().join("local.sqlite"));
        let replica = SyncularReplica::open(spec.clone()).expect("opens");
        assert_eq!(replica.state().link, LinkState::Local);
        replica.mutate(vec![message("m-1")]).expect("commits");
        replica.mutate(vec![message("m-2")]).expect("commits");
        wait_until(&replica, "two commits wait", |s| s.outbox == 2);
        let rows = replica
            .query("SELECT id, body FROM messages ORDER BY id", &[])
            .expect("reads");
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0]["body"], "hello");
        replica.close();
        replica.join();
        drop(replica);

        let again = SyncularReplica::open(spec).expect("reopens");
        wait_until(&again, "the outbox survived", |s| s.outbox == 2);
        assert_eq!(again.state().link, LinkState::Local);
        assert!(matches!(
            again.set_presence("page:x", None),
            Err(ReplicaError::NotSyncing)
        ));
    }

    #[test]
    fn the_directorys_presence_is_known_only_once_an_ask_finds_the_key_registered() {
        let mut gate = PresenceGate::watching(Some("dir:alpha".to_owned()));
        // The socket is connected and nothing is asked yet: not known.
        assert!(!gate.ready());
        // Round 1 ran; the key is not registered yet: the server refuses the
        // leave on it before it answers the never-held key.
        let (key, probe) = gate.due(1, "ana.dev").expect("an ask");
        assert_eq!(key, "dir:alpha");
        gate.refused("dir:alpha", 1);
        gate.refused(&probe, 1);
        assert!(
            !gate.ready(),
            "refused: the peers on the key may not be here"
        );
        assert_eq!(
            gate.due(1, "ana.dev"),
            None,
            "asked again only after a round"
        );
        // After round 2 the key is registered: the answer comes alone.
        let (_, probe) = gate.due(2, "ana.dev").expect("a second ask");
        gate.refused("page:other", 2);
        assert!(!gate.ready(), "another key's refusal says nothing");
        gate.refused(&probe, 2);
        assert!(gate.ready());
        assert_eq!(gate.due(3, "ana.dev"), None, "known: nothing more to ask");
        // A new socket knows nothing yet, and asks at once.
        gate.reset();
        assert!(!gate.ready());
        assert!(gate.due(0, "ana.dev").is_some());
        // An ask that could not be sent is due again at once.
        gate.unasked();
        assert!(gate.due(0, "ana.dev").is_some());
        // A replica that watches no key never asks, and never knows.
        let mut none = PresenceGate::watching(None);
        assert_eq!(none.due(5, "ana.dev"), None);
        assert!(!none.ready());
    }

    #[test]
    fn a_presence_refusal_frame_names_its_key() {
        assert_eq!(
            refused_presence(
                r#"{"event":"presence","data":{"scopeKey":"probe:a:1","error":"presence.forbidden","timestamp":1}}"#
            )
            .as_deref(),
            Some("probe:a:1")
        );
        assert_eq!(
            refused_presence(
                r#"{"event":"presence","data":{"scopeKey":"dir:alpha","kind":"join","actorId":"nixie","clientId":"n.e","doc":{"error":1}}}"#
            ),
            None,
            "a join whose document says error is no refusal"
        );
        assert_eq!(refused_presence(r#"{"event":"hello","data":{}}"#), None);
    }

    /// The server's end of the realtime sockets a replica opens, in order.
    /// The first answers a round only with a join of `nixie.electra` on
    /// `dir:alpha` and then dies; every later one has no peer on the key and
    /// answers the presence asks as keeper-hq does: a leave on the registered
    /// key silently, one on a never-held key with a refusal.
    fn realtime_server() -> u16 {
        use tungstenite::Message;
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("binds");
        let port = listener.local_addr().expect("addr").port();
        std::thread::spawn(move || {
            let mut sockets = 0;
            for stream in listener.incoming() {
                let Ok(stream) = stream else { return };
                let Ok(mut socket) = tungstenite::accept(stream) else {
                    continue;
                };
                sockets += 1;
                while let Ok(message) = socket.read() {
                    match message {
                        Message::Binary(_) if sockets == 1 => {
                            let join = r#"{"event":"presence","data":{"scopeKey":"dir:alpha","kind":"join","actorId":"nixie","clientId":"nixie.electra","doc":{"name":"electra"}}}"#;
                            let _ = socket.send(Message::Text(join.into()));
                            let _ = socket.close(None);
                            while socket.read().is_ok() {}
                            break;
                        }
                        Message::Text(text) if sockets > 1 => {
                            let ask: Value = serde_json::from_str(&text).expect("a presence ask");
                            let key = ask["data"]["scopeKey"].as_str().expect("a key");
                            if key.starts_with("probe:") {
                                let refusal = json!({ "event": "presence", "data": {
                                    "scopeKey": key, "error": "presence.forbidden", "timestamp": 1,
                                }});
                                let _ = socket.send(Message::Text(refusal.to_string().into()));
                            }
                        }
                        _ => {}
                    }
                }
            }
        });
        port
    }

    #[test]
    fn a_join_the_last_socket_left_queued_never_reaches_the_next_sockets_peers() {
        let port = realtime_server();
        let dir = tempfile::tempdir().expect("tempdir");
        let (wake, woken) = mpsc::channel();
        let mut owner = Owner::open(
            &linked(dir.path(), port),
            Arc::new(AtomicBool::new(true)),
            wake,
        )
        .expect("opens");
        owner.new_socket().expect("the first socket");
        // A round on it: the server's answer is a join, and then the socket
        // dies. The join was queued after the drive's last drain.
        owner.round();
        assert_ne!(owner.client.realtime_state(), RealtimeState::Connected);
        assert!(
            woken.try_iter().count() > 0,
            "the dying socket queued a frame"
        );
        // nixie.electra stops, and the next socket's snapshot has no peer.
        owner.new_socket().expect("the next socket");
        owner.ask_presence();
        woken
            .recv_timeout(Duration::from_secs(10))
            .expect("the ask is answered");
        owner.take_frames();
        assert!(owner.gate.ready(), "the new socket's ask completed");
        assert_eq!(
            owner.client.presence("dir:alpha").len(),
            0,
            "a peer of the last socket is shown on this one"
        );
        owner.stop();
    }

    fn prefs_row(id: &str) -> RowOp {
        let Value::Object(values) = json!({
            "id": id, "person_actor": "ana", "agent_actor": "nixie",
            "default_client": "nixie.electra", "fallback": "[]", "updated_at_ms": 1,
            "author_actor": "ana", "author_client": "ana.dev",
        }) else {
            unreachable!("a literal object");
        };
        RowOp::Upsert {
            table: "instance_prefs".to_owned(),
            values,
            base_version: None,
        }
    }

    /// Record, as a round would, the server refusing commit `commit` that
    /// wrote `instance_prefs` row `row_id`.
    fn journal_refusal(path: &std::path::Path, commit: &str, row_id: &str, code: &str) {
        use syncular_client::api::{CommitOperation, RejectionRecord};
        let operations = vec![CommitOperation {
            table: "instance_prefs".to_owned(),
            row_id: row_id.to_owned(),
            op: "upsert".to_owned(),
            base_version: None,
            values: json!({ "id": row_id, "default_client": "nixie.electra" })
                .as_object()
                .cloned(),
            insert: false,
        }];
        let results = vec![CommitOperationOutcome::Error {
            rejection: RejectionRecord {
                client_commit_id: commit.to_owned(),
                op_index: 0,
                code: code.to_owned(),
                message: "not yours".to_owned(),
                retryable: false,
                details: None,
                operation: None,
            },
        }];
        let conn = rusqlite::Connection::open(path).expect("opens");
        conn.busy_timeout(Duration::from_secs(5)).expect("timeout");
        conn.execute(
            "INSERT INTO _syncular_commit_outcomes(client_commit_id, status, recorded_at_ms, \
             results_json, operations_json) VALUES (?1, 'rejected', 1, ?2, ?3)",
            rusqlite::params![
                commit,
                serde_json::to_string(&results).expect("results"),
                serde_json::to_string(&operations).expect("operations")
            ],
        )
        .expect("records");
    }

    /// `sync.commit_expired`: the server pruned the result of a commit this
    /// replica resent below its acknowledged watermark. syncular-client
    /// journals it rejected and takes it out of the outbox (its own
    /// `commits_carry_the_outbox_sequence_and_commit_expired_is_a_rejection`);
    /// keeper shows it as a refusal with that code, never as a reset: the
    /// replica keeps its client id, and nothing calls `reset_client_id`.
    #[test]
    fn an_expired_commit_is_a_refusal_and_the_replica_keeps_its_client_id() {
        let dir = tempfile::tempdir().expect("tempdir");
        let spec = local(dir.path().join("local.sqlite"));
        let replica = SyncularReplica::open(spec.clone()).expect("opens");
        let written = replica
            .mutate(vec![prefs_row("ana/nixie")])
            .expect("commits");
        replica.close();
        replica.join();
        drop(replica);
        let client_id = || -> String {
            let conn = rusqlite::Connection::open(&spec.path).expect("opens");
            conn.query_row(
                "SELECT value FROM _syncular_meta WHERE key = 'clientId'",
                [],
                |row| row.get(0),
            )
            .expect("a client id")
        };
        let before = client_id();
        // What the client does with the server's answer, in the file.
        rusqlite::Connection::open(&spec.path)
            .expect("opens")
            .execute(
                "DELETE FROM _syncular_outbox WHERE commit_id = ?1",
                [&written],
            )
            .expect("leaves the outbox");
        journal_refusal(&spec.path, &written, "ana/nixie", "sync.commit_expired");

        let again = SyncularReplica::open(spec.clone()).expect("reopens");
        match again.delivery(&written).expect("reads") {
            Delivery::Refused(rejection) => assert_eq!(rejection.code, "sync.commit_expired"),
            other => panic!("an expired commit read as {other:?}"),
        }
        let writes = again
            .row_writes("instance_prefs", "ana/nixie", None)
            .expect("reads");
        assert!(writes.pending.is_empty(), "{writes:?}");
        assert_eq!(writes.refused.len(), 1, "{writes:?}");
        assert_eq!(writes.refused[0].commit_id, written);
        assert_eq!(writes.refused[0].rejection.code, "sync.commit_expired");
        again.close();
        again.join();
        drop(again);
        assert_eq!(client_id(), before, "no reset");
    }

    #[test]
    fn what_a_row_still_owes_and_was_refused_is_read_from_the_file_across_a_restart() {
        let dir = tempfile::tempdir().expect("tempdir");
        let spec = local(dir.path().join("local.sqlite"));
        let replica = SyncularReplica::open(spec.clone()).expect("opens");
        assert_eq!(
            replica
                .row_writes("instance_prefs", "ana/nixie", None)
                .expect("reads"),
            RowWrites::default(),
            "never written"
        );
        let written = replica
            .mutate(vec![prefs_row("ana/nixie")])
            .expect("commits");
        let owed = replica
            .row_writes("instance_prefs", "ana/nixie", None)
            .expect("reads");
        assert!(owed.pending == std::slice::from_ref(&written) && owed.refused.is_empty());
        assert_eq!(
            replica
                .row_writes("instance_prefs", "kuba/nixie", None)
                .expect("reads"),
            RowWrites::default(),
            "another person's row"
        );
        replica.close();
        replica.join();
        drop(replica);

        // A new process: nothing of the last one but the file.
        let again = SyncularReplica::open(spec.clone()).expect("reopens");
        assert_eq!(
            again
                .row_writes("instance_prefs", "ana/nixie", None)
                .expect("reads")
                .pending,
            std::slice::from_ref(&written),
            "the outbox survived"
        );
        journal_refusal(&spec.path, "c-old", "ana/nixie", "hq.v9.person_actor");
        journal_refusal(&spec.path, "c-other", "kuba/nixie", "hq.v9.person_actor");
        let writes = again
            .row_writes("instance_prefs", "ana/nixie", None)
            .expect("reads");
        assert_eq!(writes.refused.len(), 1);
        assert_eq!(writes.refused[0].commit_id, "c-old");
        assert_eq!(writes.refused[0].rejection.code, "hq.v9.person_actor");
        // Written again: the refusal is set aside, durably.
        again
            .mutate_superseding(vec![prefs_row("ana/nixie")], vec!["c-old".to_owned()])
            .expect("supersedes");
        assert!(again
            .row_writes("instance_prefs", "ana/nixie", None)
            .expect("reads")
            .refused
            .is_empty());
        again.close();
        again.join();
        drop(again);
        let third = SyncularReplica::open(spec).expect("reopens");
        let writes = third
            .row_writes("instance_prefs", "ana/nixie", None)
            .expect("reads");
        assert!(writes.refused.is_empty(), "set aside across a restart");
        assert_eq!(
            third
                .row_writes("instance_prefs", "kuba/nixie", None)
                .expect("reads")
                .refused
                .len(),
            1,
            "another row's refusal stands"
        );
    }

    /// R10916-05: the step that writes a commit sets the earlier ones aside
    /// before it ends. The owner may run a round right after any step, and
    /// that round may journal the refusal of an earlier commit still on the
    /// wire; it must find that commit already set aside, never stand it
    /// beside the newer write for a round.
    #[test]
    fn the_step_that_writes_a_commit_sets_the_earlier_ones_aside_before_any_round() {
        let dir = tempfile::tempdir().expect("tempdir");
        let spec = local(dir.path().join("alpha.sqlite"));
        let (wake, _woken) = mpsc::channel();
        let mut owner = Owner::open(&spec, Arc::new(AtomicBool::new(false)), wake).expect("opens");
        let older: String = ask(&mut owner, |reply| {
            Command::Mutate(vec![mutation(prefs_row("ana/nixie"))], Vec::new(), reply)
        });
        let newer: String = ask(&mut owner, |reply| {
            Command::Mutate(
                vec![mutation(prefs_row("ana/nixie"))],
                vec![older.clone()],
                reply,
            )
        });
        // Nothing else has run on the owner: what the readers consult, and
        // the file beside the replica, already hold the set-aside.
        assert_eq!(
            owner.superseded_waiting.lock().expect("held").get(&older),
            Some(&newer),
            "the older commit is not set aside when its step ends"
        );
        assert_eq!(
            owner
                .cache
                .log
                .superseded_waiting()
                .expect("side file")
                .get(&older),
            Some(&newer)
        );
        // The next round: the older commit is refused and leaves the outbox.
        refused_by_a_round(&spec.path, &older);
        owner.settle_superseded();
        let outcome = outcome_of(&owner.client, &older)
            .expect("reads")
            .expect("journalled");
        assert!(!stands(&outcome), "the older refusal stands: {outcome:?}");
        assert!(owner.superseded_waiting.lock().expect("held").is_empty());
        owner.stop();
    }

    /// A commit with blobs sets earlier commits aside in its own step too
    /// (121.1): a settings value over the inline bound is written that way,
    /// and the row's earlier refusal must not stand beside it.
    #[test]
    fn a_commit_with_blobs_sets_the_earlier_ones_aside_in_its_step() {
        let dir = tempfile::tempdir().expect("tempdir");
        let spec = local(dir.path().join("alpha.sqlite"));
        let (wake, _woken) = mpsc::channel();
        let mut owner = Owner::open(&spec, Arc::new(AtomicBool::new(false)), wake).expect("opens");
        let older: String = ask(&mut owner, |reply| {
            Command::Mutate(vec![mutation(prefs_row("ana/nixie"))], Vec::new(), reply)
        });
        let bytes = [7u8; 32];
        let newer: String = ask(&mut owner, |reply| {
            Command::CommitSuperseding(
                vec![body(&bytes)],
                vec![mutation(message("m-1")), attachment("a-1", "m-1", &bytes)],
                vec![older.clone()],
                reply,
            )
        });
        assert_eq!(
            owner.superseded_waiting.lock().expect("held").get(&older),
            Some(&newer),
            "the older commit is not set aside when the blob commit's step ends"
        );
        refused_by_a_round(&spec.path, &older);
        owner.settle_superseded();
        let outcome = outcome_of(&owner.client, &older)
            .expect("reads")
            .expect("journalled");
        assert!(!stands(&outcome), "the older refusal stands: {outcome:?}");
        owner.stop();
    }

    /// What a round does to waiting commit `commit` of `instance_prefs` row
    /// `ana/nixie` that the server refuses: journals the refusal, and the
    /// commit leaves the outbox.
    fn refused_by_a_round(path: &std::path::Path, commit: &str) {
        journal_refusal(path, commit, "ana/nixie", "hq.v3.not_member");
        rusqlite::Connection::open(path)
            .expect("opens")
            .execute(
                "DELETE FROM _syncular_outbox WHERE commit_id = ?1",
                [commit],
            )
            .expect("leaves the outbox");
    }

    /// The owner may run a round after any command, so
    /// [`Replica::mutate_superseding`] must hand it the commit and its
    /// set-aside as one: here the owner is driven a command at a time, and a
    /// round after the first finds the older commit already set aside.
    #[test]
    fn the_replica_hands_its_owner_a_commit_and_its_set_aside_as_one_command() {
        let dir = tempfile::tempdir().expect("tempdir");
        let spec = local(dir.path().join("alpha.sqlite"));
        let (wake, _woken) = mpsc::channel();
        let mut owner = Owner::open(&spec, Arc::new(AtomicBool::new(false)), wake).expect("opens");
        let older: String = ask(&mut owner, |reply| {
            Command::Mutate(vec![mutation(prefs_row("ana/nixie"))], Vec::new(), reply)
        });
        // The replica's half, over a channel whose owner is this test.
        let (commands, inbox) = mpsc::channel();
        let replica = Arc::new(SyncularReplica {
            commands,
            gate: Arc::new(AtomicBool::new(true)),
            closing: Arc::new(AtomicBool::new(false)),
            thread: Mutex::new(None),
            stopped: Arc::new(AtomicBool::new(false)),
            reader: ReaderPool::new(spec.path.to_str().expect("UTF-8 path")),
            state: owner.state.subscribe(),
            arrears: Arc::clone(&owner.arrears),
            source_write_gen: Arc::clone(&owner.source_write_gen),
            absorbed_write_gen: Arc::clone(&owner.absorbed_write_gen),
            kg_gen: Arc::clone(&owner.kg_gen),
            files_gen: Arc::clone(&owner.files_gen),
            remote: None,
            upload_refusals: Arc::clone(&owner.upload_refusals),
            superseded_waiting: Arc::clone(&owner.superseded_waiting),
            behind: Arc::clone(&owner.behind),
            pull_only: None,
            exclusion_policy: None,
        });
        let writer = {
            let (replica, older) = (Arc::clone(&replica), older.clone());
            std::thread::spawn(move || {
                replica.mutate_superseding(vec![prefs_row("ana/nixie")], vec![older])
            })
        };
        let first = inbox
            .recv_timeout(Duration::from_secs(10))
            .expect("a command");
        assert!(owner.handle(first));
        refused_by_a_round(&spec.path, &older);
        let refused = replica
            .row_writes("instance_prefs", "ana/nixie", None)
            .expect("reads")
            .refused;
        // Whatever else the writer asks, it is answered.
        while !writer.is_finished() {
            if let Ok(command) = inbox.recv_timeout(Duration::from_millis(50)) {
                assert!(owner.handle(command));
            }
        }
        writer.join().expect("writer").expect("written");
        assert!(
            refused.is_empty(),
            "a round after the replica's first command found the older refusal standing: {refused:?}"
        );
        owner.stop();
    }

    /// R10916-06: a set-aside the file beside the replica refuses still
    /// holds for the running replica; only a restart loses it.
    #[test]
    fn a_set_aside_the_side_file_refuses_still_holds_in_this_process() {
        let dir = tempfile::tempdir().expect("tempdir");
        let spec = local(dir.path().join("alpha.sqlite"));
        let replica = SyncularReplica::open(spec.clone()).expect("opens");
        let older = replica
            .mutate(vec![prefs_row("ana/nixie")])
            .expect("commits");
        let side = rusqlite::Connection::open(AccessLog::beside(&spec.path)).expect("side file");
        side.execute_batch(
            "CREATE TRIGGER refuse_set_aside BEFORE INSERT ON superseded_waiting \
             BEGIN SELECT RAISE(ABORT, 'database or disk is full'); END;",
        )
        .expect("arms the failure");
        replica
            .mutate_superseding(vec![prefs_row("ana/nixie")], vec![older.clone()])
            .expect("the write itself is made");
        let kept: i64 = side
            .query_row("SELECT count(*) FROM superseded_waiting", [], |row| {
                row.get(0)
            })
            .expect("counts");
        assert_eq!(kept, 0, "the side-file write did not fail");
        refused_by_a_round(&spec.path, &older);
        let refused = replica
            .row_writes("instance_prefs", "ana/nixie", None)
            .expect("reads")
            .refused;
        assert!(
            refused.is_empty(),
            "the older refusal surfaced in the same process: {refused:?}"
        );
        replica.close();
        replica.join();
    }

    #[test]
    fn a_window_and_its_units_persist_with_the_replica() {
        let dir = tempfile::tempdir().expect("tempdir");
        let spec = local(dir.path().join("w.sqlite"));
        let base = WindowBase::along("page");
        let units = vec!["s.1/2026-09".to_owned(), "s.1/2026-10".to_owned()];
        let replica = SyncularReplica::open(spec.clone()).expect("opens");
        replica.set_window(&base, &units).expect("sets");
        assert_eq!(replica.window_state(&base).expect("reads").units, units);
        replica.set_window(&base, &units[1..]).expect("narrows");
        replica.close();
        replica.join();
        drop(replica);
        let again = SyncularReplica::open(spec).expect("reopens");
        let state = again.window_state(&base).expect("reads");
        assert_eq!(state.units, units[1..]);
        assert_eq!(state.pending, units[1..], "never pulled, so not complete");
        let wrong = WindowBase {
            variable: "no_such_variable".to_owned(),
            ..base
        };
        assert!(
            again.set_window(&wrong, &units).is_err(),
            "no table declares that variable"
        );
    }

    /// A server on a local port that answers every request with `status`,
    /// counting the connections it accepts.
    fn server(status: &'static str) -> (u16, Arc<AtomicUsize>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("binds");
        let port = listener.local_addr().expect("addr").port();
        let count = Arc::new(AtomicUsize::new(0));
        let seen = Arc::clone(&count);
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut stream) = stream else { return };
                seen.fetch_add(1, Ordering::SeqCst);
                let mut buf = [0u8; 8192];
                let _ = stream.read(&mut buf);
                let body = r#"{"error":"sync.auth_required"}"#;
                let _ = write!(
                    stream,
                    "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
            }
        });
        (port, count)
    }

    pub(crate) fn linked(dir: &std::path::Path, port: u16) -> ReplicaSpec {
        ReplicaSpec {
            database: "alpha".to_owned(),
            path: dir.join("alpha.sqlite"),
            client_id: Some("ana.1".to_owned()),
            link: Some(keeper_ports::Link {
                base_url: format!("http://127.0.0.1:{port}/alpha"),
                token: "0123456789abcdef".to_owned(),
                store: Default::default(),
            }),
            units: vec![Unit::of("dir", "alpha")],
            watch_presence: Some("dir:alpha".to_owned()),
        }
    }

    #[test]
    fn a_refused_replica_sends_nothing_more_and_still_answers_reads() {
        let (port, connections) = server("401 Unauthorized");
        let dir = tempfile::tempdir().expect("tempdir");
        let replica = SyncularReplica::open(linked(dir.path(), port)).expect("opens");
        wait_until(&replica, "refused", |s| s.link == LinkState::Refused);
        let after_refusal = connections.load(Ordering::SeqCst);
        replica
            .mutate(vec![message("m-1")])
            .expect("commits locally");
        replica.sync_now();
        assert!(replica
            .fetch_blob("sha256:0000000000000000000000000000000000000000000000000000000000000000")
            .is_err());
        assert!(matches!(
            replica.set_presence("page:x", None),
            Err(ReplicaError::NotSyncing)
        ));
        std::thread::sleep(HEARTBEAT + Duration::from_secs(1));
        assert_eq!(
            connections.load(Ordering::SeqCst),
            after_refusal,
            "a refused replica connected"
        );
        assert_eq!(
            replica
                .query("SELECT id FROM messages", &[])
                .expect("reads")
                .len(),
            1
        );
        assert_eq!(replica.state().outbox, 1);
    }

    #[test]
    fn a_closed_replica_joins_and_connects_no_more() {
        let (port, connections) = server("503 Service Unavailable");
        let dir = tempfile::tempdir().expect("tempdir");
        let replica = SyncularReplica::open(linked(dir.path(), port)).expect("opens");
        wait_until(&replica, "offline", |s| s.link == LinkState::Offline);
        replica.close();
        let at_close = connections.load(Ordering::SeqCst);
        replica.sync_now();
        replica.join();
        assert_eq!(replica.state().link, LinkState::Closed);
        std::thread::sleep(Duration::from_secs(3));
        assert_eq!(
            connections.load(Ordering::SeqCst),
            at_close,
            "a closed replica connected"
        );
        // Reads still answer from the file.
        assert!(replica.query("SELECT id FROM messages", &[]).is_ok());
    }

    /// Answers rounds over HTTP and nothing else, each after `hold`; `is_newer`: as to a client too
    /// old for its rows. The number of rounds that were asked for.
    fn rounds_server(is_newer: bool, hold: Duration) -> (u16, Arc<AtomicUsize>) {
        use syncular_client::ssp2::decode::WIRE_VERSION;
        use syncular_client::ssp2::encode_message;
        use syncular_client::ssp2::model::{Frame, Message, MsgKind};
        let begun = Arc::new(AtomicUsize::new(0));
        let count = Arc::clone(&begun);
        let port = answering(move |request| {
            count.fetch_add(1, Ordering::SeqCst);
            std::thread::sleep(hold);
            let units = test_wire::decode_sync_request_progress_ids(request);
            let units = units.unwrap_or_default();
            Some(if is_newer {
                encode_message(&Message {
                    wire_version: WIRE_VERSION,
                    msg_kind: MsgKind::Response,
                    frames: vec![Frame::RespHeader {
                        required_schema_version: Some(9999),
                        latest_schema_version: Some(9999),
                        log_epoch: "epoch-1".to_owned(),
                        reset_required: false,
                    }],
                })
            } else if units.is_empty() {
                test_wire::encode_empty_live_response("epoch-1", 1).expect("nothing new")
            } else {
                test_wire::encode_bootstrap_live_response("epoch-1", &units, 1).expect("the first")
            })
        });
        (port, begun)
    }

    /// A server of rounds over HTTP and of nothing else, which answers each with what `answer` makes of it, or
    /// fails.
    fn answering(answer: impl Fn(&[u8]) -> Option<Vec<u8>> + Send + Sync + 'static) -> u16 {
        let answer = Arc::new(answer);
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("binds");
        let port = listener.local_addr().expect("addr").port();
        let serve = move |mut stream: std::net::TcpStream| {
            let (mut got, mut buf) = (Vec::new(), [0u8; 8192]);
            let mut read = |got: &mut Vec<u8>, stream: &mut std::net::TcpStream| {
                let more = stream.read(&mut buf).unwrap_or(0);
                got.extend_from_slice(&buf[..more]);
                more > 0
            };
            let body = loop {
                if let Some(at) = got.windows(4).position(|four| four == b"\r\n\r\n") {
                    break at + 4;
                }
                if !read(&mut got, &mut stream) {
                    return;
                }
            };
            let head = String::from_utf8_lossy(&got[..body]).to_lowercase();
            let length = head
                .lines()
                .find_map(|line| line.strip_prefix("content-length:")?.trim().parse().ok())
                .unwrap_or(0usize);
            while got.len() < body + length {
                if !read(&mut got, &mut stream) {
                    return;
                }
            }
            let mut say = |status: &str, body: &[u8]| {
                let kind = "application/vnd.syncular.sync.v2";
                let _ = write!(
                    stream,
                    "HTTP/1.1 {status}\r\ncontent-type: {kind}\r\ncontent-length: {}\r\n\
                     connection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(body);
            };
            if !got.starts_with(b"POST") {
                return say("503 No socket here", b"");
            }
            match answer(&got[body..]) {
                Some(told) => say("200 OK", &told),
                None => say("503 Service Unavailable", b""),
            }
        };
        let serve = Arc::new(serve);
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(stream) = stream else { return };
                let serve = Arc::clone(&serve);
                std::thread::spawn(move || serve(stream));
            }
        });
        port
    }

    /// A sign of life or of somebody's presence is no word of rows, however long a round takes.
    #[test]
    fn only_a_frame_that_tells_of_rows_makes_a_copy_wait() {
        let text = |text: &str| tells_of_rows(&Inbound::Text(text.to_owned()));
        assert!(text(r#"{"event":"wake","data":{}}"#));
        assert!(text(r#"{"event":"hello","data":{"requiresSync":true}}"#));
        // A greeting and the scopes say nothing of rows, where they are what they should be.
        let hello = |needs: bool| {
            json!({"event": "hello", "data": {"protocolVersion": 1, "sessionId": "s1",
                "actorId": "ana", "clientId": "ana.1", "cursor": 1, "latestCursor": 1,
                "requiresSync": needs, "timestamp": 1}})
        };
        assert!(!text(&hello(false).to_string()) && text(&hello(true).to_string()));
        assert!(!text(r#"{"event":"scopes","data":{"timestamp":1}}"#));
        assert!(text(r#"{"event":"hello","data":{"requiresSync":false}}"#));
        assert!(text(r#"{"event":"scopes"}"#) && text("cut"));
        assert!(!text(r#"{"event":"heartbeat"}"#));
        assert!(!text(
            r#"{"event":"presence","data":{"scopeKey":"dir:alpha"}}"#
        ));
        assert!(tells_of_rows(&Inbound::Binary(vec![1])));
    }

    /// A server that answers rounds over HTTP and over its socket, and sends `beside`, once, on the
    /// socket just before the answer of a round there. `newest` is how far its log goes.
    struct Beside {
        port: u16,
        newest: Arc<std::sync::atomic::AtomicI64>,
        beside: Arc<Mutex<Option<tungstenite::Message>>>,
        /// It ends the socket behind its next answer.
        ends: Arc<AtomicBool>,
        /// The socket, for what comes at a moment of its own.
        stream: Arc<Mutex<Option<std::net::TcpStream>>>,
        rounds: Arc<AtomicUsize>,
    }

    fn round_up_to(request: &[u8], newest: i64) -> Vec<u8> {
        use syncular_client::ssp2::model::Frame;
        use syncular_client::ssp2::{decode_message, encode_message};
        let units = test_wire::decode_sync_request_progress_ids(request).expect("a round");
        if !units.is_empty() {
            return test_wire::encode_bootstrap_live_response("epoch-1", &units, newest)
                .expect("the first");
        }
        let mut asked = decode_message(request).expect("a round").frames.into_iter();
        let from = asked.find_map(|frame| match frame {
            Frame::PullHeader { cursor, .. } => Some(cursor),
            _ => None,
        });
        let nothing = test_wire::encode_empty_live_response("epoch-1", newest);
        let mut told = decode_message(&nothing.expect("nothing new")).expect("a message");
        let end = told.frames.pop().expect("its end");
        for place in from.expect("a cursor") + 1..=newest {
            let change = decode_message(&deleted_at(place)).expect("a change");
            let commits = change.frames.into_iter();
            told.frames
                .extend(commits.filter(|frame| matches!(frame, Frame::Commit { .. })));
        }
        told.frames.push(end);
        encode_message(&told)
    }

    /// Whether `owner` is behind once it has worked off what it took. The marker that a restart
    /// would read says the same.
    fn is_behind(owner: &Owner, dir: &std::path::Path) -> bool {
        owner.arrears.worked_off(owner.taken, owner.owes());
        let behind = owner.arrears.now().behind;
        let file = rusqlite::Connection::open(dir.join("alpha.sqlite")).expect("opens");
        let marker = "SELECT count(*) FROM _syncular_meta WHERE key = 'keeperArrears'";
        let kept: i64 = file
            .query_row(marker, [], |row| row.get(0))
            .expect("the marker");
        assert_eq!(behind, kept == 1, "kept for a restart");
        behind
    }

    impl Beside {
        fn serve() -> Self {
            use tungstenite::Message as Ws;
            let over_http = Arc::new(std::sync::atomic::AtomicI64::new(1));
            let newest = Arc::clone(&over_http);
            let http =
                answering(move |request| Some(round_up_to(request, newest.load(Ordering::SeqCst))));
            let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("binds");
            let server = Self {
                port: listener.local_addr().expect("addr").port(),
                newest: over_http,
                beside: Arc::default(),
                ends: Arc::default(),
                stream: Arc::default(),
                rounds: Arc::default(),
            };
            let (newest, beside) = (Arc::clone(&server.newest), Arc::clone(&server.beside));
            let (ends, kept) = (Arc::clone(&server.ends), Arc::clone(&server.stream));
            let rounds = Arc::clone(&server.rounds);
            let on_socket = move |stream: std::net::TcpStream| {
                *kept.lock().expect("the socket") = stream.try_clone().ok();
                let Ok(mut ws) = tungstenite::accept(stream) else {
                    return;
                };
                let mut request = syncular_client::MessageStreamScanner::new();
                while let Ok(message) = ws.read() {
                    let Ws::Binary(bytes) = message else { continue };
                    let Some((&test_wire::REALTIME_TAG_ROUND, part)) = bytes.split_first() else {
                        continue;
                    };
                    let Ok(Some(done)) = request.push(part) else {
                        continue;
                    };
                    request = syncular_client::MessageStreamScanner::new();
                    rounds.fetch_add(1, Ordering::SeqCst);
                    let beside = beside.lock().expect("the frame").take();
                    let is_last = ends.load(Ordering::SeqCst);
                    let mut answer = vec![test_wire::REALTIME_TAG_ROUND];
                    answer.extend(round_up_to(&done.message, newest.load(Ordering::SeqCst)));
                    for message in beside.into_iter().chain([Ws::Binary(answer.into())]) {
                        if ws.send(message).is_err() {
                            return;
                        }
                    }
                    if is_last {
                        *kept.lock().expect("the socket") = None;
                        return;
                    }
                }
            };
            let on_socket = Arc::new(on_socket);
            std::thread::spawn(move || {
                for stream in listener.incoming().map_while(Result::ok) {
                    let on_socket = Arc::clone(&on_socket);
                    std::thread::spawn(move || {
                        let mut head = [0u8; 1];
                        let is_get = stream.peek(&mut head).is_ok_and(|_| head == *b"G");
                        if is_get {
                            on_socket(stream);
                            return;
                        }
                        // The rounds before the socket stands.
                        let Ok(to) = std::net::TcpStream::connect(("127.0.0.1", http)) else {
                            return;
                        };
                        let (mut from, mut back) = (stream.try_clone().expect("a copy"), stream);
                        let (mut sink, mut source) = (to.try_clone().expect("a copy"), to);
                        std::thread::spawn(move || std::io::copy(&mut from, &mut sink));
                        let _ = std::io::copy(&mut source, &mut back);
                        let _ = back.shutdown(std::net::Shutdown::Both);
                    });
                }
            });
            server
        }

        /// One round during which `frame` comes: whether the owner is behind at its end, and
        /// whether it still is once it has taken the frame.
        fn round_beside(
            &self,
            owner: &mut Owner,
            dir: &std::path::Path,
            frame: tungstenite::Message,
        ) -> (bool, bool) {
            *self.beside.lock().expect("the frame") = Some(frame);
            owner.round();
            let before = is_behind(owner, dir);
            owner.take_frames();
            (before, is_behind(owner, dir))
        }
    }

    /// A frame that comes while a round runs is waited for only until it is taken: where it brought
    /// all it had, or nothing new, nobody waits for the next heartbeat, and no other round is asked
    /// for. One that was lost is asked for at once.
    #[test]
    fn a_frame_that_comes_during_a_round_is_not_waited_for_longer_than_it_takes() {
        use syncular_client::ssp2::model::Frame;
        use syncular_client::ssp2::{decode_message, encode_message};
        use tungstenite::Message as Ws;
        let dir = tempfile::tempdir().expect("tempdir");
        let server = Beside::serve();
        let (wake, woken) = mpsc::channel();
        let gate = Arc::new(AtomicBool::new(true));
        let mut owner = Owner::open(&linked(dir.path(), server.port), gate, wake).expect("opens");
        owner.round();
        owner.new_socket().expect("a socket");
        owner.round();
        // What the opening itself asks for.
        owner.drive();
        assert!(owner.connected() && !is_behind(&owner, dir.path()));
        let delta = |bytes: &[u8]| {
            let tag = syncular_client::REALTIME_TAG_DELTA;
            Ws::Binary([&[tag], bytes].concat().into())
        };
        let text = |text: &str| Ws::Text(text.to_owned().into());
        let rounds = || server.rounds.load(Ordering::SeqCst);

        let hello = r#"{"event":"hello","data":{"protocolVersion":1,"sessionId":"s1","actorId":"ana","clientId":"ana.1","cursor":1,"latestCursor":1,"requiresSync":false,"timestamp":1}}"#;
        let scopes = r#"{"event":"scopes","data":{"timestamp":2}}"#;
        for told in [hello, scopes] {
            let is_behind = server.round_beside(&mut owner, dir.path(), text(told));
            assert_eq!(is_behind, (false, false), "{told}");
        }

        for (what, place) in [("a change", 2), ("the same one again", 2)] {
            let before = rounds();
            let is_behind = server.round_beside(&mut owner, dir.path(), delta(&deleted_at(place)));
            assert_eq!(is_behind, (true, false), "{what}");
            owner.drive();
            assert_eq!(rounds(), before + 1, "{what}: no other round for it");
            server.newest.store(place, Ordering::SeqCst);
        }

        // Another that comes while the first is applied: seen again once that is taken too.
        *server.beside.lock().expect("the frame") = Some(delta(&deleted_at(3)));
        owner.round();
        let next = [&[syncular_client::REALTIME_TAG_DELTA], &*deleted_at(4)].concat();
        let (arrears, taken) = (Arc::clone(&owner.arrears), owner.taken + 1);
        let (on_its_way, stream) = (Mutex::new(Some(next)), Arc::clone(&server.stream));
        owner.client.set_before_rows(Arc::new(move || {
            arrears.begins();
            let Some(next) = on_its_way.lock().expect("the next").take() else {
                return;
            };
            // As a server sends it: one binary message, not masked.
            let long = u16::try_from(next.len()).expect("short").to_be_bytes();
            let mut stream = stream.lock().expect("the socket");
            let stream = stream.as_mut().expect("a socket");
            stream
                .write_all(&[&[0x82, 126], &long[..], &next[..]].concat())
                .expect("sent");
            let started = Instant::now();
            while !arrears.waits(taken) && started.elapsed() < Duration::from_secs(20) {
                std::thread::sleep(Duration::from_millis(1));
            }
        }));
        owner.take_frames();
        assert_eq!(owner.taken, taken);
        assert!(owner.arrears.waits(taken) && is_behind(&owner, dir.path()));
        owner.take_frames();
        assert!(!is_behind(&owner, dir.path()));
        assert_eq!(place_and_rows(dir.path()).0, "4");
        server.newest.store(4, Ordering::SeqCst);

        // One that cannot be read, of which the middle is lost, or with a part this client does not
        // know, may have told of more: only the next round says.
        let unread = r#"{"event":"sync","data":{"cursor":5,"requiresPull":true}}"#;
        let mut hollow = decode_message(&deleted_at(5)).expect("a change");
        hollow
            .frames
            .retain(|frame| matches!(frame, Frame::RespHeader { .. }));
        let mut strange = decode_message(&deleted_at(4)).expect("a change");
        let start = |frame: &Frame| matches!(frame, Frame::LiveStart { .. });
        let at = strange.frames.iter().position(start).expect("its start") + 1;
        let unknown = Frame::Unknown {
            frame_type: 0x33,
            payload: Vec::new(),
        };
        strange.frames.insert(at, unknown);
        for told in [
            text(unread),
            delta(&encode_message(&hollow)),
            delta(&encode_message(&strange)),
        ] {
            let is_still = server.round_beside(&mut owner, dir.path(), told);
            assert_eq!(is_still, (true, true));
            owner.round();
            assert!(!is_behind(&owner, dir.path()));
        }

        // Cut on its way, or with a change past its own end: what it had comes with the round that
        // is asked for at once.
        let mut past = decode_message(&deleted_at(6)).expect("a change");
        for frame in &mut past.frames {
            if let Frame::LiveEnd { through_seq, .. } = frame {
                *through_seq = 5;
            }
        }
        for (lost, place) in [(b"cut".to_vec(), 5), (encode_message(&past), 6)] {
            *server.beside.lock().expect("the frame") = Some(delta(&lost));
            let before = rounds();
            owner.round();
            server.newest.store(place, Ordering::SeqCst);
            owner.drive();
            assert_eq!(
                rounds(),
                before + 3,
                "it, what it lost, and that this was all"
            );
            assert!(!is_behind(&owner, dir.path()), "the round brought it");
            assert_eq!(place_and_rows(dir.path()).0, place.to_string());
        }

        // The socket ends behind a change, and what else was on its way is lost with it.
        *server.beside.lock().expect("the frame") = Some(delta(&deleted_at(7)));
        server.ends.store(true, Ordering::SeqCst);
        while woken.try_recv().is_ok() {}
        owner.round();
        for what in ["the change", "the end"] {
            assert!(
                woken.recv_timeout(Duration::from_secs(20)).is_ok(),
                "{what}"
            );
        }
        owner.take_frames();
        assert!(!owner.connected() && is_behind(&owner, dir.path()));
    }

    type Asked = Arc<Mutex<Vec<Instant>>>;

    /// A server of rounds that notes when it is asked, and tells `answer` how often it was before.
    fn noting(answer: fn(&[u8], i64) -> Option<Vec<u8>>) -> (u16, Asked) {
        let asked = Asked::default();
        let notes = Arc::clone(&asked);
        let port = answering(move |request| {
            let mut asked = notes.lock().expect("the times");
            asked.push(Instant::now());
            answer(request, i64::try_from(asked.len()).expect("few") - 1)
        });
        (port, asked)
    }

    /// When `replica`, which is behind then, asked its server the first `times` times.
    fn asked_at(replica: &SyncularReplica, asked: &Asked, times: usize) -> Vec<Instant> {
        let started = Instant::now();
        loop {
            let at = asked.lock().expect("the times").clone();
            if at.len() >= times {
                assert!(replica.arrears().behind);
                return at[..times].to_vec();
            }
            assert!(
                started.elapsed() < Duration::from_secs(60),
                "asked {} times",
                at.len()
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn stop(replica: SyncularReplica) {
        replica.close();
        replica.join();
    }

    fn between(at: &[Instant]) -> Duration {
        at[at.len() - 1] - at[0]
    }

    /// What an answered round leaves behind is asked for again after a second, and not at the next
    /// heartbeat, nor without a pause, of a server that always has more.
    #[test]
    fn what_a_round_leaves_behind_is_asked_for_soon_and_not_without_a_pause() {
        asks_for_more(false);
    }

    #[test]
    fn what_a_round_leaves_behind_is_asked_for_soon_where_the_graph_was_withdrawn() {
        asks_for_more(true);
    }

    /// As long as rounds that are cut short bring something, the pause does not grow.
    #[test]
    fn the_pause_grows_only_where_nothing_comes() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (wake, _woken) = mpsc::channel();
        let gate = Arc::new(AtomicBool::new(true));
        let mut owner = Owner::open(&linked(dir.path(), 9), gate, wake).expect("opens");
        owner.client.note_arrears().expect("behind");
        let now = Instant::now();
        let mut pause = |commits_applied| {
            let report = SyncReport {
                commits_applied,
                ..SyncReport::default()
            };
            owner.see_what_is_left_over(&SyncOutcome::BudgetExhausted(report), now);
            owner.left_over.wait(now).as_secs()
        };
        assert_eq!([1, 1, 0, 0, 1].map(&mut pause), [1, 1, 2, 4, 1]);
    }

    fn asks_for_more(is_withdrawn: bool) {
        use syncular_client::ssp2::model::{Frame, SubStatus};
        use syncular_client::ssp2::{decode_message, encode_message};
        // One change more in each answer. A round takes twenty of them.
        fn more(request: &[u8], before: i64) -> Option<Vec<u8>> {
            Some(round_up_to(request, before + 1))
        }
        fn more_without_the_graph(request: &[u8], before: i64) -> Option<Vec<u8>> {
            let units = test_wire::decode_sync_request_progress_ids(request).expect("a round");
            let mut told = decode_message(&round_up_to(request, before + 1)).expect("an answer");
            for frame in &mut told.frames {
                match frame {
                    Frame::SubStart {
                        id,
                        status,
                        reason_code,
                        bootstrap,
                        ..
                    } if units.get(1) == Some(id) => {
                        *status = SubStatus::Revoked;
                        *reason_code = "sync.scope_revoked".to_owned();
                        *bootstrap = false;
                    }
                    _ => {}
                }
            }
            Some(encode_message(&told))
        }
        let (port, asked) = noting(if is_withdrawn {
            more_without_the_graph
        } else {
            more
        });
        let dir = tempfile::tempdir().expect("tempdir");
        let mut spec = linked(dir.path(), port);
        let graph = || Unit::of(keeper_ports::MARKED_BY, "alpha");
        spec.units.extend(is_withdrawn.then(graph));
        let replica = SyncularReplica::open(spec).expect("opens");
        wait_for("the first round", || !replica.arrears().asking);
        // The first round was whole. For the graph alone, which is asked for in its own time, no
        // other follows by itself.
        assert_eq!(replica.arrears().behind, is_withdrawn);
        if is_withdrawn {
            std::thread::sleep(Duration::from_millis(1_500));
        }
        assert_eq!(asked.lock().expect("the times").len(), 1);
        replica.sync_now();
        let at = asked_at(&replica, &asked, 42);
        stop(replica);
        for last in [20, 40] {
            let pause = between(&at[last..last + 2]);
            assert!(pause >= Duration::from_secs(1), "no pause: {at:?}");
        }
        for two in at[1..].windows(2) {
            assert!(between(two) < HEARTBEAT, "not soon: {at:?}");
        }
    }

    /// Where the marker cannot be deleted, and where the server then fails, the pauses grow.
    #[test]
    fn what_a_round_leaves_behind_is_asked_for_ever_later_where_nothing_comes() {
        let second = Duration::from_secs(1);
        // Whole rounds, and the marker does not go.
        let (port, asked) = noting(|request, _| Some(round_up_to(request, 1)));
        let dir = tempfile::tempdir().expect("tempdir");
        let replica = SyncularReplica::open(linked(dir.path(), port)).expect("opens");
        wait_until_whole(&replica);
        stop(replica);
        let db = rusqlite::Connection::open(dir.path().join("alpha.sqlite")).expect("the copy");
        db.execute_batch(
            "INSERT INTO _syncular_meta(key, value) VALUES ('keeperArrears', '1'); \
             CREATE TRIGGER stays BEFORE DELETE ON _syncular_meta WHEN old.key = 'keeperArrears' \
             BEGIN SELECT RAISE(ABORT, 'stays'); END;",
        )
        .expect("a marker that stays");
        drop(db);
        asked.lock().expect("the times").clear();
        let replica = SyncularReplica::open(linked(dir.path(), port)).expect("opens");
        let at = asked_at(&replica, &asked, 3);
        stop(replica);
        assert!(
            between(&at[..2]) >= second && between(&at[1..]) >= 2 * second,
            "{at:?}"
        );
        assert!(
            between(&at[..2]) < HEARTBEAT && between(&at[1..]) < HEARTBEAT,
            "{at:?}"
        );

        // It answers with a failure.
        let (port, asked) = noting(|_, _| None);
        let replica = SyncularReplica::open(linked(dir.path(), port)).expect("opens");
        let at = asked_at(&replica, &asked, 3);
        stop(replica);
        assert!(
            between(&at[..2]) >= second && between(&at[1..]) >= 2 * second,
            "{at:?}"
        );
    }

    fn wait_until_whole(replica: &SyncularReplica) {
        wait_for("a whole copy", || {
            let now = replica.arrears();
            !now.behind && !now.asking
        });
    }

    fn wait_for(what: &str, is_so: impl Fn() -> bool) {
        let started = Instant::now();
        while !is_so() {
            assert!(started.elapsed() < Duration::from_secs(20), "{what}");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    #[test]
    fn a_round_is_whole_only_where_nothing_more_was_to_come() {
        use syncular_client::api::SchemaFloor;
        let done = SyncReport::default();
        let too_old = SyncReport {
            schema_floor: Some(SchemaFloor {
                required_schema_version: Some(9999),
                latest_schema_version: Some(9999),
            }),
            ..SyncReport::default()
        };
        let ended = SyncOutcome::Ok(done.clone());
        assert!(is_whole(&ended, true, false));
        assert!(!is_whole(&ended, false, false), "shut off meanwhile");
        assert!(!is_whole(&ended, true, true), "another consent");
        for outcome in [
            SyncOutcome::Ok(too_old),
            SyncOutcome::BudgetExhausted(done),
            failed("sync.idle_timeout", None),
        ] {
            assert!(!is_whole(&outcome, true, false), "{outcome:?}");
        }
    }

    /// A live change that was not taken in, or the server's word that there is more, is brought by the
    /// next round. Until that one has ended the replica says that it lacks something, also where the
    /// round has to wait, and no longer once it has ended.
    #[test]
    fn a_replica_is_behind_from_what_it_missed_until_a_round_has_brought_it() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (port, begun) = rounds_server(false, Duration::ZERO);
        let (wake, _woken) = mpsc::channel();
        let gate = Arc::new(AtomicBool::new(true));
        let mut owner = Owner::open(&linked(dir.path(), port), gate, wake).expect("opens");
        let there_is_more = r#"{"event":"sync","data":{"cursor":2,"requiresPull":true,"reason":"catchup-required","timestamp":1}}"#;
        let is_behind = |owner: &Owner| owner.behind.load(Ordering::SeqCst);
        assert!(is_behind(&owner), "no round yet");
        owner.round();
        assert!(!is_behind(&owner));
        for (what, frame) in [
            ("a change nobody can read", Inbound::Binary(b"cut".to_vec())),
            ("the server's word", Inbound::Text(there_is_more.to_owned())),
        ] {
            // The server was not reached just now: the next round waits a little.
            owner.schedule.http.fail(Instant::now());
            assert!(owner.handle_inbound_frame(frame), "{what}");
            let rounds = begun.load(Ordering::SeqCst);
            for _ in 0..2 {
                owner.drive();
                assert!(is_behind(&owner), "{what}: it is still to come");
            }
            assert_eq!(begun.load(Ordering::SeqCst), rounds, "{what}: no round");
            owner.schedule.http.reset();
            owner.drive();
            assert!(begun.load(Ordering::SeqCst) > rounds, "{what}: a round");
            for _ in 0..2 {
                assert!(!is_behind(&owner), "{what}: the round has brought it");
                assert!(!owner.client.sync_needed(), "{what}: and needs no other");
                owner.drive();
            }
        }
        owner.stop();
    }

    /// The server answers a client that is too old for its rows, so the link counts as connected, and
    /// brings it nothing more: from the moment it hears so, live or in a round, it lacks something.
    #[test]
    fn a_replica_too_old_for_the_servers_rows_is_behind_although_the_server_answers() {
        use syncular_client::ssp2::decode::WIRE_VERSION;
        use syncular_client::ssp2::encode_message;
        use syncular_client::ssp2::model::{Frame, Message, MsgKind};
        let dir = tempfile::tempdir().expect("tempdir");
        let (port, begun) = rounds_server(false, Duration::ZERO);
        let (wake, _woken) = mpsc::channel();
        let gate = Arc::new(AtomicBool::new(true));
        let mut owner = Owner::open(&linked(dir.path(), port), gate, wake).expect("opens");
        // What the opening asked for is answered, and no round is due.
        owner.round();
        owner.drive();
        let last = owner.schedule.last_round;
        owner.drive();
        assert_eq!(owner.schedule.last_round, last, "no round of its own");
        assert!(!owner.behind.load(Ordering::SeqCst), "a whole round");
        let too_old = encode_message(&Message {
            wire_version: WIRE_VERSION,
            msg_kind: MsgKind::Response,
            frames: vec![Frame::RespHeader {
                required_schema_version: Some(9999),
                latest_schema_version: Some(9999),
                log_epoch: "epoch-1".to_owned(),
                reset_required: false,
            }],
        });
        assert!(owner.handle_inbound_frame(Inbound::Binary(too_old)));
        let rounds = begun.load(Ordering::SeqCst);
        for heard in ["live", "in a round"] {
            let last = owner.schedule.last_round;
            owner.drive();
            assert_eq!(owner.schedule.last_round, last, "{heard}: none is due");
            assert!(owner.behind.load(Ordering::SeqCst), "{heard}");
            assert_eq!(owner.schedule.link(true), LinkState::Connected, "{heard}");
            assert!(!owner.client.sync_needed(), "{heard}: no round would help");
            assert_eq!(begun.load(Ordering::SeqCst), rounds, "{heard}");
            owner.round();
        }
        owner.stop();
    }

    /// A server that answers a round with a schema floor after an earlier whole round leaves the
    /// replica behind although the server still answers, and does not clear a missed live change.
    #[test]
    fn a_round_with_a_schema_floor_after_a_whole_one_leaves_the_replica_behind() {
        use syncular_client::ssp2::decode::WIRE_VERSION;
        use syncular_client::ssp2::encode_message;
        use syncular_client::ssp2::model::{Frame, Message, MsgKind};
        for with_missed in [false, true] {
            let dir = tempfile::tempdir().expect("tempdir");
            let is_newer = Arc::new(AtomicBool::new(false));
            let newer = Arc::clone(&is_newer);
            let begun = Arc::new(AtomicUsize::new(0));
            let count = Arc::clone(&begun);
            let port = answering(move |request| {
                count.fetch_add(1, Ordering::SeqCst);
                let units =
                    test_wire::decode_sync_request_progress_ids(request).unwrap_or_default();
                Some(if newer.load(Ordering::SeqCst) {
                    encode_message(&Message {
                        wire_version: WIRE_VERSION,
                        msg_kind: MsgKind::Response,
                        frames: vec![Frame::RespHeader {
                            required_schema_version: Some(9999),
                            latest_schema_version: Some(9999),
                            log_epoch: "epoch-1".to_owned(),
                            reset_required: false,
                        }],
                    })
                } else if units.is_empty() {
                    test_wire::encode_empty_live_response("epoch-1", 1).expect("nothing new")
                } else {
                    test_wire::encode_bootstrap_live_response("epoch-1", &units, 1)
                        .expect("the first")
                })
            });
            let (wake, _woken) = mpsc::channel();
            let gate = Arc::new(AtomicBool::new(true));
            let mut owner = Owner::open(&linked(dir.path(), port), gate, wake).expect("opens");
            owner.round();
            owner.drive();
            assert!(!owner.behind.load(Ordering::SeqCst), "first round is whole");
            assert!(!owner.missed, "nothing missed after a whole round");

            let before = begun.load(Ordering::SeqCst);
            is_newer.store(true, Ordering::SeqCst);
            if with_missed {
                assert!(owner.handle_inbound_frame(Inbound::Binary(b"cut".to_vec())));
                assert!(owner.missed, "a missed live change before the round");
                owner.drive();
            } else {
                owner.round();
            }
            assert!(
                begun.load(Ordering::SeqCst) > before,
                "the round asked the server (with_missed={with_missed})"
            );
            assert!(
                owner.behind.load(Ordering::SeqCst),
                "behind after schema floor round (with_missed={with_missed})"
            );
            assert_eq!(
                owner.missed, with_missed,
                "a non-whole round does not clear missed"
            );
            assert_eq!(owner.schedule.link(true), LinkState::Connected);
            assert!(owner.client.schema_floor().is_some());
            assert!(!owner.client.sync_needed());

            let rounds = begun.load(Ordering::SeqCst);
            let last = owner.schedule.last_round;
            owner.drive();
            assert!(owner.behind.load(Ordering::SeqCst));
            assert_eq!(owner.missed, with_missed);
            assert_eq!(owner.schedule.last_round, last, "no extra round is due");
            assert_eq!(begun.load(Ordering::SeqCst), rounds);
            owner.stop();
        }
    }

    /// A round that began before the question may have missed what came since: the answer waits for
    /// one that began after it.
    #[test]
    fn a_whole_round_is_one_that_began_after_the_question() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (port, begun) = rounds_server(false, Duration::from_millis(300));
        let replica = SyncularReplica::open(linked(dir.path(), port)).expect("opens");
        for asked in ["while the first one runs", "again", "and again"] {
            let started = Instant::now();
            let is_late = || started.elapsed() > Duration::from_secs(20);
            let before = begun.load(Ordering::SeqCst);
            assert!(replica.caught_up(&is_late).expect(asked), "{asked}");
            assert!(begun.load(Ordering::SeqCst) > before, "{asked}");
            // The next question comes in the middle of a round.
            replica.sync_now();
            std::thread::sleep(Duration::from_millis(40));
        }
    }

    /// To a client too old for the server's rows no round brings them, however often it asks.
    #[test]
    fn a_client_too_old_for_the_servers_rows_does_not_wait_for_them() {
        let dir = tempfile::tempdir().expect("tempdir");
        let (port, begun) = rounds_server(true, Duration::ZERO);
        let replica = SyncularReplica::open(linked(dir.path(), port)).expect("opens");
        let started = Instant::now();
        let is_late = || started.elapsed() > Duration::from_secs(20);
        assert!(!replica.caught_up(&is_late).expect("it says so"));
        assert!(!is_late(), "it hears at once that there will be none");
        assert!(begun.load(Ordering::SeqCst) < 5, "and asks no more");
    }

    /// Whoever waits for a whole round hears at once that there will be none, and waits as long as it
    /// wants to where the server does not answer.
    #[test]
    fn a_wait_for_a_whole_round_ends_where_there_will_be_none() {
        let dir = tempfile::tempdir().expect("tempdir");
        let ever = || false;
        let alone = SyncularReplica::open(local(dir.path().join("alone.sqlite"))).expect("opens");
        assert!(!alone.caught_up(&ever).expect("it has no server"));

        let (port, _) = server("401 Unauthorized");
        let refused = dir.path().join("refused");
        std::fs::create_dir(&refused).expect("a folder");
        let refused = SyncularReplica::open(linked(&refused, port)).expect("opens");
        for asked in ["before or while it is refused", "after that"] {
            assert!(!refused.caught_up(&ever).expect(asked), "{asked}");
        }

        let (port, connections) = server("503 Service Unavailable");
        let replica = SyncularReplica::open(linked(dir.path(), port)).expect("opens");
        let started = Instant::now();
        let is_late = || started.elapsed() > Duration::from_millis(500);
        assert!(!replica.caught_up(&is_late).expect("it gave up"));
        assert!(is_late(), "it waited for as long as it was let");
        assert!(connections.load(Ordering::SeqCst) > 0, "it asked");
        replica.close();
        replica.join();
        assert!(!matches!(replica.caught_up(&ever), Ok(true)));
    }

    #[test]
    fn a_server_that_cannot_be_reached_leaves_reads_and_the_outbox_alone() {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("binds");
        let port = listener.local_addr().expect("addr").port();
        drop(listener);
        let dir = tempfile::tempdir().expect("tempdir");
        let replica = SyncularReplica::open(linked(dir.path(), port)).expect("opens");
        wait_until(&replica, "offline", |s| s.link == LinkState::Offline);
        replica
            .mutate(vec![message("m-1")])
            .expect("commits while offline");
        wait_until(&replica, "one waits", |s| s.outbox == 1);
        let started = Instant::now();
        assert_eq!(
            replica
                .query("SELECT id FROM messages", &[])
                .expect("reads")
                .len(),
            1
        );
        assert!(started.elapsed() < Duration::from_millis(500));
    }

    #[test]
    fn a_refused_upload_is_read_from_its_status_and_nothing_else_is_one() {
        let failed = |status: Option<u64>| {
            let mut error = TransportError::new("transport.failed", "HTTP request failed");
            error.details =
                status.map(|status| json!({ "causeKind": "status", "httpStatus": status }));
            error
        };
        let code = |status: Option<u64>, put: bool| {
            upload_refusal(&failed(status), put).map(|refusal| refusal.code)
        };
        assert_eq!(code(Some(413), false).as_deref(), Some("blob.too_large"));
        assert_eq!(code(Some(413), true).as_deref(), Some("blob.too_large"));
        assert_eq!(code(Some(400), true).as_deref(), Some("blob.hash_mismatch"));
        // A grant's 400 is a bad request, not the bytes; a failed upload
        // that is the network is no refusal.
        assert_eq!(code(Some(400), false), None);
        assert_eq!(code(Some(502), true), None);
        assert_eq!(code(None, true), None);
    }

    fn sha(bytes: &[u8]) -> String {
        super::content_address(bytes)
    }

    /// Put `bytes` in the client's cache as a download would, cached at `at`.
    fn downloaded(path: &std::path::Path, bytes: &[u8], at: i64) -> String {
        let id = sha(bytes);
        let conn = rusqlite::Connection::open(path).expect("opens");
        conn.busy_timeout(Duration::from_secs(5)).expect("timeout");
        conn.execute(
            "INSERT INTO _syncular_blobs(blob_id, bytes, byte_length, media_type, created_at_ms) \
             VALUES (?1, ?2, ?3, NULL, ?4)",
            rusqlite::params![id, bytes, bytes.len() as i64, at],
        )
        .expect("caches");
        id
    }

    fn cached(path: &std::path::Path) -> Vec<String> {
        let conn = rusqlite::Connection::open(path).expect("opens");
        let mut ids: Vec<String> = conn
            .prepare("SELECT blob_id FROM _syncular_blobs")
            .expect("prepares")
            .query_map([], |row| row.get(0))
            .expect("reads")
            .collect::<Result<_, _>>()
            .expect("reads");
        ids.sort();
        ids
    }

    fn ask<T>(owner: &mut Owner, command: impl FnOnce(Reply<T>) -> Command) -> T {
        let (reply, answer) = mpsc::sync_channel(1);
        assert!(owner.handle(command(reply)));
        answer.recv().expect("answered").expect("succeeds")
    }

    #[test]
    fn past_the_cap_the_least_recently_opened_bodies_go_and_never_one_the_outbox_pins() {
        let dir = tempfile::tempdir().expect("tempdir");
        let spec = local(dir.path().join("alpha.sqlite"));
        let (wake, _woken) = mpsc::channel();
        let mut owner = Owner::open(&spec, Arc::new(AtomicBool::new(false)), wake).expect("opens");
        assert_eq!(owner.cache_max, BLOB_CACHE_MAX_BYTES, "the named constant");
        owner.cache_max = 250;
        // Staged here, 100 bytes: pinned until the server takes it.
        let pinned = vec![7u8; 100];
        let _commit: String = ask(&mut owner, |reply| {
            Command::Commit(vec![body(&pinned)], vec![mutation(message("m-1"))], reply)
        });
        assert_eq!(queued(&spec.path), vec![sha(&pinned)]);
        // Three downloads of 80 bytes, cached in this order, long ago.
        let a = downloaded(&spec.path, &[1u8; 80], 1);
        let b = downloaded(&spec.path, &[2u8; 80], 2);
        let c = downloaded(&spec.path, &[3u8; 80], 3);
        // Opening the oldest makes it the most recently used; past the cap
        // (340 > 250) the least recently used unpinned bodies go — b, then
        // c — and the pinned one stays though it is the largest.
        let bytes: Vec<u8> = ask(&mut owner, |reply| Command::Fetch(a.clone(), reply));
        assert_eq!(bytes, vec![1u8; 80], "served from the cache, no server");
        let mut want = vec![sha(&pinned), a.clone()];
        want.sort();
        assert_eq!(cached(&spec.path), want, "{b} and {c} evicted");
        let reported: u64 = ask(&mut owner, Command::CacheBytes);
        assert_eq!(reported, 180, "the client's blob_cache_bytes_approx");

        // Pinned bodies alone past the cap: every unpinned one goes, never
        // the pinned one, and the order survives a relaunch.
        owner.stop();
        drop(owner);
        let (wake, _woken) = mpsc::channel();
        let mut owner =
            Owner::open(&spec, Arc::new(AtomicBool::new(false)), wake).expect("reopens");
        owner.cache_max = 50;
        let d = downloaded(&spec.path, &[4u8; 10], 9_999_999_999_999);
        owner.enforce_cache();
        assert_eq!(
            cached(&spec.path),
            vec![sha(&pinned)],
            "{a} and {d} evicted"
        );
    }

    pub(crate) fn body(bytes: &[u8]) -> BlobBody {
        BlobBody {
            id: sha(bytes),
            bytes: bytes.to_vec(),
            media_type: Some("application/octet-stream".to_owned()),
        }
    }

    /// An `attachments` row of `message` naming `bytes`.
    fn attachment(id: &str, message: &str, bytes: &[u8]) -> Mutation {
        let Value::Object(values) = json!({
            "id": id,
            "session_id": "local.1",
            "message_id": message,
            "blob_ref": format!("{{\"blobId\":\"{}\",\"byteLength\":{}}}", sha(bytes), bytes.len()),
            "name": format!("{id}.bin"),
            "mime": "application/octet-stream",
            "size": bytes.len(),
            "created_at_ms": 1_792_000_000_000_i64,
            "author_actor": "",
            "author_client": "",
        }) else {
            unreachable!("a literal object");
        };
        Mutation::Upsert {
            table: "attachments".to_owned(),
            values,
            base_version: None,
        }
    }

    #[test]
    fn a_blob_and_its_commit_are_one_step_so_a_put_before_the_push_leaves_it_pinned_across_a_relaunch(
    ) {
        let (port, seen) = blob_server(Vec::new());
        let dir = tempfile::tempdir().expect("tempdir");
        let spec = linked(dir.path(), port);
        let open = || {
            let (wake, _woken) = mpsc::channel();
            let mut owner =
                Owner::open(&spec, Arc::new(AtomicBool::new(true)), wake).expect("opens");
            // Cache pressure: every body the outbox does not pin goes.
            owner.cache_max = 1;
            owner
        };
        let mut owner = open();
        bootstrapped(&spec.path);
        let (a, b) = (vec![1u8; 100], vec![2u8; 120]);
        let commit: String = ask(&mut owner, |reply| {
            Command::Commit(
                vec![body(&a), body(&b)],
                vec![
                    mutation(message("m-1")),
                    attachment("a-1", "m-1", &a),
                    attachment("a-2", "m-1", &b),
                ],
                reply,
            )
        });
        let mut want = vec![(commit.clone(), sha(&a)), (commit.clone(), sha(&b))];
        want.sort();
        assert_eq!(pins(&spec.path), want, "the commit pins both at once");

        // The owner's very next round: both PUTs answered, then the push is
        // cut — the server took the bodies, not the message.
        owner.round();
        for blob in [&a, &b] {
            assert_eq!(puts(&seen, &sha(blob), 200), 1, "uploaded before the push");
        }
        assert!(pushed_after(&seen, 0), "the round went on to its push");
        assert!(
            queued(&spec.path).is_empty(),
            "the server acknowledged both"
        );
        assert_eq!(pins(&spec.path), want, "the commit still pins both");
        owner.enforce_cache();
        let mut both = vec![sha(&a), sha(&b)];
        both.sort();
        assert_eq!(cached(&spec.path), both, "no eviction under pressure");

        // A relaunch, still cut off after the uploads.
        owner.stop();
        drop(owner);
        let mut owner = open();
        owner.enforce_cache();
        assert_eq!(cached(&spec.path), both, "kept across the relaunch");
        assert_eq!(pins(&spec.path), want);
        assert_eq!(
            owner.client.status_snapshot().outbox,
            1,
            "the message waits"
        );
        owner.round();
        owner.enforce_cache();
        assert_eq!(
            cached(&spec.path),
            both,
            "the bodies are there to send again"
        );
        assert_eq!(pins(&spec.path), want);
    }

    #[test]
    fn a_commit_that_fails_takes_back_what_it_staged_and_nothing_anything_else_holds() {
        let dir = tempfile::tempdir().expect("tempdir");
        let spec = local(dir.path().join("alpha.sqlite"));
        let (wake, _woken) = mpsc::channel();
        let mut owner = Owner::open(&spec, Arc::new(AtomicBool::new(false)), wake).expect("opens");
        let shared = vec![5u8; 10];
        let commit: String = ask(&mut owner, |reply| {
            Command::Commit(
                vec![body(&shared)],
                vec![mutation(message("m-1")), attachment("a-1", "m-1", &shared)],
                reply,
            )
        });
        let opened = downloaded(&spec.path, &[6u8; 10], 1);
        let fresh = vec![7u8; 10];
        let (reply, answer) = mpsc::sync_channel(1);
        let refused = Mutation::Upsert {
            table: "no_such_table".to_owned(),
            values: Map::from_iter([("id".to_owned(), json!("x"))]),
            base_version: None,
        };
        assert!(owner.handle(Command::Commit(
            vec![body(&shared), body(&[6u8; 10]), body(&fresh)],
            vec![attachment("a-2", "m-2", &fresh), refused],
            reply,
        )));
        assert!(
            answer.recv().expect("answered").is_err(),
            "the commit failed"
        );
        assert_eq!(
            queued(&spec.path),
            vec![sha(&shared)],
            "only what the first commit staged"
        );
        assert_eq!(pins(&spec.path), vec![(commit, sha(&shared))]);
        let mut kept = vec![sha(&shared), opened];
        kept.sort();
        assert_eq!(
            cached(&spec.path),
            kept,
            "the new body went, the cached and the pinned ones stayed"
        );
        assert_eq!(owner.client.status_snapshot().outbox, 1);
    }

    /// R1071K-09: a refusal whose commit no longer waits or stands refused is
    /// dropped as the outcomes move — after a round — without the replica
    /// opening again; one whose commit still waits stays.
    #[test]
    fn an_upload_refusal_made_moot_is_pruned_after_a_round_without_a_reopen() {
        let (port, _seen) = blob_server(Vec::new());
        let dir = tempfile::tempdir().expect("tempdir");
        let spec = linked(dir.path(), port);
        let (wake, _woken) = mpsc::channel();
        let mut owner = Owner::open(&spec, Arc::new(AtomicBool::new(true)), wake).expect("opens");
        bootstrapped(&spec.path);
        let waiting: String = ask(&mut owner, |reply| {
            Command::Mutate(vec![mutation(message("m-1"))], Vec::new(), reply)
        });
        let refusal = |commit: &str| UploadRefusal {
            commit_id: commit.to_owned(),
            blob_id: sha(b"x"),
            rejection: Rejection::new("blob.too_large", "too large"),
            refused_rows: vec!["a-1".to_owned()],
            commit_rows: vec!["m-1".to_owned(), "a-1".to_owned()],
        };
        let held = vec![refusal(&waiting), refusal("accepted-since")];
        owner.cache.log.refuse(&held, 1).expect("kept");
        *owner.upload_refusals.lock().expect("held") = held;

        owner.round();
        let commits = |refusals: &[UploadRefusal]| -> Vec<String> {
            refusals.iter().map(|r| r.commit_id.clone()).collect()
        };
        assert_eq!(
            commits(&owner.upload_refusals.lock().expect("held")),
            vec![waiting.clone()],
            "what the readers see"
        );
        assert_eq!(
            commits(&owner.cache.log.refusals().expect("reads")),
            vec![waiting],
            "what is kept beside the replica"
        );
    }

    /// The agents server refuses an upload with its own error document,
    /// `retryable: false`. syncular-client then takes the commits naming the
    /// blob out of the outbox inside the round and journals them rejected;
    /// the refusal still reaches the readers and the file beside the
    /// replica, tied to that commit, and still stands after a reopen.
    #[test]
    fn an_upload_refused_with_the_servers_own_body_is_still_recorded() {
        let big = vec![3u8; 64];
        let document = json!({
            "code": "blob.too_large",
            "message": "blob exceeds the server's limit",
            "category": "invalid-request",
            "retryable": false,
            "recommendedAction": "fixRequest",
        });
        let (port, seen) = blob_server_answering(vec![(sha(&big), 413, document.to_string())]);
        let dir = tempfile::tempdir().expect("tempdir");
        let spec = linked(dir.path(), port);
        let open = || {
            let (wake, _woken) = mpsc::channel();
            Owner::open(&spec, Arc::new(AtomicBool::new(true)), wake).expect("opens")
        };
        let mut owner = open();
        bootstrapped(&spec.path);
        let commit: String = ask(&mut owner, |reply| {
            Command::Commit(
                vec![body(&big)],
                vec![mutation(message("m-1")), attachment("a-1", "m-1", &big)],
                reply,
            )
        });

        owner.round();
        assert!(
            seen.lock()
                .expect("seen")
                .iter()
                .any(|(_, path, status, _)| *status == 413 && path.contains(&sha(&big))),
            "the server refused the upload"
        );
        assert_eq!(
            owner.client.status_snapshot().outbox,
            0,
            "the client took the commit out of the outbox itself"
        );
        let expect = |refusals: &[UploadRefusal]| {
            assert_eq!(refusals.len(), 1, "{refusals:?}");
            let refusal = &refusals[0];
            assert_eq!(refusal.commit_id, commit);
            assert_eq!(refusal.blob_id, sha(&big));
            assert_eq!(refusal.rejection.code, "blob.too_large");
            assert_eq!(refusal.refused_rows, vec!["a-1".to_owned()]);
            let mut rows = refusal.commit_rows.clone();
            rows.sort();
            assert_eq!(rows, vec!["a-1".to_owned(), "m-1".to_owned()]);
        };
        expect(&owner.upload_refusals.lock().expect("held"));
        expect(&owner.cache.log.refusals().expect("reads"));

        owner.stop();
        drop(owner);
        let owner = open();
        expect(&owner.upload_refusals.lock().expect("held"));
    }

    /// R1071K-07: the process dies after a commit staged its first blobs and
    /// before its message reached the outbox. The next open, before any
    /// round, puts back what the dead commit staged — a blob another message
    /// pins stays queued and pinned for it — so the round that follows
    /// uploads nothing no message names.
    #[test]
    fn a_commit_cut_short_before_its_message_leaves_nothing_to_upload_after_a_relaunch() {
        for cut in [1, 2] {
            let (port, seen) = blob_server(Vec::new());
            let dir = tempfile::tempdir().expect("tempdir");
            let spec = linked(dir.path(), port);
            let open = || {
                let (wake, _woken) = mpsc::channel();
                let mut owner =
                    Owner::open(&spec, Arc::new(AtomicBool::new(true)), wake).expect("opens");
                // Cache pressure: every body the outbox does not pin goes.
                owner.cache_max = 1;
                owner
            };
            let mut owner = open();
            bootstrapped(&spec.path);
            // An earlier message, still waiting, pins `shared`.
            let shared = vec![5u8; 50];
            let first: String = ask(&mut owner, |reply| {
                Command::Commit(
                    vec![body(&shared)],
                    vec![mutation(message("m-1")), attachment("a-1", "m-1", &shared)],
                    reply,
                )
            });
            // The next one attaches a new file, the same bytes again and a
            // third file; the process dies after `cut` of them are staged.
            let (fresh, last) = (vec![6u8; 60], vec![7u8; 70]);
            INTERRUPT_AFTER.with(|at| at.set(Some(cut)));
            let (reply, _answer) = mpsc::sync_channel(1);
            let died = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                owner.handle(Command::Commit(
                    vec![body(&fresh), body(&shared), body(&last)],
                    vec![
                        mutation(message("m-2")),
                        attachment("a-2", "m-2", &fresh),
                        attachment("a-3", "m-2", &shared),
                        attachment("a-4", "m-2", &last),
                    ],
                    reply,
                ))
            }));
            assert!(died.is_err(), "cut {cut}: the process died mid-commit");
            // Nothing of the dead process runs again: no cleanup, no round.
            drop(owner);
            let mut left = vec![sha(&fresh), sha(&shared)];
            left.sort();
            assert_eq!(
                queued(&spec.path),
                left,
                "cut {cut}: the crash left the new file queued with no message"
            );

            let mut owner = open();
            assert_eq!(
                queued(&spec.path),
                vec![sha(&shared)],
                "cut {cut}: reopened, only what a waiting message names is queued"
            );
            assert_eq!(pins(&spec.path), vec![(first.clone(), sha(&shared))]);
            assert_eq!(
                owner.client.status_snapshot().outbox,
                1,
                "cut {cut}: only the first message waits"
            );
            owner.enforce_cache();
            assert_eq!(
                cached(&spec.path),
                vec![sha(&shared)],
                "cut {cut}: the dead commit's body is gone, the pinned one kept under pressure"
            );
            owner.round();
            assert_eq!(
                puts(&seen, &sha(&shared), 200),
                1,
                "cut {cut}: its message's file"
            );
            for orphan in [&fresh, &last] {
                assert_eq!(
                    seen.lock()
                        .expect("seen")
                        .iter()
                        .filter(|(_, path, _, _)| path.contains(&sha(orphan)))
                        .count(),
                    0,
                    "cut {cut}: nothing is uploaded without its message"
                );
            }
        }
    }

    /// R1071K-10: a Send fails after staging a new file, and putting the
    /// file back fails too (keeper's own connection to the replica cannot
    /// write). While that lasts, driving the owner runs no round and the
    /// record stays; once storage recovers, the same owner — not opened
    /// again, no other commit — puts the file back on its next wake before
    /// any round, so the failed Send's file is never uploaded, and the
    /// waiting message's file goes as before.
    #[test]
    fn a_failed_send_whose_clean_up_failed_uploads_nothing_of_it_once_storage_recovers() {
        let (port, seen) = blob_server(Vec::new());
        let dir = tempfile::tempdir().expect("tempdir");
        let spec = linked(dir.path(), port);
        let (wake, _woken) = mpsc::channel();
        let mut owner = Owner::open(&spec, Arc::new(AtomicBool::new(true)), wake).expect("opens");
        bootstrapped(&spec.path);
        // An unrelated message, committed and waiting, pins `kept`.
        let kept = vec![5u8; 50];
        let first: String = ask(&mut owner, |reply| {
            Command::Commit(
                vec![body(&kept)],
                vec![mutation(message("m-1")), attachment("a-1", "m-1", &kept)],
                reply,
            )
        });

        // The storage fault: keeper's connection to the replica cannot write.
        let fault = |owner: &Owner, on: bool| {
            let pragma = if on { "ON" } else { "OFF" };
            owner
                .cache
                .bodies
                .execute_batch(&format!("PRAGMA query_only = {pragma}"))
                .expect("the fault is set");
        };
        fault(&owner, true);
        // The Send stages a new file; the rest of its commit fails, and so
        // does putting the file back.
        let fresh = vec![6u8; 60];
        let refused = Mutation::Upsert {
            table: "no_such_table".to_owned(),
            values: Map::from_iter([("id".to_owned(), json!("x"))]),
            base_version: None,
        };
        let (reply, answer) = mpsc::sync_channel(1);
        assert!(owner.handle(Command::Commit(
            vec![body(&fresh)],
            vec![attachment("a-2", "m-2", &fresh), refused],
            reply,
        )));
        assert!(answer.recv().expect("answered").is_err(), "the Send failed");
        let mut left = vec![sha(&fresh), sha(&kept)];
        left.sort();
        assert_eq!(
            queued(&spec.path),
            left,
            "the failed clean-up left the new file queued with no message"
        );
        let recorded = |owner: &Owner| {
            owner
                .cache
                .log
                .unfinished_commit()
                .expect("reads")
                .into_iter()
                .map(|blob| blob.blob_id)
                .collect::<Vec<_>>()
        };
        assert_eq!(recorded(&owner), vec![sha(&fresh)], "its record is kept");

        // While the fault stands, a wake runs no round and keeps the record.
        owner.drive();
        assert_eq!(
            seen.lock().expect("seen").len(),
            0,
            "no round while the failed Send's file waits to be put back"
        );
        assert_eq!(
            recorded(&owner),
            vec![sha(&fresh)],
            "a failed retry keeps it"
        );

        // Storage recovers. The same owner's next wake, past its backoff.
        fault(&owner, false);
        if let Some(settle) = owner.settle {
            std::thread::sleep(settle.wait(Instant::now()));
        }
        owner.drive();
        assert_eq!(
            seen.lock()
                .expect("seen")
                .iter()
                .filter(|(_, path, _, _)| path.contains(&sha(&fresh)))
                .count(),
            0,
            "the failed Send's file is never uploaded"
        );
        assert!(
            !queued(&spec.path).contains(&sha(&fresh)),
            "nor left queued"
        );
        assert_eq!(
            pins(&spec.path),
            vec![(first, sha(&kept))],
            "no pin of the failed Send's file; the waiting message keeps its own"
        );
        assert!(!cached(&spec.path).contains(&sha(&fresh)), "its body went");
        assert!(
            recorded(&owner).is_empty(),
            "the record is cleared once settled"
        );
        assert_eq!(
            puts(&seen, &sha(&kept), 200),
            1,
            "the waiting message's file still goes"
        );
    }

    /// A `rejected` answer stays a definite rejection whatever code it
    /// carries, and never reads as a pre-dispatch refusal.
    #[test]
    fn a_rejected_command_result_keeps_its_rejection_class() {
        assert_eq!(
            super::rejection(vec![
                json!({"ok": false}),
                json!({"code": "kg.command_only", "message": "kg.command_only"})
            ]),
            ReplicaError::Rejected {
                code: "kg.command_only".into(),
                message: "kg.command_only".into()
            }
        );
        assert_eq!(
            super::rejection(vec![json!({"code": "hq.v19"})]),
            ReplicaError::Rejected {
                code: "hq.v19".into(),
                message: "hq.v19".into()
            }
        );
        assert_eq!(
            super::rejection(Vec::new()),
            ReplicaError::Rejected {
                code: "operation.rejected".into(),
                message: "[]".into()
            }
        );
    }

    /// Story 114.5: a left domain's replica is deleted with its side files
    /// and its access log; a replica beside it keeps every file.
    #[test]
    fn removing_a_retired_replica_deletes_its_files_and_nothing_beside_it() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut alpha = local(dir.path().join("alpha.sqlite"));
        alpha.database = "alpha".to_owned();
        let beta = local(dir.path().join("beta.sqlite"));
        for spec in [&alpha, &beta] {
            let replica = SyncularOpener.open(spec.clone()).expect("opens");
            replica
                .mutate(vec![prefs_row("ana/nixie")])
                .expect("commits");
            replica.close();
            replica.join();
        }
        assert!(alpha.path.is_file());
        assert!(
            AccessLog::beside(&alpha.path).is_file(),
            "the access log exists"
        );
        SyncularOpener.remove(&alpha.path).expect("removes");
        let left: Vec<String> = std::fs::read_dir(dir.path())
            .expect("lists")
            .flatten()
            .filter_map(|entry| entry.file_name().into_string().ok())
            .collect();
        assert!(
            left.iter().all(|name| !name.starts_with("alpha")),
            "alpha's files remain: {left:?}"
        );
        assert!(beta.path.is_file());
        assert!(AccessLog::beside(&beta.path).is_file());
        SyncularOpener
            .remove(&alpha.path)
            .expect("a second removal finds nothing");
    }

    #[test]
    fn reader_pool_allows_concurrent_readers_and_reuses_up_to_cap() {
        const CONCURRENT: usize = MAX_IDLE_READERS + 2;

        let dir = tempfile::tempdir().expect("tempdir");
        let spec = local(dir.path().join("pool.sqlite"));
        let replica = SyncularReplica::open(spec.clone()).expect("opens");
        replica.mutate(vec![message("m-1")]).expect("commits");
        replica.close();
        replica.join();

        let pool = Arc::new(ReaderPool::new(spec.path.to_str().expect("UTF-8 path")));
        let barrier = Arc::new(std::sync::Barrier::new(CONCURRENT));
        let handles: Vec<_> = (0..CONCURRENT)
            .map(|_| {
                let pool = Arc::clone(&pool);
                let barrier = Arc::clone(&barrier);
                std::thread::spawn(move || {
                    pool.with_reader(|reader| -> Result<(), String> {
                        let snap = reader
                            .query_snapshot("SELECT id FROM messages", &[], &[])
                            .expect("reads");
                        assert_eq!(snap.rows.len(), 1);
                        barrier.wait();
                        Ok(())
                    })
                    .expect("with_reader")
                    .expect("ok");
                })
            })
            .collect();
        for handle in handles {
            handle.join().expect("reader thread");
        }
        assert_eq!(
            pool.idle.lock().expect("idle").len(),
            MAX_IDLE_READERS,
            "excess readers above MAX_IDLE_READERS are dropped"
        );

        pool.with_reader(|reader| -> Result<(), String> {
            assert_eq!(
                pool.idle.lock().expect("idle").len(),
                MAX_IDLE_READERS - 1,
                "idle reader popped and pool mutex released while query runs"
            );
            let snap = reader
                .query_snapshot("SELECT id FROM messages", &[], &[])
                .expect("reused read");
            assert_eq!(snap.rows.len(), 1);
            Ok(())
        })
        .expect("reused with_reader")
        .expect("ok");
        assert_eq!(pool.idle.lock().expect("idle").len(), MAX_IDLE_READERS);
    }

    #[cfg(unix)]
    #[test]
    fn pooled_reader_refuses_replacement_symlink_after_open() {
        let dir = tempfile::tempdir().expect("tempdir");
        let real_spec = local(dir.path().join("real.sqlite"));
        let decoy_spec = local(dir.path().join("decoy.sqlite"));

        let decoy = SyncularReplica::open(decoy_spec.clone()).expect("decoy opens");
        decoy
            .mutate(vec![message("decoy-1")])
            .expect("decoy writes");
        decoy.close();
        decoy.join();

        let replica = SyncularReplica::open(real_spec.clone()).expect("real opens");
        replica
            .mutate(vec![message("real-1")])
            .expect("real writes");

        // Replace the pathname with a symlink to `decoy.sqlite` before any
        // pooled reader connection has been opened.
        std::fs::remove_file(&real_spec.path).expect("unlink real path");
        std::os::unix::fs::symlink(&decoy_spec.path, &real_spec.path).expect("symlink decoy");

        let err = replica
            .query("SELECT id FROM messages", &[])
            .expect_err("pooled reader must refuse replacement symlink");
        let text = err.to_string();
        assert!(
            text.contains("symbolic link") || text.contains("replaced"),
            "unexpected error: {text}"
        );

        // Nor behind a linked folder, as a phone's is: only the links above it are followed.
        let linked = dir.path().join("user0");
        std::os::unix::fs::symlink(dir.path(), &linked).expect("a linked folder");
        let pool = ReaderPool::new(linked.join("real.sqlite").to_str().expect("utf8"));
        assert!(pool
            .with_reader(|reader| reader.query_snapshot("SELECT id FROM messages", &[], &[]))
            .is_err());

        // Also prove `FileQuerySnapshotReader` itself refuses a symlink via
        // `SQLITE_OPEN_NOFOLLOW` even without `ReaderPool`'s inode guard.
        let mut raw = FileQuerySnapshotReader::new(real_spec.path.to_str().expect("utf8"));
        assert!(
            raw.query_snapshot("SELECT id FROM messages", &[], &[])
                .is_err(),
            "FileQuerySnapshotReader must open with SQLITE_OPEN_NOFOLLOW"
        );

        replica.close();
        replica.join();
    }

    /// Android's `/data/user/0` and an iPhone's `/var` are links, and keeper's data lies below them.
    #[cfg(unix)]
    #[test]
    fn a_replica_whose_folder_lies_behind_a_link_is_read() {
        let dir = tempfile::tempdir().expect("tempdir");
        let real = dir.path().join("data");
        std::fs::create_dir(&real).expect("a folder");
        let link = dir.path().join("user0");
        std::os::unix::fs::symlink(&real, &link).expect("a link");

        let replica = SyncularReplica::open(local(link.join("ann.sqlite"))).expect("opens");
        replica.mutate(vec![message("m-1")]).expect("writes");
        let rows = replica
            .query("SELECT id FROM messages", &[])
            .expect("reads behind the link");
        assert_eq!(rows.len(), 1);
        replica.close();
        replica.join();
    }

    /// The folder is looked up once, at the opening: where its link leads later is nobody's way in.
    #[cfg(unix)]
    #[test]
    fn a_folders_link_that_is_turned_after_the_opening_leads_nobody_elsewhere() {
        let dir = tempfile::tempdir().expect("tempdir");
        let link = dir.path().join("user0");
        for (folder, id) in [("decoy", "decoy-1"), ("data", "real-1")] {
            let folder = dir.path().join(folder);
            std::fs::create_dir(&folder).expect("a folder");
            let made = SyncularReplica::open(local(folder.join("ann.sqlite"))).expect("opens");
            made.mutate(vec![message(id)]).expect("writes");
            made.close();
            made.join();
        }
        std::os::unix::fs::symlink(dir.path().join("data"), &link).expect("a link");
        let replica = SyncularReplica::open(local(link.join("ann.sqlite"))).expect("opens");

        std::fs::remove_file(&link).expect("unlinks");
        std::os::unix::fs::symlink(dir.path().join("decoy"), &link).expect("turned");
        let rows = replica
            .query("SELECT id FROM messages", &[])
            .expect("reads on");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["id"], "real-1");
        replica.close();
        replica.join();
    }

    #[test]
    fn noop_set_window_does_not_mark_owner_dirty() {
        let dir = tempfile::tempdir().expect("tempdir");
        let spec = linked(dir.path(), 9);
        let (wake, _woken) = mpsc::channel();
        let mut owner = Owner::open(&spec, Arc::new(AtomicBool::new(true)), wake).expect("opens");
        let base = WindowBase::along("page");
        let units = vec!["s.1/2026-10".to_owned()];

        owner.dirty = false;
        ask(&mut owner, |reply| {
            Command::SetWindow(base.clone(), units.clone(), reply)
        });
        assert!(owner.dirty, "adding a window unit marks the owner dirty");

        owner.dirty = false;
        ask(&mut owner, |reply| {
            Command::SetWindow(base.clone(), units.clone(), reply)
        });
        assert!(
            !owner.dirty,
            "repeating an unchanged window must not mark the owner dirty"
        );
        owner.stop();
    }

    #[test]
    fn window_state_and_idempotent_subscribe_do_not_wait_behind_a_slow_sync_round() {
        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("slow-round.sqlite");
        let unit = Unit::of("dir", "alpha");
        let base = WindowBase::along("page");
        let units = vec!["s.1/2026-10".to_owned()];

        // Seed persisted unit + window first so both are already active on disk.
        {
            let mut seed_spec = local(path.clone());
            seed_spec.client_id = Some("ana.1".to_owned());
            let seed = SyncularReplica::open(seed_spec).expect("seed open");
            seed.subscribe(unit.clone()).expect("seed subscribe");
            seed.set_window(&base, &units).expect("seed set_window");
            seed.close();
            seed.join();
        }

        // Start a mock HTTP server whose sync round stalls for 1.5s once entered.
        let (entered_tx, entered_rx) = mpsc::channel();
        let entered_tx = Mutex::new(Some(entered_tx));
        let release = Arc::new(AtomicBool::new(false));
        let release_srv = Arc::clone(&release);
        let port = answering(move |_| {
            if let Some(tx) = entered_tx.lock().ok().and_then(|mut g| g.take()) {
                let _ = tx.send(());
            }
            let until = Instant::now() + Duration::from_millis(1500);
            while !release_srv.load(Ordering::Acquire) && Instant::now() < until {
                std::thread::sleep(Duration::from_millis(10));
            }
            None
        });

        let mut spec = linked(dir.path(), port);
        spec.path = path;
        let replica = SyncularReplica::open(spec).expect("linked open");
        entered_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("owner entered slow sync round");

        // While Owner is blocked inside the HTTP sync round, window_state and
        // idempotent subscribe / set_window must read WAL directly without waiting.
        let started = Instant::now();
        let ws = replica
            .window_state(&base)
            .expect("non-blocking window_state");
        assert_eq!(ws.units, units);
        replica
            .subscribe(unit)
            .expect("non-blocking idempotent subscribe");
        replica
            .set_window(&base, &units)
            .expect("non-blocking idempotent set_window");
        let elapsed = started.elapsed();
        assert!(
            elapsed < Duration::from_millis(250),
            "WAL fast-path calls must not wait behind a 1.5s sync round (took {elapsed:?})"
        );

        release.store(true, Ordering::Release);
        replica.close();
        replica.join();
    }

    #[test]
    fn set_window_allows_clearing_excluded_window_via_empty_units() {
        struct StaticExclude(Vec<String>);
        impl UnitExclusionPolicy for StaticExclude {
            fn generation(&self) -> u64 {
                1
            }
            fn excluded_scope_keys(&self) -> Vec<String> {
                self.0.clone()
            }
        }

        let dir = tempfile::tempdir().expect("tempdir");
        let spec = local(dir.path().join("excluded-clear.sqlite"));
        let policy: Arc<dyn UnitExclusionPolicy> =
            Arc::new(StaticExclude(vec!["settings_owner".to_owned()]));
        let replica =
            SyncularReplica::open_with_policy(spec, None, Some(policy), true).expect("open");
        let excluded_window = WindowBase::along("settings_owner");

        let denied = replica
            .set_window(&excluded_window, &["ana".to_owned()])
            .expect_err("non-empty excluded window must be rejected");
        assert!(
            denied
                .to_string()
                .contains("window is excluded by the current consent policy"),
            "unexpected error: {denied}"
        );

        replica
            .set_window(&excluded_window, &[])
            .expect("clearing an excluded window with empty units must succeed");

        replica.close();
        replica.join();
    }

    #[test]
    fn claims_only_commits_bump_claims_without_bumping_rows() {
        let dir = tempfile::tempdir().expect("tempdir");
        let spec = local(dir.path().join("local.sqlite"));
        let (wake, _woken) = mpsc::channel();
        let mut owner = Owner::open(&spec, Arc::new(AtomicBool::new(true)), wake).expect("opens");
        owner.absorb_changes();
        let base_rows = owner.rows;
        let base_claims = owner.claims;
        let base_directory = owner.directory;

        let claim = |renewed_at_ms: i64| {
            let Value::Object(values) = json!({
                "session_id": "local.1",
                "holder_actor": "agent-a",
                "holder_client": "agent-a.box",
                "epoch": 1,
                "renewed_at_ms": renewed_at_ms,
                "released": false,
                "author_actor": "agent-a",
                "author_client": "agent-a.box",
            }) else {
                unreachable!("a literal object");
            };
            RowOp::Upsert {
                table: "claims".to_owned(),
                values,
                base_version: None,
            }
        };
        let client = |id: &str| {
            let Value::Object(values) = json!({
                "id": id,
                "actor_id": "ana",
                "kind": "device",
                "name": id,
                "host": "box",
                "created_at_ms": 1_792_000_000_000_i64,
                "revoked_at_ms": null,
                "dir": "local",
                "author_actor": "ana",
                "author_client": id,
            }) else {
                unreachable!("a literal object");
            };
            RowOp::Upsert {
                table: "clients".to_owned(),
                values,
                base_version: None,
            }
        };

        // 1. A claims-only renewal bumps `claims` alone, leaving `rows` untouched.
        ask(&mut owner, |reply| {
            Command::Mutate(vec![mutation(claim(1_792_000_001_000))], Vec::new(), reply)
        });
        owner.absorb_changes();
        owner.publish();
        assert_eq!(owner.rows, base_rows, "claims-only must not bump rows");
        assert_eq!(owner.claims, base_claims + 1);
        assert_eq!(owner.directory, base_directory);
        assert_eq!(owner.state.borrow().rows, base_rows);
        assert_eq!(owner.state.borrow().claims, base_claims + 1);

        // 2. A non-claims commit bumps `rows` without bumping `claims`.
        ask(&mut owner, |reply| {
            Command::Mutate(vec![mutation(message("m-claim-1"))], Vec::new(), reply)
        });
        owner.absorb_changes();
        assert_eq!(owner.rows, base_rows + 1);
        assert_eq!(owner.claims, base_claims + 1);

        // 3. A mixed commit touching both `claims` and another table bumps both.
        ask(&mut owner, |reply| {
            Command::Mutate(
                vec![
                    mutation(claim(1_792_000_002_000)),
                    mutation(message("m-claim-2")),
                ],
                Vec::new(),
                reply,
            )
        });
        owner.absorb_changes();
        assert_eq!(owner.rows, base_rows + 2);
        assert_eq!(owner.claims, base_claims + 2);

        // 4. A `clients` commit bumps both `rows` and `directory`.
        ask(&mut owner, |reply| {
            Command::Mutate(vec![mutation(client("ana.dev"))], Vec::new(), reply)
        });
        owner.absorb_changes();
        assert_eq!(owner.rows, base_rows + 3);
        assert_eq!(owner.directory, base_directory + 1);
        assert_eq!(owner.claims, base_claims + 2);

        // 5. A window change still bumps `rows`.
        ask(&mut owner, |reply| {
            Command::SetWindow(
                WindowBase::along("page"),
                vec!["local.1/2026-10".to_owned()],
                reply,
            )
        });
        owner.absorb_changes();
        assert_eq!(owner.rows, base_rows + 4);
        owner.stop();
    }

    #[test]
    fn unsubscribe_releases_explicit_unit_persisted_across_reopen() {
        let dir = tempfile::tempdir().expect("tempdir");
        let spec = linked(dir.path(), 9);
        let unit = Unit::of("settings_owner", "ana");

        let (wake, _woken) = mpsc::channel();
        let mut owner = Owner::open(&spec, Arc::new(AtomicBool::new(true)), wake).expect("open");
        ask(&mut owner, |reply| Command::Subscribe(unit.clone(), reply));
        assert!(
            owner
                .client
                .units()
                .expect("units after subscribe")
                .iter()
                .any(|u| u.scopes == unit.scopes && u.explicit),
            "subscribed unit should be registered explicitly"
        );
        ask(&mut owner, |reply| {
            Command::Unsubscribe(unit.clone(), reply)
        });
        assert!(
            !owner
                .client
                .units()
                .expect("units after unsubscribe")
                .iter()
                .any(|u| u.scopes == unit.scopes),
            "unsubscribed unit must leave _syncular_units"
        );
        // Unsubscribing an absent unit is idempotent.
        ask(&mut owner, |reply| {
            Command::Unsubscribe(unit.clone(), reply)
        });
        owner.stop();

        // Reopen the SQLite replica and verify the unit stays absent across restarts.
        let (wake2, _woken2) = mpsc::channel();
        let mut reopened =
            Owner::open(&spec, Arc::new(AtomicBool::new(true)), wake2).expect("reopen");
        assert!(
            !reopened
                .client
                .units()
                .expect("units after reopen")
                .iter()
                .any(|u| u.scopes == unit.scopes),
            "unsubscribed unit must stay absent across replica reopen"
        );
        reopened.stop();
    }

    /// Reopening a replica that holds ALL FOUR registration variants of
    /// `settings_owner` — (1) completed explicit, (2) pending explicit,
    /// (3) window-only (`explicit = false`), and (4) mixed explicit + window —
    /// with `open_with_policy` MUST strip ALL FOUR from both `_syncular_units`
    /// and `_syncular_windows` BEFORE the owner thread starts any network pull.
    #[test]
    fn open_with_exclusions_strips_persisted_completed_and_pending_settings_owner_before_pull() {
        struct StaticExclude(Vec<String>);
        impl UnitExclusionPolicy for StaticExclude {
            fn generation(&self) -> u64 {
                1
            }
            fn excluded_scope_keys(&self) -> Vec<String> {
                self.0.clone()
            }
        }

        let dir = tempfile::tempdir().expect("tempdir");
        let spec = linked(dir.path(), 9);
        let completed_unit = Unit::of("settings_owner", "ana");
        let pending_unit = Unit::of("settings_owner", "bob");
        let mixed_unit = Unit::of("settings_owner", "cara");
        let keep_unit = Unit::of("actor", "ana");
        let settings_window = WindowBase::along("settings_owner");

        {
            let (wake, _woken) = mpsc::channel();
            let mut owner =
                Owner::open(&spec, Arc::new(AtomicBool::new(true)), wake).expect("open");
            ask(&mut owner, |reply| {
                Command::Subscribe(completed_unit.clone(), reply)
            });
            ask(&mut owner, |reply| {
                Command::Subscribe(pending_unit.clone(), reply)
            });
            // Mixed: explicit + window-held (`cara`), plus window-only (`dana`).
            ask(&mut owner, |reply| {
                Command::Subscribe(mixed_unit.clone(), reply)
            });
            ask(&mut owner, |reply| {
                Command::SetWindow(
                    settings_window.clone(),
                    vec!["cara".to_owned(), "dana".to_owned()],
                    reply,
                )
            });
            ask(&mut owner, |reply| {
                Command::Subscribe(keep_unit.clone(), reply)
            });
            owner.stop();
        }

        // Simulate `ana` already completed/granted (cursor >= 0, echo set) and
        // verify all four variants exist in `_syncular_units` / `_syncular_windows`.
        {
            let conn = rusqlite::Connection::open(&spec.path).expect("open sqlite");
            let updated = conn
                .execute(
                    "UPDATE _syncular_units \
                     SET status = 'active', cursor = 5, bootstrap_state = NULL, \
                         echo = '[{\"table\":\"settings_values\",\"status\":\"active\",\"scopes\":{\"settings_owner\":[\"ana\"]}}]' \
                     WHERE scopes LIKE '%\"ana\"%' AND scopes LIKE '%settings_owner%'",
                    [],
                )
                .expect("mark completed unit");
            assert_eq!(updated, 1, "expected completed settings_owner row");
            let total_settings_units: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM _syncular_units WHERE scopes LIKE '%settings_owner%'",
                    [],
                    |row| row.get(0),
                )
                .expect("count settings units");
            assert_eq!(
                total_settings_units, 4,
                "expected completed explicit, pending explicit, mixed, and window-only units"
            );
            let window_rows: i64 = conn
                .query_row("SELECT COUNT(*) FROM _syncular_windows", [], |row| {
                    row.get(0)
                })
                .expect("count windows");
            assert_eq!(window_rows, 2, "expected mixed + window-only window refs");
        }
        // What was asked for and not pulled is told from what was, and from what never was.
        {
            let opened = SyncularReplica::open(spec.clone()).expect("open");
            let awaited = |unit: &Unit| Replica::awaited(&opened, unit).expect("answers");
            assert!(awaited(&pending_unit));
            assert!(!awaited(&completed_unit));
            assert!(!awaited(&Unit::of("settings_owner", "nobody")));
            opened.close();
            opened.join();
        }

        // Reopen with `settings_owner` excluded (unopted S2 device): ALL FOUR
        // units AND BOTH window refs must be removed BEFORE `open_with_policy`
        // returns (i.e. before `owner.run` can issue any network pull).
        let policy: Arc<dyn UnitExclusionPolicy> =
            Arc::new(StaticExclude(vec!["settings_owner".to_owned()]));
        let (wake2, _woken2) = mpsc::channel();
        let mut reopened = Owner::open_with_policy(
            &spec,
            Arc::new(AtomicBool::new(true)),
            wake2,
            Some(Arc::clone(&policy)),
        )
        .expect("reopen excluding settings_owner");
        let remaining = reopened.client.units().expect("remaining units");
        assert!(
            !remaining
                .iter()
                .any(|u| u.scopes.contains_key("settings_owner")),
            "all explicit and window-held settings_owner units must be stripped before pull: {remaining:?}"
        );
        assert!(
            remaining.iter().any(|u| u.scopes == keep_unit.scopes),
            "unrelated persisted units must remain intact"
        );
        reopened.stop();
        {
            let conn = rusqlite::Connection::open(&spec.path).expect("recheck sqlite");
            let window_rows: i64 = conn
                .query_row("SELECT COUNT(*) FROM _syncular_windows", [], |row| {
                    row.get(0)
                })
                .expect("count windows after");
            assert_eq!(
                window_rows, 0,
                "all window references to excluded units must be released"
            );
        }

        // Verify via SyncularOpener::with_exclusion_policy too, and confirm
        // live Subscribe/SetWindow on excluded keys are refused fail-closed.
        let opener = SyncularOpener::with_exclusion_policy(policy);
        let replica = opener.open(spec.clone()).expect("opener opens");
        assert!(
            replica
                .granted("settings_values", "settings_owner")
                .expect("granted")
                .is_empty(),
            "reopened unopted replica must report zero settings_owner grants"
        );
        assert!(
            replica
                .subscribe(Unit::of("settings_owner", "ana"))
                .is_err(),
            "subscribing an excluded unit must be refused"
        );
        assert!(
            replica
                .set_window(&settings_window, &["ana".to_owned()])
                .is_err(),
            "windowing an excluded unit must be refused"
        );
        replica.close();
        replica.join();
    }

    /// Deterministic interleaving regression (Round 5 #2): a linked replica
    /// evaluates opt-in `"1"` during `Owner::open_with_policy`, then opt-out
    /// flips consent to `"0"` and bumps the policy generation BEFORE the
    /// replacement replica runs its first pull round (and before HQ publishes
    /// the replacement link). The replacement replica MUST NOT send any pull
    /// naming `settings_owner` to the server and MUST strip `settings_owner`
    /// from `_syncular_units`.
    #[test]
    fn opt_out_during_linked_reopen_never_pulls_settings_owner() {
        use std::sync::atomic::AtomicBool;

        struct DynamicConsentPolicy {
            gen: std::sync::atomic::AtomicU64,
            opted_in: AtomicBool,
        }
        impl UnitExclusionPolicy for DynamicConsentPolicy {
            fn generation(&self) -> u64 {
                self.gen.load(Ordering::SeqCst)
            }
            fn excluded_scope_keys(&self) -> Vec<String> {
                if self.opted_in.load(Ordering::SeqCst) {
                    Vec::new()
                } else {
                    vec!["settings_owner".to_owned()]
                }
            }
        }

        let (port, seen) = blob_server(Vec::new());
        let dir = tempfile::tempdir().expect("tempdir");
        let spec = linked(dir.path(), port);
        let unit = Unit::of("settings_owner", "ana");

        // Persist a `settings_owner` subscription (simulating a previously opted-in replica).
        {
            let (wake, _woken) = mpsc::channel();
            let mut owner =
                Owner::open(&spec, Arc::new(AtomicBool::new(false)), wake).expect("seed open");
            ask(&mut owner, |reply| Command::Subscribe(unit.clone(), reply));
            owner.stop();
        }

        // Step 1: Replacement replica opens while consent is STILL `"1"` (`gen = 1`).
        let policy = Arc::new(DynamicConsentPolicy {
            gen: std::sync::atomic::AtomicU64::new(1),
            opted_in: AtomicBool::new(true),
        });
        let (wake, _woken) = mpsc::channel();
        let mut owner = Owner::open_with_policy(
            &spec,
            Arc::new(AtomicBool::new(true)),
            wake,
            Some(Arc::clone(&policy) as Arc<dyn UnitExclusionPolicy>),
        )
        .expect("reopen while opted in");
        // Verify `open_with_policy` kept `settings_owner` because consent was `"1"` at open.
        assert!(
            owner
                .client
                .units()
                .expect("units after open")
                .iter()
                .any(|u| u.scopes == unit.scopes),
            "unit should still be registered immediately after opted-in open"
        );

        // Step 2: Opt-out commits `"0"` and bumps generation BEFORE the
        // replacement replica is published or runs its first pull round!
        policy.opted_in.store(false, Ordering::SeqCst);
        policy.gen.fetch_add(1, Ordering::SeqCst);

        // Prove GatedTransport's in-round consent guard IMMEDIATELY refuses
        // network activity under the obsolete generation (gen 1 != gen 2) even
        // before Owner::round() re-reconciles.
        let aborted = owner
            .transport
            .check()
            .expect_err("GatedTransport must abort when consent generation changed");
        assert_eq!(aborted.code, CONSENT_CHANGED);

        // Step 3: Replacement replica runs its first round. `Owner::round()`
        // MUST re-reconcile against the bumped generation BEFORE contacting
        // the server, stripping `settings_owner` so ZERO requests mention it.
        owner.round();
        assert!(
            !owner
                .client
                .units()
                .expect("units after round")
                .iter()
                .any(|u| u.scopes.contains_key("settings_owner")),
            "opt-out before first round must strip settings_owner before any pull"
        );
        let requests = seen.lock().expect("seen requests");
        assert!(
            requests
                .iter()
                .all(|(_, _, _, body)| !body.contains("settings_owner")),
            "server must NEVER receive a pull request containing settings_owner after opt-out: {requests:?}"
        );
        owner.stop();
    }

    /// Round 7 (P1 #7): locking the protected store mid-round MUST invalidate
    /// transport admission immediately (both before sending and before
    /// returning an in-flight response to `SyncClient`), even when the consent
    /// generation itself has not changed; and `Owner::round()` MUST skip
    /// network sync completely while locked.
    #[test]
    fn in_flight_protected_store_lock_rejects_transport_response_and_blocks_round() {
        struct LockablePolicy {
            unlocked: Arc<AtomicBool>,
        }
        impl UnitExclusionPolicy for LockablePolicy {
            fn generation(&self) -> u64 {
                1
            }
            fn excluded_scope_keys(&self) -> Vec<String> {
                if self.unlocked.load(Ordering::SeqCst) {
                    Vec::new()
                } else {
                    vec!["settings_owner".to_owned()]
                }
            }
            fn may_work_now(&self) -> bool {
                self.unlocked.load(Ordering::SeqCst)
            }
        }

        let dir = tempfile::tempdir().expect("tempdir");
        let unlocked = Arc::new(AtomicBool::new(true));
        let policy: Arc<dyn UnitExclusionPolicy> = Arc::new(LockablePolicy {
            unlocked: Arc::clone(&unlocked),
        });

        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener.local_addr().expect("addr").port();
        let seen = Arc::new(Mutex::new(0usize));
        let seen_srv = Arc::clone(&seen);
        let unlocked_srv = Arc::clone(&unlocked);
        std::thread::spawn(move || {
            use std::io::{Read as _, Write as _};
            if let Ok((mut stream, _)) = listener.accept() {
                let mut buf = [0u8; 4096];
                let _ = stream.read(&mut buf);
                *seen_srv.lock().expect("seen") += 1;
                // Simulate the protected store locking WHILE the HTTP request
                // is in flight on the server, before the response arrives back
                // at `GatedTransport`!
                unlocked_srv.store(false, Ordering::SeqCst);
                let body = br#"{"ok":true,"results":[]}"#;
                let resp = format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(resp.as_bytes());
                let _ = stream.write_all(body);
            }
        });

        let spec = linked(dir.path(), port);
        let base = format!("http://127.0.0.1:{port}");
        let (wake, _woken) = mpsc::channel();
        let mut owner = Owner::open_with_policy(
            &spec,
            Arc::new(AtomicBool::new(true)),
            wake,
            Some(Arc::clone(&policy)),
        )
        .expect("open");

        // Direct transport test: request goes out while unlocked, store locks
        // before response returns -> GatedTransport MUST discard the payload
        // with CLOSED instead of handing it back to SyncClient.
        let err = owner
            .transport
            .fetch_url(&format!("{base}/sync"), 0, &mut |_| ())
            .expect_err("mid-flight protected-store lock must discard response");
        assert_eq!(err.code, CLOSED);
        assert_eq!(*seen.lock().expect("seen count"), 1);

        // Reset counter: while locked, `Owner::round()` and `Owner::drive()`
        // MUST skip sending any network request AND schedule exponential
        // backoff (never returning Duration::ZERO for a tight spin loop).
        *seen.lock().expect("clear seen") = 0;
        owner.round();
        assert_eq!(
            *seen.lock().expect("seen after locked round"),
            0,
            "Owner::round() must send zero network requests while protected store is locked"
        );
        let wake = owner
            .schedule
            .next_wake(Instant::now(), owner.dirty, owner.connected())
            .expect("backoff wake scheduled");
        assert!(
            wake > Duration::ZERO,
            "locked replica must schedule non-zero backoff instead of tight spin loop, got {wake:?}"
        );
        // Repeated `drive()` ticks while locked stay backed off and send zero requests.
        owner.drive();
        owner.drive();
        assert_eq!(
            *seen.lock().expect("seen after locked drive"),
            0,
            "repeated Owner::drive() while locked must send zero requests"
        );
        let wake2 = owner
            .schedule
            .next_wake(Instant::now(), owner.dirty, owner.connected())
            .expect("backoff wake stays scheduled");
        assert!(wake2 > Duration::ZERO);
        owner.stop();
    }

    /// Round 8 (P1 #4): live WebSocket `Inbound::Binary` deltas MUST be
    /// dropped BEFORE reaching `SyncClient::on_realtime_binary` whenever the
    /// protected store is locked OR the consent generation has changed; the
    /// WebSocket MUST be closed, and consent changes MUST reconcile excluded
    /// units immediately.
    #[test]
    fn realtime_binary_delta_dropped_when_locked_or_consent_changed() {
        use std::sync::atomic::AtomicU64;
        use tungstenite::Message;

        struct SwitchPolicy {
            gen: AtomicU64,
            opted_in: AtomicBool,
            unlocked: AtomicBool,
        }
        impl UnitExclusionPolicy for SwitchPolicy {
            fn generation(&self) -> u64 {
                self.gen.load(Ordering::SeqCst)
            }
            fn excluded_scope_keys(&self) -> Vec<String> {
                if self.opted_in.load(Ordering::SeqCst) {
                    Vec::new()
                } else {
                    vec!["settings_owner".to_owned()]
                }
            }
            fn may_work_now(&self) -> bool {
                self.unlocked.load(Ordering::SeqCst)
            }
        }

        // Local WebSocket server that pushes one tagged binary delta frame to
        // each accepted socket as soon as it connects, signaling `sent_tx`.
        let (sent_tx, sent_rx) = mpsc::channel();
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind ws");
        let port = listener.local_addr().expect("addr").port();
        std::thread::spawn(move || {
            for stream in listener.incoming().flatten() {
                let sent_tx = sent_tx.clone();
                std::thread::spawn(move || {
                    let Ok(mut ws) = tungstenite::accept(stream) else {
                        return;
                    };
                    let mut payload = vec![syncular_client::REALTIME_TAG_DELTA];
                    payload.extend_from_slice(b"simulated-ssp2-binary-delta");
                    if ws.send(Message::Binary(payload.into())).is_ok() {
                        let _ = sent_tx.send(());
                    }
                    while ws.read().is_ok() {}
                });
            }
        });

        let dir = tempfile::tempdir().expect("tempdir");
        let mut spec = linked(dir.path(), port);
        // Empty initial units so `Owner::open_with_policy` starts with
        // `sync_needed() == false` (Case 3 proves `on_realtime_binary` flips it).
        spec.units.clear();
        let policy = Arc::new(SwitchPolicy {
            gen: AtomicU64::new(1),
            opted_in: AtomicBool::new(true),
            unlocked: AtomicBool::new(true),
        });
        // Persist a `settings_owner` unit and reopen so `sync_needed` starts
        // `false` while `_syncular_units` holds `settings_owner`.
        {
            let (wake, _woken) = mpsc::channel();
            let mut seed_owner = Owner::open_with_policy(
                &spec,
                Arc::new(AtomicBool::new(true)),
                wake,
                Some(Arc::clone(&policy) as Arc<dyn UnitExclusionPolicy>),
            )
            .expect("seed open");
            ask(&mut seed_owner, |reply| {
                Command::Subscribe(Unit::of("settings_owner", "ana"), reply)
            });
            seed_owner.stop();
        }

        let (wake, _woken) = mpsc::channel();
        let mut owner = Owner::open_with_policy(
            &spec,
            Arc::new(AtomicBool::new(true)),
            wake,
            Some(Arc::clone(&policy) as Arc<dyn UnitExclusionPolicy>),
        )
        .expect("reopen");
        assert!(
            owner
                .client
                .units()
                .expect("units")
                .iter()
                .any(|u| u.scopes.contains_key("settings_owner")),
            "persisted settings_owner unit should be present after reopen while opted in"
        );

        // Case 1: Consent flips off while the live WS pushes a binary delta ->
        // `take_frames()` MUST intercept and drop it BEFORE
        // `on_realtime_binary`, close the socket, and reconcile
        // `settings_owner` out of `_syncular_units`.
        owner.new_socket().expect("connect ws #1");
        sent_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("server sent ws #1 binary delta");
        policy.opted_in.store(false, Ordering::SeqCst);
        policy.gen.fetch_add(1, Ordering::SeqCst);
        let deadline = Instant::now() + Duration::from_secs(2);
        while owner.inbound_binary_dropped == 0 && Instant::now() < deadline {
            owner.take_frames();
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(
            owner.inbound_binary_dropped, 1,
            "live WS binary delta must be received and dropped by admission guard on consent change"
        );
        assert!(
            owner.client.has_arrears() && owner.arrears.now().behind,
            "what it brought is known to be missing"
        );
        assert_eq!(
            owner.inbound_binary_admitted, 0,
            "binary delta after consent change must never reach on_realtime_binary"
        );
        assert!(
            !owner.connected(),
            "consent change on inbound WS delta must release the socket"
        );
        assert!(
            !owner
                .client
                .units()
                .expect("units")
                .iter()
                .any(|u| u.scopes.contains_key("settings_owner")),
            "consent change on inbound WS delta must reconcile excluded settings_owner immediately"
        );
        owner.stop();

        // Case 1b (Round 9, P1 #3): Authoritative principal/consent eligibility
        // flips off WITHOUT incrementing `policy.gen` (simulating an out-of-band
        // descriptor corruption or external Keychain session swap) while
        // `settings_owner` is admitted -> `take_frames()` MUST STILL drop the
        // live WS binary delta BEFORE `on_realtime_binary`, close the socket,
        // and reconcile `settings_owner` out of `_syncular_units`.
        policy.opted_in.store(true, Ordering::SeqCst);
        policy.gen.fetch_add(1, Ordering::SeqCst);
        {
            let (wake_seed, _woken_seed) = mpsc::channel();
            let mut seed = Owner::open_with_policy(
                &spec,
                Arc::new(AtomicBool::new(true)),
                wake_seed,
                Some(Arc::clone(&policy) as Arc<dyn UnitExclusionPolicy>),
            )
            .expect("seed open 1b");
            ask(&mut seed, |reply| {
                Command::Subscribe(Unit::of("settings_owner", "ana"), reply)
            });
            seed.stop();
        }
        let (wake1b, _woken1b) = mpsc::channel();
        let mut owner = Owner::open_with_policy(
            &spec,
            Arc::new(AtomicBool::new(true)),
            wake1b,
            Some(Arc::clone(&policy) as Arc<dyn UnitExclusionPolicy>),
        )
        .expect("reopen for case 1b");
        owner.new_socket().expect("connect ws #1b");
        sent_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("server sent ws #1b binary delta");
        // Flip opted_in WITHOUT touching `policy.gen`!
        policy.opted_in.store(false, Ordering::SeqCst);
        let deadline = Instant::now() + Duration::from_secs(2);
        while owner.inbound_binary_dropped == 0 && Instant::now() < deadline {
            owner.take_frames();
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(
            owner.inbound_binary_dropped, 1,
            "out-of-band consent loss WITHOUT generation increment must still drop live WS binary delta"
        );
        assert_eq!(
            owner.inbound_binary_admitted, 0,
            "out-of-band consent loss must never admit binary delta to on_realtime_binary"
        );
        assert!(
            !owner.connected(),
            "out-of-band consent loss on inbound WS delta must release the socket"
        );
        assert!(
            !owner
                .client
                .units()
                .expect("units")
                .iter()
                .any(|u| u.scopes.contains_key("settings_owner")),
            "out-of-band consent loss must reconcile excluded settings_owner immediately"
        );
        owner.stop();

        // Case 2a: Protected store locks while a live WS pushes a binary delta ->
        // `take_frames()` MUST drop it BEFORE `on_realtime_binary`, release
        // the socket, leave `sync_needed == false`, and schedule backoff.
        policy.opted_in.store(true, Ordering::SeqCst);
        policy.gen.fetch_add(1, Ordering::SeqCst);
        let (wake2, _woken2) = mpsc::channel();
        let mut owner = Owner::open_with_policy(
            &spec,
            Arc::new(AtomicBool::new(true)),
            wake2,
            Some(Arc::clone(&policy) as Arc<dyn UnitExclusionPolicy>),
        )
        .expect("reopen for case 2");
        assert!(!owner.client.sync_needed());
        owner.new_socket().expect("connect ws #2");
        sent_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("server sent ws #2 binary delta");
        policy.unlocked.store(false, Ordering::SeqCst);
        let deadline = Instant::now() + Duration::from_secs(2);
        while owner.inbound_binary_dropped == 0 && Instant::now() < deadline {
            owner.take_frames();
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(
            owner.inbound_binary_dropped, 1,
            "live WS binary delta while locked must be dropped by admission guard"
        );
        assert_eq!(
            owner.inbound_binary_admitted, 0,
            "binary delta while protected store locked must never reach on_realtime_binary"
        );
        assert!(
            !owner.client.sync_needed(),
            "locked replica must not pass binary delta to SyncClient"
        );
        assert!(
            !owner.connected(),
            "protected-store lock must release the WebSocket"
        );
        assert!(
            owner
                .schedule
                .next_wake(Instant::now(), owner.dirty, owner.connected())
                .is_some_and(|d| d > Duration::ZERO),
            "locked replica must schedule non-zero backoff"
        );

        // Case 2b: `Owner::drive()` while locked also drops queued frames,
        // closes any open socket, and preserves non-zero backoff without
        // invoking `on_realtime_binary`.
        policy.unlocked.store(true, Ordering::SeqCst);
        owner.new_socket().expect("connect ws #2b");
        sent_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("server sent ws #2b binary delta");
        std::thread::sleep(Duration::from_millis(30));
        policy.unlocked.store(false, Ordering::SeqCst);
        owner.drive();
        assert_eq!(owner.inbound_binary_admitted, 0);
        assert!(!owner.client.sync_needed());
        assert!(!owner.connected());
        assert!(
            owner
                .schedule
                .next_wake(Instant::now(), owner.dirty, owner.connected())
                .is_some_and(|d| d > Duration::ZERO),
            "drive() while locked must maintain non-zero backoff"
        );

        // Case 3 (control): When unlocked and consent is unchanged, the exact
        // same WS binary delta DOES reach `on_realtime_binary` (incrementing
        // `inbound_binary_admitted` and raising `sync_needed`), proving Cases
        // 1 & 2 exercised live binary delivery.
        policy.unlocked.store(true, Ordering::SeqCst);
        owner.new_socket().expect("connect ws #3");
        sent_rx
            .recv_timeout(Duration::from_secs(2))
            .expect("server sent ws #3 binary delta");
        let deadline = Instant::now() + Duration::from_secs(2);
        while owner.inbound_binary_admitted == 0 && Instant::now() < deadline {
            owner.take_frames();
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(
            owner.inbound_binary_admitted >= 1 && owner.client.sync_needed(),
            "control check: admitted WS binary delta must reach on_realtime_binary"
        );
        owner.stop();
    }

    /// A server with a log of deletions, one for each place in it from the second on: the row `row-<place>`.
    struct Log {
        port: u16,
        /// How far the log goes.
        newest: Arc<std::sync::atomic::AtomicI64>,
        /// From which place each request asked: a round asks until nothing is new.
        asked: Arc<Mutex<Vec<i64>>>,
        /// It answers none.
        is_down: Arc<AtomicBool>,
    }

    fn deleted_at(place: i64) -> Vec<u8> {
        let scopes = vec![("dir".to_owned(), "alpha".to_owned())];
        let row = format!("row-{place}");
        test_wire::encode_delete_row_response("epoch-1", place, "actors", &row, place, scopes)
            .expect("a change")
    }

    impl Log {
        fn serve() -> Self {
            use syncular_client::ssp2::model::Frame;
            use syncular_client::ssp2::{decode_message, encode_message};
            let newest = Arc::new(std::sync::atomic::AtomicI64::new(1));
            let asked = Arc::new(Mutex::new(Vec::new()));
            let is_down = Arc::new(AtomicBool::new(false));
            let (to, heard, down) = (
                Arc::clone(&newest),
                Arc::clone(&asked),
                Arc::clone(&is_down),
            );
            let port = answering(move |request| {
                let units = test_wire::decode_sync_request_progress_ids(request).expect("a round");
                let from = decode_message(request).expect("a round").frames.into_iter();
                let from = from.into_iter().find_map(|frame| match frame {
                    Frame::PullHeader { cursor, .. } => Some(cursor),
                    _ => None,
                })?;
                heard.lock().expect("the places").push(from);
                if down.load(Ordering::SeqCst) {
                    return None;
                }
                let newest = to.load(Ordering::SeqCst);
                if !units.is_empty() {
                    let filled =
                        test_wire::encode_bootstrap_live_response("epoch-1", &units, newest);
                    return Some(filled.expect("the first"));
                }
                let nothing = test_wire::encode_empty_live_response("epoch-1", newest);
                let mut told = decode_message(&nothing.expect("nothing new")).expect("a message");
                let end = told.frames.pop().expect("its end");
                for place in from + 1..=newest {
                    let change = decode_message(&deleted_at(place)).expect("a change");
                    let commits = change.frames.into_iter();
                    told.frames
                        .extend(commits.filter(|frame| matches!(frame, Frame::Commit { .. })));
                }
                told.frames.push(end);
                Some(encode_message(&told))
            });
            Self {
                port,
                newest,
                asked,
                is_down,
            }
        }

        /// From which places it was asked since the last look.
        fn asked(&self) -> Vec<i64> {
            std::mem::take(&mut *self.asked.lock().expect("the places"))
        }
    }

    /// What a replica's file holds: its place in the log, and which of the rows 2 to 5 are there.
    fn place_and_rows(dir: &std::path::Path) -> (String, Vec<String>) {
        let file = rusqlite::Connection::open(dir.join("alpha.sqlite")).expect("opens");
        let place = "SELECT value FROM _syncular_meta WHERE key = 'replicaCursor'";
        let place = file
            .query_row(place, [], |row| row.get(0))
            .expect("a place");
        let mut rows = file
            .prepare("SELECT id FROM actors WHERE id LIKE 'row-%' ORDER BY id")
            .expect("rows");
        let rows = rows.query_map([], |row| row.get(0)).expect("rows");
        (place, rows.collect::<Result<_, _>>().expect("rows"))
    }

    /// A live change that was not taken in is fetched by the next round. One that waits behind it must not carry
    /// the replica's place past it before that: the server would never send the first one again. Nor after a
    /// round that failed.
    #[test]
    fn no_live_change_goes_past_one_that_was_not_taken_in() {
        for fails_once in [false, true] {
            let dir = tempfile::tempdir().expect("tempdir");
            let log = Log::serve();
            let (wake, _woken) = mpsc::channel();
            let gate = Arc::new(AtomicBool::new(true));
            let mut owner = Owner::open(&linked(dir.path(), log.port), gate, wake).expect("opens");
            owner.round();
            {
                let file =
                    rusqlite::Connection::open(dir.path().join("alpha.sqlite")).expect("opens");
                for table in ["actors", "_syncular_base_actors"] {
                    for place in 2..=5 {
                        file.execute(
                            &format!(
                                "INSERT INTO {table}(id, kind, display_name, dir, created_at_ms, \
                                 author_actor, author_client, _syncular_version) \
                                 VALUES (?1, 'person', 'P', 'alpha', 1, 'server', 'server', 1)"
                            ),
                            [format!("row-{place}")],
                        )
                        .expect("a row");
                    }
                }
            }
            let holds = |place: &str, rows: &[&str]| {
                let rows: Vec<String> = rows.iter().map(|row| (*row).to_owned()).collect();
                assert_eq!(place_and_rows(dir.path()), (place.to_owned(), rows));
            };
            let live = |place: i64| Inbound::Binary(deleted_at(place));

            log.newest.store(2, Ordering::SeqCst);
            assert!(owner.handle_inbound_frame(live(2)));
            holds("2", &["row-3", "row-4", "row-5"]);

            // The third cannot be read here, as where the disk is full; the fourth is in the queue behind it.
            log.newest.store(4, Ordering::SeqCst);
            assert!(owner.handle_inbound_frame(Inbound::Binary(b"cut".to_vec())));
            if fails_once {
                log.is_down.store(true, Ordering::SeqCst);
                owner.round();
                log.is_down.store(false, Ordering::SeqCst);
            }
            assert!(owner.handle_inbound_frame(live(4)));
            holds("2", &["row-3", "row-4", "row-5"]);

            // The round asks from where the replica is, and brings both.
            log.asked();
            owner.round();
            assert_eq!(log.asked().first(), Some(&2));
            holds("4", &["row-5"]);

            // From then on they are taken in as they come.
            log.newest.store(5, Ordering::SeqCst);
            assert!(owner.handle_inbound_frame(live(5)));
            holds("5", &[]);
            owner.stop();
        }
    }

    /// Watch read-guard deadlock & semantics regression: holding a `rx.borrow()`
    /// guard across an ordinary mutation AND across a blob/superseding commit
    /// on another thread MUST NOT deadlock the mutation reply (which updates
    /// `source_write_gen` before replying and delivers watch notifications only
    /// after replying). Subsequent watch delivery still updates once the guard
    /// drops, and claims-only commits keep bumping `claims` without `rows`.
    #[test]
    fn watch_read_guard_does_not_deadlock_ordinary_or_blob_commits() {
        let dir = tempfile::tempdir().expect("tempdir");
        let replica = Arc::new(
            SyncularReplica::open(local(dir.path().join("watch-guard.sqlite"))).expect("opens"),
        );

        // Wait for the initial open publication so the owner is idle.
        let mut rx = replica.watch();
        let initial = *rx.borrow_and_update();

        // 1. Ordinary mutation while holding `rx.borrow()` on this thread.
        let gen_before_ordinary = replica.source_write_gen();
        assert_eq!(gen_before_ordinary & 1, 0, "idle write_gen must be even");
        let ordinary_reply = {
            let guard = rx.borrow();
            let (tx, done) = mpsc::sync_channel(1);
            let writer = Arc::clone(&replica);
            let handle = std::thread::spawn(move || {
                let res = writer.mutate(vec![message("m-guard-1")]);
                let _ = tx.send(res);
            });
            let res = done.recv_timeout(Duration::from_millis(500));
            // Always release `guard` BEFORE any assertion can panic so the
            // owner thread never hangs on test failure.
            let gen_while_guarded = replica.source_write_gen();
            let state_while_guarded = *guard;
            drop(guard);
            handle.join().expect("ordinary writer thread joined");
            (res, gen_while_guarded, state_while_guarded)
        };
        let (ordinary_res, gen_while_guarded, state_while_guarded) = ordinary_reply;
        let commit_1 = ordinary_res
            .expect("ordinary mutate reply must complete while rx.borrow() is held")
            .expect("ordinary mutate succeeded");
        assert_eq!(
            gen_while_guarded & 1,
            0,
            "write_gen must be even after mutate reply"
        );
        assert!(
            gen_while_guarded > gen_before_ordinary,
            "write_gen must advance before mutate reply ({gen_while_guarded} <= {gen_before_ordinary})"
        );
        assert_eq!(
            state_while_guarded.rows, initial.rows,
            "watch value could not change while borrow guard was held"
        );

        // After dropping the guard, watch delivery updates cleanly.
        let deadline = Instant::now() + Duration::from_secs(2);
        let after_ordinary = loop {
            let cur = *rx.borrow_and_update();
            if cur.rows > initial.rows && cur.outbox > initial.outbox {
                break cur;
            }
            assert!(
                Instant::now() < deadline,
                "watch did not deliver ordinary commit after guard drop: {cur:?}"
            );
            std::thread::sleep(Duration::from_millis(5));
        };
        assert_eq!(after_ordinary.rows, initial.rows + 1);
        assert_eq!(after_ordinary.outbox, initial.outbox + 1);

        // 2. Blob + superseding commit while holding `rx.borrow()` on this thread.
        let payload = b"hello-guarded-blob".to_vec();
        let blob = BlobBody {
            id: content_address(&payload),
            bytes: payload,
            media_type: Some("text/plain".to_owned()),
        };
        let gen_before_blob = replica.source_write_gen();
        assert_eq!(gen_before_blob & 1, 0);
        let blob_reply = {
            let guard = rx.borrow();
            let (tx, done) = mpsc::sync_channel(1);
            let writer = Arc::clone(&replica);
            let earlier = vec![commit_1.clone()];
            let handle = std::thread::spawn(move || {
                let res = writer.commit_with_blobs_superseding(
                    vec![blob],
                    vec![message("m-guard-blob")],
                    earlier,
                );
                let _ = tx.send(res);
            });
            let res = done.recv_timeout(Duration::from_millis(500));
            let gen_while_guarded = replica.source_write_gen();
            drop(guard);
            handle.join().expect("blob writer thread joined");
            (res, gen_while_guarded)
        };
        let (blob_res, gen_while_blob_guarded) = blob_reply;
        let _commit_2 = blob_res
            .expect("commit_with_blobs_superseding reply must complete while rx.borrow() is held")
            .expect("commit_with_blobs_superseding succeeded");
        assert_eq!(gen_while_blob_guarded & 1, 0);
        assert!(
            gen_while_blob_guarded > gen_before_blob,
            "write_gen must advance before blob commit reply"
        );
        assert!(
            replica.superseded_in_advance(&commit_1),
            "superseding bookkeeping must stay recorded before reply"
        );

        let deadline = Instant::now() + Duration::from_secs(2);
        let after_blob = loop {
            let cur = *rx.borrow_and_update();
            if cur.rows > after_ordinary.rows && cur.outbox > after_ordinary.outbox {
                break cur;
            }
            assert!(
                Instant::now() < deadline,
                "watch did not deliver blob commit after guard drop: {cur:?}"
            );
            std::thread::sleep(Duration::from_millis(5));
        };
        assert_eq!(after_blob.rows, after_ordinary.rows + 1);
        assert_eq!(after_blob.outbox, after_ordinary.outbox + 1);

        // 3. Claims-only commit still bumps `claims` without bumping `rows`,
        //    while advancing `source_write_gen`.
        let gen_before_claim = replica.source_write_gen();
        let Value::Object(claim_values) = json!({
            "session_id": "local.1",
            "holder_actor": "agent-a",
            "holder_client": "agent-a.box",
            "epoch": 1,
            "renewed_at_ms": 1_792_000_009_000_i64,
            "released": false,
            "author_actor": "agent-a",
            "author_client": "agent-a.box",
        }) else {
            unreachable!("literal object");
        };
        replica
            .mutate(vec![RowOp::Upsert {
                table: "claims".to_owned(),
                values: claim_values,
                base_version: None,
            }])
            .expect("claims commit");
        let gen_after_claim = replica.source_write_gen();
        assert_eq!(gen_after_claim & 1, 0);
        assert!(gen_after_claim > gen_before_claim);

        let deadline = Instant::now() + Duration::from_secs(2);
        let after_claim = loop {
            let cur = *rx.borrow_and_update();
            if cur.claims > after_blob.claims {
                break cur;
            }
            assert!(
                Instant::now() < deadline,
                "watch did not deliver claims commit: {cur:?}"
            );
            std::thread::sleep(Duration::from_millis(5));
        };
        assert_eq!(
            after_claim.rows, after_blob.rows,
            "claims-only commit must not bump rows"
        );
        assert_eq!(after_claim.claims, after_blob.claims + 1);

        replica.close();
        assert!(replica.join());
    }

    /// A realtime binary delta carrying commits without a closing `Frame::LiveEnd`
    /// must NOT clear `keeperArrears`, must persist arrears across restart, must
    /// send no ack, and must raise `sync_needed`.
    #[test]
    fn a_truncated_live_delta_without_live_end_persists_arrears_and_requests_sync() {
        use std::collections::BTreeMap;
        use syncular_client::ssp2::decode::WIRE_VERSION;
        use syncular_client::ssp2::encode_message;
        use syncular_client::ssp2::model::{Change, Frame, LiveStatus, Message, MsgKind, Op};

        let dir = tempfile::tempdir().expect("tempdir");
        let path = dir.path().join("truncated.db");
        let path_str = path.to_str().expect("utf8 path");
        let mut client = SyncClient::open_path_with_identity(
            Some("client-1".to_owned()),
            schema().expect("schema"),
            ClientLimits::default(),
            path_str,
        )
        .expect("open");
        let unit_id = client
            .subscribe(BTreeMap::from([("dir".to_owned(), "alpha".to_owned())]))
            .expect("subscribe");
        let bootstrap =
            test_wire::encode_bootstrap_live_response("epoch-1", &[unit_id], 1).expect("bootstrap");
        struct OneShot(Vec<u8>);
        impl syncular_client::Transport for OneShot {
            fn sync(&mut self, _: &[u8]) -> Result<Vec<u8>, syncular_client::TransportError> {
                Ok(self.0.clone())
            }
            fn realtime_sync(
                &mut self,
                _: &[u8],
            ) -> Result<Vec<u8>, syncular_client::TransportError> {
                Ok(self.0.clone())
            }
            fn download_segment(
                &mut self,
                _: &syncular_client::SegmentRequest,
                _: &mut dyn FnMut(u64),
            ) -> Result<Vec<u8>, syncular_client::TransportError> {
                Err(syncular_client::TransportError::new("unused", "unused"))
            }
            fn realtime_connect(&mut self, _: &str) -> Result<(), syncular_client::TransportError> {
                Ok(())
            }
            fn realtime_send(&mut self, _: &str) -> Result<(), syncular_client::TransportError> {
                Ok(())
            }
            fn realtime_close(&mut self) -> Result<(), syncular_client::TransportError> {
                Ok(())
            }
        }
        let outcome = client.sync(&mut OneShot(bootstrap));
        assert!(
            matches!(outcome, syncular_client::SyncOutcome::Ok(_)),
            "bootstrap sync must succeed: {outcome:?}"
        );
        client.clear_arrears().expect("settled after bootstrap");
        assert!(!client.has_arrears());

        let truncated = encode_message(&Message {
            wire_version: WIRE_VERSION,
            msg_kind: MsgKind::Response,
            frames: vec![
                Frame::RespHeader {
                    required_schema_version: None,
                    latest_schema_version: None,
                    log_epoch: "epoch-1".to_owned(),
                    reset_required: false,
                },
                Frame::LiveStart {
                    status: LiveStatus::Active,
                    reason_code: String::new(),
                },
                Frame::Commit {
                    commit_seq: 2,
                    created_at_ms: 1,
                    actor_id: "remote".to_owned(),
                    tables: vec!["actors".to_owned()],
                    changes: vec![Change {
                        table_index: 0,
                        row_id: "row-2".to_owned(),
                        op: Op::Delete,
                        row_version: 2,
                        scopes: vec![("dir".to_owned(), "alpha".to_owned())],
                        row: None,
                    }],
                },
            ],
        });
        let acks = client.on_realtime_binary_queued(&truncated);
        assert!(
            acks.is_empty(),
            "truncated delta must send no ack: {acks:?}"
        );
        assert!(
            client.has_arrears(),
            "truncated delta without LiveEnd must keep keeperArrears set"
        );
        assert!(
            client.sync_needed(),
            "truncated delta without LiveEnd must raise sync_needed"
        );
        drop(client);

        let reopened = SyncClient::open_path_with_identity(
            Some("client-1".to_owned()),
            schema().expect("schema"),
            ClientLimits::default(),
            path_str,
        )
        .expect("reopen");
        assert!(
            reopened.has_arrears(),
            "keeperArrears from truncated live delta must persist across restart"
        );
        drop(reopened);

        // Also test a valid SSP2 delta ending with `Frame::Error` (no `LiveEnd`)
        // so `decode_message` succeeds and commits the partial row atomically WITH `keeperArrears`.
        let mut client2 = SyncClient::open_path_with_identity(
            Some("client-1".to_owned()),
            schema().expect("schema"),
            ClientLimits::default(),
            path_str,
        )
        .expect("reopen2");
        client2.clear_arrears().expect("clear");
        let with_error = test_wire::encode_delete_row_delta_requiring_sync(
            "epoch-1",
            2,
            "actors",
            "row-2",
            2,
            vec![("dir".to_owned(), "alpha".to_owned())],
        )
        .expect("error delta");
        assert!(
            syncular_client::ssp2::decode_message(&with_error).is_ok(),
            "error-terminated delta must decode cleanly"
        );
        let acks = client2.on_realtime_binary_queued(&with_error);
        assert!(acks.is_empty(), "error-terminated delta must send no ack");
        assert!(
            client2.has_arrears(),
            "error-terminated delta without LiveEnd must keep keeperArrears set"
        );
        assert!(client2.sync_needed());
        drop(client2);

        let reopened2 = SyncClient::open_path_with_identity(
            Some("client-1".to_owned()),
            schema().expect("schema"),
            ClientLimits::default(),
            path_str,
        )
        .expect("reopen3");
        assert!(
            reopened2.has_arrears(),
            "keeperArrears from error-terminated live delta must persist across restart"
        );
    }

    #[test]
    fn graph_table_generations_tracks_kg_and_files_independently() {
        let dir = tempfile::tempdir().expect("tempdir");
        let spec = local(dir.path().join("gens.sqlite"));
        let replica = SyncularReplica::open(spec.clone()).expect("open");

        // Verify local read indexes exist on the opened replica.
        let idx_rows = replica
            .query(
                "SELECT name FROM sqlite_master WHERE type = 'index' AND name LIKE '_keeper_%'",
                &[],
            )
            .expect("index query");
        let idx_names: Vec<&str> = idx_rows
            .iter()
            .filter_map(|row| row.get("name").and_then(Value::as_str))
            .collect();
        for expected in [
            "_keeper_kg_nodes_active_id",
            "_keeper_kg_nodes_active_order",
            "_keeper_kg_node_tags_node_cover",
            "_keeper_kg_node_tags_tag_cover",
            "_keeper_kg_file_refs_node_cover",
            "_keeper_files_entries_drive_rev",
        ] {
            assert!(
                idx_names.contains(&expected),
                "missing local read index {expected}; got {idx_names:?}"
            );
        }

        let wait_rows = |replica: &SyncularReplica, min_rows: u64| {
            let deadline = Instant::now() + Duration::from_secs(2);
            loop {
                if replica.state().rows >= min_rows && replica.graph_table_generations().is_some() {
                    break;
                }
                assert!(
                    Instant::now() < deadline,
                    "timed out waiting for rows >= {min_rows}"
                );
                std::thread::sleep(Duration::from_millis(5));
            }
        };

        let g0 = replica.graph_table_generations().expect("initial gens");
        let r0 = replica.state().rows;

        // 1. Unrelated table (`instance_prefs`) bumps `rows` but neither `kg_gen` nor `files_gen`.
        replica
            .mutate(vec![prefs_row("ana/node-1")])
            .expect("prefs write");
        wait_rows(&replica, r0 + 1);
        let g1 = replica.graph_table_generations().expect("after prefs");
        assert_eq!(g1, g0, "unrelated write must not bump kg_gen or files_gen");

        // 2. `files_entries` write bumps `files_gen` alone.
        let r1 = replica.state().rows;
        let Value::Object(file_vals) = json!({
            "id": "01HF7YB4QR0000000000000001",
            "domain": "alpha",
            "drive_key": "alpha/main",
            "parent_id": "01HF7YB4QR0000000000000000",
            "name": "doc.md",
            "name_fold": "doc.md",
            "kind": "file",
            "content_id": null,
            "size": 10,
            "media_type": "text/markdown",
            "mtime_ms": 1_700_000_000_000_i64,
            "mode": "0644",
            "revision": "1",
            "lifecycle": "live",
            "created_event_id": "01HF7YB4QR0000000000000001",
            "updated_event_id": "01HF7YB4QR0000000000000001",
            "updated_seq": "1",
            "author_actor": "ana",
            "author_client": "dev1",
        }) else {
            unreachable!("literal object");
        };
        replica
            .mutate(vec![RowOp::Upsert {
                table: "files_entries".to_owned(),
                values: file_vals,
                base_version: None,
            }])
            .expect("files write");
        wait_rows(&replica, r1 + 1);
        let g2 = replica.graph_table_generations().expect("after files");
        assert_eq!(g2.0, g1.0, "files write must not bump kg_gen");
        assert!(g2.1 > g1.1, "files write must bump files_gen");

        // 3. `kg_nodes` write bumps `kg_gen` alone.
        let r2 = replica.state().rows;
        let Value::Object(node_vals) = json!({
            "id": "01HF7YB4QR0000000000000002",
            "graph": "alpha",
            "kind": "Resource",
            "title": "Note",
            "description": null,
            "description_source_id": null,
            "properties": "{}",
            "lifecycle": "active",
            "merged_into_id": null,
            "revision": "1",
            "lifecycle_revision": "1",
            "created_event_id": "01HF7YB4QR0000000000000002",
            "updated_event_id": "01HF7YB4QR0000000000000002",
            "author_actor": "ana",
            "author_client": "dev1",
        }) else {
            unreachable!("literal object");
        };
        replica
            .mutate(vec![RowOp::Upsert {
                table: "kg_nodes".to_owned(),
                values: node_vals,
                base_version: None,
            }])
            .expect("kg_nodes write");
        wait_rows(&replica, r2 + 1);
        let g3 = replica.graph_table_generations().expect("after kg_nodes");
        assert!(g3.0 > g2.0, "kg_nodes write must bump kg_gen");
        assert_eq!(g3.1, g2.1, "kg_nodes write must not bump files_gen");

        replica.close();
        assert!(replica.join());
    }
}
