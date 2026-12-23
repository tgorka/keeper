//! A domain's jobs server for client tests (story 122.4): a `Hub` (in-memory sync server,
//! `crate::hub::Hub`) whose replicas answer the `jobs.*` commands as keeper-hq does, judged by the
//! contract's reference judgement (`keeper_jobs_api::transition::judge`), so a test proves what a
//! device lists after a sync round. Workers drive claims through `JobsServer::command` directly.
//! It stands in for the server only; the claim under test is the client's.

use std::collections::BTreeMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use keeper_jobs_api::command::{check, DeclareCapability, Descriptor, Payload};
use keeper_jobs_api::model::{AttemptId, Job, JobClaim};
use keeper_jobs_api::transition::{declare, judge, Caller, Context, Rows};
use keeper_jobs_api::{Refusal, LIMITS};
use keeper_ports::{
    BlobBody, CommandResult, Covered, Delivery, Peer, RefusedCommit, Replica, ReplicaError,
    ReplicaState, RowOp, RowWrites, Source, Unit, UploadRefusal, WindowBase, WindowState,
};
use serde_json::{json, Map, Value};
use tokio::sync::watch::Receiver;

use crate::hub::{Hub, HubReplica};

/// A role of the domain as the server enforces it on `jobs.submit` here: a reader may not submit.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    /// May read synced rows but may not submit new jobs.
    Reader,
    /// May read synced rows and submit jobs.
    Editor,
}

/// An in-memory jobs server backed by a sync `Hub` for client integration tests.
#[derive(Clone)]
pub struct JobsServer {
    hub: Hub,
    domain: String,
    state: Arc<Mutex<ServerState>>,
}

struct ServerState {
    now_ms: u64,
    seq: u64,
    answered: BTreeMap<String, (String, Result<CommandResult, ReplicaError>)>,
}

impl JobsServer {
    /// Creates a jobs server for `domain` starting at a fixed clock.
    #[must_use]
    pub fn new(domain: &str) -> Self {
        Self {
            hub: Hub::new(),
            domain: domain.to_owned(),
            state: Arc::new(Mutex::new(ServerState {
                now_ms: 1_764_000_000_000,
                seq: 0,
                answered: BTreeMap::new(),
            })),
        }
    }

    /// The underlying in-memory sync hub.
    #[must_use]
    pub fn hub(&self) -> &Hub {
        &self.hub
    }

    /// Sets the server clock used when judging commands.
    pub fn set_now(&self, now_ms: u64) {
        self.state
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .now_ms = now_ms;
    }

    /// A device of `actor` on `client` in `role`, online.
    #[must_use]
    pub fn device(&self, actor: &str, client: &str, role: Role) -> (Source, Arc<JobsReplica>) {
        let replica = Arc::new(JobsReplica {
            inner: self.hub.replica(client),
            server: self.clone(),
            actor: actor.to_owned(),
            client: client.to_owned(),
            role,
            online: AtomicBool::new(true),
            remote_calls: AtomicUsize::new(0),
            drop_next_answer: AtomicBool::new(false),
        });
        let replica_port: Arc<dyn Replica> = replica.clone();
        let source = Source {
            database: self.domain.clone(),
            replica: replica_port,
            actor: actor.to_owned(),
            client: client.to_owned(),
        };
        (source, replica)
    }

    /// Judge one command as the server does: `payload` is the descriptor's payload (JSON object);
    /// the envelope is built here with a fresh request id. Accepted (or refused with its commit
    /// applied, `Judged.code` Some): the rows are written to the hub and the claim's attempt id
    /// returned when there is a claim. Refused: `Err(refusal)`.
    pub fn command(
        &self,
        actor: &str,
        client: &str,
        descriptor: &str,
        payload: Value,
    ) -> Result<Option<AttemptId>, Refusal> {
        let descriptor = Descriptor::parse(descriptor).ok_or(Refusal::InvalidRequest)?;
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        state.seq += 1;
        let request_id = fake_request_id(state.seq);
        let envelope = json!({
            "version": keeper_jobs_api::CONTRACT_VERSION,
            "request_id": request_id,
            "context_id": null,
            "payload": payload,
        });
        self.judge_envelope(&mut state, actor, client, descriptor, &envelope)
            .map(|(attempt_id, _)| attempt_id)
    }

    /// The job's row on the server.
    #[must_use]
    pub fn job(&self, job_id: &str) -> Option<Job> {
        self.hub
            .rows("jobs")
            .into_iter()
            .find(|row| row.get("id").and_then(Value::as_str) == Some(job_id))
            .and_then(parse_job)
    }

    /// The job's claim row on the server.
    #[must_use]
    pub fn claim(&self, job_id: &str) -> Option<JobClaim> {
        self.hub
            .rows("job_claims")
            .into_iter()
            .find(|row| row.get("job_id").and_then(Value::as_str) == Some(job_id))
            .and_then(parse_claim)
    }

    /// Writes the caller's own `job_capabilities` row.
    fn declare(
        &self,
        state: &ServerState,
        actor: &str,
        client: &str,
        declared: &DeclareCapability,
    ) -> Result<(), Refusal> {
        let caller = Caller {
            actor: actor.to_owned(),
            client: client.to_owned(),
            context: None,
        };
        let ctx = Context {
            domain: &self.domain,
            caller: &caller,
            now_ms: state.now_ms,
            minted_attempt_id: None,
            open_jobs: 0,
            limits: &LIMITS,
        };
        let row = declare(declared, None, &ctx);
        self.hub.put(
            "job_capabilities",
            value_to_object(serde_json::to_value(row))?,
        );
        Ok(())
    }

    fn judge_envelope(
        &self,
        state: &mut ServerState,
        actor: &str,
        client: &str,
        descriptor: Descriptor,
        params: &Value,
    ) -> Result<(Option<AttemptId>, u64), Refusal> {
        let bytes = serde_json::to_vec(params).map_err(|_| Refusal::InvalidRequest)?;
        let command = check(descriptor, &bytes, &LIMITS)?;
        if let Payload::DeclareCapability(declared) = &command.payload {
            state.seq += 1;
            self.declare(state, actor, client, declared)?;
            return Ok((None, state.seq));
        }
        let job_id = command.payload.job_id().ok_or(Refusal::InvalidRequest)?;
        let before = Rows {
            job: self.job(job_id),
            claim: self.claim(job_id),
        };
        let open_jobs = u64::try_from(
            self.hub
                .rows("jobs")
                .into_iter()
                .filter_map(parse_job)
                .filter(|job| !job.state.is_terminal())
                .count(),
        )
        .unwrap_or(u64::MAX);
        state.seq += 1;
        let seq = state.seq;
        let attempt_id =
            AttemptId::parse(&format!("01K{seq:023}")).ok_or(Refusal::InvalidRequest)?;
        let caller = Caller {
            actor: actor.to_owned(),
            client: client.to_owned(),
            context: None,
        };
        let ctx = Context {
            domain: &self.domain,
            caller: &caller,
            now_ms: state.now_ms,
            minted_attempt_id: Some(&attempt_id),
            open_jobs,
            limits: &LIMITS,
        };
        let judged = judge(&command.payload, &before, &ctx)?;
        if let Some(ref job) = judged.rows.job {
            let map = value_to_object(serde_json::to_value(job))?;
            self.hub.put("jobs", map);
        }
        if let Some(ref claim) = judged.rows.claim {
            if before.claim.as_ref() != Some(claim) {
                let map = value_to_object(serde_json::to_value(claim))?;
                self.hub.put("job_claims", map);
            }
        }
        if let Some(code) = judged.code {
            return Err(code);
        }
        Ok((judged.rows.claim.map(|claim| claim.attempt_id), seq))
    }
}

/// A device replica connected to a `JobsServer`, answering `jobs.*` remote commands.
pub struct JobsReplica {
    inner: Arc<HubReplica>,
    server: JobsServer,
    actor: String,
    client: String,
    role: Role,
    online: AtomicBool,
    remote_calls: AtomicUsize,
    drop_next_answer: AtomicBool,
}

impl JobsReplica {
    /// Off: no command reaches the server (answered Unheard, retryable) and no round runs.
    pub fn set_online(&self, on: bool) {
        self.online.store(on, Ordering::SeqCst);
        self.inner.set_online(on);
    }

    /// Every `remote_query` and `remote_command` call made through this replica, answered or not.
    #[must_use]
    pub fn remote_calls(&self) -> usize {
        self.remote_calls.load(Ordering::SeqCst)
    }

    /// Drop the answer of the next `remote_command` after the server has judged
    /// and cached it, returning retryable `Unheard`.
    pub fn drop_next_answer(&self) {
        self.drop_next_answer.store(true, Ordering::SeqCst);
    }
}

impl Replica for JobsReplica {
    fn mutate(&self, ops: Vec<RowOp>) -> Result<String, ReplicaError> {
        self.inner.mutate(ops)
    }

    fn query(&self, sql: &str, params: &[Value]) -> Result<Vec<Map<String, Value>>, ReplicaError> {
        self.inner.query(sql, params)
    }

    fn query_covered(
        &self,
        sql: &str,
        params: &[Value],
        base: &WindowBase,
        units: &[String],
    ) -> Result<Covered, ReplicaError> {
        self.inner.query_covered(sql, params, base, units)
    }

    fn subscribe(&self, unit: Unit) -> Result<(), ReplicaError> {
        self.inner.subscribe(unit)
    }

    fn set_window(&self, base: &WindowBase, units: &[String]) -> Result<(), ReplicaError> {
        self.inner.set_window(base, units)
    }

    fn window_state(&self, base: &WindowBase) -> Result<WindowState, ReplicaError> {
        self.inner.window_state(base)
    }

    fn set_presence(&self, scope_key: &str, doc: Option<Value>) -> Result<(), ReplicaError> {
        self.inner.set_presence(scope_key, doc)
    }

    fn presence(&self, scope_key: &str) -> Result<Vec<Peer>, ReplicaError> {
        self.inner.presence(scope_key)
    }

    fn commit_with_blobs(
        &self,
        blobs: Vec<BlobBody>,
        ops: Vec<RowOp>,
    ) -> Result<String, ReplicaError> {
        self.inner.commit_with_blobs(blobs, ops)
    }

    fn commit_with_blobs_superseding(
        &self,
        blobs: Vec<BlobBody>,
        ops: Vec<RowOp>,
        earlier: Vec<String>,
    ) -> Result<String, ReplicaError> {
        self.inner
            .commit_with_blobs_superseding(blobs, ops, earlier)
    }

    fn fetch_blob(&self, blob: &str) -> Result<Vec<u8>, ReplicaError> {
        self.inner.fetch_blob(blob)
    }

    fn cached_blob(&self, blob: &str) -> Result<Vec<u8>, ReplicaError> {
        self.inner.cached_blob(blob)
    }

    fn delivery(&self, commit_id: &str) -> Result<Delivery, ReplicaError> {
        self.inner.delivery(commit_id)
    }

    fn row_writes(
        &self,
        table: &str,
        row_id: &str,
        field: Option<&str>,
    ) -> Result<RowWrites, ReplicaError> {
        self.inner.row_writes(table, row_id, field)
    }

    fn refused_commits(&self, table: &str) -> Result<Vec<RefusedCommit>, ReplicaError> {
        self.inner.refused_commits(table)
    }

    fn granted(&self, table: &str, variable: &str) -> Result<Vec<String>, ReplicaError> {
        self.inner.granted(table, variable)
    }

    fn revoked_units(&self, base: &WindowBase) -> Result<Vec<String>, ReplicaError> {
        self.inner.revoked_units(base)
    }

    fn upload_refusals(&self) -> Vec<UploadRefusal> {
        self.inner.upload_refusals()
    }

    fn blob_cache_bytes(&self) -> Result<u64, ReplicaError> {
        self.inner.blob_cache_bytes()
    }

    fn mutate_superseding(
        &self,
        ops: Vec<RowOp>,
        earlier: Vec<String>,
    ) -> Result<String, ReplicaError> {
        self.inner.mutate_superseding(ops, earlier)
    }

    fn remote_query(
        &self,
        _operation_id: &str,
        _params: Value,
    ) -> Result<Vec<Map<String, Value>>, ReplicaError> {
        self.remote_calls.fetch_add(1, Ordering::SeqCst);
        Err(ReplicaError::NotSyncing)
    }

    fn remote_command(
        &self,
        operation_id: &str,
        request_id: &str,
        params: Value,
    ) -> Result<CommandResult, ReplicaError> {
        self.remote_calls.fetch_add(1, Ordering::SeqCst);
        if !self.online.load(Ordering::SeqCst) {
            return Err(ReplicaError::Unheard {
                code: "transport.failed".into(),
                message: "the server did not answer".into(),
                retryable: true,
            });
        }
        let mut state = self
            .server
            .state
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if let Some((saved_descriptor, saved_answer)) = state.answered.get(request_id) {
            if saved_descriptor == operation_id {
                return match saved_answer.clone() {
                    Ok(mut result) => {
                        result.cached = true;
                        Ok(result)
                    }
                    Err(err) => Err(err),
                };
            }
        }
        let answer = match Descriptor::parse(operation_id) {
            None => Err(ReplicaError::Rejected {
                code: "operation.unknown".into(),
                message: "operation.unknown".into(),
            }),
            Some(Descriptor::Submit) if self.role == Role::Reader => Err(ReplicaError::Rejected {
                code: "forbidden".into(),
                message: "forbidden".into(),
            }),
            Some(descriptor) => match self.server.judge_envelope(
                &mut state,
                &self.actor,
                &self.client,
                descriptor,
                &params,
            ) {
                Ok((_, seq)) => Ok(CommandResult {
                    request_id: request_id.to_owned(),
                    commit_seq: Some(i64::try_from(seq).unwrap_or(i64::MAX)),
                    cached: false,
                }),
                Err(refusal) => {
                    let code = format!("hq.job.{}", refusal.code());
                    Err(ReplicaError::Rejected {
                        message: code.clone(),
                        code,
                    })
                }
            },
        };
        state.answered.insert(
            request_id.to_owned(),
            (operation_id.to_owned(), answer.clone()),
        );
        if self.drop_next_answer.swap(false, Ordering::SeqCst) {
            return Err(ReplicaError::Unheard {
                code: "transport.failed".into(),
                message: "the server did not answer".into(),
                retryable: true,
            });
        }
        answer
    }

    fn sync_now(&self) {
        self.inner.sync_now();
    }

    fn state(&self) -> ReplicaState {
        self.inner.state()
    }

    fn watch(&self) -> Receiver<ReplicaState> {
        self.inner.watch()
    }

    fn close(&self) {
        self.inner.close();
    }

    fn join(&self) -> bool {
        self.inner.join()
    }
}

fn fake_request_id(seq: u64) -> String {
    format!("01J{seq:023}")
}

fn parse_job(mut row: Map<String, Value>) -> Option<Job> {
    row.remove("_sync_version");
    serde_json::from_value(Value::Object(row)).ok()
}

fn parse_claim(mut row: Map<String, Value>) -> Option<JobClaim> {
    row.remove("_sync_version");
    serde_json::from_value(Value::Object(row)).ok()
}

fn value_to_object(value: Result<Value, serde_json::Error>) -> Result<Map<String, Value>, Refusal> {
    match value {
        Ok(Value::Object(map)) => Ok(map),
        _ => Err(Refusal::InvalidRequest),
    }
}
