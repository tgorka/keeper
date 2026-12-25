//! Shell call site of `keeper-jobs` (story 122.4): the jobs of every domain
//! this device holds, as the jobs view renders them. Which domains, what
//! each job says and every sentence are `keeper-jobs`'; this opens each
//! domain the accounts module lists through [`Hq::domain_link`] — a domain
//! with no link here is not listed and nothing is asked of it (DF/OQ-16) —
//! and streams the view model again whenever the domains change or a
//! replica's rows, link or outbox move. It reads replicas only: no poll of
//! the server (122.4-AC2).

use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use keeper_core::vm::IpcError;
use keeper_hq_client::Hq;
use keeper_jobs::vm::JobsVm;
use keeper_jobs::{Jobs, QueueWatch};
use keeper_ports::ReplicaState;
use tauri::ipc::Channel;
use tokio::sync::watch;

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .ok()
        .and_then(|elapsed| u64::try_from(elapsed.as_millis()).ok())
        .unwrap_or_default()
}

/// Every domain the person holds that has a replica here, opened for its
/// jobs and subscribed, with that replica's state and queue streams.
type JobWatch = (watch::Receiver<ReplicaState>, ReplicaState, QueueWatch);

fn open_all(hq: &Hq) -> Vec<(Jobs, watch::Receiver<ReplicaState>, ReplicaState)> {
    let names: Vec<String> = hq
        .domains()
        .borrow()
        .domains
        .iter()
        .map(|entry| entry.name.clone())
        .collect();
    let now = now_ms();
    names
        .into_iter()
        .filter_map(|name| {
            let link = hq.domain_link(&name)?;
            let mut changes = link.source.replica.watch();
            let baseline = *changes.borrow_and_update();
            // Beside the files state (`<replica>.files`): `<replica>.jobs`.
            let jobs = Jobs::new(link.source, &link.state_dir.with_extension("jobs"));
            if let Err(error) = jobs.subscribe(now) {
                tracing::info!(domain = %name, %error, "jobs: a domain's jobs are not subscribed");
            }
            Some((jobs, changes, baseline))
        })
        .collect()
}

/// The view model of every held domain; a command still owed is sent
/// first, then each queue's watch baseline is taken before reading the
/// list so a concurrent cancel wakes the stream without re-waking on
/// this flush itself. A domain whose list cannot be read is left out and logged.
fn read(jobs: &[Jobs]) -> (JobsVm, Vec<QueueWatch>) {
    let now = now_ms();
    for domain in jobs {
        if let Err(error) = domain.flush(now) {
            tracing::info!(domain = %domain.domain(), %error, "jobs: the queue was not sent");
        }
    }
    let queues = jobs.iter().map(Jobs::queue_watch).collect();
    let (vm, errors) = keeper_jobs::list(jobs, now);
    for (domain, error) in errors {
        tracing::info!(%domain, %error, "jobs: a domain's list is not shown");
    }
    (vm, queues)
}

/// Aborts every replica forwarder when the stream loop wakes or is aborted on
/// unsubscribe.
struct AbortOnDrop(Vec<tauri::async_runtime::JoinHandle<()>>);

impl Drop for AbortOnDrop {
    fn drop(&mut self) {
        for handle in &self.0 {
            handle.abort();
        }
    }
}

/// Stream the person's jobs (122.4): at once, then on every change of the
/// domains or of a held replica's rows, link or outbox. Rust decides all
/// of it; this is a call site.
#[tauri::command]
pub async fn jobs_subscribe(
    channel: Channel<crate::hq_ipc::Relayed<JobsVm>>,
) -> Result<String, IpcError> {
    // Daemon mode (story E05 S2): keeperd's replicas, over the pair.
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    if crate::hq_ipc::in_daemon_mode() {
        return crate::relay::subscribe("jobs", serde_json::json!({}), move |item| {
            channel.send(crate::hq_ipc::Relayed::Pair(item)).is_ok()
        })
        .await;
    }
    let hq: Arc<Hq> = crate::hq_ipc::require()?;
    let start = move |_: String| {
        tauri::async_runtime::spawn(async move {
            let mut domains = hq.domains();
            let mut shown: Option<JobsVm> = None;
            loop {
                let opened = Arc::clone(&hq);
                let Ok((vm, replicas)) = tauri::async_runtime::spawn_blocking(move || {
                    let (jobs, replicas): (
                        Vec<Jobs>,
                        Vec<(watch::Receiver<ReplicaState>, ReplicaState)>,
                    ) = open_all(&opened)
                        .into_iter()
                        .map(|(job, changes, baseline)| (job, (changes, baseline)))
                        .unzip();
                    let (vm, queues) = read(&jobs);
                    let watches: Vec<JobWatch> = replicas
                        .into_iter()
                        .zip(queues)
                        .map(|((changes, baseline), queue)| (changes, baseline, queue))
                        .collect();
                    (vm, watches)
                })
                .await
                else {
                    return;
                };
                if shown.as_ref().is_none_or(|prev| !prev.same_display(&vm)) {
                    if channel
                        .send(crate::hq_ipc::Relayed::Here(vm.clone()))
                        .is_err()
                    {
                        return;
                    }
                    shown = Some(vm);
                }
                let (tx, mut rx) = tokio::sync::mpsc::channel::<()>(1);
                let forwards = AbortOnDrop(
                    replicas
                        .into_iter()
                        .map(|(changes, baseline, queue)| {
                            let tx = tx.clone();
                            tauri::async_runtime::spawn(keeper_jobs::forward_changes_with_queue(
                                baseline, changes, queue, tx,
                            ))
                        })
                        .collect(),
                );
                drop(tx);
                // With no replica the forwards' senders are gone at once: the
                // `Some` pattern then leaves only the domains to wait on.
                let domains_closed = tokio::select! {
                    changed = domains.changed() => changed.is_err(),
                    Some(()) = rx.recv() => false,
                };
                drop(forwards);
                if domains_closed {
                    return;
                }
            }
        })
    };
    Ok(crate::hq_ipc::keep(None, start))
}

/// End a [`jobs_subscribe`] stream. An unknown id is a no-op.
#[tauri::command]
pub fn jobs_unsubscribe(subscription_id: String) {
    crate::hq_ipc::end(&subscription_id);
}

/// Read-only check of a domain's node placement switch (`GET /<domain>/jobs/placement`)
/// for pre-form workflow submission eligibility (story 5.4, C5-REQ-12).
#[tauri::command]
pub async fn jobs_placement(domain: String) -> Result<keeper_jobs::vm::JobsPlacementVm, IpcError> {
    #[cfg(any(target_os = "macos", target_os = "linux"))]
    if crate::hq_ipc::in_daemon_mode() {
        return crate::relay::call_as("jobs_placement", serde_json::json!({ "domain": domain }))
            .await;
    }
    let hq: Arc<Hq> = crate::hq_ipc::require()?;
    Ok(hq.jobs_placement(&domain).await)
}
