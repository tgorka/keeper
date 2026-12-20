//! Which window may invoke which of keeper's own commands (journey E02 S4
//! security review, H3): one check in front of the one `generate_handler!`
//! registration, by the calling webview's label and the command's name.
//!
//! keeper builds no Tauri app manifest (`build.rs`), so an app command is not
//! scoped by a capability file: any webview that can reach the invoke path
//! (`core:default`) could call any `#[tauri::command]`. This gate closes that
//! in one place:
//!
//! - `main`, keeper's app window, invokes every command;
//! - every other window invokes only its own allowlist — a command added
//!   later is refused there until it is listed:
//!   - a journey window (`journey_window::is_journey_label`):
//!     [`JOURNEY_COMMANDS`], the Core API, its own window opener, the leaf
//!     viewer's two reads of the files cache and the error report; the shared
//!     viewer code it loads may ask more (notes, recordings), and is refused;
//!   - the print window (`print-*`): [`PRINT_COMMANDS`];
//!   - the voice pill (`voice`): [`VOICE_COMMANDS`], none;
//!   - a quick-capture window (`keeper_core::capture::is_capture_label`):
//!     [`CAPTURE_COMMANDS`];
//!   - any other label: nothing.
//!
//! Each list is what that window's page can invoke —
//! `scripts/window-commands.ts` walks its entry's imports — less the families
//! [`main_only`] names (the local socket, approvals and decisions, backups and
//! recovery keys, accounts and sign-out, providers, deletion, writes into a
//! synced folder, sending text, settings writes): those stay keeper's app
//! window's even where shared code can reach them.
//! `src/test/window-commands.test.ts` holds each list to its page.
//!
//! A refused invoke is rejected before the command runs with
//! `{code: "REFUSED", reason: "window_refused"}`; the log line names the
//! command and the window label, never an argument.
//!
//! The complete scoping — a generated app manifest with one allow-list per
//! window class — is owed (the story plan's residual list).

use keeper_runtime_api::{Effect, OperationSpec};
use serde::Serialize;

use crate::core_ipc::CoreError;

/// The commands a journey window invokes: nothing else reaches it.
pub(crate) const JOURNEY_COMMANDS: &[&str] = &[
    "core_call",
    "core_watch",
    "core_cancel",
    "core_describe",
    "journey_open_window",
    "files_readonly_get",
    "files_readonly_text",
    "frontend_error_report",
];

/// The commands the print window (`print.html`) invokes.
pub(crate) const PRINT_COMMANDS: &[&str] = &["frontend_error_report", "sync_read_text"];

/// The commands the voice pill (`voice.html`) invokes: none, it only listens.
pub(crate) const VOICE_COMMANDS: &[&str] = &[];

/// The commands a quick-capture window (`capture.html`, the note editor)
/// invokes, less [`main_only`]'s families.
pub(crate) const CAPTURE_COMMANDS: &[&str] = &[
    "dictionary_accept_suggestion",
    "dictionary_term_delete",
    "dictionary_term_save",
    "dictionary_terms",
    "frontend_error_report",
    "graph_edit",
    "graph_intent_dismiss",
    "graph_neighbourhood",
    "graph_node_of_note",
    "graph_suggest",
    "media_block_check",
    "media_block_clip",
    "media_block_compose",
    "media_block_edit",
    "media_block_find_marker",
    "media_block_for_embed",
    "media_block_record_started",
    "media_block_recording",
    "media_block_resolve",
    "media_block_schema",
    "media_block_sources",
    "notes_attach_sources",
    "notes_backlinks",
    "notes_body_read",
    "notes_buffer_report",
    "notes_capture_close",
    "notes_capture_draft",
    "notes_capture_hide",
    "notes_capture_open",
    "notes_capture_set_always_on_top",
    "notes_capture_set_locked",
    "notes_capture_show",
    "notes_capture_windows",
    "notes_close",
    "notes_create",
    "notes_csv_from_table",
    "notes_csv_read",
    "notes_csv_set_cell",
    "notes_delete",
    "notes_delete_plan",
    "notes_diff",
    "notes_embed_paths",
    "notes_embed_read",
    "notes_embed_write",
    "notes_export",
    "notes_field_vocabulary",
    "notes_forwardlinks",
    "notes_gallery",
    "notes_hide_service_files_get",
    "notes_history",
    "notes_include_private_get",
    "notes_journal_today",
    "notes_link_targets",
    "notes_mark_read",
    "notes_note_marks",
    "notes_rename",
    "notes_resolve_conflict",
    "notes_resolve_link",
    "notes_restore_revision",
    "notes_reveal",
    "notes_save",
    "notes_set_flag",
    "notes_space_park",
    "notes_space_save",
    "notes_space_touch",
    "notes_spaces",
    "notes_table_from_csv",
    "notes_tag_tree",
    "notes_template_update_apply",
    "notes_template_update_preview",
    "notes_tree",
    "notes_vault_active",
    "notes_vault_set_active",
    "notes_vaults",
    "notes_widget",
    "notes_widget_move",
    "open_camera_settings",
    "open_microphone_settings",
    "open_screen_recording_settings",
    "recording_acknowledge",
    "recording_capture_sources_get",
    "recording_destination_profiles",
    "recording_linked_note",
    "recording_list_sources",
    "recording_meta_update",
    "recording_note_stub",
    "recording_note_stub_dismiss",
    "recording_note_stub_save",
    "recording_note_targets",
    "recording_notes_adopt_media_block",
    "recording_open_path",
    "recording_path_preview",
    "recording_permission",
    "recording_remove",
    "recording_remove_preview",
    "recording_retitle",
    "recording_session_meta",
    "recording_session_summary",
    "recording_settings_get",
    "recording_start",
    "recording_status",
    "recording_stop",
    "recovered_session_acknowledge",
    "recovered_sessions_list",
    "request_camera_permission",
    "request_microphone_permission",
    "request_screen_recording_permission",
    "reveal_path",
    "search_recordings",
    "sessions_file_rename",
    "sync_browse",
    "sync_export_entry",
    "sync_export_pdf",
    "sync_open_entry",
    "sync_read_document",
    "sync_read_frontmatter",
    "sync_read_text",
    "tags_vocabulary",
    "transcript_add_speaker",
    "transcript_assign_speaker",
    "transcript_clip",
    "transcript_edit_utterance",
    "transcript_insert_utterance",
    "transcript_media",
    "transcript_merge_speakers",
    "transcript_read",
    "transcript_reassign_utterance",
    "transcript_rename_speaker",
    "transcript_split_utterance",
    "transcription_cancel",
    "transcription_models_available",
    "transcription_models_fetch",
    "transcription_start",
    "transcription_status",
    "voices_people",
    "voices_people_merge",
    "voices_person_delete",
    "voices_person_rename",
    "voices_person_set_self",
];

/// Whether `command` is one only keeper's app window may invoke.
#[must_use]
pub(crate) fn main_only(command: &str) -> bool {
    const PREFIXES: &[&str] = &["wire_", "backup_", "account_", "provider_", "sync_write"];
    const EXACT: &[&str] = &[
        "sign_out",
        "delete_account_archive",
        "files_delete",
        "files_delete_plan",
        "send_text",
    ];
    if EXACT.contains(&command) || PREFIXES.iter().any(|p| command.starts_with(p)) {
        return true;
    }
    if command.contains("approval") || command.contains("recovery") || command.ends_with("_decide")
    {
        return true;
    }
    // Settings writes, but the capture window's own placement and lock.
    command.ends_with("_set") && !command.starts_with("notes_capture_")
}

/// The allowlist of webview `label`, a window other than `main`: empty for a
/// label keeper does not build.
#[must_use]
pub(crate) fn allowlist(label: &str) -> &'static [&'static str] {
    if crate::journey_window::is_journey_label(label) {
        JOURNEY_COMMANDS
    } else if label.starts_with("print-") {
        PRINT_COMMANDS
    } else if label == "voice" {
        VOICE_COMMANDS
    } else if keeper_core::capture::is_capture_label(label) {
        CAPTURE_COMMANDS
    } else {
        &[]
    }
}

/// Whether webview `label` may invoke `command`: `main` everything, any other
/// window its [`allowlist`], never a [`main_only`] family.
#[must_use]
pub(crate) fn admits(label: &str, command: &str) -> bool {
    if crate::core_ipc::is_main_window(label) {
        return true;
    }
    !main_only(command) && allowlist(label).contains(&command)
}

/// The rejection a refused invoke answers.
#[derive(Clone, Debug, Serialize)]
pub(crate) struct WindowRefused {
    code: &'static str,
    reason: &'static str,
    message: &'static str,
    retryable: bool,
}

pub(crate) const REFUSED: WindowRefused = WindowRefused {
    code: "REFUSED",
    reason: "window_refused",
    message: "this window does not reach this part of keeper",
    retryable: false,
};

/// Run `handler` for `invoke` when its window may invoke its command, else
/// reject it unrun. Answers what Tauri's handler contract answers: whether
/// the command was handled.
pub(crate) fn gate<R: tauri::Runtime>(
    invoke: tauri::ipc::Invoke<R>,
    handler: &dyn Fn(tauri::ipc::Invoke<R>) -> bool,
) -> bool {
    let command = invoke.message.command();
    let label = invoke.message.webview_ref().label();
    if admits(label, command) {
        return handler(invoke);
    }
    tracing::warn!(command, window = label, "ipc: a window's invoke refused");
    invoke.resolver.reject(REFUSED);
    true
}

/// The modules whose `read` operations a journey window dispatches: the
/// domains it lists, the links it resolves and the river it walks.
pub(crate) const DETACHED_READ_MODULES: &[&str] = &["app", "link", "graph"];

/// The writes a journey window dispatches: the inspector's edit of a node.
pub(crate) const DETACHED_WRITES: &[&str] = &["graph.edit"];

/// Whether webview `label` may dispatch `spec` (journey E02 S4 security
/// review, H2): keeper's app window dispatches every operation as the
/// person; a journey window only the `read` operations of
/// [`DETACHED_READ_MODULES`] and the writes [`DETACHED_WRITES`] lists —
/// never a `decide`, `secret` or `present`; any other window nothing.
pub(crate) fn admit_operation(label: &str, spec: &OperationSpec) -> Result<(), CoreError> {
    if crate::core_ipc::is_main_window(label) {
        return Ok(());
    }
    if !crate::core_ipc::is_core_window(label) {
        return Err(crate::core_ipc::window_refused());
    }
    let module = spec
        .id
        .split_once('.')
        .map_or(spec.id, |(module, _)| module);
    let admitted = match spec.effect {
        Effect::Read => DETACHED_READ_MODULES.contains(&module),
        Effect::Write => DETACHED_WRITES.contains(&spec.id),
        Effect::Present | Effect::Decide | Effect::Secret => false,
    };
    if admitted {
        Ok(())
    } else {
        Err(crate::core_ipc::window_refused())
    }
}

/// [`admit_operation`] for the operation the live catalogue listed; an id it
/// does not list is left to `core_ipc`'s dispatch to answer.
pub(crate) fn admit_spec(label: &str, listed: Option<&OperationSpec>) -> Result<(), CoreError> {
    listed.map_or(Ok(()), |spec| admit_operation(label, spec))
}

/// `handler` behind [`gate`]: what `lib.rs` registers.
pub(crate) fn gated<R, F>(
    handler: F,
) -> impl Fn(tauri::ipc::Invoke<R>) -> bool + Send + Sync + 'static
where
    R: tauri::Runtime,
    F: Fn(tauri::ipc::Invoke<R>) -> bool + Send + Sync + 'static,
{
    move |invoke| gate(invoke, &handler)
}

#[cfg(test)]
#[path = "window_gate_tests.rs"]
mod tests;
