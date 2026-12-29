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
use keeper_private::{Door, LeftOut, CODE, SENTENCE, UNREAD};
use keeper_runtime::{LocalDispatcher, Relayed};
use keeper_runtime_api::{
    Door as WireDoor, Effect, ErrorCode, Kind, OpError, OperationSpec, Private, ProposalForm,
    Reply, Scope,
};
use keeper_wire_api::{Code, WireError};
use serde_json::{json, Value};

/// Where the state keeps what each text said of itself (`keeper_private`).
pub(crate) const PRIVATE_DB: &str = "private.db";

/// How long a command waits for the rest of what the server told of.
const PATIENCE: Duration = Duration::from_millis(if cfg!(test) { 300 } else { 8_000 });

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

/// The refusal a caller on the socket hears for `reason`, in its words.
fn unavailable(reason: &str) -> OpError {
    let said = WireError::fixed(Code::Unavailable, reason);
    OpError::new(ErrorCode::Unavailable, reason, said.message)
}

/// What is left out of `source` once all that the server has told of is here: a refusal while it is
/// not, and where something is left out by now that was not at `was`.
pub(crate) fn whole(
    door: &Door,
    server: &str,
    source: &Source,
    was: Option<&LeftOut>,
) -> Result<LeftOut, OpError> {
    whole_within(door, server, source, was, PATIENCE)
}

fn whole_within(
    door: &Door,
    server: &str,
    source: &Source,
    was: Option<&LeftOut>,
    wait: Duration,
) -> Result<LeftOut, OpError> {
    let now = door.left_out(server, source, wait);
    let now = now.map_err(|error| unknown(&error))?;
    let now = now.ok_or_else(|| unavailable(keeper_private::BEHIND))?;
    if was.is_some_and(|was| !was.covers(&now)) {
        return Err(unavailable("marks_moved"));
    }
    Ok(now)
}

/// Reads that go over a whole graph, whose completeness they prove: they run over
/// it as it is, and only where that says nothing private.
const WHOLE: [&str; 1] = ["graph.query"];

/// `Scope::Domain` operations that read only local device metadata on disk and
/// never touch the domain's synced replica.
const DISK_ONLY_DOMAIN_OPS: &[&str] = &["accounts.domains"];

/// How an operation's input addresses the domains this CLI process opened.
enum TargetDomain {
    Opened(Source),
    NamedNotOpened,
    Omitted,
}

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
        let relay = !WHOLE.contains(&id)
            && matches!(spec.effect, Effect::Read | Effect::Present | Effect::Write);
        let dispatch = |input: Value| async move {
            if relay {
                dispatcher
                    .relayed(Relayed::Wire(WireDoor::Cli), id, input)
                    .await
            } else {
                dispatcher.call(id, input).await
            }
        };
        if spec.scope == Scope::App && spec.private == Private::CarriesNone {
            return dispatcher.call(id, input).await;
        }
        if DISK_ONLY_DOMAIN_OPS.contains(&id) {
            return dispatch(input).await;
        }
        let source = match self.source(spec, &input) {
            TargetDomain::Opened(source) => source,
            TargetDomain::NamedNotOpened => return dispatch(input).await,
            TargetDomain::Omitted => {
                return self.call_over_all(dispatcher, spec, id, input).await;
            }
        };
        let whole = |was: Option<LeftOut>| {
            let (this, of) = (Arc::clone(&self), source.clone());
            blocking(move || this.whole(&of, was.as_ref()))
        };
        let was = whole(None).await?;
        let (this, asked, of) = (Arc::clone(&self), input.clone(), source.clone());
        blocking(move || this.admit(spec, &of, &asked)).await?;
        let reads = spec.kind == Kind::Query;
        let reply = dispatch(input).await;
        if reads {
            let now = whole(Some(was.clone())).await?;
            // It may have been put off for that, and say so in other words.
            if !was.is_unbroken(&now) {
                return Err(unavailable(keeper_private::BEHIND));
            }
        }
        let mut answer = reply.map_err(keeper_files::module::sanitize_restricted_op_error)?;
        keeper_files::module::sanitize_restricted_maintenance_value(&mut answer);
        if spec.private == Private::CarriesNone {
            return Ok(answer);
        }
        blocking(move || {
            let told = self.door.without(&self.server, &source, answer);
            match told {
                Ok(Some(answer)) => Ok(answer),
                Ok(None) if reads => Err(refused()),
                // A write already committed: seal its answer even if marks
                // moved or the replica fell behind right after commit.
                Ok(None) => Ok(json!({"ok": true})),
                Err(_) if !reads => Ok(json!({"ok": true})),
                Err(error) => Err(unknown(&error)),
            }
        })
        .await
    }

    /// Run an operation that names none of the domains this command opened, over all of them: as a
    /// caller on the socket reads, each domain without what is left out of it. One that is not whole
    /// says so in its own part, and the others go on.
    async fn call_over_all(
        self: Arc<Self>,
        dispatcher: &LocalDispatcher,
        spec: &'static OperationSpec,
        id: &str,
        input: Value,
    ) -> Reply {
        if spec.kind != Kind::Query {
            let (this, asked) = (Arc::clone(&self), input.clone());
            blocking(move || {
                for source in &this.sources {
                    let _ = this.whole(source, None)?;
                    this.admit(spec, source, &asked)?;
                }
                Ok(())
            })
            .await?;
            let answer = if matches!(spec.effect, Effect::Write | Effect::Present) {
                dispatcher
                    .relayed(Relayed::Wire(WireDoor::Cli), id, input)
                    .await?
            } else {
                dispatcher.call(id, input).await?
            };
            if spec.private == Private::CarriesNone {
                return Ok(answer);
            }
            return blocking(move || {
                self.sources.iter().try_fold(answer, |answer, source| {
                    match self.door.without(&self.server, source, answer) {
                        Ok(Some(answer)) => Ok(answer),
                        // Write already committed: seal rather than refusing post-commit.
                        Ok(None) | Err(_) => Ok(json!({"ok": true})),
                    }
                })
            })
            .await;
        }
        // Snapshot what is left out of each domain before the read so one behind domain never
        // blocks or masks the others in a multi-domain listing. When multiple domains are open,
        // probe with zero wait first so healthy domains do not stall behind a behind one; wait
        // only when no domain is settled yet.
        let this = Arc::clone(&self);
        let before: Vec<(String, Result<LeftOut, OpError>)> = blocking(move || {
            if this.sources.len() <= 1 {
                return Ok(this
                    .sources
                    .iter()
                    .map(|source| (source.database.clone(), this.whole(source, None)))
                    .collect());
            }
            let probed: Vec<(String, Result<LeftOut, OpError>)> = this
                .sources
                .iter()
                .map(|source| {
                    let res = this
                        .door
                        .left_out(&this.server, source, Duration::ZERO)
                        .map_err(|error| unknown(&error))
                        .and_then(|opt| opt.ok_or_else(|| unavailable(keeper_private::BEHIND)));
                    (source.database.clone(), res)
                })
                .collect();
            if probed.iter().any(|(_, res)| res.is_ok()) {
                return Ok(probed);
            }
            // No domain is settled yet: slice a single shared patience budget
            // fairly across remaining sources so a behind domain never starves
            // an offline domain's initial fallback wait.
            let deadline = std::time::Instant::now() + PATIENCE;
            let mut waited = Vec::with_capacity(this.sources.len());
            for (idx, source) in this.sources.iter().enumerate() {
                let left = deadline.saturating_duration_since(std::time::Instant::now());
                let remaining = u32::try_from(this.sources.len() - idx).unwrap_or(1).max(1);
                let slice = left / remaining;
                let res = this
                    .door
                    .left_out(&this.server, source, slice)
                    .map_err(|error| unknown(&error))
                    .and_then(|opt| opt.ok_or_else(|| unavailable(keeper_private::BEHIND)));
                waited.push((source.database.clone(), res));
            }
            Ok(waited)
        })
        .await?;
        // If every opened domain already failed the pre-read check after the
        // shared patience budget, short-circuit without triggering another
        // module-level wait.
        if !before.is_empty() && before.iter().all(|(_, res)| res.is_err()) {
            if id == "jobs.ls" {
                let domains: Vec<Value> = before
                    .into_iter()
                    .filter_map(|(_, res)| res.err())
                    .map(|error| {
                        json!({
                            "ok": false,
                            "code": error.reason,
                            "error": error.detail,
                        })
                    })
                    .collect();
                return Ok(json!({ "domains": domains }));
            }
            if let Some((_, Err(error))) = before.first() {
                return Err(error.clone());
            }
        }
        let caller = Relayed::Wire(WireDoor::Cli);
        let answer = dispatcher.relayed(caller, id, input).await?;
        blocking(move || {
            let mut answer = answer;
            let healthy_count = before.iter().filter(|(_, res)| res.is_ok()).count();
            let post_wait = if healthy_count > 1 {
                Duration::ZERO
            } else {
                PATIENCE
            };
            if let Some(domains) = answer.get_mut("domains").and_then(Value::as_array_mut) {
                let aligned = domains.len() == self.sources.len();
                for (idx, entry) in domains.iter_mut().enumerate() {
                    if entry.get("ok").and_then(Value::as_bool) == Some(false) {
                        if entry.get("code").and_then(Value::as_str) == Some(keeper_private::BEHIND)
                        {
                            continue;
                        }
                        let named = entry.get("domain").and_then(Value::as_str);
                        let matched_before = named
                            .and_then(|d| before.iter().find(|(name, _)| name == d))
                            .or_else(|| aligned.then(|| &before[idx]));
                        if let Some((_, Err(error))) = matched_before {
                            *entry = json!({
                                "ok": false,
                                "code": error.reason,
                                "error": error.detail,
                            });
                            continue;
                        }
                        if let Some((name, Ok(was))) = matched_before {
                            let checked = match self.sources.iter().find(|s| &s.database == name) {
                                Some(source) => self
                                    .whole_within(source, Some(was), post_wait)
                                    .and_then(|now| {
                                        if !was.is_unbroken(&now) {
                                            return Err(unavailable(keeper_private::BEHIND));
                                        }
                                        let taken = std::mem::replace(entry, Value::Null);
                                        self.door
                                            .without(&self.server, source, taken)
                                            .map_err(|error| unknown(&error))?
                                            .ok_or_else(refused)
                                    }),
                                None => Err(refused()),
                            };
                            match checked {
                                Ok(filtered) => *entry = filtered,
                                Err(error) => {
                                    *entry = json!({
                                        "ok": false,
                                        "code": error.reason,
                                        "error": error.detail,
                                    });
                                }
                            }
                            continue;
                        }
                        let taken = std::mem::replace(entry, Value::Null);
                        let mut filtered = Some(taken);
                        let mut failed: Option<OpError> = None;
                        for (name, res) in &before {
                            if res.is_err() {
                                continue;
                            }
                            if let Some(source) = self.sources.iter().find(|s| &s.database == name)
                            {
                                let current = filtered.take().unwrap_or(Value::Null);
                                match self.door.without(&self.server, source, current) {
                                    Ok(Some(v)) => filtered = Some(v),
                                    Ok(None) => break,
                                    Err(error) => {
                                        failed = Some(unknown(&error));
                                        break;
                                    }
                                }
                            }
                        }
                        *entry = match (filtered, failed) {
                            (Some(v), None) => v,
                            (_, Some(error)) => json!({
                                "ok": false,
                                "code": error.reason,
                                "error": error.detail,
                            }),
                            _ => json!({
                                "ok": false,
                                "code": CODE,
                                "error": SENTENCE,
                            }),
                        };
                        continue;
                    }
                    let Some(domain) = entry.get("domain").and_then(Value::as_str) else {
                        *entry = json!({
                            "ok": false,
                            "code": CODE,
                            "error": SENTENCE,
                        });
                        continue;
                    };
                    let Some(source) = self.sources.iter().find(|s| s.database == domain) else {
                        *entry = json!({
                            "ok": false,
                            "code": CODE,
                            "error": SENTENCE,
                        });
                        continue;
                    };
                    let was = before
                        .iter()
                        .find(|(name, _)| name == domain)
                        .map(|(_, res)| res.as_ref());
                    let checked = match was {
                        Some(Ok(was)) => {
                            self.whole_within(source, Some(was), post_wait)
                                .and_then(|now| {
                                    if !was.is_unbroken(&now) {
                                        return Err(unavailable(keeper_private::BEHIND));
                                    }
                                    let taken = std::mem::replace(entry, Value::Null);
                                    self.door
                                        .without(&self.server, source, taken)
                                        .map_err(|error| unknown(&error))?
                                        .ok_or_else(refused)
                                })
                        }
                        Some(Err(error)) => Err(error.clone()),
                        None => Err(unavailable(keeper_private::BEHIND)),
                    };
                    match checked {
                        Ok(filtered) => *entry = filtered,
                        Err(error) => {
                            *entry = json!({
                                "ok": false,
                                "code": error.reason,
                                "error": error.detail,
                            });
                        }
                    }
                }
                if let Some(flush_err) = answer.get_mut("flush_error") {
                    let mut filtered = std::mem::replace(flush_err, Value::Null);
                    for source in &self.sources {
                        let settled_ok = before
                            .iter()
                            .any(|(name, res)| name == &source.database && res.is_ok());
                        if !settled_ok {
                            continue;
                        }
                        match self.door.without(&self.server, source, filtered) {
                            Ok(Some(v)) => filtered = v,
                            _ => {
                                filtered = Value::Null;
                                break;
                            }
                        }
                    }
                    *flush_err = filtered;
                    if answer.get("flush_error") == Some(&Value::Null) {
                        if let Some(obj) = answer.as_object_mut() {
                            obj.remove("flush_error");
                        }
                    }
                }
                return Ok(answer);
            }
            let named = answer
                .get("domain")
                .and_then(Value::as_str)
                .map(str::to_owned);
            let sources: Vec<&Source> = match named.as_deref() {
                Some(domain) => {
                    let matched: Vec<&Source> = self
                        .sources
                        .iter()
                        .filter(|source| source.database == domain)
                        .collect();
                    if matched.is_empty() {
                        return Err(refused());
                    }
                    matched
                }
                None => self.sources.iter().collect(),
            };
            sources.into_iter().try_fold(answer, |answer, source| {
                let was = before
                    .iter()
                    .find(|(name, _)| name == &source.database)
                    .ok_or_else(|| unavailable(keeper_private::BEHIND))?
                    .1
                    .as_ref()
                    .map_err(Clone::clone)?;
                let now = self.whole(source, Some(was))?;
                if !was.is_unbroken(&now) {
                    return Err(unavailable(keeper_private::BEHIND));
                }
                let told = self.door.without(&self.server, source, answer);
                told.map_err(|error| unknown(&error))?.ok_or_else(refused)
            })
        })
        .await
    }

    /// How `input` addresses the domains this command opened.
    fn source(&self, spec: &OperationSpec, input: &Value) -> TargetDomain {
        let Scope::Domain(pointer) = spec.scope else {
            return TargetDomain::Omitted;
        };
        let Some(domain) = input
            .pointer(pointer)
            .and_then(|v| v.get("domain"))
            .and_then(Value::as_str)
        else {
            return TargetDomain::Omitted;
        };
        match self.sources.iter().find(|source| source.database == domain) {
            Some(source) => TargetDomain::Opened(source.clone()),
            None => TargetDomain::NamedNotOpened,
        }
    }

    /// [`whole`], of one of its sources.
    fn whole(&self, source: &Source, was: Option<&LeftOut>) -> Result<LeftOut, OpError> {
        whole(&self.door, &self.server, source, was)
    }

    fn whole_within(
        &self,
        source: &Source,
        was: Option<&LeftOut>,
        wait: Duration,
    ) -> Result<LeftOut, OpError> {
        whole_within(&self.door, &self.server, source, was, wait)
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
        keeper_ports::ReplicaError::Remote { code, .. } if code == keeper_private::BEHIND => {
            unavailable(keeper_private::BEHIND)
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
    if let keeper_ports::ReplicaError::Remote { code, .. } = error {
        if code == keeper_private::BEHIND {
            return unavailable(keeper_private::BEHIND);
        }
    }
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

    /// A copy of which more is to come is not told from, and what is marked while a command runs
    /// takes its answer back.
    #[test]
    fn a_command_waits_for_the_rest_of_a_copy() {
        use std::sync::atomic::Ordering;
        let tables = Arc::new(keeper_testkit::tables::Tables::new());
        let source = Source {
            database: "mine".to_owned(),
            replica: Arc::clone(&tables) as _,
            actor: "ana".to_owned(),
            client: "cli".to_owned(),
        };
        let shut = Shut {
            door: Door::unread(),
            server: "https://hq.example".to_owned(),
            sources: vec![source.clone()],
        };
        let was = shut.whole(&source, None).expect("whole");
        tables.is_behind.store(true, Ordering::SeqCst);
        let error = shut
            .whole(&source, Some(&was))
            .err()
            .expect("more is to come");
        assert_eq!(
            (error.reason.as_str(), error.retryable),
            ("still_fetching", true)
        );
        assert!(error.detail.contains("still fetching"), "{}", error.detail);
        tables.is_behind.store(false, Ordering::SeqCst);
        assert!(shut.whole(&source, Some(&was)).is_ok());
        let node = json!({"id": "01J00000000000000000000001", "graph": "mine", "kind": "Note",
            "title": "Kept", "description": "#private", "properties": {}, "lifecycle": "active"});
        tables.put("kg_nodes", node);
        let error = shut.whole(&source, Some(&was)).err().expect("a mark came");
        assert_eq!(error.reason, "marks_moved");
    }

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

    /// Across multiple domains with no `--domain`, one behind domain reports `still_fetching` in
    /// its own entry while healthy domains go on; a write without `--domain` refuses while any
    /// domain is behind.
    #[tokio::test]
    async fn call_over_all_isolates_behind_domain_on_read_and_refuses_on_write() {
        use keeper_jobs::module::{JobsBinding, JobsModule};
        use keeper_jobs::Jobs;
        use keeper_runtime::{AppInfo, Runtime};
        use std::sync::atomic::Ordering;

        let dir = tempfile::tempdir().expect("tempdir");
        let server = "https://hq.example";
        let open_t = Arc::new(keeper_testkit::tables::Tables::new());
        let behind_t = Arc::new(keeper_testkit::tables::Tables::new());
        behind_t.is_behind.store(true, Ordering::SeqCst);

        let open_src = Source {
            database: "open".to_owned(),
            replica: Arc::clone(&open_t) as _,
            actor: "ana".to_owned(),
            client: "cli".to_owned(),
        };
        let behind_src = Source {
            database: "behind".to_owned(),
            replica: Arc::clone(&behind_t) as _,
            actor: "ana".to_owned(),
            client: "cli".to_owned(),
        };
        let door = Door::unread();
        let jobs = JobsModule::new(vec![
            JobsBinding {
                server: server.to_owned(),
                jobs: Jobs::new(open_src.clone(), &dir.path().join("open.jobs")),
            },
            JobsBinding {
                server: server.to_owned(),
                jobs: Jobs::new(behind_src.clone(), &dir.path().join("behind.jobs")),
            },
        ])
        .behind(&door);
        let info = AppInfo {
            version: String::new(),
            build: String::new(),
            snapshot_digest: String::new(),
            module_digests: Default::default(),
            domains: Vec::new(),
            reserved_actions: Vec::new(),
        };
        let (_rt, dispatcher) = Runtime::build(info, vec![Arc::new(jobs)]).expect("runtime");

        let shut = Arc::new(Shut {
            door,
            server: server.to_owned(),
            sources: vec![open_src, behind_src],
        });

        let started = std::time::Instant::now();
        let listed = Arc::clone(&shut)
            .call(&dispatcher, "jobs.ls", json!({}))
            .await
            .expect("jobs.ls across domains");
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "multi-domain jobs.ls stalled behind a behind domain: {:?}",
            started.elapsed()
        );
        let domains = listed["domains"].as_array().expect("domains array");
        assert_eq!(domains.len(), 2);
        assert_eq!(domains[0]["domain"], "open");
        assert_eq!(domains[1]["ok"], false);
        assert_eq!(domains[1]["code"], keeper_private::BEHIND);

        let err = shut
            .call(&dispatcher, "jobs.cancel", json!({"job_id": "01JOB"}))
            .await
            .expect_err("write across domains refuses while one is behind");
        assert_eq!(err.reason, keeper_private::BEHIND);
    }

    /// When a write through `Shut::call` commits and the replica becomes behind
    /// right after, `Shut::call` seals the reply instead of returning `still_fetching`.
    #[tokio::test]
    async fn committed_write_is_sealed_not_refused_when_replica_falls_behind_mid_write() {
        use keeper_runtime::{AppInfo, Runtime};
        use keeper_runtime_api::{
            Bindings, CallContext, CliHint, Contributions, Kind, Manifest, Module, Write,
        };
        use std::sync::atomic::Ordering;

        fn obj_schema() -> schemars::Schema {
            schemars::json_schema!({"type": "object"})
        }

        static OPS: &[OperationSpec] = &[OperationSpec {
            id: "shelf.write",
            kind: Kind::Command,
            effect: Effect::Write,
            summary: "fixture",
            scope: Scope::Domain("/target"),
            private: Private::LeavesOut,
            proposal: ProposalForm::None,
            input: obj_schema,
            output: obj_schema,
            concise: &[],
            page: None,
            cli: CliHint {
                words: &[],
                positional: &[],
            },
            wire_forbid: &[],
            wire_fix: &[],
            to_proposal: None,
            wire_refuse: None,
            wire_gate: None,
            vectors: &[],
        }];

        struct WriteFlip {
            tables: Arc<keeper_testkit::tables::Tables>,
        }
        impl Module for WriteFlip {
            fn manifest(&self) -> Manifest {
                Manifest {
                    id: "shelf",
                    requires: &[],
                    operations: OPS,
                    contributions: &Contributions::NONE,
                }
            }
            fn bind(&self, bindings: &mut Bindings) {
                let tables = Arc::clone(&self.tables);
                bindings.write("shelf.write", move |_: CallContext<Write>, _: Value| {
                    tables.is_behind.store(true, Ordering::SeqCst);
                    async move { Ok(json!({"ok": true, "note": "sensitive"})) }
                });
            }
        }

        let server = "https://hq.example";
        let tables = Arc::new(keeper_testkit::tables::Tables::new());
        let src = Source {
            database: "mine".to_owned(),
            replica: Arc::clone(&tables) as _,
            actor: "ana".to_owned(),
            client: "cli".to_owned(),
        };
        let info = AppInfo {
            version: String::new(),
            build: String::new(),
            snapshot_digest: String::new(),
            module_digests: Default::default(),
            domains: Vec::new(),
            reserved_actions: Vec::new(),
        };
        let (_rt, dispatcher) = Runtime::build(
            info,
            vec![Arc::new(WriteFlip {
                tables: Arc::clone(&tables),
            })],
        )
        .expect("runtime");
        let shut = Arc::new(Shut {
            door: Door::unread(),
            server: server.to_owned(),
            sources: vec![src],
        });
        let out = shut
            .call(
                &dispatcher,
                "shelf.write",
                json!({"target": {"server": server, "domain": "mine"}}),
            )
            .await
            .expect("committed write seals instead of returning still_fetching");
        assert_eq!(out, json!({"ok": true}));
    }

    /// `Private::CarriesNone` domain ops (such as `rooms.preview_addressees`) still wait/refuse
    /// when their domain is behind and run through `Relayed::Wire`, while an explicitly named
    /// domain not opened by this CLI fails fast without stalling on unrelated behind domains.
    #[tokio::test]
    async fn call_gates_carries_none_domain_op_and_skips_unknown_domain_without_stalling() {
        use keeper_runtime::{AppInfo, Runtime};
        use keeper_runtime_api::{
            Bindings, CallContext, Caller, CliHint, Contributions, Kind, Manifest, Module, Read,
        };
        use std::sync::atomic::{AtomicBool, Ordering};

        // Confirm the real catalogue operation has the exact shape modeled below.
        let real_spec = keeper_rooms_api::OPERATIONS
            .iter()
            .find(|spec| spec.id == "rooms.preview_addressees")
            .expect("rooms.preview_addressees in catalogue");
        assert_eq!(real_spec.scope, Scope::Domain("/target"));
        assert_eq!(real_spec.private, Private::CarriesNone);

        fn obj_schema() -> schemars::Schema {
            schemars::json_schema!({"type": "object"})
        }

        static OPS: &[OperationSpec] = &[OperationSpec {
            id: "rooms.preview_addressees",
            kind: Kind::Query,
            effect: Effect::Read,
            summary: "fixture",
            scope: Scope::Domain("/target"),
            private: Private::CarriesNone,
            proposal: ProposalForm::None,
            input: obj_schema,
            output: obj_schema,
            concise: &[],
            page: None,
            cli: CliHint {
                words: &[],
                positional: &[],
            },
            wire_forbid: &[],
            wire_fix: &[],
            to_proposal: None,
            wire_refuse: None,
            wire_gate: None,
            vectors: &[],
        }];

        struct FixtureRooms {
            saw_wire_caller: Arc<AtomicBool>,
        }
        impl Module for FixtureRooms {
            fn manifest(&self) -> Manifest {
                Manifest {
                    id: "rooms",
                    requires: &[],
                    operations: OPS,
                    contributions: &Contributions::NONE,
                }
            }
            fn bind(&self, bindings: &mut Bindings) {
                let saw_wire = Arc::clone(&self.saw_wire_caller);
                bindings.read(
                    "rooms.preview_addressees",
                    move |ctx: CallContext<Read>, input: Value| {
                        let saw_wire = Arc::clone(&saw_wire);
                        async move {
                            assert_eq!(
                                ctx.caller(),
                                &Caller::Wire {
                                    door: WireDoor::Cli
                                },
                                "Shut must relay CarriesNone domain ops as Caller::Wire"
                            );
                            saw_wire.store(true, Ordering::SeqCst);
                            let domain = input["target"]["domain"].as_str().unwrap_or("");
                            if domain == "behind" {
                                Ok(json!({"addressees": []}))
                            } else {
                                Err(OpError::new(
                                    ErrorCode::NotFound,
                                    "unknown_domain",
                                    "unknown_domain",
                                ))
                            }
                        }
                    },
                );
            }
        }

        let server = "https://hq.example";
        let behind_t = Arc::new(keeper_testkit::tables::Tables::new());
        behind_t.is_behind.store(true, Ordering::SeqCst);

        let behind_src = Source {
            database: "behind".to_owned(),
            replica: Arc::clone(&behind_t) as _,
            actor: "ana".to_owned(),
            client: "cli".to_owned(),
        };
        let door = Door::unread();
        let saw_wire_caller = Arc::new(AtomicBool::new(false));
        let info = AppInfo {
            version: String::new(),
            build: String::new(),
            snapshot_digest: String::new(),
            module_digests: Default::default(),
            domains: Vec::new(),
            reserved_actions: Vec::new(),
        };
        let (_rt, dispatcher) = Runtime::build(
            info,
            vec![Arc::new(FixtureRooms {
                saw_wire_caller: Arc::clone(&saw_wire_caller),
            })],
        )
        .expect("runtime");

        let shut = Arc::new(Shut {
            door,
            server: server.to_owned(),
            sources: vec![behind_src],
        });

        let err = Arc::clone(&shut)
            .call(
                &dispatcher,
                "rooms.preview_addressees",
                json!({"target": {"server": server, "domain": "behind"}, "room_id": "r1"}),
            )
            .await
            .expect_err("CarriesNone domain op must refuse while behind");
        assert_eq!(err.reason, keeper_private::BEHIND);
        assert!(
            !saw_wire_caller.load(Ordering::SeqCst),
            "handler must not run while behind"
        );

        let started = std::time::Instant::now();
        let err = Arc::clone(&shut)
            .call(
                &dispatcher,
                "rooms.preview_addressees",
                json!({"target": {"server": server, "domain": "unopened"}, "room_id": "r1"}),
            )
            .await
            .expect_err(
                "named unopened domain returns not_found without stalling on behind domain",
            );
        assert_ne!(err.reason, keeper_private::BEHIND);
        assert!(
            started.elapsed() < Duration::from_millis(150),
            "unopened domain stalled for {:?}",
            started.elapsed()
        );

        // Once settled, the op runs and receives Caller::Wire (never Caller::Local).
        behind_t.is_behind.store(false, Ordering::SeqCst);
        let ok = shut
            .call(
                &dispatcher,
                "rooms.preview_addressees",
                json!({"target": {"server": server, "domain": "behind"}, "room_id": "r1"}),
            )
            .await
            .expect("CarriesNone domain op succeeds once settled");
        assert_eq!(ok["addressees"], json!([]));
        assert!(saw_wire_caller.load(Ordering::SeqCst));
    }

    /// When a multi-domain read returns `ok: false` entries and one domain
    /// falls behind mid-read, that domain's entry preserves `still_fetching`
    /// (never falsely `"private"`) and an unrelated healthy domain's error
    /// entry stays untouched. When all domains are already behind, `jobs.ls`
    /// short-circuits without dispatching again.
    #[tokio::test]
    async fn call_over_all_preserves_still_fetching_on_error_entry_when_domain_goes_behind() {
        use keeper_runtime::{AppInfo, Runtime};
        use keeper_runtime_api::{
            Bindings, CallContext, CliHint, Contributions, Kind, Manifest, Module, Read,
        };
        use std::sync::atomic::{AtomicUsize, Ordering};

        fn obj_schema() -> schemars::Schema {
            schemars::json_schema!({"type": "object"})
        }

        static OPS: &[OperationSpec] = &[OperationSpec {
            id: "jobs.ls",
            kind: Kind::Query,
            effect: Effect::Read,
            summary: "fixture",
            scope: Scope::Domain("/target"),
            private: Private::LeavesOut,
            proposal: ProposalForm::None,
            input: obj_schema,
            output: obj_schema,
            concise: &[],
            page: None,
            cli: CliHint {
                words: &[],
                positional: &[],
            },
            wire_forbid: &[],
            wire_fix: &[],
            to_proposal: None,
            wire_refuse: None,
            wire_gate: None,
            vectors: &[],
        }];

        struct FixtureJobs {
            flip: Arc<keeper_testkit::tables::Tables>,
            calls: Arc<AtomicUsize>,
        }
        impl Module for FixtureJobs {
            fn manifest(&self) -> Manifest {
                Manifest {
                    id: "jobs",
                    requires: &[],
                    operations: OPS,
                    contributions: &Contributions::NONE,
                }
            }
            fn bind(&self, bindings: &mut Bindings) {
                let flip = Arc::clone(&self.flip);
                let calls = Arc::clone(&self.calls);
                bindings.read("jobs.ls", move |_ctx: CallContext<Read>, _input: Value| {
                    let flip = Arc::clone(&flip);
                    let calls = Arc::clone(&calls);
                    async move {
                        calls.fetch_add(1, Ordering::SeqCst);
                        flip.is_behind.store(true, Ordering::SeqCst);
                        Ok(json!({
                            "domains": [
                                {"ok": false, "code": "client.error", "error": "first failed"},
                                {"ok": false, "code": "client.error", "error": "second failed"}
                            ]
                        }))
                    }
                });
            }
        }

        let server = "https://hq.example";
        let first_t = Arc::new(keeper_testkit::tables::Tables::new());
        let second_t = Arc::new(keeper_testkit::tables::Tables::new());
        let calls = Arc::new(AtomicUsize::new(0));
        let info = AppInfo {
            version: String::new(),
            build: String::new(),
            snapshot_digest: String::new(),
            module_digests: Default::default(),
            domains: Vec::new(),
            reserved_actions: Vec::new(),
        };
        let (_rt, dispatcher) = Runtime::build(
            info,
            vec![Arc::new(FixtureJobs {
                flip: Arc::clone(&first_t),
                calls: Arc::clone(&calls),
            })],
        )
        .expect("runtime");
        let shut = Arc::new(Shut {
            door: Door::unread(),
            server: server.to_owned(),
            sources: vec![
                Source {
                    database: "first".to_owned(),
                    replica: Arc::clone(&first_t) as _,
                    actor: "ana".to_owned(),
                    client: "cli".to_owned(),
                },
                Source {
                    database: "second".to_owned(),
                    replica: Arc::clone(&second_t) as _,
                    actor: "ana".to_owned(),
                    client: "cli".to_owned(),
                },
            ],
        });

        let started = std::time::Instant::now();
        let listed = Arc::clone(&shut)
            .call(&dispatcher, "jobs.ls", json!({}))
            .await
            .expect("jobs.ls");
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "post-read check must not stall healthy second domain: {:?}",
            started.elapsed()
        );
        let domains = listed["domains"].as_array().expect("domains array");
        assert_eq!(domains.len(), 2);
        assert_eq!(
            domains[0]["code"],
            keeper_private::BEHIND,
            "domain falling behind mid-read must stay still_fetching, not private: {domains:?}"
        );
        assert_eq!(
            domains[1]["code"], "client.error",
            "healthy domain's error entry must not be hit by another domain going behind: {domains:?}"
        );
        assert_eq!(calls.load(Ordering::SeqCst), 1);

        // When every domain is already behind, call_over_all short-circuits
        // without dispatching into the handler again.
        second_t.is_behind.store(true, Ordering::SeqCst);
        let all_behind = shut
            .call(&dispatcher, "jobs.ls", json!({}))
            .await
            .expect("all-behind jobs.ls");
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        let domains = all_behind["domains"].as_array().expect("domains");
        assert_eq!(domains.len(), 2);
        assert_eq!(domains[0]["code"], keeper_private::BEHIND);
        assert_eq!(domains[1]["code"], keeper_private::BEHIND);
    }
}
