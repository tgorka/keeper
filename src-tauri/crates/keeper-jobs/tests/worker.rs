//! graph-modules E11 S1: a worker claims, renews and ends its jobs through the
//! domain's replica, judged by the contract's reference judgement.
#![allow(clippy::expect_used)]

use std::sync::Arc;
use std::time::Duration;

use keeper_jobs::worker::{plain_code, Taken};
use keeper_jobs::{Jobs, JobsError, Outcome, SubmitRequest};
use keeper_jobs_api::command::Descriptor;
use keeper_jobs_api::model::{AttemptId, JobState, RunsOn};
use keeper_ports::Replica as _;
use keeper_testkit::jobs::{JobsReplica, JobsServer, Role};
use serde_json::json;

const NOW: u64 = 1_764_000_000_000;
const LEASE: u64 = 360_000;
const WAIT: Duration = Duration::from_secs(2);
const JOB: &str = "01J00000000000000000000001";

struct Worker {
    server: JobsServer,
    replica: Arc<JobsReplica>,
    jobs: Jobs,
    dir: tempfile::TempDir,
}

/// A worker, and one job placed on what it can run.
fn worker() -> Worker {
    let server = JobsServer::new("alpha");
    let (source, replica) = server.device("worker", "w1", Role::Editor);
    let dir = tempfile::tempdir().expect("tempdir");
    let jobs = Jobs::new(source, dir.path());
    let request = SubmitRequest {
        kind: "test.annotate".to_owned(),
        input: None,
        runs_on: RunsOn::Node("local-model".to_owned()),
        max_attempts: 2,
    };
    let sent = jobs.submit_as(JOB, request, NOW).expect("submitted");
    assert_eq!(
        (sent.outcome, sent.job_id.as_str()),
        (Outcome::Accepted, JOB)
    );
    Worker {
        server,
        replica,
        jobs,
        dir,
    }
}

impl Worker {
    fn claim(&self) -> Taken {
        self.replica.sync_now();
        self.jobs.claim(JOB, LEASE, WAIT).expect("claimed")
    }

    fn held(&self) -> AttemptId {
        match self.claim() {
            Taken::Held(attempt) => attempt,
            Taken::Missed(code) => panic!("missed: {code}"),
        }
    }

    fn state(&self) -> JobState {
        self.server.job(JOB).expect("job").state
    }

    fn cancel(&self) {
        let revision = self.server.job(JOB).expect("job").revision;
        let payload = json!({"job_id": JOB, "expected_revision": revision});
        self.server
            .command("worker", "w1", "jobs.cancel", payload)
            .expect("cancelled");
    }
}

fn code(result: Result<(), JobsError>) -> String {
    match result {
        Err(JobsError::Refused { code, .. }) => code,
        other => panic!("not refused: {other:?}"),
    }
}

#[test]
fn a_worker_claims_renews_and_completes_its_job() {
    let w = worker();
    let attempt = w.held();
    assert_eq!(w.state(), JobState::Claimed);
    assert_eq!(w.server.claim(JOB).expect("claim").attempt_id, attempt);
    let before = w.server.claim(JOB).expect("claim").renewed_at_ms;
    w.server.set_now(before + 1_000);
    w.jobs.renew(JOB, &attempt).expect("renewed");
    let claim = w.server.claim(JOB).expect("claim");
    assert_eq!(claim.renewed_at_ms, before + 1_000);

    let result = json!({"done": 1});
    let sent = w.jobs.complete(JOB, &attempt, &result, NOW).expect("sent");
    assert_eq!(sent.outcome, Outcome::Accepted);
    let job = w.server.job(JOB).expect("job");
    assert_eq!((job.state, job.result), (JobState::Succeeded, Some(result)));
    assert_eq!(
        w.jobs.unsettled().expect("queue").len(),
        1,
        "its row is not here yet"
    );
    w.replica.sync_now();
    assert_eq!(w.jobs.unsettled().expect("queue"), []);
    assert_eq!(w.claim(), Taken::Missed("terminal".to_owned()));
}

/// A failure that may be tried again gives the job back; the last one ends it.
#[test]
fn a_failed_attempt_gives_the_job_back_while_it_has_attempts() {
    let w = worker();
    let (code, away) = ("test.annotate.model_error", (true, false));
    let attempt = w.held();
    w.jobs
        .fail(JOB, &attempt, (code, away.0), "The model is away.", NOW)
        .expect("sent");
    let job = w.server.job(JOB).expect("job");
    assert_eq!((job.state, job.attempt), (JobState::Queued, 1));
    assert_eq!(job.error_sentence.as_deref(), Some("The model is away."));
    let attempt = w.held();
    w.jobs
        .fail(JOB, &attempt, (code, away.0), "Away again.", NOW)
        .expect("sent");
    assert_eq!(w.state(), JobState::Dead);
}

/// A killed worker's job is taken again by the same client at once, and the
/// old attempt can no longer write.
#[test]
fn the_same_client_takes_its_job_again_and_the_old_attempt_is_stale() {
    let w = worker();
    let old = w.held();
    let new = w.held();
    assert_ne!(old, new);
    assert_eq!(code(w.jobs.renew(JOB, &old)), "stale_attempt");
    let sent = w.jobs.complete(JOB, &old, &json!({}), NOW).expect("sent");
    assert_eq!(sent.outcome, Outcome::Refused);
    assert_eq!(sent.code.as_deref().map(plain_code), Some("stale_attempt"));
    assert_eq!(w.state(), JobState::Claimed);
    // Its last attempt is spent: the next claim ends the job.
    assert_eq!(w.claim(), Taken::Missed("attempts_exhausted".to_owned()));
    assert_eq!(w.state(), JobState::Dead);
}

/// A cancel is met at the next renewal, and the claim after it ends the job.
#[test]
fn a_cancelled_job_is_not_renewed_and_its_next_claim_ends_it() {
    let w = worker();
    let attempt = w.held();
    w.cancel();
    assert_eq!(code(w.jobs.renew(JOB, &attempt)), "cancel_requested");
    assert_eq!(w.claim(), Taken::Missed("cancel_requested".to_owned()));
    assert_eq!(w.state(), JobState::Cancelled);
}

/// Another client's live attempt is not taken, and an unknown job is missed.
#[test]
fn a_job_another_client_holds_is_missed() {
    let w = worker();
    let payload = json!({"job_id": JOB, "expected_claim_revision": 0, "lease_ms": LEASE});
    w.server
        .command("worker", "w2", "jobs.claim", payload)
        .expect("claimed elsewhere");
    assert_eq!(w.claim(), Taken::Missed("conflict".to_owned()));
    let unknown = w.jobs.claim("01J00000000000000000000009", LEASE, WAIT);
    assert_eq!(
        unknown.expect("asked"),
        Taken::Missed("unknown_job".to_owned())
    );
}

/// Offline, the end of an attempt waits in the queue and goes out once with a
/// later flush; a renewal and a claim are never queued.
#[test]
fn an_end_the_server_did_not_hear_waits_and_goes_out_once() {
    let w = worker();
    let attempt = w.held();
    w.replica.set_online(false);
    assert!(matches!(
        w.jobs.renew(JOB, &attempt),
        Err(JobsError::Unheard)
    ));
    assert!(matches!(
        w.jobs.claim(JOB, LEASE, WAIT),
        Err(JobsError::Unheard)
    ));
    for _ in 0..2 {
        let sent = w
            .jobs
            .complete(JOB, &attempt, &json!({}), NOW)
            .expect("queued");
        assert_eq!(sent.outcome, Outcome::Pending);
    }
    let waiting = w.jobs.unsettled().expect("queue");
    let descriptors: Vec<Descriptor> = waiting.iter().map(|e| e.descriptor).collect();
    assert_eq!(descriptors, [Descriptor::Complete]);

    // Another process over the same state.
    w.replica.set_online(true);
    let (source, _) = w.server.device("worker", "w1", Role::Editor);
    let later = Jobs::new(source, w.dir.path());
    let sent = later.flush(NOW).expect("flushed");
    assert_eq!(sent.len(), 1);
    assert_eq!(w.state(), JobState::Succeeded);
}

/// The same job id twice is one job.
#[test]
fn a_job_id_is_submitted_once() {
    let w = worker();
    let request = SubmitRequest {
        kind: "test.annotate".to_owned(),
        input: None,
        runs_on: RunsOn::Server,
        max_attempts: 1,
    };
    let again = w.jobs.submit_as(JOB, request, NOW).expect("sent");
    assert_eq!(again.outcome, Outcome::Refused);
    assert_eq!(again.code.as_deref().map(plain_code), Some("job_exists"));

    // A refusal is not kept once the worker was told.
    w.replica.sync_now();
    let kept = || w.jobs.view(NOW).expect("view").pending.len();
    assert_eq!(kept(), 1);
    w.jobs.forget_refused().expect("forgotten");
    assert_eq!(kept(), 0);
}

/// A capability is declared once, beside what stood there.
#[test]
fn a_capability_is_declared_once() {
    let w = worker();
    w.jobs.declare("local-model").expect("declared");
    w.replica.sync_now();
    let calls = w.replica.remote_calls();
    w.jobs.declare("local-model").expect("stands already");
    assert_eq!(w.replica.remote_calls(), calls);
    w.jobs.declare("connection").expect("declared");
    w.replica.sync_now();
    assert_eq!(
        w.jobs.declared().expect("rows"),
        ["connection", "local-model"]
    );
}

/// The end of a job is known on the first of the next month.
#[test]
fn a_worker_holds_the_open_page_and_two_months() {
    for (now, months) in [
        (1_798_761_600_000, ["2027-01", "2026-12"]),
        (1_772_323_200_000, ["2026-03", "2026-02"]),
        (1_774_915_200_000, ["2026-03", "2026-02"]),
    ] {
        let pages = Jobs::pages("alpha", now);
        assert_eq!(pages[0], "alpha/open");
        assert_eq!(pages[1..], months.map(|month| format!("alpha/{month}")));
    }
}
