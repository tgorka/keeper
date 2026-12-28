//! What a domain's jobs say, by their states and by how far this device hears
//! of them, and that nothing a worker or a submitter wrote is among it.

use keeper_testkit::jobs::{JobsServer, Role};

use super::*;
use crate::vm::{ClientVm, FailureVm, PendingVm, SubmitterVm};
use crate::Jobs;

const HOUR: u64 = 3_600_000;
/// 2026-12-23 14:05 UTC.
const NOW: u64 = 1_798_034_700_000;
const SECRET: &str = "syt_c2VjcmV0 in /home/somebody";

fn job(id: &str, state: JobState, ended_at_ms: Option<u64>) -> JobVm {
    let client = || ClientVm {
        client_id: SECRET.to_owned(),
        name: Some(SECRET.to_owned()),
    };
    JobVm {
        id: id.to_owned(),
        kind: "files.extract".to_owned(),
        state,
        attempts: 2,
        max_attempts: 3,
        runs_on: "any".to_owned(),
        ran_on: Some(client()),
        submitter: SubmitterVm {
            actor_id: SECRET.to_owned(),
            name: Some(SECRET.to_owned()),
            client: client(),
        },
        submitted_at_ms: NOW - 5 * HOUR,
        updated_at_ms: NOW - HOUR,
        ended_at_ms,
        cancel_requested_at_ms: None,
        result: None,
        failure: ended_at_ms.map(|_| FailureVm {
            code: "worker.timeout".to_owned(),
            sentence: Some(SECRET.to_owned()),
        }),
        waiting: Some(SECRET.to_owned()),
        cancel: None,
        note: Some(SECRET.to_owned()),
        can_cancel: true,
        made_good: false,
        workflow: None,
    }
}

fn view(freshness: JobsFreshness, as_of_ms: Option<u64>, jobs: Vec<JobVm>) -> DomainJobsVm {
    DomainJobsVm {
        domain: "harbour".to_owned(),
        freshness,
        as_of_ms,
        jobs,
        pending: Vec::new(),
        capabilities: Vec::new(),
    }
}

fn told(view: &DomainJobsVm) -> LiveSaid {
    let said = said(view, Some(NOW - DAY_MS));
    let whole = format!("{said:?}");
    assert!(
        !whole.contains("syt_") && !whole.contains("/home"),
        "{whole}"
    );
    assert!(said.sentence.chars().count() <= 300, "{}", said.sentence);
    said
}

#[test]
fn jobs_are_counted_and_named_what_failed_first() {
    let said = told(&view(
        JobsFreshness::Current,
        Some(NOW),
        vec![
            job("01W", JobState::Queued, None),
            job("01R", JobState::Claimed, None),
            job("01F", JobState::Failed, Some(NOW - 2 * HOUR)),
            job("01D", JobState::Dead, Some(NOW - 23 * HOUR)),
            // Told a day long, and these are no news.
            job("01O", JobState::Failed, Some(NOW - 25 * HOUR)),
            JobVm {
                made_good: true,
                ..job("01G", JobState::Failed, Some(NOW - HOUR))
            },
            job("01S", JobState::Succeeded, Some(NOW - HOUR)),
            job("01C", JobState::Cancelled, Some(NOW - HOUR)),
        ],
    ));
    assert_eq!(said.brief, "2 failed, 1 running, 1 waiting");
    assert_eq!(
        said.sentence,
        "2 jobs failed since 2026-12-22 14:05 UTC, 1 job is running, 1 job is waiting."
    );
    assert_eq!(
        said.lines,
        [
            "files.extract (01F) failed 2026-12-23 12:05 UTC: worker.timeout",
            "files.extract (01D) given up 2026-12-22 15:05 UTC: worker.timeout",
            "files.extract (01R) running, attempt 2 of 3, asked for 2026-12-23 09:05 UTC",
            "files.extract (01W) waiting, asked for 2026-12-23 09:05 UTC",
            "jobs.show tells the rest of a job",
        ]
    );
}

#[test]
fn no_job_is_said_in_words() {
    let said = told(&view(JobsFreshness::Current, Some(NOW), Vec::new()));
    assert_eq!(said.brief, "none running");
    assert_eq!(said.sentence, "No job runs or waits.");
    assert!(said.lines.is_empty());
}

#[test]
fn out_of_reach_the_time_they_were_heard_is_said() {
    let running = || vec![job("01R", JobState::Claimed, None)];
    let said_then = told(&view(JobsFreshness::Offline, Some(NOW - HOUR), running()));
    assert_eq!(said_then.brief, "1 running when last heard of");
    assert_eq!(
        said_then.sentence,
        "Its server is out of reach; when last heard, at 2026-12-23 13:05 UTC or later: 1 job is running."
    );
    // No time is made up.
    let never = told(&view(JobsFreshness::Offline, None, running()));
    let words = "when last heard, at a time that is not known: 1 job";
    assert!(never.sentence.contains(words), "{}", never.sentence);
}

#[test]
fn a_job_asked_for_here_waits_and_a_refused_one_does_not() {
    let asked = |state, kind: Option<&str>| PendingVm {
        request_id: "r".to_owned(),
        descriptor: "jobs.submit".to_owned(),
        job_id: "01P".to_owned(),
        kind: kind.map(str::to_owned),
        state,
        sentence: SECRET.to_owned(),
        code: None,
        queued_at_ms: NOW,
    };
    let mut view = view(JobsFreshness::Local, None, Vec::new());
    view.pending = vec![
        asked(PendingState::Pending, Some("files.extract")),
        asked(PendingState::Refused, Some("files.extract")),
        // A cancel names no kind.
        asked(PendingState::Pending, None),
    ];
    let said = told(&view);
    assert_eq!(said.brief, "1 waiting");
    assert_eq!(
        said.lines[0],
        "1 job asked for on this device, not listed yet"
    );
    // Its row came before the word that the server took it: one job, not two.
    view.jobs = vec![job("01P", JobState::Queued, None)];
    let said = told(&view);
    assert_eq!(said.brief, "1 waiting");
    assert!(said.lines[0].starts_with("files.extract (01P) waiting"));
}

#[test]
fn a_word_nobody_checked_is_not_repeated() {
    let mut odd = job("01F", JobState::Failed, Some(NOW - HOUR));
    odd.kind = SECRET.to_owned();
    odd.failure = Some(FailureVm {
        code: SECRET.to_owned(),
        sentence: None,
    });
    let said = told(&view(JobsFreshness::Current, Some(NOW), vec![odd]));
    assert_eq!(
        said.lines[0],
        "job (01F) failed 2026-12-23 13:05 UTC: no reason given"
    );
}

#[test]
fn many_jobs_are_counted_past_the_first() {
    let jobs = (0..MOST + 3).map(|n| job(&format!("01{n}"), JobState::Queued, None));
    let said = told(&view(JobsFreshness::Current, Some(NOW), jobs.collect()));
    assert_eq!(said.lines.len(), MOST + 1);
    assert_eq!(said.lines[MOST], "3 more: jobs.ls lists them all");
}

/// The jobs that ended are on the page of their month: what is not here is not
/// counted as none, and what is, only since when it is.
#[test]
fn failures_are_told_as_far_as_their_pages_are_here() {
    let day_ago = NOW - DAY_MS;
    assert_eq!(failures_since(NOW, |_| true), Some(day_ago));
    assert_eq!(failures_since(NOW, |_| false), None);
    // 2027-01-01 01:00 UTC, with January's page and not December's.
    let new_year = 1_798_761_600_000;
    let january = |ms| ms >= new_year;
    assert_eq!(failures_since(new_year + HOUR, january), Some(new_year));

    let failed = vec![
        job("01F", JobState::Failed, Some(NOW)),
        job("01R", JobState::Claimed, None),
    ];
    let unknown = said(&view(JobsFreshness::Current, Some(NOW), failed), None);
    assert_eq!(unknown.brief, "1 running");
    assert_eq!(
        unknown.sentence,
        "1 job is running, and whether any failed is not known here."
    );
}

#[test]
fn a_domain_whose_jobs_are_not_here_has_no_zero() {
    const SERVER: &str = "https://hq.example";
    let server = JobsServer::new("harbour");
    let dir = tempfile::tempdir().expect("tempdir");
    let (source, _) = server.device("ana", "c-ana", Role::Editor);
    let jobs = Jobs::new(source, dir.path());
    let binding = |jobs| JobsBinding {
        server: SERVER.to_owned(),
        jobs,
    };
    let part = part(Arc::new(vec![binding(jobs)]));
    assert_eq!(part.module, "jobs");
    // Nothing of them was asked for yet.
    let here = part.reads.now(SERVER, "harbour");
    assert_eq!(here, Err("they are not on this device yet".to_owned()));
    // And looking kept nothing, not even the time.
    assert!(!dir.path().join(crate::QUEUE_FILE).exists());
    for (server, domain) in [(SERVER, "quayside"), ("https://other.example", "harbour")] {
        let why = part.reads.now(server, domain).expect_err("not followed");
        assert!(!why.contains(domain), "{why}");
    }
}

/// C5-REQ-06: the progress step's text never enters the graph's levels.
#[test]
fn step_note_stays_out_of_graph_levels() {
    let mut running = job("01RUN", JobState::Claimed, None);
    running.kind = "workflow.run".to_owned();
    running.note = Some("Drafting reply for step 2".to_owned());
    let mut queued = job("01WAIT", JobState::Queued, None);
    queued.note = Some("Previous step text".to_owned());
    let mut failed = job("01FAIL", JobState::Failed, Some(NOW - HOUR));
    failed.note = Some("Failed step text".to_owned());

    let out = told(&view(
        JobsFreshness::Current,
        Some(NOW),
        vec![running, queued, failed],
    ));
    let whole = format!("{out:?}");
    for step in [
        "Drafting reply for step 2",
        "Previous step text",
        "Failed step text",
    ] {
        assert!(!whole.contains(step), "note leaked into LiveSaid: {whole}");
    }
}
