//! `keeper-cli transcripts`: what the machine that hears a drive's recordings
//! asks of the drive (D-117). It moves files and holds the token, and never
//! opens a recording; `keeper-transcribe` does that beside it, with no token
//! and no network.
//!
//! - `next --to <dir>`: takes the next recording without a transcript, puts what
//!   is needed to hear it into `<dir>/media` and the drive's voices into
//!   `<dir>/voices`;
//! - `hold`: keeps the job this runner's while it is heard;
//! - `done --from <dir>`: adds the two files and ends the job;
//! - `fail`: ends it without them, and says why.
//!
//! The rules are those of `connections`: in-process alone, on a state of its
//! own, the token only from a `0600` file, one line of JSON as the answer. No
//! answer and no job holds what was said, a recording's name or a person's.
//!
//! A recording that cannot be read is not begun again by itself: its job says so,
//! on every device. One whose try was cut from outside is, by a new job after a
//! rest, and so is one whose sound was replaced.

mod due;

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use clap::Subcommand;
use keeper_files::mirror::ChangeList;
use keeper_files::{Files, Layout, Target};
use keeper_jobs::worker::{plain_code, Taken};
use keeper_jobs::{Jobs, Outcome, SubmitRequest, NODES_VARIABLE, PAGE_VARIABLE};
use keeper_jobs_api::command::JobInput;
use keeper_jobs_api::model::{AttemptId, Job, JobClaim, JobState, RunsOn};
use serde_json::{json, Value};
use sha2::{Digest as _, Sha256};

use crate::connections::{
    exit_code, files_answer, files_failure, folder_at, jobs_failure, later, never, now_ms, offline,
    params_of, replica_failure, Domain,
};
use crate::files;
use crate::output::Printer;
use due::{due, Due, Look, Row};

/// The job's kind, what a machine that takes it says it can do, and its bounds,
/// as the server's registry has them.
const KIND: &str = "media.transcribe";
const CAPABILITY: &str = "transcribe";
const LEASE_MS: u64 = 360_000;
const MAX_ATTEMPTS: u32 = 2;
/// The codes a job may fail with, and whether another attempt can help.
const FAILURES: [(&str, bool); 4] = [
    ("media.transcribe.gone", false),
    ("media.transcribe.unreadable", true),
    ("media.transcribe.refused", false),
    ("media.transcribe.gave_way", true),
];
/// The failures that are the recording's own.
const ITS_OWN_FAULT: [&str; 3] = [
    "media.transcribe.gone",
    "media.transcribe.unreadable",
    "media.transcribe.refused",
];
/// How many jobs in a row may end without a word before a recording is let go: it
/// may be what takes the machine down.
const MAX_SILENT: usize = 6;
/// How long a recording rests after a job that was cut: an hour first, doubled
/// every time, and never more than a week. So one that was only on its way is
/// heard some day, and one that cannot be is asked for once a week.
const REST_MS: u64 = 60 * 60 * 1_000;
const MOST_REST_MS: u64 = 7 * 24 * REST_MS;
/// After so many recordings that could not be fetched it is the store that is away.
const MAX_AWAY: usize = 3;
/// What the job in hand was begun with, in the runner's state.
const IN_HAND: &str = "in-hand.json";
/// How often a held job is renewed: three times a lease.
const RENEW: Duration = Duration::from_millis(LEASE_MS / 3);
const CLAIM_WAIT: Duration = Duration::from_secs(15);
/// How long a change's receipt is waited for.
const RECEIPT_WAIT: Duration = Duration::from_secs(20);
/// The most of a voices folder that is brought: a bank is small.
const MAX_VOICES: usize = 20_000;

/// `transcripts`' arguments; those of the domain before or after the verb.
#[derive(clap::Args)]
pub(crate) struct Args {
    /// This runner's state directory, its own.
    #[arg(long, global = true)]
    state: Option<PathBuf>,
    /// The server's address.
    #[arg(long, global = true)]
    url: Option<String>,
    /// The domain whose drive is heard.
    #[arg(long, global = true)]
    database: Option<String>,
    /// The runner's actor id.
    #[arg(long, global = true)]
    actor: Option<String>,
    /// The runner's client id.
    #[arg(long, global = true)]
    client: Option<String>,
    /// A file holding the bearer token, readable by its owner alone (0600).
    #[arg(long, global = true)]
    token_file: Option<PathBuf>,
    /// How long to wait for the rows a verb needs, in milliseconds.
    #[arg(long, global = true, default_value_t = 600_000)]
    wait_ms: u64,
    /// The most bytes of media kept in the runner's cache.
    #[arg(long, global = true, default_value_t = 40_000_000_000)]
    cache_bytes: u64,
    #[command(subcommand)]
    verb: Verb,
}

#[derive(Subcommand)]
enum Verb {
    /// Take the next recording without a transcript and bring what hearing it needs.
    Next {
        /// A folder of the drive to look in, the first one's recordings first.
        #[arg(long = "folder", required = true)]
        folders: Vec<String>,
        /// Only this entry, a recording's folder or a media file; more than one may be named.
        #[arg(long = "only")]
        only: Vec<String>,
        /// Not this entry: this run tried it already. More than one may be named.
        #[arg(long = "skip")]
        skip: Vec<String>,
        /// The least bytes of sound a recording of another program must hold.
        #[arg(long, default_value_t = 0)]
        least_bytes: u64,
        /// Hear again, under this word, what --only names and whose transcript was deleted.
        #[arg(long, requires = "only")]
        again: Option<String>,
        /// The folder of the drive's voices.
        #[arg(long)]
        voices: Option<String>,
        /// An empty folder the files are put into.
        #[arg(long)]
        to: PathBuf,
    },
    /// Keep the job in hand until this process is ended.
    Hold {
        #[command(flatten)]
        run: InHand,
    },
    /// Add the transcript and end the job.
    Done {
        #[command(flatten)]
        run: InHand,
        /// The folder `keeper-transcribe` wrote into.
        #[arg(long)]
        from: PathBuf,
        /// The length of what was heard, in milliseconds.
        #[arg(long)]
        heard_ms: u64,
        /// How many voices were told apart.
        #[arg(long)]
        speakers: u32,
    },
    /// End the job without a transcript.
    Fail {
        #[command(flatten)]
        run: InHand,
        /// The code of the failure.
        #[arg(long)]
        code: String,
        /// One sentence for a person; it names nothing of the recording.
        #[arg(long)]
        sentence: String,
    },
}

/// The job a verb speaks of, as `next` answered it.
#[derive(clap::Args)]
struct InHand {
    #[arg(long)]
    job: String,
    #[arg(long)]
    attempt: String,
}

impl InHand {
    fn read(&self) -> Result<AttemptId, Value> {
        AttemptId::parse(&self.attempt)
            .filter(|_| keeper_jobs_api::is_ulid(&self.job))
            .ok_or_else(|| never("usage", "--job and --attempt are ids `next` answered"))
    }
}

pub(crate) fn main(args: Args, printer: &Printer) -> u8 {
    let answer = run(args).unwrap_or_else(|refused| refused);
    printer.answer(&answer, sentence);
    exit_code(&answer)
}

fn sentence(answer: &Value) -> String {
    let text = |value: &Value| value.as_str().unwrap_or_default().to_owned();
    if answer["ok"] != true {
        if matches!(
            answer["reason"].as_str(),
            Some(keeper_wire_api::STATE_LOCKED | keeper_wire_api::STATE_RECOVERY)
        ) {
            return format!(
                "Failed: {} ({}).",
                text(&answer["error"]),
                text(&answer["detail"])
            );
        }
        return format!("{}: {}", text(&answer["code"]), text(&answer["error"]));
    }
    match answer["run"].as_object() {
        Some(run) => format!("{} {}", text(&run["job_id"]), text(&run["attempt_id"])),
        None if answer.get("run").is_some() => "nothing is due".to_owned(),
        None => "done".to_owned(),
    }
}

fn run(args: Args) -> Result<Value, Value> {
    let given = |value: Option<String>, flag: &str| {
        value
            .filter(|value| !value.is_empty())
            .ok_or_else(|| never("usage", &format!("transcripts needs --{flag}")))
    };
    let (Some(state), Some(token_file)) = (args.state, args.token_file) else {
        return Err(never("usage", "transcripts needs --state and --token-file"));
    };
    if let Some(refusal) = crate::modes::Refusal::protection(crate::state::closed(&state)) {
        return Err(refusal.document());
    }
    let wait = Duration::from_millis(args.wait_ms);
    let opened = files::Args {
        state,
        url: given(args.url, "url")?.trim_end_matches('/').to_owned(),
        database: given(args.database, "database")?,
        actor: given(args.actor, "actor")?,
        client: given(args.client, "client")?,
        opening: files::Opening::with_file(token_file.clone(), wait),
    };
    let token = files::token_from_file(&token_file)?;
    let holder = format!("keeper-cli transcripts, pid {}", std::process::id());
    let _lock = crate::modes::hold(&opened.state, &holder)
        .map_err(|refusal| files_answer(files::busy(&refusal)))?;
    let announced = files::admit(&opened, &token).map_err(files_answer)?;
    if let Err(error) = &announced {
        return Err(replica_failure(error));
    }
    let transfer = files::transfer_from(
        &opened.url,
        &opened.database,
        &token,
        opened.state.join("plans"),
        Some(&opened.opening),
        announced,
    )
    .map_err(files_answer)?;
    let source = files::open(&opened, &token, &[]).map_err(files_answer)?;
    let runner = Runner {
        files: files::files_over(
            &opened.url,
            &source,
            transfer.as_ref(),
            &Layout::under(&opened.state),
            &opened.state,
            Some(args.cache_bytes),
        )
        .map_err(files_answer)?
        .with_receipt_wait(RECEIPT_WAIT),
        domain: Domain {
            jobs: Jobs::new(
                source.clone(),
                &opened.state.join(format!("{}.jobs", opened.database)),
            ),
            source,
            url: opened.url,
            state: opened.state,
            token,
            wait,
            since: Instant::now(),
        },
    };
    let answer = match &args.verb {
        Verb::Next {
            folders,
            only,
            skip,
            least_bytes,
            again,
            voices,
            to,
        } => {
            let look = Look {
                least: *least_bytes,
                again: again.is_some(),
            };
            let asked = (look, again.as_deref());
            runner.next(folders, (only, skip), asked, voices.as_deref(), to)
        }
        Verb::Hold { run } => run
            .read()
            .and_then(|attempt| runner.hold(&run.job, &attempt)),
        Verb::Done {
            run,
            from,
            heard_ms,
            speakers,
        } => run
            .read()
            .and_then(|attempt| runner.done(&run.job, &attempt, from, *heard_ms, *speakers)),
        Verb::Fail {
            run,
            code,
            sentence,
        } => run
            .read()
            .and_then(|attempt| runner.fail(&run.job, &attempt, code, sentence)),
    };
    runner.domain.source.replica.close();
    runner.domain.source.replica.join();
    answer.map(|mut answer| {
        answer["ok"] = json!(true);
        answer
    })
}

struct Runner {
    domain: Domain,
    files: Files,
}

/// The recording a job of this kind is about: its entry, and what it held then.
fn subject(job: &Job) -> Option<(String, String)> {
    let params = params_of(job);
    let word = |key: &str| Some(params[key].as_str()?.to_owned());
    Some((word("entry")?, word("reason")?))
}

/// What a job for `due` says of why it is there: the recording as it is now. One
/// whose sound was replaced since is another one, whatever became of the first.
///
/// One asked for again is another one for each word it is asked under: a program's
/// version, so that each version hears it once.
fn reason(due: &Due, again: Option<&str>) -> String {
    let mut held = contents(due).to_string();
    if let Some(word) = again {
        held.push_str("\nagain ");
        held.push_str(word);
    }
    let digest = Sha256::digest(held.as_bytes());
    digest[..8]
        .iter()
        .fold("due ".to_owned(), |text, byte| format!("{text}{byte:02x}"))
}

/// The id of the job after `last`, or of the month's first: the same for everybody
/// who sees the same jobs, so one is started however many ask.
fn job_id(domain: &str, about: &(String, String), last: Option<&Job>, now_ms: u64) -> String {
    let after = last.map_or_else(
        // Older jobs are out of sight, and an id of theirs would be taken.
        || keeper_jobs_api::page::month(domain, now_ms),
        |job| job.id.clone(),
    );
    let (entry, reason) = about;
    let digest = Sha256::digest(format!("{KIND}\n{domain}\n{entry}\n{reason}\n{after}").as_bytes());
    let mut random = [0_u8; 16];
    random[6..].copy_from_slice(&digest[..10]);
    let at = last.and_then(|job| job.ended_at_ms).unwrap_or(0);
    ulid::Ulid::from_parts(at, u128::from_be_bytes(random)).to_string()
}

/// What to begin: a job that waits, or one that is made.
enum Start<'a> {
    Waiting(&'a Job),
    New(String),
}

/// How a recording stands with the domain's jobs; `None` when it is not to be
/// begun now: somebody is at it, it was done, it is at fault itself, a person
/// ended its job, or it rests.
fn start<'a>(
    domain: &str,
    about: &(String, String),
    jobs: &'a [(Job, Option<JobClaim>)],
    held: impl Fn(&JobClaim) -> bool,
    now_ms: u64,
) -> Option<Start<'a>> {
    let mut of_it: Vec<&(Job, Option<JobClaim>)> = jobs
        .iter()
        .filter(|(job, _)| {
            // A person's own job names the recording and gives another reason.
            subject(job).is_some_and(|(entry, reason)| {
                entry == about.0 && (reason == about.1 || !job.state.is_terminal())
            })
        })
        .collect();
    of_it.sort_by_key(|(job, _)| (job.submitted_at_ms, job.id.clone()));
    let Some((last, claim)) = of_it.last() else {
        return Some(Start::New(job_id(domain, about, None, now_ms)));
    };
    if !last.state.is_terminal() {
        return (!claim.as_ref().is_some_and(held)).then_some(Start::Waiting(last));
    }
    let code = |job: &Job| {
        job.error_code
            .as_deref()
            .map(|code| plain_code(code).to_owned())
    };
    // Done with no transcript there: somebody deleted it.
    let done = of_it
        .iter()
        .any(|(job, _)| job.state == JobState::Succeeded);
    let ended = last.state == JobState::Cancelled;
    let its_own = code(last).is_some_and(|code| ITS_OWN_FAULT.contains(&code.as_str()));
    let silent = of_it
        .iter()
        .rev()
        .take_while(|(job, _)| code(job).is_none())
        .count();
    if done || ended || its_own || silent >= MAX_SILENT {
        return None;
    }
    let doubled = u32::try_from(of_it.len() - 1).unwrap_or(u32::MAX).min(8);
    let rest = (REST_MS << doubled).min(MOST_REST_MS);
    let rested = last
        .ended_at_ms
        .is_none_or(|ended| now_ms >= ended.saturating_add(rest));
    rested.then(|| Start::New(job_id(domain, about, Some(last), now_ms)))
}

impl Runner {
    fn next(
        &self,
        folders: &[String],
        (only, skip): (&[String], &[String]),
        (look, again): (Look, Option<&str>),
        voices: Option<&str>,
        to: &Path,
    ) -> Result<Value, Value> {
        let empty = std::fs::read_dir(to).is_ok_and(|mut dir| dir.next().is_none());
        if !empty {
            return Err(never("usage", "--to: it needs an empty folder"));
        }
        let now = now_ms();
        self.domain.flush(now)?;
        let (files, drive) = self.domain.drive()?;
        let Some(drive) = drive else {
            return Err(never(
                "target_missing",
                "this credential is told of no drive",
            ));
        };
        let mut roots = Vec::new();
        for folder in folders {
            let root = folder_at(&files, &drive, folder)?;
            roots.push(
                root.ok_or_else(|| never("target_missing", "a --folder is not in the drive"))?,
            );
        }
        // Asked before anything is taken: a job is not spent on a folder that is not there.
        let voices =
            match voices {
                Some(folder) => Some(folder_at(&files, &drive, folder)?.ok_or_else(|| {
                    never("target_missing", "the drive has no such --voices folder")
                })?),
                None => None,
            };
        let mut waiting = due(&self.rows(&drive)?, &roots, signed(now), look);
        if !only.is_empty() {
            waiting.retain(|due| only.contains(&due.entry));
        }
        let left = waiting.len();
        waiting.retain(|due| !skip.contains(&due.entry));
        if !self
            .domain
            .hold(PAGE_VARIABLE, &Jobs::pages(self.domain.name(), now))?
        {
            return Err(never(
                "forbidden",
                "the server gives this credential no jobs",
            ));
        }
        let jobs = self
            .domain
            .jobs
            .jobs_of(KIND)
            .map_err(|e| jobs_failure(&e))?;
        // This machine hears one at a time, so its own attempt of before was cut.
        let held = |claim: &JobClaim| {
            !claim.released
                && claim.renewed_at_ms.saturating_add(claim.lease_ms) > now
                && !self.domain.jobs.is_mine(claim)
        };
        // Before anything is taken: a voice that does not come is no recording's fault.
        self.bring_voices(&drive, voices.as_deref(), to)?;
        let mut away = 0;
        for due in &waiting {
            let about = (due.entry.clone(), reason(due, again));
            let Some(start) = start(self.domain.name(), &about, &jobs, held, now) else {
                continue;
            };
            let Some((job, attempt)) = self.take(&about, start, now)? else {
                continue;
            };
            let brought = self
                .remember(&job, due, left, again.is_some())
                .and_then(|()| self.bring(due, to));
            if let Err(refused) = brought {
                // Said, so that it rests and is not taken for what brought this machine down.
                self.fail(
                    &job,
                    &attempt,
                    "media.transcribe.gave_way",
                    "Its files could not be fetched.",
                )?;
                away += 1;
                let cleared = std::fs::remove_dir_all(to.join("media"));
                if away >= MAX_AWAY || cleared.is_err() {
                    return Err(refused);
                }
                continue;
            }
            return Ok(json!({
                "run": {
                    "job_id": job, "attempt_id": attempt, "entry": due.entry,
                    "recording": due.recording,
                },
                "left": left,
            }));
        }
        Ok(json!({"run": null, "left": left}))
    }

    /// Every row of `drive`, the dead ones too.
    fn rows(&self, drive: &str) -> Result<Vec<Row>, Value> {
        let rows = self
            .domain
            .source
            .replica
            .query(
                "SELECT id, parent_id, name, kind, lifecycle, mtime_ms, content_id, size \
                 FROM files_entries \
                 WHERE drive_key = ?",
                &[json!(drive_key(&self.files, drive)?)],
            )
            .map_err(|error| replica_failure(&error))?;
        let text =
            |value: Option<&Value>| value.and_then(Value::as_str).unwrap_or_default().to_owned();
        // A replica may hold a whole number as its digits.
        let size = |value: Option<&Value>| {
            value
                .and_then(|v| v.as_u64().or_else(|| v.as_str()?.parse().ok()))
                .unwrap_or(0)
        };
        Ok(rows
            .iter()
            .map(|row| Row {
                id: text(row.get("id")),
                parent: text(row.get("parent_id")),
                name: text(row.get("name")),
                dir: row.get("kind").and_then(Value::as_str) == Some("dir"),
                live: row.get("lifecycle").and_then(Value::as_str) == Some("live"),
                mtime_ms: row.get("mtime_ms").and_then(Value::as_i64).unwrap_or(0),
                content: text(row.get("content_id")),
                size: size(row.get("size")),
            })
            .collect())
    }

    /// The job of `due`, claimed; `None` when somebody else has it.
    fn take(
        &self,
        about: &(String, String),
        start: Start,
        now: u64,
    ) -> Result<Option<(String, AttemptId)>, Value> {
        self.domain
            .hold(NODES_VARIABLE, &[self.domain.name().to_owned()])?;
        self.domain
            .jobs
            .declare(CAPABILITY)
            .map_err(|e| jobs_failure(&e))?;
        let job = match start {
            Start::Waiting(job) => job.id.clone(),
            Start::New(id) => {
                let params = json!({"entry": about.0, "reason": about.1});
                let request = SubmitRequest {
                    kind: KIND.to_owned(),
                    input: Some(JobInput {
                        refs: Vec::new(),
                        params: params.as_object().cloned().unwrap_or_default(),
                    }),
                    runs_on: RunsOn::Node(CAPABILITY.to_owned()),
                    max_attempts: MAX_ATTEMPTS,
                };
                let sent = self
                    .domain
                    .jobs
                    .submit_as(&id, request, now)
                    .map_err(|e| jobs_failure(&e))?;
                match (sent.outcome, sent.code.as_deref().map(plain_code)) {
                    (Outcome::Accepted, _) | (Outcome::Refused, Some("job_exists")) => id,
                    (Outcome::Refused, code) => {
                        return Err(never(code.unwrap_or("refused"), &sent.sentence))
                    }
                    (Outcome::Pending, _) => return Err(offline()),
                }
            }
        };
        match self
            .domain
            .jobs
            .claim(&job, LEASE_MS, CLAIM_WAIT.min(self.domain.wait))
        {
            Ok(Taken::Held(attempt)) => Ok(Some((job, attempt))),
            Ok(Taken::Missed(_)) => Ok(None),
            Err(error) => Err(jobs_failure(&error)),
        }
    }

    /// What hearing `due` needs, below `to`.
    fn bring(&self, due: &Due, to: &Path) -> Result<(), Value> {
        let media = to.join("media");
        std::fs::create_dir_all(&media).map_err(|e| later("storage", &e.to_string()))?;
        for part in &due.files {
            self.put(&part.entry, &media.join(plain(&part.name)?))?;
        }
        // Whoever hears it sees a folder called `media`; its answer and the caller's log get no name.
        std::fs::write(to.join("title"), &due.name).map_err(|e| later("storage", &e.to_string()))
    }

    /// The drive's voices, below `to`.
    fn bring_voices(&self, drive: &str, voices: Option<&str>, to: &Path) -> Result<(), Value> {
        let bank = to.join("voices");
        std::fs::create_dir_all(&bank).map_err(|e| later("storage", &e.to_string()))?;
        let Some(root) = voices.map(str::to_owned) else {
            return Ok(());
        };
        let rows = self.rows(drive)?;
        let mut open = vec![(root, bank)];
        let mut seen = HashSet::new();
        let mut brought = 0;
        while let Some((folder, at)) = open.pop() {
            if !seen.insert(folder.clone()) {
                continue;
            }
            for row in rows
                .iter()
                .filter(|row| row.live && row.parent == folder && row.id != folder)
            {
                let at = at.join(plain(&row.name)?);
                if row.dir {
                    open.push((row.id.clone(), at));
                    continue;
                }
                brought += 1;
                if brought > MAX_VOICES {
                    return Err(never("too_large", "the voices folder holds too many files"));
                }
                self.put(&row.id, &at)?;
            }
        }
        Ok(())
    }

    /// Writes down what the job is heard from, for `done` to hold the drive against.
    fn remember(&self, job: &str, due: &Due, left: usize, again: bool) -> Result<(), Value> {
        let kept = json!({"job": job, "left": left, "again": again, "contents": contents(due)});
        std::fs::write(self.domain.state.join(IN_HAND), kept.to_string())
            .map_err(|e| later("storage", &e.to_string()))
    }

    /// The bytes of `entry` as a file of its own at `at`.
    fn put(&self, entry: &str, at: &Path) -> Result<(), Value> {
        let storage = |e: std::io::Error| later("storage", &e.to_string());
        let fetched = self
            .files
            .get(&Target::Entry(entry.to_owned()), &mut |_| {})
            .map_err(|e| files_failure(&e))?;
        if let Some(parent) = at.parent() {
            std::fs::create_dir_all(parent).map_err(storage)?;
        }
        std::fs::copy(&fetched.file, at).map_err(storage)?;
        Ok(())
    }

    /// Renews the job until this process is ended or the job is no longer its.
    fn hold(&self, job: &str, attempt: &AttemptId) -> Result<Value, Value> {
        let mut missed = 0;
        loop {
            match self.domain.jobs.renew(job, attempt) {
                Ok(()) => missed = 0,
                Err(error) => {
                    let refused = jobs_failure(&error);
                    missed += 1;
                    // The lease outlives two renewals nobody heard.
                    if refused["retryable"] != true || missed >= 3 {
                        return Err(refused);
                    }
                }
            }
            std::thread::sleep(RENEW);
        }
    }

    fn done(
        &self,
        job: &str,
        attempt: &AttemptId,
        from: &Path,
        heard_ms: u64,
        speakers: u32,
    ) -> Result<Value, Value> {
        let now = now_ms();
        let (_, drive) = self.domain.drive()?;
        let drive =
            drive.ok_or_else(|| never("target_missing", "this credential is told of no drive"))?;
        if !self
            .domain
            .hold(PAGE_VARIABLE, &Jobs::pages(self.domain.name(), now))?
        {
            return Err(never(
                "forbidden",
                "the server gives this credential no jobs",
            ));
        }
        let jobs = self
            .domain
            .jobs
            .jobs_of(KIND)
            .map_err(|e| jobs_failure(&e))?;
        let entry = jobs
            .iter()
            .find(|(known, claim)| {
                known.id == job
                    && claim.as_ref().is_some_and(|claim| {
                        claim.attempt_id == *attempt && self.domain.jobs.is_mine(claim)
                    })
            })
            .and_then(|(job, _)| subject(job))
            .map(|(entry, _)| entry)
            .ok_or_else(|| never("stale_attempt", "another attempt has this job"))?;
        // Looked at again: somebody may have transcribed it meanwhile.
        let rows = self.rows(&drive)?;
        let kept: Value = std::fs::read(self.domain.state.join(IN_HAND))
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        let look = Look {
            least: 0,
            again: kept["again"] == true,
        };
        let Some(target) = due(
            &rows,
            std::slice::from_ref(&parent_of(&rows, &entry)?),
            i64::MAX / 2,
            look,
        )
        .into_iter()
        .find(|due| due.entry == entry) else {
            return self.fail(
                job,
                attempt,
                "media.transcribe.gone",
                "It has a transcript now, or is gone.",
            );
        };
        if kept["job"] != json!(job) || kept["contents"] != contents(&target) {
            // Its source wrote another sound meanwhile: this text is the old one's.
            return self.fail(
                job,
                attempt,
                "media.transcribe.gave_way",
                "It was replaced while it was heard.",
            );
        }
        let left = kept["left"].as_u64().unwrap_or(1).saturating_sub(1);
        let names = written(from, &target)?;
        let items: Vec<Value> = names
            .iter()
            .map(|name| json!({"path": name, "from": name}))
            .collect();
        let list = ChangeList::parse(json!({"version": 1, "items": items}).to_string().as_bytes())
            .map_err(|why| never("usage", &why))?;
        let report = self
            .files
            .mirror(&drive, &target.folder, &list, from)
            .map_err(|e| files_failure(&e))?;
        if report.added + report.unchanged != names.len() as u64 {
            return self.fail(
                job,
                attempt,
                "media.transcribe.refused",
                "The drive did not take the transcript.",
            );
        }
        let result =
            json!({"outcome": "added", "heard_ms": heard_ms, "speakers": speakers, "left": left});
        self.ended(self.domain.jobs.complete(job, attempt, &result, now))
    }

    fn fail(&self, job: &str, attempt: &AttemptId, code: &str, why: &str) -> Result<Value, Value> {
        let known = FAILURES
            .into_iter()
            .find(|(known, _)| *known == code)
            .ok_or_else(|| never("usage", "--code is no code of this job"))?;
        self.ended(self.domain.jobs.fail(job, attempt, known, why, now_ms()))
    }

    fn ended(
        &self,
        sent: Result<keeper_jobs::Sent, keeper_jobs::JobsError>,
    ) -> Result<Value, Value> {
        let sent = sent.map_err(|e| jobs_failure(&e))?;
        match sent.outcome {
            Outcome::Accepted => Ok(json!({"finished": true})),
            Outcome::Pending => Ok(json!({"finished": false, "outcome": "queued"})),
            Outcome::Refused => Err(never(
                sent.code.as_deref().map_or("refused", plain_code),
                &sent.sentence,
            )),
        }
    }
}

/// The entries and contents `due` is heard from.
fn contents(due: &Due) -> Value {
    json!(due
        .files
        .iter()
        .map(|part| json!([part.entry, part.content]))
        .collect::<Vec<_>>())
}

fn signed(ms: u64) -> i64 {
    i64::try_from(ms).unwrap_or(i64::MAX)
}

/// The folder to look for `entry` in: its own parent.
fn parent_of(rows: &[Row], entry: &str) -> Result<String, Value> {
    rows.iter()
        .find(|row| row.id == entry && row.live)
        .map(|row| row.parent.clone())
        .ok_or_else(|| never("target_missing", "the recording is gone"))
}

/// The drive's key in the rows.
fn drive_key(files: &Files, drive: &str) -> Result<String, Value> {
    let root = Target::Path {
        drive: drive.to_owned(),
        path: String::new(),
    };
    files
        .resolve(&root)
        .map(|entry| entry.drive_key)
        .map_err(|e| files_failure(&e))
}

/// A row's name as one plain part of a path.
fn plain(name: &str) -> Result<&str, Value> {
    match keeper_paths::plain_segments(name) {
        Ok(parts) if parts.len() == 1 => Ok(name),
        _ => Err(never(
            "path_refused",
            "a file of the recording has no plain name",
        )),
    }
}

/// The two files `keeper-transcribe` left in `from`, by the names they must have.
fn written(from: &Path, target: &Due) -> Result<[String; 2], Value> {
    let stem = match (&target.files[..], target.recording) {
        ([part], false) => format!("{}.transcript", part.name),
        _ => "transcript".to_owned(),
    };
    let names = [format!("{stem}.json"), format!("{stem}.md")];
    for name in &names {
        let plain = std::fs::symlink_metadata(from.join(name)).is_ok_and(|meta| meta.is_file());
        if !plain {
            return Err(never(
                "usage",
                "--from: it does not hold the transcript's two files",
            ));
        }
    }
    Ok(names)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Long after every job here ended.
    const DAYS: u64 = 60 * 24 * REST_MS;
    const GAVE_WAY: Option<&str> = Some("media.transcribe.gave_way");

    fn about(reason: &str) -> (String, String) {
        ("E".to_owned(), reason.to_owned())
    }

    fn job(id: &str, state: JobState, code: Option<&str>) -> (Job, Option<JobClaim>) {
        of("due 1", id, state, code)
    }

    fn of(reason: &str, id: &str, state: JobState, code: Option<&str>) -> (Job, Option<JobClaim>) {
        let job = serde_json::from_value(json!({
            "id": id, "domain": "d", "page_key": "d/open", "kind": KIND,
            "input": {"refs": [], "params": {"entry": "E", "reason": reason}}, "input_blob": null,
            "input_digest": "", "runs_on": "node:transcribe", "state": state, "attempt": 2,
            "max_attempts": 2, "not_before_ms": 0, "plan_blob": null, "plan_attempt_id": null,
            "note": null, "result": null, "result_blob": null, "effects": null, "error_code": code,
            "error_sentence": null, "submitter_actor": "a", "submitter_client": "c",
            "submitter_context": null, "submitted_at_ms": 1, "updated_at_ms": 1, "ended_at_ms": 2,
            "cancel_requested_at_ms": null, "revision": 1, "author_actor": "a", "author_client": "c",
        }))
        .expect("a job");
        (job, None)
    }

    fn begins(jobs: &[(Job, Option<JobClaim>)], now: u64) -> bool {
        matches!(
            start("d", &about("due 1"), jobs, |_| false, now),
            Some(Start::New(_))
        )
    }

    fn many(count: usize, code: Option<&str>) -> Vec<(Job, Option<JobClaim>)> {
        (0..count)
            .map(|i| job(&i.to_string(), JobState::Dead, code))
            .collect()
    }

    #[test]
    fn the_same_recording_asked_for_twice_is_one_job_and_the_one_after_another() {
        let (last, _) = job("1", JobState::Dead, None);
        let first = job_id("drive", &about("due 1"), None, DAYS);
        assert_eq!(first, job_id("drive", &about("due 1"), None, DAYS));
        assert_ne!(first, job_id("other", &about("due 1"), None, DAYS));
        assert_ne!(
            first,
            job_id("drive", &about("due 2"), None, DAYS),
            "another sound"
        );
        assert_ne!(first, job_id("drive", &about("due 1"), Some(&last), DAYS));
        assert_ne!(
            first,
            job_id("drive", &about("due 1"), None, 2 * DAYS),
            "a later month"
        );
        assert!(keeper_jobs_api::is_ulid(&first));
    }

    #[test]
    fn a_try_that_was_cut_is_begun_anew_and_a_recording_at_fault_is_not() {
        assert!(begins(&[], DAYS));
        assert!(begins(&[job("1", JobState::Dead, None)], DAYS));
        assert!(begins(&[job("1", JobState::Dead, GAVE_WAY)], DAYS));
        let unreadable = Some("media.transcribe.unreadable");
        assert!(!begins(&[job("1", JobState::Dead, unreadable)], DAYS));
        assert!(!begins(
            &[job("1", JobState::Failed, Some("media.transcribe.refused"))],
            DAYS
        ));
        assert!(
            !begins(&[job("1", JobState::Succeeded, None)], DAYS),
            "somebody deleted it"
        );
        assert!(
            !begins(&[job("1", JobState::Cancelled, None)], DAYS),
            "a person ended it"
        );
    }

    #[test]
    fn a_recording_replaced_since_it_could_not_be_read_is_heard() {
        let old = of(
            "due 0",
            "1",
            JobState::Dead,
            Some("media.transcribe.unreadable"),
        );
        assert!(begins(&[old], DAYS));
    }

    #[test]
    fn a_persons_own_job_that_waits_is_taken_whatever_it_says() {
        let asked = [of("asked", "1", JobState::Queued, None)];
        let found = start("d", &about("due 1"), &asked, |_| false, DAYS);
        assert!(matches!(found, Some(Start::Waiting(job)) if job.id == "1"));
    }

    #[test]
    fn a_try_that_was_cut_rests_longer_each_time_and_never_more_than_a_week() {
        for (count, hours) in [(1, 1), (2, 2), (4, 8), (30, 7 * 24)] {
            let jobs = many(count, GAVE_WAY);
            assert!(!begins(&jobs, hours * REST_MS), "{count}");
            assert!(begins(&jobs, hours * REST_MS + 2), "{count}");
        }
    }

    #[test]
    fn a_recording_after_which_the_machine_is_silent_each_time_is_let_go() {
        assert!(begins(&many(MAX_SILENT - 1, None), DAYS));
        assert!(!begins(&many(MAX_SILENT, None), DAYS));
        let mut jobs = many(MAX_SILENT, None);
        jobs.push(job("9", JobState::Dead, GAVE_WAY));
        assert!(begins(&jobs, DAYS), "it came to an answer since");
    }

    #[test]
    fn a_name_that_is_a_path_is_refused() {
        assert!(plain("a/b.mp3").is_err());
        assert!(plain("..").is_err());
        assert_eq!(plain("a b.mp3"), Ok("a b.mp3"));
    }
}
