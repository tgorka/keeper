//! A worker's half: what a client that runs jobs sends for them, beside what
//! a person sends (graph-modules E11 S1).
//!
//! `jobs.declare_capability`, `jobs.claim` and `jobs.renew` say something
//! about now, so they are sent once and never queued: one the server did not
//! hear is asked again by whoever asked. `jobs.complete` and `jobs.fail` end
//! an attempt's work and wait in the queue like a submit, under their own
//! request ids, until the server has judged them.
//!
//! The attempt a claim gives is read from the job's claim row once it is here:
//! the transport's answer names none.

use std::time::{Duration, Instant};

use keeper_jobs_api::command::{check, Descriptor};
use keeper_jobs_api::model::{AttemptId, Job, JobClaim, JobState};
use keeper_jobs_api::{page, Refusal, CONTRACT_VERSION, LIMITS};
use keeper_ports::{ReplicaError, Unit};
use serde_json::{json, Value};

use crate::queue::{Entry, EntryState};
use crate::{DomainRows, Jobs, JobsError, Sent, SubmitRequest, NODES_VARIABLE, PAGE_VARIABLE};

/// The server's codes for a job are the contract's behind this.
const CODE_PREFIX: &str = "hq.job.";
/// How often the replica is asked whether a claim's row is here.
const CLAIM_POLL: Duration = Duration::from_millis(50);

/// What became of a claim.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Taken {
    /// The job is this client's, under this attempt.
    Held(AttemptId),
    /// It is not to be had: the contract's code for why.
    Missed(String),
}

/// `code` as the contract writes it.
#[must_use]
pub fn plain_code(code: &str) -> &str {
    code.strip_prefix(CODE_PREFIX).unwrap_or(code)
}

/// The codes that speak of this one job now. Any other refusal is of the
/// caller, and will be the same for the next job.
fn is_of_the_job(code: &str) -> bool {
    [
        Refusal::UnknownJob,
        Refusal::Terminal,
        Refusal::Conflict,
        Refusal::NotDue,
        Refusal::AttemptsExhausted,
        Refusal::CancelRequested,
    ]
    .iter()
    .any(|refusal| refusal.code() == code)
}

/// Each job with its claim.
fn with_claims((jobs, mut claims): DomainRows) -> Vec<(Job, Option<JobClaim>)> {
    jobs.into_values()
        .map(|job| {
            let claim = claims.remove(&job.id);
            (job, claim)
        })
        .collect()
}

impl Jobs {
    /// The units a worker's replica of `domain` holds at `now_ms`: the open
    /// jobs, the ones that ended this month and the one before (so the end of
    /// a daily job is known on the first of a month), and what each client
    /// declared.
    #[must_use]
    pub fn worker_units(domain: &str, now_ms: u64) -> Vec<Unit> {
        let mut units: Vec<Unit> = Self::pages(domain, now_ms)
            .iter()
            .map(|page| Unit::of(PAGE_VARIABLE, page))
            .collect();
        units.push(Unit::of(NODES_VARIABLE, domain));
        units
    }

    /// The pages of [`Jobs::worker_units`].
    #[must_use]
    pub fn pages(domain: &str, now_ms: u64) -> Vec<String> {
        const DAY_MS: u64 = 24 * 3_600 * 1_000;
        let this = page::month(domain, now_ms);
        let before = (1..=31)
            .map(|days| page::month(domain, now_ms.saturating_sub(days * DAY_MS)))
            .find(|month| *month != this);
        [page::open(domain), this]
            .into_iter()
            .chain(before)
            .collect()
    }

    /// The domain's jobs and their claims, as this device holds them.
    pub fn jobs(&self) -> Result<Vec<(Job, Option<JobClaim>)>, JobsError> {
        self.rows().map(with_claims)
    }

    /// [`Jobs::jobs`] of one kind.
    pub fn jobs_of(&self, kind: &str) -> Result<Vec<(Job, Option<JobClaim>)>, JobsError> {
        self.rows_of(Some(kind)).map(with_claims)
    }

    /// The submits of `kind` written on this device whose job is not among its
    /// rows: those the server has not judged, and those it refused.
    pub fn submits(&self, kind: &str) -> Result<Vec<Entry>, JobsError> {
        let mut commands = self.kept()?.commands;
        commands.retain(|entry| {
            entry.descriptor == Descriptor::Submit && entry.kind.as_deref() == Some(kind)
        });
        if !commands.is_empty() {
            let (jobs, _) = self.rows_of(Some(kind))?;
            commands.retain(|entry| !jobs.contains_key(&entry.job_id));
        }
        Ok(commands)
    }

    /// The commands the server has not judged yet, and those it accepted
    /// whose effect is not in this device's rows yet.
    pub fn unsettled(&self) -> Result<Vec<Entry>, JobsError> {
        let (jobs, _) = self.rows()?;
        let mut commands = self.kept()?.commands;
        commands.retain(|entry| match entry.state {
            EntryState::Queued | EntryState::Sent => true,
            EntryState::Accepted => !entry.reflected_by(jobs.get(&entry.job_id)),
            EntryState::Refused => false,
        });
        Ok(commands)
    }

    /// Drop the refused commands from the queue. A person's list shows them for
    /// a week; a worker was told already, and asks again and again.
    pub fn forget_refused(&self) -> Result<(), JobsError> {
        let _file = self.file_locked();
        let mut kept = self.kept()?;
        let before = kept.commands.len();
        kept.commands
            .retain(|entry| entry.state != EntryState::Refused);
        if kept.commands.len() == before {
            return Ok(());
        }
        self.queue.save(&kept)
    }

    /// The capabilities this client declared here, as this device holds them.
    pub fn declared(&self) -> Result<Vec<String>, JobsError> {
        let id = keeper_jobs_api::model::client_scope(&self.source.actor, &self.source.client);
        let rows = self
            .source
            .replica
            .query("SELECT * FROM job_capabilities", &[])?;
        let held = rows
            .iter()
            .find(|row| row.get("id").and_then(Value::as_str) == Some(&id))
            .and_then(|row| match row.get("capabilities")? {
                Value::String(text) => serde_json::from_str(text).ok(),
                other => serde_json::from_value(other.clone()).ok(),
            });
        Ok(held.unwrap_or_default())
    }

    /// Declare `capability` beside what this client declared before, unless
    /// it stands already.
    pub fn declare(&self, capability: &str) -> Result<(), JobsError> {
        let mut capabilities = self.declared()?;
        if capabilities.iter().any(|held| held == capability) {
            return Ok(());
        }
        capabilities.push(capability.to_owned());
        self.send_now(
            Descriptor::DeclareCapability,
            json!({ "capabilities": capabilities }),
        )
    }

    /// [`Jobs::submit`] under a job id the caller chose: the same id twice is
    /// one job, and the second submit is refused `job_exists`.
    pub fn submit_as(
        &self,
        job_id: &str,
        request: SubmitRequest,
        now_ms: u64,
    ) -> Result<Sent, JobsError> {
        self.submit_job(job_id.to_owned(), request, now_ms)
    }

    /// Take `job_id` for `lease_ms`, waiting at most `wait` for the claim's
    /// row. One the server gave to nobody because the claim ended the job (it
    /// was cancelled, or its last attempt is spent) is missed.
    pub fn claim(&self, job_id: &str, lease_ms: u64, wait: Duration) -> Result<Taken, JobsError> {
        let (_, claims) = self.rows()?;
        let before = claims.get(job_id).map_or(0, |claim| claim.revision);
        let payload = json!({
            "job_id": job_id, "expected_claim_revision": before, "lease_ms": lease_ms,
        });
        match self.send_now(Descriptor::Claim, payload) {
            Ok(()) => {}
            Err(JobsError::Refused { code, .. }) if is_of_the_job(&code) => {
                return Ok(Taken::Missed(code));
            }
            Err(error) => return Err(error),
        }
        let started = Instant::now();
        loop {
            let (jobs, claims) = self.rows()?;
            if let Some(job) = jobs.get(job_id).filter(|job| job.state.is_terminal()) {
                let code = match job.state {
                    JobState::Cancelled => Refusal::CancelRequested,
                    JobState::Dead => Refusal::AttemptsExhausted,
                    _ => Refusal::Terminal,
                };
                return Ok(Taken::Missed(code.code().to_owned()));
            }
            if let Some(claim) = claims.get(job_id).filter(|claim| claim.revision > before) {
                return Ok(if self.is_mine(claim) {
                    Taken::Held(claim.attempt_id.clone())
                } else {
                    Taken::Missed(Refusal::Conflict.code().to_owned())
                });
            }
            if started.elapsed() >= wait {
                return Err(JobsError::Unheard);
            }
            self.source.replica.sync_now();
            std::thread::sleep(CLAIM_POLL.min(wait));
        }
    }

    /// Whether `claim` is this client's and not given back.
    #[must_use]
    pub fn is_mine(&self, claim: &JobClaim) -> bool {
        !claim.released
            && claim.holder_actor == self.source.actor
            && claim.holder_client == self.source.client
    }

    /// Keep the attempt; refused `cancel_requested` once somebody asked to
    /// end the job, and `stale_attempt` once another attempt holds it.
    pub fn renew(&self, job_id: &str, attempt_id: &AttemptId) -> Result<(), JobsError> {
        let payload = json!({"job_id": job_id, "attempt_id": attempt_id});
        self.send_now(Descriptor::Renew, payload)
    }

    /// Record a bounded progress note for the current attempt, bound to the
    /// job's `input_digest`.
    pub fn progress(
        &self,
        job_id: &str,
        attempt_id: &AttemptId,
        input_digest: &str,
        note: &str,
    ) -> Result<(), JobsError> {
        let payload = json!({
            "job_id": job_id,
            "attempt_id": attempt_id,
            "note": note,
            "input_digest": input_digest,
        });
        self.send_now(Descriptor::Progress, payload)
    }

    /// Give back the current attempt: when cancellation was requested on the
    /// job, this ends the job `cancelled`; otherwise it re-queues the job
    /// while attempts remain.
    pub fn release(&self, job_id: &str, attempt_id: &AttemptId) -> Result<(), JobsError> {
        let payload = json!({"job_id": job_id, "attempt_id": attempt_id});
        self.send_now(Descriptor::Release, payload)
    }

    /// End the attempt with `result`.
    pub fn complete(
        &self,
        job_id: &str,
        attempt_id: &AttemptId,
        result: &Value,
        now_ms: u64,
    ) -> Result<Sent, JobsError> {
        let payload = json!({
            "job_id": job_id, "attempt_id": attempt_id, "result": result, "effects": [],
        });
        self.end(Descriptor::Complete, job_id, payload, now_ms)
    }

    /// End the attempt with a failure; a `retryable` one gives the job back
    /// while it has attempts left.
    pub fn fail(
        &self,
        job_id: &str,
        attempt_id: &AttemptId,
        (code, retryable): (&str, bool),
        sentence: &str,
        now_ms: u64,
    ) -> Result<Sent, JobsError> {
        let payload = json!({
            "job_id": job_id, "attempt_id": attempt_id, "error_code": code,
            "sentence": sentence, "retryable": retryable, "effects": [],
        });
        self.end(Descriptor::Fail, job_id, payload, now_ms)
    }

    /// Queue the end of an attempt and send what the queue holds. An end of
    /// this attempt that waits already is sent again instead of another.
    fn end(
        &self,
        descriptor: Descriptor,
        job_id: &str,
        payload: Value,
        now_ms: u64,
    ) -> Result<Sent, JobsError> {
        let attempt = &payload["attempt_id"];
        let waiting = self.unsettled()?.into_iter().find(|entry| {
            matches!(entry.descriptor, Descriptor::Complete | Descriptor::Fail)
                && entry.params["payload"]["attempt_id"] == *attempt
        });
        let entry = match waiting {
            Some(entry) => entry,
            None => {
                let (jobs, _) = self.rows()?;
                let revision = jobs.get(job_id).map(|job| job.revision);
                self.enqueue(descriptor, job_id, None, revision, payload, now_ms)?
            }
        };
        self.send_one(&entry, now_ms)
    }

    /// Check `payload` against the contract and send it once, unqueued.
    fn send_now(&self, descriptor: Descriptor, payload: Value) -> Result<(), JobsError> {
        let request_id = ulid::Ulid::new().to_string();
        let params = json!({
            "version": CONTRACT_VERSION,
            "request_id": request_id,
            "context_id": null,
            "payload": payload,
        });
        let bytes =
            serde_json::to_vec(&params).map_err(|_| JobsError::Invalid(Refusal::InvalidRequest))?;
        check(descriptor, &bytes, &LIMITS).map_err(JobsError::Invalid)?;
        let sent = self
            .source
            .replica
            .remote_command(descriptor.as_str(), &request_id, params);
        match sent {
            Ok(_) => Ok(()),
            Err(
                ReplicaError::Rejected { code, message }
                | ReplicaError::Remote {
                    code,
                    message,
                    retryable: false,
                },
            ) => Err(JobsError::Refused {
                code: plain_code(&code).to_owned(),
                sentence: message,
            }),
            Err(ReplicaError::Client(message)) => {
                Err(JobsError::Replica(ReplicaError::Client(message)))
            }
            Err(_) => Err(JobsError::Unheard),
        }
    }
}
