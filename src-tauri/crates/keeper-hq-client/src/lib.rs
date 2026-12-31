//! The agents' database (AD-418, AD-421, AD-422; FR-845, FR-846, FR-871):
//! keeper as a client of the syncular server the person runs.
//!
//! keeper ships no server address (D-4). The person sets `agents.server_url`
//! to the server's base URL; a device whose person is signed in to the
//! account gets its credential by signing in ([`signin`], 109.6), and any
//! other device pairs by redeeming a code another of their devices shows,
//! typed or opened from its QR ([`pairing`]); the token it receives lives in
//! the platform keychain and nowhere else — never in `keeper.db`, a settings
//! file, a view model or a log line. `GET /databases` says which databases
//! the token opens, and the device holds one replica of each ([`databases`]),
//! each with its own socket at `<base>/<database>/…` and its own owner thread
//! (the `keeper-replica` adapter). With no address, or no credential, everything written
//! waits in a local replica's outbox and keeper makes no request to any
//! agents server.
//!
//! One lifecycle owns every request: [`Hq`] follows the effective
//! `agents.server_url` ([`Hq::reconcile`], called whenever a setting or a
//! settings layer changes), and a change closes every replica's network
//! before it is published. [`Hq::contacting`] names each server a request may
//! still reach, so the egress list never drops a host keeper is talking to.
//! A replica links only once this run's discovery says its database is open;
//! a refused replica is retried on a growing backoff that outlives the
//! replica. A device the server does not know stops at once, across restarts
//! too, and stays readable; the server is asked again, ever less often, and
//! one good answer lets the device go on.
//! While a replica is linked, discovery is asked again every
//! [`REDISCOVERY`], so a domain the person joins opens without a restart, and
//! a held domain a successful answer no longer lists was left: its replica
//! stops and its copy is deleted, or kept unopened while it holds writes
//! only this device has (114.5, DF/AD-13; [`keeper_accounts`] decides
//! which, and keeps the view of the person's domains).
//!
//! The Agents window reads only the replicas (AD-424, AD-433; [`window`]):
//! the sessions of every held database in one list, each labelled with its
//! database ([`sessions`]); an opened session from its windowed months, or,
//! archived, through the server's registered `sessionPage` ([`timeline`]);
//! messages and decisions written as rows into the session's own database
//! ([`send`], [`approvals`]); who is in a session, from that database's
//! directory alone ([`members`]); which instance of an agent answers and
//! who is online, and the person's choice of it ([`instances`]).
//!
//! What the person's own devices share of what they use is presence too, on
//! their own drive alone, and no row ([`figures`], D-91).
//!
//! A phone registers where the server's push reaction posts for it, and
//! reads, shows and decides the one item a push names ([`push`], AD-432,
//! D-35): the notification extension with the same item read and the same
//! table, the app with the same decision row.
//!
//! The shell's `hq_ipc` is a call site and decides nothing. Tracing targets
//! are `keeper_hq_client::*` and carry no row content.

pub mod approvals;
pub mod arrivals;
pub mod attachments;
pub mod commands;
pub mod connections;
pub mod context;
pub mod databases;
pub mod default_agent;
pub mod drive_settings;
pub mod drives;
pub mod figures;
pub mod grants;
pub mod home;
pub mod home_choose;
pub mod identity;
pub mod instances;
#[cfg(all(feature = "native-kce", any(target_os = "linux", target_os = "macos")))]
pub mod kce;
pub mod left_out;
pub mod live;
pub mod logs;
pub mod members;
pub mod mention;
pub mod old_versions;
pub mod pairing;
pub mod publish;
pub mod push;
pub mod routes;
pub mod send;
pub mod session_label;
pub mod sessions;
pub mod settings;
pub mod signin;
#[cfg(feature = "spoken")]
pub mod spoken;
#[cfg(test)]
pub(crate) mod testing;
pub mod thumbnails;
pub mod timeline;
pub mod usage;
pub mod vm;
pub mod vocabulary;
pub mod window;

use std::collections::{BTreeMap, HashMap};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::watch;
use tokio::task::JoinHandle;
use tokio::time::Instant;

use crate::databases::Authorization;
use crate::pairing::PairingCode;
use crate::routes::{RouteError, Routes};
use crate::vm::{
    database_vm, not_connected_sentence, phase_sentence, unopened_vm, HqDeviceVm, HqHolderVm,
    HqPairCodeVm, HqPhase, HqSharing, HqSignInState, HqSignInVm, HqStatusVm, HqThisDeviceVm,
    GOES_WITH_THE_COPIES, LOCAL_UNOPENED_SENTENCE,
};
use keeper_accounts::{Answer, DomainsState, DomainsVm, Fate, Unsent};
use keeper_core::error::{CoreError, PlatformError};
use keeper_core::platform::{exclude_from_backup_best_effort, Platform};
use keeper_ports::server::ServerUrl;
use keeper_ports::{
    Link, LinkState, Opener, Replica, ReplicaSpec, ReplicaState, Source, StoreOrigin, StoreSlot,
    Unit,
};

/// The keychain item of a server's pairing: this prefix and the base URL.
const KEYCHAIN_PREFIX: &str = "agents-server/";

/// The longest wait before a refused database is tried again, and before a
/// server that did not know this device is asked again.
const MAX_REFUSAL_BACKOFF: Duration = Duration::from_secs(600);

/// How often a device with a linked replica asks `GET /databases` again, so
/// a domain the person joined opens, and one they left stops, while keeper
/// runs (114.5, NFR-E114-4): half the 60 s bound from the admin request's
/// answer to the joined domain's first pull, leaving the other half to open,
/// link and pull it. One request per interval per linked device.
const REDISCOVERY: Duration = Duration::from_secs(30);

/// The wait before a database refused `streak` times in a row is linked again,
/// and before a server that said as often in a row that it does not know this
/// device is asked again.
fn refusal_backoff(streak: u32) -> Duration {
    let exponent = streak.saturating_sub(1).min(10);
    Duration::from_secs(1u64 << exponent).min(MAX_REFUSAL_BACKOFF)
}

/// Whether this device holds a credential for the agents server its settings
/// name: it was paired, or signed in. Read from the device alone, before the
/// service has started and without the server; what cannot be read is none.
/// Blocking (the keychain).
pub fn paired_here(platform: &dyn Platform) -> bool {
    let read = || -> Result<bool, CoreError> {
        let Some(url) = keeper_core::registry::get_agents_server_url(&platform.data_dir()?)? else {
            return Ok(false);
        };
        let Ok(Some(server)) = ServerUrl::parse(&url) else {
            return Ok(false);
        };
        Ok(platform
            .keychain_get(&keychain_key(&server))?
            .is_some_and(|stored| serde_json::from_str::<Pairing>(&stored).is_ok()))
    };
    read().unwrap_or_else(|error| {
        tracing::warn!(%error, "whether this device is paired could not be read");
        false
    })
}

/// Why an hq call failed. `Sentence` is shown to the person as it is.
#[derive(Debug, thiserror::Error)]
pub enum HqError {
    #[error("{0}")]
    Sentence(String),
    /// What was asked for is not on this device yet, and may still arrive:
    /// the replicas are still opening, or the database syncs (or the server
    /// has yet to say whether it does). The sentence is shown while the
    /// caller waits for the list or the status to move and asks again.
    #[error("{0}")]
    Arriving(String),
    #[error(transparent)]
    Core(#[from] CoreError),
    #[error("the agents' replicas on disk: {0}")]
    Io(#[from] std::io::Error),
}

/// Positive ownership classification of this `Hq`'s active agents-server
/// pairing so Story S2 preview, consent policies, and arrivals never conflate
/// unpaired, manual QR pairing, unverified legacy OIDC credentials, and
/// server-verified OIDC credentials (Round 9, P0 #1).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PairingOwnership {
    /// No active pairing (or device has been removed by the server).
    Unpaired,
    /// Paired manually with a code/QR (`bound == None`); scoped to `(server, actor_id)`.
    Manual { server: String, actor_id: String },
    /// Enrolled/adopted via OIDC (`bound == Some(_)`) before `subject_hash`
    /// was recorded and not yet server-attested with a principal hash.
    UnverifiedOidc,
    /// Enrolled or attested via OIDC with a server-verified SHA-256 `(iss, sub)` hash.
    VerifiedOidc { subject_hash: String },
}

pub(crate) fn pairing_ownership_of(
    server: Option<&ServerUrl>,
    pairing: Option<&Pairing>,
    removed: bool,
) -> PairingOwnership {
    if removed {
        return PairingOwnership::Unpaired;
    }
    let (Some(server), Some(pairing)) = (server, pairing) else {
        return PairingOwnership::Unpaired;
    };
    if let Some(subject_hash) = pairing.subject_hash.clone() {
        PairingOwnership::VerifiedOidc { subject_hash }
    } else if pairing.bound.is_some() {
        PairingOwnership::UnverifiedOidc
    } else {
        PairingOwnership::Manual {
            server: server.as_str().to_owned(),
            actor_id: pairing.actor_id.clone(),
        }
    }
}

/// What a device keeps of its pairing with one server, in the keychain.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Pairing {
    token: String,
    actor_id: String,
    client_id: String,
    name: String,
    /// Set when the credential came from a sign-in (109.6): when it was
    /// last attested. A pairing's has none, and a sign-in adopts it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    bound: Option<signin::Bound>,
    /// The host the server bound this credential to, as it was sent at
    /// redemption or enrolment (R-HQ-94). Absent on a credential kept before
    /// keeper recorded it: its host is learnt at the next rename.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    host: Option<String>,
    /// The host the credential was created with, carried across adoptions:
    /// the one keeper-hq keeps as `t4_host` (R-HQ-94 amendment 2 (6)).
    /// Backfilled, like `host`, for a credential kept before keeper recorded
    /// either ([`Hq::reopen`]).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    enrolled_host: Option<String>,
    /// Non-secret SHA-256 `(iss, sub)` hash of the OIDC principal whose sign-in
    /// enrolled or attested this device credential (`None` for QR-code pairings
    /// or credentials minted before principal binding was recorded).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    subject_hash: Option<String>,
}

impl std::fmt::Debug for Pairing {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Pairing")
            .field("token", &"<redacted>")
            .field("client_id", &self.client_id)
            .field("bound", &self.bound)
            .finish()
    }
}

/// What became of opening one replica: it, or why it did not open.
type Opened = Result<Arc<dyn Replica>, String>;

/// The servers a request may still reach, each held by whatever is
/// reaching it.
#[derive(Default)]
struct Contacts {
    next: AtomicU64,
    live: Mutex<Vec<(u64, String)>>,
}

/// Whose this device is: what [`Hq::paired_owner_snapshot`] answers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PairedOwner {
    /// Not known: the start has not read it yet, could not (the secret store
    /// does not answer), or another person is being signed in this moment.
    Unknown,
    /// Nobody: not paired, signed out, or removed by the server.
    Nobody,
    Person {
        server: String,
        actor_id: String,
    },
}

/// One holder of a server in [`Contacts`]; released when dropped.
struct Contact {
    contacts: Arc<Contacts>,
    id: u64,
}

impl Contacts {
    fn hold(self: &Arc<Self>, server: &ServerUrl) -> Contact {
        let id = self.next.fetch_add(1, Ordering::SeqCst);
        lock(&self.live).push((id, server.as_str().to_owned()));
        Contact {
            contacts: Arc::clone(self),
            id,
        }
    }
}

impl Drop for Contact {
    fn drop(&mut self) {
        lock(&self.contacts.live).retain(|(id, _)| *id != self.id);
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn store_slot(stores: &mut HashMap<String, StoreSlot>, database: &str) -> StoreSlot {
    stores.entry(database.to_owned()).or_default().clone()
}

/// The general domain's replica and its server's blob route
/// ([`Hq::general_source`]): what the model set is read from and fetched
/// through (story 121.3).
#[derive(Clone)]
pub struct GeneralSource {
    pub database: String,
    pub replica: Arc<dyn Replica>,
    /// The domain's mount on the server (`<server>/<database>`).
    pub base_url: String,
    /// This device's credential on the server.
    pub token: String,
    /// The object store origin the server announced for the domain.
    pub store: StoreSlot,
}

impl std::fmt::Debug for GeneralSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("GeneralSource")
            .field("database", &self.database)
            .field("base_url", &self.base_url)
            .field("token", &"[REDACTED]")
            .finish_non_exhaustive()
    }
}

/// One linked domain as `keeper-files` opens it ([`Hq::domain_link`], 118.4).
#[derive(Clone)]
pub struct DomainLink {
    /// The replica and who this device is in it.
    pub source: Source,
    /// The server's base URL, as `keeper-files` names its `(server, domain)`.
    pub server: String,
    /// The domain's mount on the server (`<server>/<database>`).
    pub base_url: String,
    /// This device's credential on the server.
    pub token: String,
    /// The object store origin the server announced for the domain.
    pub store: StoreSlot,
    /// Where this device keeps the domain's files state (the cache and the
    /// upload plans): beside the replica file, never inside it.
    pub state_dir: PathBuf,
    /// Where the graph's queues of the server's domains are kept.
    pub graph_state: PathBuf,
}

impl std::fmt::Debug for DomainLink {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DomainLink")
            .field("database", &self.source.database)
            .field("base_url", &self.base_url)
            .field("token", &"[REDACTED]")
            .finish_non_exhaustive()
    }
}

/// A mounted domain's durable queues, all from one configuration. The
/// replica's own count is the one its owner publishes, even when offline.
pub struct DomainQueues {
    /// Which domain it is, for its host alone; `None` of what was written here for no server.
    pub name: Option<String>,
    pub files: PathBuf,
    /// `None` of what was written here for no server: no graph is there.
    pub graph: Option<PathBuf>,
    pub jobs: PathBuf,
    pub outbox: usize,
}

struct Db {
    name: String,
    replica: Arc<dyn Replica>,
    /// Whether `replica` was opened with a link.
    linked: bool,
    /// This replica's refusal has been counted.
    refusal_counted: bool,
}

/// A database's refusals in a row, kept across the replicas that replace
/// each other, and when it may be linked again.
#[derive(Debug, Clone, Copy, Default)]
struct Refusal {
    streak: u32,
    until: Option<Instant>,
}

/// A held copy that does not open: how often in a row, when it is tried again,
/// and what is said of it.
#[derive(Debug, Clone, Copy)]
struct Unopened {
    tries: Refusal,
    said: &'static str,
}

impl Unopened {
    /// `database`'s copy did not open because of `why`, after `before`.
    fn after(before: Option<Unopened>, database: &str, why: &str) -> Unopened {
        let streak = before.map_or(0, |copy| copy.tries.streak).saturating_add(1);
        let wait = refusal_backoff(streak);
        tracing::error!(
            %database,
            %why,
            streak,
            retry_in_ms = wait.as_millis() as u64,
            "this device's copy of a domain does not open; it is left as it is"
        );
        Unopened {
            tries: Refusal {
                streak,
                until: Some(Instant::now() + wait),
            },
            said: vm::unopened_said(why),
        }
    }

    fn is_due(&self) -> bool {
        let until = self.tries.until;
        until.is_none_or(|until| until <= Instant::now())
    }
}

/// Where this run's opening of the replicas on disk stands. Until it
/// settles, what is not found may simply not be open yet.
#[derive(Debug, Default)]
enum LocalOpen {
    /// Not started, or a restart is opening the replicas now.
    #[default]
    Opening,
    /// Every replica this configuration holds is open, or known not to open
    /// ([`Inner::unopened`]).
    Open,
    /// The last restart failed; its sentence.
    Failed(String),
}

/// State of `waiting-stale.json` and `domains.json` for the configured server.
/// `Unreadable` fails closed: no held replica opens, no domain auto-publishes,
/// and unreadable metadata on disk is never overwritten. When
/// `domains_unreadable` is `true`, `inner.domains` is an empty fallback so
/// `persist_domains` refuses ALL writes — even after `domains.json` becomes
/// readable again — until `apply_discovery` (or `reopen`) loads and merges its
/// `kept` markers. Any departures whose cleanup fails while unreadable are
/// retained in `pending` and merged once readability returns.
#[derive(Debug, Clone)]
enum WaitingStaleState {
    Loaded(databases::WaitingStale),
    Unreadable {
        pending: std::collections::BTreeSet<databases::StaleWaiting>,
        domains_unreadable: bool,
        /// Intersection of `found_set` across any discovery answered while
        /// `server_dir` itself could not be read (`held_or_unreadable` failed).
        /// On recovery, any disk-held domain absent from this set was omitted
        /// during the blind window and must be drained before reopening.
        blind_always_listed: Option<std::collections::BTreeSet<String>>,
    },
}

impl Default for WaitingStaleState {
    fn default() -> Self {
        Self::Loaded(databases::WaitingStale::default())
    }
}

impl WaitingStaleState {
    fn is_stale(&self, database: &str, actor_id: &str) -> bool {
        match self {
            Self::Loaded(ws) => ws.is_stale(database, actor_id),
            Self::Unreadable { .. } => true,
        }
    }

    fn domains_unreadable(&self) -> bool {
        matches!(
            self,
            Self::Unreadable {
                domains_unreadable: true,
                ..
            }
        )
    }
}

#[derive(Default)]
struct Inner {
    server: Option<ServerUrl>,
    /// The server whose replicas this configuration opened, even with
    /// its address cleared. Never used to contact a server.
    holding: Option<ServerUrl>,
    /// `agents.server_url` holds text the grammar refuses.
    address_refused: bool,
    /// Set when the desktop keyring is locked or did not answer before this
    /// device's pairing could be read. Keeps `server` populated, hides pairing
    /// offers/forms, refuses destructive server forget, and clears once
    /// `reopen()` reads the keychain.
    keyring_closed: Option<String>,
    /// The pairing whose replicas are held: the configured server's, or —
    /// with no address set — the one of the server this device last synced
    /// with ([`databases::remembered_server`]), whose replicas stay listed
    /// and written to and never link.
    pairing: Option<Pairing>,
    /// There is a pairing in the keychain, or without an address the server this device last
    /// synced with, and it does not read: this device goes on as one that is not paired, and
    /// which domains it holds nobody knows ([`Hq::domain_queues`]).
    is_pairing_unread: bool,
    /// Whose domains are held here; `None` until that was read ([`Hq::reopen`]).
    holder: Option<HqHolderVm>,
    authorization: Authorization,
    /// Actor-scoped stale waiting-settings markers (`waiting-stale.json`),
    /// kept independent of `authorization.json` so `Authorization::forget`
    /// never erases them and failed `authorization.json` saves never drop them.
    waiting_stale: WaitingStaleState,
    /// Whether the replicas on disk are open yet ([`Hq::restart`]).
    local_open: LocalOpen,
    local: Option<Arc<dyn Replica>>,
    dbs: Vec<Db>,
    /// Bumped on every reconfiguration, so work of an older one lands nowhere.
    generation: u64,
    /// Monotonic counter bumped on every authoritative account/server/pairing
    /// lifecycle transition (sign-in, sign-out, unpair, server change, device
    /// removal, or credential replacement) so even an unobserved `A -> B -> A`
    /// cycle advances the epoch.
    owner_epoch: u64,
    tasks: Vec<JoinHandle<()>>,
    /// A discovery is pending or running.
    discovering: bool,
    /// The pending discovery still waiting to start: when, and how to
    /// replace it with an earlier one.
    discovery_wait: Option<(Instant, tokio::task::AbortHandle)>,
    refusals: HashMap<String, Refusal>,
    /// The held copies that did not open, by their database: closed for the
    /// person and left on the disk as they are, for only they may hold what was
    /// not sent yet. [`Hq::try_unopened`] tries them again, ever less often.
    unopened: BTreeMap<String, Unopened>,
    /// The same of [`Inner::local`], on a paired device.
    local_unopened: Option<Unopened>,
    /// The next such try, while it waits.
    trying: Option<tokio::task::AbortHandle>,
    /// How many answers in a row opened nothing: the server did not know this
    /// device, or refused it for another reason.
    refused: u32,
    /// The attestation of this configuration's credential, while it goes on.
    attesting: Option<tokio::task::AbortHandle>,
    /// The object store origin the server last announced for each database,
    /// shared with its replica's [`Link`] and kept across re-opens (115.3).
    stores: HashMap<String, StoreSlot>,
    /// The person's domains as this device knows them (114.5), kept beside
    /// the replicas ([`databases::load_domains`]).
    domains: DomainsVm,
    /// Private actor-scoped fallback markers stored in `domains.json`'s
    /// internal `privateStale` field whenever `waiting-stale.json` cannot be
    /// persisted for unconfirmed/uninspectable departures (never exposed in
    /// user-visible `domains.left` / "You left").
    private_stale: std::collections::BTreeSet<databases::StaleWaiting>,
    /// Actor-scoped `GET /databases` omission-doubt progress persisted inside
    /// `domains.json` (`K1-REQ-27`).
    withdrawal_doubt: BTreeMap<databases::StaleWaiting, databases::OmissionSaid>,
    /// Actor-scoped domains the person explicitly chose to leave by their own
    /// action (`K1-REQ-27`): maps `(database, actor_id)` to the `discovery_seq`
    /// recorded when noted (`0` when loaded from disk on startup).
    self_left: BTreeMap<databases::StaleWaiting, u64>,
    /// Monotonic counter incremented on each discovery request and self-leave
    /// so an in-flight discovery started before [`Hq::note_self_leave`] cannot
    /// erase the pending self-leave marker.
    discovery_seq: u64,
    /// Set during an actor-switch `domains.json` reset until `reopen()` loads
    /// the new actor's state (or `ActorSwitchReset::rollback` restores the
    /// previous actor): keeps `inner.domains` intact so concurrent `publish()`
    /// never flashes an empty view, while fencing `persist_domains()` from
    /// overwriting the reset `domains.json` on disk.
    actor_switch_fenced: bool,
    /// This configuration's discovery answered.
    answered: bool,
    /// The last discovery attempt got no answer.
    offline: bool,
    /// A pairing link opened here, waiting for the person to confirm it.
    offer: Option<(ServerUrl, PairingCode)>,
    /// Held while any replica of `server` is linked.
    linked_contact: Option<Contact>,
    /// The push target this device wants the server to post to (106.6):
    /// `None` until the shell has said, `Some(None)` for none.
    push_target: Option<Option<push::PushTarget>>,
    /// What the server last took: its base URL, this device's client id and
    /// the target.
    push_told: Option<(String, String, Option<push::PushTarget>)>,
    /// Sign-in enrolment on this configuration ([`signin`]).
    sign_in: signin::SignInMemo,
    /// Set when `signin::keep_enrolled` persisted a new credential and retired
    /// the previous generation's replicas, discovery, and attestation before
    /// `restart()`, and cleared only when `restart()` succeeds — so an
    /// unchanged-server `reconcile()` or independent retry timer always
    /// restores live replication after a transient `restart()` failure
    /// (Round 14, P1 #6).
    restart_needed: bool,
    /// This device's name as of the last restart or rename ([`Hq::device_renamed`]):
    /// a credential bound to another host is signed in again under it.
    /// `None` while the name is not known yet (iOS before setup ran).
    host: Option<String>,
}

impl Inner {
    fn kept_domains_snapshot(&self) -> databases::KeptDomains {
        databases::KeptDomains {
            view: self.domains.clone(),
            private_stale: self.private_stale.iter().cloned().collect(),
            withdrawal_doubt: self
                .withdrawal_doubt
                .iter()
                .filter(|(_, said)| said.times > 0)
                .map(|(key, said)| databases::WithdrawalDoubt {
                    database: key.database.clone(),
                    actor_id: key.actor_id.clone(),
                    said: *said,
                })
                .collect(),
            self_left: self.self_left.keys().cloned().collect(),
        }
    }

    fn needs_rediscovery(&self) -> bool {
        self.dbs.iter().any(|db| db.linked)
            || !self.unopened.is_empty()
            || !self.withdrawal_doubt.is_empty()
    }
}

/// What a reconfiguration takes out of service.
struct Retired {
    replicas: Vec<Arc<dyn Replica>>,
    contact: Option<Contact>,
}

/// This device's names as the agents server hears them (R-HQ-94 amendment
/// 2 (4)): what the system calls it — every new credential is created under
/// it, a name nobody sets in Settings — and the name it goes by now, which
/// an adoption under the same client id moves the server to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceHosts {
    pub system: String,
    pub name: String,
}

impl DeviceHosts {
    /// A device whose name is the system's.
    pub fn same(host: impl Into<String>) -> DeviceHosts {
        let host = host.into();
        DeviceHosts {
            system: host.clone(),
            name: host,
        }
    }
}

/// The agents server, this device's pairing with it, and every replica.
pub struct Hq {
    me: Weak<Hq>,
    platform: Arc<dyn Platform>,
    opener: Arc<dyn Opener>,
    routes: Arc<dyn Routes>,
    /// The account's sign-in, which enrols this device ([`signin`]).
    sign_in: Arc<dyn signin::SignIn>,
    /// How far tests moved the attestation timers' wall clock on.
    #[cfg(test)]
    wall_offset: std::sync::atomic::AtomicI64,
    /// Optional pinned wall clock (epoch ms) for deterministic tests.
    #[cfg(test)]
    wall_pin: Mutex<Option<i64>>,
    /// Withdrawal-doubt thresholds; production always uses [`databases::OmissionSaid::TIMES`]
    /// and [`databases::OmissionSaid::OVER_MS`].
    #[cfg(test)]
    doubt_times: std::sync::atomic::AtomicU32,
    #[cfg(test)]
    doubt_over_ms: std::sync::atomic::AtomicI64,
    /// When set by tests, simulates a post-rename `sync_server_dir` failure
    /// immediately after `Authorization::save` replaces `authorization.json`.
    #[cfg(test)]
    fail_auth_save_after_write: std::sync::atomic::AtomicBool,
    /// When set by tests, simulates a post-rename `sync_server_dir` failure
    /// immediately after actor-switch `save_kept_domains` replaces `domains.json`.
    #[cfg(test)]
    fail_domains_reset_after_write: std::sync::atomic::AtomicBool,
    /// When set by tests, invoked inside `apply_discovery` immediately after
    /// the discovery decision lock releases and before `keep_waiting_stale`
    /// runs, proving departing domains are already fenced against live publish.
    #[cfg(test)]
    before_stale_persist: Mutex<Option<Box<dyn FnOnce() + Send>>>,
    device_name: String,
    device_host: Box<dyn Fn() -> DeviceHosts + Send + Sync>,
    /// Serialises every change of configuration. Never held across a request
    /// to the server; reads never take it. Shared via `Arc` so blocking
    /// keychain/disk commits in `keep_enrolled` can own the guard across
    /// `spawn_blocking` (Round 14, P1 #1 & #2).
    lifecycle: Arc<tokio::sync::Mutex<()>>,
    /// Short sections only, never across an await.
    inner: Mutex<Inner>,
    /// Mirror of `pairing_ownership_of(inner.server, inner.pairing, inner.authorization.removed)`
    /// kept behind its own leaf lock so consent policies can verify replica
    /// ownership without ever taking `self.inner`.
    pairing_ownership: Mutex<PairingOwnership>,
    /// Monotonic counter bumped whenever `inner.pairing`, `inner.server`, or
    /// `inner.authorization.removed` changes pairing ownership.
    pairing_subject_gen: AtomicU64,
    /// Optional protected-store admission gate checked before scheduled/silent
    /// attestation and before persisting updated pairing credentials
    /// (Round 10, P1 #3). Defaults to `true` when unset.
    may_work: std::sync::OnceLock<Arc<dyn Fn() -> bool + Send + Sync>>,
    /// FIFO queue of enrollment responses deferred by a mid-flight lock or a
    /// recoverable persistence error; kept outside [`Hq::inner`] so
    /// [`Hq::settle`] never waits on `inner` (Round 12/13).
    pending_enrolled: Mutex<std::collections::VecDeque<signin::QueuedEnrolled>>,
    /// Fast lock-free mirror of `pending_enrolled.len()`.
    pending_enrolled_count: std::sync::atomic::AtomicUsize,
    /// True while a background task is reconciling `pending_enrolled`.
    flushing_pending_enrolled: std::sync::atomic::AtomicBool,
    /// Number of `keep_enrolled` `spawn_blocking` operations currently in
    /// flight holding `lifecycle` and an off-queue `PendingEnrolled`; lets a
    /// subsequent `Hq::settle()` wait for a cancelled blocking persistence
    /// call even when `pending_enrolled_count` temporarily reached `0`
    /// (Round 16, P1-1).
    in_flight_keep: std::sync::atomic::AtomicUsize,
    /// Independent retry timer for `pending_enrolled` and deferred
    /// `restart_needed` recovery; decoupled from `Inner::sign_in` so switching
    /// servers or another server's successful enrollment never strands a
    /// queued credential for a previous server (Round 14, P1 #3 & #6).
    pending_retry: Mutex<signin::PendingRetry>,
    /// Monotonic per-server forget counter bumped under `lifecycle` whenever
    /// [`Hq::forget`] deletes a server's pairing; checked under `lifecycle` in
    /// `signin::keep_enrolled` so an already-dequeued or in-flight `Ask::New`
    /// credential can never resurrect a forgotten server (Round 15, P1 #2).
    forgot_epoch: Mutex<HashMap<String, u64>>,
    contacts: Arc<Contacts>,
    status: watch::Sender<HqStatusVm>,
    /// Ticks on every change a view of the Agents window reads again on.
    changes: watch::Sender<u64>,
    /// [`Hq::shutdown`] or [`Hq::settle`] ran, and no start since: nothing
    /// signs in or opens. Not behind [`Hq::inner`], which a keychain's question
    /// may hold for a minute: an ending process waits for no lock.
    stopped: std::sync::atomic::AtomicBool,
    /// Held, shared, by an enrolment from its request to its answer kept
    /// ([`Hq::settle`]).
    sending: Arc<tokio::sync::RwLock<()>>,
    /// Ticks when the account may have changed under a credential that a
    /// sign-in gave: an attestation that waits for somebody to sign in looks
    /// again ([`Hq::reconcile`]).
    account_moved: watch::Sender<u64>,
    /// The sessions open on screen, and their pages.
    views: Mutex<HashMap<sessions::AgentSessionRef, timeline::Opened>>,
    /// The units each replica's windows were last set to.
    windows: Mutex<HashMap<(String, String), Vec<String>>>,
    /// When each database's revoked grants units were last asked for again
    /// ([`grants::reask_revoked`]); emptied when the replicas restart.
    grants_asked: Mutex<HashMap<String, std::time::Instant>>,
    /// The files the composers staged, not sent yet ([`attachments::Staging`]).
    staging: attachments::Staging,
    window_task: Mutex<Option<JoinHandle<()>>>,
    /// Decisions whose outcome the server still owes ([`approvals::Decisions`]).
    decisions: std::sync::OnceLock<approvals::Decisions>,
    /// The drive-write approval cards' looks (120.2, [`approvals::card::Cards`]).
    cards: approvals::card::Cards,
    /// A look at the cards is running ([`Hq::look_at_cards`]).
    looking: std::sync::Arc<std::sync::atomic::AtomicBool>,
    /// The sessions' labels last read (120.2, [`session_label::Labels`]).
    labels: session_label::Labels,
    /// What this viewer chose to see ([`live::AgentViewPrefsVm`]), once read.
    prefs: Mutex<Option<live::AgentViewPrefsVm>>,
    /// Ticks when only a presence document moved, or when a `claims`-only
    /// renewal landed while at least one session view is open: nothing else
    /// reads on it.
    live: watch::Sender<u64>,
    /// Whether any held database currently holds an unexpired pending Tier-4
    /// approval, whose `can_decide` depends on the session's claim holder.
    pending_t4: std::sync::atomic::AtomicBool,
    /// One push target request at a time, so the last wish is the one the
    /// server keeps.
    push_turn: tokio::sync::Mutex<()>,
    /// One write of a home document at a time ([`publish`]): a Save and the
    /// link coming back never both send, or both drop, what waits.
    publishing: Mutex<()>,
    /// The person's domains, now and at every change (114.5).
    domains: watch::Sender<DomainsVm>,
    /// The turn to read the domains' people and which drives are the person's own.
    domains_turn: Mutex<()>,
    /// The view last kept on disk, and the turn to keep it.
    domains_kept: Mutex<Option<databases::KeptDomains>>,
    /// [`REDISCOVERY`], shortened by tests.
    rediscovery_ms: AtomicU64,
    /// What the person's devices share of what they use ([`figures`]).
    figures: figures::Figures,
}

fn no_server() -> HqStatusVm {
    HqStatusVm {
        server: None,
        phase: HqPhase::NoServer,
        sentence: phase_sentence(HqPhase::NoServer, None, 0),
        device: None,
        holder: None,
        databases: Vec::new(),
        waiting_here: 0,
        devices: Vec::new(),
        offer: None,
        sign_in: HqSignInVm::unavailable(),
    }
}

fn keychain_key(server: &ServerUrl) -> String {
    format!("{KEYCHAIN_PREFIX}{}", server.as_str())
}

/// A host as the server's rule takes it ([`keeper_core::device_name::host_rule`]),
/// or `None` for one it would refuse: an unknown name, never a stale one.
fn known_host(host: &str) -> Option<String> {
    keeper_core::device_name::host_rule(host)
        .ok()
        .map(str::to_owned)
}

/// Whether the server knows this device by a host other than its name now:
/// both known, and different (the server compares hosts exactly).
fn renamed(pairing: &Pairing, host: Option<&str>) -> bool {
    matches!((pairing.host.as_deref(), host), (Some(had), Some(now)) if had != now)
}

fn route_sentence(server: &ServerUrl, error: &RouteError) -> String {
    match error {
        RouteError::Unauthorized => "The server does not know this device.".to_owned(),
        RouteError::Forbidden(code) | RouteError::Refused { code, .. } => {
            format!("{} refused: {code}.", server.host())
        }
        RouteError::Unreachable(why) => format!("keeper could not reach {}: {why}", server.host()),
        RouteError::Unexpected(why) => {
            format!(
                "{} answered something keeper cannot read: {why}",
                server.host()
            )
        }
    }
}

fn sentence(error: impl std::fmt::Display) -> HqError {
    HqError::Sentence(error.to_string())
}

/// Put what `server` said on the disk, and tell whether it is there. When it
/// cannot be written and this device may read `less` than before, the word
/// before it goes: a restart without the server then opens nothing by it.
async fn keep(
    authorization: &Authorization,
    data_dir: &std::path::Path,
    server: &ServerUrl,
    less: bool,
) -> bool {
    let (said, dir, at) = (authorization.clone(), data_dir.to_owned(), server.clone());
    let kept = tokio::task::spawn_blocking(move || {
        said.save(&dir, &at).inspect_err(|_| {
            if less {
                if let Err(error) = Authorization::forget(&dir, &at) {
                    tracing::warn!(%error, "what the agents server said before could not be dropped");
                }
            }
        })
    })
    .await
    .unwrap_or_else(|error| Err(std::io::Error::other(error)));
    if let Err(error) = &kept {
        tracing::warn!(%error, "what the agents server said about this device could not be kept; it is written again later");
    }
    kept.is_ok()
}

/// Persist `waiting-stale.json` off the async workers, never deleting an
/// existing file on failure (INV-2).
async fn keep_waiting_stale(
    stale: &databases::WaitingStale,
    data_dir: &std::path::Path,
    server: &ServerUrl,
) -> bool {
    let (said, dir, at) = (stale.clone(), data_dir.to_owned(), server.clone());
    let kept = tokio::task::spawn_blocking(move || said.save(&dir, &at))
        .await
        .unwrap_or_else(|error| Err(std::io::Error::other(error)));
    if let Err(error) = &kept {
        tracing::warn!(%error, "pending stale waiting-settings markers could not be kept");
    }
    kept.is_ok()
}

/// Close every replica's network at once, then wait for every owner to stop.
/// Whether each owner returned from its stop, in `retired.replicas`' order.
async fn retire(retired: Retired) -> Vec<bool> {
    for replica in &retired.replicas {
        replica.close();
    }
    let replicas = retired.replicas;
    let count = replicas.len();
    let joined = tokio::task::spawn_blocking(move || {
        replicas
            .iter()
            .map(|replica| replica.join())
            .collect::<Vec<bool>>()
    })
    .await;
    let stopped = joined.unwrap_or_else(|error| {
        tracing::warn!(%error, "an agents replica did not stop cleanly");
        vec![false; count]
    });
    // Only now is the server no longer contacted.
    drop(retired.contact);
    stopped
}

impl Hq {
    /// A service with nothing open yet; [`Hq::start`] reads the setting.
    /// `sign_in` is the account whose sign-in enrols this device.
    /// `device_name` is how the person's other devices will list this one.
    /// `device_host` reads this device's names ([`DeviceHosts`]) at
    /// redemption, at enrolment and at every restart, after any late
    /// platform setup.
    pub fn new(
        platform: Arc<dyn Platform>,
        opener: Arc<dyn Opener>,
        routes: Arc<dyn Routes>,
        sign_in: Arc<dyn signin::SignIn>,
        device_name: String,
        device_host: impl Fn() -> DeviceHosts + Send + Sync + 'static,
    ) -> Arc<Hq> {
        let (status, _) = watch::channel(no_server());
        let (changes, _) = watch::channel(0);
        Arc::new_cyclic(|me| Hq {
            me: me.clone(),
            platform,
            opener,
            routes,
            sign_in,
            #[cfg(test)]
            wall_offset: std::sync::atomic::AtomicI64::new(0),
            #[cfg(test)]
            wall_pin: Mutex::new(None),
            #[cfg(test)]
            doubt_times: std::sync::atomic::AtomicU32::new(databases::OmissionSaid::TIMES),
            #[cfg(test)]
            doubt_over_ms: std::sync::atomic::AtomicI64::new(databases::OmissionSaid::OVER_MS),
            #[cfg(test)]
            fail_auth_save_after_write: std::sync::atomic::AtomicBool::new(false),
            #[cfg(test)]
            fail_domains_reset_after_write: std::sync::atomic::AtomicBool::new(false),
            #[cfg(test)]
            before_stale_persist: Mutex::new(None),
            device_name,
            device_host: Box::new(device_host),
            lifecycle: Arc::new(tokio::sync::Mutex::new(())),
            inner: Mutex::new(Inner::default()),
            pairing_ownership: Mutex::new(PairingOwnership::Unpaired),
            pairing_subject_gen: AtomicU64::new(0),
            may_work: std::sync::OnceLock::new(),
            pending_enrolled: Mutex::default(),
            pending_enrolled_count: std::sync::atomic::AtomicUsize::new(0),
            flushing_pending_enrolled: std::sync::atomic::AtomicBool::new(false),
            in_flight_keep: std::sync::atomic::AtomicUsize::new(0),
            pending_retry: Mutex::default(),
            forgot_epoch: Mutex::default(),
            contacts: Arc::default(),
            status,
            changes,
            stopped: std::sync::atomic::AtomicBool::new(false),
            sending: Arc::default(),
            account_moved: watch::channel(0).0,
            live: watch::channel(0).0,
            pending_t4: std::sync::atomic::AtomicBool::new(false),
            views: Mutex::default(),
            windows: Mutex::default(),
            grants_asked: Mutex::default(),
            staging: attachments::Staging::default(),
            window_task: Mutex::default(),
            decisions: std::sync::OnceLock::new(),
            cards: approvals::card::Cards::default(),
            looking: std::sync::Arc::default(),
            labels: session_label::Labels::default(),
            prefs: Mutex::default(),
            push_turn: tokio::sync::Mutex::new(()),
            publishing: Mutex::default(),
            domains: watch::channel(DomainsVm::default()).0,
            domains_turn: Mutex::default(),
            domains_kept: Mutex::new(None),
            rediscovery_ms: AtomicU64::new(REDISCOVERY.as_millis() as u64),
            figures: figures::Figures::default(),
        })
    }

    /// The person's domains, now and at every change (114.5).
    pub fn domains(&self) -> watch::Receiver<DomainsVm> {
        self.domains.subscribe()
    }

    fn rediscovery(&self) -> Duration {
        Duration::from_millis(self.rediscovery_ms.load(Ordering::Relaxed))
    }

    fn doubt_thresholds(&self) -> (u32, i64) {
        #[cfg(test)]
        {
            (
                self.doubt_times.load(Ordering::SeqCst),
                self.doubt_over_ms.load(Ordering::SeqCst),
            )
        }
        #[cfg(not(test))]
        {
            (
                databases::OmissionSaid::TIMES,
                databases::OmissionSaid::OVER_MS,
            )
        }
    }

    #[cfg(test)]
    pub(crate) fn set_wall_ms(&self, now_ms: i64) {
        *lock(&self.wall_pin) = Some(now_ms);
    }

    #[cfg(test)]
    pub(crate) fn believe_omissions_at_once(&self) {
        self.doubt_times.store(1, Ordering::SeqCst);
        self.doubt_over_ms.store(0, Ordering::SeqCst);
    }

    /// Record that the person explicitly chose to leave `database` by their own
    /// action (`K1-REQ-27`): the next `GET /databases` answer that omits it is
    /// believed at once without waiting for the withdrawal-doubt threshold,
    /// including across a restart. Persists durably to `domains.json` under
    /// `self.domains_kept` BEFORE mutating in-memory state (failing closed when
    /// the protected store is locked, `domains.json` is unreadable/unwritable,
    /// or an actor switch / generation change is in progress), then clears any
    /// accumulated doubt for `database` and schedules an immediate discovery
    /// when inside a Tokio runtime.
    pub fn note_self_leave(&self, database: &str) -> Result<(), HqError> {
        if !routes::is_database_name(database) {
            return Err(HqError::Sentence(format!(
                "{database:?} is not a valid database name."
            )));
        }
        if !self.may_work_now() {
            return Err(HqError::Sentence(
                "The protected store is locked; cannot record leaving this drive yet.".to_owned(),
            ));
        }
        let data_dir = self.data_dir()?;
        let mut kept = lock(&self.domains_kept);
        let (server, generation, key, snapshot, stale_unreadable) = {
            let inner = lock(&self.inner);
            let (Some(server), Some(pairing)) = (inner.server.clone(), inner.pairing.clone())
            else {
                return Err(HqError::Sentence(
                    "This device is not paired with an agents server.".to_owned(),
                ));
            };
            if inner.actor_switch_fenced {
                return Err(HqError::Sentence(
                    "Another account change is in progress; try leaving this drive again."
                        .to_owned(),
                ));
            }
            if inner.waiting_stale.domains_unreadable() {
                return Err(HqError::Sentence(
                    "Saved domain state cannot be read right now; cannot record leaving this drive."
                        .to_owned(),
                ));
            }
            let key = databases::StaleWaiting {
                database: database.to_owned(),
                actor_id: pairing.actor_id,
            };
            let mut snapshot = inner.kept_domains_snapshot();
            snapshot.withdrawal_doubt.retain(|entry| {
                !(entry.database == key.database && entry.actor_id == key.actor_id)
            });
            if !snapshot.self_left.contains(&key) {
                snapshot.self_left.push(key.clone());
                snapshot.self_left.sort();
            }
            let stale_unreadable =
                matches!(inner.waiting_stale, WaitingStaleState::Unreadable { .. });
            (server, inner.generation, key, snapshot, stale_unreadable)
        };
        if !self.may_work_now() {
            return Err(HqError::Sentence(
                "The protected store is locked; cannot record leaving this drive yet.".to_owned(),
            ));
        }
        if stale_unreadable && databases::load_domains_strict(&data_dir, &server).is_err() {
            return Err(HqError::Sentence(
                "Saved domain state cannot be read right now; cannot record leaving this drive."
                    .to_owned(),
            ));
        }
        if kept.as_ref() != Some(&snapshot) {
            databases::save_kept_domains(&data_dir, &server, &snapshot)?;
        }
        let mut inner = lock(&self.inner);
        if inner.generation != generation
            || inner.server.as_ref() != Some(&server)
            || inner.pairing.is_none()
            || inner.actor_switch_fenced
        {
            *kept = None;
            return Err(HqError::Sentence(
                "The agents server state changed while recording leave; try again.".to_owned(),
            ));
        }
        *kept = Some(snapshot);
        inner.discovery_seq = inner.discovery_seq.saturating_add(1);
        let seq = inner.discovery_seq;
        inner.withdrawal_doubt.remove(&key);
        inner.self_left.insert(key, seq);
        if tokio::runtime::Handle::try_current().is_ok() {
            self.schedule_discovery(&mut inner, Duration::ZERO);
        }
        Ok(())
    }

    /// The status, now and at every change.
    pub fn status(&self) -> watch::Receiver<HqStatusVm> {
        self.status.subscribe()
    }

    /// Every agents server a request may still reach: the configured one
    /// while it is linked or asked, and an old one until its last request
    /// has ended. The egress list adds these to the setting.
    pub fn contacting(&self) -> Vec<String> {
        let mut servers: Vec<String> = Vec::new();
        for (_, server) in lock(&self.contacts.live).iter() {
            if !servers.contains(server) {
                servers.push(server.clone());
            }
        }
        servers
    }

    /// The object stores the server announced for the databases this device holds, one per host and port.
    pub fn stores(&self) -> Vec<String> {
        let inner = lock(&self.inner);
        let mut out: Vec<String> = Vec::new();
        for db in &inner.dbs {
            if let Some(origin) = inner.stores.get(&db.name).and_then(StoreSlot::get) {
                let authority = origin.authority();
                if !out.iter().any(|existing| existing == authority) {
                    out.push(authority.to_owned());
                }
            }
        }
        out
    }

    /// One anonymous slot for each domain this device works in, linked or not, and for what was
    /// written here for no server; `None` in the slot of one that should be open and is not,
    /// whose copy does not open, or whose omission is still doubted.
    /// Even the list is unknown during a restart, and while what says which domains are here does
    /// not read: then no copy of them is open. A domain the person left has no slot: nothing is
    /// sent from its copy, whether keeper runs or not.
    pub fn domain_queues(&self) -> Option<Vec<Option<DomainQueues>>> {
        let data = self.platform.data_dir().ok()?;
        let inner = lock(&self.inner);
        if self.stopped.load(Ordering::SeqCst)
            || !matches!(inner.local_open, LocalOpen::Open)
            || inner.keyring_closed.is_some()
            || (inner.is_pairing_unread && inner.pairing.is_none())
            || matches!(inner.waiting_stale, WaitingStaleState::Unreadable { .. })
            || inner.actor_switch_fenced
        {
            return None;
        }
        let queues = |of: Option<(&String, PathBuf)>, file: PathBuf, state: ReplicaState| {
            let (name, graph) = of.unzip();
            (state.link != LinkState::Closed).then(|| DomainQueues {
                name: name.cloned(),
                files: file.with_extension("files"),
                graph,
                jobs: file.with_extension("jobs"),
                outbox: state.outbox,
            })
        };
        let actor = inner
            .pairing
            .as_ref()
            .map(|pairing| pairing.actor_id.as_str());
        let doubted: std::collections::BTreeSet<&str> = inner
            .withdrawal_doubt
            .keys()
            .filter(|key| actor == Some(key.actor_id.as_str()))
            .map(|key| key.database.as_str())
            .collect();
        let expected = inner.authorization.open.iter().map(String::as_str);
        let mut slots: BTreeMap<&str, Option<DomainQueues>> = expected
            .chain(
                inner
                    .domains
                    .domains
                    .iter()
                    .map(|domain| domain.name.as_str()),
            )
            // A held domain whose omission is still doubted has not departed yet,
            // and its queue counts stay unknown (`None`) until doubt clears.
            .chain(doubted.iter().copied())
            // What waits in a copy that does not open nobody knows.
            .chain(inner.unopened.keys().map(String::as_str))
            .map(|name| (name, None))
            .collect();
        for db in &inner.dbs {
            if doubted.contains(db.name.as_str()) {
                continue;
            }
            let of = inner.holding.as_ref().zip(inner.pairing.as_ref());
            let held = of.and_then(|(server, pairing)| {
                let actor = &pairing.actor_id;
                let file = databases::replica(&data, server, &db.name, actor);
                let graph = databases::graph_queue(&data, server, &db.name, actor);
                queues(Some((&db.name, graph)), file, db.replica.state())
            });
            slots.insert(db.name.as_str(), held);
        }
        let local = inner.local.as_ref();
        let local = local.map(|local| queues(None, databases::local_replica(&data), local.state()));
        let local = local.or(inner.local_unopened.map(|_| None));
        Some(slots.into_values().chain(local).collect())
    }

    /// The replica of `database`, when this device holds one.
    pub fn replica(&self, database: &str) -> Option<Arc<dyn Replica>> {
        lock(&self.inner)
            .dbs
            .iter()
            .find(|db| db.name == database)
            .map(|db| Arc::clone(&db.replica))
    }

    /// The organisation's general domain as this device holds it, linked
    /// (story 121.3): its replica, whose `config_values` rows name the model
    /// set, and what the blob route of its server is reached with. `None`
    /// with no server paired, no general domain held, or one that does not
    /// sync. Chosen by its discovery kind, never by its name.
    pub fn general_source(&self) -> Option<GeneralSource> {
        let inner = lock(&self.inner);
        let server = inner.server.as_ref()?;
        let pairing = inner.pairing.as_ref()?;
        let db = inner.dbs.iter().find(|db| {
            db.linked
                && inner.domains.kind_of(&db.name) == Some(keeper_accounts_api::DomainKind::General)
        })?;
        Some(GeneralSource {
            database: db.name.clone(),
            replica: Arc::clone(&db.replica),
            base_url: server.mount(&db.name),
            token: pairing.token.clone(),
            store: inner.stores.get(&db.name).cloned().unwrap_or_default(),
        })
    }

    /// The server and the directory of `database`'s files state on this
    /// device, whether or not it is held now (119.1): a domain the person
    /// left keeps the record that it was left there, so a read of it is
    /// refused with the sentence that says why.
    pub fn files_state(&self, database: &str) -> Option<(String, PathBuf)> {
        let inner = lock(&self.inner);
        let server = inner.server.as_ref()?;
        let pairing = inner.pairing.as_ref()?;
        let data_dir = self.platform.data_dir().ok()?;
        let state_dir = databases::files_state(&data_dir, server, database, &pairing.actor_id);
        Some((server.as_str().to_owned(), state_dir))
    }

    /// Validated counterpart of [`Self::files_state`]: enforces the database name grammar and
    /// rejects symlinked server/database/files-state directories before returning `(server, dir)`.
    pub fn safe_files_state(&self, database: &str) -> Option<(String, PathBuf)> {
        if !crate::routes::is_database_name(database) {
            return None;
        }
        let inner = lock(&self.inner);
        let server = inner.server.as_ref()?;
        let pairing = inner.pairing.as_ref()?;
        let data_dir = self.platform.data_dir().ok()?;
        if !databases::is_safe_replica_path(&data_dir, server, database, &pairing.actor_id) {
            return None;
        }
        let state_dir = databases::files_state(&data_dir, server, database, &pairing.actor_id);
        Some((server.as_str().to_owned(), state_dir))
    }

    /// Every safe `(server, database, files_state)` directory on this device for the active
    /// pairing, including domains the person left.
    #[must_use]
    pub fn files_states(&self) -> Vec<(String, String, PathBuf)> {
        let inner = lock(&self.inner);
        let Some(server) = inner.server.as_ref() else {
            return Vec::new();
        };
        let Some(pairing) = inner.pairing.as_ref() else {
            return Vec::new();
        };
        let Ok(data_dir) = self.platform.data_dir() else {
            return Vec::new();
        };
        let server_str = server.as_str().to_owned();
        databases::files_states_of(&data_dir, server, &pairing.actor_id)
            .into_iter()
            .filter(|(name, _)| crate::routes::is_database_name(name))
            .map(|(name, dir)| (server_str.clone(), name, dir))
            .collect()
    }

    /// This device's paired actor id on the configured server, if paired.
    #[must_use]
    pub fn paired_actor(&self) -> Option<String> {
        lock(&self.inner)
            .pairing
            .as_ref()
            .map(|pairing| pairing.actor_id.clone())
    }

    /// Keeper's platform data directory on this device, if readable.
    #[must_use]
    pub fn data_dir_path(&self) -> Option<PathBuf> {
        self.platform.data_dir().ok()
    }

    /// Whether an omission of `database` from `GET /databases` is currently doubted (not yet
    /// believed as a departure) for the active pairing (`K1-REQ-27`).
    #[must_use]
    pub fn is_doubted(&self, database: &str) -> bool {
        let inner = lock(&self.inner);
        let Some(pairing) = inner.pairing.as_ref() else {
            return false;
        };
        inner
            .withdrawal_doubt
            .contains_key(&databases::StaleWaiting {
                database: database.to_owned(),
                actor_id: pairing.actor_id.clone(),
            })
    }

    fn paired_owner_of(inner: &Inner) -> PairedOwner {
        // Not read yet, not readable, or being changed: that is another thing than nobody.
        if inner.actor_switch_fenced
            || inner.keyring_closed.is_some()
            || matches!(inner.holder, None | Some(HqHolderVm::Failed))
        {
            return PairedOwner::Unknown;
        }
        match (&inner.server, &inner.pairing) {
            (Some(server), Some(pairing))
                if !inner.authorization.removed
                    && !server.as_str().is_empty()
                    && !pairing.actor_id.is_empty() =>
            {
                PairedOwner::Person {
                    server: server.as_str().to_owned(),
                    actor_id: pairing.actor_id.clone(),
                }
            }
            _ => PairedOwner::Nobody,
        }
    }

    /// Who is signed in or paired on this device, together with its monotonic
    /// transition epoch. Even an unobserved `A -> B -> A` or unpair -> re-pair
    /// cycle carries a strictly greater epoch.
    #[must_use]
    pub fn paired_owner_snapshot(&self) -> (PairedOwner, u64) {
        let inner = lock(&self.inner);
        (Self::paired_owner_of(&inner), inner.owner_epoch)
    }

    /// Updates the lock-free pairing-ownership mirror and bumps the pairing
    /// generation counter so consent policies re-evaluate immediately.
    pub(crate) fn set_pairing_ownership_state(&self, ownership: PairingOwnership) {
        *lock(&self.pairing_ownership) = ownership;
        self.pairing_subject_gen.fetch_add(1, Ordering::SeqCst);
    }

    /// Positive ownership classification of this device's active agents-server
    /// pairing (unpaired, manual `(server, actor_id)`, unverified legacy OIDC,
    /// or server-verified OIDC `subject_hash`).
    pub fn pairing_ownership(&self) -> PairingOwnership {
        lock(&self.pairing_ownership).clone()
    }

    /// The SHA-256 `(iss, sub)` subject hash of the OIDC principal whose
    /// sign-in enrolled or attested this device's active agents-server pairing
    /// (`Some` ONLY when [`Self::pairing_ownership`] is [`PairingOwnership::VerifiedOidc`]).
    pub fn pairing_subject_hash(&self) -> Option<String> {
        match lock(&self.pairing_ownership).clone() {
            PairingOwnership::VerifiedOidc { subject_hash } => Some(subject_hash),
            PairingOwnership::Unpaired
            | PairingOwnership::Manual { .. }
            | PairingOwnership::UnverifiedOidc => None,
        }
    }

    /// Monotonic counter bumped whenever this `Hq` installs, replaces, clears,
    /// or updates the OIDC `subject_hash` of its active pairing.
    pub fn pairing_generation(&self) -> u64 {
        self.pairing_subject_gen.load(Ordering::SeqCst)
    }

    /// Registers the protected-store admission callback checked before
    /// scheduled/silent attestation and before persisting pairing updates
    /// (Round 10, P1 #3). Call once right after [`Hq::new`].
    pub fn set_may_work_now(&self, gate: Arc<dyn Fn() -> bool + Send + Sync>) {
        let _ = self.may_work.set(gate);
    }

    /// Whether this device's protected store is currently admitted for
    /// background attestation and pairing persistence.
    pub(crate) fn may_work_now(&self) -> bool {
        self.may_work.get().is_none_or(|gate| gate())
    }

    /// Ensures an active OIDC-bound pairing has a server-verified
    /// `subject_hash`: if already recorded, returns it immediately without
    /// network I/O; if `bound` is set but `subject_hash` was not recorded yet
    /// (e.g. a device upgraded from an older release), runs one silent
    /// `attest` against the server using the current OIDC session and returns
    /// the verified hash on success (never stamping a hash if the server
    /// refuses with `hq.attest.other_person` or any other error).
    pub async fn verify_pairing_subject(&self) -> Option<String> {
        if !self.may_work_now() {
            return None;
        }
        let (existing, should_attest, generation) = {
            let inner = lock(&self.inner);
            let existing = inner.pairing.as_ref().and_then(|p| p.subject_hash.clone());
            let should_attest = existing.is_none()
                && inner.pairing.as_ref().is_some_and(|p| p.bound.is_some())
                && !inner.authorization.removed;
            (existing, should_attest, inner.generation)
        };
        if existing.is_some() || !should_attest {
            return existing;
        }
        let _ = self.attest(generation).await;
        self.pairing_subject_hash()
    }

    /// A domain this device holds, linked, as `keeper-files` opens it
    /// (118.4): who this device is in it, its mount, its credential, the
    /// store the server announced for it, and where its files state (the
    /// cache, the upload plans) lives — beside the replica, never inside it.
    /// `None` with no server paired, the domain not held, not linked, or no
    /// data directory.
    pub fn domain_link(&self, database: &str) -> Option<DomainLink> {
        let inner = lock(&self.inner);
        // Also while its replicas are still being unlinked.
        if inner.authorization.removed {
            return None;
        }
        self.link_of(&inner, database, false)
    }

    /// [`Hq::domain_link`], and the same for a domain this device holds while its
    /// server has not answered since the start: a tablet is opened on a train.
    /// Its credential goes along, so whoever reads by it still asks the server
    /// first and obeys its no; the replica itself syncs nothing until discovery
    /// links it. Its last word stands meanwhile: `None` for a domain it did not list
    /// then, so for one the person left and whose copy is kept, and for every one
    /// when it no longer knew this device. Both outlive a restart.
    pub fn domain_here(&self, database: &str) -> Option<DomainLink> {
        let inner = lock(&self.inner);
        let authorization = &inner.authorization;
        let listed = authorization.open.iter().any(|name| name == database);
        if authorization.removed || !listed {
            return None;
        }
        self.link_of(&inner, database, true)
    }

    /// `database` linked, or with `unlinked` as it is held.
    fn link_of(&self, inner: &Inner, database: &str, unlinked: bool) -> Option<DomainLink> {
        let server = inner.server.as_ref()?;
        let pairing = inner.pairing.as_ref()?;
        let db = inner
            .dbs
            .iter()
            .find(|db| (db.linked || unlinked) && db.name == database)?;
        let data_dir = self.platform.data_dir().ok()?;
        let state_dir = databases::files_state(&data_dir, server, database, &pairing.actor_id);
        Some(DomainLink {
            source: Source {
                database: db.name.clone(),
                replica: Arc::clone(&db.replica),
                actor: pairing.actor_id.clone(),
                client: pairing.client_id.clone(),
            },
            server: server.as_str().to_owned(),
            base_url: server.mount(&db.name),
            token: pairing.token.clone(),
            store: inner.stores.get(&db.name).cloned().unwrap_or_default(),
            state_dir,
            graph_state: databases::server_dir(&data_dir, server),
        })
    }

    /// Read-only check of a domain's node placement switch (`GET /<domain>/jobs/placement`)
    /// so the Workflows place can tell the person before showing a start form whether node
    /// placement is off or access is forbidden (story 5.4, C5-REQ-12).
    pub async fn jobs_placement(&self, database: &str) -> keeper_jobs::vm::JobsPlacementVm {
        let unknown = || keeper_jobs::vm::JobsPlacementVm {
            domain: database.to_owned(),
            node_placement: None,
            forbidden: false,
            role: None,
        };
        let Some(link) = self.domain_link(database) else {
            return unknown();
        };
        let url = format!("{}/jobs/placement", link.base_url.trim_end_matches('/'));
        let Ok(client) = reqwest::Client::builder()
            .timeout(Duration::from_secs(3))
            .redirect(reqwest::redirect::Policy::none())
            .build()
        else {
            return unknown();
        };
        let Ok(response) = client.get(&url).bearer_auth(&link.token).send().await else {
            return unknown();
        };
        if response.status() == reqwest::StatusCode::FORBIDDEN {
            return keeper_jobs::vm::JobsPlacementVm {
                domain: database.to_owned(),
                node_placement: None,
                forbidden: true,
                role: None,
            };
        }
        if !response.status().is_success() {
            return unknown();
        }
        let Ok(body) = response.json::<serde_json::Value>().await else {
            return unknown();
        };
        let node_placement = body.get("node").and_then(serde_json::Value::as_bool);
        let role = body
            .get("role")
            .and_then(serde_json::Value::as_str)
            .filter(|r| matches!(*r, "reader" | "editor" | "reviewer" | "owner"))
            .map(str::to_owned);
        keeper_jobs::vm::JobsPlacementVm {
            domain: database.to_owned(),
            node_placement,
            forbidden: false,
            role,
        }
    }

    /// The replica of what is written while no server is paired.
    pub fn local(&self) -> Option<Arc<dyn Replica>> {
        lock(&self.inner).local.clone()
    }

    fn data_dir(&self) -> Result<PathBuf, HqError> {
        Ok(self.platform.data_dir()?)
    }

    /// Backfill only from a host already recorded with this credential.
    /// Today's OS name cannot recover its former server host (R607-05).
    fn backfill_hosts_with(
        platform: &dyn Platform,
        server: &ServerUrl,
        pairing: Pairing,
    ) -> Pairing {
        if pairing.enrolled_host.is_some() || pairing.host.is_none() {
            return pairing;
        }
        let record = Pairing {
            enrolled_host: pairing.host.clone(),
            ..pairing
        };
        match serde_json::to_string(&record) {
            Ok(stored) => {
                if let Err(error) = platform.keychain_set(&keychain_key(server), &stored) {
                    tracing::warn!(%error, "the agents server credential's hosts could not be kept");
                }
            }
            Err(error) => {
                tracing::warn!(%error, "the agents server credential's hosts could not be kept")
            }
        }
        record
    }

    fn read_pairing_with(
        platform: &dyn Platform,
        server: &ServerUrl,
    ) -> Result<Option<Pairing>, HqError> {
        Ok(Self::stored_pairing_with(platform, server)?.flatten())
    }

    /// The pairing in the keychain, if there is one; `Some(None)` is one that does not read.
    fn stored_pairing_with(
        platform: &dyn Platform,
        server: &ServerUrl,
    ) -> Result<Option<Option<Pairing>>, HqError> {
        let Some(stored) = platform.keychain_get(&keychain_key(server))? else {
            return Ok(None);
        };
        match serde_json::from_str::<Pairing>(&stored) {
            Ok(pairing) => Ok(Some(Some(pairing))),
            Err(error) => {
                tracing::warn!(%error, "the agents server pairing in the keychain is unreadable; treating this device as not paired");
                Ok(Some(None))
            }
        }
    }

    /// Open replicas off the async workers, each for itself: the answer has
    /// one for each of `specs`, in their order, opened or why not. Never
    /// touches the network.
    ///
    /// # Errors
    ///
    /// The protected store is locked. Then a copy does not open for that
    /// reason, which says nothing of the copy: all are closed again, and wait
    /// for the store to be unlocked.
    async fn open_all(&self, specs: Vec<ReplicaSpec>) -> Result<Vec<Opened>, HqError> {
        loop {
            let was_unlocked = self.may_work_now();
            let opened = self.open_each(specs.clone()).await?;
            let failed = opened.iter().find_map(|one| one.as_ref().err().cloned());
            let Some(why) = failed else {
                return Ok(opened);
            };
            if was_unlocked && self.may_work_now() {
                return Ok(opened);
            }
            retire(Retired {
                replicas: opened.into_iter().flatten().collect(),
                contact: None,
            })
            .await;
            // Unlocked while they opened: what did not open then may now.
            if !self.may_work_now() {
                return Err(HqError::Sentence(why));
            }
        }
    }

    async fn open_each(&self, specs: Vec<ReplicaSpec>) -> Result<Vec<Opened>, HqError> {
        let opener = Arc::clone(&self.opener);
        tokio::task::spawn_blocking(move || {
            let open = |spec: ReplicaSpec| {
                if let Some(parent) = spec.path.parent() {
                    std::fs::create_dir_all(parent).map_err(|error| error.to_string())?;
                }
                opener.open(spec).map_err(|error| error.to_string())
            };
            specs.into_iter().map(open).collect::<Vec<Opened>>()
        })
        .await
        .map_err(sentence)
    }

    /// `database`'s copy did not open: it stands under [`Inner::unopened`].
    /// The caller goes on to [`Hq::try_unopened_later`].
    fn left_unopened(inner: &mut Inner, database: String, why: &str) {
        let before = inner.unopened.get(&database).copied();
        let copy = Unopened::after(before, &database, why);
        inner.unopened.insert(database, copy);
    }

    /// What is said of `database` where this device's copy of it does not open.
    #[must_use]
    pub fn unopened(&self, database: &str) -> Option<&'static str> {
        let inner = lock(&self.inner);
        inner.unopened.get(database).map(|copy| copy.said)
    }

    /// Try the copies that do not open again once the first of their waits
    /// ends, server or no server. `lifecycle` is held.
    fn try_unopened_later(&self, inner: &mut Inner) {
        if let Some(waiting) = inner.trying.take() {
            waiting.abort();
        }
        let copies = inner.unopened.values().chain(&inner.local_unopened);
        let Some(due) = copies.filter_map(|copy| copy.tries.until).min() else {
            return;
        };
        let (me, generation) = (self.me.clone(), inner.generation);
        let task = tokio::spawn(async move {
            tokio::time::sleep_until(due).await;
            let Some(hq) = me.upgrade() else { return };
            if let Err(error) = hq.try_unopened(generation).await {
                tracing::warn!(%error, "the copies that do not open could not be tried again");
            }
        });
        inner.trying = Some(task.abort_handle());
        inner.tasks.retain(|task| !task.is_finished());
        inner.tasks.push(task);
    }

    /// Open the copies whose wait has ended, without their link: one that opens
    /// is read again at once, and the next answer of the server links it.
    async fn try_unopened(&self, generation: u64) -> Result<(), HqError> {
        let _lifecycle = self.lifecycle.lock().await;
        let data_dir = self.data_dir()?;
        let is_local_here = databases::local_replica(&data_dir).is_file();
        let (server, pairing, local, names) = {
            let mut inner = lock(&self.inner);
            if inner.generation != generation {
                return Ok(());
            }
            inner.trying = None;
            // Somebody took it away; a paired device makes no new one.
            inner.local_unopened = inner.local_unopened.filter(|_| is_local_here);
            let holding = inner.server.clone();
            let holding = holding.or_else(|| databases::remembered_server(&data_dir));
            let (Some(server), Some(pairing)) = (holding, inner.pairing.clone()) else {
                return Ok(());
            };
            let local = inner.local_unopened.is_some_and(|copy| copy.is_due());
            let due = inner.unopened.iter().filter(|(_, copy)| copy.is_due());
            let names: Vec<String> = due.map(|(name, _)| name.clone()).collect();
            (server, pairing, local, names)
        };
        let (names, astray): (Vec<String>, Vec<String>) = names.into_iter().partition(|name| {
            databases::is_safe_replica_path(&data_dir, &server, name, &pairing.actor_id)
        });
        let specs: Vec<ReplicaSpec> = {
            let mut inner = lock(&self.inner);
            let local = local.then(|| Self::local_spec(&data_dir));
            let held = names.iter().map(|name| {
                let store = store_slot(&mut inner.stores, name);
                Self::spec(&data_dir, &server, &pairing, name, false, store)
            });
            local.into_iter().chain(held).collect()
        };
        let opened = self.open_all(specs).await;
        {
            let mut inner = lock(&self.inner);
            let inner = &mut *inner;
            if inner.generation != generation {
                for replica in opened.iter().flatten().flatten() {
                    replica.close();
                }
                return Ok(());
            }
            for name in astray {
                Self::left_unopened(inner, name, "its path leads elsewhere");
            }
            let mut opened = match opened {
                Ok(opened) => opened.into_iter(),
                Err(error) => {
                    // Locked: no try at all, so nothing is added to the waits.
                    let later = Instant::now() + self.rediscovery();
                    let copies = inner.unopened.values_mut().chain(&mut inner.local_unopened);
                    for copy in copies.filter(|copy| copy.is_due()) {
                        copy.tries.until = Some(later);
                    }
                    self.try_unopened_later(inner);
                    return Err(error);
                }
            };
            match local.then(|| opened.next()).flatten() {
                Some(Ok(replica)) => {
                    inner.local_unopened = None;
                    let task = self.watch_replica(None, &replica, generation);
                    inner.tasks.push(task);
                    inner.local = Some(replica);
                }
                Some(Err(why)) => {
                    let copy = Unopened::after(inner.local_unopened, "local", &why);
                    inner.local_unopened = Some(copy);
                }
                None => {}
            }
            let mut any_opened = false;
            for (name, opened) in names.into_iter().zip(opened) {
                match opened {
                    Ok(replica) => {
                        any_opened = true;
                        inner.unopened.remove(&name);
                        let task = self.watch_replica(Some(name.clone()), &replica, generation);
                        inner.tasks.push(task);
                        inner.dbs.push(Db {
                            name,
                            replica,
                            linked: false,
                            refusal_counted: false,
                        });
                    }
                    Err(why) => Self::left_unopened(inner, name, &why),
                }
            }
            if any_opened && inner.server.is_some() && !inner.authorization.removed {
                self.schedule_discovery(inner, Duration::ZERO);
            }
            self.try_unopened_later(inner);
        }
        self.publish();
        Ok(())
    }

    /// The replica of what is written while no server is paired.
    fn local_spec(data_dir: &std::path::Path) -> ReplicaSpec {
        ReplicaSpec {
            database: "local".to_owned(),
            path: databases::local_replica(data_dir),
            client_id: None,
            link: None,
            units: Vec::new(),
            watch_presence: None,
        }
    }

    fn spec(
        data_dir: &std::path::Path,
        server: &ServerUrl,
        pairing: &Pairing,
        database: &str,
        linked: bool,
        store: StoreSlot,
    ) -> ReplicaSpec {
        ReplicaSpec {
            database: database.to_owned(),
            path: databases::replica(data_dir, server, database, &pairing.actor_id),
            client_id: Some(pairing.client_id.clone()),
            link: linked.then(|| Link {
                base_url: server.mount(database),
                token: pairing.token.clone(),
                store,
            }),
            // The directory (actors, clients, agent profiles), this actor's
            // memberships and its preferences: one unit each.
            units: if linked {
                vec![
                    Unit::of("dir", database),
                    Unit::of("member", &pairing.actor_id),
                    Unit::of("actor", &pairing.actor_id),
                ]
            } else {
                Vec::new()
            },
            watch_presence: linked.then(|| instances::dir_key(database)),
        }
    }

    /// Read `agents.server_url` and the pairing and open every replica the
    /// device holds — local-only, so every read answers before the server
    /// does — then ask the server which of them sync.
    pub async fn start(&self) -> Result<(), HqError> {
        let _lifecycle = self.lifecycle.lock().await;
        self.stopped.store(false, Ordering::SeqCst);
        self.sign_in.invalidate();
        self.restart().await?;
        self.follow_windows();
        Ok(())
    }

    /// Follow the effective settings: the view preferences (a settings file
    /// or another device may have switched them) and the server — a no-op
    /// when it still names what this service runs, a restart otherwise.
    /// Nothing once this service was stopped: [`Hq::start`] alone begins again.
    pub async fn reconcile(&self) -> Result<(), HqError> {
        let _lifecycle = self.lifecycle.lock().await;
        if self.stopped.load(Ordering::SeqCst) {
            return Ok(());
        }
        self.sign_in.invalidate();
        self.reread_view_prefs();
        let stored = keeper_core::registry::get_agents_server_url(&self.data_dir()?)?;
        let wanted = stored.as_deref().map(ServerUrl::parse);
        let unchanged = {
            let inner = lock(&self.inner);
            ((!inner.restart_needed
                && inner.keyring_closed.is_none()
                && !matches!(inner.local_open, LocalOpen::Failed(_)))
                || !self.may_work_now())
                && match &wanted {
                    None | Some(Ok(None)) => inner.server.is_none() && !inner.address_refused,
                    Some(Ok(Some(server))) => inner.server.as_ref() == Some(server),
                    Some(Err(_)) => inner.address_refused,
                }
        };
        if unchanged {
            // An explicit reconcile clears `Outcome::Unsure` so an uncertain
            // new-device enrollment can be retried on person/setting action
            // alone — never from incidental background triggers (Round 13, #3).
            {
                let mut inner = lock(&self.inner);
                if matches!(inner.sign_in.outcome, Some(signin::Outcome::Unsure(_))) {
                    inner.sign_in.outcome = None;
                    inner.sign_in.tried = None;
                }
            }
            // An account signed in or out, or another account set up: a
            // device that can sign in now does.
            self.consider_sign_in();
            return Ok(());
        }
        tracing::info!("the agents server setting changed; following it");
        self.restart().await
    }

    /// Stop everything: no request after this returns. For a process
    /// ending, or a test's restart.
    pub async fn shutdown(&self) {
        let _lifecycle = self.lifecycle.lock().await;
        self.cancel_pending_enrolled_retry();
        let retired = {
            let mut inner = lock(&self.inner);
            inner.generation += 1;
            self.stopped.store(true, Ordering::SeqCst);
            Self::retire_all(&mut inner)
        };
        retire(retired).await;
    }

    /// For a process about to end: sign in no more, open nothing more, and
    /// wait until what was sent is kept. An enrolment on its way may have
    /// rotated this device's credential at the server, and a refresh of the
    /// account's session has spent its token; lost, neither can be asked for
    /// again. The caller bounds it.
    pub async fn settle(&self) {
        // First: an attempt that comes to its request later finds it
        // ([`Hq::commit`]), and one that came before holds `sending`.
        self.stopped.store(true, Ordering::SeqCst);
        self.cancel_pending_enrolled_retry();
        // Hold the exclusive `sending` write guard across deferred-credential
        // settlement so no previously spawned `reconcile_pending_enrolled`
        // task can acquire `sending.read_owned()` and race `settle()` on the
        // queue (Round 13, P1 #2).
        let _sending = self.sending.write().await;
        self.flush_pending_enrolled_for_settle().await;
        drop(_sending);
        keeper_core::org_account::session::settle().await;
    }

    fn retire_all(inner: &mut Inner) -> Retired {
        for task in inner.tasks.drain(..) {
            task.abort();
        }
        // The sign-in attempt of the configuration retired here sends
        // nothing more (R1096-02); one already sent keeps what it is answered.
        inner.sign_in.cancel();
        inner.discovering = false;
        inner.discovery_wait = None;
        inner.trying = None;
        let mut replicas: Vec<Arc<dyn Replica>> =
            inner.dbs.drain(..).map(|db| db.replica).collect();
        replicas.extend(inner.local.take());
        Retired {
            replicas,
            contact: inner.linked_contact.take(),
        }
    }

    /// Record that startup cannot read this device's holder yet (for example,
    /// daemon preflight found an unavailable secret store) without setting
    /// `local_open` to `Failed`, so windows show a retryable state instead of
    /// spinning while the caller manages retries.
    pub fn mark_holder_failed(&self) {
        {
            let mut inner = lock(&self.inner);
            if inner.holder.is_none() {
                inner.holder = Some(HqHolderVm::Failed);
            }
        }
        self.publish();
        self.status.send_modify(|_| {});
    }

    /// Record that the desktop keyring is locked or did not answer before this
    /// device's pairing could be read, keeping `server` visible so Settings
    /// shows [`HqPhase::KeyringClosed`] instead of [`HqPhase::NoServer`] or
    /// [`HqPhase::NotPaired`]. Deletes nothing and leaves `local_open`
    /// unchanged while the caller manages background retries.
    pub fn mark_keyring_closed(&self, server: Option<ServerUrl>, why: String) {
        {
            let mut inner = lock(&self.inner);
            if server.is_some() && inner.pairing.is_none() {
                inner.server = server;
            }
            inner.keyring_closed = Some(why);
            if inner.holder.is_none() {
                inner.holder = Some(HqHolderVm::Failed);
            }
        }
        self.publish();
        self.status.send_modify(|_| {});
    }

    fn keyring_closed_pair_refusal() -> HqError {
        HqError::Sentence(
            "Your desktop keyring is closed, so keeper cannot pair this device right now. \
             Unlock your keyring first so keeper can read any existing pairing."
                .to_owned(),
        )
    }

    /// Retry local startup in the background when an earlier start failed
    /// before this device's holder could be read. A no-op once open or stopped.
    pub fn retry_failed(self: &Arc<Self>) {
        if self.stopped.load(Ordering::SeqCst) {
            return;
        }
        if !matches!(lock(&self.inner).local_open, LocalOpen::Failed(_)) {
            return;
        }
        let hq = Arc::clone(self);
        tokio::spawn(async move {
            match hq.reconcile().await {
                Ok(()) => hq.follow_windows(),
                Err(error) => tracing::warn!(%error, "the agents server could not retry startup"),
            }
        });
    }

    /// The lifecycle lock is held. While the replicas on disk reopen, a
    /// session not found is still arriving ([`LocalOpen`]); once they are
    /// open, or the reopen failed, every open waiting on them is told to ask
    /// again through the status — even when it reads the same.
    async fn restart(&self) -> Result<(), HqError> {
        let before_gen = {
            let mut inner = lock(&self.inner);
            inner.local_open = LocalOpen::Opening;
            inner.generation
        };
        // A new link asks again for every grants unit the server refused.
        lock(&self.grants_asked).clear();
        let reopened = self.reopen().await;
        if let Err(error) = &reopened {
            let mut inner = lock(&self.inner);
            inner.local_open = LocalOpen::Failed(error.to_string());
            // When `reopen` fails before reading the disk/keychain holder
            // (`generation` did not advance), publish `Failed` rather than
            // leaving `holder` absent forever.
            if inner.generation == before_gen {
                inner.holder = Some(HqHolderVm::Failed);
            }
        } else {
            lock(&self.inner).restart_needed = false;
        }
        self.publish();
        self.status.send_modify(|_| {});
        if reopened.is_ok() {
            self.consider_sign_in();
        }
        reopened
    }

    /// [`Hq::restart`]'s work: settles [`LocalOpen::Open`] with the replicas
    /// it installs.
    async fn reopen(&self) -> Result<(), HqError> {
        let data_dir = self.data_dir()?;
        let stored = keeper_core::registry::get_agents_server_url(&data_dir)?;
        let (server, address_refused) = match stored.as_deref().map(ServerUrl::parse) {
            None | Some(Ok(None)) => (None, false),
            Some(Ok(Some(server))) => (Some(server), false),
            Some(Err(_)) => (None, true),
        };
        // With no address, the server this device last synced with keeps its
        // replicas listed and written to; nothing of it links (106.1 AC 2).
        let holding = match &server {
            Some(server) => Some(server.clone()),
            None => databases::remembered_server(&data_dir),
        };
        // This device's names now, read once per configuration and never
        // under the lock: the shell reads a setting and asks the OS.
        let hosts = (self.device_host)();
        // Mid-run keyring lock/crash continuity: if this server ALREADY has a
        // live in-memory pairing (not waiting on a post-enrollment
        // `restart_needed` transition), keep using it instead of logging the
        // person out when a subsequent keychain read fails.
        let in_memory_pairing = {
            let inner = lock(&self.inner);
            match (
                &holding,
                &inner.server,
                &inner.pairing,
                inner.restart_needed,
            ) {
                (Some(holding), Some(current), Some(pairing), false) if current == holding => {
                    Some(pairing.clone())
                }
                _ => None,
            }
        };
        let stored = match &holding {
            Some(holding) => {
                let platform = Arc::clone(&self.platform);
                let holding_for_read = holding.clone();
                let read = tokio::task::spawn_blocking(move || {
                    Self::stored_pairing_with(platform.as_ref(), &holding_for_read).map(|stored| {
                        stored.map(|pairing| {
                            pairing.map(|pairing| {
                                Self::backfill_hosts_with(
                                    platform.as_ref(),
                                    &holding_for_read,
                                    pairing,
                                )
                            })
                        })
                    })
                })
                .await
                .map_err(sentence)?;
                match read {
                    Ok(stored) => stored,
                    Err(HqError::Core(CoreError::Platform(PlatformError::Keychain(why)))) => {
                        if let Some(existing) = in_memory_pairing {
                            tracing::warn!(
                                %why,
                                server = %holding.host(),
                                "the desktop keyring is closed; keeping this device's in-memory pairing"
                            );
                            Some(Some(existing))
                        } else {
                            {
                                let mut inner = lock(&self.inner);
                                inner.server = server.clone();
                                inner.address_refused = address_refused;
                                inner.keyring_closed = Some(why.clone());
                                if inner.holder.is_none() {
                                    inner.holder = Some(HqHolderVm::Failed);
                                }
                            }
                            return Err(HqError::Core(CoreError::Platform(
                                PlatformError::Keychain(why),
                            )));
                        }
                    }
                    Err(error) => return Err(error),
                }
            }
            None => None,
        };
        let is_pairing_unread = match &holding {
            Some(_) => matches!(stored, Some(None)),
            None => databases::is_remembered_unread(&data_dir),
        };
        let pairing = stored.flatten();
        if let (Some(server), Some(_)) = (&server, &pairing) {
            if let Err(error) = databases::remember_server(&data_dir, server) {
                tracing::warn!(%error, "which agents server this device syncs with could not be kept");
            }
        }
        let (authorization, domains, private_stale, withdrawal_doubt, self_left, waiting_stale) =
            match (&holding, &pairing) {
                (Some(holding), Some(_)) => {
                    let mut stale = match databases::WaitingStale::load(&data_dir, holding) {
                        Ok(ws) => WaitingStaleState::Loaded(ws),
                        Err(error) => {
                            tracing::warn!(
                                %error,
                                "waiting-stale.json could not be read; failing closed on held replicas"
                            );
                            WaitingStaleState::Unreadable {
                                pending: std::collections::BTreeSet::new(),
                                domains_unreadable: false,
                                blind_always_listed: None,
                            }
                        }
                    };
                    let (domains, private_stale, withdrawal_doubt, self_left) =
                        match databases::load_kept_domains_strict(&data_dir, holding) {
                            Ok(kept) => (
                                kept.view,
                                kept.private_stale
                                    .into_iter()
                                    .collect::<std::collections::BTreeSet<_>>(),
                                kept.withdrawal_doubt
                                    .into_iter()
                                    .filter(|entry| entry.said.times > 0)
                                    .map(|entry| {
                                        (
                                            databases::StaleWaiting {
                                                database: entry.database,
                                                actor_id: entry.actor_id,
                                            },
                                            entry.said,
                                        )
                                    })
                                    .collect::<BTreeMap<_, _>>(),
                                kept.self_left
                                    .into_iter()
                                    .map(|entry| (entry, 0u64))
                                    .collect::<BTreeMap<_, _>>(),
                            ),
                            Err(error) => {
                                tracing::warn!(
                                    %error,
                                    "domains.json could not be read; failing closed on held replicas"
                                );
                                stale = WaitingStaleState::Unreadable {
                                    pending: std::collections::BTreeSet::new(),
                                    domains_unreadable: true,
                                    blind_always_listed: None,
                                };
                                (
                                    DomainsVm::default(),
                                    std::collections::BTreeSet::new(),
                                    BTreeMap::new(),
                                    BTreeMap::new(),
                                )
                            }
                        };
                    (
                        Authorization::load(&data_dir, holding),
                        domains,
                        private_stale,
                        withdrawal_doubt,
                        self_left,
                        stale,
                    )
                }
                _ => (
                    Authorization::default(),
                    DomainsVm::default(),
                    std::collections::BTreeSet::new(),
                    BTreeMap::new(),
                    BTreeMap::new(),
                    WaitingStaleState::default(),
                ),
            };
        // The view is kept again under this configuration's server.
        *lock(&self.domains_kept) = None;
        let host = known_host(&hosts.name);
        let (retired, generation) = {
            let mut inner = lock(&self.inner);
            let before_owner = Self::paired_owner_of(&inner);
            let before_cred = inner
                .pairing
                .as_ref()
                .map(|p| (p.client_id.clone(), p.token.clone()));
            inner.generation += 1;
            let retired = Self::retire_all(&mut inner);
            if inner.server != server {
                inner.refusals.clear();
                inner.stores.clear();
            }
            inner.server = server.clone();
            inner.holding = holding.clone();
            inner.address_refused = address_refused;
            inner.keyring_closed = None;
            inner.pairing = pairing.clone();
            inner.is_pairing_unread = is_pairing_unread;
            self.set_pairing_ownership_state(pairing_ownership_of(
                server.as_ref(),
                pairing.as_ref(),
                authorization.removed,
            ));
            inner.holder = Some(match (&holding, &pairing) {
                (Some(server), Some(pairing)) => HqHolderVm::Person {
                    server: server.as_str().to_owned(),
                    actor_id: pairing.actor_id.clone(),
                    client_id: pairing.client_id.clone(),
                },
                _ => HqHolderVm::Nobody,
            });
            let removed_changed = inner.authorization.removed != authorization.removed;
            inner.authorization = authorization.clone();
            if removed_changed {
                self.set_pairing_ownership_state(pairing_ownership_of(
                    inner.server.as_ref(),
                    inner.pairing.as_ref(),
                    inner.authorization.removed,
                ));
            }
            inner.waiting_stale = waiting_stale;
            inner.domains = domains;
            inner.private_stale = private_stale;
            inner.withdrawal_doubt = withdrawal_doubt;
            inner.self_left = self_left;
            inner.discovery_seq = 0;
            inner.actor_switch_fenced = false;
            let after_owner = Self::paired_owner_of(&inner);
            let after_cred = inner
                .pairing
                .as_ref()
                .map(|p| (p.client_id.clone(), p.token.clone()));
            if before_owner != after_owner || before_cred != after_cred {
                inner.owner_epoch = inner.owner_epoch.saturating_add(1);
            }
            inner.answered = false;
            inner.offline = false;
            inner.refused = 0;
            inner.unopened.clear();
            inner.local_unopened = None;
            inner.attesting = None;
            inner.sign_in = signin::SignInMemo::default();
            inner.host = host;
            (retired, inner.generation)
        };
        // Every old request ends before the new configuration is published.
        retire(retired).await;

        let root = databases::root(&data_dir);
        std::fs::create_dir_all(&root)?;
        exclude_from_backup_best_effort(self.platform.as_ref(), &root);
        let mut specs = Vec::new();
        let open_local = pairing.is_none() || databases::local_replica(&data_dir).is_file();
        if open_local {
            specs.push(Self::local_spec(&data_dir));
        }
        // A kept copy of a domain the person left is not opened (114.5): it
        // waits, with its writes, for a discovery that lists it again. Also
        // skip any domain marked in `waiting-stale.json` for this actor (or
        // all domains if `waiting-stale.json` is unreadable/corrupt) so INV-2
        // holds across crashes, failed `domains.json` saves, and removals
        // without interfering with 114.5-AC4 or narrower re-pairing.
        let held: Vec<String> = match (&holding, &pairing) {
            (Some(holding), Some(pairing)) => {
                let inner = lock(&self.inner);
                databases::held(&data_dir, holding, &pairing.actor_id)
                    .into_iter()
                    .filter(|name| {
                        !inner.domains.is_kept(name)
                            && !inner.waiting_stale.is_stale(name, &pairing.actor_id)
                            && !inner.private_stale.contains(&databases::StaleWaiting {
                                database: name.clone(),
                                actor_id: pairing.actor_id.clone(),
                            })
                    })
                    .collect()
            }
            _ => Vec::new(),
        };
        if let (Some(holding), Some(pairing)) = (&holding, &pairing) {
            let mut inner = lock(&self.inner);
            for name in &held {
                let store = store_slot(&mut inner.stores, name);
                specs.push(Self::spec(&data_dir, holding, pairing, name, false, store));
            }
        }
        let mut opened = self.open_all(specs).await?.into_iter();
        // What was written before any pairing has no server to bring it again,
        // and a paired device has its domains all the same.
        let (local, local_unopened) = match open_local.then(|| opened.next()).flatten() {
            Some(Err(why)) if pairing.is_none() => return Err(HqError::Sentence(why)),
            Some(Err(why)) => (None, Some(Unopened::after(None, "local", &why))),
            Some(Ok(replica)) => (Some(replica), None),
            None => (None, None),
        };
        {
            let mut inner = lock(&self.inner);
            inner.local = local;
            inner.local_unopened = local_unopened;
            for (name, opened) in held.into_iter().zip(opened) {
                match opened {
                    Ok(replica) => inner.dbs.push(Db {
                        name,
                        replica,
                        linked: false,
                        refusal_counted: false,
                    }),
                    Err(why) => Self::left_unopened(&mut inner, name, &why),
                }
            }
            let watched: Vec<(Option<String>, Arc<dyn Replica>)> = inner
                .local
                .iter()
                .map(|local| (None, Arc::clone(local)))
                .chain(
                    inner
                        .dbs
                        .iter()
                        .map(|db| (Some(db.name.clone()), Arc::clone(&db.replica))),
                )
                .collect();
            for (name, replica) in watched {
                let task = self.watch_replica(name, &replica, generation);
                inner.tasks.push(task);
            }
            self.try_unopened_later(&mut inner);
            // With no address nothing is asked at all. A device the server did
            // not know the last time asks as any other: what it held stays
            // unlinked until an answer says it is known again.
            if server.is_some() && pairing.is_some() {
                self.schedule_discovery(&mut inner, Duration::ZERO);
            }
            // A credential that came from a sign-in stays attested.
            if let (Some(_), Some(bound), false) = (
                &server,
                pairing.as_ref().and_then(|pairing| pairing.bound),
                authorization.removed,
            ) {
                let unverified = pairing
                    .as_ref()
                    .is_some_and(|pairing| pairing.subject_hash.is_none());
                self.schedule_attest(&mut inner, bound, unverified);
            }
            inner.local_open = LocalOpen::Open;
        }
        Ok(())
    }

    /// Recompute the status whenever `replica` publishes; count a refusal of
    /// `database` once per replica.
    fn watch_replica(
        &self,
        database: Option<String>,
        replica: &Arc<dyn Replica>,
        generation: u64,
    ) -> JoinHandle<()> {
        let mut states = replica.watch();
        let me = self.me.clone();
        let watched = Arc::downgrade(replica);
        tokio::spawn(async move {
            // The link may be live before anything is watched: what waited
            // for it goes now.
            if let (Some(hq), Some(database)) = (me.upgrade(), database.clone()) {
                tokio::task::spawn_blocking(move || hq.send_waiting_settings(&database));
            }
            // Nothing is taken as seen before the first change: one landing
            // before this task first runs is still published.
            let mut last: Option<ReplicaState> = None;
            while states.changed().await.is_ok() {
                let state = *states.borrow_and_update();
                let Some(hq) = me.upgrade() else { return };
                // A tail moving or a `claims`-only renewal is the open
                // sessions' alone: nothing the status, lists, search or drive
                // views read changed (unless a pending Tier-4 approval waits
                // on the claim holder).
                let live_only = last.is_some_and(|last| {
                    ReplicaState {
                        presence: last.presence,
                        claims: last.claims,
                        ..state
                    } == last
                });
                let presence_moved = last.is_none_or(|last| last.presence != state.presence);
                let claims_moved = last.is_none_or(|last| last.claims != state.claims);
                last = Some(state);
                if live_only {
                    if claims_moved && hq.has_pending_t4() {
                        hq.touch();
                    }
                    if presence_moved || (claims_moved && hq.has_open_views()) {
                        hq.live.send_modify(|tick| *tick = tick.wrapping_add(1));
                    }
                    if presence_moved {
                        hq.look_at_figures();
                    }
                    continue;
                }
                if let Some(database) = &database {
                    hq.on_link(database, &watched, state.link, generation);
                    // A refusal of a note's focus may have arrived (§ 9.1a):
                    // its message goes again without it, off this task. A
                    // settings document and a run of a connection that waited
                    // for the link go too.
                    let (hq, database) = (Arc::clone(&hq), database.clone());
                    tokio::task::spawn_blocking(move || {
                        hq.resend_withheld(&database);
                        hq.send_waiting_settings(&database);
                        hq.send_asked_runs(&database);
                    });
                }
                hq.publish();
            }
        })
    }

    fn on_link(
        &self,
        database: &str,
        replica: &Weak<dyn Replica>,
        link: LinkState,
        generation: u64,
    ) {
        let mut inner = lock(&self.inner);
        if inner.generation != generation {
            return;
        }
        let Some(db) = inner.dbs.iter_mut().find(|db| {
            db.name == database
                && replica
                    .upgrade()
                    .is_some_and(|replica| Arc::ptr_eq(&replica, &db.replica))
        }) else {
            return;
        };
        match link {
            LinkState::Connected => {
                inner.refusals.remove(database);
            }
            LinkState::Refused if !db.refusal_counted => {
                db.refusal_counted = true;
                let refusal = inner.refusals.entry(database.to_owned()).or_default();
                refusal.streak = refusal.streak.saturating_add(1);
                let wait = refusal_backoff(refusal.streak);
                refusal.until = Some(Instant::now() + wait);
                tracing::info!(
                    streak = refusal.streak,
                    retry_in_ms = wait.as_millis() as u64,
                    "an agents database refused this device; asking the server again later"
                );
                // A refused mount is often a removed device: ask at once whether
                // it still is one; the database itself waits for its backoff.
                if !inner.authorization.removed {
                    self.schedule_discovery(&mut inner, Duration::ZERO);
                }
            }
            _ => {}
        }
    }

    /// `GET /databases` after `delay`, unless one is already pending. One
    /// still waiting to start later than `delay` — the periodic rediscovery —
    /// is replaced, so a refused link still asks at once.
    fn schedule_discovery(&self, inner: &mut Inner, delay: Duration) {
        if inner.discovering {
            match inner.discovery_wait.take() {
                Some((due, waiting)) if Instant::now() + delay < due => {
                    waiting.abort();
                    inner.discovering = false;
                }
                kept => {
                    inner.discovery_wait = kept;
                    return;
                }
            }
        }
        let (Some(server), Some(pairing)) = (inner.server.clone(), inner.pairing.clone()) else {
            return;
        };
        inner.discovering = true;
        inner.tasks.retain(|task| !task.is_finished());
        let generation = inner.generation;
        let me = self.me.clone();
        let routes = Arc::clone(&self.routes);
        let contacts = Arc::clone(&self.contacts);
        let task = tokio::spawn(async move {
            tokio::time::sleep(delay).await;
            // Asking now: no longer replaced by an earlier one.
            if let Some(hq) = me.upgrade() {
                let mut inner = lock(&hq.inner);
                if inner.generation == generation {
                    inner.discovery_wait = None;
                }
            }
            let mut failures: u32 = 0;
            loop {
                let started_seq = if let Some(hq) = me.upgrade() {
                    let mut inner = lock(&hq.inner);
                    if inner.generation != generation {
                        return;
                    }
                    inner.discovery_seq = inner.discovery_seq.saturating_add(1);
                    inner.discovery_seq
                } else {
                    return;
                };
                let answer = {
                    let _contact = contacts.hold(&server);
                    routes.discover(&server, &pairing.token).await
                };
                match answer {
                    Err(RouteError::Unreachable(why)) | Err(RouteError::Unexpected(why)) => {
                        failures = failures.saturating_add(1);
                        let exponent = failures.saturating_sub(1).min(6);
                        let wait = Duration::from_secs((1u64 << exponent).min(60));
                        tracing::info!(%why, retry_in_ms = wait.as_millis() as u64, "agents server discovery failed");
                        // No answer — unreachable, or one keeper cannot read,
                        // such as 503 `hq.map_closed`: the view shows the last
                        // known, and nothing is left on it (114.5-AC10).
                        if let Some(hq) = me.upgrade() {
                            hq.no_answer(generation);
                        }
                        tokio::time::sleep(wait).await;
                    }
                    other => {
                        let Some(hq) = me.upgrade() else { return };
                        if let Err(error) =
                            hq.apply_discovery_at(generation, started_seq, other).await
                        {
                            tracing::warn!(%error, "agents server discovery could not be applied");
                            hq.ask_once_more(generation);
                        }
                        return;
                    }
                }
            }
        });
        inner.discovery_wait = Some((Instant::now() + delay, task.abort_handle()));
        inner.tasks.push(task);
    }

    /// The last answer was not applied to its end: the store is locked, or a
    /// file of keeper's own could not be read or written. It is asked for once
    /// more, unless that is on its way already.
    fn ask_once_more(&self, generation: u64) {
        let mut inner = lock(&self.inner);
        if inner.generation != generation || inner.discovering {
            return;
        }
        let wait = self.rediscovery();
        self.schedule_discovery(&mut inner, wait);
    }

    /// A discovery attempt of configuration `generation` got no answer.
    fn no_answer(&self, generation: u64) {
        {
            let mut inner = lock(&self.inner);
            if inner.generation != generation || inner.offline {
                return;
            }
            inner.offline = true;
        }
        self.publish();
    }

    /// Link what the answer opens (and whose refusal backoff is over), stop
    /// linking what it does not, remember what it said. A replica being
    /// replaced stays readable until its successor is in place. A held
    /// domain a successful answer no longer lists was left (114.5,
    /// DF/AD-13): its replica stops; its copy is deleted when nothing in it
    /// is unsent, else kept unopened with its writes until an answer lists
    /// it again. A removed device keeps every copy readable. While a
    /// replica is linked the server is asked again every [`REDISCOVERY`].
    #[cfg(test)]
    async fn apply_discovery(
        &self,
        generation: u64,
        answer: Result<routes::Discovery, RouteError>,
    ) -> Result<(), HqError> {
        self.apply_discovery_at(generation, u64::MAX, answer).await
    }

    async fn apply_discovery_at(
        &self,
        generation: u64,
        started_seq: u64,
        answer: Result<routes::Discovery, RouteError>,
    ) -> Result<(), HqError> {
        let _lifecycle = self.lifecycle.lock().await;
        let data_dir = self.data_dir()?;
        let mut sign_in_again = false;
        let decided = {
            // Serialize the discovery departure decision with `self.publishing`
            // (preserving the existing `publishing -> inner` lock order) so an
            // already-admitted sender finishes before departure is marked and
            // cannot cross the departure fence (INV-2).
            let _publishing = lock(&self.publishing);
            let mut inner = lock(&self.inner);
            if inner.generation != generation {
                return Ok(());
            }
            inner.discovering = false;
            inner.discovery_wait = None;
            let (Some(server), Some(pairing)) = (inner.server.clone(), inner.pairing.clone())
            else {
                return Ok(());
            };
            let mut must_drain: Vec<(String, Option<keeper_accounts::LeftDomainVm>)> = Vec::new();
            let mut departing_names: std::collections::BTreeSet<String> =
                std::collections::BTreeSet::new();
            let mut doubted_names: std::collections::BTreeSet<String> =
                std::collections::BTreeSet::new();
            let mut self_left_consumed: std::collections::BTreeSet<databases::StaleWaiting> =
                std::collections::BTreeSet::new();
            let mut doubt_changed = false;
            let mut found_set: std::collections::BTreeSet<String> =
                std::collections::BTreeSet::new();
            let mut left_unopened: std::collections::BTreeSet<String> =
                std::collections::BTreeSet::new();
            let mut recovered_pending_stale = false;
            let mut clear_blind_window = false;
            let mut recorded_new_blind_window = false;
            let mut recovered_held: Option<Vec<String>> = None;
            let mut uninspectable_omitted: std::collections::BTreeSet<String> =
                std::collections::BTreeSet::new();
            let mut extra_held_omitted: std::collections::BTreeSet<String> =
                std::collections::BTreeSet::new();
            let mut unreadable_held_omitted: std::collections::BTreeSet<String> =
                std::collections::BTreeSet::new();
            let mut unreadable_blind_window = false;
            // If `waiting-stale.json` or `domains.json` was previously
            // unreadable, re-check BOTH metadata files AND a fallible inventory
            // of disk-held copies (`held_strict`) on a successful discovery
            // answer so recovery cannot transition to `Loaded` across an
            // incomplete directory scan. Likewise, if a persisted `BlindWindow`
            // exists for this actor in `Loaded(ws)` (e.g., after restart),
            // expand it with `held_strict` before opening any domain — or fail
            // closed back into `Unreadable` if `held_strict` still fails.
            if let Ok(ref found) = answer {
                let answer_found_set: std::collections::BTreeSet<String> =
                    found.databases.iter().cloned().collect();
                match inner.waiting_stale.clone() {
                    WaitingStaleState::Unreadable {
                        pending,
                        domains_unreadable,
                        blind_always_listed,
                    } => {
                        if let (Ok(mut ws), Ok(disk_kept), Ok(disk_held)) = (
                            databases::WaitingStale::load(&data_dir, &server),
                            databases::load_kept_domains_strict(&data_dir, &server),
                            databases::held_strict(&data_dir, &server, &pairing.actor_id),
                        ) {
                            for entry in &pending {
                                if ws.mark(&entry.database, &entry.actor_id) {
                                    recovered_pending_stale = true;
                                }
                            }
                            if let Some(always) = &blind_always_listed {
                                if ws.record_blind_window(&pairing.actor_id, always) {
                                    recovered_pending_stale = true;
                                }
                            }
                            if let Some(always) = ws.blind_window(&pairing.actor_id).cloned() {
                                for name in &disk_held {
                                    if !always.contains(name) && ws.mark(name, &pairing.actor_id) {
                                        recovered_pending_stale = true;
                                    }
                                }
                                clear_blind_window = true;
                            }
                            for entry in disk_kept.private_stale {
                                inner.private_stale.insert(entry);
                            }
                            for entry in disk_kept.withdrawal_doubt {
                                if entry.said.times > 0 {
                                    inner
                                        .withdrawal_doubt
                                        .entry(databases::StaleWaiting {
                                            database: entry.database,
                                            actor_id: entry.actor_id,
                                        })
                                        .or_insert(entry.said);
                                }
                            }
                            for entry in disk_kept.self_left {
                                inner.self_left.entry(entry).or_insert(0);
                            }
                            let disk_domains = disk_kept.view;
                            if domains_unreadable {
                                let mem_left = std::mem::take(&mut inner.domains.left);
                                inner.domains = disk_domains;
                                for left in mem_left {
                                    if left.kept
                                        && !inner.domains.left.iter().any(|l| l.name == left.name)
                                    {
                                        inner.domains.left.insert(0, left);
                                    }
                                }
                            } else {
                                for left in disk_domains.left {
                                    if left.kept
                                        && !inner.domains.left.iter().any(|l| l.name == left.name)
                                    {
                                        inner.domains.left.insert(0, left);
                                    }
                                }
                            }
                            inner.waiting_stale = WaitingStaleState::Loaded(ws);
                            recovered_held = Some(disk_held);
                        }
                    }
                    WaitingStaleState::Loaded(mut ws) => {
                        if let Some(always) = ws.blind_window(&pairing.actor_id).cloned() {
                            match databases::held_strict(&data_dir, &server, &pairing.actor_id) {
                                Ok(disk_held) => {
                                    for name in &disk_held {
                                        if !always.contains(name)
                                            && ws.mark(name, &pairing.actor_id)
                                        {
                                            recovered_pending_stale = true;
                                        }
                                    }
                                    clear_blind_window = true;
                                    inner.waiting_stale = WaitingStaleState::Loaded(ws);
                                    recovered_held = Some(disk_held);
                                }
                                Err(_) => {
                                    let mut narrowed = always;
                                    narrowed.retain(|name| answer_found_set.contains(name));
                                    inner.waiting_stale = WaitingStaleState::Unreadable {
                                        pending: std::collections::BTreeSet::new(),
                                        domains_unreadable: false,
                                        blind_always_listed: Some(narrowed),
                                    };
                                }
                            }
                        } else {
                            // Even on the ordinary `Loaded` path (with no prior
                            // blind window), inspect disk-held & uninspectable
                            // database directories so an inaccessible `<db>`
                            // omitted under narrower authorization (not in
                            // `inner.dbs` or `authorization.open`) or a newly
                            // inaccessible/symlinked `server_dir` still records
                            // a durable stale marker / blind window (INV-2).
                            match databases::held_or_unreadable(
                                &data_dir,
                                &server,
                                &pairing.actor_id,
                            ) {
                                Ok(inv) => {
                                    for name in inv.uninspectable {
                                        if !answer_found_set.contains(&name) {
                                            uninspectable_omitted.insert(name);
                                        }
                                    }
                                    for name in inv.held {
                                        if !answer_found_set.contains(&name)
                                            && !inner.dbs.iter().any(|db| db.name == name)
                                            && !inner.domains.is_kept(&name)
                                        {
                                            extra_held_omitted.insert(name);
                                        }
                                    }
                                }
                                Err(_) => {
                                    if ws.record_blind_window(&pairing.actor_id, &answer_found_set)
                                    {
                                        recorded_new_blind_window = true;
                                    }
                                    inner.waiting_stale = WaitingStaleState::Loaded(ws);
                                }
                            }
                        }
                    }
                }
            }
            let stale_state = inner.waiting_stale.clone();
            match answer {
                Ok(found) => {
                    found_set = found.databases.iter().cloned().collect();
                    let now_ms = self.wall_ms();
                    let (min_times, min_over_ms) = self.doubt_thresholds();
                    if matches!(stale_state, WaitingStaleState::Unreadable { .. }) {
                        match databases::held_or_unreadable(&data_dir, &server, &pairing.actor_id) {
                            Ok(inv) => {
                                for name in inv.held {
                                    if !found_set.contains(&name) {
                                        unreadable_held_omitted.insert(name);
                                    }
                                }
                                for name in inv.uninspectable {
                                    if !found_set.contains(&name) {
                                        uninspectable_omitted.insert(name);
                                    }
                                }
                            }
                            Err(error) => {
                                tracing::warn!(
                                    %error,
                                    "server directory could not be read during unreadable-state discovery; recording blind omission window"
                                );
                                unreadable_blind_window = true;
                            }
                        }
                    }
                    // INV-2: any domain in `found.databases` marked in
                    // `waiting-stale.json` for THIS actor OR kept in
                    // `domains.left` (fallback marker if `waiting-stale.json`
                    // failed to persist on initial departure) must have its
                    // stale `settings_waiting` files drained AND both markers
                    // cleared on disk BEFORE it is authorized or reopened.
                    if let WaitingStaleState::Loaded(ref ws) = stale_state {
                        must_drain = found
                            .databases
                            .iter()
                            .filter_map(|name| {
                                let departed = inner
                                    .domains
                                    .left
                                    .iter()
                                    .find(|left| left.name == *name)
                                    .cloned();
                                let kept_left = departed.as_ref().is_some_and(|left| left.kept);
                                let in_private_stale = inner.private_stale.iter().any(|entry| {
                                    entry.database == *name && entry.actor_id == pairing.actor_id
                                });
                                if !ws.is_stale(name, &pairing.actor_id)
                                    && !kept_left
                                    && !in_private_stale
                                {
                                    return None;
                                }
                                Some((name.clone(), departed))
                            })
                            .collect();
                    }
                    // Previously held domains omitted from this `GET /databases`
                    // answer: evaluated against the shared withdrawal-doubt rule
                    // (`K1-REQ-27`) before entering departure. Uninspectable /
                    // symlinked directories (`uninspectable_omitted`) only record
                    // non-destructive INV-2 safety markers and never depart.
                    let candidate_omitted: std::collections::BTreeSet<String> = inner
                        .dbs
                        .iter()
                        .map(|db| db.name.as_str())
                        .chain(inner.authorization.open.iter().map(String::as_str))
                        .chain(
                            recovered_held
                                .iter()
                                .flat_map(|held| held.iter().map(String::as_str)),
                        )
                        .chain(extra_held_omitted.iter().map(String::as_str))
                        .chain(unreadable_held_omitted.iter().map(String::as_str))
                        .chain(inner.unopened.keys().map(String::as_str))
                        .filter(|name| !found_set.contains(*name))
                        .map(str::to_owned)
                        .collect();
                    // Any domain present in this answer resets its doubt count,
                    // and clears an older self-leave marker once a discovery
                    // started after it lists the domain again.
                    for name in &found_set {
                        let key = databases::StaleWaiting {
                            database: name.clone(),
                            actor_id: pairing.actor_id.clone(),
                        };
                        if inner.withdrawal_doubt.remove(&key).is_some() {
                            doubt_changed = true;
                        }
                        if inner
                            .self_left
                            .get(&key)
                            .is_some_and(|recorded_seq| started_seq >= *recorded_seq)
                        {
                            inner.self_left.remove(&key);
                            doubt_changed = true;
                        }
                    }
                    let before_doubt = inner.withdrawal_doubt.len();
                    inner.withdrawal_doubt.retain(|key, _| {
                        key.actor_id != pairing.actor_id
                            || candidate_omitted.contains(&key.database)
                    });
                    if inner.withdrawal_doubt.len() != before_doubt {
                        doubt_changed = true;
                    }
                    let prev_self_left_len = inner.self_left.len();
                    inner.self_left.retain(|key, recorded_seq| {
                        key.actor_id != pairing.actor_id
                            || started_seq < *recorded_seq
                            || candidate_omitted.contains(&key.database)
                    });
                    if inner.self_left.len() != prev_self_left_len {
                        doubt_changed = true;
                    }
                    let disk_stale_entries =
                        if matches!(stale_state, WaitingStaleState::Unreadable { .. }) {
                            databases::WaitingStale::load(&data_dir, &server)
                                .ok()
                                .map(|ws| ws.entries)
                                .unwrap_or_default()
                        } else {
                            Vec::new()
                        };
                    for name in candidate_omitted {
                        let key = databases::StaleWaiting {
                            database: name.clone(),
                            actor_id: pairing.actor_id.clone(),
                        };
                        let already_departing = inner.private_stale.contains(&key)
                            || inner.domains.is_kept(&name)
                            || disk_stale_entries.contains(&key)
                            || match &stale_state {
                                WaitingStaleState::Loaded(ws) => ws.entries.contains(&key),
                                WaitingStaleState::Unreadable { pending, .. } => {
                                    pending.contains(&key)
                                }
                            };
                        if already_departing {
                            if inner.withdrawal_doubt.remove(&key).is_some() {
                                doubt_changed = true;
                            }
                            if inner.self_left.contains_key(&key) {
                                self_left_consumed.insert(key);
                            }
                            departing_names.insert(name);
                            continue;
                        }
                        if inner.self_left.contains_key(&key) {
                            if inner.withdrawal_doubt.remove(&key).is_some() {
                                doubt_changed = true;
                            }
                            self_left_consumed.insert(key);
                            departing_names.insert(name);
                            continue;
                        }
                        let prev = inner.withdrawal_doubt.get(&key).copied().unwrap_or_default();
                        let next = prev.again(now_ms);
                        if next.is_believed_with(min_times, min_over_ms) {
                            if inner.withdrawal_doubt.remove(&key).is_some() {
                                doubt_changed = true;
                            }
                            tracing::info!(
                                database = %name,
                                times = next.times,
                                over_ms = next.over_ms,
                                "GET /databases omission believed; departing domain"
                            );
                            departing_names.insert(name);
                        } else {
                            inner.withdrawal_doubt.insert(key, next);
                            doubt_changed = true;
                            tracing::info!(
                                database = %name,
                                times = next.times,
                                over_ms = next.over_ms,
                                "doubting GET /databases omission of held domain"
                            );
                            doubted_names.insert(name);
                        }
                    }
                    // Conservative non-destructive safety markers for uninspectable
                    // or symlinked `<db>` directories (INV-2).
                    for name in &uninspectable_omitted {
                        departing_names.insert(name.clone());
                    }
                    // Nobody can tell what waits in a copy that does not open,
                    // so nothing of it is deleted, nor beside it, now or later.
                    for name in &departing_names {
                        if inner.unopened.contains_key(name) {
                            inner.domains.leave_unopened(name, sessions::now_ms());
                        }
                    }
                    let left = inner.domains.left.iter();
                    left_unopened = left
                        .filter(|left| left.unopened && !found_set.contains(&left.name))
                        .map(|left| left.name.clone())
                        .collect();
                    // Fence every departing domain in memory BEFORE releasing
                    // the discovery decision lock so a concurrent reconnect /
                    // `send_waiting_settings` during async persistence cannot
                    // pass `waiting_write_allowed` and publish a stale card
                    // (INV-2).
                    if !departing_names.is_empty() {
                        match &mut inner.waiting_stale {
                            WaitingStaleState::Loaded(ws) => {
                                for name in &departing_names {
                                    ws.mark(name, &pairing.actor_id);
                                }
                            }
                            WaitingStaleState::Unreadable { pending, .. } => {
                                for name in &departing_names {
                                    pending.insert(databases::StaleWaiting {
                                        database: name.clone(),
                                        actor_id: pairing.actor_id.clone(),
                                    });
                                }
                            }
                        }
                    }
                    let preserved_doubted_domains: Vec<keeper_accounts::DomainVm> = inner
                        .domains
                        .domains
                        .iter()
                        .filter(|d| doubted_names.contains(&d.name))
                        .cloned()
                        .collect();
                    let preserved_left_unreadable =
                        matches!(stale_state, WaitingStaleState::Unreadable { .. })
                            .then(|| inner.domains.left.clone());
                    inner.domains.discovered(&found.entries, sessions::now_ms());
                    for doubted in &preserved_doubted_domains {
                        if !inner.domains.domains.iter().any(|d| d.name == doubted.name) {
                            inner.domains.domains.push(doubted.clone());
                        }
                    }
                    // Never drop `domains.left` fallback markers while
                    // `waiting-stale.json` is unreadable: a restart while
                    // unreadable discards in-memory pending state, so `domains.left`
                    // must survive until readability returns and draining succeeds.
                    if let Some(preserved_left) = preserved_left_unreadable {
                        inner.domains.left = preserved_left;
                    }
                    // Keep each rejoining domain's departure marker in
                    // `domains.left` until its stale `settings_waiting` files
                    // are drained and cleared on disk.
                    for (_, departed) in &must_drain {
                        if let Some(departed) = departed {
                            if !inner.domains.left.iter().any(|l| l.name == departed.name) {
                                inner.domains.left.insert(0, departed.clone());
                            }
                        }
                    }
                    for name in &found.databases {
                        let origin = found
                            .entries
                            .iter()
                            .find(|entry| entry.name == *name)
                            .and_then(|entry| entry.store.as_deref())
                            .and_then(StoreOrigin::parse);
                        store_slot(&mut inner.stores, name).set(origin);
                    }
                    inner.answered = true;
                    inner.offline = false;
                    inner.refused = 0;
                    let mut next_auth = Authorization::listed(found.databases, &found.entries);
                    for name in &doubted_names {
                        if inner.authorization.open.contains(name)
                            && !next_auth.open.contains(name)
                        {
                            next_auth.open.push(name.clone());
                            if let Some(keys) = inner.authorization.delegated.get(name) {
                                next_auth.delegated.insert(name.clone(), keys.clone());
                            }
                        }
                    }
                    for domain in &preserved_doubted_domains {
                        if domain.files_writes == Some(keeper_accounts_api::FilesWrites::Open) {
                            if let Some(repo) = domain.replaced_repository.as_deref() {
                                let norm =
                                    keeper_core::org_account::settings_sync::normalize_remote(repo);
                                if !next_auth.replaced.contains(&norm) {
                                    next_auth.replaced.push(norm);
                                }
                            }
                        }
                    }
                    next_auth.replaced.sort();
                    next_auth.replaced.dedup();
                    Some(next_auth)
                }
                // One such answer is not the last word: a proxy, a server that is
                // still starting or another one at this address says the same of a
                // device it never removed. Nothing here tells them apart, so the
                // device stops at once and is asked about again, ever less often.
                // Only a good answer takes the mark back.
                Err(RouteError::Unauthorized) => {
                    inner.refused = inner.refused.saturating_add(1);
                    let wait = refusal_backoff(inner.refused);
                    let retry_in_ms = wait.as_millis() as u64;
                    // One still linked: the last such answer was not applied to
                    // its end.
                    let is_done = !inner.dbs.iter().any(|db| db.linked);
                    if inner.authorization.removed && is_done {
                        tracing::info!(retry_in_ms, "the agents server still does not know this device; asking again later");
                        self.schedule_discovery(&mut inner, wait);
                        // What answered the last sign-in may have been another
                        // server, and this one the device's own.
                        sign_in_again = inner.sign_in.forget_another();
                        None
                    } else {
                        tracing::warn!(retry_in_ms, "the agents server does not know this device; every replica stops syncing until it does");
                        Some(Authorization {
                            removed: true,
                            open: inner.authorization.open.clone(),
                            replaced: Vec::new(),
                            delegated: BTreeMap::new(),
                        })
                    }
                }
                Err(error) => {
                    // No answer about this device: nothing is left on it
                    // (114.5-AC10), and it asks again later.
                    tracing::warn!(%error, "agents server discovery refused");
                    inner.offline = true;
                    inner.refused = inner.refused.saturating_add(1);
                    let wait = self.rediscovery().max(refusal_backoff(inner.refused));
                    self.schedule_discovery(&mut inner, wait);
                    None
                }
            }
            .map(|authorization| {
                (
                    server,
                    pairing,
                    authorization,
                    inner.authorization.open.clone(),
                    must_drain,
                    departing_names,
                    doubted_names,
                    self_left_consumed,
                    doubt_changed,
                    found_set,
                    stale_state,
                    recovered_pending_stale,
                    clear_blind_window,
                    recorded_new_blind_window,
                    uninspectable_omitted,
                    unreadable_blind_window,
                    left_unopened,
                )
            })
        };
        let Some((
            server,
            pairing,
            mut authorization,
            prev_open,
            must_drain,
            departing_names,
            doubted_names,
            self_left_consumed,
            doubt_changed,
            found_set,
            stale_state,
            recovered_pending_stale,
            clear_blind_window,
            recorded_new_blind_window,
            uninspectable_omitted,
            unreadable_blind_window,
            left_unopened,
        )) = decided
        else {
            self.publish();
            if sign_in_again {
                self.consider_sign_in();
            }
            return Ok(());
        };
        #[cfg(test)]
        if let Some(hook) = lock(&self.before_stale_persist).take() {
            hook();
        }
        // INV-2: drain stale `settings_waiting` files and persist
        // `waiting-stale.json` (plus `domains.json` when clearing `left` or
        // falling back on a failed `waiting-stale.json` write) BEFORE
        // persisting `authorization.json` or retiring/opening any domain.
        let mut rejoin_deferred = false;
        let mut cleared_rejoins: Vec<(String, Option<keeper_accounts::LeftDomainVm>)> = Vec::new();
        let mut deferred_rejoins: Vec<(String, Option<keeper_accounts::LeftDomainVm>)> = Vec::new();
        let mut active_stale: Option<databases::WaitingStale> = None;
        if !authorization.removed {
            match stale_state {
                WaitingStaleState::Unreadable {
                    mut pending,
                    domains_unreadable,
                    mut blind_always_listed,
                } => {
                    // Fail closed on opening any domain while metadata or a
                    // database directory is unreadable. Only confirmed
                    // departing domains (`departing_names`, after withdrawal
                    // doubt) enter `omitted_held`; uninspectable/symlinked
                    // directories retain stale markers WITHOUT running
                    // destructive cleanup through symlinks.
                    if unreadable_blind_window {
                        match &mut blind_always_listed {
                            Some(always) => always.retain(|name| found_set.contains(name)),
                            None => blind_always_listed = Some(found_set.clone()),
                        }
                    }
                    let omitted_uninspectable = uninspectable_omitted.clone();
                    let omitted_held: std::collections::BTreeSet<String> = departing_names
                        .iter()
                        .filter(|name| !omitted_uninspectable.contains(*name))
                        .cloned()
                        .collect();
                    let left_at = sessions::now_ms();
                    let mut any_left = false;
                    // Uninspectable or symlinked `<db>` directories: retain
                    // conservative internal cleanup markers in `pending` /
                    // `waiting-stale.json` ONLY; withhold user-visible
                    // `domains.left` entries until actor ownership is
                    // established so another actor's domain names never leak
                    // into "You left"!
                    for name in &omitted_uninspectable {
                        pending.insert(databases::StaleWaiting {
                            database: name.clone(),
                            actor_id: pairing.actor_id.clone(),
                        });
                    }
                    // Which of them were left with a copy that did not open, by
                    // the file that still reads; where neither does, any may be.
                    let markers = databases::WaitingStale::load(&data_dir, &server);
                    let nothing_reads = domains_unreadable && markers.is_err();
                    let was_unopened = |name: &String| {
                        left_unopened.contains(name)
                            || markers
                                .as_ref()
                                .is_ok_and(|ws| ws.is_unopened(name, &pairing.actor_id))
                    };
                    for name in &omitted_held {
                        let unopened = was_unopened(name);
                        let (drop_ok, confirmed_actor_replica, replica_present_or_unreadable) =
                            if unopened || nothing_reads {
                                (true, true, true)
                            } else if databases::is_real_database_dir(&data_dir, &server, name)
                                && databases::is_safe_replica_path(
                                    &data_dir,
                                    &server,
                                    name,
                                    &pairing.actor_id,
                                )
                            {
                                let state_dir = databases::files_state(
                                    &data_dir,
                                    &server,
                                    name,
                                    &pairing.actor_id,
                                );
                                let index = databases::search_index(
                                    &data_dir,
                                    &server,
                                    name,
                                    &pairing.actor_id,
                                );
                                let (server_name, domain) =
                                    (server.as_str().to_owned(), name.clone());
                                let _ = tokio::task::spawn_blocking(move || {
                                    let index_gone = databases::remove_search_index(&index);
                                    let _ = keeper_files::local::leave(
                                        &keeper_files::Layout::under(&state_dir),
                                        &server_name,
                                        &domain,
                                    );
                                    let _ = index_gone;
                                })
                                .await;
                                let drop_ok = self.drop_waiting_settings(
                                    &data_dir,
                                    &databases::settings_waiting(
                                        &data_dir,
                                        &server,
                                        name,
                                        &pairing.actor_id,
                                    ),
                                );
                                match std::fs::symlink_metadata(databases::replica(
                                    &data_dir,
                                    &server,
                                    name,
                                    &pairing.actor_id,
                                )) {
                                    Ok(meta) => (drop_ok, meta.is_file(), true),
                                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                                        (drop_ok, false, false)
                                    }
                                    Err(_) => (drop_ok, false, true),
                                }
                            } else {
                                // Refuse destructive cleanup through a symlinked
                                // or missing/unreadable database directory.
                                (false, false, true)
                            };
                        if confirmed_actor_replica {
                            let mut inner = lock(&self.inner);
                            if inner.generation != generation {
                                return Ok(());
                            }
                            if !inner.domains.is_kept(name) {
                                if unopened {
                                    inner.domains.leave_unopened(name, left_at);
                                } else {
                                    inner.domains.leave(
                                        name,
                                        Unsent {
                                            outbox: 0,
                                            graph_intents: 0,
                                            unreadable: true,
                                        },
                                        left_at,
                                    );
                                }
                                any_left = true;
                            }
                        }
                        if !drop_ok || replica_present_or_unreadable {
                            pending.insert(databases::StaleWaiting {
                                database: name.clone(),
                                actor_id: pairing.actor_id.clone(),
                            });
                        }
                    }
                    {
                        let mut inner = lock(&self.inner);
                        if inner.generation != generation {
                            return Ok(());
                        }
                        inner.waiting_stale = WaitingStaleState::Unreadable {
                            pending: pending.clone(),
                            domains_unreadable,
                            blind_always_listed: blind_always_listed.clone(),
                        };
                    }
                    let mut primary_saved = false;
                    if !pending.is_empty() || blind_always_listed.is_some() {
                        // Persist BOTH `pending` markers AND any unresolved
                        // blind discovery window into `hq/servers/<server>.waiting-stale.json`
                        // (which sits beside `server_dir`, so it remains writable
                        // even when `server_dir` itself is `chmod 000`) so a
                        // restart + repair cannot lose departures (INV-2).
                        if let Ok(mut ws) = databases::WaitingStale::load(&data_dir, &server) {
                            let mut changed = false;
                            for entry in &pending {
                                if ws.mark(&entry.database, &entry.actor_id) {
                                    changed = true;
                                }
                            }
                            // In the same save as its marker, by which a later
                            // answer would delete what is beside such a copy.
                            for name in &left_unopened {
                                changed |= !ws.is_unopened(name, &pairing.actor_id);
                                ws.mark_unopened(name, &pairing.actor_id);
                            }
                            if let Some(always) = &blind_always_listed {
                                if ws.record_blind_window(&pairing.actor_id, always) {
                                    changed = true;
                                }
                            }
                            primary_saved = if changed {
                                keep_waiting_stale(&ws, &data_dir, &server).await
                            } else {
                                true
                            };
                        }
                    }
                    if !pending.is_empty() && !primary_saved && !domains_unreadable {
                        // Primary `waiting-stale.json` is corrupt or unwritable
                        // while `domains.json` IS trustworthy: durably persist
                        // every pending marker into `domains.json`'s private
                        // `privateStale` field (never exposed in "You left") so
                        // restarting + repairing `waiting-stale.json` to empty
                        // cannot drop unconfirmed departures (INV-2).
                        let mut private_added = false;
                        {
                            let mut inner = lock(&self.inner);
                            if inner.generation != generation {
                                return Ok(());
                            }
                            for entry in &pending {
                                if inner.private_stale.insert(entry.clone()) {
                                    private_added = true;
                                }
                            }
                        }
                        if private_added {
                            any_left = true;
                        }
                    }
                    if any_left {
                        let _ = self.persist_domains(&data_dir, &server, Some(generation));
                    }
                    if !authorization.open.is_empty() {
                        rejoin_deferred = true;
                        for name in authorization.open.drain(..) {
                            deferred_rejoins.push((name, None));
                        }
                    }
                }
                WaitingStaleState::Loaded(base_stale) => {
                    for (name, departed) in &must_drain {
                        let waiting = databases::settings_waiting(
                            &data_dir,
                            &server,
                            name,
                            &pairing.actor_id,
                        );
                        let cleared = {
                            let _one = lock(&self.publishing);
                            keeper_settings::publish::drop_waiting_under(&data_dir, &waiting)
                        };
                        match cleared {
                            Ok(()) => {
                                cleared_rejoins.push((name.clone(), departed.clone()));
                            }
                            Err(error) => {
                                tracing::warn!(
                                    %error,
                                    database = %name,
                                    "a rejoined domain's stale waiting settings could not be deleted; deferring rejoin"
                                );
                                deferred_rejoins.push((name.clone(), departed.clone()));
                            }
                        }
                    }
                    let mut candidate_stale = base_stale.clone();
                    for (name, _) in &cleared_rejoins {
                        candidate_stale.clear(name, &pairing.actor_id);
                    }
                    if clear_blind_window {
                        candidate_stale.clear_blind_window(&pairing.actor_id);
                    }
                    if !deferred_rejoins.is_empty() {
                        rejoin_deferred = true;
                        for (name, _) in &deferred_rejoins {
                            authorization.open.retain(|open| open != name);
                            candidate_stale.mark(name, &pairing.actor_id);
                        }
                    }
                    for name in &departing_names {
                        candidate_stale.mark(name, &pairing.actor_id);
                    }
                    // In the same save as its marker, by which a later answer
                    // would delete what is beside such a copy.
                    for name in &left_unopened {
                        candidate_stale.mark_unopened(name, &pairing.actor_id);
                    }
                    let stale_saved = if candidate_stale != base_stale
                        || recovered_pending_stale
                        || clear_blind_window
                        || recorded_new_blind_window
                    {
                        keep_waiting_stale(&candidate_stale, &data_dir, &server).await
                    } else {
                        true
                    };
                    // If persisting `waiting-stale.json` failed, restore any
                    // cleared blind window and defer every cleared rejoin so
                    // neither disk nor memory loses stale markers.
                    if !stale_saved {
                        if clear_blind_window {
                            if let Some(always) = base_stale.blind_window(&pairing.actor_id) {
                                candidate_stale.record_blind_window(&pairing.actor_id, always);
                            }
                        }
                        if !cleared_rejoins.is_empty() {
                            rejoin_deferred = true;
                            for (name, departed) in cleared_rejoins.drain(..) {
                                authorization.open.retain(|open| open != &name);
                                if base_stale.is_unopened(&name, &pairing.actor_id) {
                                    candidate_stale.mark_unopened(&name, &pairing.actor_id);
                                }
                                candidate_stale.mark(&name, &pairing.actor_id);
                                deferred_rejoins.push((name, departed));
                            }
                        }
                    }
                    // If any cleared rejoin had a `domains.left` OR private
                    // `domains.json` fallback marker, persist the cleared
                    // `domains.json` BEFORE opening it so an obsolete marker
                    // on disk can never wipe a subsequent legitimate offline
                    // Save after restart!
                    let clears_left = cleared_rejoins.iter().any(|(name, departed)| {
                        departed.as_ref().is_some_and(|left| left.kept)
                            || lock(&self.inner).private_stale.iter().any(|entry| {
                                entry.database == *name && entry.actor_id == pairing.actor_id
                            })
                    });
                    if clears_left {
                        match self.clear_left_and_persist(
                            &data_dir,
                            &server,
                            generation,
                            &pairing.actor_id,
                            &cleared_rejoins,
                        ) {
                            Ok(true) => {}
                            Ok(false) => return Ok(()),
                            Err(error) => {
                                tracing::warn!(
                                    %error,
                                    "domains.json could not persist cleared rejoin markers; deferring rejoin"
                                );
                                rejoin_deferred = true;
                                for (name, departed) in cleared_rejoins.drain(..) {
                                    authorization.open.retain(|open| open != &name);
                                    deferred_rejoins.push((name, departed));
                                }
                            }
                        }
                    }
                    // Fallback durability if `waiting-stale.json` failed to
                    // persist on initial departure: durably record actor-owned
                    // departing domains in `domains.left` (`kept = true`) AND
                    // unconfirmed uninspectable departures in `domains.json`'s
                    // private `privateStale` field (never shown in "You left")
                    // so a crash/restart before retry still triggers drain on
                    // rejoin (INV-2)!
                    if !stale_saved && !departing_names.is_empty() {
                        let left_at = sessions::now_ms();
                        {
                            let mut inner = lock(&self.inner);
                            if inner.generation != generation {
                                return Ok(());
                            }
                            for name in &departing_names {
                                if uninspectable_omitted.contains(name) {
                                    inner.private_stale.insert(databases::StaleWaiting {
                                        database: name.clone(),
                                        actor_id: pairing.actor_id.clone(),
                                    });
                                } else {
                                    inner.domains.leave(
                                        name,
                                        Unsent {
                                            outbox: 0,
                                            graph_intents: 0,
                                            unreadable: true,
                                        },
                                        left_at,
                                    );
                                }
                            }
                        }
                        let _ = self.persist_domains(&data_dir, &server, Some(generation));
                    }
                    {
                        let mut inner = lock(&self.inner);
                        if inner.generation != generation {
                            return Ok(());
                        }
                        inner.waiting_stale = WaitingStaleState::Loaded(candidate_stale.clone());
                        if !stale_saved
                            && (!departing_names.is_empty()
                                || recovered_pending_stale
                                || recorded_new_blind_window)
                        {
                            let task = self.keep_waiting_stale_later(
                                generation,
                                data_dir.clone(),
                                server.clone(),
                            );
                            inner.tasks.push(task);
                        }
                    }
                    active_stale = Some(candidate_stale);
                    // Reject any listed domain whose server/database directory,
                    // replica file, or files state is symlinked or unreadable
                    // BEFORE persisting `authorization.open`, running
                    // `clear_left`, or opening replicas via `Connection::open`.
                    let unsafe_listed: Vec<String> = authorization
                        .open
                        .iter()
                        .filter(|name| {
                            !databases::is_safe_replica_path(
                                &data_dir,
                                &server,
                                name,
                                &pairing.actor_id,
                            )
                        })
                        .cloned()
                        .collect();
                    for name in unsafe_listed {
                        tracing::warn!(
                            database = %name,
                            "refusing to open or clear a domain through a symlinked or unreadable path; deferring"
                        );
                        rejoin_deferred = true;
                        authorization.open.retain(|open| open != &name);
                        if !deferred_rejoins.iter().any(|(d, _)| d == &name) {
                            deferred_rejoins.push((name, None));
                        }
                    }
                }
            }
        }
        // Recompute `less` AFTER Step B1 may have removed deferred or
        // unreadable-state domains from `authorization.open`.
        let less = authorization.removed
            || prev_open
                .iter()
                .any(|name| !authorization.open.contains(name));
        // On the disk before anything here acts upon it: a process killed in
        // between must not read by the word before, at its next start without
        // the server (`Hq::domain_here`). `keep` always drops an obsolete
        // `authorization.json` when `less` cannot be written; `waiting-stale.json`
        // is independent and unaffected.
        let kept = keep(&authorization, &data_dir, &server, less).await;
        let known_again = {
            let mut inner = lock(&self.inner);
            if inner.generation != generation {
                return Ok(());
            }
            if !cleared_rejoins.is_empty() {
                inner.domains.left.retain(|left| {
                    !cleared_rejoins
                        .iter()
                        .any(|(cleared, _)| cleared == &left.name)
                });
            }
            for (name, departed) in &deferred_rejoins {
                inner.domains.domains.retain(|d| d.name != *name);
                if let Some(departed) = departed {
                    if !inner.domains.left.iter().any(|l| l.name == departed.name) {
                        inner.domains.left.insert(0, departed.clone());
                    }
                }
            }
            let before_owner = Self::paired_owner_of(&inner);
            let removed_changed = inner.authorization.removed != authorization.removed;
            inner.authorization = authorization.clone();
            if Self::paired_owner_of(&inner) != before_owner {
                inner.owner_epoch = inner.owner_epoch.saturating_add(1);
            }
            if removed_changed {
                self.set_pairing_ownership_state(pairing_ownership_of(
                    inner.server.as_ref(),
                    inner.pairing.as_ref(),
                    inner.authorization.removed,
                ));
            }
            if !kept {
                let task = self.keep_later(generation, data_dir.clone(), server.clone(), less);
                inner.tasks.push(task);
            }
            let known_again = removed_changed && !authorization.removed;
            if known_again {
                self.known_again(&mut inner);
            }
            known_again
        };

        let now = Instant::now();
        let answer = if authorization.removed {
            Answer::Removed {
                last_listed: &authorization.open,
            }
        } else {
            Answer::Listed(&authorization.open)
        };
        // What changes, decided under the lock; done outside it.
        let (reopen, retired, leaving, deferred_retire, mut next_retry) = {
            let mut inner = lock(&self.inner);
            let open = inner.dbs.iter().map(|db| db.name.clone());
            let held: Vec<String> = open.chain(inner.unopened.keys().cloned()).collect();
            let mut given_up: Vec<String> = Vec::new();
            let mut reopen: Vec<(String, bool)> = Vec::new();
            let mut retired: Vec<Arc<dyn Replica>> = Vec::new();
            // A left domain's replica. What it holds unsent is read only once
            // its owner has stopped: until then it still accepts writes.
            let mut leaving: Vec<(String, Arc<dyn Replica>)> = Vec::new();
            // Still listed by the server, only deferred while recovery/metadata
            // is unresolved: retire its live replica without destructive
            // departure cleanup so its legitimate offline saves stay intact.
            let mut deferred_retire: Vec<String> = Vec::new();
            let mut next_retry: Option<Duration> = None;
            for (name, fate) in keeper_accounts::plan(&held, answer) {
                if doubted_names.contains(&name) {
                    // Omission is still doubted (`K1-REQ-27`): keep the held
                    // copy (or unopened entry) untouched — never depart,
                    // unlink, or newly link it until discovery either lists it
                    // again or confirms the omission across the doubt threshold.
                    continue;
                }
                let current = inner.dbs.iter().position(|db| db.name == name);
                if fate == Fate::Leave {
                    if let Some(at) = current {
                        if found_set.contains(&name) {
                            retired.push(Arc::clone(&inner.dbs[at].replica));
                            deferred_retire.push(name);
                        } else {
                            leaving.push((name, Arc::clone(&inner.dbs[at].replica)));
                        }
                    } else {
                        // Its copy does not open: it stays on the disk, and is
                        // not tried again.
                        given_up.push(name);
                    }
                    continue;
                }
                // [`Hq::try_unopened`] opens it, and has it linked then.
                if inner.unopened.contains_key(&name) {
                    continue;
                }
                let open = fate == Fate::Open;
                let ready = inner
                    .refusals
                    .get(&name)
                    .and_then(|refusal| refusal.until)
                    .is_none_or(|until| now >= until);
                if !ready && open {
                    let wait = inner
                        .refusals
                        .get(&name)
                        .and_then(|refusal| refusal.until)
                        .map_or(Duration::ZERO, |until| until.saturating_duration_since(now));
                    next_retry = Some(next_retry.map_or(wait, |w: Duration| w.min(wait)));
                }
                let link = open && ready;
                let keep = current.is_some_and(|at| {
                    let db = &inner.dbs[at];
                    // One that was closed for a successor that never opened
                    // brings nothing either.
                    let ended = matches!(
                        db.replica.state().link,
                        LinkState::Refused | LinkState::Closed
                    );
                    db.linked == link && !(link && ended)
                }) || current.is_some_and(|at| {
                    // A refused replica waits for its backoff rather than reopening.
                    let db = &inner.dbs[at];
                    db.linked && !ready && open
                });
                if keep {
                    continue;
                }
                // The old replica stays listed, and readable, until its
                // successor is installed.
                if let Some(at) = current {
                    retired.push(Arc::clone(&inner.dbs[at].replica));
                }
                reopen.push((name, link));
            }
            for name in given_up {
                inner.unopened.remove(&name);
            }
            (reopen, retired, leaving, deferred_retire, next_retry)
        };
        let before_leaving = retired.len();
        let stopped = retire(Retired {
            replicas: retired
                .into_iter()
                .chain(leaving.iter().map(|(_, replica)| Arc::clone(replica)))
                .collect(),
            contact: None,
        })
        .await;
        // Every left replica's owner has stopped: its copy goes, unless it
        // holds writes only this device has (its outbox or its graph queue).
        // The outbox is the count the stopped owner published last: a write
        // it accepted before the stop is in it, and none is accepted after.
        // An owner that ended without its stop (a fault) may have accepted a
        // write it never published: nothing it holds is counted, and its
        // copy is kept.
        let mut left: Vec<(String, Unsent, u32)> = Vec::with_capacity(leaving.len());
        for (at, (name, replica)) in leaving.iter().enumerate() {
            let path_safe = databases::is_real_database_dir(&data_dir, &server, name)
                && databases::is_safe_replica_path(&data_dir, &server, name, &pairing.actor_id);
            let unsent = if !stopped.get(before_leaving + at).copied().unwrap_or(false) {
                tracing::warn!(
                    database = name.as_str(),
                    "a left domain's replica ended without its stop; its copy is kept"
                );
                Unsent {
                    outbox: 0,
                    graph_intents: 0,
                    unreadable: true,
                }
            } else if !path_safe {
                tracing::warn!(
                    database = name.as_str(),
                    "a left domain's directory or sidecar path is symlinked or unreadable; its copy is kept"
                );
                Unsent {
                    outbox: 0,
                    graph_intents: 0,
                    unreadable: true,
                }
            } else {
                let outbox = u32::try_from(replica.state().outbox).unwrap_or(u32::MAX);
                let queue = databases::graph_queue(&data_dir, &server, name, &pairing.actor_id);
                let counted = tokio::task::spawn_blocking(move || {
                    databases::unresolved_graph_intents(&queue)
                })
                .await
                .unwrap_or_else(|error| Err(error.to_string()));
                match counted {
                    Ok(graph_intents) => Unsent {
                        outbox,
                        graph_intents,
                        unreadable: false,
                    },
                    Err(error) => {
                        tracing::warn!(%error, database = name.as_str(), "a left domain's graph queue could not be read; its copy is kept");
                        Unsent {
                            outbox,
                            graph_intents: 0,
                            unreadable: true,
                        }
                    }
                }
            };
            // Whatever becomes of the replica, the files state of a domain the
            // person left goes now: its cache, its waiting puts and this
            // device's rows; pinned files stay in their folders (119.1,
            // DF/AD-13). The search index goes with it, as the text of the
            // same files is in it (JS/AD-2).
            let (left_files, waiting_files) = if path_safe {
                let state_dir = databases::files_state(&data_dir, &server, name, &pairing.actor_id);
                let index = databases::search_index(&data_dir, &server, name, &pairing.actor_id);
                let (server_name, domain) = (server.as_str().to_owned(), name.clone());
                tokio::task::spawn_blocking(move || {
                    let layout = keeper_files::Layout::under(&state_dir);
                    let index_gone = databases::remove_search_index(&index);
                    let left = keeper_files::local::leave(&layout, &server_name, &domain)
                        .map_err(|error| error.to_string())
                        .and_then(|()| index_gone.map_err(|error| error.to_string()));
                    let waiting =
                        keeper_files::local::waiting_of_left(&layout, &server_name, &domain);
                    (left, waiting)
                })
                .await
                .unwrap_or_else(|error| (Err(error.to_string()), 0))
            } else {
                (
                    Err("database directory is not a real directory".to_owned()),
                    0,
                )
            };
            if let Err(error) = left_files {
                tracing::warn!(%error, database = name.as_str(), "a left domain's files state could not be deleted");
            }
            let mut unsent = unsent;
            if unsent.keeps_copy() {
                tracing::info!(
                    database = name.as_str(),
                    outbox = unsent.outbox,
                    graph_intents = unsent.graph_intents,
                    "a domain the person left holds unsent writes; its copy is kept on this device"
                );
            } else if !self
                .delete_copy(&data_dir, &server, name, &pairing.actor_id)
                .await
            {
                // Cleanup failed (e.g., blocked waiting settings prevented
                // deletion): mark the copy as kept so an offline restart does
                // not reopen the departed domain's replica.
                unsent.unreadable = true;
            }
            left.push((name.clone(), unsent, waiting_files));
        }
        // Record departed domains BEFORE `open_all`, and drain stale waiting
        // settings for every leaving domain AND any earlier crashed-departure
        // `waiting-stale.json` domain for this actor that the server STILL
        // omits (never selecting domains in `found_set` such as deferred
        // rejoins!).
        let left_names: std::collections::BTreeSet<String> =
            left.iter().map(|(name, _, _)| name.clone()).collect();
        let mut crashed_omitted: Vec<String> = match (&active_stale, authorization.removed) {
            (Some(ws), false) => ws
                .entries
                .iter()
                .filter(|entry| {
                    entry.actor_id == pairing.actor_id
                        && !found_set.contains(&entry.database)
                        && !left_names.contains(&entry.database)
                })
                .map(|entry| entry.database.clone())
                .collect(),
            _ => Vec::new(),
        };
        if !authorization.removed {
            let inner = lock(&self.inner);
            for entry in &inner.private_stale {
                if entry.actor_id == pairing.actor_id
                    && !found_set.contains(&entry.database)
                    && !left_names.contains(&entry.database)
                    && !crashed_omitted.contains(&entry.database)
                {
                    crashed_omitted.push(entry.database.clone());
                }
            }
        }
        if !deferred_retire.is_empty() {
            let mut inner = lock(&self.inner);
            if inner.generation != generation {
                return Ok(());
            }
            for name in &deferred_retire {
                inner.dbs.retain(|db| db.name != *name);
            }
        }
        if !left.is_empty() || !self_left_consumed.is_empty() {
            let left_at = sessions::now_ms();
            let mut inner = lock(&self.inner);
            if inner.generation != generation {
                return Ok(());
            }
            for (name, unsent, unsent_files) in &left {
                inner.dbs.retain(|db| db.name != *name);
                inner.refusals.remove(name);
                inner.stores.remove(name);
                inner
                    .domains
                    .leave_with_files(name, *unsent, *unsent_files, left_at);
            }
            for key in &self_left_consumed {
                inner.self_left.remove(key);
            }
        }
        // Crash recovery for a domain that crashed during a previous departure
        // before its replica stopped cleanly, plus durability guard for BOTH
        // `crashed_omitted` AND normal `left` departures: persist `domains.json`
        // BEFORE clearing `waiting-stale.json`, and clear a marker ONLY once
        // guarded waiting cleanup succeeds AND either no replica remains on
        // disk or `domains.json` durably records it as kept (INV-2 / 114.5).
        let mut crashed_domains_changed = false;
        let mut drop_results: Vec<(String, bool, bool)> = Vec::new();
        for name in &crashed_omitted {
            let unopened = left_unopened.contains(name)
                || active_stale
                    .as_ref()
                    .is_some_and(|ws| ws.is_unopened(name, &pairing.actor_id));
            let (drop_ok, confirmed_actor_replica, replica_present_or_unreadable) = if unopened {
                // Nothing was dropped, so its marker stands until it comes back.
                (false, true, true)
            } else if !uninspectable_omitted.contains(name)
                && databases::is_real_database_dir(&data_dir, &server, name)
                && databases::is_safe_replica_path(&data_dir, &server, name, &pairing.actor_id)
            {
                let state_dir = databases::files_state(&data_dir, &server, name, &pairing.actor_id);
                let index = databases::search_index(&data_dir, &server, name, &pairing.actor_id);
                let (server_name, domain) = (server.as_str().to_owned(), name.clone());
                let _ = tokio::task::spawn_blocking(move || {
                    let index_gone = databases::remove_search_index(&index);
                    let _ = keeper_files::local::leave(
                        &keeper_files::Layout::under(&state_dir),
                        &server_name,
                        &domain,
                    );
                    let _ = index_gone;
                })
                .await;
                let drop_ok = self.drop_waiting_settings(
                    &data_dir,
                    &databases::settings_waiting(&data_dir, &server, name, &pairing.actor_id),
                );
                match std::fs::symlink_metadata(databases::replica(
                    &data_dir,
                    &server,
                    name,
                    &pairing.actor_id,
                )) {
                    Ok(meta) => (drop_ok, meta.is_file(), true),
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                        (drop_ok, false, false)
                    }
                    Err(_) => (drop_ok, false, true),
                }
            } else {
                (false, false, true)
            };
            // Only record user-visible `domains.left` ("You left") when THIS
            // actor's own replica file is confirmed on disk — never expose
            // another actor's uninspectable domain name in the UI!
            if confirmed_actor_replica {
                let left_at = sessions::now_ms();
                let mut inner = lock(&self.inner);
                if inner.generation != generation {
                    return Ok(());
                }
                if !inner.domains.is_kept(name) {
                    if unopened {
                        inner.domains.leave_unopened(name, left_at);
                    } else {
                        inner.domains.leave(
                            name,
                            Unsent {
                                outbox: 0,
                                graph_intents: 0,
                                unreadable: true,
                            },
                            left_at,
                        );
                    }
                    crashed_domains_changed = true;
                }
            }
            drop_results.push((name.clone(), drop_ok, replica_present_or_unreadable));
        }
        for (name, unsent, _) in &left {
            let drop_ok = self.drop_waiting_settings(
                &data_dir,
                &databases::settings_waiting(&data_dir, &server, name, &pairing.actor_id),
            );
            let replica_retained = unsent.keeps_copy()
                || match std::fs::symlink_metadata(databases::replica(
                    &data_dir,
                    &server,
                    name,
                    &pairing.actor_id,
                )) {
                    Ok(_) => true,
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => false,
                    Err(_) => true,
                };
            drop_results.push((name.clone(), drop_ok, replica_retained));
        }
        let any_retained = drop_results.iter().any(|(_, _, exists)| *exists);
        if !left.is_empty() || crashed_domains_changed {
            self.count_unsent_files(&data_dir, &server, &pairing.actor_id, generation)
                .await;
        }
        let domains_saved = if !left.is_empty() || crashed_domains_changed || any_retained {
            match self.persist_domains(&data_dir, &server, Some(generation)) {
                Ok(true) => true,
                Ok(false) => {
                    self.ask_once_more(generation);
                    return Ok(());
                }
                Err(error) => {
                    tracing::warn!(%error, "departed domains could not persist domains.json; keeping waiting-stale markers for retained replicas");
                    false
                }
            }
        } else {
            if doubt_changed || !self_left_consumed.is_empty() {
                if let Err(error) = self.persist_domains(&data_dir, &server, Some(generation)) {
                    tracing::warn!(%error, "withdrawal-doubt state could not persist domains.json");
                }
            }
            true
        };
        let eligible_to_clear: Vec<String> = drop_results
            .into_iter()
            .filter_map(|(name, drop_ok, replica_exists)| {
                (drop_ok && (!replica_exists || domains_saved)).then_some(name)
            })
            .collect();
        if !eligible_to_clear.is_empty() {
            let mut private_changed = false;
            {
                let mut inner = lock(&self.inner);
                if inner.generation != generation {
                    return Ok(());
                }
                for name in &eligible_to_clear {
                    if inner.private_stale.remove(&databases::StaleWaiting {
                        database: name.clone(),
                        actor_id: pairing.actor_id.clone(),
                    }) {
                        private_changed = true;
                    }
                }
            }
            if private_changed {
                let _ = self.persist_domains(&data_dir, &server, Some(generation));
            }
        }
        if let Some(mut after_cleanup) = active_stale {
            let mut cleared_any = false;
            for name in &eligible_to_clear {
                if after_cleanup.clear(name, &pairing.actor_id) {
                    cleared_any = true;
                }
            }
            if cleared_any {
                // Only drop cleared markers from in-memory state once
                // `waiting-stale.json` is durably persisted on disk!
                let cleared_saved = keep_waiting_stale(&after_cleanup, &data_dir, &server).await;
                if cleared_saved {
                    let mut inner = lock(&self.inner);
                    if inner.generation != generation {
                        return Ok(());
                    }
                    inner.waiting_stale = WaitingStaleState::Loaded(after_cleanup);
                }
            }
        }
        if !left.is_empty() || crashed_domains_changed {
            self.publish();
        }
        if rejoin_deferred {
            let retry = self.rediscovery();
            next_retry = Some(next_retry.map_or(retry, |w| w.min(retry)));
            self.publish();
        }
        // Defense in depth: never run `clear_left` or `open_all` on any domain
        // whose directory, replica, or files state is symlinked or unreadable.
        let reopen: Vec<(String, bool)> = reopen
            .into_iter()
            .filter(|(name, _)| {
                databases::is_safe_replica_path(&data_dir, &server, name, &pairing.actor_id)
            })
            .collect();
        // A domain the server lists serves files: a marker from an earlier departure goes before
        // readers check it (119.1). No opening of its files takes it off, so this is done at each
        // discovery: it may have failed before, or another process may have marked it since.
        if !authorization.removed {
            let listed: Vec<(String, std::path::PathBuf)> = authorization
                .open
                .iter()
                .filter(|name| {
                    found_set.contains(*name)
                        && databases::is_safe_replica_path(
                            &data_dir,
                            &server,
                            name,
                            &pairing.actor_id,
                        )
                })
                .map(|name| {
                    let state = databases::files_state(&data_dir, &server, name, &pairing.actor_id);
                    (name.clone(), state)
                })
                .collect();
            // The files of one it does not list are opened by nobody: what came back after the
            // departure, from a transfer that was killed for one, goes here, but for what the person
            // wrote, which is laid by. Where no mark is and no
            // replica but one that was kept for what it holds unsent, somebody late opened files
            // that were never opened before, and the departure had found nothing to mark: it is
            // made up for. Beside a copy that did not open nothing goes, for nobody can tell what
            // waits there; where the file that says so does not read, any may be one. Nor does
            // what waits beside one that was kept: it may have been damaged since.
            use keeper_files::local::nothing_waits;
            let (kept, unopened) = {
                let inner = lock(&self.inner);
                let names: Vec<String> = inner.unopened.keys().cloned().collect();
                (inner.domains.clone(), names)
            };
            let markers = databases::WaitingStale::load(&data_dir, &server);
            let may_be_unopened = |name: &String| {
                left_unopened.contains(name)
                    || unopened.contains(name)
                    || kept.is_left_unopened(name)
                    || !markers
                        .as_ref()
                        .is_ok_and(|ws| !ws.is_unopened(name, &pairing.actor_id))
            };
            let mut others = databases::files_states_of(&data_dir, &server, &pairing.actor_id);
            others.retain(|(name, _)| {
                !authorization.open.contains(name)
                    && !doubted_names.contains(name)
                    && !may_be_unopened(name)
            });
            let others: Vec<_> = others
                .into_iter()
                .map(|(name, state)| {
                    let replica = databases::replica(&data_dir, &server, &name, &pairing.actor_id);
                    let gone = !found_set.contains(&name)
                        && (matches!(databases::holds_copy(&replica), Ok(false))
                            || kept.is_kept(&name)
                                && nothing_waits(&keeper_files::Layout::under(&state)));
                    (name, state, gone)
                })
                .collect();
            let server_name = server.as_str().to_owned();
            let cleared = tokio::task::spawn_blocking(move || {
                use keeper_files::local::{has_left, leave, sweep, waiting_of_left};
                let mut waiting = Vec::new();
                for (domain, state_dir, gone) in others {
                    let layout = keeper_files::Layout::under(&state_dir);
                    let swept = if gone && !has_left(&layout, &server_name, &domain) {
                        leave(&layout, &server_name, &domain)
                    } else {
                        sweep(&layout, &server_name, &domain)
                    };
                    if let Err(error) = swept {
                        tracing::warn!(%error, database = domain.as_str(), "a left domain's files state could not be swept");
                    }
                    let count = waiting_of_left(&layout, &server_name, &domain);
                    if count > 0 {
                        waiting.push((domain, count));
                    }
                }
                for (domain, state_dir) in listed {
                    let layout = keeper_files::Layout::under(&state_dir);
                    if let Err(error) =
                        keeper_files::local::clear_left(&layout, &server_name, &domain)
                    {
                        tracing::warn!(%error, database = domain.as_str(), "a listed domain's left files marker could not be cleared");
                    }
                }
                waiting
            })
            .await;
            match cleared {
                Err(error) => {
                    tracing::warn!(%error, "the domains' files states were not looked at");
                }
                Ok(waiting) => {
                    let mut news = false;
                    {
                        let mut inner = lock(&self.inner);
                        if inner.generation != generation {
                            return Ok(());
                        }
                        // Whoever wrote there late is told of it, too.
                        let left_at = sessions::now_ms();
                        for (name, unsent_files) in waiting {
                            if inner.domains.left.iter().all(|left| left.name != name) {
                                inner.domains.leave_with_files(
                                    &name,
                                    Unsent::default(),
                                    unsent_files,
                                    left_at,
                                );
                                news = true;
                            }
                        }
                    }
                    news |= self
                        .count_unsent_files(&data_dir, &server, &pairing.actor_id, generation)
                        .await;
                    if news {
                        if let Err(error) =
                            self.persist_domains(&data_dir, &server, Some(generation))
                        {
                            tracing::warn!(%error, "how many changes wait in left domains was not written down");
                        }
                        self.publish();
                    }
                }
            }
        }
        let specs = {
            let mut inner = lock(&self.inner);
            reopen
                .iter()
                .map(|(name, link)| {
                    let store = store_slot(&mut inner.stores, name);
                    Self::spec(&data_dir, &server, &pairing, name, *link, store)
                })
                .collect()
        };
        let opened = self.open_all(specs).await?;
        let mut opened: Vec<(String, bool, Opened)> = reopen
            .into_iter()
            .zip(opened)
            .map(|((name, link), opened)| (name, link, opened))
            .collect();
        // It may be the link alone that does not start: such a copy stays
        // readable without one, which waits as a refused one does.
        let mut unlinked: Vec<String> = Vec::new();
        let bare: Vec<usize> = opened
            .iter()
            .enumerate()
            .filter(|(_, (_, link, opened))| *link && opened.is_err())
            .map(|(at, _)| at)
            .collect();
        if !bare.is_empty() {
            let specs = {
                let mut inner = lock(&self.inner);
                let spec = |at: &usize| {
                    let name = &opened[*at].0;
                    let store = store_slot(&mut inner.stores, name);
                    Self::spec(&data_dir, &server, &pairing, name, false, store)
                };
                bare.iter().map(spec).collect()
            };
            let without = match self.open_all(specs).await {
                Ok(without) => without,
                Err(error) => {
                    let replicas = opened.into_iter().filter_map(|(_, _, one)| one.ok());
                    retire(Retired {
                        replicas: replicas.collect(),
                        contact: None,
                    })
                    .await;
                    return Err(error);
                }
            };
            for (at, replica) in bare.into_iter().zip(without) {
                if replica.is_ok() {
                    let (name, link, slot) = &mut opened[at];
                    if let Err(why) = &*slot {
                        tracing::warn!(%why, database = %name, "a domain's link does not start; its copy opens without it");
                    }
                    unlinked.push(name.clone());
                    (*link, *slot) = (false, replica);
                }
            }
        }
        let stale_contact = {
            let mut inner = lock(&self.inner);
            if inner.generation != generation {
                for (_, _, opened) in &opened {
                    if let Ok(replica) = opened {
                        replica.close();
                    }
                }
                return Ok(());
            }
            for name in unlinked {
                let refusal = inner.refusals.entry(name).or_default();
                refusal.streak = refusal.streak.saturating_add(1);
                let wait = refusal_backoff(refusal.streak);
                refusal.until = Some(Instant::now() + wait);
                next_retry = Some(next_retry.map_or(wait, |w: Duration| w.min(wait)));
            }
            for (name, linked, opened) in opened {
                inner.dbs.retain(|db| db.name != name);
                let replica = match opened {
                    Ok(replica) => replica,
                    Err(why) => {
                        Self::left_unopened(&mut inner, name, &why);
                        continue;
                    }
                };
                let task = self.watch_replica(Some(name.clone()), &replica, generation);
                inner.tasks.push(task);
                inner.dbs.push(Db {
                    name,
                    replica,
                    linked,
                    refusal_counted: false,
                });
            }
            self.try_unopened_later(&mut inner);
            // The server's order; what it does not list after, as held.
            inner.dbs.sort_by_key(|db| {
                authorization
                    .open
                    .iter()
                    .position(|name| *name == db.name)
                    .unwrap_or(usize::MAX)
            });
            let any_linked = inner.dbs.iter().any(|db| db.linked);
            let stale = if any_linked {
                if inner.linked_contact.is_none() {
                    inner.linked_contact = Some(self.contacts.hold(&server));
                }
                None
            } else {
                inner.linked_contact.take()
            };
            let rediscover = if authorization.removed {
                Some(refusal_backoff(inner.refused))
            } else {
                // Also with nothing but copies that do not open, or while any
                // omission is still doubted (`K1-REQ-27`): whether the person
                // is still in their domains is the server's to say.
                inner.needs_rediscovery().then(|| self.rediscovery())
            };
            let wait = [next_retry, rediscover].into_iter().flatten().min();
            if let Some(wait) = wait {
                self.schedule_discovery(&mut inner, wait);
            }
            stale
        };
        drop(stale_contact);
        self.publish();
        if authorization.removed || known_again {
            // A lapsed or suspended sign-in is refused like a removed device:
            // signed in, the device signs in again, keeping its client id. One
            // that is known again goes on as after a start.
            self.consider_sign_in();
        }
        if !authorization.removed {
            self.tell_push_target();
        }
        Ok(())
    }

    /// The server knows this device again: what ended while it did not begins
    /// as at a start. The credential is attested from now on, and a sign-in
    /// that could not keep the device then is no longer what is said of it.
    fn known_again(&self, inner: &mut Inner) {
        tracing::info!("the agents server knows this device again");
        inner.sign_in.settle_anew();
        // One that waits after a refusal would wait for hours. `lifecycle` is
        // held here, so none is being kept while it is let go.
        if let Some(waiting) = inner.attesting.take() {
            waiting.abort();
        }
        let Some(pairing) = &inner.pairing else {
            return;
        };
        if let Some(bound) = pairing.bound {
            let unverified = pairing.subject_hash.is_none();
            self.schedule_attest(inner, bound, unverified);
        }
    }

    /// Write what the server said in configuration `generation` until it is
    /// on the disk. Meanwhile this run goes by it from memory.
    fn keep_later(
        &self,
        generation: u64,
        data_dir: PathBuf,
        server: ServerUrl,
        less: bool,
    ) -> JoinHandle<()> {
        let me = self.me.clone();
        let wait = self.rediscovery();
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(wait).await;
                let Some(hq) = me.upgrade() else { return };
                // No answer is applied meanwhile, so none is written over.
                let _lifecycle = hq.lifecycle.lock().await;
                let authorization = {
                    let inner = lock(&hq.inner);
                    if inner.generation != generation {
                        return;
                    }
                    inner.authorization.clone()
                };
                if keep(&authorization, &data_dir, &server, less).await {
                    return;
                }
            }
        })
    }

    /// Retry persisting `waiting-stale.json` when an initial departure write
    /// failed; never overwrites an unreadable file or a newer generation.
    fn keep_waiting_stale_later(
        &self,
        generation: u64,
        data_dir: PathBuf,
        server: ServerUrl,
    ) -> JoinHandle<()> {
        let me = self.me.clone();
        let wait = self.rediscovery();
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(wait).await;
                let Some(hq) = me.upgrade() else { return };
                let _lifecycle = hq.lifecycle.lock().await;
                let stale = {
                    let inner = lock(&hq.inner);
                    if inner.generation != generation {
                        return;
                    }
                    match &inner.waiting_stale {
                        WaitingStaleState::Loaded(ws) => ws.clone(),
                        WaitingStaleState::Unreadable { .. } => return,
                    }
                };
                if keep_waiting_stale(&stale, &data_dir, &server).await {
                    return;
                }
            }
        })
    }

    /// Delete this device's copy of `database` for `actor`, whose replica is
    /// closed and joined: the replica's files through the opener, then the
    /// graph's projection and queue, the jobs state directory and the waiting
    /// settings beside it, then its directory if nothing else is in it. A
    /// failure is logged; the replica file left behind is held again at the
    /// next start and left again at the next answer.
    async fn delete_copy(
        &self,
        data_dir: &std::path::Path,
        server: &ServerUrl,
        database: &str,
        actor: &str,
    ) -> bool {
        if !databases::is_real_database_dir(data_dir, server, database)
            || !databases::is_safe_replica_path(data_dir, server, database, actor)
        {
            tracing::warn!(
                database,
                "refusing to delete a domain copy through a symlinked or unreadable path"
            );
            return false;
        }
        let replica = databases::replica(data_dir, server, database, actor);
        let beside = databases::beside_replica(data_dir, server, database, actor);
        let waiting = databases::settings_waiting(data_dir, server, database, actor);
        let data_root = data_dir.to_path_buf();
        let opener = Arc::clone(&self.opener);
        let deleted = tokio::task::spawn_blocking(move || -> std::io::Result<()> {
            // Route `settings_waiting` through `drop_waiting_under` anchored at
            // `data_dir` before removing anything else so sealed, corrupt,
            // unreadable, or symlink-redirected waiting documents fail closed
            // and are never blasted by `remove_dir_all`.
            keeper_settings::publish::drop_waiting_under(&data_root, &waiting)
                .map_err(std::io::Error::other)?;
            opener.remove(&replica)?;
            for path in beside {
                if path == waiting {
                    continue;
                }
                let gone = if path.is_dir() {
                    std::fs::remove_dir_all(&path)
                } else {
                    std::fs::remove_file(&path)
                };
                if let Err(error) = gone {
                    if error.kind() != std::io::ErrorKind::NotFound {
                        return Err(error);
                    }
                }
            }
            if let Some(directory) = replica.parent() {
                // Another actor's replica of it may still be there.
                let _ = std::fs::remove_dir(directory);
            }
            Ok(())
        })
        .await;
        match deleted {
            Ok(Ok(())) => {
                tracing::info!(
                    database,
                    "a domain the person left was deleted from this device"
                );
                true
            }
            Ok(Err(error)) => {
                tracing::warn!(%error, database, "a left domain's copy could not be deleted");
                false
            }
            Err(error) => {
                tracing::warn!(%error, database, "a left domain's copy could not be deleted");
                false
            }
        }
    }

    /// Recompute the status from the replicas' states and their directory.
    /// Reads replica files only.
    fn publish(&self) {
        // While the protected store is locked, update only the in-memory
        // sign-in status view — never query held replicas (`devices`,
        // `members`) and never write `domains.json` to disk (Round 12, #5).
        if !self.may_work_now() {
            let sign_in = {
                let inner = lock(&self.inner);
                let has_pending = inner
                    .server
                    .as_ref()
                    .is_some_and(|server| self.has_pending_enrolled_for(server))
                    || self.is_flushing_pending_enrolled();
                Self::sign_in_vm_with(&inner, has_pending)
            };
            self.status.send_if_modified(|current| {
                let changed = current.sign_in != sign_in;
                current.sign_in = sign_in;
                changed
            });
            return;
        }
        // Serialize publishes and take both `status` and `domains` from one
        // `self.inner` snapshot after the SQLite reads, so `domains` can never
        // report a left domain ahead of `status.databases` removing it.
        let _turn = lock(&self.domains_turn);
        let (held, actor, me) = {
            let inner = lock(&self.inner);
            let held: Vec<(String, Arc<dyn Replica>)> = inner
                .dbs
                .iter()
                .map(|db| (db.name.clone(), Arc::clone(&db.replica)))
                .collect();
            let paired = inner.server.as_ref().and(inner.pairing.as_ref());
            let actor = inner
                .pairing
                .as_ref()
                .map(|pairing| pairing.actor_id.clone());
            let me = paired.map(|p| p.client_id.clone());
            (held, actor, me)
        };
        let replicas: Vec<Arc<dyn Replica>> = held
            .iter()
            .map(|(_, replica)| Arc::clone(replica))
            .collect();
        let mut device_list = match (&actor, &me) {
            (Some(actor), Some(me)) => {
                let mut list = devices(&replicas, actor, me);
                self.figures.say(&mut list);
                Some(list)
            }
            _ => None,
        };
        let read_members: Vec<(String, Option<Vec<keeper_accounts::DomainMemberVm>>)> = match &actor
        {
            Some(actor) => held
                .iter()
                .map(|(name, replica)| {
                    (
                        name.clone(),
                        keeper_accounts::members(replica.as_ref(), name, actor),
                    )
                })
                .collect(),
            None => Vec::new(),
        };
        let (status, view, keep_at) = {
            let mut inner = lock(&self.inner);
            // With no address, what waits in the last server's replicas waits
            // here too: nothing takes it until an address is set again.
            let waiting_here = inner
                .local
                .iter()
                .chain(
                    inner
                        .dbs
                        .iter()
                        .filter(|_| inner.server.is_none())
                        .map(|db| &db.replica),
                )
                .map(|replica| u32::try_from(replica.state().outbox).unwrap_or(u32::MAX))
                .fold(0u32, u32::saturating_add);
            let host = inner.server.as_ref().map(ServerUrl::host);
            let removed = inner.authorization.removed;
            let phase = if inner.address_refused {
                HqPhase::Refused
            } else if inner.keyring_closed.is_some() {
                HqPhase::KeyringClosed
            } else if inner.server.is_none() {
                HqPhase::NoServer
            } else if inner.pairing.is_none() {
                HqPhase::NotPaired
            } else if removed {
                HqPhase::Removed
            } else {
                HqPhase::Paired
            };
            // This device as a server knows it: nothing while no address is set,
            // even with the last server's replicas held.
            let paired = inner.server.as_ref().and(inner.pairing.as_ref());
            let linkable = inner.server.is_some();
            let has_pending = inner
                .server
                .as_ref()
                .is_some_and(|server| self.has_pending_enrolled_for(server))
                || self.is_flushing_pending_enrolled();
            let sign_in = Self::sign_in_vm_with(&inner, has_pending);
            let sentence = match (phase, sign_in.state, host) {
                // No code to type: signing in connects it.
                (
                    HqPhase::NotPaired,
                    HqSignInState::SignedOut | HqSignInState::Enrolling,
                    Some(host),
                ) => not_connected_sentence(host, waiting_here),
                _ => phase_sentence(phase, host, waiting_here),
            };
            let sentence = match inner.local_unopened {
                Some(_) => format!("{sentence} {LOCAL_UNOPENED_SENTENCE}"),
                None => sentence,
            };
            let status = HqStatusVm {
                server: inner.server.as_ref().map(|s| s.as_str().to_owned()),
                phase,
                sentence,
                device: paired.map(|pairing| HqThisDeviceVm {
                    client_id: pairing.client_id.clone(),
                    name: pairing.name.clone(),
                }),
                holder: inner.holder.clone(),
                databases: inner
                    .dbs
                    .iter()
                    .map(|db| {
                        let state = db.replica.state();
                        let open = inner.authorization.open.contains(&db.name);
                        database_vm(&db.name, state.link, state.outbox, linkable, open, removed)
                    })
                    .chain(
                        inner
                            .unopened
                            .iter()
                            .map(|(name, copy)| unopened_vm(name, copy.said)),
                    )
                    .collect(),
                waiting_here,
                devices: if paired.is_some() {
                    device_list.take().unwrap_or_default()
                } else {
                    Vec::new()
                },
                offer: if inner.keyring_closed.is_some() {
                    None
                } else {
                    inner
                        .offer
                        .as_ref()
                        .map(|(server, _)| server.host().to_owned())
                },
                sign_in,
            };
            for (name, members) in read_members {
                inner.domains.set_members(&name, members);
            }
            inner.domains.state = if inner.server.is_none() || inner.pairing.is_none() {
                DomainsState::NotConnected
            } else if inner.authorization.removed {
                DomainsState::Removed
            } else if inner.offline {
                DomainsState::Offline
            } else if inner.answered {
                DomainsState::Current
            } else {
                DomainsState::Reading
            };
            let view = inner.domains.clone();
            let keep_at = inner.server.clone().filter(|_| inner.pairing.is_some());
            (status, view, keep_at)
        };
        self.status.send_if_modified(|current| {
            let changed = *current != status;
            *current = status;
            changed
        });
        self.domains.send_if_modified(|current| {
            let changed = *current != view;
            *current = view;
            changed
        });
        if let (Some(server), Ok(data_dir)) = (keep_at, self.data_dir()) {
            if let Err(error) = self.persist_domains(&data_dir, &server, None) {
                tracing::warn!(%error, "the person's domains could not be kept");
            }
        }
        self.follow_figures();
        // A replica's rows or the replicas themselves changed.
        self.touch();
    }

    /// Look how many changes to files each left domain has laid by. Whether that is news.
    async fn count_unsent_files(
        &self,
        data_dir: &std::path::Path,
        server: &ServerUrl,
        actor: &str,
        generation: u64,
    ) -> bool {
        let states: Vec<(String, std::path::PathBuf)> = {
            let inner = lock(&self.inner);
            if inner.generation != generation {
                return false;
            }
            inner
                .domains
                .left
                .iter()
                .filter(|left| databases::is_safe_replica_path(data_dir, server, &left.name, actor))
                .map(|left| {
                    let state = databases::files_state(data_dir, server, &left.name, actor);
                    (left.name.clone(), state)
                })
                .collect()
        };
        let server_name = server.as_str().to_owned();
        let counted = tokio::task::spawn_blocking(move || {
            let count = |(name, state): (String, std::path::PathBuf)| {
                let layout = keeper_files::Layout::under(&state);
                let waiting = keeper_files::local::waiting_of_left(&layout, &server_name, &name);
                (name, waiting)
            };
            states.into_iter().map(count).collect::<BTreeMap<_, _>>()
        })
        .await;
        match counted {
            Ok(counted) => {
                let mut inner = lock(&self.inner);
                if inner.generation != generation {
                    return false;
                }
                inner
                    .domains
                    .count_unsent_files(|name| counted.get(name).copied())
            }
            Err(error) => {
                tracing::warn!(%error, "what waits in left domains was not counted");
                false
            }
        }
    }

    /// Serialize every `domains.json` write through `self.domains_kept`,
    /// reading the current authoritative `inner.domains` while holding that
    /// lock so a concurrent `publish()` can never overwrite a newer departure
    /// or rejoin state with an obsolete snapshot.
    fn persist_domains(
        &self,
        data_dir: &std::path::Path,
        server: &ServerUrl,
        expected_generation: Option<u64>,
    ) -> std::io::Result<bool> {
        if !self.may_work_now() {
            return Ok(false);
        }
        let mut kept = lock(&self.domains_kept);
        let (snapshot, domains_unreadable, stale_unreadable) = {
            let inner = lock(&self.inner);
            if expected_generation.is_some_and(|gen| inner.generation != gen) {
                return Ok(false);
            }
            if inner.server.as_ref() != Some(server)
                || inner.pairing.is_none()
                || inner.actor_switch_fenced
            {
                return Ok(false);
            }
            (
                inner.kept_domains_snapshot(),
                inner.waiting_stale.domains_unreadable(),
                matches!(inner.waiting_stale, WaitingStaleState::Unreadable { .. }),
            )
        };
        if domains_unreadable
            || (stale_unreadable && databases::load_domains_strict(data_dir, server).is_err())
        {
            // Never overwrite `domains.json` while `inner.domains` is an empty
            // fallback (even if `domains.json` has since become readable again)
            // or while `domains.json` on disk is corrupt/unreadable.
            return Ok(false);
        }
        if kept.as_ref() == Some(&snapshot) {
            return Ok(true);
        }
        databases::save_kept_domains(data_dir, server, &snapshot)?;
        *kept = Some(snapshot);
        Ok(true)
    }

    /// Atomically remove `cleared` from `inner.domains.left` and
    /// `inner.private_stale` (for `actor_id`) and persist `domains.json` under
    /// `self.domains_kept`, rolling back in-memory state before releasing the
    /// lock if persistence fails.
    fn clear_left_and_persist(
        &self,
        data_dir: &std::path::Path,
        server: &ServerUrl,
        generation: u64,
        actor_id: &str,
        cleared: &[(String, Option<keeper_accounts::LeftDomainVm>)],
    ) -> std::io::Result<bool> {
        let mut kept = lock(&self.domains_kept);
        let (snapshot, prev_left, prev_private_stale) = {
            let mut inner = lock(&self.inner);
            if inner.generation != generation {
                return Ok(false);
            }
            if inner.server.as_ref() != Some(server)
                || inner.pairing.is_none()
                || inner.actor_switch_fenced
            {
                return Ok(false);
            }
            let prev_left = inner.domains.left.clone();
            let prev_private_stale = inner.private_stale.clone();
            inner
                .domains
                .left
                .retain(|left| !cleared.iter().any(|(name, _)| name == &left.name));
            for (name, _) in cleared {
                inner.private_stale.remove(&databases::StaleWaiting {
                    database: name.clone(),
                    actor_id: actor_id.to_owned(),
                });
            }
            (inner.kept_domains_snapshot(), prev_left, prev_private_stale)
        };
        match databases::save_kept_domains(data_dir, server, &snapshot) {
            Ok(()) => {
                *kept = Some(snapshot);
                Ok(true)
            }
            Err(error) => {
                let mut inner = lock(&self.inner);
                if inner.generation == generation {
                    inner.domains.left = prev_left;
                    inner.private_stale = prev_private_stale;
                }
                Err(error)
            }
        }
    }

    /// Set `agents.server_url` and follow it. A refused address is returned
    /// as its sentence and nothing is stored; blank clears it.
    pub async fn set_server(&self, raw: &str) -> Result<HqStatusVm, HqError> {
        let server = ServerUrl::parse(raw).map_err(sentence)?;
        let _lifecycle = self.lifecycle.lock().await;
        keeper_core::registry::set_agents_server_url(&self.data_dir()?, server.as_ref())?;
        self.restart().await?;
        Ok(self.status.borrow().clone())
    }

    /// Set `agents.server_url` to the server a setup link named and follow it,
    /// unless one is set by now. Whether it was set.
    pub async fn offer_server(&self, server: &ServerUrl) -> Result<bool, HqError> {
        let _lifecycle = self.lifecycle.lock().await;
        let set = keeper_core::registry::offer_agents_server_url(&self.data_dir()?, server)?;
        if set {
            self.restart().await?;
        }
        Ok(set)
    }

    /// Redeem a code (or the link a QR carries) typed on this device. The
    /// token goes into the keychain and nowhere else.
    pub async fn pair_redeem(&self, raw: &str) -> Result<HqStatusVm, HqError> {
        if lock(&self.inner).keyring_closed.is_some() {
            return Err(Self::keyring_closed_pair_refusal());
        }
        let read = pairing::parse(raw).map_err(sentence)?;
        let server = match (read.server, lock(&self.inner).server.clone()) {
            (Some(linked), _) => linked,
            (None, Some(stored)) => stored,
            (None, None) => {
                return Err(HqError::Sentence(
                    "Set your agents server's address first; the code is for that server."
                        .to_owned(),
                ))
            }
        };
        self.redeem(server, read.code).await
    }

    /// The domains this device holds copies of under another client id than the
    /// one a code was just redeemed for, as a list to show. A copy belongs to
    /// its client id and opens for no other: paired so, none would open again,
    /// nor what waits in them, and the credential that opens them would be gone.
    fn held_as_another(
        &self,
        data_dir: &std::path::Path,
        server: &ServerUrl,
        redeemed: &routes::Redeemed,
    ) -> Result<Option<String>, HqError> {
        let Some(before) = Self::read_pairing_with(self.platform.as_ref(), server)? else {
            return Ok(None);
        };
        let now = &redeemed.discovery;
        if before.actor_id != now.actor_id || before.client_id == now.client_id {
            return Ok(None);
        }
        let held = databases::held(data_dir, server, &before.actor_id);
        Ok((!held.is_empty()).then(|| held.join(", ")))
    }

    async fn redeem(&self, server: ServerUrl, code: PairingCode) -> Result<HqStatusVm, HqError> {
        let generation = {
            let inner = lock(&self.inner);
            if inner.keyring_closed.is_some() {
                return Err(Self::keyring_closed_pair_refusal());
            }
            inner.generation
        };
        // A new credential is created under the system's name, never the one
        // set in Settings (R-HQ-94 amendment 2 (4)): the server keeps it as
        // `t4_host`. A name set here follows by adoption.
        let host = (self.device_host)().system;
        let redeemed = {
            let _contact = self.contacts.hold(&server);
            self.routes
                .redeem(&server, &code, &self.device_name, &host)
                .await
                .map_err(|error| match error {
                    RouteError::Unauthorized => HqError::Sentence(
                        "That code is not valid any more: it was used, or ten minutes passed. \
                         Ask for a new one."
                            .to_owned(),
                    ),
                    other => HqError::Sentence(route_sentence(&server, &other)),
                })?
        };
        let lifecycle = self.lifecycle.lock().await;
        if lock(&self.inner).generation != generation {
            return Err(HqError::Sentence(
                "The agents server changed while this device was pairing, so nothing was \
                 saved. Pair again."
                    .to_owned(),
            ));
        }
        let data_dir = self.data_dir()?;
        if let Some(held) = self.held_as_another(&data_dir, &server, &redeemed)? {
            let is_set = lock(&self.inner).server.as_ref() == Some(&server);
            // Nothing is stored from here on, and the server may take its time.
            drop(lifecycle);
            let _contact = self.contacts.hold(&server);
            let made = &redeemed.discovery.client_id;
            if let Err(error) = self.routes.revoke(&server, &redeemed.token, made).await {
                tracing::warn!(%error, "a device paired in vain could not be revoked");
            }
            let host = server.host();
            if !is_set {
                return Err(HqError::Sentence(format!(
                    "Not paired: this device is already paired with {host}, and holds copies from \
                     it ({held}). Set its address in Settings instead, and they open again."
                )));
            }
            return Err(HqError::Sentence(format!(
                "Not paired. This device holds copies from {host} ({held}), and they open only \
                 for the device they were made for. To pair it as a new one, remove this server's \
                 copies first. {GOES_WITH_THE_COPIES}"
            )));
        }
        let record = Pairing {
            token: redeemed.token,
            actor_id: redeemed.discovery.actor_id,
            client_id: redeemed.discovery.client_id,
            name: self.device_name.clone(),
            bound: None,
            host: known_host(&host),
            enrolled_host: known_host(&host),
            subject_hash: None,
        };
        let mut authorization = Authorization::listed(
            redeemed.discovery.databases.clone(),
            &redeemed.discovery.entries,
        );
        self.commit_pairing_and_auth(&data_dir, &server, &record, &mut authorization, true)?;
        {
            let mut inner = lock(&self.inner);
            inner.refusals.clear();
            inner.stores.clear();
            inner.offer = None;
        }
        tracing::info!(
            databases = redeemed.discovery.databases.len(),
            "this device is paired with its agents server"
        );
        self.restart().await?;
        Ok(self.status.borrow().clone())
    }

    /// A pairing link opened on this device (a scanned QR): checked here,
    /// kept, and shown for the person to confirm. Nothing is sent yet.
    pub fn offer_link(&self, raw: &str) -> Result<(), HqError> {
        let read = pairing::parse(raw).map_err(sentence)?;
        let Some(server) = read.server else {
            return Err(HqError::Sentence(
                pairing::CodeRefusal::NotACode.to_string(),
            ));
        };
        lock(&self.inner).offer = Some((server, read.code));
        self.publish();
        Ok(())
    }

    /// Pair with the offered link's server.
    pub async fn accept_offer(&self) -> Result<HqStatusVm, HqError> {
        let offer = {
            let mut inner = lock(&self.inner);
            if inner.keyring_closed.is_some() {
                return Err(Self::keyring_closed_pair_refusal());
            }
            inner.offer.take()
        };
        self.publish();
        let Some((server, code)) = offer else {
            return Err(HqError::Sentence(
                "There is no pairing to confirm.".to_owned(),
            ));
        };
        self.redeem(server, code).await
    }

    /// Forget the offered link.
    pub fn dismiss_offer(&self) {
        lock(&self.inner).offer = None;
        self.publish();
    }

    /// A code another device of this person can redeem, with its QR.
    pub async fn pair_start(&self) -> Result<HqPairCodeVm, HqError> {
        let (server, pairing) = self.paired()?;
        let issued = {
            let _contact = self.contacts.hold(&server);
            self.routes
                .start(&server, &pairing.token)
                .await
                .map_err(|error| HqError::Sentence(route_sentence(&server, &error)))?
        };
        let link = pairing::pairing_link(&server, &issued.code);
        Ok(HqPairCodeVm {
            code: issued.code.grouped(),
            qr_svg: keeper_oidc::setup_qr::plain_qr_svg(&link),
            expires_at_ms: issued.expires_at_ms,
        })
    }

    fn paired(&self) -> Result<(ServerUrl, Pairing), HqError> {
        let inner = lock(&self.inner);
        match (&inner.server, &inner.pairing, inner.authorization.removed) {
            (Some(server), Some(pairing), false) => Ok((server.clone(), pairing.clone())),
            (Some(server), Some(_), true) => Err(HqError::Sentence(phase_sentence(
                HqPhase::Removed,
                Some(server.host()),
                0,
            ))),
            _ => Err(HqError::Sentence(
                "This device is not paired with an agents server.".to_owned(),
            )),
        }
    }

    /// Remove one of the person's devices from the server, on every
    /// database. The Devices list follows when the directory replicates.
    pub async fn revoke(&self, client_id: &str) -> Result<HqStatusVm, HqError> {
        let (server, pairing) = self.paired()?;
        {
            let _contact = self.contacts.hold(&server);
            self.routes
                .revoke(&server, &pairing.token, client_id)
                .await
                .map_err(|error| HqError::Sentence(route_sentence(&server, &error)))?;
        }
        tracing::info!(
            this_device = client_id == pairing.client_id,
            "a device was removed from the agents server"
        );
        let replicas: Vec<Arc<dyn Replica>> = lock(&self.inner)
            .dbs
            .iter()
            .map(|db| Arc::clone(&db.replica))
            .collect();
        for replica in replicas {
            replica.sync_now();
        }
        Ok(self.status.borrow().clone())
    }

    /// Forget this server: its replicas leave the disk, then its pairing
    /// leaves the keychain. What waits in the local replica stays. A copy
    /// that cannot be deleted is said, and the pairing is kept with it.
    pub async fn forget(&self) -> Result<HqStatusVm, HqError> {
        let lifecycle = self.lifecycle.lock().await;
        if lock(&self.inner).keyring_closed.is_some() {
            return Err(HqError::Sentence(
                "Your desktop keyring is closed, so keeper will not remove this server's copies \
                 until your keyring is unlocked."
                    .to_owned(),
            ));
        }
        let data_dir = self.data_dir()?;
        let (server, retired) = {
            let mut inner = lock(&self.inner);
            inner.generation += 1;
            (inner.server.clone(), Self::retire_all(&mut inner))
        };
        retire(retired).await;
        let Some(server) = server else {
            self.restart().await?;
            return Ok(self.status.borrow().clone());
        };
        let dir = databases::server_dir(&data_dir, &server);
        // Drain every `<db>/<actor>.settings/` directory through the guarded
        // `drop_waiting_under` seam anchored at `data_dir` before `remove_dir_all`
        // so sealed, corrupt, unreadable, or symlink-redirected waiting
        // documents fail closed instead of being erased.
        let removed = drop_server_waiting_settings(&data_dir, &dir).and_then(|()| {
            // The graph intent queues beside the replicas (112.1) go with them:
            // the person's explicit erase takes them too. keeper-core does not
            // read them; counting them by state is `keeper_graph::queue::counts_under`.
            match std::fs::remove_dir_all(&dir) {
                Err(error) if error.kind() != std::io::ErrorKind::NotFound => Err(error),
                _ => Ok(()),
            }
        });
        if let Err(error) = removed {
            tracing::warn!(%error, "the agents server's copies could not be deleted");
            self.restart().await?;
            return Err(HqError::Sentence(format!(
                "keeper could not delete this server's copies in {}: {error}. They are still \
                 on this device, and so is the pairing.",
                dir.display()
            )));
        }
        self.platform.keychain_delete(&keychain_key(&server))?;
        self.bump_server_forget_epoch(&server);
        let discarded_pending = self.take_pending_enrolled_for(&server);
        if let Err(error) = databases::forget_server(&data_dir, &server) {
            tracing::warn!(%error, "keeper could not forget which agents server it synced with");
        }
        if let Err(error) = databases::WaitingStale::forget(&data_dir, &server) {
            tracing::warn!(%error, "keeper could not forget departure cleanup markers for the forgotten server");
        }
        crate::drive_settings::clear(&data_dir);
        {
            let mut inner = lock(&self.inner);
            inner.owner_epoch = inner.owner_epoch.saturating_add(1);
            inner.refusals.clear();
            inner.stores.clear();
        }
        self.restart().await?;
        drop(lifecycle);
        self.revoke_discarded_pending(discarded_pending).await;
        Ok(self.status.borrow().clone())
    }

    /// This device's name changed (Settings › This device's name, R-HQ-94).
    ///
    /// The server learns a host only when a credential is issued:
    /// `/clients/self/attest` takes no host, and an enrolment's adoption
    /// does (keeper-hq `store.adopt` sets `host`; `t4_host` stays the first,
    /// #69). So a credential that last told the server another name is
    /// signed in again under the new one, keeping its client id — at once
    /// when the account can mint a sign-in token, else once the person signs
    /// in again, which Settings asks for ([`HqSignInState::Renamed`]). The
    /// name is the setting the shell stored before calling this, and the
    /// credential keeps the last host the server confirmed, so a quit before
    /// the server hears it is picked up at the next start (amendment 2 (7)).
    pub async fn device_renamed(&self) -> Result<HqStatusVm, HqError> {
        let host = known_host(&(self.device_host)().name);
        let lifecycle = self.lifecycle.lock().await;
        {
            let mut inner = lock(&self.inner);
            inner.host = host;
            let stale = inner
                .pairing
                .as_ref()
                .is_some_and(|pairing| renamed(pairing, inner.host.as_deref()));
            if stale {
                // What the last attempt decided was for the old name.
                inner.sign_in.outcome = None;
                inner.sign_in.tried = None;
                inner.sign_in.superseded = 0;
            }
        }
        drop(lifecycle);
        self.consider_sign_in();
        self.touch();
        self.publish();
        Ok(self.status.borrow().clone())
    }

    /// What this device's replicas say about renaming it (R-HQ-94 and its
    /// amendments, [`keeper_core::device_name::Directory`]): the hosts of the
    /// person's other live devices, every live agent instance with its host,
    /// and the hosts this device's credential was created with and last
    /// sent.
    ///
    /// With no credential nothing on a server knows this device, so there is
    /// nothing to protect: an empty directory — a credential created later
    /// is created under the system's name (amendment 2 (4)). Otherwise the
    /// directory is read only when it is complete (amendment 2 (5)): every
    /// database the server opens to this credential is held here, can be
    /// queried, and its client list has synced — it lists this device. The
    /// first that is not is named in the [`keeper_core::device_name::Unread`].
    ///
    /// `pinned` names the server when nothing can adopt this device's
    /// credential under a new name: no account is set up, or — a credential
    /// that came from a pairing code — the server offers no sign-in or
    /// refused the account's. A rename never falls back to a new pairing or
    /// a fresh sign-in, which would be a new client id (keeper-hq R69-02).
    pub fn device_directory(&self) -> keeper_core::device_name::DirectoryRead {
        use keeper_core::device_name::{Directory, Unread};
        let no_account = self.sign_in.account() == signin::AccountState::NoAccount;
        let (held, listed, pairing, open, server, cannot_sign_in) = {
            let inner = lock(&self.inner);
            let held: Vec<(String, Arc<dyn Replica>, bool)> = inner
                .dbs
                .iter()
                .map(|db| (db.name.clone(), Arc::clone(&db.replica), db.linked))
                .collect();
            (
                held,
                // The general domain's directory has no `clients` (114.2: it
                // would show each person the others' devices), so it is never
                // asked for this device's row (114.5). By its discovery
                // kind, never by its name.
                inner
                    .authorization
                    .open
                    .iter()
                    .filter(|name| {
                        inner.domains.kind_of(name)
                            != Some(keeper_accounts_api::DomainKind::General)
                    })
                    .cloned()
                    .collect::<Vec<String>>(),
                inner.pairing.clone(),
                matches!(inner.local_open, LocalOpen::Open) && !inner.authorization.removed,
                inner.server.as_ref().map(|server| server.host().to_owned()),
                matches!(
                    inner.sign_in.outcome,
                    Some(
                        signin::Outcome::NotOffered
                            | signin::Outcome::Refused(_)
                            | signin::Outcome::Mistrusted(_)
                    )
                ),
            )
        };
        let Some(pairing) = pairing else {
            return Ok(Directory::default());
        };
        if pairing.host.is_none() || pairing.enrolled_host.is_none() {
            return Err(Unread {
                host_unknown: true,
                ..Default::default()
            });
        }
        // A credential that opens no database yet: nothing says the
        // directory is empty.
        if !open || listed.is_empty() {
            return Err(Unread::default());
        }
        let pinned = no_account || (pairing.bound.is_none() && cannot_sign_in);
        let mut directory = Directory {
            bound: pairing.host.clone(),
            enrolled: pairing.enrolled_host.clone(),
            pinned: pinned.then(|| server.unwrap_or_else(|| "Your agents server".to_owned())),
            ..Default::default()
        };
        for database in &listed {
            let unread = || Unread {
                database: Some(database.clone()),
                ..Default::default()
            };
            let Some((_, replica, linked)) = held.iter().find(|(name, _, _)| name == database)
            else {
                return Err(unread());
            };
            // Cached authorization opens local replicas; only successful
            // discovery in this configuration links them.
            if !linked {
                return Err(unread());
            }
            let rows = match replica.query(
                "SELECT id, actor_id, kind, host, revoked_at_ms FROM clients",
                &[],
            ) {
                Ok(rows) => rows,
                Err(error) => {
                    tracing::info!(%error, database, "an agents replica's directory could not be read");
                    return Err(unread());
                }
            };
            let mut synced = false;
            for row in rows {
                let text = |key: &str| row.get(key).and_then(Value::as_str);
                if text("id") == Some(pairing.client_id.as_str()) {
                    synced = true;
                    continue;
                }
                if row.get("revoked_at_ms").is_some_and(|v| !v.is_null()) {
                    continue;
                }
                let (Some(actor), Some(host)) =
                    (text("actor_id"), text("host").and_then(known_host))
                else {
                    continue;
                };
                match text("kind") {
                    Some("device") if actor == pairing.actor_id => {
                        if !directory.taken.contains(&host) {
                            directory.taken.push(host);
                        }
                    }
                    Some("instance") => {
                        let instance = (actor.to_owned(), host);
                        if !directory.instances.contains(&instance) {
                            directory.instances.push(instance);
                        }
                    }
                    _ => {}
                }
            }
            if !synced {
                return Err(unread());
            }
        }
        Ok(directory)
    }
    /// Must be called ONLY while holding `self.publishing`. Returns `true`
    /// when `database` for `actor` is still the exact live replica instance
    /// held in `inner.dbs` (checked via `Arc::ptr_eq`, not departed, not
    /// marked stale in `waiting-stale.json`, and matching the current pairing),
    /// preventing a concurrent Save or `send_waiting` from recreating a drained
    /// file or withdrawing a newer Save after rejoin (INV-2).
    pub(crate) fn waiting_write_allowed(
        &self,
        database: &str,
        actor: &str,
        replica: &Arc<dyn Replica>,
    ) -> bool {
        let inner = lock(&self.inner);
        let Some(pairing) = &inner.pairing else {
            return false;
        };
        if pairing.actor_id != actor {
            return false;
        }
        if inner.waiting_stale.is_stale(database, actor)
            || inner
                .private_stale
                .iter()
                .any(|entry| entry.database == database && entry.actor_id == actor)
        {
            return false;
        }
        inner
            .dbs
            .iter()
            .any(|db| db.name == database && Arc::ptr_eq(&db.replica, replica))
    }

    /// Atomic transition shared by `redeem` and `signin::keep_enrolled`
    /// (called with `self.lifecycle` held): validates previous pairing without
    /// swallowing keychain errors, drains/migrates stale waiting markers and
    /// fences actor-switch `domains.json` resets, then writes the keychain
    /// credential, `authorization.json`, and (when `persist_server_url` is set)
    /// `agents.server_url` in the registry. If any write fails, rolls back
    /// keychain, exact `authorization.json` bytes, `domains.json`, and the
    /// previous actor's live `inner.domains` / `inner.generation` so the
    /// previous pairing stays operationally intact.
    pub(crate) fn server_forget_epoch(&self, server: &ServerUrl) -> u64 {
        lock(&self.forgot_epoch)
            .get(server.as_str())
            .copied()
            .unwrap_or(0)
    }

    fn bump_server_forget_epoch(&self, server: &ServerUrl) {
        let mut epochs = lock(&self.forgot_epoch);
        let entry = epochs.entry(server.as_str().to_owned()).or_insert(0);
        *entry = entry.wrapping_add(1);
    }

    pub(crate) fn commit_pairing_and_auth(
        &self,
        data_dir: &std::path::Path,
        server: &ServerUrl,
        record: &Pairing,
        authorization: &mut Authorization,
        persist_server_url: bool,
    ) -> Result<(), HqError> {
        self.commit_pairing_and_auth_classified(
            data_dir,
            server,
            record,
            authorization,
            persist_server_url,
            None,
        )
        .map_err(CommitError::into_error)
    }

    pub(crate) fn commit_pairing_and_auth_classified(
        &self,
        data_dir: &std::path::Path,
        server: &ServerUrl,
        record: &Pairing,
        authorization: &mut Authorization,
        persist_server_url: bool,
        known_prev_raw: Option<Option<String>>,
    ) -> Result<(), CommitError> {
        let key = keychain_key(server);
        let prev_raw = match known_prev_raw {
            Some(prev) => prev,
            None => self
                .platform
                .keychain_get(&key)
                .map_err(|e| CommitError::Retryable(e.into()))?,
        };
        if !self.may_work_now() {
            return Err(CommitError::Locked);
        }
        let prev_actor = match &prev_raw {
            Some(stored) => Some(
                serde_json::from_str::<Pairing>(stored)
                    .map_err(|e| CommitError::Permanent(sentence(e)))?
                    .actor_id,
            ),
            None => None,
        };
        let prev_auth_raw = Authorization::read_raw(data_dir, server).map_err(|error| {
            classify_state_io_error(
                error,
                "keeper could not read saved authorization before pairing",
            )
        })?;
        let reset = self.drain_rejoining_before_auth_save_classified(
            data_dir,
            server,
            &record.actor_id,
            prev_actor.as_deref(),
            authorization,
        )?;
        let stored =
            serde_json::to_string(record).map_err(|e| CommitError::Permanent(sentence(e)))?;
        if !self.may_work_now() {
            if let Some(reset) = reset {
                reset.rollback_memory_only(self, server);
            }
            return Err(CommitError::Locked);
        }
        if let Err(error) = self.platform.keychain_set(&key, &stored) {
            if let Some(reset) = reset {
                reset.rollback(self, data_dir, server);
            }
            return Err(CommitError::Retryable(error.into()));
        }
        let saved = match authorization.save(data_dir, server) {
            #[cfg(test)]
            Ok(()) if self.fail_auth_save_after_write.load(Ordering::SeqCst) => Err(
                std::io::Error::other("injected post-rename directory sync failure"),
            ),
            other => other,
        };
        let auth_saved = saved.is_ok();
        let committed: Result<(), HqError> = match saved {
            Err(error) => Err(error.into()),
            Ok(()) if persist_server_url => {
                keeper_core::registry::set_agents_server_url(data_dir, Some(server))
                    .map_err(HqError::from)
            }
            Ok(()) => Ok(()),
        };
        if let Err(error) = committed {
            let keychain_restored = match &prev_raw {
                Some(raw) => self.platform.keychain_set(&key, raw).is_ok(),
                None => self.platform.keychain_delete(&key).is_ok(),
            };
            if keychain_restored {
                let _ = Authorization::restore_raw(data_dir, server, prev_auth_raw.as_deref());
                if let Some(reset) = reset {
                    reset.rollback(self, data_dir, server);
                }
            } else {
                // Keychain still holds the new credential: never restore the
                // previous actor's `authorization.json` or `domains.json`
                // alongside it. If `authorization.save` itself failed, forget
                // `authorization.json` so a restart fails closed (`open: []`);
                // if `authorization.save` succeeded (only server URL save
                // failed), preserve the new actor's saved authorization
                // (Round 15, P1 #6).
                if !auth_saved {
                    let _ = Authorization::forget(data_dir, server);
                }
                if let Some(reset) = reset {
                    reset.commit(self, server);
                }
            }
            return Err(CommitError::Retryable(error));
        }
        if let Some(reset) = reset {
            reset.commit(self, server);
        }
        Ok(())
    }

    /// INV-2 guard shared by re-pairing (`pair_with_code`) and re-enrollment
    /// (`signin::enroll`): runs BEFORE installing the new credential or
    /// overwriting `authorization.json`. Fails closed for BOTH same-actor and
    /// cross-actor pairing on corrupt/unreadable `waiting-stale.json` or
    /// `domains.json`, and refuses `prev_actor == None` whenever `domains.left`
    /// holds any `kept` fallback marker (since remaining on-disk files cannot
    /// prove ownership). On actor switch, fences previous-generation publishers
    /// (`no_answer`/`publish`) and returns a rollback token so post-reset
    /// `keychain_set`/`authorization.save` failures restore the previous actor
    /// completely.
    #[cfg(test)]
    pub(crate) fn drain_rejoining_before_auth_save(
        &self,
        data_dir: &std::path::Path,
        server: &ServerUrl,
        actor_id: &str,
        prev_actor: Option<&str>,
        authorization: &mut Authorization,
    ) -> Result<Option<ActorSwitchReset>, HqError> {
        self.drain_rejoining_before_auth_save_classified(
            data_dir,
            server,
            actor_id,
            prev_actor,
            authorization,
        )
        .map_err(CommitError::into_error)
    }

    pub(crate) fn drain_rejoining_before_auth_save_classified(
        &self,
        data_dir: &std::path::Path,
        server: &ServerUrl,
        actor_id: &str,
        prev_actor: Option<&str>,
        authorization: &mut Authorization,
    ) -> Result<Option<ActorSwitchReset>, CommitError> {
        let disk_stale = databases::WaitingStale::load(data_dir, server).map_err(|error| {
            classify_state_io_error(
                error,
                "keeper could not read departure cleanup state before pairing",
            )
        })?;
        let mut prev_kept =
            databases::load_kept_domains_strict(data_dir, server).map_err(|error| {
                classify_state_io_error(
                    error,
                    "keeper could not read saved domain state before pairing",
                )
            })?;
        let (same_server, mem_state) = {
            let inner = lock(&self.inner);
            if inner.server.as_ref() == Some(server) {
                (true, Some(inner.waiting_stale.clone()))
            } else {
                (false, None)
            }
        };
        let mut merged = disk_stale.clone();
        // Migrate all private actor-scoped fallback markers from `domains.json`
        // directly into `merged` (each already carries its exact `actor_id`).
        for entry in &prev_kept.private_stale {
            merged.mark(&entry.database, &entry.actor_id);
        }
        match mem_state {
            Some(WaitingStaleState::Unreadable {
                pending,
                blind_always_listed,
                ..
            }) => {
                // Both `waiting-stale.json` and `domains.json` are readable on
                // disk right now; merge any departures and blind windows
                // recorded in memory while unreadable so none are lost across
                // pairing.
                for entry in pending {
                    merged.mark(&entry.database, &entry.actor_id);
                }
                if let Some(always) = blind_always_listed {
                    let Some(blind_actor) = prev_actor else {
                        return Err(CommitError::Permanent(HqError::Sentence(
                            "keeper could not determine which account owns drives omitted while unreadable; resolve or forget this server first."
                                .to_owned(),
                        )));
                    };
                    merged.record_blind_window(blind_actor, &always);
                }
            }
            Some(WaitingStaleState::Loaded(mem_ws)) => {
                for entry in mem_ws.entries {
                    merged.mark(&entry.database, &entry.actor_id);
                }
                for entry in mem_ws.unopened {
                    merged.mark_unopened(&entry.database, &entry.actor_id);
                }
                for window in mem_ws.blind_windows {
                    merged.record_blind_window(&window.actor_id, &window.always_listed);
                }
            }
            None => {}
        }
        // Expand every unresolved blind discovery window on `server` using
        // `held_strict` (failing closed if `server_dir` or any `<db>` dir is
        // still inaccessible) so concrete stale entries are drained/persisted
        // before authorizing or resetting `domains.json`.
        let pending_windows = merged.blind_windows.clone();
        for window in &pending_windows {
            let disk_held =
                databases::held_strict(data_dir, server, &window.actor_id).map_err(|error| {
                    classify_state_io_error(
                        error,
                        "keeper could not inspect held copies before pairing",
                    )
                })?;
            for name in disk_held {
                if !window.always_listed.contains(&name) {
                    merged.mark(&name, &window.actor_id);
                }
            }
            merged.clear_blind_window(&window.actor_id);
        }
        let same_actor = prev_actor == Some(actor_id);
        if !same_actor {
            for left in &prev_kept.view.left {
                if !left.kept {
                    continue;
                }
                if let Some(other_actor) = prev_actor {
                    // Known previous actor: migrate their fallback `domains.left`
                    // markers into `waiting-stale.json` before resetting `domains.json`.
                    merged.mark(&left.name, other_actor);
                    if left.unopened {
                        merged.mark_unopened(&left.name, other_actor);
                    }
                } else {
                    // Unknown previous actor (e.g., keychain cleared externally):
                    // `domains.left` does not record which account owns the kept
                    // marker, and remaining on-disk files cannot prove ownership
                    // (the previous actor's replica may already have been
                    // deleted before a sidecar failed). Always fail closed
                    // without deleting any actor's waiting documents or erasing
                    // `domains.json`.
                    return Err(CommitError::Permanent(HqError::Sentence(format!(
                        "keeper could not determine which account owns kept departed drive `{}` before pairing; resolve or forget this server first.",
                        left.name
                    ))));
                }
            }
        }

        // Re-check protected-store admission after all pure reads and BEFORE
        // performing any filesystem mutations (`drop_waiting_under`,
        // `waiting-stale.json`, `domains.json`) (Round 15, P1 #5).
        if !self.may_work_now() {
            return Err(CommitError::Locked);
        }

        let to_drain: Vec<String> = authorization
            .open
            .iter()
            .filter(|name| {
                merged.is_stale(name, actor_id) || (same_actor && prev_kept.view.is_kept(name))
            })
            .cloned()
            .collect();
        let mut cleared = Vec::new();
        let mut deferred = Vec::new();
        for name in &to_drain {
            let waiting = databases::settings_waiting(data_dir, server, name, actor_id);
            let outcome = {
                let _one = lock(&self.publishing);
                keeper_settings::publish::drop_waiting_under(data_dir, &waiting)
            };
            match outcome {
                Ok(()) => cleared.push(name.clone()),
                Err(error) => {
                    tracing::warn!(
                        %error,
                        database = %name,
                        "stale waiting settings could not be deleted before re-authorization; deferring domain"
                    );
                    deferred.push(name.clone());
                }
            }
        }
        let mut updated = merged;
        for name in &cleared {
            updated.clear(name, actor_id);
        }
        let added_markers = updated
            .entries
            .iter()
            .any(|entry| !disk_stale.entries.contains(entry))
            || updated.blind_windows != disk_stale.blind_windows;
        let mut stale_persisted = true;
        if updated != disk_stale {
            match updated.save(data_dir, server) {
                Ok(()) => {
                    if same_server {
                        let mut inner = lock(&self.inner);
                        if inner.server.as_ref() == Some(server) {
                            match &mut inner.waiting_stale {
                                WaitingStaleState::Unreadable {
                                    pending,
                                    blind_always_listed,
                                    ..
                                } => {
                                    // `updated` already persisted `pending` and
                                    // blind-window markers to disk, but keep
                                    // `Unreadable` until `restart()` or
                                    // `apply_discovery` runs full recovery so
                                    // rollback on a failed pairing can never
                                    // bypass recovery or expose an empty
                                    // domains fallback.
                                    pending.clear();
                                    *blind_always_listed = None;
                                }
                                WaitingStaleState::Loaded(_) => {
                                    inner.waiting_stale = WaitingStaleState::Loaded(updated);
                                }
                            }
                        }
                    }
                }
                Err(error) => {
                    tracing::warn!(
                        %error,
                        "updated waiting-stale.json could not be saved before re-authorization; deferring cleared domains"
                    );
                    stale_persisted = false;
                    deferred.extend(cleared.iter().cloned());
                    cleared.clear();
                }
            }
        }
        if !stale_persisted && added_markers {
            return Err(CommitError::Retryable(HqError::Sentence(
                "keeper could not save pending departure cleanup state before pairing.".to_owned(),
            )));
        }
        let mut reset_guard = None;
        if !same_actor
            && (!prev_kept.view.left.is_empty()
                || !prev_kept.view.domains.is_empty()
                || !prev_kept.private_stale.is_empty()
                || !prev_kept.withdrawal_doubt.is_empty()
                || !prev_kept.self_left.is_empty())
        {
            // Switching actors on the same server: require both migrated
            // `waiting-stale.json` AND fenced `domains.json` reset to succeed
            // BEFORE installing the new credential. Keep the pre-reset snapshot
            // so a subsequent `keychain_set` or `authorization.save` failure
            // restores the previous actor completely.
            if !stale_persisted {
                return Err(CommitError::Retryable(HqError::Sentence(
                    "keeper could not save departure cleanup state before switching accounts."
                        .to_owned(),
                )));
            }
            let mut kept_guard = lock(&self.domains_kept);
            let reset = databases::KeptDomains::default();
            let prev_gen = if same_server {
                let mut inner = lock(&self.inner);
                if inner.server.as_ref() == Some(server) {
                    let prev_gen = inner.generation;
                    inner.generation += 1;
                    inner.actor_switch_fenced = true;
                    Some(prev_gen)
                } else {
                    None
                }
            } else {
                None
            };
            let reset_saved = match databases::save_kept_domains(data_dir, server, &reset) {
                #[cfg(test)]
                Ok(()) if self.fail_domains_reset_after_write.load(Ordering::SeqCst) => Err(
                    std::io::Error::other("injected post-rename domains sync failure"),
                ),
                other => other,
            };
            if let Err(error) = reset_saved {
                // Restore `prev_kept` on disk in case `save_kept_domains`
                // failed after renaming `domains.json.new -> domains.json`
                // (e.g. post-rename `sync_server_dir` failure), and invalidate
                // the cache if restoration cannot be confirmed.
                let restored_disk =
                    databases::save_kept_domains(data_dir, server, &prev_kept).is_ok();
                if let Some(prev_gen) = prev_gen {
                    let mut inner = lock(&self.inner);
                    if inner.server.as_ref() == Some(server) {
                        inner.actor_switch_fenced = false;
                        inner.generation = prev_gen;
                    }
                }
                if same_server {
                    *kept_guard = restored_disk.then_some(prev_kept);
                }
                return Err(CommitError::Retryable(HqError::Sentence(format!(
                    "keeper could not reset server domains before switching accounts: {error}"
                ))));
            }
            if same_server {
                *kept_guard = Some(reset);
            }
            reset_guard = Some(ActorSwitchReset {
                prev_disk_domains: prev_kept,
                prev_gen,
                same_server,
            });
        } else if same_actor && !cleared.is_empty() {
            let had_left = prev_kept
                .view
                .left
                .iter()
                .any(|left| cleared.iter().any(|c| c == &left.name))
                || prev_kept.private_stale.iter().any(|entry| {
                    entry.actor_id == actor_id && cleared.iter().any(|c| c == &entry.database)
                });
            if had_left {
                let mut kept_guard = lock(&self.domains_kept);
                prev_kept
                    .view
                    .left
                    .retain(|left| !cleared.iter().any(|c| c == &left.name));
                prev_kept.private_stale.retain(|entry| {
                    !(entry.actor_id == actor_id && cleared.iter().any(|c| c == &entry.database))
                });
                match databases::save_kept_domains(data_dir, server, &prev_kept) {
                    Ok(()) => {
                        if same_server {
                            *kept_guard = Some(prev_kept);
                        }
                    }
                    Err(error) => {
                        tracing::warn!(
                            %error,
                            "updated domains.json could not be saved before re-authorization; deferring cleared domains"
                        );
                        deferred.extend(cleared);
                    }
                }
            }
        }
        // Exclude BOTH deferred drains AND any listed domain whose server/db
        // directory, replica file, files state, or sidecars are symlinked or
        // unreadable so neither `pair_redeem` nor `signin::keep_enrolled` can
        // persist unsafe domains into `authorization.json`.
        authorization.open.retain(|open| {
            !deferred.contains(open)
                && databases::is_safe_replica_path(data_dir, server, open, actor_id)
        });
        Ok(reset_guard)
    }
}

/// Classify strict state-file I/O errors so corrupt JSON and symlink refusals
/// (`ErrorKind::InvalidData`) retire cleanly as permanent errors while
/// transient OS/resource failures (`Interrupted`, `PermissionDenied`, `EMFILE`,
/// etc.) retain the issued credential for retry (Round 14, P1 #4).
fn classify_state_io_error(error: std::io::Error, context: &str) -> CommitError {
    let message = HqError::Sentence(format!("{context}: {error}"));
    if error.kind() == std::io::ErrorKind::InvalidData {
        CommitError::Permanent(message)
    } else {
        CommitError::Retryable(message)
    }
}

/// Error classification from [`Hq::commit_pairing_and_auth_classified`] so
/// deferred credential reconciliation retries transient failures, defers on
/// mid-flight protected-store lock, and retires non-recoverable state/ownership
/// errors instead of blocking unrelated servers (Round 13-15).
pub(crate) enum CommitError {
    Locked,
    Retryable(HqError),
    Permanent(HqError),
}

impl CommitError {
    fn into_error(self) -> HqError {
        match self {
            CommitError::Locked => {
                HqError::Sentence("this device's protected store is locked".to_owned())
            }
            CommitError::Retryable(error) | CommitError::Permanent(error) => error,
        }
    }
}

/// Rollback/commit handle for a fenced actor-switch `domains.json` reset so
/// failures in subsequent `keychain_set`, `authorization.save`, or
/// `set_agents_server_url` leave the previous actor's live state, watch
/// channels, generation, and `domains.json` intact without ever exposing a
/// temporary empty domains view.
pub(crate) struct ActorSwitchReset {
    prev_disk_domains: databases::KeptDomains,
    prev_gen: Option<u64>,
    same_server: bool,
}

impl ActorSwitchReset {
    fn commit(self, hq: &Hq, server: &ServerUrl) {
        if self.same_server {
            let mut inner = lock(&hq.inner);
            if inner.server.as_ref() == Some(server) {
                if let Some((_, abort)) = inner.discovery_wait.take() {
                    abort.abort();
                }
            }
        }
    }

    /// Release only the in-memory actor-switch fence without touching disk
    /// when the protected store locks before `keychain_set` (Round 15, P1 #5).
    fn rollback_memory_only(self, hq: &Hq, server: &ServerUrl) {
        let mut kept_guard = lock(&hq.domains_kept);
        if let Some(prev_gen) = self.prev_gen {
            let mut inner = lock(&hq.inner);
            if inner.server.as_ref() == Some(server) {
                inner.actor_switch_fenced = false;
                inner.generation = prev_gen;
                if inner.discovery_wait.is_none() && inner.needs_rediscovery() {
                    let wait = hq.rediscovery();
                    hq.schedule_discovery(&mut inner, wait);
                }
            }
        }
        if self.same_server {
            *kept_guard = None;
        }
    }

    fn rollback(self, hq: &Hq, data_dir: &std::path::Path, server: &ServerUrl) {
        let mut kept_guard = lock(&hq.domains_kept);
        let restored_disk =
            databases::save_kept_domains(data_dir, server, &self.prev_disk_domains).is_ok();
        if let Some(prev_gen) = self.prev_gen {
            let mut inner = lock(&hq.inner);
            if inner.server.as_ref() == Some(server) {
                inner.actor_switch_fenced = false;
                inner.generation = prev_gen;
                if inner.discovery_wait.is_none() && inner.needs_rediscovery() {
                    let wait = hq.rediscovery();
                    hq.schedule_discovery(&mut inner, wait);
                }
            }
        }
        if self.same_server {
            *kept_guard = restored_disk.then_some(self.prev_disk_domains);
        }
    }
}

/// Drain every `<database>/<actor>.settings/` directory under `server_dir`
/// through [`keeper_settings::publish::drop_waiting_under`] (anchored at
/// `data_dir`) before removing the server's directory tree, so sealed, corrupt,
/// unreadable, or symlink-redirected waiting documents fail closed instead of
/// being deleted by `remove_dir_all`.
fn drop_server_waiting_settings(
    data_dir: &std::path::Path,
    server_dir: &std::path::Path,
) -> std::io::Result<()> {
    let rel = server_dir.strip_prefix(data_dir).map_err(|_| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "server directory lies outside data directory",
        )
    })?;
    let mut cur = data_dir.to_path_buf();
    for comp in rel.components() {
        let std::path::Component::Normal(part) = comp else {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "server directory path contains non-normal component",
            ));
        };
        cur.push(part);
        match std::fs::symlink_metadata(&cur) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error),
            Ok(meta) if meta.file_type().is_symlink() => {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "refusing to forget through a symbolic link under data directory",
                ));
            }
            Ok(meta) if !meta.is_dir() => {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "server directory ancestor is not a directory",
                ));
            }
            Ok(_) => {}
        }
    }
    #[cfg(unix)]
    {
        use keeper_ports::sealed::{open_folder, LinkedFolder};
        // Never follow a symlinked server root during `forget()` so waiting
        // documents outside `<data_dir>` cannot be deleted through a link.
        if open_folder(server_dir, LinkedFolder::Refused)?.is_none() {
            return Ok(());
        }
    }
    #[cfg(not(unix))]
    {
        let _ = std::fs::read_dir(server_dir)?;
    }
    for db_entry in std::fs::read_dir(server_dir)? {
        let db_entry = db_entry?;
        let db_path = db_entry.path();
        let db_meta = std::fs::symlink_metadata(&db_path)?;
        if db_meta.file_type().is_symlink() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "server database directory is a symbolic link",
            ));
        }
        if !db_meta.is_dir() {
            continue;
        }
        for sub_entry in std::fs::read_dir(&db_path)? {
            let sub_entry = sub_entry?;
            let sub_path = sub_entry.path();
            if sub_entry
                .file_name()
                .to_str()
                .is_some_and(|name| name.to_ascii_lowercase().ends_with(".settings"))
            {
                keeper_settings::publish::drop_waiting_under(data_dir, &sub_path)
                    .map_err(std::io::Error::other)?;
            }
        }
    }
    Ok(())
}

/// The person's devices from every replica's `clients` rows.
fn devices(replicas: &[Arc<dyn Replica>], actor: &str, me: &str) -> Vec<HqDeviceVm> {
    let mut devices: Vec<HqDeviceVm> = Vec::new();
    for replica in replicas {
        let rows = match replica.query(
            "SELECT id, name, created_at_ms, revoked_at_ms FROM clients \
             WHERE actor_id = ?1 AND kind = 'device' ORDER BY created_at_ms, id",
            &[Value::from(actor)],
        ) {
            Ok(rows) => rows,
            Err(error) => {
                tracing::debug!(%error, "an agents replica's directory could not be read");
                continue;
            }
        };
        for row in rows {
            let Some(id) = row.get("id").and_then(Value::as_str) else {
                continue;
            };
            let revoked = row.get("revoked_at_ms").is_some_and(|v| !v.is_null());
            if let Some(known) = devices.iter_mut().find(|d| d.client_id == id) {
                known.revoked |= revoked;
                continue;
            }
            devices.push(HqDeviceVm {
                client_id: id.to_owned(),
                name: row
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or(id)
                    .to_owned(),
                added_at_ms: row.get("created_at_ms").and_then(Value::as_i64),
                this_device: id == me,
                revoked,
                sharing: HqSharing::default(),
                figures: None,
            });
        }
    }
    devices
}

#[cfg(test)]
mod signin_tests;
#[cfg(test)]
mod tests;
#[cfg(test)]
mod window_tests;
