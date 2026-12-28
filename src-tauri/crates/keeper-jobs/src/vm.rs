//! The view model a person reads of a domain's jobs (UX-DR-E122-1): one
//! value the CLI prints under `--json` and the jobs view renders, so both
//! show the same thing (122.4-AC7). Every sentence is decided here; the view
//! only lays it out.

use std::collections::{BTreeMap, BTreeSet};

use keeper_jobs_api::model::{Job, JobClaim, JobState, RunsOn};
use serde::{Deserialize, Serialize};
use serde_json::Value;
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

/// Read-only snapshot of a domain's node placement switch (`GET /<domain>/jobs/placement`)
/// and any access refusal, used to tell a person before showing a workflow start form whether
/// the domain accepts `node:workflow` submissions (C5-REQ-12).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct JobsPlacementVm {
    pub domain: String,
    /// `Some(true)` when node placement is on, `Some(false)` when off, `None` when unreachable.
    pub node_placement: Option<bool>,
    /// True when the server answered `403 forbidden` to `GET /<domain>/jobs/placement`.
    pub forbidden: bool,
    /// The caller's role in this domain if reported by the server (`reader`, `editor`, `reviewer`, `owner`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub role: Option<String>,
}

/// Every domain the person holds, with its jobs.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct JobsVm {
    pub domains: Vec<DomainJobsVm>,
}

impl JobsVm {
    /// Whether `self` and `other` show the same state to a viewer: `as_of_ms`
    /// on a connected (`JobsFreshness::Current`) domain is only the read's
    /// wall clock and is not rendered, so it moving alone is no change.
    #[must_use]
    pub fn same_display(&self, other: &Self) -> bool {
        let Self { domains } = self;
        domains.len() == other.domains.len()
            && domains
                .iter()
                .zip(&other.domains)
                .all(|(a, b)| a.same_display(b))
    }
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
    /// Capabilities declared by runners in this domain (`job_capabilities`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[ts(optional, as = "Option<Vec<String>>")]
    pub capabilities: Vec<String>,
}

impl DomainJobsVm {
    #[must_use]
    pub fn same_display(&self, other: &Self) -> bool {
        let Self {
            domain,
            freshness,
            as_of_ms,
            jobs,
            pending,
            capabilities,
        } = self;
        let same_as_of = match (*freshness, other.freshness) {
            (JobsFreshness::Current, JobsFreshness::Current) => true,
            _ => *as_of_ms == other.as_of_ms,
        };
        same_as_of
            && *domain == other.domain
            && *freshness == other.freshness
            && *jobs == other.jobs
            && *pending == other.pending
            && *capabilities == other.capabilities
    }
}

/// A pending question reported in a `workflow.run` job's note (`docs/jobs.md`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct WorkflowJobQuestionVm {
    pub id: String,
    pub prompt: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub url: Option<String>,
}

/// A safe link produced in a `workflow.run` job's inline result (`docs/jobs.md`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct WorkflowJobLinkVm {
    pub label: String,
    pub href: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub kind: Option<String>,
}

/// A proposal referenced by a `workflow.run` job's inline result (`docs/jobs.md`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct WorkflowJobProposalVm {
    pub id: String,
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub summary: Option<String>,
}

/// Structured workflow progress, question and result extracted from a `workflow.run`
/// job (`keeper-hq/docs/jobs.md`, C5-REQ-10, C5-REQ-11). Every link has been checked
/// against the safe link prefixes (`/`, `https://`, `http://`, `keeper://`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct WorkflowJobVm {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub workflow_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub run_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub state: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub step: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub question: Option<WorkflowJobQuestionVm>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub summary: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub links: Vec<WorkflowJobLinkVm>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub proposals: Vec<WorkflowJobProposalVm>,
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
    /// For `workflow.run` notes shaped as `docs/jobs.md`, holds the step (and question) in words,
    /// never raw JSON.
    pub note: Option<String>,
    /// Whether this device's person may cancel the job now (C5-REQ-05).
    pub can_cancel: bool,
    /// It failed, and the same job of the same thing succeeded since: nothing of
    /// it is left to look at.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[ts(optional, as = "Option<bool>")]
    pub made_good: bool,
    /// Structured workflow metadata when the job is a `workflow.run` or carries a
    /// `docs/jobs.md` workflow note (C5-REQ-10, C5-REQ-11).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub workflow: Option<WorkflowJobVm>,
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

fn has_control_char(text: &str) -> bool {
    text.chars()
        .any(|c| (c as u32) < 0x20 || (c as u32) == 0x7f)
}

fn is_token_string(value: &str, max_bytes: usize) -> bool {
    !value.is_empty()
        && value.trim() == value
        && !has_control_char(value)
        && value.len() <= max_bytes
}

fn is_single_line(value: &str) -> bool {
    let trimmed = value.trim();
    !trimmed.is_empty() && !has_control_char(value)
}

/// Safe link prefixes fixed by `keeper-hq/docs/jobs.md`.
#[must_use]
pub fn is_safe_link(value: &str) -> bool {
    !value.is_empty()
        && value.trim() == value
        && !has_control_char(value)
        && !value.starts_with("//")
        && (value.starts_with('/')
            || value.starts_with("https://")
            || value.starts_with("http://")
            || value.starts_with("keeper://"))
}

fn collapse_whitespace(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Parsed `docs/jobs.md` workflow note.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedWorkflowNote {
    pub state: String,
    pub step: String,
    pub run_id: Option<String>,
    pub url: Option<String>,
    pub question: Option<WorkflowJobQuestionVm>,
}

impl ParsedWorkflowNote {
    /// Human-readable single-line wording for Jobs and Settings (never raw JSON).
    #[must_use]
    pub fn words(&self) -> String {
        match &self.question {
            Some(question) => {
                let prompt = collapse_whitespace(&question.prompt);
                if prompt.is_empty() || prompt == self.step {
                    self.step.clone()
                } else {
                    format!("{} — {prompt}", self.step)
                }
            }
            None => self.step.clone(),
        }
    }
}

/// Parse a `jobs.note` strictly matching `keeper-hq/docs/jobs.md`'s workflow note shape.
/// Returns `None` for any plain text note or JSON that does not match the contract.
#[must_use]
pub fn parse_workflow_note(raw: &str) -> Option<ParsedWorkflowNote> {
    let trimmed = raw.trim();
    if !trimmed.starts_with('{') {
        return None;
    }
    let Value::Object(obj) = serde_json::from_str::<Value>(trimmed).ok()? else {
        return None;
    };
    for key in obj.keys() {
        if !matches!(
            key.as_str(),
            "state" | "step" | "run_id" | "url" | "question"
        ) {
            return None;
        }
    }
    let state = obj.get("state")?.as_str()?;
    if !matches!(state, "starting" | "running" | "waiting") {
        return None;
    }
    let step = obj.get("step")?.as_str()?;
    if !is_single_line(step) {
        return None;
    }
    let run_id = match obj.get("run_id") {
        None => None,
        Some(Value::String(s)) if is_token_string(s, 128) => Some(s.clone()),
        Some(_) => return None,
    };
    let url = match obj.get("url") {
        None => None,
        Some(Value::String(s)) if is_safe_link(s) => Some(s.clone()),
        Some(_) => return None,
    };
    let question = match obj.get("question") {
        None => None,
        Some(_) if state != "waiting" => return None,
        Some(Value::Object(qobj)) => {
            for key in qobj.keys() {
                if !matches!(key.as_str(), "id" | "prompt" | "url") {
                    return None;
                }
            }
            let id = qobj.get("id")?.as_str()?;
            if !is_token_string(id, 128) {
                return None;
            }
            let prompt = qobj.get("prompt")?.as_str()?;
            if prompt.contains('\0') || prompt.trim().is_empty() {
                return None;
            }
            let qurl = match qobj.get("url") {
                None => None,
                Some(Value::String(s)) if is_safe_link(s) => Some(s.clone()),
                Some(_) => return None,
            };
            Some(WorkflowJobQuestionVm {
                id: id.to_owned(),
                prompt: prompt.trim().to_owned(),
                url: qurl,
            })
        }
        Some(_) => return None,
    };
    Some(ParsedWorkflowNote {
        state: state.to_owned(),
        step: step.trim().to_owned(),
        run_id,
        url,
        question,
    })
}

fn workflow_vm(job: &Job, parsed_note: Option<&ParsedWorkflowNote>) -> Option<WorkflowJobVm> {
    let is_workflow_job = job.kind == "workflow.run";
    if !is_workflow_job && parsed_note.is_none() {
        return None;
    }
    let mut vm = WorkflowJobVm::default();

    if let Some(params) = job
        .input
        .as_ref()
        .and_then(|v| v.get("params"))
        .and_then(Value::as_object)
    {
        if let Some(name) = params
            .get("workflow")
            .and_then(Value::as_str)
            .filter(|s| is_token_string(s, 128))
        {
            vm.workflow_name = Some(name.to_owned());
        }
        if let Some(version) = params
            .get("version")
            .and_then(Value::as_str)
            .filter(|s| is_token_string(s, 64))
        {
            vm.version = Some(version.to_owned());
        }
    }

    if let Some(note) = parsed_note {
        vm.state = Some(note.state.clone());
        vm.step = Some(note.step.clone());
        vm.run_id = note.run_id.clone();
        vm.url = note.url.clone();
        vm.question = note.question.clone();
    }

    if let Some(result) = job.result.as_ref().and_then(Value::as_object) {
        if let Some(state) = result
            .get("state")
            .and_then(Value::as_str)
            .filter(|s| matches!(*s, "completed" | "partial" | "cancelled"))
        {
            if job.state.is_terminal() || vm.state.is_none() {
                vm.state = Some(state.to_owned());
            }
        }
        if vm.workflow_name.is_none() {
            if let Some(name) = result
                .get("workflow")
                .and_then(Value::as_str)
                .filter(|s| is_token_string(s, 128))
            {
                vm.workflow_name = Some(name.to_owned());
            }
        }
        if vm.version.is_none() {
            if let Some(version) = result
                .get("version")
                .and_then(Value::as_str)
                .filter(|s| is_token_string(s, 64))
            {
                vm.version = Some(version.to_owned());
            }
        }
        if vm.run_id.is_none() {
            if let Some(run_id) = result
                .get("run_id")
                .and_then(Value::as_str)
                .filter(|s| is_token_string(s, 128))
            {
                vm.run_id = Some(run_id.to_owned());
            }
        }
        if let Some(summary) = result
            .get("summary")
            .and_then(Value::as_str)
            .filter(|s| !s.contains('\0') && !s.trim().is_empty())
        {
            vm.summary = Some(summary.trim().to_owned());
        }
        if let Some(links) = result.get("links").and_then(Value::as_array) {
            for item in links {
                let Some(obj) = item.as_object() else {
                    continue;
                };
                let Some(label) = obj
                    .get("label")
                    .and_then(Value::as_str)
                    .filter(|s| is_single_line(s))
                else {
                    continue;
                };
                let Some(href) = obj
                    .get("href")
                    .and_then(Value::as_str)
                    .filter(|s| is_safe_link(s))
                else {
                    continue;
                };
                let kind = obj
                    .get("kind")
                    .and_then(Value::as_str)
                    .filter(|k| matches!(*k, "run" | "thread" | "node" | "file" | "external"))
                    .map(str::to_owned);
                vm.links.push(WorkflowJobLinkVm {
                    label: label.trim().to_owned(),
                    href: href.to_owned(),
                    kind,
                });
            }
        }
        if let Some(proposals) = result.get("proposals").and_then(Value::as_array) {
            for item in proposals {
                let Some(obj) = item.as_object() else {
                    continue;
                };
                let Some(id) = obj
                    .get("id")
                    .and_then(Value::as_str)
                    .filter(|s| is_token_string(s, 128))
                else {
                    continue;
                };
                let Some(kind) = obj
                    .get("kind")
                    .and_then(Value::as_str)
                    .filter(|k| matches!(*k, "graph" | "file"))
                else {
                    continue;
                };
                let summary = obj
                    .get("summary")
                    .and_then(Value::as_str)
                    .filter(|s| !s.contains('\0') && !s.trim().is_empty())
                    .map(|s| s.trim().to_owned());
                vm.proposals.push(WorkflowJobProposalVm {
                    id: id.to_owned(),
                    kind: kind.to_owned(),
                    summary,
                });
            }
        }
    }

    Some(vm)
}

/// One job's row as a person reads it.
#[must_use]
pub fn job_vm(
    job: &Job,
    claim: Option<&JobClaim>,
    directory: &Directory,
    viewer_actor: &str,
    cancel_pending: bool,
    made_good: bool,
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
    let parsed_note = job.note.as_deref().and_then(parse_workflow_note);
    let note = match &parsed_note {
        Some(parsed) => Some(parsed.words()),
        None => job
            .note
            .as_deref()
            .map(str::trim)
            .filter(|text| !text.is_empty())
            .map(str::to_owned),
    };
    let workflow = workflow_vm(job, parsed_note.as_ref());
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
        made_good,
        workflow,
    }
}

/// What of a job's parameters says how, why or where it runs, and not what of.
/// `extractor` is none of them: a pass for one of them leaves out what only the
/// others read.
const ASIDE: [&str; 3] = ["reason", "runner", "concurrency"];

/// What `job` is of: its kind and its input but for [`ASIDE`]. `None` where the
/// input does not say: then no other job is known to be the same.
fn subject(job: &Job) -> Option<(&str, Vec<u8>)> {
    let mut input = job.input.clone()?;
    if let Some(params) = input.get_mut("params").and_then(Value::as_object_mut) {
        params.retain(|name, _| !ASIDE.contains(&name.as_str()));
    }
    let says = |name: &str| match input.get(name) {
        Some(Value::Object(members)) => !members.is_empty(),
        Some(Value::Array(items)) => !items.is_empty(),
        _ => false,
    };
    if !says("params") && !says("refs") {
        return None;
    }
    Some((&job.kind, keeper_jobs_api::canonical(&input).ok()?))
}

/// Whether `job` did all that was asked. A workflow that was cancelled where it
/// ran, or did a part alone, ends as any other, and its result alone says so.
fn did(job: &Job) -> bool {
    let state = job.result.as_ref().and_then(|result| result.get("state"));
    job.state == JobState::Succeeded
        && state
            .and_then(Value::as_str)
            .is_none_or(|state| state == "completed")
}

/// The failed ones of `jobs` that were made good: the same job, asked for by
/// anybody, has succeeded since.
#[must_use]
pub fn made_good<'j>(jobs: impl Iterator<Item = &'j Job> + Clone) -> BTreeSet<&'j str> {
    let ended = |job: &Job| job.ended_at_ms.unwrap_or(job.updated_at_ms);
    let mut failed: BTreeMap<(&str, Vec<u8>), Vec<&'j Job>> = BTreeMap::new();
    let is_failed = |job: &&Job| matches!(job.state, JobState::Failed | JobState::Dead);
    for job in jobs.clone().filter(is_failed) {
        if let Some(subject) = subject(job) {
            failed.entry(subject).or_default().push(job);
        }
    }
    let kinds: BTreeSet<&str> = failed.keys().map(|(kind, _)| *kind).collect();
    let mut good = BTreeSet::new();
    // Most often none failed, and then no input is read.
    for job in jobs.filter(|job| kinds.contains(job.kind.as_str()) && did(job)) {
        let same = subject(job).and_then(|subject| failed.get(&subject));
        let before = same.into_iter().flatten();
        good.extend(
            before
                .filter(|one| ended(one) <= ended(job))
                .map(|one| one.id.as_str()),
        );
    }
    good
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

#[cfg(test)]
mod tests {
    use serde_json::{json, Value};

    use super::{made_good, DomainJobsVm, Job, JobsFreshness, JobsVm};
    use crate::queue::tests::sample_job;

    fn ended(id: &str, state: &str, at_ms: u64, params: Value) -> Job {
        let mut job = sample_job(state, 1);
        job.id = id.to_owned();
        job.input = Some(json!({"refs": [], "params": params}));
        job.ended_at_ms = Some(at_ms);
        job
    }

    /// A failed job is made good by a later one of the same thing, whoever asked for it, why and
    /// where it ran, and by no other: not of another folder, not of another kind, not by one for a
    /// part of what is in it, not by one before it, and not by one that was cancelled or did a part.
    #[test]
    fn a_failed_job_is_made_good_by_the_same_one_alone() {
        let of = |folder: &str, reason: &str| json!({"folder": folder, "reason": reason});
        let aside = json!({"folder": "a", "runner": "one", "concurrency": 8});
        let part = json!({"folder": "part", "extractor": "pdf"});
        let mut other_kind = ended("kind-ok", "succeeded", 9, of("c", "hand"));
        other_kind.kind = "test.other".to_owned();
        let mut cancelled = ended("cancelled", "succeeded", 9, of("d", "hand"));
        cancelled.result = Some(json!({"state": "cancelled"}));
        let mut partial = ended("partial", "succeeded", 9, of("f", "hand"));
        partial.result = Some(json!({"state": "partial"}));
        let mut completed = ended("completed", "succeeded", 9, of("e", "hand"));
        completed.result = Some(json!({"state": "completed"}));
        let refs = |id: &str, state: &str, of: &str| {
            let mut job = ended(id, state, 5, json!({"reason": id}));
            job.input = Some(json!({"refs": [of], "params": {"reason": id}}));
            job
        };
        let jobs = [
            ended("a", "failed", 5, of("a", "hand")),
            ended("a-dead", "dead", 6, of("a", "clock")),
            ended("a-late", "failed", 8, of("a", "hand")),
            ended("a-ok", "succeeded", 7, aside),
            ended("b", "failed", 5, of("b", "hand")),
            ended("c", "failed", 5, of("c", "hand")),
            other_kind,
            ended("d", "failed", 5, of("d", "hand")),
            cancelled,
            ended("f", "failed", 5, of("f", "hand")),
            partial,
            ended("e", "failed", 5, of("e", "hand")),
            completed,
            ended("part", "failed", 5, of("part", "hand")),
            ended("part-ok", "succeeded", 9, part),
            ended("unsaid", "failed", 1, json!({"reason": "hand"})),
            ended("unsaid-ok", "succeeded", 9, json!({"reason": "hand"})),
            refs("ref", "failed", "one"),
            refs("ref-ok", "succeeded", "one"),
            refs("ref-other", "failed", "two"),
            ended("run", "claimed", 1, of("a", "hand")),
        ];
        let good: Vec<&str> = made_good(jobs.iter()).into_iter().collect();
        assert_eq!(good, ["a", "a-dead", "e", "ref"]);
    }

    fn domain(freshness: JobsFreshness, as_of_ms: Option<u64>) -> DomainJobsVm {
        DomainJobsVm {
            domain: "own".to_owned(),
            freshness,
            as_of_ms,
            jobs: Vec::new(),
            pending: Vec::new(),
            capabilities: Vec::new(),
        }
    }

    #[test]
    fn same_display_ignores_as_of_ms_only_for_current_domains() {
        let a = JobsVm {
            domains: vec![domain(JobsFreshness::Current, Some(1_000))],
        };
        let b = JobsVm {
            domains: vec![domain(JobsFreshness::Current, Some(9_000))],
        };
        assert!(
            a.same_display(&b),
            "connected wall-clock ticks alone are not a display change"
        );

        let offline_a = JobsVm {
            domains: vec![domain(JobsFreshness::Offline, Some(1_000))],
        };
        let offline_b = JobsVm {
            domains: vec![domain(JobsFreshness::Offline, Some(9_000))],
        };
        assert!(
            !offline_a.same_display(&offline_b),
            "offline as_of_ms changes must still emit"
        );

        assert!(
            !a.same_display(&offline_a),
            "freshness transitions must emit"
        );

        let mut with_cap = b.clone();
        with_cap.domains[0]
            .capabilities
            .push("connection".to_owned());
        assert!(!a.same_display(&with_cap), "capability changes must emit");
    }
}
