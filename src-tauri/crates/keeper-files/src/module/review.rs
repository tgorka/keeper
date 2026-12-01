//! The files module's second half (story 123.7, rung `files-propose`): the
//! review verbs 116.6 wrote by hand — history, proposals, a proposal,
//! the unreviewed feed, a reversal's preview, a proposal, a decision, an
//! acknowledgement and a reversal — as the module's operations. Their
//! answers are the JSON those verbs printed, without `ok`; a failure keeps
//! its structured fields in the error's data.

use keeper_files_api::catalogue::{
    AcknowledgeInput, DecideInput, EventInput, HistoryInput, ProposalInput, ProposalsInput,
    ProposeInput, UnreviewedInput,
};
use keeper_files_api::history::{HistoryFilter, HistoryParams};
use keeper_files_api::review::PAGE_MAX;
use keeper_files_api::rows::{OriginClass, Outcome, Proposal};
use keeper_files_api::wire::{Decision, Verdict};
use keeper_runtime_api::{ErrorCode, OpError};
use serde_json::{json, Value};

use super::{op_error, proposed_answer, reviewers, source_of, target, usage};
use crate::{Change, Committed, Files};

fn not_found(detail: &str) -> OpError {
    OpError::new(ErrorCode::NotFound, "not_found", detail)
}

fn committed_answer(committed: &Committed) -> Value {
    json!({
        "outcome": "accepted",
        "request_id": committed.request_id,
        "event_id": committed.event_id,
        "seq": committed.seq,
    })
}

fn latest_revision(revisions: &[Proposal]) -> Option<&Proposal> {
    revisions
        .iter()
        .max_by_key(|rev| rev.revision.parse::<u64>().unwrap_or(0))
}

fn parse_origin(value: &str) -> Result<OriginClass, OpError> {
    match value {
        "human" => Ok(OriginClass::Human),
        "agent" => Ok(OriginClass::Agent),
        "tool" => Ok(OriginClass::Tool),
        "import" => Ok(OriginClass::Import),
        "job" => Ok(OriginClass::Job),
        _ => Err(usage(&format!(
            "unknown --origin {value:?}; expected human, agent, tool, import or job"
        ))),
    }
}

/// `files.propose`: a put proposed, as `put --propose` proposes it.
///
/// # Errors
/// A usage error, or the proposal fails.
pub fn propose(files: &Files, input: &ProposeInput) -> Result<Value, OpError> {
    let at = target(
        input.drive.as_ref(),
        input.entry.as_ref(),
        input.path.as_ref(),
    )?;
    let file = source_of(files, input.file.as_ref(), input.content.as_ref())?;
    let reviewers = reviewers(input.reviewers_role, &input.reviewers)?;
    let proposed = files
        .propose(
            &Change::Put { file, target: at },
            &reviewers,
            input.expires_at_ms,
            input.change_set.as_deref(),
        )
        .map_err(|e| op_error(&e))?;
    Ok(proposed_answer(&proposed))
}

/// `files.proposals`.
///
/// # Errors
/// The proposals cannot be read.
pub fn proposals(files: &Files, input: &ProposalsInput) -> Result<Value, OpError> {
    let change_set = input.change_set.as_deref();
    let list = if input.mine {
        let mut own = files.own_proposals().map_err(|e| op_error(&e))?;
        if let Some(cs_id) = change_set {
            own.retain(|p| p.change_set_id.as_deref() == Some(cs_id));
        }
        own
    } else {
        files.proposals(change_set).map_err(|e| op_error(&e))?
    };
    Ok(json!({ "proposals": list }))
}

/// `files.proposal`.
///
/// # Errors
/// The proposal cannot be read, or its files fetched.
pub fn proposal(files: &Files, input: &ProposalInput) -> Result<Value, OpError> {
    let revisions = files.proposal(&input.id).map_err(|e| op_error(&e))?;
    let opened = match latest_revision(&revisions).filter(|_| input.open) {
        Some(latest) => files
            .open_revision(latest)
            .map_err(|e| op_error(&e))?
            .into_iter()
            .map(|item| {
                json!({
                    "entry_id": item.entry_id,
                    "content_id": item.content_id,
                    "size": item.size,
                    "file": item.file,
                    "fetched": item.fetched,
                })
            })
            .collect::<Vec<_>>(),
        None => Vec::new(),
    };
    Ok(json!({
        "proposal_id": input.id,
        "revisions": revisions,
        "opened": opened,
    }))
}

/// `files.decide`: the named revisions, each with the digest of that
/// revision only, or every open proposal of a change set.
///
/// # Errors
/// A usage error; a revision that is not there; the decision fails. A
/// decision the server rejects is `REFUSED`, its receipt in the data.
pub fn decide(files: &Files, input: &DecideInput) -> Result<Value, OpError> {
    let verdict = match (input.approve, input.reject) {
        (true, false) => Verdict::Approve,
        (false, true) => Verdict::Reject,
        _ => return Err(usage("pass exactly one of --approve or --reject")),
    };
    let decisions: Vec<Decision> = match (input.ids.is_empty(), input.change_set.as_deref()) {
        (false, None) => {
            let mut out = Vec::with_capacity(input.ids.len());
            for named in &input.ids {
                let (id, revision) = named
                    .split_once('/')
                    .filter(|(id, rev)| !id.is_empty() && !rev.is_empty())
                    .ok_or_else(|| {
                        usage(&format!(
                            "name the revision you reviewed as <proposal_id>/<revision>, \
                             not {named}"
                        ))
                    })?;
                let revisions = files.proposal(id).map_err(|e| op_error(&e))?;
                let named_revision = revisions
                    .iter()
                    .find(|rev| rev.revision == revision)
                    .ok_or_else(|| not_found(&format!("no proposal revision {named}")))?;
                out.push(Decision {
                    proposal_id: named_revision.proposal_id.clone(),
                    proposal_revision: named_revision.revision.clone(),
                    proposal_digest: named_revision.digest.clone(),
                    decision: verdict,
                });
            }
            out
        }
        (true, Some(cs_id)) => {
            let list = files.proposals(Some(cs_id)).map_err(|e| op_error(&e))?;
            if list.is_empty() {
                return Err(not_found(&format!(
                    "no open proposals in change set {cs_id}"
                )));
            }
            list.into_iter()
                .map(|rev| Decision {
                    proposal_id: rev.proposal_id,
                    proposal_revision: rev.revision,
                    proposal_digest: rev.digest,
                    decision: verdict,
                })
                .collect()
        }
        _ => return Err(usage("pass proposal ids or --change-set <id>, not both")),
    };
    let receipt = files.decide(decisions).map_err(|e| op_error(&e))?;
    if receipt.outcome == Outcome::Rejected {
        let code = receipt
            .code
            .and_then(|c| serde_json::to_value(c).ok())
            .and_then(|v| v.as_str().map(str::to_owned))
            .unwrap_or_else(|| "rejected".to_owned());
        let sentence = format!("decision rejected: {code}");
        return Err(
            OpError::new(ErrorCode::Refused, code, sentence).with_data(json!({
                "outcome": receipt.outcome,
                "event_id": receipt.event_id,
                "seq": receipt.seq,
                "items": receipt.detail,
            })),
        );
    }
    Ok(json!({
        "outcome": receipt.outcome,
        "code": receipt.code,
        "event_id": receipt.event_id,
        "seq": receipt.seq,
        "items": receipt.detail,
    }))
}

/// `files.unreviewed`.
///
/// # Errors
/// The feed cannot be read.
pub fn unreviewed(files: &Files, input: &UnreviewedInput) -> Result<Value, OpError> {
    let page = files
        .unreviewed(&input.after, input.limit, input.change_set.as_deref())
        .map_err(|e| op_error(&e))?;
    Ok(json!({
        "events": page.events,
        "scanned_through": page.scanned_through,
    }))
}

/// `files.acknowledge`: the named events, or every unreviewed event of a
/// change set, read page by page.
///
/// # Errors
/// A usage error, or the acknowledgement fails.
pub fn acknowledge(files: &Files, input: &AcknowledgeInput) -> Result<Value, OpError> {
    let targets: Vec<String> = match (input.ids.is_empty(), input.change_set.as_deref()) {
        (false, None) => input.ids.clone(),
        (true, Some(cs_id)) => {
            let mut cursor = "0".to_owned();
            let mut collected = Vec::new();
            let page_cap = usize::try_from(PAGE_MAX).unwrap_or(100);
            loop {
                let page = files
                    .unreviewed(&cursor, PAGE_MAX, Some(cs_id))
                    .map_err(|e| op_error(&e))?;
                let full = page.events.len() >= page_cap;
                collected.extend(page.events.into_iter().map(|item| item.event.id));
                if !full || page.scanned_through == cursor {
                    break;
                }
                cursor = page.scanned_through;
            }
            collected
        }
        _ => return Err(usage("pass event ids or --change-set <id>, not both")),
    };
    let committed = files.acknowledge(&targets).map_err(|e| op_error(&e))?;
    Ok(json!({
        "outcome": "accepted",
        "request_id": committed.request_id,
        "event_id": committed.event_id,
        "seq": committed.seq,
        "targets": targets,
    }))
}

/// `files.preview_reversal`.
///
/// # Errors
/// The preview cannot be read.
pub fn preview_reversal(files: &Files, input: &EventInput) -> Result<Value, OpError> {
    let preview = files
        .preview_reversal(&input.event_id)
        .map_err(|e| op_error(&e))?;
    serde_json::to_value(&preview)
        .map_err(|e| OpError::new(ErrorCode::Internal, "storage", e.to_string()))
}

/// `files.reverse`.
///
/// # Errors
/// The reversal fails.
pub fn reverse(files: &Files, input: &EventInput) -> Result<Value, OpError> {
    let committed = files.reverse(&input.event_id).map_err(|e| op_error(&e))?;
    Ok(committed_answer(&committed))
}

/// `files.history`. A change set is filtered here (`change_set_history`),
/// so it works against a server older than the history's own filter.
///
/// # Errors
/// A usage error, or the history cannot be read.
pub fn history(files: &Files, input: &HistoryInput) -> Result<Value, OpError> {
    let origin_class = input.origin.as_deref().map(parse_origin).transpose()?;
    let filter = HistoryFilter {
        entity_id: input.entity.clone(),
        actor_id: input.actor.clone(),
        origin_class,
        change_set_id: None,
    };
    let page = match input.change_set.as_deref() {
        Some(cs_id) => files.change_set_history(&input.after, &filter, cs_id),
        None => files.history(&HistoryParams {
            version: 1,
            after: input.after.clone(),
            limit: input.limit,
            filter,
        }),
    }
    .map_err(|e| op_error(&e))?;
    Ok(json!({
        "events": page.events,
        "scanned_through": page.scanned_through,
    }))
}
