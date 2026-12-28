//! Quick-capture window (`capture.html`) command allowlist.

/// The commands a quick-capture window (`capture.html`) invokes for the
/// capture flow: its draft and its window (open, close, hide, lock, keep on
/// top, list), the note it writes (open, read, save, close, report its
/// buffer), attaching a file to it through Rust's own file dialog
/// (`notes_attach_pick`: never a path the page names), the vaults and spaces
/// it shows, and the note editor's own reads (marks, tags, field names, link
/// targets and links, embeds). Everything else the note editor can reach —
/// reveal, export, open with, recordings, voices, renames, deletes, flags, a
/// vault switch — is refused there: those features fail closed in a capture
/// window.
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
    "window_edits_counted",
    "window_edits_look",
    "window_edits_open",
    "window_edits_told",
    "window_report_edits",
];
