//! A person's device's graph client for one database: its commands —
//! changes (`graph.apply`), proposals and decisions (`graph.propose`,
//! `graph.decide`), acknowledgements (`graph.acknowledge`) and reversals
//! (`graph.reverse`) — with their outcomes, and the typed reads, the
//! unreviewed feed, a reversal's preview and a proposal as its reviewer
//! reads it.
//!
//! Sending is split in two so nothing is lost across a crash: [`GraphClient::mint`]
//! (or [`GraphClient::mint_command`]) gives a command its request id once (the caller may persist
//! [`Prepared::request`] before anything is sent), and [`GraphClient::send`]
//! sends it, as often as needed, always under that id.
//! [`GraphClient::prepared`] restores a persisted request. An outcome comes
//! from the request's own receipt — on this replica, or from `graph.outcome`
//! — never from the transport alone ([`super::outcome`]).
//!
//! A change may also be kept as a durable intent first ([`super::queue`]),
//! minted here offline and sent later under its own id; it is never
//! accepted optimistically. [`GraphClient::send`] and the reads refuse
//! [`GraphClientError::Offline`] while the replica has no link.

use std::sync::Arc;

use serde_json::{Map, Value};

use super::outcome::{
    Attempt, GraphOutcome, GraphRequestError, GraphRequests, PendingCause, RequestKey,
};
use super::protocol::candidate::MAX_REDIRECT_HOPS;
use super::protocol::change::{self, Change, ChangeOp, DESCRIPTOR};
use super::protocol::inverse::{self, Preview, Reverse, REVERSE};
use super::protocol::proposal::{self, Decision, Proposal, DECIDE, PROPOSE};
use super::protocol::request::Request;
use super::protocol::review::{self, Target, ACKNOWLEDGE};
use super::protocol::scope::{
    client_scope, CLIENT_VARIABLE, GRAPH_TABLES, GRAPH_VARIABLE, HISTORY_VARIABLE, PROPOSAL_TABLE,
    PROPOSAL_VARIABLE, RECEIPT_TABLE,
};
use super::protocol::walk;
use super::protocol::wire::{
    self, decode_content, decode_edge, decode_history, decode_node, decode_proposals,
    decode_proposals_page, HistoryFilter, HistoryPage, NodeView, ProposalRow, ProposalsPage,
};
use super::protocol::Refusal;
use super::write::{Caller, GraphWrite, Writer};
use keeper_graph_protocol::tag::normalise;
use keeper_ports::Source;
use keeper_ports::{ErrorClass, LinkState, ReplicaError, Unit};

/// The tables [`units`] covers: every graph table, the receipts and the
/// proposals. A revocation of the domain purges all of them
/// ([`super::source::revocation_with`]).
#[must_use]
pub fn subscribed_tables() -> Vec<&'static str> {
    GRAPH_TABLES
        .into_iter()
        .chain([RECEIPT_TABLE, PROPOSAL_TABLE])
        .collect()
}

/// The units a replica of `database` holds for the graph: its state under
/// the database's `kg_graph` value, its ledger under the same `kg_history`
/// value (the history this client reads, its events and their reviews),
/// this device's own receipts under its `kg_client` value, and this
/// actor's own proposals under its `kg_proposal` value (never another
/// proposer's).
#[must_use]
pub fn units(database: &str, actor: &str, client: &str) -> Vec<Unit> {
    vec![
        Unit::of(GRAPH_VARIABLE, database),
        Unit::of(HISTORY_VARIABLE, database),
        Unit::of(CLIENT_VARIABLE, &client_scope(actor, client)),
        Unit::of(PROPOSAL_VARIABLE, actor),
    ]
}

/// Subscribe the replica of each of `sources` whose database is in `listed`
/// to the graph's [`units`], through [`keeper_ports::Replica::subscribe`]
/// (story 123.3, A-5, DR-17): the app follows a domain's graph only once it
/// is listed. A source that is not listed is not touched, and subscribing a
/// held unit again changes nothing, so a second start adds no unit. An
/// unlisted domain keeps what it holds until it is revoked (DW-E123-11).
/// Each followed database with what its subscription answered.
pub fn follow(sources: &[Source], listed: &[String]) -> Vec<(String, Result<(), ReplicaError>)> {
    sources
        .iter()
        .filter(|source| listed.contains(&source.database))
        .map(|source| {
            let subscribed = units(&source.database, &source.actor, &source.client)
                .into_iter()
                .try_for_each(|unit| source.replica.subscribe(unit));
            (source.database.clone(), subscribed)
        })
        .collect()
}

/// A command with its request id, ready to send (and to persist first).
#[derive(Clone, Debug, PartialEq)]
pub struct Prepared {
    request: Request,
    key: RequestKey,
}

impl Prepared {
    /// What to persist: the request id and the payload (and the key's
    /// descriptor), which [`GraphClient::prepared`] turns back into this.
    #[must_use]
    pub fn request(&self) -> &Request {
        &self.request
    }

    #[must_use]
    pub fn key(&self) -> &RequestKey {
        &self.key
    }
}

/// A command [`GraphClient::apply`] (or another command) gave a request id: the request, the
/// attempt when one was made, and what can be concluded so far (or why that
/// could not be read). Ask again with [`GraphClient::outcome`] while it is
/// pending or unreadable.
#[derive(Debug, PartialEq)]
pub struct Applied {
    pub prepared: Prepared,
    pub attempt: Option<Attempt>,
    pub outcome: Result<GraphOutcome, GraphClientError>,
}

/// Why a graph call did not happen or could not be read.
#[derive(Clone, Debug, PartialEq, thiserror::Error)]
pub enum GraphClientError {
    /// The replica has no link: nothing was sent.
    #[error("this database is offline; graph changes need a connection")]
    Offline,
    /// The change or read is outside the contract.
    #[error("refused: {0}")]
    Refused(Refusal),
    #[error(transparent)]
    Request(#[from] GraphRequestError),
    #[error(transparent)]
    Replica(#[from] ReplicaError),
    /// The server answered with something this build does not read.
    #[error("unreadable answer: {0}")]
    Unreadable(Refusal),
    /// A typed read names no context: an agent reads through its own
    /// sealed handles, never through this client.
    #[error("this read is a person's only")]
    PersonOnly,
}

impl GraphClientError {
    /// Whether the server was not reached: no link, a replica not syncing
    /// or closed, or a request nothing came back for. Never a refusal.
    #[must_use]
    pub fn is_unreached(&self) -> bool {
        matches!(
            self,
            Self::Offline
                | Self::Replica(
                    ReplicaError::Unheard { .. } | ReplicaError::NotSyncing | ReplicaError::Closed
                )
        )
    }
}

/// One database's graph, as this device's person (or an agent instance,
/// for its approved changes only) uses it.
pub struct GraphClient {
    requests: GraphRequests,
    caller: Caller,
}

impl GraphClient {
    /// A person's client over keeper's own replica `source`.
    #[must_use]
    pub fn new(source: Source) -> Self {
        Self {
            requests: GraphRequests::new(source),
            caller: Caller::Person,
        }
    }

    /// `caller`'s client of `writer`'s database behind the narrow write
    /// `port` (the agent runtime's way in, CC-1).
    #[must_use]
    pub fn over(port: Arc<dyn GraphWrite>, writer: &Writer, caller: Caller) -> Self {
        Self {
            requests: GraphRequests::over(port, writer),
            caller,
        }
    }

    #[must_use]
    pub fn domain(&self) -> &str {
        self.requests.domain()
    }

    /// On whose authority this client sends.
    #[must_use]
    pub fn caller(&self) -> &Caller {
        &self.caller
    }

    /// A person's change of `ops` (tags under keeper's tag policy).
    pub fn change(
        &self,
        ops: Vec<ChangeOp>,
        event_time_ms: Option<u64>,
    ) -> Result<Change, Refusal> {
        Change::new(ops, None, event_time_ms, normalise)
    }

    /// Give `change` a new request id: the one every send of it uses.
    pub fn mint(&self, change: &Change) -> Result<Prepared, Refusal> {
        self.mint_command(DESCRIPTOR, change.payload())
    }

    /// Give the `descriptor` command `payload` a new request id, under this
    /// caller's context.
    pub fn mint_command(&self, descriptor: &str, payload: Value) -> Result<Prepared, Refusal> {
        self.prepared(
            descriptor,
            Request {
                request_id: ulid::Ulid::new().to_string(),
                context_id: self.caller.context_id().map(str::to_owned),
                payload,
            },
        )
    }

    /// Restore a persisted request to `descriptor`. It must name exactly
    /// this caller's context (none for a person) and its payload must still
    /// be that command's. A person sends a change, a proposal, a decision,
    /// an acknowledgement or a reversal; an agent only a change naming the
    /// approval a person gives it (`graph_apply`). No other descriptor is a
    /// command this client sends.
    pub fn prepared(&self, descriptor: &str, request: Request) -> Result<Prepared, Refusal> {
        if request.context_id.as_deref() != self.caller.context_id()
            || !super::protocol::is_ulid(&request.request_id)
        {
            return Err(Refusal::InvalidChange);
        }
        match (&self.caller, descriptor) {
            (Caller::Agent { .. }, DESCRIPTOR) => {
                if change::parse(&request.payload, normalise)?
                    .approval_id()
                    .is_none()
                {
                    return Err(Refusal::InvalidChange);
                }
            }
            (Caller::Agent { .. }, _) => return Err(Refusal::InvalidChange),
            (Caller::Person, DESCRIPTOR) => {
                change::parse(&request.payload, normalise).map(|_| ())?;
            }
            (Caller::Person, PROPOSE) => {
                proposal::parse(&request.payload, normalise).map(|_| ())?;
            }
            (Caller::Person, DECIDE) => proposal::parse_decide(&request.payload).map(|_| ())?,
            (Caller::Person, ACKNOWLEDGE) => {
                review::parse_acknowledge(&request.payload).map(|_| ())?;
            }
            (Caller::Person, REVERSE) => inverse::parse_reverse(&request.payload).map(|_| ())?,
            (Caller::Person, _) => return Err(Refusal::InvalidChange),
        }
        let key = self.requests.key(descriptor, &request)?;
        Ok(Prepared { request, key })
    }

    /// Whether a send may start now: the replica has a link. A queued
    /// entry is never moved to `submitting` without one.
    pub fn online(&self) -> Result<(), GraphClientError> {
        match self.requests.port().link() {
            LinkState::Connected | LinkState::Connecting => Ok(()),
            _ => Err(GraphClientError::Offline),
        }
    }

    /// Send `prepared` once.
    pub fn send(&self, prepared: &Prepared) -> Result<Attempt, GraphClientError> {
        self.online()?;
        let attempt = self.requests.submit(&prepared.key, &prepared.request)?;
        if matches!(attempt.result(), Err(ReplicaError::NotSyncing)) {
            return Err(GraphClientError::Offline);
        }
        Ok(attempt)
    }

    /// What may be concluded about `prepared` now: from its receipt on this
    /// replica, else (online) from `graph.outcome`, with `attempt` lending
    /// its transport answer when there is one. A `graph.outcome` the server
    /// refused is that refusal ([`GraphOutcome::Pending`] with its
    /// [`PendingCause`]: a revocation signal when [`PendingCause::Refused`]
    /// or [`PendingCause::CredentialRefused`]),
    /// never a quiet pending; one that could not be asked leaves the
    /// attempt to speak.
    ///
    /// A person's receipt cached on this replica settles nothing on its
    /// own (112.1 T2.3: authority first, receipt second, replay last). It
    /// may settle only after the server's current `graph.read_status` for
    /// this domain answered, or when `attempt` is this request's own fresh
    /// acknowledgement (the server accepted the command just now, under the
    /// authority it checks at acceptance; a `cached` replay is not one). A
    /// refused status is that refusal, never the cached outcome. With no
    /// current authority (no link, an unreachable server, an unreadable
    /// answer) the cached receipt is not used: an attempt in hand speaks
    /// alone (a refused one is its refusal, an unanswered one stays
    /// pending), and without one the lookup fails
    /// ([`GraphClientError::Offline`], [`GraphClientError::Replica`]), so
    /// the entry stays where it is. `graph.outcome` authorises on the
    /// server itself. An agent replicates no receipts.
    pub fn outcome(
        &self,
        prepared: &Prepared,
        attempt: Option<&Attempt>,
    ) -> Result<GraphOutcome, GraphClientError> {
        let mut receipt = self.requests.receipt(&prepared.key)?;
        if receipt.is_some()
            && self.caller == Caller::Person
            && !attempt.is_some_and(|attempt| Self::acknowledged(attempt, &prepared.key))
        {
            match (self.current_authority(), attempt) {
                (Ok(None), _) => {}
                (Ok(Some(refused)), _) => return Ok(refused),
                (Err(_), Some(attempt)) => {
                    return Ok(self.requests.resolve(&prepared.key, attempt, None));
                }
                (Err(error), None) => return Err(error),
            }
        }
        if receipt.is_none() && self.online().is_ok() {
            receipt = match self
                .requests
                .remote_receipt(&prepared.key, self.caller.context_id())
            {
                Ok(receipt) => receipt,
                Err(GraphRequestError::Replica(error)) => match PendingCause::of(&error) {
                    // Unreachable now: the request stays as the attempt says.
                    PendingCause::Transport => None,
                    cause => return Ok(GraphOutcome::Pending { cause }),
                },
                Err(error) => return Err(error.into()),
            };
        }
        Ok(match attempt {
            Some(attempt) => self
                .requests
                .resolve(&prepared.key, attempt, receipt.as_ref()),
            None => self.requests.settle(&prepared.key, receipt.as_ref()),
        })
    }

    /// Ask the server for this person's current read authority over the
    /// domain: `None` when it answered one, the refusal as a pending outcome
    /// when it refused, an error when it could not be asked or read.
    fn current_authority(&self) -> Result<Option<GraphOutcome>, GraphClientError> {
        self.online()?;
        let domain = self.requests.domain();
        match self
            .requests
            .port()
            .remote_query(wire::READ_STATUS, wire::read_status_params(domain))
        {
            Ok(rows) => wire::decode_read_status(domain, rows)
                .map(|_| None)
                .map_err(GraphClientError::Unreadable),
            Err(error) => match PendingCause::of(&error) {
                PendingCause::Transport => Err(error.into()),
                cause => Ok(Some(GraphOutcome::Pending { cause })),
            },
        }
    }

    /// Whether `attempt` is `key`'s own fresh acknowledgement: sent under
    /// the whole key, answered for its request id, and not a `cached`
    /// replay.
    fn acknowledged(attempt: &Attempt, key: &RequestKey) -> bool {
        attempt.key() == key
            && matches!(attempt.result(), Ok(result)
                if result.request_id == key.request_id() && !result.cached)
    }

    /// Mint, send and resolve `change` once. Refused (`Err`) only before a
    /// request id exists — no link, or a change outside the contract. From
    /// then on the answer is [`Applied`], which always carries the request
    /// (and the attempt, once one was made), whatever failed after: the
    /// command may have committed, so the same id must stay askable.
    pub fn apply(&self, change: &Change) -> Result<Applied, GraphClientError> {
        self.run(DESCRIPTOR, change.payload())
    }

    /// Propose `proposal` (its change under keeper's tag policy) for the
    /// reviewers it names: `proposed` with `{proposal_id,
    /// proposal_revision, proposal_digest}`, never accepted.
    pub fn propose(&self, proposal: &Proposal) -> Result<Applied, GraphClientError> {
        self.run(PROPOSE, proposal.payload())
    }

    /// Decide one proposal revision as an enumerated reviewer: an approval
    /// is accepted (the proposal's event) or `rejected proposal_stale`; a
    /// rejection is `proposed` with the revision's new status.
    pub fn decide(&self, decision: &Decision) -> Result<Applied, GraphClientError> {
        self.run(DECIDE, decision.payload())
    }

    /// Acknowledge the accepted event `target` as a human reviewer: one new
    /// review event; the acknowledged event never changes and stays
    /// reversible.
    pub fn acknowledge(&self, target: &Target) -> Result<Applied, GraphClientError> {
        self.run(ACKNOWLEDGE, review::acknowledge_payload(target))
    }

    /// Reverse the event `reverse` names under the revisions it expects
    /// ([`Reverse::of`] a preview's plan). A precondition, dependency or
    /// race failure is a conflict ([`GraphOutcome::code`]:
    /// `reversal_conflict`), never a partial or forced reversal.
    pub fn reverse(&self, reverse: &Reverse) -> Result<Applied, GraphClientError> {
        self.run(REVERSE, reverse.payload())
    }

    /// Mint, send and resolve one `descriptor` command (the rules of
    /// [`Self::apply`]).
    fn run(&self, descriptor: &str, payload: Value) -> Result<Applied, GraphClientError> {
        self.online()?;
        let prepared = self
            .mint_command(descriptor, payload)
            .map_err(GraphClientError::Refused)?;
        let attempt = match self.send(&prepared) {
            Ok(attempt) => attempt,
            Err(error) => {
                return Ok(Applied {
                    prepared,
                    attempt: None,
                    outcome: Err(error),
                })
            }
        };
        let outcome = self.outcome(&prepared, Some(&attempt));
        Ok(Applied {
            prepared,
            attempt: Some(attempt),
            outcome,
        })
    }

    fn read(
        &self,
        operation: &str,
        params: Value,
    ) -> Result<Vec<Map<String, Value>>, GraphClientError> {
        // The typed reads name no context: a person's only.
        if self.caller != Caller::Person {
            return Err(GraphClientError::PersonOnly);
        }
        self.online()?;
        Ok(self.requests.port().remote_query(operation, params)?)
    }

    /// `files.resource_of` for `entry_id`: the node that holds it, as the
    /// server's one read rule lets this person see it (116.5).
    pub fn resource_of(&self, entry_id: &str) -> Result<Vec<Map<String, Value>>, GraphClientError> {
        self.read(
            super::annotation::RESOURCE_OF,
            super::annotation::resource_of_params(entry_id),
        )
    }

    /// `files.resolve` for the `internal` locator text `locator`: the entry
    /// it names, its derived path and lifecycle (116.5).
    pub fn resolve_file(&self, locator: &str) -> Result<Vec<Map<String, Value>>, GraphClientError> {
        self.read(
            super::annotation::RESOLVE,
            super::annotation::resolve_params(locator),
        )
    }

    /// Entry `entry_id` of this domain as the server's files read rule
    /// shows it to this person (`files.resolve`, story 117.3): its current
    /// revision and place, whether or not this device holds any file unit.
    /// `None` when it shows none to a person who still reads this domain's
    /// graph: the entry is `missing` to them, or the server refused this
    /// one read (a rooted reader outside its roots, a role without files)
    /// while its `graph.read_status`, asked right after, still answers.
    /// A refused credential or scope, or a refusal the read authority does
    /// not outlive, is the caller's refusal (`Err`), never a document's
    /// absence (review R1).
    pub fn document(
        &self,
        entry_id: &str,
    ) -> Result<Option<super::marks::Document>, GraphClientError> {
        let locator = super::protocol::file_ref::text(self.domain(), entry_id);
        match self.resolve_file(&locator) {
            Ok(rows) => Ok(rows
                .first()
                .and_then(|row| super::marks::Document::of(entry_id, row))),
            Err(GraphClientError::Replica(
                error @ (ReplicaError::Rejected { .. }
                | ReplicaError::Remote {
                    retryable: false, ..
                }),
            )) => {
                if matches!(error.class(), ErrorClass::Credential | ErrorClass::Revoked) {
                    return Err(error.into());
                }
                // The server answers a caller it no longer derives with the
                // same `forbidden` as a document outside a rooted reader's
                // roots: its read authority over the graph, asked now,
                // tells them apart. Only an authority it positively answers
                // makes the refusal a hidden document; a probe refused, not
                // reached or unreadable leaves the refusal standing, never
                // an unreached server (review R1, fix round 3).
                match self.current_authority() {
                    Ok(None) => Ok(None),
                    Ok(Some(_)) | Err(_) => Err(error.into()),
                }
            }
            Err(error) => Err(error),
        }
    }

    /// The node `id` (archived ones only with `include_archived`).
    pub fn get_node(
        &self,
        id: &str,
        include_archived: bool,
    ) -> Result<Option<NodeView>, GraphClientError> {
        let rows = self.read(wire::GET_NODE, wire::get_params(None, id, include_archived))?;
        decode_node(id, rows).map_err(GraphClientError::Unreadable)
    }

    /// The edge `id`: by default only while it and both endpoints are active.
    pub fn get_edge(
        &self,
        id: &str,
        include_archived: bool,
    ) -> Result<Option<Map<String, Value>>, GraphClientError> {
        let rows = self.read(wire::GET_EDGE, wire::get_params(None, id, include_archived))?;
        decode_edge(id, rows).map_err(GraphClientError::Unreadable)
    }

    /// The content `id`: by default only while its owner node is active (a
    /// content has no lifecycle of its own).
    pub fn get_content(
        &self,
        id: &str,
        include_archived: bool,
    ) -> Result<Option<Map<String, Value>>, GraphClientError> {
        let rows = self.read(
            wire::GET_CONTENT,
            wire::get_params(None, id, include_archived),
        )?;
        decode_content(id, rows).map_err(GraphClientError::Unreadable)
    }

    /// The redirect chain of node `id`: the ids its `merged_into_id` links
    /// lead through, in order, ending at the first unmerged node (empty for
    /// a node never merged; `None` when `id` does not exist). The absorbed
    /// node itself stays what [`Self::get_node`] answers for `id`: the
    /// survivor is reported, never substituted. A chain longer than the
    /// contract's [`MAX_REDIRECT_HOPS`], or one that loops or breaks, is an
    /// answer this build does not read.
    pub fn redirects(&self, id: &str) -> Result<Option<Vec<String>>, GraphClientError> {
        let Some(mut node) = self.get_node(id, true)? else {
            return Ok(None);
        };
        let mut chain: Vec<String> = Vec::new();
        while let Some(next) = node.image.get("merged_into_id").and_then(Value::as_str) {
            if chain.len() == MAX_REDIRECT_HOPS || next == id || chain.iter().any(|c| c == next) {
                return Err(GraphClientError::Unreadable(Refusal::UnsupportedVersion));
            }
            chain.push(next.to_owned());
            node = self
                .get_node(next, true)?
                .ok_or(GraphClientError::Unreadable(Refusal::UnsupportedVersion))?;
        }
        Ok(Some(chain))
    }

    /// One page of the unreviewed feed after graph position `after`: the
    /// agent-origin effect events no review targets (persons with the
    /// reviewer role only); resume from its `scanned_through`.
    pub fn unreviewed(&self, after: &str, limit: u32) -> Result<HistoryPage, GraphClientError> {
        let params =
            wire::unreviewed_params(None, after, limit).map_err(GraphClientError::Refused)?;
        let rows = self.read(wire::UNREVIEWED, params)?;
        decode_history(after, limit, rows).map_err(GraphClientError::Unreadable)
    }

    /// What reversing the accepted event `event_id` would do now: its plan,
    /// the revisions it requires and whether it would apply. Inspection
    /// only: neither an approval nor a reservation.
    pub fn preview_reversal(&self, event_id: &str) -> Result<Preview, GraphClientError> {
        let params = wire::preview_params(None, event_id).map_err(GraphClientError::Refused)?;
        let rows = self.read(wire::PREVIEW_REVERSAL, params)?;
        inverse::decode_preview(event_id, rows).map_err(GraphClientError::Unreadable)
    }

    /// The revisions of proposal `proposal_id` this person reviews (none
    /// when not enumerated on any, or not authorised now).
    pub fn proposal(&self, proposal_id: &str) -> Result<Vec<ProposalRow>, GraphClientError> {
        let params = wire::proposal_params(None, proposal_id).map_err(GraphClientError::Refused)?;
        let rows = self.read(wire::PROPOSAL, params)?;
        decode_proposals(proposal_id, rows).map_err(GraphClientError::Unreadable)
    }

    /// One page of the open revisions waiting for this person
    /// (`graph.proposals`, schema 16), after revision id `after`.
    pub fn proposals(
        &self,
        after: Option<&str>,
        limit: u32,
    ) -> Result<ProposalsPage, GraphClientError> {
        let params =
            wire::proposals_params(None, after, limit).map_err(GraphClientError::Refused)?;
        let rows = self.read(wire::PROPOSALS, params)?;
        decode_proposals_page(after, limit, rows).map_err(GraphClientError::Unreadable)
    }

    /// One page of retained history after graph position `after`; resume
    /// from its `scanned_through`.
    pub fn history(
        &self,
        after: &str,
        limit: u32,
        filter: &HistoryFilter,
    ) -> Result<HistoryPage, GraphClientError> {
        let params =
            wire::history_params(None, after, limit, filter).map_err(GraphClientError::Refused)?;
        let rows = self.read(wire::HISTORY, params)?;
        decode_history(after, limit, rows).map_err(GraphClientError::Unreadable)
    }

    /// One page of `graph.outline` (117.5): `collection`'s members — the
    /// domain's root's when `None` — in order to `depth`, after the page
    /// cursor `after`. The server's page, read by the contract's rules.
    pub fn outline(
        &self,
        collection: Option<&str>,
        depth: u32,
        after: Option<&str>,
        limit: u32,
    ) -> Result<walk::Page, GraphClientError> {
        let params = walk::outline_params(None, collection, depth, after, limit)
            .map_err(GraphClientError::Refused)?;
        let rows = self.read(walk::OUTLINE, params)?;
        walk::decode_page(limit, rows).map_err(GraphClientError::Unreadable)
    }

    /// One page of `graph.neighbours` (117.5): `subject`'s neighbours over
    /// `types` (every type when empty) in `direction`, after `after`.
    pub fn neighbours(
        &self,
        subject: walk::Subject<'_>,
        direction: walk::Direction,
        types: &[String],
        after: Option<&str>,
        limit: u32,
    ) -> Result<walk::Page, GraphClientError> {
        let params = walk::neighbours_params(None, subject, direction, types, after, limit)
            .map_err(GraphClientError::Refused)?;
        let rows = self.read(walk::NEIGHBOURS, params)?;
        walk::decode_page(limit, rows).map_err(GraphClientError::Unreadable)
    }
}
