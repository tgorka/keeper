//! One close check. Read durable queues off the async workers, then ask
//! about work a quit would interrupt as close to the reply as possible.
//! Nothing is started, written or waited for beyond a second.

use std::sync::Arc;

use keeper_app_api::{CloseBlockers, SafeToCloseVm, WaitingChanges};
use keeper_hq_client::{databases, DomainQueues, Hq};

#[derive(Clone)]
pub(crate) enum Window {
    Attached(crate::headless::CloseWindow),
    Embedded(Arc<dyn crate::Shell>),
}

pub(crate) fn provider(hq: Option<Arc<Hq>>, window: Window) -> keeper_runtime::CloseProvider {
    Arc::new(move || {
        let hq = hq.clone();
        let window = window.clone();
        Box::pin(async move {
            let waits = tokio::task::spawn_blocking(move || {
                let domains = hq?.domain_queues()?;
                Some(
                    domains
                        .into_iter()
                        .map(|domain| domain.map(counts).unwrap_or_default())
                        .collect(),
                )
            })
            .await
            .ok()
            .flatten();
            let facts = match window {
                Window::Attached(window) => window.facts().await,
                Window::Embedded(shell) => tokio::time::timeout(
                    std::time::Duration::from_secs(1),
                    tokio::task::spawn_blocking(move || shell.close_facts()),
                )
                .await
                .ok()
                .and_then(Result::ok)
                .unwrap_or_default(),
            };
            let blocks = CloseBlockers {
                recording: facts.recording,
                device_fetch: crate::device_source::here().map(|source| source.fetching()),
                unsaved_files: facts.unsaved_files,
                unsaved_drafts: facts.unsaved_drafts,
                transcription: facts.transcription,
                uploads: facts.uploads,
            };
            SafeToCloseVm::new(blocks, waits)
        })
    })
}

fn counts(domain: DomainQueues) -> WaitingChanges {
    let layout = keeper_files::Layout::under(&domain.files);
    let files = keeper_files::queue::Queue::new(layout.queue_file.clone());
    let jobs = keeper_jobs::queue::Queue::new(domain.jobs.join(keeper_jobs::QUEUE_FILE));
    WaitingChanges {
        files: files
            .load()
            .ok()
            .and_then(|puts| u32::try_from(puts.iter().filter(|put| !put.landed).count()).ok()),
        // The existing leave-domain reader treats a failed stat as absence.
        // Preserve I/O failures here, separately from a never-created queue.
        graph: domain
            .graph
            .try_exists()
            .ok()
            .and_then(|_| databases::unresolved_graph_intents(&domain.graph).ok()),
        jobs: jobs.load().ok().and_then(|kept| {
            u32::try_from(
                kept.commands
                    .iter()
                    .filter(|entry| entry.is_pending())
                    .count(),
            )
            .ok()
        }),
        outbox: u32::try_from(domain.outbox).ok(),
        live_drafts: layout
            .live_draft_count()
            .ok()
            .and_then(|n| u32::try_from(n).ok()),
    }
}
