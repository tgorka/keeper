//! The replica port: what keeper-core and its callers use to read and write
//! one database's local replica. Its one adapter is `keeper-replica`; a
//! replacement client would be a second adapter, and nothing above this file
//! names `syncular_client`.
//!
//! Reads answer from the replica file on the caller's thread and never wait
//! on the network. Everything else is handed to the replica's owner thread
//! and waits for it, which can be behind a round bounded by the transport's
//! request timeout; an async caller runs those on `spawn_blocking`.
//!
//! Beside the port: [`Source`], one database a device holds and who it is
//! in it, and [`server`], the agents server's address grammar every
//! replica path and request reads the same way. And [`companion`], the
//! port between keeper's companion module and the person's own
//! coding-agent server (CO/AD-3). And [`written`], how the files side has the
//! graph take the mark of a person's own writing off a file (D-59). And [`outside`],
//! which files of a drive are the text from outside of another (D-95).

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use serde_json::{Map, Value};
use tokio::sync::watch;

pub mod companion;
pub mod layout;
pub mod outside;
pub mod sealed;
pub mod server;
pub mod transfer;
pub mod written;

pub use transfer::{StoreOrigin, StoreSlot};

/// Rows a query read, and the window units not complete when it read them.
pub type Covered = (Vec<Map<String, Value>>, Vec<String>);

/// Rows a query read, and the revision of the replica file at the same snapshot.
pub type RowsAt = (Vec<Map<String, Value>>, Option<String>);

/// One write to one row.
#[derive(Debug, Clone, PartialEq)]
pub enum RowOp {
    /// Insert or replace the row `values["id"]`.
    Upsert {
        table: String,
        values: Map<String, Value>,
        base_version: Option<i64>,
    },
    /// Change only the named columns of the row `values["id"]`.
    Patch {
        table: String,
        values: Map<String, Value>,
        base_version: Option<i64>,
    },
    /// Delete the row.
    Delete {
        table: String,
        row_id: String,
        base_version: Option<i64>,
    },
}

/// A unit (SPEC §4.1): one value per scope variable. It covers every table
/// that declares all of its variables; its id is derived from the map.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unit {
    pub scopes: BTreeMap<String, String>,
}

impl Unit {
    /// The unit of one variable's one value.
    pub fn of(variable: &str, value: &str) -> Unit {
        Unit {
            scopes: BTreeMap::from([(variable.to_owned(), value.to_owned())]),
        }
    }
}

/// A window's base (SPEC §4.8): one unit per value of `variable`, each with
/// `fixed_scopes` beside it. A base names no table: each unit covers every
/// table declaring its variables.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowBase {
    pub variable: String,
    pub fixed_scopes: BTreeMap<String, String>,
}

impl WindowBase {
    /// The base along `variable` alone.
    pub fn along(variable: &str) -> WindowBase {
        WindowBase {
            variable: variable.to_owned(),
            fixed_scopes: BTreeMap::new(),
        }
    }

    /// The unit of `value` in this window.
    pub fn unit(&self, value: &str) -> Unit {
        let mut scopes = self.fixed_scopes.clone();
        scopes.insert(self.variable.clone(), value.to_owned());
        Unit { scopes }
    }
}

/// The units a window holds, and those whose first pull has not completed —
/// whose rows may be missing and must not be drawn as complete.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct WindowState {
    pub units: Vec<String>,
    pub pending: Vec<String>,
}

/// A peer present on a scope key.
#[derive(Debug, Clone, PartialEq)]
pub struct Peer {
    pub actor_id: String,
    pub client_id: String,
    pub doc: Value,
}

/// Where a replica syncs to. `None` is a replica on this device alone: its
/// writes wait in its outbox and it makes no request.
#[derive(Clone)]
pub struct Link {
    /// The database's mount: `<server>/<database>`. Every request the replica
    /// makes, blob capabilities included, goes to this origin or nowhere.
    pub base_url: String,
    /// The device's bearer token. Never logged, never in a view model.
    pub token: String,
    /// The object store the server last announced for this database
    /// (story 115.3): a presigned blob URL is fetched only there or on the
    /// server's own origin. Discovery updates it in place.
    pub store: StoreSlot,
}

impl std::fmt::Debug for Link {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Link")
            .field("base_url", &self.base_url)
            .field("token", &"<redacted>")
            .finish()
    }
}

/// What to open.
#[derive(Debug, Clone)]
pub struct ReplicaSpec {
    /// The database's name, for logs and status.
    pub database: String,
    /// The replica file. Its directory exists.
    pub path: PathBuf,
    /// The client id the token was issued to; `None` for a replica on this
    /// device alone, which keeps the id it minted the first time.
    pub client_id: Option<String>,
    pub link: Option<Link>,
    /// Units the replica holds from its first round, registered before the
    /// owner touches the network.
    pub units: Vec<Unit>,
    /// A presence key one of those units registers (`dir:<database>`)
    /// whose peers already present the replica asks after on every new
    /// socket: [`ReplicaState::presence_known`].
    pub watch_presence: Option<String>,
}

/// How a replica's connection stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkState {
    /// No link: everything stays on this device.
    Local,
    /// The first round or the socket is under way.
    Connecting,
    /// The last round succeeded and the socket is open.
    Connected,
    /// The last round could not reach the server; it is retried with backoff.
    Offline,
    /// The server refused this device's credential. The replica's network is
    /// closed for good; only a new replica opens it again.
    Refused,
    /// Closed: the owner has stopped or is stopping.
    Closed,
}

/// Whether the rows of a replica are all that its server has told it of.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Arrears {
    /// The server is known to have more, or rows of one change of it are here
    /// and others of the next not yet: a mark that hides a note may be among
    /// what is missing. A server that cannot be reached is no sign of it.
    pub behind: bool,
    /// The server was not heard yet since this replica was opened, so nobody
    /// knows whether it has more. That is worth a moment's wait, and no more: a
    /// server that does not answer is one that cannot be reached.
    pub asking: bool,
    /// Another number once rows of one change may have been readable before those
    /// of the next, or something was lost: what was read across it is not of one
    /// moment. A live change with commits also advances it while its rows are
    /// being applied.
    pub turn: u64,
}

/// The scope variable of a domain's graph, by whose unit the marks come that say what
/// is private in it. What a drive lacks hides itself: a node whose file is not here is
/// told to nobody.
pub const MARKED_BY: &str = "kg_graph";
/// A replica's state, as its owner last published it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ReplicaState {
    pub link: LinkState,
    /// Commits written here that the server has not acknowledged.
    pub outbox: usize,
    /// Bumped whenever the replica's `clients` rows change.
    pub directory: u64,
    /// Bumped whenever any row (other than a `claims`-only heartbeat) or
    /// window of the replica changes, locally or from the server: what a view
    /// over its rows reads again on.
    pub rows: u64,
    /// Bumped whenever `claims` rows change (including routine lease renewals
    /// that touch no other table). Routed to open session views without waking
    /// file, graph, search or job scans.
    pub claims: u64,
    /// Bumped on every socket text frame, a presence fanout among them. A
    /// closing socket changes `link` instead, which is published anyway.
    pub presence: u64,
    /// The peers already present on [`ReplicaSpec::watch_presence`] have
    /// reached this replica over the current socket. A connected socket says
    /// nothing of them yet: until this is true an empty
    /// [`Replica::presence`] there is not "nobody is present". False while
    /// the socket is down; every new socket starts false.
    pub presence_known: bool,
}

/// What the server said when it refused a commit or an operation: its stable
/// code (`hq.v8.not_reader`, `operation.forbidden`, …), matched exactly, and
/// its message — which the server may leave equal to the code, and which
/// for `remove_member` carries the reason (`hq.remove_member.not_owner`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Rejection {
    pub code: String,
    pub message: String,
}

impl Rejection {
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Rejection {
        Rejection {
            code: code.into(),
            message: message.into(),
        }
    }
}

impl std::fmt::Display for Rejection {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.message.is_empty() || self.message == self.code {
            f.write_str(&self.code)
        } else {
            write!(f, "{}: {}", self.code, self.message)
        }
    }
}

/// keeper's own code for a commit another device's change beat: the server
/// kept theirs (a conflict outcome carries no code of its own).
pub const CONFLICT: &str = "keeper.conflict";

/// What became of a commit written here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Delivery {
    /// Still in the outbox.
    Pending,
    /// The server took it.
    Applied,
    /// The server refused it ([`CONFLICT`] when another device's change
    /// came first).
    Refused(Rejection),
    /// Not known here (never written, or its outcome was pruned).
    Unknown,
}

/// A commit written here that the server refused, its refusal still
/// standing: nothing written since has set it aside.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Refusal {
    pub commit_id: String,
    pub rejection: Rejection,
}

/// What this replica still owes the server, or was refused, for one row —
/// read from the replica file (its outbox and its outcome journal), so it
/// outlives a restart.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct RowWrites {
    /// The commits writing the row that wait in the outbox, oldest first.
    pub pending: Vec<String>,
    /// The standing refusals of commits that wrote it, newest first.
    pub refused: Vec<Refusal>,
}

/// A row as the server last sent it, and what was written over it here since.
/// The row a query answers has both in one: each value written here in place of
/// the server's, also where the server merges the two, as it does a Yjs
/// document. Such a value alone is not the row's.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct ServedRow {
    /// The server's values; bytes as `{"$bytes": hex}`.
    pub values: Map<String, Value>,
    pub version: Option<i64>,
    /// The commit and the values of each write that has not come back with the
    /// row, oldest first. One that comes back at this moment may be in both.
    pub waiting: Vec<(String, Map<String, Value>)>,
}

/// A commit written here that the server refused, its refusal still
/// standing, with every row it wrote (`table`, the values written) as the
/// replica's outcome journal keeps them — the rows themselves are gone from
/// the replica once the refusal arrives.
#[derive(Debug, Clone, PartialEq)]
pub struct RefusedCommit {
    pub commit_id: String,
    pub rejection: Rejection,
    pub rows: Vec<(String, Map<String, Value>)>,
}

/// A blob's bytes, staged with the commit that references them
/// ([`Replica::commit_with_blobs`]).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BlobBody {
    /// Its content address, `sha256:<hex>`.
    pub id: String,
    pub bytes: Vec<u8>,
    pub media_type: Option<String>,
}

/// The server's refusal of a blob's upload (`blob.too_large`,
/// `blob.hash_mismatch`), tied to one commit written here that references
/// the blob. The replica resolved it when it arrived: the blob is no longer
/// staged or pinned for that commit, so the rounds behind it go on, and the
/// commit goes to the server without its body, which refuses it — its rows
/// then come back through the outcome journal ([`Replica::refused_commits`]).
/// Kept beside the replica, so it outlives a restart.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UploadRefusal {
    pub commit_id: String,
    pub blob_id: String,
    pub rejection: Rejection,
    /// The ids of the commit's rows that reference the blob.
    pub refused_rows: Vec<String>,
    /// The ids of every row the commit writes.
    pub commit_rows: Vec<String>,
}

/// What the server answered a registered command that it did not refuse: a
/// transport acknowledgement, never an application acceptance. `commit_seq`
/// is the commit the command landed as, a visibility bound for its writes
/// (absent when it wrote nothing); a `cached` answer replays the first
/// answer to the same `request_id`, its `commit_seq` included. A caller whose
/// command records its own outcome (a graph command's scoped receipt) reads
/// that outcome before it reports the change as accepted.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandResult {
    pub request_id: String,
    pub commit_seq: Option<i64>,
    pub cached: bool,
}

/// Why a replica call failed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum ReplicaError {
    /// The client refused the call; its code and message.
    #[error("{0}")]
    Client(String),
    /// The server answered a command and made no change: its code, its
    /// message, and its word (`retryable`) whether the same command may
    /// succeed later. A definite outcome.
    #[error("{code}: {message}")]
    Remote {
        code: String,
        message: String,
        retryable: bool,
    },
    /// The server ran a command and answered it with a rejected result
    /// (`status: "rejected"`): the commit it built was refused, so the
    /// command made no change and this request will not make one. Its
    /// result's code (`operation.rejected` when it named none) and message.
    /// Unlike [`ReplicaError::Remote`], which may also refuse a command
    /// before it runs, this is always the command's own definite outcome.
    #[error("{code}: {message}")]
    Rejected { code: String, message: String },
    /// A command or query was sent and no answer keeper can trust came back
    /// — the connection failed, or (a command's) answer said nothing about
    /// the command (unreadable, another HTTP status, a redirect) — so
    /// whether the server made a command is not known. Asking again under
    /// the same request id answers it (the server replays a request it
    /// applied). For a query it is the only failure that means the server
    /// could not be reached, and only when nothing came back: whatever the
    /// server answered (`401`/`403` is [`ReplicaError::Remote`]; anything
    /// else unusable is [`ReplicaError::Client`]) is never it. `retryable` is
    /// only the client's word on asking again now: `false` (an answer keeper
    /// could not read) means something must change first, never that the
    /// command was refused.
    #[error("{code}: {message}")]
    Unheard {
        code: String,
        message: String,
        retryable: bool,
    },
    /// A network call on a replica that does not sync (local, refused or
    /// closed).
    #[error("this database is not syncing on this device")]
    NotSyncing,
    /// The owner thread is gone (the replica was closed).
    #[error("this database's replica is closed")]
    Closed,
}

/// The code a remote operation the server refused with HTTP `401`/`403`
/// carries (the server refused this credential before the operation ran);
/// the transport's own code (`transport.failed`) would hide that.
pub const CREDENTIAL_REFUSED: &str = "sync.credential_refused";

/// The code a byte grant for a labelled entry (one whose
/// `files_entry_sources` is not empty, ruling 56) carries when the server
/// refuses it to a reader with no label: the entry is left out, and the
/// credential is not in question.
pub const LABELLED: &str = "files.labelled";

/// What a failed remote call says, read by the server's stable names: the
/// one classifier every reader of a remote answer uses (the read path's
/// keeper-graph query errors and, from 112.1, a request's pending
/// cause). keeper-hq names a graph refusal by its code or, under
/// `operation.forbidden`, by its message.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErrorClass {
    /// The server refused this device's credential: `401`/`403`
    /// ([`CREDENTIAL_REFUSED`]) or the client's own `sync.auth_required`.
    /// No scope was revoked: fresh authority (a re-attested credential)
    /// restores it.
    Credential,
    /// The server revoked the caller's scope: `sync.forbidden`,
    /// `sync.scope_revoked`.
    Revoked,
    /// The server refused the caller's graph authority for this call:
    /// `forbidden`, `context_revoked`, `source_audience`, `label_unknown`,
    /// or an `operation.forbidden` whose message it does not name (fail
    /// closed).
    Forbidden,
    /// The graph is switched off (`graph_unavailable`), or the server lacks
    /// the operation (`operation.unknown`, a deploy's version skew).
    Unavailable,
    /// The server cannot say what became of a command (`outcome_unresolved`).
    Unresolved,
    /// The agent context the call names ended or was unbound
    /// (`context_expired`, `context_closed`, `context_invalid`,
    /// `parent_unavailable`, `context_unbound`): re-admit, never a refusal.
    ContextEnded,
    /// The server refused this request as it is, saying nothing of the
    /// caller: an invalid request or client id, an answer or change over
    /// its limit, an unsupported contract version.
    Invalid,
    /// The server answered with a failure that says nothing of the caller:
    /// a failed handler or query, an internal or storage error, anything
    /// it calls retryable, any code keeper does not name.
    Transient,
    /// Not the server's answer: unheard, local, closed, unreadable.
    Unanswered,
}

/// The codes that refuse this device's credential.
const CREDENTIAL: [&str; 2] = [CREDENTIAL_REFUSED, "sync.auth_required"];

/// The codes that revoke the caller's scope.
const REVOKING: [&str; 2] = ["sync.forbidden", "sync.scope_revoked"];

/// The names that refuse the caller's graph authority.
const AUTHORITY_REFUSALS: [&str; 4] = [
    "forbidden",
    "context_revoked",
    "source_audience",
    "label_unknown",
];

/// The names of an agent context that ended or was unbound.
pub const CONTEXT_ENDED: [&str; 5] = [
    "context_expired",
    "context_closed",
    "context_invalid",
    "parent_unavailable",
    "context_unbound",
];

/// The names that refuse one request as it is.
const INVALID: [&str; 7] = [
    "operation.invalid_request",
    "operation.result_too_large",
    "result_too_large",
    "change_limit",
    "unsupported_version",
    "sync.invalid_client_id",
    "invalid_request",
];

impl ReplicaError {
    /// This failure's [`ErrorClass`]. Names are matched exactly, as the
    /// code or the message; precedence runs from the credential down, so a
    /// named ending or limit under `operation.forbidden` is never read as a
    /// refusal, while an `operation.forbidden` message keeper does not name
    /// is one (fail closed). An unknown code is transient.
    #[must_use]
    pub fn class(&self) -> ErrorClass {
        let (code, message) = match self {
            Self::Remote { code, message, .. } | Self::Rejected { code, message } => {
                (code.as_str(), message.as_str())
            }
            _ => return ErrorClass::Unanswered,
        };
        let named = |name: &&str| code == *name || message == *name;
        if CREDENTIAL.contains(&code) {
            ErrorClass::Credential
        } else if REVOKING.contains(&code) {
            ErrorClass::Revoked
        } else if named(&"graph_unavailable") || code == "operation.unknown" {
            ErrorClass::Unavailable
        } else if named(&"outcome_unresolved") {
            ErrorClass::Unresolved
        } else if CONTEXT_ENDED.iter().any(named) {
            ErrorClass::ContextEnded
        } else if INVALID.iter().any(named) {
            ErrorClass::Invalid
        } else if code == "operation.forbidden" || AUTHORITY_REFUSALS.iter().any(named) {
            ErrorClass::Forbidden
        } else {
            ErrorClass::Transient
        }
    }
}

/// One database's local replica.
pub trait Replica: Send + Sync {
    /// Commit `ops` locally, in one commit, into the outbox; its id.
    fn mutate(&self, ops: Vec<RowOp>) -> Result<String, ReplicaError>;
    /// Read the replica. Answers from the file, never from the network.
    fn query(&self, sql: &str, params: &[Value]) -> Result<Vec<Map<String, Value>>, ReplicaError>;
    /// [`Replica::query`], and the revision of the file the rows were read at,
    /// from the same snapshot: it rises with every change of the file. `None`
    /// from a replica that does not tell.
    fn query_at(&self, sql: &str, params: &[Value]) -> Result<RowsAt, ReplicaError> {
        Ok((self.query(sql, params)?, None))
    }
    /// Monotonic generations `(kg_gen, files_gen)` for the local replica's
    /// knowledge-graph tables (`kg_nodes`, `kg_edges`, `kg_tags`,
    /// `kg_node_tags`, `kg_file_refs`, `kg_contents`) and files tables
    /// (`files_entries`, `files_head`). Returns `None` while a SQLite write
    /// commit or change-batch absorption is in flight, or from a replica that
    /// does not track per-table generations.
    fn graph_table_generations(&self) -> Option<(u64, u64)> {
        None
    }
    /// Whether `change`, which is in no row yet, may be told to whoever reads
    /// through this replica: always, but from one that leaves something out of
    /// the domain.
    fn lets_out(&self, _change: &Value) -> Result<bool, ReplicaError> {
        Ok(true)
    }
    /// [`Replica::query`], and which of `units` of the window `base` are
    /// not complete yet (not held, or their first pull not done), read in
    /// the same snapshot.
    fn query_covered(
        &self,
        sql: &str,
        params: &[Value],
        base: &WindowBase,
        units: &[String],
    ) -> Result<Covered, ReplicaError>;
    /// Hold `unit` (registering it again changes nothing; a revoked unit is
    /// asked for afresh).
    fn subscribe(&self, unit: Unit) -> Result<(), ReplicaError>;
    /// Release an explicit subscription on `unit`. When no window base holds
    /// the unit, it leaves the replica's registration list and stops pulling on
    /// subsequent rounds (rows already pulled stay).
    fn unsubscribe(&self, _unit: Unit) -> Result<(), ReplicaError> {
        Ok(())
    }
    /// Set a window's units: units added are subscribed, units removed are
    /// evicted (rows the outbox still holds stay). Persisted with the replica.
    fn set_window(&self, base: &WindowBase, units: &[String]) -> Result<(), ReplicaError>;
    /// A window's units and the ones not complete yet.
    fn window_state(&self, base: &WindowBase) -> Result<WindowState, ReplicaError>;
    /// Publish (or clear, `None`) this client's presence on `scope_key`.
    fn set_presence(&self, scope_key: &str, doc: Option<Value>) -> Result<(), ReplicaError>;
    /// The peers present on `scope_key`.
    fn presence(&self, scope_key: &str) -> Result<Vec<Peer>, ReplicaError>;
    /// Stage `blobs` for upload and commit `ops`, which reference them, as
    /// one step of the replica's owner: no round runs and nothing is
    /// evicted between, so each blob is pinned throughout — staged, then
    /// referenced by the commit until the server has it. When a blob or the
    /// commit fails, what this call staged and nothing else holds is
    /// unstaged again. The commit's id.
    fn commit_with_blobs(
        &self,
        blobs: Vec<BlobBody>,
        ops: Vec<RowOp>,
    ) -> Result<String, ReplicaError>;
    /// [`Replica::commit_with_blobs`], and set the refusals of `earlier` aside
    /// by the new commit in the same step, as [`Replica::mutate_superseding`]
    /// does. A replica that cannot set them aside refuses a non-empty
    /// `earlier` rather than leave a refusal standing beside the commit.
    fn commit_with_blobs_superseding(
        &self,
        blobs: Vec<BlobBody>,
        ops: Vec<RowOp>,
        earlier: Vec<String>,
    ) -> Result<String, ReplicaError> {
        if earlier.is_empty() {
            self.commit_with_blobs(blobs, ops)
        } else {
            Err(ReplicaError::Client(
                "this replica cannot set earlier writes aside by a commit with blobs".to_owned(),
            ))
        }
    }
    /// A blob's bytes, from the cache or, while the replica syncs, its server.
    fn fetch_blob(&self, blob: &str) -> Result<Vec<u8>, ReplicaError>;
    /// A locally cached body only. Must never fetch on a miss.
    fn cached_blob(&self, blob: &str) -> Result<Vec<u8>, ReplicaError>;
    /// What became of the commit `commit_id`. Answers from the file.
    fn delivery(&self, commit_id: &str) -> Result<Delivery, ReplicaError>;
    /// What is owed, or was refused, of the writes made here to `table`'s
    /// row `row_id`, optionally restricted to operations writing `field`.
    /// Answers from the file.
    fn row_writes(
        &self,
        table: &str,
        row_id: &str,
        field: Option<&str>,
    ) -> Result<RowWrites, ReplicaError>;
    /// The commits writing `table`'s row `row_id` that the server took while
    /// the row it made of them has not come back yet, oldest first. A server
    /// takes a patch of any row that has the id, also of one made anew since:
    /// what a patch became, only the row says. A replica that does not know
    /// answers none. Answers from the file.
    fn row_unheard(&self, table: &str, row_id: &str) -> Result<Vec<String>, ReplicaError> {
        let _ = (table, row_id);
        Ok(Vec::new())
    }
    /// The row with the `id` `row_id` as the server sent it, apart from what
    /// waits over it. A replica that does not keep the two apart answers the
    /// row it has. Answers from the file.
    fn served_row(&self, table: &str, row_id: &str) -> Result<Option<ServedRow>, ReplicaError> {
        let rows = self.query(
            &format!("SELECT * FROM {table} WHERE id = ?1"),
            &[Value::from(row_id)],
        )?;
        Ok(rows.into_iter().next().map(|values| ServedRow {
            values,
            ..ServedRow::default()
        }))
    }
    /// The version of the row that [`Replica::served_row`] answers, without the
    /// row: as long as it is the one from before, the server sent nothing new
    /// of it. `None`: there is no such row, or the replica knows no versions.
    /// Answers from the file.
    fn served_version(&self, table: &str, row_id: &str) -> Result<Option<i64>, ReplicaError> {
        Ok(self.served_row(table, row_id)?.and_then(|row| row.version))
    }
    /// The standing refusals of commits written here that wrote a row of
    /// `table`, newest first, with what each wrote. Answers from the file.
    fn refused_commits(&self, table: &str) -> Result<Vec<RefusedCommit>, ReplicaError>;
    /// The values of `variable` the server granted this replica's active,
    /// pulled units covering `table` (their effective scopes for it): what
    /// it allows, never what was only asked for. A unit asked for and not
    /// granted (revoked), or not pulled yet, is absent. Answers from the
    /// file.
    fn granted(&self, table: &str, variable: &str) -> Result<Vec<String>, ReplicaError>;
    /// Whether `unit` was asked for here and its first pull has not come: whatever
    /// [`Replica::granted`] does not name yet may still be granted. `false` for one that
    /// was never asked for, one the server revoked, and by a replica that does not know.
    /// Answers from the file.
    fn awaited(&self, unit: &Unit) -> Result<bool, ReplicaError> {
        let _ = unit;
        Ok(false)
    }
    /// The values of `base`'s window whose unit the server revoked.
    /// syncular-client never asks the server for such a unit again while it
    /// stays in the window; taking it out and putting it back
    /// ([`Replica::set_window`]) subscribes it afresh. Answers from the file.
    fn revoked_units(&self, base: &WindowBase) -> Result<Vec<String>, ReplicaError>;
    /// The server's standing refusals of uploads of blobs commits written
    /// here reference, each resolved ([`UploadRefusal`]). Answers from what
    /// the replica kept beside its file, never the network.
    fn upload_refusals(&self) -> Vec<UploadRefusal>;
    /// Whether this replica is known not to have all the server has: its last round ended,
    /// answered, with more to pull than one round takes, or something has come since that only
    /// the next round brings.
    fn is_behind(&self) -> bool {
        false
    }
    /// The bytes of blob bodies the replica caches, as its client reports
    /// them (`blob_cache_bytes_approx`).
    fn blob_cache_bytes(&self) -> Result<u64, ReplicaError>;
    /// [`Replica::mutate`], and set the refusals of `earlier` aside by the
    /// new commit, which writes their row again, in the same step of the
    /// replica's owner: no round runs between the two, so no refusal of
    /// theirs can surface beside the new commit. A commit still waiting in
    /// the outbox is set aside in advance: should the server refuse it, that
    /// refusal never stands. Durable, like the refusals. Once the commit is
    /// written its id is the answer; a set-aside that fails after it is
    /// logged, since the write itself was made.
    fn mutate_superseding(
        &self,
        ops: Vec<RowOp>,
        earlier: Vec<String>,
    ) -> Result<String, ReplicaError>;
    /// Run the server's registered query `operation_id` with `params`: rows
    /// read on the server, never kept in the replica. Not on the owner
    /// thread, so it never waits behind a round; refused while the replica
    /// does not sync ([`ReplicaError::NotSyncing`]).
    fn remote_query(
        &self,
        operation_id: &str,
        params: Value,
    ) -> Result<Vec<Map<String, Value>>, ReplicaError>;
    /// Run the server's registered command `operation_id` with `params`
    /// under `request_id` (a retry with the same id is answered from the
    /// server's cache): its writes reach the replica by sync, never here;
    /// the answer is the transport acknowledgement ([`CommandResult`]).
    /// Like [`Replica::remote_query`], off the owner thread and refused
    /// while the replica does not sync.
    fn remote_command(
        &self,
        operation_id: &str,
        request_id: &str,
        params: Value,
    ) -> Result<CommandResult, ReplicaError>;
    /// Run a round now rather than at the next heartbeat.
    fn sync_now(&self);
    /// Run whole rounds that begin after this call, until the server answered
    /// one and had nothing more to send: `true` says that the file holds what
    /// the server had for this replica's units when this was called. `false`
    /// when `gives_up`, asked every now and then, said so first, when this
    /// replica reaches no server, and from one that does not tell.
    fn caught_up(&self, _gives_up: &dyn Fn() -> bool) -> Result<bool, ReplicaError> {
        Ok(false)
    }
    /// Lock-free atomic source-change generation (`even` = idle, `odd` = SQLite
    /// write or apply commit in progress). Advances before and after every
    /// local, pull, and realtime SQLite commit without touching watch channels
    /// or taking locks.
    fn source_write_gen(&self) -> u64 {
        0
    }
    /// Whether more is known to come than is here. It is said before the first
    /// row of a change can be read, and taken back once all of it can be and
    /// [`Replica::state`] tells of it. It holds across a restart. A closed replica
    /// says it for good: another one writes the file by now, and tells of it.
    fn arrears(&self) -> Arrears {
        Arrears::default()
    }
    /// The state its owner last published.
    fn state(&self) -> ReplicaState;
    /// Every state its owner publishes from now on.
    fn watch(&self) -> watch::Receiver<ReplicaState>;
    /// Close the replica's network at once — no request starts after this
    /// returns — and ask its owner to stop. The file stays.
    fn close(&self);
    /// Wait until the owner has stopped and released the file. A request
    /// already on the wire when [`Replica::close`] ran ends within the
    /// transport's request timeout. `true` when the owner returned from its
    /// stop, which publishes what it holds last; `false` when it ended any
    /// other way (a fault), and [`Replica::state`] may then miss a write it
    /// accepted. A later call answers the same.
    fn join(&self) -> bool;
}

/// What a host does with a linked replica that has commits waiting, or that it
/// has something of its own to compare with, once its file is open and before
/// any request of it leaves this device. Afterwards a round may take such a
/// commit, or the row it was made over, for good.
pub trait BeforeLink: Send + Sync {
    /// Whether the host wants to look also where nothing waits. The opener
    /// itself asks, so it is one look at the disk at most.
    fn has_more(&self, spec: &ReplicaSpec) -> bool {
        let _ = spec;
        false
    }

    /// Look at what waits in `replica`, which only answers reads yet. `still`
    /// is asked before each step: it says that the host is at work, and
    /// whether the replica waits for it. After a `false` nothing more is done.
    /// The replica goes on when this returns, when it fails, and when `still`
    /// was not asked for a while: a host holds up nobody for good.
    fn look(&self, spec: &ReplicaSpec, replica: &Arc<dyn Replica>, still: &dyn Fn() -> bool);
}

/// Opens a replica, and removes a retired one's files. Never touches the
/// network.
pub trait Opener: Send + Sync {
    fn open(&self, spec: ReplicaSpec) -> Result<Arc<dyn Replica>, ReplicaError>;
    /// Delete every file of the replica at `replica` — the replica itself,
    /// which holds its cached bodies, its SQLite side files and the access
    /// log beside it — once it is closed and joined (story 114.5: a domain
    /// the person left). A file already gone is not an error.
    fn remove(&self, replica: &std::path::Path) -> std::io::Result<()>;
}

/// One database this device holds, and who this device is in it.
#[derive(Clone)]
pub struct Source {
    pub database: String,
    pub replica: Arc<dyn Replica>,
    /// The person's actor id.
    pub actor: String,
    /// This device's client id.
    pub client: String,
}

/// Reads a single regular file `name` directly inside `dir` without following
/// symbolic links on `name`, refusing directories/FIFOs/devices and bounding
/// the read to `max_bytes`.
///
/// On Unix this opens `dir` as a directory descriptor and calls
/// `openat(..., O_RDONLY | O_NOFOLLOW | O_NONBLOCK | O_CLOEXEC)` followed by
/// `fstat` on the opened descriptor, eliminating check/use races.
///
/// Returns `Ok(None)` when `dir` or `name` does not exist.
///
/// # Errors
///
/// Returns `Err` if `name` is a symbolic link (live or dangling), is not a
/// regular file, exceeds `max_bytes`, or cannot be opened/read.
pub fn read_regular_file_nofollow(
    dir: &std::path::Path,
    name: &str,
    max_bytes: usize,
) -> std::io::Result<Option<Vec<u8>>> {
    use std::io::{self, ErrorKind, Read as _};

    if name.is_empty() || name.contains('/') || name.contains('\\') || name == "." || name == ".." {
        return Err(io::Error::new(
            ErrorKind::InvalidInput,
            "file name must be a single path component",
        ));
    }

    #[cfg(unix)]
    {
        use rustix::fs::{self, FileType, Mode, OFlags};
        use rustix::io::Errno;

        let Some(folder) = crate::sealed::open_folder(dir, crate::sealed::LinkedFolder::Followed)?
        else {
            return Ok(None);
        };
        let flags = OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC;
        let fd = match fs::openat(&folder, name, flags, Mode::empty()) {
            Ok(fd) => fd,
            Err(Errno::NOENT) => {
                if fs::fstat(&folder)?.st_nlink == 0 {
                    return Err(io::Error::new(
                        ErrorKind::NotFound,
                        "directory was removed while reading",
                    ));
                }
                return Ok(None);
            }
            Err(Errno::LOOP) => {
                return Err(io::Error::new(
                    ErrorKind::InvalidData,
                    "refusing symbolic link",
                ));
            }
            Err(error) => return Err(error.into()),
        };
        let st = fs::fstat(&fd)?;
        if !matches!(FileType::from_raw_mode(st.st_mode), FileType::RegularFile) {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                "expected a regular file",
            ));
        }
        let mut file = std::fs::File::from(fd);
        let limit = u64::try_from(max_bytes)
            .unwrap_or(u64::MAX)
            .saturating_add(1);
        let mut buf = Vec::new();
        file.by_ref().take(limit).read_to_end(&mut buf)?;
        if buf.len() > max_bytes {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                format!("file exceeds maximum size of {max_bytes} bytes"),
            ));
        }
        Ok(Some(buf))
    }

    #[cfg(not(unix))]
    {
        let path = dir.join(name);
        let meta = match std::fs::symlink_metadata(&path) {
            Ok(meta) => meta,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(error),
        };
        if meta.file_type().is_symlink() || !meta.file_type().is_file() {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                "refusing symbolic link or non-regular file",
            ));
        }
        let mut file = std::fs::File::open(&path)?;
        let opened_meta = file.metadata()?;
        if !opened_meta.file_type().is_file() {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                "expected a regular file",
            ));
        }
        let limit = u64::try_from(max_bytes)
            .unwrap_or(u64::MAX)
            .saturating_add(1);
        let mut buf = Vec::new();
        file.by_ref().take(limit).read_to_end(&mut buf)?;
        if buf.len() > max_bytes {
            return Err(io::Error::new(
                ErrorKind::InvalidData,
                format!("file exceeds maximum size of {max_bytes} bytes"),
            ));
        }
        Ok(Some(buf))
    }
}
