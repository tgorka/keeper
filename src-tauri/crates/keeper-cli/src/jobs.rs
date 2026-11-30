//! `keeper-cli jobs`: the jobs of the domains a person holds, from a shell (story 122.4).
//!
//! `ls`, `show`, `submit` and `cancel` act on the domains discovery (`GET /databases`)
//! says the credential opens, and on no other: a domain it does not open is refused
//! without being named (DF/OQ-16, DF/OQ-18).
//!
//! A listing reads each domain's replica alone; offline it shows the last state held,
//! as of when it was held, and the last list of domains discovery gave. `submit` and
//! `cancel` are checked against the contract, queued durably beside the replica and
//! sent; one the server has not answered is `pending` (exit 4), never accepted. Every
//! verb first sends what waits in the queue.
//!
//! The bearer token is read from the environment variable `--token-env` names and
//! never printed. Under `--json` every answer is keeper-jobs' view model as the jobs
//! view renders it.
//!
//! Exit codes: 0 done · 1 failed, may succeed later (offline, storage) · 2 the
//! invocation is wrong, or the server refused · 4 the command waits for its receipt.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use keeper_accounts_api::discovery::Discovery;
use keeper_jobs::{held, Jobs, JobsError, Outcome, Sent, SubmitRequest};
use keeper_jobs_api::command::JobInput;
use keeper_jobs_api::model::RunsOn;
use keeper_ports::{Link, LinkState, Replica, ReplicaError, ReplicaSpec, Source, StoreSlot};
use keeper_replica::transfer::discovery_body;
use keeper_replica::SyncularReplica;
use serde_json::{json, Value};

use crate::output::Printer;
use crate::{EXIT_CONFIG, EXIT_DEFERRED, EXIT_FAILURE, EXIT_OK};

const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const DOMAINS_FILE: &str = "jobs-domains.json";

/// Command-line arguments for `keeper-cli jobs`.
#[derive(clap::Args)]
pub struct Args {
    /// Where the replicas, the queues and the last list of domains persist.
    #[arg(long)]
    state: PathBuf,
    /// keeper-hq's base URL (`<url>/<domain>` is a domain's mount).
    #[arg(long)]
    url: String,
    #[arg(long)]
    actor: String,
    #[arg(long)]
    client: String,
    #[arg(long, default_value = "KEEPER_JOBS_TOKEN")]
    token_env: String,
    /// How long to wait for the server's first answers (milliseconds).
    #[arg(long, default_value_t = 5000)]
    wait_ms: u64,
    #[command(subcommand)]
    command: Command,
}

#[derive(clap::Subcommand)]
enum Command {
    /// The jobs of every domain you hold, or of one.
    Ls {
        #[arg(long)]
        domain: Option<String>,
    },
    /// One job, with its input, plan, note, result and effects.
    Show {
        job_id: String,
        #[arg(long)]
        domain: Option<String>,
    },
    /// Ask a domain to run a job of KIND (a name, as data).
    Submit {
        kind: String,
        #[arg(long)]
        domain: String,
        /// The input, JSON `{"refs": [...], "params": {...}}`.
        #[arg(long)]
        input: Option<String>,
        #[arg(long, default_value = "server")]
        runs_on: String,
        #[arg(long, default_value_t = 3)]
        max_attempts: u32,
    },
    /// Cancel a job you submitted.
    Cancel {
        job_id: String,
        #[arg(long)]
        domain: Option<String>,
    },
}

struct Opened(Vec<(Jobs, Arc<dyn Replica>)>);

impl Drop for Opened {
    fn drop(&mut self) {
        for (jobs, replica) in self.0.drain(..) {
            drop(jobs);
            replica.close();
            let _ = replica.join();
        }
    }
}

/// Run a `keeper-cli jobs` command, write its answer through `printer`, and return the exit code.
#[allow(clippy::needless_pass_by_value)]
pub fn main(args: Args, printer: &Printer) -> u8 {
    let answer = run(&args);
    printer.answer(&answer, sentence);
    exit_code(&answer)
}

fn failure(code: &str, message: &str) -> Value {
    json!({"ok": false, "code": code, "error": message})
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|d| u64::try_from(d.as_millis()).ok())
        .unwrap_or(0)
}

fn domains_path(state: &Path) -> PathBuf {
    state.join(DOMAINS_FILE)
}

fn write_domains(state: &Path, names: &[String]) -> Result<(), Value> {
    std::fs::create_dir_all(state).map_err(|e| failure("storage", &e.to_string()))?;
    let bytes = serde_json::to_vec(names).map_err(|e| failure("storage", &e.to_string()))?;
    std::fs::write(domains_path(state), bytes).map_err(|e| failure("storage", &e.to_string()))
}

fn read_domains(state: &Path) -> Result<Option<Vec<String>>, Value> {
    match std::fs::read(domains_path(state)) {
        Ok(bytes) => serde_json::from_slice::<Vec<String>>(&bytes)
            .map(Some)
            .map_err(|e| failure("storage", &e.to_string())),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(failure("storage", &e.to_string())),
    }
}

fn domains(args: &Args, token: &str) -> Result<Vec<String>, Value> {
    let base = args.url.trim_end_matches('/');
    match discovery_body(base, token, REQUEST_TIMEOUT) {
        Ok(body) => {
            let discovery: Discovery =
                serde_json::from_value(body).map_err(|e| failure("unreadable", &e.to_string()))?;
            let names = held(&discovery);
            write_domains(&args.state, &names)?;
            Ok(names)
        }
        Err(ReplicaError::Unheard { .. } | ReplicaError::NotSyncing) => {
            match read_domains(&args.state)? {
                Some(names) => Ok(names),
                None => Err(failure(
                    "offline",
                    "The server is not reached, and this device holds no list of your domains yet.",
                )),
            }
        }
        Err(
            ReplicaError::Remote { code, message, .. } | ReplicaError::Rejected { code, message },
        ) => Err(failure(&code, &message)),
        Err(e) => Err(failure("client.error", &e.to_string())),
    }
}

fn chosen(held_domains: &[String], domain: Option<&str>) -> Result<Vec<String>, Value> {
    match domain {
        None => Ok(held_domains.to_vec()),
        Some(d) => {
            if held_domains.iter().any(|h| h == d) {
                Ok(vec![d.to_owned()])
            } else {
                Err(failure("not_held", "This device holds no such domain."))
            }
        }
    }
}

fn open(args: &Args, token: &str, domain: &str) -> Result<(Jobs, Arc<dyn Replica>), Value> {
    std::fs::create_dir_all(&args.state).map_err(|e| failure("storage", &e.to_string()))?;
    let base = args.url.trim_end_matches('/');
    let replica = SyncularReplica::open(ReplicaSpec {
        database: domain.to_owned(),
        path: args.state.join(format!("{domain}.sqlite")),
        client_id: Some(args.client.clone()),
        link: Some(Link {
            base_url: format!("{base}/{domain}"),
            token: token.to_owned(),
            store: StoreSlot::default(),
        }),
        units: Jobs::units(domain, now_ms()),
        watch_presence: None,
    })
    .map_err(|e| failure("replica", &e.to_string()))?;
    let replica: Arc<dyn Replica> = Arc::new(replica);
    let source = Source {
        database: domain.to_owned(),
        replica: Arc::clone(&replica),
        actor: args.actor.clone(),
        client: args.client.clone(),
    };
    let jobs = Jobs::new(source, &args.state.join(format!("{domain}.jobs")));
    Ok((jobs, replica))
}

fn settle(replica: &dyn Replica, limit: Duration) {
    let since = replica.state().rows;
    replica.sync_now();
    let start = Instant::now();
    loop {
        let state = replica.state();
        match state.link {
            LinkState::Refused | LinkState::Closed | LinkState::Offline | LinkState::Local => {
                return;
            }
            LinkState::Connected if state.rows != since => return,
            LinkState::Connected | LinkState::Connecting => {}
        }
        let elapsed = start.elapsed();
        if elapsed >= limit {
            return;
        }
        let remaining = limit.saturating_sub(elapsed);
        std::thread::sleep(Duration::from_millis(100).min(remaining));
    }
}

fn jobs_failure(err: &JobsError) -> Value {
    match err {
        JobsError::Invalid(refusal) => failure(refusal.code(), &err.to_string()),
        JobsError::UnknownJob => failure("unknown_job", "No such job in your domains."),
        JobsError::Storage(msg) => failure("storage", msg),
        JobsError::Replica(replica_err) => failure("replica", &replica_err.to_string()),
    }
}

fn sent_answer(domain: &str, sent: &Sent) -> Value {
    let mut obj = match serde_json::to_value(sent) {
        Ok(Value::Object(map)) => map,
        Ok(_) => serde_json::Map::new(),
        Err(err) => return failure("client.error", &err.to_string()),
    };
    let refused = matches!(sent.outcome, Outcome::Refused);
    obj.insert("domain".to_owned(), Value::String(domain.to_owned()));
    obj.insert("ok".to_owned(), Value::Bool(!refused));
    if refused {
        let code = sent.code.as_deref().unwrap_or("refused");
        obj.insert("code".to_owned(), Value::String(code.to_owned()));
        obj.insert("error".to_owned(), Value::String(sent.sentence.clone()));
    }
    Value::Object(obj)
}

fn run(args: &Args) -> Value {
    let token = match std::env::var(&args.token_env) {
        Ok(val) if !val.trim().is_empty() => val,
        _ => {
            return failure(
                "config",
                &format!(
                    "environment variable {} is not set or empty",
                    args.token_env
                ),
            );
        }
    };

    let held_domains = match domains(args, &token) {
        Ok(list) => list,
        Err(err) => return err,
    };

    let asked_domain = match &args.command {
        Command::Ls { domain } | Command::Show { domain, .. } | Command::Cancel { domain, .. } => {
            domain.as_deref()
        }
        Command::Submit { domain, .. } => Some(domain.as_str()),
    };

    let selected = match chosen(&held_domains, asked_domain) {
        Ok(list) => list,
        Err(err) => return err,
    };

    let mut opened = Opened(Vec::with_capacity(selected.len()));
    for domain in &selected {
        match open(args, &token, domain) {
            Ok(pair) => opened.0.push(pair),
            Err(err) => return err,
        }
    }

    let wait = Duration::from_millis(args.wait_ms);
    for (_, replica) in &opened.0 {
        settle(replica.as_ref(), wait);
    }

    let mut flush_errors: Vec<String> = Vec::new();
    for (jobs, _) in &opened.0 {
        if let Err(err) = jobs.flush(now_ms()) {
            flush_errors.push(format!("{}: {err}", jobs.domain()));
        }
    }

    let mut answer = match &args.command {
        Command::Ls { .. } => {
            let now = now_ms();
            let mut views = Vec::with_capacity(opened.0.len());
            for (jobs, _) in &opened.0 {
                match jobs.view(now) {
                    Ok(vm) => match serde_json::to_value(vm) {
                        Ok(v) => views.push(v),
                        Err(err) => views.push(failure("client.error", &err.to_string())),
                    },
                    Err(err) => views.push(jobs_failure(&err)),
                }
            }
            json!({"ok": true, "domains": views})
        }
        Command::Show { job_id, .. } => {
            let mut result = None;
            for (jobs, _) in &opened.0 {
                match jobs.show(job_id) {
                    Ok(detail) => {
                        result = Some(match serde_json::to_value(detail) {
                            Ok(v) => json!({"ok": true, "domain": jobs.domain(), "job": v}),
                            Err(err) => failure("client.error", &err.to_string()),
                        });
                        break;
                    }
                    Err(JobsError::UnknownJob) => {}
                    Err(err) => {
                        result = Some(jobs_failure(&err));
                        break;
                    }
                }
            }
            result.unwrap_or_else(|| failure("unknown_job", "No such job in your domains."))
        }
        Command::Submit {
            kind,
            input,
            runs_on,
            max_attempts,
            ..
        } => {
            let parsed_input = match input {
                None => None,
                Some(raw) => match serde_json::from_str::<JobInput>(raw) {
                    Ok(parsed) => Some(parsed),
                    Err(_) => {
                        return failure(
                            "usage",
                            "--input is not {\"refs\": [...], \"params\": {...}}",
                        );
                    }
                },
            };
            let Some(parsed_runs_on) = RunsOn::parse(runs_on) else {
                return failure("usage", "--runs-on is server, any or node:<capability>");
            };
            let Some((jobs, _)) = opened.0.first() else {
                return failure("not_held", "This device holds no such domain.");
            };
            let req = SubmitRequest {
                kind: kind.clone(),
                input: parsed_input,
                runs_on: parsed_runs_on,
                max_attempts: *max_attempts,
            };
            match jobs.submit(req, now_ms()) {
                Ok(sent) => sent_answer(jobs.domain(), &sent),
                Err(err) => jobs_failure(&err),
            }
        }
        Command::Cancel { job_id, .. } => {
            let mut result = None;
            for (jobs, _) in &opened.0 {
                match jobs.show(job_id) {
                    Ok(_) => {
                        result = Some(match jobs.cancel(job_id, now_ms()) {
                            Ok(sent) => sent_answer(jobs.domain(), &sent),
                            Err(err) => jobs_failure(&err),
                        });
                        break;
                    }
                    Err(JobsError::UnknownJob) => {}
                    Err(err) => {
                        result = Some(jobs_failure(&err));
                        break;
                    }
                }
            }
            result.unwrap_or_else(|| failure("unknown_job", "No such job in your domains."))
        }
    };

    if let Value::Object(map) = &mut answer {
        if !flush_errors.is_empty() && map.get("ok").and_then(Value::as_bool) == Some(true) {
            map.insert("flush_error".to_owned(), json!(flush_errors));
        }
    }

    drop(opened);
    answer
}

pub(crate) fn exit_code(answer: &Value) -> u8 {
    if answer.get("ok").and_then(Value::as_bool) == Some(true) {
        if answer.get("outcome").and_then(Value::as_str) == Some("pending") {
            EXIT_DEFERRED
        } else {
            EXIT_OK
        }
    } else {
        match answer.get("code").and_then(Value::as_str) {
            Some("offline" | "storage" | "replica" | "client.error" | "unreadable") => EXIT_FAILURE,
            _ => EXIT_CONFIG,
        }
    }
}

pub(crate) fn sentence(answer: &Value) -> String {
    if answer.get("ok").and_then(Value::as_bool) != Some(true) {
        let code = answer
            .get("code")
            .and_then(Value::as_str)
            .unwrap_or("error");
        let error = answer.get("error").and_then(Value::as_str).unwrap_or("");
        return format!("{code}: {error}");
    }

    if let Some(domains) = answer.get("domains").and_then(Value::as_array) {
        let mut lines = Vec::new();
        for entry in domains {
            if entry.get("ok").and_then(Value::as_bool) == Some(false) {
                let code = entry.get("code").and_then(Value::as_str).unwrap_or("error");
                let error = entry.get("error").and_then(Value::as_str).unwrap_or("");
                lines.push(format!("{code}: {error}"));
                continue;
            }
            let domain = entry.get("domain").and_then(Value::as_str).unwrap_or("-");
            let freshness = entry
                .get("freshness")
                .and_then(Value::as_str)
                .unwrap_or("unknown");
            let as_of = entry
                .get("asOfMs")
                .and_then(Value::as_u64)
                .map(|ms| format!(", as of {ms} ms"))
                .unwrap_or_default();
            let jobs = entry
                .get("jobs")
                .and_then(Value::as_array)
                .map_or(&[][..], Vec::as_slice);
            lines.push(format!(
                "{domain} ({freshness}{as_of}): {} job(s)",
                jobs.len()
            ));
            for job in jobs {
                let id = job.get("id").and_then(Value::as_str).unwrap_or("-");
                let kind = job.get("kind").and_then(Value::as_str).unwrap_or("-");
                let state = job.get("state").and_then(Value::as_str).unwrap_or("-");
                let attempts = job.get("attempts").and_then(Value::as_u64).unwrap_or(0);
                let max_attempts = job.get("maxAttempts").and_then(Value::as_u64).unwrap_or(0);
                let runs_on = job.get("runsOn").and_then(Value::as_str).unwrap_or("-");
                let ran_on = job
                    .get("ranOn")
                    .and_then(|r| {
                        r.get("name")
                            .and_then(Value::as_str)
                            .filter(|s| !s.is_empty())
                            .or_else(|| {
                                r.get("clientId")
                                    .and_then(Value::as_str)
                                    .filter(|s| !s.is_empty())
                            })
                    })
                    .unwrap_or("-");
                let waiting = job
                    .get("waiting")
                    .and_then(Value::as_str)
                    .map(|w| format!("\t{w}"))
                    .unwrap_or_default();
                lines.push(format!(
                    "  {id}\t{kind}\t{state}\t{attempts}/{max_attempts}\t{runs_on}\t{ran_on}{waiting}"
                ));
            }
            let pending = entry
                .get("pending")
                .and_then(Value::as_array)
                .map_or(&[][..], Vec::as_slice);
            for item in pending {
                let state = item
                    .get("state")
                    .and_then(Value::as_str)
                    .unwrap_or("pending");
                let descriptor = item.get("descriptor").and_then(Value::as_str).unwrap_or("");
                let job_id = item
                    .get("jobId")
                    .or_else(|| item.get("job_id"))
                    .and_then(Value::as_str)
                    .unwrap_or("-");
                let msg = item.get("sentence").and_then(Value::as_str).unwrap_or("");
                lines.push(format!("  {state} {descriptor} {job_id}: {msg}"));
            }
        }
        return lines.join("\n");
    }

    if let Some(detail) = answer.get("job") {
        let job = detail.get("job").unwrap_or(detail);
        let id = job.get("id").and_then(Value::as_str).unwrap_or("-");
        let kind = job.get("kind").and_then(Value::as_str).unwrap_or("-");
        let state = job.get("state").and_then(Value::as_str).unwrap_or("-");
        return format!("{id}\t{kind}\t{state}");
    }

    if let Some(outcome) = answer.get("outcome").and_then(Value::as_str) {
        let job_id = answer
            .get("job_id")
            .or_else(|| answer.get("jobId"))
            .and_then(Value::as_str)
            .unwrap_or("-");
        let msg = answer.get("sentence").and_then(Value::as_str).unwrap_or("");
        return format!("{outcome} {job_id}: {msg}");
    }

    answer.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chosen_refuses_unheld_without_naming_it() {
        let held_domains = vec!["neuradrive".to_owned()];
        let result = chosen(&held_domains, Some("tgdrive"));
        assert!(result.is_err());
        if let Err(err) = result {
            assert_eq!(err.get("ok").and_then(Value::as_bool), Some(false));
            assert_eq!(err.get("code").and_then(Value::as_str), Some("not_held"));
            let rendered = err.to_string();
            assert!(!rendered.contains("tgdrive"));
        }
    }

    #[test]
    fn chosen_none_returns_all_held() {
        let held_domains = vec!["neuradrive".to_owned(), "personal".to_owned()];
        assert_eq!(chosen(&held_domains, None), Ok(held_domains.clone()));
        assert_eq!(
            chosen(&held_domains, Some("neuradrive")),
            Ok(vec!["neuradrive".to_owned()])
        );
    }

    #[test]
    fn exit_code_maps_outcomes_and_errors() {
        assert_eq!(
            exit_code(&json!({
                "ok": true,
                "outcome": "pending",
                "job_id": "job-1",
                "sentence": "queued"
            })),
            EXIT_DEFERRED
        );
        assert_eq!(
            exit_code(&json!({
                "ok": true,
                "outcome": "accepted",
                "job_id": "job-1",
                "sentence": "accepted"
            })),
            EXIT_OK
        );
        assert_eq!(
            exit_code(&failure("not_held", "This device holds no such domain.")),
            EXIT_CONFIG
        );
        assert_eq!(
            exit_code(&failure("offline", "The server is not reached.")),
            EXIT_FAILURE
        );
        assert_eq!(
            exit_code(&failure("hq.job.forbidden", "forbidden")),
            EXIT_CONFIG
        );
        assert_eq!(exit_code(&failure("forbidden", "forbidden")), EXIT_CONFIG);
    }
}
