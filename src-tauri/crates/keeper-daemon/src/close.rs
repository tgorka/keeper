//! One close check. Read durable queues off the async workers, then ask
//! about work a quit would interrupt as close to the reply as possible.
//! Nothing is started, written or waited for beyond a second.

use std::collections::BTreeSet;
use std::sync::Arc;

use keeper_app_api::{CloseBlockers, SafeToCloseVm, WaitingChanges};
use keeper_hq_client::{databases, DomainQueues, Hq};

#[derive(Clone)]
pub(crate) enum Window {
    Attached(crate::headless::CloseWindow),
    Embedded(Arc<dyn crate::Shell>),
}

impl Window {
    fn folder_changes(&self, domain: &str, queued: &BTreeSet<String>) -> Option<u32> {
        match self {
            Self::Attached(window) => window.drives.unsent(domain, queued),
            Self::Embedded(shell) => shell.folder_changes(domain, queued),
        }
    }
}

pub(crate) fn provider(hq: Option<Arc<Hq>>, window: Window) -> keeper_runtime::CloseProvider {
    Arc::new(move || {
        let hq = hq.clone();
        let window = window.clone();
        Box::pin(async move {
            let folders = window.clone();
            let waits = tokio::task::spawn_blocking(move || {
                let domains = hq?.domain_queues()?.into_iter();
                let waiting = domains.map(|domain| Some(counts(domain?, &folders)));
                Some(waiting.map(Option::unwrap_or_default).collect())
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

fn counts(domain: DomainQueues, window: &Window) -> WaitingChanges {
    let layout = keeper_files::Layout::under(&domain.files);
    // The saves whose bytes the server has not, each by its request. The folders are asked after
    // the queue: a save on its way from one to the other is counted twice, and never in neither.
    let puts = keeper_files::queue::Queue::new(layout.queue_file.clone()).load();
    let queued: Option<Vec<String>> = puts.ok().map(|puts| {
        let waiting = puts.into_iter().filter(|put| !put.landed);
        waiting.map(|put| put.request_id).collect()
    });
    let files = queued
        .as_ref()
        .and_then(|queued| u32::try_from(queued.len()).ok());
    let requests: BTreeSet<String> = queued.into_iter().flatten().collect();
    // What was written here for no server is in no drive.
    let folders = domain
        .name
        .as_deref()
        .map_or(Some(0), |name| window.folder_changes(name, &requests));
    let jobs = keeper_jobs::queue::Queue::new(domain.jobs.join(keeper_jobs::QUEUE_FILE));
    WaitingChanges {
        files,
        folders,
        graph: domain.graph.map_or(Some(0), |queue| {
            databases::unresolved_graph_intents_untouched(&queue).ok()
        }),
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
