//! What is marked private, for a verb this program runs in its own process
//! (`--state`). There is no telling a person's command line from an agent's, so it
//! hears what a caller on keeper's socket hears: nothing of such a note in a list,
//! one sentence when it is asked for by name, and no change to it but a proposal.
//!
//! The socket's own rule is the dispatcher's; this is the same one for the calls
//! that pass none.

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use keeper_files::module::{FilesBinding, FilesModule};
use keeper_files::{Files, Layout};
use keeper_ports::{LinkState, Source, Unit};
use keeper_private::{Door, CODE, SENTENCE, UNREAD};
use keeper_runtime::{LocalDispatcher, Relayed};
use keeper_runtime_api::{
    Door as WireDoor, Effect, ErrorCode, OpError, OperationSpec, Private, ProposalForm, Reply,
    Scope,
};
use serde_json::{json, Value};

/// Where the state keeps what each text said of itself (`keeper_private`).
pub(crate) const PRIVATE_DB: &str = "private.db";

/// The door of a state whose files `bindings` open: what each text says is kept
/// beside its replicas.
pub(crate) fn door(state: &Path, bindings: Vec<FilesBinding>) -> Door {
    FilesModule::new(bindings).door(Some(&state.join(PRIVATE_DB)))
}

/// The door of a state whose verb opened no files: it reads those of `sources` for
/// judging alone, from the server where they are not here.
pub(crate) fn door_over(state: &Path, url: &str, sources: &[Source], token: Option<&str>) -> Door {
    door(
        state,
        crate::files::door_bindings(state, url, sources, token),
    )
}

/// Add the graph and files units [`Door`] needs to judge a domain's notes,
/// preserving any units the verb already subscribed without duplicates.
pub(crate) fn units_for_door(
    mut units: Vec<Unit>,
    domain: &str,
    actor: &str,
    client: &str,
) -> Vec<Unit> {
    for unit in keeper_files::units(domain, actor, client) {
        if !units.iter().any(|has| has.scopes == unit.scopes) {
            units.push(unit);
        }
    }
    units
}

/// Reserve execution time for the verb itself out of an optional `--deadline`,
/// matching `search::patience`: when `deadline` is set, at least
/// `min(2s, deadline / 2)` stays available for `Shut::call` so a blackholed
/// server or large unread backlog never starves the verb.
pub(crate) fn prep_budget(
    deadline: Option<Duration>,
    elapsed: Duration,
    default_cap: Duration,
) -> Duration {
    match deadline {
        Some(total) => {
            let reserve = Duration::from_secs(2).min(total / 2);
            let prep_cap = total.saturating_sub(reserve);
            prep_cap.saturating_sub(elapsed).min(default_cap)
        }
        None => default_cap,
    }
}

/// Wait, at most `limit` in total (sliced fairly across sources), for each
/// opened `source` to finish its initial sync round and (when connected and
/// holding drives) pull any pending drive snapshots so [`Door`] sees both
/// graph nodes and file entries. Returns immediately when a link is offline,
/// refused, closed, or local.
pub(crate) async fn settle_for_door(state: &Path, url: &str, sources: &[Source], limit: Duration) {
    if limit.is_zero() || sources.is_empty() {
        return;
    }
    let total_deadline = tokio::time::Instant::now() + limit;
    let base = url.trim_end_matches('/');
    for (idx, source) in sources.iter().enumerate() {
        let Some(total_left) = total_deadline.checked_duration_since(tokio::time::Instant::now())
        else {
            break;
        };
        let remaining_domains = u32::try_from(sources.len() - idx).unwrap_or(1).max(1);
        let deadline = tokio::time::Instant::now() + (total_left / remaining_domains);
        let mut rx = source.replica.watch();
        source.replica.sync_now();
        loop {
            let link = rx.borrow_and_update().link;
            if link != LinkState::Connecting {
                break;
            }
            let Some(left) = deadline.checked_duration_since(tokio::time::Instant::now()) else {
                break;
            };
            if tokio::time::timeout(left, rx.changed()).await.is_err() {
                break;
            }
        }
        if rx.borrow_and_update().link != LinkState::Connected {
            continue;
        }
        let has_files = source
            .replica
            .granted("files_head", keeper_files::DOMAIN_VARIABLE)
            .is_ok_and(|domains| domains.contains(&source.database));
        if !has_files {
            continue;
        }
        let dir = state.join(format!("{}.files", source.database));
        let layout = Layout::under(&dir);
        let (base_owned, held) = (base.to_owned(), source.clone());
        let Some(left) = deadline.checked_duration_since(tokio::time::Instant::now()) else {
            continue;
        };
        let subscribed = tokio::time::timeout(
            left,
            tokio::task::spawn_blocking(move || {
                let files = Files::new(&base_owned, held, None, &layout).ok()?;
                let drives = files.subscribe_drives().ok()?;
                Some((files, drives))
            }),
        )
        .await
        .ok()
        .and_then(|res| res.ok())
        .flatten();
        let Some((files, drives)) = subscribed else {
            continue;
        };
        if drives.is_empty() {
            continue;
        }
        let files = Arc::new(files);
        let drives = Arc::new(drives);
        let mut kicked = false;
        loop {
            if rx.borrow_and_update().link != LinkState::Connected {
                break;
            }
            let Some(left) = deadline.checked_duration_since(tokio::time::Instant::now()) else {
                break;
            };
            let (f, d) = (Arc::clone(&files), Arc::clone(&drives));
            let pending = tokio::time::timeout(
                left,
                tokio::task::spawn_blocking(move || f.drives_pending(&d).ok()),
            )
            .await
            .ok()
            .and_then(|res| res.ok())
            .flatten();
            if pending.is_none_or(|list| list.is_empty()) {
                break;
            }
            if !kicked {
                source.replica.sync_now();
                kicked = true;
            }
            let Some(left) = deadline.checked_duration_since(tokio::time::Instant::now()) else {
                break;
            };
            if tokio::time::timeout(left, rx.changed()).await.is_err() {
                break;
            }
        }
    }
}

/// Read unread unlabelled taggable files of each connected `source` through
/// `door` within `limit` in total (sliced fairly across connected sources and
/// strictly bounded by both `keeper_private::with_deadline` and
/// `tokio::time::timeout`), caching verdicts in `private.db` so one-shot CLI
/// verbs do not hide open notes for want of having been read.
pub(crate) async fn warm_for_door(door: &Door, url: &str, sources: &[Source], limit: Duration) {
    if limit.is_zero() {
        return;
    }
    let connected: Vec<&Source> = sources
        .iter()
        .filter(|source| source.replica.state().link == LinkState::Connected)
        .collect();
    if connected.is_empty() {
        return;
    }
    let total_deadline = tokio::time::Instant::now() + limit;
    for (idx, source) in connected.iter().enumerate() {
        let Some(total_left) = total_deadline.checked_duration_since(tokio::time::Instant::now())
        else {
            break;
        };
        let remaining_domains = u32::try_from(connected.len() - idx).unwrap_or(1).max(1);
        let slice = total_left / remaining_domains;
        if slice.is_zero() {
            break;
        }
        let (door, server, source) = (door.clone(), url.to_owned(), (*source).clone());
        let off = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let off_thread = Arc::clone(&off);
        let until = std::time::Instant::now() + slice;
        let handle = tokio::task::spawn_blocking(move || {
            if let Err(error) = keeper_private::with_deadline(until, off_thread, || {
                door.read_all(&server, &source, slice)
            }) {
                tracing::debug!(
                    domain = %source.database,
                    %error,
                    "cli: unread texts were not read before running verb"
                );
            }
        });
        if tokio::time::timeout(slice, handle).await.is_err() {
            off.store(true, std::sync::atomic::Ordering::Relaxed);
        }
    }
}

/// The refusal of what is marked private.
pub(crate) fn refused() -> OpError {
    OpError::new(ErrorCode::Refused, CODE, SENTENCE)
}

/// Reads that go over a whole graph, whose completeness they prove: they run over
/// it as it is, and only where that says nothing private.
const WHOLE: [&str; 1] = ["graph.query"];

/// One verb's way through the door.
pub(crate) struct Shut {
    pub(crate) door: Door,
    /// The server the domains are of, as their bindings name it.
    pub(crate) server: String,
    pub(crate) sources: Vec<Source>,
}

impl Shut {
    /// Run operation `id` as a caller on the socket would have it answered.
    pub(crate) async fn call(
        self: Arc<Self>,
        dispatcher: &LocalDispatcher,
        id: &str,
        input: Value,
    ) -> Reply {
        let runtime = dispatcher.runtime();
        let spec = runtime.catalogue().into_iter().find(|spec| spec.id == id);
        let Some(spec) = spec else {
            return dispatcher.call(id, input).await;
        };
        if spec.private == Private::Undeclared {
            return Err(refused());
        }
        let source = self.source(spec, &input);
        let Some(source) = source.filter(|_| spec.private != Private::CarriesNone) else {
            return dispatcher.call(id, input).await;
        };
        let (this, asked, of) = (Arc::clone(&self), input.clone(), source.clone());
        blocking(move || this.admit(spec, &of, &asked)).await?;
        let reads = spec.effect == Effect::Read;
        let relay = (reads && !WHOLE.contains(&id)) || id == "files.restore";
        let reply = if relay {
            let caller = Relayed::Wire(WireDoor::Cli);
            dispatcher.relayed(caller, id, input).await
        } else {
            dispatcher.call(id, input).await
        };
        let mut answer = reply.map_err(keeper_files::module::sanitize_restricted_op_error)?;
        keeper_files::module::sanitize_restricted_maintenance_value(&mut answer);
        blocking(move || {
            let told = self.door.without(&self.server, &source, answer);
            match told.map_err(|error| unknown(&error))? {
                Some(answer) => Ok(answer),
                None if reads => Err(refused()),
                // It is done, whatever may be said of it.
                None => Ok(json!({"ok": true})),
            }
        })
        .await
    }

    /// The replica of the domain `input` addresses.
    fn source(&self, spec: &OperationSpec, input: &Value) -> Option<Source> {
        let Scope::Domain(pointer) = spec.scope else {
            return None;
        };
        let domain = input.pointer(pointer)?.get("domain")?.as_str()?;
        let mut sources = self.sources.iter();
        sources.find(|source| source.database == domain).cloned()
    }

    /// Refuse what is about something private.
    fn admit(&self, spec: &OperationSpec, source: &Source, input: &Value) -> Result<(), OpError> {
        let known = |answer: Result<bool, keeper_ports::ReplicaError>| {
            answer.map_err(|error| unknown(&error))
        };
        let (server, door) = (self.server.as_str(), &self.door);
        let shut = match spec.private {
            Private::Undeclared => return Err(refused()),
            Private::CarriesNone => false,
            Private::Refuses => !known(door.leaves_out_nothing(server, source))?,
            Private::NotReached => {
                known(door.names(server, source, input, true))?
                    || known(door.names_a_change(server, source, input))?
            }
            // A proposal is for the person to decide, whatever it is about.
            Private::Proposes if spec.proposal == ProposalForm::Itself => false,
            Private::Proposes => known(door.names(server, source, input, true))?,
            Private::LeavesOut => known(door.names(server, source, input, false))?,
        };
        if shut {
            return Err(refused());
        }
        // `graph.reverse` and `files.reverse` have `Effect::Decide` and execute
        // against the raw replica, where `files_events` may not be synced locally.
        // Gate them atomically through `Door`'s `Lesser::remote_query` preview
        // before running the reversal.
        if matches!(spec.id, "graph.reverse" | "files.reverse") {
            if let Some(event_id) = input
                .get("event_id")
                .and_then(Value::as_str)
                .filter(|id| keeper_files_api::ids::is_ulid(id))
            {
                let (preview_op, preview_params) = if spec.id == "files.reverse" {
                    (
                        "files.preview_reversal",
                        json!({"version": 1, "event_id": event_id}),
                    )
                } else {
                    (
                        "graph.preview_reversal",
                        json!({"version": 1, "context_id": null, "event_id": event_id}),
                    )
                };
                let lesser = door.source(server, source);
                let rows = match lesser.replica.remote_query(preview_op, preview_params) {
                    Ok(rows) if rows.len() == 1 => rows,
                    Ok(_) => return Err(refused()),
                    Err(error) => return Err(preview_error(spec.id, preview_op, &error)),
                };
                // Enforce `hidden.holding` on mutated target folders/collections
                // (not `parent_id`, so open files inside a shared root stay reversible
                // while mutating a container holding a private child is refused).
                let targets = planned_targets(spec.id, &rows[0]);
                if !targets.is_empty() && known(door.names(server, source, &json!(targets), true))?
                {
                    return Err(refused());
                }
            }
        }
        Ok(())
    }
}

/// Target entry/entity ids directly mutated by a validated reversal preview.
fn planned_targets(verb_id: &str, row: &serde_json::Map<String, Value>) -> Vec<String> {
    let mut out = Vec::new();
    if verb_id == "files.reverse" {
        if let Some(ops) = row.get("plan").and_then(Value::as_array) {
            for op in ops {
                if let Some(id) = op.get("id").and_then(Value::as_str) {
                    out.push(id.to_owned());
                }
            }
        }
    } else if let Some(ops) = row
        .get("plan")
        .and_then(|plan| plan.get("ops"))
        .and_then(Value::as_array)
    {
        for op in ops {
            if let Some(id) = op.get("entity_id").and_then(Value::as_str) {
                out.push(id.to_owned());
            }
        }
    }
    out
}

/// Map a `preview_reversal` admission error to the same `OpError` code/reason
/// that the underlying `files.reverse` or `graph.reverse` verb produces, while
/// always failing closed so no unverified reversal can proceed.
fn preview_error(verb_id: &str, preview_op: &str, error: &keeper_ports::ReplicaError) -> OpError {
    match error {
        keeper_ports::ReplicaError::Rejected { code, .. } if code == CODE => refused(),
        keeper_ports::ReplicaError::Remote { code, message, .. } if code == UNREAD => {
            OpError::new(ErrorCode::Unavailable, UNREAD, message.clone())
        }
        keeper_ports::ReplicaError::NotSyncing
        | keeper_ports::ReplicaError::Unheard { .. }
        | keeper_ports::ReplicaError::Closed
        | keeper_ports::ReplicaError::Remote {
            retryable: true, ..
        } => {
            let reason = if verb_id == "files.reverse" {
                "offline"
            } else {
                "unavailable"
            };
            OpError::new(
                ErrorCode::Unavailable,
                reason,
                format!("{preview_op}: {error}"),
            )
        }
        keeper_ports::ReplicaError::Rejected { code, message }
        | keeper_ports::ReplicaError::Remote {
            code,
            message,
            retryable: false,
        } if verb_id == "files.reverse" => {
            OpError::new(ErrorCode::Refused, code.clone(), message.clone())
        }
        // As the verb itself says it.
        keeper_ports::ReplicaError::Rejected { .. } | keeper_ports::ReplicaError::Remote { .. } => {
            OpError::new(ErrorCode::Refused, "refused", error.to_string())
        }
        other => unknown(other),
    }
}

fn unknown(error: &keeper_ports::ReplicaError) -> OpError {
    OpError::new(ErrorCode::Unavailable, "replica", error.to_string())
}

/// `work`, which waits for a disk or for the server, off the async workers.
async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, OpError> + Send + 'static,
) -> Result<T, OpError> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(|error| OpError::new(ErrorCode::Internal, "client.error", error.to_string()))?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn undeclared_operation_is_refused_at_runtime() {
        use keeper_runtime_api::{CliHint, Kind, Schema};
        let tables = Arc::new(keeper_testkit::tables::Tables::new());
        let source = Source {
            database: "mine".to_owned(),
            replica: tables,
            actor: "ana".to_owned(),
            client: "cli".to_owned(),
        };
        let shut = Shut {
            door: Door::unread(),
            server: "https://hq.example".to_owned(),
            sources: vec![source.clone()],
        };
        let spec = OperationSpec {
            id: "test.undeclared",
            kind: Kind::Query,
            effect: Effect::Read,
            summary: "undeclared",
            scope: Scope::Domain("/target"),
            private: Private::Undeclared,
            proposal: ProposalForm::None,
            input: Schema::default,
            output: Schema::default,
            concise: &[],
            page: None,
            cli: CliHint {
                words: &["test"],
                positional: &[],
            },
            wire_forbid: &[],
            wire_fix: &[],
            to_proposal: None,
            wire_refuse: None,
            wire_gate: None,
            vectors: &[],
        };
        let err = shut
            .admit(&spec, &source, &json!({}))
            .expect_err("undeclared must fail closed");
        assert_eq!(err.code, ErrorCode::Refused);
        assert_eq!(err.reason, keeper_private::CODE);
    }

    #[test]
    fn restricted_maintenance_sanitizer_strips_raw_errors_and_preserves_private() {
        let mut value = json!({
            "outcome": "created",
            "flush_error": {
                "ok": false,
                "code": "storage",
                "error": "storage: no free conflict name for secret-diary.md",
                "detail": {"entry_id": "01J00000000000000000SECRET"}
            },
            "round_error": {
                "ok": false,
                "code": keeper_private::CODE,
                "error": keeper_private::SENTENCE,
                "detail": {"extra": "drop"}
            },
            "nested": {
                "flushError": {
                    "ok": false,
                    "code": "row",
                    "error": "entry 01J00000000000000000BROKEN missing"
                },
                "roundError": ["domain: secret-path.md failed"]
            }
        });
        keeper_files::module::sanitize_restricted_maintenance_value(&mut value);
        assert_eq!(
            value["flush_error"],
            json!({
                "ok": false,
                "code": "storage",
                "error": "local storage operation failed"
            })
        );
        assert_eq!(
            value["round_error"],
            json!({
                "ok": false,
                "code": keeper_private::CODE,
                "error": keeper_private::SENTENCE
            })
        );
        assert_eq!(
            value["nested"]["flushError"],
            json!({
                "ok": false,
                "code": "row",
                "error": "replica row could not be read"
            })
        );
        assert_eq!(
            value["nested"]["roundError"],
            json!(["maintenance operation failed"])
        );
    }

    #[test]
    fn units_for_door_adds_graph_and_files_units_without_duplicates() {
        for base in [
            keeper_graph::client::units("mine", "ana", "cli"),
            keeper_jobs::Jobs::units("mine", 1_700_000_000_000),
        ] {
            let combined = units_for_door(base.clone(), "mine", "ana", "cli");
            assert!(combined.len() > base.len(), "files units were added");
            let mut seen = std::collections::HashSet::new();
            for unit in &combined {
                let key = serde_json::to_string(&unit.scopes).expect("scopes json");
                assert!(seen.insert(key), "duplicate unit scope: {:?}", unit.scopes);
            }
            assert!(
                combined.iter().any(|u| {
                    u.scopes
                        .get(keeper_files::DOMAIN_VARIABLE)
                        .is_some_and(|v| v == "mine")
                }),
                "files_head unit must be present"
            );
        }
    }

    #[test]
    fn prep_budget_always_reserves_time_for_verb_execution() {
        let short = prep_budget(
            Some(Duration::from_millis(400)),
            Duration::ZERO,
            Duration::from_secs(5),
        );
        assert_eq!(short, Duration::from_millis(200));
        let medium = prep_budget(
            Some(Duration::from_secs(5)),
            Duration::ZERO,
            Duration::from_secs(5),
        );
        assert_eq!(medium, Duration::from_secs(3));
        let after_prep = prep_budget(
            Some(Duration::from_millis(400)),
            Duration::from_millis(200),
            Duration::from_secs(2),
        );
        assert_eq!(after_prep, Duration::ZERO);
    }

    #[tokio::test]
    async fn settle_for_door_returns_immediately_when_not_connecting() {
        let dir = tempfile::tempdir().expect("tempdir");
        let tables = Arc::new(keeper_testkit::tables::Tables::new());
        let source = Source {
            database: "mine".to_owned(),
            replica: tables,
            actor: "ana".to_owned(),
            client: "cli".to_owned(),
        };
        let started = std::time::Instant::now();
        settle_for_door(
            dir.path(),
            "https://hq.example",
            &[source],
            Duration::from_secs(5),
        )
        .await;
        assert!(
            started.elapsed() < Duration::from_secs(1),
            "non-connecting local replica must settle immediately"
        );
        assert!(
            !dir.path().join("mine.files").exists(),
            "domains without files_head grant must not create .files state"
        );
    }

    #[test]
    fn admit_gates_unsynced_files_reverse_through_preview_reversal() {
        use keeper_runtime_api::{CliHint, Kind, Schema};
        let tables = Arc::new(keeper_testkit::tables::Tables::new());
        *tables.granted.lock().expect("granted") = vec!["mine".to_owned()];
        let event_id = "01J00000000000000000EVFPRV";
        let unheard_entry = "01J00000000000000000NHEARD";
        *tables.remote.lock().expect("remote") = vec![json!({
            "target_event_id": event_id,
            "status": "ready",
            "plan": [{"op": "delete", "id": unheard_entry, "expected_revision": "1"}],
            "code": null,
            "detail": null
        })
        .as_object()
        .expect("preview")
        .clone()];
        let tables_ref = Arc::clone(&tables);
        let source = Source {
            database: "mine".to_owned(),
            replica: tables,
            actor: "ana".to_owned(),
            client: "cli".to_owned(),
        };
        let shut = Shut {
            door: Door::unread(),
            server: "https://hq.example".to_owned(),
            sources: vec![source.clone()],
        };
        let spec = OperationSpec {
            id: "files.reverse",
            kind: Kind::Command,
            effect: Effect::Decide,
            summary: "reverse",
            scope: Scope::Domain("/target"),
            private: Private::NotReached,
            proposal: ProposalForm::None,
            input: Schema::default,
            output: Schema::default,
            concise: &[],
            page: None,
            cli: CliHint {
                words: &["files", "reverse"],
                positional: &[],
            },
            wire_forbid: &[],
            wire_fix: &[],
            to_proposal: None,
            wire_refuse: None,
            wire_gate: None,
            vectors: &[],
        };
        let err = shut
            .admit(&spec, &source, &json!({"event_id": event_id}))
            .expect_err("unsynced private/unheard files.reverse must be refused");
        assert_eq!(err.code, ErrorCode::Refused);
        assert_eq!(err.reason, keeper_private::CODE);

        // Zero-row preview must also fail closed.
        tables_ref.remote.lock().expect("remote").clear();
        let zero_err = shut
            .admit(&spec, &source, &json!({"event_id": event_id}))
            .expect_err("zero-row preview must fail closed");
        assert_eq!(zero_err.code, ErrorCode::Refused);
        assert_eq!(zero_err.reason, keeper_private::CODE);

        // Non-ULID 26-alnum event_id must NOT trigger preview or remap to "replica".
        shut.admit(
            &spec,
            &source,
            &json!({"event_id": "zzzzzzzzzzzzzzzzzzzzzzzzzz"}),
        )
        .expect("invalid ULID skips preview so verb returns invalid_change");
    }

    #[test]
    fn admit_refuses_reversing_mutation_of_holding_folder_and_collection() {
        use keeper_runtime_api::{CliHint, Kind, Schema};
        let tables = Arc::new(keeper_testkit::tables::Tables::new());
        *tables.granted.lock().expect("granted") = vec!["mine".to_owned()];
        let root = "01J0000000000000000000R00T";
        let folder = "01J00000000000000000F01DER";
        let priv_file = "01J00000000000000000PR1VMD";
        let col = "01J00000000000000000C011EC";
        let priv_node = "01J00000000000000000PR1VND";
        let event_id = "01J00000000000000000EVH01D";

        // Folder holds an unread `.md` file -> `folder ∈ hidden.holding`, `folder ∉ hidden.entries`.
        tables.put(
            "files_entries",
            json!({"id": root, "parent_id": root, "name": "notes", "kind": "dir",
                "domain": "mine", "drive_key": "mine/notes", "lifecycle": "live"}),
        );
        tables.put(
            "files_entries",
            json!({"id": folder, "parent_id": root, "name": "sub", "kind": "dir",
                "domain": "mine", "drive_key": "mine/notes", "lifecycle": "live"}),
        );
        tables.put(
            "files_entries",
            json!({"id": priv_file, "parent_id": folder, "name": "secret.md", "kind": "file",
                "domain": "mine", "drive_key": "mine/notes", "lifecycle": "live",
                "content_id": "sha256:aaaa", "size": 10}),
        );
        // Non-veiled Collection holds a `#private` node -> `col ∈ hidden.holding`, `col ∉ hidden.nodes`.
        tables.put(
            "kg_nodes",
            json!({"id": col, "kind": "Collection", "title": "Box", "lifecycle": "active"}),
        );
        tables.put(
            "kg_nodes",
            json!({"id": priv_node, "kind": "Resource", "title": "Secret #private", "lifecycle": "active"}),
        );
        tables.put(
            "kg_edges",
            json!({"id": "01J00000000000000000EDGE01", "from_id": col, "to_id": priv_node,
                "type": "contains", "lifecycle": "active"}),
        );

        let tables_ref = Arc::clone(&tables);
        let source = Source {
            database: "mine".to_owned(),
            replica: tables,
            actor: "ana".to_owned(),
            client: "cli".to_owned(),
        };
        let shut = Shut {
            door: Door::unread(),
            server: "https://hq.example".to_owned(),
            sources: vec![source.clone()],
        };
        let make_spec = |id: &'static str| OperationSpec {
            id,
            kind: Kind::Command,
            effect: Effect::Decide,
            summary: "reverse",
            scope: Scope::Domain("/target"),
            private: Private::NotReached,
            proposal: ProposalForm::None,
            input: Schema::default,
            output: Schema::default,
            concise: &[],
            page: None,
            cli: CliHint {
                words: &["reverse"],
                positional: &[],
            },
            wire_forbid: &[],
            wire_fix: &[],
            to_proposal: None,
            wire_refuse: None,
            wire_gate: None,
            vectors: &[],
        };

        // 1. files.reverse moving holding folder `folder` MUST be refused.
        *tables_ref.remote.lock().expect("remote") = vec![json!({
            "target_event_id": event_id,
            "status": "ready",
            "plan": [{"op": "move", "id": folder, "expected_revision": "2",
                "parent_id": root, "name": "sub-old"}],
            "code": null,
            "detail": null
        })
        .as_object()
        .expect("preview")
        .clone()];
        let err = shut
            .admit(
                &make_spec("files.reverse"),
                &source,
                &json!({"event_id": event_id}),
            )
            .expect_err("reversing move of holding folder must be refused");
        assert_eq!(err.code, ErrorCode::Refused);
        assert_eq!(err.reason, keeper_private::CODE);

        // 2. graph.reverse updating holding Collection `col` MUST be refused.
        *tables_ref.remote.lock().expect("remote") = vec![json!({
            "target_event_id": event_id,
            "outcome": "ready",
            "reason": null,
            "detail": null,
            "expected": [{"entity_type": "node", "id": col, "revision": "2", "lifecycle_revision": "1"}],
            "plan": {
                "target_event_id": event_id,
                "target_delta_digest": "d",
                "target_graph_seq": "2",
                "retained": [],
                "ops": [{"entity_type": "node", "entity_id": col, "operation": "update"}]
            }
        })
        .as_object()
        .expect("preview")
        .clone()];
        let err = shut
            .admit(
                &make_spec("graph.reverse"),
                &source,
                &json!({"event_id": event_id}),
            )
            .expect_err("reversing update of holding collection must be refused");
        assert_eq!(err.code, ErrorCode::Refused);
        assert_eq!(err.reason, keeper_private::CODE);

        // 3. A text of that collection is a word of it: its node is in no step of the plan.
        let text = "01J00000000000000000TEXT01";
        *tables_ref.remote.lock().expect("remote") = vec![json!({
            "target_event_id": event_id,
            "outcome": "ready",
            "reason": null,
            "detail": null,
            "expected": [],
            "plan": {
                "target_event_id": event_id,
                "target_delta_digest": "d",
                "target_graph_seq": "2",
                "retained": [],
                "ops": [{"entity_type": "content", "entity_id": text, "operation": "update",
                    "after_value": {"id": text, "owner_node_id": col, "body": {"inline_text": "x"}}}]
            }
        })
        .as_object()
        .expect("preview")
        .clone()];
        let err = shut
            .admit(
                &make_spec("graph.reverse"),
                &source,
                &json!({"event_id": event_id}),
            )
            .expect_err("reversing a text of a holding collection must be refused");
        assert_eq!(err.reason, keeper_private::CODE);

        // 4. An open folder goes back to its place, though the root over it holds something left out.
        let open = "01J0000000000000000000PENF";
        tables_ref.put(
            "files_entries",
            json!({"id": open, "parent_id": root, "name": "free", "kind": "dir",
                "domain": "mine", "drive_key": "mine/notes", "lifecycle": "live"}),
        );
        *tables_ref.remote.lock().expect("remote") = vec![json!({
            "target_event_id": event_id,
            "status": "ready",
            "plan": [{"op": "move", "id": open, "expected_revision": "2",
                "parent_id": root, "name": "free-old"}],
            "code": null,
            "detail": null
        })
        .as_object()
        .expect("preview")
        .clone()];
        shut.admit(
            &make_spec("files.reverse"),
            &source,
            &json!({"event_id": event_id}),
        )
        .expect("an open folder below a holding root is reversible");
    }

    #[test]
    fn preview_error_preserves_offline_and_refusal_codes() {
        let off = preview_error(
            "files.reverse",
            "files.preview_reversal",
            &keeper_ports::ReplicaError::NotSyncing,
        );
        assert_eq!(off.code, ErrorCode::Unavailable);
        assert_eq!(off.reason, "offline");

        let graph_off = preview_error(
            "graph.reverse",
            "graph.preview_reversal",
            &keeper_ports::ReplicaError::NotSyncing,
        );
        assert_eq!(graph_off.code, ErrorCode::Unavailable);
        assert_eq!(graph_off.reason, "unavailable");

        let forbidden = preview_error(
            "files.reverse",
            "files.preview_reversal",
            &keeper_ports::ReplicaError::Rejected {
                code: "forbidden".to_owned(),
                message: "not allowed".to_owned(),
            },
        );
        assert_eq!(forbidden.code, ErrorCode::Refused);
        assert_eq!(forbidden.reason, "forbidden");
        // `graph.reverse` says any refusal of the server by the one word it always did.
        let graph_refused = preview_error(
            "graph.reverse",
            "graph.preview_reversal",
            &keeper_ports::ReplicaError::Rejected {
                code: "invalid_change".to_owned(),
                message: "no such event".to_owned(),
            },
        );
        assert_eq!(graph_refused.code, ErrorCode::Refused);
        assert_eq!(graph_refused.reason, "refused");
        for verb in ["graph.reverse", "files.reverse"] {
            let unread = keeper_ports::ReplicaError::Remote {
                code: UNREAD.to_owned(),
                message: "not yet".to_owned(),
                retryable: true,
            };
            let said = preview_error(verb, "a preview", &unread);
            assert_eq!(said.code, ErrorCode::Unavailable);
            assert_eq!(said.reason, UNREAD);
        }

        let priv_err = preview_error(
            "files.reverse",
            "files.preview_reversal",
            &keeper_ports::ReplicaError::Rejected {
                code: keeper_private::CODE.to_owned(),
                message: keeper_private::SENTENCE.to_owned(),
            },
        );
        assert_eq!(priv_err.code, ErrorCode::Refused);
        assert_eq!(priv_err.reason, keeper_private::CODE);
        assert_eq!(priv_err.detail, keeper_private::SENTENCE);
    }

    #[tokio::test]
    async fn warm_for_door_bounds_slow_connected_domains() {
        struct SlowConnectedReplica {
            inner: Arc<keeper_testkit::tables::Tables>,
            delay: Duration,
        }
        impl keeper_ports::Replica for SlowConnectedReplica {
            fn mutate(
                &self,
                ops: Vec<keeper_ports::RowOp>,
            ) -> Result<String, keeper_ports::ReplicaError> {
                self.inner.mutate(ops)
            }
            fn query(
                &self,
                sql: &str,
                params: &[Value],
            ) -> Result<Vec<serde_json::Map<String, Value>>, keeper_ports::ReplicaError>
            {
                std::thread::sleep(self.delay);
                self.inner.query(sql, params)
            }
            fn query_covered(
                &self,
                sql: &str,
                params: &[Value],
                base: &keeper_ports::WindowBase,
                units: &[String],
            ) -> Result<keeper_ports::Covered, keeper_ports::ReplicaError> {
                self.inner.query_covered(sql, params, base, units)
            }
            fn subscribe(
                &self,
                unit: keeper_ports::Unit,
            ) -> Result<(), keeper_ports::ReplicaError> {
                self.inner.subscribe(unit)
            }
            fn set_window(
                &self,
                base: &keeper_ports::WindowBase,
                units: &[String],
            ) -> Result<(), keeper_ports::ReplicaError> {
                self.inner.set_window(base, units)
            }
            fn window_state(
                &self,
                base: &keeper_ports::WindowBase,
            ) -> Result<keeper_ports::WindowState, keeper_ports::ReplicaError> {
                self.inner.window_state(base)
            }
            fn set_presence(
                &self,
                scope_key: &str,
                doc: Option<Value>,
            ) -> Result<(), keeper_ports::ReplicaError> {
                self.inner.set_presence(scope_key, doc)
            }
            fn presence(
                &self,
                scope_key: &str,
            ) -> Result<Vec<keeper_ports::Peer>, keeper_ports::ReplicaError> {
                self.inner.presence(scope_key)
            }
            fn commit_with_blobs(
                &self,
                blobs: Vec<keeper_ports::BlobBody>,
                ops: Vec<keeper_ports::RowOp>,
            ) -> Result<String, keeper_ports::ReplicaError> {
                self.inner.commit_with_blobs(blobs, ops)
            }
            fn commit_with_blobs_superseding(
                &self,
                blobs: Vec<keeper_ports::BlobBody>,
                ops: Vec<keeper_ports::RowOp>,
                earlier: Vec<String>,
            ) -> Result<String, keeper_ports::ReplicaError> {
                self.inner
                    .commit_with_blobs_superseding(blobs, ops, earlier)
            }
            fn fetch_blob(&self, blob: &str) -> Result<Vec<u8>, keeper_ports::ReplicaError> {
                self.inner.fetch_blob(blob)
            }
            fn cached_blob(&self, blob: &str) -> Result<Vec<u8>, keeper_ports::ReplicaError> {
                self.inner.cached_blob(blob)
            }
            fn remote_query(
                &self,
                operation_id: &str,
                params: Value,
            ) -> Result<Vec<serde_json::Map<String, Value>>, keeper_ports::ReplicaError>
            {
                self.inner.remote_query(operation_id, params)
            }
            fn remote_command(
                &self,
                operation_id: &str,
                request_id: &str,
                params: Value,
            ) -> Result<keeper_ports::CommandResult, keeper_ports::ReplicaError> {
                self.inner.remote_command(operation_id, request_id, params)
            }
            fn sync_now(&self) {
                self.inner.sync_now();
            }
            fn state(&self) -> keeper_ports::ReplicaState {
                keeper_ports::ReplicaState {
                    link: LinkState::Connected,
                    ..self.inner.state()
                }
            }
            fn watch(&self) -> tokio::sync::watch::Receiver<keeper_ports::ReplicaState> {
                self.inner.watch()
            }
            fn close(&self) {
                self.inner.close();
            }
            fn join(&self) -> bool {
                self.inner.join()
            }
            fn delivery(
                &self,
                id: &str,
            ) -> Result<keeper_ports::Delivery, keeper_ports::ReplicaError> {
                self.inner.delivery(id)
            }
            fn row_writes(
                &self,
                table: &str,
                key: &str,
                after: Option<&str>,
            ) -> Result<keeper_ports::RowWrites, keeper_ports::ReplicaError> {
                self.inner.row_writes(table, key, after)
            }
            fn refused_commits(
                &self,
                id: &str,
            ) -> Result<Vec<keeper_ports::RefusedCommit>, keeper_ports::ReplicaError> {
                self.inner.refused_commits(id)
            }
            fn granted(
                &self,
                table: &str,
                variable: &str,
            ) -> Result<Vec<String>, keeper_ports::ReplicaError> {
                self.inner.granted(table, variable)
            }
            fn revoked_units(
                &self,
                base: &keeper_ports::WindowBase,
            ) -> Result<Vec<String>, keeper_ports::ReplicaError> {
                self.inner.revoked_units(base)
            }
            fn upload_refusals(&self) -> Vec<keeper_ports::UploadRefusal> {
                self.inner.upload_refusals()
            }
            fn blob_cache_bytes(&self) -> Result<u64, keeper_ports::ReplicaError> {
                self.inner.blob_cache_bytes()
            }
            fn mutate_superseding(
                &self,
                ops: Vec<keeper_ports::RowOp>,
                earlier: Vec<String>,
            ) -> Result<String, keeper_ports::ReplicaError> {
                self.inner.mutate_superseding(ops, earlier)
            }
        }

        let make = |name: &str| Source {
            database: name.to_owned(),
            replica: Arc::new(SlowConnectedReplica {
                inner: Arc::new(keeper_testkit::tables::Tables::new()),
                delay: Duration::from_millis(250),
            }),
            actor: "ana".to_owned(),
            client: "cli".to_owned(),
        };
        let sources = vec![make("a"), make("b")];
        let started = std::time::Instant::now();
        warm_for_door(
            &Door::unread(),
            "https://hq.example",
            &sources,
            Duration::from_millis(80),
        )
        .await;
        assert!(
            started.elapsed() < Duration::from_millis(220),
            "warm_for_door must time out promptly across multiple connected domains, elapsed={:?}",
            started.elapsed()
        );
    }
}
