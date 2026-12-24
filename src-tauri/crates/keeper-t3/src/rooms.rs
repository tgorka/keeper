//! Protocol 2 operations for room-agent threads (CV/AD-11, epic-rooms story 6.4,
//! C6-REQ-10, C6-REQ-11, C6-REQ-12).
//!
//! Every room-agent conversation runs as one local T3 thread inside a dedicated
//! project whose folder holds no repository, strictly in `approval-required`
//! mode, on a T3 server with no active links to laptops. All message text travels
//! over T3's authenticated loopback WebSocket (`orchestration.dispatchCommand`),
//! never in process arguments.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use keeper_ports::companion::{
    Clock, CompanionError, GrantState, SecretError, Secrets, ServerFacts,
};
use serde_json::{json, Value};

use crate::{discover, refused, T3Server};

/// The only runtime mode a room-agent thread is permitted to run in (C6-REQ-11).
pub const ROOM_RUNTIME_MODE: &str = "approval-required";
/// The interaction mode a room-agent thread starts in.
pub const ROOM_INTERACTION_MODE: &str = "default";

/// Active T3 run statuses (T3 v0.1.17 `OrchestrationV2RunStatus`).
const ACTIVE_RUN_STATUSES: &[&str] = &["preparing", "queued", "starting", "running", "waiting"];

/// Model selection sent on `thread.create` (T3 v0.1.17 `ModelSelection`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelSelectionSpec {
    pub instance_id: String,
    pub model: String,
}

/// The dedicated T3 project that holds room-agent threads.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RoomProject {
    pub id: String,
    pub title: String,
    pub workspace_root: String,
}

/// One run recorded on a room thread.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RoomThreadRun {
    pub id: String,
    pub ordinal: u64,
    pub status: String,
    pub error: Option<String>,
}

/// One conversation message recorded on a room thread.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RoomThreadMessage {
    pub id: String,
    pub role: String,
    pub text: String,
    pub run_id: Option<String>,
}

/// Read-back state of one T3 thread for fencing and turn completion checks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RoomThreadState {
    pub id: String,
    pub project_id: String,
    pub runtime_mode: String,
    pub interaction_mode: String,
    pub branch: Option<String>,
    pub worktree_path: Option<String>,
    pub has_link_origin: bool,
    pub has_handoff: bool,
    pub archived: bool,
    pub deleted: bool,
    pub active_run_id: Option<String>,
    pub latest_run: Option<RoomThreadRun>,
    pub runs: Vec<RoomThreadRun>,
    /// True when T3 holds any pending runtime request (approval, permission,
    /// user input, etc.). Deliberately carries no details so a bridge can never
    /// leak what the agent asked its owner to approve.
    pub has_pending_approval: bool,
    pub messages: Vec<RoomThreadMessage>,
}

impl RoomThreadState {
    /// Find the assistant reply text produced by `run_id`, or if `run_id` is
    /// absent, the last non-empty assistant message after `user_message_id`.
    #[must_use]
    pub fn assistant_reply_for(&self, run_id: Option<&str>, user_message_id: &str) -> Option<&str> {
        if let Some(rid) = run_id {
            if let Some(found) = self.messages.iter().rev().find(|m| {
                m.role == "assistant"
                    && m.run_id.as_deref() == Some(rid)
                    && !m.text.trim().is_empty()
            }) {
                return Some(found.text.as_str());
            }
        }
        let user_pos = self.messages.iter().position(|m| m.id == user_message_id)?;
        self.messages
            .get(user_pos + 1..)?
            .iter()
            .rev()
            .find(|m| m.role == "assistant" && !m.text.trim().is_empty())
            .map(|m| m.text.as_str())
    }

    /// Find the run created by dispatching `user_message_id`, if any.
    #[must_use]
    pub fn run_for_user_message(&self, user_message_id: &str) -> Option<&RoomThreadRun> {
        let run_id = self
            .messages
            .iter()
            .find(|m| m.id == user_message_id)
            .and_then(|m| m.run_id.as_deref())?;
        self.runs.iter().find(|r| r.id == run_id)
    }

    /// Whether `user_message_id` is already present in this thread's history.
    #[must_use]
    pub fn has_user_message(&self, user_message_id: &str) -> bool {
        self.messages.iter().any(|m| m.id == user_message_id)
    }
}

/// System wall-clock implementation of [`Clock`] for headless runners.
#[derive(Clone, Copy, Debug, Default)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now_ms(&self) -> u64 {
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .ok()
            .and_then(|d| u64::try_from(d.as_millis()).ok())
            .unwrap_or(0)
    }
}

/// File-backed [`Secrets`] store (`0600`) for headless processes (like
/// `keeper-cli rooms bridge`) that run without a desktop keyring.
pub struct FileSecrets {
    path: PathBuf,
    guard: Mutex<()>,
}

impl FileSecrets {
    #[must_use]
    pub fn new(path: PathBuf) -> Self {
        Self {
            path,
            guard: Mutex::new(()),
        }
    }

    fn read_map(&self) -> Result<BTreeMap<String, String>, SecretError> {
        match std::fs::read(&self.path) {
            Ok(bytes) => serde_json::from_slice(&bytes)
                .map_err(|_| SecretError("invalid secret store".into())),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(BTreeMap::new()),
            Err(_) => Err(SecretError("could not read secret store".into())),
        }
    }

    fn write_map(&self, map: &BTreeMap<String, String>) -> Result<(), SecretError> {
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|_| SecretError("could not create secret store folder".into()))?;
        }
        let bytes = serde_json::to_vec(map)
            .map_err(|_| SecretError("could not encode secret store".into()))?;
        let tmp = self.path.with_extension(format!(
            "tmp.{}.{}",
            std::process::id(),
            SystemClock.now_ms()
        ));
        std::fs::write(&tmp, bytes)
            .map_err(|_| SecretError("could not write secret store".into()))?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            let _ = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600));
        }
        std::fs::rename(&tmp, &self.path)
            .map_err(|_| SecretError("could not replace secret store".into()))
    }
}

impl Secrets for FileSecrets {
    fn get(&self, key: &str) -> Result<Option<String>, SecretError> {
        let _lock = self.guard.lock().unwrap_or_else(PoisonError::into_inner);
        let map = self.read_map()?;
        Ok(map.get(key).cloned())
    }

    fn set(&self, key: &str, value: &str) -> Result<(), SecretError> {
        let _lock = self.guard.lock().unwrap_or_else(PoisonError::into_inner);
        let mut map = self.read_map()?;
        map.insert(key.to_owned(), value.to_owned());
        self.write_map(&map)
    }

    fn delete(&self, key: &str) -> Result<(), SecretError> {
        let _lock = self.guard.lock().unwrap_or_else(PoisonError::into_inner);
        let mut map = self.read_map()?;
        if map.remove(key).is_some() {
            self.write_map(&map)?;
        }
        Ok(())
    }
}

/// Verify that `dir` is an existing directory that is neither a git repository
/// nor nested inside one, and return its canonical path.
pub fn verify_empty_rooms_dir(dir: &Path) -> Result<PathBuf, CompanionError> {
    let meta = std::fs::metadata(dir)
        .map_err(|_| refused("rooms project folder does not exist or cannot be read"))?;
    if !meta.is_dir() {
        return Err(refused("rooms project path is not a directory"));
    }
    let canonical = std::fs::canonicalize(dir)
        .map_err(|_| refused("rooms project folder could not be resolved"))?;
    if canonical.join(".git").exists() {
        return Err(refused("rooms project folder must not be a git repository"));
    }
    for ancestor in canonical.ancestors().skip(1) {
        if ancestor.join(".git").exists() {
            return Err(refused(
                "rooms project folder must not lie inside a git repository",
            ));
        }
    }
    Ok(canonical)
}

/// Verify every fencing invariant on a room thread read back from T3
/// (C6-REQ-11). A thread that fails any check must never be spoken to.
pub fn verify_room_thread_fence(
    state: &RoomThreadState,
    expected_project_id: &str,
) -> Result<(), CompanionError> {
    if state.deleted {
        return Err(refused("room thread was deleted in T3"));
    }
    if state.archived {
        return Err(refused("room thread was archived in T3"));
    }
    if state.project_id != expected_project_id {
        return Err(refused(
            "room thread belongs to another T3 project; refusing to speak to it",
        ));
    }
    if state.runtime_mode != ROOM_RUNTIME_MODE {
        return Err(refused(
            "room thread is not in approval-required mode; refusing to speak to it",
        ));
    }
    if state.has_link_origin {
        return Err(refused(
            "room thread carries a peer link origin; refusing to speak to it",
        ));
    }
    if state.has_handoff {
        return Err(refused(
            "room thread has a handoff to another machine; refusing to speak to it",
        ));
    }
    if state.branch.is_some() || state.worktree_path.is_some() {
        return Err(refused(
            "room thread is attached to a git branch or worktree; refusing to speak to it",
        ));
    }
    Ok(())
}

impl T3Server {
    /// Construct a [`T3Server`] with a custom per-request timeout.
    #[must_use]
    pub fn with_request_timeout(config: crate::Config, request_timeout: Duration) -> Self {
        let timing = crate::Timing {
            request: request_timeout,
            cli: request_timeout,
            ..crate::Timing::default()
        };
        Self::with(
            config,
            timing,
            crate::own_uid(),
            std::sync::Arc::new(crate::peer::System),
        )
    }

    /// Ensure this client holds an active, valid T3 session (`orchestration:read`
    /// and `orchestration:operate`), issuing one via `t3 auth session issue` if
    /// needed.
    pub async fn ensure_room_session(&self) -> Result<ServerFacts, CompanionError> {
        let found = self.speaking().await?;
        match self.check_grant().await? {
            GrantState::Valid { .. } => Ok(found.facts),
            GrantState::None | GrantState::Expired | GrantState::Revoked => {
                let _ = self.issue_grant().await?;
                Ok(found.facts)
            }
        }
    }

    /// Verify that the connected T3 server holds no active links to laptops or
    /// remote agent device hosts (C6-REQ-11, CV/AD-11).
    ///
    /// In T3 v0.1.17 peer links are server-wide (`PeerForwarding` forwards calls
    /// from any local thread unless `managedPolicy.limits.linkedEnvironments` is
    /// `false` or no peer links are paired). Refusing whenever any peer link is
    /// present without that policy lock guarantees a room thread can never reach
    /// a laptop.
    pub async fn verify_no_laptop_links(&self) -> Result<(), CompanionError> {
        let config = self.call("server.getConfig", json!({})).await?;
        let policy_disables_links = config
            .pointer("/managedPolicy/limits/linkedEnvironments")
            .and_then(Value::as_bool)
            == Some(false);

        let agent_device_access = config
            .pointer("/settings/enableAgentDeviceAccess")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let has_remote_device_host = config
            .pointer("/settings/deviceHosts")
            .and_then(Value::as_array)
            .is_some_and(|hosts| {
                hosts.iter().any(|h| {
                    h.get("kind")
                        .and_then(Value::as_str)
                        .is_some_and(|k| k != "local")
                })
            });
        if agent_device_access && has_remote_device_host {
            return Err(refused(
                "T3 has remote agent device access enabled; room threads must not run with links to another machine",
            ));
        }

        if !policy_disables_links {
            let names = self.call("peerLinks.names", json!({})).await?;
            let has_links = names
                .get("links")
                .and_then(Value::as_array)
                .is_some_and(|arr| !arr.is_empty());
            if has_links {
                return Err(refused(
                    "T3 has linked environments configured; room threads must not run with links to a laptop",
                ));
            }
        }
        Ok(())
    }

    /// Resolve the default model selection from T3's `server.getConfig` (or
    /// first enabled ready provider model).
    pub async fn resolve_default_model(&self) -> Result<ModelSelectionSpec, CompanionError> {
        let config = self.call("server.getConfig", json!({})).await?;
        if let Some(sel) = config
            .pointer("/settings/defaultModelSelection")
            .and_then(decode_model_selection)
        {
            return Ok(sel);
        }
        if let Some(providers) = config.get("providers").and_then(Value::as_array) {
            for provider in providers {
                let enabled = provider
                    .get("enabled")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                if !enabled {
                    continue;
                }
                let Some(instance_id) = provider
                    .get("instanceId")
                    .and_then(Value::as_str)
                    .filter(|s| !s.trim().is_empty())
                else {
                    continue;
                };
                if let Some(model) = provider
                    .get("models")
                    .and_then(Value::as_array)
                    .and_then(|models| {
                        models.iter().find_map(|m| {
                            m.get("slug")
                                .or_else(|| m.get("id"))
                                .and_then(Value::as_str)
                        })
                    })
                    .filter(|s| !s.trim().is_empty())
                {
                    return Ok(ModelSelectionSpec {
                        instance_id: instance_id.to_owned(),
                        model: model.to_owned(),
                    });
                }
            }
        }
        Err(refused(
            "T3 has no default model selection; configure model_selection in bridge.toml or defaultModelSelection in T3",
        ))
    }

    /// Find or create the dedicated T3 project for rooms at `workspace_root`,
    /// verifying that it has no repository identity and no tracked folders.
    pub async fn ensure_rooms_project(
        &self,
        workspace_root: &Path,
        title: &str,
    ) -> Result<RoomProject, CompanionError> {
        let canonical = verify_empty_rooms_dir(workspace_root)?;
        let canonical_str = canonical
            .to_str()
            .ok_or_else(|| refused("rooms project path is not valid UTF-8"))?;
        let raw_str = workspace_root.to_str().unwrap_or(canonical_str);

        let snapshot = self.read(&["api", "projects"], None).await?;
        if let Some(project) = find_active_project(&snapshot, canonical_str, raw_str)? {
            return Ok(project);
        }

        let project_id = format!("rooms-{}", uuid::Uuid::new_v4());
        let command_id = uuid::Uuid::new_v4().to_string();
        let _ = self
            .call(
                "projects.mutate",
                json!({
                    "type": "project.create",
                    "commandId": command_id,
                    "projectId": project_id,
                    "title": title,
                    "workspaceRoot": canonical_str,
                    "createWorkspaceRootIfMissing": false,
                }),
            )
            .await?;

        let refreshed = self.read(&["api", "projects"], None).await?;
        find_active_project(&refreshed, canonical_str, raw_str)?
            .ok_or_else(|| refused("T3 did not return the created rooms project"))
    }

    /// Read back a thread's full projection from `GET /api/orchestration/threads/<id>`.
    /// Returns `Ok(None)` when the thread does not exist (404 `thread_not_found`).
    pub async fn inspect_room_thread(
        &self,
        thread_id: &str,
    ) -> Result<Option<RoomThreadState>, CompanionError> {
        if !discover::thread_id(thread_id) {
            return Err(CompanionError::ThreadNotFound);
        }
        match self
            .read(&["api", "orchestration", "threads", thread_id], None)
            .await
        {
            Ok(value) => decode_thread_projection(thread_id, &value).map(Some),
            Err(CompanionError::ThreadNotFound) => Ok(None),
            Err(err) => Err(err),
        }
    }

    /// Create a room thread strictly in `approval-required` mode inside
    /// `project_id`, then read it back from T3 and verify every fencing rule.
    pub async fn create_room_thread(
        &self,
        project_id: &str,
        thread_id: &str,
        command_id: &str,
        title: &str,
        model: &ModelSelectionSpec,
    ) -> Result<RoomThreadState, CompanionError> {
        if !discover::thread_id(thread_id) {
            return Err(CompanionError::ThreadNotFound);
        }
        self.verify_no_laptop_links().await?;

        let payload = json!({
            "type": "thread.create",
            "commandId": command_id,
            "threadId": thread_id,
            "projectId": project_id,
            "title": title,
            "modelSelection": {
                "instanceId": model.instance_id,
                "model": model.model,
            },
            "runtimeMode": ROOM_RUNTIME_MODE,
            "interactionMode": ROOM_INTERACTION_MODE,
            "branch": null,
            "worktreePath": null,
            "createdBy": "user",
            "creationSource": "web",
        });
        self.dispatch_once(payload).await?;

        let state = self
            .inspect_room_thread(thread_id)
            .await?
            .ok_or_else(|| refused("created room thread could not be read back from T3"))?;
        verify_room_thread_fence(&state, project_id)?;
        Ok(state)
    }

    /// Re-verify laptop-link isolation and the thread's read-back mode/project,
    /// then dispatch one framed message over WebSocket (`message.dispatch`,
    /// never in argv).
    pub async fn send_room_message(
        &self,
        expected_project_id: &str,
        thread_id: &str,
        command_id: &str,
        message_id: &str,
        text: &str,
    ) -> Result<u64, CompanionError> {
        self.verify_no_laptop_links().await?;
        let state = self
            .inspect_room_thread(thread_id)
            .await?
            .ok_or(CompanionError::ThreadNotFound)?;
        verify_room_thread_fence(&state, expected_project_id)?;
        self.send_once(thread_id, command_id, message_id, text)
            .await
    }

    /// Stop an active turn on a room thread (including delegated tasks).
    pub async fn stop_room_thread(
        &self,
        thread_id: &str,
        command_id: &str,
    ) -> Result<u64, CompanionError> {
        if !discover::thread_id(thread_id) {
            return Err(CompanionError::ThreadNotFound);
        }
        let payload = json!({
            "type": "thread.stop",
            "commandId": command_id,
            "threadId": thread_id,
            "stopDelegatedTasks": true,
        });
        self.dispatch_once(payload).await
    }
}

fn decode_model_selection(value: &Value) -> Option<ModelSelectionSpec> {
    let obj = value.as_object()?;
    let instance_id = obj
        .get("instanceId")
        .or_else(|| obj.get("provider"))
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())?;
    let model = obj
        .get("model")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())?;
    Some(ModelSelectionSpec {
        instance_id: instance_id.to_owned(),
        model: model.to_owned(),
    })
}

fn find_active_project(
    snapshot: &Value,
    canonical_root: &str,
    raw_root: &str,
) -> Result<Option<RoomProject>, CompanionError> {
    let projects = snapshot
        .get("projects")
        .and_then(Value::as_array)
        .ok_or(CompanionError::Protocol)?;
    for project in projects {
        if !project.get("deletedAt").is_none_or(Value::is_null)
            || !project.get("archivedAt").is_none_or(Value::is_null)
        {
            continue;
        }
        let Some(root) = project.get("workspaceRoot").and_then(Value::as_str) else {
            continue;
        };
        if root != canonical_root && root != raw_root {
            continue;
        }
        if !project.get("repositoryIdentity").is_none_or(Value::is_null) {
            return Err(refused(
                "rooms project has a git repository identity; rooms must run in a project empty of any repository",
            ));
        }
        let has_tracked_folders = project
            .get("trackedFolders")
            .and_then(Value::as_array)
            .is_some_and(|folders| !folders.is_empty());
        if has_tracked_folders {
            return Err(refused(
                "rooms project tracks extra folders; rooms must run in a project empty of any repository",
            ));
        }
        let id = project
            .get("id")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .ok_or(CompanionError::Protocol)?;
        let title = project
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or("Rooms");
        return Ok(Some(RoomProject {
            id: id.to_owned(),
            title: title.to_owned(),
            workspace_root: root.to_owned(),
        }));
    }
    Ok(None)
}

fn decode_thread_projection(
    expected_thread_id: &str,
    value: &Value,
) -> Result<RoomThreadState, CompanionError> {
    let projection = value.get("projection").unwrap_or(value);
    let thread = projection
        .get("thread")
        .and_then(Value::as_object)
        .ok_or(CompanionError::Protocol)?;
    let id = thread
        .get("id")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or(expected_thread_id)
        .to_owned();
    let project_id = thread
        .get("projectId")
        .and_then(Value::as_str)
        .ok_or(CompanionError::Protocol)?
        .to_owned();
    let runtime_mode = thread
        .get("runtimeMode")
        .and_then(Value::as_str)
        .ok_or(CompanionError::Protocol)?
        .to_owned();
    let interaction_mode = thread
        .get("interactionMode")
        .and_then(Value::as_str)
        .unwrap_or(ROOM_INTERACTION_MODE)
        .to_owned();
    let branch = thread
        .get("branch")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let worktree_path = thread
        .get("worktreePath")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned);
    let has_link_origin = thread.get("linkOrigin").is_some_and(|v| !v.is_null());
    let has_handoff = thread.get("handoff").is_some_and(|v| !v.is_null());
    let archived = thread.get("archivedAt").is_some_and(|v| !v.is_null());
    let deleted = thread.get("deletedAt").is_some_and(|v| !v.is_null());

    let mut runs: Vec<RoomThreadRun> = projection
        .get("runs")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|r| {
            let run_id = r.get("id").and_then(Value::as_str)?.to_owned();
            let status = r.get("status").and_then(Value::as_str)?.to_owned();
            let ordinal = r.get("ordinal").and_then(Value::as_u64).unwrap_or(0);
            let error = r
                .get("error")
                .and_then(Value::as_str)
                .or_else(|| r.pointer("/failure/message").and_then(Value::as_str))
                .map(str::to_owned);
            Some(RoomThreadRun {
                id: run_id,
                ordinal,
                status,
                error,
            })
        })
        .collect();
    runs.sort_by_key(|r| r.ordinal);

    let active_run_id = runs
        .iter()
        .rev()
        .find(|r| ACTIVE_RUN_STATUSES.contains(&r.status.as_str()))
        .map(|r| r.id.clone());
    let latest_run = runs.last().cloned();

    let has_pending_approval = projection
        .get("runtimeRequests")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .any(|req| req.get("status").and_then(Value::as_str) == Some("pending"));

    let mut messages: Vec<RoomThreadMessage> = projection
        .get("messages")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|m| {
            let mid = m.get("id").and_then(Value::as_str)?.to_owned();
            let role = m.get("role").and_then(Value::as_str)?.to_owned();
            let text = m
                .get("text")
                .and_then(Value::as_str)
                .unwrap_or_default()
                .to_owned();
            let run_id = m
                .get("runId")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            Some(RoomThreadMessage {
                id: mid,
                role,
                text,
                run_id,
            })
        })
        .collect();

    // Also include assistant_message items from visibleTurnItems when absent from `messages`.
    if let Some(items) = projection.get("visibleTurnItems").and_then(Value::as_array) {
        for entry in items {
            let item = entry.get("item").unwrap_or(entry);
            let kind = item.get("type").and_then(Value::as_str);
            if kind != Some("assistant_message") {
                continue;
            }
            if item.get("status").and_then(Value::as_str) == Some("cancelled") {
                continue;
            }
            let Some(text) = item
                .get("text")
                .and_then(Value::as_str)
                .filter(|t| !t.trim().is_empty())
            else {
                continue;
            };
            let item_id = entry
                .get("id")
                .or_else(|| item.get("id"))
                .and_then(Value::as_str)
                .unwrap_or_default();
            let run_id = entry
                .get("runId")
                .or_else(|| item.get("runId"))
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .map(str::to_owned);
            let already = messages.iter().any(|m| {
                m.role == "assistant"
                    && ((!item_id.is_empty() && m.id == item_id)
                        || (run_id.is_some() && m.run_id == run_id && m.text == text))
            });
            if !already {
                messages.push(RoomThreadMessage {
                    id: item_id.to_owned(),
                    role: "assistant".to_owned(),
                    text: text.to_owned(),
                    run_id,
                });
            }
        }
    }

    Ok(RoomThreadState {
        id,
        project_id,
        runtime_mode,
        interaction_mode,
        branch,
        worktree_path,
        has_link_origin,
        has_handoff,
        archived,
        deleted,
        active_run_id,
        latest_run,
        runs,
        has_pending_approval,
        messages,
    })
}
