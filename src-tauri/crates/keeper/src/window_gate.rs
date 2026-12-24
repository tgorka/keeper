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
//! - every other window invokes only its own explicit allowlist — a command
//!   added later is refused there until it is listed:
//!   - a journey window (`journey_window::is_journey_label`):
//!     [`JOURNEY_COMMANDS`], the Core API, its own window opener and the
//!     companion's, the holding and closing of itself, the leaf
//!     viewer's three reads of the files cache (`files_readonly_get`,
//!     `files_readonly_text`, `files_readonly_bytes`), the publishing of a
//!     settings file saved there, the map's own flags and kept searches on
//!     this device (`journey_places_get`, `journey_places_change`,
//!     `journey_places_watch`), the opening of what a node names outside keeper
//!     (`source_open`, which takes a node and no address, and
//!     `source_ask_again`), where the file it shows is from and which of its two
//!     texts a person keeps (`connection_origin`, and `connection_keep`, which
//!     asks the connection's runner and writes nothing) and the error report;
//!   - the print window (`print-*`): [`PRINT_COMMANDS`];
//!   - the voice pill (`voice`): [`VOICE_COMMANDS`], none;
//!   - a quick-capture window (`keeper_core::capture::is_capture_label`):
//!     [`CAPTURE_COMMANDS`], the capture flow only;
//!   - the messages window (`messages_window::LABEL`): [`MESSAGES_COMMANDS`],
//!     what an open chat does, [`MESSAGES_SENDS`] of a main-only family among
//!     them (D-53);
//!   - any other label: nothing.
//!
//! Each list must be a subset of what that window's page can invoke —
//! `scripts/window-commands.ts` walks its entry's imports with the TypeScript
//! compiler API — and holds nothing of the families [`main_only`] names (the
//! local socket, approvals and decisions, backups and recovery keys, accounts
//! and sign-out, providers, deletion, writes into a synced folder, sending
//! text, settings writes). What a page can reach beyond its list (the shared
//! note editor and viewers) is refused in that window by design.
//! `src/test/window-commands.test.ts` holds each list to its page.
//!
//! A refused invoke is rejected before the command runs with
//! `{code: "REFUSED", reason: "window_refused"}`; the log line names the
//! command and the window label, never an argument.
//!
//! The complete scoping — a generated app manifest with one allow-list per
//! window class — is owed (the story plan's residual list).

use keeper_runtime_api::Effect;
use serde::Serialize;

use crate::core_ipc::CoreError;

/// The commands a journey window invokes: nothing else reaches it.
pub(crate) const JOURNEY_COMMANDS: &[&str] = &[
    "core_call",
    "core_watch",
    "core_cancel",
    "core_describe",
    "journey_open_window",
    "journey_hold_close",
    "journey_close",
    "companion_open",
    "companion_open_pinned",
    "companion_pinned_get",
    "files_readonly_get",
    "files_readonly_text",
    "files_readonly_bytes",
    "settings_publish",
    "settings_publication",
    "journey_places_get",
    "journey_places_change",
    "journey_places_watch",
    "source_open",
    "source_ask_again",
    "connection_origin",
    "connection_keep",
    "ui_open_files_in_window_get",
    "frontend_error_report",
];

/// The commands the print window (`print.html`) invokes.
pub(crate) const PRINT_COMMANDS: &[&str] = &["frontend_error_report", "sync_read_text"];

/// The commands the voice pill (`voice.html`) invokes: none, it only listens.
pub(crate) const VOICE_COMMANDS: &[&str] = &[];

/// The commands a quick-capture window (`capture.html`) invokes for the
/// capture flow: its draft and its window (open, close, hide, lock, keep on
/// top, list), the note it writes (open, read, save, close, report its
/// buffer), attaching a file to it through Rust's own file dialog
/// (`notes_attach_pick`: never a path the page names), the vaults and spaces
/// it shows, and the
/// note editor's own reads (marks, tags, field names, link targets and
/// links, embeds). Everything else the note editor can reach — reveal,
/// export, open with, recordings, voices, renames, deletes, flags, a vault
/// switch — is refused there: those features fail closed in a capture window.
pub(crate) const CAPTURE_COMMANDS: &[&str] = &[
    "frontend_error_report",
    "notes_attach_pick",
    "notes_body_read",
    "notes_buffer_report",
    "notes_capture_close",
    "notes_capture_draft",
    "notes_capture_hide",
    "notes_capture_open",
    "notes_capture_set_always_on_top",
    "notes_capture_set_locked",
    "notes_capture_windows",
    "notes_close",
    "notes_embed_paths",
    "notes_embed_read",
    "notes_field_vocabulary",
    "notes_link_targets",
    "notes_note_marks",
    "notes_open",
    "notes_resolve_link",
    "notes_save",
    "notes_set_fields",
    "notes_spaces",
    "notes_tag_tree",
    "notes_vault_active",
    "notes_vaults",
];

/// The commands the messages window (`messages.html`) invokes (D-53): what an
/// open chat does — read, write, send, mark read, its threads and its people, and
/// whether its account is connected, which says "Queued" there — a session's stone
/// on the map, the messages operations by name
/// ([`MESSAGES_OPERATIONS`]) and the error report. Not among them: the inbox and
/// the bridges' health (Rust keeps one subscription of each, the main window's),
/// every account's drafts on other devices (`draft_mirror_subscribe`: it hears its
/// room's alone, `room_drafts_subscribe`), making a group room (the New chat
/// dialog's, in the main window), signing out, backups, the local socket, accounts,
/// settings, approvals, files, and what only the map does (a person's rooms, a
/// session's links). `send_attachment_path` takes from it only a file it was given
/// ([`crate::attach_files`]): `attachment_pick` is how it asks for one, and no
/// `dialog` permission is its. `src/test/window-commands.test.ts` holds each name
/// to what uses it.
pub(crate) const MESSAGES_COMMANDS: &[&str] = &[
    "attachment_pick",
    "cancel_held_send",
    "cancel_send",
    "chat_command_preview",
    "chat_inline_preview",
    "clear_draft_mirror",
    "connection_status_subscribe",
    "connection_status_unsubscribe",
    "conversation_room",
    "core_call",
    "coupling_caveats",
    "delete_draft",
    "delete_message",
    "edit_history_get",
    "edit_message",
    "frontend_error_report",
    "get_draft",
    "incognito_get",
    "incognito_set_chat",
    "journey_open_window",
    "load_earlier_messages",
    "load_remote_draft",
    "mark_room_read",
    "messages_close",
    "messages_close_heard",
    "messages_leaving",
    "messages_ready",
    "mirror_draft",
    "paginate_backwards",
    "palette_query",
    "release_receipt",
    "resolve_timeline_event_key",
    "room_drafts_subscribe",
    "room_invite",
    "room_leave",
    "room_network_label",
    "room_people",
    "room_person_remove",
    "room_rename",
    "room_set_topic",
    "room_uris",
    "rooms_at",
    "send_attachment_bytes",
    "send_attachment_path",
    "send_emote",
    "send_reply",
    "send_reply_to_event",
    "send_retry",
    "send_text",
    "set_draft",
    "set_typing",
    "subscribe_outbox",
    "thread_subscribe",
    "timeline_subscribe",
    "timeline_unsubscribe",
    "toggle_reaction",
    "typing_subscribe",
    "typing_unsubscribe",
    "unsubscribe_outbox",
];

/// The one main-only command another window invokes: the messages window is
/// keeper's own messenger, where the person writes and presses Send (D-53).
/// Every other window stays refused.
pub(crate) const MESSAGES_SENDS: &str = "send_text";

/// Whether webview `label` may invoke `command` though it is [`main_only`].
fn excepted(label: &str, command: &str) -> bool {
    label == crate::messages_window::LABEL && command == MESSAGES_SENDS
}

/// Whether `command` is one only keeper's app window may invoke, but for the
/// messages window's [`MESSAGES_SENDS`].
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
    } else if label == crate::messages_window::LABEL {
        MESSAGES_COMMANDS
    } else {
        &[]
    }
}

/// Whether webview `label` may invoke `command`: `main` everything, any other
/// window its [`allowlist`], never a [`main_only`] family but for the one named
/// exception ([`MESSAGES_SENDS`]).
#[must_use]
pub(crate) fn admits(label: &str, command: &str) -> bool {
    if crate::core_ipc::is_main_window(label) {
        return true;
    }
    (!main_only(command) || excepted(label, command)) && allowlist(label).contains(&command)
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

/// The reads of other modules a journey window dispatches, by name: where the
/// file it shows is on its drive, for a rename, a deletion or a new file
/// beside it, which versions it had, and what the server says of a drive, for
/// what may be added to it (D-93).
pub(crate) const DETACHED_READS: &[&str] = &[
    "accounts.domains",
    "files.compare",
    "files.drives",
    "files.ls",
    "files.versions",
];

/// The writes a journey window dispatches: the inspector's edit of a node,
/// and what the person does there with the drive's own files (owner,
/// 2026-12-21) — saving the document it shows, an older version of it put back
/// (as a save, so it may be where a save may), a name for a version, a new file,
/// a copy or a folder, a rename, the deletion of one entry. The recursive deletion of a folder is the
/// `files_delete` command, `main`'s alone; `files.put` there carries its bytes
/// ([`admit_input`]).
pub(crate) const DETACHED_WRITES: &[&str] = &[
    "files.copy",
    "files.delete",
    "files.mkdir",
    "files.move",
    "files.put",
    "files.restore",
    "graph.edit",
    "graph.edit_version",
];

/// The companion module's operations as the gate names them (CO/AD-4): its
/// contract's on macOS and Linux, where it is composed; elsewhere the same
/// names, which no catalogue there lists, so the rules below still hold.
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(crate) use keeper_companion_api::{
    DETACHED_ATLAS as COMPANION_ATLAS, MODULE as COMPANION, NATIVE_ONLY as COMPANION_NATIVE,
};
#[cfg(not(any(target_os = "macos", target_os = "linux")))]
pub(crate) const COMPANION: &str = "companion";
#[cfg(not(any(target_os = "macos", target_os = "linux")))]
pub(crate) const COMPANION_NATIVE: &[&str] = &["companion.window", "companion.window_sign_in"];
#[cfg(not(any(target_os = "macos", target_os = "linux")))]
pub(crate) const COMPANION_ATLAS: &[&str] = &[];

/// The messages module's id and its person's operations as the gate names them
/// (D-53), as the companion's above.
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(crate) use keeper_messages_api::{MODULE as MESSAGES, PERSONS_WINDOWS as MESSAGES_PERSONS};
#[cfg(not(any(target_os = "macos", target_os = "linux")))]
pub(crate) const MESSAGES: &str = "messages";
#[cfg(not(any(target_os = "macos", target_os = "linux")))]
pub(crate) const MESSAGES_PERSONS: &[&str] = &[];

/// The reads of other modules the messages window dispatches, by name: the
/// sessions that list its room, and where their notes are on a drive.
pub(crate) const MESSAGES_OPERATIONS: &[&str] =
    &["app.domains", "files.ls", "graph.cypher", "graph.view_node"];

/// What records what the person did with a program's draft: Approvals', and so
/// keeper's main window's alone.
const MESSAGES_SETTLE: &str = "messages.settle";

/// Whether the messages window may dispatch `id` listed as `effect` (D-53): what
/// waits for the person, which an open chat says, by name whatever the effect, and
/// [`MESSAGES_OPERATIONS`] while the catalogue lists them as reads.
fn messages_window_dispatches(id: &str, effect: Option<Effect>) -> bool {
    (MESSAGES_PERSONS.contains(&id) && id != MESSAGES_SETTLE)
        || (effect == Some(Effect::Read) && MESSAGES_OPERATIONS.contains(&id))
}

/// Whether `id` is an operation no webview may dispatch, keeper's app window
/// included: where the companion window goes and the one-time code that signs
/// it in are keeper's own native opener's (CO/AD-4, CO/AD-8).
#[must_use]
pub(crate) fn never_a_webviews(id: &str) -> bool {
    COMPANION_NATIVE.contains(&id)
}

/// Whether `id` may be called as the person through `core_ipc::person_call`,
/// whose answer reaches a webview: one that is [`never_a_webviews`] never is.
pub(crate) fn admit_person_call(id: &str) -> Result<(), CoreError> {
    if never_a_webviews(id) {
        Err(crate::core_ipc::window_refused())
    } else {
        Ok(())
    }
}

/// Whether `id` may be called through `core_ipc::native_call`, whose answer
/// stays in this process: exactly what is [`never_a_webviews`], so the way
/// past `person_call` leads to nothing else.
#[cfg(any(target_os = "macos", target_os = "linux"))]
pub(crate) fn admit_native_call(id: &str) -> Result<(), CoreError> {
    if never_a_webviews(id) {
        Ok(())
    } else {
        Err(crate::core_ipc::window_refused())
    }
}

/// Whether webview `label` may dispatch `id` with `input`: a journey window
/// shows what other people and agents wrote, so it never names a file of this
/// device for keeper to read (`files.put`'s `file`), only the bytes it holds.
pub(crate) fn admit_input(
    label: &str,
    id: &str,
    input: &serde_json::Value,
) -> Result<(), CoreError> {
    let names_a_path = id == "files.put" && input.get("file").is_some_and(|f| !f.is_null());
    if names_a_path && !crate::core_ipc::is_main_window(label) {
        return Err(crate::core_ipc::window_refused());
    }
    Ok(())
}

/// Whether webview `label` may dispatch operation `id`, whose effect the
/// transport's catalogue lists as `effect` (journey E02 S4 security review,
/// H2; daemon mode, D2.3): keeper's app window dispatches every operation as
/// the person; a journey window only the `read` operations of
/// [`DETACHED_READ_MODULES`], those of [`DETACHED_READS`] and the writes [`DETACHED_WRITES`] lists — never
/// a `decide`, `secret` or `present`; any other window nothing. An operation
/// the catalogue does not list, or lists with an effect this build does not
/// know (`None`), is refused to every window but `main`: fail closed. The
/// same rule holds in process and over `keeperd`'s pair — the effect is read
/// from whichever catalogue the call travels to.
///
/// The companion (CO/AD-4) is decided by name, before any effect:
/// its window's two are refused to every webview, `main` included, before
/// `main`'s exemption ([`never_a_webviews`]); a journey window — the detached
/// Atlas — dispatches exactly the companion operations its contract lists
/// (`DETACHED_ATLAS`: status, threads, next, organize, save), whatever their
/// effect, and no other.
///
/// So are the messages (D-53): a program's own operation, `messages.draft`, is
/// refused to every window, `main` included — a page that could leave a draft
/// could forge a program's — the other three are the main window's, and a journey
/// window dispatches none. The messages window dispatches the two of them that only
/// read ([`MESSAGES_SETTLE`] is not) and [`MESSAGES_OPERATIONS`], and nothing else.
pub(crate) fn admit_effect(label: &str, id: &str, effect: Option<Effect>) -> Result<(), CoreError> {
    let module = id.split_once('.').map_or(id, |(module, _)| module);
    if never_a_webviews(id) || (module == MESSAGES && !MESSAGES_PERSONS.contains(&id)) {
        return Err(crate::core_ipc::window_refused());
    }
    if crate::core_ipc::is_main_window(label) {
        return Ok(());
    }
    if label == crate::messages_window::LABEL {
        return if messages_window_dispatches(id, effect) {
            Ok(())
        } else {
            Err(crate::core_ipc::window_refused())
        };
    }
    if !crate::core_ipc::is_core_window(label) || module == MESSAGES {
        return Err(crate::core_ipc::window_refused());
    }
    if module == COMPANION {
        return if COMPANION_ATLAS.contains(&id) {
            Ok(())
        } else {
            Err(crate::core_ipc::window_refused())
        };
    }
    let admitted = match effect {
        Some(Effect::Read) => {
            DETACHED_READ_MODULES.contains(&module) || DETACHED_READS.contains(&id)
        }
        Some(Effect::Write) => DETACHED_WRITES.contains(&id),
        Some(Effect::Present | Effect::Decide | Effect::Secret) | None => false,
    };
    if admitted {
        Ok(())
    } else {
        Err(crate::core_ipc::window_refused())
    }
}

/// The [`Effect`] a catalogue entry names (`keeperd`'s, over the pair), or
/// `None` for a name this build does not know.
#[must_use]
pub(crate) fn effect_named(name: &str) -> Option<Effect> {
    [
        Effect::Read,
        Effect::Present,
        Effect::Write,
        Effect::Decide,
        Effect::Secret,
    ]
    .into_iter()
    .find(|effect| effect.as_str() == name)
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
