//! The jobs module of keeper's runtime (story 123.7, rung `jobs`): the four
//! operations of `keeper-jobs-api`'s catalogue bound to one [`Jobs`] per
//! domain the composition root opened.
//!
//! The composition root opens (SR-5): it reads discovery, opens each held
//! domain's replica and hands this module the bindings. A domain with no
//! binding here is not held: asking for it is `NOT_FOUND`, and the answer
//! does not name it (DF/OQ-16, DF/OQ-18). Every call first sends what waits
//! in the asked domains' queues, as 122.4's verbs did; the answers are
//! `keeper-jobs`' view models.

use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use keeper_jobs_api::catalogue::{
    DomainTarget, JobIdInput, LsInput, SubmitInput, MODULE, OPERATIONS,
};
use keeper_jobs_api::model::RunsOn;
use keeper_private::Door;
use keeper_runtime_api::{
    Bindings, CallContext, Caller, Contributions, ErrorCode, Manifest, Module, OpError, Read, Write,
};
use serde_json::{json, Map, Value};

use crate::{Jobs, JobsError, Sent, SubmitRequest};

/// One domain's jobs on one agents server, as the composition root opened them.
pub struct JobsBinding {
    /// The agents server's base URL, as the device was paired with it.
    pub server: String,
    pub jobs: Jobs,
}

/// The jobs module.
pub struct JobsModule {
    bindings: Arc<Vec<JobsBinding>>,
    /// The same jobs for whoever is not the person: without those that name
    /// something marked private.
    lesser: Arc<Vec<JobsBinding>>,
}

fn lesser(bindings: &[JobsBinding], door: &Door) -> Arc<Vec<JobsBinding>> {
    let each = bindings.iter().map(|binding| JobsBinding {
        server: binding.server.clone(),
        jobs: binding
            .jobs
            .over(door.source(&binding.server, binding.jobs.source())),
    });
    Arc::new(each.collect())
}

impl JobsModule {
    /// The module over `bindings`, in the order discovery gave the domains.
    #[must_use]
    pub fn new(bindings: Vec<JobsBinding>) -> Self {
        Self {
            lesser: lesser(&bindings, &Door::unread()),
            bindings: Arc::new(bindings),
        }
    }

    /// The module with `door` between its jobs and whoever is not the person.
    #[must_use]
    pub fn behind(mut self, door: &Door) -> Self {
        self.lesser = lesser(&self.bindings, door);
        self
    }

    /// [`JobsModule::live`] for whoever is not the person.
    #[must_use]
    pub fn live_for_others(&self) -> keeper_graph_api::live::LivePart {
        crate::live::part(Arc::clone(&self.lesser))
    }

    /// The jobs as `caller` reads them.
    fn read_by(&self) -> impl Fn(&Caller) -> Arc<Vec<JobsBinding>> + Send + Sync + 'static {
        let (own, lesser) = (Arc::clone(&self.bindings), Arc::clone(&self.lesser));
        move |caller| Arc::clone(if caller.is_local() { &own } else { &lesser })
    }

    /// What the jobs of the same domains say now, at the graph's levels (D-78).
    #[must_use]
    pub fn live(&self) -> keeper_graph_api::live::LivePart {
        crate::live::part(Arc::clone(&self.bindings))
    }
}

/// The sentence a domain this device does not hold is refused with: it
/// never names the domain.
pub const NOT_HELD: &str = "This device holds no such domain.";
/// The sentence a job in none of the asked domains is refused with.
pub const UNKNOWN_JOB: &str = "No such job in your domains.";

pub(crate) fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|d| u64::try_from(d.as_millis()).ok())
        .unwrap_or(0)
}

fn not_held() -> OpError {
    OpError::new(ErrorCode::NotFound, "not_held", NOT_HELD)
}

fn unknown_job() -> OpError {
    OpError::new(ErrorCode::NotFound, "unknown_job", UNKNOWN_JOB)
}

fn usage(detail: &str) -> OpError {
    OpError::new(ErrorCode::InvalidArgument, "usage", detail)
}

/// The code and sentence of a [`JobsError`], as 122.4's verbs printed them.
fn code_of(error: &JobsError) -> (String, String) {
    match error {
        JobsError::Invalid(refusal) => (refusal.code().to_owned(), error.to_string()),
        JobsError::UnknownJob => ("unknown_job".to_owned(), UNKNOWN_JOB.to_owned()),
        JobsError::Storage(message) => ("storage".to_owned(), message.clone()),
        JobsError::Replica(keeper_ports::ReplicaError::Remote { code, message, .. })
            if code == keeper_private::BEHIND =>
        {
            (code.clone(), message.clone())
        }
        JobsError::Replica(replica) => ("replica".to_owned(), replica.to_string()),
        JobsError::Refused { code, sentence } => (code.clone(), sentence.clone()),
        JobsError::Unheard => ("offline".to_owned(), error.to_string()),
    }
}

fn op_error(error: &JobsError) -> OpError {
    let code = match error {
        JobsError::Invalid(_) => ErrorCode::InvalidArgument,
        JobsError::UnknownJob => ErrorCode::NotFound,
        JobsError::Storage(_) | JobsError::Replica(_) | JobsError::Unheard => {
            ErrorCode::Unavailable
        }
        JobsError::Refused { .. } => ErrorCode::Refused,
    };
    let (reason, detail) = code_of(error);
    OpError::new(code, reason, detail)
}

fn internal(error: &impl std::fmt::Display) -> OpError {
    OpError::new(ErrorCode::Internal, "client.error", error.to_string())
}

/// The bindings a call asks for: the named domain, or every one held.
fn chosen<'a>(
    bindings: &'a [JobsBinding],
    target: Option<&DomainTarget>,
) -> Result<Vec<&'a JobsBinding>, OpError> {
    match target {
        None => Ok(bindings.iter().collect()),
        Some(target) => bindings
            .iter()
            .find(|b| b.server == target.server && b.jobs.domain() == target.domain)
            .map(|b| vec![b])
            .ok_or_else(not_held),
    }
}

/// Send what waits in each chosen domain's queue; the domains that could
/// not be sent, each with why.
fn flush(chosen: &[&JobsBinding], now: u64) -> Vec<String> {
    chosen
        .iter()
        .filter_map(|b| {
            b.jobs
                .flush(now)
                .err()
                .map(|e| format!("{}: {e}", b.jobs.domain()))
        })
        .collect()
}

/// `answer` with `flush_error` beside it when a queue could not be sent.
fn with_flush_errors(mut answer: Map<String, Value>, errors: Vec<String>) -> Value {
    if !errors.is_empty() {
        answer.insert("flush_error".to_owned(), json!(errors));
    }
    Value::Object(answer)
}

fn object(value: Result<Value, serde_json::Error>) -> Result<Map<String, Value>, OpError> {
    match value {
        Ok(Value::Object(map)) => Ok(map),
        Ok(_) => Ok(Map::new()),
        Err(error) => Err(internal(&error)),
    }
}

/// `jobs.ls`: each asked domain's view model; a domain whose list cannot be
/// read is listed as its failure.
pub fn ls(bindings: &[JobsBinding], input: &LsInput) -> Result<Value, OpError> {
    ls_as(bindings, bindings, input, true)
}

fn is_behind(binding: &JobsBinding) -> bool {
    let arrears = binding.jobs.source().replica.arrears();
    arrears.behind || arrears.asking
}

/// [`ls`] of what of `bindings`' jobs `shown` has.
fn ls_as(
    bindings: &[JobsBinding],
    shown: &[JobsBinding],
    input: &LsInput,
    local: bool,
) -> Result<Value, OpError> {
    let now = now_ms();
    // Only flush domains that are not behind so a behind domain never leaks flush errors.
    let to_flush: Vec<&JobsBinding> = chosen(bindings, input.target.as_ref())?
        .into_iter()
        .filter(|b| local || !is_behind(b))
        .collect();
    let errors = flush(&to_flush, now);
    let chosen = chosen(shown, input.target.as_ref())?;
    let skip_behind = !local && chosen.len() > 1 && chosen.iter().any(|b| !is_behind(b));
    let mut saw_behind = false;
    let mut saw_healthy = false;
    let views: Vec<Value> = chosen
        .iter()
        .map(|b| {
            if !local && (skip_behind || saw_behind || saw_healthy) && is_behind(b) {
                return json!({
                    "ok": false,
                    "code": keeper_private::BEHIND,
                    "error": keeper_private::BEHIND_SENTENCE,
                });
            }
            match b.jobs.view(now) {
                Ok(vm) => {
                    saw_healthy = true;
                    serde_json::to_value(vm).unwrap_or_else(
                        |e| json!({"ok": false, "code": "client.error", "error": e.to_string()}),
                    )
                }
                Err(error) => {
                    let (code, message) = code_of(&error);
                    if code == keeper_private::BEHIND {
                        saw_behind = true;
                    }
                    json!({"ok": false, "code": code, "error": message})
                }
            }
        })
        .collect();
    let mut answer = Map::new();
    answer.insert("domains".to_owned(), Value::Array(views));
    Ok(with_flush_errors(answer, errors))
}

/// The first asked domain that holds `job_id`, with what `found` made of it.
/// A domain that is still fetching does not prevent checking other healthy
/// domains; if none holds `job_id`, the deferred error is returned instead of
/// `UnknownJob`.
fn find<T>(
    chosen: &[&JobsBinding],
    job_id: &str,
    local: bool,
    found: impl Fn(&Jobs) -> Result<T, JobsError>,
) -> Result<(String, T), OpError> {
    let skip_behind = !local && chosen.len() > 1 && chosen.iter().any(|b| !is_behind(b));
    let mut deferred: Option<OpError> = None;
    for b in chosen {
        if !local
            && (skip_behind
                || deferred
                    .as_ref()
                    .is_some_and(|e| e.reason == keeper_private::BEHIND))
            && is_behind(b)
        {
            deferred = Some(OpError::new(
                ErrorCode::Unavailable,
                keeper_private::BEHIND,
                keeper_private::BEHIND_SENTENCE,
            ));
            continue;
        }
        match b.jobs.show(job_id) {
            Ok(_) => {
                return found(&b.jobs)
                    .map(|t| (b.jobs.domain().to_owned(), t))
                    .map_err(|e| op_error(&e))
            }
            Err(JobsError::UnknownJob) => {}
            Err(error) => {
                let mapped = op_error(&error);
                if deferred.is_none() || mapped.reason == keeper_private::BEHIND {
                    deferred = Some(mapped);
                }
            }
        }
    }
    Err(deferred.unwrap_or_else(unknown_job))
}

/// `jobs.show`: the job, from the first asked domain that holds it.
pub fn show(bindings: &[JobsBinding], input: &JobIdInput) -> Result<Value, OpError> {
    show_as(bindings, bindings, input, true)
}

/// [`show`] of a job `shown` has.
fn show_as(
    bindings: &[JobsBinding],
    shown: &[JobsBinding],
    input: &JobIdInput,
    local: bool,
) -> Result<Value, OpError> {
    let now = now_ms();
    let to_flush: Vec<&JobsBinding> = chosen(bindings, input.target.as_ref())?
        .into_iter()
        .filter(|b| local || !is_behind(b))
        .collect();
    let errors = flush(&to_flush, now);
    let chosen = chosen(shown, input.target.as_ref())?;
    let (domain, detail) = find(&chosen, &input.job_id, local, |jobs| {
        jobs.show(&input.job_id)
    })?;
    let mut answer = Map::new();
    answer.insert("domain".to_owned(), Value::String(domain));
    answer.insert(
        "job".to_owned(),
        serde_json::to_value(detail).map_err(|e| internal(&e))?,
    );
    Ok(with_flush_errors(answer, errors))
}

fn sent_answer(domain: &str, sent: &Sent, errors: Vec<String>) -> Result<Value, OpError> {
    let mut answer = object(serde_json::to_value(sent))?;
    answer.insert("domain".to_owned(), Value::String(domain.to_owned()));
    Ok(with_flush_errors(answer, errors))
}

/// `jobs.submit`: queue the job in the named domain and send it.
pub fn submit(bindings: &[JobsBinding], input: SubmitInput) -> Result<Value, OpError> {
    let chosen = chosen(bindings, Some(&input.target))?;
    let Some(runs_on) = RunsOn::parse(&input.runs_on) else {
        return Err(usage("runs_on is server, any or node:<capability>"));
    };
    let now = now_ms();
    let errors = flush(&chosen, now);
    let Some(binding) = chosen.first() else {
        return Err(not_held());
    };
    let request = SubmitRequest {
        kind: input.kind,
        input: input.input,
        runs_on,
        max_attempts: input.max_attempts,
    };
    let sent = binding
        .jobs
        .submit(request, now)
        .map_err(|e| op_error(&e))?;
    sent_answer(binding.jobs.domain(), &sent, errors)
}

/// `jobs.cancel`: cancel the job, in the first asked domain that holds it.
pub fn cancel(bindings: &[JobsBinding], input: &JobIdInput) -> Result<Value, OpError> {
    let chosen = chosen(bindings, input.target.as_ref())?;
    let now = now_ms();
    let errors = flush(&chosen, now);
    let (domain, sent) = find(&chosen, &input.job_id, true, |jobs| {
        jobs.cancel(&input.job_id, now)
    })?;
    sent_answer(&domain, &sent, errors)
}

/// Run `f` over the bindings off the async workers: the replica's commands block.
async fn blocking<F>(bindings: &Arc<Vec<JobsBinding>>, f: F) -> Result<Value, OpError>
where
    F: FnOnce(&[JobsBinding]) -> Result<Value, OpError> + Send + 'static,
{
    let bindings = Arc::clone(bindings);
    tokio::task::spawn_blocking(move || f(&bindings))
        .await
        .map_err(|e| internal(&e))?
}

impl Module for JobsModule {
    fn manifest(&self) -> Manifest {
        Manifest {
            id: MODULE,
            requires: &[],
            operations: OPERATIONS,
            contributions: &Contributions::NONE,
        }
    }

    fn bind(&self, bindings: &mut Bindings) {
        let (held, read_by) = (Arc::clone(&self.bindings), self.read_by());
        bindings.read(
            "jobs.ls",
            move |context: CallContext<Read>, input: LsInput| {
                let local = context.caller().is_local();
                let (held, shown) = (Arc::clone(&held), read_by(context.caller()));
                async move { blocking(&held, move |b| ls_as(b, &shown, &input, local)).await }
            },
        );
        let (held, read_by) = (Arc::clone(&self.bindings), self.read_by());
        bindings.read(
            "jobs.show",
            move |context: CallContext<Read>, input: JobIdInput| {
                let local = context.caller().is_local();
                let (held, shown) = (Arc::clone(&held), read_by(context.caller()));
                async move { blocking(&held, move |b| show_as(b, &shown, &input, local)).await }
            },
        );
        let held = Arc::clone(&self.bindings);
        bindings.write(
            "jobs.submit",
            move |_: CallContext<Write>, input: SubmitInput| {
                let held = Arc::clone(&held);
                async move { blocking(&held, move |b| submit(b, input)).await }
            },
        );
        let held = Arc::clone(&self.bindings);
        bindings.write(
            "jobs.cancel",
            move |_: CallContext<Write>, input: JobIdInput| {
                let held = Arc::clone(&held);
                async move { blocking(&held, move |b| cancel(b, &input)).await }
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::vm::{
        ClientVm, DomainJobsVm, FailureVm, JobVm, JobsFreshness, PendingState, PendingVm,
        ResultRefVm, SubmitterVm, WorkflowJobLinkVm, WorkflowJobProposalVm, WorkflowJobQuestionVm,
        WorkflowJobVm,
    };
    use crate::{JobDetail, Outcome};
    use keeper_jobs_api::catalogue::{
        DomainJobsAnswer, JobDetailAnswer, LsAnswer, SentAnswer, ShowAnswer,
    };
    use keeper_jobs_api::model::JobState;
    use keeper_testkit::jobs::{JobsServer, Role};
    use serde::de::DeserializeOwned;

    const SERVER: &str = "https://hq.example";

    /// `value` reads back through `T` (unknown fields refused) to the same JSON.
    fn mirrors<T: DeserializeOwned + serde::Serialize>(value: &Value) {
        let read: T =
            serde_json::from_value(value.clone()).unwrap_or_else(|e| panic!("{e}: {value}"));
        assert_eq!(&serde_json::to_value(read).expect("json"), value);
    }

    fn job(full: bool) -> JobVm {
        let client = ClientVm {
            client_id: "c1".to_owned(),
            name: full.then(|| "Ana's laptop".to_owned()),
        };
        JobVm {
            id: "01JOB".to_owned(),
            kind: "test.annotate".to_owned(),
            state: if full {
                JobState::Failed
            } else {
                JobState::Queued
            },
            attempts: 1,
            max_attempts: 3,
            runs_on: "server".to_owned(),
            ran_on: full.then(|| client.clone()),
            submitter: SubmitterVm {
                actor_id: "ana".to_owned(),
                name: full.then(|| "Ana".to_owned()),
                client,
            },
            submitted_at_ms: 1,
            updated_at_ms: 2,
            ended_at_ms: full.then_some(3),
            cancel_requested_at_ms: full.then_some(4),
            result: full.then(|| ResultRefVm {
                blob_id: Some("sha256:00".to_owned()),
                bytes: 9,
            }),
            failure: full.then(|| FailureVm {
                code: "boom".to_owned(),
                sentence: Some("it broke".to_owned()),
            }),
            waiting: full.then(|| "waits for a server worker".to_owned()),
            cancel: full.then(|| "Cancel requested".to_owned()),
            note: full.then(|| "Step 2: checking links".to_owned()),
            can_cancel: !full,
            made_good: full,
            workflow: full.then(|| WorkflowJobVm {
                workflow_name: Some("inbox-triage".to_owned()),
                version: Some("1".to_owned()),
                run_id: Some("wf_01".to_owned()),
                state: Some("waiting".to_owned()),
                step: Some("Pick folder".to_owned()),
                url: Some("/linked/t3/remote/wf_01".to_owned()),
                question: Some(WorkflowJobQuestionVm {
                    id: "q_01".to_owned(),
                    prompt: "Move file?".to_owned(),
                    url: Some("/linked/t3/remote/wf_01?question=q_01".to_owned()),
                }),
                summary: Some("Tagged 1 item".to_owned()),
                links: vec![WorkflowJobLinkVm {
                    label: "Workflow run".to_owned(),
                    href: "/linked/t3/remote/wf_01".to_owned(),
                    kind: Some("run".to_owned()),
                }],
                proposals: vec![WorkflowJobProposalVm {
                    id: "p_01".to_owned(),
                    kind: "graph".to_owned(),
                    summary: Some("Tag item".to_owned()),
                }],
            }),
        }
    }

    /// The catalogue's answer schemas are the view models': every field of
    /// a domain's list, a job (each optional field set and unset), a pending
    /// command, a job's detail and a sent command reads back through its
    /// `*Answer` (unknown fields refused) to the same JSON.
    #[test]
    fn the_answer_schemas_are_the_view_models() {
        for (full, freshness) in [
            (true, JobsFreshness::Offline),
            (false, JobsFreshness::Local),
        ] {
            let vm = DomainJobsVm {
                domain: "neuradrive".to_owned(),
                freshness,
                as_of_ms: full.then_some(5),
                jobs: vec![job(full)],
                pending: vec![PendingVm {
                    request_id: "01REQ".to_owned(),
                    descriptor: "jobs.submit".to_owned(),
                    job_id: "01JOB".to_owned(),
                    kind: full.then(|| "test.annotate".to_owned()),
                    state: if full {
                        PendingState::Refused
                    } else {
                        PendingState::Pending
                    },
                    sentence: "queued".to_owned(),
                    code: full.then(|| "forbidden".to_owned()),
                    queued_at_ms: 6,
                }],
                capabilities: if full {
                    vec!["workflow".to_owned()]
                } else {
                    Vec::new()
                },
            };
            let value = serde_json::to_value(&vm).expect("json");
            mirrors::<DomainJobsAnswer>(&value);
            mirrors::<LsAnswer>(&json!({"domains": [value,
                {"ok": false, "code": "storage", "error": "disk"}]}));

            let detail = JobDetail {
                job: job(full),
                input: full.then(|| json!({"refs": [], "params": {}})),
                input_blob: full.then(|| json!({"blobId": "sha256:00", "byteLength": 1})),
                plan_blob: None,
                note: full.then(|| "a note".to_owned()),
                result: full.then(|| json!({"ok": 1})),
                effects: full.then(|| json!([])),
            };
            let value = serde_json::to_value(&detail).expect("json");
            mirrors::<JobDetailAnswer>(&value);
            mirrors::<ShowAnswer>(&json!({"domain": "neuradrive", "job": value,
                "flush_error": ["neuradrive: offline"]}));

            let sent = Sent {
                descriptor: "jobs.cancel",
                request_id: "01REQ".to_owned(),
                job_id: "01JOB".to_owned(),
                outcome: if full {
                    Outcome::Refused
                } else {
                    Outcome::Pending
                },
                code: full.then(|| "hq.job.cancel_requested".to_owned()),
                sentence: "s".to_owned(),
            };
            let errors = if full {
                vec!["x: y".to_owned()]
            } else {
                Vec::new()
            };
            mirrors::<SentAnswer>(&sent_answer("neuradrive", &sent, errors).expect("answer"));
        }
    }

    fn bound(server: &JobsServer, role: Role, dir: &std::path::Path) -> JobsBinding {
        let (source, _) = server.device("ana", "c-ana", role);
        JobsBinding {
            server: SERVER.to_owned(),
            jobs: Jobs::new(source, dir),
        }
    }

    fn target(domain: &str) -> DomainTarget {
        DomainTarget {
            server: SERVER.to_owned(),
            domain: domain.to_owned(),
        }
    }

    /// A domain with no binding is `NOT_FOUND` `not_held`, and the answer
    /// does not name it; the same name on another server is not held either.
    #[test]
    fn a_domain_not_held_is_not_found_without_its_name() {
        let server = JobsServer::new("neuradrive");
        let dir = tempfile::tempdir().expect("tempdir");
        let bindings = vec![bound(&server, Role::Editor, dir.path())];
        for asked in [
            target("tgdrive"),
            DomainTarget {
                server: "https://other.example".to_owned(),
                domain: "neuradrive".to_owned(),
            },
        ] {
            let error = ls(
                &bindings,
                &LsInput {
                    target: Some(asked.clone()),
                },
            )
            .expect_err("not held");
            assert_eq!(error.code, ErrorCode::NotFound);
            assert_eq!(error.reason, "not_held");
            assert_eq!(error.detail, NOT_HELD);
        }
        let listed = ls(&bindings, &LsInput { target: None }).expect("ls");
        assert_eq!(listed["domains"][0]["domain"], "neuradrive");
    }

    /// `jobs.submit` queues and sends the job in the named domain (accepted
    /// by the server), `jobs.ls` then lists it, and `jobs.show`/`jobs.cancel`
    /// of a job no asked domain holds are `unknown_job`.
    #[test]
    fn submit_ls_show_and_cancel_through_the_module() {
        let server = JobsServer::new("neuradrive");
        let dir = tempfile::tempdir().expect("tempdir");
        let bindings = vec![bound(&server, Role::Editor, dir.path())];
        let input: SubmitInput = serde_json::from_value(json!({
            "target": {"server": SERVER, "domain": "neuradrive"},
            "kind": "test.annotate",
            "input": {"refs": [], "params": {"tag": "x"}},
        }))
        .expect("input");
        let sent = submit(&bindings, input).expect("submit");
        assert_eq!(sent["outcome"], "accepted", "{sent}");
        assert_eq!(sent["domain"], "neuradrive");
        let job_id = sent["job_id"].as_str().expect("job id").to_owned();
        assert!(server.job(&job_id).is_some());

        let bad: SubmitInput = serde_json::from_value(json!({
            "target": {"server": SERVER, "domain": "neuradrive"},
            "kind": "test.annotate", "runs_on": "moon",
        }))
        .expect("input");
        assert_eq!(submit(&bindings, bad).expect_err("usage").reason, "usage");

        let none = JobIdInput {
            target: None,
            job_id: "01NONE".to_owned(),
        };
        assert_eq!(
            show(&bindings, &none).expect_err("unknown").reason,
            "unknown_job"
        );
        assert_eq!(
            cancel(&bindings, &none).expect_err("unknown").reason,
            "unknown_job"
        );
    }
}
