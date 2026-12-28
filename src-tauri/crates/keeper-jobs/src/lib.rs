//! The jobs module's client half (story 122.4): a domain's jobs, read from
//! its replica, as a person reads them, and `jobs.submit` / `jobs.cancel`
//! sent through a durable queue under KG1's request envelope.
//!
//! - **Reads answer from the replica alone.** [`Jobs::view`] never asks the
//!   server: a state change reaches the list with the sync round that brings
//!   its row (122.4-AC2). Offline it shows the last state held, as of the
//!   last time this device held the server's (`asOfMs`).
//! - **Only a domain the person holds.** A [`Jobs`] is opened per domain the
//!   accounts module says this device holds; [`held`] reads that list from
//!   discovery. Every row whose `domain` or `page_key` names another domain
//!   is dropped, so nothing listed names a domain the person is not in
//!   (DF/OQ-16, DF/OQ-18).
//! - **A command is pending until its receipt.** A submit or cancel is
//!   checked against the contract, written to the queue ([`queue`]) and then
//!   sent; it is shown `pending` until the server's answer, `accepted` once
//!   the receipt says so and until its row is here, and `refused` with the
//!   server's sentence. A command the server did not hear stays queued and
//!   is sent again under the same request id ([`Jobs::flush`]).
//! - **A worker's commands stand beside them.** A client that runs jobs claims,
//!   renews and ends them through [`worker`].
//! - **No kind is named here.** A kind reaches this crate only as data
//!   (122.1-AC4).
//!
//! An implementation (DF/AD-2): the jobs and accounts contracts and the
//! replica port only.

/// The jobs module of keeper's runtime (story 123.7), behind the `module` feature.
#[cfg(feature = "module")]
mod live;
#[cfg(feature = "module")]
pub mod module;
pub mod queue;
pub mod vm;
pub mod worker;

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock, Mutex, MutexGuard, PoisonError, Weak};

use keeper_accounts_api::discovery::Discovery;
use keeper_jobs_api::command::{check, Descriptor, JobInput};
use keeper_jobs_api::model::{Job, JobClaim, RunsOn};
use keeper_jobs_api::{page, Refusal, CONTRACT_VERSION, LIMITS};
use keeper_ports::{LinkState, ReplicaError, ReplicaState, Source, Unit};
use serde_json::{json, Map, Value};

use queue::{Entry, EntryState, Kept, Queue};
use vm::{Directory, DomainJobsVm, JobsFreshness, JobsVm};

/// The scope variable of a domain's jobs and claims.
pub const PAGE_VARIABLE: &str = "jobs_page";
/// The scope variable of a domain's capability declarations.
pub const NODES_VARIABLE: &str = "jobs_nodes";
/// The scope variable of a domain's directory (who ran a job, who submitted it).
pub const DIRECTORY_VARIABLE: &str = "dir";
/// The queue's file name, under the state directory a caller gives [`Jobs::new`].
pub const QUEUE_FILE: &str = "jobs-queue.json";
/// How long `as_of_ms` may lag before a current read writes it again.
const AS_OF_EVERY_MS: u64 = 30_000;
/// How long a refused or accepted command stays listed.
const SETTLED_KEPT_MS: u64 = 7 * 24 * 3600 * 1000;

/// A domain's `jobs` rows by id and its `job_claims` rows by job.
type DomainRows = (BTreeMap<String, Job>, BTreeMap<String, JobClaim>);

/// Why a jobs call did not do what it was asked.
#[derive(Debug, thiserror::Error)]
pub enum JobsError {
    /// The command breaks the contract here, before anything was queued.
    #[error("refused here: {0}")]
    Invalid(Refusal),
    /// No job with that id is in this domain's replica.
    #[error("no such job")]
    UnknownJob,
    /// The queue's file could not be read or written.
    #[error("{0}")]
    Storage(String),
    /// The replica answered with an error.
    #[error(transparent)]
    Replica(#[from] ReplicaError),
    /// The server refused a command that is not queued ([`worker`]): the
    /// contract's code, and the server's sentence.
    #[error("{code}: {sentence}")]
    Refused { code: String, sentence: String },
    /// A command that is not queued was not heard, or its effect is not here
    /// yet.
    #[error("the server did not answer")]
    Unheard,
}

/// The domains a discovery answer says this credential opens, in its order:
/// the only domains a [`Jobs`] is opened for.
#[must_use]
pub fn held(discovery: &Discovery) -> Vec<String> {
    discovery
        .databases
        .iter()
        .map(|entry| entry.name.clone())
        .collect()
}

/// What a person asks a domain to run.
#[derive(Clone, Debug, PartialEq)]
pub struct SubmitRequest {
    /// The kind's name, as data.
    pub kind: String,
    pub input: Option<JobInput>,
    pub runs_on: RunsOn,
    pub max_attempts: u32,
}

/// What became of a command when it was last sent.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Outcome {
    /// No receipt: queued here, or sent and not answered.
    Pending,
    Accepted,
    Refused,
}

/// A command's request and outcome.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize)]
pub struct Sent {
    pub descriptor: &'static str,
    pub request_id: String,
    pub job_id: String,
    pub outcome: Outcome,
    /// The server's code, on a refusal.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    /// The server's sentence on a refusal; the pending sentence otherwise.
    pub sentence: String,
}

impl Sent {
    fn of(entry: &Entry) -> Self {
        let (outcome, sentence) = match entry.state {
            EntryState::Queued => (Outcome::Pending, vm::PENDING_UNSENT.to_owned()),
            EntryState::Sent => (Outcome::Pending, vm::PENDING_SENT.to_owned()),
            EntryState::Accepted => (Outcome::Accepted, vm::ACCEPTED_NOT_HERE.to_owned()),
            EntryState::Refused => (
                Outcome::Refused,
                entry
                    .sentence
                    .clone()
                    .or_else(|| entry.code.clone())
                    .unwrap_or_default(),
            ),
        };
        Self {
            descriptor: entry.descriptor.as_str(),
            request_id: entry.request_id.clone(),
            job_id: entry.job_id.clone(),
            outcome,
            code: entry.code.clone(),
            sentence,
        }
    }
}

/// One job with what is read of it on demand (`keeper-cli jobs show`).
#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub struct JobDetail {
    pub job: vm::JobVm,
    pub input: Option<Value>,
    pub input_blob: Option<Value>,
    pub plan_blob: Option<Value>,
    pub note: Option<String>,
    pub result: Option<Value>,
    pub effects: Option<Value>,
}

/// One domain's jobs, as this device holds them.
pub struct Jobs {
    source: Source,
    queue: Queue,
    locks: Arc<Locks>,
}

/// The locks of one queue, whichever handles of this process have it open
/// ([`locks_of`]).
struct Locks {
    /// Held around each read and write of the file, never while something is sent.
    file: Mutex<()>,
    /// Held while the queue is sent, so that no command goes out twice at a time.
    sending: Mutex<()>,
    /// Bumped whenever the queue's commands change, so subscribers wake without polling.
    changed: tokio::sync::watch::Sender<u64>,
}

impl Default for Locks {
    fn default() -> Self {
        Self {
            file: Mutex::default(),
            sending: Mutex::default(),
            changed: tokio::sync::watch::channel(0).0,
        }
    }
}

impl Locks {
    fn bump(&self) {
        self.changed.send_modify(|rev| *rev = rev.wrapping_add(1));
    }
}

/// A subscription to local queue command mutations for one domain.
///
/// Keeps the process-wide queue entry alive so a subscriber that drops its
/// [`Jobs`] handle between reads continues receiving wakeups when another
/// handle writes to the same queue file.
pub struct QueueWatch {
    _locks: Arc<Locks>,
    rx: tokio::sync::watch::Receiver<u64>,
    baseline: u64,
}

impl QueueWatch {
    fn new(locks: Arc<Locks>) -> Self {
        let mut rx = locks.changed.subscribe();
        let baseline = *rx.borrow_and_update();
        Self {
            _locks: locks,
            rx,
            baseline,
        }
    }
}

/// The locks of the queue in `file`: several handles have a domain open at a
/// time, and one must not write its copy of the file over a command another has
/// just put there.
fn locks_of(file: &Path) -> Arc<Locks> {
    static LOCKS: LazyLock<Mutex<BTreeMap<PathBuf, Weak<Locks>>>> = LazyLock::new(Mutex::default);
    let mut locks = LOCKS.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(held) = locks.get(file).and_then(Weak::upgrade) {
        return held;
    }
    locks.retain(|_, held| held.strong_count() > 0);
    let held = Arc::default();
    locks.insert(file.to_owned(), Arc::downgrade(&held));
    held
}

impl Jobs {
    /// The jobs of `source`'s domain; the queue lives in `state_dir`.
    #[must_use]
    pub fn new(source: Source, state_dir: &Path) -> Self {
        let file = state_dir.join(QUEUE_FILE);
        Self {
            source,
            locks: locks_of(&file),
            queue: Queue::new(file),
        }
    }

    #[cfg(feature = "module")]
    pub(crate) fn source(&self) -> &Source {
        &self.source
    }

    /// The same queue over `source`, the domain's rows as somebody else may read
    /// them.
    #[cfg(feature = "module")]
    pub(crate) fn over(&self, source: Source) -> Self {
        Self {
            source,
            locks: Arc::clone(&self.locks),
            queue: self.queue.clone(),
        }
    }

    #[must_use]
    pub fn domain(&self) -> &str {
        &self.source.database
    }

    /// Every command change written to this domain's local queue from now on.
    #[must_use]
    pub fn queue_watch(&self) -> QueueWatch {
        QueueWatch::new(Arc::clone(&self.locks))
    }

    /// The units a replica of `domain` holds for its jobs at `now_ms`: the
    /// open jobs, this month's ended ones, the capability declarations and
    /// the directory.
    #[must_use]
    pub fn units(domain: &str, now_ms: u64) -> Vec<Unit> {
        vec![
            Unit::of(PAGE_VARIABLE, &page::open(domain)),
            Unit::of(PAGE_VARIABLE, &page::month(domain, now_ms)),
            Unit::of(NODES_VARIABLE, domain),
            Unit::of(DIRECTORY_VARIABLE, domain),
        ]
    }

    /// Hold [`Jobs::units`] at `now_ms` (again: a new month is added).
    pub fn subscribe(&self, now_ms: u64) -> Result<(), JobsError> {
        for unit in Self::units(self.domain(), now_ms) {
            self.source.replica.subscribe(unit)?;
        }
        Ok(())
    }

    fn kept(&self) -> Result<Kept, JobsError> {
        self.queue.load()
    }

    fn file_locked(&self) -> MutexGuard<'_, ()> {
        self.locks
            .file
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// The domain's jobs and the commands this device still owes it, from
    /// the replica and the queue; never from the network.
    pub fn view(&self, now_ms: u64) -> Result<DomainJobsVm, JobsError> {
        let _file = self.file_locked();
        let mut kept = self.kept()?;
        let freshness = self.freshness();
        if freshness == JobsFreshness::Current
            && kept
                .as_of_ms
                .is_none_or(|at| now_ms.saturating_sub(at) >= AS_OF_EVERY_MS)
        {
            kept.as_of_ms = Some(now_ms);
            self.queue.save(&kept)?;
        }
        self.listed(&kept, freshness, now_ms)
    }

    /// [`Jobs::view`] for a reading that writes nothing: the queue's file stays
    /// as it is, so `as_of_ms` is the time of the last view, or none.
    #[cfg(feature = "module")]
    pub(crate) fn look(&self, now_ms: u64) -> Result<DomainJobsVm, JobsError> {
        self.listed(&self.kept()?, self.freshness(), now_ms)
    }

    fn freshness(&self) -> JobsFreshness {
        match self.source.replica.state().link {
            LinkState::Connected => JobsFreshness::Current,
            LinkState::Local => JobsFreshness::Local,
            LinkState::Connecting | LinkState::Offline | LinkState::Refused | LinkState::Closed => {
                JobsFreshness::Offline
            }
        }
    }

    fn listed(
        &self,
        kept: &Kept,
        freshness: JobsFreshness,
        now_ms: u64,
    ) -> Result<DomainJobsVm, JobsError> {
        let as_of_ms = match freshness {
            JobsFreshness::Current => Some(now_ms),
            JobsFreshness::Offline | JobsFreshness::Local => kept.as_of_ms,
        };
        let (jobs, claims) = self.rows()?;
        let directory = self.directory()?;
        let capabilities = self.capabilities()?;
        let mut listed: Vec<&Job> = jobs.values().collect();
        listed.sort_by(|a, b| {
            b.submitted_at_ms
                .cmp(&a.submitted_at_ms)
                .then_with(|| b.id.cmp(&a.id))
        });
        let pending = kept
            .commands
            .iter()
            .filter_map(|entry| vm::pending_vm(entry, jobs.get(&entry.job_id)))
            .collect();
        let made_good = vm::made_good(jobs.values());
        Ok(DomainJobsVm {
            domain: self.domain().to_owned(),
            freshness,
            as_of_ms,
            jobs: listed
                .into_iter()
                .map(|job| {
                    vm::job_vm(
                        job,
                        claims.get(&job.id),
                        &directory,
                        &self.source.actor,
                        cancel_pending(kept, job),
                        made_good.contains(job.id.as_str()),
                    )
                })
                .collect(),
            pending,
            capabilities,
        })
    }

    /// One job with its input, plan, note, result and effects.
    pub fn show(&self, job_id: &str) -> Result<JobDetail, JobsError> {
        let (jobs, claims) = self.rows()?;
        let job = jobs.get(job_id).ok_or(JobsError::UnknownJob)?;
        let directory = self.directory()?;
        let kept = self.kept().unwrap_or_default();
        fn to_value<T: serde::Serialize>(value: Option<&T>) -> Option<Value> {
            value.and_then(|value| serde_json::to_value(value).ok())
        }
        Ok(JobDetail {
            job: vm::job_vm(
                job,
                claims.get(job_id),
                &directory,
                &self.source.actor,
                cancel_pending(&kept, job),
                vm::made_good(jobs.values()).contains(job_id),
            ),
            input: job.input.clone(),
            input_blob: to_value(job.input_blob.as_ref()),
            plan_blob: to_value(job.plan_blob.as_ref()),
            note: job.note.clone(),
            result: job.result.clone(),
            effects: to_value(job.effects.as_ref()),
        })
    }

    /// Queue a `jobs.submit` of `request` and send what the queue holds.
    /// A request the contract refuses is refused here and never queued.
    pub fn submit(&self, request: SubmitRequest, now_ms: u64) -> Result<Sent, JobsError> {
        self.submit_job(ulid::Ulid::new().to_string(), request, now_ms)
    }

    fn submit_job(
        &self,
        job_id: String,
        request: SubmitRequest,
        now_ms: u64,
    ) -> Result<Sent, JobsError> {
        let mut payload = Map::new();
        payload.insert("job_id".to_owned(), json!(job_id));
        payload.insert("kind".to_owned(), json!(request.kind));
        if let Some(input) = &request.input {
            let input = serde_json::to_value(input)
                .map_err(|_| JobsError::Invalid(Refusal::InvalidRequest))?;
            payload.insert("input".to_owned(), input);
        }
        payload.insert("runs_on".to_owned(), json!(request.runs_on.to_string()));
        payload.insert("max_attempts".to_owned(), json!(request.max_attempts));
        let entry = self.enqueue(
            Descriptor::Submit,
            &job_id,
            Some(request.kind),
            None,
            Value::Object(payload),
            now_ms,
        )?;
        self.send_one(&entry, now_ms)
    }

    /// Queue a `jobs.cancel` of `job_id` at the revision this replica holds,
    /// and send what the queue holds. A job not here, or already ended, is
    /// refused here.
    pub fn cancel(&self, job_id: &str, now_ms: u64) -> Result<Sent, JobsError> {
        let (jobs, _) = self.rows()?;
        let job = jobs.get(job_id).ok_or(JobsError::UnknownJob)?;
        if job.state.is_terminal() {
            return Err(JobsError::Invalid(Refusal::Terminal));
        }
        let payload = json!({"job_id": job_id, "expected_revision": job.revision});
        let entry = self.enqueue(
            Descriptor::Cancel,
            job_id,
            None,
            Some(job.revision),
            payload,
            now_ms,
        )?;
        self.send_one(&entry, now_ms)
    }

    /// Check `payload` against the contract and write it to the queue.
    fn enqueue(
        &self,
        descriptor: Descriptor,
        job_id: &str,
        kind: Option<String>,
        base_revision: Option<u64>,
        payload: Value,
        now_ms: u64,
    ) -> Result<Entry, JobsError> {
        let request_id = ulid::Ulid::new().to_string();
        let params = json!({
            "version": CONTRACT_VERSION,
            "request_id": request_id,
            "context_id": null,
            "payload": payload,
        });
        let bytes =
            serde_json::to_vec(&params).map_err(|_| JobsError::Invalid(Refusal::InvalidRequest))?;
        check(descriptor, &bytes, &LIMITS).map_err(JobsError::Invalid)?;
        let entry = Entry {
            request_id,
            descriptor,
            job_id: job_id.to_owned(),
            kind,
            params,
            state: EntryState::Queued,
            code: None,
            sentence: None,
            base_revision,
            queued_at_ms: now_ms,
            settled_at_ms: None,
        };
        let _file = self.file_locked();
        let mut kept = self.kept()?;
        kept.commands.push(entry.clone());
        self.queue.save(&kept)?;
        self.locks.bump();
        Ok(entry)
    }

    /// Flush the queue and answer what became of `entry`.
    fn send_one(&self, entry: &Entry, now_ms: u64) -> Result<Sent, JobsError> {
        let sent = self.flush(now_ms)?;
        let mine = sent
            .into_iter()
            .find(|sent| sent.request_id == entry.request_id);
        if let Some(mine) = mine {
            return Ok(mine);
        }
        // Another handle sent it meanwhile, or it waits behind one unheard.
        let kept = self.kept()?.commands;
        let held = kept.iter().find(|held| held.request_id == entry.request_id);
        Ok(Sent::of(held.unwrap_or(entry)))
    }

    /// Send every command still owed, oldest first, each under its own
    /// request id and the envelope it was queued with; forget settled
    /// commands the list no longer needs. Stops at the first the server did
    /// not hear: the rest wait with it. What became of each one sent.
    pub fn flush(&self, now_ms: u64) -> Result<Vec<Sent>, JobsError> {
        let _sending = self
            .locks
            .sending
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let owed: Vec<Entry> = {
            let _file = self.file_locked();
            let mut kept = self.kept()?;
            let (jobs, _) = self.rows()?;
            let before = kept.commands.len();
            kept.commands.retain(|entry| match entry.state {
                EntryState::Queued | EntryState::Sent => true,
                EntryState::Accepted => !entry.reflected_by(jobs.get(&entry.job_id)),
                EntryState::Refused => entry
                    .settled_at_ms
                    .is_none_or(|at| now_ms.saturating_sub(at) < SETTLED_KEPT_MS),
            });
            if kept.commands.len() != before {
                self.queue.save(&kept)?;
                self.locks.bump();
            }
            kept.commands.retain(Entry::is_pending);
            kept.commands
        };
        let mut out = Vec::new();
        for mut entry in owed {
            let answer = self.source.replica.remote_command(
                entry.descriptor.as_str(),
                &entry.request_id,
                entry.params.clone(),
            );
            let stop = match answer {
                Ok(_) => {
                    entry.state = EntryState::Accepted;
                    entry.settled_at_ms = Some(now_ms);
                    false
                }
                Err(
                    ReplicaError::Rejected { code, message }
                    | ReplicaError::Remote {
                        code,
                        message,
                        retryable: false,
                    },
                ) => {
                    entry.state = EntryState::Refused;
                    entry.sentence = Some(message);
                    entry.code = Some(code);
                    entry.settled_at_ms = Some(now_ms);
                    false
                }
                // Not reached: nothing was sent.
                Err(ReplicaError::NotSyncing | ReplicaError::Closed) => true,
                // Sent, and no answer keeper can trust came back.
                Err(ReplicaError::Unheard { .. } | ReplicaError::Remote { .. }) => {
                    entry.state = EntryState::Sent;
                    true
                }
                Err(ReplicaError::Client(_)) => true,
            };
            out.push(Sent::of(&entry));
            {
                // The file as it is now: another handle may have added to it.
                let _file = self.file_locked();
                let mut kept = self.kept()?;
                let mut held = kept.commands.iter_mut();
                if let Some(held) = held.find(|held| held.request_id == entry.request_id) {
                    *held = entry;
                    self.queue.save(&kept)?;
                    self.locks.bump();
                }
            }
            if stop {
                break;
            }
        }
        Ok(out)
    }

    /// The domain's `jobs` rows by id and `job_claims` rows by job, as the
    /// replica holds them: a row that names another domain, or does not
    /// read as the contract's, is not this domain's job and is dropped.
    fn rows(&self) -> Result<DomainRows, JobsError> {
        self.rows_of(None)
    }

    /// [`Jobs::rows`] of the jobs of `kind` alone.
    fn rows_of(&self, kind: Option<&str>) -> Result<DomainRows, JobsError> {
        let domain = self.domain();
        let ours = |row_domain: &str, page_key: &str| {
            row_domain == domain
                && page::parse(page_key).is_some_and(|key| match key {
                    page::PageKey::Open { domain: d } | page::PageKey::Month { domain: d, .. } => {
                        d == domain
                    }
                })
        };
        let mut jobs = BTreeMap::new();
        let found = match kind {
            None => self.source.replica.query("SELECT * FROM jobs", &[])?,
            Some(kind) => {
                let sql = "SELECT * FROM jobs WHERE kind = ?1";
                self.source.replica.query(sql, &[json!(kind)])?
            }
        };
        for row in found {
            if let Some(job) = read::<Job>(row, &JOB_COLUMNS, &JOB_JSON) {
                let wanted = kind.is_none_or(|kind| kind == job.kind);
                if wanted && ours(&job.domain, &job.page_key) {
                    jobs.insert(job.id.clone(), job);
                }
            }
        }
        let mut claims = BTreeMap::new();
        for row in self.source.replica.query("SELECT * FROM job_claims", &[])? {
            if let Some(claim) = read::<JobClaim>(row, &CLAIM_COLUMNS, &[]) {
                if ours(&claim.domain, &claim.page_key) && jobs.contains_key(&claim.job_id) {
                    claims.insert(claim.job_id.clone(), claim);
                }
            }
        }
        Ok((jobs, claims))
    }

    /// The names of the domain's directory, as far as it is here.
    fn directory(&self) -> Result<Directory, JobsError> {
        let mut directory = Directory::default();
        let names = |sql: &str, column: &str| -> Result<BTreeMap<String, String>, JobsError> {
            Ok(self
                .source
                .replica
                .query(sql, &[])?
                .into_iter()
                .filter_map(|row| {
                    let id = row.get("id")?.as_str()?.to_owned();
                    let name = row.get(column)?.as_str()?.to_owned();
                    Some((id, name))
                })
                .collect())
        };
        directory.clients = names("SELECT * FROM clients", "name")?;
        directory.actors = names("SELECT * FROM actors", "display_name")?;
        Ok(directory)
    }

    /// Capabilities declared by runners in this domain (`job_capabilities`).
    fn capabilities(&self) -> Result<Vec<String>, JobsError> {
        let domain = self.domain();
        let mut set = std::collections::BTreeSet::new();
        for row in self
            .source
            .replica
            .query("SELECT * FROM job_capabilities", &[])?
        {
            if row.get("domain").and_then(Value::as_str) != Some(domain) {
                continue;
            }
            let parsed: Option<Vec<String>> =
                row.get("capabilities").and_then(|value| match value {
                    Value::String(text) => serde_json::from_str(text).ok(),
                    other => serde_json::from_value(other.clone()).ok(),
                });
            for cap in parsed.into_iter().flatten() {
                if !cap.trim().is_empty() {
                    set.insert(cap);
                }
            }
        }
        Ok(set.into_iter().collect())
    }
}

/// The columns of a `jobs` row, as `model::Job` reads them.
const JOB_COLUMNS: [&str; 30] = [
    "id",
    "domain",
    "page_key",
    "kind",
    "input",
    "input_blob",
    "input_digest",
    "runs_on",
    "state",
    "attempt",
    "max_attempts",
    "not_before_ms",
    "plan_blob",
    "plan_attempt_id",
    "note",
    "result",
    "result_blob",
    "effects",
    "error_code",
    "error_sentence",
    "submitter_actor",
    "submitter_client",
    "submitter_context",
    "submitted_at_ms",
    "updated_at_ms",
    "ended_at_ms",
    "cancel_requested_at_ms",
    "revision",
    "author_actor",
    "author_client",
];
/// The `jobs` columns SQLite holds as JSON text.
const JOB_JSON: [&str; 6] = [
    "input",
    "input_blob",
    "plan_blob",
    "result",
    "result_blob",
    "effects",
];
/// The columns of a `job_claims` row.
const CLAIM_COLUMNS: [&str; 14] = [
    "job_id",
    "domain",
    "page_key",
    "holder_actor",
    "holder_client",
    "attempt_id",
    "epoch",
    "lease_ms",
    "acquired_at_ms",
    "renewed_at_ms",
    "released",
    "revision",
    "author_actor",
    "author_client",
];

/// A replica row read as the contract's type: only its columns (the
/// replica adds its own), JSON text parsed, SQLite's integer booleans as
/// booleans. `None` when the row does not read.
fn read<T: serde::de::DeserializeOwned>(
    mut row: Map<String, Value>,
    columns: &[&str],
    json_columns: &[&str],
) -> Option<T> {
    let mut out = Map::new();
    for column in columns {
        let mut value = row.remove(*column).unwrap_or(Value::Null);
        if json_columns.contains(column) {
            if let Value::String(text) = &value {
                value = serde_json::from_str(text).ok()?;
            }
        }
        if *column == "released" {
            if let Some(number) = value.as_i64() {
                value = Value::Bool(number != 0);
            }
        }
        out.insert((*column).to_owned(), value);
    }
    serde_json::from_value(Value::Object(out)).ok()
}

/// The person's domains' jobs, one [`Jobs`] each, in the order given. A
/// domain whose list cannot be read is left out and its error returned
/// beside the rest.
pub fn list(jobs: &[Jobs], now_ms: u64) -> (JobsVm, Vec<(String, JobsError)>) {
    let mut vm = JobsVm::default();
    let mut errors = Vec::new();
    for domain in jobs {
        match domain.view(now_ms) {
            Ok(view) => vm.domains.push(view),
            Err(error) => errors.push((domain.domain().to_owned(), error)),
        }
    }
    (vm, errors)
}

/// Whether `after` differs from `before` in any field the jobs view depends on.
#[must_use]
pub fn replica_moved(before: &ReplicaState, after: &ReplicaState) -> bool {
    before.rows != after.rows || before.link != after.link || before.outbox != after.outbox
}

/// Whether a non-refused `jobs.cancel` for `job` is already waiting in the local queue.
fn cancel_pending(kept: &Kept, job: &Job) -> bool {
    kept.commands.iter().any(|entry| {
        entry.descriptor == Descriptor::Cancel
            && entry.job_id == job.id
            && match entry.state {
                EntryState::Queued | EntryState::Sent => true,
                EntryState::Accepted => !entry.reflected_by(Some(job)),
                EntryState::Refused => false,
            }
    })
}

/// Forward replica changes since `seen` to `tx` until either the replica's
/// watch channel or `tx` closes.
///
/// Checking `changes` immediately against `seen` catches updates that landed
/// between reading the view and spawning the forwarder; exiting when `tx`
/// closes prevents leaked forwarders if the subscriber stops.
pub async fn forward_changes(
    mut seen: ReplicaState,
    mut changes: tokio::sync::watch::Receiver<ReplicaState>,
    tx: tokio::sync::mpsc::Sender<()>,
) {
    let current = *changes.borrow_and_update();
    if replica_moved(&seen, &current) {
        seen = current;
        if matches!(
            tx.try_send(()),
            Err(tokio::sync::mpsc::error::TrySendError::Closed(()))
        ) {
            return;
        }
    }
    loop {
        tokio::select! {
            biased;
            () = tx.closed() => break,
            changed = changes.changed() => {
                if changed.is_err() {
                    break;
                }
                let now = *changes.borrow_and_update();
                if replica_moved(&seen, &now) {
                    seen = now;
                    if matches!(
                        tx.try_send(()),
                        Err(tokio::sync::mpsc::error::TrySendError::Closed(()))
                    ) {
                        break;
                    }
                }
            }
        }
    }
}

/// Forward either replica changes since `seen` or local queue changes since
/// `queue` was created to `tx` until the replica's watch channel or `tx` closes.
pub async fn forward_changes_with_queue(
    mut seen: ReplicaState,
    mut changes: tokio::sync::watch::Receiver<ReplicaState>,
    mut queue: QueueWatch,
    tx: tokio::sync::mpsc::Sender<()>,
) {
    let current = *changes.borrow_and_update();
    let current_queue = *queue.rx.borrow_and_update();
    if replica_moved(&seen, &current) || current_queue != queue.baseline {
        seen = current;
        queue.baseline = current_queue;
        if matches!(
            tx.try_send(()),
            Err(tokio::sync::mpsc::error::TrySendError::Closed(()))
        ) {
            return;
        }
    }
    loop {
        tokio::select! {
            biased;
            () = tx.closed() => break,
            changed = changes.changed() => {
                if changed.is_err() {
                    break;
                }
                let now = *changes.borrow_and_update();
                if replica_moved(&seen, &now) {
                    seen = now;
                    if matches!(
                        tx.try_send(()),
                        Err(tokio::sync::mpsc::error::TrySendError::Closed(()))
                    ) {
                        break;
                    }
                }
            }
            changed = queue.rx.changed() => {
                if changed.is_err() {
                    break;
                }
                let now_queue = *queue.rx.borrow_and_update();
                if now_queue != queue.baseline {
                    queue.baseline = now_queue;
                    if matches!(
                        tx.try_send(()),
                        Err(tokio::sync::mpsc::error::TrySendError::Closed(()))
                    ) {
                        break;
                    }
                }
            }
        }
    }
}
