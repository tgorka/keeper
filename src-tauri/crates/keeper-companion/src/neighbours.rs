//! `companion.neighbours` (`secret`, Story 3.3): files, pull requests, notes
//! and people linked to one local conversation, resolved in memory for
//! keeper's main window alone.
//!
//! All policy lives here; the provider (`CompanionServer::neighbour_facts`)
//! extracts typed evidence from one opening snapshot and closes its socket.
//! Unknown, foreign, removed, subagent, stale-archive, switched-off and
//! disconnected requests fail before any server call. At most one read runs
//! per companion at a time, identical calls coalesce, misses obey a 5 s global
//! and 30 s per-identity cooldown, and only the current in-memory view model
//! (never raw `NeighbourFacts`) is cached.

use std::collections::HashSet;
use std::path::{Component, Path};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use keeper_companion_api::{
    CompanionNeighboursVm, CompanionReason, NeighbourNodeKind, NeighbourNodeVm, NeighbourPullVm,
    NeighboursInput,
};
use keeper_link_api::{Link, Resource};
use keeper_ports::companion::{
    NeighbourDriveQuery, NeighbourDriveReply, NeighbourFacts, NeighbourFileRequest,
    NeighbourNoteRequest, NeighbourNoteTarget, ResolvedNeighbourKind, THREAD_ID_MAX,
};
use tokio::sync::watch;

use crate::history::render;
use crate::{lock, Companion, Connection, Fault};

/// Maximum wall-clock wait for one `CompanionServer::neighbour_facts` snapshot.
pub const DEADLINE: Duration = Duration::from_secs(10);

/// Global cooldown between cache-miss starts across the companion (5 s).
pub const GLOBAL_COOLDOWN_MS: u64 = 5_000;

/// Per-identity cooldown between cache-miss starts and cache freshness window (30 s).
pub const IDENTITY_COOLDOWN_MS: u64 = 30_000;

/// Retention window for recent start timestamps (30 s).
const TIMESTAMP_WINDOW_MS: u64 = 30_000;

/// Maximum resolved `Changed` file nodes returned.
pub const MAX_CHANGED_NODES: usize = 24;

/// Maximum resolved `Note` + `Person` nodes combined returned.
pub const MAX_NOTE_PERSON_NODES: usize = 12;

/// Maximum validated GitHub pull requests returned.
pub const MAX_PULLS: usize = 8;

/// Maximum characters of a cleaned node title.
pub const MAX_TITLE_CHARS: usize = 120;

/// Maximum JSON-encoded byte size of `CompanionNeighboursVm` (64 KiB).
pub const MAX_ENCODED_BYTES: usize = 65_536;

/// Maximum UTF-8 byte length of a single file path, link token or PR URL.
const MAX_OPERAND_BYTES: usize = 1_024;

/// Maximum path segments of a relative path.
const MAX_PATH_SEGMENTS: usize = 64;

/// Maximum unique validated file candidates forwarded to drive resolution.
const MAX_FILE_CANDIDATES: usize = 128;

/// Maximum unique validated note candidates forwarded to drive resolution.
const MAX_NOTE_CANDIDATES: usize = 32;

/// Maximum positive JavaScript safe integer (`2^53 - 1`).
const MAX_JS_SAFE_INT: u64 = 9_007_199_254_740_991;

type Outcome = Result<CompanionNeighboursVm, Fault>;

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
struct CacheKey {
    connection_gen: u64,
    environment_id: String,
    project_id: String,
    thread_id: String,
    updated_at_ms: u64,
    drives_stamp: String,
}

struct CachedEntry {
    key: CacheKey,
    value: CompanionNeighboursVm,
    cached_at_ms: u64,
}

struct InFlight {
    key: CacheKey,
    done: watch::Sender<Option<Outcome>>,
}

struct StartRecord {
    at_ms: u64,
    environment_id: String,
    thread_id: String,
}

#[derive(Default)]
struct State {
    /// At most one cached result: the current in-memory view model only.
    cached: Option<CachedEntry>,
    /// At most one in-flight read per companion.
    in_flight: Option<Arc<InFlight>>,
    /// Recent cache-miss start timestamps within the last 30 s.
    starts: Vec<StartRecord>,
}

/// Cached neighbour state, coalescing slot and cooldown timestamps owned by [`Companion`].
pub struct Slot {
    state: Mutex<State>,
    /// Bumped on stop, connect, disconnect or server environment switch to
    /// wake and cancel any in-flight work immediately.
    invalidated: watch::Sender<u64>,
}

impl Default for Slot {
    fn default() -> Self {
        Self {
            state: Mutex::new(State::default()),
            invalidated: watch::Sender::new(0),
        }
    }
}

enum Plan {
    Hit(CompanionNeighboursVm),
    Wait(watch::Receiver<Option<Outcome>>),
    Lead(Arc<InFlight>),
}

impl Slot {
    pub(crate) fn clear(&self) {
        let mut state = lock(&self.state);
        state.cached = None;
        state.starts.clear();
        let active = state.in_flight.take();
        drop(state);
        if let Some(active) = active {
            let _ = active
                .done
                .send_replace(Some(Err(Fault::Unavailable(CompanionReason::NotConnected))));
        }
        self.invalidated.send_modify(|n| *n = n.saturating_add(1));
    }

    fn subscribe_invalidated(&self) -> watch::Receiver<u64> {
        self.invalidated.subscribe()
    }

    fn acquire(&self, companion: &Companion, key: &CacheKey, now_ms: u64) -> Result<Plan, Fault> {
        let mut state = lock(&self.state);
        if !companion.switched_on() {
            return Err(Fault::Unavailable(CompanionReason::Off));
        }
        if companion.connection_generation() != key.connection_gen {
            return Err(Fault::Unavailable(CompanionReason::NotConnected));
        }
        if let Some(entry) = &state.cached {
            let fresh =
                entry.cached_at_ms <= now_ms && now_ms - entry.cached_at_ms < IDENTITY_COOLDOWN_MS;
            if entry.key == *key && fresh {
                return Ok(Plan::Hit(entry.value.clone()));
            }
        }
        if let Some(active) = &state.in_flight {
            if active.key == *key {
                return Ok(Plan::Wait(active.done.subscribe()));
            }
            return Err(Fault::Busy);
        }
        state
            .starts
            .retain(|rec| rec.at_ms <= now_ms && now_ms - rec.at_ms < TIMESTAMP_WINDOW_MS);
        if state
            .starts
            .iter()
            .any(|rec| now_ms - rec.at_ms < GLOBAL_COOLDOWN_MS)
        {
            return Err(Fault::Busy);
        }
        if state.starts.iter().any(|rec| {
            rec.environment_id == key.environment_id
                && rec.thread_id == key.thread_id
                && now_ms - rec.at_ms < IDENTITY_COOLDOWN_MS
        }) {
            return Err(Fault::Busy);
        }
        state.starts.push(StartRecord {
            at_ms: now_ms,
            environment_id: key.environment_id.clone(),
            thread_id: key.thread_id.clone(),
        });
        let in_flight = Arc::new(InFlight {
            key: key.clone(),
            done: watch::Sender::new(None),
        });
        state.in_flight = Some(Arc::clone(&in_flight));
        Ok(Plan::Lead(in_flight))
    }
}

struct InFlightGuard<'a> {
    slot: &'a Slot,
    in_flight: Arc<InFlight>,
    finished: bool,
}

impl InFlightGuard<'_> {
    fn finish(
        mut self,
        companion: &Companion,
        key: &CacheKey,
        started_at_ms: u64,
        outcome: Outcome,
    ) -> Outcome {
        self.finished = true;
        let mut state = lock(&self.slot.state);
        let still_ours = state
            .in_flight
            .as_ref()
            .is_some_and(|cur| Arc::ptr_eq(cur, &self.in_flight));
        if still_ours {
            state.in_flight = None;
        }
        let valid = still_ours
            && companion.switched_on()
            && companion.connection_generation() == key.connection_gen;
        let final_outcome = match outcome {
            Ok(vm) if valid => {
                state.cached = Some(CachedEntry {
                    key: key.clone(),
                    value: vm.clone(),
                    cached_at_ms: started_at_ms,
                });
                Ok(vm)
            }
            Ok(_) => {
                let reason = if !companion.switched_on() {
                    CompanionReason::Off
                } else {
                    CompanionReason::NotConnected
                };
                Err(Fault::Unavailable(reason))
            }
            Err(fault) => Err(fault),
        };
        drop(state);
        let _ = self
            .in_flight
            .done
            .send_replace(Some(final_outcome.clone()));
        final_outcome
    }
}

impl Drop for InFlightGuard<'_> {
    fn drop(&mut self) {
        if !self.finished {
            let mut state = lock(&self.slot.state);
            if state
                .in_flight
                .as_ref()
                .is_some_and(|cur| Arc::ptr_eq(cur, &self.in_flight))
            {
                state.in_flight = None;
            }
            drop(state);
            let _ = self.in_flight.done.send_if_modified(|slot| {
                if slot.is_none() {
                    *slot = Some(Err(Fault::Unavailable(CompanionReason::NotConnected)));
                    true
                } else {
                    false
                }
            });
        }
    }
}

/// Clear cached neighbours and cancel in-flight work when the companion run stops.
pub fn stopped(companion: &Companion) {
    companion.bump_connection_generation();
}

/// `companion.neighbours` (`secret`, main window only): files, pull requests,
/// notes and people linked to one local conversation, resolved in memory.
pub async fn neighbours(
    companion: &Companion,
    input: NeighboursInput,
) -> Result<CompanionNeighboursVm, Fault> {
    let result = neighbours_inner(companion, input).await;
    if let Err(fault) = &result {
        tracing::debug!(fault = fault.word(), "companion: neighbours refused");
    }
    result
}

async fn neighbours_inner(
    companion: &Companion,
    input: NeighboursInput,
) -> Result<CompanionNeighboursVm, Fault> {
    companion.server().map_err(Fault::Unavailable)?;
    let env = check_id("environmentId", &input.environment_id)?;
    let thread_id = check_id("threadId", &input.thread_id)?;

    if *companion.notices().connection().borrow() == Connection::Disconnected {
        return Err(Fault::Unavailable(CompanionReason::NotConnected));
    }
    if let Some(reason) = companion.index().reason() {
        return Err(Fault::Unavailable(reason));
    }

    let gen_before = companion.connection_generation();
    let mut invalidated = companion.neighbours().subscribe_invalidated();

    let (has_listing, listed_env, local) = companion.listing(|listing| {
        let has_listing = listing.as_of_ms().is_some();
        let listed_env = listing.environment().to_owned();
        let local = if has_listing {
            companion.index().lookup_local(listing, thread_id)
        } else {
            None
        };
        (has_listing, listed_env, local)
    });
    if !has_listing {
        let reason = companion
            .index()
            .reason()
            .unwrap_or(CompanionReason::NotConnected);
        return Err(Fault::Unavailable(reason));
    }

    companion.only_here(Some(env))?;
    if listed_env.is_empty() || listed_env != env {
        return Err(Fault::OtherMachine);
    }
    if companion.environment().as_deref() != Some(env) {
        return Err(Fault::OtherMachine);
    }

    let Some((row, project)) = local else {
        return Err(Fault::UnknownThread);
    };
    let project_id = row.project_id;
    let updated_at_ms = row.updated_at_ms;
    let workspace_root = project.and_then(|p| p.workspace_root);

    recheck_still_valid(companion, gen_before, env)?;

    let drives_stamp = {
        let drives = companion.drives();
        let handle = tokio::task::spawn_blocking(move || drives.neighbours_stamp());
        tokio::select! {
            biased;
            _ = invalidated.changed() => {
                return Err(invalidated_fault(companion, gen_before, env));
            }
            res = companion.until_off(handle) => match res {
                Err(reason) => return Err(Fault::Unavailable(reason)),
                Ok(Ok(stamp)) => stamp,
                Ok(Err(_)) => return Err(Fault::Unavailable(CompanionReason::Disk)),
            },
        }
    };

    recheck_still_valid(companion, gen_before, env)?;
    ensure_local_thread(companion, thread_id, &project_id)?;

    let key = CacheKey {
        connection_gen: gen_before,
        environment_id: env.to_owned(),
        project_id: project_id.clone(),
        thread_id: thread_id.to_owned(),
        updated_at_ms,
        drives_stamp,
    };
    let now_ms = companion.now_ms();

    match companion.neighbours().acquire(companion, &key, now_ms)? {
        Plan::Hit(vm) => Ok(vm),
        Plan::Wait(mut rx) => {
            let waited = tokio::select! {
                biased;
                _ = invalidated.changed() => {
                    return Err(invalidated_fault(companion, gen_before, env));
                }
                res = companion.until_off(rx.wait_for(Option::is_some)) => match res {
                    Err(reason) => return Err(Fault::Unavailable(reason)),
                    Ok(Ok(guard)) => guard
                        .as_ref()
                        .cloned()
                        .unwrap_or(Err(Fault::Unavailable(CompanionReason::NotConnected))),
                    Ok(Err(_)) => return Err(invalidated_fault(companion, gen_before, env)),
                },
            };
            let vm = waited?;
            recheck_still_valid(companion, gen_before, env)?;
            ensure_local_thread(companion, thread_id, &project_id)?;
            Ok(vm)
        }
        Plan::Lead(in_flight) => {
            let guard = InFlightGuard {
                slot: companion.neighbours(),
                in_flight,
                finished: false,
            };
            let target = FetchTarget {
                gen_before,
                env,
                thread_id,
                project_id: &project_id,
                workspace_root: workspace_root.as_deref(),
            };
            let outcome = fetch_and_resolve(companion, &target, &mut invalidated).await;
            guard.finish(companion, &key, now_ms, outcome)
        }
    }
}

struct FetchTarget<'a> {
    gen_before: u64,
    env: &'a str,
    thread_id: &'a str,
    project_id: &'a str,
    workspace_root: Option<&'a str>,
}

async fn fetch_and_resolve(
    companion: &Companion,
    target: &FetchTarget<'_>,
    invalidated: &mut watch::Receiver<u64>,
) -> Outcome {
    let fetch = tokio::time::timeout(
        DEADLINE,
        companion
            .ask(|server| server.neighbour_facts(target.env, target.thread_id, target.project_id)),
    );
    let facts = tokio::select! {
        biased;
        _ = invalidated.changed() => {
            return Err(invalidated_fault(companion, target.gen_before, target.env));
        }
        outcome = fetch => match outcome {
            Ok(Ok(facts)) => facts,
            Ok(Err(fault)) => return Err(fault),
            Err(_) => return Err(Fault::Unavailable(CompanionReason::NotRunning)),
        },
    };

    recheck_still_valid(companion, target.gen_before, target.env)?;
    ensure_local_thread(companion, target.thread_id, target.project_id)?;

    let (query, pulls, mut partial) = evaluate_facts(companion, &facts, target.workspace_root);

    let reply = {
        let drives = companion.drives();
        let handle = tokio::task::spawn_blocking(move || drives.resolve_neighbours(&query));
        tokio::select! {
            biased;
            _ = invalidated.changed() => {
                return Err(invalidated_fault(companion, target.gen_before, target.env));
            }
            res = companion.until_off(handle) => match res {
                Err(reason) => return Err(Fault::Unavailable(reason)),
                Ok(Ok(reply)) => reply,
                Ok(Err(_)) => return Err(Fault::Unavailable(CompanionReason::Disk)),
            },
        }
    };

    recheck_still_valid(companion, target.gen_before, target.env)?;
    ensure_local_thread(companion, target.thread_id, target.project_id)?;

    partial = partial || reply.partial;
    let mut vm = assemble_vm(companion, reply, pulls, partial);
    enforce_encoded_ceiling(&mut vm);
    Ok(vm)
}

fn check_id<'a>(field: &'static str, value: &'a str) -> Result<&'a str, Fault> {
    if value.trim().is_empty() || value.len() > THREAD_ID_MAX || value.chars().any(char::is_control)
    {
        return Err(Fault::Invalid {
            field,
            detail: "must be a non-empty identifier".to_owned(),
        });
    }
    Ok(value)
}

fn recheck_still_valid(companion: &Companion, gen_before: u64, env: &str) -> Result<(), Fault> {
    companion.server().map_err(Fault::Unavailable)?;
    if *companion.notices().connection().borrow() == Connection::Disconnected {
        return Err(Fault::Unavailable(CompanionReason::NotConnected));
    }
    if let Some(reason) = companion.index().reason() {
        return Err(Fault::Unavailable(reason));
    }
    if companion.connection_generation() != gen_before {
        return Err(Fault::Unavailable(CompanionReason::NotConnected));
    }
    let listed =
        companion.listing(|listing| listing.as_of_ms().map(|_| listing.environment().to_owned()));
    match listed {
        None => return Err(Fault::Unavailable(CompanionReason::NotConnected)),
        Some(listed_env) if listed_env.is_empty() || listed_env != env => {
            return Err(Fault::OtherMachine);
        }
        Some(_) => {}
    }
    if companion.environment().as_deref() != Some(env) {
        return Err(Fault::OtherMachine);
    }
    Ok(())
}

fn invalidated_fault(companion: &Companion, gen_before: u64, env: &str) -> Fault {
    recheck_still_valid(companion, gen_before, env)
        .err()
        .unwrap_or(Fault::Unavailable(CompanionReason::NotConnected))
}

fn ensure_local_thread(
    companion: &Companion,
    thread_id: &str,
    expected_project_id: &str,
) -> Result<(), Fault> {
    let still_there = companion.listing(|listing| {
        companion
            .index()
            .lookup_local(listing, thread_id)
            .is_some_and(|(row, _)| row.project_id == expected_project_id)
    });
    if still_there {
        Ok(())
    } else {
        Err(Fault::UnknownThread)
    }
}

/// Apply all companion-side security and redaction policies to raw provider
/// evidence, returning the validated drive query, validated PRs and `partial`.
fn evaluate_facts(
    companion: &Companion,
    facts: &NeighbourFacts,
    workspace_root: Option<&str>,
) -> (NeighbourDriveQuery, Vec<NeighbourPullVm>, bool) {
    let mut partial = facts.partial;

    // 1. Files: match the single allowed base root (explicit worktree if used,
    //    otherwise project workspace root). Never rebase a worktree.
    let raw_base = facts
        .worktree_path
        .as_deref()
        .filter(|s| !s.is_empty())
        .or_else(|| workspace_root.filter(|s| !s.is_empty()));
    let expected_base = raw_base.filter(|base| valid_base(base));

    let mut files = Vec::new();
    let mut seen_files: HashSet<NeighbourFileRequest> = HashSet::new();
    if let Some(base) = expected_base {
        let base_path = Path::new(base);
        for file in &facts.checkpoint_files {
            if file.scope_cwd != base {
                continue;
            }
            if file.path.len() > MAX_OPERAND_BYTES {
                partial = true;
                continue;
            }
            if !valid_rel_path(&file.path, &mut partial) {
                continue;
            }
            if keeper_paths::lexical_join(base_path, &file.path).is_err() {
                continue;
            }
            if is_redacted(companion, &file.path) {
                continue;
            }
            let req = NeighbourFileRequest {
                base: base.to_owned(),
                relative_path: file.path.clone(),
            };
            if seen_files.insert(req.clone()) {
                if files.len() >= MAX_FILE_CANDIDATES {
                    partial = true;
                } else {
                    files.push(req);
                }
            }
        }
    }

    // 2. Notes and people: parse once with `keeper_link_api::parse`, accepting
    //    only `Link::Resource(Node | Path)`, rejecting encoded separators,
    //    double escapes, controls and any redacted raw or decoded identifier.
    let mut notes = Vec::new();
    let mut seen_notes: HashSet<NeighbourNoteRequest> = HashSet::new();
    for token in &facts.note_tokens {
        let raw = token.token.as_str();
        if raw.is_empty() {
            continue;
        }
        if raw.len() > MAX_OPERAND_BYTES {
            partial = true;
            continue;
        }
        if raw.chars().any(char::is_control) || raw.contains('\\') || has_forbidden_link_escape(raw)
        {
            continue;
        }
        if is_redacted(companion, raw) {
            continue;
        }
        let Ok(Link::Resource(resource)) = keeper_link_api::parse(raw) else {
            continue;
        };
        let req = match resource {
            Resource::Node { domain, node } => {
                if node.is_empty()
                    || node.chars().any(char::is_control)
                    || node.contains('\\')
                    || is_redacted(companion, &domain)
                    || is_redacted(companion, &node)
                {
                    continue;
                }
                NeighbourNoteRequest {
                    domain,
                    target: NeighbourNoteTarget::Node { node_id: node },
                }
            }
            Resource::Path { domain, path } => {
                if path.len() > MAX_OPERAND_BYTES {
                    partial = true;
                    continue;
                }
                if !valid_rel_path(&path, &mut partial) {
                    continue;
                }
                if is_redacted(companion, &domain) || is_redacted(companion, &path) {
                    continue;
                }
                NeighbourNoteRequest {
                    domain,
                    target: NeighbourNoteTarget::Path { path },
                }
            }
        };
        if seen_notes.insert(req.clone()) {
            if notes.len() >= MAX_NOTE_CANDIDATES {
                partial = true;
            } else {
                notes.push(req);
            }
        }
    }

    // 3. Pull requests: strict GitHub.com allowlist with canonical URL byte equality.
    let mut pulls = Vec::new();
    let mut seen_pulls: HashSet<(String, u64)> = HashSet::new();
    for pull in &facts.pulls {
        if pull
            .host
            .as_deref()
            .is_some_and(|host| !host.eq_ignore_ascii_case("github.com"))
        {
            continue;
        }
        if pull.number == 0 || pull.number > MAX_JS_SAFE_INT {
            continue;
        }
        if !valid_github_repository(&pull.repository) {
            continue;
        }
        if pull.url.len() > MAX_OPERAND_BYTES {
            partial = true;
            continue;
        }
        let canonical = format!(
            "https://github.com/{}/pull/{}",
            pull.repository, pull.number
        );
        if pull.url != canonical {
            continue;
        }
        if is_redacted(companion, &pull.repository) || is_redacted(companion, &pull.url) {
            continue;
        }
        if !seen_pulls.insert((pull.repository.to_ascii_lowercase(), pull.number)) {
            continue;
        }
        if pulls.len() >= MAX_PULLS {
            partial = true;
            continue;
        }
        pulls.push(NeighbourPullVm {
            repository: pull.repository.clone(),
            number: pull.number,
        });
    }

    (NeighbourDriveQuery { files, notes }, pulls, partial)
}

fn assemble_vm(
    companion: &Companion,
    reply: NeighbourDriveReply,
    pulls: Vec<NeighbourPullVm>,
    mut partial: bool,
) -> CompanionNeighboursVm {
    let mut nodes = Vec::new();
    let mut seen_nodes: HashSet<(String, String, String)> = HashSet::new();

    let mut changed_count = 0usize;
    for resolved in reply.files.into_iter().flatten() {
        if !valid_resolved_identity(&resolved.server, &resolved.domain, &resolved.node_id) {
            continue;
        }
        let dedup = (
            resolved.server.clone(),
            resolved.domain.clone(),
            resolved.node_id.clone(),
        );
        if !seen_nodes.insert(dedup) {
            continue;
        }
        if changed_count >= MAX_CHANGED_NODES {
            partial = true;
            continue;
        }
        changed_count += 1;
        nodes.push(NeighbourNodeVm {
            server: resolved.server,
            domain: resolved.domain,
            node_id: resolved.node_id,
            title: clean_title(companion, &resolved.title),
            kind: NeighbourNodeKind::Changed,
        });
    }

    let mut note_person_count = 0usize;
    for resolved in reply.notes.into_iter().flatten() {
        if !valid_resolved_identity(&resolved.server, &resolved.domain, &resolved.node_id) {
            continue;
        }
        let kind = match resolved.kind {
            ResolvedNeighbourKind::Person => NeighbourNodeKind::Person,
            ResolvedNeighbourKind::Note | ResolvedNeighbourKind::Changed => NeighbourNodeKind::Note,
        };
        let dedup = (
            resolved.server.clone(),
            resolved.domain.clone(),
            resolved.node_id.clone(),
        );
        if !seen_nodes.insert(dedup) {
            continue;
        }
        if note_person_count >= MAX_NOTE_PERSON_NODES {
            partial = true;
            continue;
        }
        note_person_count += 1;
        nodes.push(NeighbourNodeVm {
            server: resolved.server,
            domain: resolved.domain,
            node_id: resolved.node_id,
            title: clean_title(companion, &resolved.title),
            kind,
        });
    }

    CompanionNeighboursVm {
        nodes,
        pulls,
        partial,
    }
}

fn valid_resolved_identity(server: &str, domain: &str, node_id: &str) -> bool {
    !server.is_empty()
        && !domain.is_empty()
        && !node_id.is_empty()
        && !server.chars().any(char::is_control)
        && !domain.chars().any(char::is_control)
        && !node_id.chars().any(char::is_control)
}

fn valid_base(base: &str) -> bool {
    if base.is_empty()
        || base.chars().any(char::is_control)
        || base.contains('\\')
        || has_encoded_traversal(base)
    {
        return false;
    }
    let path = Path::new(base);
    path.is_absolute()
        && !path
            .components()
            .any(|c| matches!(c, Component::ParentDir | Component::CurDir))
}

fn valid_rel_path(path: &str, partial: &mut bool) -> bool {
    if path.is_empty()
        || path.starts_with('/')
        || path.starts_with('\\')
        || path.contains('\\')
        || has_windows_drive_prefix(path)
        || path.chars().any(char::is_control)
        || has_encoded_traversal(path)
    {
        return false;
    }
    let Ok(segments) = keeper_paths::plain_segments(path) else {
        return false;
    };
    if segments.is_empty() {
        return false;
    }
    if segments.len() > MAX_PATH_SEGMENTS {
        *partial = true;
        return false;
    }
    true
}

fn has_windows_drive_prefix(path: &str) -> bool {
    let bytes = path.as_bytes();
    bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':'
}

fn has_encoded_traversal(text: &str) -> bool {
    let bytes = text.as_bytes();
    for i in 0..bytes.len().saturating_sub(2) {
        if bytes[i] == b'%' {
            let hi = bytes[i + 1].to_ascii_lowercase();
            let lo = bytes[i + 2].to_ascii_lowercase();
            if matches!(
                (hi, lo),
                (b'2', b'e') | (b'2', b'f') | (b'5', b'c') | (b'0', b'0')
            ) {
                return true;
            }
        }
    }
    false
}

fn has_forbidden_link_escape(text: &str) -> bool {
    let bytes = text.as_bytes();
    for i in 0..bytes.len().saturating_sub(2) {
        if bytes[i] == b'%' {
            let hi = bytes[i + 1].to_ascii_lowercase();
            let lo = bytes[i + 2].to_ascii_lowercase();
            if matches!(
                (hi, lo),
                (b'2', b'f') | (b'5', b'c') | (b'2', b'e') | (b'2', b'5') | (b'0', b'0')
            ) {
                return true;
            }
        }
    }
    false
}

fn valid_github_repository(repository: &str) -> bool {
    let Some((owner, name)) = repository.split_once('/') else {
        return false;
    };
    if name.contains('/') {
        return false;
    }
    valid_github_owner(owner) && valid_github_repo_name(name)
}

fn valid_github_owner(owner: &str) -> bool {
    if owner.is_empty() || owner.len() > 39 {
        return false;
    }
    let bytes = owner.as_bytes();
    let (Some(&first), Some(&last)) = (bytes.first(), bytes.last()) else {
        return false;
    };
    if !first.is_ascii_alphanumeric() || !last.is_ascii_alphanumeric() {
        return false;
    }
    bytes
        .iter()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

fn valid_github_repo_name(name: &str) -> bool {
    if name.is_empty() || name.len() > 100 || matches!(name, "." | "..") {
        return false;
    }
    name.bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

fn is_redacted(companion: &Companion, value: &str) -> bool {
    let redacted = companion.redact(value);
    redacted.count > 0 || redacted.text != value
}

fn clean_title(companion: &Companion, raw: &str) -> String {
    let normalized = render::normal(raw);
    let cleaned = companion.clean(&normalized);
    let plain = render::plain(&cleaned);
    if plain.chars().count() <= MAX_TITLE_CHARS {
        return plain;
    }
    let cut: String = plain.chars().take(MAX_TITLE_CHARS - 1).collect();
    format!("{}…", cut.trim_end())
}

fn enforce_encoded_ceiling(vm: &mut CompanionNeighboursVm) {
    let fits = |vm: &CompanionNeighboursVm| matches!(serde_json::to_vec(vm), Ok(bytes) if bytes.len() <= MAX_ENCODED_BYTES);
    if fits(vm) {
        return;
    }
    vm.partial = true;
    while !fits(vm) {
        if !vm.nodes.is_empty() {
            vm.nodes.pop();
        } else if !vm.pulls.is_empty() {
            vm.pulls.pop();
        } else {
            break;
        }
    }
}

#[cfg(test)]
#[allow(clippy::expect_used, clippy::panic)]
mod tests {
    use std::sync::Arc;
    use std::time::Duration;

    use keeper_companion_api::{
        CompanionReason, NeighbourNodeKind, NeighbourPullVm, NeighboursInput, Shelf, ThreadsInput,
    };
    use keeper_ports::companion::{
        Change, CompanionError, NeighbourCheckpointFile, NeighbourFacts, NeighbourFileRequest,
        NeighbourNoteRequest, NeighbourNoteTarget, NeighbourNoteToken, NeighbourPull,
        ProjectRecord, ResolvedNeighbourKind, ResolvedNeighbourNode, Snapshot, ThreadRecord,
    };
    use keeper_testkit::companion::{Script, ENVIRONMENT};

    use super::*;
    use crate::bench::{settle, soon, Bench, Planted};
    use crate::{connect, index};

    fn project(id: &str, workspace_root: Option<&str>) -> ProjectRecord {
        ProjectRecord {
            id: id.to_owned(),
            title: format!("Project {id}"),
            workspace_root: workspace_root.map(str::to_owned),
            pinned_at_ms: None,
            archived: false,
        }
    }

    fn thread(id: &str, project_id: &str, updated_at_ms: u64) -> ThreadRecord {
        ThreadRecord {
            id: id.to_owned(),
            project_id: project_id.to_owned(),
            title: format!("Thread {id}"),
            updated_at_ms,
            ..ThreadRecord::default()
        }
    }

    fn resolved(node_id: &str, title: &str, kind: ResolvedNeighbourKind) -> ResolvedNeighbourNode {
        ResolvedNeighbourNode {
            server: "https://hq.example".to_owned(),
            domain: "work".to_owned(),
            node_id: node_id.to_owned(),
            title: title.to_owned(),
            kind,
        }
    }

    fn input(env: &str, tid: &str) -> NeighboursInput {
        NeighboursInput {
            environment_id: env.to_owned(),
            thread_id: tid.to_owned(),
        }
    }

    async fn ready_bench(script: Script, secrets: Vec<&str>) -> Bench {
        let planted: Vec<String> = secrets.into_iter().map(str::to_owned).collect();
        let bench = Bench::redacting(script, Arc::new(Planted(planted)));
        bench.clock.set(100_000);
        bench.companion.probe().await.expect("probe");
        let snapshot = {
            let mut snap = Snapshot {
                environment_id: ENVIRONMENT.to_owned(),
                sequence: 1,
                ..Snapshot::default()
            };
            bench.fake.script(|s| {
                snap.projects = s.projects.clone();
                snap.threads = s.threads.clone();
                snap.older_settled = u32::try_from(s.older_settled.len()).unwrap_or(0);
            });
            snap
        };
        bench
            .companion
            .listing(|listing| listing.replace(snapshot, 100_000));
        bench
    }

    /// Pre-transport gates: foreign env, unknown thread, subagent, removed row,
    /// stale archive, switched-off, disconnected and invalid inputs cause ZERO
    /// calls to `server.neighbour_facts`.
    #[tokio::test]
    async fn pre_transport_gates_make_zero_server_calls() {
        let mut script = Script::connected();
        script.projects = vec![project("p1", Some("/drives/work/repo"))];
        script.threads = vec![
            thread("t1", "p1", 10),
            ThreadRecord {
                subagent_of: Some("t1".to_owned()),
                ..thread("sub1", "p1", 11)
            },
        ];
        script.older_settled = vec![ThreadRecord {
            settled: true,
            settled_at_ms: Some(5),
            ..thread("old1", "p1", 5)
        }];
        script.archived = vec![ThreadRecord {
            archived_at_ms: Some(4),
            ..thread("arch1", "p1", 4)
        }];
        script
            .neighbour_facts
            .insert("t1".to_owned(), NeighbourFacts::default());
        script
            .neighbour_facts
            .insert("sub1".to_owned(), NeighbourFacts::default());
        script
            .neighbour_facts
            .insert("old1".to_owned(), NeighbourFacts::default());
        script
            .neighbour_facts
            .insert("arch1".to_owned(), NeighbourFacts::default());

        let bench = ready_bench(script, Vec::new()).await;

        // Invalid inputs
        for bad in [
            input("", "t1"),
            input("   ", "t1"),
            input("env\n1", "t1"),
            input(&"e".repeat(THREAD_ID_MAX + 1), "t1"),
            input(ENVIRONMENT, ""),
            input(ENVIRONMENT, "t\x001"),
            input(ENVIRONMENT, &"t".repeat(THREAD_ID_MAX + 1)),
        ] {
            assert!(
                matches!(
                    neighbours(&bench.companion, bad).await,
                    Err(Fault::Invalid { .. })
                ),
                "invalid input must be refused"
            );
        }

        // Foreign environment (even with matching local thread id!)
        assert_eq!(
            neighbours(&bench.companion, input("env-foreign", "t1")).await,
            Err(Fault::OtherMachine)
        );

        // Unknown thread
        assert_eq!(
            neighbours(&bench.companion, input(ENVIRONMENT, "no-such")).await,
            Err(Fault::UnknownThread)
        );

        // Subagent row
        assert_eq!(
            neighbours(&bench.companion, input(ENVIRONMENT, "sub1")).await,
            Err(Fault::UnknownThread)
        );

        // Dual environment check: listing matches, but `companion.environment()` is
        // None (unprobed) or points to another environment -> refused before transport.
        let unprobed = Bench::redacting(Script::connected(), Arc::new(Planted(Vec::new())));
        unprobed.companion.listing(|l| {
            l.replace(
                Snapshot {
                    environment_id: ENVIRONMENT.to_owned(),
                    sequence: 1,
                    projects: vec![project("p1", Some("/drives/work/repo"))],
                    threads: vec![thread("t1", "p1", 10)],
                    ..Snapshot::default()
                },
                100_000,
            );
        });
        assert_eq!(
            neighbours(&unprobed.companion, input(ENVIRONMENT, "t1")).await,
            Err(Fault::OtherMachine),
            "unprobed environment must be refused before transport"
        );
        assert!(unprobed.fake.neighbour_calls().is_empty());

        // Start follower to verify live removal (`RowGone` on older settled row)
        // and stale archive (`archive.behind == true`).
        let running = bench.companion.start();
        soon(async {
            while !bench.companion.listing(|l| l.live()) {
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
        })
        .await;
        // Read older settled page, then mark `old1` gone via Change::RowGone.
        let _ = index::threads(
            &bench.companion,
            ThreadsInput {
                shelf: Shelf::Settled,
                cursor: None,
                limit: Some(50),
                machines: None,
            },
        )
        .await
        .expect("settled page");
        bench.fake.script(|s| {
            s.older_settled.clear();
            s.archived.clear();
        });
        let rev = bench.companion.notices().revision();
        bench.fake.send(Change::RowGone("old1".to_owned()));
        soon(bench.companion.notices().passes(rev)).await;
        assert_eq!(
            neighbours(&bench.companion, input(ENVIRONMENT, "old1")).await,
            Err(Fault::UnknownThread),
            "removed older row must be rejected"
        );

        // Load archive, then force an archive read failure so archive becomes behind.
        bench.fake.script(|s| {
            s.archived = vec![ThreadRecord {
                archived_at_ms: Some(4),
                ..thread("arch1", "p1", 4)
            }];
        });
        let _ = index::threads(
            &bench.companion,
            ThreadsInput {
                shelf: Shelf::Archived,
                cursor: None,
                limit: Some(50),
                machines: None,
            },
        )
        .await
        .expect("archive loaded");
        bench
            .fake
            .fail_next("archived", CompanionError::Unreachable);
        let rev = bench.companion.notices().revision();
        bench.fake.send(Change::RowGone("t1".to_owned()));
        soon(bench.companion.notices().passes(rev)).await;
        assert_eq!(
            neighbours(&bench.companion, input(ENVIRONMENT, "arch1")).await,
            Err(Fault::UnknownThread),
            "stale archive must be rejected"
        );

        // Switched off
        bench.switch.turn(false);
        assert_eq!(
            neighbours(&bench.companion, input(ENVIRONMENT, "t1")).await,
            Err(Fault::Unavailable(CompanionReason::Off))
        );
        bench.switch.turn(true);
        bench.companion.stop(running).await;

        // Disconnected (after stop, listing is empty)
        assert_eq!(
            neighbours(&bench.companion, input(ENVIRONMENT, "t1")).await,
            Err(Fault::Unavailable(CompanionReason::NotConnected))
        );

        assert!(
            bench.fake.neighbour_calls().is_empty(),
            "zero neighbour_facts calls allowed across all pre-transport rejections"
        );
    }

    /// Older settled rows (not in `gone`) and current archived rows (even when
    /// in `gone` after `Change::RowGone` -> archive refresh!) resolve cleanly
    /// without mutating or removing rows from `index::Slot`.
    #[tokio::test]
    async fn older_settled_and_current_archived_rows_resolve_read_only() {
        let mut script = Script::connected();
        script.projects = vec![project("p1", Some("/drives/work/repo"))];
        script.threads = vec![thread("active1", "p1", 20)];
        script.older_settled = vec![ThreadRecord {
            settled: true,
            settled_at_ms: Some(10),
            ..thread("old1", "p1", 10)
        }];
        script.archived_projects = vec![project("p-arch", Some("/drives/work/arch-repo"))];
        script.archived = vec![ThreadRecord {
            archived_at_ms: Some(5),
            ..thread("arch1", "p-arch", 5)
        }];
        script.neighbour_facts.insert(
            "old1".to_owned(),
            NeighbourFacts {
                checkpoint_files: vec![NeighbourCheckpointFile {
                    scope_cwd: "/drives/work/repo".to_owned(),
                    path: "src/old.rs".to_owned(),
                    at_ms: 10,
                }],
                ..NeighbourFacts::default()
            },
        );
        script.neighbour_facts.insert(
            "arch1".to_owned(),
            NeighbourFacts {
                checkpoint_files: vec![NeighbourCheckpointFile {
                    scope_cwd: "/drives/work/arch-repo".to_owned(),
                    path: "src/arch.rs".to_owned(),
                    at_ms: 5,
                }],
                ..NeighbourFacts::default()
            },
        );

        let bench = Bench::redacting(script, Arc::new(Planted(Vec::new())));
        bench.clock.set(100_000);
        bench.drives.resolve_file(
            NeighbourFileRequest {
                base: "/drives/work/repo".to_owned(),
                relative_path: "src/old.rs".to_owned(),
            },
            resolved("n-old", "old.rs", ResolvedNeighbourKind::Changed),
        );
        bench.drives.resolve_file(
            NeighbourFileRequest {
                base: "/drives/work/arch-repo".to_owned(),
                relative_path: "src/arch.rs".to_owned(),
            },
            resolved("n-arch", "arch.rs", ResolvedNeighbourKind::Changed),
        );

        let running = bench.companion.start();
        soon(async {
            while !bench.companion.listing(|l| l.live()) {
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
        })
        .await;
        bench.companion.probe().await.expect("probe");

        // Load older settled page into cache.
        let _ = index::threads(
            &bench.companion,
            ThreadsInput {
                shelf: Shelf::Settled,
                cursor: None,
                limit: Some(50),
                machines: None,
            },
        )
        .await
        .expect("settled");

        let vm_old = neighbours(&bench.companion, input(ENVIRONMENT, "old1"))
            .await
            .expect("older settled resolves");
        assert_eq!(vm_old.nodes.len(), 1);
        assert_eq!(vm_old.nodes[0].node_id, "n-old");

        // Verify lookup was read-only: old1 is still present in lookup_local.
        assert!(bench
            .companion
            .listing(|l| bench.companion.index().lookup_local(l, "old1"))
            .is_some());

        // Archive `active1` via RowGone so `active1` lands in BOTH `cached.gone`
        // AND `cached.archive` (behind = false)!
        bench.clock.advance(GLOBAL_COOLDOWN_MS);
        bench.fake.script(|s| {
            s.threads.clear();
            s.archived.push(ThreadRecord {
                archived_at_ms: Some(25),
                ..thread("active1", "p1", 25)
            });
            s.neighbour_facts.insert(
                "active1".to_owned(),
                NeighbourFacts {
                    checkpoint_files: vec![NeighbourCheckpointFile {
                        scope_cwd: "/drives/work/repo".to_owned(),
                        path: "src/old.rs".to_owned(),
                        at_ms: 25,
                    }],
                    ..NeighbourFacts::default()
                },
            );
        });
        bench.fake.send(Change::RowGone("active1".to_owned()));
        soon(async {
            while bench.companion.index().archived("active1").is_none() {
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
        })
        .await;

        let vm_archived = neighbours(&bench.companion, input(ENVIRONMENT, "active1"))
            .await
            .expect("newly archived row in cached.gone must still resolve");
        assert_eq!(vm_archived.nodes.len(), 1);
        assert_eq!(vm_archived.nodes[0].node_id, "n-old");

        // Also check pre-existing archived row whose project came from archive.
        bench.clock.advance(GLOBAL_COOLDOWN_MS);
        let vm_arch1 = neighbours(&bench.companion, input(ENVIRONMENT, "arch1"))
            .await
            .expect("archived row with archive-only project resolves");
        assert_eq!(vm_arch1.nodes.len(), 1);
        assert_eq!(vm_arch1.nodes[0].node_id, "n-arch");

        bench.companion.stop(running).await;
    }

    /// Cache hit bypasses cooldown, global 5 s and per-identity 30 s cooldowns
    /// return `Fault::Busy`, revisit after 30 s refreshes, and `updated_at_ms`
    /// or `drives_stamp` changes invalidate the cache.
    #[tokio::test]
    async fn cache_cooldown_and_invalidation_with_fake_clock() {
        let mut script = Script::connected();
        script.projects = vec![project("p1", Some("/drives/work/repo"))];
        script.threads = vec![thread("t1", "p1", 100), thread("t2", "p1", 100)];
        script.neighbour_facts.insert(
            "t1".to_owned(),
            NeighbourFacts {
                pulls: vec![NeighbourPull {
                    host: Some("github.com".to_owned()),
                    repository: "tgorka/keeper".to_owned(),
                    number: 1,
                    url: "https://github.com/tgorka/keeper/pull/1".to_owned(),
                    at_ms: 100,
                }],
                ..NeighbourFacts::default()
            },
        );
        script.neighbour_facts.insert(
            "t2".to_owned(),
            NeighbourFacts {
                pulls: vec![NeighbourPull {
                    host: Some("github.com".to_owned()),
                    repository: "tgorka/keeper".to_owned(),
                    number: 2,
                    url: "https://github.com/tgorka/keeper/pull/2".to_owned(),
                    at_ms: 100,
                }],
                ..NeighbourFacts::default()
            },
        );

        let bench = ready_bench(script, Vec::new()).await;
        bench.drives.set_neighbours_stamp("stamp-1");

        // 1. Cold start for t1 -> 1 server call.
        let first = neighbours(&bench.companion, input(ENVIRONMENT, "t1"))
            .await
            .expect("first");
        assert_eq!(first.pulls.len(), 1);
        assert_eq!(first.pulls[0].number, 1);
        assert_eq!(bench.fake.neighbour_calls().len(), 1);

        // 2. Immediate repeat for t1 -> cache hit, bypasses cooldown, 0 extra calls.
        bench.clock.advance(1_000);
        let hit = neighbours(&bench.companion, input(ENVIRONMENT, "t1"))
            .await
            .expect("cache hit");
        assert_eq!(hit, first);
        assert_eq!(bench.fake.neighbour_calls().len(), 1);

        // 3. Different thread t2 within 5 s global cooldown -> Fault::Busy, 0 extra calls.
        assert_eq!(
            neighbours(&bench.companion, input(ENVIRONMENT, "t2")).await,
            Err(Fault::Busy)
        );
        assert_eq!(bench.fake.neighbour_calls().len(), 1);

        // 4. Advance to 5 s after t1 start -> t2 allowed, replaces single cache entry.
        bench.clock.advance(4_000);
        let t2 = neighbours(&bench.companion, input(ENVIRONMENT, "t2"))
            .await
            .expect("t2 after global cooldown");
        assert_eq!(t2.pulls[0].number, 2);
        assert_eq!(bench.fake.neighbour_calls().len(), 2);

        // 5. Advance 6 s (past global 5 s cooldown, still within t1's 30 s per-identity
        //    cooldown) and revisit t1 -> cache miss + per-identity cooldown -> Fault::Busy.
        bench.clock.advance(6_000);
        assert_eq!(
            neighbours(&bench.companion, input(ENVIRONMENT, "t1")).await,
            Err(Fault::Busy)
        );
        assert_eq!(bench.fake.neighbour_calls().len(), 2);

        // 6. Advance to 30 s after t1's start -> revisit refreshes t1.
        bench.clock.advance(19_000);
        bench.fake.script(|s| {
            s.neighbour_facts.insert(
                "t1".to_owned(),
                NeighbourFacts {
                    pulls: vec![NeighbourPull {
                        host: Some("github.com".to_owned()),
                        repository: "tgorka/keeper".to_owned(),
                        number: 11,
                        url: "https://github.com/tgorka/keeper/pull/11".to_owned(),
                        at_ms: 200,
                    }],
                    ..NeighbourFacts::default()
                },
            );
        });
        let refreshed = neighbours(&bench.companion, input(ENVIRONMENT, "t1"))
            .await
            .expect("revisit after 30 s refreshes");
        assert_eq!(refreshed.pulls[0].number, 11);
        assert_eq!(bench.fake.neighbour_calls().len(), 3);

        // 7. Revisit same t1 after another 30 s (even with nothing else visited in
        //    between and unchanged updated_at_ms/stamp) -> refreshes!
        bench.clock.advance(30_000);
        let refreshed_again = neighbours(&bench.companion, input(ENVIRONMENT, "t1"))
            .await
            .expect("30 s TTL revisit refreshes");
        assert_eq!(refreshed_again.pulls[0].number, 11);
        assert_eq!(bench.fake.neighbour_calls().len(), 4);

        // 8. `updated_at_ms` change invalidates cache immediately (misses into Busy
        //    during cooldown, then fetches once cooldown elapses).
        bench.companion.listing(|l| {
            let _ = l.apply(
                2,
                Change::Row(Box::new(thread("t1", "p1", 999))),
                bench.companion.now_ms(),
            );
        });
        assert_eq!(
            neighbours(&bench.companion, input(ENVIRONMENT, "t1")).await,
            Err(Fault::Busy),
            "changed updated_at_ms must invalidate cache"
        );
        bench.clock.advance(30_000);
        let _ = neighbours(&bench.companion, input(ENVIRONMENT, "t1"))
            .await
            .expect("fetches after updated_at_ms change");
        assert_eq!(bench.fake.neighbour_calls().len(), 5);

        // 9. `drives.set_neighbours_stamp(...)` invalidates cache immediately.
        bench.drives.set_neighbours_stamp("stamp-2");
        assert_eq!(
            neighbours(&bench.companion, input(ENVIRONMENT, "t1")).await,
            Err(Fault::Busy),
            "changed drives stamp must invalidate cache"
        );
        bench.clock.advance(30_000);
        let _ = neighbours(&bench.companion, input(ENVIRONMENT, "t1"))
            .await
            .expect("fetches after drives stamp change");
        assert_eq!(bench.fake.neighbour_calls().len(), 6);
    }

    /// In-flight coalescing shares one server call for identical keys and
    /// immediately refuses different concurrent keys with `Fault::Busy`.
    #[tokio::test]
    async fn in_flight_coalesces_identical_and_refuses_different_key() {
        let mut script = Script::connected();
        script.projects = vec![project("p1", Some("/drives/work/repo"))];
        script.threads = vec![thread("t1", "p1", 100), thread("t2", "p1", 100)];
        script.neighbour_facts.insert(
            "t1".to_owned(),
            NeighbourFacts {
                pulls: vec![NeighbourPull {
                    host: Some("github.com".to_owned()),
                    repository: "tgorka/keeper".to_owned(),
                    number: 7,
                    url: "https://github.com/tgorka/keeper/pull/7".to_owned(),
                    at_ms: 100,
                }],
                ..NeighbourFacts::default()
            },
        );
        script
            .neighbour_facts
            .insert("t2".to_owned(), NeighbourFacts::default());

        let bench = ready_bench(script, Vec::new()).await;
        let hold = bench.fake.hold("neighbour_facts");

        let c1 = Arc::clone(&bench.companion);
        let c2 = Arc::clone(&bench.companion);
        let t1_a = tokio::spawn(async move { neighbours(&c1, input(ENVIRONMENT, "t1")).await });
        soon(bench.fake.called("neighbour_facts", 1)).await;

        let t1_b = tokio::spawn(async move { neighbours(&c2, input(ENVIRONMENT, "t1")).await });
        settle().await;

        // Concurrent different key fails immediately with Fault::Busy without waiting.
        assert_eq!(
            soon(neighbours(&bench.companion, input(ENVIRONMENT, "t2"))).await,
            Err(Fault::Busy)
        );
        assert_eq!(bench.fake.neighbour_calls().len(), 1);

        hold.release();
        let (a, b) = (
            soon(t1_a).await.expect("join a").expect("a"),
            soon(t1_b).await.expect("join b").expect("b"),
        );
        assert_eq!(a, b);
        assert_eq!(a.pulls[0].number, 7);
        assert_eq!(
            bench.fake.neighbour_calls().len(),
            1,
            "coalesced calls must share one server request"
        );
    }

    /// Switch-off cancels a held `neighbour_facts` immediately and discards late
    /// replies; disconnect bumps generation, cancels in-flight work, and clears cache.
    #[tokio::test]
    async fn switch_off_and_disconnect_cancel_and_clear_cache() {
        let mut script = Script::connected();
        script.projects = vec![project("p1", Some("/drives/work/repo"))];
        script.threads = vec![thread("t1", "p1", 100)];
        script.neighbour_facts.insert(
            "t1".to_owned(),
            NeighbourFacts {
                pulls: vec![NeighbourPull {
                    host: Some("github.com".to_owned()),
                    repository: "tgorka/keeper".to_owned(),
                    number: 9,
                    url: "https://github.com/tgorka/keeper/pull/9".to_owned(),
                    at_ms: 100,
                }],
                ..NeighbourFacts::default()
            },
        );

        let bench = ready_bench(script, Vec::new()).await;

        // 1. Switch off cancels held call immediately and does not cache late reply.
        let hold = bench.fake.hold("neighbour_facts");
        let c = Arc::clone(&bench.companion);
        let req = tokio::spawn(async move { neighbours(&c, input(ENVIRONMENT, "t1")).await });
        soon(bench.fake.called("neighbour_facts", 1)).await;
        bench.switch.turn(false);
        assert_eq!(
            soon(req).await.expect("join"),
            Err(Fault::Unavailable(CompanionReason::Off))
        );
        hold.release();
        settle().await;
        assert!(lock(&bench.companion.neighbours().state).cached.is_none());

        // Turn switch back on, populate cache, then verify disconnect bumps
        // generation and clears cache.
        bench.switch.turn(true);
        bench.clock.advance(30_000);
        let gen_before = bench.companion.connection_generation();
        let vm = neighbours(&bench.companion, input(ENVIRONMENT, "t1"))
            .await
            .expect("populated");
        assert_eq!(vm.pulls[0].number, 9);
        assert!(lock(&bench.companion.neighbours().state).cached.is_some());

        connect::disconnect(&bench.companion)
            .await
            .expect("disconnected");
        assert!(bench.companion.connection_generation() > gen_before);
        assert!(lock(&bench.companion.neighbours().state).cached.is_none());
        let calls_before_disc = bench.fake.neighbour_calls().len();
        assert_eq!(
            neighbours(&bench.companion, input(ENVIRONMENT, "t1")).await,
            Err(Fault::Unavailable(CompanionReason::NotConnected))
        );
        assert_eq!(
            bench.fake.neighbour_calls().len(),
            calls_before_disc,
            "disconnected request must make zero server calls"
        );

        // Reconnect bumps generation again and allows a fresh fetch without
        // stale cooldowns blocking it.
        let gen_after_disc = bench.companion.connection_generation();
        connect::connect(&bench.companion).await.expect("connected");
        assert!(bench.companion.connection_generation() > gen_after_disc);
        let fresh = neighbours(&bench.companion, input(ENVIRONMENT, "t1"))
            .await
            .expect("fresh after reconnect");
        assert_eq!(fresh.pulls[0].number, 9);
    }

    /// Policy enforcement for files (worktree vs workspace root, mismatched
    /// scope_cwd, traversal, backslashes, encoded escapes, absolute paths,
    /// redaction), notes/people (keeper:// links, view/app rejection, encoded
    /// escapes, raw & decoded redaction), and PRs (GitHub.com canonical equality).
    #[tokio::test]
    async fn policy_enforces_files_notes_and_github_prs() {
        let mut script = Script::connected();
        script.projects = vec![project("p1", Some("/drives/work/main-repo"))];
        script.threads = vec![thread("t-wt", "p1", 100), thread("t-ws", "p1", 100)];
        script.neighbour_facts.insert(
            "t-wt".to_owned(),
            NeighbourFacts {
                worktree_path: Some("/drives/work/wt-1".to_owned()),
                checkpoint_files: vec![
                    // Valid under worktree
                    NeighbourCheckpointFile {
                        scope_cwd: "/drives/work/wt-1".to_owned(),
                        path: "src/lib.rs".to_owned(),
                        at_ms: 100,
                    },
                    // Duplicate (newest-first preserved)
                    NeighbourCheckpointFile {
                        scope_cwd: "/drives/work/wt-1".to_owned(),
                        path: "src/lib.rs".to_owned(),
                        at_ms: 90,
                    },
                    // Mismatched scope_cwd (main workspace instead of worktree!)
                    NeighbourCheckpointFile {
                        scope_cwd: "/drives/work/main-repo".to_owned(),
                        path: "src/other.rs".to_owned(),
                        at_ms: 99,
                    },
                    // Hostile paths: traversal, dot, absolute, backslash, Windows drive,
                    // encoded traversal, control char, secret canary
                    NeighbourCheckpointFile {
                        scope_cwd: "/drives/work/wt-1".to_owned(),
                        path: "../escape.rs".to_owned(),
                        at_ms: 98,
                    },
                    NeighbourCheckpointFile {
                        scope_cwd: "/drives/work/wt-1".to_owned(),
                        path: "./dot.rs".to_owned(),
                        at_ms: 97,
                    },
                    NeighbourCheckpointFile {
                        scope_cwd: "/drives/work/wt-1".to_owned(),
                        path: "/etc/passwd".to_owned(),
                        at_ms: 96,
                    },
                    NeighbourCheckpointFile {
                        scope_cwd: "/drives/work/wt-1".to_owned(),
                        path: "C:windows.rs".to_owned(),
                        at_ms: 95,
                    },
                    NeighbourCheckpointFile {
                        scope_cwd: "/drives/work/wt-1".to_owned(),
                        path: "src\\win.rs".to_owned(),
                        at_ms: 94,
                    },
                    NeighbourCheckpointFile {
                        scope_cwd: "/drives/work/wt-1".to_owned(),
                        path: "src/%2e%2e/enc.rs".to_owned(),
                        at_ms: 93,
                    },
                    NeighbourCheckpointFile {
                        scope_cwd: "/drives/work/wt-1".to_owned(),
                        path: "src/a%2Fb.rs".to_owned(),
                        at_ms: 92,
                    },
                    NeighbourCheckpointFile {
                        scope_cwd: "/drives/work/wt-1".to_owned(),
                        path: "src/a%5Cb.rs".to_owned(),
                        at_ms: 91,
                    },
                    NeighbourCheckpointFile {
                        scope_cwd: "/drives/work/wt-1".to_owned(),
                        path: "src/bad\nname.rs".to_owned(),
                        at_ms: 90,
                    },
                    NeighbourCheckpointFile {
                        scope_cwd: "/drives/work/wt-1".to_owned(),
                        path: "src/SECRET-CANARY.rs".to_owned(),
                        at_ms: 89,
                    },
                ],
                note_tokens: vec![
                    // Valid node link -> Note
                    NeighbourNoteToken {
                        token: "keeper://d/work/node/n1".to_owned(),
                        at_ms: 100,
                    },
                    // Valid path link with %20 space -> Person
                    NeighbourNoteToken {
                        token: "keeper://d/work/path/people/Ada%20Lovelace.md".to_owned(),
                        at_ms: 99,
                    },
                    // Rejected: view link, app link, encoded separator, double escape,
                    // control, backslash, raw secret, percent-encoded secret
                    NeighbourNoteToken {
                        token: "keeper://view/river?focus=keeper%3A%2F%2Fd%2Fwork%2Fnode%2Fn2"
                            .to_owned(),
                        at_ms: 98,
                    },
                    NeighbourNoteToken {
                        token: "keeper://notes/abc".to_owned(),
                        at_ms: 97,
                    },
                    NeighbourNoteToken {
                        token: "keeper://d/work/path/a%2Fb.md".to_owned(),
                        at_ms: 96,
                    },
                    NeighbourNoteToken {
                        token: "keeper://d/work/path/a%2520b.md".to_owned(),
                        at_ms: 95,
                    },
                    NeighbourNoteToken {
                        token: "keeper://d/work/path/a%2e%2e/b.md".to_owned(),
                        at_ms: 94,
                    },
                    NeighbourNoteToken {
                        token: "keeper://d/work/path/a\\b.md".to_owned(),
                        at_ms: 93,
                    },
                    NeighbourNoteToken {
                        token: "keeper://d/work/node/n\x07bad".to_owned(),
                        at_ms: 92,
                    },
                    NeighbourNoteToken {
                        token: "keeper://d/work/node/SECRET-CANARY".to_owned(),
                        at_ms: 91,
                    },
                    // Percent-encoded 'S' (%53) so raw doesn't match, decoded DOES match redactor!
                    NeighbourNoteToken {
                        token: "keeper://d/work/path/%53ECRET-CANARY.md".to_owned(),
                        at_ms: 90,
                    },
                ],
                pulls: vec![
                    // Valid canonical PR
                    NeighbourPull {
                        host: Some("github.com".to_owned()),
                        repository: "tgorka/keeper".to_owned(),
                        number: 42,
                        url: "https://github.com/tgorka/keeper/pull/42".to_owned(),
                        at_ms: 100,
                    },
                    // Duplicate case-insensitively -> deduped
                    NeighbourPull {
                        host: Some("GITHUB.COM".to_owned()),
                        repository: "TGORKA/KEEPER".to_owned(),
                        number: 42,
                        url: "https://github.com/TGORKA/KEEPER/pull/42".to_owned(),
                        at_ms: 99,
                    },
                    // Valid legacy PR without host
                    NeighbourPull {
                        host: None,
                        repository: "my_org/my.repo-1".to_owned(),
                        number: 7,
                        url: "https://github.com/my_org/my.repo-1/pull/7".to_owned(),
                        at_ms: 98,
                    },
                    // Rejected PRs: query, fragment, port, credentials, non-github,
                    // number=0, >MAX_SAFE_INTEGER, wrong host, extra segment, http, redacted
                    NeighbourPull {
                        host: Some("github.com".to_owned()),
                        repository: "tgorka/keeper".to_owned(),
                        number: 43,
                        url: "https://github.com/tgorka/keeper/pull/43?w=1".to_owned(),
                        at_ms: 97,
                    },
                    NeighbourPull {
                        host: Some("github.com".to_owned()),
                        repository: "tgorka/keeper".to_owned(),
                        number: 44,
                        url: "https://github.com/tgorka/keeper/pull/44#issue".to_owned(),
                        at_ms: 96,
                    },
                    NeighbourPull {
                        host: Some("github.com".to_owned()),
                        repository: "tgorka/keeper".to_owned(),
                        number: 45,
                        url: "https://github.com:443/tgorka/keeper/pull/45".to_owned(),
                        at_ms: 95,
                    },
                    NeighbourPull {
                        host: Some("github.com".to_owned()),
                        repository: "tgorka/keeper".to_owned(),
                        number: 46,
                        url: "https://user:pass@github.com/tgorka/keeper/pull/46".to_owned(),
                        at_ms: 94,
                    },
                    NeighbourPull {
                        host: Some("gitlab.com".to_owned()),
                        repository: "tgorka/keeper".to_owned(),
                        number: 47,
                        url: "https://github.com/tgorka/keeper/pull/47".to_owned(),
                        at_ms: 93,
                    },
                    NeighbourPull {
                        host: None,
                        repository: "tgorka/keeper".to_owned(),
                        number: 48,
                        url: "https://gitlab.com/tgorka/keeper/pull/48".to_owned(),
                        at_ms: 92,
                    },
                    NeighbourPull {
                        host: Some("github.com".to_owned()),
                        repository: "tgorka/keeper".to_owned(),
                        number: 0,
                        url: "https://github.com/tgorka/keeper/pull/0".to_owned(),
                        at_ms: 91,
                    },
                    NeighbourPull {
                        host: Some("github.com".to_owned()),
                        repository: "tgorka/keeper".to_owned(),
                        number: MAX_JS_SAFE_INT + 1,
                        url: format!(
                            "https://github.com/tgorka/keeper/pull/{}",
                            MAX_JS_SAFE_INT + 1
                        ),
                        at_ms: 90,
                    },
                    NeighbourPull {
                        host: Some("github.com".to_owned()),
                        repository: "tgorka/keeper".to_owned(),
                        number: 49,
                        url: "https://github.com/tgorka/keeper/pull/49/files".to_owned(),
                        at_ms: 89,
                    },
                    NeighbourPull {
                        host: Some("github.com".to_owned()),
                        repository: "tgorka/keeper".to_owned(),
                        number: 50,
                        url: "http://github.com/tgorka/keeper/pull/50".to_owned(),
                        at_ms: 88,
                    },
                    NeighbourPull {
                        host: Some("github.com".to_owned()),
                        repository: "tgorka/SECRET-CANARY".to_owned(),
                        number: 51,
                        url: "https://github.com/tgorka/SECRET-CANARY/pull/51".to_owned(),
                        at_ms: 87,
                    },
                ],
                partial: false,
            },
        );
        // Thread without worktree uses project.workspace_root
        script.neighbour_facts.insert(
            "t-ws".to_owned(),
            NeighbourFacts {
                worktree_path: None,
                checkpoint_files: vec![NeighbourCheckpointFile {
                    scope_cwd: "/drives/work/main-repo".to_owned(),
                    path: "README.md".to_owned(),
                    at_ms: 100,
                }],
                ..NeighbourFacts::default()
            },
        );

        let bench = ready_bench(script, vec!["SECRET-CANARY"]).await;
        bench.drives.resolve_file(
            NeighbourFileRequest {
                base: "/drives/work/wt-1".to_owned(),
                relative_path: "src/lib.rs".to_owned(),
            },
            resolved(
                "f1",
                "lib.rs\r\n\u{202e}with SECRET-CANARY",
                ResolvedNeighbourKind::Changed,
            ),
        );
        // Even if drives would match main-repo/src/other.rs, policy must NOT ask for it!
        bench.drives.resolve_file(
            NeighbourFileRequest {
                base: "/drives/work/main-repo".to_owned(),
                relative_path: "src/other.rs".to_owned(),
            },
            resolved("f-wrong", "other.rs", ResolvedNeighbourKind::Changed),
        );
        bench.drives.resolve_file(
            NeighbourFileRequest {
                base: "/drives/work/main-repo".to_owned(),
                relative_path: "README.md".to_owned(),
            },
            resolved("f-ws", "README.md", ResolvedNeighbourKind::Changed),
        );
        bench.drives.resolve_note(
            NeighbourNoteRequest {
                domain: "work".to_owned(),
                target: NeighbourNoteTarget::Node {
                    node_id: "n1".to_owned(),
                },
            },
            resolved("n1", "  Architecture\tNote  ", ResolvedNeighbourKind::Note),
        );
        bench.drives.resolve_note(
            NeighbourNoteRequest {
                domain: "work".to_owned(),
                target: NeighbourNoteTarget::Path {
                    path: "people/Ada Lovelace.md".to_owned(),
                },
            },
            resolved("p1", "Ada\u{200b} Lovelace", ResolvedNeighbourKind::Person),
        );
        // Poison entries that must NEVER be queried/returned
        bench.drives.resolve_note(
            NeighbourNoteRequest {
                domain: "work".to_owned(),
                target: NeighbourNoteTarget::Node {
                    node_id: "SECRET-CANARY".to_owned(),
                },
            },
            resolved("bad-secret", "Should Drop", ResolvedNeighbourKind::Note),
        );
        bench.drives.resolve_note(
            NeighbourNoteRequest {
                domain: "work".to_owned(),
                target: NeighbourNoteTarget::Path {
                    path: "SECRET-CANARY.md".to_owned(),
                },
            },
            resolved("bad-decoded", "Should Drop", ResolvedNeighbourKind::Note),
        );

        let vm = neighbours(&bench.companion, input(ENVIRONMENT, "t-wt"))
            .await
            .expect("t-wt");
        assert!(!vm.partial);
        assert_eq!(vm.nodes.len(), 3);
        assert_eq!(vm.nodes[0].node_id, "f1");
        assert_eq!(vm.nodes[0].kind, NeighbourNodeKind::Changed);
        assert_eq!(vm.nodes[0].title, "lib.rs with [REDACTED secret-like]");
        assert!(!vm.nodes[0].title.contains("SECRET-CANARY"));
        assert!(!vm.nodes[0].title.contains('\u{202e}'));

        assert_eq!(vm.nodes[1].node_id, "n1");
        assert_eq!(vm.nodes[1].kind, NeighbourNodeKind::Note);
        assert_eq!(vm.nodes[1].title, "Architecture Note");

        assert_eq!(vm.nodes[2].node_id, "p1");
        assert_eq!(vm.nodes[2].kind, NeighbourNodeKind::Person);
        assert_eq!(vm.nodes[2].title, "Ada Lovelace");

        assert_eq!(
            vm.pulls,
            vec![
                NeighbourPullVm {
                    repository: "tgorka/keeper".to_owned(),
                    number: 42,
                },
                NeighbourPullVm {
                    repository: "my_org/my.repo-1".to_owned(),
                    number: 7,
                },
            ]
        );

        // Thread without explicit worktree resolves against project.workspace_root
        bench.clock.advance(GLOBAL_COOLDOWN_MS);
        let ws_vm = neighbours(&bench.companion, input(ENVIRONMENT, "t-ws"))
            .await
            .expect("t-ws");
        assert_eq!(ws_vm.nodes.len(), 1);
        assert_eq!(ws_vm.nodes[0].node_id, "f-ws");
    }

    /// Output caps (24 changed, 12 note/person, 8 PRs, 120-char title, 64 KiB
    /// JSON ceiling) and `drives.partial` all set `partial = true` as specified.
    #[tokio::test]
    async fn caps_and_encoded_ceiling_trim_and_mark_partial() {
        let mut script = Script::connected();
        script.projects = vec![project("p1", Some("/drives/work/repo"))];
        script.threads = vec![
            thread("t-caps", "p1", 100),
            thread("t-size", "p1", 100),
            thread("t-unread", "p1", 100),
        ];

        let mut checkpoint_files = Vec::new();
        for i in 0..30u64 {
            checkpoint_files.push(NeighbourCheckpointFile {
                scope_cwd: "/drives/work/repo".to_owned(),
                path: format!("f{i}.rs"),
                at_ms: 1000 - i,
            });
        }
        let mut note_tokens = Vec::new();
        for i in 0..16u64 {
            note_tokens.push(NeighbourNoteToken {
                token: format!("keeper://d/work/node/note-{i}"),
                at_ms: 1000 - i,
            });
        }
        let mut pulls = Vec::new();
        for i in 1..=10u64 {
            pulls.push(NeighbourPull {
                host: Some("github.com".to_owned()),
                repository: "tgorka/keeper".to_owned(),
                number: i,
                url: format!("https://github.com/tgorka/keeper/pull/{i}"),
                at_ms: 1000 - i,
            });
        }
        script.neighbour_facts.insert(
            "t-caps".to_owned(),
            NeighbourFacts {
                checkpoint_files,
                note_tokens,
                pulls,
                ..NeighbourFacts::default()
            },
        );

        let mut big_files = Vec::new();
        for i in 0..24u64 {
            big_files.push(NeighbourCheckpointFile {
                scope_cwd: "/drives/work/repo".to_owned(),
                path: format!("big{i}.rs"),
                at_ms: 500 - i,
            });
        }
        script.neighbour_facts.insert(
            "t-size".to_owned(),
            NeighbourFacts {
                checkpoint_files: big_files,
                pulls: vec![NeighbourPull {
                    host: Some("github.com".to_owned()),
                    repository: "tgorka/keeper".to_owned(),
                    number: 1,
                    url: "https://github.com/tgorka/keeper/pull/1".to_owned(),
                    at_ms: 500,
                }],
                ..NeighbourFacts::default()
            },
        );
        script
            .neighbour_facts
            .insert("t-unread".to_owned(), NeighbourFacts::default());

        let bench = ready_bench(script, Vec::new()).await;
        for i in 0..30u64 {
            let title = if i == 0 {
                "ż".repeat(150)
            } else {
                format!("file-{i}")
            };
            bench.drives.resolve_file(
                NeighbourFileRequest {
                    base: "/drives/work/repo".to_owned(),
                    relative_path: format!("f{i}.rs"),
                },
                resolved(&format!("cf-{i}"), &title, ResolvedNeighbourKind::Changed),
            );
        }
        for i in 0..16u64 {
            let kind = if i % 2 == 0 {
                ResolvedNeighbourKind::Note
            } else {
                ResolvedNeighbourKind::Person
            };
            bench.drives.resolve_note(
                NeighbourNoteRequest {
                    domain: "work".to_owned(),
                    target: NeighbourNoteTarget::Node {
                        node_id: format!("note-{i}"),
                    },
                },
                resolved(&format!("np-{i}"), &format!("N{i}"), kind),
            );
        }
        // Oversized node ids (4 KiB each * 24 > 96 KiB > 64 KiB ceiling)
        for i in 0..24u64 {
            bench.drives.resolve_file(
                NeighbourFileRequest {
                    base: "/drives/work/repo".to_owned(),
                    relative_path: format!("big{i}.rs"),
                },
                resolved(
                    &format!("big-{i}-{}", "x".repeat(4_000)),
                    "Big",
                    ResolvedNeighbourKind::Changed,
                ),
            );
        }

        // 1. Cap enforcement: 24 changed, 12 note/person, 8 PRs, 120-char title
        let caps = neighbours(&bench.companion, input(ENVIRONMENT, "t-caps"))
            .await
            .expect("caps");
        assert!(caps.partial);
        let changed: Vec<_> = caps
            .nodes
            .iter()
            .filter(|n| n.kind == NeighbourNodeKind::Changed)
            .collect();
        let note_person: Vec<_> = caps
            .nodes
            .iter()
            .filter(|n| matches!(n.kind, NeighbourNodeKind::Note | NeighbourNodeKind::Person))
            .collect();
        assert_eq!(changed.len(), MAX_CHANGED_NODES);
        assert_eq!(note_person.len(), MAX_NOTE_PERSON_NODES);
        assert_eq!(caps.pulls.len(), MAX_PULLS);
        assert_eq!(changed[0].title.chars().count(), MAX_TITLE_CHARS);
        assert!(changed[0].title.ends_with('…'));

        // 2. 64 KiB total encoded ceiling trims tail and sets partial = true
        bench.clock.advance(GLOBAL_COOLDOWN_MS);
        let sized = neighbours(&bench.companion, input(ENVIRONMENT, "t-size"))
            .await
            .expect("sized");
        assert!(sized.partial);
        assert!(sized.nodes.len() < 24);
        assert!(!sized.nodes.is_empty());
        assert_eq!(sized.pulls.len(), 1);
        let encoded = serde_json::to_vec(&sized).expect("encode");
        assert!(
            encoded.len() <= MAX_ENCODED_BYTES,
            "encoded {} bytes > {MAX_ENCODED_BYTES}",
            encoded.len()
        );

        // 3. Unread drives report `partial: true` even when query is empty
        bench.clock.advance(GLOBAL_COOLDOWN_MS);
        bench.drives.set_neighbours_partial(true);
        let unread = neighbours(&bench.companion, input(ENVIRONMENT, "t-unread"))
            .await
            .expect("unread");
        assert!(unread.partial);
    }

    #[cfg(feature = "module")]
    #[test]
    fn busy_fault_maps_to_refused_neighbours_busy_and_operation_is_bound() {
        use keeper_companion_api::{NEIGHBOURS, NEIGHBOURS_BUSY, OPERATIONS};
        use keeper_runtime_api::{Bindings, Effect, ErrorCode, Module as _};

        assert_eq!(Fault::Busy.word(), NEIGHBOURS_BUSY);
        let err = crate::module::op_error(Fault::Busy);
        assert_eq!(err.code, ErrorCode::Refused);
        assert_eq!(err.reason, NEIGHBOURS_BUSY);
        assert_eq!(
            err.detail,
            "The companion is busy checking links; try again in a moment."
        );

        let bench = Bench::new(Script::connected());
        let module = crate::module::CompanionModule::new(Arc::clone(&bench.companion));
        assert_eq!(module.manifest().operations.len(), 23);
        let mut bindings = Bindings::new();
        module.bind(&mut bindings);
        let entries: std::collections::HashMap<_, _> =
            bindings.into_entries().into_iter().collect();
        assert_eq!(entries.len(), OPERATIONS.len());
        let handler = entries.get(NEIGHBOURS).expect("companion.neighbours bound");
        assert_eq!(handler.effect(), Effect::Secret);
    }

    /// Logs emit only fixed failure codes (`fault.word()`), never raw paths,
    /// titles, URLs, thread IDs, or candidate tokens.
    #[tokio::test]
    async fn logs_emit_only_fixed_codes_and_never_leak_sensitive_values() {
        #[derive(Clone, Default)]
        struct Capture(Arc<Mutex<Vec<u8>>>);
        impl std::io::Write for Capture {
            fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
                self.0.lock().expect("lock").extend_from_slice(buf);
                Ok(buf.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }

        let mut script = Script::connected();
        script.projects = vec![project("p1", Some("/drives/work/SENTINEL-BASE"))];
        script.threads = vec![thread("SENTINEL-THREAD", "p1", 100)];
        script.neighbour_facts.insert(
            "SENTINEL-THREAD".to_owned(),
            NeighbourFacts {
                checkpoint_files: vec![NeighbourCheckpointFile {
                    scope_cwd: "/drives/work/SENTINEL-BASE".to_owned(),
                    path: "SENTINEL-FILE.rs".to_owned(),
                    at_ms: 100,
                }],
                note_tokens: vec![NeighbourNoteToken {
                    token: "keeper://d/work/node/SENTINEL-NODE".to_owned(),
                    at_ms: 100,
                }],
                pulls: vec![NeighbourPull {
                    host: Some("github.com".to_owned()),
                    repository: "tgorka/SENTINEL-REPO".to_owned(),
                    number: 12,
                    url: "https://github.com/tgorka/SENTINEL-REPO/pull/12".to_owned(),
                    at_ms: 100,
                }],
                ..NeighbourFacts::default()
            },
        );
        let bench = ready_bench(script, Vec::new()).await;
        bench.drives.resolve_file(
            NeighbourFileRequest {
                base: "/drives/work/SENTINEL-BASE".to_owned(),
                relative_path: "SENTINEL-FILE.rs".to_owned(),
            },
            resolved("f1", "SENTINEL-TITLE", ResolvedNeighbourKind::Changed),
        );

        let capture = Capture::default();
        let writer = capture.clone();
        let subscriber = tracing_subscriber::fmt()
            .with_max_level(tracing::Level::TRACE)
            .with_writer(move || writer.clone())
            .finish();
        let _guard = tracing::subscriber::set_default(subscriber);

        let _ = neighbours(&bench.companion, input(ENVIRONMENT, "SENTINEL-THREAD"))
            .await
            .expect("ok");
        // Trigger refusals too (foreign env, unknown thread, busy).
        let _ = neighbours(
            &bench.companion,
            input("SENTINEL-FOREIGN", "SENTINEL-THREAD"),
        )
        .await;
        let _ = neighbours(&bench.companion, input(ENVIRONMENT, "SENTINEL-UNKNOWN")).await;

        let logs = String::from_utf8_lossy(&capture.0.lock().expect("lock")).into_owned();
        for needle in [
            "SENTINEL-BASE",
            "SENTINEL-THREAD",
            "SENTINEL-FILE",
            "SENTINEL-NODE",
            "SENTINEL-REPO",
            "SENTINEL-TITLE",
            "SENTINEL-FOREIGN",
            "SENTINEL-UNKNOWN",
        ] {
            assert!(!logs.contains(needle), "log leaked {needle}: {logs}");
        }
    }
}
