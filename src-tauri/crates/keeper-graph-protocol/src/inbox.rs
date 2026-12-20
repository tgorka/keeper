//! The reviewer's inbox and the list of what awaits a reviewer (schema 16,
//! RG C-03; the coordinator gate `kg1-side:reviewer-proposal-list`, before
//! story 117.4).
//!
//! **The inbox table.** `kg_proposal_reviewers` holds one row per
//! enumerated reviewer of one `kg_proposals` revision ([`reviewer_rows`]),
//! id `<proposal_id>/<revision>/<reviewer_actor>`, scoped by
//! [`crate::scope::REVIEWER_VARIABLE`] on `reviewer_actor`. The server
//! writes a revision's rows in the transaction that writes the revision
//! (`graph.propose`), and moves them to the revision's `status` in the
//! transaction of every transition of it: supersession by the next
//! revision's `graph.propose`, and approval, rejection or an expiry or
//! staleness found by `graph.decide`. A row's `status` therefore always
//! equals its revision's. Ids, status and counts only: never the change,
//! never the source labels.
//!
//! **The read** [`crate::wire::PROPOSALS`] ([`list`]): exactly the
//! revisions of this graph that are `open`, unexpired now
//! ([`crate::proposal::expired`]), enumerate the caller, and whose every
//! source label the caller reads now, for a person holding the reviewer
//! role here now. Anyone else — a person without the role or not
//! enumerated, an agent or a tool — lists none, never a refusal. Summaries
//! ascend by revision id in byte order (`(proposal_id, revision)` order: a
//! proposal id is a fixed-length ULID); `after` is the previous page's
//! `next`; a page holds at most `limit` (1 to
//! [`crate::wire::MAX_PROPOSALS_LIMIT`]) and `next` is its last id when
//! full, else null.
//!
//! Refusals, in order: params not an object `invalid_request`; `version`
//! other than 1 `unsupported_version`; a member other than `version`,
//! `context_id`, `after` and `limit`, `context_id` absent, `after` neither
//! absent, null nor a revision id ([`crate::wire::is_revision_id`]), or
//! `limit` not an integer 1 to 100: `invalid_request`; then a person's
//! device sending a non-null `context_id`, an agent sending no context, or
//! a caller who may not read this graph now: `forbidden`, whatever exists.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::proposal::expired;
use crate::wire::{is_revision_id, ProposalSummary, ProposalsPage, MAX_PROPOSALS_LIMIT};
use crate::{is_ulid, CONTRACT_VERSION};

/// The status every revision starts in, and the only one [`list`] shows.
pub const OPEN: &str = "open";

/// One `kg_proposals` revision as the inbox and [`list`] read it: its
/// stored columns, with `op_count` the length of its change's `ops`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Revision {
    /// `<proposal_id>/<revision>`.
    pub id: String,
    pub graph: String,
    pub proposal_id: String,
    pub revision: String,
    /// One of [`crate::proposal::STATUSES`].
    pub status: String,
    pub digest: String,
    /// The enumerated reviewers, ascending.
    pub reviewers: Vec<String>,
    pub expires_at_ms: Option<u64>,
    pub proposer_actor: String,
    pub created_at_ms: u64,
    /// The proposer's source labels captured at propose.
    pub source_labels: Vec<String>,
    pub op_count: u32,
}

/// One `kg_proposal_reviewers` row, without the author stamp
/// (`author_actor`, `author_client`) every server-written row carries.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ReviewerRow {
    /// `<proposal_id>/<revision>/<reviewer_actor>`.
    pub id: String,
    pub graph: String,
    pub reviewer_actor: String,
    pub proposal_id: String,
    pub revision: String,
    /// Always its revision's.
    pub status: String,
    pub proposer_actor: String,
    pub expires_at_ms: Option<u64>,
    pub created_at_ms: u64,
    pub op_count: u32,
}

/// An inbox row's id: `<proposal_id>/<revision>/<reviewer_actor>`. A
/// proposal id and a revision hold no `/`, so the id splits one way only.
#[must_use]
pub fn reviewer_row_id(proposal_id: &str, revision: &str, reviewer_actor: &str) -> String {
    format!("{proposal_id}/{revision}/{reviewer_actor}")
}

/// The inbox rows a revision holds: one per enumerated reviewer, in the
/// order of `reviewers`, each with the revision's status. A transition of
/// the revision rewrites exactly these rows, in its own transaction.
#[must_use]
pub fn reviewer_rows(revision: &Revision) -> Vec<ReviewerRow> {
    revision
        .reviewers
        .iter()
        .map(|reviewer| ReviewerRow {
            id: reviewer_row_id(&revision.proposal_id, &revision.revision, reviewer),
            graph: revision.graph.clone(),
            reviewer_actor: reviewer.clone(),
            proposal_id: revision.proposal_id.clone(),
            revision: revision.revision.clone(),
            status: revision.status.clone(),
            proposer_actor: revision.proposer_actor.clone(),
            expires_at_ms: revision.expires_at_ms,
            created_at_ms: revision.created_at_ms,
            op_count: revision.op_count,
        })
        .collect()
}

/// One command's own push of `kg_proposal_reviewers` rows, by the revisions
/// it writes them for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InboxPush<'a> {
    /// `graph.propose`: the new revision, and the open revision it
    /// supersedes (its `base_revision`), if any.
    Propose {
        revision: &'a Revision,
        superseded: Option<&'a Revision>,
    },
    /// `graph.decide`: the decided revision, whether it is approved,
    /// rejected, or found expired or stale.
    Decide { revision: &'a Revision },
}

/// The `kg_reviewer` values one command's own push may write: a
/// `graph.propose` push exactly the new revision's reviewers and the
/// superseded revision's, a `graph.decide` push exactly the decided
/// revision's. The same whoever pushes — a person, an agent or a tool —
/// and only for that command's own push: never a read scope, never any
/// other actor's value (the pusher's own included, unless enumerated).
#[must_use]
pub fn push_reviewer_values<'a>(push: &InboxPush<'a>) -> BTreeSet<&'a str> {
    let (revision, superseded) = match *push {
        InboxPush::Propose {
            revision,
            superseded,
        } => (revision, superseded),
        InboxPush::Decide { revision } => (revision, None),
    };
    revision
        .reviewers
        .iter()
        .chain(superseded.into_iter().flat_map(|r| r.reviewers.iter()))
        .map(String::as_str)
        .collect()
}

/// Whether `push` may write rows under every one of `writes` (`kg_reviewer`
/// values): each must be one of [`push_reviewer_values`].
#[must_use]
pub fn push_allows(push: &InboxPush<'_>, writes: &[String]) -> bool {
    let allowed = push_reviewer_values(push);
    writes.iter().all(|value| allowed.contains(value.as_str()))
}

/// What kind of caller asks.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CallerKind {
    /// A person's device: `context_id` null.
    Person,
    /// An agent instance or a tool identity: its own admitted context.
    Agent,
}

/// The caller of [`list`] as the server's authority answers for it now.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Caller {
    pub actor_id: String,
    pub kind: CallerKind,
    /// Whether the caller may read this graph now (a person's graph role;
    /// an agent's admitted context).
    pub reads_graph: bool,
    /// Whether the caller holds the reviewer role here now.
    pub reviewer: bool,
    /// The source labels the caller reads now.
    pub labels: Vec<String>,
}

/// Why [`list`] refuses: the wire's `operation.invalid_request`, or
/// `operation.forbidden` with code `forbidden` or `unsupported_version`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReadRefusal {
    InvalidRequest,
    Forbidden,
    UnsupportedVersion,
}

impl ReadRefusal {
    /// The stable code.
    #[must_use]
    pub fn code(self) -> &'static str {
        match self {
            Self::InvalidRequest => "invalid_request",
            Self::Forbidden => "forbidden",
            Self::UnsupportedVersion => "unsupported_version",
        }
    }
}

const MEMBERS: [&str; 4] = ["version", "context_id", "after", "limit"];

/// [`crate::wire::PROPOSALS`] on graph `graph` holding `revisions`, for
/// `caller` at `now_ms`.
pub fn list(
    graph: &str,
    revisions: &[Revision],
    caller: &Caller,
    params: &Value,
    now_ms: u64,
) -> Result<ProposalsPage, ReadRefusal> {
    let Value::Object(params) = params else {
        return Err(ReadRefusal::InvalidRequest);
    };
    if params.get("version").and_then(Value::as_u64) != Some(u64::from(CONTRACT_VERSION)) {
        return Err(ReadRefusal::UnsupportedVersion);
    }
    if params.keys().any(|key| !MEMBERS.contains(&key.as_str())) {
        return Err(ReadRefusal::InvalidRequest);
    }
    let Some(context_id) = params.get("context_id") else {
        return Err(ReadRefusal::InvalidRequest);
    };
    let after = match params.get("after") {
        None | Some(Value::Null) => None,
        Some(Value::String(after)) if is_revision_id(after) => Some(after.as_str()),
        Some(_) => return Err(ReadRefusal::InvalidRequest),
    };
    let limit = params
        .get("limit")
        .and_then(Value::as_u64)
        .filter(|n| (1..=u64::from(MAX_PROPOSALS_LIMIT)).contains(n))
        .and_then(|n| usize::try_from(n).ok())
        .ok_or(ReadRefusal::InvalidRequest)?;
    let context_ok = match caller.kind {
        CallerKind::Person => context_id.is_null(),
        CallerKind::Agent => context_id.as_str().is_some_and(is_ulid),
    };
    if !context_ok || !caller.reads_graph {
        return Err(ReadRefusal::Forbidden);
    }
    if caller.kind != CallerKind::Person || !caller.reviewer {
        return Ok(ProposalsPage {
            proposals: Vec::new(),
            next: None,
        });
    }
    let mut open: Vec<&Revision> = revisions
        .iter()
        .filter(|r| {
            r.graph == graph
                && r.status == OPEN
                && !expired(r.expires_at_ms, now_ms)
                && r.reviewers.contains(&caller.actor_id)
                && r.source_labels.iter().all(|l| caller.labels.contains(l))
                && after.is_none_or(|a| r.id.as_str() > a)
        })
        .collect();
    open.sort_by(|a, b| a.id.as_bytes().cmp(b.id.as_bytes()));
    open.truncate(limit);
    let proposals: Vec<ProposalSummary> = open
        .into_iter()
        .map(|r| ProposalSummary {
            id: r.id.clone(),
            proposal_id: r.proposal_id.clone(),
            revision: r.revision.clone(),
            digest: r.digest.clone(),
            reviewers: r.reviewers.clone(),
            expires_at_ms: r.expires_at_ms,
            proposer_actor: r.proposer_actor.clone(),
            created_at_ms: r.created_at_ms,
            op_count: r.op_count,
        })
        .collect();
    let next = if proposals.len() == limit {
        proposals.last().map(|s| s.id.clone())
    } else {
        None
    };
    Ok(ProposalsPage { proposals, next })
}
