//! The view model a person reads of a domain's jobs (UX-DR-E122-1): one
//! value the CLI prints under `--json` and the jobs view renders, so both
//! show the same thing (122.4-AC7). Every sentence is decided here; the view
//! only lays it out.

use std::collections::BTreeMap;

use keeper_jobs_api::model::{Job, JobClaim, JobState, RunsOn};
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::queue::{Entry, EntryState};

/// What a job waits on that no claimant can take now (122.4-AC5).
pub const WAITS_FOR_SERVER_WORKER: &str = "waits for a server worker";

/// The waiting sentence of a `node:<capability>` job. One that is listed was
/// taken by a domain whose node placement is on: any other refuses its submit
/// (`hq.job.node_placement_off`).
#[must_use]
pub fn waits_for_node(capability: &str) -> String {
    format!("waits for a node with {capability}")
}

/// A claimed job whose cancel the server recorded (122.4-AC4).
pub const CANCEL_REQUESTED: &str = "Cancel requested: it ends at the attempt's next renewal.";
/// A command written here that has not been sent yet.
pub const PENDING_UNSENT: &str =
    "Pending: not sent yet. It is sent when this device reaches the server.";
/// A command sent whose receipt has not come back.
pub const PENDING_SENT: &str = "Pending: sent, waiting for the server's receipt.";
/// A command the server accepted whose rows have not reached this device yet.
pub const ACCEPTED_NOT_HERE: &str = "Accepted: the job shows here after the next sync.";

/// How current a domain's list is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
pub enum JobsFreshness {
    /// The replica syncs now: what it holds is the server's, one round late at most.
    Current,
    /// The server is not reached: the last state held, as of `asOfMs`.
    Offline,
    /// This replica does not sync at all.
    Local,
}

/// Every domain the person holds, with its jobs.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct JobsVm {
    pub domains: Vec<DomainJobsVm>,
}

/// One domain's jobs, from its replica, and the commands this device still owes it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct DomainJobsVm {
    pub domain: String,
    pub freshness: JobsFreshness,
    /// When this device last held the server's state; never, `null`.
    #[ts(type = "number | null")]
    pub as_of_ms: Option<u64>,
    /// Its jobs, most recently submitted first.
    pub jobs: Vec<JobVm>,
    /// Submits and cancels written here whose outcome the list does not show yet.
    pub pending: Vec<PendingVm>,
}

/// One job.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct JobVm {
    pub id: String,
    pub kind: String,
    #[ts(
        type = "\"queued\" | \"claimed\" | \"succeeded\" | \"failed\" | \"cancelled\" | \"dead\""
    )]
    pub state: JobState,
    /// Acquisitions so far.
    pub attempts: u32,
    pub max_attempts: u32,
    /// `server`, `any` or `node:<capability>`.
    pub runs_on: String,
    /// The client holding, or that last held, its claim.
    pub ran_on: Option<ClientVm>,
    pub submitter: SubmitterVm,
    #[ts(type = "number")]
    pub submitted_at_ms: u64,
    #[ts(type = "number")]
    pub updated_at_ms: u64,
    #[ts(type = "number | null")]
    pub ended_at_ms: Option<u64>,
    #[ts(type = "number | null")]
    pub cancel_requested_at_ms: Option<u64>,
    /// What it produced, as a reference; never its bytes.
    pub result: Option<ResultRefVm>,
    /// Why it failed, as the worker said it.
    pub failure: Option<FailureVm>,
    /// What it waits on that no claimant can take (122.4-AC5).
    pub waiting: Option<String>,
    /// [`CANCEL_REQUESTED`] while a claimed job's cancel waits for its attempt.
    pub cancel: Option<String>,
    /// The worker's current progress step, trimmed; absent when unset or blank (C5-REQ-05).
    pub note: Option<String>,
    /// Whether this device's person may cancel the job now (C5-REQ-05).
    pub can_cancel: bool,
}

/// A client of the domain's directory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
#[ts(rename = "JobClientVm")]
pub struct ClientVm {
    pub client_id: String,
    /// Its name in the domain's directory; `null` while the directory is not here.
    pub name: Option<String>,
}

/// Who submitted a job.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
#[ts(rename = "JobSubmitterVm")]
pub struct SubmitterVm {
    pub actor_id: String,
    /// The actor's display name in the domain's directory, when it is here.
    pub name: Option<String>,
    pub client: ClientVm,
}

/// A job's result, by reference.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
#[ts(rename = "JobResultVm")]
pub struct ResultRefVm {
    /// The blob holding it; `null` for an inline result.
    pub blob_id: Option<String>,
    /// Its size: the blob's length, or the inline value's canonical bytes.
    #[ts(type = "number")]
    pub bytes: u64,
}

/// A failure's code and the worker's sentence.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
#[ts(rename = "JobFailureVm")]
pub struct FailureVm {
    pub code: String,
    pub sentence: Option<String>,
}

/// Where a command written here stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "snake_case")]
#[ts(export)]
#[ts(rename = "JobCommandState")]
pub enum PendingState {
    /// No receipt yet: never shown as accepted.
    Pending,
    /// The server's receipt accepted it; its rows are not here yet.
    Accepted,
    /// The server refused it: `sentence` is the server's.
    Refused,
}

/// A submit or cancel written on this device.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
#[ts(rename = "JobCommandVm")]
pub struct PendingVm {
    pub request_id: String,
    /// `jobs.submit` or `jobs.cancel`.
    pub descriptor: String,
    pub job_id: String,
    /// The kind a submit asked for.
    pub kind: Option<String>,
    pub state: PendingState,
    pub sentence: String,
    /// The server's code, on a refusal.
    pub code: Option<String>,
    #[ts(type = "number")]
    pub queued_at_ms: u64,
}

/// Names from a domain's directory: clients by id, actors by id.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Directory {
    pub clients: BTreeMap<String, String>,
    pub actors: BTreeMap<String, String>,
}

impl Directory {
    fn client(&self, client_id: &str) -> ClientVm {
        ClientVm {
            client_id: client_id.to_owned(),
            name: self.clients.get(client_id).cloned(),
        }
    }
}

/// What a job waits on that no claimant can take now: a queued job only.
#[must_use]
pub fn waiting(job: &Job) -> Option<String> {
    if job.state != JobState::Queued {
        return None;
    }
    Some(match &job.runs_on {
        RunsOn::Node(capability) => waits_for_node(capability),
        // No node of this device takes an `any` job: a server worker does.
        RunsOn::Server | RunsOn::Any => WAITS_FOR_SERVER_WORKER.to_owned(),
    })
}

/// One job's row as a person reads it.
#[must_use]
pub fn job_vm(
    job: &Job,
    claim: Option<&JobClaim>,
    directory: &Directory,
    viewer_actor: &str,
    cancel_pending: bool,
) -> JobVm {
    let result = match (&job.result_blob, &job.result) {
        (Some(blob), _) => Some(ResultRefVm {
            blob_id: Some(blob.blob_id.clone()),
            bytes: blob.byte_length,
        }),
        (None, Some(value)) => Some(ResultRefVm {
            blob_id: None,
            bytes: keeper_jobs_api::canonical(value).map_or(0, |bytes| bytes.len() as u64),
        }),
        (None, None) => None,
    };
    let cancel = (job.state == JobState::Claimed && job.cancel_requested_at_ms.is_some())
        .then(|| CANCEL_REQUESTED.to_owned());
    let note = job
        .note
        .as_deref()
        .map(str::trim)
        .filter(|text| !text.is_empty())
        .map(str::to_owned);
    let can_cancel = !job.state.is_terminal()
        && job.cancel_requested_at_ms.is_none()
        && !cancel_pending
        && job.submitter_actor == viewer_actor;
    JobVm {
        id: job.id.clone(),
        kind: job.kind.clone(),
        state: job.state,
        attempts: job.attempt,
        max_attempts: job.max_attempts,
        runs_on: job.runs_on.to_string(),
        ran_on: claim.map(|claim| directory.client(&claim.holder_client)),
        submitter: SubmitterVm {
            actor_id: job.submitter_actor.clone(),
            name: directory.actors.get(&job.submitter_actor).cloned(),
            client: directory.client(&job.submitter_client),
        },
        submitted_at_ms: job.submitted_at_ms,
        updated_at_ms: job.updated_at_ms,
        ended_at_ms: job.ended_at_ms,
        cancel_requested_at_ms: job.cancel_requested_at_ms,
        result,
        failure: job.error_code.as_ref().map(|code| FailureVm {
            code: code.clone(),
            sentence: job.error_sentence.clone(),
        }),
        waiting: waiting(job),
        cancel,
        note,
        can_cancel,
    }
}

/// A queued command as the list shows it; `None` once the list shows its
/// outcome (its job's row is here and reflects it).
#[must_use]
pub fn pending_vm(entry: &Entry, shown: Option<&Job>) -> Option<PendingVm> {
    let (state, sentence) = match entry.state {
        EntryState::Queued => (PendingState::Pending, PENDING_UNSENT.to_owned()),
        EntryState::Sent => (PendingState::Pending, PENDING_SENT.to_owned()),
        EntryState::Accepted => {
            if entry.reflected_by(shown) {
                return None;
            }
            (PendingState::Accepted, ACCEPTED_NOT_HERE.to_owned())
        }
        EntryState::Refused => (
            PendingState::Refused,
            entry
                .sentence
                .clone()
                .or_else(|| entry.code.clone())
                .unwrap_or_default(),
        ),
    };
    Some(PendingVm {
        request_id: entry.request_id.clone(),
        descriptor: entry.descriptor.as_str().to_owned(),
        job_id: entry.job_id.clone(),
        kind: entry.kind.clone(),
        state,
        sentence,
        code: entry.code.clone(),
        queued_at_ms: entry.queued_at_ms,
    })
}
