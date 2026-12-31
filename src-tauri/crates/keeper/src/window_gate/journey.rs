//! Journey window (`journey-*`) command and Core API operation allowlists.

/// The commands a journey window invokes: nothing else reaches it.
pub(crate) const JOURNEY_COMMANDS: &[&str] = &[
    "core_call",
    "core_watch",
    "core_cancel",
    "core_describe",
    "journey_open_window",
    "journey_hold_close",
    "journey_close",
    "window_claim_text",
    "window_edits_counted",
    "window_edits_look",
    "window_edits_open",
    "window_edits_told",
    "window_report_edits",
    "window_unclaim_text",
    "companion_open",
    "companion_open_pinned",
    "companion_pinned_get",
    "dictation_start",
    "dictation_stop",
    "dictation_cancel",
    "files_readonly_get",
    "files_readonly_text",
    "files_readonly_bytes",
    "files_unreadable_drafts",
    "settings_publish",
    "settings_publication",
    "journey_places_get",
    "journey_places_change",
    "journey_places_watch",
    "journey_history_get",
    "journey_history_change",
    "journey_history_watch",
    "source_open",
    "source_ask_again",
    "connection_origin",
    "connection_keep",
    "ui_open_files_in_window_get",
    "frontend_error_report",
];

/// The modules whose `read` operations a journey window dispatches: the
/// domains it lists, the links it resolves and the river it walks.
pub(crate) const DETACHED_READ_MODULES: &[&str] = &["app", "link", "graph"];

/// The reads of other modules a journey window dispatches, by name: where the
/// file it shows is on its drive, for a rename, a deletion or a new file
/// beside it, which versions it had, and what the server says of a drive, for
/// what may be added to it (D-93). `files.get` answers which revision that file
/// is, so that a save knows what it is made over; it writes no copy anywhere
/// from here ([`super::admit_input`]).
pub(crate) const DETACHED_READS: &[&str] = &[
    "accounts.domains",
    "files.compare",
    "files.drives",
    "files.get",
    "files.ls",
    "files.versions",
];

/// The writes a journey window dispatches: the inspector's edit of a node,
/// and what the person does there with the drive's own files (owner,
/// 2026-12-21) — saving the document it shows, an older version of it put back
/// (as a save, so it may be where a save may), a name for a version, a new file,
/// a copy or a folder, a rename, the deletion of one entry. The recursive deletion
/// of a folder is the `files_delete` command, `main`'s alone; `files.put` there
/// carries its bytes ([`super::admit_input`]).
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

/// The live editing of the file a journey window shows (CV/AD-12, KB/AD-1), by
/// name: the catalogue lists most of it as `decide`, which this window has none
/// of otherwise. All of it is of one open file and of the person's own typing.
pub(crate) const DETACHED_LIVE: &[&str] = &[
    "files.live_checkpoint",
    "files.live_edit",
    "files.live_follow",
    "files.live_join",
    "files.live_leave",
    "files.live_presence",
    "files.live_redo",
    "files.live_undo",
];
