//! Read, inspection, walk, search, Cypher, export and watch verbs.

use std::sync::Arc;
use std::time::Duration;

use keeper_graph_api as api;
use keeper_ports::{ReplicaError, Source};
use keeper_runtime_api::{Decide, ErrorCode, OpError, Read, Reply};
use serde_json::{json, Map, Value};

use super::context;
use super::edits::MOST_WORDS;
#[cfg(feature = "human-reads")]
use super::sync::{reader, reads};
use super::sync::{runtime, signals, wait};
use super::{blocking, fail, reply, unknown_domain, unknown_operation, Args, GraphFacade, Opened};
use crate::client::{GraphClient, GraphClientError};
use crate::lifecycle::Lifecycle;
use crate::protocol::walk;
use crate::protocol::wire::HistoryFilter;
use crate::protocol::worker::InspectEntity;
use crate::query::QueryError;
#[cfg(feature = "human-reads")]
use crate::query::{Completeness, Freshness, HumanReader, Inspected, QueryResult};
use crate::source::GraphSource;
#[cfg(feature = "human-reads")]
use crate::supervisor::Cancellation;

/// `read`, blocking on the replica, as an operation's answer.
async fn reading<T: serde::Serialize + Send + 'static>(
    read: impl FnOnce() -> Result<T, OpError> + Send + 'static,
) -> Reply {
    let answer = tokio::task::spawn_blocking(read).await.map_err(|e| {
        OpError::new(ErrorCode::Unavailable, "storage_unavailable", e.to_string())
    })??;
    serde_json::to_value(answer)
        .map_err(|e| OpError::new(ErrorCode::Internal, "internal", e.to_string()))
}

/// How long `graph.export` works before it says how far it is.
const EXPORT_TELLS: Duration = Duration::from_secs(1);
const EXPORT_GONE: &str = "This export is over, or keeper was closed meanwhile. Look at the \
     folder: with an index.md at its top it holds the whole bundle.";

fn answered(export: api::GraphExportVm) -> Reply {
    serde_json::to_value(export)
        .map_err(|e| OpError::new(ErrorCode::Internal, "internal", e.to_string()))
}

/// A journey read's refusal as the catalogue answers it.
pub(crate) fn river_error(error: crate::river::RiverError) -> OpError {
    match error {
        crate::river::RiverError::Unknown => unknown_domain(),
        crate::river::RiverError::NotHere => OpError::new(
            ErrorCode::Unavailable,
            "graph_unavailable",
            crate::ui::NOT_HERE,
        ),
        crate::river::RiverError::Replica(detail) => {
            OpError::new(ErrorCode::Unavailable, "storage_unavailable", detail)
        }
    }
}

/// `graph.query` and `graph.sync` need a person's reader; a build without
/// `human-reads` has none.
#[cfg(not(feature = "human-reads"))]
pub(super) fn no_human_reads() -> Value {
    fail(
        "projection_unavailable",
        "projection_unavailable: human_reads",
    )
}

pub(super) fn context_unavailable() -> OpError {
    OpError::new(ErrorCode::Unavailable, "unavailable", "Context unavailable")
}

fn context_row(source: &Source, operation: &str, params: Value) -> Option<Map<String, Value>> {
    let rows = source.replica.remote_query(operation, params).ok()?;
    let [row]: [_; 1] = rows.try_into().ok()?;
    Some(row)
}

fn check_context(source: &Source, execution_id: &str, revision: &str) -> Option<Value> {
    let row = context_row(
        source,
        "graph.context_check",
        json!({"version": 1, "execution_id": execution_id, "revision": revision}),
    )?;
    let answer: api::ContextCheckAnswer = serde_json::from_value(Value::Object(row)).ok()?;
    answer.allowed.then(|| json!(answer))
}

/// Only the execution goes to the snapshot endpoint. Recheck the exact
/// revision after building the page, before handing any data to the caller.
fn context_page(
    source: &Source,
    execution_id: &str,
    build: impl FnOnce(Map<String, Value>) -> Option<Value>,
) -> Option<Value> {
    let row = context_row(
        source,
        "graph.context_snapshot",
        json!({"version": 1, "execution_id": execution_id}),
    )?;
    let page = build(row)?;
    check_context(source, execution_id, page["revision"].as_str()?)?;
    Some(page)
}

impl GraphFacade {
    pub async fn query(&self, _: &Read, input: api::Query) -> Reply {
        let Opened {
            args,
            source,
            lifecycle,
        } = match self.open(&input.target) {
            Ok(opened) => opened,
            Err(error) => return reply(error),
        };
        reply(query(&args, &source, &lifecycle, &input).await)
    }

    pub async fn inspect(&self, _: &Read, input: api::Inspect) -> Reply {
        let Opened {
            args,
            source,
            lifecycle,
        } = match self.open(&input.target) {
            Ok(opened) => opened,
            Err(error) => return reply(error),
        };
        let entity = match input.entity.as_str() {
            "node" => InspectEntity::Node,
            "edge" => InspectEntity::Edge,
            "content" => InspectEntity::Content,
            _ => return reply(fail("query_unsupported", "entity is node, edge or content")),
        };
        // Where no worker is admitted (or no person's reader is built), the
        // typed reads answer, online only (A-20).
        let admitted = cfg!(feature = "human-reads") && runtime(&args).is_ok();
        if !admitted {
            if let Some(error) = signals(&lifecycle, &source, None).await {
                return reply(error);
            }
            if let Err(e) = lifecycle.gate() {
                return reply(query_error(&e));
            }
            let client = GraphClient::new(source);
            return inspect_typed(
                client,
                entity,
                input.id,
                input.include_archived,
                input.allow_stale,
                args.database,
            )
            .await;
        }
        reply(inspect_projection(&args, &source, &lifecycle, entity, &input).await)
    }

    pub async fn history(&self, _: &Read, input: api::Page) -> Reply {
        let Opened {
            source, lifecycle, ..
        } = match self.open(&input.target) {
            Ok(opened) => opened,
            Err(error) => return reply(error),
        };
        let client = GraphClient::new(source.clone());
        wait(&source, Duration::from_secs(30), |_| true).await;
        if let Some(error) = signals(&lifecycle, &source, None).await {
            return reply(error);
        }
        if let Err(e) = lifecycle.gate() {
            return reply(query_error(&e));
        }
        let (after, limit) = (input.after, input.limit);
        reply(
            match tokio::task::spawn_blocking(move || {
                client.history(&after, limit, &HistoryFilter::default())
            })
            .await
            {
                Ok(Ok(page)) => json!({"ok": true, "page": page}),
                Ok(Err(e)) => fail("refused", &e.to_string()),
                Err(e) => fail("storage_unavailable", &e.to_string()),
            },
        )
    }

    pub async fn unreviewed(&self, _: &Read, input: api::Page) -> Reply {
        let Opened {
            source, lifecycle, ..
        } = match self.open(&input.target) {
            Ok(opened) => opened,
            Err(error) => return reply(error),
        };
        let (after, limit) = (input.after, input.limit);
        reply(
            blocking(&source, &lifecycle, move |client, _| {
                match client.unreviewed(&after, limit) {
                    Ok(page) => json!({"ok": true, "page": page}),
                    Err(e) => fail("refused", &e.to_string()),
                }
            })
            .await,
        )
    }

    /// `graph.outline` (117.5): one page from the server, online only.
    pub async fn outline(&self, _: &Read, input: api::Outline) -> Reply {
        let Opened {
            source, lifecycle, ..
        } = match self.open(&input.target) {
            Ok(opened) => opened,
            Err(error) => return reply(error),
        };
        let api::Outline {
            collection,
            depth,
            after,
            limit,
            ..
        } = input;
        // Outside the read's bounds: refused at once, before any wait.
        if let Err(refusal) =
            walk::outline_params(None, collection.as_deref(), depth, after.as_deref(), limit)
        {
            return reply(fail(refusal.code(), "params"));
        }
        reply(
            blocking(&source, &lifecycle, move |client, _| {
                walked(client.outline(collection.as_deref(), depth, after.as_deref(), limit))
            })
            .await,
        )
    }

    /// `graph.neighbours` (117.5): one page from the server, online only;
    /// exactly one of `node` and `tag` names the subject.
    pub async fn neighbours(&self, _: &Read, input: api::Neighbours) -> Reply {
        let Opened {
            source, lifecycle, ..
        } = match self.open(&input.target) {
            Ok(opened) => opened,
            Err(error) => return reply(error),
        };
        let api::Neighbours {
            node,
            tag,
            direction,
            types,
            after,
            limit,
            ..
        } = input;
        if node.is_some() == tag.is_some() {
            return reply(fail("invalid_change", "one of node and tag"));
        }
        let direction = match direction {
            api::Direction::In => walk::Direction::In,
            api::Direction::Out => walk::Direction::Out,
            api::Direction::Both => walk::Direction::Both,
        };
        let subject = match (&node, &tag) {
            (Some(node), _) => walk::Subject::Node(node),
            (None, Some(tag)) => walk::Subject::Tag(tag),
            (None, None) => return reply(fail("invalid_change", "one of node and tag")),
        };
        if let Err(refusal) =
            walk::neighbours_params(None, subject, direction, &types, after.as_deref(), limit)
        {
            return reply(fail(refusal.code(), "params"));
        }
        reply(
            blocking(&source, &lifecycle, move |client, _| {
                let subject = match (&node, &tag) {
                    (Some(node), _) => walk::Subject::Node(node),
                    (None, Some(tag)) => walk::Subject::Tag(tag),
                    (None, None) => return fail("invalid_change", "one of node and tag"),
                };
                walked(client.neighbours(subject, direction, &types, after.as_deref(), limit))
            })
            .await,
        )
    }

    /// Use only the bound remote port. No queue, projection, flush or
    /// local fallback. Keep all failures indistinguishable at this boundary.
    async fn context_call(
        &self,
        target: api::Target,
        call: impl FnOnce(&Source) -> Option<Value> + Send + 'static,
    ) -> Reply {
        let (_, source) = self.bound(&target).map_err(|_| context_unavailable())?;
        if source.database != target.domain {
            return Err(context_unavailable());
        }
        let gated = self.door.is_some();
        tokio::task::spawn_blocking(move || {
            if gated && source.replica.arrears().behind {
                return Err(OpError::new(
                    ErrorCode::Unavailable,
                    keeper_private::BEHIND,
                    keeper_private::BEHIND_SENTENCE,
                ));
            }
            match call(&source) {
                Some(value) => Ok(value),
                None if gated && source.replica.arrears().behind => Err(OpError::new(
                    ErrorCode::Unavailable,
                    keeper_private::BEHIND,
                    keeper_private::BEHIND_SENTENCE,
                )),
                None => Err(context_unavailable()),
            }
        })
        .await
        .map_err(|_| context_unavailable())?
    }

    pub async fn context_map(&self, _: &Read, input: api::ContextMapInput) -> Reply {
        self.context_call(input.target.clone(), move |source| {
            context_page(source, &input.execution_id, |row| {
                serde_json::to_value(context::map(&input, row)?).ok()
            })
        })
        .await
    }

    pub async fn context_query(&self, _: &Read, input: api::ContextQueryInput) -> Reply {
        self.context_call(input.target.clone(), move |source| {
            context_page(source, &input.execution_id, |row| {
                serde_json::to_value(context::query(&input, row)?).ok()
            })
        })
        .await
    }

    pub async fn context_check(&self, _: &Read, input: api::ContextCheckInput) -> Reply {
        self.context_call(input.target, move |source| {
            check_context(source, &input.execution_id, &input.revision)
        })
        .await
    }

    /// `graph.river` (RJ/AD-3): one frame of the river map from the
    /// domain's replica, offline too.
    pub async fn river(&self, _: &Read, input: api::River) -> Reply {
        let (_, source) = self.bound(&input.target)?;
        let limits = api::RIVER_LIMITS;
        if input
            .sort
            .as_deref()
            .is_some_and(|s| !crate::river::sort_ok(s))
        {
            return Err(OpError::invalid_argument(
                "/sort",
                "updated, order, title, date or a property key",
            ));
        }
        if !(1..=limits.max_stones).contains(&input.budget) {
            return Err(OpError::invalid_argument(
                "/budget",
                format!("1 to {}", limits.max_stones),
            ));
        }
        if input
            .rows_per_stone
            .is_some_and(|rows| !(1..=limits.max_rows).contains(&rows))
        {
            return Err(OpError::invalid_argument(
                "/rows_per_stone",
                format!("1 to {}", limits.max_rows),
            ));
        }
        if input
            .page_size
            .is_some_and(|size| !(1..=crate::river::JOURNEY_MAX_PAGE).contains(&size))
        {
            return Err(OpError::invalid_argument(
                "/page_size",
                format!("1 to {}", crate::river::JOURNEY_MAX_PAGE),
            ));
        }
        let frame = tokio::task::spawn_blocking(move || crate::river::frame(&source, &input))
            .await
            .map_err(|e| {
                OpError::new(ErrorCode::Unavailable, "storage_unavailable", e.to_string())
            })?
            .map_err(river_error)?;
        serde_json::to_value(frame)
            .map_err(|e| OpError::new(ErrorCode::Internal, "internal", e.to_string()))
    }

    /// `graph.find` (RJ/AD-3): one page of a search, or of a collection's
    /// members, from the domain's replica, offline too.
    pub async fn find(&self, _: &Read, input: api::Find) -> Reply {
        let (_, source) = self.bound(&input.target)?;
        let parsed = crate::find::parse(&input)?;
        let page = tokio::task::spawn_blocking(move || crate::find::find(&source, &parsed))
            .await
            .map_err(|e| {
                OpError::new(ErrorCode::Unavailable, "storage_unavailable", e.to_string())
            })?
            .map_err(river_error)?;
        serde_json::to_value(page)
            .map_err(|e| OpError::new(ErrorCode::Internal, "internal", e.to_string()))
    }

    /// `graph.search` (JS/AD-1): what says or means some words in one
    /// domain, ranked by this device's index, or by names and properties
    /// alone where it keeps none. A person (`local`) has a place of their own
    /// among the searches that run; a call let go of ends its search.
    pub async fn search(&self, _: &Read, local: bool, input: api::Search) -> Reply {
        let (_, source) = self.bound(&input.target)?;
        crate::search::asked(source, input, self.inner.search.clone(), local).await
    }

    /// `graph.cypher` (JS/AD-4): one query that only reads, over the
    /// domain's replica, offline too. A person (`local`) has a place of their
    /// own among the queries that run; a call let go of ends its query.
    pub async fn cypher(&self, _: &Read, local: bool, input: api::Cypher) -> Reply {
        let (_, source) = self.bound(&input.target)?;
        crate::cypher::asked(source, input, self.inner.search.clone(), local).await
    }

    /// `graph.vocabulary` (JS/AD-6): the names a query can use here.
    pub async fn vocabulary(&self, _: &Read, input: api::Vocabulary) -> Reply {
        let (_, source) = self.bound(&input.target)?;
        reading(move || crate::vocabulary::vocabulary(&source)).await
    }

    /// `graph.level`: one node at the level named, with its members, from
    /// the domain's replica; a file's text through the files module's rules,
    /// and a live module as it is now.
    pub async fn level(&self, _: &Read, input: api::Level) -> Reply {
        let (_, source) = self.bound(&input.target)?;
        let (inner, texts, person) = (Arc::clone(&self.inner), self.texts(), self.door.is_none());
        reading(move || {
            let live = if person {
                &inner.live
            } else {
                &inner.live_for_others
            };
            let live = live.get_or_init(api::live::Live::default);
            crate::level::level(&source, &input, texts.as_deref(), Some(live))
        })
        .await
    }

    /// `graph.notes`: what the map says of a folder's Markdown files, from the
    /// domain's replica and with this device's edits waiting to sync.
    pub async fn notes(&self, _: &Read, input: api::Notes) -> Reply {
        let (binding, source) = self.bound(&input.target)?;
        if input.limit == 0 || input.limit > crate::ui::notes::MOST {
            return Err(OpError::invalid_argument("/limit", "1 to 2000"));
        }
        let (state, server) = (self.inner.config.state.clone(), binding.server.clone());
        reading(move || {
            crate::ui::notes::notes(&source, &state, &server, &input).map_err(river_error)
        })
        .await
    }

    /// `graph.rules`: what the rules of one place say, from the domain's replica
    /// with this device's waiting edits.
    pub async fn rules(&self, _: &Read, input: api::Rules) -> Reply {
        let (binding, source) = self.bound(&input.target)?;
        let (state, server) = (self.inner.config.state.clone(), binding.server.clone());
        let texts = self.texts();
        reading(move || {
            let graph = crate::ui::Graph::new(source.replica.as_ref(), &source.database);
            let overlay = crate::river::overlay(&graph, &source, &state, &server);
            let read = crate::ui::rules::read(&graph, &overlay, &input.node);
            let mut rules = read.map_err(|sentence| {
                if sentence == crate::ui::NO_NODE {
                    unknown_domain()
                } else {
                    OpError::new(ErrorCode::Unavailable, "graph_unavailable", sentence)
                }
            })?;
            if let Some(file) = rules.file.take_if(|_| input.copy) {
                let text = match &texts {
                    Some(texts) => {
                        texts.text(&server, &source.database, &file.entry_id, MOST_WORDS)
                    }
                    None => api::EntryText::Unreadable("no files are open here".to_owned()),
                };
                rules.file = Some(crate::ui::rules::copied(file, text));
            }
            Ok(rules)
        })
        .await
    }

    /// `graph.export` (D-96): a collection as an OKF 0.3 bundle in a folder of this
    /// computer. To everyone but the person at keeper's own window, the command
    /// line among them, there is no such operation. It answers after a moment how
    /// far it is, and goes on whether it is asked again or not.
    pub async fn export(&self, _: &Decide, local: bool, input: api::Export) -> Reply {
        use crate::ui::export::{self, Asked, Run};
        let okf = self.inner.okf.get().filter(|_| self.at_the_window(local));
        let okf = okf.ok_or_else(unknown_operation)?;
        let (id, run) = match input.run {
            Some(id) => {
                let run = export::asked_again(&id)
                    .ok_or_else(|| OpError::new(ErrorCode::NotFound, "unknown_run", EXPORT_GONE))?;
                (id, run)
            }
            None => {
                let (binding, source) = self.bound(&input.target)?;
                let server = binding.server.clone();
                let kinds = self.inner.editor.get();
                let asked = Asked {
                    kind: kinds.and_then(|kinds| kinds(&server, &source.database)),
                    source,
                    server,
                    state: self.inner.config.state.clone(),
                    collection: input.collection,
                    private: input.private,
                    look: input.look,
                    documents: self.inner.documents,
                    files: self.inner.texts.clone(),
                    okf: Arc::clone(okf),
                };
                let folder = input.folder.clone();
                let looked = tokio::task::spawn_blocking(move || {
                    export::admit(&asked, &folder).map(|chosen| (asked, chosen))
                });
                let looked = looked.await.map_err(|error| {
                    OpError::new(ErrorCode::Internal, "internal", error.to_string())
                })?;
                let (asked, chosen) = match looked {
                    Ok(started) => started,
                    Err(sentence) => {
                        return answered(api::GraphExportVm {
                            sentence,
                            folder: input.folder,
                            ..api::GraphExportVm::default()
                        })
                    }
                };
                let run = Arc::new(Run::of(chosen.path.clone(), input.look));
                let Some(id) = export::under_way(Arc::clone(&run)) else {
                    return answered(api::GraphExportVm {
                        sentence: export::AT_WORK.to_owned(),
                        folder: input.folder,
                        ..api::GraphExportVm::default()
                    });
                };
                let own = Arc::clone(&run);
                tokio::spawn(async move {
                    let at_work = Arc::clone(&own);
                    let work = move || export::export(&asked, &chosen, &at_work);
                    let done = tokio::task::spawn_blocking(work).await;
                    own.end(done.unwrap_or_else(|_| {
                        own.stopped("something in keeper went wrong", Vec::new())
                    }));
                });
                (id, run)
            }
        };
        let ended = run.ended.notified();
        tokio::pin!(ended);
        ended.as_mut().enable();
        if run.answer().is_none() {
            let _ = tokio::time::timeout(EXPORT_TELLS, ended).await;
        }
        match run.answer() {
            Some(done) => {
                export::told(&id);
                answered(done)
            }
            None => answered(run.now(&id)),
        }
    }

    /// `graph.watch` (RJ/AD-3, KD/AD-9): a tick after each commit that
    /// changes the domain's graph rows, from its replica; a domain not
    /// bound here is the stream's one answer.
    pub fn watch(
        &self,
        _: &Read,
        input: api::Watch,
    ) -> keeper_runtime_api::BoxStream<'static, Reply> {
        match self.bound(&input.target) {
            Ok((_, source)) => crate::watch::watch(source),
            Err(error) => keeper_runtime_api::stream_error(error),
        }
    }

    /// `graph.view_node` (RJ/AD-3): the inspector's model of one node from
    /// the domain's replica, with this device's edits waiting to sync.
    pub async fn view_node(&self, _: &Read, input: api::ViewNode) -> Reply {
        let (binding, source) = self.bound(&input.target)?;
        let state = self.inner.config.state.clone();
        let server = binding.server.clone();
        let node = tokio::task::spawn_blocking(move || {
            crate::river::view_node(&source, &state, &server, &input.node)
        })
        .await
        .map_err(|e| OpError::new(ErrorCode::Unavailable, "storage_unavailable", e.to_string()))?
        .map_err(river_error)?;
        serde_json::to_value(node)
            .map_err(|e| OpError::new(ErrorCode::Internal, "internal", e.to_string()))
    }

    pub async fn status(&self, _: &Read, input: api::TargetOnly) -> Reply {
        let Opened {
            args,
            source,
            lifecycle,
        } = match self.open(&input.target) {
            Ok(opened) => opened,
            Err(error) => return reply(error),
        };
        let head = source.prefix_batch(0, 0).map(|b| b.head);
        let checkpoint = source.checkpoint();
        let runtime = runtime(&args).map(|_| ()).map_err(|e| e.to_string());
        let fence = lifecycle
            .fence()
            .map(|f| f.map(|f| format!("{f:?}").to_lowercase()));
        let counts = lifecycle.counts().map(|counts| {
            counts
                .into_iter()
                .map(|(state, n)| (state.as_str().to_owned(), json!(n)))
                .collect::<serde_json::Map<_, _>>()
        });
        reply(json!({
            "ok": true,
            "head": head.ok().flatten(),
            "checkpoint": checkpoint.ok().map(|c| json!({"scope": format!("{:?}", c.scope).to_lowercase(), "cursor": c.cursor})),
            "runtime": match runtime { Ok(()) => json!("admitted"), Err(e) => json!(e) },
            "fence": fence.ok().flatten(),
            "queue": counts.ok(),
        }))
    }
}

#[cfg(feature = "human-reads")]
async fn query(
    args: &Args,
    source: &Source,
    lifecycle: &Arc<Lifecycle>,
    input: &api::Query,
) -> Value {
    let cancel = Cancellation::default();
    let reads = match reads(args, source) {
        Ok(reads) => reads,
        Err(e) => return query_error(&e),
    };
    if let Some(error) = signals(lifecycle, source, Some(&reads)).await {
        return error;
    }
    match reader(&reads, source, lifecycle) {
        Ok(reader) => {
            let freshness = if input.allow_stale {
                Freshness::AllowStale
            } else {
                Freshness::Current
            };
            match reader
                .query(&input.source, input.params.as_bytes(), freshness, &cancel)
                .await
            {
                Ok(r) => result(&r, json!(r.rows)),
                Err(e) => query_error(&e),
            }
        }
        Err(e) => query_error(&e),
    }
}

#[cfg(not(feature = "human-reads"))]
async fn query(_: &Args, _: &Source, _: &Arc<Lifecycle>, _: &api::Query) -> Value {
    no_human_reads()
}

#[cfg(feature = "human-reads")]
async fn inspect_projection(
    args: &Args,
    source: &Source,
    lifecycle: &Arc<Lifecycle>,
    entity: InspectEntity,
    input: &api::Inspect,
) -> Value {
    let cancel = Cancellation::default();
    let freshness = if input.allow_stale {
        Freshness::AllowStale
    } else {
        Freshness::Current
    };
    let reads = match reads(args, source) {
        Ok(reads) => reads,
        Err(e) => return query_error(&e),
    };
    if let Some(error) = signals(lifecycle, source, Some(&reads)).await {
        return error;
    }
    let reader = match reader(&reads, source, lifecycle) {
        Ok(reader) => reader,
        Err(e) => return query_error(&e),
    };
    let lookup = document_lookup(GraphClient::new(source.clone()));
    inspected(
        &reader,
        entity,
        &input.id,
        input.include_archived,
        freshness,
        lookup,
        &cancel,
    )
    .await
}

/// What a composed inspection reads outside the projection: the current
/// revision of document entry `entry_id` as the server's files read rule
/// shows it to the person ([`GraphClient::document`]); run on a blocking
/// thread.
#[cfg(feature = "human-reads")]
pub(crate) type DocumentLookup =
    Box<dyn FnOnce(String) -> Result<Option<String>, GraphClientError> + Send>;

/// The worker's [`DocumentLookup`] over `client`'s `files.resolve`.
#[cfg(feature = "human-reads")]
pub(crate) fn document_lookup(client: GraphClient) -> DocumentLookup {
    Box::new(move |entry_id: String| Ok(client.document(&entry_id)?.map(|d| d.revision)))
}

/// `graph.inspect` over the projection: the entity, then its mark's inputs
/// (review R1, R2).
/// - Every projection read of the composition runs under the caller's
///   `freshness`, at the entity's `graph_seq` (else `projection_moved`),
///   and the answer's completeness is the weakest of its parts'.
/// - The document lookup runs before the composition's last projection
///   read, so that read's delivery gate (no fence, the server's read
///   authority now the generation's, the offline conditions) has the last
///   word: a revocation during the lookup refuses the inspect and fences
///   the domain, as any read's does.
/// - A lookup the server refused is the inspect's refusal; one that did not
///   reach the server leaves the staleness unknown only where the caller
///   allowed a stale answer (which it then is), and is `sync_pending`
///   otherwise.
#[cfg(feature = "human-reads")]
pub(crate) async fn inspected(
    reader: &HumanReader,
    entity: InspectEntity,
    id: &str,
    include_archived: bool,
    freshness: Freshness,
    lookup: DocumentLookup,
    cancel: &Cancellation,
) -> Value {
    let r = match reader
        .inspect(entity, id, include_archived, freshness, cancel)
        .await
    {
        Ok(r) => r,
        Err(e) => return query_error(&e),
    };
    let mut completeness = r.completeness;
    let generated = match &r.rows {
        None | Some(Inspected::Edge(_)) => Value::Null,
        Some(Inspected::Node(v)) => {
            match projection_reading(reader, &v.image, r.graph_seq, freshness, lookup, cancel).await
            {
                Ok((reading, part)) => {
                    completeness = weakest(completeness, part);
                    serde_json::to_value(reading).unwrap_or(Value::Null)
                }
                Err(error) => return error,
            }
        }
        Some(Inspected::Content(c)) => {
            if crate::marks::is_note(c) {
                Value::Null
            } else {
                let owner = match c.get("owner_node_id").and_then(Value::as_str) {
                    Some(owner_id) => {
                        match secondary(
                            reader,
                            InspectEntity::Node,
                            owner_id,
                            r.graph_seq,
                            freshness,
                            cancel,
                        )
                        .await
                        {
                            Ok((rows, part)) => {
                                completeness = weakest(completeness, part);
                                match rows {
                                    Some(Inspected::Node(v)) => Some(v.image),
                                    _ => None,
                                }
                            }
                            Err(error) => return error,
                        }
                    }
                    None => None,
                };
                content_mark(c, owner.as_ref())
            }
        }
    };
    let rows = match &r.rows {
        None => Value::Null,
        Some(Inspected::Node(v)) => {
            json!({"image": v.image, "tags": v.tags})
        }
        Some(Inspected::Edge(e) | Inspected::Content(e)) => json!(e),
    };
    let mut doc = result(&QueryResult { completeness, ..r }, rows);
    if let Some(obj) = doc.as_object_mut() {
        obj.insert("generated".to_owned(), generated);
    }
    doc
}

/// The weaker of two reads' completeness: a stale part makes the whole
/// stale.
#[cfg(feature = "human-reads")]
fn weakest(a: Completeness, b: Completeness) -> Completeness {
    if a == Completeness::Stale || b == Completeness::Stale {
        Completeness::Stale
    } else {
        Completeness::Current
    }
}

/// A composed inspection's further projection read of `id`, under the
/// caller's `freshness` and its own delivery gate, at the entity's
/// position `graph_seq`: its rows and completeness.
#[cfg(feature = "human-reads")]
async fn secondary(
    reader: &HumanReader,
    entity: InspectEntity,
    id: &str,
    graph_seq: u64,
    freshness: Freshness,
    cancel: &Cancellation,
) -> Result<(Option<Inspected>, Completeness), Value> {
    let found = reader
        .inspect(entity, id, true, freshness, cancel)
        .await
        .map_err(|e| query_error(&e))?;
    if found.graph_seq != graph_seq {
        return Err(moved());
    }
    Ok((found.rows, found.completeness))
}

#[cfg(not(feature = "human-reads"))]
async fn inspect_projection(
    _: &Args,
    _: &Source,
    _: &Arc<Lifecycle>,
    _: InspectEntity,
    _: &api::Inspect,
) -> Value {
    no_human_reads()
}

/// A mark's input read at another projection position than its entity's:
/// refused rather than read across two snapshots.
#[cfg(feature = "human-reads")]
fn moved() -> Value {
    fail(
        "projection_moved",
        "the graph moved while the entity was read; read it again",
    )
}

/// The most members of a folder one query of the projection answers.
#[cfg(feature = "human-reads")]
const MEMBERS: usize = crate::protocol::profile::MAX_ROWS;

/// What the members of the folder `node` say now, from the projection at
/// `graph_seq`, and that read's completeness. `None` when they cannot all be
/// known: the folder is not active, they are more than one answer holds, or the
/// query passed another of its limits.
#[cfg(feature = "human-reads")]
async fn projected_members(
    reader: &HumanReader,
    node: &Map<String, Value>,
    graph_seq: u64,
    freshness: Freshness,
    cancel: &Cancellation,
) -> Result<(Option<String>, Completeness), Value> {
    // The projection's relations hold active nodes alone.
    if node.get("lifecycle").and_then(Value::as_str) != Some("active") {
        return Ok((None, Completeness::Current));
    }
    let source = format!(
        "MATCH (f)-[:contains]->(m) WHERE f.id = $folder AND m.description IS NOT NULL \
         RETURN m.id AS id, m.description AS description LIMIT {MEMBERS}"
    );
    let folder = json!({"folder": node.get("id")}).to_string();
    let found = match reader
        .query(&source, folder.as_bytes(), freshness, cancel)
        .await
    {
        Ok(found) => found,
        Err(QueryError::Limit) => return Ok((None, Completeness::Current)),
        Err(error) => return Err(query_error(&error)),
    };
    if found.graph_seq != graph_seq {
        return Err(moved());
    }
    if found.rows.len() >= MEMBERS {
        return Ok((None, found.completeness));
    }
    let text = |row: &Map<String, Value>, key: &str| {
        let value = row.get(key).and_then(Value::as_str);
        value.unwrap_or_default().to_owned()
    };
    let said: std::collections::BTreeMap<String, String> = found
        .rows
        .iter()
        .map(|row| (text(row, "id"), text(row, "description")))
        .collect();
    let said = said.iter().map(|(id, text)| (id.as_str(), text.as_str()));
    let digest = crate::protocol::generated::members_digest(said);
    Ok((Some(digest), found.completeness))
}

/// The one rule over `node`, a node image the projection answered at
/// `graph_seq`, and the completeness of its inputs' reads ([`inspected`]):
/// the document's current revision first, from `lookup`, or what a folder's
/// members say ([`projected_members`]), then the summary
/// content from the same projection at the same position (for a node with
/// a document and no summary, the node again), the composition's last
/// delivery gate.
#[cfg(feature = "human-reads")]
async fn projection_reading(
    reader: &HumanReader,
    node: &Map<String, Value>,
    graph_seq: u64,
    freshness: Freshness,
    lookup: DocumentLookup,
    cancel: &Cancellation,
) -> Result<(crate::marks::Reading, Completeness), Value> {
    use crate::protocol::generated::{
        is_describe, is_from_members, read_node, source_doc, summary_ref,
    };
    if !is_describe(node) {
        return Ok((read_node(node, None, None, None), Completeness::Current));
    }
    let mut completeness = Completeness::Current;
    let members = if is_from_members(node) {
        let (members, part) = projected_members(reader, node, graph_seq, freshness, cancel).await?;
        completeness = part;
        members
    } else {
        None
    };
    let doc = source_doc(node);
    let document = match &doc {
        None => Ok(None),
        Some(doc) => {
            let entry_id = doc.entry_id.clone();
            let looked = tokio::task::spawn_blocking(move || lookup(entry_id))
                .await
                .map_err(|e| fail("storage_unavailable", &e.to_string()))?;
            match looked {
                Err(error) if error.is_unreached() => {
                    if freshness == Freshness::Current {
                        return Err(query_error(&QueryError::SyncPending));
                    }
                    completeness = Completeness::Stale;
                    Ok(None)
                }
                // A refusal is answered after the gate below, which fences
                // the domain when the server's authority is gone.
                looked => looked,
            }
        }
    };
    let last = match (summary_ref(node), &doc) {
        (Some((id, _)), _) => Some((InspectEntity::Content, id)),
        (None, Some(_)) => node
            .get("id")
            .and_then(Value::as_str)
            .map(|id| (InspectEntity::Node, id.to_owned())),
        (None, None) => None,
    };
    // The last read runs whatever the document's answer (its gate fences
    // the domain when the server's authority is gone), but a refused
    // document is the answer even when that read fails: an unreachable or
    // no longer eligible reader never replaces the refusal.
    let read = match last {
        Some((entity, id)) => {
            Some(secondary(reader, entity, &id, graph_seq, freshness, cancel).await)
        }
        None => None,
    };
    let document = document.map_err(|error| fail("forbidden", &error.to_string()))?;
    let mut summary = None;
    if let Some(read) = read {
        let (rows, part) = read?;
        completeness = weakest(completeness, part);
        if let Some(Inspected::Content(content)) = rows {
            summary = Some(content);
        }
    }
    Ok((
        read_node(
            node,
            summary.as_ref(),
            document.as_deref(),
            members.as_deref(),
        ),
        completeness,
    ))
}

/// `graph.inspect` through the typed reads (A-20): online only, rows shaped
/// as the projection gives them (`{"image", "tags"}` for a node); a stale
/// read is not offered here.
pub async fn inspect_typed(
    client: GraphClient,
    entity: InspectEntity,
    id: String,
    include_archived: bool,
    allow_stale: bool,
    domain: String,
) -> Reply {
    if allow_stale {
        return Err(OpError::invalid_argument(
            "allow_stale",
            "a stale read needs the projection, which this host does not admit",
        ));
    }
    if let Err(error) = client.online() {
        return Err(OpError::new(
            ErrorCode::Unavailable,
            "offline",
            error.to_string(),
        ));
    }
    // The mark's inputs come from the same server reads as the entity,
    // never from this device's replica (`crate::marks`); a read of them that
    // fails is the answer, as the entity's own would be.
    let answer = tokio::task::spawn_blocking(move || match entity {
        InspectEntity::Node => match client.get_node(&id, include_archived)? {
            None => Ok(None),
            Some(v) => {
                let reading = crate::marks::node_reading(&client, &v.image)?;
                let generated = serde_json::to_value(reading).unwrap_or(Value::Null);
                Ok(Some((json!({"image": v.image, "tags": v.tags}), generated)))
            }
        },
        InspectEntity::Edge => client
            .get_edge(&id, include_archived)
            .map(|edge| edge.map(|e| (Value::Object(e), Value::Null))),
        InspectEntity::Content => match client.get_content(&id, include_archived)? {
            None => Ok(None),
            Some(c) if crate::marks::is_note(&c) => Ok(Some((Value::Object(c), Value::Null))),
            Some(c) => {
                let owner = match c.get("owner_node_id").and_then(Value::as_str) {
                    Some(owner_id) => client.get_node(owner_id, true)?.map(|v| v.image),
                    None => None,
                };
                let generated = content_mark(&c, owner.as_ref());
                Ok(Some((Value::Object(c), generated)))
            }
        },
    })
    .await
    .map_err(|e| OpError::new(ErrorCode::Internal, "storage_unavailable", e.to_string()))?;
    match answer {
        Ok(found) => {
            let (rows, generated) = found.unwrap_or((Value::Null, Value::Null));
            Ok(json!({
                "ok": true,
                "rows": rows,
                "generated": generated,
                "domain": domain,
                "source": "typed_reads",
            }))
        }
        Err(GraphClientError::Offline) => Err(OpError::new(
            ErrorCode::Unavailable,
            "offline",
            GraphClientError::Offline.to_string(),
        )),
        // A replica still connecting (`online` admits `Connecting`) or not
        // syncing, or a query nothing came back for: the server was not
        // reached, so the read is unavailable, not refused. `Unheard`'s
        // `retryable` is the client's word on asking again now.
        Err(GraphClientError::Replica(
            error @ (ReplicaError::NotSyncing | ReplicaError::Closed),
        )) => Err(OpError::new(
            ErrorCode::Unavailable,
            "offline",
            error.to_string(),
        )),
        Err(GraphClientError::Replica(ReplicaError::Unheard {
            code,
            message,
            retryable,
        })) => Err(OpError::new(
            ErrorCode::Unavailable,
            "offline",
            format!("{code}: {message}"),
        )
        .retryable(retryable)),
        Err(error) => Err(OpError::new(
            ErrorCode::Refused,
            "refused",
            error.to_string(),
        )),
    }
}

/// The `generated` member of `graph.inspect` for a content image: its
/// origin (a marked content, `in_use` while its owner still names it) and,
/// apart from it, whether it is its owner's generated summary now by *How a
/// reader tells* (`summary`). A person-edited summary is model-written and in
/// use, but not a generated summary (117.3-AC4, AC17). A generated summary
/// made from a conversation says so (`conversation`, absent otherwise).
pub(super) fn content_mark(
    content: &Map<String, Value>,
    owner: Option<&Map<String, Value>>,
) -> Value {
    use crate::protocol::generated::read_node;
    use crate::protocol::walk::GeneratedField;
    if crate::marks::is_note(content) {
        return Value::Null;
    }
    let in_use = match (owner, content.get("id").and_then(Value::as_str)) {
        (Some(node), Some(id)) => crate::marks::names_content(node, id),
        _ => false,
    };
    let reading = owner.map(|node| read_node(node, Some(content), None, None));
    let summary = reading
        .as_ref()
        .is_some_and(|reading| reading.has(GeneratedField::Summary));
    let mut mark = json!({"in_use": in_use, "summary": summary});
    if summary && reading.is_some_and(|reading| reading.conversation) {
        mark["conversation"] = json!(true);
    }
    mark
}

/// A walking read's answer: the server's page, or why there is none. With
/// no server reached it is `unavailable`, never a guess from the replica.
fn walked(page: Result<walk::Page, GraphClientError>) -> Value {
    match page {
        Ok(page) => json!({"ok": true, "page": page}),
        Err(GraphClientError::Refused(refusal)) => fail(refusal.code(), "params"),
        Err(
            e @ (GraphClientError::Offline
            | GraphClientError::Replica(
                ReplicaError::NotSyncing | ReplicaError::Closed | ReplicaError::Unheard { .. },
            )),
        ) => fail("unavailable", &e.to_string()),
        Err(e) => fail("refused", &e.to_string()),
    }
}

pub(super) fn query_error(error: &QueryError) -> Value {
    fail(error.code(), &error.to_string())
}

#[cfg(feature = "human-reads")]
fn result<T>(r: &QueryResult<T>, rows: Value) -> Value {
    json!({
        "ok": true, "rows": rows, "domain": r.domain, "graph_seq": r.graph_seq,
        "checkpoint": r.checkpoint, "contract_schema": r.contract_schema,
        "projection_version": r.projection_version, "engine": r.engine,
        "completeness": format!("{:?}", r.completeness).to_lowercase(),
    })
}
