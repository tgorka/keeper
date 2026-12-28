//! The wire's fields keeper reads (protocol note §6, CO/AD-6), mapped to the
//! port's types. Everything else is ignored; missing, null and a value of
//! another type are alike. A row without an id is skipped, not refused.

use chrono::{DateTime, SecondsFormat, Utc};
use keeper_ports::companion::{
    Archived, CompanionError, Cursor, FinishedRun, LinkState, Message, Page, Pending,
    PendingApproval, ProjectRecord, Role, RunPhase, ServerLink, Snapshot, ThreadDelta, ThreadGroup,
    ThreadItem, ThreadRecord, ThreadSnapshot, ToolCallRecord, ToolCallStatus, Transcript,
    WorkflowAskKindRecord, WorkflowQuestionChoiceRecord, WorkflowQuestionLinkRecord,
    WorkflowQuestionRecord, WorkflowRunRecord, WorkflowRunStepRecord, WorkflowSummaryRecord,
    WorkflowsSnapshot, THREAD_ID_MAX,
};
use serde_json::{json, Value};

use crate::{discover, limits};

/// The most rows of one page of older settled conversations.
pub(crate) const OLDER_MAX: u32 = 50;

/// The statuses of a run that goes on (protocol note §6).
const ACTIVE: [&str; 5] = ["preparing", "queued", "starting", "running", "waiting"];

/// The transcript items that are a tool call (protocol note §8 and T3 0.1.17).
const TOOL_CALLS: [&str; 7] = [
    "command_execution",
    "file_change",
    "file_search",
    "mcp_tool_call",
    "dynamic_tool",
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

pub(crate) fn text<'a>(value: &'a Value, field: &str) -> Option<&'a str> {
    value.get(field).and_then(Value::as_str)
}

fn owned(value: &Value, field: &str) -> Option<String> {
    text(value, field).map(str::to_owned)
}

pub(crate) fn time(value: &Value, field: &str) -> Option<u64> {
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
    let request = value
        .get("pendingRuntimeRequest")
        .filter(|request| request.is_object());
    let pending = request.map(|request| match text(request, "kind") {
        Some("user_input") => Pending::Question,
        _ => Pending::Approval,
    });
    let request_id = request
        .and_then(|request| owned(request, "id"))
        .filter(|id| !id.is_empty());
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
        request_id,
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

/// What another machine calls something: no longer than a line of it is shown.
fn called(value: &Value, field: &str) -> String {
    text(value, field)
        .unwrap_or_default()
        .chars()
        .take(limits::LINKED_TEXT)
        .collect()
}

/// An id another machine names a thing by: none longer than an id may be, since
/// each is kept and copied with every page.
fn named_by(value: &Value, field: &str) -> Option<String> {
    owned(value, field).filter(|id| !id.is_empty() && id.chars().count() <= THREAD_ID_MAX)
}

fn next_page(value: &Value) -> Option<u64> {
    value.get("nextCursor").and_then(Value::as_u64)
}

/// `t3_environment_links`' answer: every machine linked in the server whose own
/// id is `here`. Its addresses, access and last error are not read.
pub(crate) fn links(
    value: &Value,
    here: &Option<String>,
) -> Result<Vec<ServerLink>, CompanionError> {
    if !value.get("links").is_some_and(Value::is_array) {
        return Err(CompanionError::Protocol);
    }
    Ok(rows(value, "links")
        .filter_map(|link| {
            // It becomes a segment of an address.
            let environment_id = owned(link, "environmentId")
                .filter(|id| discover::plain_id(id) && Some(id) != here.as_ref())?;
            let state = match text(link, "status") {
                Some("unreachable") => LinkState::Silent,
                Some("expired") => LinkState::Expired,
                // Also one keeper does not know: the machine's list says how it is.
                _ => LinkState::Answers,
            };
            Some(ServerLink {
                label: called(link, "label"),
                state,
                expires_at_ms: time(link, "expiresAt"),
                environment_id,
            })
        })
        .collect())
}

/// One row of `t3_thread_list`: only what a page of keeper's shows. It says that
/// a conversation waits for the person, and not for what.
fn linked_thread(value: &Value) -> Option<ThreadRecord> {
    let id = owned(value, "threadId").filter(|id| discover::thread_id(id))?;
    let status: String = text(value, "status")
        .unwrap_or_default()
        .chars()
        .take(limits::LINKED_STATUS)
        .collect();
    let updated_at_ms = time(value, "updatedAt").unwrap_or_default();
    let is = |field: &str| value.get(field).and_then(Value::as_bool) == Some(true);
    let subagent_of = (text(value, "relationshipToParent") == Some("subagent"))
        .then(|| named_by(value, "parentThreadId"))
        .flatten();
    let group = thread_group(value)
        .filter(|group| group.id.chars().count() <= THREAD_ID_MAX)
        .map(|group| ThreadGroup {
            name: group.name.chars().take(limits::LINKED_TEXT).collect(),
            ..group
        });
    Some(ThreadRecord {
        project_id: named_by(value, "projectId").unwrap_or_default(),
        title: called(value, "title"),
        active: ACTIVE.contains(&status.as_str()),
        pending: is("waitingForInput").then_some(Pending::Unsaid),
        settled: is("settled"),
        settled_at_ms: time(value, "settledAt"),
        snoozed_until_ms: time(value, "snoozedUntil"),
        // When it was pinned the row does not say, and no order either.
        pinned_at_ms: is("pinned").then_some(updated_at_ms),
        group,
        updated_at_ms,
        created_at_ms: time(value, "createdAt").unwrap_or_default(),
        model: Some(called(value, "model")).filter(|model| !model.is_empty()),
        subagent_of,
        id,
        status,
        ..ThreadRecord::default()
    })
}

/// A page of `t3_thread_list`, and the cursor of the next.
pub(crate) fn linked_threads(
    value: &Value,
) -> Result<(Vec<ThreadRecord>, Option<u64>), CompanionError> {
    if !value.get("threads").is_some_and(Value::is_array) {
        return Err(CompanionError::Protocol);
    }
    let threads = rows(value, "threads").filter_map(linked_thread).collect();
    Ok((threads, next_page(value)))
}

/// A page of `t3_project_list`, and the cursor of the next. Of a project's folder
/// its last name alone is kept: where it lies is that machine's.
pub(crate) fn linked_projects(
    value: &Value,
) -> Result<(Vec<ProjectRecord>, Option<u64>), CompanionError> {
    if !value.get("projects").is_some_and(Value::is_array) {
        return Err(CompanionError::Protocol);
    }
    let projects = rows(value, "projects")
        .filter_map(|row| {
            named_by(row, "id")?;
            let project = project(row)?;
            let folder = project.workspace_root.as_deref().and_then(|root| {
                root.split(['/', '\\'])
                    .rfind(|name| !name.is_empty())
                    .map(|name| name.chars().take(limits::LINKED_TEXT).collect())
            });
            Some(ProjectRecord {
                title: called(row, "title"),
                workspace_root: folder,
                ..project
            })
        })
        .collect();
    Ok((projects, next_page(value)))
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
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) fn transcript(value: &Value) -> Result<Transcript, CompanionError> {
    let thread_id = owned(value, "threadId")
        .filter(|id| !id.is_empty())
        .ok_or(CompanionError::Protocol)?;
    transcript_for(&thread_id, value)
}

/// Decode a transcript response and enforce that its enclosing envelope
/// `threadId` matches `expected_thread_id` (non-empty) before checking each
/// message wrapper's direct-user provenance (Story 3.4).
pub(crate) fn transcript_for(
    expected_thread_id: &str,
    value: &Value,
) -> Result<Transcript, CompanionError> {
    if expected_thread_id.is_empty() {
        return Err(CompanionError::Protocol);
    }
    let thread_id = owned(value, "threadId")
        .filter(|id| !id.is_empty())
        .ok_or(CompanionError::Protocol)?;
    if thread_id != expected_thread_id {
        return Err(CompanionError::Protocol);
    }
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
        let about_subject = if !inherited {
            match crate::neighbours::direct_user_message(expected_thread_id, &thread_id, entry) {
                crate::neighbours::DirectUserMessage::Text { text: msg_text, .. } => {
                    crate::subject::parse_about_subject(msg_text)
                }
                crate::neighbours::DirectUserMessage::OmittedOrMissingText
                | crate::neighbours::DirectUserMessage::NotYetCompleted { .. }
                | crate::neighbours::DirectUserMessage::NotDirectUser => None,
            }
        } else {
            None
        };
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
            about_subject,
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

/// Map T3's run/thread status spelling to [`RunPhase`].
pub(crate) fn run_phase(status: Option<&str>, has_pending: bool) -> RunPhase {
    if has_pending {
        return RunPhase::Waiting;
    }
    match status {
        Some("preparing" | "queued" | "starting" | "running") => RunPhase::Running,
        Some("waiting") => RunPhase::Waiting,
        Some("completed") => RunPhase::Completed,
        Some("interrupted" | "cancelled" | "rolled_back") => RunPhase::Interrupted,
        Some("failed") => RunPhase::Failed,
        _ => RunPhase::Idle,
    }
}

fn tool_status(status: Option<&str>) -> ToolCallStatus {
    match status {
        Some("running" | "waiting") => ToolCallStatus::Running,
        Some("completed") => ToolCallStatus::Completed,
        Some("failed") => ToolCallStatus::Failed,
        Some("cancelled" | "interrupted") => ToolCallStatus::Cancelled,
        _ => ToolCallStatus::Pending,
    }
}

pub(crate) fn item_time(item: &Value) -> u64 {
    ["createdAt", "startedAt", "completedAt", "updatedAt"]
        .iter()
        .find_map(|field| time(item, field))
        .unwrap_or_default()
}

/// Decode one tool-call turn item into a [`ToolCallRecord`].
fn tool_call(item: &Value, kind: &str) -> Option<ToolCallRecord> {
    let id = owned(item, "id").filter(|id| !id.is_empty())?;
    if id.contains(PREPARATION) {
        return None;
    }
    let name = match kind {
        "dynamic_tool" | "dynamic_tool_call" | "mcp_tool_call" => owned(item, "toolName")
            .or_else(|| owned(item, "name"))
            .unwrap_or_else(|| kind.to_owned()),
        other => other.to_owned(),
    };
    let title = owned(item, "title")
        .filter(|s| !s.trim().is_empty())
        .or_else(|| match kind {
            "command_execution" => owned(item, "description")
                .filter(|s| !s.trim().is_empty())
                .or_else(|| owned(item, "input").filter(|s| !s.trim().is_empty())),
            "file_change" => owned(item, "fileName").filter(|s| !s.trim().is_empty()),
            "file_search" => owned(item, "pattern").filter(|s| !s.trim().is_empty()),
            "web_search" => rows(item, "patterns")
                .filter_map(Value::as_str)
                .next()
                .map(str::to_owned),
            _ => None,
        });
    Some(ToolCallRecord {
        id,
        name,
        title,
        status: tool_status(text(item, "status")),
        at_ms: item_time(item),
    })
}

/// Decode a waiting `approval_request` or `user_input_request` turn item.
fn pending_approval_from_item(item: &Value, kind: &str) -> Option<PendingApproval> {
    if text(item, "status") != Some("waiting") {
        return None;
    }
    let request_id = owned(item, "requestId")
        .or_else(|| owned(item, "id"))
        .filter(|id| !id.is_empty())?;
    let at_ms = item_time(item);
    match kind {
        "approval_request" => Some(PendingApproval {
            request_id,
            kind: Pending::Approval,
            label: owned(item, "appName").or_else(|| owned(item, "requestKind")),
            prompt: owned(item, "prompt").or_else(|| owned(item, "reason")),
            at_ms,
        }),
        "user_input_request" => {
            let prompt = rows(item, "questions").find_map(|q| {
                owned(q, "question")
                    .or_else(|| owned(q, "header"))
                    .or_else(|| owned(q, "prompt"))
            });
            Some(PendingApproval {
                request_id,
                kind: Pending::Question,
                label: None,
                prompt,
                at_ms,
            })
        }
        _ => None,
    }
}

/// Decode a `runtimeRequests` entry or `runtime-request.updated` payload when pending.
fn pending_approval_from_request(request: &Value) -> Option<PendingApproval> {
    if let Some(status) = text(request, "status") {
        if status != "pending" && status != "waiting" {
            return None;
        }
    }
    let request_id = owned(request, "id")
        .or_else(|| owned(request, "requestId"))
        .filter(|id| !id.is_empty())?;
    let kind = match text(request, "kind") {
        Some("user_input") => Pending::Question,
        _ => Pending::Approval,
    };
    let label = owned(request, "appName")
        .or_else(|| owned(request, "requestKind"))
        .or_else(|| owned(request, "kind"));
    let prompt = owned(request, "prompt")
        .or_else(|| owned(request, "reason"))
        .or_else(|| owned(request, "title"));
    Some(PendingApproval {
        request_id,
        kind,
        label,
        prompt,
        at_ms: item_time(request),
    })
}

/// The ids of what waits for the person in a thread's projection, as its row
/// names one of them: the requests that are pending, and the cards that ask for
/// a secret or a link, which are turn items.
fn waiting(projection: &Value) -> Vec<String> {
    let requests = rows(projection, "runtimeRequests")
        .filter(|request| text(request, "status") == Some("pending"));
    let shown = rows(projection, "visibleTurnItems").filter_map(|entry| entry.get("item"));
    let cards = shown.chain(rows(projection, "turnItems")).filter(|item| {
        text(item, "status") == Some("waiting")
            && matches!(text(item, "type"), Some("secret_request" | "link_request"))
    });
    let mut ids: Vec<String> = requests
        .chain(cards)
        .filter_map(|one| owned(one, "id"))
        .filter(|id| !id.is_empty())
        .collect();
    ids.sort();
    ids.dedup();
    ids
}

/// Decode a single turn item into a [`ThreadItem`], ignoring unknown kinds (CO/AD-6).
fn thread_item(item: &Value, inherited: bool) -> Option<ThreadItem> {
    let kind = text(item, "type")?;
    match kind {
        "user_message" => Some(ThreadItem::Message {
            id: owned(item, "messageId")
                .or_else(|| owned(item, "id"))
                .unwrap_or_default(),
            role: Role::Person,
            text: owned(item, "text").unwrap_or_default(),
            streaming: false,
            at_ms: item_time(item),
            inherited,
            attachments: attachment_names(item),
        }),
        "assistant_message" => Some(ThreadItem::Message {
            id: owned(item, "messageId")
                .or_else(|| owned(item, "id"))
                .unwrap_or_default(),
            role: Role::Model,
            text: owned(item, "text").unwrap_or_default(),
            streaming: item
                .get("streaming")
                .and_then(Value::as_bool)
                .unwrap_or_else(|| text(item, "status") == Some("running")),
            at_ms: item_time(item),
            inherited,
            attachments: attachment_names(item),
        }),
        "approval_request" | "user_input_request" => {
            pending_approval_from_item(item, kind).map(ThreadItem::PendingApproval)
        }
        "error" => {
            let message = item
                .get("failure")
                .and_then(|f| owned(f, "message"))
                .or_else(|| owned(item, "message"))
                .unwrap_or_default();
            if message.is_empty() {
                return None;
            }
            Some(ThreadItem::Error {
                id: owned(item, "id").unwrap_or_default(),
                message,
                at_ms: item_time(item),
            })
        }
        _ if TOOL_CALLS.contains(&kind) => tool_call(item, kind).map(ThreadItem::ToolCall),
        _ => None,
    }
}

/// Decode an `orchestration.subscribeThread` `snapshot` frame into a [`ThreadSnapshot`].
pub(crate) fn thread_snapshot(
    fallback_thread_id: &str,
    frame: &Value,
) -> Result<ThreadSnapshot, CompanionError> {
    let seq = sequence(frame, "snapshotSequence")?;
    let projection = frame.get("projection").ok_or(CompanionError::Protocol)?;
    let thread_obj = projection.get("thread").unwrap_or(&Value::Null);
    let thread_id = owned(thread_obj, "id")
        .filter(|id| !id.is_empty())
        .unwrap_or_else(|| fallback_thread_id.to_owned());
    let title = owned(thread_obj, "title").unwrap_or_default();

    let mut items = Vec::new();
    let mut pending: Option<PendingApproval> = None;

    let visible: Vec<&Value> = rows(projection, "visibleTurnItems").collect();
    if !visible.is_empty() {
        let mut sorted = visible;
        sorted.sort_by_key(|entry| {
            entry
                .get("position")
                .and_then(Value::as_u64)
                .unwrap_or(u64::MAX)
        });
        for entry in sorted {
            let item = entry.get("item").unwrap_or(&Value::Null);
            let inherited = text(entry, "sourceThreadId").is_some_and(|source| source != thread_id);
            if let Some(decoded) = thread_item(item, inherited) {
                if let ThreadItem::PendingApproval(ref approval) = decoded {
                    pending = Some(approval.clone());
                }
                items.push(decoded);
            }
        }
    } else {
        let raw_items: Vec<&Value> = rows(projection, "turnItems").collect();
        if !raw_items.is_empty() {
            let mut sorted = raw_items;
            sorted.sort_by_key(|item| {
                item.get("ordinal")
                    .and_then(Value::as_u64)
                    .unwrap_or(u64::MAX)
            });
            for item in sorted {
                if let Some(decoded) = thread_item(item, false) {
                    if let ThreadItem::PendingApproval(ref approval) = decoded {
                        pending = Some(approval.clone());
                    }
                    items.push(decoded);
                }
            }
        } else {
            for msg in rows(projection, "messages") {
                let role = match text(msg, "role") {
                    Some("user") => Role::Person,
                    Some("assistant") => Role::Model,
                    _ => continue,
                };
                items.push(ThreadItem::Message {
                    id: owned(msg, "id").unwrap_or_default(),
                    role,
                    text: owned(msg, "text").unwrap_or_default(),
                    streaming: msg
                        .get("streaming")
                        .and_then(Value::as_bool)
                        .unwrap_or(false),
                    at_ms: item_time(msg),
                    inherited: false,
                    attachments: attachment_names(msg),
                });
            }
        }
    }

    if pending.is_none() {
        pending = rows(projection, "runtimeRequests")
            .filter_map(pending_approval_from_request)
            .last()
            .or_else(|| {
                thread_obj
                    .get("pendingRuntimeRequest")
                    .filter(|req| req.is_object())
                    .and_then(pending_approval_from_request)
            });
    }

    let latest_run = rows(projection, "runs").max_by_key(|run| {
        run.get("ordinal")
            .and_then(Value::as_u64)
            .unwrap_or_default()
    });
    let run_id = owned(thread_obj, "activeRunId")
        .or_else(|| owned(thread_obj, "latestRunId"))
        .or_else(|| latest_run.and_then(|run| owned(run, "id")));
    let raw_status = latest_run
        .and_then(|run| text(run, "status"))
        .or_else(|| text(thread_obj, "status"));
    let last_error = owned(thread_obj, "lastError");

    Ok(ThreadSnapshot {
        thread_id,
        title,
        sequence: seq,
        run_id,
        run_phase: run_phase(raw_status, pending.is_some()),
        last_error,
        pending,
        waiting: waiting(projection),
        items,
    })
}

/// Decode one live item from `orchestration.subscribeThread` into a [`ThreadDelta`].
pub(crate) fn thread_delta(item: &Value) -> Option<(u64, ThreadDelta)> {
    let seq = item.get("sequence").and_then(Value::as_u64)?;
    match text(item, "kind") {
        Some("text-delta") => {
            if text(item, "target") != Some("message") {
                return None;
            }
            let message_id = owned(item, "id").filter(|id| !id.is_empty())?;
            let offset = item
                .get("offset")
                .and_then(Value::as_u64)
                .and_then(|v| usize::try_from(v).ok())
                .unwrap_or(0);
            let chunk = owned(item, "chunk").unwrap_or_default();
            let done = item.get("done").and_then(Value::as_bool).unwrap_or(false);
            Some((
                seq,
                ThreadDelta::TextDelta {
                    message_id,
                    offset,
                    chunk,
                    done,
                },
            ))
        }
        Some("event") => {
            let event = item.get("event")?;
            let payload = event.get("payload")?;
            match text(event, "type") {
                Some("run.updated") => {
                    let run_id = owned(payload, "id").unwrap_or_default();
                    let status = text(payload, "status");
                    let error = payload
                        .get("error")
                        .and_then(Value::as_str)
                        .map(str::to_owned)
                        .or_else(|| payload.get("failure").and_then(|f| owned(f, "message")));
                    Some((
                        seq,
                        ThreadDelta::RunState {
                            run_id,
                            phase: run_phase(status, false),
                            error,
                        },
                    ))
                }
                Some("turn-item.updated") => {
                    let kind = text(payload, "type")?;
                    match kind {
                        "user_message" => Some((
                            seq,
                            ThreadDelta::MessageUpdated {
                                id: owned(payload, "messageId")
                                    .or_else(|| owned(payload, "id"))
                                    .unwrap_or_default(),
                                role: Role::Person,
                                text: owned(payload, "text").unwrap_or_default(),
                                streaming: false,
                                at_ms: item_time(payload),
                            },
                        )),
                        "assistant_message" => Some((
                            seq,
                            ThreadDelta::MessageUpdated {
                                id: owned(payload, "messageId")
                                    .or_else(|| owned(payload, "id"))
                                    .unwrap_or_default(),
                                role: Role::Model,
                                text: owned(payload, "text").unwrap_or_default(),
                                streaming: payload
                                    .get("streaming")
                                    .and_then(Value::as_bool)
                                    .unwrap_or_else(|| text(payload, "status") == Some("running")),
                                at_ms: item_time(payload),
                            },
                        )),
                        "approval_request" | "user_input_request" => Some((
                            seq,
                            ThreadDelta::PendingApproval(pending_approval_from_item(payload, kind)),
                        )),
                        "error" => {
                            let message = payload
                                .get("failure")
                                .and_then(|f| owned(f, "message"))
                                .or_else(|| owned(payload, "message"))
                                .unwrap_or_default();
                            if message.is_empty() {
                                return None;
                            }
                            Some((
                                seq,
                                ThreadDelta::Error {
                                    id: owned(payload, "id").unwrap_or_default(),
                                    message,
                                    at_ms: item_time(payload),
                                },
                            ))
                        }
                        _ if TOOL_CALLS.contains(&kind) => tool_call(payload, kind)
                            .map(|tc| (seq, ThreadDelta::ToolCallUpdated(tc))),
                        _ => None,
                    }
                }
                Some("runtime-request.updated") => Some((
                    seq,
                    ThreadDelta::PendingApproval(pending_approval_from_request(payload)),
                )),
                _ => None,
            }
        }
        _ => None,
    }
}

fn is_http_or_https(url: &str) -> bool {
    let trimmed = url.trim();
    !trimmed.is_empty()
        && trimmed == url
        && !trimmed
            .chars()
            .any(|c| (c as u32) < 0x20 || (c as u32) == 0x7f)
        && (trimmed.starts_with("https://") || trimmed.starts_with("http://"))
}

fn u32_field(value: &Value, field: &str) -> u32 {
    value
        .get(field)
        .and_then(Value::as_u64)
        .and_then(|v| u32::try_from(v).ok())
        .unwrap_or(0)
}

fn workflow_summary(value: &Value) -> Option<WorkflowSummaryRecord> {
    let name = owned(value, "name").filter(|n| !n.trim().is_empty())?;
    let version = u32_field(value, "version");
    let triggers = rows(value, "triggers")
        .filter_map(Value::as_str)
        .map(str::trim)
        .filter(|t| !t.is_empty())
        .map(str::to_owned)
        .collect();
    let asks = rows(value, "asks")
        .filter_map(|ask| {
            let kind = owned(ask, "kind").filter(|s| !s.trim().is_empty())?;
            let label = owned(ask, "label").filter(|s| !s.trim().is_empty())?;
            Some(WorkflowAskKindRecord { kind, label })
        })
        .collect();
    Some(WorkflowSummaryRecord {
        name,
        version,
        triggers,
        asks,
    })
}

fn result_preview(value: Option<&Value>) -> Option<String> {
    let raw = value?;
    match raw {
        Value::Null => None,
        Value::String(s) => {
            let trimmed = s.trim();
            (!trimmed.is_empty()).then(|| trimmed.to_owned())
        }
        Value::Object(map) => map
            .get("summary")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .or_else(|| Some(raw.to_string())),
        other => Some(other.to_string()),
    }
}

fn workflow_run(value: &Value) -> Option<WorkflowRunRecord> {
    let run_id = owned(value, "runId").filter(|id| !id.trim().is_empty())?;
    let workflow = owned(value, "workflow").unwrap_or_default();
    let version = u32_field(value, "version");
    let title = owned(value, "title").unwrap_or_default();
    let status = owned(value, "status").unwrap_or_default();
    let detail = owned(value, "detail").filter(|s| !s.trim().is_empty());
    let pauses = u32_field(value, "pauses");
    let retired = value
        .get("retired")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let resumes_at_ms = time(value, "resumesAt");
    let parent_run_id = owned(value, "parentRunId").filter(|s| !s.trim().is_empty());
    let tags = rows(value, "tags")
        .filter_map(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect();
    let progress = value.get("progress");
    let done_steps = progress.map_or(0, |p| u32_field(p, "done"));
    let failed_steps = progress.map_or(0, |p| u32_field(p, "failed"));
    let current_step = progress
        .and_then(|p| p.get("step"))
        .filter(|s| s.is_object())
        .and_then(|step| {
            let name = owned(step, "name").filter(|s| !s.trim().is_empty())?;
            let kind = owned(step, "kind").unwrap_or_default();
            let status = owned(step, "status").unwrap_or_default();
            let started_at_ms = time(step, "startedAt");
            Some(WorkflowRunStepRecord {
                name,
                kind,
                status,
                started_at_ms,
            })
        });
    Some(WorkflowRunRecord {
        run_id,
        workflow,
        version,
        title,
        status,
        detail,
        result_preview: result_preview(value.get("result")),
        pauses,
        retired,
        resumes_at_ms,
        parent_run_id,
        tags,
        done_steps,
        failed_steps,
        current_step,
        started_at_ms: time(value, "startedAt").unwrap_or_default(),
        updated_at_ms: time(value, "updatedAt").unwrap_or_default(),
        ended_at_ms: time(value, "endedAt"),
    })
}

fn workflow_question(value: &Value) -> Option<WorkflowQuestionRecord> {
    let run_id = owned(value, "runId").filter(|id| !id.trim().is_empty())?;
    let name = owned(value, "name").filter(|n| !n.trim().is_empty())?;
    let kind = owned(value, "kind").filter(|s| !s.trim().is_empty());
    let request = value.get("request").unwrap_or(&Value::Null);
    let title = owned(request, "title")
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| name.clone());
    let details: Vec<&Value> = rows(request, "choiceDetails").collect();
    let choices = rows(request, "choices")
        .filter_map(|choice| match choice {
            Value::String(val) => {
                let detail = details
                    .iter()
                    .copied()
                    .find(|d| text(d, "value") == Some(val.as_str()));
                Some(WorkflowQuestionChoiceRecord {
                    value: val.clone(),
                    description: detail
                        .and_then(|d| owned(d, "description"))
                        .filter(|s| !s.trim().is_empty()),
                    require_reason: detail
                        .and_then(|d| d.get("requireReason"))
                        .and_then(Value::as_bool)
                        .unwrap_or(false),
                })
            }
            Value::Object(_) => {
                let val = owned(choice, "value").filter(|s| !s.is_empty())?;
                Some(WorkflowQuestionChoiceRecord {
                    value: val,
                    description: owned(choice, "description").filter(|s| !s.trim().is_empty()),
                    require_reason: choice
                        .get("requireReason")
                        .and_then(Value::as_bool)
                        .unwrap_or(false),
                })
            }
            _ => None,
        })
        .collect();
    let body = request
        .get("data")
        .and_then(|d| owned(d, "body"))
        .filter(|s| !s.trim().is_empty());
    let links = rows(request, "links")
        .filter_map(|link| {
            let label = owned(link, "label").filter(|s| !s.trim().is_empty())?;
            let url = owned(link, "url").filter(|u| is_http_or_https(u))?;
            Some(WorkflowQuestionLinkRecord { label, url })
        })
        .collect();
    let thread = value.get("thread").filter(|t| t.is_object());
    let thread_id = thread
        .and_then(|t| owned(t, "threadId"))
        .filter(|s| !s.trim().is_empty());
    let thread_environment_id = thread
        .and_then(|t| owned(t, "environmentId"))
        .filter(|s| !s.trim().is_empty());
    Some(WorkflowQuestionRecord {
        run_id,
        name,
        kind,
        title,
        choices,
        body,
        links,
        asked_at_ms: time(value, "askedAt").unwrap_or_default(),
        thread_id,
        thread_environment_id,
    })
}

/// Decode a `WorkflowRunsSnapshot` frame from `workflows.subscribe`.
pub(crate) fn workflows_snapshot(
    environment_id: String,
    value: &Value,
) -> Result<WorkflowsSnapshot, CompanionError> {
    if !value.is_object() {
        return Err(CompanionError::Protocol);
    }
    let workflows = rows(value, "workflows")
        .filter_map(workflow_summary)
        .collect();
    let runs = rows(value, "runs").filter_map(workflow_run).collect();
    let questions = rows(value, "questions")
        .filter_map(workflow_question)
        .collect();
    let definition_problem = value
        .get("definition")
        .and_then(|d| owned(d, "problem"))
        .filter(|s| !s.trim().is_empty());
    let unlisted = value.get("unlisted");
    let unlisted_runs = unlisted.map_or(0, |u| u32_field(u, "runs"));
    let unlisted_questions = unlisted.map_or(0, |u| u32_field(u, "questions"));
    Ok(WorkflowsSnapshot {
        environment_id,
        workflows,
        runs,
        questions,
        definition_problem,
        unlisted_runs,
        unlisted_questions,
    })
}

/// Apply an incremental `WorkflowRunsChange` (`_tag: "changed"`) onto `snapshot`.
pub(crate) fn apply_workflows_change(snapshot: &mut WorkflowsSnapshot, change: &Value) {
    let removed: std::collections::HashSet<&str> =
        rows(change, "removed").filter_map(Value::as_str).collect();
    let fresh_runs: Vec<WorkflowRunRecord> =
        rows(change, "runs").filter_map(workflow_run).collect();
    let fresh_run_ids: std::collections::HashSet<&str> =
        fresh_runs.iter().map(|r| r.run_id.as_str()).collect();
    snapshot.runs.retain(|r| {
        !removed.contains(r.run_id.as_str()) && !fresh_run_ids.contains(r.run_id.as_str())
    });
    snapshot.runs.extend(fresh_runs);
    snapshot
        .runs
        .sort_by_key(|a| std::cmp::Reverse(a.started_at_ms));

    let closed: std::collections::HashSet<(&str, &str)> = rows(change, "closed")
        .filter_map(|c| Some((text(c, "runId")?, text(c, "name")?)))
        .collect();
    let fresh_questions: Vec<WorkflowQuestionRecord> = rows(change, "questions")
        .filter_map(workflow_question)
        .collect();
    let fresh_q_keys: std::collections::HashSet<(&str, &str)> = fresh_questions
        .iter()
        .map(|q| (q.run_id.as_str(), q.name.as_str()))
        .collect();
    snapshot.questions.retain(|q| {
        let key = (q.run_id.as_str(), q.name.as_str());
        !closed.contains(&key) && !fresh_q_keys.contains(&key)
    });
    snapshot.questions.extend(fresh_questions);
    snapshot.questions.sort_by(|a, b| {
        a.asked_at_ms
            .cmp(&b.asked_at_ms)
            .then_with(|| a.run_id.cmp(&b.run_id))
            .then_with(|| a.name.cmp(&b.name))
    });

    if let Some(unlisted) = change.get("unlisted") {
        snapshot.unlisted_runs = u32_field(unlisted, "runs");
        snapshot.unlisted_questions = u32_field(unlisted, "questions");
    } else {
        snapshot.unlisted_runs = 0;
        snapshot.unlisted_questions = 0;
    }
}
