//! Queue draining, projection refresh, runtime admission and domain fences.

use std::collections::BTreeSet;
use std::sync::Arc;
use std::time::{Duration, Instant};

use keeper_graph_api as api;
use keeper_ports::server::ServerUrl;
use keeper_ports::{LinkState, Source};
use keeper_runtime_api::{Read, Reply, Write};
use serde_json::{json, Value};

#[cfg(not(feature = "human-reads"))]
use super::queries::no_human_reads;
#[cfg(feature = "human-reads")]
use super::queries::query_error;
use super::{fail, now_ms, reply, Args, GraphFacade, Opened};
#[cfg(feature = "human-reads")]
use crate::admission::{Admission, Process};
use crate::client::{subscribed_tables, GraphClient, Prepared};
use crate::lifecycle::{Lifecycle, LifecycleError};
use crate::outcome::{GraphOutcome, PendingCause};
use crate::protocol::change;
use crate::protocol::tag::normalise;
use crate::query::{GraphReads, QueryError};
#[cfg(feature = "human-reads")]
use crate::query::{GraphRemote, HumanReader};
use crate::queue::{resume_sends, Binding, FenceCause, GraphQueue, Restored, State};
use crate::runtime::{Runtime, VerifiedWorker};
use crate::source::{revocation_with, GraphSource, Revocation, ScopeState};
#[cfg(feature = "human-reads")]
use crate::supervisor::Cancellation;
use crate::written;

/// Held while a queue's entries are resolved and sent: `graph.edit`'s own
/// send, [`Sender::run`] and `graph.resume` never send one entry twice at
/// once.
pub(crate) static SENDING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// Held while `graph.edit` plans and keeps an edit: two edits of this
/// process never plan over the same waiting edits.
pub(crate) static KEEPING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

impl GraphFacade {
    pub async fn pending(&self, _: &Read, input: api::TargetOnly) -> Reply {
        let Opened {
            source, lifecycle, ..
        } = match self.open(&input.target) {
            Ok(opened) => opened,
            Err(error) => return reply(error),
        };
        if let Some(error) = signals(&lifecycle, &source, None).await {
            return reply(error);
        }
        let now = now_ms();
        reply(match lifecycle.with_queue(|q| q.entries()) {
            Ok(entries) => json!({
                "ok": true,
                "entries": entries.iter().map(|e| json!({
                    "request_id": e.request_id, "state": e.state.as_str(),
                    "attempts": e.attempts, "cause": e.last_cause,
                    "age_ms": now.saturating_sub(e.enqueued_at_ms),
                })).collect::<Vec<_>>(),
            }),
            Err(e) => lifecycle_error(&e),
        })
    }

    pub async fn resume(&self, _: &Write, input: api::TargetOnly) -> Reply {
        let Opened {
            source, lifecycle, ..
        } = match self.open(&input.target) {
            Ok(opened) => opened,
            Err(error) => return reply(error),
        };
        wait(&source, Duration::from_secs(30), |_| true).await;
        send_all(&lifecycle, &source).await
    }

    /// One look at every domain's queue: let go of the settled edits, send
    /// the waiting ones of each connected domain. A domain that never kept
    /// an edit has no queue file and is skipped without making one.
    pub(super) async fn send_waiting(&self) {
        for binding in &self.inner.domains {
            let Ok(source) = binding.source.clone() else {
                continue;
            };
            let state = self.inner.config.state.clone();
            if !crate::ui::queue_file(&state, &source.database).exists() {
                continue;
            }
            let target = api::Target {
                server: binding.server.clone(),
                domain: binding.database.clone(),
            };
            let Ok(Opened { lifecycle, .. }) = self.open(&target) else {
                continue;
            };
            let keeping = KEEPING.lock().await;
            let (server, looking, held) = (
                binding.server.clone(),
                source.clone(),
                Arc::clone(&lifecycle),
            );
            let due = tokio::task::spawn_blocking(move || {
                let graph = crate::ui::Graph::new(looking.replica.as_ref(), &looking.database);
                let overlay = crate::river::overlay(&graph, &looking, &state, &server);
                if overlay.unreadable.is_some() {
                    return false;
                }
                for request_id in overlay.settled(&graph) {
                    let _ = held.with_queue(|q| q.acknowledge(&request_id));
                }
                let link = looking.replica.state().link;
                // A marked note that arrived is looked at once more.
                let watched = || {
                    held.with_queue(|q| q.written())
                        .is_ok_and(|kept| !kept.is_empty())
                };
                crate::ui::should_send(link, &overlay)
                    || (link == LinkState::Connected && watched())
            })
            .await
            .unwrap_or(false);
            drop(keeping);
            if !due {
                continue;
            }
            match send_all(&lifecycle, &source).await {
                Ok(_) => source.replica.sync_now(),
                Err(error) => tracing::info!(domain = %binding.database, reason = %error.reason,
                    "graph: waiting edits not sent this round"),
            }
        }
    }

    pub async fn sync(&self, _: &Write, input: api::Sync) -> Reply {
        let Opened {
            args,
            source,
            lifecycle,
        } = match self.open(&input.target) {
            Ok(opened) => opened,
            Err(error) => return reply(error),
        };
        reply(sync(&args, &source, &lifecycle, input.wait_secs).await)
    }
}

#[cfg(feature = "human-reads")]
async fn sync(args: &Args, source: &Source, lifecycle: &Arc<Lifecycle>, wait_secs: u64) -> Value {
    let cancel = Cancellation::default();
    let ready = wait(source, Duration::from_secs(wait_secs), |s| {
        s.checkpoint().is_ok_and(|c| c.scope != ScopeState::Pending)
    })
    .await;
    if let Some(error) = signals(lifecycle, source, None).await {
        return error;
    }
    if !ready && !lifecycle.is_locked() {
        return fail(
            "sync_pending",
            "the graph subscriptions have not pulled yet",
        );
    }
    let reads = if lifecycle.is_locked() {
        match unfence(args, source, lifecycle).await {
            Ok(reads) => reads,
            Err(error) => return error,
        }
    } else {
        match reads(args, source) {
            Ok(reads) => reads,
            Err(e) => return query_error(&e),
        }
    };
    match reader(&reads, source, lifecycle) {
        Ok(reader) => match reader.refresh(&cancel).await {
            Ok(r) => json!({"ok": true, "graph_seq": r.graph_seq, "built": r.built,
                                "completeness": format!("{:?}", r.completeness).to_lowercase()}),
            Err(e) => query_error(&e),
        },
        Err(e) => query_error(&e),
    }
}

#[cfg(not(feature = "human-reads"))]
async fn sync(_: &Args, _: &Source, _: &Arc<Lifecycle>, _: u64) -> Value {
    no_human_reads()
}

pub(super) fn lifecycle_error(error: &LifecycleError) -> Value {
    let code = match error {
        LifecycleError::Queue(error) => error.code(),
        LifecycleError::Query(error) => error.code(),
        LifecycleError::NotFenced => "not_fenced",
        LifecycleError::PurgePending => "purge_pending",
        LifecycleError::NotFresh => "forbidden",
    };
    fail(code, &error.to_string())
}

/// The domain's queue, fence and read authority, beside the replica.
pub(super) fn lifecycle(args: &Args) -> Result<Arc<Lifecycle>, Value> {
    let server = ServerUrl::parse(&args.url)
        .ok()
        .flatten()
        .ok_or_else(|| fail("invalid_server", "--url is not an agents server address"))?;
    let queue = GraphQueue::open(
        &crate::ui::queue_file(&args.state, &args.database),
        Binding {
            server: server.as_str().to_owned(),
            domain: args.database.clone(),
            actor: args.actor.clone(),
            client: args.client.clone(),
        },
    )
    .map_err(|e| fail(e.code(), &e.to_string()))?;
    Lifecycle::open(queue)
        .map(Arc::new)
        .map_err(|e| lifecycle_error(&e))
}

pub(super) fn runtime(args: &Args) -> Result<Arc<Runtime>, QueryError> {
    let path = args
        .worker
        .as_deref()
        .ok_or(QueryError::Unavailable("worker.path"))?;
    let worker = VerifiedWorker::open(path, args.worker_sha256)?;
    #[cfg(target_os = "macos")]
    if args.macos_evidence {
        return Runtime::macos_evidence(worker).map(Arc::new);
    }
    Runtime::admit(worker, args.ledger).map(Arc::new)
}

#[cfg(feature = "human-reads")]
pub(super) fn reads(args: &Args, source: &Source) -> Result<GraphReads, QueryError> {
    let runtime = runtime(args)?;
    let root = args.state.join(format!("{}.projection", args.database));
    GraphReads::open(
        Arc::new(source.clone()) as Arc<dyn GraphSource>,
        &root,
        Admission::process(Process::Headless)?,
        runtime,
    )
}

#[cfg(feature = "human-reads")]
pub(super) fn reader(
    reads: &GraphReads,
    source: &Source,
    lifecycle: &Arc<Lifecycle>,
) -> Result<HumanReader, QueryError> {
    reads
        .human(source)
        .ok_or(QueryError::Forbidden)?
        .with_lifecycle(Arc::clone(lifecycle))
}

/// The revocation signals this device can see without asking: a
/// refused link (the device's credential was refused: a credential
/// fence), a revoked graph, receipt or proposal subscription, or history
/// subscriptions that no longer hold the domain (a revocation fence,
/// which wins when both are seen). Each fences the domain (`reads`
/// purged when held); a fence that could not be completed is the run's
/// answer (the domain stays locked in this process).
pub(super) async fn signals(
    lifecycle: &Lifecycle,
    source: &Source,
    reads: Option<&GraphReads>,
) -> Option<Value> {
    let link = source.replica.state().link;
    let revoked = source
        .checkpoint()
        .is_ok_and(|c| c.scope == ScopeState::Revoked)
        || revocation_with(&subscribed_tables(), |sql, params| {
            Ok(source.replica.query(sql, params)?)
        })
        .is_ok_and(|r| r != Revocation::None);
    fence_on(lifecycle, link, revoked, reads).await
}

/// The fence a signal sets (owner decision 2026-11-12, H3): a revoked
/// subscription is a revocation, a refused link alone (the device's
/// credential refused, as after an attestation lapsed) a credential
/// fence; a revocation wins when both are seen. `None`: no signal.
pub(super) fn signal_cause(link: LinkState, revoked: bool) -> Option<FenceCause> {
    if revoked {
        Some(FenceCause::Revocation)
    } else if link == LinkState::Refused {
        Some(FenceCause::Credential)
    } else {
        None
    }
}

/// Fence the domain on the signals `link` and `revoked` show, from
/// their cause ([`signal_cause`]); a fence that could not be completed
/// is the run's answer.
pub(super) async fn fence_on(
    lifecycle: &Lifecycle,
    link: LinkState,
    revoked: bool,
    reads: Option<&GraphReads>,
) -> Option<Value> {
    let cause = signal_cause(link, revoked)?;
    lifecycle
        .revoke(reads, now_ms(), cause)
        .await
        .err()
        .map(|error| lifecycle_error(&error))
}

/// A fenced domain at `sync`: finish the cleanup, record the replica's
/// purge once seen, and unlock only with fresh authority (a successful
/// `read_status`, granted subscriptions and a new projection instance).
/// A credential fence needs no purge: the purge not yet observed blocks
/// only a revocation fence ([`Lifecycle::regrant`]).
/// The reads to go on with, or why the domain stays locked.
#[cfg(feature = "human-reads")]
async fn unfence(args: &Args, source: &Source, lifecycle: &Lifecycle) -> Result<GraphReads, Value> {
    let held = reads(args, source).map_err(|e| query_error(&e))?;
    lifecycle
        .resume(Some(&held), now_ms())
        .await
        .map_err(|e| lifecycle_error(&e))?;
    let revocation = revocation_with(&subscribed_tables(), |sql, params| {
        Ok(source.replica.query(sql, params)?)
    })
    .map_err(|e| fail("storage_unavailable", &e.to_string()))?;
    lifecycle
        .observe_purge(revocation, now_ms())
        .map_err(|e| lifecycle_error(&e))?;
    let checkpoint = source
        .checkpoint()
        .map_err(|e| fail("storage_unavailable", &e.to_string()))?;
    if checkpoint.scope != ScopeState::Granted {
        return Err(fail(
            "forbidden",
            "this domain is fenced after a revocation",
        ));
    }
    let remote = source.clone();
    let domain = args.database.clone();
    let status = tokio::task::spawn_blocking(move || remote.read_status(&domain))
        .await
        .map_err(|e| fail("sync_pending", &e.to_string()))?
        .map_err(|e| query_error(&e))?;
    // The revoked instance holds the projection's lock: drop it first.
    drop(held);
    let fresh = reads(args, source).map_err(|e| query_error(&e))?;
    lifecycle
        .regrant(&status, checkpoint, &fresh)
        .map_err(|e| lifecycle_error(&e))?;
    lifecycle
        .record_authority(&status.authority, now_ms())
        .map_err(|e| lifecycle_error(&e))?;
    Ok(fresh)
}

/// How often one pass over a queue looks at it again for the ties it kept anew.
const TIED_AGAIN: usize = 3;

/// [`Lifecycle::settle`], but a tie (D-69) another device was quicker with is no
/// edit to make again: what is left of it over what the server has then is kept
/// under an id of its own, in `kept`, before its conflict is let go of. A stop
/// between the two leaves both, and the second finds nothing left to do.
fn settled(
    lifecycle: &Lifecycle,
    client: &GraphClient,
    prepared: &Prepared,
    from: State,
    outcome: &GraphOutcome,
    kept: &mut bool,
) -> Result<State, String> {
    let id = &prepared.request().request_id;
    let settle = || {
        lifecycle
            .settle(id, from, outcome, now_ms())
            .map_err(|error| error.to_string())
    };
    let person = prepared.request().context_id.is_none();
    if !person || !matches!(outcome, GraphOutcome::Conflict { .. }) {
        return settle();
    }
    let Ok(change) = change::parse(&prepared.request().payload, normalise) else {
        return settle();
    };
    let left = crate::ui::ties::again(change.ops(), client).map_err(|error| error.to_string())?;
    let Some(left) = left else {
        return settle();
    };
    if !left.is_empty() {
        let anew = client
            .change(left, None)
            .and_then(|change| client.mint(&change))
            .map_err(|refusal| refusal.to_string())?;
        lifecycle
            .with_queue(|q| q.enqueue(&anew, now_ms()))
            .map_err(|error| error.to_string())?;
        *kept = true;
    }
    let state = settle()?;
    let _ = lifecycle.with_queue(|q| q.acknowledge(id));
    Ok(state)
}

/// Resolve or send one restored entry: its receipt first, the
/// identical request under its own id only when the one policy says
/// nothing is known of it ([`resume_sends`]: never after
/// `outcome_unresolved`, never on `graph_unavailable`) and the domain is
/// not locked. Every answer goes through the one policy
/// ([`Lifecycle::settle`]): a revoking one fences the domain before the answer.
pub(super) fn resume_one(
    lifecycle: &Lifecycle,
    client: &GraphClient,
    prepared: &Prepared,
    state: State,
    kept: &mut bool,
) -> Value {
    let id = prepared.request().request_id.clone();
    if state == State::AwaitingApproval {
        // An agent's, waiting for a person: never sent from here.
        return entry(&id, state, None, None);
    }
    let looked = match client.outcome(prepared, None) {
        Ok(outcome) => outcome,
        Err(error) => return entry(&id, state, None, Some(&error.to_string())),
    };
    let from = state;
    let state = match settled(lifecycle, client, prepared, from, &looked, kept) {
        Ok(state) => state,
        Err(error) => return entry(&id, from, None, Some(&error)),
    };
    let cause = looked.pending_cause();
    let agent = prepared.request().context_id.is_some();
    if !resume_sends(from, &looked, state, agent) {
        return entry(&id, state, cause, None);
    }
    if let Err(error) = lifecycle.gate() {
        return entry(&id, state, cause, Some(&error.to_string()));
    }
    // Offline: nothing starts, so the entry is not marked as sent.
    if let Err(error) = client.online() {
        return entry(&id, state, cause, Some(&error.to_string()));
    }
    let moved = match state {
        State::Submitting => lifecycle.with_queue(|q| q.retry(&id, "resent_same_id", now_ms())),
        from => {
            lifecycle.with_queue(|q| q.mark(&id, from, State::Submitting, Some("sent"), now_ms()))
        }
    };
    if let Err(error) = moved {
        return entry(&id, state, cause, Some(&error.to_string()));
    }
    let attempt = match client.send(prepared) {
        Ok(attempt) => attempt,
        Err(error) => return entry(&id, State::Submitting, None, Some(&error.to_string())),
    };
    let outcome = match client.outcome(prepared, Some(&attempt)) {
        Ok(outcome) => outcome,
        Err(error) => return entry(&id, State::Submitting, None, Some(&error.to_string())),
    };
    match settled(
        lifecycle,
        client,
        prepared,
        State::Submitting,
        &outcome,
        kept,
    ) {
        Ok(state) => entry(&id, state, outcome.pending_cause(), None),
        Err(error) => entry(&id, State::Submitting, None, Some(&error)),
    }
}

fn entry(id: &str, state: State, cause: Option<PendingCause>, error: Option<&str>) -> Value {
    json!({"request_id": id, "state": state.as_str(),
               "cause": cause.map(PendingCause::as_str), "error": error})
}

/// Resolve or send every open entry of the domain's queue ([`resume`]), one
/// pass at a time in this process ([`SENDING`]).
pub(super) async fn send_all(lifecycle: &Arc<Lifecycle>, source: &Source) -> Reply {
    let _sending = SENDING.lock().await;
    if let Some(error) = signals(lifecycle, source, None).await {
        return reply(error);
    }
    let (held, source) = (Arc::clone(lifecycle), source.clone());
    reply(
        match tokio::task::spawn_blocking(move || pass(&held, &source)).await {
            Ok(answer) => answer,
            Err(e) => fail("storage_unavailable", &e.to_string()),
        },
    )
}

/// One pass over the domain's queue, for whoever holds [`SENDING`]: a mark
/// whose file holds something else now is struck before it is sent, and what
/// arrived is looked at once more ([`written`](crate::written)). What is left of
/// a tie is kept on the way ([`settled`]) and goes with the same pass, looked at
/// as anything else is before it is sent.
pub(crate) fn pass(lifecycle: &Lifecycle, source: &Source) -> Value {
    let client = GraphClient::new(source.clone());
    let mut entries: Vec<Value> = Vec::new();
    let mut seen: BTreeSet<String> = BTreeSet::new();
    let mut failed = None;
    for _ in 0..TIED_AGAIN {
        let hold = if client.online().is_ok() {
            written::before(lifecycle, &client, source)
        } else {
            BTreeSet::new()
        };
        match resume(lifecycle, &client, &hold, &mut seen, &mut entries) {
            Ok(true) => {}
            Ok(false) => break,
            Err(error) => {
                failed = Some(lifecycle_error(&error));
                break;
            }
        }
    }
    if client.online().is_ok() {
        written::after(lifecycle, &client, source);
    }
    failed.unwrap_or_else(|| json!({"ok": true, "entries": entries}))
}

/// Resolve or send every open entry but those in `hold` and those `seen` in this
/// pass: what became of each goes into `entries`. Whether something was kept anew.
fn resume(
    lifecycle: &Lifecycle,
    client: &GraphClient,
    hold: &BTreeSet<String>,
    seen: &mut BTreeSet<String>,
    entries: &mut Vec<Value>,
) -> Result<bool, LifecycleError> {
    let mut kept = false;
    for restored in lifecycle.with_queue(|q| q.restore(client, now_ms()))? {
        let id = match &restored {
            Restored::Ready { prepared, .. } => &prepared.request().request_id,
            Restored::Suspended { request_id } | Restored::Corrupt { request_id } => request_id,
        };
        if !seen.insert(id.clone()) {
            continue;
        }
        entries.push(match restored {
            Restored::Ready { prepared, state }
                if hold.contains(&prepared.request().request_id) =>
            {
                entry(&prepared.request().request_id, state, None, None)
            }
            Restored::Ready { prepared, state } => {
                resume_one(lifecycle, client, &prepared, state, &mut kept)
            }
            Restored::Suspended { request_id } => entry(&request_id, State::Suspended, None, None),
            Restored::Corrupt { request_id } => json!({
                "request_id": request_id, "state": "corrupt",
                "error": "the stored request does not match its digest",
            }),
        });
    }
    Ok(kept)
}
/// Wait until the replica's link has made its first round and `ready`
/// holds, at most `limit`.
pub(super) async fn wait(
    source: &Source,
    limit: Duration,
    ready: impl Fn(&Source) -> bool,
) -> bool {
    use keeper_ports::LinkState;
    let started = Instant::now();
    loop {
        let link = source.replica.state().link;
        if matches!(link, LinkState::Connected) && ready(source) {
            return true;
        }
        if matches!(link, LinkState::Refused | LinkState::Closed) || started.elapsed() > limit {
            return false;
        }
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
}

/// The reasons an admission refuses a worker for this host or this
/// invocation (`projection_unavailable: <reason>`): no worker given or
/// found, no or another digest, no or another ledger, a target, rootfs,
/// ELF, process or launch environment the runtime class does not admit.
/// A worker that was admitted and then failed is operational.
pub fn missing_prerequisite(reason: &str) -> bool {
    matches!(reason, "worker.path" | "worker.digest" | "worker.ledger")
        || [
            "ledger.",
            "platform.",
            "macos.",
            "elf.",
            "rootfs.",
            "process.",
            "launch.",
        ]
        .iter()
        .any(|class| reason.starts_with(class))
}
