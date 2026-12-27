//! Matrix rooms, timeline, drafts, sending/editing/reacting/attachments,
//! outbox, typing/receipts, room flags/pins, inbox subscriptions, and demo stream.

use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;

use keeper_core::demo::snapshot_then_diff;
use keeper_core::error::{CoreError, SendError};
use keeper_core::vm::{
    ApprovalDraftVm, ConnectionStatusBatch, CouplingCaveatVm, DemoBatch, DraftMirrorBatch,
    EditVersionVm, InboxBatch, IpcError, NetworksSnapshot, OutboxVm, RemoteDraftVm, RoomListBatch,
    SpacesSnapshot, TimelineBatch, TypingBatch,
};
use keeper_matrix::account::Answers;
use tauri::ipc::Channel;
use tauri::State;

use super::binary_body::BinaryBody;
use super::state::{
    decode_header, now_ms, required_header, to_ipc_error, AppState, NEXT_SUBSCRIPTION_ID,
};

/// Open the demo subscription. Emits the snapshot-then-diff batches produced by
/// the tauri-free core over `channel` in order, then returns the subscription
/// id. The first batch delivered is always the snapshot.
#[tauri::command]
pub fn demo_subscribe(channel: Channel<DemoBatch>) -> Result<u64, IpcError> {
    let subscription_id = NEXT_SUBSCRIPTION_ID.fetch_add(1, Ordering::Relaxed);
    for batch in snapshot_then_diff() {
        channel.send(batch).map_err(|e| {
            to_ipc_error(CoreError::Internal(format!(
                "failed to send demo batch: {e}"
            )))
        })?;
    }
    Ok(subscription_id)
}

/// Read the archive-fed edit history for a message from the Local Archive (Story
/// 5.2, FR-11). `itemKey` is the message's opaque render `key` (its `unique_id`);
/// the Rust core resolves it to the *original* event id via the live timeline and
/// reads the version chain from `archive.db` — never a homeserver fetch. Resolves
/// with an ordered `Vec<EditVersionVm>` (oldest→newest, the last flagged
/// `isCurrent`), or an empty array when the item is unresolvable or has no local
/// history. No event id ever crosses IPC. Failures funnel through [`to_ipc_error`].
#[tauri::command]
pub async fn edit_history_get(
    state: State<'_, AppState>,
    account_id: String,
    room_id: String,
    view: u64,
    item_key: String,
) -> Result<Vec<EditVersionVm>, IpcError> {
    state
        .accounts
        .edit_history(&state.platform, &account_id, &room_id, view, &item_key)
        .await
        .map_err(to_ipc_error)
}

/// Read the app-wide "honor remote deletions locally" policy (Story 5.2, FR-36).
/// Resolves with `true` only when the setting is explicitly on; absent/off ⇒
/// `false` (preserve). Read-time policy only — flipping it is never retroactive.
/// Failures funnel through [`to_ipc_error`].
#[tauri::command]
pub fn honor_remote_deletions(state: State<'_, AppState>) -> Result<bool, IpcError> {
    let data_dir = state.platform.data_dir().map_err(to_ipc_error)?;
    keeper_core::archive::get_honor_remote_deletions(&data_dir).map_err(to_ipc_error)
}

/// Persist the app-wide "honor remote deletions locally" policy (Story 5.2).
/// Writes `on`/`off` to the `settings` table in `keeper.db`. Affects subsequent
/// reads only (not retroactive). Failures funnel through [`to_ipc_error`].
#[tauri::command]
pub fn set_honor_remote_deletions(
    state: State<'_, AppState>,
    enabled: bool,
) -> Result<(), IpcError> {
    let data_dir = state.platform.data_dir().map_err(to_ipc_error)?;
    keeper_core::archive::set_honor_remote_deletions(&data_dir, enabled).map_err(to_ipc_error)
}

/// Persist the composer draft for `(account_id, room_id)` (Story 7.1, AD-15). Upserts
/// `body` verbatim into the `drafts` table in `keeper.db` with the current wall clock
/// as `updated_ts`. The frontend trims before calling and deletes (not saves) an empty
/// body, so a stored row is always non-empty. Sync — a small keeper-local write, never
/// a secret. Failures funnel
/// through [`to_ipc_error`]; the frontend fires this fire-and-forget so a failure never
/// blocks typing. The body is never logged. With `where_none`, a draft that is kept
/// already stays as it is (`registry::keep_draft`).
#[tauri::command]
pub fn set_draft(
    state: State<'_, AppState>,
    account_id: String,
    room_id: String,
    body: String,
    where_none: Option<bool>,
) -> Result<(), IpcError> {
    let data_dir = state.platform.data_dir().map_err(to_ipc_error)?;
    let write = if where_none == Some(true) {
        keeper_core::registry::keep_draft
    } else {
        keeper_core::registry::set_draft
    };
    write(&data_dir, &account_id, &room_id, &body, now_ms()).map_err(to_ipc_error)
}

/// Read the composer draft for `(account_id, room_id)` (Story 7.1). Resolves with the
/// stored body or `None` when no draft exists; `Option<String>` serializes to
/// `string | null`. The composer seeds its local state from this on mount. Failures
/// funnel through [`to_ipc_error`].
#[tauri::command]
pub fn get_draft(
    state: State<'_, AppState>,
    account_id: String,
    room_id: String,
) -> Result<Option<String>, IpcError> {
    let data_dir = state.platform.data_dir().map_err(to_ipc_error)?;
    keeper_core::registry::get_draft(&data_dir, &account_id, &room_id).map_err(to_ipc_error)
}

/// Delete the composer draft for `(account_id, room_id)` (Story 7.1). Idempotent —
/// clearing an absent draft (send succeeded, or the body trimmed to empty) is a no-op.
/// With `own`, only a draft that reads as one of them goes (`registry::delete_own_draft`):
/// what another window wrote there stays. Answers whether one stays. Failures funnel
/// through [`to_ipc_error`].
#[tauri::command]
pub fn delete_draft(
    state: State<'_, AppState>,
    account_id: String,
    room_id: String,
    own: Option<Vec<String>>,
) -> Result<bool, IpcError> {
    let data_dir = state.platform.data_dir().map_err(to_ipc_error)?;
    match own {
        Some(own) => {
            keeper_core::registry::delete_own_draft(&data_dir, &account_id, &room_id, &own)
        }
        None => {
            keeper_core::registry::delete_draft(&data_dir, &account_id, &room_id).map(|()| false)
        }
    }
    .map_err(to_ipc_error)
}

/// List every draft's `(account_id, room_id)` key (Story 7.1). Presence only — the
/// body is not returned. Seeds the inbox draft markers at startup, cross-account.
/// Serializes to `[accountId, roomId][]`. Failures funnel through [`to_ipc_error`].
#[tauri::command]
pub fn list_drafts(state: State<'_, AppState>) -> Result<Vec<(String, String)>, IpcError> {
    let data_dir = state.platform.data_dir().map_err(to_ipc_error)?;
    keeper_core::registry::list_drafts(&data_dir).map_err(to_ipc_error)
}

/// Mirror the composer draft for `(account_id, room_id)` to the account (Story 7.2,
/// AD-15): the synced `dev.keeper.draft` account-data event plus a best-effort
/// `save_composer_draft` (Element interop). Async — resolves the live `Room` via
/// `state.accounts`. Deduped by last-mirrored body; the `updated_ts` is generated in
/// Rust at write time (a stale caller timestamp is never trusted).
///
/// Best-effort: the frontend fires this off the debounced keystroke path and swallows
/// any rejection — a mirror failure must never block or fail local persistence, so the
/// only symptom is the absent cross-device echo. The body is never logged.
#[tauri::command]
pub async fn mirror_draft(
    state: State<'_, AppState>,
    account_id: String,
    room_id: String,
    body: String,
) -> Result<(), IpcError> {
    state
        .accounts
        .mirror_draft(&account_id, &room_id, &body)
        .await
        .map_err(to_ipc_error)
}

/// Clear the draft mirror for `(account_id, room_id)` (Story 7.2): tombstone the
/// `dev.keeper.draft` account-data event plus `clear_composer_draft`, so other devices
/// stop showing the draft. Async — resolves via `state.accounts`. Best-effort: fired
/// fire-and-forget on the clear path; a failure never blocks the send/clear and can at
/// worst transiently re-present a cleared draft cross-device (never destroys text).
#[tauri::command]
pub async fn clear_draft_mirror(
    state: State<'_, AppState>,
    account_id: String,
    room_id: String,
) -> Result<(), IpcError> {
    state
        .accounts
        .clear_draft_mirror(&account_id, &room_id)
        .await
        .map_err(to_ipc_error)
}

/// Read the remote (cross-device) draft for `(account_id, room_id)` from the
/// account-data mirror (Story 7.2), or `None` when there is no draft (an empty-body
/// tombstone maps to `None`). Async — resolves via `state.accounts`. Read only to
/// *offer* adoption — local always wins; the composer never auto-replaces non-empty
/// local text. A failure funnels through [`to_ipc_error`]; the composer falls back to
/// local. The body is never logged.
#[tauri::command]
pub async fn load_remote_draft(
    state: State<'_, AppState>,
    account_id: String,
    room_id: String,
) -> Result<Option<RemoteDraftVm>, IpcError> {
    state
        .accounts
        .load_remote_draft(&state.platform, &account_id, &room_id)
        .await
        .map_err(to_ipc_error)
}

/// List every pending draft across all accounts for the approval pane (Story 7.3).
/// Async — reads the full draft rows from `keeper.db` and enriches each with the
/// owning account's identity/hue (registry) plus the room's display name + bridge
/// network (best-effort via the live `Room`). A draft whose room/account cannot be
/// resolved is STILL listed (`display_name = room_id`, `network = None`) — the
/// airlock never hides held text. Bodies stay authoritative in Rust; never logged.
/// Failures funnel through [`to_ipc_error`].
#[tauri::command]
pub async fn list_pending_drafts(
    state: State<'_, AppState>,
) -> Result<Vec<ApprovalDraftVm>, IpcError> {
    state
        .accounts
        .list_pending_drafts(&state.platform)
        .await
        .map_err(to_ipc_error)
}

/// Approve (send) a pending draft's `body` to `(account_id, room_id)` through the
/// single dispatch gate with the `ApprovalPaneApprove` trigger (FR-41, AD-13, Story
/// 7.3). Async — delegates to the core, which enqueues the message on the room's
/// open `Timeline`; the local echo and every send-state transition arrive back over
/// the existing timeline subscription (no echo is synthesized). An enqueue-time
/// failure funnels through [`to_ipc_error`] to `SendFailed`; the frontend retains
/// the draft on error so a failed send never loses unsent text.
///
/// `address` is the room's as a program's draft names it (D-53), `None` for the
/// person's own: the send is refused unless the address still leads to that room on
/// that account ([`send_drafted`](keeper_matrix::account::AccountManager::send_drafted)).
#[tauri::command]
pub async fn approve_draft(
    state: State<'_, AppState>,
    account_id: String,
    room_id: String,
    body: String,
    address: Option<String>,
) -> Result<(), IpcError> {
    let (accounts, platform) = (&state.accounts, &state.platform);
    let sent = match address {
        Some(address) => {
            accounts
                .send_drafted(platform, &address, &account_id, &room_id, &body)
                .await
        }
        None => {
            accounts
                .send_approval(platform, &account_id, &room_id, &body)
                .await
        }
    };
    sent.map_err(to_ipc_error)
}

/// Subscribe to an account's sliding-sync room list (FR-8, AD-8/9/19/20).
///
/// Lazily activates the account (session restore + `SyncService`), then streams
/// [`RoomListBatch`]es over `channel` — a `Reset` snapshot first, then diffs —
/// and returns the subscription id. The sink forwards each batch to the channel;
/// a closed channel simply drops the batch (the frontend has unsubscribed).
#[tauri::command]
pub async fn room_list_subscribe(
    state: State<'_, AppState>,
    account_id: String,
    channel: Channel<RoomListBatch>,
) -> Result<u64, IpcError> {
    let sink = Box::new(move |batch: RoomListBatch| channel.send(batch).is_ok());
    state
        .accounts
        .subscribe_room_list(&state.platform, &account_id, sink)
        .await
        .map_err(to_ipc_error)
}

/// Unsubscribe exactly one room-list subscription, aborting its producer task
/// (AD-19). Other account state is untouched. Idempotent.
#[tauri::command]
pub async fn room_list_unsubscribe(
    state: State<'_, AppState>,
    account_id: String,
    subscription_id: u64,
) -> Result<(), IpcError> {
    state
        .accounts
        .unsubscribe_room_list(&account_id, subscription_id)
        .await;
    Ok(())
}

/// Subscribe to a room's timeline (FR-8, FR-9, AD-4/AD-8/AD-19).
///
/// Reuses the account's live session (activating it lazily), opens the room's
/// SDK `Timeline`, and streams [`TimelineBatch`]es over `channel` — a `Reset`
/// snapshot first, then diffs — returning the subscription id. The sink forwards
/// each batch to the channel; a closed channel simply drops the batch (the
/// frontend has unsubscribed). A room-not-found / timeline-build failure funnels
/// through [`to_ipc_error`] to `TimelineUnavailable`.
#[tauri::command]
pub async fn timeline_subscribe(
    state: State<'_, AppState>,
    account_id: String,
    room_id: String,
    channel: Channel<TimelineBatch>,
) -> Result<u64, IpcError> {
    let sink = Box::new(move |batch: TimelineBatch| channel.send(batch).is_ok());
    state
        .accounts
        .subscribe_timeline(&state.platform, &account_id, &room_id, sink)
        .await
        .map_err(to_ipc_error)
}

/// Unsubscribe exactly one timeline subscription, aborting its producer task and
/// dropping its `Timeline` (AD-19). Other account state is untouched. Idempotent.
#[tauri::command]
pub async fn timeline_unsubscribe(
    state: State<'_, AppState>,
    account_id: String,
    subscription_id: u64,
) -> Result<(), IpcError> {
    state
        .accounts
        .unsubscribe_timeline(&account_id, subscription_id)
        .await;
    Ok(())
}

/// Send a plain-text message to a room through the single dispatch gate (FR-9,
/// FR-41, AD-13). Delegates to the core, which enqueues the message on the room's
/// open `Timeline`; the local echo and every send-state transition arrive back
/// over the existing timeline subscription (no echo is synthesized). An
/// enqueue-time failure funnels through [`to_ipc_error`] to `SendFailed`.
///
/// `view` is the view the message was written in: its timeline subscription's
/// id, which every act of an open room names (D-53). A closed view is refused.
///
/// `line` is the composer line the person typed when it differs from `body` —
/// `//etc` sent as `/etc`, `/plain …` (Story 100.5): a held send keeps it so
/// Undo restores exactly that (R393). Absent, the body is the line.
#[tauri::command]
pub async fn send_text(
    state: State<'_, AppState>,
    account_id: String,
    room_id: String,
    view: u64,
    body: String,
    line: Option<String>,
) -> Result<(), IpcError> {
    state
        .accounts
        .send_text(
            &state.platform,
            &account_id,
            &room_id,
            view,
            &body,
            keeper_core::registry::MessageKind::Text,
            line.as_deref().unwrap_or(&body),
        )
        .await
        .map_err(to_ipc_error)
}

/// Send an action — the `m.emote` a `/me` line resolves to (Story 100.5) —
/// through the same single dispatch gate and Undo-Send hold as [`send_text`].
/// `line` is the `/me …` line as typed, kept for Undo (R393). A failure is
/// logged at WARN in the core and funnels through [`to_ipc_error`] to
/// `SendFailed`.
#[tauri::command]
pub async fn send_emote(
    state: State<'_, AppState>,
    account_id: String,
    room_id: String,
    view: u64,
    body: String,
    line: String,
) -> Result<(), IpcError> {
    state
        .accounts
        .send_text(
            &state.platform,
            &account_id,
            &room_id,
            view,
            &body,
            keeper_core::registry::MessageKind::Emote,
            &line,
        )
        .await
        .map_err(to_ipc_error)
}

/// What a messenger draft means and what its `/` menu shows (Story 100.5,
/// R385). The room's facts — its kind, the person's power levels — are read
/// in the core from the room; `replying` is the composer's own state. Every
/// decision is `keeper_core::chat::commands`'; this only composes the VM.
#[tauri::command]
pub async fn chat_command_preview(
    state: State<'_, AppState>,
    account_id: String,
    room_id: String,
    draft: String,
    replying: bool,
) -> Result<keeper_core::vm::ChatCommandPreviewVm, IpcError> {
    let context = state
        .accounts
        .chat_command_context(&account_id, &room_id, replying)
        .await
        .map_err(to_ipc_error)?;
    Ok(keeper_core::vm::ChatCommandPreviewVm::compose(
        &draft, &context,
    ))
}

/// What a `/` at the caret offers in the middle of a message (Story 101.3,
/// R418, R434): the draft split at the caret, the room's facts read in the
/// core, and — when the core asks for files ([`inline::file_query`]) — each
/// drive of this device walked by file name, bounded as the core says
/// (`bots_fs::find_names`, [`inline::INLINE_WALK_ENTRIES`]), with its notes
/// vault's titles where it has one. Every decision — the token, which names
/// match, which folders are walked, the rows, what each inserts — is
/// `keeper_core::chat::inline`'s; this only gathers and composes. Drives that
/// cannot be listed are logged at WARN and said in the menu (R381).
#[tauri::command]
pub async fn chat_inline_preview(
    state: State<'_, AppState>,
    account_id: String,
    room_id: String,
    before: String,
    after: String,
) -> Result<keeper_core::vm::ChatInlinePreviewVm, IpcError> {
    use keeper_core::chat::inline;
    let context = state
        .accounts
        .chat_inline_context(&account_id, &room_id)
        .await
        .map_err(to_ipc_error)?;
    let query =
        inline::token(&before, &after).and_then(|token| inline::file_query(token, &context));
    let mut unread = false;
    // `(id, name, found, capped)` per drive walked.
    let mut walked: Vec<(String, String, Vec<String>, bool)> = Vec::new();
    if let Some(query) = query {
        let walk = tokio::task::spawn_blocking(move || {
            let mut found: Vec<(String, String, Vec<String>, bool)> = Vec::new();
            // A keeper-files drive offers its files by name from the
            // manifest's rows, pinned here or not, with no fetch and no disk
            // walk, within the same bounds (119.4).
            for held in crate::files_drives::held() {
                let names = crate::files_drives::inline_names(&held, &query);
                found.push(match names {
                    Ok((paths, capped)) => (held.id(), held.drive, paths, capped),
                    Err(error) => {
                        tracing::warn!(drive = %held.drive, %error, "chat: a drive could not be walked for a file reference");
                        (held.id(), held.drive, Vec::new(), true)
                    }
                });
            }
            found
        })
        .await;
        match walk {
            Ok(found) => walked = found,
            Err(error) => {
                tracing::warn!(%error, "chat: the drives' walk for a file reference failed");
                unread = true;
            }
        }
    }
    let notes: Vec<Option<(String, std::sync::Arc<keeper_notes::index::IndexSnapshot>)>> = walked
        .iter()
        .map(|(id, _, _, _)| {
            let vault = crate::notes_vault::vault(id)?;
            let index = crate::notes_vault::snapshot(id)?;
            Some((vault.config.subfolder.clone(), index))
        })
        .collect();
    let drives: Vec<inline::InlineDrive<'_>> = walked
        .iter()
        .zip(&notes)
        .map(|((id, name, found, capped), notes)| inline::InlineDrive {
            id,
            name,
            found,
            capped: *capped,
            notes: notes
                .as_ref()
                .map(|(folder, index)| (folder.as_str(), &**index)),
        })
        .collect();
    Ok(keeper_core::vm::ChatInlinePreviewVm::compose(
        &before, &after, &context, &drives, unread,
    ))
}

/// `/topic`: change the room's topic (Story 100.5). A refusal is logged at
/// WARN in the core and funnels through [`to_ipc_error`].
#[tauri::command]
pub async fn room_set_topic(
    state: State<'_, AppState>,
    account_id: String,
    room_id: String,
    topic: String,
) -> Result<(), IpcError> {
    state
        .accounts
        .room_set_topic(&account_id, &room_id, &topic)
        .await
        .map_err(crate::rooms_ipc::said)
}

/// `/invite`: invite a Matrix user to the room (Story 100.5). A refusal is
/// logged at WARN in the core and funnels through [`to_ipc_error`].
#[tauri::command]
pub async fn room_invite(
    state: State<'_, AppState>,
    account_id: String,
    room_id: String,
    user_id: String,
) -> Result<(), IpcError> {
    state
        .accounts
        .room_invite(&account_id, &room_id, &user_id)
        .await
        .map_err(crate::rooms_ipc::said)
}

/// `/leave`, after the person confirmed it: leave the room (Story 100.5). A
/// refusal is logged at WARN in the core and funnels through [`to_ipc_error`].
#[tauri::command]
pub async fn room_leave(
    state: State<'_, AppState>,
    account_id: String,
    room_id: String,
) -> Result<(), IpcError> {
    state
        .accounts
        .room_leave(&account_id, &room_id)
        .await
        .map_err(to_ipc_error)
}

/// Read the Undo-Send window in whole seconds (Story 8.3). Absent / unparsable ⇒ the
/// default of 2 (Story 101.3); a stored value is clamped to `0..=60`. Sync — a small keeper-local
/// read. Failures funnel through [`to_ipc_error`].
#[tauri::command]
pub fn undo_send_window(state: State<'_, AppState>) -> Result<u16, IpcError> {
    let data_dir = state.platform.data_dir().map_err(to_ipc_error)?;
    keeper_core::registry::get_undo_send_window(&data_dir).map_err(to_ipc_error)
}

/// Set the Undo-Send window in whole seconds (Story 8.3), clamped to `0..=60` before
/// persisting (0 disables holding). Sync — a small keeper-local write. Failures funnel
/// through [`to_ipc_error`].
#[tauri::command]
pub fn set_undo_send_window(state: State<'_, AppState>, seconds: u16) -> Result<(), IpcError> {
    let data_dir = state.platform.data_dir().map_err(to_ipc_error)?;
    keeper_core::registry::set_undo_send_window(&data_dir, seconds).map_err(to_ipc_error)
}

/// Read the agent rooms' Undo-Send window in whole seconds (Story 101.3, R418).
/// Absent / unparsable ⇒ 0; clamped to `0..=60`. Failures funnel through
/// [`to_ipc_error`].
#[tauri::command]
pub fn undo_send_agent_window(state: State<'_, AppState>) -> Result<u16, IpcError> {
    let data_dir = state.platform.data_dir().map_err(to_ipc_error)?;
    keeper_core::registry::get_undo_send_agent_window(&data_dir).map_err(to_ipc_error)
}

/// Set the agent rooms' Undo-Send window in whole seconds (Story 101.3), clamped
/// to `0..=60` before persisting (0 sends at once). Failures funnel through
/// [`to_ipc_error`].
#[tauri::command]
pub fn set_undo_send_agent_window(
    state: State<'_, AppState>,
    seconds: u16,
) -> Result<(), IpcError> {
    let data_dir = state.platform.data_dir().map_err(to_ipc_error)?;
    keeper_core::registry::set_undo_send_agent_window(&data_dir, seconds).map_err(to_ipc_error)
}

/// Cancel a held send by its `id` (Story 8.3): delete the `outbox` row, persist its
/// body as the Chat's Draft, and return what the composer restores — the line, the
/// message a held reply answered, a held attachment's staged file (Story 101.3).
/// `view` is the view the Undo was pressed in: a reply comes back with that view's key,
/// and a view that is closed or shows another room is refused with nothing changed.
/// Performs **zero** network dispatch. Cancel of an already-dispatched/absent row
/// is an idempotent no-op that resolves with an empty line. Failures funnel through
/// [`to_ipc_error`]. The body is never logged.
#[tauri::command]
pub async fn cancel_held_send(
    webview: tauri::Webview,
    state: State<'_, AppState>,
    account_id: String,
    room_id: String,
    view: Option<u64>,
    id: String,
) -> Result<keeper_core::vm::HeldRestoreVm, IpcError> {
    let restored = state
        .accounts
        .cancel_held_send(&state.platform, &account_id, &room_id, view, &id)
        .await
        .map_err(to_ipc_error)?;
    // The staged copy goes back into this window's tray, to be sent from it.
    let staged = restored.attachment.iter().map(|file| file.path.clone());
    crate::attach_files::give(webview.label(), staged.map(PathBuf::from));
    Ok(restored)
}

/// Subscribe to the held sends for one open Chat (Story 8.3). Reuses the account's live
/// session (activating it lazily) and streams [`OutboxVm`] snapshots over `channel` — an
/// initial snapshot first, then a fresh full snapshot on every outbox change — returning
/// the subscription id. The sink forwards each snapshot to the channel; a closed channel
/// simply stops the producer. Failures funnel through [`to_ipc_error`].
#[tauri::command]
pub async fn subscribe_outbox(
    state: State<'_, AppState>,
    account_id: String,
    room_id: String,
    channel: Channel<OutboxVm>,
) -> Result<u64, IpcError> {
    let sink = Box::new(move |snapshot: OutboxVm| channel.send(snapshot).is_ok());
    state
        .accounts
        .subscribe_outbox(&state.platform, &account_id, &room_id, sink)
        .await
        .map_err(to_ipc_error)
}

/// Unsubscribe exactly one outbox subscription, aborting its producer task (Story 8.3).
/// Other account state is untouched. Idempotent.
#[tauri::command]
pub async fn unsubscribe_outbox(
    state: State<'_, AppState>,
    account_id: String,
    subscription_id: u64,
) -> Result<(), IpcError> {
    state
        .accounts
        .unsubscribe_outbox(&account_id, subscription_id)
        .await;
    Ok(())
}

/// Send a plain-text reply to a message through the single dispatch gate (FR-10,
/// FR-41, AD-13, Story 3.4). `inReplyToKey` is the *original* message's opaque
/// render `key` (its `unique_id`); the Rust core resolves it to the event id and
/// enqueues the reply. The reply's local echo and send-state transitions arrive
/// back over the existing timeline subscription (no echo is synthesized). A
/// missing target / enqueue failure funnels through [`to_ipc_error`] to
/// `SendFailed`.
#[tauri::command]
pub async fn send_reply(
    state: State<'_, AppState>,
    account_id: String,
    room_id: String,
    view: u64,
    in_reply_to_key: String,
    body: String,
) -> Result<(), IpcError> {
    state
        .accounts
        .send_reply(
            &state.platform,
            &account_id,
            &room_id,
            view,
            &in_reply_to_key,
            &body,
        )
        .await
        .map_err(to_ipc_error)
}

/// Send a plain-text reply to the message `eventId` names (Story 101.3, R447):
/// the reply an Undo gave back, whose original may be outside the loaded
/// timeline, so it is named by event rather than by a render key. Held for the
/// room kind's Undo-Send window like any reply. Failures funnel through
/// [`to_ipc_error`] to `SendFailed`.
#[tauri::command]
pub async fn send_reply_to_event(
    state: State<'_, AppState>,
    account_id: String,
    room_id: String,
    view: u64,
    event_id: String,
    body: String,
) -> Result<(), IpcError> {
    state
        .accounts
        .send_reply_to_event(
            &state.platform,
            &account_id,
            &room_id,
            view,
            &event_id,
            &body,
        )
        .await
        .map_err(to_ipc_error)
}

/// Edit an own text message in place through the single dispatch gate (FR-11,
/// FR-41, AD-13, Story 3.4). `itemKey` is the message's opaque render `key` (its
/// `unique_id`); the Rust core resolves it, gates on editability (own + text), and
/// enqueues the edit. The `Set` diff that updates the content in place (and flips
/// `isEdited`) arrives back over the existing timeline subscription. A missing
/// target / non-editable message / enqueue failure funnels through
/// [`to_ipc_error`] to `SendFailed`.
#[tauri::command]
pub async fn edit_message(
    state: State<'_, AppState>,
    account_id: String,
    room_id: String,
    view: u64,
    item_key: String,
    body: String,
) -> Result<(), IpcError> {
    state
        .accounts
        .edit_message(&account_id, &room_id, view, &item_key, &body)
        .await
        .map_err(to_ipc_error)
}

/// Toggle the account's emoji reaction on a message through the single dispatch
/// gate (FR-12, FR-41, AD-13, Story 3.5). `itemKey` is the message's opaque render
/// `key` (its `unique_id`); the Rust core resolves it to the SDK
/// `TimelineEventItemId` and calls `Timeline::toggle_reaction` — adding the
/// reaction if absent, retracting it if the account already reacted with `emoji`.
/// The updated reaction set arrives back over the existing timeline subscription
/// as a `Set` diff (no state is synthesized). A missing target funnels through
/// [`to_ipc_error`] to a non-retriable `SendFailed`; an SDK dispatch failure to a
/// retriable `SendFailed`.
#[tauri::command]
pub async fn toggle_reaction(
    state: State<'_, AppState>,
    account_id: String,
    room_id: String,
    view: u64,
    item_key: String,
    emoji: String,
) -> Result<(), IpcError> {
    state
        .accounts
        .toggle_reaction(&account_id, &room_id, view, &item_key, &emoji)
        .await
        .map_err(to_ipc_error)
}

/// Resolve a search hit's `event_id` to the opaque timeline render key so the
/// frontend can deep-link into a room at the matched message (Story 5.4, FR-34).
/// `eventId` is the sanctioned deep-link handle returned on `SearchHitVm`; the
/// Rust core parses it and scans the room's live `Timeline` for the loaded item
/// whose event id matches, returning its opaque `unique_id` — `event_id` is an
/// input only, so no event id is ever added to a streamed timeline VM (the
/// `TimelineItemVm` no-event-id invariant, NFR-9/AD-1, holds). Resolves with the
/// render key when the event is a currently-loaded timeline item, else `null`
/// (the caller best-effort paginates + retries, or degrades honestly).
/// `Option<String>` serializes to `string | null` across IPC. An unparsable
/// room/event id funnels through [`to_ipc_error`] to `TimelineUnavailable` (never
/// a panic).
#[tauri::command]
pub async fn resolve_timeline_event_key(
    state: State<'_, AppState>,
    account_id: String,
    room_id: String,
    view: u64,
    event_id: String,
) -> Result<Option<String>, IpcError> {
    state
        .accounts
        .resolve_timeline_event_key(&account_id, &room_id, view, &event_id)
        .await
        .map_err(to_ipc_error)
}

/// Delete an own message for everyone by issuing a Matrix redaction through the
/// single dispatch gate (FR-15, FR-41, AD-13, Story 3.8). `itemKey` is the
/// message's opaque render `key` (its `unique_id`); the Rust core resolves it to
/// the SDK `TimelineEventItemId` and calls `Timeline::redact` with no reason
/// (`None`). The `Set` diff that turns the message into a redacted stub in place
/// arrives back over the existing timeline subscription (nothing is synthesized).
/// A missing target funnels through [`to_ipc_error`] to a non-retriable
/// `SendFailed`; an SDK dispatch failure to a retriable `SendFailed`.
#[tauri::command]
pub async fn delete_message(
    state: State<'_, AppState>,
    account_id: String,
    room_id: String,
    view: u64,
    item_key: String,
) -> Result<(), IpcError> {
    state
        .accounts
        .redact_message(&account_id, &room_id, view, &item_key, None)
        .await
        .map_err(to_ipc_error)
}

/// Resolve the bridged-Chat Network label for the delete confirmation on demand
/// (FR-15, UX-DR17, Story 3.8). Delegates to the core, which reads the Room's
/// MSC2346 `m.bridge` (and legacy `uk.half-shot.bridge`) state event and returns
/// the Network's display name ("Telegram", "WhatsApp", …), or `None` for a native
/// Matrix Room (no bridge state). `Option<String>` serializes to `string | null`
/// across IPC — only the resolved, non-secret label crosses. An unknown
/// room/account funnels through [`to_ipc_error`] to `TimelineUnavailable`.
#[tauri::command]
pub async fn room_network_label(
    state: State<'_, AppState>,
    account_id: String,
    room_id: String,
) -> Result<Option<String>, IpcError> {
    state
        .accounts
        .room_network_label(&account_id, &room_id)
        .await
        .map_err(to_ipc_error)
}

/// Subscribe to an account's connection status (FR-8/FR-9, UX-DR18, AD-8).
///
/// Lazily activates the account (reusing the room-list/timeline path), then
/// streams [`ConnectionStatusBatch`]es over `channel` — an initial snapshot of
/// the current status, then deduped changes — and returns the subscription id.
/// The sink forwards each batch to the channel; a closed channel simply drops
/// the batch (the frontend has unsubscribed). An activation failure funnels
/// through [`to_ipc_error`] to the existing `SyncUnavailable` code.
#[tauri::command]
pub async fn connection_status_subscribe(
    state: State<'_, AppState>,
    account_id: String,
    channel: Channel<ConnectionStatusBatch>,
) -> Result<u64, IpcError> {
    let sink = Box::new(move |batch: ConnectionStatusBatch| channel.send(batch).is_ok());
    state
        .accounts
        .subscribe_connection_status(&state.platform, &account_id, sink)
        .await
        .map_err(to_ipc_error)
}

/// Unsubscribe exactly one connection-status subscription, aborting its producer
/// task (AD-19). Other account state is untouched. Idempotent.
#[tauri::command]
pub async fn connection_status_unsubscribe(
    state: State<'_, AppState>,
    account_id: String,
    subscription_id: u64,
) -> Result<(), IpcError> {
    state
        .accounts
        .unsubscribe_connection_status(&account_id, subscription_id)
        .await;
    Ok(())
}

/// Subscribe to live remote draft edits across every account (Story 7.2, AD-15).
///
/// App-wide (not per account): streams a [`DraftMirrorBatch`] over `channel` for each
/// `dev.keeper.draft` room-account-data edit observed by any account's handler, and
/// returns the subscription id. The frontend pumps these into the drafts store's
/// `remote` map for local-wins conflict detection. The sink forwards each batch to the
/// channel; a closed channel drops the batch (the relay then stops). Never fails — the
/// relay is spawned unconditionally.
#[tauri::command]
pub async fn draft_mirror_subscribe(
    state: State<'_, AppState>,
    channel: Channel<DraftMirrorBatch>,
) -> Result<u64, IpcError> {
    let sink = Box::new(move |batch: DraftMirrorBatch| channel.send(batch).is_ok());
    Ok(state.accounts.subscribe_draft_mirror(sink).await)
}

/// Unsubscribe exactly one draft-mirror subscription, aborting its relay task (Story
/// 7.2). Idempotent — unsubscribing an unknown id is a no-op.
#[tauri::command]
pub async fn draft_mirror_unsubscribe(
    state: State<'_, AppState>,
    subscription_id: u64,
) -> Result<(), IpcError> {
    state
        .accounts
        .unsubscribe_draft_mirror(subscription_id)
        .await;
    Ok(())
}

/// Retry a failed outgoing message by re-driving its wedged local echo through
/// the controlled send path (`unwedge`, not a new dispatch — FR-41). `item_key`
/// is the timeline item's opaque `unique_id`. A missing echo / no open timeline
/// funnels through [`to_ipc_error`] to `SendFailed`.
#[tauri::command]
pub async fn send_retry(
    state: State<'_, AppState>,
    account_id: String,
    room_id: String,
    view: u64,
    item_key: String,
) -> Result<(), IpcError> {
    state
        .accounts
        .retry_send(&account_id, &room_id, view, &item_key)
        .await
        .map_err(to_ipc_error)
}

/// What a file answers: a message by its key in the view, or by event (D-53).
/// `more`: something else of the same send answers it after this file.
fn answers<'a>(key: Option<&'a str>, event: Option<&'a str>, more: bool) -> Option<Answers<'a>> {
    let event = event.map(|event| Answers::Event { event, more });
    event.or(key.map(Answers::Key))
}

/// Send a media attachment from an OS file path through the single dispatch gate
/// (FR-13, FR-41, AD-4, AD-13, Story 3.7). The composer attach button and native
/// drag-drop both deliver a **path** — Rust reads the file itself, so no media
/// bytes cross IPC. A window other than keeper's main one names only a file it was
/// given ([`crate::attach_files`]). `caption` is the trimmed composer text (`None` when empty).
/// `reply_to_key` or `reply_to_event` is the message the file answers, as for a reply (D-53). The
/// local echo + every send-state transition arrive back over the existing timeline
/// subscription (no echo is synthesized). An enqueue-time failure funnels through
/// [`to_ipc_error`] to `SendFailed`.
// One argument per fact the page names.
#[allow(clippy::too_many_arguments)]
#[tauri::command]
pub async fn send_attachment_path(
    webview: tauri::Webview,
    state: State<'_, AppState>,
    account_id: String,
    room_id: String,
    view: u64,
    path: String,
    caption: Option<String>,
    reply_to_key: Option<String>,
    reply_to_event: Option<String>,
    reply_more: Option<bool>,
) -> Result<(), IpcError> {
    let path = Path::new(&path);
    crate::attach_files::admit(webview.label(), path)?;
    state
        .accounts
        .send_attachment_path(
            &state.platform,
            &account_id,
            &room_id,
            view,
            path,
            caption.as_deref(),
            answers(
                reply_to_key.as_deref(),
                reply_to_event.as_deref(),
                reply_more.unwrap_or(false),
            ),
        )
        .await
        .map_err(to_ipc_error)?;
    // The send queue has its bytes, or the held copy an Undo gives back.
    crate::picked_ipc::let_go(path);
    Ok(())
}

/// Send a path-less pasted clipboard image through the single dispatch gate (FR-13,
/// FR-41, AD-4, AD-13, Story 3.7). The image **bytes** ride as a **raw binary IPC
/// body** (~1× size), on Android as base64 ([`BinaryBody`]) — the sanctioned
/// exception for pastes with no OS path — with `accountId`/`roomId`/`view`/`filename`/
/// `mime`/`caption` and the message it answers carried in **request headers** (filename + caption are
/// percent-encoded so non-ASCII survives an ASCII-only header). Rust reads the raw
/// body, decodes the headers, and enqueues the attachment; the local echo +
/// send-state transitions arrive over the existing timeline subscription. A missing
/// required header, or an enqueue-time failure, funnels through [`to_ipc_error`] to
/// `SendFailed`.
#[tauri::command]
pub async fn send_attachment_bytes(
    state: State<'_, AppState>,
    request: tauri::ipc::Request<'_>,
) -> Result<(), IpcError> {
    let Some(bytes) = BinaryBody::of(request.body()).and_then(|body| body.read()) else {
        return Err(to_ipc_error(CoreError::Send(SendError::Upload(
            "the attachment's bytes did not arrive".to_owned(),
        ))));
    };
    let headers = request.headers();
    let account_id = required_header(headers, "x-account-id")?;
    let room_id = required_header(headers, "x-room-id")?;
    let view = required_header(headers, "x-view")?
        .parse::<u64>()
        .map_err(|_| to_ipc_error(CoreError::Send(SendError::NoOpenTimeline)))?;
    // Filename + caption are percent-encoded by the caller so non-ASCII survives an
    // ASCII-only header value.
    let filename =
        decode_header(headers, "x-filename").unwrap_or_else(|| "pasted-image".to_owned());
    let mime = required_header(headers, "x-mime")?;
    let caption = decode_header(headers, "x-caption");
    let reply_to_key = decode_header(headers, "x-reply-to-key");
    let reply_to_event = decode_header(headers, "x-reply-to-event");
    let reply_more = decode_header(headers, "x-reply-more").is_some();
    state
        .accounts
        .send_attachment_bytes(
            &state.platform,
            &account_id,
            &room_id,
            view,
            bytes,
            &filename,
            &mime,
            caption.as_deref(),
            answers(
                reply_to_key.as_deref(),
                reply_to_event.as_deref(),
                reply_more,
            ),
        )
        .await
        .map_err(to_ipc_error)
}

/// Cancel an in-flight outgoing echo by aborting its SDK send handle (best-effort,
/// Story 3.7). `item_key` is the echo's opaque `unique_id`. If the send already
/// dispatched, the abort is a no-op and the message stays sent (the echo's removal
/// or its no-op arrives over the existing timeline subscription). A missing echo /
/// no open timeline funnels through [`to_ipc_error`] to `SendFailed`.
#[tauri::command]
pub async fn cancel_send(
    state: State<'_, AppState>,
    account_id: String,
    room_id: String,
    view: u64,
    item_key: String,
) -> Result<(), IpcError> {
    state
        .accounts
        .cancel_send(&account_id, &room_id, view, &item_key)
        .await
        .map_err(to_ipc_error)
}

/// Mark a room read (Story 3.9 receipts, Story 4.1, AD-14). Delegates to the core,
/// which dispatches a public `m.read` receipt on the room's latest event through
/// the receipt/typing signals seam — other Matrix clients observe the advance — and
/// clears any manual `m.marked_unread` flag. Works for any inbox row whether or not
/// its timeline is open: a row names no `view`, an open room its own, refused once
/// it is closed (D-53). Best-effort: a dispatch failure is logged and swallowed in
/// the core (no UI error), so this resolves `Ok` even then. A room-not-found /
/// inactive account funnels through [`to_ipc_error`] to `TimelineUnavailable`.
#[tauri::command]
pub async fn mark_room_read(
    state: State<'_, AppState>,
    account_id: String,
    room_id: String,
    view: Option<u64>,
) -> Result<(), IpcError> {
    state
        .accounts
        .mark_room_read(&state.platform, &account_id, &room_id, view)
        .await
        .map_err(to_ipc_error)
}

/// Kick every live account's sync loop (Story 13.6): the phone pull-to-refresh
/// and the global "Sync now" palette/menu action. Delegates to the core, which
/// resumes each already-active account's `SyncService` via its idempotent
/// `start()` — the same resume operation Epic 14-1's foreground wake will route
/// through. It never builds a second sync loop and never activates signed-out
/// accounts. Best-effort and infallible: `start()` cannot fail and an empty
/// account set is a no-op, so this never returns an error in practice.
#[tauri::command]
pub async fn sync_now(state: State<'_, AppState>) -> Result<(), IpcError> {
    state.accounts.sync_now().await;
    Ok(())
}

/// Manually mark a room unread (Story 4.1). Delegates to the core, which sets the
/// `m.marked_unread` account-data flag via `Room::set_unread_flag(true)` so the row
/// renders unread and the flag syncs to the user's other Matrix clients. Best-effort:
/// a dispatch failure is logged and swallowed in the core (no UI error), so this
/// resolves `Ok` even then. A room-not-found / inactive account funnels through
/// [`to_ipc_error`] to `TimelineUnavailable`.
#[tauri::command]
pub async fn mark_room_unread(
    state: State<'_, AppState>,
    account_id: String,
    room_id: String,
) -> Result<(), IpcError> {
    state
        .accounts
        .mark_room_unread(&account_id, &room_id)
        .await
        .map_err(to_ipc_error)
}

/// Archive a room (Story 4.2). Delegates to the core, which sets the Matrix
/// low-priority tag (`m.lowpriority`) via `Room::set_is_low_priority(true, None)` so
/// the row moves into the Archive window (unless it is unread) and the tag persists
/// and syncs to the user's other Matrix clients. Best-effort: a dispatch failure is
/// logged and swallowed in the core (no UI error), so this resolves `Ok` even then.
/// A room-not-found / inactive account funnels through [`to_ipc_error`] to
/// `TimelineUnavailable`.
#[tauri::command]
pub async fn archive_room(
    state: State<'_, AppState>,
    account_id: String,
    room_id: String,
) -> Result<(), IpcError> {
    state
        .accounts
        .archive_room(&account_id, &room_id)
        .await
        .map_err(to_ipc_error)
}

/// Unarchive a room (Story 4.2). Delegates to the core, which clears the Matrix
/// low-priority tag (`m.lowpriority`) via `Room::set_is_low_priority(false, None)` so
/// the row returns to its chronological Inbox position. Best-effort: a dispatch
/// failure is logged and swallowed in the core (no UI error), so this resolves `Ok`
/// even then. A room-not-found / inactive account funnels through [`to_ipc_error`] to
/// `TimelineUnavailable`.
#[tauri::command]
pub async fn unarchive_room(
    state: State<'_, AppState>,
    account_id: String,
    room_id: String,
) -> Result<(), IpcError> {
    state
        .accounts
        .unarchive_room(&account_id, &room_id)
        .await
        .map_err(to_ipc_error)
}

/// Favourite a room (Story 4.4, FR-21). Delegates to the core, which sets the
/// Matrix favourite tag (`m.favourite`) via `Room::set_is_favourite(true, None)`.
/// `m.favourite` is a *notable* tag, so the row moves into the Favorites window on
/// the SDK's live re-emit and the tag persists and syncs to the user's other
/// Matrix clients (no out-of-band merger poke). Best-effort: a dispatch failure is
/// logged and swallowed in the core (no UI error), so this resolves `Ok` even
/// then. A room-not-found / inactive account funnels through [`to_ipc_error`] to
/// `TimelineUnavailable`.
#[tauri::command]
pub async fn favourite_room(
    state: State<'_, AppState>,
    account_id: String,
    room_id: String,
) -> Result<(), IpcError> {
    state
        .accounts
        .favourite_room(&account_id, &room_id)
        .await
        .map_err(to_ipc_error)
}

/// Unfavourite a room (Story 4.4). Delegates to the core, which clears the Matrix
/// favourite tag (`m.favourite`) via `Room::set_is_favourite(false, None)` so the
/// row returns to its chronological Inbox position on the SDK's live re-emit.
/// Best-effort: a dispatch failure is logged and swallowed in the core (no UI
/// error), so this resolves `Ok` even then. A room-not-found / inactive account
/// funnels through [`to_ipc_error`] to `TimelineUnavailable`.
#[tauri::command]
pub async fn unfavourite_room(
    state: State<'_, AppState>,
    account_id: String,
    room_id: String,
) -> Result<(), IpcError> {
    state
        .accounts
        .unfavourite_room(&account_id, &room_id)
        .await
        .map_err(to_ipc_error)
}

/// Registry key for the Favorites section's persisted collapse/expand state
/// (Story 4.4). Stored as `"true"`/`"false"` in the app-level `settings` table;
/// unset means the section defaults to expanded.
const FAVORITES_COLLAPSED_KEY: &str = "favorites_collapsed";

/// Read the Favorites section's persisted collapse state (Story 4.4). Pure UI
/// chrome (not Matrix state), so it lives in the app-level `settings` table in
/// `keeper.db` (survives restart and re-login). Returns `false` (expanded) when
/// the setting is unset or not `"true"`. A registry error funnels through
/// [`to_ipc_error`].
#[tauri::command]
pub async fn get_favorites_collapsed(state: State<'_, AppState>) -> Result<bool, IpcError> {
    let data_dir = state.platform.data_dir().map_err(to_ipc_error)?;
    let value = keeper_core::registry::get_setting(&data_dir, FAVORITES_COLLAPSED_KEY)
        .map_err(to_ipc_error)?;
    Ok(value.as_deref() == Some("true"))
}

/// Persist the Favorites section's collapse state (Story 4.4). Stores
/// `"true"`/`"false"` in the app-level `settings` table so it survives restart and
/// re-login. A registry error funnels through [`to_ipc_error`].
#[tauri::command]
pub async fn set_favorites_collapsed(
    state: State<'_, AppState>,
    collapsed: bool,
) -> Result<(), IpcError> {
    let data_dir = state.platform.data_dir().map_err(to_ipc_error)?;
    let value = if collapsed { "true" } else { "false" };
    keeper_core::registry::set_setting(&data_dir, FAVORITES_COLLAPSED_KEY, value)
        .map_err(to_ipc_error)
}

/// A pinned-room reference in a reorder request (Story 4.3). Deserialized from the
/// frontend's `{ accountId, roomId }` (camelCase over IPC).
#[derive(serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PinRef {
    account_id: String,
    room_id: String,
}

/// Pin a room (Story 4.3, FR-22). Delegates to the core, which appends the pin at
/// the end of the keeper-local ordered list, persists it to `keeper.db`, and
/// re-emits the Pins/Inbox/Archive windows so the strip updates within one frame.
/// Best-effort: callers may fire-and-forget and swallow rejection. A registry
/// error funnels through [`to_ipc_error`].
#[tauri::command]
pub async fn pin_room(
    state: State<'_, AppState>,
    account_id: String,
    room_id: String,
) -> Result<(), IpcError> {
    let data_dir = state.platform.data_dir().map_err(to_ipc_error)?;
    state
        .accounts
        .pin_room(&data_dir, &account_id, &room_id)
        .await
        .map_err(to_ipc_error)
}

/// Unpin a room (Story 4.3). Delegates to the core, which removes the keeper-local
/// pin ref and re-emits the windows so the row returns to its chronological Inbox
/// (or Archive) position. Best-effort; a registry error funnels through
/// [`to_ipc_error`].
#[tauri::command]
pub async fn unpin_room(
    state: State<'_, AppState>,
    account_id: String,
    room_id: String,
) -> Result<(), IpcError> {
    let data_dir = state.platform.data_dir().map_err(to_ipc_error)?;
    state
        .accounts
        .unpin_room(&data_dir, &account_id, &room_id)
        .await
        .map_err(to_ipc_error)
}

/// Reorder the pins to the exact `order` given (Story 4.3). Delegates to the core,
/// which rewrites the keeper-local order to contiguous `0..n` and re-emits the Pins
/// window in the new order. Best-effort; a registry error funnels through
/// [`to_ipc_error`].
#[tauri::command]
pub async fn reorder_pins(state: State<'_, AppState>, order: Vec<PinRef>) -> Result<(), IpcError> {
    let data_dir = state.platform.data_dir().map_err(to_ipc_error)?;
    let refs: Vec<(String, String)> = order
        .into_iter()
        .map(|r| (r.account_id, r.room_id))
        .collect();
    state
        .accounts
        .reorder_pins(&data_dir, &refs)
        .await
        .map_err(to_ipc_error)
}

/// Set (or clear) the account's typing notice in the open room (Story 3.9, 8.2,
/// typing, AD-14, FR-43). Delegates to the core, which resolves the effective
/// Incognito policy and gates the emission through the receipt/typing signals seam —
/// while Incognito applies, zero `m.typing` events leave the machine. Best-effort: a
/// dispatch failure (or a fail-closed scope-read skip) is logged and swallowed in the
/// core (typing is never a UI error), so this resolves `Ok` even then. A
/// room-not-found / inactive account funnels through [`to_ipc_error`] to
/// `TimelineUnavailable`.
#[tauri::command]
pub async fn set_typing(
    state: State<'_, AppState>,
    account_id: String,
    room_id: String,
    typing: bool,
) -> Result<(), IpcError> {
    state
        .accounts
        .set_typing(&state.platform, &account_id, &room_id, typing)
        .await
        .map_err(to_ipc_error)
}

/// Release a PUBLIC read receipt on the open room — the explicit "Mark read publicly"
/// action (Story 8.2, AD-14, FR-45). Delegates to the core, which dispatches exactly
/// one public `m.read` on the room's latest event through the signals seam regardless
/// of the effective Incognito policy (the user chose to acknowledge). `view` is the open
/// room's own, always: no other view of the room is borrowed for it. Best-effort: a
/// dispatch failure is logged and swallowed in the core (never a UI error), so this
/// resolves `Ok` even then. A closed view / inactive account funnels through
/// [`to_ipc_error`] to `TimelineUnavailable`.
#[tauri::command]
pub async fn release_receipt(
    state: State<'_, AppState>,
    account_id: String,
    room_id: String,
    view: u64,
) -> Result<(), IpcError> {
    state
        .accounts
        .release_receipt(&account_id, &room_id, view)
        .await
        .map_err(to_ipc_error)
}

/// The data-driven per-Network coupling caveats (Story 8.2, FR-44). Projects the
/// embedded `coupling-caveats.json` into a [`Vec<CouplingCaveatVm>`] the frontend
/// joins to the open room's Network by `networkId` to surface the caveat inline at the
/// Incognito toggle. Read-only, account-agnostic static data; a parse/validation
/// failure in the embedded data file funnels the `BridgeError` through
/// [`to_ipc_error`] to `internal`.
#[tauri::command]
pub fn coupling_caveats() -> Result<Vec<CouplingCaveatVm>, IpcError> {
    keeper_matrix::bridges::coupling_caveats_catalog().map_err(|e| to_ipc_error(e.into()))
}

/// Back-paginate the open room's timeline (Story 3.9, pagination). Delegates to the
/// core, which fetches up to `numEvents` older events; they arrive back over the
/// room's existing timeline subscription (no second channel). Resolves with
/// whether the homeserver start of the room was reached (no more older history). A
/// room-not-found / no-open-timeline / SDK pagination failure funnels through
/// [`to_ipc_error`] to the retriable `TimelineUnavailable` so the boundary shows a
/// retriable inline error, not an infinite spinner.
#[tauri::command]
pub async fn paginate_backwards(
    state: State<'_, AppState>,
    account_id: String,
    room_id: String,
    view: u64,
    num_events: u16,
) -> Result<bool, IpcError> {
    state
        .accounts
        .paginate_backwards(&account_id, &room_id, view, num_events)
        .await
        .map_err(to_ipc_error)
}

/// The person asks for the open room's older history — the boundary's Retry, or
/// "Load earlier messages" where the window cannot scroll (102.6, R509). The ask
/// reaches the producer that owns the window's fill; what it brings and how it
/// ends ride on the timeline stream's pagination status. No open view of the
/// room funnels through [`to_ipc_error`] to the retriable `TimelineUnavailable`.
#[tauri::command]
pub async fn load_earlier_messages(
    state: State<'_, AppState>,
    account_id: String,
    room_id: String,
    view: u64,
) -> Result<(), IpcError> {
    state
        .accounts
        .load_earlier_messages(&account_id, &room_id, view)
        .await
        .map_err(to_ipc_error)
}

/// Subscribe to the open room's typing notifications (Story 3.9, typing, AD-8,
/// AD-14). Opens a `Channel`, streams a [`TypingBatch`] (the current set of *other*
/// members typing, each with a resolved display name) — an initial empty snapshot,
/// then a batch on every change — and returns the subscription id. The sink
/// forwards each batch to the channel; a closed channel drops the batch. Only
/// opaque user ids + display names cross IPC (NFR-9). A room-not-found / inactive
/// account funnels through [`to_ipc_error`] to `TimelineUnavailable`.
#[tauri::command]
pub async fn typing_subscribe(
    state: State<'_, AppState>,
    account_id: String,
    room_id: String,
    channel: Channel<TypingBatch>,
) -> Result<u64, IpcError> {
    let sink = Box::new(move |batch: TypingBatch| channel.send(batch).is_ok());
    state
        .accounts
        .subscribe_typing(&account_id, &room_id, sink)
        .await
        .map_err(to_ipc_error)
}

/// Unsubscribe exactly one typing subscription, aborting its backend producer task
/// and dropping the SDK typing event handler (AD-19). Idempotent.
#[tauri::command]
pub async fn typing_unsubscribe(
    state: State<'_, AppState>,
    account_id: String,
    subscription_id: u64,
) -> Result<(), IpcError> {
    state
        .accounts
        .unsubscribe_typing(&account_id, subscription_id)
        .await;
    Ok(())
}

/// Subscribe to the merged unified inbox across every restorable account (FR-18,
/// AD-20, Story 4.2 + 4.3 + 4.4). Activates each account, opens its room-list
/// stream, and partitions the recency-ordered merge into four [`InboxBatch`]
/// streams over one subscription: the Inbox window over `channel`, the Archive
/// window over `archive`, the Pins window over `pins`, and the Favorites window
/// over `favourites` (each a `Reset` window that updates as accounts sync or as
/// archive/pin/favourite state changes), and the Agents window over `agents`
/// (every agent session room and only there; an agents' control room is in no
/// window — UX-DR132). Returns the inbox subscription id — one
/// `inbox_unsubscribe` tears down all of them. Ordering and the split are
/// computed in `keeper-core::inbox`, never in JS. A stream-start failure funnels
/// through [`to_ipc_error`] to `SyncUnavailable`.
#[tauri::command]
// One parameter per window and snapshot channel: each is a distinct stream the
// frontend arms before invoking, so a struct would only hide the mapping.
#[allow(clippy::too_many_arguments)]
pub async fn inbox_subscribe(
    state: State<'_, AppState>,
    channel: Channel<InboxBatch>,
    archive: Channel<InboxBatch>,
    pins: Channel<InboxBatch>,
    favourites: Channel<InboxBatch>,
    spaces: Channel<SpacesSnapshot>,
    networks: Channel<NetworksSnapshot>,
) -> Result<u64, IpcError> {
    let inbox_sink = Box::new(move |batch: InboxBatch| channel.send(batch).is_ok());
    let archive_sink = Box::new(move |batch: InboxBatch| archive.send(batch).is_ok());
    let pins_sink = Box::new(move |batch: InboxBatch| pins.send(batch).is_ok());
    let favourites_sink = Box::new(move |batch: InboxBatch| favourites.send(batch).is_ok());
    // The aggregated Space list as a whole snapshot (Story 4.5).
    let spaces_sink = Box::new(move |snapshot: SpacesSnapshot| spaces.send(snapshot).is_ok());
    // The distinct-Networks list as a whole snapshot (Story 4.6).
    let networks_sink = Box::new(move |snapshot: NetworksSnapshot| networks.send(snapshot).is_ok());
    state
        .accounts
        .subscribe_inbox(
            &state.platform,
            inbox_sink,
            archive_sink,
            pins_sink,
            favourites_sink,
            spaces_sink,
            networks_sink,
        )
        .await
        .map_err(to_ipc_error)
}

/// Set (or clear) the ephemeral Space filter on the live merged inbox (Story 4.5,
/// FR-22). Delegates to the core, which pokes the live merger to re-emit all four
/// inbox windows narrowed to the selected Space's joined children (mirrors
/// `reorder_pins`). `account_id`/`space_id` are both present to set a filter, or
/// both `None` to clear it; the selection is `(account_id, space_id)` (ephemeral,
/// never persisted). Best-effort — a no-active-inbox case is a harmless no-op.
#[tauri::command]
pub async fn set_space_filter(
    state: State<'_, AppState>,
    account_id: Option<String>,
    space_id: Option<String>,
) -> Result<(), IpcError> {
    state
        .accounts
        .set_space_filter(account_id.zip(space_id))
        .await;
    Ok(())
}

/// Set (or clear) the ephemeral Network filter on the live merged inbox (Story 4.6,
/// FR-24). Delegates to the core, which pokes the live merger to re-emit all four
/// inbox windows narrowed to rooms bridged to the selected Network (mirrors
/// `set_space_filter`). `network` is `Some(name)` to set a filter (name-keyed,
/// cross-account), or `None` to clear it; the selection is ephemeral (never
/// persisted). Composes AND with any active Space filter. Best-effort — a
/// no-active-inbox case is a harmless no-op.
#[tauri::command]
pub async fn set_network_filter(
    state: State<'_, AppState>,
    network: Option<String>,
) -> Result<(), IpcError> {
    state.accounts.set_network_filter(network).await;
    Ok(())
}

/// Unsubscribe the merged inbox, aborting every per-account producer feeding it
/// (AD-20). Idempotent — a mismatched/unknown id is a no-op.
#[tauri::command]
pub async fn inbox_unsubscribe(
    state: State<'_, AppState>,
    subscription_id: u64,
) -> Result<(), IpcError> {
    state.accounts.unsubscribe_inbox(subscription_id).await;
    Ok(())
}

/// How many of the agents' old Matrix rooms the signed-in accounts are
/// still in (108.2, UX-DR-E108-2): they are hidden from every list, and
/// Settings › Agents offers *Leave old agent rooms* while any is left.
#[tauri::command]
pub async fn old_agent_rooms_get(
    state: State<'_, AppState>,
) -> Result<keeper_matrix::old_agent_rooms::OldAgentRoomsVm, IpcError> {
    Ok(state.accounts.old_agent_rooms().await)
}

/// *Leave old agent rooms* (UX-DR-E108-2): every one of them the signed-in
/// accounts are in is left, and the answer says how many were and what
/// could not be. Which rooms are the agents' and the sentences are core's.
#[tauri::command]
pub async fn old_agent_rooms_leave(
    state: State<'_, AppState>,
) -> Result<keeper_matrix::old_agent_rooms::OldAgentRoomsVm, IpcError> {
    Ok(state.accounts.leave_old_agent_rooms().await)
}
