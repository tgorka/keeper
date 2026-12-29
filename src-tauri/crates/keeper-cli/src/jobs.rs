//! `keeper-cli jobs`: the jobs of the domains a person holds, from a shell (story 122.4).
//!
//! Since story 123.7 the verbs are generated from the jobs module's catalogue
//! (`jobs.ls`, `jobs.show`, `jobs.submit`, `jobs.cancel`; [`crate::grammar`]),
//! with 122.4's names and arguments: `--state --url --actor --client
//! [--token-env] [--wait-ms]` before or after the verb, `--domain` for the
//! domain. This file is the composition root's part in-process (SR-5): it
//! reads discovery, opens each asked domain the credential holds, hands them
//! to the module and prints its answer as 122.4's verbs did.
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
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use clap::ArgMatches;
use keeper_accounts_api::discovery::Discovery;
use keeper_jobs::module::JobsBinding;
use keeper_jobs::{held, Jobs};
use keeper_ports::{Link, Replica, ReplicaError, ReplicaSpec, Source, StoreSlot};
use keeper_replica::transfer::discovery_body;
use keeper_replica::SyncularReplica;
use keeper_runtime_api::{ErrorCode, OpError};
use serde_json::{json, Map, Value};

use crate::grammar::{Parsed, Verb, TOKEN_ENV, WAIT_MS};
use crate::graph::Local;
use crate::output::Printer;
use crate::shut::Shut;
use crate::{EXIT_CONFIG, EXIT_DEFERRED, EXIT_FAILURE, EXIT_OK};

const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);
const DOMAINS_FILE: &str = "jobs-domains.json";
/// `--token-env`'s default.
const TOKEN_ENV_DEFAULT: &str = "KEEPER_JOBS_TOKEN";
/// `--wait-ms`' default.
const WAIT_MS_DEFAULT: u64 = 5000;

/// How the domains are opened in-process: 122.4's `--token-env` and `--wait-ms`.
pub(crate) struct Opening {
    token_env: String,
    wait: Duration,
}

impl Opening {
    /// Read from the module's arguments; the error is a usage error's sentence.
    pub(crate) fn of(matches: &ArgMatches) -> Result<Self, String> {
        let token_env = matches
            .get_one::<String>(TOKEN_ENV)
            .cloned()
            .unwrap_or_else(|| TOKEN_ENV_DEFAULT.to_owned());
        let wait_ms = match matches.get_one::<String>(WAIT_MS) {
            None => WAIT_MS_DEFAULT,
            Some(text) => text
                .parse::<u64>()
                .map_err(|_| format!("--{WAIT_MS}: `{text}` is not a whole number"))?,
        };
        Ok(Self {
            token_env,
            wait: Duration::from_millis(wait_ms),
        })
    }
}

/// The replicas this run opened, closed when it ends.
struct Opened(Vec<Arc<dyn Replica>>);

impl Drop for Opened {
    fn drop(&mut self) {
        for replica in self.0.drain(..) {
            replica.close();
            let _ = replica.join();
        }
    }
}

/// Run one generated `jobs` verb in-process on `local`'s state (claimed and
/// locked by the caller), print its answer and return its exit code.
pub(crate) async fn run_verb(
    local: &Local,
    opening: &Opening,
    verb: &Verb,
    parsed: Parsed,
    deadline_ms: Option<u64>,
    printer: &Printer,
) -> u8 {
    let answer = run(local, opening, verb, parsed, deadline_ms).await;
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

/// The domains discovery says the credential opens; offline, the last list held.
fn domains(state: &Path, url: &str, token: &str) -> Result<Vec<String>, Value> {
    let base = url.trim_end_matches('/');
    match discovery_body(base, token, REQUEST_TIMEOUT) {
        Ok(body) => {
            let discovery: Discovery =
                serde_json::from_value(body).map_err(|e| failure("unreadable", &e.to_string()))?;
            let names = held(&discovery);
            write_domains(state, &names)?;
            Ok(names)
        }
        Err(ReplicaError::Unheard { .. } | ReplicaError::NotSyncing) => {
            match read_domains(state)? {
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

/// The person and device a run acts as, and where.
struct Device<'a> {
    state: &'a Path,
    url: &'a str,
    actor: &'a str,
    client: &'a str,
    token: &'a str,
}

/// Open `domain`'s replica beside the state with the jobs' units, and its jobs.
fn open(device: &Device<'_>, domain: &str) -> Result<(Jobs, Source), Value> {
    std::fs::create_dir_all(device.state).map_err(|e| failure("storage", &e.to_string()))?;
    let base = device.url.trim_end_matches('/');
    let replica = SyncularReplica::open(ReplicaSpec {
        database: domain.to_owned(),
        path: device.state.join(format!("{domain}.sqlite")),
        client_id: Some(device.client.to_owned()),
        link: Some(Link {
            base_url: format!("{base}/{domain}"),
            token: device.token.to_owned(),
            store: StoreSlot::default(),
        }),
        units: crate::shut::units_for_door(
            Jobs::units(domain, now_ms()),
            domain,
            device.actor,
            device.client,
        ),
        watch_presence: None,
    })
    .map_err(|e| failure("replica", &e.to_string()))?;
    let replica: Arc<dyn Replica> = Arc::new(replica);
    let source = Source {
        database: domain.to_owned(),
        replica,
        actor: device.actor.to_owned(),
        client: device.client.to_owned(),
    };
    let state = device.state.join(format!("{domain}.jobs"));
    Ok((Jobs::new(source.clone(), &state), source))
}

/// The jobs module of every domain the person serves over `sources` (the
/// replicas `serve` keeps linked): each opened for its jobs beside the
/// state, as the in-process verbs open it, and subscribed to the jobs' units.
pub(crate) fn bindings_over(state: &Path, server: &str, sources: &[Source]) -> Vec<JobsBinding> {
    let now = now_ms();
    sources
        .iter()
        .map(|source| {
            let jobs = Jobs::new(
                source.clone(),
                &state.join(format!("{}.jobs", source.database)),
            );
            if let Err(error) = jobs.subscribe(now) {
                tracing::info!(domain = %source.database, %error, "jobs: a domain's jobs are not subscribed");
            }
            JobsBinding {
                server: server.to_owned(),
                jobs,
            }
        })
        .collect()
}

/// The answer as 122.4's verbs printed it: `ok`, and a refused command's
/// `code` and `error` (the server's sentence); an error as `code` and `error`.
pub(crate) fn shaped(reply: Result<Value, OpError>) -> Value {
    match reply {
        Ok(Value::Object(mut map)) => {
            let refused = map.get("outcome").and_then(Value::as_str) == Some("refused");
            if refused {
                map.remove("flush_error");
                let code = map
                    .get("code")
                    .and_then(Value::as_str)
                    .unwrap_or("refused")
                    .to_owned();
                let error = map.get("sentence").cloned().unwrap_or_default();
                map.insert("code".to_owned(), Value::String(code));
                map.insert("error".to_owned(), error);
            }
            map.insert("ok".to_owned(), Value::Bool(!refused));
            Value::Object(map)
        }
        Ok(other) => json!({"ok": true, "answer": other}),
        Err(error) => failure(&error.reason, &error.detail),
    }
}

async fn run(
    local: &Local,
    opening: &Opening,
    verb: &Verb,
    parsed: Parsed,
    deadline_ms: Option<u64>,
) -> Value {
    let (Some(url), Some(actor), Some(client)) = (
        local.url.as_deref(),
        local.actor.first(),
        local.client.first(),
    ) else {
        return failure(
            "usage",
            &format!(
                "jobs {} runs in-process with --url, --actor and --client",
                verb.word
            ),
        );
    };
    let token = match std::env::var(&opening.token_env) {
        Ok(val) if !val.trim().is_empty() => val,
        _ => {
            return failure(
                "config",
                &format!(
                    "environment variable {} is not set or empty",
                    opening.token_env
                ),
            );
        }
    };
    let device = Device {
        state: &local.state,
        url,
        actor,
        client,
        token: &token,
    };
    let held_domains = match domains(device.state, url, &token) {
        Ok(list) => list,
        Err(err) => return err,
    };
    // The asked domain, when the credential holds it; every one when none
    // is asked. One it does not hold is opened nowhere: the module answers
    // `not_held` without naming it.
    let asked = local.database.first();
    let selected: Vec<&String> = held_domains
        .iter()
        .filter(|d| asked.is_none_or(|a| a == *d))
        .collect();
    let mut opened = Opened(Vec::with_capacity(selected.len()));
    let mut bindings = Vec::with_capacity(selected.len());
    let mut sources = Vec::with_capacity(selected.len());
    for domain in selected {
        match open(&device, domain) {
            Ok((jobs, source)) => {
                opened.0.push(Arc::clone(&source.replica));
                sources.push(source);
                bindings.push(JobsBinding {
                    server: url.to_owned(),
                    jobs,
                });
            }
            Err(err) => return err,
        }
    }
    let began = std::time::Instant::now();
    let deadline = deadline_ms.map(Duration::from_millis);
    let settle_budget = crate::shut::prep_budget(deadline, began.elapsed(), opening.wait);
    crate::shut::settle_for_door(&local.state, url, &sources, settle_budget).await;

    let mut input: Map<String, Value> = parsed.input;
    if let (Some(pointer), Some(domain)) = (&verb.domain, asked) {
        input.insert(
            pointer.trim_start_matches('/').to_owned(),
            json!({"server": url, "domain": domain}),
        );
    }
    let config = crate::graph::serve_config(&local.state);
    let door = crate::shut::door_over(&local.state, url, &sources, Some(&token));
    let warm_budget = crate::shut::prep_budget(
        deadline,
        began.elapsed(),
        opening
            .wait
            .saturating_sub(began.elapsed())
            .min(Duration::from_secs(2)),
    );
    crate::shut::warm_for_door(&door, url, &sources, warm_budget).await;
    let built = crate::compose::build_searching(
        config,
        Some(url),
        Vec::new(),
        bindings,
        Vec::new(),
        None,
        Some(&door),
    );
    let dispatcher = match built {
        Ok((_, dispatcher)) => dispatcher,
        Err(error) => return failure("start_refused", &error.to_string()),
    };
    if let Some(deadline) = deadline {
        door.ends_at(began + deadline);
    }
    let shut = Arc::new(Shut {
        door,
        server: url.to_owned(),
        sources,
    });
    let call = shut.call(&dispatcher, &verb.id, Value::Object(input));
    let left = deadline.map(|d| d.saturating_sub(began.elapsed()));
    let reply = match left {
        Some(left) => tokio::time::timeout(left, call).await.unwrap_or_else(|_| {
            Err(OpError::new(
                ErrorCode::DeadlineExceeded,
                "deadline_exceeded",
                "the deadline passed",
            ))
        }),
        None => call.await,
    };
    drop(dispatcher);
    drop(opened);
    shaped(reply)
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
            Some(
                "offline"
                | "storage"
                | "replica"
                | "client.error"
                | "unreadable"
                | keeper_private::BEHIND
                | "marks_moved",
            ) => EXIT_FAILURE,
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

    /// The module's answers print as 122.4's verbs printed them: `ok`; a
    /// refused command `ok: false` with the server's code and sentence and
    /// no flush error; an error as `code` and `error`.
    #[test]
    fn answers_keep_122_4_s_shapes() {
        let listed = shaped(Ok(json!({"domains": [], "flush_error": ["t: x"]})));
        assert_eq!(
            listed,
            json!({"ok": true, "domains": [], "flush_error": ["t: x"]})
        );
        let refused = shaped(Ok(json!({
            "domain": "t", "descriptor": "jobs.submit", "request_id": "r", "job_id": "j",
            "outcome": "refused", "code": "forbidden", "sentence": "not yours",
            "flush_error": ["t: x"],
        })));
        assert_eq!(
            refused,
            json!({
                "ok": false, "domain": "t", "descriptor": "jobs.submit", "request_id": "r",
                "job_id": "j", "outcome": "refused", "code": "forbidden", "sentence": "not yours",
                "error": "not yours",
            })
        );
        assert_eq!(exit_code(&refused), EXIT_CONFIG);
        let not_held = shaped(Err(OpError::new(
            ErrorCode::NotFound,
            "not_held",
            keeper_jobs::module::NOT_HELD,
        )));
        assert_eq!(
            not_held,
            failure("not_held", "This device holds no such domain.")
        );
    }
}
