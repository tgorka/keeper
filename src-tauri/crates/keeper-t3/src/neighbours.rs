//! One-shot neighbour snapshot read (`CompanionServer::neighbour_facts`,
//! Story 3.3): discovers the local T3 server, verifies `environment_id` and
//! `still_eligible()` immediately before subscribing, sends one
//! `orchestration.subscribeThread` request, reads ONLY the matching opening
//! `kind == "snapshot"` chunk, immediately drops the socket, verifies
//! `projection.thread.{id,projectId}`, and extracts bounded, typed evidence
//! ([`NeighbourFacts`]) within a single shared deadline.
//!
//! No replay, no waiting for `synchronized`, no history paging, no HTTP
//! transcript read, no git or forge calls, and no raw frames/prose forwarded.

use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use keeper_ports::companion::{
    parse_about_subject_line, AboutSubjectLink, CompanionError, NeighbourCheckpointFile,
    NeighbourFacts, NeighbourNoteToken, NeighbourPull, WorktreeBase, ABOUT_SUBJECTS_KEPT,
    ABOUT_SUBJECTS_READ,
};
use serde_json::Value;

use crate::socket::{chunks, exits};
use crate::thread_watch::{subscribe_thread_exit, subscribe_thread_request};
use crate::{decode, discover, limits, T3Server};

/// Boolean flags on a snapshot projection (or nested `history`/`pageInfo`
/// object) that indicate omitted or truncated history.
const PROJECTION_TRUNCATION_FLAGS: [&str; 6] = [
    "historyTruncated",
    "hasMore",
    "hasMoreHistory",
    "omitted",
    "itemsOmitted",
    "truncated",
];

/// Provenance markers on a `user_message` item that disqualify it from being a
/// direct person-authored message on this thread.
const DISALLOWED_MESSAGE_PROVENANCE: [&str; 5] = [
    "senderThreadId",
    "linkedSender",
    "scheduledTaskId",
    "idleCompaction",
    "workflowScript",
];

/// Open one WebSocket to the local T3 server, check that its discovered
/// environment matches `expected_environment_id` and `still_eligible()` holds
/// IMMEDIATELY BEFORE subscribing, read the opening snapshot for `thread_id`,
/// immediately close the socket, and decode bounded [`NeighbourFacts`] directly
/// from the received frame within a single shared `deadline`.
pub(crate) async fn read(
    server: &T3Server,
    expected_environment_id: &str,
    thread_id: &str,
    expected_project_id: &str,
    deadline: Duration,
    still_eligible: Arc<dyn Fn() -> bool + Send + Sync>,
) -> Result<NeighbourFacts, CompanionError> {
    if !discover::thread_id(thread_id) {
        return Err(CompanionError::ThreadNotFound);
    }
    if !discover::plain_id(expected_environment_id)
        || expected_project_id.trim().is_empty()
        || !discover::thread_id(expected_project_id)
    {
        return Err(CompanionError::Protocol);
    }

    let limit = deadline
        .min(server.inner().timing.request)
        .min(limits::NEIGHBOUR_DEADLINE);
    if limit.is_zero() {
        return Err(CompanionError::Unreachable);
    }
    if !still_eligible() {
        return Err(CompanionError::ThreadNotFound);
    }

    let deadline_at = tokio::time::Instant::now() + limit;
    tokio::time::timeout_at(deadline_at, async {
        let (discovered_env, mut socket) = server.open_with_env().await?;
        if discovered_env != expected_environment_id {
            drop(socket);
            return Err(CompanionError::Protocol);
        }
        if tokio::time::Instant::now() >= deadline_at {
            drop(socket);
            return Err(CompanionError::Unreachable);
        }
        if !still_eligible() {
            drop(socket);
            return Err(CompanionError::ThreadNotFound);
        }

        let id = subscribe_thread_request(&mut socket, thread_id, None, false)?;
        loop {
            let frame = socket.next().await.ok_or(CompanionError::Unreachable)?;
            if exits(&frame, &id) {
                drop(socket);
                return Err(subscribe_thread_exit(&frame));
            }
            if !chunks(&frame, &id) {
                continue;
            }
            let mut saw_synchronized = false;
            if let Some(items) = frame.get("values").and_then(Value::as_array) {
                for item in items {
                    match decode::text(item, "kind") {
                        Some("snapshot") => {
                            drop(socket);
                            return decode_snapshot(thread_id, expected_project_id, item);
                        }
                        Some("synchronized") => {
                            saw_synchronized = true;
                        }
                        _ => {}
                    }
                }
            }
            if saw_synchronized {
                drop(socket);
                return Err(CompanionError::Protocol);
            }
        }
    })
    .await
    .unwrap_or(Err(CompanionError::Unreachable))
}

/// Decode one opening `kind == "snapshot"` chunk item from
/// `orchestration.subscribeThread` into [`NeighbourFacts`].
pub(crate) fn decode_snapshot(
    expected_thread_id: &str,
    expected_project_id: &str,
    frame: &Value,
) -> Result<NeighbourFacts, CompanionError> {
    if decode::text(frame, "kind") != Some("snapshot") {
        return Err(CompanionError::Protocol);
    }
    let projection = frame
        .get("projection")
        .filter(|value| value.is_object())
        .ok_or(CompanionError::Protocol)?;
    let mut facts = decode_projection(expected_thread_id, expected_project_id, projection)?;
    // A server that sends only the latest part counts its positions from there.
    if flag_indicates_partial(frame) {
        facts.partial = true;
        facts.subjects_partial = true;
    }
    Ok(facts)
}

/// Decode one thread `projection` object into [`NeighbourFacts`], strictly
/// verifying `projection.thread.id` and `projection.thread.projectId` with no
/// fallback to the caller's ids.
pub(crate) fn decode_projection(
    expected_thread_id: &str,
    expected_project_id: &str,
    projection: &Value,
) -> Result<NeighbourFacts, CompanionError> {
    if !projection.is_object() {
        return Err(CompanionError::Protocol);
    }
    let thread_obj = projection
        .get("thread")
        .filter(|value| value.is_object())
        .ok_or(CompanionError::Protocol)?;
    let actual_thread_id = decode::text(thread_obj, "id")
        .filter(|id| !id.is_empty())
        .ok_or(CompanionError::Protocol)?;
    let actual_project_id =
        decode::text(thread_obj, "projectId").ok_or(CompanionError::Protocol)?;
    if actual_thread_id != expected_thread_id || actual_project_id != expected_project_id {
        return Err(CompanionError::Protocol);
    }

    let mut partial = has_projection_truncation_flag(projection);
    let worktree = extract_worktree(thread_obj, &mut partial);
    let pulls = extract_pulls(thread_obj, expected_project_id, &mut partial);
    let recent_visible = select_recent_visible_items(projection, &mut partial);
    let checkpoint_files = if worktree == WorktreeBase::Invalid {
        Vec::new()
    } else {
        extract_checkpoint_files(
            projection,
            expected_thread_id,
            &recent_visible,
            &mut partial,
        )
    };
    let note_tokens = extract_note_tokens(
        expected_thread_id,
        actual_thread_id,
        &recent_visible,
        &mut partial,
    );
    let (explicit_subjects, subjects_partial) =
        extract_subjects(expected_thread_id, actual_thread_id, projection);

    Ok(NeighbourFacts {
        worktree,
        checkpoint_files,
        pulls,
        note_tokens,
        explicit_subjects,
        subjects_partial,
        partial,
    })
}

fn nonempty_str<'a>(value: &'a Value, field: &str) -> Option<&'a str> {
    decode::text(value, field).filter(|s| !s.is_empty())
}

fn flag_indicates_partial(obj: &Value) -> bool {
    PROJECTION_TRUNCATION_FLAGS.iter().any(|flag| {
        !matches!(
            obj.get(*flag),
            None | Some(Value::Null | Value::Bool(false))
        )
    })
}

fn has_projection_truncation_flag(projection: &Value) -> bool {
    if flag_indicates_partial(projection) {
        return true;
    }
    for container in ["history", "pageInfo"] {
        match projection.get(container) {
            None | Some(Value::Null) => {}
            Some(obj) if obj.is_object() => {
                if flag_indicates_partial(obj) {
                    return true;
                }
            }
            Some(_) => return true,
        }
    }
    false
}

fn segment_count(path: &str) -> usize {
    let body = path.strip_prefix('/').unwrap_or(path);
    body.split('/').count()
}

fn path_within_bounds(path: &str) -> bool {
    path.len() <= limits::NEIGHBOUR_VALUE_BYTES
        && segment_count(path) <= limits::NEIGHBOUR_PATH_SEGMENTS
}

fn value_within_bounds(value: &str) -> bool {
    value.len() <= limits::NEIGHBOUR_VALUE_BYTES
        && value.split('/').count() <= limits::NEIGHBOUR_PATH_SEGMENTS
}

fn extract_worktree(thread_obj: &Value, partial: &mut bool) -> WorktreeBase {
    match thread_obj.get("worktreePath") {
        None | Some(Value::Null) => WorktreeBase::Absent,
        Some(Value::String(s))
            if !s.is_empty()
                && s.trim() == s
                && !s.chars().any(char::is_control)
                && path_within_bounds(s) =>
        {
            WorktreeBase::Explicit(s.clone())
        }
        Some(_) => {
            *partial = true;
            WorktreeBase::Invalid
        }
    }
}

fn select_recent_visible_items<'a>(projection: &'a Value, partial: &mut bool) -> Vec<&'a Value> {
    let items = match projection.get("visibleTurnItems") {
        Some(Value::Array(items)) => items,
        None | Some(Value::Null) => {
            if projection
                .get("turnItems")
                .and_then(Value::as_array)
                .is_some_and(|items| !items.is_empty())
            {
                *partial = true;
            }
            return Vec::new();
        }
        Some(_) => {
            *partial = true;
            return Vec::new();
        }
    };
    let slice = if items.len() > limits::NEIGHBOUR_VISIBLE_ITEMS {
        *partial = true;
        &items[items.len() - limits::NEIGHBOUR_VISIBLE_ITEMS..]
    } else {
        items.as_slice()
    };

    let mut positioned: Vec<(u64, &'a Value)> = Vec::with_capacity(slice.len());
    for entry in slice {
        if !entry.is_object() {
            *partial = true;
            continue;
        }
        match entry.get("position").and_then(Value::as_u64) {
            Some(pos) => positioned.push((pos, entry)),
            None => {
                // Missing or non-integer position must never sort as newest (`u64::MAX`).
                *partial = true;
            }
        }
    }
    positioned.sort_by_key(|(pos, _)| *pos);

    if let Some(&(first_pos, _)) = positioned.first() {
        if first_pos > 0 {
            *partial = true;
        }
        for window in positioned.windows(2) {
            if window[1].0 > window[0].0.saturating_add(1) {
                *partial = true;
                break;
            }
        }
    }

    positioned.into_iter().map(|(_, entry)| entry).collect()
}

fn index_unique_by_id<'a>(
    projection: &'a Value,
    field: &str,
    cap: usize,
    partial: &mut bool,
) -> Option<HashMap<&'a str, &'a Value>> {
    let entries = match projection.get(field) {
        Some(Value::Array(entries)) => entries,
        None | Some(Value::Null) => return Some(HashMap::new()),
        Some(_) => {
            *partial = true;
            return None;
        }
    };
    if entries.len() > cap {
        *partial = true;
        return None;
    }
    let mut by_id = HashMap::with_capacity(entries.len());
    let mut ambiguous = HashSet::new();
    for entry in entries {
        if !entry.is_object() {
            *partial = true;
            continue;
        }
        let Some(id) = nonempty_str(entry, "id") else {
            *partial = true;
            continue;
        };
        if ambiguous.contains(id) {
            continue;
        }
        if by_id.remove(id).is_some() {
            ambiguous.insert(id);
            *partial = true;
        } else {
            by_id.insert(id, entry);
        }
    }
    Some(by_id)
}

fn parse_omitted_flag(value: &Value, field: &str, partial: &mut bool) -> bool {
    match value.get(field) {
        None | Some(Value::Null | Value::Bool(false)) => false,
        Some(Value::Bool(true)) => {
            *partial = true;
            true
        }
        Some(_) => {
            *partial = true;
            false
        }
    }
}

fn parse_files_total(value: &Value, partial: &mut bool) -> Option<u64> {
    let field = value.get("filesTotal")?;
    if field.is_null() {
        return None;
    }
    if let Some(count) = field.as_u64() {
        return Some(count);
    }
    if let Some(count) = field
        .as_object()
        .and_then(|obj| obj.get("count"))
        .and_then(Value::as_u64)
    {
        return Some(count);
    }
    *partial = true;
    None
}

fn extract_checkpoint_files(
    projection: &Value,
    thread_id: &str,
    recent_visible: &[&Value],
    partial: &mut bool,
) -> Vec<NeighbourCheckpointFile> {
    let Some(checkpoints) = index_unique_by_id(
        projection,
        "checkpoints",
        limits::NEIGHBOUR_CHECKPOINTS,
        partial,
    ) else {
        return Vec::new();
    };
    let Some(scopes) = index_unique_by_id(
        projection,
        "checkpointScopes",
        limits::NEIGHBOUR_CHECKPOINT_SCOPES,
        partial,
    ) else {
        return Vec::new();
    };

    let mut out = Vec::new();
    let mut seen_checkpoints = HashSet::new();
    let mut examined_files: usize = 0;

    for entry in recent_visible.iter().rev() {
        if examined_files >= limits::NEIGHBOUR_CHECKPOINT_FILES && *partial {
            break;
        }
        if decode::text(entry, "visibility") != Some("local")
            || decode::text(entry, "sourceThreadId") != Some(thread_id)
        {
            continue;
        }
        let Some(item) = entry.get("item").filter(|value| value.is_object()) else {
            continue;
        };
        if decode::text(item, "threadId") != Some(thread_id)
            || decode::text(item, "type") != Some("checkpoint")
            || decode::text(item, "status") != Some("completed")
        {
            continue;
        }
        if item.get("conversationOnly").and_then(Value::as_bool) == Some(true) {
            continue;
        }
        let _ = parse_omitted_flag(item, "filesOmitted", partial);
        let item_files_total = parse_files_total(item, partial);

        let (Some(checkpoint_id), Some(scope_id), Some(run_id)) = (
            nonempty_str(item, "checkpointId"),
            nonempty_str(item, "scopeId"),
            nonempty_str(item, "runId"),
        ) else {
            *partial = true;
            continue;
        };
        if !seen_checkpoints.insert(checkpoint_id) {
            continue;
        }
        let Some(checkpoint) = checkpoints.get(checkpoint_id).copied() else {
            if item_files_total.is_some_and(|total| total > 0) {
                *partial = true;
            }
            continue;
        };
        if decode::text(checkpoint, "id") != Some(checkpoint_id)
            || decode::text(checkpoint, "threadId") != Some(thread_id)
            || decode::text(checkpoint, "scopeId") != Some(scope_id)
            || decode::text(checkpoint, "runId") != Some(run_id)
            || checkpoint.get("conversationOnly").and_then(Value::as_bool) == Some(true)
        {
            continue;
        }
        let _ = parse_omitted_flag(checkpoint, "filesOmitted", partial);
        let checkpoint_files_total = parse_files_total(checkpoint, partial);
        if decode::text(checkpoint, "status") != Some("ready") {
            continue;
        }
        let files_slice: &[Value] = match checkpoint.get("files") {
            Some(Value::Array(files)) => files.as_slice(),
            None | Some(Value::Null) => &[],
            Some(_) => {
                *partial = true;
                &[]
            }
        };
        let files_len = u64::try_from(files_slice.len()).unwrap_or(u64::MAX);
        if checkpoint_files_total.is_some_and(|total| total > files_len)
            || item_files_total.is_some_and(|total| total > files_len)
        {
            *partial = true;
        }
        let Some(scope) = scopes.get(scope_id).copied() else {
            if !files_slice.is_empty()
                || checkpoint_files_total.is_some_and(|total| total > 0)
                || item_files_total.is_some_and(|total| total > 0)
            {
                *partial = true;
            }
            continue;
        };
        if decode::text(scope, "id") != Some(scope_id)
            || decode::text(scope, "threadId") != Some(thread_id)
            || decode::text(scope, "kind") != Some("root_run")
        {
            continue;
        }
        let Some(scope_cwd) = decode::text(scope, "cwd").filter(|s| !s.trim().is_empty()) else {
            continue;
        };
        if !path_within_bounds(scope_cwd) {
            *partial = true;
            continue;
        }

        let at_ms =
            decode::time(checkpoint, "capturedAt").unwrap_or_else(|| decode::item_time(item));

        for file in files_slice {
            if examined_files >= limits::NEIGHBOUR_CHECKPOINT_FILES {
                *partial = true;
                break;
            }
            examined_files += 1;
            let Some(raw_path) = nonempty_str(file, "path") else {
                *partial = true;
                continue;
            };
            if !path_within_bounds(raw_path) {
                *partial = true;
                continue;
            }
            out.push(NeighbourCheckpointFile {
                scope_cwd: scope_cwd.to_owned(),
                path: raw_path.to_owned(),
                at_ms,
            });
        }
    }

    out
}

fn cmp_ascii_case_insensitive(a: &str, b: &str) -> Ordering {
    a.as_bytes()
        .iter()
        .map(u8::to_ascii_lowercase)
        .cmp(b.as_bytes().iter().map(u8::to_ascii_lowercase))
}

fn parse_pull_entry(
    entry: &Value,
    expected_project_id: Option<&str>,
    partial: &mut bool,
) -> Option<NeighbourPull> {
    if !entry.is_object() {
        return None;
    }
    if decode::text(entry, "source") == Some("stack-dismissed") {
        return None;
    }
    if expected_project_id
        .is_some_and(|expected| decode::text(entry, "projectId") != Some(expected))
    {
        return None;
    }
    let host = match entry.get("host") {
        None | Some(Value::Null) => None,
        Some(Value::String(raw)) => {
            if raw.is_empty() || raw.trim() != raw || raw.chars().any(char::is_control) {
                return None;
            }
            if !value_within_bounds(raw) {
                *partial = true;
                return None;
            }
            Some(raw.clone())
        }
        Some(_) => return None,
    };
    let repository = nonempty_str(entry, "repository")?;
    if !value_within_bounds(repository) {
        *partial = true;
        return None;
    }
    let number = entry
        .get("number")
        .and_then(Value::as_u64)
        .filter(|n| *n > 0)?;
    let url = nonempty_str(entry, "url")?;
    if !value_within_bounds(url) {
        *partial = true;
        return None;
    }
    let at_ms = entry
        .get("snapshot")
        .and_then(|snapshot| decode::time(snapshot, "updatedAt"))
        .or_else(|| decode::time(entry, "linkedAt"))
        .unwrap_or(0);
    Some(NeighbourPull {
        host,
        repository: repository.to_owned(),
        number,
        url: url.to_owned(),
        at_ms,
    })
}

fn extract_pulls(
    thread_obj: &Value,
    expected_project_id: &str,
    partial: &mut bool,
) -> Vec<NeighbourPull> {
    match thread_obj.get("pullRequests") {
        Some(Value::Array(entries)) => {
            let slice = if entries.len() > limits::NEIGHBOUR_PULLS {
                *partial = true;
                &entries[entries.len() - limits::NEIGHBOUR_PULLS..]
            } else {
                entries.as_slice()
            };
            let mut out: Vec<NeighbourPull> = Vec::with_capacity(slice.len());
            for entry in slice {
                if let Some(pull) = parse_pull_entry(entry, None, partial) {
                    out.push(pull);
                }
            }
            out.sort_by(|a, b| {
                b.at_ms
                    .cmp(&a.at_ms)
                    .then_with(|| cmp_ascii_case_insensitive(&a.repository, &b.repository))
                    .then_with(|| a.number.cmp(&b.number))
                    .then_with(|| a.repository.cmp(&b.repository))
                    .then_with(|| a.host.cmp(&b.host))
                    .then_with(|| a.url.cmp(&b.url))
            });
            out
        }
        None => match thread_obj.get("linkedPullRequest") {
            None | Some(Value::Null) => Vec::new(),
            Some(linked) if linked.is_object() => {
                parse_pull_entry(linked, Some(expected_project_id), partial)
                    .into_iter()
                    .collect()
            }
            Some(_) => {
                *partial = true;
                Vec::new()
            }
        },
        Some(_) => {
            *partial = true;
            Vec::new()
        }
    }
}

fn is_present_truthy(value: Option<&Value>) -> bool {
    match value {
        None | Some(Value::Null | Value::Bool(false)) => false,
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Array(items)) => !items.is_empty(),
        Some(Value::Object(_) | Value::Number(_) | Value::Bool(true)) => true,
    }
}

fn has_disallowed_provenance(entry: &Value, item: &Value) -> bool {
    DISALLOWED_MESSAGE_PROVENANCE
        .iter()
        .any(|field| is_present_truthy(item.get(*field)) || is_present_truthy(entry.get(*field)))
}

fn starts_with_keeper_scheme(candidate: &str) -> bool {
    const PREFIX: &[u8] = b"keeper://";
    candidate
        .as_bytes()
        .get(..PREFIX.len())
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case(PREFIX))
}

fn is_keeper_candidate(word: &str) -> bool {
    let candidate = word.strip_prefix('(').unwrap_or(word);
    starts_with_keeper_scheme(candidate)
}

fn starts_with_keeper_d(candidate: &str) -> bool {
    const PREFIX: &[u8] = b"keeper://d/";
    candidate.len() > PREFIX.len()
        && candidate
            .as_bytes()
            .get(..PREFIX.len())
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case(PREFIX))
}

fn token_within_bounds(token: &str) -> bool {
    if token.len() > limits::NEIGHBOUR_VALUE_BYTES {
        return false;
    }
    // After `keeper://d/<domain>/<kind>/`, enforce the 64-segment path cap.
    let Some(rest) = token.get("keeper://d/".len()..) else {
        return false;
    };
    let mut parts = rest.split('/');
    let _domain = parts.next();
    let _kind = parts.next();
    parts.count() <= limits::NEIGHBOUR_PATH_SEGMENTS
}

fn extract_keeper_token(word: &str) -> Option<&str> {
    if starts_with_keeper_d(word) {
        return Some(word);
    }
    let after_open = word.strip_prefix('(')?;
    let inner = after_open
        .trim_end_matches([':', ',', '.'])
        .strip_suffix(')')?;
    starts_with_keeper_d(inner).then_some(inner)
}

/// Outcome of checking whether a turn-item envelope proves a completed, local,
/// direct person-authored message on `thread_id` (Stories 3.3 & 3.4).
pub(crate) enum DirectUserMessage<'a> {
    /// Proven direct user message with present, non-omitted text.
    Text { item: &'a Value, text: &'a str },
    /// Proven direct user provenance, but text was omitted or missing (caller
    /// fails closed and marks snapshot partial).
    OmittedOrMissingText,
    /// Proven direct user provenance, of a message the server has not completed
    /// yet, as one that waits for the run before it, with its text where that is
    /// there already.
    NotYetCompleted { text: Option<&'a str> },
    /// Not a proven direct user message on this thread (missing proof fails closed).
    NotDirectUser,
}

/// Shared strict direct-user provenance predicate used by both the opening
/// snapshot extractor (`neighbours.rs`) and the HTTP transcript decoder
/// (`decode::transcript`).
///
/// T3 protocol-2 wrapper schema contract (verified against recorded 0.1.17
/// `http-transcript.json` and `ws-subscribe-thread-neighbours-populated.json`):
/// - The enclosing envelope carries the thread identity (`envelope_thread_id`:
///   `projection.thread.id` for snapshots, outer `threadId` for HTTP
///   transcripts), which MUST be non-empty and equal to `expected_thread_id`.
/// - Each `visibleTurnItems[]` / `items[]` wrapper carries `visibility`,
///   `sourceThreadId`, and `item` (with `item.threadId`), and genuinely omits
///   an entry-level `threadId` key in T3 0.1.17.
/// - If an entry object DOES carry a `"threadId"` key (including `null` or any
///   non-string), it MUST be a string matching `expected_thread_id`; null,
///   malformed, or mismatched entry-level `threadId` values are rejected.
/// - Requires `visibility == "local"`, `sourceThreadId == expected_thread_id`,
///   `item.threadId == expected_thread_id`, completed `user_message`,
///   `createdBy == "user"`, `creationSource` in `{"web", "mobile"}`, present
///   non-omitted `text`, and none of the five disqualifying provenance markers
///   on envelope or item.
pub(crate) fn direct_user_message<'a>(
    expected_thread_id: &str,
    envelope_thread_id: &str,
    entry: &'a Value,
) -> DirectUserMessage<'a> {
    if expected_thread_id.is_empty()
        || envelope_thread_id.is_empty()
        || envelope_thread_id != expected_thread_id
        || !entry.is_object()
    {
        return DirectUserMessage::NotDirectUser;
    }
    if decode::text(entry, "visibility") != Some("local")
        || decode::text(entry, "sourceThreadId") != Some(expected_thread_id)
    {
        return DirectUserMessage::NotDirectUser;
    }
    if let Some(entry_tid) = entry.get("threadId") {
        if entry_tid.as_str() != Some(expected_thread_id) {
            return DirectUserMessage::NotDirectUser;
        }
    }
    let Some(item) = entry.get("item").filter(|value| value.is_object()) else {
        return DirectUserMessage::NotDirectUser;
    };
    if decode::text(item, "threadId") != Some(expected_thread_id)
        || decode::text(item, "type") != Some("user_message")
        || decode::text(item, "createdBy") != Some("user")
        || !matches!(decode::text(item, "creationSource"), Some("web" | "mobile"))
        || has_disallowed_provenance(entry, item)
    {
        return DirectUserMessage::NotDirectUser;
    }
    let text = match item.get("textOmitted") {
        None | Some(Value::Null | Value::Bool(false)) => decode::text(item, "text"),
        Some(_) => None,
    };
    match (decode::text(item, "status"), text) {
        (Some("completed"), Some(text)) => DirectUserMessage::Text { item, text },
        (Some("completed"), None) => DirectUserMessage::OmittedOrMissingText,
        // Called off or taken back; or nothing says how it stands.
        (Some("interrupted" | "failed" | "cancelled" | "rolled_back") | None, _) => {
            DirectUserMessage::NotDirectUser
        }
        // Whatever else the server calls it, it goes on to one of these.
        (Some(_), text) => DirectUserMessage::NotYetCompleted { text },
    }
}

/// What the person's messages say the conversation is about, as
/// [`NeighbourFacts::explicit_subjects`] orders it, and whether one of them may
/// be missing.
///
/// keeper puts what the person has before them ahead of each message, so any may
/// name another node. The snapshot holds the whole conversation, and of a
/// message only [`line_one`] is looked at: unlike its links
/// ([`extract_note_tokens`]), no subject is out of reach for being far back or
/// having a long text under it.
fn extract_subjects(
    expected_thread_id: &str,
    envelope_thread_id: &str,
    projection: &Value,
) -> (Vec<AboutSubjectLink>, bool) {
    let mut partial = has_projection_truncation_flag(projection);
    let items = match projection.get("visibleTurnItems") {
        Some(Value::Array(items)) => items.as_slice(),
        None | Some(Value::Null)
            if projection
                .get("turnItems")
                .and_then(Value::as_array)
                .is_none_or(Vec::is_empty) =>
        {
            &[]
        }
        _ => return (Vec::new(), true),
    };
    let mut positioned: Vec<(u64, &Value)> = items
        .iter()
        .filter_map(|entry| Some((entry.get("position")?.as_u64()?, entry)))
        .collect();
    positioned.sort_by_key(|(position, _)| *position);
    // Each stands at its own index, or one of them did not come.
    partial |= positioned.len() != items.len()
        || (0..)
            .zip(&positioned)
            .any(|(at, (position, _))| at != *position);

    let mut subjects: Vec<AboutSubjectLink> = Vec::new();
    let mut seen = HashSet::new();
    // Of the message looked at last, which is the first one in the end.
    let mut opening = None;
    for (_, entry) in positioned.into_iter().rev() {
        let text = match direct_user_message(expected_thread_id, envelope_thread_id, entry) {
            DirectUserMessage::Text { text, .. }
            | DirectUserMessage::NotYetCompleted { text: Some(text) } => text,
            DirectUserMessage::OmittedOrMissingText => {
                partial = true;
                continue;
            }
            // What waits without its text says nothing yet, as if it were not sent.
            DirectUserMessage::NotYetCompleted { text: None }
            | DirectUserMessage::NotDirectUser => continue,
        };
        opening = crate::subject::parse_about_subject(line_one(text));
        let Some(subject) = &opening else { continue };
        if !seen.insert(subject.uri.clone()) {
            continue;
        }
        if subjects.len() < ABOUT_SUBJECTS_READ {
            subjects.push(subject.clone());
        } else {
            partial = true;
        }
    }
    if let Some(opening) = opening.filter(|_| subjects.len() > ABOUT_SUBJECTS_KEPT) {
        subjects.retain(|subject| subject.uri != opening.uri);
        subjects.truncate(ABOUT_SUBJECTS_READ - 1);
        subjects.push(opening);
    }
    (subjects, partial)
}

/// Line 1 of `text`, no further than a subject on it can reach.
fn line_one(text: &str) -> &str {
    let reach = text.floor_char_boundary(limits::NEIGHBOUR_SUBJECT_LINE_BYTES);
    let line = &text[..reach];
    line.split_once('\n').map_or(line, |(line, _)| line)
}

fn extract_note_tokens(
    expected_thread_id: &str,
    envelope_thread_id: &str,
    recent_visible: &[&Value],
    partial: &mut bool,
) -> Vec<NeighbourNoteToken> {
    let mut note_tokens = Vec::new();
    let mut examined_candidates: usize = 0;
    let mut inspected_bytes: usize = 0;

    'messages: for entry in recent_visible.iter().rev() {
        if examined_candidates >= limits::NEIGHBOUR_NOTE_TOKENS && *partial {
            break;
        }
        let (item, msg_text) =
            match direct_user_message(expected_thread_id, envelope_thread_id, entry) {
                DirectUserMessage::Text { item, text } => (item, text),
                DirectUserMessage::OmittedOrMissingText => {
                    *partial = true;
                    continue;
                }
                DirectUserMessage::NotYetCompleted { .. } | DirectUserMessage::NotDirectUser => {
                    continue
                }
            };
        if msg_text.len() > limits::NEIGHBOUR_USER_MESSAGE_BYTES {
            *partial = true;
            continue;
        }
        let next_bytes = inspected_bytes.saturating_add(msg_text.len());
        if next_bytes > limits::NEIGHBOUR_USER_MESSAGES_TOTAL_BYTES {
            *partial = true;
            break;
        }
        inspected_bytes = next_bytes;

        let at_ms = decode::item_time(item);
        // What a person types right behind the subject's colon is no part of
        // its link: words are looked for on either side of that place.
        let behind = crate::subject::parse_about_subject(msg_text)
            .and_then(|_| parse_about_subject_line(msg_text))
            .map_or(0, |line| line.rest.len());
        let (line, rest) = msg_text.split_at(msg_text.len() - behind);
        for word in line.split_whitespace().chain(rest.split_whitespace()) {
            if !is_keeper_candidate(word) {
                continue;
            }
            if examined_candidates >= limits::NEIGHBOUR_NOTE_TOKENS {
                *partial = true;
                break 'messages;
            }
            examined_candidates += 1;
            let Some(token) = extract_keeper_token(word) else {
                continue;
            };
            if !token_within_bounds(token) {
                *partial = true;
                continue;
            }
            note_tokens.push(NeighbourNoteToken {
                token: token.to_owned(),
                at_ms,
            });
        }
    }

    note_tokens
}
