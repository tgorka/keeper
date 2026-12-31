//! Thin Tauri IPC commands and shell glue for screen & audio recording,
//! delegating capture ports and Tauri-free session logic to `keeper-recorder`.

use std::collections::{BTreeSet, HashSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

#[cfg(desktop)]
use chrono::DateTime;
use chrono::Local;
use keeper_core::error::{CoreError, RecordingError};
use keeper_core::platform::Platform;
#[cfg(desktop)]
use keeper_core::vm::RecordingDestinationKind;
use keeper_core::vm::{
    HotkeyVm, IpcError, IpcErrorCode, RecordingCaptureSourcesPatchVm, RecordingCaptureSourcesVm,
    RecordingDurabilityVm, RecordingFilterVm, RecordingNoteStubVm, RecordingNoteTargetVm,
    RecordingPathPreviewVm, RecordingPermissionVm, RecordingProfileVm, RecordingSearchVm,
    RecordingSessionMetaVm, RecordingSettingsVm, RecordingSourcesVm, RecordingStatusVm,
    RecordingSummaryVm, RecordingTargetVm, RecordingUiState, ScreenRecordingAccess, TccPermission,
};
#[cfg(desktop)]
use keeper_notes::frontmatter::Frontmatter;
#[cfg(desktop)]
use keeper_notes::recording_note::{self, NoteStub, SessionFacts};
#[cfg(desktop)]
use keeper_notes::NotesError;
use keeper_recorder::destination::{
    destination_profile_vms, effective_path_template, effective_recording_destination,
    read_capture_sources, read_recording_settings, resolve_destination_dir, write_capture_sources,
    write_recording_settings, DestinationProfileTable, MissedDestination, RecordingDestination,
};
#[cfg(desktop)]
use keeper_recorder::destination::{
    nearest_existing_ancestor, DestinationProfileRow, RecordingsPlace,
};
#[cfg(desktop)]
use keeper_recorder::durability::index_retitled_session_on;
use keeper_recorder::durability::{
    begin_recording_sync, with_disk_figures, RecordingArchivePort, RecordingArchiveSession,
    RecordingDurabilityReader, RecordingSyncPort, RecordingSyncSession, SegmentDurability,
    WriterChannelArchive,
};
use keeper_recorder::error::{plain_lock, status_lock};
#[cfg(desktop)]
use keeper_recorder::roots::{contained_recording_path, retitle_where_it_is};
use keeper_recorder::roots::{
    follow_default_folder, recording_note_targets_in, recordings_index_steps, recordings_roots,
    search_recordings_in, RecordingsIndexGate, RecordingsIndexStep, RecordingsIndexTrigger,
    RecordingsRootPlan,
};
use keeper_recorder::session::{
    compose_path_preview, create_session_folder, destination_writable, preview_render_ctx,
    segment_ledger_entry, session_media_seed,
};
#[cfg(desktop)]
use keeper_recorder::session::{
    is_same_directory, manifest_summary, recording_session_live_error, scan_recovered_sessions,
    session_acknowledgement_key, session_relative_key,
};
use keeper_recorder::silence::SilentTime;
use keeper_recorder::status::{
    apply_disk_guard_action, fail_recording_snapshot, fold_recording_event, resolve_capture_target,
    LiveFolderReservation, DISK_GUARD_POLL,
};
#[cfg(desktop)]
use keeper_recorder::status::{QUIT_FINALIZE_TIMEOUT, QUIT_KILL_JOIN_TIMEOUT};
use keeper_recorder::writers::Writers;
use keeper_recorder::{PauseControl, QuietAlarm};
#[cfg(desktop)]
use keeper_recordings::archive_recordings::recordings::relative_session_path;
use keeper_recordings::archive_recordings::recordings::DurabilityProbe;
use keeper_recordings::archive_recordings::RecordingsArchiveExt as _;
use keeper_recordings::recording::path_template::PathTemplate;
use keeper_recordings::recording::{
    evaluate_destination, plan_disk_guard_action, recover_orphaned_sessions,
    resolve_recording_permission, resolve_screen_recording_access, resolve_source_access, Asked,
    CameraSelection, DiskGuardLatch, HeldSession, ManifestStatus, MicSelection, Recorder,
    RecordingEvent, RecordingSession, SessionDevices, SessionManifest, SessionParams, SessionState,
    Unfinished, Writer, RECORDING_MIN_FREE_BYTES, RECORDING_WARN_FREE_BYTES,
};
use keeper_recordings::session_lock::SessionLock;
use keeper_telemetry::MicLossCause;
use serde::Serialize;
use tauri::State;
use ts_rs::TS;

#[cfg(desktop)]
use super::state::Ended;
use super::state::{
    in_place, now_ms, off_async_runtime, slot_lock, to_ipc_error, AppState, Driver, RecordingRun,
};
use crate::recording_audio::SessionClock;

/// Open the sync half of a session, wiring `keeper-files` drives through [`FilesRecordingSync`].
pub(crate) fn open_recording_sync(
    destination: &RecordingDestination,
    media_extension: &str,
    port: Option<Arc<dyn RecordingSyncPort>>,
) -> Option<RecordingSyncSession> {
    let profile_id = destination.profile_id.as_deref()?;
    let port = if profile_id.starts_with(keeper_files_api::roles::DRIVE_ID_PREFIX) {
        Some(Arc::new(FilesRecordingSync) as Arc<dyn RecordingSyncPort>)
    } else {
        port
    };
    begin_recording_sync(destination, media_extension, port)
}

/// Search the recordings archive for the Recordings browser (Story 42.3,
/// FR-141, UX-DR50).
///
/// [`search_archive`]'s shape, deliberately: this is the same question about a
/// different table, and a user who has learned how search behaves in one
/// surface has learned it in both. So — a fresh READ-ONLY `archive.db`
/// connection per query (WAL admits concurrent readers, so browsing never
/// touches the recorder's writer and works with no session and no network), the
/// tauri-free Story 42.2 engine behind a `Vm` seam, and failures through the
/// one [`to_ipc_error`] funnel.
///
/// **An absent `archive.db` is an empty result, not an error dialog.** A
/// machine that has never recorded anything has no archive to open, and
/// `SQLITE_OPEN_READ_ONLY` on a missing file is `SQLITE_CANTOPEN` — a
/// first-run failure the user can neither understand nor act on. The frontend
/// tells "nothing recorded yet" from "nothing matches this filter" from the
/// filter it sent, which is the only place both facts are known.
///
/// Every recordings root keeper follows is resolved here ([`followed_recordings_roots`])
/// and each row's absolute path composed from the one it was recorded under, so no
/// frontend surface ever joins a root to a subfolder (AD-65) and Reveal cannot open
/// a folder the recorder would not have written to.
///
/// Returns the page AND the archive-wide count (Story 44.11): the page has
/// always stopped at `recordings_fts::DEFAULT_LIMIT`, and a surface that
/// counted its own array would say "200 sessions" to somebody with nine
/// thousand.
#[tauri::command]
pub async fn search_recordings(
    state: State<'_, AppState>,
    filter: RecordingFilterVm,
) -> Result<RecordingSearchVm, IpcError> {
    let platform = Arc::clone(&state.platform);
    off_async_runtime(move || -> Result<RecordingSearchVm, IpcError> {
        let data_dir = platform.data_dir().map_err(to_ipc_error)?;
        let roots = followed_recordings_roots(&data_dir, &platform);
        let mut found = search_recordings_in(&data_dir, &roots, filter)?;
        crate::transcribe_arrivals::mark(&data_dir, &roots, &mut found.rows);
        Ok(found)
    })
    .await?
}

/// Every recordings root keeper follows right now, the effective destination's first:
/// where a listed recording may be, and what may be opened. The roots the archive indexes
/// ([`recordings_roots`]), and the default plain folder ([`follow_default_folder`]).
pub(crate) fn followed_recordings_roots(
    data_dir: &Path,
    platform: &Arc<dyn Platform>,
) -> Vec<keeper_recordings::archive_recordings::KnownRoot> {
    let table = destination_profile_table(platform);
    let destination = effective_recording_destination(data_dir, &|| table.clone());
    let mut plans = recordings_roots(&destination, &table);
    follow_default_folder(&mut plans, resolve_destination_dir(None, data_dir));
    plans.iter().map(RecordingsRootPlan::known).collect()
}

/// Everything a recording note's reader can act on, for the session the note
/// names by id (Story 42.4, FR-142, FR-145, AD-65).
///
/// A recording note carries only relative paths — `recording:` and the entries
/// of `files:` — because FR-145 keeps absolute paths out of a file the user
/// syncs between machines. That leaves the reader holding text that names a
/// recording and cannot open it, and AD-65 forbids the surface from making it
/// openable by joining a root onto it. This command is that join, composed
/// here from the recordings root the session is under exactly as
/// [`search_recordings`] composes a row's, so the two surfaces can never
/// disagree about where a session is.
///
/// **By session id, because that is the handle that survives.** Story 40.4
/// renames a session's folder and Story 42.1's row follows it, so the index
/// knows where the recording is NOW while a note written before the rename
/// still says where it was. The note keeps its own text; the actions follow
/// the index.
///
/// `None` — never an error — for a session no archive row knows, for one whose
/// folder is not on this machine, and on a first run with no `archive.db` at
/// all. All three mean the same thing to the person reading the note, and the
/// surface answers all three by rendering the note's text with no action
/// attached: an affordance that opens nothing is worse than an absent one.
#[tauri::command]
pub fn recording_note_targets(
    state: State<'_, AppState>,
    session_id: String,
) -> Result<Option<Vec<RecordingNoteTargetVm>>, IpcError> {
    let data_dir = state.platform.data_dir().map_err(to_ipc_error)?;
    let roots = followed_recordings_roots(&data_dir, &state.platform);
    recording_note_targets_in(&data_dir, &roots, &session_id)
}

// ---- Removing a recording --------------------------------------------------

/// The event a removal emits once the recording is gone: every open editor
/// removes the blocks naming it, which keeper never does in a body someone
/// has open.
#[cfg(desktop)]
const RECORDING_REMOVED_EVENT: &str = "keeper://recording-removed";

/// The payload of [`RECORDING_REMOVED_EVENT`].
#[cfg(desktop)]
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct RecordingRemovedEvent {
    session_id: String,
}

/// What removing a recording would delete, for its confirmation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RecordingRemovalPreviewVm {
    /// The session folder as its drive names it — or, in a plain folder, as
    /// the recordings index stores it.
    pub folder: String,
    /// The synced folder it is in, by name; `None` for a plain folder on this
    /// Mac, which no other device has.
    pub drive: Option<String>,
    pub bytes: u64,
    pub files: u64,
    /// How far the recording has travelled, as the recordings index says:
    /// `local`, `committed`, `pushed` or `verified`. Only a pushed one is in
    /// the drive's history; anything less is deleted for good.
    pub durability: String,
    /// The notes whose widget — or recording keys — go with it.
    pub notes: Vec<crate::note_recording_ipc::RecordingNoteRefVm>,
}

/// What removing a recording did.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct RecordingRemovedVm {
    pub folder: String,
    pub bytes: u64,
    pub files: u64,
    /// Notes keeper changed on disk: their recording keys, or their blocks.
    pub notes_changed: Vec<crate::note_recording_ipc::RecordingNoteRefVm>,
    /// Notes a live editor has open: their blocks go in that editor.
    pub open_notes: Vec<crate::note_recording_ipc::RecordingNoteRefVm>,
    /// Notes keeper could not change: they still name the removed recording.
    pub notes_failed: Vec<crate::note_recording_ipc::RecordingNoteFailureVm>,
}

/// A removable session: its checked folder, the folder as a person reads it,
/// and the synced folder it is in, by name.
#[cfg(desktop)]
struct RemovableSession {
    session: keeper_recordings::recording::removal::SessionFolder,
    display: String,
    drive: Option<String>,
}

/// The folder of `session_id`, through the recordings index, under a root
/// keeper follows right now (`followed_recordings_roots`) — refused outside one,
/// and for the root itself.
#[cfg(desktop)]
fn removable_session(
    platform: &Arc<dyn Platform>,
    data_dir: &Path,
    session_id: &str,
) -> Result<RemovableSession, IpcError> {
    use keeper_recordings::recording::removal::{session_folder, RemovalRefusal};

    let refusal = |refusal: RemovalRefusal| crate::transcribe_ipc::refused(refusal.to_string());
    if !keeper_core::archive::db::db_path(data_dir).exists() {
        return Err(refusal(RemovalRefusal::Unknown));
    }
    let conn = keeper_core::archive::db::open_readonly_archive_db(data_dir)
        .map_err(CoreError::from)
        .map_err(to_ipc_error)?;
    let table = destination_profile_table(platform);
    let roots = followed_recordings_roots(data_dir, platform);
    let session = session_folder(&conn, session_id, &roots).map_err(refusal)?;
    let profile = session.root.profile_id.as_deref().and_then(|profile_id| {
        table
            .as_ref()
            .ok()?
            .iter()
            .find(|row| row.id == profile_id)
            .cloned()
    });
    let display = profile
        .as_ref()
        .and_then(|row| {
            let drive = row.local_path.canonicalize().ok()?;
            let inside = session.folder.strip_prefix(drive).ok()?;
            Some(
                inside
                    .components()
                    .map(|part| part.as_os_str().to_string_lossy())
                    .collect::<Vec<_>>()
                    .join("/"),
            )
        })
        .unwrap_or_else(|| session.relative_path.clone());
    Ok(RemovableSession {
        session,
        display,
        drive: profile.map(|row| row.name),
    })
}

/// What removing the recording `session_id` would delete: its folder, its
/// size, its drive and the notes naming it — what the confirmation says.
#[cfg(desktop)]
#[tauri::command]
pub async fn recording_remove_preview(
    state: State<'_, AppState>,
    session_id: String,
) -> Result<RecordingRemovalPreviewVm, IpcError> {
    let platform = Arc::clone(&state.platform);
    off_async_runtime(move || -> Result<RecordingRemovalPreviewVm, IpcError> {
        let data_dir = platform.data_dir().map_err(to_ipc_error)?;
        let removable = removable_session(&platform, &data_dir, &session_id)?;
        let size = keeper_recordings::recording::removal::measure(&removable.session.folder);
        Ok(RecordingRemovalPreviewVm {
            folder: removable.display,
            drive: removable.drive,
            bytes: size.bytes,
            files: size.files,
            durability: removable.session.durability,
            notes: crate::note_recording_ipc::notes_naming(&session_id),
        })
    })
    .await?
}

/// Remove the recording `session_id`: delete its folder — segments, audio,
/// manifest, transcript, log — from the drive, forget its index row, and take
/// it out of every note in an open vault (keys through the open-editor-safe
/// amendment; blocks on disk only in notes nobody has open, and
/// [`RECORDING_REMOVED_EVENT`] for the editors that have one).
///
/// Refused while the session records or is being finished (its folder is in
/// the live-reservation set, which this claims for the whole deletion), while
/// a transcription reads it, for a folder outside every recordings root and
/// for one whose manifest does not name this session. The deletion is
/// declared to the sync engine first — keeper's own, never a pulled drive —
/// and reaches the drive's other devices through the sync asked for at once;
/// only a recording that was already pushed is still in the drive's history.
#[cfg(desktop)]
#[tauri::command]
pub async fn recording_remove(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    session_id: String,
) -> Result<RecordingRemovedVm, IpcError> {
    use tauri::Emitter;

    let reserved = Arc::clone(&state.reserved_recording_folders);
    let resolving = Arc::clone(&state.platform);
    let id = session_id.clone();
    let (removable, size) = off_async_runtime(move || -> Result<_, IpcError> {
        let data_dir = resolving.data_dir().map_err(to_ipc_error)?;
        let removable = removable_session(&resolving, &data_dir, &id)?;
        let claim = claim_for_removal(&reserved, &removable.session.folder, &id)?;
        let size = keeper_recordings::recording::removal::remove(&removable.session)
            .map_err(|refusal| crate::transcribe_ipc::refused(refusal.to_string()))?;
        drop(claim);
        Ok((removable, size))
    })
    .await??;

    // The folder is gone; what follows only makes everything else agree.
    if let Some(archive) = state.accounts.archive() {
        if let Err(error) = archive.forget_recording(&session_id).await {
            tracing::warn!(
                %error,
                session_id = %session_id,
                "recording removal: the index row could not be forgotten; the next reconcile drops it"
            );
        }
    }
    let id = session_id.clone();
    let notes = off_async_runtime(move || crate::note_recording_ipc::forget_session(&id)).await?;
    let _ = app.emit(
        RECORDING_REMOVED_EVENT,
        RecordingRemovedEvent {
            session_id: session_id.clone(),
        },
    );
    tracing::info!(
        session_id = %session_id,
        folder = %removable.display,
        bytes = size.bytes,
        files = size.files,
        notes_changed = notes.changed.len(),
        open_notes = notes.open.len(),
        notes_failed = notes.failed.len(),
        "recording removal: the recording's folder is deleted and its notes no longer name it"
    );
    Ok(RecordingRemovedVm {
        folder: removable.display,
        bytes: size.bytes,
        files: size.files,
        notes_changed: notes.changed,
        open_notes: notes.open,
        notes_failed: notes.failed,
    })
}

/// Claim a session folder for its removal, held until the folder is gone —
/// or refuse: while the session records or is being finished (its folder,
/// under any spelling, is in the live-reservation set, or it is the session
/// recording from a note), and while a transcription reads it.
#[cfg(desktop)]
pub(crate) fn claim_for_removal(
    reserved: &Arc<Mutex<HashSet<PathBuf>>>,
    folder: &Path,
    session_id: &str,
) -> Result<LiveFolderReservation, IpcError> {
    let claim = LiveFolderReservation::reserve(reserved, folder.to_path_buf());
    let live = !claim.owned
        || plain_lock(reserved)
            .iter()
            .any(|held| held != folder && is_same_directory(held, folder))
        || crate::note_recording_ipc::recording_linked_note()
            .is_some_and(|linked| linked.session_id == session_id);
    if live {
        return Err(IpcError {
            code: IpcErrorCode::RecordingSessionLive,
            message: "This recording is still recording or being finished. Stop it, and remove it once it has finished.".to_owned(),
            account_id: None,
            retriable: false,
        });
    }
    if crate::transcribe_ipc::arrival_holds(folder) {
        return Err(crate::transcribe_ipc::refused(
            "keeper was transcribing this recording by itself and is stopping. Try again in a moment.",
        ));
    }
    if crate::transcribe_ipc::job_touches(folder) {
        return Err(crate::transcribe_ipc::refused(
            "A transcription of this recording is running. Cancel it, or let it finish, before removing the recording.",
        ));
    }
    Ok(claim)
}

/// Mobile twin of [`recording_remove_preview`]: recording is desktop-only.
#[cfg(not(desktop))]
#[tauri::command]
pub async fn recording_remove_preview(
    session_id: String,
) -> Result<RecordingRemovalPreviewVm, IpcError> {
    let _ = session_id;
    Err(to_ipc_error(CoreError::Unsupported(
        "removing a recording is desktop-only".to_owned(),
    )))
}

/// Mobile twin of [`recording_remove`]: recording is desktop-only.
#[cfg(not(desktop))]
#[tauri::command]
pub async fn recording_remove(session_id: String) -> Result<RecordingRemovedVm, IpcError> {
    let _ = session_id;
    Err(to_ipc_error(CoreError::Unsupported(
        "removing a recording is desktop-only".to_owned(),
    )))
}

/// Hand a recording's file to the system's default handler — the Recordings
/// browser's Play (Story 42.3, FR-141, UX-DR50).
///
/// **The containment check comes first, and it is the whole point of this
/// command existing rather than a bare `open_path` binding.** A command that
/// opens whatever path the webview names is a file-disclosure primitive: an
/// injected string is enough to launch the user's default application on any
/// file the process can read. `notes_open_file` refuses for exactly that reason
/// and re-derives its path before `opener` sees it; here the rule is "inside a
/// recordings root keeper follows, and nowhere else" ([`followed_recordings_roots`]:
/// the destination and every held drive that keeps recordings), which is where every
/// path this surface can legitimately offer comes from. The roots are keeper's own; a
/// page names a path and never a root.
///
/// Both halves of the codebase's containment idiom (AD-59), because either
/// alone is defeatable. [`session_relative_key`] is the lexical half — under
/// the root, and every component a plain name, so `..` cannot walk out — and
/// the canonicalizing half catches what no string test can: a symlink planted
/// inside the recordings folder that points somewhere else. Canonicalizing the
/// root too is what keeps a destination that is itself reached through a
/// symlink (`~/Movies` on a machine with a relocated home) from refusing every
/// file under it.
///
/// A path that no longer resolves is refused here rather than at the opener,
/// which is the honest answer for a session whose folder was moved or deleted
/// outside keeper.
#[cfg(desktop)]
#[tauri::command]
pub fn recording_open_path(state: State<'_, AppState>, path: String) -> Result<(), IpcError> {
    let data_dir = state.platform.data_dir().map_err(to_ipc_error)?;
    let roots = followed_recordings_roots(&data_dir, &state.platform);
    let target = contained_recording_path(&roots, &path)?;
    tauri_plugin_opener::open_path(&target, None::<&str>).map_err(|error| {
        to_ipc_error(CoreError::Internal(format!(
            "could not open \"{path}\": {error}"
        )))
    })
}

/// Mobile stub for [`recording_open_path`] (Story 42.3): recording — and so the
/// browser over it — is a desktop-only surface, and there is no system handler
/// to hand a file to on iOS. An honest `Unsupported` (`retriable: false`)
/// through the single [`to_ipc_error`] funnel; the `recording` capability is
/// reported `false`, so the surface is absent before this can be invoked.
#[cfg(not(desktop))]
#[tauri::command]
pub fn recording_open_path(state: State<'_, AppState>, path: String) -> Result<(), IpcError> {
    let _ = (state, path);
    Err(to_ipc_error(CoreError::Unsupported(
        "opening a recording is desktop-only".to_owned(),
    )))
}

/// The soft conflict warning shown against the recording accelerator (Story
/// 20.4): the curated macOS system-shortcut list (`known_conflict`) plus one
/// cross-check — a non-empty recording chord equal to the summon binding warns
/// (the OS refusing the duplicate registration is the hard signal; this is the
/// honest soft one). Pure over the two accelerator strings.
#[cfg(desktop)]
pub(crate) fn recording_hotkey_conflict(accelerator: &str, summon: &str) -> Option<String> {
    crate::hotkey::known_conflict(accelerator).or_else(|| {
        // Case-insensitive like `known_conflict`: `control+alt+space` and
        // `Control+Alt+Space` are the same binding to the OS, so the soft clash
        // warning must fire regardless of how the two accelerators are spelled.
        (!accelerator.is_empty() && accelerator.eq_ignore_ascii_case(summon))
            .then(|| "Conflicts with the Summon keeper hotkey.".to_owned())
    })
}

/// Validate a recording accelerator before touching registration (Story 20.4):
/// the empty string is rejected — clearing is a separate command
/// (`recording_hotkey_clear`), never an empty `set` — and anything else must
/// parse. Factored out of [`recording_hotkey_set`] so the reject paths are
/// unit-testable without an app handle.
#[cfg(desktop)]
pub(crate) fn validate_recording_hotkey(
    accelerator: &str,
) -> Result<tauri_plugin_global_shortcut::Shortcut, IpcError> {
    if accelerator.is_empty() {
        return Err(to_ipc_error(CoreError::Internal(
            "an empty accelerator cannot be assigned; use recording_hotkey_clear to unset"
                .to_owned(),
        )));
    }
    crate::hotkey::parse(accelerator).ok_or_else(|| {
        to_ipc_error(CoreError::Internal(format!(
            "invalid accelerator: {accelerator}"
        )))
    })
}

/// Build the [`HotkeyVm`] for the recording binding (Story 20.4): `isDefault`
/// = the empty (unset-by-default) string, `active` = a non-empty accelerator
/// that both parses AND is currently registered with the OS, and the soft
/// `conflict` from [`recording_hotkey_conflict`] (curated system shortcuts +
/// the cross-summon clash). Reuses the summon [`HotkeyVm`] shape.
#[cfg(desktop)]
fn recording_hotkey_vm(app: &tauri::AppHandle, accelerator: String, summon: &str) -> HotkeyVm {
    use tauri_plugin_global_shortcut::GlobalShortcutExt;
    let is_default = accelerator.is_empty();
    let active = !accelerator.is_empty()
        && crate::hotkey::parse(&accelerator)
            .map(|shortcut| app.global_shortcut().is_registered(shortcut))
            .unwrap_or(false);
    let conflict = recording_hotkey_conflict(&accelerator, summon);
    HotkeyVm {
        accelerator,
        is_default,
        active,
        conflict,
    }
}

/// Read the optional OS-global Start/Stop Recording hotkey binding (Story 20.4,
/// FR-50). Returns the persisted accelerator (absent ⇒ the empty string =
/// **unset**, the shipped default), whether it is unset (`isDefault`), whether it
/// is currently registered with the OS (`active`), and any soft conflict warning
/// including a clash with the summon binding. Failures funnel through
/// [`to_ipc_error`].
#[cfg(desktop)]
#[tauri::command]
pub fn recording_hotkey_get(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
) -> Result<HotkeyVm, IpcError> {
    let data_dir = state.platform.data_dir().map_err(to_ipc_error)?;
    let accelerator =
        keeper_core::registry::get_recording_hotkey(&data_dir).map_err(to_ipc_error)?;
    let summon = keeper_core::registry::get_global_hotkey(&data_dir).map_err(to_ipc_error)?;
    Ok(recording_hotkey_vm(&app, accelerator, &summon))
}

/// Mobile stub for [`recording_hotkey_get`]: there is no OS-global hotkey (and
/// no recording) on iOS — an honest `Unsupported` through `to_ipc_error`. The
/// `recording` capability is reported `false`, so the row never renders.
#[cfg(not(desktop))]
#[tauri::command]
pub fn recording_hotkey_get() -> Result<HotkeyVm, IpcError> {
    Err(to_ipc_error(CoreError::Unsupported(
        "the OS-global recording hotkey is desktop-only".to_owned(),
    )))
}

/// Assign the OS-global Start/Stop Recording hotkey (Story 20.4, FR-50),
/// mirroring [`hotkey_set`]'s exact validate → unregister-old → register-new →
/// persist → rollback-on-any-failure discipline for the **independent**
/// `hotkey.recording` binding (the summon binding is never touched). An empty
/// accelerator is rejected — clearing is [`recording_hotkey_clear`]. A malformed
/// accelerator is rejected before registration; if the OS refuses the new
/// registration — or accepts it but persisting fails — the previous binding is
/// restored and nothing is persisted. Logs carry accelerator strings only.
#[cfg(desktop)]
#[tauri::command]
pub fn recording_hotkey_set(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    accelerator: String,
) -> Result<HotkeyVm, IpcError> {
    use tauri_plugin_global_shortcut::GlobalShortcutExt;
    crate::hotkey::refuse_in_this_session()?;
    let data_dir = state.platform.data_dir().map_err(to_ipc_error)?;

    // Validate before touching registration (empty and malformed → reject).
    let new_shortcut = validate_recording_hotkey(&accelerator)?;

    let previous = keeper_core::registry::get_recording_hotkey(&data_dir).map_err(to_ipc_error)?;
    let summon = keeper_core::registry::get_global_hotkey(&data_dir).map_err(to_ipc_error)?;
    let gs = app.global_shortcut();

    // Unregister the currently-bound recording accelerator (best-effort — it may
    // already be gone if startup registration failed, or be unset entirely).
    if let Some(prev_shortcut) = crate::hotkey::recording_shortcut(&previous) {
        if gs.is_registered(prev_shortcut) {
            if let Err(error) = gs.unregister(prev_shortcut) {
                tracing::warn!(%error, accelerator = %previous, "hotkey: could not unregister old recording binding");
            }
        }
    }

    // Register the new accelerator with the recording press handler. A hard
    // failure restores the OLD binding and returns Err — nothing is persisted.
    if let Err(error) = gs.on_shortcut(new_shortcut, crate::hotkey::on_recording_shortcut_event) {
        tracing::warn!(%error, accelerator, "hotkey: OS refused to register recording binding; restoring previous");
        if let Some(prev_shortcut) = crate::hotkey::recording_shortcut(&previous) {
            if let Err(restore_error) =
                gs.on_shortcut(prev_shortcut, crate::hotkey::on_recording_shortcut_event)
            {
                tracing::warn!(%restore_error, accelerator = %previous, "hotkey: could not restore previous recording binding after a failed reassignment");
            }
        }
        return Err(to_ipc_error(CoreError::Internal(format!(
            "the system refused to register {accelerator}: {error}"
        ))));
    }

    // Only persist an accelerator the OS accepted; on a persist failure roll the
    // registration back to `previous` so the live OS state and the stored value
    // never diverge (the same discipline as `hotkey_set`).
    if let Err(error) = keeper_core::registry::set_recording_hotkey(&data_dir, &accelerator) {
        tracing::warn!(%error, accelerator, "hotkey: could not persist recording binding; rolling back to previous");
        if gs.is_registered(new_shortcut) {
            if let Err(unreg_error) = gs.unregister(new_shortcut) {
                tracing::warn!(%unreg_error, accelerator, "hotkey: could not unregister recording binding during rollback");
            }
        }
        if let Some(prev_shortcut) = crate::hotkey::recording_shortcut(&previous) {
            if let Err(restore_error) =
                gs.on_shortcut(prev_shortcut, crate::hotkey::on_recording_shortcut_event)
            {
                tracing::warn!(%restore_error, accelerator = %previous, "hotkey: could not restore previous recording binding after a failed persist");
            }
        }
        return Err(to_ipc_error(error));
    }
    Ok(recording_hotkey_vm(&app, accelerator, &summon))
}

/// Mobile stub for [`recording_hotkey_set`]: desktop-only — an honest
/// `Unsupported`. Nothing is validated, registered, or persisted.
#[cfg(not(desktop))]
#[tauri::command]
pub fn recording_hotkey_set(accelerator: String) -> Result<HotkeyVm, IpcError> {
    let _ = accelerator;
    Err(to_ipc_error(CoreError::Unsupported(
        "the OS-global recording hotkey is desktop-only".to_owned(),
    )))
}

/// Clear the OS-global Start/Stop Recording hotkey back to unset (Story 20.4):
/// unregister the current recording binding (best-effort — it may never have
/// registered) and persist the empty string. The returned VM reports the unset
/// state (`accelerator: ""`, `isDefault: true`, `active: false`). A persist
/// failure funnels through [`to_ipc_error`].
#[cfg(desktop)]
#[tauri::command]
pub fn recording_hotkey_clear(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
) -> Result<HotkeyVm, IpcError> {
    use tauri_plugin_global_shortcut::GlobalShortcutExt;
    let data_dir = state.platform.data_dir().map_err(to_ipc_error)?;
    let previous = keeper_core::registry::get_recording_hotkey(&data_dir).map_err(to_ipc_error)?;
    let summon = keeper_core::registry::get_global_hotkey(&data_dir).map_err(to_ipc_error)?;
    let gs = app.global_shortcut();
    if let Some(prev_shortcut) = crate::hotkey::recording_shortcut(&previous) {
        if gs.is_registered(prev_shortcut) {
            if let Err(error) = gs.unregister(prev_shortcut) {
                tracing::warn!(%error, accelerator = %previous, "hotkey: could not unregister recording binding on clear");
            }
        }
    }
    keeper_core::registry::set_recording_hotkey(&data_dir, "").map_err(to_ipc_error)?;
    Ok(recording_hotkey_vm(&app, String::new(), &summon))
}

/// Mobile stub for [`recording_hotkey_clear`]: desktop-only — an honest
/// `Unsupported`. Nothing is unregistered or persisted.
#[cfg(not(desktop))]
#[tauri::command]
pub fn recording_hotkey_clear() -> Result<HotkeyVm, IpcError> {
    Err(to_ipc_error(CoreError::Unsupported(
        "the OS-global recording hotkey is desktop-only".to_owned(),
    )))
}

/// Reveal the **effective** recordings destination folder in the OS file
/// manager (Story 20.4, FR-48) — the palette "Open Recordings Folder" verb.
/// Resolves the same [`effective_destination_dir`] source of truth
/// `recording_start` uses (persisted choice or the `~/Movies/keeper` default)
/// and reveals it — or its nearest existing ancestor when the folder has not
/// been created yet — via the opener plugin (the same
/// `reveal_item_in_dir` seam as [`reveal_path`] and the tray). A reveal failure
/// maps to a funnelled [`IpcError`], never a panic.
#[cfg(desktop)]
#[tauri::command]
pub fn recording_reveal_folder(state: State<'_, AppState>) -> Result<(), IpcError> {
    let data_dir = state.platform.data_dir().map_err(to_ipc_error)?;
    let destination = effective_destination_dir(&data_dir, &state.platform);
    let target = nearest_existing_ancestor(&destination);
    tauri_plugin_opener::reveal_item_in_dir(&target).map_err(|e| {
        to_ipc_error(CoreError::Internal(format!(
            "could not reveal the recordings folder: {e}"
        )))
    })
}

/// Mobile stub for [`recording_reveal_folder`]: there is no user-visible file
/// manager (and no recording) on iOS — an honest `Unsupported` through
/// [`to_ipc_error`].
#[cfg(not(desktop))]
#[tauri::command]
pub fn recording_reveal_folder() -> Result<(), IpcError> {
    Err(to_ipc_error(CoreError::Unsupported(
        "revealing the recordings folder is desktop-only".to_owned(),
    )))
}

/// Resolve the live recording permission pre-flight (Story 16.5, FR-67, AD-36;
/// mic/camera legs Story 20.2). Runs the sidecar `getCapabilities` probe (a
/// fresh child `keeper-rec` per call — live detection, never a cached grant;
/// bounded by the shell's pre-flight timeout so a wedged sidecar resolves a
/// clean error) and resolves all three legs from that ONE probe (no new sidecar
/// RPC, `PROTOCOL_VERSION` stays 1): screen via the two-valued preflight lifted
/// with the session "already requested" flag, mic/camera via the direct
/// AVFoundation tri-state mapping — each `Some` only when the frontend reports
/// that source enabled. The probe never prompts. Called at Recording-view
/// render and re-called on every focus/return and enabled-source change.
/// Failures (sidecar unavailable / hung / iOS) funnel through [`to_ipc_error`];
/// the frontend swallows them to a safe default (Start disabled, no row claimed
/// granted) — never a crash, never an infinite spinner.
#[tauri::command]
pub async fn recording_permission(
    state: State<'_, AppState>,
    mic_enabled: bool,
    camera_enabled: bool,
) -> Result<RecordingPermissionVm, IpcError> {
    let capabilities = state
        .recorder
        .get_capabilities()
        .await
        .map_err(to_ipc_error)?;
    let requested = state.recording_permission_requested.load(Ordering::Relaxed);
    Ok(resolve_recording_permission(
        resolve_screen_recording_access(capabilities.screen_recording, requested),
        mic_enabled.then(|| resolve_source_access(capabilities.microphone)),
        camera_enabled.then(|| resolve_source_access(capabilities.camera)),
    ))
}

/// Request Screen Recording access through the sidecar (Story 16.5, FR-67,
/// AD-36): sets the session "already requested" flag, runs the
/// `requestScreenRecording` round-trip (`CGRequestScreenCaptureAccess` in the
/// child sidecar, so TCC shows keeper's own usage string and the OS posts its one
/// real prompt per app lifetime where allowed), and re-resolves the tri-state
/// from the reported outcome: granted ⇒ Start unlocks; not granted (a prior
/// denial shows no prompt at all) ⇒ denied-with-fix-path, and the row offers the
/// System Settings deep link. Story 20.2: the returned VM carries the mic/camera
/// legs too (resolved from a `getCapabilities` probe when a source is enabled),
/// so the adopted result never blanks an enabled source's row or its Start gate.
/// Failures funnel through [`to_ipc_error`].
#[tauri::command]
pub async fn request_screen_recording_permission(
    state: State<'_, AppState>,
    mic_enabled: bool,
    camera_enabled: bool,
) -> Result<RecordingPermissionVm, IpcError> {
    let granted = state
        .recorder
        .request_screen_recording()
        .await
        .map_err(to_ipc_error)?;
    // Latch the session "already requested" flag only after the round-trip actually
    // reached the sidecar (Ok ⇒ `CGRequestScreenCaptureAccess` ran, so the one real
    // OS prompt was posted/spent). If the round-trip errors (sidecar unavailable /
    // hung), no prompt was shown — leaving the flag clear keeps a later probe honest
    // as "not yet requested" rather than a spurious denied-with-fix-path.
    state
        .recording_permission_requested
        .store(true, Ordering::Relaxed);
    // Re-resolve through the same pure mapping the fetch path uses. The request
    // outcome IS the live OS answer: granted reads back as a green preflight;
    // not-granted stays two-valued undetermined, which the now-set session flag
    // resolves to the honest denied-with-fix-path.
    let preflight = if granted {
        TccPermission::Granted
    } else {
        TccPermission::NotDetermined
    };
    let screen = resolve_screen_recording_access(preflight, true);
    // The mic/camera legs (Story 20.2) come from a `getCapabilities` probe —
    // the `requestScreenRecording` round-trip reports only the screen outcome.
    // Probed (non-prompting) only when a source is actually enabled; with both
    // sources off this keeps the 16.5 single-round-trip path unchanged.
    let (microphone, camera) = if mic_enabled || camera_enabled {
        match state.recorder.get_capabilities().await {
            Ok(capabilities) => (
                mic_enabled.then(|| resolve_source_access(capabilities.microphone)),
                camera_enabled.then(|| resolve_source_access(capabilities.camera)),
            ),
            // The screen request already succeeded and its "already requested"
            // flag is latched; a failed leg probe must not discard that grant by
            // propagating the error and collapsing the whole request to the safe
            // default. Degrade the unconfirmed enabled legs to `NotYetRequested`
            // (Start stays honestly blocked on them, never falsely unlocked) — a
            // later live probe (focus/return or the enable re-sync) resolves them.
            Err(_) => (
                mic_enabled.then_some(ScreenRecordingAccess::NotYetRequested),
                camera_enabled.then_some(ScreenRecordingAccess::NotYetRequested),
            ),
        }
    } else {
        (None, None)
    };
    Ok(resolve_recording_permission(screen, microphone, camera))
}

/// Open the macOS System Settings pane for Screen Recording (Story 16.5, FR-67)
/// — the fix path for a denied grant, where re-prompting is impossible. Mirrors
/// [`ios_open_app_settings`]: the deep link goes through the Rust opener
/// (`Platform::open_url`) so it bypasses the opener JS default scope. Never
/// re-prompts. Failures funnel through [`to_ipc_error`] but the caller treats
/// this best-effort (swallows rejection).
#[tauri::command]
pub fn open_screen_recording_settings(state: State<'_, AppState>) -> Result<(), IpcError> {
    const SCREEN_RECORDING_SETTINGS_URL: &str =
        "x-apple.systempreferences:com.apple.preference.security?Privacy_ScreenCapture";
    state
        .platform
        .open_url(SCREEN_RECORDING_SETTINGS_URL)
        .map_err(to_ipc_error)
}

/// Open the macOS System Settings pane for Microphone (Story 20.2, FR-67) —
/// the Microphone row's fix path for a denied grant, where re-prompting is
/// impossible. Mirrors [`open_screen_recording_settings`]: the deep link goes
/// through the Rust opener (`Platform::open_url`) so it bypasses the opener JS
/// default scope. Never re-prompts. Failures funnel through [`to_ipc_error`]
/// but the caller treats this best-effort (swallows rejection).
#[tauri::command]
pub fn open_microphone_settings(state: State<'_, AppState>) -> Result<(), IpcError> {
    const MICROPHONE_SETTINGS_URL: &str =
        "x-apple.systempreferences:com.apple.preference.security?Privacy_Microphone";
    state
        .platform
        .open_url(MICROPHONE_SETTINGS_URL)
        .map_err(to_ipc_error)
}

/// Open the macOS System Settings pane for Camera (Story 20.2, FR-67) — the
/// Camera row's fix path for a denied grant, where re-prompting is impossible.
/// Mirrors [`open_screen_recording_settings`]: the deep link goes through the
/// Rust opener (`Platform::open_url`) so it bypasses the opener JS default
/// scope. Never re-prompts. Failures funnel through [`to_ipc_error`] but the
/// caller treats this best-effort (swallows rejection).
#[tauri::command]
pub fn open_camera_settings(state: State<'_, AppState>) -> Result<(), IpcError> {
    const CAMERA_SETTINGS_URL: &str =
        "x-apple.systempreferences:com.apple.preference.security?Privacy_Camera";
    state
        .platform
        .open_url(CAMERA_SETTINGS_URL)
        .map_err(to_ipc_error)
}

/// Request microphone access through the sidecar (Story 19.3, FR-69, AD-36):
/// runs the `requestMicrophone` round-trip (`AVCaptureDevice.requestAccess(for:
/// .audio)` in the child sidecar, so TCC shows keeper's own usage string —
/// `NSMicrophoneUsageDescription` in keeper's Info.plist — and the OS posts its
/// one real prompt per app lifetime where allowed) and resolves the authoritative
/// post-request [`TccPermission`] tri-state. Called lazily — only when the user
/// enables the mic source on the Audio card or hits the Microphone pre-flight
/// row's "Request permission" (Story 20.2), never preemptively (the setup
/// surface renders without probing; FR-69). Since Story 20.2 an enabled mic
/// that is not granted blocks Start — the pre-flight row surfaces the honest
/// tri-state and the fix path. Failures (sidecar unavailable / hung / iOS)
/// funnel through [`to_ipc_error`].
#[tauri::command]
pub async fn request_microphone_permission(
    state: State<'_, AppState>,
) -> Result<TccPermission, IpcError> {
    state
        .recorder
        .request_microphone()
        .await
        .map_err(to_ipc_error)
}

/// Request camera access through the sidecar (Story 20.1, FR-70, AD-36):
/// runs the `requestCamera` round-trip (`AVCaptureDevice.requestAccess(for:
/// .video)` in the child sidecar, so TCC shows keeper's own usage string —
/// `NSCameraUsageDescription` in keeper's Info.plist — and the OS posts its
/// one real prompt per app lifetime where allowed) and resolves the
/// authoritative post-request [`TccPermission`] tri-state. Called lazily —
/// only when the user enables the Webcam switch or hits the Camera pre-flight
/// row's "Request permission" (Story 20.2), never preemptively. Since Story
/// 20.2 an enabled webcam that is not granted blocks Start — the pre-flight
/// row surfaces the honest tri-state and the fix path. Failures (sidecar
/// unavailable / hung / iOS) funnel through [`to_ipc_error`].
#[tauri::command]
pub async fn request_camera_permission(
    state: State<'_, AppState>,
) -> Result<TccPermission, IpcError> {
    state.recorder.request_camera().await.map_err(to_ipc_error)
}

/// Acknowledge (dismiss) a settled recording session's outcome (Story 18.4): a
/// **terminal** slot (`finalized`/`recovered`/`failed`) is cleared back to the
/// idle snapshot — dropping `error`/`warning`, which releases the held error
/// tray/banner surfaces on the next tick/poll — while a **live** slot is left
/// strictly untouched (acknowledge must never be a silent stop), and so is one whose
/// manifest is still being written. Returns whether
/// the slot was cleared. Shared by the [`recording_acknowledge`] command and the
/// tray's **Dismiss Error** item.
pub(crate) fn acknowledge_recording_slot(slot: &Mutex<Option<RecordingRun>>) -> bool {
    let mut guard = slot_lock(slot);
    // A session that is still being put away stays: a quit has to find it.
    let over = guard
        .as_ref()
        .is_some_and(|run| status_lock(&run.status).state.is_terminal() && run.driver.has_ended());
    if over {
        // Dropping the run drops the spent stop trigger of a session that is over —
        // the next `recording_snapshot` read is the honest idle default.
        *guard = None;
    }
    over
}

/// Follow a retitled session's folder in the kept status snapshot (Story 40.4):
/// if the slot's `output_path` is exactly `from`, rewrite it to `to`.
///
/// **Why the shell has to do this.** The slot survives the session it describes
/// — `recording_stop` leaves the terminal snapshot in place so the summary card
/// can render it, and the frontend re-adopts `recording_status().output_path`
/// on every remount. A retitle moves that folder, so leaving the snapshot alone
/// hands the surface a path that no longer exists: the summary fetch fails
/// against it, Reveal-in-Finder opens nothing, and the card silently reverts to
/// the dead folder the next time the pane mounts.
///
/// Deliberately narrow. Only `output_path`, because that is the one field that
/// names a location; only on an EXACT match, because a slot describing a
/// different session must not be dragged along by a retitle of this one; and
/// never for a live session, which [`retitle_session_folder`] refuses before
/// anything moves (a live folder is in the reservation set). Returns whether the
/// snapshot was repointed, so a caller can log the miss rather than assume.
///
/// Takes the slot rather than the whole state ([`acknowledge_recording_slot`]'s
/// convention) so it is unit-testable without an `AppState`.
#[cfg(desktop)]
pub(crate) fn repoint_recording_slot_output(
    slot: &Mutex<Option<RecordingRun>>,
    from: &Path,
    to: &Path,
) -> bool {
    let guard = slot_lock(slot);
    let Some(run) = guard.as_ref() else {
        return false;
    };
    let mut snapshot = status_lock(&run.status);
    if snapshot.output_path.as_deref().map(Path::new) != Some(from) {
        return false;
    }
    snapshot.output_path = Some(to.to_string_lossy().into_owned());
    true
}

/// Enumerate the recordable sources — displays and applications — the source
/// picker polls (Story 19.1). Runs the sidecar `listSources` round-trip (a fresh
/// child `keeper-rec` per call; bounded by the shell's pre-flight timeout so a
/// wedged sidecar resolves a clean error, never a hung poll) and returns the live
/// [`RecordingSourcesVm`]: real displays plus real applications (name/pid/bundleId
/// + an optional ≤64px PNG icon data-URI, keeper excluded). Called on a ~3s poll
/// while the idle setup surface is visible and on window focus — but only once
/// Screen Recording is granted: the picker gates the poll on the pre-flight
/// verdict, and the sidecar independently skips the `SCShareableContent` leg
/// behind its non-prompting preflight, because that leg posts the OS permission
/// prompt. Two layers, one invariant: nothing but the explicit
/// `request_screen_recording_permission` may ever prompt. An empty `applications`
/// therefore means "not enumerated or none available", never "denied". Gated by
/// the `recording` capability — an unsupported platform answers `Unsupported`
/// with no spawn. Failures funnel through [`to_ipc_error`]; the picker swallows
/// them to the prior list (a transient enumeration failure never blanks the
/// picker).
#[tauri::command]
pub async fn recording_list_sources(
    state: State<'_, AppState>,
) -> Result<RecordingSourcesVm, IpcError> {
    if !crate::macos_version::recording_supported() {
        return Err(to_ipc_error(CoreError::Unsupported(
            "recording is not available on this platform".to_owned(),
        )));
    }
    state.recorder.list_sources().await.map_err(to_ipc_error)
}

/// This device's stable ULID — once per process.
///
/// The device's ULID lives in the device-local identity file `keeper-settings`
/// keeps (121.4), adopted once from `sync.db`'s `device` row, so recording
/// needs neither git nor `keeper-sync`.
///
/// Cached, because the identity cannot change while the process lives.
#[cfg(desktop)]
pub(crate) fn device_ulid(data_dir: &Path) -> Result<String, IpcError> {
    static DEVICE_ULID: OnceLock<String> = OnceLock::new();
    if let Some(cached) = DEVICE_ULID.get() {
        return Ok(cached.clone());
    }
    let id = keeper_settings::identity::device_id(data_dir).map_err(|err| IpcError {
        code: IpcErrorCode::Internal,
        message: format!("the device identity could not be read: {err}"),
        account_id: None,
        retriable: true,
    })?;
    Ok(DEVICE_ULID.get_or_init(|| id).clone())
}

/// The mobile twin: there is no `sync.db` to read.
///
/// Folder sync is a desktop-only dependency, and a phone or tablet has no
/// recorder (`MobileRecorder::is_available` is `false` and its `run_session`
/// returns `Unsupported`). The refusal is that recorder's own
/// ([`MobileRecorder::refused`]) on iOS and Android alike, so the two paths are
/// indistinguishable to a caller, and it refuses before a session folder is
/// created rather than after.
#[cfg(not(desktop))]
pub(crate) fn device_ulid(_data_dir: &Path) -> Result<String, IpcError> {
    Err(to_ipc_error(keeper_recorder::MobileRecorder::refused()))
}

/// Mint a session's immutable identity: `<device ULID>-<session ULID>`.
///
/// Device-scoped by AD-73, so two machines recording into one synced folder in
/// the same minute cannot collide however identical their rendered paths are.
/// One scalar, because story 42 makes it a primary key; split on the single `-`
/// to recover the device half, which Crockford's alphabet guarantees is
/// unambiguous (it has no `-`); safe inside a markdown link and a shell word,
/// because story 42 offers it as copyable text and as a `session:` link target.
pub(crate) fn mint_session_id(data_dir: &Path) -> Result<String, IpcError> {
    Ok(format!("{}-{}", device_ulid(data_dir)?, ulid::Ulid::new()))
}

/// A recording session into a `keeper-files` drive (119.4): segments are
/// written in place and write-back uploads each once it settles (119.2), so
/// nothing is asserted, ruled or pushed here; durability is read from the
/// drive: `committed` is "its manifest change is in the outbox", `pushed` is
/// "delivered with its content".
struct FilesRecordingSync;

impl RecordingSyncPort for FilesRecordingSync {
    fn ensure_lfs_rule(&self, _profile_id: &str, _extension: &str) -> Result<bool, String> {
        Ok(false)
    }

    fn note_finished(&self, _profile_id: &str, _path: &Path) -> bool {
        false
    }

    fn request_push(&self, _profile_id: &str) {}

    fn path_durability(&self, profile_id: &str, path: &Path) -> Result<SegmentDurability, String> {
        let held = crate::files_drives::by_id(profile_id)
            .ok_or_else(|| format!("this device holds no drive {profile_id}"))?;
        // Daemon mode (0.14.1 S1): keeperd's replica answers.
        crate::files_drives::durability_at(&held, path).map(segment_durability_of)
    }
}

/// A drive file's durability in the recorder's four words: `Local` is none
/// of them, `Committed` its change waiting in the outbox, `Pushed` delivered
/// with its content. A drive has no verify step.
fn segment_durability_of(
    found: Option<keeper_files::readers::PathDurability>,
) -> SegmentDurability {
    use keeper_files::readers::PathDurability;
    SegmentDurability {
        committed: matches!(
            found,
            Some(PathDurability::Committed | PathDurability::Pushed)
        ),
        pushed: matches!(found, Some(PathDurability::Pushed)),
        verified: false,
        problem: None,
    }
}

/// `(committed, pushed)` of a drive file's durability, for the shell's
/// keeper-files tests (119.4-AC4).
#[cfg(test)]
pub(crate) fn segment_durability_for_test(
    found: Option<keeper_files::readers::PathDurability>,
) -> (bool, bool) {
    let durability = segment_durability_of(found);
    (durability.committed, durability.pushed)
}

/// Everything one sidecar event does (Story 17.2 + 18.4 + 41.5): the snapshot
/// fold, the segment ledger, the finished-path assertion, and — at a terminal —
/// the session's single manifest write and its push.
///
/// A named type rather than the closure it used to be, because this story's
/// acceptance criteria are stated in COUNTS — 48 ledger lines, ONE
/// `.gitattributes` write, ONE `manifest.json` write, one push — and a closure
/// built inside [`recording_start`] is reachable only through a Tauri `State` and
/// a real `keeper-rec` child. Driving this directly with synthetic events is also
/// the only way to run a four-hour session in a millisecond.
pub(crate) struct RecordingSink {
    /// The platform-free session machine every event folds through.
    pub(crate) machine: RecordingSession,
    /// This session's manifest — written ONCE, at [`Self::finalize`].
    pub(crate) manifest: SessionManifest,
    /// The snapshot the status poll, the tray tick and the disk guard read.
    pub(crate) status: Arc<Mutex<RecordingStatusVm>>,
    /// The notification port for the Story 18.4 fault/warning triad.
    pub(crate) platform: Arc<dyn Platform>,
    /// The destination profile this session commits into (Story 41.5), or `None`
    /// for a plain folder.
    pub(crate) sync: Option<RecordingSyncSession>,
    /// The archive half of this session (Story 42.1), or `None` when the app has
    /// no `archive.db` open. Shared with the status path's durability reader —
    /// same session, same row, one place that knows how to describe it.
    pub(crate) archive: Option<Arc<RecordingArchiveSession>>,
    /// Reports a microphone loss the machine accepted. A closure so the sink
    /// unit-tests without the app's managed telemetry; production hands it to
    /// [`keeper_telemetry::Telemetry::capture_mic_lost`].
    pub(crate) mic_lost: Box<dyn FnMut(MicLossCause) + Send>,
    /// Which causes this session already reported, indexed by the cause. The
    /// sidecar repeats a loss — a failed fallback sends a second `micLost`,
    /// silence and loss re-arm when audio returns — and the count is of
    /// sessions that lost the microphone for a cause, not of warning lines.
    pub(crate) mic_lost_reported: [bool; 3],
    /// How long its microphone was silent, for the manifest.
    pub(crate) silent: SilentTime,
    /// The recorded time the snapshot carries, pauses left out.
    pub(crate) clock: SessionClock,
    /// Who can still write its files, where this process knows it.
    pub(crate) writers: Option<Writers>,
    /// The session's lock, where it could be made.
    pub(crate) lock: Option<Arc<SessionLock>>,
}

impl RecordingSink {
    /// Fold one sidecar event.
    ///
    /// A rejected event (the machine's `apply` said no — a second `Failed`
    /// against an already-terminal session) does nothing at all: the ledger, the
    /// assertion and the manifest are consequences of a transition that did not
    /// happen.
    pub(crate) fn handle(&mut self, event: RecordingEvent) {
        // Story 22.5: while debug mode is on, every sidecar event lands as one
        // timestamped line in the session's `events.log` (beside
        // `manifest.json`) — the raw stream a bug report needs. Gated and
        // best-effort inside the helper; zero cost while off.
        if crate::debug_log::enabled() {
            // Linux's recorder pauses before it stops, so that the clock stands while the
            // last file is closed: whoever reads this is told, or takes it for a person's.
            let line = match &event {
                RecordingEvent::Paused => "Paused (by a person, or as the first step of a stop)",
                event => &format!("{event:?}"),
            };
            crate::debug_log::session_event(self.manifest.folder(), line);
        }
        let segment = segment_ledger_entry(&event);
        let mic_loss = match &event {
            RecordingEvent::Warning { code, .. } => MicLossCause::from_warning_code(code),
            _ => None,
        };
        let said = event.clone();
        // Machine + snapshot fold, plus the Story 18.4 onset-deduped fault/
        // warning notification (see `fold_recording_event`).
        if !fold_recording_event(
            &mut self.machine,
            &self.status,
            self.platform.as_ref(),
            event,
        ) {
            return;
        }
        self.clock.fold(&said, &self.status);
        self.silent.hear(&said, keeper_recorder::epoch_ms_now());
        // Only a warning the machine accepted counts: one before capture
        // started or after the session settled is not a recording's loss.
        let first = mic_loss.filter(|&cause| !self.mic_lost_reported[cause as usize]);
        if let Some(cause) = first {
            self.mic_lost_reported[cause as usize] = true;
            (self.mic_lost)(cause);
        }
        if let Some(entry) = segment {
            // The absolute path is built from the ledger entry, before it moves
            // into the ledger: what is asserted is then exactly the line that was
            // recorded, never a second guess at the name. The segment lives in
            // the session folder by construction — the sidecar writes nowhere
            // else — so joining the folder is a fact, not a search.
            let path = self.manifest.folder().join(&entry.file);
            // Story 42.1: the index learns the same closed segment the ledger is
            // about to record and 41.5 is about to assert — one row per (session,
            // index, track), path RELATIVE to the destination root. Sent from
            // `&entry` before the move so the row and the ledger line describe
            // the same bytes with no second guess and no clone. Best-effort like
            // both of its neighbours: a message on a channel, never a rotation
            // the recorder can notice.
            if let Some(archive) = self.archive.as_ref() {
                // The host clock, read here rather than passed in, because a
                // close time is a fact about when THIS host saw the rotation —
                // the PTS bounds beside it are the capture clock's answer.
                archive.segment(
                    self.manifest.folder(),
                    &entry,
                    Local::now().timestamp_millis(),
                );
            }
            self.manifest.record_segment(entry);
            self.commit_finished_segment(&path);
        }
        if matches!(
            self.machine.state(),
            SessionState::Finalized | SessionState::Recovered | SessionState::Failed
        ) {
            self.finalize();
        }
    }

    /// Hand one closed segment to the destination profile (Story 41.5, FR-136):
    /// assert that it is finished, then ask for a push if this session's policy
    /// publishes per segment.
    ///
    /// **Never slow, never fallible.** The assertion is a `try_send` into a
    /// bounded queue and the push is handed to the runtime, because this runs on
    /// the driver task that also folds every event into the live snapshot: a sink
    /// that waited on the network would stall the status the tray, the banner and
    /// the disk guard read. Committing is the engine's next pass, not this call.
    ///
    /// A plain-folder destination reaches none of it.
    fn commit_finished_segment(&self, path: &Path) {
        let Some(sync) = self.sync.as_ref() else {
            return;
        };
        // The engine refuses an assertion outside the profile's recordings root
        // by contract (Story 41.4). Refusing it here too keeps a misplaced
        // session from spending a warn line per rotation on a fact that was true
        // before the first one.
        if !path.starts_with(&sync.recordings_root) {
            tracing::debug!(
                profile = %sync.profile_id,
                "recordings sync: this session is not inside the profile's recordings root, so its segments take the ordinary settle window"
            );
            return;
        }
        sync.port.note_finished(&sync.profile_id, path);
    }

    /// Close the session as its recorder left it, or `None`: then it is unfinished, on the
    /// disk as well, and the rule for a crash takes it up.
    fn close(&self) -> Option<HeldSession> {
        if !self.writers.as_ref().is_none_or(Writers::are_through) {
            return None;
        }
        let writer = Writer::IsDone(self.lock.clone());
        let id = self.manifest.session_id();
        let mut held = HeldSession::open(self.manifest.folder(), id, &writer)
            .inspect_err(|why| tracing::warn!(?why, "the session is not where it was recorded"))
            .ok()?;
        let state = ManifestStatus::from_state(self.machine.state());
        let now = chrono::Local::now().to_rfc3339_opts(chrono::SecondsFormat::Secs, false);
        held.close(&self.manifest, state, Some(now)).then_some(held)
    }

    /// The end of the session: the ONE `manifest.json` write, then the policy's
    /// push (Story 41.5, FR-146).
    ///
    /// **Why the manifest is written here and nowhere else.** It used to be
    /// rewritten on every event, so a four-hour session rewrote its metadata 48
    /// times under a recorder that was still running — and for a synced
    /// destination that is 48 working-tree changes, each one a commit saying
    /// nothing new about a segment that was already committed. The manifest a
    /// live folder needs is already there: `create_with_meta` wrote it, status
    /// `recording`, before the sidecar spawned, which is precisely what the
    /// recovery pass keys off. The price is that a crash mid-session loses the
    /// host-clock PTS bounds of the segments it had closed (they exist only in
    /// the events, and the recovery reconcile rebuilds the ledger from the files
    /// on disk); the segments themselves are never at risk, and FR-146 makes
    /// that trade deliberately.
    ///
    /// Best-effort, like every write this sink makes: a failure is LOGGED ONLY.
    /// It must never change `machine` state or force the snapshot to `Failed`,
    /// because the single-child start-guard keys off that snapshot and a false
    /// `Failed` would let a second `keeper-rec` child spawn.
    ///
    /// **Not while a file of it may still be written, or has its in-progress name.** Then
    /// the folder stays as a crash would leave it, and is closed by the rule for one: once
    /// the recorder is gone, or by the next start of keeper.
    pub(crate) fn finalize(&mut self) {
        // Story 21.5: the wall-clock end stamp rides the terminal manifest write
        // (ISO-8601 with offset, host-owned clock). EVERY terminal rebuilds the
        // segment list from disk — disk is authoritative (final segment, DW-992
        // backfill, real sizes) — before that write.
        self.manifest.microphone_silent_seconds =
            self.silent.seconds(keeper_recorder::epoch_ms_now());
        let Some(closed) = self.close() else {
            tracing::warn!("recording manifest: this session is not finished yet");
            crate::note_recording_ipc::finish(&self.manifest, false);
            return;
        };
        self.manifest = closed.manifest().clone();
        // Story 42.1: the session's row is completed here, from the manifest that
        // was just reconciled and written — so the row and the folder say the
        // same thing about the same session, and the row's `ended_ts` is the
        // stamp the manifest carries rather than a second clock read.
        //
        // `INSERT OR REPLACE` on the session id, so this REPLACES the start row
        // rather than adding a second. A duplicate finalize sends none: a session
        // that is closed is not opened again.
        if let Some(archive) = self.archive.as_ref() {
            archive.finalized(&closed);
        }
        drop(closed);
        // The session's own push, whatever the policy says: `SessionEnd`
        // publishes here and only here, `Immediate` has published every segment
        // already and this publishes the manifest's commit, `Window` waits for
        // its hours. Which of those happens is the engine's decision — this only
        // says the session is over.
        if let Some(sync) = self.sync.as_ref() {
            sync.port.request_push(&sync.profile_id);
        }
        // Story 42.4 (FR-142): the minute the recording stops is the entire
        // window in which anything will ever be written about it, so the note
        // stub is composed and written HERE — after the manifest, because it is
        // composed from the manifest's own reconciled facts rather than from a
        // second reading of the session, and last, because it is the only thing
        // in this method the session does not depend on. Best-effort throughout:
        // see `write_recording_note_stub` for why a note that cannot be written
        // is never a recording failure.
        //
        // Story 88.9: a session started from a note loses the note's tags, and
        // that note is its note while a block in it names the session — on
        // disk or in an open editor; otherwise, a failed session's too, it
        // gets the ordinary stub. Then any tags a crash left are swept.
        if crate::note_recording_ipc::finish(&self.manifest, false)
            != crate::note_recording_ipc::NoteFinish::Done
        {
            note_stub_at_finalize(
                &self.manifest,
                self.sync.as_ref().map(|sync| sync.profile_id.as_str()),
            );
        }
        crate::note_recording_ipc::sweep_stale_tags(Duration::ZERO);
        // AD-348: a finished session on a drive that keeps voices is queued
        // for transcription on this Mac. After everything else and off this
        // task: the hook only checks and enqueues, on the blocking pool, and
        // a session that cannot be transcribed is a log line, never a
        // recording failure. A failed session holds nothing worth hearing.
        if !matches!(self.machine.state(), SessionState::Failed) {
            crate::transcribe_ipc::after_recording(
                Arc::clone(&self.platform),
                self.manifest.folder().to_path_buf(),
                self.sync.as_ref().map(|sync| sync.profile_id.clone()),
            );
        }
    }
}

/// This process's archive seam, or `None` when there is no `archive.db` to write
/// into (Story 42.1).
///
/// The handle comes from [`AccountManager`], which opened the ONE writer for this
/// process at construction. The recording path deliberately has no handle of its
/// own: a second one would mean a second connection to `archive.db`, and one
/// writer is the whole premise of the archive's design.
fn recording_archive_port(state: &AppState) -> Option<Arc<dyn RecordingArchivePort>> {
    match state.accounts.archive() {
        Some(handle) => Some(Arc::new(WriterChannelArchive(handle))),
        None => {
            // Not an error and not a degrade worth a second line per session:
            // the database is derivable from the folders, so an unindexed
            // session is one `rebuild_from_disk` away from being indexed.
            tracing::warn!(
                "recordings archive: this app has no archive database open, so this session records without being indexed"
            );
            None
        }
    }
}

/// Repoint a retitled session's row at the folder it just moved to (Story 42.1,
/// matrix row 11).
///
/// A retitle is not a session, so it does not open a [`RecordingArchiveSession`]:
/// it has no codec, no frame rate and no live durability to speak for, and the
/// only thing that changed is where the folder is. Sending the path alone is
/// what keeps a retitle from writing nulls over the two columns that exist in no
/// manifest.
///
/// Silent about a session outside the destination root — the retitle command
/// already refused that case before the move, so reaching it here would mean the
/// root moved under us mid-call, and an index that declines to store an absolute
/// path has nothing to add to a log the rename already wrote.
#[cfg(desktop)]
fn index_retitled_session(
    state: &AppState,
    root: &Path,
    destination: &Path,
    manifest: &SessionManifest,
) {
    let Some(port) = recording_archive_port(state) else {
        return;
    };
    index_retitled_session_on(port.as_ref(), root, destination, manifest);
}

/// Start the (at most one) recording session (Story 16.6 + 17.2 + 40.3,
/// FR-68/FR-69/FR-71/FR-127/FR-128/FR-145, AD-33/AD-37/AD-65/AD-73): render the
/// `recording.path_template` setting into a per-session folder under the
/// destination root, create it with its initial `recording` `manifest.json`,
/// spawn the driver task (fresh `keeper-rec` child; NDJSON events fold through
/// the platform-free session machine into the polled status snapshot AND the
/// segment ledger), and return the initial snapshot. The sidecar writes
/// `screen-0000.mov` (then `screen-0001.mov`, … on rotation) inside the folder.
///
/// The template is the namer, so the folder may NEST (`2026/2026-08-06 1536`),
/// the collision ordinal is the template's own `{seq}` wherever it put it, and
/// the path this creates is the path Settings → Recording previewed — same
/// renderer, same clock read, no second implementation (AD-65).
///
/// The session also gains its immutable identity here (`meta.sessionId`), because
/// the folder name is a label from story 40.4 onward and an archive row cannot be
/// keyed on a label.
///
/// A still-live prior session is an honest error — never two capture children.
/// Every fallible read happens BEFORE anything is created, and what an attempt
/// did create it removes on the way out ([`SessionScaffold`]), so a failed start
/// leaves no folder for the recovery pass to find. Pre-spawn failures funnel
/// through [`to_ipc_error`] (no session task exists yet); once the driver task
/// exists nothing it does can fail the session — the terminal manifest write, the
/// finished-path assertion and the push are all logged-only, and none of them
/// flips the live session to `failed` (the single-child start-guard keys off the
/// snapshot).
///
/// Story 41.5: when the destination resolves to a recordings-flagged profile, the
/// session also carries a sync half — the profile's LFS rule is written here,
/// before the sidecar spawns, and every closed segment is asserted to that
/// profile from the sink. A plain folder carries none of it.
///
/// Story 41.7: when that profile lives on removable media that is not attached,
/// the start is REFUSED by name ([`destination_volume_refusal`]) before the
/// recovery pass and before any folder is created. Not a degrade to the plain
/// folder — see the comment at the call site.
#[tauri::command]
// The command mirrors the wire: each optional capture selection + the three
// optional meta fields arrive as separate IPC args (Tauri flattens the invoke
// payload) — grouping them into a struct here would only add a second shape
// for the same data.
#[allow(clippy::too_many_arguments)]
pub async fn recording_start(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    telemetry: State<'_, Arc<keeper_telemetry::Telemetry>>,
    target: Option<RecordingTargetVm>,
    system_audio: Option<bool>,
    microphone_enabled: Option<bool>,
    microphone_device_id: Option<String>,
    camera_enabled: Option<bool>,
    camera_device_id: Option<String>,
    meta_title: Option<String>,
    meta_participants: Option<String>,
    meta_note: Option<String>,
    // Story 42.5: the metadata card's tag field, exactly as typed — one
    // comma-separated line, not a list. The split used to live in TypeScript
    // and the trim again here, which made the frontend a second place that
    // decided what a tag is; both now happen once, in `tags::split_list`.
    meta_tags: Option<String>,
    meta_custom: Option<Vec<keeper_recordings::recording::SessionMetaField>>,
    // Story 88.9: the note whose `record = "new"` block pressed Start. The
    // session is linked to it and the note is tagged while it records; the
    // block names the session itself, from the webview, once this answers.
    note: Option<keeper_recordings::recording::LinkedNote>,
) -> Result<RecordingStartedVm, IpcError> {
    let mut start = SessionStart {
        target,
        system_audio,
        microphone_enabled,
        microphone_device_id,
        camera_enabled,
        camera_device_id,
        meta_title,
        meta_participants,
        meta_note,
        meta_tags,
        meta_custom,
        note,
        destination: None,
        audio_extension: "m4a",
        pause: None,
        quiet: QuietAlarm::default(),
        writers: None,
        warning: None,
    };
    // Only a Mac asks. Linux's recorder asks nobody, and would answer that at once.
    if cfg!(target_os = "macos") {
        start = settled(&state, start).await?;
    }
    start = bound_for(&state.platform, start).await?;
    let warning = start.warning.clone();
    let recorder = Arc::clone(&state.recorder);
    let quiet = start.quiet.clone();
    let recorder = move |lock| Arc::new(recorder.for_session(lock, quiet));
    let started = start_recording_session(app, &state, telemetry.inner(), start, recorder).await?;
    if let Some(warning) = warning {
        // Started from the tray or by a hotkey there may be no window to read it in.
        keeper_recordings::recording::notify_recording_warning(&*state.platform, &warning);
    }
    Ok(started)
}

/// How long a start waits for the drives to be listed. It records into the plain folder
/// then: a recording that begins elsewhere is worth more than one that does not begin.
const DRIVES_WITHIN: Duration = Duration::from_secs(3);

/// Where this start records into, settled before there is a session. keeper's window has
/// just opened, a hotkey is pressed, and who holds the drives has not listed them yet: that
/// is waited for, because "not listed" is not "not there". A recording that goes into the
/// plain folder although it belongs into a drive says so from its first moment.
pub(crate) async fn bound_for(
    platform: &Arc<dyn Platform>,
    mut start: SessionStart,
) -> Result<SessionStart, IpcError> {
    if start.destination.is_some() {
        return Ok(start);
    }
    let data_dir = platform.data_dir().map_err(to_ipc_error)?;
    let resolve = || {
        let (data_dir, platform) = (data_dir.clone(), Arc::clone(platform));
        off_async_runtime(move || {
            let table = || destination_profile_table(&platform);
            #[cfg(desktop)]
            let are_all = crate::files_drives::are_listed();
            let destination = effective_recording_destination(&data_dir, &table);
            // Another drive is open, and the chosen one may be on its way.
            #[cfg(desktop)]
            if destination.missed == Some(MissedDestination::NotHere) && !are_all {
                return RecordingDestination {
                    missed: Some(MissedDestination::NotListed),
                    ..destination
                };
            }
            destination
        })
    };
    let until = tokio::time::Instant::now() + DRIVES_WITHIN;
    let mut destination = resolve().await?;
    while destination.missed == Some(MissedDestination::NotListed)
        && tokio::time::Instant::now() < until
    {
        tokio::time::sleep(Duration::from_millis(50)).await;
        destination = resolve().await?;
    }
    if let Some(missed) = destination.missed {
        let sentence = missed.sentence(&destination.root);
        tracing::warn!(target: "keeper::recording", ?missed, "{sentence}");
        start.warning = Some(match start.warning.take() {
            Some(other) => format!("{other}. {sentence}"),
            None => sentence,
        });
    }
    start.destination = Some(destination);
    Ok(start)
}

/// What this start records, settled once and before there is a session: the switches as
/// they stand, and the system's answer about the microphone. Capture itself would bring
/// that question up where nobody has answered it yet, and a start waits only so long for
/// its first sound, while a person may think longer. Whichever way the start came, from a
/// view, a note, the tray or a hotkey.
async fn settled(state: &AppState, mut start: SessionStart) -> Result<SessionStart, IpcError> {
    use keeper_core::registry;
    let data_dir = state.platform.data_dir().map_err(to_ipc_error)?;
    let microphone = match start.microphone_enabled {
        Some(explicit) => explicit,
        None => registry::get_recording_microphone(&data_dir).map_err(to_ipc_error)?,
    };
    let system_audio = match start.system_audio {
        Some(explicit) => explicit,
        None => registry::get_recording_system_audio(&data_dir).map_err(to_ipc_error)?,
    };
    start.microphone_enabled = Some(microphone);
    start.system_audio = Some(system_audio);
    if !microphone {
        return Ok(start);
    }
    let answer = state
        .recorder
        .request_microphone()
        .await
        .map_err(to_ipc_error)?;
    if answer == TccPermission::Granted {
        return Ok(start);
    }
    without_the_microphone(start).ok_or_else(|| IpcError {
        code: IpcErrorCode::Internal,
        message: crate::recording_audio::NO_MICROPHONE.to_owned(),
        account_id: None,
        retriable: true,
    })
}

/// The system lets keeper hear no microphone: the session is one without it, and says so.
/// Asked for all the same it could end the whole session, picture and all. `None` where
/// nothing is left to record.
pub(crate) fn without_the_microphone(mut start: SessionStart) -> Option<SessionStart> {
    let has_picture = !matches!(start.target, Some(RecordingTargetVm::AudioOnly));
    if !has_picture && start.system_audio == Some(false) {
        return None;
    }
    start.microphone_enabled = Some(false);
    start.microphone_device_id = None;
    // No full stop: whoever says it goes on ("— the recording is still running.").
    start.warning = Some(
        "This is recorded without your microphone, which keeper may not use: allow it in System \
         Settings, Privacy & Security, Microphone"
            .to_owned(),
    );
    Some(start)
}

/// A recording that has begun.
#[derive(Debug, Clone, PartialEq, Serialize, TS)]
#[serde(rename_all = "camelCase")]
#[ts(export)]
pub struct RecordingStartedVm {
    #[serde(flatten)]
    #[ts(flatten)]
    pub status: RecordingStatusVm,
    /// Its identity: what a note's block names it by.
    pub session_id: String,
    /// Whether the note it was started from says already that it records. `false` for a
    /// start from no note, and where the note could not be written, or not in time: the
    /// recording goes on without that.
    pub linked: bool,
}

/// What one start asks for: [`recording_start`]'s arguments, and what only an audio
/// recording into a chosen drive says (`recording_audio.rs`).
pub(crate) struct SessionStart {
    pub target: Option<RecordingTargetVm>,
    pub system_audio: Option<bool>,
    pub microphone_enabled: Option<bool>,
    pub microphone_device_id: Option<String>,
    pub camera_enabled: Option<bool>,
    pub camera_device_id: Option<String>,
    pub meta_title: Option<String>,
    pub meta_participants: Option<String>,
    pub meta_note: Option<String>,
    pub meta_tags: Option<String>,
    pub meta_custom: Option<Vec<keeper_recordings::recording::SessionMetaField>>,
    pub note: Option<keeper_recordings::recording::LinkedNote>,
    /// Where this one session goes; `None` is the destination in force.
    pub destination: Option<RecordingDestination>,
    /// The container an audio-only session's recorder writes.
    pub audio_extension: &'static str,
    /// How it is paused, when its recorder can.
    pub pause: Option<PauseControl>,
    /// How its recorder is told that the person knows of a silent microphone.
    pub quiet: QuietAlarm,
    /// Who can write the session's files, where its recorder runs in this process.
    pub writers: Option<Writers>,
    /// What the person has to know of this session from its first moment.
    pub warning: Option<String>,
}

#[cfg(test)]
impl SessionStart {
    /// Sound from the microphone, and nothing else said.
    pub(crate) fn nothing_asked() -> Self {
        Self {
            target: Some(RecordingTargetVm::AudioOnly),
            system_audio: None,
            microphone_enabled: Some(true),
            microphone_device_id: None,
            camera_enabled: Some(false),
            camera_device_id: None,
            meta_title: None,
            meta_participants: None,
            meta_note: None,
            meta_tags: None,
            meta_custom: None,
            note: None,
            destination: None,
            audio_extension: "m4a",
            pause: None,
            quiet: QuietAlarm::default(),
            writers: None,
            warning: None,
        }
    }
}

/// One session at a time, and the next one only once the last one's files are written.
pub(crate) fn refuse_a_second_session(run: Option<&RecordingRun>) -> Result<(), IpcError> {
    let Some(run) = run else {
        return Ok(());
    };
    let (message, retriable) = if !status_lock(&run.status).state.is_terminal() {
        ("a recording is already running", false)
    } else if !run.driver.has_ended() {
        ("the last recording is still being saved", true)
    } else {
        return Ok(());
    };
    Err(IpcError {
        code: IpcErrorCode::Internal,
        message: message.to_owned(),
        account_id: None,
        retriable,
    })
}

#[cfg(desktop)]
fn keeper_ends() -> IpcError {
    IpcError {
        code: IpcErrorCode::Internal,
        message: "keeper is closing".to_owned(),
        account_id: None,
        retriable: false,
    }
}

/// Before anything is made: a start that is refused here leaves no trace.
fn refuse_while_keeper_ends() -> Result<(), IpcError> {
    #[cfg(desktop)]
    if crate::quitting::stopping() {
        return Err(keeper_ends());
    }
    Ok(())
}

/// Run `launch`, unless keeper ends: one step, so no stop comes in between
/// ([`crate::quitting::unless_stopping`]).
fn launch_unless_keeper_ends<T>(launch: impl FnOnce() -> T) -> Result<T, IpcError> {
    #[cfg(desktop)]
    return crate::quitting::unless_stopping(launch).ok_or_else(keeper_ends);
    #[cfg(not(desktop))]
    Ok(launch())
}

/// How long a start waits for its note to be tagged. It records without that then.
const LINKED_WITHIN: Duration = Duration::from_secs(3);

/// Tag the note a session was started from, before it records and off the runtime: that
/// waits for a lock and for a disk. Whether it is tagged; `None` where the `stop` came
/// first: then nothing records, and the note is let go of again, however late the tags
/// come.
async fn linked_before_a_stop(
    note: Option<keeper_recordings::recording::LinkedNote>,
    session_id: String,
    manifest: &SessionManifest,
    stop: &mut tokio::sync::oneshot::Receiver<()>,
) -> Option<bool> {
    let tags = tauri::async_runtime::spawn_blocking(move || {
        #[cfg(all(desktop, debug_assertions))]
        if crate::quitting::stalls("link") {
            std::thread::sleep(Duration::from_secs(12));
        }
        note.is_some_and(|note| crate::note_recording_ipc::tag(&note, &session_id))
    });
    let linked = tokio::select! {
        biased;
        _ = stop => None,
        tagged = tokio::time::timeout(LINKED_WITHIN, tags) => {
            Some(matches!(tagged, Ok(Ok(true))))
        }
    };
    if linked.is_none() {
        let_go_of_the_note(manifest);
    }
    linked
}

/// The session never began: its note is no longer the one that records.
fn let_go_of_the_note(manifest: &SessionManifest) {
    let session = manifest.clone();
    tauri::async_runtime::spawn_blocking(move || {
        crate::note_recording_ipc::finish(&session, false);
    });
}

/// A session's folder, claimed for as long as anything of it can still be written: past
/// the end of the driver, however that ends, where a writer outlives it.
struct Claimed {
    reservation: Option<LiveFolderReservation>,
    writers: Option<Writers>,
    /// What says the same to another keeper, and to this one of a recorder that is a
    /// program of its own.
    lock: Option<Arc<SessionLock>>,
}

impl Drop for Claimed {
    fn drop(&mut self) {
        let Some(writers) = self.writers.take().filter(Writers::any) else {
            return;
        };
        let held = (self.reservation.take(), self.lock.take());
        tauri::async_runtime::spawn(async move {
            writers.ended().await;
            drop(held);
        });
    }
}

/// What a start made on the disk.
pub(crate) struct Made {
    pub(crate) data_dir: PathBuf,
    pub(crate) session_id: String,
    pub(crate) folder: PathBuf,
    /// The folders above it that were not there before, from the root down.
    pub(crate) above: Vec<PathBuf>,
    pub(crate) lock: Option<Arc<SessionLock>>,
}

impl Made {
    /// The session itself, once its recorder has done with it: not another one that has
    /// come to lie there.
    fn hold(&self) -> Result<HeldSession, Unfinished> {
        let writer = Writer::IsDone(self.lock.clone());
        HeldSession::open(&self.folder, Some(&self.session_id), &writer)
    }

    /// Take it back, because nothing was recorded. Whether nothing of it is left to be
    /// finished.
    pub(crate) fn take_back(&self) -> bool {
        let is_gone = match self.hold() {
            Ok(held) => held.take_back(&self.above),
            Err(why) => why == Unfinished::Missing,
        };
        if is_gone {
            crate::unfinished_recordings::forget(&self.data_dir, &self.session_id);
        }
        is_gone
    }

    /// The session never began to record: nothing of it is kept, neither its folder nor
    /// its id. Where there is something in it all the same, that is finished.
    fn never_began(&self, archive: Option<&RecordingArchiveSession>) {
        if !self.take_back() {
            self.close_what_is_left(archive);
        }
    }

    /// The recorder is gone, and its last word did not close the session: do so by the rule
    /// for a crash, now. Nothing happens to one that is over.
    fn close_what_is_left(&self, archive: Option<&RecordingArchiveSession>) {
        let Ok(mut held) = self.hold() else { return };
        if held.finish() != Unfinished::Finished {
            return;
        }
        if let Some(archive) = archive {
            archive.finalized(&held);
        }
        drop(held);
        finish_recovered_notes(std::slice::from_ref(&self.folder), false);
    }
}

const NEVER_BEGAN: &str = "Stopped before anything was recorded";

/// The whole start, for whichever recorder records it ([`recording_start`]'s contract).
/// `recorder` is handed the lock of the session, for a recorder that is a program of its
/// own.
///
/// Answers that a recording has begun once it has: its recorder hears, and it is settled
/// whether the note it was started from is tagged. Until then the session may be taken
/// back, so nobody is told its id; the slot is free meanwhile, so the status is there to
/// be read and a stop is heard, and is the answer.
pub(crate) async fn start_recording_session<R: Recorder + Send + Sync + 'static>(
    app: tauri::AppHandle,
    state: &AppState,
    telemetry: &Arc<keeper_telemetry::Telemetry>,
    start: SessionStart,
    recorder: impl FnOnce(Option<Arc<SessionLock>>) -> Arc<R> + Send,
) -> Result<RecordingStartedVm, IpcError> {
    // It asks the disk of the destination, which may take long.
    let begun = in_place(|| begin_recording_session(app, state, telemetry, start, recorder))?;
    let answer = begun.began.await;
    let linked = answer
        .unwrap_or_else(|_| Err(NEVER_BEGAN.to_owned()))
        .map_err(|message| IpcError {
            code: IpcErrorCode::Internal,
            message,
            account_id: None,
            retriable: true,
        })?;
    let status = status_lock(&begun.status).clone();
    Ok(RecordingStartedVm {
        status,
        session_id: begun.session_id,
        linked,
    })
}

/// A session whose driver runs.
struct Begun {
    session_id: String,
    status: Arc<Mutex<RecordingStatusVm>>,
    /// Once it records: whether its note is tagged. Else why it did not begin; gone
    /// without a word where it was stopped before.
    began: tokio::sync::oneshot::Receiver<Result<bool, String>>,
}

/// The one answer to a start, given by whoever comes first to know it.
type Answer = Arc<Mutex<Option<tokio::sync::oneshot::Sender<Result<bool, String>>>>>;

fn answer_with(answer: &Answer, began: Result<bool, String>) {
    if let Some(answer) = plain_lock(answer).take() {
        // Nobody may be there to hear it.
        let _ = answer.send(began);
    }
}

/// [`start_recording_session`] up to the driver in its slot.
fn begin_recording_session<R: Recorder + Send + Sync + 'static>(
    app: tauri::AppHandle,
    state: &AppState,
    telemetry: &Arc<keeper_telemetry::Telemetry>,
    start: SessionStart,
    recorder: impl FnOnce(Option<Arc<SessionLock>>) -> Arc<R>,
) -> Result<Begun, IpcError> {
    let SessionStart {
        target,
        system_audio,
        microphone_enabled,
        microphone_device_id,
        camera_enabled,
        camera_device_id,
        meta_title,
        meta_participants,
        meta_note,
        meta_tags,
        meta_custom,
        note,
        destination,
        audio_extension,
        pause,
        quiet,
        writers,
        warning,
    } = start;
    // Tags a crash or a failed stop left behind go first, while nothing that
    // could be tagged is recording; a live session keeps its own.
    crate::note_recording_ipc::sweep_stale_tags(Duration::ZERO);
    // A note that cannot be reached is refused before anything is created.
    if let Some(note) = note.as_ref() {
        crate::note_recording_ipc::check_start(note)?;
    }
    // Story 19.2/19.3/20.1 + the spec *Recording remembers which sources are on*:
    // which sources this session captures is resolved further down, beside the
    // other persisted settings — `None` (no explicit choice reached the command)
    // now means "whatever this device last chose", which needs `data_dir`.
    // Story 19.1: map the picker's selected target into the manifest capture
    // target + the sidecar's video-target params. `None` (no picker selection)
    // preserves the 16.6 main-display default. A vanished application fails
    // cleanly at the sidecar (an honest `error` → `Failed`), never here.
    let (capture_target, target_display_id, application, audio_only) =
        resolve_capture_target(target);

    // Settings/destination are resolved BEFORE the `recording_run` start-guard so
    // the pre-record recovery scan below runs OUTSIDE that slot lock. `data_dir`
    // and `directory` are pure reads (no session side effect); the destination
    // create/probe/free-space gate still runs under the guard further down. Read
    // once, at Start time — never re-read mid-session (AD-25): a mid-session edit
    // persists and mirrors both surfaces but only affects the next Recording
    // Session.
    let data_dir = state.platform.data_dir().map_err(to_ipc_error)?;
    // Story 41.2 + 41.5: the destination is a resolved DECISION, and the whole
    // decision is read HERE, once. `directory` is its root — what the template
    // renders under, what the disk guard probes — and the profile half is what
    // the driver task commits into. Re-resolving either per segment would let a
    // settings edit repoint a running session (AD-25).
    let destination = destination.unwrap_or_else(|| {
        effective_recording_destination(&data_dir, &|| destination_profile_table(&state.platform))
    });
    let directory = destination.root.clone();
    // Best-effort recovery of any session a prior crash left stale under the folder that
    // is recorded into (Story 17.3, FR-73, AD-37): the startup's own pass
    // ([`recover_orphaned_recordings_impl`]), for a destination that was not there then.
    // Beside the start and never before it: another folder's files may be large and its
    // drive slow, and nothing of it concerns this session, whose own folder is reserved
    // before it has a manifest. A failure is logged in the core pass.
    let (repairs, below) = (app.clone(), directory.clone());
    tauri::async_runtime::spawn_blocking(move || {
        use tauri::Manager as _;
        repair_below(&repairs.state::<AppState>(), &below);
    });

    let mut guard = slot_lock(&state.recording_run);
    refuse_a_second_session(guard.as_ref())?;
    // Under the lock: a stop of keeper that comes later waits for it, and finds this
    // session to finish.
    refuse_while_keeper_ends()?;
    #[cfg(all(desktop, debug_assertions))]
    if crate::quitting::stalls("start") {
        std::thread::sleep(Duration::from_secs(60));
    }

    // The destination pre-flight gate (Story 19.5, AD-33): the user-chosen (or
    // default `~/Movies/keeper`) folder is probed shell-side — exists-or-
    // creatable via `create_dir_all`, writable via a real probe-file
    // write+remove (metadata perms are unreliable on macOS), free space via
    // `fs4::available_space` — and the pure core `evaluate_destination`
    // decides. A rejection blocks HERE, before the collision-suffix loop /
    // `SessionManifest::create` / any sidecar spawn: no session folder is
    // created and no capture begins.
    let creatable_or_exists = std::fs::create_dir_all(&directory).is_ok() && directory.is_dir();
    let writable = creatable_or_exists && destination_writable(&directory);
    // An exists-but-unprobeable volume must not block capture on a broken
    // probe: an errored probe reads as "plenty" (only a real low figure
    // rejects). The 0 on the non-directory branch never surfaces — the pure
    // decision checks NotADirectory first.
    let free_bytes = if creatable_or_exists {
        fs4::available_space(&directory).unwrap_or_else(|e| {
            tracing::warn!("recording destination free-space probe failed: {e}");
            u64::MAX
        })
    } else {
        0
    };
    evaluate_destination(
        creatable_or_exists,
        writable,
        free_bytes,
        RECORDING_MIN_FREE_BYTES,
    )
    .map_err(|reason| {
        to_ipc_error(CoreError::Recording(RecordingError::DestinationInvalid {
            reason,
        }))
    })?;
    // Every fallible READ happens here, above anything that touches the
    // filesystem. It used to sit below the folder creation, which meant a
    // registry hiccup returned an error while leaving a `recording` manifest on
    // disk for the recovery pass to surface as an interrupted session that never
    // started (Story 17.5 + 19.5, FR-72). The getters default + clamp/normalize,
    // so a fresh install starts with the authored figures. Read once — a later
    // edit never mutates a running session; it applies to the next one.
    let segment_mb =
        keeper_core::registry::get_recording_segment_mb(&data_dir).map_err(to_ipc_error)?;
    let duration_cap_minutes = keeper_core::registry::get_recording_duration_cap_minutes(&data_dir)
        .map_err(to_ipc_error)?;
    let fps = keeper_core::registry::get_recording_fps(&data_dir).map_err(to_ipc_error)?;
    // Story 21.1/21.2: codec + capture scale, normalized by the registry reads,
    // carried as additive wire params (absent ⇒ h264 / 100 on older sidecars).
    let codec = keeper_core::registry::get_recording_codec(&data_dir).map_err(to_ipc_error)?;
    let scale_percent =
        keeper_core::registry::get_recording_scale_percent(&data_dir).map_err(to_ipc_error)?;
    // Which sources this session captures (Story 19.2/19.3/20.1 + the spec
    // *Recording remembers which sources are on*). An explicit argument wins —
    // it is what the person is looking at on the cards — and `None` falls back
    // to the stored preference rather than a constant, so a start that reached
    // this command without the cards ever rendering (the palette verb, the
    // global hotkey, a restart of a finished session) captures what this device
    // last chose. All three default to ON when nothing is stored.
    let system_audio = match system_audio {
        Some(explicit) => explicit,
        None => {
            keeper_core::registry::get_recording_system_audio(&data_dir).map_err(to_ipc_error)?
        }
    };
    let mic_on = match microphone_enabled {
        Some(explicit) => explicit,
        None => keeper_core::registry::get_recording_microphone(&data_dir).map_err(to_ipc_error)?,
    };
    let camera_on = match camera_enabled {
        Some(explicit) => explicit,
        None => keeper_core::registry::get_recording_camera(&data_dir).map_err(to_ipc_error)?,
    };
    // Story 21.3 meets a camera that is now ON by default: an audio-only target
    // records no camera, whatever the switch says. Without this the two
    // audio-only sub-modes disagree — with system audio the sidecar takes the
    // SCStream path and DOES write `camera-####.mov` beside the audio for a
    // session the person asked to be audio only; without it
    // (`beginAudioOnlyMicSession`) there is no camera leg at all, so the
    // manifest's `devices.camera = true` would be a claim about a file that was
    // never written. The pre-flight gate already drops the camera leg for this
    // target, so this is also what makes Start's arithmetic and the session
    // agree.
    let camera_on = camera_on && !audio_only;
    // Story 22.7: the persisted echo-cancellation switch, read HERE like every
    // other setting — the sidecar binds the voice-processing unit once at Start,
    // so a later edit applies to the next session only. Folded into the mic
    // selection so the key can only ever reach a mic-on wire, and only when the
    // mic block itself is emitted.
    let echo_cancellation =
        keeper_core::registry::get_recording_echo_cancellation(&data_dir).map_err(to_ipc_error)?;
    // The one resolved flag per source feeds BOTH the sidecar wire
    // (`SessionParams`) and the manifest (`SessionDevices`), so an off session
    // honestly records `devices.microphone = false` / `camera = false`, writes
    // no track or `camera-####` file, and touches no Microphone/Camera TCC. The
    // device ids stay the cards' per-session pick; `None` is the system default.
    let microphone = mic_on.then_some(MicSelection {
        device_id: microphone_device_id,
        echo_cancellation,
    });
    let camera = camera_on.then_some(CameraSelection {
        device_id: camera_device_id,
    });
    // Story 40.3: the template names the session, and the EFFECTIVE template is
    // always concrete — absent, blank and unparseable all degrade to
    // `DEFAULT_TEMPLATE` on read, so a start can never fail on what is stored.
    // The parse below therefore cannot fail in practice; it is mapped rather
    // than unwrapped because a start refusing with 40.1's own sentence is still
    // better than a panic if that invariant ever breaks.
    let template_source = effective_path_template(&data_dir)?;
    let template = PathTemplate::parse(&template_source).map_err(|reason| {
        to_ipc_error(CoreError::Recording(RecordingError::TemplateInvalid {
            reason,
        }))
    })?;
    // ONE clock read for the whole start, and it is the same context the preview
    // builds (AD-65): a second `Local::now()` below this line could name a folder
    // in the next minute and make the card's promise false by a hair.
    let now = Local::now();
    // The folder-name title is the SAME trimmed value the manifest records, read
    // back off the block below rather than re-derived: a folder named from one
    // trim rule and a manifest written from another is a session whose name and
    // whose title disagree, and nothing on screen would show it.
    // Story 21.5 + 22.3: the optional user metadata, trimmed, with blank entries
    // dropped (a custom row needs a NAME; a blank value is legal) — plus the
    // session's immutable identity, which is why the block is now ALWAYS written.
    // It used to be omitted when the user typed nothing, and an omitted block
    // would mean a session with no id at all.
    //
    // Story 45.19: those rules moved into `SessionMeta::from_input`, whole and
    // unchanged, because the editor on the FINISHED session applies the same
    // form and had nowhere to read them from. Two copies of "is this field
    // blank" and "where does one tag end" is how a field starts round-tripping
    // differently depending on which surface last saved it.
    let session_id = mint_session_id(&data_dir)?;
    // Before there is a folder: what is in it says from the first whether it has a lock.
    let lock = crate::unfinished_recordings::lock_session(&data_dir, &session_id).map(Arc::new);
    let session_meta = keeper_recordings::recording::SessionMeta {
        linked_note: note.clone(),
        unlocked: lock.is_none(),
        ..keeper_recordings::recording::SessionMeta::from_input(
            Some(session_id.clone()),
            &keeper_recordings::recording::SessionMetaInput {
                title: meta_title.as_deref(),
                participants: meta_participants.as_deref(),
                note: meta_note.as_deref(),
                // Story 42.5: one tokenisation, in the tag module, for the one field
                // whose separator is a comma. What lands in `manifest.json` is still
                // the user's own text — the canonical form is applied later, by
                // `RecordingRow::from_manifest`, on the way into the index. The
                // manifest says what they typed; the row says what it means.
                tags: meta_tags.as_deref(),
                custom: meta_custom.as_deref().unwrap_or(&[]),
            },
        )
    };
    let title = session_meta.title.clone();
    let devices = SessionDevices {
        system_audio,
        // Story 19.3: the mic leg is live — the manifest records whether this
        // session captures a microphone track.
        microphone: mic_on,
        // Story 20.1: the camera leg is live — whether this session writes the
        // separate `camera-####.mov` files.
        camera: camera_on,
    };
    let started_at = now.to_rfc3339_opts(chrono::SecondsFormat::Secs, false);
    // All above may have waited for a disk, and so may what comes next: asked again below.
    let created = refuse_while_keeper_ends().and_then(|()| {
        create_session_folder(
            &state.reserved_recording_folders,
            &directory,
            &template,
            &now,
            title.as_deref(),
            |folder| {
                SessionManifest::create_with_meta(
                    folder,
                    capture_target.clone(),
                    devices,
                    Some(session_meta.clone()),
                    Some(started_at.clone()),
                )
            },
        )
    });
    let (manifest, folder, reservation) = created.inspect_err(|_| {
        crate::unfinished_recordings::forget(&data_dir, &session_id);
    })?;
    // Story 21.3: an audio-only session seeds `audio-0000.m4a`; the classic video
    // session keeps `screen-0000.mov` (17.1's `nextSegmentPath` then numbers
    // rotations either way). The extension beside it is this session's media
    // extension — the one the LFS rule has to cover.
    let (seed_name, media_extension) = session_media_seed(audio_only, audio_extension);
    // Story 41.5: open this session's sync half — destination profile, push
    // policy, LFS rule — BEFORE any sidecar exists, so the one working-tree
    // change it makes happens while nothing is recording (FR-137). `None` for a
    // plain folder and for a machine with no engine: both record to disk and
    // commit nothing, which is the degrade this epic is built around (NFR-34).
    let sync = open_recording_sync(&destination, media_extension, None);
    #[cfg(all(desktop, debug_assertions))]
    if crate::quitting::stalls("made") {
        std::thread::sleep(Duration::from_secs(5));
    }
    // Story 42.1: open this session's archive half; its row is inserted by the driver. HERE,
    // because a row needs both halves of what has just become true: the folder
    // exists (so there is a path to describe) and the destination is resolved (so
    // there is a root to describe it RELATIVE to, which is what lets the row
    // survive a retitle moving the folder or the tree being cloned onto another
    // machine). `None` when the app has no `archive.db` open — the index is a
    // cache of what the folders already say, so a session that cannot be indexed
    // still records, and `rebuild_from_disk` can add it later.
    //
    // `codec` is cloned rather than read back off `params` below because the row
    // must be sent before the driver task and the durability reader are built,
    // and both of them take the archive half.
    let archive = recording_archive_port(state).map(|port| {
        Arc::new(
            RecordingArchiveSession::open(
                port,
                session_id.clone(),
                &destination,
                codec.clone(),
                fps,
            )
            .with_tag_reporter(Arc::new(|session_id, tags| {
                #[cfg(desktop)]
                crate::notes_vault::set_recording_tags(session_id, tags);
                #[cfg(not(desktop))]
                let _ = (session_id, tags);
            })),
        )
    });
    // Story 41.6: the same seam, asked the other way round. The sink pushes
    // facts INTO the engine as it records; this reads one fact back out on the
    // status poll. Minted here, from the session's own resolved profile, so a
    // mid-session destination edit cannot repoint a running session's durability
    // at a profile it never wrote into (AD-25) — and `None` for a plain folder,
    // which is `local` by definition and asks nothing of anyone.
    let durability = sync.as_ref().map(|sync| {
        Arc::new(RecordingDurabilityReader::new(
            sync.profile_id.clone(),
            Arc::clone(&sync.port),
            archive.clone(),
        ))
    });
    let params = SessionParams {
        // Seeding `screen-0000.mov` lets 17.1's `nextSegmentPath` produce
        // `screen-0001.mov`, … inside the folder with no Swift change.
        output_path: folder.join(seed_name).to_string_lossy().into_owned(),
        // Story 19.1: an application target wins; otherwise the selected display
        // (or `None` = main display, the unchanged 16.6 path).
        display_id: target_display_id,
        application,
        system_audio,
        // Story 19.3: `Some` only when the mic source is enabled — the wire
        // then carries `micEnabled` (+ `micDeviceId` for a specific device).
        microphone,
        // Story 20.1: `Some` only when the webcam is enabled — the wire then
        // carries `cameraEnabled` (+ `cameraDeviceId` for a specific device).
        camera,
        segment_mb,
        // Minutes → seconds for the sidecar's `maxSegmentSeconds` (30 → 1800).
        max_segment_seconds: u32::from(duration_cap_minutes) * 60,
        // Story 19.5: the persisted frame rate (already normalized to
        // {10, 15, 30, 60} by the registry read) rides the wire as the
        // always-present `fps`.
        fps,
        codec,
        scale_percent,
        audio_only,
    };
    let status = Arc::new(Mutex::new(RecordingStatusVm {
        state: RecordingUiState::Preflight,
        segments_closed: 0,
        started_at_epoch_ms: None,
        // The session is a folder now (Story 17.2) — the VM points at it.
        output_path: Some(folder.to_string_lossy().into_owned()),
        error: None,
        // A new session starts clean (Story 19.4): the sticky warning slot is
        // reset here and ONLY here — the sink below never writes `None` back.
        warning,
        alarm: None,
        // Byte figures are read-time (filled by `recording_snapshot`) and the
        // cap is surfaced from the run (Story 18.3) — the stored snapshot the
        // driver keeps carries zeros, never inventing size or a cap here.
        on_disk_bytes: 0,
        current_segment_bytes: 0,
        segment_cap_mb: 0,
        // Derived at every read (Story 41.6), never folded from an event: the
        // stored snapshot carries the on-this-Mac reading and `with_disk_figures`
        // replaces it with the engine's answer on each poll.
        durability: RecordingDurabilityVm::local(),
        // Capture has not begun; the sink writes it from the first sound or frame.
        clock: None,
    }));
    let (stop_tx, stop_rx) = tokio::sync::oneshot::channel::<()>();

    let task_status = status.clone();
    // The platform port rides into the driver task for the Story 18.4 triad's
    // native-notification leg: the sink and the run-failure fallback both
    // dispatch through it on an `error`/`warning` onset.
    let task_platform = state.platform.clone();
    // The archive half rides in beside them (Story 42.1): the sink writes this
    // session's segment rows and its completion. The durability reader built
    // above holds the other `Arc` — one session, one row, two writers of it —
    // so this is the last use and moves rather than clones.
    let task_archive = archive;
    // A content-free count of microphone losses, gated by diagnostics consent
    // inside telemetry; the sink decides only which losses are new.
    let task_telemetry = Arc::clone(telemetry);
    // What the driver task needs to run a recordings-index refresh that a
    // trigger deferred while this session recorded (the archive follows every
    // recordings root) — cloned out now, because the task outlives this call.
    let index_handles = RecordingsIndexHandles::of(state);
    let clock = SessionClock::new(pause.is_some());
    let task_clock = clock.clone();
    // The handle is stored into the run slot below (Story 18.2): aborting it is
    // the quit kill-timeout's force-kill lever (see `RecordingRun::driver`).
    let task_writers = writers.clone();
    let recorder = recorder(lock.clone());
    let made = Arc::new(Made {
        above: reservation.made_above.clone(),
        data_dir,
        session_id: session_id.clone(),
        folder,
        lock: lock.clone(),
    });
    let unmade = Arc::clone(&made);
    crate::unfinished_recordings::remember(&made.data_dir, &session_id, &made.folder);
    let (tells, began) = tokio::sync::oneshot::channel();
    let answer: Answer = Arc::new(Mutex::new(Some(tells)));
    let (held_note, held_session) = (note.clone(), session_id.clone());
    let mut stop_rx = stop_rx;
    let session = async move {
        let claimed = Claimed {
            reservation: Some(reservation),
            writers: task_writers.clone(),
            lock,
        };
        let left_archive = task_archive.clone();
        // It ends before it records anything, because `why`.
        let never_began = {
            let (status, platform) = (task_status.clone(), task_platform.clone());
            let (made, archive) = (Arc::clone(&made), left_archive.clone());
            let writers = task_writers.clone();
            move |why: String| async move {
                // Not while its recorder may still make a file: then it is for the next start.
                if !writers.as_ref().is_some_and(Writers::any) {
                    let took = move || made.never_began(archive.as_deref());
                    let _ = tauri::async_runtime::spawn_blocking(took).await;
                    status_lock(&status).output_path = None;
                }
                fail_recording_snapshot(&status, platform.as_ref(), why);
            }
        };
        // Story 88.9: the note is tagged before anything records, and the finalize
        // takes the tags away.
        let linked =
            linked_before_a_stop(note, made.session_id.clone(), &manifest, &mut stop_rx).await;
        let Some(linked) = linked else {
            never_began(NEVER_BEGAN.to_owned()).await;
            drop(claimed);
            // `answer` goes with this, and that is the answer.
            return release_deferred_recordings_index_rebuild(index_handles);
        };
        // Whether it records or did, and why it did not begin.
        let began = Arc::new(AtomicBool::new(false));
        let failed = Arc::new(Mutex::new(None));
        let (begins, answers, fails) = (began.clone(), answer.clone(), failed.clone());
        let session_manifest = manifest.clone();
        // Fold sidecar events through the platform-free machine into the shared
        // snapshot as they arrive (live — unlike `drive_session`'s buffered
        // replay), and hand every closed segment to the destination profile.
        let mut sink_state = RecordingSink {
            machine: RecordingSession::new(),
            manifest,
            status: task_status.clone(),
            platform: task_platform.clone(),
            sync,
            archive: task_archive,
            mic_lost: Box::new(move |cause| task_telemetry.capture_mic_lost(cause)),
            mic_lost_reported: [false; 3],
            silent: SilentTime::default(),
            clock: task_clock,
            writers: task_writers.clone(),
            lock: made.lock.clone(),
        };
        let sink = Box::new(move |event: RecordingEvent| {
            let has_begun = begins.load(Ordering::SeqCst);
            if !has_begun {
                match &event {
                    RecordingEvent::Failed { message } => {
                        *plain_lock(&fails) = Some(message.clone());
                        return;
                    }
                    // How it ended, before it began: there is nothing to finish.
                    RecordingEvent::Stopping | RecordingEvent::Finalized => return,
                    _ => {}
                }
            }
            let hears = matches!(event, RecordingEvent::CaptureStarted);
            if hears && !has_begun {
                begins.store(true, Ordering::SeqCst);
                // Its row in the index, from the manifest `create_with_meta` wrote, not
                // from the pieces it was built out of: so the row a rebuild would derive
                // from that file is the row written here. Once there is a recording, and
                // before its first segment.
                if let Some(archive) = &sink_state.archive {
                    archive.started(&sink_state.manifest);
                }
            }
            sink_state.handle(event);
            if hears {
                // It records from here on, and not before: whoever started it is told now.
                answer_with(&answers, Ok(linked));
            }
        }) as Box<dyn FnMut(RecordingEvent) + Send>;

        let stall_writers = task_writers.clone();
        let outcome = recorder
            .run_session(
                params,
                async move {
                    // A dropped sender (stop after terminal) must also resolve.
                    let _ = stop_rx.await;
                    #[cfg(not(all(desktop, debug_assertions)))]
                    drop(stall_writers);
                    #[cfg(all(desktop, debug_assertions))]
                    if ["recorder", "writer"]
                        .into_iter()
                        .any(crate::quitting::stalls)
                    {
                        // The second one leaves a thread behind that never lets go.
                        if let Some(writers) =
                            stall_writers.filter(|_| crate::quitting::stalls("writer"))
                        {
                            writers.begins().never_ended();
                        }
                        std::future::pending::<()>().await;
                    }
                    #[cfg(all(desktop, debug_assertions))]
                    if crate::quitting::stalls("panic") {
                        panic!("a debug build's seam");
                    }
                },
                sink,
            )
            .await;
        // The sidecar's own hold on the lock is over; this process has it still.
        drop(recorder);

        // A run failure (spawn fault, non-zero exit, unsupported) that did not
        // already surface as a terminal event becomes an honest failed snapshot —
        // with the Story 18.4 fault notification fired on onset (deduped against
        // the sink path inside `fail_recording_snapshot`).
        let fault = outcome.err().map(|error| error.to_string());
        if !began.load(Ordering::SeqCst) {
            // Stopped before anything played, or nothing could be opened. What was made is
            // taken back, and that is all: whatever lies in its place by now is not this
            // session's.
            let why = plain_lock(&failed).take().or(fault);
            let why = why.unwrap_or_else(|| NEVER_BEGAN.to_owned());
            answer_with(&answer, Err(why.clone()));
            let_go_of_the_note(&session_manifest);
            never_began(why).await;
            drop(claimed);
            return release_deferred_recordings_index_rebuild(index_handles);
        }
        if let Some(why) = fault {
            fail_recording_snapshot(&task_status, task_platform.as_ref(), why);
        }

        // The session can no longer write anything: release the live-folder
        // reservation (Story 17.3), so a later recovery pass may salvage this
        // folder if its manifest never reached a terminal status (a mid-
        // session write fault). Held to HERE — not the terminal event — so
        // the terminal reconcile+write in the sink above always completes
        // before the folder becomes recoverable. An aborted driver (quit
        // kill-timeout) drops the future, which drops this guard the same way.
        if !task_writers.as_ref().is_some_and(Writers::any) {
            let left = Arc::clone(&made);
            let _ = tauri::async_runtime::spawn_blocking(move || {
                left.close_what_is_left(left_archive.as_deref());
            })
            .await;
        }
        // Nobody waits for this: what keeper does not come to now the next start does.
        let platform = Arc::clone(&index_handles.platform);
        tauri::async_runtime::spawn_blocking(move || forget_once_archived(&platform, &made));
        drop(claimed);
        // The folder is released, so a recordings-index refresh that waited
        // for this session may run now (the archive follows every recordings
        // root). An aborted driver never gets here; the next trigger, or the
        // next start, runs whatever was deferred.
        release_deferred_recordings_index_rebuild(index_handles);
    };

    // The one step from which there is a recording: nothing slow stands between the
    // question whether keeper ends and the driver in its slot, where a stop finds it.
    let launched = launch_unless_keeper_ends(|| {
        // Whoever asks from here on which note records is told, tagged or not.
        if let Some(note) = held_note {
            crate::note_recording_ipc::hold(note, held_session);
        }
        *guard = Some(RecordingRun {
            session_id: session_id.clone(),
            stop_tx: Some(stop_tx),
            status: status.clone(),
            driver: Driver::spawn(session),
            // The meter denominator, captured from this session's settings read
            // (Story 18.3) — never re-read from the mutable store while live.
            segment_cap_mb: segment_mb,
            // The volume the disk guard probes (Story 18.5) — the resolved
            // destination the pre-start gate just validated.
            destination_dir: directory,
            // The session's durability reading (Story 41.6) — `None` for a plain
            // folder, which never asks the engine anything.
            durability,
            pause,
            quiet,
            writers,
            clock,
        });
    });
    if let Err(refused) = launched {
        unmade.take_back();
        return Err(refused);
    }

    // Story 18.5: the live disk-space guard. A ~1 Hz task probes the
    // destination volume's free space (the same `fs4` probe as the pre-start
    // gate, fail-open on error) while THIS session is live, lets the pure core
    // policy plan at most one warn and one graceful stop per session, and
    // executes via `apply_disk_guard_action`. Measurement and execution live
    // here in the shell; thresholds, latching, and copy live in keeper-core
    // (AD-33/AD-39).
    let guard_status = status.clone();
    let guard_platform = state.platform.clone();
    let guard_app = app.clone();
    tauri::async_runtime::spawn(async move {
        use tauri::Manager;
        let mut latch = DiskGuardLatch::default();
        loop {
            tokio::time::sleep(DISK_GUARD_POLL).await;
            // The guard lives exactly as long as its session: exit once the
            // run slot was cleared (acknowledge) or replaced by a newer
            // session (Arc identity — a fresh session runs its OWN guard with
            // a fresh latch), re-reading the session-captured volume each tick.
            let directory = {
                let app_state = guard_app.state::<AppState>();
                let slot = slot_lock(&app_state.recording_run);
                match slot.as_ref() {
                    Some(run) if Arc::ptr_eq(&run.status, &guard_status) => {
                        run.destination_dir.clone()
                    }
                    _ => return,
                }
            };
            // ... or once the session reached a terminal state: a finalized/
            // failed session must never warn, and the post-stop latch already
            // guarantees the floor leg cannot re-fire while finalizing.
            if status_lock(&guard_status).state.is_terminal() {
                return;
            }
            // Fail-open probe (the pre-start idiom): an errored `statvfs`
            // reads as "plenty" — never a warn or stop on a broken probe.
            let free_bytes = fs4::available_space(&directory).unwrap_or_else(|e| {
                tracing::debug!("recording disk guard: free-space probe failed (fail-open): {e}");
                u64::MAX
            });
            let action = plan_disk_guard_action(
                free_bytes,
                RECORDING_WARN_FREE_BYTES,
                RECORDING_MIN_FREE_BYTES,
                &mut latch,
            );
            apply_disk_guard_action(&guard_status, guard_platform.as_ref(), action, || {
                // The identical idempotent trigger the tray Stop / ⌘Q use —
                // the session finalizes on the normal graceful path, and a
                // racing user stop simply finds the one-shot already taken.
                // The question for the space may have taken long: a session
                // that came meanwhile is not the one it was asked for.
                let app_state = guard_app.state::<AppState>();
                stop_run(&app_state.recording_run, |run| {
                    Arc::ptr_eq(&run.status, &guard_status)
                });
            });
        }
    });

    Ok(Begun {
        session_id,
        status,
        began,
    })
}

/// How the live session is paused: `None` with nothing live, `Some(None)` when its
/// recorder cannot. The control is cloned out, so the slot is not held while it is asked.
pub(crate) fn live_pause_control(state: &AppState) -> Option<Option<PauseControl>> {
    let guard = slot_lock(&state.recording_run);
    let run = guard.as_ref()?;
    let live = status_lock(&run.status).state.is_live();
    live.then(|| run.pause.clone())
}

/// The person knows that the microphone of the live session is silent, and records without
/// it: the snapshot says so, and its recorder says it no more until it was heard again.
/// Shared by the [`recording_quiet_alarm`] command and the tray's item. Nothing to be known
/// is no error: the sound may have come back as it was pressed.
pub(crate) fn quiet_alarm(slot: &Mutex<Option<RecordingRun>>) {
    if let Some(run) = slot_lock(slot).as_ref() {
        if keeper_recorder::status::quiet_recording_alarm(&run.status) {
            run.quiet.ask();
        }
    }
}

/// Fire the graceful stop trigger of the live recording session, if any (Story
/// 16.6 + 18.1): the one-shot the driver task's `stop` future awaits. Shared
/// verbatim by the [`recording_stop`] command and the tray's **Stop Recording**
/// item, so both fire the identical idempotent trigger — a second stop (or a
/// stop after the session ended) is a no-op, never an error, never a kill.
pub(crate) fn stop_active_recording(state: &AppState) {
    stop_run(&state.recording_run, |_| true);
}

/// Stop the session in `slot` if it is the one that is meant: asked and done in one step.
pub(crate) fn stop_run(
    slot: &Mutex<Option<RecordingRun>>,
    is_meant: impl FnOnce(&RecordingRun) -> bool,
) {
    let mut guard = slot_lock(slot);
    if let Some(run) = guard.as_mut().filter(|run| is_meant(run)) {
        if let Some(tx) = run.stop_tx.take() {
            // A send failure means the driver task already ended — nothing to stop.
            let _ = tx.send(());
        }
    }
}

/// Whether a recording session is live. Nothing on disk is asked.
pub(crate) fn is_recording(state: &AppState) -> bool {
    live_snapshot(&state.recording_run).is_some_and(|(snapshot, ..)| snapshot.state.is_live())
}

/// Whether closing keeper would cut a recording: one that runs, or one of which something is
/// still being written. The slot is asked and never waited for; `None` where it stays taken,
/// as a start does that waits for its disk.
#[cfg(any(target_os = "linux", target_os = "macos"))]
pub(crate) fn recording_under_way(slot: &Mutex<Option<RecordingRun>>) -> Option<bool> {
    use std::sync::TryLockError;
    // The status is read under it once a second, for a moment.
    for _ in 0..20 {
        let run = match slot.try_lock() {
            Ok(run) => run,
            Err(TryLockError::Poisoned(run)) => run.into_inner(),
            Err(TryLockError::WouldBlock) => {
                std::thread::sleep(Duration::from_millis(10));
                continue;
            }
        };
        let run = run.as_ref();
        let writes = |run: &RecordingRun| run.writers.as_ref().is_some_and(Writers::any);
        return Some(refuse_a_second_session(run).is_err() || run.is_some_and(writes));
    }
    None
}

/// Read (clone) the current recording-session status snapshot (Story 16.6 +
/// 18.1) — the single authoritative figure the tray's ~1 Hz tick, the quit gate
/// and the tray's Reveal item render from. No session yet this app lifetime ⇒
/// the honest idle snapshot.
///
/// Blocking: the enrichment below stats every segment file. The `recording_status`
/// / `recording_acknowledge` commands take [`recording_snapshot_off_runtime`]
/// instead, which produces the identical figures without occupying the calling
/// thread; this synchronous form exists for the callers that have no runtime to
/// await on (the tray menu handler and `ExitRequested`).
pub(crate) fn recording_snapshot(state: &AppState) -> RecordingStatusVm {
    let Some((snapshot, segment_cap_mb, durability)) = live_snapshot(&state.recording_run) else {
        return RecordingStatusVm::idle();
    };
    with_disk_figures(snapshot, segment_cap_mb, durability.as_deref())
}

/// [`recording_snapshot`] for the `async` command path (Story 34.3, AD-34-5):
/// byte-identical figures, with the `read_dir`/`stat` half on the blocking pool
/// so a slow volume neither stalls the main thread (where macOS resolves
/// `startDragging`) nor holds a runtime worker. Since Story 41.6 the durability
/// read rides the same pool hop, for the same reason: it is a local index read,
/// but it is still a read.
pub(crate) async fn recording_snapshot_off_runtime(
    state: &AppState,
) -> Result<RecordingStatusVm, IpcError> {
    let Some((snapshot, segment_cap_mb, durability)) = live_snapshot(&state.recording_run) else {
        return Ok(RecordingStatusVm::idle());
    };
    off_async_runtime(move || with_disk_figures(snapshot, segment_cap_mb, durability.as_deref()))
        .await
}

/// The lock-held half of [`recording_snapshot`]: clone the driver-kept snapshot,
/// capture the session cap and take a handle on the session's durability reader,
/// releasing the slot before returning. `None` ⇒ no session this app lifetime.
///
/// Split from the disk half so "never hold the `recording_run` slot across
/// blocking `read_dir`/`stat` syscalls" (Story 18.3 — a slow/unreadable volume
/// must not stall `stop`/`start`/quit, which contend on that slot) is enforced by
/// the signature rather than by comment, and so the async path can keep the
/// non-`Send` guard entirely on its own thread and hand owned values to the pool.
/// The durability reader is `Arc`'d out for exactly that rule: asking the engine
/// is a read too, and it must not happen under this lock either.
/// Takes the slot rather than the whole state ([`acknowledge_recording_slot`]'s
/// convention) so it is unit-testable without an `AppState`.
pub(crate) fn live_snapshot(
    slot: &Mutex<Option<RecordingRun>>,
) -> Option<(
    RecordingStatusVm,
    u32,
    Option<Arc<RecordingDurabilityReader>>,
)> {
    let guard = slot_lock(slot);
    let run = guard.as_ref()?;
    // Bind the clone first so the transient `status` MutexGuard drops before
    // `guard` (both released as this returns).
    let mut snapshot = status_lock(&run.status).clone();
    run.clock.read(&mut snapshot);
    if let (Some(clock), Some(pause)) = (snapshot.clock.as_mut(), run.pause.as_ref()) {
        pause.read_level(clock);
    }
    Some((snapshot, run.segment_cap_mb, run.durability.clone()))
}

/// Settles once nothing can write into a cut-off session's files any more. This process
/// knows it of its own recorder's threads. A sidecar is told to die, and nobody hears
/// that it did: then this never settles.
#[cfg(desktop)]
async fn nobody_writes(writers: Option<Writers>) {
    match writers {
        Some(writers) => writers.ended().await,
        None => std::future::pending().await,
    }
}

/// Finish the recording session there is, as keeper ends (Story 18.2): fire the same
/// graceful trigger as every other Stop, then wait for the driver's own end, which comes
/// after the manifest's, for [`QUIT_FINALIZE_TIMEOUT`]. A driver that hangs is aborted,
/// which force-terminates a sidecar. What one that did not come through left open is
/// closed by the rule for a crash: here where it is certain that nobody writes in it any
/// more, else by the next start. At once with no session, or one that is over.
///
/// Every wait is bounded, also the one for the slot: a start holds it over whatever its
/// destination takes, and is refused before it makes anything once keeper ends.
#[cfg(desktop)]
pub(crate) async fn finish_recording(app: &tauri::AppHandle) {
    use tauri::Manager as _;

    let within = crate::quitting::left(QUIT_FINALIZE_TIMEOUT);
    let by = tokio::time::Instant::now() + within;
    let stops = app.clone();
    let session = tauri::async_runtime::spawn_blocking(move || {
        let state = stops.state::<AppState>();
        stop_active_recording(&state);
        let guard = slot_lock(&state.recording_run);
        guard.as_ref().map(|run| {
            let folder = status_lock(&run.status).output_path.clone();
            let folder = folder.map(PathBuf::from);
            let session = folder.map(|folder| (run.session_id.clone(), folder));
            (run.driver.clone(), run.writers.clone(), session)
        })
    });
    let (driver, writers, session) = match tokio::time::timeout_at(by, session).await {
        Ok(Ok(Some(session))) => session,
        Ok(Ok(None)) => return,
        Ok(Err(error)) => return tracing::error!(%error, "quit: the recording was not stopped"),
        Err(_) => return tracing::warn!("quit: a recording that is being started hangs"),
    };
    match tokio::time::timeout_at(by, driver.ended()).await {
        Ok(Ended::Through) if writers.as_ref().is_none_or(Writers::are_through) => return,
        Ok(Ended::Through) => tracing::warn!("quit: a file of the recording is not finished"),
        Ok(Ended::CutOff) => tracing::error!("quit: the recording broke off"),
        Err(_) => {
            tracing::warn!("quit: the recording did not finish in time; it is ended");
            driver.abort();
        }
    }
    // `abort()` only schedules the end; the kill of a sidecar comes with it.
    let killed = crate::quitting::left(QUIT_KILL_JOIN_TIMEOUT);
    let still = async {
        driver.ended().await;
        nobody_writes(writers).await;
    };
    if tokio::time::timeout(killed, still).await.is_err() {
        return tracing::warn!(
            "quit: the recorder may still write; the next start closes its files"
        );
    }
    let Some((id, folder)) = session else { return };
    let closed = tauri::async_runtime::spawn_blocking(move || {
        HeldSession::open(&folder, Some(&id), &Writer::IsDone(None))
            .is_ok_and(|mut held| held.finish() == Unfinished::Finished)
    });
    match tokio::time::timeout(crate::quitting::left(QUIT_KILL_JOIN_TIMEOUT), closed).await {
        Ok(Ok(true)) => tracing::info!("quit: what the recorder left open is closed"),
        _ => tracing::warn!("quit: the next start closes what the recorder left open"),
    }
}

/// Request a graceful stop of the live recording session (Story 16.6): fires the
/// one-shot stop trigger; the sidecar finalizes the file (`stopping` →
/// `finalized` on the polled snapshot) and exits. Idempotent — a second stop (or
/// a stop after the session ended) is a no-op, never an error, never a kill.
///
/// `async` per AD-34-5: Stop is the click that most often precedes a window drag,
/// and a non-`async` command would fire the trigger on the main thread.
#[tauri::command]
pub async fn recording_stop(state: State<'_, AppState>) -> Result<(), IpcError> {
    stop_active_recording(&state);
    Ok(())
}

/// Read the current recording-session status snapshot (Story 16.6) — the poll
/// the Recording view's active-session UI renders from. Infallible in practice
/// (only a blocking-pool join failure can error).
///
/// `async` per AD-34-5: this is polled at ~1 Hz for the whole session and stats
/// every segment file on each tick, so on the main thread it would contend with
/// `startDragging` roughly once a second.
#[tauri::command]
pub async fn recording_status(state: State<'_, AppState>) -> Result<RecordingStatusVm, IpcError> {
    recording_snapshot_off_runtime(&state).await
}

/// Acknowledge (dismiss) a settled recording session's outcome (Story 18.4): a
/// terminal session (`finalized`/`recovered`/`failed`) is cleared back to idle —
/// dropping `error`/`warning` so the held tray error rendering restores/drops on
/// the next ~1 Hz tick and the banner error variant hides — while a **live**
/// session is a strict no-op (never a silent stop). Returns the fresh snapshot
/// either way (the idle default after a clear; the untouched live snapshot on
/// the no-op).
///
/// Shares [`acknowledge_recording_slot`] — the actual clear — with the tray's
/// **Dismiss Error** item, which reaches it through the synchronous
/// [`acknowledge_recording`]. `async` per AD-34-5: the snapshot it returns stats
/// the session folder.
#[tauri::command]
pub async fn recording_acknowledge(
    state: State<'_, AppState>,
) -> Result<RecordingStatusVm, IpcError> {
    acknowledge_recording_slot(&state.recording_run);
    recording_snapshot_off_runtime(&state).await
}

/// Go on without the microphone that is silent ([`quiet_alarm`]).
#[tauri::command]
pub async fn recording_quiet_alarm(
    state: State<'_, AppState>,
) -> Result<RecordingStatusVm, IpcError> {
    quiet_alarm(&state.recording_run);
    recording_snapshot_off_runtime(&state).await
}

/// The tray's **Dismiss Error** path (Story 18.4): clear a terminal slot
/// ([`acknowledge_recording_slot`]) and return the resulting authoritative
/// snapshot. The [`recording_acknowledge`] command performs the same two steps
/// with the snapshot taken off the runtime (AD-34-5); the tray menu handler has no
/// runtime to await on, so it keeps the synchronous form.
pub(crate) fn acknowledge_recording(state: &AppState) -> RecordingStatusVm {
    acknowledge_recording_slot(&state.recording_run);
    recording_snapshot(state)
}

/// The EFFECTIVE destination ROOT for the callers that only need the folder —
/// `recording_start`, the recovery scans, the retitle root, the palette's reveal
/// and the template preview (Story 19.5, extended by Story 41.2).
///
/// Every one of them now sees the profile answer too, which is the whole point of
/// the story: a destination the settings card resolves to a synced folder and the
/// recorder resolves to something else would be two destinations. The platform is
/// threaded in for the engine the resolution may need, exactly as Story 40.4's
/// `sync_retitled_session` takes one.
pub(crate) fn effective_destination_dir(data_dir: &Path, platform: &Arc<dyn Platform>) -> PathBuf {
    effective_recording_destination(data_dir, &|| destination_profile_table(platform)).root
}

/// This machine's sync profiles, reduced to [`DestinationProfileRow`]s.
///
/// Routed through `crate::sync` exactly as Story 40.4's `sync_retitled_session`
/// is: the engine cannot exist without a usable `git` (AD-41), which is a runtime
/// fact rather than a build flag, and its absence is an answer here rather than a
/// failure anyone must handle.
///
/// [`ProfileTableNeed`] decides whether the engine may be BUILT for this answer.
/// A chosen destination is worth the probe; the implicit default is worth only an
/// engine that is already open (`start_supervisor` opens one at boot on every
/// machine where sync works at all).
#[cfg(desktop)]
fn destination_profile_table(_platform: &Arc<dyn Platform>) -> DestinationProfileTable {
    // Asked before the drives themselves: those that come in between are among them.
    let are_all = crate::files_drives::are_listed();
    let held = crate::files_drives::held_linked();
    if held.is_empty() && !are_all {
        return Err("keeper does not see its drives yet".to_owned());
    }
    Ok(held.iter().filter_map(files_destination_row).collect())
}

/// A `keeper-files` drive as a recordings destination: its `recordings`
/// role's folder, under the drive's folder on this device (119.4), joined
/// through `keeper_paths` only (a folder climbing out is no destination).
#[cfg(desktop)]
fn files_destination_row(held: &crate::files_drives::HeldDrive) -> Option<DestinationProfileRow> {
    let subfolder = held
        .roles
        .get(keeper_files_api::roles::RECORDINGS)?
        .to_owned();
    let root = match keeper_paths::lexical_join(&held.folder, &subfolder) {
        Ok(root) => root,
        Err(refusal) => {
            tracing::warn!(drive = %held.drive, ?refusal, "recordings: a drive's recordings folder is refused");
            return None;
        }
    };
    Some(DestinationProfileRow {
        id: held.id(),
        name: held.drive.clone(),
        local_path: held.folder.clone(),
        recordings: Some(RecordingsPlace { root, subfolder }),
        enabled: true,
    })
}

/// One held drive as the destination of a single session (`recording_audio.rs`), or
/// `None` when it has no recordings folder.
#[cfg(desktop)]
pub(crate) fn drive_destination(
    held: &crate::files_drives::HeldDrive,
) -> Option<RecordingDestination> {
    let row = files_destination_row(held)?;
    Some(RecordingDestination {
        root: row.recordings?.root,
        kind: RecordingDestinationKind::Profile,
        profile_id: Some(row.id),
        profile_name: Some(row.name),
        missed: None,
    })
}

/// The drive a recording started now would go to when nobody says where, if it is one.
pub(crate) fn effective_destination_profile(
    data_dir: &Path,
    platform: &Arc<dyn Platform>,
) -> Option<String> {
    effective_recording_destination(data_dir, &|| destination_profile_table(platform)).profile_id
}

/// iOS has no folder sync at all (`keeper-sync` is not even linked there), so
/// there is no synced folder to choose, none to default to, and none to collide
/// with. An empty table is the truth on that platform, not a degrade — which is
/// why this is `Ok`.
#[cfg(not(desktop))]
fn destination_profile_table(_platform: &Arc<dyn Platform>) -> DestinationProfileTable {
    Ok(Vec::new())
}

/// The startup orphan-recovery pass (Story 17.3, FR-73, AD-37): derive every
/// recordings root the archive follows — the EFFECTIVE destination (the same
/// [`effective_destination_dir`] source of truth `recording_start` uses) and
/// each enabled synced folder that holds recordings ([`recordings_roots`]) —
/// and run the core `recover_orphaned_sessions` scan over each, marking every
/// crash-orphaned `recording` manifest `recovered` on disk — the durable
/// signal Story 20.3's notice consumes. Every root rather than only the
/// destination, since the archive followed every recordings root: a session
/// that crashed in a second synced folder is an orphan too. Best-effort end
/// to end: any failure is logged and swallowed, never fatal (this runs on a
/// detached boot thread — see `lib.rs` `setup`).
///
/// Safe against a concurrent `recording_start` (the detached thread can still
/// be walking a slow volume after the user clicked Record): the scan holds the
/// [`AppState::recovery_scan`] mutex (serializing it against the pre-record
/// pass) and passes the SAME `is_active` predicate over
/// [`AppState::reserved_recording_folders`], so a folder a starting/live
/// session has reserved is skipped untouched — a live session's manifest is
/// never rewritten to `recovered` mid-capture.
pub(crate) fn recover_orphaned_recordings_impl(state: &AppState) {
    let handles = RecordingsIndexHandles::of(state);
    let Ok(data_dir) = handles.platform.data_dir() else {
        return;
    };
    // What is looked into here is not again as the drives are listed.
    unseen_roots(&handles.platform);
    let looked = repair(state, &data_dir, Repair::Start, &BTreeSet::new());
    // Story 42.1: the same pass, for the index — and since the archive followed
    // every recordings root, for EVERY root, not only the one recordings land
    // in today. The recovery walk above has just reconciled every manifest
    // under every root, so this is the moment those manifests are most worth
    // replaying into rows. Startup is NOT a moment nothing can be recording —
    // the user can click Record seconds after boot, while this thread is still
    // walking a slow volume — so this pass takes the reserved folders as its
    // skip set exactly as a triggered one does, and goes through the same
    // gate, so a settings save that lands during boot coalesces with it.
    run_recordings_index_rebuild(&handles, RecordingsIndexTrigger::because("keeper started"));
    std::thread::scope(|threads| {
        // Beside the notes: they may be waited for longer than a recorder still writes.
        let hindered = looked.hindered.clone();
        let (handles, data_dir) = (&handles, &data_dir);
        threads.spawn(move || {
            // The archive has them now: what was finished above goes from the list.
            let mut later = repair_and_tell(state, handles, data_dir, Repair::Listed, &hindered);
            later.waits |= looked.waits;
            later.hindered.extend(hindered);
            come_back_to_the_unfinished(state, handles, data_dir, later);
        });
        // Story 88.9: it may wait for the notes registry to list a recovered session's
        // note — the index must not wait with it. Then every open vault is swept of tags a
        // crash left, once the registry has listed and indexed them.
        finish_recovered_notes(&looked.finished, true);
        crate::note_recording_ipc::sweep_stale_tags(crate::note_recording_ipc::VAULT_WAIT);
    });
}

/// The recordings roots this process has looked into for what a crash left.
static ROOTS_SEEN: Mutex<BTreeSet<PathBuf>> = Mutex::new(BTreeSet::new());

/// Those of the recordings roots that are new to it.
pub(crate) fn unseen_roots(platform: &Arc<dyn Platform>) -> Vec<PathBuf> {
    let plans = recordings_index_plans(platform).unwrap_or_default();
    let mut seen = plain_lock(&ROOTS_SEEN);
    let mut roots: Vec<PathBuf> = plans.into_iter().map(|plan| plan.root).collect();
    roots.retain(|root| seen.insert(root.clone()));
    roots
}

/// The drives are others than before, and at first that is each time keeper starts: they
/// are listed only after [`recover_orphaned_recordings_impl`] ran. What that does is done
/// now for the recordings of those it did not see.
pub(crate) fn recordings_drives_changed(app: &tauri::AppHandle) {
    use tauri::Manager as _;
    let app = app.clone();
    // A thread of its own, as at the start: it may come back to a session for a long time.
    std::thread::spawn(move || {
        let Some(state) = app.try_state::<AppState>() else {
            return;
        };
        let handles = RecordingsIndexHandles::of(&state);
        let Ok(data_dir) = handles.platform.data_dir() else {
            return;
        };
        let roots = unseen_roots(&handles.platform);
        if roots.is_empty() {
            return;
        }
        let trigger = RecordingsIndexTrigger::because("a drive that holds recordings was listed");
        spawn_recordings_index_rebuild(&state, trigger);
        let nothing = BTreeSet::new();
        let mut later = crate::unfinished_recordings::Look::default();
        for root in &roots {
            let looked =
                repair_and_tell(&state, &handles, &data_dir, Repair::Below(root), &nothing);
            later.waits |= looked.waits;
            later.hindered.extend(looked.hindered);
        }
        come_back_to_the_unfinished(&state, &handles, &data_dir, later);
    });
}

/// The same for the one folder that is recorded into from now on.
fn repair_below(state: &AppState, below: &Path) {
    let handles = RecordingsIndexHandles::of(state);
    let Ok(data_dir) = handles.platform.data_dir() else {
        return;
    };
    let nothing = BTreeSet::new();
    let looked = repair_and_tell(state, &handles, &data_dir, Repair::Below(below), &nothing);
    come_back_to_the_unfinished(state, &handles, &data_dir, looked);
}

/// Which unfinished sessions a repair looks for.
#[derive(Clone, Copy)]
enum Repair<'a> {
    /// All there are, once at each start of keeper: a try of each is counted by it.
    Start,
    /// Those below one folder.
    Below(&'a Path),
    /// Those that are written down.
    Listed,
}

/// Finish what can be finished now. Whatever stays is written down, to be looked at again;
/// one that was tried often enough for now is left alone by all of them.
fn repair(
    state: &AppState,
    data_dir: &Path,
    which: Repair<'_>,
    skip: &BTreeSet<String>,
) -> crate::unfinished_recordings::Look {
    let _scan = plain_lock(&state.recovery_scan);
    let now = now_ms();
    let locks = crate::unfinished_recordings::locks(data_dir);
    let resting = crate::unfinished_recordings::resting(data_dir, now);
    let records = |folder: &Path| plain_lock(&state.reserved_recording_folders).contains(folder);
    let left_alone = |folder: &Path| resting.contains(folder) || records(folder);
    // Without a name of its own it takes no session that has one for its own.
    let device = device_ulid(data_dir).unwrap_or_default();
    let asked = |records| Asked {
        locks: &locks,
        records,
        // The Mac's recorder is a program of its own.
        outlives: cfg!(target_os = "macos"),
        device: Some(&device),
    };
    let mut looked = crate::unfinished_recordings::Look::default();
    // First those that are known by their own folders, wherever they are.
    if !matches!(which, Repair::Below(_)) {
        let about = crate::unfinished_recordings::About {
            now,
            first: matches!(which, Repair::Start),
            skip,
            asked: asked(&records),
            archived: &|folder| is_archived(&state.platform, folder),
        };
        looked = crate::unfinished_recordings::look(data_dir, &about);
    }
    let roots = match which {
        Repair::Start => recordings_index_plans(&state.platform).map_or_else(Vec::new, |plans| {
            plans.into_iter().map(|plan| plan.root).collect()
        }),
        Repair::Below(folder) => vec![folder.to_path_buf()],
        Repair::Listed => Vec::new(),
    };
    for root in roots {
        let found = recover_orphaned_sessions(&root, asked(&left_alone));
        if !found.finished.is_empty() {
            tracing::info!(
                count = found.finished.len(),
                "recovery marked orphaned session(s) recovered"
            );
        }
        looked.finished.extend(found.finished);
        for folder in &found.hindered {
            let id = crate::unfinished_recordings::write_down(data_dir, folder, Some(now));
            looked.hindered.extend(id);
        }
        for folder in found.live.iter().filter(|folder| !records(folder)) {
            crate::unfinished_recordings::write_down(data_dir, folder, None);
            looked.waits = true;
        }
    }
    looked
}

/// [`repair`], and tell of whatever it finished, the archive and the notes, until there is
/// no more of it: nothing that a repair came to is known only to itself.
fn repair_and_tell(
    state: &AppState,
    handles: &RecordingsIndexHandles,
    data_dir: &Path,
    which: Repair<'_>,
    skip: &BTreeSet<String>,
) -> crate::unfinished_recordings::Look {
    let mut all = repair(state, data_dir, which, skip);
    let mut finished = all.finished.clone();
    while !finished.is_empty() {
        let trigger = RecordingsIndexTrigger::because("an unfinished recording was finished");
        run_recordings_index_rebuild(handles, trigger);
        finish_recovered_notes(&finished, true);
        // The archive has them now, so they go from the list; and more may have come to
        // its end meanwhile.
        let skip = skip.union(&all.hindered).cloned().collect();
        let more = repair(state, data_dir, Repair::Listed, &skip);
        all.waits |= more.waits;
        all.hindered.extend(more.hindered);
        finished = more.finished;
        all.finished.extend_from_slice(&finished);
    }
    all
}

/// Look again, later in this run, at what this keeper could not finish: a session whose
/// recorder outlived the last keeper as soon as that ends, and one of which something did
/// not read once more, after a minute.
fn come_back_to_the_unfinished(
    state: &AppState,
    handles: &RecordingsIndexHandles,
    data_dir: &Path,
    looked: crate::unfinished_recordings::Look,
) {
    let nothing = BTreeSet::new();
    let mut hindered = looked.hindered;
    let mut waits = looked.waits;
    for round in 1_u32.. {
        let once_more = round <= 6 && !hindered.is_empty();
        if !waits && !once_more {
            return;
        }
        std::thread::sleep(Duration::from_secs(if round <= 6 { 10 } else { 60 }));
        #[cfg(desktop)]
        if crate::quitting::stopping() {
            return;
        }
        let skip = if round == 6 { &nothing } else { &hindered };
        let looked = repair_and_tell(state, handles, data_dir, Repair::Listed, skip);
        waits = looked.waits;
        hindered.extend(looked.hindered);
    }
}

/// Whether the archive has the finished session in `folder`, or never will: it follows no
/// root that holds this folder, or there is none.
fn is_archived(platform: &Arc<dyn Platform>, folder: &Path) -> bool {
    let (Ok(data_dir), Some(plans)) = (platform.data_dir(), recordings_index_plans(platform))
    else {
        return false;
    };
    let followed = plans.iter().any(|plan| folder.starts_with(&plan.root));
    if !followed || !keeper_core::archive::db::db_path(&data_dir).exists() {
        return true;
    }
    let holds = || {
        let conn = keeper_core::archive::db::open_readonly_archive_db(&data_dir).ok()?;
        let manifest = SessionManifest::load(folder).ok()?;
        keeper_recordings::archive_recordings::recordings::holds_session(&conn, &manifest).ok()
    };
    holds().unwrap_or(false)
}

/// Take a session off the list of unfinished ones: its manifest says that it is over, on
/// the disk, and the archive has it. Its rows are on their way when this begins.
fn forget_once_archived(platform: &Arc<dyn Platform>, made: &Made) {
    if !keeper_recordings::recording::session_is_over(&made.folder, &made.session_id) {
        return;
    }
    for _ in 0..20 {
        if is_archived(platform, &made.folder) {
            return crate::unfinished_recordings::forget(&made.data_dir, &made.session_id);
        }
        std::thread::sleep(Duration::from_millis(500));
    }
}

/// The handles a refresh needs, cloned out of [`AppState`] so a detached
/// thread — or the driver task, when it releases a session's folder — can run
/// one without the state.
#[derive(Clone)]
struct RecordingsIndexHandles {
    platform: Arc<dyn Platform>,
    archive: Option<keeper_core::archive::ArchiveHandle>,
    reserved: Arc<Mutex<HashSet<PathBuf>>>,
}

impl RecordingsIndexHandles {
    fn of(state: &AppState) -> Self {
        Self {
            platform: Arc::clone(&state.platform),
            archive: state.accounts.archive(),
            reserved: Arc::clone(&state.reserved_recording_folders),
        }
    }
}

/// The roots the archive follows right now, resolved from the registry and
/// the engine — or `None` when even the data dir cannot be found. Runs on
/// whatever thread calls it, which must not be the async runtime's: the table
/// is an engine read and the destination a registry read.
fn recordings_index_plans(platform: &Arc<dyn Platform>) -> Option<Vec<RecordingsRootPlan>> {
    let data_dir = match platform.data_dir() {
        Ok(data_dir) => data_dir,
        Err(error) => {
            tracing::warn!(%error, "archive rebuild: could not resolve the data dir (non-fatal)");
            return None;
        }
    };
    let table = destination_profile_table(platform);
    let destination = effective_recording_destination(&data_dir, &|| table.clone());
    Some(recordings_roots(&destination, &table))
}

/// One refresh of the recordings index, now, on this thread, under the gate
/// (the archive follows every recordings root): every forget the trigger
/// owes, then one [`keeper_core::archive::ArchiveHandle::rebuild_recordings`]
/// per [`recordings_roots`] plan — a profile root's with a probe over the
/// engine's own durability reading, the plain folder's with none — each
/// carrying the reserved session folders as its skip set and every planned
/// root as its neighbours.
///
/// Sent, not called: the writer owns the one connection to `archive.db`, and a
/// rebuild is exactly the operation that must not open a second. This thread
/// then waits for the writer to reach the end of what it sent
/// ([`keeper_core::archive::ArchiveHandle::settled`]) — still under the gate,
/// so one refresh is one refresh on disk too — and only then records the time
/// (`recordings.last_reconcile_ms`, what the daily reconcile counts its day
/// from) and tells the Recordings pane to read again. A writer that has
/// stopped records nothing and announces nothing: the index did not change.
///
/// **The skip set is a snapshot, and that is enough.** The reserved set is
/// read once here and every rebuild in this refresh carries it. A session
/// that starts AFTER the snapshot reserves its folder before that folder
/// exists, and every segment row it then sends is queued on the writer's
/// channel BEHIND the rebuild messages sent here — so the rebuild runs
/// before those rows land and cannot prune them. The only rows a rebuild can
/// prune are ones sent before it was queued, and every session that could
/// have sent one is in the snapshot.
fn run_recordings_index_rebuild(handles: &RecordingsIndexHandles, trigger: RecordingsIndexTrigger) {
    let Some(archive) = handles.archive.as_ref() else {
        return;
    };
    RECORDINGS_INDEX_GATE.run(trigger, |trigger| {
        let Some(plans) = recordings_index_plans(&handles.platform) else {
            return;
        };
        tracing::info!(
            reason = trigger.reason,
            roots = plans.len(),
            "archive rebuild: following every recordings root"
        );
        let skip: HashSet<PathBuf> = plain_lock(&handles.reserved).clone();
        let followed: Vec<keeper_recordings::archive_recordings::KnownRoot> =
            plans.iter().map(RecordingsRootPlan::known).collect();
        // A refresh that walked no root, or could not rebuild one, has not
        // matched the index to the folders, so it must not count as the day's
        // reconcile. Nor has one that did not know the drives.
        let walked = !plans.is_empty() && destination_profile_table(&handles.platform).is_ok();
        let sink = |step: RecordingsIndexStep| match step {
            RecordingsIndexStep::Rebuild { plan, probe } => {
                let mut request = keeper_recordings::archive_recordings::RebuildRequest::new(
                    plan.root.clone(),
                    &plan.root_kind(),
                    plan.profile_id.as_deref(),
                )
                .skipping(skip.iter().cloned())
                .beside(followed.iter().cloned());
                request.probe = probe;
                archive.rebuild_recordings(request);
            }
        };
        recordings_index_steps(
            plans,
            &|profile_id| durability_probe(&handles.platform, profile_id),
            &sink,
        );
        let Ok(every_root) = archive.settled().blocking_recv() else {
            return;
        };
        recordings_index_reconciled(&handles.platform, (walked && every_root).then(now_ms));
    });
}

/// A refresh has landed in the index: when it walked and rebuilt every root
/// (`reconciled` is when), remember that in the registry for the next launch
/// and in [`RECONCILE_CLOCK`] for this one; either way tell the webview, as a
/// forget or the roots that did rebuild may have changed the index.
fn recordings_index_reconciled(platform: &Arc<dyn Platform>, reconciled: Option<i64>) {
    if let Some(now) = reconciled {
        stamp_recordings_reconcile(platform, now);
    } else {
        tracing::info!(
            "archive rebuild: not every recordings root was rebuilt, so the daily reconcile is not counted"
        );
    }
    tell_recordings_changed();
}

/// Have the Recordings pane read its list again.
pub(crate) fn tell_recordings_changed() {
    use tauri::Emitter;

    let Some(app) = RECORDINGS_INDEX_APP.get() else {
        return;
    };
    if let Err(error) = app.emit(RECORDINGS_RECONCILED_EVENT, ()) {
        tracing::warn!(%error, "archive rebuild: the Recordings pane could not be told to read again");
    }
}

/// Record that every recordings root was walked at `now`.
fn stamp_recordings_reconcile(platform: &Arc<dyn Platform>, now: i64) {
    plain_lock(&RECONCILE_CLOCK).last_ms = Some(now);
    match platform.data_dir() {
        Ok(data_dir) => {
            if let Err(error) =
                keeper_core::registry::set_recordings_last_reconcile_ms(&data_dir, now)
            {
                tracing::warn!(%error, "archive rebuild: could not record when the index last matched the folders");
            }
        }
        Err(error) => {
            tracing::warn!(%error, "archive rebuild: could not resolve the data dir to record the reconcile (non-fatal)");
        }
    }
}

/// The event the webview hears when a refresh of every recordings root has
/// landed in the index; the Recordings pane re-runs its query on it.
pub const RECORDINGS_RECONCILED_EVENT: &str = "keeper://recordings-reconciled";

/// The handle [`RECORDINGS_RECONCILED_EVENT`] is emitted through, set once
/// from `lib.rs`'s setup, before the launch pass starts.
static RECORDINGS_INDEX_APP: OnceLock<tauri::AppHandle> = OnceLock::new();

/// Keep the app handle the index announces itself through. Write-once.
pub(crate) fn install_recordings_index_announcer(app: &tauri::AppHandle) {
    let _ = RECORDINGS_INDEX_APP.set(app.clone());
}

/// What the daily reconcile knows about time, in this process: when the
/// index last matched the folders (loaded from the registry on the first
/// tick, then kept by [`recordings_index_reconciled`]) and when a refresh was
/// last asked for by the tick. Only the desktop's tick reads it.
#[cfg_attr(not(desktop), allow(dead_code))]
struct ReconcileClock {
    loaded: bool,
    last_ms: Option<i64>,
    asked_ms: Option<i64>,
}

static RECONCILE_CLOCK: Mutex<ReconcileClock> = Mutex::new(ReconcileClock {
    loaded: false,
    last_ms: None,
    asked_ms: None,
});

/// The daily reconcile, a due-check on the tray's 1 Hz tick (AD-62: no clock
/// of its own), like `account_ipc::daily_tick`: once a day since the index
/// last matched the folders, one refresh of every recordings root — the same
/// [`spawn_recordings_index_rebuild`] every other trigger takes, so it defers
/// while a session records and folds into a refresh already running. The
/// policy is [`keeper_recordings::archive_recordings::reconcile_due`].
///
/// The first tick seeds the last ask with now: this launch's own pass
/// ([`recover_orphaned_recordings`]) is the launch reconcile, whatever the
/// stored time says. The registry is read once, on that tick, and never
/// again — every later refresh updates the clock in memory as it lands.
#[cfg(desktop)]
pub(crate) fn recordings_reconcile_tick(app: &tauri::AppHandle) {
    use tauri::Manager;

    let now = now_ms();
    let state = app.state::<AppState>();
    {
        let mut clock = plain_lock(&RECONCILE_CLOCK);
        if !clock.loaded {
            clock.loaded = true;
            clock.asked_ms = clock.asked_ms.max(Some(now));
            let stored = state
                .platform
                .data_dir()
                .ok()
                .and_then(|data_dir| {
                    keeper_core::registry::get_recordings_last_reconcile_ms(&data_dir).ok()
                })
                .flatten();
            clock.last_ms = clock.last_ms.max(stored);
        }
        if !keeper_recordings::archive_recordings::reconcile_due(clock.last_ms, clock.asked_ms, now)
        {
            return;
        }
        clock.asked_ms = Some(now);
    }
    spawn_recordings_index_rebuild(
        state.inner(),
        RecordingsIndexTrigger::because(
            "a day since the recordings index last matched the folders",
        ),
    );
}

/// The Recordings pane's "Reconcile now": the daily reconcile, asked for by
/// hand — one refresh of every recordings root, through the same gate. `true`
/// when it started now, `false` when a recording in progress holds it until
/// the session ends; either way the pane hears
/// [`RECORDINGS_RECONCILED_EVENT`] when it lands.
#[cfg(desktop)]
#[tauri::command]
pub async fn recordings_reconcile_now(state: State<'_, AppState>) -> Result<bool, IpcError> {
    let recording =
        live_snapshot(&state.recording_run).is_some_and(|(snapshot, ..)| snapshot.state.is_live());
    spawn_recordings_index_rebuild(
        state.inner(),
        RecordingsIndexTrigger::because("reconcile asked for in the Recordings pane"),
    );
    Ok(!recording)
}

/// The process-wide gate: there is one index and one writer, so there is one
/// refresh at a time whoever asked for it.
static RECORDINGS_INDEX_GATE: RecordingsIndexGate = RecordingsIndexGate::new();

/// Refresh the recordings index on a detached thread — the answer to the
/// profile set or the destination having changed (the archive follows every
/// recordings root), from a command that must return now.
///
/// Detached for the reason the boot pass is: the walk may cross a slow volume,
/// and neither a settings save nor a profile edit should wait on it. While a
/// session is recording the refresh is deferred instead — logged, folded with
/// any other that lands meanwhile, and run by the driver task the moment the
/// session's folder is released ([`release_deferred_recordings_index_rebuild`]).
/// The rebuild would leave the live folder alone anyway (its skip set), but a
/// walk over a root that is being written to is a walk over a slow volume
/// while the recorder needs it most.
pub(crate) fn spawn_recordings_index_rebuild(state: &AppState, trigger: RecordingsIndexTrigger) {
    if state.accounts.archive().is_none() {
        return;
    }
    let recording =
        live_snapshot(&state.recording_run).is_some_and(|(snapshot, ..)| snapshot.state.is_live());
    if recording {
        tracing::info!(
            reason = trigger.reason,
            "archive rebuild: a recording is in progress; the refresh waits for it to end"
        );
        RECORDINGS_INDEX_GATE.defer(trigger);
        return;
    }
    spawn_recordings_index_thread(RecordingsIndexHandles::of(state), trigger);
}

/// A session's folder has just been released (the driver task's last act):
/// run the refresh a trigger put off while it recorded, if any did.
fn release_deferred_recordings_index_rebuild(handles: RecordingsIndexHandles) {
    if let Some(trigger) = RECORDINGS_INDEX_GATE.take_deferred() {
        tracing::info!(
            reason = trigger.reason,
            "archive rebuild: the recording ended; running the refresh that waited for it"
        );
        spawn_recordings_index_thread(handles, trigger);
    }
}

/// [`run_recordings_index_rebuild`] on a detached, named thread. A thread the
/// OS refuses is logged, never fatal: the next trigger, or the next start,
/// asks again.
fn spawn_recordings_index_thread(handles: RecordingsIndexHandles, trigger: RecordingsIndexTrigger) {
    let spawned = std::thread::Builder::new()
        .name("keeper-recordings-index".to_owned())
        .spawn(move || {
            tracing::debug!(
                reason = trigger.reason,
                "archive rebuild: the roots may have changed"
            );
            run_recordings_index_rebuild(&handles, trigger);
        });
    if let Err(error) = spawned {
        tracing::warn!(%error, "archive rebuild: could not start the refresh thread (non-fatal)");
    }
}

/// The engine's durability reading for one profile, in the shape a rebuild
/// takes (the archive follows every recordings root): the same
/// [`RecordingSyncPort::path_durability`] the live session's status poll asks,
/// folded by the same [`durability_state`], so a rebuilt row and a polled
/// banner cannot rank the facts differently.
///
/// `None` when there is no engine to ask — [`recording_sync_port`] has said
/// why — and the rebuild then writes `local`, which on a machine with no
/// usable `git` is exactly true.
fn durability_probe(_platform: &Arc<dyn Platform>, _profile_id: &str) -> Option<DurabilityProbe> {
    None
}

/// Summarize one session folder for the completion / in-app-recovered card
/// (Story 20.3, FR-71): load `folder/manifest.json` and return the
/// manifest-authoritative `{screenSegmentCount, totalBytes, sessionFolder}` — the
/// honest "Saved N segments · {size}" figures, never the live `segments_closed`
/// rotation counter. A manifest load failure surfaces as an [`IpcError`] so the
/// card can still fall back to folder + Reveal (the frontend omits count/size).
///
/// `async` per AD-34-5: reading and parsing a manifest off a slow (possibly
/// removable) volume must not hold the main thread.
#[cfg(desktop)]
#[tauri::command]
pub async fn recording_session_summary(folder: String) -> Result<RecordingSummaryVm, IpcError> {
    off_async_runtime(move || -> Result<RecordingSummaryVm, IpcError> {
        let path = PathBuf::from(folder);
        let manifest = SessionManifest::load(&path).map_err(|e| to_ipc_error(e.into()))?;
        Ok(manifest_summary(&path, &manifest))
    })
    .await?
}

/// Mobile stub for [`recording_session_summary`] (Story 20.3): recording is a
/// desktop-only surface — an honest `Unsupported` (`retriable: false`).
#[cfg(not(desktop))]
#[tauri::command]
pub async fn recording_session_summary(folder: String) -> Result<RecordingSummaryVm, IpcError> {
    let _ = folder;
    Err(to_ipc_error(CoreError::Unsupported(
        "recording session summaries are desktop-only".to_owned(),
    )))
}

// ---------------------------------------------------------------------------
// The recording note stub (Story 42.4, FR-142)
// ---------------------------------------------------------------------------

/// The vault subtree a session's note stub is written into.
///
/// It cannot be the recordings folder, even when one profile holds both:
/// `RecordingsConfig::validate` refuses a recordings root that overlaps the
/// vault, so "written through the notes writer" necessarily means a SIBLING
/// subtree of the vault, and this is it. That refusal is also what makes the
/// join safe without a second containment check — the two roots provably do not
/// nest.
#[cfg(desktop)]
const RECORDING_NOTES_DIR: &str = "recordings";

/// How much of a candidate note is read to decide whether it is a session's
/// stub. Frontmatter is the first thing in a file and keeper's own block is a
/// few hundred bytes, so a note whose block does not fit in this is — by that
/// very fact — not one keeper composed. The cap matters because the vault
/// subtree is a real directory a user may put real notes in, and identifying one
/// stub must not mean reading all of them.
#[cfg(desktop)]
const STUB_HEAD_BYTES: u64 = 8 * 1024;

/// Where one session's stub lives, and what its paths are measured against.
#[cfg(desktop)]
pub(crate) struct StubDestination {
    /// The directory holding the stub. Read for the taken-name set, and scanned
    /// to find an existing stub.
    pub(crate) dir: PathBuf,
    /// What every relative path in and about the stub is relative to.
    ///
    /// The synced folder for a vault destination, the session folder's parent
    /// otherwise. FR-145's anchor in both cases: the widest directory that gets
    /// cloned to the other machine as one unit, so a note that points at its
    /// recording still points at it there.
    pub(crate) anchor: PathBuf,
    /// The vault to write through, when the destination is one. `None` is not a
    /// degrade — it is the ordinary plain-folder destination.
    pub(crate) vault: Option<crate::notes_vault::Vault>,
}

/// Resolve where a session's stub goes.
///
/// Split from the registry lookup ([`session_vault`]) so the DECISION is a pure
/// function of two values a test can hand it. The registry and the sync engine
/// are process-wide singletons; a destination rule that could only be exercised
/// through them would be a rule nothing ever checked.
#[cfg(desktop)]
pub(crate) fn stub_destination(
    beside: &Path,
    vault: Option<crate::notes_vault::Vault>,
) -> StubDestination {
    match vault {
        Some(vault) => StubDestination {
            dir: vault.root.join(RECORDING_NOTES_DIR),
            anchor: vault.local_path.clone(),
            vault: Some(vault),
        },
        None => StubDestination {
            dir: beside.to_path_buf(),
            anchor: beside.to_path_buf(),
            vault: None,
        },
    }
}

/// The indexed vault for a destination profile, if it is one.
///
/// The degrade the spec names is the middle case, and it is the reason this is
/// not a bare registry lookup: a profile that IS flagged as a vault but has no
/// indexed vault (the registry is rebuilt when the profile set changes, and a
/// finalize can land before that) is a vault destination that did not resolve.
/// That is logged and the stub goes beside the session folder — which is the
/// spec's instruction, and the opposite of guessing at a vault root.
///
/// A profile that is simply not a vault is not a degrade and says nothing.
#[cfg(desktop)]
fn session_vault(profile_id: &str) -> Option<crate::notes_vault::Vault> {
    crate::notes_vault::vault(profile_id)
}

#[cfg(desktop)]
fn stub_profile_id(_folder: &Path) -> Option<String> {
    None
}

/// The session's immutable identity (Story 40.3), or `None` for a manifest that
/// predates it.
///
/// No identity means no stub. A `session:` link that was a guess — a path, or an
/// id derived from one — would break at the first retitle, and the note would
/// then point at nothing while looking like it pointed at something.
#[cfg(desktop)]
fn stub_session_id(manifest: &SessionManifest) -> Option<&str> {
    manifest.meta.as_ref()?.session_id.as_deref()
}

/// An RFC 3339 stamp as epoch milliseconds.
///
/// The composer needs both this and the string it came from: the string carries
/// the local calendar the note's date must be right about, this carries the
/// absolute instant its duration must be measured from. Parsed here because
/// `keeper-core` has no calendar library and is not acquiring one (AD-55).
#[cfg(desktop)]
fn stub_epoch_ms(stamp: &str) -> Option<i64> {
    DateTime::parse_from_rfc3339(stamp)
        .ok()
        .map(|at| at.timestamp_millis())
}

/// The session's files, each relative to the destination root — what the
/// stub's `files:` list carries, in the same frame as its `recording:` folder.
///
/// **The manifest's ledger order, never a sort.** That is the order the session
/// recorded in, and a sorted list would lift `camera-0000.mov` above the screen
/// segment it belongs beside.
///
/// `manifest.json` is in the list because the session really has one: it is the
/// file [`SessionManifest::write`] renames its temp over
/// (`<folder>/manifest.json`, FR-146 — written once at finalize), and the
/// terminal reconcile has done exactly that before [`write_recording_note_stub`]
/// composes anything. Nothing else in the folder is named here, because nothing
/// else is a file this path *knows* is there rather than guesses at.
///
/// A file whose path will not express itself relative to the anchor is dropped
/// rather than written absolute: FR-145 admits no exception, and a note that is
/// silent about one file is better than a note that is wrong on every machine
/// but this one.
#[cfg(desktop)]
fn stub_files(manifest: &SessionManifest, dest: &StubDestination) -> Vec<String> {
    let folder = manifest.folder();
    manifest
        .segments
        .iter()
        .map(|segment| segment.file.trim())
        .filter(|file| !file.is_empty())
        .chain(std::iter::once("manifest.json"))
        .filter_map(|file| relative_session_path(&dest.anchor, &folder.join(file)))
        .collect()
}

/// Compose one session's stub from its manifest. Pure but for reading the
/// manifest it is handed — every byte of IO is in this module's callers.
#[cfg(desktop)]
fn compose_stub(
    manifest: &SessionManifest,
    dest: &StubDestination,
    taken: &[String],
) -> Option<NoteStub> {
    let meta = manifest.meta.as_ref()?;
    let session_id = meta.session_id.as_deref()?;
    let relative_folder = relative_session_path(&dest.anchor, manifest.folder());
    let file_paths = stub_files(manifest, dest);
    let files: Vec<&str> = file_paths.iter().map(String::as_str).collect();
    Some(recording_note::compose(
        &SessionFacts {
            session_id,
            title: meta.title.as_deref(),
            started_at: manifest.started_at.as_deref(),
            ended_at: manifest.ended_at.as_deref(),
            started_ms: manifest.started_at.as_deref().and_then(stub_epoch_ms),
            ended_ms: manifest.ended_at.as_deref().and_then(stub_epoch_ms),
            participants: meta.participants.as_deref(),
            tags: meta.tags.as_deref().unwrap_or(&[]),
            relative_folder: relative_folder.as_deref(),
            files: &files,
        },
        taken,
    ))
}

/// The file names already in the stub's directory — the set
/// [`recording_note::compose`] picks a free name against.
///
/// **This directory read is the whole of AC5.** Two sessions stopped in the same
/// minute share a minute-resolution stamp, so a stamp is not a name; only what
/// is actually on disk can say which names are gone. Inside a vault this is
/// `notes_vault::taken_names`, the same helper `create_note` uses, so a stub and
/// a hand-made note cannot disagree about whether a name is free.
///
/// A folder that is not there yet holds nothing; one keeper cannot list (behind
/// a link out of the vault, or unreadable) is an error, never "nothing taken"
/// (C-H1): a stub named against a listing that was not read could be the very
/// file the listing missed.
#[cfg(desktop)]
fn stub_taken_names(dest: &StubDestination) -> Result<Vec<String>, NotesError> {
    match dest.vault.as_ref() {
        Some(vault) => crate::notes_vault::taken_names(vault, RECORDING_NOTES_DIR),
        None => match std::fs::read_dir(&dest.dir) {
            Ok(entries) => Ok(entries
                .flatten()
                .map(|entry| entry.file_name().to_string_lossy().into_owned())
                .collect()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
            Err(error) => Err(NotesError::Name(format!(
                "the stub's folder could not be listed: {error}"
            ))),
        },
    }
}

/// The head of a file, capped at [`STUB_HEAD_BYTES`]. Lossy, because a cap can
/// land mid-character and the only question being asked of these bytes is what
/// the `session:` field says.
#[cfg(desktop)]
fn stub_head(path: &Path) -> Option<String> {
    use std::io::Read;
    let mut head = Vec::new();
    std::fs::File::open(path)
        .ok()?
        .take(STUB_HEAD_BYTES)
        .read_to_end(&mut head)
        .ok()?;
    Some(String::from_utf8_lossy(&head).into_owned())
}

/// The stub for `session_id` in one directory, found by reading the FRONTMATTER
/// rather than by guessing the filename.
///
/// The filename carries a collision counter, so it is not derivable — but the
/// `session:` field is exact, and it is the same field a retitle leaves alone.
/// Sorted before choosing, so the impossible case of two files claiming one
/// session resolves the same way on every run instead of following `read_dir`.
#[cfg(desktop)]
fn find_stub(dir: &Path, session_id: &str) -> Option<PathBuf> {
    let mut found: Vec<PathBuf> = std::fs::read_dir(dir)
        .ok()?
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension().and_then(std::ffi::OsStr::to_str) == Some("md"))
        .filter(|path| {
            stub_head(path).is_some_and(|head| {
                Frontmatter::parse(&head).0.as_string("session") == Some(session_id)
            })
        })
        .collect();
    found.sort();
    found.into_iter().next()
}

/// [`find_stub`] over both places a stub can be.
///
/// The resolved destination first, then beside the session folder. The second
/// look is not redundancy for its own sake: a profile that gains or loses its
/// notes flag between the finalize that wrote the stub and the card that shows
/// it would otherwise orphan a real file the user can no longer dismiss.
#[cfg(desktop)]
pub(crate) fn locate_stub(
    folder: &Path,
    dest: &StubDestination,
    session_id: &str,
) -> Option<PathBuf> {
    if let Some(found) = find_stub(&dest.dir, session_id) {
        return Some(found);
    }
    let beside = folder.parent()?;
    if beside == dest.dir {
        return None;
    }
    find_stub(beside, session_id)
}

/// Write the stub's bytes, through the notes writer when it lands in a vault.
///
/// Through `notes_vault`'s writers is what makes the vault case appear in the
/// notes index — the containment check and the parent creation come with it.
/// Outside a vault there is no writer to reach and no index to appear in, so
/// this is a plain write to a plain folder.
///
/// `fresh` is a stub keeper has just named: it is written only where nothing
/// has the name (`write_new_note`, `create_new`), refused rather than written
/// over a file the name check could not see (C-H1). A stub that already
/// exists ([`locate_stub`]) is replaced atomically, as any note save is.
///
/// Both halves fail as a [`NotesError`], so a save that could not land reaches
/// the surface through the same funnel as every other note write in the app
/// rather than through a second mapping invented here. The message names the
/// FILE, never the path: this also runs on the finalize path, where everything
/// is logged.
#[cfg(desktop)]
fn write_stub(
    dest: &StubDestination,
    path: &Path,
    contents: &str,
    fresh: bool,
) -> Result<(), NotesError> {
    use std::io::Write as _;
    let in_vault = dest.vault.as_ref().and_then(|vault| {
        let rel = relative_session_path(&vault.root, path)?;
        Some((vault, rel))
    });
    if let Some((vault, rel)) = in_vault {
        return if fresh {
            crate::notes_vault::write_new_note(vault, &rel, contents)
        } else {
            crate::notes_vault::write_note(vault, &rel, contents)
        };
    }
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let failed = |error: std::io::Error| NotesError::Name(format!("{name}: {error}"));
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(failed)?;
    }
    if !fresh {
        return std::fs::write(path, contents).map_err(failed);
    }
    std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .and_then(|mut file| file.write_all(contents.as_bytes()))
        .map_err(failed)
}

/// "This recording has no identity, so there is no note to file against it."
///
/// Shared by the two commands that must refuse rather than shrug: a save with
/// nowhere to go loses the words, so it is an error, and the same sentence
/// covers both places the identity can turn out to be missing.
#[cfg(desktop)]
fn no_session_identity() -> IpcError {
    to_ipc_error(CoreError::Unsupported(
        "this recording has no session identity, so a note cannot be filed against it".to_owned(),
    ))
}

/// Project a stub on disk into the VM the stop surface renders.
///
/// `contents` is what the FILE holds, not what the composer would produce, so a
/// stub the user has already saved comes back as they left it and a re-seeded
/// draft can never resurrect text they deleted.
#[cfg(desktop)]
fn note_stub_vm(
    path: &Path,
    dest: &StubDestination,
    session_id: &str,
    contents: String,
) -> RecordingNoteStubVm {
    let (_, block_end) = Frontmatter::parse(&contents);
    // The blank separator line belongs to the block, not to the prose — the same
    // `+ 1` `create_note` applies to its caret hint. CRLF costs two, and a file
    // rewritten without a separator (or without frontmatter at all) costs none,
    // so this is measured rather than assumed.
    let rest = &contents[block_end..];
    let body = block_end
        + if rest.starts_with("\r\n") {
            2
        } else if rest.starts_with('\n') {
            1
        } else {
            0
        };
    let filename = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    RecordingNoteStubVm {
        // UTF-16 code units, because the surface slices `contents` at this index
        // with JavaScript string semantics. Converted here, once, so a non-ASCII
        // title cannot split the block in the wrong place.
        body_offset: contents[..body].encode_utf16().count() as u32,
        // Never absolute, and never a placeholder: the surface prints this when
        // a dismissal keeps the note. Falls back to the bare name for a stub
        // found outside the anchor, which is still a true thing to call it.
        relative_path: relative_session_path(&dest.anchor, path)
            .unwrap_or_else(|| filename.clone()),
        filename,
        contents,
        in_vault: dest.vault.is_some(),
        session_id: session_id.to_owned(),
        path: path.to_string_lossy().into_owned(),
    }
}

/// Compose and write one session's stub at finalize — **best-effort, always**.
///
/// Every failure below is a log line and a return. Finalize has already
/// succeeded by the time this runs: the segments are on disk, the manifest is
/// written, the row is completed. A note that could not be written is a note
/// that could not be written; turning it into a recording failure would tell the
/// user their recording is at risk when it is not, and the snapshot the
/// single-child start-guard keys off must never be moved by anything here.
///
/// A re-finalize leaves an existing stub alone. Not because a second write would
/// fail, but because it would silently replace whatever the user had typed into
/// the first — the one thing this story exists to capture.
#[cfg(desktop)]
pub(crate) fn write_recording_note_stub(manifest: &SessionManifest, dest: &StubDestination) {
    let Some(session_id) = stub_session_id(manifest) else {
        tracing::debug!(
            "recording note: this session carries no identity, so no stub is composed — a \
             `session:` link that was a guess would be worse than no note"
        );
        return;
    };
    if locate_stub(manifest.folder(), dest, session_id).is_some() {
        tracing::debug!(
            session = %session_id,
            "recording note: this session already has a stub, so a second is not written"
        );
        return;
    }
    let taken = match stub_taken_names(dest) {
        Ok(taken) => taken,
        Err(error) => {
            tracing::warn!(
                %error,
                session = %session_id,
                "recording note: the stub's folder could not be listed, so no stub is written; \
                 the recording is finalized and untouched"
            );
            return;
        }
    };
    let Some(stub) = compose_stub(manifest, dest, &taken) else {
        return;
    };
    let path = dest.dir.join(&stub.filename);
    match write_stub(dest, &path, &stub.contents, true) {
        Ok(()) => tracing::info!(
            session = %session_id,
            in_vault = dest.vault.is_some(),
            "recording note: a note stub is waiting for this session"
        ),
        Err(error) => tracing::warn!(
            %error,
            session = %session_id,
            "recording note: the stub could not be written; the recording is finalized and \
             untouched"
        ),
    }
}

/// The finalize hook: resolve the destination, then write. Desktop-only because
/// a vault is a synced folder and iOS has neither.
#[cfg(desktop)]
fn note_stub_at_finalize(manifest: &SessionManifest, profile_id: Option<&str>) {
    let Some(beside) = manifest.folder().parent() else {
        tracing::warn!(
            "recording note: this session folder has no parent, so there is nowhere to put a note \
             beside it"
        );
        return;
    };
    let dest = stub_destination(beside, profile_id.and_then(session_vault));
    write_recording_note_stub(manifest, &dest);
}

/// iOS records nothing and syncs no folders, so there is no session to write a
/// note about.
#[cfg(not(desktop))]
fn note_stub_at_finalize(manifest: &SessionManifest, profile_id: Option<&str>) {
    let _ = (manifest, profile_id);
}

/// Story 88.9: each session a recovery pass just salvaged that was started
/// from a note finishes that note as a stop would — its tags go — and gets
/// the stub a stop would have written unless the note still names it. A
/// session not started from a note is left as it was.
#[cfg(desktop)]
fn finish_recovered_notes(recovered: &[PathBuf], wait_for_vault: bool) {
    for folder in recovered {
        let Ok(manifest) = SessionManifest::load(folder) else {
            continue;
        };
        if crate::note_recording_ipc::finish(&manifest, wait_for_vault)
            == crate::note_recording_ipc::NoteFinish::Stub
        {
            note_stub_at_finalize(&manifest, stub_profile_id(folder).as_deref());
        }
    }
}

/// iOS records nothing, so nothing is ever recovered.
#[cfg(not(desktop))]
fn finish_recovered_notes(recovered: &[PathBuf], wait_for_vault: bool) {
    let _ = (recovered, wait_for_vault);
}

/// Everything the three stub commands resolve before they can do anything.
#[cfg(desktop)]
pub(crate) struct StubLookup {
    pub(crate) manifest: SessionManifest,
    pub(crate) dest: StubDestination,
    pub(crate) session_id: String,
}

/// Load a session folder and resolve where its stub would be. `None` when the
/// session has no identity — such a session never had a stub, so every command
/// answers "nothing here" rather than failing.
#[cfg(desktop)]
pub(crate) fn stub_lookup(folder: &Path) -> Result<Option<StubLookup>, IpcError> {
    let manifest = SessionManifest::load(folder).map_err(|e| to_ipc_error(e.into()))?;
    let Some(session_id) = stub_session_id(&manifest).map(str::to_owned) else {
        return Ok(None);
    };
    let Some(beside) = folder.parent() else {
        return Ok(None);
    };
    let dest = stub_destination(
        beside,
        stub_profile_id(folder).as_deref().and_then(session_vault),
    );
    Ok(Some(StubLookup {
        manifest,
        dest,
        session_id,
    }))
}

/// The note stub waiting for one session, or `None` when there is none (Story
/// 42.4).
///
/// `None` is an ordinary answer, never an error: a stub that could not be
/// written was logged at finalize, and a dismissed one is gone on purpose. The
/// stop surface renders nothing in either case and the summary card stays whole.
///
/// `async` per AD-34-5 — this reads a directory that may be on a slow or
/// removable volume.
#[cfg(desktop)]
#[tauri::command]
pub async fn recording_note_stub(folder: String) -> Result<Option<RecordingNoteStubVm>, IpcError> {
    off_async_runtime(move || -> Result<Option<RecordingNoteStubVm>, IpcError> {
        let folder = PathBuf::from(folder);
        let Some(lookup) = stub_lookup(&folder)? else {
            return Ok(None);
        };
        let Some(path) = locate_stub(&folder, &lookup.dest, &lookup.session_id) else {
            return Ok(None);
        };
        let contents = match std::fs::read_to_string(&path) {
            Ok(contents) => contents,
            Err(error) => {
                tracing::warn!(
                    %error,
                    session = %lookup.session_id,
                    "recording note: the stub exists but could not be read"
                );
                return Ok(None);
            }
        };
        Ok(Some(note_stub_vm(
            &path,
            &lookup.dest,
            &lookup.session_id,
            contents,
        )))
    })
    .await?
}

/// Save what the user typed (Story 42.4).
///
/// **The one command here whose errors are surfaced.** The words are in a
/// textarea and nowhere else until this returns, so a swallowed failure would
/// lose them — the exact opposite of the story's point. The stop surface prints
/// the sentence and keeps the editor open.
///
/// A stub that has vanished under the surface is re-created rather than refused,
/// for the same reason: the user's writing lands, whatever happened to the file
/// keeper composed.
#[cfg(desktop)]
#[tauri::command]
pub async fn recording_note_stub_save(folder: String, contents: String) -> Result<(), IpcError> {
    off_async_runtime(move || -> Result<(), IpcError> {
        let folder = PathBuf::from(folder);
        let lookup = stub_lookup(&folder)?.ok_or_else(no_session_identity)?;
        let (path, fresh) = match locate_stub(&folder, &lookup.dest, &lookup.session_id) {
            Some(path) => (path, false),
            None => {
                let taken =
                    stub_taken_names(&lookup.dest).map_err(|error| to_ipc_error(error.into()))?;
                let stub = compose_stub(&lookup.manifest, &lookup.dest, &taken)
                    .ok_or_else(no_session_identity)?;
                (lookup.dest.dir.join(stub.filename), true)
            }
        };
        write_stub(&lookup.dest, &path, &contents, fresh)
            .map_err(|error| to_ipc_error(error.into()))
    })
    .await?
}

/// Delete one stub if — and only if — the user never touched it. `true` when
/// the file was deleted, `false` when it was kept.
///
/// # What authorises the deletion
///
/// One fact and nothing else: **the bytes on disk are byte-identical to the stub
/// keeper itself composes for this session, recomposed here from the manifest.**
/// Not a flag, not a hash the caller carries, not anything the frontend says —
/// the command above passes only a folder, so no argument anyone could get wrong
/// can widen what this deletes.
///
/// A hash stored alongside would be the obvious alternative, and it is worse in
/// the way that matters: it is a second record of the truth, and it goes stale
/// exactly when the file is edited outside keeper — which is the case where
/// deleting is unrecoverable. Recomposition has no such state. Its cost is that
/// a stub composed by an older keeper stops matching a newer one and becomes
/// undismissable; that is the safe direction, and a dismissal happens seconds
/// after finalize in the same build.
///
/// **Every uncertainty keeps the file.** Unreadable, absent frontmatter, a
/// manifest that no longer composes, a failed delete: all `false`. Deleting a
/// note somebody wrote is the one unrecoverable mistake available here, and an
/// empty note left behind is merely untidy.
///
/// # Why this unlinks rather than trashing (NFR-30)
///
/// Every other vault deletion goes through `notes_vault::trash_note`, because it
/// is removing bytes a person wrote. This one has proved, byte for byte, that
/// nobody wrote anything: the file is exactly what keeper emitted. Trashing it
/// would leave the empty note behind under another name, which is precisely the
/// litter dismissing exists to prevent, and AC3 says no file remains.
#[cfg(desktop)]
pub(crate) fn dismiss_stub(lookup: &StubLookup, path: &Path) -> bool {
    let Ok(on_disk) = std::fs::read_to_string(path) else {
        tracing::warn!(
            session = %lookup.session_id,
            "recording note: the stub could not be read, so it is kept — a file keeper cannot \
             see the contents of is never one it deletes"
        );
        return false;
    };
    // The name is irrelevant to the comparison, so the taken set is empty: only
    // the contents decide, and a collision counter never reaches them.
    let Some(composed) = compose_stub(&lookup.manifest, &lookup.dest, &[]) else {
        return false;
    };
    if on_disk != composed.contents {
        tracing::debug!(
            session = %lookup.session_id,
            "recording note: this stub is no longer what keeper composed, so it is kept"
        );
        return false;
    }
    match std::fs::remove_file(path) {
        Ok(()) => true,
        Err(error) => {
            tracing::warn!(
                %error,
                session = %lookup.session_id,
                "recording note: the untouched stub could not be deleted, so it stays"
            );
            false
        }
    }
}

/// Dismiss the stub for one session (Story 42.4) — see [`dismiss_stub`] for what
/// makes a deletion safe. `false` whenever the file is kept, including when
/// there was never one to delete; the stop surface treats that as "close the
/// card", never as a failure.
#[cfg(desktop)]
#[tauri::command]
pub async fn recording_note_stub_dismiss(folder: String) -> Result<bool, IpcError> {
    off_async_runtime(move || -> Result<bool, IpcError> {
        let folder = PathBuf::from(folder);
        let Some(lookup) = stub_lookup(&folder)? else {
            return Ok(false);
        };
        let Some(path) = locate_stub(&folder, &lookup.dest, &lookup.session_id) else {
            return Ok(false);
        };
        Ok(dismiss_stub(&lookup, &path))
    })
    .await?
}

/// Mobile stubs for the Story 42.4 commands: recording is a desktop-only
/// surface, and so is the vault a note would land in.
#[cfg(not(desktop))]
#[tauri::command]
pub async fn recording_note_stub(folder: String) -> Result<Option<RecordingNoteStubVm>, IpcError> {
    let _ = folder;
    Ok(None)
}

#[cfg(not(desktop))]
#[tauri::command]
pub async fn recording_note_stub_save(folder: String, contents: String) -> Result<(), IpcError> {
    let _ = (folder, contents);
    Err(to_ipc_error(CoreError::Unsupported(
        "recording notes are desktop-only".to_owned(),
    )))
}

#[cfg(not(desktop))]
#[tauri::command]
pub async fn recording_note_stub_dismiss(folder: String) -> Result<bool, IpcError> {
    let _ = folder;
    Ok(false)
}

/// Retitle a finished session by MOVING its folder (Story 40.4, FR-129).
///
/// Since Story 40.3 the template names the session and `meta.sessionId` is the
/// handle, which is what makes this possible at all: the folder is re-rendered
/// from the SAME effective template against the session's OWN start instant with
/// the new title, `manifest.json`'s title and `session` label follow it, and the
/// identity is not touched. A blank (or absent) title clears the title and moves
/// the session back to the name an untitled session would have had.
///
/// Two refusals, both before anything moves: a session whose folder is in the
/// live-reservation set ([`recording_session_live_error`] — the driver and the
/// sidecar hold absolute paths into it), and a folder that is not under a
/// recordings root keeper follows. A retitle moves a session WITHIN the root it was
/// recorded into, whichever one recordings go into now: the rendered name is only
/// meaningful relative to that root ([`retitle_where_it_is`]).
///
/// Returns the summary of the NEW folder, so the card that asked for the retitle
/// can repaint from the answer instead of re-deriving the path it hoped for —
/// and the kept status snapshot follows the move too
/// ([`repoint_recording_slot_output`]), because that snapshot is what the
/// frontend re-adopts on every remount and a stale one would put the card back
/// on a folder that no longer exists.
#[cfg(desktop)]
#[tauri::command]
pub async fn recording_retitle(
    state: State<'_, AppState>,
    folder: String,
    title: Option<String>,
) -> Result<RecordingSummaryVm, IpcError> {
    let data_dir = state.platform.data_dir().map_err(to_ipc_error)?;
    let reserved = Arc::clone(&state.reserved_recording_folders);
    // `async` per AD-34-5, and the whole move goes to the blocking pool as one
    // unit: two registry reads, a manifest load, a directory create, a rename and
    // a manifest write, any of which can be on a slow removable volume.
    let source = PathBuf::from(folder);
    let moving = source.clone();
    let resolving = Arc::clone(&state.platform);
    let (manifest, destination, root) = off_async_runtime(
        move || -> Result<(SessionManifest, PathBuf, PathBuf), IpcError> {
            let roots = followed_recordings_roots(&data_dir, &resolving);
            // The EFFECTIVE template, read now rather than remembered from the
            // start: a retitle names the session the way a start today would.
            // `effective_path_template` only ever returns one that parses, so the
            // refusal below is unreachable — and an honest error beats a panic if
            // that invariant ever breaks.
            let template_source = effective_path_template(&data_dir)?;
            let template = PathTemplate::parse(&template_source).map_err(|reason| {
                to_ipc_error(CoreError::Recording(RecordingError::TemplateInvalid {
                    reason,
                }))
            })?;
            retitle_where_it_is(&reserved, &roots, &template, &moving, title.as_deref())
        },
    )
    .await??;
    // The live-session refusal happens inside the move, so anything the slot
    // still names here is a FINISHED session — the terminal snapshot
    // `recording_stop` left behind for the summary card to render. Repoint it
    // only when it names the folder that actually moved; a slot describing some
    // other session is none of this retitle's business.
    if source != destination {
        repoint_recording_slot_output(&state.recording_run, &source, &destination);
    }
    // Story 42.1, matrix row 11: the row follows the session, so the move has to
    // reach the index too. Only the path is sent — `session_id` is the row's key
    // precisely so a retitle can move the folder without orphaning it, and the
    // codec and frame rate the row also carries exist in no manifest, so
    // rebuilding a whole row from what a retitle knows would write nulls over
    // them.
    //
    // Best-effort, and after the rename rather than around it: the folder has
    // already moved on disk, and the index is a cache of what the folders say.
    // A pre-Story-40.3 session, whose id is derived FROM its path
    // (`fallback_session_id`), mints a different id at the new location and so
    // updates nothing — the consequence that function documents, and a stale row
    // for a legacy session is a smaller wrong than refusing the rename.
    index_retitled_session(&state, &root, &destination, &manifest);
    Ok(manifest_summary(&destination, &manifest))
}

/// A finished session's `meta` block, for the two surfaces that open a form on
/// it (Story 45.19, FR-197): the editor on the last recording, and "record
/// another like this" on a recording's note.
///
/// `Ok(None)` — never an error — for a folder with no loadable `manifest.json`.
/// A session whose manifest is missing or unparseable is one keeper can say
/// nothing about, and the two callers want the same thing from that: the editor
/// stays shut and the duplicate action is absent, rather than either of them
/// offering a form that would save into nothing. A load failure is not
/// actionable by the person reading the card — the recording itself is fine —
/// so it is logged and not raised.
///
/// `async` per AD-34-5: the manifest may be on a slow removable volume.
#[cfg(desktop)]
#[tauri::command]
pub async fn recording_session_meta(
    folder: String,
) -> Result<Option<RecordingSessionMetaVm>, IpcError> {
    off_async_runtime(move || -> Option<RecordingSessionMetaVm> {
        let path = PathBuf::from(folder);
        match SessionManifest::load(&path) {
            Ok(manifest) => Some(manifest.meta.unwrap_or_default().to_form_vm()),
            Err(error) => {
                tracing::info!(
                    %error,
                    "recording meta: no loadable manifest, so the session's details cannot be shown"
                );
                None
            }
        }
    })
    .await
}

/// Rewrite a finished session's metadata from the "Next session" form (Story
/// 45.19, FR-197) — every field of it EXCEPT the title.
///
/// **The title is [`recording_retitle`]'s and stays there.** Setting one MOVES
/// the session: Story 40.4 re-renders the path template against the session's
/// own start instant, renames the folder, repoints the kept status snapshot and
/// the archive row, and refuses a live session by name. Absolutely none of that
/// is true of participants, note, tags or custom rows, which are a rewrite of
/// four keys in a file. One editor collects both and sends each field to the one
/// command that owns it, so neither becomes a second answer to the other.
///
/// Refused for a live session ([`recording_session_live_error`]) by the same
/// compare-and-set claim the retitle uses, and for the same reason: the driver
/// and the sidecar hold this manifest open, and a rewrite under them would be
/// overwritten at the next reconcile at best. A folder with no loadable manifest
/// is refused too — there is nothing to edit, and creating one here would invent
/// a session out of a directory.
///
/// **The archive row is deliberately not rewritten**, exactly as a retitle does
/// not rewrite it: Story 42.1's row carries a codec and a frame rate that exist
/// in no manifest, so rebuilding one from what this edit knows would write nulls
/// over them, and the row is keyed on the identity this edit never touches. The
/// consequence is honest and bounded — the recordings browser keeps searching
/// the tags the session was STARTED with until the index is rebuilt from disk
/// ([`keeper_recordings::archive_recordings::recordings::rebuild_from_disk`]), which reads the
/// manifests.
#[cfg(desktop)]
#[tauri::command]
pub async fn recording_meta_update(
    state: State<'_, AppState>,
    folder: String,
    participants: Option<String>,
    note: Option<String>,
    tags: Option<String>,
    custom: Option<Vec<keeper_recordings::recording::SessionMetaField>>,
) -> Result<RecordingSessionMetaVm, IpcError> {
    let reserved = Arc::clone(&state.reserved_recording_folders);
    // The whole edit goes to the blocking pool as one unit (AD-34-5): a manifest
    // load and an atomic rewrite, either of which can be on a slow volume.
    off_async_runtime(move || -> Result<RecordingSessionMetaVm, IpcError> {
        let path = PathBuf::from(folder);
        // The claim IS the live check, as in `retitle_session_folder`: `reserve`
        // reports whether THIS guard inserted the entry, so a folder a live (or
        // starting) session holds is refused as one indivisible compare-and-set
        // rather than a `contains` a start could win the instant after it read
        // `false`. Held across the load and the write, so the orphan-recovery
        // pass cannot reconcile and rewrite this manifest from under the edit.
        let claim = LiveFolderReservation::reserve(&reserved, path.clone());
        if !claim.owned {
            return Err(recording_session_live_error());
        }
        let mut manifest = SessionManifest::load(&path).map_err(|err| to_ipc_error(err.into()))?;
        manifest.edit_details(&keeper_recordings::recording::SessionMetaInput {
            // Not sent, and not defaulted from the form either: `edit_details`
            // carries the manifest's own title through untouched.
            title: None,
            participants: participants.as_deref(),
            note: note.as_deref(),
            tags: tags.as_deref(),
            custom: custom.as_deref().unwrap_or(&[]),
        });
        manifest.write().map_err(|err| to_ipc_error(err.into()))?;
        // Answered from the manifest that was just written, not echoed back from
        // the request: the editor repaints from this, and the two differ wherever
        // a rule applied (a trimmed field, a dropped nameless row, a tag line
        // re-joined from its tokens). Echoing the request would show the user
        // their own typing and hide what was actually stored.
        Ok(manifest.meta.unwrap_or_default().to_form_vm())
    })
    .await?
}

/// Mobile stubs for the Story 45.19 commands: recording is a desktop-only
/// surface, so there is never a session manifest to read or rewrite.
#[cfg(not(desktop))]
#[tauri::command]
pub async fn recording_session_meta(
    folder: String,
) -> Result<Option<RecordingSessionMetaVm>, IpcError> {
    let _ = folder;
    Ok(None)
}

#[cfg(not(desktop))]
#[tauri::command]
pub async fn recording_meta_update(
    folder: String,
    participants: Option<String>,
    note: Option<String>,
    tags: Option<String>,
    custom: Option<Vec<keeper_recordings::recording::SessionMetaField>>,
) -> Result<RecordingSessionMetaVm, IpcError> {
    let _ = (folder, participants, note, tags, custom);
    Err(to_ipc_error(CoreError::Unsupported(
        "recording metadata is desktop-only".to_owned(),
    )))
}

/// Mobile stub for [`recording_retitle`] (Story 40.4): recording is a
/// desktop-only surface — an honest `Unsupported` (`retriable: false`).
#[cfg(not(desktop))]
#[tauri::command]
pub async fn recording_retitle(
    state: State<'_, AppState>,
    folder: String,
    title: Option<String>,
) -> Result<RecordingSummaryVm, IpcError> {
    let _ = (state, folder, title);
    Err(to_ipc_error(CoreError::Unsupported(
        "retitling a recording session is desktop-only".to_owned(),
    )))
}

/// List the crash-recovered sessions that still need surfacing (Story 20.3,
/// FR-73): walk the effective recordings destination's descendants (Story 40.3 —
/// the template may nest) for a loadable `manifest.json` with `status ==
/// Recovered` whose acknowledgement key ([`session_acknowledgement_key`] — the
/// session's identity, or its root-relative path when it predates one) is NOT in
/// the persisted seen-set, map each to a [`RecordingSummaryVm`], and return them
/// in a deterministic (root-relative path) order — see
/// [`scan_recovered_sessions`] for the guards.
///
/// Disk is the single source of truth — this re-derives the recovered set from
/// the on-disk `recovered` manifests Story 17.3 wrote (it also catches orphans
/// from prior app runs that the in-memory recovery list never held). Best-effort
/// and total: a missing/unreadable destination dir → `[]`; a per-entry load /
/// non-directory / non-recovered / acknowledged entry is skipped (logged), never
/// aborting the scan or propagating an error.
#[cfg(desktop)]
#[tauri::command]
pub async fn recovered_sessions_list(
    state: State<'_, AppState>,
) -> Result<Vec<RecordingSummaryVm>, IpcError> {
    let data_dir = state.platform.data_dir().map_err(to_ipc_error)?;
    let platform = Arc::clone(&state.platform);
    // `async` per AD-34-5, and the whole scan goes to the blocking pool as one
    // unit: two `keeper.db` reads plus a `read_dir` with a manifest load per
    // subfolder is the heaviest command the Recording pane issues.
    off_async_runtime(move || -> Result<Vec<RecordingSummaryVm>, IpcError> {
        let base = effective_destination_dir(&data_dir, &platform);
        let acknowledged = keeper_core::registry::get_recovered_sessions_acknowledged(&data_dir)
            .map_err(to_ipc_error)?;
        Ok(scan_recovered_sessions(&base, &acknowledged))
    })
    .await?
}

/// Mobile stub for [`recovered_sessions_list`] (Story 20.3): recording is a
/// desktop-only surface — an honest empty list (no recovery on mobile).
#[cfg(not(desktop))]
#[tauri::command]
pub async fn recovered_sessions_list(
    state: State<'_, AppState>,
) -> Result<Vec<RecordingSummaryVm>, IpcError> {
    let _ = state;
    Ok(Vec::new())
}

/// Acknowledge (dismiss) a surfaced recovery card (Story 20.3, FR-73): latch the
/// session's acknowledgement key into the persisted seen-set so
/// [`recovered_sessions_list`] never surfaces it again on a later scan/restart.
/// One-way and idempotent.
///
/// The key is exactly the one [`scan_recovered_sessions`] compares
/// ([`session_acknowledgement_key`]): the manifest's immutable `meta.sessionId`
/// when it has one, else the folder's root-relative path
/// ([`session_relative_key`], reduced against the [`effective_destination_dir`]
/// root). Keying on the identity is what makes a dismissal survive Story 40.4's
/// retitle-by-move (and a user dragging a session elsewhere under the root),
/// which a path key would orphan — the card would return with nothing to
/// explain it. Pre-40.3 sessions have no id and fall back to the path; since a
/// flat session's root-relative path IS its basename, every entry written
/// before 40.3 still suppresses exactly the session it was written for.
///
/// **It cannot fail on the user.** The frontend drops the card from local state
/// the moment it calls this, so a rejection would show a successful dismiss and
/// then resurrect the card later with no explanation. Everything this needs to
/// READ is therefore best-effort: an unreadable destination setting, a `folder`
/// that is not under the destination root (or has no components to reduce), and
/// a manifest that will not load are each logged at `warn` and return `Ok(())`
/// without latching. Only the registry WRITE itself can return an error — a
/// genuine local-store failure, the one thing a retry could actually fix.
#[cfg(desktop)]
#[tauri::command]
pub fn recovered_session_acknowledge(
    state: State<'_, AppState>,
    folder: String,
) -> Result<(), IpcError> {
    let data_dir = state.platform.data_dir().map_err(to_ipc_error)?;
    latch_recovered_session_acknowledgement(&data_dir, &state.platform, Path::new(&folder))
}

/// The registry half of [`recovered_session_acknowledge`], split out so the
/// "an environmental read failure is still a successful dismiss" rule is
/// testable over a temp data dir without Tauri state.
#[cfg(desktop)]
pub(crate) fn latch_recovered_session_acknowledgement(
    data_dir: &Path,
    platform: &Arc<dyn Platform>,
    folder: &Path,
) -> Result<(), IpcError> {
    let root = effective_destination_dir(data_dir, platform);
    let Some(relative) = session_relative_key(&root, folder) else {
        tracing::warn!(
            folder = %folder.display(),
            "acknowledge recovered session: folder is not under the destination root; skipping latch"
        );
        return Ok(());
    };
    // The manifest carries the key. Without it there is no honest key to store:
    // latching the path would be wrong for any session that HAS an id (the scan
    // would never compare it), and a folder whose manifest does not load is not
    // one the scan can surface anyway.
    let manifest = match SessionManifest::load(folder) {
        Ok(manifest) => manifest,
        Err(error) => {
            tracing::warn!(
                %error,
                folder = %folder.display(),
                "acknowledge recovered session: manifest did not load; skipping latch"
            );
            return Ok(());
        }
    };
    let key = session_acknowledgement_key(&relative, &manifest);
    keeper_core::registry::add_recovered_session_acknowledged(data_dir, key).map_err(to_ipc_error)
}

/// Mobile stub for [`recovered_session_acknowledge`] (Story 20.3): recording is a
/// desktop-only surface — an honest `Unsupported` (`retriable: false`).
#[cfg(not(desktop))]
#[tauri::command]
pub fn recovered_session_acknowledge(
    state: State<'_, AppState>,
    folder: String,
) -> Result<(), IpcError> {
    let _ = (state, folder);
    Err(to_ipc_error(CoreError::Unsupported(
        "recovered-session acknowledgement is desktop-only".to_owned(),
    )))
}

/// Read the effective recording settings from `keeper.db` (Story 17.5 + 19.5,
/// FR-72). All settings surfaces (Settings → Recording and the pre-record setup
/// cards) hydrate their shared store from this. The registry getters default
/// (500 MB / 30 min / 30 fps) and clamp/normalize defensively, and the
/// destination is resolved to the EFFECTIVE folder (the persisted choice or the
/// `~/Movies/keeper` default), so the VM always carries concrete, in-bounds
/// values. Failures funnel through [`to_ipc_error`].
///
/// `async` per AD-34-5: the Recording pane mounts three surfaces that each hydrate
/// from this, so six `keeper.db` reads plus a destination probe would otherwise
/// land on the main thread three times over on every visit to the tab.
#[tauri::command]
pub async fn recording_settings_get(
    state: State<'_, AppState>,
) -> Result<RecordingSettingsVm, IpcError> {
    let data_dir = state.platform.data_dir().map_err(to_ipc_error)?;
    let platform = Arc::clone(&state.platform);
    off_async_runtime(move || {
        read_recording_settings(&data_dir, &|| destination_profile_table(&platform))
    })
    .await?
}

/// Which sources the next Recording Session captures (spec *Recording remembers
/// which sources are on*) — the answer the three pre-record switches show.
#[tauri::command]
pub async fn recording_capture_sources_get(
    state: State<'_, AppState>,
) -> Result<RecordingCaptureSourcesVm, IpcError> {
    let data_dir = state.platform.data_dir().map_err(to_ipc_error)?;
    off_async_runtime(move || read_capture_sources(&data_dir)).await?
}

/// Remember which sources the next Recording Session captures, and answer with
/// what the next read will say (spec *Recording remembers which sources are on*).
///
/// Three keys, nothing else. Deliberately NOT folded into
/// [`recording_settings_set`]: that command settles the DESTINATION (writing one
/// key and clearing the other, after a refusal check) and rebuilds the
/// recordings index, neither of which a capture toggle means — and the VM it
/// takes is a lossy READ, so a toggle made while a profile was paused or its
/// drive was out would persist the degraded folder answer over the person's
/// synced destination and never give it back.
///
/// A PATCH, so exactly the switch that moved is written: the other two answers
/// are read once per launch, and a toggle made before that read landed would
/// otherwise persist the shipped defaults over what this device chose.
///
/// No liveness guard, unlike echo cancellation: these decide what the NEXT
/// session captures, the running sidecar bound its sources at Start, so a change
/// mid-session changes nothing about it and lies to nobody.
///
/// The answer is the EFFECTIVE triple, re-read after the write, so a key a
/// config file pins (`Settable::AnyLayer`) visibly refuses to move instead of
/// leaving the switch showing a value the next launch will not honour.
#[tauri::command]
pub async fn recording_capture_sources_set(
    state: State<'_, AppState>,
    sources: RecordingCaptureSourcesPatchVm,
) -> Result<RecordingCaptureSourcesVm, IpcError> {
    let data_dir = state.platform.data_dir().map_err(to_ipc_error)?;
    off_async_runtime(move || write_capture_sources(&data_dir, sources)).await?
}

/// The recordings-flagged synced folders this machine can record into (Story
/// 41.2, FR-131) — the destination picker's only data source.
///
/// Enabled AND flagged only, which is the same rule the resolution and the setter
/// use: a folder that has not said it holds recordings is not a destination, and
/// a paused one resolves to the plain folder anyway, so offering either would be
/// offering a choice keeper would then quietly ignore (AD-27's "no dead buttons").
///
/// An empty list is a normal answer and never an error: on a machine with no
/// usable `git`, no engine, or simply no flagged profile the surface renders
/// exactly today's single folder chooser — no empty picker, no new copy.
#[tauri::command]
pub async fn recording_destination_profiles(
    state: State<'_, AppState>,
) -> Result<Vec<RecordingProfileVm>, IpcError> {
    let platform = Arc::clone(&state.platform);
    // `async` per AD-34-5: this opens `sync.db` and, on a machine whose `git` has
    // never been resolved, probes for one — neither belongs on the main thread.
    off_async_runtime(move || destination_profile_vms(&destination_profile_table(&platform))).await
}

/// Persist the recording settings (Story 17.5 + 19.5 + 40.2 + 41.2, FR-72,
/// FR-131): clamp/normalize to the authored bounds (segment `100..=5000` MB,
/// duration cap `1..=600` min, fps {10, 15, 30, 60} — clamp, not reject), write
/// every value into the `settings` k/v table, and return the effective (re-read)
/// VM so the UI never displays an unsaved value.
///
/// Two fields are REJECTED rather than clamped, because both are specifications
/// rather than data. An unparseable path template earns
/// `IpcErrorCode::RecordingTemplateInvalid` carrying the parse reason. A
/// destination that cannot become a single unambiguous decision earns
/// `IpcErrorCode::RecordingDestinationRefused` naming what it lacks or what it
/// would have collided with ([`destination_choice`]). Either way nothing at all
/// is written. A running session is never mutated — `recording_start` re-reads at
/// start, so edits apply to the next Recording Session only. Failures funnel
/// through [`to_ipc_error`].
///
/// `async` per AD-34-5, with the writes and the re-read in one blocking hop so no
/// other command can observe a half-written settings row from between them.
#[tauri::command]
pub async fn recording_settings_set(
    state: State<'_, AppState>,
    settings: RecordingSettingsVm,
) -> Result<RecordingSettingsVm, IpcError> {
    let data_dir = state.platform.data_dir().map_err(to_ipc_error)?;
    // Story 22.7: echo cancellation binds the sidecar's microphone producer
    // once, at Start — a mid-session change could not take effect, and writing
    // it anyway would leave the switch showing a value the running recording
    // does not have. Snapshot liveness here (the `recording_run` guard is not
    // `Send`, so it cannot cross into the blocking hop) and reject BEFORE any
    // write below. Only a CHANGED value is refused: an unrelated edit that
    // round-trips the same echo-cancellation value applies normally.
    let session_live =
        live_snapshot(&state.recording_run).is_some_and(|(snapshot, ..)| snapshot.state.is_live());
    let platform = Arc::clone(&state.platform);
    let saved = off_async_runtime(move || {
        write_recording_settings(&data_dir, &settings, session_live, &|| {
            destination_profile_table(&platform)
        })
    })
    .await??;
    // The destination may have moved, so the archive follows it: the old
    // root's rows are reconciled and the new root's are indexed (the archive
    // follows every recordings root).
    spawn_recordings_index_rebuild(
        state.inner(),
        RecordingsIndexTrigger::because("the recording settings were saved"),
    );
    Ok(saved)
}

/// Preview what a path template would name the next recording (Story 40.2,
/// UX-DR45/UX-DR46).
///
/// Read-only in every sense: nothing is parsed into the settings table, nothing
/// is written, and the answer is a projection of (template, title, now,
/// destination root). The settings surface calls this on every keystroke, which
/// is why it is a command at all — the *only* clock that names a session folder
/// is [`chrono::Local::now`] in this crate ([`recording_start`] takes the same
/// one), `keeper-core` is clock-free by contract, and a TypeScript renderer
/// beside 40.1's would be a second implementation of the render rules that
/// could not produce the parse-failure sentences either. One round trip buys
/// the caller a preview that cannot disagree with the recording.
///
/// A template that does not parse is NOT an `Err`: the refusal is the preview's
/// most useful output, and it belongs inline under the field rather than in a
/// rejected promise. `Err` here means the data dir or the destination row could
/// not be read at all.
///
/// `async` per AD-34-5 — a `keeper.db` read per keystroke has no business on the
/// main thread.
#[tauri::command]
pub async fn recording_path_preview(
    state: State<'_, AppState>,
    template: String,
    title: Option<String>,
) -> Result<RecordingPathPreviewVm, IpcError> {
    let data_dir = state.platform.data_dir().map_err(to_ipc_error)?;
    // The clock is read HERE, on the way in, exactly as `recording_start` reads
    // it: the preview's promise is "this is where a recording started now would
    // land", and a clock read anywhere below this line would be the same one.
    let ctx = preview_render_ctx(&Local::now(), title.as_deref());
    let platform = Arc::clone(&state.platform);
    off_async_runtime(move || -> Result<RecordingPathPreviewVm, IpcError> {
        let root = effective_destination_dir(&data_dir, &platform);
        Ok(compose_path_preview(&root, &template, &ctx))
    })
    .await?
}
