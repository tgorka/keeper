//! Messages window (`messages.html`) command and Core API operation allowlists (D-53).

use keeper_runtime_api::Effect;

/// The commands the messages window (`messages.html`) invokes (D-53): what an
/// open chat does — read, write, send, mark read, its threads and its people, and
/// whether its account is connected, which says "Queued" there — a session's stone
/// on the map, the messages operations by name ([`MESSAGES_OPERATIONS`]) and the
/// error report. Not among them: the inbox and the bridges' health (Rust keeps
/// one subscription of each, the main window's), every account's drafts on other
/// devices (`draft_mirror_subscribe`: it hears its room's alone,
/// `room_drafts_subscribe`), making a group room (the New chat dialog's, in the
/// main window), signing out, backups, the local socket, accounts, settings,
/// approvals, files, and what only the map does (a person's rooms, a session's
/// links). `send_attachment_path` takes from it only a file it was given
/// ([`crate::attach_files`]): `attachment_pick` is how it asks for one, and no
/// `dialog` permission is its. `src/test/window-commands.test.ts` holds each
/// name to what uses it.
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
    "window_edits_look",
    "window_edits_open",
    "window_edits_told",
    "window_edits_counted",
    "window_report_edits",
];

/// The one main-only command another window invokes: the messages window is
/// keeper's own messenger, where the person writes and presses Send (D-53).
/// Every other window stays refused.
pub(crate) const MESSAGES_SENDS: &str = "send_text";

/// The reads of other modules the messages window dispatches, by name: the
/// sessions that list its room, and where their notes are on a drive.
pub(crate) const MESSAGES_OPERATIONS: &[&str] =
    &["app.domains", "files.ls", "graph.cypher", "graph.view_node"];

/// What records what the person did with a program's draft: Approvals', and so
/// keeper's main window's alone.
const MESSAGES_SETTLE: &str = "messages.settle";

/// Whether webview `label` may invoke `command` though it is [`super::main_only`].
pub(super) fn excepted(label: &str, command: &str) -> bool {
    label == crate::messages_window::LABEL && command == MESSAGES_SENDS
}

/// Whether the messages window may dispatch `id` listed as `effect` (D-53): what
/// waits for the person, which an open chat says, by name whatever the effect, and
/// [`MESSAGES_OPERATIONS`] while the catalogue lists them as reads.
pub(super) fn dispatches(id: &str, effect: Option<Effect>) -> bool {
    (super::MESSAGES_PERSONS.contains(&id) && id != MESSAGES_SETTLE)
        || (effect == Some(Effect::Read) && MESSAGES_OPERATIONS.contains(&id))
}
