//! What a domain's jobs say at the graph's levels (D-78): how many run, wait and
//! failed, and each of them. Whoever may read the domain may read them already
//! (`jobs.ls`), and for the rest of a job, a worker's own words among it, they
//! are sent there: such a sentence may hold anything.

use std::sync::Arc;

use keeper_graph_api::live::{counted, utc_minute, LivePart, LiveReads, LiveSaid};
use keeper_jobs_api::model::JobState;
use keeper_jobs_api::page;
use keeper_ports::LinkState;

use crate::module::{now_ms, JobsBinding};
use crate::vm::{DomainJobsVm, JobVm, JobsFreshness, PendingState};
use crate::PAGE_VARIABLE;

/// A failure is told for a day, as on the map's flag of Activity.
const DAY_MS: u64 = 24 * 3_600 * 1_000;
/// The most jobs told one by one.
const MOST: usize = 50;

struct Live(Arc<Vec<JobsBinding>>);

pub(crate) fn part(bindings: Arc<Vec<JobsBinding>>) -> LivePart {
    LivePart {
        module: "jobs",
        title: "Jobs",
        reads: Arc::new(Live(bindings)),
    }
}

impl LiveReads for Live {
    fn now(&self, server: &str, domain: &str) -> Result<LiveSaid, String> {
        const UNREAD: &str = "this device could not read them";
        let mut bindings = self.0.iter();
        let jobs = bindings
            .find(|one| one.server == server && one.jobs.domain() == domain)
            .map(|one| &one.jobs)
            .ok_or("this program does not follow them")?;
        let now = now_ms();
        let replica = &jobs.source.replica;
        let pages = replica.granted("jobs", PAGE_VARIABLE).map_err(|_| UNREAD)?;
        // A page that was not pulled is no page without jobs.
        let alone = replica.state().link == LinkState::Local;
        let held = |page: String| alone || pages.contains(&page);
        if !held(page::open(domain)) {
            return Err("they are not on this device yet".to_owned());
        }
        let since = failures_since(now, |ms| held(page::month(domain, ms)));
        Ok(said(&jobs.look(now).map_err(|_| UNREAD)?, since))
    }
}

/// Since when the failures are here, a day at most, by whether the page of the
/// month of a time is; `None` where this month's is not.
fn failures_since(now: u64, held: impl Fn(u64) -> bool) -> Option<u64> {
    let day_ago = now.saturating_sub(DAY_MS);
    match (held(now), held(day_ago)) {
        (false, _) => None,
        (true, true) => Some(day_ago),
        // The first of a month, whose day before is on a page of its own.
        (true, false) => Some(now - now % DAY_MS),
    }
}

/// The jobs of `view`, with those that failed after `since`.
fn said(view: &DomainJobsVm, since: Option<u64>) -> LiveSaid {
    // Of what the server does since, a device out of its reach knows nothing. The
    // time is that of the last view while it was in reach: it may be a later one.
    let heard = match (view.freshness, view.as_of_ms) {
        (JobsFreshness::Current | JobsFreshness::Local, _) => None,
        (JobsFreshness::Offline, Some(at)) => Some(format!("at {} or later", utc_minute(at))),
        (JobsFreshness::Offline, None) => Some("at a time that is not known".to_owned()),
    };
    let of = |state: fn(&JobVm) -> bool| view.jobs.iter().filter(move |job| state(job));
    let is_failed =
        |job: &JobVm| matches!(job.state, JobState::Failed | JobState::Dead) && !job.made_good;
    let failed: Vec<&JobVm> = of(is_failed)
        .filter(|job| since.is_some_and(|since| ended(job) >= since))
        .collect();
    let running: Vec<&JobVm> = of(|job| job.state == JobState::Claimed).collect();
    let queued: Vec<&JobVm> = of(|job| job.state == JobState::Queued).collect();
    // Asked for here, and not in the list yet: only a submit names a kind.
    let listed = |id: &str| view.jobs.iter().any(|job| job.id == id);
    let asked = view
        .pending
        .iter()
        .filter(|one| one.kind.is_some() && one.state != PendingState::Refused)
        .filter(|one| !listed(&one.job_id))
        .count();
    let waiting = queued.len() + asked;

    let mut few = Vec::new();
    let mut what = Vec::new();
    if let (Some(since), false) = (since, failed.is_empty()) {
        few.push(format!("{} failed", failed.len()));
        let jobs = counted(failed.len(), "job");
        what.push(format!("{jobs} failed since {}", utc_minute(since)));
    }
    for (count, word) in [(running.len(), "running"), (waiting, "waiting")] {
        if count > 0 {
            few.push(format!("{count} {word}"));
            let is = if count == 1 { "is" } else { "are" };
            what.push(format!("{} {is} {word}", counted(count, "job")));
        }
    }
    if few.is_empty() {
        few.push("none running".to_owned());
        what.push("no job runs or waits".to_owned());
    }
    if since.is_none() {
        what.push("and whether any failed is not known here".to_owned());
    }
    let (mut brief, what) = (few.join(", "), what.join(", "));
    let sentence = match heard {
        None => format!("{}.", capital(&what)),
        Some(at) => {
            brief.push_str(" when last heard of");
            format!("Its server is out of reach; when last heard, {at}: {what}.")
        }
    };

    let mut lines: Vec<String> = failed
        .iter()
        .map(|job| {
            let gave_up = match job.state {
                JobState::Dead => "given up",
                _ => "failed",
            };
            let why = job.failure.as_ref().map_or("", |failure| &failure.code);
            let why = if is_code(why) { why } else { "no reason given" };
            format!("{} {gave_up} {}: {why}", kind(job), utc_minute(ended(job)))
        })
        .collect();
    lines.extend(running.iter().map(|job| {
        let attempt = format!("attempt {} of {}", job.attempts, job.max_attempts);
        let asked = utc_minute(job.submitted_at_ms);
        format!("{} running, {attempt}, asked for {asked}", kind(job))
    }));
    lines.extend(queued.iter().map(|job| {
        let asked = utc_minute(job.submitted_at_ms);
        format!("{} waiting, asked for {asked}", kind(job))
    }));
    if asked > 0 {
        let jobs = counted(asked, "job");
        lines.push(format!("{jobs} asked for on this device, not listed yet"));
    }
    if lines.len() > MOST {
        let more = lines.len() - MOST;
        lines.truncate(MOST);
        lines.push(format!("{more} more: jobs.ls lists them all"));
    } else if !lines.is_empty() {
        lines.push("jobs.show tells the rest of a job".to_owned());
    }
    LiveSaid {
        brief,
        sentence,
        lines,
    }
}

fn ended(job: &JobVm) -> u64 {
    job.ended_at_ms.unwrap_or(job.updated_at_ms)
}

/// Its kind, and its id to ask for it by.
fn kind(job: &JobVm) -> String {
    let kind = if is_code(&job.kind) { &job.kind } else { "job" };
    format!("{kind} ({})", job.id)
}

/// A word of the contract's, `files.extract` or `okf.describe.too_long`, and not
/// a sentence somebody wrote in its place.
fn is_code(text: &str) -> bool {
    let word = |c: u8| c.is_ascii_lowercase() || c.is_ascii_digit() || b"._-".contains(&c);
    (1..=80).contains(&text.len()) && text.bytes().all(word)
}

fn capital(text: &str) -> String {
    let mut chars = text.chars();
    let first = chars.next().map(|c| c.to_ascii_uppercase());
    first.into_iter().chain(chars).collect()
}

#[cfg(test)]
#[path = "live_tests.rs"]
mod tests;
