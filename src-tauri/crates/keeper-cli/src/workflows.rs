//! `keeper-cli workflows` (epic-workflows 5.3, CV/AD-1, C5-REQ-07/08/09):
//! claims `workflow.run` jobs on `node:workflow` for configured domains, starts
//! each allowlisted workflow with `t3 workflow start --key <job_id>`, renews
//! the lease, copies current step and pending human questions into `jobs.note`
//! in the JSON shape `keeper-hq/docs/jobs.md` fixes, forwards cancellations,
//! and completes or fails each job.
//!
//! Security boundary (INV-4):
//! - Any editor of a domain may submit `workflow.run` with arbitrary input.
//! - Each configured domain holds an explicit allowlist of `(workflow, version)`
//!   pairs from the runner's own config file, **empty by default**. Anything
//!   outside the allowlist is refused `workflow.run.unknown_workflow` before
//!   `t3` is ever invoked.
//! - T3 v0.1.17's `t3 workflow` CLI and `t3_workflow` tool neither accept a
//!   version on `start` nor expose registered workflow versions before `start`
//!   (T3 always runs the newest registered definition). The runner therefore
//!   reads `run.version` and `run.workflow` wherever a run is taken up (after
//!   `start`, after re-attach by key, and when resuming from the active store
//!   or `jobs.note`): a version mismatch cancels that run at once and fails
//!   the job finally with `workflow.run.unknown_workflow` naming the running
//!   version; a `run_id` belonging to another workflow is neither taken up nor
//!   cancelled. Note that a workflow's first step can race this post-start
//!   check until T3 exposes pre-start version lookup or pinning.
//! - No job may name a file, command, model, tool or permission: `refs` must be
//!   empty, `input_blob` absent, `params` restricted to `{workflow, version,
//!   input}`, and inline input bounded at 16 KiB.
//! - Before `t3 workflow start` (and on any re-attach by key), the runner
//!   stamps `"keeper": {"domain": "<claimed domain>", "job_id": "<job id>"}`
//!   into the input so a workflow knows for sure which domain its job came
//!   from. Any job whose `params.input` already contains a `"keeper"` key is
//!   refused `workflow.run.invalid_input` before anything starts; the 16 KiB
//!   bound applies to the person's part and the stamp comes on top.
//! - `t3` is always spawned directly with an argument vector (never a shell).
//! - Credentials are read only from a `0600` file or an environment variable,
//!   never an argv flag, never logged, and stripped (along with
//!   `OP_SERVICE_ACCOUNT_TOKEN`) from `t3`'s environment.
//! - Optional proposer credential (epic-workflows 5.5b, variant B): a domain
//!   may configure `[domain.proposer]` (`actor`, `client`, `token_file` or
//!   `token_env`, `reviewers`) and opt individual `[[domain.allow]]` rules in
//!   with `may_suggest = true` (off by default). The proposer token is held by
//!   the runner alone, stripped from `t3`'s environment, and never logged or
//!   placed in notes/health files. A finished run's `result.suggestions` array
//!   (`{domain, drive, entry_id, revision, folder?, tags?, reason}` — see
//!   [`crate::workflows_proposer`] for the full shape and bounds) is validated
//!   against the proposer's synced replica before submitting same-drive
//!   `files.propose` moves and drive-topic `graph.propose` tags under
//!   deterministic ULIDs derived from `(domain, job_id, entry_id, kind)`.
//! - Job inputs are never logged.

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use clap::Subcommand;
use keeper_jobs::queue::EntryState;
use keeper_jobs::worker::{plain_code, Taken};
use keeper_jobs::{Jobs, JobsError, Outcome, NODES_VARIABLE, PAGE_VARIABLE};
use keeper_jobs_api::command::Descriptor;
use keeper_jobs_api::model::{AttemptId, Job, JobState, RunsOn};
use keeper_jobs_api::{canonical, LIMITS};
use keeper_ports::{Link, LinkState, Replica, ReplicaSpec, Source, StoreSlot, WindowBase};
use keeper_replica::SyncularReplica;
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use tokio::io::AsyncReadExt as _;
use tokio::process::Command as TokioCommand;
use tokio::sync::{watch, OwnedSemaphorePermit, Semaphore};
use tokio::task::JoinSet;

use crate::files;
use crate::output::Printer;
use crate::runner_common::{
    check_health_file, err_config, err_failure, has_control_char, load_token, now_ms,
    read_config_text, sanitize_single_line, sentence, sleep_or_shutdown, truncate_utf8,
    verify_domain_admitted, wait_for_shutdown_signal, write_json_atomic, BackoffState,
    ALWAYS_STRIPPED_ENV_VARS,
};
use crate::workflows_proposer::{
    format_outcome_note, ProposalBatchOutcome, ProposerConfig, ProposerHandle, StopReason,
    MAX_REVIEWERS,
};
use crate::{EXIT_FAILURE, EXIT_OK};

const WORKFLOW_KIND: &str = "workflow.run";
const WORKFLOW_CAPABILITY: &str = "workflow";
const CONFIG_VERSION: u32 = 1;
const MAX_CONCURRENT_LIMIT: usize = 32;
const MAX_CHILD_OUTPUT_BYTES: u64 = 1024 * 1024;
const CLAIM_WAIT: Duration = Duration::from_secs(15);
const HEALTH_FILENAME: &str = "workflows-health.json";
const ACTIVE_FILENAME: &str = "workflows-active.json";

const ERR_INVALID_INPUT: &str = "workflow.run.invalid_input";
const ERR_UNKNOWN_WORKFLOW: &str = "workflow.run.unknown_workflow";
const ERR_FAILED: &str = "workflow.run.failed";
const ERR_RUNNER_UNAVAILABLE: &str = "workflow.run.runner_unavailable";

const NOTE_MAX_BYTES: usize = LIMITS.note_max_bytes as usize;
const INLINE_MAX_BYTES: usize = LIMITS.inline_max_bytes as usize;

fn default_max_concurrent() -> usize {
    4
}
fn default_lease_ms() -> u64 {
    360_000
}
fn default_renew_interval_ms() -> u64 {
    60_000
}
fn default_poll_interval_ms() -> u64 {
    2_000
}
fn default_backoff_max_ms() -> u64 {
    30_000
}
fn default_t3_timeout_ms() -> u64 {
    30_000
}
fn default_t3_unavailable_grace_ms() -> u64 {
    300_000
}

#[derive(clap::Args)]
pub(crate) struct Args {
    #[command(subcommand)]
    verb: Verb,
}

#[derive(Subcommand)]
enum Verb {
    /// Run the workflow runner until SIGTERM/SIGINT (or one idle pass with --once).
    Run {
        /// Runner configuration TOML file (domains, allowlists, t3 executable).
        #[arg(long)]
        config: PathBuf,
        /// State directory for replicas, job queues, active runs and health file.
        #[arg(long)]
        state: PathBuf,
        /// Health status JSON path (defaults to <state>/workflows-health.json).
        #[arg(long)]
        health_file: Option<PathBuf>,
        /// Process currently available work and exit once idle.
        #[arg(long, default_value_t = false)]
        once: bool,
    },
    /// Check the runner's health file: exit 0 when healthy and fresh, 1 otherwise.
    Health {
        /// State directory (reads <state>/workflows-health.json unless --health-file is set).
        #[arg(long, required_unless_present = "health_file")]
        state: Option<PathBuf>,
        /// Explicit health status JSON path.
        #[arg(long)]
        health_file: Option<PathBuf>,
        /// Maximum age in milliseconds before the health file is considered stale.
        #[arg(long, default_value_t = 90_000)]
        max_age_ms: u64,
    },
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ConfigFile {
    version: u32,
    #[serde(default)]
    url: Option<String>,
    t3: PathBuf,
    #[serde(default)]
    t3_base_dir: Option<PathBuf>,
    #[serde(default)]
    run_url_prefix: Option<String>,
    #[serde(default = "default_max_concurrent")]
    max_concurrent: usize,
    #[serde(default = "default_lease_ms")]
    lease_ms: u64,
    #[serde(default = "default_renew_interval_ms")]
    renew_interval_ms: u64,
    #[serde(default = "default_poll_interval_ms")]
    poll_interval_ms: u64,
    #[serde(default = "default_backoff_max_ms")]
    backoff_max_ms: u64,
    #[serde(default = "default_t3_timeout_ms")]
    t3_timeout_ms: u64,
    #[serde(default = "default_t3_unavailable_grace_ms")]
    t3_unavailable_grace_ms: u64,
    #[serde(default, rename = "domain")]
    domains: Vec<DomainConfigFile>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct DomainConfigFile {
    name: String,
    #[serde(default)]
    url: Option<String>,
    actor: String,
    client: String,
    #[serde(default)]
    token_file: Option<PathBuf>,
    #[serde(default)]
    token_env: Option<String>,
    #[serde(default)]
    allow: Vec<AllowedWorkflowFile>,
    #[serde(default)]
    proposer: Option<ProposerConfigFile>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ProposerConfigFile {
    actor: String,
    client: String,
    #[serde(default)]
    token_file: Option<PathBuf>,
    #[serde(default)]
    token_env: Option<String>,
    reviewers: Vec<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct AllowedWorkflowFile {
    workflow: String,
    versions: Vec<String>,
    #[serde(default)]
    may_suggest: bool,
}

/// Validated, immutable runner configuration loaded once at startup.
#[derive(Clone)]
struct RunnerConfig {
    t3: PathBuf,
    t3_base_dir: Option<PathBuf>,
    run_url_prefix: Option<String>,
    max_concurrent: usize,
    lease_ms: u64,
    renew_interval: Duration,
    poll_interval: Duration,
    backoff_max: Duration,
    t3_timeout: Duration,
    t3_unavailable_grace: Duration,
    domains: Vec<DomainConfig>,
    /// All token environment variable names read by any domain: stripped from
    /// every `t3` child process environment.
    secret_env_vars: Vec<String>,
}

#[derive(Clone)]
struct DomainConfig {
    name: String,
    url: String,
    actor: String,
    client: String,
    token: String,
    allowlist: BTreeMap<String, BTreeSet<String>>,
    suggest_allowlist: BTreeMap<String, BTreeSet<String>>,
    proposer: Option<ProposerConfig>,
}

impl DomainConfig {
    fn is_allowed(&self, workflow: &str, version: &str) -> bool {
        self.allowlist
            .get(workflow)
            .is_some_and(|versions| versions.contains(version))
    }

    fn may_suggest(&self, workflow: &str, version: &str) -> bool {
        self.proposer.is_some()
            && self
                .suggest_allowlist
                .get(workflow)
                .is_some_and(|versions| versions.contains(version))
    }
}

/// Health snapshot written atomically to disk on every healthy runner pass.
#[derive(Debug, Serialize, Deserialize)]
struct HealthSnapshot {
    ok: bool,
    pid: u32,
    updated_at_ms: u64,
    domains: Vec<String>,
    active: usize,
}

/// Persisted mapping `(domain, job_id) -> ActiveRecord` so a restart after
/// `t3 workflow start` (even before `jobs.progress` reached the server, or
/// while a start was in flight before `run_id` was returned) still knows to
/// monitor, attach by key, or cancel.
#[derive(Debug, Clone, Serialize, Deserialize)]
struct ActiveRecord {
    attempt_id: String,
    #[serde(default)]
    run_id: Option<String>,
    workflow: String,
    version: String,
}

#[derive(Default)]
struct ActiveStore {
    path: PathBuf,
    records: Mutex<BTreeMap<String, ActiveRecord>>,
}

impl ActiveStore {
    fn key(domain: &str, job_id: &str) -> String {
        format!("{domain}:{job_id}")
    }

    fn load(path: PathBuf) -> Self {
        let records = match std::fs::read(&path) {
            Ok(bytes) => {
                serde_json::from_slice::<BTreeMap<String, ActiveRecord>>(&bytes).unwrap_or_default()
            }
            Err(_) => BTreeMap::new(),
        };
        Self {
            path,
            records: Mutex::new(records),
        }
    }

    fn get(&self, domain: &str, job_id: &str) -> Option<ActiveRecord> {
        let guard = self.records.lock().ok()?;
        guard.get(&Self::key(domain, job_id)).cloned()
    }

    fn set(&self, domain: &str, job_id: &str, record: ActiveRecord) {
        let snapshot = {
            let Ok(mut guard) = self.records.lock() else {
                return;
            };
            guard.insert(Self::key(domain, job_id), record);
            guard.clone()
        };
        let _ = write_json_atomic(&self.path, &snapshot, 0o600);
    }

    fn remove(&self, domain: &str, job_id: &str) {
        let snapshot = {
            let Ok(mut guard) = self.records.lock() else {
                return;
            };
            if guard.remove(&Self::key(domain, job_id)).is_none() {
                return;
            }
            guard.clone()
        };
        let _ = write_json_atomic(&self.path, &snapshot, 0o600);
    }
}

pub(crate) fn main(args: Args, printer: &Printer) -> u8 {
    let answer = match args.verb {
        Verb::Health {
            state,
            health_file,
            max_age_ms,
        } => {
            let path = health_file.unwrap_or_else(|| {
                state.as_deref().map_or_else(
                    || PathBuf::from(HEALTH_FILENAME),
                    |s| s.join(HEALTH_FILENAME),
                )
            });
            check_health(&path, max_age_ms)
        }
        Verb::Run {
            config,
            state,
            health_file,
            once,
        } => run_command(&config, &state, health_file.as_deref(), once),
    };
    let (code, body) = match answer {
        Ok(body) => (EXIT_OK, body),
        Err((code, body)) => (code, body),
    };
    printer.answer(&body, sentence);
    code
}

fn check_health(path: &Path, max_age_ms: u64) -> Result<Value, (u8, Value)> {
    check_health_file(path, max_age_ms, "workflow runner")
}

fn run_command(
    config_path: &Path,
    state: &Path,
    health_file: Option<&Path>,
    once: bool,
) -> Result<Value, (u8, Value)> {
    // B3 / I1: check protection before reading config or creating `state`.
    if let Some(refusal) = crate::modes::Refusal::protection(crate::state::closed(state)) {
        return Err((refusal.exit, refusal.document()));
    }
    let config = load_config(config_path)?;
    let holder = format!("keeper-cli workflows, pid {}", std::process::id());
    let _lock = crate::modes::hold(state, &holder).map_err(|refusal| {
        if refusal.is_protection() {
            (refusal.exit, refusal.document())
        } else {
            (EXIT_FAILURE, files::busy(&refusal))
        }
    })?;

    let health_path = health_file
        .map(Path::to_path_buf)
        .unwrap_or_else(|| state.join(HEALTH_FILENAME));

    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|e| err_failure("runtime", &format!("failed to start runtime: {e}")))?;

    rt.block_on(run_loop(
        Arc::new(config),
        state.to_path_buf(),
        health_path,
        once,
    ))
}

fn load_config(path: &Path) -> Result<RunnerConfig, (u8, Value)> {
    let text = read_config_text(path)?;
    let parsed: ConfigFile = toml::from_str(&text)
        .map_err(|e| err_config("config", &format!("invalid config TOML: {e}")))?;

    if parsed.version != CONFIG_VERSION {
        return Err(err_config(
            "config",
            &format!(
                "unsupported config version {} (expected {CONFIG_VERSION})",
                parsed.version
            ),
        ));
    }
    if parsed.t3.as_os_str().is_empty() {
        return Err(err_config(
            "config",
            "`t3` executable path must not be empty",
        ));
    }
    if let Some(prefix) = &parsed.run_url_prefix {
        if !is_safe_link(prefix) {
            return Err(err_config(
                "config",
                "`run_url_prefix` must start with /, https://, http:// or keeper:// without control chars",
            ));
        }
    }
    if parsed.max_concurrent == 0 || parsed.max_concurrent > MAX_CONCURRENT_LIMIT {
        return Err(err_config(
            "config",
            &format!("`max_concurrent` must be between 1 and {MAX_CONCURRENT_LIMIT}"),
        ));
    }
    if !(LIMITS.lease_min_ms..=LIMITS.lease_max_ms).contains(&parsed.lease_ms) {
        return Err(err_config(
            "config",
            &format!(
                "`lease_ms` must be between {} and {}",
                LIMITS.lease_min_ms, LIMITS.lease_max_ms
            ),
        ));
    }
    if parsed.renew_interval_ms < 50 || parsed.renew_interval_ms >= parsed.lease_ms / 2 {
        return Err(err_config(
            "config",
            "`renew_interval_ms` must be at least 50 and less than half of `lease_ms`",
        ));
    }
    if parsed.poll_interval_ms < 20 {
        return Err(err_config(
            "config",
            "`poll_interval_ms` must be at least 20",
        ));
    }
    if parsed.backoff_max_ms < parsed.poll_interval_ms {
        return Err(err_config(
            "config",
            "`backoff_max_ms` must be at least `poll_interval_ms`",
        ));
    }
    if parsed.t3_timeout_ms < 500 {
        return Err(err_config("config", "`t3_timeout_ms` must be at least 500"));
    }
    if parsed.domains.is_empty() {
        return Err(err_config(
            "config",
            "at least one [[domain]] must be configured",
        ));
    }

    let mut seen_domains = HashSet::new();
    let mut domains = Vec::with_capacity(parsed.domains.len());
    let mut secret_env_vars = Vec::new();
    for entry in parsed.domains {
        if entry.name.trim().is_empty()
            || entry.name != entry.name.trim()
            || has_control_char(&entry.name)
        {
            return Err(err_config(
                "config",
                "domain name must be a trimmed non-empty string",
            ));
        }
        if !seen_domains.insert(entry.name.clone()) {
            return Err(err_config(
                "config",
                &format!("duplicate domain `{}` in config", entry.name),
            ));
        }
        let url = entry
            .url
            .or_else(|| parsed.url.clone())
            .map(|u| u.trim_end_matches('/').to_owned())
            .filter(|u| !u.is_empty())
            .ok_or_else(|| err_config("config", &format!("domain `{}` needs `url`", entry.name)))?;
        if entry.actor.trim().is_empty() || entry.client.trim().is_empty() {
            return Err(err_config(
                "config",
                &format!("domain `{}` needs `actor` and `client`", entry.name),
            ));
        }
        let token = load_token(
            entry.token_file.as_ref(),
            entry.token_env.as_ref(),
            &format!("domain `{}`", entry.name),
            &mut secret_env_vars,
        )?;
        let proposer = if let Some(p) = entry.proposer {
            if p.actor.trim().is_empty()
                || p.actor != p.actor.trim()
                || has_control_char(&p.actor)
                || p.client.trim().is_empty()
                || p.client != p.client.trim()
                || has_control_char(&p.client)
            {
                return Err(err_config(
                    "config",
                    &format!(
                        "domain `{}` proposer needs trimmed `actor` and `client`",
                        entry.name
                    ),
                ));
            }
            if p.actor == entry.actor || p.client == entry.client {
                return Err(err_config(
                    "config",
                    &format!(
                        "domain `{}` proposer must use a distinct `actor` and `client` from the workflow credential",
                        entry.name
                    ),
                ));
            }
            if p.reviewers.is_empty() || p.reviewers.len() > MAX_REVIEWERS {
                return Err(err_config(
                    "config",
                    &format!(
                        "domain `{}` proposer `reviewers` must list between 1 and {MAX_REVIEWERS} actors",
                        entry.name
                    ),
                ));
            }
            let mut reviewers_set = BTreeSet::new();
            for reviewer in p.reviewers {
                if reviewer.trim().is_empty()
                    || reviewer != reviewer.trim()
                    || has_control_char(&reviewer)
                {
                    return Err(err_config(
                        "config",
                        &format!(
                            "domain `{}` proposer has an invalid reviewer actor id",
                            entry.name
                        ),
                    ));
                }
                if !reviewers_set.insert(reviewer) {
                    return Err(err_config(
                        "config",
                        &format!(
                            "domain `{}` proposer `reviewers` must not contain duplicates",
                            entry.name
                        ),
                    ));
                }
            }
            let p_token = load_token(
                p.token_file.as_ref(),
                p.token_env.as_ref(),
                &format!("domain `{}` proposer", entry.name),
                &mut secret_env_vars,
            )?;
            Some(ProposerConfig {
                actor: p.actor,
                client: p.client,
                token: p_token,
                reviewers: reviewers_set.into_iter().collect(),
            })
        } else {
            None
        };

        let mut allowlist: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        let mut suggest_allowlist: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
        for rule in entry.allow {
            if !is_safe_workflow_name(&rule.workflow) {
                return Err(err_config(
                    "config",
                    &format!(
                        "domain `{}` has invalid workflow name in allowlist",
                        entry.name
                    ),
                ));
            }
            if rule.versions.is_empty() {
                return Err(err_config(
                    "config",
                    &format!(
                        "domain `{}` allowlist entry `{}` must list at least one version",
                        entry.name, rule.workflow
                    ),
                ));
            }
            if rule.may_suggest && proposer.is_none() {
                return Err(err_config(
                    "config",
                    &format!(
                        "domain `{}` allows suggestions for `{}` without a `[domain.proposer]` credential",
                        entry.name, rule.workflow
                    ),
                ));
            }
            let set = allowlist.entry(rule.workflow.clone()).or_default();
            for ver in &rule.versions {
                if !is_safe_version(ver) {
                    return Err(err_config(
                        "config",
                        &format!(
                            "domain `{}` has invalid workflow version in allowlist",
                            entry.name
                        ),
                    ));
                }
                set.insert(ver.clone());
            }
            if rule.may_suggest {
                let sset = suggest_allowlist.entry(rule.workflow).or_default();
                for ver in rule.versions {
                    sset.insert(ver);
                }
            }
        }
        domains.push(DomainConfig {
            name: entry.name,
            url,
            actor: entry.actor,
            client: entry.client,
            token,
            allowlist,
            suggest_allowlist,
            proposer,
        });
    }

    Ok(RunnerConfig {
        t3: parsed.t3,
        t3_base_dir: parsed.t3_base_dir,
        run_url_prefix: parsed
            .run_url_prefix
            .map(|p| p.trim_end_matches('/').to_owned()),
        max_concurrent: parsed.max_concurrent,
        lease_ms: parsed.lease_ms,
        renew_interval: Duration::from_millis(parsed.renew_interval_ms),
        poll_interval: Duration::from_millis(parsed.poll_interval_ms),
        backoff_max: Duration::from_millis(parsed.backoff_max_ms),
        t3_timeout: Duration::from_millis(parsed.t3_timeout_ms),
        t3_unavailable_grace: Duration::from_millis(parsed.t3_unavailable_grace_ms),
        domains,
        secret_env_vars,
    })
}

/// An opened domain connection holding its replica (jobs scopes only) and `Jobs`.
struct OpenedDomain {
    cfg: DomainConfig,
    source: Source,
    jobs: Jobs,
    proposer: Option<Arc<ProposerHandle>>,
    pages_held: Mutex<Vec<String>>,
    nodes_set: Mutex<bool>,
    declared: Mutex<bool>,
    admitted: Mutex<bool>,
    backoff: BackoffState,
}

impl OpenedDomain {
    fn open(cfg: DomainConfig, state: &Path, poll_interval: Duration) -> Result<Self, (u8, Value)> {
        let proposer = match &cfg.proposer {
            Some(pcfg) => Some(Arc::new(ProposerHandle::open(
                &cfg.name,
                &cfg.url,
                pcfg.clone(),
                state,
            )?)),
            None => None,
        };
        let replica = SyncularReplica::open(ReplicaSpec {
            database: cfg.name.clone(),
            path: state.join(format!("{}.sqlite", cfg.name)),
            client_id: Some(cfg.client.clone()),
            link: Some(Link {
                base_url: format!("{}/{}", cfg.url, cfg.name),
                token: cfg.token.clone(),
                store: StoreSlot::default(),
            }),
            // Windowed units (`jobs_page`, `jobs_nodes`) are attached via `set_window`
            // in `sync_ready` so `window_state` tracks their settlement accurately.
            units: Vec::new(),
            watch_presence: None,
        })
        .map_err(|e| err_failure("replica", &format!("failed to open replica: {e}")))?;
        let replica: Arc<dyn Replica> = Arc::new(replica);
        let source = Source {
            database: cfg.name.clone(),
            replica,
            actor: cfg.actor.clone(),
            client: cfg.client.clone(),
        };
        let jobs = Jobs::new(source.clone(), &state.join(format!("{}.jobs", cfg.name)));
        Ok(Self {
            cfg,
            source,
            jobs,
            proposer,
            pages_held: Mutex::new(Vec::new()),
            nodes_set: Mutex::new(false),
            declared: Mutex::new(false),
            admitted: Mutex::new(false),
            backoff: BackoffState::new(poll_interval),
        })
    }

    fn close(&self) {
        if let Some(proposer) = &self.proposer {
            proposer.close();
        }
        self.source.replica.close();
        let _ = self.source.replica.join();
    }

    /// Ensure the credential is admitted for this domain, its jobs windows are
    /// synced, `workflow` capability is declared, and queued completions/fails
    /// are flushed. Returns `Ok(true)` when ready to read/claim jobs.
    fn sync_ready(&self, wait: Duration) -> Result<bool, String> {
        let now = now_ms();

        // Check discovery at least once to make sure this credential opens this domain.
        let need_admit = self.admitted.lock().map_or(true, |g| !*g);
        if need_admit {
            match verify_domain_admitted(&self.cfg.url, &self.cfg.token, &self.cfg.name)? {
                true => {
                    if let Ok(mut g) = self.admitted.lock() {
                        *g = true;
                    }
                }
                false => return Ok(false),
            }
        }

        // Keep the monthly job page window and nodes window attached.
        let desired_pages = Jobs::pages(&self.cfg.name, now);
        let page_base = WindowBase::along(PAGE_VARIABLE);
        let node_base = WindowBase::along(NODES_VARIABLE);
        let update_pages = self
            .pages_held
            .lock()
            .map_or(true, |held| *held != desired_pages);
        if update_pages
            && self
                .source
                .replica
                .set_window(&page_base, &desired_pages)
                .is_ok()
        {
            if let Ok(mut held) = self.pages_held.lock() {
                *held = desired_pages.clone();
            }
        }
        let need_nodes = self.nodes_set.lock().map_or(true, |set| !*set);
        if need_nodes
            && self
                .source
                .replica
                .set_window(&node_base, std::slice::from_ref(&self.cfg.name))
                .is_ok()
        {
            if let Ok(mut set) = self.nodes_set.lock() {
                *set = true;
            }
        }

        self.source.replica.sync_now();
        let deadline = Instant::now() + wait;
        loop {
            match self.source.replica.state().link {
                LinkState::Connected => {
                    let page_ok = self.source.replica.window_state(&page_base).is_ok_and(|w| {
                        desired_pages
                            .iter()
                            .all(|p| w.units.contains(p) && !w.pending.contains(p))
                    });
                    let node_ok = self.source.replica.window_state(&node_base).is_ok_and(|w| {
                        w.units.contains(&self.cfg.name) && !w.pending.contains(&self.cfg.name)
                    });
                    if page_ok && node_ok {
                        break;
                    }
                }
                LinkState::Refused => return Err("credential refused by server".to_owned()),
                LinkState::Offline | LinkState::Closed | LinkState::Local => return Ok(false),
                LinkState::Connecting => {}
            }
            if Instant::now() >= deadline {
                return Ok(false);
            }
            std::thread::sleep(Duration::from_millis(25));
        }

        // Flush any queued terminal outcomes (complete/fail) from an earlier run.
        let _ = self.jobs.forget_refused();
        if let Ok(sent) = self.jobs.flush(now) {
            if sent.iter().any(|s| s.outcome == Outcome::Pending) {
                return Ok(false);
            }
        }

        // Declare the `workflow` node capability if not yet known.
        let need_declare = self.declared.lock().map_or(true, |g| !*g);
        if need_declare {
            match self.jobs.declare(WORKFLOW_CAPABILITY) {
                Ok(()) => {
                    if let Ok(mut g) = self.declared.lock() {
                        *g = true;
                    }
                }
                Err(JobsError::Refused { code, sentence }) => {
                    return Err(format!("declare_capability refused ({code}): {sentence}"));
                }
                Err(_) => return Ok(false),
            }
        }

        Ok(true)
    }

    fn reset_backoff(&self, poll_interval: Duration) {
        self.backoff.reset(poll_interval);
    }

    fn bump_backoff(&self, max: Duration) {
        self.backoff.bump(max);
    }

    fn is_due(&self) -> bool {
        self.backoff.is_due()
    }
}

async fn run_loop(
    config: Arc<RunnerConfig>,
    state: PathBuf,
    health_path: PathBuf,
    once: bool,
) -> Result<Value, (u8, Value)> {
    let active_store = Arc::new(ActiveStore::load(state.join(ACTIVE_FILENAME)));
    let mut domains = Vec::with_capacity(config.domains.len());
    for dcfg in &config.domains {
        domains.push(Arc::new(OpenedDomain::open(
            dcfg.clone(),
            &state,
            config.poll_interval,
        )?));
    }
    let domain_names: Vec<String> = domains.iter().map(|d| d.cfg.name.clone()).collect();

    let (shutdown_tx, mut shutdown_rx) = watch::channel(false);
    let signal_tx = shutdown_tx.clone();
    tokio::spawn(async move {
        wait_for_shutdown_signal().await;
        let _ = signal_tx.send(true);
    });

    let semaphore = Arc::new(Semaphore::new(config.max_concurrent));
    let tracked: Arc<Mutex<HashSet<(String, String)>>> = Arc::new(Mutex::new(HashSet::new()));
    let mut tasks: JoinSet<()> = JoinSet::new();

    // Write initial health snapshot right away.
    write_health(&health_path, &domain_names, 0);

    let mut idle_passes: u32 = 0;
    loop {
        // Reap finished tasks without blocking.
        while let Some(res) = tasks.try_join_next() {
            if let Err(err) = res {
                tracing::warn!(%err, "workflow task panicked");
            }
        }

        if *shutdown_rx.borrow() {
            tracing::info!("workflows runner stopping on signal");
            break;
        }

        let mut spawned_any = false;
        for domain in &domains {
            if *shutdown_rx.borrow() {
                break;
            }
            if !domain.is_due() {
                continue;
            }
            let d = Arc::clone(domain);
            let sync_wait = Duration::from_secs(5);
            let ready = tokio::task::spawn_blocking(move || d.sync_ready(sync_wait))
                .await
                .unwrap_or(Ok(false));

            match ready {
                Ok(true) => {
                    domain.reset_backoff(config.poll_interval);
                }
                Ok(false) => {
                    domain.bump_backoff(config.backoff_max);
                    continue;
                }
                Err(reason) => {
                    tracing::warn!(domain = %domain.cfg.name, %reason, "workflow domain sync refused");
                    domain.bump_backoff(config.backoff_max);
                    continue;
                }
            }

            let d_read = Arc::clone(domain);
            let candidates = tokio::task::spawn_blocking(move || {
                let jobs = d_read.jobs.jobs_of(WORKFLOW_KIND)?;
                let unsettled: HashSet<String> = d_read
                    .jobs
                    .unsettled()?
                    .into_iter()
                    .filter(|e| {
                        matches!(e.descriptor, Descriptor::Complete | Descriptor::Fail)
                            && matches!(
                                e.state,
                                EntryState::Queued | EntryState::Sent | EntryState::Accepted
                            )
                    })
                    .map(|e| e.job_id)
                    .collect();
                Ok::<_, JobsError>((jobs, unsettled))
            })
            .await
            .unwrap_or_else(|_| Err(JobsError::Unheard));

            let Ok((mut jobs_list, unsettled)) = candidates else {
                domain.bump_backoff(config.backoff_max);
                continue;
            };

            // Process oldest jobs first, prioritizing jobs we already hold so
            // restarts resume in-flight work before claiming new work.
            jobs_list.sort_by_key(|(job, claim)| {
                let mine = claim.as_ref().is_some_and(|c| domain.jobs.is_mine(c));
                let priority = u8::from(!mine);
                (priority, job.submitted_at_ms, job.id.clone())
            });

            let now = now_ms();
            for (job, claim) in jobs_list {
                if *shutdown_rx.borrow() {
                    break;
                }
                if job.state.is_terminal() {
                    active_store.remove(&domain.cfg.name, &job.id);
                    continue;
                }
                if job.runs_on != RunsOn::Node(WORKFLOW_CAPABILITY.to_owned()) {
                    continue;
                }
                if unsettled.contains(&job.id) {
                    continue;
                }
                if job.not_before_ms > now {
                    continue;
                }
                let key = (domain.cfg.name.clone(), job.id.clone());
                if tracked.lock().is_ok_and(|t| t.contains(&key)) {
                    continue;
                }

                // Respect bounded concurrency before claiming so we never hold
                // a lease we cannot service.
                let Ok(permit) = Arc::clone(&semaphore).try_acquire_owned() else {
                    break;
                };

                let mine_live = claim.as_ref().filter(|c| {
                    job.state == JobState::Claimed
                        && domain.jobs.is_mine(c)
                        && now < c.renewed_at_ms.saturating_add(c.lease_ms)
                });

                let (attempt_id, resuming) = if let Some(held) = mine_live {
                    (held.attempt_id.clone(), true)
                } else {
                    let other_live = claim.as_ref().is_some_and(|c| {
                        job.state == JobState::Claimed
                            && !c.released
                            && now < c.renewed_at_ms.saturating_add(c.lease_ms)
                    });
                    if other_live {
                        drop(permit);
                        continue;
                    }
                    let d_claim = Arc::clone(domain);
                    let job_id = job.id.clone();
                    let lease_ms = config.lease_ms;
                    let taken = tokio::task::spawn_blocking(move || {
                        d_claim.jobs.claim(&job_id, lease_ms, CLAIM_WAIT)
                    })
                    .await
                    .unwrap_or(Err(JobsError::Unheard));
                    match taken {
                        Ok(Taken::Held(attempt)) => (attempt, false),
                        Ok(Taken::Missed(_)) => {
                            drop(permit);
                            continue;
                        }
                        Err(err) => {
                            tracing::warn!(domain = %domain.cfg.name, job_id = %job.id, %err, "claim failed");
                            drop(permit);
                            continue;
                        }
                    }
                };

                if let Ok(mut t) = tracked.lock() {
                    t.insert(key.clone());
                }
                spawned_any = true;
                let ctx = JobTaskContext {
                    config: Arc::clone(&config),
                    domain: Arc::clone(domain),
                    active_store: Arc::clone(&active_store),
                    tracked: Arc::clone(&tracked),
                    shutdown: shutdown_rx.clone(),
                    permit,
                };
                tasks.spawn(async move {
                    run_job(ctx, job, attempt_id, resuming).await;
                });
            }
        }

        let active_count = tracked.lock().map_or(0, |t| t.len());
        write_health(&health_path, &domain_names, active_count);

        if once {
            if active_count == 0 && !spawned_any {
                idle_passes += 1;
                if idle_passes >= 2 {
                    break;
                }
            } else {
                idle_passes = 0;
            }
        }

        tokio::select! {
            _ = shutdown_rx.changed() => {
                if *shutdown_rx.borrow() {
                    break;
                }
            }
            res = tasks.join_next(), if !tasks.is_empty() => {
                if let Some(Err(err)) = res {
                    tracing::warn!(%err, "workflow task panicked");
                }
            }
            _ = tokio::time::sleep(config.poll_interval) => {}
        }
    }

    // Clean shutdown: wait for active tasks to exit promptly (they leave
    // in-flight runs intact on T3 and flush any queued terminal results).
    let drain_deadline = tokio::time::sleep(Duration::from_secs(10));
    tokio::pin!(drain_deadline);
    loop {
        if tasks.is_empty() {
            break;
        }
        tokio::select! {
            res = tasks.join_next() => {
                if let Some(Err(err)) = res {
                    tracing::warn!(%err, "workflow task panicked during shutdown");
                }
            }
            _ = &mut drain_deadline => {
                tasks.abort_all();
                break;
            }
        }
    }

    // Final flush of any queued terminal outcomes and clean close of replicas.
    for domain in domains {
        let d = Arc::clone(&domain);
        let _ = tokio::task::spawn_blocking(move || {
            let _ = d.jobs.flush(now_ms());
            d.close();
        })
        .await;
    }

    Ok(json!({
        "ok": true,
        "detail": "workflow runner stopped cleanly",
        "domains": domain_names,
    }))
}

struct JobTaskContext {
    config: Arc<RunnerConfig>,
    domain: Arc<OpenedDomain>,
    active_store: Arc<ActiveStore>,
    tracked: Arc<Mutex<HashSet<(String, String)>>>,
    shutdown: watch::Receiver<bool>,
    permit: OwnedSemaphorePermit,
}

impl Drop for JobTaskContext {
    fn drop(&mut self) {
        let _ = &self.permit;
    }
}

struct TrackedGuard {
    tracked: Arc<Mutex<HashSet<(String, String)>>>,
    key: (String, String),
}

impl Drop for TrackedGuard {
    fn drop(&mut self) {
        if let Ok(mut set) = self.tracked.lock() {
            set.remove(&self.key);
        }
    }
}

async fn run_job(mut ctx: JobTaskContext, job: Job, attempt_id: AttemptId, resuming: bool) {
    let _guard = TrackedGuard {
        tracked: Arc::clone(&ctx.tracked),
        key: (ctx.domain.cfg.name.clone(), job.id.clone()),
    };

    // Step 1: validate input & check per-domain allowlist BEFORE invoking t3.
    let validated = match validate_job_input(&job, &ctx.domain.cfg) {
        Ok(v) => v,
        Err((code, sentence)) => {
            tracing::warn!(
                domain = %ctx.domain.cfg.name,
                job_id = %job.id,
                code,
                "refusing workflow job before starting t3"
            );
            send_fail(
                &ctx.domain,
                &job.id,
                &attempt_id,
                code,
                false,
                sentence,
                &mut ctx.shutdown,
            )
            .await;
            ctx.active_store.remove(&ctx.domain.cfg.name, &job.id);
            return;
        }
    };

    // Recover any previously known run_id (untrusted until verified via t3 show)
    // and whether a start may already have been attempted in an earlier process.
    let active_record = ctx.active_store.get(&ctx.domain.cfg.name, &job.id);
    let active_run_id = active_record
        .as_ref()
        .filter(|r| r.workflow == validated.workflow)
        .and_then(|r| r.run_id.clone());
    let candidate_run_id: Option<String> =
        active_run_id.or_else(|| extract_run_id_from_note(job.note.as_deref()));
    let mut start_attempted = note_is_starting(job.note.as_deref())
        || active_record
            .as_ref()
            .is_some_and(|r| r.workflow == validated.workflow && r.run_id.is_none());

    // If cancellation was already requested before we resumed, cancel right away.
    if job.cancel_requested_at_ms.is_some() {
        drive_cancel(
            &mut ctx,
            &job.id,
            &attempt_id,
            &validated,
            candidate_run_id.as_deref(),
            false,
            start_attempted,
        )
        .await;
        return;
    }

    // If resuming an existing attempt after restart, verify lease ownership first.
    if resuming {
        match renew_attempt(&ctx.domain, &job.id, &attempt_id).await {
            RenewOutcome::Ok => {}
            RenewOutcome::CancelRequested => {
                drive_cancel(
                    &mut ctx,
                    &job.id,
                    &attempt_id,
                    &validated,
                    candidate_run_id.as_deref(),
                    false,
                    start_attempted,
                )
                .await;
                return;
            }
            RenewOutcome::Lost => return,
            RenewOutcome::Transient => {}
        }
    }

    let mut last_note = job.note.clone();
    let mut last_renew = Instant::now();
    let mut run_id: Option<String> = None;
    let mut initial_view: Option<T3RunView> = None;

    // Step 1b: verify any candidate run_id from the active store or job note
    // before adopting it: must belong to this workflow and match the job's version.
    if let Some(cid) = candidate_run_id {
        let mut t3_down_since: Option<Instant> = None;
        let mut backoff = ctx.config.poll_interval;
        loop {
            if *ctx.shutdown.borrow() {
                return;
            }
            if is_cancel_requested_locally(&ctx.domain, &job.id).await {
                drive_cancel(
                    &mut ctx,
                    &job.id,
                    &attempt_id,
                    &validated,
                    Some(&cid),
                    false,
                    start_attempted,
                )
                .await;
                return;
            }
            if last_renew.elapsed() >= ctx.config.renew_interval {
                match renew_attempt(&ctx.domain, &job.id, &attempt_id).await {
                    RenewOutcome::Ok => last_renew = Instant::now(),
                    RenewOutcome::CancelRequested => {
                        drive_cancel(
                            &mut ctx,
                            &job.id,
                            &attempt_id,
                            &validated,
                            Some(&cid),
                            false,
                            start_attempted,
                        )
                        .await;
                        return;
                    }
                    RenewOutcome::Lost => {
                        ctx.active_store.remove(&ctx.domain.cfg.name, &job.id);
                        return;
                    }
                    RenewOutcome::Transient => {}
                }
            }

            match t3_show(&ctx.config, &cid).await {
                Ok(view) => match check_run_match(&view, &validated) {
                    RunMatch::Matches => {
                        run_id = Some(view.run.run_id.clone());
                        initial_view = Some(view);
                        break;
                    }
                    RunMatch::WrongWorkflow => {
                        tracing::warn!(
                            domain = %ctx.domain.cfg.name,
                            job_id = %job.id,
                            run_id = %cid,
                            "ignoring recorded run_id belonging to a different workflow"
                        );
                        ctx.active_store.remove(&ctx.domain.cfg.name, &job.id);
                        break;
                    }
                    RunMatch::WrongVersion { actual } => {
                        handle_version_mismatch(
                            &mut ctx,
                            &job.id,
                            &attempt_id,
                            &validated,
                            &view.run.run_id,
                            actual,
                        )
                        .await;
                        return;
                    }
                },
                Err(T3Error::RunNotFound) => {
                    ctx.active_store.remove(&ctx.domain.cfg.name, &job.id);
                    start_attempted = true;
                    break;
                }
                Err(T3Error::Transient(reason)) => {
                    let since = *t3_down_since.get_or_insert_with(Instant::now);
                    tracing::warn!(
                        domain = %ctx.domain.cfg.name,
                        job_id = %job.id,
                        run_id = %cid,
                        %reason,
                        "t3 unavailable while verifying resumed run; backing off"
                    );
                    if since.elapsed() >= ctx.config.t3_unavailable_grace {
                        send_fail(
                            &ctx.domain,
                            &job.id,
                            &attempt_id,
                            ERR_RUNNER_UNAVAILABLE,
                            true,
                            "T3 runner remained unavailable",
                            &mut ctx.shutdown,
                        )
                        .await;
                        ctx.active_store.remove(&ctx.domain.cfg.name, &job.id);
                        return;
                    }
                    let wait = backoff.min(ctx.config.renew_interval);
                    backoff = (backoff.saturating_mul(2)).min(ctx.config.backoff_max);
                    if sleep_or_shutdown(wait, &mut ctx.shutdown).await {
                        return;
                    }
                }
                Err(T3Error::UnknownWorkflow | T3Error::InvalidInput | T3Error::Failed) => {
                    send_fail(
                        &ctx.domain,
                        &job.id,
                        &attempt_id,
                        ERR_FAILED,
                        false,
                        "T3 reported an error reading workflow run",
                        &mut ctx.shutdown,
                    )
                    .await;
                    ctx.active_store.remove(&ctx.domain.cfg.name, &job.id);
                    return;
                }
            }
        }
    }

    // Step 2: start (or idempotently attach via --key <job_id>) if run_id not known.
    if run_id.is_none() {
        let starting_note = build_note("starting", "Starting workflow", None, None, None);
        if last_note.as_deref() != Some(starting_note.as_str()) {
            match send_progress(
                &ctx.domain,
                &job.id,
                &attempt_id,
                &job.input_digest,
                &starting_note,
            )
            .await
            {
                ProgressOutcome::Ok => last_note = Some(starting_note),
                ProgressOutcome::CancelRequested => {
                    drive_cancel(
                        &mut ctx,
                        &job.id,
                        &attempt_id,
                        &validated,
                        None,
                        false,
                        start_attempted,
                    )
                    .await;
                    return;
                }
                ProgressOutcome::Lost => return,
                ProgressOutcome::Transient => {}
            }
        }

        let mut t3_down_since: Option<Instant> = None;
        let mut backoff = ctx.config.poll_interval;
        loop {
            if *ctx.shutdown.borrow() {
                return;
            }
            if is_cancel_requested_locally(&ctx.domain, &job.id).await {
                drive_cancel(
                    &mut ctx,
                    &job.id,
                    &attempt_id,
                    &validated,
                    None,
                    false,
                    start_attempted,
                )
                .await;
                return;
            }
            if last_renew.elapsed() >= ctx.config.renew_interval {
                match renew_attempt(&ctx.domain, &job.id, &attempt_id).await {
                    RenewOutcome::Ok => last_renew = Instant::now(),
                    RenewOutcome::CancelRequested => {
                        drive_cancel(
                            &mut ctx,
                            &job.id,
                            &attempt_id,
                            &validated,
                            None,
                            false,
                            start_attempted,
                        )
                        .await;
                        return;
                    }
                    RenewOutcome::Lost => return,
                    RenewOutcome::Transient => {}
                }
            }

            // Record start attempt before invoking t3 so a timeout or crash
            // followed by cancel still finds and cancels the run by its key.
            if !start_attempted {
                start_attempted = true;
                ctx.active_store.set(
                    &ctx.domain.cfg.name,
                    &job.id,
                    ActiveRecord {
                        attempt_id: attempt_id.as_str().to_owned(),
                        run_id: None,
                        workflow: validated.workflow.clone(),
                        version: validated.version.clone(),
                    },
                );
            }

            match t3_start(
                &ctx.config,
                &validated.workflow,
                &job.id,
                &validated.input_json,
            )
            .await
            {
                Ok(view) => match check_run_match(&view, &validated) {
                    RunMatch::Matches => {
                        let rid = view.run.run_id.clone();
                        ctx.active_store.set(
                            &ctx.domain.cfg.name,
                            &job.id,
                            ActiveRecord {
                                attempt_id: attempt_id.as_str().to_owned(),
                                run_id: Some(rid.clone()),
                                workflow: validated.workflow.clone(),
                                version: validated.version.clone(),
                            },
                        );
                        run_id = Some(rid);
                        initial_view = Some(view);
                        break;
                    }
                    RunMatch::WrongWorkflow => {
                        send_fail(
                            &ctx.domain,
                            &job.id,
                            &attempt_id,
                            ERR_UNKNOWN_WORKFLOW,
                            false,
                            "T3 returned a run for a different workflow",
                            &mut ctx.shutdown,
                        )
                        .await;
                        ctx.active_store.remove(&ctx.domain.cfg.name, &job.id);
                        return;
                    }
                    RunMatch::WrongVersion { actual } => {
                        handle_version_mismatch(
                            &mut ctx,
                            &job.id,
                            &attempt_id,
                            &validated,
                            &view.run.run_id,
                            actual,
                        )
                        .await;
                        return;
                    }
                },
                Err(T3Error::UnknownWorkflow) => {
                    send_fail(
                        &ctx.domain,
                        &job.id,
                        &attempt_id,
                        ERR_UNKNOWN_WORKFLOW,
                        false,
                        "workflow is not registered on the runner",
                        &mut ctx.shutdown,
                    )
                    .await;
                    ctx.active_store.remove(&ctx.domain.cfg.name, &job.id);
                    return;
                }
                Err(T3Error::InvalidInput) => {
                    send_fail(
                        &ctx.domain,
                        &job.id,
                        &attempt_id,
                        ERR_INVALID_INPUT,
                        false,
                        "workflow rejected the job input",
                        &mut ctx.shutdown,
                    )
                    .await;
                    ctx.active_store.remove(&ctx.domain.cfg.name, &job.id);
                    return;
                }
                Err(T3Error::Transient(reason)) => {
                    if *ctx.shutdown.borrow() {
                        return;
                    }
                    if is_cancel_requested_locally(&ctx.domain, &job.id).await {
                        drive_cancel(
                            &mut ctx,
                            &job.id,
                            &attempt_id,
                            &validated,
                            None,
                            false,
                            start_attempted,
                        )
                        .await;
                        return;
                    }
                    let since = *t3_down_since.get_or_insert_with(Instant::now);
                    tracing::warn!(
                        domain = %ctx.domain.cfg.name,
                        job_id = %job.id,
                        %reason,
                        "t3 unavailable while starting workflow; backing off"
                    );
                    let waiting_note =
                        build_note("starting", "Waiting for T3 runner", None, None, None);
                    if last_note.as_deref() != Some(waiting_note.as_str()) {
                        match send_progress(
                            &ctx.domain,
                            &job.id,
                            &attempt_id,
                            &job.input_digest,
                            &waiting_note,
                        )
                        .await
                        {
                            ProgressOutcome::Ok => last_note = Some(waiting_note),
                            ProgressOutcome::CancelRequested => {
                                drive_cancel(
                                    &mut ctx,
                                    &job.id,
                                    &attempt_id,
                                    &validated,
                                    None,
                                    false,
                                    start_attempted,
                                )
                                .await;
                                return;
                            }
                            ProgressOutcome::Lost => {
                                ctx.active_store.remove(&ctx.domain.cfg.name, &job.id);
                                return;
                            }
                            ProgressOutcome::Transient => {}
                        }
                    }
                    if since.elapsed() >= ctx.config.t3_unavailable_grace {
                        send_fail(
                            &ctx.domain,
                            &job.id,
                            &attempt_id,
                            ERR_RUNNER_UNAVAILABLE,
                            true,
                            "T3 runner remained unavailable",
                            &mut ctx.shutdown,
                        )
                        .await;
                        ctx.active_store.remove(&ctx.domain.cfg.name, &job.id);
                        return;
                    }
                    let wait = backoff.min(ctx.config.renew_interval);
                    backoff = (backoff.saturating_mul(2)).min(ctx.config.backoff_max);
                    if sleep_or_shutdown(wait, &mut ctx.shutdown).await {
                        return;
                    }
                }
                Err(T3Error::RunNotFound | T3Error::Failed) => {
                    send_fail(
                        &ctx.domain,
                        &job.id,
                        &attempt_id,
                        ERR_FAILED,
                        false,
                        "T3 failed to start workflow",
                        &mut ctx.shutdown,
                    )
                    .await;
                    ctx.active_store.remove(&ctx.domain.cfg.name, &job.id);
                    return;
                }
            }
        }
    }

    let Some(mut run_id) = run_id else {
        return;
    };

    // Step 3: monitor the run until terminal, cancel, stale attempt, or SIGTERM.
    let mut t3_down_since: Option<Instant> = None;
    let mut backoff = ctx.config.poll_interval;
    let mut pending_view = initial_view;

    loop {
        if *ctx.shutdown.borrow() {
            // Clean stop on SIGTERM: leave the T3 run and job for the next start.
            return;
        }

        if is_cancel_requested_locally(&ctx.domain, &job.id).await {
            drive_cancel(
                &mut ctx,
                &job.id,
                &attempt_id,
                &validated,
                Some(&run_id),
                true,
                true,
            )
            .await;
            return;
        }
        if is_terminal_locally(&ctx.domain, &job.id).await {
            ctx.active_store.remove(&ctx.domain.cfg.name, &job.id);
            return;
        }

        if last_renew.elapsed() >= ctx.config.renew_interval {
            match renew_attempt(&ctx.domain, &job.id, &attempt_id).await {
                RenewOutcome::Ok => last_renew = Instant::now(),
                RenewOutcome::CancelRequested => {
                    drive_cancel(
                        &mut ctx,
                        &job.id,
                        &attempt_id,
                        &validated,
                        Some(&run_id),
                        true,
                        true,
                    )
                    .await;
                    return;
                }
                RenewOutcome::Lost => {
                    // Another attempt owns the job now; do not cancel T3!
                    ctx.active_store.remove(&ctx.domain.cfg.name, &job.id);
                    return;
                }
                RenewOutcome::Transient => {}
            }
        }

        let view_result = match pending_view.take() {
            Some(view) => Ok(view),
            None => t3_show(&ctx.config, &run_id).await,
        };

        match view_result {
            Ok(view) => {
                match check_run_match(&view, &validated) {
                    RunMatch::Matches => {}
                    RunMatch::WrongWorkflow => {
                        send_fail(
                            &ctx.domain,
                            &job.id,
                            &attempt_id,
                            ERR_UNKNOWN_WORKFLOW,
                            false,
                            "T3 returned a run for a different workflow",
                            &mut ctx.shutdown,
                        )
                        .await;
                        ctx.active_store.remove(&ctx.domain.cfg.name, &job.id);
                        return;
                    }
                    RunMatch::WrongVersion { actual } => {
                        handle_version_mismatch(
                            &mut ctx,
                            &job.id,
                            &attempt_id,
                            &validated,
                            &view.run.run_id,
                            actual,
                        )
                        .await;
                        return;
                    }
                }
                t3_down_since = None;
                backoff = ctx.config.poll_interval;
                let run_url = make_run_url(ctx.config.run_url_prefix.as_deref(), &run_id);

                match view.run.status.as_str() {
                    "running" => {
                        let step = current_step_label(&view, "Running workflow");
                        let note =
                            build_note("running", &step, Some(&run_id), run_url.as_deref(), None);
                        if last_note.as_deref() != Some(note.as_str()) {
                            match send_progress(
                                &ctx.domain,
                                &job.id,
                                &attempt_id,
                                &job.input_digest,
                                &note,
                            )
                            .await
                            {
                                ProgressOutcome::Ok => last_note = Some(note),
                                ProgressOutcome::CancelRequested => {
                                    drive_cancel(
                                        &mut ctx,
                                        &job.id,
                                        &attempt_id,
                                        &validated,
                                        Some(&run_id),
                                        true,
                                        true,
                                    )
                                    .await;
                                    return;
                                }
                                ProgressOutcome::Lost => {
                                    ctx.active_store.remove(&ctx.domain.cfg.name, &job.id);
                                    return;
                                }
                                ProgressOutcome::Transient => {}
                            }
                        }
                    }
                    "waiting" => {
                        let question =
                            fetch_question_for_run(&ctx.config, &run_id, run_url.as_deref()).await;
                        let step = current_step_label(&view, "Waiting for answer");
                        let note = build_note(
                            "waiting",
                            &step,
                            Some(&run_id),
                            run_url.as_deref(),
                            question.as_ref(),
                        );
                        if last_note.as_deref() != Some(note.as_str()) {
                            match send_progress(
                                &ctx.domain,
                                &job.id,
                                &attempt_id,
                                &job.input_digest,
                                &note,
                            )
                            .await
                            {
                                ProgressOutcome::Ok => last_note = Some(note),
                                ProgressOutcome::CancelRequested => {
                                    drive_cancel(
                                        &mut ctx,
                                        &job.id,
                                        &attempt_id,
                                        &validated,
                                        Some(&run_id),
                                        true,
                                        true,
                                    )
                                    .await;
                                    return;
                                }
                                ProgressOutcome::Lost => {
                                    ctx.active_store.remove(&ctx.domain.cfg.name, &job.id);
                                    return;
                                }
                                ProgressOutcome::Transient => {}
                            }
                        }
                        // Waiting on a person never times the job out; keep renewing.
                    }
                    "paused" => {
                        let step = paused_step_label(&view);
                        let note =
                            build_note("waiting", &step, Some(&run_id), run_url.as_deref(), None);
                        if last_note.as_deref() != Some(note.as_str()) {
                            match send_progress(
                                &ctx.domain,
                                &job.id,
                                &attempt_id,
                                &job.input_digest,
                                &note,
                            )
                            .await
                            {
                                ProgressOutcome::Ok => last_note = Some(note),
                                ProgressOutcome::CancelRequested => {
                                    drive_cancel(
                                        &mut ctx,
                                        &job.id,
                                        &attempt_id,
                                        &validated,
                                        Some(&run_id),
                                        true,
                                        true,
                                    )
                                    .await;
                                    return;
                                }
                                ProgressOutcome::Lost => {
                                    ctx.active_store.remove(&ctx.domain.cfg.name, &job.id);
                                    return;
                                }
                                ProgressOutcome::Transient => {}
                            }
                        }
                    }
                    "completed" | "skipped" => {
                        if is_cancel_requested_locally(&ctx.domain, &job.id).await {
                            drive_release(&ctx.domain, &job.id, &attempt_id, &mut ctx.shutdown)
                                .await;
                            ctx.active_store.remove(&ctx.domain.cfg.name, &job.id);
                            return;
                        }
                        let raw_suggestions = view
                            .run
                            .result
                            .as_ref()
                            .and_then(Value::as_object)
                            .and_then(|o| o.get("suggestions"))
                            .cloned();

                        let mut proposer_outcome: Option<ProposalBatchOutcome> = None;
                        let mut ignored_suggestions = false;

                        if let Some(suggestions) = raw_suggestions {
                            if ctx
                                .domain
                                .cfg
                                .may_suggest(&validated.workflow, &validated.version)
                            {
                                if let Some(proposer) = ctx.domain.proposer.as_ref().map(Arc::clone)
                                {
                                    // Verify cancel status with the server right before
                                    // submitting any proposals.
                                    match renew_attempt(&ctx.domain, &job.id, &attempt_id).await {
                                        RenewOutcome::CancelRequested => {
                                            drive_release(
                                                &ctx.domain,
                                                &job.id,
                                                &attempt_id,
                                                &mut ctx.shutdown,
                                            )
                                            .await;
                                            ctx.active_store.remove(&ctx.domain.cfg.name, &job.id);
                                            return;
                                        }
                                        RenewOutcome::Lost => {
                                            ctx.active_store.remove(&ctx.domain.cfg.name, &job.id);
                                            return;
                                        }
                                        RenewOutcome::Ok | RenewOutcome::Transient => {}
                                    }

                                    let jid = job.id.clone();
                                    let expected_drive = validated.expected_drive.clone();
                                    let d_check = Arc::clone(&ctx.domain);
                                    let shutdown_check = ctx.shutdown.clone();
                                    // What the lease answers while the proposals
                                    // are made: a lost or cancelled job stops them.
                                    let halt = Arc::new(Mutex::new(None::<StopReason>));
                                    let halt_check = Arc::clone(&halt);
                                    let mut lost = false;
                                    let mut making = tokio::task::spawn_blocking(move || {
                                        proposer.apply_suggestions(
                                            &jid,
                                            expected_drive.as_deref(),
                                            &suggestions,
                                            || {
                                                if *shutdown_check.borrow() {
                                                    return Some(StopReason::Shutdown);
                                                }
                                                if let Some(stop) =
                                                    halt_check.lock().ok().and_then(|h| h.clone())
                                                {
                                                    return Some(stop);
                                                }
                                                d_check.source.replica.sync_now();
                                                let cancelled = d_check
                                                    .jobs
                                                    .jobs_of(WORKFLOW_KIND)
                                                    .ok()
                                                    .and_then(|rows| {
                                                        rows.into_iter().find(|(j, _)| j.id == jid)
                                                    })
                                                    .is_some_and(|(j, _)| {
                                                        j.cancel_requested_at_ms.is_some()
                                                    });
                                                cancelled.then_some(StopReason::Cancelled)
                                            },
                                        )
                                    });
                                    let made = loop {
                                        tokio::select! {
                                            made = &mut making => break made,
                                            () = tokio::time::sleep(ctx.config.renew_interval) => {}
                                        }
                                        let stop =
                                            match renew_attempt(&ctx.domain, &job.id, &attempt_id)
                                                .await
                                            {
                                                RenewOutcome::CancelRequested => {
                                                    StopReason::Cancelled
                                                }
                                                RenewOutcome::Lost => {
                                                    lost = true;
                                                    StopReason::Shutdown
                                                }
                                                RenewOutcome::Ok | RenewOutcome::Transient => {
                                                    continue
                                                }
                                            };
                                        if let Ok(mut halt) = halt.lock() {
                                            *halt = Some(stop);
                                        }
                                    };
                                    if lost {
                                        // Another runner holds the job; the ids are the
                                        // same there, so it finds what was made here.
                                        ctx.active_store.remove(&ctx.domain.cfg.name, &job.id);
                                        return;
                                    }
                                    let batch = made.unwrap_or_else(|_| ProposalBatchOutcome {
                                        stop: Some(StopReason::FailedHalfWay(
                                            "proposer task failed".to_owned(),
                                        )),
                                        ..ProposalBatchOutcome::default()
                                    });

                                    match batch.stop {
                                        Some(StopReason::Shutdown) => return,
                                        Some(StopReason::Cancelled) => {
                                            drive_release(
                                                &ctx.domain,
                                                &job.id,
                                                &attempt_id,
                                                &mut ctx.shutdown,
                                            )
                                            .await;
                                            ctx.active_store.remove(&ctx.domain.cfg.name, &job.id);
                                            return;
                                        }
                                        _ => {
                                            proposer_outcome = Some(batch);
                                        }
                                    }
                                }
                            } else if !suggestions.is_null()
                                && suggestions.as_array().is_none_or(|a| !a.is_empty())
                            {
                                ignored_suggestions = true;
                            }
                        }

                        let result = build_result_with_proposals(
                            &view,
                            &validated.workflow,
                            &validated.version,
                            &run_id,
                            run_url.as_deref(),
                            false,
                            proposer_outcome.as_ref(),
                            ignored_suggestions,
                        );
                        send_complete(
                            &ctx.domain,
                            &job.id,
                            &attempt_id,
                            &result,
                            &mut ctx.shutdown,
                        )
                        .await;
                        ctx.active_store.remove(&ctx.domain.cfg.name, &job.id);
                        return;
                    }
                    "cancelled" => {
                        if is_cancel_requested_locally(&ctx.domain, &job.id).await {
                            drive_release(&ctx.domain, &job.id, &attempt_id, &mut ctx.shutdown)
                                .await;
                        } else {
                            let result = build_result(
                                &view,
                                &validated.workflow,
                                &validated.version,
                                &run_id,
                                run_url.as_deref(),
                                true,
                            );
                            send_complete(
                                &ctx.domain,
                                &job.id,
                                &attempt_id,
                                &result,
                                &mut ctx.shutdown,
                            )
                            .await;
                        }
                        ctx.active_store.remove(&ctx.domain.cfg.name, &job.id);
                        return;
                    }
                    "stopped" => {
                        let reason = sanitize_single_line(
                            view.run.detail.as_deref().unwrap_or("Workflow stopped"),
                            512,
                            "Workflow stopped",
                        );
                        send_fail(
                            &ctx.domain,
                            &job.id,
                            &attempt_id,
                            ERR_FAILED,
                            false,
                            &reason,
                            &mut ctx.shutdown,
                        )
                        .await;
                        ctx.active_store.remove(&ctx.domain.cfg.name, &job.id);
                        return;
                    }
                    _ => {
                        let step = current_step_label(&view, "Running workflow");
                        let note =
                            build_note("running", &step, Some(&run_id), run_url.as_deref(), None);
                        if last_note.as_deref() != Some(note.as_str()) {
                            if let ProgressOutcome::Ok = send_progress(
                                &ctx.domain,
                                &job.id,
                                &attempt_id,
                                &job.input_digest,
                                &note,
                            )
                            .await
                            {
                                last_note = Some(note);
                            }
                        }
                    }
                }
            }
            Err(T3Error::RunNotFound) => {
                // Re-attach idempotently by key in case T3 rebuilt state.
                match t3_start(
                    &ctx.config,
                    &validated.workflow,
                    &job.id,
                    &validated.input_json,
                )
                .await
                {
                    Ok(view) => match check_run_match(&view, &validated) {
                        RunMatch::Matches => {
                            run_id = view.run.run_id.clone();
                            ctx.active_store.set(
                                &ctx.domain.cfg.name,
                                &job.id,
                                ActiveRecord {
                                    attempt_id: attempt_id.as_str().to_owned(),
                                    run_id: Some(run_id.clone()),
                                    workflow: validated.workflow.clone(),
                                    version: validated.version.clone(),
                                },
                            );
                            pending_view = Some(view);
                            continue;
                        }
                        RunMatch::WrongWorkflow => {
                            send_fail(
                                &ctx.domain,
                                &job.id,
                                &attempt_id,
                                ERR_UNKNOWN_WORKFLOW,
                                false,
                                "T3 returned a run for a different workflow",
                                &mut ctx.shutdown,
                            )
                            .await;
                            ctx.active_store.remove(&ctx.domain.cfg.name, &job.id);
                            return;
                        }
                        RunMatch::WrongVersion { actual } => {
                            handle_version_mismatch(
                                &mut ctx,
                                &job.id,
                                &attempt_id,
                                &validated,
                                &view.run.run_id,
                                actual,
                            )
                            .await;
                            return;
                        }
                    },
                    Err(T3Error::Transient(_)) => {
                        let since = *t3_down_since.get_or_insert_with(Instant::now);
                        if since.elapsed() >= ctx.config.t3_unavailable_grace {
                            send_fail(
                                &ctx.domain,
                                &job.id,
                                &attempt_id,
                                ERR_RUNNER_UNAVAILABLE,
                                true,
                                "T3 runner remained unavailable",
                                &mut ctx.shutdown,
                            )
                            .await;
                            ctx.active_store.remove(&ctx.domain.cfg.name, &job.id);
                            return;
                        }
                    }
                    Err(_) => {
                        send_fail(
                            &ctx.domain,
                            &job.id,
                            &attempt_id,
                            ERR_FAILED,
                            false,
                            "workflow run disappeared from T3",
                            &mut ctx.shutdown,
                        )
                        .await;
                        ctx.active_store.remove(&ctx.domain.cfg.name, &job.id);
                        return;
                    }
                }
            }
            Err(T3Error::Transient(reason)) => {
                let since = *t3_down_since.get_or_insert_with(Instant::now);
                tracing::warn!(
                    domain = %ctx.domain.cfg.name,
                    job_id = %job.id,
                    run_id = %run_id,
                    %reason,
                    "t3 unavailable while polling run; backing off"
                );
                if since.elapsed() >= ctx.config.t3_unavailable_grace {
                    send_fail(
                        &ctx.domain,
                        &job.id,
                        &attempt_id,
                        ERR_RUNNER_UNAVAILABLE,
                        true,
                        "T3 runner remained unavailable",
                        &mut ctx.shutdown,
                    )
                    .await;
                    ctx.active_store.remove(&ctx.domain.cfg.name, &job.id);
                    return;
                }
                backoff = (backoff.saturating_mul(2)).min(ctx.config.backoff_max);
            }
            Err(T3Error::UnknownWorkflow | T3Error::InvalidInput | T3Error::Failed) => {
                send_fail(
                    &ctx.domain,
                    &job.id,
                    &attempt_id,
                    ERR_FAILED,
                    false,
                    "T3 reported an error reading workflow run",
                    &mut ctx.shutdown,
                )
                .await;
                ctx.active_store.remove(&ctx.domain.cfg.name, &job.id);
                return;
            }
        }

        let until_renew = ctx
            .config
            .renew_interval
            .saturating_sub(last_renew.elapsed());
        let wait = backoff.min(until_renew).max(Duration::from_millis(20));
        if sleep_or_shutdown(wait, &mut ctx.shutdown).await {
            return;
        }
    }
}

enum RunMatch {
    Matches,
    WrongWorkflow,
    WrongVersion { actual: u64 },
}

fn check_run_match(view: &T3RunView, validated: &ValidatedJobInput) -> RunMatch {
    if view.run.workflow != validated.workflow {
        return RunMatch::WrongWorkflow;
    }
    if view.run.version.to_string() != validated.version {
        return RunMatch::WrongVersion {
            actual: view.run.version,
        };
    }
    RunMatch::Matches
}

async fn handle_version_mismatch(
    ctx: &mut JobTaskContext,
    job_id: &str,
    attempt_id: &AttemptId,
    validated: &ValidatedJobInput,
    run_id: &str,
    actual_version: u64,
) {
    cancel_t3_run(ctx, job_id, run_id).await;
    let sentence = format!(
        "workflow {} runs version {} here, job requested version {}",
        validated.workflow, actual_version, validated.version
    );
    send_fail(
        &ctx.domain,
        job_id,
        attempt_id,
        ERR_UNKNOWN_WORKFLOW,
        false,
        &sentence,
        &mut ctx.shutdown,
    )
    .await;
    ctx.active_store.remove(&ctx.domain.cfg.name, job_id);
}

async fn cancel_t3_run(ctx: &mut JobTaskContext, job_id: &str, run_id: &str) {
    let mut backoff = ctx.config.poll_interval;
    let started = Instant::now();
    loop {
        match t3_cancel(&ctx.config, run_id).await {
            Ok(()) | Err(T3Error::RunNotFound) => break,
            Err(T3Error::Transient(reason)) => {
                tracing::warn!(
                    domain = %ctx.domain.cfg.name,
                    job_id,
                    run_id,
                    %reason,
                    "t3 unavailable while cancelling run; retrying"
                );
                if started.elapsed() >= ctx.config.t3_unavailable_grace {
                    break;
                }
                if sleep_or_shutdown(backoff, &mut ctx.shutdown).await {
                    return;
                }
                backoff = (backoff.saturating_mul(2)).min(ctx.config.backoff_max);
            }
            Err(_) => break,
        }
    }
}

async fn drive_cancel(
    ctx: &mut JobTaskContext,
    job_id: &str,
    attempt_id: &AttemptId,
    validated: &ValidatedJobInput,
    run_id: Option<&str>,
    run_id_verified: bool,
    start_attempted: bool,
) {
    let mut target_run_id: Option<String> = None;
    let mut need_attach_by_key = false;

    if let Some(rid) = run_id {
        if run_id_verified {
            target_run_id = Some(rid.to_owned());
        } else {
            // Unverified run_id from note or active store: confirm it belongs
            // to this workflow before cancelling it.
            let mut backoff = ctx.config.poll_interval;
            let started = Instant::now();
            loop {
                match t3_show(&ctx.config, rid).await {
                    Ok(view) => {
                        if view.run.workflow == validated.workflow {
                            target_run_id = Some(view.run.run_id);
                        } else {
                            tracing::warn!(
                                domain = %ctx.domain.cfg.name,
                                job_id,
                                run_id = rid,
                                "refusing to cancel recorded run_id belonging to another workflow"
                            );
                        }
                        break;
                    }
                    Err(T3Error::RunNotFound) => {
                        need_attach_by_key = start_attempted;
                        break;
                    }
                    Err(T3Error::Transient(reason)) => {
                        tracing::warn!(
                            domain = %ctx.domain.cfg.name,
                            job_id,
                            run_id = rid,
                            %reason,
                            "t3 unavailable while verifying run before cancel; retrying"
                        );
                        if started.elapsed() >= ctx.config.t3_unavailable_grace {
                            break;
                        }
                        if sleep_or_shutdown(backoff, &mut ctx.shutdown).await {
                            return;
                        }
                        backoff = (backoff.saturating_mul(2)).min(ctx.config.backoff_max);
                    }
                    Err(_) => break,
                }
            }
        }
    } else if start_attempted {
        need_attach_by_key = true;
    }

    if target_run_id.is_none() && need_attach_by_key {
        // A start may have been attempted before run_id was persisted; attach
        // idempotently by `--key <job_id>` to locate and cancel that run.
        let mut backoff = ctx.config.poll_interval;
        let started = Instant::now();
        loop {
            match t3_start(
                &ctx.config,
                &validated.workflow,
                job_id,
                &validated.input_json,
            )
            .await
            {
                Ok(view) => {
                    if view.run.workflow == validated.workflow {
                        target_run_id = Some(view.run.run_id);
                    }
                    break;
                }
                Err(T3Error::Transient(reason)) => {
                    tracing::warn!(
                        domain = %ctx.domain.cfg.name,
                        job_id,
                        %reason,
                        "t3 unavailable while attaching by key for cancel; retrying"
                    );
                    if started.elapsed() >= ctx.config.t3_unavailable_grace {
                        break;
                    }
                    if sleep_or_shutdown(backoff, &mut ctx.shutdown).await {
                        return;
                    }
                    backoff = (backoff.saturating_mul(2)).min(ctx.config.backoff_max);
                }
                Err(_) => break,
            }
        }
    }

    if let Some(rid) = target_run_id.as_deref() {
        cancel_t3_run(ctx, job_id, rid).await;
    }
    drive_release(&ctx.domain, job_id, attempt_id, &mut ctx.shutdown).await;
    ctx.active_store.remove(&ctx.domain.cfg.name, job_id);
}

async fn drive_release(
    domain: &Arc<OpenedDomain>,
    job_id: &str,
    attempt_id: &AttemptId,
    shutdown: &mut watch::Receiver<bool>,
) {
    let mut backoff = Duration::from_millis(100);
    for _ in 0..8 {
        if *shutdown.borrow() {
            return;
        }
        let d = Arc::clone(domain);
        let jid = job_id.to_owned();
        let aid = attempt_id.clone();
        let res = tokio::task::spawn_blocking(move || d.jobs.release(&jid, &aid))
            .await
            .unwrap_or(Err(JobsError::Unheard));
        match res {
            Ok(()) => return,
            Err(JobsError::Refused { code, .. })
                if matches!(
                    plain_code(&code),
                    "terminal" | "stale_attempt" | "unknown_job"
                ) =>
            {
                return;
            }
            Err(_) => {
                if sleep_or_shutdown(backoff, shutdown).await {
                    return;
                }
                backoff = (backoff.saturating_mul(2)).min(Duration::from_secs(2));
            }
        }
    }
}

enum RenewOutcome {
    Ok,
    CancelRequested,
    Lost,
    Transient,
}

async fn renew_attempt(
    domain: &Arc<OpenedDomain>,
    job_id: &str,
    attempt_id: &AttemptId,
) -> RenewOutcome {
    let d = Arc::clone(domain);
    let jid = job_id.to_owned();
    let aid = attempt_id.clone();
    let res = tokio::task::spawn_blocking(move || d.jobs.renew(&jid, &aid))
        .await
        .unwrap_or(Err(JobsError::Unheard));
    match res {
        Ok(()) => RenewOutcome::Ok,
        Err(JobsError::Refused { code, .. }) => match plain_code(&code) {
            "cancel_requested" => RenewOutcome::CancelRequested,
            "stale_attempt" | "terminal" | "unknown_job" => RenewOutcome::Lost,
            _ => RenewOutcome::Transient,
        },
        Err(_) => RenewOutcome::Transient,
    }
}

enum ProgressOutcome {
    Ok,
    CancelRequested,
    Lost,
    Transient,
}

async fn send_progress(
    domain: &Arc<OpenedDomain>,
    job_id: &str,
    attempt_id: &AttemptId,
    input_digest: &str,
    note: &str,
) -> ProgressOutcome {
    let d = Arc::clone(domain);
    let jid = job_id.to_owned();
    let aid = attempt_id.clone();
    let digest = input_digest.to_owned();
    let note = note.to_owned();
    let res = tokio::task::spawn_blocking(move || d.jobs.progress(&jid, &aid, &digest, &note))
        .await
        .unwrap_or(Err(JobsError::Unheard));
    match res {
        Ok(()) => ProgressOutcome::Ok,
        Err(JobsError::Refused { code, .. }) => match plain_code(&code) {
            "cancel_requested" => ProgressOutcome::CancelRequested,
            "stale_attempt" | "terminal" | "unknown_job" => ProgressOutcome::Lost,
            _ => ProgressOutcome::Transient,
        },
        Err(_) => ProgressOutcome::Transient,
    }
}

async fn send_complete(
    domain: &Arc<OpenedDomain>,
    job_id: &str,
    attempt_id: &AttemptId,
    result: &Value,
    shutdown: &mut watch::Receiver<bool>,
) {
    let mut backoff = Duration::from_millis(100);
    for _ in 0..6 {
        let d = Arc::clone(domain);
        let jid = job_id.to_owned();
        let aid = attempt_id.clone();
        let res_val = result.clone();
        let sent =
            tokio::task::spawn_blocking(move || d.jobs.complete(&jid, &aid, &res_val, now_ms()))
                .await
                .unwrap_or(Err(JobsError::Unheard));
        match sent {
            Ok(s) if s.outcome == Outcome::Accepted || s.outcome == Outcome::Refused => return,
            Ok(_) | Err(_) => {
                if sleep_or_shutdown(backoff, shutdown).await {
                    return;
                }
                backoff = (backoff.saturating_mul(2)).min(Duration::from_secs(2));
            }
        }
    }
}

async fn send_fail(
    domain: &Arc<OpenedDomain>,
    job_id: &str,
    attempt_id: &AttemptId,
    code: &'static str,
    retryable: bool,
    sentence: &str,
    shutdown: &mut watch::Receiver<bool>,
) {
    let mut backoff = Duration::from_millis(100);
    for _ in 0..6 {
        let d = Arc::clone(domain);
        let jid = job_id.to_owned();
        let aid = attempt_id.clone();
        let text = sentence.to_owned();
        let sent = tokio::task::spawn_blocking(move || {
            d.jobs.fail(&jid, &aid, (code, retryable), &text, now_ms())
        })
        .await
        .unwrap_or(Err(JobsError::Unheard));
        match sent {
            Ok(s) if s.outcome == Outcome::Accepted || s.outcome == Outcome::Refused => return,
            Ok(_) | Err(_) => {
                if sleep_or_shutdown(backoff, shutdown).await {
                    return;
                }
                backoff = (backoff.saturating_mul(2)).min(Duration::from_secs(2));
            }
        }
    }
}

async fn is_cancel_requested_locally(domain: &Arc<OpenedDomain>, job_id: &str) -> bool {
    let d = Arc::clone(domain);
    let jid = job_id.to_owned();
    tokio::task::spawn_blocking(move || {
        d.source.replica.sync_now();
        d.jobs
            .jobs_of(WORKFLOW_KIND)
            .ok()
            .and_then(|rows| rows.into_iter().find(|(j, _)| j.id == jid))
            .is_some_and(|(j, _)| j.cancel_requested_at_ms.is_some())
    })
    .await
    .unwrap_or(false)
}

async fn is_terminal_locally(domain: &Arc<OpenedDomain>, job_id: &str) -> bool {
    let d = Arc::clone(domain);
    let jid = job_id.to_owned();
    tokio::task::spawn_blocking(move || {
        d.jobs
            .jobs_of(WORKFLOW_KIND)
            .ok()
            .and_then(|rows| rows.into_iter().find(|(j, _)| j.id == jid))
            .is_some_and(|(j, _)| j.state.is_terminal())
    })
    .await
    .unwrap_or(false)
}

// ---------------------------------------------------------------------------
// Input validation & allowlist enforcement (INV-4)
// ---------------------------------------------------------------------------

#[derive(Debug, PartialEq, Eq)]
struct ValidatedJobInput {
    workflow: String,
    version: String,
    input_json: String,
    expected_drive: Option<String>,
}

fn validate_job_input(
    job: &Job,
    domain: &DomainConfig,
) -> Result<ValidatedJobInput, (&'static str, &'static str)> {
    if job.input_blob.is_some() {
        return Err((ERR_INVALID_INPUT, "workflow jobs do not accept input blobs"));
    }
    let Some(raw) = &job.input else {
        return Err((ERR_INVALID_INPUT, "workflow job is missing input"));
    };
    let canonical_bytes = canonical(raw).map_err(|_| {
        (
            ERR_INVALID_INPUT,
            "workflow job input could not be canonicalized",
        )
    })?;
    if canonical_bytes.len() > INLINE_MAX_BYTES {
        return Err((ERR_INVALID_INPUT, "workflow job input exceeds 16 KiB"));
    }
    let Some(root) = raw.as_object() else {
        return Err((
            ERR_INVALID_INPUT,
            "workflow job input must be a JSON object",
        ));
    };
    for key in root.keys() {
        if key != "refs" && key != "params" {
            return Err((ERR_INVALID_INPUT, "unexpected top-level key in job input"));
        }
    }
    if let Some(refs) = root.get("refs") {
        if refs.as_array().is_none_or(|a| !a.is_empty()) {
            return Err((ERR_INVALID_INPUT, "workflow jobs must not carry references"));
        }
    }
    let Some(params) = root.get("params").and_then(Value::as_object) else {
        return Err((
            ERR_INVALID_INPUT,
            "workflow job input is missing params object",
        ));
    };
    for key in params.keys() {
        if key != "workflow" && key != "version" && key != "input" {
            return Err((
                ERR_INVALID_INPUT,
                "workflow job params may only name workflow, version, and input",
            ));
        }
    }
    let Some(workflow) = params.get("workflow").and_then(Value::as_str) else {
        return Err((ERR_INVALID_INPUT, "workflow name must be a string"));
    };
    let Some(version) = params.get("version").and_then(Value::as_str) else {
        return Err((ERR_INVALID_INPUT, "workflow version must be a string"));
    };
    if !is_safe_workflow_name(workflow)
        || !is_safe_version(version)
        || !domain.is_allowed(workflow, version)
    {
        return Err((
            ERR_UNKNOWN_WORKFLOW,
            "workflow or version is not on this domain's allowlist",
        ));
    }
    let mut payload_map = match params.get("input") {
        None => Map::new(),
        Some(Value::Object(obj)) => obj.clone(),
        Some(_) => {
            return Err((
                ERR_INVALID_INPUT,
                "workflow params.input must be a plain JSON object",
            ));
        }
    };
    if payload_map.contains_key("keeper") {
        return Err((
            ERR_INVALID_INPUT,
            "workflow params.input must not contain reserved key \"keeper\"",
        ));
    }
    let person_json = serde_json::to_string(&Value::Object(payload_map.clone())).map_err(|_| {
        (
            ERR_INVALID_INPUT,
            "workflow params.input could not be encoded",
        )
    })?;
    if person_json.len() > INLINE_MAX_BYTES {
        return Err((ERR_INVALID_INPUT, "workflow params.input exceeds 16 KiB"));
    }
    let expected_drive = payload_map
        .get("drive")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    // Stamp the claimed domain and job id after validating the person's 16 KiB
    // input so the workflow knows for sure which domain its job came from.
    payload_map.insert(
        "keeper".to_owned(),
        json!({
            "domain": domain.name,
            "job_id": job.id,
        }),
    );
    let input_json = serde_json::to_string(&Value::Object(payload_map)).map_err(|_| {
        (
            ERR_INVALID_INPUT,
            "workflow params.input could not be encoded",
        )
    })?;
    Ok(ValidatedJobInput {
        workflow: workflow.to_owned(),
        version: version.to_owned(),
        input_json,
        expected_drive,
    })
}

fn is_safe_identifier(text: &str, max_bytes: usize) -> bool {
    if text.is_empty() || text.len() > max_bytes || text.contains("..") {
        return false;
    }
    let bytes = text.as_bytes();
    if !(bytes[0].is_ascii_lowercase() || bytes[0].is_ascii_digit()) {
        return false;
    }
    bytes
        .iter()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'_' | b'.'))
}

fn is_safe_workflow_name(name: &str) -> bool {
    is_safe_identifier(name, 128)
}

fn is_safe_version(version: &str) -> bool {
    is_safe_identifier(version, 64)
}

fn is_token_string(value: &str, max_bytes: usize) -> bool {
    !value.is_empty()
        && value.trim() == value
        && !has_control_char(value)
        && value.len() <= max_bytes
}

fn is_safe_link(value: &str) -> bool {
    !value.is_empty()
        && value.trim() == value
        && !has_control_char(value)
        && (value.starts_with('/')
            || value.starts_with("https://")
            || value.starts_with("http://")
            || value.starts_with("keeper://"))
}

fn is_printable_text(value: &str) -> bool {
    !value.contains('\0')
}

// ---------------------------------------------------------------------------
// Note & Result builders (matching keeper-hq/docs/jobs.md & policy.ts)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct NoteQuestion {
    id: String,
    prompt: String,
    url: Option<String>,
}

fn build_note(
    state: &str,
    step: &str,
    run_id: Option<&str>,
    url: Option<&str>,
    question: Option<&NoteQuestion>,
) -> String {
    let clean_run_id = run_id.filter(|id| is_token_string(id, 128));
    let clean_url = url.filter(|u| is_safe_link(u));
    let clean_question = if state == "waiting" {
        question.filter(|q| is_token_string(&q.id, 128))
    } else {
        None
    };

    let serialize = |step_text: &str, q_prompt: Option<&str>| -> String {
        let mut obj = Map::new();
        obj.insert("state".to_owned(), Value::String(state.to_owned()));
        obj.insert("step".to_owned(), Value::String(step_text.to_owned()));
        if let Some(rid) = clean_run_id {
            obj.insert("run_id".to_owned(), Value::String(rid.to_owned()));
        }
        if let Some(u) = clean_url {
            obj.insert("url".to_owned(), Value::String(u.to_owned()));
        }
        if let (Some(q), Some(prompt)) = (clean_question, q_prompt) {
            let mut qobj = Map::new();
            qobj.insert("id".to_owned(), Value::String(q.id.clone()));
            qobj.insert("prompt".to_owned(), Value::String(prompt.to_owned()));
            if let Some(qu) = q.url.as_deref().filter(|u| is_safe_link(u)) {
                qobj.insert("url".to_owned(), Value::String(qu.to_owned()));
            }
            obj.insert("question".to_owned(), Value::Object(qobj));
        }
        serde_json::to_string(&Value::Object(obj))
            .unwrap_or_else(|_| format!(r#"{{"state":"{state}","step":"Running"}}"#))
    };

    let mut step_text = sanitize_single_line(step, 256, "Running");
    let mut prompt_text = clean_question.map(|q| {
        let cleaned = q.prompt.replace('\0', "").trim().to_owned();
        if cleaned.is_empty() {
            "Action needed".to_owned()
        } else {
            cleaned
        }
    });

    let mut encoded = serialize(&step_text, prompt_text.as_deref());
    if encoded.len() <= NOTE_MAX_BYTES {
        return encoded;
    }

    // First shrink question.prompt to fit within 1,024 UTF-8 bytes.
    if let Some(ref mut prompt) = prompt_text {
        let mut budget = prompt.len().min(NOTE_MAX_BYTES);
        while encoded.len() > NOTE_MAX_BYTES && budget > 16 {
            let excess = encoded.len() - NOTE_MAX_BYTES;
            budget = budget.saturating_sub(excess.max(8));
            *prompt = truncate_utf8(prompt, budget.max(16));
            encoded = serialize(&step_text, Some(prompt.as_str()));
        }
    }
    if encoded.len() <= NOTE_MAX_BYTES {
        return encoded;
    }

    // Next shrink step if needed.
    let mut step_budget = step_text.len().min(128);
    while encoded.len() > NOTE_MAX_BYTES && step_budget > 8 {
        step_budget = step_budget.saturating_sub(16).max(8);
        step_text = sanitize_single_line(&step_text, step_budget, "Running");
        encoded = serialize(&step_text, prompt_text.as_deref());
    }
    if encoded.len() <= NOTE_MAX_BYTES {
        return encoded;
    }

    // Last resort: drop optional question to guarantee <= 1,024 bytes.
    serialize(&sanitize_single_line(&step_text, 64, "Running"), None)
}

fn extract_run_id_from_note(note: Option<&str>) -> Option<String> {
    let parsed: Value = serde_json::from_str(note?).ok()?;
    let rid = parsed.get("run_id")?.as_str()?;
    is_token_string(rid, 128).then(|| rid.to_owned())
}

fn note_is_starting(note: Option<&str>) -> bool {
    let Some(raw) = note else {
        return false;
    };
    let Ok(parsed) = serde_json::from_str::<Value>(raw) else {
        return false;
    };
    parsed.get("state").and_then(Value::as_str) == Some("starting")
}

fn make_run_url(prefix: Option<&str>, run_id: &str) -> Option<String> {
    let prefix = prefix?;
    let candidate = format!("{prefix}/{}", encode_url_component(run_id));
    is_safe_link(&candidate).then_some(candidate)
}

fn make_question_url(run_url: Option<&str>, question_id: &str) -> Option<String> {
    let base = run_url?;
    let candidate = format!("{base}?question={}", encode_url_component(question_id));
    is_safe_link(&candidate).then_some(candidate)
}

fn encode_url_component(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for byte in raw.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

fn current_step_label(view: &T3RunView, fallback: &str) -> String {
    if let Some(step) = view.steps.iter().rev().find(|s| s.status == "running") {
        let base = step.detail.as_deref().unwrap_or(&step.name);
        return sanitize_single_line(base, 256, fallback);
    }
    if let Some(detail) = view.run.detail.as_deref().filter(|d| !d.trim().is_empty()) {
        return sanitize_single_line(detail, 256, fallback);
    }
    if let Some(step) = view.steps.last() {
        return sanitize_single_line(&step.name, 256, fallback);
    }
    sanitize_single_line(fallback, 256, "Running")
}

fn paused_step_label(view: &T3RunView) -> String {
    if view.run.retired {
        return "Paused: workflow version retired".to_owned();
    }
    if let Some(detail) = view.run.detail.as_deref().filter(|d| !d.trim().is_empty()) {
        return sanitize_single_line(&format!("Paused: {detail}"), 256, "Paused");
    }
    "Paused".to_owned()
}

fn build_result(
    view: &T3RunView,
    workflow: &str,
    version: &str,
    run_id: &str,
    run_url: Option<&str>,
    cancelled: bool,
) -> Value {
    build_result_with_proposals(
        view, workflow, version, run_id, run_url, cancelled, None, false,
    )
}

#[allow(clippy::too_many_arguments)]
fn build_result_with_proposals(
    view: &T3RunView,
    workflow: &str,
    version: &str,
    run_id: &str,
    run_url: Option<&str>,
    cancelled: bool,
    proposer_outcome: Option<&ProposalBatchOutcome>,
    ignored_suggestions: bool,
) -> Value {
    let raw_result = view.run.result.as_ref().and_then(Value::as_object);
    let proposer_partial = proposer_outcome.is_some_and(|o| o.stop.is_some() || o.dropped > 0);
    let state = if cancelled {
        "cancelled"
    } else if proposer_partial
        || raw_result
            .and_then(|o| o.get("state"))
            .and_then(Value::as_str)
            == Some("partial")
    {
        "partial"
    } else {
        "completed"
    };

    let mut links: Vec<Value> = Vec::new();
    let mut seen_hrefs: HashSet<String> = HashSet::new();
    if let Some(href) = run_url.filter(|u| is_safe_link(u)) {
        seen_hrefs.insert(href.to_owned());
        links.push(json!({
            "label": "Workflow run",
            "href": href,
            "kind": "run",
        }));
    }
    if let Some(arr) = raw_result
        .and_then(|o| o.get("links"))
        .and_then(Value::as_array)
    {
        for item in arr {
            let Some(obj) = item.as_object() else {
                continue;
            };
            let Some(label) = obj.get("label").and_then(Value::as_str) else {
                continue;
            };
            let Some(href) = obj.get("href").and_then(Value::as_str) else {
                continue;
            };
            let label = sanitize_single_line(label, 128, "");
            if label.is_empty() || !is_safe_link(href) || !seen_hrefs.insert(href.to_owned()) {
                continue;
            }
            let mut entry = Map::new();
            entry.insert("label".to_owned(), Value::String(label));
            entry.insert("href".to_owned(), Value::String(href.to_owned()));
            if let Some(kind) = obj.get("kind").and_then(Value::as_str) {
                if matches!(kind, "run" | "thread" | "node" | "file" | "external") {
                    entry.insert("kind".to_owned(), Value::String(kind.to_owned()));
                }
            }
            links.push(Value::Object(entry));
        }
    }

    let mut proposals: Vec<Value> = Vec::new();
    let mut seen_proposals: HashSet<(String, String)> = HashSet::new();
    if let Some(batch) = proposer_outcome {
        for p in &batch.made {
            if !is_token_string(&p.id, 128)
                || !seen_proposals.insert((p.kind.to_owned(), p.id.clone()))
            {
                continue;
            }
            let mut entry = Map::new();
            entry.insert("id".to_owned(), Value::String(p.id.clone()));
            entry.insert("kind".to_owned(), Value::String(p.kind.to_owned()));
            let cleaned = p.summary.replace('\0', "");
            if !cleaned.is_empty() && is_printable_text(&cleaned) {
                entry.insert(
                    "summary".to_owned(),
                    Value::String(truncate_utf8(&cleaned, 512)),
                );
            }
            proposals.push(Value::Object(entry));
        }
    } else if let Some(arr) = raw_result
        .and_then(|o| o.get("proposals"))
        .and_then(Value::as_array)
    {
        for item in arr {
            let Some(obj) = item.as_object() else {
                continue;
            };
            let Some(id) = obj.get("id").and_then(Value::as_str) else {
                continue;
            };
            let Some(kind) = obj.get("kind").and_then(Value::as_str) else {
                continue;
            };
            if !is_token_string(id, 128)
                || !matches!(kind, "graph" | "file")
                || !seen_proposals.insert((kind.to_owned(), id.to_owned()))
            {
                continue;
            }
            let mut entry = Map::new();
            entry.insert("id".to_owned(), Value::String(id.to_owned()));
            entry.insert("kind".to_owned(), Value::String(kind.to_owned()));
            if let Some(summary) = obj.get("summary").and_then(Value::as_str) {
                let cleaned = summary.replace('\0', "");
                if is_printable_text(&cleaned) {
                    entry.insert(
                        "summary".to_owned(),
                        Value::String(truncate_utf8(&cleaned, 512)),
                    );
                }
            }
            proposals.push(Value::Object(entry));
        }
    }

    let base_summary = raw_result
        .and_then(|o| o.get("summary"))
        .and_then(Value::as_str)
        .map(|s| s.replace('\0', ""))
        .or_else(|| {
            view.run
                .detail
                .as_deref()
                .filter(|d| !d.trim().is_empty())
                .map(|d| d.replace('\0', ""))
        });
    let extra_note = proposer_outcome.and_then(format_outcome_note).or_else(|| {
        ignored_suggestions
            .then(|| "Suggestions ignored (may_suggest is off for this workflow).".to_owned())
    });
    let mut summary = match (base_summary, extra_note) {
        (Some(base), Some(note)) if !base.trim().is_empty() => Some(format!("{base} {note}")),
        (_, Some(note)) => Some(note),
        (base, None) => base,
    };

    let build = |links: &[Value], proposals: &[Value], summary: Option<&str>| -> Value {
        let mut obj = Map::new();
        obj.insert("state".to_owned(), Value::String(state.to_owned()));
        obj.insert("links".to_owned(), Value::Array(links.to_vec()));
        obj.insert("proposals".to_owned(), Value::Array(proposals.to_vec()));
        if is_token_string(workflow, 128) {
            obj.insert("workflow".to_owned(), Value::String(workflow.to_owned()));
        }
        if is_token_string(version, 64) {
            obj.insert("version".to_owned(), Value::String(version.to_owned()));
        }
        if is_token_string(run_id, 128) {
            obj.insert("run_id".to_owned(), Value::String(run_id.to_owned()));
        }
        if let Some(s) = summary.filter(|s| !s.is_empty() && is_printable_text(s)) {
            obj.insert("summary".to_owned(), Value::String(s.to_owned()));
        }
        Value::Object(obj)
    };

    let mut value = build(&links, &proposals, summary.as_deref());
    let fits = |v: &Value| canonical(v).is_ok_and(|b| b.len() <= INLINE_MAX_BYTES);
    if fits(&value) {
        return value;
    }

    // Trim summary first, then drop trailing links/proposals so we never exceed 16 KiB.
    if let Some(ref mut s) = summary {
        *s = truncate_utf8(s, 512);
        value = build(&links, &proposals, Some(s.as_str()));
    }
    while !fits(&value) && proposals.len() > 1 {
        proposals.pop();
        value = build(&links, &proposals, summary.as_deref());
    }
    while !fits(&value) && links.len() > 1 {
        links.pop();
        value = build(&links, &proposals, summary.as_deref());
    }
    if !fits(&value) {
        value = build(&[], &[], None);
    }
    value
}

// ---------------------------------------------------------------------------
// T3 CLI client (execv argument vector only, never a shell)
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
struct T3RunView {
    run: T3Run,
    #[serde(default)]
    steps: Vec<T3Step>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct T3Run {
    run_id: String,
    workflow: String,
    version: u64,
    status: String,
    #[serde(default)]
    detail: Option<String>,
    #[serde(default)]
    result: Option<Value>,
    #[serde(default)]
    retired: bool,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct T3Step {
    name: String,
    status: String,
    #[serde(default)]
    detail: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct T3Question {
    run_id: String,
    name: String,
    #[serde(default)]
    request: Value,
}

#[derive(Debug)]
enum T3Error {
    UnknownWorkflow,
    InvalidInput,
    RunNotFound,
    Transient(String),
    Failed,
}

async fn run_t3(config: &RunnerConfig, args: &[String]) -> Result<String, T3Error> {
    let mut cmd = TokioCommand::new(&config.t3);
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);
    // Never leak runner tokens or 1Password service account tokens into t3.
    for var in ALWAYS_STRIPPED_ENV_VARS {
        cmd.env_remove(var);
    }
    for var in &config.secret_env_vars {
        cmd.env_remove(var);
    }
    let mut child = cmd
        .spawn()
        .map_err(|e| T3Error::Transient(format!("failed to spawn t3: {e}")))?;

    let mut stdout_pipe = child
        .stdout
        .take()
        .ok_or_else(|| T3Error::Transient("missing t3 stdout pipe".to_owned()))?;
    let mut stderr_pipe = child
        .stderr
        .take()
        .ok_or_else(|| T3Error::Transient("missing t3 stderr pipe".to_owned()))?;

    let read_out = async move {
        let mut buf = Vec::new();
        let mut limited = (&mut stdout_pipe).take(MAX_CHILD_OUTPUT_BYTES);
        let _ = limited.read_to_end(&mut buf).await;
        buf
    };
    let read_err = async move {
        let mut buf = Vec::new();
        let mut limited = (&mut stderr_pipe).take(MAX_CHILD_OUTPUT_BYTES);
        let _ = limited.read_to_end(&mut buf).await;
        buf
    };

    let output = tokio::time::timeout(config.t3_timeout, async {
        let (stdout, stderr, status) = tokio::join!(read_out, read_err, child.wait());
        (stdout, stderr, status)
    })
    .await
    .map_err(|_| T3Error::Transient("t3 command timed out".to_owned()))?;

    let (stdout_bytes, stderr_bytes, status_res) = output;
    let status =
        status_res.map_err(|e| T3Error::Transient(format!("failed waiting on t3: {e}")))?;
    let stdout = String::from_utf8_lossy(&stdout_bytes).into_owned();
    let stderr = String::from_utf8_lossy(&stderr_bytes).into_owned();

    if status.success() {
        return Ok(stdout);
    }

    Err(classify_t3_error(&stderr, &stdout, status.code()))
}

fn classify_t3_error(stderr: &str, stdout: &str, code: Option<i32>) -> T3Error {
    let combined = if stderr.trim().is_empty() {
        stdout
    } else {
        stderr
    };
    let lower = combined.to_ascii_lowercase();
    if lower.contains("no workflow named")
        || (lower.contains("of workflow") && lower.contains("not registered"))
    {
        return T3Error::UnknownWorkflow;
    }
    if lower.contains("was not found") && lower.contains("workflow run") {
        return T3Error::RunNotFound;
    }
    if lower.contains("is not valid json") || lower.contains("server refused the arguments") {
        return T3Error::InvalidInput;
    }
    if code.is_none()
        || lower.contains("no running t3")
        || lower.contains("could not reach")
        || lower.contains("connection refused")
        || lower.contains("econnrefused")
        || lower.contains("econnreset")
        || lower.contains("timed out")
        || lower.contains("temporarily unavailable")
        || lower.contains("unavailable")
    {
        return T3Error::Transient(sanitize_single_line(combined, 200, "t3 unavailable"));
    }
    T3Error::Failed
}

fn push_base_dir(args: &mut Vec<String>, config: &RunnerConfig) {
    if let Some(dir) = &config.t3_base_dir {
        args.push("--base-dir".to_owned());
        args.push(dir.to_string_lossy().into_owned());
    }
}

async fn t3_start(
    config: &RunnerConfig,
    workflow: &str,
    job_id: &str,
    input_json: &str,
) -> Result<T3RunView, T3Error> {
    let mut args = vec![
        "workflow".to_owned(),
        "start".to_owned(),
        workflow.to_owned(),
        "--key".to_owned(),
        job_id.to_owned(),
        "--input".to_owned(),
        input_json.to_owned(),
        "--json".to_owned(),
    ];
    push_base_dir(&mut args, config);
    let stdout = run_t3(config, &args).await?;
    serde_json::from_str::<T3RunView>(&stdout)
        .map_err(|_| T3Error::Transient("unreadable JSON from t3 workflow start".to_owned()))
}

async fn t3_show(config: &RunnerConfig, run_id: &str) -> Result<T3RunView, T3Error> {
    let mut args = vec![
        "workflow".to_owned(),
        "show".to_owned(),
        run_id.to_owned(),
        "--json".to_owned(),
    ];
    push_base_dir(&mut args, config);
    let stdout = run_t3(config, &args).await?;
    serde_json::from_str::<T3RunView>(&stdout)
        .map_err(|_| T3Error::Transient("unreadable JSON from t3 workflow show".to_owned()))
}

async fn t3_cancel(config: &RunnerConfig, run_id: &str) -> Result<(), T3Error> {
    let mut args = vec![
        "workflow".to_owned(),
        "cancel".to_owned(),
        run_id.to_owned(),
        "--reason".to_owned(),
        "cancelled by keeper job".to_owned(),
        "--json".to_owned(),
    ];
    push_base_dir(&mut args, config);
    let _ = run_t3(config, &args).await?;
    Ok(())
}

async fn fetch_question_for_run(
    config: &RunnerConfig,
    run_id: &str,
    run_url: Option<&str>,
) -> Option<NoteQuestion> {
    let mut args = vec![
        "workflow".to_owned(),
        "questions".to_owned(),
        "--json".to_owned(),
    ];
    push_base_dir(&mut args, config);
    let stdout = run_t3(config, &args).await.ok()?;
    let questions: Vec<T3Question> = serde_json::from_str(&stdout).ok()?;
    let q = questions.into_iter().find(|q| q.run_id == run_id)?;
    let prompt = extract_question_prompt(&q.request, &q.name);
    let url = make_question_url(run_url, &q.name);
    Some(NoteQuestion {
        id: q.name,
        prompt,
        url,
    })
}

fn extract_question_prompt(request: &Value, fallback: &str) -> String {
    if let Some(obj) = request.as_object() {
        for key in ["prompt", "title", "message", "question", "text"] {
            if let Some(s) = obj.get(key).and_then(Value::as_str) {
                let cleaned = s.replace('\0', "").trim().to_owned();
                if !cleaned.is_empty() {
                    return cleaned;
                }
            }
        }
    }
    if let Some(s) = request.as_str() {
        let cleaned = s.replace('\0', "").trim().to_owned();
        if !cleaned.is_empty() {
            return cleaned;
        }
    }
    fallback.to_owned()
}

fn write_health(path: &Path, domains: &[String], active: usize) {
    let snapshot = HealthSnapshot {
        ok: true,
        pid: std::process::id(),
        updated_at_ms: now_ms(),
        domains: domains.to_vec(),
        active,
    };
    let _ = write_json_atomic(path, &snapshot, 0o644);
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used)]
mod tests {
    use super::*;

    fn sample_domain(allow: &[(&str, &[&str])]) -> DomainConfig {
        let mut allowlist = BTreeMap::new();
        for (wf, versions) in allow {
            allowlist.insert(
                (*wf).to_owned(),
                versions.iter().map(|v| (*v).to_owned()).collect(),
            );
        }
        DomainConfig {
            name: "alpha".to_owned(),
            url: "http://127.0.0.1:1".to_owned(),
            actor: "workflow-alpha".to_owned(),
            client: "workflow-alpha.runner".to_owned(),
            token: "secret-token".to_owned(),
            allowlist,
            suggest_allowlist: BTreeMap::new(),
            proposer: None,
        }
    }

    fn job_with_input(input: Option<Value>) -> Job {
        Job {
            id: "01J00000000000000000000001".to_owned(),
            domain: "alpha".to_owned(),
            page_key: "alpha/open".to_owned(),
            kind: WORKFLOW_KIND.to_owned(),
            state: JobState::Claimed,
            input,
            input_blob: None,
            input_digest: "sha256:0000".to_owned(),
            plan_blob: None,
            plan_attempt_id: None,
            result: None,
            result_blob: None,
            effects: None,
            note: None,
            error_code: None,
            error_sentence: None,
            runs_on: RunsOn::Node(WORKFLOW_CAPABILITY.to_owned()),
            attempt: 1,
            max_attempts: 3,
            not_before_ms: 0,
            cancel_requested_at_ms: None,
            submitter_actor: "editor".to_owned(),
            submitter_client: "laptop".to_owned(),
            submitter_context: None,
            submitted_at_ms: 1,
            updated_at_ms: 1,
            ended_at_ms: None,
            revision: 1,
            author_actor: "editor".to_owned(),
            author_client: "laptop".to_owned(),
        }
    }

    #[test]
    fn empty_allowlist_refuses_all_workflows_as_unknown() {
        let domain = sample_domain(&[]);
        let job = job_with_input(Some(json!({
            "refs": [],
            "params": { "workflow": "inbox-triage", "version": "1", "input": {} }
        })));
        assert_eq!(
            validate_job_input(&job, &domain).unwrap_err().0,
            ERR_UNKNOWN_WORKFLOW
        );
    }

    #[test]
    fn hostile_workflow_names_and_unlisted_versions_are_refused() {
        let domain = sample_domain(&[("inbox-triage", &["1"])]);
        for bad_name in [
            "../etc/passwd",
            "/bin/sh",
            "--help",
            "-v",
            "inbox\ntriage",
            "inbox\"triage",
            "inbox triage",
            "other-workflow",
            "inbox..triage",
        ] {
            let job = job_with_input(Some(json!({
                "refs": [],
                "params": { "workflow": bad_name, "version": "1", "input": {} }
            })));
            assert_eq!(
                validate_job_input(&job, &domain).unwrap_err().0,
                ERR_UNKNOWN_WORKFLOW,
                "name={bad_name:?}"
            );
        }
        // Wrong version of allowlisted workflow is refused.
        let wrong_ver = job_with_input(Some(json!({
            "refs": [],
            "params": { "workflow": "inbox-triage", "version": "2", "input": {} }
        })));
        assert_eq!(
            validate_job_input(&wrong_ver, &domain).unwrap_err().0,
            ERR_UNKNOWN_WORKFLOW
        );
    }

    #[test]
    fn forbidden_params_refs_and_oversized_inputs_are_refused() {
        let domain = sample_domain(&[("inbox-triage", &["1"])]);
        for extra_key in ["command", "file", "model", "tool", "permission"] {
            let mut params = Map::new();
            params.insert("workflow".to_owned(), json!("inbox-triage"));
            params.insert("version".to_owned(), json!("1"));
            params.insert(extra_key.to_owned(), json!("evil"));
            let job = job_with_input(Some(json!({ "refs": [], "params": params })));
            assert_eq!(
                validate_job_input(&job, &domain).unwrap_err().0,
                ERR_INVALID_INPUT,
                "extra_key={extra_key}"
            );
        }
        let with_ref = job_with_input(Some(json!({
            "refs": [{"type": "row", "table": "sessions", "id": "s1"}],
            "params": { "workflow": "inbox-triage", "version": "1" }
        })));
        assert_eq!(
            validate_job_input(&with_ref, &domain).unwrap_err().0,
            ERR_INVALID_INPUT
        );
        let huge = job_with_input(Some(json!({
            "refs": [],
            "params": {
                "workflow": "inbox-triage",
                "version": "1",
                "input": { "pad": "a".repeat(16_385) }
            }
        })));
        assert_eq!(
            validate_job_input(&huge, &domain).unwrap_err().0,
            ERR_INVALID_INPUT
        );
    }

    #[test]
    fn stamps_claimed_domain_and_job_id_and_leaves_caller_keys_unchanged() {
        let domain = sample_domain(&[("inbox-triage", &["1"])]);
        let job = job_with_input(Some(json!({
            "refs": [],
            "params": {
                "workflow": "inbox-triage",
                "version": "1",
                "input": {
                    "target": "notes/inbox",
                    "dry_run": true,
                    "limit": 5
                }
            }
        })));
        let validated = validate_job_input(&job, &domain).expect("valid input accepted");
        let decoded: Value = serde_json::from_str(&validated.input_json).unwrap();
        assert_eq!(
            decoded["keeper"],
            json!({
                "domain": domain.name,
                "job_id": job.id,
            })
        );
        // All caller keys stay unchanged; no extra keys beyond the stamp.
        assert_eq!(decoded["target"], "notes/inbox");
        assert_eq!(decoded["dry_run"], true);
        assert_eq!(decoded["limit"], 5);
        assert_eq!(decoded.as_object().unwrap().len(), 4);

        // Empty/omitted params.input still gets stamped.
        let omitted = job_with_input(Some(json!({
            "refs": [],
            "params": { "workflow": "inbox-triage", "version": "1" }
        })));
        let validated_omitted =
            validate_job_input(&omitted, &domain).expect("omitted input accepted");
        let decoded_omitted: Value = serde_json::from_str(&validated_omitted.input_json).unwrap();
        assert_eq!(
            decoded_omitted,
            json!({
                "keeper": {
                    "domain": domain.name,
                    "job_id": omitted.id,
                }
            })
        );

        // The 16 KiB bound applies to the person's input; the keeper stamp comes on top.
        let envelope_overhead = canonical(&json!({
            "refs": [],
            "params": { "workflow": "inbox-triage", "version": "1", "input": { "p": "" } }
        }))
        .unwrap()
        .len();
        let max_pad = INLINE_MAX_BYTES - envelope_overhead;
        let at_limit = job_with_input(Some(json!({
            "refs": [],
            "params": {
                "workflow": "inbox-triage",
                "version": "1",
                "input": { "p": "a".repeat(max_pad) }
            }
        })));
        let validated_limit =
            validate_job_input(&at_limit, &domain).expect("16 KiB person input + stamp accepted");
        assert!(validated_limit.input_json.len() <= INLINE_MAX_BYTES + 256);
        let decoded_limit: Value = serde_json::from_str(&validated_limit.input_json).unwrap();
        assert_eq!(decoded_limit["p"].as_str().unwrap().len(), max_pad);
        assert_eq!(decoded_limit["keeper"]["domain"], domain.name);
        assert_eq!(decoded_limit["keeper"]["job_id"], at_limit.id);
    }

    #[test]
    fn refuses_job_input_containing_reserved_keeper_key() {
        let domain = sample_domain(&[("inbox-triage", &["1"])]);
        for bad_keeper in [
            json!({ "domain": "other-domain", "job_id": "forged" }),
            json!(null),
            json!("spoof"),
        ] {
            let job = job_with_input(Some(json!({
                "refs": [],
                "params": {
                    "workflow": "inbox-triage",
                    "version": "1",
                    "input": { "keeper": bad_keeper, "ok": 1 }
                }
            })));
            let err = validate_job_input(&job, &domain).unwrap_err();
            assert_eq!(err.0, ERR_INVALID_INPUT);
        }
    }

    #[test]
    fn hostile_characters_in_input_values_pass_as_inert_json_data() {
        let domain = sample_domain(&[("inbox-triage", &["1"])]);
        let job = job_with_input(Some(json!({
            "refs": [],
            "params": {
                "workflow": "inbox-triage",
                "version": "1",
                "input": {
                    "path": "../../etc/passwd",
                    "flag": "--model=evil --base-dir=/tmp",
                    "shell": "$(id) `uname` 'single' \"double\"\nline2"
                }
            }
        })));
        let validated = validate_job_input(&job, &domain).expect("inert data accepted");
        assert_eq!(validated.workflow, "inbox-triage");
        assert_eq!(validated.version, "1");
        assert!(validated.input_json.starts_with('{'));
        let decoded: Value = serde_json::from_str(&validated.input_json).unwrap();
        assert_eq!(decoded["path"], "../../etc/passwd");
        assert_eq!(decoded["flag"], "--model=evil --base-dir=/tmp");
    }

    #[test]
    fn build_note_bounds_length_and_sanitizes_fields() {
        let q = NoteQuestion {
            id: "q_01".to_owned(),
            prompt: "Move invoice.pdf?\n".repeat(200),
            url: Some("/linked/t3/runner/wf_01?question=q_01".to_owned()),
        };
        let note = build_note(
            "waiting",
            "Step 1\nwith\tcontrol\x07chars",
            Some("wf_01"),
            Some("/linked/t3/runner/wf_01"),
            Some(&q),
        );
        assert!(note.len() <= NOTE_MAX_BYTES, "len={}", note.len());
        let parsed: Value = serde_json::from_str(&note).unwrap();
        assert_eq!(parsed["state"], "waiting");
        assert!(!parsed["step"].as_str().unwrap().contains('\n'));
        assert!(!parsed["step"].as_str().unwrap().contains('\x07'));
        assert_eq!(parsed["question"]["id"], "q_01");
        assert_eq!(
            parsed["question"]["url"],
            "/linked/t3/runner/wf_01?question=q_01"
        );

        // Unsafe URLs are dropped rather than sent to keeper-hq.
        let unsafe_note = build_note(
            "running",
            "Scan",
            Some("wf_01"),
            Some("javascript:alert(1)"),
            Some(&q),
        );
        let parsed_unsafe: Value = serde_json::from_str(&unsafe_note).unwrap();
        assert!(parsed_unsafe.get("url").is_none());
        assert!(parsed_unsafe.get("question").is_none());
    }

    #[test]
    fn build_result_filters_unsafe_links_and_bounds_size() {
        let view = T3RunView {
            run: T3Run {
                run_id: "wf_01".to_owned(),
                workflow: "inbox-triage".to_owned(),
                version: 1,
                status: "completed".to_owned(),
                detail: None,
                result: Some(json!({
                    "state": "completed",
                    "links": [
                        {"label": "Bad", "href": "javascript:alert(1)", "kind": "external"},
                        {"label": "Good", "href": "keeper://node/1", "kind": "node"}
                    ],
                    "proposals": [
                        {"id": "p_1", "kind": "graph", "summary": "Tag item"},
                        {"id": "p_2", "kind": "invalid", "summary": "Dropped"}
                    ],
                    "summary": "x".repeat(20_000)
                })),
                retired: false,
            },
            steps: vec![],
        };
        let result = build_result(
            &view,
            "inbox-triage",
            "1",
            "wf_01",
            Some("/linked/t3/runner/wf_01"),
            false,
        );
        let bytes = canonical(&result).unwrap();
        assert!(bytes.len() <= INLINE_MAX_BYTES, "len={}", bytes.len());
        assert_eq!(result["state"], "completed");
        assert_eq!(result["links"].as_array().unwrap().len(), 2);
        assert_eq!(result["proposals"].as_array().unwrap().len(), 1);
        assert_eq!(result["proposals"][0]["id"], "p_1");
    }

    #[test]
    fn check_run_match_verifies_workflow_and_version() {
        let validated = ValidatedJobInput {
            workflow: "inbox-triage".to_owned(),
            version: "1".to_owned(),
            input_json: "{}".to_owned(),
            expected_drive: None,
        };
        let mk = |wf: &str, version: u64| T3RunView {
            run: T3Run {
                run_id: "wf_01".to_owned(),
                workflow: wf.to_owned(),
                version,
                status: "running".to_owned(),
                detail: None,
                result: None,
                retired: false,
            },
            steps: vec![],
        };
        assert!(matches!(
            check_run_match(&mk("inbox-triage", 1), &validated),
            RunMatch::Matches
        ));
        assert!(matches!(
            check_run_match(&mk("inbox-triage", 2), &validated),
            RunMatch::WrongVersion { actual: 2 }
        ));
        assert!(matches!(
            check_run_match(&mk("other-workflow", 1), &validated),
            RunMatch::WrongWorkflow
        ));
        assert!(note_is_starting(Some(
            r#"{"state":"starting","step":"Starting workflow"}"#
        )));
        assert!(!note_is_starting(Some(
            r#"{"state":"running","step":"x","run_id":"wf_01"}"#
        )));
        assert!(!note_is_starting(None));
    }

    #[test]
    fn load_config_validates_proposer_and_may_suggest_bounds() {
        let dir = tempfile::tempdir().unwrap();
        let tok_wf = dir.path().join("wf.tok");
        let tok_prop = dir.path().join("prop.tok");
        std::fs::write(&tok_wf, "wf-secret\n").unwrap();
        std::fs::write(&tok_prop, "prop-secret\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&tok_wf, std::fs::Permissions::from_mode(0o600)).unwrap();
            std::fs::set_permissions(&tok_prop, std::fs::Permissions::from_mode(0o600)).unwrap();
        }

        let write_cfg = |name: &str, body: &str| {
            let p = dir.path().join(name);
            std::fs::write(&p, body).unwrap();
            p
        };

        // 1. Default: may_suggest omitted -> false; proposer omitted -> None.
        let p1 = write_cfg(
            "c1.toml",
            &format!(
                r#"
version = 1
t3 = "t3"
[[domain]]
name = "alpha"
url = "http://127.0.0.1:1"
actor = "tool:wf"
client = "tool:wf:1"
token_file = "{}"
[[domain.allow]]
workflow = "inbox-triage"
versions = ["1"]
"#,
                tok_wf.display()
            ),
        );
        let cfg1 = load_config(&p1).unwrap();
        assert!(!cfg1.domains[0].may_suggest("inbox-triage", "1"));
        assert!(cfg1.domains[0].proposer.is_none());

        // 2. may_suggest = true without [domain.proposer] is rejected.
        let p2 = write_cfg(
            "c2.toml",
            &format!(
                r#"
version = 1
t3 = "t3"
[[domain]]
name = "alpha"
url = "http://127.0.0.1:1"
actor = "tool:wf"
client = "tool:wf:1"
token_file = "{}"
[[domain.allow]]
workflow = "inbox-triage"
versions = ["1"]
may_suggest = true
"#,
                tok_wf.display()
            ),
        );
        assert!(load_config(&p2).is_err());

        // 3. Valid [domain.proposer] with token_env records secret_env_vars and sorts reviewers.
        std::env::set_var("KEEPER_TEST_PROPOSER_TOK_55B", "env-prop-secret");
        let p3 = write_cfg(
            "c3.toml",
            &format!(
                r#"
version = 1
t3 = "t3"
[[domain]]
name = "alpha"
url = "http://127.0.0.1:1"
actor = "tool:wf"
client = "tool:wf:1"
token_file = "{}"
[domain.proposer]
actor = "tool:prop"
client = "tool:prop:1"
token_env = "KEEPER_TEST_PROPOSER_TOK_55B"
reviewers = ["bob", "alice"]
[[domain.allow]]
workflow = "inbox-triage"
versions = ["1"]
may_suggest = true
"#,
                tok_wf.display()
            ),
        );
        let cfg3 = load_config(&p3).unwrap();
        std::env::remove_var("KEEPER_TEST_PROPOSER_TOK_55B");
        assert!(cfg3.domains[0].may_suggest("inbox-triage", "1"));
        assert!(cfg3
            .secret_env_vars
            .iter()
            .any(|v| v == "KEEPER_TEST_PROPOSER_TOK_55B"));
        let prop = cfg3.domains[0].proposer.as_ref().unwrap();
        assert_eq!(prop.reviewers, vec!["alice".to_owned(), "bob".to_owned()]);
        // Debug formatting must never leak the token.
        assert!(!format!("{prop:?}").contains("env-prop-secret"));

        // 4. Same actor/client as workflow credential is rejected.
        let p4 = write_cfg(
            "c4.toml",
            &format!(
                r#"
version = 1
t3 = "t3"
[[domain]]
name = "alpha"
url = "http://127.0.0.1:1"
actor = "tool:wf"
client = "tool:wf:1"
token_file = "{}"
[domain.proposer]
actor = "tool:wf"
client = "tool:prop:1"
token_file = "{}"
reviewers = ["alice"]
[[domain.allow]]
workflow = "inbox-triage"
versions = ["1"]
may_suggest = true
"#,
                tok_wf.display(),
                tok_prop.display()
            ),
        );
        assert!(load_config(&p4).is_err());

        // 5. Empty or duplicate reviewers rejected.
        let p5 = write_cfg(
            "c5.toml",
            &format!(
                r#"
version = 1
t3 = "t3"
[[domain]]
name = "alpha"
url = "http://127.0.0.1:1"
actor = "tool:wf"
client = "tool:wf:1"
token_file = "{}"
[domain.proposer]
actor = "tool:prop"
client = "tool:prop:1"
token_file = "{}"
reviewers = ["alice", "alice"]
[[domain.allow]]
workflow = "inbox-triage"
versions = ["1"]
may_suggest = true
"#,
                tok_wf.display(),
                tok_prop.display()
            ),
        );
        assert!(load_config(&p5).is_err());
    }
}
