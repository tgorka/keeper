//! `keeper-cli connections` (graph-modules E11 S1): what a runner asks a drive
//! for. A drive's shared configuration says what it follows
//! ([`keeper_settings_api::connections`]); a runner on one named machine claims
//! a run that is due, brings the files with `files mirror`, and ends the run.
//!
//! - `ls`: every connection, its last run, and since when it is due or late;
//! - `claim --runner <name>`: the next run that is this machine's: one a
//!   person asked for, one that was cut, or one that is due now;
//! - `renew`: the run in hand stays this runner's;
//! - `finish`: the run ended, with its result and the folders it gives a place
//!   on the map, or with why it failed.
//!
//! Every verb runs in-process alone, on a state of its own that it holds: the
//! verbs are on no catalogue, so no listener, MCP door or agent reaches them.
//! The token is read only from the `0600` file `--token-file` names, and never
//! printed.
//!
//! A runner's own credential reads the documents at `GET
//! /<database>/connections`; any other is answered as for an unknown route,
//! and then they are read from the shared configuration this device holds.
//!
//! Nothing is started on old rows: a run is claimed only after the server was
//! heard and every row that decides it is here. The id of a scheduled run's
//! job is made from the run before it, so two callers that both find a
//! connection due start one run.
//!
//! Exit codes: `0` done · `1` may succeed later · `2` refused, the same call
//! never will · `4` the end of a run waits in the queue and goes out with the
//! next `claim`.

mod nodes;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use clap::Subcommand;
use keeper_files::{Files, FilesError, Layout, Target};
use keeper_files_api::rows::Kind;
use keeper_jobs::queue::EntryState;
use keeper_jobs::worker::{plain_code, Taken};
use keeper_jobs::{Jobs, JobsError, Outcome, SubmitRequest, NODES_VARIABLE, PAGE_VARIABLE};
use keeper_jobs_api::command::{Descriptor, JobInput};
use keeper_jobs_api::model::{AttemptId, Job, JobClaim, JobState, RunsOn};
use keeper_ports::{LinkState, ReplicaError, Source, WindowBase};
use keeper_settings_api::connections::{
    self as contract, Document, OpenRun, Refused, Runs, CAPABILITY, FAILURES, JOB_KIND, LEASE_MS,
    MAX_ATTEMPTS,
};
use serde_json::{json, Map, Value};
use sha2::{Digest as _, Sha256};

use crate::files::{self, failure};
use crate::output::Printer;
use crate::{EXIT_CONFIG, EXIT_DEFERRED, EXIT_FAILURE, EXIT_OK};

const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
/// How often a wait looks at the replica.
const POLL: Duration = Duration::from_millis(20);
/// How long a claim's row is waited for.
const CLAIM_WAIT: Duration = Duration::from_secs(15);
/// The most bytes read of a result or a nodes file.
const FILE_MAX_BYTES: u64 = 4 * 1024 * 1024;
/// The failure after which the same run is tried again.
const SOURCE_AWAY: &str = "connection.sync.source_unavailable";
/// How long it is let rest after its first attempt; twice that after its second.
const RETRY_PAUSE_MS: u64 = 5 * 60 * 1_000;
/// The drive a connection's target is in, where a domain has several.
const MAIN_DRIVE: &str = "main";

/// `connections`' arguments; those of the domain before or after the verb.
#[derive(clap::Args)]
pub(crate) struct Args {
    /// This runner's state directory, its own.
    #[arg(long, global = true)]
    state: Option<PathBuf>,
    /// The server's address.
    #[arg(long, global = true)]
    url: Option<String>,
    /// The domain whose connections these are.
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
    #[arg(long, global = true, default_value_t = 90_000)]
    wait_ms: u64,
    #[command(subcommand)]
    verb: Verb,
}

#[derive(Subcommand)]
enum Verb {
    /// Every connection of the domain, its last run, and when it is due.
    Ls,
    /// Take the next run of the connections that name this runner.
    Claim {
        /// This machine's name, as the documents write it.
        #[arg(long)]
        runner: String,
    },
    /// Keep the run in hand; refused once it was cancelled or lost.
    Renew {
        #[command(flatten)]
        run: InHand,
    },
    /// End the run in hand.
    Finish {
        #[command(flatten)]
        run: InHand,
        /// The run's result, a JSON file.
        #[arg(long, required_unless_present = "failed", conflicts_with = "failed")]
        result: Option<PathBuf>,
        /// The folders to give a place on the map, a JSON file.
        #[arg(long, requires = "result")]
        nodes: Option<PathBuf>,
        /// The code of the failure that ended it.
        #[arg(long, requires = "sentence")]
        failed: Option<String>,
        /// One sentence for a person: why it failed.
        #[arg(long, requires = "failed")]
        sentence: Option<String>,
    },
}

/// The run a verb speaks of, as `claim` answered it.
#[derive(clap::Args)]
struct InHand {
    /// The run's job.
    #[arg(long)]
    job: String,
    /// The attempt that holds it.
    #[arg(long)]
    attempt: String,
}

pub(crate) fn main(args: Args, printer: &Printer) -> u8 {
    let answer = run(args).unwrap_or_else(|refused| refused);
    printer.answer(&answer, sentence);
    exit_code(&answer)
}

fn exit_code(answer: &Value) -> u8 {
    if answer["ok"] == true {
        return if answer["outcome"] == "queued" {
            EXIT_DEFERRED
        } else {
            EXIT_OK
        };
    }
    if answer["retryable"] == true {
        EXIT_FAILURE
    } else {
        EXIT_CONFIG
    }
}

fn sentence(answer: &Value) -> String {
    let text = |value: &Value| value.as_str().unwrap_or_default().to_owned();
    if answer["ok"] != true {
        return format!("{}: {}", text(&answer["code"]), text(&answer["error"]));
    }
    if let Some(connections) = answer["connections"].as_array() {
        return connections
            .iter()
            .map(|c| {
                let state = match (&c["refused"], &c["last_run"]) {
                    (Value::Object(refused), _) => format!(
                        "refused: {}: {}",
                        text(&refused["key"]),
                        text(&refused["sentence"])
                    ),
                    (_, Value::Object(run)) => text(&run["state"]),
                    _ => "never ran".to_owned(),
                };
                let late = if c["late_since_ms"].is_null() {
                    ""
                } else {
                    "\tlate"
                };
                format!("{}\t{state}{late}", text(&c["name"]))
            })
            .collect::<Vec<_>>()
            .join("\n");
    }
    if let Some(run) = answer["run"].as_object() {
        return format!(
            "{} {} {}",
            text(&run["connection"]),
            text(&run["job_id"]),
            text(&run["attempt_id"])
        );
    }
    if answer["renewed"] == true {
        return "renewed".to_owned();
    }
    if answer["outcome"] == "queued" {
        return "the end of the run waits in the queue".to_owned();
    }
    if answer["finished"] == true {
        return "finished".to_owned();
    }
    "nothing is due".to_owned()
}

/// A refusal the same call never gets past.
fn never(code: &str, message: &str) -> Value {
    failure(code, message)
}

/// A failure the same call may get past.
fn later(code: &str, message: &str) -> Value {
    let mut answer = failure(code, message);
    answer["retryable"] = json!(true);
    answer
}

fn offline() -> Value {
    later("offline", "the server is not reached")
}

/// The replica's or the server's error, by whether asking again may help.
fn replica_failure(error: &ReplicaError) -> Value {
    match error {
        ReplicaError::Rejected { code, message }
        | ReplicaError::Remote {
            code,
            message,
            retryable: false,
        } => never(plain_code(code), message),
        ReplicaError::Unheard { .. } | ReplicaError::NotSyncing | ReplicaError::Closed => offline(),
        other => later(&files::replica_code(other), &other.to_string()),
    }
}

fn jobs_failure(error: &JobsError) -> Value {
    match error {
        JobsError::Invalid(refusal) => never(refusal.code(), "the command breaks the contract"),
        JobsError::UnknownJob => never("unknown_job", "no such run"),
        JobsError::Storage(message) => later("storage", message),
        JobsError::Replica(error) => replica_failure(error),
        JobsError::Refused { code, sentence } => never(code, sentence),
        JobsError::Unheard => offline(),
    }
}

/// A verb of `files` as this module's answers tell a retry: by its exit code.
fn files_answer(answer: Value) -> Value {
    let mut answer = answer;
    if files::exit_code(&answer) == EXIT_FAILURE {
        answer["retryable"] = json!(true);
    }
    answer
}

fn files_failure(error: &FilesError) -> Value {
    files_answer(keeper_files::module::failure_answer(error))
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|since| u64::try_from(since.as_millis()).ok())
        .unwrap_or(0)
}

fn run(args: Args) -> Result<Value, Value> {
    let given = |value: Option<String>, flag: &str| {
        value
            .filter(|value| !value.is_empty())
            .ok_or_else(|| never("usage", &format!("connections needs --{flag}")))
    };
    let Some(state) = args.state else {
        return Err(never("usage", "connections needs --state"));
    };
    let Some(token_file) = args.token_file else {
        return Err(never(
            "config",
            "connections reads its token only from --token-file (a 0600 file)",
        ));
    };
    let wait = Duration::from_millis(args.wait_ms);
    let opened = files::Args {
        state,
        url: given(args.url, "url")?.trim_end_matches('/').to_owned(),
        database: given(args.database, "database")?,
        actor: given(args.actor, "actor")?,
        client: given(args.client, "client")?,
        opening: files::Opening::with_file(token_file.clone(), wait),
    };
    // What can be refused without the server is refused before it is asked.
    let task = Task::of(args.verb)?;
    let token = files::token_from_file(&token_file)?;
    let holder = format!("keeper-cli connections, pid {}", std::process::id());
    let _lock = crate::modes::hold(&opened.state, &holder)
        .map_err(|refusal| files_answer(files::busy(&refusal)))?;
    if let Err(error) = files::admit(&opened, &token).map_err(files_answer)? {
        return Err(replica_failure(&error));
    }
    let source = files::open(&opened, &token, &[]).map_err(files_answer)?;
    let domain = Domain {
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
    };
    let answer = match &task {
        Task::Ls => domain.ls(),
        Task::Claim { runner } => domain.claim(runner),
        Task::Renew { job, attempt } => domain.renew(job, attempt),
        Task::Finish { job, attempt, end } => domain.finish(job, attempt, end),
    };
    domain.source.replica.close();
    domain.source.replica.join();
    answer.map(|mut answer| {
        answer["ok"] = json!(true);
        answer
    })
}

/// A verb whose arguments were read and are sound.
enum Task {
    Ls,
    Claim {
        runner: String,
    },
    Renew {
        job: String,
        attempt: AttemptId,
    },
    Finish {
        job: String,
        attempt: AttemptId,
        end: End,
    },
}

/// How a run ended.
enum End {
    Done {
        result: Map<String, Value>,
        nodes: Vec<nodes::Line>,
    },
    Failed {
        code: &'static str,
        retryable: bool,
        sentence: String,
    },
}

impl Task {
    fn of(verb: Verb) -> Result<Self, Value> {
        let attempt = |run: &InHand| {
            AttemptId::parse(&run.attempt)
                .filter(|_| keeper_jobs_api::is_ulid(&run.job))
                .ok_or_else(|| never("usage", "--job and --attempt are ids `claim` answered"))
        };
        Ok(match verb {
            Verb::Ls => Self::Ls,
            Verb::Claim { runner } if contract::is_name(&runner) => Self::Claim { runner },
            Verb::Claim { .. } => {
                return Err(never(
                    "usage",
                    "--runner is a machine's name: a lowercase word of at most 32 characters",
                ))
            }
            Verb::Renew { run } => Self::Renew {
                attempt: attempt(&run)?,
                job: run.job,
            },
            Verb::Finish {
                run,
                result,
                nodes,
                failed,
                sentence,
            } => {
                let end = match (result, failed) {
                    (Some(result), _) => End::Done {
                        result: read_result(&result)?,
                        nodes: match nodes {
                            Some(file) => read_json::<nodes::File>(&file, "--nodes")?.nodes,
                            None => Vec::new(),
                        },
                    },
                    (None, code) => {
                        let (code, retryable) = FAILURES
                            .into_iter()
                            .find(|(known, _)| Some(*known) == code.as_deref())
                            .ok_or_else(|| never("usage", "--failed is no code of a run"))?;
                        End::Failed {
                            code,
                            retryable,
                            sentence: sentence.unwrap_or_default(),
                        }
                    }
                };
                Self::Finish {
                    attempt: attempt(&run)?,
                    job: run.job,
                    end,
                }
            }
        })
    }
}

/// The JSON of `file`; the refusal names the flag and where, never the text.
fn read_json<T: serde::de::DeserializeOwned>(file: &Path, flag: &str) -> Result<T, Value> {
    use std::io::Read as _;
    let refused = |why: String| never("usage", &format!("{flag}: {why}"));
    let mut bytes = Vec::new();
    std::fs::File::open(file)
        .and_then(|open| open.take(FILE_MAX_BYTES + 1).read_to_end(&mut bytes))
        .map_err(|e| refused(e.to_string()))?;
    if bytes.len() as u64 > FILE_MAX_BYTES {
        return Err(refused("too large".to_owned()));
    }
    serde_json::from_slice(&bytes)
        .map_err(|e| refused(format!("line {}, column {}", e.line(), e.column())))
}

/// A run's result as the contract writes it: an object that names its
/// connection and says how it went.
fn read_result(file: &Path) -> Result<Map<String, Value>, Value> {
    let result: Map<String, Value> = read_json(file, "--result")?;
    let went = result.get("outcome").and_then(Value::as_str);
    if !matches!(went, Some("ok" | "partial"))
        || !result.get("connection").is_some_and(Value::is_string)
    {
        return Err(never(
            "usage",
            "--result: it needs `connection` and an `outcome` of `ok` or `partial`",
        ));
    }
    Ok(result)
}

/// One run, from its job.
struct Run {
    job: Job,
    claim: Option<JobClaim>,
    connection: String,
    runner: String,
}

impl Run {
    fn of(job: Job, claim: Option<JobClaim>) -> Option<Self> {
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
    fn is_held(&self, now_ms: u64) -> bool {
        self.job.state == JobState::Claimed
            && self
                .claim
                .as_ref()
                .is_some_and(|claim| !keeper_jobs_api::transition::lapsed(claim, now_ms))
    }

    /// Whether it still counts as `document`'s run: one placed with a machine
    /// that is no longer the connection's runner is nobody's to take, and is
    /// waited for only while that machine is at it.
    fn is_open_for(&self, document: &Document, now_ms: u64) -> bool {
        !self.job.state.is_terminal() && (self.runner == document.runner || self.is_held(now_ms))
    }
}

/// What the runs of the connection `name` come to.
fn runs_of(runs: &[Run], name: &str, document: &Document, now_ms: u64) -> Runs {
    let own = || runs.iter().filter(|run| run.connection == name);
    Runs {
        last_ended_ms: own().filter_map(|run| run.job.ended_at_ms).max(),
        open: own()
            .filter(|run| run.is_open_for(document, now_ms))
            .map(|run| {
                if run.is_held(now_ms) {
                    OpenRun::Running
                } else {
                    OpenRun::Waiting {
                        since_ms: run.job.submitted_at_ms,
                    }
                }
            })
            // One that is under way speaks for the connection.
            .max_by_key(|open| (*open == OpenRun::Running, std::cmp::Reverse(since(open)))),
    }
}

fn since(open: &OpenRun) -> u64 {
    match open {
        OpenRun::Waiting { since_ms } => *since_ms,
        OpenRun::Running => 0,
    }
}

/// The job id of the run after `last` on the document's runner: the same for
/// everybody who sees the same last run, so one run is started however many ask. Without a last run
/// it is this document's first one of the month.
fn next_job_id(
    domain: &str,
    name: &str,
    document: &Document,
    last: Option<&Run>,
    now_ms: u64,
) -> String {
    let after = match last {
        Some(run) => run.job.id.clone(),
        None => format!(
            "{} {}",
            keeper_jobs_api::page::month(domain, now_ms),
            json!(document)
        ),
    };
    // Another machine's run is another run, even after the same last one.
    let runner = &document.runner;
    let digest = Sha256::digest(format!("{domain}\n{name}\n{runner}\n{after}").as_bytes());
    let mut random = [0_u8; 16];
    random[6..].copy_from_slice(&digest[..10]);
    let at = last.and_then(|run| run.job.ended_at_ms).unwrap_or(0);
    ulid::Ulid::from_parts(at, u128::from_be_bytes(random)).to_string()
}

/// A drive's connection as the server has it.
struct Kept {
    read: Result<Document, Refused>,
    /// When it was written, if this credential is told.
    written_ms: Option<u64>,
}

/// The domain a verb acts on, opened.
struct Domain {
    source: Source,
    jobs: Jobs,
    url: String,
    state: PathBuf,
    token: String,
    /// How long the whole verb may wait for rows.
    wait: Duration,
    since: Instant,
}

impl Domain {
    fn name(&self) -> &str {
        &self.source.database
    }

    fn left(&self) -> Duration {
        self.wait.saturating_sub(self.since.elapsed())
    }

    /// Hold exactly `values` of `variable` and wait until the server gave every
    /// one of them, in a round of this process. `Ok(false)`: it refuses one.
    fn hold(&self, variable: &str, values: &[String]) -> Result<bool, Value> {
        let replica = &self.source.replica;
        let base = WindowBase::along(variable);
        let failed = |error: ReplicaError| replica_failure(&error);
        replica.set_window(&base, values).map_err(failed)?;
        replica.sync_now();
        // A refusal kept from an earlier run may be over: it is asked for
        // afresh once.
        let mut asked_again = false;
        loop {
            match replica.state().link {
                LinkState::Connected => {
                    let refused = replica.revoked_units(&base).map_err(failed)?;
                    if refused.iter().any(|unit| values.contains(unit)) {
                        if asked_again {
                            return Ok(false);
                        }
                        asked_again = true;
                        replica.set_window(&base, &[]).map_err(failed)?;
                        replica.set_window(&base, values).map_err(failed)?;
                        replica.sync_now();
                    } else {
                        let held = replica.window_state(&base).map_err(failed)?;
                        if values
                            .iter()
                            .all(|v| held.units.contains(v) && !held.pending.contains(v))
                        {
                            return Ok(true);
                        }
                    }
                }
                LinkState::Connecting => {}
                LinkState::Refused => {
                    return Err(never(
                        "sync.credential_refused",
                        "the server refused this credential",
                    ))
                }
                LinkState::Offline | LinkState::Closed | LinkState::Local => return Err(offline()),
            }
            if self.left().is_zero() {
                return Err(later(
                    "not_here_yet",
                    "the rows are still arriving; the next call goes on from here",
                ));
            }
            std::thread::sleep(POLL);
        }
    }

    /// The drive's connections, by name.
    fn documents(&self) -> Result<BTreeMap<String, Kept>, Value> {
        let asked = keeper_replica::transfer::connections_body(
            &self.url,
            self.name(),
            &self.token,
            REQUEST_TIMEOUT,
        )
        .map_err(|error| replica_failure(&error))?;
        let texts: BTreeMap<String, (String, Option<u64>)> = match asked {
            Some(body) => told(&body).ok_or_else(|| {
                later(
                    "unreadable",
                    "the server's list of connections does not read",
                )
            })?,
            None => self.configured()?,
        };
        let read = contract::read_all(
            texts
                .iter()
                .map(|(name, (text, _))| (name.as_str(), text.as_str())),
        );
        Ok(read
            .into_iter()
            .map(|(name, read)| {
                let written_ms = texts.get(&name).and_then(|(_, at)| *at);
                (name, Kept { read, written_ms })
            })
            .collect())
    }

    /// The documents in the shared configuration this device holds.
    fn configured(&self) -> Result<BTreeMap<String, (String, Option<u64>)>, Value> {
        if !self.hold("dir", &[self.name().to_owned()])? {
            return Err(never(
                "forbidden",
                "the server gives this credential no connections",
            ));
        }
        let rows = self
            .source
            .replica
            .query("SELECT key, value, updated_at_ms FROM config_values", &[])
            .map_err(|error| replica_failure(&error))?;
        Ok(rows
            .iter()
            .filter_map(|row| {
                let name = contract::name_of(row.get("key")?.as_str()?)?;
                // The column holds JSON; a document is its string.
                let text = match row.get("value")? {
                    Value::String(raw) => match serde_json::from_str(raw) {
                        Ok(Value::String(text)) => text,
                        _ => raw.clone(),
                    },
                    // A text too long to stand in the row is no document.
                    _ => String::new(),
                };
                let written = row.get("updated_at_ms").and_then(Value::as_u64);
                Some((name.to_owned(), (text, written)))
            })
            .collect())
    }

    /// The domain's runs, once they are all here.
    fn runs(&self, now_ms: u64) -> Result<Vec<Run>, Value> {
        if !self.hold(PAGE_VARIABLE, &Jobs::pages(self.name(), now_ms))? {
            return Err(never(
                "forbidden",
                "the server gives this credential no jobs of the domain",
            ));
        }
        self.runs_here()
    }

    fn runs_here(&self) -> Result<Vec<Run>, Value> {
        let jobs = self.jobs.jobs().map_err(|e| jobs_failure(&e))?;
        Ok(jobs
            .into_iter()
            .filter_map(|(job, claim)| Run::of(job, claim))
            .collect())
    }

    fn ls(&self) -> Result<Value, Value> {
        let documents = self.documents()?;
        let now = now_ms();
        let runs = self.runs(now)?;
        let connections: Vec<Value> = documents
            .iter()
            .map(|(name, kept)| listed(name, kept, &runs, now))
            .collect();
        Ok(json!({ "connections": connections }))
    }

    /// Send what waits in the queue; nothing new is started before the server
    /// took the end of an earlier run.
    fn flush(&self, now_ms: u64) -> Result<(), Value> {
        // A server that refuses this runner is asked twice a minute.
        self.jobs.forget_refused().map_err(|e| jobs_failure(&e))?;
        let sent = self.jobs.flush(now_ms).map_err(|e| jobs_failure(&e))?;
        if sent.iter().any(|sent| sent.outcome == Outcome::Pending) {
            return Err(offline());
        }
        Ok(())
    }

    fn claim(&self, runner: &str) -> Result<Value, Value> {
        let now = now_ms();
        self.flush(now)?;
        let documents = self.documents()?;
        let mine: BTreeMap<&str, &Document> = documents
            .iter()
            .filter_map(|(name, kept)| Some((name.as_str(), kept.read.as_ref().ok()?)))
            .filter(|(_, document)| document.runner == runner)
            .collect();
        if mine.is_empty() {
            return Ok(json!({"run": null, "next_due_ms": null}));
        }
        let runs = self.runs(now)?;
        // The end of a run the server took, and whose row is not here yet: its
        // connection waits for the next call.
        let ending: Vec<String> = self
            .jobs
            .unsettled()
            .map_err(|e| jobs_failure(&e))?
            .into_iter()
            .filter(|entry| {
                entry.state == EntryState::Accepted
                    && matches!(entry.descriptor, Descriptor::Complete | Descriptor::Fail)
            })
            .map(|entry| entry.job_id)
            .collect();
        let mut next: Option<u64> = None;
        // A run that waits comes first, the one that waits longest before the
        // others; then what is due, the longest due first.
        let mut candidates: Vec<(u8, u64, &str, Option<&Run>)> = Vec::new();
        for (name, document) in &mine {
            let state = runs_of(&runs, name, document, now);
            let waiting = runs.iter().filter(|run| {
                run.connection == *name
                    && run.runner == runner
                    && !run.job.state.is_terminal()
                    && !ending.contains(&run.job.id)
                    && rested_ms(&run.job) <= now
                    // Its own attempt of before was cut: this machine runs one
                    // at a time, so nobody is at it any more.
                    && (!run.is_held(now)
                        || run.claim.as_ref().is_some_and(|c| self.jobs.is_mine(c)))
            });
            candidates.extend(waiting.map(|run| (0, run.job.submitted_at_ms, *name, Some(run))));
            let resting = runs
                .iter()
                .filter(|run| run.connection == *name && run.runner == runner)
                .map(|run| rested_ms(&run.job))
                .filter(|at| *at > now);
            next = next.into_iter().chain(resting).min();
            if state.open.is_none() {
                let written = documents.get(*name).and_then(|kept| kept.written_ms);
                let at = contract::due_ms(document.every, &state, written);
                if contract::due(document.every, &state, now) {
                    candidates.push((1, at.unwrap_or(0), *name, None));
                } else {
                    next = next.into_iter().chain(at).min();
                }
            }
        }
        candidates.sort_by_key(|(kind, at, name, _)| (*kind, *at, *name));
        for (_, _, name, waiting) in candidates {
            let document = mine[name];
            // Asked before the run is taken: an attempt is not spent on a
            // drive whose rows are not here.
            let target = self.target(&document.target)?;
            self.declare()?;
            let (job_id, params) = match waiting {
                Some(run) => (run.job.id.clone(), params_of(&run.job)),
                None => self.submit(name, document, runner, &runs, now)?,
            };
            match self
                .jobs
                .claim(&job_id, LEASE_MS, CLAIM_WAIT.min(self.wait))
            {
                Ok(Taken::Held(attempt)) => {
                    return Ok(json!({"run": {
                        "job_id": job_id,
                        "attempt_id": attempt,
                        "connection": name,
                        "document": document,
                        "params": params,
                        "target_entry_id": target,
                    }}));
                }
                // Somebody else has it, or the claim ended it: the next one.
                Ok(Taken::Missed(_)) => {}
                Err(error) => return Err(jobs_failure(&error)),
            }
        }
        Ok(json!({"run": null, "next_due_ms": next}))
    }

    /// Say that this client runs connections, unless the server knows.
    fn declare(&self) -> Result<(), Value> {
        // Refused rows only cost a second declaration.
        self.hold(NODES_VARIABLE, &[self.name().to_owned()])?;
        self.jobs.declare(CAPABILITY).map_err(|e| jobs_failure(&e))
    }

    /// Submit the run that is due; its job's id and params.
    fn submit(
        &self,
        name: &str,
        document: &Document,
        runner: &str,
        runs: &[Run],
        now_ms: u64,
    ) -> Result<(String, Value), Value> {
        let last = runs
            .iter()
            .filter(|run| run.connection == name && run.job.ended_at_ms.is_some())
            .max_by_key(|run| (run.job.ended_at_ms, &run.job.id));
        let job_id = next_job_id(self.name(), name, document, last, now_ms);
        let params = json!({"connection": name, "runner": runner, "reason": "schedule"});
        let request = SubmitRequest {
            kind: JOB_KIND.to_owned(),
            input: Some(JobInput {
                refs: Vec::new(),
                params: params.as_object().cloned().unwrap_or_default(),
            }),
            runs_on: RunsOn::Node(CAPABILITY.to_owned()),
            max_attempts: MAX_ATTEMPTS,
        };
        let sent = self
            .jobs
            .submit_as(&job_id, request, now_ms)
            .map_err(|e| jobs_failure(&e))?;
        match (sent.outcome, sent.code.as_deref().map(plain_code)) {
            // Another caller started it: whoever claims it has it.
            (Outcome::Accepted, _) | (Outcome::Refused, Some("job_exists")) => Ok((job_id, params)),
            (Outcome::Refused, code) => Err(never(code.unwrap_or("refused"), &sent.sentence)),
            (Outcome::Pending, _) => Err(offline()),
        }
    }

    /// The domain's files, to find a folder in; nothing is fetched or sent.
    fn files(&self) -> Result<Files, Value> {
        Files::new(
            &self.url,
            self.source.clone(),
            None,
            &Layout::under(&self.state),
        )
        .map_err(|e| files_failure(&e))
    }

    /// The drive the targets are in, and the domain's files with every row of
    /// it: the only drive of the domain beside the device log, or `main`.
    fn drive(&self) -> Result<(Files, Option<String>), Value> {
        let files = self.files()?;
        if !self.hold(keeper_files::DOMAIN_VARIABLE, &[self.name().to_owned()])? {
            return Ok((files, None));
        }
        let drives: Vec<String> = files
            .drives()
            .map_err(|e| files_failure(&e))?
            .into_iter()
            .map(|drive| drive.name)
            .filter(|name| name != keeper_files_api::RESERVED_DRIVE)
            .collect();
        let drive = match drives.as_slice() {
            [only] => Some(only.clone()),
            several => several.iter().find(|name| *name == MAIN_DRIVE).cloned(),
        };
        if let Some(drive) = &drive {
            files::arrived(&self.source, &files, drive, self.left()).map_err(files_answer)?;
        }
        Ok((files, drive))
    }

    /// The entry of the folder `target`; `None` when the drive has none there.
    fn target(&self, target: &str) -> Result<Option<String>, Value> {
        let (files, drive) = self.drive()?;
        let Some(drive) = drive else {
            return Ok(None);
        };
        folder_at(&files, &drive, target)
    }

    fn renew(&self, job: &str, attempt: &AttemptId) -> Result<Value, Value> {
        self.jobs
            .renew(job, attempt)
            .map_err(|e| jobs_failure(&e))?;
        Ok(json!({"renewed": true}))
    }

    fn finish(&self, job: &str, attempt: &AttemptId, end: &End) -> Result<Value, Value> {
        let now = now_ms();
        let sent = match end {
            End::Failed {
                code,
                retryable,
                sentence,
            } => self
                .jobs
                .fail(job, attempt, (code, *retryable), sentence, now),
            End::Done { result, nodes } => {
                let mut result = result.clone();
                if !self.is_ending(attempt)? {
                    let runs = self.runs(now)?;
                    let run = runs
                        .iter()
                        .find(|run| run.job.id == job)
                        .ok_or_else(|| never("unknown_job", "no such run"))?;
                    let holds = |claim: &JobClaim| claim.attempt_id == *attempt;
                    if run.claim.as_ref().is_some_and(holds) && run.job.state == JobState::Succeeded
                    {
                        // The end was taken before; only its answer was lost.
                        return Ok(json!({"finished": true}));
                    }
                    if !run
                        .claim
                        .as_ref()
                        .is_some_and(|claim| holds(claim) && self.jobs.is_mine(claim))
                    {
                        return Err(never("stale_attempt", "another attempt has this run"));
                    }
                    if result.get("connection").and_then(Value::as_str) != Some(&run.connection) {
                        return Err(never("usage", "--result: it is another connection's"));
                    }
                    if !nodes.is_empty() {
                        let brought = self.bring_nodes(&run.connection, nodes)?;
                        brought.tell(&mut result);
                    }
                }
                self.jobs
                    .complete(job, attempt, &Value::Object(result), now)
            }
        }
        .map_err(|e| jobs_failure(&e))?;
        match sent.outcome {
            Outcome::Accepted => Ok(json!({"finished": true})),
            Outcome::Pending => Ok(json!({"finished": false, "outcome": "queued"})),
            Outcome::Refused => Err(never(
                sent.code.as_deref().map_or("refused", plain_code),
                &sent.sentence,
            )),
        }
    }

    /// Whether the end of `attempt` waits in the queue already.
    fn is_ending(&self, attempt: &AttemptId) -> Result<bool, Value> {
        let waiting = self.jobs.unsettled().map_err(|e| jobs_failure(&e))?;
        Ok(waiting.iter().any(|entry| {
            matches!(entry.descriptor, Descriptor::Complete | Descriptor::Fail)
                && entry.params["payload"]["attempt_id"] == json!(attempt)
        }))
    }

    /// Give the folders `lines` name their place on the map.
    fn bring_nodes(
        &self,
        connection: &str,
        lines: &[nodes::Line],
    ) -> Result<nodes::Brought, Value> {
        let documents = self.documents()?;
        let Some(document) = documents
            .get(connection)
            .and_then(|kept| kept.read.as_ref().ok())
        else {
            return Ok(nodes::Brought::none(lines, "the connection is gone"));
        };
        let (files, drive) = self.drive()?;
        let Some(drive) = drive else {
            return Ok(nodes::Brought::none(
                lines,
                "the connection's folder is gone",
            ));
        };
        nodes::bring(self, &files, &drive, document, lines)
    }
}

/// The folder at `path` of `drive`, by its entry id.
fn folder_at(files: &Files, drive: &str, path: &str) -> Result<Option<String>, Value> {
    let target = Target::Path {
        drive: drive.to_owned(),
        path: path.to_owned(),
    };
    match files.resolve(&target) {
        Ok(entry) if entry.kind == Kind::Dir && !entry.is_root() => Ok(Some(entry.id)),
        Ok(_) | Err(FilesError::NotFound(_) | FilesError::PathRefused(_)) => Ok(None),
        Err(error) => Err(files_failure(&error)),
    }
}

/// When a run the source was away for may be tried again: some minutes after
/// each attempt, so that an outage of a moment does not use up every one.
fn rested_ms(job: &Job) -> u64 {
    if job.state == JobState::Queued && job.error_code.as_deref() == Some(SOURCE_AWAY) {
        let pause = RETRY_PAUSE_MS.saturating_mul(u64::from(job.attempt));
        job.updated_at_ms.saturating_add(pause)
    } else {
        0
    }
}

/// What a run was asked with.
fn params_of(job: &Job) -> Value {
    job.input
        .as_ref()
        .and_then(|input| input.get("params"))
        .cloned()
        .unwrap_or_else(|| json!({}))
}

/// The server's answer to a runner: `{"connections": [{"name", "document",
/// "revision"}]}`, each document its text.
fn told(body: &Value) -> Option<BTreeMap<String, (String, Option<u64>)>> {
    body.get("connections")?
        .as_array()?
        .iter()
        .map(|connection| {
            let word = |key: &str| Some(connection.get(key)?.as_str()?.to_owned());
            Some((word("name")?, (word("document")?, None)))
        })
        .collect()
}

/// One line of `ls`.
fn listed(name: &str, kept: &Kept, runs: &[Run], now_ms: u64) -> Value {
    let last = runs
        .iter()
        .filter(|run| run.connection == name)
        .max_by_key(|run| (run.job.submitted_at_ms, &run.job.id))
        .map(|run| {
            let job = &run.job;
            json!({
                "job_id": job.id, "state": job.state, "attempt": job.attempt,
                "params": params_of(job), "submitted_at_ms": job.submitted_at_ms,
                "ended_at_ms": job.ended_at_ms, "result": job.result,
                "error_code": job.error_code, "error_sentence": job.error_sentence,
            })
        });
    match &kept.read {
        Ok(document) => {
            let state = runs_of(runs, name, document, now_ms);
            json!({
                "name": name, "document": document, "last_run": last,
                "due_ms": contract::due_ms(document.every, &state, kept.written_ms),
                "late_since_ms":
                    contract::late_since_ms(document.every, &state, kept.written_ms, now_ms),
            })
        }
        // It never runs, and says why.
        Err(refused) => json!({
            "name": name, "document": null, "refused": refused, "last_run": last,
            "due_ms": null, "late_since_ms": null,
        }),
    }
}
