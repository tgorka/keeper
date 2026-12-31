//! The dispatcher a wire transport is handed (story 123.4; MA/AD-5): it
//! calls as `Caller::Wire { door }` and applies the wire's rule to every
//! request, whatever the transport, in the architecture's order. The steps
//! are fixed: no module adds one or runs code before its handler
//! (A2UI/AD-10).
//!
//! 1. the policy is read from the [`WireHost`] at every call; then the
//!    door must be open: the browser door ([`Door::Web`], KD/AD-6) answers
//!    every call, stream and `describe` `REFUSED` (`web_off`) while
//!    `wire.web` is off or `keeper-cli serve` listens — before step 2, so a
//!    `decide`, a `secret` and an unknown id stay identical there too;
//! 2. a `decide` or `secret` operation does not exist: `NOT_FOUND`, the
//!    bytes of an unknown id; then the browser door reaches no `a2ui.*`
//!    operation, read, stream or `present` alike: `REFUSED`
//!    (`surfaces_refused`, KD/AD-6, KD/AD-10), and no `messages.*` one:
//!    `NOT_FOUND`, the bytes of an unknown id (D-53); `describe` through it
//!    lists none of either, and what `app.capabilities` and `app.modules` answer
//!    a door names no `messages.*` it does not reach;
//! 3. (123.3's allow-list is replaced by this rule;)
//! 4. a `write` follows the write mode, the MCP and Web doors capped at
//!    `propose` (at `refuse` on serve, except its explicit opt-in to
//!    MCP memory proposals reviewed by HQ); a
//!    `present` call (A2UI/AD-8) is refused unless the person lets agents
//!    draw surfaces (`wire.surfaces` on keeper's own listener), and otherwise
//!    runs as sent, through the Cli or Mcp door, never as a proposal and
//!    whatever `wire.writes` says; through the Web door it is always
//!    refused (KD/AD-10: the Web UI calls no `a2ui.*`);
//! 5. the entry's `wire_forbid` pointers are `INVALID_ARGUMENT`, and so is
//!    an input its `wire_refuse` refuses — both checked before the write
//!    mode, so they are refused the same way in every mode (123.4-AC4);
//!    then the input must be an object. A module hosted in keeper's window
//!    while no window is attached answers `UNAVAILABLE` (`window_closed`)
//!    here, after every step above and before reach (KD/AD-5, story E02 S2):
//!    with no shell, `keeperd` holds no domain, and reach would answer
//!    `NOT_FOUND` before the sentence that says why;
//! 6. the domain at the entry's pointer must be in the visible set (listed ∩
//!    held ∩ eligible now), and a vault (`Scope::Vault`, 123.8) must be one
//!    the host reaches (ticked ∩ held): anything else is `NOT_FOUND`,
//!    identical bytes;
//!    then what is marked private: an operation that said nothing about it, or
//!    that cannot leave it out, is `REFUSED` (`reads_private`, before the
//!    reach); a read asked for one that is, `REFUSED` (`private`); a write that
//!    touches one runs only in its proposal form, whatever the write mode;
//! 7. the entry's `wire_gate`; `to_proposal` and `wire_fix` where the call
//!    is a proposal;
//! 8. the open-proposal caps, the write burst limit and the `present` rate
//!    ([`PRESENT_LIMIT`] per [`BURST_WINDOW_MS`], both doors together), on
//!    the host's clock: the slot (open count, open bytes, burst, present) is
//!    checked and reserved under one lock before the handler runs, so
//!    concurrent callers cannot all pass the same check; a proposal's slot
//!    becomes the host's record under that lock, or is released when the
//!    call is refused or fails. A `present` call counts against its own rate
//!    only, never the burst or the proposal caps;
//! 9. the idempotency table of commands (a replay takes no slot), then the
//!    handler; every call (and every stream opened) first makes the table
//!    forget what is past [`IDEMPOTENCY_MS`], and an insert keeps it within
//!    [`IDEMPOTENCY_ENTRIES`];
//! 10. a stream ([`WireDispatcher::watch`]) is reached again at each of its
//!     events and every [`STREAM_RECHECK_MS`]: once its door shut (a Web
//!     stream after `wire.web` went off) it ends `REFUSED` (`web_off`), once
//!     its domain or vault left the reach it ends `NOT_FOUND` (123.8), and
//!     once its module's window closed, `UNAVAILABLE` (`window_closed`);
//!     an answer, and each event of a stream, is looked through once more for
//!     what is marked private before it goes out;
//! 11. one log line: operation, class, door, outcome code; for an `a2ui.*`
//!     call also the `surface` and `revision` its answer names (empty when
//!     it names none), never the input.
//!
//! No handler enforces authority: every rule a wire caller cannot escape is
//! data in the catalogue this dispatcher applies (DR-6). The dispatcher
//! checks no A2UI payload: `keeper-a2ui` is the one place that does
//! (A2UI/AD-6).

use std::collections::{HashMap, VecDeque};
use std::future::Future;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use keeper_app_api::{DomainVm, DomainsVm};
use keeper_runtime_api::{
    runtime_only, stream_error, Addressed, BoxStream, Caller, DomainRef, Door, EdgeFacts, Effect,
    ErrorCode, Facts, Fixed, Gate, Handler, Hosted, Kind, Listener, OpError, OpenProposals,
    OperationSpec, Private, ProposalForm, ProposalMade, Reply, Scope, Settled, Unsettled, WireHost,
    WirePolicy, WriteMode,
};
use serde_json::Value;
use tokio::sync::watch;

use crate::{AppInfo, Runtime};

/// At most this many wire-made proposals open per device (DR-11).
pub const MAX_OPEN_PROPOSALS: usize = 20;
/// At most this many bytes of open wire-made changes per device (DR-11).
pub const MAX_OPEN_PROPOSAL_BYTES: u64 = 4 * 1024 * 1024;
/// Writes that reach a handler, per [`BURST_WINDOW_MS`] (DR-11).
pub const BURST_LIMIT: usize = 10;
/// The burst limit's window.
pub const BURST_WINDOW_MS: u64 = 60_000;
/// The idempotency table keeps at most this many commands …
pub const IDEMPOTENCY_ENTRIES: usize = 1_000;
/// … for at most this long (MA/AD-3 *Idempotency*).
pub const IDEMPOTENCY_MS: u64 = 10 * 60_000;
/// How often an open stream is reached again with no event (step 10).
pub const STREAM_RECHECK_MS: u64 = 250;
/// Minimum elapsed time for a `NOT_FOUND` answer from `window.show` (CV/AD-7),
/// holding out-of-reach domains and missing nodes/paths to a uniform floor.
const SHOW_NOT_FOUND_FLOOR: std::time::Duration = std::time::Duration::from_millis(15);
/// `present` calls that reach a handler per [`BURST_WINDOW_MS`], per device,
/// both doors together (A2UI/AD-8): `a2uiPresentMaxPerMinute` of the
/// contract's `syncular/limits.json`, read here because the runtime depends
/// on no A2UI crate (A2UI/AD-1).
pub const PRESENT_LIMIT: usize = contract_number(LIMITS_JSON, b"\"a2uiPresentMaxPerMinute\"");

// A zero bound would refuse every `present` call: refuse to build instead.
const _: () = assert!(
    PRESENT_LIMIT > 0,
    "a2uiPresentMaxPerMinute must be positive"
);

/// The contract's bounds, compiled in.
const LIMITS_JSON: &str = include_str!("../../../../syncular/limits.json");

/// The whole number `key` (with its quotes) names in the JSON `text`.
/// `keeper-jobs-api`'s reader, repeated: the runtime shares no helper with
/// a contract it does not depend on.
const fn contract_number(text: &str, key: &[u8]) -> usize {
    let text = text.as_bytes();
    let mut at = 0;
    while at + key.len() <= text.len() {
        let mut matched = 0;
        while matched < key.len() && text[at + matched] == key[matched] {
            matched += 1;
        }
        if matched == key.len() {
            let mut i = at + matched;
            while i < text.len() && matches!(text[i], b' ' | b'\t' | b'\r' | b'\n' | b':') {
                i += 1;
            }
            let mut value: usize = 0;
            let mut digits = 0;
            while i < text.len() && text[i].is_ascii_digit() {
                value = value * 10 + (text[i] - b'0') as usize;
                i += 1;
                digits += 1;
            }
            assert!(digits > 0, "syncular/limits.json: the key holds no number");
            return value;
        }
        at += 1;
    }
    panic!("syncular/limits.json does not name the key")
}

/// The reasons a wire caller is refused; keeper-wire-api's fixed sentences
/// are keyed by them.
pub mod reason {
    /// `wire.writes = refuse`, or `serve --writes refuse`.
    pub const WRITES_REFUSED: &str = "writes_refused";
    /// A write to a group's domain, in every write mode (D-52).
    pub const GROUP_READ_ONLY: &str = "group_read_only";
    /// A write with no proposal form, where it would be a proposal (A-6).
    pub const NO_PROPOSAL_FORM: &str = "no_proposal_form";
    /// A proposal on a listener that cannot decide one (CR-3, XR-11).
    pub const SERVE_NO_PROPOSALS: &str = "serve_no_proposals";
    /// Too many wire-made proposals open (DR-11).
    pub const OPEN_PROPOSALS: &str = "open_proposals";
    /// Too many writes in a minute (DR-11).
    pub const BURST: &str = "burst";
    /// A domain outside the visible set (step 6).
    pub const UNKNOWN_DOMAIN: &str = "unknown_domain";
    /// An operation a wire caller cannot reach (step 2).
    pub const UNKNOWN_OPERATION: &str = "unknown_operation";
    /// A `present` call while this device does not let agents draw
    /// surfaces, or on `keeper-cli serve` (A2UI/AD-8).
    pub const SURFACES_REFUSED: &str = "surfaces_refused";
    /// Too many `present` calls in a minute (A2UI/AD-8).
    pub const PRESENT_RATE: &str = "present_rate";
    /// One note, file or node its owner marked private was asked for.
    pub const PRIVATE: &str = "private";
    /// An operation that cannot leave out what is marked private.
    pub const READS_PRIVATE: &str = "reads_private";
    /// This device does not hold yet all that the server has told it of the
    /// domain, so what is marked private in it cannot be told.
    pub const STILL_FETCHING: &str = "still_fetching";
    /// Something was marked private while the call was answered.
    pub const MARKS_MOVED: &str = "marks_moved";
    /// A module hosted in keeper's window while no window is attached
    /// (KD/AD-5).
    pub const WINDOW_CLOSED: &str = "window_closed";
    /// A call through the browser door while `wire.web` is off, or where
    /// `keeper-cli serve` listens (KD/AD-6).
    pub const WEB_OFF: &str = "web_off";
}

/// `app.domains`: the one operation whose answer lists domains.
const APP_DOMAINS: &str = "app.domains";

/// The operations whose answers name what keeper is made of: the list in the
/// answer, and whether it names modules rather than their operations.
const NAMING: [(&str, &str, bool); 2] = [
    ("app.capabilities", "operations", false),
    ("app.modules", "modules", true),
];

/// Tells a program where a note of a vault lies, by the note's id: what a vault's
/// folder says about the note is known by its place alone.
const NOTE_PLACE: &str = "notes.history";

/// `link.resolve`: the one operation whose answer names domains it was not
/// asked with as a `{server, domain}` pair (`Scope::App`), so its reach is
/// applied to the answer (KD/AD-8).
const LINK_RESOLVE: &str = keeper_link_api::RESOLVE;

/// Parse the settings strings into a policy (step 1): the one parser the
/// shell and the test composition share. A value that does not parse is the
/// closed default — nothing listed, writes refused, no surface drawn, the
/// browser door shut — never a guess. `wire.surfaces` and `wire.web` read
/// `true` only when they are exactly `on` (no trimming, no case folding) and
/// only on keeper's own listener, [`Listener::App`] or [`Listener::Daemon`]
/// (A2UI/AD-8, KD/AD-11, KD/AD-6).
#[must_use]
pub fn parse_policy(
    listener: Listener,
    domains: Option<&str>,
    group_domains: Option<&str>,
    writes: Option<&str>,
    surfaces: Option<&str>,
    web: Option<&str>,
) -> WirePolicy {
    let pairs = |raw: Option<&str>| -> Vec<DomainRef> {
        raw.map(str::trim)
            .filter(|raw| !raw.is_empty())
            .and_then(|raw| serde_json::from_str::<Vec<DomainVm>>(raw).ok())
            .unwrap_or_default()
            .into_iter()
            .map(|pair| DomainRef::new(pair.server, pair.domain))
            .collect()
    };
    let writes = writes
        .map(str::trim)
        .and_then(WriteMode::parse)
        .unwrap_or(WriteMode::Refuse);
    // A listener with no `propose` mode never holds one (DR-5).
    let writes = if listener == Listener::Serve && writes == WriteMode::Propose {
        WriteMode::Refuse
    } else {
        writes
    };
    WirePolicy {
        listener,
        domains: pairs(domains),
        group_domains: pairs(group_domains),
        writes,
        surfaces: keepers_own(listener) && surfaces == Some("on"),
        web: keepers_own(listener) && web == Some("on"),
    }
}

/// Whether keeper itself listens (its app, or `keeperd`), not `keeper-cli
/// serve`: the listener a person decides proposals and sees surfaces on.
fn keepers_own(listener: Listener) -> bool {
    matches!(listener, Listener::App | Listener::Daemon)
}

/// Whether a `present` call through a door is admitted under `policy`
/// (A2UI/AD-8): the switch is on and keeper itself listens.
fn surfaces(policy: &WirePolicy) -> bool {
    policy.surfaces && keepers_own(policy.listener)
}

/// Whether `door` answers under `policy` (step 1): the Cli and Mcp doors
/// always (the wire itself being on is the listener's matter); the browser
/// door only while `wire.web` is on and keeper itself listens (KD/AD-6).
fn door_open_under(policy: &WirePolicy, door: Door) -> Result<(), OpError> {
    match door {
        Door::Cli | Door::Mcp => Ok(()),
        Door::Web if policy.web && keepers_own(policy.listener) => Ok(()),
        Door::Web => Err(refused(reason::WEB_OFF)),
    }
}

/// A module hosted in keeper's window while no window is attached.
fn window_closed() -> OpError {
    OpError::new(
        ErrorCode::Unavailable,
        reason::WINDOW_CLOSED,
        "keeper's window is not open",
    )
}

/// Parse `wire.vaults` (story 123.8): the ticked vault ids, a JSON list of
/// strings. A value that does not parse ticks none, never a guess.
#[must_use]
pub fn parse_vaults(raw: Option<&str>) -> Vec<String> {
    raw.map(str::trim)
        .filter(|raw| !raw.is_empty())
        .and_then(|raw| serde_json::from_str::<Vec<String>>(raw).ok())
        .unwrap_or_default()
}

/// A host with nothing held, nothing listed and every write refused, on a
/// clock that reads the system time: what a composition with no domains
/// hands the wire.
pub struct ClosedHost(pub Listener);

struct NoFacts;

impl Facts for NoFacts {
    fn node_kind(&self, _: &str) -> Option<String> {
        None
    }
    fn edge(&self, _: &str) -> Option<EdgeFacts> {
        None
    }
}

impl WireHost for ClosedHost {
    fn policy(&self) -> WirePolicy {
        WirePolicy::closed(self.0)
    }
    fn held(&self) -> Vec<DomainRef> {
        Vec::new()
    }
    fn eligible(&self, _: &DomainRef) -> Result<(), String> {
        Err("this device holds no domain".into())
    }
    fn facts(&self, _: &DomainRef) -> Box<dyn Facts + Send + '_> {
        Box::new(NoFacts)
    }
    fn names_private(&self, _: &Addressed, _: &Value, _: bool) -> Result<bool, Unsettled> {
        Err(Unsettled::Behind)
    }
    fn settled(
        &self,
        _: &Addressed,
        _: Option<&Settled>,
        _: Duration,
    ) -> Result<Settled, Unsettled> {
        Err(Unsettled::Behind)
    }
    fn without_private(&self, _: &Addressed, _: Value) -> Result<Option<Value>, Unsettled> {
        Err(Unsettled::Behind)
    }
    fn actor(&self, _: &DomainRef) -> Option<String> {
        None
    }
    fn now_ms(&self) -> u64 {
        system_now_ms()
    }
    fn open_proposals(&self, _: u64) -> OpenProposals {
        OpenProposals::default()
    }
    fn proposed(&self, _: &ProposalMade<'_>) -> Result<(), OpError> {
        Ok(())
    }
}

/// The system clock, in Unix milliseconds.
#[must_use]
pub fn system_now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |elapsed| {
            u64::try_from(elapsed.as_millis()).unwrap_or(u64::MAX)
        })
}

/// The idempotency table's key (m4): the caller kind is always the wire's.
type Key = (Door, String, String);

struct Remembered {
    input: Value,
    at_ms: u64,
    outcome: watch::Receiver<Option<Reply>>,
}

#[derive(Default)]
struct Table {
    entries: HashMap<Key, Remembered>,
    order: VecDeque<Key>,
}

impl Table {
    /// Forget every command older than [`IDEMPOTENCY_MS`], then the oldest
    /// until at most `keep` remain.
    fn prune(&mut self, now_ms: u64, keep: usize) {
        while let Some(key) = self.order.front() {
            let stale = self
                .entries
                .get(key)
                .is_none_or(|e| now_ms.saturating_sub(e.at_ms) > IDEMPOTENCY_MS);
            if !stale && self.order.len() <= keep {
                break;
            }
            if let Some(key) = self.order.pop_front() {
                self.entries.remove(&key);
            }
        }
    }
}

/// What the idempotency table says of a command.
enum Lookup {
    /// The same key with another input.
    Conflict,
    /// The same key and input: its first outcome.
    Wait(watch::Receiver<Option<Reply>>),
    /// A new key: run it, and leave its outcome here.
    Run(watch::Sender<Option<Reply>>, Option<ProposalGuard>),
}

/// In-flight proposal reservations, the sliding write burst window and the
/// sliding `present` window.
#[derive(Default)]
struct Limits {
    in_flight_proposals: usize,
    in_flight_proposal_bytes: u64,
    burst: VecDeque<u64>,
    present: VecDeque<u64>,
}

/// Drop the times of `window` that are a whole window old at `now_ms`.
fn prune_window(window: &mut VecDeque<u64>, now_ms: u64) {
    while window
        .front()
        .is_some_and(|at| now_ms.saturating_sub(*at) >= BURST_WINDOW_MS)
    {
        window.pop_front();
    }
}

impl Limits {
    fn prune_burst(&mut self, now_ms: u64) {
        prune_window(&mut self.burst, now_ms);
    }

    fn prune_present(&mut self, now_ms: u64) {
        prune_window(&mut self.present, now_ms);
    }

    fn release_proposal(&mut self, bytes: u64) {
        self.in_flight_proposals = self.in_flight_proposals.saturating_sub(1);
        self.in_flight_proposal_bytes = self.in_flight_proposal_bytes.saturating_sub(bytes);
    }
}

/// Releases an in-flight proposal reservation if the call exits before
/// handing off to `WireHost::proposed`.
struct ProposalGuard {
    limits: Arc<Mutex<Limits>>,
    bytes: u64,
    armed: bool,
}

impl ProposalGuard {
    fn new(limits: Arc<Mutex<Limits>>, bytes: u64) -> Self {
        Self {
            limits,
            bytes,
            armed: true,
        }
    }

    fn release_locked(&mut self, limits: &mut Limits) {
        if self.armed {
            self.armed = false;
            limits.release_proposal(self.bytes);
        }
    }
}

impl Drop for ProposalGuard {
    fn drop(&mut self) {
        if self.armed {
            self.armed = false;
            let mut limits = self.limits.lock().unwrap_or_else(PoisonError::into_inner);
            limits.release_proposal(self.bytes);
        }
    }
}

/// How the call runs, as steps 4 and 7 decide it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Plan {
    /// As sent.
    Run,
    /// In its proposal form.
    Propose,
    /// Refused on `serve` once the gate has had its say (a verification
    /// keeps its own sentence, FR-2).
    ServeRefuse,
}

/// The wire's view of a runtime.
#[derive(Clone)]
pub struct WireDispatcher {
    runtime: Runtime,
    host: Arc<dyn WireHost>,
    node_context: bool,
    patience: Duration,
    table: Arc<Mutex<Table>>,
    limits: Arc<Mutex<Limits>>,
    /// The T3 conversation the connection's client was started in, as it said
    /// ([`WireDispatcher::from_t3`]).
    t3_thread: Option<Arc<str>>,
    waiting: Waiting,
}

/// `Scope::App` operations declaring `Private::LeavesOut` or `Private::Proposes`
/// whose per-place settlement is explicitly handled by `WireDispatcher`.
pub(crate) const APP_MULTI_PLACE: &[&str] = &["notes.vaults"];

/// `Scope::Domain` operations that read only local device metadata on disk and
/// never touch the domain's synced replica.
const DISK_ONLY_DOMAIN_OPS: &[&str] = &["accounts.domains"];

/// Whether an operation addressing a domain or vault must wait for that place's
/// replica to settle before running (every non-`NotReached` domain/vault op
/// except pure disk-only operations).
fn needs_settled(spec: &OperationSpec) -> bool {
    !matches!(spec.private, Private::NotReached) && !DISK_ONLY_DOMAIN_OPS.contains(&spec.id)
}

/// How many calls wait at a time for one domain of which more is to come.
const WAITING: usize = 32;

/// How many calls wait for each place.
#[derive(Clone, Default)]
struct Waiting(Arc<Mutex<HashMap<String, usize>>>);

/// One of them, until it is dropped.
struct Waits {
    of: Waiting,
    place: String,
}

impl Waiting {
    fn enter(&self, place: &Addressed) -> Option<Waits> {
        let place = match place {
            Addressed::Domain(domain) => format!("{} {}", domain.server, domain.domain),
            Addressed::Vault(vault) => vault.clone(),
        };
        let mut all = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let waiting = all.entry(place.clone()).or_default();
        if *waiting >= WAITING {
            return None;
        }
        *waiting += 1;
        Some(Waits {
            of: self.clone(),
            place,
        })
    }
}

impl Drop for Waits {
    fn drop(&mut self) {
        let mut all = self.of.0.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(waiting) = all.get_mut(&self.place) {
            *waiting -= 1;
            if *waiting == 0 {
                all.remove(&self.place);
            }
        }
    }
}

/// How long a call waits until this device holds all it was told of: a round with
/// the server takes a fraction of a second, and the wire gives a query thirty.
const PATIENCE: Duration = Duration::from_millis(if cfg!(test) { 300 } else { 8_000 });

/// How often a stream looks whether its place is whole again.
const STREAM_LOOK: Duration = Duration::from_millis(200);
/// How often a read is made again, at most, while marks go on coming.
const READS: usize = 3;

fn panicked() -> OpError {
    OpError::new(ErrorCode::Internal, "handler", "panicked")
}

fn unsettled(why: Unsettled) -> OpError {
    let reason = match why {
        Unsettled::Behind => reason::STILL_FETCHING,
        Unsettled::Moved => reason::MARKS_MOVED,
    };
    OpError::new(ErrorCode::Unavailable, reason, reason)
}

fn refused(reason: &str) -> OpError {
    OpError::new(ErrorCode::Refused, reason, reason)
}

fn not_found(reason: &str) -> OpError {
    OpError::new(ErrorCode::NotFound, reason, reason)
}

fn exhausted(reason: &str) -> OpError {
    OpError::new(ErrorCode::ResourceExhausted, reason, reason)
}

/// The `(server, domain)` pair at `pointer`, or the field that is wrong.
fn domain_at(input: &Value, pointer: &str) -> Result<DomainRef, OpError> {
    let pair = input.pointer(pointer);
    let text = |key: &str| pair.and_then(|p| p.get(key)).and_then(Value::as_str);
    match (text("server"), text("domain")) {
        (Some(server), Some(domain)) => Ok(DomainRef::new(server, domain)),
        _ => Err(OpError::invalid_argument(
            pointer,
            "a (server, domain) pair",
        )),
    }
}

/// Set `pointer` in `value` (an object path), creating nothing above it but
/// its last key.
fn set_pointer(value: &mut Value, pointer: &str, to: Value) -> Result<(), OpError> {
    let (parent, key) = pointer
        .rsplit_once('/')
        .ok_or_else(|| OpError::new(ErrorCode::Internal, "wire_fix", pointer))?;
    let holder = if parent.is_empty() {
        Some(value)
    } else {
        value.pointer_mut(parent)
    };
    match holder.and_then(Value::as_object_mut) {
        Some(object) => {
            object.insert(key.to_owned(), to);
            Ok(())
        }
        None => Err(OpError::invalid_argument(parent, "not an object")),
    }
}

impl WireDispatcher {
    pub(crate) fn new(runtime: Runtime, host: Arc<dyn WireHost>) -> Self {
        Self {
            runtime,
            host,
            node_context: false,
            patience: PATIENCE,
            table: Arc::new(Mutex::new(Table::default())),
            limits: Arc::new(Mutex::new(Limits::default())),
            t3_thread: None,
            waiting: Waiting::default(),
        }
    }

    /// Override how long a call waits for a behind replica to settle before
    /// answering `still_fetching`.
    #[must_use]
    pub fn with_patience(mut self, patience: Duration) -> Self {
        self.patience = patience;
        self
    }

    /// Opt in to HQ-reviewed memory proposals on a standalone node. This is
    /// set at composition time, never by a wire request or a stored write mode.
    #[must_use]
    pub fn with_node_context(mut self) -> Self {
        self.node_context = true;
        self
    }

    /// The same dispatcher over `runtime`: the host, the idempotency table
    /// and the limits (burst, present, open proposals) are this one's,
    /// shared, so a composition root that makes another runtime live keeps
    /// them — a `call_id` replayed after it answers from the table, and no
    /// limit starts over.
    #[must_use]
    pub fn with_runtime(&self, runtime: Runtime) -> Self {
        Self {
            runtime,
            host: Arc::clone(&self.host),
            node_context: self.node_context,
            patience: self.patience,
            table: Arc::clone(&self.table),
            limits: Arc::clone(&self.limits),
            t3_thread: self.t3_thread.clone(),
            waiting: self.waiting.clone(),
        }
    }

    /// The same dispatcher asking `host`: the runtime, the idempotency table
    /// and the limits are this one's, shared. A composition root hands one
    /// call the host of the binding it dispatches on, so every step of that
    /// call reads one binding.
    #[must_use]
    pub fn with_host(&self, host: Arc<dyn WireHost>) -> Self {
        Self {
            runtime: self.runtime.clone(),
            host,
            node_context: self.node_context,
            patience: self.patience,
            table: Arc::clone(&self.table),
            limits: Arc::clone(&self.limits),
            t3_thread: self.t3_thread.clone(),
            waiting: self.waiting.clone(),
        }
    }

    /// The same dispatcher for the calls of a connection whose client was
    /// started in the T3 conversation `t3_thread`, by its own word
    /// (A2UI/AD-19). A `present` handler is told it, and nothing else reads it:
    /// no step of a call looks at it, and a call sent again answers what the
    /// first did, whichever conversation it comes from.
    #[must_use]
    pub fn from_t3(&self, t3_thread: Option<Arc<str>>) -> Self {
        Self {
            t3_thread,
            ..self.clone()
        }
    }

    /// The running binary's version and catalogue digest.
    #[must_use]
    pub fn info(&self) -> &AppInfo {
        &self.runtime.inner.info
    }

    /// The host this dispatcher asks.
    #[must_use]
    pub fn host(&self) -> &Arc<dyn WireHost> {
        &self.host
    }

    /// Every call's first step: the idempotency table forgets what is past
    /// [`IDEMPOTENCY_MS`] whatever is called, so a remembered input (a
    /// presented owner token among them) stays no longer than that while
    /// the wire is in use.
    fn forget_stale(&self) {
        let now_ms = self.host.now_ms();
        self.table
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .prune(now_ms, IDEMPOTENCY_ENTRIES);
    }

    /// How many commands the idempotency table remembers now: at most
    /// [`IDEMPOTENCY_ENTRIES`], none older than [`IDEMPOTENCY_MS`] after
    /// any call.
    #[must_use]
    pub fn remembered_commands(&self) -> usize {
        self.table
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .entries
            .len()
    }

    /// `id`'s declaration when a wire caller may reach it, else `None`:
    /// every `read`, `present` and `write`; never a `decide` or a `secret`
    /// (step 2). A `present` operation is reachable whatever the switch, so
    /// `describe` lists it and says how it lands (`write_as`); step 4
    /// refuses the call while the switch is off (A2UI/AD-8).
    #[must_use]
    pub fn reachable(&self, id: &str) -> Option<&'static OperationSpec> {
        let entry = self.runtime.inner.operations.get(id)?;
        let spec = entry.spec;
        matches!(
            (&entry.handler, spec.effect),
            (Handler::Read(_) | Handler::Stream(_), Effect::Read)
                | (Handler::Present(_), Effect::Present)
                | (Handler::Write(_), Effect::Write)
        )
        .then_some(spec)
    }

    /// Where operation `id`'s module runs now (KD/AD-5): `describe` marks a
    /// shell-hosted one, and the dispatcher answers `window_closed` for one
    /// whose shell is not attached. An unknown id is [`Hosted::Here`].
    #[must_use]
    pub fn hosted(&self, id: &str) -> Hosted {
        self.runtime
            .inner
            .operations
            .get(id)
            .map_or(Hosted::Here, |entry| entry.module.hosted())
    }

    /// Everything a wire caller may reach, sorted by id (`describe`).
    #[must_use]
    pub fn reachable_operations(&self) -> Vec<&'static OperationSpec> {
        self.runtime
            .inner
            .operations
            .keys()
            .filter_map(|id| self.reachable(id))
            .collect()
    }

    // The one exception to serve's refusal. Pin the operation and its form
    // so a write converted to a proposal can never enter through this path.
    fn node_proposal(&self, policy: &WirePolicy, door: Door, spec: &OperationSpec) -> bool {
        self.node_context
            && policy.listener == Listener::Serve
            && policy.writes == WriteMode::Refuse
            && door == Door::Mcp
            && spec.id == "files.memory_propose"
            && spec.kind == Kind::Command
            && spec.effect == Effect::Write
            && spec.scope == Scope::Domain("/target")
            && spec.proposal == ProposalForm::Itself
    }

    /// The write mode a write through `door` gets under `policy` (step 4).
    fn mode(policy: &WirePolicy, door: Door) -> WriteMode {
        let cap = match (door, policy.listener) {
            (Door::Cli, _) => WriteMode::Apply,
            (Door::Mcp | Door::Web, Listener::App | Listener::Daemon) => WriteMode::Propose,
            (Door::Mcp | Door::Web, Listener::Serve) => WriteMode::Refuse,
        };
        policy.writes.min(cap)
    }

    /// Only the CLI door reaches the device-wide close check, and no door lists it
    /// ([`Self::door_lists`]).
    /// The browser door additionally reaches no
    /// `a2ui.*` operation (KD/AD-6: agent surfaces live in keeper's window
    /// only) and no `messages.*` one (D-53: a web page leaves no draft).
    /// `describe` through a door lists only what it reaches.
    #[must_use]
    pub fn door_reaches(door: Door, id: &str) -> bool {
        Self::door_reach(door, id).is_ok()
    }

    /// Whether `describe` and `app.capabilities` name an operation to `door`: what it reaches,
    /// but for the close check. An older `keeper-cli` makes its verbs from the list and ends with
    /// `0` whatever is answered, which there would say that keeper may be closed. Whoever knows
    /// the question asks it unlisted.
    #[must_use]
    pub fn door_lists(door: Door, id: &str) -> bool {
        id != keeper_app_api::SAFE_TO_CLOSE && Self::door_reaches(door, id)
    }

    /// [`Self::door_reaches`] as the answer a transport gives for an
    /// operation `door` does not reach: `REFUSED` (`surfaces_refused`) for
    /// `a2ui.*`, and for `messages.*` the `NOT_FOUND` of an unknown id, so a
    /// web page does not learn that it exists. [`Self::call`] and
    /// [`Self::watch`] answer the same. A transport asks it after the id is
    /// known to exist and before it checks the frame's kind against the
    /// operation's, so a mismatched frame for a hidden operation says no more
    /// than a matching one.
    pub fn door_reach(door: Door, id: &str) -> Result<(), OpError> {
        let module = id.split_once('.').map_or(id, |(module, _)| module);
        match (door, module) {
            (Door::Mcp | Door::Web, _) if id == keeper_app_api::SAFE_TO_CLOSE => {
                Err(not_found(reason::UNKNOWN_OPERATION))
            }
            (Door::Web, crate::PRESENT_MODULE) => Err(refused(reason::SURFACES_REFUSED)),
            (Door::Web, _) if id == crate::WINDOW_SHOW_OP => Err(refused(reason::SURFACES_REFUSED)),
            (Door::Web, crate::MESSAGES_MODULE) => Err(not_found(reason::UNKNOWN_OPERATION)),
            _ => Ok(()),
        }
    }

    /// Whether `door` answers now (step 1, KD/AD-6): `Ok` for the Cli and
    /// Mcp doors, and for the browser door while `wire.web` is on and keeper
    /// itself listens; otherwise `REFUSED` (`web_off`). A transport asks it
    /// before `describe`, as [`Self::call`] and [`Self::watch`] do first.
    pub fn door_open(&self, door: Door) -> Result<(), OpError> {
        door_open_under(&self.host.policy(), door)
    }

    /// How `describe` says a write through `door` would land now:
    /// `refused`, `proposal` or `change`; for a `present` operation `change`
    /// while the switch admits it and `refused` otherwise, through the Cli
    /// or Mcp door (A2UI/AD-8), and always `refused` through the Web door
    /// (KD/AD-10); `None` for a read (SR-18).
    #[must_use]
    pub fn write_as(&self, door: Door, spec: &OperationSpec) -> Option<&'static str> {
        if spec.effect == Effect::Present {
            let admitted = door != Door::Web && surfaces(&self.host.policy());
            return Some(if admitted { "change" } else { "refused" });
        }
        if spec.effect != Effect::Write {
            return None;
        }
        let policy = self.host.policy();
        let serve = policy.listener == Listener::Serve;
        Some(match Self::mode(&policy, door) {
            WriteMode::Refuse if self.node_proposal(&policy, door, spec) => "proposal",
            WriteMode::Refuse => "refused",
            WriteMode::Propose if spec.proposal == ProposalForm::None => "refused",
            WriteMode::Propose => "proposal",
            WriteMode::Apply if spec.proposal == ProposalForm::Itself && serve => "refused",
            WriteMode::Apply if spec.proposal == ProposalForm::Itself => "proposal",
            WriteMode::Apply => "change",
        })
    }

    /// The visible set under `policy`: listed ∩ held ∩ eligible now.
    fn visible_set(&self, policy: &WirePolicy) -> Vec<DomainRef> {
        self.host
            .held()
            .into_iter()
            .filter(|d| self.own(policy, d) || self.groups(policy, d))
            .collect()
    }

    fn visible(&self, policy: &WirePolicy, domain: &DomainRef) -> bool {
        self.host.held().contains(domain)
            && (self.own(policy, domain) || self.groups(policy, domain))
    }

    /// `domain` is listed as the person's own, and is.
    fn own(&self, policy: &WirePolicy, domain: &DomainRef) -> bool {
        policy.domains.contains(domain) && self.host.eligible(domain).is_ok()
    }

    /// `domain` is listed as a group's, and is (D-52). Neither list stands in
    /// for the other: a domain whose kind changed is in neither.
    fn groups(&self, policy: &WirePolicy, domain: &DomainRef) -> bool {
        policy.group_domains.contains(domain) && self.host.group_eligible(domain).is_ok()
    }

    /// Dispatch `id` for a wire caller through `door`; `call_id` keys a
    /// command's idempotency.
    pub async fn call(&self, door: Door, call_id: &str, id: &str, input: Value) -> Reply {
        self.forget_stale();
        let class = self
            .reachable(id)
            .map_or("none", |spec| spec.effect.as_str());
        let answer = self.dispatch(door, call_id, id, input).await;
        let outcome = answer.as_ref().map_or_else(|e| e.code.as_str(), |_| "OK");
        // Step 11: one line; no input, no output. An `a2ui.*` line names the
        // surface and revision its answer gives — values the store
        // validated — and never reads the input (A2UI/AD-10).
        let module = id.split_once('.').map_or(id, |(module, _)| module);
        if module == crate::PRESENT_MODULE {
            let field = |name: &str| {
                answer
                    .as_ref()
                    .ok()
                    .and_then(|value| value.get(name))
                    .map_or_else(String::new, |value| match value {
                        Value::String(text) => text.clone(),
                        Value::Number(number) => number.to_string(),
                        _ => String::new(),
                    })
            };
            let surface = field("surface_id");
            let revision = field("revision");
            tracing::info!(
                target: "keeper::wire",
                operation = id,
                class,
                door = ?door,
                outcome,
                surface = surface.as_str(),
                revision = revision.as_str(),
                "wire call"
            );
        } else {
            tracing::info!(
                target: "keeper::wire",
                operation = id,
                class,
                door = ?door,
                outcome,
                "wire call"
            );
        }
        answer
    }

    async fn dispatch(&self, door: Door, call_id: &str, id: &str, input: Value) -> Reply {
        // 1. The policy of this call, and the door it came through.
        let policy = self.host.policy();
        door_open_under(&policy, door)?;
        // 2. decide and secret do not exist.
        let Some(spec) = self.reachable(id) else {
            return Err(not_found(reason::UNKNOWN_OPERATION));
        };
        // 2 (last part). The browser door reaches no agent surface and no
        // draft.
        Self::door_reach(door, spec.id)?;
        // 5 (first part). What a wire caller may not set, in every mode.
        if let Some(pointer) = spec.wire_forbid.iter().find(|p| input.pointer(p).is_some()) {
            return Err(OpError::invalid_argument(
                *pointer,
                "set by keeper, never by a caller",
            ));
        }
        // What a wire caller may not ask for, in every mode.
        if let Some(refuse) = spec.wire_refuse {
            refuse(&input)?;
        }
        // 4. A `present` call runs as sent only while the person lets agents
        // draw surfaces on keeper's own listener; it never becomes a
        // proposal and never reads the write mode (A2UI/AD-8). The browser
        // door draws no agent surface (KD/AD-10).
        let present = spec.effect == Effect::Present;
        if present && (door == Door::Web || !surfaces(&policy)) {
            return Err(refused(reason::SURFACES_REFUSED));
        }
        // 4. The write mode.
        let mut plan = Plan::Run;
        let node_proposal = self.node_proposal(&policy, door, spec);
        if spec.effect == Effect::Write {
            match Self::mode(&policy, door) {
                WriteMode::Refuse if node_proposal => plan = Plan::Propose,
                WriteMode::Refuse if policy.writes == WriteMode::Refuse => {
                    return Err(refused(reason::WRITES_REFUSED));
                }
                WriteMode::Refuse => plan = Plan::ServeRefuse,
                WriteMode::Propose if spec.proposal == ProposalForm::None => {
                    return Err(refused(reason::NO_PROPOSAL_FORM));
                }
                WriteMode::Propose => plan = Plan::Propose,
                WriteMode::Apply => {}
            }
        }
        // 5. The input is an object.
        if !input.is_object() {
            return Err(OpError::invalid_argument("", "the input is not an object"));
        }
        // The hosted step (KD/AD-5): a shell-hosted module with no window
        // attached says so, after every step above and before reach.
        if self.hosted(spec.id) == (Hosted::Shell { attached: false }) {
            return Err(window_closed());
        }
        // CV/AD-7: for `window.show`, an out-of-reach domain and a missing
        // node/path in an in-reach domain must consume the same rate count and
        // hold a uniform timing floor. Defer `reach` until after step 8/9's
        // present-rate reservation and idempotency insert.
        let defer_reach = spec.id == crate::WINDOW_SHOW_OP;
        let show_begun = defer_reach.then(std::time::Instant::now);
        if spec.private == Private::Undeclared {
            return Err(refused(reason::READS_PRIVATE));
        }
        // 6. The reach.
        let domain = if defer_reach {
            None
        } else {
            self.reach(&policy, spec, &input)?
        };
        // A group's domain is read, never changed, and no proposal is made
        // to it either (D-52).
        if spec.effect == Effect::Write && domain.as_ref().is_some_and(|d| !self.own(&policy, d)) {
            return Err(refused(reason::GROUP_READ_ONLY));
        }
        // What is marked private: nobody here hears of it, and only the person
        // changes it. Settle before `Private::Refuses` too so a behind drive
        // never answers anything other than `still_fetching`.
        let mut private = false;
        let mut gated = false;
        let place = addressed(spec, domain.as_ref(), &input);
        let mut settled = None;
        if let Some(place) = &place {
            settled = self.settled(spec, place, None).await?;
            if spec.private == Private::Refuses {
                return Err(refused(reason::READS_PRIVATE));
            }
            private = self.names_private(spec, place, &input).await?
                || self.changes_private_note(door, spec, place, &input).await?;
        } else if spec.private == Private::Refuses {
            return Err(refused(reason::READS_PRIVATE));
        }
        if private {
            if spec.effect != Effect::Write {
                return Err(refused(reason::PRIVATE));
            }
            if plan == Plan::Run {
                if spec.proposal == ProposalForm::None {
                    return Err(refused(reason::PRIVATE));
                }
                plan = Plan::Propose;
                gated = true;
            }
        }
        // 7. The gate.
        if let Some(gate) = spec.wire_gate {
            let verdict = match &domain {
                Some(domain) => gate(&input, &*self.host.facts(domain)),
                None => gate(&input, &NoFacts),
            };
            match verdict {
                Gate::Pass => {}
                Gate::Refuse(reason) => return Err(refused(&reason)),
                // A `present` call is never a proposal (A2UI/AD-8).
                Gate::ProposeOnly(_) if present => {
                    return Err(refused(reason::NO_PROPOSAL_FORM));
                }
                Gate::ProposeOnly(_) => {
                    if plan == Plan::Run {
                        plan = Plan::Propose;
                        gated = true;
                    }
                }
            }
        }
        if plan == Plan::ServeRefuse {
            return Err(refused(reason::SERVE_NO_PROPOSALS));
        }
        let proposal = plan == Plan::Propose || spec.proposal == ProposalForm::Itself;
        if proposal && policy.listener == Listener::Serve && !node_proposal {
            return Err(refused(reason::SERVE_NO_PROPOSALS));
        }
        let now_ms = self.host.now_ms();
        let (target, sent) = if proposal {
            self.proposal_form(spec, &input, domain.as_ref(), now_ms)?
        } else {
            (spec, input.clone())
        };
        // A proposal's size: its `change` (the graph's), else the whole
        // input it sends (a file's inline bytes, 123.7). Only a proposal's
        // size is counted (DR-11).
        let change_bytes = match (proposal, sent.get("change")) {
            (false, _) => 0,
            (true, Some(change)) => change.to_string().len() as u64,
            (true, None) => sent.to_string().len() as u64,
        };
        let write = spec.effect == Effect::Write;
        let made = Made {
            requested: spec.id,
            proposal,
            domain,
            door,
            at_ms: now_ms,
            expires_at_ms: sent.get("expires_at_ms").and_then(Value::as_u64),
            change_bytes,
            gated,
            place,
            settled,
            private,
        };
        // 8 & 9. Limits and the idempotency table, then the handler.
        // Lock order is always `table` -> `limits` so replays of an in-flight
        // or completed `call_id` never consume or stall on a second slot.
        if spec.kind != Kind::Command {
            let guard = self.reserve_limits(now_ms, proposal, change_bytes, write, present)?;
            return self.run(target, sent, &made, &policy, guard).await;
        }
        let key: Key = (door, spec.id.to_owned(), call_id.to_owned());
        let lookup = {
            let mut table = self.table.lock().unwrap_or_else(PoisonError::into_inner);
            table.prune(now_ms, IDEMPOTENCY_ENTRIES);
            match table.entries.get(&key) {
                Some(first) if first.input != input => Ok(Lookup::Conflict),
                Some(first) => Ok(Lookup::Wait(first.outcome.clone())),
                None => match self.reserve_limits(now_ms, proposal, change_bytes, write, present) {
                    Ok(guard) => {
                        // Room for this one: the table never holds more
                        // than its bound, even right after an insert.
                        table.prune(now_ms, IDEMPOTENCY_ENTRIES - 1);
                        let (tx, rx) = watch::channel(None);
                        table.entries.insert(
                            key.clone(),
                            Remembered {
                                input,
                                at_ms: now_ms,
                                outcome: rx,
                            },
                        );
                        table.order.push_back(key.clone());
                        Ok(Lookup::Run(tx, guard))
                    }
                    Err(err) => Err(err),
                },
            }
        }?;
        let mut outcome = match lookup {
            Lookup::Conflict => {
                return Err(OpError::invalid_argument(
                    "/call_id",
                    "this call_id was sent with another input",
                ));
            }
            Lookup::Wait(outcome) => outcome,
            Lookup::Run(tx, guard) => {
                // The handler runs in a task the dispatcher owns: a command
                // that started runs to its end and leaves its outcome here,
                // whoever stopped waiting for it.
                let this = self.clone();
                let task = tokio::spawn(async move {
                    let answer = if defer_reach {
                        match this.shown(&policy, spec, &sent).await {
                            Ok(shown_place) => {
                                let mut made = made;
                                if let Some((place, was)) = shown_place {
                                    made.place = Some(place);
                                    made.settled = was;
                                }
                                let answer = this.run(target, sent, &made, &policy, guard).await;
                                if let (Some(place), Some(was)) =
                                    (&made.place, made.settled.clone())
                                {
                                    match this.settled(spec, place, Some(was)).await {
                                        Ok(Some(now)) if now.is_broken => {
                                            Err(unsettled(Unsettled::Behind))
                                        }
                                        Ok(_) => answer,
                                        Err(err) => Err(err),
                                    }
                                } else {
                                    answer
                                }
                            }
                            Err(err) => Err(err),
                        }
                    } else {
                        this.run(target, sent, &made, &policy, guard).await
                    };
                    if let (Some(begun), Err(err)) = (show_begun, &answer) {
                        if err.code == ErrorCode::NotFound {
                            if let Some(left) = SHOW_NOT_FOUND_FLOOR.checked_sub(begun.elapsed()) {
                                tokio::time::sleep(left).await;
                            }
                        }
                    }
                    let _ = tx.send(Some(answer.clone()));
                    answer
                });
                return match task.await {
                    Ok(answer) => answer,
                    Err(_) => Err(OpError::new(ErrorCode::Internal, "handler", "panicked")),
                };
            }
        };
        let first = outcome
            .wait_for(Option::is_some)
            .await
            .map(|answer| answer.clone());
        match first {
            Ok(answer) => answer
                .unwrap_or_else(|| Err(OpError::new(ErrorCode::Internal, "idempotency", "empty"))),
            Err(_) => {
                self.table
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner)
                    .entries
                    .remove(&key);
                Err(OpError::new(
                    ErrorCode::Unavailable,
                    "connection_ended",
                    "the first call ended without an outcome",
                ))
            }
        }
    }

    /// Step 7's proposal form: `to_proposal` for a `Via` write, then the
    /// form's `wire_fix`.
    fn proposal_form(
        &self,
        spec: &'static OperationSpec,
        input: &Value,
        domain: Option<&DomainRef>,
        now_ms: u64,
    ) -> Result<(&'static OperationSpec, Value), OpError> {
        let (target, mut sent) = match spec.proposal {
            ProposalForm::Itself => (spec, input.clone()),
            ProposalForm::Via(form) => {
                let target = self
                    .reachable(form)
                    .filter(|t| t.effect == Effect::Write)
                    .ok_or_else(|| refused(reason::NO_PROPOSAL_FORM))?;
                let to_proposal = spec
                    .to_proposal
                    .ok_or_else(|| refused(reason::NO_PROPOSAL_FORM))?;
                (target, to_proposal(input)?)
            }
            ProposalForm::None => return Err(refused(reason::NO_PROPOSAL_FORM)),
        };
        for (pointer, fixed) in target.wire_fix {
            let value = match fixed {
                Fixed::DeviceActor => {
                    let actor = domain
                        .and_then(|d| self.host.actor(d))
                        .ok_or_else(|| not_found(reason::UNKNOWN_DOMAIN))?;
                    Value::from(vec![actor])
                }
                Fixed::Null => Value::Null,
                Fixed::FreshUlid => Value::from(ulid::Ulid::new().to_string()),
                Fixed::ExpiresIn(ms) => Value::from(now_ms.saturating_add(*ms)),
            };
            set_pointer(&mut sent, pointer, value)?;
        }
        Ok((target, sent))
    }

    fn reserve_limits(
        &self,
        now_ms: u64,
        proposal: bool,
        change_bytes: u64,
        write: bool,
        present: bool,
    ) -> Result<Option<ProposalGuard>, OpError> {
        if present {
            // Its own window only: never the burst, never the proposal caps.
            let mut limits = self.limits.lock().unwrap_or_else(PoisonError::into_inner);
            limits.prune_present(now_ms);
            if limits.present.len() >= PRESENT_LIMIT {
                return Err(exhausted(reason::PRESENT_RATE));
            }
            limits.present.push_back(now_ms);
            return Ok(None);
        }
        if !proposal && !write {
            return Ok(None);
        }
        let mut limits = self.limits.lock().unwrap_or_else(PoisonError::into_inner);
        if proposal {
            let open = self.host.open_proposals(now_ms);
            if open.count.saturating_add(limits.in_flight_proposals) >= MAX_OPEN_PROPOSALS
                || open
                    .bytes
                    .saturating_add(limits.in_flight_proposal_bytes)
                    .saturating_add(change_bytes)
                    > MAX_OPEN_PROPOSAL_BYTES
            {
                return Err(exhausted(reason::OPEN_PROPOSALS));
            }
        }
        if write {
            limits.prune_burst(now_ms);
            if limits.burst.len() >= BURST_LIMIT {
                return Err(exhausted(reason::BURST));
            }
        }
        let guard = if proposal {
            limits.in_flight_proposals = limits.in_flight_proposals.saturating_add(1);
            limits.in_flight_proposal_bytes =
                limits.in_flight_proposal_bytes.saturating_add(change_bytes);
            Some(ProposalGuard::new(Arc::clone(&self.limits), change_bytes))
        } else {
            None
        };
        if write {
            limits.burst.push_back(now_ms);
        }
        Ok(guard)
    }

    /// Whether `input` names something of `place` that is marked private, off
    /// the async workers. A question nobody could answer is answered yes.
    async fn names_private(
        &self,
        spec: &OperationSpec,
        place: &Addressed,
        input: &Value,
    ) -> Result<bool, OpError> {
        let changes = match spec.private {
            Private::CarriesNone | Private::NotReached => return Ok(false),
            Private::Proposes => true,
            Private::Undeclared | Private::LeavesOut | Private::Refuses => false,
        };
        let (host, place, input) = (Arc::clone(&self.host), place.clone(), input.clone());
        tokio::task::spawn_blocking(move || host.names_private(&place, &input, changes))
            .await
            .map_err(|_| OpError::new(ErrorCode::Internal, "handler", "panicked"))?
            .map_err(unsettled)
    }

    /// [`WireHost::settled`] of `domain`, for what answers beside this dispatcher.
    ///
    /// # Errors
    ///
    /// Why it cannot be told.
    pub fn settled_in(
        &self,
        domain: &DomainRef,
        was: Option<&Settled>,
        patience: Duration,
    ) -> Result<Settled, Unsettled> {
        let place = Addressed::Domain(domain.clone());
        self.host.settled(&place, was, patience)
    }

    /// [`WireHost::without_private`] of `domain`, for what answers beside this dispatcher.
    ///
    /// # Errors
    ///
    /// Why it cannot be told yet.
    pub fn without_private_in(
        &self,
        domain: &DomainRef,
        answer: Value,
    ) -> Result<Option<Value>, Unsettled> {
        let place = Addressed::Domain(domain.clone());
        self.host.without_private(&place, answer)
    }

    /// What is marked private in `place` once this device holds all it was told of,
    /// for an operation whose answer goes by that.
    async fn settled(
        &self,
        spec: &OperationSpec,
        place: &Addressed,
        was: Option<Settled>,
    ) -> Result<Option<Settled>, OpError> {
        if !needs_settled(spec) {
            return Ok(None);
        }
        let look = |patience| {
            let (host, place, was) = (Arc::clone(&self.host), place.clone(), was.clone());
            async move {
                let look = move || host.settled(&place, was.as_ref(), patience);
                tokio::task::spawn_blocking(look)
                    .await
                    .map_err(|_| panicked())
            }
        };
        match look(Duration::ZERO).await? {
            // Few wait for one domain, so that the others' calls find room.
            Err(Unsettled::Behind) => {
                let Some(_waits) = self.waiting.enter(place) else {
                    return Err(unsettled(Unsettled::Behind));
                };
                look(self.patience).await?
            }
            looked => looked,
        }
        .map(Some)
        .map_err(unsettled)
    }

    /// What `read` answers, of rows in which nothing was marked meanwhile: what was
    /// read before a mark came is no answer any more, and is read again.
    async fn read<F: Future<Output = Reply>>(
        &self,
        spec: &OperationSpec,
        made: &Made,
        read: impl Fn() -> F,
    ) -> Reply {
        let (Some(place), Some(mut was)) = (&made.place, made.settled.clone()) else {
            return read().await;
        };
        let mut answer = read().await;
        for left in (0..READS).rev() {
            match self.settled(spec, place, Some(was.clone())).await {
                Ok(Some(now)) if !now.is_broken => return answer,
                // Refused each time: whether this one is whole nobody can say.
                Ok(Some(_)) if left == 0 => break,
                Ok(Some(now)) => was = now,
                Ok(None) => return answer,
                Err(error) if left == 0 || error.reason == reason::STILL_FETCHING => {
                    return Err(error)
                }
                Err(_) => match self.settled(spec, place, None).await? {
                    Some(now) => was = now,
                    None => return answer,
                },
            }
            answer = read().await;
        }
        Err(unsettled(Unsettled::Behind))
    }

    /// Whether `input` changes a note of a vault that is private by where it lies.
    /// The note is named by its id, so its module says first where that is.
    async fn changes_private_note(
        &self,
        door: Door,
        spec: &OperationSpec,
        place: &Addressed,
        input: &Value,
    ) -> Result<bool, OpError> {
        let (Addressed::Vault(vault), Effect::Write) = (place, spec.effect) else {
            return Ok(false);
        };
        let Some(note) = input.get("note") else {
            return Ok(false);
        };
        let entry = self.runtime.inner.operations.get(NOTE_PLACE);
        let Some(Handler::Read(history)) = entry.map(|entry| &entry.handler) else {
            return Ok(true);
        };
        let context = runtime_only::context(Caller::Wire { door }, runtime_only::read());
        let asked = serde_json::json!({ "vault": vault, "note": note, "limit": 1 });
        let answer = history(context, asked).await?;
        let Some(path) = answer.get("path") else {
            return Ok(true);
        };
        let lies = serde_json::json!({ "vault": vault, "path": path });
        self.names_private(spec, place, &lies).await
    }

    /// The reach of a `present` call and what it may show, which are asked once
    /// it has its place in the rate ([`crate::WINDOW_SHOW_OP`]).
    async fn shown(
        &self,
        policy: &WirePolicy,
        spec: &OperationSpec,
        input: &Value,
    ) -> Result<Option<(Addressed, Option<Settled>)>, OpError> {
        let domain = self.reach(policy, spec, input)?;
        if let Some(place) = addressed(spec, domain.as_ref(), input) {
            let was = self.settled(spec, &place, None).await?;
            if self.names_private(spec, &place, input).await? {
                return Err(refused(reason::PRIVATE));
            }
            return Ok(Some((place, was)));
        }
        Ok(None)
    }

    /// `notes.vaults` is `Scope::App` over multiple vaults: snapshot each
    /// reachable vault's marks before reading, re-verify after reading (retrying
    /// when a mark moves or is broken mid-read), and never stall healthy vaults
    /// behind a behind one.
    async fn read_vaults<F: Future<Output = Reply>>(
        &self,
        spec: &OperationSpec,
        read: impl Fn() -> F,
    ) -> Reply {
        let mut last_unsettled = Unsettled::Behind;
        for left in (0..READS).rev() {
            let host = Arc::clone(&self.host);
            let before: HashMap<String, Result<Settled, Unsettled>> =
                tokio::task::spawn_blocking(move || {
                    host.vaults()
                        .into_iter()
                        .map(|id| {
                            let res =
                                host.settled(&Addressed::Vault(id.clone()), None, Duration::ZERO);
                            (id, res)
                        })
                        .collect()
                })
                .await
                .map_err(|_| OpError::new(ErrorCode::Internal, "handler", "panicked"))?;

            let answer = read().await?;
            let mut value = answer;
            let Some(vaults) = value.get_mut("vaults").and_then(Value::as_array_mut) else {
                return Ok(value);
            };
            let entries = std::mem::take(vaults);
            let host = Arc::clone(&self.host);
            let (kept, mut behind_ids, retry, retry_cause) =
                tokio::task::spawn_blocking(move || {
                    let mut kept = Vec::with_capacity(entries.len());
                    let mut behind_ids = Vec::new();
                    let mut retry = false;
                    let mut saw_broken = false;
                    let mut saw_moved = false;
                    let had_before = !before.is_empty();
                    for entry in entries {
                        let Some(id) = entry.get("id").and_then(Value::as_str) else {
                            continue;
                        };
                        let place = Addressed::Vault(id.to_owned());
                        match before.get(id) {
                            Some(Ok(was)) => {
                                match host.settled(&place, Some(was), Duration::ZERO) {
                                    Ok(now) if !now.is_broken => kept.push(entry),
                                    Ok(_) => {
                                        retry = true;
                                        saw_broken = true;
                                    }
                                    Err(Unsettled::Moved) => {
                                        retry = true;
                                        saw_moved = true;
                                    }
                                    Err(Unsettled::Behind) => behind_ids.push(id.to_owned()),
                                }
                            }
                            Some(Err(pre_err)) => {
                                match host.settled(&place, None, Duration::ZERO) {
                                    // Settled while `read` ran: re-read so counts reflect a settled moment.
                                    Ok(_) => {
                                        retry = true;
                                        if matches!(pre_err, Unsettled::Moved) {
                                            saw_moved = true;
                                        } else {
                                            saw_broken = true;
                                        }
                                    }
                                    Err(Unsettled::Moved) => {
                                        retry = true;
                                        saw_moved = true;
                                    }
                                    Err(Unsettled::Behind) => behind_ids.push(id.to_owned()),
                                }
                            }
                            None => match host.settled(&place, None, Duration::ZERO) {
                                // When `host.vaults()` was populated, a vault that appeared after
                                // the pre-read snapshot has no pre-read `was`; retry once so it is
                                // read under a full pre+post settled bracket. Keep the fallback
                                // when `host.vaults()` is empty (minimal test hosts).
                                Ok(now) if !now.is_broken && !had_before => kept.push(entry),
                                Ok(_) => {
                                    retry = true;
                                    saw_broken = true;
                                }
                                Err(Unsettled::Moved) => {
                                    retry = true;
                                    saw_moved = true;
                                }
                                Err(Unsettled::Behind) => behind_ids.push(id.to_owned()),
                            },
                        }
                    }
                    if kept.is_empty() && behind_ids.is_empty() {
                        for (id, res) in &before {
                            if matches!(res, Err(Unsettled::Behind)) {
                                behind_ids.push(id.clone());
                            }
                        }
                    }
                    let retry_cause = if saw_broken || !saw_moved {
                        Unsettled::Behind
                    } else {
                        Unsettled::Moved
                    };
                    (kept, behind_ids, retry, retry_cause)
                })
                .await
                .map_err(|_| OpError::new(ErrorCode::Internal, "handler", "panicked"))?;

            if retry {
                last_unsettled = retry_cause;
                if left > 0 {
                    continue;
                }
                return Err(unsettled(last_unsettled));
            }
            if !kept.is_empty() {
                *vaults = kept;
                return Ok(value);
            }
            if let Some(first_behind) = behind_ids.drain(..).next() {
                match self
                    .settled(spec, &Addressed::Vault(first_behind), None)
                    .await
                {
                    Ok(Some(_)) if left > 0 => continue,
                    Ok(Some(_)) => return Err(unsettled(Unsettled::Behind)),
                    Ok(None) => {
                        *vaults = kept;
                        return Ok(value);
                    }
                    Err(error) => return Err(error),
                }
            }
            *vaults = kept;
            return Ok(value);
        }
        Err(unsettled(last_unsettled))
    }

    /// `answer` as it goes out: without what is marked private. Of a change that
    /// touched it only what became of the request is told.
    async fn told(&self, spec: &OperationSpec, made: &Made, answer: Reply) -> Reply {
        let writes = spec.effect == Effect::Write;
        if made.private {
            return match answer {
                Ok(value) => Ok(sealed(value).unwrap_or(Value::Null)),
                Err(error) => Err(OpError::new(error.code, error.reason, reason::PRIVATE)),
            };
        }
        if spec.id == "notes.vaults" {
            return answer;
        }
        let leaves = matches!(spec.private, Private::LeavesOut | Private::Proposes);
        let place = match &made.place {
            // What is shown takes its place in the rate before its domain is reached.
            None => addressed(spec, made.domain.as_ref(), &Value::Null),
            place => place.clone(),
        };
        let (Some(place), true, Ok(value)) = (place, leaves, &answer) else {
            return answer;
        };
        let (host, value) = (Arc::clone(&self.host), value.clone());
        tokio::task::spawn_blocking(move || {
            // An answer to a change that is itself about something private is
            // sealed: it is done, whatever may be said of it. Likewise, if a
            // write already committed and the replica fell behind or marks
            // moved right after, seal rather than falsely refusing the write.
            let seal = if writes { sealed(value.clone()) } else { None };
            match host.without_private(&place, value) {
                Ok(Some(filtered)) => Ok(filtered),
                Ok(None) => seal.ok_or_else(|| refused(reason::PRIVATE)),
                Err(Unsettled::Behind | Unsettled::Moved) if writes => {
                    Ok(seal.unwrap_or(Value::Null))
                }
                Err(error) => Err(unsettled(error)),
            }
        })
        .await
        .map_err(|_| OpError::new(ErrorCode::Internal, "handler", "panicked"))?
    }

    /// Run `spec`'s handler on `input` as a wire caller; a proposal's answer
    /// goes to the host's record.
    async fn run(
        &self,
        spec: &'static OperationSpec,
        input: Value,
        made: &Made,
        policy: &WirePolicy,
        guard: Option<ProposalGuard>,
    ) -> Reply {
        let Some(entry) = self.runtime.inner.operations.get(spec.id) else {
            return Err(not_found(reason::UNKNOWN_OPERATION));
        };
        self.runtime
            .inner
            .handler_calls
            .fetch_add(1, Ordering::Relaxed);
        let caller = Caller::Wire { door: made.door };
        let answer = match &entry.handler {
            Handler::Read(handler) => {
                let read = || {
                    let caller = Caller::Wire { door: made.door };
                    let context = runtime_only::context(caller, runtime_only::read());
                    handler(context, input.clone())
                };
                if spec.id == "notes.vaults" {
                    self.read_vaults(spec, read).await
                } else {
                    self.read(spec, made, read).await
                }
            }
            // Admitted by step 4 only under `wire.surfaces` (A2UI/AD-8).
            Handler::Present(handler) => {
                let told = self.t3_thread.clone();
                handler(
                    runtime_only::presented(caller, runtime_only::present(), told),
                    input,
                )
                .await
            }
            Handler::Write(handler) => {
                handler(runtime_only::context(caller, runtime_only::write()), input).await
            }
            Handler::Decide(_) | Handler::Secret(_) | Handler::Stream(_) => {
                return Err(not_found(reason::UNKNOWN_OPERATION));
            }
        };
        if spec.id == APP_DOMAINS {
            return answer.map(|_| self.domains_answer(policy));
        }
        if let Some((list, whole)) = NAMING
            .iter()
            .find(|(id, ..)| *id == spec.id)
            .map(|n| (n.1, n.2))
        {
            return answer.map(|value| self.without_hidden_names(made.door, value, list, whole));
        }
        if spec.id == LINK_RESOLVE {
            return self.link_answer(policy, answer);
        }
        if !made.proposal {
            return self.told(spec, made, answer).await;
        }
        let answer = match answer {
            Ok(answer) => answer,
            failed => return self.told(spec, made, failed).await,
        };
        let Some(domain) = &made.domain else {
            return Ok(answer);
        };
        // The reservation becomes the host's record under the limits lock: a
        // concurrent reservation sees one or the other, never neither.
        {
            let mut limits = self.limits.lock().unwrap_or_else(PoisonError::into_inner);
            if let Some(mut guard) = guard {
                guard.release_locked(&mut limits);
            }
            self.host.proposed(&ProposalMade {
                requested: made.requested,
                operation: spec.id,
                domain,
                door: made.door,
                at_ms: made.at_ms,
                expires_at_ms: made.expires_at_ms,
                change_bytes: made.change_bytes,
                gated: made.gated,
                answer: &answer,
            })?;
        }
        self.told(spec, made, Ok(answer)).await
    }

    /// `app.domains` for a wire caller: the visible set only (AC2).
    fn domains_answer(&self, policy: &WirePolicy) -> Value {
        let domains = self
            .visible_set(policy)
            .into_iter()
            .map(|d| DomainVm {
                server: d.server,
                domain: d.domain,
            })
            .collect();
        serde_json::to_value(DomainsVm { domains }).unwrap_or(Value::Null)
    }

    /// Omit the close check ([`Self::door_lists`]), and messages (D-53)
    /// wherever they answer as unknown. The browser cannot reach any messages
    /// operation, so also omit that module from its list.
    fn without_hidden_names(
        &self,
        door: Door,
        mut answer: Value,
        list: &str,
        modules: bool,
    ) -> Value {
        if let Some(entries) = answer.get_mut(list).and_then(Value::as_array_mut) {
            entries.retain(|entry| {
                let id = entry.get("id").and_then(Value::as_str).unwrap_or_default();
                let module = id.split_once('.').map_or(id, |(module, _)| module);
                if id == keeper_app_api::SAFE_TO_CLOSE {
                    return Self::door_lists(door, id);
                }
                module != crate::MESSAGES_MODULE
                    || (Self::door_reaches(door, id) && (modules || self.reachable(id).is_some()))
            });
        }
        answer
    }

    /// `link.resolve` for a wire caller (KD/AD-8, E01-REQ-12): the target's
    /// and its focus's domain must name a pair of the visible set, whose
    /// server the answer carries; anything else, and a domain the handler
    /// did not find, is `NOT_FOUND`, the bytes of an unknown id.
    fn link_answer(&self, policy: &WirePolicy, answer: Reply) -> Reply {
        let value = match answer {
            Ok(value) => value,
            Err(error) if error.code == ErrorCode::NotFound => {
                return Err(not_found(reason::UNKNOWN_DOMAIN));
            }
            Err(error) => return Err(error),
        };
        let mut target: keeper_link_api::LinkTargetVm = serde_json::from_value(value)
            .map_err(|_| OpError::new(ErrorCode::Internal, "output", "not a link target"))?;
        let visible = self.visible_set(policy);
        crate::link::bind(&mut target, &|domain| {
            visible
                .iter()
                .find(|d| d.domain == domain)
                .map(|d| d.server.clone())
        })
        .map_err(|_| not_found(reason::UNKNOWN_DOMAIN))?;
        serde_json::to_value(target)
            .map_err(|_| OpError::new(ErrorCode::Internal, "output", "not a link target"))
    }

    /// Step 6: the domain an operation names, after its reach is checked
    /// (`None` for an app or a vault operation).
    fn reach(
        &self,
        policy: &WirePolicy,
        spec: &OperationSpec,
        input: &Value,
    ) -> Result<Option<DomainRef>, OpError> {
        match spec.scope {
            Scope::App => Ok(None),
            Scope::Domain(pointer) => {
                let domain = domain_at(input, pointer)?;
                if !self.visible(policy, &domain) {
                    return Err(not_found(reason::UNKNOWN_DOMAIN));
                }
                Ok(Some(domain))
            }
            Scope::Vault(pointer) => {
                let vault = input
                    .pointer(pointer)
                    .and_then(Value::as_str)
                    .ok_or_else(|| OpError::invalid_argument(pointer, "a vault id is required"))?;
                if !self.host.vaults().iter().any(|v| v == vault) {
                    return Err(not_found(reason::UNKNOWN_DOMAIN));
                }
                Ok(None)
            }
        }
    }

    /// Follow stream `id` for a wire caller through `door` (steps 1, 2, 5,
    /// the hosted step, 6, then 10 for as long as it runs). Every refusal is the stream's one
    /// answer.
    pub fn watch(&self, door: Door, id: &str, input: Value) -> BoxStream<'static, Reply> {
        self.forget_stale();
        let policy = self.host.policy();
        if let Err(error) = door_open_under(&policy, door) {
            return stream_error(error);
        }
        let spec = match self.reachable(id) {
            Some(spec) if spec.kind == Kind::Stream => spec,
            _ => return stream_error(not_found(reason::UNKNOWN_OPERATION)),
        };
        if let Err(error) = Self::door_reach(door, spec.id) {
            return stream_error(error);
        }
        if let Some(pointer) = spec.wire_forbid.iter().find(|p| input.pointer(p).is_some()) {
            return stream_error(OpError::invalid_argument(
                *pointer,
                "set by keeper, never by a caller",
            ));
        }
        if !input.is_object() {
            return stream_error(OpError::invalid_argument("", "the input is not an object"));
        }
        if self.hosted(spec.id) == (Hosted::Shell { attached: false }) {
            return stream_error(window_closed());
        }
        if spec.private == Private::Undeclared {
            return stream_error(refused(reason::READS_PRIVATE));
        }
        let place = match self.reach(&policy, spec, &input) {
            Ok(domain) => addressed(spec, domain.as_ref(), &input).filter(|_| needs_settled(spec)),
            Err(error) => return stream_error(error),
        };
        if spec.private == Private::Refuses && place.is_none() {
            return stream_error(refused(reason::READS_PRIVATE));
        }
        let Some(Handler::Stream(handler)) = self
            .runtime
            .inner
            .operations
            .get(spec.id)
            .map(|entry| &entry.handler)
        else {
            return stream_error(not_found(reason::UNKNOWN_OPERATION));
        };
        self.runtime
            .inner
            .handler_calls
            .fetch_add(1, Ordering::Relaxed);
        tracing::info!(
            target: "keeper::wire",
            operation = id,
            class = "read",
            door = ?door,
            outcome = "OK",
            "wire stream"
        );
        let (open, inner, catch_up_more) = if let Some(ref place) = place {
            let settled_now = spec.private != Private::Refuses && probe_settled(&*self.host, place);
            if settled_now {
                (
                    None,
                    Some(handler(
                        runtime_only::context(Caller::Wire { door }, runtime_only::read()),
                        input.clone(),
                    )),
                    None,
                )
            } else {
                let more = match (spec.id, place) {
                    ("graph.watch", Addressed::Domain(domain)) => Some(domain.domain.clone()),
                    _ => None,
                };
                (Some(Arc::clone(handler)), None, more)
            }
        } else {
            (
                None,
                Some(handler(
                    runtime_only::context(Caller::Wire { door }, runtime_only::read()),
                    input.clone(),
                )),
                None,
            )
        };
        let mut check = tokio::time::interval(std::time::Duration::from_millis(STREAM_RECHECK_MS));
        check.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut reached = Reached {
            dispatcher: self.clone(),
            door,
            spec,
            input,
            open,
            inner,
            catch_up_more,
            check,
            place,
            looking: None,
            ended: false,
        };
        // Nothing is told or opened before it is known whether the place is settled.
        reached.look(None);
        Box::pin(reached)
    }

    /// Step 10: why a stream may no longer run, or `None` while it may: its
    /// door shut (`wire.web` went off, KD/AD-6), its module's window closed
    /// (the hosted step, KD/AD-5), or its domain or vault left the reach.
    fn ended_by(&self, door: Door, spec: &OperationSpec, input: &Value) -> Option<OpError> {
        let policy = self.host.policy();
        if let Err(error) = door_open_under(&policy, door) {
            return Some(error);
        }
        if self.hosted(spec.id) == (Hosted::Shell { attached: false }) {
            return Some(window_closed());
        }
        self.reach(&policy, spec, input)
            .err()
            .map(|_| not_found(reason::UNKNOWN_DOMAIN))
    }
}

/// Non-blocking zero-patience probe for whether `place` is settled right now.
fn probe_settled(host: &dyn WireHost, place: &Addressed) -> bool {
    let multi = tokio::runtime::Handle::try_current()
        .is_ok_and(|h| h.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread);
    let probe = || host.settled(place, None, Duration::ZERO).is_ok();
    if multi {
        tokio::task::block_in_place(probe)
    } else {
        probe()
    }
}

/// A wire stream under step 10.
struct Reached {
    dispatcher: WireDispatcher,
    door: Door,
    spec: &'static OperationSpec,
    input: Value,
    /// Deferred until the initial settlement gate passes so no stream handler
    /// reads a behind replica before `Reached::look(None)` completes.
    open: Option<keeper_runtime_api::StreamFn>,
    inner: Option<BoxStream<'static, Reply>>,
    /// When `graph.watch` opened while behind, emit one catch-up `more: true`
    /// tick once settled and opened so the caller knows changes occurred meanwhile.
    catch_up_more: Option<String>,
    check: tokio::time::Interval,
    /// Whose private things are left out of it, where it could say any.
    place: Option<Addressed>,
    /// An event on its way out, being looked through.
    looking: Option<tokio::task::JoinHandle<Result<Option<Value>, OpError>>>,
    ended: bool,
}

impl Reached {
    /// Look `event` through before it goes out, and whether what the stream is
    /// asked about is private by now.
    fn look(&mut self, event: Option<Value>) {
        let Some(place) = self.place.clone() else {
            return;
        };
        let (host, input) = (Arc::clone(&self.dispatcher.host), self.input.clone());
        let refuses = self.spec.private == Private::Refuses;
        let goes_by_marks = !matches!(
            self.spec.private,
            Private::CarriesNone | Private::NotReached
        );
        self.looking = Some(tokio::spawn(async move {
            // It says nothing meanwhile and goes on afterwards: to end it would
            // look like the end of what it follows. Both the check and the filter
            // run on one settled moment, repeating if a mark arrives meanwhile.
            loop {
                let (host, place, input, event) = (
                    Arc::clone(&host),
                    place.clone(),
                    input.clone(),
                    event.clone(),
                );
                let step = tokio::task::spawn_blocking(move || {
                    let was = match host.settled(&place, None, Duration::ZERO) {
                        Ok(was) => was,
                        Err(_) => return Ok(None),
                    };
                    if refuses {
                        return Err(refused(reason::READS_PRIVATE));
                    }
                    let filtered = if goes_by_marks {
                        match host.names_private(&place, &input, false) {
                            Ok(true) => return Err(refused(reason::PRIVATE)),
                            Ok(false) => {}
                            Err(_) => return Ok(None),
                        }
                        match event {
                            Some(event) => match host.without_private(&place, event) {
                                Ok(filtered) => filtered,
                                Err(_) => return Ok(None),
                            },
                            None => None,
                        }
                    } else {
                        event
                    };
                    match host.settled(&place, Some(&was), Duration::ZERO) {
                        Ok(now) if !now.is_broken => {}
                        _ => return Ok(None),
                    }
                    Ok(Some(filtered))
                });
                match step.await {
                    Ok(Ok(Some(filtered))) => return Ok(filtered),
                    // Behind or marks moved during the look: wait without holding a thread.
                    Ok(Ok(None)) => tokio::time::sleep(STREAM_LOOK).await,
                    Ok(Err(error)) => return Err(error),
                    Err(_) => return Err(panicked()),
                }
            }
        }));
    }
}

impl Drop for Reached {
    fn drop(&mut self) {
        if let Some(looking) = &self.looking {
            looking.abort();
        }
    }
}

impl futures_core::Stream for Reached {
    type Item = Reply;

    fn poll_next(
        mut self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> std::task::Poll<Option<Reply>> {
        use std::task::Poll;
        let this = &mut *self;
        if this.ended {
            return Poll::Ready(None);
        }
        while this.check.poll_tick(cx).is_ready() {
            if let Some(error) = this.dispatcher.ended_by(this.door, this.spec, &this.input) {
                this.ended = true;
                return Poll::Ready(Some(Err(error)));
            }
        }
        loop {
            if let Some(looking) = &mut this.looking {
                let looked = std::task::ready!(std::pin::Pin::new(looking).poll(cx));
                this.looking = None;
                let looked = looked.unwrap_or_else(|_| {
                    Err(OpError::new(ErrorCode::Internal, "handler", "panicked"))
                });
                match looked {
                    Ok(Some(event)) => return Poll::Ready(Some(Ok(event))),
                    Ok(None) => {}
                    Err(error) => {
                        this.ended = true;
                        return Poll::Ready(Some(Err(error)));
                    }
                }
            }
            if this.inner.is_none() {
                if let Some(open) = this.open.take() {
                    this.inner = Some(open(
                        runtime_only::context(
                            Caller::Wire { door: this.door },
                            runtime_only::read(),
                        ),
                        this.input.clone(),
                    ));
                    if let Some(domain) = this.catch_up_more.take() {
                        return Poll::Ready(Some(Ok(serde_json::json!({
                            "domain": domain,
                            "revision": "0",
                            "changed": [],
                            "more": true,
                        }))));
                    }
                } else {
                    this.ended = true;
                    return Poll::Ready(None);
                }
            }
            let Some(inner) = this.inner.as_mut() else {
                this.ended = true;
                return Poll::Ready(None);
            };
            match std::task::ready!(inner.as_mut().poll_next(cx)) {
                Some(item) => {
                    if let Some(error) = this.dispatcher.ended_by(this.door, this.spec, &this.input)
                    {
                        this.ended = true;
                        return Poll::Ready(Some(Err(error)));
                    }
                    match item {
                        Ok(event) if this.place.is_some() => this.look(Some(event)),
                        Err(error)
                            if this.place.as_ref().is_some_and(|place| {
                                error.reason == reason::STILL_FETCHING
                                    || !probe_settled(&*this.dispatcher.host, place)
                            }) =>
                        {
                            this.look(None);
                        }
                        item => {
                            this.ended = item.is_err();
                            return Poll::Ready(Some(item));
                        }
                    }
                }
                None => {
                    this.ended = true;
                    return Poll::Ready(None);
                }
            }
        }
    }
}

/// What a call carries from the steps to its handler.
struct Made {
    requested: &'static str,
    proposal: bool,
    domain: Option<DomainRef>,
    door: Door,
    at_ms: u64,
    expires_at_ms: Option<u64>,
    change_bytes: u64,
    gated: bool,
    /// What it addresses, where something in it may be marked private.
    place: Option<Addressed>,
    /// What was marked private there before the handler ran, where it matters.
    settled: Option<Settled>,
    /// It touches something marked private.
    private: bool,
}

/// What a call of `spec` addresses, where something in it may be marked private.
fn addressed(spec: &OperationSpec, domain: Option<&DomainRef>, input: &Value) -> Option<Addressed> {
    match spec.scope {
        Scope::App => None,
        Scope::Domain(_) => domain.cloned().map(Addressed::Domain),
        Scope::Vault(pointer) => {
            let vault = input.pointer(pointer)?.as_str()?;
            Some(Addressed::Vault(vault.to_owned()))
        }
    }
}

/// What is told of a request about something private: what became of it and by
/// which ids it can be asked after, and no other word.
fn sealed(answer: Value) -> Option<Value> {
    const TOLD: [&str; 13] = [
        "ok",
        "outcome",
        "status",
        "state",
        "error",
        "request_id",
        "proposal_id",
        "proposal_revision",
        "proposal_digest",
        "revision",
        "digest",
        "operations",
        "expires_at_ms",
    ];
    let Value::Object(fields) = answer else {
        return None;
    };
    let kept: serde_json::Map<String, Value> = fields
        .into_iter()
        .filter_map(|(key, value)| match value {
            Value::Object(_) => sealed(value).map(|value| (key, value)),
            Value::Array(_) => None,
            value => TOLD.contains(&key.as_str()).then_some((key, value)),
        })
        .collect();
    (!kept.is_empty()).then_some(Value::Object(kept))
}
