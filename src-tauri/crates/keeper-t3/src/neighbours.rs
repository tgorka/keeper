//! One-shot neighbour snapshot read (`CompanionServer::neighbour_facts`,
//! Story 3.3): discovers the local T3 server, verifies `environment_id` before
//! subscribing, sends one `orchestration.subscribeThread` request, reads ONLY
//! the matching opening `kind == "snapshot"` chunk, immediately drops the
//! socket, verifies `projection.thread.{id,projectId}`, and extracts bounded,
//! typed evidence ([`NeighbourFacts`]).
//!
//! No replay, no waiting for `synchronized`, no history paging, no HTTP
//! transcript read, no git or forge calls, and no raw frames/prose forwarded.

use std::collections::{HashMap, HashSet};

use keeper_ports::companion::{
    CompanionError, NeighbourCheckpointFile, NeighbourFacts, NeighbourNoteToken, NeighbourPull,
};
use serde_json::Value;

use crate::socket::{chunks, exits};
use crate::thread_watch::{subscribe_thread_exit, subscribe_thread_request};
use crate::{bounded, decode, discover, limits, T3Server};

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
/// environment matches `expected_environment_id` BEFORE subscribing, read the
/// opening snapshot for `thread_id`, immediately close the socket, and decode
/// bounded [`NeighbourFacts`].
pub(crate) async fn read(
    server: &T3Server,
    expected_environment_id: &str,
    thread_id: &str,
    expected_project_id: &str,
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

    let limit = server
        .inner()
        .timing
        .request
        .min(limits::NEIGHBOUR_DEADLINE);
    bounded(limit, async {
        let (discovered_env, mut socket) = server.open_with_env().await?;
        if discovered_env != expected_environment_id {
            drop(socket);
            return Err(CompanionError::Protocol);
        }

        let id = subscribe_thread_request(&mut socket, thread_id, None, false)?;
        let snapshot = loop {
            let frame = socket.next().await.ok_or(CompanionError::Unreachable)?;
            if exits(&frame, &id) {
                drop(socket);
                return Err(subscribe_thread_exit(&frame));
            }
            if !chunks(&frame, &id) {
                continue;
            }
            let mut found_snapshot = None;
            let mut saw_synchronized = false;
            if let Some(items) = frame.get("values").and_then(Value::as_array) {
                for item in items {
                    match decode::text(item, "kind") {
                        Some("snapshot") => {
                            found_snapshot = Some(item.clone());
                            break;
                        }
                        Some("synchronized") => {
                            saw_synchronized = true;
                        }
                        _ => {}
                    }
                }
            }
            if let Some(snapshot) = found_snapshot {
                break snapshot;
            }
            if saw_synchronized {
                drop(socket);
                return Err(CompanionError::Protocol);
            }
        };
        drop(socket);
        decode_snapshot(thread_id, expected_project_id, &snapshot)
    })
    .await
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
    decode_projection(expected_thread_id, expected_project_id, projection)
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
    let actual_thread_id = decode::text(thread_obj, "id").ok_or(CompanionError::Protocol)?;
    let actual_project_id =
        decode::text(thread_obj, "projectId").ok_or(CompanionError::Protocol)?;
    if actual_thread_id != expected_thread_id || actual_project_id != expected_project_id {
        return Err(CompanionError::Protocol);
    }

    let mut partial = has_projection_truncation_flag(projection);
    let worktree_path = extract_worktree_path(thread_obj, &mut partial);
    let pulls = extract_pulls(thread_obj, expected_project_id, &mut partial);
    let recent_visible = select_recent_visible_items(projection, &mut partial);
    let checkpoint_files = extract_checkpoint_files(
        projection,
        expected_thread_id,
        &recent_visible,
        &mut partial,
    );
    let note_tokens = extract_note_tokens(expected_thread_id, &recent_visible, &mut partial);

    Ok(NeighbourFacts {
        worktree_path,
        checkpoint_files,
        pulls,
        note_tokens,
        partial,
    })
}

fn nonempty_str<'a>(value: &'a Value, field: &str) -> Option<&'a str> {
    decode::text(value, field).filter(|s| !s.is_empty())
}

fn has_projection_truncation_flag(projection: &Value) -> bool {
    if PROJECTION_TRUNCATION_FLAGS
        .iter()
        .any(|flag| projection.get(*flag).and_then(Value::as_bool) == Some(true))
    {
        return true;
    }
    for container in ["history", "pageInfo"] {
        let truncated = projection
            .get(container)
            .filter(|value| value.is_object())
            .is_some_and(|obj| {
                PROJECTION_TRUNCATION_FLAGS
                    .iter()
                    .any(|flag| obj.get(*flag).and_then(Value::as_bool) == Some(true))
            });
        if truncated {
            return true;
        }
    }
    false
}

fn path_within_bounds(path: &str) -> bool {
    if path.len() > limits::NEIGHBOUR_VALUE_BYTES {
        return false;
    }
    let body = path.strip_prefix('/').unwrap_or(path);
    body.split('/').count() <= limits::NEIGHBOUR_PATH_SEGMENTS
}

fn value_within_bounds(value: &str) -> bool {
    value.len() <= limits::NEIGHBOUR_VALUE_BYTES
        && value.split('/').count() <= limits::NEIGHBOUR_PATH_SEGMENTS
}

fn extract_worktree_path(thread_obj: &Value, partial: &mut bool) -> Option<String> {
    let raw = decode::text(thread_obj, "worktreePath")?;
    if raw.trim().is_empty() {
        return None;
    }
    if !path_within_bounds(raw) {
        *partial = true;
        return None;
    }
    Some(raw.to_owned())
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
    let mut sorted: Vec<&'a Value> = items.iter().collect();
    sorted.sort_by_key(|entry| {
        entry
            .get("position")
            .and_then(Value::as_u64)
            .unwrap_or(u64::MAX)
    });
    if sorted.len() > limits::NEIGHBOUR_VISIBLE_ITEMS {
        *partial = true;
        let drop_count = sorted.len() - limits::NEIGHBOUR_VISIBLE_ITEMS;
        sorted.drain(..drop_count);
    }
    sorted
}

fn index_recent_by_id<'a>(
    projection: &'a Value,
    field: &str,
    cap: usize,
    partial: &mut bool,
) -> HashMap<&'a str, &'a Value> {
    let entries = match projection.get(field) {
        Some(Value::Array(entries)) => entries,
        None | Some(Value::Null) => return HashMap::new(),
        Some(_) => {
            *partial = true;
            return HashMap::new();
        }
    };
    let slice = if entries.len() > cap {
        *partial = true;
        &entries[entries.len() - cap..]
    } else {
        entries.as_slice()
    };
    let mut by_id = HashMap::with_capacity(slice.len());
    for entry in slice {
        if let Some(id) = nonempty_str(entry, "id") {
            by_id.insert(id, entry);
        }
    }
    by_id
}

fn files_total(value: &Value) -> Option<u64> {
    let field = value.get("filesTotal")?;
    field
        .as_u64()
        .or_else(|| field.get("count").and_then(Value::as_u64))
}

fn extract_checkpoint_files(
    projection: &Value,
    thread_id: &str,
    recent_visible: &[&Value],
    partial: &mut bool,
) -> Vec<NeighbourCheckpointFile> {
    let checkpoints = index_recent_by_id(
        projection,
        "checkpoints",
        limits::NEIGHBOUR_CHECKPOINTS,
        partial,
    );
    let scopes = index_recent_by_id(
        projection,
        "checkpointScopes",
        limits::NEIGHBOUR_CHECKPOINT_SCOPES,
        partial,
    );

    let mut out = Vec::new();
    let mut seen_checkpoints = HashSet::new();

    for entry in recent_visible.iter().rev() {
        if out.len() >= limits::NEIGHBOUR_CHECKPOINT_FILES && *partial {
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
        let (Some(checkpoint_id), Some(scope_id), Some(run_id)) = (
            nonempty_str(item, "checkpointId"),
            nonempty_str(item, "scopeId"),
            nonempty_str(item, "runId"),
        ) else {
            continue;
        };
        if !seen_checkpoints.insert(checkpoint_id) {
            continue;
        }
        let Some(checkpoint) = checkpoints.get(checkpoint_id).copied() else {
            continue;
        };
        if decode::text(checkpoint, "id") != Some(checkpoint_id)
            || decode::text(checkpoint, "threadId") != Some(thread_id)
            || decode::text(checkpoint, "scopeId") != Some(scope_id)
            || decode::text(checkpoint, "runId") != Some(run_id)
            || decode::text(checkpoint, "status") != Some("ready")
            || checkpoint.get("conversationOnly").and_then(Value::as_bool) == Some(true)
        {
            continue;
        }
        let Some(scope) = scopes.get(scope_id).copied() else {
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

        let files_slice: &[Value] = match checkpoint.get("files") {
            Some(Value::Array(files)) => files.as_slice(),
            None | Some(Value::Null) => &[],
            Some(_) => {
                *partial = true;
                &[]
            }
        };
        let files_len = u64::try_from(files_slice.len()).unwrap_or(u64::MAX);
        if item.get("filesOmitted").and_then(Value::as_bool) == Some(true)
            || checkpoint.get("filesOmitted").and_then(Value::as_bool) == Some(true)
            || files_total(checkpoint).is_some_and(|total| total > files_len)
            || files_total(item).is_some_and(|total| total > files_len)
        {
            *partial = true;
        }

        let at_ms =
            decode::time(checkpoint, "capturedAt").unwrap_or_else(|| decode::item_time(item));

        for file in files_slice {
            let Some(raw_path) = nonempty_str(file, "path") else {
                continue;
            };
            if !path_within_bounds(raw_path) {
                *partial = true;
                continue;
            }
            if out.len() >= limits::NEIGHBOUR_CHECKPOINT_FILES {
                *partial = true;
                break;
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

struct IndexedPull {
    at_ms: u64,
    idx: usize,
    pull: NeighbourPull,
}

fn parse_pull_entry(
    entry: &Value,
    expected_project_id: Option<&str>,
    partial: &mut bool,
) -> Option<NeighbourPull> {
    if !entry.is_object() {
        return None;
    }
    if expected_project_id.is_none() && decode::text(entry, "source") == Some("stack-dismissed") {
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
            if raw.is_empty() {
                None
            } else if !value_within_bounds(raw) {
                *partial = true;
                return None;
            } else {
                Some(raw.clone())
            }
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
            let mut top: Vec<IndexedPull> =
                Vec::with_capacity(entries.len().min(limits::NEIGHBOUR_PULLS));
            for (idx, entry) in entries.iter().enumerate() {
                let Some(pull) = parse_pull_entry(entry, None, partial) else {
                    continue;
                };
                let key = (pull.at_ms, idx);
                if top.len() < limits::NEIGHBOUR_PULLS {
                    top.push(IndexedPull {
                        at_ms: key.0,
                        idx: key.1,
                        pull,
                    });
                } else {
                    *partial = true;
                    let oldest = top
                        .iter()
                        .enumerate()
                        .map(|(pos, item)| (pos, (item.at_ms, item.idx)))
                        .min_by_key(|&(_, item_key)| item_key);
                    if let Some((min_pos, _)) = oldest.filter(|&(_, min_key)| key > min_key) {
                        top[min_pos] = IndexedPull {
                            at_ms: key.0,
                            idx: key.1,
                            pull,
                        };
                    }
                }
            }
            top.sort_by(|a, b| b.at_ms.cmp(&a.at_ms).then_with(|| b.idx.cmp(&a.idx)));
            top.into_iter().map(|entry| entry.pull).collect()
        }
        None | Some(Value::Null) => {
            let Some(linked) = thread_obj
                .get("linkedPullRequest")
                .filter(|value| value.is_object())
            else {
                return Vec::new();
            };
            parse_pull_entry(linked, Some(expected_project_id), partial)
                .into_iter()
                .collect()
        }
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

fn extract_note_tokens(
    thread_id: &str,
    recent_visible: &[&Value],
    partial: &mut bool,
) -> Vec<NeighbourNoteToken> {
    let mut out = Vec::new();
    let mut inspected_bytes: usize = 0;

    'messages: for entry in recent_visible.iter().rev() {
        if out.len() >= limits::NEIGHBOUR_NOTE_TOKENS && *partial {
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
            || decode::text(item, "type") != Some("user_message")
            || decode::text(item, "status") != Some("completed")
            || decode::text(item, "createdBy") != Some("user")
            || !matches!(decode::text(item, "creationSource"), Some("web" | "mobile"))
            || has_disallowed_provenance(entry, item)
        {
            continue;
        }
        if item.get("textOmitted").and_then(Value::as_bool) == Some(true) {
            *partial = true;
            continue;
        }
        let Some(msg_text) = decode::text(item, "text") else {
            continue;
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
        for word in msg_text.split_whitespace() {
            let Some(token) = extract_keeper_token(word) else {
                continue;
            };
            if !token_within_bounds(token) {
                *partial = true;
                continue;
            }
            if out.len() >= limits::NEIGHBOUR_NOTE_TOKENS {
                *partial = true;
                break 'messages;
            }
            out.push(NeighbourNoteToken {
                token: token.to_owned(),
                at_ms,
            });
        }
    }

    out
}
