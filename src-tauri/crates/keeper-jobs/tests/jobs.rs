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

/// A job that failed and was run again: the list and the job itself say that it was made good.
#[test]
fn a_failed_job_says_that_a_later_run_succeeded() {
    let (server, replica, jobs, _dir) = world(Role::Editor);
    let first = jobs.submit(request(RunsOn::Server), NOW).expect("submit");
    let attempt = claim(&server, &first.job_id);
    let failed = json!({
        "job_id": first.job_id,
        "attempt_id": attempt,
        "error_code": "test.annotate.broken",
        "sentence": "It broke.",
        "retryable": false,
        "effects": [],
    });
    server
        .command("worker", "w1", "jobs.fail", failed)
        .expect("failed");
    replica.sync_now();
    let good = || {
        let view = jobs.view(NOW).expect("view");
        let one = job(&view, &first.job_id);
        assert_eq!(one.state, JobState::Failed);
        let shown = jobs.show(&first.job_id).expect("the job").job;
        assert_eq!(shown.made_good, one.made_good);
        one.made_good
    };
    assert!(!good());

    let again = jobs.submit(request(RunsOn::Server), NOW).expect("submit");
    let attempt = claim(&server, &again.job_id);
    assert!(!good(), "it runs, and has not succeeded yet");
    let done = json!({
        "job_id": again.job_id,
        "attempt_id": attempt,
        "result": { "ok": true },
        "effects": [],
    });
    server
        .command("worker", "w1", "jobs.complete", done)
        .expect("complete");
    replica.sync_now();
    assert!(good());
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
        Some("waits for a node with local-model".to_owned())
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

/// C5-REQ-05: a job's progress note reaches `JobVm` for any kind, and blank notes clear to `None`.
#[test]
fn progress_note_reaches_the_view_model() {
    let (server, replica, jobs, _dir) = world(Role::Editor);
    let mut workflow = request(RunsOn::Node("workflow".to_owned()));
    workflow.kind = "workflow.run".to_owned();
    let sent = jobs.submit(workflow, NOW).expect("submit");
    assert_eq!(sent.outcome, Outcome::Accepted);
    let attempt = claim(&server, &sent.job_id);
    let digest = server
        .job(&sent.job_id)
        .expect("server job")
        .input_digest
        .clone();

    server
        .command(
            "worker",
            "w1",
            "jobs.progress",
            json!({
                "job_id": sent.job_id,
                "attempt_id": attempt,
                "note": "  Step 2: checking links  ",
                "input_digest": digest,
            }),
        )
        .expect("progress");
    replica.sync_now();

    let view = jobs.view(NOW).expect("view");
    let row = job(&view, &sent.job_id);
    assert_eq!(row.kind, "workflow.run");
    assert_eq!(row.note.as_deref(), Some("Step 2: checking links"));

    server
        .command(
            "worker",
            "w1",
            "jobs.progress",
            json!({
                "job_id": sent.job_id,
                "attempt_id": attempt,
                "note": "   ",
                "input_digest": digest,
            }),
        )
        .expect("blank progress");
    replica.sync_now();

    let view = jobs.view(NOW).expect("blank view");
    assert_eq!(job(&view, &sent.job_id).note, None);
}

/// C5-REQ-05: only the submitter of an open job with no cancel requested or pending may cancel it.
#[test]
fn can_cancel_follows_submitter_state_and_pending_queue() {
    let server = JobsServer::new("alpha");
    let (ana_source, ana_replica) = server.device("ana", "c-ana", Role::Editor);
    let (bob_source, bob_replica) = server.device("bob", "c-bob", Role::Editor);
    let ana_dir = tempfile::tempdir().expect("ana dir");
    let bob_dir = tempfile::tempdir().expect("bob dir");
    let ana = Jobs::new(ana_source, ana_dir.path());
    let bob = Jobs::new(bob_source, bob_dir.path());

    // Submitter sees `can_cancel = true` while queued; another person sees `false`.
    let sent = ana.submit(request(RunsOn::Server), NOW).expect("submit");
    assert_eq!(sent.outcome, Outcome::Accepted);
    ana_replica.sync_now();
    bob_replica.sync_now();

    assert!(job(&ana.view(NOW).expect("ana queued"), &sent.job_id).can_cancel);
    assert!(!job(&bob.view(NOW).expect("bob queued"), &sent.job_id).can_cancel);

    // Still cancellable by the submitter once claimed, until a cancel is queued or recorded.
    let attempt = claim(&server, &sent.job_id);
    ana_replica.sync_now();
    bob_replica.sync_now();
    assert!(job(&ana.view(NOW).expect("ana claimed"), &sent.job_id).can_cancel);
    assert!(!job(&bob.view(NOW).expect("bob claimed"), &sent.job_id).can_cancel);

    // Offline cancel queues locally and hides Cancel at once, before any sync round.
    ana_replica.set_online(false);
    let pending = ana.cancel(&sent.job_id, NOW).expect("offline cancel");
    assert_eq!(pending.outcome, Outcome::Pending);
    assert!(!job(&ana.view(NOW).expect("ana pending cancel"), &sent.job_id).can_cancel);

    // Once flushed and accepted (even before sync), still not cancellable again.
    ana_replica.set_online(true);
    let flushed = ana.flush(NOW).expect("flush cancel");
    assert_eq!(flushed[0].outcome, Outcome::Accepted);
    assert!(!job(&ana.view(NOW).expect("ana accepted cancel"), &sent.job_id).can_cancel);

    // Once synced with `cancel_requested_at_ms` set, still `false`.
    ana_replica.sync_now();
    let requested = ana.view(NOW).expect("ana cancel requested");
    let row = job(&requested, &sent.job_id);
    assert_eq!(row.cancel.as_deref(), Some(CANCEL_REQUESTED));
    assert!(!row.can_cancel);

    // Once ended, `can_cancel` stays `false`.
    server
        .command(
            "worker",
            "w1",
            "jobs.release",
            json!({ "job_id": sent.job_id, "attempt_id": attempt }),
        )
        .expect("release");
    ana_replica.sync_now();
    let ended = ana.view(NOW).expect("ana ended");
    assert_eq!(job(&ended, &sent.job_id).state, JobState::Cancelled);
    assert!(!job(&ended, &sent.job_id).can_cancel);
}

/// C5-REQ-05: a refused cancel attempt (such as a revision conflict) lets the submitter retry.
#[test]
fn a_refused_cancel_allows_retrying_while_job_stays_open() {
    let (server, replica, jobs, _dir) = world(Role::Editor);
    let sent = jobs.submit(request(RunsOn::Server), NOW).expect("submit");
    replica.sync_now();

    // Advance the job's revision on the server without syncing to this replica so cancel conflicts.
    let _attempt = claim(&server, &sent.job_id);
    let refused = jobs.cancel(&sent.job_id, NOW).expect("conflicting cancel");
    assert_eq!(refused.outcome, Outcome::Refused);

    replica.sync_now();
    let view = jobs.view(NOW).expect("after conflict");
    assert!(job(&view, &sent.job_id).can_cancel);
}

/// Queue mutations (such as an offline cancel from another handle) wake a subscriber
/// watching the queue even after the subscribing `Jobs` handle was dropped.
#[tokio::test]
async fn queue_watch_wakes_on_local_cancel() {
    let server = seeded_server();
    let (source, replica) = server.device("ana", "c-ana", Role::Editor);
    let dir = tempfile::tempdir().expect("tempdir");
    let jobs = Jobs::new(source.clone(), dir.path());
    let sent = jobs.submit(request(RunsOn::Server), NOW).expect("submit");
    replica.sync_now();

    let queue = jobs.queue_watch();
    // Drop the handle that took the watch, just as `jobs_ipc::jobs_subscribe` does.
    drop(jobs);

    let (tx, mut rx) = tokio::sync::mpsc::channel(1);
    let mut changes = replica.watch();
    let baseline = *changes.borrow_and_update();
    let handle = tokio::spawn(keeper_jobs::forward_changes_with_queue(
        baseline, changes, queue, tx,
    ));

    replica.set_online(false);
    let other_handle = Jobs::new(source, dir.path());
    let _ = other_handle
        .cancel(&sent.job_id, NOW)
        .expect("offline cancel");

    let woken = tokio::time::timeout(std::time::Duration::from_secs(1), rx.recv()).await;
    assert!(
        matches!(woken, Ok(Some(()))),
        "expected wakeup on local queue cancel: {woken:?}"
    );
    drop(rx);
    let exited = tokio::time::timeout(std::time::Duration::from_secs(1), handle).await;
    assert!(matches!(exited, Ok(Ok(()))));
}

/// Worker `progress` updates the job's note and checks bounds; `release` ends a
/// cancel-requested job as `Cancelled`.
#[test]
fn worker_progress_and_release_after_cancel() {
    let server = JobsServer::new("alpha");
    let (person_src, person_replica) = server.device("ana", "c-ana", Role::Editor);
    let (worker_src, worker_replica) = server.device("workflow-alpha", "c-wf", Role::Editor);
    let person_dir = tempfile::tempdir().expect("person dir");
    let worker_dir = tempfile::tempdir().expect("worker dir");
    let person = Jobs::new(person_src, person_dir.path());
    let worker = Jobs::new(worker_src, worker_dir.path());

    let mut req = request(RunsOn::Node("workflow".to_owned()));
    req.kind = "workflow.run".to_owned();
    let sent = person.submit(req, NOW).expect("submit");
    assert_eq!(sent.outcome, Outcome::Accepted);
    person_replica.sync_now();
    worker_replica.sync_now();

    worker.declare("workflow").expect("declare");
    let taken = worker
        .claim(&sent.job_id, 360_000, std::time::Duration::from_secs(2))
        .expect("claim");
    let attempt = match taken {
        keeper_jobs::worker::Taken::Held(attempt) => attempt,
        other => panic!("expected Held, got {other:?}"),
    };
    let digest = server
        .job(&sent.job_id)
        .expect("server job")
        .input_digest
        .clone();

    let note = r#"{"state":"running","step":"Classifying","run_id":"wf_01"}"#;
    worker
        .progress(&sent.job_id, &attempt, &digest, note)
        .expect("progress");
    assert_eq!(
        server.job(&sent.job_id).expect("job").note.as_deref(),
        Some(note)
    );

    // Oversized note is refused locally before reaching the server.
    let too_long = "x".repeat(1_025);
    assert!(matches!(
        worker.progress(&sent.job_id, &attempt, &digest, &too_long),
        Err(keeper_jobs::JobsError::Invalid(
            keeper_jobs_api::Refusal::NoteTooLarge
        ))
    ));

    // Person cancels -> renew returns cancel_requested -> worker releases -> Cancelled.
    person_replica.sync_now();
    let cancelled = person.cancel(&sent.job_id, NOW).expect("cancel");
    assert_eq!(cancelled.outcome, Outcome::Accepted);
    assert!(matches!(
        worker.renew(&sent.job_id, &attempt),
        Err(keeper_jobs::JobsError::Refused { ref code, .. }) if code == "cancel_requested"
    ));

    worker.release(&sent.job_id, &attempt).expect("release");
    assert_eq!(
        server.job(&sent.job_id).expect("job").state,
        JobState::Cancelled
    );
}

/// Story 5.4 (C5-REQ-10, C5-REQ-11): `workflow.run` notes shaped as `docs/jobs.md`
/// are rendered in words (step and question, never raw JSON), unsafe links are
/// rejected, non-conforming notes remain plain text, inline results expose safe
/// links and proposals, and `capabilities` reports declared runners.
#[test]
fn workflow_note_result_and_declared_capabilities_are_parsed_safely() {
    let server = JobsServer::new("alpha");
    let (person_src, person_replica) = server.device("ana", "c-ana", Role::Editor);
    let (worker_src, worker_replica) = server.device("workflow-alpha", "c-wf", Role::Editor);
    let person_dir = tempfile::tempdir().expect("person dir");
    let worker_dir = tempfile::tempdir().expect("worker dir");
    let person = Jobs::new(person_src, person_dir.path());
    let worker = Jobs::new(worker_src, worker_dir.path());

    // Before declaration, capabilities is empty.
    person_replica.sync_now();
    assert!(person.view(NOW).expect("view").capabilities.is_empty());

    // Runner declares `workflow` capability -> visible on DomainJobsVm.
    worker.declare("workflow").expect("declare");
    person_replica.sync_now();
    assert_eq!(
        person.view(NOW).expect("view").capabilities,
        vec!["workflow".to_owned()]
    );

    let mut req = request(RunsOn::Node("workflow".to_owned()));
    req.kind = "workflow.run".to_owned();
    req.input = Some(JobInput {
        refs: Vec::new(),
        params: json!({
            "workflow": "inbox-triage",
            "version": "1",
            "input": { "drive": "alpha" },
        })
        .as_object()
        .expect("object")
        .clone(),
    });
    let sent = person.submit(req, NOW).expect("submit");
    assert_eq!(sent.outcome, Outcome::Accepted);
    person_replica.sync_now();
    worker_replica.sync_now();

    let taken = worker
        .claim(&sent.job_id, 360_000, std::time::Duration::from_secs(2))
        .expect("claim");
    let attempt = match taken {
        keeper_jobs::worker::Taken::Held(attempt) => attempt,
        other => panic!("expected Held, got {other:?}"),
    };
    let digest = server
        .job(&sent.job_id)
        .expect("server job")
        .input_digest
        .clone();

    // 1. Running note -> plain step wording, never raw JSON.
    let running_note = r#"{"state":"running","step":"Tagging documents","run_id":"wf_01","url":"/linked/t3/remote/wf_01"}"#;
    worker
        .progress(&sent.job_id, &attempt, &digest, running_note)
        .expect("progress running");
    person_replica.sync_now();
    let vm = person.view(NOW).expect("view");
    let row = job(&vm, &sent.job_id);
    assert_eq!(row.note.as_deref(), Some("Tagging documents"));
    let wf = row.workflow.as_ref().expect("workflow metadata");
    assert_eq!(wf.workflow_name.as_deref(), Some("inbox-triage"));
    assert_eq!(wf.version.as_deref(), Some("1"));
    assert_eq!(wf.run_id.as_deref(), Some("wf_01"));
    assert_eq!(wf.state.as_deref(), Some("running"));
    assert_eq!(wf.step.as_deref(), Some("Tagging documents"));
    assert_eq!(wf.url.as_deref(), Some("/linked/t3/remote/wf_01"));
    assert!(wf.question.is_none());

    // 2. Waiting note with question -> step + prompt wording, never raw JSON.
    let waiting_note = r#"{"state":"waiting","step":"Pick destination","run_id":"wf_01","url":"/linked/t3/remote/wf_01","question":{"id":"q_01","prompt":"Move invoice.pdf to Finance?","url":"/linked/t3/remote/wf_01?question=q_01"}}"#;
    worker
        .progress(&sent.job_id, &attempt, &digest, waiting_note)
        .expect("progress waiting");
    person_replica.sync_now();
    let vm = person.view(NOW).expect("view");
    let row = job(&vm, &sent.job_id);
    assert_eq!(
        row.note.as_deref(),
        Some("Pick destination — Move invoice.pdf to Finance?")
    );
    let q = row
        .workflow
        .as_ref()
        .and_then(|w| w.question.as_ref())
        .expect("question");
    assert_eq!(q.id, "q_01");
    assert_eq!(q.prompt, "Move invoice.pdf to Finance?");
    assert_eq!(
        q.url.as_deref(),
        Some("/linked/t3/remote/wf_01?question=q_01")
    );

    // 3. Non-conforming note (unsafe link / unknown key / plain text) falls back to plain text.
    assert!(vm::parse_workflow_note(
        r#"{"state":"running","step":"Bad","url":"javascript:alert(1)"}"#
    )
    .is_none());
    assert!(vm::parse_workflow_note(
        r#"{"state":"running","step":"Bad","question":{"id":"q","prompt":"No"}}"#
    )
    .is_none());
    assert!(vm::parse_workflow_note(r#"{"state":"running","step":"Bad","extra":1}"#).is_none());
    assert!(vm::parse_workflow_note("Plain step text").is_none());

    let plain_note = "Plain non-JSON progress";
    worker
        .progress(&sent.job_id, &attempt, &digest, plain_note)
        .expect("progress plain");
    person_replica.sync_now();
    let vm = person.view(NOW).expect("view");
    assert_eq!(job(&vm, &sent.job_id).note.as_deref(), Some(plain_note));

    // 4. Inline result exposes summary, safe links (dropping unsafe href), and proposals.
    let result = json!({
        "state": "completed",
        "workflow": "inbox-triage",
        "version": "1",
        "run_id": "wf_01",
        "summary": "Tagged 1 item.",
        "links": [
            { "label": "Workflow run", "href": "/linked/t3/remote/wf_01", "kind": "run" },
            { "label": "Unsafe", "href": "javascript:alert(1)", "kind": "external" },
            { "label": "Note", "href": "keeper://d/alpha/node/n1", "kind": "node" }
        ],
        "proposals": [
            { "id": "p_01", "kind": "graph", "summary": "Tag invoice.pdf" }
        ]
    });
    let completed = worker
        .complete(&sent.job_id, &attempt, &result, NOW)
        .expect("complete");
    assert_eq!(completed.outcome, Outcome::Accepted);
    person_replica.sync_now();
    let vm = person.view(NOW).expect("view");
    let wf = job(&vm, &sent.job_id)
        .workflow
        .as_ref()
        .expect("completed workflow");
    assert_eq!(wf.state.as_deref(), Some("completed"));
    assert_eq!(wf.summary.as_deref(), Some("Tagged 1 item."));
    assert_eq!(wf.links.len(), 2);
    assert_eq!(wf.links[0].href, "/linked/t3/remote/wf_01");
    assert_eq!(wf.links[1].href, "keeper://d/alpha/node/n1");
    assert_eq!(wf.proposals.len(), 1);
    assert_eq!(wf.proposals[0].id, "p_01");
}
