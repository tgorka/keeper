//! The Graph view, the node panel (Graph, Files, Notes) and the structure
//! view: the graph of each domain this device holds, read from the domain's
//! local replica, and a person's edits kept in its durable graph queue.
//!
//! Every decision and sentence is `keeper_graph::ui`'s; this file finds the
//! held domain's replica and queue and calls it. An edit is kept through
//! the graph module's `graph.enqueue` on the in-process dispatcher (the
//! runtime `wire::compose_runtime` builds, so its fences apply and its
//! queue file is the one the socket's writes use) and sent by
//! `graph.resume` from [`spawn_send_driver`] whenever the domain's link is
//! connected: an edit made offline waits on this device, survives a
//! restart and is sent when the link returns. Registered on every desktop;
//! the graph client is linked on macOS only, so elsewhere each command
//! answers `unsupported` and the view renders itself away.
//!
//! Edited by inspection: the shell crate does not build on the Linux dev
//! host, so CI's macOS job is this file's gate.

use keeper_core::vm::{IpcError, IpcErrorCode};
use keeper_graph_api::{
    GraphCollectionsVm, GraphDomainsVm, GraphEditResultVm, GraphEditVm, GraphNeighbourhoodVm,
    GraphNodeAnswerVm, GraphPendingVm, GraphSuggestField, GraphSuggestionsVm, GraphSyncLineVm,
};

fn failure(code: IpcErrorCode, message: impl Into<String>) -> IpcError {
    IpcError {
        code,
        message: message.into(),
        account_id: None,
        retriable: false,
    }
}

#[cfg(not(target_os = "macos"))]
fn unsupported<T>() -> Result<T, IpcError> {
    Err(failure(
        IpcErrorCode::Unsupported,
        "the graph is not part of this build",
    ))
}

#[cfg(target_os = "macos")]
mod linked {
    use std::collections::{BTreeMap, HashMap, HashSet};
    use std::path::PathBuf;
    use std::sync::{LazyLock, Mutex, PoisonError};
    use std::time::Duration;

    use keeper_core::platform::Platform as _;
    use keeper_core::vm::{IpcError, IpcErrorCode};
    use keeper_files::Files;
    use keeper_files_api::rows::Kind;
    use keeper_graph::protocol::file_ref::EntryKind;
    use keeper_graph::queue::{Binding, GraphQueue, Intent};
    use keeper_graph::ui::{self, Graph, Overlay, Remembered};
    use keeper_graph_api::{
        GraphCollectionsVm, GraphDomainVm, GraphDomainsVm, GraphEditResultVm, GraphEditVm,
        GraphNeighbourhoodVm, GraphNodeAnswerVm, GraphPendingVm, GraphSuggestField,
        GraphSuggestionsVm, GraphSyncLineVm,
    };
    use keeper_ports::server::ServerUrl;
    use keeper_ports::{LinkState, Source};
    use serde_json::json;

    use super::failure;

    /// How often the send driver looks at the queues when nothing woke it.
    const EVERY: Duration = Duration::from_secs(5);

    /// What this run remembers of the edits it kept, per domain, by request
    /// id: their summary and touches outlive the payload the queue deletes
    /// once an edit is resolved.
    static REMEMBERED: LazyLock<Mutex<HashMap<String, BTreeMap<String, Remembered>>>> =
        LazyLock::new(Mutex::default);

    /// The domains whose graph rows unit this run made sure of.
    static HELD_ROWS: LazyLock<Mutex<HashSet<String>>> = LazyLock::new(Mutex::default);
    /// Wakes the send driver at once (an edit was kept).
    static WAKE: LazyLock<tokio::sync::Notify> = LazyLock::new(tokio::sync::Notify::new);

    /// Held while an edit is planned and kept (enqueue, then the waiting
    /// edits it joins withdrawn), and by the send driver while it reads the
    /// queues; never across a send, so an edit never waits on the network.
    /// The driver also takes it for a moment before each `graph.resume`,
    /// which only waits out a keep already in progress: a keep may start
    /// right after, while that resume restores its snapshot and sends. So
    /// this lock orders nothing the queue relies on; a joined edit the
    /// driver takes meanwhile is handled by [`ui::keep`], and the queue's
    /// own transitions (an entry is first sent only from `queued`, and
    /// withdrawn only while it is not being sent) decide which of the two
    /// wins.
    static KEEPING: LazyLock<tokio::sync::Mutex<()>> = LazyLock::new(tokio::sync::Mutex::default);

    fn internal(message: impl Into<String>) -> IpcError {
        failure(IpcErrorCode::Internal, message)
    }

    fn data_dir() -> Result<PathBuf, IpcError> {
        crate::ipc::DesktopPlatform
            .data_dir()
            .map_err(|e| internal(e.to_string()))
    }

    async fn blocking<T: Send + 'static>(
        work: impl FnOnce() -> Result<T, IpcError> + Send + 'static,
    ) -> Result<T, IpcError> {
        tauri::async_runtime::spawn_blocking(work)
            .await
            .map_err(|e| internal(e.to_string()))?
    }

    /// The held domain's replica, its graph rows unit held.
    fn source(domain: &str) -> Result<Source, IpcError> {
        let hq = crate::hq_ipc::service()
            .ok_or_else(|| internal("the agents server is not started yet"))?;
        let source = hq
            .domain_link(domain)
            .map(|link| link.source)
            .ok_or_else(|| failure(IpcErrorCode::NotFound, format!("{domain} is not held here")))?;
        hold_rows(&source);
        Ok(source)
    }

    /// The `kg_graph` unit, which `keeper-files` already holds for a domain
    /// it opened; asked once a run here so a domain Files never opened shows
    /// its graph too.
    fn hold_rows(source: &Source) {
        let first = HELD_ROWS
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .insert(source.database.clone());
        if first {
            if let Err(error) = source.replica.subscribe(ui::rows_unit(&source.database)) {
                tracing::info!(domain = %source.database, %error, "graph: rows unit not held");
            }
        }
    }

    /// The domain's graph queue: the file the graph module opens; `None`
    /// while it does not exist (nothing was ever kept: it is not made here).
    fn queue(source: &Source) -> Result<Option<GraphQueue>, String> {
        let data_dir = data_dir().map_err(|e| e.message)?;
        let (server, state) = crate::wire::server_and_state(&data_dir);
        let path = ui::queue_file(&state, &source.database);
        if !path.exists() {
            return Ok(None);
        }
        let url = ServerUrl::parse(&server)
            .ok()
            .flatten()
            .ok_or_else(|| "storage_unavailable".to_owned())?;
        GraphQueue::open(&path, Binding::of(&url, source))
            .map(Some)
            .map_err(|e| e.code().to_owned())
    }

    fn intents(source: &Source) -> Result<Vec<Intent>, String> {
        match queue(source)? {
            Some(queue) => queue.intents().map_err(|e| e.code().to_owned()),
            None => Ok(Vec::new()),
        }
    }

    fn remembered(domain: &str) -> BTreeMap<String, Remembered> {
        REMEMBERED
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(domain)
            .cloned()
            .unwrap_or_default()
    }

    fn remember(domain: &str, kept: impl IntoIterator<Item = (String, Remembered)>) {
        REMEMBERED
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .entry(domain.to_owned())
            .or_default()
            .extend(kept);
    }

    fn forget(domain: &str, request_id: &str) {
        if let Some(kept) = REMEMBERED
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get_mut(domain)
        {
            kept.remove(request_id);
        }
    }

    /// This device's edits of the domain over `graph`, or why the queue
    /// could not be read (shown, and no edit is planned over it). The
    /// waiting edits this run did not know yet are remembered, so what
    /// they move outlives their payload once they are accepted.
    fn overlay(graph: &Graph<'_>, source: &Source) -> Overlay {
        match intents(source) {
            Ok(intents) => {
                let overlay = Overlay::new(graph, intents, &remembered(&source.database));
                remember(&source.database, overlay.learned());
                overlay
            }
            Err(code) => Overlay::unreadable(ui::queue_sentence(&code)),
        }
    }

    /// Let go of the records of the domain's settled edits (accepted ones
    /// the replica now holds, withdrawn ones another change holds).
    fn acknowledge_settled(graph: &Graph<'_>, source: &Source, overlay: &Overlay) {
        let settled = overlay.settled(graph);
        if settled.is_empty() {
            return;
        }
        if let Ok(Some(mut q)) = queue(source) {
            for request_id in settled {
                if q.acknowledge(&request_id).is_ok() {
                    forget(&source.database, &request_id);
                }
            }
        }
    }

    /// Where an entry of the domain is: `(drive, path)` by the manifest.
    fn placer(domain: &str) -> impl Fn(&str) -> Option<(String, String)> {
        let files: Option<Files> = crate::hq_ipc::service()
            .and_then(|hq| crate::files_readonly_ipc::open_cached(&hq, domain).ok());
        move |entry_id: &str| {
            let files = files.as_ref()?;
            let entry = files.entry(entry_id).ok()??;
            files.path_of(&entry).ok()
        }
    }

    /// What an entry of the domain is by the manifest (a folder's node is a
    /// `Collection`); `None` while the manifest does not know it.
    fn entry_kind(domain: &str) -> impl Fn(&str) -> Option<EntryKind> {
        let files: Option<Files> = crate::hq_ipc::service()
            .and_then(|hq| crate::files_readonly_ipc::open_cached(&hq, domain).ok());
        move |entry_id: &str| {
            let entry = files.as_ref()?.entry(entry_id).ok()??;
            Some(match entry.kind {
                Kind::Dir => EntryKind::Dir,
                Kind::File => EntryKind::File,
            })
        }
    }

    pub async fn domains() -> Result<GraphDomainsVm, IpcError> {
        blocking(|| {
            let Some(hq) = crate::hq_ipc::service() else {
                return Ok(GraphDomainsVm {
                    domains: Vec::new(),
                    sentence: Some("The agents server is not started yet.".to_owned()),
                });
            };
            let domains: Vec<GraphDomainVm> = hq
                .sources()
                .iter()
                .map(|source| {
                    hold_rows(source);
                    let graph = Graph::new(source.replica.as_ref(), &source.database);
                    ui::domain_vm(&graph, source.replica.state().link)
                })
                .collect();
            Ok(GraphDomainsVm {
                sentence: domains
                    .is_empty()
                    .then(|| "This device holds no domain yet.".to_owned()),
                domains,
            })
        })
        .await
    }

    pub async fn node(domain: String, node_id: String) -> Result<GraphNodeAnswerVm, IpcError> {
        blocking(move || {
            let source = source(&domain)?;
            let graph = Graph::new(source.replica.as_ref(), &domain);
            let overlay = overlay(&graph, &source);
            Ok(ui::node_answer(
                &graph,
                &overlay,
                &node_id,
                &placer(&domain),
            ))
        })
        .await
    }

    pub async fn node_of_entry(
        domain: String,
        entry_id: String,
    ) -> Result<GraphNodeAnswerVm, IpcError> {
        blocking(move || {
            let source = source(&domain)?;
            let graph = Graph::new(source.replica.as_ref(), &domain);
            let overlay = overlay(&graph, &source);
            let name = crate::hq_ipc::service()
                .and_then(|hq| crate::files_readonly_ipc::open_cached(&hq, &domain).ok())
                .and_then(|files| files.entry(&entry_id).ok().flatten())
                .map(|entry| entry.name);
            Ok(ui::entry_answer(
                &graph,
                &overlay,
                &entry_id,
                name.as_deref(),
                &placer(&domain),
            ))
        })
        .await
    }

    /// A note's node: `None` for a note that is not on a `keeper-files`
    /// drive (a git vault's note has no Graph panel).
    pub async fn node_of_note(
        vault_id: String,
        note_id: String,
    ) -> Result<Option<GraphNodeAnswerVm>, IpcError> {
        blocking(move || {
            if !crate::notes_files::is_files_id(&vault_id) {
                return Ok(None);
            }
            let (Some(held), Some(vault)) = (
                crate::files_drives::by_id(&vault_id),
                crate::notes_vault::vault(&vault_id),
            ) else {
                return Ok(None);
            };
            let Some(path) = crate::notes_vault::snapshot(&vault_id)
                .and_then(|snapshot| snapshot.by_id(&note_id).map(|entry| entry.path.clone()))
            else {
                return Ok(None);
            };
            let domain = held.domain.clone();
            let source = source(&domain)?;
            let graph = Graph::new(source.replica.as_ref(), &domain);
            let overlay = overlay(&graph, &source);
            let hq = crate::hq_ipc::service()
                .ok_or_else(|| internal("the agents server is not started yet"))?;
            let files = crate::files_readonly_ipc::open_cached(&hq, &domain).map_err(internal)?;
            let rel = crate::notes_files::drive_rel(&vault, &path);
            match files.resolve_path(&held.drive, &rel) {
                Ok(entry) => Ok(Some(ui::entry_answer(
                    &graph,
                    &overlay,
                    &entry.id,
                    Some(&entry.name),
                    &placer(&domain),
                ))),
                Err(_) => Ok(Some(GraphNodeAnswerVm {
                    domain,
                    node: None,
                    sentence: Some(
                        "This note has not reached its drive yet: it can have a node once it \
                         is uploaded."
                            .to_owned(),
                    ),
                    create_for_entry: None,
                    create_title: None,
                    archived_node: None,
                    queue_sentence: overlay.unreadable.clone(),
                })),
            }
        })
        .await
    }

    pub async fn neighbourhood(
        domain: String,
        node_id: String,
        depth: u32,
        limit: u32,
    ) -> Result<GraphNeighbourhoodVm, IpcError> {
        blocking(move || {
            let source = source(&domain)?;
            let graph = Graph::new(source.replica.as_ref(), &domain);
            let overlay = overlay(&graph, &source);
            let limit = usize::try_from(limit).unwrap_or(ui::MAX_STRUCTURE_NODES);
            Ok(ui::neighbourhood(&graph, &overlay, &node_id, depth, limit))
        })
        .await
    }

    pub async fn collections(
        domain: String,
        parent: Option<String>,
        limit: u32,
    ) -> Result<GraphCollectionsVm, IpcError> {
        blocking(move || {
            let source = source(&domain)?;
            let graph = Graph::new(source.replica.as_ref(), &domain);
            let limit = usize::try_from(limit).unwrap_or(ui::MAX_LIST);
            Ok(ui::collections(&graph, parent.as_deref(), limit))
        })
        .await
    }

    pub async fn suggest(
        domain: String,
        field: GraphSuggestField,
        text: String,
        kinds: Vec<String>,
        limit: u32,
    ) -> Result<GraphSuggestionsVm, IpcError> {
        blocking(move || {
            let source = source(&domain)?;
            let graph = Graph::new(source.replica.as_ref(), &domain);
            let overlay = overlay(&graph, &source);
            let limit = usize::try_from(limit).unwrap_or(ui::MAX_LIST);
            Ok(ui::suggest(&graph, &overlay, field, &text, &kinds, limit))
        })
        .await
    }

    pub async fn pending(domain: String) -> Result<GraphPendingVm, IpcError> {
        blocking(move || {
            let source = source(&domain)?;
            let graph = Graph::new(source.replica.as_ref(), &domain);
            let overlay = overlay(&graph, &source);
            Ok(ui::pending_vm(&domain, &overlay))
        })
        .await
    }

    pub async fn dismiss(domain: String, request_id: String) -> Result<GraphPendingVm, IpcError> {
        blocking(move || {
            let source = source(&domain)?;
            if let Some(mut q) =
                queue(&source).map_err(|code| internal(ui::queue_sentence(&code)))?
            {
                q.acknowledge(&request_id)
                    .map_err(|e| internal(ui::queue_sentence(e.code())))?;
            }
            forget(&domain, &request_id);
            let graph = Graph::new(source.replica.as_ref(), &domain);
            let overlay = overlay(&graph, &source);
            Ok(ui::pending_vm(&domain, &overlay))
        })
        .await
    }

    /// Plan the edit over the replica and the waiting edits, then keep it
    /// through the graph module ([`ui::keep`]: `graph.enqueue`, and the
    /// waiting edits it joins withdrawn); the send driver sends it. Held
    /// against the driver's scan of the queues; a send pass that already
    /// started may still take a joined edit meanwhile, which `ui::keep`
    /// answers.
    pub async fn edit(domain: String, edit: GraphEditVm) -> Result<GraphEditResultVm, IpcError> {
        let _keeping = KEEPING.lock().await;
        let planning_domain = domain.clone();
        let (planned, link) = blocking(move || {
            let source = source(&planning_domain)?;
            let graph = Graph::new(source.replica.as_ref(), &planning_domain);
            let overlay = overlay(&graph, &source);
            let mut mint = || ulid::Ulid::new().to_string();
            Ok((
                ui::plan(
                    &graph,
                    &overlay,
                    &edit,
                    &entry_kind(&planning_domain),
                    &mut mint,
                ),
                source.replica.state().link,
            ))
        })
        .await?;
        let planned = match planned {
            Ok(planned) => planned,
            Err(sentence) => {
                return Ok(GraphEditResultVm {
                    kept: false,
                    request_id: None,
                    sentence,
                    created_node: None,
                })
            }
        };
        let data_dir = data_dir()?;
        let (server, _) = crate::wire::server_and_state(&data_dir);
        let local = crate::wire::compose_graph(&data_dir).map_err(internal)?;
        let target = json!({"server": server, "domain": domain});
        let vm = ui::keep(&planned, link, &target, |op, input| local.call(op, input)).await;
        if let (true, Some(request_id)) = (vm.kept, &vm.request_id) {
            remember(
                &domain,
                [(
                    request_id.clone(),
                    Remembered {
                        summary: planned.summary.clone(),
                        moves: planned.moves.clone(),
                    },
                )],
            );
            WAKE.notify_one();
        }
        Ok(vm)
    }

    /// Send each domain's waiting edits while its link is connected, and
    /// let go of the settled ones.
    pub fn spawn_send_driver() {
        tauri::async_runtime::spawn(async {
            loop {
                tokio::select! {
                    () = WAKE.notified() => {}
                    () = tokio::time::sleep(EVERY) => {}
                }
                send_round().await;
            }
        });
    }

    /// One look at every held domain's queue (a domain that never kept an
    /// edit has no queue file and is skipped without making one).
    async fn send_round() {
        let Some(hq) = crate::hq_ipc::service() else {
            return;
        };
        let sources = hq.sources();
        let keeping = KEEPING.lock().await;
        let due = tauri::async_runtime::spawn_blocking(move || {
            sources
                .into_iter()
                .filter(|source| {
                    let graph = Graph::new(source.replica.as_ref(), &source.database);
                    let overlay = overlay(&graph, source);
                    if overlay.unreadable.is_some() {
                        return false;
                    }
                    acknowledge_settled(&graph, source, &overlay);
                    ui::should_send(source.replica.state().link, &overlay)
                })
                .collect::<Vec<Source>>()
        })
        .await
        .unwrap_or_default();
        drop(keeping);
        if due.is_empty() {
            return;
        }
        let Ok(data_dir) = data_dir() else {
            return;
        };
        let (server, _) = crate::wire::server_and_state(&data_dir);
        let local = match crate::wire::compose_graph(&data_dir) {
            Ok(local) => local,
            Err(error) => {
                tracing::warn!(%error, "graph: edits not sent, the graph module did not compose");
                return;
            }
        };
        for source in due {
            // The link may have dropped since: `graph.resume` would wait.
            if source.replica.state().link != LinkState::Connected {
                continue;
            }
            // Wait out a keep in progress (a keep may still start during
            // this pass; `ui::keep` answers a joined edit taken meanwhile).
            // Let go before the sends.
            drop(KEEPING.lock().await);
            let input = json!({"target": {"server": server, "domain": source.database}});
            if let Err(error) = local.call("graph.resume", input).await {
                tracing::info!(domain = %source.database, reason = %error.reason,
                    "graph: waiting edits not sent this round");
            }
            source.replica.sync_now();
        }
    }

    /// A domain's graph edits as the Sync pane's domain row says them.
    pub async fn sync_line(domain: String) -> Result<GraphSyncLineVm, IpcError> {
        blocking(move || {
            let source = source(&domain)?;
            let graph = Graph::new(source.replica.as_ref(), &domain);
            Ok(ui::sync_line(&overlay(&graph, &source)))
        })
        .await
    }
}

/// The domains this device holds, for the Graph view's picker.
#[tauri::command]
pub async fn graph_domains() -> Result<GraphDomainsVm, IpcError> {
    #[cfg(target_os = "macos")]
    return linked::domains().await;
    #[cfg(not(target_os = "macos"))]
    unsupported()
}

/// Node `node_id` of `domain`, from the replica, with this device's
/// waiting edits beside it.
#[tauri::command]
pub async fn graph_node(domain: String, node_id: String) -> Result<GraphNodeAnswerVm, IpcError> {
    #[cfg(target_os = "macos")]
    return linked::node(domain, node_id).await;
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (domain, node_id);
        unsupported()
    }
}

/// The node of a file or folder entry of `domain`, or that one can be made.
#[tauri::command]
pub async fn graph_node_of_entry(
    domain: String,
    entry_id: String,
) -> Result<GraphNodeAnswerVm, IpcError> {
    #[cfg(target_os = "macos")]
    return linked::node_of_entry(domain, entry_id).await;
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (domain, entry_id);
        unsupported()
    }
}

/// The node of a note on a `keeper-files` drive; `null` for any other note.
#[tauri::command]
pub async fn graph_node_of_note(
    vault_id: String,
    note_id: String,
) -> Result<Option<GraphNodeAnswerVm>, IpcError> {
    #[cfg(target_os = "macos")]
    return linked::node_of_note(vault_id, note_id).await;
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (vault_id, note_id);
        Ok(None)
    }
}

/// The structure view around `node_id`.
#[tauri::command]
pub async fn graph_neighbourhood(
    domain: String,
    node_id: String,
    depth: u32,
    limit: u32,
) -> Result<GraphNeighbourhoodVm, IpcError> {
    #[cfg(target_os = "macos")]
    return linked::neighbourhood(domain, node_id, depth, limit).await;
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (domain, node_id, depth, limit);
        unsupported()
    }
}

/// One level of the `contains` hierarchy (`parent` `null`: the top).
#[tauri::command]
pub async fn graph_collections(
    domain: String,
    parent: Option<String>,
    limit: u32,
) -> Result<GraphCollectionsVm, IpcError> {
    #[cfg(target_os = "macos")]
    return linked::collections(domain, parent, limit).await;
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (domain, parent, limit);
        unsupported()
    }
}

/// What a field offers for the typed text.
#[tauri::command]
pub async fn graph_suggest(
    domain: String,
    field: GraphSuggestField,
    text: String,
    kinds: Vec<String>,
    limit: u32,
) -> Result<GraphSuggestionsVm, IpcError> {
    #[cfg(target_os = "macos")]
    return linked::suggest(domain, field, text, kinds, limit).await;
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (domain, field, text, kinds, limit);
        unsupported()
    }
}

/// Keep one edit in the domain's graph queue (sent once the link is up).
#[tauri::command]
pub async fn graph_edit(domain: String, edit: GraphEditVm) -> Result<GraphEditResultVm, IpcError> {
    #[cfg(target_os = "macos")]
    return linked::edit(domain, edit).await;
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (domain, edit);
        unsupported()
    }
}

/// The domain's edits waiting to sync and the resolved ones not dismissed.
#[tauri::command]
pub async fn graph_pending(domain: String) -> Result<GraphPendingVm, IpcError> {
    #[cfg(target_os = "macos")]
    return linked::pending(domain).await;
    #[cfg(not(target_os = "macos"))]
    {
        let _ = domain;
        unsupported()
    }
}

/// A domain's graph edits as the Sync pane's domain row says them (how many
/// wait to reach the server, and why its queue is locked when it is).
#[tauri::command]
pub async fn graph_sync_line(domain: String) -> Result<GraphSyncLineVm, IpcError> {
    #[cfg(target_os = "macos")]
    return linked::sync_line(domain).await;
    #[cfg(not(target_os = "macos"))]
    {
        let _ = domain;
        unsupported()
    }
}

/// Let go of a resolved edit once its outcome was read.
#[tauri::command]
pub async fn graph_intent_dismiss(
    domain: String,
    request_id: String,
) -> Result<GraphPendingVm, IpcError> {
    #[cfg(target_os = "macos")]
    return linked::dismiss(domain, request_id).await;
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (domain, request_id);
        unsupported()
    }
}

/// Start sending the held domains' waiting graph edits (macOS; nothing
/// elsewhere).
pub fn spawn_send_driver() {
    #[cfg(target_os = "macos")]
    linked::spawn_send_driver();
}
