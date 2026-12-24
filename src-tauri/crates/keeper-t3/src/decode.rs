//! The wire's fields keeper reads (protocol note §6, CO/AD-6), mapped to the
//! port's types. Everything else is ignored; missing, null and a value of
//! another type are alike. A row without an id is skipped, not refused.

use chrono::{DateTime, SecondsFormat, Utc};
use keeper_ports::companion::{
    Archived, CompanionError, Cursor, FinishedRun, Message, Page, Pending, ProjectRecord, Role,
    Snapshot, ThreadGroup, ThreadRecord, Transcript,
};
use serde_json::{json, Value};

/// The most rows of one page of older settled conversations.
pub(crate) const OLDER_MAX: u32 = 50;

/// The statuses of a run that goes on (protocol note §6).
const ACTIVE: [&str; 5] = ["preparing", "queued", "starting", "running", "waiting"];

/// The transcript items that are a tool call (protocol note §8).
const TOOL_CALLS: [&str; 5] = [
    "command_execution",
    "file_change",
    "mcp_tool_call",
    "dynamic_tool_call",
    "web_search",
];

/// In the id of the one command T3 runs itself, before the agent starts: no
/// tool call of the conversation's.
const PREPARATION: &str = "native-item:workspace-preparation";

/// An ISO time as milliseconds since the epoch.
pub(crate) fn ms(text: Option<&str>) -> Option<u64> {
    let at = DateTime::parse_from_rfc3339(text?).ok()?;
    u64::try_from(at.timestamp_millis()).ok()
}

/// Milliseconds since the epoch as T3 writes a time.
pub(crate) fn iso(ms: u64) -> String {
    let at = i64::try_from(ms)
        .ok()
        .and_then(DateTime::<Utc>::from_timestamp_millis)
        .unwrap_or_default();
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

fn text<'a>(value: &'a Value, field: &str) -> Option<&'a str> {
    value.get(field).and_then(Value::as_str)
}

fn owned(value: &Value, field: &str) -> Option<String> {
    text(value, field).map(str::to_owned)
}

fn time(value: &Value, field: &str) -> Option<u64> {
    ms(text(value, field))
}

fn rows<'a>(value: &'a Value, field: &str) -> impl Iterator<Item = &'a Value> {
    value
        .get(field)
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
}

fn sequence(value: &Value, field: &str) -> Result<u64, CompanionError> {
    value
        .get(field)
        .and_then(Value::as_u64)
        .ok_or(CompanionError::Protocol)
}

/// One project.
pub(crate) fn project(value: &Value) -> Option<ProjectRecord> {
    Some(ProjectRecord {
        id: owned(value, "id").filter(|id| !id.is_empty())?,
        title: owned(value, "title").unwrap_or_default(),
        workspace_root: owned(value, "workspaceRoot"),
        pinned_at_ms: time(value, "pinnedAt"),
        archived: text(value, "archivedAt").is_some(),
    })
}

fn thread_group(value: &Value) -> Option<ThreadGroup> {
    let group = value.get("group").filter(|group| group.is_object())?;
    let id = text(group, "id")?.trim();
    let name = text(group, "name")?.trim();
    if id.is_empty() || name.is_empty() {
        return None;
    }
    Some(ThreadGroup {
        id: id.to_owned(),
        name: name.to_owned(),
    })
}

fn thread_tags(value: &Value) -> Vec<String> {
    let mut tags = Vec::new();
    for tag in rows(value, "tags")
        .filter_map(Value::as_str)
        .map(str::trim)
        .filter(|tag| !tag.is_empty())
    {
        if !tags.iter().any(|existing| existing == tag) {
            tags.push(tag.to_owned());
        }
    }
    tags
}

/// One conversation's row.
pub(crate) fn thread(value: &Value) -> Option<ThreadRecord> {
    let id = owned(value, "id").filter(|id| !id.is_empty())?;
    let status = owned(value, "status").unwrap_or_default();
    let active = text(value, "activeRunId").is_some()
        || text(value, "activityRunStatus").is_some()
        || ACTIVE.contains(&status.as_str());
    let pending = value
        .get("pendingRuntimeRequest")
        .filter(|request| request.is_object())
        .map(|request| match text(request, "kind") {
            Some("user_input") => Pending::Question,
            _ => Pending::Approval,
        });
    let finished = match (
        owned(value, "latestRunId"),
        time(value, "latestRunCompletedAt"),
    ) {
        (Some(id), Some(ended_at_ms)) if !active => Some(FinishedRun { id, ended_at_ms }),
        _ => None,
    };
    let lineage = value.get("lineage").unwrap_or(&Value::Null);
    let subagent_of = (text(lineage, "relationshipToParent") == Some("subagent"))
        .then(|| owned(lineage, "parentThreadId"))
        .flatten();
    let model = value
        .get("modelSelection")
        .and_then(|selection| owned(selection, "model"));
    let pin_order_key = text(value, "pinOrderKey")
        .map(str::trim)
        .filter(|key| !key.is_empty())
        .map(str::to_owned);
    Some(ThreadRecord {
        id,
        project_id: owned(value, "projectId").unwrap_or_default(),
        title: owned(value, "title").unwrap_or_default(),
        status,
        active,
        pending,
        last_error: owned(value, "lastError"),
        archived_at_ms: time(value, "archivedAt"),
        settled: text(value, "settledOverride") == Some("settled"),
        settled_at_ms: time(value, "settledAt"),
        snoozed_until_ms: time(value, "snoozedUntil"),
        pinned_at_ms: time(value, "pinnedAt"),
        pin_order_key,
        group: thread_group(value),
        tags: thread_tags(value),
        updated_at_ms: time(value, "updatedAt").unwrap_or_default(),
        created_at_ms: time(value, "createdAt").unwrap_or_default(),
        model,
        finished,
        subagent_of,
    })
}

fn projects(value: &Value) -> Vec<ProjectRecord> {
    rows(value, "projects").filter_map(project).collect()
}

fn threads(value: &Value) -> Vec<ThreadRecord> {
    rows(value, "threads").filter_map(thread).collect()
}

/// A full shell snapshot (the HTTP shell, or a socket `snapshot` without
/// `resolvedRepositoryIdentityRoots`).
pub(crate) fn snapshot(environment_id: String, value: &Value) -> Result<Snapshot, CompanionError> {
    let older = value.get("olderSettled").unwrap_or(&Value::Null);
    let older_settled = rows(older, "counts")
        .filter_map(|count| count.get("count").and_then(Value::as_u64))
        .fold(0u64, u64::saturating_add);
    Ok(Snapshot {
        environment_id,
        sequence: sequence(value, "snapshotSequence")?,
        projects: projects(value),
        threads: threads(value),
        older_settled: u32::try_from(older_settled).unwrap_or(u32::MAX),
    })
}

/// `orchestration.getArchivedShellSnapshot`'s answer.
pub(crate) fn archived(value: &Value) -> Result<Archived, CompanionError> {
    Ok(Archived {
        sequence: sequence(value, "snapshotSequence")?,
        projects: projects(value),
        threads: threads(value),
    })
}

/// The HTTP shell's `olderSettled.before`: where the older settled rows
/// begin.
pub(crate) fn older_before(shell: &Value) -> Option<String> {
    shell
        .get("olderSettled")
        .and_then(|older| owned(older, "before"))
}

/// The `before` a cursor of [`older`] holds: `{settledAt, threadId}`.
pub(crate) fn before(cursor: &Cursor) -> Result<Value, CompanionError> {
    let value: Value =
        serde_json::from_str(cursor.as_str()).map_err(|_| CompanionError::Protocol)?;
    let settled_at = text(&value, "settledAt").ok_or(CompanionError::Protocol)?;
    let mut before = json!({ "settledAt": settled_at });
    if let Some(thread_id) = text(&value, "threadId") {
        before["threadId"] = json!(thread_id);
    }
    Ok(before)
}

/// `orchestration.getOlderSettledThreads`' answer, asked for `limit` rows:
/// a full page goes on after its last row.
pub(crate) fn older(value: &Value, limit: u32) -> Result<Page, CompanionError> {
    let rows: Vec<&Value> = rows(value, "threads").collect();
    let full = limit > 0 && rows.len() >= usize::try_from(limit).unwrap_or(usize::MAX);
    let next = rows
        .last()
        .filter(|_| full)
        .and_then(|last| Some((text(last, "settledAt")?, text(last, "id")?)))
        .map(|(settled_at, thread_id)| {
            Cursor::new(json!({ "settledAt": settled_at, "threadId": thread_id }).to_string())
        });
    Ok(Page {
        projects: projects(value),
        threads: rows.into_iter().filter_map(thread).collect(),
        next,
    })
}

fn attachment_names(item: &Value) -> Vec<String> {
    rows(item, "attachments")
        .filter_map(|attachment| match attachment {
            Value::String(name) => Some(name.clone()),
            other => ["name", "fileName", "filename"]
                .iter()
                .find_map(|field| owned(other, field)),
        })
        .collect()
}

/// A conversation's transcript, whole: the person's and the model's
/// messages in order, each with the tool calls made since the one before.
pub(crate) fn transcript(value: &Value) -> Result<Transcript, CompanionError> {
    let thread_id = owned(value, "threadId").ok_or(CompanionError::Protocol)?;
    let mut items: Vec<&Value> = rows(value, "items").collect();
    items.sort_by_key(|entry| {
        entry
            .get("position")
            .and_then(Value::as_u64)
            .unwrap_or(u64::MAX)
    });
    let mut messages = Vec::new();
    let mut tool_calls = 0u32;
    let mut last_id = None;
    for entry in items {
        let item = entry.get("item").unwrap_or(&Value::Null);
        if let Some(id) = owned(item, "id") {
            last_id = Some(id);
        }
        let kind = text(item, "type").unwrap_or_default();
        let role = match kind {
            "user_message" => Role::Person,
            "assistant_message" => Role::Model,
            _ if TOOL_CALLS.contains(&kind) => {
                if text(item, "id").is_some_and(|id| id.contains(PREPARATION)) {
                    continue;
                }
                tool_calls = tool_calls.saturating_add(1);
                continue;
            }
            _ => continue,
        };
        let inherited = text(entry, "sourceThreadId").is_some_and(|source| source != thread_id);
        let at_ms = ["createdAt", "startedAt", "completedAt", "updatedAt"]
            .iter()
            .find_map(|field| time(item, field))
            .unwrap_or_default();
        messages.push(Message {
            id: owned(item, "messageId")
                .or_else(|| owned(item, "id"))
                .unwrap_or_default(),
            role,
            at_ms,
            text: owned(item, "text").unwrap_or_default(),
            inherited,
            tool_calls: std::mem::take(&mut tool_calls),
            attachments: attachment_names(item),
        });
    }
    Ok(Transcript {
        thread_id,
        title: owned(value, "title").unwrap_or_default(),
        messages,
        last_id,
        next: None,
    })
}
