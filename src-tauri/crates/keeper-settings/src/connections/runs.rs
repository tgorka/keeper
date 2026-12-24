//! A connection's runs, from the rows of its domain's jobs: which one is open,
//! how the last one ended, and what the last one that told something found.
//! The runner's commands and the window read them by these same functions.

use keeper_jobs_api::model::{Job, JobClaim, JobState};
use keeper_settings_api::connections::{choices, Document, Keep, OpenRun, Runs, JOB_KIND};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use ts_rs::TS;

/// One run, from its job.
#[derive(Debug, Clone)]
pub struct Run {
    pub job: Job,
    pub claim: Option<JobClaim>,
    pub connection: String,
    pub runner: String,
}

impl Run {
    /// `None` for a job that is no run of a connection.
    #[must_use]
    pub fn of(job: Job, claim: Option<JobClaim>) -> Option<Self> {
        if job.kind != JOB_KIND {
            return None;
        }
        let params = job.input.as_ref()?.get("params")?;
        let word = |key: &str| Some(params.get(key)?.as_str()?.to_owned());
        Some(Self {
            connection: word("connection")?,
            runner: word("runner")?,
            job,
            claim,
        })
    }

    /// Whether an attempt may still be at it, by the clock of this machine.
    /// The server judges by its own.
    #[must_use]
    pub fn is_held(&self, now_ms: u64) -> bool {
        self.held_until_ms().is_some_and(|until| now_ms < until)
    }

    /// Until when an attempt that is not renewed holds it.
    pub(super) fn held_until_ms(&self) -> Option<u64> {
        let claim = self
            .claim
            .as_ref()
            .filter(|claim| self.job.state == JobState::Claimed && !claim.released)?;
        Some(claim.renewed_at_ms.saturating_add(claim.lease_ms))
    }

    /// Whether it still counts as `document`'s run: one placed with a machine
    /// that is no longer the connection's runner is nobody's to take, and is
    /// waited for only while that machine is at it.
    #[must_use]
    pub fn is_open_for(&self, document: &Document, now_ms: u64) -> bool {
        !self.job.state.is_terminal() && (self.runner == document.runner || self.is_held(now_ms))
    }

    /// Whether a person asked for it.
    fn is_asked(&self) -> bool {
        let params = self
            .job
            .input
            .as_ref()
            .and_then(|input| input.get("params"));
        params
            .and_then(|params| params.get("reason"))
            .and_then(Value::as_str)
            == Some("asked")
    }

    /// What a person chose for the conflict of the file `entry_id` with this run.
    pub(super) fn choice_of(&self, entry_id: &str) -> Option<Keep> {
        let params = self.job.input.as_ref()?.get("params")?;
        let mut all = choices(params).into_iter();
        all.find(|one| one.entry_id == entry_id).map(|one| one.keep)
    }

    fn open(&self, now_ms: u64) -> OpenRun {
        if self.is_held(now_ms) {
            OpenRun::Running
        } else {
            OpenRun::Waiting {
                since_ms: self.job.submitted_at_ms,
            }
        }
    }
}

/// What the runs of the connection `name` come to. At a `now_ms` of 0 every
/// claim still holds: as it was when this device last heard of it.
#[must_use]
pub fn runs_of(runs: &[Run], name: &str, document: &Document, now_ms: u64) -> Runs {
    Runs {
        last_ended_ms: own(runs, name).filter_map(|run| run.job.ended_at_ms).max(),
        open: open_run(runs, name, document, now_ms).map(|run| run.open(now_ms)),
    }
}

pub(super) fn own<'a>(runs: &'a [Run], name: &'a str) -> impl Iterator<Item = &'a Run> {
    runs.iter().filter(move |run| run.connection == name)
}

/// The run that speaks for the connection while it is open: one under way, else
/// the one that waits the longest.
pub(super) fn open_run<'a>(
    runs: &'a [Run],
    name: &'a str,
    document: &Document,
    now_ms: u64,
) -> Option<&'a Run> {
    own(runs, name)
        .filter(|run| run.is_open_for(document, now_ms))
        .min_by_key(|run| (!run.is_held(now_ms), run.job.submitted_at_ms))
}

/// The last run that ended.
pub(super) fn last_run<'a>(runs: &'a [Run], name: &'a str) -> Option<&'a Run> {
    own(runs, name)
        .filter(|run| run.job.ended_at_ms.is_some())
        .max_by_key(|run| (run.job.ended_at_ms, &run.job.id))
}

/// The last run with a result: what it found stands until another one looked,
/// also after one that failed.
pub(super) fn telling_run<'a>(runs: &'a [Run], name: &'a str) -> Option<&'a Run> {
    own(runs, name)
        .filter(|run| run.job.state == JobState::Succeeded && run.job.result.is_some())
        .max_by_key(|run| (run.job.ended_at_ms, &run.job.id))
}

/// Where a run that has not ended is.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum ConnectionOpenState {
    /// Asked for on this device, and the server has not said yes yet.
    Sending,
    /// It waits for its runner.
    Waiting,
    /// The runner is at it.
    Running,
}

/// The run that is open.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct ConnectionOpenVm {
    pub state: ConnectionOpenState,
    /// A person asked for it, not the schedule.
    pub asked: bool,
    /// The machine it is placed with.
    pub runner: String,
    #[ts(type = "number")]
    pub since_ms: u64,
}

impl ConnectionOpenVm {
    pub(super) fn of(run: &Run, now_ms: u64) -> Self {
        let held = run.claim.as_ref().filter(|_| run.is_held(now_ms));
        Self {
            state: match held {
                Some(_) => ConnectionOpenState::Running,
                None => ConnectionOpenState::Waiting,
            },
            asked: run.is_asked(),
            runner: run.runner.clone(),
            since_ms: held.map_or(run.job.submitted_at_ms, |claim| claim.acquired_at_ms),
        }
    }
}

/// How a run ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub enum ConnectionEnd {
    Done,
    /// It brought what it could; what it could not is among the skipped.
    Partial,
    Failed,
    Cancelled,
}

/// The run that ended last.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct ConnectionLastVm {
    pub end: ConnectionEnd,
    #[ts(type = "number")]
    pub ended_ms: u64,
    /// Why it failed, in keeper's words; `null` for one that did not.
    pub why: Option<String>,
    /// What the runner said of it itself.
    pub told: Option<String>,
    pub counts: Option<ConnectionCountsVm>,
}

/// How many files a run wrote or sent.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct ConnectionCountsVm {
    pub added: u32,
    pub changed: u32,
    pub removed: u32,
    pub unchanged: u32,
    pub sent: u32,
}

impl ConnectionLastVm {
    /// `target`: the folder its document names, where that reads.
    pub(super) fn of(run: &Run, target: Option<&str>) -> Option<Self> {
        let job = &run.job;
        let partial = || field(job, "outcome").and_then(Value::as_str) == Some("partial");
        let end = match job.state {
            JobState::Succeeded if partial() => ConnectionEnd::Partial,
            JobState::Succeeded => ConnectionEnd::Done,
            JobState::Cancelled => ConnectionEnd::Cancelled,
            JobState::Failed | JobState::Dead => ConnectionEnd::Failed,
            JobState::Queued | JobState::Claimed => return None,
        };
        let failed = end == ConnectionEnd::Failed;
        Some(Self {
            end,
            ended_ms: job.ended_at_ms?,
            why: failed.then(|| why(job.error_code.as_deref(), target)),
            told: job
                .error_sentence
                .clone()
                .filter(|said| failed && !said.trim().is_empty()),
            counts: field(job, "counts").map(|counts| ConnectionCountsVm {
                added: count(counts.get("added")),
                changed: count(counts.get("changed")),
                removed: count(counts.get("removed")),
                unchanged: count(counts.get("unchanged")),
                sent: count(counts.get("sent")),
            }),
        })
    }
}

/// Why a run failed, by its code. What the runner said itself stands beside it.
fn why(code: Option<&str>, target: Option<&str>) -> String {
    let word = code.and_then(|code| code.strip_prefix("connection.sync."));
    match word {
        Some("signed_out") => "The runner could not sign in to the source.".to_owned(),
        Some("document_refused") => "The runner does not take this connection.".to_owned(),
        Some("target_missing") => match target {
            Some(target) => format!("There is no folder {target} in this drive."),
            None => "Its folder is not in this drive.".to_owned(),
        },
        Some("drive_refused") => {
            "The operator has not opened this folder to the runner yet.".to_owned()
        }
        Some("source_unavailable") => "The source did not answer.".to_owned(),
        _ => match code {
            Some(code) => format!("The runner gave it up ({code})."),
            None => "The runner began it and did not end it.".to_owned(),
        },
    }
}

/// A key of a run's result.
pub(super) fn field<'a>(job: &'a Job, key: &str) -> Option<&'a Value> {
    job.result.as_ref()?.get(key)
}

/// A count, or the sum of several by name.
pub(super) fn count(value: Option<&Value>) -> u32 {
    match value {
        Some(Value::Number(number)) => {
            u32::try_from(number.as_u64().unwrap_or(0)).unwrap_or(u32::MAX)
        }
        Some(Value::Object(each)) => each
            .values()
            .fold(0, |sum, one| sum.saturating_add(count(Some(one)))),
        _ => 0,
    }
}
