//! The jobs module's catalogue (story 123.7, rung `jobs`; DR-14): the four
//! verbs 122.4 wrote by hand, `jobs.ls` and `jobs.show` (read), and
//! `jobs.submit` and `jobs.cancel` (write, with no proposal form: under a
//! listener in `propose` mode they are refused, A-21 a).
//!
//! Behind the `catalogue` feature, off by default: keeper-hq pins this crate
//! and builds none of it (`scripts/check-catalogue-coverage.py`).
//!
//! The answers are the view models `keeper-jobs` builds (`DomainJobsVm`,
//! `JobDetail`, `Sent`); their shapes are described here by the `*Answer`
//! types, which `keeper-jobs`' tests hold to the view models, field for
//! field.

use keeper_runtime_api::{CliHint, Effect, Kind, OperationSpec, ProposalForm, Schema, Scope};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::command::JobInput;
use crate::model::JobState;

/// The module's id.
pub const MODULE: &str = "jobs";

/// `(server, domain)`: the one domain a caller asks about (SR-7).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct DomainTarget {
    /// The agents server's base URL, as the device was paired with it.
    pub server: String,
    /// The domain's name.
    pub domain: String,
}

/// `jobs.ls`' input.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LsInput {
    /// One domain only. A caller on keeper's socket always names it; from
    /// inside keeper, none lists every domain the device holds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<DomainTarget>,
}

/// `jobs.show`' and `jobs.cancel`'s input: one job, looked for in the named
/// domain, or in every domain held when none is named.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct JobIdInput {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub target: Option<DomainTarget>,
    /// The job's id.
    pub job_id: String,
}

fn runs_on_server() -> String {
    "server".to_owned()
}

const fn three_attempts() -> u32 {
    3
}

/// `jobs.submit`'s input: ask a domain to run a job of `kind`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SubmitInput {
    pub target: DomainTarget,
    /// The kind's name, as data.
    pub kind: String,
    /// The job's input, `{"refs": [...], "params": {...}}`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[schemars(extend("x-cli-flag" = "input"))]
    pub input: Option<JobInput>,
    /// Where it may run: `server`, `any` or `node:<capability>`.
    #[serde(default = "runs_on_server")]
    pub runs_on: String,
    /// How many attempts it may take.
    #[serde(default = "three_attempts")]
    pub max_attempts: u32,
}

/// How current a domain's list is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum FreshnessAnswer {
    Current,
    Offline,
    Local,
}

/// A client of the domain's directory.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ClientAnswer {
    pub client_id: String,
    pub name: Option<String>,
}

/// Who submitted a job.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SubmitterAnswer {
    pub actor_id: String,
    pub name: Option<String>,
    pub client: ClientAnswer,
}

/// A job's result, by reference; never its bytes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ResultRefAnswer {
    pub blob_id: Option<String>,
    pub bytes: u64,
}

/// A failure's code and the worker's sentence.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FailureAnswer {
    pub code: String,
    pub sentence: Option<String>,
}

/// A pending question reported in a `workflow.run` job's note.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkflowJobQuestionAnswer {
    pub id: String,
    pub prompt: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
}

/// A safe link produced in a `workflow.run` job's inline result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkflowJobLinkAnswer {
    pub label: String,
    pub href: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
}

/// A proposal referenced by a `workflow.run` job's inline result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkflowJobProposalAnswer {
    pub id: String,
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
}

/// Structured workflow progress, question and result for a `workflow.run` job.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorkflowJobAnswer {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workflow_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub run_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub state: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub step: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub question: Option<WorkflowJobQuestionAnswer>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub summary: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub links: Vec<WorkflowJobLinkAnswer>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub proposals: Vec<WorkflowJobProposalAnswer>,
}

/// One job.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct JobAnswer {
    pub id: String,
    pub kind: String,
    pub state: JobState,
    pub attempts: u32,
    pub max_attempts: u32,
    pub runs_on: String,
    pub ran_on: Option<ClientAnswer>,
    pub submitter: SubmitterAnswer,
    pub submitted_at_ms: u64,
    pub updated_at_ms: u64,
    pub ended_at_ms: Option<u64>,
    pub cancel_requested_at_ms: Option<u64>,
    pub result: Option<ResultRefAnswer>,
    pub failure: Option<FailureAnswer>,
    /// What it waits on that no claimant can take.
    pub waiting: Option<String>,
    pub cancel: Option<String>,
    /// The worker's current progress step, trimmed; absent when unset or blank.
    pub note: Option<String>,
    /// Whether this device's person may cancel the job now.
    pub can_cancel: bool,
    /// Structured workflow metadata when the job is a `workflow.run` or carries a
    /// `docs/jobs.md` workflow note.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workflow: Option<WorkflowJobAnswer>,
}

/// Where a command written on this device stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum CommandStateAnswer {
    Pending,
    Accepted,
    Refused,
}

/// A submit or cancel written on this device, its outcome not yet listed.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PendingAnswer {
    pub request_id: String,
    pub descriptor: String,
    pub job_id: String,
    pub kind: Option<String>,
    pub state: CommandStateAnswer,
    pub sentence: String,
    pub code: Option<String>,
    pub queued_at_ms: u64,
}

/// One domain's jobs, from its replica alone.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DomainJobsAnswer {
    pub domain: String,
    pub freshness: FreshnessAnswer,
    /// When this device last held the server's state; never, `null`.
    pub as_of_ms: Option<u64>,
    /// Most recently submitted first.
    pub jobs: Vec<JobAnswer>,
    pub pending: Vec<PendingAnswer>,
    /// Capabilities declared by runners in this domain.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub capabilities: Vec<String>,
}

/// A domain whose list could not be read.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct UnreadAnswer {
    /// Always `false`.
    pub ok: bool,
    pub code: String,
    pub error: String,
}

/// One domain of `jobs.ls`' answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(untagged)]
pub enum ListingAnswer {
    Jobs(DomainJobsAnswer),
    Unread(UnreadAnswer),
}

/// `jobs.ls`' answer: each domain asked for, in the order discovery gave.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct LsAnswer {
    pub domains: Vec<ListingAnswer>,
    /// The domains whose owed commands could not be sent first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub flush_error: Vec<String>,
}

/// One job with what is read of it on demand.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct JobDetailAnswer {
    pub job: JobAnswer,
    pub input: Option<Value>,
    pub input_blob: Option<Value>,
    pub plan_blob: Option<Value>,
    pub note: Option<String>,
    pub result: Option<Value>,
    pub effects: Option<Value>,
}

/// `jobs.show`' answer.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ShowAnswer {
    pub domain: String,
    pub job: JobDetailAnswer,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub flush_error: Vec<String>,
}

/// What became of a command when it was last sent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum OutcomeAnswer {
    /// No receipt: queued here, or sent and not answered.
    Pending,
    Accepted,
    /// The server refused it: `code` and `sentence` are the server's.
    Refused,
}

/// `jobs.submit`'s and `jobs.cancel`'s answer: the command's request and
/// outcome.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SentAnswer {
    pub domain: String,
    /// `jobs.submit` or `jobs.cancel`.
    pub descriptor: String,
    pub request_id: String,
    pub job_id: String,
    pub outcome: OutcomeAnswer,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    pub sentence: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub flush_error: Vec<String>,
}

fn ls_input() -> Schema {
    schemars::schema_for!(LsInput)
}

fn ls_answer() -> Schema {
    schemars::schema_for!(LsAnswer)
}

fn job_id_input() -> Schema {
    schemars::schema_for!(JobIdInput)
}

fn show_answer() -> Schema {
    schemars::schema_for!(ShowAnswer)
}

fn submit_input() -> Schema {
    schemars::schema_for!(SubmitInput)
}

fn sent_answer() -> Schema {
    schemars::schema_for!(SentAnswer)
}

/// An operation's input and output schemas.
type Schemas = (fn() -> Schema, fn() -> Schema);

/// One operation: every jobs operation addresses a domain at `/target`, has
/// no proposal form and no wire rule of its own.
const fn op(
    id: &'static str,
    (kind, effect): (Kind, Effect),
    summary: &'static str,
    (input, output): Schemas,
    cli: CliHint,
) -> OperationSpec {
    OperationSpec {
        id,
        kind,
        effect,
        summary,
        scope: Scope::Domain("/target"),
        proposal: ProposalForm::None,
        input,
        output,
        concise: &[],
        page: None,
        cli,
        wire_forbid: &[],
        wire_fix: &[],
        to_proposal: None,
        wire_refuse: None,
        wire_gate: None,
        vectors: &[],
    }
}

/// The jobs module's operations.
pub static OPERATIONS: &[OperationSpec] = &[
    op(
        "jobs.ls",
        (Kind::Query, Effect::Read),
        "the jobs of the domains the person holds, from their replicas: state, attempts, \
         where each runs and ran, who submitted it, times, result, and the commands still owed",
        (ls_input, ls_answer),
        CliHint {
            words: &["jobs", "ls"],
            positional: &[],
        },
    ),
    op(
        "jobs.show",
        (Kind::Query, Effect::Read),
        "one job with its input, plan, note, result and effects",
        (job_id_input, show_answer),
        CliHint {
            words: &["jobs", "show"],
            positional: &["/job_id"],
        },
    ),
    op(
        "jobs.submit",
        (Kind::Command, Effect::Write),
        "ask a domain to run a job of a kind; pending until the server's receipt",
        (submit_input, sent_answer),
        CliHint {
            words: &["jobs", "submit"],
            positional: &["/kind"],
        },
    ),
    op(
        "jobs.cancel",
        (Kind::Command, Effect::Write),
        "cancel a job the person submitted; pending until the server's receipt",
        (job_id_input, sent_answer),
        CliHint {
            words: &["jobs", "cancel"],
            positional: &["/job_id"],
        },
    ),
];
