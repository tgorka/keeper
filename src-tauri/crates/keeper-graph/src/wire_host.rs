//! Local-replica implementation of `keeper_runtime_api::WireHost` for graph domains.
//!
//! Bridges the wire listener policy, held domain replicas, eligibility checks,
//! graph fact lookups, and the local proposal ledger (`wire/proposals.jsonl`).

use std::fmt;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use keeper_files_api::hand_in::HandIn;
use keeper_ports::Source;
use keeper_private::{Door, LeftOut};
use keeper_runtime_api::{
    Addressed, DomainRef, Door as WireDoor, EdgeFacts, ErrorCode, Facts, FileAt, OpError,
    OpenProposals, ProposalMade, Settled, Unsettled, WireHost, WirePolicy,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// A domain held by this device together with its local replica [`Source`].
///
/// The device's person for this domain is `source.actor`.
#[derive(Clone)]
pub struct HeldDomain {
    /// Server and domain identity.
    pub domain: DomainRef,
    /// Local replica source bound to this domain and device actor.
    pub source: Source,
}

/// Reason a held domain is not eligible to be listed or served over the wire.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Ineligible {
    /// The domain's `actors` directory has not synced to this device yet.
    NeverSynced,
    /// The domain's `actors` directory does not include this device's person.
    NotThisPerson,
    /// Another person is also a member of this domain.
    OtherPerson,
}

impl Ineligible {
    /// Human-readable explanation of why the domain is ineligible.
    #[must_use]
    pub fn sentence(&self) -> &'static str {
        match self {
            Self::NeverSynced => "this domain's directory has not reached this device yet",
            Self::NotThisPerson => "this domain's directory does not name you",
            Self::OtherPerson => {
                "another person is a member of this domain; only a domain of yours alone is listed as your own"
            }
        }
    }

    /// Machine-readable snake-case code for this ineligibility reason.
    #[must_use]
    pub fn code(&self) -> &'static str {
        match self {
            Self::NeverSynced => "never_synced",
            Self::NotThisPerson => "not_this_person",
            Self::OtherPerson => "other_person",
        }
    }
}

impl fmt::Display for Ineligible {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.sentence())
    }
}

impl std::error::Error for Ineligible {}

/// Checks whether `source` is eligible to be listed on the wire.
///
/// The replica's granted `dir` values for table `actors` must include
/// `source.database`, and the `person` rows for that directory must name
/// `source.actor` and no other person. Agent actors are ignored.
///
/// # Errors
///
/// Returns [`Ineligible::NeverSynced`] if granted `actors` directories cannot be
/// queried, do not include `source.database`, or the `actors` query fails;
/// [`Ineligible::NotThisPerson`] if `source.actor` is not among the domain's
/// persons; or [`Ineligible::OtherPerson`] if another person is also present.
pub fn eligibility(source: &Source) -> Result<(), Ineligible> {
    if shared(source)? {
        return Err(Ineligible::OtherPerson);
    }
    Ok(())
}

/// The replica's half of the rule for a group's domain (D-52): its directory
/// is here and names this device's person, whoever else it names.
///
/// # Errors
///
/// [`Ineligible::NeverSynced`] or [`Ineligible::NotThisPerson`], as
/// [`eligibility`] returns them.
pub fn group_eligibility(source: &Source) -> Result<(), Ineligible> {
    shared(source).map(|_| ())
}

/// Whether another person is a member of `source`'s domain, once its
/// directory is here and names this device's person.
fn shared(source: &Source) -> Result<bool, Ineligible> {
    let granted = source
        .replica
        .granted("actors", "dir")
        .map_err(|_| Ineligible::NeverSynced)?;
    if !granted.iter().any(|dir| dir == &source.database) {
        return Err(Ineligible::NeverSynced);
    }

    let rows = source
        .replica
        .query(
            "SELECT id FROM actors WHERE dir = ?1 AND kind = 'person'",
            &[Value::String(source.database.clone())],
        )
        .map_err(|_| Ineligible::NeverSynced)?;

    let mut saw_self = false;
    let mut saw_other = false;
    for row in &rows {
        let Some(id) = row.get("id").and_then(Value::as_str) else {
            return Err(Ineligible::NeverSynced);
        };
        if id == source.actor {
            saw_self = true;
        } else {
            saw_other = true;
        }
    }

    if !saw_self {
        return Err(Ineligible::NotThisPerson);
    }
    Ok(saw_other)
}

struct ReplicaFacts<'a> {
    source: &'a Source,
}

impl Facts for ReplicaFacts<'_> {
    fn node_kind(&self, id: &str) -> Option<String> {
        let rows = self
            .source
            .replica
            .query(
                "SELECT kind FROM kg_nodes WHERE id = ?1",
                &[Value::String(id.to_owned())],
            )
            .ok()?;
        rows.first()?
            .get("kind")
            .and_then(Value::as_str)
            .map(ToOwned::to_owned)
    }

    fn edge(&self, id: &str) -> Option<EdgeFacts> {
        let rows = self
            .source
            .replica
            .query(
                "SELECT type, from_id, to_id FROM kg_edges WHERE id = ?1",
                &[Value::String(id.to_owned())],
            )
            .ok()?;
        let row = rows.first()?;
        let edge_type = row.get("type").and_then(Value::as_str)?.to_owned();
        let from_kind = row
            .get("from_id")
            .and_then(Value::as_str)
            .and_then(|from_id| self.node_kind(from_id));
        let to_kind = row
            .get("to_id")
            .and_then(Value::as_str)
            .and_then(|to_id| self.node_kind(to_id));
        Some(EdgeFacts {
            edge_type,
            from_kind,
            to_kind,
        })
    }

    fn waits_in_inbox(&self, file: FileAt<'_>) -> Option<bool> {
        crate::ui::Graph::new(self.source.replica.as_ref(), &self.source.database)
            .waits_in_inbox(file)
    }
}

struct EmptyFacts;

impl Facts for EmptyFacts {
    fn node_kind(&self, _id: &str) -> Option<String> {
        None
    }

    fn edge(&self, _id: &str) -> Option<EdgeFacts> {
        None
    }
}

/// One JSON-lines record of a proposal made through the wire interface.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WireProposalRecord {
    /// Server-assigned proposal identifier.
    pub proposal_id: String,
    /// Revision identifier for the proposal.
    pub revision: String,
    /// Content digest of the proposed change.
    pub digest: String,
    /// Server identifier of the target domain.
    pub server: String,
    /// Domain name of the target domain.
    pub domain: String,
    /// Timestamp in milliseconds since Unix epoch when the proposal was made.
    pub at_ms: u64,
    /// Optional expiration timestamp in milliseconds since Unix epoch.
    pub expires_at_ms: Option<u64>,
    /// Wire door that submitted the proposal (`"cli"`, `"mcp"` or `"web"`).
    pub door: String,
    /// Size of the proposed change in bytes.
    pub bytes: u64,
    /// Whether the proposal was subject to gating.
    pub gated: bool,
    /// The module whose proposal it is, when not the graph's (`files`,
    /// story 123.7).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub module: Option<String>,
    /// What a result handed in is tied to after the approval (D-80).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hand_in: Option<HandIn>,
}

/// Returns the path to the wire proposal ledger (`data_dir/wire/proposals.jsonl`).
#[must_use]
pub fn record_path(data_dir: &Path) -> PathBuf {
    data_dir.join("wire").join("proposals.jsonl")
}

/// Reads all valid [`WireProposalRecord`] lines from `data_dir/wire/proposals.jsonl`.
///
/// Unparsable lines are skipped, and a missing file yields an empty `Vec`.
#[must_use]
pub fn read_record(data_dir: &Path) -> Vec<WireProposalRecord> {
    record_lines(data_dir)
        .lines()
        .filter_map(|line| serde_json::from_str::<WireProposalRecord>(line).ok())
        .collect()
}

/// The record's lines as they stand; none where there is no record.
pub(crate) fn record_lines(data_dir: &Path) -> String {
    fs::read_to_string(record_path(data_dir)).unwrap_or_default()
}

pub(crate) fn append_record(data_dir: &Path, entry: &impl Serialize) -> io::Result<()> {
    let path = record_path(data_dir);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let mut line = serde_json::to_string(entry)
        .map_err(|err| io::Error::new(io::ErrorKind::InvalidData, err))?;
    line.push('\n');
    let mut file = OpenOptions::new().create(true).append(true).open(path)?;
    file.write_all(line.as_bytes())
}

/// The module a record's proposal belongs to when the record names none.
pub const GRAPH: &str = "graph";
/// The files module (story 123.7): its proposals live in `files_proposals`.
pub const FILES: &str = "files";

/// Looks up the status of a `(proposal_id, revision)` row in `kg_proposals`.
///
/// Returns `None` if no matching row exists or the replica query fails.
#[must_use]
pub fn revision_status(source: &Source, proposal_id: &str, revision: &str) -> Option<String> {
    status_in(source, "kg_proposals", proposal_id, revision)
}

/// The status of a recorded proposal's revision in its module's table:
/// `files_proposals` for a file's, `kg_proposals` for the graph's.
#[must_use]
pub fn record_status(source: &Source, entry: &WireProposalRecord) -> Option<String> {
    let table = match entry.module.as_deref() {
        Some(FILES) => "files_proposals",
        _ => "kg_proposals",
    };
    status_in(source, table, &entry.proposal_id, &entry.revision)
}

fn status_in(source: &Source, table: &str, proposal_id: &str, revision: &str) -> Option<String> {
    let rows = source
        .replica
        .query(
            &format!("SELECT status FROM {table} WHERE proposal_id = ?1 AND revision = ?2"),
            &[
                Value::String(proposal_id.to_owned()),
                Value::String(revision.to_owned()),
            ],
        )
        .ok()?;
    rows.first()?
        .get("status")
        .and_then(Value::as_str)
        .map(ToOwned::to_owned)
}

fn door_name(door: WireDoor) -> &'static str {
    match door {
        WireDoor::Cli => "cli",
        WireDoor::Mcp => "mcp",
        WireDoor::Web => "web",
    }
}

/// The composition's half of the listing rule: whether a domain this device
/// holds may be listed, beside the replica's half ([`eligibility`]). Since
/// story 123.7 (A-9, A-22 d) it reads the domain's kind from the accounts
/// view the device keeps; keeper-graph does not know where that lives.
pub type ListingRule = Box<dyn Fn(&DomainRef) -> Result<(), String> + Send + Sync>;

/// [`WireHost`] implementation backed by held graph domain replicas and a local proposal ledger.
pub struct GraphWireHost {
    policy: Box<dyn Fn() -> WirePolicy + Send + Sync>,
    domains: Vec<HeldDomain>,
    listable: ListingRule,
    group_listable: Option<ListingRule>,
    data_dir: PathBuf,
    clock: Arc<dyn Fn() -> u64 + Send + Sync>,
    vaults: Box<dyn Fn() -> Vec<String> + Send + Sync>,
    door: Door,
    /// The drive a vault's notes are of ([`GraphWireHost::with_drives`]).
    drive_of: Box<DriveOf>,
}

/// Where a synced notes vault lives inside a domain's drive.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct VaultPlace {
    pub domain: DomainRef,
    pub drive: String,
    /// Vault root subfolder relative to the drive root (`""` for the drive root).
    pub subfolder: String,
    /// Vault's configured default template, when known to this host.
    pub default_template: Option<String>,
}

/// The domain, drive, subfolder and optional default template of a vault, by id.
pub type DriveOf = dyn Fn(&str) -> Option<VaultPlace> + Send + Sync;

impl GraphWireHost {
    /// Creates a new [`GraphWireHost`] from a policy supplier, held domains,
    /// the composition's listing rule (asked at every call, after the
    /// replica's half), data directory, and clock.
    #[must_use]
    pub fn new(
        policy: impl Fn() -> WirePolicy + Send + Sync + 'static,
        domains: Vec<HeldDomain>,
        listable: impl Fn(&DomainRef) -> Result<(), String> + Send + Sync + 'static,
        data_dir: PathBuf,
        clock: Arc<dyn Fn() -> u64 + Send + Sync>,
    ) -> Self {
        Self {
            policy: Box::new(policy),
            domains,
            listable: Box::new(listable),
            group_listable: None,
            data_dir,
            clock,
            vaults: Box::new(Vec::new),
            door: Door::unread(),
            drive_of: Box::new(|_| None),
        }
    }

    /// The same host, telling what is marked private by `door`, which its modules
    /// read their domains through as well. Without one no text can be read, so
    /// whatever can hold a tag counts as private.
    #[must_use]
    pub fn behind(mut self, door: Door) -> Self {
        self.door = door;
        self
    }

    /// The same host, reaching the notes vaults `vaults` answers at each call
    /// (`Scope::Vault`, story 123.8): the ones the person ticked that this
    /// device holds.
    #[must_use]
    pub fn with_vaults(mut self, vaults: impl Fn() -> Vec<String> + Send + Sync + 'static) -> Self {
        self.vaults = Box::new(vaults);
        self
    }

    /// The same host, telling of a vault's notes by the drive and subfolder they
    /// are of. A note of a synced vault whose drive cannot be resolved counts as
    /// private: nothing here can tell.
    #[must_use]
    pub fn with_drives(
        mut self,
        drive_of: impl Fn(&str) -> Option<VaultPlace> + Send + Sync + 'static,
    ) -> Self {
        self.drive_of = Box::new(drive_of);
        self
    }

    /// The same host, with the composition's listing rule for a group's
    /// domain (D-52), asked at every call after the replica's half. Without
    /// one, no group's domain is listed.
    #[must_use]
    pub fn with_groups(
        mut self,
        listable: impl Fn(&DomainRef) -> Result<(), String> + Send + Sync + 'static,
    ) -> Self {
        self.group_listable = Some(Box::new(listable));
        self
    }

    /// Where the device-local record of wire-made proposals lives.
    #[must_use]
    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    /// `read` with the server, the replica and the drive place the notes of `vault` are of.
    fn of_vault<T>(
        &self,
        vault: &str,
        read: impl FnOnce(&str, &Source, &VaultPlace) -> T,
    ) -> Option<T> {
        let place = (self.drive_of)(vault)?;
        Some(read(
            &place.domain.server,
            self.source(&place.domain)?,
            &place,
        ))
    }

    /// Returns the local replica [`Source`] for `domain`, if this device holds it.
    #[must_use]
    pub fn source(&self, domain: &DomainRef) -> Option<&Source> {
        self.domains
            .iter()
            .find(|held| &held.domain == domain)
            .map(|held| &held.source)
    }
}

/// Append a proposal the wire made to `data_dir`'s record, under the module
/// of the operation that made it (`None`: the graph's).
fn record(
    data_dir: &Path,
    made: &ProposalMade<'_>,
    proposal_id: &str,
    revision: &str,
    digest: &str,
) -> Result<(), OpError> {
    let module = made
        .operation
        .split_once('.')
        .map(|(module, _)| module)
        .filter(|module| *module != GRAPH);
    let entry = WireProposalRecord {
        proposal_id: proposal_id.to_owned(),
        revision: revision.to_owned(),
        digest: digest.to_owned(),
        server: made.domain.server.clone(),
        domain: made.domain.domain.clone(),
        at_ms: made.at_ms,
        expires_at_ms: made.expires_at_ms,
        door: door_name(made.door).to_owned(),
        bytes: made.change_bytes,
        gated: made.gated,
        module: module.map(str::to_owned),
        // The answer is the module's own word, never the caller's.
        hand_in: made
            .answer
            .get("hand_in")
            .and_then(|said| serde_json::from_value(said.clone()).ok()),
    };
    append_record(data_dir, &entry)
        .map_err(|err| OpError::new(ErrorCode::Internal, "record", err.to_string()))
}

/// The ledger's one writer (`wire/proposals.jsonl`), for every host of the
/// wire (the app's [`GraphWireHost`] and `keeperd`'s): record the proposal
/// `made`'s answer names, or turn a rejection into the wire's refusal
/// (A-21 c). An answer that names no proposal records nothing.
///
/// # Errors
///
/// `REFUSED` (`not_reviewer`) for a change keeper-hq rejected as invalid or
/// forbidden; `INTERNAL` when the ledger cannot be written.
pub fn record_proposal(data_dir: &Path, made: &ProposalMade<'_>) -> Result<(), OpError> {
    // A module's flat answer (a file's proposal, 123.7): `{"outcome":
    // "proposed", "proposal_id", "proposal_revision", …}`.
    if made.answer.get("outcome").and_then(Value::as_str) == Some("proposed") {
        let field = |name: &str| made.answer.get(name).and_then(Value::as_str);
        return match (field("proposal_id"), field("proposal_revision")) {
            (Some(proposal_id), Some(revision)) => record(
                data_dir,
                made,
                proposal_id,
                revision,
                field("proposal_digest").unwrap_or_default(),
            ),
            _ => Ok(()),
        };
    }
    // The graph's answer: `{"ok", "request_id", "outcome": {"outcome",
    // "detail" | "reason", …}}`.
    let outcome = made.answer.get("outcome").unwrap_or(&Value::Null);
    match outcome.get("outcome").and_then(Value::as_str) {
        Some("proposed") => {
            let detail = outcome.get("detail");
            let field = |name: &str| -> Option<&str> {
                detail
                    .and_then(|obj| obj.get(name))
                    .and_then(Value::as_str)
                    .or_else(|| outcome.get(name).and_then(Value::as_str))
            };
            let (Some(proposal_id), Some(revision)) =
                (field("proposal_id"), field("proposal_revision"))
            else {
                return Ok(());
            };
            record(
                data_dir,
                made,
                proposal_id,
                revision,
                field("proposal_digest").unwrap_or_default(),
            )
        }
        Some("rejected") => {
            let reason = outcome.get("reason").and_then(Value::as_str).or_else(|| {
                outcome
                    .get("detail")
                    .and_then(|detail| detail.get("reason"))
                    .and_then(Value::as_str)
            });
            match reason {
                Some(reason @ ("invalid_change" | "forbidden")) => {
                    Err(OpError::new(ErrorCode::Refused, "not_reviewer", reason))
                }
                _ => Ok(()),
            }
        }
        _ => Ok(()),
    }
}

impl WireHost for GraphWireHost {
    fn policy(&self) -> WirePolicy {
        (self.policy)()
    }

    fn held(&self) -> Vec<DomainRef> {
        self.domains
            .iter()
            .map(|held| held.domain.clone())
            .collect()
    }

    fn eligible(&self, domain: &DomainRef) -> Result<(), String> {
        let Some(source) = self.source(domain) else {
            return Err("this device does not hold this domain".to_owned());
        };
        eligibility(source).map_err(|err| err.sentence().to_owned())?;
        (self.listable)(domain)
    }

    fn group_eligible(&self, domain: &DomainRef) -> Result<(), String> {
        let Some(source) = self.source(domain) else {
            return Err("this device does not hold this domain".to_owned());
        };
        let Some(listable) = &self.group_listable else {
            return Err("this keeper lists no group's domain".to_owned());
        };
        group_eligibility(source).map_err(|err| err.sentence().to_owned())?;
        listable(domain)
    }

    fn facts(&self, domain: &DomainRef) -> Box<dyn Facts + Send + '_> {
        match self.source(domain) {
            Some(source) => Box::new(ReplicaFacts { source }),
            None => Box::new(EmptyFacts),
        }
    }

    fn names_private(
        &self,
        place: &Addressed,
        input: &Value,
        changes: bool,
    ) -> Result<bool, Unsettled> {
        let named = match place {
            Addressed::Domain(domain) => self
                .source(domain)
                .map(|source| self.door.names(&domain.server, source, input, changes)),
            Addressed::Vault(vault) => match self.of_vault(vault, |server, source, place| {
                self.door.names_note(
                    server,
                    source,
                    keeper_private::NoteVault {
                        drive: &place.drive,
                        subfolder: &place.subfolder,
                        default_template: place.default_template.as_deref(),
                    },
                    input,
                    changes,
                )
            }) {
                Some(result) => Some(result),
                None if !vault.starts_with(keeper_files_api::roles::DRIVE_ID_PREFIX) => {
                    return Ok(false);
                }
                None => return Err(Unsettled::Behind),
            },
        };
        match named {
            Some(Ok(named)) => Ok(named),
            Some(Err(keeper_ports::ReplicaError::Remote { code, .. }))
                if code == keeper_private::BEHIND =>
            {
                Err(Unsettled::Behind)
            }
            Some(Err(error)) => {
                tracing::warn!(%error, "whether something private was asked for is not known");
                Ok(true)
            }
            None => Ok(true),
        }
    }

    fn settled(
        &self,
        place: &Addressed,
        was: Option<&Settled>,
        patience: Duration,
    ) -> Result<Settled, Unsettled> {
        let of = |server: &str, source: &Source| self.door.left_out(server, source, patience);
        let left_out = match place {
            Addressed::Domain(domain) => {
                self.source(domain).map(|source| of(&domain.server, source))
            }
            Addressed::Vault(vault) => {
                match self.of_vault(vault, |server, source, _| of(server, source)) {
                    // A folder on this disk, which no server tells of.
                    None if !vault.starts_with(keeper_files_api::roles::DRIVE_ID_PREFIX) => {
                        return Ok(Settled::nothing());
                    }
                    // A synced drive vault whose drive is not resolved yet is not known whole.
                    None => return Err(Unsettled::Behind),
                    left_out => left_out,
                }
            }
        };
        let now = match left_out {
            Some(Ok(Some(now))) => now,
            // A domain that is not held is answered as such by what comes next.
            None => return Ok(Settled::nothing()),
            Some(Ok(None)) => return Err(Unsettled::Behind),
            Some(Err(error)) => {
                tracing::warn!(%error, "what is marked private cannot be told");
                return Err(Unsettled::Behind);
            }
        };
        let Some(was) = was else {
            return Ok(Settled::of(now));
        };
        // It was not held then: whatever was said of it was said without looking.
        let was = was.what.downcast_ref::<LeftOut>();
        let Some(was) = was.filter(|was| was.covers(&now)) else {
            return Err(Unsettled::Moved);
        };
        Ok(Settled {
            is_broken: !was.is_unbroken(&now),
            ..Settled::of(now)
        })
    }

    fn without_private(
        &self,
        place: &Addressed,
        answer: Value,
    ) -> Result<Option<Value>, Unsettled> {
        let told = match place {
            Addressed::Domain(domain) => self
                .source(domain)
                .map(|source| self.door.without(&domain.server, source, answer)),
            Addressed::Vault(vault) => match self.of_vault(vault, |server, source, place| {
                self.door.without_notes(
                    server,
                    source,
                    &place.drive,
                    &place.subfolder,
                    answer.clone(),
                )
            }) {
                Some(result) => Some(result),
                None if !vault.starts_with(keeper_files_api::roles::DRIVE_ID_PREFIX) => {
                    return Ok(Some(answer));
                }
                None => return Err(Unsettled::Behind),
            },
        };
        match told {
            Some(Ok(value)) => Ok(value),
            Some(Err(keeper_ports::ReplicaError::Remote { code, .. }))
                if code == keeper_private::BEHIND =>
            {
                Err(Unsettled::Behind)
            }
            Some(Err(error)) => {
                tracing::warn!(%error, "whether an answer says something private is not known");
                Ok(None)
            }
            None => Ok(None),
        }
    }

    fn actor(&self, domain: &DomainRef) -> Option<String> {
        self.source(domain).map(|source| source.actor.clone())
    }

    fn now_ms(&self) -> u64 {
        (self.clock)()
    }

    fn vaults(&self) -> Vec<String> {
        (self.vaults)()
    }

    fn open_proposals(&self, now_ms: u64) -> OpenProposals {
        let mut open = OpenProposals::default();
        for entry in read_record(&self.data_dir) {
            let Some(source) = self
                .domains
                .iter()
                .find(|held| {
                    held.domain.server == entry.server && held.domain.domain == entry.domain
                })
                .map(|held| &held.source)
            else {
                continue;
            };
            if entry.expires_at_ms.is_some_and(|at| now_ms >= at) {
                continue;
            }
            if matches!(
                record_status(source, &entry).as_deref(),
                Some(status) if status != "open"
            ) {
                continue;
            }
            open.count += 1;
            open.bytes = open.bytes.saturating_add(entry.bytes);
        }
        open
    }

    fn proposed(&self, made: &ProposalMade<'_>) -> Result<(), OpError> {
        record_proposal(&self.data_dir, made)
    }
}
