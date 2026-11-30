use std::sync::Arc;

use keeper_jobs::vm::{
    self, JobsFreshness, PendingState, ACCEPTED_NOT_HERE, CANCEL_REQUESTED, PENDING_SENT,
    WAITS_FOR_SERVER_WORKER,
};
use keeper_jobs::{Jobs, JobsError, Outcome, SubmitRequest};
use keeper_jobs_api::command::JobInput;
use keeper_jobs_api::model::{JobState, RunsOn};
use keeper_jobs_api::Refusal;
use keeper_ports::Replica as _;
use keeper_testkit::jobs::{JobsReplica, JobsServer, Role};
use serde_json::{json, Map, Value};

const NOW: u64 = 1_764_000_000_000;

fn obj(v: Value) -> Map<String, Value> {
    v.as_object().cloned().expect("json object")
}

fn seeded_server() -> JobsServer {
    let server = JobsServer::new("neuradrive");
    server.hub().put(
        "clients",
        obj(json!({
            "id": "c-ana",
            "actor_id": "ana",
            "kind": "device",
            "name": "Ana's laptop",
            "dir": "neuradrive",
        })),
    );
    server.hub().put(
        "clients",
        obj(json!({
            "id": "w1",
            "actor_id": "worker",
            "kind": "tool",
            "name": "server worker",
            "dir": "neuradrive",
        })),
    );
    server.hub().put(
        "actors",
        obj(json!({
            "id": "ana",
            "kind": "person",
            "display_name": "Ana",
            "dir": "neuradrive",
        })),
    );
    server
}

fn world(role: Role) -> (JobsServer, Arc<JobsReplica>, Jobs, tempfile::TempDir) {
    let server = seeded_server();
    let (source, replica) = server.device("ana", "c-ana", role);
    let dir = tempfile::tempdir().expect("tempdir");
    let jobs = Jobs::new(source, dir.path());
    (server, replica, jobs, dir)
}

fn request(runs_on: RunsOn) -> SubmitRequest {
    SubmitRequest {
        kind: "test.annotate".to_owned(),
        input: Some(JobInput {
            refs: vec![],
            params: obj(json!({ "tag": "x" })),
        }),
        runs_on,
        max_attempts: 3,
    }
}

fn claim(server: &JobsServer, id: &str) -> String {
    server
        .command(
            "worker",
            "w1",
            "jobs.claim",
            json!({
                "job_id": id,
                "expected_claim_revision": 0,
                "lease_ms": 30000,
            }),
        )
        .expect("claimed")
        .expect("attempt")
        .as_str()
        .to_owned()
}

fn job<'a>(view: &'a vm::DomainJobsVm, id: &str) -> &'a vm::JobVm {
    view.jobs.iter().find(|j| j.id == id).expect("job in view")
}

/// 122.4-AC1: every listed field reflects the synced job and directory rows.
#[test]
fn every_listed_field_is_the_rows() {
    let (server, replica, jobs, _dir) = world(Role::Editor);
    let sent = jobs.submit(request(RunsOn::Server), NOW).expect("submit");
    assert_eq!(sent.outcome, Outcome::Accepted);

    let attempt = claim(&server, &sent.job_id);
    server
        .command(
            "worker",
            "w1",
            "jobs.complete",
            json!({
                "job_id": sent.job_id,
                "attempt_id": attempt,
                "result": { "ok": true },
                "effects": [],
            }),
        )
        .expect("complete");
    replica.sync_now();

    let view = jobs.view(NOW).expect("view");
    assert_eq!(view.freshness, JobsFreshness::Current);
    assert_eq!(view.as_of_ms, Some(NOW));
    assert!(view.pending.is_empty());

    let row = job(&view, &sent.job_id);
    assert_eq!(row.kind, "test.annotate");
    assert_eq!(row.state, JobState::Succeeded);
    assert_eq!(row.attempts, 1);
    assert_eq!(row.max_attempts, 3);
    assert_eq!(row.runs_on, "server");

    let ran_on = row.ran_on.as_ref().expect("ran_on");
    assert_eq!(ran_on.client_id, "w1");
    assert_eq!(ran_on.name.as_deref(), Some("server worker"));

    assert_eq!(row.submitter.actor_id, "ana");
    assert_eq!(row.submitter.name.as_deref(), Some("Ana"));
    assert_eq!(row.submitter.client.name.as_deref(), Some("Ana's laptop"));
    assert!(row.submitted_at_ms > 0);
    assert!(row.ended_at_ms.is_some());

    let result = row.result.as_ref().expect("result");
    assert_eq!(result.blob_id, None);
    assert!(result.bytes > 0);

    assert!(row.failure.is_none());
    assert_eq!(row.waiting, None);
    assert_eq!(row.cancel, None);
}

/// 122.4-AC2: a state change reaches the list after one sync round with no remote call.
#[test]
fn a_state_change_reaches_the_list_after_one_round_with_no_call_to_the_server() {
    let (server, replica, jobs, _dir) = world(Role::Editor);
    let sent = jobs.submit(request(RunsOn::Server), NOW).expect("submit");
    assert_eq!(sent.outcome, Outcome::Accepted);
    replica.sync_now();

    let view = jobs.view(NOW).expect("queued view");
    assert_eq!(job(&view, &sent.job_id).state, JobState::Queued);

    let calls = replica.remote_calls();
    let _attempt = claim(&server, &sent.job_id);

    let view = jobs.view(NOW).expect("stale view before sync");
    assert_eq!(job(&view, &sent.job_id).state, JobState::Queued);

    replica.sync_now();
    let view = jobs.view(NOW).expect("claimed view");
    let row = job(&view, &sent.job_id);
    assert_eq!(row.state, JobState::Claimed);
    assert_eq!(row.ran_on.as_ref().expect("ran_on").client_id, "w1");
    assert_eq!(replica.remote_calls(), calls);
}

/// 122.4-AC4: a cancelled queued job ends immediately and is never claimed.
#[test]
fn a_cancelled_queued_job_is_never_claimed() {
    let (server, replica, jobs, _dir) = world(Role::Editor);
    let sent = jobs.submit(request(RunsOn::Server), NOW).expect("submit");
    assert_eq!(sent.outcome, Outcome::Accepted);
    replica.sync_now();

    let cancelled = jobs.cancel(&sent.job_id, NOW).expect("cancel");
    assert_eq!(cancelled.outcome, Outcome::Accepted);
    replica.sync_now();

    let view = jobs.view(NOW).expect("view");
    let row = job(&view, &sent.job_id);
    assert_eq!(row.state, JobState::Cancelled);
    assert!(row.ended_at_ms.is_some());

    let claim_result = server.command(
        "worker",
        "w1",
        "jobs.claim",
        json!({
            "job_id": sent.job_id,
            "expected_claim_revision": 0,
            "lease_ms": 30000,
        }),
    );
    assert!(claim_result.is_err());
    assert_eq!(
        server.job(&sent.job_id).expect("server job").state,
        JobState::Cancelled
    );
}

/// 122.4-AC4: a cancelled claimed job reports cancel requested and ends at its next renewal.
#[test]
fn a_cancelled_claimed_job_ends_at_its_next_renewal() {
    let (server, replica, jobs, _dir) = world(Role::Editor);
    let sent = jobs.submit(request(RunsOn::Server), NOW).expect("submit");
    assert_eq!(sent.outcome, Outcome::Accepted);
    let attempt = claim(&server, &sent.job_id);
    replica.sync_now();

    let cancelled = jobs.cancel(&sent.job_id, NOW).expect("cancel");
    assert_eq!(cancelled.outcome, Outcome::Accepted);
    replica.sync_now();

    let view = jobs.view(NOW).expect("claimed view");
    let row = job(&view, &sent.job_id);
    assert_eq!(row.state, JobState::Claimed);
    assert_eq!(row.cancel, Some(CANCEL_REQUESTED.to_owned()));
    assert!(row.cancel_requested_at_ms.is_some());

    let payload = json!({
        "job_id": sent.job_id,
        "attempt_id": attempt,
    });
    assert_eq!(
        server
            .command("worker", "w1", "jobs.renew", payload.clone())
            .err(),
        Some(Refusal::CancelRequested)
    );
    server
        .command("worker", "w1", "jobs.release", payload)
        .expect("release");
    replica.sync_now();

    let view = jobs.view(NOW).expect("cancelled view");
    let row = job(&view, &sent.job_id);
    assert_eq!(row.state, JobState::Cancelled);
    assert_eq!(row.cancel, None);
}

/// 122.4-AC5: a queued job no claimant can take says what it waits for.
#[test]
fn a_job_no_claimant_can_take_says_what_it_waits_for() {
    let (server, replica, jobs, _dir) = world(Role::Editor);
    let sent = jobs.submit(request(RunsOn::Server), NOW).expect("submit");
    assert_eq!(sent.outcome, Outcome::Accepted);
    replica.sync_now();

    let view = jobs.view(NOW).expect("view");
    assert_eq!(
        job(&view, &sent.job_id).waiting,
        Some(WAITS_FOR_SERVER_WORKER.to_owned())
    );

    let mut raw = server.job(&sent.job_id).expect("server job");
    raw.runs_on = RunsOn::Node("local-model".to_owned());
    assert_eq!(
        vm::waiting(&raw),
        Some("waits for a node with local-model; node placement is off".to_owned())
    );

    raw.state = JobState::Claimed;
    assert_eq!(vm::waiting(&raw), None);

    raw.state = JobState::Queued;
    raw.runs_on = RunsOn::Any;
    assert_eq!(vm::waiting(&raw), Some(WAITS_FOR_SERVER_WORKER.to_owned()));
}

/// 122.4-AC6: an offline submit stays durable and pending until its receipt and sync round.
#[test]
fn an_offline_submit_is_pending_until_its_receipt() {
    let server = seeded_server();
    let (source, replica) = server.device("ana", "c-ana", Role::Editor);
    let dir = tempfile::tempdir().expect("tempdir");
    let jobs = Jobs::new(source.clone(), dir.path());

    replica.set_online(false);
    let sent = jobs
        .submit(request(RunsOn::Server), NOW)
        .expect("offline submit");
    assert_eq!(sent.outcome, Outcome::Pending);

    let view = jobs.view(NOW).expect("offline view");
    assert_eq!(view.freshness, JobsFreshness::Offline);
    assert!(view.jobs.is_empty());
    assert_eq!(view.pending.len(), 1);
    assert_eq!(view.pending[0].state, PendingState::Pending);
    assert_eq!(view.pending[0].sentence, PENDING_SENT);
    assert_eq!(view.pending[0].kind.as_deref(), Some("test.annotate"));

    drop(jobs);
    let jobs = Jobs::new(source, dir.path());
    let reopened = jobs.view(NOW).expect("reopened view");
    assert_eq!(reopened.pending.len(), 1);
    assert_eq!(reopened.pending[0].request_id, sent.request_id);

    replica.set_online(true);
    let flushed = jobs.flush(NOW).expect("flush");
    assert_eq!(flushed.len(), 1);
    assert_eq!(flushed[0].outcome, Outcome::Accepted);
    assert_eq!(flushed[0].request_id, sent.request_id);

    let view = jobs.view(NOW).expect("accepted view before sync");
    assert!(view.jobs.is_empty());
    assert_eq!(view.pending.len(), 1);
    assert_eq!(view.pending[0].state, PendingState::Accepted);
    assert_eq!(view.pending[0].sentence, ACCEPTED_NOT_HERE);

    replica.sync_now();
    let view = jobs.view(NOW).expect("synced view");
    assert!(view.pending.is_empty());
    assert_eq!(view.jobs.len(), 1);
    assert_eq!(view.jobs[0].id, sent.job_id);

    let _ = jobs.flush(NOW).expect("second flush");
    assert_eq!(server.hub().rows("jobs").len(), 1);
}

/// 122.4-AC6: rows belonging to another domain or page key are never listed.
#[test]
fn nothing_of_another_domain_is_listed() {
    let (server, replica, jobs, _dir) = world(Role::Editor);
    let sent = jobs.submit(request(RunsOn::Server), NOW).expect("submit");
    assert_eq!(sent.outcome, Outcome::Accepted);

    let template = obj(
        serde_json::to_value(server.job(&sent.job_id).expect("server job")).expect("serialize job"),
    );

    let mut other_domain = template.clone();
    other_domain.insert(
        "id".to_owned(),
        Value::String("01JZZZZZZZZZZZZZZZZZZZZZZ1".to_owned()),
    );
    other_domain.insert("domain".to_owned(), Value::String("tgdrive".to_owned()));
    other_domain.insert(
        "page_key".to_owned(),
        Value::String("tgdrive/open".to_owned()),
    );
    server.hub().put("jobs", other_domain);

    // The domain column alone names another domain; its page key is this domain's.
    let mut other_column = template.clone();
    other_column.insert(
        "id".to_owned(),
        Value::String("01JZZZZZZZZZZZZZZZZZZZZZZ3".to_owned()),
    );
    other_column.insert("domain".to_owned(), Value::String("tgdrive".to_owned()));
    server.hub().put("jobs", other_column);

    let mut other_page = template;
    other_page.insert(
        "id".to_owned(),
        Value::String("01JZZZZZZZZZZZZZZZZZZZZZZ2".to_owned()),
    );
    other_page.insert("domain".to_owned(), Value::String("neuradrive".to_owned()));
    other_page.insert(
        "page_key".to_owned(),
        Value::String("tgdrive/open".to_owned()),
    );
    server.hub().put("jobs", other_page);

    replica.sync_now();
    let view = jobs.view(NOW).expect("view");
    assert_eq!(view.jobs.len(), 1);
    assert_eq!(view.jobs[0].id, sent.job_id);

    let serialized = serde_json::to_string(&view).expect("serialize view");
    assert!(!serialized.contains("tgdrive"));
}

/// 122.4-AC3: a reader's refused submit surfaces the server's refusal code and sentence.
#[test]
fn a_readers_submit_shows_the_servers_sentence() {
    let (_server, _replica, jobs, _dir) = world(Role::Reader);
    let sent = jobs
        .submit(request(RunsOn::Server), NOW)
        .expect("reader submit");
    assert_eq!(sent.outcome, Outcome::Refused);
    assert_eq!(sent.code.as_deref(), Some("forbidden"));
    assert_eq!(sent.sentence, "forbidden");

    let view = jobs.view(NOW).expect("view");
    assert!(view.jobs.is_empty());
    assert_eq!(view.pending.len(), 1);
    assert_eq!(view.pending[0].state, PendingState::Refused);
    assert_eq!(view.pending[0].sentence, "forbidden");
}

/// 122.4-AC3: a request refused by the contract is never queued or sent to the server.
#[test]
fn a_request_the_contract_refuses_is_never_queued() {
    let (_server, replica, jobs, _dir) = world(Role::Editor);

    let mut bad_kind = request(RunsOn::Server);
    bad_kind.kind = "NotAKind".to_owned();
    assert!(matches!(
        jobs.submit(bad_kind, NOW),
        Err(JobsError::Invalid(Refusal::InvalidRequest))
    ));

    let mut bad_attempts = request(RunsOn::Server);
    bad_attempts.max_attempts = 0;
    assert!(matches!(
        jobs.submit(bad_attempts, NOW),
        Err(JobsError::Invalid(Refusal::AttemptsOutOfRange))
    ));

    let view = jobs.view(NOW).expect("view");
    assert!(view.pending.is_empty());
    assert_eq!(replica.remote_calls(), 0);
}

/// 122.4-AC4: cancelling an already ended job is refused locally without a remote call.
#[test]
fn an_ended_job_is_not_cancelled_again() {
    let (_server, replica, jobs, _dir) = world(Role::Editor);
    let sent = jobs.submit(request(RunsOn::Server), NOW).expect("submit");
    assert_eq!(sent.outcome, Outcome::Accepted);
    replica.sync_now();

    let cancelled = jobs.cancel(&sent.job_id, NOW).expect("cancel");
    assert_eq!(cancelled.outcome, Outcome::Accepted);
    replica.sync_now();

    let view = jobs.view(NOW).expect("view");
    assert_eq!(job(&view, &sent.job_id).state, JobState::Cancelled);

    let calls = replica.remote_calls();
    assert!(matches!(
        jobs.cancel(&sent.job_id, NOW),
        Err(JobsError::Invalid(Refusal::Terminal))
    ));
    assert_eq!(replica.remote_calls(), calls);
}

/// 122.4 (M1): a dropped answer after server acceptance resends under the
/// same request id and converges idempotently without creating a duplicate job.
#[test]
fn a_lost_answer_resends_under_the_same_request_id() {
    let (server, replica, jobs, _dir) = world(Role::Editor);
    replica.drop_next_answer();

    let sent = jobs.submit(request(RunsOn::Server), NOW).expect("submit");
    assert_eq!(sent.outcome, Outcome::Pending);
    assert_eq!(server.hub().rows("jobs").len(), 1);

    let view = jobs.view(NOW).expect("view");
    assert_eq!(view.pending.len(), 1);
    assert_eq!(view.pending[0].state, PendingState::Pending);
    assert_eq!(view.pending[0].sentence, PENDING_SENT);
    assert!(view.jobs.is_empty());

    let flushed = jobs.flush(NOW).expect("flush");
    assert_eq!(flushed.len(), 1);
    assert_eq!(flushed[0].outcome, Outcome::Accepted);
    assert_eq!(flushed[0].request_id, sent.request_id);
    assert_eq!(server.hub().rows("jobs").len(), 1);

    replica.sync_now();
    let view = jobs.view(NOW).expect("view");
    assert!(view.pending.is_empty());
    assert_eq!(view.jobs.len(), 1);
    assert_eq!(view.jobs[0].id, sent.job_id);
}

/// 122.4 (M2): a replica update between reading the baseline and spawning the
/// forwarder still wakes the subscriber, while an unchanged baseline stays idle.
#[tokio::test]
async fn forward_changes_catches_an_update_between_read_and_spawn() {
    let (_server, replica, jobs, _dir) = world(Role::Editor);
    let mut changes = replica.watch();
    let baseline = *changes.borrow_and_update();
    let _ = jobs.view(NOW).expect("view");

    let sent = jobs.submit(request(RunsOn::Server), NOW).expect("submit");
    assert_eq!(sent.outcome, Outcome::Accepted);
    replica.sync_now();

    let (tx, mut rx) = tokio::sync::mpsc::channel(1);
    let handle = tokio::spawn(keeper_jobs::forward_changes(baseline, changes, tx));
    let woken = tokio::time::timeout(std::time::Duration::from_secs(1), rx.recv()).await;
    assert!(
        matches!(woken, Ok(Some(()))),
        "expected wakeup for update between read and spawn: {woken:?}"
    );
    drop(rx);
    let exited = tokio::time::timeout(std::time::Duration::from_secs(1), handle).await;
    assert!(
        matches!(exited, Ok(Ok(()))),
        "forwarder did not exit: {exited:?}"
    );

    let mut changes = replica.watch();
    let baseline = *changes.borrow_and_update();
    let (tx, mut rx) = tokio::sync::mpsc::channel(1);
    let handle = tokio::spawn(keeper_jobs::forward_changes(baseline, changes, tx));
    let idle = tokio::time::timeout(std::time::Duration::from_millis(50), rx.recv()).await;
    assert!(
        idle.is_err(),
        "unchanged baseline should not wake: {idle:?}"
    );
    drop(rx);
    let exited = tokio::time::timeout(std::time::Duration::from_secs(1), handle).await;
    assert!(
        matches!(exited, Ok(Ok(()))),
        "forwarder did not exit: {exited:?}"
    );
}

/// 122.4 (Note 1): dropping the subscriber receiver lets the forwarder exit
/// promptly without leaking a task.
#[tokio::test]
async fn forward_changes_exits_when_subscriber_drops() {
    let (_server, replica, _jobs, _dir) = world(Role::Editor);
    let mut changes = replica.watch();
    let baseline = *changes.borrow_and_update();
    let (tx, rx) = tokio::sync::mpsc::channel(1);
    let handle = tokio::spawn(keeper_jobs::forward_changes(baseline, changes, tx));

    drop(rx);
    let exited = tokio::time::timeout(std::time::Duration::from_secs(1), handle).await;
    assert!(
        matches!(exited, Ok(Ok(()))),
        "forwarder did not exit after subscriber dropped: {exited:?}"
    );
}
